<script lang="ts">
  import "./options-shared.css";
  import { onMount } from "svelte";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";
  import { t } from "#lib/i18n/index.ts";
  import { settingsStore } from "#lib/stores/settingsStore.svelte.ts";
  import {
    updateSettings,
    type LogFilterStatus,
    type LogLevel,
  } from "#lib/data/settings.ts";
  import { exportDiagnostics, openFolder, pickFolder } from "#lib/ipc/rpc.ts";
  import { dataSource } from "#lib/app-data.ts";
  import { normalizeError } from "#lib/errors/normalizeError.ts";
  import { formatBytes, formatNumber } from "#lib/model/format.ts";
  import type {
    LogFilterLevel,
    OperationArtifact,
    OperationArtifactPreview,
  } from "#lib/model/types.ts";
  import ConfirmDialog from "#lib/components/ConfirmDialog.svelte";

  let {
    learnedAnalysisEnabled,
    logLevel = $bindable(),
    logFilter = $bindable(),
    onloglevelsaved,
  }: {
    learnedAnalysisEnabled: boolean;
    logLevel: LogLevel | null;
    logFilter: LogFilterStatus;
    onloglevelsaved?: (nextLogLevel: LogLevel | null, nextLogFilter: LogFilterStatus) => void;
  } = $props();

  const effectiveLogLevel = $derived<LogFilterLevel>(logLevel ?? logFilter.defaultLevel);
  const expectedLogLevel = $derived(logLevel ?? logFilter.envDefaultLevel ?? "info");

  // Learned embedding cleanup
  let learnedCleanupOpen = $state(false);
  let learnedCleanupBusy = $state(false);
  let learnedCleanupMessage = $state("");
  let learnedCleanupError = $state(false);

  async function handleClearLearnedEmbeddings(): Promise<void> {
    if (learnedCleanupBusy || learnedAnalysisEnabled) return;
    learnedCleanupBusy = true;
    learnedCleanupMessage = "";
    learnedCleanupError = false;
    try {
      const count = await dataSource.clearLearnedEmbeddings();
      learnedCleanupMessage = t("options.learned_cleanup_success", { count: formatNumber(count) });
    } catch (err) {
      learnedCleanupError = true;
      learnedCleanupMessage = t("options.learned_cleanup_failed", { error: normalizeError(err).message });
    } finally {
      learnedCleanupBusy = false;
    }
  }

  // Operation artifacts cleanup
  function getArtifactBlockReason(reason?: string | null): string {
    switch (reason) {
      case "current_reference": return t("options.artifact_reason_current_reference");
      case "recovery_reference": return t("options.artifact_reason_recovery_reference");
      case "unverified_current_database": return t("options.artifact_reason_unverified_current_db");
      case "changed_or_missing_evidence": return t("options.artifact_reason_changed_or_missing");
      case "unverified_legacy_artifact": return t("options.artifact_reason_unverified_legacy");
      default: return t("options.artifacts_cannot_clean");
    }
  }

  function getArtifactKindLabel(kind: OperationArtifact["kind"]): string {
    switch (kind) {
      case "backup": return t("options.artifact_kind_backup");
      case "original_archive": return t("options.artifact_kind_archive");
      default: return t("options.artifact_kind_unverified");
    }
  }

  let artifacts = $state<OperationArtifact[]>([]);
  let artifactSelection = $state<string[]>([]);
  let artifactPreview = $state<OperationArtifactPreview | null>(null);
  let artifactMessage = $state("");
  let artifactError = $state(false);
  let artifactBusy = $state(false);
  let mounted = true;
  let artifactsLoadGen = 0;

  const cleanableArtifacts = $derived(artifacts.filter((a) => a.cleanupAllowed));
  const allCleanableSelected = $derived(
    cleanableArtifacts.length > 0 &&
      cleanableArtifacts.every((a) => artifactSelection.includes(a.artifactId)),
  );

  function toggleAllArtifacts(): void {
    if (allCleanableSelected) {
      artifactSelection = [];
    } else {
      artifactSelection = cleanableArtifacts.map((a) => a.artifactId);
    }
    artifactPreview = null;
  }

  async function loadArtifacts(): Promise<void> {
    const gen = ++artifactsLoadGen;
    try {
      const next = await dataSource.operationArtifacts();
      if (!mounted || gen !== artifactsLoadGen) return;
      artifacts = next;
      artifactSelection = artifactSelection.filter((id) =>
        next.some((a) => a.artifactId === id && a.cleanupAllowed),
      );
    } catch (err) {
      if (!mounted || gen !== artifactsLoadGen) return;
      artifactError = true;
      artifactMessage = t("options.load_error", { error: normalizeError(err).message });
    }
  }

  async function previewArtifacts(): Promise<void> {
    if (artifactBusy || artifactSelection.length === 0) return;
    artifactBusy = true;
    artifactError = false;
    artifactMessage = "";
    try {
      artifactPreview = await dataSource.previewOperationArtifactCleanup(artifactSelection);
    } catch (err) {
      artifactError = true;
      artifactMessage = t("options.artifacts_preview_failed", { error: normalizeError(err).message });
    } finally {
      artifactBusy = false;
    }
  }

  async function confirmArtifactCleanup(): Promise<void> {
    const preview = artifactPreview;
    if (artifactBusy || !preview) return;
    artifactPreview = null;
    if (Date.now() >= preview.expiresAtUnixMs) {
      artifactError = true;
      artifactMessage = t("options.artifacts_preview_expired");
      return;
    }
    artifactBusy = true;
    artifactError = false;
    try {
      const result = await dataSource.cleanupOperationArtifacts(preview.previewToken);
      const remaining = result.entries.reduce((n, e) => n + e.remainingFiles, 0);
      artifactError = result.status !== "completed";
      artifactMessage =
        result.status === "completed"
          ? t("options.artifacts_cleanup_done", { size: formatBytes(preview.totalBytes) })
          : t("options.artifacts_cleanup_partial", { remaining });
      artifactSelection = [];
    } catch (err) {
      artifactError = true;
      artifactMessage = t("options.artifacts_cleanup_failed", { error: normalizeError(err).message });
    } finally {
      artifactBusy = false;
      await loadArtifacts();
    }
  }

  // Diagnostics & log level
  function logLevelLabel(level: LogFilterLevel): string {
    switch (level) {
      case "error": return t("options.diag_verb_error");
      case "warn": return t("options.diag_verb_warn");
      case "info": return t("options.diag_verb_info");
      case "debug": return t("options.diag_verb_debug");
      case "trace": return t("options.diag_verb_trace");
      case "off": return t("options.diag_verb_off");
    }
  }

  let lastExportDest = $state<string | null>(null);
  let diagMessage = $state("");
  let diagError = $state(false);
  let diagBusy = $state(false);
  let logPending = $state(0);
  let logChangeId = 0;

  async function onLogLevelChange(e: Event): Promise<void> {
    const select = e.currentTarget as HTMLSelectElement;
    const nextLevel = select.value as LogLevel;
    await saveLogLevel(nextLevel, select);
  }

  async function saveLogLevel(nextLevel: LogLevel | null, select?: HTMLSelectElement): Promise<void> {
    const requestId = ++logChangeId;
    let previous = { level: logLevel, filter: logFilter };
    logPending += 1;
    diagError = false;
    diagMessage = "";
    try {
      const saved = await updateSettings((fresh) => {
        previous = { level: fresh.logLevel, filter: fresh.logFilter };
        return { ...fresh, logLevel: nextLevel };
      });
      if (requestId !== logChangeId) return;
      logLevel = saved.logLevel;
      logFilter = saved.logFilter;
      settingsStore.update({
        ...settingsStore.current,
        logLevel: saved.logLevel,
        logFilter: saved.logFilter,
      });
      onloglevelsaved?.(saved.logLevel, saved.logFilter);
      diagMessage = t("options.diag_level_applied", {
        detail: logLevelLabel(saved.logFilter.defaultLevel),
      });
    } catch (err) {
      if (requestId !== logChangeId) return;
      logLevel = previous.level;
      logFilter = previous.filter;
      settingsStore.update({ ...settingsStore.current, logLevel, logFilter });
      if (select) select.value = logLevel ?? logFilter.defaultLevel;
      diagError = true;
      diagMessage = t("options.diag_level_failed", { error: normalizeError(err).message });
    } finally {
      logPending -= 1;
    }
  }

  async function exportDiagnosticBundle(): Promise<void> {
    diagBusy = true;
    diagError = false;
    diagMessage = "";
    try {
      const dest = await pickFolder();
      if (!dest) {
        return;
      }
      const detail = await exportDiagnostics(dest);
      lastExportDest = dest;
      diagMessage = t("options.diag_exported", { dest, detail });
    } catch (err) {
      diagError = true;
      diagMessage = t("options.diag_export_failed", { error: normalizeError(err).message });
    } finally {
      diagBusy = false;
    }
  }

  // Third-party notices
  let notices = $state<string | null>(null);
  let noticesLoading = $state(false);
  const showNoticesLoading = delayedFlag(() => noticesLoading);
  let noticesError = $state("");

  async function loadNotices(): Promise<void> {
    if (notices !== null || noticesLoading) return;
    noticesLoading = true;
    noticesError = "";
    try {
      const res = await fetch("/third-party-notices.txt");
      if (!res.ok) throw new Error(`HTTP ${res.status}`);
      notices = await res.text();
    } catch (err) {
      noticesError = t("options.notices_load_error", { error: normalizeError(err).message });
    } finally {
      noticesLoading = false;
    }
  }

  function onNoticesToggle(e: Event): void {
    if ((e.currentTarget as HTMLDetailsElement).open) {
      void loadNotices();
    }
  }

  async function openExportedFolder(): Promise<void> {
    if (!lastExportDest) return;
    try {
      await openFolder(lastExportDest);
    } catch (err) {
      diagError = true;
      diagMessage = normalizeError(err).message;
    }
  }

  onMount(() => {
    mounted = true;
    void loadArtifacts();
    return () => {
      mounted = false;
      artifactsLoadGen += 1;
    };
  });
