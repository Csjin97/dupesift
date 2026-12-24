<script lang="ts">
  import Icon from "#lib/components/Icon.svelte";
  import ModalDialog from "#lib/components/ModalDialog.svelte";
  import { folderPickerStore } from "../stores/folderPickerStore.svelte";
  import { t } from "#lib/i18n/index.ts";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";
  import { isPlainEnter } from "#lib/model/keyboard.ts";
  const showLoading = delayedFlag(() => folderPickerStore.loading);

  let pathInput = $state("");

  $effect(() => {
    if (folderPickerStore.isOpen) {
      pathInput = folderPickerStore.currentPath;
    }
  });

  function handleKeydown(e: KeyboardEvent) {
    if (!folderPickerStore.isOpen || e.defaultPrevented) return;
    const target = e.target as HTMLElement | null;
    if (
      target?.closest?.('input, textarea, select, button, a[href], [role="option"], [role="button"]')
    ) {
      return;
    }
    if (isPlainEnter(e)) {
      e.preventDefault();
      folderPickerStore.confirm();
    }
  }

  function submitPathInput() {
    if (pathInput.trim()) {
      void folderPickerStore.navigateTo(pathInput.trim());
    }
  }
</script>

<ModalDialog
  open={folderPickerStore.isOpen}
  titleId="fpm-title"
  class="fpm-modal"
  onkeydown={handleKeydown}
  onclose={() => {
    if (folderPickerStore.isOpen) folderPickerStore.cancel();
  }}
