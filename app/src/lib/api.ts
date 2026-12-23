// The Rust commands. The webview sends ids and settings, never a grade or a path.
import type { Report } from "./report";
import { invoke } from "@tauri-apps/api/core";

export type Phase =
  | "idle"
  | "working"
  | "connecting"
  | "riding"
  | "paused"
  | "reconnecting"
  | "releasing"
  | "finished";

export interface State {
  phase: Phase;
  hud: boolean;
  generation: number;
  fake: boolean;
  name_search: boolean;
  message: string | null;
  route_id: number | null;
  workout_id: number | null;
  target_free: boolean | null;
  route_name: string;
  length_m: number;
  speed_kmh: number;
  power_3s_w: number;
  avg_power_w: number;
  w_per_kg: number;
  power_zone: number;
  cadence_rpm: number | null;
  hr_bpm: number | null;
  hr_zone: number | null;
  grade_pct: number;
  ascent_m: number;
  waiting: boolean;
  route_done: boolean;
  repeating: boolean;
  sim_only: boolean;
  last_trainer: string | null;
  last_control: "sim" | "erg" | "read" | null;
  workout_done: boolean;
  warning: string | null;
  notice: string | null;
  distance_m: number;
  elapsed_s: number;
  lat: number;
  lng: number;
  gear: string | null;
  /** Map zoom steps from the shifter buttons this ride. */
  zoom_steps: number;
  /** The last handlebar presses, oldest first; `seq` counts up for the whole app run. */
  pad: { seq: number; action: import("./controls").Button }[];
  target_w: number | null;
  next_w: number | null;
  block: number;
  blocks: number;
  block_left_s: number;
  intensity_pct: number;
  eased: boolean;
  /** Watts held outside a workout, if the rider switched ERG on. */
  hold_w: number | null;
  /** The trainer holds watts, so ERG may be switched on outside a workout. */
  holds_watts: boolean;
  link_losses: number;
  release_ok: boolean | null;
  fallbacks: string;
  session_id: number | null;
  free_ride: boolean;
  junctions: Junction[];
  offline: string | null;
  /** The imported map ends near the road ahead. */
  map_edge: boolean;
  /** A map download, file import or update in progress. */
  download: string | null;
  /** How far `download` is, 0 to 1; null when unknown. */
  download_progress: number | null;
  /** The number of a quit waiting for the rider's answer, confirmed with `quitSeen`. */
  quit_ask: number | null;
}

/** A handlebar button's action on the next junction: a way one to the right or to the left. */
export type Pad = "nextOption" | "prevOption";

/** An imported OpenStreetMap extract. */
export interface Region {
  name: string;
  source: string;
  south: number;
  west: number;
  north: number;
  east: number;
  data_unix: number | null;
  imported_unix: number;
  file_bytes: number;
  ways: number;
  area: boolean;
  remote_unix: number | null;
  checked_unix: number | null;
  newer_unix: number | null;
}

/** A downloaded file kept for the next import; `fetched_unix` is null with no record. */
export interface Download {
  name: string;
  source: string | null;
  bytes: number;
  fetched_unix: number | null;
}

/** A region on download.geofabrik.de. */
export interface Choice {
  name: string;
  url: string;
}

/** A downloaded region older than 30 days; `newer`: Geofabrik has a newer file. */
export interface Outdated {
  name: string;
  age_days: number;
  newer: boolean;
}

/** A way out of a junction. For the start of a free ride `angle_deg` is a compass bearing. */
export interface WayOut {
  name: string;
  angle_deg: number;
  straightest: boolean;
  turn_round: boolean;
  /** A point on the way about 40 m from the junction, for the map. */
  first_lat: number;
  first_lng: number;
}

/** A junction ahead on a free ride, nearest first. */
export interface Junction {
  node: number;
  lat: number;
  lng: number;
  distance_m: number;
  ways: WayOut[];
  chosen: number;
  queued: boolean;
  locked: boolean;
}

export interface FreeStart {
  lat: number;
  lng: number;
  ways: WayOut[];
}

/** What the trainer is told on a route. */
export type ControlMode =
  | { kind: "grade" }
  | { kind: "workout"; workout_id: number }
  | { kind: "target"; watts: number; free: boolean };

/** The "Trainer" choice shared by Routes and Free ride: `choice` is "grade", "target" or a workout's id. */
export interface Trainer {
  choice: string;
  watts: number;
  free: boolean;
}

export const controlOf = ({ choice, watts, free }: Trainer): ControlMode =>
  choice === "grade"
    ? { kind: "grade" }
    : choice === "target"
      ? { kind: "target", watts, free }
      : { kind: "workout", workout_id: Number(choice) };

export interface RouteInfo {
  id: number;
  name: string;
  length_m: number;
  ascent_m: number;
  /** Imported, a free ride's road, or one the rider kept from a free ride. */
  kind: "gpx" | "free_ride" | "saved";
  /** Rides on it that recorded something. */
  rides: number;
  last_ridden_unix: number | null;
}

