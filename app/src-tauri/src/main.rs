//! The desktop app. The ride runs in `controller`; this file connects it to the
//! window, the menu and the operating system.

// A console window beside the app could be closed mid-ride, which skips the release.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod controller;
mod diagnostics;
mod fetch;
mod hud;
mod maps;
mod updates;
// No review or keychain commands in the desktop alpha. Retain the schema tests.
#[cfg(test)]
#[allow(dead_code)]
mod review;

use anyhow::{Context, Result};
use controller::{
    Config, ControlMode, Controller, Device, Download, FreeStart, Mode, Outdated, State,
};
use maps::Choice;
use ride_core::profile::Profile;
use ride_core::road::Bounds;
use ride_core::route::Route;
use ride_core::workout::Workout;
use serde::Serialize;
use std::sync::Arc;
use store::roads::Region;
use store::{Home, Planned, Ridden, RouteInfo, Settings, WorkoutInfo};
#[cfg(target_os = "macos")]
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Manager, RunEvent, WindowEvent};
use trainer::control::TARGET_WATTS;
use trainer::shutdown::Shutdown;

type Ctl<'a> = tauri::State<'a, Arc<Controller>>;
/// Errors reach the webview as text.
type Reply<T> = Result<T, String>;

fn text(error: anyhow::Error) -> String {
    diagnostics::record(diagnostics::Event::CommandFailed);
    format!("{error:#}")
}

#[derive(Serialize)]
struct Geometry {
    circuit: bool,
    /// Longitude, latitude.
    line: Vec<[f64; 2]>,
    /// Distance and altitude in metres.
    elevation: Vec<[f64; 2]>,
}

/// One block of a workout, as the chart draws it.
#[derive(Serialize)]
struct Block {
    seconds: u32,
    /// At the start and the end. `None` for a free block.
    from_w: Option<u16>,
    to_w: Option<u16>,
    /// The power zone of the block's middle, 0 for a free block.
    zone: u8,
}

// No command takes a grade or a path: a map file is chosen in a dialog Rust opens.
// The watts of an ERG target are kept within the trainer's range in Rust.

#[tauri::command]
fn get_state(app: AppHandle, controller: Ctl) -> State {
    window_state(&controller, app.get_webview_window("hud").is_some())
}

fn window_state(controller: &Controller, hud: bool) -> State {
    let mut state = controller.state();
    state.hud = hud;
    state
}

#[tauri::command(async)]
fn routes(controller: Ctl) -> Reply<Vec<RouteInfo>> {
    controller.store().and_then(|s| s.routes()).map_err(text)
}

#[tauri::command(async)]
fn import_route(controller: Ctl, name: String, gpx: String) -> Reply<i64> {
    controller
        .store()
        .and_then(|s| s.import_route(&name, &gpx))
        .map_err(text)
}

/// A saved free ride's road becomes one of the rider's routes, under this name.
#[tauri::command(async)]
fn keep_route(controller: Ctl, route_id: i64, name: String) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.keep_route(route_id, &name))
        .map_err(text)
}

#[tauri::command(async)]
fn delete_route(controller: Ctl, route_id: i64) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.delete_route(route_id))
        .map_err(text)
}

#[tauri::command(async)]
fn route_geometry(controller: Ctl, route_id: i64) -> Reply<Geometry> {
    let (_, route) = controller
        .store()
        .and_then(|s| s.route(route_id))
        .map_err(text)?;
    Ok(geometry(&route))
}

fn geometry(route: &Route) -> Geometry {
    // At most `limit` points, about 10 m apart where that fits.
    let sample = |limit: usize| {
        let steps = ((route.length_m() / 10.0).ceil() as usize).clamp(1, limit);
        (0..=steps).map(move |i| {
            let distance = route.length_m() * i as f64 / steps as f64;
            (distance, route.at(distance))
        })
    };
    Geometry {
        circuit: route.is_circuit(),
        // The map follows it at street zoom, so it is not capped: it would cut corners.
        line: sample(usize::MAX).map(|(_, p)| [p.lng, p.lat]).collect(),
        // Enough for the screen, whatever the length of the route.
        elevation: sample(1000).map(|(d, p)| [d, p.altitude_m]).collect(),
    }
}

