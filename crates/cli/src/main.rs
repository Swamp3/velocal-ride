mod report;
mod ride;

use anyhow::{Context, Result, bail};
use std::io::Write;
use trainer::control::{
    CW, ERG_WATTS, FALLBACKS, GRADE_PCT, easy, lock, release, rescue, rescue_easy, simulation,
    simulation_cw, take_control, target_power,
};
use trainer::shutdown::Shutdown;
use trainer::{Event, Ftms, Trainer, ftms};

const USAGE: &str = "usage: velocal-trainer <command>
  scan              list FTMS devices
  info              show characteristics, features and power range
  monitor           print live data (read only)
  erg <watts>       hold a target power until Ctrl-C (50..=400)
  sim <grade> [cw]  simulate a gradient in percent until Ctrl-C (-10..=15),
                    optional wind resistance in kg/m (0..=1.5, default 0.2)
  release           set an easy resistance, for a bike left heavy
  ride <gpx> <kg>   ride a route at a rider weight of 30..=200 kg and record it
  capture <name>    log raw notifications to trainer-recordings/<name> (local only)
  report            write a text file about a trainer that does not work
  fit-info <file>   summarise a FIT file
Set TRAINER to part of the device name (default: KICKR BIKE).
TRAINER=fake rides without a bike or Bluetooth.";

#[tokio::main]
async fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    match args.as_slice() {
        ["scan"] => {
            let found = trainer::scan(&trainer::adapter().await?, None).await?;
            let trainers: Vec<_> = found.iter().filter(|f| f.trainer).collect();
            for f in &trainers {
                println!("{}", f.name);
            }
            println!("{} FTMS device(s)", trainers.len());
        }
        ["info"] => info().await?,
        ["monitor"] => stream(None).await?,
        ["erg", watts] => {
            let watts: i16 = watts.parse().context("watts must be a whole number")?;
            if !ERG_WATTS.contains(&watts) {
                bail!("watts must be between 50 and 400");
            }
            stream(Some(target_power(watts))).await?;
        }
        ["sim", grade, cw @ ..] if cw.len() <= 1 => {
            let grade_pct: f32 = grade.parse().context("grade must be a number")?;
            if !GRADE_PCT.contains(&grade_pct) {
                bail!("grade must be between -10 and 15");
            }
            let command = match cw.first() {
                Some(cw) => {
                    let cw: f32 = cw.parse().context("cw must be a number")?;
                    if !CW.contains(&cw) {
                        bail!("cw must be between 0 and 1.5");
                    }
                    simulation_cw(grade_pct, cw)
                }
                None => simulation(grade_pct),
            };
            stream(Some(command)).await?;
        }
        ["release"] => {
            // The emergency path: another program holding the lock is no reason to stop.
            let _held = lock_trainer().map_err(|e| say(&mut std::io::stderr(), format!("{e:#}")));
            let mut trainer = connect().await?;
            let easy = rescue_easy(&mut trainer).await;
            if !rescue(&mut trainer, &easy).await? {
                say(&mut std::io::stderr(), FALLBACKS);
            }
            trainer.disconnect().await?;
        }
        ["ride", gpx, rider_kg] => ride::command(gpx, rider_kg).await?,
        ["capture", path] => capture(path).await?,
        ["report"] => report::command().await?,
        ["fit-info", path] => println!("{}", store::describe(path)?),
        _ => println!("{USAGE}"),
    }
    Ok(())
}

/// Prints a line. Unlike `println!` it does not panic when the terminal is gone.
fn say(out: &mut impl Write, line: impl std::fmt::Display) {
    let _ = writeln!(out, "{line}");
}

async fn connect() -> Result<Ftms> {
    let wanted = std::env::var("TRAINER").unwrap_or_else(|_| "KICKR BIKE".into());
    trainer::control::connect(trainer::adapter().await?, &wanted, || false).await
}

fn lock_trainer() -> Result<std::fs::File> {
    lock(&store::data_dir()?.join("rides.lock"))
}

async fn info() -> Result<()> {
    let mut trainer = connect().await?;
    for (service, characteristic, properties) in trainer.characteristics() {
        println!("{service} {characteristic} {properties}");
    }
    if let Some(f) = trainer
        .read(ftms::FEATURE)
        .await?
        .and_then(|b| ftms::Features::parse(&b))
    {
        println!(
            "features: machine={:#010x} target={:#010x} erg={} sim={}",
            f.machine,
            f.target,
            f.power_target(),
            f.simulation()
        );
    }
    match trainer
        .read(ftms::POWER_RANGE)
        .await?
        .and_then(|b| ftms::parse_power_range(&b))
    {
        Some((min, max)) => println!("power range: {min}..{max} W"),
        None => println!("power range: not reported"),
    }
    trainer.disconnect().await
}

