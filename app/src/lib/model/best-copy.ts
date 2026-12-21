
import type { DuplicateGroup, FileEntry } from "./types";
import type { BestCopyMode } from "../data/settings";


export function codecEfficiency(codec: string | null): number {
  if (!codec) return 100;
  const c = codec.toLowerCase();
  if (c.includes("av1")) return 350;
  if (c.includes("h265") || c.includes("hevc")) return 300;
  if (c.includes("vp9")) return 260;
  if (c.includes("h264") || c.includes("avc")) return 200;
  return 100;
}


export function effectiveBitrate(file: FileEntry, mode: BestCopyMode): number {
  if (mode === "archival" || mode === "min_size" || mode === "compatible" || mode === "max_resolution") {
    return file.bitrateBps;
  }
  return file.bitrateBps * (codecEfficiency(file.codec) / 100);
}


export function pixelCount(file: FileEntry): number {
  return file.width * file.height;
}


export function compatibilityScore(file: FileEntry): number {
  let score = 0;
  if (file.codec) {
    const c = file.codec.toLowerCase();
    if (c.includes("h264") || c.includes("avc")) {
      score += 5;
    }
  }
  if (file.container) {
    const cont = file.container.toLowerCase();
    if (cont.includes("mp4")) {
      score += 5;
    }
  }
  return score;
}


export function compareQuality(a: FileEntry, b: FileEntry, mode: BestCopyMode = "archival"): number {
  if (mode === "min_size") {
    if (a.sizeBytes !== b.sizeBytes) {
      return a.sizeBytes - b.sizeBytes; 
    }
    return a.fileId - b.fileId;
  }

  const byPixels = pixelCount(b) - pixelCount(a);
  if (byPixels !== 0) return byPixels;

  if (mode === "compatible") {
    const byComp = compatibilityScore(b) - compatibilityScore(a);
    if (byComp !== 0) return byComp;
  }

  const byBitrate = effectiveBitrate(b, mode) - effectiveBitrate(a, mode);
  if (byBitrate !== 0) return byBitrate;
  const bySize = b.sizeBytes - a.sizeBytes;
  if (bySize !== 0) return bySize;
  return a.fileId - b.fileId;
}


export function clientBestFileId(members: readonly FileEntry[], mode: BestCopyMode = "archival"): number | null {
  if (members.length === 0) return null;
  let best = members[0];
  for (let i = 1; i < members.length; i += 1) {
    const candidate = members[i];
    if (compareQuality(candidate, best, mode) < 0) {
      best = candidate;
    }
  }
  return best.fileId;
}


export function resolveBestFileId(
  group: DuplicateGroup,
  mode: BestCopyMode = "archival",
  activeMode: BestCopyMode = "archival"
): number | null {
  if (mode === activeMode && group.bestFileId !== null) {
    const members = group.members;
    for (let i = 0; i < members.length; i += 1) {
      if (members[i].fileId === group.bestFileId) {
        return group.bestFileId;
      }
    }
  }
  return clientBestFileId(group.members, mode);
}


export interface ModeBestIds {
  archival: number | null;
  space_saving: number | null;
  max_quality: number | null;
  min_size: number | null;
  compatible: number | null;
  max_resolution: number | null;
}

/**
 * Resolves the best fileId for all six BestCopyMode policies in a single pass
 * over group.members, matching resolveBestFileId(group, mode, activeMode) for every mode.
 */
export function resolveAllModeBestIds(
  group: DuplicateGroup,
  activeMode: BestCopyMode = "archival",
): ModeBestIds {
  const members = group.members;
  if (members.length === 0) {
    return {
      archival: null,
      space_saving: null,
      max_quality: null,
      min_size: null,
      compatible: null,
      max_resolution: null,
    };
  }

  let bestArchival = members[0];
  let bestArchivalPx = pixelCount(bestArchival);

  let bestSpace = members[0];
  let bestSpacePx = bestArchivalPx;
  let bestSpaceEff = effectiveBitrate(bestSpace, "space_saving");

  let bestMinSize = members[0];

  let bestCompatible = members[0];
  let bestCompatiblePx = bestArchivalPx;
  let bestCompatibleScore = compatibilityScore(bestCompatible);

  const serverBestId = group.bestFileId;
  let serverBestPresent = serverBestId !== null && members[0].fileId === serverBestId;

  for (let i = 1; i < members.length; i += 1) {
    const m = members[i];
    if (!serverBestPresent && serverBestId !== null && m.fileId === serverBestId) {
      serverBestPresent = true;
    }

    if (
      m.sizeBytes < bestMinSize.sizeBytes ||
      (m.sizeBytes === bestMinSize.sizeBytes && m.fileId < bestMinSize.fileId)
    ) {
      bestMinSize = m;
    }

    const px = pixelCount(m);

    if (
      px > bestArchivalPx ||
      (px === bestArchivalPx &&
        (m.bitrateBps > bestArchival.bitrateBps ||
          (m.bitrateBps === bestArchival.bitrateBps &&
            (m.sizeBytes > bestArchival.sizeBytes ||
              (m.sizeBytes === bestArchival.sizeBytes && m.fileId < bestArchival.fileId)))))
    ) {
      bestArchival = m;
      bestArchivalPx = px;
    }

    if (px >= bestSpacePx) {
      const eff = effectiveBitrate(m, "space_saving");
      if (
        px > bestSpacePx ||
        eff > bestSpaceEff ||
        (eff === bestSpaceEff &&
          (m.sizeBytes > bestSpace.sizeBytes ||
            (m.sizeBytes === bestSpace.sizeBytes && m.fileId < bestSpace.fileId)))
      ) {
        bestSpace = m;
        bestSpacePx = px;
        bestSpaceEff = eff;
      }
    }

    if (px >= bestCompatiblePx) {
      const comp = compatibilityScore(m);
      if (
        px > bestCompatiblePx ||
        comp > bestCompatibleScore ||
        (comp === bestCompatibleScore &&
          (m.bitrateBps > bestCompatible.bitrateBps ||
            (m.bitrateBps === bestCompatible.bitrateBps &&
              (m.sizeBytes > bestCompatible.sizeBytes ||
                (m.sizeBytes === bestCompatible.sizeBytes && m.fileId < bestCompatible.fileId)))))
      ) {
        bestCompatible = m;
        bestCompatiblePx = px;
        bestCompatibleScore = comp;
      }
    }
  }

  const out: ModeBestIds = {
    archival: bestArchival.fileId,
    space_saving: bestSpace.fileId,
    max_quality: bestSpace.fileId,
    min_size: bestMinSize.fileId,
    compatible: bestCompatible.fileId,
    max_resolution: bestArchival.fileId,
  };
  if (serverBestPresent && serverBestId !== null) {
    out[activeMode] = serverBestId;
  }
  return out;
}


export function membersByQuality(
  group: DuplicateGroup,
  activeMode: BestCopyMode = "archival"
): FileEntry[] {
  const bestId = resolveBestFileId(group, activeMode, activeMode);
  if (bestId === null) {
    return group.members.toSorted((a, b) => compareQuality(a, b, activeMode));
  }
  return group.members.toSorted((a, b) => {
    if (a.fileId === bestId) return -1;
    if (b.fileId === bestId) return 1;
    return compareQuality(a, b, activeMode);
  });
}
