import { execFileSync } from "node:child_process";
import { existsSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { takeValue } from "./parse.ts";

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

interface Options {
  rulesPath: string;
  only: string[];
}

function parseOptions(argv: string[]): Options {
  const options: Options = { rulesPath: join(RULES_DIR, "jscpd.json"), only: [] };
  const args = argv.values();
  for (const flag of args) {
    if (flag === "--rules") options.rulesPath = takeValue(args, flag);
    else if (flag === "--only") options.only.push(takeValue(args, flag));
    else throw new Error(`unknown argument: ${flag}`);
  }
  return options;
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

function scanned(path: string): boolean {
  return SCANNED_EXTENSIONS.some((extension) => path.endsWith(extension));
}

function trackedSources(only: string[]): string[] {
  if (only.length > 0) return only.filter(scanned);
  return execFileSync("git", ["ls-files", "-z"], { encoding: "utf8", maxBuffer: 256 * 1024 * 1024 })
    .split("\0")
    .filter(scanned);
}

function jscpdArgs(rules: JscpdRules, only: string[]): string[] {
  return [
    "--format", rules.formats.join(","),
    "--min-tokens", String(rules.minTokens),
    "--ignore", rules.ignore.join(","),
    "--no-gitignore",
    ...trackedSources(only),
  ];
}

function cloneCount(rules: JscpdRules, only: string[]): number {
  const scratch = mkdtempSync(join(tmpdir(), "orca-jscpd-"));
  try {
    execFileSync(JSCPD_BIN, ["--reporters", "json", "--output", scratch, ...jscpdArgs(rules, only)], {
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
  const options = parseOptions(process.argv.slice(2));
  const rules = JSON.parse(readFileSync(options.rulesPath, "utf8")) as JscpdRules;
  installJscpd();
  const clones = cloneCount(rules, options.only);
  if (clones === 0) {
    console.log("duplication: ok (no clones)");
    return 0;
  }
  execFileSync(JSCPD_BIN, ["--reporters", "console", ...jscpdArgs(rules, options.only)], { stdio: "inherit" });
  console.error(`duplication: ${clones} duplicated block(s); extract the shared code instead`);
  return 1;
}

process.exit(main());
