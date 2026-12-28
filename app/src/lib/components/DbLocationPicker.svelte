<script lang="ts">
  import { BootstrapError, dbLocationRequest, type DbLocationResult } from "#lib/ipc/bootstrap.ts";
  import type { WireDbLocation } from "#lib/ipc/validate.ts";
  import { t, translateServerError } from "#lib/i18n/index.ts";
  import { reviewBannerStore } from "#lib/stores/reviewBannerStore.ts";

  let {
    location,
    onauthrequired,
  }: {
    location: WireDbLocation | undefined;
    onauthrequired?: () => void;
  } = $props();

  let path = $state("");
  let busy = $state(false);
  let inspected = $state<DbLocationResult | null>(null);
  let saved = $state<DbLocationResult | null>(null);
  let errorText = $state("");

  function resultText(result: DbLocationResult): string {
    return translateServerError(result.code, result.params) ?? result.code;
  }

  async function run(action: "inspect" | "select") {
    const candidate = path.trim();
    if (busy || !candidate) return;
    if (action === "inspect") {
      inspected = null;
    }
    busy = true;
    errorText = "";
    try {
      const result = await dbLocationRequest(action, candidate, AbortSignal.timeout(15000));
      if (action === "select") {
        saved = result;
        reviewBannerStore.reset();
      } else {
        inspected = result;
      }
    } catch (cause) {
      if (cause instanceof BootstrapError && cause.status === 401) {
        onauthrequired?.();
        return;
      }
      errorText =
        cause instanceof BootstrapError && cause.message
          ? cause.message
          : t("bootstrap.request_failed_retry");
    } finally {
      busy = false;
    }
  }

  function onPathInput() {
    // A result belongs to the path it was checked for.
    inspected = null;
    errorText = "";
  }
</script>

<div class="db-location">
  {#if location}
    <p class="db-location__current">{t("bootstrap.db_location_current", { path: location.path })}</p>
  {/if}
  {#if location?.source === "env"}
    <p>{t("bootstrap.db_location_env_hint")}</p>
  {:else if saved}
    <p role="status">{t("bootstrap.db_location_saved", { path: saved.path })}</p>
  {:else}
    <form
      onsubmit={(event) => {
        event.preventDefault();
        void run("inspect");
      }}
    >
      <label for="db-location-path">{t("bootstrap.db_location_label")}</label>
      <input
        id="db-location-path"
        class="input"
        bind:value={path}
        oninput={onPathInput}
        autocomplete="off"
        spellcheck="false"
        disabled={busy}
      />
      <div class="db-location__actions">
        <button class="btn btn--outline" aria-busy={busy && !inspected} disabled={busy || !path.trim()}>
          {t("bootstrap.db_location_check_btn")}
        </button>
        <button
          type="button"
          class="btn btn--emphasis"
          aria-busy={busy && inspected !== null}
          disabled={busy || !inspected?.selectable}
          onclick={() => void run("select")}
        >
          {t("bootstrap.db_location_use_btn")}
        </button>
      </div>
    </form>
    {#if inspected}
      <p class="db-location__result" class:db-location__result--blocked={!inspected.selectable} role="status">
        {resultText(inspected)}
        <span class="db-location__path">{inspected.path}</span>
      </p>
    {/if}
    {#if errorText}<p class="db-location__error" role="alert">{errorText}</p>{/if}
  {/if}
</div>

<style>
  .db-location { display: grid; gap: var(--space-sm); margin-top: var(--space-md); }
  form { display: grid; gap: var(--space-sm); }
  input { min-width: 0; font-family: var(--font-mono); }
  .db-location__actions { display: flex; flex-wrap: wrap; gap: var(--space-sm); }
  .db-location__current, .db-location__path, .db-location__result, .db-location__error { min-width: 0; overflow-wrap: anywhere; }
  .db-location__path { display: block; font-family: var(--font-mono); color: var(--color-muted); }
  .db-location__result--blocked, .db-location__error { color: var(--color-warning-text); }
</style>
