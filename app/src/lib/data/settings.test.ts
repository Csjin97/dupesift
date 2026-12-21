// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const invokeSafe = vi.fn();
vi.mock("../ipc/rpc", () => ({
  invokeSafe: (...args: unknown[]) => invokeSafe(...args),
}));

const {
  loadSettings,
  updateSettings,
  addScanFolder,
  removeScanFolder,
  defaultSettings,
  coerceSettings,
  SETTINGS_STORAGE_KEY,
} = await import("./settings");

beforeEach(() => {
  invokeSafe.mockReset();
  localStorage.clear();
});

afterEach(() => {
  delete (window as unknown as Record<string, unknown>).__DUPESIFT_WEB__;
});

describe("defaultSettings", () => {
  it("matches the daemon defaults (background+autoIndex on, learned analysis off, no folders, no boot)", () => {
    expect(defaultSettings()).toEqual({
      folderMatchMode: "all",
      scanFolders: [],
      autoIndex: true,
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
      decodeFileBudgetMinutes: 5,
      logLevel: null,
      logFilter: {
        defaultLevel: "info",
        envDefaultLevel: null,
        hasOperatorDirectives: false,
      },
    });
  });
});

describe("defaultSettings excludes", () => {
  it("TS 기본 제외 규칙이 Rust 기본값과 같다", () => {
    expect(defaultSettings().excludeRules).toEqual(["$RECYCLE.BIN", "System Volume Information"]);
  });
});

describe("coerceSettings", () => {
  it("coerces boolean hardware decode and GPU inference flags and ignores legacy hwaccelEnabled", () => {
    expect(coerceSettings({ hwaccelDecode: true })).toMatchObject({ hwaccelDecode: true, gpuInference: false });
    expect(coerceSettings({ hwaccelDecode: true, gpuInference: true })).toMatchObject({ hwaccelDecode: true, gpuInference: true });
    expect(coerceSettings({ hwaccelEnabled: true })).toMatchObject({ hwaccelDecode: false, gpuInference: false });
  });

  it("preserves the supported folder scope and defaults unknown values", () => {
    expect(coerceSettings({ folderMatchMode: "across_roots_only" }).folderMatchMode).toBe("across_roots_only");
    expect(coerceSettings({ folderMatchMode: "invalid" }).folderMatchMode).toBe("all");
  });

  it("fills missing fields from defaults", () => {
    expect(coerceSettings({ scanFolders: ["C:/v"] })).toEqual({
      ...defaultSettings(),
      scanFolders: ["C:/v"],
    });
  });

  it("drops non-string entries from stored folder and exclude lists", () => {
    const s = coerceSettings({
      scanFolders: ["C:/v", 3, null, { path: "D:/x" }, "D:/w"],
      excludeRules: [true, "node_modules", ["nested"]],
    });
    expect(s.scanFolders).toEqual(["C:/v", "D:/w"]);
    expect(s.excludeRules).toEqual(["node_modules"]);
  });

  it("returns defaults for non-object input", () => {
    expect(coerceSettings(null)).toEqual(defaultSettings());
    expect(coerceSettings("nope")).toEqual(defaultSettings());
  });

  it("keeps a valid cpuThrottle and rejects an invalid one", () => {
    expect(coerceSettings({ cpuThrottle: "eco" }).cpuThrottle).toBe("eco");
    expect(coerceSettings({ cpuThrottle: "turbo" }).cpuThrottle).toBe("balanced");
  });

  it("keeps boolean learnedAnalysisEnabled and ignores legacy scanLevel", () => {
    expect(coerceSettings({ learnedAnalysisEnabled: true }).learnedAnalysisEnabled).toBe(true);
    expect(coerceSettings({ scanLevel: "precise" }).learnedAnalysisEnabled).toBe(false);
    expect(coerceSettings({ scanLevel: "thorough" }).learnedAnalysisEnabled).toBe(false);
    expect(coerceSettings({ learnedAnalysisEnabled: "yes" }).learnedAnalysisEnabled).toBe(false);
  });

  it("keeps a valid logLevel and coerces invalid values to null", () => {
    expect(coerceSettings({ logLevel: "debug" }).logLevel).toBe("debug");
    expect(coerceSettings({ logLevel: null }).logLevel).toBeNull();
    expect(coerceSettings({ logLevel: "verbose" }).logLevel).toBeNull();
  });
});

