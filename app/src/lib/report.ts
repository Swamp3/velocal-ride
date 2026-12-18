import type { Ridden } from "./api";

// Mirrors store::analytics::Point. Coordinates never leave the store with a report.
export type Point = [elapsed: number, metres: number, watts: number, target: number | null,
  hr: number | null, cadence: number | null, speed: number, elevation: number | null];

export interface Lap {
  lap: number;
  start: number;
  seconds: number;
  distance_m: number;
  power: number;
  target: number | null;
  cadence: number | null;
}

export interface Attempt {
  workout_id: number;
  name: string;
  first_lap: number;
  durations: number[];
  previous_id: number | null;
}

export interface Report {
  bike_report?: string | null;
  seconds: number;
  distance_m: number;
  avg_power_w: number;
  peak_power_w: number;
  work_kj: number;
  avg_speed_kmh: number;
  peak_speed_kmh: number;
  ascent_m: number | null;
  avg_cadence_rpm: number | null;
  peak_cadence_rpm: number | null;
  avg_hr_bpm: number | null;
  peak_hr_bpm: number | null;
  recording: boolean;
  estimated_zones: boolean;
  ftp_w: number;
  hr_thresholds: number[];
  power_zones: number[];
  hr_zones: number[];
  missing_hr: number;
  missing_cadence: number;
  efforts: (number | null)[];
  points: Point[];
  laps: Lap[];
  workouts: Attempt[];
}

// Local Monday midnight, including weeks spanning New Year's Day and DST changes.
export function weeks(rides: Ridden[]) {
  const groups = new Map<number, { monday: number; work: number; seconds: number; metres: number }>();
  for (const ride of rides) {
    const day = new Date(ride.start_unix * 1000);
    day.setHours(0, 0, 0, 0);
    const monday = day.setDate(day.getDate() - (day.getDay() + 6) % 7);
    const group = groups.get(monday) ?? { monday, work: 0, seconds: 0, metres: 0 };
    group.seconds += ride.seconds;
    group.metres += ride.distance_m;
    group.work += ride.avg_power_w * ride.seconds / 1000;
    groups.set(monday, group);
  }
  return [...groups.values()].sort((a,b) => b.monday - a.monday);
}

// Time of first arrival, in recorded seconds. Interpolate within a second,
// never beyond the shorter recording. Flat sections use the earliest arrival.
function timeAt(points: Point[], metres: number) {
  let lo = 0, hi = points.length - 1;
  while (lo < hi) {
    const mid = Math.floor((lo + hi) / 2);
    if (points[mid][1] < metres) lo = mid + 1;
    else hi = mid;
  }
  const before = points[lo - 1]?.[1] ?? 0;
  return lo + (metres - before) / (points[lo][1] - before);
}

export function checkpoints(a: Point[], b: Point[]) {
  const end = Math.min(a.at(-1)?.[1] ?? 0, b.at(-1)?.[1] ?? 0);
  if (end <= 0) return [];
  return Array.from({length: 5}, (_, i) => {
    const metres = end * ((i + 1) / 5);
    return { metres, current: timeAt(a, metres), other: timeAt(b, metres) };
  });
}

// Preserve extrema and break the stroke at missing values and pauses.
// Plot coordinates use recorded seconds so all sensor channels align.
export function trace(points: Point[], field: number, low: number, high: number, width = 800) {
  const stride = Math.max(1, Math.ceil(points.length / width));
  let path = "";
  let move = true;
  let i = 0;
  while (i < points.length) {
    if (points[i][field] == null) {
      move = true;
      i++;
      continue;
    }
    const start = i;
    if (i && points[i][0] !== points[i-1][0] + 1) move = true;
    let min = i, max = i;
    i++;
    while (i < points.length && i - start < stride && points[i][field] != null &&
           points[i][0] === points[i-1][0] + 1) {
      if (points[i][field]! < points[min][field]!) min = i;
      if (points[i][field]! > points[max][field]!) max = i;
      i++;
    }
    for (const idx of min === max ? [min] : min < max ? [min, max] : [max, min]) {
      const x = width * idx / Math.max(1, points.length - 1);
      const y = 55 - 50 * (points[idx][field]! - low) / (high - low || 1);
      path += (move ? "M" : "L") + x.toFixed(2) + "," + y.toFixed(2);
      if (move) path += "h0";
      move = false;
    }
  }
  return path;
}

export function plot(points: Point[], field: number) {
  let low = field === 7 ? Infinity : 0;
  let high = -Infinity;
  let target = false;
  for (const p of points) {
    const value = p[field];
    if (value != null) {
      low = Math.min(low, value);
      high = Math.max(high, value);
    }
    if (field === 2 && p[3] != null) {
      target = true;
      high = Math.max(high, p[3]);
    }
  }
  return {
    path: trace(points, field, low, high),
    target: target ? trace(points, 3, low, high) : "",
  };
}

export function intervals(attempt: Attempt, laps: Lap[], earlier?: Report) {
  const previous = earlier?.workouts.slice().reverse().find((w) => w.workout_id === attempt.workout_id);
  const byLap = new Map(laps.map((l) => [l.lap, l]));
  const before = new Map(earlier?.laps.map((l) => [l.lap, l]));
  const last = laps.at(-1)?.lap ?? -1;
  return attempt.durations.map((seconds, i) => {
    const id = attempt.first_lap + i;
    const lap = byLap.get(id);
    return {
      seconds,
      lap,
      status: !lap ? (id < last ? "Skipped" : "Not ridden") : lap.seconds < seconds ? "Short" : "Complete",
      previous: previous && previous.durations[i] === seconds ? before.get(previous.first_lap + i) : undefined,
    };
  });
}