/// A free ride's road so far, for the map. `None` before one starts.
#[tauri::command(async)]
fn free_geometry(controller: Ctl) -> Option<Geometry> {
    controller.free_route().map(|route| geometry(&route))
}

#[tauri::command(async)]
fn map_regions(controller: Ctl) -> Reply<Vec<Region>> {
    controller.regions().map_err(text)
}

/// Asks for a `.osm.pbf` file and imports it; only roads reaching into `area`
/// (south, west, north, east) if given. `None` when no file was chosen.
#[tauri::command(async)]
fn import_region(
    controller: Ctl,
    area: Option<[f64; 4]>,
    section: controller::Section,
) -> Reply<Option<Region>> {
    let Some(path) = choose_map_file().map_err(text)? else {
        return Ok(None);
    };
    controller
        .import_region(&path, area.map(bounds), section)
        .map(Some)
        .map_err(text)
}

/// Geofabrik's regions, for the picker.
#[tauri::command(async)]
fn map_choices(controller: Ctl) -> Reply<Vec<Choice>> {
    controller.map_choices().map_err(text)
}

/// Downloads a region from download.geofabrik.de; only that host, checked in Rust.
#[tauri::command(async)]
fn download_region(
    controller: Ctl,
    url: String,
    area: Option<[f64; 4]>,
    section: controller::Section,
) -> Reply<Region> {
    controller
        .download_region(&url, area.map(bounds), section)
        .map_err(text)
}

/// The kept downloads, for the Maps tab.
#[tauri::command(async)]
fn downloaded_files(controller: Ctl) -> Reply<Vec<Download>> {
    controller.downloads().map_err(text)
}

#[tauri::command(async)]
fn delete_download(controller: Ctl, name: String) -> Reply<()> {
    controller.delete_download(&name).map_err(text)
}

#[tauri::command(async)]
fn outdated_maps(controller: Ctl) -> Reply<Vec<Outdated>> {
    controller.outdated_maps().map_err(text)
}

#[tauri::command(async)]
fn update_maps(controller: Ctl) -> Reply<()> {
    controller.update_maps().map_err(text)
}

#[tauri::command(async)]
fn delete_region(controller: Ctl, name: String) -> Reply<String> {
    controller.delete_region(&name).map_err(text)
}

fn bounds([south, west, north, east]: [f64; 4]) -> Bounds {
    Bounds {
        south,
        west,
        north,
        east,
    }
}

/// Keep local paths out of webview messages, and only open a file chosen by the rider.
#[cfg(any(windows, target_os = "macos"))]
fn choose_map_file() -> Result<Option<std::path::PathBuf>> {
    Ok(rfd::FileDialog::new()
        .set_title("Choose a .osm.pbf map file")
        .add_filter("OpenStreetMap", &["pbf"])
        .pick_file())
}

// rfd's GTK backend needs an older GTK binding than this Tauri version.
#[cfg(target_os = "linux")]
fn choose_map_file() -> Result<Option<std::path::PathBuf>> {
    use std::os::unix::ffi::OsStringExt;
    let output = std::process::Command::new("zenity")
        .args([
            "--file-selection",
            "--title=Choose a .osm.pbf map file",
            "--file-filter=*.pbf",
        ])
        .output()
        .context("Install Zenity to choose a local map file, or download a region in Maps")?;
    if output.status.code() == Some(1) {
        return Ok(None);
    }
    anyhow::ensure!(output.status.success(), "Could not open the file dialog");
    let mut path = output.stdout;
    if path.last() == Some(&b'\n') {
        path.pop();
    }
    Ok(Some(std::ffi::OsString::from_vec(path).into()))
}

/// Where a click on the start map lands on a road, from the imported regions.
#[tauri::command(async)]
fn free_start(controller: Ctl, lat: f64, lng: f64) -> Reply<FreeStart> {
    controller.free_start(lat, lng).map_err(text)
}

