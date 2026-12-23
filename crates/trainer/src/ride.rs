//! The ride loop, shared by the CLI and the app: connects a trainer to the ride state.
//!
//! This changes real resistance on a person. Commands are awaited in the loop
//! body, never as a `select!` branch, so none is dropped half way.

use crate::control::{
    can_recover, recover, release_steps, ride_easy, simulation, simulation_road, take_control,
    target_power,
};
use crate::{Event, Trainer, wahoo};
use anyhow::{Result, anyhow};
use futures::FutureExt;
use ride_core::physics::wind_coefficient;
use ride_core::ride::{Control, Ride, Sample, Target};
use ride_core::road::{Graph, Key, NodeId};
use ride_core::workout::Workout;
use std::collections::VecDeque;
use std::panic::AssertUnwindSafe;
use std::time::Duration;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::time::{Instant, MissedTickBehavior, interval, sleep};

const TICK: Duration = Duration::from_millis(250);
/// The bike sends data 4 times a second, so this much silence means it is gone.
const DATA_TIMEOUT: Duration = Duration::from_secs(5);
const RETRY_DELAY: Duration = Duration::from_secs(1);

#[derive(Debug, Clone)]
pub enum Input {
    /// A target state, not a toggle, so a repeat does no harm.
    Pause(bool),
    /// End this workout block, if it is still the running one.
    Skip(u32),
    /// Starts a workout, unless one is running (or an ERG target).
    Workout(Box<Workout>),
    /// Ends the running workout. The ride goes on.
    EndWorkout,
    /// Workout intensity in percent.
    Intensity(u16),
    /// Steps of 5 % of FTP on a free ERG target.
    Target(i8),
    /// Watts held outside a workout: on at the rider's power, or off. A state, not a toggle.
    Hold(bool),
    /// Steps of 5 W on the held watts.
    HoldStep(i8),
    /// A free ride: way `way` (left to right) at a junction ahead, checked by the road.
    Turn {
        junction: NodeId,
        way: usize,
    },
    /// A free ride: fetched roads, already read.
    Roads(Box<Graph>),
    /// A free ride: the elevations of a stretch of road.
    Heights(Key, Vec<f64>),
    Quit,
    /// A shutdown request can queue behind a command already in flight.
    Shutdown(Instant),
}

/// What the ride loop tells its user. Only an error on `Status` ends the ride.
pub enum Report<'a> {
    /// One active second, paired with the latest reported gear before any save retries.
    Sampled {
        sample: &'a Sample,
        gear: Option<&'a wahoo::Gear>,
    },
    /// Once a second.
    Status {
        ride: &'a Ride,
        gear: Option<&'a wahoo::Gear>,
        paused: bool,
    },
    Paused(bool),
    LinkLost(String),
    ReconnectFailed(String),
    Reconnected,
    /// The end of the route or workout. The ride goes on until the rider stops it.
    Finished,
    /// A sample could not be saved. Saving is retried.
    NotSaved(String),
    /// Saving works again and nothing was lost.
    Saved,
    Releasing,
    ReleaseRetry,
    /// `ok` is false when the pedals may still be heavy: show `FALLBACKS`.
    Released {
        ok: bool,
    },
    /// Map zoom steps from the shifter buttons since the ride began: +1 per zoom in,
    /// -1 per zoom out. A total, so a reader that polls applies each press once.
    Zoom(i32),
    /// A physical handlebar press. The app maps it to the rider's chosen action.
    Pad(Pad),
}

/// Configurable buttons. Steering keeps its original action names for compatibility.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Pad {
    /// Right steer.
    NextOption,
    /// Left steer.
    PrevOption,
    LeftFront,
    LeftBack,
    RightFront,
    RightBack,
}

/// Only expose the six auxiliary buttons. Brakes and shifts stay reserved.
fn pad_action(button: &str) -> Option<Pad> {
    match button {
        "left steer" => Some(Pad::PrevOption),
        "right steer" => Some(Pad::NextOption),
        "left top front" => Some(Pad::LeftFront),
        "left top back" => Some(Pad::LeftBack),
        "right top front" => Some(Pad::RightFront),
        "right top back" => Some(Pad::RightBack),
        _ => None,
    }
}

/// The map zoom step of a button press. Swap the names if the bike zooms the wrong way.
fn zoom_step(button: &str) -> Option<i32> {
    match button {
        "right top front" => Some(1),
        "right top back" => Some(-1),
        _ => None,
    }
}

/// Samples on their way to storage. A failed write keeps them for the next try.
struct Recorder<F> {
    write: F,
    unsaved: VecDeque<Sample>,
    failing: bool,
}

impl<F: FnMut(&Sample) -> Result<()>> Recorder<F> {
    /// Writes in order and stops at the first failure.
    fn flush(&mut self) -> Result<()> {
        while let Some(sample) = self.unsaved.front() {
            (self.write)(sample)?;
            self.unsaved.pop_front();
        }
        Ok(())
    }
}

/// Rides until `Input::Quit`, which is the rider's decision. An output error (the
/// terminal is gone) or a panic also end it. Whichever it is, the trainer is then
/// made easy and released.
pub async fn drive(
    trainer: &mut impl Trainer,
    ride: &mut Ride,
    inputs: &mut UnboundedReceiver<Input>,
    record: impl FnMut(&Sample) -> Result<()>,
    mut report: impl FnMut(Report) -> Result<()>,
) -> Result<()> {
    let mut recorder = Recorder {
        write: record,
        unsaved: VecDeque::new(),
        failing: false,
    };
    let mut linked = false;
    let mut shutdown = None;
    // Chosen before riding, so nothing in the ride changes what the release sends.
    // A workout may start at any time and leave the trainer holding watts, so a
    // trainer that can hold watts is eased in both modes.
    let easy = ride_easy(ride.control(), ride.easy_watts());
    // A panic must not skip the release.
    let ended = AssertUnwindSafe(ride_loop(
        trainer,
        ride,
        inputs,
        &mut recorder,
        &mut report,
        &mut linked,
        &mut shutdown,
    ))
    .catch_unwind()
    .await;
    // A broken progress callback must not bypass cleanup or the final flush.
    let mut broken = false;
    let mut notify = |event| {
        broken |= std::panic::catch_unwind(AssertUnwindSafe(|| report(event))).is_err();
    };
    notify(Report::Releasing);
    // A trainer that is told nothing is never controlled, so there is nothing to release.
    // Leave room in the 30 s shutdown for disconnect (5 s), strap (2 s) and storage.
    let now = Instant::now();
    let deadline =
        (now + Duration::from_secs(16)).min(shutdown.unwrap_or(now) + Duration::from_secs(21));
    let step = (deadline.saturating_duration_since(now) / (easy.len() as u32 + 1))
        .clamp(Duration::from_secs(1), crate::REPLY_TIMEOUT);
    let ok = if easy.is_empty() || (release_steps(trainer, &easy, step).await && linked) {
        true
    } else if can_recover(&easy, deadline) {
        notify(Report::ReleaseRetry);
        recover(trainer, &easy, deadline, false).await
    } else {
        false
    };
    let _ = trainer.disconnect().await;
    notify(Report::Released { ok });
    // After the release, one last try. Not after a panic, which may have come from it.
    let result = ended.map_err(|_| anyhow!("the ride loop panicked"))?;
    let saved = recorder.flush().map_err(|e| {
        let seconds = recorder.unsaved.len();
        e.context(format!("{seconds} s of the ride could not be saved"))
    });
    if saved.is_ok() && recorder.failing {
        notify(Report::Saved);
    }
    result.and(saved)?;
    anyhow::ensure!(!broken, "the ride progress callback panicked");
    Ok(())
}

