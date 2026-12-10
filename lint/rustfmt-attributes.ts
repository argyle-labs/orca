import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { rustCode } from "./comment-lexers.ts";

const RUSTFMT_ATTRIBUTE = /#\s*!?\s*\[[^\]]*?\brustfmt\b|\brustfmt\s*::|\brustfmt_skip\b/g;

export function rustfmtAttributeLines(source: string): number[] {
  const code = rustCode(source);
  return Array.from(code.matchAll(RUSTFMT_ATTRIBUTE), (match) => code.slice(0, match.index).split("\n").length);
}

function run(paths: string[]): number {
  let found = 0;
  for (const path of paths) {
    for (const line of rustfmtAttributeLines(readFileSync(path, "utf8"))) {
      console.error(`${path}:${line}: rustfmt attribute`);
      found += 1;
    }
  }
  return found > 0 ? 1 : 0;
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  process.exitCode = run(process.argv.slice(2));
}
