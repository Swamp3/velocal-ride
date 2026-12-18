<script lang="ts">
  import { type FilterSpecification, type GeoJSONSource, Map, Marker, NavigationControl, ScaleControl, setWorkerUrl } from "maplibre-gl";
  import workerUrl from "maplibre-gl/dist/maplibre-gl-worker.mjs?worker&url";
  import "maplibre-gl/dist/maplibre-gl.css";
  import { onMount, untrack } from "svelte";
  import type { MapAction } from "./controls";
  import Coverage from "./Coverage.svelte";
  import { api, type Region } from "./api";
  import Icon from "./Icon.svelte";
  import type { Marks } from "./selection";
  import { satelliteSource } from "./satellite";
  import { bearing, course, pointAt, roadName, type LngLat } from "./turns";
  import { buttonZoom, MAX_ZOOM, MIN_ZOOM } from "./zoom";

  // `bottom` is the height of the bottom panel. `road` is the name of the road after
  // the turn at `turnAt`, "" while unknown. `esriKey` enables the satellite view;
  // `freeRide` adds the elevation credit of a road built while riding. `marks` are the free ride's open
  // junctions, the cursor row's ringed. `left` and `right` are the widths panels cover at the
  // sides: the rider is kept in the middle of what is left.
  let {
    line,
    lng,
    lat,
    distance,
    length,
    bottom,
    turnAt,
    road = $bindable(""),
    esriKey = null,
    freeRide = false,
    marks = { type: "FeatureCollection", features: [] },
    left = 0,
    right = 0,
  }: {
    line: LngLat[];
    lng: number;
    lat: number;
    distance: number;
    length: number;
    bottom: number;
    turnAt: number | null;
    road?: string;
    esriKey?: string | null;
    freeRide?: boolean;
    marks?: Marks;
    left?: number;
    right?: number;
  } = $props();

  setWorkerUrl(workerUrl);

  const ZOOM = 17;
  const PITCH = 45;

  // The OpenFreeMap dark style, recoloured. Layers it no longer has are skipped.
  const PAINT: [string, Parameters<Map["setPaintProperty"]>[1], string | undefined][] = [
    ["background", "background-color", "#25323d"],
    ["water", "fill-color", "#18293d"],
    ["landuse_park", "fill-color", "#254a44"],
    // The pattern would hide the colour.
    ["landcover_wood", "fill-pattern", undefined],
    ["landcover_wood", "fill-color", "#254a44"],
    ["building", "fill-color", "#2e3d4a"],
    ["highway_minor", "line-color", "#455464"],
    ["highway_major_inner", "line-color", "#5d6f7d"],
    ["highway_motorway_inner", "line-color", "#5d6f7d"],
    ["highway_name_other", "text-color", "#eef4f7"],
    ["highway_name_other", "text-halo-color", "#17232e"],
    ["highway_name_motorway", "text-color", "#eef4f7"],
    ["highway_name_motorway", "text-halo-color", "#17232e"],
  ];

  // Dashed rail, tunnel and path lines, which clutter the map this close.
  const HIDDEN = [
    "highway_path",
    "railway_transit",
    "railway_transit_dashline",
    "railway_minor",
    "railway_minor_dashline",
    "railway",
    "railway_dashline",
  ];

  let box: HTMLDivElement;
  // Course and imagery: a control of the map's own, so it stacks with zoom and scale.
  let tools: HTMLDivElement;
  let map = $state.raw<Map>();
  let marker: Marker | undefined;
  let problem = $state("");
  let courseUp = $state(true);
  // Captured once: the map is built once per ride.
  const satellite = untrack(() => satelliteSource(esriKey));
  let imagery = $state(satellite !== null && localStorage.getItem("satellite") === "1");
  let height = $state(0);
  let width = $state(0);
  // The rider's zoom, kept for this ride.
  let zoom = $state(ZOOM);
  // While the rider zooms, the camera is theirs.
  let gesturing = false;
  let placed = false;
  // The style and the marks' layers are there; before, `marks` goes in with the source.
  let regions = $state.raw<Region[]>([]);
  let ready = $state(false);

  // Derived, so the camera moves only when these do: once a second.
  const x = $derived(lng);
  const y = $derived(lat);
  const done = $derived(distance);
  const total = $derived(length);
  const turn = $derived(turnAt);

  function findRoad() {
    if (turn === null || !map?.getSource("openmaptiles")) return;
    const roads = map
      .querySourceFeatures("openmaptiles", { sourceLayer: "transportation_name" })
      .flatMap(({ geometry, properties }) => {
        const lines: LngLat[][] =
          geometry.type === "LineString"
            ? [geometry.coordinates as LngLat[]]
            : geometry.type === "MultiLineString"
              ? (geometry.coordinates as LngLat[][])
              : [];
        return lines.map((coords) => ({
          name: properties.name,
          ref: properties.ref,
          coords,
        }));
      });
    const at = (d: number) => pointAt(line, total, d);
    const name = (point: number, from: number, to: number) =>
      roadName(roads, at(point), bearing(at(from), at(to)));
    const after = name(turn + 25, turn + 5, turn + 30);
    // Staying on the same road is not turning "onto" it.
    road = after === name(turn - 25, turn - 30, turn - 5) ? "" : after;
  }

  // A map or tile failure leaves the rest of the ride screen alone.
  onMount(() => {
    api.regions().then(items => (regions = items), () => {});
    try {
      map = new Map({
        container: box,
        // Terms: https://openfreemap.org/tos/. Its attribution must stay visible.
        style: "https://tiles.openfreemap.org/styles/dark",
        center: [x, y],
        zoom,
        minZoom: MIN_ZOOM,
        maxZoom: MAX_ZOOM,
        attributionControl: {
          compact: false,
          customAttribution: freeRide
            ? 'Elevation: <a href="https://mapterhorn.com/attribution">Mapterhorn and its sources</a>'
            : undefined,
        },
        // The camera follows the rider: only zooming is theirs, around the centre.
        dragPan: false,
        dragRotate: false,
        keyboard: false,
        boxZoom: false,
        touchPitch: false,
        doubleClickZoom: false,
        scrollZoom: { around: "center" },
        touchZoomRotate: { around: "center" },
      });
      map.touchZoomRotate.disableRotation();
      map.addControl({ onAdd: () => tools, onRemove: () => tools.remove() }, "top-right");
      map.addControl(new NavigationControl({ showCompass: false }), "top-right");
      map.addControl(new ScaleControl({ unit: "metric" }), "top-right");
      // Its own handler would zoom around the pointer.
      map.on("dblclick", ({ originalEvent }) =>
        map!.zoomTo(map!.getZoom() + (originalEvent.shiftKey ? -1 : 1), {}, { originalEvent }),
      );
      // Events from our own camera moves carry no original event.
      map.on("zoomstart", (e) => {
        if (e.originalEvent) gesturing = true;
      });
      map.on("zoomend", (e) => {
        if (!e.originalEvent) return;
        gesturing = false;
        zoom = map!.getZoom();
      });

      const arrow = document.createElement("div");
      arrow.className = "rider";
      arrow.innerHTML = `<svg viewBox="0 0 40 40" width="44" height="44" aria-hidden="true"><path d="M20 3 35 35 20 27 5 35Z"/></svg>`;
      marker = new Marker({ element: arrow, rotationAlignment: "map", pitchAlignment: "map" })
        .setLngLat([x, y])
        .addTo(map);
      // At the centre of every frame, so it cannot jitter against the camera.
      map.on("move", () => marker!.setLngLat(map!.getCenter()));

      map.on("error", () => (problem = "Parts of the map could not be loaded."));
      map.on("idle", () => {
        if (map!.areTilesLoaded()) problem = "";
        if (!road) findRoad();
      });
      map.on("load", () => {
        for (const [layer, property, value] of PAINT) {
          if (map!.getLayer(layer)) map!.setPaintProperty(layer, property, value);
        }
        for (const layer of HIDDEN) {
          if (map!.getLayer(layer)) map!.setLayoutProperty(layer, "visibility", "none");
        }
        if (satellite) {
          // Under the roads and labels, so names and the turn card keep working.
          const roads = map!.getStyle().layers.find((layer) => layer.type === "line")?.id;
          map!.addSource("satellite", satellite);
          map!.addLayer({ id: "satellite", type: "raster", source: "satellite" }, roads);
          showImagery(imagery);
        }
        map!.addSource("route", {
          type: "geojson",
          data: { type: "Feature", properties: {}, geometry: { type: "LineString", coordinates: line } },
        });
        // Under the street names. The style has other labels below its roads.
        const names = map!.getLayer("highway_name_other") ? "highway_name_other" : undefined;
        for (const [id, paint] of [
          ["route-glow", { "line-width": 16, "line-blur": 8, "line-opacity": 0.5 }],
          ["route", { "line-width": 6 }],
        ] as const) {
          map!.addLayer(
            {
              id,
              type: "line",
              source: "route",
              layout: { "line-cap": "round", "line-join": "round" },
              paint: { "line-color": "#4ccdf4", ...paint },
            },
            names,
          );
        }
        // Decoration only: the card's rows are the controls. No pulsing.
        map!.addSource("junctions", { type: "geojson", data: marks });
        const kind = (k: string): FilterSpecification => ["==", ["get", "kind"], k];
        const accent = "#4ccdf4";
        const dark = "#17232e";
        map!.addLayer(
          {
            id: "junctions",
            type: "circle",
            source: "junctions",
            filter: kind("dot"),
            paint: { "circle-radius": 4, "circle-color": accent, "circle-stroke-width": 1.5, "circle-stroke-color": dark },
          },
          names,
        );
        map!.addLayer(
          {
            id: "junction-ring",
            type: "circle",
            source: "junctions",
            filter: kind("ring"),
            paint: {
              "circle-radius": 11,
              "circle-color": dark,
              "circle-opacity": 0.6,
              "circle-stroke-width": 3,
              "circle-stroke-color": accent,
            },
          },
          names,
        );
        map!.addLayer(
          {
            id: "junction-way",
            type: "line",
            source: "junctions",
            filter: kind("way"),
            layout: { "line-cap": "round" },
            paint: { "line-color": accent, "line-width": 5 },
          },
          names,
        );
        ready = true;
      });
    } catch {
      problem = "The map is not available.";
    }
    return () => map?.remove();
  });

  // The imagery layer, and the style's fills hidden above it. Its credit shows with it.
  function showImagery(on: boolean) {
    if (!map?.getLayer("satellite")) return;
    const visibility = on ? "visible" : "none";
    map.setLayoutProperty("satellite", "visibility", visibility);
    for (const layer of map.getStyle().layers) {
      if (layer.type === "fill" || layer.type === "fill-extrusion") {
        map.setLayoutProperty(layer.id, "visibility", on ? "none" : "visible");
      }
    }
  }

  function toggleImagery() {
    imagery = !imagery;
    localStorage.setItem("satellite", imagery ? "1" : "0");
    showImagery(imagery);
  }

  // A free ride's road grows while riding.
  $effect(() => {
    const data = { type: "Feature" as const, properties: {}, geometry: { type: "LineString" as const, coordinates: line } };
    (map?.getSource("route") as GeoJSONSource | undefined)?.setData(data);
  });

  // Reads `ready` too, so marks that changed while the style loaded are drawn once it has.
  $effect(() => {
    if (ready) (map?.getSource("junctions") as GeoJSONSource | undefined)?.setData(marks);
  });

  $effect(() => {
    const heading = course(line, total, done);
    marker?.setRotation(heading);
    const camera = { center: [x, y] as LngLat, bearing: courseUp ? heading : 0, pitch: courseUp ? PITCH : 0 };
    // The rider sits 60 px above the bottom panel and the attribution below it.
    const cover = bottom + 40;
    // The sides only while a strip at least 160 px wide stays between the panels.
    const sides = width - left - right >= 160 ? { left, right } : { left: 0, right: 0 };
    const padding = { bottom: cover, top: Math.max(0, height - cover - 120), ...sides };
    if (gesturing) return;
    map?.easeTo({ ...camera, zoom, padding, duration: placed ? 1000 : 0, easing: (t) => t });
    // The first move jumps, once the sizes are known.
    placed = height > 0 && bottom > 0;
  });

  export function control(action: MapAction) {
    if (action === "orientation") courseUp = !courseUp;
    else if (action === "reset") zoom = ZOOM;
    else zoom = buttonZoom(zoom, action === "zoomIn" ? 1 : -1, 0);
  }

  $effect(() => {
    road = "";
    findRoad();
  });
</script>

<!-- Hidden: the map moves the group into its corner. The wrapper stays, so Svelte's own nodes
     stay where Svelte put them, and a map that failed shows none of it. -->
<div class="tools-home">
  <div class="maplibregl-ctrl maplibregl-ctrl-group map-tools" role="group" aria-label="Map view" bind:this={tools}>
    <button aria-pressed={courseUp} onclick={() => (courseUp = !courseUp)}><Icon name="north" /> Course up</button>
    <Coverage map={ready ? map : undefined} {regions} live position={{ lat, lng }} />
    {#if satellite}
      <button aria-pressed={imagery} onclick={toggleImagery}>Satellite</button>
    {/if}
  </div>
</div>
<div class="map" bind:this={box} bind:clientHeight={height} bind:clientWidth={width}></div>
{#if problem}<p class="panel map-problem">{problem}</p>{/if}
