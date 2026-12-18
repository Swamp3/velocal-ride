<script lang="ts">
  import SearchPicker from "./SearchPicker.svelte";
  import { type GeoJSONSource, Map, NavigationControl, setWorkerUrl } from "maplibre-gl";
  import workerUrl from "maplibre-gl/dist/maplibre-gl-worker.mjs?worker&url";
  import "maplibre-gl/dist/maplibre-gl.css";
  import { onMount } from "svelte";
  import Coverage from "./Coverage.svelte";
  import Confirm from "./Confirm.svelte";
  import { api, when, type Choice, type Download, type Home, type Region } from "./api";
  import { loadSettings } from "./settings.svelte";
  import { type Area, areaOutline, emptyArea, mapsView, viewArea } from "./maps";

  // `changed` tells App to read the region count and the update banner again.
  let {
    busy,
    run,
    changed,
    focusPoint = null,
  }: {
    busy: boolean;
    run: (action: () => Promise<unknown>, label?: string) => void;
    changed: (away: boolean) => void;
    focusPoint?: { lat: number; lng: number } | null;
  } = $props();

  setWorkerUrl(workerUrl);

  let box: HTMLDivElement;
  let gone = false;
  let map = $state.raw<Map>();
  let problem = $state("");
  let regions = $state<Region[]>([]);
  let showCoverage = $state(true);
  let onlyView = $state(true);
  let files = $state<Download[]>([]);
  let label = $state("");
  let replace = $state("");
  let confirmReplace = $state<(() => void) | null>(null);
  const section = $derived({ name: replace || label.trim(), replace: !!replace });
  const request = (action: () => void) => {
    if (replace) confirmReplace = action;
    else action();
  };
  const resetSection = () => {
    replace = "";
    label = "";
    empty = null;
  };

  function showRegion(region: Region) {
    if (gone) return;
    showCoverage = true;
    box.scrollIntoView({ block: "nearest" });
    map?.fitBounds([region.west, region.south, region.east, region.north], {
      padding: 22, maxZoom: 15, animate: false,
    });
  }

  // The button whose action runs shows a spinner, and stays disabled with the others.
  let started = $state("");
  const locked = $derived(busy || !!started);
  const go = (key: string, action: () => Promise<unknown>, label?: string) =>
    run(async () => {
      started = key;
      try {
        return await action();
      } finally {
        started = "";
      }
    }, label ?? (key === "import" ? "Choosing or importing a road file…" :
      key.startsWith("delete ") || key.startsWith("file ") ? "Removing map data…" :
      replace ? `Replacing roads in ${replace}…` : "Preparing road data…"));

  const loadFiles = () => api.downloadedFiles().then((found) => (files = found));

  const loadRegions = () =>
    api.regions().then((found) => {
      regions = found;
      changed(gone);
    });

  // The square around the map's centre that holds the view, plus 5 km: shown, told in the
  // hint, and sent to Rust as the cut.
  let cut = $state<{ area: Area; sideKm: number } | null>(null);
  const cutOf = (m: Map) => {
    const b = m.getBounds();
    return viewArea(m.getCenter(), { south: b.getSouth(), west: b.getWest(), north: b.getNorth(), east: b.getEast() });
  };
  const refreshCut = () => {
    cut = map && onlyView ? cutOf(map) : null;
    (map?.getSource("cut") as GeoJSONSource | undefined)?.setData({
      type: "FeatureCollection",
      features: cut ? [areaOutline(cut.area)] : [],
    });
  };
  $effect(() => {
    onlyView;
    refreshCut();
  });

  function area(): Area | null {
    if (!onlyView) return null;
    // Never fall back to the whole region because the map is not up yet.
    if (!map) throw new Error("The map is not ready yet.");
    return cutOf(map).area;
  }

  // Rust shows the progress of an import, a download and a delete in the status line.
  const importRegion = () =>
    go("import", async () => {
      const region = await api.importRegion(area(), section);
      if (region) resetSection();
      await loadRegions();
      if (region) showRegion(region);
      return region && `Imported ${region.name}: ${region.ways.toLocaleString()} roads`;
    });

  // Geofabrik's list, read when first wanted.
  let choices = $state<Choice[]>([]);
  let chosen = $state("");
  let pickingRegion = $state(false);
  let areaQuery = $state("");
  const loadChoices = () =>
    go("choices", async () => {
      choices = await api.mapChoices();
      if (!choices.length) throw new Error("No regions found. Try again or import a local file.");
      pickingRegion = true;
    }, "Loading the region list from Geofabrik");
  // A failed import keeps the file, so the list is read again either way.
  // The region whose cut had no roads: the kept file is fine, so the whole region is offered.
  let empty = $state<{ url: string; name: string } | null>(null);
  const download = (url: string, whole = false) =>
    go(whole ? "whole" : "download", async () => {
      const cutTo = whole ? null : area();
      empty = null;
      try {
        const region = await api.downloadRegion(url, cutTo, section);
        resetSection();
        await loadRegions();
        showRegion(region);
        return `Installed ${region.name}: ${region.ways.toLocaleString()} roads`;
      } catch (e) {
        if (cutTo && emptyArea(String(e))) {
          empty = { url, name: choices.find((c) => c.url === url)?.name ?? "the region" };
        }
        throw e;
      } finally {
        await loadFiles().catch(() => {});
      }
    });


  // Downloaded regions only: an imported file has no remote time.
  const hasUpdate = (r: Region) => r.newer_unix != null && r.remote_unix != null && r.newer_unix > r.remote_unix;
  const updateRegion = (r: Region) =>
    go(`update ${r.name}`, async () => {
      try {
        const region = await api.downloadRegion(r.source, r.area ? [r.south, r.west, r.north, r.east] : null, { name: r.name, replace: true });
        await loadRegions();
        return `Updated ${region.name}: ${region.ways.toLocaleString()} roads`;
      } finally {
        await loadFiles().catch(() => {});
      }
    });

  // A region takes a download or an import to get back, so Delete asks first.
  let deleting = $state<string | null>(null);
  const deleteRegion = (name: string) => {
    deleting = null;
    return go(`delete ${name}`, async () => {
      const freed = await api.deleteRegion(name);
      if (replace === name) resetSection();
      await loadRegions();
      return freed;
    });
  };

  const deleteFile = (name: string) =>
    go(`file ${name}`, async () => {
      await api.deleteDownload(name);
      await loadFiles();
    });

  // The Free ride map's saved view: read only, and only without a home place. Moving this map
  // keeps nothing, so it never overwrites or hides the home place.
  const KEY = "free-ride-view";

  // Opens on the home place; without one, on the Free ride view, else Europe.
  const build = (home: Home | null) => {
    try {
      const view = focusPoint
        ? { center: [focusPoint.lng, focusPoint.lat] as [number, number], zoom: 12 }
        : mapsView(localStorage.getItem(KEY), home);
      map = new Map({
        container: box,
        // Terms: https://openfreemap.org/tos/. Its attribution must stay visible.
        style: "https://tiles.openfreemap.org/styles/dark",
        ...view,
        attributionControl: { compact: false },
      });
      map.addControl(new NavigationControl({ showCompass: false }), "top-right");
      map.on("load", () => {
        map?.addSource("cut", { type: "geojson", data: { type: "FeatureCollection", features: [] } });
        map?.addLayer({ id: "cut", type: "line", source: "cut", paint: { "line-color": "#f0a030", "line-width": 2, "line-dasharray": [3, 2] } });
        refreshCut();
      });
      map.on("move", refreshCut);
      const m = map;
      let fallback = false;
      m.on("error", () => {
        problem = "Some background tiles could not be loaded. Installed roads are still available.";
        if (!fallback && !m.getStyle()?.layers?.length) {
          fallback = true;
          m.setStyle({ version: 8, sources: {}, layers: [
            { id: "local", type: "background", paint: { "background-color": "#19262c" } },
          ] });
        }
      });
    } catch {
      problem = "The map is not available.";
    }
  };

  onMount(() => {
    // Runs the daily Geofabrik check, so Update buttons show.
    api.regions().then((items) => (regions = items), () => {});
    api.outdatedMaps().then(async () => {
      if (!gone) regions = await api.regions();
    }).catch(() => {});
    loadFiles().catch(() => {});
    loadSettings()
      .then((s) => s.home, () => null)
      .then((home) => gone || build(home));
    return () => {
      gone = true;
      map?.remove();
      map = undefined;
    };
  });
