import "./server2.js";
function delayedFlag(source, showDelayMs = 200, minVisibleMs = 300) {
	let shown = false;
	return { get current() {
		return shown;
	} };
}
export { delayedFlag as t };

//# sourceMappingURL=delayed-flag.svelte.js.map