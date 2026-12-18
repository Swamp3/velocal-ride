import type { BuiltRoute } from "./api";

export type Trip = "Free ride" | "Point to point" | "Round trip";

export function targetMetres(km: number | undefined) {
  return km !== undefined && Number.isFinite(km) && km >= 0.5 && km <= 100
    ? Math.round(km * 1000) : null;
}

export function previewLabel(route: Pick<BuiltRoute, "length_m" | "out_and_back">, target: number | null) {
  if (target === null) return "Point to point";
  const delta = Math.round(route.length_m - target);
  const difference = Math.abs(delta) < 10 ? "on target" :
    `${(Math.abs(delta) / 1000).toFixed(2)} km ${delta > 0 ? "longer" : "shorter"}`;
  return `${route.out_and_back ? "Out and back" : "Round trip"} · ${difference}`;
}

export function previewBounds(line: [number, number][]): [number, number, number, number] {
  const box: [number, number, number, number] = [180, 90, -180, -90];
  for (const [x, y] of line) {
    box[0] = Math.min(box[0], x);
    box[1] = Math.min(box[1], y);
    box[2] = Math.max(box[2], x);
    box[3] = Math.max(box[3], y);
  }
  return box;
}
