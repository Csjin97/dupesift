// 하네스 스킬을 각 도구가 읽는 위치로 복사한다. 원본은 harness/skills 한 곳이다.
//   node harness/sync.mjs          생성(복사·이전 생성물 정리)
//   node harness/sync.mjs --check  원본과 생성물이 다르면 실패(테스트·CI용)
// 심볼릭 링크 대신 복사한다: Windows에서는 링크에 개발자 모드·관리자 권한이 필요하고 worktree마다 깨지기 쉽다.
// 각 대상의 .harness-generated.json에 이 스크립트가 만든 스킬만 적는다. 거기 없는 스킬(사람이 직접 둔 것)은
// 건드리지 않는다.
import {
  cpSync,
  existsSync,
  mkdirSync,
  readdirSync,
  readFileSync,
  realpathSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { join, relative } from "node:path";
import { fileURLToPath } from "node:url";

const MANIFEST = ".harness-generated.json";
// Claude Code는 .claude/skills, Codex·Antigravity는 .agents/skills를 읽는다.
export const TARGETS = [".claude/skills", ".agents/skills"];

const dirs = (path) =>
  existsSync(path) ? readdirSync(path).filter((name) => statSync(join(path, name)).isDirectory()).sort() : [];

/** 원본 스킬 목록: 이름 → 원본 디렉터리. project/<스킬>, vendor/<출처>/<스킬>. 이름이 겹치면 실패한다. */
export function sourceSkills(root) {
  const base = join(root, "harness/skills");
  const found = new Map();
  const add = (name, path) => {
    if (found.has(name)) throw new Error(`skill name collision: ${name}`);
    if (!existsSync(join(path, "SKILL.md"))) throw new Error(`missing SKILL.md: ${relative(root, path)}`);
    found.set(name, path);
  };
  for (const name of dirs(join(base, "project"))) add(name, join(base, "project", name));
  for (const source of dirs(join(base, "vendor"))) {
    for (const name of dirs(join(base, "vendor", source))) add(name, join(base, "vendor", source, name));
  }
  return found;
}

const files = (dir) =>
  readdirSync(dir).flatMap((name) => {
    const path = join(dir, name);
    return statSync(path).isDirectory() ? files(path).map((f) => join(name, f)) : [name];
  });

const readManifest = (target) => {
  try {
    return JSON.parse(readFileSync(join(target, MANIFEST), "utf8")).skills ?? [];
  } catch {
    return [];
  }
};

const isBinary = (buf) => buf.includes(0);
const normalizeText = (buf) =>
  isBinary(buf) ? buf : Buffer.from(buf.toString("utf8").replace(/\r\n/g, "\n"), "utf8");
const sameFile = (aPath, bPath) => {
  const a = readFileSync(aPath);
  const b = readFileSync(bPath);
  return a.equals(b) || normalizeText(a).equals(normalizeText(b));
};

/** 원본과 생성물의 차이 목록(빈 배열이면 같다). */
export function diff(root) {
  const skills = sourceSkills(root);
  const problems = [];
  for (const rel of TARGETS) {
    const target = join(root, rel);
    for (const [name, src] of skills) {
      const dst = join(target, name);
      if (!existsSync(dst)) {
        problems.push(`${rel}/${name}: missing`);
        continue;
      }
      const want = files(src).sort();
      const have = files(dst).sort();
      if (want.join("\n") !== have.join("\n")) problems.push(`${rel}/${name}: file list differs`);
      for (const f of want) {
        if (have.includes(f) && !sameFile(join(src, f), join(dst, f))) {
          problems.push(`${rel}/${name}/${f}: content differs`);
        }
      }
    }
    for (const name of readManifest(target)) {
      if (!skills.has(name) && existsSync(join(target, name))) problems.push(`${rel}/${name}: stale`);
    }
    const listed = readManifest(target).slice().sort().join("\n");
    if (listed !== [...skills.keys()].sort().join("\n")) problems.push(`${rel}/${MANIFEST}: out of date`);
  }
  return problems;
}

export function sync(root) {
  const skills = sourceSkills(root);
  for (const rel of TARGETS) {
    const target = join(root, rel);
    mkdirSync(target, { recursive: true });
    for (const name of readManifest(target)) {
      if (!skills.has(name)) rmSync(join(target, name), { recursive: true, force: true });
    }
    for (const [name, src] of skills) {
      rmSync(join(target, name), { recursive: true, force: true });
      cpSync(src, join(target, name), { recursive: true });
    }
    const manifest = {
      note: "harness/sync.mjs가 만든 스킬 목록. 여기 적힌 스킬은 직접 고치지 말고 harness/skills를 고친 뒤 다시 생성한다.",
      skills: [...skills.keys()].sort(),
    };
    writeFileSync(join(target, MANIFEST), `${JSON.stringify(manifest, null, 2)}\n`);
  }
}

const isMain = () => {
  try {
    return realpathSync(process.argv[1] ?? "") === realpathSync(fileURLToPath(import.meta.url));
  } catch {
    return false;
  }
};

if (isMain()) {
  const root = fileURLToPath(new URL("../", import.meta.url));
  if (process.argv.includes("--check")) {
    const problems = diff(root);
    if (problems.length) {
      console.error(`harness skills out of sync (run: node harness/sync.mjs):\n  ${problems.join("\n  ")}`);
      process.exit(1);
    }
    console.log("harness skills in sync");
  } else {
    sync(root);
    console.log(`synced ${sourceSkills(root).size} skills to ${TARGETS.join(", ")}`);
  }
}
