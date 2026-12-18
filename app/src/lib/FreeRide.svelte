<script lang="ts">
  import SearchPicker from "./SearchPicker.svelte";
  import { Map, Marker, NavigationControl, setWorkerUrl, type GeoJSONSource } from "maplibre-gl";
  import workerUrl from "maplibre-gl/dist/maplibre-gl-worker.mjs?worker&url";
  import "maplibre-gl/dist/maplibre-gl.css";
  import { onMount, tick } from "svelte";
  import { api, controlOf, km, type BuiltRoute, type FreeStart, type Region, type Place, type Home, type Trainer as TrainerChoice } from "./api";
  import Coverage from "./Coverage.svelte";
  import Elevation from "./Elevation.svelte";
  import { coverageBounds, covers, firstView } from "./maps";
  import { previewBounds, previewLabel, targetMetres, type Trip } from "./planning";
  import { loadSettings } from "./settings.svelte";
  import Trainer from "./Trainer.svelte";
  import { compass } from "./junctions";

  type Pin = Pick<Home, "lat" | "lng">;
  let { busy, run, trainer = $bindable(), openMaps }: {
    busy: boolean;
    run: (action: () => Promise<unknown>, label?: string) => void;
    trainer: TrainerChoice;
    openMaps: (point?: Pin) => void;
  } = $props();

  setWorkerUrl(workerUrl);
  const KEY = "free-ride-view";
  const modes: Trip[] = ["Free ride", "Point to point", "Round trip"];
  let trip = $state<Trip>("Free ride");
  let choosingEnd = $state(false);
  let target = $state<number | undefined>(25);
  let box = $state<HTMLDivElement>();
  let directions = $state<HTMLDivElement>();
  let map = $state.raw<Map>();
  let marker: Marker | undefined;
  let finish: Marker | undefined;
  let start = $state<FreeStart | null>(null);
  let startName = $state("");
  let end = $state<Pin | null>(null);
  let endName = $state("");
  let preview = $state.raw<BuiltRoute | null>(null);
  let repeat = $state(false);
  let places = $state<Place[]>([]);
  let regions = $state<Region[] | null>(null);
  let placeName = $state("");
  let saving = $state(false);
  let problem = $state("");
  let error = $state("");
  let missing = $state<Pin>();
  let pending = $state("");
  let gone = false;
  let version = 0;
  const locked = $derived(busy || !!pending);
  const metres = $derived(trip === "Round trip" ? targetMetres(target) : null);

  function draw() {
    if (!map) return;
    const source = map.getSource("preview") as GeoJSONSource | undefined;
    const data = preview ? {
      type: "Feature" as const, properties: {},
      geometry: { type: "LineString" as const, coordinates: preview.geometry.line },
    } : { type: "FeatureCollection" as const, features: [] };
    if (source) source.setData(data);
    else if (map.isStyleLoaded() || map.getStyle()?.layers?.length) {
      map.addSource("preview", { type: "geojson", data });
      map.addLayer({ id: "preview", source: "preview", type: "line",
        layout: { "line-cap": "round", "line-join": "round" },
        paint: { "line-width": 5, "line-color": "#c1f56b" } });
    }
  }

  function invalidate(clearEnd = true) {
    version++;
    error = pending = "";
    missing = undefined;
    preview = null;
    repeat = false;
    if (clearEnd) {
      end = null;
      endName = "";
      finish?.remove();
    }
    draw();
  }

  function selectMode(mode: Trip) {
    trip = mode;
    invalidate();
    choosingEnd = mode === "Point to point" && !!start;
  }

  async function reveal() {
    await tick();
    if (!gone) directions?.scrollIntoView({ block: "nearest" });
  }

  async function suggest() {
    if (!start || (trip === "Point to point" ? !end : !metres)) return;
    invalidate(false);
    const request = version;
    pending = "Planning your route…";
    try {
      const result = await api.buildRoute([start.lat, start.lng], end ? [end.lat, end.lng] : null, metres);
      if (request !== version) return;
      preview = result;
      draw();
      const line = result.geometry.line;
      finish?.setLngLat(line[line.length - 1]);
      map?.fitBounds(previewBounds(line), { padding: 44, maxZoom: 16, animate: false });
      await reveal();
    } catch (e) {
      if (request === version) {
        error = String(e);
        missing = end ?? start;
      }
    } finally {
      if (request === version) pending = "";
    }
  }

  async function pin(point: Pin, name = "") {
    if (choosingEnd && start) {
      invalidate();
      end = point;
      endName = name || "Map pin";
      if (map) finish = new Marker({ color: "#ff9a3c" }).setLngLat([point.lng, point.lat]).addTo(map);
      await suggest();
      return;
    }
    invalidate(false);
    saving = false;
    start = null;
    marker?.remove();
    const request = version;
    pending = "Finding a road…";
    try {
      if (!regions?.some(r => covers(r, point))) {
        throw new Error("No local roads installed here. Choose another place or add a region.");
      }
      const found = await api.freeStart(point.lat, point.lng);
      if (request !== version) return;
      start = found;
      startName = name || found.ways.find((way) => way.name)?.name || "Selected road";
      if (map) marker = new Marker({ color: "#c1f56b" }).setLngLat([found.lng, found.lat]).addTo(map);
      choosingEnd = trip === "Point to point";
      if (end) await suggest();
      else if (trip === "Free ride" && !name) await reveal();
    } catch (e) {
      if (request === version) {
        missing = point;
        error = String(e);
      }
    } finally {
      if (request === version) pending = "";
    }
  }

  function choosePlace(place: Place) {
    map?.jumpTo({ center: [place.lng, place.lat], zoom: 14 });
    void pin(place, place.name);
  }

  function savePoint(event: SubmitEvent) {
    event.preventDefault();
    if (!start) return;
    const { lat, lng } = start;
    run(async () => {
      await api.savePlace(null, { name: placeName, lat, lng }, false);
      places = await api.places();
      saving = false;
      startName = placeName.trim();
      return "Start saved. Set a default in Profile → Places.";
    }, "Saving place");
  }

  function build(home: Home | null) {
    if (!box) return;
    try {
      map = new Map({
        container: box,
        style: "https://tiles.openfreemap.org/styles/dark",
        ...firstView(localStorage.getItem(KEY), home),
        attributionControl: { compact: false },
      });
      const m = map;
      const bounds = coverageBounds(regions ?? []);
      if (bounds && !home && !localStorage.getItem(KEY)) {
        m.fitBounds(bounds, { padding: 32, maxZoom: 15, animate: false });
      }
      m.addControl(new NavigationControl({ showCompass: false }), "top-right");
      m.on("moveend", () => localStorage.setItem(KEY,
        JSON.stringify({ center: m.getCenter().toArray(), zoom: m.getZoom() })));
      m.on("load", draw);
      let fallback = false;
      m.on("error", () => {
        problem = "Some background tiles could not be loaded. Installed roads are still available.";
        // A missing style would also hide the locally computed route and coverage.
        if (!fallback && !m.getStyle()?.layers?.length) {
          fallback = true;
          m.setStyle({ version: 8, sources: {}, layers: [
            { id: "local", type: "background", paint: { "background-color": "#19262c" } },
          ] });
        }
      });
      m.on("click", ({ lngLat }) => {
        if (!locked) void pin({ lat: lngLat.lat, lng: lngLat.lng });
      });
    } catch {
      problem = "Map display unavailable. You can still select saved places.";
    }
  }

  onMount(() => {
    run(async () => {
      regions = await api.regions().catch((e) => {
        problem = String(e);
        return [];
      });
      if (gone || !regions.length) return;
      const home = await loadSettings().then((s) => s.home, () => null);
      await tick();
      if (gone) return;
      build(home);
      places = await api.places();
      const preferred = places.find((p) => p.preferred);
      if (!gone && !version && preferred) choosePlace(preferred);
    });
    return () => {
      gone = true;
      version++;
      map?.remove();
    };
  });
