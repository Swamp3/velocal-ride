//! Runs rides and other trainer jobs on one thread that lives as long as the app.
//! Knows nothing about Tauri, so it is tested without a window. The webview only
//! reads `State` and sends requests: if it freezes or reloads, the ride goes on.

mod bike_report;
pub mod planner;

use crate::diagnostics::{self, Event};
use crate::fetch::{Get, Http, Services, heights_worker, roads_reader, user_agent};
use crate::maps::{self, CHECK_EVERY_S, Choice, Net, STALE_DAYS};
use anyhow::{Context, Result, anyhow, bail, ensure};
use futures::FutureExt;
use ride_core::profile::Profile;
use ride_core::ride::{Control, Ride};
use ride_core::road::{BOX_HALF_M, Bounds, FreeRoad, Graph, Junction, Key, WayOut};
use ride_core::route::Route;
use ride_core::workout::Workout;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs::File;
use std::panic::AssertUnwindSafe;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use store::roads::{EmptyArea, Region, Roads};
use store::{Home, Ridden, Session, Store};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender, unbounded_channel};
use tokio::sync::{oneshot, watch};
use trainer::Trainer;
use trainer::control::{
    FALLBACKS, GRADE_PCT, connect_matching, lock, recover, rescue, rescue_easy, ride_easy,
};
use trainer::fake::{Fake, Step};
use trainer::hr::{self, Latest, WithHeartRate};
use trainer::ride::{Input, Pad, Report, drive};

/// How long quitting waits for a release. Covers its command and disconnect timeouts.
const SHUTDOWN_LIMIT: Duration = Duration::from_secs(30);
/// How long a page may take to show the quit question before it counts as dead. More
/// presses stretch that to twice as long, never further.
const ANSWER_LIMIT: Duration = Duration::from_secs(5);
const DEFAULT_TRAINER: &str = "KICKR BIKE";
const SIM_NOTICE: &str = "This trainer cannot hold watts: it rides the road, and you follow the target \
     with your gears.";

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Mode {
    Real,
    Fake,
    /// The link drops after 20 s.
    FakeDrop,
    /// A trainer without ERG: workouts run in SIM.
    FakeSim,
    /// The steer buttons are pressed every 3 s: right, right, left.
    FakePad,
    /// So many manual releases find no trainer, as if it were asleep.
    FakeAsleep(u8),
}

/// What the trainer is told during a ride on a route.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum ControlMode {
    /// SIM from the route grade.
    Grade,
    Workout {
        workout_id: i64,
    },
    /// One ERG target; `free` lets the rider step it.
    Target {
        watts: u16,
        free: bool,
    },
}

#[derive(Debug, Clone)]
pub struct Config {
    pub mode: Mode,
    pub database: PathBuf,
    pub export_dir: PathBuf,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Phase {
    #[default]
    Idle,
    /// A job outside a ride, such as releasing.
    Working,
    Connecting,
    Riding,
    Paused,
    Reconnecting,
    Releasing,
    Finished,
}

impl Phase {
    /// The trainer is in use: do not exit, and start nothing else.
    pub fn busy(self) -> bool {
        !matches!(self, Phase::Idle | Phase::Finished)
    }
}

/// Everything the webview shows.
#[derive(Debug, Clone, Default, Serialize)]
pub struct State {
    pub phase: Phase,
    /// Filled on each poll, not stored by the ride loop.
    pub hud: bool,
    /// Changes before connecting, even if a session is never created.
    pub generation: u32,
    pub fake: bool,
    pub name_search: bool,
    pub message: Option<String>,
    pub route_id: Option<i64>,
    /// Set as well as `route_id` for a workout ridden on the route.
    pub workout_id: Option<i64>,
    /// Set for an ERG target: whether "-" and "+" may step it.
    pub target_free: Option<bool>,
    /// The name of the ride.
    pub route_name: String,
    pub length_m: f64,
    pub speed_kmh: f64,
    /// Averaged over 3 s.
    pub power_3s_w: u16,
    pub avg_power_w: f64,
    pub w_per_kg: f64,
    pub power_zone: u8,
    pub cadence_rpm: Option<f32>,
    pub hr_bpm: Option<u8>,
    pub hr_zone: Option<u8>,
    pub grade_pct: f64,
    pub ascent_m: f64,
    /// Standing still: nothing is recorded until pedalling resumes.
    pub waiting: bool,
    /// Past the end of the route, riding on a flat road until stopped.
    pub route_done: bool,
    pub repeating: bool,
    pub sim_only: bool,
    pub last_trainer: Option<String>,
    pub last_control: Option<&'static str>,
    /// Past the end of the workout. The route may go on.
    pub workout_done: bool,
    /// The ride is not being saved.
    pub warning: Option<String>,
    /// Optional data that is missing for this ride.
    pub notice: Option<String>,
    pub distance_m: f64,
    pub elapsed_s: u32,
    pub lat: f64,
    pub lng: f64,
    pub gear: Option<String>,
    /// Map zoom steps from the shifter buttons this ride, see `Report::Zoom`.
    pub zoom_steps: i32,
    /// The last configurable handlebar presses, oldest first. See `PadPress`.
    pub pad: Vec<PadPress>,
    /// The watts the trainer holds, or without ERG the target to ride to. `None`
    /// while the road alone sets the resistance.
    pub target_w: Option<u16>,
    /// The following block's watts, if it has a target.
    pub next_w: Option<u16>,
    /// The running workout block, `blocks` after the end.
    pub block: u32,
    pub blocks: u32,
    pub block_left_s: u32,
    pub intensity_pct: u16,
    /// The watts are held down because the rider stalled.
    pub eased: bool,
    /// Watts held outside a workout, if the rider switched ERG on.
    pub hold_w: Option<u16>,
    /// The trainer holds watts, so ERG may be switched on outside a workout.
    pub holds_watts: bool,
    pub link_losses: u32,
    /// Outcome of the last release, if one was tried.
    pub release_ok: Option<bool>,
    /// What to do when `release_ok` is false.
    pub fallbacks: &'static str,
    pub session_id: Option<i64>,
    /// The road is built while riding, from the junction choices.
    pub free_ride: bool,
    /// A free ride's junctions ahead, nearest first.
    pub junctions: Vec<Junction>,
    /// Why elevation cannot be fetched right now.
    pub offline: Option<String>,
    /// The imported map ends near the road ahead: beyond it roads are dead ends.
    pub map_edge: bool,
    /// A map download or update in progress.
    pub download: Option<String>,
    /// How far `download` is, 0 to 1; `None` when it cannot be told: the bar then just runs.
    pub download_progress: Option<f32>,
    /// The number of a quit waiting for the rider's answer. The page shows the question and
    /// confirms that with `quit_seen`.
    pub quit_ask: Option<u32>,
    /// "Stop and quit" ran into `SHUTDOWN_LIMIT`: the next quit exits without asking.
    #[serde(skip)]
    quit_stuck: bool,
}

/// A handlebar press. `seq` counts up for the whole app run, so the webview applies each
/// press with a higher `seq` than it last saw. `action` identifies the button before remapping.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct PadPress {
    pub seq: u64,
    pub action: &'static str,
}

/// How many presses `State::pad` keeps: more than come between two polls.
const PAD_KEPT: usize = 8;

/// A downloaded map region whose data is older than `STALE_DAYS`.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Outdated {
    pub name: String,
    pub age_days: i64,
    /// The server has a newer file.
    pub newer: bool,
}

/// A section has a unique, immutable display name independent of the source file.
/// Leaving the name blank for a new section creates a numbered label if needed.
#[derive(Default, serde::Deserialize)]
pub struct Section {
    name: String,
    replace: bool,
}

impl Section {
    fn replace(name: String) -> Self {
        Self {
            name,
            replace: true,
        }
    }
}

/// A kept download in the downloads folder.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Download {
    /// The region's name; the file is `<name>.osm.pbf`.
    pub name: String,
    pub bytes: u64,
    pub source: Option<String>,
    /// When it was fetched; `None` for a file with no record.
    pub fetched_unix: Option<i64>,
}

#[derive(Default)]
pub(crate) struct Shared {
    pub(crate) state: State,
    /// Quit questions so far, and the last one the page showed.
    quit_asks: u32,
    quit_seen: u32,
    /// The last quit request. A held key keeps moving it.
    quit_pressed: Option<Instant>,
    /// A free ride's route as it has grown, for the map.
    route: Option<Route>,
    /// Reaches the active ride.
    inputs: Option<UnboundedSender<Input>>,
    paused: bool,
    /// What the trainer accepts, known once the ride has asked it.
    control: Option<Control>,
    /// What made that trainer easy, for another release of it.
    easy: Vec<trainer::ftms::Command>,
    firmware: Option<String>,
    last_capability: Option<(String, Control)>,
    /// The last `PadPress::seq` given.
    pad_seq: u64,
    /// The rider ended the running workout: reaching its end does not complete a plan.
    workout_ended: bool,
}

impl Shared {
    /// The ride's session if workouts may start (`running` false) or end (`running` true)
    /// now: while riding or paused, not in an ERG target ride, and with a workout
    /// running or not as asked.
    fn check_workouts(&self, running: bool) -> Result<i64> {
        let state = &self.state;
        ensure!(
            matches!(state.phase, Phase::Riding | Phase::Paused),
            "workouts start and end only while riding"
        );
        ensure!(
            state.target_free.is_none(),
            "an ERG target ride has no workouts"
        );
        let on = state.workout_id.is_some() && !state.workout_done;
        ensure!(
            on == running,
            "{}",
            if on {
                "a workout is already running"
            } else {
                "no workout is running"
            }
        );
        state.session_id.context("the ride has not started")
    }
}

pub(crate) type Handle = Arc<Mutex<Shared>>;

/// How much of a download is done, if its size is known.
fn fraction(done: u64, total: Option<u64>) -> Option<f32> {
    total
        .filter(|t| *t > 0)
        .map(|t| (done as f64 / t as f64).min(1.0) as f32)
}

pub(crate) fn lock_shared(shared: &Handle) -> MutexGuard<'_, Shared> {
    // A panic elsewhere must not stop the rider from pausing or quitting.
    shared.lock().unwrap_or_else(PoisonError::into_inner)
}

#[derive(Debug, Serialize)]
pub struct Device {
    pub name: String,
    pub trainer: bool,
    pub heart_rate: bool,
}

#[derive(Debug, Serialize)]
pub struct TrainerCheck {
    simulated: bool,
    mode: &'static str,
    watts: Option<(u16, u16)>,
    buttons: bool,
    gears: bool,
}

fn mode_name(control: Control) -> &'static str {
    match control {
        Control::Erg => "erg",
        Control::Sim => "sim",
        Control::None => "read",
    }
}

enum Program {
    Grade,
    Workout(i64, Workout),
    Target { watts: u16, free: bool },
}

/// Where a free ride starts, for the start map.
#[derive(Debug, Serialize)]
pub struct FreeStart {
    pub lat: f64,
    pub lng: f64,
    /// The ways along the road, with compass bearings.
    pub ways: Vec<WayOut>,
}

/// A free ride's road and what fetches more of it.
struct Free {
    road: FreeRoad,
    services: Arc<Services>,
    roads_db: PathBuf,
    /// Reaches the ride with what was fetched.
    inputs: UnboundedSender<Input>,
}

/// What the ride's reports ask the fetchers for.
struct Fetching {
    roads: watch::Sender<Option<Bounds>>,
    heights: UnboundedSender<(Key, Vec<(f64, f64)>)>,
    /// Stretches asked for, by their number of points: the same stretch is asked again if
    /// the roads known grew and it is longer.
    asked: HashSet<(Key, usize)>,
}

/// One ride, with everything read before the trainer is touched.
struct Plan {
    route: Route,
    /// `None` for a free ride until its road is saved.
    route_id: Option<i64>,
    free: Option<Free>,
    program: Program,
    name: String,
    profile: Profile,
    trainer_name: String,
    hr_name: Option<String>,
}

enum Job {
    Ride {
        plan: Box<Plan>,
        inputs: UnboundedReceiver<Input>,
        lock: File,
    },
    Release {
        trainer_name: Option<String>,
        lock: File,
    },
    Check {
        trainer_name: String,
        reply: oneshot::Sender<Result<TrainerCheck>>,
        lock: File,
    },
    Scan {
        reply: oneshot::Sender<Result<Vec<Device>>>,
        lock: File,
    },
}

pub struct Controller {
    pub config: Config,
    planner: planner::Planner,
    shared: Handle,
    jobs: UnboundedSender<Job>,
    services: Arc<Services>,
    /// The imported map regions, beside the rides database.
    roads_db: PathBuf,
    /// Roads read for the start map, kept until the app quits or regions change.
    roads: Mutex<Graph>,
    /// Geofabrik, for map regions.
    net: Box<dyn Net>,
    /// Held during a map download: one at a time.
    downloading: Mutex<()>,
    /// Geofabrik's list of regions, read once a run.
    choices: Mutex<Vec<Choice>>,
}

impl Controller {
    pub fn new(config: Config) -> Result<Self> {
        Self::with_net(config, Box::new(Http::new()), Box::new(maps::Http::new()))
    }

    /// With `get` and `net` as the network, so tests need none.
    fn with_net(config: Config, get: Box<dyn Get>, net: Box<dyn Net>) -> Result<Self> {
        let shared = Handle::default();
        lock_shared(&shared).state = idle(&config);
        let (jobs, queue) = unbounded_channel();
        // One runtime for the whole life of the app: the Bluetooth library keeps
        // tasks on the runtime that created the adapter.
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()?;
        let (thread_config, thread_shared) = (config.clone(), shared.clone());
        std::thread::Builder::new()
            .name("control".into())
            .spawn(move || runtime.block_on(serve(queue, thread_config, thread_shared)))?;
        let tiles = config.database.with_file_name("tiles");
        let mut services = Services::new(get, tiles);
        // Only private builds may opt into shared public geocoding. Test doubles opt in explicitly.
        services.name_search = cfg!(feature = "private-geocoding");
        Ok(Self {
            planner: planner::Planner::default(),
            roads_db: config.database.with_file_name("roads.db"),
            config,
            shared,
            jobs,
            services: Arc::new(services),
            roads: Mutex::new(Graph::default()),
            net,
            downloading: Mutex::new(()),
            choices: Mutex::new(Vec::new()),
        })
    }

    pub fn state(&self) -> State {
        let shared = lock_shared(&self.shared);
        let mut state = shared.state.clone();
        // Keep both windows in Releasing until the final save and disconnect finish.
        if state.phase == Phase::Releasing {
            state.release_ok = None;
        }
        state.name_search = self.services.name_search;
        if let Some((name, control)) = &shared.last_capability {
            state.last_trainer = Some(name.clone());
            state.last_control = Some(mode_name(*control));
        }
        state
    }

    pub fn busy(&self) -> bool {
        lock_shared(&self.shared).state.phase.busy()
    }

    /// Sets or, with `None`, clears the map status line and its bar: the fraction done,
    /// or `None` for a bar that only runs.
    fn say(&self, text: Option<String>, progress: Option<f32>) {
        let mut shared = lock_shared(&self.shared);
        shared.state.download = text;
        shared.state.download_progress = progress;
    }

