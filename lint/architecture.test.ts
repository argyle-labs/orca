import assert from "node:assert/strict";
import { test } from "node:test";
import { type CargoPackage, restrictedFeatureViolations } from "./architecture.ts";

const DISPATCH_CORE = [{ crate: "orca-dispatch", feature: "core", allowed: ["orca-system"] }];

function dependent(name: string, features: string[], ownFeatures: Record<string, string[]> = {}): CargoPackage {
  return {
    name,
    dependencies: [{ name: "orca-dispatch", kind: null, rename: "dispatch", features }],
    features: ownFeatures,
  };
}

await test("only an allowed crate may enable orca-dispatch's core feature", () => {
  assert.deepEqual(
    restrictedFeatureViolations(
      [dependent("orca-system", ["core"]), dependent("some-plugin", ["core"]), dependent("other", ["in-process"])],
      DISPATCH_CORE,
    ),
    ["feature some-plugin -> orca-dispatch/core"],
  );
});

await test("enabling core through the crate's own feature table is caught", () => {
  assert.deepEqual(
    restrictedFeatureViolations(
      [dependent("a", [], { x: ["dispatch/core"] }), dependent("b", [], { y: ["dispatch?/core"] })],
      DISPATCH_CORE,
    ),
    ["feature a -> orca-dispatch/core", "feature b -> orca-dispatch/core"],
  );
});
