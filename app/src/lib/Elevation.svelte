<script lang="ts">
  import { altitudeAt, stretches } from "./climb";

  // Without `distance` it is a plain picture of the route.
  let { points, distance }: { points: [number, number][]; distance?: number } = $props();

  const length = $derived(points.at(-1)?.[0] || 1);
  const y = $derived.by(() => {
    const heights = points.map((p) => p[1]);
    const low = Math.min(...heights);
    // At least 20 m of height, so a flat road looks flat.
    const span = Math.max(Math.max(...heights) - low, 20);
    return (h: number) => (190 - ((h - low) / span) * 180).toFixed(1);
  });
  const areas = $derived.by(() => {
    const x = (d: number) => ((d / length) * 1000).toFixed(1);
    return stretches(points, Math.max(100, length / 150)).map(({ from, to, band }) => {
      const top = points.slice(from, to + 1).map(([d, h]) => `L${x(d)} ${y(h)}`).join("");
      return {
        band,
        line: `M${top.slice(1)}`,
        fill: `M${x(points[from][0])} 200${top}L${x(points[to][0])} 200Z`,
      };
    });
  });
  const done = $derived(distance === undefined ? null : Math.min(distance / length, 1) * 1000);
</script>

<svg
  class="elevation"
  viewBox="0 0 1000 200"
  preserveAspectRatio="none"
  role="img"
  aria-label={done === null
    ? "Elevation profile, coloured by steepness"
    : "Elevation profile, coloured by steepness, with your position"}
>
  {#each areas as area, i (i)}
    <path class="area climb-{area.band}" d={area.fill} />
    <path class="top climb-{area.band}" d={area.line} />
  {/each}
  {#if done !== null}
    <rect width={done} height="200" />
    <line x1={done} x2={done} y1="0" y2="200" />
    <path class="dot" d="M{done} {y(altitudeAt(points, Math.min(distance!, length)))}h0" />
  {/if}
</svg>
