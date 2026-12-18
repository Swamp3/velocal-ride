<script lang="ts">
  import { panels, type Panel } from "./navigation";
  import About from "./About.svelte";
  import Diagnostics from "./Diagnostics.svelte";
  import SavedPlaces from "./SavedPlaces.svelte";
  import { onMount, tick } from "svelte";
  import { api, type Home, type Profile } from "./api";
  import { loadSettings, refreshSettings, saved } from "./settings.svelte";
  import { suggestHeartZones } from "./heart-zones";

  let {
    run,
    readCalendar,
    nameSearch,
    busy,
    active = $bindable<Panel>("Rider & bike"),
  }: {
    run: (action: () => Promise<unknown>, label?: string) => void;
    /** Reads the calendar with the status line, after a new address is saved. */
    readCalendar: () => void;
    nameSearch: boolean;
    busy: boolean;
    active?: Panel;
  } = $props();
  // The calendar's secret address is a password: typed here, sent to Rust, never shown again.
  const calendarSet = $derived(saved.settings?.calendar_set ?? false);
  let calendarUrl = $state("");
  let replacing = $state(false);
  let calendarAddress = $state<HTMLInputElement>();
  let calendarReplace = $state<HTMLButtonElement>();

  async function changeCalendarEdit(editing: boolean, source = document.activeElement) {
    replacing = editing;
    if (!editing) calendarUrl = "";
    await tick();
    if (active !== "Training calendar") return;
    // Do not steal focus if the rider moved elsewhere while a save was pending.
    if (document.activeElement !== source && (document.activeElement !== document.body || source?.isConnected)) return;
    (editing || !calendarSet ? calendarAddress : calendarReplace)?.focus({ preventScroll: true });
  }
  // A copy to edit: the shared settings change only once Save succeeds.
  let profile = $state<Profile | null>(null);
  let profileSaved = $state(false);
  let restingHeartRate = $state("");
  let maximumHeartRate = $state("");
  const zoneSuggestion = $derived(suggestHeartZones(restingHeartRate, maximumHeartRate));

  function useSuggestedZones() {
    if (!profile || !zoneSuggestion) return;
    profile.hr_zones_bpm = [...zoneSuggestion];
    profileSaved = false;
  }

  function preventImplicitSubmit(event: KeyboardEvent) {
    if (event.key === "Enter") event.preventDefault();
  }
  // Kept apart from the profile: they are not copied into rides.
  let esriKey = $state("");
  let contact = $state("");
  let servicesSaved = $state(false);
  // The home place: what is saved, the typed text, and what Find returned and Save would keep.
  const home = $derived(saved.settings?.home ?? null);
  let place = $state("");
  let found = $state<Home | null>(null);
  // Free ride opens on home only without a view of its own, so a new home forgets that view.
  const VIEW_KEY = "free-ride-view";

  type Field = [Exclude<keyof Profile, "hr_zones_bpm">, string];
  const groups: [string, Field[]][] = [
    [
      "Rider and bike",
      [
        ["rider_kg", "Rider weight (kg)"],
        ["bike_kg", "Bike weight (kg)"],
        ["ftp_w", "FTP (W)"],
      ],
    ],
    [
      "Simulation",
      [
        ["cda", "CdA (m²)"],
        ["crr", "Rolling resistance (Crr)"],
        ["difficulty", "Difficulty (0 to 1)"],
      ],
    ],
  ];

  onMount(() =>
    run(async () => {
      const settings = $state.snapshot(await loadSettings());
      profile = settings.profile;
      esriKey = settings.esri_key ?? "";
      contact = settings.contact;
    }),
  );

  function saveCalendar(event: SubmitEvent) {
    event.preventDefault();
    const source = document.activeElement;
    run(async () => {
      await api.saveCalendar(calendarUrl);
      await refreshSettings();
      await changeCalendarEdit(false, source);
      readCalendar();
    });
  }

  function forgetCalendar() {
    const source = document.activeElement;
    run(async () => {
      await api.saveCalendar("");
      await refreshSettings();
      await changeCalendarEdit(false, source);
    });
  }

  function find(event: SubmitEvent) {
    event.preventDefault();
    found = null;
    const search = place;
    // A name goes to Nominatim, which can take a few seconds.
    run(async () => {
      const result = await api.findHome(search);
      if (search === place) found = result;
    }, `Looking up ${search.trim()}`);
  }

  const saveHome = () =>
    run(async () => {
      await api.saveHome($state.snapshot(found!));
      localStorage.removeItem(VIEW_KEY);
      await refreshSettings();
      found = null;
    });

  const clearHome = () =>
    run(async () => {
      await api.clearHome();
      localStorage.removeItem(VIEW_KEY);
      await refreshSettings();
    });

  function saveServices(event: SubmitEvent) {
    event.preventDefault();
    servicesSaved = false;
    run(async () => {
      await api.saveServices(esriKey, contact);
      await refreshSettings();
      servicesSaved = true;
    });
  }

  function save(event: SubmitEvent) {
    event.preventDefault();
    profileSaved = false;
    run(async () => {
      await api.saveProfile($state.snapshot(profile!));
      await refreshSettings();
      profileSaved = true;
    });
  }