    /// An import's progress callback for `Roads::import_with`.
    fn importing<'a>(
        &'a self,
        name: &'a str,
        using: &'a str,
        replacing: bool,
    ) -> impl FnMut(&str, Option<f32>) + 'a {
        let action = if replacing { "Replacing" } else { "Importing" };
        move |what, done| self.say(Some(format!("{action} {name} · {what}.{using}")), done)
    }

    pub fn store(&self) -> Result<Store> {
        Store::open(&self.config.database)
    }

    /// Fails when this or another program is already using the trainer.
    fn claim(&self) -> Result<File> {
        lock(&self.config.database.with_extension("lock"))
    }

    pub fn start(&self, route_id: i64, control: ControlMode) -> Result<()> {
        self.start_repeating(route_id, control, false)
    }

    pub fn start_repeating(&self, route_id: i64, control: ControlMode, repeat: bool) -> Result<()> {
        let store = self.store()?;
        let (name, mut route) = store.route(route_id)?;
        if repeat {
            route.repeat_laps()?;
        }
        let state = State {
            repeating: repeat,
            route_id: Some(route_id),
            ..idle(&self.config)
        };
        let (program, name, state) = self.program(&store, control, name, state)?;
        self.begin((route, Some(route_id)), None, program, name, state)
    }

    /// Where a click on the start map lands on a road, and which ways it goes.
    /// Reads the roads around it first unless they are known.
    pub fn free_start(&self, lat: f64, lng: f64) -> Result<FreeStart> {
        ensure!(
            (-85.0..=85.0).contains(&lat) && (-180.0..=180.0).contains(&lng),
            "that point is outside the map"
        );
        let mut roads = self.roads.lock().unwrap_or_else(PoisonError::into_inner);
        if !roads.covers(lat, lng) {
            let more = Roads::open(&self.roads_db)?.roads(Bounds::around(lat, lng, BOX_HALF_M))?;
            // Only keep the current starting area. An active ride owns its own graph.
            *roads = more;
        }
        let ((lat, lng), ways) = roads.start_options(lat, lng)?;
        Ok(FreeStart { lat, lng, ways })
    }

    /// Starts a free ride at the click, along way `toward` of `free_start`.
    pub fn start_free(
        &self,
        lat: f64,
        lng: f64,
        toward: usize,
        control: ControlMode,
    ) -> Result<()> {
        let store = self.store()?;
        let graph = self
            .roads
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        let (road, points) = FreeRoad::start(graph, lat, lng, toward)?;
        self.services.set_contact(&store.settings()?.contact);
        let heights = self.services.heights_now(&points);
        let route = FreeRoad::first_route(&points, heights.as_deref())?;
        let state = State {
            free_ride: true,
            offline: heights
                .is_none()
                .then(|| "elevation: not available at the start".into()),
            ..idle(&self.config)
        };
        let (program, name, state) = self.program(&store, control, "Free ride".into(), state)?;
        let free = Free {
            road,
            services: self.services.clone(),
            roads_db: self.roads_db.clone(),
            // Filled in by `begin`.
            inputs: unbounded_channel().0,
        };
        self.begin((route, None), Some(free), program, name, state)
    }

    /// The imported map regions.
    pub fn regions(&self) -> Result<Vec<Region>> {
        Roads::open(&self.roads_db)?.regions()
    }

    /// Imports a `.osm.pbf` into a named section, only the roads reaching
    /// into `area` if given. Blocking, with progress in `state().download`; one import
    /// or download at a time, and not during a ride.
    pub fn import_region(
        &self,
        path: &Path,
        area: Option<Bounds>,
        section: Section,
    ) -> Result<Region> {
        let _one = self
            .downloading
            .try_lock()
            .map_err(|_| anyhow!("a map import or download is already running"))?;
        ensure!(
            !self.busy(),
            "map regions change only when no ride is running"
        );
        check_area(area)?;
        let file = path
            .file_name()
            .and_then(|f| f.to_str())
            .context("the map file has no name")?;
        ensure!(
            file.ends_with(".osm.pbf"),
            "choose a .osm.pbf file from download.geofabrik.de"
        );
        let name = file
            .trim_end_matches(".osm.pbf")
            .trim_end_matches("-latest");
        let mut roads = Roads::open(&self.roads_db)?;
        let name = roads.section_name(name, &section.name, section.replace)?;
        self.say(Some(format!("Importing {name}")), None);
        let region = roads.import_with(
            path,
            &name,
            file,
            area,
            &mut self.importing(&name, "", section.replace),
        );
        self.say(None, None);
        let region = region?;
        self.planner.clear();
        *self.roads.lock().unwrap_or_else(PoisonError::into_inner) = Graph::default();
        Ok(region)
    }

    /// A place the rider typed, as a home place to show: one request to Nominatim for a
    /// name, none for "lat, lon". Not saved. Called only by the Find button.
    pub fn find_home(&self, text: &str) -> Result<Home> {
        self.services
            .set_contact(&self.store()?.settings()?.contact);
        self.services.geocode(text)
    }

    fn user_agent(&self) -> Result<String> {
        Ok(user_agent(&self.store()?.settings()?.contact))
    }

    /// Geofabrik's regions, for the picker. Asked once a run.
    pub fn map_choices(&self) -> Result<Vec<Choice>> {
        let mut choices = self.choices.lock().unwrap_or_else(PoisonError::into_inner);
        if choices.is_empty() {
            *choices = maps::regions(&*self.net, &self.user_agent()?)?;
        }
        Ok(choices.clone())
    }

    /// Downloads a region from Geofabrik into a new or explicitly selected
    /// section. Blocking; one at a time, and not during a ride: one that starts stops
    /// it. A failed download leaves the regions as they were.
    pub fn download_region(
        &self,
        url: &str,
        area: Option<Bounds>,
        section: Section,
    ) -> Result<Region> {
        let _one = self
            .downloading
            .try_lock()
            .map_err(|_| anyhow!("a map import or download is already running"))?;
        let result = self.download_one(url, area, section);
        self.say(None, None);
        result
    }

    /// Where downloads are kept, beside `roads.db`.
    fn downloads_dir(&self) -> PathBuf {
        self.roads_db.with_file_name("downloads")
    }

    /// Cache identity follows the URL. Retain the old filename for the first
    /// source and never overwrite a namesake from a different catalog branch.
    fn cached_path(&self, url: &str, base: &str) -> Result<PathBuf> {
        let dir = self.downloads_dir();
        std::fs::create_dir_all(&dir)?;
        let files = self.downloads()?;
        if let Some(file) = files.iter().find(|f| f.source.as_deref() == Some(url)) {
            return Ok(dir.join(format!("{}.osm.pbf", file.name)));
        }
        let mut path = dir.join(format!("{base}.osm.pbf"));
        let mut n = 2;
        while maps::load_cached(&path).is_some() {
            path = dir.join(format!("{base}-{n}.osm.pbf"));
            n += 1;
        }
        Ok(path)
    }

    fn download_one(&self, url: &str, area: Option<Bounds>, section: Section) -> Result<Region> {
        ensure!(
            !self.busy(),
            "map regions change only when no ride is running"
        );
        check_area(area)?;
        let base = maps::region_name(url)?;
        let name =
            Roads::open(&self.roads_db)?.section_name(&base, &section.name, section.replace)?;
        let file = self.cached_path(url, &base)?;
        let user_agent = self.user_agent()?;
        let now = now_unix();
        let mut using = String::new();
        let last_modified = match maps::reuse(&*self.net, &user_agent, &file, url, now) {
            Some(kept) => {
                let hours = (now - kept.fetched_unix).max(0) / 3600;
                using = format!(" Using the file from {hours} h ago.");
                let newer = Roads::open(&self.roads_db)?.regions()?.iter().any(|r| {
                    r.source == url && r.newer_unix.zip(r.remote_unix).is_some_and(|(n, d)| n > d)
                });
                if newer {
                    using += " A newer file is taken after 24 hours or when the file is deleted.";
                }
                Ok(kept.last_modified)
            }
            None => {
                self.say(Some(format!("Downloading {name}")), None);
                let mut progress = |done: u64, total: Option<u64>| {
                    let of = total.map_or(String::new(), |t| format!(" of {} MB", t / 1_000_000));
                    self.say(
                        Some(format!("Downloading {name}: {} MB{of}", done / 1_000_000)),
                        fraction(done, total),
                    );
                    !self.busy()
                };
                // What is there is replaced, and not trusted if this stops half way.
                let _ = std::fs::remove_file(maps::sidecar(&file));
                let _ = std::fs::remove_file(&file);
                maps::download(
                    &*self.net,
                    &user_agent,
                    url,
                    &file,
                    store::roads::MAX_FILE_BYTES,
                    &mut progress,
                )
                .and_then(|last_modified| {
                    let kept = maps::Cached {
                        url: url.into(),
                        last_modified,
                        bytes: std::fs::metadata(&file)?.len(),
                        fetched_unix: now_unix(),
                    };
                    maps::save_cached(&file, &kept)?;
                    Ok(last_modified)
                })
                .with_context(|| format!("{name} was not downloaded"))
            }
        };
        let region = last_modified.and_then(|last_modified| {
            self.say(Some(format!("Importing {name}.{using}")), None);
            ensure!(
                !self.busy(),
                "map regions change only when no ride is running"
            );
            let mut roads = Roads::open(&self.roads_db)?;
            // The file stays whatever happens here.
            roads
                .import_with(&file, &name, url, area, &mut self.importing(&name, &using, section.replace))
                .map_err(|e| {
                    // An empty cut says what to do itself; only a bad file is the file's fault.
                    if e.is::<EmptyArea>() {
                        e.context(format!("{name} was not imported"))
                    } else {
                        e.context(format!("{name} was not imported. The downloaded file is kept; delete it on the Maps tab"))
                    }
                })?;
            roads.checked(&name, now_unix(), last_modified, true)?;
            Ok(roads.regions()?.into_iter().find(|r| r.name == name))
        });
        self.planner.clear();
        *self.roads.lock().unwrap_or_else(PoisonError::into_inner) = Graph::default();
        region?.context("the region was not saved")
    }

    /// The kept downloads, by name.
    pub fn downloads(&self) -> Result<Vec<Download>> {
        let Ok(entries) = std::fs::read_dir(self.downloads_dir()) else {
            return Ok(Vec::new());
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry?;
            let (path, file) = (entry.path(), entry.file_name());
            let Some(name) = file.to_str().and_then(|f| f.strip_suffix(".osm.pbf")) else {
                continue;
            };
            let meta = entry.metadata()?;
            if meta.is_file() {
                let record = maps::load_cached(&path);
                found.push(Download {
                    name: name.into(),
                    bytes: meta.len(),
                    fetched_unix: record.as_ref().map(|c| c.fetched_unix),
                    source: record.map(|c| c.url),
                });
            }
        }
        found.sort_by(|a, b| a.name.cmp(&b.name));
        Ok(found)
    }

    /// Deletes a kept download, found by name in the folder's listing: nothing the page
    /// sends is made into a path. Refused while a download runs.
    pub fn delete_download(&self, name: &str) -> Result<()> {
        let _one = self
            .downloading
            .try_lock()
            .map_err(|_| anyhow!("a map download is running; delete the file after it"))?;
        let found = self
            .downloads()?
            .into_iter()
            .find(|d| d.name == name)
            .context("there is no such downloaded file")?;
        let file = self.downloads_dir().join(format!("{}.osm.pbf", found.name));
        let _ = std::fs::remove_file(maps::sidecar(&file));
        std::fs::remove_file(&file)?;
        Ok(())
    }

    /// Downloaded regions whose data is older than 30 days. Also asks Geofabrik
    /// about each at most once a day, never during a ride, and saves whether a
    /// newer file exists for the per-region Update button.
    pub fn outdated_maps(&self) -> Result<Vec<Outdated>> {
        let now = now_unix();
        let roads = Roads::open(&self.roads_db)?;
        let mut outdated = Vec::new();
        // Multiple cuts share a file. Check its URL only once per day.
        let regions = roads.regions()?;
        let mut checked = std::collections::HashMap::new();
        for r in &regions {
            if let Some(t) = r.checked_unix
                && now - t < CHECK_EVERY_S
            {
                let entry = checked.entry(&r.source).or_insert((t, r.newer_unix));
                *entry = (*entry).max((t, r.newer_unix));
            }
        }
        for region in regions.iter().filter(|r| r.downloaded()) {
            let due = !checked.contains_key(&region.source);
            // Not over an import or download, which have their own status.
            if due
                && !self.busy()
                && let Ok(_one) = self.downloading.try_lock()
            {
                let user_agent = self.user_agent()?;
                self.say(
                    Some(format!("Checking {} for a newer map", region.name)),
                    None,
                );
                // A failed check counts too: Geofabrik is not asked again today.
                let modified =
                    maps::last_modified(&*self.net, &user_agent, &region.source).unwrap_or(None);
                self.say(None, None);
                checked.insert(&region.source, (now, modified));
            }
            let mut newer = region.newer_unix;
            if let Some(&(time, modified)) = checked.get(&region.source)
                && region.checked_unix.is_none_or(|last| last < time)
            {
                newer = modified.or(newer);
                roads.checked(&region.name, time, newer, false)?;
            }
            let age_days = (now - region.data_time()) / 86_400;
            let newer = newer.zip(region.remote_unix).is_some_and(|(n, r)| n > r);
            if age_days > STALE_DAYS {
                outdated.push(Outdated {
                    name: region.name.clone(),
                    age_days,
                    newer,
                });
            }
        }
        Ok(outdated)
    }

    /// Downloads and imports each downloaded region again, in turn, with the area it
    /// was cut to. A region that fails keeps its old data; the others go on.
    pub fn update_maps(&self) -> Result<()> {
        let regions = Roads::open(&self.roads_db)?.regions()?;
        let mut failed = Vec::new();
        for region in regions.into_iter().filter(|r| r.downloaded()) {
            ensure!(
                !self.busy(),
                "map regions change only when no ride is running"
            );
            let area = region.area.then(|| region.bounds());
            if let Err(e) =
                self.download_region(&region.source, area, Section::replace(region.name))
            {
                failed.push(format!("{e:#}"));
            }
        }
        ensure!(failed.is_empty(), "{}", failed.join("; "));
        Ok(())
    }

    /// Deletes a region and vacuums `roads.db`, which takes seconds on a big one: shown in
    /// `state().download`. Says what it freed.
    pub fn delete_region(&self, name: &str) -> Result<String> {
        let _one = self.downloading.try_lock().map_err(|_| {
            anyhow!("a map import or download is running; delete the region after it")
        })?;
        ensure!(
            !self.busy(),
            "map regions change only when no ride is running"
        );
        let size = || {
            let wal = self.roads_db.with_file_name("roads.db-wal");
            [&self.roads_db, &wal]
                .iter()
                .filter_map(|p| std::fs::metadata(p).ok())
                .map(|m| m.len())
                .sum::<u64>()
        };
        let before = size();
        self.say(Some(format!("Deleting {name}")), None);
        let result = Roads::open(&self.roads_db).and_then(|mut roads| roads.delete(name));
        self.say(None, None);
        result?;
        self.planner.clear();
        *self.roads.lock().unwrap_or_else(PoisonError::into_inner) = Graph::default();
        let freed = before.saturating_sub(size());
        Ok(format!(
            "Deleted {name}, freed {:.1} MB",
            freed as f64 / 1e6
        ))
    }

    /// Reads the calendar feed and replaces the planned entries; on any failure they stay
    /// as the offline copy and the error says when they were read. Blocking. The address
    /// appears in no result or error.
    pub fn read_calendar(&self) -> Result<store::CalendarRead> {
        let store = self.store()?;
        let url = store
            .calendar_url()?
            .context("no calendar address: paste one in Profile")?;
        self.services.set_contact(&store.settings()?.contact);
        let feed = self
            .services
            .calendar(&url)
            .and_then(|bytes| ride_core::calendar::parse(&bytes));
        match feed {
            Ok(feed) => store.apply_calendar(&feed, now_unix()),
            Err(e) => bail!(store.calendar_failed(&format!("{e:#}"))?),
        }
    }

    /// A free ride's route as it has grown so far.
    pub fn free_route(&self) -> Option<Route> {
        lock_shared(&self.shared).route.clone()
    }

    /// The program for `control`, and the ride's name and state with it.
    fn program(
        &self,
        store: &Store,
        control: ControlMode,
        mut name: String,
        mut state: State,
    ) -> Result<(Program, String, State)> {
        state.intensity_pct = 100;
        let program = match control {
            ControlMode::Grade => Program::Grade,
            ControlMode::Workout { workout_id } => {
                let workout = store.workout(workout_id)?;
                state.workout_id = Some(workout_id);
                state.blocks = workout.blocks.len() as u32;
                state.block_left_s = workout.blocks[0].seconds;
                name = format!("{} on {name}", workout.name);
                Program::Workout(workout_id, workout)
            }
            ControlMode::Target { watts, free } => {
                state.target_free = Some(free);
                Program::Target { watts, free }
            }
        };
        Ok((program, name, state))
    }

    fn begin(
        &self,
        (route, route_id): (Route, Option<i64>),
        free: Option<Free>,
        program: Program,
        name: String,
        state: State,
    ) -> Result<()> {
        let settings = self.store()?.settings()?;
        settings.profile.validate()?;

        let mut shared = lock_shared(&self.shared);
        ensure!(!shared.state.phase.busy(), "the trainer is already in use");
        ensure!(
            shared.state.release_ok != Some(false),
            "Release the resistance or dismiss the release warning before starting a new ride."
        );
        let held = self.claim()?;
        let (sender, inputs) = unbounded_channel();
        shared.state = State {
            generation: shared.state.generation + 1,
            phase: Phase::Connecting,
            route_name: name.clone(),
            length_m: route.length_m(),
            lat: route.at(0.0).lat,
            lng: route.at(0.0).lng,
            ..state
        };
        shared.route = free.is_some().then(|| route.clone());
        let free = free.map(|free| Free {
            inputs: sender.clone(),
            ..free
        });
        shared.inputs = Some(sender);
        shared.paused = false;
        shared.control = None;
        shared.workout_ended = false;
        let plan = Plan {
            route,
            route_id,
            free,
            program,
            name,
            profile: settings.profile,
            trainer_name: settings
                .trainer_name
                .unwrap_or_else(|| DEFAULT_TRAINER.into()),
            hr_name: settings.hr_name,
        };
        self.send(Job::Ride {
            plan: Box::new(plan),
            inputs,
            lock: held,
        })
    }

    /// Easy resistance, for a bike left heavy. Also checks the connection. While a release is
    /// unconfirmed every button repeats that one, never a newly selected trainer.
    pub fn release(&self, retry: Option<u32>) -> Result<()> {
        let selected = retry
            .is_none()
            .then(|| self.store().and_then(|store| store.settings()));
        let mut shared = lock_shared(&self.shared);
        let state = &shared.state;
        ensure!(!state.phase.busy(), "the trainer is already in use");
        let pending = state.release_ok == Some(false);
        ensure!(
            retry.is_none_or(|generation| pending && state.generation == generation),
            "That release is no longer pending."
        );
        let trainer_name = match selected {
            Some(settings) if !pending => {
                let name = settings?.trainer_name;
                Some(name.unwrap_or_else(|| DEFAULT_TRAINER.into()))
            }
            _ => None,
        };
        let held = self.claim()?;
        let next = State {
            generation: state.generation + 1,
            phase: Phase::Releasing,
            message: Some("releasing the resistance".into()),
            warning: state.warning.clone(),
            ..idle(&self.config)
        };
        self.send(Job::Release {
            trainer_name,
            lock: held,
        })?;
        shared.state = next;
        Ok(())
    }

    /// Probe notifications and features without sending any control commands.
    pub fn check_trainer(&self) -> Result<oneshot::Receiver<Result<TrainerCheck>>> {
        let trainer_name = self
            .store()?
            .settings()?
            .trainer_name
            .unwrap_or_else(|| DEFAULT_TRAINER.into());
        let mut shared = lock_shared(&self.shared);
        ensure!(!shared.state.phase.busy(), "the trainer is already in use");
        let held = self.claim()?;
        shared.state = State {
            phase: Phase::Working,
            message: Some(format!("Checking {trainer_name}…")),
            ..after_job(&self.config, &shared.state)
        };
        let (reply, result) = oneshot::channel();
        self.send(Job::Check {
            trainer_name,
            reply,
            lock: held,
        })?;
        Ok(result)
    }

    /// Lists trainers and heart rate straps. Not during a ride: a scan would get
    /// in the way of finding a lost trainer.
    pub fn scan(&self) -> Result<oneshot::Receiver<Result<Vec<Device>>>> {
        let mut shared = lock_shared(&self.shared);
        ensure!(!shared.state.phase.busy(), "the trainer is already in use");
        let held = self.claim()?;
        shared.state = State {
            phase: Phase::Working,
            message: Some("scanning".into()),
            ..after_job(&self.config, &shared.state)
        };
        let (reply, devices) = oneshot::channel();
        self.send(Job::Scan { reply, lock: held })?;
        Ok(devices)
    }

    fn send(&self, job: Job) -> Result<()> {
        self.jobs
            .send(job)
            .map_err(|_| anyhow!("the control thread stopped: restart the app"))
    }

    pub fn pause(&self, generation: u32, paused: bool) -> Result<()> {
        let shared = lock_shared(&self.shared);
        ensure!(
            shared.state.generation == generation
                && matches!(
                    shared.state.phase,
                    Phase::Riding | Phase::Paused | Phase::Reconnecting
                ),
            "That ride is no longer active."
        );
        shared
            .inputs
            .as_ref()
            .context("No ride")?
            .send(Input::Pause(paused))
            .map_err(|_| anyhow!("Ride ended"))
    }

    /// Starts a stored workout during a ride, on the route or road as it is. One at
    /// a time, only while riding or paused, and never in an ERG target ride.
    pub fn start_workout(&self, workout_id: i64) -> Result<()> {
        start_workout(&self.shared, &self.store()?, workout_id)
    }

    /// Ends the running workout, after which the route's own grade resumes.
    pub fn end_workout(&self) -> Result<()> {
        end_workout(&self.shared)
    }

    /// Ends `block` of the workout, if it is still the running one.
    pub fn skip(&self, block: u32) {
        self.input(Input::Skip(block));
    }

    pub fn intensity(&self, percent: u16) {
        self.input(Input::Intensity(percent));
    }

    /// Steps of 5 % of FTP on a free ERG target.
    pub fn step_target(&self, steps: i8) {
        self.input(Input::Target(steps));
    }

    /// ERG outside a workout: on holds the rider's 3 s power, off returns to the grade.
    pub fn hold(&self, on: bool) -> Result<()> {
        hold(&self.shared, on)
    }

    /// Steps of 5 W on the held watts.
    pub fn step_hold(&self, steps: i8) {
        self.input(Input::HoldStep(steps));
    }

    /// A free ride: way `way`, left to right, at a junction ahead. Checked in the ride.
    pub fn choose(&self, junction: i64, way: usize) {
        self.input(Input::Turn { junction, way });
    }

    fn input(&self, input: Input) {
        if let Some(inputs) = &lock_shared(&self.shared).inputs {
            let _ = inputs.send(input);
        }
    }

    /// Ends the ride, which releases the trainer. Does nothing without a ride.
    pub fn stop(&self) {
        Self::stop_locked(&mut lock_shared(&self.shared));
    }

    pub fn stop_ride(&self, generation: u32, cancel: bool) -> Result<()> {
        let mut shared = lock_shared(&self.shared);
        let phase = shared.state.phase;
        ensure!(
            shared.state.generation == generation
                && if cancel {
                    phase == Phase::Connecting
                } else {
                    matches!(phase, Phase::Riding | Phase::Paused | Phase::Reconnecting)
                },
            "The ride changed. Check its status and try again."
        );
        Self::stop_locked(&mut shared);
        Ok(())
    }

    fn stop_locked(shared: &mut Shared) {
        if shared.state.phase == Phase::Connecting {
            shared.state.message = Some("cancelling".into());
        }
        if let Some(inputs) = &shared.inputs {
            let _ = inputs.send(Input::Shutdown(tokio::time::Instant::now()));
        }
    }

    /// Leaves the finish screen.
    pub fn dismiss(&self, generation: u32, warning: bool) {
        let mut shared = lock_shared(&self.shared);
        if shared.state.generation != generation {
            return;
        }
        if warning && shared.state.phase == Phase::Idle && shared.state.release_ok == Some(false) {
            shared.state = State {
                generation: generation + 1,
                ..idle(&self.config)
            };
        } else if !warning && shared.state.phase == Phase::Finished {
            shared.state = after_job(&self.config, &shared.state);
        }
    }

    /// The trainer is in use, and no failed "Stop and quit" lets the next quit through.
    pub fn holds_exit(&self) -> bool {
        let state = &lock_shared(&self.shared).state;
        state.phase.busy() && !state.quit_stuck
    }

    /// Whether to exit at once. Otherwise the page asks the rider; asking again changes
    /// nothing. Without a page that shows the question, the ride ends as if by `stop`.
    pub fn ask_quit(self: &Arc<Self>) -> bool {
        if !self.holds_exit() {
            return true;
        }
        let mut shared = lock_shared(&self.shared);
        shared.quit_pressed = Some(Instant::now());
        // Every new request needs a page that is still alive, one at a time.
        if shared.state.quit_ask.is_none() || shared.quit_seen == shared.quit_asks {
            shared.quit_asks += 1;
            let ask = shared.quit_asks;
            shared.state.quit_ask = Some(ask);
            let controller = self.clone();
            let asked = Instant::now();
            std::thread::spawn(move || {
                while let Some(left) = controller.unanswered(ask, asked) {
                    std::thread::sleep(left);
                }
            });
        }
        false
    }

    /// How long the page still has to show this question. `None` once that is settled: shown,
    /// withdrawn, or too late and the ride is stopped. Counted from the last press, so a key
    /// held for a moment does not quit right after the stop, but at most twice `ANSWER_LIMIT`
    /// from `asked`: a rider who keeps pressing must not put off the release.
    fn unanswered(&self, ask: u32, asked: Instant) -> Option<Duration> {
        let mut shared = lock_shared(&self.shared);
        if shared.state.quit_ask != Some(ask) || shared.quit_seen >= ask {
            return None;
        }
        let waited = shared
            .quit_pressed
            .map_or(ANSWER_LIMIT, |at| at.elapsed())
            .max(asked.elapsed().saturating_sub(ANSWER_LIMIT));
        if waited < ANSWER_LIMIT {
            return Some(ANSWER_LIMIT - waited);
        }
        shared.state.quit_ask = None;
        Self::stop_locked(&mut shared);
        None
    }

    pub fn quit_seen(&self, ask: u32) {
        lock_shared(&self.shared).quit_seen = ask;
    }

    /// "Keep riding".
    pub fn cancel_quit(&self) {
        lock_shared(&self.shared).state.quit_ask = None;
    }

    /// "Stop and quit": an error means the rider must see something before the app exits.
    pub fn quit(&self) -> Result<()> {
        if !self.holds_exit() {
            return Ok(());
        }
        self.shutdown();
        Self::quit_result(&mut lock_shared(&self.shared).state)
    }

    fn quit_result(state: &mut State) -> Result<()> {
        state.quit_ask = None;
        state.quit_stuck = state.phase.busy();
        ensure!(
            state.phase != Phase::Working || state.release_ok == Some(false),
            "The Bluetooth job did not finish within 30 s. Quit again to exit, which can take another 30 s."
        );
        ensure!(
            !state.quit_stuck,
            "The trainer was not released within 30 s and the pedals may be heavy. If they are, \
             stop pedalling and unplug the bike. Quit again to exit, which can take another 30 s."
        );
        ensure!(
            state.release_ok != Some(false),
            "The trainer was not released, so the pedals may be heavy. Press Release resistance. \
             Quitting again exits without another try."
        );
        ensure!(
            state.warning.is_none(),
            "Not everything was saved, see below. Quit again to exit."
        );
        Ok(())
    }

    /// For quitting: ends any ride and blocks until the trainer is released.
    // shortcut: a Release button job still connecting after the limit is cut off by
    // a Dock Quit, give jobs a cancel signal if that ever matters.
    pub fn shutdown(&self) {
        let deadline = Instant::now() + SHUTDOWN_LIMIT;
        self.stop();
        while self.busy() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// The ride being recorded right now must not be exported or closed.
    fn ensure_over(&self, session: i64) -> Result<()> {
        let state = &lock_shared(&self.shared).state;
        ensure!(
            !(state.phase.busy() && state.session_id == Some(session)),
            "this ride is still running"
        );
        Ok(())
    }

    /// Writes the FIT file and returns where it is. Exporting again is fine.
    pub fn export(&self, session: i64) -> Result<PathBuf> {
        self.ensure_over(session)?;
        let path = self.export_path(session)?;
        std::fs::create_dir_all(&self.config.export_dir)?;
        let store = self.store()?;
        // An interrupted free ride keeps its road. A failure must not stop the export.
        let _ = store.keep_free_ride(session);
        store.export(session, &path)?;
        Ok(path)
    }

    /// Marks an interrupted ride as dealt with. It stays in the history.
    pub fn forget(&self, session: i64) -> Result<()> {
        self.ensure_over(session)?;
        let store = self.store()?;
        let _ = store.keep_free_ride(session);
        store.finish(session)
    }

    /// Rides that were cut off, e.g. by a force quit: the pedals may be heavy.
    pub fn interrupted(&self) -> Result<Vec<Ridden>> {
        // While anyone holds the trainer, a "recording" ride is just running.
        if self.busy() || self.claim().is_err() {
            return Ok(Vec::new());
        }
        let mut rides = self.store()?.history()?;
        rides.retain(|r| r.recording);
        Ok(rides)
    }

    /// Where a ride is exported to. The webview never names a path.
    pub fn export_path(&self, session: i64) -> Result<PathBuf> {
        let prefix = match self.config.mode {
            Mode::Real => "ride",
            Mode::Fake | Mode::FakeDrop | Mode::FakeSim | Mode::FakePad | Mode::FakeAsleep(_) => {
                "fake-ride"
            }
        };
        let start = self.store()?.start_unix(session)?;
        Ok(self.config.export_dir.join(format!("{prefix}-{start}.fit")))
    }
}

