<script lang="ts">
  import { onMount } from "svelte";
  import { api, type Block, type WorkoutInfo } from "./api";
  import Blocks from "./Blocks.svelte";
  import Glyph from "./Glyph.svelte";
  import { durationLabel } from "./plan";

  // Home when no workout is planned: a free ride, or one of the first workouts for the route list.
  let {
    run,
    choose, explore, setupMaps, openWorkouts,
  }: {
    run: (action: () => Promise<unknown>, label?: string) => void;
    choose: (id: number) => void;
    explore: () => void;
    setupMaps: boolean;
    openWorkouts: () => void;
  } = $props();
  let workouts = $state<WorkoutInfo[]>([]);
  let charts = $state<Record<number, Block[]>>({});

  onMount(() =>
    run(async () => {
      workouts = (await api.workouts()).slice(0, 3);
      for (const { id } of workouts) charts[id] = await api.workoutBlocks(id).catch(() => []);
    }),
  );
</script>

<div class="home-grid">
  <section class="free-card">
    <h2>Free ride</h2>
    <p>{setupMaps ? "Add a map region to explore local roads." : "Pick a road and choose your turns as you ride."}</p>
    <button class="primary" onclick={explore}>
      {setupMaps ? "Set up maps" : "Choose starting road"} <Glyph name="arrow" size={18} />
    </button>
  </section>
  <section class="featured">
    <div class="title">
      <h2>Workouts</h2>
      <button class="link" onclick={openWorkouts}>View all <Glyph name="arrow" size={16} /></button>
    </div>
    {#each workouts as workout (workout.id)}
      <button class="workout-row" title="Choose a route for {workout.name}" onclick={() => choose(workout.id)}>
        <span><strong>{workout.name}</strong><small>{durationLabel(workout.seconds)}</small></span>
        {#if charts[workout.id]?.length}<Blocks blocks={charts[workout.id]} />{/if}
        <Glyph name="arrow" size={17} />
      </button>
    {:else}
      <p class="muted">Open Workouts to import a training file.</p>
    {/each}
  </section>
</div>
