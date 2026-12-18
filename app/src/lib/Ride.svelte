<script lang="ts">
  import { onMount, tick, untrack } from "svelte";
  import { api, clock, km, short, type Block, type Geometry, type Junction, type State } from "./api";
  import Blocks from "./Blocks.svelte";
  import Confirm from "./Confirm.svelte";
  import { altitudeAt, between } from "./climb";
  import Elevation from "./Elevation.svelte";
  import Export from "./Export.svelte";
  import Glyph from "./Glyph.svelte";
  import Icon from "./Icon.svelte";
  import { collapse, wayColumns, wayLabel } from "./junctions";
  import {
    confirm,
    expand,
    highlights,
    initial,
    nextJunction,
    nextOption,
    pad,
    preview,
    prevJunction,
    prevOption,
    reconcile,
    unpreview,
    type Outcome,
  } from "./selection";
  import Legend from "./Legend.svelte";
  import ReportView from "./ReportView.svelte";
  import { buttonReader, readLayout, shortcuts } from "./controls";
  import RouteMap from "./RouteMap.svelte";
  import { loadSettings, saved } from "./settings.svelte";
  import WorkoutPicker from "./WorkoutPicker.svelte";
  import { turnLabel, turns } from "./turns";

  let { ride, run }: { ride: State; run: (action: () => Promise<unknown>) => void } = $props();
  // Raw: a long route's line has tens of thousands of points.
  let geometry = $state.raw<Geometry | null>(null);
  // The bottom panel's height, so the map keeps the rider above it.
  let bottom = $state(0);
  let road = $state("");
  // The rider's Esri key, read before the map is built. Undefined while loading.
  const esriKey = $derived(saved.settings ? saved.settings.esri_key : undefined);
  onMount(() => run(loadSettings));

  // Each poll replaces ride. Only a new session should reload the report.
  const sessionId = $derived(ride.session_id);

  // Fetched once per route, also after a reload. A free ride's road is fetched
  // again each time it grows, until it is saved as a route.
  const routeId = $derived(ride.route_id);
  const grown = $derived(ride.free_ride ? ride.length_m : 0);
  $effect(() => {
    const id = routeId;
    grown;
    if (id !== null) run(async () => (geometry = await api.geometry(id)));
    else if (ride.free_ride) run(async () => (geometry = await api.freeGeometry()));
  });

  // What the card has selected. Every input goes through the actions of selection.ts; the choices
  // they make are sent to Rust, which checks them.
  let sel = $state.raw(initial);
  // Final choices are not shown: the card lists the junctions still open.
  const rows = $derived(ride.junctions.filter((row) => !row.locked));
  $effect(() => {
    sel = reconcile(rows, sel);
  });
  function apply({ selection, choose }: Outcome) {
    sel = selection;
    if (choose) run(() => api.chooseWay(choose.node, choose.way));
  }
  const view = $derived(collapse(rows, sel.cursor, sel.expanded));
  const cursorRow = $derived(rows.find((row) => row.node === sel.cursor));
  function keys(event: KeyboardEvent) {
    // A dialog is open: the keys belong to it, and the route stays as it is.
    if (ending || confirming || picking) return;
    if (event.ctrlKey || event.metaKey || event.altKey || event.defaultPrevented ||
        event.target instanceof HTMLInputElement || event.target instanceof HTMLSelectElement) return;
    const key = event.key.toLowerCase();
    if (ride.phase === "riding" && Object.hasOwn(shortcuts, key)) {
      event.preventDefault();
      if (!event.repeat) rideMap?.control(shortcuts[key]);
      return;
    }
    // ERG on: "-" and "+" step the held watts by 5 W.
    const step = ({ "-": -1, "+": 1, "=": 1 } as Record<string, number>)[event.key];
    if (holding && step) {
      event.preventDefault();
      run(() => api.stepHold(step));
      return;
    }
    if (!ride.free_ride) return;
    const moves: Record<string, (rows: Junction[], s: typeof sel) => Outcome> = {
      ArrowUp: prevJunction,
      ArrowDown: nextJunction,
      ArrowLeft: prevOption,
      ArrowRight: nextOption,
    };
    if (moves[event.key]) {
      event.preventDefault();
      apply(moves[event.key](rows, sel));
    }
  }
  let rideMap = $state<ReturnType<typeof RouteMap>>();
  const readButtons = untrack(() => buttonReader(Math.max(0, ...ride.pad.map((p) => p.seq)), readLayout()));
  $effect(() => {
    const active = ride.phase === "riding" && !ending && !confirming && !picking;
    const pending = readButtons(ride.pad, active, ride.free_ride);
    untrack(() => {
      for (const action of pending) {
        if (action === "prevOption" || action === "nextOption") {
          if (rows.length) apply(pad(rows, sel, action));
        } else rideMap?.control(action);
      }
    });
  });

  // A workout was started, in this ride or at its start. `working`: it still runs.
  const workout = $derived(ride.workout_id !== null);
  const working = $derived(workout && !ride.workout_done);
  // One ERG target instead of a workout.
  const target = $derived(ride.target_free !== null);
  let blocks = $state.raw<Block[]>([]);
  const workoutId = $derived(ride.workout_id);
  $effect(() => {
    const id = workoutId;
    if (id !== null) run(async () => (blocks = await api.workoutBlocks(id)));
  });
  const running = $derived(blocks[ride.block]);
  const following = $derived(blocks[ride.block + 1]);
  const total = $derived(blocks.reduce((sum, block) => sum + block.seconds, 0));
  // The workout clock: whole blocks done, and the part of the running one.
  const at = $derived(
    blocks.slice(0, ride.block).reduce((sum, block) => sum + block.seconds, 0) +
      (running ? running.seconds - ride.block_left_s : 0),
  );

  // Starting a workout: only while riding or paused, and not in an ERG target ride.
  const mayStart = $derived(!working && !target && (ride.phase === "riding" || ride.phase === "paused"));
  let picking = $state(false);
  $effect(() => {
    if (!mayStart) picking = false;
  });
  // ERG outside a workout: on at the rider's 3 s power, "-" and "+" step it, off returns to the
  // grade through a flat write. Not in an ERG target ride, and held off while a workout runs.
  const holding = $derived(ride.hold_w !== null);
  const mayHold = $derived(ride.holds_watts && !target && (ride.phase === "riding" || ride.phase === "paused"));
  const stepHold = (event: MouseEvent, sign: number) => run(() => api.stepHold(sign * (event.shiftKey ? 2 : 1)));

  // "Workout done" or "Route finished" goes by itself after 8 s, or on a click. Keyed by both
  // ends, so a route that finishes after the workout is told again.
  const doneKey = $derived(
    ride.workout_done || (ride.route_done && !ride.free_ride) ? `${ride.workout_done} ${ride.route_done}` : "",
  );
  let dismissed = $state("");
  $effect(() => {
    const key = doneKey;
    if (!key) {
      dismissed = "";
      return;
    }
    const timer = setTimeout(() => (dismissed = key), 8000);
    return () => clearTimeout(timer);
  });

  // Room the side panels take from the map, so the rider stays in the free strip between them.
  let leftWidth = $state(0);
  let cardWidth = $state(0);
  let innerHeight = $state(900);

  // "End workout" asks first; the question goes when the workout ends.
  let ending = $state(false);
  $effect(() => {
    if (!working) ending = false;
  });

  // "Stop" asks first; pausing does not. Nothing is sent until "Stop ride". `stopping`
  // holds the buttons from the click until Rust reports the release (or the stop failed).
  let confirming = $state(false);
  let stopping = $state(false);
  let stopButton = $state<HTMLButtonElement>();
  async function cancelStop() {
    confirming = false;
    await tick();
    // In WebKit a pointer click need not focus its button before opening the dialog.
    if (!confirming) stopButton?.focus({ preventScroll: true });
  }
  $effect(() => {
    if (!["riding", "paused", "reconnecting"].includes(ride.phase)) confirming = stopping = false;
  });
  function stop() {
    stopping = true;
    run(async () => {
      try {
        await api.stop();
      } catch (e) {
        stopping = confirming = false;
        throw e;
      }
    });
  }

  const finished = $derived(ride.phase === "finished");
  let summaryHeading = $state<HTMLHeadingElement>();
  $effect(() => {
    const heading = summaryHeading;
    // The summary replaces the Stop dialog. Focus the new heading once, not on each trainer poll.
    if (heading) void tick().then(() => {
      if (summaryHeading === heading) heading.focus();
    });
  });
  const status = $derived(
    {
      idle: "",
      working: "Working",
      connecting: "Connecting to the trainer",
      riding: ride.waiting ? "Waiting: pedal to carry on" : "Riding",
      paused: "Paused",
      reconnecting: "Reconnecting",
      releasing: "Releasing the resistance",
      finished: "Ride over",
    }[ride.phase],
  );
  // The title chip shows the first word and reads out the rest.
  const word = $derived(status.split(/[ :]/)[0]);
  const linked = $derived(["riding", "paused", "releasing"].includes(ride.phase));

  const zones = ["Active recovery", "Endurance", "Tempo", "Threshold", "VO2max", "Anaerobic", "Neuromuscular"];
  // Not pedalling lights nothing.
  const zone = $derived(ride.power_3s_w > 0 ? ride.power_zone : 0);
  const zoneName = $derived(zone ? `Zone ${zone} / ${zones[zone - 1]}` : "");

  // The last minute of cadence, one value per recorded second.
  let cadence = $state.raw<number[]>([]);
  const second = $derived(ride.elapsed_s);
  $effect(() => {
    second;
    untrack(() => {
      if (ride.cadence_rpm !== null) cadence = [...cadence, ride.cadence_rpm].slice(-60);
    });
  });

  // Only map position wraps. Distance, elapsed time and workouts stay cumulative.
  const laps = $derived(ride.repeating && ride.length_m > 0 ? Math.floor(ride.distance_m / ride.length_m) : 0);
  const position = $derived(ride.distance_m - laps * ride.length_m);
  const length = $derived(geometry?.elevation.at(-1)?.[0] ?? 0);
  // The road from 100 m behind to 400 m ahead.
  const slope = $derived.by(() => {
    if (!geometry) return null;
    const at = Math.min(position, length);
    return {
      points: between(geometry.elevation, at - 100, at + 400),
      dot: [at, altitudeAt(geometry.elevation, at)] as [number, number],
    };
  });

  const found = $derived(geometry ? turns(geometry.line, length) : []);
  const next = $derived(ride.route_done ? undefined : found.find((turn) => turn.at > position));
  const away = $derived(next ? next.at - position : Infinity);
  const near = $derived(away <= 1000);
  const shortWorkout = $derived(innerHeight < 760 && (working || target));