export interface WorkoutInfo {
  id: number;
  name: string;
  seconds: number;
}

export interface Block {
  seconds: number;
  from_w: number | null;
  to_w: number | null;
  zone: number;
}

export interface BuiltRoute {
  token: number;
  geometry: Geometry;
  length_m: number;
  ascent_m: number;
  repeated_pct: number;
  out_and_back: boolean;
}

export interface Place extends Home {
  id: number;
  preferred: boolean;
}

export interface Geometry {
  circuit: boolean;
  line: [number, number][];
  elevation: [number, number][];
}

export interface Profile {
  rider_kg: number;
  bike_kg: number;
  ftp_w: number;
  cda: number;
  crr: number;
  difficulty: number;
  hr_zones_bpm: number[];
}

export interface Home {
  name: string;
  lat: number;
  lng: number;
}

export interface Settings {
  profile: Profile;
  trainer_name: string | null;
  hr_name: string | null;
  esri_key: string | null;
  contact: string;
  home: Home | null;
  /** A calendar address is saved. The address itself never comes back from Rust. */
  calendar_set: boolean;
  /** When the calendar was last read whole. */
  calendar_read_unix: number | null;
}

/** A workout planned in the rider's calendar. "Missed" is a planned one before today. */
/** A calendar read: the workouts it planned and the events it refused. */
export interface CalendarRead {
  workouts: number;
  skipped: Skipped[];
}

export interface Skipped {
  /** Local `YYYY-MM-DD`; null when the event's start does not read. */
  day: string | null;
  title: string;
  why: string;
}

export interface Planned {
  id: number;
  /** Local `YYYY-MM-DD`. */
  day: string;
  name: string;
  note: string;
  workout_id: number;
  status: "planned" | "done" | "skipped";
  /** The ride that did it; null when marked done by hand or not done. */
  session_id: number | null;
  seconds: number;
}

export interface Ridden {
  id: number;
  start_unix: number;
  route_name: string;
  route_id: number | null;
  /** Workouts started during the ride, in order, joined by ", ". Empty for none. */
  workouts: string;
  seconds: number;
  distance_m: number;
  avg_power_w: number;
  recording: boolean;
}

export interface TrainerCheck {
  simulated: boolean;
  mode: "erg" | "sim" | "read";
  watts: [number, number] | null;
  buttons: boolean;
  gears: boolean;
}

export interface Device {
  name: string;
  trainer: boolean;
  heart_rate: boolean;
}

export type InstalledApp = { version: string; revision: string | null };

// Both windows poll independently; only App handles quit and only Ride reads the pad.
export function pollState(update: (ride: State) => void, fail: (error: unknown) => void) {
  let polling = false;
  const poll = async () => {
    if (polling) return;
    polling = true;
    try {
      update(await api.state());
    } catch (e) {
      fail(e);
    } finally {
      polling = false;
    }
  };
  poll();
  const timer = setInterval(poll, 250);
  return () => clearInterval(timer);
}

