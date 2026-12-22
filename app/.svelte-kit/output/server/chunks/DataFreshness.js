import { f as attr, g as escape_html } from "./server2.js";
import { t as progressStore } from "./progressStore.svelte.js";
import { i as formatTime, o as t } from "./i18n.js";
// src/lib/components/DataFreshness.svelte
function DataFreshness($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		if (progressStore.lastSuccessAt) {
			$$renderer.push(`<!--[0--><p class="freshness svelte-m734ef" data-testid="data-freshness"${attr("role", progressStore.consecutiveErrors > 0 ? "status" : void 0)}>${escape_html(t("freshness.last_success"))} <time class="freshness__time svelte-m734ef"${attr("datetime", new Date(progressStore.lastSuccessAt).toISOString())}>${escape_html(formatTime(progressStore.lastSuccessAt))}</time> `);
			if (progressStore.consecutiveErrors > 0) $$renderer.push(`<!--[0-->· <span class="freshness__stale svelte-m734ef">${escape_html(t("freshness.stale_warning"))}</span>`);
			else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--></p>`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]-->`);
	});
}
export { DataFreshness as t };

//# sourceMappingURL=DataFreshness.js.map