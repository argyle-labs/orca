import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { classify, commentLines, langForPath } from "./comment-lexers.ts";
import { takeValue } from "./parse.ts";

export { classify, commentLines } from "./comment-lexers.ts";

export type Source = { kind: "worktree" } | { kind: "index" } | { kind: "rev"; rev: string };
export type DiffRange = { kind: "staged" } | { kind: "commits"; base: string; head: string };
export type Baseline = Record<string, number>;

export interface CommentLine {
  number: number;
  text: string;
}

export interface Repo {
  root: string;
  baseline: string;
  exceptions: string;
}

export interface Scan {
  comments: Map<string, CommentLine[]>;
  failures: string[];
}

const USAGE = `usage: comments.ts [--root DIR] [--baseline FILE] [--exceptions FILE] [COMMAND]

FILE paths are relative to the repo root.

commands:
  check [--rev REV | --staged] [--base REV]
                                 fail if any file has more comments than its baseline, or the
                                 baseline is higher than at the merge-base with --base (default)
  update [--rev REV | --staged]  lower baseline counts to current; never raises
  init                           write the first baseline; refuses if one exists
  diff (--staged | --base REV --head REV)
                                 fail on any added comment line not covered by an exception,
                                 and on every added exception

exceptions file lines: path<TAB>sha256 of trimmed line<TAB>approval note
each line approves one occurrence`;

export function mayHoldComments(path: string): boolean {
  return langForPath(path) !== undefined;
}

function decodeUtf8(bytes: Buffer): string | undefined {
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return undefined;
  }
}

export type Decoded = { kind: "text"; src: string } | { kind: "skip" } | { kind: "invalid" };

export function decodeCandidate(path: string, bytes: Buffer): Decoded {
  const src = decodeUtf8(bytes);
  if (src !== undefined) return { kind: "text", src };
  const lang = langForPath(path);
  if (lang === "extensionless" && !bytes.subarray(0, 2).equals(Buffer.from("#!"))) return { kind: "skip" };
  return { kind: "invalid" };
}

export function fileComments(path: string, src: string): CommentLine[] {
  const lang = classify(path, src);
  if (lang === undefined) return [];
  const lines = src.split("\n");
  return commentLines(lang, src).map((number) => ({ number, text: lines[number - 1] ?? "" }));
}

export function lineHash(text: string): string {
  return createHash("sha256").update(text.trim()).digest("hex");
}

export function exceptionKey(path: string, text: string): string {
  return `${path}\t${lineHash(text)}`;
}

export function parseExceptions(text: string): Map<string, number> {
  const approved = new Map<string, number>();
  text.split("\n").forEach((line, index) => {
    if (line.trim().length === 0) return;
    const [path, hash, ...rest] = line.split("\t");
    const note = rest.join("\t").trim();
    if (path === undefined || hash === undefined || rest.length === 0) {
      throw new Error(`exceptions line ${index + 1}: expected path<TAB>sha256<TAB>approval note`);
    }
    if (!/^[0-9a-f]{64}$/.test(hash)) throw new Error(`exceptions line ${index + 1}: hash is not a sha256`);
    if (note.length === 0) throw new Error(`exceptions line ${index + 1}: approval note is empty`);
    const key = `${path}\t${hash}`;
    approved.set(key, (approved.get(key) ?? 0) + 1);
  });
  return approved;
}

export class ExceptionBudget {
  remaining: Map<string, number>;
  listed: Map<string, number>;

  constructor(listed: Map<string, number>) {
    this.listed = listed;
    this.remaining = new Map(listed);
  }

  take(path: string, line: CommentLine): boolean {
    const key = exceptionKey(path, line.text);
    const left = this.remaining.get(key) ?? 0;
    if (left === 0) return false;
    this.remaining.set(key, left - 1);
    return true;
  }

  unused(): string[] {
    return [...this.remaining]
      .filter(([, left]) => left > 0)
      .map(([key, left]) => {
        const [path, hash] = key.split("\t");
        if (path === undefined || hash === undefined) {
          throw new Error(`comments: malformed exception key ${key}`);
        }
        const listed = this.listed.get(key) ?? 0;
        return `${path}: exception ${hash} is listed ${listed} times but used ${listed - left}`;
      });
  }
}

function git(root: string, args: string[], input?: string): Buffer {
  return execFileSync("git", ["-C", root, ...args], { input, maxBuffer: 1 << 30, stdio: ["pipe", "pipe", "pipe"] });
}

