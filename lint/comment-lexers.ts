import { SHELL_INTERPRETERS, isShellShebang } from "./shell-shebang.ts";

export type Lang =
  | "rust"
  | "shell"
  | "toml"
  | "yaml"
  | "js"
  | "svelte"
  | "html"
  | "dockerfile"
  | "makefile"
  | "python"
  | "nix"
  | "ini";

const EXTENSIONS: Record<string, Lang> = {
  rs: "rust",
  sh: "shell",
  bash: "shell",
  zsh: "shell",
  toml: "toml",
  yml: "yaml",
  yaml: "yaml",
  js: "js",
  mjs: "js",
  cjs: "js",
  jsx: "js",
  ts: "js",
  mts: "js",
  cts: "js",
  tsx: "js",
  svelte: "svelte",
  html: "html",
  htm: "html",
  dockerfile: "dockerfile",
  mk: "makefile",
  py: "python",
  nix: "nix",
  ini: "ini",
};
const SHELLS = new Set([...SHELL_INTERPRETERS, "zsh"]);
const GENERATED_HEADER = /^\s*(?:\/\/|#|\/\*|<!--|;)\s*(?:@generated\b|DO NOT EDIT\b)/;
const REGEX_PRECEDERS = "(,=:[!&|?{};+-*%<>~^";
const REGEX_KEYWORDS = new Set([
  "return",
  "typeof",
  "instanceof",
  "in",
  "of",
  "new",
  "delete",
  "void",
  "throw",
  "case",
  "do",
  "else",
  "yield",
  "await",
]);
const HAKARI_MARKER = /^### (?:BEGIN|END) HAKARI SECTION$/;
const DOCKER_DIRECTIVE = /^#\s*(?:syntax|escape|check)\s*=/i;

function fileName(path: string): string {
  return path.slice(path.lastIndexOf("/") + 1);
}

export function langForPath(path: string): Lang | "extensionless" | undefined {
  const name = fileName(path);
  if (name === "Dockerfile" || name.startsWith("Dockerfile.")) return "dockerfile";
  if (name === "Makefile" || name === "GNUmakefile" || name === "makefile") return "makefile";
  const dot = name.lastIndexOf(".");
  if (dot <= 0) return "extensionless";
  return EXTENSIONS[name.slice(dot + 1).toLowerCase()];
}

export function isGenerated(src: string): boolean {
  const end = src.indexOf("\n");
  return GENERATED_HEADER.test(end === -1 ? src : src.slice(0, end));
}

export function classify(path: string, src: string): Lang | undefined {
  if (isGenerated(src)) return undefined;
  const lang = langForPath(path);
  if (lang === "extensionless") return isShellShebang(src, SHELLS) ? "shell" : undefined;
  return lang;
}

function isIdent(c: string | undefined): boolean {
  return c !== undefined && /[\p{L}\p{N}_$]/u.test(c);
}

function isSpace(c: string | undefined): boolean {
  return c !== undefined && /\s/.test(c);
}

class Scanner {
  chars: string[];
  i = 0;
  line = 1;
  found = new Set<number>();

  constructor(src: string) {
    this.chars = Array.from(src);
  }

  at(offset = 0): string | undefined {
    return this.chars[this.i + offset];
  }

  startsWith(text: string): boolean {
    return this.chars.slice(this.i, this.i + text.length).join("") === text;
  }

  advance(count = 1): void {
    for (let k = 0; k < count && this.i < this.chars.length; k++) {
      if (this.chars[this.i] === "\n") this.line++;
      this.i++;
    }
  }

  markUntil(end: string): void {
    this.found.add(this.line);
    while (!this.done() && !this.startsWith(end)) {
      this.advance();
      if (this.at(-1) === "\n") this.found.add(this.line);
    }
    this.advance(end.length);
  }

  lineComment(): void {
    this.found.add(this.line);
    while (!this.done() && this.at() !== "\n") this.i++;
  }

  quoted(quote: string, multiline: boolean): void {
    this.advance();
    while (!this.done()) {
      const c = this.at();
      if (c === "\\") this.advance(2);
      else if (c === quote) {
        this.advance();
        return;
      } else if (c === "\n" && !multiline) return;
      else this.advance();
    }
  }

  done(): boolean {
    return this.i >= this.chars.length;
  }
}

function rustNestedBlock(s: Scanner, mark = true): void {
  if (mark) s.found.add(s.line);
  s.advance(2);
  let depth = 1;
  while (!s.done() && depth > 0) {
    if (s.startsWith("/*")) {
      depth++;
      s.advance(2);
    } else if (s.startsWith("*/")) {
      depth--;
      s.advance(2);
    } else {
      s.advance();
      if (mark && s.at(-1) === "\n") s.found.add(s.line);
    }
  }
}

const RUST_QUOTE_MACROS = new Set(["quote", "quote_spanned", "parse_quote", "parse_quote_spanned"]);

function rustDocLineToken(s: Scanner): boolean {
  return s.startsWith("//!") || (s.startsWith("///") && s.at(3) !== "/");
}

function rustDocBlockToken(s: Scanner): boolean {
  return s.startsWith("/*!") || (s.startsWith("/**") && s.at(3) !== "*" && s.at(3) !== "/");
}

function rustQuoteOpener(s: Scanner): number | undefined {
  let k = 0;
  while (isSpace(s.at(k))) k++;
  if (s.at(k) !== "!") return undefined;
  k++;
  while (isSpace(s.at(k))) k++;
  const open = s.at(k);
  return open === "(" || open === "{" || open === "[" ? k + 1 : undefined;
}

function rustRaw(s: Scanner, hashes: number): void {
  const closing = '"' + "#".repeat(hashes);
  while (!s.done()) {
    if (s.startsWith(closing)) {
      s.advance(closing.length);
      return;
    }
    s.advance();
  }
}

function rustCharOrLifetime(s: Scanner): void {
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

function rustPrefixed(s: Scanner, word: string): void {
  const next = s.at();
  if ((word === "b" || word === "c") && next === '"') {
    s.quoted('"', true);
    return;
  }
  if (!["r", "br", "cr"].includes(word) || (next !== '"' && next !== "#")) return;
  let hashes = 0;
  while (s.at(hashes) === "#") hashes++;
  if (s.at(hashes) !== '"') return;
  s.advance(hashes + 1);
  rustRaw(s, hashes);
}

function blank(code: string[], from: number, to: number): void {
  for (let k = from; k < to; k++) if (code[k] !== "\n") code[k] = " ";
}

function rustScan(src: string): { found: Set<number>; code: string } {
  const s = new Scanner(src);
  const code = [...s.chars];
  let quoteDepth = 0;
  while (!s.done()) {
    const c = s.at();
    const start = s.i;
    if (quoteDepth > 0 && rustDocLineToken(s)) {
      while (!s.done() && s.at() !== "\n") s.i++;
    } else if (s.startsWith("//")) s.lineComment();
    else if (s.startsWith("/*")) rustNestedBlock(s, quoteDepth === 0 || !rustDocBlockToken(s));
    else if (c === '"') s.quoted('"', true);
    else if (c === "'") rustCharOrLifetime(s);
    else if (isIdent(c)) {
      while (isIdent(s.at())) s.advance();
      const word = s.chars.slice(start, s.i).join("");
      const opener = quoteDepth === 0 && RUST_QUOTE_MACROS.has(word) ? rustQuoteOpener(s) : undefined;
      if (opener !== undefined) {
        s.advance(opener);
        quoteDepth = 1;
        continue;
      }
      const literal = s.i;
      rustPrefixed(s, word);
      blank(code, literal, s.i);
      continue;
    } else {
      if (quoteDepth > 0 && (c === "(" || c === "{" || c === "[")) quoteDepth++;
      if (quoteDepth > 0 && (c === ")" || c === "}" || c === "]")) quoteDepth--;
      s.advance();
      continue;
    }
    blank(code, start, s.i);
  }
  return { found: s.found, code: code.join("") };
}

function rust(src: string): Set<number> {
  return rustScan(src).found;
}

export function rustCode(src: string): string {
  return rustScan(src).code;
}

interface Heredoc {
  delimiter: string;
  stripTabs: boolean;
}

export interface ShellState {
  quote?: "'" | '"' | "$'" | undefined;
  arith: number;
  pending: Heredoc[];
}

function readHeredoc(chars: string[], start: number, pending: Heredoc[]): number {
  let i = start;
  const stripTabs = chars[i] === "-";
  if (stripTabs) i++;
  while (isSpace(chars[i])) i++;
  const quoted = chars[i] === "'" || chars[i] === '"';
  if (quoted) i++;
  const from = i;
  while (/[\p{L}\p{N}_]/u.test(chars[i] ?? "")) i++;
  const delimiter = chars.slice(from, i).join("");
  if (quoted) i++;
  if (delimiter.length > 0 && !/^[0-9]/.test(delimiter)) pending.push({ delimiter, stripTabs });
  return i;
}

function shellQuoted(state: ShellState, chars: string[], i: number): number {
  const c = chars[i];
  if (state.quote === "'") {
    if (c === "'") state.quote = undefined;
    return i + 1;
  }
  if (c === "\\") return i + 2;
  if ((state.quote === '"' && c === '"') || (state.quote === "$'" && c === "'")) state.quote = undefined;
  return i + 1;
}

export function shellLine(text: string, state: ShellState): boolean {
  const chars = Array.from(text);
  let prev: string | undefined;
  let i = 0;
  while (i < chars.length) {
    if (state.quote !== undefined) {
      i = shellQuoted(state, chars, i);
      prev = "x";
      continue;
    }
    const c = chars[i];
    const next = chars[i + 1];
    if (c === "\\") {
      i += 2;
      prev = c;
      continue;
    }
    if (c === "$" && next === "'") {
      state.quote = "$'";
      i += 2;
      prev = "x";
      continue;
    }
    if (c === "(" && next === "(") {
      state.arith++;
      i += 2;
      prev = "(";
      continue;
    }
    if (c === ")" && next === ")" && state.arith > 0) {
      state.arith--;
      i += 2;
      prev = ")";
      continue;
    }
    if (c === "'" || c === '"') state.quote = c;
    else if (c === "#" && (prev === undefined || isSpace(prev) || ";|&(".includes(prev))) return true;
    else if (c === "<" && next === "<" && chars[i + 2] !== "<" && state.arith === 0) {
      i = readHeredoc(chars, i + 2, state.pending);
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
  const state: ShellState = { arith: 0, pending: [] };
  let heredoc: Heredoc | undefined;
  src.split("\n").forEach((text, index) => {
    const number = index + 1;
    if (heredoc !== undefined) {
      const body = heredoc.stripTabs ? text.replace(/^\t+/, "") : text;
      if (body === heredoc.delimiter) heredoc = state.pending.shift();
      return;
    }
    if (number === 1 && text.startsWith("#!")) return;
    if (shellLine(text, state)) found.add(number);
    if (state.quote === undefined) heredoc = state.pending.shift();
  });
  return found;
}

function tomlString(s: Scanner, quote: string): void {
  if (s.at(1) === quote && s.at(2) === quote) {
    s.advance(3);
    const closing = quote.repeat(3);
    while (!s.done()) {
      if (quote === '"' && s.at() === "\\") s.advance(2);
      else if (s.startsWith(closing)) {
        s.advance(3);
        return;
      } else s.advance();
    }
    return;
  }
  if (quote === '"') {
    s.quoted('"', false);
    return;
  }
  s.advance();
  while (!s.done() && s.at() !== "\n") {
    if (s.at() === quote) {
      s.advance();
      return;
    }
    s.advance();
  }
}

function restOfLine(s: Scanner): string {
  const end = s.chars.indexOf("\n", s.i);
  return s.chars.slice(s.i, end === -1 ? undefined : end).join("");
}

function toml(src: string): Set<number> {
  const s = new Scanner(src);
  while (!s.done()) {
    const c = s.at();
    if (c === "#" && HAKARI_MARKER.test(restOfLine(s))) s.advance(restOfLine(s).length);
    else if (c === "#") s.lineComment();
    else if (c === '"' || c === "'") tomlString(s, c);
    else s.advance();
  }
  return s.found;
}

function yamlOpensQuote(prev: string | undefined, lastSignificant: string | undefined): boolean {
  if (lastSignificant === undefined) return true;
  if ("[{,".includes(lastSignificant)) return true;
  return (lastSignificant === ":" || lastSignificant === "-" || lastSignificant === "?") && isSpace(prev);
}

export function yamlLine(text: string): boolean {
  let quote: string | undefined;
  let prev: string | undefined;
  let lastSignificant: string | undefined;
  let escaped = false;
  for (const c of text) {
    if (quote !== undefined) {
      if (escaped) escaped = false;
      else if (quote === '"' && c === "\\") escaped = true;
      else if (c === quote) quote = undefined;
    } else if (c === "#" && (prev === undefined || isSpace(prev))) {
      return true;
    } else if ((c === "'" || c === '"') && yamlOpensQuote(prev, lastSignificant)) {
      quote = c;
    }
    if (!isSpace(c)) lastSignificant = c;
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

function jsRegex(s: Scanner): void {
  s.advance();
  let inClass = false;
  while (!s.done() && s.at() !== "\n") {
    const c = s.at();
    if (c === "\\") {
      s.advance(2);
      continue;
    }
    s.advance();
    if (c === "[") inClass = true;
    else if (c === "]") inClass = false;
    else if (c === "/" && !inClass) break;
  }
  while (isIdent(s.at())) s.advance();
}

function js(src: string): Set<number> {
  const s = new Scanner(src);
  const templates: number[] = [];
  let inTemplate = false;
  let lastSignificant: string | undefined;
  let lastWord = "";
  while (!s.done()) {
    const c = s.at();
    if (inTemplate) {
      if (c === "\\") s.advance(2);
      else if (c === "`") {
        inTemplate = false;
        s.advance();
        lastSignificant = "`";
      } else if (s.startsWith("${")) {
        templates.push(0);
        inTemplate = false;
        s.advance(2);
        lastSignificant = "{";
      } else s.advance();
      continue;
    }
    if (s.startsWith("//")) {
      s.lineComment();
      continue;
    }
    if (s.startsWith("/*")) {
      s.markUntil("*/");
      continue;
    }
    if (c === "/") {
      const regexAllowed =
        lastSignificant === undefined ||
        REGEX_PRECEDERS.includes(lastSignificant) ||
        (isIdent(lastSignificant) && REGEX_KEYWORDS.has(lastWord));
      if (regexAllowed) {
        jsRegex(s);
        lastSignificant = "x";
        lastWord = "";
        continue;
      }
    }
    if (c === "'" || c === '"') {
      s.quoted(c, false);
      lastSignificant = "x";
      lastWord = "";
      continue;
    }
    if (c === "`") {
      inTemplate = true;
      s.advance();
      continue;
    }
    const depth = templates.at(-1);
    if (c === "{" && depth !== undefined) templates[templates.length - 1] = depth + 1;
    if (c === "}" && depth !== undefined) {
      if (depth === 0) {
        templates.pop();
        inTemplate = true;
        s.advance();
        continue;
      }
      templates[templates.length - 1] = depth - 1;
    }
    if (isIdent(c)) {
      const start = s.i;
      while (isIdent(s.at())) s.advance();
      lastWord = s.chars.slice(start, s.i).join("");
      lastSignificant = "a";
      continue;
    }
    if (!isSpace(c)) {
      lastSignificant = c;
      lastWord = "";
    }
    s.advance();
  }
  return s.found;
}

function css(src: string): Set<number> {
  const s = new Scanner(src);
  while (!s.done()) {
    const c = s.at();
    if (s.startsWith("/*")) s.markUntil("*/");
    else if (c === "'" || c === '"') s.quoted(c, false);
    else s.advance();
  }
  return s.found;
}

function findCaseInsensitive(chars: string[], text: string, from: number): number {
  const haystack = chars.slice(from).join("").toLowerCase();
  const at = haystack.indexOf(text);
  return at === -1 ? -1 : from + Array.from(haystack.slice(0, at)).length;
}

function embedded(s: Scanner, tag: string, lexer: (src: string) => Set<number>): void {
  const open = findCaseInsensitive(s.chars, ">", s.i);
  if (open === -1) {
    s.advance(s.chars.length);
    return;
  }
  s.advance(open + 1 - s.i);
  const close = findCaseInsensitive(s.chars, `</${tag}`, s.i);
  const end = close === -1 ? s.chars.length : close;
  const startLine = s.line;
  for (const line of lexer(s.chars.slice(s.i, end).join(""))) s.found.add(startLine + line - 1);
  s.advance(end - s.i);
}

function markup(src: string): Set<number> {
  const s = new Scanner(src);
  while (!s.done()) {
    if (s.startsWith("<!--")) {
      s.markUntil("-->");
      continue;
    }
    if (s.at() === "<") {
      const head = s.chars.slice(s.i, s.i + 8).join("").toLowerCase();
      if (/^<script[\s>]/.test(head)) {
        embedded(s, "script", js);
        continue;
      }
      if (/^<style[\s>]/.test(head)) {
        embedded(s, "style", css);
        continue;
      }
    }
    s.advance();
  }
  return s.found;
}

function dockerfile(src: string): Set<number> {
  const found = new Set<number>();
  let inPreamble = true;
  src.split("\n").forEach((text, index) => {
    const trimmed = text.trim();
    if (trimmed.length === 0) return;
    if (inPreamble && DOCKER_DIRECTIVE.test(trimmed)) return;
    inPreamble = false;
    if (trimmed.startsWith("#")) found.add(index + 1);
  });
  return found;
}

function makefile(src: string): Set<number> {
  const found = new Set<number>();
  src.split("\n").forEach((text, index) => {
    if (text.startsWith("\t")) {
      if (shellLine(text, { arith: 0, pending: [] })) found.add(index + 1);
      return;
    }
    if (/(^|[^\\])#/.test(text)) found.add(index + 1);
  });
  return found;
}

function pythonString(s: Scanner, quote: string): void {
  if (s.at(1) === quote && s.at(2) === quote) {
    s.advance(3);
    const closing = quote.repeat(3);
    while (!s.done()) {
      if (s.at() === "\\") s.advance(2);
      else if (s.startsWith(closing)) {
        s.advance(3);
        return;
      } else s.advance();
    }
    return;
  }
  s.quoted(quote, false);
}

function python(src: string): Set<number> {
  const s = new Scanner(src);
  while (!s.done()) {
    const c = s.at();
    if (c === "#") {
      if (s.line === 1 && s.i === 0 && s.at(1) === "!") {
        while (!s.done() && s.at() !== "\n") s.i++;
      } else s.lineComment();
    } else if (c === "'" || c === '"') pythonString(s, c);
    else if (isIdent(c)) {
      while (isIdent(s.at())) s.advance();
    } else s.advance();
  }
  return s.found;
}

function nixIndented(s: Scanner): void {
  s.advance(2);
  while (!s.done()) {
    if (s.startsWith("'''") || s.startsWith("''$") || s.startsWith("''\\")) s.advance(3);
    else if (s.startsWith("''")) {
      s.advance(2);
      return;
    } else s.advance();
  }
}

function nix(src: string): Set<number> {
  const s = new Scanner(src);
  while (!s.done()) {
    const c = s.at();
    if (c === "#") s.lineComment();
    else if (s.startsWith("/*")) s.markUntil("*/");
    else if (c === '"') s.quoted('"', true);
    else if (s.startsWith("''")) nixIndented(s);
    else s.advance();
  }
  return s.found;
}

function ini(src: string): Set<number> {
  const found = new Set<number>();
  src.split("\n").forEach((text, index) => {
    if (/^\s*[;#]/.test(text)) found.add(index + 1);
  });
  return found;
}

const LEXERS: Record<Lang, (src: string) => Set<number>> = {
  rust,
  shell,
  toml,
  yaml,
  js,
  svelte: markup,
  html: markup,
  dockerfile,
  makefile,
  python,
  nix,
  ini,
};

export function commentLines(lang: Lang, src: string): number[] {
  return [...LEXERS[lang](src)].sort((a, b) => a - b);
}
