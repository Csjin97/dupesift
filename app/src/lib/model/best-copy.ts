import type { DuplicateGroup, FileEntry, ModeBestIds } from "./types";
import type { BestCopyMode } from "../data/settings";

export type { ModeBestIds };

function hasMember(members: readonly FileEntry[], fileId: number): boolean {
  for (let i = 0; i < members.length; i += 1) {
    if (members[i].fileId === fileId) return true;
  }
  return false;
}

/**
 * Returns the server-selected best fileId for `mode` if it is present in `group.members`,
 * or `null` when the server did not provide a valid pick for that mode.
 * Never guesses with client-side quality heuristics.
 */
export function resolveBestFileId(
  group: DuplicateGroup,
  mode: BestCopyMode = "archival",
  activeMode: BestCopyMode = "archival",
): number | null {
  if (group.bestByMode !== undefined) {
    const id = group.bestByMode[mode];
    return id !== null && hasMember(group.members, id) ? id : null;
  }
  if (mode === activeMode && group.bestFileId !== null && hasMember(group.members, group.bestFileId)) {
    return group.bestFileId;
  }
  return null;
}

/**
 * Looks up the server-selected best fileId for all six BestCopyMode policies.
 */
export function resolveAllModeBestIds(
  group: DuplicateGroup,
  activeMode: BestCopyMode = "archival",
): ModeBestIds {
  return {
    archival: resolveBestFileId(group, "archival", activeMode),
    space_saving: resolveBestFileId(group, "space_saving", activeMode),
    max_quality: resolveBestFileId(group, "max_quality", activeMode),
    min_size: resolveBestFileId(group, "min_size", activeMode),
    compatible: resolveBestFileId(group, "compatible", activeMode),
    max_resolution: resolveBestFileId(group, "max_resolution", activeMode),
  };
}

/**
 * Places the server-selected best copy for `mode` first while preserving the server order
 * for all remaining members, without mutating `group.members`.
 */
export function membersByQuality(
  group: DuplicateGroup,
  mode: BestCopyMode = "archival",
  activeMode: BestCopyMode = mode,
): FileEntry[] {
  const bestId = resolveBestFileId(group, mode, activeMode);
  if (bestId === null) {
    return [...group.members];
  }
  const bestIdx = group.members.findIndex((m) => m.fileId === bestId);
  if (bestIdx <= 0) {
    return [...group.members];
  }
  const ordered = [...group.members];
  const [best] = ordered.splice(bestIdx, 1);
  ordered.unshift(best);
  return ordered;
}
