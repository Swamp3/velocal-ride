// What the junction card has selected, as pure actions. The keyboard, the buttons and the pointer
// call these; so can any other input later (the bike's steering buttons). A choice is sent to
// Rust by whoever applies an `Outcome`; a preview never changes it.
import type { Junction, Pad } from "./api";
import { moveCursor, nextWay } from "./junctions.ts";

export interface Selection {
  /** The selected junction, a node id. */
  cursor: number | null;
  /** Junctions nearer than the cursor row show again. */
  expanded: boolean;
  /** A way pointed at, by hover or focus: shown on the map, not chosen. */
  preview: { node: number; way: number } | null;
}

/** The new selection, and a choice to send to Rust if the action made one. */
export interface Outcome {
  selection: Selection;
  choose?: { node: number; way: number };
}

/** GeoJSON for the map's `junctions` source: `kind` is "ring", "dot" or "way". */
export interface Marks {
  type: "FeatureCollection";
  features: {
    type: "Feature";
    properties: { kind: string };
    geometry: { type: "Point"; coordinates: number[] } | { type: "LineString"; coordinates: number[][] };
  }[];
}

export const initial: Selection = { cursor: null, expanded: false, preview: null };

const open = (rows: Junction[]) => rows.filter((row) => !row.locked);

/** After the rows changed: a cursor or preview on a row that is gone or final is dropped. */
export function reconcile(rows: Junction[], s: Selection): Selection {
  const there = (node: number | undefined) => open(rows).some((row) => row.node === node);
  const cursor = there(s.cursor ?? undefined) ? s.cursor : moveCursor(rows, null, 0);
  const preview = there(s.preview?.node) ? s.preview : null;
  return cursor === s.cursor && preview === s.preview ? s : { ...s, cursor, preview };
}

export function nextJunction(rows: Junction[], s: Selection): Outcome {
  return { selection: { cursor: moveCursor(rows, s.cursor, 1), expanded: false, preview: null } };
}

export function prevJunction(rows: Junction[], s: Selection): Outcome {
  return { selection: { cursor: moveCursor(rows, s.cursor, -1), expanded: true, preview: null } };
}

/** The way `delta` places along on the cursor row becomes the choice. */
function step(rows: Junction[], s: Selection, delta: number): Outcome {
  const row = open(rows).find((r) => r.node === s.cursor);
  const selection = { ...s, preview: null };
  return row ? { selection, choose: { node: row.node, way: nextWay(row, delta) } } : { selection };
}
export const nextOption = (rows: Junction[], s: Selection) => step(rows, s, 1);
export const prevOption = (rows: Junction[], s: Selection) => step(rows, s, -1);

/**
 * A handlebar button: changes the way at the next open junction only, wherever the cursor was, and
 * puts the cursor there so the card and the map show what changed.
 */
export function pad(rows: Junction[], s: Selection, action: Pad): Outcome {
  const at = { ...s, cursor: moveCursor(rows, null, 0), expanded: false };
  return step(rows, at, action === "nextOption" ? 1 : -1);
}

/**
 * Chooses `way` (default: the one chosen now) at `node` (default: the cursor row) and goes on to
 * the next junction.
 */
export function confirm(rows: Junction[], s: Selection, node = s.cursor, way?: number): Outcome {
  const row = open(rows).find((r) => r.node === node);
  if (!row) return { selection: s };
  const selection = { cursor: moveCursor(rows, row.node, 1), expanded: false, preview: null };
  return { selection, choose: { node: row.node, way: way ?? row.chosen } };
}

/** Folded rows show again. */
export const expand = (s: Selection): Outcome => ({ selection: { ...s, expanded: true } });

/** Points at a way, or at nothing (`node` null). */
export function preview(s: Selection, node: number | null, way = 0): Outcome {
  return { selection: { ...s, preview: node === null ? null : { node, way } } };
}

/** The pointer or focus left a way: clears the preview only if it still points at that way. */
export function unpreview(s: Selection, node: number, way: number): Outcome {
  const p = s.preview;
  return p && p.node === node && p.way === way ? { selection: { ...s, preview: null } } : { selection: s };
}

/**
 * The map's marks for the open rows: a ring on the selected junction (the pointed-at one, else
 * the cursor row's), a line along its selected way (the pointed-at way, else the chosen one), a
 * dot on each other junction. Longitude first, as GeoJSON has it.
 */
export function highlights(rows: Junction[], s: Selection): Marks {
  const junctions = open(rows);
  const p = s.preview && junctions.some((row) => row.node === s.preview?.node) ? s.preview : null;
  // A cursor that is on no open row (not set yet, or its row went final) means the first open row.
  const node = p ? p.node : moveCursor(rows, s.cursor, 0);
  const focus = junctions.find((row) => row.node === node);
  const out = focus?.ways[p ? p.way : focus.chosen];
  // A missing coordinate (null from Rust) is left out: one bad one would spoil the whole source.
  const there = (...n: number[]) => n.every(Number.isFinite);
  const features: Marks["features"] = junctions
    .filter((row) => there(row.lng, row.lat))
    .map((row) => ({
      type: "Feature",
      properties: { kind: row === focus ? "ring" : "dot" },
      geometry: { type: "Point", coordinates: [row.lng, row.lat] },
    }));
  if (focus && out && there(focus.lng, focus.lat, out.first_lng, out.first_lat)) {
    const coordinates = [[focus.lng, focus.lat], [out.first_lng, out.first_lat]];
    features.push({ type: "Feature", properties: { kind: "way" }, geometry: { type: "LineString", coordinates } });
  }
  return { type: "FeatureCollection", features };
}
