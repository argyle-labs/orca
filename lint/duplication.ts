import { execFileSync } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

interface JscpdRules {
  version: string;
  formats: string[];
  minTokens: number;
  ignore: string[];
}

interface JscpdBaseline {
  fingerprints: Record<string, number>;
}

interface Options {
  rulesPath: string;
  baselinePath: string;
  update: boolean;
}

const RULES_DIR = join(dirname(fileURLToPath(import.meta.url)), "rules");

function parseOptions(argv: string[]): Options {
  const options: Options = {
    rulesPath: join(RULES_DIR, "jscpd.json"),
    baselinePath: ".config/lint/jscpd-baseline.json",
    update: false,
  };
  for (let index = 0; index < argv.length; index += 1) {
    const flag = argv[index];
    if (flag === "--update") options.update = true;
    else if (flag === "--rules") options.rulesPath = argv[++index];
    else if (flag === "--baseline") options.baselinePath = argv[++index];
    else throw new Error(`unknown argument: ${flag}`);
  }
  return options;
}

function writeBaseline(rules: JscpdRules, baselinePath: string): void {
  execFileSync(
    "npx",
    [
      "--yes",
      `jscpd@${rules.version}`,
      "--format", rules.formats.join(","),
      "--min-tokens", String(rules.minTokens),
      "--ignore", rules.ignore.join(","),
      "--reporters", "silent",
      "--baseline", baselinePath,
      "--update-baseline",
      ".",
    ],
    { stdio: ["ignore", "ignore", "inherit"] },
  );
}

function fingerprints(path: string): Map<string, number> {
  if (!existsSync(path)) return new Map();
  const baseline = JSON.parse(readFileSync(path, "utf8")) as JscpdBaseline;
  return new Map(Object.entries(baseline.fingerprints));
}

function main(): number {
  const options = parseOptions(process.argv.slice(2));
  const rules = JSON.parse(readFileSync(options.rulesPath, "utf8")) as JscpdRules;

  if (options.update) {
    mkdirSync(dirname(options.baselinePath), { recursive: true });
    rmSync(options.baselinePath, { force: true });
    writeBaseline(rules, options.baselinePath);
    console.log(`duplication: baseline written with ${fingerprints(options.baselinePath).size} clones`);
    return 0;
  }

  const scratch = mkdtempSync(join(tmpdir(), "orca-jscpd-"));
  try {
    const currentPath = join(scratch, "current.json");
    writeBaseline(rules, currentPath);
    const current = fingerprints(currentPath);
    const baseline = fingerprints(options.baselinePath);
    const added = [...current].filter(([print, count]) => count > (baseline.get(print) ?? 0));
    const removed = [...baseline].filter(([print, count]) => count > (current.get(print) ?? 0));
    for (const [print] of added) console.error(`duplication: new clone ${print}`);
    for (const [print] of removed) console.error(`duplication: clone ${print} is gone, rerun with --update`);
    if (added.length > 0) console.error(`duplication: npx jscpd@${rules.version} --baseline ${options.baselinePath} --reporters console . lists them`);
    if (added.length > 0 || removed.length > 0) return 1;
    console.log(`duplication: ok (${current.size} baselined)`);
    return 0;
  } finally {
    rmSync(scratch, { recursive: true, force: true });
  }
}

process.exitCode = main();
