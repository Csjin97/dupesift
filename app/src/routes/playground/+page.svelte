<script lang="ts">  import { onMount } from "svelte";
  import { t } from "#lib/i18n/index.ts";

  onMount(async () => {
    if (import.meta.env.DEV) await import("../../playground");
  });
</script>

<svelte:head>
  <title>{t("playground.head_title")}</title>
</svelte:head>

<header class="pg-head">
  <h1>{t("playground.title")}</h1>
  <p>
    {t("playground.desc")}

  </p>
</header>
<div id="playground"></div>
