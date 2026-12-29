// @vitest-environment jsdom

import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/svelte";
import { tick } from "svelte";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { defaultSettings, type Settings } from "#lib/data/settings.ts";
import type {
  BackupListState,
  OperationArtifact,
  ProgressSnapshot,
  RelocationSuggestion,
} from "#lib/model/types.ts";
import { t } from "#lib/i18n/index.ts";

const mocks = vi.hoisted(() => ({
  invokeSafe: vi.fn(),
  rescanDirectory: vi.fn(),
  runCommand: vi.fn(async (..._args: unknown[]) => "ok"),
  listHwaccelDevices: vi.fn(async () => []),
  operationArtifacts: vi.fn(async (): Promise<OperationArtifact[]> => []),
  clearLearnedEmbeddings: vi.fn(async () => 0),
  previewOperationArtifactCleanup: vi.fn(),
  cleanupOperationArtifacts: vi.fn(),
  progress: vi.fn(async (): Promise<ProgressSnapshot> => ({ pending: 0, running: 0, done: 0, failed: 0, runState: "idle" })),
  engineStatus: vi.fn(async () => null),
  relocateFolder: vi.fn(),
  suggestRelocation: vi.fn(async (..._args: unknown[]): Promise<RelocationSuggestion> => ({
    suggested: false,
  })),
  listBackups: vi.fn(async (..._args: unknown[]): Promise<BackupListState> => ({
    backups: [],
    pendingRestore: null,
    lastRestore: null,
  })),
  previewRestore: vi.fn(),
  requestRestore: vi.fn(),
  cancelRestore: vi.fn(),
}));

vi.mock("#lib/ipc/rpc.ts", async () => {
  const actual = await vi.importActual<typeof import("#lib/ipc/rpc.ts")>("#lib/ipc/rpc.ts");
  return {
    ...actual,
    invokeSafe: (...args: unknown[]) => mocks.invokeSafe(...args),
    rescanDirectory: (...args: unknown[]) => mocks.rescanDirectory(...args),
    runCommand: (...args: unknown[]) => mocks.runCommand(...args),
  };
});

vi.mock("#lib/data/settings.ts", async () => {
  const actual = await vi.importActual<typeof import("#lib/data/settings.ts")>("#lib/data/settings.ts");
  return {
    ...actual,
    listHwaccelDevices: () => mocks.listHwaccelDevices(),
  };
});

vi.mock("#lib/app-data.ts", () => ({
  dataSource: {
    operationArtifacts: () => mocks.operationArtifacts(),
    clearLearnedEmbeddings: () => mocks.clearLearnedEmbeddings(),
    previewOperationArtifactCleanup: (...args: unknown[]) => mocks.previewOperationArtifactCleanup(...args),
    cleanupOperationArtifacts: (...args: unknown[]) => mocks.cleanupOperationArtifacts(...args),
    progress: () => mocks.progress(),
    engineStatus: () => mocks.engineStatus(),
    relocateFolder: (...args: unknown[]) => mocks.relocateFolder(...args),
    suggestRelocation: (...args: unknown[]) => mocks.suggestRelocation(...args),
    listBackups: (...args: unknown[]) => mocks.listBackups(...args),
    previewRestore: (...args: unknown[]) => mocks.previewRestore(...args),
    requestRestore: (...args: unknown[]) => mocks.requestRestore(...args),
    cancelRestore: (...args: unknown[]) => mocks.cancelRestore(...args),
  },
}));

import Page from "./+page.svelte";
import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
import { progressStore } from "#lib/stores/progressStore.svelte.ts";
import { REVIEW_BANNER_STORAGE_KEY, reviewBannerStore } from "#lib/stores/reviewBannerStore.ts";

interface MockWireSettings {
  scan_folders: string[];
  auto_index: boolean;
  exclude_rules: string[];
  run_on_boot: boolean;
  cpu_throttle: string;
  best_copy_mode: string;
  idle_worker_count: number | null;
  cpu_cores: number;
  indexing_enabled: boolean;
  hwaccel_decode: boolean;
  gpu_inference: boolean;
  hwaccel_device: string | null;
  decode_file_budget_minutes: number;
  folder_match_mode: "all" | "across_roots_only";
  learned_analysis_enabled: boolean;
  log_level: "error" | "warn" | "info" | "debug" | "trace" | null;
  log_filter: {
    default_level: "off" | "error" | "warn" | "info" | "debug" | "trace";
    env_default_level: "off" | "error" | "warn" | "info" | "debug" | "trace" | null;
    has_operator_directives: boolean;
  };
}

function makeWireSettings(overrides: Partial<MockWireSettings> = {}): MockWireSettings {
  const d: Settings = defaultSettings();
  return {
    scan_folders: d.scanFolders,
    auto_index: d.autoIndex,
    exclude_rules: d.excludeRules,
    run_on_boot: d.runOnBoot,
    cpu_throttle: d.cpuThrottle,
    best_copy_mode: d.bestCopyMode,
    idle_worker_count: d.workerCount,
    cpu_cores: d.cpuCores,
    indexing_enabled: d.indexingEnabled,
    hwaccel_decode: d.hwaccelDecode,
    gpu_inference: d.gpuInference,
    hwaccel_device: d.hwaccelDevice,
    decode_file_budget_minutes: d.decodeFileBudgetMinutes,
    folder_match_mode: d.folderMatchMode,
    learned_analysis_enabled: d.learnedAnalysisEnabled,
    log_level: null,
    log_filter: {
      default_level: "info",
      env_default_level: null,
      has_operator_directives: false,
    },
    ...overrides,
  };
}

