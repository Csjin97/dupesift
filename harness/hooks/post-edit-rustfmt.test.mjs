// 실행: node --test harness/hooks/post-edit-rustfmt.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { formatRustFiles } from "./post-edit-rustfmt.mjs";

test("only rust files are formatted, nothing runs without them", () => {
  const calls = [];
  const spawn = (cmd, args) => calls.push([cmd, args]);
  formatRustFiles(["a/lib.rs", "README.md", "b/main.rs"], spawn);
  formatRustFiles(["docs/plan.md"], spawn);
  assert.deepEqual(calls, [["rustfmt", ["a/lib.rs", "b/main.rs"]]]);
});