describe("localStorage fallback (browser / vitest)", () => {
  it("loads defaults when nothing is stored", async () => {
    expect(await loadSettings()).toEqual(defaultSettings());
    expect(invokeSafe).not.toHaveBeenCalled();
  });

  it("round-trips a saved value through localStorage", async () => {
    const settings = {
      folderMatchMode: "across_roots_only" as const,
      scanFolders: ["C:/videos", "D:/raw"],
      autoIndex: true,
      excludeRules: ["node_modules"],
      runOnBoot: true,
      cpuThrottle: "eco" as const,
      bestCopyMode: "space_saving" as const,
      workerCount: 3,
      cpuCores: 8,
      learnedAnalysisEnabled: true,
      indexingEnabled: false,
      hwaccelDecode: true,
      gpuInference: false,
      hwaccelDevice: null,
      decodeFileBudgetMinutes: 15,
      logLevel: "debug" as const,
      logFilter: {
        defaultLevel: "info" as const,
        envDefaultLevel: null,
        hasOperatorDirectives: false,
      },
    };
    const stored = await updateSettings(() => settings);
    expect(stored).toEqual(settings);
    expect(localStorage.getItem(SETTINGS_STORAGE_KEY)).not.toBeNull();
    expect(await loadSettings()).toEqual(settings);
    expect(invokeSafe).not.toHaveBeenCalled();
  });

  it("recovers from a corrupt stored blob", async () => {
    localStorage.setItem(SETTINGS_STORAGE_KEY, "{not valid json");
    expect(await loadSettings()).toEqual(defaultSettings());
  });
});

