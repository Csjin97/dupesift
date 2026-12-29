import "./server2.js";
import { N as invokeSafe } from "./progress.js";
import { $ as validateHwaccelDevices, _t as validateWireSettings, f as safeStorageGet, m as safeStorageSet } from "./i18n.js";
// src/lib/data/settings.ts
var CPU_THROTTLE_OPTIONS = [
	{
		value: "full",
		labelKey: "settings.throttle_full_label",
		hintKey: "settings.throttle_full_hint"
	},
	{
		value: "balanced",
		labelKey: "settings.throttle_balanced_label",
		hintKey: "settings.throttle_balanced_hint"
	},
	{
		value: "eco",
		labelKey: "settings.throttle_eco_label",
		hintKey: "settings.throttle_eco_hint"
	}
];
function isCpuThrottle(v) {
	return v === "full" || v === "balanced" || v === "eco";
}
var BEST_COPY_MODE_OPTIONS = [
	{
		value: "archival",
		labelKey: "settings.best_copy_archival_label",
		hintKey: "settings.best_copy_archival_hint"
	},
	{
		value: "space_saving",
		labelKey: "settings.best_copy_space_saving_label",
		hintKey: "settings.best_copy_space_saving_hint"
	},
	{
		value: "max_quality",
		labelKey: "settings.best_copy_max_quality_label",
		hintKey: "settings.best_copy_max_quality_hint"
	},
	{
		value: "min_size",
		labelKey: "settings.best_copy_min_size_label",
		hintKey: "settings.best_copy_min_size_hint"
	},
	{
		value: "compatible",
		labelKey: "settings.best_copy_compatible_label",
		hintKey: "settings.best_copy_compatible_hint"
	},
	{
		value: "max_resolution",
		labelKey: "settings.best_copy_max_resolution_label",
		hintKey: "settings.best_copy_max_resolution_hint"
	}
];
function isBestCopyMode(v) {
	return v === "archival" || v === "space_saving" || v === "max_quality" || v === "min_size" || v === "compatible" || v === "max_resolution";
}
function isLogLevel(v) {
	return v === "error" || v === "warn" || v === "info" || v === "debug" || v === "trace";
}
function defaultLogFilterStatus() {
	return {
		defaultLevel: "info",
		envDefaultLevel: null,
		hasOperatorDirectives: false
	};
}
function isFileBudgetMinutes(v) {
	return typeof v === "number" && Number.isInteger(v) && v >= 1 && v <= 30;
}
function defaultSettings() {
	return {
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
		logFilter: defaultLogFilterStatus()
	};
}
var SETTINGS_STORAGE_KEY = "dupesift.settings";
function fromWire(w) {
	const learnedAnalysisEnabled = typeof w.learned_analysis_enabled === "boolean" ? w.learned_analysis_enabled : false;
	const logLevel = w.log_level !== void 0 && w.log_level !== null && isLogLevel(w.log_level) ? w.log_level : null;
	const logFilter = {
		defaultLevel: w.log_filter.default_level,
		envDefaultLevel: w.log_filter.env_default_level,
		hasOperatorDirectives: w.log_filter.has_operator_directives
	};
	return {
		folderMatchMode: w.folder_match_mode === "across_roots_only" ? "across_roots_only" : "all",
		scanFolders: w.scan_folders,
		autoIndex: w.auto_index,
		excludeRules: w.exclude_rules,
		runOnBoot: w.run_on_boot,
		cpuThrottle: isCpuThrottle(w.cpu_throttle) ? w.cpu_throttle : "balanced",
		bestCopyMode: isBestCopyMode(w.best_copy_mode) ? w.best_copy_mode : "archival",
		workerCount: typeof w.idle_worker_count === "number" ? w.idle_worker_count : null,
		cpuCores: typeof w.cpu_cores === "number" && w.cpu_cores >= 1 ? w.cpu_cores : 1,
		learnedAnalysisEnabled,
		indexingEnabled: typeof w.indexing_enabled === "boolean" ? w.indexing_enabled : true,
		hwaccelDecode: typeof w.hwaccel_decode === "boolean" ? w.hwaccel_decode : false,
		gpuInference: typeof w.gpu_inference === "boolean" ? w.gpu_inference : false,
		hwaccelDevice: typeof w.hwaccel_device === "string" ? w.hwaccel_device : null,
		decodeFileBudgetMinutes: isFileBudgetMinutes(w.decode_file_budget_minutes) ? w.decode_file_budget_minutes : 5,
		logLevel,
		logFilter
	};
}
function toWire(s) {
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
		log_level: s.logLevel
	};
}
function stringsOnly(values) {
	return values.filter((item) => typeof item === "string");
}
function coerceSettings(value) {
	const d = defaultSettings();
	if (typeof value !== "object" || value === null) return d;
	const v = value;
	const learnedAnalysisEnabled = typeof v.learnedAnalysisEnabled === "boolean" ? v.learnedAnalysisEnabled : d.learnedAnalysisEnabled;
	const logLevel = isLogLevel(v.logLevel) ? v.logLevel : null;
	const rawFilter = typeof v.logFilter === "object" && v.logFilter !== null ? v.logFilter : null;
	const logFilter = rawFilter ? {
		defaultLevel: rawFilter.defaultLevel === "off" || isLogLevel(rawFilter.defaultLevel) ? rawFilter.defaultLevel : "info",
		envDefaultLevel: rawFilter.envDefaultLevel === "off" || isLogLevel(rawFilter.envDefaultLevel) ? rawFilter.envDefaultLevel : null,
		hasOperatorDirectives: typeof rawFilter.hasOperatorDirectives === "boolean" ? rawFilter.hasOperatorDirectives : false
	} : d.logFilter;
	return {
		folderMatchMode: v.folderMatchMode === "across_roots_only" ? "across_roots_only" : "all",
		scanFolders: Array.isArray(v.scanFolders) ? stringsOnly(v.scanFolders) : d.scanFolders,
		autoIndex: typeof v.autoIndex === "boolean" ? v.autoIndex : d.autoIndex,
		excludeRules: Array.isArray(v.excludeRules) ? stringsOnly(v.excludeRules) : d.excludeRules,
		runOnBoot: typeof v.runOnBoot === "boolean" ? v.runOnBoot : d.runOnBoot,
		cpuThrottle: isCpuThrottle(v.cpuThrottle) ? v.cpuThrottle : d.cpuThrottle,
		bestCopyMode: isBestCopyMode(v.bestCopyMode) ? v.bestCopyMode : d.bestCopyMode,
		workerCount: typeof v.workerCount === "number" || v.workerCount === null ? v.workerCount : d.workerCount,
		cpuCores: typeof v.cpuCores === "number" && v.cpuCores >= 1 ? v.cpuCores : d.cpuCores,
		learnedAnalysisEnabled,
		indexingEnabled: typeof v.indexingEnabled === "boolean" ? v.indexingEnabled : d.indexingEnabled,
		hwaccelDecode: typeof v.hwaccelDecode === "boolean" ? v.hwaccelDecode : d.hwaccelDecode,
		gpuInference: typeof v.gpuInference === "boolean" ? v.gpuInference : d.gpuInference,
		hwaccelDevice: typeof v.hwaccelDevice === "string" || v.hwaccelDevice === null ? v.hwaccelDevice : d.hwaccelDevice,
		decodeFileBudgetMinutes: isFileBudgetMinutes(v.decodeFileBudgetMinutes) ? v.decodeFileBudgetMinutes : d.decodeFileBudgetMinutes,
		logLevel,
		logFilter
	};
}
function hasDaemonBackend() {
	return typeof window !== "undefined" && window.__DUPESIFT_WEB__ === true;
}
async function listHwaccelDevices() {
	return validateHwaccelDevices("list_hwaccel_devices", await invokeSafe("list_hwaccel_devices"));
}
async function loadSettings() {
	if (hasDaemonBackend()) {
		const raw = await invokeSafe("get_settings");
		return fromWire(validateWireSettings("get_settings", raw));
	}
	const raw = safeStorageGet(SETTINGS_STORAGE_KEY);
	if (raw === null) return defaultSettings();
	try {
		return coerceSettings(JSON.parse(raw));
	} catch {
		return defaultSettings();
	}
}
function settingsPatch(previous, next) {
	const before = toWire(previous);
	const { scan_folders, cpu_cores: _cores, ...editable } = toWire(next);
	const patch = Object.fromEntries(Object.entries(editable).filter(([key, value]) => JSON.stringify(value) !== JSON.stringify(before[key])));
	const added = scan_folders.filter((folder) => !before.scan_folders.includes(folder));
	const removed = before.scan_folders.filter((folder) => !scan_folders.includes(folder));
	if (added.length) patch.add_folders = added;
	if (removed.length) patch.remove_folders = removed;
	return patch;
}
async function writeSettings(previous, settings) {
	if (hasDaemonBackend()) {
		const raw = await invokeSafe("set_settings", { settings: settingsPatch(previous, settings) });
		return fromWire(validateWireSettings("set_settings", raw));
	}
	safeStorageSet(SETTINGS_STORAGE_KEY, JSON.stringify(settings));
	return settings;
}
var settingsWriteQueue = Promise.resolve();
function enqueueSettingsWrite(operation) {
	const result = settingsWriteQueue.then(operation);
	settingsWriteQueue = result.then(() => void 0, () => void 0);
	return result;
}
function updateSettings(update) {
	return enqueueSettingsWrite(async () => {
		const current = await loadSettings();
		const next = update(current);
		return next === current ? current : writeSettings(current, next);
	});
}
async function addScanFolder(path) {
	const normalized = /^[A-Za-z]:[\\/]/.test(path) || path.startsWith("\\\\") ? path.replace(/\\/g, "/") : path;
	return updateSettings((fresh) => {
		if (!normalized.trim() || fresh.scanFolders.includes(normalized)) return fresh;
		return {
			...fresh,
			scanFolders: [...fresh.scanFolders, normalized]
		};
	});
}
async function removeScanFolder(path) {
	return updateSettings((fresh) => ({
		...fresh,
		scanFolders: fresh.scanFolders.filter((f) => f !== path)
	}));
}
// src/lib/stores/settingsStore.svelte.ts
var state = {
	current: defaultSettings(),
	loaded: false
};
var inFlight = null;
var generation = 0;
function startFetch() {
	const myGen = ++generation;
	const promise = (async () => {
		try {
			const loaded = await loadSettings();
			if (myGen === generation) {
				state.current = loaded;
				state.loaded = true;
				return loaded;
			}
			return state.current;
		} finally {
			if (myGen === generation) inFlight = null;
		}
	})();
	inFlight = promise;
	return promise;
}
async function load() {
	if (state.loaded) return state.current;
	if (inFlight) return inFlight;
	return startFetch();
}
async function reload() {
	state.loaded = false;
	return startFetch();
}
function update(newSettings) {
	generation++;
	state.current = newSettings;
	state.loaded = true;
	inFlight = null;
}
function reset() {
	generation++;
	state.current = defaultSettings();
	state.loaded = false;
	inFlight = null;
}
var settingsStore = {
	get current() {
		return state.current;
	},
	get loaded() {
		return state.loaded;
	},
	load,
	reload,
	update,
	reset
};
export { defaultLogFilterStatus as a, removeScanFolder as c, addScanFolder as i, updateSettings as l, BEST_COPY_MODE_OPTIONS as n, listHwaccelDevices as o, CPU_THROTTLE_OPTIONS as r, loadSettings as s, settingsStore as t };

//# sourceMappingURL=settingsStore.svelte.js.map