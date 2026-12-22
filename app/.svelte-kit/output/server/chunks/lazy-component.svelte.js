import "./server2.js";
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
export { createLazyComponent as t };

//# sourceMappingURL=lazy-component.svelte.js.map