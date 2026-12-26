import assert from "node:assert/strict";
import { test } from "node:test";
import { docCommentDescriptionLines } from "./doc-descriptions.ts";

await test("flags doc comments on a JsonSchema type, its fields and its variants", () => {
  const src = "/// Type.\n#[derive(JsonSchema)]\npub struct A {\n    /// Field.\n    pub a: u32,\n}\n";
  assert.deepEqual(docCommentDescriptionLines(src), [1, 4]);
  const en = "#[derive(Debug, clap::ValueEnum)]\nenum E {\n    /// Variant.\n    A { /// Inner.\n x: u8 },\n}\n";
  assert.deepEqual(docCommentDescriptionLines(en), [3]);
});

await test("flags doc comments on clap derives", () => {
  for (const d of ["clap::Args", "Parser", "Subcommand"]) {
    assert.deepEqual(docCommentDescriptionLines(`#[derive(${d})]\nstruct A {\n    /// x\n    x: u8,\n}\n`), [3]);
  }
});

await test("ignores doc comments outside described types", () => {
  const src = "/// Fn.\nfn f() {}\n\n#[derive(Debug, Clone)]\nstruct B {\n    /// Not a schema.\n    b: u8,\n}\n#[derive(JsonSchema)]\nstruct C(u8);\n/// Next.\nfn g() {}\n";
  assert.deepEqual(docCommentDescriptionLines(src), []);
});

await test("ignores braces and markers inside strings and plain comments", () => {
  const src = '#[derive(JsonSchema)]\nstruct A {\n    #[schemars(description = "} /// not a doc")]\n    // plain\n    a: u8,\n}\n/// After.\nfn f() {}\n';
  assert.deepEqual(docCommentDescriptionLines(src), []);
});

await test("ignores a derive that is not on an item, like one inside a quote macro", () => {
  const src = "fn f() {\n    quote!(#[derive(JsonSchema)]);\n}\n\n/// Later.\nstruct S {\n    /// x\n    x: u8,\n}\n";
  assert.deepEqual(docCommentDescriptionLines(src), []);
});
