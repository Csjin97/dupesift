// Run: node --test harness/hooks/session-start.test.mjs
import { test } from "node:test";
import assert from "node:assert/strict";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { findVault, vaultSummary, machineSummary } from "./session-start.mjs";

test("machine summary reports adapters without assuming acceleration or a role", () => {
  assert.match(machineSummary(() => "GPU A\nGPU B"), /GPU A, GPU B/);
  assert.match(machineSummary(() => null), /GPU 미확인/);
});

function fixtureVault() {
  const dir = mkdtempSync(join(tmpdir(), "vault-"));
  mkdirSync(join(dir, "dupesift/04-Troubleshooting"), { recursive: true });
  writeFileSync(join(dir, "dupesift/dupesift.md"), "# Title\n\n> [!success] 2026-11-13 done\n> body\n> [!info] roles\n");
  writeFileSync(
    join(dir, "dupesift/04-Troubleshooting/Known-Pitfalls-And-Fixes.md"),
    "# Pitfalls\n\n## 1. path case\ntext\n## 2. budget keys\n",
  );
  return dir;
}

test("summary lists every pitfall heading and no dashboard content", () => {
  const dir = fixtureVault();
  try {
    const out = vaultSummary(dir).join("\n");
    assert.match(out, /- 1\. path case/);
    assert.match(out, /- 2\. budget keys/);
    assert.doesNotMatch(out, /2026-11-13 done|roles|# Pitfalls|body|text/);
  } finally {
    rmSync(dir, { recursive: true, force: true });
  }
});

test("no vault gives no lines", () => {
  assert.deepEqual(vaultSummary(null), []);
  assert.deepEqual(vaultSummary(join(tmpdir(), "missing-vault-dir")), []);
});

test("env override wins; otherwise the obsidian.json vault holding the dashboard", () => {
  assert.equal(findVault({ DUPESIFT_VAULT_DIR: "X" }), "X");
  const vault = fixtureVault();
  const cfgRoot = mkdtempSync(join(tmpdir(), "obs-cfg-"));
  try {
    const cfgDir = join(cfgRoot, "obsidian");
    mkdirSync(cfgDir, { recursive: true });
    writeFileSync(
      join(cfgDir, "obsidian.json"),
      JSON.stringify({ vaults: { a: { path: join(tmpdir(), "other") }, b: { path: vault } } }),
    );
    const env = process.platform === "win32" ? { APPDATA: cfgRoot } : { XDG_CONFIG_HOME: cfgRoot };
    if (process.platform !== "darwin") assert.equal(findVault(env), vault);
  } finally {
    rmSync(vault, { recursive: true, force: true });
    rmSync(cfgRoot, { recursive: true, force: true });
  }
});
