//! Recorded seconds only. A pause is a break in elapsed time, never an extra zero.
use super::{Profile, Sample, Store};
use anyhow::Result;
use rusqlite::OptionalExtension;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Report {
    pub bike_report: Option<String>,
    pub seconds: u32,
    pub distance_m: f64,
    pub avg_power_w: f64,
    pub peak_power_w: u16,
    pub work_kj: f64,
    pub avg_speed_kmh: f64,
    pub peak_speed_kmh: f64,
    pub ascent_m: Option<f64>,
    pub avg_cadence_rpm: Option<f64>,
    pub peak_cadence_rpm: Option<f64>,
    pub avg_hr_bpm: Option<f64>,
    pub peak_hr_bpm: Option<f64>,
    pub recording: bool,
    pub estimated_zones: bool,
    pub ftp_w: f64,
    pub hr_thresholds: [u8; 4],
    pub power_zones: [u32; 7],
    pub hr_zones: [u32; 5],
    pub missing_hr: u32,
    pub missing_cadence: u32,
    pub efforts: [Option<f64>; 4],
    pub points: Vec<Point>,
    pub laps: Vec<Lap>,
    pub workouts: Vec<Attempt>,
}

/// Compact plot and inspection data. No names or coordinates in the samples.
#[derive(Debug, Serialize)]
pub struct Point(
    u32,
    f64,
    u16,
    Option<u16>,
    Option<u8>,
    Option<f64>,
    f64,
    Option<f64>,
);

#[derive(Debug, Serialize)]
pub struct Lap {
    lap: u32,
    start: usize,
    seconds: usize,
    distance_m: f64,
    power: f64,
    target: Option<f64>,
    cadence: Option<f64>,
}

#[derive(Debug, Serialize)]
pub struct Attempt {
    workout_id: i64,
    name: String,
    pub(crate) first_lap: u32,
    pub(crate) durations: Vec<u32>,
    pub(crate) previous_id: Option<i64>,
}

fn stats(values: impl Iterator<Item = f64>) -> (Option<f64>, Option<f64>) {
    let mut total = 0.;
    let mut peak = f64::NEG_INFINITY;
    let mut count = 0;
    for value in values {
        total += value;
        peak = peak.max(value);
        count += 1;
    }
    if count == 0 {
        (None, None)
    } else {
        (Some(total / count as f64), Some(peak))
    }
}

const WINDOWS: [usize; 4] = [5, 60, 300, 1200];

/// One bounded pass for both a single ride and all-time efforts. A session
/// change or a one-second hole breaks the run, including between short rides.
#[derive(Default)]
struct Efforts {
    previous: Option<(i64, u32)>,
    recent: std::collections::VecDeque<u16>,
    sums: [u64; 4],
    best: [Option<(i64, f64)>; 4],
}

impl Efforts {
    fn push(&mut self, session: i64, second: u32, watts: u16) {
        if self.previous != second.checked_sub(1).map(|s| (session, s)) {
            self.recent.clear();
            self.sums.fill(0);
        }
        self.previous = Some((session, second));
        self.recent.push_front(watts);
        for (i, length) in WINDOWS.into_iter().enumerate() {
            self.sums[i] += u64::from(watts);
            if let Some(old) = self.recent.get(length) {
                self.sums[i] -= u64::from(*old);
            }
            if self.recent.len() >= length {
                let average = self.sums[i] as f64 / length as f64;
                if self.best[i].is_none_or(|(_, w)| average > w) {
                    self.best[i] = Some((session, average));
                }
            }
        }
        self.recent.truncate(WINDOWS[3]);
    }
}

impl Store {
    pub fn save_bike_report(&self, session_id: i64, summary: &str) -> Result<()> {
        self.db.execute(
            "INSERT INTO bike_reports(session_id,summary) VALUES (?,?)",
            rusqlite::params![session_id, summary],
        )?;
        Ok(())
    }

    pub fn records(&self) -> Result<[Option<(i64, f64)>; 4]> {
        let mut query=self.db.prepare("SELECT session_id,elapsed_s,power_w FROM session_samples ORDER BY session_id,elapsed_s")?;
        let mut rows = query.query([])?;
        let mut efforts = Efforts::default();
        while let Some(row) = rows.next()? {
            efforts.push(row.get(0)?, row.get(1)?, row.get(2)?);
        }
        Ok(efforts.best)
    }
}

fn splits(samples: &[Sample]) -> Vec<Lap> {
    let mut start = 0;
    let mut previous = 0.;
    samples
        .chunk_by(|a, b| a.lap == b.lap)
        .map(|part| {
            let end = part.last().unwrap().distance_m;
            let split = Lap {
                lap: part[0].lap,
                start,
                seconds: part.len(),
                distance_m: end - previous,
                power: part.iter().map(|s| f64::from(s.power_w)).sum::<f64>() / part.len() as f64,
                target: stats(part.iter().filter_map(|s| s.target_power_w.map(f64::from))).0,
                cadence: stats(part.iter().filter_map(|s| s.cadence_rpm)).0,
            };
            start += part.len();
            previous = end;
            split
        })
        .collect()
}

impl Store {
    /// On circuits a lap can be a route traversal instead of a workout block.
    pub fn mark_circuit(&self, session: i64) -> Result<()> {
        self.db.execute(
            "UPDATE session_zones SET circuit=1 WHERE session_id=?",
            [session],
        )?;
        Ok(())
    }

