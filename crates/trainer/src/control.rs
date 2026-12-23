//! What every program that controls the trainer shares: the limits, connecting,
//! releasing, and the lock that keeps two programs from controlling it at once.

use crate::{Ftms, Trainer, ftms, scan_until};
use anyhow::{Context, Result, bail};
use btleplug::platform::Adapter;
use ride_core::ride::Control;
use std::fs::{File, TryLockError};
use std::io::{Write, stderr};
use std::ops::RangeInclusive;
use std::path::Path;
use std::time::Duration;
use tokio::time::error::Elapsed;
use tokio::time::{Instant, timeout};

pub const EASY_WATTS: i16 = 50;
/// Limit for a command to a trainer that has already failed to answer or confirm.
const SHORT: Duration = Duration::from_secs(1);
/// Limits for every grade sent to the trainer.
pub const GRADE_PCT: RangeInclusive<f32> = -10.0..=15.0;
/// Limits for the CLI's `erg` command.
pub const ERG_WATTS: RangeInclusive<i16> = 50..=400;
/// Limits for every power target sent to the trainer, and for workouts and ERG
/// targets in the app. The trainer's own range narrows them further.
pub const TARGET_WATTS: RangeInclusive<i16> = 50..=1000;
pub const FALLBACKS: &str = "The pedals may still be heavy. In this order:
  1. Release resistance in the app (or make release in a terminal)
  2. Wahoo app: Level mode at a low level
  3. stop pedalling and unplug the bike";

pub fn simulation(grade_pct: f32) -> ftms::Command {
    simulation_cw(grade_pct, 0.2)
}

/// Limits for the wind resistance coefficient in kg/m.
pub const CW: RangeInclusive<f32> = 0.0..=1.5;

/// `simulation` with another wind resistance coefficient: the rider's during a ride, any for
/// the CLI's `sim`. The easy and release targets keep the light 0.2 of `simulation`.
pub fn simulation_cw(grade_pct: f32, cw: f32) -> ftms::Command {
    simulation_road(grade_pct, cw, 0.004)
}

/// Riding coefficients use the same rolling resistance range as the profile.
pub(crate) fn simulation_road(grade_pct: f32, cw: f32, crr: f32) -> ftms::Command {
    let crr = if crr.is_finite() {
        crr.clamp(0.002, 0.02)
    } else {
        0.004
    };
    let cw = if cw.is_finite() {
        cw.clamp(*CW.start(), *CW.end())
    } else {
        0.2
    };
    let grade_pct = if grade_pct.is_finite() {
        grade_pct.clamp(*GRADE_PCT.start(), *GRADE_PCT.end())
    } else {
        0.0
    };
    ftms::Command::Simulation { grade_pct, crr, cw }
}

pub fn target_power(watts: i16) -> ftms::Command {
    ftms::Command::TargetPower(watts.clamp(*TARGET_WATTS.start(), *TARGET_WATTS.end()))
}

/// What a trainer accepts, from its Feature and Supported Power Range values, and
/// the watts a target may take. Without ERG the limits above apply to the shown target.
pub fn control(feature: Option<&[u8]>, range: Option<&[u8]>) -> (Control, (u16, u16)) {
    let features = feature.and_then(ftms::Features::parse);
    let (mut low, mut high) = (*TARGET_WATTS.start(), *TARGET_WATTS.end());
    let control = match features {
        // Engage, pause and release all require a flat simulation target.
        Some(f) if f.simulation() && f.power_target() => Control::Erg,
        Some(f) if f.simulation() => Control::Sim,
        _ => Control::None,
    };
    // A missing or nonsensical range keeps the limits above.
    if let Some((min, max)) = range.and_then(ftms::parse_power_range)
        && control == Control::Erg
        && min.max(low) <= max.min(high)
    {
        (low, high) = (min.max(low), max.min(high));
    }
    (control, (low as u16, high as u16))
}

/// The easy setting in the same mode as `target`.
pub fn easy(target: ftms::Command) -> ftms::Command {
    match target {
        ftms::Command::TargetPower(_) => ftms::Command::TargetPower(EASY_WATTS),
        _ => simulation(0.0),
    }
}