fn start_workout(shared: &Handle, store: &Store, workout_id: i64) -> Result<()> {
    let workout = store.workout(workout_id)?;
    let mut shared = lock_shared(shared);
    let session = shared.check_workouts(false)?;
    let state = &mut shared.state;
    state.workout_id = Some(workout_id);
    state.blocks = workout.blocks.len() as u32;
    state.block = 0;
    state.block_left_s = workout.blocks[0].seconds;
    state.workout_done = false;
    state.intensity_pct = 100;
    shared.workout_ended = false;
    if shared.control == Some(Control::Sim) {
        add_notice(&mut shared.state, SIM_NOTICE);
    }
    // shortcut: a status read just before this input is handled shows the old workout
    // as over for a moment, so a second click then adds a second row. The ride refuses
    // the second start; have it report the refusal if that ever shows.
    if let Some(inputs) = &shared.inputs {
        let _ = inputs.send(Input::Workout(Box::new(workout)));
    }
    drop(shared);
    store.add_session_workout(session, workout_id)
}

fn end_workout(shared: &Handle) -> Result<()> {
    let mut shared = lock_shared(shared);
    shared.check_workouts(true)?;
    shared.workout_ended = true;
    if let Some(inputs) = &shared.inputs {
        let _ = inputs.send(Input::EndWorkout);
    }
    Ok(())
}

fn hold(shared: &Handle, on: bool) -> Result<()> {
    let shared = lock_shared(shared);
    if on {
        shared.check_workouts(false)?;
        ensure!(
            shared.control == Some(Control::Erg),
            "this trainer cannot hold watts"
        );
    }
    if let Some(inputs) = &shared.inputs {
        let _ = inputs.send(Input::Hold(on));
    }
    Ok(())
}

/// The area to cut a map to comes from the page: a box on the earth, or an error.
fn check_area(area: Option<Bounds>) -> Result<()> {
    if let Some(a) = area {
        ensure!(
            a.south < a.north
                && a.west < a.east
                && (-90.0..=90.0).contains(&a.south)
                && (-90.0..=90.0).contains(&a.north)
                && (-180.0..=180.0).contains(&a.west)
                && (-180.0..=180.0).contains(&a.east),
            "the area is not a box on the map"
        );
    }
    Ok(())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

/// Done and read-only Bluetooth jobs are not proof that the pedals are safe.
fn after_job(config: &Config, state: &State) -> State {
    State {
        generation: state.generation,
        release_ok: state.release_ok.filter(|ok| !ok),
        warning: if state.release_ok == Some(false) {
            state.warning.clone()
        } else {
            None
        },
        ..idle(config)
    }
}

fn idle(config: &Config) -> State {
    State {
        fake: config.mode != Mode::Real,
        sim_only: config.mode == Mode::FakeSim,
        fallbacks: FALLBACKS,
        ..State::default()
    }
}

fn fake(mode: Mode) -> Fake {
    match mode {
        Mode::FakeDrop => Fake::default().at(20.0, Step::Drop),
        Mode::FakeSim => {
            let mut fake = Fake::default();
            fake.control = Control::Sim;
            fake
        }
        // Two hours of presses.
        Mode::FakePad => (1..2400).fold(Fake::default(), |fake, i| {
            let name = if i % 3 == 0 {
                "left steer"
            } else {
                "right steer"
            };
            fake.press(f64::from(i) * 3.0, name)
        }),
        _ => Fake::default(),
    }
}

/// The default is a family name. A trainer chosen from a scan uses its full name.
async fn connect(
    adapter: trainer::Adapter,
    name: &str,
    cancelled: impl FnMut() -> bool,
) -> Result<trainer::Ftms> {
    connect_matching(adapter, name, name != DEFAULT_TRAINER, cancelled).await
}

async fn serve(mut jobs: UnboundedReceiver<Job>, config: Config, shared: Handle) {
    // Created on first use: fake mode must never touch Bluetooth.
    let mut adapter = None;
    // Keep the original handle on this thread. A setting, scan or compatibility
    // check must never redirect a manual retry to another bike.
    let mut original = None;
    let mut simulated = None;
    // The name the last manual release looked for, until a ride starts.
    let mut asked: Option<String> = None;
    let mut asleep = match config.mode {
        Mode::FakeAsleep(releases) => releases,
        _ => 0,
    };
    while let Some(job) = jobs.recv().await {
        match job {
            Job::Ride {
                plan,
                mut inputs,
                lock,
            } => {
                original = None;
                simulated = None;
                asked = None;
                diagnostics::record(Event::RideConnecting);
                let work = async {
                    if config.mode == Mode::Real {
                        let adapter = bluetooth(&mut adapter).await?;
                        // Looked up first: no scan may happen during the ride.
                        let strap = match &plan.hr_name {
                            Some(name) => find_strap(&adapter, name, &shared).await,
                            None => None,
                        };
                        let mut cancelled = false;
                        let bike = connect(adapter.clone(), &plan.trainer_name, || {
                            cancelled |= quit_requested(&mut inputs);
                            cancelled
                        })
                        .await;
                        if cancelled {
                            return Ok(());
                        }
                        let bike = original.insert(bike?);
                        let firmware = bike.firmware_version().await;
                        lock_shared(&shared).firmware = firmware;
                        match bike.subscribe_ride().await {
                            Ok(missing) if !missing.is_empty() => {
                                diagnostics::record(Event::OptionalDataMissing);
                                note(
                                    &shared,
                                    format!(
                                        "Not all bike data is available: {}",
                                        missing.join("; ")
                                    ),
                                )
                            }
                            Ok(_) => {}
                            Err(e) => {
                                let _ = bike.disconnect().await;
                                return Err(e);
                            }
                        }
                        let latest = Latest::default();
                        let following = strap.map(|strap| {
                            let follow = hr::follow(adapter.clone(), strap.clone(), latest.clone());
                            (strap, tokio::spawn(follow))
                        });
                        let mut both = WithHeartRate {
                            trainer: bike,
                            latest,
                        };
                        let result = run(&mut both, *plan, inputs, &config, &shared).await;
                        if let Some((strap, task)) = following {
                            task.abort();
                            let _ = task.await;
                            let _ = tokio::time::timeout(
                                Duration::from_secs(2),
                                hr::stop(&adapter, &strap),
                            )
                            .await;
                        }
                        result
                    } else {
                        run(
                            simulated.insert(fake(config.mode)),
                            *plan,
                            inputs,
                            &config,
                            &shared,
                        )
                        .await
                    }
                };
                let result = guarded(work).await;
                // Unlocked before the state says the trainer is free again.
                drop(lock);
                ride_over(&shared, result);
            }
            Job::Release { trainer_name, lock } => {
                diagnostics::record(Event::ManualRelease);
                if let Some(name) = trainer_name {
                    asked = Some(name);
                    original = None;
                    simulated = None;
                }
                let work = async {
                    let easy = lock_shared(&shared).easy.clone();
                    if let Some(bike) = &mut original {
                        return retry_original(bike, &easy).await;
                    }
                    if let Some(bike) = &mut simulated {
                        return retry_original(bike, &easy).await;
                    }
                    // Never connected, so the whole release, also when it is repeated.
                    let name = asked.as_deref().context("Original trainer unavailable")?;
                    if asleep > 0 {
                        asleep -= 1;
                        bail!("no FTMS device matching '{name}'");
                    }
                    if config.mode != Mode::Real {
                        return release_new(simulated.insert(fake(config.mode)), &shared).await;
                    }
                    let adapter = bluetooth(&mut adapter).await?;
                    let bike = original.insert(connect(adapter, name, || false).await?);
                    release_new(bike, &shared).await
                };
                let result = guarded(work).await;
                drop(lock);
                release_over(&shared, result);
            }
            Job::Check {
                trainer_name,
                reply,
                lock,
            } => {
                let work = async {
                    diagnostics::record(Event::CompatibilityCheck);
                    let simulated = config.mode != Mode::Real;
                    let ((control, watts), (buttons, gears)) = if simulated {
                        (fake(config.mode).control().await?, (true, true))
                    } else {
                        let adapter = bluetooth(&mut adapter).await?;
                        let mut bike = connect(adapter, &trainer_name, || false).await?;
                        let check = async {
                            bike.subscribe_ride().await?;
                            bike.control().await
                        }
                        .await;
                        let inputs = bike.wahoo_inputs();
                        bike.disconnect().await?;
                        (check?, inputs)
                    };
                    diagnostics::record(control.into());
                    lock_shared(&shared).last_capability = Some((trainer_name, control));
                    Ok(TrainerCheck {
                        simulated,
                        mode: mode_name(control),
                        watts: (control == Control::Erg).then_some(watts),
                        buttons,
                        gears,
                    })
                };
                let result = guarded(work).await;
                if result.is_err() {
                    diagnostics::record(Event::CompatibilityFailed);
                }
                drop(lock);
                let mut data = lock_shared(&shared);
                data.state = after_job(&config, &data.state);
                let _ = reply.send(result);
            }
            Job::Scan { reply, lock } => {
                diagnostics::record(Event::ScanStarted);
                let work = async {
                    if config.mode != Mode::Real {
                        return Ok(fake_devices());
                    }
                    let found = trainer::scan(&bluetooth(&mut adapter).await?, None).await?;
                    let devices = found.into_iter().map(|f| Device {
                        name: f.name,
                        trainer: f.trainer,
                        heart_rate: f.heart_rate,
                    });
                    Ok(devices.collect())
                };
                let result = guarded(work).await;
                diagnostics::record(if result.is_ok() {
                    Event::ScanComplete
                } else {
                    Event::ScanFailed
                });
                drop(lock);
                let mut data = lock_shared(&shared);
                data.state = after_job(&config, &data.state);
                let _ = reply.send(result);
            }
        }
    }
}

/// The first manual release on a bike, in whatever mode it was left.
async fn release_new(bike: &mut impl Trainer, shared: &Handle) -> Result<bool> {
    let easy = rescue_easy(bike).await;
    lock_shared(shared).easy = easy.clone();
    let ok = rescue(bike, &easy).await;
    let _ = bike.disconnect().await;
    ok
}

/// The same bike and settings again. Leaves 5 s of `SHUTDOWN_LIMIT` for the disconnect.
async fn retry_original(bike: &mut impl Trainer, easy: &[trainer::ftms::Command]) -> Result<bool> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(24);
    let ok = recover(bike, easy, deadline, true).await;
    let _ = bike.disconnect().await;
    Ok(ok)
}

async fn bluetooth(slot: &mut Option<trainer::Adapter>) -> Result<trainer::Adapter> {
    if slot.is_none() {
        *slot = Some(trainer::adapter().await?);
    }
    slot.clone().context("no Bluetooth adapter")
}

/// Adds to the notice shown during the ride, once.
fn add_notice(state: &mut State, text: &str) {
    match &mut state.notice {
        Some(earlier) if earlier.contains(text) => {}
        Some(earlier) => *earlier = format!("{earlier} {text}"),
        None => state.notice = Some(text.into()),
    }
}

fn note(shared: &Handle, text: String) {
    add_notice(&mut lock_shared(shared).state, &text);
}

/// Whether the rider has cancelled. Only used before the ride loop takes over.
fn quit_requested(inputs: &mut UnboundedReceiver<Input>) -> bool {
    let mut quit = false;
    while let Ok(input) = inputs.try_recv() {
        quit |= matches!(input, Input::Quit | Input::Shutdown(_));
    }
    quit
}

/// A missing strap only costs the heart rate.
async fn find_strap(
    adapter: &trainer::Adapter,
    name: &str,
    shared: &Handle,
) -> Option<trainer::Peripheral> {
    let found = trainer::scan(adapter, Some(name)).await.ok();
    let strap = found
        .into_iter()
        .flatten()
        .find(|f| f.heart_rate && f.name.contains(name));
    if strap.is_none() {
        diagnostics::record(Event::StrapUnavailable);
        note(shared, format!("Heart rate strap '{name}' not found."));
    }
    strap.map(|f| f.peripheral)
}

fn fake_devices() -> Vec<Device> {
    vec![
        Device {
            name: DEFAULT_TRAINER.into(),
            trainer: true,
            heart_rate: false,
        },
        Device {
            name: "Fake strap".into(),
            trainer: false,
            heart_rate: true,
        },
    ]
}

/// A panic in one job must not take the control thread with it.
async fn guarded<T>(work: impl Future<Output = Result<T>>) -> Result<T> {
    AssertUnwindSafe(work)
        .catch_unwind()
        .await
        .unwrap_or_else(|_| Err(anyhow!("internal error")))
}

/// Rides on a connected trainer and records.
async fn run(
    trainer: &mut impl Trainer,
    plan: Plan,
    mut inputs: UnboundedReceiver<Input>,
    config: &Config,
    shared: &Handle,
) -> Result<()> {
    // Cancelled while connecting: control is never taken.
    if quit_requested(&mut inputs) {
        let _ = trainer.disconnect().await;
        return Ok(());
    }
    // Asked before control is taken: not every trainer can hold watts.
    let (control, watts) = match trainer.control().await {
        Ok(found) => found,
        Err(e) => {
            let _ = trainer.disconnect().await;
            return Err(e);
        }
    };
    {
        let mut data = lock_shared(shared);
        diagnostics::record(control.into());
        data.control = Some(control);
        data.easy = ride_easy(control, watts.0);
        data.last_capability = Some((plan.trainer_name.clone(), control));
    }
    let limits = (f64::from(*GRADE_PCT.start()), f64::from(*GRADE_PCT.end()));
    let mut ride = Ride::new(plan.route, plan.profile, limits)
        .with_control(control)
        .with_watts(watts);
    let free_ride = plan.free.is_some();
    let mut fetching = None;
    if let Some(free) = plan.free {
        ride = ride.with_road(free.road);
        let (roads, wanted) = watch::channel(None);
        let (heights, jobs) = unbounded_channel();
        let inputs = free.inputs;
        let workers = [
            tokio::spawn(roads_reader(
                free.roads_db.clone(),
                wanted,
                inputs.clone(),
                shared.clone(),
            )),
            tokio::spawn(heights_worker(free.services, jobs, inputs, shared.clone())),
        ];
        let asked = HashSet::new();
        fetching = Some((
            Fetching {
                roads,
                heights,
                asked,
            },
            workers,
        ));
    }
    let grade = matches!(plan.program, Program::Grade);
    let (ride, workout_id) = match plan.program {
        Program::Grade => (ride, None),
        Program::Workout(id, workout) => (ride.with_workout(workout), Some(id)),
        Program::Target {
            watts: target,
            free,
        } => (ride.with_target(target, free), None),
    };
    match control {
        Control::Sim if !grade => note(shared, SIM_NOTICE.into()),
        Control::None => note(
            shared,
            "This trainer lacks compatible grade control. The app only reads ride data.".into(),
        ),
        _ => {}
    }
    let route_id = plan.route_id;
    let started = || -> Result<(Store, i64)> {
        let store = Store::open(&config.database)?;
        let session = store.start(&Session {
            start_unix: SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64,
            route_name: &plan.name,
            route_id,
            workout_id,
            free_ride,
            profile: plan.profile,
        })?;
        if ride.route.repeating() {
            store.mark_circuit(session)?;
        }
        Ok((store, session))
    };
    let (fetching, workers) = fetching.unzip();
    let result = match started() {
        Ok((store, session)) => {
            diagnostics::record(Event::RideStarted);
            lock_shared(shared).state.session_id = Some(session);
            let result = record(trainer, ride, inputs, &store, session, shared, fetching).await;
            if free_ride {
                keep(&store, session, shared);
            }
            result
        }
        Err(e) => {
            let _ = trainer.disconnect().await;
            Err(e)
        }
    };
    for worker in workers.into_iter().flatten() {
        worker.abort();
    }
    result
}

/// Saves a free ride's road as a route, so it can be ridden again offline.
fn keep(store: &Store, session: i64, shared: &Handle) {
    let state = &mut lock_shared(shared).state;
    match store.keep_free_ride(session) {
        Ok(route_id) => state.route_id = route_id,
        Err(e) => state.warning = Some(format!("The road was not saved as a route: {e:#}")),
    }
}

async fn record(
    trainer: &mut impl Trainer,
    mut ride: Ride,
    mut inputs: UnboundedReceiver<Input>,
    store: &Store,
    session: i64,
    shared: &Handle,
    mut fetching: Option<Fetching>,
) -> Result<()> {
    // Held until the trainer is released.
    let _awake = Awake::new();
    // From the ride itself, not the state: a workout started during the ride clears the
    // state's flag before the ride has taken it.
    let mut workout_done = false;
    let mut check = bike_report::Check::new(&ride, &lock_shared(shared));
    let result = drive(
        trainer,
        &mut ride,
        &mut inputs,
        |sample| store.add_sample(session, sample),
        |report| {
            check.observe(&report);
            if matches!(report, Report::Sampled { .. }) {
                return Ok(());
            }
            if let (Report::Status { ride, .. }, Some(fetching)) = (&report, &mut fetching) {
                ask(ride, fetching);
            }
            if let Report::Status { ride, .. } = &report {
                let done = ride.workout.is_some() && ride.finished();
                if done && !workout_done {
                    complete_planned(store, session, shared);
                }
                workout_done = done;
            }
            apply(&mut lock_shared(shared), report);
            Ok(())
        },
    )
    .await;
    let result = result.and(store.finish(session));
    if store.save_bike_report(session, &check.finish()).is_err() {
        lock_shared(shared)
            .state
            .warning
            .get_or_insert_with(|| "Bike report could not be saved.".into());
    }
    result
}

/// A workout ran to its end: marks the planned entry it fulfils, unless the rider ended it.
fn complete_planned(store: &Store, session: i64, shared: &Handle) {
    let (ended, workout) = {
        let shared = lock_shared(shared);
        (shared.workout_ended, shared.state.workout_id)
    };
    let Some(workout) = workout.filter(|_| !ended) else {
        return;
    };
    let marked = store
        .today()
        .and_then(|day| store.complete_planned(session, workout, &day));
    if let Err(e) = marked {
        note(
            shared,
            format!("The planned workout was not marked done: {e:#}."),
        );
    }
}

/// Tells the fetchers what a free ride needs now. Each stretch is asked for once.
fn ask(ride: &Ride, fetching: &mut Fetching) {
    let Some(road) = &ride.road else { return };
    let needs = road.needs(ride.route.length_m(), ride.distance_m);
    fetching.roads.send_if_modified(|wanted| {
        let changed = *wanted != needs.roads;
        *wanted = needs.roads;
        changed
    });
    for (key, points) in needs.heights {
        if fetching.asked.insert((key, points.len())) {
            let _ = fetching.heights.send((key, points));
        }
    }
}

fn apply(shared: &mut Shared, report: Report) {
    diagnostics::report(&report);
    let riding = |paused| {
        if paused { Phase::Paused } else { Phase::Riding }
    };
    match report {
        Report::Sampled { .. } => {}
        Report::Status { ride, gear, paused } => {
            let here = ride.here();
            shared.paused = paused;
            let state = &mut shared.state;
            state.phase = riding(paused);
            state.speed_kmh = ride.speed_mps * 3.6;
            state.power_3s_w = ride.power_3s_w();
            state.avg_power_w = ride.avg_power_w();
            state.w_per_kg = f64::from(state.power_3s_w) / ride.profile.rider_kg;
            state.power_zone = ride.profile.power_zone(state.power_3s_w);
            state.cadence_rpm = ride.cadence_rpm;
            state.hr_bpm = ride.hr_bpm;
            state.hr_zone = ride.hr_bpm.map(|bpm| ride.profile.hr_zone(bpm));
            state.grade_pct = ride.grade_pct();
            state.ascent_m = ride.ascent_m;
            state.elapsed_s = ride.recorded_s;
            state.waiting = ride.waiting();
            state.route_done = ride.route_done();
            state.workout_done = ride.workout.is_some() && ride.finished();
            state.distance_m = ride.distance_m;
            state.lat = here.lat;
            state.lng = here.lng;
            let (block, into) = ride.position();
            let running = ride.workout.as_ref().and_then(|w| w.blocks.get(block));
            state.block = block as u32;
            state.blocks = ride.workout.as_ref().map_or(0, |w| w.blocks.len() as u32);
            state.block_left_s = running.map_or(0, |b| b.seconds - into);
            state.target_w = ride.target_w();
            state.next_w = ride.block_watts(block + 1, 0);
            state.intensity_pct = ride.intensity_pct();
            state.eased = ride.eased();
            state.hold_w = ride.hold_w();
            state.holds_watts = ride.control() == Control::Erg;
            state.gear = gear.map(|g| format!("{}/{}", g.front, g.rear));
            state.length_m = ride.length_m();
            if let Some(road) = &ride.road {
                state.junctions = road.junctions(ride.length_m(), ride.distance_m);
                if shared.route.as_ref().map(Route::length_m) != Some(ride.length_m()) {
                    shared.route = Some(ride.route.clone());
                }
            }
        }
        Report::Zoom(steps) => shared.state.zoom_steps = steps,
        Report::Pad(pad) => {
            shared.pad_seq += 1;
            let action = match pad {
                Pad::NextOption => "nextOption",
                Pad::PrevOption => "prevOption",
                Pad::LeftFront => "leftFront",
                Pad::LeftBack => "leftBack",
                Pad::RightFront => "rightFront",
                Pad::RightBack => "rightBack",
            };
            let kept = &mut shared.state.pad;
            kept.push(PadPress {
                seq: shared.pad_seq,
                action,
            });
            if kept.len() > PAD_KEPT {
                kept.remove(0);
            }
        }
        Report::Paused(paused) => {
            shared.paused = paused;
            if matches!(shared.state.phase, Phase::Riding | Phase::Paused) {
                shared.state.phase = riding(paused);
            }
        }
        Report::LinkLost(e) => {
            shared.state.phase = Phase::Reconnecting;
            shared.state.link_losses += 1;
            shared.state.message = Some(format!("link lost: {e}"));
        }
        Report::ReconnectFailed(e) => shared.state.message = Some(format!("reconnecting: {e}")),
        Report::Reconnected => {
            shared.state.phase = riding(shared.paused);
            shared.state.message = None;
        }
        // Shown from `route_done`.
        Report::Finished => {}
        Report::NotSaved(e) => {
            shared.state.warning = Some(format!("The ride is not being saved: {e}. Retrying."));
        }
        Report::Saved => shared.state.warning = None,
        Report::Releasing | Report::ReleaseRetry => shared.state.phase = Phase::Releasing,
        Report::Released { ok } => shared.state.release_ok = Some(ok),
    }
}

