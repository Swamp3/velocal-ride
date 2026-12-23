<script lang="ts" module>
  const paths = {
    hud: "M21 10V5H3v14h7M13 13h8v6h-8z",
    home: "M5 8a3 3 0 1 0 0-6 3 3 0 0 0 0 6Zm14 14a3 3 0 1 0 0-6 3 3 0 0 0 0 6ZM8 5h9a3.5 3.5 0 0 1 0 7H7a3.5 3.5 0 0 0 0 7h9",
    "free-ride": "M5 20a4 4 0 1 0 0-8 4 4 0 0 0 0 8Zm14 0a4 4 0 1 0 0-8 4 4 0 0 0 0 8ZM5 16l4-8h7l-5 8H5Zm6 0L7 5H5m14 11L15 4h3",
    workouts: "M3 20v-6h4v6zm7 0V4h4v16zm7 0V9h4v11z",
    calendar: "M3 5h18v16H3zM7 3v4m10-4v4M3 10h18M8 15h2m4 0h2",
    maps: "M2 6l7-3 6 3 7-3v15l-7 3-6-3-7 3zM9 3v15m6-12v15",
    history: "M3 4v6h6M3 10a9 9 0 1 1 1 7m8-10v6l3 2",
    profile: "M12 12a5 5 0 1 0 0-10 5 5 0 0 0 0 10Zm-9 9a9 7 0 0 1 18 0",
    search: "M17 10a7 7 0 1 1-14 0 7 7 0 1 1 14 0Zm-2 5 6 6",
    controls: "M3 7h3m6 0h9M3 17h9m6 0h3M12 7a3 3 0 1 1-6 0 3 3 0 1 1 6 0Zm6 10a3 3 0 1 1-6 0 3 3 0 1 1 6 0Z",
    devices: "M6 6l12 11-6 5V2l6 5L6 18",
    quit: "M12 2v10M6 5a9 9 0 1 0 12 0",
    start: "M6 4l13 8-13 8z",
    pause: "M8 5v14m8-14v14",
    stop: "M5 5h14v14H5z",
    select: "M4 13l5 5L20 6",
    skip: "M5 5l10 7-10 7zM19 5v14",
    arrow: "M4 12h16m-7-7 7 7-7 7",
    upload: "M12 16V3m-6 6 6-6 6 6M3 15v6h18v-6",
  };
  export type GlyphName = keyof typeof paths;
</script>

<script lang="ts">
  let { name, size = 20 }: { name: GlyphName; size?: number } = $props();
</script>

<svg class="glyph" aria-hidden="true" width={size} height={size} viewBox="0 0 24 24"
  fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round" stroke-linejoin="round">
  <path d={paths[name]} />
</svg>
