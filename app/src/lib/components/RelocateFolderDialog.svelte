<script lang="ts">
  import { tick } from "svelte";
  import ModalDialog from "./ModalDialog.svelte";
  import { dataSource } from "#lib/app-data.ts";
  import { relocateRefusalMessage } from "#lib/data/rpc-datasource.ts";
  import { pickFolder } from "#lib/ipc/rpc.ts";
  import { hasTranslationKey, t, translateServerError } from "#lib/i18n/index.ts";
  import { formatNumber } from "#lib/model/format.ts";
  import { normalizeError } from "#lib/errors/normalizeError.ts";

  interface RelocatePreviewState {
    path: string;
    files: number;
    staging: number;
  }

  let {
    open = $bindable(false),
    oldPath,
    initialNewPath = "",
    onrelocated,
  }: {
    open?: boolean;
    oldPath: string;
    initialNewPath?: string;
    onrelocated: (result: {
      oldPath: string;
      newPath: string;
      files: number;
      staging: number;
    }) => void;
  } = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const descId = `${uid}-desc`;
  const inputId = `${uid}-new-path`;
  const COUNT_SENTINEL = "\u0000";

  let newPath = $state("");
  let preview = $state<RelocatePreviewState | null>(null);
  let errorMessage = $state("");
  let busyAction = $state<"preview" | "apply" | null>(null);
  let pickingFolder = $state(false);
  let inputEl: HTMLInputElement | null = $state(null);
  let requestSeq = 0;

  const trimmedNewPath = $derived(newPath.trim());
  const busy = $derived(busyAction !== null);
  const hasValidPreview = $derived(preview !== null && preview.path === trimmedNewPath);

  function resetState(prefillNewPath = ""): void {
    requestSeq += 1;
    newPath = prefillNewPath;
    preview = null;
    errorMessage = "";
    busyAction = null;
    pickingFolder = false;
  }

  $effect.pre(() => {
    if (open) {
      // Read oldPath & initialNewPath so reopening for another folder or suggestion resets cleanly.
      void oldPath;
      resetState(initialNewPath);
    } else {
      requestSeq += 1;
    }
  });

  function splitCountText(
    key: "relocate.preview_summary" | "relocate.preview_staging",
  ): [string, string] {
    const rendered = t(key, { count: COUNT_SENTINEL });
    const idx = rendered.indexOf(COUNT_SENTINEL);
    if (idx < 0) return [rendered, ""];
    return [rendered.slice(0, idx), rendered.slice(idx + COUNT_SENTINEL.length)];
  }

  function transportErrorMessage(err: unknown): string {
    const code =
      typeof err === "object" && err !== null && typeof (err as { code?: unknown }).code === "string"
        ? (err as { code: string }).code
        : null;
    if (code && hasTranslationKey(`server_errors.${code.toLowerCase()}`)) {
      if (err instanceof Error && err.message.trim()) return err.message;
      return translateServerError(code) ?? t("relocate.request_failed");
    }
    return t("relocate.request_failed");
  }

  function onPathInput(): void {
    if (preview && preview.path !== newPath.trim()) {
      preview = null;
    }
    errorMessage = "";
  }

  async function browseNewPath(): Promise<void> {
    if (busy || pickingFolder) return;
    pickingFolder = true;
    errorMessage = "";
    const seq = requestSeq;
    let picked: string | null = null;
    try {
      picked = await pickFolder(trimmedNewPath || undefined);
    } catch (err) {
      if (!open || seq !== requestSeq) return;
      errorMessage = t("options.browse_folder_error", { error: normalizeError(err).message });
      return;
    } finally {
      pickingFolder = false;
    }
    if (!open || seq !== requestSeq || !picked) return;
    if (picked.trim() !== preview?.path) {
      preview = null;
    }
    newPath = picked;
    errorMessage = "";
    await tick();
    inputEl?.focus();
  }

  async function runPreview(): Promise<void> {
    const candidate = trimmedNewPath;
    if (busy || pickingFolder || !candidate) return;
    const seq = ++requestSeq;
    busyAction = "preview";
    preview = null;
    errorMessage = "";
    try {
      const outcome = await dataSource.relocateFolder(oldPath, candidate, false);
      if (!open || seq !== requestSeq) return;
      if (outcome.accepted) {
        preview = {
          path: candidate,
          files: outcome.files,
          staging: outcome.staging,
        };
      } else {
        errorMessage = relocateRefusalMessage(outcome.code);
      }
    } catch (err) {
      if (!open || seq !== requestSeq) return;
      errorMessage = transportErrorMessage(err);
    } finally {
      if (seq === requestSeq) {
        busyAction = null;
      }
    }
  }

  async function runApply(): Promise<void> {
    const confirmed = preview;
    if (busy || pickingFolder || !confirmed || confirmed.path !== trimmedNewPath) return;
    const seq = ++requestSeq;
    busyAction = "apply";
    errorMessage = "";
    try {
      const outcome = await dataSource.relocateFolder(oldPath, confirmed.path, true);
      if (!open || seq !== requestSeq) return;
      if (outcome.accepted) {
        busyAction = null;
        open = false;
        onrelocated({
          oldPath,
          newPath: confirmed.path,
          files: outcome.files,
          staging: outcome.staging,
        });
      } else {
        preview = null;
        errorMessage = relocateRefusalMessage(outcome.code);
      }
    } catch (err) {
      if (!open || seq !== requestSeq) return;
      errorMessage = transportErrorMessage(err);
    } finally {
      if (seq === requestSeq) {
        busyAction = null;
      }
    }
  }

  function handleSubmit(event: SubmitEvent): void {
    event.preventDefault();
    void runPreview();
  }
