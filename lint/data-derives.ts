import { execFileSync } from "node:child_process";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { rustCode } from "./comment-lexers.ts";
import { capture } from "./parse.ts";

const DERIVE = /#\s*\[\s*derive\s*\(([^\]]*)\)\s*\]/g;
const DATA_TRAITS = ["Serialize", "Deserialize", "JsonSchema"];
const MACRO_CRATES = /^projects\/derive[^/]*\//;

export function handWrittenDataDeriveLines(source: string): number[] {
  const code = rustCode(source);
  const lines: number[] = [];
  for (const match of code.matchAll(DERIVE)) {
    const traits = new Set(capture(match, 1).split(",").map((path) => path.trim().split("::").pop() ?? ""));
    if (DATA_TRAITS.every((t) => traits.has(t))) lines.push(code.slice(0, match.index).split("\n").length);
  }
  return lines;
}

function trackedRustFiles(): string[] {
  return execFileSync("git", ["ls-files", "-z", "--", "*.rs"], { encoding: "utf8" }).split("\0");
}

function run(paths: string[]): number {
  const files = (paths.length > 0 ? paths : trackedRustFiles()).filter(
    (path) => path !== "" && !MACRO_CRATES.test(path),
  );
  let found = 0;
  for (const path of files) {
    for (const line of handWrittenDataDeriveLines(readFileSync(path, "utf8"))) {
      console.error(`${path}:${line}: hand-written Serialize + Deserialize + JsonSchema derive; use #[derive::orca_struct]`);
      found += 1;
    }
  }
  if (found === 0) console.log("data-derives: every data type uses #[orca_struct]");
  return found > 0 ? 1 : 0;
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = run(process.argv.slice(2));
}
