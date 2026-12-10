import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, realpathSync, writeFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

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

const TYPE_DEFINITION = /^\s*(?:pub(?:\([^)]*\))?\s+)?(?:unsafe\s+)?(?:struct|enum|union|trait|type)\s+([A-Za-z_][A-Za-z0-9_]*)/gm;
const TEST_MODULE = /#\[cfg\(test\)\]\s*(?:pub(?:\([^)]*\))?\s+)?mod\s+\w+\s*\{/g;
const TEST_DOUBLE = /Fake|Spy|Mock|Stub/;
const SKIPPED_DIRS = new Set(["target", "node_modules", ".git", "tests", "benches"]);
const TEST_FILE = /(^|_)tests?\.rs$|^tests?_/;
const ORCA_ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");
const ORCA_OWNER_PREFIX = "orca:";

function parseOptions(argv: string[]): Options {
  const options: Options = { baselinePath: ".config/lint/shared-types.baseline", update: false };
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    if (flag === "--update") options.update = true;
    else if (flag === "--baseline") options.baselinePath = argv[++index];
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

function withoutTestModules(source: string): string {
  let result = "";
  let cursor = 0;
  for (const match of source.matchAll(TEST_MODULE)) {
    if (match.index < cursor) continue;
    let depth = 1;
    let end = match.index + match[0].length;
    while (end < source.length && depth > 0) {
      if (source[end] === "{") depth += 1;
      else if (source[end] === "}") depth -= 1;
      end += 1;
    }
    result += source.slice(cursor, match.index);
    cursor = end;
  }
  return result + source.slice(cursor);
}

function collectDefinitions(packages: CargoPackage[], ownerPrefix: string, owners: Map<string, Set<string>>): void {
  const roots = packages.map((pkg) => ({ name: pkg.name, dir: dirname(pkg.manifest_path) }));
  const allDirs = new Set(roots.map((root) => root.dir));
  for (const root of roots) {
    const nested = new Set([...allDirs].filter((dir) => dir !== root.dir));
    for (const file of rustFiles(root.dir, nested)) {
      for (const match of withoutTestModules(readFileSync(file, "utf8")).matchAll(TYPE_DEFINITION)) {
        if (TEST_DOUBLE.test(match[1])) continue;
        const crates = owners.get(match[1]) ?? new Set<string>();
        crates.add(`${ownerPrefix}${root.name}`);
        owners.set(match[1], crates);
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

process.exitCode = main();