function objectName(source: Source, path: string): string {
  return `${source.kind === "rev" ? source.rev : ""}:${path}`;
}

function catFileBatch(root: string, objects: string[]): (Buffer | undefined)[] {
  if (objects.length === 0) return [];
  const out = git(root, ["cat-file", "--batch"], objects.map((o) => `${o}\n`).join(""));
  const blobs: (Buffer | undefined)[] = [];
  let offset = 0;
  while (blobs.length < objects.length) {
    const end = out.indexOf(10, offset);
    const fields = out.subarray(offset, end).toString().split(" ");
    offset = end + 1;
    if (fields.length !== 3) {
      blobs.push(undefined);
      continue;
    }
    const size = Number(fields[2]);
    const body = out.subarray(offset, offset + size);
    offset += size + 1;
    blobs.push(fields[1] === "blob" ? body : undefined);
  }
  return blobs;
}

function readWorktree(root: string, path: string): Buffer | undefined {
  const full = join(root, path);
  if (!existsSync(full) || !lstatSync(full).isFile()) return undefined;
  return readFileSync(full);
}

function listPaths(root: string, source: Source): string[] {
  const listing =
    source.kind === "rev"
      ? git(root, ["ls-tree", "-r", "-z", "--name-only", "--full-tree", source.rev])
      : git(root, ["ls-files", "-z", "--full-name"]);
  return listing.toString().split("\0").filter((p) => p.length > 0 && mayHoldComments(p));
}

export function readSource(root: string, source: Source, path: string): Buffer | undefined {
  return source.kind === "worktree" ? readWorktree(root, path) : catFileBatch(root, [objectName(source, path)])[0];
}

function sourceFiles(root: string, source: Source): [string, Buffer][] {
  const paths = listPaths(root, source);
  const contents =
    source.kind === "worktree"
      ? paths.map((p) => readWorktree(root, p))
      : catFileBatch(root, paths.map((p) => objectName(source, p)));
  return paths.flatMap((p, k) => {
    const bytes = contents[k];
    return bytes === undefined ? [] : [[p, bytes] as [string, Buffer]];
  });
}

const C_ESCAPES: Record<string, number> = { a: 7, b: 8, t: 9, n: 10, v: 11, f: 12, r: 13, '"': 34, "\\": 92 };

export function unquoteGitPath(quoted: string): string {
  const bytes: number[] = [];
  let i = 1;
  while (i < quoted.length) {
    const c = quoted.charAt(i);
    if (c === '"') {
      if (i !== quoted.length - 1) throw new Error(`unparsable quoted path: ${quoted}`);
      return Buffer.from(bytes).toString("utf8");
    }
    if (c !== "\\") {
      bytes.push(...Buffer.from(c, "utf8"));
      i++;
      continue;
    }
    const octal = /^[0-7]{3}/.exec(quoted.slice(i + 1));
    if (octal !== null) {
      bytes.push(Number.parseInt(octal[0], 8));
      i += 4;
      continue;
    }
    const escaped = C_ESCAPES[quoted[i + 1] ?? ""];
    if (escaped === undefined) throw new Error(`unparsable quoted path: ${quoted}`);
    bytes.push(escaped);
    i += 2;
  }
  throw new Error(`unterminated quoted path: ${quoted}`);
}

export function parseTargetPath(header: string): string | null {
  const raw = header.endsWith("\t") ? header.slice(0, -1) : header;
  if (raw === "/dev/null") return null;
  const path = raw.startsWith('"') ? unquoteGitPath(raw) : raw;
  if (!path.startsWith("b/") || path.length === 2) throw new Error(`unparsable diff target: +++ ${header}`);
  return path.slice(2);
}

const HUNK = /^@@ -\d+(?:,(\d+))? \+(\d+)(?:,(\d+))? @@/;

