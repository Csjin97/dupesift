import type CompareViewComponent from "./CompareView.svelte";
import type BulkDeleteDialogComponent from "./BulkDeleteDialog.svelte";

export function loadCompareView(): Promise<typeof CompareViewComponent> {
  return import("./CompareView.svelte").then((m) => m.default);
}

export function loadBulkDeleteDialog(): Promise<typeof BulkDeleteDialogComponent> {
  return import("./BulkDeleteDialog.svelte").then((m) => m.default);
}
