import { a as ensure_array_like, f as attr, g as escape_html, i as derived, o as head, t as attr_class } from "../../../../chunks/server2.js";
import { E as dataSource, T as delayedFlag, s as formatRelativeActivity, w as ModalDialog } from "../../../../chunks/progress.js";
import "../../../../chunks/index-server.js";
import { i as Thumbnail, r as VirtualList } from "../../../../chunks/delete-execution.js";
import { C as parentDir, _ as fileName, b as formatBytes, i as formatTime, n as formatDate, o as t } from "../../../../chunks/i18n.js";
import { t as createCopyFeedback } from "../../../../chunks/copyFeedback.svelte.js";
// src/routes/(app)/redownloads/+page.svelte
function _page($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let items = [];
		let loading = true;
		const showLoading = delayedFlag(() => loading);
		derived(() => false);
		let undoBusy = false;
		let dialogError = "";
		let deleting = false;
		let keeping = /* @__PURE__ */ new Set();
		let keepingSelection = false;
		const busy = derived(() => keeping.size > 0 || undoBusy);
		let pending = null;
		let confirmOpen = false;
		let permanent = false;
		let selected = /* @__PURE__ */ new Set();
		const pathCopy = createCopyFeedback();
		const BASE_ROW_HEIGHT_WIDE = 208;
		let rootFontPx = 16;
		let measuredRowHeight = 0;
		const estimatedRowHeight = derived(() => {
			const base = BASE_ROW_HEIGHT_WIDE;
			return Math.max(base, Math.round(base * (rootFontPx / 16)));
		});
		const rowHeight = derived(() => Math.max(estimatedRowHeight(), measuredRowHeight));
		const resolveThumbnailUrl = dataSource.thumbnailUrl ? (fileId, revision, timestampMs) => dataSource.thumbnailUrl(fileId, revision, timestampMs) : void 0;
		function loadThumbnail(fileId, signal, revision, timestampMs) {
			return dataSource.fetchThumbnail(fileId, signal, revision, timestampMs);
		}
		function formatDeletedAt(sec) {
			if (!sec || sec <= 0) return "";
			const ms = sec * 1e3;
			const rel = formatRelativeActivity(ms, Date.now());
			const stamp = `${formatDate(ms)} ${formatTime(ms)}`;
			return rel ? `${stamp} (${rel})` : stamp;
		}
		const selectedItems = derived(() => items.filter((item) => selected.has(item.fileId)));
		const selectedBytes = derived(() => selectedItems().reduce((sum, item) => sum + item.sizeBytes, 0));
		const allSelected = derived(() => items.length > 0 && selectedItems().length === items.length);
		const someSelected = derived(() => selectedItems().length > 0 && !allSelected());
		const pendingBytes = derived(() => (pending ?? []).reduce((sum, item) => sum + item.sizeBytes, 0));
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			head("10rbn5o", $$renderer, ($$renderer) => {
				$$renderer.title(($$renderer) => {
					$$renderer.push(`<title>${escape_html(t("redownloads.title"))}</title>`);
				});
			});
			$$renderer.push(`<section${attr_class("page svelte-10rbn5o", void 0, { "page--virtual": items.length > 0 })}><span class="rem-probe svelte-10rbn5o" aria-hidden="true"></span> <header class="svelte-10rbn5o"><a href="/dashboard" class="svelte-10rbn5o">${escape_html(t("redownloads.back_to_dashboard"))}</a> <h1 class="page-title svelte-10rbn5o">${escape_html(t("redownloads.heading"))}</h1> <p>${escape_html(t("redownloads.desc"))}</p> <p class="keep-hint svelte-10rbn5o" data-testid="redownload-keep-hint">${escape_html(t("redownloads.keep_hint"))}</p></header> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (items.length === 0) {
				$$renderer.push("<!--[0-->");
				if (showLoading.current) $$renderer.push(`<!--[0--><p class="empty svelte-10rbn5o" role="status">${escape_html(t("redownloads.loading"))}</p>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]-->`);
			} else if (items.length === 0) {
				$$renderer.push("<!--[1-->");
				$$renderer.push(`<!--[0--><div class="empty svelte-10rbn5o"><p class="empty__text svelte-10rbn5o">${escape_html(t("redownloads.empty"))}</p> <div class="empty__actions svelte-10rbn5o"><a class="btn btn--outline" href="/dashboard">${escape_html(t("nav.dashboard"))}</a> <a class="btn btn--outline" href="/">${escape_html(t("nav.review"))}</a></div></div>`);
				$$renderer.push(`<!--]-->`);
			} else {
				$$renderer.push(`<!--[-1--><div class="toolbar svelte-10rbn5o"><label class="select-all svelte-10rbn5o"><input type="checkbox" data-testid="redownload-select-all"${attr("checked", allSelected(), true)}${attr("indeterminate", someSelected(), true)}${attr("disabled", busy(), true)}/> ${escape_html(t("redownloads.select_all"))}</label> <span class="selection num-unit svelte-10rbn5o" data-testid="redownload-selection" aria-live="polite">${escape_html(t("redownloads.selected_count", {
					count: selectedItems().length,
					size: formatBytes(selectedBytes())
				}))}</span> <div class="toolbar-actions svelte-10rbn5o"><button type="button" class="btn btn--outline svelte-10rbn5o" data-testid="redownload-keep-selected"${attr("disabled", busy() || selectedItems().length === 0, true)}${attr("aria-busy", keepingSelection)}>${escape_html(t("redownloads.keep_selected_btn"))}</button> <button type="button" class="btn btn--caution svelte-10rbn5o" data-testid="redownload-delete-selected"${attr("disabled", busy() || selectedItems().length === 0, true)}>${escape_html(t("redownloads.delete_selected_btn"))}</button></div></div> <div class="list-wrap svelte-10rbn5o">`);
				{
					function row($$renderer, item) {
						$$renderer.push(`<div class="row-pad svelte-10rbn5o"><div${attr_class("row-card svelte-10rbn5o", void 0, { "checked": selected.has(item.fileId) })}><label class="pick-label svelte-10rbn5o"><input class="pick svelte-10rbn5o" type="checkbox"${attr("checked", selected.has(item.fileId), true)}${attr("disabled", busy(), true)}${attr("aria-label", t("redownloads.select_item", { name: fileName(item.path) }))}/></label> <div class="thumb-slot svelte-10rbn5o">`);
						Thumbnail($$renderer, {
							src: null,
							fileId: item.fileId,
							resolveThumbnailUrl,
							fetchThumbnail: loadThumbnail,
							alt: fileName(item.path)
						});
						$$renderer.push(`<!----></div> <div class="details svelte-10rbn5o"><strong translate="no"${attr("title", item.path)} class="svelte-10rbn5o">${escape_html(fileName(item.path))}</strong> <span class="path svelte-10rbn5o" translate="no"${attr("title", item.path)}>${escape_html(parentDir(item.path))}</span> <div class="meta-line svelte-10rbn5o"><span class="size num-unit svelte-10rbn5o">${escape_html(formatBytes(item.sizeBytes))}</span> `);
						if (item.deletedAt > 0) $$renderer.push(`<!--[0--><span class="deleted-at svelte-10rbn5o" data-testid="redownload-deleted-at">${escape_html(t("redownloads.deleted_at", { time: formatDeletedAt(item.deletedAt) }))}</span>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--></div> <span class="previous svelte-10rbn5o" translate="no"${attr("title", item.deletedPath)}>${escape_html(t("redownloads.previous_path", { path: item.deletedPath }))}</span></div> <div class="row-actions svelte-10rbn5o"><button type="button"${attr_class("btn btn--ghost", void 0, { "chip-btn--success": pathCopy.copiedId === item.fileId })} data-testid="redownload-copy-path">${escape_html(pathCopy.copiedId === item.fileId ? t("compare.path_copied_text") : t("compare.copy_path"))}</button> <button type="button" class="btn btn--ghost" data-testid="redownload-open-folder">${escape_html(t("compare.open_folder"))}</button> <button type="button" class="btn btn--outline" data-testid="redownload-keep-row"${attr("disabled", busy(), true)}${attr("aria-busy", keeping.has(item.fileId))}>${escape_html(t("redownloads.keep_btn"))}</button> <button type="button" class="btn btn--caution"${attr("disabled", busy(), true)}>${escape_html(t("redownloads.delete_btn"))}</button></div></div></div>`);
					}
					VirtualList($$renderer, {
						items,
						rowHeight: rowHeight(),
						key: (item) => item.fileId,
						row,
						$$slots: { row: true }
					});
				}
				$$renderer.push(`<!----></div>`);
			}
			$$renderer.push(`<!--]--> `);
			ModalDialog($$renderer, {
				busy: deleting,
				titleId: "confirm-title",
				onclose: () => {
					pending = null;
					dialogError = "";
				},
				get open() {
					return confirmOpen;
				},
				set open($$value) {
					confirmOpen = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					if (pending) {
						$$renderer.push(`<!--[0--><h2 id="confirm-title" class="dlg__title">${escape_html(t("redownloads.confirm_title"))}</h2> `);
						if (pending.length === 1) $$renderer.push(`<!--[0--><p>${escape_html(t("redownloads.confirm_text", { name: fileName(pending[0].path) }))}</p>`);
						else $$renderer.push(`<!--[-1--><p>${escape_html(t("redownloads.confirm_text_many", {
							count: pending.length,
							size: formatBytes(pendingBytes())
						}))}</p>`);
						$$renderer.push(`<!--]--> <p class="dlg__desc">${escape_html(t("redownloads.confirm_desc"))}</p> <ul class="dlg__list" tabindex="0"${attr("aria-label", t("redownloads.confirm_list_aria"))} data-testid="redownload-confirm-list"><!--[-->`);
						const each_array = ensure_array_like(pending);
						for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
							let target = each_array[$$index];
							$$renderer.push(`<li class="dlg__row dlg__row--del"><div class="dlg__file-info"><span class="dlg__file-name" translate="no"${attr("title", target.path)}>${escape_html(fileName(target.path))}</span> <span class="dlg__file-path" translate="no"${attr("title", target.path)}>${escape_html(parentDir(target.path))}</span></div> <span class="dlg__size num-unit">${escape_html(formatBytes(target.sizeBytes))}</span></li>`);
						}
						$$renderer.push(`<!--]--></ul> <label class="permanent svelte-10rbn5o"><input type="checkbox"${attr("disabled", deleting, true)}${attr("checked", permanent, true)}/> ${escape_html(t("redownloads.chk_permanent"))}</label> `);
						$$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--> `);
						if (dialogError) $$renderer.push(`<!--[0--><p class="dialog__error svelte-10rbn5o" role="alert" data-testid="redownload-dialog-error">${escape_html(dialogError)}</p>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--> <div class="dlg__actions"><button type="button" class="btn btn--outline" data-initial-focus=""${attr("disabled", deleting, true)}>${escape_html(t("common.cancel"))}</button> <button type="button"${attr_class(`btn btn--primary`)} data-testid="redownload-confirm"${attr("disabled", permanent, true)}${attr("aria-busy", deleting)}>${escape_html(t("delete_dialog.btn_trash"))}</button></div>`);
					} else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]-->`);
				},
				$$slots: { default: true }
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