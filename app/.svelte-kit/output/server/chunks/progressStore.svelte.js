import "./server2.js";
import { C as warnCode, S as dataSource, a as errorBackoffMs, c as isFolderScanning, g as pollIntervalMs, u as isScanning } from "./progress.js";
// src/lib/model/adaptive-poller.ts
function startAdaptivePoller(options) {
	let timer = null;
	let stopped = false;
	let inFlight = null;
	function schedule() {
		if (stopped) return;
		if (timer) clearTimeout(timer);
		timer = setTimeout(async () => {
			timer = null;
			if (inFlight) await inFlight;
			else {
				inFlight = options.poll();
				try {
					await inFlight;
				} catch {} finally {
					inFlight = null;
				}
			}
			schedule();
		}, Math.max(0, options.delayMs()));
	}
	function restart() {
		if (stopped) return;
		if (timer) clearTimeout(timer);
		schedule();
	}
	inFlight = options.poll();
	inFlight.then(() => {
		inFlight = null;
		schedule();
	}, () => {
		inFlight = null;
		schedule();
	});
	return {
		restart,
		stop() {
			stopped = true;
			if (timer) clearTimeout(timer);
			timer = null;
		}
	};
}
// src/lib/stores/progressStore.svelte.ts
var progressState = {
	snapshot: null,
	consecutiveErrors: 0,
	engine: null,
	engineErrors: 0,
	lastSuccessAt: null
};
var poller = null;
var started = false;
var inFlight = null;
var intervalOverrideMs = null;
var suspended = false;
var lastEnginePollMs = 0;
var snapshotGeneration = 0;
var ENGINE_STATUS_HEALTHY_INTERVAL_MS = 5e3;
function shouldPollEngine(forceEngine) {
	if (forceEngine) return true;
	if (lastEnginePollMs === 0) return true;
	if (progressState.engineErrors > 0) return true;
	if (!progressState.engine || progressState.engine.state !== "running" || progressState.engine.matching) return true;
	return Date.now() - lastEnginePollMs >= ENGINE_STATUS_HEALTHY_INTERVAL_MS;
}
async function refresh(forceEngine = true) {
	if (suspended) return;
	if (inFlight) return inFlight;
	const gen = snapshotGeneration;
	const request = (async () => {
		const engineRequest = (async () => {
			if (!shouldPollEngine(forceEngine)) return;
			try {
				const nextEngine = await dataSource.engineStatus();
				if (gen !== snapshotGeneration) return;
				progressState.engine = nextEngine;
				progressState.engineErrors = 0;
				lastEnginePollMs = Date.now();
			} catch {
				if (gen !== snapshotGeneration) return;
				progressState.engineErrors += 1;
			}
		})();
		try {
			const nextSnapshot = await dataSource.progress();
			if (gen !== snapshotGeneration) {
				await engineRequest;
				return;
			}
			progressState.snapshot = nextSnapshot;
			progressState.lastSuccessAt = Date.now();
			if (progressState.consecutiveErrors > 0) console.info("progress poll recovered");
			progressState.consecutiveErrors = 0;
		} catch (err) {
			if (gen !== snapshotGeneration) {
				await engineRequest;
				return;
			}
			if (progressState.consecutiveErrors === 0) warnCode("progress poll failed", err);
			progressState.consecutiveErrors += 1;
		}
		await engineRequest;
	})();
	inFlight = request;
	try {
		await request;
	} finally {
		if (inFlight === request) inFlight = null;
	}
}
async function refreshAfterControl(forceEngine = true) {
	if (inFlight) await inFlight;
	await refresh(forceEngine);
}
function isHidden() {
	return typeof document !== "undefined" && document.visibilityState === "hidden";
}
function startPoller() {
	if (poller || !started || isHidden()) return;
	poller = startAdaptivePoller({
		delayMs: () => {
			if (progressState.consecutiveErrors > 0) return errorBackoffMs(progressState.consecutiveErrors);
			if (intervalOverrideMs !== null) return intervalOverrideMs;
			const snapshot = progressState.snapshot;
			return pollIntervalMs(snapshot ? isScanning(snapshot) || isFolderScanning(snapshot) || !!progressState.engine?.matching : true);
		},
		poll: () => refresh(false)
	});
}
function onVisibilityChange() {
	if (isHidden()) {
		poller?.stop();
		poller = null;
		return;
	}
	if (started) startPoller();
}
function start() {
	if (started) return;
	started = true;
	if (typeof document !== "undefined") document.addEventListener("visibilitychange", onVisibilityChange);
	startPoller();
}
function stop() {
	started = false;
	if (typeof document !== "undefined") document.removeEventListener("visibilitychange", onVisibilityChange);
	poller?.stop();
	poller = null;
}
function setIntervalOverride(milliseconds) {
	intervalOverrideMs = milliseconds;
	poller?.restart();
}
function clearSnapshot() {
	snapshotGeneration += 1;
	inFlight = null;
	progressState.snapshot = null;
	progressState.engine = null;
	progressState.lastSuccessAt = null;
	progressState.consecutiveErrors = 0;
	progressState.engineErrors = 0;
	lastEnginePollMs = 0;
}
async function pause() {
	suspended = true;
	if (inFlight) await inFlight;
}
async function resume() {
	suspended = false;
	await refresh(true);
}
var progressStore = {
	get snapshot() {
		return progressState.snapshot;
	},
	get consecutiveErrors() {
		return progressState.consecutiveErrors;
	},
	get engine() {
		return progressState.engine;
	},
	get engineErrors() {
		return progressState.engineErrors;
	},
	get lastSuccessAt() {
		return progressState.lastSuccessAt;
	},
	start,
	stop,
	refresh,
	refreshAfterControl,
	setIntervalOverride,
	clearSnapshot,
	pause,
	resume
};
export { progressStore as t };

//# sourceMappingURL=progressStore.svelte.js.map