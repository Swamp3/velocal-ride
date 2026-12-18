<script lang="ts">
  import { onMount } from "svelte";
  import { api, controlOf, km, type Block, type RouteInfo, type Trainer as TrainerChoice } from "./api";
  import { whenVisible } from "./visible";
  import Blocks from "./Blocks.svelte";
  import Confirm from "./Confirm.svelte";
  import Elevation from "./Elevation.svelte";
  import Glyph from "./Glyph.svelte";
  import Legend from "./Legend.svelte";
  import NextWorkout from "./NextWorkout.svelte";
  import ReadyToRide from "./ReadyToRide.svelte";
  import { demoTrack } from "./demo";
  import Trainer from "./Trainer.svelte";
  import { filterRoutes, ridden, split, type RouteOrder } from "./routes";

  let {
    busy,
    run,
    trainer = $bindable(),
    freeRide,
    openFreeRide,
    setupMaps,
    openMaps,
    openWorkouts,
    choose,
    fake,
  }: {
    busy: boolean;
    run: (action: () => Promise<unknown>, label?: string) => void;
    trainer: TrainerChoice;
    /** Opens Free ride with this workout chosen. */
    freeRide: (workoutId: number) => void;
    openFreeRide: () => void;
    setupMaps: boolean;
    openMaps: () => void;
    openWorkouts: () => void;
    choose: (id: number) => void;
    fake: boolean;
  } = $props();
  const workout = $derived(trainer.choice !== "target" && trainer.choice !== "grade" ? Number(trainer.choice) : null);
  let preview = $state<Block[]>([]);
  $effect(() => {
    const id = workout;
    preview = [];
    if (id !== null) {
      api.workoutBlocks(id).then((blocks) => {
        if (workout === id) preview = blocks;
      }, () => {});
    }
  });

  let routes = $state<RouteInfo[]>([]);
  let query = $state("");
  let order = $state<RouteOrder>("recent");
  let loaded = $state(false);
  let failed = $state(false);
  const sections = $derived(split(routes));
  const visible = $derived(filterRoutes(sections.yours, query, order));
  let circuits = $state<Record<number, boolean>>({});
  let repeats = $state<Record<number, boolean>>({});
  let profiles = $state<Record<number, [number, number][]>>({});
  // The free ride being named, and the name typed so far.
  let naming = $state<{ id: number; name: string } | null>(null);
  let deleting = $state<RouteInfo | null>(null);

  const load = async () => {
    failed = false;
    routes = await api.routes().catch((error) => {
      failed = true;
      throw error;
    });
    loaded = true;
  };

  function showProfile(row: HTMLElement, id: number) {
    return whenVisible(row, async () => {
      if (profiles[id]) return;
      profiles[id] = await api.geometry(id).then(g => {
        circuits[id] = g.circuit;
        return g.elevation;
      }, () => []);
    });
  }
  onMount(() => run(load));

  function keep(event: SubmitEvent) {
    event.preventDefault();
    if (!naming) return;
    const { id, name } = naming;
    run(async () => {
      await api.keepRoute(id, name);
      naming = null;
      await load();
      return `${name.trim()} is now in Your routes.`;
    }, `Keeping ${name.trim()} as a route`);
  }

  function remove(route: RouteInfo) {
    deleting = null;
    run(async () => {
      await api.deleteRoute(route.id);
      await load();
      return `Deleted ${route.name}. Its rides stay in History.`;
    }, `Deleting ${route.name}`);
  }

  function demo() {
    if (!fake || busy) return;
    run(async () => {
      const id = await api.importRoute("Demo · Airfield circuit", demoTrack());
      await load();
      await api.start(id, controlOf(trainer), true);
    }, "Starting a simulated ride");
  }

  // The file's text goes to Rust, which checks it. No path is involved.
  function importFile(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const file = input.files?.[0];
    input.value = "";
    if (!file) return;
    run(async () => {
      if (file.size > 20 * 1024 * 1024) throw new Error("the file is larger than 20 MB");
      await api.importRoute(file.name.replace(/\.gpx$/i, ""), await file.text());
      query = "";
      await load();
      return `Imported ${file.name}.`;
    }, `Importing ${file.name}`);
  }
</script>

<div class="title title-commands">
  <div>
    <h1>{workout !== null ? "Choose a route" : "Routes"}</h1>
    <span class="muted">{new Date().toLocaleDateString("en-GB", { weekday: "long", day: "numeric", month: "long" })}</span>
  </div>
  <div class="row trailing-actions">
    <label class="button"><Glyph name="upload" size={16} /> Import GPX<input type="file" accept=".gpx" disabled={busy} onchange={importFile} /></label>
  </div>