fn ride_over(shared: &Handle, result: Result<()>) {
    let mut shared = lock_shared(shared);
    shared.inputs = None;
    let controlled = shared.control != Some(Control::None);
    let state = &mut shared.state;
    diagnostics::record(match (&result, state.session_id) {
        (Err(_), _) => Event::RideFailed,
        (Ok(_), None) => Event::RideCancelled,
        (Ok(_), Some(_)) => Event::RideEnded,
    });
    match result {
        Err(e) => {
            state.message = Some(format!("{e:#}"));
            // Control may have been taken without a confirmed release.
            if state.session_id.is_some() && state.release_ok.is_none() {
                state.release_ok = Some(!controlled);
            }
            // Only a failed save or a panic ends a ride with an error, a lost link does not.
            if state.session_id.is_some() {
                state.warning = Some("The ride may not be fully saved.".into());
            }
        }
        // Cancelled before the ride began: nothing left to say.
        Ok(()) if state.session_id.is_none() => state.message = None,
        Ok(()) => {}
    }
    state.quit_ask = None;
    // Without a session no ride happened: back to the start with the reason.
    state.phase = if state.session_id.is_some() {
        Phase::Finished
    } else {
        Phase::Idle
    };
}

fn release_over(shared: &Handle, result: Result<bool>) {
    let state = &mut lock_shared(shared).state;
    let outcome = result.and_then(|ok| {
        if !ok {
            bail!("the trainer did not confirm every step");
        }
        Ok(())
    });
    diagnostics::record(if outcome.is_ok() {
        Event::ReleaseConfirmed
    } else {
        Event::ReleaseUnconfirmed
    });
    state.release_ok = Some(outcome.is_ok());
    state.message = Some(match outcome {
        Ok(()) => "resistance released".into(),
        Err(e) => format!("not released: {e:#}"),
    });
    state.quit_ask = None;
    state.phase = Phase::Idle;
}

/// Stops idle sleep, display sleep and App Nap while it lives.
#[cfg(target_os = "macos")]
struct Awake(
    objc2::rc::Retained<objc2::runtime::ProtocolObject<dyn objc2::runtime::NSObjectProtocol>>,
);

#[cfg(target_os = "macos")]
impl Awake {
    fn new() -> Self {
        use objc2_foundation::{NSActivityOptions, NSProcessInfo, NSString};
        let options = NSActivityOptions::UserInitiated
            | NSActivityOptions::IdleDisplaySleepDisabled
            | NSActivityOptions::LatencyCritical;
        Self(
            NSProcessInfo::processInfo()
                .beginActivityWithOptions_reason(options, &NSString::from_str("Riding")),
        )
    }
}

#[cfg(target_os = "macos")]
impl Drop for Awake {
    fn drop(&mut self) {
        // SAFETY: the token came from `beginActivityWithOptions` and is ended once.
        unsafe { objc2_foundation::NSProcessInfo::processInfo().endActivity(&self.0) };
    }
}

/// Belongs to the thread that made it: the control thread, which also drops it.
#[cfg(windows)]
struct Awake;

#[cfg(windows)]
impl Awake {
    fn new() -> Self {
        use windows_sys::Win32::System::Power::*;
        // SAFETY: only sets flags of this thread.
        unsafe {
            SetThreadExecutionState(ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED)
        };
        Self
    }
}

#[cfg(windows)]
impl Drop for Awake {
    fn drop(&mut self) {
        use windows_sys::Win32::System::Power::*;
        // SAFETY: as above.
        unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
    }
}

