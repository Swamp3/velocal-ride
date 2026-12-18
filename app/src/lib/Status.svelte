<script lang="ts">
  import { percent } from "./status";

  // `progress` is 0 to 1; without it the bar only runs.
  let { text, progress = null }: { text: string; progress?: number | null } = $props();
  const pct = $derived(percent(progress));
</script>

<div class="status">
  <div class="summary">
    <span class="spinner" aria-hidden="true"></span>
    <span role="status">{text}</span>
    {#if pct !== null}<strong>{pct}%</strong>{/if}
  </div>
  <div
    class="bar"
    class:running={pct === null}
    role="progressbar"
    aria-label={text}
    aria-valuemin={0}
    aria-valuemax={100}
    aria-valuenow={pct ?? undefined}
  >
    <span style:width={pct === null ? undefined : `${pct}%`}></span>
  </div>
</div>

<style>
  .status {
    position: sticky; top: 8px; z-index: 10;
    padding: 12px 16px; margin-bottom: 16px;
    background: var(--card); border: 1px solid var(--line); border-radius: 12px;
    box-shadow: 0 6px 20px #0004;
  }
  .summary { display: flex; align-items: center; gap: 10px; margin-bottom: 10px; overflow-wrap: anywhere }
  .spinner { flex: none }
  strong { margin-left: auto; font-variant-numeric: tabular-nums; color: var(--accent) }
  .bar { margin: 0; height: 8px; background: var(--line) }
</style>
