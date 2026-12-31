import { readFileSync } from "node:fs";
import { join, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { ROOT, repoSources } from "./repo-paths.ts";

const KEYED_OPEN = "open_encrypted";
const RAW_OPEN = "Connection::open(";
const ORCA_DB_MARKERS = ["orca.db", "APP_DB_FILE"];
const BINDING_LOOKBACK = 3;
const DB_CRATE = "projects/db/";

const BANNED_SUBSCRIBER_PATHS = [
  "tracing_subscriber",
  "tracing::subscriber",
  "set_global_default",
  "dispatcher::set_default",
  "dispatcher::with_default",
];
const SINK = "projects/scrub/src/sink.rs";

export function opensOrcaDbRaw(text: string): boolean {
  const lines = text.split("\n");
  return lines.some(
    (line, at) =>
      line.includes(RAW_OPEN) &&
      lines
        .slice(Math.max(0, at - BINDING_LOOKBACK), at + 1)
        .some((window) => ORCA_DB_MARKERS.some((marker) => window.includes(marker))),
  );
}

export function opensOrcaDb(text: string): boolean {
  return text.includes(KEYED_OPEN) || opensOrcaDbRaw(text);
}

function importsSubscriberFromBraces(text: string): boolean {
  const opener = "tracing::{";
  for (let at = text.indexOf(opener); at !== -1; at = text.indexOf(opener, at + 1)) {
    const close = text.indexOf("}", at);
    if (close === -1) continue;
    const group = text.slice(at, close);
    if (
      group.includes("subscriber") ||
      group.includes("dispatcher::set_default") ||
      group.includes("dispatcher::with_default")
    )
      return true;
  }
  return false;
}

export function bypassesTheSink(text: string): boolean {
  return BANNED_SUBSCRIBER_PATHS.some((path) => text.includes(path)) || importsSubscriberFromBraces(text);
}

export function check(root: string = ROOT): string[] {
  const rust = repoSources(root).filter((path) => path.endsWith(".rs"));
  const dbOffenders = rust
    .filter((path) => !path.startsWith(DB_CRATE))
    .filter((path) => opensOrcaDb(readFileSync(join(root, path), "utf8")));
  const sinkOffenders = rust
    .filter((path) => path !== SINK)
    .filter((path) => bypassesTheSink(readFileSync(join(root, path), "utf8")));
  const errors: string[] = [];
  if (dbOffenders.length > 0) {
    errors.push(`the orca db is opened outside the db crate; go through db::open_default: ${dbOffenders.join(", ")}`);
  }
  if (sinkOffenders.length > 0) {
    errors.push(
      `these build or install their own tracing subscriber; go through scrub::sink so every log is redacted: ${sinkOffenders.join(", ")}`,
    );
  }
  return errors;
}

if (process.argv[1] !== undefined && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  const errors = check();
  for (const error of errors) process.stderr.write(`${error}\n`);
  process.exitCode = errors.length > 0 ? 1 : 0;
}
