import { g as escape_html, o as head } from "../../../chunks/server2.js";
import "../../../chunks/index-server.js";
import { o as t } from "../../../chunks/i18n.js";
// src/routes/playground/+page.svelte
function _page($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		head("j6hxly", $$renderer, ($$renderer) => {
			$$renderer.title(($$renderer) => {
				$$renderer.push(`<title>${escape_html(t("playground.head_title"))}</title>`);
			});
		});
		$$renderer.push(`<header class="pg-head"><h1>${escape_html(t("playground.title"))}</h1> <p>${escape_html(t("playground.desc"))}</p></header> <div id="playground"></div>`);
	});
}
export { _page as default };

//# sourceMappingURL=_page.svelte.js.map