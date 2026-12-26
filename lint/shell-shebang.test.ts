import assert from "node:assert/strict";
import { test } from "node:test";
import { isShellShebang, shebangInterpreter } from "./shell-shebang.ts";
import { classify } from "./comment-lexers.ts";

const SHEBANGS: [string, boolean][] = [
  ["#!/bin/sh\n", true],
  ["#! /bin/sh\n", true],
  ["#!/bin/sh\r\necho\r\n", true],
  ["#!/usr/bin/bash -e\n", true],
  ["#!/usr/bin/env bash\n", true],
  ["#!/usr/bin/env -i bash\n", true],
  ["#!/usr/bin/env -Sbash -e\n", true],
  ["#!/usr/bin/env -S bash -e\n", true],
  ["#!/usr/bin/env --split-string bash -e\n", true],
  ["#!/usr/bin/env --split-string=dash\n", true],
  ["#!/usr/bin/env --unset X bash\n", true],
  ["#!/usr/bin/env --chdir /tmp ksh\n", true],
  ["#!/usr/bin/env -u HOME dash\n", true],
  ["#!/usr/bin/env -S LC_ALL=C ash\n", true],
  ["#!/bin/busybox sh\n", true],
  ["#!/bin/busybox ash\n", true],
  ["#!/bin/busybox awk\n", false],
  ["#!/usr/bin/env --unset bash python3\n", false],
  ["#!/usr/bin/env python3 sh\n", false],
  ["#!/usr/bin/python3 /bin/sh\n", false],
  ["#!/opt/sh/bin/python3\n", false],
  ["#!/bin/zsh\n", false],
  ["echo\n#!/bin/sh\n", false],
];

await test("shell shebang is read from the interpreter", () => {
  for (const [src, expected] of SHEBANGS) assert.equal(isShellShebang(src), expected, JSON.stringify(src));
});

await test("CRLF shebang lines name the interpreter without the carriage return", () => {
  assert.equal(shebangInterpreter("#!/usr/bin/env bash\r\n"), "bash");
});

await test("the comment lexer also treats zsh scripts as shell", () => {
  assert.equal(classify("bin/tool", "#!/bin/zsh\necho\n"), "shell");
  assert.equal(classify("bin/tool", "#!/usr/bin/env python3\n"), undefined);
});
