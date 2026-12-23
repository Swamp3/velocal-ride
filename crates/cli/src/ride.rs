//! The ride loop: connects the trainer to the ride state.
//!
//! This changes real resistance on a person. Commands are awaited in the loop
//! body, never as a `select!` branch, so none is dropped half way.

use crate::{connect, say};
use anyhow::{Context, Result, ensure};
use ride_core::profile::Profile;
use ride_core::ride::{Control, Ride};
use ride_core::route::{MAX_FILE_BYTES, Route, parse_gpx};
use std::fs::File;
use std::io::{Read, Write, stderr, stdout};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};
use store::{Session, Store};
use tokio::sync::mpsc::unbounded_channel;
use trainer::Trainer;
use trainer::control::{FALLBACKS, GRADE_PCT, lock};
use trainer::fake::Fake;
use trainer::ride::{Input, Report, drive};
use trainer::shutdown::Shutdown;

fn grade_limits() -> (f64, f64) {
    (f64::from(*GRADE_PCT.start()), f64::from(*GRADE_PCT.end()))
}

/// `ride <file.gpx> <rider_kg>`. Everything that can be wrong with the input is
/// checked before the bike is touched.
pub async fn command(gpx: &str, rider_kg: &str) -> Result<()> {
    let rider_kg: f64 = rider_kg
        .parse()
        .context("weight must be a number in kg, e.g. 75")?;
    let profile = Profile {
        rider_kg,
        ..Profile::default()
    };
    profile.validate()?;
    let route = load(gpx)?;
    say(
        &mut stdout(),
        format_args!(
            "{gpx}: {:.2} km, {:.0} m ascent",
            route.length_m() / 1000.0,
            route.ascent_m()
        ),
    );

    let fake = std::env::var("TRAINER").is_ok_and(|name| name == "fake");
    let (database, prefix) = if fake {
        (PathBuf::from("fake.db"), "fake-ride")
    } else {
        (store::data_dir()?.join("rides.db"), "ride")
    };
    // Before recovery, so a ride running elsewhere is not exported as unfinished.
    let _held = lock(&database.with_extension("lock"))?;
    let store = Store::open(&database)?;
    recover(&store, prefix)?;

    let name = Path::new(gpx)
        .file_stem()
        .map_or_else(|| gpx.into(), |n| n.to_string_lossy());
    // Grades only: no workout can start here, so no watts need releasing.
    let ride = Ride::new(route, profile, grade_limits()).with_control(Control::Sim);
    let log = Log {
        store,
        prefix,
        route_name: &name,
        profile,
    };
    if fake {
        record(Fake::default(), ride, log).await
    } else {
        let mut bike = connect().await?;
        let (control, _) = match bike.control().await {
            Ok(capabilities) => capabilities,
            Err(error) => {
                let _ = bike.disconnect().await;
                return Err(error);
            }
        };
        let ride = if control == Control::None {
            say(
                &mut stderr(),
                format_args!("Read-only ride: grade control unavailable."),
            );
            ride.with_control(Control::None)
        } else {
            ride
        };
        let optional = match bike.subscribe_ride().await {
            Ok(missing) => missing,
            Err(error) => {
                let _ = bike.disconnect().await;
                return Err(error);
            }
        };
        for missing in optional {
            say(&mut stderr(), format_args!("not available: {missing}"));
        }
        record(bike, ride, log).await
    }
}

fn load(path: &str) -> Result<Route> {
    let file = File::open(path).with_context(|| format!("cannot open GPX file '{path}'"))?;
    let too_big = || format!("'{path}' is larger than 20 MB");
    ensure!(file.metadata()?.len() <= MAX_FILE_BYTES, too_big());
    let mut xml = String::new();
    // `take` also covers files that report no size or are still growing.
    file.take(MAX_FILE_BYTES + 1)
        .read_to_string(&mut xml)
        .with_context(|| format!("cannot read '{path}'"))?;
    ensure!(xml.len() as u64 <= MAX_FILE_BYTES, too_big());
    parse_gpx(&xml).with_context(|| format!("'{path}'"))
}

/// Exports rides that ended without it, e.g. because the program was killed.
fn recover(store: &Store, prefix: &str) -> Result<()> {
    for (session, start_unix) in store.unfinished()? {
        let path = format!("{prefix}-{start_unix}.fit");
        match store.export(session, Path::new(&path)) {
            Ok(()) => say(
                &mut stdout(),
                format_args!("an earlier ride was not finished, exported it to {path}"),
            ),
            Err(e) => say(
                &mut stderr(),
                format_args!("could not export the unfinished ride {path}: {e:#}"),
            ),
        }
    }
    Ok(())
}

