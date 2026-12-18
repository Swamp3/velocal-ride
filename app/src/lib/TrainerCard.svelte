<script lang="ts">
  import { type Block } from "./api";
  import Glyph from "./Glyph.svelte";
  import { wattsRange } from "./chart";
  import { saved } from "./settings.svelte";

  // Beside the next workout: only what the app knows. The trainer connects when a ride starts,
  // so there is no live link to show here.
  let { blocks, fake }: { blocks: Block[]; fake: boolean } = $props();
  const settings = $derived(saved.settings);
  const range = $derived(wattsRange(blocks));
</script>

<section class="trainer-card">
  <p class="kicker">Trainer & hardware</p>
  <div class="art"><Glyph name="devices" size={72} /></div>
  <dl>
    <div>
      <dt>Trainer</dt>
      <dd>{fake ? "Fake trainer" : (settings?.trainer_name ?? "KICKR BIKE (default)")}</dd>
    </div>
    <div>
      <dt>Heart rate</dt>
      <dd>{settings?.hr_name ?? "None"}</dd>
    </div>
    {#if range}
      <div>
        <dt>Target power</dt>
        <dd>{range[0] === range[1] ? range[0] : `${range[0]}–${range[1]}`} <small>W</small></dd>
      </div>
    {/if}
  </dl>
  <p class="muted">Connects when the ride starts.</p>
</section>
