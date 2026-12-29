import { a as ensure_array_like, f as attr, g as escape_html, i as derived, r as bind_props, s as props_id, t as attr_class } from "./server2.js";
import { b as formatBytes, n as formatDate, o as t } from "./i18n.js";
import "./index-server.js";
import { D as restoreRefusalMessage, E as dataSource, O as BootstrapError, T as delayedFlag, w as ModalDialog } from "./progress.js";
// src/lib/components/RestorePreviewDialog.svelte
function RestorePreviewDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const uid = props_id($$renderer);
		let { open = false, backup, onrestored, onauthrequired } = $$props;
		const titleId = `${uid}-title`;
		const descId = `${uid}-desc`;
		let applying = false;
		const busy = derived(() => applying);
		const canApply = derived(() => !busy() && false);
		function kindLabel(kind) {
			switch (kind) {
				case "after_delete": return t("backups.kind_after_delete");
				case "before_update": return t("backups.kind_before_update");
				case "before_rebuild": return t("backups.kind_before_rebuild");
				case "before_restore": return t("backups.kind_before_restore");
			}
		}
		function formatBackupTimestamp(unixSeconds) {
			return formatDate(unixSeconds * 1e3, {
				year: "numeric",
				month: "2-digit",
				day: "2-digit",
				hour: "2-digit",
				minute: "2-digit"
			});
		}
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			ModalDialog($$renderer, {
				busy: busy(),
				titleId,
				descId,
				class: "restore-dialog",
				testId: "restore-preview-dialog",
				get open() {
					return open;
				},
				set open($$value) {
					open = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2${attr("id", titleId)} class="dlg__title">${escape_html(t("backups.preview_title"))}</h2> <p${attr("id", descId)} class="dlg__desc">${escape_html(t("backups.preview_desc"))}</p> `);
					if (backup) $$renderer.push(`<!--[0--><div class="restore-meta svelte-ye4gue"><div class="restore-meta__top svelte-ye4gue"><strong class="restore-meta__kind svelte-ye4gue">${escape_html(kindLabel(backup.kind))}</strong> <span class="restore-meta__stats svelte-ye4gue"><time${attr("datetime", (/* @__PURE__ */ new Date(backup.createdAt * 1e3)).toISOString())} class="restore-mono svelte-ye4gue">${escape_html(formatBackupTimestamp(backup.createdAt))}</time> <span aria-hidden="true">·</span> <span class="restore-mono num-unit svelte-ye4gue">${escape_html(formatBytes(backup.sizeBytes))}</span></span></div> <span class="restore-meta__name restore-mono svelte-ye4gue" translate="no"${attr("title", backup.name)}>${escape_html(backup.name)}</span></div>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <div class="dlg__actions svelte-ye4gue"><button type="button" class="btn btn--outline" data-initial-focus=""${attr("disabled", applying, true)}>${escape_html(t("common.cancel"))}</button> <button type="button"${attr_class(`btn btn--emphasis`)} data-testid="restore-apply-btn"${attr("disabled", !canApply(), true)}${attr("aria-busy", applying)}>${escape_html(t("backups.preview_apply_btn"))}</button></div>`);
					$$renderer.push(`<!--]-->`);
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
// src/lib/components/BackupsSection.svelte
function BackupsSection($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { compact = false, onauthrequired, onstatus } = $$props;
		let listState = null;
		let loaded = false;
		let loading = false;
		let loadError = "";
		let cancelling = false;
		let statusMessage = "";
		let statusError = false;
		let previewOpen = false;
		let selectedBackup = null;
		const showLoading = delayedFlag(() => loading && !loaded);
		let loadGen = 0;
		function kindLabel(kind) {
			switch (kind) {
				case "after_delete": return t("backups.kind_after_delete");
				case "before_update": return t("backups.kind_before_update");
				case "before_rebuild": return t("backups.kind_before_rebuild");
				case "before_restore": return t("backups.kind_before_restore");
			}
		}
		function formatBackupTimestamp(unixSeconds) {
			return formatDate(unixSeconds * 1e3, {
				year: "numeric",
				month: "2-digit",
				day: "2-digit",
				hour: "2-digit",
				minute: "2-digit"
			});
		}
		async function loadBackups() {
			const gen = ++loadGen;
			loading = true;
			loadError = "";
			try {
				const next = await dataSource.listBackups();
				if (gen !== loadGen) return;
				listState = next;
				loaded = true;
			} catch (cause) {
				if (gen !== loadGen) return;
				if (cause instanceof BootstrapError && cause.status === 401) {
					onauthrequired?.();
					return;
				}
				if (cause instanceof BootstrapError && cause.code) loadError = restoreRefusalMessage(cause.code, cause.params);
				else loadError = t("backups.load_failed");
			} finally {
				if (gen === loadGen) loading = false;
			}
		}
		function handleRestored(_result) {
			statusError = false;
			statusMessage = t("backups.saved_pill");
			onstatus?.(t("backups.saved_pill"));
			loadBackups();
		}
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			$$renderer.push(`<div${attr_class("backups svelte-1verepu", void 0, { "backups--compact": compact })} data-testid="backups-section"><div class="backups__header svelte-1verepu"><h3 class="backups__title svelte-1verepu" tabindex="-1">${escape_html(t("backups.section_title"))}</h3> <button type="button" class="btn btn--outline backups__refresh svelte-1verepu" data-testid="backups-refresh-btn"${attr("disabled", loading || cancelling, true)}${attr("aria-busy", loading)}>${escape_html(t("backups.refresh_btn"))}</button></div> <p class="backups__desc svelte-1verepu">${escape_html(t("backups.section_desc"))}</p> `);
			if (listState?.pendingRestore) {
				$$renderer.push("<!--[0-->");
				const pending = listState.pendingRestore;
				$$renderer.push(`<div class="backups__pending svelte-1verepu" role="status" data-testid="pending-restore-banner"><div class="backups__pending-copy svelte-1verepu"><strong class="backups__pending-title svelte-1verepu">${escape_html(t("backups.pending_title"))}</strong> <p class="backups__pending-desc svelte-1verepu">${escape_html(t("backups.pending_desc"))}</p> <div class="backups__pending-meta svelte-1verepu"><span class="backups__mono svelte-1verepu" translate="no"${attr("title", pending.name)}>${escape_html(pending.name)}</span> <span aria-hidden="true">·</span> <span>${escape_html(t("backups.pending_requested_at"))} <time${attr("datetime", (/* @__PURE__ */ new Date(pending.requestedAt * 1e3)).toISOString())} class="backups__mono svelte-1verepu">${escape_html(formatBackupTimestamp(pending.requestedAt))}</time></span></div></div> <button type="button" class="btn btn--outline backups__cancel-btn svelte-1verepu" data-testid="cancel-restore-btn"${attr("disabled", loading, true)}${attr("aria-busy", cancelling)}>${escape_html(t("backups.cancel_restore_btn"))}</button></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (statusMessage) $$renderer.push(`<!--[0--><p${attr_class("backups__status svelte-1verepu", void 0, { "backups__status--error": statusError })}${attr("role", statusError ? "alert" : "status")} data-testid="backups-status">${escape_html(statusMessage)}</p>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (listState?.lastRestore) {
				$$renderer.push("<!--[0-->");
				const last = listState.lastRestore;
				$$renderer.push(`<div${attr_class("backups__last svelte-1verepu", void 0, {
					"backups__last--ok": last.ok,
					"backups__last--failed": !last.ok
				})} data-testid="last-restore-result"><div class="backups__last-top svelte-1verepu"><span class="backups__last-label svelte-1verepu">${escape_html(t("backups.last_title"))}</span> <strong${attr_class("backups__last-outcome svelte-1verepu", void 0, {
					"backups__last-outcome--ok": last.ok,
					"backups__last-outcome--failed": !last.ok
				})}>${escape_html(last.ok ? t("backups.last_ok") : t("backups.last_failed"))}</strong></div> <div class="backups__last-meta svelte-1verepu">`);
				if (last.name) $$renderer.push(`<!--[0--><span class="backups__mono svelte-1verepu" translate="no"${attr("title", last.name)}>${escape_html(last.name)}</span> <span aria-hidden="true">·</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <span>${escape_html(t("backups.last_finished_at"))} <time${attr("datetime", (/* @__PURE__ */ new Date(last.finishedAt * 1e3)).toISOString())} class="backups__mono svelte-1verepu">${escape_html(formatBackupTimestamp(last.finishedAt))}</time></span></div> `);
				if (last.ok && last.beforeRestore) $$renderer.push(`<!--[0--><p class="backups__last-detail svelte-1verepu">${escape_html(t("backups.last_before_restore", { name: last.beforeRestore }))}</p>`);
				else if (!last.ok) $$renderer.push(`<!--[1--><p class="backups__last-detail backups__last-detail--failed svelte-1verepu">${escape_html(restoreRefusalMessage(last.code))}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--></div>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (loadError) $$renderer.push(`<!--[0--><div class="backups__error svelte-1verepu" role="alert" data-testid="backups-error"><p class="svelte-1verepu">${escape_html(loadError)}</p> <button type="button" class="btn btn--outline">${escape_html(t("backups.retry_btn"))}</button></div>`);
			else if (!loaded && showLoading.current) $$renderer.push(`<!--[1--><p class="backups__empty svelte-1verepu" role="status" data-testid="backups-loading">${escape_html(t("backups.loading"))}</p>`);
			else if (listState && listState.backups.length === 0) $$renderer.push(`<!--[2--><p class="backups__empty svelte-1verepu" data-testid="backups-empty">${escape_html(t("backups.empty"))}</p>`);
			else if (listState) {
				$$renderer.push(`<!--[3--><ul class="backup-list svelte-1verepu" data-testid="backup-list"><!--[-->`);
				const each_array = ensure_array_like(listState.backups);
				for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
					let entry = each_array[$$index];
					const isPending = listState.pendingRestore?.name === entry.name;
					$$renderer.push(`<li class="backup-row svelte-1verepu" data-testid="backup-row"><div class="backup-row__info svelte-1verepu"><div class="backup-row__head svelte-1verepu"><strong class="backup-row__kind svelte-1verepu">${escape_html(kindLabel(entry.kind))}</strong> `);
					if (isPending) $$renderer.push(`<!--[0--><span class="backup-badge backup-badge--info svelte-1verepu" data-testid="backup-pending-badge">${escape_html(t("backups.pending_badge"))}</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (!entry.restorable) $$renderer.push(`<!--[0--><span class="backup-badge svelte-1verepu" data-testid="backup-unrestorable-badge">${escape_html(t("backups.not_restorable"))}</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></div> <div class="backup-row__meta svelte-1verepu"><time${attr("datetime", (/* @__PURE__ */ new Date(entry.createdAt * 1e3)).toISOString())} class="backups__mono svelte-1verepu">${escape_html(formatBackupTimestamp(entry.createdAt))}</time> <span aria-hidden="true">·</span> <span class="backups__mono num-unit svelte-1verepu">${escape_html(formatBytes(entry.sizeBytes))}</span> `);
					if (entry.schemaVersion !== null) $$renderer.push(`<!--[0--><span aria-hidden="true">·</span> <span class="backups__mono svelte-1verepu">${escape_html(t("backups.schema_version", { version: entry.schemaVersion }))}</span>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></div> <span class="backup-row__name backups__mono svelte-1verepu" translate="no"${attr("title", entry.name)}>${escape_html(entry.name)}</span></div> <div class="backup-row__actions svelte-1verepu"><button type="button" class="btn btn--outline" data-testid="backup-restore-btn"${attr("disabled", !entry.restorable || cancelling, true)}>${escape_html(t("backups.preview_restore_btn"))}</button></div></li>`);
				}
				$$renderer.push(`<!--]--></ul>`);
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></div> `);
			RestorePreviewDialog($$renderer, {
				backup: selectedBackup,
				onrestored: handleRestored,
				onauthrequired,
				get open() {
					return previewOpen;
				},
				set open($$value) {
					previewOpen = $$value;
					$$settled = false;
				}
			});
			$$renderer.push(`<!---->`);
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
	});
}
// src/lib/stores/shutdownStore.svelte.ts
var state = {
	confirmOpen: false,
	error: ""
};
function request() {
	state.error = "";
	state.confirmOpen = true;
}
function close() {
	state.confirmOpen = false;
	state.error = "";
}
function setError(message) {
	state.error = message;
}
var shutdownStore = {
	get confirmOpen() {
		return state.confirmOpen;
	},
	set confirmOpen(open) {
		state.confirmOpen = open;
		if (!open) state.error = "";
	},
	get error() {
		return state.error;
	},
	request,
	close,
	setError
};
export { BackupsSection as n, shutdownStore as t };

//# sourceMappingURL=shutdownStore.svelte.js.map