import assert from "node:assert/strict";
import { test } from "node:test";
import { check, citations, lineCount, referencedPaths } from "./repo-paths.ts";
import { bypassesTheSink, check as checkSources, opensOrcaDb } from "./source-discipline.ts";

await test("a path reference is recognised only inside backticks", () => {
  const found = referencedPaths("see `projects/db/src/lib.rs` and projects/nope/x.rs");
  assert.deepEqual([...found], ["projects/db/src/lib.rs"]);
});

await test("trailing prose punctuation is not part of the path", () => {
  assert.ok(referencedPaths("in `projects/db/src/lib.rs`.").has("projects/db/src/lib.rs"));
  assert.ok(referencedPaths("(`docs/mesh.md`),").has("docs/mesh.md"));
  assert.equal(referencedPaths("`projects/*/src/lib.rs`").size, 0);
  assert.equal(referencedPaths("`projects/system/src/{a,b}.rs`").size, 0);
  assert.ok(referencedPaths("`projects/db/src/lib.rs::migrate`").has("projects/db/src/lib.rs"));
});

await test("plugin-authoring citations keep their line numbers", () => {
  assert.deepEqual(citations("see (../projects/a/src/lib.rs:12) and `projects/b/README.md`"), [
    { path: "projects/a/src/lib.rs", line: 12 },
    { path: "projects/b/README.md" },
  ]);
  assert.deepEqual(citations("projects/a/Cargo.toml"), []);
});

await test("line counts match a trailing-newline-agnostic reading", () => {
  assert.equal(lineCount(""), 0);
  assert.equal(lineCount("a\nb"), 2);
  assert.equal(lineCount("a\nb\n"), 2);
});

await test("every banned subscriber form is caught", () => {
  const banned = [
    "let s = tracing_subscriber::FmtSubscriber::new();",
    "tracing_subscriber::Registry::default()",
    "let b: tracing_subscriber::fmt::SubscriberBuilder = x;",
    "use tracing_subscriber::{fmt, EnvFilter};",
    "use tracing_subscriber::fmt;\nfmt().init();",
    "tracing::subscriber::set_global_default(s)",
    "tracing::subscriber::set_default(s)",
    "tracing::subscriber::with_default(s, f)",
    "use tracing::{info, subscriber::set_default};",
    "use tracing::{\n    info,\n    subscriber,\n};",
    "tracing::dispatcher::set_global_default(d)",
    "tracing::dispatcher::with_default(&d, f)",
    "use tracing::{dispatcher::set_default};",
  ];
  for (const form of banned) assert.ok(bypassesTheSink(form), form);
});

await test("ordinary tracing use is allowed", () => {
  const allowed = [
    "use tracing::{debug, info, warn};",
    "impl tracing::Subscriber for X {}",
    "tracing::dispatcher::has_been_set()",
    "scrub::sink::within(scrub::sink::capture(&buffer), f)",
  ];
  for (const form of allowed) assert.ok(!bypassesTheSink(form), form);
});

await test("a raw open counts only near an orca db marker", () => {
  assert.ok(opensOrcaDb('let p = dir.join("orca.db");\nlet c = Connection::open(&p)?;'));
  assert.ok(opensOrcaDb("db::open_encrypted(path)"));
  assert.ok(!opensOrcaDb('let c = Connection::open("cache.sqlite")?;'));
});

await test("the repo passes its path and source checks", () => {
  assert.deepEqual(check(), []);
  assert.deepEqual(checkSources(), []);
});
