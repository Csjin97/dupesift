// Loading indicators appear only after a short delay and, once shown, stay long enough not to flicker
// (DESIGN.md "상태 화면": show after 150-300 ms, keep at least 300 ms). Call during component init.
export const LOADING_SHOW_DELAY_MS = 200;
export const LOADING_MIN_VISIBLE_MS = 300;

export function delayedFlag(
  source: () => boolean,
  showDelayMs = LOADING_SHOW_DELAY_MS,
  minVisibleMs = LOADING_MIN_VISIBLE_MS,
): { readonly current: boolean } {
  let shown = $state(false);
  let shownAt = 0;
  $effect(() => {
    const on = source();
    let timer: ReturnType<typeof setTimeout> | undefined;
    if (on && !shown) {
      timer = setTimeout(() => {
        shown = true;
        shownAt = Date.now();
      }, showDelayMs);
    } else if (!on && shown) {
      timer = setTimeout(() => {
        shown = false;
      }, Math.max(0, minVisibleMs - (Date.now() - shownAt)));
    }
    return () => clearTimeout(timer);
  });
  return {
    get current() {
      return shown;
    },
  };
}
