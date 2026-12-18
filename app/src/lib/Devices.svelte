<script lang="ts">
  import { onMount } from "svelte";
  import { api, type Device, type TrainerCheck } from "./api";
  import Glyph from "./Glyph.svelte";
  import { loadSettings, refreshSettings, saved } from "./settings.svelte";

  let { busy, run, fake, openControls, openDiagnostics }: {
    busy: boolean;
    run: (action: () => Promise<unknown>) => void;
    fake: boolean;
    openControls: () => void;
    openDiagnostics: () => void;
  } = $props();
  const settings = $derived(saved.settings);
  let devices = $state<Device[] | null>(null);
  let report = $state<TrainerCheck | null>(null);
  let action = $state<"scan" | "save" | "check" | null>(null);
  const locked = $derived(busy || action !== null);
  onMount(() => run(loadSettings));

  const scan = () =>
    run(async () => {
      action = "scan";
      devices = null;
      try {
        devices = await api.scan();
      } finally {
        action = null;
      }
    });

  const check = () =>
    run(async () => {
      action = "check";
      report = null;
      try {
        report = await api.checkTrainer();
      } finally {
        action = null;
      }
    });

  const use = (trainer: string | null, heartRate: string | null) =>
    run(async () => {
      action = "save";
      try {
        await api.useDevices(trainer, heartRate);
        if (settings?.trainer_name !== trainer) report = null;
        await refreshSettings();
        return "Device preferences saved.";
      } finally {
        action = null;
      }
    });
</script>

{#if settings}
  <section>
    <div class="title">
      <div>
        <h1>Devices</h1>
        <p class="muted">{fake ? "Demo mode uses simulated devices. Bluetooth is off in this app." : "Wake the trainer, put on your strap and close other cycling apps."}</p>
      </div>
      <button class="primary" disabled={locked} aria-busy={action === "scan"} onclick={scan}>
        <Glyph name="devices" size={17} /> {action === "scan" ? "Scanning…" : devices ? "Scan again" : "Scan for devices"}
      </button>
    </div>
    {#if action === "scan"}
      <p role="status">Looking for Bluetooth FTMS trainers and heart rate sensors. This takes about 10 seconds.</p>
    {:else if devices}
      <h2>Nearby devices</h2>
      {#if !devices.length}
        <p role="status">Nothing found. Allow Bluetooth access, move closer and scan again. Your trainer must advertise Bluetooth FTMS.</p>
      {/if}
      {#each devices as device, i (i)}
        {@const unnamed = !device.name.trim() || device.name === "(unnamed)"}
        {@const duplicate = devices.some((other) => other !== device && other.name === device.name && ((other.trainer && device.trainer) || (other.heart_rate && device.heart_rate)))}
        <div class="row item">
          <div class="grow">
            <strong>{device.name}</strong>
            <div class="muted">{[device.trainer && "FTMS", device.heart_rate && "Heart rate"].filter(Boolean).join(" · ")}</div>
          </div>
          {#if unnamed || duplicate}
            <span class="muted">Give this device a unique Bluetooth name, then scan again.</span>
          {:else}
            {#if device.trainer}
              {#if settings.trainer_name === device.name}
                <span class="selected"><Glyph name="select" size={16} /> Selected trainer</span>
              {:else}
                <button disabled={locked} onclick={() => use(device.name, settings!.hr_name)}>Use as trainer</button>
              {/if}
            {/if}
            {#if device.heart_rate}
              {#if settings.hr_name === device.name}
                <span class="selected"><Glyph name="select" size={16} /> Selected sensor</span>
              {:else}
                <button disabled={locked} onclick={() => use(settings!.trainer_name, device.name)}>Use for heart rate</button>
              {/if}
            {/if}
          {/if}
        </div>
      {/each}
    {:else if !fake}
      <p class="muted">Choose a Bluetooth FTMS cycling trainer and an optional heart rate sensor. The app remembers their names and connects at ride start.</p>
    {/if}
  </section>

  <section>
    <div class="row">
      <div class="grow">
        <p class="kicker">Trainer</p>
        <h2>{fake ? "Fake trainer" : settings.trainer_name ?? "KICKR BIKE (default)"}</h2>
      </div>
      {#if settings.trainer_name}
        <span class="quiet"><button disabled={locked} onclick={() => use(null, settings!.hr_name)}>Use default</button></span>
      {/if}
      <button disabled={locked} aria-busy={action === "check"} aria-describedby="check-help" onclick={check}>
        {action === "check" ? "Checking…" : report ? "Check again" : "Check compatibility"}
      </button>
    </div>
    <p class="muted" id="check-help">Check the trainer’s features and disconnect without changing resistance.</p>
    {#if report}
      <div class="result" role="status">
        <strong>{report.simulated ? "Simulated check" : "Bike data subscription successful"} · Disconnected</strong>
        <dl>
          <div><dt>Grade simulation</dt><dd>{report.mode === "read" ? "Unavailable" : "Supported"}</dd></div>
          <div><dt>ERG power control</dt><dd>{report.watts ? report.watts.join("–") + " W" : "Manual targets"}</dd></div>
          <div><dt>Wahoo buttons</dt><dd>{report.buttons ? "Detected" : "Not detected"}</dd></div>
          <div><dt>Gear display</dt><dd>{report.gears ? "Detected" : "Not detected"}</dd></div>
        </dl>
        {#if report.mode === "read"}
          <p>Read-only rides. Automatic resistance requires grade simulation, even for workouts.</p>
        {:else if report.mode === "sim"}
          <p>Resistance follows the road. Shift gears to match the power target on screen.</p>
        {/if}
        <span class="muted">Based on advertised features. Actual power readings and resistance are checked during a ride.</span>
      </div>
    {/if}
    <div class="row item">
      <div class="grow">
        <p class="kicker">Heart rate</p>
        <strong>{settings.hr_name ?? "No sensor selected"}</strong>
      </div>
      {#if settings.hr_name}
        <button disabled={locked} onclick={() => use(settings!.trainer_name, null)}>Forget sensor</button>
      {/if}
    </div>
    <div class="row item">
      <div class="grow">Setup and troubleshooting</div>
      <button onclick={openDiagnostics}>Diagnostics</button>
      <button onclick={openControls}>Configure controls <Glyph name="arrow" size={16} /></button>
    </div>
    <div class="row item">
      <div class="grow muted" id="trainer-check-help">If the pedals feel heavy, connect to the trainer, set an easy resistance and disconnect.</div>
      <button disabled={locked} aria-describedby="trainer-check-help" onclick={() => run(api.release)}>Check and release trainer</button>
    </div>
  </section>
{/if}

<style>
  .grow { flex-basis: 210px; overflow-wrap: anywhere }
  .item { padding-top: 14px; margin-top: 14px; border-top: 1px solid var(--line) }
  .kicker { margin-bottom: 2px }
  .selected, .result strong { color: var(--accent) }
  .result { background: var(--ink); padding: 16px; border-radius: 10px }
  dl { display: grid; grid-template-columns: repeat(auto-fit, minmax(132px, 1fr)); gap: 12px }
  dt { color: var(--muted); font-size: 13px }
  dd { margin: 0; font-weight: 650 }
</style>
