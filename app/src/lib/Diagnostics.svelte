<script lang="ts">
  import { onMount } from "svelte";
  import { version } from "../../package.json";
  import { api } from "./api";
  import { formatLog } from "./diagnostics";
  import Confirm from "./Confirm.svelte";

  let log = $state("");
  let output = $state<HTMLTextAreaElement>();
  let operation = $state<"read" | "copy" | "clear" | null>(null);
  let ask = $state(false);
  let message = $state("");
  let error = $state("");

  async function refresh(clear = false) {
    if (operation) return;
    operation = clear ? "clear" : "read";
    message = error = "";
    try {
      if (clear) {
        await api.clearDiagnostics();
        log = "";
        message = "Event log cleared.";
      }
      log = formatLog(await api.diagnostics());
      if (!clear) message = log ? "Showing the latest saved events." : "No events recorded yet.";
    } catch {
      error = clear && !message ? "Could not confirm the event log was cleared. Refresh to check." : "Could not read the latest events. Try refreshing.";
    } finally {
      ask = false;
      operation = null;
    }
  }

  async function copy() {
    operation = "copy";
    message = error = "";
    try {
      await navigator.clipboard.writeText(log);
      message = "Copied the displayed log to the clipboard.";
    } catch {
      output?.focus();
      output?.select();
      message = "Log selected. Press ⌘ C or Ctrl C to copy.";
    } finally {
      operation = null;
    }
  }

  onMount(() => { void refresh(); });
</script>

<div class="title">
  <h2>Diagnostics</h2>
  <span class="badge">Velocal Ride {version}</span>
</div>
<p class="muted">
  The last 200 events from demo and real rides stay on this device. Review the timestamps
  before sharing. The log excludes device names, locations, ride measurements and keys.
</p>
<div class="row">
  <button onclick={() => refresh()} disabled={!!operation} aria-busy={operation === "read"}>Refresh</button>
  <span class="grow" role="status">{message}</span>
  <button disabled={!log || !!operation} onclick={() => (ask = true)}>Clear log</button>
  <button class="primary" disabled={!log || !!operation} onclick={copy}>Copy log</button>
</div>
{#if error}<p class="error" role="alert">{error}</p>{/if}
<textarea bind:this={output} aria-label="Local event log" readonly spellcheck="false"
  value={log} placeholder={operation === "read" ? "Reading events…" : "No events to show."}></textarea>
<p class="muted">For a connection problem, try Check compatibility in Devices, then return here. Nothing is sent automatically.</p>
<Confirm open={ask} title="Clear the event log?" message="This deletes diagnostic events for both real and demo rides. Ride history and settings stay intact."
  confirmLabel="Clear log" danger busy={operation === "clear"} busyLabel="Clearing…"
  onconfirm={() => refresh(true)} oncancel={() => (ask = false)} />

<style>
  p, [role="status"] { font-size: 14px; line-height: 1.5 }
  [role="status"] { color: var(--muted) }
  textarea {
    display: block; box-sizing: border-box; width: 100%; margin-top: 14px;
    min-height: 160px; height: clamp(180px, 36vh, 480px); resize: vertical;
    font: 13px/1.65 ui-monospace, monospace; background: var(--bg); color: var(--text);
    border: 1px solid var(--line); border-radius: 8px; padding: 14px;
  }
</style>
