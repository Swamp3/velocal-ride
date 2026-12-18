<script lang="ts">
  import { onMount, tick } from "svelte";
  import { api, clock, km, when, type Ridden } from "./api";
  import Export from "./Export.svelte";

  import { weeks } from "./report";
  import ReportView from "./ReportView.svelte";

  let { run }: { run: (action: () => Promise<unknown>, label?: string) => void } = $props();
  let rides = $state<Ridden[] | null>(null);
  let failed = $state(false);
  let query = $state("");
  const filter = $derived(query.trim().toLowerCase());
  const shown = $derived((rides ?? []).filter((ride) =>
    !filter || ride.route_name.toLowerCase().includes(filter) || ride.workouts.toLowerCase().includes(filter),
  ));
  const seconds = $derived(shown.reduce((sum, ride) => sum + ride.seconds, 0));
  const distance = $derived(shown.reduce((sum, ride) => sum + ride.distance_m, 0));

  const weekly = $derived(weeks(shown));
  const maxWork = $derived(weekly.reduce((max, w) => Math.max(max, w.work), 1));
  let records = $state<Awaited<ReturnType<typeof api.records>>>();
  let calculating = $state(false);
  function showRecords() {
    if (records || calculating) return;
    calculating = true;
    run(async () => {
      try { records = await api.records(); }
      finally { calculating = false; }
    });
  }
  let allWeeks = $state(false);
  let selected = $state<Ridden>();
  let listScroll = 0;
  let opener: HTMLElement;
  let detailsHeading = $state<HTMLHeadingElement>();

  async function details(ride: Ridden, button: HTMLElement) {
    listScroll = window.scrollY;
    opener = button;
    selected = ride;
    window.scrollTo(0, 0);
    await tick();
    if (selected?.id === ride.id) detailsHeading?.focus({ preventScroll: true });
  }

  async function back() {
    selected = undefined;
    await tick();
    opener.focus({ preventScroll: true });
    window.scrollTo(0, listScroll);
  }

  const load = () => run(async () => {
    failed = false;
    try {
      rides = await api.history();
    } catch (error) {
      failed = true;
      throw error;
    }
  });
  onMount(load);
</script>