/// Asks the desktop over D-Bus, on a thread of its own: a slow desktop must not hold up the
/// ride. The thread ends when this is dropped; a crash ends the connection, which undoes it too.
// shortcut: a desktop with neither service may still sleep, add logind or the portal then.
#[cfg(target_os = "linux")]
struct Awake(#[allow(dead_code)] std::sync::mpsc::Sender<()>);

#[cfg(target_os = "linux")]
impl Awake {
    fn new() -> Self {
        let (held, dropped) = std::sync::mpsc::channel::<()>();
        std::thread::spawn(move || {
            let Ok(bus) = dbus::blocking::Connection::new_session() else {
                return;
            };
            // The first keeps the display on, the second stops the suspend.
            let services = [
                (
                    "org.freedesktop.ScreenSaver",
                    "/org/freedesktop/ScreenSaver",
                ),
                (
                    "org.freedesktop.PowerManagement.Inhibit",
                    "/org/freedesktop/PowerManagement/Inhibit",
                ),
            ]
            .map(|(name, path)| {
                // The bus name of the second has no ".Inhibit".
                let service = name.trim_end_matches(".Inhibit");
                (name, bus.with_proxy(service, path, Duration::from_secs(5)))
            });
            let cookies = services.each_ref().map(|(name, service)| {
                service
                    .method_call(*name, "Inhibit", ("Velocal Ride", "Riding"))
                    .map(|(cookie,): (u32,)| cookie)
            });
            let _ = dropped.recv();
            for ((name, service), cookie) in services.iter().zip(cookies) {
                if let Ok(cookie) = cookie {
                    let _: std::result::Result<(), _> =
                        service.method_call(*name, "UnInhibit", (cookie,));
                }
            }
        });
        Self(held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_core::ride::Sample;
    use trainer::ftms::Command;

    /// A 2 km road at 8 %.
    fn gpx() -> String {
        let points: String = (0..=200)
            .map(|i| {
                let d = f64::from(i * 10);
                let (lat, ele) = (d / 111_194.93, 500.0 + d * 0.08);
                format!(r#"<trkpt lat="{lat}" lon="7"><ele>{ele}</ele></trkpt>"#)
            })
            .collect();
        format!("<gpx><trk><trkseg>{points}</trkseg></trk></gpx>")
    }

    /// A fresh folder with a database holding one route.
    pub(super) fn setup(name: &str, mode: Mode) -> (Config, i64) {
        let dir = std::env::temp_dir().join(format!("vt-app-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        setup_in(dir, mode)
    }

    fn setup_in(dir: PathBuf, mode: Mode) -> (Config, i64) {
        let config = Config {
            mode,
            database: dir.join("fake.db"),
            export_dir: dir,
        };
        let id = Store::open(&config.database)
            .unwrap()
            .import_route("hill", &gpx())
            .unwrap();
        (config, id)
    }

    fn plan(config: &Config, id: i64) -> Plan {
        let (name, route) = Store::open(&config.database).unwrap().route(id).unwrap();
        Plan {
            route,
            route_id: Some(id),
            free: None,
            program: Program::Grade,
            name,
            profile: Profile::default(),
            trainer_name: String::new(),
            hr_name: None,
        }
    }

    /// 80 s: a warmup, three intervals and a cooldown, eight blocks in all.
    const INTERVALS: &str = r#"<workout_file><name>Intervals</name><workout>
        <Warmup Duration="10" PowerLow="0.25" PowerHigh="0.75"/>
        <IntervalsT Repeat="3" OnDuration="10" OffDuration="10" OnPower="1.0" OffPower="0.5"/>
        <Cooldown Duration="10" PowerLow="0.5" PowerHigh="0.25"/>
        </workout></workout_file>"#;

    fn workout_plan(config: &Config) -> Plan {
        let store = Store::open(&config.database).unwrap();
        let id = store.import_workout("i.zwo", INTERVALS).unwrap();
        let workout = store.workout(id).unwrap();
        Plan {
            name: workout.name.clone(),
            program: Program::Workout(id, workout),
            ..plan(config, 1)
        }
    }

    /// Runs a ride on `fake` with the inputs at the given seconds of paused time.
    async fn ride(
        config: &Config,
        id: i64,
        fake: &mut Fake,
        inputs: &[(f64, Input)],
    ) -> (Handle, State) {
        ride_plan(config, plan(config, id), fake, inputs).await
    }

    async fn ride_plan(
        config: &Config,
        plan: Plan,
        fake: &mut Fake,
        inputs: &[(f64, Input)],
    ) -> (Handle, State) {
        let shared = Handle::default();
        lock_shared(&shared).state = idle(config);
        let (sender, receiver) = unbounded_channel();
        let inputs = inputs.to_vec();
        let keyboard = tokio::spawn(async move {
            let started = tokio::time::Instant::now();
            for (at, input) in inputs {
                tokio::time::sleep_until(started + Duration::from_secs_f64(at)).await;
                let _ = sender.send(input);
            }
            std::future::pending::<()>().await;
        });
        let result = run(fake, plan, receiver, config, &shared).await;
        keyboard.abort();
        ride_over(&shared, result);
        let state = lock_shared(&shared).state.clone();
        (shared, state)
    }

    fn released(fake: &Fake) -> bool {
        matches!(
            fake.commands.as_slice(),
            [.., Command::Simulation { grade_pct, .. }, Command::Reset] if *grade_pct == 0.0
        )
    }

    #[tokio::test(start_paused = true)]
    async fn bike_report_separates_gears_and_pauses() {
        let (config, id) = setup("bike-report", Mode::Fake);
        let gear = |rear| {
            Step::Emit(trainer::Event::Gear(trainer::wahoo::Gear {
                front: 2,
                front_count: 2,
                rear,
                rear_count: 11,
            }))
        };
        let mut fake = Fake::default()
            .at(0.5, gear(7))
            .press(2.0, "left steer")
            .at(92., gear(9));
        let (_, state) = ride(
            &config,
            id,
            &mut fake,
            &[
                (36., Input::Pause(true)),
                (56., Input::Pause(false)),
                (112., Input::Quit),
            ],
        )
        .await;
        let summary = Store::open(&config.database)
            .unwrap()
            .report(state.session_id.unwrap())
            .unwrap()
            .bike_report
            .unwrap();
        let (before, after) = summary.split_once("Paused").unwrap();
        let (gap, after) = after.split_once("Resumed").unwrap();
        assert!(!gap.contains("rpm"));
        for part in [before, after] {
            assert!(part.contains("2/7 | 200.0 W, 90.0 rpm"), "{summary}");
        }
        assert!(after.contains("2/9 |"), "{summary}");
        assert!(before.contains("Button PrevOption"));
        assert!(after.ends_with("Release: confirmed\n"));
        assert!(!summary.contains("bpm"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_ride_is_recorded_finished_and_released() {
        let (config, id) = setup("recorded", Mode::Fake);
        let mut fake = Fake::default();
        let (_, state) = ride(&config, id, &mut fake, &[(10.5, Input::Quit)]).await;
        assert_eq!(state.phase, Phase::Finished);
        assert_eq!(state.release_ok, Some(true));
        assert_eq!(state.elapsed_s, 11);
        assert!(state.distance_m > 0.0 && state.power_3s_w == 200);
        assert_eq!((state.power_zone, state.hr_zone), (4, None));
        assert!(state.ascent_m > 0.0 && !state.waiting && !state.route_done);
        assert!(released(&fake));
        let history = Store::open(&config.database).unwrap().history().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].seconds, 11);
        assert!(!history[0].recording);
    }

    #[tokio::test(start_paused = true)]
    async fn the_ride_goes_on_after_the_route_until_stopped() {
        let (config, id) = setup("end", Mode::Fake);
        let mut fake = Fake::default();
        let (_, state) = ride(&config, id, &mut fake, &[(1500.5, Input::Quit)]).await;
        assert_eq!(state.phase, Phase::Finished);
        assert!(state.route_done && state.distance_m > 3000.0, "{state:?}");
        assert_eq!((state.elapsed_s, state.grade_pct), (1501, 0.0));
        assert!(released(&fake));
        // The export holds the ride past the finish.
        let path = config.export_dir.join("end.fit");
        let session = state.session_id.unwrap();
        Store::open(&config.database)
            .unwrap()
            .export(session, &path)
            .unwrap();
        assert!(
            store::describe(path.to_str().unwrap())
                .unwrap()
                .ends_with("records=1501")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn cancelling_while_connecting_never_takes_control() {
        let (config, id) = setup("cancel", Mode::Fake);
        let mut fake = Fake::default();
        let shared = Handle::default();
        let (sender, receiver) = unbounded_channel();
        sender.send(Input::Quit).unwrap();
        lock_shared(&shared).state.message = Some("cancelling".into());
        let result = run(&mut fake, plan(&config, id), receiver, &config, &shared).await;
        ride_over(&shared, result);
        assert!(fake.commands.is_empty());
        assert_eq!(lock_shared(&shared).state.phase, Phase::Idle);
        assert_eq!(lock_shared(&shared).state.message, None);
        let history = Store::open(&config.database).unwrap().history().unwrap();
        assert!(history.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn a_dropped_link_is_counted_and_the_ride_goes_on() {
        let (config, id) = setup("drop", Mode::Fake);
        let mut fake = Fake::default().at(5.0, Step::Drop);
        let (_, state) = ride(&config, id, &mut fake, &[(40.0, Input::Quit)]).await;
        assert_eq!(state.link_losses, 1);
        assert_eq!(state.release_ok, Some(true));
        assert_eq!(state.message, None);
        assert!(state.elapsed_s > 20);
    }

    #[tokio::test(start_paused = true)]
    async fn quitting_while_the_trainer_is_gone_reports_the_failed_release() {
        let (config, id) = setup("vanish", Mode::Fake);
        let mut fake = Fake::default().at(5.0, Step::Vanish);
        let (_, state) = ride(&config, id, &mut fake, &[(30.0, Input::Quit)]).await;
        assert_eq!(state.phase, Phase::Finished);
        assert_eq!(state.release_ok, Some(false));
        assert_eq!(fake.release_attempts, 1);
        assert_eq!(state.warning, None, "all of it was saved");
        assert!(state.fallbacks.contains("make release"));
        let summary = Store::open(&config.database)
            .unwrap()
            .report(state.session_id.unwrap())
            .unwrap()
            .bike_report
            .unwrap();
        assert!(summary.contains("Link lost"));
        assert!(summary.ends_with("Release: unconfirmed\n"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_recording_error_is_shown_and_the_ride_goes_on() {
        let (config, id) = setup("disk", Mode::Fake);
        let store = Store::open(&config.database).unwrap();
        let session = store
            .start(&Session {
                start_unix: 1,
                route_name: "hill",
                route_id: Some(id),
                workout_id: None,
                free_ride: false,
                profile: Profile::default(),
            })
            .unwrap();
        // A second sample for the same second is refused by the database.
        store
            .add_sample(
                session,
                &Sample {
                    elapsed_s: 3,
                    distance_m: 0.0,
                    lat: None,
                    lng: None,
                    altitude_m: None,
                    grade_pct: 0.0,
                    speed_mps: 0.0,
                    power_w: 0,
                    cadence_rpm: None,
                    hr_bpm: None,
                    target_power_w: None,
                    lap: 0,
                },
            )
            .unwrap();
        let mut fake = Fake::default();
        let shared = Handle::default();
        lock_shared(&shared).state.session_id = Some(session);
        let (sender, inputs) = unbounded_channel();
        let watch = shared.clone();
        let keyboard = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            let seen = lock_shared(&watch).state.clone();
            sender.send(Input::Quit).unwrap();
            seen
        });
        let (_, route) = Store::open(&config.database).unwrap().route(id).unwrap();
        let result = record(
            &mut fake,
            Ride::new(route, Profile::default(), (-10.0, 15.0)),
            inputs,
            &store,
            session,
            &shared,
            None,
        )
        .await;
        // Long after the failure the ride is still on, with a warning.
        let during = keyboard.await.unwrap();
        assert_eq!(during.phase, Phase::Riding);
        assert!(during.warning.unwrap().contains("UNIQUE"));
        assert!(result.is_err());
        assert!(released(&fake));
        ride_over(&shared, result);
        let state = lock_shared(&shared).state.clone();
        assert!(state.message.unwrap().contains("could not be saved"));
        assert_eq!(
            state.warning.as_deref(),
            Some("The ride may not be fully saved.")
        );
        assert_eq!(state.release_ok, Some(true));
        assert_eq!(state.phase, Phase::Finished);
    }

    #[tokio::test(start_paused = true)]
    async fn pausing_twice_stays_paused() {
        let (config, id) = setup("pause", Mode::Fake);
        let mut fake = Fake::default();
        let shared = Handle::default();
        let (sender, receiver) = unbounded_channel();
        let watch = shared.clone();
        let keyboard = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(3)).await;
            sender.send(Input::Pause(true)).unwrap();
            sender.send(Input::Pause(true)).unwrap();
            tokio::time::sleep(Duration::from_secs(3)).await;
            let phase = lock_shared(&watch).state.phase;
            sender.send(Input::Quit).unwrap();
            phase
        });
        run(&mut fake, plan(&config, id), receiver, &config, &shared)
            .await
            .unwrap();
        assert_eq!(keyboard.await.unwrap(), Phase::Paused);
    }

    #[test]
    fn a_reconnect_keeps_the_pause() {
        let mut shared = Shared::default();
        shared.state.phase = Phase::Riding;
        apply(&mut shared, Report::LinkLost("gone".into()));
        apply(&mut shared, Report::Paused(true));
        assert_eq!(shared.state.phase, Phase::Reconnecting);
        apply(&mut shared, Report::Reconnected);
        assert_eq!(shared.state.phase, Phase::Paused);
    }

    /// The real thread and clock, as the app uses them.
    pub(super) fn wait_for(controller: &Controller, wanted: Phase) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while controller.state().phase != wanted {
            assert!(Instant::now() < deadline, "{:?}", controller.state());
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    #[test]
    fn unresolved_release_survives_done_scan_and_check() {
        let (config, id) = setup("pending-release", Mode::Fake);
        let controller = Controller::new(config).unwrap();
        {
            let state = &mut lock_shared(&controller.shared).state;
            state.phase = Phase::Finished;
            state.release_ok = Some(false);
            state.warning = Some("not saved".into());
        }
        controller.dismiss(controller.state().generation, false);
        assert_eq!(controller.state().release_ok, Some(false));
        controller.scan().unwrap().blocking_recv().unwrap().unwrap();
        assert_eq!(controller.state().release_ok, Some(false));
        controller
            .check_trainer()
            .unwrap()
            .blocking_recv()
            .unwrap()
            .unwrap();
        assert_eq!(controller.state().release_ok, Some(false));
        assert!(controller.start(id, ControlMode::Grade).is_err());
        assert_eq!(controller.state().warning.as_deref(), Some("not saved"));
        // Without any bike to repeat it on, it stays unconfirmed.
        let failed = press_release(&controller, None);
        assert_eq!(failed.release_ok, Some(false));
        assert_eq!(failed.warning.as_deref(), Some("not saved"));
        let old = failed.generation;
        controller.dismiss(old, true);
        assert_eq!(controller.state().release_ok, None);
        controller.start(id, ControlMode::Grade).unwrap();
        assert_ne!(controller.state().generation, old);
        assert!(controller.release(Some(old)).is_err());
        controller.shutdown();
    }

    /// Presses a release button and returns the result.
    fn press_release(controller: &Controller, retry: Option<u32>) -> State {
        controller.release(retry).unwrap();
        wait_for(controller, Phase::Idle);
        controller.state()
    }

    #[test]
    fn a_manual_release_that_never_connected_can_be_repeated() {
        let (config, _) = setup("asleep", Mode::FakeAsleep(1));
        let controller = Controller::new(config).unwrap();
        let failed = press_release(&controller, None);
        assert_eq!(failed.release_ok, Some(false));
        let awake = press_release(&controller, Some(failed.generation));
        assert_eq!(awake.release_ok, Some(true), "{:?}", awake.message);
    }

    #[test]
    fn every_release_button_repeats_the_pending_release_not_a_new_selection() {
        let (config, _) = setup("asleep-other", Mode::FakeAsleep(2));
        let controller = Controller::new(config).unwrap();
        let store = controller.store().unwrap();
        store.save_devices(Some("First bike"), None).unwrap();
        let failed = press_release(&controller, None);
        store.save_devices(Some("Other bike"), None).unwrap();
        let failed = press_release(&controller, Some(failed.generation));
        assert_eq!(
            failed.message.as_deref(),
            Some("not released: no FTMS device matching 'First bike'")
        );
        // The buttons on Devices and beside an interrupted ride name no release.
        assert_eq!(press_release(&controller, None).release_ok, Some(true));
    }

    #[tokio::test(start_paused = true)]
    async fn a_manual_retry_scans_for_the_same_bike_when_the_system_forgot_it() {
        let easy = ride_easy(Control::Erg, 50);
        let mut fake = Fake::default();
        fake.forgotten = true;
        assert!(retry_original(&mut fake, &easy).await.unwrap());
        assert_eq!((fake.release_attempts, fake.reconnects), (1, 1));
        assert!(released(&fake));
        // Nothing found, and even the disconnect hangs: still over within 30 s.
        let mut fake = Fake::default();
        fake.release_delay = Duration::from_secs(60);
        fake.disconnect_delay = Duration::from_secs(5);
        let start = tokio::time::Instant::now();
        assert!(!retry_original(&mut fake, &easy).await.unwrap());
        assert!(start.elapsed() < SHUTDOWN_LIMIT, "{:?}", start.elapsed());
        assert_eq!((fake.commands.len(), fake.disconnects), (0, 1));
    }

    #[test]
    fn a_grade_only_trainer_is_released_without_a_power_target() {
        let (config, _) = setup("release-sim", Mode::FakeSim);
        let controller = Controller::new(config).unwrap();
        let state = press_release(&controller, None);
        assert_eq!(state.release_ok, Some(true), "{:?}", state.message);
        // A repeat would send the same.
        let easy = lock_shared(&controller.shared).easy.clone();
        assert!(
            matches!(easy.as_slice(), [Command::Simulation { grade_pct, .. }] if *grade_pct == 0.0)
        );
    }

    #[test]
    fn stale_hud_actions_do_not_reach_a_new_ride_even_before_recording() {
        let (config, _) = setup("stale-hud", Mode::Fake);
        let controller = Controller::new(config).unwrap();
        let (tx, mut rx) = unbounded_channel();
        {
            let mut s = lock_shared(&controller.shared);
            s.state.generation = 2;
            s.state.phase = Phase::Connecting;
            s.inputs = Some(tx);
        }
        assert!(controller.stop_ride(1, true).is_err());
        assert!(controller.stop_ride(2, false).is_err());
        assert!(rx.try_recv().is_err());
        lock_shared(&controller.shared).state.phase = Phase::Riding;
        assert!(controller.stop_ride(1, false).is_err());
        assert!(controller.stop_ride(2, true).is_err());
        assert!(controller.pause(1, true).is_err());
        assert!(rx.try_recv().is_err());
        controller.pause(2, true).unwrap();
        controller.stop_ride(2, false).unwrap();
        assert!(matches!(rx.try_recv(), Ok(Input::Pause(true))));
        assert!(matches!(rx.try_recv(), Ok(Input::Shutdown(_))));
        let mut s = lock_shared(&controller.shared);
        s.state.phase = Phase::Finished;
        s.state.release_ok = Some(false);
        drop(s);
        assert!(controller.release(Some(1)).is_err());
        controller.dismiss(1, false);
        assert_eq!(controller.state().phase, Phase::Finished);
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_publishes_only_the_final_result_in_the_bike_report() {
        let (config, id) = setup("retry-report", Mode::Fake);
        let mut fake = Fake::default().at(5.0, Step::Drop);
        let (_, state) = ride(&config, id, &mut fake, &[(10.2, Input::Quit)]).await;
        assert_eq!(state.release_ok, Some(true));
        assert!(state.warning.is_none());
        let summary = Store::open(&config.database)
            .unwrap()
            .report(state.session_id.unwrap())
            .unwrap()
            .bike_report
            .unwrap();
        assert!(summary.contains("Retrying release"));
        assert!(summary.ends_with("Release: confirmed\n"));
        assert!(!summary.contains("unconfirmed"));
    }

    #[test]
    fn one_ride_at_a_time_and_shutdown_releases() {
        let (config, id) = setup("thread", Mode::Fake);
        let controller = Controller::new(config.clone()).unwrap();
        controller.start(id, ControlMode::Grade).unwrap();
        assert!(controller.start(id, ControlMode::Grade).is_err());
        assert!(controller.release(None).is_err());
        wait_for(&controller, Phase::Riding);
        // A second app or the CLI cannot take the trainer.
        let other = Controller::new(config.clone()).unwrap();
        assert!(other.start(id, ControlMode::Grade).is_err());
        controller.shutdown();
        let state = controller.state();
        assert_eq!(state.phase, Phase::Finished);
        assert_eq!(state.release_ok, Some(true));
        // The lock is free again, and stopping twice does no harm.
        controller.stop();
        controller.dismiss(controller.state().generation, false);
        assert_eq!(controller.state().phase, Phase::Idle);
        controller.release(None).unwrap();
        wait_for(&controller, Phase::Idle);
        assert_eq!(controller.state().release_ok, Some(true));
    }

    fn riding_controller(name: &str) -> (Config, Arc<Controller>) {
        let (config, id) = setup(name, Mode::Fake);
        let controller = Arc::new(Controller::new(config.clone()).unwrap());
        assert!(controller.ask_quit(), "nothing runs, so nothing to ask");
        controller.start(id, ControlMode::Grade).unwrap();
        wait_for(&controller, Phase::Riding);
        (config, controller)
    }

    fn wait_seconds(controller: &Controller, elapsed_s: u32) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while controller.state().elapsed_s < elapsed_s {
            assert!(Instant::now() < deadline, "the ride stands still");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// As if nobody pressed quit again for the whole `ANSWER_LIMIT`.
    fn time_is_up(controller: &Controller, ask: u32) {
        lock_shared(&controller.shared).quit_pressed = None;
        assert_eq!(controller.unanswered(ask, Instant::now()), None);
    }

    #[test]
    fn hud_polls_do_not_end_the_ride_or_consume_handlebar_presses() {
        let (_, controller) = riding_controller("hud");
        lock_shared(&controller.shared).state.pad.push(PadPress {
            seq: 1,
            action: "nextOption",
        });
        for open in [false, true, true, false] {
            let state = crate::window_state(&controller, open);
            assert_eq!(state.hud, open);
            assert_eq!(state.phase, Phase::Riding);
            assert_eq!(state.pad[0].seq, 1);
            assert!(state.quit_ask.is_none());
        }
        wait_seconds(&controller, 2);
        controller.shutdown();
        assert_eq!(controller.state().release_ok, Some(true));
    }

    #[test]
    fn a_quit_during_a_ride_asks_and_keep_riding_changes_nothing() {
        let (_, controller) = riding_controller("quit-ask");
        assert!(!controller.ask_quit());
        // Held down before the page answers: still the same question.
        assert!(!controller.ask_quit());
        assert_eq!(controller.state().quit_ask, Some(1));
        assert!(controller.unanswered(1, Instant::now()).is_some());
        controller.quit_seen(1);
        // The page is there, so time and more presses never stop the ride.
        time_is_up(&controller, 1);
        for ask in 2..5 {
            assert!(!controller.ask_quit());
            assert_eq!(controller.state().quit_ask, Some(ask));
            controller.quit_seen(ask);
            time_is_up(&controller, ask);
        }
        let asked_at = controller.state().elapsed_s;
        wait_seconds(&controller, asked_at + 2);
        controller.cancel_quit();
        time_is_up(&controller, 4);
        let state = controller.state();
        assert_eq!((state.phase, state.quit_ask), (Phase::Riding, None));
        controller.shutdown();
    }

    #[test]
    fn stop_and_quit_saves_every_second_and_releases() {
        let (config, controller) = riding_controller("quit-confirm");
        wait_seconds(&controller, 3);
        controller.ask_quit();
        controller.quit_seen(1);
        controller.quit().unwrap();
        let state = controller.state();
        assert_eq!(
            (state.phase, state.release_ok, state.quit_ask),
            (Phase::Finished, Some(true), None)
        );
        assert!(controller.ask_quit(), "the ride is over");
        let db = rusqlite::Connection::open(&config.database).unwrap();
        let (samples, first, last): (u32, u32, u32) = db
            .query_row(
                "SELECT count(*), min(elapsed_s), max(elapsed_s) FROM session_samples
                 WHERE session_id = ?",
                [state.session_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        // One sample a second, without a gap, up to the last second ridden.
        assert_eq!(
            (samples, first, last),
            (state.elapsed_s, 0, state.elapsed_s - 1)
        );
        let store = controller.store().unwrap();
        assert!(!store.history().unwrap()[0].recording);
    }

    #[test]
    fn a_page_that_never_shows_the_question_cannot_trap_the_rider() {
        let (_, controller) = riding_controller("quit-dead-page");
        controller.ask_quit();
        controller.quit_seen(1);
        // It died after the first question.
        controller.ask_quit();
        // A press within the limit gives the page more time.
        assert!(controller.unanswered(2, Instant::now()).is_some());
        assert_eq!(controller.state().phase, Phase::Riding);
        time_is_up(&controller, 2);
        wait_for(&controller, Phase::Finished);
        assert_eq!(controller.state().release_ok, Some(true));
        assert!(controller.ask_quit());
    }

    #[test]
    fn pressing_quit_again_and_again_on_a_dead_page_does_not_put_off_the_release() {
        let (_, controller) = riding_controller("quit-pressed-on");
        let asked = Instant::now();
        while !controller.ask_quit() {
            assert!(asked.elapsed() < ANSWER_LIMIT * 3, "never released");
            std::thread::sleep(Duration::from_millis(500));
        }
        assert!(asked.elapsed() > ANSWER_LIMIT, "the presses gave no grace");
        let state = controller.state();
        assert_eq!(
            (state.phase, state.release_ok),
            (Phase::Finished, Some(true))
        );
    }

    #[test]
    fn a_ride_that_cannot_be_finished_in_the_database_keeps_the_app_open_once() {
        let (config, controller) = riding_controller("quit-not-saved");
        rusqlite::Connection::open(&config.database)
            .unwrap()
            .execute_batch(
                "CREATE TRIGGER full BEFORE UPDATE OF status ON sessions
                 BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
            )
            .unwrap();
        let error = controller.quit().unwrap_err().to_string();
        assert!(error.starts_with("Not everything was saved"), "{error}");
        let state = controller.state();
        assert_eq!(
            state.warning.as_deref(),
            Some("The ride may not be fully saved.")
        );
        assert!(state.message.unwrap().contains("disk full"));
        assert_eq!(state.release_ok, Some(true));
        controller.quit().unwrap();
    }

    #[test]
    fn a_failed_release_or_save_keeps_the_app_open_once() {
        let unsaved = || Some("not saved".to_string());
        for (release_ok, warning, says) in [
            (false, None, "The trainer was not released, so"),
            // The heavy pedals come first.
            (false, unsaved(), "The trainer was not released, so"),
            (true, unsaved(), "Not everything was saved"),
        ] {
            let (config, _) = setup("quit-failed", Mode::Fake);
            let controller = Arc::new(Controller::new(config).unwrap());
            lock_shared(&controller.shared).state.phase = Phase::Reconnecting;
            assert!(!controller.ask_quit());
            let shared = controller.shared.clone();
            let ride = std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                let state = &mut lock_shared(&shared).state;
                state.session_id = Some(1);
                state.release_ok = Some(release_ok);
                state.warning = warning;
                state.phase = Phase::Finished;
            });
            let error = controller.quit().unwrap_err().to_string();
            assert!(error.starts_with(says), "{error}");
            ride.join().unwrap();
            assert_eq!(controller.state().phase, Phase::Finished);
            assert!(controller.ask_quit(), "the next quit exits");
            controller.quit().unwrap();
        }
    }

    #[test]
    fn a_job_that_outlasts_stop_and_quit_lets_the_next_quit_through() {
        let (config, _) = setup("quit-stuck", Mode::Fake);
        let controller = Arc::new(Controller::new(config).unwrap());
        lock_shared(&controller.shared).state = State {
            phase: Phase::Working,
            ..State::default()
        };
        assert!(!controller.ask_quit(), "a scan or release asks too");
        let error =
            Controller::quit_result(&mut lock_shared(&controller.shared).state).unwrap_err();
        assert!(error.to_string().starts_with("The Bluetooth job"));
        assert!(!error.to_string().contains("heavy"));
        assert!(controller.ask_quit());
        controller.quit().unwrap();
    }

    #[cfg(windows)]
    #[test]
    fn windows_is_kept_awake_only_during_the_ride() {
        use windows_sys::Win32::System::Power::*;
        let awake = Awake::new();
        // Setting the state returns the one before.
        let during = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        assert_eq!(
            during,
            ES_CONTINUOUS | ES_SYSTEM_REQUIRED | ES_DISPLAY_REQUIRED
        );
        drop(Awake::new());
        drop(awake);
        let after = unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        assert_eq!(after, ES_CONTINUOUS);
    }

    #[test]
    fn trainer_check_reports_modes_and_obeys_the_ride_lock() {
        for (mode, expected) in [(Mode::Fake, "erg"), (Mode::FakeSim, "sim")] {
            let (config, id) = setup(expected, mode);
            let controller = Controller::new(config).unwrap();
            let check = controller
                .check_trainer()
                .unwrap()
                .blocking_recv()
                .unwrap()
                .unwrap();
            assert!(check.simulated && check.buttons && check.gears);
            assert_eq!(check.mode, expected);
            assert_eq!(check.watts.is_some(), mode == Mode::Fake);
            assert_eq!(controller.state().last_control, Some(expected));
            assert!(!controller.busy());
            controller.start(id, ControlMode::Grade).unwrap();
            assert!(controller.check_trainer().is_err());
            controller.shutdown();
        }
    }

    #[test]
    fn a_scan_lists_devices_and_frees_the_trainer() {
        let (config, id) = setup("scan", Mode::Fake);
        let controller = Controller::new(config).unwrap();
        let devices = controller.scan().unwrap().blocking_recv().unwrap().unwrap();
        assert!(devices.iter().any(|d| d.trainer) && devices.iter().any(|d| d.heart_rate));
        assert!(!controller.busy());
        controller.start(id, ControlMode::Grade).unwrap();
        assert!(controller.scan().is_err());
        controller.shutdown();
    }

    #[test]
    fn nothing_starts_while_another_program_holds_the_trainer() {
        let (config, id) = setup("held", Mode::Fake);
        let held = lock(&config.database.with_extension("lock")).unwrap();
        let controller = Controller::new(config).unwrap();
        assert!(controller.start(id, ControlMode::Grade).is_err());
        assert!(controller.release(None).is_err());
        assert_eq!(controller.state().phase, Phase::Idle);
        drop(held);
    }

    #[test]
    fn an_interrupted_ride_is_offered_and_can_be_exported() {
        let (config, id) = setup("interrupted", Mode::Fake);
        let store = Store::open(&config.database).unwrap();
        let start = |at| {
            let session = store
                .start(&Session {
                    start_unix: at,
                    route_name: "hill",
                    route_id: Some(id),
                    workout_id: None,
                    free_ride: false,
                    profile: Profile::default(),
                })
                .unwrap();
            let sample = Sample {
                elapsed_s: 0,
                distance_m: 0.0,
                lat: Some(47.0),
                lng: Some(8.0),
                altitude_m: Some(400.0),
                grade_pct: 0.0,
                speed_mps: 0.0,
                power_w: 0,
                cadence_rpm: None,
                hr_bpm: None,
                target_power_w: None,
                lap: 0,
            };
            store.add_sample(session, &sample).unwrap();
            session
        };
        // Two rides cut off by a kill: neither was finished.
        let (first, second) = (start(1000), start(2000));
        let controller = Controller::new(config.clone()).unwrap();

        let held = lock(&config.database.with_extension("lock")).unwrap();
        assert!(controller.interrupted().unwrap().is_empty());
        drop(held);
        assert_eq!(controller.interrupted().unwrap().len(), 2);

        let path = controller.export(first).unwrap();
        assert_eq!(controller.export(first).unwrap(), path);
        controller.forget(second).unwrap();
        assert!(controller.interrupted().unwrap().is_empty());
        assert_eq!(store.history().unwrap().len(), 2);

        // A different file under the same name is left alone.
        std::fs::write(&path, "something else").unwrap();
        assert!(controller.export(first).is_err());
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "something else");
    }

    #[test]
    fn export_paths_come_from_the_session_only() {
        let (config, id) = setup("export", Mode::Fake);
        let store = Store::open(&config.database).unwrap();
        let session = store
            .start(&Session {
                start_unix: 42,
                route_name: "../../etc",
                route_id: Some(id),
                workout_id: None,
                free_ride: false,
                profile: Profile::default(),
            })
            .unwrap();
        let controller = Controller::new(config.clone()).unwrap();
        assert_eq!(
            controller.export_path(session).unwrap(),
            config.export_dir.join("fake-ride-42.fit")
        );
        assert!(controller.export_path(session + 1).is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn an_interval_session_follows_its_targets_and_exports_a_lap_per_block() {
        let (config, _) = setup("intervals", Mode::Fake);
        // A rider at the easy watts, so the warmup climbs from there.
        let mut fake = Fake::default();
        fake.power_w = 50;
        let plan = workout_plan(&config);
        let (_, state) = ride_plan(&config, plan, &mut fake, &[(79.9, Input::Quit)]).await;
        assert_eq!(state.phase, Phase::Finished);
        assert_eq!(state.release_ok, Some(true));
        assert_eq!((state.elapsed_s, state.blocks), (80, 8));

        let watts: Vec<i16> = fake
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::TargetPower(watts) => Some(*watts),
                _ => None,
            })
            .collect();
        // The warmup climbs from the rider's 50 W, the intervals alternate, the cooldown falls.
        assert_eq!(watts[0], 50);
        let intervals = [200, 100, 200, 100, 200, 100];
        let from = watts
            .windows(6)
            .position(|w| w == intervals)
            .expect("{watts:?}");
        let (warmup, cooldown) = (&watts[..from], &watts[from + 6..]);
        assert!(
            warmup.is_sorted() && warmup.last() < Some(&150),
            "{watts:?}"
        );
        assert!(cooldown.iter().rev().is_sorted(), "{watts:?}");
        assert_eq!(cooldown.last(), Some(&50), "{watts:?}");
        assert!(matches!(
            fake.commands[fake.commands.len() - 3..],
            [
                Command::TargetPower(50),
                Command::Simulation { grade_pct: 0.0, .. },
                Command::Reset
            ]
        ));

        let path = config.export_dir.join("intervals.fit");
        Store::open(&config.database)
            .unwrap()
            .export(state.session_id.unwrap(), &path)
            .unwrap();
        let text = store::describe(path.to_str().unwrap()).unwrap();
        assert!(text.ends_with("timer_s=79 laps=8 records=80"), "{text}");
    }

    /// The route and workout ids of `session`, and how many samples have a position.
    fn recorded(config: &Config, session: i64) -> (Option<i64>, Option<i64>, i64, i64) {
        let db = rusqlite::Connection::open(&config.database).unwrap();
        let (route, workout) = db
            .query_row(
                "SELECT route_id, workout_id FROM sessions WHERE id = ?1",
                [session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let (all, placed) = db
            .query_row(
                "SELECT count(*), count(lat) FROM session_samples WHERE session_id = ?1",
                [session],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        (route, workout, all, placed)
    }

    #[tokio::test(start_paused = true)]
    async fn a_workout_on_a_route_records_both_ids_and_coordinates() {
        let (config, route_id) = setup("on-route", Mode::Fake);
        let mut fake = Fake::default();
        let plan = workout_plan(&config);
        let Program::Workout(workout_id, _) = plan.program else {
            unreachable!()
        };
        let (_, state) = ride_plan(&config, plan, &mut fake, &[(29.9, Input::Quit)]).await;
        assert_eq!(state.release_ok, Some(true));
        // On the 8 % climb the ride is slower than on a flat road at the same watts.
        assert!(state.grade_pct > 7.9 && state.speed_kmh < 20.0, "{state:?}");
        assert!(state.lat > 0.0 && state.target_w.is_some());
        let (route, workout, all, placed) = recorded(&config, state.session_id.unwrap());
        assert_eq!((route, workout), (Some(route_id), Some(workout_id)));
        assert_eq!((all, placed), (30, 30));
    }

    #[tokio::test(start_paused = true)]
    async fn a_workout_runs_in_sim_on_a_trainer_without_erg_and_records_its_targets() {
        let (config, _) = setup("no-erg", Mode::Fake);
        let mut fake = Fake::default();
        fake.control = Control::Sim;
        let plan = workout_plan(&config);
        let (_, state) = ride_plan(&config, plan, &mut fake, &[(29.9, Input::Quit)]).await;
        assert_eq!(state.phase, Phase::Finished);
        assert_eq!(state.release_ok, Some(true));
        assert!(state.notice.unwrap().contains("cannot hold watts"));
        // No watts are ever written, the release included.
        assert!(
            !fake
                .commands
                .iter()
                .any(|c| matches!(c, Command::TargetPower(_)))
        );
        assert!(released(&fake));
        // Second 29 is in the third interval: 100 % of a 200 W FTP.
        assert_eq!(state.target_w, Some(200));
        let db = rusqlite::Connection::open(&config.database).unwrap();
        let targets: Vec<Option<i64>> = db
            .prepare("SELECT target_power_w FROM session_samples ORDER BY elapsed_s")
            .unwrap()
            .query_map([], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        assert_eq!(targets.len(), 30);
        assert!(targets.iter().all(Option::is_some), "{targets:?}");
        assert_eq!(targets[20], Some(100));
    }

    #[tokio::test(start_paused = true)]
    async fn a_trainer_that_only_reports_is_never_written_to() {
        let (config, id) = setup("no-control", Mode::Fake);
        let mut fake = Fake::default();
        fake.control = Control::None;
        let (_, state) = ride(&config, id, &mut fake, &[(10.5, Input::Quit)]).await;
        assert_eq!((state.phase, state.elapsed_s), (Phase::Finished, 11));
        assert!(fake.commands.is_empty());
        assert!(state.notice.unwrap().contains("only reads"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_workout_stays_within_the_range_the_trainer_reports() {
        let (config, _) = setup("narrow", Mode::Fake);
        let mut fake = Fake::default();
        fake.erg_range = (80, 120);
        let plan = workout_plan(&config);
        let inputs = [(20.0, Input::Intensity(150)), (45.0, Input::Quit)];
        ride_plan(&config, plan, &mut fake, &inputs).await;
        let watts: Vec<i16> = fake
            .commands
            .iter()
            .filter_map(|c| match c {
                Command::TargetPower(watts) => Some(*watts),
                _ => None,
            })
            .collect();
        assert!(watts.iter().all(|w| (80..=120).contains(w)), "{watts:?}");
        // The release uses the trainer's own easiest target.
        assert_eq!(watts.last(), Some(&80));
    }

    #[test]
    fn a_workout_runs_on_the_control_thread_and_takes_changes() {
        let (config, _) = setup("workout-thread", Mode::Fake);
        let store = Store::open(&config.database).unwrap();
        let id = store.import_workout("i.zwo", INTERVALS).unwrap();
        let controller = Controller::new(config).unwrap();
        controller
            .start(1, ControlMode::Workout { workout_id: id })
            .unwrap();
        let state = controller.state();
        assert_eq!((state.workout_id, state.route_id), (Some(id), Some(1)));
        assert_eq!(state.route_name, "Intervals on hill");
        assert_eq!((state.blocks, state.intensity_pct), (8, 100));
        wait_for(&controller, Phase::Riding);
        controller.skip(0);
        controller.intensity(120);
        let deadline = Instant::now() + Duration::from_secs(10);
        while (controller.state().block, controller.state().intensity_pct) != (1, 120) {
            assert!(Instant::now() < deadline, "{:?}", controller.state());
            std::thread::sleep(Duration::from_millis(20));
        }
        controller.shutdown();
        let state = controller.state();
        assert_eq!(state.phase, Phase::Finished);
        assert_eq!(state.release_ok, Some(true));
    }

    #[tokio::test(start_paused = true)]
    async fn an_erg_target_steps_when_free_and_never_ends() {
        let (config, id) = setup("target", Mode::Fake);
        let mut fake = Fake::default();
        let plan = Plan {
            program: Program::Target {
                watts: 150,
                free: true,
            },
            ..plan(&config, id)
        };
        let inputs = [(10.0, Input::Target(-2)), (20.5, Input::Quit)];
        let (_, state) = ride_plan(&config, plan, &mut fake, &inputs).await;
        assert_eq!((state.target_w, state.workout_done), (Some(130), false));
        let (route, workout, all, placed) = recorded(&config, state.session_id.unwrap());
        assert_eq!((route, workout, all, placed), (Some(id), None, 21, 21));
    }

    const SECRET_URL: &str = "https://calendar.google.com/calendar/ical/x/private-SECRET/basic.ics";
    const GOOGLE: &[u8] = include_bytes!("../../../crates/core/testdata/google-training.ics");

    /// A calendar server: answers every request with `answer`, keeping the request's
    /// address, User-Agent, query length and limit. Errors are worded as `fetch::Http` words
    /// them, with the address in, so the tests see it taken out.
    /// (address, User-Agent, query length, limit) of a request.
    type CalendarCall = (String, String, usize, usize);

    #[derive(Clone)]
    struct CalendarNet {
        answer: fn(&str) -> Result<Vec<u8>, String>,
        calls: Arc<Mutex<Vec<CalendarCall>>>,
    }

    impl Get for CalendarNet {
        fn get(
            &self,
            url: &str,
            query: &[(&str, String)],
            user_agent: &str,
            limit: usize,
        ) -> Result<Vec<u8>, crate::fetch::Failure> {
            self.calls
                .lock()
                .unwrap()
                .push((url.into(), user_agent.into(), query.len(), limit));
            let failure = |error| crate::fetch::Failure {
                error,
                kind: crate::fetch::Kind::Retry,
            };
            let body = (self.answer)(url).map_err(failure)?;
            if body.len() > limit {
                return Err(failure(format!("{url}: the body is larger than {limit}")));
            }
            Ok(body)
        }
    }

    fn calendar_controller(
        name: &str,
        answer: fn(&str) -> Result<Vec<u8>, String>,
    ) -> (Controller, CalendarNet) {
        let (config, _) = setup(name, Mode::Fake);
        let net = CalendarNet {
            answer,
            calls: Arc::default(),
        };
        let controller = Controller::with_net(
            config,
            Box::new(net.clone()),
            Box::new(crate::maps::tests::FakeNet::default()),
        )
        .unwrap();
        (controller, net)
    }

    fn plan_of(controller: &Controller) -> Vec<(String, String)> {
        let planned = controller
            .store()
            .unwrap()
            .planned("2000-01-01", "2999-12-31");
        planned
            .unwrap()
            .into_iter()
            .map(|p| (p.name, p.status))
            .collect()
    }

    #[test]
    fn the_calendar_is_read_once_per_request_and_its_address_never_shows() {
        let (controller, net) = calendar_controller("calendar-read", |_| Ok(GOOGLE.to_vec()));
        // No address: no request.
        assert!(
            controller
                .read_calendar()
                .unwrap_err()
                .to_string()
                .contains("Profile")
        );
        assert!(net.calls.lock().unwrap().is_empty());

        controller
            .store()
            .unwrap()
            .save_calendar(SECRET_URL)
            .unwrap();
        let read = controller.read_calendar().unwrap();
        assert_eq!((read.workouts, read.skipped.len()), (3, 3));
        assert!(!format!("{read:?}").contains("SECRET"));
        let calls = net.calls.lock().unwrap().clone();
        assert_eq!(calls.len(), 1);
        let (url, agent, query, limit) = &calls[0];
        assert_eq!(url, SECRET_URL);
        assert_eq!(*agent, user_agent(store::DEFAULT_CONTACT));
        assert_eq!((*query, *limit), (0, 4 * 1024 * 1024));
        assert_eq!(plan_of(&controller).len(), 3);
        let settings = format!("{:?}", controller.store().unwrap().settings().unwrap());
        assert!(!settings.contains("SECRET") && !settings.contains("calendar.google"));
    }

    #[test]
    fn a_feed_that_fails_keeps_the_plan_and_names_only_the_host() {
        type Answer = fn(&str) -> Result<Vec<u8>, String>;
        let answers: [(Answer, &str); 4] = [
            (
                |_| Err("http status: 404".into()),
                "calendar.google.com answered 404",
            ),
            (
                |url| Err(format!("{url} answered 302 Found, not followed")),
                "calendar.google.com answered 302 Found, not followed",
            ),
            (
                |_| Ok(vec![b' '; 4 * 1024 * 1024 + 1]),
                "calendar.google.com: the body is larger than",
            ),
            (
                |_| Ok(b"<html>login</html>".to_vec()),
                "not a calendar (ICS) feed",
            ),
        ];
        for (i, (answer, expected)) in answers.into_iter().enumerate() {
            let (controller, _) =
                calendar_controller(&format!("calendar-fail-{i}"), |_| Ok(GOOGLE.to_vec()));
            let store = controller.store().unwrap();
            store.save_calendar(SECRET_URL).unwrap();
            controller.read_calendar().unwrap();
            let before = plan_of(&controller);
            // The same database, now behind a failing server.
            let failing = Controller::with_net(
                controller.config.clone(),
                Box::new(CalendarNet {
                    answer,
                    calls: Arc::default(),
                }),
                Box::new(crate::maps::tests::FakeNet::default()),
            )
            .unwrap();
            let error = format!("{:#}", failing.read_calendar().unwrap_err());
            assert!(error.starts_with("Calendar not refreshed: "), "{error}");
            assert!(error.contains(expected), "{error}");
            assert!(error.contains("Showing the plan read "), "{error}");
            for secret in ["SECRET", "/calendar/ical", "basic.ics"] {
                assert!(!error.contains(secret), "{error}");
            }
            assert_eq!(plan_of(&failing), before);
        }
    }

    /// Plans one workout today from `block`; returns its workout.
    fn plan_today(config: &Config, uid: &str, block: &str) -> i64 {
        let store = Store::open(&config.database).unwrap();
        let today = store.today().unwrap();
        let feed = ride_core::calendar::Feed {
            events: vec![ride_core::calendar::Event {
                uid: uid.into(),
                start: ride_core::calendar::Start::Day(today.clone()),
                title: uid.into(),
                note: String::new(),
                block: format!("velocal-workout 1\n{block}"),
            }],
            ..Default::default()
        };
        store.apply_calendar(&feed, 1).unwrap();
        store.planned(&today, &today).unwrap()[0].workout_id
    }

    fn statuses(config: &Config) -> Vec<(String, String, Option<i64>)> {
        let store = Store::open(&config.database).unwrap();
        let today = store.today().unwrap();
        let planned = store.planned(&today, &today).unwrap();
        planned
            .into_iter()
            .map(|p| (p.name, p.status, p.session_id))
            .collect()
    }

    fn workout_program(config: &Config, id: i64) -> Plan {
        let workout = Store::open(&config.database).unwrap().workout(id).unwrap();
        Plan {
            name: workout.name.clone(),
            program: Program::Workout(id, workout),
            ..plan(config, 1)
        }
    }

    async fn a_planned_workout_ridden_to_its_end_is_done(name: &str, control: Control) {
        let (config, _) = setup(name, Mode::Fake);
        let id = plan_today(&config, "Planned", "6s 50%\n6s 75%");
        let mut fake = Fake::default();
        fake.control = control;
        let acts = vec![(20.5, Act::Quit)];
        let (state, _) = ride_with(&config, workout_program(&config, id), &mut fake, acts).await;
        assert!(state.workout_done);
        let session = state.session_id;
        assert_eq!(
            statuses(&config),
            [("Planned".into(), "done".into(), session)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_planned_workout_ridden_to_its_end_is_done_with_erg() {
        a_planned_workout_ridden_to_its_end_is_done("planned-erg", Control::Erg).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_planned_workout_ridden_to_its_end_is_done_without_erg() {
        a_planned_workout_ridden_to_its_end_is_done("planned-sim", Control::Sim).await;
    }

    #[tokio::test(start_paused = true)]
    async fn an_ended_planned_workout_stays_planned() {
        let (config, _) = setup("planned-ended", Mode::Fake);
        let id = plan_today(&config, "Planned", "6s 50%\n6s 75%");
        let acts = vec![(3.5, Act::End), (20.5, Act::Quit)];
        let (state, outcomes) = ride_with(
            &config,
            workout_program(&config, id),
            &mut Fake::default(),
            acts,
        )
        .await;
        assert!(outcomes[0].is_ok() && state.workout_done);
        assert_eq!(
            statuses(&config),
            [("Planned".into(), "planned".into(), None)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_planned_workout_started_on_a_free_ride_is_done() {
        let (config, _) = setup("planned-free", Mode::Fake);
        let id = plan_today(&config, "Planned", "6s 50%\n6s 75%");
        let plan = grid_plan(&config, &FakeNet::default());
        let acts = vec![(3.5, Act::Start(id)), (25.5, Act::Quit)];
        let (state, outcomes) = ride_with(&config, plan, &mut Fake::default(), acts).await;
        assert!(outcomes[0].is_ok());
        assert_eq!(
            statuses(&config),
            [("Planned".into(), "done".into(), state.session_id)]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn two_planned_workouts_in_one_ride_are_both_done() {
        let (config, _) = setup("planned-two", Mode::Fake);
        let store = Store::open(&config.database).unwrap();
        let today = store.today().unwrap();
        let event = |uid: &str, block: &str| ride_core::calendar::Event {
            uid: uid.into(),
            start: ride_core::calendar::Start::Day(today.clone()),
            title: uid.into(),
            note: String::new(),
            block: format!("velocal-workout 1\n{block}"),
        };
        let feed = ride_core::calendar::Feed {
            events: vec![event("A", "6s 50%\n6s 75%"), event("B", "5s 60%")],
            ..Default::default()
        };
        store.apply_calendar(&feed, 1).unwrap();
        let ids: Vec<i64> = store
            .planned(&today, &today)
            .unwrap()
            .iter()
            .map(|p| p.workout_id)
            .collect();
        let acts = vec![
            (2.5, Act::Start(ids[0])),
            (20.5, Act::Start(ids[1])),
            (30.5, Act::Quit),
        ];
        let (state, outcomes) =
            ride_with(&config, plan(&config, 1), &mut Fake::default(), acts).await;
        assert!(outcomes.iter().all(Result::is_ok), "{outcomes:?}");
        let session = state.session_id;
        assert_eq!(
            statuses(&config),
            [
                ("A".into(), "done".into(), session),
                ("B".into(), "done".into(), session)
            ]
        );
    }

    /// The network for free rides: the recorded grid of roads and made-up heights.
    #[derive(Clone, Default)]
    pub(super) struct FakeNet {
        pub(super) fail: bool,
        /// (URL, User-Agent) of every request.
        calls: Arc<Mutex<Vec<(String, String)>>>,
    }

    impl Get for FakeNet {
        fn get(
            &self,
            url: &str,
            _query: &[(&str, String)],
            user_agent: &str,
            _limit: usize,
        ) -> Result<Vec<u8>, crate::fetch::Failure> {
            self.calls
                .lock()
                .unwrap()
                .push((url.into(), user_agent.into()));
            if self.fail {
                return Err(crate::fetch::Failure {
                    error: "network down".into(),
                    kind: crate::fetch::Kind::Retry,
                });
            }
            if url.starts_with("https://nominatim.openstreetmap.org/") {
                return Ok(include_bytes!("../testdata/nominatim-search.json").to_vec());
            }
            Ok(flat_tile())
        }
    }

    /// A terrain tile at 500 m everywhere: 256 * 130 + 12 - 32768.
    fn flat_tile() -> Vec<u8> {
        let side = ride_core::road::TILE_PX;
        let pixels = [130u8, 12, 0].repeat(side * side);
        let mut webp = Vec::new();
        image_webp::WebPEncoder::new(&mut webp)
            .encode(
                &pixels,
                side as u32,
                side as u32,
                image_webp::ColorType::Rgb8,
            )
            .unwrap();
        webp
    }

    /// 100 m south of the grid's crossroads at 47 N 8 E.
    pub(super) const START: (f64, f64) = (47.0 - 100.0 / 111_194.93, 8.0);

    /// Imports the grid as a map region beside `config`'s database.
    pub(super) fn import_grid(config: &Config) -> PathBuf {
        let pbf = config.export_dir.join("grid.osm.pbf");
        std::fs::write(
            &pbf,
            include_bytes!("../../../crates/store/testdata/grid.osm.pbf"),
        )
        .unwrap();
        let roads_db = config.database.with_file_name("roads.db");
        Roads::open(&roads_db)
            .unwrap()
            .import(&pbf, "grid", "grid.osm.pbf", None)
            .unwrap();
        roads_db
    }

    /// A free ride's plan: the recorded grid of roads, heading north from `START`.
    fn grid_plan(config: &Config, net: &FakeNet) -> Plan {
        let roads_db = import_grid(config);
        let graph = ride_core::road::parse_overpass(
            include_str!("../../../crates/core/testdata/overpass-grid.json"),
            Bounds::around(47.0, 8.0, 1000.0),
        )
        .unwrap();
        let (road, points) = FreeRoad::start(graph, START.0, START.1, 0).unwrap();
        let route = FreeRoad::first_route(&points, None).unwrap();
        let services = Services::new(
            Box::new(net.clone()),
            config.database.with_file_name("tiles"),
        );
        Plan {
            route,
            route_id: None,
            free: Some(Free {
                road,
                services: Arc::new(services),
                roads_db,
                inputs: unbounded_channel().0,
            }),
            name: "Free ride".into(),
            ..plan(config, 1)
        }
    }

    /// A free ride heading north from `START` on `net`, until `quit_s`.
    async fn free_ride(config: &Config, net: &FakeNet, quit_s: f64) -> (Fake, State) {
        let roads_db = import_grid(config);
        let graph = ride_core::road::parse_overpass(
            include_str!("../../../crates/core/testdata/overpass-grid.json"),
            Bounds::around(47.0, 8.0, 1000.0),
        )
        .unwrap();
        let (road, points) = FreeRoad::start(graph, START.0, START.1, 0).unwrap();
        let route = FreeRoad::first_route(&points, None).unwrap();
        let services = Services::new(
            Box::new(net.clone()),
            config.database.with_file_name("tiles"),
        );
        free_ride_on(config, roads_db, road, route, services, quit_s).await
    }

    /// A free ride along `road` from `route` until `quit_s`, with `roads_db` and `services`.
    async fn free_ride_on(
        config: &Config,
        roads_db: PathBuf,
        road: FreeRoad,
        route: Route,
        services: Services,
        quit_s: f64,
    ) -> (Fake, State) {
        let shared = Handle::default();
        lock_shared(&shared).state = idle(config);
        let (sender, receiver) = unbounded_channel();
        let plan = Plan {
            route,
            route_id: None,
            free: Some(Free {
                road,
                services: Arc::new(services),
                roads_db,
                inputs: sender.clone(),
            }),
            name: "Free ride".into(),
            ..plan(config, 1)
        };
        let quit = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs_f64(quit_s)).await;
            sender.send(Input::Quit).unwrap();
        });
        let mut fake = Fake::default();
        let result = run(&mut fake, plan, receiver, config, &shared).await;
        quit.await.unwrap();
        ride_over(&shared, result);
        let state = lock_shared(&shared).state.clone();
        (fake, state)
    }

    /// 12 s in two blocks.
    const SHORT: &str = r#"<workout_file><name>Short</name><workout>
        <SteadyState Duration="6" Power="0.5"/><SteadyState Duration="6" Power="0.75"/>
        </workout></workout_file>"#;

    /// What the rider does at a second of paused time.
    enum Act {
        Start(i64),
        End,
        Hold(bool),
        Quit,
    }

    /// Runs `plan` with the rider's `acts` through the workout commands: the state at
    /// the end, and the outcome of each start and end.
    async fn ride_with(
        config: &Config,
        mut plan: Plan,
        fake: &mut Fake,
        acts: Vec<(f64, Act)>,
    ) -> (State, Vec<Result<()>>) {
        let shared = Handle::default();
        let (sender, receiver) = unbounded_channel();
        {
            // What `Controller::begin` sets up.
            let mut shared = lock_shared(&shared);
            shared.state = idle(config);
            shared.inputs = Some(sender.clone());
            match &plan.program {
                Program::Workout(id, _) => shared.state.workout_id = Some(*id),
                Program::Target { free, .. } => shared.state.target_free = Some(*free),
                Program::Grade => {}
            }
        }
        if let Some(free) = &mut plan.free {
            free.inputs = sender.clone();
        }
        let (watched, database) = (shared.clone(), config.database.clone());
        let rider = tokio::spawn(async move {
            let started = tokio::time::Instant::now();
            let store = Store::open(&database).unwrap();
            let mut outcomes = Vec::new();
            for (at, act) in acts {
                tokio::time::sleep_until(started + Duration::from_secs_f64(at)).await;
                match act {
                    Act::Start(id) => outcomes.push(start_workout(&watched, &store, id)),
                    Act::End => outcomes.push(end_workout(&watched)),
                    Act::Hold(on) => outcomes.push(hold(&watched, on)),
                    Act::Quit => sender.send(Input::Quit).unwrap(),
                }
            }
            outcomes
        });
        let result = run(fake, plan, receiver, config, &shared).await;
        let outcomes = rider.await.unwrap();
        ride_over(&shared, result);
        let state = lock_shared(&shared).state.clone();
        (state, outcomes)
    }

    fn refused(outcome: &Result<()>, why: &str) -> bool {
        outcome.as_ref().is_err_and(|e| e.to_string().contains(why))
    }

    /// The laps of a session in order of appearance: whether any of its samples has a
    /// target, and the target of its last.
    fn laps_of(config: &Config, session: i64) -> Vec<(u32, bool, Option<u16>)> {
        let db = rusqlite::Connection::open(&config.database).unwrap();
        let samples: Vec<(u32, Option<u16>)> = db
            .prepare(
                "SELECT lap, target_power_w FROM session_samples WHERE session_id = ?1
                 ORDER BY elapsed_s",
            )
            .unwrap()
            .query_map([session], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let mut laps: Vec<(u32, bool, Option<u16>)> = Vec::new();
        for (lap, target) in samples {
            match laps.last_mut() {
                Some(last) if last.0 == lap => {
                    (last.1, last.2) = (last.1 || target.is_some(), target)
                }
                _ => laps.push((lap, target.is_some(), target)),
            }
        }
        laps
    }

    fn workouts_of(config: &Config, session: i64) -> Vec<i64> {
        let db = rusqlite::Connection::open(&config.database).unwrap();
        db.prepare("SELECT workout_id FROM session_workouts WHERE session_id = ?1 ORDER BY id")
            .unwrap()
            .query_map([session], |row| row.get(0))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    fn import_both(config: &Config) -> (i64, i64) {
        let store = Store::open(&config.database).unwrap();
        let intervals = store.import_workout("i.zwo", INTERVALS).unwrap();
        (intervals, store.import_workout("s.zwo", SHORT).unwrap())
    }

    /// The same two workouts, in a ride on a route or a free ride, with or without ERG.
    async fn two_workouts_in_a_ride(name: &str, control: Control, free: bool) {
        let (config, _) = setup(name, Mode::Fake);
        let (intervals, short) = import_both(&config);
        let mut fake = Fake::default();
        fake.control = control;
        let plan = if free {
            grid_plan(&config, &FakeNet::default())
        } else {
            plan(&config, 1)
        };
        let acts = vec![
            // Nothing to end yet, and no such workout.
            (2.5, Act::End),
            (2.6, Act::Start(9999)),
            (3.5, Act::Start(intervals)),
            (4.5, Act::Start(short)),
            // Ends during the first block (the 10 s warmup).
            (10.5, Act::End),
            (12.5, Act::End),
            (14.5, Act::Start(short)),
            (40.5, Act::Quit),
        ];
        let (state, outcomes) = ride_with(&config, plan, &mut fake, acts).await;
        let outcomes: Vec<bool> = outcomes.iter().map(Result::is_ok).collect();
        assert_eq!(outcomes, [false, false, true, false, true, false, true]);
        assert_eq!(
            (state.phase, state.release_ok),
            (Phase::Finished, Some(true))
        );
        assert_eq!(state.workout_id, Some(short));
        let session = state.session_id.unwrap();
        assert_eq!(workouts_of(&config, session), [intervals, short]);
        // The ride began as a plain one: no workout on the session itself.
        assert_eq!(recorded(&config, session).1, None);

        // Laps: the road, the first block of the intervals (ended there), the ride between
        // (after its 8 blocks), the short workout's two blocks, the ride after.
        let laps = laps_of(&config, session);
        let numbers: Vec<u32> = laps.iter().map(|l| l.0).collect();
        assert_eq!(numbers, [0, 1, 9, 10, 11, 12]);
        let lap = |lap: u32| laps.iter().find(|l| l.0 == lap).unwrap();
        // Held, or only shown, while a workout runs and not between them.
        assert!(lap(1).1 && lap(10).1 && lap(11).1, "{laps:?}");
        assert!([0, 9, 12].iter().all(|&n| lap(n).2.is_none()), "{laps:?}");
        let history = Store::open(&config.database).unwrap().history().unwrap();
        assert_eq!(history[0].workouts, "Intervals, Short");

        if control == Control::Erg {
            // The bike is easy and flat at the end, and between: flat, then the road.
            assert!(released(&fake));
            let watts = fake.commands.iter().rev().find_map(|c| match c {
                Command::TargetPower(w) => Some(*w),
                _ => None,
            });
            assert_eq!(watts, Some(50));
            assert!(matches!(
                fake.commands[fake.commands.len() - 3..],
                [
                    Command::TargetPower(50),
                    Command::Simulation { grade_pct: 0.0, .. },
                    Command::Reset
                ]
            ));
        } else {
            assert!(state.notice.unwrap().contains("cannot hold watts"));
            assert!(
                !fake
                    .commands
                    .iter()
                    .any(|c| matches!(c, Command::TargetPower(_)))
            );
        }
        let path = config.export_dir.join("two.fit");
        Store::open(&config.database)
            .unwrap()
            .export(session, &path)
            .unwrap();
        let text = store::describe(path.to_str().unwrap()).unwrap();
        assert!(text.contains("laps=6"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_route_ride_takes_two_workouts_one_after_the_other() {
        two_workouts_in_a_ride("two-route", Control::Erg, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_route_ride_takes_two_workouts_on_a_trainer_without_erg() {
        two_workouts_in_a_ride("two-route-sim", Control::Sim, false).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_free_ride_takes_two_workouts_one_after_the_other() {
        two_workouts_in_a_ride("two-free", Control::Erg, true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_free_ride_takes_two_workouts_on_a_trainer_without_erg() {
        two_workouts_in_a_ride("two-free-sim", Control::Sim, true).await;
    }

    #[tokio::test(start_paused = true)]
    async fn a_ride_begun_as_a_workout_ends_and_takes_another() {
        let (config, _) = setup("began-workout", Mode::Fake);
        let (intervals, short) = import_both(&config);
        let plan = workout_plan(&config);
        let acts = vec![
            (5.5, Act::Start(short)),
            // The 80 s workout ends by itself.
            (85.5, Act::Start(short)),
            (105.5, Act::Quit),
        ];
        let (state, outcomes) = ride_with(&config, plan, &mut Fake::default(), acts).await;
        assert!(refused(&outcomes[0], "already running"));
        assert!(outcomes[1].is_ok());
        let session = state.session_id.unwrap();
        // The session keeps the workout it began with, the new one is listed apart.
        assert_eq!(recorded(&config, session).1, Some(intervals));
        assert_eq!(workouts_of(&config, session), [short]);
        let numbers: Vec<u32> = laps_of(&config, session).iter().map(|l| l.0).collect();
        // 8 blocks, the ride after them, then the short one's 2 blocks and the ride after.
        assert_eq!(numbers, (0..=11).collect::<Vec<u32>>());
        let history = Store::open(&config.database).unwrap().history().unwrap();
        // The ride keeps its own name.
        assert_eq!(history[0].route_name, "Intervals");
        assert_eq!(history[0].workouts, "Short");
    }

    #[tokio::test(start_paused = true)]
    async fn an_erg_target_ride_takes_no_workout_and_has_none_to_end() {
        let (config, id) = setup("target-no-workout", Mode::Fake);
        let (_, short) = import_both(&config);
        let plan = Plan {
            program: Program::Target {
                watts: 150,
                free: true,
            },
            ..plan(&config, id)
        };
        let acts = vec![(5.5, Act::Start(short)), (6.5, Act::End), (10.5, Act::Quit)];
        let mut fake = Fake::default();
        let (state, outcomes) = ride_with(&config, plan, &mut fake, acts).await;
        assert!(refused(&outcomes[0], "ERG target"));
        assert!(refused(&outcomes[1], "ERG target"));
        assert_eq!(
            workouts_of(&config, state.session_id.unwrap()),
            Vec::<i64>::new()
        );
        assert_eq!(state.target_w, Some(150));
    }

    #[tokio::test(start_paused = true)]
    async fn erg_holds_outside_a_workout_only_on_a_trainer_that_holds_watts() {
        let (config, id) = setup("hold", Mode::Fake);
        let (_, short) = import_both(&config);
        // On at the rider's power, refused again during a workout, which ends the hold.
        let acts = vec![
            (5.5, Act::Hold(true)),
            (8.5, Act::Start(short)),
            (9.5, Act::Hold(true)),
            (10.5, Act::Quit),
        ];
        let mut fake = Fake::default();
        let (state, outcomes) = ride_with(&config, plan(&config, id), &mut fake, acts).await;
        assert!(outcomes[0].is_ok() && outcomes[1].is_ok());
        assert!(refused(&outcomes[2], "already running"));
        assert!(state.holds_watts && state.hold_w.is_none());

        let acts = vec![(5.5, Act::Hold(true)), (8.5, Act::Quit)];
        let (state, _) = ride_with(&config, plan(&config, id), &mut Fake::default(), acts).await;
        assert!(state.hold_w.is_some() && state.target_w == state.hold_w);

        let target = Plan {
            program: Program::Target {
                watts: 150,
                free: true,
            },
            ..plan(&config, id)
        };
        let acts = vec![(5.5, Act::Hold(true)), (6.5, Act::Quit)];
        let (_, outcomes) = ride_with(&config, target, &mut Fake::default(), acts).await;
        assert!(refused(&outcomes[0], "ERG target"));

        let acts = vec![(5.5, Act::Hold(true)), (6.5, Act::Quit)];
        let (state, outcomes) = ride_with(
            &config,
            plan(&config, id),
            &mut super::fake(Mode::FakeSim),
            acts,
        )
        .await;
        assert!(refused(&outcomes[0], "cannot hold watts") && !state.holds_watts);
    }

    #[tokio::test(start_paused = true)]
    async fn workouts_start_and_end_only_while_riding_or_paused() {
        let shared = Handle::default();
        let (config, _) = setup("not-riding", Mode::Fake);
        let (intervals, _) = import_both(&config);
        let store = Store::open(&config.database).unwrap();
        // Idle, connecting, reconnecting: refused, and nothing is recorded.
        for phase in [
            Phase::Idle,
            Phase::Connecting,
            Phase::Reconnecting,
            Phase::Finished,
        ] {
            lock_shared(&shared).state.phase = phase;
            assert!(refused(
                &start_workout(&shared, &store, intervals),
                "only while riding"
            ));
            assert!(refused(&end_workout(&shared), "only while riding"));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn handlebar_presses_identify_each_configurable_button() {
        let (config, id) = setup("pad-buttons", Mode::Fake);
        let mut trainer = Fake::default()
            .press(1.0, "left steer")
            .press(2.0, "right steer")
            .press(3.0, "left top front")
            .press(4.0, "left top back")
            .press(5.0, "right top front")
            .press(6.0, "right top back");
        let (_, state) = ride(&config, id, &mut trainer, &[(8.0, Input::Quit)]).await;
        let actions: Vec<&str> = state.pad.iter().map(|p| p.action).collect();
        assert_eq!(
            actions,
            [
                "prevOption",
                "nextOption",
                "leftFront",
                "leftBack",
                "rightFront",
                "rightBack",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn handlebar_presses_reach_the_state_numbered_with_the_last_eight_kept() {
        let (config, id) = setup("pad", Mode::FakePad);
        // Presses at 3, 6, ... 39 s: 13 of them, every third one left.
        let (_, state) = ride(
            &config,
            id,
            &mut fake(Mode::FakePad),
            &[(40.0, Input::Quit)],
        )
        .await;
        let seqs: Vec<u64> = state.pad.iter().map(|p| p.seq).collect();
        assert_eq!(seqs, (6..=13).collect::<Vec<_>>());
        let actions: Vec<&str> = state.pad.iter().map(|p| p.action).collect();
        assert_eq!(actions[..3], ["prevOption", "nextOption", "nextOption"]);
    }

    #[tokio::test(start_paused = true)]
    async fn a_free_ride_records_saves_its_road_and_exports() {
        let (config, _) = setup("free-ride", Mode::Fake);
        let net = FakeNet::default();
        let (fake, state) = free_ride(&config, &net, 120.5).await;
        assert_eq!(
            (state.phase, state.release_ok),
            (Phase::Finished, Some(true))
        );
        assert!(released(&fake));
        assert!(
            state.distance_m > 500.0 && state.warning.is_none(),
            "{state:?}"
        );
        // Roads came from disk; only terrain tiles were fetched, with the app's User-Agent.
        let calls = net.calls.lock().unwrap().clone();
        assert!(!calls.is_empty());
        assert!(
            calls
                .iter()
                .all(|(url, _)| url.starts_with(crate::fetch::MAPTERHORN))
        );
        assert!(
            calls
                .iter()
                .all(|(_, agent)| agent.starts_with("velocal-trainer/"))
        );
        // The road was saved as a route, linked to the session, with the notices.
        let route_id = state.route_id.unwrap();
        let store = Store::open(&config.database).unwrap();
        let (name, route) = store.route(route_id).unwrap();
        assert!(name.starts_with("Free ride 20"), "{name}");
        assert!(route.length_m() > 700.0);
        let session = state.session_id.unwrap();
        let (route, workout, all, placed) = recorded(&config, session);
        assert_eq!(
            (route, workout, all, placed),
            (Some(route_id), None, 121, 121)
        );
        let db = rusqlite::Connection::open(&config.database).unwrap();
        let gpx: String = db
            .query_row("SELECT gpx FROM routes WHERE id = ?1", [route_id], |r| {
                r.get(0)
            })
            .unwrap();
        assert!(gpx.contains(store::OSM_NOTICE) && gpx.contains(store::ELEVATION_NOTICE));
        let path = config.export_dir.join("free.fit");
        store.export(session, &path).unwrap();
        assert!(
            store::describe(path.to_str().unwrap())
                .unwrap()
                .ends_with("records=121")
        );
    }

    #[tokio::test(start_paused = true)]
    async fn without_elevation_the_ride_goes_on_flat_to_the_edge_of_the_map() {
        let (config, _) = setup("free-offline", Mode::Fake);
        let net = FakeNet {
            fail: true,
            ..FakeNet::default()
        };
        let (fake, state) = free_ride(&config, &net, 240.5).await;
        assert_eq!(
            (state.phase, state.release_ok),
            (Phase::Finished, Some(true))
        );
        assert!(released(&fake));
        assert_eq!(state.elapsed_s, 241);
        assert!(state.offline.as_ref().unwrap().contains("network down"));
        assert_eq!(state.grade_pct, 0.0, "{state:?}");
        // The grid ends inside the box read around the end of the road.
        assert!(state.map_edge);
        // Each tile is tried at most three times a stretch, with 30 s between.
        let calls = net.calls.lock().unwrap().len();
        assert!((1..=24).contains(&calls), "{calls}");
        assert!(state.route_id.is_some());
    }

    #[test]
    fn a_home_place_is_found_by_name_or_coordinates_and_only_a_name_asks_the_network() {
        let (config, _) = setup("home", Mode::Fake);
        let net = FakeNet::default();
        let mut controller = Controller::with_net(
            config,
            Box::new(net.clone()),
            Box::new(crate::maps::tests::FakeNet::default()),
        )
        .unwrap();
        controller
            .store()
            .unwrap()
            .save_services("", "https://example.org/rider")
            .unwrap();
        Arc::get_mut(&mut controller.services).unwrap().name_search = true;
        let by_coordinates = controller.find_home("53.14, 8.21").unwrap();
        assert_eq!((by_coordinates.lat, by_coordinates.lng), (53.14, 8.21));
        assert!(net.calls.lock().unwrap().is_empty());

        let found = controller.find_home("Bremen").unwrap();
        assert_eq!(found.name, "Bremen, Deutschland");
        assert_eq!(
            *net.calls.lock().unwrap(),
            [(
                "https://nominatim.openstreetmap.org/search".to_string(),
                user_agent("https://example.org/rider")
            )]
        );
        // Finding saves nothing; saving and clearing are the store's.
        let store = controller.store().unwrap();
        assert_eq!(store.settings().unwrap().home, None);
        store.save_home(Some(&found)).unwrap();
        assert_eq!(store.settings().unwrap().home, Some(found));
        store.save_home(None).unwrap();
        assert_eq!(store.settings().unwrap().home, None);
    }

    #[test]
    fn the_start_map_reads_imported_regions_and_says_when_there_are_none() {
        let (config, _) = setup("free-regions", Mode::Fake);
        let net = FakeNet::default();
        let controller = Controller::with_net(
            config.clone(),
            Box::new(net.clone()),
            Box::new(crate::maps::tests::FakeNet::default()),
        )
        .unwrap();
        let error = controller
            .free_start(START.0, START.1)
            .unwrap_err()
            .to_string();
        assert!(error.contains("import the region"), "{error}");
        import_grid(&config);
        let start = controller.free_start(START.0, START.1).unwrap();
        assert_eq!(start.ways.len(), 2);
        assert!((start.ways[0].angle_deg).abs() < 1.0);
        assert_eq!(controller.regions().unwrap()[0].name, "grid");
        // Deleting the region forgets its roads.
        controller.delete_region("grid").unwrap();
        assert!(controller.regions().unwrap().is_empty());
        assert!(controller.free_start(START.0, START.1).is_err());
        let wrong = controller.import_region(
            &config.export_dir.join("grid.gpx"),
            None,
            Section::default(),
        );
        assert!(wrong.unwrap_err().to_string().contains(".osm.pbf"));
        assert!(net.calls.lock().unwrap().is_empty());
    }

    #[test]
    fn an_import_shows_progress_and_a_second_one_is_refused_without_a_database_error() {
        let (config, _) = setup("free-import", Mode::Fake);
        let controller = Controller::new(config.clone()).unwrap();
        let roads_db = import_grid(&config);
        let pbf = config.export_dir.join("grid.osm.pbf");
        // Another writer holds roads.db, so the import waits at its last step.
        let writer = rusqlite::Connection::open(&roads_db).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::scope(|scope| {
            let first = scope
                .spawn(|| controller.import_region(&pbf, None, Section::replace("grid".into())));
            let mut said = String::new();
            for _ in 0..400 {
                said = controller.state().download.unwrap_or_default();
                if said.contains("preparing road storage") {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert!(
                said.starts_with("Replacing grid · preparing road storage"),
                "{said}"
            );
            let progress = controller.state().download_progress.unwrap();
            assert!(progress > 0. && progress < 1.);
            let second = controller
                .import_region(&pbf, None, Section::replace("grid".into()))
                .unwrap_err();
            assert_eq!(
                second.to_string(),
                "a map import or download is already running"
            );
            let url = "https://download.geofabrik.de/europe/grid-latest.osm.pbf";
            let third = controller
                .download_region(url, None, Section::default())
                .unwrap_err();
            assert!(third.to_string().contains("already running"), "{third}");
            let deleted = controller.delete_region("grid").unwrap_err();
            assert!(deleted.to_string().contains("is running"), "{deleted}");
            // Reading the regions meanwhile is no error either.
            assert_eq!(controller.regions().unwrap().len(), 1);
            writer.execute_batch("ROLLBACK").unwrap();
            assert_eq!(first.join().unwrap().unwrap().name, "grid");
        });
        assert_eq!(controller.state().download, None);
    }

    /// Polls until `state().download` says something, for at most 4 s.
    fn said(controller: &Controller) -> String {
        for _ in 0..400 {
            if let Some(said) = controller.state().download {
                return said;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        String::new()
    }

    #[test]
    fn deleting_a_region_shows_what_it_does_and_clears_it_also_on_error() {
        let (config, _) = setup("free-delete", Mode::Fake);
        let controller = Controller::new(config.clone()).unwrap();
        let roads_db = import_grid(&config);
        // Another writer holds roads.db, so the delete waits.
        let writer = rusqlite::Connection::open(&roads_db).unwrap();
        writer.execute_batch("BEGIN IMMEDIATE").unwrap();
        std::thread::scope(|scope| {
            let delete = scope.spawn(|| controller.delete_region("grid"));
            assert_eq!(said(&controller), "Deleting grid");
            // No second import or delete meanwhile.
            let again = controller.delete_region("grid").unwrap_err();
            assert!(again.to_string().contains("is running"), "{again}");
            writer.execute_batch("ROLLBACK").unwrap();
            let done = delete.join().unwrap().unwrap();
            assert!(done.starts_with("Deleted grid, freed "), "{done}");
            assert!(done.ends_with(" MB"), "{done}");
        });
        assert_eq!(controller.state().download, None);
        assert!(controller.regions().unwrap().is_empty());

        // A failure says so and leaves no status behind.
        let (config, _) = setup("free-delete-fail", Mode::Fake);
        let controller = Controller::new(config.clone()).unwrap();
        std::fs::create_dir_all(config.database.with_file_name("roads.db")).unwrap();
        assert!(controller.delete_region("grid").is_err());
        assert_eq!(controller.state().download, None);
    }

    #[test]
    fn the_daily_update_check_shows_what_it_does_and_never_runs_over_an_import() {
        let (controller, net, _) = maps_controller("checking");
        let now = now_unix();
        net.file(GRID_URL, GRID, now);
        controller
            .download_region(GRID_URL, None, Section::default())
            .unwrap();
        let db = rusqlite::Connection::open(controller.roads_db.clone()).unwrap();
        db.execute("UPDATE regions SET checked_unix = ?1", [now - 2 * 86_400])
            .unwrap();
        // Geofabrik is slow to answer.
        let slow = net.answers.lock().unwrap();
        std::thread::scope(|scope| {
            let check = scope.spawn(|| controller.outdated_maps());
            assert_eq!(said(&controller), "Checking grid for a newer map");
            drop(slow);
            check.join().unwrap().unwrap();
        });
        assert_eq!(controller.state().download, None);

        // A running import has the status; the check waits for another day.
        db.execute("UPDATE regions SET checked_unix = ?1", [now - 2 * 86_400])
            .unwrap();
        let before = asked(&net, "HEAD");
        let one = controller.downloading.try_lock().unwrap();
        controller.outdated_maps().unwrap();
        assert_eq!(controller.state().download, None);
        assert_eq!(asked(&net, "HEAD"), before);
        drop(one);
    }

    #[test]
    fn downloaded_maps_show_when_old_update_in_turn_and_keep_their_data_on_failure() {
        let (config, _) = setup("maps", Mode::Fake);
        let net = crate::maps::tests::FakeNet::default();
        let controller = Controller::with_net(
            config.clone(),
            Box::new(FakeNet::default()),
            Box::new(net.clone()),
        )
        .unwrap();
        let url = "https://download.geofabrik.de/europe/grid-latest.osm.pbf";
        let grid = include_bytes!("../../../crates/store/testdata/grid.osm.pbf");
        let south = include_bytes!("../../../crates/store/testdata/grid-south.osm.pbf");
        let now = now_unix();
        net.file(url, grid, now);
        let region = controller
            .download_region(url, None, Section::default())
            .unwrap();
        assert_eq!(
            (region.name.as_str(), region.source.as_str(), region.ways),
            ("grid", url, 9)
        );
        assert_eq!(controller.state().download, None);
        let dir = config.database.parent().unwrap();
        // The file is kept for the next import, and no half download is left.
        assert_eq!(std::fs::read_dir(dir.join("downloads")).unwrap().count(), 2);

        // Data of 10 days ago, checked today: no hint, Geofabrik not asked.
        let db = rusqlite::Connection::open(dir.join("roads.db")).unwrap();
        db.execute("UPDATE regions SET data_unix = ?1", [now - 10 * 86_400])
            .unwrap();
        let asked = || net.asked.lock().unwrap().len();
        let before = asked();
        assert_eq!(controller.outdated_maps().unwrap(), []);
        assert_eq!(asked(), before);

        // Checked two days ago and Geofabrik has a newer file: still no hint at 10
        // days, but the region records the newer file for its Update button.
        db.execute("UPDATE regions SET checked_unix = ?1", [now - 2 * 86_400])
            .unwrap();
        net.file(url, south, now + 60);
        assert_eq!(controller.outdated_maps().unwrap(), []);
        assert_eq!(asked(), before + 1);
        let region = &controller.regions().unwrap()[0];
        assert!(region.newer_unix.unwrap() > region.remote_unix.unwrap());

        // 31 days old: the hint names it.
        db.execute("UPDATE regions SET data_unix = ?1", [now - 31 * 86_400])
            .unwrap();
        let hint = Outdated {
            name: "grid".into(),
            age_days: 31,
            newer: true,
        };
        assert_eq!(
            controller.outdated_maps().unwrap(),
            std::slice::from_ref(&hint)
        );
        assert_eq!(asked(), before + 1);
        // Asked at most once a day.
        assert_eq!(controller.outdated_maps().unwrap(), [hint]);
        assert_eq!(asked(), before + 1);

        // Update all replaces the data. The kept file would be used for a day: delete it.
        controller.delete_download("grid").unwrap();
        controller.update_maps().unwrap();
        let ways = |c: &Controller| c.regions().unwrap()[0].ways;
        let updated = ways(&controller);
        assert_ne!(updated, 9);
        // The download takes the newer file, so the Update button goes.
        let region = &controller.regions().unwrap()[0];
        assert_eq!(region.newer_unix, region.remote_unix);
        // The fixture's own data is old, but there is no newer file.
        assert!(controller.outdated_maps().unwrap().iter().all(|o| !o.newer));

        // A failed download, or a redirect to another host, keeps the old data.
        controller.delete_download("grid").unwrap();
        net.answers.lock().unwrap().clear();
        assert!(
            controller
                .update_maps()
                .unwrap_err()
                .to_string()
                .contains("404")
        );
        net.redirect(url, "https://example.org/grid.osm.pbf");
        let error = controller.update_maps().unwrap_err().to_string();
        assert!(
            error.contains("only https://download.geofabrik.de/"),
            "{error}"
        );
        assert!(
            !net.asked
                .lock()
                .unwrap()
                .iter()
                .any(|a| a.contains("example.org"))
        );
        assert_eq!(ways(&controller), updated);
        assert_eq!(controller.regions().unwrap()[0].source, url);

        // Never during a ride: no download, no check.
        db.execute("UPDATE regions SET checked_unix = 0", [])
            .unwrap();
        lock_shared(&controller.shared).state.phase = Phase::Riding;
        let before = asked();
        assert!(controller.update_maps().is_err());
        assert!(
            controller
                .download_region(url, None, Section::default())
                .is_err()
        );
        controller.outdated_maps().unwrap();
        assert_eq!(asked(), before);
    }

    /// A controller on a scratch folder with a fake Geofabrik, and its downloads folder.
    fn maps_controller(name: &str) -> (Controller, crate::maps::tests::FakeNet, PathBuf) {
        let (config, _) = setup(name, Mode::Fake);
        let net = crate::maps::tests::FakeNet::default();
        let downloads = config.database.with_file_name("downloads");
        let controller =
            Controller::with_net(config, Box::new(FakeNet::default()), Box::new(net.clone()))
                .unwrap();
        (controller, net, downloads)
    }

    fn asked(net: &crate::maps::tests::FakeNet, method: &str) -> usize {
        let all = net.asked.lock().unwrap();
        all.iter().filter(|a| a.starts_with(method)).count()
    }

    const GRID_URL: &str = "https://download.geofabrik.de/europe/grid-latest.osm.pbf";
    const GRID: &[u8] = include_bytes!("../../../crates/store/testdata/grid.osm.pbf");

    #[test]
    fn fractions_are_told_only_when_the_size_is_known() {
        assert_eq!(fraction(5, Some(10)), Some(0.5));
        assert_eq!(fraction(11, Some(10)), Some(1.0));
        assert_eq!((fraction(5, Some(0)), fraction(5, None)), (None, None));
    }

    #[test]
    fn a_download_shows_how_far_it_is_and_clears_it_at_the_end_and_on_error() {
        let (controller, net, _) = maps_controller("progress");
        net.file(GRID_URL, GRID, now_unix());
        let pause = net.pause.lock().unwrap();
        std::thread::scope(|scope| {
            let download =
                scope.spawn(|| controller.download_region(GRID_URL, None, Section::default()));
            // The fake sends two halves and waits after each while the test holds `pause`.
            let mut seen = None;
            for _ in 0..400 {
                seen = controller.state().download_progress;
                if seen.is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
            assert_eq!(seen, Some(0.5));
            assert!(said(&controller).starts_with("Downloading grid: "));
            drop(pause);
            assert_eq!(download.join().unwrap().unwrap().name, "grid");
        });
        let state = controller.state();
        assert_eq!((state.download, state.download_progress), (None, None));

        // A failed download leaves neither text nor fraction.
        let (controller, _, _) = maps_controller("progress-fail");
        assert!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .is_err()
        );
        let state = controller.state();
        assert_eq!((state.download, state.download_progress), (None, None));
    }

    #[test]
    fn two_sections_share_one_download_and_update_without_overwriting_each_other() {
        let (controller, net, downloads) = maps_controller("map-sections");
        let now = now_unix();
        net.file(GRID_URL, GRID, now);
        let north = Bounds::around(47.0134898, 8.0, 100.0);
        let centre = Bounds::around(47.0, 8.0, 50.0);
        for (name, area) in [("North", north), ("Centre", centre)] {
            let section = Section {
                name: name.into(),
                replace: false,
            };
            let r = controller
                .download_region(GRID_URL, Some(area), section)
                .unwrap();
            assert_eq!(r.bounds(), area);
        }
        assert_eq!(controller.downloads().unwrap().len(), 1);
        assert_eq!(asked(&net, "GET"), 1);
        let db = rusqlite::Connection::open(downloads.with_file_name("roads.db")).unwrap();
        db.execute("UPDATE regions SET checked_unix = 0", [])
            .unwrap();
        controller.outdated_maps().unwrap();
        controller.outdated_maps().unwrap();
        assert_eq!(asked(&net, "HEAD"), 1);
        controller.update_maps().unwrap();
        let regions = controller.regions().unwrap();
        assert_eq!(regions.len(), 2);
        assert_eq!(regions[0].bounds(), centre);
        assert_eq!(regions[1].bounds(), north);
        assert_eq!(asked(&net, "GET"), 1);

        // A bad replacement leaves the first section intact.
        let empty = Bounds::around(10.0, 20.0, 500.0);
        assert!(
            controller
                .download_region(GRID_URL, Some(empty), Section::replace("Centre".into()))
                .is_err()
        );
        assert_eq!(controller.regions().unwrap(), regions);
        controller.delete_region("North").unwrap();
        assert_eq!(controller.regions().unwrap(), regions[..1]);
    }

    #[test]
    fn a_downloaded_file_is_kept_and_serves_any_cut_for_a_day_then_while_it_is_current() {
        let (controller, net, downloads) = maps_controller("cache");
        let south = include_bytes!("../../../crates/store/testdata/grid-south.osm.pbf");
        let now = now_unix();
        net.file(GRID_URL, GRID, now);
        let whole = controller
            .download_region(GRID_URL, None, Section::default())
            .unwrap();
        assert_eq!((whole.ways, asked(&net, "GET")), (9, 1));
        let file = downloads.join("grid.osm.pbf");
        assert!(file.exists() && maps::sidecar(&file).exists());
        assert!(!downloads.join("grid.osm.part").exists());

        // The same file again, whole, cut and whole: no request of any kind.
        let before = net.asked.lock().unwrap().len();
        assert_eq!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .unwrap()
                .ways,
            9
        );
        let cut = controller
            .download_region(
                GRID_URL,
                Some(Bounds::around(47.0, 8.0, 50.0)),
                Section::default(),
            )
            .unwrap();
        assert!(cut.area && cut.ways < 9, "{cut:?}");
        assert_eq!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .unwrap()
                .ways,
            9
        );
        assert_eq!(net.asked.lock().unwrap().len(), before);

        // 25 hours old and Geofabrik has the same file: one HEAD, no GET, time renewed.
        let age = |hours: i64| {
            let mut kept = maps::load_cached(&file).unwrap();
            kept.fetched_unix = now_unix() - hours * 3600;
            maps::save_cached(&file, &kept).unwrap();
        };
        age(25);
        assert_eq!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .unwrap()
                .ways,
            9
        );
        assert_eq!((asked(&net, "HEAD"), asked(&net, "GET")), (1, 1));
        assert!(now_unix() - maps::load_cached(&file).unwrap().fetched_unix < 60);

        // 25 hours old and a newer file: downloaded.
        age(25);
        net.file(GRID_URL, south, now + 60);
        assert_ne!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .unwrap()
                .ways,
            9
        );
        assert_eq!((asked(&net, "HEAD"), asked(&net, "GET")), (2, 2));
        assert_eq!(std::fs::read(&file).unwrap(), south);
    }

    /// The reported bug: Bremen deleted, then downloaded again with "Only the area" while the
    /// map looked at Home, elsewhere. The cut had no roads and the message blamed the file.
    #[test]
    fn a_cut_away_from_the_file_is_no_fault_of_the_file_and_the_whole_region_still_imports() {
        let (controller, net, downloads) = maps_controller("cut-away");
        net.file(GRID_URL, GRID, now_unix());
        assert_eq!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .unwrap()
                .ways,
            9
        );
        controller.delete_region("grid").unwrap();
        assert!(controller.regions().unwrap().is_empty());

        // Home is 100 km from the grid: the cut has no roads.
        let home = Bounds::around(48.0, 8.0, 5_000.0);
        let error = format!(
            "{:#}",
            controller
                .download_region(GRID_URL, Some(home), Section::default())
                .unwrap_err()
        );
        assert!(
            error.contains("the area on the map has no roads in this file")
                && !error.contains("no roads to ride on")
                && !error.contains("delete it"),
            "{error}"
        );
        assert!(controller.regions().unwrap().is_empty());
        assert!(
            controller.state().download.is_none(),
            "status is cleared after the failure"
        );

        // The kept file serves the whole region at once: no new request.
        let before = net.asked.lock().unwrap().len();
        assert_eq!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .unwrap()
                .ways,
            9
        );
        assert_eq!(net.asked.lock().unwrap().len(), before);
        assert!(downloads.join("grid.osm.pbf").exists());
    }

    #[test]
    fn a_download_area_that_is_no_box_is_refused_before_any_request() {
        let (controller, net, _) = maps_controller("bad-area");
        net.file(GRID_URL, GRID, now_unix());
        let flat = Bounds {
            south: 48.0,
            west: 8.0,
            north: 48.0,
            east: 9.0,
        };
        let error = controller
            .download_region(GRID_URL, Some(flat), Section::default())
            .unwrap_err()
            .to_string();
        assert!(error.contains("not a box"), "{error}");
        assert!(net.asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_failed_import_keeps_the_file_and_a_doubtful_or_failed_download_leaves_nothing() {
        let (controller, net, downloads) = maps_controller("cache-fail");
        net.file(GRID_URL, GRID, now_unix());
        // An area with no roads: the import fails, the file is kept and said so.
        let nowhere = Bounds::around(0.0, 0.0, 50.0);
        let error = format!(
            "{:#}",
            controller
                .download_region(GRID_URL, Some(nowhere), Section::default())
                .unwrap_err()
        );
        assert!(
            error.contains("not imported") && error.contains("file is kept"),
            "{error}"
        );
        assert!(
            downloads.join("grid.osm.pbf").exists() && controller.regions().unwrap().is_empty()
        );
        // The next call imports it again without a GET.
        assert_eq!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .unwrap()
                .ways,
            9
        );
        assert_eq!(asked(&net, "GET"), 1);

        // A file of another size, or with no record, is not trusted.
        let file = downloads.join("grid.osm.pbf");
        std::fs::write(&file, b"short").unwrap();
        controller
            .download_region(GRID_URL, None, Section::default())
            .unwrap();
        assert_eq!(
            (asked(&net, "GET"), std::fs::read(&file).unwrap()),
            (2, GRID.to_vec())
        );
        std::fs::remove_file(maps::sidecar(&file)).unwrap();
        controller
            .download_region(GRID_URL, None, Section::default())
            .unwrap();
        assert_eq!(asked(&net, "GET"), 3);

        // Another address under the same name: downloaded.
        let other = "https://download.geofabrik.de/other/grid-latest.osm.pbf";
        net.file(other, GRID, now_unix());
        controller
            .download_region(other, None, Section::default())
            .unwrap();
        assert_eq!(asked(&net, "GET"), 4);

        // Both files remain reusable under different addresses.
        assert_eq!(controller.downloads().unwrap().len(), 2);
        controller
            .download_region(GRID_URL, None, Section::default())
            .unwrap();
        assert_eq!(asked(&net, "GET"), 4);
        controller.delete_download("grid-2").unwrap();
        // A download that fails replaces a doubtful file with nothing, no `.part`.
        std::fs::remove_file(maps::sidecar(&file)).unwrap();
        net.answers.lock().unwrap().clear();
        let error = controller
            .download_region(other, None, Section::default())
            .unwrap_err();
        assert!(format!("{error:#}").contains("404"), "{error:#}");
        assert_eq!(std::fs::read_dir(&downloads).unwrap().count(), 0);
    }

    #[test]
    fn kept_downloads_are_listed_and_deleted_only_by_a_name_in_the_listing() {
        let (controller, net, downloads) = maps_controller("cache-list");
        assert_eq!(controller.downloads().unwrap(), []);
        net.file(GRID_URL, GRID, now_unix());
        controller
            .download_region(GRID_URL, None, Section::default())
            .unwrap();
        // Other things in the folder are not listed.
        std::fs::write(downloads.join("notes.txt"), b"x").unwrap();
        std::fs::create_dir(downloads.join("dir.osm.pbf")).unwrap();
        let listed = controller.downloads().unwrap();
        assert_eq!(listed.len(), 1);
        assert_eq!(
            (listed[0].name.as_str(), listed[0].bytes),
            ("grid", GRID.len() as u64)
        );
        assert!(listed[0].fetched_unix.is_some());

        // Never a path from the page.
        let outside = downloads.with_file_name("outside.osm.pbf");
        std::fs::write(&outside, b"x").unwrap();
        for name in [
            "../outside",
            "..",
            "",
            "grid.osm.pbf",
            "notes.txt",
            "dir",
            "nothing",
        ] {
            assert!(controller.delete_download(name).is_err(), "{name}");
        }
        assert!(outside.exists() && downloads.join("grid.osm.pbf").exists());
        // Not while a download runs.
        let running = controller.downloading.try_lock().unwrap();
        let error = controller.delete_download("grid").unwrap_err().to_string();
        assert!(error.contains("running"), "{error}");
        drop(running);

        controller.delete_download("grid").unwrap();
        assert_eq!(controller.downloads().unwrap(), []);
        assert!(!downloads.join("grid.osm.pbf.json").exists());
        // The region keeps its roads, and with no file there is no import offline.
        assert_eq!(controller.regions().unwrap().len(), 1);
        net.answers.lock().unwrap().clear();
        assert!(
            controller
                .download_region(GRID_URL, None, Section::default())
                .is_err()
        );
        assert_eq!(controller.regions().unwrap()[0].ways, 9);
    }

    // The tests below ask the real Geofabrik and Mapterhorn. They are ignored, so
    // `make check` skips them; `make live` runs them in `target/live`, never in the
    // app's data folder.

    use crate::fetch::tests::{Asked, Counting};
    use crate::maps::tests::{BREMEN, NIEDERSACHSEN, live_dir, live_path};

    const BREMEN_CENTRE: (f64, f64) = (53.0758, 8.8072);
    /// The author's dev place (Oldenburg), for `make live-big` only; the app has no place built in.
    const DEV_PLACE: (f64, f64) = (53.14, 8.21);

    /// Size of `roads.db` and what SQLite keeps beside it.
    fn roads_db_bytes(config: &Config) -> u64 {
        ["roads.db", "roads.db-wal", "roads.db-journal"]
            .iter()
            .filter_map(|f| std::fs::metadata(config.database.with_file_name(f)).ok())
            .map(|m| m.len())
            .sum()
    }

    #[test]
    #[ignore = "live: downloads Bremen from Geofabrik, run `make live`"]
    fn live_bremen_downloads_and_replaces_a_region_of_the_same_name() {
        let (config, _) = setup_in(live_dir("bremen"), Mode::Fake);
        let controller = Controller::new(config.clone()).unwrap();
        // The grid, imported as "bremen": the download must replace it.
        let dir = config.database.parent().unwrap();
        let grid = dir.join("grid.osm.pbf");
        std::fs::write(
            &grid,
            include_bytes!("../../../crates/store/testdata/grid.osm.pbf"),
        )
        .unwrap();
        let roads_db = config.database.with_file_name("roads.db");
        Roads::open(&roads_db)
            .unwrap()
            .import(&grid, "bremen", "grid.osm.pbf", None)
            .unwrap();
        std::fs::remove_file(&grid).unwrap();
        assert_eq!(controller.regions().unwrap()[0].ways, 9);

        let started = std::time::Instant::now();
        let region = controller
            .download_region(BREMEN, None, Section::replace("bremen".into()))
            .unwrap();
        println!(
            "bremen: download and import {:.1} s, {} ways, file {:.1} MB, roads.db {:.1} MB",
            started.elapsed().as_secs_f64(),
            region.ways,
            region.file_bytes as f64 / 1e6,
            roads_db_bytes(&config) as f64 / 1e6,
        );
        let regions = controller.regions().unwrap();
        assert_eq!(regions.len(), 1);
        assert_eq!(
            (regions[0].name.as_str(), regions[0].source.as_str()),
            ("bremen", BREMEN)
        );
        // 25,579 ways with service roads; fewer without them.
        assert!((10_000..25_579).contains(&regions[0].ways) && regions[0].remote_unix.is_some());
        // The file and its record stay for the next import, and no half download.
        let mut kept: Vec<_> = std::fs::read_dir(dir.join("downloads"))
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        kept.sort();
        assert_eq!(kept, ["bremen.osm.pbf", "bremen.osm.pbf.json"]);

        let started = std::time::Instant::now();
        let start = controller
            .free_start(BREMEN_CENTRE.0, BREMEN_CENTRE.1)
            .unwrap();
        println!(
            "bremen: start map read {:.0} ms, {} ways at the click",
            started.elapsed().as_secs_f64() * 1000.0,
            start.ways.len()
        );
        assert!(!start.ways.is_empty());
    }

    /// The Bremen `roads.db` of the test above if it ran, else downloaded.
    fn bremen_roads(config: &Config) {
        let roads_db = config.database.with_file_name("roads.db");
        let kept = live_path("bremen").join("roads.db");
        if kept.exists() {
            std::fs::copy(kept, roads_db).unwrap();
        } else {
            let controller = Controller::new(config.clone()).unwrap();
            controller
                .download_region(BREMEN, None, Section::default())
                .unwrap();
        }
    }

    /// The road from the click and the heights of its first stretch, fetched as a ride
    /// start does, with `asked` noting each request.
    fn live_start(config: &Config, asked: &Asked) -> (FreeRoad, Route, Services) {
        let (lat, lng) = BREMEN_CENTRE;
        let graph = Roads::open(&config.database.with_file_name("roads.db"))
            .unwrap()
            .roads(Bounds::around(lat, lng, BOX_HALF_M))
            .unwrap();
        let services = Services::new(
            Box::new(Counting(crate::fetch::Http::new(), asked.clone())),
            config.database.with_file_name("tiles"),
        );
        let (road, points) = FreeRoad::start(graph, lat, lng, 0).unwrap();
        let heights = services.heights_now(&points);
        assert!(heights.is_some(), "no elevation at the start");
        let route = FreeRoad::first_route(&points, heights.as_deref()).unwrap();
        (road, route, services)
    }

    fn paused_runtime() -> tokio::runtime::Runtime {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .start_paused(true)
            .build()
            .unwrap()
    }

    #[test]
    #[ignore = "live: asks Mapterhorn (and Geofabrik if the Bremen test did not run), run `make live`"]
    fn live_free_ride_in_bremen_gets_real_elevation_and_the_next_needs_no_tiles() {
        let (config, _) = setup_in(live_dir("ride"), Mode::Fake);
        bremen_roads(&config);
        let (lat, lng) = BREMEN_CENTRE;
        let graph = Roads::open(&config.database.with_file_name("roads.db"))
            .unwrap()
            .roads(Bounds::around(lat, lng, BOX_HALF_M))
            .unwrap();
        let ((snap_lat, snap_lng), ways) = graph.start_options(lat, lng).unwrap();
        println!(
            "start snapped to {snap_lat:.5} {snap_lng:.5}, {} ways: {ways:?}",
            ways.len()
        );
        assert!(!ways.is_empty());

        let asked = Asked::default();
        let (road, route, services) = live_start(&config, &asked);
        let start_tiles = asked.lock().unwrap().len();
        let rt = paused_runtime();
        let started = std::time::Instant::now();
        let (fake, state) = rt.block_on(free_ride_on(
            &config,
            config.database.with_file_name("roads.db"),
            road,
            route,
            services,
            420.5,
        ));
        println!(
            "ride: {:.0} m in {} s ({:.1} s real), {start_tiles} tiles at the start, {} in all",
            state.distance_m,
            state.elapsed_s,
            started.elapsed().as_secs_f64(),
            asked.lock().unwrap().len()
        );
        assert_eq!(
            (state.phase, state.release_ok),
            (Phase::Finished, Some(true))
        );
        assert!(released(&fake));
        assert!(
            state.distance_m > 1500.0 && state.warning.is_none(),
            "{state:?}"
        );
        assert_eq!(state.offline, None, "elevation fell back to flat");
        assert!(
            asked
                .lock()
                .unwrap()
                .iter()
                .all(|(url, agent)| url.starts_with(crate::fetch::MAPTERHORN)
                    && agent.starts_with("velocal-trainer/"))
        );

        // The road is a route now: 10 m points, grades in range and not all zero.
        let store = Store::open(&config.database).unwrap();
        let (name, route) = store.route(state.route_id.unwrap()).unwrap();
        assert!(name.starts_with("Free ride 20"), "{name}");
        let points: Vec<_> = (0..=(route.length_m() / 10.0) as usize)
            .map(|i| route.at(i as f64 * 10.0))
            .collect();
        let grades: Vec<f64> = points.iter().map(|p| p.grade_pct).collect();
        let (low, high) = grades
            .iter()
            .fold((f64::MAX, f64::MIN), |(l, h), g| (l.min(*g), h.max(*g)));
        let nonzero = grades.iter().filter(|g| g.abs() > 0.01).count();
        println!(
            "route {:.0} m, {} points, grade {low:.1}..{high:.1} %, {nonzero} not zero, ascent {:.1} m",
            route.length_m(),
            points.len(),
            route.ascent_m()
        );
        assert!(low >= -12.0 && high <= 12.0 && nonzero > 0);

        // Recorded with altitude, and exported.
        let session = state.session_id.unwrap();
        let (all, with_altitude, lowest, highest) = rows(&config, session);
        println!("recorded {all} samples, altitude {lowest:.1}..{highest:.1} m");
        assert_eq!(all, with_altitude);
        assert!(lowest > -10.0 && highest < 100.0 && highest > lowest);
        let path = config.export_dir.join("live.fit");
        store.export(session, &path).unwrap();
        let fit = store::describe(path.to_str().unwrap()).unwrap();
        println!("fit: {fit}");
        assert!(fit.ends_with(&format!("records={all}")));

        // The same road again: every tile is on disk.
        let again = Asked::default();
        let (road, route, services) = live_start(&config, &again);
        let (_, second) = rt.block_on(free_ride_on(
            &config,
            config.database.with_file_name("roads.db"),
            road,
            route,
            services,
            420.5,
        ));
        println!(
            "second ride: {:.0} m, {} requests",
            second.distance_m,
            again.lock().unwrap().len()
        );
        assert_eq!(second.phase, Phase::Finished);
        assert_eq!(second.offline, None);
        assert!(
            again.lock().unwrap().is_empty(),
            "{:?}",
            again.lock().unwrap()
        );
    }

    fn rows(config: &Config, session: i64) -> (i64, i64, f64, f64) {
        rusqlite::Connection::open(&config.database)
            .unwrap()
            .query_row(
                "SELECT count(*), count(altitude_m), min(altitude_m), max(altitude_m)
                 FROM session_samples WHERE session_id = ?1",
                [session],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)),
            )
            .unwrap()
    }

    /// Niedersachsen, once, kept in `target/live/big` for the two imports.
    #[test]
    #[ignore = "live: downloads 500 MB from Geofabrik, run `make live-big`"]
    fn live_big_1_niedersachsen_downloads() {
        let file = live_path("big").join("niedersachsen.osm.pbf");
        std::fs::create_dir_all(file.parent().unwrap()).unwrap();
        let started = std::time::Instant::now();
        let mut next = 0;
        let modified = maps::download(
            &maps::Http::new(),
            &user_agent(""),
            NIEDERSACHSEN,
            &file,
            store::roads::MAX_FILE_BYTES,
            &mut |done, total| {
                if done >= next {
                    println!("{} MB of {total:?}", done / 1_000_000);
                    next = done + 100_000_000;
                }
                true
            },
        )
        .unwrap();
        println!(
            "niedersachsen: {:.0} s, {:.0} MB, Last-Modified {modified:?}",
            started.elapsed().as_secs_f64(),
            std::fs::metadata(&file).unwrap().len() as f64 / 1e6
        );
    }

    /// Imports the big file as the app's "Import file" does and reads 3 km around the dev place.
    fn live_big_import(dir: &str, area: Option<Bounds>) {
        let file = live_path("big").join("niedersachsen.osm.pbf");
        assert!(
            file.exists(),
            "run live_big_1_niedersachsen_downloads first"
        );
        let (config, _) = setup_in(live_dir(dir), Mode::Fake);
        let controller = Controller::new(config.clone()).unwrap();
        let started = std::time::Instant::now();
        let region = controller
            .import_region(&file, area, Section::default())
            .unwrap();
        println!(
            "{dir}: import {:.1} s, {} ways, roads.db {:.1} MB",
            started.elapsed().as_secs_f64(),
            region.ways,
            roads_db_bytes(&config) as f64 / 1e6
        );
        let started = std::time::Instant::now();
        let start = controller.free_start(DEV_PLACE.0, DEV_PLACE.1).unwrap();
        println!(
            "{dir}: 3 km read and snap {:.0} ms, {} ways at the click",
            started.elapsed().as_secs_f64() * 1000.0,
            start.ways.len()
        );
        let started = std::time::Instant::now();
        let graph = Roads::open(&config.database.with_file_name("roads.db"))
            .unwrap()
            .roads(Bounds::around(DEV_PLACE.0, DEV_PLACE.1, BOX_HALF_M))
            .unwrap();
        println!(
            "{dir}: 3 km read alone {:.0} ms",
            started.elapsed().as_secs_f64() * 1000.0
        );
        assert!(graph.covers(DEV_PLACE.0, DEV_PLACE.1));
    }

    #[test]
    #[ignore = "live: imports 500 MB, run `make live-big`"]
    fn live_big_2_niedersachsen_whole() {
        live_big_import("big-whole", None);
    }

    /// The map view of about 10 km across plus 5 km on each side.
    #[test]
    #[ignore = "live: imports 500 MB, run `make live-big`"]
    fn live_big_3_niedersachsen_cut_around_oldenburg() {
        live_big_import(
            "big-cut",
            Some(Bounds::around(DEV_PLACE.0, DEV_PLACE.1, 10_000.0)),
        );
    }
}
