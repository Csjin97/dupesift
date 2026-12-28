<script lang="ts">
  import { lockStore } from "#lib/stores/lockStore.svelte.ts";
  import { t } from "#lib/i18n/index.ts";
  import { isPlainEnter } from "#lib/model/keyboard.ts";
  import Icon from "#lib/components/Icon.svelte";

  let pw = $state("");
  let errorMsg = $state("");
  let verifying = $state(false);
  let inputEl: HTMLInputElement | null = $state(null);
  let dialogEl: HTMLDialogElement | null = $state(null);

  $effect(() => {
    const dialog = dialogEl;
    if (!dialog) return;
    let rafId: number | null = null;
    if (lockStore.isLocked) {
      if (!dialog.open) dialog.showModal();
      if (inputEl) {
        rafId = requestAnimationFrame(() => {
          rafId = null;
          inputEl?.focus();
        });
      }
    } else if (dialog.open) {
      dialog.close();
    }
    return () => {
      if (rafId !== null) cancelAnimationFrame(rafId);
    };
  });

  $effect(() => {
    if (pw.length > 0) errorMsg = "";
  });

  async function submit(): Promise<void> {
    if (!pw || verifying) return;
    verifying = true;
    try {
      const ok = await lockStore.verify(pw);
      pw = "";
      if (ok) {
        errorMsg = "";
        lockStore.unlock();
      } else {
        errorMsg = t("screen_lock.wrong_password");
        inputEl?.focus();
      }
    } finally {
      verifying = false;
    }
  }

  function onKeydown(e: KeyboardEvent): void {
    if (isPlainEnter(e)) {
      e.preventDefault();
      void submit();
    }
  }
</script>

<dialog
  bind:this={dialogEl}
  class="panel"
  aria-labelledby="lock-title"
  closedby="none"
  oncancel={(e) => e.preventDefault()}
  onkeydown={onKeydown}
>
  {#if lockStore.isLocked}
    <Icon name="lock" class="lock-icon" />

    <h2 id="lock-title" class="panel__title">dupesift</h2>
    <p class="panel__subtitle">{t("screen_lock.locked_title")}</p>

    {#if errorMsg}
      <p class="panel__error" role="alert">{errorMsg}</p>
    {/if}

    <label for="screen-lock-password" class="sr-only">{t("screen_lock.password_aria")}</label>
    <!-- svelte-ignore a11y_autofocus -->
    <input
      id="screen-lock-password"
      bind:this={inputEl}
      type="password"
      autofocus
      class="input"
      placeholder={t("screen_lock.password_placeholder")}
      bind:value={pw}
      autocomplete="current-password"
      enterkeyhint="done"
      aria-label={t("screen_lock.password_aria")}
    />

    <button class="btn btn--emphasis unlock-btn" type="button" disabled={verifying} aria-busy={verifying} onclick={() => void submit()}>
      {t("screen_lock.unlock_btn")}
    </button>
    <details>
      <summary>{t("screen_lock.forgot")}</summary>
      <p>{t("screen_lock.recover")}</p>
    </details>

    <p class="panel__disclaimer">
      {t("screen_lock.disclaimer")}
    </p>
  {/if}
</dialog>

<style>
  .panel {
    width: min(22rem, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    max-height: calc(100dvh - var(--space-sm) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px));
    overflow-y: auto;
    margin: auto;
    padding: clamp(var(--space-sm), 4.5vw, var(--space-lg)) clamp(var(--space-sm), 4vw, var(--space-md));
    background: var(--color-canvas-elevated);
    color: var(--color-ink);
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-xl);
    box-shadow: var(--shadow-float);
  }

  .panel[open] {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-xs);
  }

  .panel::backdrop {
    background: var(--color-canvas);
  }

  .panel :global(.lock-icon) {
    width: 36px;
    height: 36px;
    color: var(--color-ink);
    margin-bottom: var(--space-xxs);
  }

  .panel__title {
    margin: 0;
    font-size: var(--type-title-md-size);
    font-weight: var(--font-weight-strong);
    color: var(--color-ink);
    letter-spacing: 0.04em;
  }

  .panel__subtitle {
    margin: 0;
    color: var(--color-body);
    font-size: var(--type-body-sm-size);
  }

  .panel__error {
    margin: 0;
    color: var(--color-warning-text);
    font-size: var(--type-body-sm-size);
    text-align: center;
  }

  
  .input {
    width: 100%;
    max-width: 18rem;
  }

  .unlock-btn {
    width: 100%;
    max-width: 18rem;
  }

  .panel details {
    width: 100%;
    max-width: 18rem;
    font-size: var(--type-body-sm-size);
    color: var(--color-body);
  }

  .panel summary {
    display: inline-flex;
    align-items: center;
    min-height: 28px;
    cursor: pointer;
    color: var(--color-muted);
  }

  .panel__disclaimer {
    margin: var(--space-xxs) 0 0;
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    line-height: 1.5;
    text-align: center;
  }
</style>
