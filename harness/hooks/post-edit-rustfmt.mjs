import { readFileSync, realpathSync } from "node:fs";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";
import { editedPaths } from "./post-edit-reminders.mjs";

export function rustFiles(paths) {
  return paths.filter((p) => p.endsWith(".rs"));
}

// rustfmt.toml(edition 2024)이 파일 상위 디렉터리에서 자동 발견되므로 별도 플래그 없이 호출한다.
// rustfmt가 PATH에 없거나 실패해도 편집 자체를 막지 않는다 — non-blocking. Claude·Codex·Antigravity 공용.
export function formatRustFiles(paths, spawn = spawnSync) {
  const files = rustFiles(paths);
  if (files.length > 0) {
    spawn("rustfmt", files, { encoding: "utf8" });
  }
  return files;
}

const invokedDirectly = (() => {
  try {
    return realpathSync(process.argv[1] ?? "") === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
})();
if (invokedDirectly) {
  try {
    formatRustFiles(editedPaths(JSON.parse(readFileSync(0, "utf8"))));
  } catch {}
  process.exit(0);
}
