import type { Home, Outdated, Region } from "./api";

/** The map update banner's text, or "" when it is hidden: during a ride, or nothing is old. */
export const mapsNotice = (onRide: boolean, outdated: Outdated[]) =>
  onRide || outdated.length === 0
    ? ""
    : `Map updates: ${outdated
        .map((o) => `${o.name} (${o.age_days} days old${o.newer ? ", newer file on Geofabrik" : ""})`)
        .join(", ")}`;

const isNumber = (x: unknown): x is number => typeof x === "number" && Number.isFinite(x);

/** Where the Maps and Free ride maps first look: the saved view, else home at zoom 12, else Europe. */
export function firstView(saved: string | null, home: Home | null): { center: [number, number]; zoom: number } {
  try {
    const v = JSON.parse(saved ?? "null");
    if (Array.isArray(v?.center) && v.center.length === 2 && v.center.every(isNumber) && isNumber(v.zoom)) {
      return { center: [v.center[0], v.center[1]], zoom: v.zoom };
    }
  } catch {
    // Unreadable: as if none.
  }
  return home ? { center: [home.lng, home.lat], zoom: 12 } : { center: [10, 50], zoom: 4 };
}

/** The Maps tab map: home at zoom 12 whenever a home is set; without one, as {@link firstView}. */
export const mapsView = (saved: string | null, home: Home | null) =>
  home ? firstView(null, home) : firstView(saved, null);

/** South, west, north, east: what Rust takes to cut a map. */
export type Area = [number, number, number, number];

/** Metres per degree of latitude; the same as `M_PER_DEG` in `crates/core/src/road.rs`. */
const M_PER_DEG = 111_194.93;
/** The cut reaches this far past the view, so a ride can leave it a little. */
export const MARGIN_M = 5000;

/** The box `halfM` metres from `lat`, `lng` to each edge, in real metres: a degree of longitude is shorter by cos(lat). Kept on the earth, which only bends it at the edge of the map. */
export function squareArea(lat: number, lng: number, halfM: number): Area {
  const dLat = halfM / M_PER_DEG;
  // Near a pole the cosine goes to 0; the box then ends at the clamp below.
  const dLng = halfM / (M_PER_DEG * Math.max(Math.cos((lat * Math.PI) / 180), 1e-6));
  return [
    Math.max(lat - dLat, -90),
    Math.max(lng - dLng, -180),
    Math.min(lat + dLat, 90),
    Math.min(lng + dLng, 180),
  ];
}

/**
 * The cut for a map view: a square around the view's centre that holds the whole view, plus
 * {@link MARGIN_M} on every side. `sideKm` is its width and height. A view on a square map is
 * already nearly square; the larger of its two sizes is used, so the cut never misses the view.
 */
export function viewArea(
  center: { lat: number; lng: number },
  view: { south: number; west: number; north: number; east: number },
): { area: Area; sideKm: number } {
  const halfLatM = (Math.abs(view.north - view.south) / 2) * M_PER_DEG;
  const halfLngM = (Math.abs(view.east - view.west) / 2) * M_PER_DEG * Math.cos((center.lat * Math.PI) / 180);
  const halfM = Math.max(halfLatM, halfLngM) + MARGIN_M;
  return { area: squareArea(center.lat, center.lng, halfM), sideKm: Math.round((2 * halfM) / 1000) };
}

/** The outline of an area, as a GeoJSON line for the map. */
export const areaOutline = ([s, w, n, e]: Area) => ({
  type: "Feature" as const,
  properties: {},
  geometry: {
    type: "LineString" as const,
    coordinates: [[w, s], [e, s], [e, n], [w, n], [w, s]],
  },
});

/** True for the error of a cut that held no roads: the file is fine, the area is empty. */
export const emptyArea = (error: string) => error.includes("the area on the map has no roads in this file");

/** Installed road extents only. A matching rectangle doesn't guarantee a road at a pin. */
export function installedAreas(
  regions: Pick<Region, "name" | "area" | "south" | "west" | "north" | "east">[],
) {
  return {
    type: "FeatureCollection" as const,
    features: regions.map(({ name, area, south, west, north, east }) => ({
      type: "Feature" as const,
      properties: { name, color: area ? "#8bc6ff" : "#5de7c2" },
      geometry: {
        type: "Polygon" as const,
        coordinates: [areaOutline([south, west, north, east]).geometry.coordinates],
      },
    })),
  };
}

type Extent = Pick<Region, "south" | "west" | "north" | "east">;

export function covers(region: Extent, point: { lat: number; lng: number }) {
  return point.lat >= region.south && point.lat <= region.north &&
    point.lng >= region.west && point.lng <= region.east;
}

/** Fit all installed sections, including disconnected road networks. */
export function coverageBounds(regions: Extent[]): [number, number, number, number] | null {
  if (!regions.length) return null;
  let { west, south, east, north } = regions[0];
  for (const r of regions) {
    west = Math.min(west, r.west);
    east = Math.max(east, r.east);
    south = Math.min(south, r.south);
    north = Math.max(north, r.north);
  }
  return [west, south, east, north];
}
