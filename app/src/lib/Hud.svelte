<script lang="ts">
  import { onMount } from "svelte";
  import { api, pollState, short, type Block, type State } from "./api";
  import Glyph from "./Glyph.svelte";
  import Icon from "./Icon.svelte";
  import StopRide from "./StopRide.svelte";
  import { readings, screen, status } from "./hud";

  let ride = $state.raw<State>();
  let error = $state("");
  let view = $state<ReturnType<typeof screen>>();
  const fail = (e: unknown) => (error = String(e));
  function run(action: () => Promise<unknown>) {
    error = "";
    action().catch(fail);
  }
  onMount(() => pollState((state) => {
    const next = screen(state);
    const changed = ride?.generation !== state.generation;
    if (changed) error = "";
    if (changed || !["riding", "paused", "reconnecting"].includes(state.phase)) confirming = false;
    if (next === "failed" && (changed || next !== view)) guardRetry();
    ride = state;
    view = next;
    if (view === "close") run(api.closeHud);
  }, fail));

  let confirming = $state(false);
  let stopButton = $state<HTMLButtonElement>();
  let release = $state<HTMLButtonElement>();
  $effect(() => { release?.focus(); });

  // Stop ride and Release overlap. Keep focus accessible but require a quiet
  // interval after the last click or held key before accepting a new action.
  let guarded = $state(true);
  let timer: ReturnType<typeof setTimeout>;
  function guardRetry() {
    guarded = true;
    clearTimeout(timer);
    timer = setTimeout(() => (guarded = false), 800);
  }
  onMount(() => () => clearTimeout(timer));
  function retry(event: MouseEvent, generation: number) {
    if (ride?.generation !== generation || view !== "failed" || ride.phase === "working") return;
    const accept = !guarded && event.detail <= 1;
    guardRetry();
    if (accept) run(() => api.retry(generation));
  }
  function guardKey(event: KeyboardEvent) {
    if ((event.key === " " || event.key === "Enter") && (event.repeat || guarded)) {
      event.preventDefault();
      guardRetry();
    }
  }

  const workoutId = $derived(ride?.workout_id ?? null);
  const workout = $derived(workoutId !== null && !ride?.workout_done);
  let blocks = $state.raw<Block[]>([]);
  $effect(() => {
    const id = workoutId;
    blocks = [];
    if (id === null) return;
    let current = true;
    api.workoutBlocks(id).then((result) => { if (current) blocks = result; }, fail);
    return () => { current = false; };
  });

  const banner = $derived(view === "paused" ? "Paused" : view === "waiting" ? "Pedal to carry on" :
    view === "connecting" ? "Connecting" : view === "reconnecting" ? "Reconnecting" : "");
  const full = $derived(view === "failed" || view === "releasing" || view === "over" || view === "not started");
  // Wide system fonts (notably DejaVu Sans) can exceed a fixed slot. Keep the
  // figure height and the next column in place, even at four-digit watts.
  function fit(value: HTMLElement) {
    const slot = value.parentElement!;
    const observer = new ResizeObserver(() => {
      const scale = Math.min(1, (slot.clientWidth - 2) / value.offsetWidth);
      value.style.transform = scale < 1 ? `scaleX(${scale})` : "";
    });
    observer.observe(value);
    observer.observe(slot);
    return { destroy: () => observer.disconnect() };
  }

  function drag(event: MouseEvent) {
    if (event.button === 0 && event.target instanceof Element && !event.target.closest("button, dialog, .instructions")) {
      api.dragHud().catch(fail);
    }
  }
</script>

<svelte:window onmousedown={drag} />

