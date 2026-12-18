import { api } from "./api";

const KEY = "velocal-auto-check-updates";

export const appUpdates = $state({
  autoCheck: false,
  attempted: false,
  checking: false,
  latest: null as string | null,
  status: "",
});

export function loadUpdatePreference() {
  try {
    appUpdates.autoCheck = localStorage.getItem(KEY) === "true";
  } catch {
    // If preferences are unavailable, don't enable a background request.
  }
}

export function saveUpdatePreference(enabled: boolean) {
  try {
    localStorage.setItem(KEY, String(enabled));
    appUpdates.autoCheck = enabled;
  } catch {
    appUpdates.status = "Couldn’t save the automatic check preference.";
  }
}

export async function checkForUpdate(automatic = false) {
  if (appUpdates.checking) return;
  // A single startup attempt (including a manual one). Offline failure does
  // not trigger later retries. The trainer state is also checked in Rust.
  appUpdates.attempted = true;
  appUpdates.checking = true;
  if (!automatic) appUpdates.status = "Checking GitHub for updates…";
  try {
    appUpdates.latest = await api.checkAppUpdate();
    if (!automatic) appUpdates.status = appUpdates.latest ? "" : "No newer release found for this version.";
  } catch (error) {
    if (!automatic) {
      appUpdates.status = typeof error === "string" ? error : "Couldn’t check for updates. Try again when you’re online.";
    }
  } finally {
    appUpdates.checking = false;
  }
}
