import { execFileSync, spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { existsSync, lstatSync, readFileSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";

export type Lang = "rust" | "shell" | "toml" | "yaml";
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

const EXTENSIONS: Record<string, Lang> = {
  rs: "rust",
  sh: "shell",
  bash: "shell",
  zsh: "shell",
  toml: "toml",
  yml: "yaml",
  yaml: "yaml",
};
const GENERATED_MARKERS = ["@generated", "DO NOT EDIT"];
const GENERATED_HEADER_CHARS = 512;
const SHELLS = new Set(["sh", "bash", "zsh", "dash"]);
const USAGE = `usage: comments.ts [--root DIR] [--baseline FILE] [--exceptions FILE] [COMMAND]

commands:
  check [--rev REV | --staged]   fail if any file has more comments than its baseline (default)
  update [--rev REV | --staged]  lower baseline counts to current; never raises
  init                           write the first baseline; refuses if one exists
  diff (--staged | --base REV --head REV)
                                 fail on any added comment line not in the exceptions file

exceptions file lines: path<TAB>sha256 of trimmed line<TAB>approval note`;

function fileName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

function extension(path: string): string | undefined {
  const name = fileName(path);
  const dot = name.lastIndexOf(".");
  return dot === -1 ? undefined : name.slice(dot + 1);
}

export function mayHoldComments(path: string): boolean {
  const ext = extension(path);
  return ext === undefined || ext in EXTENSIONS;
}

function isShellShebang(src: string): boolean {
  const first = src.slice(0, src.indexOf("\n") === -1 ? src.length : src.indexOf("\n"));
  return first.startsWith("#!") && first.split(/[\s/]+/).some((word) => SHELLS.has(word));
}

export function classify(path: string, src: string): Lang | undefined {
  const header = src.slice(0, GENERATED_HEADER_CHARS);
  if (GENERATED_MARKERS.some((marker) => header.includes(marker))) return undefined;
  const ext = extension(path);
  if (ext === undefined) return isShellShebang(src) ? "shell" : undefined;
  return EXTENSIONS[ext];
}

function isIdent(c: string | undefined): boolean {
  return c !== undefined && /[\p{L}\p{N}_]/u.test(c);
}

class Scanner {
  chars: string[];
  i = 0;
  line = 1;
  found = new Set<number>();

  constructor(src: string) {
    this.chars = [...src];
  }

  at(offset = 0): string | undefined {
    return this.chars[this.i + offset];
  }

  advance(count = 1): void {
    for (let k = 0; k < count && this.i < this.chars.length; k++) {
      if (this.chars[this.i] === "\n") this.line++;
      this.i++;
    }
  }

  skipToEndOfLine(): void {
    while (this.i < this.chars.length && this.at() !== "\n") this.i++;
  }

  done(): boolean {
    return this.i >= this.chars.length;
  }
}

function rustBlockComment(s: Scanner): void {
  s.found.add(s.line);
  s.advance(2);
  let depth = 1;
  while (!s.done() && depth > 0) {
    if (s.at() === "/" && s.at(1) === "*") {
      depth++;
      s.advance(2);
    } else if (s.at() === "*" && s.at(1) === "/") {
      depth--;
      s.advance(2);
    } else {
      s.advance();
      if (s.at(-1) === "\n") s.found.add(s.line);
    }
  }
}

function escapedString(s: Scanner): void {
  while (!s.done()) {
    const c = s.at();
    if (c === "\\") s.advance(2);
    else if (c === '"') return s.advance();
    else s.advance();
  }
}

function rawString(s: Scanner, hashes: number): void {
  const closing = '"' + "#".repeat(hashes);
  while (!s.done()) {
    if (s.chars.slice(s.i, s.i + closing.length).join("") === closing) return s.advance(closing.length);
    s.advance();
  }
}

function charOrLifetime(s: Scanner): void {
  if (s.at(1) === "\\") {
    s.advance(3);
    while (!s.done() && s.at() !== "'" && s.at() !== "\n") s.advance();
    s.advance();
  } else if (s.at(2) === "'") {
    s.advance(3);
  } else {
    s.advance();
  }
}

function prefixedString(s: Scanner, word: string): void {
  const next = s.at();
  if ((word === "b" || word === "c") && next === '"') {
    s.advance();
    escapedString(s);
    return;
  }
  if (!["r", "br", "cr"].includes(word) || (next !== '"' && next !== "#")) return;
  let hashes = 0;
  while (s.at(hashes) === "#") hashes++;
  if (s.at(hashes) !== '"') return;
  s.advance(hashes + 1);
  rawString(s, hashes);
}

function rust(src: string): Set<number> {
  const s = new Scanner(src);
  while (!s.done()) {
    const c = s.at();
    if (c === "/" && s.at(1) === "/") {
      s.found.add(s.line);
      s.skipToEndOfLine();
    } else if (c === "/" && s.at(1) === "*") {
      rustBlockComment(s);
    } else if (c === '"') {
      s.advance();
      escapedString(s);
    } else if (c === "'") {
      charOrLifetime(s);
    } else if (isIdent(c)) {
      const start = s.i;
      while (isIdent(s.at())) s.advance();
      prefixedString(s, s.chars.slice(start, s.i).join(""));
    } else {
      s.advance();
    }
  }
  return s.found;
}

interface Heredoc {
  delimiter: string;
  stripTabs: boolean;
}

function readHeredoc(chars: string[], start: number, pending: Heredoc[]): number {
  let i = start;
  const stripTabs = chars[i] === "-";
  if (stripTabs) i++;
  while (chars[i] !== undefined && /\s/.test(chars[i])) i++;
  const quoted = chars[i] === "'" || chars[i] === '"';
  if (quoted) i++;
  const from = i;
  while (isIdent(chars[i])) i++;
  const delimiter = chars.slice(from, i).join("");
  if (quoted) i++;
  if (delimiter.length > 0 && !/[0-9]/.test(delimiter[0])) pending.push({ delimiter, stripTabs });
  return i;
}

function shellLine(text: string, state: { quote?: string }, pending: Heredoc[]): boolean {
  const chars = [...text];
  let prev: string | undefined;
  let i = 0;
  while (i < chars.length) {
    const c = chars[i];
    if (state.quote === "'") {
      if (c === "'") state.quote = undefined;
    } else if (state.quote === '"') {
      if (c === "\\") {
        i += 2;
        continue;
      }
      if (c === '"') state.quote = undefined;
    } else if (c === "\\") {
      i += 2;
      prev = c;
      continue;
    } else if (c === "'" || c === '"') {
      state.quote = c;
    } else if (c === "#" && (prev === undefined || /\s/.test(prev) || ";|&(".includes(prev))) {
      return true;
    } else if (c === "<" && chars[i + 1] === "<" && chars[i + 2] !== "<") {
      i = readHeredoc(chars, i + 2, pending);
      prev = c;
      continue;
    }
    prev = c;
    i++;
  }
  return false;
}

function shell(src: string): Set<number> {
  const found = new Set<number>();
  const state: { quote?: string } = {};
  const pending: Heredoc[] = [];
  let heredoc: Heredoc | undefined;
  src.split("\n").forEach((text, index) => {
    const number = index + 1;
    if (heredoc !== undefined) {
      const body = heredoc.stripTabs ? text.replace(/^\t+/, "") : text;
      if (body === heredoc.delimiter) heredoc = pending.shift();
      return;
    }
    if (number === 1 && text.startsWith("#!")) return;
    if (shellLine(text, state, pending)) found.add(number);
    if (state.quote === undefined) heredoc = pending.shift();
  });
  return found;
}

function tomlString(s: Scanner, quote: string): void {
  const triple = s.at(1) === quote && s.at(2) === quote;
  if (triple) {
    s.advance(3);
    while (!s.done()) {
      if (quote === '"' && s.at() === "\\") s.advance(2);
      else if (s.at() === quote && s.at(1) === quote && s.at(2) === quote) return s.advance(3);
      else s.advance();
    }
    return;
  }
  s.advance();
  while (!s.done() && s.at() !== "\n") {
    if (quote === '"' && s.at() === "\\") s.advance(2);
    else if (s.at() === quote) return s.advance();
    else s.advance();
  }
}

function toml(src: string): Set<number> {
  const s = new Scanner(src);
  while (!s.done()) {
    const c = s.at();
    if (c === "#") {
      s.found.add(s.line);
      s.skipToEndOfLine();
    } else if (c === '"' || c === "'") {
      tomlString(s, c);
    } else {
      s.advance();
    }
  }
  return s.found;
}

function yamlLine(text: string): boolean {
  let quote: string | undefined;
  let prev: string | undefined;
  let escaped = false;
  for (const c of text) {
    if (quote !== undefined) {
      if (escaped) escaped = false;
      else if (quote === '"' && c === "\\") escaped = true;
      else if (c === quote) quote = undefined;
    } else if (c === "#" && (prev === undefined || /\s/.test(prev))) {
      return true;
    } else if ((c === "'" || c === '"') && (prev === undefined || /\s/.test(prev) || "[{,:".includes(prev))) {
      quote = c;
    }
    prev = c;
  }
  return false;
}

function yaml(src: string): Set<number> {
  const found = new Set<number>();
  src.split("\n").forEach((text, index) => {
    if (yamlLine(text)) found.add(index + 1);
  });
  return found;
}

const LEXERS: Record<Lang, (src: string) => Set<number>> = { rust, shell, toml, yaml };

export function commentLines(lang: Lang, src: string): number[] {
  return [...LEXERS[lang](src)].sort((a, b) => a - b);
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

export function parseExceptions(text: string): Set<string> {
  const approved = new Set<string>();
  text.split("\n").forEach((line, index) => {
    if (line.trim().length === 0) return;
    const [path, hash, ...rest] = line.split("\t");
    const note = rest.join("\t").trim();
    if (path === undefined || hash === undefined || rest.length === 0) {
      throw new Error(`exceptions line ${index + 1}: expected path<TAB>sha256<TAB>approval note`);
    }
    if (note.length === 0) throw new Error(`exceptions line ${index + 1}: approval note is empty`);
    approved.add(`${path}\t${hash}`);
  });
  return approved;
}

function git(root: string, args: string[], input?: string): Buffer {
  return execFileSync("git", ["-C", root, ...args], { input, maxBuffer: 1 << 30 });
}

function objectName(source: Source, path: string): string {
  return `${source.kind === "rev" ? source.rev : ""}:${path}`;
}

function catFileBatch(root: string, objects: string[]): (string | undefined)[] {
  if (objects.length === 0) return [];
  const out = git(root, ["cat-file", "--batch"], objects.map((o) => `${o}\n`).join(""));
  const blobs: (string | undefined)[] = [];
  let offset = 0;
  for (let k = 0; k < objects.length; k++) {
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
    blobs.push(fields[1] === "blob" ? decodeUtf8(body) : undefined);
  }
  return blobs;
}

function decodeUtf8(bytes: Buffer): string | undefined {
  try {
    return new TextDecoder("utf-8", { fatal: true }).decode(bytes);
  } catch {
    return undefined;
  }
}

function readWorktree(root: string, path: string): string | undefined {
  const full = join(root, path);
  if (!existsSync(full) || !lstatSync(full).isFile()) return undefined;
  return decodeUtf8(readFileSync(full));
}

function listPaths(root: string, source: Source): string[] {
  const listing =
    source.kind === "rev"
      ? git(root, ["ls-tree", "-r", "-z", "--name-only", source.rev])
      : git(root, ["ls-files", "-z"]);
  return listing.toString().split("\0").filter((p) => p.length > 0 && mayHoldComments(p));
}

export function sourceFiles(root: string, source: Source): [string, string][] {
  const paths = listPaths(root, source);
  const contents =
    source.kind === "worktree"
      ? paths.map((p) => readWorktree(root, p))
      : catFileBatch(root, paths.map((p) => objectName(source, p)));
  return paths.flatMap((p, k) => (contents[k] === undefined ? [] : [[p, contents[k]] as [string, string]]));
}

function readSource(root: string, source: Source, path: string): string | undefined {
  return source.kind === "worktree" ? readWorktree(root, path) : catFileBatch(root, [objectName(source, path)])[0];
}

export function parseAddedLines(diff: string): Map<string, Set<number>> {
  const added = new Map<string, Set<number>>();
  let path: string | undefined;
  let next = 0;
  for (const line of diff.split("\n")) {
    if (line.startsWith("+++ ")) {
      const target = line.slice(4);
      path = target.startsWith("b/") ? target.slice(2) : undefined;
    } else if (line.startsWith("@@ ")) {
      next = Number(/\+(\d+)/.exec(line)?.[1] ?? "0");
    } else if (line.startsWith("+") && path !== undefined) {
      if (!added.has(path)) added.set(path, new Set());
      added.get(path)?.add(next);
      next++;
    }
  }
  return added;
}

function addedLines(root: string, range: DiffRange): Map<string, Set<number>> {
  const args = ["-c", "core.quotePath=false", "diff", "--unified=0", "--no-color", "--no-ext-diff", "--diff-filter=AMR"];
  args.push(range.kind === "staged" ? "--cached" : `${range.base}...${range.head}`);
  return parseAddedLines(git(root, args).toString());
}

function loadBaseline(repo: Repo): Baseline {
  return existsSync(repo.baseline) ? (JSON.parse(readFileSync(repo.baseline, "utf8")) as Baseline) : {};
}

function loadExceptions(repo: Repo): Set<string> {
  return existsSync(repo.exceptions) ? parseExceptions(readFileSync(repo.exceptions, "utf8")) : new Set();
}

function writeBaseline(repo: Repo, baseline: Baseline): void {
  const sorted = Object.fromEntries(Object.entries(baseline).sort(([a], [b]) => (a < b ? -1 : a > b ? 1 : 0)));
  writeFileSync(repo.baseline, `${JSON.stringify(sorted, null, 2)}\n`);
}

function isOwnRecord(repo: Repo, path: string): boolean {
  const full = resolve(repo.root, path);
  return full === resolve(repo.baseline) || full === resolve(repo.exceptions);
}

function approves(exceptions: Set<string>, path: string, line: CommentLine): boolean {
  return exceptions.has(`${path}\t${lineHash(line.text)}`);
}

export function scan(repo: Repo, source: Source): Map<string, CommentLine[]> {
  const exceptions = loadExceptions(repo);
  const found = new Map<string, CommentLine[]>();
  for (const [path, src] of sourceFiles(repo.root, source)) {
    if (isOwnRecord(repo, path)) continue;
    const lines = fileComments(path, src).filter((line) => !approves(exceptions, path, line));
    if (lines.length > 0) found.set(path, lines);
  }
  return found;
}

export function check(repo: Repo, source: Source): string[] {
  const baseline = loadBaseline(repo);
  const current = scan(repo, source);
  const failures: string[] = [];
  for (const [path, lines] of current) {
    const allowed = baseline[path] ?? 0;
    if (lines.length <= allowed) continue;
    failures.push(`${path}: ${lines.length} comment lines, baseline allows ${allowed}`);
    failures.push(...lines.map((line) => `${path}:${line.number}: ${line.text.trim()}`));
  }
  for (const [path, allowed] of Object.entries(baseline)) {
    const count = current.get(path)?.length ?? 0;
    if (count < allowed) {
      failures.push(`${path}: ${count} comment lines, baseline still records ${allowed}; run update to lower it`);
    }
  }
  return failures;
}

export function update(repo: Repo, source: Source): number {
  const baseline = loadBaseline(repo);
  const current = scan(repo, source);
  const lowered: Baseline = {};
  let removed = 0;
  for (const [path, allowed] of Object.entries(baseline)) {
    const count = Math.min(current.get(path)?.length ?? 0, allowed);
    removed += allowed - count;
    if (count > 0) lowered[path] = count;
  }
  writeBaseline(repo, lowered);
  return removed;
}

export function init(repo: Repo, source: Source): Baseline {
  if (existsSync(repo.baseline)) throw new Error(`${repo.baseline} already exists; init never overwrites a baseline`);
  const baseline: Baseline = {};
  for (const [path, lines] of scan(repo, source)) baseline[path] = lines.length;
  writeBaseline(repo, baseline);
  return baseline;
}

export function diff(repo: Repo, range: DiffRange): string[] {
  const exceptions = loadExceptions(repo);
  const head: Source = range.kind === "staged" ? { kind: "index" } : { kind: "rev", rev: range.head };
  const failures: string[] = [];
  for (const [path, added] of addedLines(repo.root, range)) {
    if (isOwnRecord(repo, path)) continue;
    const src = readSource(repo.root, head, path);
    if (src === undefined) continue;
    for (const line of fileComments(path, src)) {
      if (added.has(line.number) && !approves(exceptions, path, line)) {
        failures.push(`${path}:${line.number}: added comment (sha256 ${lineHash(line.text)}): ${line.text.trim()}`);
      }
    }
  }
  return failures;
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
  for (let k = 0; k < argv.length; k++) {
    const arg = argv[k];
    const value = (): string => {
      const v = argv[++k];
      if (v === undefined) throw new Error(`${arg} needs a value`);
      return v;
    };
    if (arg === "--root") args.root = value();
    else if (arg === "--baseline") args.baseline = value();
    else if (arg === "--exceptions") args.exceptions = value();
    else if (arg === "--rev") args.rev = value();
    else if (arg === "--base") args.base = value();
    else if (arg === "--head") args.head = value();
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
  const repo: Repo = {
    root: args.root,
    baseline: resolve(args.root, args.baseline),
    exceptions: resolve(args.root, args.exceptions),
  };
  const source: Source =
    args.rev !== undefined ? { kind: "rev", rev: args.rev } : args.staged ? { kind: "index" } : { kind: "worktree" };
  switch (args.command) {
    case "check":
      return report(
        check(repo, source),
        "New code carries no comments. A comment that must stay needs the user's approval, recorded in the exceptions file.",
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
        "Added comments need the user's approval: add path<TAB>sha256<TAB>approval note to the exceptions file.",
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
