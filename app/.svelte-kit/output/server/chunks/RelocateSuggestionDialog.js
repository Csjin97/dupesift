import { a as ensure_array_like, f as attr, g as escape_html, i as derived, r as bind_props, s as props_id } from "./server2.js";
import { o as t, r as formatNumber } from "./i18n.js";
import "./index-server.js";
import { w as ModalDialog } from "./progress.js";
// src/lib/components/RelocateFolderDialog.svelte
function RelocateFolderDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const uid = props_id($$renderer);
		let { open = false, oldPath, initialNewPath = "", onrelocated } = $$props;
		const titleId = `${uid}-title`;
		const descId = `${uid}-desc`;
		const inputId = `${uid}-new-path`;
		let newPath = "";
		let pickingFolder = false;
		const trimmedNewPath = derived(() => newPath.trim());
		const busy = derived(() => false);
		const hasValidPreview = derived(() => false);
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			ModalDialog($$renderer, {
				busy: busy() || pickingFolder,
				titleId,
				descId,
				class: "relocate-dialog",
				testId: "relocate-folder-dialog",
				get open() {
					return open;
				},
				set open($$value) {
					open = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2${attr("id", titleId)} class="dlg__title">${escape_html(t("relocate.dialog_title"))}</h2> <p${attr("id", descId)} class="dlg__desc">${escape_html(t("relocate.dialog_desc"))}</p> <div class="relocate-current svelte-hnbmu1"><span class="relocate-current__label svelte-hnbmu1">${escape_html(t("relocate.old_path_label"))}</span> <span class="relocate-current__path svelte-hnbmu1" translate="no"${attr("title", oldPath)} data-testid="relocate-old-path">${escape_html(oldPath)}</span></div> <form class="relocate-form svelte-hnbmu1"><div class="dlg__field"><label${attr("for", inputId)} class="relocate-field__label svelte-hnbmu1">${escape_html(t("relocate.new_path_label"))}</label> <div class="relocate-input-row svelte-hnbmu1"><input${attr("id", inputId)} class="input relocate-path-input svelte-hnbmu1" type="text" data-initial-focus="" data-testid="relocate-new-path-input" spellcheck="false" autocomplete="off" autocorrect="off" autocapitalize="none" enterkeyhint="done"${attr("disabled", busy() || pickingFolder, true)}${attr("value", newPath)}${attr("placeholder", t("relocate.new_path_placeholder"))}/> <button type="button" class="btn btn--outline relocate-browse-btn svelte-hnbmu1" data-testid="relocate-browse-btn"${attr("disabled", busy() || pickingFolder, true)}>${escape_html(t("options.browse_btn"))}</button></div></div> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <div class="dlg__actions svelte-hnbmu1"><button type="button" class="btn btn--outline"${attr("disabled", busy() || pickingFolder, true)}>${escape_html(t("common.cancel"))}</button> <button type="submit" class="btn btn--outline" data-testid="relocate-check-btn"${attr("disabled", busy() || !trimmedNewPath(), true)}${attr("aria-busy", false)}>${escape_html(t("relocate.check_btn"))}</button> <button type="button" class="btn btn--emphasis" data-testid="relocate-apply-btn"${attr("disabled", busy() || !hasValidPreview(), true)}${attr("aria-busy", false)}>${escape_html(t("relocate.apply_btn"))}</button></div></form>`);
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
// src/lib/components/RelocateSuggestionDialog.svelte
function RelocateSuggestionDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const uid = props_id($$renderer);
		let { open = false, oldPath, newPath, matched, sampled, onyes, onno } = $$props;
		const titleId = `${uid}-title`;
		const descId = `${uid}-desc`;
		const OLD_SENTINEL = "";
		const NEW_SENTINEL = "";
		const questionParts = derived(() => {
			const rendered = t("relocate.suggest_question", {
				old: OLD_SENTINEL,
				new: NEW_SENTINEL
			});
			const out = [];
			let cursor = 0;
			while (cursor < rendered.length) {
				const nextOld = rendered.indexOf(OLD_SENTINEL, cursor);
				const nextNew = rendered.indexOf(NEW_SENTINEL, cursor);
				let nextIdx = -1;
				let kind = "old";
				if (nextOld >= 0 && (nextNew < 0 || nextOld < nextNew)) {
					nextIdx = nextOld;
					kind = "old";
				} else if (nextNew >= 0) {
					nextIdx = nextNew;
					kind = "new";
				}
				if (nextIdx < 0) {
					out.push({
						kind: "text",
						text: rendered.slice(cursor)
					});
					break;
				}
				if (nextIdx > cursor) out.push({
					kind: "text",
					text: rendered.slice(cursor, nextIdx)
				});
				out.push({
					kind,
					text: kind === "old" ? oldPath : newPath
				});
				cursor = nextIdx + 1;
			}
			return out;
		});
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			ModalDialog($$renderer, {
				titleId,
				descId,
				class: "suggest-relocate-dialog",
				testId: "relocate-suggestion-dialog",
				get open() {
					return open;
				},
				set open($$value) {
					open = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2${attr("id", titleId)} class="dlg__title">${escape_html(t("relocate.suggest_title"))}</h2> <p${attr("id", descId)} class="suggest-question svelte-1oe8dx9" data-testid="relocate-suggest-question"><!--[-->`);
					const each_array = ensure_array_like(questionParts());
					for (let i = 0, $$length = each_array.length; i < $$length; i++) {
						let part = each_array[i];
						if (part.kind === "text") $$renderer.push(`<!--[0-->${escape_html(part.text)}`);
						else $$renderer.push(`<!--[-1--><span class="suggest-path svelte-1oe8dx9" translate="no"${attr("title", part.text)}>${escape_html(part.text)}</span>`);
						$$renderer.push(`<!--]-->`);
					}
					$$renderer.push(`<!--]--></p> <p class="suggest-evidence svelte-1oe8dx9" data-testid="relocate-suggest-evidence">${escape_html(t("relocate.suggest_evidence", {
						matched: formatNumber(matched),
						sampled: formatNumber(sampled)
					}))}</p> <div class="dlg__actions svelte-1oe8dx9"><button type="button" class="btn btn--ghost">${escape_html(t("common.cancel"))}</button> <button type="button" class="btn btn--outline" data-testid="relocate-suggest-no">${escape_html(t("relocate.suggest_no_btn"))}</button> <button type="button" class="btn btn--emphasis" data-initial-focus="" data-testid="relocate-suggest-yes">${escape_html(t("relocate.suggest_yes_btn"))}</button></div>`);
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
export { RelocateFolderDialog as n, RelocateSuggestionDialog as t };

//# sourceMappingURL=RelocateSuggestionDialog.js.map