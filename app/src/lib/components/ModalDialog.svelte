<script lang="ts">
  import type { Snippet } from "svelte";

  let {
    open = $bindable(false),
    busy = false,
    titleId,
    descId,
    role,
    keepMounted = false,
    unstyled = false,
    class: className = "",
    testId,
    onclose: onCloseCallback,
    onkeydown,
    children,
  }: {
    open?: boolean;
    busy?: boolean;
    titleId: string;
    descId?: string;
    role?: "dialog" | "alertdialog";
    keepMounted?: boolean;
    unstyled?: boolean;
    class?: string;
    testId?: string;
    onclose?: () => void;
    onkeydown?: (event: KeyboardEvent) => void;
    children: Snippet;
  } = $props();

  let dialogEl: HTMLDialogElement | null = $state(null);
  let pressedOutside = false;
  let previouslyFocused: HTMLElement | null = null;

  function supportsClosedBy(): boolean {
    return typeof HTMLDialogElement !== "undefined" && "closedBy" in HTMLDialogElement.prototype;
  }

  function isPointerOutsideDialog(event: PointerEvent, dialog: HTMLDialogElement): boolean {
    const rect = dialog.getBoundingClientRect();
    return (
      event.clientX < rect.left ||
      event.clientX > rect.right ||
      event.clientY < rect.top ||
      event.clientY > rect.bottom
    );
  }

  function restoreFocus(): void {
    const target = previouslyFocused;
    previouslyFocused = null;
    if (target && target.isConnected) {
      target.focus();
    }
  }

  $effect(() => {
    const dialog = dialogEl;
    if (!dialog) return;
    if (open) {
      if (!dialog.open) {
        previouslyFocused =
          document.activeElement instanceof HTMLElement ? document.activeElement : null;
        dialog.showModal();
        // showModal focuses the first focusable child. In the delete dialogs that is the mode
        // <select>, where an arrow key silently switches trash to a link or permanent delete.
        dialog.querySelector<HTMLElement>("[data-initial-focus]")?.focus();
      }
    } else if (dialog.open) {
      dialog.close();
      restoreFocus();
    }
  });

  function onCancel(event: Event): void {
    if (busy) {
      event.preventDefault();
    }
  }

  function onClose(): void {
    if (open && busy) {
      if (dialogEl && !dialogEl.open) dialogEl.showModal();
      return;
    }
    open = false;
    restoreFocus();
    onCloseCallback?.();
  }

  function onPointerDown(event: PointerEvent): void {
    if (busy || supportsClosedBy() || !dialogEl) {
      pressedOutside = false;
      return;
    }
    pressedOutside = isPointerOutsideDialog(event, dialogEl);
  }

  function onPointerUp(event: PointerEvent): void {
    if (busy || supportsClosedBy() || !dialogEl) {
      pressedOutside = false;
      return;
    }
    if (pressedOutside && isPointerOutsideDialog(event, dialogEl)) {
      if (dialogEl.open) {
        dialogEl.close();
      } else {
        open = false;
        restoreFocus();
        onCloseCallback?.();
      }
    }
    pressedOutside = false;
  }
</script>

<dialog
  bind:this={dialogEl}
  class={unstyled ? className : `dlg__content ${className}`.trim()}
  data-testid={testId}
  {role}
  aria-labelledby={titleId}
  aria-describedby={descId}
  aria-modal="true"
  closedby={busy ? "none" : "any"}
  oncancel={onCancel}
  onclose={onClose}
  {onkeydown}
  onpointerdown={onPointerDown}
  onpointerup={onPointerUp}
>
  {#if open || keepMounted}
    {@render children()}
  {/if}
</dialog>