/// Takes control and makes the pedals easy before any route grade. A trainer
/// that only reports is left alone.
async fn engage(trainer: &mut impl Trainer, control: Control) -> Result<()> {
    if control == Control::None {
        return Ok(());
    }
    take_control(trainer).await?;
    trainer.command(simulation(0.0)).await
}

async fn ride_loop(
    trainer: &mut impl Trainer,
    ride: &mut Ride,
    inputs: &mut UnboundedReceiver<Input>,
    recorder: &mut Recorder<impl FnMut(&Sample) -> Result<()>>,
    report: &mut impl FnMut(Report) -> Result<()>,
    linked: &mut bool,
    shutdown: &mut Option<Instant>,
) -> Result<()> {
    let started = Instant::now();
    let now_s = || started.elapsed().as_secs_f64();
    let mut ticks = interval(TICK);
    ticks.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let mut last_data = Instant::now();
    let mut paused = false;
    let mut gear = None;
    let mut status_s = None;
    let mut finished = false;
    let mut zoom = 0;
    // Buttons down now: a repeated press while held counts once.
    let mut held: Vec<&str> = Vec::new();
    let control = ride.control();
    let mut lost = engage(trainer, control).await.err();

    loop {
        if let Some(error) = lost.take() {
            *linked = false;
            ride.stop();
            ride.clear_sensors();
            gear = None;
            held.clear();
            let _ = report(Report::LinkLost(format!("{error:#}")));
            if !reconnect(trainer, ride, inputs, &mut paused, shutdown, report).await {
                return Ok(());
            }
            let _ = report(Report::Reconnected);
        }
        if !*linked {
            // `engage` has just succeeded.
            *linked = true;
            ride.wrote_easy(now_s());
            last_data = Instant::now();
        }

        tokio::select! {
            input = inputs.recv() => match input {
                Some(Input::Pause(wanted)) if wanted != paused => {
                    paused = wanted;
                    let _ = report(Report::Paused(paused));
                    if paused {
                        ride.stop();
                    }
                    if paused && control != Control::None {
                        match trainer.command(simulation(0.0)).await {
                            Ok(()) => ride.wrote_easy(now_s()),
                            Err(e) => lost = Some(e),
                        }
                    }
                }
                Some(Input::Pause(_)) => {}
                // Reported at once, so the buttons answer.
                Some(
                    change @ (Input::Skip(_)
                    | Input::Workout(_)
                    | Input::EndWorkout
                    | Input::Intensity(_)
                    | Input::Target(_)
                    | Input::Hold(_)
                    | Input::HoldStep(_)
                    | Input::Turn { .. }
                    | Input::Roads(_)
                    | Input::Heights(..)),
                ) => {
                    adjust(ride, change);
                    report(Report::Status { ride, gear: gear.as_ref(), paused })?;
                }
                Some(Input::Shutdown(at)) => { *shutdown = Some(at); return Ok(()); }
                Some(Input::Quit) | None => return Ok(()),
            },
            event = trainer.next() => match event {
                Ok(Event::Telemetry(d)) => {
                    last_data = Instant::now();
                    ride.telemetry(d.power_w, d.cadence_rpm, d.heart_rate_bpm);
                }
                Ok(Event::Brake { left, down }) => ride.brake(left, down),
                Ok(Event::Gear(g)) => gear = Some(g),
                Ok(Event::Button { name, down }) => {
                    let pressed = down && !held.contains(&name);
                    held.retain(|&h| h != name);
                    if down {
                        held.push(name);
                    }
                    if let Some(step) = zoom_step(name).filter(|_| pressed) {
                        zoom += step;
                        let _ = report(Report::Zoom(zoom));
                    }
                    if let Some(pad) = pad_action(name).filter(|_| pressed) {
                        let _ = report(Report::Pad(pad));
                    }
                }
                Ok(Event::Unreadable(_)) => {}
                Ok(Event::ControlLost) => lost = Some(anyhow!("the trainer withdrew control")),
                Err(e) => lost = Some(e),
            },
            _ = ticks.tick() => {
                if last_data.elapsed() > DATA_TIMEOUT {
                    lost = Some(anyhow!("no data from the trainer"));
                    continue;
                }
                let mut sampled = false;
                if !paused {
                    if let Some(sample) = ride.tick(now_s()) {
                        let _ = report(Report::Sampled { sample: &sample, gear: gear.as_ref() });
                        recorder.unsaved.push_back(sample);
                        sampled = true;
                    }
                    // Once for each end: a later workout may end again.
                    if ride.finished() != finished {
                        finished = !finished;
                        if finished {
                            let _ = report(Report::Finished);
                        }
                    }
                    if let Some(target) = ride.target_to_write(now_s()) {
                        let command = match target {
                            Target::Grade(grade) => simulation_road(
                                grade as f32,
                                wind_coefficient(&ride.profile) as f32,
                                ride.profile.crr as f32,
                            ),
                            Target::Watts(watts) => target_power(watts as i16),
                        };
                        if let Err(e) = trainer.command(command).await {
                            lost = Some(e);
                        }
                    }
                }
                let second = now_s() as u64;
                let new_second = status_s.replace(second) != Some(second);
                if sampled || new_second {
                    match recorder.flush() {
                        Ok(()) if recorder.failing => {
                            recorder.failing = false;
                            let _ = report(Report::Saved);
                        }
                        Err(e) if !recorder.failing => {
                            recorder.failing = true;
                            let _ = report(Report::NotSaved(format!("{e:#}")));
                        }
                        _ => {}
                    }
                }
                if new_second {
                    report(Report::Status { ride, gear: gear.as_ref(), paused })?;
                }
            }
        }
    }
}

/// A change by the rider or a fetch. The next tick writes what follows from it.
fn adjust(ride: &mut Ride, input: Input) {
    match input {
        Input::Skip(block) => ride.skip(block),
        Input::Workout(workout) => {
            ride.start_workout(*workout);
        }
        Input::EndWorkout => {
            ride.end_workout();
        }
        Input::Intensity(percent) => ride.set_intensity(percent),
        Input::Target(steps) => ride.step_target(steps),
        Input::Hold(on) => ride.hold(on),
        Input::HoldStep(steps) => ride.step_hold(steps),
        Input::Turn { junction, way } => ride.choose(junction, way),
        Input::Roads(graph) => {
            if let Some(road) = &mut ride.road {
                road.add_roads(*graph);
            }
        }
        Input::Heights(key, heights) => {
            if let Some(road) = &mut ride.road {
                road.add_heights(key, heights);
            }
        }
        Input::Pause(_) | Input::Quit | Input::Shutdown(_) => {}
    }
}

