<script lang="ts">
  import { onNavigate } from "$app/navigation";
  import BootstrapGate from "#lib/components/BootstrapGate.svelte";
  import AppShell from "#lib/components/AppShell.svelte";
  let { children } = $props();

  onNavigate((navigation) => {
    if (
      typeof document === "undefined" ||
      typeof document.startViewTransition !== "function" ||
      navigation.from?.url.pathname === navigation.to?.url.pathname
    ) {
      return;
    }
    if (
      typeof window !== "undefined" &&
      window.matchMedia?.("(prefers-reduced-motion: reduce)").matches
    ) {
      return;
    }
    return new Promise((resolve) => {
      document.startViewTransition(async () => {
        resolve();
        await navigation.complete;
      });
    });
  });
</script>

<BootstrapGate>
  <AppShell>{@render children()}</AppShell>
</BootstrapGate>