</script>

<!-- 6. INFO -->
<section class="opt-card" id="info">
  <h2 tabindex="-1">{t("options.nav_info")}</h2>

  <!-- Learned Embeddings Cleanup -->
  <div class="opt-subcard" id="learned" data-testid="learned-cleanup-card">
    <div>
      <h3 class="opt-subcard__title" tabindex="-1">{t("options.learned_cleanup_title")}</h3>
      <p class="opt-empty">{t("options.learned_cleanup_desc")}</p>
    </div>
    <div class="opt-row">
      <button
        class="btn btn--outline"
        type="button"
        data-testid="learned-cleanup-btn"
        disabled={learnedCleanupBusy || learnedAnalysisEnabled}
        onclick={() => (learnedCleanupOpen = true)}
      >
        {t("options.learned_cleanup_btn")}
      </button>
    </div>
    {#if learnedAnalysisEnabled}
      <p class="opt-empty" data-testid="learned-cleanup-blocked">{t("options.learned_cleanup_blocked")}</p>
    {/if}
    {#if learnedCleanupMessage}
      <p
        class="opt-empty opt-mono-note"
        class:opt-error={learnedCleanupError}
        role={learnedCleanupError ? "alert" : "status"}
        data-testid="learned-cleanup-message"
      >
        {learnedCleanupMessage}
      </p>
    {/if}
  </div>
  <ConfirmDialog
    bind:open={learnedCleanupOpen}
    title={t("options.learned_cleanup_title")}
    description={t("options.learned_cleanup_confirm")}
    confirmLabel={t("options.learned_cleanup_btn")}
    destructive
    onconfirm={handleClearLearnedEmbeddings}
  />

  <!-- Operation Artifacts -->
  <div class="opt-subcard" id="operation-artifacts">
    <h3 class="opt-subcard__title" tabindex="-1">{t("options.artifacts_title")}</h3>
    <p class="opt-empty">{t("options.artifacts_desc")}</p>

    {#if artifacts.length === 0}
      <p class="opt-empty" data-testid="artifacts-empty">{t("options.artifacts_empty")}</p>
    {:else}
      {#if cleanableArtifacts.length > 0}
        <div class="opt-row">
          <label class="opt-toggle">
            <input
              type="checkbox"
              checked={allCleanableSelected}
              disabled={artifactBusy}
              onchange={toggleAllArtifacts}
            />
            <span class="opt-mono-note">{t("options.artifacts_select_all", { count: cleanableArtifacts.length })}</span>
          </label>
        </div>
      {/if}
      <ul class="artifact-list" data-testid="artifact-list">
        {#each artifacts as artifact (artifact.artifactId)}
          <li>
            <label>
              <input
                type="checkbox"
                value={artifact.artifactId}
                bind:group={artifactSelection}
                disabled={!artifact.cleanupAllowed || artifactBusy}
                onchange={() => (artifactPreview = null)}
              />
              <span>{getArtifactKindLabel(artifact.kind)}</span>
              <span class="artifact-size num-unit">{formatBytes(artifact.sizeBytes)}</span>
              {#if !artifact.cleanupAllowed}
                <span class="artifact-blocked">
                  {getArtifactBlockReason(artifact.blockedReason)}
                </span>
              {/if}
            </label>
          </li>
        {/each}
      </ul>
    {/if}
    <div class="opt-row">
      <button
        class="btn btn--outline"
        type="button"
        data-testid="artifact-preview"
        disabled={artifactSelection.length === 0 || artifactBusy}
        onclick={previewArtifacts}
      >
        {t("options.artifacts_preview_btn")}
      </button>
      {#if artifactPreview}
        <button
          class="btn btn--primary"
          type="button"
          data-testid="artifact-confirm"
          disabled={artifactBusy}
          onclick={confirmArtifactCleanup}
        >
          {t("options.artifacts_cleanup_btn", { count: artifactPreview.artifacts.length, size: formatBytes(artifactPreview.totalBytes) })}
        </button>
      {/if}
    </div>
    {#if artifactMessage}
      <p
        class="opt-empty"
        class:opt-error={artifactError}
        role={artifactError ? "alert" : "status"}
        data-testid="artifact-message"
      >{artifactMessage}</p>
    {/if}
  </div>

  <!-- Diagnostics -->
  <div class="opt-subcard" id="diagnostics">
    <h3 class="opt-subcard__title" tabindex="-1">{t("options.diag_title")}</h3>
    <p class="opt-empty">{t("options.diag_desc")}</p>

    <label class="opt-field opt-field--inline">
      <span class="opt-field__copy">
        <strong>{t("options.diag_verbosity")}</strong>
      </span>
      <select
        class="input"
        data-testid="log-level"
        value={effectiveLogLevel}
        aria-busy={logPending > 0}
        onchange={onLogLevelChange}
      >
        {#if effectiveLogLevel === "off"}<option value="off" disabled>{t("options.diag_verb_off")}</option>{/if}
        <option value="error">{t("options.diag_verb_error")}</option>
        <option value="warn">{t("options.diag_verb_warn")}</option>
        <option value="info">{t("options.diag_verb_info")}</option>
        <option value="debug">{t("options.diag_verb_debug")}</option>
        <option value="trace">{t("options.diag_verb_trace")}</option>
      </select>
    </label>
    <div class="opt-empty opt-mono-note" data-testid="log-filter-status">
      {#if logFilter.defaultLevel !== expectedLogLevel}
        <p class="opt-warning" role="status" data-testid="log-level-mismatch">
          {t("options.diag_filter_mismatch", {
            saved: logLevelLabel(expectedLogLevel),
            applied: logLevelLabel(logFilter.defaultLevel),
          })}
        </p>
        <button class="btn btn--ghost" type="button" disabled={logPending > 0} onclick={() => saveLogLevel(logLevel)}>{t("options.diag_level_reapply")}</button>
      {:else if logLevel !== null}
        {#if logFilter.envDefaultLevel !== null && logFilter.envDefaultLevel !== logLevel}
          <p>{t("options.diag_filter_saved_overrides_env", { level: logLevelLabel(logLevel), envLevel: logLevelLabel(logFilter.envDefaultLevel) })}</p>
        {:else}
          <p>{t("options.diag_filter_saved", { level: logLevelLabel(logLevel) })}</p>
        {/if}
      {:else if logFilter.envDefaultLevel !== null}
        <p>{t("options.diag_filter_env_default", { level: logLevelLabel(logFilter.defaultLevel) })}</p>
      {/if}
      {#if logFilter.hasOperatorDirectives}
        <p>{t("options.diag_filter_operator_directives")}</p>
      {/if}
    </div>
    <div class="opt-row">
      <button
        class="btn btn--outline"
        type="button"
        data-testid="export-diagnostics"
        disabled={diagBusy}
        aria-busy={diagBusy}
        onclick={exportDiagnosticBundle}
      >
        {t("options.diag_export_btn")}
      </button>
      {#if lastExportDest}
        <button
          class="btn btn--outline"
          type="button"
          data-testid="open-diagnostics-folder"
          onclick={() => void openExportedFolder()}
        >
          {t("options.diag_open_folder")}
        </button>
      {/if}
    </div>
    {#if diagMessage}
      <p
        class="opt-empty"
        class:opt-error={diagError}
        role={diagError ? "alert" : "status"}
        aria-live={diagError ? "assertive" : "polite"}
        data-testid="diag-status"
      >
        {diagMessage}
      </p>
    {/if}
  </div>

  <!-- Licenses -->
  <div class="opt-subcard" id="licenses">
    <h3 class="opt-subcard__title" tabindex="-1">{t("options.licenses_title")}</h3>
    <p class="opt-empty opt-mono-note">{t("options.licenses_app_version", { version: __APP_VERSION__ })}</p>
    <p class="opt-disclaimer">{t("options.licenses_desc")}</p>

    <details class="lic-full" ontoggle={onNoticesToggle}>
      <summary>{t("options.licenses_summary")}</summary>
      {#if showNoticesLoading.current}
        <p class="opt-empty" role="status">{t("options.licenses_loading")}</p>
      {:else if noticesError}
        <p class="opt-empty lic-note--err" role="alert">{noticesError}</p>
      {:else if notices !== null}
        <!-- svelte-ignore a11y_no_noninteractive_tabindex -->
        <pre class="lic-full__text" tabindex="0" aria-label={t("options.licenses_summary")}>{notices}</pre>
      {/if}
    </details>
  </div>
</section>

<style>
  .artifact-list {
    list-style: none;
    margin: 0 0 var(--space-xs);
    padding: 0;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
  }
  .artifact-list label {
    display: flex;
    flex-wrap: wrap;
    min-width: 0;
    gap: var(--space-xxs) var(--space-xs);
    align-items: center;
    font-size: var(--type-body-sm-size);
  }
  .artifact-list label > span {
    min-width: 0;
    overflow-wrap: anywhere;
  }
  .opt-subcard > div {
    min-width: 0;
  }
  .artifact-size {
    font-family: var(--font-mono);
    font-variant-numeric: tabular-nums;
    color: var(--color-muted-soft);
  }
  .artifact-blocked {
    color: var(--color-muted-soft);
    font-size: var(--type-caption-size);
  }
  .lic-full {
    border-top: 1px solid var(--color-hairline);
    padding: var(--space-xs) 0 0;
    margin-top: var(--space-xs);
  }
  .lic-full > summary {
    padding-block: 4px;
    cursor: pointer;
    color: var(--color-body);
    font-weight: var(--font-weight-strong);
    font-size: var(--type-body-sm-size);
  }
  @media (pointer: coarse), (max-width: 720px) {
    .lic-full > summary {
      padding-block: 10px;
    }
  }
  .lic-full > summary:hover {
    color: var(--color-ink);
  }
  .lic-full__text {
    margin: var(--space-xs) 0 0;
    max-height: 40dvh;
    overflow: auto;
    white-space: pre-wrap;
    word-break: break-word;
    font-family: var(--font-mono);
    font-size: var(--type-caption-size);
    line-height: 1.5;
    color: var(--color-body);
  }
  .lic-note--err {
    color: var(--color-warning-text);
  }
</style>
