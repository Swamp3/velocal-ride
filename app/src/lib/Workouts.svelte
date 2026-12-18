<script lang="ts">
  import { onMount } from "svelte";
  import { api, clock, type WorkoutInfo } from "./api";
  import WorkoutThumb from "./WorkoutThumb.svelte";

  let { run, choose }: { run: (action: () => Promise<unknown>) => void; choose: (id: number) => void } = $props();
  let workouts = $state<WorkoutInfo[] | null>(null);
  let failed = $state(false);
  let query = $state("");
  const filter = $derived(query.trim().toLowerCase());
  const shown = $derived((workouts ?? []).filter((w) => w.name.toLowerCase().includes(filter)));


  const load = async () => {
    failed = false;
    workouts = await api.workouts().catch((error) => {
      failed = true;
      throw error;
    });
  };
  onMount(() => run(load));

  // The file's text goes to Rust, which checks it. No path is involved.
  function importFile(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    run(async () => {
      if (file.size > 1024 * 1024) throw new Error("the file is larger than 1 MB");
      await api.importWorkout(file.name, await file.text());
      query = "";
      await load();
      return `Imported ${file.name}.`;
    });
  }
</script>

<section>
  <div class="title">
    <h1>Workouts</h1>
    <label class="button">Import workout<input type="file" accept=".zwo,.erg,.mrc" onchange={importFile} /></label>
  </div>
  <p class="muted">Import .zwo, .erg or .mrc files up to 1 MB, 500 blocks and 12 hours.</p>
  {#if failed}
    <button onclick={() => run(load)}>Retry loading workouts</button>
  {:else if workouts === null}
    <p class="muted" role="status">Loading workouts…</p>
  {:else if !workouts.length}
    <p>Import your first workout to ride it on a saved route or a free ride.</p>
  {:else}
    <div class="row filters">
      <input type="search" aria-label="Find a workout" placeholder="Find a workout" bind:value={query} />
      <span class="muted" role="status">{shown.length} of {workouts.length}</span>
      {#if query}<button onclick={() => (query = "")}>Clear</button>{/if}
    </div>
    {#if shown.length}
      <table class="rows">
        <thead>
          <tr><th>Name</th><th>Blocks</th><th class="number">Duration</th><th></th></tr>
        </thead>
        <tbody>
          {#each shown as workout (workout.id)}
            <tr>
              <td>{workout.name}</td>
              <td class="thumb">
                <WorkoutThumb id={workout.id} />
              </td>
              <td class="number">{clock(workout.seconds)}</td>
              <td class="actions">
                <button class="primary" onclick={() => choose(workout.id)}>Choose route</button>
              </td>
            </tr>
          {/each}
        </tbody>
      </table>
    {:else}
      <p class="muted">No matches. Try a shorter name or clear the search.</p>
    {/if}
  {/if}
</section>

<style>
  .filters {
    margin: 20px 0 12px;
  }

  .filters input {
    width: min(320px, 60%);
  }

  td:first-child {
    overflow-wrap: anywhere;
  }

  .actions {
    white-space: nowrap;
  }
</style>
