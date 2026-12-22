<script module lang="ts">
  import { onAuthRestored } from "#lib/ipc/rpc.ts";

  // Share a single window auth-restored subscription across all mounted Thumbnail instances
  // instead of registering/unregistering one listener per card during virtual-list scrolling.
  let authRestoreSeq = $state(0);
  let authSubscribed = false;

  function ensureAuthRestoreSubscription(): void {
    if (authSubscribed || typeof window === "undefined") return;
    authSubscribed = true;
    onAuthRestored(() => {
      authRestoreSeq += 1;
    });
  }
</script>

<script lang="ts">
  import Icon from "./Icon.svelte";
  import { t } from "#lib/i18n/index.ts";
  import { delayedFlag } from "#lib/model/delayed-flag.svelte.ts";

  let {
    src,
    alt,
    fileId = null,
    revision = "",
    timestampMs,
    resolveThumbnailUrl,
    fetchThumbnail,
    failureText,
    onfail,
  }: {
    src: string | null;
    alt: string;
    fileId?: number | null;
    /** 썸네일 내용 버전. 바뀌면 같은 fileId라도 이전 이미지를 비우고 다시 받는다. */
    revision?: string;
    timestampMs?: number;
    /** 동기 URL 해석기(예: RpcDataSource.thumbnailUrl). 있으면 비동기 Effect·placeholder 교체를 생략한다. */
    resolveThumbnailUrl?: (fileId: number, revision?: string, timestampMs?: number) => string | null;
    fetchThumbnail?: (fileId: number, signal?: AbortSignal, revision?: string, timestampMs?: number) => Promise<string | null>;
    failureText?: string;
    onfail?: () => void;
  } = $props();

  ensureAuthRestoreSubscription();

  const syncUrl = $derived(
    src !== null
      ? src
      : fileId !== null && resolveThumbnailUrl
        ? resolveThumbnailUrl(fileId, revision, timestampMs)
        : null,
  );

  let lazyUrl = $state<string | null>(null);
  let pending = $state(false);
  const showPending = delayedFlag(() => pending);
  let requestedFor: string | null = null;

  $effect(() => {
    if (syncUrl !== null || fileId === null || !fetchThumbnail) {
      pending = false;
      lazyUrl = null;
      return;
    }
    const id = `${fileId}:${revision}:${timestampMs ?? "representative"}`;
    if (requestedFor === id) return;
    requestedFor = id;
    lazyUrl = null;
    pending = true;
    let cancelled = false;
    const controller = new AbortController();

    fetchThumbnail(fileId, controller.signal, revision, timestampMs)
      .then((url) => {
        if (!cancelled && requestedFor === id) {
          lazyUrl = url;
          pending = false;
        }
      })
      .catch(() => {
        if (!cancelled && requestedFor === id) {
          pending = false;
        }
      });

    return () => {
      cancelled = true;
      controller.abort();
      requestedFor = null;
    };
  });

  const display = $derived(syncUrl ?? lazyUrl);
  // An image URL that fails to load (missing file, 404) falls back to the placeholder.
  // Keying failure by identity + authRestoreSeq avoids per-instance $effect subscriptions.
  let failedKey = $state<string | null>(null);
  const currentKey = $derived(
    display !== null
      ? `${authRestoreSeq}:${fileId ?? ""}:${revision}:${timestampMs ?? ""}:${display}`
      : null,
  );
  const shown = $derived(display !== null && currentKey !== failedKey ? display : null);
</script>

<span class="thumb">
  {#if shown}
    <img class="thumb__img" src={shown} {alt} loading="lazy" decoding="async" onerror={() => { failedKey = currentKey; onfail?.(); }} />
  {:else if showPending.current}
    <span class="thumb__placeholder thumb__placeholder--pending" role={alt ? "img" : undefined} aria-label={alt || undefined}>
      <span class="thumb__pending-dot"></span>{t("thumbnail.preparing")}
    </span>
  {:else if pending}
    <!-- 짧은 조회에 "준비 중"이 깜빡이지 않게 표시를 늦추는 동안은 빈 자리만 둔다. -->
    <span class="thumb__placeholder" role={alt ? "img" : undefined} aria-label={alt || undefined}></span>
  {:else if failureText}
    <span class="thumb__placeholder thumb__placeholder--failure" role={alt ? "img" : undefined} aria-label={alt ? `${alt}: ${failureText}` : undefined}>{failureText}</span>
  {:else}
    <span class="thumb__placeholder" role={alt ? "img" : undefined} aria-label={alt || undefined} data-testid="thumb-placeholder">
      <Icon name="film" class="thumb__placeholder-icon" />
    </span>
  {/if}
</span>

<style>
  .thumb {
    display: block;
    position: relative;
    aspect-ratio: 16 / 9;
    background: var(--color-canvas-elevated);
    overflow: hidden;
    border-radius: var(--radius-lg);
  }
  .thumb__img {
    width: 100%;
    height: 100%;
    object-fit: cover;
    display: block;
  }
  .thumb__placeholder {
    width: 100%;
    height: 100%;
    display: flex;
    align-items: center;
    justify-content: center;
    color: var(--color-muted-soft);
    font-size: var(--type-display-md-size);
  }
  :global(.thumb__placeholder-icon) {
    width: 1.25em;
    height: 1.25em;
    opacity: 0.65;
  }
  

  .thumb__placeholder--pending {
    flex-direction: column;
    gap: var(--space-xxs);
    background: var(--color-canvas-elevated);
    color: var(--color-muted);
    font-size: var(--type-caption-size);
  }
  .thumb__placeholder--failure {
    padding: var(--space-sm);
    font-size: var(--type-caption-size);
    text-align: center;
  }
  .thumb__pending-dot {
    width: 8px;
    height: 8px;
    border-radius: var(--radius-full);
    background: var(--color-muted);
  }
</style>
