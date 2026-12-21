import { describe, expect, it } from "vitest";
import {
  fileName,
  formatBitrate,
  formatBytes,
  formatDate,
  formatDuration,
  formatNumber,
  formatResolution,
  formatTime,
  parentDir,
  resolutionLabel,
  shortParentDir,
  splitFileName,
  trustClass,
  trustLabel,
  trustShortLabel,
} from "./format";

describe("path helpers", () => {
  it("extracts the basename from forward- and back-slash paths", () => {
    expect(fileName("/media/movies/a.mkv")).toBe("a.mkv");
    expect(fileName("C:\\videos\\clip.mp4")).toBe("clip.mp4");
    expect(fileName("loose.mp4")).toBe("loose.mp4");
  });

  it("extracts the parent directory", () => {
    expect(parentDir("/media/movies/a.mkv")).toBe("/media/movies");
    expect(parentDir("C:\\videos\\clip.mp4")).toBe("C:/videos");
    expect(parentDir("loose.mp4")).toBe("");
  });

  it("shortens deep shared prefixes while preserving differentiating trailing directories", () => {
    const a = "/synthetic/nas_pool/volume1/family_archive/2025/summer_trip/clip.mp4";
    const b = "/synthetic/nas_pool/volume2/backup_staging/incoming_imports/2025_copy/clip.mp4";
    expect(shortParentDir(a, [a, b])).toBe("…/volume1/family_archive/2025/summer_trip");
    expect(shortParentDir(b, [a, b])).toBe("…/volume2/backup_staging/incoming_imports/2025_copy");
    expect(shortParentDir("/v/1.mp4", ["/v/1.mp4", "/v/2.mp4"])).toBe("/v");
    expect(shortParentDir("/a/b/c/d/e/f/very_long_folder_name_here/clip.mp4")).toBe(
      "…/f/very_long_folder_name_here",
    );
  });

  it("splits filenames while preserving trailing extension", () => {
    expect(splitFileName("vacation.2026.final.mp4")).toEqual({
      stem: "vacation.2026.final",
      ext: ".mp4",
    });
    expect(splitFileName(".hidden")).toEqual({ stem: ".hidden", ext: "" });
    expect(splitFileName("no_extension")).toEqual({ stem: "no_extension", ext: "" });
    expect(splitFileName("trailing.")).toEqual({ stem: "trailing.", ext: "" });
  });
});

describe("formatBytes", () => {
  it("scales through binary units", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(512)).toBe("512 B");
    expect(formatBytes(1024)).toBe("1.0 KB");
    expect(formatBytes(1536)).toBe("1.5 KB");
    expect(formatBytes(1024 ** 3)).toBe("1.0 GB");
    expect(formatBytes(1024 ** 4 * 2)).toBe("2.0 TB");
  });

  it("guards against negative / non-finite input", () => {
    expect(formatBytes(-5)).toBe("0 B");
    expect(formatBytes(Number.NaN)).toBe("0 B");
  });
});

describe("formatDuration", () => {
  it("renders exact milliseconds and hours without rounding the scene", () => {
    expect(formatDuration(3_661_999, "milliseconds")).toBe("1:01:01.999");
    expect(formatDuration(59_999, "milliseconds")).toBe("00:59.999");
  });
  it("renders M:SS under an hour and H:MM:SS over", () => {
    expect(formatDuration(0)).toBe("0:00");
    expect(formatDuration(65_000)).toBe("1:05");
    expect(formatDuration(3_661_000)).toBe("1:01:01");
  });
});

describe("resolution", () => {
  it("formats WIDTH×HEIGHT", () => {
    expect(formatResolution(3840, 2160)).toBe("3840×2160");
  });

  it("labels common resolutions", () => {
    expect(resolutionLabel(3840, 2160)).toBe("4K");
    expect(resolutionLabel(2560, 1440)).toBe("1440p");
    expect(resolutionLabel(1920, 1080)).toBe("1080p");
    expect(resolutionLabel(1280, 720)).toBe("720p");
    expect(resolutionLabel(854, 480)).toBe("480p");
    expect(resolutionLabel(640, 360)).toBe("360p");
  });
});

describe("formatBitrate", () => {
  it("renders Mbps with one decimal", () => {
    expect(formatBitrate(8_000_000)).toBe("8.0 Mbps");
    expect(formatBitrate(0)).toBe("—");
  });
});

describe("trust labels", () => {
  it("maps each level to a Korean label and css class", () => {
    expect(trustLabel("EXACT")).toBe("완전 동일");
    expect(trustLabel("VERY_LIKELY")).toBe("유사 (재인코딩)");
    expect(trustLabel("POSSIBLE")).toBe("유사 (추정)");
    expect(trustClass("EXACT")).toBe("exact");
    expect(trustClass("VERY_LIKELY")).toBe("very-likely");
    expect(trustClass("POSSIBLE")).toBe("possible");
  });

  it("drops the 유사 prefix in the compact label", () => {
    expect(trustShortLabel("EXACT")).toBe("완전 동일");
    expect(trustShortLabel("VERY_LIKELY")).toBe("재인코딩");
    expect(trustShortLabel("POSSIBLE")).toBe("추정");
  });
});

describe("re-exported Intl formatters", () => {
  it("formats numbers with locale thousands separator", () => {
    expect(formatNumber(1234567)).toBe("1,234,567");
  });

  it("formats dates and times", () => {
    const d = new Date(2026, 0, 15, 14, 30);
    expect(formatDate(d)).toBeDefined();
    expect(formatTime(d)).toBeDefined();
  });
});