pub async fn take_control(trainer: &mut impl Trainer) -> Result<()> {
    trainer.command(ftms::Command::RequestControl).await?;
    trainer.command(ftms::Command::Start).await
}

/// FTMS does not say what resistance remains after Reset or a disconnect,
/// so set an easy target explicitly before giving up control.
/// Returns whether every step was confirmed.
pub async fn release(trainer: &mut impl Trainer, easy: &[ftms::Command]) -> bool {
    release_steps(trainer, easy, crate::REPLY_TIMEOUT).await
}

/// Once a command times out, the rest get `SHORT`: a silent bike must leave time for a
/// second attempt. A rejected command is an answer and changes nothing.
pub(crate) async fn release_steps(
    trainer: &mut impl Trainer,
    easy: &[ftms::Command],
    mut limit: Duration,
) -> bool {
    let mut ok = true;
    for &command in easy.iter().chain([&ftms::Command::Reset]) {
        let outcome = match trainer.command_with_limit(command, limit).await {
            Ok(()) => "ok".to_string(),
            Err(e) => {
                if e.is::<Elapsed>() {
                    limit = limit.min(SHORT);
                }
                format!("FAILED: {e}")
            }
        };
        ok &= outcome == "ok";
        // Not `eprintln!`, which panics when the terminal is gone.
        let _ = writeln!(stderr(), "release {command:?}: {outcome}");
    }
    ok
}

/// Only the original ride's settings are safe on a second connection.
pub fn ride_easy(control: Control, watts: u16) -> Vec<ftms::Command> {
    match control {
        Control::Erg => vec![target_power(watts as i16), simulation(0.0)],
        Control::Sim => vec![simulation(0.0)],
        Control::None => Vec::new(),
    }
}

/// RequestControl, Start, the easy settings and Reset.
fn reserve(easy: &[ftms::Command]) -> Duration {
    SHORT * (3 + easy.len() as u32)
}

/// Whether a second attempt still fits. Never for a trainer that was told nothing.
pub fn can_recover(easy: &[ftms::Command], deadline: Instant) -> bool {
    !easy.is_empty() && Instant::now() + reserve(easy) < deadline
}

/// One more release on the same bike, never an active ride. Reserves the entire control
/// sequence before RequestControl. `scan` also looks for the bike if the system no longer
/// knows it. The caller must disconnect, also after a timeout.
pub async fn recover(
    trainer: &mut impl Trainer,
    easy: &[ftms::Command],
    deadline: Instant,
    scan: bool,
) -> bool {
    if !can_recover(easy, deadline) {
        return false;
    }
    let reserve = reserve(easy);
    let left = || {
        deadline
            .saturating_duration_since(Instant::now())
            .saturating_sub(reserve)
    };
    let direct = left().min(crate::REPLY_TIMEOUT);
    let mut connected = matches!(
        timeout(direct, trainer.reconnect_for_release()).await,
        Ok(Ok(()))
    );
    if !connected && scan {
        connected = matches!(timeout(left(), trainer.reconnect()).await, Ok(Ok(())));
    }
    if !connected || Instant::now() + reserve > deadline {
        return false;
    }
    if trainer
        .command_with_limit(ftms::Command::RequestControl, SHORT)
        .await
        .is_err()
    {
        return false;
    }
    // Even an unconfirmed Start may have taken effect. Never skip easing or Reset.
    let started = trainer
        .command_with_limit(ftms::Command::Start, SHORT)
        .await
        .is_ok();
    release_steps(trainer, easy, SHORT).await && started
}

/// What makes a bike easy that was left heavy in an unknown mode. A grade-only trainer may
/// reject watts, one with ERG those below its range. Any but a grade-only one gets both
/// targets: an ERG-only trainer is reported as `Control::None`.
pub async fn rescue_easy(trainer: &mut impl Trainer) -> Vec<ftms::Command> {
    match trainer.control().await {
        Ok((Control::Sim, _)) => vec![simulation(0.0)],
        Ok((_, (low, _))) => vec![target_power(low as i16), simulation(0.0)],
        Err(_) => vec![target_power(EASY_WATTS), simulation(0.0)],
    }
}