</script>

<section>
  <div class="title"><h1>Maps</h1></div>
  <p class="muted">
    All installed roads are available together in Free ride. Road data © OpenStreetMap contributors via Geofabrik.
  </p>
  <div>
    {#if regions.length}
      {#if regions.length > 6}
        <input type="search" aria-label="Filter installed areas" placeholder="Find installed roads…" bind:value={areaQuery} />
      {/if}
      <div class="installed">
      <table>
        <thead><tr><th>Installed area</th><th class="number">Source file</th><th class="number">Roads</th><th>Data of</th><th></th></tr></thead>
        <tbody>
          {#each regions.filter(r => regions.length <= 6 || r.name.toLowerCase().includes(areaQuery.trim().toLowerCase())) as region (region.name)}
            <tr>
              <td>
                <strong>{region.name}</strong>
                <small class="muted">{region.area ? "Section" : "Whole region"} · {region.source.startsWith("https://") ? "Geofabrik" : "Local file"}</small>
              </td>
              <td class="number">{Math.round(region.file_bytes / 1e6)} MB</td>
              <td class="number">{region.ways.toLocaleString()}</td>
              <td>{when(region.data_unix ?? region.imported_unix)}</td>
              <td>
                <button disabled={!map} onclick={() => showRegion(region)}>Show</button>
                {#if hasUpdate(region)}
                  <button disabled={locked} aria-busy={started === `update ${region.name}`} onclick={() => updateRegion(region)}>Update</button>
                {/if}
                <button disabled={locked} aria-busy={started === `delete ${region.name}`} onclick={() => (deleting = region.name)}>Delete</button>
              </td>
            </tr>
          {:else}
            <tr><td colspan="5">No matching areas. <button onclick={() => (areaQuery = "")}>Clear search</button></td></tr>
          {/each}
        </tbody>
      </table>
      </div>
    {:else}
      <p class="muted">
        No map regions yet. Download one from Geofabrik, or import a <code>.osm.pbf</code> file.
      </p>
    {/if}
    <div class="map-import">
      <div>
        <h2>{replace ? "Replace roads" : "Add roads"}</h2>
        <p class="muted">Centre the map on your riding area and zoom in. For large areas, install neighboring extracts together. Each source file must be at most 2 GiB.</p>
        <div class="section-choice">
          {#if regions.length}
            <span>Save as</span>
            <SearchPicker trigger={replace ? `Replace ${replace}` : "Add section"} title="Save roads as"
              disabled={locked} items={["", ...regions.map(r => r.name)]}
              name={name => name ? `Replace ${name}` : "Add section"} pick={name => (replace = name)} />
          {/if}
          {#if !replace}
            <label for="section-name">Area name</label>
            <input id="section-name" disabled={locked} maxlength="80" placeholder="Use file name" bind:value={label} />
          {/if}
        </div>
        <p class="row">
          {#if choices.length}
            <SearchPicker bind:open={pickingRegion} disabled={locked} title="Choose a Geofabrik region"
              trigger={choices.find(c => c.url === chosen)?.name ?? "Choose a region"}
              items={choices} name={c => c.name} pick={c => (chosen = c.url)} />
            <button class="primary" disabled={locked || !chosen} aria-busy={started === "download"} onclick={() => request(() => download(chosen))}>Download</button>
          {:else}
            <button class="primary" disabled={locked} aria-busy={started === "choices"} onclick={loadChoices}>Download map region…</button>
          {/if}
          <button disabled={locked} aria-busy={started === "import"} onclick={() => request(importRegion)}>Import file…</button>
          <label><input type="checkbox" disabled={locked} bind:checked={onlyView} /> Only the square around the map's centre, plus 5 km</label>
        </p>
        {#if cut}
          <p class="muted">
            The dashed square covers {cut.sideKm} km per side, including a 5 km margin.
            For very large areas, the entire region is imported.
          </p>
        {/if}
        {#if empty}
          <p class="row">
            <span class="muted">The square has no roads in {empty.name}'s file.</span>
            <button disabled={locked} aria-busy={started === "whole"} onclick={() => request(() => empty && download(empty.url, true))}>Import all of {empty.name}</button>
          </p>
        {/if}
      </div>
      <div>
        <Coverage {map} {regions} bind:visible={showCoverage} />
        <div class="start-map square" bind:this={box}></div>
        {#if problem}<p class="error">{problem}</p>{/if}
      </div>
    </div>
    {#if files.length}
      <h2>Downloaded files</h2>
      <p class="muted">
        Kept so a new import, with any area, needs no download. A download within 24 hours of the
        last one uses the kept file; delete it to get Geofabrik's newest.
      </p>
      <table>
        <thead><tr><th>File</th><th class="number">Size</th><th>Fetched</th><th></th></tr></thead>
        <tbody>
          {#each files as file (file.name)}
            <tr>
              <td>{file.name}</td>
              <td class="number">{Math.round(file.bytes / 1e6).toLocaleString()} MB</td>
              <td>{file.fetched_unix == null ? "unknown" : when(file.fetched_unix)}</td>
              <td>
                {#if file.source}
                  <button disabled={locked} onclick={() => request(() => download(file.source!))}>{replace ? "Replace" : "Add section"}</button>
                {/if}
                <button disabled={locked} aria-busy={started === `file ${file.name}`} onclick={() => deleteFile(file.name)}>Delete file</button></td>
            </tr>
          {/each}
        </tbody>
      </table>
      <p class="muted">
        {Math.round(files.reduce((sum, f) => sum + f.bytes, 0) / 1e6).toLocaleString()} MB on disk
      </p>
    {/if}
  </div>
  <Confirm
    open={confirmReplace !== null}
    title="Replace {replace}?"
    message="The new import will replace the roads in this area. Other areas stay installed."
    confirmLabel="Replace"
    onconfirm={() => {
      const action = confirmReplace;
      confirmReplace = null;
      action?.();
    }}
    oncancel={() => (confirmReplace = null)}
  />
  <Confirm
    open={deleting !== null}
    title="Delete this map region?"
    message="{deleting ?? ''} is removed from this computer. Download or import it again to ride there."
    confirmLabel="Delete region"
    danger
    onconfirm={() => deleting && deleteRegion(deleting)}
    oncancel={() => (deleting = null)}
  />
</section>

<style>
  .installed { max-height: 36vh; overflow: auto }
  .installed th { position: sticky; top: 0; background: var(--card); z-index: 1 }
  .map-import {
    display: grid;
    grid-template-columns: minmax(0, 1fr) 46%;
    gap: 24px;
    margin-block: 20px;
    padding-top: 20px;
    border-top: 1px solid var(--line);
  }

  .section-choice {
    display: grid;
    grid-template-columns: auto minmax(0, 1fr);
    gap: 8px;
    align-items: center;
  }

  input { min-width: 0 }
  td small { display: block }
  td button { margin: 2px 0 }
  td { overflow-wrap: anywhere }
</style>