</script>

<!-- A line over its own range, at least `least` high. -->
<svelte:window onkeydown={keys} bind:innerHeight />

{#snippet spark(points: [number, number][], least: number, dot?: [number, number])}
  {@const low = Math.min(...points.map((p) => p[1]))}
  {@const span = Math.max(Math.max(...points.map((p) => p[1])) - low, least)}
  {@const wide = points[points.length - 1][0] - points[0][0] || 1}
  {@const place = ([x, y]: [number, number]) => `${((x - points[0][0]) / wide) * 90 + 5} ${20 - ((y - low) / span) * 16}`}
  <svg class="spark" viewBox="0 0 100 24" preserveAspectRatio="none" aria-hidden="true">
    <path d="M{points.map(place).join('L')}" />
    {#if dot}<path class="dot" d="M{place(dot)}h0" />{/if}
  </svg>
{/snippet}

{#snippet chip(icon: "bluetooth" | "heart", on: boolean, label: string)}
  <span class:on role="img" aria-label={label} title={label}>
    <Icon name={icon} /><Icon name={on ? "check" : "dash"} />
  </span>
{/snippet}

{#snippet rideTitle()}
  <div class="panel title-chip">
    <h1>{ride.route_name} • {working ? "Workout" : target ? "ERG target" : ride.free_ride ? "Free ride" : "Route"}</h1>
    <p>
      {#if ride.repeating}<strong>Lap {laps + 1}</strong>{/if}
      <span><Icon name="clock" /> {clock(ride.elapsed_s)}</span>
      <span><Icon name="distance" /> {km(ride.distance_m)} km</span>
      <span><Icon name="ascent" /> +{ride.ascent_m.toFixed(0)} m</span>
      <strong role="status">{word}<span class="sr">{status.slice(word.length)}</span></strong>
      {#if ride.fake}<span class="badge">Fake trainer</span>{/if}
    </p>
  </div>
{/snippet}

{#if finished}
  <section class="ride-summary">
    <div class="title title-commands">
      <div>
        <h1 bind:this={summaryHeading} tabindex="-1">{ride.route_name}</h1>
        <p class="muted" role="status">{status}{ride.message ? `. ${ride.message}` : ""}</p>
        {#if ride.fake}<p><span class="badge">Fake trainer</span></p>{/if}
      </div>
      <div class="row trailing-actions" role="group" aria-label="Ride summary actions">
        {#if sessionId !== null}<Export {sessionId} {run} />{/if}
        <button class:primary={ride.release_ok} onclick={() => run(api.close)}>Done</button>
        {#if !ride.release_ok}
          <button class="primary" onclick={() => run(api.release)}>Release resistance</button>
        {/if}
      </div>
    </div>
    {#if ride.warning}<p class="error">{ride.warning}</p>{/if}
    {#if ride.link_losses > 0}
      <p class="muted">Lost the connection to the trainer {ride.link_losses} {ride.link_losses === 1 ? "time" : "times"}.</p>
    {/if}
    {#if ride.release_ok}
      <p class="muted">The trainer was released.</p>
    {:else}
      <pre class="error">{ride.fallbacks}</pre>
    {/if}
    <dl class="summary">
      {#if ride.repeating}<div><dt>Full laps</dt><dd>{laps}</dd></div>{/if}
      <div><dt>Distance</dt><dd>{km(ride.distance_m)} <small>km</small></dd></div>
      <div><dt>Time</dt><dd>{clock(ride.elapsed_s)}</dd></div>
      <div><dt>Avg power</dt><dd>{ride.avg_power_w.toFixed(0)} <small>W</small></dd></div>
      {#if ride.route_id !== null}<div><dt>Ascent</dt><dd>{ride.ascent_m.toFixed(0)} <small>m</small></dd></div>{/if}
    </dl>
    {#if blocks.length > 0}<Blocks {blocks} at={ride.block < ride.blocks ? at : undefined} />{/if}
    {#if geometry}
      <!-- A finished route shows in full colour; a ride stopped early shows how far it got. -->
      <Elevation points={geometry.elevation} distance={ride.distance_m < ride.length_m ? ride.distance_m : undefined} />
      <Legend />
    {/if}
    {#if sessionId !== null}
      <ReportView {sessionId} compact />
    {/if}
  </section>
{:else}
  <div class="stage" class:short-workout={shortWorkout} style="--bottom: {bottom}px">
    <div class="left">
      {#if !shortWorkout}{@render rideTitle()}{/if}

      <!-- Compact in a low window, or a short one with a workout card or the ERG buttons. -->
      <dl class="panel metrics" bind:clientWidth={leftWidth} class:compact={innerHeight < 700 || ((working || target || holding) && innerHeight < 960)}>
        <div>
          <dt>
            <Icon name="bolt" /> Power
            {#if mayHold}
              <button
                class="erg"
                aria-pressed={holding}
                disabled={working || !linked}
                title={working ? "Not during a workout" : holding ? "Back to the road's grade" : "Hold your current power"}
                onclick={() => run(() => api.holdWatts(!holding))}>ERG{holding ? ` ${ride.hold_w} W` : ""}</button
              >
            {/if}
          </dt>
          <dd class="power" class:held={holding} class:long={ride.power_3s_w >= 1000}>{ride.power_3s_w} <small>W</small></dd>
          {#if holding}
            <!-- Steps, never watts: Rust keeps the range. -->
            <dd class="hold">
              <button aria-label="Raise held power by 5 W" title="+ key. Shift-click: 10 W" disabled={!linked} onclick={(e) => stepHold(e, 1)}>+</button>
              <button aria-label="Lower held power by 5 W" title="− key. Shift-click: 10 W" disabled={!linked} onclick={(e) => stepHold(e, -1)}>−</button>
            </dd>
          {/if}
          <dd class="muted">avg {ride.avg_power_w.toFixed(0)} W</dd>
          <dd class="zones" aria-hidden="true">
            {#each zones as name, i (name)}<i class={i < zone ? `zone-${i + 1}` : ""}></i>{/each}
          </dd>
          <!-- The text names the zone; the colours only repeat it. -->
          <dd class="zone-name" title={zoneName || undefined}>{zoneName || " "}</dd>
        </div>
        <div>
          <dt><Icon name="cadence" /> Cadence</dt>
          <dd>{ride.cadence_rpm?.toFixed(0) ?? "-"} <small>rpm</small></dd>
          <dd>{#if ride.cadence_rpm !== null && cadence.length > 1}{@render spark(cadence.map((v, i) => [i, v]), 10)}{/if}</dd>
        </div>
        <div>
          <dt>
            <Icon name="heart" />
            {#if shortWorkout && innerHeight <= 660 && ride.hr_zone !== null}
              <span title="Heart rate zone {ride.hr_zone}">HR · Z{ride.hr_zone}</span>
            {:else}
              Heart rate
            {/if}
          </dt>
          <dd>{ride.hr_bpm ?? "-"} <small>bpm</small></dd>
          <dd class="heart">
            <Icon name="heart" />
            {#if ride.hr_zone !== null}<small>Zone {ride.hr_zone}</small>{/if}
          </dd>
        </div>
        <div>
          <dt><Icon name="speed" /> Speed</dt>
          <dd>{ride.speed_kmh.toFixed(1)} <small>km/h</small></dd>
        </div>
        <div>
          <dt><Icon name="gradient" /> Gradient</dt>
          <dd>{ride.grade_pct > 0 ? "+" : ""}{ride.grade_pct.toFixed(1)}<small>%</small></dd>
          <dd>{#if slope}{@render spark(slope.points, 5, slope.dot)}{/if}</dd>
        </div>
      </dl>

      {#if working && running}
        <div class="panel work" role="group" aria-label="Workout step">
          <p class="muted">Step {ride.block + 1} of {ride.blocks}</p>
          <p class="figures">
            <span class="target">{running.from_w === null ? "Grade" : `${ride.target_w ?? "-"} W`}</span>
            <span class="time">{short(ride.block_left_s)}</span>
          </p>
          <div
            class="progress"
            role="progressbar"
            aria-label="Step done"
            aria-valuemin={0}
            aria-valuemax={running.seconds}
            aria-valuenow={running.seconds - ride.block_left_s}
          >
            <i style="width: {(100 * (running.seconds - ride.block_left_s)) / Math.max(running.seconds, 1)}%"></i>
          </div>
          <p class="next" class:eased={ride.eased} role="status">
            {#if ride.eased}
              Eased: pedal faster
            {:else if !following}
              Last step
            {:else if following.from_w === null}
              Next {short(following.seconds)} on the grade
            {:else}
              Next {short(following.seconds)}
              {following.from_w === following.to_w ? "at" : "from"} {ride.next_w ?? following.from_w} W
            {/if}
          </p>
          <div class="row">
            <button
              aria-label="Lower intensity"
              disabled={!linked || ride.intensity_pct <= 50}
              onclick={() => run(() => api.setIntensity(ride.intensity_pct - 5))}>−</button
            >
            <span class="grow">{ride.intensity_pct} %</span>
            <button
              aria-label="Raise intensity"
              disabled={!linked || ride.intensity_pct >= 150}
              onclick={() => run(() => api.setIntensity(ride.intensity_pct + 5))}>+</button
            >
          </div>
          <div class="row">
            <button class="grow" disabled={!linked} onclick={() => run(() => api.skipBlock(ride.block))}>Skip step</button>
            <button class="grow" aria-label="End workout" disabled={!linked} onclick={() => (ending = true)}>End</button>
          </div>
        </div>
      {:else if target}
        <div class="panel work" role="group" aria-label="ERG target">
          <p class="muted">ERG target</p>
          <p class="figures"><span class="target">{ride.target_w ?? "-"} W</span></p>
          <p class="next" class:eased={ride.eased} role="status">
            {ride.eased ? "Eased: pedal faster" : ride.target_free ? "5 % of FTP a step" : "Fixed"}
          </p>
          {#if ride.target_free}
            <!-- Steps, never watts: Rust keeps the range. -->
            <div class="row">
              <button aria-label="Lower target by 5 % of FTP" disabled={!linked} onclick={() => run(() => api.stepTarget(-1))}>−</button>
              <span class="grow"></span>
              <button aria-label="Raise target by 5 % of FTP" disabled={!linked} onclick={() => run(() => api.stepTarget(1))}>+</button>
            </div>
          {/if}
        </div>
      {/if}
    </div>

    <div class="centre">
      {#if shortWorkout}{@render rideTitle()}{/if}
      {#if ride.warning}<p class="panel error" role="alert">{ride.warning}</p>{/if}
      {#if ride.notice}<p class="panel">{ride.notice}</p>{/if}
      {#if ride.message}<p class="panel">{ride.message}</p>{/if}
      {#if doneKey && dismissed !== doneKey}
        <button class="panel done" title="Click to hide" onclick={() => (dismissed = doneKey)}>
          <strong>{ride.workout_done ? "Workout done" : "Route finished"}. Ride on, or press Stop.</strong>
          {#if ride.workout_done !== ride.route_done && workout}
            {ride.route_done ? "The workout goes on, on a flat road." : "The route goes on, on its own grade."}
          {/if}
        </button>
      {/if}
      {#if ride.phase !== "riding" || ride.waiting}
        <!-- Read out by the title chip. -->
        <p class="panel banner" aria-hidden="true">{status}</p>
      {/if}
      {#if !ride.free_ride && ride.phase === "riding" && !ride.waiting && geometry && !ride.route_done}
        <div class="panel turn">
          <svg viewBox="0 0 48 48" aria-hidden="true">
            {#if near && next}
              <path d="M24 44V28" />
              <path d="M24 28V8M15 17l9-9 9 9" transform="rotate({Math.max(-140, Math.min(next.delta, 140))} 24 28)" />
            {:else}
              <path d="M24 44V8M15 17l9-9 9 9" />
            {/if}
          </svg>
          <div>
            {#if near}<p class="in">In {Math.round(away / 10) * 10} m</p>{/if}
            <p class="headline" aria-live="polite">{near && next ? turnLabel(next.delta) : "Continue"}</p>
            {#if near}
              {#if road}<p class="muted">onto {road}</p>{/if}
            {:else if next}
              <p class="muted">next turn in {(away / 1000).toFixed(1)} km</p>
            {:else}
              <p class="muted">{ride.repeating ? "next lap" : "finish"} in {(Math.max(ride.length_m - position, 0) / 1000).toFixed(1)} km</p>
            {/if}
          </div>
        </div>
      {/if}
    </div>

    <!-- The right side holds the junction card: the road ahead runs up the middle. -->
    <div class="right">
      <div class="panel chips">
        {@render chip("bluetooth", linked, `Trainer: ${linked ? "linked" : ride.phase}`)}
        {@render chip("heart", ride.hr_bpm !== null, `Heart rate: ${ride.hr_bpm !== null ? "reading" : "none"}`)}
      </div>
      {#if ride.free_ride}
        <div class="panel junctions" bind:clientWidth={cardWidth} role="group" aria-label="Junctions ahead: up and down pick a row, left and right a way">
          {#if ride.offline}
            <p class="muted" role="status">Elevation offline, retrying: new roads are ridden flat.</p>
          {/if}
          {#if ride.map_edge}
            <p class="muted" role="status">No map beyond here: roads end where the imported regions do. Import the neighbouring region after the ride.</p>
          {/if}
          {#if view.hidden > 0}
            <button
              class="earlier"
              aria-expanded="false"
              aria-label="Show {view.hidden} earlier {view.hidden === 1 ? 'junction' : 'junctions'}"
              onclick={() => apply(expand(sel))}
            >
              {view.hidden} {view.hidden === 1 ? "junction" : "junctions"} before
            </button>
          {/if}
          {#if cursorRow}
            <!-- The street of the way chosen on the cursor row; the buttons hold only arrows. -->
            <p class="where" role="status" title={wayLabel(cursorRow.ways[cursorRow.chosen])}>
              {wayLabel(cursorRow.ways[cursorRow.chosen])}
            </p>
          {/if}
          {#each view.shown as row (row.node)}
            <div class="junction" class:cursor={row.node === sel.cursor} role="group" aria-label="Junction in {Math.round(row.distance_m / 10) * 10} m">
              <span class="dist">{Math.round(row.distance_m / 10) * 10} m</span>
              {#each wayColumns(row.ways) as column, k (k)}
                <div class="cell">
                  {#each column as { way, i } (i)}
                    {@const chosen = i === row.chosen}
                    <button
                      aria-pressed={chosen}
                      aria-label={wayLabel(way)}
                      title={wayLabel(way)}
                      class:queued={chosen && row.queued}
                      disabled={!linked}
                      onclick={() => apply(confirm(rows, sel, row.node, i))}
                      onpointerenter={() => apply(preview(sel, row.node, i))}
                      onfocus={() => apply(preview(sel, row.node, i))}
                      onpointerleave={() => apply(unpreview(sel, row.node, i))}
                      onblur={() => apply(unpreview(sel, row.node, i))}
                    >
                      <svg viewBox="0 0 24 24" aria-hidden="true">
                        {#if way.turn_round}
                          <path d="M8 20V9a4 4 0 0 1 8 0v9M12.5 14.5l3.5 3.5 3.5-3.5" />
                        {:else}
                          <path d="M12 20V5M6 11l6-6 6 6" transform="rotate({way.angle_deg} 12 12)" />
                        {/if}
                      </svg>
                    </button>
                  {/each}
                </div>
              {/each}
            </div>
          {:else}
            <p class="muted">No junction in the next kilometre.</p>
          {/each}
        </div>
      {/if}
    </div>

    {#if geometry && esriKey !== undefined}
        <RouteMap
          line={geometry.line}
          lng={ride.lng}
          lat={ride.lat}
          distance={position}
          length={ride.length_m}
          {bottom}
          turnAt={next?.at ?? null}
          bind:road
          {esriKey}
          freeRide={ride.free_ride}
          bind:this={rideMap}
          marks={highlights(rows, sel)}
          left={ride.free_ride ? leftWidth + 16 : 0}
          right={ride.free_ride ? cardWidth + 16 : 0}
        />
    {/if}

    <div class="panel bottom" bind:clientHeight={bottom}>
      <div class="profile">
        {#if working}
          <Blocks {blocks} {at} />
          <p>{short(total)}</p>
        {:else if geometry}
          <Elevation points={geometry.elevation} distance={position} />
          <p>{(length / 1000).toFixed(1)} km</p>
        {/if}
      </div>
      <div class="side">
        <dl>
          {#if working || !ride.free_ride}
            <div>
              <dt>{ride.repeating && !working ? "Lap left" : "To go"}</dt>
              <dd>{working ? short(Math.max(total - at, 0)) : `${km(Math.max(ride.length_m - position, 0))} km`}</dd>
            </div>
          {/if}
          <div><dt>W/kg</dt><dd>{ride.w_per_kg.toFixed(1)}</dd></div>
          {#if ride.gear !== null}<div><dt>Gear</dt><dd>{ride.gear}</dd></div>{/if}
        </dl>
        <div class="controls">
          {#if ride.phase === "paused"}
            <button class="primary" onclick={() => run(() => api.pause(false))}>Resume</button>
          {:else if ride.phase === "riding" || ride.phase === "reconnecting"}
            <button class="primary" onclick={() => run(() => api.pause(true))}><Glyph name="pause" /> Pause</button>
          {/if}
          {#if mayStart}
            <button aria-haspopup="dialog" onclick={() => (picking = true)}>Workout</button>
          {/if}
          <!-- Cancelling a connection loses nothing, so it asks nothing. -->
          <button
            bind:this={stopButton}
            class="stop-ride"
            disabled={ride.phase === "releasing"}
            onclick={() => (ride.phase === "connecting" ? run(api.stop) : (confirming = true))}
          >
            {#if ride.phase !== "connecting"}<Glyph name="stop" />{/if}
            {ride.phase === "connecting" ? "Cancel" : "Stop"}
          </button>
        </div>
      </div>
    </div>
  </div>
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
  <WorkoutPicker
    open={picking && mayStart}
    start={(id) => {
      picking = false;
      run(() => api.startWorkout(id));
    }}
    oncancel={() => (picking = false)}
  />
  <Confirm
    open={ending}
    title="End the workout?"
    message="The ride goes on without it."
    confirmLabel="End workout"
    cancelLabel="Keep going"
    onconfirm={() => {
      ending = false;
      run(api.endWorkout);
    }}
    oncancel={() => (ending = false)}
  />
{/if}
