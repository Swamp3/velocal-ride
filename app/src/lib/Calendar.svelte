<script lang="ts">
  import { onMount, tick } from "svelte";
  import { api, clock, km, when, type Block, type Planned, type Ridden, type Skipped } from "./api";
  import Blocks from "./Blocks.svelte";
  import { cellFit, dayLabel, durationLabel, isMissed, localDay, monthGrid, monthTitle } from "./plan";
  import Glyph from "./Glyph.svelte";
  import { saved } from "./settings.svelte";

  // The planned workouts by month, with the rides of each day. Refresh reads the calendar in
  // App, under the status line; `reading` marks its button.
  let {
    busy,
    skipped,
    reading,
    run,
    refresh,
    openProfile,
    choose,
    freeRide,
  }: {
    busy: boolean;
    /** Events the last read refused, listed under the month. */
    skipped: Skipped[];
    reading: boolean;
    run: (action: () => Promise<unknown>, label?: string) => void;
    refresh: () => void;
    openProfile: () => void;
    /** Sets the Trainer choice to the workout and opens Routes. */
    choose: (workoutId: number) => void;
    freeRide: (workoutId: number) => void;
  } = $props();
  const today = localDay();
  let year = $state(Number(today.slice(0, 4)));
  let month = $state(Number(today.slice(5, 7)));
  // Null until the settings are read, so "No training calendar" does not flash.
  const set = $derived(saved.settings ? saved.settings.calendar_set : null);
  const readUnix = $derived(saved.settings?.calendar_read_unix ?? null);
  let entries = $state<Planned[]>([]);
  let rides = $state<Ridden[]>([]);
  let open = $state<Planned | null>(null);
  let blocks = $state<Block[]>([]);
  const WEEKDAYS = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

  const weeks = $derived(monthGrid(year, month));
  const ridesOn = (day: string) => rides.filter((r) => localDay(new Date(r.start_unix * 1000)) === day);
  const status = (e: Planned) => (isMissed(e, today) ? "missed" : e.status === "planned" ? "" : e.status);
  // The dot's state: planned, done, skipped or missed.
  const mark = (e: Planned) => status(e) || "planned";
  // Lines of entries and rides a day cell holds; a fuller day shows "+N more", which opens it.
  const FIT = 3;
  let expanded = $state<string | null>(null);

  const load = async () => {
    const days = weeks.flat();
    entries = await api.planned(days[0], days[days.length - 1]);
    rides = await api.history();
    // Keeps an open entry up to date after Skip, Done or Undo.
    open = entries.find((e) => e.id === open?.id) ?? null;
  };
  onMount(() => run(load));

  function move(months: number) {
    const index = year * 12 + month - 1 + months;
    year = Math.floor(index / 12);
    month = (index % 12) + 1;
    open = null;
    run(load);
  }

  function goToday() {
    year = Number(today.slice(0, 4));
    month = Number(today.slice(5, 7));
    open = null;
    run(load);
  }

  function show(entry: Planned) {
    open = entry;
    tick().then(() => document.getElementById("calendar-detail")?.focus());
    blocks = [];
    run(async () => {
      const result = await api.workoutBlocks(entry.workout_id);
      if (open?.id === entry.id) blocks = result;
    });
  }

  const setStatus = (entry: Planned, to: Planned["status"]) =>
    run(async () => {
      await api.setPlanned(entry.id, to);
      await load();
    });
</script>

