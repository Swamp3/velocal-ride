// The junction card's cursor. It lives only here; the choices live in Rust.
import type { Junction, WayOut } from "./api";

/** The node of the row `delta` rows from the cursor, among rows that are not final. */
export function moveCursor(rows: Junction[], cursor: number | null, delta: number): number | null {
  const open = rows.filter((row) => !row.locked);
  if (open.length === 0) return null;
  const at = open.findIndex((row) => row.node === cursor);
  // A cursor on a row that went final or away starts again at the first open row.
  if (at < 0) return open[0].node;
  return open[Math.max(0, Math.min(open.length - 1, at + delta))].node;
}

/** The way `delta` places left (-) or right (+) of the chosen one, within the row. */
export function nextWay(row: Junction, delta: number) {
  return Math.max(0, Math.min(row.ways.length - 1, row.chosen + delta));
}

/** The rows to show: those nearer than the cursor row fold into a count, unless `expanded`. */
export function collapse(rows: Junction[], cursor: number | null, expanded: boolean) {
  const at = rows.findIndex((row) => row.node === cursor);
  const hidden = expanded || at < 0 ? 0 : at;
  return { hidden, shown: rows.slice(hidden) };
}

/** Beyond this many degrees off straight, a way is left or right of ahead. */
const AHEAD = 30;
/** Beyond this, it is a sharp left or sharp right. */
const SHARP = 110;

/** The fixed columns of a junction row, left to right. */
export const DIRECTIONS = ["Sharp left", "Left", "Ahead", "Right", "Sharp right", "Turn round"];

/** The column of a way: an index into `DIRECTIONS`. */
function column(way: WayOut) {
  const a = way.angle_deg;
  if (way.turn_round) return 5;
  return a < -SHARP ? 0 : a < -AHEAD ? 1 : a <= AHEAD ? 2 : a <= SHARP ? 3 : 4;
}

/**
 * The ways by fixed column, as in `DIRECTIONS`. A way keeps its index in `ways` (the choice sent
 * to Rust); within a column they run by angle, left to right.
 */
export function wayColumns(ways: WayOut[]) {
  const columns: { way: WayOut; i: number }[][] = DIRECTIONS.map(() => []);
  ways.forEach((way, i) => columns[column(way)].push({ way, i }));
  for (const c of columns) c.sort((a, b) => a.way.angle_deg - b.way.angle_deg);
  return columns;
}

/** "Right, Bernd-Hüttemann-Straße": the way's direction and street, for the buttons and the header. */
export function wayLabel(way: WayOut) {
  const direction = DIRECTIONS[column(way)];
  return way.name && !way.turn_round ? `${direction}, ${way.name}` : direction;
}

/** "north-east" for 45 degrees. */
export function compass(bearing: number) {
  const names = ["north", "north-east", "east", "south-east", "south", "south-west", "west", "north-west"];
  return names[((Math.round(bearing / 45) % 8) + 8) % 8];
}
