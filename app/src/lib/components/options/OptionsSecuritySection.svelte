<script lang="ts">
  import "./options-shared.css";
  import { isPlainEnter } from "#lib/model/keyboard.ts";
  import { t } from "#lib/i18n/index.ts";
  import { lockStore } from "#lib/stores/lockStore.svelte.ts";
  import { logout } from "#lib/ipc/rpc.ts";
  import { normalizeError } from "#lib/errors/normalizeError.ts";

  let {
    onstatus,
  }: {
    onstatus: (message: string) => void;
  } = $props();

  let lockNewPw = $state("");
  let lockConfirmPw = $state("");
  let lockPwError = $state("");
  let lockPwBusy = $state(false);

  async function setLockPassword(): Promise<void> {
    if (lockPwBusy) return;
    lockPwError = "";
    if (!lockNewPw) {
      lockPwError = t("options.privacy_pw_required");
      return;
    }
    if (lockNewPw !== lockConfirmPw) {
      lockPwError = t("options.privacy_pw_mismatch");
      return;
    }
    lockPwBusy = true;
    try {
      const saved = await lockStore.setPassword(lockNewPw);
      if (!saved) {
        lockPwError = t("options.privacy_crypto_unavailable");
        return;
      }
      lockNewPw = "";
      lockConfirmPw = "";
      onstatus(t("options.privacy_pw_saved"));
    } finally {
      lockPwBusy = false;
    }
  }

  function disableLock(): void {
    lockStore.disable();
    lockNewPw = "";
    lockConfirmPw = "";
    lockPwError = "";
    onstatus(t("options.privacy_disabled_msg"));
  }

  function onIdleMinutesChange(e: Event): void {
    const v = Number((e.currentTarget as HTMLSelectElement).value);
    lockStore.setIdleMinutes(v);
  }

  function onLockOnBlurToggle(e: Event): void {
    lockStore.setLockOnBlur((e.currentTarget as HTMLInputElement).checked);
  }

  let loggingOut = $state(false);
  let authError = $state("");

  async function handleLogout(): Promise<void> {
    if (loggingOut) return;
    loggingOut = true;
    authError = "";
    try {
      await logout();
      window.location.reload();
    } catch (err) {
      authError = normalizeError(err).message;
      loggingOut = false;
    }
  }
</script>

<!-- 5. SECURITY -->
<section class="opt-card" id="security">
  <div id="privacy"></div>
  <h2 tabindex="-1">{t("options.privacy_title")}</h2>
  <p class="opt-empty">{t("options.privacy_sub_desc")}</p>

  <label class="opt-toggle" class:opt-toggle--disabled={!lockStore.hasPassword}>
    <input
      type="checkbox"
      data-testid="lock-enabled"
      checked={lockStore.enabled}
      disabled={!lockStore.hasPassword}
      onchange={(e) => {
        lockStore.setEnabled((e.currentTarget as HTMLInputElement).checked);
      }}
    />
    {t("options.privacy_enabled", { status: lockStore.enabled ? t("options.privacy_on") : t("options.privacy_off") })}
    {#if !lockStore.hasPassword}
      <span class="opt-hint">{t("options.privacy_set_password_first")}</span>
    {/if}
  </label>

  <div class="opt-field">
    <span>{t("options.privacy_password_label")}</span>
    <div class="opt-row">
      <label for="lock-new-password" class="sr-only">{t("options.privacy_new_password")}</label>
      <input
        id="lock-new-password"
        class="input lock-input"
        type="password"
        placeholder={t("options.privacy_new_password")}
        bind:value={lockNewPw}
        autocomplete="new-password"
        enterkeyhint="done"
        onkeydown={(e) => isPlainEnter(e) && void setLockPassword()}
      />
      <label for="lock-confirm-password" class="sr-only">{t("options.privacy_confirm_password")}</label>
      <input
        id="lock-confirm-password"
        class="input lock-input"
        type="password"
        placeholder={t("options.privacy_confirm_password")}
        bind:value={lockConfirmPw}
        autocomplete="new-password"
        enterkeyhint="done"
        onkeydown={(e) => isPlainEnter(e) && void setLockPassword()}
      />
    </div>
    {#if lockPwError}
      <p class="opt-error" role="alert">{lockPwError}</p>
    {/if}
    <div class="opt-row">
      <button
        class="btn btn--outline"
        type="button"
        disabled={lockPwBusy}
        aria-busy={lockPwBusy}
        onclick={() => void setLockPassword()}
      >
        {t("options.privacy_set_btn")}
      </button>
      {#if lockStore.hasPassword}
        <button class="btn btn--ghost" type="button" onclick={disableLock}>
          {t("options.privacy_clear_btn")}
        </button>
      {/if}
    </div>
  </div>

  <label class="opt-field opt-field--inline">
    <span class="opt-field__copy">
      <strong>{t("options.privacy_idle_select")}</strong>
    </span>
    <select
      class="input"
      data-testid="lock-idle-minutes"
      value={lockStore.idleMinutes}
      onchange={onIdleMinutesChange}
      disabled={!lockStore.enabled}
    >
      <option value={0}>{t("options.privacy_idle_off")}</option>
      <option value={1}>{t("options.privacy_idle_1m")}</option>
      <option value={5}>{t("options.privacy_idle_5m")}</option>
      <option value={15}>{t("options.privacy_idle_15m")}</option>
    </select>
  </label>

  <label class="opt-toggle" class:opt-toggle--disabled={!lockStore.enabled}>
    <input
      type="checkbox"
      data-testid="lock-on-blur"
      checked={lockStore.lockOnBlur}
      disabled={!lockStore.enabled}
      onchange={onLockOnBlurToggle}
    />
    {t("options.privacy_blur_label")}
  </label>

  {#if lockStore.enabled}
    <div class="opt-row">
      <button
        class="btn btn--outline"
        type="button"
        data-testid="lock-now"
        onclick={() => lockStore.lock()}
      >
        {t("options.privacy_lock_now")}
      </button>
    </div>
  {/if}
  <p class="opt-disclaimer">{t("options.privacy_notice")}</p>

  <div class="opt-subcard" id="auth">
    <h3 class="opt-subcard__title" tabindex="-1">{t("options.auth_title")}</h3>
    <p class="opt-empty">{t("options.auth_desc")}</p>
    <div class="opt-row">
      <button
        class="btn btn--outline"
        type="button"
        data-testid="logout-button"
        disabled={loggingOut}
        aria-busy={loggingOut}
        onclick={() => void handleLogout()}
      >
        {t("options.auth_logout")}
      </button>
    </div>
    {#if authError}
      <p class="opt-error" role="alert">{authError}</p>
    {/if}
  </div>
</section>

<style>
  .lock-input {
    max-width: min(240px, 100%);
  }
</style>
