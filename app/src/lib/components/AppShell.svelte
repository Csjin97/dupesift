<script lang="ts">
  import { onMount } from "svelte";
  import { page } from "$app/state";
  import Icon from "#lib/components/Icon.svelte";
  import ModalDialog from "#lib/components/ModalDialog.svelte";
  import ErrorToast from "#lib/components/ErrorToast.svelte";
  import ProtocolGate from "#lib/components/ProtocolGate.svelte";
  import ScreenLock from "#lib/components/ScreenLock.svelte";
  import { loadCommandPalette, loadFolderPickerModal } from "#lib/components/lazy-shell.ts";
  import { createLazyComponent } from "#lib/util/lazy-component.svelte.ts";
  import { folderPickerStore } from "#lib/stores/folderPickerStore.svelte.ts";
  import { pingDaemon, shutdownServer } from "#lib/ipc/rpc.ts";
  import { safeStorageGet, safeStorageSet } from "#lib/data/safe-storage.ts";
  import { statusClass, statusLabel, type PingResult } from "../../daemon";
  import { errorStore } from "#lib/stores/errorStore.svelte.ts";
  import { normalizeError } from "#lib/errors/normalizeError.ts";
  import { lockStore } from "#lib/stores/lockStore.svelte.ts";
  import { progressStore } from "#lib/stores/progressStore.svelte.ts";
  import { shutdownStore } from "#lib/stores/shutdownStore.svelte.ts";
  import { t } from "#lib/i18n/index.ts";

  type TextSegment = { text: string; code: boolean };

  function splitCodeSegments(template: string): TextSegment[] {
    const segments: TextSegment[] = [];
    const regex = /<code>(.*?)<\/code>/g;
    let lastIndex = 0;
    for (const match of template.matchAll(regex)) {
      const start = match.index ?? 0;
      if (start > lastIndex) {
        segments.push({ text: template.slice(lastIndex, start), code: false });
      }
      segments.push({ text: match[1], code: true });
      lastIndex = start + match[0].length;
    }
    if (lastIndex < template.length) {
      segments.push({ text: template.slice(lastIndex), code: false });
    }
    return segments;
  }

  let { children } = $props();

  let pingAttempted = $state(false);
  let daemonPing = $state<PingResult>({ ok: false, error: t("app_shell.ping_before") });
  const ping = $derived<PingResult>(
    progressStore.consecutiveErrors > 0
      ? { ok: false, error: t("app_shell.ping_disconnected") }
      : daemonPing,
  );
  let isShuttingDown = $state(false);
  let shutdownDone = $state(false);
  let commandPaletteOpen = $state(false);
  const shutdownDoneGuideSegments = $derived(splitCodeSegments(t("app_shell.shutdown_done_guide")));

  const commandPaletteLoader = createLazyComponent(() => loadCommandPalette());
  const LoadedCommandPalette = $derived(commandPaletteLoader.component);
  $effect(() => {
    if (commandPaletteOpen && !LoadedCommandPalette) {
      void commandPaletteLoader.ensure().catch((err) => {
        commandPaletteOpen = false;
        errorStore.reportError(err);
      });
    }
  });

  const folderPickerLoader = createLazyComponent(() => loadFolderPickerModal());
  const LoadedFolderPickerModal = $derived(folderPickerLoader.component);
  $effect(() => {
    if (folderPickerStore.isOpen && !LoadedFolderPickerModal) {
      void folderPickerLoader.ensure().catch((err) => {
        folderPickerStore.cancel();
        errorStore.reportError(err);
      });
    }
  });

  let wasDisconnected = false;
  let pingInFlight = false;
  let lastPingAttemptedAt: number | null = null;

  // BND-03: progressStore 폴링과 통합하여 연결 상태를 감시 (3초 중복 pingDaemon 폴링 제거)
  onMount(() => {
    progressStore.start();
    pingInFlight = true;
    lastPingAttemptedAt = progressStore.lastSuccessAt;
    void pingDaemon().then((r) => {
      pingInFlight = false;
      pingAttempted = true;
      if (!isShuttingDown && !shutdownDone) daemonPing = r;
    });
    return () => {
      shutdownStore.close();
      progressStore.stop();
    };
  });

  $effect(() => {
    if (isShuttingDown || shutdownDone) return;
    if (progressStore.consecutiveErrors > 0) {
      wasDisconnected = true;
      lastPingAttemptedAt = null;
    } else if (
      (wasDisconnected || !daemonPing.ok) &&
      progressStore.lastSuccessAt !== null &&
      progressStore.lastSuccessAt !== lastPingAttemptedAt &&
      !pingInFlight
    ) {
      wasDisconnected = false;
      lastPingAttemptedAt = progressStore.lastSuccessAt;
      pingInFlight = true;
      void pingDaemon().then((r) => {
        pingInFlight = false;
        if (!isShuttingDown && !shutdownDone) daemonPing = r;
      });
    }
  });

  async function executeShutdown() {
    if (isShuttingDown) return;
    isShuttingDown = true;
    shutdownStore.setError("");
    try {
      await shutdownServer();
      shutdownStore.close();
      shutdownDone = true;
      progressStore.stop();
    } catch (err) {
      shutdownStore.setError(normalizeError(err).message);
    } finally {
      isShuttingDown = false;
    }
  }

  const nav = [
    { href: "/dashboard", key: "nav.dashboard" as const, shortKey: "nav.dashboard" as const, icon: "all" },
    { href: "/", key: "nav.review" as const, shortKey: "nav.review_short" as const, icon: "review" },
    { href: "/options", key: "nav.options" as const, shortKey: "nav.options" as const, icon: "options" },
  ];

  const NAV_COLLAPSE_KEY = "dupesift.navCollapsed";
  let navCollapsedPref = $state<boolean | null>(null);
  let isTabletViewport = $state(false);
  const navCollapsed = $derived(navCollapsedPref ?? isTabletViewport);
  let statusTipOpen = $state(false);
  let statusWrapEl = $state<HTMLDivElement | null>(null);

  $effect(() => {
    if (!statusTipOpen || typeof window === "undefined") return;
    const onPointerDown = (event: PointerEvent): void => {
      if (statusWrapEl && event.target instanceof Node && !statusWrapEl.contains(event.target)) {
        statusTipOpen = false;
      }
    };
    const onKeyDown = (event: KeyboardEvent): void => {
      if (event.key === "Escape") statusTipOpen = false;
    };
    window.addEventListener("pointerdown", onPointerDown);
    window.addEventListener("keydown", onKeyDown);
    return () => {
      window.removeEventListener("pointerdown", onPointerDown);
      window.removeEventListener("keydown", onKeyDown);
    };
  });

  onMount(() => {
    const stored = safeStorageGet(NAV_COLLAPSE_KEY);
    if (stored === "1") navCollapsedPref = true;
    else if (stored === "0") navCollapsedPref = false;

    const tabletMql =
      typeof window !== "undefined" && typeof window.matchMedia === "function"
        ? window.matchMedia("(min-width: 721px) and (max-width: 860px)")
        : null;
    const syncTablet = (): void => {
      if (tabletMql) isTabletViewport = tabletMql.matches;
    };
    syncTablet();
    tabletMql?.addEventListener?.("change", syncTablet);
    return () => {
      tabletMql?.removeEventListener?.("change", syncTablet);
    };
  });

  onMount(() => {
    lockStore.loadConfig();
    if (lockStore.enabled) lockStore.lock();
  });

  $effect(() => {
    if (typeof window === "undefined") return;
    if (!lockStore.enabled) return;

    const idleMs = lockStore.idleMinutes * 60 * 1000;
    const IDLE_THROTTLE_MS = 1_000;
    let idleTimer: ReturnType<typeof setTimeout> | null = null;
    let lastActivityMs = 0;

    function scheduleIdle(): void {
      if (idleTimer) clearTimeout(idleTimer);
      if (idleMs > 0) {
        idleTimer = setTimeout(() => {
          lockStore.lock();
        }, idleMs);
      }
    }

    function resetIdle(): void {
      const now = Date.now();
      if (lastActivityMs > 0 && now - lastActivityMs < IDLE_THROTTLE_MS) return;
      lastActivityMs = now;
      scheduleIdle();
    }

    function onBlur(): void {
      if (lockStore.lockOnBlur) lockStore.lock();
    }

    function onVisibilityChange(): void {
      if (document.visibilityState === "hidden" && lockStore.lockOnBlur) {
        lockStore.lock();
      }
    }

    window.addEventListener("mousemove", resetIdle, { passive: true });
    window.addEventListener("pointerdown", resetIdle, { passive: true });
    window.addEventListener("touchstart", resetIdle, { passive: true });
    window.addEventListener("scroll", resetIdle, { passive: true, capture: true });
    window.addEventListener("keydown", resetIdle);
    window.addEventListener("click", resetIdle);
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibilityChange);
    lastActivityMs = Date.now();
    scheduleIdle();

    return () => {
      if (idleTimer) clearTimeout(idleTimer);
      window.removeEventListener("mousemove", resetIdle);
      window.removeEventListener("pointerdown", resetIdle);
      window.removeEventListener("touchstart", resetIdle);
      window.removeEventListener("scroll", resetIdle, true);
      window.removeEventListener("keydown", resetIdle);
      window.removeEventListener("click", resetIdle);
      window.removeEventListener("blur", onBlur);
      document.removeEventListener("visibilitychange", onVisibilityChange);
    };
  });

  function toggleNav(): void {
    const next = !navCollapsed;
    navCollapsedPref = next;
    safeStorageSet(NAV_COLLAPSE_KEY, next ? "1" : "0");
  }

  $effect(() => {
    if (typeof window === "undefined") return;
    function onWindowError(event: ErrorEvent): void {
      errorStore.reportError(event.error ?? event.message);
    }
    function onUnhandledRejection(event: PromiseRejectionEvent): void {
      errorStore.reportError(event.reason);
    }
    function onWindowKeydown(event: KeyboardEvent): void {
      if (
        (event.metaKey || event.ctrlKey) &&
        !event.altKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "k"
      ) {
        if (lockStore.isLocked || shutdownStore.confirmOpen || shutdownDone) return;
        const openDialog = document.querySelector("dialog[open]");
        if (openDialog && !openDialog.classList.contains("cmd-palette")) return;
        event.preventDefault();
        commandPaletteOpen = !commandPaletteOpen;
      }
    }
    window.addEventListener("error", onWindowError);
    window.addEventListener("unhandledrejection", onUnhandledRejection);
    window.addEventListener("keydown", onWindowKeydown);
    return () => {
      window.removeEventListener("error", onWindowError);
      window.removeEventListener("unhandledrejection", onUnhandledRejection);
      window.removeEventListener("keydown", onWindowKeydown);
    };
  });
