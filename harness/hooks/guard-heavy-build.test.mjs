// 실행: node --test harness/hooks/guard-heavy-build.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { readdirSync, readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { BENCH_BINARIES, heavyScriptsIn, isHeavyBuildCommand } from "./guard-heavy-build.mjs";

test("the documented test launcher counts as a heavy command", () => {
  const skill = readFileSync(new URL("../skills/project/test-stages/SKILL.md", import.meta.url), "utf8");
  const launcher = skill.split("```powershell")[1].split("```")[0].replace(/<[^>]+>/, "t1-db");
  assert.ok(isHeavyBuildCommand(launcher));
  assert.equal(isHeavyBuildCommand(launcher.replace("test -Stage t1-db", "doctor")), false);
});

test("running heavy scripts are found from shell command lines", () => {
  assert.deepEqual(heavyScriptsIn(["docker.exe build .", "python.exe scripts/distill/train.py"]), ["docker", "train.py"]);
  assert.deepEqual(
    heavyScriptsIn([
      '"C:\\Windows\\System32\\WindowsPowerShell\\v1.0\\powershell.exe" -NoProfile -File scripts/measure-decode-throughput.ps1 -Parallel 4',
      'pwsh -NoProfile -Command "& ./scripts/dev-env.ps1 test -Stage t1-db"',
    ]).sort(),
    ["dev-env.ps1", "measure-decode-throughput.ps1"],
  );
  assert.deepEqual(
    heavyScriptsIn([
      "powershell -NoProfile -Command \"Get-Content scripts/measure-decode-throughput.ps1\"",
      "pwsh -NoProfile -Command \"rg -n Parallel scripts/measure-decode-throughput.ps1\"",
      "pwsh -NoProfile -Command \"./scripts/dev-env.ps1 doctor\"",
      "\"C:\\Program Files\\PowerShell\\7\\pwsh.exe\" -NoLogo",
    ]),
    [],
  );
});

// The guard watches measurement tools by name, so a new dupesift-membench binary that is not listed
// can run alongside a build unnoticed (precise_incr_bench and three others were missing until 2026-12-11).
test("every dupesift-membench binary is a watched bench", () => {
  const binDir = fileURLToPath(new URL("../../crates/dupesift-membench/src/bin/", import.meta.url));
  const bins = readdirSync(binDir).filter((f) => f.endsWith(".rs")).map((f) => f.slice(0, -3)).sort();
  assert.deepEqual([...BENCH_BINARIES].sort(), bins);
  for (const bin of bins) {
    assert.ok(isHeavyBuildCommand(`target/release/${bin}.exe a b`), bin);
  }
  assert.ok(isHeavyBuildCommand("powershell -File scripts/measure-decode-throughput.ps1 -Corpus x"));
  assert.ok(isHeavyBuildCommand("& scripts/measure-decode-throughput.ps1"));
});

