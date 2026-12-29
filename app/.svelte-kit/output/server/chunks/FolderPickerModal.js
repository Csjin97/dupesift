import { a as ensure_array_like, f as attr, g as escape_html, t as attr_class } from "./server2.js";
import { C as Icon, T as delayedFlag, w as ModalDialog } from "./progress.js";
import { t as folderPickerStore } from "./folderPickerStore.svelte.js";
import { o as t } from "./i18n.js";
// src/lib/model/keyboard.ts
function isImeComposing(e) {
	return e.isComposing || e.keyCode === 229;
}
function isPlainEnter(e) {
	return e.key === "Enter" && !isImeComposing(e);
}
// src/lib/components/FolderPickerModal.svelte
function FolderPickerModal($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const showLoading = delayedFlag(() => folderPickerStore.loading);
		let pathInput = "";
		function handleKeydown(e) {
			if (!folderPickerStore.isOpen || e.defaultPrevented) return;
			if (e.target?.closest?.("input, textarea, select, button, a[href], [role=\"option\"], [role=\"button\"]")) return;
			if (isPlainEnter(e)) {
				e.preventDefault();
				folderPickerStore.confirm();
			}
		}
		ModalDialog($$renderer, {
			open: folderPickerStore.isOpen,
			titleId: "fpm-title",
			class: "fpm-modal",
			onkeydown: handleKeydown,
			onclose: () => {
				if (folderPickerStore.isOpen) folderPickerStore.cancel();
			},
			children: ($$renderer) => {
				$$renderer.push(`<div class="fpm-header svelte-90wksj"><div class="svelte-90wksj"><h2 id="fpm-title" class="fpm-title svelte-90wksj">${escape_html(t("folder_picker.modal_title"))}</h2> <span class="fpm-subtitle svelte-90wksj">${escape_html(t("folder_picker.modal_subtitle"))}</span></div> <button class="fpm-close-btn svelte-90wksj" type="button"${attr("aria-label", t("common.close"))}>✕</button></div> <div class="fpm-nav-bar svelte-90wksj"><button class="btn btn--outline fpm-icon-btn svelte-90wksj" type="button"${attr("title", t("folder_picker.base_path_title"))}${attr("aria-label", t("folder_picker.base_path_title"))}>`);
				Icon($$renderer, { name: "home" });
				$$renderer.push(`<!----></button> <button class="btn btn--outline fpm-icon-btn svelte-90wksj" type="button"${attr("title", t("folder_picker.parent_title"))}${attr("aria-label", t("folder_picker.parent_title"))}${attr("disabled", !folderPickerStore.parentPath, true)}>`);
				Icon($$renderer, { name: "arrow-up" });
				$$renderer.push(`<!----></button> <label for="fpm-path-input" class="sr-only">${escape_html(t("folder_picker.path_placeholder"))}</label> <input id="fpm-path-input" class="input fpm-path-input svelte-90wksj" type="text" autofocus="" spellcheck="false" autocomplete="off" autocorrect="off" autocapitalize="none" enterkeyhint="go"${attr("value", pathInput)}${attr("placeholder", t("folder_picker.path_placeholder"))}/> <button class="btn btn--outline" type="button">${escape_html(t("folder_picker.navigate_btn"))}</button></div> `);
				if (folderPickerStore.basePath) $$renderer.push(`<!--[0--><div class="fpm-badge-bar svelte-90wksj"><span class="fpm-badge svelte-90wksj"${attr("title", folderPickerStore.basePath)}>${escape_html(t("folder_picker.root_badge", { path: "" }))}<code translate="no"${attr("title", folderPickerStore.basePath)} class="svelte-90wksj">${escape_html(folderPickerStore.basePath)}</code></span></div>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <div class="fpm-body svelte-90wksj">`);
				if (showLoading.current) $$renderer.push(`<!--[0--><div class="fpm-state svelte-90wksj" role="status"><span class="fpm-spinner svelte-90wksj"></span> <span>${escape_html(t("folder_picker.loading_dirs"))}</span></div>`);
				else if (folderPickerStore.error) {
					$$renderer.push(`<!--[1--><div class="fpm-state fpm-state--error svelte-90wksj" role="alert"><p class="svelte-90wksj">⚠ ${escape_html(folderPickerStore.error)}</p> `);
					if (folderPickerStore.basePath && folderPickerStore.currentPath !== folderPickerStore.basePath) $$renderer.push(`<!--[0--><button class="btn btn--outline svelte-90wksj" type="button">${escape_html(t("folder_picker.back_to_base", { path: folderPickerStore.basePath }))}</button>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--></div>`);
				} else if (folderPickerStore.entries.length === 0) $$renderer.push(`<!--[2--><div class="fpm-state fpm-state--empty svelte-90wksj"><p>${escape_html(t("folder_picker.empty"))}</p> <p class="fpm-hint svelte-90wksj">${escape_html(t("folder_picker.empty_hint"))}</p></div>`);
				else {
					$$renderer.push(`<!--[-1--><ul class="fpm-list svelte-90wksj" aria-labelledby="fpm-title"><!--[-->`);
					const each_array = ensure_array_like(folderPickerStore.entries);
					for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
						let entry = each_array[$$index];
						$$renderer.push(`<li${attr_class("fpm-item svelte-90wksj", void 0, { "fpm-item--selected": folderPickerStore.selectedPath === entry.path })}><button type="button" class="fpm-item__main svelte-90wksj"${attr("aria-pressed", folderPickerStore.selectedPath === entry.path)}><span class="fpm-item__icon svelte-90wksj">`);
						Icon($$renderer, { name: "folder" });
						$$renderer.push(`<!----></span> <span class="fpm-item__name svelte-90wksj" translate="no"${attr("title", entry.path)}>${escape_html(entry.name)}</span></button> <div>`);
						if (entry.hasSubdirs) $$renderer.push(`<!--[0--><button class="btn btn--ghost fpm-open-btn svelte-90wksj" type="button"${attr("title", t("folder_picker.enter_sub_title"))}>${escape_html(t("folder_picker.open_btn"))}</button>`);
						else $$renderer.push("<!--[-1-->");
						$$renderer.push(`<!--]--></div></li>`);
					}
					$$renderer.push(`<!--]--></ul>`);
				}
				$$renderer.push(`<!--]--></div> <div class="fpm-footer svelte-90wksj"><div class="fpm-chosen-preview svelte-90wksj"><span class="fpm-chosen-label svelte-90wksj">${escape_html(t("folder_picker.chosen_label"))}</span> <span class="fpm-chosen-val svelte-90wksj" translate="no"${attr("title", folderPickerStore.selectedPath || folderPickerStore.currentPath)}>${escape_html(folderPickerStore.selectedPath || folderPickerStore.currentPath || t("folder_picker.no_path_selected"))}</span></div> <div class="fpm-actions svelte-90wksj"><button class="btn btn--outline" type="button">${escape_html(t("common.cancel"))}</button> <button class="btn btn--emphasis" type="button"${attr("disabled", folderPickerStore.loading || Boolean(folderPickerStore.error) || !folderPickerStore.selectedPath && !folderPickerStore.currentPath, true)}>${escape_html(t("folder_picker.select_current"))}</button></div></div>`);
			},
			$$slots: { default: true }
		});
	});
}
export { FolderPickerModal as default };

//# sourceMappingURL=FolderPickerModal.js.map