export function parseAddedLines(diff: string): Map<string, Map<number, string>> {
  const added = new Map<string, Map<number, string>>();
  let path: string | null = null;
  let headerState: "none" | "headers" | "minus" = "none";
  let oldLeft = 0;
  let newLeft = 0;
  let next = 0;
  for (const line of diff.split("\n")) {
    if (oldLeft > 0 || newLeft > 0) {
      if (line.startsWith("+") && newLeft > 0) {
        if (path !== null) {
          if (!added.has(path)) added.set(path, new Map());
          added.get(path)?.set(next, line.slice(1));
        }
        next++;
        newLeft--;
      } else if (line.startsWith("-") && oldLeft > 0) oldLeft--;
      else if (line.startsWith(" ")) {
        oldLeft--;
        newLeft--;
        next++;
      } else if (!line.startsWith("\\")) throw new Error(`diff hunk ended early at: ${line}`);
      continue;
    }
    if (line.startsWith("diff --git ")) {
      headerState = "headers";
      path = null;
    } else if (headerState === "headers" && line.startsWith("--- ")) {
      headerState = "minus";
    } else if (headerState === "minus" && line.startsWith("+++ ")) {
      path = parseTargetPath(line.slice(4));
      headerState = "none";
    } else if (line.startsWith("@@ ")) {
      const hunk = HUNK.exec(line);
      if (hunk === null) throw new Error(`unparsable hunk header: ${line}`);
      oldLeft = Number(hunk[1] ?? "1");
      next = Number(hunk[2]);
      newLeft = Number(hunk[3] ?? "1");
      headerState = "none";
    }
  }
  return added;
}

export const DIFF_ARGS = [
  "-c",
  "core.quotePath=false",
  "-c",
  "diff.noprefix=false",
  "-c",
  "diff.mnemonicPrefix=false",
  "diff",
  "--src-prefix=a/",
  "--dst-prefix=b/",
  "--no-relative",
  "--unified=0",
  "--no-color",
  "--no-ext-diff",
  "--no-textconv",
  "--diff-filter=AMRT",
];

function addedLines(root: string, range: DiffRange): Map<string, Map<number, string>> {
  const args = [...DIFF_ARGS, range.kind === "staged" ? "--cached" : `${range.base}...${range.head}`];
  return parseAddedLines(git(root, args).toString());
}

function parseBaseline(text: string, origin: string): Baseline {
  const parsed: unknown = JSON.parse(text);
  if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
    throw new Error(`${origin}: baseline is not an object`);
  }
  for (const [path, count] of Object.entries(parsed)) {
    if (!Number.isInteger(count) || (count as number) < 0) throw new Error(`${origin}: bad count for ${path}`);
  }
  return parsed as Baseline;
}

function readText(repo: Repo, source: Source, path: string): string | undefined {
  const bytes = readSource(repo.root, source, path);
  if (bytes === undefined) return undefined;
  const text = decodeUtf8(bytes);
  if (text === undefined) throw new Error(`${path} is not valid UTF-8`);
  return text;
}

export function loadBaseline(repo: Repo, source: Source): Baseline | undefined {
  const text = readText(repo, source, repo.baseline);
  return text === undefined ? undefined : parseBaseline(text, repo.baseline);
}

function loadExceptions(repo: Repo, source: Source): Map<string, number> {
  const text = readText(repo, source, repo.exceptions);
  return text === undefined ? new Map<string, number>() : parseExceptions(text);
}

