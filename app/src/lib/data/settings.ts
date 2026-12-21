
import type { TranslationKey } from "../i18n";
import { invokeSafe } from "../ipc/rpc";
import { safeStorageGet, safeStorageSet } from "./safe-storage";
import {
  validateHwaccelDevices,
  validateWireSettings,
  type WireHwaccelDevice,
  type WireSettings,
  type WireSettingsPatch,
} from "../ipc/validate";
import type { LogFilterStatus, LogLevel } from "../model/types";


export type CpuThrottle = "full" | "balanced" | "eco";
export type FolderMatchMode = "all" | "across_roots_only";
export type HwaccelDevice = WireHwaccelDevice;


export const CPU_THROTTLE_OPTIONS: ReadonlyArray<{
  value: CpuThrottle;
  labelKey: TranslationKey;
  hintKey: TranslationKey;
}> = [
  { value: "full", labelKey: "settings.throttle_full_label", hintKey: "settings.throttle_full_hint" },
  { value: "balanced", labelKey: "settings.throttle_balanced_label", hintKey: "settings.throttle_balanced_hint" },
  { value: "eco", labelKey: "settings.throttle_eco_label", hintKey: "settings.throttle_eco_hint" },
];

function isCpuThrottle(v: unknown): v is CpuThrottle {
  return v === "full" || v === "balanced" || v === "eco";
}


export type BestCopyMode = "archival" | "space_saving" | "max_quality" | "min_size" | "compatible" | "max_resolution";


export const BEST_COPY_MODE_OPTIONS: ReadonlyArray<{
  value: BestCopyMode;
  labelKey: TranslationKey;
  hintKey: TranslationKey;
}> = [
  { value: "archival", labelKey: "settings.best_copy_archival_label", hintKey: "settings.best_copy_archival_hint" },
  { value: "space_saving", labelKey: "settings.best_copy_space_saving_label", hintKey: "settings.best_copy_space_saving_hint" },
  { value: "max_quality", labelKey: "settings.best_copy_max_quality_label", hintKey: "settings.best_copy_max_quality_hint" },
  { value: "min_size", labelKey: "settings.best_copy_min_size_label", hintKey: "settings.best_copy_min_size_hint" },
  { value: "compatible", labelKey: "settings.best_copy_compatible_label", hintKey: "settings.best_copy_compatible_hint" },
  { value: "max_resolution", labelKey: "settings.best_copy_max_resolution_label", hintKey: "settings.best_copy_max_resolution_hint" },
];

function isBestCopyMode(v: unknown): v is BestCopyMode {
  return v === "archival" || v === "space_saving" || v === "max_quality" || v === "min_size" || v === "compatible" || v === "max_resolution";
}





function isLogLevel(v: unknown): v is LogLevel {
  return v === "error" || v === "warn" || v === "info" || v === "debug" || v === "trace";
}

export function defaultLogFilterStatus(): LogFilterStatus {
  return {
    defaultLevel: "info",
    envDefaultLevel: null,
    hasOperatorDirectives: false,
  };
}

export type { LogFilterStatus, LogLevel };

export interface Settings {
  folderMatchMode: FolderMatchMode;
  scanFolders: string[];
  autoIndex: boolean;
  excludeRules: string[];
  runOnBoot: boolean;
  cpuThrottle: CpuThrottle;
  bestCopyMode: BestCopyMode;
  workerCount: number | null;
  cpuCores: number;
  learnedAnalysisEnabled: boolean;
  indexingEnabled: boolean;
  hwaccelDecode: boolean;
  gpuInference: boolean;
  /** Hardware decode device id from `list_hwaccel_devices`; null is automatic. */
  hwaccelDevice: string | null;
  /** 파일당 FFmpeg 실행 시간 상한(분, 1~30). */
  decodeFileBudgetMinutes: number;
  /** 사용자가 저장한 기본 로그 레벨. null이면 미저장(RUST_LOG 기본값 또는 info). */
  logLevel: LogLevel | null;
  /** 서버가 보고하는 현재 적용 로그 필터 상태(읽기 전용). */
  logFilter: LogFilterStatus;
}

