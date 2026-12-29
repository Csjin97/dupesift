import { a as ensure_array_like, f as attr, g as escape_html, i as derived, r as bind_props, s as props_id, t as attr_class } from "./server2.js";
import { n as goto } from "./navigation.js";
import { t as page } from "./state.js";
import { n as tick } from "./index-server.js";
import { B as runCommand, C as Icon, w as ModalDialog, z as rescanDirectory } from "./progress.js";
import { l as updateSettings, n as BEST_COPY_MODE_OPTIONS, t as settingsStore } from "./settingsStore.svelte.js";
import { t as progressStore } from "./progressStore.svelte.js";
import { h as errorStore, o as t, r as formatNumber } from "./i18n.js";
import { t as reviewBannerStore } from "./reviewBannerStore.js";
// src/lib/components/CommandPalette.svelte
function CommandPalette($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const uid = props_id($$renderer);
		let { open = false } = $$props;
		const titleId = `${uid}-title`;
		const listboxId = `${uid}-listbox`;
		let query = "";
		let activeIndex = 0;
		let busy = false;
		const isRunning = derived(() => progressStore.snapshot?.runState === "running");
		const activePolicy = derived(() => settingsStore.current.bestCopyMode);
		async function runRescanAll() {
			let folders = settingsStore.current.scanFolders;
			if (folders.length === 0) {
				await settingsStore.load();
				folders = settingsStore.current.scanFolders;
			}
			if (folders.length === 0) {
				await goto("/options");
				return;
			}
			for (const folder of folders) await rescanDirectory(folder);
			progressStore.refreshAfterControl();
			errorStore.notify({
				key: "cmd_palette.toast_rescan_all",
				params: { count: folders.length }
			}, { severity: "success" });
		}
		async function runToggleIndexing() {
			const wasRunning = isRunning();
			await runCommand(wasRunning ? "pause" : "start");
			progressStore.refreshAfterControl();
			errorStore.notify({ key: wasRunning ? "cmd_palette.toast_paused" : "cmd_palette.toast_resumed" }, { severity: "success" });
		}
		async function runOpenPolicyCleanup() {
			if (page.url.pathname !== "/") {
				await goto("/");
				await /* @__PURE__ */ tick();
			}
			if (typeof window !== "undefined") {
				if (window.dispatchEvent(new CustomEvent("dupesift:open-policy-cleanup", { cancelable: true }))) reviewBannerStore.requestPolicyCleanup();
			}
		}
		async function runSwitchPolicy(mode) {
			const prev = settingsStore.current;
			const opt = BEST_COPY_MODE_OPTIONS.find((o) => o.value === mode);
			const label = opt ? t(opt.labelKey) : mode;
			if (prev.bestCopyMode === mode) {
				errorStore.notify({
					key: "cmd_palette.toast_policy_already",
					params: { label }
				}, { severity: "info" });
				return;
			}
			settingsStore.update({
				...prev,
				bestCopyMode: mode
			});
			try {
				const saved = await updateSettings((current) => ({
					...current,
					bestCopyMode: mode
				}));
				settingsStore.update(saved);
				errorStore.notify({
					key: "cmd_palette.toast_policy_changed",
					params: { label }
				}, { severity: "success" });
			} catch (err) {
				settingsStore.update(prev);
				throw err;
			}
		}
		const baseCommands = derived(() => {
			const items = [
				{
					id: "nav-dashboard",
					category: "navigate",
					label: t("cmd_palette.nav_dashboard"),
					keywords: t("cmd_palette.kw_dashboard"),
					icon: "all",
					run: () => goto("/dashboard")
				},
				{
					id: "nav-review",
					category: "navigate",
					label: t("cmd_palette.nav_review"),
					keywords: t("cmd_palette.kw_review"),
					icon: "review",
					run: () => goto("/")
				},
				{
					id: "nav-review-exact",
					category: "navigate",
					label: t("cmd_palette.nav_review_exact"),
					keywords: t("cmd_palette.kw_review_exact"),
					icon: "exact",
					run: () => goto("/?trust=EXACT")
				},
				{
					id: "nav-review-reencode",
					category: "navigate",
					label: t("cmd_palette.nav_review_reencode"),
					keywords: t("cmd_palette.kw_review_reencode"),
					icon: "reencode",
					run: () => goto("/?trust=VERY_LIKELY")
				},
				{
					id: "nav-review-possible",
					category: "navigate",
					label: t("cmd_palette.nav_review_possible"),
					keywords: t("cmd_palette.kw_review_possible"),
					icon: "possible",
					run: () => goto("/?trust=POSSIBLE")
				},
				{
					id: "nav-redownloads",
					category: "navigate",
					label: t("cmd_palette.nav_redownloads"),
					keywords: t("cmd_palette.kw_redownloads"),
					icon: "trash",
					run: () => goto("/redownloads")
				},
				{
					id: "nav-options",
					category: "navigate",
					label: t("cmd_palette.nav_options"),
					keywords: t("cmd_palette.kw_options"),
					icon: "options",
					run: () => goto("/options")
				},
				{
					id: "action-policy-cleanup",
					category: "actions",
					label: t("cmd_palette.action_policy_cleanup"),
					keywords: t("cmd_palette.kw_policy_cleanup"),
					icon: "sliders",
					run: runOpenPolicyCleanup
				},
				{
					id: "action-rescan-all",
					category: "actions",
					label: t("cmd_palette.action_rescan_all"),
					keywords: t("cmd_palette.kw_rescan_all"),
					icon: "reencode",
					run: runRescanAll
				},
				{
					id: "action-toggle-indexing",
					category: "actions",
					label: isRunning() ? t("cmd_palette.action_pause") : t("cmd_palette.action_resume"),
					keywords: t("cmd_palette.kw_toggle_indexing"),
					icon: isRunning() ? "pause" : "play",
					run: runToggleIndexing
				}
			];
			const policyKw = t("cmd_palette.kw_policy");
			for (const opt of BEST_COPY_MODE_OPTIONS) {
				const modeLabel = t(opt.labelKey);
				items.push({
					id: `policy-${opt.value}`,
					category: "policy",
					label: t("cmd_palette.policy_prefix", { label: modeLabel }),
					keywords: `${policyKw} ${opt.value} ${modeLabel}`,
					icon: "sliders",
					badge: activePolicy() === opt.value ? t("cmd_palette.active_badge") : void 0,
					run: () => runSwitchPolicy(opt.value)
				});
			}
			return items;
		});
		const filteredItems = derived(() => {
			query.trim();
			return baseCommands();
		});
		const CATEGORY_ORDER = [
			"search",
			"navigate",
			"actions",
			"policy"
		];
		function categoryLabel(category) {
			switch (category) {
				case "search": return t("cmd_palette.group_search");
				case "navigate": return t("cmd_palette.group_navigate");
				case "actions": return t("cmd_palette.group_actions");
				case "policy": return t("cmd_palette.group_policy");
			}
		}
		const groupedItems = derived(() => {
			const groups = [];
			for (const category of CATEGORY_ORDER) {
				const entries = [];
				for (let i = 0; i < filteredItems().length; i += 1) if (filteredItems()[i].category === category) entries.push({
					item: filteredItems()[i],
					flatIndex: i
				});
				if (entries.length > 0) groups.push({
					category,
					label: categoryLabel(category),
					entries
				});
			}
			return groups;
		});
		function optionDomId(id) {
			return `${uid}-opt-${id}`;
		}
		const activeOptionId = derived(() => filteredItems()[activeIndex] ? optionDomId(filteredItems()[activeIndex].id) : void 0);
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			ModalDialog($$renderer, {
				busy,
				titleId,
				class: "cmd-palette",
				testId: "command-palette",
				get open() {
					return open;
				},
				set open($$value) {
					open = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<h2${attr("id", titleId)} class="sr-only">${escape_html(t("cmd_palette.title"))}</h2> <div class="cmd-palette__search svelte-wh9uu8"><span class="cmd-palette__search-icon svelte-wh9uu8" aria-hidden="true">`);
					Icon($$renderer, { name: "search" });
					$$renderer.push(`<!----></span> <input type="search" class="cmd-palette__input svelte-wh9uu8" role="combobox" aria-expanded="true"${attr("aria-controls", listboxId)}${attr("aria-activedescendant", activeOptionId())} aria-autocomplete="list"${attr("aria-label", t("cmd_palette.search_aria"))}${attr("placeholder", t("cmd_palette.placeholder"))} autocomplete="off" spellcheck="false" data-initial-focus="" data-testid="command-palette-input"${attr("value", query)}/> <kbd class="cmd-palette__kbd svelte-wh9uu8" aria-hidden="true">Esc</kbd></div> <div${attr("id", listboxId)} class="cmd-palette__list svelte-wh9uu8" role="listbox"${attr("aria-label", t("cmd_palette.results_aria"))}>`);
					if (groupedItems().length === 0) $$renderer.push(`<!--[0--><p class="cmd-palette__empty svelte-wh9uu8">${escape_html(t("cmd_palette.empty"))}</p>`);
					else {
						$$renderer.push(`<!--[-1--><!--[-->`);
						const each_array = ensure_array_like(groupedItems());
						for (let $$index_1 = 0, $$length = each_array.length; $$index_1 < $$length; $$index_1++) {
							let group = each_array[$$index_1];
							const groupLabelId = `${uid}-grp-${group.category}`;
							$$renderer.push(`<div class="cmd-palette__group svelte-wh9uu8" role="group"${attr("aria-labelledby", groupLabelId)}><div${attr("id", groupLabelId)} class="cmd-palette__group-label svelte-wh9uu8" role="presentation">${escape_html(group.label)}</div> <!--[-->`);
							const each_array_1 = ensure_array_like(group.entries);
							for (let $$index = 0, $$length = each_array_1.length; $$index < $$length; $$index++) {
								let entry = each_array_1[$$index];
								const isActive = entry.flatIndex === activeIndex;
								$$renderer.push(`<button type="button" role="option"${attr("id", optionDomId(entry.item.id))}${attr_class("cmd-palette__item svelte-wh9uu8", void 0, { "cmd-palette__item--active": isActive })}${attr("aria-selected", isActive)} tabindex="-1"${attr("data-testid", `cmd-item-${entry.item.id}`)}><span class="cmd-palette__item-icon svelte-wh9uu8" aria-hidden="true">`);
								Icon($$renderer, { name: entry.item.icon });
								$$renderer.push(`<!----></span> <span class="cmd-palette__item-label svelte-wh9uu8"${attr("title", entry.item.label)}>${escape_html(entry.item.label)}</span> `);
								if (entry.item.badge) $$renderer.push(`<!--[0--><span class="cmd-palette__item-badge svelte-wh9uu8">${escape_html(entry.item.badge)}</span>`);
								else $$renderer.push("<!--[-1-->");
								$$renderer.push(`<!--]--></button>`);
							}
							$$renderer.push(`<!--]--></div>`);
						}
						$$renderer.push(`<!--]-->`);
					}
					$$renderer.push(`<!--]--></div> <footer class="cmd-palette__foot svelte-wh9uu8"><span class="cmd-palette__hint">${escape_html(t("cmd_palette.hint_nav"))}</span> <span class="cmd-palette__count svelte-wh9uu8" role="status" aria-live="polite">${escape_html(t("cmd_palette.results_count", { count: formatNumber(filteredItems().length) }))}</span></footer>`);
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
export { CommandPalette as default };

//# sourceMappingURL=CommandPalette.js.map