/// A new file that only this user can read.
fn create_private(path: &std::path::Path) -> Result<std::fs::File> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    Ok(options.open(path)?)
}

/// Logs "seconds uuid hex" per notification. Never takes control of the trainer.
async fn capture(name: &str) -> Result<()> {
    use std::path::{Component, Path};

    let mut parts = Path::new(name).components();
    if !matches!(parts.next(), Some(Component::Normal(file)) if file == name)
        || parts.next().is_some()
        || !name.ends_with(".log")
    {
        bail!("capture requires a plain .log filename without directories");
    }

    let directory = Path::new("trainer-recordings");
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    match builder.create(directory) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    if !std::fs::symlink_metadata(directory)?.is_dir() {
        bail!("trainer-recordings must be a local directory, not a file or symlink");
    }
    let path = directory.join(name);
    let mut file = create_private(&path)?;
    let path = path.display();
    let mut trainer = connect().await?;
    for uuid in trainer.subscribe_all().await {
        println!("listening to {uuid}");
    }
    println!("writing {path}, Ctrl-C to stop");

    let started = std::time::Instant::now();
    let record = async {
        loop {
            let n = trainer.next_raw().await?;
            let hex: String = n.value.iter().map(|b| format!("{b:02x}")).collect();
            let elapsed = started.elapsed().as_secs_f32();
            writeln!(file, "{elapsed:.3} {} {hex}", n.uuid)?;
        }
    };
    let result: Result<()> = tokio::select! {
        r = record => r,
        r = tokio::signal::ctrl_c() => r.map_err(Into::into),
    };
    println!("\nsaved {path}");
    trainer.disconnect().await?;
    result
}

/// Streams live data. With a target, takes control first and releases it on exit.
async fn stream(target: Option<ftms::Command>) -> Result<()> {
    let _held = target.map(|_| lock_trainer()).transpose()?;
    let mut trainer = connect().await?;
    for missing in trainer.subscribe_ride().await? {
        say(
            &mut std::io::stderr(),
            format_args!("not available: {missing}"),
        );
    }

    // Registered before taking control, so no signal can skip the release below.
    let mut shutdown = Shutdown::register()?;
    let mut controlled = false;

    let session = async {
        if let Some(target) = target {
            take_control(&mut trainer).await?;
            controlled = true;
            trainer.command(target).await?;
            writeln!(std::io::stdout(), "trainer accepted {target:?}")?;
        }
        writeln!(std::io::stdout(), "Ctrl-C to stop")?;
        let started = std::time::Instant::now();
        let mut gear = String::new();
        loop {
            let event = trainer.next().await?;
            let line = match event {
                Event::Telemetry(d) => format!(
                    "power {:>4} W  cadence {:>5.1} rpm  flywheel {:>5.1} km/h  hr {}{gear}",
                    d.power_w.map_or("-".into(), |v| v.to_string()),
                    d.cadence_rpm.unwrap_or(0.0),
                    d.speed_kmh.unwrap_or(0.0),
                    d.heart_rate_bpm.map_or("-".into(), |v| v.to_string()),
                ),
                Event::Gear(g) => {
                    gear = format!(
                        "  gear {}/{} {:>2}/{}",
                        g.front, g.front_count, g.rear, g.rear_count
                    );
                    continue;
                }
                Event::Brake { left, down } => {
                    let side = if left { "left" } else { "right" };
                    format!("{side} brake {}", if down { "down" } else { "up" })
                }
                Event::Button { name, down } => {
                    format!("{name} {}", if down { "down" } else { "up" })
                }
                Event::ControlLost => "the trainer withdrew control".into(),
                Event::Unreadable(bytes) => format!("unreadable packet {bytes:02x?}"),
            };
            let elapsed = started.elapsed().as_secs_f32();
            writeln!(std::io::stdout(), "{elapsed:>6.1}s  {line}")?;
        }
    };
    let result: Result<()> = tokio::select! {
        r = session => r,
        _ = shutdown.wait() => Ok(()),
    };

    // Runs after errors too, so a target is not left active.
    if let Some(target) = target
        && controlled
        && !release(&mut trainer, &[easy(target)]).await
    {
        say(&mut std::io::stderr(), FALLBACKS);
    }
    trainer.disconnect().await?;
    result
}