/** 파일당 FFmpeg 실행 시간 상한 기본값·범위(분). Rust `dupesift_core::DEFAULT_DECODE_FILE_BUDGET_MINUTES`,
 * `DECODE_FILE_BUDGET_MINUTES_RANGE`와 같아야 한다. */
export const DEFAULT_DECODE_FILE_BUDGET_MINUTES = 5;
export const DECODE_FILE_BUDGET_MINUTES_MAX = 30;

function isFileBudgetMinutes(v: unknown): v is number {
  return typeof v === "number" && Number.isInteger(v) && v >= 1 && v <= DECODE_FILE_BUDGET_MINUTES_MAX;
}

export function defaultSettings(): Settings {
  return {
    folderMatchMode: "all",
    scanFolders: [],
    autoIndex: true,
    // Rust DaemonSettings 기본값과 같은 값이다.
    excludeRules: ["$RECYCLE.BIN", "System Volume Information"],
    runOnBoot: false,
    cpuThrottle: "balanced",
    bestCopyMode: "archival",
    workerCount: null,
    cpuCores: 1,
    learnedAnalysisEnabled: false,
    indexingEnabled: true,
    hwaccelDecode: false,
    gpuInference: false,
    hwaccelDevice: null,
    decodeFileBudgetMinutes: DEFAULT_DECODE_FILE_BUDGET_MINUTES,
    logLevel: null,
    logFilter: defaultLogFilterStatus(),
  };
}

export const SETTINGS_STORAGE_KEY = "dupesift.settings";

function fromWire(w: WireSettings): Settings {
  const learnedAnalysisEnabled =
    typeof w.learned_analysis_enabled === "boolean"
      ? w.learned_analysis_enabled
      : false;
  const logLevel: LogLevel | null =
    w.log_level !== undefined && w.log_level !== null && isLogLevel(w.log_level)
      ? w.log_level
      : null;
  const logFilter: LogFilterStatus = {
    defaultLevel: w.log_filter.default_level,
    envDefaultLevel: w.log_filter.env_default_level,
    hasOperatorDirectives: w.log_filter.has_operator_directives,
  };

  return {
    folderMatchMode: w.folder_match_mode === "across_roots_only" ? "across_roots_only" : "all",
    scanFolders: w.scan_folders,
    autoIndex: w.auto_index,
    excludeRules: w.exclude_rules,
    runOnBoot: w.run_on_boot,
    cpuThrottle: isCpuThrottle(w.cpu_throttle) ? w.cpu_throttle : "balanced",
    bestCopyMode: isBestCopyMode(w.best_copy_mode) ? w.best_copy_mode : "archival",
    workerCount:
      typeof w.idle_worker_count === "number" ? w.idle_worker_count : null,
    cpuCores: typeof w.cpu_cores === "number" && w.cpu_cores >= 1 ? w.cpu_cores : 1,
    learnedAnalysisEnabled,
    indexingEnabled:
      typeof w.indexing_enabled === "boolean" ? w.indexing_enabled : true,
    hwaccelDecode:
      typeof w.hwaccel_decode === "boolean" ? w.hwaccel_decode : false,
    gpuInference:
      typeof w.gpu_inference === "boolean" ? w.gpu_inference : false,
    hwaccelDevice: typeof w.hwaccel_device === "string" ? w.hwaccel_device : null,
    decodeFileBudgetMinutes: isFileBudgetMinutes(w.decode_file_budget_minutes)
      ? w.decode_file_budget_minutes
      : DEFAULT_DECODE_FILE_BUDGET_MINUTES,
    logLevel,
    logFilter,
  };
}

