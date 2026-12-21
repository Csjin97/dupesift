import type CommandPaletteComponent from "./CommandPalette.svelte";
import type FolderPickerModalComponent from "./FolderPickerModal.svelte";
import type MissingHoldsDialogComponent from "./MissingHoldsDialog.svelte";

export function loadCommandPalette(): Promise<typeof CommandPaletteComponent> {
  return import("./CommandPalette.svelte").then((m) => m.default);
}

export function loadFolderPickerModal(): Promise<typeof FolderPickerModalComponent> {
  return import("./FolderPickerModal.svelte").then((m) => m.default);
}

export function loadMissingHoldsDialog(): Promise<typeof MissingHoldsDialogComponent> {
  return import("./MissingHoldsDialog.svelte").then((m) => m.default);
}