<section>
  <div class="title">
    <h1>Calendar</h1>
    {#if set}
      <div class="row">
        <span class="muted">{readUnix ? `Read ${when(readUnix)}` : "Not read yet"}</span>
        <button disabled={busy} aria-busy={reading} onclick={refresh}>Refresh</button>
      </div>
    {/if}
  </div>
  {#if set === false}
    <p class="row muted">Add your secret iCal address to see planned workouts alongside your rides.
      <button onclick={openProfile}>Open Profile</button>
    </p>
  {/if}
  {#if set !== null}
    <div class="row">
      <button aria-label="Previous month" onclick={() => move(-1)}>‹</button>
      <h2>{monthTitle(year, month)}</h2>
      <button aria-label="Next month" onclick={() => move(1)}>›</button>
      <button onclick={goToday}>Today</button>
    </div>
    <table class="month">
      <thead>
        <tr>{#each WEEKDAYS as name (name)}<th>{name}</th>{/each}</tr>
      </thead>
      <tbody>
        {#each weeks as week (week[0])}
          <tr>
            {#each week as day (day)}
              {@const dayEntries = entries.filter((e) => e.day === day)}
              {@const dayRides = ridesOn(day)}
              {@const fit = expanded === day ? { shown: Infinity, more: 0 } : cellFit(dayEntries.length + dayRides.length, FIT)}
              <td class:other={Number(day.slice(5, 7)) !== month} class:today={day === today}>
                <span class="date">{Number(day.slice(8))}</span>
                {#each dayEntries.slice(0, fit.shown) as entry (entry.id)}
                  {@const label = `${entry.name}, ${durationLabel(entry.seconds)}, ${mark(entry)}`}
                  <button
                    class="entry {mark(entry)}"
                    title={label}
                    aria-label={label}
                    aria-current={open?.id === entry.id ? "true" : undefined}
                    onclick={() => show(entry)}
                  >
                    <span class="mark {mark(entry)}"></span>
                    <span class="text">{entry.name} <span class="muted">{durationLabel(entry.seconds)}</span></span>
                  </button>
                {/each}
                {#each dayRides.slice(0, Math.max(0, fit.shown - dayEntries.length)) as ride (ride.id)}
                  {@const label = `Ridden: ${ride.route_name}, ${km(ride.distance_m)} km`}
                  <span class="ride muted" title={label}>{ride.route_name}, {km(ride.distance_m)} km</span>
                {/each}
                {#if fit.more}
                  <button class="more muted" onclick={() => (expanded = day)}>+{fit.more} more</button>
                {/if}
              </td>
            {/each}
          </tr>
        {/each}
      </tbody>
    </table>
    <p class="legend">
      <span><span class="mark planned"></span>Planned</span>
      <span><span class="mark done"></span>Done</span>
      <span><span class="mark skipped"></span>Skipped</span>
      <span><span class="mark missed"></span>Missed</span>
    </p>
    {#if skipped.length}
      <details class="skipped-events">
        <summary class="muted">Skipped events ({skipped.length})</summary>
        <ul>
          {#each skipped as event, i (i)}
            <li>
              <span class="muted">{event.day ? dayLabel(event.day, today) : "No date"}</span>
              {event.title}: {event.why}
            </li>
          {/each}
        </ul>
      </details>
    {/if}
    {#if open}
      {@const entry = open}
      <div class="next-workout" id="calendar-detail" tabindex="-1">
        <div class="title">
          <h2>{dayLabel(entry.day, today)}: {entry.name}</h2>
          <span class="muted">{clock(entry.seconds)}{#if status(entry)}, {status(entry)}{/if}</span>
        </div>
        {#if blocks.length}<Blocks {blocks} />{/if}
        {#if entry.note}<p class="note">{entry.note}</p>{/if}
        <p class="row">
          {#if entry.status === "planned"}
            <button class="primary" onclick={() => choose(entry.workout_id)}><Glyph name="select" /> Choose route</button>
            <button onclick={() => freeRide(entry.workout_id)}><Glyph name="free-ride" /> Free ride</button>
            <button disabled={busy} onclick={() => setStatus(entry, "skipped")}><Glyph name="skip" /> Skip</button>
            <button disabled={busy} onclick={() => setStatus(entry, "done")}>Done</button>
          {:else}
            <button disabled={busy} onclick={() => setStatus(entry, "planned")}>Undo</button>
          {/if}
        </p>
      </div>
    {/if}
  {/if}
</section>
