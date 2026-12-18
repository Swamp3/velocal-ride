// Turns of the route's shape, and the road names around them. Not navigation data.

/** Longitude, latitude. */
export type LngLat = [number, number];

/** `at` is the distance along the route in metres, `delta` the change of heading, positive to the right. */
export interface Turn {
  at: number;
  delta: number;
}

export interface Road {
  name?: string;
  ref?: string;
  coords: LngLat[];
}

/** East and north of `from` in metres. Good for the short distances here. */
function offset(from: LngLat, to: LngLat): [number, number] {
  const m = 111_195;
  return [(to[0] - from[0]) * m * Math.cos((from[1] * Math.PI) / 180), (to[1] - from[1]) * m];
}

/** Degrees clockwise from north. */
export function bearing(from: LngLat, to: LngLat) {
  const [east, north] = offset(from, to);
  return ((Math.atan2(east, north) * 180) / Math.PI + 360) % 360;
}

/** From one heading to another, -180 to 180. */
const turned = (from: number, to: number) => ((to - from + 540) % 360) - 180;

/** The point at `d` metres on an evenly spaced line of `length` metres. */
export function pointAt(line: LngLat[], length: number, d: number): LngLat {
  const last = line.length - 1;
  const x = (Math.min(Math.max(d, 0), length) / length) * last;
  const i = Math.min(Math.floor(x), last - 1);
  const [a, b, t] = [line[i], line[i + 1], x - i];
  return [a[0] + (b[0] - a[0]) * t, a[1] + (b[1] - a[1]) * t];
}

/** The direction of travel at `d`, over 30 m. */
export function course(line: LngLat[], length: number, d: number) {
  const from = Math.max(Math.min(d, length - 30), 0);
  return bearing(pointAt(line, length, from), pointAt(line, length, from + 30));
}

export function turns(line: LngLat[], length: number): Turn[] {
  const found: Turn[] = [];
  const spacing = length / (line.length - 1);
  const at = (d: number) => pointAt(line, length, d);
  // The run of sharp points being read: its largest change and where that holds.
  let run: { delta: number; from: number; to: number } | null = null;
  // Where the last turn peaked, to join one that follows closely.
  let before = -Infinity;
  const close = () => {
    if (!run) return;
    const where = (run.from + run.to) / 2;
    const last = found.at(-1);
    if (last && where - before < 30) {
      if (Math.abs(run.delta) > Math.abs(last.delta)) last.at = where;
      last.delta += run.delta;
    } else found.push({ at: where, delta: run.delta });
    before = where;
    run = null;
  };
  for (let i = 0; i < line.length; i++) {
    const d = i * spacing;
    if (d < 30 || d > length - 30) continue;
    const delta = turned(bearing(at(d - 30), at(d - 5)), bearing(at(d + 5), at(d + 30)));
    if (Math.abs(delta) < 40) {
      close();
      continue;
    }
    if (run && Math.sign(delta) !== Math.sign(run.delta)) close();
    if (!run || Math.abs(delta) > Math.abs(run.delta) + 0.5) run = { delta, from: d, to: d };
    else if (Math.abs(delta) > Math.abs(run.delta) - 0.5) run.to = d;
  }
  close();
  // Left and right in quick succession can cancel out.
  return found.filter((turn) => Math.abs(turn.delta) >= 40);
}

export function turnLabel(delta: number) {
  const size = Math.abs(delta);
  const kind = size < 60 ? "Bear" : size < 135 ? "Turn" : "Sharp";
  return `${kind} ${delta > 0 ? "right" : "left"}`;
}

/** The road within 15 m of `point` that runs along `heading`, either way. "" if none is named. */
export function roadName(roads: Road[], point: LngLat, heading: number) {
  let best = "";
  let nearest = 15;
  for (const { name, ref, coords } of roads) {
    const text = name && ref ? `${name} (${ref})` : (name ?? ref);
    if (!text) continue;
    for (let i = 1; i < coords.length; i++) {
      const [ax, ay] = offset(point, coords[i - 1]);
      const [bx, by] = offset(point, coords[i]);
      const [dx, dy] = [bx - ax, by - ay];
      const t = Math.min(Math.max(-(ax * dx + ay * dy) / (dx * dx + dy * dy || 1), 0), 1);
      const distance = Math.hypot(ax + dx * t, ay + dy * t);
      const across = Math.abs(turned(heading, bearing(coords[i - 1], coords[i])));
      if (distance <= nearest && Math.min(across, 180 - across) <= 30) {
        nearest = distance;
        best = text;
      }
    }
  }
  return best;
}
