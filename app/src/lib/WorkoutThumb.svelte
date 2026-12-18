<script lang="ts">
  import { api, type Block } from "./api";
  import { whenVisible } from "./visible";
  import Blocks from "./Blocks.svelte";

  let { id }: { id: number } = $props();
  let box: HTMLDivElement;
  let blocks = $state.raw<Block[]>();
  $effect(() => {
    const workout = id;
    let gone = false;
    blocks = undefined;
    const visible = whenVisible(box, () => {
      api.workoutBlocks(workout).then(data => {
        if (!gone) blocks = data;
      }, () => {});
    });
    return () => { gone = true; visible.destroy(); };
  });
</script>

<div class="preview" bind:this={box}>
  {#if blocks?.length}<Blocks {blocks} />{/if}
</div>

<style>
  .preview { grid-column: 1 / -1; height: 32px; min-width: 0 }
</style>
