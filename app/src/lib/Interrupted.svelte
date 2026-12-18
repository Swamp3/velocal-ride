<script lang="ts">
  import { onMount } from "svelte";
  import { api, when, type Ridden } from "./api";
  import Export from "./Export.svelte";

  let { run }: { run: (action: () => Promise<unknown>, label?: string) => void } = $props();
  let rides = $state<Ridden[]>([]);

  let saved = $state("");

  const load = async () => (rides = await api.interrupted());
  // An exported ride is dealt with, so its banner goes. The path stays visible.
  const exported = (path: string) => {
    saved = path;
    run(load);
  };
  onMount(() => run(load));
</script>

{#if saved}<p role="status">Interrupted ride saved to {saved}</p>{/if}

{#each rides as ride (ride.id)}
  <section role="alert">
    <p>
      <strong>A ride was interrupted</strong> ({ride.route_name},
      {when(ride.start_unix)}). The pedals may still be heavy.
    </p>
    <p class="row">
      <button class="primary" onclick={() => run(api.release)}>Release resistance</button>
      <Export sessionId={ride.id} {run} onsaved={exported} />
      <button
        onclick={() =>
          run(async () => {
            await api.dismiss(ride.id);
            await load();
          })}>Dismiss</button
      >
    </p>
  </section>
{/each}