</script>

<div class="shell" class:shell--nav-collapsed={navCollapsed}>
  <a href="#main-content" class="skip-link">{t("app_shell.skip_to_main")}</a>
  <aside class="sidebar">
    <div class="sidebar__head">
      <div class="sidebar__brand" aria-label="dupesift">
        <span class="sidebar__brand-mark">D</span>
        <span class="sidebar__brand-copy">
          <strong>dupesift</strong>
          <small>{t("app_shell.brand_tagline")}</small>
        </span>
      </div>
      <button
        class="sidebar__toggle"
        type="button"
        onclick={toggleNav}
        aria-label={navCollapsed ? t("app_shell.sidebar_expand") : t("app_shell.sidebar_collapse")}
        title={navCollapsed ? t("app_shell.sidebar_expand") : t("app_shell.sidebar_collapse")}
      >
        <Icon name={navCollapsed ? "double-right" : "double-left"} />
      </button>
    </div>
    <button
      class="sidebar__cmd"
      type="button"
      onclick={() => (commandPaletteOpen = true)}
      title={t("app_shell.cmd_palette_aria")}
      aria-keyshortcuts="Control+K Meta+K"
      data-testid="command-palette-trigger"
    >
      <Icon name="search" class="sidebar__cmd-icon" />
      <span class="sidebar__cmd-label">{t("app_shell.cmd_palette_trigger")}</span>
      <kbd class="sidebar__cmd-kbd" aria-hidden="true">Ctrl K</kbd>
    </button>
    <nav class="sidebar__nav" aria-label={t("app_shell.primary_nav_aria")}>
      {#each nav as item (item.href)}
        {@const parent = item.href === "/dashboard" && page.url.pathname === "/redownloads"}
        <a
          class="sidebar__link"
          class:sidebar__link--active={parent || page.url.pathname === item.href}
          aria-current={parent ? "location" : page.url.pathname === item.href ? "page" : undefined}
          href={item.href}
          title={t(item.key)}
          aria-label={t(item.key)}
        >
          <Icon name={item.icon} class="sidebar__icon" />
          <span class="sidebar__label">{t(item.key)}</span>
          <span class="sidebar__label-compact" aria-hidden="true">{t(item.shortKey)}</span>
        </a>
      {/each}
    </nav>
    <div class="sidebar__footer">
      <div class="sidebar__status-wrap" bind:this={statusWrapEl}>
        <button
          type="button"
          class="sidebar__status"
          aria-expanded={statusTipOpen}
          aria-controls="sidebar-status-tip"
          aria-label={statusLabel(ping)}
          data-tooltip={statusLabel(ping)}
          onclick={() => (statusTipOpen = !statusTipOpen)}
        >
          <span
            class="status-dot {statusClass(ping, pingAttempted || progressStore.consecutiveErrors > 0)}"
            aria-hidden="true"
          ></span>
          {#if ping.ok}
            <span class="sidebar__status-version">{t("app_shell.status_connected_simple")}</span>
          {:else}
            <span class="sidebar__status-version">{t("app_shell.status_connecting")}</span>
          {/if}
        </button>
        <span
          id="sidebar-status-tip"
          class="sidebar__status-tip"
          class:sidebar__status-tip--open={statusTipOpen}
          role="status"
          aria-live="polite"
        >
          {statusLabel(ping)}
        </span>
      </div>
    </div>
  </aside>

  <main id="main-content" class="shell__main" tabindex="-1">
    <svelte:boundary onerror={(error) => errorStore.reportError(error)}>
      {@render children()}
      {#snippet failed(_error, reset)}

        <div class="boundary-fallback" role="alert">
          <p class="boundary-fallback__msg">{t("app_shell.boundary_error")}</p>
          <button class="btn btn--outline" type="button" onclick={reset}>
            {t("app_shell.retry")}
          </button>
        </div>
      {/snippet}
    </svelte:boundary>
  </main>


  <ErrorToast />


  <ProtocolGate {ping} />


  <ScreenLock />

  {#if LoadedCommandPalette}
    <LoadedCommandPalette bind:open={commandPaletteOpen} />
  {/if}

  {#if LoadedFolderPickerModal}
    <LoadedFolderPickerModal />
  {/if}

  <ModalDialog
    bind:open={shutdownStore.confirmOpen}
    busy={isShuttingDown}
    unstyled={true}
    titleId="shutdown-modal-title"
    class="shutdown-modal"
    onclose={() => {
      shutdownStore.setError("");
    }}
  >
    <div class="shutdown-modal__icon">
      <Icon name="power" />
    </div>
    <h2 id="shutdown-modal-title" class="shutdown-modal__title">{t("app_shell.shutdown_modal_title")}</h2>
    <p class="shutdown-modal__desc">
      {t("app_shell.shutdown_modal_desc1")}<br />
      {t("app_shell.shutdown_modal_desc2")}
    </p>
    {#if shutdownStore.error}
      <p class="shutdown-modal__error" role="alert" data-testid="shutdown-error">{shutdownStore.error}</p>
    {/if}
    <div class="shutdown-modal__actions">
      <!-- svelte-ignore a11y_autofocus -->
      <button
        class="btn btn--outline"
        type="button"
        autofocus
        disabled={isShuttingDown}
        onclick={() => shutdownStore.close()}
      >
        {t("app_shell.cancel")}
      </button>
      <button
        class="btn btn--danger"
        type="button"
        disabled={isShuttingDown}
        aria-busy={isShuttingDown}
        onclick={executeShutdown}
      >
        {t("app_shell.shutdown_modal_confirm")}
      </button>
    </div>
  </ModalDialog>

  <ModalDialog
    open={shutdownDone}
    busy={true}
    role="alertdialog"
    keepMounted={true}
    unstyled={true}
    titleId="shutdown-done-title"
    class="shutdown-done-card"
  >
    <div class="shutdown-done-card__badge">
      <Icon name="power" />
    </div>
    <h2 id="shutdown-done-title" class="shutdown-done-card__title">{t("app_shell.shutdown_done_title")}</h2>
    <p class="shutdown-done-card__desc">
      {t("app_shell.shutdown_done_desc1")}<br />
      {t("app_shell.shutdown_done_desc2")}
    </p>
    <div class="shutdown-done-card__guide">
      {#each shutdownDoneGuideSegments as segment, i (`${i}:${segment.code ? "c" : "t"}:${segment.text}`)}
        {#if segment.code}<code>{segment.text}</code>{:else}{segment.text}{/if}
      {/each}
    </div>
  </ModalDialog>
</div>

<style>
  .shell {
    --sidebar-w: min(clamp(14rem, 17.5vw, 18rem), 28vw);
    display: grid;
    grid-template-columns: calc(var(--sidebar-w) + env(safe-area-inset-left, 0px)) minmax(0, 1fr);
    grid-template-rows: minmax(0, 1fr);
    height: 100dvh;
  }
  .sidebar {
    display: flex;
    flex-direction: column;
    gap: var(--space-xs);
    padding: max(18px, env(safe-area-inset-top, 0px)) 14px max(18px, env(safe-area-inset-bottom, 0px)) max(14px, env(safe-area-inset-left, 0px));
    background: var(--color-canvas-soft);
    border-right: 1px solid var(--color-hairline);
    overflow-y: auto;
    overscroll-behavior: contain;
  }
  .sidebar__brand {
    display: flex;
    align-items: center;
    gap: 10px;
    min-width: 0;
  }
  .sidebar__brand-mark {
    display: inline-grid;
    width: 32px;
    height: 32px;
    flex: none;
    place-items: center;
    border-radius: var(--radius-md);
    border: 1px solid var(--color-hairline-strong);
    background: var(--color-canvas-elevated);
    color: var(--color-ink);
    font-size: var(--type-title-sm-size);
    font-weight: var(--font-weight-strong);
  }
  .sidebar__brand-copy {
    display: flex;
    flex-direction: column;
    min-width: 0;
    line-height: 1.1;
  }
  .sidebar__brand-copy strong {
    font-size: var(--type-title-sm-size);
    letter-spacing: -0.01em;
    overflow-wrap: break-word;
  }
  .sidebar__brand-copy small {
    margin-top: 3px;
    color: var(--color-muted-soft);
    font-size: var(--type-caption-uppercase-size);
    letter-spacing: 0.08em;
    text-transform: uppercase;
    overflow-wrap: break-word;
  }
  .sidebar__nav {
    display: flex;
    flex-direction: column;
    gap: var(--space-xxxs);
  }
  .sidebar__cmd {
    position: relative;
    display: flex;
    align-items: center;
    gap: 8px;
    width: 100%;
    min-height: 34px;
    padding: 6px 10px;
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-md);
    background: var(--color-canvas);
    color: var(--color-muted);
    font-size: var(--type-caption-size);
    text-align: left;
    cursor: pointer;
    transition: color 150ms ease-out, border-color 150ms ease-out, background-color 150ms ease-out;
  }
  .sidebar__cmd:hover {
    color: var(--color-ink);
    border-color: var(--color-hairline-strong);
    background: var(--color-surface-card);
  }
  :global(.sidebar__cmd-icon) {
    display: inline-flex;
    flex: none;
    font-size: 1.05em;
  }
  .sidebar__cmd-label {
    flex: 1;
    min-width: 0;
    overflow: hidden;
    text-overflow: ellipsis;
    white-space: nowrap;
  }
  .sidebar__cmd-kbd {
    flex: none;
    padding: 1px 5px;
    border: 1px solid var(--color-hairline-strong);
    border-radius: var(--radius-xs);
    background: var(--color-surface-card);
    color: var(--color-muted-soft);
    font-family: var(--font-mono);
    font-size: var(--type-caption-uppercase-size);
    line-height: 1.3;
  }
  .sidebar__link {
    display: flex;
    align-items: center;
    gap: var(--space-xs);
    min-width: 0;
    padding: 11px 12px;
    color: var(--color-body);
    font-size: var(--type-nav-link-size);
    font-weight: var(--type-nav-link-weight);
    letter-spacing: var(--type-nav-link-tracking);
    text-transform: var(--type-nav-link-transform);
    border: 1px solid transparent;
    border-radius: var(--radius-md);
    transition: color 150ms ease-out, background-color 150ms ease-out, border-color 150ms ease-out;
  }
  .sidebar__label {
    min-width: 0;
    overflow-wrap: break-word;
  }

  :global(.sidebar__icon) {
    display: inline-flex;
    font-size: 1.25em;
    flex: none;
  }
  .sidebar__link:hover {
    color: var(--color-ink);
    background: var(--color-surface-hover);
  }
  .sidebar__link--active {
    color: var(--color-ink);
    border-color: var(--color-hairline-strong);
    background: var(--color-canvas-elevated);
  }
  .shell__main {
    position: relative;
    overflow: hidden;
    min-width: 0;
    min-height: 0;
    padding-right: env(safe-area-inset-right, 0px);
  }



  .sidebar__footer {
    margin-top: auto;
    display: flex;
    flex-direction: column;
    gap: var(--space-xxs);
  }
  .sidebar__status-wrap {
    position: relative;
  }
  .sidebar__status {
    position: relative;
    display: flex;
    align-items: center;
    gap: var(--space-xs);
    width: 100%;
    padding: var(--space-xxs) var(--space-xs);
    background: transparent;
    border: 0;
    border-radius: var(--radius-md);
    color: var(--color-body);
    font-size: var(--type-caption-size);
    font-variant-numeric: tabular-nums;
    text-align: left;
    cursor: pointer;
  }
  .sidebar__status:hover {
    color: var(--color-ink);
    background: var(--color-surface-hover);
  }

  /* Shutdown confirmation modal (native <dialog> via ModalDialog) */
  :global(dialog.shutdown-modal) {
    max-width: 440px;
    width: min(440px, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    max-height: calc(100dvh - var(--space-md) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px));
    overflow-y: auto;
    overscroll-behavior: contain;
    margin: auto;
    padding: clamp(var(--space-sm), 4vw, 28px);
    background: var(--color-canvas-soft);
    color: var(--color-ink);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-xl);
    box-shadow: var(--shadow-float);
    text-align: center;
  }
  :global(dialog.shutdown-modal[open]) {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-xs);
  }
  :global(dialog.shutdown-modal)::backdrop {
    background: var(--color-scrim);
  }
  .shutdown-modal__icon {
    display: inline-grid;
    place-items: center;
    width: 48px;
    height: 48px;
    border-radius: var(--radius-full);
    background: var(--color-warning-bg);
    color: var(--color-warning-text);
    font-size: var(--type-display-md-size);
    margin-bottom: var(--space-xxs);
  }
  .shutdown-modal__title {
    font-size: var(--type-title-md-size);
    color: var(--color-ink);
  }
  .shutdown-modal__desc {
    color: var(--color-muted);
    font-size: var(--type-body-sm-size);
    line-height: 1.5;
    margin: 0;
  }
  .shutdown-modal__error {
    color: var(--color-warning-text);
    font-size: var(--type-body-sm-size);
    line-height: 1.5;
    margin: 0;
    overflow-wrap: anywhere;
  }
  .shutdown-modal__actions {
    display: flex;
    flex-wrap: wrap;
    gap: var(--space-xs);
    width: 100%;
    margin-top: var(--space-sm);
  }
  .shutdown-modal__actions .btn {
    flex: 1 1 120px;
  }

  /* Fullscreen shutdown done modal (native <dialog> via ModalDialog) */
  :global(dialog.shutdown-done-card) {
    max-width: 480px;
    width: min(480px, calc(100% - var(--space-sm) - env(safe-area-inset-left, 0px) - env(safe-area-inset-right, 0px)));
    max-height: calc(100dvh - var(--space-md) - env(safe-area-inset-top, 0px) - env(safe-area-inset-bottom, 0px));
    overflow-y: auto;
    overscroll-behavior: contain;
    margin: auto;
    padding: clamp(var(--space-sm), 5vw, 40px) clamp(var(--space-sm), 4vw, 32px);
    background: var(--color-canvas-soft);
    color: var(--color-ink);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-xl);
    box-shadow: var(--shadow-float);
    text-align: center;
  }
  :global(dialog.shutdown-done-card[open]) {
    display: flex;
    flex-direction: column;
    align-items: center;
    gap: var(--space-sm);
  }
  :global(dialog.shutdown-done-card)::backdrop {
    background: var(--color-canvas);
  }
  .shutdown-done-card__badge {
    display: inline-grid;
    place-items: center;
    width: 64px;
    height: 64px;
    border-radius: var(--radius-full);
    background: var(--color-canvas-elevated);
    color: var(--color-muted);
    border: 1px solid var(--color-hairline);
    font-size: var(--type-display-lg-size);
  }
  .shutdown-done-card__title {
    font-size: clamp(var(--type-title-md-size), 3vw, var(--type-display-md-size));
    color: var(--color-ink);
  }
  .shutdown-done-card__desc {
    color: var(--color-muted);
    font-size: var(--type-body-md-size);
    line-height: 1.6;
    margin: 0;
  }
  .shutdown-done-card__guide {
    max-width: 100%;
    overflow-wrap: anywhere;
    padding: 12px 18px;
    background: var(--color-canvas);
    border: 1px solid var(--color-hairline);
    border-radius: var(--radius-md);
    color: var(--color-muted-soft);
    font-size: var(--type-caption-size);
    margin: var(--space-xxs) 0;
  }
  .shutdown-done-card__guide :global(code) {
    color: var(--color-ink);
    background: var(--color-canvas-elevated);
    border: 1px solid var(--color-hairline);
    padding: 2px 6px;
    border-radius: var(--radius-sm);
    font-family: var(--font-mono);
    font-weight: var(--font-weight-strong);
  }



  .sidebar__status-tip {
    display: none;
    position: fixed;
    left: calc(var(--sidebar-w) + env(safe-area-inset-left, 0px) + var(--space-xxs));
    bottom: max(18px, env(safe-area-inset-bottom, 0px));
    width: max-content;
    max-width: min(260px, calc(100dvw - 24px));
    white-space: normal;
    overflow-wrap: break-word;
    padding: var(--space-xxs) var(--space-sm);
    background: var(--color-ink);
    color: var(--color-canvas);
    border-radius: var(--radius-sm);
    box-shadow: var(--shadow-float);
    font-size: var(--type-caption-size);
    z-index: 30;
  }
  .shell--nav-collapsed .sidebar__status-tip {
    left: calc(68px + env(safe-area-inset-left, 0px) + var(--space-xxs));
  }
  .sidebar__status-wrap:hover .sidebar__status-tip,
  .sidebar__status:focus-visible + .sidebar__status-tip,
  .sidebar__status-tip--open {
    display: block;
  }
  .status-dot {
    flex: none;
    width: 9px;
    height: 9px;
    border-radius: var(--radius-full);
    background: var(--color-muted);
  }
  .status-dot.status--ok {
    background: var(--color-success-icon);
  }
  .status-dot.status--bad {
    background: var(--color-warning-icon);
  }

  .sidebar__head {
    display: flex;
    align-items: center;
    justify-content: space-between;
    gap: var(--space-xxs);
  }
  .sidebar__toggle {
    flex: none;
    background: transparent;
    width: 30px;
    height: 30px;
    padding: 0;
    border: 0;
    border-radius: var(--radius-md);
    color: var(--color-muted);
    font-size: var(--type-body-md-size);
    line-height: 1;
    cursor: pointer;
  }
  .sidebar__toggle:hover {
    color: var(--color-ink);
    background: var(--color-surface-hover);
  }
  @media (pointer: coarse) {
    .sidebar__toggle {
      width: 44px;
      height: 44px;
      min-block-size: 44px;
      min-inline-size: 44px;
    }
  }



  .shell--nav-collapsed {
    grid-template-columns: calc(68px + env(safe-area-inset-left, 0px)) minmax(0, 1fr);
  }
  .shell--nav-collapsed .sidebar {
    padding-left: max(10px, env(safe-area-inset-left, 0px));
    padding-right: 10px;
  }
  .shell--nav-collapsed .sidebar__brand-copy,
  .shell--nav-collapsed .sidebar__label,
  .shell--nav-collapsed .sidebar__label-compact,
  .shell--nav-collapsed .sidebar__status-version,
  .shell--nav-collapsed .sidebar__cmd-kbd {
    display: none;
  }
  .shell--nav-collapsed .sidebar__cmd-label {
    position: absolute;
    width: 1px;
    height: 1px;
    padding: 0;
    margin: -1px;
    overflow: hidden;
    clip-path: inset(50%);
    white-space: nowrap;
    border: 0;
  }
  .shell--nav-collapsed .sidebar__cmd {
    justify-content: center;
    padding: 6px 0;
  }
  .sidebar__label-compact {
    display: none;
  }
  .shell--nav-collapsed .sidebar__head {
    flex-direction: column;
    justify-content: center;
  }





  .shell--nav-collapsed .sidebar__status {
    justify-content: center;
    padding-left: 0;
    padding-right: 0;
  }
  .shell--nav-collapsed .sidebar__link {
    justify-content: center;
  }

  .boundary-fallback {
    display: flex;
    flex-direction: column;
    align-items: center;
    justify-content: center;
    gap: var(--space-md);
    height: 100%;
    padding: var(--space-lg);
    text-align: center;
  }

  @media (forced-colors: active) {
    .sidebar__link[aria-current="page"],
    .sidebar__link[aria-current="location"] {
      border-color: Highlight;
      outline: 1px solid Highlight;
    }
  }

  @media (max-width: 720px) {
    .shell,
    .shell--nav-collapsed {
      grid-template-columns: minmax(0, 1fr);
      grid-template-rows: auto minmax(0, 1fr);
      padding-bottom: var(--mobile-nav-clearance);
    }
    .sidebar,
    .shell--nav-collapsed .sidebar {
      flex-direction: row;
      align-items: center;
      justify-content: space-between;
      gap: var(--space-xxs);
      padding: max(6px, env(safe-area-inset-top, 0px)) max(12px, env(safe-area-inset-right, 0px)) 6px max(12px, env(safe-area-inset-left, 0px));
      border-right: 0;
      border-bottom: 1px solid var(--color-hairline);
      overflow-y: visible;
    }
    .sidebar__head,
    .shell--nav-collapsed .sidebar__head {
      flex: 0 1 auto;
      min-width: 0;
      flex-direction: row;
      justify-content: flex-start;
    }
    .sidebar__brand-copy,
    .shell--nav-collapsed .sidebar__brand-copy {
      display: flex;
    }
    .sidebar__brand-copy strong {
      white-space: nowrap;
    }
    .sidebar__brand-copy small,
    .sidebar__status-version,
    .sidebar__toggle,
    .sidebar__cmd-kbd {
      display: none;
    }
    .sidebar__cmd-label {
      position: absolute;
      width: 1px;
      height: 1px;
      padding: 0;
      margin: -1px;
      overflow: hidden;
      clip-path: inset(50%);
      white-space: nowrap;
      border: 0;
    }
    .sidebar__cmd,
    .shell--nav-collapsed .sidebar__cmd {
      order: 2;
      margin-inline-start: auto;
      width: auto;
      min-inline-size: 44px;
      min-block-size: 44px;
      padding: 0;
      justify-content: center;
      border-color: transparent;
      background: transparent;
      flex: none;
    }
    .sidebar__footer {
      order: 3;
      margin-top: 0;
      flex: none;
    }
    .sidebar__nav {
      position: fixed;
      inset-inline: 0;
      inset-block-end: 0;
      z-index: 30;
      flex-direction: row;
      align-items: stretch;
      justify-content: stretch;
      gap: var(--space-xxxs);
      padding: 6px max(var(--space-xxs), env(safe-area-inset-right, 0px)) calc(6px + env(safe-area-inset-bottom, 0px)) max(var(--space-xxs), env(safe-area-inset-left, 0px));
      background: var(--color-canvas-soft);
      border-top: 1px solid var(--color-hairline);
    }
    .sidebar__link {
      flex: 1 1 0;
      flex-direction: column;
      align-items: center;
      justify-content: center;
      gap: 2px;
      min-block-size: max(48px, 2.15rem + 12px);
      min-inline-size: 44px;
      padding: 4px 6px;
      color: var(--color-muted);
      font-weight: var(--font-weight-display);
      text-align: center;
      white-space: nowrap;
    }
    .sidebar__link:hover {
      color: var(--color-ink);
      background: var(--color-surface-hover);
    }
    .sidebar__link[aria-current="page"],
    .sidebar__link[aria-current="location"],
    .sidebar__link--active {
      color: var(--color-ink);
      font-weight: var(--font-weight-strong);
      border-color: var(--color-hairline-strong);
      background: var(--color-canvas-elevated);
    }
    .sidebar__link :global(.sidebar__icon) {
      font-size: 1.125rem;
    }
    .sidebar__label,
    .shell--nav-collapsed .sidebar__label {
      display: none;
    }
    .sidebar__label-compact,
    .shell--nav-collapsed .sidebar__label-compact {
      display: block;
      max-width: 100%;
      overflow: hidden;
      text-overflow: ellipsis;
      white-space: nowrap;
      font-size: var(--type-caption-size);
      line-height: 1.2;
      letter-spacing: 0;
      text-transform: none;
    }
    .sidebar__status,
    .shell--nav-collapsed .sidebar__status {
      width: auto;
      min-block-size: 44px;
      min-inline-size: 44px;
      justify-content: center;
      padding: 0 var(--space-xxxs);
    }
    .sidebar__status-tip,
    .shell--nav-collapsed .sidebar__status-tip {
      position: absolute;
      left: auto;
      right: 0;
      top: calc(100% + 6px);
      bottom: auto;
      z-index: 35;
    }
    .shell__main {
      padding-inline-start: env(safe-area-inset-left, 0px);
      padding-inline-end: env(safe-area-inset-right, 0px);
    }
  }
  .boundary-fallback__msg {
    color: var(--color-warning-text);
    font-size: var(--type-body-md-size);
  }
</style>
