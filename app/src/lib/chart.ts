// The power profile of a workout in pixels: one polygon per block, as wide as its time and as
// high as its share of FTP, so a ramp slopes. Blocks.svelte draws it.

/** What the chart needs of a block: watts are null on a free block, zone 0 is free, 1 to 7 Coggan. */
export interface ChartBlock {
  seconds: number;
  from_w: number | null;
  to_w: number | null;
  zone: number;
}

export interface Shape {
  zone: number;
  points: string;
}

// A free block has no target: a low grey bar of this share of the height.
const FREE = 0.2;

/**
 * `ftp` sets the scale: the top is 10 % above the higher of FTP and the hardest block, so the
 * FTP line always shows. Without FTP the hardest block sets it and `ftpY` is null.
 * `gap` pixels part the blocks; narrow blocks get less, so short steps do not turn into a comb.
 */
export function powerChart(
  blocks: ChartBlock[],
  width: number,
  height: number,
  ftp: number | null,
  gap = 2,
): { shapes: Shape[]; ftpY: number | null } {
  const total = blocks.reduce((sum, b) => sum + Math.max(b.seconds, 0), 0);
  if (total <= 0 || width <= 0 || height <= 0) return { shapes: [], ftpY: null };
  const most = Math.max(1, ftp ?? 0, ...blocks.flatMap((b) => [b.from_w ?? 0, b.to_w ?? 0])) * 1.1;
  // At least a pixel, so a 0 W block still shows where it is.
  const y = (watts: number | null) => height - Math.max(1, watts === null ? height * FREE : (watts / most) * height);
  const shapes: Shape[] = [];
  let start = 0;
  for (const block of blocks) {
    if (block.seconds <= 0) continue;
    const x0 = (start / total) * width;
    start += block.seconds;
    const x1 = (start / total) * width;
    const half = Math.min(gap, (x1 - x0) / 4) / 2;
    const [a, b] = [x0 + half, x1 - half].map((x) => +x.toFixed(1));
    const free = block.from_w === null || block.to_w === null;
    const zone = !free && Number.isInteger(block.zone) && block.zone >= 1 && block.zone <= 7 ? block.zone : 0;
    const [top0, top1] = free ? [y(null), y(null)] : [y(block.from_w), y(block.to_w)];
    shapes.push({ zone, points: `${a},${height} ${a},${+top0.toFixed(1)} ${b},${+top1.toFixed(1)} ${b},${height}` });
  }
  return { shapes, ftpY: ftp ? +(height - (ftp / most) * height).toFixed(1) : null };
}

/** Round times for the axis under a chart, from 0 up to `total` seconds, at most `most` of them. */
export function timeTicks(total: number, most = 6): number[] {
  const steps = [60, 120, 300, 600, 900, 1200, 1800, 3600, 7200];
  const step = steps.find((s) => total / s < most) ?? Math.ceil(total / most / 3600) * 3600;
  const ticks = [];
  for (let t = 0; t <= total; t += step) ticks.push(t);
  return ticks;
}

/** "45m", "1h", "1h30". */
export function tickLabel(seconds: number): string {
  const h = Math.floor(seconds / 3600);
  const m = Math.round((seconds % 3600) / 60);
  return h === 0 ? `${m}m` : m === 0 ? `${h}h` : `${h}h${String(m).padStart(2, "0")}`;
}

/** The lowest and highest watts a workout asks for; null when it only rides on the grade. */
export function wattsRange(blocks: { from_w: number | null; to_w: number | null }[]): [number, number] | null {
  const watts = blocks.flatMap((b) => [b.from_w, b.to_w]).filter((w): w is number => w !== null);
  return watts.length ? [Math.min(...watts), Math.max(...watts)] : null;
}
