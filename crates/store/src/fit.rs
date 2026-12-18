//! FIT activity files (PLAN.md section 6).

use anyhow::{Result, anyhow};
use embedded_io_adapters::std::FromStd;
use ride_core::ride::Sample;
use rustyfit::profile::{mesgdef, typedef};
use rustyfit::proto::{FIT, Message};
use rustyfit::{Decoder, Encoder};
use std::fs::File;
use std::io::{BufReader, Cursor};

/// A longer gap between samples was a pause.
const MAX_GAP_S: u32 = 2;

/// `samples` must not be empty and be in time order.
pub(crate) fn encode(start_unix: i64, samples: &[Sample]) -> Result<Vec<u8>> {
    let (Some(first), Some(last)) = (samples.first(), samples.last()) else {
        return Err(anyhow!("nothing was recorded"));
    };
    let at = |s: u32| typedef::DateTime::from_unix_timestamp(start_unix + i64::from(s));
    let semicircles = |deg: f64| (deg * (2f64.powi(31) / 180.0)) as i32;

    let mut file_id = mesgdef::FileId::new();
    file_id.r#type = typedef::File::ACTIVITY;
    file_id.manufacturer = typedef::Manufacturer::DEVELOPMENT;
    file_id.product = 1;
    file_id.time_created = at(first.elapsed_s);

    let timer = |time, event_type| {
        let mut event = mesgdef::Event::new();
        event.timestamp = time;
        event.event = typedef::Event::TIMER;
        event.event_type = event_type;
        Message::from(event)
    };

    let mut messages = vec![
        Message::from(file_id),
        timer(at(first.elapsed_s), typedef::EventType::START),
    ];

    // Totals of a run of samples with the same `lap`.
    #[derive(Default)]
    struct Totals {
        timer_s: u32,
        ascent_m: f64,
        power_sum: u64,
        samples: u32,
        max_power: u16,
    }

    impl Totals {
        fn add(&mut self, gap_s: u32, climbed_m: f64, power_w: u16) {
            self.timer_s += gap_s;
            self.ascent_m += climbed_m;
            self.power_sum += u64::from(power_w);
            self.samples += 1;
            self.max_power = self.max_power.max(power_w);
        }

        fn avg_power(&self) -> u16 {
            (self.power_sum as f64 / f64::from(self.samples.max(1))).round() as u16
        }
    }

    let cm = |metres: f64| (metres * 100.0).round() as u32;
    let (mut session_totals, mut lap_totals) = (Totals::default(), Totals::default());
    // Where the running lap began: the end of the one before.
    let (mut lap_start_s, mut lap_start_cm) = (first.elapsed_s, 0);
    let mut laps = 0;
    let mut previous = first;
    for (i, s) in samples.iter().enumerate() {
        let gap = s.elapsed_s - previous.elapsed_s;
        let moving = if gap > MAX_GAP_S {
            messages.push(timer(at(previous.elapsed_s), typedef::EventType::STOP_ALL));
            messages.push(timer(at(s.elapsed_s), typedef::EventType::START));
            0
        } else {
            gap
        };
        let climbed = match (s.altitude_m, previous.altitude_m) {
            (Some(now), Some(before)) => (now - before).max(0.0),
            _ => 0.0,
        };
        previous = s;
        for totals in [&mut session_totals, &mut lap_totals] {
            totals.add(moving, climbed, s.power_w);
        }

        let mut record = mesgdef::Record::new();
        record.timestamp = at(s.elapsed_s);
        // Left out without a route.
        if let (Some(lat), Some(lng)) = (s.lat, s.lng) {
            record.position_lat = semicircles(lat);
            record.position_long = semicircles(lng);
        }
        if let Some(altitude) = s.altitude_m {
            record.altitude = ((altitude + 500.0) * 5.0).round() as u16; // scale 5, offset 500
        }
        record.distance = cm(s.distance_m);
        record.speed = (s.speed_mps * 1000.0).round() as u16;
        record.power = s.power_w;
        if let Some(cadence) = s.cadence_rpm {
            record.cadence = cadence.round() as u8;
        }
        if let Some(bpm) = s.hr_bpm {
            record.heart_rate = bpm;
        }
        messages.push(Message::from(record));

        if samples.get(i + 1).is_none_or(|next| next.lap != s.lap) {
            let totals = std::mem::take(&mut lap_totals);
            let mut lap = mesgdef::Lap::new();
            lap.message_index = typedef::MessageIndex(laps);
            lap.timestamp = at(s.elapsed_s);
            lap.start_time = at(lap_start_s);
            lap.total_elapsed_time = (s.elapsed_s - lap_start_s) * 1000;
            lap.total_timer_time = totals.timer_s * 1000;
            lap.total_distance = cm(s.distance_m) - lap_start_cm;
            lap.total_ascent = totals.ascent_m.round() as u16;
            lap.avg_power = totals.avg_power();
            lap.max_power = totals.max_power;
            lap.event = typedef::Event::LAP;
            lap.event_type = typedef::EventType::STOP;
            lap.sport = typedef::Sport::CYCLING;
            lap.sub_sport = typedef::SubSport::VIRTUAL_ACTIVITY;
            messages.push(Message::from(lap));
            laps += 1;
            (lap_start_s, lap_start_cm) = (s.elapsed_s, cm(s.distance_m));
        }
    }
    messages.push(timer(at(last.elapsed_s), typedef::EventType::STOP_ALL));

    let elapsed_ms = (last.elapsed_s - first.elapsed_s) * 1000;
    let timer_ms = session_totals.timer_s * 1000;
    let distance_cm = cm(last.distance_m);
    let ascent_m = session_totals.ascent_m.round() as u16;
    let avg_power = session_totals.avg_power();
    let max_power = session_totals.max_power;

    let mut session = mesgdef::Session::new();
    session.message_index = typedef::MessageIndex(0);
    session.timestamp = at(last.elapsed_s);
    session.start_time = at(first.elapsed_s);
    session.total_elapsed_time = elapsed_ms;
    session.total_timer_time = timer_ms;
    session.total_distance = distance_cm;
    session.total_ascent = ascent_m;
    session.avg_power = avg_power;
    session.max_power = max_power;
    session.first_lap_index = 0;
    session.num_laps = laps;
    session.event = typedef::Event::SESSION;
    session.event_type = typedef::EventType::STOP;
    session.sport = typedef::Sport::CYCLING;
    session.sub_sport = typedef::SubSport::VIRTUAL_ACTIVITY;
    messages.push(Message::from(session));

    let mut activity = mesgdef::Activity::new();
    activity.timestamp = at(last.elapsed_s);
    activity.total_timer_time = timer_ms;
    activity.num_sessions = 1;
    activity.r#type = typedef::Activity::MANUAL;
    activity.event = typedef::Event::ACTIVITY;
    activity.event_type = typedef::EventType::STOP;
    messages.push(Message::from(activity));

    let mut fit = FIT {
        messages,
        ..Default::default()
    };
    let mut bytes = Cursor::new(Vec::new());
    Encoder::new()
        .encode(FromStd::new(&mut bytes), &mut fit)
        .map_err(|e| anyhow!("FIT encode: {e:?}"))?;
    Ok(bytes.into_inner())
}

/// One line describing a FIT file, for comparing ours with Zwift's.
pub fn describe(path: &str) -> Result<String> {
    let mut reader = FromStd::new(BufReader::new(File::open(path)?));
    let fit = Decoder::new()
        .decode(&mut reader)
        .map_err(|e| anyhow!("FIT decode: {e:?}"))?
        .ok_or_else(|| anyhow!("empty file"))?;

    let mut records = 0;
    let mut out = String::new();
    for m in &fit.messages {
        match m.num {
            typedef::MesgNum::RECORD => records += 1,
            typedef::MesgNum::FILE_ID => {
                out += &format!("manufacturer={} ", mesgdef::FileId::from(m).manufacturer);
            }
            typedef::MesgNum::SESSION => {
                let s = mesgdef::Session::from(m);
                out += &format!(
                    "sport={} sub_sport={} distance_m={} timer_s={} laps={} ",
                    s.sport,
                    s.sub_sport,
                    s.total_distance / 100,
                    s.total_timer_time / 1000,
                    s.num_laps
                );
            }
            _ => {}
        }
    }
    Ok(format!("{out}records={records}"))
}