export const api = {
  installedApp: () => invoke<InstalledApp>("installed_app"),
  checkAppUpdate: () => invoke<string | null>("check_app_update"),
  openAppReleases: () => invoke<void>("open_app_releases"),
  diagnostics: () => invoke<string>("read_diagnostics"),
  clearDiagnostics: () => invoke<void>("clear_diagnostics"),
  state: () => invoke<State>("get_state"),
  openHud: () => invoke<void>("open_hud"),
  closeHud: () => invoke<void>("close_hud"),
  dragHud: () => invoke<void>("drag_hud"),
  routes: () => invoke<RouteInfo[]>("routes"),
  importRoute: (name: string, gpx: string) => invoke<number>("import_route", { name, gpx }),
  /** Rust accepts only a saved free ride. */
  keepRoute: (routeId: number, name: string) => invoke<void>("keep_route", { routeId, name }),
  /** Rides keep their data and name. */
  deleteRoute: (routeId: number) => invoke<void>("delete_route", { routeId }),
  geometry: (routeId: number) => invoke<Geometry>("route_geometry", { routeId }),
  freeGeometry: () => invoke<Geometry | null>("free_geometry"),
  freeStart: (lat: number, lng: number) => invoke<FreeStart>("free_start", { lat, lng }),
  regions: () => invoke<Region[]>("map_regions"),
  /** Rust opens the file dialog. `area` is south, west, north, east. */
  importRegion: (area: [number, number, number, number] | null, section: {name: string; replace: boolean}) =>
    invoke<Region | null>("import_region", { area, section }),
  /** Resolves to what was freed, for the status line. */
  deleteRegion: (name: string) => invoke<string>("delete_region", { name }),
  mapChoices: () => invoke<Choice[]>("map_choices"),
  /** Rust accepts only download.geofabrik.de. */
  downloadRegion: (url: string, area: [number, number, number, number] | null, section: {name: string; replace: boolean}) =>
    invoke<Region>("download_region", { url, area, section }),
  downloadedFiles: () => invoke<Download[]>("downloaded_files"),
  /** Rust accepts only a name from the folder's listing. */
  deleteDownload: (name: string) => invoke<void>("delete_download", { name }),
  outdatedMaps: () => invoke<Outdated[]>("outdated_maps"),
  updateMaps: () => invoke<void>("update_maps"),
  startFree: (lat: number, lng: number, toward: number, control: ControlMode) =>
    invoke<void>("start_free", { lat, lng, toward, control }),
  chooseWay: (junction: number, way: number) => invoke<void>("choose_way", { junction, way }),
  workouts: () => invoke<WorkoutInfo[]>("workouts"),
  importWorkout: (fileName: string, text: string) => invoke<number>("import_workout", { fileName, text }),
  workoutBlocks: (workoutId: number) => invoke<Block[]>("workout_blocks", { workoutId }),
  startWorkout: (workoutId: number) => invoke<void>("start_workout", { workoutId }),
  endWorkout: () => invoke<void>("end_workout"),
  skipBlock: (block: number) => invoke<void>("skip_block", { block }),
  setIntensity: (percent: number) => invoke<void>("set_intensity", { percent }),
  stepTarget: (steps: number) => invoke<void>("step_target", { steps }),
  holdWatts: (on: boolean) => invoke<void>("hold_watts", { on }),
  /** Steps of 5 W: Rust keeps the range. */
  stepHold: (steps: number) => invoke<void>("step_hold", { steps }),
  settings: () => invoke<Settings>("get_settings"),
  saveProfile: (profile: Profile) => invoke<void>("save_profile", { profile }),
  saveServices: (esriKey: string, contact: string) => invoke<void>("save_services", { esriKey, contact }),
  /** Blank forgets the address and the entries still planned. */
  saveCalendar: (url: string) => invoke<void>("save_calendar", { url }),
  /** Resolves to the result line; fails with the "not refreshed" line. */
  readCalendar: () => invoke<CalendarRead>("read_calendar"),
  planned: (from: string, to: string) => invoke<Planned[]>("planned", { from, to }),
  /** Skip, Done or Undo: Rust checks the status. */
  setPlanned: (id: number, status: Planned["status"]) => invoke<void>("set_planned", { id, status }),
  findHome: (place: string) => invoke<Home>("find_home", { place }),
  saveHome: (home: Home) => invoke<void>("save_home", { home }),
  clearHome: () => invoke<void>("clear_home"),
  start: (routeId: number, control: ControlMode, repeat = false) => invoke<void>("start_ride", { routeId, control, repeat }),
  records: () => invoke<([number, number] | null)[]>("power_records"),
  report: (sessionId: number) => invoke<Report>("ride_report", { sessionId }),
  places: () => invoke<Place[]>("places"),
  savePlace: (id: number | null, point: Home, preferred: boolean) => invoke<void>("save_place", { id, point, preferred }),
  deletePlace: (id: number) => invoke<void>("delete_place", { id }),
  buildRoute: (start: [number, number], end: [number, number] | null, targetM: number | null) =>
    invoke<BuiltRoute>("build_route", { start, end, targetM }),
  startBuilt: (token: number, control: ControlMode, repeat: boolean) =>
    invoke<void>("start_built", { token, control, repeat }),
  pause: (generation: number, paused: boolean) => invoke<void>("set_paused", { generation, paused }),
  stop: (generation: number, cancel = false) => invoke<void>("stop_ride", { generation, cancel }),
  quitSeen: (ask: number) => invoke<void>("quit_seen", { ask }),
  cancelQuit: () => invoke<void>("cancel_quit"),
  close: (generation: number, warning = false) => invoke<void>("close_ride", { generation, warning }),
  retry: (retry: number) => invoke<void>("release_resistance", { retry }),
  release: () => invoke<void>("release_resistance"),
  quit: () => invoke<void>("quit"),
  checkTrainer: () => invoke<TrainerCheck>("check_trainer"),
  scan: () => invoke<Device[]>("scan_devices"),
  useDevices: (trainer: string | null, heartRate: string | null) =>
    invoke<void>("use_devices", { trainer, heartRate }),
  history: () => invoke<Ridden[]>("history"),
  interrupted: () => invoke<Ridden[]>("interrupted_rides"),
  dismiss: (sessionId: number) => invoke<void>("dismiss_ride", { sessionId }),
  export: (sessionId: number) => invoke<string>("export_ride", { sessionId }),
  reveal: (sessionId: number) => invoke<void>("reveal_export", { sessionId }),
};

export const km = (metres: number) => (metres / 1000).toFixed(2);

export const when = (unix: number) =>
  new Date(unix * 1000).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });

/** Minutes and seconds, for blocks. */
export const short = (seconds: number) =>
  `${Math.floor(seconds / 60)}:${String(seconds % 60).padStart(2, "0")}`;

export const clock = (seconds: number) => {
  const two = (n: number) => String(n).padStart(2, "0");
  const h = Math.floor(seconds / 3600);
  return `${h}:${two(Math.floor(seconds / 60) % 60)}:${two(seconds % 60)}`;
};
