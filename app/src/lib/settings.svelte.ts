// The saved settings, one copy for every screen: read once at start and again after each save,
// so FTP, devices, home and the rest show the same everywhere without a reload.
import { api, type Settings } from "./api";

export const saved = $state<{ settings: Settings | null }>({ settings: null });

let reading: Promise<Settings> | null = null;

/** Reads the settings from Rust. Call after every successful save. */
export async function refreshSettings(): Promise<Settings> {
  const settings = await api.settings();
  saved.settings = settings;
  return settings;
}

/** The settings, read from Rust only when not read yet. */
export function loadSettings(): Promise<Settings> {
  if (saved.settings) return Promise.resolve(saved.settings);
  return (reading ??= refreshSettings().finally(() => (reading = null)));
}
