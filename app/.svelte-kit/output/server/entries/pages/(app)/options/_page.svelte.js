import { a as ensure_array_like, f as attr, g as escape_html, i as derived, l as stringify, o as head, r as bind_props, s as props_id, t as attr_class } from "../../../../chunks/server2.js";
import { a as localeStore, b as formatBytes, g as normalizeError, o as t, r as formatNumber } from "../../../../chunks/i18n.js";
import { n as tick } from "../../../../chunks/index-server.js";
import { t as afterNavigate } from "../../../../chunks/navigation.js";
import "../../../../chunks/state.js";
import { B as runCommand, C as Icon, E as dataSource, T as delayedFlag, j as forceRescanDirectory, w as ModalDialog, z as rescanDirectory } from "../../../../chunks/progress.js";
import { a as defaultLogFilterStatus, c as removeScanFolder, i as addScanFolder, l as updateSettings, n as BEST_COPY_MODE_OPTIONS, r as CPU_THROTTLE_OPTIONS, s as loadSettings, t as settingsStore } from "../../../../chunks/settingsStore.svelte.js";
import { n as BackupsSection } from "../../../../chunks/shutdownStore.svelte.js";
import { t as progressStore } from "../../../../chunks/progressStore.svelte.js";
import { t as reviewBannerStore } from "../../../../chunks/reviewBannerStore.js";
import { n as RelocateFolderDialog, t as RelocateSuggestionDialog } from "../../../../chunks/RelocateSuggestionDialog.js";
import { t as lockStore } from "../../../../chunks/lockStore.svelte.js";
// src/lib/components/ConfirmDialog.svelte
function ConfirmDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const uid = props_id($$renderer);
		let { open = false, title, description, confirmLabel, destructive = false, acknowledge, onconfirm } = $$props;
		const titleId = `${uid}-title`;
		const descId = `${uid}-desc`;
		let acknowledged = false;
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			ModalDialog($$renderer, {
				titleId,
				descId,
				get open() {
					return open;
				},
				set open($$value) {
					open = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2${attr("id", titleId)} class="dlg__title">${escape_html(title)}</h2> <p${attr("id", descId)} class="dlg__desc">${escape_html(description)}</p> `);
					if (acknowledge) $$renderer.push(`<!--[0--><label class="dlg__ack"><input type="checkbox"${attr("checked", acknowledged, true)}/> ${escape_html(acknowledge)}</label>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <div class="dlg__actions"><button type="button" class="btn btn--outline" data-initial-focus="">${escape_html(t("common.cancel"))}</button> <button${attr_class(`btn ${destructive ? "btn--danger" : "btn--emphasis"}`)} type="button"${attr("disabled", acknowledge !== void 0 && true, true)}>${escape_html(confirmLabel)}</button></div>`);
				},
				$$slots: { default: true }
			});
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
		bind_props($$props, { open });
	});
}
// src/lib/components/options/OptionsSecuritySection.svelte
function OptionsSecuritySection($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { onstatus } = $$props;
		let lockNewPw = "";
		let lockConfirmPw = "";
		let lockPwBusy = false;
		function onIdleMinutesChange(e) {
			const v = Number(e.currentTarget.value);
			lockStore.setIdleMinutes(v);
		}
		let loggingOut = false;
		$$renderer.push(`<section class="opt-card" id="security"><div id="privacy"></div> <h2 tabindex="-1">${escape_html(t("options.privacy_title"))}</h2> <p class="opt-empty">${escape_html(t("options.privacy_sub_desc"))}</p> <label${attr_class("opt-toggle", void 0, { "opt-toggle--disabled": !lockStore.hasPassword })}><input type="checkbox" data-testid="lock-enabled"${attr("checked", lockStore.enabled, true)}${attr("disabled", !lockStore.hasPassword, true)}/> ${escape_html(t("options.privacy_enabled", { status: lockStore.enabled ? t("options.privacy_on") : t("options.privacy_off") }))} `);
		if (!lockStore.hasPassword) $$renderer.push(`<!--[0--><span class="opt-hint">${escape_html(t("options.privacy_set_password_first"))}</span>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></label> <div class="opt-field"><span>${escape_html(t("options.privacy_password_label"))}</span> <div class="opt-row"><label for="lock-new-password" class="sr-only">${escape_html(t("options.privacy_new_password"))}</label> <input id="lock-new-password" class="input lock-input svelte-1ppk5cw" type="password"${attr("placeholder", t("options.privacy_new_password"))}${attr("value", lockNewPw)} autocomplete="new-password" enterkeyhint="done"/> <label for="lock-confirm-password" class="sr-only">${escape_html(t("options.privacy_confirm_password"))}</label> <input id="lock-confirm-password" class="input lock-input svelte-1ppk5cw" type="password"${attr("placeholder", t("options.privacy_confirm_password"))}${attr("value", lockConfirmPw)} autocomplete="new-password" enterkeyhint="done"/></div> `);
		$$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--> <div class="opt-row"><button class="btn btn--outline" type="button"${attr("disabled", lockPwBusy, true)}${attr("aria-busy", lockPwBusy)}>${escape_html(t("options.privacy_set_btn"))}</button> `);
		if (lockStore.hasPassword) $$renderer.push(`<!--[0--><button class="btn btn--ghost" type="button">${escape_html(t("options.privacy_clear_btn"))}</button>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></div></div> <label class="opt-field opt-field--inline"><span class="opt-field__copy"><strong>${escape_html(t("options.privacy_idle_select"))}</strong></span> `);
		$$renderer.select({
			class: "input",
			"data-testid": "lock-idle-minutes",
			value: lockStore.idleMinutes,
			onchange: onIdleMinutesChange,
			disabled: !lockStore.enabled
		}, ($$renderer) => {
			$$renderer.option({ value: 0 }, ($$renderer) => {
				$$renderer.push(`${escape_html(t("options.privacy_idle_off"))}`);
			});
			$$renderer.option({ value: 1 }, ($$renderer) => {
				$$renderer.push(`${escape_html(t("options.privacy_idle_1m"))}`);
			});
			$$renderer.option({ value: 5 }, ($$renderer) => {
				$$renderer.push(`${escape_html(t("options.privacy_idle_5m"))}`);
			});
			$$renderer.option({ value: 15 }, ($$renderer) => {
				$$renderer.push(`${escape_html(t("options.privacy_idle_15m"))}`);
			});
		});
		$$renderer.push(`</label> <label${attr_class("opt-toggle", void 0, { "opt-toggle--disabled": !lockStore.enabled })}><input type="checkbox" data-testid="lock-on-blur"${attr("checked", lockStore.lockOnBlur, true)}${attr("disabled", !lockStore.enabled, true)}/> ${escape_html(t("options.privacy_blur_label"))}</label> `);
		if (lockStore.enabled) $$renderer.push(`<!--[0--><div class="opt-row"><button class="btn btn--outline" type="button" data-testid="lock-now">${escape_html(t("options.privacy_lock_now"))}</button></div>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--> <p class="opt-disclaimer">${escape_html(t("options.privacy_notice"))}</p> <div class="opt-subcard" id="auth"><h3 class="opt-subcard__title" tabindex="-1">${escape_html(t("options.auth_title"))}</h3> <p class="opt-empty">${escape_html(t("options.auth_desc"))}</p> <div class="opt-row"><button class="btn btn--outline" type="button" data-testid="logout-button"${attr("disabled", loggingOut, true)}${attr("aria-busy", loggingOut)}>${escape_html(t("options.auth_logout"))}</button></div> `);
		$$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></div></section>`);
	});
}
// src/lib/components/options/OptionsInfoSection.svelte
function OptionsInfoSection($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { learnedAnalysisEnabled, logLevel = void 0, logFilter = void 0, onloglevelsaved } = $$props;
		const effectiveLogLevel = derived(() => logLevel ?? logFilter.defaultLevel);
		const expectedLogLevel = derived(() => logLevel ?? logFilter.envDefaultLevel ?? "info");
		let learnedCleanupOpen = false;
		let learnedCleanupBusy = false;
		let learnedCleanupMessage = "";
		let learnedCleanupError = false;
		async function handleClearLearnedEmbeddings() {
			if (learnedCleanupBusy || learnedAnalysisEnabled) return;
			learnedCleanupBusy = true;
			learnedCleanupMessage = "";
			learnedCleanupError = false;
			try {
				const count = await dataSource.clearLearnedEmbeddings();
				learnedCleanupMessage = t("options.learned_cleanup_success", { count: formatNumber(count) });
			} catch (err) {
				learnedCleanupError = true;
				learnedCleanupMessage = t("options.learned_cleanup_failed", { error: normalizeError(err).message });
			} finally {
				learnedCleanupBusy = false;
			}
		}
		function getArtifactBlockReason(reason) {
			switch (reason) {
				case "current_reference": return t("options.artifact_reason_current_reference");
				case "recovery_reference": return t("options.artifact_reason_recovery_reference");
				case "unverified_current_database": return t("options.artifact_reason_unverified_current_db");
				case "changed_or_missing_evidence": return t("options.artifact_reason_changed_or_missing");
				case "unverified_legacy_artifact": return t("options.artifact_reason_unverified_legacy");
				default: return t("options.artifacts_cannot_clean");
			}
		}
		function getArtifactKindLabel(kind) {
			switch (kind) {
				case "backup": return t("options.artifact_kind_backup");
				case "original_archive": return t("options.artifact_kind_archive");
				default: return t("options.artifact_kind_unverified");
			}
		}
		let artifacts = [];
		let artifactSelection = [];
		let artifactBusy = false;
		const cleanableArtifacts = derived(() => artifacts.filter((a) => a.cleanupAllowed));
		const allCleanableSelected = derived(() => cleanableArtifacts().length > 0 && cleanableArtifacts().every((a) => artifactSelection.includes(a.artifactId)));
		function logLevelLabel(level) {
			switch (level) {
				case "error": return t("options.diag_verb_error");
				case "warn": return t("options.diag_verb_warn");
				case "info": return t("options.diag_verb_info");
				case "debug": return t("options.diag_verb_debug");
				case "trace": return t("options.diag_verb_trace");
				case "off": return t("options.diag_verb_off");
			}
		}
		let diagMessage = "";
		let diagError = false;
		let diagBusy = false;
		let logPending = 0;
		let logChangeId = 0;
		async function onLogLevelChange(e) {
			const select = e.currentTarget;
			await saveLogLevel(select.value, select);
		}
		async function saveLogLevel(nextLevel, select) {
			const requestId = ++logChangeId;
			let previous = {
				level: logLevel,
				filter: logFilter
			};
			logPending += 1;
			diagError = false;
			diagMessage = "";
			try {
				const saved = await updateSettings((fresh) => {
					previous = {
						level: fresh.logLevel,
						filter: fresh.logFilter
					};
					return {
						...fresh,
						logLevel: nextLevel
					};
				});
				if (requestId !== logChangeId) return;
				logLevel = saved.logLevel;
				logFilter = saved.logFilter;
				settingsStore.update({
					...settingsStore.current,
					logLevel: saved.logLevel,
					logFilter: saved.logFilter
				});
				onloglevelsaved?.(saved.logLevel, saved.logFilter);
				diagMessage = t("options.diag_level_applied", { detail: logLevelLabel(saved.logFilter.defaultLevel) });
			} catch (err) {
				if (requestId !== logChangeId) return;
				logLevel = previous.level;
				logFilter = previous.filter;
				settingsStore.update({
					...settingsStore.current,
					logLevel,
					logFilter
				});
				if (select) select.value = logLevel ?? logFilter.defaultLevel;
				diagError = true;
				diagMessage = t("options.diag_level_failed", { error: normalizeError(err).message });
			} finally {
				logPending -= 1;
			}
		}
		let noticesLoading = false;
		const showNoticesLoading = delayedFlag(() => noticesLoading);
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			$$renderer.push(`<section class="opt-card" id="info"><h2 tabindex="-1">${escape_html(t("options.nav_info"))}</h2> <div class="opt-subcard svelte-snq35y" id="learned" data-testid="learned-cleanup-card"><div class="svelte-snq35y"><h3 class="opt-subcard__title" tabindex="-1">${escape_html(t("options.learned_cleanup_title"))}</h3> <p class="opt-empty">${escape_html(t("options.learned_cleanup_desc"))}</p></div> <div class="opt-row svelte-snq35y"><button class="btn btn--outline" type="button" data-testid="learned-cleanup-btn"${attr("disabled", learnedCleanupBusy || learnedAnalysisEnabled, true)}>${escape_html(t("options.learned_cleanup_btn"))}</button></div> `);
			if (learnedAnalysisEnabled) $$renderer.push(`<!--[0--><p class="opt-empty" data-testid="learned-cleanup-blocked">${escape_html(t("options.learned_cleanup_blocked"))}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (learnedCleanupMessage) $$renderer.push(`<!--[0--><p${attr_class("opt-empty opt-mono-note", void 0, { "opt-error": learnedCleanupError })}${attr("role", learnedCleanupError ? "alert" : "status")} data-testid="learned-cleanup-message">${escape_html(learnedCleanupMessage)}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> `);
			ConfirmDialog($$renderer, {
				title: t("options.learned_cleanup_title"),
				description: t("options.learned_cleanup_confirm"),
				confirmLabel: t("options.learned_cleanup_btn"),
				destructive: true,
				onconfirm: handleClearLearnedEmbeddings,
				get open() {
					return learnedCleanupOpen;
				},
				set open($$value) {
					learnedCleanupOpen = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----> <div class="opt-subcard svelte-snq35y" id="operation-artifacts"><h3 class="opt-subcard__title" tabindex="-1">${escape_html(t("options.artifacts_title"))}</h3> <p class="opt-empty">${escape_html(t("options.artifacts_desc"))}</p> `);
			if (artifacts.length === 0) $$renderer.push(`<!--[0--><p class="opt-empty" data-testid="artifacts-empty">${escape_html(t("options.artifacts_empty"))}</p>`);
			else {
				$$renderer.push("<!--[-1-->");
				if (cleanableArtifacts().length > 0) $$renderer.push(`<!--[0--><div class="opt-row svelte-snq35y"><label class="opt-toggle"><input type="checkbox"${attr("checked", allCleanableSelected(), true)}${attr("disabled", artifactBusy, true)}/> <span class="opt-mono-note">${escape_html(t("options.artifacts_select_all", { count: cleanableArtifacts().length }))}</span></label></div>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <ul class="artifact-list svelte-snq35y" data-testid="artifact-list"><!--[-->`);
				const each_array = ensure_array_like(artifacts);
				for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
					let artifact = each_array[$$index];
					$$renderer.push(`<li><label class="svelte-snq35y"><input type="checkbox"${attr("value", artifact.artifactId)}${attr("checked", (artifactSelection ?? []).includes(artifact.artifactId), true)}${attr("disabled", !artifact.cleanupAllowed || artifactBusy, true)}/> <span class="svelte-snq35y">${escape_html(getArtifactKindLabel(artifact.kind))}</span> <span class="artifact-size num-unit svelte-snq35y">${escape_html(formatBytes(artifact.sizeBytes))}</span> `);
					if (!artifact.cleanupAllowed) $$renderer.push(`<!--[0--><span class="artifact-blocked svelte-snq35y">${escape_html(getArtifactBlockReason(artifact.blockedReason))}</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></label></li>`);
				}
				$$renderer.push(`<!--]--></ul>`);
			}
			$$renderer.push(`<!--]--> <div class="opt-row svelte-snq35y"><button class="btn btn--outline" type="button" data-testid="artifact-preview"${attr("disabled", artifactSelection.length === 0 || artifactBusy, true)}>${escape_html(t("options.artifacts_preview_btn"))}</button> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> <div class="opt-subcard svelte-snq35y" id="diagnostics"><h3 class="opt-subcard__title" tabindex="-1">${escape_html(t("options.diag_title"))}</h3> <p class="opt-empty">${escape_html(t("options.diag_desc"))}</p> <label class="opt-field opt-field--inline"><span class="opt-field__copy"><strong>${escape_html(t("options.diag_verbosity"))}</strong></span> `);
			$$renderer.select({
				class: "input",
				"data-testid": "log-level",
				value: effectiveLogLevel(),
				"aria-busy": logPending > 0,
				onchange: onLogLevelChange
			}, ($$renderer) => {
				if (effectiveLogLevel() === "off") {
					$$renderer.push("<!--[0-->");
					$$renderer.option({
						value: "off",
						disabled: true
					}, ($$renderer) => {
						$$renderer.push(`${escape_html(t("options.diag_verb_off"))}`);
					});
				} else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]-->`);
				$$renderer.option({ value: "error" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.diag_verb_error"))}`);
				});
				$$renderer.option({ value: "warn" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.diag_verb_warn"))}`);
				});
				$$renderer.option({ value: "info" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.diag_verb_info"))}`);
				});
				$$renderer.option({ value: "debug" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.diag_verb_debug"))}`);
				});
				$$renderer.option({ value: "trace" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.diag_verb_trace"))}`);
				});
			});
			$$renderer.push(`</label> <div class="opt-empty opt-mono-note svelte-snq35y" data-testid="log-filter-status">`);
			if (logFilter.defaultLevel !== expectedLogLevel()) $$renderer.push(`<!--[0--><p class="opt-warning" role="status" data-testid="log-level-mismatch">${escape_html(t("options.diag_filter_mismatch", {
				saved: logLevelLabel(expectedLogLevel()),
				applied: logLevelLabel(logFilter.defaultLevel)
			}))}</p> <button class="btn btn--ghost" type="button"${attr("disabled", logPending > 0, true)}>${escape_html(t("options.diag_level_reapply"))}</button>`);
			else if (logLevel !== null) {
				$$renderer.push("<!--[1-->");
				if (logFilter.envDefaultLevel !== null && logFilter.envDefaultLevel !== logLevel) $$renderer.push(`<!--[0--><p>${escape_html(t("options.diag_filter_saved_overrides_env", {
					level: logLevelLabel(logLevel),
					envLevel: logLevelLabel(logFilter.envDefaultLevel)
				}))}</p>`);
				else $$renderer.push(`<!--[-1--><p>${escape_html(t("options.diag_filter_saved", { level: logLevelLabel(logLevel) }))}</p>`);
				$$renderer.push(`<!--]-->`);
			} else if (logFilter.envDefaultLevel !== null) $$renderer.push(`<!--[2--><p>${escape_html(t("options.diag_filter_env_default", { level: logLevelLabel(logFilter.defaultLevel) }))}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (logFilter.hasOperatorDirectives) $$renderer.push(`<!--[0--><p>${escape_html(t("options.diag_filter_operator_directives"))}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> <div class="opt-row svelte-snq35y"><button class="btn btn--outline" type="button" data-testid="export-diagnostics"${attr("disabled", diagBusy, true)}${attr("aria-busy", diagBusy)}>${escape_html(t("options.diag_export_btn"))}</button> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> `);
			if (diagMessage) $$renderer.push(`<!--[0--><p${attr_class("opt-empty", void 0, { "opt-error": diagError })}${attr("role", diagError ? "alert" : "status")}${attr("aria-live", diagError ? "assertive" : "polite")} data-testid="diag-status">${escape_html(diagMessage)}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> <div class="opt-subcard" id="licenses"><h3 class="opt-subcard__title" tabindex="-1">${escape_html(t("options.licenses_title"))}</h3> <p class="opt-empty opt-mono-note">${escape_html(t("options.licenses_app_version", { version: "0.6.9" }))}</p> <p class="opt-disclaimer">${escape_html(t("options.licenses_desc"))}</p> <details class="lic-full svelte-snq35y"><summary class="svelte-snq35y">${escape_html(t("options.licenses_summary"))}</summary> `);
			if (showNoticesLoading.current) $$renderer.push(`<!--[0--><p class="opt-empty" role="status">${escape_html(t("options.licenses_loading"))}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></details></div></section>`);
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
		bind_props($$props, {
			logLevel,
			logFilter
		});
	});
}
// src/routes/(app)/options/+page.svelte
function _page($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let folders = [];
		let newFolder = "";
		let excludePattern = "";
		let excludes = [];
		let autoIndex = true;
		let startOnBoot = false;
		let cpuThrottle = "balanced";
		let bestCopyMode = "archival";
		let folderMatchMode = "all";
		let workerCount = null;
		let cpuCores = 1;
		let learnedAnalysisEnabled = false;
		let decodeFileBudgetMinutes = 5;
		let indexingEnabled = true;
		let hwaccelDecode = false;
		let gpuInference = false;
		let hwaccelDevice = null;
		let hwaccelDevices = [];
		let logLevel = null;
		let logFilter = defaultLogFilterStatus();
		let loaded = false;
		let loadFailed = false;
		const showLoading = delayedFlag(() => !loaded && !loadFailed);
		const SAVE_STATUS_DISMISS_MS = 3500;
		let saveState = "idle";
		let saveNotice = "";
		let saveError = "";
		let saveDismissTimer = null;
		let pendingSaveCount = 0;
		const saving = derived(() => pendingSaveCount > 0);
		let saveGeneration = 0;
		let persistRequestId = 0;
		let settingsLoadGen = 0;
		let rescanBusy = false;
		let rescanMessage = "";
		const isPrecisePaused = derived(() => progressStore.snapshot?.precisePaused ?? false);
		let pauseBusy = false;
		const precisePending = derived(() => progressStore.snapshot?.precisePending ?? 0);
		const preciseDone = derived(() => progressStore.snapshot?.preciseDone ?? 0);
		const preciseFailed = derived(() => progressStore.snapshot?.preciseFailed ?? 0);
		const preciseTotal = derived(() => preciseDone() + precisePending() + preciseFailed());
		const precisePhase = derived(() => progressStore.snapshot?.precisePhase ?? "idle");
		const preciseUnavailableReason = derived(() => progressStore.snapshot?.preciseUnavailableReason ?? null);
		const gpuInferenceFallbackReason = derived(() => progressStore.snapshot?.gpuInferenceFallbackReason ?? null);
		let confirmedSettings = null;
		const fieldPersistGen = /* @__PURE__ */ new Map();
		function applyField(field, settings) {
			switch (field) {
				case "scanFolders":
					folders = settings.scanFolders;
					break;
				case "excludeRules":
					excludes = settings.excludeRules;
					break;
				case "autoIndex":
					autoIndex = settings.autoIndex;
					break;
				case "runOnBoot":
					startOnBoot = settings.runOnBoot;
					break;
				case "cpuThrottle":
					cpuThrottle = settings.cpuThrottle;
					break;
				case "bestCopyMode":
					bestCopyMode = settings.bestCopyMode;
					break;
				case "folderMatchMode":
					folderMatchMode = settings.folderMatchMode;
					break;
				case "workerCount":
					workerCount = settings.workerCount;
					break;
				case "cpuCores":
					cpuCores = settings.cpuCores;
					break;
				case "learnedAnalysisEnabled":
					learnedAnalysisEnabled = settings.learnedAnalysisEnabled;
					break;
				case "decodeFileBudgetMinutes":
					decodeFileBudgetMinutes = settings.decodeFileBudgetMinutes;
					break;
				case "indexingEnabled":
					indexingEnabled = settings.indexingEnabled;
					break;
				case "hwaccelDecode":
					hwaccelDecode = settings.hwaccelDecode;
					break;
				case "gpuInference":
					gpuInference = settings.gpuInference;
					break;
				case "hwaccelDevice":
					hwaccelDevice = settings.hwaccelDevice;
					break;
				case "logLevel":
					logLevel = settings.logLevel;
					break;
				case "logFilter": logFilter = settings.logFilter;
			}
		}
		function applyLocal(settings) {
			folders = settings.scanFolders;
			excludes = settings.excludeRules;
			autoIndex = settings.autoIndex;
			startOnBoot = settings.runOnBoot;
			cpuThrottle = settings.cpuThrottle;
			bestCopyMode = settings.bestCopyMode;
			folderMatchMode = settings.folderMatchMode;
			workerCount = settings.workerCount;
			cpuCores = settings.cpuCores;
			learnedAnalysisEnabled = settings.learnedAnalysisEnabled;
			decodeFileBudgetMinutes = settings.decodeFileBudgetMinutes;
			indexingEnabled = settings.indexingEnabled;
			hwaccelDecode = settings.hwaccelDecode;
			gpuInference = settings.gpuInference;
			hwaccelDevice = settings.hwaccelDevice;
			logLevel = settings.logLevel;
			logFilter = settings.logFilter;
		}
		function apply(settings) {
			fieldPersistGen.clear();
			confirmedSettings = settings;
			settingsStore.update(settings);
			applyLocal(settings);
		}
		function current() {
			return {
				scanFolders: folders,
				excludeRules: excludes,
				autoIndex,
				runOnBoot: startOnBoot,
				cpuThrottle,
				bestCopyMode,
				folderMatchMode,
				workerCount,
				cpuCores,
				learnedAnalysisEnabled,
				decodeFileBudgetMinutes,
				indexingEnabled,
				hwaccelDecode,
				gpuInference,
				hwaccelDevice,
				logLevel,
				logFilter
			};
		}
		async function reloadSettings() {
			const gen = ++settingsLoadGen;
			loaded = false;
			loadFailed = false;
			try {
				const next = await loadSettings();
				if (!mounted || gen !== settingsLoadGen) return;
				apply(next);
				clearSaveDismissTimer();
				saveState = "idle";
				saveNotice = "";
				saveError = "";
			} catch (err) {
				if (!mounted || gen !== settingsLoadGen) return;
				loadFailed = true;
				clearSaveDismissTimer();
				saveState = "error";
				saveNotice = "";
				saveError = t("options.load_error", { error: normalizeError(err).message });
				applyLocal(confirmedSettings ?? settingsStore.current);
			} finally {
				if (mounted && gen === settingsLoadGen) loaded = true;
			}
		}
		let mounted = true;
		function clearSaveDismissTimer() {
			if (saveDismissTimer !== null) {
				clearTimeout(saveDismissTimer);
				saveDismissTimer = null;
			}
		}
		function scheduleSaveDismiss() {
			clearSaveDismissTimer();
			saveDismissTimer = setTimeout(() => {
				saveDismissTimer = null;
				if (saveState === "saved" && pendingSaveCount === 0) {
					saveState = "idle";
					saveNotice = "";
				}
			}, SAVE_STATUS_DISMISS_MS);
		}
		function beginSave() {
			clearSaveDismissTimer();
			pendingSaveCount += 1;
			saveState = "saving";
			saveNotice = "";
			saveError = "";
			return ++saveGeneration;
		}
		function finishSaveSuccess(gen) {
			pendingSaveCount = Math.max(0, pendingSaveCount - 1);
			if (pendingSaveCount === 0 && gen === saveGeneration) {
				saveState = "saved";
				scheduleSaveDismiss();
			}
		}
		function finishSaveError(gen, message) {
			clearSaveDismissTimer();
			pendingSaveCount = Math.max(0, pendingSaveCount - 1);
			saveState = "error";
			saveError = message;
			if (gen === saveGeneration) saveNotice = "";
		}
		async function persist(field) {
			if (!loaded || loadFailed) return;
			const requestId = ++persistRequestId;
			fieldPersistGen.set(field, requestId);
			const value = current()[field];
			const gen = beginSave();
			try {
				const saved = await updateSettings((fresh) => ({
					...fresh,
					[field]: value
				}));
				confirmedSettings = saved;
				settingsStore.update(saved);
				if (fieldPersistGen.get(field) === requestId) {
					fieldPersistGen.delete(field);
					applyField(field, saved);
				}
				cpuCores = saved.cpuCores;
				finishSaveSuccess(gen);
			} catch (err) {
				if (fieldPersistGen.get(field) === requestId) {
					fieldPersistGen.delete(field);
					if (confirmedSettings !== null) applyField(field, confirmedSettings);
				}
				finishSaveError(gen, t("options.save_error", { error: normalizeError(err).message }));
			}
		}
		let checkingSuggestion = false;
		let suggestOpen = false;
		let suggestOldPath = "";
		let suggestNewPath = "";
		let suggestMatched = 0;
		let suggestSampled = 0;
		async function commitAddFolderPath(path) {
			if (resettingLibrary || !path.trim()) return false;
			const gen = beginSave();
			try {
				const saved = await addScanFolder(path);
				folders = saved.scanFolders;
				confirmedSettings = saved;
				settingsStore.update(saved);
				loadFailed = false;
				rescanMessage = t("options.folder_added_notice");
				finishSaveSuccess(gen);
				return true;
			} catch (err) {
				finishSaveError(gen, t("options.save_error", { error: normalizeError(err).message }));
				return false;
			}
		}
		function handleSuggestionYes() {
			relocateTarget = suggestOldPath;
			relocateInitialNewPath = suggestNewPath;
			relocateOpen = true;
		}
		async function handleSuggestionNo() {
			const target = suggestNewPath;
			if (await commitAddFolderPath(target)) {
				if (newFolder.trim() === target) newFolder = "";
			}
		}
		let removeOpen = false;
		let removeTarget = "";
		let relocateOpen = false;
		let relocateTarget = "";
		let relocateInitialNewPath = "";
		async function handleFolderRelocated(result) {
			if (newFolder.trim() === result.newPath) newFolder = "";
			const gen = ++settingsLoadGen;
			try {
				const next = await loadSettings();
				if (gen !== settingsLoadGen) return;
				apply(next);
				loadFailed = false;
				const count = formatNumber(result.files);
				rescanMessage = t("options.relocate_applied_notice", { count });
				reportSavedNotice(t("options.relocate_saved_pill", { count }));
			} catch (err) {
				if (gen !== settingsLoadGen) return;
				saveState = "error";
				saveNotice = "";
				saveError = t("options.load_error", { error: normalizeError(err).message });
			}
		}
		async function removeFolder(path) {
			if (resettingLibrary || !folders.includes(path)) return;
			const gen = beginSave();
			try {
				const saved = await removeScanFolder(path);
				folders = saved.scanFolders;
				confirmedSettings = saved;
				settingsStore.update(saved);
				loadFailed = false;
				finishSaveSuccess(gen);
			} catch (err) {
				finishSaveError(gen, t("options.save_error", { error: normalizeError(err).message }));
			}
		}
		let forceRescanTargets = [];
		let forceRescanOpen = false;
		async function runRescan(targets, force) {
			if (rescanBusy || saving() || loadFailed || targets.length === 0) return;
			rescanBusy = true;
			rescanMessage = t("options.rescan_requesting");
			const failures = [];
			let accepted = 0;
			try {
				for (const path of targets) {
					if (!folders.includes(path)) continue;
					try {
						await (force ? forceRescanDirectory(path) : rescanDirectory(path));
						accepted += 1;
					} catch (err) {
						failures.push(`${path}: ${normalizeError(err).message}`);
					}
				}
				rescanMessage = t("options.rescan_accepted", { accepted });
				if (failures.length > 0) rescanMessage += t("options.rescan_failures", { errors: failures.join(" / ") });
			} finally {
				rescanBusy = false;
			}
		}
		function onHwaccelDeviceChange(e) {
			const value = e.currentTarget.value;
			hwaccelDevice = value === "" ? null : value;
			persist("hwaccelDevice");
		}
		let resettingLibrary = false;
		let resetOpen = false;
		async function resetLibraryFromOptions() {
			if (resettingLibrary || rescanBusy || saving()) return;
			resettingLibrary = true;
			let paused = false;
			try {
				await progressStore.pause();
				paused = true;
				await runCommand("reset");
				progressStore.clearSnapshot();
				reviewBannerStore.reset();
				await reloadSettings();
				rescanMessage = t("options.reset_done");
			} catch (err) {
				saveState = "error";
				saveError = t("options.reset_error", { error: normalizeError(err).message });
			} finally {
				if (paused) await progressStore.resume();
				resettingLibrary = false;
			}
		}
		function reportSavedNotice(message) {
			saveState = "saved";
			saveError = "";
			saveNotice = message;
			scheduleSaveDismiss();
		}
		const DEFAULT_SECTION = "library";
		const SETTINGS_SECTIONS = [
			{
				id: "library",
				key: "options.nav_library"
			},
			{
				id: "scan",
				key: "options.nav_scan"
			},
			{
				id: "performance",
				key: "options.nav_performance"
			},
			{
				id: "general",
				key: "options.nav_general"
			},
			{
				id: "security",
				key: "options.nav_security"
			},
			{
				id: "info",
				key: "options.nav_info"
			}
		];
		const SECTION_ALIASES = {
			folders: "library",
			exclusions: "library",
			"folder-match": "library",
			backups: "library",
			presets: "scan",
			kinds: "scan",
			"best-copy": "scan",
			language: "general",
			background: "general",
			privacy: "security",
			auth: "security",
			learned: "info",
			"operation-artifacts": "info",
			diagnostics: "info",
			licenses: "info"
		};
		function isSectionId(id) {
			return SETTINGS_SECTIONS.some((s) => s.id === id);
		}
		function resolveSectionFromHash(hash) {
			const id = hash.replace(/^#/, "");
			if (!id) return null;
			if (isSectionId(id)) return id;
			return SECTION_ALIASES[id] ?? null;
		}
		function initialSectionFromLocation() {
			if (typeof window === "undefined") return DEFAULT_SECTION;
			return resolveSectionFromHash(window.location.hash) ?? DEFAULT_SECTION;
		}
		let activeSection = initialSectionFromLocation();
		let isHorizontalTabs = false;
		let pendingSelfHash = null;
		const activeSectionMeta = derived(() => SETTINGS_SECTIONS.find((s) => s.id === activeSection) ?? SETTINGS_SECTIONS[0]);
		function getTabButton(id) {
			return null;
		}
		function scrollTabIntoView(id) {
			getTabButton(id)?.scrollIntoView?.({
				block: "nearest",
				inline: "nearest"
			});
		}
		function focusDeepLinkTarget(target) {
			(target.querySelector("h2, h3") ?? target.closest("section")?.querySelector("h2") ?? null)?.focus?.({ preventScroll: true });
		}
		async function syncFromHash(hash, options = {}) {
			const { focusTarget = false } = options;
			const rawId = hash.replace(/^#/, "");
			const nextSection = resolveSectionFromHash(hash) ?? DEFAULT_SECTION;
			activeSection = nextSection;
			await /* @__PURE__ */ tick();
			scrollTabIntoView(nextSection);
			if (!rawId) return;
			const scrollAndFocus = () => {
				const target = document.getElementById(rawId);
				if (!target) return;
				if (isSectionId(rawId));
				else {
					target.scrollIntoView?.({ block: "start" });
					if (focusTarget) focusDeepLinkTarget(target);
				}
			};
			if (typeof requestAnimationFrame !== "undefined") requestAnimationFrame(scrollAndFocus);
			else scrollAndFocus();
		}
		afterNavigate((navigation) => {
			const nextHash = navigation.to?.url.hash ?? (typeof window !== "undefined" ? window.location.hash : "");
			if (navigation.type === "goto" && pendingSelfHash !== null && nextHash === pendingSelfHash) {
				pendingSelfHash = null;
				return;
			}
			pendingSelfHash = null;
			syncFromHash(nextHash, { focusTarget: nextHash.replace(/^#/, "").length > 0 && (navigation.type === "link" || navigation.type === "goto" || navigation.type === "enter") });
		});
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			head("12nj100", $$renderer, ($$renderer) => {
				$$renderer.title(($$renderer) => {
					$$renderer.push(`<title>${escape_html(t(activeSectionMeta().key))} · ${escape_html(t("nav.options"))} · dupesift</title>`);
				});
			});
			$$renderer.push(`<div class="options svelte-12nj100"><header class="options__header svelte-12nj100"><div class="svelte-12nj100"><h1 class="page-title">${escape_html(t("options.title"))}</h1> <p class="options__subtitle svelte-12nj100">${escape_html(t("options.subtitle"))}</p></div></header> <div${attr_class("options__save-status svelte-12nj100", void 0, { "options__save-status--idle": saveState === "idle" })}${attr("role", saveState === "error" ? "alert" : "status")}${attr("aria-live", saveState === "error" ? "assertive" : "polite")} aria-atomic="true">`);
			if (saveState !== "idle") {
				$$renderer.push(`<!--[0--><div${attr_class("options__save-pill svelte-12nj100", void 0, { "options__save-pill--error": saveState === "error" })}><span class="options__save-dot svelte-12nj100" aria-hidden="true"></span> `);
				if (saveState === "saving") $$renderer.push(`<!--[0--><span data-testid="save-status" class="svelte-12nj100">${escape_html(t("options.saving"))}</span>`);
				else if (saveState === "saved") $$renderer.push(`<!--[1--><span data-testid="save-status" class="svelte-12nj100">${escape_html(saveNotice || t("options.saved_default"))}</span>`);
				else if (saveState === "error") $$renderer.push(`<!--[2--><span data-testid="save-status" class="svelte-12nj100">${escape_html(saveError)}</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> <div class="settings-layout svelte-12nj100"><div class="settings-nav-wrap svelte-12nj100"><div${attr_class("settings-nav svelte-12nj100", void 0, {
				"settings-nav--more-start": isHorizontalTabs,
				"settings-nav--more-end": isHorizontalTabs
			})} role="tablist"${attr("aria-label", t("options.nav_label"))}${attr("aria-orientation", "vertical")}><!--[-->`);
			const each_array = ensure_array_like(SETTINGS_SECTIONS);
			for (let idx = 0, $$length = each_array.length; idx < $$length; idx++) {
				let sec = each_array[idx];
				$$renderer.push(`<button type="button" role="tab"${attr("id", `tab-${stringify(sec.id)}`)} class="settings-nav__tab svelte-12nj100"${attr("aria-selected", activeSection === sec.id)}${attr("tabindex", activeSection === sec.id ? 0 : -1)}>${escape_html(t(sec.key))}</button>`);
			}
			$$renderer.push(`<!--]--></div></div> <div class="options__content svelte-12nj100"${attr("aria-busy", !loaded)}>`);
			if (loadFailed) $$renderer.push(`<!--[0--><div class="opt-card opt-card--error svelte-12nj100" role="alert"><p class="opt-error">${escape_html(saveError)}</p> <button class="btn btn--outline" type="button">${escape_html(t("options.reload"))}</button></div>`);
			else if (!loaded && showLoading.current) $$renderer.push(`<!--[1--><div class="opt-card" role="status">${escape_html(t("options.loading"))}</div>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div${attr_class("options__cards svelte-12nj100", void 0, {
				"options__cards--loading": !loaded && !loadFailed,
				"options__cards--disabled": loadFailed
			})}${attr("inert", !loaded || loadFailed, true)}><div class="options__panel svelte-12nj100" role="tabpanel" id="panel-library" aria-labelledby="tab-library" data-settings-panel="library"${attr("hidden", activeSection !== "library" ? "until-found" : void 0)}><section class="opt-card" id="library"><div id="folders"></div> <h2 tabindex="-1">${escape_html(t("options.folders_title"))}</h2> <div class="opt-row"><label for="new-folder-input" class="sr-only">${escape_html(t("options.folder_placeholder"))}</label> <input id="new-folder-input" class="input" type="text" spellcheck="false" autocomplete="off" autocorrect="off" autocapitalize="none" enterkeyhint="done"${attr("value", newFolder)}${attr("placeholder", t("options.folder_placeholder"))}/> <button class="btn btn--outline" type="button"${attr("disabled", resettingLibrary || checkingSuggestion, true)}>${escape_html(t("options.browse_btn"))}</button> <button class="btn btn--outline btn--add" type="button"${attr("disabled", resettingLibrary || checkingSuggestion, true)}${attr("aria-busy", checkingSuggestion)}>${escape_html(t("options.add_btn"))}</button></div> `);
			if (folders.length === 0) $$renderer.push(`<!--[0--><p class="opt-empty">${escape_html(t("options.no_folders_hint"))}</p>`);
			else {
				$$renderer.push(`<!--[-1--><ul class="opt-list svelte-12nj100"><!--[-->`);
				const each_array_1 = ensure_array_like(folders);
				for (let $$index_1 = 0, $$length = each_array_1.length; $$index_1 < $$length; $$index_1++) {
					let folder = each_array_1[$$index_1];
					$$renderer.push(`<li class="svelte-12nj100"><span class="opt-folder-path svelte-12nj100" translate="no"${attr("title", folder)}>${escape_html(folder)}</span> <div class="opt-list__actions svelte-12nj100"><button class="btn btn--ghost" type="button"${attr("disabled", rescanBusy || saving() || resettingLibrary, true)}>${escape_html(t("options.rescan_btn"))}</button> <button class="btn btn--ghost" type="button"${attr("disabled", rescanBusy || saving() || resettingLibrary, true)}>${escape_html(t("options.rescan_force_btn"))}</button> <button class="btn btn--ghost" type="button" data-testid="relocate-folder-btn"${attr("disabled", rescanBusy || saving() || resettingLibrary, true)}>${escape_html(t("options.relocate_folder_btn"))}</button> <button class="btn btn--ghost opt-btn-caution svelte-12nj100" type="button"${attr("disabled", resettingLibrary, true)}>`);
					Icon($$renderer, { name: "close" });
					$$renderer.push(`<!---->${escape_html(t("options.remove_folder"))}</button></div></li>`);
				}
				$$renderer.push(`<!--]--></ul> <div class="opt-row opt-row--rescan-all svelte-12nj100"><button class="btn btn--outline" type="button"${attr("disabled", rescanBusy || saving(), true)}>${escape_html(t("options.rescan_all_btn"))}</button> <button class="btn btn--outline" type="button"${attr("title", t("options.rescan_force_all_title"))}${attr("disabled", rescanBusy || saving(), true)}>${escape_html(t("options.rescan_force_all_btn"))}</button></div>`);
			}
			$$renderer.push(`<!--]--> <div class="opt-row opt-row--danger-zone svelte-12nj100"><button class="btn btn--caution" type="button"${attr("title", t("options.reset_library_title"))}${attr("disabled", resettingLibrary || rescanBusy || saving(), true)}${attr("aria-busy", resettingLibrary)}>${escape_html(t("options.reset_library"))}</button></div> `);
			ConfirmDialog($$renderer, {
				title: t("options.remove_folder_title"),
				description: t("options.remove_folder_detail", { path: removeTarget }),
				confirmLabel: t("options.remove_folder"),
				onconfirm: () => void removeFolder(removeTarget),
				get open() {
					return removeOpen;
				},
				set open($$value) {
					removeOpen = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----> `);
			RelocateSuggestionDialog($$renderer, {
				oldPath: suggestOldPath,
				newPath: suggestNewPath,
				matched: suggestMatched,
				sampled: suggestSampled,
				onyes: handleSuggestionYes,
				onno: () => void handleSuggestionNo(),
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
				oldPath: relocateTarget,
				initialNewPath: relocateInitialNewPath,
				onrelocated: (result) => void handleFolderRelocated(result),
				get open() {
					return relocateOpen;
				},
				set open($$value) {
					relocateOpen = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----> `);
			ConfirmDialog($$renderer, {
				title: t("options.rescan_force_btn"),
				description: t("options.rescan_confirm", { count: forceRescanTargets.length }),
				confirmLabel: t("options.rescan_force_btn"),
				onconfirm: () => void runRescan(forceRescanTargets, true),
				get open() {
					return forceRescanOpen;
				},
				set open($$value) {
					forceRescanOpen = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----> `);
			ConfirmDialog($$renderer, {
				title: t("options.reset_library"),
				description: t("options.reset_confirm"),
				confirmLabel: t("options.reset_library"),
				destructive: true,
				acknowledge: t("options.reset_ack"),
				onconfirm: () => void resetLibraryFromOptions(),
				get open() {
					return resetOpen;
				},
				set open($$value) {
					resetOpen = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----> `);
			if (rescanMessage) $$renderer.push(`<!--[0--><p class="opt-status-msg svelte-12nj100" role="status">${escape_html(rescanMessage)} <a class="opt-inline-link svelte-12nj100" href="/dashboard">${escape_html(t("options.goto_dashboard"))}</a></p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div id="exclusions" class="opt-subcard"><h3 class="opt-subcard__title" tabindex="-1">${escape_html(t("options.exclusions_title"))}</h3> <p class="opt-empty">${escape_html(t("options.exclusions_desc"))}</p> <div class="opt-row"><label for="exclude-pattern-input" class="sr-only">${escape_html(t("options.exclusions_placeholder"))}</label> <input id="exclude-pattern-input" class="input" type="text" spellcheck="false" autocomplete="off" autocorrect="off" autocapitalize="none" enterkeyhint="done"${attr("value", excludePattern)}${attr("placeholder", t("options.exclusions_placeholder"))}/> <button class="btn btn--outline btn--add" type="button"${attr("disabled", resettingLibrary, true)}>${escape_html(t("options.add_btn"))}</button></div> `);
			if (excludes.length === 0) $$renderer.push(`<!--[0--><p class="opt-empty">${escape_html(t("options.no_exclusions_hint"))}</p>`);
			else {
				$$renderer.push(`<!--[-1--><ul class="opt-list svelte-12nj100"><!--[-->`);
				const each_array_2 = ensure_array_like(excludes);
				for (let $$index_2 = 0, $$length = each_array_2.length; $$index_2 < $$length; $$index_2++) {
					let pattern = each_array_2[$$index_2];
					$$renderer.push(`<li class="svelte-12nj100"><span class="opt-folder-path svelte-12nj100" translate="no"${attr("title", pattern)}>${escape_html(pattern)}</span> <div class="opt-list__actions svelte-12nj100"><button class="btn btn--ghost" type="button"${attr("disabled", resettingLibrary, true)}>${escape_html(t("options.delete_btn"))}</button></div></li>`);
				}
				$$renderer.push(`<!--]--></ul>`);
			}
			$$renderer.push(`<!--]--></div> <div id="folder-match" class="opt-subcard"><h3 class="opt-subcard__title" tabindex="-1">${escape_html(t("options.folder_match_title"))}</h3> <label class="opt-field opt-field--inline"><span class="opt-field__copy"><strong>${escape_html(t("options.folder_match_scope"))}</strong> <small>${escape_html(folderMatchMode === "across_roots_only" ? t("options.folder_match_hint") : t("options.folder_match_hint_all"))}</small></span> `);
			$$renderer.select({
				class: "input",
				"data-testid": "folder-match-mode",
				value: folderMatchMode,
				onchange: () => persist("folderMatchMode")
			}, ($$renderer) => {
				$$renderer.option({ value: "all" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.folder_match_all"))}`);
				});
				$$renderer.option({ value: "across_roots_only" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.folder_match_across_only"))}`);
				});
			});
			$$renderer.push(`</label></div> <div id="backups" class="opt-subcard">`);
			BackupsSection($$renderer, { onstatus: reportSavedNotice });
			$$renderer.push(`<!----></div></section></div> <div class="options__panel svelte-12nj100" role="tabpanel" id="panel-scan" aria-labelledby="tab-scan" data-settings-panel="scan"${attr("hidden", activeSection !== "scan" ? "until-found" : void 0)}><section class="opt-card" id="scan"><div id="presets"></div> <div id="kinds"></div> <h2 tabindex="-1">${escape_html(t("options.scan_title"))}</h2> <p class="opt-empty">${escape_html(t("options.scan_desc"))}</p> <label class="opt-toggle learned-toggle"><input type="checkbox" data-testid="learned-analysis-toggle"${attr("checked", learnedAnalysisEnabled, true)}/> <span class="learned-toggle__copy svelte-12nj100"><span class="learned-toggle__top svelte-12nj100"><strong>${escape_html(t("options.learned_analysis_title"))}</strong> <span class="learned-toggle__badge svelte-12nj100">${escape_html(t("options.learned_analysis_badge"))}</span></span> <small>${escape_html(t("options.learned_analysis_desc"))}</small> `);
			if (!learnedAnalysisEnabled) $$renderer.push(`<!--[0--><small>${escape_html(t("options.learned_backfill_notice"))}</small>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></span></label> `);
			if (learnedAnalysisEnabled || preciseTotal() > 0) {
				$$renderer.push(`<!--[0--><div class="opt-subcard precise-progress svelte-12nj100" data-testid="precise-progress"><div class="precise-progress__header svelte-12nj100"><div class="precise-progress__title-wrap svelte-12nj100"><h3 class="opt-subcard__title svelte-12nj100">${escape_html(t("options.precise_progress_title"))}</h3> <span${attr_class(`precise-phase-badge precise-phase-badge--${stringify(precisePhase())}`, "svelte-12nj100")}${attr("data-testid", `precise-phase-${precisePhase()}`)}>`);
				if (precisePhase() === "extracting") $$renderer.push(`<!--[0-->${escape_html(t("options.precise_phase_extracting"))}`);
				else if (precisePhase() === "verifying") $$renderer.push(`<!--[1-->${escape_html(t("options.precise_phase_verifying"))}`);
				else if (precisePhase() === "unavailable") $$renderer.push(`<!--[2-->${escape_html(t("options.precise_phase_unavailable"))}`);
				else $$renderer.push(`<!--[-1-->${escape_html(t("options.precise_phase_idle"))}`);
				$$renderer.push(`<!--]--></span></div> <button class="btn btn--outline" type="button" data-testid="precise-pause-resume"${attr("disabled", pauseBusy, true)}${attr("aria-busy", pauseBusy)}>${escape_html(isPrecisePaused() ? t("options.precise_resume") : t("options.precise_pause"))}</button></div> `);
				$$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> `);
				if (precisePhase() === "unavailable" && preciseUnavailableReason()) $$renderer.push(`<!--[0--><p class="opt-warning" role="status" data-testid="precise-unavailable-reason">${escape_html(preciseUnavailableReason())}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <progress class="precise-progress-bar svelte-12nj100"${attr("max", preciseTotal() > 0 ? preciseTotal() : 1)}${attr("value", preciseDone())}${attr("aria-label", t("options.precise_progress_title"))}></progress> <p class="opt-empty opt-mono-note" data-testid="precise-progress-stats">${escape_html(t("options.precise_progress_count", {
					total: formatNumber(preciseTotal()),
					done: formatNumber(preciseDone()),
					pending: formatNumber(precisePending()),
					failed: formatNumber(preciseFailed())
				}))}</p></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <div id="best-copy" class="opt-subcard"><h3 id="best-copy-heading" class="opt-subcard__title" tabindex="-1">${escape_html(t("options.best_copy_title"))}</h3> <p class="opt-empty">${escape_html(t("options.best_copy_desc"))}</p> <div class="opt-field">`);
			$$renderer.select({
				class: "input",
				"aria-labelledby": "best-copy-heading",
				"data-testid": "best-copy-mode",
				value: bestCopyMode,
				onchange: () => persist("bestCopyMode")
			}, ($$renderer) => {
				$$renderer.push(`<!--[-->`);
				const each_array_3 = ensure_array_like(BEST_COPY_MODE_OPTIONS);
				for (let $$index_3 = 0, $$length = each_array_3.length; $$index_3 < $$length; $$index_3++) {
					let opt = each_array_3[$$index_3];
					$$renderer.option({ value: opt.value }, ($$renderer) => {
						$$renderer.push(`${escape_html(t(opt.labelKey))}`);
					});
				}
				$$renderer.push(`<!--]-->`);
			});
			$$renderer.push(` <!--[-->`);
			const each_array_4 = ensure_array_like(BEST_COPY_MODE_OPTIONS);
			for (let $$index_4 = 0, $$length = each_array_4.length; $$index_4 < $$length; $$index_4++) {
				let opt = each_array_4[$$index_4];
				if (opt.value === bestCopyMode) $$renderer.push(`<!--[0--><p class="opt-hint" data-testid="best-copy-mode-hint">${escape_html(t(opt.hintKey))}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]-->`);
			}
			$$renderer.push(`<!--]--></div></div></section></div> <div class="options__panel svelte-12nj100" role="tabpanel" id="panel-performance" aria-labelledby="tab-performance" data-settings-panel="performance"${attr("hidden", activeSection !== "performance" ? "until-found" : void 0)}><section class="opt-card" id="performance"><h2 tabindex="-1">${escape_html(t("options.perf_cpu_title"))}</h2> <p class="opt-empty">${escape_html(t("options.perf_cpu_desc"))}</p> <fieldset class="performance-picker svelte-12nj100" data-testid="cpu-throttle"><legend class="svelte-12nj100">${escape_html(t("options.perf_speed_legend"))}</legend> <div class="performance-picker__grid svelte-12nj100"><!--[-->`);
			const each_array_5 = ensure_array_like(CPU_THROTTLE_OPTIONS);
			for (let $$index_5 = 0, $$length = each_array_5.length; $$index_5 < $$length; $$index_5++) {
				let opt = each_array_5[$$index_5];
				$$renderer.push(`<label class="performance-mode svelte-12nj100"><input type="radio" name="cpu-throttle"${attr("value", opt.value)}${attr("checked", cpuThrottle === opt.value, true)} class="svelte-12nj100"/> <span class="performance-mode__indicator svelte-12nj100" aria-hidden="true"></span> <span class="performance-mode__copy svelte-12nj100"><strong class="svelte-12nj100">${escape_html(t(opt.labelKey))}</strong> <span class="svelte-12nj100">${escape_html(t(opt.hintKey))}</span></span></label>`);
			}
			$$renderer.push(`<!--]--></div></fieldset> <details class="opt-advanced svelte-12nj100"><summary class="svelte-12nj100">${escape_html(t("options.perf_advanced_title"))}</summary> <div class="opt-advanced__content svelte-12nj100"><label class="opt-toggle"><input type="checkbox" data-testid="worker-auto"${attr("checked", workerCount === null, true)}/> <span><strong>${escape_html(t("options.perf_worker_auto"))}</strong> <small>${escape_html(t("options.perf_worker_auto_hint"))}</small></span></label> `);
			if (workerCount !== null) $$renderer.push(`<!--[0--><label class="opt-field"><span class="opt-mono-note">${escape_html(t("options.perf_worker_count", {
				count: workerCount,
				total: cpuCores
			}))}</span> <input class="input" type="range" data-testid="worker-count" min="1"${attr("max", cpuCores)} step="1"${attr("value", workerCount)}/></label> <p class="opt-empty">${escape_html(t("options.perf_worker_count_desc"))}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <label class="opt-field"><span><strong class="opt-mono-note">${escape_html(t("options.perf_decode_budget", { minutes: decodeFileBudgetMinutes }))}</strong> <small>${escape_html(t("options.perf_decode_budget_hint"))}</small></span> <input class="input" type="range" min="1"${attr("max", 30)} step="1"${attr("value", decodeFileBudgetMinutes)} data-testid="decode-file-budget"${attr("aria-valuetext", t("options.perf_decode_budget_valuetext", { minutes: decodeFileBudgetMinutes }))}/></label> <label class="opt-toggle"><input type="checkbox" data-testid="hwaccel"${attr("checked", hwaccelDecode, true)}/> <span><strong>${escape_html(t("options.perf_decode_title"))}</strong> <small>${escape_html(t("options.perf_decode_desc"))}</small></span></label> <label class="opt-toggle"><input type="checkbox" data-testid="gpu-inference"${attr("checked", gpuInference, true)}/> <span><strong>${escape_html(t("options.perf_gpu_title"))}</strong> <small>${escape_html(t("options.perf_gpu_desc"))}</small> `);
			if (gpuInference && !learnedAnalysisEnabled) $$renderer.push(`<!--[0--><small data-testid="gpu-inference-learned-off">${escape_html(t("options.perf_gpu_learned_off"))}</small>`);
			else if (gpuInference && gpuInferenceFallbackReason()) $$renderer.push(`<!--[1--><small role="status" data-testid="gpu-inference-fallback">${escape_html(t("options.perf_gpu_fallback", { reason: gpuInferenceFallbackReason() }))}</small>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></span></label> <label class="opt-field"><span><strong>${escape_html(t("options.perf_hwaccel_device"))}</strong> <small>${escape_html(t("options.perf_hwaccel_device_hint"))}</small></span> `);
			$$renderer.select({
				class: "input",
				"data-testid": "hwaccel-device",
				disabled: !hwaccelDecode || true,
				value: hwaccelDevice ?? "",
				onchange: onHwaccelDeviceChange
			}, ($$renderer) => {
				$$renderer.option({ value: "" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.perf_hwaccel_device_auto"))}`);
				});
				$$renderer.push(`<!--[-->`);
				const each_array_6 = ensure_array_like(hwaccelDevices);
				for (let $$index_6 = 0, $$length = each_array_6.length; $$index_6 < $$length; $$index_6++) {
					let device = each_array_6[$$index_6];
					$$renderer.option({
						value: device.id,
						disabled: !device.available
					}, ($$renderer) => {
						$$renderer.push(`${escape_html(device.available ? device.label : t("options.perf_hwaccel_device_unavailable", {
							label: device.label,
							reason: device.reason ?? ""
						}))}`);
					});
				}
				$$renderer.push(`<!--]-->`);
			});
			$$renderer.push(`</label></div></details></section></div> <div class="options__panel svelte-12nj100" role="tabpanel" id="panel-general" aria-labelledby="tab-general" data-settings-panel="general"${attr("hidden", activeSection !== "general" ? "until-found" : void 0)}><section class="opt-card" id="general"><div id="language"></div> <div id="background"></div> <h2 tabindex="-1">${escape_html(t("options.general_title"))}</h2> <label class="opt-field opt-field--inline"><span class="opt-field__copy"><strong>${escape_html(t("options.language_label"))}</strong></span> `);
			$$renderer.select({
				class: "input",
				"data-testid": "language-select",
				value: localeStore.current,
				onchange: (e) => {
					const select = e.currentTarget;
					localeStore.set(select.value).then(() => {
						select.value = localeStore.current;
					});
				}
			}, ($$renderer) => {
				$$renderer.option({ value: "ko" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.language_ko"))}`);
				});
				$$renderer.option({ value: "en" }, ($$renderer) => {
					$$renderer.push(`${escape_html(t("options.language_en"))}`);
				});
			});
			$$renderer.push(`</label> <label class="opt-toggle"><input type="checkbox"${attr("checked", autoIndex, true)}/> <span><strong>${escape_html(t("options.bg_auto_indexing"))}</strong> <small>${escape_html(t("options.bg_auto_indexing_hint"))}</small></span></label> <label class="opt-toggle"><input type="checkbox"${attr("checked", startOnBoot, true)}/> <span><strong>${escape_html(t("options.bg_start_on_boot"))}</strong> <small>${escape_html(t("options.bg_start_on_boot_hint"))}</small></span></label> <div class="opt-row opt-row--danger-zone svelte-12nj100"><button class="btn btn--caution" type="button" data-testid="options-shutdown-server">`);
			Icon($$renderer, { name: "power" });
			$$renderer.push(`<!----> ${escape_html(t("options.shutdown_server_btn"))}</button></div></section></div> <div class="options__panel svelte-12nj100" role="tabpanel" id="panel-security" aria-labelledby="tab-security" data-settings-panel="security"${attr("hidden", activeSection !== "security" ? "until-found" : void 0)}>`);
			OptionsSecuritySection($$renderer, { onstatus: reportSavedNotice });
			$$renderer.push(`<!----></div> <div class="options__panel svelte-12nj100" role="tabpanel" id="panel-info" aria-labelledby="tab-info" data-settings-panel="info"${attr("hidden", activeSection !== "info" ? "until-found" : void 0)}>`);
			OptionsInfoSection($$renderer, {
				learnedAnalysisEnabled,
				onloglevelsaved: (nextLevel, nextFilter) => {
					if (confirmedSettings) confirmedSettings = {
						...confirmedSettings,
						logLevel: nextLevel,
						logFilter: nextFilter
					};
				},
				get logLevel() {
					return logLevel;
				},
				set logLevel($$value) {
					logLevel = $$value;
					$$settled = false;
				},
				get logFilter() {
					return logFilter;
				},
				set logFilter($$value) {
					logFilter = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!----></div></div></div></div></div>`);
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