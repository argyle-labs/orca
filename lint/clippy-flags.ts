import { existsSync, readFileSync } from "node:fs";
import { capture } from "./parse.ts";

interface LintSetting {
  tool: string;
  name: string;
  level: string;
  priority: number;
}

const LEVEL_FLAGS: Record<string, string> = { allow: "-A", warn: "-W", deny: "-D", forbid: "-F" };
const SECTION = /^\[(?:workspace\.)?lints\.([a-z]+)\]\s*$/;
const STRICTNESS = ["allow", "warn", "deny", "forbid"];
const PLAIN = /^([A-Za-z0-9_]+)\s*=\s*"([a-z]+)"\s*$/;
const DETAILED = /^([A-Za-z0-9_]+)\s*=\s*\{(.*)\}\s*$/;

function parseDetailed(body: string): { level: string; priority: number } {
  const level = /level\s*=\s*"([a-z]+)"/.exec(body)?.[1];
  const priority = Number(/priority\s*=\s*(-?\d+)/.exec(body)?.[1] ?? "0");
  if (level === undefined) throw new Error(`lint entry without a level: {${body}}`);
  return { level, priority };
}

function workspaceLints(manifest: string): LintSetting[] {
  const settings: LintSetting[] = [];
  let tool: string | undefined;
  for (const raw of manifest.split("\n")) {
    const line = raw.trim();
    if (line.startsWith("[")) {
      tool = SECTION.exec(line)?.[1];
      continue;
    }
    if (tool === undefined || line.length === 0 || line.startsWith("#")) continue;
    const plain = PLAIN.exec(line);
    if (plain !== null) {
      settings.push({ tool, name: capture(plain, 1), level: capture(plain, 2), priority: 0 });
      continue;
    }
    const detailed = DETAILED.exec(line);
    if (detailed === null) throw new Error(`unparsed lint entry: ${line}`);
    settings.push({ tool, name: capture(detailed, 1), ...parseDetailed(capture(detailed, 2)) });
  }
  return settings;
}

function flagFor(setting: LintSetting): string {
  const flag = LEVEL_FLAGS[setting.level];
  if (flag === undefined) throw new Error(`unknown lint level: ${setting.level}`);
  const name = setting.tool === "rust" ? setting.name : `${setting.tool}::${setting.name}`;
  return `${flag}${name}`;
}

function strictest(orca: LintSetting[], repo: LintSetting[]): LintSetting[] {
  const merged = new Map<string, LintSetting>();
  for (const setting of [...orca, ...repo]) {
    const key = `${setting.tool}::${setting.name}`;
    const current = merged.get(key);
    if (current === undefined || STRICTNESS.indexOf(setting.level) > STRICTNESS.indexOf(current.level)) merged.set(key, setting);
  }
  return [...merged.values()];
}

const [orcaManifest, repoManifest] = process.argv.slice(2);
if (orcaManifest === undefined || repoManifest === undefined) throw new Error("usage: clippy-flags.ts <orca Cargo.toml> <repo Cargo.toml>");
const repoLints = existsSync(repoManifest) ? workspaceLints(readFileSync(repoManifest, "utf8")) : [];
const flags = strictest(workspaceLints(readFileSync(orcaManifest, "utf8")), repoLints)
  .sort((left, right) => left.priority - right.priority)
  .map(flagFor);
if (flags.length === 0) throw new Error("no lint settings found in orca's [workspace.lints]");
console.log(flags.join("\n"));
