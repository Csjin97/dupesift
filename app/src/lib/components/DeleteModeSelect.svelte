<script lang="ts">
  import { isLinkDeleteMode, type DeleteMode } from "#lib/model/safe-delete.ts";
  import { t } from "#lib/i18n/index.ts";

  let {
    mode = $bindable(),
    busy = false,
    testId,
  }: {
    mode: DeleteMode;
    busy?: boolean;
    testId: string;
  } = $props();
</script>

<label class="dlg__field">
  <span>{t("delete_dialog.mode_label")}</span>
  <select class="input" data-testid={testId} bind:value={mode} disabled={busy}>
    <option value="trash">{t("delete_dialog.btn_trash")}</option>
    <option value="hard_link">{t("delete_dialog.title_hard_link")}</option>
    <option value="symbolic_link">{t("delete_dialog.title_symbolic_link")}</option>
    <option value="permanent">{t("delete_dialog.btn_permanent")}</option>
  </select>
</label>

{#if isLinkDeleteMode(mode)}
  <p class="dlg__issue dlg__issue--warn">
    {t("bulk_dialog.link_intro")}
    {#if mode === "hard_link"}
      {t("bulk_dialog.hard_link_warn")}
    {:else}
      {t("bulk_dialog.symlink_warn")}
    {/if}
  </p>
{/if}
