import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { rustCode } from "./comment-lexers.ts";
import { capture } from "./parse.ts";

const SERDE_TRAITS = new Set(["Serialize", "Deserialize"]);
const ORCA_STRUCT_TRAITS = new Set([
  "Serialize",
  "Deserialize",
  "JsonSchema",
  "Clone",
  "Debug",
  "Copy",
  "PartialEq",
  "Eq",
  "Hash",
  "Default",
  "PartialOrd",
  "Ord",
  "Args",
  "ValueEnum",
]);
const ORCA_STRUCT = /^\s*(?:::)?(?:derive\s*::\s*)?orca_struct\b/;
const RENAMED_IMPORT = /\b(Serialize|Deserialize)\s+as\s+([A-Za-z_]\w*)/g;
const DERIVE_LIST = /\bderive\s*\(([^()]*)\)/g;
const TOKEN_MACRO = /\b(?:quote|quote_spanned|parse_quote)\s*!\s*[({[]/g;
const CLOSER: Record<string, string> = { "(": ")", "{": "}", "[": "]" };
const MACRO_IMPLEMENTATION = /^projects\/derive(?:-support|-resource|-tool)?\/src\/[^/]+\.rs$/;

function serdeAliases(code: string): Set<string> {
  const aliases = new Set(SERDE_TRAITS);
  for (const match of code.matchAll(RENAMED_IMPORT)) aliases.add(capture(match, 2));
  return aliases;
}

function withoutTokenMacroBodies(code: string): string {
  let out = "";
  let from = 0;
  for (const match of code.matchAll(TOKEN_MACRO)) {
    const open = match.index + match[0].length - 1;
    if (open < from) continue;
    const opener = code[open] ?? "";
    const closer = CLOSER[opener] ?? "";
    let depth = 0;
    let end = code.length;
    for (let i = open; i < code.length; i += 1) {
      if (code[i] === opener) depth += 1;
      else if (code[i] === closer) {
        depth -= 1;
        if (depth === 0) {
          end = i;
          break;
        }
      }
    }
    out += code.slice(from, open + 1) + code.slice(open + 1, end).replace(/[^\n]/g, " ");
    from = end;
  }
  return out + code.slice(from);
}

function attributeEnd(code: string, open: number): number {
  let depth = 0;
  for (let i = open; i < code.length; i += 1) {
    if (code[i] === "[") depth += 1;
    else if (code[i] === "]") {
      depth -= 1;
      if (depth === 0) return i + 1;
    }
  }
  return code.length;
}

interface AttributeBlock {
  start: number;
  bodies: string[];
}

function outerAttributeBlocks(code: string): AttributeBlock[] {
  const blocks: AttributeBlock[] = [];
  let current: AttributeBlock | undefined;
  let i = 0;
  while (i < code.length) {
    const ch = code[i] ?? "";
    if (/\s/.test(ch)) {
      i += 1;
      continue;
    }
    const open = ch === "#" ? code.slice(i + 1).search(/\S/) + i + 1 : -1;
    if (open > i && code[open] === "[") {
      const end = attributeEnd(code, open);
      current ??= { start: i, bodies: [] };
      current.bodies.push(code.slice(open + 1, end - 1));
      i = end;
      continue;
    }
    if (current !== undefined) blocks.push(current);
    current = undefined;
    i += 1;
  }
  if (current !== undefined) blocks.push(current);
  return blocks;
}

function derivesAny(bodies: string[], traits: Set<string>): boolean {
  return bodies.some((body) =>
    [...body.matchAll(DERIVE_LIST)].some((match) =>
      capture(match, 1)
        .split(",")
        .map((path) => path.trim().split("::").pop()?.trim() ?? "")
        .some((name) => traits.has(name)),
    ),
  );
}

export function handWrittenDataDeriveLines(source: string): number[] {
  const code = withoutTokenMacroBodies(rustCode(source));
  const aliases = serdeAliases(code);
  return outerAttributeBlocks(code)
    .filter((block) =>
      derivesAny(
        block.bodies,
        block.bodies.some((body) => ORCA_STRUCT.test(body))
          ? new Set([...aliases, ...ORCA_STRUCT_TRAITS])
          : aliases,
      ),
    )
    .map((block) => code.slice(0, block.start).split("\n").length);
}

function trackedRustFiles(): string[] {
  return execFileSync("git", ["ls-files", "-z", "--", "*.rs"], { encoding: "utf8" }).split("\0");
}

function run(paths: string[]): number {
  const files = (paths.length > 0 ? paths : trackedRustFiles()).filter(
    (path) => path !== "" && !MACRO_IMPLEMENTATION.test(path),
  );
  let found = 0;
  for (const path of files) {
    for (const line of handWrittenDataDeriveLines(readFileSync(path, "utf8"))) {
      console.error(`${path}:${line}: hand-written derive that #[derive::orca_struct] owns; use orca_struct or its flag`);
      found += 1;
    }
  }
  if (found === 0) console.log("data-derives: every data type uses #[orca_struct]");
  return found > 0 ? 1 : 0;
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = run(process.argv.slice(2));
}
