<script lang="ts">
  import type { State, Trainer } from "./api";
  import { saved } from "./settings.svelte";

  let { state, trainer, count, navigate }: {
    state: State;
    trainer: Trainer;
    count: number | null;
    navigate: (page: "Devices" | "Maps" | "Profile") => void;
  } = $props();
  const settings = $derived(saved.settings);
  const trainerName = $derived(settings?.trainer_name ?? "KICKR BIKE");
  const mode = $derived(state.fake ? (state.sim_only ? "sim" : "erg")
    : state.last_trainer === trainerName ? state.last_control : null);
  const warning = $derived(mode === "read" ? "Read-only trainer" :
    mode === "sim" && trainer.choice !== "grade" ? "Follow watt targets manually" : "");
</script>

<details>
  <summary>
    Ride check
    <span class="muted">{state.fake ? "Fake trainer" : trainerName} · {settings?.hr_name ?? "No HR strap"}</span>
    {#if warning}<strong>{warning}</strong>{/if}
  </summary>
  <div class="row">
    <div class="grow">
      {#if mode === "read"}Ride data only. The app cannot adjust resistance on this trainer.
      {:else if mode === "sim"}Grade simulation only. Watt targets appear on screen.
      {:else if mode === "erg"}Grade simulation and ERG available.
      {:else}Check compatibility in Devices or let the app check when your ride starts.{/if}
      <div class="muted">{mode && !state.fake ? "Based on the last connection. " : ""}{#if !state.fake}Wake the trainer and close other cycling apps. {/if}Heart rate is optional.</div>
    </div>
    <button onclick={() => navigate("Devices")}>Check devices</button>
  </div>
  <div class="row">
    <span class="grow">{count ?? "Checking"} local map {count === 1 ? "region" : "regions"}. Free ride and route planning need maps. Imported GPX routes do not.</span>
    <button onclick={() => navigate("Maps")}>Maps</button>
  </div>
  {#if settings}
    <div class="row">
      <span class="grow">{settings.profile.rider_kg} kg · FTP {settings.profile.ftp_w} W · Grade scale {Math.round(settings.profile.difficulty * 100)}%</span>
      <button onclick={() => navigate("Profile")}>Profile</button>
    </div>
  {/if}
</details>

<style>
  details { margin-bottom: 14px; font-size: 13px; overflow-wrap: anywhere }
  summary { cursor: pointer; font-weight: 600 }
  summary span, strong { margin-left: 12px }
  summary span { font-weight: 400 }
  strong { color: var(--turn) }
  .row { padding: 10px 0; border-bottom: 1px solid var(--line) }
</style>
