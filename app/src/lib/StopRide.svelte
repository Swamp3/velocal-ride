<script lang="ts">
  import { tick } from "svelte";
  import { api, type Phase } from "./api";
  import Confirm from "./Confirm.svelte";

  let { generation, phase, run, stopButton, confirming = $bindable() }: {
    generation: number;
    phase: Phase;
    run: (action: () => Promise<unknown>) => void;
    stopButton?: HTMLButtonElement;
    confirming: boolean;
  } = $props();

  // "Stop" asks first; pausing does not. Nothing is sent until "Stop ride". `stopping`
  // holds the buttons from the click until Rust reports the release (or the stop failed).
  let stopping = $state(false);
  async function cancelStop() {
    confirming = false;
    await tick();
    // In WebKit a pointer click need not focus its button before opening the dialog.
    if (!confirming) stopButton?.focus({ preventScroll: true });
  }
  $effect(() => {
    if (!["riding", "paused", "reconnecting"].includes(phase)) confirming = stopping = false;
  });
  function stop() {
    stopping = true;
    run(async () => {
      try {
        await api.stop(generation);
      } catch (e) {
        stopping = confirming = false;
        throw e;
      }
    });
  }
</script>

<Confirm
  open={confirming}
  title="Stop the ride?"
  message="The ride is saved, and the bike is eased before it is released."
  confirmLabel="Stop ride"
  danger
  cancelLabel="Keep riding"
  busy={stopping}
  busyLabel="Stopping the ride"
  onconfirm={stop}
  oncancel={cancelStop}
/>