#[tauri::command(async)]
fn start_free(
    controller: Ctl,
    lat: f64,
    lng: f64,
    toward: usize,
    control: ControlMode,
) -> Reply<()> {
    controller
        .start_free(lat, lng, toward, control)
        .map_err(text)
}

/// A way out of a junction ahead, by its node and index. Rust checks both.
#[tauri::command]
fn choose_way(controller: Ctl, junction: i64, way: usize) {
    controller.choose(junction, way);
}

#[tauri::command(async)]
fn workouts(controller: Ctl) -> Reply<Vec<WorkoutInfo>> {
    controller.store().and_then(|s| s.workouts()).map_err(text)
}

#[tauri::command(async)]
fn import_workout(controller: Ctl, file_name: String, text: String) -> Reply<i64> {
    controller
        .store()
        .and_then(|s| s.import_workout(&file_name, &text))
        .map_err(self::text)
}

#[tauri::command(async)]
fn workout_blocks(controller: Ctl, workout_id: i64) -> Reply<Vec<Block>> {
    controller
        .store()
        .and_then(|s| Ok(blocks(s.workout(workout_id)?, s.settings()?.profile)))
        .map_err(text)
}

fn blocks(workout: Workout, profile: Profile) -> Vec<Block> {
    let (low, high) = (
        f64::from(*TARGET_WATTS.start()),
        f64::from(*TARGET_WATTS.end()),
    );
    // The ride's own sums, so the chart shows what a ride would ask.
    let watts = |i, into| {
        workout
            .watts(i, into, profile.ftp_w)
            .map(|w| w.clamp(low, high).round() as u16)
    };
    workout
        .blocks
        .iter()
        .enumerate()
        .map(|(i, block)| {
            let (from_w, to_w) = (watts(i, 0), watts(i, block.seconds));
            Block {
                seconds: block.seconds,
                from_w,
                to_w,
                zone: from_w
                    .zip(to_w)
                    .map_or(0, |(a, b)| profile.power_zone((a + b) / 2)),
            }
        })
        .collect()
}

/// Steps, never watts: the limits stay in Rust.
#[tauri::command]
fn step_target(controller: Ctl, steps: i8) {
    controller.step_target(steps);
}

#[tauri::command]
fn hold_watts(controller: Ctl, on: bool) -> Reply<()> {
    controller.hold(on).map_err(text)
}

/// Steps of 5 W, never watts.
#[tauri::command]
fn step_hold(controller: Ctl, steps: i8) {
    controller.step_hold(steps);
}

#[tauri::command(async)]
fn start_workout(controller: Ctl, workout_id: i64) -> Reply<()> {
    controller.start_workout(workout_id).map_err(text)
}

#[tauri::command]
fn end_workout(controller: Ctl) -> Reply<()> {
    controller.end_workout().map_err(text)
}

#[tauri::command]
fn skip_block(controller: Ctl, block: u32) {
    controller.skip(block);
}

#[tauri::command]
fn set_intensity(controller: Ctl, percent: u16) {
    controller.intensity(percent);
}

#[tauri::command(async)]
fn get_settings(controller: Ctl) -> Reply<Settings> {
    controller.store().and_then(|s| s.settings()).map_err(text)
}

#[tauri::command(async)]
fn save_profile(controller: Ctl, profile: Profile) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.save_profile(&profile))
        .map_err(text)
}

/// The rider's own Esri key and contact. Blank forgets one.
#[tauri::command(async)]
fn save_services(controller: Ctl, esri_key: String, contact: String) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.save_services(&esri_key, &contact))
        .map_err(text)
}

/// The calendar's secret ICS address. Blank forgets it and the entries still planned.
/// Never sent back to the page.
#[tauri::command(async)]
fn save_calendar(controller: Ctl, url: String) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.save_calendar(&url))
        .map_err(text)
}

/// Reads the calendar feed; the result or failure line names only its host.
#[tauri::command(async)]
fn read_calendar(controller: Ctl) -> Reply<store::CalendarRead> {
    controller.read_calendar().map_err(text)
}

