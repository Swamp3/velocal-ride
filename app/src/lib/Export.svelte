<script lang="ts">
  import { api } from "./api";

  let {
    sessionId,
    run,
    onsaved,
  }: {
    sessionId: number;
    run: (action: () => Promise<unknown>, label?: string) => void;
    onsaved?: (path: string) => void;
  } = $props();
  let path = $state("");

  const save = async () => {
    path = await api.export(sessionId);
    onsaved?.(path);
  };
</script>

<button onclick={() => run(save, "Exporting the ride to FIT")}>Export FIT</button>
<button onclick={() => run(() => api.reveal(sessionId), "Exporting the ride to FIT")}>Show in folder</button>
{#if path}<span class="muted saved" role="status">Saved to {path}</span>{/if}
