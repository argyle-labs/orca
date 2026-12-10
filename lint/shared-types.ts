import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";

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

const TYPE_DEFINITION = /^\s*(?:pub(?:\([^)]*\))?\s+)?(?:struct|enum)\s+([A-Za-z_][A-Za-z0-9_]*)/gm;
const SKIPPED_DIRS = new Set(["target", "node_modules", ".git"]);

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

function readPackages(): CargoPackage[] {
  const stdout = execFileSync("cargo", ["metadata", "--format-version", "1", "--no-deps"], {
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
    return entry.name.endsWith(".rs") ? [path] : [];
  });
}

function definitionsByName(packages: CargoPackage[]): Map<string, Set<string>> {
  const roots = packages.map((pkg) => ({ name: pkg.name, dir: dirname(pkg.manifest_path) }));
  const allDirs = new Set(roots.map((root) => root.dir));
  const owners = new Map<string, Set<string>>();
  for (const root of roots) {
    const nested = new Set([...allDirs].filter((dir) => dir !== root.dir));
    for (const file of rustFiles(root.dir, nested)) {
      for (const match of readFileSync(file, "utf8").matchAll(TYPE_DEFINITION)) {
        const crates = owners.get(match[1]) ?? new Set<string>();
        crates.add(root.name);
        owners.set(match[1], crates);
      }
    }
  }
  return owners;
}

function readBaseline(path: string): Set<string> {
  if (!existsSync(path)) return new Set();
  return new Set(readFileSync(path, "utf8").split("\n").filter((line) => line.length > 0));
}

function main(): number {
  const options = parseOptions(process.argv.slice(2));
  const current = [...definitionsByName(readPackages())]
    .filter(([, crates]) => crates.size > 1)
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
