// 실행: node --test harness/hooks/post-edit-reminders.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { editedPaths, remindersFor } from "./post-edit-reminders.mjs";

test("each guarded area produces its reminder", () => {
  assert.equal(remindersFor("D:\\repo\\crates\\dupesift-fingerprint\\src\\tier1.rs").length, 1);
  assert.equal(remindersFor("/repo/crates/dupesift-db/src/schema/v040.sql").length, 1);
  assert.equal(remindersFor("/repo/crates/dupesift-db/src/migrations.rs").length, 1);
  assert.equal(remindersFor("/repo/crates/dupesift-ipc/src/protocol.rs").length, 1);
  assert.equal(remindersFor("/repo/crates/dupesift-matcher/src/near.rs").length, 1);
  assert.equal(remindersFor("/repo/crates/dupesift-parser/src/fallback/decode.rs").length, 1);
  assert.equal(remindersFor("/repo/app/src/lib/ipc/validate.ts").length, 1);
  assert.equal(remindersFor("/repo/app/src/daemon.ts").length, 1);
  assert.equal(remindersFor("/repo/app/src/lib/components/CompareView.svelte").length, 1);
  assert.equal(remindersFor("/repo/app/src/tokens.css").length, 1);
  assert.equal(remindersFor("/repo/harness/skills/project/ui-check/SKILL.md").length, 1);
  assert.equal(remindersFor("/repo/.agents/skills/ui-check/SKILL.md").length, 1);
  assert.equal(remindersFor("D:\\repo\\crates\\dupesift-matcher\\Cargo.toml").length, 1);
  assert.equal(remindersFor("/repo/Cargo.toml").length, 1);
  assert.equal(remindersFor("/repo/app/package.json").length, 1);
  assert.equal(remindersFor("/repo/app/src/lib/i18n/package.json").length, 0);
});

test("matcher reminder asks for a corpus eval only when behavior can change", () => {
  const [note] = remindersFor("/repo/crates/dupesift-matcher/src/near.rs");
  assert.match(note, /판정·표본·매칭 시간이 바뀔 수 있으면/);
  assert.match(note, /읽기 전용 추가/);
});

test("unrelated files stay quiet", () => {
  for (const p of ["/repo/README.md", "/repo/crates/dupesift-db/src/repo/files.rs", "/repo/app/src/lib/model/format.ts"]) {
    assert.deepEqual(remindersFor(p), [], p);
  }
});

test("edited paths come from file_path, Path, or an apply_patch patch", () => {
  assert.deepEqual(editedPaths({ tool_input: { file_path: "/repo/a.rs" } }), ["/repo/a.rs"]);
  assert.deepEqual(editedPaths({ toolCall: { args: { Path: "/repo/b.rs" } } }), ["/repo/b.rs"]);
  const command = [
    "*** Begin Patch",
    "*** Update File: crates/a.rs",
    "@@",
    "-x",
    "+y",
    "*** Add File: docs/b.md",
    "+z",
    "*** Delete File: c.rs",
    "*** End Patch",
  ].join("\n");
  assert.deepEqual(editedPaths({ tool_input: { command } }), ["crates/a.rs", "docs/b.md"]);
  assert.deepEqual(editedPaths({ tool_input: {} }), []);
});
