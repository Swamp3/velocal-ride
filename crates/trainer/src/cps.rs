//! Cycling Power Measurement (`0x2A63`), used for its crank revolution counter.
//!
//! The KICKR BIKE SHIFT updates power and cadence only when a crank turn completes
//! and repeats them for about 3 s after pedalling stops. Knowing exactly when the
//! last turn happened shows slowing down and stopping sooner.

use uuid::Uuid;

pub const MEASUREMENT: Uuid = Uuid::from_u128(0x00002a63_0000_1000_8000_00805f9b34fb);

/// Returns (cumulative crank turns, time of the last turn in 1/1024 s).
pub fn parse_crank(bytes: &[u8]) -> Option<(u16, u16)> {
    let flags = u16::from_le_bytes(bytes.get(0..2)?.try_into().ok()?);
    let has = |bit: u16| flags & (1 << bit) != 0;
    if !has(5) {
        return None;
    }
    // Flags and power, then the optional fields that precede the crank data.
    let at = 4
        + usize::from(has(0)) // pedal power balance
        + 2 * usize::from(has(2)) // accumulated torque
        + 6 * usize::from(has(4)); // wheel revolution data
    let data = bytes.get(at..at + 4)?;
    Some((
        u16::from_le_bytes([data[0], data[1]]),
        u16::from_le_bytes([data[2], data[3]]),
    ))
}

/// Notifications arrive about every 0.25 s, so a turn can be reported this late.
const REPORT_DELAY_S: f32 = 0.3;
/// Turns slower than this (30 rpm) are treated as a break in pedalling.
const MAX_TURN_S: f32 = 2.0;

#[derive(Default)]
pub struct CrankTracker {
    last: Option<(u16, u16)>,
    /// Local time at which the latest turn was reported.
    turned_at: f32,
    /// Duration of the latest turn. `None` until two turns follow each other.
    turn_s: Option<f32>,
}

impl CrankTracker {
    pub fn update(&mut self, now_s: f32, (turns, time): (u16, u16)) {
        let Some((last_turns, last_time)) = self.last.replace((turns, time)) else {
            return;
        };
        let new = turns.wrapping_sub(last_turns);
        if new == 0 {
            return;
        }
        let turn_s = f32::from(time.wrapping_sub(last_time)) / 1024.0 / f32::from(new);
        // The local clock guards against the 64 s wrap of the sensor's time.
        let continuous = now_s - self.turned_at < MAX_TURN_S + 1.0;
        self.turn_s = (continuous && turn_s > 0.0 && turn_s <= MAX_TURN_S).then_some(turn_s);
        self.turned_at = now_s;
    }

    /// Cadence now: the latest turn's, lowered while the next turn is overdue,
    /// and 0 once it is long overdue. `None` if there is nothing to judge by.
    pub fn cadence_rpm(&self, now_s: f32) -> Option<f32> {
        let turn_s = self.turn_s?;
        let waiting = now_s - self.turned_at - REPORT_DELAY_S;
        if waiting > (1.5 * turn_s).min(MAX_TURN_S) {
            return Some(0.0);
        }
        Some(60.0 / waiting.max(turn_s))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const RIDE: &str = include_str!("../testdata/kickr-shift-ride.log");

    /// Replays synthetic power-measurement packets and returns (time, cadence) after every packet.
    fn replay() -> Vec<(f32, Option<f32>)> {
        let mut tracker = CrankTracker::default();
        RIDE.lines()
            .filter(|l| l.contains("00002a63"))
            .map(|line| {
                let mut parts = line.split(' ');
                let now: f32 = parts.next().unwrap().parse().unwrap();
                let hex = parts.nth(1).unwrap();
                let bytes: Vec<u8> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect();
                tracker.update(now, parse_crank(&bytes).unwrap());
                (now, tracker.cadence_rpm(now))
            })
            .collect()
    }

    fn between(from: f32, to: f32) -> Vec<f32> {
        replay()
            .into_iter()
            .filter(|(t, _)| (from..to).contains(t))
            .filter_map(|(_, c)| c)
            .collect()
    }

    #[test]
    fn steady_pedalling_is_not_lowered() {
        let cadence = between(1.0, 10.5);
        assert!(!cadence.is_empty());
        assert!(
            cadence.iter().all(|c| (66.0..78.0).contains(c)),
            "{cadence:?}"
        );
    }

    #[test]
    fn cadence_falls_while_a_turn_is_overdue() {
        // The sensor repeats its last packet during this pause.
        let overdue = between(11.9, 12.1);
        assert!(!overdue.is_empty() && overdue.iter().all(|c| (45.0..62.0).contains(c)));
        let stopped = between(12.5, 13.5);
        assert!(!stopped.is_empty() && stopped.iter().all(|c| *c == 0.0));
    }

    #[test]
    fn stopping_reads_zero_before_the_bike_does() {
        // The last turn is at 14.84 s; the sensor repeats it through 19 s.
        let stopped = between(17.0, 20.0);
        assert_eq!(stopped, [0.0, 0.0, 0.0]);
    }

    #[test]
    fn short_or_crankless_packets_are_rejected() {
        assert_eq!(parse_crank(&[0x00, 0x00, 0x64, 0x00]), None);
        assert_eq!(parse_crank(&[0x20, 0x00, 0x64, 0x00, 0x01]), None);
        assert_eq!(
            parse_crank(&[0x20, 0x00, 0x64, 0x00, 5, 0, 0, 4]),
            Some((5, 1024))
        );
    }
}
