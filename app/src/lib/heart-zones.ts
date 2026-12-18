/** Estimate the four starts of the app's five zones, not a medical assessment. */
export function suggestHeartZones(restingText: string, maximumText: string): number[] | null {
  const values = [restingText.trim(), maximumText.trim()];
  if (!values.every((value) => /^\d{1,3}$/.test(value))) return null;
  const [resting, maximum] = values.map(Number);
  if (resting < 25 || resting > 140 || maximum < 80 || maximum > 250 || resting >= maximum)
    return null;

  // Heart-rate reserve formula: resting + fraction × (maximum − resting).
  const starts = [60, 70, 80, 90].map((percent) =>
    Math.round(resting + ((maximum - resting) * percent) / 100),
  );
  // Match the Rust profile limits; never silently clamp or collapse a zone.
  if (starts[0] < 60 || starts[3] > 220 || starts[3] >= maximum) return null;
  return starts.every((value, i) => i === 0 || value > starts[i - 1]) ? starts : null;
}
