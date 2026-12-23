import { execFileSync } from "node:child_process";
import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

interface PackageManifest {
  version: string;
}

interface PackageLock {
  packages: Record<string, PackageManifest>;
}

const LINT_DIR = dirname(fileURLToPath(import.meta.url));

function installedVersion(name: string): string | undefined {
  const manifest = join(LINT_DIR, "node_modules", name, "package.json");
  if (!existsSync(manifest)) return undefined;
  return (JSON.parse(readFileSync(manifest, "utf8")) as PackageManifest).version;
}

function installLintDependencies(): void {
  const lock = JSON.parse(readFileSync(join(LINT_DIR, "package-lock.json"), "utf8")) as PackageLock;
  if (installedVersion("smol-toml") === lock.packages["node_modules/smol-toml"]?.version) return;
  execFileSync("npm", ["ci", "--prefix", LINT_DIR, "--no-audit", "--no-fund"], { stdio: ["ignore", "ignore", "inherit"] });
}

const [policyPath, baselinePath, outputPath, ...inheritedPaths] = process.argv.slice(2);
if (policyPath === undefined || baselinePath === undefined || outputPath === undefined) {
  throw new Error("usage: deny-config.ts <shared policy> <repo baseline> <output> [inherited baseline...]");
}
installLintDependencies();
const { merge } = await import("./deny-merge.ts");
const baselines = [...inheritedPaths, baselinePath].filter((path) => existsSync(path));
const config = baselines.reduce((merged, path) => merge(merged, readFileSync(path, "utf8")), readFileSync(policyPath, "utf8"));
writeFileSync(outputPath, config);