test("real cargo build invocations are heavy", () => {
  for (const cmd of [
    "cargo build -p dupesift-server --release",
    "cd /d/repo; export CARGO_BUILD_JOBS=2; nice cargo test -q -p dupesift-db",
    "cargo +nightly clippy --workspace",
    "cargo -q run -p dupesift-membench --release --bin eval_precision",
    "cargo fmt --all; cargo clippy -q --workspace -- -D warnings",
    '& "C:\\Users\\me\\.cargo\\bin\\cargo.exe" test',
    "cargo.exe check",
    "foo && cargo bench",
    "target/release/scaled_match_bench.exe db out 32",
    "RUST_LOG=info ./target/release/scaled_match_bench db out 16",
    "powershell -File scripts/eval-index.ps1",
    "& scripts/eval-index.ps1 -Corpus data/eval/corpus",
    ".\\scripts\\eval-index.ps1",
    "pwsh -NoProfile -File 'D:\\w\\scripts\\eval-index.ps1'",
    "& D:\\w\\target\\release\\eval_real.exe corpus",
    "CARGO_BUILD_JOBS=2 cargo test -p dupesift-db",
    "nice -n 19 cargo test",
    "timeout 600 cargo test",
    "cargo --manifest-path a/Cargo.toml test",
    "cd x; CARGO_BUILD_JOBS=2 RUST_TEST_THREADS=2 cargo clippy --workspace",
    'powershell -NoProfile -Command "cd D:/w; cargo test -p dupesift-daemon"',
    "$p = Start-Process -FilePath cargo -ArgumentList 'clippy','-p','dupesift-db' -PassThru",
    "target/release/stage1_rematch.exe data/eval/run/dupesift.db",
    "target/release/partial_replay_check.exe data/eval/run/dupesift.db",
    "powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-run.ps1 -Stage T1",
    "& ./scripts/test-run.ps1 -Stage t1-db,t3-daemon-lib",
    "powershell -File scripts/measure_g1_grid.ps1",
    "powershell -File scripts/eval-real-index.ps1",
    "powershell -File scripts/eval-priority.ps1",
    "docker build --pull --no-cache -t dupesift:local .",
    'powershell -Command "cargo test"',
    "bash -c 'cargo build --release'",
    "npm run build",
    "npm run dev",
    "vite dev",
    "python scripts/distill/train.py",
    '& "D:/tool kit/python.exe" "D:/sample repo/scripts/distill/train.py"',
    "./scripts/distill/run_training_pc.ps1",
    "Set-Location app; npm --prefix app run build",
    "npm test",
    "npm run e2e",
    "npx vite build",
    "npx vitest run",
    "npx playwright test e2e/visual.spec.ts",
    "./scripts/release/make-release.ps1 -Version 0.4.4 -Source main",
    "powershell -NoProfile -File scripts/release/make-release.ps1",
    "./scripts/dev-env.ps1 build -ArtifactId review-001",
    "./scripts/dev-env.ps1 test -Stage T1",
    "powershell -File scripts/dev-env.ps1 eval -ArtifactId review-001",
    "./scripts/dev-env.ps1 -Stage t1-ipc test",
    "pwsh scripts/dev-env.ps1 test -Stage t1-ipc",
    "pwsh -NoProfile scripts/dev-env.ps1 build",
  ]) {
    assert.equal(isHeavyBuildCommand(cmd), true, cmd);
  }
});

test("light cargo commands and words in scripts are not heavy", () => {
  for (const cmd of [
    "cargo fmt --all",
    "python - <<'EOF'\nprint(\"foo && cargo bench\")\nEOF",
    "cargo metadata --format-version 1",
    "rg scaled_match_bench_helper crates",
    "cat docs/scaled_match_bench.md",
    "md5sum bin-main/scaled_match_bench.exe bin-c3/scaled_match_bench.exe",
    "cp target/release/scaled_match_bench.exe out/",
    "git log --oneline",
    "grep -n 'test result' log.txt",
    "python - <<'EOF'\nprint('cargo fmt then run the tests and check')\nEOF",
    "rg 'fn check' crates",
    "echo cargo",
    "Get-Content scripts/eval-index.ps1 -TotalCount 40",
    "rg -n Corpus scripts/eval-index.ps1",
    "orca orchestration send --body 'eval-index.ps1 읽기가 훅에 막혔다'",
    "powershell -NoProfile -ExecutionPolicy Bypass -File scripts/test-run.ps1 -Audit",
    "Get-Content scripts/test-run.ps1 -TotalCount 40",
    'rg -n "cargo build|cargo test" docs',
    "rg 'x; cargo build' crates",
    'git commit -m "docs: run cargo test; then cargo build"',
    "npm run check",
    "Get-Content scripts/distill/run_training_pc.ps1",
    "docker ps",
    "rg foo ./docker build",
    "python tools/report.py scripts/distill/train.py",
    "python -m pytest scripts/distill/tests",
    "rg 'docker build|npm run dev' docs",
    "npm run verify:notices",
    "npm --version",
    "npx playwright --version",
    'git commit -m "run npm run build and vite build"',
    "Get-Content scripts/release/make-release.ps1 -TotalCount 40",
    "./scripts/dev-env.ps1 doctor",
    "./scripts/dev-env.ps1 prepare -For config",
    "./scripts/dev-env.ps1 -Verbose doctor",
  ]) {
    assert.equal(isHeavyBuildCommand(cmd), false, cmd);
  }
});
