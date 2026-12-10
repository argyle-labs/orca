import assert from "node:assert/strict";
import { test } from "node:test";
import { rustfmtAttributeLines } from "./rustfmt-attributes.ts";

test("finds rustfmt attributes however they are spelled", () => {
  assert.deepEqual(rustfmtAttributeLines("#![rustfmt::skip]\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("fn a() {}\n#[rustfmt :: skip]\nfn b() {}\n"), [2]);
  assert.deepEqual(rustfmtAttributeLines("#[rustfmt\n::\nskip]\nfn a() {}\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("macro_rules! m { ($t:ident) => { #[rustfmt::$t] fn a() {} } }\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("#[cfg_attr(all(), rustfmt::skip)]\nfn a() {}\n"), [1]);
  assert.deepEqual(rustfmtAttributeLines("# [ rustfmt ]\n"), [1]);
});

test("ignores code without rustfmt attributes", () => {
  assert.deepEqual(rustfmtAttributeLines("#[derive(Debug)]\nstruct A;\n"), []);
});
