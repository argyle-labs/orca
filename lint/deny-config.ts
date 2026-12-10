import { existsSync, readFileSync, writeFileSync } from "node:fs";

interface MergedArray {
  table: string;
  key: string;
}

const MERGED_ARRAYS: MergedArray[] = [
  { table: "advisories", key: "ignore" },
  { table: "bans", key: "skip" },
];

function arraySpan(toml: string, { table, key }: MergedArray): { start: number; end: number } | undefined {
  const header = new RegExp(`^\\[${table}\\]\\s*$`, "m").exec(toml);
  if (header === null) return undefined;
  const nextHeader = /^\[/m.exec(toml.slice(header.index + header[0].length));
  const tableEnd = nextHeader === null ? toml.length : header.index + header[0].length + nextHeader.index;
  const opening = new RegExp(`^${key}\\s*=\\s*\\[`, "m").exec(toml.slice(header.index, tableEnd));
  if (opening === null) return undefined;
  const start = header.index + opening.index + opening[0].length;
  let depth = 1;
  let inString = false;
  for (let index = start; index < tableEnd; index += 1) {
    const char = toml[index];
    if (char === '"' && toml[index - 1] !== "\\") inString = !inString;
    if (inString) continue;
    if (char === "[") depth += 1;
    if (char === "]" && --depth === 0) return { start, end: index };
  }
  throw new Error(`unterminated ${table}.${key} array`);
}

function merge(policy: string, baseline: string): string {
  let merged = policy;
  for (const array of MERGED_ARRAYS) {
    const extra = arraySpan(baseline, array);
    if (extra === undefined) continue;
    const items = baseline.slice(extra.start, extra.end).trim().replace(/,$/, "");
    if (items.length === 0) continue;
    const target = arraySpan(merged, array);
    if (target === undefined) throw new Error(`shared deny policy has no ${array.table}.${array.key} array`);
    const existing = merged.slice(target.start, target.end).trim().replace(/,$/, "");
    const combined = existing.length === 0 ? items : `${existing},\n${items}`;
    merged = `${merged.slice(0, target.start)}\n${combined},\n${merged.slice(target.end)}`;
  }
  return merged;
}

const [policyPath, baselinePath, outputPath] = process.argv.slice(2);
if (policyPath === undefined || baselinePath === undefined || outputPath === undefined) {
  throw new Error("usage: deny-config.ts <shared policy> <repo baseline> <output>");
}
const policy = readFileSync(policyPath, "utf8");
writeFileSync(outputPath, existsSync(baselinePath) ? merge(policy, readFileSync(baselinePath, "utf8")) : policy);