describe("Options page log level persistence & filter status", () => {
  async function selectSectionTab(
    key:
      | "options.nav_library"
      | "options.nav_scan"
      | "options.nav_performance"
      | "options.nav_general"
      | "options.nav_security"
      | "options.nav_info",
  ) {
    const tab = screen.getByRole("tab", { name: t(key) });
    await fireEvent.click(tab);
    return tab;
  }

  beforeEach(() => {
    vi.clearAllMocks();
    settingsStore.reset();
    progressStore.clearSnapshot();
    reviewBannerStore.reset();
    sessionStorage.clear();
    if (window.location.hash) window.location.hash = "";
    (window as unknown as Record<string, unknown>).__DUPESIFT_WEB__ = true;
  });

  afterEach(() => {
    cleanup();
    sessionStorage.clear();
    if (window.location.hash) window.location.hash = "";
    delete (window as unknown as Record<string, unknown>).__DUPESIFT_WEB__;
  });

  it("confirms folder removal and never writes on cancel", async () => {
    const writes: unknown[] = [];
    mocks.invokeSafe.mockImplementation(async (cmd: string, args?: unknown) => {
      if (cmd === "get_settings") return makeWireSettings({ scan_folders: ["/synthetic/videos"] });
      if (cmd === "set_settings") writes.push(args);
      return makeWireSettings({ scan_folders: [] });
    });
    render(Page);
    const remove = await screen.findByText(t("options.remove_folder"));
    await fireEvent.click(remove);
    await screen.findByText(t("options.remove_folder_detail", { path: "/synthetic/videos" }));
    await fireEvent.click(screen.getByText(t("common.cancel")));
    expect(writes).toHaveLength(0);
    await fireEvent.click(remove);
    await fireEvent.click(screen.getAllByText(t("options.remove_folder")).at(-1)!);
    await waitFor(() => expect(writes).toHaveLength(1));
  });

  it("offers learned analysis toggle and blocks learned cleanup while active", async () => {
    const payloads: Array<Record<string, unknown>> = [];
    mocks.invokeSafe.mockImplementation(async (cmd: string, args?: { settings?: Record<string, unknown> }) => {
      if (cmd === "get_settings") return makeWireSettings({ learned_analysis_enabled: false });
      if (cmd === "set_settings" && args?.settings) {
        payloads.push(args.settings);
        return makeWireSettings({
          learned_analysis_enabled: Boolean(args.settings.learned_analysis_enabled),
        });
      }
      return [];
    });
    render(Page);
    await selectSectionTab("options.nav_scan");

    const toggle = await screen.findByTestId("learned-analysis-toggle");
    await fireEvent.click(toggle);
    await waitFor(() => expect(payloads.at(-1)?.learned_analysis_enabled).toBe(true));
    expect(screen.getByTestId("precise-progress")).toBeTruthy();

    await selectSectionTab("options.nav_info");
    expect(screen.getByTestId("learned-cleanup-btn")).toBeDisabled();
    expect(screen.getByTestId("learned-cleanup-blocked")).toBeTruthy();
  });

  it("shows precise unavailable phase and the redacted reason with warning styling", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return makeWireSettings({ learned_analysis_enabled: true });
      return [];
    });
    mocks.progress.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 10,
      failed: 0,
      precisePending: 3,
      precisePhase: "unavailable",
      preciseUnavailableReason: "unsupported: ONNX Runtime not found",
    });
    await progressStore.refresh(false);

    render(Page);
    await selectSectionTab("options.nav_scan");

    expect(await screen.findByTestId("precise-phase-unavailable")).toHaveTextContent(
      t("options.precise_phase_unavailable"),
    );
    expect(screen.getByTestId("precise-phase-unavailable")).toHaveClass(
      "precise-phase-badge--unavailable",
    );
    expect(screen.getByTestId("precise-unavailable-reason")).toHaveTextContent(
      "unsupported: ONNX Runtime not found",
    );
  });

  it("explains under the GPU inference toggle why the GPU is not used", async () => {
    let learned = false;
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") {
        return makeWireSettings({ gpu_inference: true, learned_analysis_enabled: learned });
      }
      return [];
    });
    mocks.progress.mockResolvedValueOnce({
      pending: 0,
      running: 0,
      done: 1,
      failed: 0,
      gpuInferenceFallbackReason: "GPU check crashed (exit 0xC0000005)",
    });
    await progressStore.refresh(false);

    const first = render(Page);
    await selectSectionTab("options.nav_performance");
    expect(await screen.findByTestId("gpu-inference-learned-off")).toHaveTextContent(
      t("options.perf_gpu_learned_off"),
    );
    expect(screen.queryByTestId("gpu-inference-fallback")).toBeNull();
    first.unmount();
    settingsStore.reset();
    window.location.hash = "";

    learned = true;
    render(Page);
    await selectSectionTab("options.nav_performance");
    expect(await screen.findByTestId("gpu-inference-fallback")).toHaveTextContent(
      t("options.perf_gpu_fallback", { reason: "GPU check crashed (exit 0xC0000005)" }),
    );
    expect(screen.queryByTestId("gpu-inference-learned-off")).toBeNull();
  });

  it("loads server log level on mount/remount ignoring stale sessionStorage and renders translated operator hints", async () => {
    sessionStorage.setItem("dupesift.logLevel", "error");
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") {
        return makeWireSettings({
          log_level: null,
          log_filter: {
            default_level: "warn",
            env_default_level: "warn",
            has_operator_directives: true,
          },
        });
      }
      return [];
    });

    const first = render(Page);
    await selectSectionTab("options.nav_info");
    await waitFor(() => {
      expect((screen.getByTestId("log-level") as HTMLSelectElement).value).toBe("warn");
    });
    const statusText = screen.getByTestId("log-filter-status").textContent ?? "";
    expect(statusText).toContain(t("options.diag_verb_warn"));
    expect(statusText).toContain("RUST_LOG");
    first.unmount();

    // Fresh session/remount with saved UI level "debug" overriding env default "warn".
    sessionStorage.clear();
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") {
        return makeWireSettings({
          log_level: "debug",
          log_filter: {
            default_level: "debug",
            env_default_level: "warn",
            has_operator_directives: true,
          },
        });
      }
      return [];
    });

    render(Page);
    await selectSectionTab("options.nav_info");
    await waitFor(() => {
      expect((screen.getByTestId("log-level") as HTMLSelectElement).value).toBe("debug");
    });
    const statusText2 = screen.getByTestId("log-filter-status").textContent ?? "";
    expect(statusText2).toContain(t("options.diag_verb_debug"));
    expect(statusText2).toContain(t("options.diag_verb_warn"));
  });

  it("shows warning notice when saved logLevel differs from applied defaultLevel", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") {
        return makeWireSettings({
          log_level: "debug",
          log_filter: {
            default_level: "info",
            env_default_level: null,
            has_operator_directives: false,
          },
        });
      }
      return [];
    });

    render(Page);
    await selectSectionTab("options.nav_info");
    const mismatch = await screen.findByTestId("log-level-mismatch");
    expect(mismatch.className).toContain("opt-warning");
    expect(mismatch.textContent).toContain(t("options.diag_verb_debug"));
    expect(mismatch.textContent).toContain(t("options.diag_verb_info"));
  });

  it("can reapply the displayed saved value without changing the select", async () => {
    let applied = false;
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings" || cmd === "set_settings") {
        if (cmd === "set_settings") applied = true;
        return makeWireSettings({ log_level: "debug", log_filter: { default_level: applied ? "debug" : "info", env_default_level: null, has_operator_directives: false } });
      }
      return [];
    });
    render(Page);
    await selectSectionTab("options.nav_info");
    await screen.findByTestId("log-level-mismatch");
    await fireEvent.click(screen.getByRole("button", { name: t("options.diag_level_reapply") }));
    await waitFor(() => expect(applied).toBe(true));
    await waitFor(() => expect(screen.queryByTestId("log-level-mismatch")).toBeNull());
  });

  it("shows the applied level when the unsaved environment default differs", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) => cmd === "get_settings" ? makeWireSettings({
      log_level: null, log_filter: { default_level: "info", env_default_level: "warn", has_operator_directives: false },
    }) : []);
    render(Page);
    await selectSectionTab("options.nav_info");
    const select = await screen.findByTestId("log-level");
    await waitFor(() => expect((select as HTMLSelectElement).value).toBe("info"));
    expect(await screen.findByTestId("log-level-mismatch")).toHaveTextContent(t("options.diag_verb_info"));
  });

  it("shows an environment off default without offering off as a saved choice", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) => cmd === "get_settings" ? makeWireSettings({
      log_level: null, log_filter: { default_level: "off", env_default_level: "off", has_operator_directives: false },
    }) : []);
    render(Page);
    await selectSectionTab("options.nav_info");
    const select = await screen.findByTestId("log-level") as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("off"));
    expect(select.selectedOptions[0].disabled).toBe(true);
    expect(screen.getByTestId("log-filter-status")).toHaveTextContent(t("options.diag_verb_off"));
  });

  it.each([false, true])("keeps focus and the latest saved choice across queued log writes (last fails: %s)", async (lastFails) => {
    let state = makeWireSettings({ log_level: "info" });
    const levels: unknown[] = [];
    let release!: () => void;
    let entered!: () => void;
    const started = new Promise<void>((resolve) => { entered = resolve; });
    mocks.invokeSafe.mockImplementation(async (cmd: string, args?: { settings?: Record<string, unknown> }) => {
      if (cmd === "get_settings") return state;
      if (cmd === "set_settings" && args?.settings) {
        levels.push(args.settings.log_level);
        if (levels.length === 1) { entered(); await new Promise<void>((resolve) => { release = resolve; }); }
        if (levels.length === 2 && lastFails) throw new Error("second save failed");
        state = { ...state, ...args.settings, log_filter: { ...state.log_filter, default_level: args.settings.log_level as MockWireSettings["log_filter"]["default_level"] } };
        return state;
      }
      return [];
    });
    render(Page);
    await selectSectionTab("options.nav_info");
    const select = await screen.findByTestId("log-level") as HTMLSelectElement;
    select.focus();
    void fireEvent.change(select, { target: { value: "debug" } });
    await started;
    await fireEvent.change(select, { target: { value: "warn" } });
    expect(document.activeElement).toBe(select);
    expect(select.disabled).toBe(false);
    release();
    await waitFor(() => expect(levels).toEqual(["debug", "warn"]));
    if (lastFails) await waitFor(() => expect(screen.getByTestId("diag-status")).toHaveTextContent("second save failed"));
    await waitFor(() => expect(select.value).toBe(lastFails ? "debug" : "warn"));
    expect(document.activeElement).toBe(select);
  });

  it("changing scan level while a log level update is in flight preserves log_level debug in final set_settings", async () => {
    let serverState = makeWireSettings({ log_level: null });
    const setPayloads: Array<Record<string, unknown>> = [];
    const gate: { release: (() => void) | null; started: (() => void) | null } = {
      release: null,
      started: null,
    };
    const firstSetEntered = new Promise<void>((resolve) => {
      gate.started = resolve;
    });

    mocks.invokeSafe.mockImplementation(
      async (cmd: string, args?: { settings?: Record<string, unknown> }) => {
        if (cmd === "get_settings") {
          return { ...serverState, log_filter: { ...serverState.log_filter } };
        }
        if (cmd === "set_settings" && args?.settings) {
          setPayloads.push({ ...args.settings });
          if (setPayloads.length === 1) {
            gate.started?.();
            await new Promise<void>((resolve) => {
              gate.release = resolve;
            });
          }
          const nextLog = ("log_level" in args.settings ? args.settings.log_level : serverState.log_level) as MockWireSettings["log_level"];
          serverState = {
            ...serverState,
            ...(args.settings as Partial<MockWireSettings>),
            log_level: nextLog,
            log_filter: {
              ...serverState.log_filter,
              default_level: nextLog ?? "info",
            },
          };
          return { ...serverState, log_filter: { ...serverState.log_filter } };
        }
        return [];
      },
    );

    render(Page);
    await selectSectionTab("options.nav_info");
    const select = (await screen.findByTestId("log-level")) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("info"));

    // Start log-level update (held in flight).
    select.focus();
    void fireEvent.change(select, { target: { value: "debug" } });
    await firstSetEntered;
    expect(select.disabled).toBe(false);
    expect(document.activeElement).toBe(select);
    expect(Array.from(select.options).map((option) => option.value)).toEqual(["error", "warn", "info", "debug", "trace"]);

    // Switch to Scan tab and toggle learned analysis while log-level write is still in flight.
    await selectSectionTab("options.nav_scan");
    await fireEvent.click(screen.getByTestId("learned-analysis-toggle"));

    // Release the delayed log-level write and wait for both serialized writes to finish.
    gate.release?.();
    await waitFor(() => expect(setPayloads).toHaveLength(2));

    expect(setPayloads[0].log_level).toBe("debug");
    expect(setPayloads[1].learned_analysis_enabled).toBe(true);
    expect(setPayloads[1]).not.toHaveProperty("log_level");

    await selectSectionTab("options.nav_info");
    await waitFor(() => expect(select.value).toBe("debug"));
  });

  it("reverts select and displays error notice when set_settings fails", async () => {
    const initial = makeWireSettings({
      log_level: "info",
      log_filter: {
        default_level: "info",
        env_default_level: null,
        has_operator_directives: false,
      },
    });
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return { ...initial, log_filter: { ...initial.log_filter } };
      if (cmd === "set_settings") throw new Error("reload handle missing");
      return [];
    });

    render(Page);
    await selectSectionTab("options.nav_info");
    const select = (await screen.findByTestId("log-level")) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("info"));

    await fireEvent.change(select, { target: { value: "trace" } });
    await waitFor(() => {
      expect(screen.getByTestId("diag-status").textContent).toContain("reload handle missing");
      expect(screen.getByTestId("diag-status")).toHaveAttribute("role", "alert");
    });
    expect(select.value).toBe("info");
  });

  it("preserves typed folder path input when adding a scan folder fails", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return makeWireSettings({ scan_folders: [] });
      if (cmd === "set_settings") throw new Error("permission denied");
      return [];
    });

    render(Page);
    const folderInput = (await screen.findByPlaceholderText(
      t("options.folder_placeholder"),
    )) as HTMLInputElement;
    await waitFor(() => expect(mocks.invokeSafe).toHaveBeenCalledWith("get_settings"));

    await fireEvent.input(folderInput, { target: { value: "/synthetic/unreadable" } });
    const addButtons = screen.getAllByRole("button", { name: t("options.add_btn") });
    await fireEvent.click(addButtons[0]);

    await waitFor(() => {
      expect(screen.getByTestId("save-status")).toHaveTextContent("permission denied");
    });
    expect(folderInput.value).toBe("/synthetic/unreadable");
  });

  it("blocks screen-lock password save and shows an error when WebCrypto is unavailable", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) =>
      cmd === "get_settings" ? makeWireSettings() : [],
    );

    const origCrypto = globalThis.crypto;
    Object.defineProperty(globalThis, "crypto", {
      value: { getRandomValues: origCrypto?.getRandomValues?.bind(origCrypto) },
      configurable: true,
    });
    try {
      render(Page);
      await selectSectionTab("options.nav_security");
      await waitFor(() => expect(screen.getByRole("button", { name: t("options.privacy_set_btn") })).toBeVisible());

      await fireEvent.input(screen.getByPlaceholderText(t("options.privacy_new_password")), {
        target: { value: "pass1234" },
      });
      await fireEvent.input(screen.getByPlaceholderText(t("options.privacy_confirm_password")), {
        target: { value: "pass1234" },
      });
      await fireEvent.click(screen.getByRole("button", { name: t("options.privacy_set_btn") }));

      await waitFor(() => {
        expect(screen.getByRole("alert")).toHaveTextContent(/HTTPS|localhost|WebCrypto|보안/i);
      });
      expect(screen.queryByTestId("save-status")).toBeNull();
    } finally {
      Object.defineProperty(globalThis, "crypto", {
        value: origCrypto,
        configurable: true,
      });
    }
  });

  it("renders package.json app version and maps #diagnostics/#licenses subcard anchors to the info nav tab", async () => {
    const pkg = (await import("../../../../package.json")).default as { version: string };
    window.location.hash = "#diagnostics";
    try {
      const { container } = render(Page);
      await waitFor(() => {
        expect(screen.getByText(new RegExp(`dupesift v${pkg.version.replaceAll(".", "\\.")}`))).toBeInTheDocument();
      });

      const diagCard = container.querySelector("#diagnostics");
      const licCard = container.querySelector("#licenses");
      expect(diagCard?.classList.contains("opt-subcard")).toBe(true);
      expect(licCard?.classList.contains("opt-subcard")).toBe(true);
      expect(diagCard?.textContent).toContain(t("options.diag_title"));
      expect(licCard?.textContent).toContain(t("options.licenses_title"));

      const infoTab = screen.getByRole("tab", { name: t("options.nav_info") });
      expect(infoTab).toHaveAttribute("aria-selected", "true");
      expect(container.querySelector("#panel-info")).not.toHaveAttribute("hidden");
      expect(container.querySelector("#panel-library")).toHaveAttribute("hidden", "until-found");
    } finally {
      window.location.hash = "";
    }
  });

  it("toggling learned analysis while addScanFolder is in flight preserves both scan_folders and learned_analysis_enabled", async () => {
    let serverState = makeWireSettings({ scan_folders: [], learned_analysis_enabled: false });
    const setPayloads: Array<Record<string, unknown>> = [];
    let releaseFirstSet!: () => void;
    let firstSetStarted!: () => void;
    const firstSetEntered = new Promise<void>((resolve) => {
      firstSetStarted = resolve;
    });

    mocks.invokeSafe.mockImplementation(
      async (cmd: string, args?: { settings?: Record<string, unknown> }) => {
        if (cmd === "get_settings") {
          return {
            ...serverState,
            scan_folders: [...serverState.scan_folders],
            log_filter: { ...serverState.log_filter },
          };
        }
        if (cmd === "set_settings" && args?.settings) {
          setPayloads.push({ ...args.settings });
          if (setPayloads.length === 1) {
            firstSetStarted();
            await new Promise<void>((resolve) => {
              releaseFirstSet = resolve;
            });
          }
          serverState = {
            ...serverState,
            ...(args.settings as Partial<MockWireSettings>),
            scan_folders: [...serverState.scan_folders, ...((args.settings.add_folders as string[] | undefined) ?? [])],
          };
          return {
            ...serverState,
            scan_folders: [...serverState.scan_folders],
            log_filter: { ...serverState.log_filter },
          };
        }
        return [];
      },
    );

    render(Page);
    const folderInput = (await screen.findByPlaceholderText(
      t("options.folder_placeholder"),
    )) as HTMLInputElement;
    await waitFor(() => expect(mocks.invokeSafe).toHaveBeenCalledWith("get_settings"));

    // Start folder addition (held in flight).
    await fireEvent.input(folderInput, { target: { value: "/synthetic/media" } });
    const addButtons = screen.getAllByRole("button", { name: t("options.add_btn") });
    void fireEvent.click(addButtons[0]);
    await firstSetEntered;

    // Switch to Scan tab and toggle learned analysis while folder write is still in flight.
    await selectSectionTab("options.nav_scan");
    await fireEvent.click(screen.getByTestId("learned-analysis-toggle"));

    // Release the folder write and wait for both serialized writes to complete.
    releaseFirstSet();
    await waitFor(() => expect(setPayloads).toHaveLength(2));

    expect(setPayloads[0].add_folders).toEqual(["/synthetic/media"]);
    expect(setPayloads[1].learned_analysis_enabled).toBe(true);
    expect(setPayloads[1]).toEqual({ learned_analysis_enabled: true });

    await selectSectionTab("options.nav_library");
    await waitFor(() => {
      expect(screen.getByText("/synthetic/media")).toBeInTheDocument();
      expect(screen.getByTestId("save-status")).toHaveTextContent(t("options.saved_default"));
    });
  });

  it("U-M-01: rolls back local control state when persist() fails", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return makeWireSettings({ hwaccel_decode: false });
      if (cmd === "set_settings") throw new Error("synthetic write rejected");
      return [];
    });
    render(Page);
    await selectSectionTab("options.nav_performance");
    const toggle = (await screen.findByTestId("hwaccel")) as HTMLInputElement;
    await waitFor(() => expect(toggle).toBeEnabled());
    expect(toggle.checked).toBe(false);

    await fireEvent.click(toggle);
    await waitFor(() => expect(screen.getByTestId("save-status")).toHaveTextContent(/synthetic write rejected/));
    // Must roll back checkbox to last server-confirmed value (false)
    expect(toggle.checked).toBe(false);
  });

  it("U-M-01: does not overwrite global settingsStore with defaults when reloadSettings() fails", async () => {
    const custom = { ...defaultSettings(), bestCopyMode: "min_size" as const };
    settingsStore.update(custom);
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") throw new Error("synthetic offline");
      return [];
    });

    render(Page);
    await waitFor(() => expect(screen.getByTestId("save-status")).toHaveTextContent(/synthetic offline/));
    expect(settingsStore.current.bestCopyMode).toBe("min_size");
  });

  it("U-M-01: workerCount slider previews on input and persists only once on change", async () => {
    let setCalls = 0;
    let currentWorkers: number | null = 4;
    mocks.invokeSafe.mockImplementation(async (cmd: string, args?: { settings?: Record<string, unknown> }) => {
      if (cmd === "get_settings") return makeWireSettings({ idle_worker_count: currentWorkers, cpu_cores: 16 });
      if (cmd === "set_settings" && args?.settings) {
        setCalls += 1;
        currentWorkers = args.settings.idle_worker_count as number | null;
        return makeWireSettings({ idle_worker_count: currentWorkers, cpu_cores: 16 });
      }
      return [];
    });

    render(Page);
    await selectSectionTab("options.nav_performance");
    const slider = (await screen.findByTestId("worker-count")) as HTMLInputElement;
    await waitFor(() => expect(slider.value).toBe("4"));

    // Drag across 4 intermediate ticks -> 0 set_settings RPCs
    await fireEvent.input(slider, { target: { value: "5" } });
    await fireEvent.input(slider, { target: { value: "6" } });
    await fireEvent.input(slider, { target: { value: "7" } });
    await fireEvent.input(slider, { target: { value: "8" } });
    expect(setCalls).toBe(0);

    // Release slider -> fires change once -> exactly 1 set_settings RPC
    await fireEvent.change(slider, { target: { value: "8" } });
    await waitFor(() => expect(setCalls).toBe(1));
    expect(currentWorkers).toBe(8);
  });

  it("U-L-05: stops sequential runRescan loop when options page unmounts", async () => {
    let resolveFirst!: (v: string) => void;
    const rescanCalls: string[] = [];
    mocks.invokeSafe.mockImplementation((cmd: string) => {
      if (cmd === "get_settings") {
        return Promise.resolve(makeWireSettings({ scan_folders: ["/synthetic/dir1", "/synthetic/dir2"] }));
      }
      return Promise.resolve([]);
    });
    mocks.rescanDirectory.mockImplementation((path: string) => {
      rescanCalls.push(path);
      if (rescanCalls.length === 1) {
        return new Promise<string>((resolve) => { resolveFirst = resolve; });
      }
      return Promise.resolve("ok");
    });

    const { unmount } = render(Page);
    await screen.findByText("/synthetic/dir1");
    const rescanAllBtn = screen.getByRole("button", { name: t("options.rescan_all_btn") });
    await fireEvent.click(rescanAllBtn);

    await waitFor(() => expect(rescanCalls).toEqual(["/synthetic/dir1"]));

    unmount();
    resolveFirst("ok");
    await new Promise((r) => setTimeout(r, 10));

    expect(rescanCalls).toEqual(["/synthetic/dir1"]);
  });

  it("rolls back only the failed field without reverting other in-flight saves and applies later successful saves", async () => {
    let serverState = makeWireSettings({
      hwaccel_decode: false,
      gpu_inference: false,
      auto_index: true,
    });
    let resolveSecondSet!: (v: MockWireSettings) => void;
    let setCallCount = 0;

    mocks.invokeSafe.mockImplementation((cmd: string, args?: { settings?: Record<string, unknown> }) => {
      if (cmd === "get_settings") return Promise.resolve({ ...serverState });
      if (cmd === "set_settings" && args?.settings) {
        setCallCount += 1;
        if (setCallCount === 1) {
          // First save (hwaccel_decode) fails
          return Promise.reject(new Error("hwaccel rejected"));
        }
        // Second save (gpu_inference) stays in flight until manually resolved
        return new Promise<MockWireSettings>((resolve) => {
          resolveSecondSet = (next) => {
            serverState = next;
            resolve(next);
          };
        });
      }
      return Promise.resolve([]);
    });

    render(Page);
    await selectSectionTab("options.nav_performance");
    const hwaccel = (await screen.findByTestId("hwaccel")) as HTMLInputElement;
    const gpu = screen.getByTestId("gpu-inference") as HTMLInputElement;
    await waitFor(() => expect(hwaccel).toBeEnabled());

    // Toggle hwaccel (req 1: will fail) and immediately toggle gpu-inference (req 2: stays in flight)
    await fireEvent.click(hwaccel);
    await fireEvent.click(gpu);
    expect(gpu.checked).toBe(true);

    // Wait for req 1 to fail -> hwaccel must roll back immediately while gpu stays checked (in flight)
    await waitFor(() => expect(screen.getByTestId("save-status")).toHaveTextContent(/hwaccel rejected/));
    expect(hwaccel.checked).toBe(false);
    expect(gpu.checked).toBe(true);

    // Now req 2 succeeds -> gpu stays checked and confirmed on the page
    await waitFor(() => expect(resolveSecondSet).toBeDefined());
    resolveSecondSet({ ...serverState, gpu_inference: true });
    await waitFor(() => expect(settingsStore.current.gpuInference).toBe(true));
    expect(hwaccel.checked).toBe(false);
    expect(gpu.checked).toBe(true);
  });

  it("C5-4: keeps rescan and reset guards disabled while another save is still pending after an earlier save fails", async () => {
    let serverState = makeWireSettings({
      scan_folders: ["/synthetic/media"],
      hwaccel_decode: false,
      gpu_inference: false,
    });
    let resolveSecondSet!: (v: MockWireSettings) => void;
    let setCallCount = 0;

    mocks.invokeSafe.mockImplementation((cmd: string, args?: { settings?: Record<string, unknown> }) => {
      if (cmd === "get_settings") return Promise.resolve({ ...serverState });
      if (cmd === "set_settings" && args?.settings) {
        setCallCount += 1;
        if (setCallCount === 1) return Promise.reject(new Error("first save failed"));
        return new Promise<MockWireSettings>((resolve) => {
          resolveSecondSet = (next) => {
            serverState = next;
            resolve(next);
          };
        });
      }
      return Promise.resolve([]);
    });

    render(Page);
    await selectSectionTab("options.nav_performance");
    const hwaccel = (await screen.findByTestId("hwaccel")) as HTMLInputElement;
    const gpu = screen.getByTestId("gpu-inference") as HTMLInputElement;
    await waitFor(() => expect(hwaccel).toBeEnabled());

    await fireEvent.click(hwaccel);
    await fireEvent.click(gpu);

    await waitFor(() => expect(screen.getByTestId("save-status")).toHaveTextContent(/first save failed/));

    // Switch back to Library tab: second save is still in flight (pendingSaveCount === 1),
    // so rescan and reset must remain disabled.
    await selectSectionTab("options.nav_library");
    const rescanAllBtn = await screen.findByRole("button", { name: t("options.rescan_all_btn") });
    const resetBtn = screen.getByRole("button", { name: t("options.reset_library") });
    expect(rescanAllBtn).toBeDisabled();
    expect(resetBtn).toBeDisabled();

    await waitFor(() => expect(resolveSecondSet).toBeDefined());
    resolveSecondSet({ ...serverState, gpu_inference: true });
    await waitFor(() => expect(rescanAllBtn).toBeEnabled());
    expect(resetBtn).toBeEnabled();
  });

  it("A-5: preserves saved logLevel across a failed reloadSettings after log level update", async () => {
    let getCount = 0;
    const initial = makeWireSettings({
      log_level: "info",
      log_filter: { default_level: "info", env_default_level: null, has_operator_directives: false },
    });
    mocks.invokeSafe.mockImplementation(async (cmd: string, args?: { settings?: Record<string, unknown> }) => {
      if (cmd === "get_settings") {
        getCount += 1;
        if (getCount === 1) return { ...initial, log_filter: { ...initial.log_filter } };
        if (getCount === 2) return { ...initial, log_filter: { ...initial.log_filter } };
        throw new Error("reload after reset failed");
      }
      if (cmd === "set_settings" && args?.settings) {
        return makeWireSettings({
          log_level: "debug",
          log_filter: { default_level: "debug", env_default_level: null, has_operator_directives: false },
        });
      }
      return [];
    });

    render(Page);
    await selectSectionTab("options.nav_info");
    const select = (await screen.findByTestId("log-level")) as HTMLSelectElement;
    await waitFor(() => expect(select.value).toBe("info"));

    // Save log level -> "debug"
    await fireEvent.change(select, { target: { value: "debug" } });
    await waitFor(() => expect(settingsStore.current.logLevel).toBe("debug"));
    expect(select.value).toBe("debug");

    // Trigger reset library -> runCommand("reset") succeeds, then reloadSettings() fails
    await selectSectionTab("options.nav_library");
    await fireEvent.click(screen.getByRole("button", { name: t("options.reset_library") }));
    const dialog = await screen.findByRole("dialog");
    const ack = dialog.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    await fireEvent.click(ack);
    const confirmBtn = Array.from(dialog.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === t("options.reset_library"),
    )!;
    await fireEvent.click(confirmBtn);

    await waitFor(() => expect(screen.getByTestId("save-status")).toHaveTextContent(/reload after reset failed/));
    // Must keep the saved "debug" level rather than rolling back to stale "info"
    await selectSectionTab("options.nav_info");
    expect(select.value).toBe("debug");
  });

  it("A-7: reloadSettings ignores late response after unmount", async () => {
    let resolveSettings!: (v: MockWireSettings) => void;
    mocks.invokeSafe.mockImplementation((cmd: string) => {
      if (cmd === "get_settings") {
        return new Promise<MockWireSettings>((resolve) => { resolveSettings = resolve; });
      }
      return Promise.resolve([]);
    });

    const { unmount } = render(Page);
    await waitFor(() => expect(resolveSettings).toBeDefined());
    unmount();

    resolveSettings(makeWireSettings({ best_copy_mode: "min_size" }));
    for (let i = 0; i < 4; i += 1) await Promise.resolve();
    await tick();
    expect(settingsStore.current.bestCopyMode).toBe(defaultSettings().bestCopyMode);
  });

  it("A-7: OptionsInfoSection loadArtifacts ignores an older overlapping response", async () => {
    const a1: OperationArtifact = {
      artifactId: "art-1",
      operationId: null,
      kind: "backup",
      sizeBytes: 1024,
      cleanupAllowed: true,
      blockedReason: null,
    };
    const a2: OperationArtifact = {
      artifactId: "art-2",
      operationId: null,
      kind: "original_archive",
      sizeBytes: 2048,
      cleanupAllowed: true,
      blockedReason: null,
    };
    let resolveSecondLoad!: (v: OperationArtifact[]) => void;
    let artifactCalls = 0;
    mocks.invokeSafe.mockImplementation(async (cmd: string) =>
      cmd === "get_settings" ? makeWireSettings() : [],
    );
    mocks.operationArtifacts.mockImplementation(() => {
      artifactCalls += 1;
      if (artifactCalls === 1) return Promise.resolve([a1, a2]);
      if (artifactCalls === 2) {
        return new Promise<OperationArtifact[]>((resolve) => { resolveSecondLoad = resolve; });
      }
      return Promise.resolve([]);
    });
    mocks.previewOperationArtifactCleanup.mockImplementation(async (ids: string[]) => ({
      previewToken: `tok-${ids.join(",")}`,
      expiresAtUnixMs: Date.now() + 60_000,
      totalBytes: 1024,
      artifacts: [a1],
    }));
    mocks.cleanupOperationArtifacts.mockResolvedValue({
      attemptId: "att-1",
      status: "completed",
      entries: [],
    });

    render(Page);
    await selectSectionTab("options.nav_info");
    await waitFor(() => expect(screen.getByTestId("artifact-list")).toBeInTheDocument());

    // First cleanup triggers loadArtifacts #2 (held in flight); artifactBusy is already false so a second cleanup can run.
    const checkboxes = screen.getByTestId("artifact-list").querySelectorAll<HTMLInputElement>('input[type="checkbox"]');
    await fireEvent.click(checkboxes[0]);
    await fireEvent.click(screen.getByTestId("artifact-preview"));
    await fireEvent.click(await screen.findByTestId("artifact-confirm"));
    await waitFor(() => expect(resolveSecondLoad).toBeDefined());

    // Second cleanup triggers loadArtifacts #3 which resolves immediately with [].
    await fireEvent.click(checkboxes[1]);
    await fireEvent.click(screen.getByTestId("artifact-preview"));
    await fireEvent.click(await screen.findByTestId("artifact-confirm"));
    await waitFor(() => expect(screen.getByTestId("artifacts-empty")).toBeInTheDocument());

    // Stale loadArtifacts #2 now resolves with [a2] -> must be ignored so artifacts-empty stays rendered.
    resolveSecondLoad([a2]);
    for (let i = 0; i < 4; i += 1) await Promise.resolve();
    await tick();
    expect(screen.getByTestId("artifacts-empty")).toBeInTheDocument();
  });

  it("renders only the active section, updates URL hash, and preserves unsaved inputs across section switches", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) =>
      cmd === "get_settings" ? makeWireSettings() : [],
    );

    const { container } = render(Page);
    const tabs = screen.getAllByRole("tab");
    expect(tabs).toHaveLength(6);
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
    expect(tabs[0]).toHaveAttribute("tabindex", "0");
    for (const tab of tabs.slice(1)) {
      expect(tab).toHaveAttribute("aria-selected", "false");
      expect(tab).toHaveAttribute("tabindex", "-1");
    }

    expect(container.querySelector("#panel-library")).not.toHaveAttribute("hidden");
    expect(container.querySelector("#panel-scan")).toHaveAttribute("hidden", "until-found");
    expect(container.querySelector("#panel-security")).toHaveAttribute("hidden", "until-found");

    // Type an unsaved folder path in Library, switch to Security, type a password, and switch back.
    const folderInput = screen.getByPlaceholderText(t("options.folder_placeholder")) as HTMLInputElement;
    await fireEvent.input(folderInput, { target: { value: "/synthetic/unsaved-draft" } });

    await selectSectionTab("options.nav_security");
    expect(window.location.hash).toBe("#security");
    expect(container.querySelector("#panel-security")).not.toHaveAttribute("hidden");
    expect(container.querySelector("#panel-library")).toHaveAttribute("hidden", "until-found");

    const pwInput = screen.getByPlaceholderText(t("options.privacy_new_password")) as HTMLInputElement;
    await fireEvent.input(pwInput, { target: { value: "draft-secret" } });

    await selectSectionTab("options.nav_library");
    expect(window.location.hash).toBe("#library");
    expect(folderInput.value).toBe("/synthetic/unsaved-draft");

    await selectSectionTab("options.nav_security");
    expect(pwInput.value).toBe("draft-secret");
  });

  it("supports arrow/Home/End focus navigation on the tablist and activates on click", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) =>
      cmd === "get_settings" ? makeWireSettings() : [],
    );

    render(Page);
    const tabs = screen.getAllByRole("tab");
    tabs[0].focus();
    expect(document.activeElement).toBe(tabs[0]);

    // ArrowDown moves focus without changing selection or hash (manual activation).
    await fireEvent.keyDown(tabs[0], { key: "ArrowDown" });
    expect(document.activeElement).toBe(tabs[1]);
    expect(tabs[0]).toHaveAttribute("aria-selected", "true");
    expect(tabs[1]).toHaveAttribute("aria-selected", "false");

    await fireEvent.keyDown(tabs[1], { key: "End" });
    expect(document.activeElement).toBe(tabs[5]);

    await fireEvent.keyDown(tabs[5], { key: "ArrowRight" });
    expect(document.activeElement).toBe(tabs[0]);

    await fireEvent.keyDown(tabs[0], { key: "ArrowUp" });
    expect(document.activeElement).toBe(tabs[5]);

    await fireEvent.keyDown(tabs[5], { key: "Home" });
    expect(document.activeElement).toBe(tabs[0]);

    await fireEvent.keyDown(tabs[0], { key: "ArrowRight" });
    expect(document.activeElement).toBe(tabs[1]);
    await fireEvent.click(tabs[1]);
    expect(tabs[1]).toHaveAttribute("aria-selected", "true");
    expect(window.location.hash).toBe("#scan");
  });

  it("resolves deep-link aliases, resets to library when hash clears, and opens hidden panels on beforematch", async () => {
    mocks.invokeSafe.mockImplementation(async (cmd: string) =>
      cmd === "get_settings" ? makeWireSettings() : [],
    );

    const { container } = render(Page);

    // Deep-link alias #auth -> security
    window.location.hash = "#auth";
    window.dispatchEvent(new Event("hashchange"));
    await waitFor(() => {
      expect(screen.getByRole("tab", { name: t("options.nav_security") })).toHaveAttribute("aria-selected", "true");
    });
    expect(container.querySelector("#panel-security")).not.toHaveAttribute("hidden");

    // Deep-link alias #best-copy -> scan
    window.location.hash = "#best-copy";
    window.dispatchEvent(new Event("hashchange"));
    await waitFor(() => {
      expect(screen.getByRole("tab", { name: t("options.nav_scan") })).toHaveAttribute("aria-selected", "true");
    });
    expect(container.querySelector("#panel-scan")).not.toHaveAttribute("hidden");

    // Clearing hash resets back to default library section
    window.location.hash = "";
    window.dispatchEvent(new Event("hashchange"));
    await waitFor(() => {
      expect(screen.getByRole("tab", { name: t("options.nav_library") })).toHaveAttribute("aria-selected", "true");
    });

    // Find-in-page beforematch on a hidden panel switches to that panel
    const infoPanel = container.querySelector("#panel-info")!;
    infoPanel.dispatchEvent(new Event("beforematch", { bubbles: true }));
    await waitFor(() => {
      expect(screen.getByRole("tab", { name: t("options.nav_info") })).toHaveAttribute("aria-selected", "true");
    });
    expect(infoPanel).not.toHaveAttribute("hidden");
  });

  it("auto-dismisses saved status indicator after timeout while keeping error status persistent, and styles caution triggers", async () => {
    vi.useFakeTimers();
    try {
      const wire = makeWireSettings({ scan_folders: ["/synthetic/movies"] });
      mocks.invokeSafe.mockImplementation(async (cmd: string) => {
        if (cmd === "get_settings" || cmd === "set_settings") return wire;
        return [];
      });

      const { container } = render(Page);
      await vi.advanceTimersByTimeAsync(50);

      // Folder remove button and general server shutdown button carry caution styling.
      const removeBtn = screen.getByRole("button", { name: t("options.remove_folder") });
      expect(removeBtn).toHaveClass("opt-btn-caution");
      const shutdownBtn = screen.getByTestId("options-shutdown-server");
      expect(shutdownBtn).toHaveClass("btn--caution");

      // Trigger a settings save -> save-status appears, then auto-dismisses after 3.5s.
      const autoToggle = container.querySelector<HTMLInputElement>("#panel-general input[type='checkbox']")!;
      await fireEvent.click(autoToggle);
      await vi.advanceTimersByTimeAsync(50);
      expect(screen.getByTestId("save-status")).toHaveTextContent(t("options.saved_default"));

      await vi.advanceTimersByTimeAsync(3600);
      expect(screen.queryByTestId("save-status")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("AG-9: resets reviewBannerStore after library reset succeeds", async () => {
    reviewBannerStore.save({
      detail: "deleted 2 files",
      visible: true,
      ok: true,
      deleteBatchIds: [42],
      reviewUndo: null,
    });
    const wire = makeWireSettings();
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return wire;
      return [];
    });

    render(Page);
    await fireEvent.click(await screen.findByRole("button", { name: t("options.reset_library") }));
    const dialog = await screen.findByRole("dialog");
    const ack = dialog.querySelector<HTMLInputElement>('input[type="checkbox"]')!;
    await fireEvent.click(ack);
    const confirmBtn = Array.from(dialog.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === t("options.reset_library"),
    )!;
    await fireEvent.click(confirmBtn);

    await waitFor(() => expect(mocks.runCommand).toHaveBeenCalledWith("reset"));
    await waitFor(() => expect(reviewBannerStore.get().visible).toBe(false));
    expect(reviewBannerStore.get().deleteBatchIds).toEqual([]);
    expect(window.sessionStorage.getItem(REVIEW_BANNER_STORAGE_KEY)).toBeNull();
  });

  it("relocates a registered folder via preview and apply, then refreshes the folder list", async () => {
    let folders = ["/synthetic/offline-drive/videos", "/synthetic/keep/videos"];
    mocks.invokeSafe.mockImplementation(async (cmd: string) => {
      if (cmd === "get_settings") return makeWireSettings({ scan_folders: folders });
      return [];
    });
    mocks.relocateFolder
      .mockResolvedValueOnce({ accepted: true, applied: false, files: 15, staging: 0 })
      .mockImplementationOnce(async (_old: string, next: string) => {
        folders = [next, "/synthetic/keep/videos"];
        return { accepted: true, applied: true, files: 15, staging: 0 };
      });

    render(Page);
    const relocateBtns = await screen.findAllByTestId("relocate-folder-btn");
    expect(relocateBtns).toHaveLength(2);

    await fireEvent.click(relocateBtns[0]);
    expect(await screen.findByTestId("relocate-old-path")).toHaveTextContent(
      "/synthetic/offline-drive/videos",
    );

    await fireEvent.input(screen.getByTestId("relocate-new-path-input"), {
      target: { value: "/synthetic/new-drive/videos" },
    });
    await fireEvent.click(screen.getByTestId("relocate-check-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("relocate-preview")).toHaveTextContent(
        "파일 15개의 판단·그룹을 새 위치로 옮깁니다",
      );
    });

    await fireEvent.click(screen.getByTestId("relocate-apply-btn"));

    await waitFor(() => {
      expect(screen.getByText("/synthetic/new-drive/videos")).toBeInTheDocument();
    });
    expect(screen.queryByText("/synthetic/offline-drive/videos")).toBeNull();
    expect(screen.getByTestId("save-status")).toHaveTextContent(
      t("options.relocate_saved_pill", { count: "15" }),
    );
  });

  it("checks suggestRelocation before adding a folder: yes opens prefilled RelocateFolderDialog, no/error/no-suggestion runs plain add", async () => {
    let folders = ["/synthetic/offline/videos"];
    const writes: unknown[] = [];
    mocks.invokeSafe.mockImplementation(async (cmd: string, args?: { settings?: { add_folders?: string[] } }) => {
      if (cmd === "get_settings") return makeWireSettings({ scan_folders: folders });
      if (cmd === "set_settings") {
        writes.push(args);
        const added = args?.settings?.add_folders ?? [];
        folders = [...folders, ...added];
        return makeWireSettings({ scan_folders: folders });
      }
      return [];
    });

    render(Page);
    const input = await screen.findByPlaceholderText(t("options.folder_placeholder"));
    const addBtn = screen.getAllByRole("button", { name: t("options.add_btn") })[0];

    // 1. RELOCATE_SUGGESTED -> Yes opens RelocateFolderDialog prefilled with old & new
    mocks.suggestRelocation.mockResolvedValueOnce({
      suggested: true,
      oldPath: "/synthetic/offline/videos",
      matched: 8,
      sampled: 10,
    });
    await fireEvent.input(input, { target: { value: "/synthetic/moved/videos" } });
    await fireEvent.click(addBtn);

    const suggestDialog = await screen.findByTestId("relocate-suggestion-dialog");
    expect(suggestDialog).toHaveTextContent("/synthetic/offline/videos");
    expect(suggestDialog).toHaveTextContent("/synthetic/moved/videos");
    expect(writes).toHaveLength(0);

    await fireEvent.click(screen.getByTestId("relocate-suggest-yes"));
    expect(await screen.findByTestId("relocate-old-path")).toHaveTextContent(
      "/synthetic/offline/videos",
    );
    expect(screen.getByTestId("relocate-new-path-input")).toHaveValue("/synthetic/moved/videos");
    expect(writes).toHaveLength(0);

    // Close RelocateFolderDialog via its Cancel button -> reopens RelocateSuggestionDialog with same details
    const relocateCancelBtn = Array.from(
      screen.getByTestId("relocate-folder-dialog").querySelectorAll("button"),
    ).find((b) => b.textContent?.trim() === t("common.cancel"))!;
    await fireEvent.click(relocateCancelBtn);
    const reopenedSuggest = await screen.findByTestId("relocate-suggestion-dialog");
    expect(reopenedSuggest).toHaveAttribute("open");
    expect(reopenedSuggest).toHaveTextContent("/synthetic/offline/videos");
    expect(reopenedSuggest).toHaveTextContent("/synthetic/moved/videos");
    expect(screen.getByTestId("relocate-suggest-evidence")).toHaveTextContent("8");
    expect(screen.getByTestId("relocate-suggest-evidence")).toHaveTextContent("10");

    // Dismiss the reopened suggestion via Cancel -> neither relocated nor added
    const suggestCancelBtn = Array.from(reopenedSuggest.querySelectorAll("button")).find(
      (b) => b.textContent?.trim() === t("common.cancel"),
    )!;
    await fireEvent.click(suggestCancelBtn);
    await waitFor(() => expect(reopenedSuggest).not.toHaveAttribute("open"));
    expect(writes).toHaveLength(0);

    // 2. RELOCATE_SUGGESTED -> No continues plain add unchanged
    mocks.suggestRelocation.mockResolvedValueOnce({
      suggested: true,
      oldPath: "/synthetic/offline/videos",
      matched: 8,
      sampled: 10,
    });
    await fireEvent.input(input, { target: { value: "/synthetic/copy/videos" } });
    await fireEvent.click(addBtn);
    await screen.findByTestId("relocate-suggestion-dialog");
    await fireEvent.click(screen.getByTestId("relocate-suggest-no"));
    await waitFor(() => expect(writes).toHaveLength(1));
    await waitFor(() => expect((input as HTMLInputElement).value).toBe(""));
    expect(screen.getByText("/synthetic/copy/videos")).toBeInTheDocument();

    // 3. Error from suggestRelocation -> falls back to plain add unchanged
    mocks.suggestRelocation.mockRejectedValueOnce(new Error("rpc offline"));
    await fireEvent.input(input, { target: { value: "/synthetic/plain/videos" } });
    await fireEvent.click(addBtn);
    await waitFor(() => expect(writes).toHaveLength(2));
    expect(await screen.findByText("/synthetic/plain/videos")).toBeInTheDocument();
    await waitFor(() => expect((input as HTMLInputElement).value).toBe(""));

    // 4. RELOCATE_NO_SUGGESTION -> plain add unchanged
    mocks.suggestRelocation.mockResolvedValueOnce({ suggested: false });
    await fireEvent.input(input, { target: { value: "/synthetic/no-suggest/videos" } });
    await fireEvent.click(addBtn);
    await waitFor(() => expect(writes).toHaveLength(3));
    expect(await screen.findByText("/synthetic/no-suggest/videos")).toBeInTheDocument();
  });

  it("reopens RelocateSuggestionDialog when RelocateFolderDialog closes without applying, allows plain add, and does not reopen after apply or direct relocate", async () => {
    let folders = ["/synthetic/offline/videos"];
    const writes: unknown[] = [];
    mocks.invokeSafe.mockImplementation(async (cmd: string, args?: { settings?: { add_folders?: string[] } }) => {
      if (cmd === "get_settings") return makeWireSettings({ scan_folders: folders });
      if (cmd === "set_settings") {
        writes.push(args);
        const added = args?.settings?.add_folders ?? [];
        folders = [...folders, ...added];
        return makeWireSettings({ scan_folders: folders });
      }
      return [];
    });
    mocks.suggestRelocation.mockResolvedValueOnce({
      suggested: true,
      oldPath: "/synthetic/offline/videos",
      matched: 7,
      sampled: 9,
    });

    render(Page);
    const input = (await screen.findByPlaceholderText(t("options.folder_placeholder"))) as HTMLInputElement;
    const addBtn = screen.getAllByRole("button", { name: t("options.add_btn") })[0];

    await fireEvent.input(input, { target: { value: "/synthetic/moved/videos" } });
    await fireEvent.click(addBtn);
    await screen.findByTestId("relocate-suggestion-dialog");
    await fireEvent.click(screen.getByTestId("relocate-suggest-yes"));

    const relocateDialog = (await screen.findByTestId("relocate-folder-dialog")) as HTMLDialogElement;
    expect(relocateDialog).toHaveAttribute("open");

    // Closing RelocateFolderDialog via Escape/native close reopens the suggestion with the same details
    relocateDialog.close();
    await waitFor(() => {
      expect(screen.getByTestId("relocate-suggestion-dialog")).toHaveAttribute("open");
    });
    expect(screen.getByTestId("relocate-suggest-question")).toHaveTextContent("/synthetic/offline/videos");
    expect(screen.getByTestId("relocate-suggest-question")).toHaveTextContent("/synthetic/moved/videos");
    expect(screen.getByTestId("relocate-suggest-evidence")).toHaveTextContent("7");
    expect(screen.getByTestId("relocate-suggest-evidence")).toHaveTextContent("9");

    // User can now choose No (plain add) from the reopened suggestion
    await fireEvent.click(screen.getByTestId("relocate-suggest-no"));
    await waitFor(() => expect(writes).toHaveLength(1));
    await waitFor(() => expect(input.value).toBe(""));
    expect(await screen.findByText("/synthetic/moved/videos")).toBeInTheDocument();

    // Direct relocate cancel must NOT open RelocateSuggestionDialog
    const relocateBtns = await screen.findAllByTestId("relocate-folder-btn");
    await fireEvent.click(relocateBtns[0]);
    const directDialog = (await screen.findByTestId("relocate-folder-dialog")) as HTMLDialogElement;
    expect(directDialog).toHaveAttribute("open");
    directDialog.close();
    await waitFor(() => expect(directDialog).not.toHaveAttribute("open"));
    expect(screen.getByTestId("relocate-suggestion-dialog")).not.toHaveAttribute("open");

    // Applying relocation from a suggestion must NOT reopen RelocateSuggestionDialog
    mocks.suggestRelocation.mockResolvedValueOnce({
      suggested: true,
      oldPath: "/synthetic/offline/videos",
      matched: 6,
      sampled: 8,
    });
    mocks.relocateFolder
      .mockResolvedValueOnce({ accepted: true, applied: false, files: 12, staging: 0 })
      .mockImplementationOnce(async (_old: string, next: string) => {
        folders = folders.map((f) => (f === "/synthetic/offline/videos" ? next : f));
        return { accepted: true, applied: true, files: 12, staging: 0 };
      });
    await fireEvent.input(input, { target: { value: "/synthetic/relocated/videos" } });
    await fireEvent.click(addBtn);
    await waitFor(() => {
      expect(screen.getByTestId("relocate-suggestion-dialog")).toHaveAttribute("open");
    });
    await fireEvent.click(screen.getByTestId("relocate-suggest-yes"));
    await waitFor(() => {
      expect(screen.getByTestId("relocate-folder-dialog")).toHaveAttribute("open");
    });
    await fireEvent.click(screen.getByTestId("relocate-check-btn"));
    await screen.findByTestId("relocate-preview");
    await fireEvent.click(screen.getByTestId("relocate-apply-btn"));

    await waitFor(() => expect(screen.getByText("/synthetic/relocated/videos")).toBeInTheDocument());
    expect(screen.getByTestId("relocate-folder-dialog")).not.toHaveAttribute("open");
    expect(screen.getByTestId("relocate-suggestion-dialog")).not.toHaveAttribute("open");
  });
});