</script>

<ModalDialog
  bind:open
  busy={busy || pickingFolder}
  {titleId}
  {descId}
  class="relocate-dialog"
  testId="relocate-folder-dialog"
>
  <h2 id={titleId} class="dlg__title">{t("relocate.dialog_title")}</h2>
  <p id={descId} class="dlg__desc">{t("relocate.dialog_desc")}</p>

  <div class="relocate-current">
    <span class="relocate-current__label">{t("relocate.old_path_label")}</span>
    <span class="relocate-current__path" translate="no" title={oldPath} data-testid="relocate-old-path">{oldPath}</span>
  </div>

  <form class="relocate-form" onsubmit={handleSubmit}>
    <div class="dlg__field">
      <label for={inputId} class="relocate-field__label">{t("relocate.new_path_label")}</label>
      <div class="relocate-input-row">
        <input
          bind:this={inputEl}
          id={inputId}
          class="input relocate-path-input"
          type="text"
          data-initial-focus
          data-testid="relocate-new-path-input"
          spellcheck="false"
          autocomplete="off"
          autocorrect="off"
          autocapitalize="none"
          enterkeyhint="done"
          disabled={busy || pickingFolder}
          bind:value={newPath}
          oninput={onPathInput}
          placeholder={t("relocate.new_path_placeholder")}
        />
        <button
          type="button"
          class="btn btn--outline relocate-browse-btn"
          data-testid="relocate-browse-btn"
          disabled={busy || pickingFolder}
          onclick={() => void browseNewPath()}
        >
          {t("options.browse_btn")}
        </button>
      </div>
    </div>

    {#if preview && hasValidPreview}
      {@const [summaryBefore, summaryAfter] = splitCountText("relocate.preview_summary")}
      <div class="relocate-preview" role="status" data-testid="relocate-preview">
        <p class="relocate-preview__summary">
          {summaryBefore}<span class="relocate-mono-num" data-testid="relocate-preview-count">{formatNumber(preview.files)}</span>{summaryAfter}
        </p>
        {#if preview.staging > 0}
          {@const [stagingBefore, stagingAfter] = splitCountText("relocate.preview_staging")}
          <p class="relocate-preview__detail" data-testid="relocate-preview-staging">
            {stagingBefore}<span class="relocate-mono-num">{formatNumber(preview.staging)}</span>{stagingAfter}
          </p>
        {/if}
      </div>
    {/if}

    {#if errorMessage}
      <p class="relocate-error" role="alert" data-testid="relocate-error">
        {errorMessage}
      </p>
    {/if}

    <div class="dlg__actions">
      <button
        type="button"
        class="btn btn--outline"
        disabled={busy || pickingFolder}
        onclick={() => {
          if (!busy && !pickingFolder) open = false;
        }}
      >
        {t("common.cancel")}
      </button>
      <button
        type="submit"
        class="btn btn--outline"
        data-testid="relocate-check-btn"
        disabled={busy || pickingFolder || !trimmedNewPath}
        aria-busy={busyAction === "preview"}
      >
        {t("relocate.check_btn")}
      </button>
      <button
        type="button"
        class="btn btn--emphasis"
        data-testid="relocate-apply-btn"
        disabled={busy || pickingFolder || !hasValidPreview}
        aria-busy={busyAction === "apply"}
        onclick={() => void runApply()}
      >
        {t("relocate.apply_btn")}
      </button>
    </div>
  </form>
</ModalDialog>

<style>
  :global(.relocate-dialog) {
    width: min(600px, calc(100% - var(--space-lg) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
  }

  .relocate-current {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    min-width: 0;
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-lg);
  }

  .relocate-current__label {
    font-size: var(--type-caption-uppercase-size);
    font-weight: var(--type-caption-uppercase-weight);
    letter-spacing: var(--type-caption-uppercase-tracking);
    line-height: var(--type-caption-uppercase-line);
    text-transform: var(--type-caption-uppercase-transform);
    color: var(--color-muted-soft);
  }

  .relocate-current__path {
    font-family: var(--font-mono);
    font-size: var(--type-body-sm-size);
    color: var(--color-ink);
    overflow-wrap: anywhere;
  }

  .relocate-form {
    display: flex;
    flex-direction: column;
    gap: var(--space-xs);
    min-width: 0;
  }

  .relocate-field__label {
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
  }

  .relocate-input-row {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    gap: var(--space-xxs);
    min-width: 0;
  }

  .relocate-path-input {
    flex: 1 1 220px;
    min-width: 0;
    font-family: var(--font-mono);
    font-size: var(--control-font-size);
  }

  .relocate-browse-btn {
    flex: none;
    white-space: nowrap;
  }

  .relocate-preview {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-info-border);
    border-radius: var(--radius-lg);
  }

  .relocate-preview__summary {
    margin: 0;
    color: var(--color-ink);
    font-size: var(--type-body-sm-size);
    line-height: var(--type-body-sm-line);
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }

  .relocate-preview__detail {
    margin: 0;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    line-height: var(--type-caption-line);
    font-variant-numeric: tabular-nums;
    overflow-wrap: anywhere;
  }

  .relocate-mono-num {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
  }

  .relocate-error {
    margin: 0;
    padding: var(--space-xxs) var(--space-xs);
    background: var(--color-surface-card);
    border: 1px solid var(--color-warning-border);
    border-radius: var(--radius-lg);
    color: var(--color-warning-text);
    font-size: var(--type-body-sm-size);
    font-weight: var(--font-weight-strong);
    line-height: var(--type-body-sm-line);
    overflow-wrap: anywhere;
  }

  @media (max-width: 720px) {
    :global(.relocate-dialog) {
      width: min(600px, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    }

    .relocate-browse-btn {
      width: 100%;
      min-height: 44px;
    }

    .relocate-form .dlg__actions :global(.btn) {
      min-height: 44px;
    }
  }

  @media (pointer: coarse) {
    .relocate-browse-btn,
    .relocate-form .dlg__actions :global(.btn) {
      min-height: 44px;
    }
  }
</style>
