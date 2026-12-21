import { t as ensureLocaleReady } from "../../chunks/i18n.js";
// src/routes/+layout.ts
var prerender = true;
var ssr = false;
async function load() {
	await ensureLocaleReady();
}
export { load, prerender, ssr };

//# sourceMappingURL=_layout.ts.js.map