</div>
{#if workout === null}
  <NextWorkout {busy} {run} routes={[...sections.yours, ...sections.free]} {choose} {freeRide} {fake}>
    <ReadyToRide {run} {choose} {openWorkouts} {setupMaps} explore={setupMaps ? openMaps : openFreeRide} />
  </NextWorkout>
{/if}

{#snippet table(list: RouteInfo[], free: boolean)}
  <table class="rows">
    <thead>
      <tr><th>Name</th><th>Profile</th><th class="number">Length</th><th class="number">Ascent</th><th></th></tr>
    </thead>
    <tbody>
      {#each list as route (route.id)}
        <tr use:showProfile={route.id}>
          <td>
            {#if naming?.id === route.id}
              <form class="naming" onsubmit={keep}>
                <!-- svelte-ignore a11y_autofocus -->
                <input aria-label="Route name" maxlength="100" required autofocus bind:value={naming.name} />
                <button class="primary" disabled={busy || !naming.name.trim()}>Save</button>
                <button type="button" disabled={busy} onclick={() => (naming = null)}>Cancel</button>
              </form>
            {:else}
              {route.name}
            {/if}
            <span class="ridden muted">{ridden(route)}</span>
            {#if circuits[route.id]}
              <label class="repeat"><input type="checkbox" bind:checked={repeats[route.id]} /> Repeat until Stop</label>
            {/if}
          </td>
          <td class="thumb">
            {#if profiles[route.id]?.length}<Elevation points={profiles[route.id]} />{/if}
          </td>
          <td class="number">{km(route.length_m)} km</td>
          <td class="number">{route.ascent_m.toFixed(0)} m</td>
          <td class="actions">
            {#if free && naming?.id !== route.id}
              <button disabled={busy || naming !== null} onclick={() => (naming = { id: route.id, name: route.name })}>Keep as route</button>
              <button disabled={busy} onclick={() => (deleting = route)}>Delete</button>
            {/if}
            <button class="primary" disabled={busy} aria-label="Start ride on {route.name}" onclick={() => run(() => api.start(route.id, controlOf(trainer), repeats[route.id]), "Starting ride")}>
              <Glyph name="start" size={16} /> Ride
            </button>
          </td>
        </tr>
      {/each}
    </tbody>
  </table>
{/snippet}

<section id="route-library" aria-label="Route selection">
  <div class="title">
    <h2>Your routes <span class="muted">{sections.yours.length}</span></h2>
    {#if sections.yours.length > 1}
      <div class="row trailing-actions" role="group" aria-label="Route filters">
        <input type="search" placeholder="Find a route" aria-label="Find a route" bind:value={query} />
        <select aria-label="Sort routes" bind:value={order}>
          <option value="recent">Recent first</option>
          <option value="name">Name A–Z</option>
          <option value="length">Shortest first</option>
          <option value="ascent">Least climbing</option>
        </select>
      </div>
    {/if}
  </div>
  <div class="row trainer-mode">
    <Trainer bind:trainer />
    {#if trainer.choice !== "grade"}
      <span class="grow"></span>
      <button onclick={setupMaps ? openMaps : openFreeRide}>{setupMaps ? "Set up maps" : "Free ride"} <Glyph name="arrow" size={16} /></button>
    {:else}
      <span class="muted">Resistance follows the road.</span>
    {/if}
  </div>
  {#if preview.length}
    <Blocks blocks={preview} ticks />
  {/if}
  {#if failed}
    <button onclick={() => run(load)}>Retry loading routes</button>
  {:else if !loaded}
    <p class="muted">Loading routes…</p>
  {:else if sections.yours.length === 0}
    <div class="empty-routes">
      <Glyph name="home" size={32} />
      <div>
        {#if fake}
          <h2>Try a demo ride</h2>
          <p class="muted">Ride a sample circuit with simulated power. No Bluetooth or map download needed. Stop when you’re ready to see your stats.</p>
          <button class="primary" style="margin-top: 12px" disabled={busy} onclick={demo}>Start demo ride</button>
        {:else}
          <h2>Import your first route</h2>
          <p class="muted">Choose Import GPX above and select a track with elevation (up to 20 MB). No map download needed.</p>
        {/if}
      </div>
    </div>
  {:else if !visible.length}
    <p role="status">No matching routes. <button onclick={() => (query = "")}>Clear search</button></p>
  {:else}
    {@render table(visible, false)}
  {/if}
  <details class="free-rides" open={sections.yours.length === 0 && sections.free.length > 0}>
    <summary><h2>Free rides ({sections.free.length})</h2></summary>
    {#if sections.free.length === 0}
      <p class="muted">No free rides yet. The road of each free ride is saved here, so you can ride it again.</p>
    {:else}
      {@render table(sections.free, true)}
    {/if}
  </details>
  {#if routes.length}<Legend />{/if}
  <Confirm
    open={deleting !== null}
    title="Delete this free ride's road?"
    message="{deleting?.name ?? ''} is removed from your routes. The ride stays in History and can still be exported."
    confirmLabel="Delete road"
    danger
    onconfirm={() => deleting && remove(deleting)}
    oncancel={() => (deleting = null)}
  />
</section>

<style>
  .repeat { display: flex; align-items: center; gap: 5px; font-size: 13px; font-weight: 500; cursor: pointer; color: var(--accent) }
  .repeat input { margin: 0 }
</style>