</script>

<section>
  <div class="title">
    <h1>Free ride</h1>
    <div class="row"><Trainer bind:trainer /></div>
  </div>
  {#if regions === null}
    <p class="muted">Checking map regions…</p>
  {:else if !regions.length}
    <div class="setup">
      <h2>Add your first map region</h2>
      <p class="muted">Download a region or import an .osm.pbf file in Maps. Then pick a road or plan a trip.</p>
      {#if problem}<p class="error">{problem}</p>{/if}
      <button class="primary" onclick={() => openMaps()}>Open Maps</button>
    </div>
  {:else}
    <div class="row modes" role="group" aria-label="Ride type">
      {#each modes as mode}
        <button aria-pressed={trip === mode} onclick={() => selectMode(mode)} disabled={locked}>{mode}</button>
      {/each}
      <span class="grow"></span>
      <button onclick={() => openMaps(missing)}>Maps</button>
    </div>
    <div class="row picks">
      <button disabled={locked} aria-pressed={!choosingEnd} onclick={() => (choosingEnd = false)}>
        Start · {start ? startName : "Pick a road"}
      </button>
      {#if trip === "Point to point"}
        <button disabled={locked || !start} aria-pressed={choosingEnd} onclick={() => (choosingEnd = true)}>
          End · {end ? endName : "Pick a road"}
        </button>
        {#if end}<button disabled={locked} onclick={() => selectMode("Free ride")}>Clear end</button>{/if}
      {/if}
      {#if places.length}
        <SearchPicker trigger="Saved places" title="Choose a saved place" disabled={locked} items={places}
          name={p => p.name} detail={p => p.preferred ? "Default" : ""} pick={choosePlace} />
      {/if}
      {#if start}
        <button disabled={locked} onclick={() => { saving = !saving; placeName = startName; }}>Save start</button>
      {/if}
    </div>
    {#if saving}
      <form class="row" onsubmit={savePoint}>
        <input bind:value={placeName} aria-label="Place name" required maxlength="80" />
        <button type="submit" class="primary" disabled={locked || !placeName.trim()}>Save place</button>
        <button type="button" onclick={() => (saving = false)}>Cancel</button>
      </form>
    {/if}
    {#if trip === "Round trip"}
      <form class="row" onsubmit={(e) => { e.preventDefault(); void suggest(); }}>
        <label>Target <input type="number" min="0.5" max="100" step="any" required disabled={locked}
          bind:value={target} oninput={() => invalidate()} /> km</label>
        <button type="submit" disabled={!start || locked || !metres}>Suggest loop</button>
        <small class="muted">0.5–100 km · Actual distance depends on local roads.</small>
      </form>
    {/if}
    <p class="muted" role="status">{pending || (preview ? "Review the route below before starting." : !start ? "Choose a start on the map or from saved places." :
      choosingEnd ? "Choose a destination on the map or from saved places." :
      trip === "Free ride" ? "Choose a direction below. You control each turn." :
      trip === "Round trip" ? "Suggest a loop or move your start." : "Choose another start or select End.")}</p>
    {#if error}
      <div class="row error" role="alert">{error}
        {#if end}<button onclick={suggest} disabled={locked}>Retry</button>{/if}
        <button onclick={() => openMaps(missing)}>Manage maps</button>
      </div>
    {/if}
    <Coverage {map} {regions} />
    <div class="start-map" bind:this={box}></div>
    <div bind:this={directions} class="directions" aria-live="polite">
      {#if preview}
        {@const route = preview}
        <div class="row">
          <div class="grow">
            <h2>{km(route.length_m)} km · {Math.round(route.ascent_m)} m ascent</h2>
            <span class="muted">{previewLabel(route, metres)} · {Math.round(route.repeated_pct)}% repeated roads</span>
          </div>
          {#if route.geometry.circuit}<label><input type="checkbox" bind:checked={repeat} /> Repeat until Stop</label>{/if}
          <button class="primary" disabled={locked} onclick={() => run(() => api.startBuilt(route.token, controlOf(trainer), repeat), "Starting route")}>Ride route</button>
        </div>
        <Elevation points={route.geometry.elevation} />
      {:else if start && trip === "Free ride"}
        {@const origin = start}
        <div class="row" role="group" aria-label="Choose a direction">
          {#each origin.ways as way, i (i)}
            <button class="primary" disabled={locked} onclick={() =>
              run(() => api.startFree(origin.lat, origin.lng, i, controlOf(trainer)), "Starting the free ride and loading elevation")}>
              Ride {compass(way.angle_deg)}{way.name ? ` on ${way.name}` : ""}
            </button>
          {/each}
        </div>
      {/if}
    </div>
    {#if problem}<p class="error">{problem}</p>{/if}
    <small class="muted">Roads © OpenStreetMap contributors · Elevation from Mapterhorn and its sources (mapterhorn.com/attribution). Ride coordinates are saved in History and FIT exports.</small>
  {/if}
</section>

<style>
  .setup { max-width: 52ch; margin: 3rem auto; text-align: center }
  .modes, .picks, form, .error { margin-bottom: 12px }
  .modes button[aria-pressed="true"] { color: var(--ink); background: var(--accent) }
  .picks button[aria-pressed="true"] { border-color: transparent; background: var(--selected); color: var(--accent); font-weight: 700 }
  .picks button { max-width: 200px; white-space: nowrap; overflow: hidden; text-overflow: ellipsis }
  input[type="number"] { width: 100px }
  .start-map { height: clamp(255px, 42vh, 500px) }
  .directions { scroll-margin-block: 16px }
  .directions button { white-space: normal; overflow-wrap: anywhere; height: auto; min-height: 40px }
  .directions :global(.elevation) { height: 74px; margin-block: 10px }
</style>
