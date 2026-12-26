import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

interface JscpdRules {
  formats: string[];
  minTokens: number;
  ignore: string[];
}

interface JscpdReport {
  duplicates: unknown[];
}

interface PackageManifest {
  version: string;
}

interface PackageLock {
  packages: Record<string, PackageManifest>;
}

const LINT_DIR = dirname(fileURLToPath(import.meta.url));
const RULES_DIR = join(LINT_DIR, "rules");
const JSCPD_BIN = join(LINT_DIR, "node_modules", ".bin", "jscpd");
const SCANNED_EXTENSIONS = [".rs", ".ts", ".tsx", ".js", ".mjs", ".cjs", ".svelte"];

function rulesPath(argv: string[]): string {
  let path = join(RULES_DIR, "jscpd.json");
  const args = argv.values();
  for (const flag of args) {
    const value = args.next();
    if (flag !== "--rules") throw new Error(`unknown argument: ${flag}`);
    if (value.done) throw new Error(`${flag} needs a value`);
    path = value.value;
  }
  return path;
}

function installedJscpdVersion(): string | undefined {
  const manifest = join(LINT_DIR, "node_modules", "jscpd", "package.json");
  if (!existsSync(JSCPD_BIN) || !existsSync(manifest)) return undefined;
  return (JSON.parse(readFileSync(manifest, "utf8")) as PackageManifest).version;
}

function installJscpd(): void {
  const lock = JSON.parse(readFileSync(join(LINT_DIR, "package-lock.json"), "utf8")) as PackageLock;
  if (installedJscpdVersion() === lock.packages["node_modules/jscpd"]?.version) return;
  execFileSync("npm", ["ci", "--prefix", LINT_DIR, "--no-audit", "--no-fund"], { stdio: ["ignore", "ignore", "inherit"] });
}

function trackedSources(): string[] {
  return execFileSync("git", ["ls-files", "-z"], { encoding: "utf8", maxBuffer: 256 * 1024 * 1024 })
    .split("\0")
    .filter((path) => SCANNED_EXTENSIONS.some((extension) => path.endsWith(extension)));
}

function jscpdArgs(rules: JscpdRules): string[] {
  return [
    "--format", rules.formats.join(","),
    "--min-tokens", String(rules.minTokens),
    "--ignore", rules.ignore.join(","),
    "--no-gitignore",
    ...trackedSources(),
  ];
}

function cloneCount(rules: JscpdRules): number {
  const scratch = mkdtempSync(join(tmpdir(), "orca-jscpd-"));
  try {
    execFileSync(JSCPD_BIN, ["--reporters", "json", "--output", scratch, ...jscpdArgs(rules)], {
      stdio: ["ignore", "ignore", "inherit"],
      maxBuffer: 256 * 1024 * 1024,
    });
    const report = JSON.parse(readFileSync(join(scratch, "jscpd-report.json"), "utf8")) as JscpdReport;
    return report.duplicates.length;
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

function main(): number {
  const rules = JSON.parse(readFileSync(rulesPath(process.argv.slice(2)), "utf8")) as JscpdRules;
  installJscpd();
  const clones = cloneCount(rules);
  if (clones === 0) {
    console.log("duplication: ok (no clones)");
    return 0;
  }
  execFileSync(JSCPD_BIN, ["--reporters", "console", ...jscpdArgs(rules)], { stdio: "inherit" });
  console.error(`duplication: ${clones} duplicated block(s); extract the shared code instead`);
  return 1;
}

process.exit(main());