function toWire(s: Settings): Omit<WireSettings, "log_filter"> {
  return {
    folder_match_mode: s.folderMatchMode,
    scan_folders: s.scanFolders,
    auto_index: s.autoIndex,
    exclude_rules: s.excludeRules,
    run_on_boot: s.runOnBoot,
    cpu_throttle: s.cpuThrottle,
    best_copy_mode: s.bestCopyMode,
    idle_worker_count: s.workerCount,
    cpu_cores: s.cpuCores,
    learned_analysis_enabled: s.learnedAnalysisEnabled,
    indexing_enabled: s.indexingEnabled,
    hwaccel_decode: s.hwaccelDecode,
    gpu_inference: s.gpuInference,
    hwaccel_device: s.hwaccelDevice,
    decode_file_budget_minutes: s.decodeFileBudgetMinutes,
    log_level: s.logLevel,
  };
}

/** 저장된 값이 손상돼도 경로·규칙 목록에 문자열이 아닌 항목이 섞이지 않게 버린다. */
function stringsOnly(values: readonly unknown[]): string[] {
  return values.filter((item): item is string => typeof item === "string");
}

export function coerceSettings(value: unknown): Settings {
  const d = defaultSettings();
  if (typeof value !== "object" || value === null) {
    return d;
  }
  const v = value as Record<string, unknown>;
  const learnedAnalysisEnabled: boolean =
    typeof v.learnedAnalysisEnabled === "boolean"
      ? v.learnedAnalysisEnabled
      : d.learnedAnalysisEnabled;
  const logLevel: LogLevel | null = isLogLevel(v.logLevel) ? v.logLevel : null;
  const rawFilter =
    typeof v.logFilter === "object" && v.logFilter !== null
      ? (v.logFilter as Record<string, unknown>)
      : null;
  const logFilter: LogFilterStatus = rawFilter
    ? {
        defaultLevel: rawFilter.defaultLevel === "off" || isLogLevel(rawFilter.defaultLevel) ? rawFilter.defaultLevel : "info",
        envDefaultLevel: rawFilter.envDefaultLevel === "off" || isLogLevel(rawFilter.envDefaultLevel)
          ? rawFilter.envDefaultLevel
          : null,
        hasOperatorDirectives:
          typeof rawFilter.hasOperatorDirectives === "boolean"
            ? rawFilter.hasOperatorDirectives
            : false,
      }
    : d.logFilter;

  return {
    folderMatchMode: v.folderMatchMode === "across_roots_only" ? "across_roots_only" : "all",
    scanFolders: Array.isArray(v.scanFolders) ? stringsOnly(v.scanFolders) : d.scanFolders,
    autoIndex: typeof v.autoIndex === "boolean" ? v.autoIndex : d.autoIndex,
    excludeRules: Array.isArray(v.excludeRules) ? stringsOnly(v.excludeRules) : d.excludeRules,
    runOnBoot: typeof v.runOnBoot === "boolean" ? v.runOnBoot : d.runOnBoot,
    cpuThrottle: isCpuThrottle(v.cpuThrottle) ? v.cpuThrottle : d.cpuThrottle,
    bestCopyMode: isBestCopyMode(v.bestCopyMode) ? v.bestCopyMode : d.bestCopyMode,
    workerCount:
      typeof v.workerCount === "number" || v.workerCount === null
        ? (v.workerCount as number | null)
        : d.workerCount,
    cpuCores:
      typeof v.cpuCores === "number" && v.cpuCores >= 1 ? v.cpuCores : d.cpuCores,
    learnedAnalysisEnabled,
    indexingEnabled:
      typeof v.indexingEnabled === "boolean"
        ? v.indexingEnabled
        : d.indexingEnabled,
    hwaccelDecode:
      typeof v.hwaccelDecode === "boolean" ? v.hwaccelDecode : d.hwaccelDecode,
    gpuInference:
      typeof v.gpuInference === "boolean" ? v.gpuInference : d.gpuInference,
    hwaccelDevice:
      typeof v.hwaccelDevice === "string" || v.hwaccelDevice === null
        ? v.hwaccelDevice
        : d.hwaccelDevice,
    decodeFileBudgetMinutes: isFileBudgetMinutes(v.decodeFileBudgetMinutes)
      ? v.decodeFileBudgetMinutes
      : d.decodeFileBudgetMinutes,
    logLevel,
    logFilter,
  };
}


