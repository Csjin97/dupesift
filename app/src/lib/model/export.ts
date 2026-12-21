import { t } from "../i18n";
import type { BestCopyMode } from "../data/settings";
import { resolveBestFileId } from "./best-copy";
import { clusterSubGroups, defaultClusterSelection } from "./safe-delete";
import { fileName, formatResolution } from "./format";
import type { ContentCluster } from "./types";

function escapeCsvField(val: string | number | boolean | null | undefined): string {
  if (val === null || val === undefined) return "";
  let str = String(val);

  if (/^[=+\-@\t\r]/.test(str)) str = `'${str}`;
  if (str.includes(",") || str.includes('"') || str.includes("\n") || str.includes("\r")) {
    return `"${str.replace(/"/g, '""')}"`;
  }
  return str;
}

export function exportClustersToCsv(
  clusters: readonly ContentCluster[],
  bestCopyMode: BestCopyMode = "archival",
): string {
  const headers = [
    t("export.header_group_id"),
    t("export.header_trust"),
    t("export.header_is_keep_recommended"),
    t("export.header_is_target_for_cleanup"),
    t("export.header_file_id"),
    t("export.header_file_name"),
    t("export.header_full_path"),
    t("export.header_size_bytes"),
    t("export.header_resolution"),
    t("export.header_bitrate_bps"),
    t("export.header_duration_ms"),
    t("export.header_codec"),
    t("export.header_container"),
  ];

  const rows: string[] = [headers.join(",")];

  for (const c of clusters) {
    const selectedIds = defaultClusterSelection(c, bestCopyMode);
    const bestIds = new Set<number>();
    for (const sub of clusterSubGroups(c)) {
      if (sub.trust === "POSSIBLE") continue;
      const best = resolveBestFileId(sub, bestCopyMode, bestCopyMode);
      if (best !== null) bestIds.add(best);
    }
    for (const m of c.members) {
      const isBest = bestIds.has(m.fileId);
      const isSelected = selectedIds.has(m.fileId);
      const row = [
        escapeCsvField(c.clusterId),
        escapeCsvField(c.representativeTrust),
        escapeCsvField(isBest ? "Y" : "N"),
        escapeCsvField(isSelected ? "Y" : "N"),
        escapeCsvField(m.fileId),
        escapeCsvField(fileName(m.path)),
        escapeCsvField(m.path),
        escapeCsvField(m.sizeBytes),
        escapeCsvField(formatResolution(m.width, m.height)),
        escapeCsvField(m.bitrateBps),
        escapeCsvField(m.durationMs),
        escapeCsvField(m.codec),
        escapeCsvField(m.container),
      ];
      rows.push(row.join(","));
    }
  }

  return `\uFEFF${rows.join("\r\n")}`;
}

export function triggerFileDownload(content: string, filename: string, mimeType: string): void {
  const blob = new Blob([content], { type: mimeType });
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  document.body.removeChild(a);
  setTimeout(() => URL.revokeObjectURL(url), 1000);
}