function writeBaseline(repo: Repo, baseline: Baseline): void {
  const sorted = Object.fromEntries(Object.entries(baseline).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
  writeFileSync(join(repo.root, repo.baseline), `${JSON.stringify(sorted, null, 2)}\n`);
}

function isOwnRecord(repo: Repo, path: string): boolean {
  return path === repo.baseline || path === repo.exceptions;
}

export function scan(repo: Repo, source: Source): Scan & { budget: ExceptionBudget } {
  const budget = new ExceptionBudget(loadExceptions(repo, source));
  const comments = new Map<string, CommentLine[]>();
  const failures: string[] = [];
  for (const [path, bytes] of sourceFiles(repo.root, source)) {
    if (isOwnRecord(repo, path)) continue;
    const decoded = decodeCandidate(path, bytes);
    if (decoded.kind === "invalid") {
      failures.push(`${path}: not valid UTF-8; the comment gate cannot read it`);
      continue;
    }
    if (decoded.kind === "skip") continue;
    const lines = fileComments(path, decoded.src).filter((line) => !budget.take(path, line));
    if (lines.length > 0) comments.set(path, lines);
  }
  return { comments, failures, budget };
}

function revOf(source: Source): string {
  return source.kind === "rev" ? source.rev : "HEAD";
}

function gitPath(raw: string): string {
  return raw.startsWith('"') ? unquoteGitPath(raw) : raw;
}

export function parseRenames(nameStatus: string): Map<string, string> {
  const renamed = new Map<string, string>();
  for (const line of nameStatus.split("\n")) {
    const [status, from, to] = line.split("\t");
    if (status?.startsWith("R") && from !== undefined && to !== undefined) {
      renamed.set(gitPath(to), gitPath(from));
    }
  }
  return renamed;
}

function renamesSince(root: string, base: string, source: Source): Map<string, string> {
  const args = ["-c", "core.quotePath=false", "diff", "-M", "--name-status", "--diff-filter=R"];
  const range = source.kind === "rev" ? [base, source.rev] : source.kind === "index" ? ["--cached", base] : [base];
  return parseRenames(git(root, [...args, ...range]).toString());
}

export function mergeBase(root: string, base: string, head: string): string {
  return git(root, ["merge-base", base, head]).toString().trim();
}

export function ratchetFailures(
  current: Baseline,
  previous: Baseline | undefined,
  countAtBase: (path: string) => number,
): string[] {
  if (previous === undefined) return [];
  return Object.entries(current).flatMap(([path, count]) => {
    const recorded = previous[path] ?? 0;
    if (count <= recorded) return [];
    const existing = countAtBase(path);
    if (count <= existing) return [];
    return [`${path}: baseline raised to ${count} from ${recorded}, but the merge-base has ${existing}; baselines only go down`];
  });
}

function commentCount(repo: Repo, source: Source, path: string): number {
  const bytes = readSource(repo.root, source, path);
  if (bytes === undefined) return 0;
  const decoded = decodeCandidate(path, bytes);
  return decoded.kind === "text" ? fileComments(path, decoded.src).length : 0;
}

export function check(repo: Repo, source: Source, base?: string): string[] {
  const baseline = loadBaseline(repo, source) ?? {};
  const { comments, failures, budget } = scan(repo, source);
  for (const [path, lines] of comments) {
    const allowed = baseline[path] ?? 0;
    if (lines.length <= allowed) continue;
    failures.push(`${path}: ${lines.length} comment lines, baseline allows ${allowed}`);
    failures.push(...lines.map((line) => `${path}:${line.number}: ${line.text.trim()}`));
  }
  for (const [path, allowed] of Object.entries(baseline)) {
    const count = comments.get(path)?.length ?? 0;
    if (count < allowed) {
      failures.push(`${path}: ${count} comment lines, baseline still records ${allowed}; run update to lower it`);
    }
  }
  failures.push(...budget.unused());
  if (base !== undefined) {
    const baseRev = mergeBase(repo.root, base, revOf(source));
    const baseSource: Source = { kind: "rev", rev: baseRev };
    const previous = loadBaseline(repo, baseSource);
    const renamed = renamesSince(repo.root, baseRev, source);
    failures.push(
      ...ratchetFailures(baseline, previous, (path) => commentCount(repo, baseSource, renamed.get(path) ?? path)),
    );
  }
  return failures;
}

export function update(repo: Repo, source: Source): number {
  const baseline = loadBaseline(repo, { kind: "worktree" }) ?? {};
  const { comments, failures } = scan(repo, source);
  if (failures.length > 0) throw new Error(failures.join("\n"));
  const lowered: Baseline = {};
  let removed = 0;
  for (const [path, allowed] of Object.entries(baseline)) {
    const count = Math.min(comments.get(path)?.length ?? 0, allowed);
    removed += allowed - count;
    if (count > 0) lowered[path] = count;
  }
  writeBaseline(repo, lowered);
  return removed;
}

export function init(repo: Repo, source: Source): Baseline {
  if (existsSync(join(repo.root, repo.baseline))) {
    throw new Error(`${repo.baseline} already exists; init never overwrites a baseline`);
  }
  const { comments, failures } = scan(repo, source);
  if (failures.length > 0) throw new Error(failures.join("\n"));
  const baseline: Baseline = {};
  for (const [path, lines] of comments) baseline[path] = lines.length;
  writeBaseline(repo, baseline);
  return baseline;
}

export function diffFailures(
  repo: Repo,
  added: Map<string, Map<number, string>>,
  read: (path: string) => Buffer | undefined,
  exceptions: Map<string, number>,
): string[] {
  const budget = new ExceptionBudget(exceptions);
  const failures: string[] = [];
  for (const [path, lines] of added) {
    if (path === repo.exceptions) {
      for (const [number, text] of lines) {
        if (text.trim().length > 0) failures.push(`${path}:${number}: new exception needs owner approval: ${text}`);
      }
      continue;
    }
    if (isOwnRecord(repo, path)) continue;
    const bytes = read(path);
    if (bytes === undefined) continue;
    const decoded = decodeCandidate(path, bytes);
    if (decoded.kind === "invalid") {
      failures.push(`${path}: not valid UTF-8; the comment gate cannot read it`);
      continue;
    }
    if (decoded.kind === "skip") continue;
    for (const line of fileComments(path, decoded.src)) {
      if (lines.has(line.number) && !budget.take(path, line)) {
        failures.push(`${path}:${line.number}: added comment (sha256 ${lineHash(line.text)}): ${line.text.trim()}`);
      }
    }
  }
  return failures;
}

export function diff(repo: Repo, range: DiffRange): string[] {
  const head: Source = range.kind === "staged" ? { kind: "index" } : { kind: "rev", rev: range.head };
  return diffFailures(
    repo,
    addedLines(repo.root, range),
    (path) => readSource(repo.root, head, path),
    loadExceptions(repo, head),
  );
}

interface Args {
  root: string;
  baseline: string;
  exceptions: string;
  command: string;
  rev?: string;
  staged: boolean;
  base?: string;
  head?: string;
}

function parseArgs(argv: string[]): Args {
  const args: Args = {
    root: spawnSync("git", ["rev-parse", "--show-toplevel"]).stdout.toString().trim() || ".",
    baseline: ".config/lint/comment-baseline.json",
    exceptions: ".config/lint/comment-exceptions",
    command: "check",
    staged: false,
  };
  let commandSeen = false;
  const rest = argv.values();
  for (const arg of rest) {
    if (arg === "--root") args.root = takeValue(rest, arg);
    else if (arg === "--baseline") args.baseline = takeValue(rest, arg);
    else if (arg === "--exceptions") args.exceptions = takeValue(rest, arg);
    else if (arg === "--rev") args.rev = takeValue(rest, arg);
    else if (arg === "--base") args.base = takeValue(rest, arg);
    else if (arg === "--head") args.head = takeValue(rest, arg);
    else if (arg === "--staged") args.staged = true;
    else if (!commandSeen && !arg.startsWith("-")) {
      args.command = arg;
      commandSeen = true;
    } else throw new Error(`unexpected argument ${arg}\n\n${USAGE}`);
  }
  return args;
}

function report(failures: string[], hint: string): number {
  if (failures.length === 0) return 0;
  for (const failure of failures) console.error(failure);
  console.error(`\n${hint}`);
  return 1;
}

function run(argv: string[]): number {
  const args = parseArgs(argv);
  const root = resolve(args.root);
  const repo: Repo = { root, baseline: args.baseline, exceptions: args.exceptions };
  const source: Source =
    args.rev !== undefined ? { kind: "rev", rev: args.rev } : args.staged ? { kind: "index" } : { kind: "worktree" };
  switch (args.command) {
    case "check":
      return report(
        check(repo, source, args.base),
        "New code carries no comments. A comment that must stay needs the owner's approval, recorded in the exceptions file.",
      );
    case "update":
      console.log(`baseline lowered by ${update(repo, source)} comment lines`);
      return 0;
    case "init": {
      const baseline = init(repo, source);
      const total = Object.values(baseline).reduce((sum, n) => sum + n, 0);
      console.log(`baseline written: ${Object.keys(baseline).length} files, ${total} comment lines`);
      return 0;
    }
    case "diff": {
      let range: DiffRange;
      if (args.staged && args.base === undefined && args.head === undefined) range = { kind: "staged" };
      else if (!args.staged && args.base !== undefined && args.head !== undefined) {
        range = { kind: "commits", base: args.base, head: args.head };
      } else throw new Error(`diff takes --staged or both --base and --head\n\n${USAGE}`);
      return report(
        diff(repo, range),
        "Added comments and exceptions need the owner's approval: add path<TAB>sha256<TAB>approval note to the exceptions file.",
      );
    }
    default:
      throw new Error(USAGE);
  }
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try {
    process.exitCode = run(process.argv.slice(2));
  } catch (err) {
    console.error(err instanceof Error ? err.message : String(err));
    process.exitCode = 2;
  }
}