/** 서버가 내장 UI를 서빙할 때 `window.__DUPESIFT_WEB__`을 주입한다(assets.rs). */
function hasDaemonBackend(): boolean {
  return (
    typeof window !== "undefined" &&
    (window as unknown as { __DUPESIFT_WEB__?: boolean }).__DUPESIFT_WEB__ === true
  );
}


/** Hardware decode devices the server can open. The daemon probes them once per process. */
export async function listHwaccelDevices(): Promise<HwaccelDevice[]> {
  return validateHwaccelDevices(
    "list_hwaccel_devices",
    await invokeSafe("list_hwaccel_devices"),
  );
}

export async function loadSettings(): Promise<Settings> {
  if (hasDaemonBackend()) {
    const raw = await invokeSafe("get_settings");
    const wire = validateWireSettings("get_settings", raw);
    return fromWire(wire);
  }
  const raw = safeStorageGet(SETTINGS_STORAGE_KEY);
  if (raw === null) {
    return defaultSettings();
  }
  try {
    return coerceSettings(JSON.parse(raw));
  } catch {
    return defaultSettings();
  }
}


function settingsPatch(previous: Settings, next: Settings): WireSettingsPatch {
  const before = toWire(previous);
  const { scan_folders, cpu_cores: _cores, ...editable } = toWire(next);
  const patch: WireSettingsPatch = Object.fromEntries(
    Object.entries(editable).filter(([key, value]) =>
      JSON.stringify(value) !== JSON.stringify(before[key as keyof typeof editable])),
  );
  const added = scan_folders.filter((folder) => !before.scan_folders.includes(folder));
  const removed = before.scan_folders.filter((folder) => !scan_folders.includes(folder));
  if (added.length) patch.add_folders = added;
  if (removed.length) patch.remove_folders = removed;
  return patch;
}

async function writeSettings(previous: Settings, settings: Settings): Promise<Settings> {
  if (hasDaemonBackend()) {
    const raw = await invokeSafe("set_settings", {
      settings: settingsPatch(previous, settings),
    });
    const stored = validateWireSettings("set_settings", raw);
    return fromWire(stored);
  }
  safeStorageSet(SETTINGS_STORAGE_KEY, JSON.stringify(settings));
  return settings;
}

// Serialize read/modify/write operations so rapid UI changes cannot overwrite
// one another with stale full-settings snapshots.
let settingsWriteQueue: Promise<void> = Promise.resolve();

function enqueueSettingsWrite<T>(operation: () => Promise<T>): Promise<T> {
  const result = settingsWriteQueue.then(operation);
  settingsWriteQueue = result.then(() => undefined, () => undefined);
  return result;
}

export function updateSettings(
  update: (current: Settings) => Settings,
): Promise<Settings> {
  return enqueueSettingsWrite(async () => {
    const current = await loadSettings();
    const next = update(current);
    return next === current ? current : writeSettings(current, next);
  });
}


export async function addScanFolder(path: string): Promise<Settings> {
  // Keep the path as given: on Linux a trailing space is part of the folder name. Typed input
  // is trimmed by the caller before it gets here.
  const isWindowsPath = /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\");
  const normalized = isWindowsPath ? path.replace(/\\/g, "/") : path;
  return updateSettings((fresh) => {
    if (!normalized.trim() || fresh.scanFolders.includes(normalized)) return fresh;
    return {
      ...fresh,
      scanFolders: [...fresh.scanFolders, normalized],
    };
  });
}


export async function removeScanFolder(path: string): Promise<Settings> {
  return updateSettings((fresh) => ({
    ...fresh,
    scanFolders: fresh.scanFolders.filter((f) => f !== path),
  }));
}
