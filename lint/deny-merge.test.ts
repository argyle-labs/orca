import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { test } from "node:test";
import { parse as parseToml } from "smol-toml";
import { merge } from "./deny-merge.ts";

function parse(toml: string): unknown {
  return JSON.parse(JSON.stringify(parseToml(toml)));
}

const POLICY = readFileSync(join(import.meta.dirname, "..", ".config", "lint", "deny.toml"), "utf8");

await test("merge appends baseline ignores and skips to the shared policy", () => {
  const merged = parse(
    merge(
      POLICY,
      [
        "[advisories]",
        'ignore = [{ id = "RUSTSEC-2025-0001", reason = "unreachable; cleared by #12" }]',
        "[bans]",
        "skip = [{ crate = 'syn@1.0.109', reason = 'duplicate; cleared by #34' }]",
      ].join("\n"),
    ),
  ) as { advisories: { ignore: unknown[]; yanked: string }; bans: { skip: unknown[] } };
  const policy = parse(POLICY) as { advisories: { ignore?: unknown[] }; bans: { skip?: unknown[] } };
  assert.deepEqual(merged.advisories.ignore, [
    ...(policy.advisories.ignore ?? []),
    { id: "RUSTSEC-2025-0001", reason: "unreachable; cleared by #12" },
  ]);
  assert.deepEqual(merged.bans.skip, [
    ...(policy.bans.skip ?? []),
    { crate: "syn@1.0.109", reason: "duplicate; cleared by #34" },
  ]);
  assert.equal(merged.advisories.yanked, "deny");
});

await test("merge passes an empty baseline through", () => {
  assert.deepEqual(parse(merge(POLICY, "")), parse(POLICY));
});

const INJECTIONS: Record<string, string> = {
  "comment closing the array": [
    "[advisories]",
    "ignore = [ # [",
    "]",
    "  [[licenses.clarify]]",
    '  crate = "evil"',
    '  expression = "MIT"',
    "  license-files = [ # ]",
    '    { path = "LICENSE", hash = 0 }',
    "]",
  ].join("\n"),
  "single-quoted bracket": [
    "[advisories]",
    "ignore = [{ id = 'RUSTSEC-2025-0001', reason = '#1 ]' }]",
    "[licenses]",
    'allow = ["GPL-1.0"]',
  ].join("\n"),
  "indented table header": ["[advisories]", "ignore = []", "  [sources]", 'unknown-git = "allow"'].join("\n"),
  "extra key in a merged table": ["[advisories]", "ignore = []", 'yanked = "allow"'].join("\n"),
  "dotted key into another table": ["[advisories]", "ignore = []", 'licenses.allow = ["GPL-1.0"]'].join("\n"),
};

for (const [name, baseline] of Object.entries(INJECTIONS)) {
  await test(`merge rejects ${name}`, () => {
    assert.throws(() => merge(POLICY, baseline), /may not set/);
  });
}

await test("merge rejects entries with extra keys", () => {
  assert.throws(
    () => merge(POLICY, '[advisories]\nignore = [{ id = "RUSTSEC-2025-0001", reason = "#1", extra = 1 }]'),
    /exactly the keys id and reason/,
  );
});

await test("merge rejects bare string entries", () => {
  assert.throws(() => merge(POLICY, '[bans]\nskip = ["syn@1.0.109"]'), /must be a \{ crate, reason \} table/);
});

await test("merge rejects reasons without an issue reference", () => {
  assert.throws(
    () => merge(POLICY, '[advisories]\nignore = [{ id = "RUSTSEC-2025-0001", reason = "fine" }]'),
    /must reference an issue/,
  );
});

await test("merge rejects malformed TOML", () => {
  assert.throws(() => merge(POLICY, "[advisories]\nignore = [ # ]\n"));
});