/// For a bike left heavy: takes control, sends `easy` and releases.
pub async fn rescue(trainer: &mut impl Trainer, easy: &[ftms::Command]) -> Result<bool> {
    take_control(trainer).await?;
    Ok(release(trainer, easy).await)
}

/// Connects to the trainer whose name contains `wanted`. `cancelled` is asked
/// between attempts, never in the middle of one.
pub async fn connect(
    adapter: Adapter,
    wanted: &str,
    cancelled: impl FnMut() -> bool,
) -> Result<Ftms> {
    connect_matching(adapter, wanted, false, cancelled).await
}

fn matches_trainer(name: &str, wanted: &str, exact: bool) -> bool {
    !wanted.trim().is_empty() && (name == wanted || (!exact && name.contains(wanted)))
}

/// A saved Bluetooth name must match in full. Partial matches are for the CLI
/// and the built-in default only.
pub async fn connect_matching(
    adapter: Adapter,
    wanted: &str,
    exact: bool,
    mut cancelled: impl FnMut() -> bool,
) -> Result<Ftms> {
    let matches = |name: &str| matches_trainer(name, wanted, exact);
    // The bike is sometimes missing from one scan and present in the next.
    for attempt in 1..=3 {
        if cancelled() {
            bail!("cancelled");
        }
        let found = scan_until(&adapter, |f| f.trainer && matches(&f.name)).await?;
        let trainers: Vec<_> = found.into_iter().filter(|f| f.trainer).collect();
        let seen: Vec<String> = trainers.iter().map(|f| f.name.clone()).collect();
        let mut candidates = trainers.into_iter().filter(|f| matches(&f.name));
        if let Some(f) = candidates.next() {
            if candidates.next().is_some() || f.name == "(unnamed)" || f.name.trim().is_empty() {
                bail!(
                    "Cannot identify a unique trainer. Give the trainer a unique Bluetooth name and scan again."
                );
            }
            let _ = writeln!(stderr(), "connecting to {}", f.name);
            return Ftms::connect(adapter, wanted, f.peripheral).await;
        }
        let _ = writeln!(
            stderr(),
            "scan {attempt}/3: no '{wanted}', FTMS devices seen: {seen:?}"
        );
    }
    bail!("no FTMS device matching '{wanted}': wake the trainer and close other cycling apps")
}