</script>

<section>
  <div class="title"><h1>Profile</h1></div>
  {#if profile}
    <div class="row sections" role="group" aria-label="Profile sections">
      {#each panels as panel (panel)}
        <button aria-pressed={active === panel} onclick={() => (active = panel)}>{panel}</button>
      {/each}
    </div>
    <div hidden={active !== "Rider & bike"}>
      <form class="rider-fields" onsubmit={save} oninput={() => (profileSaved = false)}>
        {#each groups as [group, fields] (group)}
          <fieldset class="profile-form">
            <legend>{group}</legend>
            {#each fields as [key, label] (key)}
              <label for={key}>{label}</label>
              <input id={key} type="number" step="any" required bind:value={profile[key]} />
            {/each}
          </fieldset>
        {/each}
        <fieldset class="profile-form zones-form">
          <legend>Heart rate zones</legend>
          {#each profile.hr_zones_bpm as _, i (i)}
            <label>Zone {i + 2} start (bpm)
              <input id="hr{i}" type="number" step="1" required bind:value={profile.hr_zones_bpm[i]} />
            </label>
          {/each}
          <details class="zone-suggestion">
            <summary>Suggest heart rate zones</summary>
            <p class="muted">Use your known resting and maximum heart rates. This estimates the four zone starts at 60%, 70%, 80% and 90% of heart-rate reserve, added to your resting rate. Use the suggestion to fill the fields above, then edit or save the profile.</p>
            <div class="zone-inputs">
              <label>Resting heart rate (bpm)
                <input type="text" inputmode="numeric" maxlength="3" bind:value={restingHeartRate} onkeydown={preventImplicitSubmit} />
              </label>
              <label>Maximum heart rate (bpm)
                <input type="text" inputmode="numeric" maxlength="3" bind:value={maximumHeartRate} onkeydown={preventImplicitSubmit} />
              </label>
            </div>
            <div aria-live="polite">
              {#if zoneSuggestion}
                <p>Suggested zone starts: {zoneSuggestion.join(", ")} bpm.</p>
              {:else if restingHeartRate.trim() && maximumHeartRate.trim()}
                <p class="muted">Enter whole numbers with a maximum above resting. The suggested zone starts must be distinct and within 60–220 bpm. You can still enter the starts manually.</p>
              {/if}
            </div>
            <div class="row trailing-actions">
              <button type="button" disabled={!zoneSuggestion} onclick={useSuggestedZones}>Use suggested zones</button>
            </div>
          </details>
        </fieldset>
        <footer class="row trailing-actions profile-actions">
          {#if profileSaved}<span role="status">Saved</span>{/if}
          <button class="primary" type="submit">Save profile</button>
        </footer>
      </form>
      <p class="muted">Changes apply to your next ride. FTP sets your power zones. Difficulty scales the grade sent to your trainer from flat (0) to full grade (1).</p>
    </div>
    <div hidden={active !== "Map services"}>
      <form onsubmit={saveServices} oninput={() => (servicesSaved = false)}>
        <fieldset class="profile-form">
          <legend>Map services</legend>
          <label for="esri">Esri key for the satellite view (your own ArcGIS Location Platform key)</label>
          <input id="esri" type="password" autocomplete="off" spellcheck="false" bind:value={esriKey} />
          <label for="contact">Contact for map services (optional)</label>
          <input
            id="contact"
            type="text"
            autocomplete="off"
            spellcheck="false"
            placeholder="Optional public website or email"
            bind:value={contact}
          />
        </fieldset>
        <footer class="row trailing-actions profile-actions">
          {#if servicesSaved}<span role="status">Saved</span>{/if}
          <button class="primary" type="submit">Save map services</button>
        </footer>
      </form>
      <p class="muted">
        Add a key to enable satellite view. Keep pay-as-you-go off in your ArcGIS account, so
        use past the free tier stops instead of billing. Elevation comes from Mapterhorn terrain
        tiles, kept on disk. Mapterhorn sees the contact and the area you ride in. Roads come from the map regions
        you import, read on this device only.
      </p>
    </div>
    <div hidden={active !== "Training calendar"}>
      <form onsubmit={saveCalendar}>
        <fieldset class="profile-form">
          <legend>Training calendar</legend>
          {#if calendarSet && !replacing}
            <span>Calendar set</span>
          {:else}
            <label for="calendar">Secret address in iCal format (Google Calendar: the calendar's settings, "Integrate calendar")</label>
            <input
              id="calendar"
              bind:this={calendarAddress}
              type="password"
              autocomplete="off"
              spellcheck="false"
              placeholder="https://calendar.google.com/calendar/ical/…/basic.ics"
              bind:value={calendarUrl}
            />
          {/if}
        </fieldset>
        <footer class="row trailing-actions profile-actions">
          {#if calendarSet && !replacing}
            <button type="button" onclick={forgetCalendar}>Forget</button>
            <button bind:this={calendarReplace} type="button" onclick={() => changeCalendarEdit(true)}>Replace</button>
          {:else}
            {#if replacing}<button type="button" onclick={() => changeCalendarEdit(false)}>Cancel</button>{/if}
            <button class="primary" type="submit" disabled={!calendarUrl.trim()}>Save calendar</button>
          {/if}
        </footer>
      </form>
      <p class="muted">
        Keep the address private. Anyone who has it can read every event on that calendar. Use a calendar
        only for training. It stays in this device's database and is only used to read the calendar from its
        host, when the app starts and on Refresh. Events without a "velocal-workout 1" block are ignored.
        Forget removes planned workouts. Completed and skipped workouts stay.
      </p>
    </div>
    <div hidden={active !== "Places"}>
      <form onsubmit={find}>
        <fieldset class="profile-form">
          <legend>Home place</legend>
          <label for="place">{nameSearch ? "Town, district or coordinates" : "Latitude, longitude"}</label>
          <input
            id="place"
            type="text"
            autocomplete="off"
            spellcheck="false"
            placeholder={nameSearch ? "Bremen, or 53.08, 8.80" : "53.08, 8.80"}
            bind:value={place}
            oninput={() => (found = null)}
          />
        </fieldset>
        <footer class="row trailing-actions profile-actions">
          {#if found}
            <span class="grow" role="status">{found.name} ({found.lat.toFixed(4)}, {found.lng.toFixed(4)})</span>
          {/if}
          <button class:primary={!found} type="submit" disabled={!place.trim()}>Find</button>
          {#if found}
            <button class="primary" type="button" onclick={saveHome}>Save home place</button>
          {/if}
        </footer>
      </form>
      <div class="row trailing-actions profile-actions">
        {#if home}
          <span class="grow">Home place: {home.name} ({home.lat.toFixed(4)}, {home.lng.toFixed(4)})</span>
          <button type="button" onclick={clearHome}>Clear home place</button>
        {:else}
          <span class="grow">Set a home place to center the maps near you.</span>
        {/if}
      </div>
      <p class="muted">
        Coordinates stay on this device. Map providers see the area you view.
        {#if nameSearch}
          Find sends place names to OpenStreetMap’s Nominatim (© OpenStreetMap contributors).
          Use a town or district, never a private address.
        {:else}
          Online place search is off. Enter decimal coordinates, then choose Find to check them locally.
        {/if}
      </p>
      <SavedPlaces {home} {found} />
    </div>
    {#if active === "Diagnostics"}<Diagnostics />{/if}
    {#if active === "About"}<About {busy} />{/if}
    <div hidden={active !== "Privacy"} class="privacy">
      <h2>On this device</h2>
      <p>Your profile, saved places, rides and sensor readings stay in local storage. FIT exports can contain location and heart rate. Share them carefully.</p>
      <p>Diagnostics keeps up to 200 recent app and trainer events locally.
        <button onclick={() => (active = "Diagnostics")}>Review event log</button>
      </p>
      <h2>Online services</h2>
      <p>Manual checks in About and optional automatic checks contact the public GitHub releases API. It does not send your profile, rides, or settings.</p>
      <p>OpenFreeMap and Mapterhorn see map areas. Geofabrik receives region requests and update checks. An optional contact can accompany requests.</p>
      <p>Satellite imagery uses Esri when configured. Calendar sync reads your private feed on startup and refresh. The satellite key and calendar address are stored in the local database without encryption.</p>
      <div class="row">
        <button onclick={() => (active = "Map services")}>Manage map services</button>
        <button onclick={() => (active = "Training calendar")}>Manage calendar</button>
      </div>
    </div>
  {/if}
</section>

<style>
  .privacy { max-width: 68ch; line-height: 1.55 }
  .privacy h2 { margin-top: 20px }
  .privacy p { color: var(--muted); margin: 8px 0 16px }
  .sections {
    padding-bottom: 16px;
    border-bottom: 1px solid var(--line);
    margin-bottom: 24px;
  }

  .sections button[aria-pressed="true"] {
    background: var(--accent);
    border-color: transparent;
    color: var(--on-accent);
  }

  .rider-fields {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(262px, 1fr));
    column-gap: 36px;
  }

  fieldset.profile-form {
    min-width: 0;
    grid-template-columns: minmax(180px, 1fr) minmax(0, 2fr);
    gap: 12px;
    margin-bottom: 16px;
  }

  .rider-fields fieldset {
    grid-template-columns: minmax(0, 1fr) 92px;
    margin-bottom: 24px;
  }

  .rider-fields .zones-form {
    grid-column: 1 / -1;
    grid-template-columns: repeat(auto-fit, minmax(124px, 1fr));
  }

  .profile-actions {
    margin-top: 16px;
  }

  .rider-fields > .profile-actions {
    grid-column: 1 / -1;
    margin-top: 0;
  }

  .zones-form input {
    margin-top: 6px;
  }

  .zone-suggestion {
    grid-column: 1 / -1;
    border-top: 1px solid var(--line);
    margin-top: 4px;
    padding-top: 14px;
  }

  .zone-suggestion summary {
    cursor: pointer;
  }

  .zone-suggestion p,
  .zone-inputs {
    margin: 12px 0;
  }

  .zone-inputs {
    display: grid;
    grid-template-columns: repeat(auto-fit, minmax(155px, 1fr));
    gap: 12px;
    max-width: 430px;
  }

  input {
    width: 100%;
    min-width: 0;
  }

  .muted {
    max-width: 72ch;
    margin-bottom: 0;
  }

  [role="status"] {
    color: var(--accent);
  }
</style>