/// Retries until the trainer is back under control (`true`) or the rider quits.
async fn reconnect(
    trainer: &mut impl Trainer,
    ride: &mut Ride,
    inputs: &mut UnboundedReceiver<Input>,
    paused: &mut bool,
    shutdown: &mut Option<Instant>,
    report: &mut impl FnMut(Report) -> Result<()>,
) -> bool {
    loop {
        let result = {
            let attempt = async {
                sleep(RETRY_DELAY).await;
                trainer.reconnect().await
            };
            tokio::pin!(attempt);
            loop {
                tokio::select! {
                    result = &mut attempt => break result,
                    input = inputs.recv() => match input {
                        Some(Input::Pause(wanted)) => {
                            *paused = wanted;
                            let _ = report(Report::Paused(wanted));
                        }
                        Some(Input::Shutdown(at)) => { *shutdown = Some(at); return false; }
                        Some(Input::Quit) | None => return false,
                        Some(change) => adjust(ride, change),
                    },
                }
            }
        };
        let result = match result {
            Ok(()) => engage(trainer, ride.control()).await,
            failed => failed,
        };
        match result {
            Ok(()) => return true,
            Err(e) => {
                let _ = report(Report::ReconnectFailed(format!("{e:#}")));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control::{GRADE_PCT, TARGET_WATTS};
    use crate::fake::{Fake, Step};
    use crate::ftms::Command;
    use ride_core::profile::Profile;
    use ride_core::route::parse_gpx;
    use ride_core::workout::{Block, Load, Workout};
    use tokio::sync::mpsc::unbounded_channel;

    fn grade_limits() -> (f64, f64) {
        (f64::from(*GRADE_PCT.start()), f64::from(*GRADE_PCT.end()))
    }

    fn describe(report: Report) -> String {
        match report {
            Report::Sampled { .. } => "sample".into(),
            Report::Status { paused, .. } => {
                format!("status{}", if paused { " PAUSED" } else { "" })
            }
            Report::Paused(paused) => format!("paused {paused}"),
            Report::LinkLost(e) => format!("link lost: {e}"),
            Report::ReconnectFailed(e) => format!("reconnect failed: {e}"),
            Report::Reconnected => "reconnected".into(),
            Report::Finished => "route finished".into(),
            Report::NotSaved(e) => format!("not saved: {e}"),
            Report::Saved => "saved again".into(),
            Report::Releasing => "releasing".into(),
            Report::ReleaseRetry => "retrying release".into(),
            Report::Released { ok } => format!("released {ok}"),
            Report::Zoom(steps) => format!("zoom {steps}"),
            Report::Pad(pad) => format!("pad {pad:?}"),
        }
    }

    /// A road heading north that climbs at `grade_pct`.
    fn road(length_m: u32, grade_pct: f64) -> Ride {
        let points: String = (0..=length_m / 10)
            .map(|i| {
                let d = f64::from(i * 10);
                let (lat, ele) = (d / 111_194.93, 500.0 + d * grade_pct / 100.0);
                format!(r#"<trkpt lat="{lat}" lon="7"><ele>{ele}</ele></trkpt>"#)
            })
            .collect();
        let route = parse_gpx(&format!("<gpx><trk><trkseg>{points}</trkseg></trk></gpx>")).unwrap();
        Ride::new(route, Profile::default(), grade_limits()).with_watts((50, 400))
    }

    struct Outcome {
        result: Result<()>,
        samples: Vec<Sample>,
        text: String,
    }

    /// Runs a ride with inputs at the given seconds.
    async fn run(fake: &mut Fake, ride: &mut Ride, inputs: &[(f64, Input)]) -> Outcome {
        let (sender, mut receiver) = unbounded_channel();
        let inputs = inputs.to_vec();
        let keyboard = tokio::spawn(async move {
            let started = Instant::now();
            for (at, input) in inputs {
                tokio::time::sleep_until(started + Duration::from_secs_f64(at)).await;
                let _ = sender.send(input);
            }
            std::future::pending::<()>().await;
        });
        let mut samples = Vec::new();
        let mut text = String::new();
        let result = drive(
            fake,
            ride,
            &mut receiver,
            |s| {
                samples.push(*s);
                Ok(())
            },
            |r| {
                if matches!(r, Report::Sampled { .. }) {
                    return Ok(());
                }
                text += &describe(r);
                text.push('\n');
                Ok(())
            },
        )
        .await;
        keyboard.abort();
        Outcome {
            result,
            samples,
            text,
        }
    }

    /// Short names: "control", "start", "reset" or the grade.
    fn sent(fake: &Fake) -> Vec<String> {
        fake.commands
            .iter()
            .map(|c| match c {
                Command::RequestControl => "control".into(),
                Command::Start => "start".into(),
                Command::Reset => "reset".into(),
                Command::Simulation { grade_pct, .. } => format!("{grade_pct:.1}"),
                Command::TargetPower(watts) => format!("{watts} W"),
            })
            .collect()
    }

    const ENGAGE: [&str; 3] = ["control", "start", "0.0"];
    const RELEASE: [&str; 2] = ["0.0", "reset"];

    fn assert_engaged_and_released(fake: &Fake) {
        let sent = sent(fake);
        assert_eq!(sent[..3], ENGAGE, "{sent:?}");
        assert_eq!(sent[sent.len() - 2..], RELEASE, "{sent:?}");
    }

    /// The commands sent right after each "control" request.
    fn after_each_control(fake: &Fake) -> Vec<Vec<String>> {
        let sent = sent(fake);
        (0..sent.len())
            .filter(|&i| sent[i] == "control")
            .map(|i| sent[i..(i + 3).min(sent.len())].to_vec())
            .collect()
    }

    #[tokio::test(start_paused = true)]
    async fn the_end_of_the_route_does_not_end_the_ride() {
        let (mut fake, mut ride) = (Fake::default(), road(300, 8.0));
        let out = run(&mut fake, &mut ride, &[(199.9, Input::Quit)]).await;
        out.result.unwrap();
        let length = ride.length_m();
        // One sample per second until the rider stops, also past the finish.
        let seconds: Vec<u32> = out.samples.iter().map(|s| s.elapsed_s).collect();
        assert_eq!(seconds, (0..200).collect::<Vec<_>>());
        assert!((out.samples[5].grade_pct - 8.0).abs() < 0.01);
        let last = out.samples.last().unwrap();
        assert!(last.distance_m > length + 500.0, "{}", last.distance_m);
        assert_eq!(last.grade_pct, 0.0);
        assert_eq!(out.text.matches("route finished").count(), 1);
        // 8 %, then flat at the finish, then the release.
        assert_eq!(
            sent(&fake),
            [
                "control", "start", "0.0", "8.0", "0.0", "50 W", "0.0", "reset"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn route_grades_carry_the_riders_wind_coefficient() {
        let mut fake = Fake::default();
        let mut ride = road(500, 8.0);
        run(&mut fake, &mut ride, &[(20.0, Input::Quit)]).await;
        let bytes: Vec<Vec<u8>> = fake.commands.iter().map(|c| c.encode()).collect();
        // CdA 0.32 m² at 1.225 kg/m³ is cw 0.39; the 8 % grade is 800 = 0x0320.
        assert!(
            bytes.contains(&vec![0x11, 0, 0, 0x20, 0x03, 40, 39]),
            "{bytes:?}"
        );
        // Engaging and releasing stay at the light 0.2.
        assert_eq!(bytes[2], [0x11, 0, 0, 0, 0, 40, 20]);
        assert_eq!(bytes[bytes.len() - 2], [0x11, 0, 0, 0, 0, 40, 20]);
    }

    #[tokio::test(start_paused = true)]
    async fn flat_rides_restore_profile_drag_after_start_pause_and_reconnect() {
        let mut fake = Fake::default().at(12.0, Step::Drop);
        let mut ride = road(5000, 0.0);
        ride.profile.crr = 0.006;
        let inputs = [
            (4.0, Input::Pause(true)),
            (7.0, Input::Pause(false)),
            (35.0, Input::Quit),
        ];
        run(&mut fake, &mut ride, &inputs).await.result.unwrap();
        assert_eq!(fake.reconnects, 1);
        let sim: Vec<_> = fake
            .commands
            .iter()
            .filter(|command| matches!(command, Command::Simulation { .. }))
            .map(|command| command.encode())
            .collect();
        let easy = vec![0x11, 0, 0, 0, 0, 40, 20];
        let road = vec![0x11, 0, 0, 0, 0, 60, 39];
        assert_eq!(
            sim.iter().collect::<Vec<_>>(),
            [&easy, &road, &easy, &road, &easy, &road, &easy]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_rest_break_waits_without_ending_or_reconnecting() {
        let mut fake = Fake::default();
        fake.power_w = 0;
        let mut ride = road(5000, 8.0);
        let out = run(&mut fake, &mut ride, &[(60.0, Input::Quit)]).await;
        out.result.unwrap();
        // Never pedalling: nothing is recorded, and the grade stays.
        assert!(out.samples.is_empty());
        assert_eq!(fake.reconnects, 0);
        assert_eq!(
            sent(&fake),
            ["control", "start", "0.0", "8.0", "50 W", "0.0", "reset"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn full_difficulty_on_the_steepest_road_stays_within_limits() {
        let mut fake = Fake::default();
        let mut ride = road(500, 40.0);
        run(&mut fake, &mut ride, &[(20.0, Input::Quit)]).await;
        let highest = fake.commands.iter().filter_map(|c| match c {
            Command::Simulation { grade_pct, .. } => Some(*grade_pct),
            _ => None,
        });
        assert_eq!(highest.fold(f32::MIN, f32::max), 15.0);
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_after_link_loss_uses_the_original_easy_limits() {
        let mut fake = Fake::default().at(5.0, Step::Drop);
        let mut ride = road(5000, 0.0)
            .with_control(Control::Erg)
            .with_watts((80, 200));
        let out = run(&mut fake, &mut ride, &[(10.2, Input::Quit)]).await;
        out.result.unwrap();
        assert_eq!(out.text.matches("released ").count(), 1);
        assert!(
            out.text
                .ends_with("releasing\nretrying release\nreleased true\n"),
            "{}",
            out.text
        );
        assert!(
            sent(&fake).ends_with(
                &[
                    "80 W", "0.0", "reset", "control", "start", "80 W", "0.0", "reset"
                ]
                .map(str::to_string)
            )
        );
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_never_controls_an_unlinked_read_only_ride() {
        let mut fake = Fake::default().at(5.0, Step::Vanish);
        let mut ride = road(5000, 0.0).with_control(Control::None);
        let out = run(&mut fake, &mut ride, &[(10.2, Input::Quit)]).await;
        assert!(out.text.contains("link lost"));
        assert!(out.text.ends_with("released true\n"));
        assert_eq!(fake.release_attempts, 0);
        assert!(fake.commands.is_empty());
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_does_not_take_control_after_a_delayed_shutdown() {
        let mut fake = Fake::default();
        fake.reject = Some(3);
        let stop = Input::Shutdown(Instant::now());
        tokio::time::advance(Duration::from_secs(19)).await;
        let out = run(
            &mut fake,
            &mut road(5000, 0.0).with_control(Control::Sim),
            &[(0.05, stop)],
        )
        .await;
        assert_eq!(sent(&fake)[3..], RELEASE);
        assert_eq!((fake.release_attempts, fake.disconnects), (0, 1));
        // Too late for a second attempt, so none is announced.
        assert!(out.text.ends_with("releasing\nreleased false\n"));
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_survives_a_panicking_progress_report() {
        let mut fake = Fake::default();
        fake.reject = Some(3);
        let (tx, mut rx) = unbounded_channel();
        tx.send(Input::Quit).unwrap();
        let mut ride = road(5000, 0.0).with_control(Control::Sim);
        let result = drive(
            &mut fake,
            &mut ride,
            &mut rx,
            |_| Ok(()),
            |report| {
                assert!(!matches!(report, Report::ReleaseRetry), "broken output");
                Ok(())
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!((fake.release_attempts, fake.disconnects), (1, 1));
        assert!(sent(&fake).ends_with(&RELEASE.map(str::to_string)));
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_is_bounded_and_aborts_before_takeover_on_timeout() {
        let mut fake = Fake::default().at(5.0, Step::Drop);
        fake.release_delay = Duration::from_secs(60);
        let start = Instant::now();
        let out = run(&mut fake, &mut road(5000, 0.0), &[(10.2, Input::Quit)]).await;
        assert!(start.elapsed() < Duration::from_secs(16));
        assert_eq!((fake.release_attempts, fake.disconnects), (1, 1));
        assert_eq!(after_each_control(&fake).len(), 1);
        assert!(out.text.ends_with("released false\n"));
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_still_fits_after_a_bike_that_never_answers() {
        let mut fake = Fake::default().at(5.0, Step::Silent(3));
        // The slowest reconnect that still fits, then a disconnect that hangs.
        fake.release_delay = Duration::from_millis(3900);
        fake.disconnect_delay = crate::REPLY_TIMEOUT;
        let start = Instant::now();
        let out = run(&mut fake, &mut road(5000, 0.0), &[(10.2, Input::Quit)]).await;
        out.result.unwrap();
        assert!(
            out.text
                .ends_with("releasing\nretrying release\nreleased true\n"),
            "{}",
            out.text
        );
        // Reset is still sent on the first attempt.
        assert!(
            sent(&fake).ends_with(
                &[
                    "50 W", "0.0", "reset", "control", "start", "50 W", "0.0", "reset"
                ]
                .map(str::to_string)
            )
        );
        // The app then gives the heart rate strap up to 2 s.
        let strap = Duration::from_secs(2);
        let quit = Duration::from_millis(10_200);
        assert!(start.elapsed() - quit + strap < Duration::from_secs(30));
        assert_eq!(fake.disconnects, 1);
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_at_the_end_of_a_ride_never_scans() {
        let mut fake = Fake::default().at(5.0, Step::Drop);
        fake.forgotten = true;
        let out = run(&mut fake, &mut road(5000, 0.0), &[(10.2, Input::Quit)]).await;
        assert_eq!((fake.release_attempts, fake.reconnects), (1, 0));
        assert!(out.text.ends_with("released false\n"));
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_rejected_first_step_and_partial_control() {
        for (reject, expected, tail) in [
            (None, true, vec!["control", "start", "0.0", "reset"]),
            (Some(Command::RequestControl), false, vec!["control"]),
            (
                Some(Command::Start),
                false,
                vec!["control", "start", "0.0", "reset"],
            ),
            (
                Some(Command::Reset),
                false,
                vec!["control", "start", "0.0", "reset"],
            ),
        ] {
            let mut fake = Fake::default();
            fake.reject = Some(3);
            fake.reject_retry = reject;
            let out = run(
                &mut fake,
                &mut road(5000, 0.0).with_control(Control::Sim),
                &[(0.05, Input::Quit)],
            )
            .await;
            assert_eq!((fake.release_attempts, fake.disconnects), (1, 1));
            assert_eq!(sent(&fake)[3..5], RELEASE);
            assert_eq!(sent(&fake)[5..], tail);
            assert!(out.text.ends_with(&format!("released {expected}\n")));
        }
    }

    #[tokio::test(start_paused = true)]
    async fn release_retry_final_flush_clears_the_save_warning() {
        let (mut fake, mut ride) = (Fake::default(), road(5000, 0.0));
        let (tx, mut rx) = unbounded_channel();
        let ending = std::cell::Cell::new(false);
        let mut notes = Vec::new();
        drive(
            &mut fake,
            &mut ride,
            &mut rx,
            |_| {
                if !ending.get() {
                    tx.send(Input::Quit).unwrap();
                    anyhow::bail!("disk full")
                }
                Ok(())
            },
            |r| {
                if matches!(r, Report::Releasing) {
                    ending.set(true)
                }
                if matches!(r, Report::NotSaved(_) | Report::Saved) {
                    notes.push(describe(r))
                }
                Ok(())
            },
        )
        .await
        .unwrap();
        assert_eq!(notes, ["not saved: disk full", "saved again"]);
    }

    #[tokio::test(start_paused = true)]
    async fn quit_releases() {
        let (mut fake, mut ride) = (Fake::default(), road(5000, 8.0));
        let out = run(&mut fake, &mut ride, &[(5.0, Input::Quit)]).await;
        out.result.unwrap();
        assert_engaged_and_released(&fake);
        assert_eq!(fake.release_attempts, 0);
        assert!(!out.text.contains("released false"));
    }

    #[tokio::test(start_paused = true)]
    async fn a_panic_releases() {
        let (mut fake, mut ride) = (Fake::default(), road(5000, 8.0));
        let (_sender, mut inputs) = unbounded_channel();
        let record = |s: &Sample| {
            assert!(s.elapsed_s < 3, "test panic");
            Ok(())
        };
        let result = drive(&mut fake, &mut ride, &mut inputs, record, |_| Ok(())).await;
        assert!(result.is_err());
        assert_engaged_and_released(&fake);
    }

    /// Rides 20 s while writes fail between the given seconds of the ride.
    async fn ride_with_failing_writes(until: u64) -> (Result<()>, Vec<u32>, Vec<String>) {
        let (mut fake, mut ride) = (Fake::default(), road(5000, 8.0));
        let (sender, mut inputs) = unbounded_channel();
        tokio::spawn(async move {
            sleep(Duration::from_millis(19_500)).await;
            let _ = sender.send(Input::Quit);
        });
        let started = Instant::now();
        let mut saved = Vec::new();
        let mut notes = Vec::new();
        let result = drive(
            &mut fake,
            &mut ride,
            &mut inputs,
            |s| {
                let now = started.elapsed().as_secs();
                anyhow::ensure!(now < 3 || now >= until, "disk full");
                saved.push(s.elapsed_s);
                Ok(())
            },
            |r| {
                if matches!(r, Report::NotSaved(_) | Report::Saved) {
                    notes.push(describe(r));
                }
                Ok(())
            },
        )
        .await;
        assert_engaged_and_released(&fake);
        (result, saved, notes)
    }

    #[tokio::test(start_paused = true)]
    async fn a_failed_write_is_retried_and_does_not_end_the_ride() {
        let (result, saved, notes) = ride_with_failing_writes(10).await;
        result.unwrap();
        assert_eq!(saved, (0..20).collect::<Vec<_>>());
        assert_eq!(notes, ["not saved: disk full", "saved again"]);

        let (result, saved, notes) = ride_with_failing_writes(u64::MAX).await;
        assert!(format!("{:#}", result.unwrap_err()).contains("17 s of the ride"));
        assert_eq!(saved, [0, 1, 2]);
        assert_eq!(notes.len(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn an_output_error_releases() {
        let (mut fake, mut ride) = (Fake::default(), road(5000, 8.0));
        let (_sender, mut inputs) = unbounded_channel();
        let closed = |_: Report| Err(anyhow!("broken pipe"));
        let result = drive(&mut fake, &mut ride, &mut inputs, |_| Ok(()), closed).await;
        assert!(result.is_err());
        assert_engaged_and_released(&fake);
    }

    #[tokio::test(start_paused = true)]
    async fn a_repeated_pause_changes_nothing() {
        let (mut fake, mut ride) = (Fake::default(), road(5000, 8.0));
        let inputs = [
            (1.1, Input::Pause(true)),
            (2.1, Input::Pause(true)),
            (3.1, Input::Quit),
        ];
        let out = run(&mut fake, &mut ride, &inputs).await;
        assert_eq!(out.text.matches("paused true").count(), 1);
        assert_eq!(
            sent(&fake),
            [
                "control", "start", "0.0", "8.0", "0.0", "50 W", "0.0", "reset"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn pause_makes_the_pedals_easy_and_stops_recording() {
        let (mut fake, mut ride) = (Fake::default(), road(5000, 8.0));
        let inputs = [
            // Right after the route grade was written, so the rate limit would block.
            (1.1, Input::Pause(true)),
            (11.1, Input::Pause(false)),
            (14.9, Input::Quit),
        ];
        let out = run(&mut fake, &mut ride, &inputs).await;
        out.result.unwrap();
        assert_eq!(
            sent(&fake),
            [
                "control", "start", "0.0", "8.0", "0.0", "8.0", "50 W", "0.0", "reset"
            ]
        );
        let seconds: Vec<u32> = out.samples.iter().map(|s| s.elapsed_s).collect();
        assert_eq!(seconds, [0, 1, 11, 12, 13, 14]);
        assert!(out.text.contains("PAUSED"));
    }

    #[tokio::test(start_paused = true)]
    async fn every_kind_of_lost_link_reconnects() {
        let silence = Fake::default().at(5.0, Step::Drop);
        let withdrawn = Fake::default().at(5.0, Step::Emit(Event::ControlLost));
        let mut rejected = Fake::default();
        rejected.reject = Some(3); // the first route grade
        for (name, mut fake) in [
            ("silence", silence),
            ("rejected", rejected),
            ("withdrawn", withdrawn),
        ] {
            let mut ride = road(5000, 8.0);
            let out = run(&mut fake, &mut ride, &[(30.0, Input::Quit)]).await;
            out.result.unwrap();
            assert_eq!(fake.reconnects, 1, "{name}");
            assert!(out.text.contains("link lost"), "{name}");
            assert_eq!(after_each_control(&fake), [ENGAGE, ENGAGE], "{name}");
            // The route grade comes back.
            let sent = sent(&fake);
            assert_eq!(
                sent[sent.len() - 4..],
                ["8.0", "50 W", "0.0", "reset"],
                "{name}"
            );
            assert!(!out.text.contains("released false"), "{name}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn silence_is_noticed_only_after_five_seconds() {
        let mut fake = Fake::default().at(5.0, Step::Drop);
        let mut ride = road(5000, 0.0);
        run(&mut fake, &mut ride, &[(9.5, Input::Quit)])
            .await
            .result
            .unwrap();
        assert_eq!(fake.reconnects, 0);
    }

    #[tokio::test(start_paused = true)]
    async fn a_user_pause_survives_a_reconnect() {
        let mut fake = Fake::default().at(5.0, Step::Drop);
        let mut ride = road(5000, 8.0);
        let inputs = [(3.0, Input::Pause(true)), (30.0, Input::Quit)];
        let out = run(&mut fake, &mut ride, &inputs).await;
        assert_eq!(fake.reconnects, 1);
        assert!(out.samples.iter().all(|s| s.elapsed_s <= 3));
        let sent = sent(&fake);
        let again = sent.iter().rposition(|c| c == "control").unwrap();
        assert_eq!(
            sent[again..],
            ["control", "start", "0.0", "50 W", "0.0", "reset"]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_link_clears_the_brakes() {
        let brake = Event::Brake {
            left: true,
            down: true,
        };
        let mut fake = Fake::default()
            .at(1.0, Step::Emit(brake))
            .at(2.0, Step::Emit(Event::ControlLost));
        let mut ride = road(5000, 0.0);
        let out = run(&mut fake, &mut ride, &[(20.0, Input::Quit)]).await;
        // With the brake still held the bike could not move.
        assert!(out.samples.last().unwrap().speed_mps > 5.0);
    }

    #[tokio::test(start_paused = true)]
    async fn the_right_top_buttons_zoom_on_press_only() {
        let press = |name, down| Step::Emit(Event::Button { name, down });
        let mut fake = Fake::default()
            .at(1.0, press("right top front", true))
            .at(1.1, press("right top front", false))
            .at(2.0, press("right top front", true))
            .at(3.0, press("right top back", true))
            .at(3.1, press("right top back", false))
            .at(4.0, press("left top front", true))
            .at(4.5, press("left top back", true))
            .at(5.0, press("right shift 1", true))
            .at(6.0, press("right top back", true))
            .at(6.1, press("right top back", false))
            .at(7.0, press("right top back", true));
        let mut ride = road(5000, 0.0);
        let out = run(&mut fake, &mut ride, &[(10.0, Input::Quit)]).await;
        let zooms: Vec<&str> = out.text.lines().filter(|l| l.starts_with("zoom")).collect();
        assert_eq!(zooms, ["zoom 1", "zoom 2", "zoom 1", "zoom 0", "zoom -1"]);
    }

    #[tokio::test(start_paused = true)]
    async fn configurable_buttons_report_on_press_only_and_once_while_held() {
        let press = |name, down| Step::Emit(Event::Button { name, down });
        let mut fake = Fake::default()
            .press(1.0, "right steer")
            .press(2.0, "left steer")
            // Held: a repeated press counts once.
            .at(3.0, press("right steer", true))
            .at(3.2, press("right steer", true))
            .at(3.4, press("right steer", false))
            .press(4.0, "left top front")
            .press(5.0, "right top front")
            .press(6.0, "right shift 1")
            .press(7.0, "left top back")
            .press(8.0, "right top back");
        let mut ride = road(5000, 0.0);
        let out = run(&mut fake, &mut ride, &[(10.0, Input::Quit)]).await;
        let pads: Vec<&str> = out.text.lines().filter(|l| l.starts_with("pad")).collect();
        assert_eq!(
            pads,
            [
                "pad NextOption",
                "pad PrevOption",
                "pad NextOption",
                "pad LeftFront",
                "pad RightFront",
                "pad LeftBack",
                "pad RightBack",
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_link_forgets_held_buttons() {
        let press = |name, down| Step::Emit(Event::Button { name, down });
        let mut fake = Fake::default()
            .at(1.0, press("right steer", true))
            .at(2.0, Step::Emit(Event::ControlLost))
            .at(10.0, press("right steer", true));
        let mut ride = road(5000, 0.0);
        let out = run(&mut fake, &mut ride, &[(20.0, Input::Quit)]).await;
        assert_eq!(out.text.matches("pad NextOption").count(), 2);
    }

    #[test]
    fn no_brake_or_shift_button_is_configurable() {
        for name in wahoo::BUTTON_NAMES {
            if name.contains("brake") || name.contains("shift") {
                assert_eq!(pad_action(name), None);
                assert_eq!(zoom_step(name), None);
            }
        }
        assert_eq!(pad_action("unknown"), None);
    }

    #[tokio::test(start_paused = true)]
    async fn quit_while_reconnecting_exits_with_instructions() {
        let mut fake = Fake::default().at(5.0, Step::Vanish);
        let mut ride = road(5000, 8.0);
        let out = run(&mut fake, &mut ride, &[(60.0, Input::Quit)]).await;
        out.result.unwrap();
        assert_eq!(fake.reconnects, 0);
        assert!(out.text.contains("reconnect failed"));
        assert_eq!(fake.release_attempts, 1);
        assert!(out.text.contains("released false"));
        // Still tries to release.
        let sent = sent(&fake);
        assert_eq!(sent[sent.len() - 2..], RELEASE);
    }

    /// Blocks of (seconds, watts), 0 W standing for a free block.
    fn workout(blocks: &[(u32, u16)]) -> Ride {
        let blocks = blocks
            .iter()
            .map(|&(seconds, watts)| Block {
                seconds,
                load: if watts == 0 {
                    Load::Free
                } else {
                    Load::Watts(watts.into(), watts.into())
                },
            })
            .collect();
        let workout = Workout {
            name: "test".into(),
            blocks,
        };
        road(5000, 0.0).with_workout(workout)
    }

    /// The climb of a rider at 100 W to a 200 W block.
    const CLIMB: [&str; 6] = ["100 W", "120 W", "140 W", "160 W", "180 W", "200 W"];
    /// The same at the start of a ride: the first average still holds a tick before the
    /// first reading, so it starts a little lower.
    const START: [&str; 6] = ["80 W", "104 W", "128 W", "152 W", "176 W", "200 W"];

    /// A fake whose rider gives 100 W.
    fn rider() -> Fake {
        let mut fake = Fake::default();
        fake.power_w = 100;
        fake
    }
    const WORKOUT_RELEASE: [&str; 3] = ["50 W", "0.0", "reset"];

    #[tokio::test(start_paused = true)]
    async fn a_workout_holds_watts_and_releases_both_modes() {
        let (mut fake, mut ride) = (rider(), workout(&[(10, 200), (10, 300), (10, 0)]));
        let out = run(&mut fake, &mut ride, &[(40.0, Input::Quit)]).await;
        out.result.unwrap();
        let mut expected = ENGAGE.to_vec();
        expected.extend(START);
        // The next block, the free block, then free again after the end.
        expected.extend(["300 W", "0.0"]);
        expected.extend(WORKOUT_RELEASE);
        assert_eq!(sent(&fake), expected);
        assert_eq!(out.text.matches("route finished").count(), 1);
        let laps: Vec<u32> = out.samples.iter().map(|s| s.lap).collect();
        assert_eq!(laps.iter().filter(|&&lap| lap == 0).count(), 10);
        assert_eq!(laps.last(), Some(&3));
    }

    #[tokio::test(start_paused = true)]
    async fn a_workout_pause_is_easy_and_climbs_again() {
        let (mut fake, mut ride) = (rider(), workout(&[(600, 200)]));
        let inputs = [
            (7.1, Input::Pause(true)),
            (60.1, Input::Pause(false)),
            (67.5, Input::Quit),
        ];
        let out = run(&mut fake, &mut ride, &inputs).await;
        let mut expected = ENGAGE.to_vec();
        expected.extend(START);
        // Nothing but easy while paused.
        expected.push("0.0");
        expected.extend(CLIMB);
        expected.extend(WORKOUT_RELEASE);
        assert_eq!(sent(&fake), expected);
        assert!(out.samples.iter().all(|s| !(8..60).contains(&s.elapsed_s)));
    }

    #[tokio::test(start_paused = true)]
    async fn a_stall_eases_the_watts_and_recovery_climbs_back() {
        let mut fake = rider()
            .at(10.0, Step::Cadence(40.0))
            .at(30.0, Step::Cadence(90.0));
        let mut ride = workout(&[(600, 200)]);
        run(&mut fake, &mut ride, &[(40.0, Input::Quit)]).await;
        let mut expected = ENGAGE.to_vec();
        expected.extend(START);
        expected.push("50 W");
        // The rider still gives 100 W, so the climb back starts there.
        expected.extend(CLIMB);
        expected.extend(WORKOUT_RELEASE);
        assert_eq!(sent(&fake), expected);
    }

    #[tokio::test(start_paused = true)]
    async fn a_workout_climbs_again_after_a_reconnect() {
        let mut fake = rider().at(10.0, Step::Drop);
        let mut ride = workout(&[(600, 200)]);
        run(&mut fake, &mut ride, &[(30.0, Input::Quit)]).await;
        assert_eq!(fake.reconnects, 1);
        let sent = sent(&fake);
        let again = sent.iter().rposition(|c| c == "control").unwrap();
        let mut expected = ENGAGE.to_vec();
        // The average starts empty after the loss: the climb begins below the rider's 100 W.
        expected.extend(["60 W", "88 W", "116 W", "144 W", "172 W", "200 W"]);
        expected.extend(WORKOUT_RELEASE);
        assert_eq!(sent[again..], expected);
    }

    #[tokio::test(start_paused = true)]
    async fn a_rejected_watt_target_reconnects_and_still_releases() {
        let mut fake = Fake::default();
        fake.reject = Some(3); // the first watt target
        let mut ride = workout(&[(600, 200)]);
        let out = run(&mut fake, &mut ride, &[(30.0, Input::Quit)]).await;
        assert_eq!(fake.reconnects, 1);
        assert!(out.text.contains("link lost") && !out.text.contains("released false"));
        let sent = sent(&fake);
        assert_eq!(sent[..4], ["control", "start", "0.0", "160 W"], "{sent:?}");
        assert_eq!(sent[sent.len() - 3..], WORKOUT_RELEASE);
    }

    #[tokio::test(start_paused = true)]
    async fn a_panic_or_a_vanished_trainer_still_gets_the_workout_release() {
        let (mut fake, mut ride) = (Fake::default(), workout(&[(600, 200)]));
        let (_sender, mut inputs) = unbounded_channel();
        let record = |s: &Sample| {
            assert!(s.elapsed_s < 8, "test panic");
            Ok(())
        };
        let result = drive(&mut fake, &mut ride, &mut inputs, record, |_| Ok(())).await;
        assert!(result.is_err());
        let text = sent(&fake);
        assert_eq!(text[text.len() - 3..], WORKOUT_RELEASE);

        let mut fake = Fake::default().at(8.0, Step::Vanish);
        let mut ride = workout(&[(600, 200)]);
        let out = run(&mut fake, &mut ride, &[(30.0, Input::Quit)]).await;
        assert!(out.text.contains("released false"));
        let text = sent(&fake);
        assert_eq!(text[text.len() - 3..], WORKOUT_RELEASE);
    }

    #[tokio::test(start_paused = true)]
    async fn skip_and_intensity_change_the_watts_also_while_reconnecting() {
        let mut fake = Fake::default();
        let mut ride = workout(&[(600, 200), (600, 100), (600, 300)]);
        let inputs = [
            (10.0, Input::Skip(0)),
            (10.1, Input::Skip(0)),
            (15.0, Input::Intensity(150)),
            (20.0, Input::Quit),
        ];
        run(&mut fake, &mut ride, &inputs).await;
        let sent_now = sent(&fake);
        assert_eq!(
            sent_now[sent_now.len() - 5..],
            ["100 W", "150 W", "50 W", "0.0", "reset"]
        );
        assert_eq!(ride.position().0, 1);

        let mut fake = Fake::default().at(5.0, Step::Drop);
        let mut ride = workout(&[(600, 200), (600, 100)]);
        // The link is lost from 10 s until about 11 s.
        let inputs = [
            (10.5, Input::Skip(0)),
            (10.6, Input::Intensity(50)),
            (30.0, Input::Quit),
        ];
        run(&mut fake, &mut ride, &inputs).await;
        assert_eq!((ride.position().0, ride.intensity_pct()), (1, 50));
    }

    #[tokio::test(start_paused = true)]
    async fn a_free_target_steps_by_5_percent_of_ftp_and_a_fixed_one_does_not() {
        // Ten clicks within a second write once, then far more than the ceiling.
        let mut inputs: Vec<(f64, Input)> = (0..10)
            .map(|i| (10.0 + f64::from(i) * 0.05, Input::Target(1)))
            .collect();
        inputs.extend([(20.0, Input::Target(127)), (29.9, Input::Quit)]);
        let mut fake = Fake::default();
        let mut ride = road(5000, 8.0).with_target(150, true);
        let out = run(&mut fake, &mut ride, &inputs).await;
        out.result.unwrap();
        let writes = sent(&fake);
        // A rider at 200 W falls to the 150 W target, from the first average: 160 W.
        let climb = ["160 W", "158 W", "156 W", "154 W", "152 W", "150 W"];
        assert_eq!(writes[3..9], climb, "{writes:?}");
        // 10 x 10 W at a 200 W FTP in two writes, then the top of the range.
        assert_eq!(
            writes[9..],
            ["200 W", "250 W", "400 W", "50 W", "0.0", "reset"],
            "{writes:?}"
        );
        assert!(!out.text.contains("route finished"));
        assert_eq!(out.samples[25].target_power_w, Some(400));

        let mut fake = Fake::default();
        let mut ride = road(5000, 8.0).with_target(150, false);
        run(&mut fake, &mut ride, &inputs).await.result.unwrap();
        let writes = sent(&fake);
        assert_eq!(writes[3..9], climb);
        assert_eq!(writes[9..], ["50 W", "0.0", "reset"], "{writes:?}");
    }

    #[tokio::test(start_paused = true)]
    async fn held_watts_start_at_the_riders_power_and_end_flat_then_on_the_grade() {
        let inputs = [
            (10.0, Input::Hold(true)),
            (20.0, Input::HoldStep(2)),
            (30.0, Input::Hold(false)),
            (39.9, Input::Quit),
        ];
        let mut fake = Fake::default();
        let mut ride = road(5000, 8.0);
        run(&mut fake, &mut ride, &inputs).await.result.unwrap();
        // At the rider's 200 W with no step down to the easy watts, +10 W, then flat
        // before the 8 % grade, and the usual release.
        assert_eq!(
            sent(&fake)[2..],
            [
                "0.0", "8.0", "200 W", "210 W", "0.0", "8.0", "50 W", "0.0", "reset"
            ]
        );
    }

    #[tokio::test(start_paused = true)]
    async fn without_erg_a_workout_gets_the_grade_and_without_control_nothing() {
        let workout = || workout(&[(600, 200)]).workout.unwrap();
        let mut fake = Fake::default();
        let mut ride = road(5000, 8.0)
            .with_workout(workout())
            .with_control(Control::Sim);
        let out = run(&mut fake, &mut ride, &[(10.0, Input::Quit)]).await;
        out.result.unwrap();
        assert_eq!(
            sent(&fake),
            ["control", "start", "0.0", "8.0", "0.0", "reset"]
        );
        assert!(out.samples.iter().all(|s| s.target_power_w == Some(200)));

        let mut fake = Fake::default();
        let mut ride = road(5000, 8.0)
            .with_workout(workout())
            .with_control(Control::None);
        let inputs = [
            (3.0, Input::Pause(true)),
            (5.0, Input::Pause(false)),
            (10.0, Input::Quit),
        ];
        let out = run(&mut fake, &mut ride, &inputs).await;
        out.result.unwrap();
        assert!(fake.commands.is_empty());
        assert!(out.text.contains("released true"));
        assert_eq!(out.samples[0].target_power_w, Some(200));
    }

    #[tokio::test(start_paused = true)]
    async fn a_free_ride_follows_the_turns_chosen_while_riding() {
        use ride_core::road::{Bounds, FreeRoad, parse_overpass};
        let text = include_str!("../../core/testdata/overpass-grid.json");
        let graph = parse_overpass(text, Bounds::around(47.0, 8.0, 1000.0)).unwrap();
        // 100 m south of the crossroads at 47 N 8 E, heading north.
        let (road, points) = FreeRoad::start(graph, 47.0 - 100.0 / 111_194.93, 8.0, 0).unwrap();
        let route = FreeRoad::first_route(&points, None).unwrap();
        let mut ride = Ride::new(route, Profile::default(), grade_limits()).with_road(road);
        let mut fake = Fake::default();
        // Left at junction 7, 340 m north, onto a cul-de-sac 200 m long.
        let inputs = [
            (
                2.0,
                Input::Turn {
                    junction: 7,
                    way: 0,
                },
            ),
            (
                2.1,
                Input::Turn {
                    junction: 7,
                    way: 5,
                },
            ),
            (90.0, Input::Quit),
        ];
        let out = run(&mut fake, &mut ride, &inputs).await;
        out.result.unwrap();
        assert!(!out.text.contains("route finished"));
        // West of the main road, on the side road.
        let west = out
            .samples
            .iter()
            .filter(|s| s.lng.unwrap() < 8.0 - 0.001)
            .count();
        assert!(west > 10, "{west}");
        assert!(ride.length_m() > 600.0 && !ride.route_done());
    }

    /// An input that starts a workout of (seconds, watts) blocks.
    fn start(blocks: &[(u32, u16)]) -> Input {
        Input::Workout(Box::new(workout(blocks).workout.unwrap()))
    }

    /// Whether every command stays within the limits of `control.rs`.
    fn within_limits(fake: &Fake) -> bool {
        fake.commands.iter().all(|c| match c {
            Command::TargetPower(w) => TARGET_WATTS.contains(w),
            Command::Simulation { grade_pct, .. } => GRADE_PCT.contains(grade_pct),
            _ => true,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn workouts_started_and_ended_mid_ride_leave_the_bike_easy_and_flat() {
        // After each of: start, end, a second start, quit mid-workout.
        let mut fake = rider();
        let mut ride = road(5000, 8.0);
        let inputs = [
            (5.0, start(&[(600, 200)])),
            // A second start while one runs does nothing.
            (6.0, start(&[(600, 300)])),
            (20.0, Input::EndWorkout),
            (21.0, Input::EndWorkout),
            (30.0, start(&[(5, 150), (600, 250)])),
            (50.0, Input::Quit),
        ];
        let out = run(&mut fake, &mut ride, &inputs).await;
        out.result.unwrap();
        let sent = sent(&fake);
        // Watts never go straight to a grade: flat first, then the road a second later.
        for (i, pair) in sent.windows(2).enumerate() {
            let watts_then_grade = pair[0].ends_with(" W") && !pair[1].ends_with(" W");
            if watts_then_grade && pair[1] != "reset" {
                assert_eq!(pair[1], "0.0", "{sent:?} at {i}");
            }
        }
        let ended = sent.iter().position(|c| c == "200 W").unwrap();
        assert_eq!(sent[ended + 1..ended + 3], ["0.0", "8.0"], "{sent:?}");
        assert!(sent.contains(&"250 W".to_string()), "{sent:?}");
        assert!(!sent.contains(&"300 W".to_string()), "{sent:?}");
        assert_eq!(sent[sent.len() - 3..], WORKOUT_RELEASE, "{sent:?}");
        assert!(within_limits(&fake));
        assert!(!out.text.contains("released false"));
        // Laps: the road, workout 1 (ended), the ride between, workout 2 (2 blocks, 20 s in).
        let mut laps: Vec<u32> = out.samples.iter().map(|s| s.lap).collect();
        laps.dedup();
        assert_eq!(laps, [0, 1, 2, 3, 4]);
        assert_eq!(out.text.matches("route finished").count(), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_workout_started_mid_ride_ramps_from_the_riders_power_after_pause_and_reconnect() {
        let mut fake = rider().at(40.0, Step::Drop);
        let mut ride = road(5000, 0.0);
        let inputs = [
            (5.0, start(&[(600, 200)])),
            (15.0, Input::Pause(true)),
            (20.0, Input::Pause(false)),
            (60.0, Input::Quit),
        ];
        run(&mut fake, &mut ride, &inputs).await.result.unwrap();
        assert_eq!(fake.reconnects, 1);
        let sent = sent(&fake);
        let start = sent.iter().position(|c| c.ends_with(" W")).unwrap();
        // From the rider's 100 W: no drop to 50 W.
        assert_eq!(sent[start..start + 6], CLIMB, "{sent:?}");
        // After the pause: easy, then the climb again from the rider's power.
        let paused = sent
            .iter()
            .position(|c| c == "0.0" && sent[..start].iter().all(|c| c != "x"));
        assert!(paused.is_some());
        let resumed = sent[start + 6..].iter().position(|c| c == "100 W").unwrap();
        assert_eq!(sent[start + 6 + resumed - 1], "0.0", "{sent:?}");
        // After the lost link, from a power average that began again.
        let again = sent.iter().rposition(|c| c == "control").unwrap();
        let first: u16 = sent[again + 3].trim_end_matches(" W").parse().unwrap();
        assert!((50..=100).contains(&first), "{sent:?}");
        assert_eq!(sent[sent.len() - 3..], WORKOUT_RELEASE);
        assert!(within_limits(&fake));
    }

    #[tokio::test(start_paused = true)]
    async fn a_workout_on_a_trainer_without_erg_gets_grades_and_one_without_control_nothing() {
        let mut fake = Fake::default();
        fake.control = Control::Sim;
        let mut ride = road(5000, 8.0).with_control(Control::Sim);
        let inputs = [
            (5.0, start(&[(600, 200)])),
            (15.0, Input::EndWorkout),
            (20.0, start(&[(600, 100)])),
            (30.0, Input::Quit),
        ];
        let out = run(&mut fake, &mut ride, &inputs).await;
        out.result.unwrap();
        assert!(
            fake.commands
                .iter()
                .all(|c| !matches!(c, Command::TargetPower(_)))
        );
        assert_eq!(
            sent(&fake),
            ["control", "start", "0.0", "8.0", "0.0", "reset"]
        );
        // The target is shown and recorded all the same, and not between the workouts.
        let target = |second: usize| out.samples[second].target_power_w;
        assert_eq!(
            (target(10), target(17), target(25)),
            (Some(200), None, Some(100))
        );

        let mut fake = Fake::default();
        let mut ride = road(5000, 8.0).with_control(Control::None);
        let inputs = [
            (5.0, start(&[(600, 200)])),
            (15.0, Input::EndWorkout),
            (20.0, Input::Quit),
        ];
        let out = run(&mut fake, &mut ride, &inputs).await;
        out.result.unwrap();
        assert!(fake.commands.is_empty());
        assert_eq!(out.samples[10].target_power_w, Some(200));
    }

    #[tokio::test(start_paused = true)]
    async fn an_erg_target_ride_refuses_a_workout_and_its_end() {
        let mut fake = Fake::default();
        let mut ride = road(5000, 0.0).with_target(150, false);
        let inputs = [
            (5.0, start(&[(600, 300)])),
            (6.0, Input::EndWorkout),
            (20.0, Input::Quit),
        ];
        run(&mut fake, &mut ride, &inputs).await.result.unwrap();
        let sent = sent(&fake);
        assert!(!sent.contains(&"300 W".to_string()), "{sent:?}");
        assert_eq!(sent[sent.len() - 3..], WORKOUT_RELEASE);
        assert_eq!(ride.target_w(), Some(150));
    }
}
