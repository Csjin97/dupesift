import { a as ensure_array_like, f as attr, g as escape_html, r as bind_props, s as props_id } from "./server2.js";
import { T as delayedFlag, w as ModalDialog } from "./progress.js";
import { i as formatTime, n as formatDate, o as t } from "./i18n.js";
// src/lib/components/MissingHoldsDialog.svelte
function MissingHoldsDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const uid = props_id($$renderer);
		let { open = false, onresolved } = $$props;
		const titleId = `${uid}-title`;
		const descId = `${uid}-desc`;
		let holds = [];
		let loading = false;
		delayedFlag(() => loading);
		let resolvingKey = null;
		function formatTimestamp(sec) {
			if (!sec || sec <= 0) return t("missing_holds.last_online_unknown");
			const ms = sec * 1e3;
			return `${formatDate(ms)} ${formatTime(ms)}`;
		}
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			ModalDialog($$renderer, {
				busy: false,
				titleId,
				descId,
				class: "missing-holds-dialog",
				testId: "missing-holds-dialog",
				get open() {
					return open;
				},
				set open($$value) {
					open = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2${attr("id", titleId)} class="dlg__title">${escape_html(t("missing_holds.dialog_title"))}</h2> <p${attr("id", descId)} class="dlg__desc">${escape_html(t("missing_holds.dialog_desc"))}</p> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					$$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> `);
					if (holds.length === 0) $$renderer.push(`<!--[1--><p class="dlg__empty svelte-1xpb65m" data-testid="missing-holds-empty">${escape_html(t("missing_holds.empty"))}</p>`);
					else {
						$$renderer.push(`<!--[-1--><ul class="missing-holds-list svelte-1xpb65m" data-testid="missing-holds-list"><!--[-->`);
						const each_array = ensure_array_like(holds);
						for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
							let hold = each_array[$$index];
							$$renderer.push(`<li class="missing-hold-item svelte-1xpb65m" data-testid="missing-hold-item"><div class="missing-hold__path-wrap svelte-1xpb65m"><span class="missing-hold__path svelte-1xpb65m"${attr("title", hold.dirPath)} translate="no">${escape_html(hold.dirPath)}</span></div> <div class="missing-hold__meta svelte-1xpb65m"><div class="missing-hold__meta-item svelte-1xpb65m"><span class="missing-hold__label svelte-1xpb65m">${escape_html(t("missing_holds.col_files"))}</span> <span class="missing-hold__val num-unit svelte-1xpb65m">${escape_html(t("missing_holds.files_count", { count: hold.fileCount }))}</span></div> <div class="missing-hold__meta-item svelte-1xpb65m"><span class="missing-hold__label svelte-1xpb65m">${escape_html(t("missing_holds.col_first_seen"))}</span> <span class="missing-hold__val svelte-1xpb65m">${escape_html(formatTimestamp(hold.firstSeenAt))}</span></div> <div class="missing-hold__meta-item svelte-1xpb65m"><span class="missing-hold__label svelte-1xpb65m">${escape_html(t("missing_holds.col_last_online"))}</span> <span class="missing-hold__val svelte-1xpb65m">${escape_html(formatTimestamp(hold.lastOnlineAt))}</span></div></div> <div class="missing-hold__actions svelte-1xpb65m"><div class="missing-hold__action-col svelte-1xpb65m"><button type="button" class="btn btn--outline"${attr("disabled", false, true)}${attr("aria-busy", resolvingKey === hold.dirKey && false)} data-testid="missing-hold-confirm-removed">${escape_html(t("missing_holds.action_confirm_removed"))}</button> <span class="missing-hold__action-hint svelte-1xpb65m">${escape_html(t("missing_holds.action_confirm_removed_hint"))}</span></div> <div class="missing-hold__action-col svelte-1xpb65m"><button type="button" class="btn btn--emphasis"${attr("disabled", false, true)}${attr("aria-busy", resolvingKey === hold.dirKey && false)} data-testid="missing-hold-keep">${escape_html(t("missing_holds.action_keep"))}</button> <span class="missing-hold__action-hint svelte-1xpb65m">${escape_html(t("missing_holds.action_keep_hint"))}</span></div></div></li>`);
						}
						$$renderer.push(`<!--]--></ul>`);
					}
					$$renderer.push(`<!--]--> <div class="dlg__actions"><button type="button" class="btn btn--outline"${attr("disabled", false, true)}>${escape_html(t("common.close"))}</button></div>`);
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
export { MissingHoldsDialog as default };

//# sourceMappingURL=MissingHoldsDialog.js.map