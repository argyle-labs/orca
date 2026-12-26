import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { capture, takeValue } from "./parse.ts";

interface CargoPackage {
  name: string;
  manifest_path: string;
}

interface CargoMetadata {
  packages: CargoPackage[];
}

interface Options {
  baselinePath: string;
  update: boolean;
}

const TYPE_DEFINITION = /^\s*(?:#\[[^\]]*\]\s*)*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(?:struct|enum|union|trait|type)\s+([A-Za-z_][A-Za-z0-9_]*)/;
const MODULE_OPENER = /\bmod\s+[A-Za-z_][A-Za-z0-9_]*\s*$/;
const TEST_MODULE_OPENER = /#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+[A-Za-z_][A-Za-z0-9_]*\s*$/;
const TEST_DOUBLE = /Fake|Spy|Mock|Stub/;
const SKIPPED_DIRS = new Set(["target", "node_modules", ".git", "tests", "benches"]);
const TEST_FILE = /(^|_)tests?\.rs$|^tests?_/;
const ORCA_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const ORCA_OWNER_PREFIX = "orca:";

function parseOptions(argv: string[]): Options {
  const options: Options = { baselinePath: ".config/lint/shared-types.baseline", update: false };
  const args = argv.values();
  for (const flag of args) {
    if (flag === "--update") options.update = true;
    else if (flag === "--baseline") options.baselinePath = takeValue(args, flag);
    else throw new Error(`unknown argument: ${flag}`);
  }
  return options;
}

function readPackages(manifestPath: string): CargoPackage[] {
  const stdout = execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps", "--manifest-path", manifestPath], {
    encoding: "utf8",
    maxBuffer: 256 * 1024 * 1024,
  });
  return (JSON.parse(stdout) as CargoMetadata).packages;
}

function rustFiles(dir: string, ownedByOther: Set<string>): string[] {
  return readdirSync(dir, { withFileTypes: true }).flatMap((entry) => {
    const path = join(dir, entry.name);
    if (entry.isDirectory()) {
      if (SKIPPED_DIRS.has(entry.name) || ownedByOther.has(path)) return [];
      return rustFiles(path, ownedByOther);
    }
    return entry.name.endsWith(".rs") && !TEST_FILE.test(entry.name) ? [path] : [];
  });
}

type Scope = "module" | "test" | "body";

function rawStringOpener(source: string, index: number): RegExpExecArray | null {
  if (/[A-Za-z0-9_]/.test(source[index - 1] ?? "")) return null;
  return /^b?r(#*)"/.exec(source.slice(index, index + 260));
}

function blankLiteralsAndComments(source: string): string {
  const out = source.split("");
  const blank = (from: number, to: number): void => {
    for (let index = from; index < to; index += 1) if (out[index] !== "\n") out[index] = " ";
  };
  let index = 0;
  while (index < source.length) {
    const rest = source.slice(index, index + 3);
    if (rest.startsWith("//")) {
      const end = source.indexOf("\n", index);
      const stop = end === -1 ? source.length : end;
      blank(index, stop);
      index = stop;
    } else if (rest.startsWith("/*")) {
      let depth = 1;
      let cursor = index + 2;
      while (cursor < source.length && depth > 0) {
        if (source.startsWith("/*", cursor)) { depth += 1; cursor += 2; }
        else if (source.startsWith("*/", cursor)) { depth -= 1; cursor += 2; }
        else cursor += 1;
      }
      blank(index, cursor);
      index = cursor;
    } else {
      const rawOpener = rawStringOpener(source, index);
      if (rawOpener !== null) {
        const closer = `"${capture(rawOpener, 1)}`;
        const end = source.indexOf(closer, index + rawOpener[0].length);
        const stop = end === -1 ? source.length : end + closer.length;
        blank(index, stop);
        index = stop;
      } else if (source[index] === '"') {
        let cursor = index + 1;
        while (cursor < source.length && source[cursor] !== '"') cursor += source[cursor] === "\\" ? 2 : 1;
        blank(index, cursor + 1);
        index = cursor + 1;
      } else if (source[index] === "'") {
        const literal = /^'(?:\\(?:x[0-9a-fA-F]{2}|u\{[0-9a-fA-F]+\}|.)|[^\\'])'/.exec(source.slice(index, index + 12));
        if (literal !== null) blank(index, index + literal[0].length);
        index += literal === null ? 1 : literal[0].length;
      } else {
        index += 1;
      }
    }
  }
  return out.join("");
}

