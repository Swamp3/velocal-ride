//! Routes, workouts and rides in SQLite, rides written while riding, and their FIT export.

mod analytics;
mod fit;
pub mod places;
pub mod roads;

pub use analytics::Report;
pub use fit::describe;

use anyhow::{Context, Result, ensure};
use ride_core::calendar::{Feed, Start};
use ride_core::profile::Profile;
use ride_core::ride::Sample;
use ride_core::route::{MAX_FILE_BYTES, Route, parse_gpx};
use ride_core::workout::{self, Workout};
use rusqlite::{Connection, ErrorCode, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const SCHEMA_1: &str = "
CREATE TABLE sessions (
    id INTEGER PRIMARY KEY,
    start_unix INTEGER NOT NULL,
    status TEXT NOT NULL,
    route_name TEXT NOT NULL,
    rider_kg REAL NOT NULL,
    bike_kg REAL NOT NULL,
    cda REAL NOT NULL,
    crr REAL NOT NULL,
    difficulty REAL NOT NULL
);
CREATE TABLE session_samples (
    session_id INTEGER NOT NULL REFERENCES sessions(id),
    elapsed_s INTEGER NOT NULL,
    distance_m REAL NOT NULL,
    lat REAL,
    lng REAL,
    altitude_m REAL,
    grade_pct REAL,
    speed_mps REAL NOT NULL,
    power_w INTEGER NOT NULL,
    target_power_w INTEGER,
    cadence_rpm REAL,
    hr_bpm INTEGER,
    PRIMARY KEY (session_id, elapsed_s)
);
PRAGMA user_version = 1;
";

const SCHEMA_2: &str = "
CREATE TABLE profile (
    id INTEGER PRIMARY KEY CHECK (id = 1),
    rider_kg REAL NOT NULL,
    bike_kg REAL NOT NULL,
    ftp_w REAL NOT NULL,
    cda REAL NOT NULL,
    crr REAL NOT NULL,
    difficulty REAL NOT NULL,
    trainer_name TEXT,
    hr_name TEXT
);
CREATE TABLE routes (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    sha256 TEXT NOT NULL UNIQUE,
    gpx TEXT NOT NULL,
    length_m REAL NOT NULL,
    ascent_m REAL NOT NULL
);
ALTER TABLE sessions ADD COLUMN route_id INTEGER REFERENCES routes(id);
PRAGMA user_version = 2;
";

const SCHEMA_3: &str = "
ALTER TABLE profile ADD COLUMN hr_z2 INTEGER NOT NULL DEFAULT 115;
ALTER TABLE profile ADD COLUMN hr_z3 INTEGER NOT NULL DEFAULT 135;
ALTER TABLE profile ADD COLUMN hr_z4 INTEGER NOT NULL DEFAULT 150;
ALTER TABLE profile ADD COLUMN hr_z5 INTEGER NOT NULL DEFAULT 165;
PRAGMA user_version = 3;
";

const SCHEMA_4: &str = "
CREATE TABLE workouts (
    id INTEGER PRIMARY KEY,
    name TEXT NOT NULL,
    sha256 TEXT NOT NULL UNIQUE,
    format TEXT NOT NULL,
    source TEXT NOT NULL,
    seconds INTEGER NOT NULL
);
ALTER TABLE session_samples ADD COLUMN lap INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN workout_id INTEGER REFERENCES workouts(id);
PRAGMA user_version = 4;
";

/// The rider's own services: an Esri key for satellite imagery, and the contact sent
/// in the User-Agent to Geofabrik and Mapterhorn. Never in the repository.
const SCHEMA_6: &str = "
ALTER TABLE profile ADD COLUMN esri_key TEXT;
ALTER TABLE profile ADD COLUMN contact TEXT NOT NULL DEFAULT '';
PRAGMA user_version = 6;
";

/// A free ride's road is saved as a route when it ends, or on recovery.
const SCHEMA_7: &str = "
ALTER TABLE sessions ADD COLUMN free_ride INTEGER NOT NULL DEFAULT 0;
PRAGMA user_version = 7;
";

/// The rider's home place: where the maps open. Stays in this database.
const SCHEMA_8: &str = "
ALTER TABLE profile ADD COLUMN home_name TEXT;
ALTER TABLE profile ADD COLUMN home_lat REAL;
ALTER TABLE profile ADD COLUMN home_lng REAL;
PRAGMA user_version = 8;
";

/// Workouts started during a ride, in start order. `sessions.workout_id` stays the one
/// the ride began with.
const SCHEMA_9: &str = "
CREATE TABLE session_workouts (
    id INTEGER PRIMARY KEY,
    session_id INTEGER NOT NULL REFERENCES sessions(id),
    workout_id INTEGER NOT NULL REFERENCES workouts(id)
);
PRAGMA user_version = 9;
";

/// Free rides were named by their UTC day only; name them by local start date and time,
/// like new ones. Only routes a free-ride session saved: an imported GPX keeps its name.
const SCHEMA_10: &str = "
UPDATE routes SET name = 'Free ride ' || (
    SELECT strftime('%Y-%m-%d %H:%M', s.start_unix, 'unixepoch', 'localtime')
    FROM sessions s WHERE s.route_id = routes.id AND s.free_ride = 1 ORDER BY s.id LIMIT 1)
WHERE name GLOB 'Free ride [0-9][0-9][0-9][0-9]-[0-9][0-9]-[0-9][0-9]'
AND EXISTS (SELECT 1 FROM sessions s WHERE s.route_id = routes.id AND s.free_ride = 1);
UPDATE sessions SET route_name = (SELECT name FROM routes WHERE id = sessions.route_id)
WHERE free_ride = 1 AND route_id IS NOT NULL;
PRAGMA user_version = 10;
";

/// Training plans read from the rider's calendar feed (PLAN.md, Training plans). The
/// address is a password: it never leaves the store except as the request itself.
const SCHEMA_11: &str = "
ALTER TABLE profile ADD COLUMN calendar_url TEXT;
ALTER TABLE profile ADD COLUMN calendar_read_unix INTEGER;
CREATE TABLE planned (
    id INTEGER PRIMARY KEY,
    uid TEXT NOT NULL UNIQUE,
    day TEXT NOT NULL,
    name TEXT NOT NULL,
    note TEXT NOT NULL,
    workout_id INTEGER NOT NULL REFERENCES workouts(id),
    status TEXT NOT NULL CHECK (status IN ('planned', 'done', 'skipped')),
    session_id INTEGER REFERENCES sessions(id)
);
PRAGMA user_version = 11;
";

/// Where a route came from: 'gpx' imported, 'free_ride' a free ride's road, 'saved' a free
/// ride's road the rider kept under a name. No CHECK, so a later kind needs no table rebuild.
const SCHEMA_12: &str = "
ALTER TABLE routes ADD COLUMN kind TEXT NOT NULL DEFAULT 'gpx';
UPDATE routes SET kind = 'free_ride'
WHERE EXISTS (SELECT 1 FROM sessions s WHERE s.route_id = routes.id AND s.free_ride = 1);
PRAGMA user_version = 12;
";

/// Notices a saved free-ride road carries (PLAN.md, External services).
pub const OSM_NOTICE: &str =
    "Map data © OpenStreetMap contributors, ODbL, openstreetmap.org/copyright";
pub const ELEVATION_NOTICE: &str =
    "Elevation: Mapterhorn and its sources, listed at mapterhorn.com/attribution";

/// Imported once by schema version 5, so they are ordinary rows.
const BUILT_IN_WORKOUTS: [(&str, &str); 4] = [
    ("easy-spin.zwo", include_str!("../workouts/easy-spin.zwo")),
    ("endurance.zwo", include_str!("../workouts/endurance.zwo")),
    ("sweet-spot.zwo", include_str!("../workouts/sweet-spot.zwo")),
    ("vo2max.zwo", include_str!("../workouts/vo2max.zwo")),
];

/// Where the database and the lock live, shared by the CLI and the app.
pub fn data_dir() -> Result<PathBuf> {
    Ok(dirs::data_local_dir()
        .context("No local application data directory")?
        .join("velocal-trainer"))
}

/// A ride about to start, with the settings used for it.
pub struct Session<'a> {
    pub start_unix: i64,
    pub route_name: &'a str,
    /// `None` for a GPX file ridden straight from disk.
    pub route_id: Option<i64>,
    pub workout_id: Option<i64>,
    /// The road is built while riding and saved as a route at the end.
    pub free_ride: bool,
    pub profile: Profile,
}

/// Optional public contact for map requests, empty until configured.
pub const DEFAULT_CONTACT: &str = "";

/// The rider's home place, for the first view of the maps.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Home {
    pub name: String,
    pub lat: f64,
    pub lng: f64,
}

/// The stored profile and the chosen devices.
#[derive(Debug, Serialize)]
pub struct Settings {
    pub profile: Profile,
    /// Part of the Bluetooth name.
    pub trainer_name: Option<String>,
    pub hr_name: Option<String>,
    /// ArcGIS Location Platform key for the satellite view.
    pub esri_key: Option<String>,
    /// For the User-Agent of map data requests, an e-mail or web address. Empty: none.
    pub contact: String,
    pub home: Option<Home>,
    /// A calendar address is stored. The address itself never leaves the store.
    pub calendar_set: bool,
    /// When the calendar was last read whole.
    pub calendar_read_unix: Option<i64>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            profile: Profile::default(),
            trainer_name: None,
            hr_name: None,
            esri_key: None,
            contact: DEFAULT_CONTACT.into(),
            home: None,
            calendar_set: false,
            calendar_read_unix: None,
        }
    }
}

/// What a calendar read found: the page writes the status line and lists the skipped.
#[derive(Debug, Serialize, PartialEq)]
pub struct CalendarRead {
    pub workouts: usize,
    pub skipped: Vec<Skipped>,
}

/// An event with a workout block that was not read.
#[derive(Debug, Serialize, PartialEq)]
pub struct Skipped {
    /// `YYYY-MM-DD`, local; `None` when the start does not read.
    pub day: Option<String>,
    pub title: String,
    pub why: String,
}

/// A workout planned in the rider's calendar.
#[derive(Debug, Serialize, PartialEq)]
pub struct Planned {
    pub id: i64,
    /// `YYYY-MM-DD`, local.
    pub day: String,
    pub name: String,
    pub note: String,
    pub workout_id: i64,
    /// `planned`, `done` or `skipped`. "Missed" is a `planned` one before today.
    pub status: String,
    /// The ride that did it; `None` when marked done by hand or not done.
    pub session_id: Option<i64>,
    pub seconds: u32,
}

