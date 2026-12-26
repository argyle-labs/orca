import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { rustCode } from "./comment-lexers.ts";
import { capture } from "./parse.ts";

const DESCRIBED_DERIVE = /#\s*\[\s*derive\s*\(([^\]]*)\)\s*\]/g;
const DESCRIBED_TRAITS = new Set(["JsonSchema", "Args", "Parser", "Subcommand", "ValueEnum"]);
const ITEM = /\b(struct|enum)\b/g;

function derivesDescribedTrait(list: string): boolean {
  return list.split(",").some((path) => DESCRIBED_TRAITS.has(path.trim().split("::").pop() ?? ""));
}

function withoutAttributes(code: string): string {
  let out = "";
  let depth = 0;
  for (let i = 0; i < code.length; i++) {
    if (depth === 0 && code[i] === "#") {
      const open = code.indexOf("[", i);
      if (open !== -1 && code.slice(i + 1, open).trim() === "") {
        depth = 1;
        i = open;
        continue;
      }
    }
    if (depth > 0) {
      if (code[i] === "[") depth++;
      else if (code[i] === "]") depth--;
      continue;
    }
    out += code.charAt(i);
  }
  return out;
}

function itemEnd(code: string, from: number): number | undefined {
  ITEM.lastIndex = from;
  const item = ITEM.exec(code);
  if (item === null) return undefined;
  const between = withoutAttributes(code.slice(from, item.index)).replace(/\bpub\s*(\([^)]*\))?/g, "");
  if (between.trim() !== "") return undefined;
  let depth = 0;
  for (let i = item.index; i < code.length; i++) {
    const c = code[i];
    if (c === "{" || c === "(") depth++;
    else if (c === "}" || c === ")") {
      depth--;
      if (depth === 0 && c === "}") return i + 1;
    } else if (c === ";" && depth === 0) return i + 1;
  }
  return code.length;
}

function itemStart(code: string, derive: number): number {
  for (let i = derive - 1; i >= 0; i--) {
    if (code[i] === ";" || code[i] === "}" || code[i] === "{") return i + 1;
  }
  return 0;
}

export function docCommentDescriptionLines(source: string): number[] {
  const code = rustCode(source);
  const lines = new Set<number>();
  for (const match of code.matchAll(DESCRIBED_DERIVE)) {
    if (!derivesDescribedTrait(capture(match, 1))) continue;
    const start = itemStart(code, match.index);
    const end = itemEnd(code, match.index + match[0].length);
    if (end === undefined) continue;
    const first = source.slice(0, start).split("\n").length;
    source
      .slice(start, end)
      .split("\n")
      .forEach((line, offset) => {
        const trimmed = line.trimStart();
        if (trimmed.startsWith("///") && !trimmed.startsWith("////")) lines.add(first + offset);
      });
  }
  return [...lines].sort((a, b) => a - b);
}

function run(paths: string[]): number {
  let found = 0;
  for (const path of paths) {
    for (const line of docCommentDescriptionLines(readFileSync(path, "utf8"))) {
      console.error(`${path}:${line}: doc comment on a schema or CLI type; use a description attribute`);
      found += 1;
    }
  }
  return found > 0 ? 1 : 0;
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = run(process.argv.slice(2));
}
