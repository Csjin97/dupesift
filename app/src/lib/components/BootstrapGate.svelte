<script lang="ts">
  import { onMount, type Snippet } from "svelte";
  import { BootstrapError, bootstrapRequest, type BootstrapState } from "#lib/ipc/bootstrap.ts";
  import { cancelPendingAuthWaits, login, onAuthRequired, onAuthRestored } from "#lib/ipc/rpc.ts";
  import { t, translateServerError, type TranslationKey } from "#lib/i18n/index.ts";
  import { reviewBannerStore } from "#lib/stores/reviewBannerStore.ts";
  import BackupsSection from "#lib/components/BackupsSection.svelte";
  import DbLocationPicker from "#lib/components/DbLocationPicker.svelte";

  let { children }: { children: Snippet } = $props();
  let snapshot = $state<BootstrapState | null>(null);
  let needsAuth = $state(false);
  let token = $state("");
  let busy = $state(false);
  let submitting = $state("");
  /** 이 탭의 로그인 요청 중 (다른 탭에서) 로그인 복구가 일어났는지. */
  let restoredDuringLogin = false;
  let errorKey = $state<TranslationKey | null>(null);
  let errorText = $state("");
  const error = $derived(errorKey ? t(errorKey) : errorText);
  let stopped = $state(false);
  let showBackups = $state(false);

  function clearError(): void {
    errorKey = null;
    errorText = "";
  }

  function setErrorKey(key: TranslationKey): void {
    errorKey = key;
    errorText = "";
  }

  function setErrorText(message: string): void {
    errorKey = null;
    errorText = message;
  }
  let reauthDialogEl = $state<HTMLDialogElement | null>(null);
  let active = false;
  let sequence = 0;
  let failures = 0;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let poll: AbortController | undefined;
  let mutation: AbortController | undefined;

  const showReauthOverlay = $derived(snapshot?.phase === "running" && !stopped && needsAuth);

  $effect(() => {
    const dialog = reauthDialogEl;
    if (!dialog) return;
    if (showReauthOverlay) {
      if (!dialog.open) dialog.showModal();
    } else if (dialog.open) {
      dialog.close();
    }
  });

  function getSnapshotMessage(s: BootstrapState | null): string | null {
    if (!s) return null;
    return translateServerError(s.code, s.params) ?? s.message ?? null;
  }

  async function refresh(candidate?: string) {
    clearTimeout(timer);
    poll?.abort();
    const controller = new AbortController();
    poll = controller;
    const current = ++sequence;
    const timeout = setTimeout(() => controller.abort(), 10000);
    try {
      const next = await bootstrapRequest("state", controller.signal, undefined, candidate);
      if (!active || current !== sequence) return;
      snapshot = next;
      if (next?.phase !== "update_failed" && next?.phase !== "update_decision_recovery_required") {
        showBackups = false;
      }
      needsAuth = false;
      failures = 0;
      clearError();
    } catch (cause) {
      if (!active || current !== sequence) return;
      failures++;
      needsAuth = cause instanceof BootstrapError && cause.status === 401;
      setErrorKey(needsAuth ? "bootstrap.token_required" : "bootstrap.status_check_failed");
    } finally {
      clearTimeout(timeout);
      if (
        active &&
        current === sequence &&
        snapshot?.phase !== "running" &&
        !needsAuth &&
        !stopped &&
        (typeof document === "undefined" || document.visibilityState !== "hidden")
      ) {
        timer = setTimeout(() => void refresh(), Math.min(1000 * 2 ** Math.min(failures, 4), 15000));
      }
    }
  }

  async function authenticate(event: SubmitEvent) {
    event.preventDefault();
    const candidate = token.trim();
    if (busy || !candidate) return;
    busy = true;
    restoredDuringLogin = false;
    clearError();
    let ok = false;
    let failure: unknown;
    try {
      ok = await login(candidate);
    } catch (err: unknown) {
      failure = err;
    }
    // 이 요청이 실패해도 그사이 다른 탭이 로그인했다면 쿠키는 이미 유효하다.
    if (ok || restoredDuringLogin) {
      token = "";
      clearError();
      needsAuth = false;
      if (snapshot?.phase !== "running") {
        await refresh();
      }
    } else if (failure === undefined) {
      setErrorKey("bootstrap.login_invalid_token");
    } else if (failure instanceof Error && failure.message) {
      setErrorText(failure.message);
    } else {
      setErrorKey("bootstrap.server_unreachable");
    }
    busy = false;
  }

  async function submit(action: "decide" | "retry" | "shutdown", choice?: "migrate" | "rebuild") {
    if (busy) return;
    submitting = choice ?? action;
    busy = true;
    clearError();
    clearTimeout(timer);
    poll?.abort();
    sequence++;
    const controller = new AbortController();
    mutation = controller;
    const timeout = setTimeout(() => controller.abort(), 15000);
    try {
      const body = action === "decide" ? { plan_id: snapshot?.plan_id, choice }
        : action === "retry" ? { plan_id: snapshot?.plan_id, operation_id: snapshot?.operation_id } : undefined;
      await bootstrapRequest(action, controller.signal, body);
      if (action === "decide" && choice === "rebuild") {
        reviewBannerStore.reset();
      }
      if (!active) return;
      if (action === "shutdown") {
        stopped = true;
        cancelPendingAuthWaits();
      } else await refresh();
    } catch (cause) {
      if (!active) return;
      needsAuth = cause instanceof BootstrapError && cause.status === 401;
      // 접수 뒤 연결만 끊겼을 수 있으므로 POST를 반복하지 않고 상태만 다시 조회한다.
      await refresh();
      if (active) {
        if (cause instanceof BootstrapError && cause.message && cause.message !== t("bootstrap.request_failed")) {
          setErrorText(cause.message);
        } else {
          setErrorKey("bootstrap.request_failed_retry");
        }
      }
    } finally {
      clearTimeout(timeout);
      submitting = "";
      if (active) busy = false;
    }
  }

  function requireAuthFromPicker(): void {
    clearTimeout(timer);
    poll?.abort();
    showBackups = false;
    needsAuth = true;
    setErrorKey("bootstrap.token_required");
  }

  onMount(() => {
    active = true;
    const handleAuthRequired = () => {
      needsAuth = true;
      setErrorKey("bootstrap.session_expired");
    };
    const handleVisibilityChange = () => {
      if (document.visibilityState === "hidden") {
        clearTimeout(timer);
      } else if (active && snapshot?.phase !== "running" && !needsAuth && !stopped) {
        void refresh();
      }
    };
    // 다른 탭에서 로그인해도 쿠키가 공유되므로 이 탭의 재인증 화면을 닫는다.
    const stopAuthRestored = onAuthRestored(() => {
      if (!active || !needsAuth) return;
      // 로그인 요청 중이면 authenticate()가 결과와 함께 마무리한다(실패해도 복구로 본다).
      if (busy) {
        restoredDuringLogin = true;
        return;
      }
      token = "";
      needsAuth = false;
      clearError();
      if (snapshot?.phase !== "running" && !stopped) void refresh();
    });
    const stopAuthRequired = onAuthRequired(handleAuthRequired);
    document.addEventListener("visibilitychange", handleVisibilityChange);
    void refresh();
    return () => {
      stopAuthRestored();
      stopAuthRequired();
      active = false;
      sequence++;
      clearTimeout(timer);
      poll?.abort();
      mutation?.abort();
      cancelPendingAuthWaits();
      document.removeEventListener("visibilitychange", handleVisibilityChange);
    };
  });
