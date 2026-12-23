<script lang="ts">
  import logo from "./assets/velocal.svg";
  import { onMount, tick, untrack } from "svelte";
  import { api, pollState, type Outdated, type Skipped, type State, type Trainer } from "./lib/api";
  import Confirm from "./lib/Confirm.svelte";
  import Controls from "./lib/Controls.svelte";
  import Devices from "./lib/Devices.svelte";
  import FreeRide from "./lib/FreeRide.svelte";
  import Glyph, { type GlyphName } from "./lib/Glyph.svelte";
  import History from "./lib/History.svelte";
  import Interrupted from "./lib/Interrupted.svelte";
  import Maps from "./lib/Maps.svelte";
  import { appUpdates, checkForUpdate, loadUpdatePreference } from "./lib/app-updates.svelte";
  import { shouldCheckAtLaunch } from "./lib/update-policy";
  import { mapsNotice } from "./lib/maps";
  import { readSummary } from "./lib/plan";
  import Preflight from "./lib/Preflight.svelte";
  import Profile from "./lib/Profile.svelte";
  import Ride from "./lib/Ride.svelte";
  import Routes from "./lib/Routes.svelte";
  import Status from "./lib/Status.svelte";
  import Calendar from "./lib/Calendar.svelte";
  import { loadSettings, refreshSettings } from "./lib/settings.svelte";
  import Workouts from "./lib/Workouts.svelte";

  import Finder from "./lib/Finder.svelte";
  import { groups, type Page, type Panel } from "./lib/navigation";

  const glyphs: Record<Page, GlyphName> = {
    Routes: "home",
    "Free ride": "free-ride",
    Workouts: "workouts",
    Calendar: "calendar",
    Maps: "maps",
    History: "history",
    Profile: "profile",
    Devices: "devices",
    Controls: "controls",
  };
  let page = $state<Page>("Routes");
  // What the trainer is told, picked on Routes or Free ride; Workouts sets it too.
  let trainer = $state<Trainer>({ choice: "grade", watts: 150, free: true });
  let ride = $state<State | null>(null);
  let error = $state("");
  // The status line: `working` while a labelled action runs, `done` after it, `error` if it fails.
  let working = $state("");
  let done = $state("");

  const onRide = $derived(
    ride !== null &&
      (ride.route_id !== null || ride.workout_id !== null || ride.free_ride) &&
      ride.phase !== "idle",
  );
  // The ride screen fills the window.
  const riding = $derived(onRide && ride?.phase !== "finished");
  // A map import or download, or a labelled action, also counts: nothing else starts, and its
  // buttons go grey.
  const busy = $derived(
    !!working ||
      (ride !== null && (!!ride.download || (ride.phase !== "idle" && ride.phase !== "finished"))),
  );

  // The opt-in is local and is read without contacting GitHub. Start at most one
  // automatic check per launch, after the first confirmed idle status. An unconfirmed
  // release comes first: no check and no update notice until it is settled.
  onMount(loadUpdatePreference);
  $effect(() => {
    if (shouldCheckAtLaunch(appUpdates.autoCheck, appUpdates.attempted, ride?.phase, busy || ride?.release_ok === false)) {
      void checkForUpdate(true);
    }
  });

  // Polled, so a reload picks up a running ride by itself.
  onMount(() => pollState((state) => (ride = state), (e) => (error = String(e))));

  // Downloaded map regions older than 30 days; Rust asks Geofabrik at most once a day.
  let outdated = $state<Outdated[]>([]);
  // null until read, so the first-run marker does not flash.
  let regionCount = $state<number | null>(null);
  // Changed after Update all maps, so an open Maps screen reads its regions again.
  let maps = $state(0);
  const notice = $derived(mapsNotice(onRide, outdated));
  const loadMaps = () => {
    api.outdatedMaps().then((found) => (outdated = found), () => {});
    api.regions().then((found) => (regionCount = found.length), () => {});
  };
  onMount(loadMaps);
  const UPDATING = "Updating all maps";
  const updateMaps = () =>
    run(async () => {
      try {
        await api.updateMaps();
      } finally {
        loadMaps();
        maps++;
      }
    }, UPDATING);

  // The training calendar: read on start when an address is set, and on Refresh. A read
  // changes `plan`, so Routes and Calendar load the plan again. The status line stays short;
  // the events it refused are listed on Calendar.
  const READING = "Reading calendar";
  let plan = $state(0);
  let skipped = $state<Skipped[]>([]);
  const readCalendar = () =>
    run(async () => {
      try {
        const read = await api.readCalendar();
        skipped = read.skipped;
        return readSummary(read.workouts, read.skipped.length);
      } finally {
        // The read time is a setting; Calendar shows it.
        await refreshSettings().catch(() => {});
        // Remounted before the result shows: a page's own load clears the status line.
        plan++;
        await tick();
      }
    }, READING);
  onMount(() => {
    loadSettings().then(
      (s) => {
        if (s.calendar_set) readCalendar();
      },
      () => {},
    );
  });
  // A planned workout on a route of the list, or on a free ride.
  let focusPoint = $state<{ lat: number; lng: number } | null>(null);
  let profilePanel = $state<Panel>("Rider & bike");
  let pageBody = $state<HTMLDivElement>();
  let navigation = 0;
  async function navigate(name: typeof page, options: {
    panel?: Panel;
    point?: typeof focusPoint;
    focus?: "page" | "trainer" | "keep";
  } = {}) {
    const next = ++navigation;
    focusPoint = options.point ?? null;
    if (options.panel || page !== "Profile") profilePanel = options.panel ?? "Rider & bike";
    page = name;
    done = "";
    window.scrollTo(0, 0);
    if (options.focus === "keep") return;
    await tick();
    if (next !== navigation || !pageBody) return;

    // Contextual links disappear on navigation. Announce the destination without adding a tab stop.
    const trainerControl = options.focus === "trainer"
      ? pageBody.querySelector<HTMLElement>("#control button[aria-pressed=true]")
      : null;
    const heading = pageBody.querySelector("h1");
    if (heading) heading.tabIndex = -1;
    (trainerControl ?? heading ?? pageBody).focus({ preventScroll: true });
  }

  const chooseWorkout = (id: number) => {
    trainer.choice = String(id);
    void navigate("Routes", { focus: "trainer" });
  };
  const freeRideWorkout = (id: number) => {
    trainer.choice = String(id);
    navigate("Free ride");
  };

  // Quit releases the trainer in Rust before the app exits; a ride or a running job asks first.
  // `asking` is the Quit button here, `quit_ask` the menu, the window's close button and keys.
  let asking = $state(false);
  let quitting = $state(false);
  let endsRide = $state(false);
  const quitAsk = $derived(ride?.quit_ask ?? null);
  $effect(() => {
    const ask = quitAsk;
    if (ask === null) return;
    // Kept while the trainer is released, so the question does not change under the rider.
    untrack(() => {
      if (!quitting) endsRide = ["riding", "paused", "reconnecting"].includes(ride!.phase);
    });
    // Rust ends the ride itself when no page confirms the question.
    void tick().then(() => api.quitSeen(ask));
  });
  // The job behind the question is over: its result must not stay hidden.
  $effect(() => {
    if (!busy && !quitting) asking = false;
  });
  const quit = () => {
    // Rust drops its question when the ride is over; the dialog stays until the app exits.
    if (quitAsk !== null) asking = true;
    quitting = true;
    error = "";
    api.quit().catch((e) => {
      quitting = asking = false;
      // Not left to the next poll: a second click would exit before the rider reads the result.
      if (ride) ride.quit_ask = null;
      error = String(e);
      // The summary came up behind the dialog, where it could not take the focus.
      void tick().then(() => {
        if (document.activeElement === document.body) document.querySelector<HTMLElement>(".ride-summary h1")?.focus();
      });
    });
  };
  // A failed release is repeated on the same bike, whatever is selected now.
  const release = () =>
    run(() => (ride?.release_ok === false ? api.retry(ride.generation) : api.release()), "Releasing resistance");
  const stay = () => {
    asking = false;
    if (quitAsk !== null) api.cancelQuit().then(() => ride && (ride.quit_ask = null), (e) => (error = String(e)));
  };

  // RULE: any action that can take more than a moment (network, a big file or database, a
  // long loop) passes a `working` label, so the status line says what is going on and its
  // buttons go grey, with a spinner and a bar that only runs. The label is cleared in `finally`,
  // so a failure never leaves it behind; the error then shows in its place. Rust jobs with
  // progress use `state.download` and `state.download_progress` (0 to 1) instead. A page marks
  // the button that started a job with `aria-busy`, which shows a spinner.
  // An action that returns a string says what it did, shown as `done`.
  async function run(action: () => Promise<unknown>, label = "") {
    error = "";
    done = "";
    // Only a labelled action touches `working`, so a quick one cannot clear another's status.
    if (label) working = label;
    try {
      const result = await action();
      if (typeof result === "string") done = result;
    } catch (e) {
      error = String(e);
    } finally {
      if (label) working = "";
    }
  }
