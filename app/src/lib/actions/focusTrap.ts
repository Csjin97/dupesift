export interface FocusTrapOptions {
  onEscape?: () => void;
  initialFocus?: HTMLElement | string | null;
}

const FOCUSABLE_SELECTOR = [
  'a[href]',
  'button:not([disabled])',
  'input:not([disabled])',
  'select:not([disabled])',
  'textarea:not([disabled])',
  '[tabindex]:not([tabindex="-1"])',
].join(', ');

/**
 * Traps keyboard focus within node while active, and returns focus to the
 * opener element when destroyed.
 */
export function focusTrap(node: HTMLElement, options?: FocusTrapOptions) {
  const opener = (
    typeof document !== 'undefined' ? document.activeElement : null
  ) as HTMLElement | null;

  function isVisibleAndInteractive(el: HTMLElement): boolean {
    if (el.closest('[inert], [hidden]')) return false;
    if (typeof el.checkVisibility === 'function') {
      return el.checkVisibility({ checkOpacity: false, checkVisibilityCSS: true });
    }
    const style = getComputedStyle(el);
    if (style.visibility === 'hidden' || style.visibility === 'collapse') return false;
    for (let cur: HTMLElement | null = el; cur; cur = cur.parentElement) {
      if (getComputedStyle(cur).display === 'none') return false;
      if (cur === node) break;
    }
    return true;
  }

  function getFocusableElements(): HTMLElement[] {
    return Array.from(
      node.querySelectorAll<HTMLElement>(FOCUSABLE_SELECTOR),
    ).filter((el) => {
      return (
        el.tabIndex >= 0 &&
        !el.hasAttribute('disabled') &&
        isVisibleAndInteractive(el)
      );
    });
  }

  // Set initial focus
  const focusables = getFocusableElements();
  if (options?.initialFocus) {
    const target =
      typeof options.initialFocus === 'string'
        ? node.querySelector<HTMLElement>(options.initialFocus)
        : options.initialFocus;
    if (target && typeof target.focus === 'function') {
      target.focus();
    }
  } else if (focusables.length > 0) {
    const autoFocus = node.querySelector<HTMLElement>('[autofocus]');
    if (autoFocus && focusables.includes(autoFocus)) {
      autoFocus.focus();
    } else {
      focusables[0].focus();
    }
  } else {
    if (!node.hasAttribute('tabindex')) {
      node.setAttribute('tabindex', '-1');
    }
    node.focus();
  }

  function handleKeydown(event: KeyboardEvent) {
    if (event.key === 'Escape' && options?.onEscape) {
      event.preventDefault();
      event.stopPropagation();
      options.onEscape();
      return;
    }

    if (event.key !== 'Tab') return;

    const elements = getFocusableElements();
    if (elements.length === 0) {
      event.preventDefault();
      return;
    }

    const first = elements[0];
    const last = elements[elements.length - 1];
    const active = document.activeElement;

    if (event.shiftKey) {
      if (active === first || !node.contains(active)) {
        event.preventDefault();
        last.focus();
      }
    } else {
      if (active === last || !node.contains(active)) {
        event.preventDefault();
        first.focus();
      }
    }
  }

  node.addEventListener('keydown', handleKeydown);

  return {
    update(newOptions?: FocusTrapOptions) {
      options = newOptions;
    },
    destroy() {
      node.removeEventListener('keydown', handleKeydown);
      if (opener && typeof opener.focus === 'function' && document.contains(opener)) {
        opener.focus();
      }
    },
  };
}
