// Steepness bands of an elevation profile, for colouring it. Points are [distance m, altitude m].

/** 0 is below 3 % (also descents), then from 3 %, 6 % and 9 %. */
export const band = (pct: number) => (pct < 3 ? 0 : pct < 6 ? 1 : pct < 9 ? 2 : 3);

/** Stretches of one band. Grade is taken over at least `window` metres, so noise does not stripe it. */
export function stretches(points: [number, number][], window: number) {
  const found: { from: number; to: number; band: number }[] = [];
  const last = points.length - 1;
  for (let from = 0, to; from < last; from = to) {
    to = from + 1;
    while (to < last && points[to][0] - points[from][0] < window) to++;
    // A short rest joins this stretch.
    if (points[last][0] - points[to][0] < window / 2) to = last;
    const run = points[to][0] - points[from][0];
    const steep = band(run > 0 ? ((points[to][1] - points[from][1]) / run) * 100 : 0);
    const before = found.at(-1);
    if (before?.band === steep) before.to = to;
    else found.push({ from, to, band: steep });
  }
  return found;
}

/** The altitude at `distance`, interpolated. */
export function altitudeAt(points: [number, number][], distance: number) {
  const i = points.findIndex(([d]) => d >= distance);
  if (i <= 0) return (points[i] ?? points[points.length - 1])[1];
  const [[d0, h0], [d1, h1]] = [points[i - 1], points[i]];
  return h0 + ((h1 - h0) * (distance - d0)) / (d1 - d0);
}

/** The profile from one distance to another, within the route. */
export function between(points: [number, number][], from: number, to: number): [number, number][] {
  const start = Math.max(from, 0);
  const end = Math.min(to, points[points.length - 1][0]);
  const inside = points.filter(([d]) => d > start && d < end);
  return [[start, altitudeAt(points, start)], ...inside, [end, altitudeAt(points, end)]];
}