{#if selected}
  {@const ride = selected}
  <section>
    <div class="title title-commands">
      <div>
        <h1 bind:this={detailsHeading} tabindex="-1">{ride.route_name}</h1>
        <p class="muted">{when(ride.start_unix)} {ride.workouts}</p>
      </div>
      <div class="row trailing-actions" role="group" aria-label="Ride details actions">
        <Export sessionId={ride.id} {run} />
        <button class="primary" onclick={back}>Back to History</button>
      </div>
    </div>
    <ReportView sessionId={ride.id} peers={(rides ?? []).filter((r) =>
      r.id !== ride.id && ride.route_id !== null && ride.route_id === r.route_id)} />
  </section>
{/if}
<section hidden={selected !== undefined}>
  <div class="title">
    <h1>History</h1>
    {#if rides?.length}
      <div class="row">
        <input type="search" aria-label="Search by route or workout" placeholder="Find a route or workout" bind:value={query} />
        {#if query}<button onclick={() => (query = "")}>Clear</button>{/if}
      </div>
    {/if}
  </div>
  {#if failed}
    <button onclick={load}>Retry loading rides</button>
  {:else if rides === null}
    <p class="muted" role="status">Loading rides…</p>
  {:else if !rides.length}
    <div class="empty">
      <h2>No recorded rides yet</h2>
      <p class="muted">Start a ride in Routes or Free ride. Your distance, time and power will appear here, along with a FIT file you can export.</p>
    </div>
  {:else if !shown.length}
    <p class="muted" role="status">No rides match your search. Try another route or workout.</p>
  {:else}
    <dl aria-live="polite">
      <div><dt>{filter ? "Matching rides" : "All rides"}</dt><dd>{shown.length}</dd></div>
      <div><dt>Distance</dt><dd>{km(distance)} <small>km</small></dd></div>
      <div><dt>Recorded time</dt><dd>{clock(seconds)}</dd></div>
    </dl>
    <details ontoggle={(e) => { if (e.currentTarget.open) showRecords(); }}>
      <summary>All-time power records</summary>
      {#if calculating}
        <p role="status">Checking uninterrupted efforts…</p>
      {:else if records}
        <div class="records">
          {#each records as best, i}
            {@const source = rides.find((r) => r.id === best?.[0])}
            <div>
              <span class="muted">{["5 seconds","1 minute","5 minutes","20 minutes"][i]}</span>
              <strong>{best ? best[1].toFixed(0) + " W" : "—"}</strong>
              {#if source}
                <button title={source.route_name} onclick={(event) => details(source, event.currentTarget)}>{new Date(source.start_unix * 1000).toLocaleDateString()}</button>
              {/if}
            </div>
          {/each}
        </div>
      {:else}
        <button onclick={showRecords}>Retry</button>
      {/if}
    </details>
    <div class="weekly">
      <div class="title">
        <h2>Training by week</h2>
        {#if weekly.length > 4}
          <button onclick={() => (allWeeks = !allWeeks)}>{allWeeks ? "Show fewer" : "Show all weeks"}</button>
        {/if}
      </div>
      {#each weekly.slice(0, allWeeks ? undefined : 4) as week}
        <div class="week">
          <span>From {new Date(week.monday).toLocaleDateString(undefined, {dateStyle:"medium"})}</span>
          <span class="track"><span style:width="{100 * week.work / maxWork}%"></span></span>
          <strong>{week.work.toFixed(1)} kJ</strong>
          <span>{km(week.metres)} km</span>
          <span>{clock(week.seconds)}</span>
        </div>
      {/each}
    </div>
    <table>
      <thead>
        <tr>
          <th>Ride</th><th class="number">Time</th><th class="number">Distance</th>
          <th class="number">Avg power</th><th></th>
        </tr>
      </thead>
      <tbody>
        {#each shown as ride (ride.id)}
          <tr>
            <td>
              <strong>{ride.route_name}</strong>
              {#if ride.workouts}<div>{ride.workouts}</div>{/if}
              <div class="muted">{when(ride.start_unix)}</div>
            </td>
            <td class="number">{clock(ride.seconds)}</td>
            <td class="number">{km(ride.distance_m)} km</td>
            <td class="number">{ride.avg_power_w.toFixed(0)} W</td>
            <td class="actions quiet">
              <button onclick={(event) => details(ride, event.currentTarget)}>Details</button>
              <Export sessionId={ride.id} {run} />
            </td>
          </tr>
        {/each}
      </tbody>
    </table>
  {/if}
</section>

<style>
  details { margin: 18px 0 }
  summary { cursor: pointer; font-weight: 650 }
  .records { display: grid; grid-template-columns: repeat(4,1fr); margin-top: 16px }
  .records strong { display: block; font-size: 21px; margin: 6px 0 12px; color: var(--accent) }
  section[hidden] {
    display: none;
  }

  h1, .row {
    overflow-wrap: anywhere;
  }

  .weekly {
    margin: 20px 0;
  }

  .week {
    display: grid;
    grid-template-columns: minmax(128px, 1fr) 2fr 92px 96px 70px;
    gap: 12px;
    align-items: center;
    text-align: right;
    margin-top: 8px;
    font-size: 13px;
  }

  .week > :first-child {
    text-align: left;
  }

  .track {
    background: var(--raised);
    height: 8px;
  }

  .track span {
    display: block;
    height: 100%;
    background: var(--accent);
  }

  .empty {
    text-align: center;
    max-width: 52ch;
    margin: 3rem auto;
  }

  input {
    width: 240px;
  }

  dl {
    display: flex;
    gap: clamp(32px, 6vw, 88px);
    padding-block: 12px 24px;
    border-bottom: 1px solid var(--line);
  }

  dd {
    font-size: 26px;
    font-weight: 650;
    line-height: 1.4;
    letter-spacing: -0.02em;
  }

  td:first-child,
  .actions {
    overflow-wrap: anywhere;
  }

  .actions {
    width: 35%;
    min-width: 140px;
  }

  .actions :global(button) {
    white-space: nowrap;
  }

  td .muted {
    font-size: 12px;
  }
</style>
