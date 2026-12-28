import assert from "node:assert/strict";
import { test } from "node:test";
import { handWrittenDataDeriveLines } from "./data-derives.ts";

await test("flags any Serialize or Deserialize derive, by any path", () => {
  const src = "#[derive(Debug, Serialize, Deserialize, JsonSchema)]\nstruct A;\n#[derive(\n    serde::Serialize,\n    serde::Deserialize,\n)]\nstruct B;\n#[derive(Deserialize)]\nstruct C;\n#[derive(::serde::Serialize)]\nstruct D;\n";
  assert.deepEqual(handWrittenDataDeriveLines(src), [1, 3, 8, 10]);
});

await test("flags serde without schemars", () => {
  const src = "#[derive(Debug, Clone, Serialize, Deserialize)]\nstruct A;\n";
  assert.deepEqual(handWrittenDataDeriveLines(src), [1]);
});

await test("flags derives split across attribute lines", () => {
  const src = "#[derive(Debug)]\n#[derive(Serialize)]\n#[derive(Deserialize)]\nstruct A;\n";
  assert.deepEqual(handWrittenDataDeriveLines(src), [1]);
});

await test("flags cfg_attr derives", () => {
  const src = '#[derive(Debug)]\n#[cfg_attr(feature = "serde", derive(serde::Serialize, serde::Deserialize))]\nstruct A;\n';
  assert.deepEqual(handWrittenDataDeriveLines(src), [1]);
});

await test("flags renamed imports", () => {
  const src = "use serde::{Deserialize as Decode, Serialize as Encode};\n\n#[derive(Encode)]\nstruct A;\n#[derive(Decode)]\nstruct B;\n";
  assert.deepEqual(handWrittenDataDeriveLines(src), [3, 5]);
});

await test("ignores orca_struct, other derives, strings and comments", () => {
  const src = '#[derive::orca_struct(no_schema)]\n#[derive(Zeroize)]\nstruct A;\n#[derive(Debug, Clone)]\nstruct B;\n// #[derive(Serialize, Deserialize)]\nconst S: &str = "#[derive(Serialize, Deserialize)]";\n';
  assert.deepEqual(handWrittenDataDeriveLines(src), []);
});

await test("ignores token data inside quote!, quote_spanned! and parse_quote!", () => {
  const src = "fn f() {\n    let a = quote! {\n        #[derive(Serialize)]\n        struct A;\n    };\n    let b = quote::quote_spanned!(span=> #[derive(Deserialize)] struct B;);\n    let c: syn::Attribute = syn::parse_quote!(#[derive(::serde::Serialize)]);\n}\n#[derive(Serialize)]\nstruct C;\n";
  assert.deepEqual(handWrittenDataDeriveLines(src), [9]);
});

await test("flags a hand-written serde derive next to orca_struct", () => {
  const src = "#[derive::orca_struct(deserialize_only, no_schema)]\n#[derive(Serialize)]\nstruct A;\n#[derive::orca_struct]\n#[cfg_attr(test, derive(serde::Deserialize))]\nstruct B;\n";
  assert.deepEqual(handWrittenDataDeriveLines(src), [1, 4]);
});

await test("flags a derive orca_struct owns on either side of it", () => {
  const src = "#[derive(PartialOrd, Ord)]\n#[derive::orca_struct(eq)]\nenum A { X }\n#[derive::orca_struct]\n#[derive(Clone)]\nstruct B;\n#[orca_struct(args)]\n#[cfg_attr(test, derive(clap::Args))]\nstruct C;\n#[derive(Hash)]\nstruct D;\n";
  assert.deepEqual(handWrittenDataDeriveLines(src), [1, 4, 7]);
});