</script>

{#if snapshot?.phase === "running" && !stopped}
  {@render children()}
  <dialog
    bind:this={reauthDialogEl}
    class="startup__modal"
    aria-labelledby="reauth-title"
    aria-busy={busy}
    closedby="none"
    oncancel={(e) => e.preventDefault()}
  >
    {#if needsAuth}
      <h2 id="reauth-title">{t("bootstrap.connect_title")}</h2>
      <form onsubmit={authenticate}>
        <label for="startup-token">{t("bootstrap.token_label")}</label>
        <input id="startup-token" class="input" type="password" bind:value={token} autocomplete="off" spellcheck="false" placeholder="DUPESIFT_API_TOKEN" />
        <button class="btn btn--emphasis" aria-busy={busy} disabled={busy || !token.trim()}>{t("bootstrap.connect_btn")}</button>
      </form>
      {#if error}<p class="startup__error" role="alert">{error}</p>{/if}
    {/if}
  </dialog>
{:else}
  <main class="startup">
    <section class="startup__panel" aria-labelledby="startup-title" aria-busy={busy}>
      <h1 id="startup-title">dupesift</h1>
      {#if stopped}
        <h2>{t("bootstrap.shutdown_requested_title")}</h2>
        <p>{t("bootstrap.shutdown_requested_desc")}</p>
      {:else if needsAuth}
        <h2>{t("bootstrap.connect_title")}</h2>
        <form onsubmit={authenticate}>
          <label for="startup-token">{t("bootstrap.token_label")}</label>
          <input id="startup-token" class="input" type="password" bind:value={token} autocomplete="off" spellcheck="false" placeholder="DUPESIFT_API_TOKEN" />
          <button class="btn btn--emphasis" aria-busy={busy} disabled={busy || !token.trim()}>{t("bootstrap.connect_btn")}</button>
        </form>
      {:else if snapshot?.phase === "awaiting_update_decision"}
        <h2>{t("bootstrap.update_title")}</h2>
        {#if getSnapshotMessage(snapshot)}<p class="startup__reason">{getSnapshotMessage(snapshot)}</p>{/if}
        <p>{t("bootstrap.update_desc1")}</p>
        <p>{snapshot.allowed_choices.includes("migrate") ? t("bootstrap.update_desc2") : t("bootstrap.update_desc2_rebuild_only")}</p>
        <div class="startup__actions">
          {#each snapshot.allowed_choices as choice (choice)}
            <button class="btn {choice === snapshot.allowed_choices[0] ? 'btn--emphasis' : 'btn--outline'}"
              aria-busy={submitting === choice} disabled={busy || !snapshot.plan_id}
              onclick={() => submit("decide", choice)}>{choice === "migrate" ? t("bootstrap.choice_migrate") : t("bootstrap.choice_rebuild")}</button>
          {/each}
        </div>
      {:else if snapshot?.phase === "applying_update"}
        <h2>{t("bootstrap.applying_title")}</h2>
        <p role="status">{t("bootstrap.applying_desc")}</p>
      {:else if snapshot?.phase === "update_failed" || snapshot?.phase === "update_decision_recovery_required"}
        <h2>{t("bootstrap.recovery_title")}</h2>
        {#if getSnapshotMessage(snapshot)}<p class="startup__reason">{getSnapshotMessage(snapshot)}</p>{/if}
        {#if snapshot.code === "storage.foreign_database"}
          <DbLocationPicker location={snapshot.db_location} onauthrequired={requireAuthFromPicker} />
        {:else if snapshot.retry_available && snapshot.plan_id && snapshot.operation_id}
          <p>{t("bootstrap.recovery_has_record")}</p>
          <button class="btn btn--emphasis" aria-busy={submitting === "retry"} disabled={busy} onclick={() => submit("retry")}>{t("bootstrap.retry_btn")}</button>
        {:else}
          <p>{t("bootstrap.recovery_no_record")}</p>
        {/if}
        <div class="startup__recovery-backups">
          <button
            type="button"
            class="btn btn--outline"
            data-testid="bootstrap-open-backups"
            aria-expanded={showBackups}
            disabled={busy}
            onclick={() => (showBackups = !showBackups)}
          >
            {showBackups ? t("bootstrap.recovery_hide_backups") : t("bootstrap.recovery_open_backups")}
          </button>
        </div>
        {#if showBackups}
          <BackupsSection compact onauthrequired={requireAuthFromPicker} />
        {/if}
      {:else}
        <h2>{t("bootstrap.checking_title")}</h2>
        <p role="status">{t("bootstrap.checking_desc")}</p>
      {/if}
      {#if error}<p class="startup__error" role="alert">{error}</p>{/if}
      {#if !stopped && !needsAuth}
        <button class="btn btn--ghost startup__shutdown" disabled={busy} onclick={() => submit("shutdown")}>{t("bootstrap.shutdown_btn")}</button>
      {/if}
    </section>
  </main>
{/if}

<style>
  .startup { min-height: 100dvh; display: grid; place-items: center; padding: max(clamp(var(--space-xs), 4vw, var(--space-lg)), env(safe-area-inset-top, 0px)) max(clamp(var(--space-xs), 4vw, var(--space-lg)), env(safe-area-inset-right, 0px)) max(clamp(var(--space-xs), 4vw, var(--space-lg)), env(safe-area-inset-bottom, 0px)) max(clamp(var(--space-xs), 4vw, var(--space-lg)), env(safe-area-inset-left, 0px)); background: var(--color-canvas); color: var(--color-ink); }
  .startup__panel { width: min(100%, 36rem); min-width: 0; padding: clamp(var(--space-sm), 4vw, var(--space-lg)); border: 1px solid var(--color-hairline); border-radius: var(--radius-xl); background: var(--color-canvas-elevated); }
  .startup__modal { width: min(calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)), 32rem); max-height: calc(100dvh - var(--space-sm) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px)); overflow-y: auto; overscroll-behavior: contain; margin: auto; padding: clamp(var(--space-sm), 4vw, var(--space-lg)); border: 1px solid var(--color-hairline-strong); border-radius: var(--radius-xl); background: var(--color-canvas-elevated); color: var(--color-ink); box-shadow: var(--shadow-float); }
  .startup__modal::backdrop { background: var(--color-scrim); }
  h1 { font-size: var(--type-title-sm-size); margin: 0 0 var(--space-lg); }
  h2 { font-size: var(--type-display-md-size); margin: 0 0 var(--space-md); }
  p { color: var(--color-body); line-height: 1.7; }
  form { display: grid; gap: var(--space-md); }
  input { min-width: 0; }
  .startup__actions { display: flex; flex-wrap: wrap; gap: var(--space-md); }
  .startup__recovery-backups { margin-top: var(--space-sm); }
  .startup__shutdown { margin-top: var(--space-lg); }
  .startup__error { color: var(--color-warning-text); overflow-wrap: anywhere; }
  .startup__reason { overflow-wrap: anywhere; }
</style>