function itemLevelDefinitions(source: string): string[] {
  const code = blankLiteralsAndComments(source);
  const scopes: Scope[] = [];
  const names: string[] = [];
  let statementStart = 0;
  const atItemLevel = (): boolean => scopes.every((scope) => scope === "module");
  const checkLine = (from: number): void => {
    if (!atItemLevel()) return;
    const end = code.indexOf("\n", from);
    const match = TYPE_DEFINITION.exec(code.slice(from, end === -1 ? code.length : end));
    const name = match?.[1];
    if (name !== undefined) names.push(name);
  };
  checkLine(0);
  for (let index = 0; index < code.length; index += 1) {
    const char = code[index];
    if (char === "{") {
      const opener = code.slice(statementStart, index);
      scopes.push(TEST_MODULE_OPENER.test(opener) ? "test" : MODULE_OPENER.test(opener) ? "module" : "body");
      statementStart = index + 1;
    } else if (char === "}") {
      scopes.pop();
      statementStart = index + 1;
    } else if (char === ";") {
      statementStart = index + 1;
    } else if (char === "\n") {
      checkLine(index + 1);
    }
  }
  return names;
}

function collectDefinitions(packages: CargoPackage[], ownerPrefix: string, owners: Map<string, Set<string>>): void {
  const roots = packages.map((pkg) => ({ name: pkg.name, dir: dirname(pkg.manifest_path) }));
  const allDirs = new Set(roots.map((root) => root.dir));
  for (const root of roots) {
    const nested = new Set([...allDirs].filter((dir) => dir !== root.dir));
    for (const file of rustFiles(root.dir, nested)) {
      for (const name of itemLevelDefinitions(readFileSync(file, "utf8"))) {
        if (TEST_DOUBLE.test(name)) continue;
        const crates = owners.get(name) ?? new Set<string>();
        crates.add(`${ownerPrefix}${root.name}`);
        owners.set(name, crates);
      }
    }
  }
}

function definitionsByName(): Map<string, Set<string>> {
  const owners = new Map<string, Set<string>>();
  const repoRoot = execFileSync("git", ["rev-parse", "--show-toplevel"], { encoding: "utf8" }).trim();
  collectDefinitions(readPackages(join(repoRoot, "Cargo.toml")), "", owners);
  if (realpathSync(repoRoot) !== realpathSync(ORCA_ROOT)) collectDefinitions(readPackages(join(ORCA_ROOT, "Cargo.toml")), ORCA_OWNER_PREFIX, owners);
  return owners;
}

function readBaseline(path: string): Set<string> {
  if (!existsSync(path)) return new Set();
  return new Set(readFileSync(path, "utf8").split("\n").filter((line) => line.length > 0));
}

function main(): number {
  const options = parseOptions(process.argv.slice(2));
  const current = [...definitionsByName()]
    .filter(([, crates]) => crates.size > 1 && [...crates].some((owner) => !owner.startsWith(ORCA_OWNER_PREFIX)))
    .map(([name, crates]) => `${name}: ${[...crates].sort().join(" ")}`)
    .sort();

  if (options.update) {
    mkdirSync(dirname(options.baselinePath), { recursive: true });
    writeFileSync(options.baselinePath, current.length > 0 ? `${current.join("\n")}\n` : "");
    console.log(`shared-types: baseline written with ${current.length} entries`);
    return 0;
  }

  const baseline = readBaseline(options.baselinePath);
  const added = current.filter((entry) => !baseline.has(entry));
  const fixed = [...baseline].filter((entry) => !current.includes(entry));
  for (const entry of added) console.error(`shared-types: type defined in more than one crate: ${entry}`);
  for (const entry of fixed) console.error(`shared-types: changed, update ${options.baselinePath}: ${entry}`);
  if (added.length > 0 || fixed.length > 0) return 1;
  console.log(`shared-types: ok (${current.length} baselined)`);
  return 0;
}

process.exit(main());
