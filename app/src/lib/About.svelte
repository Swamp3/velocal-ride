<script lang="ts">
  import { onMount } from "svelte";
  import { api, type InstalledApp } from "./api";
  import { appUpdates, checkForUpdate, saveUpdatePreference } from "./app-updates.svelte";

  let { busy }: { busy: boolean } = $props();

  let installed = $state<InstalledApp | null>(null);
  let versionUnavailable = $state(false);
  let opening = $state(false);
  let openingStatus = $state("");

  onMount(() => {
    void api.installedApp().then(
      (app) => { installed = app; },
      () => { versionUnavailable = true; },
    );
  });

  async function openReleases() {
    if (busy || opening || appUpdates.checking) return;
    opening = true;
    try {
      await api.openAppReleases();
      openingStatus = "Opened the GitHub releases page in your browser.";
    } catch (error) {
      openingStatus = typeof error === "string" ? error : "Couldn’t open the releases page in your browser.";
    } finally {
      opening = false;
    }
  }
</script>

<section class="about" aria-labelledby="about-heading">
  <h2 id="about-heading">About Velocal Ride</h2>
  <p>Installed version: <strong>{installed?.version ?? (versionUnavailable ? "Unavailable" : "Loading…")}</strong></p>
  {#if installed?.revision}<p>Build <code>{installed.revision}</code></p>{/if}
  <label class="row">
    <input type="checkbox" checked={appUpdates.autoCheck} onchange={(event) => saveUpdatePreference(event.currentTarget.checked)} />
    Check for updates automatically
  </label>
  <p class="muted">If enabled, Velocal Ride checks GitHub once each launch when idle. It never downloads, installs, or restarts itself.</p>
  {#if busy}
    <p class="muted">You can check for updates after the ride ends.</p>
  {/if}
  {#if appUpdates.latest}<p><strong>New version available: {appUpdates.latest}</strong></p>{/if}
  <p class="notice" role="status">{appUpdates.status}</p>
  {#if openingStatus}<p role="status">{openingStatus}</p>{/if}
  <footer class="row">
    {#if appUpdates.latest}
      <button disabled={busy || appUpdates.checking || opening} onclick={openReleases}>View releases on GitHub</button>
    {/if}
    <button class="primary" disabled={busy || appUpdates.checking || opening || !installed} aria-busy={appUpdates.checking} onclick={() => { openingStatus = ""; void checkForUpdate(); }}>
      {appUpdates.checking ? "Checking…" : "Check for updates"}
    </button>
  </footer>
</section>

<style>
  .about { max-width: 62ch; }
  .notice { min-height: 1.5em; }
  footer { justify-content: flex-end; flex-wrap: wrap; }
</style>
