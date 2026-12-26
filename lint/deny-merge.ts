import { parse, stringify, type TomlTable } from "smol-toml";

interface MergedArray {
  table: string;
  key: string;
  idKey: string;
}

const MERGED_ARRAYS: MergedArray[] = [
  { table: "advisories", key: "ignore", idKey: "id" },
  { table: "bans", key: "skip", idKey: "crate" },
];

const ISSUE_REFERENCE = /#\d+\b/;

function isTable(value: unknown): value is TomlTable {
  return typeof value === "object" && value !== null && !Array.isArray(value) && !(value instanceof Date);
}

function validEntry(entry: unknown, { table, key, idKey }: MergedArray, index: number): TomlTable {
  const where = `${table}.${key}[${index}]`;
  if (!isTable(entry)) throw new Error(`${where} must be a { ${idKey}, reason } table`);
  const keys = Object.keys(entry).sort();
  if (keys.length !== 2 || !keys.includes(idKey) || !keys.includes("reason")) {
    throw new Error(`${where} must have exactly the keys ${idKey} and reason`);
  }
  const id = entry[idKey];
  const reason = entry["reason"];
  if (typeof id !== "string" || id.trim().length === 0) throw new Error(`${where}.${idKey} must be a non-empty string`);
  if (typeof reason !== "string" || !ISSUE_REFERENCE.test(reason)) {
    throw new Error(`${where}.reason must reference an issue (#<number>)`);
  }
  return { [idKey]: id, reason };
}

function baselineEntries(baseline: TomlTable): Map<MergedArray, TomlTable[]> {
  const allowedTables = new Set(MERGED_ARRAYS.map(({ table }) => table));
  for (const name of Object.keys(baseline)) {
    if (!allowedTables.has(name)) throw new Error(`repo deny baseline may not set [${name}]`);
  }
  const entries = new Map<MergedArray, TomlTable[]>();
  for (const array of MERGED_ARRAYS) {
    const table = baseline[array.table];
    if (table === undefined) continue;
    if (!isTable(table)) throw new Error(`repo deny baseline ${array.table} must be a table`);
    for (const name of Object.keys(table)) {
      if (name !== array.key) throw new Error(`repo deny baseline may not set ${array.table}.${name}`);
    }
    const items = table[array.key];
    if (!Array.isArray(items)) throw new Error(`repo deny baseline ${array.table}.${array.key} must be an array`);
    entries.set(array, items.map((item, index) => validEntry(item, array, index)));
  }
  return entries;
}

export function merge(policyToml: string, baselineToml: string): string {
  const policy = parse(policyToml);
  for (const [array, entries] of baselineEntries(parse(baselineToml))) {
    const table = policy[array.table];
    const target = isTable(table) ? table[array.key] : undefined;
    if (!Array.isArray(target)) throw new Error(`shared deny policy has no ${array.table}.${array.key} array`);
    const present = new Set(target.map((item) => (isTable(item) ? item[array.idKey] : undefined)));
    target.push(...entries.filter((entry) => !present.has(entry[array.idKey])));
  }
  return stringify(policy);
}
