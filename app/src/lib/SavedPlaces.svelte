<script lang="ts">
  import { onMount } from "svelte";
  import { api, type Home, type Place } from "./api";
  import Confirm from "./Confirm.svelte";

  let { home, found }: { home: Home | null; found: Home | null } = $props();
  let places = $state<Place[]>([]);
  let editing = $state<Place | null>(null);
  let deleting = $state<Place | null>(null);
  let busy = $state(false);
  let error = $state("");

  async function update(change?: () => Promise<void>) {
    busy = true;
    error = "";
    try {
      await change?.();
      places = await api.places();
      editing = null;
    } catch (e) {
      error = String(e);
    } finally {
      busy = false;
    }
  }

  onMount(() => { void update(); });
  function add(point: Home) {
    editing = { ...point, name: point.name.slice(0, 80), preferred: false, id: 0 };
  }

  function save(event: SubmitEvent) {
    event.preventDefault();
    if (!editing) return;
    const { id, name, lat, lng, preferred } = editing;
    void update(() => api.savePlace(id || null, { name, lat, lng }, preferred));
  }
</script>

<div class="places">
  <div class="title">
    <h2>Saved starts</h2>
    <div class="row">
      {#if home}<button disabled={busy} onclick={() => home && add(home)}>Add home</button>{/if}
      {#if found}<button disabled={busy} onclick={() => found && add(found)}>Add search result</button>{/if}
    </div>
  </div>
  <p class="muted">Use Find above or save a pin in Free ride. A default start selects a nearby road when you open the map. Rides and FIT exports include your actual route coordinates.</p>
  {#if error}<p class="error" role="alert">{error}</p>{/if}
  {#each places as point (point.id)}
    <div class="row place">
      <strong>{point.name}</strong>
      {#if point.preferred}<span class="preferred">Default</span>{/if}
      <small class="muted">{point.lat.toFixed(5)}, {point.lng.toFixed(5)}</small>
      <span class="grow"></span>
      <button disabled={busy} onclick={() => update(() => api.savePlace(point.id, point, !point.preferred))}>
        {point.preferred ? "Clear default" : "Set default"}
      </button>
      <button disabled={busy} onclick={() => (editing = { ...point })}>Edit</button>
      <button disabled={busy} onclick={() => (deleting = point)}>Delete</button>
    </div>
  {/each}
  {#if editing}
    <form onsubmit={save}>
      <div class="row">
        <label>Name <input required maxlength="80" bind:value={editing.name} /></label>
        <label>Latitude <input type="number" step="any" min="-85" max="85" required bind:value={editing.lat} /></label>
        <label>Longitude <input type="number" step="any" min="-180" max="180" required bind:value={editing.lng} /></label>
      </div>
      <div class="row">
        <label><input type="checkbox" bind:checked={editing.preferred} /> Default start</label>
        <span class="grow"></span>
        <button type="button" disabled={busy} onclick={() => (editing = null)}>Cancel</button>
        <button class="primary" disabled={busy || !editing.name.trim()}>Save place</button>
      </div>
    </form>
  {/if}
  <Confirm open={!!deleting} title="Delete saved start?" message={deleting?.name} danger confirmLabel="Delete"
    oncancel={() => (deleting = null)}
    onconfirm={() => {
      const id = deleting?.id;
      deleting = null;
      if (id) void update(() => api.deletePlace(id));
    }} />
</div>

<style>
  .places { margin-top: 24px; border-top: 1px solid var(--line); padding-top: 22px }
  .place { padding: 10px 0; border-top: 1px solid var(--line) }
  .place strong { overflow-wrap: anywhere }
  .preferred { color: var(--accent) }
  form { background: var(--raised); padding: 16px; border-radius: 10px }
  form .row + .row { margin-top: 12px }
  input:not([type="checkbox"]) { display: block; width: 168px; margin-top: 4px }
</style>
