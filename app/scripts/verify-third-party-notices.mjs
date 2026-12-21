import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";

const scriptDir = dirname(fileURLToPath(import.meta.url));
const appRoot = dirname(scriptDir);
const repoRoot = dirname(appRoot);
const noticesPath = join(appRoot, "static", "third-party-notices.txt");
const ffmpegManifestPath = join(repoRoot, "vendor", "ffmpeg", "MANIFEST.toml");
const ffmpegNoticePaths = {
  windows: join(repoRoot, "vendor", "ffmpeg", "THIRD-PARTY-FFMPEG-windows.txt"),
  linux: join(repoRoot, "vendor", "ffmpeg", "THIRD-PARTY-FFMPEG-linux.txt"),
};
const modelsManifestPath = join(repoRoot, "vendor", "models", "MANIFEST.toml");
const ortManifestPath = join(repoRoot, "vendor", "onnxruntime", "MANIFEST.toml");
const preciseNoticePath = join(repoRoot, "vendor", "models", "THIRD-PARTY-PRECISE-SCAN.txt");

function sha256(path) {
  const normalized = readFileSync(path, "utf8").replace(/\r\n?/g, "\n");
  return createHash("sha256").update(normalized, "utf8").digest("hex");
}

// The notices list production npm packages only, so a dev-only lock change (Dependabot bumping jsdom) must not
// make them stale. Keep in sync with scripts/gen-third-party-notices.py.
function npmProductionSha256(path) {
  const { packages } = JSON.parse(readFileSync(path, "utf8"));
  const lines = Object.entries(packages)
    .filter(([key, info]) => key && !info.dev && !info.devOptional)
    .map(([key, info]) => `${key}@${info.version ?? ""}\n`)
    .sort();
  return createHash("sha256").update(lines.join(""), "utf8").digest("hex");
}

const notices = readFileSync(noticesPath, "utf8");
const inputs = [
  ["Source-Lock-SHA256", "Cargo.lock", join(repoRoot, "Cargo.lock"), sha256],
  [
    "Source-Lock-SHA256",
    "app/package-lock.json(production)",
    join(appRoot, "package-lock.json"),
    npmProductionSha256,
  ],
  ["Source-Manifest-SHA256", "vendor/ffmpeg/MANIFEST.toml", ffmpegManifestPath, sha256],
  ["Source-Manifest-SHA256", "vendor/models/MANIFEST.toml", modelsManifestPath, sha256],
  ["Source-Manifest-SHA256", "vendor/onnxruntime/MANIFEST.toml", ortManifestPath, sha256],
];

for (const [header, label, path, digest] of inputs) {
  const expected = `${header}: ${label}=${digest(path)}`;
  if (!notices.includes(expected)) {
    console.error(
      `[verify-third-party-notices] STALE: ${label}과 ${noticesPath}가 일치하지 않습니다. ` +
        "scripts/gen-third-party-notices.py로 고지 파일을 다시 생성하세요.",
    );
    process.exit(1);
  }
}

const ffmpegManifest = readFileSync(ffmpegManifestPath, "utf8");
function manifestBuild(lines, section) {
  const start = lines.indexOf(section) + 1;
  if (start === 0) {
    return undefined;
  }
  const nextSection = lines.slice(start).findIndex((line) => line.startsWith("["));
  const scoped = lines.slice(
    start,
    nextSection < 0 ? undefined : start + nextSection,
  );
  const buildLine = scoped.find((line) => line.startsWith("build = "));
  return buildLine?.split('"')[1];
}

// Windows 체크아웃(autocrlf)은 CRLF라 줄 끝의 CR을 지워야 섹션 이름이 맞는다.
const manifestLines = ffmpegManifest.split(String.fromCharCode(10)).map((line) => line.replace(/\r$/, ""));
const windowsBuild = manifestBuild(manifestLines, "[ffmpeg]");
const linuxBuild = manifestBuild(
  manifestLines,
  "[ffmpeg.platforms.linux-x86_64]",
);
if (!windowsBuild || !linuxBuild) {
  console.error("[verify-third-party-notices] ERROR: FFmpeg 매니페스트의 build 값을 읽지 못했습니다.");
  process.exit(1);
}

for (const [platform, expectedBuild] of [
  ["windows", windowsBuild],
  ["linux", linuxBuild],
]) {
  const noticePath = ffmpegNoticePaths[platform];
  const notice = readFileSync(noticePath, "utf8");
  if (!notice.includes("Manifest-Build: " + expectedBuild)) {
    console.error(
      "[verify-third-party-notices] STALE: " + noticePath + "의 빌드가 " +
        expectedBuild + "와 일치하지 않습니다.",
    );
    process.exit(1);
  }
}
// Precise-scan notice: the pinned model hash and platform runtime versions must match the manifests.
function manifestValue(text, key) {
  const match = text.match(new RegExp(`^\\s*${key}\\s*=\\s*"([^"]+)"`, "m"));
  return match?.[1];
}
const modelSha = manifestValue(readFileSync(modelsManifestPath, "utf8"), "sha256");
const ortManifest = readFileSync(ortManifestPath, "utf8");
const ortWindowsVersion = manifestValue(ortManifest, "windows_version");
const ortLinuxVersion = manifestValue(ortManifest, "linux_version");
const openvinoVersion = manifestValue(ortManifest, "openvino_version");
const preciseNotice = readFileSync(preciseNoticePath, "utf8");
if (
  !modelSha ||
  !ortWindowsVersion ||
  !ortLinuxVersion ||
  !openvinoVersion ||
  !preciseNotice.includes(`sha256=${modelSha}`) ||
  !preciseNotice.includes(
    `Manifest-OnnxRuntime: windows=${ortWindowsVersion} linux=${ortLinuxVersion}`,
  ) ||
  !preciseNotice.includes(`Manifest-OpenVINO-Plugin: ${openvinoVersion}`)
) {
  console.error(
    "[verify-third-party-notices] STALE: " + preciseNoticePath +
      "가 모델·ONNX Runtime 매니페스트와 일치하지 않습니다.",
  );
  process.exit(1);
}
console.log("[verify-third-party-notices] OK: 모든 고지문이 lockfile 및 FFmpeg·모델·ONNX Runtime 매니페스트와 일치합니다.");
