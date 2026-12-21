import { g as escape_html, r as bind_props } from "./server2.js";
import { l as isLinkDeleteMode } from "./safe-delete.js";
import { o as t } from "./i18n.js";
// src/lib/components/DeleteModeSelect.svelte
function DeleteModeSelect($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { mode = void 0, busy = false, testId } = $$props;
		$$renderer.push(`<label class="dlg__field"><span>${escape_html(t("delete_dialog.mode_label"))}</span> `);
		$$renderer.select({
			class: "input",
			"data-testid": testId,
			value: mode,
			disabled: busy
		}, ($$renderer) => {
			$$renderer.option({ value: "trash" }, ($$renderer) => {
				$$renderer.push(`${escape_html(t("delete_dialog.btn_trash"))}`);
			});
			$$renderer.option({ value: "hard_link" }, ($$renderer) => {
				$$renderer.push(`${escape_html(t("delete_dialog.title_hard_link"))}`);
			});
			$$renderer.option({ value: "symbolic_link" }, ($$renderer) => {
				$$renderer.push(`${escape_html(t("delete_dialog.title_symbolic_link"))}`);
			});
			$$renderer.option({ value: "permanent" }, ($$renderer) => {
				$$renderer.push(`${escape_html(t("delete_dialog.btn_permanent"))}`);
			});
		});
		$$renderer.push(`</label> `);
		if (isLinkDeleteMode(mode)) {
			$$renderer.push(`<!--[0--><p class="dlg__issue dlg__issue--warn">${escape_html(t("bulk_dialog.link_intro"))} `);
			if (mode === "hard_link") $$renderer.push(`<!--[0-->${escape_html(t("bulk_dialog.hard_link_warn"))}`);
			else $$renderer.push(`<!--[-1-->${escape_html(t("bulk_dialog.symlink_warn"))}`);
			$$renderer.push(`<!--]--></p>`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]-->`);
		bind_props($$props, { mode });
	});
}
export { DeleteModeSelect as t };

//# sourceMappingURL=DeleteModeSelect.js.map