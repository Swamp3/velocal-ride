<script lang="ts">
  import SearchPicker from "./SearchPicker.svelte";
  import { tick } from "svelte";
  import { api, clock, km, when, type Ridden } from "./api";
  import { checkpoints, intervals, plot, type Report } from "./report";

  let { sessionId, compact = false, peers = [] }: {
    sessionId: number;
    compact?: boolean;
    peers?: Ridden[];
  } = $props();

  let report = $state.raw<Report>();
  let error = $state("");
  let retry = $state(0);
  let expanded = $state(false);
  let inspect = $state(0);
  let slider = $state<HTMLInputElement>();
  let comparison = $state<number | null>(null);
  let previous = $state.raw<Report>();
  let copyMessage = $state("");
  let preview = $state<HTMLTextAreaElement>();

  async function copyBikeReport(text: string) {
    const id = sessionId;
    try {
      await navigator.clipboard.writeText(text);
      if (id === sessionId) copyMessage = "Bike report copied.";
    } catch {
      if (id !== sessionId) return;
      preview?.focus();
      preview?.select();
      copyMessage = "Report selected. Press ⌘ C or Ctrl C to copy.";
    }
  }

  let outcome = $state("");
  const full = $derived(!compact || expanded);
  const channels = [
    { field: 2, label: "Power", unit: "W", color: "var(--accent)" },
    { field: 4, label: "Heart rate", unit: "bpm", color: "var(--hr)" },
    { field: 5, label: "Cadence", unit: "rpm", color: "var(--z1)" },
    { field: 6, label: "Speed", unit: "km/h", color: "var(--green)" },
    { field: 7, label: "Elevation", unit: "m", color: "var(--muted)" },
  ];
  const plots = $derived(!report ? [] : channels.slice(0, full ? 5 : 1)
    .map((channel) => ({ ...channel, ...plot(report!.points, channel.field) })));
  const current = $derived(report?.points[inspect]);
  const peer = $derived(peers.find((r) => r.id === comparison));
  const times = $derived(peer && previous && report ? checkpoints(report.points, previous.points) : []);
  const peak = $derived(Math.max(1, ...report?.efforts.map((w) => w ?? 0) ?? []));
  const round = (n: number | null | undefined, digits = 0) => n == null ? "—" : n.toFixed(digits);
  const delta = (a?: number | null, b?: number | null) =>
    a == null || b == null ? "—" : (a - b > 0 ? "+" : "") + Math.round(a - b);

  $effect(() => {
    const id = sessionId;
    retry;
    error = "";
    copyMessage = "";
    report = undefined;
    inspect = 0;
    comparison = null;
    expanded = false;
    let gone = false;
    api.report(id).then((value) => {
      if (!gone) report = value;
    }, (e) => {
      if (!gone) error = String(e);
    });
    return () => { gone = true; };
  });

  $effect(() => {
    const id = comparison;
    previous = undefined;
    outcome = "";
    if (id == null) return;
    let gone = false;
    api.report(id).then((value) => {
      if (!gone) previous = value;
    }, (e) => {
      if (!gone) outcome = String(e);
    });
    return () => { gone = true; };
  });

  async function jump(start: number) {
    inspect = start;
    await tick();
    slider?.focus();
    slider?.scrollIntoView({ block: "center" });
  }

  function point(event: PointerEvent) {
    const rect = (event.currentTarget as SVGSVGElement).getBoundingClientRect();
    const fraction = Math.max(0, Math.min(1, (event.clientX - rect.left) / rect.width));
    inspect = Math.round(fraction * (report!.seconds - 1));
  }
</script>

