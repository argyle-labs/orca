import assert from "node:assert/strict";
import { test } from "node:test";
import { rustfmtAttributeLines } from "./rustfmt-attributes.ts";

await test("finds rustfmt attributes however they are spelled", () => {
  assert.deepEqual(rustfmtAttributeLines("#![rustfmt::skip]\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("fn a() {}\n#[rustfmt :: skip]\nfn b() {}\n"), [2]);
  assert.deepEqual(rustfmtAttributeLines("#[rustfmt\n::\nskip]\nfn a() {}\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("#[cfg_attr(all(), rustfmt::skip)]\nfn a() {}\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("# [ rustfmt ]\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("#[cfg_attr(any(), rustfmt_skip)]\nfn a() {}\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("#[rustfmt_skip]\nfn a() {}\n"), [1]);
});

await test("finds a rustfmt path whose last segment is a macro metavariable", () => {
  assert.deepEqual(rustfmtAttributeLines("macro_rules! m { ($t:ident) => { #[rustfmt::$t] fn a() {} } }\n"), [1]);
});

await test("finds rustfmt attributes after literals that contain brackets or quotes", () => {
  assert.deepEqual(rustfmtAttributeLines("const A: &str = \"]\";\nconst B: char = '\"';\n#[rustfmt::skip]\nfn a() {}\n"), [3]);
});

await test("ignores rustfmt inside comments and string literals", () => {
  assert.deepEqual(rustfmtAttributeLines("// #[rustfmt::skip]\n/* #[rustfmt::skip] /* nested */ */\nfn a() {}\n"), []);
  assert.deepEqual(rustfmtAttributeLines('const A: &str = "#[rustfmt::skip]";\n'), []);
  assert.deepEqual(rustfmtAttributeLines('const A: &str = r#"#[rustfmt::skip] "quoted""#;\n'), []);
  assert.deepEqual(rustfmtAttributeLines('const A: &[u8] = br"rustfmt::skip";\n'), []);
});

await test("ignores code without rustfmt attributes", () => {
  assert.deepEqual(rustfmtAttributeLines("#[derive(Debug)]\nstruct A;\n"), []);
});
