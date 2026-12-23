//! Bounded, local ride summary. Never include trainer names, error payloads or raw samples.
use super::{Control, Report, Ride, Shared};
use std::fmt::Write;
use tokio::time::Instant;

#[derive(Default)]
struct Window {
    gear: Option<(u8, u8)>,
    target: Option<u16>,
    start: u32,
    end: u32,
    count: u32,
    power: u32,
    cadence: f64,
    readings: u32,
    speed: f64,
    grade: f64,
}

pub(super) struct Check {
    start: Instant,
    text: String,
    window: Window,
    circuit_m: Option<f64>,
    laps: u32,
    read_only: bool,
    release: &'static str,
}

impl Check {
    pub(super) fn new(ride: &Ride, shared: &Shared) -> Self {
        let p = &ride.profile;
        let name = shared
            .last_capability
            .as_ref()
            .map(|(name, _)| name.to_ascii_uppercase())
            .unwrap_or_default();
        let device = if shared.state.fake {
            "Demo"
        } else if name.contains("KICKR BIKE SHIFT") {
            "KICKR BIKE SHIFT"
        } else if name.contains("KICKR BIKE") {
            "KICKR BIKE"
        } else {
            "FTMS"
        };
        let firmware = shared.firmware.as_deref().unwrap_or("unknown");
        let mode = match ride.control() {
            Control::None => "read only",
            Control::Erg if ride.workout.is_some() => "workout / power target",
            _ => "route grade",
        };
        let text = format!(
            "Velocal {} · {} · {device} · firmware {firmware} · start mode {mode} · capability {:?}\nRider {} kg · bike {} kg · CdA {} · Crr {} · difficulty {:.0}%\nElapsed seconds | gear | mean power, cadence, simulated speed, road grade | target if present\n",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::OS,
            ride.control(),
            p.rider_kg,
            p.bike_kg,
            p.cda,
            p.crr,
            p.difficulty * 100.
        );
        Self {
            start: Instant::now(),
            text,
            window: Window::default(),
            circuit_m: ride.route.repeating().then(|| ride.length_m()),
            laps: 0,
            read_only: ride.control() == Control::None,
            release: "unknown",
        }
    }

    fn flush(&mut self) {
        let w = std::mem::take(&mut self.window);
        if w.count == 0 {
            return;
        }
        let gear = w
            .gear
            .map_or_else(|| "unknown".into(), |(f, r)| format!("{f}/{r}"));
        let rpm = if w.readings == 0 {
            "—".into()
        } else {
            format!("{:.1}", w.cadence / f64::from(w.readings))
        };
        let target = w
            .target
            .map_or_else(String::new, |t| format!(" | {t} W target"));
        let n = f64::from(w.count);
        let _ = writeln!(
            self.text,
            "{}–{}s | {} | {:.1} W, {} rpm, {:.1} km/h, {:.2}%{}",
            w.start,
            w.end,
            gear,
            f64::from(w.power) / n,
            rpm,
            w.speed / n * 3.6,
            w.grade / n,
            target
        );
    }

    pub(super) fn observe(&mut self, report: &Report<'_>) {
        if let Report::Released { ok } = report {
            self.release = if self.read_only {
                "read-only"
            } else if *ok {
                "confirmed"
            } else {
                "unconfirmed"
            };
        }
        // Keep the release outcome even on long rides with many gear changes.
        if self.text.len() >= 64 * 1024 {
            return;
        }
        let event = match report {
            Report::Sampled { sample: s, gear } => {
                if let Some(length) = self.circuit_m {
                    let laps = (s.distance_m / length) as u32;
                    if laps > self.laps {
                        self.flush();
                        self.laps = laps;
                        let _ = writeln!(self.text, "{}s · Completed lap {laps}", s.elapsed_s);
                    }
                }
                let gear = gear.map(|g| (g.front, g.rear));
                let w = &self.window;
                if w.count == 30
                    || w.gear != gear
                    || w.target != s.target_power_w
                    || w.end.saturating_add(1) != s.elapsed_s
                {
                    self.flush();
                }
                let w = &mut self.window;
                if w.count == 0 {
                    w.start = s.elapsed_s;
                    w.gear = gear;
                    w.target = s.target_power_w;
                }
                w.count += 1;
                w.end = s.elapsed_s;
                w.power += u32::from(s.power_w);
                w.speed += s.speed_mps;
                w.grade += s.grade_pct;
                if let Some(rpm) = s.cadence_rpm {
                    w.cadence += rpm;
                    w.readings += 1;
                }
                return;
            }
            Report::Paused(true) => "Paused",
            Report::Paused(false) => "Resumed",
            Report::LinkLost(_) => "Link lost",
            Report::ReconnectFailed(_) => "Reconnect failed",
            Report::Reconnected => "Reconnected",
            Report::ReleaseRetry => "Retrying release",
            Report::Finished => "Route or workout finished",
            Report::NotSaved(_) => "Sample save delayed",
            Report::Saved => "Samples saved",
            Report::Pad(button) => {
                self.flush();
                let _ = writeln!(
                    self.text,
                    "{}s · Button {button:?}",
                    self.start.elapsed().as_secs()
                );
                return;
            }
            Report::Status { .. }
            | Report::Zoom(_)
            | Report::Releasing
            | Report::Released { .. } => return,
        };
        self.flush();
        let _ = writeln!(self.text, "{}s · {event}", self.start.elapsed().as_secs());
    }

    pub(super) fn finish(mut self) -> String {
        self.flush();
        if self.text.len() >= 64 * 1024 {
            self.text
                .push_str("Timeline limit reached. Later events may be missing.\n");
        }
        let _ = writeln!(self.text, "Release: {}", self.release);
        self.text
    }
}