/// Planned workouts from `from` to `to`, `YYYY-MM-DD`, both included.
#[tauri::command(async)]
fn planned(controller: Ctl, from: String, to: String) -> Reply<Vec<Planned>> {
    controller
        .store()
        .and_then(|s| s.planned(&from, &to))
        .map_err(text)
}

/// Skip, Done or Undo by hand: `skipped`, `done` or `planned`, checked in Rust.
#[tauri::command(async)]
fn set_planned(controller: Ctl, id: i64, status: String) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.set_planned(id, &status))
        .map_err(text)
}

#[tauri::command(async)]
fn places(controller: Ctl) -> Reply<Vec<store::places::Place>> {
    controller.store().and_then(|s| s.places()).map_err(text)
}

#[tauri::command(async)]
fn save_place(controller: Ctl, id: Option<i64>, point: Home, preferred: bool) -> Reply<()> {
    controller
        .store()
        .and_then(|mut s| s.save_place(id, point, preferred))
        .map_err(text)
}

#[tauri::command(async)]
fn delete_place(controller: Ctl, id: i64) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.delete_place(id))
        .map_err(text)
}

/// Looks a typed place up for the Home place box. Saves nothing.
#[tauri::command(async)]
fn find_home(controller: Ctl, place: String) -> Reply<Home> {
    controller.find_home(&place).map_err(text)
}

#[tauri::command(async)]
fn save_home(controller: Ctl, home: Home) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.save_home(Some(&home)))
        .map_err(text)
}

#[tauri::command(async)]
fn clear_home(controller: Ctl) -> Reply<()> {
    controller
        .store()
        .and_then(|s| s.save_home(None))
        .map_err(text)
}

#[tauri::command(async)]
fn start_ride(
    controller: Ctl,
    route_id: i64,
    control: ControlMode,
    repeat: Option<bool>,
) -> Reply<()> {
    if repeat.unwrap_or(false) {
        controller
            .start_repeating(route_id, control, true)
            .map_err(text)
    } else {
        controller.start(route_id, control).map_err(text)
    }
}

#[tauri::command(async)]
fn build_route(
    controller: Ctl,
    start: [f64; 2],
    end: Option<[f64; 2]>,
    target_m: Option<f64>,
) -> Reply<controller::planner::BuiltRoute> {
    controller.build_route(start, end, target_m).map_err(text)
}

#[tauri::command(async)]
fn start_built(controller: Ctl, token: u32, control: ControlMode, repeat: bool) -> Reply<()> {
    controller.start_built(token, control, repeat).map_err(text)
}

#[tauri::command(async)]
fn power_records(controller: Ctl) -> Reply<[Option<(i64, f64)>; 4]> {
    controller
        .store()
        .and_then(|store| store.records())
        .map_err(text)
}

#[tauri::command(async)]
fn ride_report(controller: Ctl, session_id: i64) -> Reply<store::Report> {
    controller
        .store()
        .and_then(|s| s.report(session_id))
        .map_err(text)
}

#[tauri::command]
fn set_paused(controller: Ctl, generation: u32, paused: bool) -> Reply<()> {
    controller.pause(generation, paused).map_err(text)
}

#[tauri::command]
fn stop_ride(controller: Ctl, generation: u32, cancel: bool) -> Reply<()> {
    controller.stop_ride(generation, cancel).map_err(text)
}

#[tauri::command]
fn close_ride(controller: Ctl, generation: u32, warning: bool) {
    controller.dismiss(generation, warning);
}

// Build off the event thread: a synchronous window creation can deadlock on Windows.
#[tauri::command(async)]
fn open_hud(app: AppHandle, controller: Ctl) -> Reply<()> {
    hud::open(&app, controller.state().phase).map_err(text)
}

#[tauri::command]
fn close_hud(app: AppHandle) -> Reply<()> {
    app.get_webview_window("hud")
        .map_or(Ok(()), |hud| hud.close())
        .map_err(|e| text(e.into()))
}

#[tauri::command]
fn drag_hud(window: tauri::WebviewWindow) -> Reply<()> {
    hud::drag(window).map_err(text)
}

