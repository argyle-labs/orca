import assert from "node:assert/strict";
import { test } from "node:test";
import { handWrittenDataDeriveLines } from "./data-derives.ts";

await test("flags a derive carrying all three data traits, by any path", () => {
  const src = "#[derive(Debug, Serialize, Deserialize, JsonSchema)]\nstruct A;\n#[derive(\n    serde::Serialize,\n    serde::Deserialize,\n    schemars::JsonSchema,\n)]\nstruct B;\n";
  assert.deepEqual(handWrittenDataDeriveLines(src), [1, 3]);
});

await test("ignores partial derives, orca_struct, strings and comments", () => {
  const src = '#[derive(Serialize, Deserialize)]\nstruct A;\n#[derive::orca_struct]\nstruct B;\n// #[derive(Serialize, Deserialize, JsonSchema)]\nconst S: &str = "#[derive(Serialize, Deserialize, JsonSchema)]";\n';
  assert.deepEqual(handWrittenDataDeriveLines(src), []);
});
