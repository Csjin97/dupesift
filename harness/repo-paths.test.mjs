// 실행: node --test harness/repo-paths.test.mjs
// AGENTS.md: 실제 사용자 경로는 코드·문서·테스트에 남기지 않는다. 2026-12-11 리뷰 때 스크립트 13개와
// 문서 3개에 개발 PC의 작업 폴더 경로가 기본값으로 남아 있었다. 경로는 저장소 기준이나 인자로 받는다.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

// 테스트용 합성 사용자 이름(redact·경로 정규화 테스트)만 허용한다.
const SYNTHETIC_USERS = new Set(["me", "user", "alice", "x", "example", "runneradmin"]);

test("tracked files contain no local machine paths", () => {
  const root = fileURLToPath(new URL("../", import.meta.url));
  const r = spawnSync(
    "git",
    ["grep", "-nIiE", String.raw`[a-z]:[\\/](test|users)[\\/][a-z0-9._-]+`, "--", ".", ":!*.lock"],
    { cwd: root, encoding: "utf8" },
  );
  assert.ok(r.status === 0 || r.status === 1, r.stderr);
  const offenders = r.stdout.split("\n").filter(Boolean).filter((line) => {
    for (const m of line.matchAll(/[a-z]:[\\/](test|users)[\\/]([a-z0-9._-]+)/gi)) {
      if (m[1].toLowerCase() === "test") return true;
      if (!SYNTHETIC_USERS.has(m[2].toLowerCase())) return true;
    }
    return false;
  });
  assert.deepEqual(offenders, []);
});
