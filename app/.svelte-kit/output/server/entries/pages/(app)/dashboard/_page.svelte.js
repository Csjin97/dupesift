import { a as ensure_array_like, f as attr, g as escape_html, i as derived, l as stringify, n as attr_style, o as head, t as attr_class } from "../../../../chunks/server2.js";
import { A as IpcValidationError, _ as fileName, b as formatBytes, c as translateServerError, h as errorStore, m as safeStorageSet, o as t, p as safeStorageRemove, r as formatNumber } from "../../../../chunks/i18n.js";
import { t as DataFreshness } from "../../../../chunks/DataFreshness.js";
import "../../../../chunks/index-server.js";
import { t as createCopyFeedback } from "../../../../chunks/copyFeedback.svelte.js";
import { C as Icon, E as dataSource, M as forceRescanPaths, T as delayedFlag, b as sparklinePath, c as isFolderScanning, d as lastPassLabel, f as partialFailedTotal, h as partialSkippedTotal, i as dashboardPercent, l as isPassOpen, m as partialSkippedBreakdown, n as ProgressHistory, p as partialOutstanding, s as formatRelativeActivity, t as EtaEstimator, u as isScanning, v as remaining, x as totalTasks } from "../../../../chunks/progress.js";
import { n as RelocateFolderDialog, t as RelocateSuggestionDialog } from "../../../../chunks/RelocateSuggestionDialog.js";
import { r as loadMissingHoldsDialog } from "../../../../chunks/lazy-shell.js";
import { t as createLazyComponent } from "../../../../chunks/lazy-component.svelte.js";
import { i as addScanFolder, s as loadSettings, t as settingsStore } from "../../../../chunks/settingsStore.svelte.js";
import { t as progressStore } from "../../../../chunks/progressStore.svelte.js";
// src/lib/components/FailureAccordion.svelte
function FailureAccordion($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { tasks, failedCount = 0, open = false, ontoggle, loading = false, error = "", retrying = false, message = "", hasMore = false, page = 1, onprevious, onmore, onreload, onretry } = $$props;
		const showLoading = delayedFlag(() => loading);
		const count = derived(() => Math.max(failedCount, tasks.length));
		let selected = /* @__PURE__ */ new Set();
		const selectedTasks = derived(() => tasks.filter((task) => selected.has(task.taskId)));
		const retryableTasks = derived(() => tasks.filter((task) => Boolean(task.path)));
		const allSelected = derived(() => retryableTasks().length > 0 && retryableTasks().every((task) => selected.has(task.taskId)));
		function fileName$1(path) {
			return fileName(path) || t("failure_accordion.unknown_path");
		}
		let expandedTasks = /* @__PURE__ */ new Set();
		const copyFeedback = createCopyFeedback();
		const pathCopyFeedback = createCopyFeedback();
		if (count() > 0 || message) {
			$$renderer.push(`<!--[0--><section${attr_class("failures svelte-1oxgjg8", void 0, {
				"failures--open": open,
				"failures--alert": count() > 0
			})}><button class="failures__toggle svelte-1oxgjg8" type="button"${attr("aria-expanded", open)}${attr("title", open ? t("failure_accordion.toggle_collapse") : t("failure_accordion.toggle_expand"))}><span${attr_class("failures__chevron svelte-1oxgjg8", void 0, { "failures__chevron--alert": count() > 0 })} aria-hidden="true">${escape_html(open ? "▾" : "▸")}</span> <span${attr_class("failures__title svelte-1oxgjg8", void 0, { "failures__title--alert": count() > 0 })}>${escape_html(t("failure_accordion.title_count", { count: count() }))}</span> <span class="failures__hint svelte-1oxgjg8">${escape_html(t("failure_accordion.hint"))}</span></button> `);
			if (open) {
				$$renderer.push("<!--[0-->");
				if (error) $$renderer.push(`<!--[0--><p class="failures__notice failures__notice--error svelte-1oxgjg8" role="alert">${escape_html(error)}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> `);
				if (message) $$renderer.push(`<!--[0--><p class="failures__notice svelte-1oxgjg8" role="status">${escape_html(message)}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <div class="failures__controls svelte-1oxgjg8">`);
				if (onreload) $$renderer.push(`<!--[0--><button class="chip-btn" type="button"${attr("disabled", loading || retrying, true)}>${escape_html(t("failure_accordion.reload_list"))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> `);
				if (onretry) {
					$$renderer.push("<!--[0-->");
					if (retryableTasks().length > 0) $$renderer.push(`<!--[0--><label class="failures__select-all svelte-1oxgjg8"><input type="checkbox"${attr("checked", allSelected(), true)}${attr("disabled", retrying, true)}/> ${escape_html(t("failure_accordion.select_all", { count: retryableTasks().length }))}</label>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <button class="chip-btn" type="button"${attr("disabled", retrying || selectedTasks().length === 0, true)}${attr("aria-busy", retrying)}>${escape_html(t("failure_accordion.retry_selected", { count: selectedTasks().length }))}</button> `);
					if (retryableTasks().length > 0) $$renderer.push(`<!--[0--><button class="chip-btn" type="button"${attr("disabled", retrying, true)}>${escape_html(t("failure_accordion.retry_page_all"))}</button>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]-->`);
				} else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></div> `);
				if (tasks.length > 0) {
					$$renderer.push(`<!--[0--><ul class="failures__list svelte-1oxgjg8"><!--[-->`);
					const each_array = ensure_array_like(tasks);
					for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
						let task = each_array[$$index];
						$$renderer.push(`<li class="failures__row svelte-1oxgjg8"><div class="failures__summary svelte-1oxgjg8">`);
						if (onretry) $$renderer.push(`<!--[0--><label><input type="checkbox"${attr("aria-label", t("failure_accordion.retry_task_aria", { name: fileName$1(task.path) }))}${attr("checked", selected.has(task.taskId), true)}${attr("disabled", retrying || !task.path, true)}/></label> <button class="chip-btn" type="button"${attr("disabled", retrying || !task.path, true)}>${escape_html(t("failure_accordion.retry_single"))}</button>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--> <span class="failures__name svelte-1oxgjg8" translate="no"${attr("title", task.path)}>${escape_html(fileName$1(task.path))}</span> `);
						if (task.path) $$renderer.push(`<!--[0--><button${attr_class("chip-btn", void 0, { "chip-btn--success": pathCopyFeedback.copiedId === task.taskId })} type="button">${escape_html(pathCopyFeedback.copiedId === task.taskId ? t("failure_accordion.path_copied") : t("failure_accordion.path_copy"))}</button>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--> <span class="failures__attempts svelte-1oxgjg8">${escape_html(t("failure_accordion.attempts_count", { count: task.attempts }))}</span> <button class="chip-btn" type="button"${attr("aria-expanded", expandedTasks.has(task.taskId))}>${escape_html(expandedTasks.has(task.taskId) ? t("failure_accordion.close_detail") : t("failure_accordion.view_detail"))}</button> <span class="failures__reason-summary svelte-1oxgjg8"${attr("title", task.reason)}>${escape_html(task.reason)}</span></div> `);
						if (expandedTasks.has(task.taskId)) $$renderer.push(`<!--[0--><div class="failures__detail svelte-1oxgjg8"><div class="failures__detail-header svelte-1oxgjg8"><span class="failures__detail-title svelte-1oxgjg8">${escape_html(t("failure_accordion.full_error_log"))}</span> <button${attr_class("chip-btn", void 0, { "chip-btn--success": copyFeedback.copiedId === task.taskId })} type="button"${attr("aria-label", copyFeedback.copiedId === task.taskId ? t("failure_accordion.copied_log") : t("failure_accordion.copy_log_aria", { name: fileName$1(task.path) }))}>${escape_html(copyFeedback.copiedId === task.taskId ? t("failure_accordion.copied_log") : t("failure_accordion.copy_log"))}</button></div> <pre class="failures__log svelte-1oxgjg8" tabindex="0"${attr("aria-label", t("failure_accordion.full_error_log"))}${attr("title", t("failure_accordion.detail_log_title"))}>${escape_html(task.reason)}</pre></div>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--></li>`);
					}
					$$renderer.push(`<!--]--></ul>`);
				} else if (showLoading.current) $$renderer.push(`<!--[1--><p class="failures__pending svelte-1oxgjg8">${escape_html(t("failure_accordion.loading_list"))}</p>`);
				else if (!error) $$renderer.push(`<!--[2--><p class="failures__pending svelte-1oxgjg8">${escape_html(t("failure_accordion.empty_files"))}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <div class="failures__controls svelte-1oxgjg8">`);
				if (onprevious) $$renderer.push(`<!--[0--><button class="chip-btn" type="button"${attr("disabled", loading || retrying, true)}>${escape_html(t("failure_accordion.prev_100"))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <span class="failures__page-info svelte-1oxgjg8" aria-live="polite">${escape_html(t("failure_accordion.page_info", {
					page,
					count: tasks.length
				}))}</span> `);
				if (hasMore && onmore) $$renderer.push(`<!--[0--><button class="chip-btn" type="button"${attr("disabled", loading || retrying, true)}${attr("aria-busy", loading)}>${escape_html(t("failure_accordion.next_100"))}</button>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></section>`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]-->`);
	});
}
// src/lib/components/ProgressSparkline.svelte
function ProgressSparkline($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { values, width = 240, height = 48, label = t("dashboard.sparkline_label") } = $$props;
		const path = derived(() => sparklinePath(values, width, height));
		const areaPath = derived(() => path() === "" ? "" : `${path()} L ${width},${height} L 0,${height} Z`);
		$$renderer.push(`<svg class="spark svelte-1s3y18m"${attr("viewBox", `0 0 ${stringify(width)} ${stringify(height)}`)} preserveAspectRatio="none" role="img"${attr("aria-label", label)} data-testid="sparkline">`);
		if (path()) $$renderer.push(`<!--[0--><path class="spark__area svelte-1s3y18m"${attr("d", areaPath())}></path><path class="spark__line svelte-1s3y18m"${attr("d", path())}></path>`);
		else $$renderer.push(`<!--[-1--><line class="spark__empty svelte-1s3y18m" x1="0"${attr("y1", height / 2)}${attr("x2", width)}${attr("y2", height / 2)}></line>`);
		$$renderer.push(`<!--]--></svg>`);
	});
}
// src/lib/model/engine-status.ts
function engineStatusLabel(status) {
	switch (status.state) {
		case "starting": return t("engine_status.starting");
		case "failed": return t("engine_status.failed");
		case "degraded": return t("engine_status.degraded");
		case "shutting_down": return t("engine_status.shutting_down");
		case "running": return null;
	}
}
// src/lib/data/dashboard-prefs.ts
var DASHBOARD_POLL_STORAGE_KEY = "dupesift.dashboardPollMs";
var DASHBOARD_POLL_OPTIONS = [
	{
		value: null,
		labelKey: "dashboard.poll_auto"
	},
	{
		value: 1e3,
		labelKey: "dashboard.poll_seconds",
		labelParams: { count: 1 }
	},
	{
		value: 2e3,
		labelKey: "dashboard.poll_seconds",
		labelParams: { count: 2 }
	},
	{
		value: 5e3,
		labelKey: "dashboard.poll_seconds",
		labelParams: { count: 5 }
	},
	{
		value: 1e4,
		labelKey: "dashboard.poll_seconds",
		labelParams: { count: 10 }
	},
	{
		value: 3e4,
		labelKey: "dashboard.poll_seconds",
		labelParams: { count: 30 }
	}
];
function saveDashboardPollMs(ms) {
	if (ms === null) safeStorageRemove(DASHBOARD_POLL_STORAGE_KEY);
	else safeStorageSet(DASHBOARD_POLL_STORAGE_KEY, String(ms));
}
// src/routes/(app)/dashboard/+page.svelte
function _page($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const FAILED_TASKS_LIMIT = 100;
		const snapshot = derived(() => progressStore.snapshot);
		let throughput = [];
		let reclaimable = 0;
		let folders = [];
		let scanFolderCount = null;
		let missingHoldsOpen = false;
		const missingHoldsLoader = createLazyComponent(() => loadMissingHoldsDialog());
		const LoadedMissingHoldsDialog = derived(() => missingHoldsLoader.component);
		const missingHoldCount = derived(() => snapshot()?.missingHolds ?? 0);
		let failedTasks = [];
		let failedTasksLimit = FAILED_TASKS_LIMIT;
		let failureHasMore = false;
		let failuresLoading = false;
		let failuresError = "";
		let retryingFailures = false;
		let retryMessage = "";
		let failuresOpen = false;
		let refreshing = false;
		const controlBusy = derived(() => false);
		let rescanningFolder = null;
		let addingFolder = false;
		let folderActionMessage = "";
		let lastActivityMs = null;
		let nowMs = Date.now();
		let pollMs = null;
		new ProgressHistory(121);
		new EtaEstimator();
		let failedTasksInFlight = null;
		let failedTasksRequestedCount = null;
		let failedTasksRefreshQueued = false;
		let folderStatsRequestId = 0;
		let skippedBreakdownOpen = false;
		const skippedBreakdown = derived(() => snapshot() ? partialSkippedBreakdown(snapshot()) : "");
		const failedCount = derived(() => Math.max(snapshot()?.failed ?? 0, failedTasks.length));
		const totalFolderBytes = derived(() => folders.reduce((sum, f) => sum + Math.max(0, f.bytesSeen), 0));
		const lastActivityLabel = derived(() => formatRelativeActivity(lastActivityMs, nowMs));
		const view = derived(() => ({
			total: snapshot() ? totalTasks(snapshot()) : 0,
			remaining: snapshot() ? remaining(snapshot()) : 0,
			scanning: snapshot() ? isScanning(snapshot()) : false,
			folderScanning: snapshot() ? isFolderScanning(snapshot()) : false,
			pending: snapshot()?.pending ?? 0,
			running: snapshot()?.running ?? 0,
			done: snapshot()?.done ?? 0,
			failed: snapshot()?.failed ?? 0,
			cpuPermille: snapshot()?.cpuUsagePermille ?? 0,
			rssBytes: snapshot()?.rssBytes ?? 0,
			scanDiscovered: snapshot()?.scanDiscovered ?? 0,
			currentFiles: snapshot()?.currentFiles ?? [],
			pendingBytes: snapshot()?.pendingBytes ?? 0,
			partialOutstanding: snapshot() ? partialOutstanding(snapshot()) : 0,
			partialSkipped: snapshot() ? partialSkippedTotal(snapshot()) : 0,
			partialFailed: snapshot() ? partialFailedTotal(snapshot()) : 0,
			runState: snapshot()?.runState ?? "idle",
			passOpen: snapshot() ? isPassOpen(snapshot()) : false,
			passDone: snapshot()?.passDone ?? 0,
			passTotal: snapshot()?.passTotal ?? 0,
			lastPass: snapshot() ? lastPassLabel(snapshot()) : null,
			precisePhase: snapshot()?.precisePhase ?? "idle",
			precisePending: snapshot()?.precisePending ?? 0,
			preciseDone: snapshot()?.preciseDone ?? 0,
			preciseFailed: snapshot()?.preciseFailed ?? 0,
			preciseUnavailableReason: snapshot()?.preciseUnavailableReason ?? null,
			gpuInferenceFallbackReason: snapshot()?.gpuInferenceFallbackReason ?? null
		}));
		const preciseTotal = derived(() => view().preciseDone + view().precisePending + view().preciseFailed);
		const showLearnedSubphase = derived(() => preciseTotal() > 0 || view().precisePhase !== "idle");
		const learnedSubphaseLabel = derived(() => {
			switch (view().precisePhase) {
				case "extracting": return t("dashboard.learned_subphase_extracting");
				case "verifying": return t("dashboard.learned_subphase_verifying");
				case "unavailable": return t("dashboard.learned_subphase_unavailable");
				default: return t("dashboard.learned_subphase_idle");
			}
		});
		const idle = derived(() => !view().scanning && !view().folderScanning && !progressStore.engine?.matching && view().precisePhase !== "verifying");
		const engineBlocked = derived(() => progressStore.engineErrors > 0 || progressStore.engine !== null && progressStore.engine.state !== "running");
		const status = derived(() => {
			if (progressStore.engineErrors > 0) return {
				label: t("dashboard.status_engine_failed"),
				tone: "warn"
			};
			const engineLabel = progressStore.engine && engineStatusLabel(progressStore.engine);
			if (engineLabel) return {
				label: engineLabel,
				tone: "warn"
			};
			if (snapshot() === null) return {
				label: t("dashboard.status_connecting"),
				tone: "muted"
			};
			if (progressStore.consecutiveErrors > 0) return {
				label: t("dashboard.status_reconnecting"),
				tone: "warn"
			};
			if (view().runState === "stopping") return {
				label: t("dashboard.status_stopping"),
				tone: "muted"
			};
			if (view().runState === "paused") return {
				label: t("dashboard.status_paused"),
				tone: "muted"
			};
			if (view().runState === "idle") return {
				label: t("dashboard.status_idle"),
				tone: "muted"
			};
			if (progressStore.engine?.matching) return {
				label: t("dashboard.status_matching"),
				tone: "active"
			};
			if (view().folderScanning) return {
				label: t("dashboard.status_folder_scanning"),
				tone: "active"
			};
			if (view().scanning) return {
				label: t("dashboard.status_indexing"),
				tone: "active"
			};
			if (view().partialOutstanding > 0) return {
				label: t("dashboard.status_partial"),
				tone: "active"
			};
			if (view().precisePhase === "verifying") return {
				label: t("dashboard.status_verifying"),
				tone: "active"
			};
			return {
				label: t("dashboard.status_complete_idle"),
				tone: "idle"
			};
		});
		const percent = derived(() => snapshot() ? dashboardPercent(snapshot(), view().scanning || view().folderScanning || !!progressStore.engine?.matching) : 0);
		const percentLabel = derived(() => String(percent()));
		const etaText = derived(() => view().scanning && true ? t("dashboard.eta_measuring") : "—");
		const speedText = derived(() => view().scanning ? t("dashboard.eta_measuring") : "—");
		const activityText = derived(() => lastActivityLabel() ?? "—");
		const tiles = derived(() => [
			{
				key: "pending",
				label: t("dashboard.tile_pending"),
				value: view().pending,
				icon: "pending",
				alert: false
			},
			{
				key: "running",
				label: t("dashboard.tile_running"),
				value: view().running,
				icon: "running",
				alert: false
			},
			{
				key: "done",
				label: t("dashboard.tile_done"),
				value: view().done,
				icon: "done",
				alert: false
			},
			{
				key: "failed",
				label: t("dashboard.tile_failed"),
				value: view().failed,
				icon: "failed",
				alert: view().failed > 0
			}
		]);
		async function refreshFailedTasks() {
			const currentFailedCount = snapshot()?.failed ?? 0;
			if (failedTasksInFlight) {
				if (currentFailedCount !== failedTasksRequestedCount) failedTasksRefreshQueued = true;
				return failedTasksInFlight;
			}
			failuresLoading = true;
			failuresError = "";
			failedTasksRequestedCount = currentFailedCount;
			const request = (async () => {
				try {
					const result = await dataSource.failedTasks(failedTasksLimit);
					if ((snapshot()?.failed ?? 0) !== failedTasksRequestedCount) {
						failedTasksRefreshQueued = failuresOpen;
						return;
					}
					if (result.length === 0) failedTasksLimit = FAILED_TASKS_LIMIT;
					else if (result.length <= failedTasksLimit - FAILED_TASKS_LIMIT) failedTasksLimit = Math.max(FAILED_TASKS_LIMIT, Math.ceil(result.length / FAILED_TASKS_LIMIT) * FAILED_TASKS_LIMIT);
					failedTasks = result.slice(failedTasksLimit - FAILED_TASKS_LIMIT, failedTasksLimit);
					failureHasMore = result.length >= failedTasksLimit && currentFailedCount > result.length;
				} catch (err) {
					failuresError = t("dashboard.failures_load_error");
					throw err;
				}
			})();
			failedTasksInFlight = request;
			try {
				await request;
			} finally {
				if (failedTasksInFlight === request) {
					failuresLoading = false;
					failedTasksInFlight = null;
					if (failedTasksRefreshQueued && failuresOpen) {
						failedTasksRefreshQueued = false;
						refreshFailedTasks().catch((err) => errorStore.reportError(err));
					}
				}
			}
		}
		async function toggleFailures() {
			failuresOpen = !failuresOpen;
			if (failuresOpen) try {
				await refreshFailedTasks();
			} catch (err) {
				errorStore.reportError(err);
			}
			else failedTasksRefreshQueued = false;
		}
		async function loadMoreFailures() {
			if (failuresLoading) return;
			failedTasksLimit += FAILED_TASKS_LIMIT;
			try {
				await refreshFailedTasks();
			} catch (err) {
				errorStore.reportError(err);
			}
		}
		async function loadPreviousFailures() {
			if (failuresLoading || failedTasksLimit <= FAILED_TASKS_LIMIT) return;
			failedTasksLimit -= FAILED_TASKS_LIMIT;
			try {
				await refreshFailedTasks();
			} catch (err) {
				errorStore.reportError(err);
			}
		}
		async function retryFailures(tasks) {
			if (retryingFailures || tasks.length === 0) return;
			const uniquePaths = [...new Set(tasks.map((task) => task.path).filter(Boolean))];
			if (uniquePaths.length === 0) return;
			retryingFailures = true;
			retryMessage = t("dashboard.retry_requesting");
			let accepted = 0;
			const errors = [];
			try {
				const results = await forceRescanPaths(uniquePaths);
				if (results.length !== uniquePaths.length) throw new IpcValidationError("force_rescan_paths", "length", results.length);
				for (let i = 0; i < uniquePaths.length; i += 1) {
					const path = uniquePaths[i];
					const result = results[i];
					if (result.accepted) accepted += 1;
					else {
						const reason = translateServerError(result.code, result.params) ?? result.detail;
						errors.push(`${path}: ${reason}`);
					}
				}
				retryMessage = t("dashboard.retry_accepted", { accepted });
				if (errors.length) retryMessage += t("dashboard.retry_failures", { errors: errors.join(" / ") });
				await progressStore.refreshAfterControl();
				await refreshFailedTasks();
			} catch (err) {
				retryMessage = "";
				errorStore.reportError(err);
			} finally {
				retryingFailures = false;
			}
		}
		let suggestOpen = false;
		let suggestOldPath = "";
		let suggestNewPath = "";
		let suggestMatched = 0;
		let suggestSampled = 0;
		let relocateOpen = false;
		let relocateOldPath = "";
		let relocateInitialNewPath = "";
		async function commitDashboardAddFolder(picked) {
			const updated = await addScanFolder(picked);
			settingsStore.update(updated);
			scanFolderCount = updated.scanFolders.length;
			folderActionMessage = t("dashboard.folder_added_msg", { path: picked });
			folderStatsRequestId += 1;
			await progressStore.refreshAfterControl();
		}
		function handleDashboardSuggestionYes() {
			relocateOldPath = suggestOldPath;
			relocateInitialNewPath = suggestNewPath;
			relocateOpen = true;
		}
		async function handleDashboardSuggestionNo() {
			if (addingFolder) return;
			addingFolder = true;
			folderActionMessage = "";
			try {
				await commitDashboardAddFolder(suggestNewPath);
			} catch (err) {
				errorStore.reportError(err);
			} finally {
				addingFolder = false;
			}
		}
		async function handleDashboardRelocated(result) {
			try {
				const updated = await loadSettings();
				settingsStore.update(updated);
				scanFolderCount = updated.scanFolders.length;
				folderActionMessage = t("options.relocate_applied_notice", { count: formatNumber(result.files) });
				folderStatsRequestId += 1;
				await progressStore.refreshAfterControl();
			} catch (err) {
				errorStore.reportError(err);
			}
		}
		function onPollChange(event) {
			const raw = event.currentTarget.value;
			pollMs = raw === "auto" ? null : Number(raw);
			saveDashboardPollMs(pollMs);
			progressStore.setIntervalOverride(pollMs);
		}
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			head("1tyszyy", $$renderer, ($$renderer) => {
				$$renderer.title(($$renderer) => {
					$$renderer.push(`<title>${escape_html(t("nav.dashboard"))} · dupesift</title>`);
				});
			});
			$$renderer.push(`<section class="dash svelte-1tyszyy" data-testid="dashboard"><h1 class="page-title svelte-1tyszyy">${escape_html(t("nav.dashboard"))}</h1> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (missingHoldCount() > 0) $$renderer.push(`<!--[0--><button type="button" class="missing-hold-notice svelte-1tyszyy" data-testid="missing-hold-notice"><span>${escape_html(t("dashboard.missing_hold_banner", { count: missingHoldCount() }))}</span></button>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div class="dash__bento-hero svelte-1tyszyy"><header class="dash__hero svelte-1tyszyy"><div class="dash__headline svelte-1tyszyy">`);
			DataFreshness($$renderer, {});
			$$renderer.push(`<!----> <span${attr_class(`dash__status dash__status--${stringify(status().tone)}`, "svelte-1tyszyy")} role="status" data-testid="dashboard-status"><span class="dash__dot svelte-1tyszyy"></span>${escape_html(status().label)}</span> `);
			if (view().passOpen) {
				$$renderer.push(`<!--[0--><p class="dash__caption dash__caption--count svelte-1tyszyy" data-testid="dashboard-pass">${escape_html(t("dashboard.pass_progress", {
					done: formatNumber(view().passDone),
					total: formatNumber(view().passTotal)
				}))}`);
				if (view().folderScanning) $$renderer.push(`<!--[0-->${escape_html(t("dashboard.pass_folder_scanning"))}`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></p>`);
			} else if (view().lastPass) $$renderer.push(`<!--[1--><p class="dash__caption svelte-1tyszyy" data-testid="dashboard-pass">${escape_html(view().lastPass)}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <p class="dash__caption dash__caption--count svelte-1tyszyy">`);
			if (view().total > 0) $$renderer.push(`<!--[0-->${escape_html(t("dashboard.library_progress", {
				done: formatNumber(view().done + view().failed),
				total: formatNumber(view().total)
			}))}`);
			else $$renderer.push(`<!--[-1-->${escape_html(t("dashboard.no_registered_tasks"))}`);
			$$renderer.push(`<!--]--></p> `);
			if (engineBlocked() && progressStore.engine?.message) $$renderer.push(`<!--[0--><p class="dash__caption svelte-1tyszyy" role="status">${escape_html(progressStore.engine.message)}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> <div class="dash__eta svelte-1tyszyy"><dl class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.eta_label"))}</dt><dd class="svelte-1tyszyy">${escape_html(etaText())}</dd></dl> <dl class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.remaining_tasks"))}</dt><dd class="svelte-1tyszyy">${escape_html(t("dashboard.count_items", { count: formatNumber(view().remaining) }))}</dd></dl></div> <div class="dash__percent svelte-1tyszyy"><strong data-testid="dashboard-percent" class="svelte-1tyszyy">${escape_html(percentLabel())}</strong><span class="svelte-1tyszyy">%</span></div> <progress${attr_class("dash__bar svelte-1tyszyy", void 0, { "dash__bar--done": view().remaining === 0 && view().precisePhase !== "verifying" })}${attr("value", percent())} max="100"${attr("aria-label", t("dashboard.progressbar_aria"))}></progress> `);
			if (showLearnedSubphase()) {
				$$renderer.push(`<!--[0--><div class="dash__subphase svelte-1tyszyy" data-testid="dashboard-learned-subphase"><div class="dash__subphase-head svelte-1tyszyy"><span class="dash__subphase-label svelte-1tyszyy">${escape_html(t("dashboard.learned_subphase_title"))}</span> <span${attr_class(`dash__subphase-badge dash__subphase-badge--${stringify(view().precisePhase)}`, "svelte-1tyszyy")}${attr("data-testid", `dashboard-learned-phase-${view().precisePhase}`)}>${escape_html(learnedSubphaseLabel())}</span></div> <div class="dash__subphase-stats svelte-1tyszyy">`);
				if (preciseTotal() > 0) $$renderer.push(`<!--[0--><span class="dash__subphase-count svelte-1tyszyy" data-testid="dashboard-learned-count">${escape_html(t("dashboard.learned_subphase_count", {
					done: formatNumber(view().preciseDone),
					total: formatNumber(preciseTotal())
				}))}</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> `);
				if (view().preciseFailed > 0) $$renderer.push(`<!--[0--><span class="dash__subphase-failed svelte-1tyszyy" data-testid="dashboard-learned-failed">${escape_html(t("dashboard.learned_subphase_failed", { failed: formatNumber(view().preciseFailed) }))}</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></div> `);
				if (view().precisePhase === "unavailable" && view().preciseUnavailableReason) $$renderer.push(`<!--[0--><p class="dash__subphase-reason svelte-1tyszyy" role="status" data-testid="dashboard-learned-unavailable-reason">${escape_html(view().preciseUnavailableReason)}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> `);
				if (view().gpuInferenceFallbackReason) $$renderer.push(`<!--[0--><p class="dash__subphase-reason svelte-1tyszyy" role="status" data-testid="dashboard-gpu-inference-fallback">${escape_html(t("dashboard.gpu_inference_fallback", { reason: view().gpuInferenceFallbackReason }))}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div class="dash__hero-foot svelte-1tyszyy">`);
			if (view().runState === "running" || view().runState === "paused") $$renderer.push(`<!--[0--><p class="dash__caption dash__stop-hint svelte-1tyszyy">${escape_html(t("dashboard.stop_hint"))}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div class="dash__tools svelte-1tyszyy"><div class="dash__tools-poll svelte-1tyszyy"><label class="dash__poll svelte-1tyszyy"><span>${escape_html(t("dashboard.poll_interval"))}</span> `);
			$$renderer.select({
				value: pollMs === null ? "auto" : String(pollMs),
				onchange: onPollChange,
				"data-testid": "dashboard-poll-select",
				class: ""
			}, ($$renderer) => {
				$$renderer.push(`<!--[-->`);
				const each_array = ensure_array_like(DASHBOARD_POLL_OPTIONS);
				for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
					let option = each_array[$$index];
					$$renderer.option({ value: option.value === null ? "auto" : String(option.value) }, ($$renderer) => {
						$$renderer.push(`${escape_html(t(option.labelKey, option.labelParams))}`);
					});
				}
				$$renderer.push(`<!--]-->`);
			}, "svelte-1tyszyy");
			$$renderer.push(`</label> <button class="btn btn--ghost" type="button"${attr("disabled", refreshing, true)}${attr("aria-busy", refreshing)}>${escape_html(t("dashboard.btn_refresh"))}</button></div> <div class="dash__tools-run svelte-1tyszyy">`);
			if (view().runState === "running") $$renderer.push(`<!--[0--><button class="btn btn--outline" type="button"${attr("disabled", controlBusy(), true)}${attr("aria-busy", false)}>${escape_html(t("dashboard.btn_pause"))}</button>`);
			else {
				$$renderer.push("<!--[-1-->");
				const noFoldersToStart = scanFolderCount === 0 && view().total === 0 && view().runState === "idle";
				$$renderer.push(`<button class="btn btn--outline" type="button"${attr("disabled", snapshot() === null || engineBlocked() || controlBusy() || view().runState === "stopping" || noFoldersToStart, true)}${attr("title", noFoldersToStart ? t("dashboard.start_no_folders_title") : void 0)}${attr("aria-busy", false)}>${escape_html(view().runState === "paused" ? t("dashboard.btn_resume") : view().runState === "stopping" ? t("dashboard.btn_stopping") : t("dashboard.btn_start"))}</button> `);
				if (noFoldersToStart) $$renderer.push(`<!--[0--><span class="dash__caption dash__tools-note svelte-1tyszyy">${escape_html(t("dashboard.start_no_folders_title"))}</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]-->`);
			}
			$$renderer.push(`<!--]--> <button class="btn btn--ghost dash__stop-btn svelte-1tyszyy" type="button"${attr("disabled", snapshot() === null || controlBusy() || view().runState === "idle" || view().runState === "stopping", true)}${attr("aria-busy", false)}>${escape_html(t("dashboard.btn_stop_all"))}</button></div></div></div></header> <section class="panel dash__queue svelte-1tyszyy"><h2 class="panel__title svelte-1tyszyy">${escape_html(t("dashboard.panel_queue"))}</h2> <div class="dash__tiles svelte-1tyszyy"><!--[-->`);
			const each_array_1 = ensure_array_like(tiles());
			for (let $$index_1 = 0, $$length = each_array_1.length; $$index_1 < $$length; $$index_1++) {
				let tile = each_array_1[$$index_1];
				if (tile.key === "failed" && tile.value > 0) {
					$$renderer.push(`<!--[0--><button type="button"${attr_class(`tile tile--${stringify(tile.key)} tile--action`, "svelte-1tyszyy", {
						"tile--alert": tile.alert,
						"tile--nonzero": tile.value > 0
					})} aria-controls="dashboard-failures"${attr("aria-expanded", failuresOpen)}${attr("title", t("dashboard.tile_failed_jump_title"))}${attr("data-testid", `dashboard-tile-${stringify(tile.key)}`)}>`);
					Icon($$renderer, {
						name: tile.icon,
						class: "tile__icon"
					});
					$$renderer.push(`<!----> <span class="tile__label svelte-1tyszyy">${escape_html(tile.label)}</span> <span${attr_class("tile__value svelte-1tyszyy", void 0, {
						"tile__value--compact": tile.value >= 1e5 && tile.value < 1e7,
						"tile__value--dense": tile.value >= 1e7
					})}${attr("title", formatNumber(tile.value))}>${escape_html(formatNumber(tile.value))}</span> <span class="tile__jump svelte-1tyszyy">${escape_html(t("dashboard.tile_failed_view_hint"))}</span></button>`);
				} else {
					$$renderer.push(`<!--[-1--><div${attr_class(`tile tile--${stringify(tile.key)}`, "svelte-1tyszyy", {
						"tile--alert": tile.alert,
						"tile--nonzero": tile.value > 0
					})}${attr("data-testid", `dashboard-tile-${stringify(tile.key)}`)}>`);
					Icon($$renderer, {
						name: tile.icon,
						class: "tile__icon"
					});
					$$renderer.push(`<!----> <span class="tile__label svelte-1tyszyy">${escape_html(tile.label)}</span> <span${attr_class("tile__value svelte-1tyszyy", void 0, {
						"tile__value--compact": tile.value >= 1e5 && tile.value < 1e7,
						"tile__value--dense": tile.value >= 1e7
					})}${attr("title", formatNumber(tile.value))}>${escape_html(formatNumber(tile.value))}</span></div>`);
				}
				$$renderer.push(`<!--]-->`);
			}
			$$renderer.push(`<!--]--></div> <div class="dash__queue-foot svelte-1tyszyy"><div class="dash__queue-reclaim svelte-1tyszyy"><span class="dash__queue-reclaim-label svelte-1tyszyy">${escape_html(t("dashboard.panel_reclaimable"))}</span> <strong class="dash__queue-reclaim-val num-unit svelte-1tyszyy" data-testid="dashboard-reclaimable">${escape_html(formatBytes(reclaimable))}</strong></div> <a class="panel__link svelte-1tyszyy" href="/">${escape_html(t("dashboard.goto_review"))}</a></div></section></div> <div id="dashboard-failures" class="svelte-1tyszyy">`);
			FailureAccordion($$renderer, {
				tasks: failedTasks,
				loading: failuresLoading,
				error: failuresError,
				retrying: retryingFailures,
				message: retryMessage,
				hasMore: failureHasMore,
				page: failedTasksLimit / FAILED_TASKS_LIMIT,
				onprevious: failedTasksLimit > FAILED_TASKS_LIMIT ? () => void loadPreviousFailures() : void 0,
				onmore: () => void loadMoreFailures(),
				onreload: () => void refreshFailedTasks().catch((err) => errorStore.reportError(err)),
				onretry: (tasks) => void retryFailures(tasks),
				failedCount: failedCount(),
				open: failuresOpen,
				ontoggle: () => void toggleFailures()
			});
			$$renderer.push(`<!----></div> `);
			if (folders.length > 0) {
				$$renderer.push(`<!--[0--><section class="panel folders svelte-1tyszyy" data-testid="dashboard-folders"><div class="folders__head svelte-1tyszyy"><h2 class="panel__title svelte-1tyszyy">${escape_html(t("dashboard.folders_title", { count: folders.length }))}</h2> <button class="chip-btn" type="button"${attr("disabled", addingFolder, true)}${attr("aria-busy", addingFolder)}>${escape_html(t("dashboard.folders_add"))}</button></div> `);
				if (folderActionMessage) $$renderer.push(`<!--[0--><p class="folders__empty svelte-1tyszyy" role="status">${escape_html(folderActionMessage)}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <dl class="folders__rows svelte-1tyszyy"><!--[-->`);
				const each_array_2 = ensure_array_like(folders);
				for (let $$index_2 = 0, $$length = each_array_2.length; $$index_2 < $$length; $$index_2++) {
					let folder = each_array_2[$$index_2];
					$$renderer.push(`<div class="folders__row svelte-1tyszyy"><dt class="folders__path svelte-1tyszyy" translate="no"${attr("title", folder.rootPath)}>${escape_html(folder.rootPath)}</dt> <dd class="folders__files num-unit svelte-1tyszyy">${escape_html(t("dashboard.count_items", { count: formatNumber(folder.filesSeen) }))}</dd> <dd class="folders__bytes num-unit svelte-1tyszyy">${escape_html(formatBytes(folder.bytesSeen))}</dd> <dd class="folders__seen svelte-1tyszyy">${escape_html((folder.lastScanAt > 0 ? formatRelativeActivity(folder.lastScanAt * 1e3, nowMs) : null) ?? "—")}</dd> <dd class="folders__actions svelte-1tyszyy"><button class="chip-btn" type="button"${attr("disabled", false, true)}${attr("aria-busy", rescanningFolder === folder.rootPath)}>${escape_html(t("dashboard.folders_rescan"))}</button></dd> `);
					if (totalFolderBytes() > 0) $$renderer.push(`<!--[0--><dd class="folders__bar svelte-1tyszyy" aria-hidden="true"><span class="folders__bar-fill svelte-1tyszyy"${attr_style("", { width: `${Math.max(2, Math.round(folder.bytesSeen / totalFolderBytes() * 100))}%` })}></span></dd>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></div>`);
				}
				$$renderer.push(`<!--]--></dl></section>`);
			} else if (scanFolderCount === 0) {
				$$renderer.push(`<!--[1--><section class="panel folders svelte-1tyszyy" data-testid="dashboard-folders-empty"><div class="folders__head svelte-1tyszyy"><h2 class="panel__title svelte-1tyszyy">${escape_html(t("dashboard.folders_title_empty"))}</h2> <button class="btn btn--emphasis" type="button"${attr("disabled", addingFolder, true)}${attr("aria-busy", addingFolder)}>${escape_html(t("dashboard.folders_add"))}</button></div> <p class="folders__empty svelte-1tyszyy">${escape_html(t("dashboard.folders_empty"))}</p> `);
				if (folderActionMessage) $$renderer.push(`<!--[0--><p class="folders__empty svelte-1tyszyy" role="status">${escape_html(folderActionMessage)}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></section>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div class="dash__grid svelte-1tyszyy"><section class="panel svelte-1tyszyy"><h2 class="panel__title svelte-1tyszyy">${escape_html(t("dashboard.panel_throughput"))}</h2><p${attr_class("panel__value svelte-1tyszyy", void 0, { "panel__value--text": true })} data-testid="dashboard-speed">${escape_html(speedText())}</p>`);
			ProgressSparkline($$renderer, {
				values: throughput,
				width: 480,
				height: 72,
				label: t("dashboard.sparkline_label")
			});
			$$renderer.push(`<!----></section> <section class="panel svelte-1tyszyy"><h2 class="panel__title svelte-1tyszyy">${escape_html(t("dashboard.panel_resources"))}</h2><dl class="panel__rows svelte-1tyszyy"><div class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.cpu"))}</dt><dd${attr_class("panel__mono svelte-1tyszyy", void 0, { "panel__idle": idle() && view().cpuPermille === 0 })}>${escape_html(formatNumber(view().cpuPermille / 10, {
				minimumFractionDigits: 1,
				maximumFractionDigits: 1
			}))}%</dd></div><div class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.memory"))}</dt><dd class="panel__mono num-unit svelte-1tyszyy">${escape_html(formatBytes(view().rssBytes))}</dd></div><div class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.last_activity"))}</dt><dd class="svelte-1tyszyy">${escape_html(activityText())}</dd></div>`);
			if (view().pendingBytes > 0) $$renderer.push(`<!--[0--><div class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.pending_bytes"))}</dt><dd class="panel__mono num-unit svelte-1tyszyy">${escape_html(formatBytes(view().pendingBytes))}</dd></div>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></dl></section> <section class="panel svelte-1tyszyy"><h2 class="panel__title svelte-1tyszyy">${escape_html(t("dashboard.panel_scan"))}</h2> <dl class="panel__rows svelte-1tyszyy"><div class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.scan_discovered"))}</dt><dd class="svelte-1tyszyy">${escape_html(t("dashboard.count_items", { count: formatNumber(view().scanDiscovered) }))}</dd></div> `);
			if (folders.length === 0) {
				$$renderer.push(`<!--[0--><!--[-->`);
				const each_array_3 = ensure_array_like(snapshot()?.roots ?? []);
				for (let $$index_3 = 0, $$length = each_array_3.length; $$index_3 < $$length; $$index_3++) {
					let root = each_array_3[$$index_3];
					$$renderer.push(`<div class="panel__root svelte-1tyszyy"${attr("title", root.root)}><dt translate="no" class="svelte-1tyszyy">${escape_html(root.root)}</dt> <dd class="svelte-1tyszyy">${escape_html(t("dashboard.scan_root_stats", {
						pending: formatNumber(root.pending),
						done: formatNumber(root.done),
						failed: formatNumber(root.failed)
					}))}</dd></div>`);
				}
				$$renderer.push(`<!--]-->`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (view().currentFiles.length > 0) $$renderer.push(`<!--[0--><div class="panel__row--current svelte-1tyszyy"${attr("title", view().currentFiles.join(", "))}><dt class="svelte-1tyszyy">${escape_html(t("dashboard.current_analyzing"))}</dt> <dd class="svelte-1tyszyy">${escape_html(t("dashboard.files_count", { count: view().currentFiles.length }))}</dd> <dd class="panel__current-files svelte-1tyszyy" translate="no" data-testid="dashboard-current-files">${escape_html(view().currentFiles.map((p) => fileName(p)).join(", "))}</dd></div>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.partial_outstanding"))}</dt><dd class="svelte-1tyszyy">${escape_html(t("dashboard.count_items", { count: formatNumber(view().partialOutstanding) }))}</dd></div><div class="panel__row--expandable svelte-1tyszyy"><dt class="panel__dt-toggle svelte-1tyszyy"><span>${escape_html(t("dashboard.partial_skipped"))}</span> `);
			if (skippedBreakdown()) $$renderer.push(`<!--[0--><button type="button" class="dash__breakdown-btn svelte-1tyszyy"${attr("aria-expanded", skippedBreakdownOpen)}${attr("title", t("dashboard.partial_skipped_details_aria"))}${attr("aria-label", `${t("dashboard.partial_skipped")} ${t("dashboard.partial_details_open")}`)} data-testid="partial-skipped-toggle">${escape_html(t("dashboard.partial_details_open"))}</button>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></dt> <dd class="svelte-1tyszyy">${escape_html(t("dashboard.count_items", { count: formatNumber(view().partialSkipped) }))}</dd> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div><div class="svelte-1tyszyy"><dt class="svelte-1tyszyy">${escape_html(t("dashboard.partial_failed"))}</dt><dd${attr_class("svelte-1tyszyy", void 0, { "panel__warn": view().partialFailed > 0 })}>${escape_html(t("dashboard.count_items", { count: formatNumber(view().partialFailed) }))}</dd></div></dl></section></div> `);
			if (LoadedMissingHoldsDialog()) {
				$$renderer.push("<!--[0-->");
				if (LoadedMissingHoldsDialog()) {
					$$renderer.push("<!--[-->");
					LoadedMissingHoldsDialog()($$renderer, {
						onresolved: () => void progressStore.refresh(),
						get open() {
							return missingHoldsOpen;
						},
						set open($$value) {
							missingHoldsOpen = $$value;
							$$settled = false;
						}
					});
					$$renderer.push("<!--]-->");
				} else {
					$$renderer.push("<!--[!-->");
					$$renderer.push("<!--]-->");
				}
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			RelocateSuggestionDialog($$renderer, {
				oldPath: suggestOldPath,
				newPath: suggestNewPath,
				matched: suggestMatched,
				sampled: suggestSampled,
				onyes: handleDashboardSuggestionYes,
				onno: () => void handleDashboardSuggestionNo(),
				get open() {
					return suggestOpen;
				},
				set open($$value) {
					suggestOpen = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----> `);
			RelocateFolderDialog($$renderer, {
				oldPath: relocateOldPath,
				initialNewPath: relocateInitialNewPath,
				onrelocated: (result) => void handleDashboardRelocated(result),
				get open() {
					return relocateOpen;
				},
				set open($$value) {
					relocateOpen = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----></section>`);
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
	});
}
export { _page as default };

//# sourceMappingURL=_page.svelte.js.map