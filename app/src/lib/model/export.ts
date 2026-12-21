import { t } from "../i18n";
import type { BestCopyMode } from "../data/settings";
import { resolveBestFileId } from "./best-copy";
import { clusterSubGroups, defaultClusterSelection } from "./safe-delete";
import { fileName, formatResolution } from "./format";
import type { ContentCluster } from "./types";

/**
 * CSV 특수문자(쉼표, 따옴표, 줄바꿈)를 RFC 4180 규칙에 따라 이스케이프한다.
 */
function escapeCsvField(val: string | number | boolean | null | undefined): string {
  if (val === null || val === undefined) return "";
  let str = String(val);
  // Spreadsheet apps evaluate cells starting with these as formulas (CSV injection).
  if (/^[=+\-@\t\r]/.test(str)) str = `'${str}`;
  if (str.includes(",") || str.includes('"') || str.includes("\n") || str.includes("\r")) {
    return `"${str.replace(/"/g, '""')}"`;
  }
  return str;
}

/**
 * 현재 클러스터 목록을 CSV 문자열로 변환한다.
 * Excel 한글 깨짐을 방지하기 위해 UTF-8 BOM(\uFEFF)을 포함한다.
 * 주의: 파일 경로가 포함되므로 로그나 콘솔에 출력하지 않는다.
 */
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

  // UTF-8 BOM
  return `\uFEFF${rows.join("\r\n")}`;
}

/**
 * 브라우저 환경에서 텍스트 콘텐츠를 파일로 내려받는다.
 * 민감한 파일 경로 보호를 위해 파일 내용이나 경로를 콘솔에 기록하지 않는다.
 */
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
