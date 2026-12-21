<script lang="ts">
  import { onMount } from "svelte";
  import { t } from "#lib/i18n/index.ts";

  // 디자인 토큰 확인 화면은 개발 서버에서만 연다. 배포 빌드는 이 import를 지워 playground 코드가 빠진다.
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
