import { f as attr, p as clsx, r as bind_props, t as attr_class } from "./server2.js";
// src/lib/components/ModalDialog.svelte
function ModalDialog($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { open = false, busy = false, titleId, descId, role, keepMounted = false, unstyled = false, class: className = "", testId, onclose: onCloseCallback, onkeydown, children } = $$props;
		$$renderer.push(`<dialog${attr_class(clsx(unstyled ? className : `dlg__content ${className}`.trim()))}${attr("data-testid", testId)}${attr("role", role)}${attr("aria-labelledby", titleId)}${attr("aria-describedby", descId)} aria-modal="true"${attr("closedby", busy ? "none" : "any")}>`);
		if (open || keepMounted) {
			$$renderer.push("<!--[0-->");
			children($$renderer);
			$$renderer.push(`<!---->`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></dialog>`);
		bind_props($$props, { open });
	});
}
export { ModalDialog as t };

//# sourceMappingURL=ModalDialog.js.map