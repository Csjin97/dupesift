import { p as clsx, t as attr_class } from "./server2.js";
// src/lib/components/Icon.svelte
function Icon($$renderer, $$props) {
	let { name, class: cls = "" } = $$props;
	$$renderer.push(`<svg${attr_class(clsx(cls))} viewBox="0 0 24 24" width="1em" height="1em" fill="none" stroke="currentColor" stroke-width="1.5" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true" focusable="false">`);
	if (name === "close") $$renderer.push(`<!--[0--><path d="m6 6 12 12M18 6 6 18"></path>`);
	else if (name === "chevron-left") $$renderer.push(`<!--[1--><path d="m15 5-7 7 7 7"></path>`);
	else if (name === "chevron-right") $$renderer.push(`<!--[2--><path d="m9 5 7 7-7 7"></path>`);
	else if (name === "double-left") $$renderer.push(`<!--[3--><path d="m11 6-6 6 6 6m8-12-6 6 6 6"></path>`);
	else if (name === "double-right") $$renderer.push(`<!--[4--><path d="m5 6 6 6-6 6m8-12 6 6-6 6"></path>`);
	else if (name === "review") $$renderer.push(`<!--[5--><path d="M12 2 2 7l10 5 10-5-10-5Z"></path><path d="m2 17 10 5 10-5"></path><path d="m2 12 10 5 10-5"></path>`);
	else if (name === "options") $$renderer.push(`<!--[6--><path d="M4 21v-7M4 10V3M12 21v-9M12 8V3M20 21v-5M20 12V3M1 14h6M9 8h6M17 16h6"></path>`);
	else if (name === "all") $$renderer.push(`<!--[7--><path d="M3 3h7v7H3zM14 3h7v7h-7zM14 14h7v7h-7zM3 14h7v7H3z"></path>`);
	else if (name === "exact") $$renderer.push(`<!--[8--><path d="M5 9h14M5 15h14"></path>`);
	else if (name === "reencode") $$renderer.push(`<!--[9--><path d="M21 2v6h-6M3 12a9 9 0 0 1 15-6.7L21 8M3 22v-6h6M21 12a9 9 0 0 1-15 6.7L3 16"></path>`);
	else if (name === "possible") $$renderer.push(`<!--[10--><circle cx="12" cy="12" r="10"></circle><path d="M9.09 9a3 3 0 0 1 5.83 1c0 2-3 3-3 3"></path><path d="M12 17h.01"></path>`);
	else if (name === "folder") $$renderer.push(`<!--[11--><path d="M3 7a2 2 0 0 1 2-2h4l2 2h8a2 2 0 0 1 2 2v8a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"></path>`);
	else if (name === "trash") $$renderer.push(`<!--[12--><path d="M3 6h18M8 6V4a2 2 0 0 1 2-2h4a2 2 0 0 1 2 2v2m3 0-1 14a2 2 0 0 1-2 2H8a2 2 0 0 1-2-2L5 6"></path>`);
	else if (name === "pending") $$renderer.push(`<!--[13--><circle cx="12" cy="12" r="9"></circle><path d="M12 7v5l3 2"></path>`);
	else if (name === "running") $$renderer.push(`<!--[14--><path d="M22 12h-4l-3 9L9 3l-3 9H2"></path>`);
	else if (name === "done") $$renderer.push(`<!--[15--><path d="M20 6 9 17l-5-5"></path>`);
	else if (name === "failed") $$renderer.push(`<!--[16--><path d="M10.29 3.86 1.82 18a2 2 0 0 0 1.71 3h16.94a2 2 0 0 0 1.71-3L13.71 3.86a2 2 0 0 0-3.42 0z"></path><path d="M12 9v4M12 17h.01"></path>`);
	else if (name === "power") $$renderer.push(`<!--[17--><path d="M18.36 6.64a9 9 0 1 1-12.73 0M12 2v10"></path>`);
	else if (name === "home") $$renderer.push(`<!--[18--><path d="m3 9 9-7 9 7v11a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2z"></path><polyline points="9 22 9 12 15 12 15 22"></polyline>`);
	else if (name === "arrow-up") $$renderer.push(`<!--[19--><line x1="12" y1="19" x2="12" y2="5"></line><polyline points="5 12 12 5 19 12"></polyline>`);
	else if (name === "copy") $$renderer.push(`<!--[20--><rect x="9" y="9" width="13" height="13" rx="2" ry="2"></rect><path d="M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"></path>`);
	else if (name === "lock") $$renderer.push(`<!--[21--><rect x="3" y="11" width="18" height="11" rx="2" ry="2"></rect><path d="M7 11V7a5 5 0 0 1 10 0v4"></path>`);
	else if (name === "search") $$renderer.push(`<!--[22--><circle cx="11" cy="11" r="7"></circle><path d="m20 20-3.5-3.5"></path>`);
	else if (name === "play") $$renderer.push(`<!--[23--><polygon points="6 4 20 12 6 20 6 4"></polygon>`);
	else if (name === "pause") $$renderer.push(`<!--[24--><line x1="8" y1="5" x2="8" y2="19"></line><line x1="16" y1="5" x2="16" y2="19"></line>`);
	else if (name === "sliders") $$renderer.push(`<!--[25--><line x1="4" y1="6" x2="20" y2="6"></line><line x1="4" y1="12" x2="20" y2="12"></line><line x1="4" y1="18" x2="20" y2="18"></line><circle cx="9" cy="6" r="2"></circle><circle cx="15" cy="12" r="2"></circle><circle cx="11" cy="18" r="2"></circle>`);
	else $$renderer.push("<!--[-1-->");
	$$renderer.push(`<!--]--></svg>`);
}
// src/lib/util/lazy-component.svelte.ts
function createLazyComponent(loader) {
	let loaded = null;
	let inFlight = null;
	function ensure() {
		if (loaded) return Promise.resolve(loaded);
		if (!inFlight) inFlight = loader().then((component) => {
			loaded = component;
			return component;
		}).catch((err) => {
			inFlight = null;
			throw err;
		});
		return inFlight;
	}
	return {
		get component() {
			return loaded;
		},
		ensure
	};
}
export { Icon as n, createLazyComponent as t };

//# sourceMappingURL=lazy-component.svelte.js.map