/// Where and under what name a ride is saved.
struct Log<'a> {
    store: Store,
    prefix: &'a str,
    route_name: &'a str,
    profile: Profile,
}

/// Rides on a connected trainer, recording to the database, then exports.
async fn record(mut trainer: impl Trainer, mut ride: Ride, log: Log<'_>) -> Result<()> {
    // Keeps the Mac awake for as long as this process lives.
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("caffeinate")
        .args(["-i", "-w", &std::process::id().to_string()])
        .spawn();

    // Registered before taking control, so no signal can skip the release.
    let (sender, mut inputs) = unbounded_channel();
    let mut shutdown = Shutdown::register()?;
    let quit = sender.clone();
    tokio::spawn(async move {
        shutdown.wait().await;
        let _ = quit.send(Input::Shutdown(tokio::time::Instant::now()));
    });
    // A plain thread: a blocked read must not keep the program from exiting.
    std::thread::spawn(move || {
        let mut line = String::new();
        let mut paused = false;
        // Stops at end of input without quitting the ride.
        while std::io::stdin().read_line(&mut line).is_ok_and(|n| n > 0) {
            paused = !paused;
            let _ = sender.send(Input::Pause(paused));
            line.clear();
        }
    });

    let start_unix = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs() as i64;
    let session = log.store.start(&Session {
        start_unix,
        route_name: log.route_name,
        route_id: None,
        workout_id: None,
        free_ride: false,
        profile: log.profile,
    })?;
    say(&mut stdout(), "Enter pauses and resumes, Ctrl-C stops");

    let result = drive(
        &mut trainer,
        &mut ride,
        &mut inputs,
        |sample| log.store.add_sample(session, sample),
        print,
    )
    .await;

    let path = format!("{}-{start_unix}.fit", log.prefix);
    match log.store.export(session, Path::new(&path)) {
        Ok(()) => say(&mut stdout(), format_args!("ride saved to {path}")),
        Err(e) => say(
            &mut stderr(),
            format_args!("not exported: {e:#}. Anything recorded is exported by the next ride."),
        ),
    }
    result
}

fn print(report: Report) -> Result<()> {
    let out = &mut stdout();
    match report {
        Report::Status { ride, gear, paused } => writeln!(
            out,
            "{:>5.1} km/h  {:>4} W  {:>3.0} rpm  grade {:>5.1} %  {:.2}/{:.2} km  gear {}{}",
            ride.speed_mps * 3.6,
            ride.power_w,
            ride.cadence_rpm.unwrap_or(0.0),
            ride.grade_pct(),
            ride.distance_m / 1000.0,
            ride.length_m() / 1000.0,
            gear.map_or("-".into(), |g| format!("{}/{}", g.front, g.rear)),
            match (paused, ride.waiting()) {
                (true, _) => "  PAUSED",
                (false, true) => "  WAITING",
                (false, false) => "",
            },
        )?,
        Report::Paused(true) => say(out, "paused, Enter to resume"),
        Report::Paused(false) => say(out, "resumed"),
        Report::LinkLost(e) => say(
            out,
            format_args!("link lost: {e}. Paused, reconnecting (Ctrl-C to stop)"),
        ),
        Report::ReconnectFailed(e) => say(out, format_args!("reconnect failed: {e}")),
        Report::Reconnected => say(out, "reconnected"),
        Report::Finished => say(
            out,
            "route finished. Keep riding on the flat, or press Ctrl-C to stop",
        ),
        Report::NotSaved(e) => say(
            out,
            format_args!("WARNING: the ride is not being saved: {e}. Retrying"),
        ),
        Report::Saved => say(out, "saving again, nothing was lost"),
        Report::Sampled { .. }
        | Report::ReleaseRetry
        | Report::Releasing
        | Report::Released { ok: true }
        | Report::Zoom(_) => {}
        Report::Released { ok: false } => say(out, FALLBACKS),
        // So the handlebar buttons can be checked with `make ride`, without the app.
        Report::Pad(pad) => say(out, format_args!("pad {pad:?}")),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oversized_and_missing_gpx_files_are_refused() {
        let path = std::env::temp_dir().join(format!("vt-{}-big.gpx", std::process::id()));
        File::create(&path)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();
        let error = load(path.to_str().unwrap()).unwrap_err();
        std::fs::remove_file(&path).unwrap();
        assert!(error.to_string().contains("larger than 20 MB"), "{error}");
        assert!(load("no-such-file.gpx").is_err());
    }
}
