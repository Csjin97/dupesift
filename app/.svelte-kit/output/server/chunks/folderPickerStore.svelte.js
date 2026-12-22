import "./server2.js";
import { A as listDirectories, P as registerWebFolderPicker } from "./progress.js";
import { o as t, p as normalizeError, s as translateCode } from "./i18n.js";
// src/lib/stores/folderPickerStore.svelte.ts
var isOpen = false;
var currentPath = "";
var basePath = "";
var parentPath = null;
var entries = [];
var selectedPath = "";
var loading = false;
var error = null;
var activeResolver = null;
var navSeq = 0;
var folderPickerStore = {
	get isOpen() {
		return isOpen;
	},
	get currentPath() {
		return currentPath;
	},
	get basePath() {
		return basePath;
	},
	get parentPath() {
		return parentPath;
	},
	get entries() {
		return entries;
	},
	get selectedPath() {
		return selectedPath;
	},
	get loading() {
		return loading;
	},
	get error() {
		return error;
	},
	open(initialPath) {
		if (activeResolver) {
			activeResolver(null);
			activeResolver = null;
		}
		isOpen = true;
		currentPath = "";
		parentPath = null;
		entries = [];
		error = null;
		selectedPath = "";
		const { promise, resolve } = Promise.withResolvers();
		activeResolver = resolve;
		this.navigateTo(initialPath);
		return promise;
	},
	async navigateTo(path) {
		const seq = ++navSeq;
		loading = true;
		error = null;
		try {
			const res = await listDirectories(path);
			if (seq !== navSeq || !isOpen) return;
			currentPath = res.currentPath;
			basePath = res.basePath;
			parentPath = res.parentPath;
			entries = res.entries;
			selectedPath = res.currentPath;
			if (!res.exists || !res.readable) error = translateCode("folder_picker", res.code, res.params) || res.error || t("folder_picker.error_open");
		} catch (err) {
			if (seq !== navSeq || !isOpen) return;
			error = t("folder_picker.error_load", { error: normalizeError(err).message });
		} finally {
			if (seq === navSeq) loading = false;
		}
	},
	select(path) {
		selectedPath = path;
	},
	confirm() {
		if (loading || error) return;
		const chosen = selectedPath || currentPath;
		if (!chosen) return;
		navSeq += 1;
		loading = false;
		isOpen = false;
		if (activeResolver) {
			activeResolver(chosen);
			activeResolver = null;
		}
	},
	cancel() {
		navSeq += 1;
		loading = false;
		isOpen = false;
		if (activeResolver) {
			activeResolver(null);
			activeResolver = null;
		}
	}
};
registerWebFolderPicker((initialPath) => folderPickerStore.open(initialPath));
export { folderPickerStore as t };

//# sourceMappingURL=folderPickerStore.svelte.js.map