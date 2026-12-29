import { a as ensure_array_like, f as attr, g as escape_html, i as derived, l as stringify, t as attr_class } from "../../../chunks/server2.js";
import { r as onNavigate } from "../../../chunks/navigation.js";
import "../../../chunks/index-server.js";
import { C as Icon, H as statusLabel, V as statusClass, w as ModalDialog } from "../../../chunks/progress.js";
import { h as errorStore, o as t } from "../../../chunks/i18n.js";
import "../../../chunks/reviewBannerStore.js";
import { t as shutdownStore } from "../../../chunks/shutdownStore.svelte.js";
import { t as page } from "../../../chunks/state.js";
import { t as lockStore } from "../../../chunks/lockStore.svelte.js";
import { t as createCopyFeedback } from "../../../chunks/copyFeedback.svelte.js";
import { n as loadFolderPickerModal, t as loadCommandPalette } from "../../../chunks/lazy-shell.js";
import { t as createLazyComponent } from "../../../chunks/lazy-component.svelte.js";
import "../../../chunks/folderPickerStore.svelte.js";
import { t as progressStore } from "../../../chunks/progressStore.svelte.js";
// src/lib/components/BootstrapGate.svelte
function BootstrapGate($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { children } = $$props;
		let busy = false;
		let errorText = "";
		const error = derived(() => errorText);
		derived(() => false);
		$$renderer.push(`<!--[-1--><main class="startup svelte-184qqjl"><section class="startup__panel svelte-184qqjl" aria-labelledby="startup-title"${attr("aria-busy", busy)}><h1 id="startup-title" class="svelte-184qqjl">dupesift</h1> `);
		$$renderer.push(`<!--[-1--><h2 class="svelte-184qqjl">${escape_html(t("bootstrap.checking_title"))}</h2> <p role="status" class="svelte-184qqjl">${escape_html(t("bootstrap.checking_desc"))}</p>`);
		$$renderer.push(`<!--]--> `);
		if (error()) $$renderer.push(`<!--[0--><p class="startup__error svelte-184qqjl" role="alert">${escape_html(error())}</p>`);
		else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--> `);
		$$renderer.push(`<!--[0--><button class="btn btn--ghost startup__shutdown svelte-184qqjl"${attr("disabled", busy, true)}>${escape_html(t("bootstrap.shutdown_btn"))}</button>`);
		$$renderer.push(`<!--]--></section></main>`);
		$$renderer.push(`<!--]-->`);
	});
}
// src/lib/components/ErrorToast.svelte
function ErrorToast($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		const copyFeedback = createCopyFeedback();
		function supportsManualPopover() {
			return typeof HTMLElement !== "undefined" && typeof HTMLElement.prototype.showPopover === "function";
		}
		const hasToasts = derived(() => errorStore.errors.length > 0 || errorStore.notices.length > 0);
		derived(() => {
			let maxErrId = 0;
			let totalErrCount = 0;
			for (const e of errorStore.errors) {
				if (e.id > maxErrId) maxErrId = e.id;
				totalErrCount += e.count;
			}
			let maxNoticeId = 0;
			for (const n of errorStore.notices) if (n.id > maxNoticeId) maxNoticeId = n.id;
			return {
				maxErrId,
				totalErrCount,
				maxNoticeId
			};
		});
		$$renderer.push(`<div${attr("popover", supportsManualPopover() ? "manual" : void 0)} class="toast-stack svelte-n2sgqz" role="status" aria-live="polite"${attr("aria-label", t("toast.aria_stack"))}>`);
		if (!lockStore.isLocked && hasToasts()) {
			$$renderer.push(`<!--[0--><!--[-->`);
			const each_array = ensure_array_like(errorStore.notices);
			for (let index = 0, $$length = each_array.length; index < $$length; index++) {
				let notice = each_array[index];
				$$renderer.push(`<div${attr_class("toast svelte-n2sgqz", void 0, {
					"toast--success": notice.severity === "success",
					"toast--info": notice.severity === "info"
				})} role="group" data-testid="status-toast"><span${attr_class("toast__dot svelte-n2sgqz", void 0, {
					"toast__dot--success": notice.severity === "success",
					"toast__dot--info": notice.severity === "info"
				})} aria-hidden="true"></span> <span class="toast__msg svelte-n2sgqz">${escape_html(notice.message)}</span> <div class="toast__actions svelte-n2sgqz"><button class="chip-btn toast__dismiss svelte-n2sgqz" type="button"${attr("aria-label", t("toast.dismiss_notice_aria"))}>✕</button></div></div>`);
			}
			$$renderer.push(`<!--]--> <!--[-->`);
			const each_array_1 = ensure_array_like(errorStore.errors);
			for (let index = 0, $$length = each_array_1.length; index < $$length; index++) {
				let entry = each_array_1[index];
				$$renderer.push(`<div${attr_class("toast svelte-n2sgqz", void 0, {
					"toast--error": entry.severity === "error",
					"toast--warning": entry.severity === "warning",
					"toast--info": entry.severity === "info"
				})} data-testid="error-toast"><span class="toast__msg svelte-n2sgqz">${escape_html(entry.message)}</span> `);
				if (entry.count > 1) $$renderer.push(`<!--[0--><span class="toast__count svelte-n2sgqz"${attr("aria-label", t("toast.repeat_count", { count: entry.count }))}>×${escape_html(entry.count)}</span>`);
				else $$renderer.push("<!--[-1-->");
				$$renderer.push(`<!--]--> <div class="toast__actions svelte-n2sgqz"><button${attr_class("chip-btn", void 0, { "chip-btn--success": copyFeedback.copiedId === entry.id })} type="button"${attr("aria-label", t("toast.copy_aria"))}>${escape_html(copyFeedback.copiedId === entry.id ? t("toast.copied") : t("toast.copy_log"))}</button> <button class="chip-btn toast__dismiss svelte-n2sgqz" type="button"${attr("aria-label", t("toast.dismiss_aria"))}>✕</button></div></div>`);
			}
			$$renderer.push(`<!--]-->`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></div>`);
	});
}
[
	"a[href]",
	"button:not([disabled])",
	"input:not([disabled])",
	"select:not([disabled])",
	"textarea:not([disabled])",
	"[tabindex]:not([tabindex=\"-1\"])"
].join(", ");
// src/lib/components/ProtocolGate.svelte
function ProtocolGate($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { ping } = $$props;
		const mismatch = derived(() => ping.ok && !ping.compatible ? ping : null);
		if (mismatch()) {
			$$renderer.push(`<!--[0--><dialog class="gate svelte-n47dc1" role="alertdialog" aria-modal="true" aria-labelledby="protocol-gate-title" aria-describedby="protocol-gate-body" closedby="none" tabindex="-1"><div class="gate__panel svelte-n47dc1">`);
			if (mismatch().foreignProduct !== void 0) $$renderer.push(`<!--[0--><h2 id="protocol-gate-title" class="gate__title svelte-n47dc1">${escape_html(t("gates.foreign_product_title"))}</h2> <p id="protocol-gate-body" class="gate__body svelte-n47dc1">${escape_html(t("gates.foreign_product_body", { product: mismatch().foreignProduct }))}</p> <p class="gate__hint svelte-n47dc1">${escape_html(t("gates.foreign_product_hint"))}</p>`);
			else $$renderer.push(`<!--[-1--><h2 id="protocol-gate-title" class="gate__title svelte-n47dc1">${escape_html(t("gates.protocol_mismatch_title"))}</h2> <p id="protocol-gate-body" class="gate__body svelte-n47dc1">${escape_html(t("gates.protocol_mismatch_p1"))} <strong>v${escape_html(mismatch().protocolVersion)}</strong>, ${escape_html(t("gates.protocol_mismatch_p2"))} <strong>v${escape_html(76)}</strong>${escape_html(t("gates.protocol_mismatch_p3"))}</p> <p class="gate__hint svelte-n47dc1">${escape_html(t("gates.protocol_mismatch_hint"))}</p>`);
			$$renderer.push(`<!--]--></div></dialog>`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]-->`);
	});
}
// src/lib/components/ScreenLock.svelte
function ScreenLock($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let pw = "";
		let verifying = false;
		$$renderer.push(`<dialog class="panel svelte-1owbbx" aria-labelledby="lock-title" closedby="none">`);
		if (lockStore.isLocked) {
			$$renderer.push("<!--[0-->");
			Icon($$renderer, {
				name: "lock",
				class: "lock-icon"
			});
			$$renderer.push(`<!----> <h2 id="lock-title" class="panel__title svelte-1owbbx">dupesift</h2> <p class="panel__subtitle svelte-1owbbx">${escape_html(t("screen_lock.locked_title"))}</p> `);
			$$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> <label for="screen-lock-password" class="sr-only">${escape_html(t("screen_lock.password_aria"))}</label> <input id="screen-lock-password" type="password" autofocus="" class="input svelte-1owbbx"${attr("placeholder", t("screen_lock.password_placeholder"))}${attr("value", pw)} autocomplete="current-password" enterkeyhint="done"${attr("aria-label", t("screen_lock.password_aria"))}/> <button class="btn btn--emphasis unlock-btn svelte-1owbbx" type="button"${attr("disabled", verifying, true)}${attr("aria-busy", verifying)}>${escape_html(t("screen_lock.unlock_btn"))}</button> <details class="svelte-1owbbx"><summary class="svelte-1owbbx">${escape_html(t("screen_lock.forgot"))}</summary> <p>${escape_html(t("screen_lock.recover"))}</p></details> <p class="panel__disclaimer svelte-1owbbx">${escape_html(t("screen_lock.disclaimer"))}</p>`);
		} else $$renderer.push("<!--[-1-->");
		$$renderer.push(`<!--]--></dialog>`);
	});
}
// src/lib/components/AppShell.svelte
function AppShell($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		function splitCodeSegments(template) {
			const segments = [];
			const regex = /<code>(.*?)<\/code>/g;
			let lastIndex = 0;
			for (const match of template.matchAll(regex)) {
				const start = match.index ?? 0;
				if (start > lastIndex) segments.push({
					text: template.slice(lastIndex, start),
					code: false
				});
				segments.push({
					text: match[1],
					code: true
				});
				lastIndex = start + match[0].length;
			}
			if (lastIndex < template.length) segments.push({
				text: template.slice(lastIndex),
				code: false
			});
			return segments;
		}
		let { children } = $$props;
		let daemonPing = {
			ok: false,
			error: t("app_shell.ping_before")
		};
		const ping = derived(() => progressStore.consecutiveErrors > 0 ? {
			ok: false,
			error: t("app_shell.ping_disconnected")
		} : daemonPing);
		let isShuttingDown = false;
		let shutdownDone = false;
		let commandPaletteOpen = false;
		const shutdownDoneGuideSegments = derived(() => splitCodeSegments(t("app_shell.shutdown_done_guide")));
		const commandPaletteLoader = createLazyComponent(() => loadCommandPalette());
		const LoadedCommandPalette = derived(() => commandPaletteLoader.component);
		const folderPickerLoader = createLazyComponent(() => loadFolderPickerModal());
		const LoadedFolderPickerModal = derived(() => folderPickerLoader.component);
		const nav = [
			{
				href: "/dashboard",
				key: "nav.dashboard",
				shortKey: "nav.dashboard",
				icon: "all"
			},
			{
				href: "/",
				key: "nav.review",
				shortKey: "nav.review_short",
				icon: "review"
			},
			{
				href: "/options",
				key: "nav.options",
				shortKey: "nav.options",
				icon: "options"
			}
		];
		let isTabletViewport = false;
		const navCollapsed = derived(() => isTabletViewport);
		let statusTipOpen = false;
		let $$settled = true;
		let $$inner_renderer;
		function $$render_inner($$renderer) {
			$$renderer.push(`<div${attr_class("shell svelte-whg6dh", void 0, { "shell--nav-collapsed": navCollapsed() })}><a href="#main-content" class="skip-link">${escape_html(t("app_shell.skip_to_main"))}</a> <aside class="sidebar svelte-whg6dh"><div class="sidebar__head svelte-whg6dh"><div class="sidebar__brand svelte-whg6dh" aria-label="dupesift"><span class="sidebar__brand-mark svelte-whg6dh">D</span> <span class="sidebar__brand-copy svelte-whg6dh"><strong class="svelte-whg6dh">dupesift</strong> <small class="svelte-whg6dh">${escape_html(t("app_shell.brand_tagline"))}</small></span></div> <button class="sidebar__toggle svelte-whg6dh" type="button"${attr("aria-label", navCollapsed() ? t("app_shell.sidebar_expand") : t("app_shell.sidebar_collapse"))}${attr("title", navCollapsed() ? t("app_shell.sidebar_expand") : t("app_shell.sidebar_collapse"))}>`);
			Icon($$renderer, { name: navCollapsed() ? "double-right" : "double-left" });
			$$renderer.push(`<!----></button></div> <button class="sidebar__cmd svelte-whg6dh" type="button"${attr("title", t("app_shell.cmd_palette_aria"))} aria-keyshortcuts="Control+K Meta+K" data-testid="command-palette-trigger">`);
			Icon($$renderer, {
				name: "search",
				class: "sidebar__cmd-icon"
			});
			$$renderer.push(`<!----> <span class="sidebar__cmd-label svelte-whg6dh">${escape_html(t("app_shell.cmd_palette_trigger"))}</span> <kbd class="sidebar__cmd-kbd svelte-whg6dh" aria-hidden="true">Ctrl K</kbd></button> <nav class="sidebar__nav svelte-whg6dh"${attr("aria-label", t("app_shell.primary_nav_aria"))}><!--[-->`);
			const each_array = ensure_array_like(nav);
			for (let $$index = 0, $$length = each_array.length; $$index < $$length; $$index++) {
				let item = each_array[$$index];
				const parent = item.href === "/dashboard" && page.url.pathname === "/redownloads";
				$$renderer.push(`<a${attr_class("sidebar__link svelte-whg6dh", void 0, { "sidebar__link--active": parent || page.url.pathname === item.href })}${attr("aria-current", parent ? "location" : page.url.pathname === item.href ? "page" : void 0)}${attr("href", item.href)}${attr("title", t(item.key))}${attr("aria-label", t(item.key))}>`);
				Icon($$renderer, {
					name: item.icon,
					class: "sidebar__icon"
				});
				$$renderer.push(`<!----> <span class="sidebar__label svelte-whg6dh">${escape_html(t(item.key))}</span> <span class="sidebar__label-compact svelte-whg6dh" aria-hidden="true">${escape_html(t(item.shortKey))}</span></a>`);
			}
			$$renderer.push(`<!--]--></nav> <div class="sidebar__footer svelte-whg6dh"><div class="sidebar__status-wrap svelte-whg6dh"><button type="button" class="sidebar__status svelte-whg6dh"${attr("aria-expanded", statusTipOpen)} aria-controls="sidebar-status-tip"${attr("aria-label", statusLabel(ping()))}${attr("data-tooltip", statusLabel(ping()))}><span${attr_class(`status-dot ${stringify(statusClass(ping(), progressStore.consecutiveErrors > 0))}`, "svelte-whg6dh")} aria-hidden="true"></span> `);
			if (ping().ok) $$renderer.push(`<!--[0--><span class="sidebar__status-version svelte-whg6dh">${escape_html(t("app_shell.status_connected_simple"))}</span>`);
			else $$renderer.push(`<!--[-1--><span class="sidebar__status-version svelte-whg6dh">${escape_html(t("app_shell.status_connecting"))}</span>`);
			$$renderer.push(`<!--]--></button> <span id="sidebar-status-tip"${attr_class("sidebar__status-tip svelte-whg6dh", void 0, { "sidebar__status-tip--open": statusTipOpen })} role="status" aria-live="polite">${escape_html(statusLabel(ping()))}</span></div></div></aside> <main id="main-content" class="shell__main svelte-whg6dh" tabindex="-1">`);
			{
				function failed($$renderer, _error, reset) {
					$$renderer.push(`<div class="boundary-fallback svelte-whg6dh" role="alert"><p class="boundary-fallback__msg svelte-whg6dh">${escape_html(t("app_shell.boundary_error"))}</p> <button class="btn btn--outline" type="button">${escape_html(t("app_shell.retry"))}</button></div>`);
				}
				$$renderer.boundary({ failed }, ($$renderer) => {
					$$renderer.push(`<!--[-->`);
					children($$renderer);
					$$renderer.push(`<!---->`);
					$$renderer.push(`<!--]-->`);
				});
			}
			$$renderer.push(`</main> `);
			ErrorToast($$renderer, {});
			$$renderer.push(`<!----> `);
			ProtocolGate($$renderer, { ping: ping() });
			$$renderer.push(`<!----> `);
			ScreenLock($$renderer, {});
			$$renderer.push(`<!----> `);
			if (LoadedCommandPalette()) {
				$$renderer.push("<!--[0-->");
				if (LoadedCommandPalette()) {
					$$renderer.push("<!--[-->");
					LoadedCommandPalette()($$renderer, {
						get open() {
							return commandPaletteOpen;
						},
						set open($$value) {
							commandPaletteOpen = $$value;
							$$settled = false;
						}
					});
					$$renderer.push("<!--]-->");
				} else {
					$$renderer.push("<!--[!-->");
					$$renderer.push("<!--]-->");
				}
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			if (LoadedFolderPickerModal()) {
				$$renderer.push("<!--[0-->");
				if (LoadedFolderPickerModal()) {
					$$renderer.push("<!--[-->");
					LoadedFolderPickerModal()($$renderer, {});
					$$renderer.push("<!--]-->");
				} else {
					$$renderer.push("<!--[!-->");
					$$renderer.push("<!--]-->");
				}
			} else $$renderer.push("<!--[-1-->");
			$$renderer.push(`<!--]--> `);
			ModalDialog($$renderer, {
				busy: isShuttingDown,
				unstyled: true,
				titleId: "shutdown-modal-title",
				class: "shutdown-modal",
				onclose: () => {
					shutdownStore.setError("");
				},
				get open() {
					return shutdownStore.confirmOpen;
				},
				set open($$value) {
					shutdownStore.confirmOpen = $$value;
					$$settled = false;
				},
				children: ($$renderer) => {
					$$renderer.push(`<div class="shutdown-modal__icon svelte-whg6dh">`);
					Icon($$renderer, { name: "power" });
					$$renderer.push(`<!----></div> <h2 id="shutdown-modal-title" class="shutdown-modal__title svelte-whg6dh">${escape_html(t("app_shell.shutdown_modal_title"))}</h2> <p class="shutdown-modal__desc svelte-whg6dh">${escape_html(t("app_shell.shutdown_modal_desc1"))}<br/> ${escape_html(t("app_shell.shutdown_modal_desc2"))}</p> `);
					if (shutdownStore.error) $$renderer.push(`<!--[0--><p class="shutdown-modal__error svelte-whg6dh" role="alert" data-testid="shutdown-error">${escape_html(shutdownStore.error)}</p>`);
					else $$renderer.push("<!--[-1-->");
					$$renderer.push(`<!--]--> <div class="shutdown-modal__actions svelte-whg6dh"><button class="btn btn--outline svelte-whg6dh" type="button" autofocus=""${attr("disabled", isShuttingDown, true)}>${escape_html(t("app_shell.cancel"))}</button> <button class="btn btn--danger svelte-whg6dh" type="button"${attr("disabled", isShuttingDown, true)}${attr("aria-busy", isShuttingDown)}>${escape_html(t("app_shell.shutdown_modal_confirm"))}</button></div>`);
				},
				$$slots: { default: true }
			});
			$$renderer.push(`<!----> `);
			ModalDialog($$renderer, {
				open: shutdownDone,
				busy: true,
				role: "alertdialog",
				keepMounted: true,
				unstyled: true,
				titleId: "shutdown-done-title",
				class: "shutdown-done-card",
				children: ($$renderer) => {
					$$renderer.push(`<div class="shutdown-done-card__badge svelte-whg6dh">`);
					Icon($$renderer, { name: "power" });
					$$renderer.push(`<!----></div> <h2 id="shutdown-done-title" class="shutdown-done-card__title svelte-whg6dh">${escape_html(t("app_shell.shutdown_done_title"))}</h2> <p class="shutdown-done-card__desc svelte-whg6dh">${escape_html(t("app_shell.shutdown_done_desc1"))}<br/> ${escape_html(t("app_shell.shutdown_done_desc2"))}</p> <div class="shutdown-done-card__guide svelte-whg6dh"><!--[-->`);
					const each_array_1 = ensure_array_like(shutdownDoneGuideSegments());
					for (let i = 0, $$length = each_array_1.length; i < $$length; i++) {
						let segment = each_array_1[i];
						if (segment.code) $$renderer.push(`<!--[0--><code>${escape_html(segment.text)}</code>`);
						else $$renderer.push(`<!--[-1-->${escape_html(segment.text)}`);
						$$renderer.push(`<!--]-->`);
					}
					$$renderer.push(`<!--]--></div>`);
				},
				$$slots: { default: true }
			});
			$$renderer.push(`<!----></div>`);
		}
		do {
			$$settled = true;
			$$inner_renderer = $$renderer.copy();
			$$render_inner($$inner_renderer);
		} while (!$$settled);
		$$renderer.subsume($$inner_renderer);
	});
}
// src/routes/(app)/+layout.svelte
function _layout($$renderer, $$props) {
	$$renderer.component(($$renderer) => {
		let { children } = $$props;
		onNavigate((navigation) => {
			if (typeof document === "undefined" || typeof document.startViewTransition !== "function" || navigation.from?.url.pathname === navigation.to?.url.pathname) return;
			if (typeof window !== "undefined" && window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
			return new Promise((resolve) => {
				document.startViewTransition(async () => {
					resolve();
					await navigation.complete;
				});
			});
		});
		BootstrapGate($$renderer, {
			children: ($$renderer) => {
				AppShell($$renderer, {
					children: ($$renderer) => {
						children($$renderer);
						$$renderer.push(`<!---->`);
					},
					$$slots: { default: true }
				});
			},
			$$slots: { default: true }
		});
	});
}
export { _layout as default };

//# sourceMappingURL=_layout.svelte.js.map