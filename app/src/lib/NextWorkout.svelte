<script lang="ts">
  import { onMount, type Snippet } from "svelte";
  import { api, clock, type Block, type Planned, type RouteInfo } from "./api";
  import Blocks from "./Blocks.svelte";
  import Glyph from "./Glyph.svelte";
  import { dayLabel, localDay, nextPlanned } from "./plan";
  import TrainerCard from "./TrainerCard.svelte";

  // The next planned workout, on top of Routes; without one, a free ride or a workout to pick.
  let {
    busy,
    run,
    routes,
    choose,
    freeRide,
    children,
    fake,
  }: {
    busy: boolean;
    run: (action: () => Promise<unknown>, label?: string) => void;
    routes: RouteInfo[];
    choose: (id: number) => void;
    freeRide: (workoutId: number) => void;
    children: Snippet;
    fake: boolean;
  } = $props();
  let next = $state<Planned | null>(null);
  // False until read, so the "Ready to ride?" cards do not flash before a planned workout.
  let loaded = $state(false);
  let blocks = $state<Block[]>([]);
  let lastRoute = $state<number | null>(null);
  const today = localDay();

  // The route of the newest ride that had one, else the newest route.
  const route = $derived(routes.find((r) => r.id === lastRoute) ?? routes[0] ?? null);

  const load = async () => {
    next = nextPlanned(await api.planned(today, "9999-12-31"), today);
    blocks = next ? await api.workoutBlocks(next.workout_id).catch(() => []) : [];
    if (next) lastRoute = (await api.history()).find((r) => r.route_id !== null)?.route_id ?? null;
    loaded = true;
  };
  onMount(() => run(load));
</script>

{#if next}
  {@const entry = next}
  <div class="home-grid wide">
    <section class="next-workout">
      <p class="kicker">Next workout</p>
      <div class="title">
        <h2>{dayLabel(entry.day, today)}: {entry.name}</h2>
        <span class="duration">{clock(entry.seconds)}</span>
      </div>
      {#if blocks.length}<Blocks {blocks} ticks />{/if}
      {#if entry.note}<p class="note">{entry.note}</p>{/if}
      <p class="row">
        {#if route}
          <button
            class="primary"
            disabled={busy}
            onclick={() => run(() => api.start(route.id, { kind: "workout", workout_id: entry.workout_id }))}
          >
            Ride on {route.name}
          </button>
        {/if}
        <button onclick={() => choose(entry.workout_id)}>
          <Glyph name="select" /> Choose route
        </button>
        <button onclick={() => freeRide(entry.workout_id)}><Glyph name="free-ride" /> Free ride</button>
        <button
          disabled={busy}
          onclick={() =>
            run(async () => {
              await api.setPlanned(entry.id, "skipped");
              await load();
            })}
        >
          <Glyph name="skip" /> Skip
        </button>
      </p>
    </section>
    <TrainerCard {blocks} {fake} />
  </div>
{:else if loaded}
  {@render children()}
{/if}