<div class="report">
  {#if error}
    <p role="alert" class="error">Couldn’t load the recording. {error}</p>
    <button onclick={() => retry++}>Retry report</button>
  {:else if !report}
    <p class="muted" role="status">Reading recorded data…</p>
  {:else if !report.seconds}
    <p role="status">No seconds were saved for this ride.</p>
  {:else}
    {@const data = report}
    <div class="title title-commands">
      <h2>Recorded ride</h2>
      {#if compact}
        <div class="row trailing-actions">
          <button aria-expanded={expanded} onclick={() => (expanded = !expanded)}>{expanded ? "Hide details" : "Details"}</button>
        </div>
      {/if}
    </div>
    {#if data.bike_report}
      {@const summary = data.bike_report}
      <details class="bike">
        <summary>Bike report · gears and resistance checks</summary>
        <p class="muted">Includes weight and trainer settings. Review before sharing. Release status reflects the trainer’s response, not pedal feel.</p>
        <textarea bind:this={preview} aria-label="Bike report" readonly rows="9" value={summary}></textarea>
        <div class="row"><button onclick={() => copyBikeReport(summary)}>Copy bike report</button>
          <span role="status">{copyMessage}</span>
        </div>
      </details>
    {/if}
    {#if data.recording}<p role="status" class="warning">Interrupted ride · This recording may be incomplete.</p>{/if}
    {#if compact}
      <p class="muted">Only saved seconds count here. Pauses, unsaved samples and the climb before the first sample can change the live totals.</p>
    {/if}
    <dl class="stats">
      {#if full}
        <div><dt>Recorded time</dt><dd>{clock(data.seconds)}</dd></div>
        <div><dt>Distance</dt><dd>{km(data.distance_m)} <small>km</small></dd></div>
        <div><dt>Ascent</dt><dd>{round(data.ascent_m)} <small>m</small></dd></div>
      {/if}
      <div><dt>Work</dt><dd>{round(data.work_kj, 1)} <small>kJ</small></dd></div>
      {#each [
        ["Power", data.avg_power_w, data.peak_power_w, "W"],
        ["Speed", data.avg_speed_kmh, data.peak_speed_kmh, "km/h"],
        ["Cadence", data.avg_cadence_rpm, data.peak_cadence_rpm, "rpm"],
        ["Heart rate", data.avg_hr_bpm, data.peak_hr_bpm, "bpm"],
      ] as [name, average, maximum, unit]}
        <div>
          <dt>{name}</dt>
          <dd>{average == null ? "—" : round(Number(average), name === "Speed" ? 1 : 0)} <small>{unit} avg</small></dd>
          <div class="muted">{maximum == null ? "No reading" : round(Number(maximum), name === "Speed" ? 1 : 0) + " peak"}</div>
        </div>
      {/each}
    </dl>
    {#if current}
      {#if full}
        <div class="row cursor">
          <strong>{clock(inspect + 1)}</strong>
          <input bind:this={slider} type="range" min="0" max={data.seconds - 1} step="1" bind:value={inspect}
            aria-label="Inspect recorded second" aria-valuetext={clock(inspect + 1)} />
          <span>{km(current[1])} km</span>
        </div>
      {/if}
      <div class="plots">
        {#each plots as chart (chart.field)}
          <div class="channel">
            <div>
              <strong>{chart.label}</strong>
              {#if full}<div>{round(current[chart.field], chart.field === 6 ? 1 : 0)} {chart.unit}</div>{/if}
              {#if chart.target}<div class="target">Target {full ? round(current[3]) + " W" : ""}</div>{/if}
            </div>
            {#if chart.path}
              <svg viewBox="0 0 800 60" preserveAspectRatio="none" role="img" aria-label="{chart.label} by recorded second"
                onpointermove={point} onpointerdown={point}>
                <path d={chart.path} stroke={chart.color} />
                {#if chart.target}<path d={chart.target} stroke="var(--z4)" stroke-dasharray="4 3" />{/if}
                {#if full}
                  {@const x = inspect * 800 / Math.max(1, data.seconds - 1)}
                  <line x1={x} x2={x} y1="0" y2="60" stroke="currentColor" />
                {/if}
              </svg>
            {:else}
              <span class="muted">No readings</span>
            {/if}
          </div>
        {/each}
      </div>
    {/if}
    {#if full}
      <p class="muted">Move over the charts or use the slider’s arrow keys. Gaps mark pauses or missing readings. Cadence missing for {clock(data.missing_cadence)}.</p>
      <h3>Best sustained power</h3>
      <div class="efforts">
        {#each data.efforts as watts, i}
          <span>{["5 sec", "1 min", "5 min", "20 min"][i]}</span>
          <div class="track"><div style:width="{100 * (watts ?? 0) / peak}%"></div></div>
          <span>{watts == null ? "—" : round(watts) + " W"}</span>
        {/each}
      </div>
      <p class="muted">Each effort needs uninterrupted recorded seconds.</p>
      <h3>Time in zones</h3>
      <p class="muted">{data.estimated_zones ? "Estimated using today’s profile" : "At ride start"} · FTP {data.ftp_w} W · Heart rate thresholds {data.hr_thresholds.join(" / ")} bpm</p>
      <div class="zones-grid">
        {#each [data.power_zones, data.hr_zones] as zones, kind}
          <div>
            <strong>{kind ? "Heart rate" : "Power"}</strong>
            <div class="efforts">
              {#each zones as seconds, i}
                <span>Z{i + 1}</span>
                <div class="track"><div style:background="var(--z{i+1})" style:width="{100 * seconds / data.seconds}%"></div></div>
                <span>{clock(seconds)}</span>
              {/each}
            </div>
            {#if kind}<p class="muted">No reading · {clock(data.missing_hr)}</p>{/if}
          </div>
        {/each}
      </div>
      <h3>Recorded laps</h3>
      <table>
        <thead><tr><th>Lap</th><th>Time</th><th>km</th><th>Avg W</th><th>Target W</th><th>Avg rpm</th></tr></thead>
        <tbody>
          {#each data.laps as lap}
            <tr>
              <td><button onclick={() => jump(lap.start)} aria-label="Inspect lap {lap.lap + 1}">{lap.lap + 1}</button></td>
              <td>{clock(lap.seconds)}</td><td>{km(lap.distance_m)}</td><td>{round(lap.power)}</td>
              <td>{round(lap.target)}</td><td>{round(lap.cadence)}</td>
            </tr>
          {/each}
        </tbody>
      </table>
      {#if peers.length}
        <h3>Compare this route</h3>
        <div class="row">
          <SearchPicker title="Compare with another ride on this route"
            trigger={peer ? when(peer.start_unix) : "Select a ride"} items={peers}
            name={ride => when(ride.start_unix)} detail={ride => `${km(ride.distance_m)} km · ${clock(ride.seconds)}`}
            pick={ride => (comparison = ride.id)} />
          {#if peer}<button onclick={() => (comparison = null)}>Clear comparison</button>{/if}
        </div>
        {#if times.length}
          <p class="muted">Recorded time to each distance, up to the shorter ride. A negative difference means you were faster.</p>
          <table>
            <thead><tr><th>Distance</th><th>This ride</th><th>Other ride</th><th>Difference</th></tr></thead>
            <tbody>
              {#each times as row}
                <tr><td>{km(row.metres)} km</td><td>{clock(Math.round(row.current))}</td>
                  <td>{clock(Math.round(row.other))}</td><td>{delta(row.current, row.other)} s</td></tr>
              {/each}
            </tbody>
          </table>
        {:else if peer && previous}
          <p>No shared distance recorded.</p>
        {/if}
      {/if}
      {#if comparison != null}
        {#if outcome}
          <p class="error" role="alert">{outcome}</p><button onclick={() => (comparison = null)}>Clear comparison</button>
        {:else if !previous}
          <p role="status">Loading comparison…</p>
        {/if}
      {/if}
      {#each data.workouts as attempt}
        {@const compared = attempt.previous_id != null && comparison === attempt.previous_id && previous}
        <h3>{attempt.name}</h3>
        {#if attempt.previous_id != null}
          <button onclick={() => (comparison = attempt.previous_id)}>Compare previous attempt</button>
        {:else}
          <p class="muted">First recorded attempt</p>
        {/if}
        <p class="muted">Block averages{compared ? " · Changes from the previous attempt appear in parentheses. A dash means no matching reading." : ""}</p>
        <table>
          <thead><tr><th>Block</th><th>Recorded / planned</th><th>Target W</th><th>Actual W</th><th>rpm</th></tr></thead>
          <tbody>
            {#each intervals(attempt, data.laps, compared || undefined) as row, i}
              <tr>
                <td>{i+1}</td>
                <td>{clock(row.lap?.seconds ?? 0)} / {clock(row.seconds)}
                  {#if row.status !== "Complete"}<div class="muted">{row.status}</div>{/if}
                  {#if row.previous && row.previous.seconds < row.seconds}<div class="muted">Previous {clock(row.previous.seconds)}</div>{/if}
                </td>
                {#each ["target", "power", "cadence"] as field}
                  {@const key = field as "target" | "power" | "cadence"}
                  <td>{round(row.lap?.[key])} {#if compared}<span class="muted">({delta(row.lap?.[key], row.previous?.[key])})</span>{/if}</td>
                {/each}
              </tr>
            {/each}
          </tbody>
        </table>
      {/each}
    {/if}
  {/if}
</div>

<style>
  .bike { margin: 0.75rem 0; min-width: 0; }
  .bike summary { cursor: pointer; padding: 0.6rem 0; font-weight: 600; }
  .bike textarea { box-sizing: border-box; width: 100%; margin-bottom: 0.6rem; resize: vertical; font: 0.85rem/1.6 monospace; background: transparent; color: inherit; }
  .report {
    margin-top: 20px;
    overflow-wrap: anywhere;
  }

  h3 {
    margin: 28px 0 12px;
  }

  .stats {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(138px, 1fr));
    gap: 18px 12px;
    margin: 20px 0;
  }

  dd {
    font-size: 21px;
    font-weight: 650;
    line-height: 1.5;
  }

  .plots {
    border-block: 1px solid var(--line);
  }

  .channel {
    display: grid;
    grid-template-columns: 118px minmax(0, 1fr);
    min-height: 64px;
    align-items: center;
    font-size: 13px;
    padding-block: 5px;
  }

  .channel + .channel {
    border-top: 1px solid var(--line);
  }

  .channel svg {
    display: block;
    cursor: crosshair;
    width: 100%;
    height: 60px;
  }

  path, line {
    fill: none;
    vector-effect: non-scaling-stroke;
    stroke-linecap: round;
    stroke-width: 1.6;
  }

  .cursor input {
    min-width: 0;
    flex: 1;
    cursor: pointer;
  }

  .warning, .target {
    color: var(--z4);
  }

  .zones-grid {
    display: grid;
    grid-template-columns: 1fr 1fr;
    gap: 36px;
  }

  .efforts {
    margin-top: 12px;
    display: grid;
    grid-template-columns: auto 1fr auto;
    align-items: center;
    gap: 6px 12px;
  }

  .track {
    background: var(--raised);
    height: 8px;
  }

  .track div {
    height: 100%;
    background: var(--accent);
  }

  th, td {
    padding-right: 6px;
  }
</style>
