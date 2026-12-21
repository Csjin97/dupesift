// 실행: node --test harness/sync.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { existsSync, mkdirSync, mkdtempSync, readdirSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { diff, sourceSkills, sync, TARGETS } from "./sync.mjs";

const skill = (root, path, body = "---\nname: x\n---\n") => {
  mkdirSync(join(root, path), { recursive: true });
  writeFileSync(join(root, path, "SKILL.md"), body);
};

// 저장소의 생성물(.claude/skills, .agents/skills)이 harness/skills와 같아야 한다.
test("repository skills are in sync", () => {
  const root = fileURLToPath(new URL("../", import.meta.url));
  assert.deepEqual(diff(root), []);
});

// 원본(harness/skills/project/<이름>, 4단계)과 생성물(.claude/skills/<이름>, 3단계)은 깊이가 달라서
// 스킬 밖을 가리키는 `../` 상대 링크는 한쪽에서 반드시 깨진다. 저장소 파일은 루트 기준 백틱 경로로 쓴다.
test("project skill sources have no relative links that leave the skill folder", () => {
  const projectDir = fileURLToPath(new URL("./skills/project/", import.meta.url));
  const offenders = [];
  const walk = (dir) => {
    for (const entry of readdirSync(dir, { withFileTypes: true })) {
      const path = join(dir, entry.name);
      if (entry.isDirectory()) walk(path);
      else if (entry.name.endsWith(".md")) {
        for (const m of readFileSync(path, "utf8").matchAll(/\]\((\.\.\/[^)]*)\)/g)) offenders.push(`${path}: ${m[1]}`);
      }
    }
  };
  walk(projectDir);
  assert.deepEqual(offenders, []);
});

test("sync copies project and vendor skills, keeps hand-made ones, removes stale generated ones", () => {
  const root = mkdtempSync(join(tmpdir(), "harness-"));
  try {
    skill(root, "harness/skills/project/alpha");
    skill(root, "harness/skills/vendor/upstream/beta");
    skill(root, ".claude/skills/hand-made");
    sync(root);
    assert.deepEqual(diff(root), []);
    for (const t of TARGETS) {
      assert.ok(existsSync(join(root, t, "alpha/SKILL.md")));
      assert.ok(existsSync(join(root, t, "beta/SKILL.md")));
    }
    assert.ok(existsSync(join(root, ".claude/skills/hand-made/SKILL.md")), "hand-made skill untouched");

    writeFileSync(join(root, ".agents/skills/alpha/SKILL.md"), "edited copy");
    assert.ok(diff(root).some((p) => p.includes("alpha/SKILL.md: content differs")));

    // 원본에서 지운 스킬은 다음 생성 때 생성물에서도 지운다.
    sync(root);
    rmSync(join(root, "harness/skills/vendor/upstream/beta"), { recursive: true });
    assert.ok(diff(root).some((p) => p.includes("beta: stale")));
    sync(root);
    assert.equal(existsSync(join(root, ".claude/skills/beta")), false);
    assert.ok(existsSync(join(root, ".claude/skills/hand-made/SKILL.md")));
    assert.equal(readFileSync(join(root, ".agents/skills/alpha/SKILL.md"), "utf8"), "---\nname: x\n---\n");
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("diff ignores CRLF vs LF line-ending differences in text files but catches binary changes", () => {
  const root = mkdtempSync(join(tmpdir(), "harness-"));
  try {
    skill(root, "harness/skills/project/alpha");
    mkdirSync(join(root, "harness/skills/project/alpha/scripts"), { recursive: true });
    writeFileSync(join(root, "harness/skills/project/alpha/scripts/run.sh"), "#!/bin/sh\necho ok\n");
    writeFileSync(join(root, "harness/skills/project/alpha/scripts/bin.dat"), Buffer.from([0x00, 0x0d, 0x0a, 0x01]));
    sync(root);
    assert.deepEqual(diff(root), []);

    // Windows 체크아웃에서 텍스트 파일이 CRLF로 변환되어도 내용 차이로 오판하지 않는다.
    writeFileSync(join(root, ".agents/skills/alpha/scripts/run.sh"), "#!/bin/sh\r\necho ok\r\n");
    assert.deepEqual(diff(root), []);

    // 바이너리 파일은 바이트 단위로 엄격하게 비교한다.
    writeFileSync(join(root, ".agents/skills/alpha/scripts/bin.dat"), Buffer.from([0x00, 0x0a, 0x01]));
    assert.ok(diff(root).some((p) => p.includes("bin.dat: content differs")));
  } finally {
    rmSync(root, { recursive: true, force: true });
  }
});

test("name collisions and missing SKILL.md are rejected", () => {
  const root = mkdtempSync(join(tmpdir(), "harness-"));
  const root2 = mkdtempSync(join(tmpdir(), "harness-"));
  try {
    skill(root, "harness/skills/project/same");
    skill(root, "harness/skills/vendor/upstream/same");
    assert.throws(() => sourceSkills(root), /collision/);
    mkdirSync(join(root2, "harness/skills/project/empty"), { recursive: true });
    assert.throws(() => sourceSkills(root2), /missing SKILL.md/);
  } finally {
    rmSync(root, { recursive: true, force: true });
    rmSync(root2, { recursive: true, force: true });
  }
});
