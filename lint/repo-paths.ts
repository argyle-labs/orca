import { execFileSync } from "node:child_process";
import { existsSync, readFileSync } from "node:fs";
import { dirname, join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

const ALLOWED_MISSING: ReadonlyMap<string, string> = new Map([
  ["projects/packages/", "planned crate — docs/planned/packages-primitive.md"],
  ["projects/packages/src/lib.rs", "planned crate"],
  ["projects/packages/src/package_converge.rs", "planned crate"],
  ["projects/db/src/packages.rs", "planned table module"],
  ["projects/db/src/secrets.rs", "planned; the live one is projects/auth/src/secrets.rs"],
  ["projects/plugins", "removed; docs/plugin-loading.md documents the removal"],
  ["projects/plugins/", "removed; docs/CAPABILITY-REGISTRIES.md documents the removal"],
]);

const REFERENCE_ROOTS = ["projects/", "docs/", "hooks/", ".cargo/", ".github/"];
const SKIPPED_DIRS = new Set(["target", "node_modules", ".git", "dist", "build"]);

export const ROOT = resolve(dirname(fileURLToPath(import.meta.url)), "..");

export function repoSources(root: string = ROOT): string[] {
  const listed = execFileSync(
    "git",
    ["ls-files", "-z", "--", "projects", "docs", "README.md", "CRATE_RESPONSIBILITIES.md"],
    { cwd: root, encoding: "utf8", maxBuffer: 1 << 28 },
  );
  return listed
    .split("\0")
    .filter((path) => /\.(rs|md)$/.test(path))
    .filter((path) => !path.split("/").slice(0, -1).some((dir) => SKIPPED_DIRS.has(dir)))
    .filter((path) => existsSync(join(root, path)));
}

export function referencedPaths(text: string): Set<string> {
  const found = new Set<string>();
  const chunks = text.split("`");
  for (let i = 1; i < chunks.length; i += 2) {
    const chunk = (chunks[i] ?? "").trim();
    if (!REFERENCE_ROOTS.some((root) => chunk.startsWith(root))) continue;
    const path = (chunk.split(/\s+/)[0] ?? "").replace(/[,.;:)]+$/, "").split("::")[0]?.replace(/:[0-9][0-9,-]*$/, "") ?? "";
    if (path === "" || /[*<{…]/.test(path)) continue;
    found.add(path);
  }
  return found;
}

export interface Citation {
  path: string;
  line?: number;
}

export function citations(text: string): Citation[] {
  const out: Citation[] = [];
  for (const raw of text.split(/[\s()[\]`"'<>]/)) {
    const token = raw.replace(/^(\.\.\/)+/, "");
    if (!token.startsWith("projects/")) continue;
    const at = token.lastIndexOf(":");
    const suffix = at === -1 ? "" : token.slice(at + 1);
    const cited = /^[0-9]+$/.test(suffix)
      ? { path: token.slice(0, at), line: Number(suffix) }
      : { path: token };
    if (!/\.(rs|md)$/i.test(cited.path)) continue;
    out.push(cited);
  }
  return out;
}

export function lineCount(text: string): number {
  return text === "" ? 0 : text.replace(/\n$/, "").split("\n").length;
}

function danglingReferences(root: string): string[] {
  const dangling = new Set<string>();
  for (const file of repoSources(root)) {
    for (const path of referencedPaths(readFileSync(join(root, file), "utf8"))) {
      if (ALLOWED_MISSING.has(path) || existsSync(join(root, path))) continue;
      dangling.add(`  ${path}  (named in ${file})`);
    }
  }
  return [...dangling].sort();
}

function staleAllowlist(root: string): string[] {
  return [...ALLOWED_MISSING.keys()].filter((path) => existsSync(join(root, path)));
}

function brokenCitations(root: string): { broken: string[]; checked: number } {
  const dir = join(root, "docs/plugin-authoring");
  const docs = execFileSync("git", ["ls-files", "-z", "--", "docs/plugin-authoring/*.md"], {
    cwd: root,
    encoding: "utf8",
  })
    .split("\0")
    .filter((path) => path !== "" && dirname(join(root, path)) === dir);
  const broken: string[] = [];
  let checked = 0;
  for (const doc of docs) {
    for (const { path, line } of citations(readFileSync(join(root, doc), "utf8"))) {
      const full = join(root, path);
      if (!existsSync(full)) {
        broken.push(`${doc}: cites missing path \`${path}\``);
      } else if (line !== undefined) {
        const count = lineCount(readFileSync(full, "utf8"));
        if (count < line) broken.push(`${doc}: cites \`${path}:${line}\` but that file has only ${count} lines`);
      }
      checked += 1;
    }
  }
  return { broken, checked };
}

export function check(root: string = ROOT): string[] {
  const errors: string[] = [];
  const dangling = danglingReferences(root);
  if (dangling.length > 0) {
    errors.push(
      "these paths are named in comments/docs but do not exist.\n" +
        "Point them at the real file, or add them to ALLOWED_MISSING in lint/repo-paths.ts with a " +
        `reason if they are deliberately describing something planned or removed:\n${dangling.join("\n")}`,
    );
  }
  const stale = staleAllowlist(root);
  if (stale.length > 0) {
    errors.push(
      `these are allowlisted as missing but now exist; drop them from ALLOWED_MISSING so they are checked again: ${stale.join(", ")}`,
    );
  }
  const { broken, checked } = brokenCitations(root);
  errors.push(...broken);
  if (checked === 0) errors.push("expected to path-check at least one projects/ citation in docs/plugin-authoring");
  return errors;
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const errors = check();
  for (const error of errors) process.stderr.write(`${error}\n`);
  process.exitCode = errors.length > 0 ? 1 : 0;
}