{#snippet value(n: number | string | null, unit = "", compact = false)}
  {#if n === null}<span aria-hidden="true">-</span><span class="sr">no reading</span>
  {:else}
    <span class="reading" use:fit>{n}{#if compact}<span class="sr"> {unit}</span>{:else if unit}{" "}<small>{unit}</small>{/if}</span>
  {/if}
{/snippet}

{#snippet sensors(heart: number | null, cadence: string | null)}
  <div><dt><Icon name="heart" />{workout ? "Heart" : "Heart rate"}</dt><dd>{@render value(heart, "bpm", workout)}</dd></div>
  <div><dt><Icon name="cadence" />Cadence</dt><dd>{@render value(cadence, "rpm", workout)}</dd></div>
{/snippet}

<main class="hud" class:workout class:stale={!!banner} class:full class:failed={view === "failed"}>
  <h1 class="sr">Ride HUD</h1>
  {#if view !== "over" && view !== "not started"}
    <button class="hide" aria-label={full ? "Hide HUD" : "Hide HUD, the ride goes on"} disabled={view === "releasing"} onclick={() => run(api.closeHud)}>Hide</button>
  {/if}
  {#if !ride}
    <p role="status">{error || "Loading"}</p>
  {:else if view === "failed"}
    <div role="alert">
      <h2><span class="reading" use:fit>Pedals may be heavy</span></h2>
      <div class="instructions">
        <p>The bike was not released. If the button does not help: set the Wahoo app to Level mode, low level. Then stop pedalling and unplug the bike.</p>
        {#if ride.warning}<p>{ride.warning}</p>{/if}
        {#if error}<p>{error}</p>{/if}
      </div>
    </div>
    {#key ride.generation}
      {@const generation = ride.generation}
      <button class="act" bind:this={release} aria-disabled={ride.phase === "working"}
        onkeydown={guardKey} onclick={(event) => retry(event, generation)}>Release resistance</button>
    {/key}
  {:else if view === "releasing"}
    <div role="status">
      <h2><span class="spinner"></span>Releasing</h2>
      <p>Keep this window open until the bike is released.</p>
    </div>
  {:else if full || view === "close"}
    <div role="status">
      <h2>{view === "over" ? "Ride over" : "Ride not started"}</h2>
      <p>{error || (view === "over" ? "The trainer was released." : ride.message)}</p>
      {#if ride.warning}<p class="error">{ride.warning}</p>{/if}
    </div>
    <button class="act" onclick={() => run(api.closeHud)}>Hide HUD</button>
  {:else}
    {#key ride.generation}
    {@const generation = ride.generation}
    {@const data = readings(ride)}
    {@const zone = !banner && data.power ? ride.power_zone : 0}
    {@const erg = ride.target_free !== null ? ride.target_w : ride.hold_w}
    {@const paused = view === "paused"}
    {@const note = status(ride, error)}
    <dl class="key">
      <div class="main">
        <dt><Icon name="bolt" />Power{#if !workout && erg !== null} · {ride.holds_watts ? "ERG" : "Ride to"} {erg} W{/if}<span class="zone-label">{zone ? `Zone ${zone}` : ""}</span></dt>
        <dd class="power" class:long={(data.power ?? 0) >= 1000}>{@render value(data.power, "W")}</dd>
        <dd class="zones" aria-hidden="true">{#each Array(7) as _, i}<i class={i < zone ? `zone-${i + 1}` : ""}></i>{/each}</dd>
      </div>
      {#if workout}
        <div class:eased={ride.eased}>
          <dt><span class="reading" use:fit>{ride.eased ? "Eased: pedal faster" : ride.holds_watts ? "Target" : "Ride to"}</span></dt>
          <dd>{#if blocks[ride.block]?.from_w === null}Grade{:else}{@render value(view === "connecting" ? null : ride.target_w, "W")}{/if}</dd>
        </div>
        <div><dt><Icon name="clock" />Step left</dt><dd>{@render value(view === "connecting" ? null : short(ride.block_left_s))}</dd></div>
      {:else}
        {@render sensors(data.heart, data.cadence)}
      {/if}
    </dl>
    {#if banner}
      <p class="banner" class:lost={view === "reconnecting"} aria-hidden="true">
        {#if paused}<Glyph name="pause" size={32} />{:else if view !== "waiting"}<span class="spinner"></span>{/if}{banner}
      </p>
    {:else}
      <dl class="rest">
        {#if workout}{@render sensors(data.heart, data.cadence)}{/if}
        <div><dt><Icon name="gradient" />Grade</dt><dd>{@render value(data.grade, "%")}</dd></div>
        <div><dt><Icon name="speed" />Speed</dt><dd class:long={!workout && ride.speed_kmh >= 99.95}>{@render value(data.speed, "km/h", workout)}</dd></div>
      </dl>
    {/if}
    <div class="controls">
      <button bind:this={stopButton} class="stop-ride" onclick={() => view === "connecting" ? run(() => api.stop(generation, true)) : (confirming = true)}>
        {#if view === "connecting"}Cancel{:else}<Glyph name="stop" /> Stop{/if}
      </button>
      <p class:error={!!error || !!ride.warning} title={error || undefined}>
        <span role="status"><span class="sr">{banner}</span>{note}</span>
        {#if ride.fake}<small>Fake trainer</small>{/if}
      </p>
      {#if view !== "connecting"}
        <button class:primary={paused} onclick={() => run(() => api.pause(generation, !paused))}>
          {#if paused}Resume{:else}<Glyph name="pause" /> Pause{/if}
        </button>
      {/if}
    </div>
    <StopRide {generation} phase={ride.phase} {run} {stopButton} bind:confirming />
    {/key}
  {/if}
</main>