/// Held for as long as a program controls the trainer. Dropping it unlocks.
pub fn lock(path: &Path) -> Result<File> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let file = File::options()
        .create(true)
        // Windows locks no file that is open only for append.
        .read(true)
        .append(true)
        .open(path)
        .with_context(|| format!("open {}", path.display()))?;
    match file.try_lock() {
        Ok(()) => Ok(file),
        Err(TryLockError::WouldBlock) => {
            bail!("another ride, erg or sim is controlling the trainer: stop it first")
        }
        Err(TryLockError::Error(e)) => Err(e).context("lock the trainer"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn saved_names_never_match_a_different_trainer_by_prefix() {
        assert!(matches_trainer("Trainer 1", "Trainer 1", true));
        assert!(!matches_trainer("Trainer 10", "Trainer 1", true));
        assert!(matches_trainer("KICKR BIKE SHIFT", "KICKR BIKE", false));
        assert!(!matches_trainer("Trainer 1", "", false));
    }

    #[tokio::test]
    async fn a_heavy_bike_gets_both_easy_targets_unless_it_only_takes_grades() {
        for (control, targets) in [(Control::Erg, 2), (Control::None, 2), (Control::Sim, 1)] {
            let mut fake = Fake::default();
            fake.control = control;
            let easy = rescue_easy(&mut fake).await;
            assert_eq!(easy.len(), targets, "{control:?}");
            assert!(rescue(&mut fake, &easy).await.unwrap());
            // Control, Start, the targets and Reset.
            assert_eq!(fake.commands.len(), targets + 3);
        }
    }

    #[tokio::test]
    async fn a_heavy_bike_is_eased_to_the_lowest_watts_it_accepts() {
        let mut fake = Fake::default();
        fake.erg_range = (80, 400);
        let easy = rescue_easy(&mut fake).await;
        assert_eq!(easy[0].encode(), target_power(80).encode());
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_timeout_shortens_the_rest_of_a_release() {
        let easy = ride_easy(Control::Erg, 50);
        // Silent from the start: 5 s, then 1 s for each command that is left.
        let mut fake = Fake::default();
        fake.unanswered = 3;
        let start = Instant::now();
        assert!(!release(&mut fake, &easy).await);
        assert_eq!((fake.commands.len(), start.elapsed().as_secs()), (3, 7));
        // Rejected, then silent: the second command keeps its 5 s.
        let mut fake = Fake::default();
        fake.reject = Some(0);
        fake.unanswered = 1;
        let start = Instant::now();
        assert!(!release(&mut fake, &easy).await);
        assert_eq!((fake.commands.len(), start.elapsed().as_secs()), (3, 5));
    }

    #[test]
    fn release_stays_in_mode_and_is_easy() {
        let erg = easy(ftms::Command::TargetPower(300)).encode();
        assert_eq!(erg, [0x05, 50, 0]);
        let sim = easy(simulation(12.0)).encode();
        assert_eq!(sim, [0x11, 0, 0, 0, 0, 40, 20]);
    }

    #[test]
    fn every_grade_command_stays_within_limits() {
        let grade = |g| match simulation(g) {
            ftms::Command::Simulation { grade_pct, .. } => grade_pct,
            other => panic!("{other:?}"),
        };
        assert_eq!(grade(40.0), 15.0);
        assert_eq!(grade(-40.0), -10.0);
        assert_eq!(grade(f32::NAN), 0.0);
        assert_eq!(grade(f32::INFINITY), 0.0);
        let cw = |c| match simulation_cw(0.0, c) {
            ftms::Command::Simulation { cw, .. } => cw,
            other => panic!("{other:?}"),
        };
        assert_eq!(cw(0.51), 0.51);
        assert_eq!(cw(9.0), 1.5);
        assert_eq!(cw(-1.0), 0.0);
        assert_eq!(cw(f32::NAN), 0.2);
    }

    #[test]
    fn every_power_command_stays_within_limits() {
        let watts = |w| target_power(w).encode();
        assert_eq!(watts(2000), [0x05, 0xe8, 0x03]);
        assert_eq!(watts(-5), [0x05, 50, 0]);
        assert_eq!(watts(250), [0x05, 250, 0]);
    }

    #[test]
    fn features_pick_the_control_and_watts_stay_in_the_trainer_range() {
        // Target Setting Features bit 3 is the power target, bit 13 the simulation.
        let (erg, sim_only) = ([0, 0, 0, 0, 0x08, 0x20, 0, 0], [0, 0, 0, 0, 0, 0x20, 0, 0]);
        let erg_only = [0, 0, 0, 0, 0x08, 0, 0, 0];
        assert_eq!(control(Some(&erg_only), None).0, Control::None);
        let range = |min: i16, max: i16| {
            let mut bytes = min.to_le_bytes().to_vec();
            bytes.extend(max.to_le_bytes());
            bytes.extend([1, 0]);
            bytes
        };
        let limits = |range: &[u8]| control(Some(&erg), Some(range)).1;
        assert_eq!(limits(&range(0, 2000)), (50, 1000));
        assert_eq!(limits(&range(80, 250)), (80, 250));
        // Unreadable or nonsense: the default limits.
        assert_eq!(limits(&[1]), (50, 1000));
        assert_eq!(limits(&range(0, 0)), (50, 1000));
        assert_eq!(limits(&range(300, 100)), (50, 1000));
        assert_eq!(control(Some(&erg), None), (Control::Erg, (50, 1000)));
        assert_eq!(
            control(Some(&sim_only), Some(&range(80, 250))),
            (Control::Sim, (50, 1000))
        );
        for feature in [None, Some(&erg[..4]), Some(&[0; 8][..])] {
            assert_eq!(control(feature, None).0, Control::None, "{feature:?}");
        }
    }

    #[test]
    fn only_one_holder_of_the_lock() {
        let path = std::env::temp_dir().join(format!("vt-{}.lock", std::process::id()));
        let first = lock(&path).unwrap();
        assert!(lock(&path).is_err());
        drop(first);
        lock(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
    }
}
