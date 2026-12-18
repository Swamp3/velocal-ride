/** The ride map's zoom limits. */
export const MIN_ZOOM = 11;
export const MAX_ZOOM = 19;

/**
 * The zoom after the shifter buttons: `steps` is the ride's running total, `applied` the
 * total already shown, so a poll that repeats a total changes nothing.
 */
export function buttonZoom(zoom: number, steps: number, applied: number): number {
  return Math.min(MAX_ZOOM, Math.max(MIN_ZOOM, zoom + steps - applied));
}
