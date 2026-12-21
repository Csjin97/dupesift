import type { TrustLevel } from "./types";
import { t, formatNumber, formatDate, formatTime } from "../i18n";

export { formatNumber, formatDate, formatTime };

export function fileName(path: string): string {
  const normalised = path.replace(/\\/g, "/");
  const idx = normalised.lastIndexOf("/");
  return idx === -1 ? normalised : normalised.slice(idx + 1);
}

/**
 * Splits a basename into stem and trailing extension (e.g. ".mp4") so CSS
 * can truncate the stem with an ellipsis while keeping the extension visible.
 */
export function splitFileName(name: string): { stem: string; ext: string } {
  const dot = name.lastIndexOf(".");
  if (dot <= 0 || dot === name.length - 1 || name.length - dot > 8) {
    return { stem: name, ext: "" };
  }
  return { stem: name.slice(0, dot), ext: name.slice(dot) };
}

export function parentDir(path: string): string {
  const normalised = path.replace(/\\/g, "/");
  const idx = normalised.lastIndexOf("/");
  return idx === -1 ? "" : normalised.slice(0, idx);
}

/**
 * Shortens deep directory paths so differentiating trailing folders stay visible
 * instead of truncating to identical prefixes. Always keep the full path in `title`.
 */
export function shortParentDir(path: string, peerPaths?: readonly string[]): string {
  const dir = parentDir(path);
  if (!dir) return "";

  const segments = dir.split("/").filter(Boolean);
  if (segments.length <= 1) return dir;

  if (peerPaths && peerPaths.length >= 2) {
    const peerSegLists = peerPaths
      .map((p) => parentDir(p).split("/").filter(Boolean))
      .filter((segs) => segs.length > 0);
    if (peerSegLists.length >= 2) {
      let common = 0;
      const minLen = Math.min(...peerSegLists.map((s) => s.length));
      while (
        common < minLen - 1 &&
        peerSegLists.every((s) => s[common] === peerSegLists[0][common])
      ) {
        common += 1;
      }
      if (common >= 2 && segments.length > common) {
        return `…/${segments.slice(common).join("/")}`;
      }
    }
  }

  if (dir.length > 36 && segments.length > 2) {
    return `…/${segments.slice(-2).join("/")}`;
  }
  return dir;
}

export const BYTE_UNITS = ["B", "KB", "MB", "GB", "TB", "PB"] as const;

export function formatByteMagnitude(
  absBytes: number,
  options?: { dropWholeDecimal?: boolean },
): string {
  if (!Number.isFinite(absBytes) || absBytes <= 0) {
    return "0 B";
  }
  const exp = Math.min(
    BYTE_UNITS.length - 1,
    Math.floor(Math.log(absBytes) / Math.log(1024)),
  );
  const value = absBytes / 1024 ** exp;
  const text =
    exp === 0 || (options?.dropWholeDecimal && value % 1 === 0)
      ? formatNumber(value, { maximumFractionDigits: 0 })
      : formatNumber(value, {
          minimumFractionDigits: 1,
          maximumFractionDigits: 1,
        });
  return `${text} ${BYTE_UNITS[exp]}`;
}

export function formatBytes(bytes: number): string {
  return formatByteMagnitude(bytes);
}

export function formatDuration(durationMs: number, precision: "seconds" | "milliseconds" = "seconds"): string {
  const totalSeconds = Math.max(0, precision === "milliseconds" ? Math.floor(durationMs / 1000) : Math.round(durationMs / 1000));
  const hours = Math.floor(totalSeconds / 3600);
  const minutes = Math.floor((totalSeconds % 3600) / 60);
  const seconds = totalSeconds % 60;
  const pad = (n: number): string => String(n).padStart(2, "0");
  const whole = hours > 0
    ? `${hours}:${pad(minutes)}:${pad(seconds)}`
    : `${precision === "milliseconds" ? pad(minutes) : minutes}:${pad(seconds)}`;
  return precision === "milliseconds" ? `${whole}.${String(Math.max(0, durationMs) % 1000).padStart(3, "0")}` : whole;
}

export function formatResolution(width: number, height: number): string {
  return `${width}×${height}`;
}

export function resolutionLabel(width: number, height: number): string {
  const longEdge = Math.max(width, height);
  const shortEdge = Math.min(width, height);
  if (longEdge >= 3840) return "4K";
  if (longEdge >= 2560) return "1440p";
  if (shortEdge >= 1080) return "1080p";
  if (shortEdge >= 720) return "720p";
  if (shortEdge >= 480) return "480p";
  return `${shortEdge}p`;
}

export function formatBitrate(bitrateBps: number): string {
  if (!Number.isFinite(bitrateBps) || bitrateBps <= 0) {
    return "—";
  }
  const val = bitrateBps / 1_000_000;
  return `${formatNumber(val, { minimumFractionDigits: 1, maximumFractionDigits: 1 })} Mbps`;
}

export function trustLabel(trust: TrustLevel): string {
  switch (trust) {
    case "EXACT":
      return t("trust.exact");
    case "VERY_LIKELY":
      return t("trust.very_likely");
    case "POSSIBLE":
      return t("trust.possible");
  }
}

export function trustShortLabel(trust: TrustLevel): string {
  switch (trust) {
    case "EXACT":
      return t("trust.exact");
    case "VERY_LIKELY":
      return t("trust.very_likely_short");
    case "POSSIBLE":
      return t("trust.possible_short");
  }
}

export function trustClass(trust: TrustLevel): string {
  switch (trust) {
    case "EXACT":
      return "exact";
    case "VERY_LIKELY":
      return "very-likely";
    case "POSSIBLE":
      return "possible";
  }
}
