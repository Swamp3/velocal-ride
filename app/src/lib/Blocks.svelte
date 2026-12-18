<script lang="ts">
  import { type Block } from "./api";
  import { powerChart, tickLabel, timeTicks } from "./chart";
  import { saved } from "./settings.svelte";

  // The power profile of a workout, the same everywhere. `at` is the workout clock in seconds:
  // without it this is a plain picture. `ticks` adds a time axis, for the larger charts.
  let { blocks, at, ticks = false }: { blocks: Block[]; at?: number; ticks?: boolean } = $props();
  let width = $state(0);
  let height = $state(0);
  const ftp = $derived(saved.settings?.profile.ftp_w || null);

  const AXIS = 18;
  const total = $derived(blocks.reduce((sum, block) => sum + block.seconds, 0) || 1);
  const plot = $derived(ticks ? Math.max(0, height - AXIS) : height);
  // A 2 px round stroke in the block's colour rounds the corners and eats 2 of the 4 px gap.
  const chart = $derived(powerChart(blocks, width, plot, ftp, 4));
  const x = (seconds: number) => (seconds / total) * width;
  const done = $derived(at === undefined ? null : x(Math.min(at, total)));
</script>

<div class="blocks" bind:clientWidth={width} bind:clientHeight={height}>
  <svg
    viewBox="0 0 {width} {height}"
    role="img"
    aria-label={done === null
      ? "Workout power profile, coloured by power zone"
      : "Workout power profile, coloured by power zone, with your position"}
  >
    <!-- The FTP line behind the blocks, so the hard ones stand over it. -->
    {#if chart.ftpY !== null}
      <line class="ftp" x1="0" x2={width} y1={chart.ftpY} y2={chart.ftpY} />
      {#if ticks}<text x={width} y={chart.ftpY - 4} text-anchor="end">FTP</text>{/if}
    {/if}
    {#each chart.shapes as shape, i (i)}
      <polygon class="zone-{shape.zone}" points={shape.points} />
    {/each}
    {#if ticks}
      {#each timeTicks(total) as t (t)}
        <text x={x(t)} y={height - 4} text-anchor={t === 0 ? "start" : x(t) > width - 24 ? "end" : "middle"}>{tickLabel(t)}</text>
      {/each}
    {/if}
    {#if done !== null}
      <rect class="ridden" width={done} height={plot} />
      <line class="now" x1={done} x2={done} y1="0" y2={plot} />
    {/if}
  </svg>
</div>
