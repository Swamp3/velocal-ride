/** A bar's whole percent from a 0 to 1 fraction; null when there is none, so the bar only runs. */
export const percent = (fraction: number | null | undefined): number | null =>
  typeof fraction === "number" && Number.isFinite(fraction) ? Math.round(Math.min(1, Math.max(0, fraction)) * 100) : null;