describe("RPC path", () => {
  const defaultWireLogFilter = {
    default_level: "info" as const,
    env_default_level: null,
    has_operator_directives: false,
  };

  beforeEach(() => {
    (window as unknown as Record<string, unknown>).__DUPESIFT_WEB__ = true;
  });

  it("loadSettings reads via get_settings and maps snake_case", async () => {
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["C:/a"],
      auto_index: false,
      exclude_rules: [".trash"],
      run_on_boot: true,
      cpu_throttle: "balanced",
      best_copy_mode: "space_saving",
      idle_worker_count: 4,
      cpu_cores: 12,
      learned_analysis_enabled: false,
      log_level: "debug",
      log_filter: {
        default_level: "debug",
        env_default_level: "warn",
        has_operator_directives: true,
      },
    });
    expect(await loadSettings()).toEqual({
      folderMatchMode: "all",
      scanFolders: ["C:/a"],
      autoIndex: false,
      excludeRules: [".trash"],
      runOnBoot: true,
      cpuThrottle: "balanced",
      bestCopyMode: "space_saving",
      workerCount: 4,
      cpuCores: 12,
      learnedAnalysisEnabled: false,
      indexingEnabled: true,
      hwaccelDecode: false,
      gpuInference: false,
      hwaccelDevice: null,
      decodeFileBudgetMinutes: 5,
      logLevel: "debug",
      logFilter: {
        defaultLevel: "debug",
        envDefaultLevel: "warn",
        hasOperatorDirectives: true,
      },
    });
    expect(invokeSafe).toHaveBeenCalledWith("get_settings");
  });

  it("hwaccel_decode를 왕복 변환하고 없으면 꺼짐으로 본다", async () => {
    const wire = {
      scan_folders: [],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "balanced",
      best_copy_mode: "archival",
      log_filter: defaultWireLogFilter,
    };
    invokeSafe.mockResolvedValueOnce({ ...wire, hwaccel_decode: true, gpu_inference: false });
    expect((await loadSettings()).hwaccelDecode).toBe(true);
    invokeSafe.mockResolvedValueOnce(wire);
    expect((await loadSettings()).hwaccelDecode).toBe(false);

    invokeSafe.mockResolvedValueOnce(wire);
    invokeSafe.mockResolvedValueOnce(wire);
    await updateSettings((current) => ({ ...current, hwaccelDecode: true }));
    expect(invokeSafe).toHaveBeenLastCalledWith("set_settings", {
      settings: { hwaccel_decode: true },
    });
  });

  it("maps a pre-v13 daemon (no worker fields) to auto / 1 core", async () => {
    invokeSafe.mockResolvedValueOnce({
      scan_folders: [],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      log_filter: defaultWireLogFilter,
    });
    const s = await loadSettings();
    expect(s.workerCount).toBeNull();
    expect(s.cpuCores).toBe(1);
    expect(s.learnedAnalysisEnabled).toBe(false);
  });

  it("decode_file_budget_minutes는 범위(1~30) 밖이면 기본값으로 본다", async () => {
    const wire = {
      scan_folders: [],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "balanced",
      best_copy_mode: "archival",
      log_filter: defaultWireLogFilter,
    };
    invokeSafe.mockResolvedValueOnce({ ...wire, decode_file_budget_minutes: 30 });
    expect((await loadSettings()).decodeFileBudgetMinutes).toBe(30);
    invokeSafe.mockResolvedValueOnce({ ...wire, decode_file_budget_minutes: 31 });
    expect((await loadSettings()).decodeFileBudgetMinutes).toBe(5);
  });

  it("learned_analysis_enabled는 boolean을 지원하고 없으면 false이다", async () => {
    const wire = {
      scan_folders: [],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "balanced",
      best_copy_mode: "archival",
      log_filter: defaultWireLogFilter,
    };
    invokeSafe.mockResolvedValueOnce({ ...wire, learned_analysis_enabled: true });
    const learned = await loadSettings();
    expect(learned.learnedAnalysisEnabled).toBe(true);

    invokeSafe.mockResolvedValueOnce(wire);
    expect((await loadSettings()).learnedAnalysisEnabled).toBe(false);
  });

  it("updateSettings sends snake_case wire payload and maps the echo back", async () => {
    invokeSafe.mockResolvedValueOnce({
      scan_folders: [],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "balanced",
      best_copy_mode: "archival",
      log_filter: defaultWireLogFilter,
    });
    invokeSafe.mockResolvedValueOnce({
      folder_match_mode: "across_roots_only",
      scan_folders: ["C:/a"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      log_filter: defaultWireLogFilter,
    });
    const result = await updateSettings(() => ({
      folderMatchMode: "across_roots_only",
      scanFolders: ["C:/a"],
      autoIndex: true,
      excludeRules: [],
      runOnBoot: false,
      cpuThrottle: "eco",
      bestCopyMode: "archival",
      workerCount: 2,
      cpuCores: 8,
      learnedAnalysisEnabled: true,
      indexingEnabled: true,
      hwaccelDecode: false,
      gpuInference: false,
      hwaccelDevice: null,
      decodeFileBudgetMinutes: 20,
      logLevel: "warn",
      logFilter: {
        defaultLevel: "warn",
        envDefaultLevel: null,
        hasOperatorDirectives: false,
      },
    }));
    expect(invokeSafe).toHaveBeenLastCalledWith("set_settings", {
      settings: {
        folder_match_mode: "across_roots_only",
        add_folders: ["C:/a"],
        cpu_throttle: "eco",
        idle_worker_count: 2,
        learned_analysis_enabled: true,
        decode_file_budget_minutes: 20,
        log_level: "warn",
      },
    });
    expect(result.folderMatchMode).toBe("across_roots_only");
    expect(result.scanFolders).toEqual(["C:/a"]);
  });

  it("addScanFolder appends onto the daemon's fresh list, never dropping existing folders", async () => {
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["C:/videos"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      idle_worker_count: null,
      cpu_cores: 8,
      learned_analysis_enabled: false,
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["C:/videos", "E:/"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      idle_worker_count: null,
      cpu_cores: 8,
      learned_analysis_enabled: false,
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });

    const result = await addScanFolder("E:/");

    expect(invokeSafe).toHaveBeenNthCalledWith(1, "get_settings");
    expect(invokeSafe).toHaveBeenNthCalledWith(2, "set_settings", {
      settings: expect.objectContaining({
        add_folders: ["E:/"],
      }),
    });
    expect(result.scanFolders).toEqual([
      "C:/videos",
      "E:/",
    ]);
  });

  it("addScanFolder normalises backslashes and is a no-op for an already-watched folder", async () => {
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["C:/a"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["C:/a", "E:/videos"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });
    await addScanFolder("E:\\videos");
    expect(invokeSafe).toHaveBeenNthCalledWith(2, "set_settings", {
      settings: { add_folders: ["E:/videos"] },
    });

    invokeSafe.mockReset();
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["C:/a"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });
    const result = await addScanFolder("C:/a");
    expect(invokeSafe).toHaveBeenCalledTimes(1);
    expect(invokeSafe).toHaveBeenCalledWith("get_settings");
    expect(result.scanFolders).toEqual(["C:/a"]);
  });

  it("addScanFolder preserves backslashes in Unix folder names", async () => {
    invokeSafe.mockResolvedValueOnce({
      scan_folders: [],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["/media/a\\b"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });

    const result = await addScanFolder("/media/a\\b");

    expect(invokeSafe).toHaveBeenNthCalledWith(2, "set_settings", {
      settings: { add_folders: ["/media/a\\b"] },
    });
    expect(result.scanFolders).toEqual(["/media/a\\b"]);
  });

  it("addScanFolder keeps a trailing space that is part of a Unix folder name", async () => {
    const wire = (scanFolders: string[]) => ({
      scan_folders: scanFolders,
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });
    invokeSafe.mockResolvedValueOnce(wire(["/media/videos"]));
    invokeSafe.mockResolvedValueOnce(wire(["/media/videos", "/media/videos "]));

    await addScanFolder("/media/videos ");

    expect(invokeSafe).toHaveBeenNthCalledWith(2, "set_settings", {
      settings: { add_folders: ["/media/videos "] },
    });
  });

  it("removeScanFolder drops only the target, keeping the rest", async () => {
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["C:/a", "D:/b"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });
    invokeSafe.mockResolvedValueOnce({
      scan_folders: ["D:/b"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "full",
      best_copy_mode: "archival",
      indexing_enabled: true,
      log_filter: defaultWireLogFilter,
    });
    const result = await removeScanFolder("C:/a");
    expect(invokeSafe).toHaveBeenNthCalledWith(1, "get_settings");
    expect(invokeSafe).toHaveBeenNthCalledWith(2, "set_settings", {
      settings: { remove_folders: ["C:/a"] },
    });
    expect(result.scanFolders).toEqual(["D:/b"]);
  });

  it("serializes consecutive updateSettings calls so latest logLevel and other fields are preserved", async () => {
    let serverState = {
      scan_folders: ["C:/a"],
      auto_index: true,
      exclude_rules: [],
      run_on_boot: false,
      cpu_throttle: "balanced",
      best_copy_mode: "archival",
      learned_analysis_enabled: false,
      log_level: null as string | null,
      log_filter: {
        default_level: "info",
        env_default_level: null,
        has_operator_directives: false,
      },
    };
    invokeSafe.mockImplementation(async (cmd: string, args?: { settings?: Record<string, unknown> }) => {
      if (cmd === "get_settings") {
        return { ...serverState };
      }
      if (cmd === "set_settings" && args?.settings) {
        serverState = {
          ...serverState,
          ...(args.settings as typeof serverState),
          log_filter: {
            ...serverState.log_filter,
            default_level: (args.settings.log_level as string | null) ?? "info",
          },
        };
        return { ...serverState };
      }
      throw new Error(`unexpected cmd ${cmd}`);
    });

    const first = updateSettings((s) => ({ ...s, learnedAnalysisEnabled: true }));
    const second = updateSettings((s) => ({ ...s, logLevel: "debug" }));
    const [r1, r2] = await Promise.all([first, second]);

    expect(r1.learnedAnalysisEnabled).toBe(true);
    expect(r2.learnedAnalysisEnabled).toBe(true);
    expect(r2.logLevel).toBe("debug");
    expect(r2.logFilter.defaultLevel).toBe("debug");
  });
});
