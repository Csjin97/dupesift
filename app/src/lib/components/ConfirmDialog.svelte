<script lang="ts">
  import ModalDialog from "./ModalDialog.svelte";
  import { t } from "#lib/i18n/index.ts";

  // In-app confirmation (DESIGN.md: results and confirmations stay on screen; buttons name the action).
  // `destructive` paints the confirm button red; `acknowledge` adds a checkbox that must be ticked first.
  let {
    open = $bindable(false),
    title,
    description,
    confirmLabel,
    destructive = false,
    acknowledge,
    onconfirm,
  }: {
    open?: boolean;
    title: string;
    description: string;
    confirmLabel: string;
    destructive?: boolean;
    acknowledge?: string;
    onconfirm: () => void;
  } = $props();

  const uid = $props.id();
  const titleId = `${uid}-title`;
  const descId = `${uid}-desc`;

  let acknowledged = $state(false);
  $effect.pre(() => {
    if (open) acknowledged = false;
  });

  function confirm(): void {
    open = false;
    onconfirm();
  }
</script>

<ModalDialog bind:open {titleId} {descId}>
  <h2 id={titleId} class="dlg__title">{title}</h2>
  <p id={descId} class="dlg__desc">{description}</p>
  {#if acknowledge}
    <label class="dlg__ack">
      <input type="checkbox" bind:checked={acknowledged} />
      {acknowledge}
    </label>
  {/if}
  <div class="dlg__actions">
    <button type="button" class="btn btn--outline" data-initial-focus onclick={() => (open = false)}>{t("common.cancel")}</button>
    <button
      class="btn {destructive ? 'btn--danger' : 'btn--emphasis'}"
      type="button"
      disabled={acknowledge !== undefined && !acknowledged}
      onclick={confirm}
    >{confirmLabel}</button>
  </div>
</ModalDialog>