/// The Quit button and "Stop and quit": ends any ride and releases the trainer first. Stays
/// open when that failed.
#[tauri::command(async)]
fn quit(app: AppHandle, controller: Ctl) -> Reply<()> {
    controller.quit().map_err(text)?;
    app.exit(0);
    Ok(())
}

/// The page shows quit question number `ask`.
#[tauri::command]
fn quit_seen(controller: Ctl, ask: u32) {
    controller.quit_seen(ask);
}

#[tauri::command]
fn cancel_quit(controller: Ctl) {
    controller.cancel_quit();
}

type Invoke = tauri::ipc::Invoke<tauri::Wry>;

fn restrict_hud(handle: impl Fn(Invoke) -> bool) -> impl Fn(Invoke) -> bool {
    move |invoke| {
        let message = &invoke.message;
        (is_main(message.webview_ref().label()) || hud::allows(message.command())) && handle(invoke)
    }
}

fn is_main(label: &str) -> bool {
    label == "main"
}

/// Whether a quit by the rider may exit now. During a ride or job the window asks first.
fn may_quit(app: &AppHandle) -> bool {
    let controller = app.state::<Arc<Controller>>();
    let Some(window) = app.get_webview_window("main") else {
        // Nobody left to ask.
        controller.stop();
        return !controller.holds_exit();
    };
    let now = controller.ask_quit();
    if !now {
        let _ = window.unminimize();
        let _ = window.show();
        let _ = window.set_focus();
    }
    now
}

#[tauri::command(async)]
fn release_resistance(
    controller: Ctl,
    window: tauri::WebviewWindow,
    retry: Option<u32>,
) -> Reply<()> {
    if retry.is_none() && !is_main(window.label()) {
        return Err("The HUD can only retry a failed release.".into());
    }
    controller.release(retry).map_err(text)
}

#[tauri::command(async)]
fn history(controller: Ctl) -> Reply<Vec<Ridden>> {
    controller.store().and_then(|s| s.history()).map_err(text)
}

#[tauri::command(async)]
fn interrupted_rides(controller: Ctl) -> Reply<Vec<Ridden>> {
    controller.interrupted().map_err(text)
}

#[tauri::command(async)]
fn dismiss_ride(controller: Ctl, session_id: i64) -> Reply<()> {
    controller.forget(session_id).map_err(text)
}

#[tauri::command(async)]
fn export_ride(controller: Ctl, session_id: i64) -> Reply<String> {
    let path = controller.export(session_id).map_err(text)?;
    Ok(path.display().to_string())
}

#[tauri::command(async)]
fn reveal_export(controller: Ctl, session_id: i64) -> Reply<()> {
    let path = controller.export(session_id).map_err(text)?;
    let folder = path.parent().ok_or("Missing export folder")?;
    #[cfg(target_os = "macos")]
    let manager = "open";
    #[cfg(windows)]
    let manager = "explorer.exe";
    #[cfg(target_os = "linux")]
    let manager = "xdg-open";
    // The path is built by Rust. No command line is accepted from the webview.
    let mut command = std::process::Command::new(manager);
    #[cfg(target_os = "macos")]
    command.arg("-R").arg(&path);
    #[cfg(not(target_os = "macos"))]
    command.arg(folder);
    command.status().map_err(|e| {
        format!(
            "Saved to {}. Could not open the folder: {e}",
            folder.display()
        )
    })?;
    Ok(())
}

#[tauri::command]
async fn check_trainer(controller: Ctl<'_>) -> Reply<controller::TrainerCheck> {
    let check = controller.check_trainer().map_err(text)?;
    check
        .await
        .map_err(|_| "The trainer check stopped".to_string())?
        .map_err(text)
}

#[tauri::command]
async fn scan_devices(controller: Ctl<'_>) -> Reply<Vec<Device>> {
    let devices = controller.scan().map_err(text)?;
    let stopped = |_| "the scan stopped".to_string();
    devices.await.map_err(stopped)?.map_err(text)
}

