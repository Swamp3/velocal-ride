<script lang="ts" module>
  // Drawn on a 24 px grid. Decoration: the text or label beside it says what it means.
  const paths = {
    bolt: "M13 2 4 14h7l-1 8 9-12h-7z",
    cadence: "M20 12a8 8 0 1 1-2.3-5.6M18 2v5h-5",
    heart: "M12 20s-8-5-8-11a4.4 4.4 0 0 1 8-2.5A4.4 4.4 0 0 1 20 9c0 6-8 11-8 11z",
    speed: "M5 19a9 9 0 1 1 14 0M12 14l4-5",
    gradient: "M3 19h18V7z",
    clock: "M12 21a8 8 0 1 0 0-16 8 8 0 0 0 0 16zM12 9v4l3 2M9 2h6",
    distance: "M3 7v10M21 7v10M3 12h18",
    ascent: "M3 17l6-6 4 4 8-8M15 7h6v6",
    bluetooth: "M7 7l10 10-5 4V3l5 4L7 17",
    check: "M5 12l5 5 9-10",
    dash: "M6 12h12",
    north: "M12 3l6 17-6-4-6 4z",
  };
</script>

<script lang="ts">
  let { name }: { name: keyof typeof paths } = $props();
</script>

<svg class="icon icon-{name}" viewBox="0 0 24 24" aria-hidden="true"><path d={paths[name]} /></svg>