    // Ride::with_workout begins at lap 0. Ride::start_workout reserves one
    // extra lap for riding outside the workout, even when blocks were skipped.
    fn attempts(&self, id: i64, initial: Option<i64>) -> Result<Vec<Attempt>> {
        let mut query = self.db.prepare(
            "SELECT workout_id FROM session_workouts WHERE session_id=?1
                AND NOT EXISTS (SELECT 1 FROM session_zones WHERE session_id=?1 AND circuit)
                ORDER BY id",
        )?;
        let later = query.query_map([id], |r| r.get::<_, i64>(0))?;
        let mut first_lap = u32::from(initial.is_none());
        let mut attempts = Vec::new();
        for workout_id in initial.into_iter().map(Ok).chain(later) {
            let workout_id = workout_id?;
            let workout = self.workout(workout_id)?;
            let previous_id = self
                .db
                .query_row(
                    "SELECT s.id FROM sessions s WHERE s.id < ?1 AND
                (s.workout_id=?2 OR EXISTS (SELECT 1 FROM session_workouts w
                    WHERE w.session_id=s.id AND w.workout_id=?2
                    AND NOT EXISTS (SELECT 1 FROM session_zones WHERE session_id=s.id AND circuit)))
                AND EXISTS (SELECT 1 FROM session_samples p WHERE p.session_id=s.id)
                ORDER BY s.id DESC LIMIT 1",
                    [id, workout_id],
                    |r| r.get(0),
                )
                .optional()?;
            attempts.push(Attempt {
                workout_id,
                name: workout.name,
                first_lap,
                durations: workout.blocks.iter().map(|b| b.seconds).collect(),
                previous_id,
            });
            first_lap += workout.blocks.len() as u32 + 1;
        }
        Ok(attempts)
    }

    pub fn report(&self, session_id: i64) -> Result<Report> {
        let (recording, initial) = self.db.query_row(
            "SELECT status != 'finished', workout_id FROM sessions WHERE id=?",
            [session_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )?;
        let saved = self
            .db
            .query_row(
                "SELECT ftp,z2,z3,z4,z5 FROM session_zones WHERE session_id=?",
                [session_id],
                |r| {
                    Ok(Profile {
                        ftp_w: r.get(0)?,
                        hr_zones_bpm: [r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?],
                        ..Profile::default()
                    })
                },
            )
            .optional()?;
        let profile = match saved {
            Some(p) => p,
            None => self.settings()?.profile,
        };
        let samples = self.samples(session_id)?;
        let mut power_zones = [0; 7];
        let mut hr_zones = [0; 5];
        let mut missing_hr = 0;
        let mut missing_cadence = 0;
        let mut watts = 0u64;
        let mut speed = 0.;
        let mut peak_speed_kmh: f64 = 0.;
        let mut peak_power_w = 0;
        let mut distance_m: f64 = 0.;
        let mut ascent_m = None;
        let mut last_altitude = None;
        let mut points = Vec::with_capacity(samples.len());
        let mut efforts = Efforts::default();
        for s in &samples {
            efforts.push(session_id, s.elapsed_s, s.power_w);
            power_zones[usize::from(profile.power_zone(s.power_w) - 1)] += 1;
            if let Some(hr) = s.hr_bpm {
                hr_zones[usize::from(profile.hr_zone(hr) - 1)] += 1;
            } else {
                missing_hr += 1;
            }
            missing_cadence += u32::from(s.cadence_rpm.is_none());
            watts += u64::from(s.power_w);
            speed += 3.6 * s.speed_mps;
            peak_speed_kmh = peak_speed_kmh.max(3.6 * s.speed_mps);
            peak_power_w = peak_power_w.max(s.power_w);
            distance_m = distance_m.max(s.distance_m);
            if let Some(altitude) = s.altitude_m {
                let previous: f64 = last_altitude.unwrap_or(altitude);
                *ascent_m.get_or_insert(0.) += (altitude - previous).max(0.);
            }
            last_altitude = s.altitude_m;
            points.push(Point(
                s.elapsed_s,
                s.distance_m,
                s.power_w,
                s.target_power_w,
                s.hr_bpm,
                s.cadence_rpm,
                s.speed_mps * 3.6,
                s.altitude_m,
            ));
        }
        let (avg_cadence_rpm, peak_cadence_rpm) =
            stats(samples.iter().filter_map(|s| s.cadence_rpm));
        let (avg_hr_bpm, peak_hr_bpm) =
            stats(samples.iter().filter_map(|s| s.hr_bpm.map(f64::from)));
        let count = samples.len().max(1) as f64;
        Ok(Report {
            bike_report: self
                .db
                .query_row(
                    "SELECT summary FROM bike_reports WHERE session_id=?",
                    [session_id],
                    |r| r.get(0),
                )
                .optional()?,
            seconds: samples.len() as u32,
            distance_m,
            avg_power_w: watts as f64 / count,
            peak_power_w,
            work_kj: watts as f64 / 1000.,
            avg_speed_kmh: speed / count,
            peak_speed_kmh,
            ascent_m,
            avg_cadence_rpm,
            peak_cadence_rpm,
            avg_hr_bpm,
            peak_hr_bpm,
            recording,
            estimated_zones: saved.is_none(),
            ftp_w: profile.ftp_w,
            hr_thresholds: profile.hr_zones_bpm,
            power_zones,
            hr_zones,
            missing_hr,
            missing_cadence,
            efforts: efforts.best.map(|item| item.map(|(_, watts)| watts)),
            points,
            laps: splits(&samples),
            workouts: self.attempts(session_id, initial)?,
        })
    }
}