>
    <div class="fpm-header">
        <div>
          <h2 id="fpm-title" class="fpm-title">{t("folder_picker.modal_title")}</h2>
          <span class="fpm-subtitle">{t("folder_picker.modal_subtitle")}</span>
        </div>
        <button
          class="fpm-close-btn"
          type="button"
          onclick={() => folderPickerStore.cancel()}
          aria-label={t("common.close")}
        >
          ✕
        </button>
      </div>

      <div class="fpm-nav-bar">
        <button
          class="btn btn--outline fpm-icon-btn"
          type="button"
          title={t("folder_picker.base_path_title")}
          aria-label={t("folder_picker.base_path_title")}
          onclick={() => folderPickerStore.navigateTo(folderPickerStore.basePath)}
        >
          <Icon name="home" />
        </button>
        <button
          class="btn btn--outline fpm-icon-btn"
          type="button"
          title={t("folder_picker.parent_title")}
          aria-label={t("folder_picker.parent_title")}
          disabled={!folderPickerStore.parentPath}
          onclick={() => {
            if (folderPickerStore.parentPath) {
              void folderPickerStore.navigateTo(folderPickerStore.parentPath);
            }
          }}
        >
          <Icon name="arrow-up" />
        </button>
        <label for="fpm-path-input" class="sr-only">{t("folder_picker.path_placeholder")}</label>
        <!-- svelte-ignore a11y_autofocus -->
        <input
          id="fpm-path-input"
          class="input fpm-path-input"
          type="text"
          autofocus
          spellcheck="false"
          autocomplete="off"
          autocorrect="off"
          autocapitalize="none"
          enterkeyhint="go"
          bind:value={pathInput}
          onkeydown={(e) => isPlainEnter(e) && submitPathInput()}
          placeholder={t("folder_picker.path_placeholder")}
        />
        <button
          class="btn btn--outline"
          type="button"
          onclick={submitPathInput}
        >
          {t("folder_picker.navigate_btn")}
        </button>
      </div>

      {#if folderPickerStore.basePath}
        <div class="fpm-badge-bar">
          <span class="fpm-badge" title={folderPickerStore.basePath}>
            {t("folder_picker.root_badge", { path: "" })}<code translate="no" title={folderPickerStore.basePath}>{folderPickerStore.basePath}</code>
          </span>
        </div>
      {/if}

      <div class="fpm-body">
        {#if showLoading.current}
          <div class="fpm-state" role="status">
            <span class="fpm-spinner"></span>
            <span>{t("folder_picker.loading_dirs")}</span>
          </div>
        {:else if folderPickerStore.error}
          <div class="fpm-state fpm-state--error" role="alert">
            <p>⚠ {folderPickerStore.error}</p>
            {#if folderPickerStore.basePath && folderPickerStore.currentPath !== folderPickerStore.basePath}
              <button
                class="btn btn--outline"
                type="button"
                onclick={() => folderPickerStore.navigateTo(folderPickerStore.basePath)}
              >
                {t("folder_picker.back_to_base", { path: folderPickerStore.basePath })}
              </button>
            {/if}
          </div>
        {:else if folderPickerStore.entries.length === 0}
          <div class="fpm-state fpm-state--empty">
            <p>{t("folder_picker.empty")}</p>
            <p class="fpm-hint">{t("folder_picker.empty_hint")}</p>
          </div>
        {:else}
          <ul class="fpm-list" aria-labelledby="fpm-title">
            {#each folderPickerStore.entries as entry (entry.path)}
              <li
                class="fpm-item"
                class:fpm-item--selected={folderPickerStore.selectedPath === entry.path}
              >
                <button
                  type="button"
                  class="fpm-item__main"
                  aria-pressed={folderPickerStore.selectedPath === entry.path}
                  onclick={() => folderPickerStore.select(entry.path)}
                  ondblclick={() => folderPickerStore.navigateTo(entry.path)}
                  onkeydown={(e) => {
                    if (isPlainEnter(e)) {
                      e.preventDefault();
                      e.stopPropagation();
                      folderPickerStore.select(entry.path);
                      void folderPickerStore.navigateTo(entry.path);
                    }
                  }}
                >
                  <span class="fpm-item__icon"><Icon name="folder" /></span>
                  <span class="fpm-item__name" translate="no" title={entry.path}>{entry.name}</span>
                </button>
                <div>
                  {#if entry.hasSubdirs}
                    <button
                      class="btn btn--ghost fpm-open-btn"
                      type="button"
                      title={t("folder_picker.enter_sub_title")}
                      onclick={() => void folderPickerStore.navigateTo(entry.path)}
                    >
                      {t("folder_picker.open_btn")}
                    </button>
                  {/if}
                </div>
              </li>
            {/each}
          </ul>
        {/if}
      </div>

      <div class="fpm-footer">
        <div class="fpm-chosen-preview">
          <span class="fpm-chosen-label">{t("folder_picker.chosen_label")}</span>
          <span class="fpm-chosen-val" translate="no" title={folderPickerStore.selectedPath || folderPickerStore.currentPath}>
            {folderPickerStore.selectedPath || folderPickerStore.currentPath || t("folder_picker.no_path_selected")}
          </span>
        </div>
        <div class="fpm-actions">
          <button
            class="btn btn--outline"
            type="button"
            onclick={() => folderPickerStore.cancel()}
          >
            {t("common.cancel")}
          </button>
          <button
            class="btn btn--emphasis"
            type="button"
            disabled={folderPickerStore.loading || Boolean(folderPickerStore.error) || (!folderPickerStore.selectedPath && !folderPickerStore.currentPath)}
            onclick={() => folderPickerStore.confirm()}
          >
            {t("folder_picker.select_current")}
          </button>
        </div>
      </div>
</ModalDialog>

<style>
  :global(dialog.dlg__content.fpm-modal) {
    width: min(640px, calc(100% - var(--space-lg) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    max-width: 640px;
    height: min(520px, calc(100dvh - var(--space-lg) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px)));
    max-height: none;
    padding: 0;
    gap: 0;
    background: var(--color-canvas-soft);
    overflow: hidden;
  }

  .fpm-header {
    display: flex;
    justify-content: space-between;
    align-items: flex-start;
    flex-shrink: 0;
    gap: var(--space-xxs);
    padding: clamp(12px, 3vw, 16px) clamp(12px, 3.5vw, 20px) 12px;
    border-bottom: 1px solid var(--color-hairline);
  }

  .fpm-header > div {
    min-width: 0;
  }

  .fpm-title {
    font-size: var(--type-title-md-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
    margin: 0;
  }

  .fpm-subtitle {
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    margin-top: 2px;
    display: block;
  }

  .fpm-close-btn {
    display: inline-grid;
    place-items: center;
    min-width: 28px;
    min-height: 28px;
    background: transparent;
    border: none;
    color: var(--color-muted);
    font-size: var(--type-title-sm-size);
    cursor: pointer;
    padding: var(--space-xxxs) var(--space-xxs);
    border-radius: var(--radius-md);
    line-height: 1;
  }

  .fpm-close-btn:hover {
    color: var(--color-ink);
    background: var(--color-surface-hover);
  }

  @media (pointer: coarse), (max-width: 720px) {
    .fpm-close-btn {
      min-inline-size: 44px;
      min-block-size: 44px;
    }
  }

  .fpm-nav-bar {
    display: flex;
    flex-wrap: wrap;
    align-items: center;
    flex-shrink: 0;
    gap: var(--space-xxs);
    padding: 12px clamp(12px, 3.5vw, 20px) 6px;
  }

  .fpm-icon-btn {
    padding: 6px 10px;
    font-size: var(--type-body-md-size);
    flex: none;
  }

  .fpm-path-input {
    flex: 1 1 140px;
    min-width: 0;
    font-family: var(--font-mono);
    font-size: var(--control-font-size);
    padding: 6px 10px;
  }

  .fpm-badge-bar {
    flex-shrink: 0;
    min-width: 0;
    padding: 0 clamp(12px, 3.5vw, 20px) 8px;
  }

  .fpm-badge {
    display: -webkit-box;
    -webkit-line-clamp: 2;
    line-clamp: 2;
    -webkit-box-orient: vertical;
    overflow: hidden;
    max-width: 100%;
    font-size: var(--type-caption-uppercase-size);
    color: var(--color-muted-soft);
  }

  .fpm-badge code {
    color: var(--color-ink);
    background: var(--color-surface-hover);
    border: 1px solid var(--color-hairline);
    font-family: var(--font-mono);
    padding: 1px 6px;
    border-radius: var(--radius-xs);
    overflow-wrap: anywhere;
  }

  .fpm-body {
    flex: 1 1 auto;
    min-height: 0;
    overflow-y: auto;
    overscroll-behavior: contain;
    background: var(--color-canvas);
    border-top: 1px solid var(--color-hairline);
    border-bottom: 1px solid var(--color-hairline);
  }

  .fpm-list {
    list-style: none;
    margin: 0;
    padding: 6px 0;
  }

  .fpm-item {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: 8px;
    padding: 4px 12px 4px 16px;
    user-select: none;
  }

  .fpm-item:hover {
    background: var(--color-surface-hover);
  }

  .fpm-item--selected {
    background: var(--color-surface-hover);
    box-shadow: inset 0 0 0 2px var(--color-selection-ring);
  }
  @media (forced-colors: active) {
    .fpm-item--selected {
      outline: 2px solid Highlight;
      outline-offset: -2px;
    }
  }

  .fpm-item__main {
    display: flex;
    align-items: center;
    gap: 10px;
    flex: 1 1 auto;
    min-width: 0;
    padding: 4px;
    background: transparent;
    border: none;
    color: inherit;
    text-align: left;
    cursor: pointer;
    border-radius: var(--radius-sm);
  }

  .fpm-item__icon {
    font-size: var(--type-title-sm-size);
    flex: none;
  }

  .fpm-item__name {
    font-size: var(--type-body-md-size);
    color: var(--color-ink);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .fpm-open-btn {
    padding: 3px 8px;
    font-size: var(--type-caption-size);
    color: var(--color-muted);
    white-space: nowrap;
    flex-shrink: 0;
  }

  .fpm-open-btn:hover {
    color: var(--color-ink);
  }

  .fpm-state {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    height: 100%;
    padding: 30px;
    text-align: center;
    gap: 12px;
    color: var(--color-muted);
  }

  .fpm-state--error {
    color: var(--color-warning-text);
  }

  .fpm-state--error p {
    margin: 0;
    max-width: 100%;
    overflow-wrap: anywhere;
  }

  .fpm-state--error .btn {
    max-width: 100%;
    white-space: normal;
    overflow-wrap: anywhere;
    text-align: center;
  }

  .fpm-state--empty .fpm-hint {
    font-size: var(--type-caption-size);
    color: var(--color-muted-soft);
  }

  .fpm-spinner {
    width: 24px;
    height: 24px;
    border: 3px solid var(--color-hairline);
    border-top-color: var(--color-info-border);
    border-radius: var(--radius-full);
    animation: fpm-spin 0.8s linear infinite;
  }

  @keyframes fpm-spin {
    to {
      transform: rotate(360deg);
    }
  }

  @media (prefers-reduced-motion: reduce) {
    .fpm-spinner {
      animation: none;
    }
  }

  .fpm-footer {
    display: flex;
    align-items: center;
    justify-content: space-between;
    flex-shrink: 0;
    gap: 12px;
    padding: 14px clamp(12px, 3.5vw, 20px) max(14px, env(safe-area-inset-bottom, 0px));
    background: var(--color-canvas-soft);
  }

  @media (max-height: 520px) {
    :global(dialog.dlg__content.fpm-modal) {
      overflow-y: auto;
    }
    .fpm-body {
      min-height: 120px;
    }
  }

  @media (max-width: 720px) {
    :global(dialog.dlg__content.fpm-modal) {
      width: min(640px, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
      height: min(580px, calc(100dvh - var(--space-sm) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px)));
      padding: 0;
    }
    .fpm-footer {
      flex-direction: column;
      align-items: stretch;
    }
    .fpm-actions {
      flex-wrap: wrap;
      justify-content: flex-end;
    }
  }

  .fpm-chosen-preview {
    display: flex;
    align-items: center;
    gap: 6px;
    min-width: 0;
    flex: 1;
    font-size: var(--type-body-sm-size);
  }

  .fpm-chosen-label {
    color: var(--color-muted);
    flex: none;
  }

  .fpm-chosen-val {
    font-family: var(--font-mono);
    color: var(--color-ink);
    font-weight: var(--font-weight-strong);
    white-space: nowrap;
    overflow: hidden;
    text-overflow: ellipsis;
  }

  .fpm-actions {
    display: flex;
    gap: var(--space-xxs);
    flex: none;
  }
</style>