</script>

<main class:dashboard={!onRide}>
  {#if !onRide}
    <header>
      <div class="brand">
        <img src={logo} width="37" height="31" alt="" />
        <span>Velocal <b>Ride</b></span>
      </div>
      <Finder {navigate} />
      <nav aria-label="Main">
        {#each groups as group}
          <span class="kicker">{group.label}</span>
          {#each group.pages as name (name)}
            <button aria-current={page === name ? "page" : undefined} onclick={() => navigate(name, { focus: "keep" })}>
              <Glyph name={glyphs[name]} />
              {name}{#if name === "Maps" && regionCount === 0}<span class="dot" title="No map regions yet"></span>{/if}
            </button>
          {/each}
        {/each}
      </nav>
      <div class="utilities">
        {#if !busy && ride?.phase === "idle" && ride.release_ok !== false && appUpdates.latest && (page !== "Profile" || profilePanel !== "About")}
          <button onclick={() => navigate("Profile", { panel: "About" })}>
            New version available
          </button>
        {/if}
        {#if ride?.fake}<span class="badge">Fake trainer</span>{/if}
        <button disabled={busy} onclick={release}>Release resistance</button>
        <span class="quiet"><button disabled={quitting} onclick={() => (busy ? ((endsRide = false), (asking = true)) : quit())}><Glyph name="quit" size={16} /> Quit</button></span>
      </div>
    </header>
  {/if}

  {#if error}<p class="error" class:toast={riding} role="alert">{error}</p>{/if}

  {#if ride && onRide}
    {#key ride.generation}<Ride {ride} {run} />{/key}
  {:else}
    {#if ride?.message}<p role="status">{ride.message}</p>{/if}
    {#if ride?.download}
      <Status text={ride.download} progress={ride.download_progress} />
    {:else if working}
      <Status text={working} />
    {/if}
    {#if done}<p role="status">{done}</p>{/if}
    {#if ride?.warning}<p class="error">{ride.warning}</p>{/if}
    {#if ride?.release_ok === false}
      {@const generation = ride.generation}
      <pre class="error">{ride.fallbacks}</pre>
      <p class="row">
        <button class="primary" disabled={busy} onclick={release}>Release resistance</button>
        <button disabled={busy} onclick={() => run(() => api.close(generation, true))}>Dismiss release warning</button>
      </p>
    {/if}
    {#if notice}
      <p class="row" role="status">
        {notice}
        <button disabled={busy} aria-busy={working === UPDATING} onclick={updateMaps}>Update all maps</button>
        {#if page !== "Maps"}<button onclick={() => navigate("Maps")}>Maps</button>{/if}
      </p>
    {/if}
    <Interrupted {run} />
    {#if ride && (page === "Routes" || page === "Free ride")}
      <Preflight state={ride} {trainer} count={regionCount} {navigate} />
    {/if}
    <div bind:this={pageBody} role="region" aria-label={page} tabindex="-1">
      {#if page === "Routes"}
        {#key plan}<Routes
            {busy}
            {run}
            bind:trainer
            freeRide={freeRideWorkout}
            openFreeRide={() => navigate("Free ride")}
            setupMaps={regionCount === 0}
            openMaps={() => navigate("Maps")}
            openWorkouts={() => navigate("Workouts")}
            choose={chooseWorkout}
            fake={ride?.fake ?? false}
          />{/key}
      {:else if page === "Free ride"}
        {#key maps}
          <FreeRide {busy} {run} bind:trainer openMaps={(point) => navigate("Maps", { point })} />
        {/key}
      {:else if page === "Maps"}
        {#key maps}<Maps {focusPoint} {busy} {run} changed={(away) => { loadMaps(); if (away) maps++; }} />{/key}
      {:else if page === "Workouts"}
        {#key plan}<Workouts {run} choose={chooseWorkout} />{/key}
      {:else if page === "Calendar"}
        {#key plan}
          <Calendar
            {busy}
            {skipped}
            reading={working === READING}
            {run}
            refresh={readCalendar}
            openProfile={() => navigate("Profile", { panel: "Training calendar" })}
            choose={chooseWorkout}
            freeRide={freeRideWorkout}
          />
        {/key}
      {:else if page === "History"}
        <History {run} />
      {:else if page === "Devices"}
        <Devices {busy} {run} fake={ride?.fake ?? false} openControls={() => navigate("Controls")}
          openDiagnostics={() => navigate("Profile", { panel: "Diagnostics" })} />
      {:else if page === "Controls"}
        <Controls openDevices={() => navigate("Devices")} />
      {:else}
        <Profile {busy} nameSearch={ride?.name_search ?? false} bind:active={profilePanel} {run} {readCalendar} />
      {/if}
    </div>
  {/if}

  <Confirm
    open={asking || quitAsk !== null}
    title={endsRide ? "Stop the ride and quit?" : "Quit while busy?"}
    message={endsRide
      ? "The ride is saved and the trainer is released first."
      : "Something is still running. Quitting stops it and releases the trainer first."}
    confirmLabel={endsRide ? "Stop and quit" : "Quit"}
    cancelLabel={endsRide ? "Keep riding" : "Cancel"}
    danger={endsRide}
    busy={quitting}
    busyLabel="Releasing the trainer"
    onconfirm={quit}
    oncancel={stay}
  />
</main>
