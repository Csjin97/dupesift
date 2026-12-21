// src/lib/components/lazy-shell.ts
function loadCommandPalette() {
	return import("./CommandPalette.js").then((m) => m.default);
}
function loadFolderPickerModal() {
	return import("./FolderPickerModal.js").then((m) => m.default);
}
function loadMissingHoldsDialog() {
	return import("./MissingHoldsDialog.js").then((m) => m.default);
}
export { loadFolderPickerModal as n, loadMissingHoldsDialog as r, loadCommandPalette as t };

//# sourceMappingURL=lazy-shell.js.map