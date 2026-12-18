<script lang="ts">
  import { invoke } from "@tauri-apps/api/core";
  import type { Report } from "./report";
  let { report }: { report: Report } = $props();
  let key = $state("");
  let hr = $state(false);
  let busy = $state(false);
  let answer = $state("");
  let status = $state("");
  let problem = $state("");
  const round = (n: number | null) => n === null ? null : Math.round(n);
  const metrics = $derived({
    seconds: report.seconds, metres: Math.round(report.distance_m),
    average_w: Math.round(report.avg_power_w), peak_w: report.peak_power_w,
    work_kj: Math.round(report.work_kj), average_rpm: round(report.avg_cadence_rpm),
    power_zone_seconds: report.power_zones, estimated_zones: report.estimated_zones,
    best_w_5s_1m_5m_20m: report.efforts.map(round),
    ...(hr ? {average_bpm: round(report.avg_hr_bpm)} : {}),
  });

  async function act(action: "save" | "remove" | "send") {
    busy = true;
    problem = status = "";
    try {
      if (action === "send") {
        answer = "";
        answer = await invoke<string>("review_ride", { metrics, confirmed: true });
      } else {
        await invoke("review_key", { key: action === "save" ? key.trim() : null });
        status = action === "save" ? "Saved to macOS Keychain." : "Key removed.";
      }
    } catch (e) {
      problem = String(e);
    } finally {
      key = "";
      busy = false;
    }
  }
</script>

<details>
  <summary>Optional AI review</summary>
  <p>One paid OpenAI request using your own API key and GPT-4.1 mini. Response storage is off. OpenAI may keep abuse monitoring logs for up to 30 days.</p>
  <div class="row">
    <input type="password" aria-label="OpenAI API key" placeholder="OpenAI API key" autocomplete="off" spellcheck="false" disabled={busy} bind:value={key} />
    <button disabled={busy || !key.trim()} onclick={() => act("save")}>Save key</button>
    <button disabled={busy} onclick={() => act("remove")}>Remove key</button>
  </div>
  <p class="muted" role="status">{status || "Your key stays in this Mac’s Keychain. No ride data is sent until you click Send."}</p>
  {#if report.avg_hr_bpm !== null}
    <label><input type="checkbox" disabled={busy} bind:checked={hr} /> Include average heart rate</label>
  {/if}
  <p>Only these ride metrics will be shared</p>
  <pre>{JSON.stringify(metrics, null, 2).replace(/\[\s+([^\]]+)\]/g, (_, values: string) => "[" + values.trim().replace(/,\s+/g, ", ") + "]")}</pre>
  <button class="primary" disabled={busy || !!key} onclick={() => act("send")}>{busy ? "Working…" : "Send metrics to OpenAI"}</button>
  {#if problem}<p class="error" role="alert">{problem}</p>{/if}
  {#if answer}<h3>AI commentary</h3><p class="answer">{answer}</p>{/if}
</details>

<style>
  details { margin-top: 24px; padding-top: 16px; border-top: 1px solid var(--line) }
  summary { cursor: pointer; font-weight: 650 }
  pre { background: var(--bg); padding: 14px; border-radius: 8px; font-size: 13px }
  pre, .answer { white-space: pre-wrap; overflow-wrap: anywhere }
</style>