/// Remembers which devices to use, by name. `None` forgets one.
#[tauri::command(async)]
fn use_devices(controller: Ctl, trainer: Option<String>, heart_rate: Option<String>) -> Reply<()> {
    let short = |name: String| name.chars().take(100).collect::<String>();
    let (trainer, heart_rate) = (trainer.map(short), heart_rate.map(short));
    controller
        .store()
        .and_then(|s| s.save_devices(trainer.as_deref(), heart_rate.as_deref()))
        .map_err(text)
}

/// Only the app's own pages. `localhost` is the dev server.
fn allowed(url: &tauri::Url) -> bool {
    let origin = (url.scheme(), url.host_str(), url.port());
    origin == ("tauri", Some("localhost"), None)
        || (cfg!(windows) && origin == ("http", Some("tauri.localhost"), None))
        || (tauri::is_dev() && origin == ("http", Some("localhost"), Some(5173)))
}

/// Anything starting with "fake" is fake, and so is every development build:
/// `tauri dev` restarts the process on a change, which would skip the release.
fn mode(trainer: Option<&str>, dev: bool, demo: bool) -> Mode {
    if demo {
        return Mode::Fake;
    }
    match trainer {
        Some(name) if name.starts_with("fake-drop") => Mode::FakeDrop,
        Some(name) if name.starts_with("fake-sim") => Mode::FakeSim,
        Some(name) if name.starts_with("fake-pad") => Mode::FakePad,
        Some(name) if name.starts_with("fake-asleep") => Mode::FakeAsleep(1),
        Some(name) if name.starts_with("fake") => Mode::Fake,
        _ if dev => Mode::Fake,
        _ => Mode::Real,
    }
}

fn config() -> Result<Config> {
    let mode = mode(
        std::env::var("TRAINER").ok().as_deref(),
        tauri::is_dev(),
        std::env::args_os().skip(1).any(|arg| arg == "--demo"),
    );
    let export_dir = dirs::download_dir()
        .or_else(|| dirs::home_dir().map(|home| home.join("Downloads")))
        .context("No Downloads folder available")?;
    let database = match mode {
        Mode::Real => "rides.db",
        Mode::Fake | Mode::FakeDrop | Mode::FakeSim | Mode::FakePad | Mode::FakeAsleep(_) => {
            "fake.db"
        }
    };
    Ok(Config {
        mode,
        database: store::data_dir()?.join(database),
        export_dir,
    })
}

/// The standard Quit item skips Tauri's exit events, so Quit is our own.
#[cfg(target_os = "macos")]
fn menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let quit = MenuItem::with_id(app, "quit", "Quit Velocal Ride", true, Some("CmdOrCtrl+Q"))?;
    let application = Submenu::with_items(
        app,
        "Velocal Ride",
        true,
        &[
            &PredefinedMenuItem::hide(app, None)?,
            &PredefinedMenuItem::hide_others(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &quit,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        "Edit",
        true,
        &[
            &PredefinedMenuItem::undo(app, None)?,
            &PredefinedMenuItem::redo(app, None)?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, None)?,
            &PredefinedMenuItem::copy(app, None)?,
            &PredefinedMenuItem::paste(app, None)?,
            &PredefinedMenuItem::select_all(app, None)?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        "Window",
        true,
        &[
            &PredefinedMenuItem::minimize(app, None)?,
            &PredefinedMenuItem::close_window(app, None)?,
        ],
    )?;
    Menu::with_items(app, &[&application, &edit, &window])
}

/// Releases and exits on Unix signals or Windows console events.
fn watch_signals(app: AppHandle, controller: Arc<Controller>) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    // Registered here, before any ride can start.
    let guard = runtime.enter();
    let mut shutdown = Shutdown::register()?;
    drop(guard);
    std::thread::spawn(move || {
        // A loop: an exit refused because a connect outlasts the wait can be asked again.
        loop {
            runtime.block_on(shutdown.wait());
            controller.shutdown();
            app.exit(0);
        }
    });
    Ok(())
}

/// A Windows release build has no console, so what stops the app is shown in a dialog.
#[cfg(windows)]
fn show_error(text: &str) {
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Velocal Ride stopped")
        .set_description(text)
        .show();
}

