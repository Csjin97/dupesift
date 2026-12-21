import "./server2.js";
// src/lib/stores/shutdownStore.svelte.ts
var state = {
	confirmOpen: false,
	error: ""
};
function request() {
	state.error = "";
	state.confirmOpen = true;
}
function close() {
	state.confirmOpen = false;
	state.error = "";
}
function setError(message) {
	state.error = message;
}
var shutdownStore = {
	get confirmOpen() {
		return state.confirmOpen;
	},
	set confirmOpen(open) {
		state.confirmOpen = open;
		if (!open) state.error = "";
	},
	get error() {
		return state.error;
	},
	request,
	close,
	setError
};
export { shutdownStore as t };

//# sourceMappingURL=shutdownStore.svelte.js.map