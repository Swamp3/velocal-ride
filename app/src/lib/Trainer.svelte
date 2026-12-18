<script lang="ts">
  import { api, clock, type Trainer, type WorkoutInfo } from "./api";
  import WorkoutPicker from "./WorkoutPicker.svelte";

  let { trainer = $bindable() }: { trainer: Trainer } = $props();
  let picking = $state(false);
  let selected = $state.raw<WorkoutInfo>();
  const workout = $derived(trainer.choice !== "target" && trainer.choice !== "grade");
  $effect(() => {
    const choice = trainer.choice;
    selected = undefined;
    if (!workout) return;
    let gone = false;
    api.workouts().then(items => {
      if (!gone) selected = items.find(item => String(item.id) === choice);
    }, () => {});
    return () => { gone = true; };
  });
</script>

<div id="control" class="resistance" role="group" aria-label="Trainer mode">
  <button aria-pressed={trainer.choice === "grade"} onclick={() => (trainer.choice = "grade")}>Route grade</button>
  <button aria-pressed={trainer.choice === "target"} onclick={() => (trainer.choice = "target")}>ERG target</button>
  <button aria-pressed={workout} aria-haspopup="dialog" onclick={() => (picking = true)}>Workout…</button>
</div>
{#if workout}
  <button class="selected" title={selected?.name} onclick={() => (picking = true)}>
    <span>{selected?.name ?? "Selected workout"}</span>
    {#if selected}<small>{clock(selected.seconds)}</small>{/if}
  </button>
{:else if trainer.choice === "target"}
  <input class="watts" aria-label="Target in watts" type="number" min="50" max="1000" step="5" bind:value={trainer.watts} />
  <span>W</span>
  <label><input type="checkbox" bind:checked={trainer.free} /> Allow − / + adjustments</label>
{/if}
<WorkoutPicker open={picking} title="Choose a workout" oncancel={() => (picking = false)}
  start={id => { trainer.choice = String(id); picking = false; }} />

<style>
  .resistance { display: flex; padding: 3px; border-radius: 12px; background: var(--ink); border: 1px solid var(--line) }
  .resistance button { background: transparent; border: 0; color: var(--muted); padding: 8px 12px }
  .resistance button:hover { color: var(--text); background: var(--raised) }
  .resistance button[aria-pressed="true"] { background: var(--raised); color: var(--accent) }
  .selected { display: inline-flex; gap: 10px; align-items: center; min-width: 0; max-width: 32ch }
  .selected span { overflow: hidden; white-space: nowrap; text-overflow: ellipsis }
  small { color: var(--muted) }
</style>