fn main() -> Result<()> {
    // Tauri panics when it cannot open the window.
    #[cfg(windows)]
    {
        let print = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |panic| {
            print(panic);
            if std::thread::current().name() == Some("main") {
                show_error(&format!(
                    "{panic}\n\nIf you were riding, the pedals may be heavy. \
                     Reopen the app and press Release resistance."
                ));
            }
        }));
    }
    let result = run();
    #[cfg(windows)]
    if let Err(e) = &result {
        show_error(&format!("{e:#}"));
    }
    result
}

fn run() -> Result<()> {
    let config = config()?;
    diagnostics::start(
        config.database.with_file_name("diagnostics.json"),
        config.mode != Mode::Real,
    );
    let controller = Arc::new(Controller::new(config)?);
    let builder = tauri::Builder::default();
    #[cfg(target_os = "macos")]
    let builder = builder.menu(menu);
    let app = builder
        .plugin(
            tauri::plugin::Builder::<tauri::Wry>::new("stay-here")
                .on_navigation(|_, url| allowed(url))
                .build(),
        )
        .manage(controller.clone())
        .on_menu_event(|app, event| {
            if event.id() == "quit" && may_quit(app) {
                app.exit(0);
            }
        })
        // The red button, Cmd-W and Alt-F4. Handled here so a dead webview cannot matter.
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. }
                if is_main(window.label()) && !may_quit(window.app_handle()) =>
            {
                api.prevent_close()
            }
            WindowEvent::Destroyed if is_main(window.label()) => {
                if let Some(hud) = window.get_webview_window("hud") {
                    let _ = hud.destroy();
                }
            }
            #[cfg(target_os = "macos")]
            WindowEvent::Destroyed if window.label() == "hud" => hud::panel::close(),
            _ => {}
        })
        .invoke_handler(restrict_hud(tauri::generate_handler![
            get_state,
            updates::installed_app,
            updates::check_app_update,
            updates::open_app_releases,
            open_hud,
            close_hud,
            drag_hud,
            diagnostics::read_diagnostics,
            diagnostics::clear_diagnostics,
            routes,
            import_route,
            keep_route,
            delete_route,
            route_geometry,
            free_geometry,
            free_start,
            start_free,
            map_regions,
            import_region,
            delete_region,
            downloaded_files,
            delete_download,
            map_choices,
            download_region,
            outdated_maps,
            update_maps,
            choose_way,
            get_settings,
            save_profile,
            save_services,
            save_calendar,
            read_calendar,
            planned,
            set_planned,
            find_home,
            places,
            save_place,
            delete_place,
            save_home,
            clear_home,
            start_ride,
            build_route,
            start_built,
            ride_report,
            power_records,
            workouts,
            import_workout,
            workout_blocks,
            step_target,
            hold_watts,
            step_hold,
            start_workout,
            end_workout,
            skip_block,
            set_intensity,
            set_paused,
            stop_ride,
            close_ride,
            release_resistance,
            quit,
            quit_seen,
            cancel_quit,
            history,
            interrupted_rides,
            dismiss_ride,
            export_ride,
            reveal_export,
            scan_devices,
            check_trainer,
            use_devices,
        ]))
        .setup({
            let controller = controller.clone();
            move |app| Ok(watch_signals(app.handle().clone(), controller)?)
        })
        .build(tauri::generate_context!())?;

    app.run(move |app, event| match event {
        // The last window is gone or the system asks.
        RunEvent::ExitRequested {
            code: None, api, ..
        } => {
            if !may_quit(app) {
                api.prevent_exit();
            }
        }
        // Our own exit, e.g. after a signal, while the trainer is still in use.
        RunEvent::ExitRequested { api, .. } if controller.holds_exit() => {
            api.prevent_exit();
            controller.stop();
        }
        // Dock Quit and logout cannot be prevented: hold them until released.
        RunEvent::Exit => {
            controller.shutdown();
            diagnostics::close();
        }
        _ => {}
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hud_is_only_opened_during_a_ride_and_never_handles_quit() {
        use controller::Phase::*;
        for phase in [Connecting, Riding, Reconnecting, Paused, Releasing] {
            assert!(hud::can_open(phase));
        }
        for phase in [Idle, Working, Finished] {
            assert!(!hud::can_open(phase));
        }
        for cmd in [
            "quit_seen",
            "quit",
            "cancel_quit",
            "close_ride",
            "open_hud",
            "start_ride",
            "installed_app",
            "check_app_update",
            "open_app_releases",
        ] {
            assert!(!hud::allows(cmd));
        }
        assert!(hud::allows("close_hud"));
        assert!(hud::allows("stop_ride"));
    }

    #[test]
    fn only_closing_main_can_ask_to_quit() {
        assert!(is_main("main"));
        assert!(!is_main("hud"));
        assert!(!is_main("other"));
    }

    #[test]
    fn only_a_release_build_without_fake_touches_bluetooth() {
        assert_eq!(mode(None, false, true), Mode::Fake);
        assert_eq!(mode(Some("KICKR BIKE"), false, true), Mode::Fake);
        assert_eq!(mode(Some("fake-drop"), false, true), Mode::Fake);
        assert_eq!(mode(None, false, false), Mode::Real);
        assert_eq!(mode(Some("KICKR BIKE"), false, false), Mode::Real);
        assert_eq!(mode(Some("fake"), false, false), Mode::Fake);
        assert_eq!(mode(Some("fake-drop"), false, false), Mode::FakeDrop);
        assert_eq!(mode(Some("fake-sim"), false, false), Mode::FakeSim);
        assert_eq!(mode(Some("fake-pad"), false, false), Mode::FakePad);
        assert_eq!(mode(Some("fake-asleep"), false, false), Mode::FakeAsleep(1));
        assert_eq!(mode(None, true, false), Mode::Fake);
        assert_eq!(mode(Some("KICKR BIKE"), true, false), Mode::Fake);
    }

    #[test]
    fn a_long_route_keeps_its_line_but_not_its_profile() {
        // 20 km due north.
        let gpx = r#"<gpx><trk><trkseg><trkpt lat="0" lon="7"><ele>0</ele></trkpt><trkpt lat="0.18" lon="7"><ele>0</ele></trkpt></trkseg></trk></gpx>"#;
        let route = ride_core::route::parse_gpx(gpx).unwrap();
        let found = geometry(&route);
        assert!(route.length_m() / (found.line.len() - 1) as f64 <= 10.0);
        assert_eq!(found.elevation.len(), 1001);
        assert_eq!(found.elevation.last().unwrap()[0], route.length_m());
    }

    #[test]
    fn the_block_chart_shows_what_a_ride_would_ask() {
        let zwo = r#"<workout_file><workout><Warmup Duration="60" PowerLow="0.1" PowerHigh="3"/>
            <FreeRide Duration="30"/></workout></workout_file>"#;
        let workout = ride_core::workout::parse("zwo", "w", zwo).unwrap();
        let strong = Profile {
            ftp_w: 400.0,
            ..Profile::default()
        };
        let found = blocks(workout, strong);
        // 40 W and 1200 W of a 400 W FTP, held within the target limits.
        assert_eq!(
            (found[0].from_w, found[0].to_w, found[0].zone),
            (Some(50), Some(1000), 6)
        );
        assert_eq!(
            (found[1].from_w, found[1].zone, found[1].seconds),
            (None, 0, 30)
        );
    }

    #[test]
    fn navigation_stays_in_the_app() {
        let url = |u: &str| allowed(&u.parse().unwrap());
        assert!(url("tauri://localhost/index.html"));
        assert_eq!(url("http://tauri.localhost/index.html"), cfg!(windows));
        assert_eq!(url("http://localhost:5173/"), tauri::is_dev());
        assert!(!url("http://localhost:5174/"));
        assert!(!url("http://tauri.localhost:8000/"));
        assert!(!url("tauri://other/index.html"));
        assert!(!url("https://openstreetmap.org/copyright"));
        assert!(!url("file:///etc/passwd"));
    }
}