#[derive(Debug, Serialize)]
pub struct RouteInfo {
    pub id: i64,
    pub name: String,
    pub length_m: f64,
    pub ascent_m: f64,
    /// `gpx`, `free_ride` or `saved`: see `SCHEMA_12`.
    pub kind: String,
    /// Rides on it that recorded something, as in the history.
    pub rides: i64,
    pub last_ridden_unix: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct WorkoutInfo {
    pub id: i64,
    pub name: String,
    pub seconds: u32,
}

#[derive(Debug, Serialize)]
pub struct Ridden {
    pub id: i64,
    pub start_unix: i64,
    pub route_name: String,
    pub route_id: Option<i64>,
    /// Names of the workouts started during the ride, in order, joined by ", ". Empty
    /// for none.
    pub workouts: String,
    /// Recorded seconds, so pauses do not count.
    pub seconds: i64,
    pub distance_m: f64,
    pub avg_power_w: f64,
    /// Neither finished nor exported: still running, or interrupted.
    pub recording: bool,
}

pub struct Store {
    db: Connection,
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let mut db = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        // Changing the journal mode ignores the busy timeout, so wait by hand.
        let deadline = Instant::now() + Duration::from_secs(5);
        while let Err(e) = db.query_row("PRAGMA journal_mode = WAL", [], |_| Ok(())) {
            if e.sqlite_error_code() != Some(ErrorCode::DatabaseBusy) || Instant::now() > deadline {
                return Err(e.into());
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let version = |db: &Connection| -> rusqlite::Result<i64> {
            db.query_row("PRAGMA user_version", [], |r| r.get(0))
        };
        // Only a migration takes the write lock, so opening never delays a recording.
        if version(&db)? < 12 {
            // Immediate, so two programs starting at once do not both migrate.
            let migration = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
            let found = version(&migration)?;
            if found < 1 {
                migration.execute_batch(SCHEMA_1)?;
            }
            if found < 2 {
                migration.execute_batch(SCHEMA_2)?;
            }
            if found < 3 {
                migration.execute_batch(SCHEMA_3)?;
            }
            if found < 4 {
                migration.execute_batch(SCHEMA_4)?;
            }
            if found < 5 {
                for (file_name, text) in BUILT_IN_WORKOUTS {
                    import_file(&migration, file_name, text)?;
                }
                migration.execute_batch("PRAGMA user_version = 5;")?;
            }
            if found < 6 {
                migration.execute_batch(SCHEMA_6)?;
            }
            if found < 7 {
                migration.execute_batch(SCHEMA_7)?;
            }
            if found < 8 {
                migration.execute_batch(SCHEMA_8)?;
            }
            if found < 9 {
                migration.execute_batch(SCHEMA_9)?;
            }
            if found < 10 {
                migration.execute_batch(SCHEMA_10)?;
            }
            if found < 11 {
                migration.execute_batch(SCHEMA_11)?;
            }
            if found < 12 {
                migration.execute_batch(SCHEMA_12)?;
            }
            migration.commit()?;
        }
        let found = version(&db)?;
        ensure!(
            found == 12,
            "{} has schema version {found}, newer than this program",
            path.display()
        );
        // Additive extension to v12. Earlier builds reject a newer user_version,
        // but can use the database unchanged when this extra table is present.
        db.execute_batch(
            "CREATE TABLE IF NOT EXISTS bike_reports (
                session_id INTEGER PRIMARY KEY REFERENCES sessions(id) ON DELETE CASCADE,
                summary TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS session_zones (
                session_id INTEGER PRIMARY KEY REFERENCES sessions(id),
                ftp REAL NOT NULL, z2 INTEGER NOT NULL, z3 INTEGER NOT NULL,
                z4 INTEGER NOT NULL, z5 INTEGER NOT NULL,
                circuit INTEGER NOT NULL DEFAULT 0
            )",
        )?;
        // Short: a busy database must not stall the ride loop, which retries.
        db.busy_timeout(Duration::from_millis(250))?;
        Ok(Self { db })
    }

    pub fn start(&self, s: &Session) -> Result<i64> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute(
            "INSERT INTO sessions (start_unix, status, route_name, rider_kg, bike_kg, cda, crr,
             difficulty, route_id, workout_id, free_ride)
             VALUES (?1, 'recording', ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                s.start_unix,
                s.route_name,
                s.profile.rider_kg,
                s.profile.bike_kg,
                s.profile.cda,
                s.profile.crr,
                s.profile.difficulty,
                s.route_id,
                s.workout_id,
                s.free_ride
            ],
        )?;
        let id = tx.last_insert_rowid();
        let [z2, z3, z4, z5] = s.profile.hr_zones_bpm;
        tx.execute(
            "INSERT INTO session_zones (session_id, ftp, z2, z3, z4, z5) VALUES (?, ?, ?, ?, ?, ?)",
            params![id, s.profile.ftp_w, z2, z3, z4, z5],
        )?;
        tx.commit()?;
        Ok(id)
    }

    /// A workout started during the ride.
    pub fn add_session_workout(&self, session: i64, workout: i64) -> Result<()> {
        self.db.execute(
            "INSERT INTO session_workouts (session_id, workout_id) VALUES (?1, ?2)",
            [session, workout],
        )?;
        Ok(())
    }

