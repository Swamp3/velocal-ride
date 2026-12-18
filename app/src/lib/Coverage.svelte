<script lang="ts">
  import { Marker, type GeoJSONSource, type Map } from "maplibre-gl";
  import type { Region } from "./api";
  import { installedAreas, coverageBounds, covers } from "./maps";
  import SearchPicker from "./SearchPicker.svelte";

  let { map, regions, live = false, position, visible = $bindable(true) }: {
    map: Map | undefined;
    regions: Region[] | null;
    live?: boolean;
    position?: { lat: number; lng: number };
    visible?: boolean;
  } = $props();

  let center = $state<{ lat: number; lng: number }>();
  const point = $derived(position ?? center);
  const here = $derived((regions ?? []).filter(r => point && covers(r, point)));
  const names = $derived(here.map(r => r.name).join(", "));
  const source = "installed-road-areas";

  $effect(() => {
    const m = map;
    if (!m || live) return;
    const update = () => { center = m.getCenter().wrap(); };
    update();
    m.on("moveend", update);
    return () => { m.off("moveend", update); };
  });

  // Adding a preview or cut source makes isStyleLoaded() temporarily false.
  // A style.load or load event already guarantees the style accepts new layers.
  $effect(() => {
    const m = map;
    if (!m) return;
    const data = installedAreas(visible ? regions ?? [] : []);
    const draw = () => {
      const current = m.getSource<GeoJSONSource>(source);
      if (current) {
        current.setData(data);
        return;
      }
      if (!data.features.length) return;
      m.addSource(source, { type: "geojson", data });
      const below = ["route-glow", "preview", "cut"].find(id => m.getLayer(id));
      m.addLayer({
        id: source, type: "fill", source,
        paint: { "fill-color": ["get", "color"], "fill-opacity": live ? 0.06 : 0.18 },
      }, below);
      m.addLayer({
        id: source + "-edge", type: "line", source,
        paint: { "line-color": ["get", "color"], "line-width": 3 },
      }, below);
    };
    if (m.getSource(source) || m.isStyleLoaded() || live) draw();
    else m.once("idle", draw);
    m.on("style.load", draw);
    m.once("load", draw);
    return () => {
      m.off("idle", draw);
      m.off("load", draw);
      m.off("style.load", draw);
    };
  });

  // Local names should still work if the basemap has no fonts or is offline.
  // Keep the labels away from pins and suppress collisions on overview maps.
  $effect(() => {
    const m = map;
    if (!m || live || !visible || !regions?.length) return;
    const labels = regions.map(r => {
      const element = document.createElement("span");
      element.className = "area-label";
      element.textContent = r.name;
      element.style.color = r.area ? "#8bc6ff" : "#5de7c2";
      const marker = new Marker({ element, anchor: "bottom", offset: [0, -22] })
        .setLngLat([(r.west + r.east) / 2, (r.south + r.north) / 2]).addTo(m);
      return { element, marker };
    });
    const layout = () => {
      const used: { x: number; y: number; half: number }[] = [];
      for (const { element, marker } of labels) {
        const { x, y } = m.project(marker.getLngLat());
        const half = element.offsetWidth / 2;
        const overlaps = used.some(b => Math.abs(b.x - x) < b.half + half + 6 && Math.abs(b.y - y) < 30);
        element.style.visibility = overlaps ? "hidden" : "visible";
        if (!overlaps) used.push({ x, y, half });
      }
    };
    layout();
    m.on("moveend", layout);
    return () => {
      m.off("moveend", layout);
      for (const { marker } of labels) marker.remove();
    };
  });

  function focus(items: Region[]) {
    const bounds = coverageBounds(items);
    if (!map || !bounds) return;
    visible = true;
    map.fitBounds(bounds, { padding: 32, maxZoom: 15, animate: false });
  }
</script>

{#if regions?.length}
  {#if live}
    <button class="live" aria-pressed={visible} onclick={() => (visible = !visible)}
      title={names || "Outside installed road areas"} aria-label="Show installed road boundaries">
      <span>Roads · {names || "Outside areas"}</span>
    </button>
  {:else}
    <div class="coverage">
      <div class="row">
        <label><input type="checkbox" bind:checked={visible} /> Installed roads</label>
        <span class="grow"></span>
        <button disabled={!map} onclick={() => focus(regions ?? [])}>Show all ({regions.length})</button>
        {#if regions.length > 1}
          <SearchPicker title="Find installed roads" trigger="Find area" disabled={!map}
            items={regions} name={r => r.name} detail={r => r.area ? "Section" : "Whole region"}
            pick={r => focus([r])} />
        {/if}
      </div>
      {#if point && visible}
        <div class="location" class:inside={!!here.length} title={names}>
          <span class="dot" aria-hidden="true"></span>
          <small>Map centre</small>
          <strong>{names || "Outside installed areas"}</strong>
        </div>
      {/if}
      {#if visible}
        <div class="row key">
          <span>Whole region</span><span class="cut">Section</span>
          <small>Approximate extents · Roads may have gaps</small>
        </div>
      {/if}
    </div>
  {/if}
{/if}

<style>
  :global(.start-map .area-label) {
    pointer-events: none; max-width: 22ch; text-overflow: ellipsis; white-space: nowrap;
    overflow: hidden; padding: 3px 8px; border-radius: 6px; background: #10191de8;
    font: 600 13px/1.5 system-ui, sans-serif;
  }
  .coverage { position: relative; margin: 0 0 8px; font-size: 13px }
  .coverage button { font-size: 13px; padding: 6px 10px }
  label, .location, .key span { display: flex; align-items: center; gap: 6px }
  .location {
    position: absolute; z-index: 3; left: 10px; top: calc(100% + 18px);
    max-width: calc(100% - 86px); pointer-events: none;
    padding: 8px 10px; color: var(--yellow);
    background: #10191df2; border: 1px solid #ffffff25; border-radius: 8px;
    box-shadow: 0 2px 6px #0004;
  }
  .location small, .location .dot { flex: none }
  .location strong { min-width: 0; overflow: hidden; white-space: nowrap; text-overflow: ellipsis }
  .location.inside { color: #5de7c2 }
  .dot { width: 7px; height: 7px; border-radius: 50%; background: currentColor; margin: 0 }
  .key { margin-top: 6px; gap: 4px 12px }
  .key span::before { content: ""; width: 12px; height: 8px; border: 2px solid #5de7c2; border-radius: 2px }
  .key .cut::before { border-color: #8bc6ff }
  small { font-size: 12px; color: var(--muted) }
  .live span { max-width: 15ch; white-space: nowrap; overflow: hidden; text-overflow: ellipsis }
</style>
