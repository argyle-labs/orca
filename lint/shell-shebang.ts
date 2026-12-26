import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { fileURLToPath } from "node:url";

export const SHELL_INTERPRETERS: ReadonlySet<string> = new Set(["sh", "bash", "dash", "ksh", "ash"]);
const ENV_OPTIONS_WITH_ARGUMENT = new Set(["-u", "-C", "-P", "--unset", "--chdir"]);
const ENV_SPLIT_STRING = new Set(["-S", "--split-string"]);

function basename(path: string | undefined): string {
  return (path ?? "").split("/").pop() ?? "";
}

function afterEnv(words: string[]): string[] {
  const rest = words.slice(1);
  let word = rest[0];
  while (word !== undefined) {
    if (ENV_SPLIT_STRING.has(word)) rest.shift();
    else if (word.startsWith("--split-string=")) rest[0] = word.slice("--split-string=".length);
    else if (word.startsWith("-S")) rest[0] = word.slice(2);
    else if (ENV_OPTIONS_WITH_ARGUMENT.has(word)) rest.splice(0, 2);
    else if (word.startsWith("-") || word.includes("=")) rest.shift();
    else break;
    word = rest[0];
  }
  return rest;
}

export function shebangInterpreter(src: string): string | undefined {
  const end = src.indexOf("\n");
  const first = (end === -1 ? src : src.slice(0, end)).replace(/\r$/, "");
  if (!first.startsWith("#!")) return undefined;
  let words = first.slice(2).trim().split(/\s+/).filter((word) => word !== "");
  if (basename(words[0]) === "env") words = afterEnv(words);
  if (basename(words[0]) === "busybox") words = words.slice(1);
  return words.length > 0 ? basename(words[0]) : undefined;
}

export function isShellShebang(src: string, shells: ReadonlySet<string> = SHELL_INTERPRETERS): boolean {
  const interpreter = shebangInterpreter(src);
  return interpreter !== undefined && shells.has(interpreter);
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  for (const path of process.argv.slice(2)) {
    if (isShellShebang(readFileSync(path, "utf8"))) process.stdout.write(`${path}\0`);
  }
}