    /// Committed at once, so a killed process loses nothing already added.
    pub fn add_sample(&self, session: i64, s: &Sample) -> Result<()> {
        self.db
            .prepare_cached(
                "INSERT INTO session_samples (session_id, elapsed_s, distance_m, lat, lng,
                 altitude_m, grade_pct, speed_mps, power_w, cadence_rpm, hr_bpm,
                 target_power_w, lap)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            )?
            .execute(params![
                session,
                s.elapsed_s,
                s.distance_m,
                s.lat,
                s.lng,
                s.altitude_m,
                s.grade_pct,
                s.speed_mps,
                s.power_w,
                s.cadence_rpm,
                s.hr_bpm,
                s.target_power_w,
                s.lap
            ])?;
        Ok(())
    }

    fn samples(&self, session: i64) -> Result<Vec<Sample>> {
        let mut query = self.db.prepare(
            "SELECT elapsed_s, distance_m, lat, lng, altitude_m, grade_pct, speed_mps, power_w,
             cadence_rpm, hr_bpm, target_power_w, lap FROM session_samples
             WHERE session_id = ?1 ORDER BY elapsed_s",
        )?;
        let rows = query.query_map([session], |r| {
            Ok(Sample {
                elapsed_s: r.get(0)?,
                distance_m: r.get(1)?,
                lat: r.get(2)?,
                lng: r.get(3)?,
                altitude_m: r.get(4)?,
                grade_pct: r.get(5)?,
                speed_mps: r.get(6)?,
                power_w: r.get(7)?,
                cadence_rpm: r.get(8)?,
                hr_bpm: r.get(9)?,
                target_power_w: r.get(10)?,
                lap: r.get(11)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn finish(&self, session: i64) -> Result<()> {
        self.db.execute(
            "UPDATE sessions SET status = 'finished' WHERE id = ?1",
            [session],
        )?;
        Ok(())
    }

    /// Rides that recorded something, newest first.
    pub fn history(&self) -> Result<Vec<Ridden>> {
        let mut query = self.db.prepare(
            "SELECT s.id, s.start_unix, s.route_name, COUNT(*), MAX(p.distance_m),
             AVG(p.power_w), s.status != 'finished', s.route_id,
             COALESCE((SELECT GROUP_CONCAT(name, ', ') FROM
                (SELECT w.name FROM session_workouts sw JOIN workouts w ON w.id = sw.workout_id
                 WHERE sw.session_id = s.id ORDER BY sw.id)), '')
             FROM sessions s JOIN session_samples p ON p.session_id = s.id
             GROUP BY s.id ORDER BY s.id DESC",
        )?;
        let rows = query.query_map([], |r| {
            Ok(Ridden {
                id: r.get(0)?,
                start_unix: r.get(1)?,
                route_name: r.get(2)?,
                seconds: r.get(3)?,
                distance_m: r.get(4)?,
                avg_power_w: r.get(5)?,
                recording: r.get(6)?,
                route_id: r.get(7)?,
                workouts: r.get(8)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn start_unix(&self, session: i64) -> Result<i64> {
        Ok(self.db.query_row(
            "SELECT start_unix FROM sessions WHERE id = ?1",
            [session],
            |r| r.get(0),
        )?)
    }

    pub fn settings(&self) -> Result<Settings> {
        let row = self
            .db
            .query_row(
                "SELECT rider_kg, bike_kg, ftp_w, cda, crr, difficulty, trainer_name, hr_name,
                 hr_z2, hr_z3, hr_z4, hr_z5, esri_key, contact, home_name, home_lat, home_lng,
                 calendar_url IS NOT NULL, calendar_read_unix FROM profile WHERE id = 1",
                [],
                |r| {
                    Ok(Settings {
                        profile: Profile {
                            rider_kg: r.get(0)?,
                            bike_kg: r.get(1)?,
                            ftp_w: r.get(2)?,
                            cda: r.get(3)?,
                            crr: r.get(4)?,
                            difficulty: r.get(5)?,
                            hr_zones_bpm: [r.get(8)?, r.get(9)?, r.get(10)?, r.get(11)?],
                        },
                        trainer_name: r.get(6)?,
                        hr_name: r.get(7)?,
                        esri_key: r.get(12)?,
                        contact: r.get(13)?,
                        home: match (r.get(14)?, r.get(15)?, r.get(16)?) {
                            (Some(name), Some(lat), Some(lng)) => Some(Home { name, lat, lng }),
                            _ => None,
                        },
                        calendar_set: r.get(17)?,
                        calendar_read_unix: r.get(18)?,
                    })
                },
            )
            .optional()?;
        Ok(row.unwrap_or_default())
    }

    pub fn save_profile(&self, p: &Profile) -> Result<()> {
        p.validate()?;
        self.db.execute(
            "INSERT INTO profile (id, rider_kg, bike_kg, ftp_w, cda, crr, difficulty,
             hr_z2, hr_z3, hr_z4, hr_z5) VALUES (1, ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
             ON CONFLICT (id) DO UPDATE SET rider_kg = ?1, bike_kg = ?2, ftp_w = ?3, cda = ?4,
             crr = ?5, difficulty = ?6, hr_z2 = ?7, hr_z3 = ?8, hr_z4 = ?9, hr_z5 = ?10",
            params![
                p.rider_kg,
                p.bike_kg,
                p.ftp_w,
                p.cda,
                p.crr,
                p.difficulty,
                p.hr_zones_bpm[0],
                p.hr_zones_bpm[1],
                p.hr_zones_bpm[2],
                p.hr_zones_bpm[3]
            ],
        )?;
        Ok(())
    }

    /// `None` forgets the device.
    pub fn save_devices(&self, trainer: Option<&str>, heart_rate: Option<&str>) -> Result<()> {
        // The row may not exist yet.
        self.save_profile(&self.settings()?.profile)?;
        self.db.execute(
            "UPDATE profile SET trainer_name = ?1, hr_name = ?2 WHERE id = 1",
            params![trainer, heart_rate],
        )?;
        Ok(())
    }

    /// The rider's Esri key and contact. Blank forgets one.
    pub fn save_services(&self, esri_key: &str, contact: &str) -> Result<()> {
        let (esri_key, contact) = (esri_key.trim(), contact.trim());
        ensure!(
            esri_key.len() <= 2000
                && esri_key
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || "._-".contains(c)),
            "the Esri key may only hold letters, digits, '.', '_' and '-'"
        );
        // It goes into an HTTP header.
        ensure!(
            contact.len() <= 200 && contact.chars().all(|c| c == ' ' || c.is_ascii_graphic()),
            "the contact must be at most 200 plain characters"
        );
        let blank = |text: &str| (!text.is_empty()).then(|| text.to_string());
        // The row may not exist yet.
        self.save_profile(&self.settings()?.profile)?;
        self.db.execute(
            "UPDATE profile SET esri_key = ?1, contact = ?2 WHERE id = 1",
            params![blank(esri_key), contact],
        )?;
        Ok(())
    }

    /// The home place; `None` forgets it.
    pub fn save_home(&self, home: Option<&Home>) -> Result<()> {
        if let Some(h) = home {
            ensure!(
                (-90.0..=90.0).contains(&h.lat) && (-180.0..=180.0).contains(&h.lng),
                "the home place is not on the map"
            );
            ensure!(
                !h.name.trim().is_empty()
                    && h.name.len() <= 300
                    && !h.name.chars().any(char::is_control),
                "the home place needs a name of at most 300 plain characters"
            );
        }
        // The row may not exist yet.
        self.save_profile(&self.settings()?.profile)?;
        self.db.execute(
            "UPDATE profile SET home_name = ?1, home_lat = ?2, home_lng = ?3 WHERE id = 1",
            params![
                home.map(|h| h.name.trim()),
                home.map(|h| h.lat),
                home.map(|h| h.lng)
            ],
        )?;
        Ok(())
    }

    /// Checks and stores a GPX file. The same content is stored once.
    pub fn import_route(&self, name: &str, xml: &str) -> Result<i64> {
        ensure!(
            xml.len() as u64 <= MAX_FILE_BYTES,
            "the file is larger than 20 MB"
        );
        let route = parse_gpx(xml)?;
        let name = tidy(name, "route");
        let hash = sha256(xml);
        self.db.execute(
            "INSERT INTO routes (name, sha256, gpx, length_m, ascent_m)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (sha256) DO NOTHING",
            params![name, hash, xml, route.length_m(), route.ascent_m()],
        )?;
        Ok(self
            .db
            .query_row("SELECT id FROM routes WHERE sha256 = ?1", [hash], |r| {
                r.get(0)
            })?)
    }

    /// Newest first, with how often and when last each was ridden.
    pub fn routes(&self) -> Result<Vec<RouteInfo>> {
        let mut query = self.db.prepare(
            "SELECT r.id, r.name, r.length_m, r.ascent_m, r.kind, COUNT(s.id), MAX(s.start_unix)
             FROM routes r LEFT JOIN sessions s ON s.route_id = r.id
             AND EXISTS (SELECT 1 FROM session_samples p WHERE p.session_id = s.id)
             GROUP BY r.id ORDER BY r.id DESC",
        )?;
        let rows = query.query_map([], |r| {
            Ok(RouteInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                length_m: r.get(2)?,
                ascent_m: r.get(3)?,
                kind: r.get(4)?,
                rides: r.get(5)?,
                last_ridden_unix: r.get(6)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Keeps a free ride's road as a route of the rider's own, under a new name.
    pub fn keep_route(&self, id: i64, name: &str) -> Result<()> {
        let changed = self.db.execute(
            "UPDATE routes SET name = ?1, kind = 'saved' WHERE id = ?2 AND kind = 'free_ride'",
            params![tidy(name, "route"), id],
        )?;
        ensure!(changed == 1, "this is not a saved free ride");
        Ok(())
    }

    /// Rides keep their samples and route name, so only the link to the route goes.
    pub fn delete_route(&self, id: i64) -> Result<()> {
        let tx = self.db.unchecked_transaction()?;
        // Clearing `free_ride` too, or exporting the ride would save its road again.
        tx.execute(
            "UPDATE sessions SET route_id = NULL, free_ride = 0 WHERE route_id = ?1",
            [id],
        )?;
        ensure!(
            tx.execute("DELETE FROM routes WHERE id = ?1", [id])? == 1,
            "this route no longer exists"
        );
        tx.commit()?;
        Ok(())
    }

    /// Saves a free ride's road as a route named "Free ride" and the local start date and
    /// time, and links it to the session under that name. Does nothing for other rides, a road already saved, or one
    /// shorter than a route may be. Returns the route.
    pub fn keep_free_ride(&self, session: i64) -> Result<Option<i64>> {
        let (free, route, start_unix): (bool, Option<i64>, i64) = self.db.query_row(
            "SELECT free_ride, route_id, start_unix FROM sessions WHERE id = ?1",
            [session],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        if !free || route.is_some() {
            return Ok(route);
        }
        let samples = self.samples(session)?;
        let span = samples.last().map_or(0.0, |s| s.distance_m)
            - samples.first().map_or(0.0, |s| s.distance_m);
        if span < 100.0 {
            return Ok(None);
        }
        let name: String = self.db.query_row(
            "SELECT 'Free ride ' || strftime('%Y-%m-%d %H:%M', ?1, 'unixepoch', 'localtime')",
            [start_unix],
            |r| r.get(0),
        )?;
        let id = self.import_route(&name, &free_ride_gpx(&name, &samples))?;
        self.db.execute(
            "UPDATE routes SET kind = 'free_ride' WHERE id = ?1 AND kind = 'gpx'",
            [id],
        )?;
        self.db.execute(
            "UPDATE sessions SET route_id = ?1, route_name = ?2 WHERE id = ?3",
            params![id, name, session],
        )?;
        Ok(Some(id))
    }

    /// The route is processed again on every load, so tuning applies to old imports.
    pub fn route(&self, id: i64) -> Result<(String, Route)> {
        let (name, gpx): (String, String) =
            self.db
                .query_row("SELECT name, gpx FROM routes WHERE id = ?1", [id], |r| {
                    Ok((r.get(0)?, r.get(1)?))
                })?;
        Ok((name, parse_gpx(&gpx)?))
    }

    /// Checks and stores a `.zwo`, `.erg` or `.mrc` file. The same content is stored once.
    pub fn import_workout(&self, file_name: &str, text: &str) -> Result<i64> {
        import_file(&self.db, file_name, text)
    }

    pub fn workouts(&self) -> Result<Vec<WorkoutInfo>> {
        let mut query = self
            .db
            .prepare("SELECT id, name, seconds FROM workouts ORDER BY name COLLATE NOCASE, id")?;
        let rows = query.query_map([], |r| {
            Ok(WorkoutInfo {
                id: r.get(0)?,
                name: r.get(1)?,
                seconds: r.get(2)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// The source is read again on every load, like a route.
    pub fn workout(&self, id: i64) -> Result<Workout> {
        let (name, format, source): (String, String, String) = self.db.query_row(
            "SELECT name, format, source FROM workouts WHERE id = ?1",
            [id],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )?;
        let workout = workout::parse(&format, &name, &source)?;
        Ok(Workout { name, ..workout })
    }

    /// The local date, `YYYY-MM-DD`, as SQLite reads the time zone.
    pub fn today(&self) -> Result<String> {
        Ok(self
            .db
            .query_row("SELECT date('now', 'localtime')", [], |r| r.get(0))?)
    }

    /// The calendar's secret ICS address: `https://` with a host, at most 2000 plain
    /// characters. Blank forgets it and the entries still planned; done and skipped stay.
    /// Errors never repeat the address.
    pub fn save_calendar(&self, url: &str) -> Result<()> {
        let url = url.trim();
        if !url.is_empty() {
            ensure!(
                url.len() <= 2000 && url.chars().all(|c| c.is_ascii_graphic()),
                "the calendar address must be at most 2000 characters without spaces"
            );
            ensure!(
                calendar_host(url).is_some(),
                "the calendar address must start with https:// and a host name"
            );
        }
        // The row may not exist yet.
        self.save_profile(&self.settings()?.profile)?;
        let blank = url.is_empty();
        self.db.execute(
            "UPDATE profile SET calendar_url = ?1, calendar_read_unix = NULL WHERE id = 1",
            [(!blank).then_some(url)],
        )?;
        if blank {
            self.db
                .execute("DELETE FROM planned WHERE status = 'planned'", [])?;
        }
        Ok(())
    }

    /// Only for the one request to its host.
    pub fn calendar_url(&self) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT calendar_url FROM profile WHERE id = 1", [], |r| {
                r.get(0)
            })
            .optional()?
            .flatten())
    }

    /// Replaces the planned entries with the feed's, in one transaction, and returns what
    /// it read. Done and skipped entries stay as they are, whatever the feed says.
    pub fn apply_calendar(&self, feed: &Feed, now_unix: i64) -> Result<CalendarRead> {
        let tx = self.db.unchecked_transaction()?;
        tx.execute("DELETE FROM planned WHERE status = 'planned'", [])?;
        for event in &feed.events {
            let name = tidy(&event.title, "Workout");
            let workout = import_workout(&tx, "velocal", &name, &event.block)?;
            tx.execute(
                "INSERT INTO planned (uid, day, name, note, workout_id, status)
                 VALUES (?1, ?2, ?3, ?4, ?5, 'planned') ON CONFLICT (uid) DO NOTHING",
                params![
                    event.uid,
                    local_day(&tx, &event.start)?,
                    name,
                    event.note,
                    workout
                ],
            )?;
        }
        tx.execute(
            "UPDATE profile SET calendar_read_unix = ?1 WHERE id = 1",
            [now_unix],
        )?;
        let mut skipped = Vec::new();
        for (title, start, why) in &feed.bad {
            skipped.push(Skipped {
                day: start.as_ref().map(|s| local_day(&tx, s)).transpose()?,
                title: tidy(title, "Workout"),
                why: why.clone(),
            });
        }
        tx.commit()?;
        Ok(CalendarRead {
            workouts: feed.events.len(),
            skipped,
        })
    }

    /// The line for a feed that could not be read; nothing changes. `why` must not hold
    /// the address.
    pub fn calendar_failed(&self, why: &str) -> Result<String> {
        let read: Option<String> = self
            .db
            .query_row(
                "SELECT CAST(strftime('%d', calendar_read_unix, 'unixepoch', 'localtime') AS INTEGER)
                 || ' ' || strftime('%m %H:%M', calendar_read_unix, 'unixepoch', 'localtime')
                 FROM profile WHERE id = 1",
                [],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Ok(match read.as_deref().and_then(|r| r.split_once(' ')) {
            Some((day, rest)) => {
                let (month, time) = rest.split_once(' ').unwrap_or((rest, ""));
                let month = MONTHS[month.parse::<usize>().unwrap_or(1).clamp(1, 12) - 1];
                format!(
                    "Calendar not refreshed: {why}. Showing the plan read {day} {month} {time}."
                )
            }
            None => format!("Calendar not refreshed: {why}."),
        })
    }

    /// Entries from `from` to `to`, both `YYYY-MM-DD` and included, by day, then name.
    pub fn planned(&self, from: &str, to: &str) -> Result<Vec<Planned>> {
        let mut query = self.db.prepare(
            "SELECT p.id, p.day, p.name, p.note, p.workout_id, p.status, p.session_id, w.seconds
             FROM planned p JOIN workouts w ON w.id = p.workout_id
             WHERE p.day BETWEEN ?1 AND ?2 ORDER BY p.day, p.name COLLATE NOCASE, p.id",
        )?;
        let rows = query.query_map([from, to], |r| {
            Ok(Planned {
                id: r.get(0)?,
                day: r.get(1)?,
                name: r.get(2)?,
                note: r.get(3)?,
                workout_id: r.get(4)?,
                status: r.get(5)?,
                session_id: r.get(6)?,
                seconds: r.get(7)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// By hand: Skip, Done without a ride, or Undo back to planned.
    pub fn set_planned(&self, id: i64, status: &str) -> Result<()> {
        ensure!(
            matches!(status, "planned" | "done" | "skipped"),
            "an entry is planned, done or skipped"
        );
        let changed = self.db.execute(
            "UPDATE planned SET status = ?1, session_id = NULL WHERE id = ?2",
            params![status, id],
        )?;
        ensure!(changed == 1, "no such planned workout");
        Ok(())
    }

    /// A workout ridden to its end marks the planned entry of that workout nearest `day`,
    /// at most 3 days away, the earlier on a tie. Returns the entry, if any.
    pub fn complete_planned(
        &self,
        session: i64,
        workout_id: i64,
        day: &str,
    ) -> Result<Option<i64>> {
        let entry: Option<i64> = self
            .db
            .query_row(
                "SELECT id FROM planned WHERE status = 'planned' AND workout_id = ?1
                 AND abs(julianday(day) - julianday(?2)) <= 3
                 ORDER BY abs(julianday(day) - julianday(?2)), day LIMIT 1",
                params![workout_id, day],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(id) = entry {
            self.db.execute(
                "UPDATE planned SET status = 'done', session_id = ?1 WHERE id = ?2",
                [session, id],
            )?;
        }
        Ok(entry)
    }

    /// Rides never exported that have something to export: (session, start time).
    /// A ride still running looks the same: take the control lock first.
    pub fn unfinished(&self) -> Result<Vec<(i64, i64)>> {
        let mut query = self.db.prepare(
            "SELECT id, start_unix FROM sessions WHERE status != 'finished'
             AND EXISTS (SELECT 1 FROM session_samples WHERE session_id = id) ORDER BY id",
        )?;
        let rows = query.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Writes the FIT file, then marks the session finished. Never overwrites a file.
    pub fn export(&self, session: i64, path: &Path) -> Result<()> {
        let start_unix = self.start_unix(session)?;
        let samples = self.samples(session)?;
        ensure!(!samples.is_empty(), "nothing was recorded");
        write_new(path, &fit::encode(start_unix, &samples)?)
            .with_context(|| format!("write {}", path.display()))?;
        self.finish(session)
    }
}

/// `Store::import_workout`, also run inside the migration that adds the built-in workouts.
/// The format is the file's extension.
fn import_file(db: &Connection, file_name: &str, text: &str) -> Result<i64> {
    let (stem, format) = file_name.rsplit_once('.').unwrap_or((file_name, ""));
    import_workout(db, &format.to_ascii_lowercase(), stem, text)
}

/// Checks and stores a workout of `format`. The same content is stored once.
fn import_workout(db: &Connection, format: &str, name: &str, text: &str) -> Result<i64> {
    let workout = workout::parse(format, name, text)?;
    let hash = sha256(text);
    db.execute(
        "INSERT INTO workouts (name, sha256, format, source, seconds)
         VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT (sha256) DO NOTHING",
        params![
            tidy(&workout.name, "workout"),
            hash,
            format,
            text,
            workout.seconds()
        ],
    )?;
    Ok(
        db.query_row("SELECT id FROM workouts WHERE sha256 = ?1", [hash], |r| {
            r.get(0)
        })?,
    )
}

const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// The host of an `https://` address with a host and no user part, the only part of a
/// calendar address that errors may name.
pub fn calendar_host(url: &str) -> Option<&str> {
    let rest = url.strip_prefix("https://")?;
    let host = &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())];
    let name = host.split(':').next().unwrap_or("");
    (!name.is_empty() && !host.contains('@')).then_some(host)
}

/// The local `YYYY-MM-DD` of a calendar start; a UTC time through SQLite's time zone.
fn local_day(db: &Connection, start: &Start) -> Result<String> {
    Ok(match start {
        Start::Day(day) => day.clone(),
        Start::Utc(time) => db.query_row("SELECT date(?1, 'localtime')", [time], |r| r.get(0))?,
    })
}

/// A ridden free-ride road as GPX, with the notices of its data sources. Samples
/// without a position are left out.
fn free_ride_gpx(name: &str, samples: &[Sample]) -> String {
    route_gpx(
        name,
        samples
            .iter()
            .filter_map(|s| Some((s.lat?, s.lng?, s.altitude_m?))),
    )
}

/// Road geometry and attribution for free rides and planned routes.
pub fn route_gpx(name: &str, points: impl Iterator<Item = (f64, f64, f64)>) -> String {
    let name = name
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let points: String = points
        .map(|(lat, lng, ele)| {
            format!("<trkpt lat=\"{lat:.7}\" lon=\"{lng:.7}\"><ele>{ele:.1}</ele></trkpt>\n")
        })
        .collect();
    format!(
        "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n\
         <gpx version=\"1.1\" creator=\"velocal-trainer\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n\
         <metadata><name>{name}</name><desc>{OSM_NOTICE}. {ELEVATION_NOTICE}.</desc>\
         <copyright author=\"OpenStreetMap contributors\"><license>https://www.openstreetmap.org/copyright</license></copyright>\
         </metadata>\n<trk><name>{name}</name><trkseg>\n{points}</trkseg></trk>\n</gpx>\n"
    )
}

fn tidy(name: &str, fallback: &str) -> String {
    let name: String = name.chars().filter(|c| !c.is_control()).take(100).collect();
    match name.trim() {
        "" => fallback.into(),
        name => name.into(),
    }
}

fn sha256(text: &str) -> String {
    Sha256::digest(text.as_bytes())
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The file appears complete or not at all.
fn write_new(path: &Path, bytes: &[u8]) -> Result<()> {
    // Already written, by a run that was killed before marking the session.
    if fs::read(path).is_ok_and(|old| old == bytes) {
        return Ok(());
    }
    let temp = path.with_extension("fit.tmp");
    let written = (|| {
        let mut file = File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        // Unlike `rename`, linking fails if the target exists.
        fs::hard_link(&temp, path)
    })();
    let _ = fs::remove_file(&temp);
    Ok(written?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustyfit::Decoder;
    use rustyfit::profile::{mesgdef, typedef};

    /// An empty folder for one test.
    fn folder(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vt-{}-{name}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn sample(elapsed_s: u32, metres: f64) -> Sample {
        Sample {
            elapsed_s,
            distance_m: metres,
            lat: Some(47.0),
            lng: Some(-8.5),
            // Up 1 m for the first 100 m, then down.
            altitude_m: Some(400.0 + metres.min(100.0) / 10.0 - (metres - 100.0).max(0.0) / 20.0),
            grade_pct: 1.0,
            speed_mps: 8.0,
            power_w: if elapsed_s < 10 { 100 } else { 300 },
            cadence_rpm: Some(90.0),
            hr_bpm: (elapsed_s == 1).then_some(140),
            target_power_w: None,
            lap: 0,
        }
    }

    /// The Unix time of a local date and time, as SQLite reads it in the test's time zone.
    fn local(text: &str) -> i64 {
        Connection::open_in_memory()
            .unwrap()
            .query_row(
                "SELECT CAST(strftime('%s', ?1, 'utc') AS INTEGER)",
                [text],
                |r| r.get(0),
            )
            .unwrap()
    }

    fn session(store: &Store, seconds: impl IntoIterator<Item = u32>) -> i64 {
        let id = store
            .start(&Session {
                start_unix: 1_790_000_000,
                route_name: "test",
                route_id: None,
                workout_id: None,
                free_ride: false,
                profile: Profile::default(),
            })
            .unwrap();
        for (i, second) in seconds.into_iter().enumerate() {
            store
                .add_sample(id, &sample(second, i as f64 * 8.0))
                .unwrap();
        }
        id
    }

    #[test]
    fn export_has_the_ride_and_leaves_out_the_pause() {
        let dir = folder("export");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        // 20 samples with a 60 s pause in the middle.
        let id = session(&store, (0..10).chain(70..80));
        let path = dir.join("ride.fit");
        store.export(id, &path).unwrap();

        let bytes = fs::read(&path).unwrap();
        let fit = Decoder::new()
            .decode(&mut embedded_io_adapters::std::FromStd::new(
                std::io::Cursor::new(bytes),
            ))
            .unwrap()
            .unwrap();
        let of = |num| fit.messages.iter().filter(move |m| m.num == num);
        let s = mesgdef::Session::from(of(typedef::MesgNum::SESSION).next().unwrap());
        assert_eq!(s.sport, typedef::Sport::CYCLING);
        assert_eq!(s.sub_sport, typedef::SubSport::VIRTUAL_ACTIVITY);
        assert_eq!(s.total_distance, 152 * 100);
        assert_eq!(s.total_ascent, 10);
        assert_eq!((s.avg_power, s.max_power), (200, 300));
        assert_eq!(s.total_elapsed_time, 79_000);
        assert_eq!(s.total_timer_time, 18_000);
        assert_eq!(of(typedef::MesgNum::LAP).count(), 1);

        let records: Vec<_> = of(typedef::MesgNum::RECORD)
            .map(mesgdef::Record::from)
            .collect();
        assert_eq!(records.len(), 20);
        assert_eq!(
            records[0].position_lat,
            (47.0 * 2f64.powi(31) / 180.0) as i32
        );
        assert_eq!(records[0].altitude, (400 + 500) * 5);
        assert_eq!(records[19].distance, 152 * 100);
        assert_eq!(records[19].speed, 8000);
        assert_eq!((records[19].power, records[19].cadence), (300, 90));
        assert_eq!(records[1].heart_rate, 140);
        assert_eq!(records[0].heart_rate, u8::MAX); // "not present"

        let events: Vec<_> = of(typedef::MesgNum::EVENT)
            .map(mesgdef::Event::from)
            .map(|e| e.event_type)
            .collect();
        use typedef::EventType as Type;
        assert_eq!(
            events,
            [Type::START, Type::STOP_ALL, Type::START, Type::STOP_ALL]
        );

        assert_eq!(
            describe(path.to_str().unwrap()).unwrap(),
            "manufacturer=development sport=cycling sub_sport=virtual_activity distance_m=152 timer_s=18 laps=1 records=20"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_unfinished_ride_survives_reopening() {
        let dir = folder("recover");
        let db = dir.join("rides.db");
        let id = {
            let store = Store::open(&db).unwrap();
            session(&store, []); // nothing recorded: not worth exporting
            // Dropped without export, as after a kill.
            session(&store, 0..30)
        };
        let store = Store::open(&db).unwrap();
        assert_eq!(store.unfinished().unwrap(), [(id, 1_790_000_000)]);
        assert_eq!(store.samples(id).unwrap().len(), 30);
        assert_eq!(store.samples(id).unwrap()[1], sample(1, 8.0));
        store.export(id, &dir.join("ride.fit")).unwrap();
        assert!(store.unfinished().unwrap().is_empty());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn never_overwrites_and_a_failure_can_be_retried() {
        let dir = folder("overwrite");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let id = session(&store, 0..5);
        let path = dir.join("ride.fit");

        fs::write(&path, "someone else's").unwrap();
        assert!(store.export(id, &path).is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "someone else's");
        assert_eq!(store.unfinished().unwrap().len(), 1);

        assert!(store.export(id, &dir.join("missing/ride.fit")).is_err());
        assert_eq!(store.unfinished().unwrap().len(), 1);

        // A leftover from a kill during an export does not get in the way.
        fs::remove_file(&path).unwrap();
        fs::write(path.with_extension("fit.tmp"), "half").unwrap();
        store.export(id, &path).unwrap();
        assert!(!path.with_extension("fit.tmp").exists());
        // Exporting the same ride again is fine.
        store.export(id, &path).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    const GPX: &str = r#"<gpx><trk><trkseg>
        <trkpt lat="47.000" lon="8"><ele>400</ele></trkpt>
        <trkpt lat="47.005" lon="8"><ele>420</ele></trkpt>
        </trkseg></trk></gpx>"#;

    #[test]
    fn many_may_open_a_new_database_at_once() {
        for round in 0..20 {
            let dir = folder(&format!("race-{round}"));
            let path = dir.join("rides.db");
            std::thread::scope(|scope| {
                for _ in 0..8 {
                    scope.spawn(|| Store::open(&path).unwrap().history().unwrap());
                }
            });
            fs::remove_dir_all(dir).unwrap();
        }
    }

    #[test]
    fn version_1_is_migrated_and_keeps_its_rides() {
        let dir = folder("migrate");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(SCHEMA_1).unwrap();
            db.execute_batch(
                "INSERT INTO sessions VALUES (1, 100, 'recording', 'old', 75, 8, 0.32, 0.004, 0.5);
                 INSERT INTO session_samples (session_id, elapsed_s, distance_m, lat, lng,
                 altitude_m, grade_pct, speed_mps, power_w) VALUES (1, 0, 5, 1, 1, 1, 0, 3, 150);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let history = store.history().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!(history[0].route_name, "old");
        assert!(history[0].recording);
        store.finish(1).unwrap();
        assert!(!store.history().unwrap()[0].recording);
        // Opening again does nothing.
        drop(store);
        assert_eq!(Store::open(&path).unwrap().history().unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn version_2_keeps_the_profile_and_devices() {
        let dir = folder("migrate-2");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            db.execute_batch(SCHEMA_1).unwrap();
            db.execute_batch(SCHEMA_2).unwrap();
            db.execute_batch(
                "INSERT INTO profile VALUES (1, 82, 9, 260, 0.3, 0.005, 0.7, 'KICKR', 'strap');
                 INSERT INTO routes VALUES (1, 'home', 'hash', '<gpx/>', 1000, 10);
                 INSERT INTO sessions VALUES
                 (1, 100, 'finished', 'home', 82, 9, 0.3, 0.005, 0.7, 1);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let settings = store.settings().unwrap();
        assert_eq!(settings.profile.ftp_w, 260.0);
        assert_eq!(settings.profile.hr_zones_bpm, [115, 135, 150, 165]);
        assert_eq!(settings.hr_name.as_deref(), Some("strap"));
        assert_eq!(store.routes().unwrap()[0].name, "home");
        assert_eq!(store.start_unix(1).unwrap(), 100);
        let zones = Profile {
            hr_zones_bpm: [120, 140, 155, 170],
            ..settings.profile
        };
        store.save_profile(&zones).unwrap();
        assert_eq!(store.settings().unwrap().profile, zones);
        assert_eq!(
            store.settings().unwrap().trainer_name.as_deref(),
            Some("KICKR")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_workout_exports_one_lap_per_block_and_no_positions() {
        let dir = folder("laps");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let id = session(&store, []);
        // Three blocks of 10, 5 and 5 s with a 30 s pause inside the second.
        for (i, second) in (0..13).chain(43..50).enumerate() {
            let lap = [10, 15].iter().filter(|&&from| i >= from).count() as u32;
            let sample = Sample {
                elapsed_s: second,
                distance_m: i as f64 * 5.0,
                lat: None,
                lng: None,
                altitude_m: None,
                power_w: [100, 300, 200][lap as usize],
                target_power_w: Some(250),
                lap,
                ..sample(second, 0.0)
            };
            store.add_sample(id, &sample).unwrap();
        }
        assert_eq!(store.samples(id).unwrap()[12].lap, 1);
        assert_eq!(store.samples(id).unwrap()[12].target_power_w, Some(250));
        let path = dir.join("workout.fit");
        store.export(id, &path).unwrap();

        let bytes = fs::read(&path).unwrap();
        let fit = Decoder::new()
            .decode(&mut embedded_io_adapters::std::FromStd::new(
                std::io::Cursor::new(bytes),
            ))
            .unwrap()
            .unwrap();
        let of = |num| fit.messages.iter().filter(move |m| m.num == num);
        let laps: Vec<_> = of(typedef::MesgNum::LAP).map(mesgdef::Lap::from).collect();
        let of_lap = |f: fn(&mesgdef::Lap) -> u32| laps.iter().map(f).collect::<Vec<_>>();
        assert_eq!(of_lap(|l| l.message_index.0.into()), [0, 1, 2]);
        assert_eq!(of_lap(|l| l.total_elapsed_time), [9_000, 35_000, 5_000]);
        // The pause is not in any lap's time.
        assert_eq!(of_lap(|l| l.total_timer_time), [9_000, 4_000, 5_000]);
        assert_eq!(of_lap(|l| l.total_distance), [4_500, 2_500, 2_500]);
        assert_eq!(of_lap(|l| l.avg_power.into()), [100, 300, 200]);
        assert_eq!(of_lap(|l| l.max_power.into()), [100, 300, 200]);
        let s = mesgdef::Session::from(of(typedef::MesgNum::SESSION).next().unwrap());
        assert_eq!((s.num_laps, s.total_timer_time), (3, 18_000));
        let record = mesgdef::Record::from(of(typedef::MesgNum::RECORD).next().unwrap());
        assert_eq!(
            (record.position_lat, record.position_long, record.altitude),
            (i32::MAX, i32::MAX, u16::MAX) // "not present"
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn version_3_is_migrated_and_keeps_its_rides() {
        let dir = folder("migrate-3");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            for schema in [SCHEMA_1, SCHEMA_2, SCHEMA_3] {
                db.execute_batch(schema).unwrap();
            }
            db.execute_batch(
                "INSERT INTO sessions VALUES (1, 100, 'finished', 'old', 75, 8, 0.32, 0.004, 0.5, NULL);
                 INSERT INTO session_samples (session_id, elapsed_s, distance_m, lat, lng,
                 altitude_m, grade_pct, speed_mps, power_w) VALUES (1, 0, 5, 1, 2, 3, 0, 3, 150);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert_eq!(store.history().unwrap()[0].route_name, "old");
        let kept = store.samples(1).unwrap()[0];
        assert_eq!(
            (kept.lat, kept.lap, kept.target_power_w),
            (Some(1.0), 0, None)
        );
        assert_eq!(store.workouts().unwrap().len(), 4);
        store.export(1, &dir.join("old.fit")).unwrap();
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn workouts_are_stored_once_and_bad_files_not_at_all() {
        let dir = folder("workouts");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let zwo = r#"<workout_file><name> Sweet\u{7}spot </name><workout>
            <SteadyState Duration="60" Power="0.9"/></workout></workout_file>"#;
        let id = store.import_workout("file.ZWO", zwo).unwrap();
        assert_eq!(store.import_workout("again.zwo", zwo).unwrap(), id);
        let erg = "[COURSE HEADER]\nMINUTES WATTS\n[COURSE DATA]\n0 100\n2 100\n";
        let other = store.import_workout("two minutes.erg", erg).unwrap();
        let listed: Vec<_> = store
            .workouts()
            .unwrap()
            .into_iter()
            .map(|w| (w.id, w.name, w.seconds))
            .collect();
        // Next to the four built-in ones.
        assert_eq!(listed.len(), 6);
        assert!(listed.contains(&(other, "two minutes".into(), 120)));
        assert_eq!(store.workout(other).unwrap().name, "two minutes");
        assert_eq!(store.workout(id).unwrap().seconds(), 60);

        assert!(store.import_workout("bad.zwo", "<gpx/>").is_err());
        assert!(store.import_workout("no extension", erg).is_err());
        assert_eq!(store.workouts().unwrap().len(), 6);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn built_in_workouts_are_there_once_from_the_start() {
        let dir = folder("built-in");
        let path = dir.join("rides.db");
        let listed = |store: &Store| -> Vec<(String, u32)> {
            let workouts = store.workouts().unwrap();
            workouts.into_iter().map(|w| (w.name, w.seconds)).collect()
        };
        let store = Store::open(&path).unwrap();
        assert_eq!(
            listed(&store),
            [
                ("Easy spin".into(), 1800),
                ("Endurance".into(), 3600),
                ("Sweet spot 3 x 10 min".into(), 3600),
                ("VO2 max 5 x 3 min".into(), 3000),
            ]
        );
        for info in store.workouts().unwrap() {
            let workout = store.workout(info.id).unwrap();
            // Relative to FTP, so every rider gets their own watts.
            assert!(
                workout
                    .blocks
                    .iter()
                    .all(|b| matches!(b.load, workout::Load::Ftp(..)))
            );
        }
        let (_, text) = BUILT_IN_WORKOUTS[0];
        assert_eq!(store.import_workout("mine.zwo", text).unwrap(), 1);
        drop(store);
        assert_eq!(listed(&Store::open(&path).unwrap()).len(), 4);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn version_4_gains_the_built_in_workouts_and_keeps_its_own() {
        let dir = folder("migrate-4");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            for schema in [SCHEMA_1, SCHEMA_2, SCHEMA_3, SCHEMA_4] {
                db.execute_batch(schema).unwrap();
            }
            db.execute(
                "INSERT INTO workouts VALUES (1, 'mine', 'x', 'erg', ?1, 120)",
                ["[COURSE HEADER]\nMINUTES WATTS\n[COURSE DATA]\n0 100\n2 100\n"],
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let names: Vec<String> = store
            .workouts()
            .unwrap()
            .into_iter()
            .map(|w| w.name)
            .collect();
        assert_eq!(names.len(), 5);
        assert!(names.contains(&"mine".into()) && names.contains(&"Endurance".into()));
        assert_eq!(store.workout(1).unwrap().seconds(), 120);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn routes_are_stored_once_and_bad_files_not_at_all() {
        let dir = folder("routes");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let name = format!("climb\n\u{7}{}", "x".repeat(200));
        let id = store.import_route(&name, GPX).unwrap();
        assert_eq!(store.import_route("again", GPX).unwrap(), id);
        let routes = store.routes().unwrap();
        assert_eq!(routes.len(), 1);
        assert!(routes[0].name.starts_with("climbx") && routes[0].name.len() == 100);
        assert!((store.route(id).unwrap().1.length_m() - routes[0].length_m).abs() < 0.1);

        assert!(store.import_route("bad", "<gpx/>").is_err());
        let huge = " ".repeat(MAX_FILE_BYTES as usize + 1);
        let error = store.import_route("huge", &huge).unwrap_err();
        assert!(error.to_string().contains("20 MB"));
        assert_eq!(store.routes().unwrap().len(), 1);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn profile_and_devices_are_kept_and_validated() {
        let dir = folder("profile");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        assert_eq!(store.settings().unwrap().profile, Profile::default());
        store.save_devices(Some("KICKR"), None).unwrap();
        let heavy = Profile {
            rider_kg: 90.0,
            ..Profile::default()
        };
        store.save_profile(&heavy).unwrap();
        let bad = Profile {
            rider_kg: f64::NAN,
            ..heavy
        };
        assert!(store.save_profile(&bad).is_err());
        let settings = store.settings().unwrap();
        assert_eq!(settings.profile, heavy);
        assert_eq!(settings.trainer_name.as_deref(), Some("KICKR"));
        assert_eq!(settings.hr_name, None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_esri_key_and_contact_round_trip_and_are_checked() {
        let dir = folder("services");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let fresh = store.settings().unwrap();
        assert_eq!(
            (fresh.esri_key, fresh.contact.as_str()),
            (None, DEFAULT_CONTACT)
        );
        store
            .save_services(" AAPT85f_Oq-y.Z ", "https://example.org/rider")
            .unwrap();
        store.save_profile(&Profile::default()).unwrap();
        let settings = store.settings().unwrap();
        assert_eq!(settings.esri_key.as_deref(), Some("AAPT85f_Oq-y.Z"));
        assert_eq!(settings.contact, "https://example.org/rider");
        assert!(store.save_services("a key", "").is_err());
        assert!(store.save_services("", "line\r\nbreak").is_err());
        assert_eq!(
            store.settings().unwrap().esri_key.as_deref(),
            Some("AAPT85f_Oq-y.Z")
        );
        store.save_services("", "").unwrap();
        let settings = store.settings().unwrap();
        assert_eq!((settings.esri_key, settings.contact.as_str()), (None, ""));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_home_place_round_trips_and_is_checked() {
        let dir = folder("home");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        assert_eq!(store.settings().unwrap().home, None);
        let home = Home {
            name: " Bremen ".into(),
            lat: 53.14,
            lng: 8.21,
        };
        store.save_home(Some(&home)).unwrap();
        // Saving the profile or the services leaves it alone.
        store.save_profile(&Profile::default()).unwrap();
        store.save_services("", "").unwrap();
        let kept = Home {
            name: "Bremen".into(),
            ..home.clone()
        };
        assert_eq!(store.settings().unwrap().home, Some(kept.clone()));
        for bad in [
            Home {
                lat: 90.5,
                ..home.clone()
            },
            Home {
                lng: f64::NAN,
                ..home.clone()
            },
            Home {
                name: "  ".into(),
                ..home.clone()
            },
            Home {
                name: "a\nb".into(),
                ..home.clone()
            },
            Home {
                name: "x".repeat(301),
                ..home.clone()
            },
        ] {
            assert!(store.save_home(Some(&bad)).is_err());
        }
        assert_eq!(store.settings().unwrap().home, Some(kept));
        store.save_home(None).unwrap();
        assert_eq!(store.settings().unwrap().home, None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_version_7_database_opens_with_no_home_and_keeps_its_profile() {
        let dir = folder("migrate-7");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            for schema in [SCHEMA_1, SCHEMA_2, SCHEMA_3, SCHEMA_4, SCHEMA_6, SCHEMA_7] {
                db.execute_batch(schema).unwrap();
            }
            db.execute_batch(
                "INSERT INTO profile (id, rider_kg, bike_kg, ftp_w, cda, crr, difficulty)
                 VALUES (1, 88, 8, 200, 0.32, 0.004, 1);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let settings = store.settings().unwrap();
        assert_eq!((settings.profile.rider_kg, settings.home), (88.0, None));
        store
            .save_home(Some(&Home {
                name: "Bremen".into(),
                lat: 53.08,
                lng: 8.8,
            }))
            .unwrap();
        assert!(store.settings().unwrap().home.is_some());
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_version_8_database_opens_and_reads_as_before() {
        let dir = folder("migrate-8");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            for schema in [
                SCHEMA_1, SCHEMA_2, SCHEMA_3, SCHEMA_4, SCHEMA_6, SCHEMA_7, SCHEMA_8,
            ] {
                db.execute_batch(schema).unwrap();
            }
            db.execute_batch(
                "INSERT INTO sessions (id, start_unix, status, route_name, rider_kg, bike_kg,
                 cda, crr, difficulty) VALUES (1, 100, 'finished', 'old', 75, 8, 0.32, 0.004, 1);
                 INSERT INTO session_samples (session_id, elapsed_s, distance_m, speed_mps,
                 power_w) VALUES (1, 0, 5, 3, 150);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let history = store.history().unwrap();
        assert_eq!(
            (history[0].route_name.as_str(), history[0].workouts.as_str()),
            ("old", "")
        );
        assert_eq!((history[0].seconds, history[0].avg_power_w), (1, 150.0));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn history_names_the_workouts_started_during_a_ride_in_order() {
        let dir = folder("session-workouts");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let with_none = session(&store, 0..5);
        let with_two = session(&store, 0..5);
        let ids: Vec<(String, i64)> = store
            .workouts()
            .unwrap()
            .into_iter()
            .map(|w| (w.name, w.id))
            .collect();
        let id = |name: &str| ids.iter().find(|(n, _)| n == name).unwrap().1;
        // Started in this order, once each, with the same workout able to repeat.
        for name in [
            "Sweet spot 3 x 10 min",
            "Easy spin",
            "Sweet spot 3 x 10 min",
        ] {
            store.add_session_workout(with_two, id(name)).unwrap();
        }
        let history = store.history().unwrap();
        let of = |session| history.iter().find(|r| r.id == session).unwrap();
        assert_eq!(of(with_none).workouts, "");
        assert_eq!(
            of(with_two).workouts,
            "Sweet spot 3 x 10 min, Easy spin, Sweet spot 3 x 10 min"
        );
        // Samples are counted once, whatever the workouts.
        assert_eq!(of(with_two).seconds, 5);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn laps_with_gaps_in_their_numbers_export_as_runs() {
        let dir = folder("lap-gaps");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let id = session(&store, []);
        // Laps 0, 1, 2, 4, 5 of 4 s each: lap 3 was skipped by ending a workout.
        for (i, lap) in [0, 1, 2, 4, 5].into_iter().enumerate() {
            for j in 0..4 {
                let second = (i * 4 + j) as u32;
                let sample = Sample {
                    lap,
                    power_w: 100 * (i as u16 + 1),
                    ..sample(second, f64::from(second) * 5.0)
                };
                store.add_sample(id, &sample).unwrap();
            }
        }
        let path = dir.join("gaps.fit");
        store.export(id, &path).unwrap();
        let fit = Decoder::new()
            .decode(&mut embedded_io_adapters::std::FromStd::new(
                std::io::Cursor::new(fs::read(&path).unwrap()),
            ))
            .unwrap()
            .unwrap();
        let of = |num| fit.messages.iter().filter(move |m| m.num == num);
        let laps: Vec<_> = of(typedef::MesgNum::LAP).map(mesgdef::Lap::from).collect();
        let of_lap = |f: fn(&mesgdef::Lap) -> u32| laps.iter().map(f).collect::<Vec<_>>();
        // Indices count runs, not lap values.
        assert_eq!(of_lap(|l| l.message_index.0.into()), [0, 1, 2, 3, 4]);
        assert_eq!(of_lap(|l| l.avg_power.into()), [100, 200, 300, 400, 500]);
        assert_eq!(
            of_lap(|l| l.total_timer_time),
            [3_000, 4_000, 4_000, 4_000, 4_000]
        );
        let s = mesgdef::Session::from(of(typedef::MesgNum::SESSION).next().unwrap());
        assert_eq!((s.num_laps, s.total_timer_time), (5, 19_000));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_free_ride_is_saved_as_a_route_with_the_notices_once() {
        let dir = folder("free-ride");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let start = |free_ride| {
            store
                .start(&Session {
                    // Just after local midnight: a UTC date would be the day before east of UTC.
                    start_unix: local("2026-12-12 00:10"),
                    route_name: "Free ride",
                    route_id: None,
                    workout_id: None,
                    free_ride,
                    profile: Profile::default(),
                })
                .unwrap()
        };
        let (free, other, short) = (start(true), start(false), start(true));
        for second in 0..40 {
            let s = Sample {
                lat: Some(47.0 + f64::from(second) * 10.0 / 111_194.93),
                ..sample(second, f64::from(second) * 10.0)
            };
            store.add_sample(free, &s).unwrap();
            store.add_sample(other, &s).unwrap();
        }
        store.add_sample(short, &sample(0, 0.0)).unwrap();
        let id = store.keep_free_ride(free).unwrap().unwrap();
        assert_eq!(store.keep_free_ride(free).unwrap(), Some(id));
        assert_eq!(store.keep_free_ride(other).unwrap(), None);
        assert_eq!(store.keep_free_ride(short).unwrap(), None);
        let (name, route) = store.route(id).unwrap();
        assert_eq!(name, "Free ride 2026-12-12 00:10");
        let ridden = store.history().unwrap();
        let ridden = ridden.iter().find(|r| r.id == free).unwrap();
        assert_eq!(ridden.route_name, name);
        assert!((route.length_m() - 390.0).abs() < 1.0);
        let gpx: String = store
            .db
            .query_row("SELECT gpx FROM routes WHERE id = ?1", [id], |r| r.get(0))
            .unwrap();
        assert!(gpx.contains(OSM_NOTICE) && gpx.contains("mapterhorn.com/attribution"));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn two_free_rides_on_one_day_are_named_by_their_start_times() {
        let dir = folder("free-ride-times");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let ride = |at: &str| {
            let id = store
                .start(&Session {
                    start_unix: local(at),
                    route_name: "Free ride",
                    route_id: None,
                    workout_id: None,
                    free_ride: true,
                    profile: Profile::default(),
                })
                .unwrap();
            for second in 0..40 {
                let s = Sample {
                    lat: Some(47.0 + f64::from(second) * 10.0 / 111_194.93),
                    ..sample(second, f64::from(second) * 10.0)
                };
                store.add_sample(id, &s).unwrap();
            }
            store.keep_free_ride(id).unwrap().unwrap()
        };
        let (first, second) = (ride("2026-12-15 09:05"), ride("2026-12-15 17:20"));
        let names: Vec<_> = store
            .routes()
            .unwrap()
            .into_iter()
            .map(|r| (r.id, r.name))
            .collect();
        assert_eq!(
            names,
            [
                (second, "Free ride 2026-12-15 17:20".to_string()),
                (first, "Free ride 2026-12-15 09:05".to_string())
            ]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn routes_list_newest_first() {
        let dir = folder("routes-order");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        for (name, ele) in [("B", 400), ("A", 410), ("C", 420)] {
            store
                .import_route(name, &GPX.replace("<ele>400", &format!("<ele>{ele}")))
                .unwrap();
        }
        let names: Vec<_> = store
            .routes()
            .unwrap()
            .into_iter()
            .map(|r| r.name)
            .collect();
        assert_eq!(names, ["C", "A", "B"]);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_version_9_database_renames_old_free_rides_but_not_imported_gpx() {
        let dir = folder("migrate-9");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            for schema in [
                SCHEMA_1, SCHEMA_2, SCHEMA_3, SCHEMA_4, SCHEMA_6, SCHEMA_7, SCHEMA_8, SCHEMA_9,
            ] {
                db.execute_batch(schema).unwrap();
            }
            db.execute_batch(
                "INSERT INTO routes (id, name, sha256, gpx, length_m, ascent_m) VALUES
                 (1, 'Free ride 2026-12-12', 'a', '', 1, 0),
                 (2, 'Free ride 2026-12-12', 'b', '', 1, 0);",
            )
            .unwrap();
            db.execute(
                "INSERT INTO sessions (id, start_unix, status, route_name, rider_kg, bike_kg,
                 cda, crr, difficulty, route_id, free_ride)
                 VALUES (1, ?1, 'finished', 'Free ride', 75, 8, 0.32, 0.004, 1, 1, 1),
                        (2, ?1, 'finished', 'Free ride 2026-12-12', 75, 8, 0.32, 0.004, 1, 2, 0)",
                [local("2026-12-13 00:10")],
            )
            .unwrap();
            db.execute_batch(
                "INSERT INTO session_samples (session_id, elapsed_s, distance_m, speed_mps,
                 power_w) VALUES (1, 0, 5, 3, 150), (2, 0, 5, 3, 150);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let names: Vec<_> = store
            .routes()
            .unwrap()
            .into_iter()
            .map(|r| r.name)
            .collect();
        // Route 1 was saved by a free ride; route 2 is a GPX ridden in an ordinary session.
        assert_eq!(
            names,
            ["Free ride 2026-12-12", "Free ride 2026-12-13 00:10"]
        );
        let history = store.history().unwrap();
        let of = |id| &history.iter().find(|r| r.id == id).unwrap().route_name;
        assert_eq!(
            (of(1).as_str(), of(2).as_str()),
            ("Free ride 2026-12-13 00:10", "Free ride 2026-12-12")
        );
        fs::remove_dir_all(dir).unwrap();
    }

    fn fixture() -> Feed {
        ride_core::calendar::parse(include_bytes!("../../core/testdata/google-training.ics"))
            .unwrap()
    }

    /// (uid, day, status, session) of every entry.
    fn entries(store: &Store) -> Vec<(String, String, String, Option<i64>)> {
        let mut query = store
            .db
            .prepare("SELECT uid, day, status, session_id FROM planned ORDER BY day, uid")
            .unwrap();
        let rows = query
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?)))
            .unwrap();
        rows.collect::<rusqlite::Result<_>>().unwrap()
    }

    fn local_date(utc: &str) -> String {
        Connection::open_in_memory()
            .unwrap()
            .query_row("SELECT date(?1, 'localtime')", [utc], |r| r.get(0))
            .unwrap()
    }

    #[test]
    fn a_version_10_database_opens_with_no_plan() {
        let dir = folder("migrate-10");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            for schema in [
                SCHEMA_1, SCHEMA_2, SCHEMA_3, SCHEMA_4, SCHEMA_6, SCHEMA_7, SCHEMA_8, SCHEMA_9,
                SCHEMA_10,
            ] {
                db.execute_batch(schema).unwrap();
            }
            db.execute_batch(
                "INSERT INTO profile (id, rider_kg, bike_kg, ftp_w, cda, crr, difficulty)
                 VALUES (1, 88, 8, 200, 0.32, 0.004, 1);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert!(entries(&store).is_empty());
        let settings = store.settings().unwrap();
        assert_eq!(
            (settings.profile.rider_kg, settings.calendar_set),
            (88.0, false)
        );
        assert_eq!(store.calendar_url().unwrap(), None);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_version_11_database_tells_free_rides_from_imported_gpx() {
        let dir = folder("migrate-11");
        let path = dir.join("rides.db");
        {
            let db = Connection::open(&path).unwrap();
            for schema in [
                SCHEMA_1, SCHEMA_2, SCHEMA_3, SCHEMA_4, SCHEMA_6, SCHEMA_7, SCHEMA_8, SCHEMA_9,
                SCHEMA_10, SCHEMA_11,
            ] {
                db.execute_batch(schema).unwrap();
            }
            db.execute_batch(
                "INSERT INTO routes (id, name, sha256, gpx, length_m, ascent_m) VALUES
                 (1, 'Free ride 2026-12-12 09:00', 'a', '', 1, 0),
                 (2, 'Dike loop', 'b', '', 1, 0),
                 (3, 'Never ridden', 'c', '', 1, 0);
                 INSERT INTO sessions (id, start_unix, status, route_name, rider_kg, bike_kg,
                 cda, crr, difficulty, route_id, free_ride) VALUES
                 (1, 100, 'finished', 'x', 75, 8, 0.32, 0.004, 1, 1, 1),
                 (2, 200, 'finished', 'x', 75, 8, 0.32, 0.004, 1, 1, 0),
                 (3, 300, 'finished', 'x', 75, 8, 0.32, 0.004, 1, 2, 0),
                 (4, 400, 'finished', 'x', 75, 8, 0.32, 0.004, 1, 2, 0);
                 INSERT INTO session_samples (session_id, elapsed_s, distance_m, speed_mps,
                 power_w) VALUES (1, 0, 5, 3, 150), (2, 0, 5, 3, 150), (3, 0, 5, 3, 150);",
            )
            .unwrap();
        }
        let store = Store::open(&path).unwrap();
        let routes: Vec<_> = store
            .routes()
            .unwrap()
            .into_iter()
            .map(|r| (r.id, r.kind, r.rides, r.last_ridden_unix))
            .collect();
        // Session 4 recorded nothing, so it is not in the history and does not count.
        assert_eq!(
            routes,
            [
                (3, "gpx".to_string(), 0, None),
                (2, "gpx".to_string(), 1, Some(300)),
                (1, "free_ride".to_string(), 2, Some(200))
            ]
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_free_ride_road_can_be_kept_under_a_name_or_deleted_for_good() {
        let dir = folder("keep-delete");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let ride = |at: &str| {
            let id = store
                .start(&Session {
                    start_unix: local(at),
                    route_name: "Free ride",
                    route_id: None,
                    workout_id: None,
                    free_ride: true,
                    profile: Profile::default(),
                })
                .unwrap();
            for second in 0..40 {
                let s = Sample {
                    lat: Some(47.0 + f64::from(second) * 10.0 / 111_194.93),
                    ..sample(second, f64::from(second) * 10.0)
                };
                store.add_sample(id, &s).unwrap();
            }
            (id, store.keep_free_ride(id).unwrap().unwrap())
        };
        let gpx = store.import_route("Imported", GPX).unwrap();
        let ((_, kept), (gone_ride, gone)) = (ride("2026-12-15 09:05"), ride("2026-12-15 17:20"));
        let kinds = |store: &Store| -> Vec<_> {
            store
                .routes()
                .unwrap()
                .into_iter()
                .map(|r| (r.id, r.name, r.kind))
                .collect()
        };
        assert_eq!(kinds(&store)[2], (gpx, "Imported".into(), "gpx".into()));
        assert_eq!(kinds(&store)[0].2, "free_ride");

        store.keep_route(kept, "  Dike loop\n ").unwrap();
        assert!(store.keep_route(kept, "Again").is_err());
        assert!(store.keep_route(gpx, "Not a free ride").is_err());
        assert_eq!(kinds(&store)[1], (kept, "Dike loop".into(), "saved".into()));

        store.delete_route(gone).unwrap();
        assert!(store.delete_route(gone).is_err());
        assert_eq!(kinds(&store).len(), 2);
        // The ride stays in the history under its name, and exporting it later does not
        // bring the road back.
        let ridden = store.history().unwrap();
        let ridden = ridden.iter().find(|r| r.id == gone_ride).unwrap();
        assert_eq!(
            (ridden.route_name.as_str(), ridden.route_id),
            ("Free ride 2026-12-15 17:20", None)
        );
        assert_eq!(store.keep_free_ride(gone_ride).unwrap(), None);
        assert_eq!(kinds(&store).len(), 2);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_fixture_plans_three_workouts_once() {
        let dir = folder("calendar");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let read = store.apply_calendar(&fixture(), 1_800_000_000).unwrap();
        assert_eq!(read.workouts, 3);
        let skipped: Vec<_> = read
            .skipped
            .iter()
            .map(|s| (s.day.as_deref(), s.title.as_str()))
            .collect();
        assert_eq!(
            skipped,
            [
                (Some("2026-12-21"), "Weekly spin"),
                (Some("2026-12-17"), "VO2 max"),
                (Some("2026-12-19"), "Nested")
            ]
        );
        assert_eq!(read.skipped[2].why, "line 2: no repeat inside a repeat");
        let planned = |store: &Store| store.planned("2026-12-01", "2026-12-31").unwrap();
        let first = planned(&store);
        let got: Vec<_> = first
            .iter()
            .map(|p| (p.day.clone(), p.name.as_str(), p.seconds, p.status.as_str()))
            .collect();
        let mut expected = vec![
            (
                "2026-12-16".to_string(),
                "Sweet spot 3 x 12",
                68 * 60,
                "planned",
            ),
            (
                local_date("2026-12-16 23:30:00"),
                "Grundlage Küste",
                90 * 60,
                "planned",
            ),
            (
                "2026-12-18".to_string(),
                "Schwelle 2 x 20",
                70 * 60,
                "planned",
            ),
        ];
        expected.sort_by(|a, b| (&a.0, a.1).cmp(&(&b.0, b.1)));
        assert_eq!(got, expected);
        // A UTC event can share this day or fall on another day locally.
        let sweet_spot = first
            .iter()
            .find(|plan| plan.name == "Sweet spot 3 x 12")
            .unwrap();
        assert_eq!(sweet_spot.note, "Cadence 85 to 95 & stay seated.");
        assert_eq!(store.workouts().unwrap().len(), 4 + 3);
        assert_eq!(
            store.workout(sweet_spot.workout_id).unwrap().blocks.len(),
            8
        );
        // Again: the same entries, no new workout.
        store.apply_calendar(&fixture(), 1_800_000_100).unwrap();
        let again = planned(&store);
        assert_eq!(
            again
                .iter()
                .map(|p| (&p.day, &p.name, p.workout_id))
                .collect::<Vec<_>>(),
            first
                .iter()
                .map(|p| (&p.day, &p.name, p.workout_id))
                .collect::<Vec<_>>()
        );
        assert_eq!(store.workouts().unwrap().len(), 7);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_refresh_follows_the_feed_but_keeps_what_was_done() {
        let dir = folder("calendar-refresh");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let feed = fixture();
        store.apply_calendar(&feed, 1).unwrap();
        let sweet = "0a1sweetspot1@google.com";
        let of = |store: &Store, uid: &str| entries(store).into_iter().find(|e| e.0 == uid);

        // Moved a day, and the third deleted.
        let mut moved = fixture();
        moved.events[0].start = Start::Day("2026-12-17".into());
        moved.events.truncate(2);
        store.apply_calendar(&moved, 2).unwrap();
        assert_eq!(of(&store, sweet).unwrap().1, "2026-12-17");
        assert_eq!(of(&store, "0a3schwelle3@google.com"), None);
        assert_eq!(entries(&store).len(), 2);

        // Done by a ride, then edited and deleted in the calendar: stays done.
        let ride = session(&store, 0..5);
        let entry = store.planned("2026-12-17", "2026-12-17").unwrap();
        let entry = entry
            .iter()
            .find(|p| p.name == "Sweet spot 3 x 12")
            .unwrap();
        let (id, workout) = (entry.id, entry.workout_id);
        assert_eq!(
            store.complete_planned(ride, workout, "2026-12-17").unwrap(),
            Some(id)
        );
        let mut edited = fixture();
        edited.events[0].start = Start::Day("2026-12-20".into());
        edited.events[0].block = "velocal-workout 1\n5m 50%".into();
        store.apply_calendar(&edited, 3).unwrap();
        let done = (
            sweet.to_string(),
            "2026-12-17".to_string(),
            "done".to_string(),
            Some(ride),
        );
        assert_eq!(of(&store, sweet), Some(done.clone()));
        assert_eq!(entries(&store).len(), 3);
        store.apply_calendar(&Feed::default(), 4).unwrap();
        assert_eq!(entries(&store), [done]);

        // Undo: a refresh then treats it like any planned entry.
        store.set_planned(id, "planned").unwrap();
        store.apply_calendar(&edited, 5).unwrap();
        assert_eq!(of(&store, sweet).unwrap().1, "2026-12-20");
        assert_eq!(of(&store, sweet).unwrap().2, "planned");
        let id = store.planned("2026-12-20", "2026-12-20").unwrap()[0].id;
        store.set_planned(id, "skipped").unwrap();
        assert!(store.set_planned(id, "missed").is_err());
        assert!(store.set_planned(9999, "done").is_err());
        store.apply_calendar(&Feed::default(), 6).unwrap();
        assert_eq!(of(&store, sweet).unwrap().2, "skipped");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_calendar_address_is_checked_and_blank_forgets_the_plan() {
        let dir = folder("calendar-url");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let secret = "https://calendar.google.com/calendar/ical/x/private-SECRET/basic.ics";
        for bad in [
            "http://calendar.google.com/x.ics",
            "file:///x",
            "https:///x",
            "https://user:SECRET@host/x",
            "https://host/a b",
            &format!("https://host/{}", "x".repeat(2000)),
        ] {
            let error = store.save_calendar(bad).unwrap_err().to_string();
            assert!(
                !error.contains("SECRET") && !error.contains("host/"),
                "{error}"
            );
        }
        assert_eq!(store.calendar_url().unwrap(), None);
        store.save_calendar(&format!(" {secret} ")).unwrap();
        assert_eq!(store.calendar_url().unwrap().as_deref(), Some(secret));
        let settings = store.settings().unwrap();
        assert!(settings.calendar_set);
        assert!(!format!("{settings:?}").contains("SECRET"));
        assert_eq!(calendar_host(secret), Some("calendar.google.com"));

        store.apply_calendar(&fixture(), 1).unwrap();
        let ride = session(&store, 0..5);
        let first = &store.planned("2026-12-16", "2026-12-16").unwrap()[0];
        store
            .complete_planned(ride, first.workout_id, "2026-12-16")
            .unwrap();
        store.save_calendar("  ").unwrap();
        assert!(!store.settings().unwrap().calendar_set);
        let left = entries(&store);
        assert_eq!(left.len(), 1);
        assert_eq!(left[0].2, "done");
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_ride_marks_the_nearest_planned_entry_of_its_workout() {
        let dir = folder("calendar-match");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let event = |uid: &str, day: &str, block: &str| ride_core::calendar::Event {
            uid: uid.into(),
            start: Start::Day(day.into()),
            title: "Plan".into(),
            note: String::new(),
            block: format!("velocal-workout 1\n{block}"),
        };
        let feed = Feed {
            events: vec![
                event("a", "2026-12-10", "1m 90%"),
                event("b", "2026-12-14", "1m 90%"),
                event("c", "2026-12-18", "1m 90%"),
                event("other", "2026-12-12", "2m 90%"),
            ],
            ..Feed::default()
        };
        store.apply_calendar(&feed, 1).unwrap();
        let all = store.planned("2026-12-01", "2026-12-31").unwrap();
        let (one, other) = (all[0].workout_id, all[1].workout_id);
        assert_ne!(one, other);
        let ride = session(&store, 0..5);
        let marked = |day: &str, workout| {
            let id = store.complete_planned(ride, workout, day).unwrap()?;
            let planned = store.planned("2026-12-01", "2026-12-31").unwrap();
            Some(planned.into_iter().find(|p| p.id == id).unwrap().day)
        };
        // 2 days from b and c: the earlier.
        assert_eq!(marked("2026-12-16", one).as_deref(), Some("2026-12-14"));
        assert_eq!(marked("2026-12-16", one).as_deref(), Some("2026-12-18"));
        // 4 days from a is too far; the other workout is never taken for it.
        assert_eq!(marked("2026-12-06", one), None);
        assert_eq!(marked("2026-12-07", one).as_deref(), Some("2026-12-10"));
        assert_eq!(marked("2026-12-12", one), None);
        assert_eq!(marked("2026-12-12", other).as_deref(), Some("2026-12-12"));
        let done = store.planned("2026-12-01", "2026-12-31").unwrap();
        assert!(
            done.iter()
                .all(|p| p.status == "done" && p.session_id == Some(ride))
        );
        assert_eq!(store.today().unwrap().len(), 10);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_failed_read_says_when_the_plan_was_read() {
        let dir = folder("calendar-failed");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        assert_eq!(
            store.calendar_failed("host answered 404").unwrap(),
            "Calendar not refreshed: host answered 404."
        );
        store.save_calendar("https://host/x.ics").unwrap();
        store
            .apply_calendar(&Feed::default(), local("2026-12-05 07:10"))
            .unwrap();
        assert_eq!(
            store.calendar_failed("host answered 404").unwrap(),
            "Calendar not refreshed: host answered 404. Showing the plan read 5 Dec 07:10."
        );
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn all_time_efforts_do_not_bridge_sessions_or_pauses() {
        let store = Store::open(Path::new(":memory:")).unwrap();
        session(&store, 0..3);
        session(&store, 3..6);
        session(&store, [0, 1, 2, 4, 5]);
        assert_eq!(store.records().unwrap(), [None; 4]);
        let id = session(&store, 0..60);
        let report = store.report(id).unwrap();
        let best = store.records().unwrap();
        assert_eq!(best[1], Some((id, (10. * 100. + 50. * 300.) / 60.)));
        assert_eq!(best.map(|item| item.map(|(_, w)| w)), report.efforts);
    }

    #[test]
    fn history_counts_recorded_seconds_only() {
        let dir = folder("history");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        session(&store, []);
        let id = session(&store, (0..10).chain(70..80));
        let history = store.history().unwrap();
        assert_eq!(history.len(), 1);
        assert_eq!((history[0].id, history[0].seconds), (id, 20));
        assert_eq!(history[0].distance_m, 152.0);
        assert_eq!(history[0].avg_power_w, 200.0);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn report_matches_history_and_keeps_thresholds_while_migrating_older_rides() {
        let dir = folder("report");
        let path = dir.join("rides.db");
        let store = Store::open(&path).unwrap();
        let old = session(&store, [1]);
        store.db.execute("DROP TABLE session_zones", []).unwrap();
        drop(store);
        let store = Store::open(&path).unwrap();
        let id = session(&store, []);
        assert_eq!(store.report(id).unwrap().seconds, 0);
        assert!(store.report(99999).is_err());
        for (i, (elapsed, watts, hr, alt, cadence)) in [
            (0, 0, None, 100., None),
            (1, 110, Some(115), 103., Some(0.)),
            (20, 111, Some(165), 101., Some(90.)),
            (21, 179, None, 102., None),
        ]
        .into_iter()
        .enumerate()
        {
            store
                .add_sample(
                    id,
                    &Sample {
                        power_w: watts,
                        hr_bpm: hr,
                        altitude_m: Some(alt),
                        cadence_rpm: cadence,
                        speed_mps: i as f64,
                        lap: (i / 2) as u32,
                        ..sample(elapsed, i as f64 * 8.)
                    },
                )
                .unwrap();
        }
        store
            .save_profile(&Profile {
                ftp_w: 100.,
                hr_zones_bpm: [140, 150, 160, 170],
                ..Profile::default()
            })
            .unwrap();
        let report = store.report(id).unwrap();
        let history = store.history().unwrap();
        assert_eq!(report.seconds, 4);
        assert_eq!(report.distance_m, history[0].distance_m);
        assert_eq!(report.avg_power_w, history[0].avg_power_w);
        assert_eq!(report.avg_power_w, 100.);
        assert_eq!(report.peak_power_w, 179);
        assert_eq!(report.work_kj, 0.4);
        assert_eq!(report.ascent_m, Some(4.));
        assert_eq!((report.avg_speed_kmh, report.peak_speed_kmh), (5.4, 10.8));
        assert_eq!(
            (report.avg_cadence_rpm, report.peak_cadence_rpm),
            (Some(45.), Some(90.))
        );
        assert_eq!(
            (report.avg_hr_bpm, report.peak_hr_bpm),
            (Some(140.), Some(165.))
        );
        assert_eq!(report.power_zones, [2, 1, 1, 0, 0, 0, 0]);
        assert_eq!(report.hr_zones, [0, 1, 0, 0, 1]);
        assert_eq!(report.missing_hr, 2);
        assert_eq!(report.laps.len(), 2);
        assert!(report.recording && !report.estimated_zones);
        store.finish(id).unwrap();
        assert!(!store.report(id).unwrap().recording);
        let older = store.report(old).unwrap();
        assert!(older.estimated_zones);
        assert_eq!(older.ftp_w, 100.);
        assert_eq!(older.power_zones, [0, 0, 0, 1, 0, 0, 0]);
        assert!(store.report(old).unwrap().estimated_zones);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn report_efforts_do_not_span_pauses() {
        let dir = folder("efforts");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let id = session(&store, (0..5).chain(10..14));
        assert_eq!(
            store.report(id).unwrap().efforts,
            [Some(100.), None, None, None]
        );
        let id = session(&store, 0..3600);
        let report = store.report(id).unwrap();
        assert_eq!(report.efforts, [Some(300.); 4]);
        assert_eq!(report.points.len(), 3600);
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn report_uses_workout_ids_and_omits_ambiguous_circuit_blocks() {
        let dir = folder("attempts");
        let store = Store::open(&dir.join("rides.db")).unwrap();
        let workouts = store.workouts().unwrap();
        let first = workouts[0].id;
        let second = workouts[1].id;
        store
            .db
            .execute("UPDATE workouts SET name='Intervals'", [])
            .unwrap();
        let older = session(&store, [1]);
        store.add_session_workout(older, first).unwrap();
        let id = session(&store, [1]);
        store.add_session_workout(id, second).unwrap();
        store.add_session_workout(id, first).unwrap();
        let attempts = store.report(id).unwrap().workouts;
        assert_eq!(attempts[0].previous_id, None);
        assert_eq!(attempts[1].previous_id, Some(older));
        assert_eq!(
            attempts[1].first_lap,
            attempts[0].durations.len() as u32 + 2
        );
        store.mark_circuit(id).unwrap();
        assert!(store.report(id).unwrap().workouts.is_empty());
        fs::remove_dir_all(dir).unwrap();
    }
}
