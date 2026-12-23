//! `report`: one text file about a trainer that does not work, for its owner to send.
//!
//! The control test changes real resistance on a person. Its commands are awaited in full,
//! and once the first is sent, every way out leads through the release.

use crate::{create_private, lock_trainer, say};
use anyhow::{Context, Result, bail};
use std::fmt::Display;
use std::fs::File;
use std::io::{Write, stderr, stdout};
use std::path::Path;
use std::pin::{Pin, pin};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::error::Elapsed;
use tokio::time::{Instant, timeout_at};
use trainer::control::{
    EASY_WATTS, FALLBACKS, recover, release, rescue_easy, simulation, target_power,
};
use trainer::ftms::{self, Command, uuid16};
use trainer::shutdown::Shutdown;
use trainer::{Decoder, Ftms, Trainer, Uuid};

/// Device name, system ID, serial number and heart rate: never subscribed, read or written.
const EXCLUDED: [Uuid; 4] = [
    uuid16(0x2A00),
    uuid16(0x2A23),
    uuid16(0x2A25),
    uuid16(0x2A37),
];
const DEVICE_INFO: [(&str, Uuid); 4] = [
    ("manufacturer", uuid16(0x2A29)),
    ("model", uuid16(0x2A24)),
    ("hardware", uuid16(0x2A27)),
    ("firmware", uuid16(0x2A26)),
];
const FTMS_VALUES: [(&str, Uuid); 4] = [
    ("features", ftms::FEATURE),
    ("inclination range", uuid16(0x2AD5)),
    ("resistance range", uuid16(0x2AD6)),
    ("power range", ftms::POWER_RANGE),
];
const TREADMILL_DATA: Uuid = uuid16(0x2ACD);
/// Fitness machine, cycling power, and speed and cadence.
const CYCLING_SERVICES: [Uuid; 3] = [ftms::SERVICE, uuid16(0x1818), uuid16(0x1816)];
const STEP: Duration = Duration::from_secs(15);
const AFTER_COMMAND: Duration = Duration::from_secs(5);
/// For the second release attempt, as at the end of a ride.
const RECOVERY: Duration = Duration::from_secs(16);
const MAX_TEST_WATTS: i16 = 100;
const MAX_TEXT: usize = 64;

const INTRO: &str = "Velocal Ride device report

This writes one text file about your trainer: its name without the ID, its model and
firmware, its Bluetooth services and the raw values it sends. These include power and
cadence, and heart rate if the trainer passes it on. Nothing is sent anywhere.

Close Velocal Ride, Zwift, the Wahoo app and similar apps now, also on your phone.
Turn the pedals once to wake the trainer.
";
const HEADER: &str = "Contains power and cadence, and heart rate if the trainer passes it on.
Left out: serial number, Bluetooth address, the ID in the name, other devices.
Maker-specific raw values can hold more. Read this file before you send it.";
const CONTROL_TEST: &str = "
Control test (optional). The resistance will change slightly: flat, a 2 % climb, then
the lowest watts. Pedal gently. Press Ctrl-C at any time to stop: the trainer is then
made easy and released. Do not close this window before that is done.";

/// A trainer whose notifications can also be read undecoded.
trait Raw: Trainer {
    /// `None` after a while without data on a working connection.
    async fn raw(&mut self) -> Result<Option<(Uuid, Vec<u8>)>>;
}

impl Raw for Ftms {
    async fn raw(&mut self) -> Result<Option<(Uuid, Vec<u8>)>> {
        match self.next_raw().await {
            Ok(n) => Ok(Some((n.uuid, n.value))),
            Err(e) if e.is::<Elapsed>() && self.connected().await => Ok(None),
            Err(e) => Err(e.context("connection lost")),
        }
    }
}

/// The file. Written as it goes, so an abort leaves everything up to then.
struct Report {
    file: File,
    started: Instant,
    decoder: Decoder,
}

impl Report {
    fn create(path: &Path) -> Result<Self> {
        Ok(Self {
            file: create_private(path)?,
            started: Instant::now(),
            decoder: Decoder::default(),
        })
    }

    /// Error texts of the system can hold a Bluetooth address, so every line is masked.
    fn line(&mut self, text: impl Display) -> Result<()> {
        writeln!(self.file, "{}", mask_addresses(&text.to_string())).context("write the report")
    }

    /// The same line on screen and in the file.
    fn show(&mut self, text: impl Display) -> Result<()> {
        say(&mut stdout(), &text);
        self.line(text)
    }

    fn notification(&mut self, uuid: Uuid, value: &[u8]) -> Result<()> {
        if EXCLUDED.contains(&uuid) {
            return Ok(());
        }
        let now_s = self.started.elapsed().as_secs_f32();
        let event = match self.decoder.decode(now_s, uuid, value) {
            Some(event) => format!("  {event:?}"),
            None => String::new(),
        };
        self.line(format_args!("{now_s:.3} {uuid} {}{event}", hex(value)))
    }
}

fn hex(value: &[u8]) -> String {
    value.iter().map(|b| format!("{b:02x}")).collect()
}

/// Text from a device: one short line without control characters.
fn clean(text: &str) -> String {
    let text = text.replace(char::is_control, " ");
    let words: Vec<_> = text.split_whitespace().collect();
    words.join(" ").chars().take(MAX_TEXT).collect()
}

/// Hides the ID many trainers have in their name.
fn mask_name(name: &str) -> String {
    let id = |word: &str| {
        word.chars().count() >= 4
            && (word.contains(char::is_numeric) || word.chars().all(|c| c.is_ascii_hexdigit()))
    };
    let name = clean(name);
    let words: Vec<_> = name
        .split(' ')
        .map(|word| if id(word) { "####" } else { word })
        .collect();
    words.join(" ")
}

/// Hides Bluetooth addresses, also as Linux writes them in names and object paths.
fn mask_addresses(text: &str) -> String {
    let mut chars: Vec<char> = text.chars().collect();
    let mut at = 0;
    while at + 17 <= chars.len() {
        let address = chars[at..at + 17].iter().enumerate().all(|(i, c)| {
            if i % 3 == 2 {
                ":-_".contains(*c)
            } else {
                c.is_ascii_hexdigit()
            }
        });
        if address {
            chars.splice(at..at + 17, "####".chars());
        }
        at += 1;
    }
    chars.into_iter().collect()
}

pub async fn command() -> Result<()> {
    let seconds = SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs();
    let path = std::env::current_dir()?.join(format!("velocal-device-report-{seconds}.txt"));
    let mut report = Report::create(&path)?;
    say(&mut stdout(), INTRO);
    report.line(format_args!(
        "Velocal Ride device report\n{HEADER}\n\nversion {}, {} {}",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH,
    ))?;

    if let Err(e) = run(&mut report, &mut lines()).await {
        report.show(format_args!("ended early: {e:#}"))?;
    }
    say(
        &mut stdout(),
        format_args!(
            "\nThe report is here:\n  {}\nPlease open it and read it before you send it to us.",
            path.display()
        ),
    );
    Ok(())
}

/// What the user types.
fn lines() -> UnboundedReceiver<String> {
    let (sender, lines) = unbounded_channel();
    // A plain thread: a blocked read must not keep the program from exiting.
    std::thread::spawn(move || {
        for line in std::io::stdin().lines().map_while(Result::ok) {
            if sender.send(line).is_err() {
                break;
            }
        }
    });
    lines
}

/// `None` when the input has ended.
async fn ask(lines: &mut UnboundedReceiver<String>, question: &str) -> Option<String> {
    // Whatever was typed earlier does not answer this question.
    while lines.try_recv().is_ok() {}
    say(&mut stdout(), question);
    Some(lines.recv().await?.trim().to_owned())
}

async fn run(report: &mut Report, lines: &mut UnboundedReceiver<String>) -> Result<()> {
    say(&mut stdout(), "Searching for 10 seconds ...");
    let adapter = trainer::adapter().await?;
    let mut found = trainer::scan_all(&adapter).await.context("scan failed")?;
    // Linux names an unnamed device after its address.
    let named = |name: &str| !["", "(unnamed)", "####"].contains(&&*mask_addresses(&clean(name)));
    found.retain(|f| f.trainer || named(&f.name));
    found.sort_by_key(|f| !f.trainer);
    let machines = found.iter().filter(|f| f.trainer).count();
    report.line(format_args!(
        "found: {machines} fitness machine(s), {} other named device(s)",
        found.len() - machines
    ))?;
    if found.is_empty() {
        bail!("no device found. Is Bluetooth on and the trainer awake?");
    }
    for (i, f) in found.iter().enumerate() {
        let kind = if f.trainer { "  (fitness machine)" } else { "" };
        say(
            &mut stdout(),
            format_args!("{:>3}  {}{kind}", i + 1, clean(&f.name)),
        );
    }
    let picked = loop {
        let answer = ask(lines, "Type the number of your trainer and press Enter:")
            .await
            .context("no trainer was picked")?;
        match answer.parse::<usize>() {
            Ok(n) if (1..=found.len()).contains(&n) => break found.swap_remove(n - 1),
            _ => say(&mut stdout(), "That number is not in the list."),
        }
    };

    let name = mask_name(&picked.name);
    report.show(format_args!("name: {name}"))?;
    say(
        &mut stdout(),
        "Please check that line. If it shows a person's name, remove it from the file later.",
    );
    for service in &picked.services {
        report.line(format_args!("advertised service: {service}"))?;
    }
    say(&mut stdout(), "Connecting ...");
    let mut trainer = Ftms::connect(adapter, &name, picked.peripheral).await?;
    let result = session(&mut trainer, report, lines).await;
    let disconnected = trainer.disconnect().await;
    result.and(disconnected)
}

async fn session(
    trainer: &mut Ftms,
    report: &mut Report,
    lines: &mut UnboundedReceiver<String>,
) -> Result<()> {
    // Registered before taking control, so no signal can skip the release.
    let mut shutdown = Shutdown::register()?;
    let mut stop = pin!(shutdown.wait());
    tokio::select! {
        r = observe(trainer, report, lines) => r?,
        _ = &mut stop => bail!("stopped by the user"),
    }
    let uuids: Vec<Uuid> = trainer.characteristics().iter().map(|c| c.1).collect();
    if let Some(reason) = no_control_test(&uuids) {
        return report.show(format_args!("control test: skipped, {reason}"));
    }
    control_test(trainer, report, lines, stop, lock_trainer).await
}

/// Why a device with these characteristics gets no control test. Start can move the belt
/// of a treadmill, which has a Control Point too.
fn no_control_test(uuids: &[Uuid]) -> Option<&'static str> {
    if !uuids.contains(&ftms::CONTROL_POINT) {
        return Some("no Control Point");
    }
    let bike = uuids.contains(&ftms::INDOOR_BIKE_DATA) && !uuids.contains(&TREADMILL_DATA);
    (!bike).then_some("not a bike trainer")
}

/// Whether to subscribe. Of the standard services only those for cycling: a wrongly picked
/// scale or blood pressure monitor must not be recorded. Maker-specific ones all count, also
/// those with a short number assigned to a company, such as Zwift's 0xFC82.
fn recorded(service: Uuid, uuid: Uuid) -> bool {
    let standard = (uuid16(0x1800)..=uuid16(0x18FF)).contains(&service);
    (!standard || CYCLING_SERVICES.contains(&service))
        && !EXCLUDED.contains(&uuid)
        // The first command subscribes to the Control Point itself.
        && uuid != ftms::CONTROL_POINT
}

/// Everything that needs no control of the trainer.
async fn observe(
    trainer: &mut Ftms,
    report: &mut Report,
    lines: &mut UnboundedReceiver<String>,
) -> Result<()> {
    report.line("\nservice, characteristic, properties")?;
    let characteristics = trainer.characteristics();
    for (service, uuid, properties) in &characteristics {
        report.line(format_args!("{service} {uuid} {properties}"))?;
    }
    report.line("")?;
    for (label, uuid) in DEVICE_INFO {
        let value = trainer.read(uuid).await;
        report.line(format_args!(
            "{label}: {}",
            shown(value, |v| clean(&String::from_utf8_lossy(v)))
        ))?;
    }
    for (label, uuid) in FTMS_VALUES {
        let value = trainer.read(uuid).await;
        report.line(format_args!("{label}: {}", shown(value, hex)))?;
    }
    match trainer.control().await {
        Ok((control, (low, high))) => {
            report.line(format_args!(
                "understood as: {control:?}, {low} to {high} W"
            ))?;
        }
        Err(e) => report.line(format_args!("understood as: {e:#}"))?,
    }

    for (service, uuid, properties) in &characteristics {
        let notifies = properties.contains("NOTIFY") || properties.contains("INDICATE");
        if notifies
            && recorded(*service, *uuid)
            && let Err(e) = trainer.subscribe(*uuid).await
        {
            report.line(format_args!("not subscribed: {uuid}: {e:#}"))?;
        }
    }

    let _ = ask(lines, "\nGet on the bike, then press Enter.").await;
    for step in [
        "pedal gently",
        "keep pedalling and change gears",
        "press every other button once",
    ] {
        report.show(format_args!("\n{} s: {step}", STEP.as_secs()))?;
        record(trainer, report, STEP).await?;
    }
    Ok(())
}

fn shown(value: Result<Option<Vec<u8>>>, text: impl Fn(&[u8]) -> String) -> String {
    match value {
        Ok(Some(value)) => text(&value),
        Ok(None) => "not offered".into(),
        Err(e) => format!("{e:#}"),
    }
}

/// Writes all notifications for `length`. Fails when the connection is lost.
async fn record(trainer: &mut impl Raw, report: &mut Report, length: Duration) -> Result<()> {
    let end = Instant::now() + length;
    let mut count = 0;
    while let Ok(raw) = timeout_at(end, trainer.raw()).await {
        if let Some((uuid, value)) = raw? {
            report.notification(uuid, &value)?;
            count += 1;
        }
    }
    report.line(format_args!("{count} notification(s)"))
}

/// Asks, then sends a few careful commands and always releases. `stop` ends it early.
async fn control_test<L>(
    trainer: &mut impl Raw,
    report: &mut Report,
    lines: &mut UnboundedReceiver<String>,
    mut stop: Pin<&mut impl Future<Output = ()>>,
    lock: impl FnOnce() -> Result<L>,
) -> Result<()> {
    say(&mut stdout(), CONTROL_TEST);
    let answer = tokio::select! {
        answer = ask(lines, "Type yes to start, or press Enter to skip:") => answer,
        _ = &mut stop => None,
    };
    if !answer.is_some_and(|a| a.eq_ignore_ascii_case("yes")) {
        return report.show("\ncontrol test: not wanted");
    }
    let _held = match lock() {
        Ok(held) => held,
        Err(e) => {
            // On screen only: the text can hold a path with the user's name.
            say(&mut stderr(), format_args!("{e:#}"));
            return report.show("\ncontrol test: skipped, the trainer is in use by another ride");
        }
    };
    // Read before taking control: a slow answer must not delay the release.
    let mut easy = rescue_easy(trainer).await;
    report.show("\ncontrol test")?;
    let mut commands = vec![
        Command::RequestControl,
        Command::Start,
        simulation(0.0),
        simulation(2.0),
    ];
    let lowest = easy.iter().find_map(|command| match command {
        Command::TargetPower(watts) => Some(*watts),
        _ => None,
    });
    match lowest {
        Some(watts) if watts > MAX_TEST_WATTS => {
            easy.retain(|command| !matches!(command, Command::TargetPower(_)));
            report.line(format_args!("watts step skipped: the lowest is {watts} W"))?;
        }
        // Also tried without advertised watts, which can be wrong.
        _ => commands.push(target_power(lowest.unwrap_or(EASY_WATTS))),
    }

    // No `?` from here to the end of the release.
    let result = send(trainer, report, &commands, stop).await;
    let first = release(trainer, &easy).await;
    // After a missing answer, a late one could have confirmed the release: only a new
    // connection can tell.
    let released = (first && result.is_ok())
        || recover(trainer, &easy, Instant::now() + RECOVERY, false).await;
    if !released {
        say(&mut stderr(), FALLBACKS);
    }
    let outcome = if released { "" } else { "NOT " };
    let written = report.show(format_args!("release: {outcome}confirmed"));
    result.and(written)
}

/// Sends each command and writes the answer and the next notifications. An error means that
/// later answers cannot be trusted; a rejection or `stop` is none.
async fn send(
    trainer: &mut impl Raw,
    report: &mut Report,
    commands: &[Command],
    mut stop: Pin<&mut impl Future<Output = ()>>,
) -> Result<()> {
    for &command in commands {
        let sent = Instant::now();
        let answer = trainer.command(command).await;
        let ms = sent.elapsed().as_millis();
        match answer {
            Ok(()) => report.show(format_args!("{command:?}: accepted ({ms} ms)"))?,
            Err(e) => {
                let text = format!("{e:#}");
                report.show(format_args!("{text} ({ms} ms)"))?;
                // A rejection is an answer. After anything else, a late reply could be taken
                // for the next command's.
                if !text.contains(" rejected: ") {
                    bail!("control test stopped after a command without an answer");
                }
            }
        }
        tokio::select! {
            r = record(trainer, report, AFTER_COMMAND) => r?,
            _ = &mut stop => return report.show("stopped by the user"),
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_core::ride::Control;
    use std::future::pending;
    use std::path::PathBuf;
    use tokio::time::{sleep, timeout};
    use trainer::fake::{Fake, Step};

    impl Raw for Fake {
        async fn raw(&mut self) -> Result<Option<(Uuid, Vec<u8>)>> {
            let bike = vec![0x44, 0, 0xB8, 0x0B, 0xB4, 0, 0xC8, 0];
            match timeout(Duration::from_secs(5), self.next()).await {
                Ok(event) => event.map(|_| Some((ftms::INDOOR_BIKE_DATA, bike))),
                Err(_) => Ok(None),
            }
        }
    }

    fn scratch(name: &str) -> (Report, PathBuf) {
        let file = format!("vt-{}-report-{name}.txt", std::process::id());
        let path = std::env::temp_dir().join(file);
        let _ = std::fs::remove_file(&path);
        (Report::create(&path).unwrap(), path)
    }

    fn text(path: &Path) -> String {
        let text = std::fs::read_to_string(path).unwrap();
        std::fs::remove_file(path).unwrap();
        text
    }

    /// Runs the control test with `answer` typed after the question.
    async fn test(
        fake: &mut Fake,
        name: &str,
        answer: &str,
        stop: impl Future<Output = ()>,
        lock: Result<()>,
    ) -> (Result<()>, String) {
        let (mut report, path) = scratch(name);
        let (sender, mut lines) = unbounded_channel();
        // Typed too early, so it must not count.
        sender.send("yes".into()).unwrap();
        let typed = async {
            sleep(Duration::from_millis(1)).await;
            sender.send(answer.into()).unwrap();
        };
        let stop = pin!(stop);
        let run = control_test(fake, &mut report, &mut lines, stop, || lock);
        let (result, ()) = tokio::join!(run, typed);
        (result, text(&path))
    }

    /// The opcodes sent. 0 control, 7 start, 17 grade, 5 watts, 1 reset.
    fn sent(fake: &Fake) -> Vec<u8> {
        fake.commands.iter().map(|c| c.encode()[0]).collect()
    }

    const RELEASE: [u8; 3] = [5, 17, 1];

    #[test]
    fn names_lose_their_id_and_device_text_is_one_short_line() {
        for (name, masked) in [
            ("KICKR BIKE SHIFT 1A2B", "KICKR BIKE SHIFT ####"),
            ("KICKR BIKE SHIFT ABCD", "KICKR BIKE SHIFT ####"),
            ("KICKR 1A2B BIKE", "KICKR #### BIKE"),
            ("KICKR BIKE", "KICKR BIKE"),
            ("NEO 2T", "NEO 2T"),
            ("Neo\u{1b}[2J\r\n 12345\0", "Neo [2J ####"),
            ("1A2B", "####"),
            ("", ""),
        ] {
            assert_eq!(mask_name(name), masked);
        }
        assert_eq!(clean(&"x".repeat(500)).len(), MAX_TEXT);
        assert_eq!(
            mask_addresses("no /org/bluez/hci0/dev_C0_FF_EE_00_11_22/a, c0:ff:ee:00:11:22 é"),
            "no /org/bluez/hci0/dev_####/a, #### é"
        );
        let uuid = ftms::INDOOR_BIKE_DATA.to_string();
        assert_eq!(mask_addresses(&uuid), uuid);
    }

    #[test]
    fn only_a_bike_with_a_control_point_gets_the_control_test() {
        let (bike, treadmill) = (ftms::INDOOR_BIKE_DATA, uuid16(0x2ACD));
        let control = ftms::CONTROL_POINT;
        assert_eq!(no_control_test(&[bike, control]), None);
        for uuids in [
            &[treadmill, control][..],
            &[bike, treadmill, control],
            &[control],
            &[bike],
        ] {
            assert!(no_control_test(uuids).is_some(), "{uuids:?}");
        }
    }

    #[test]
    fn standard_services_other_than_cycling_are_not_recorded() {
        let value = uuid16(0x2A35);
        for service in [0x1826, 0x1818, 0x1816, 0xFC82] {
            assert!(recorded(uuid16(service), value), "{service:#x}");
        }
        let maker = Uuid::from_u128(0xa026ee0b_0a7d_4ab3_97fa_f1500f9feb8b);
        assert!(recorded(maker, value));
        // Heart rate, blood pressure, location, weight.
        for service in [0x180D, 0x1810, 0x1819, 0x181D] {
            assert!(!recorded(uuid16(service), value), "{service:#x}");
        }
        for uuid in EXCLUDED.into_iter().chain([ftms::CONTROL_POINT]) {
            assert!(!recorded(ftms::SERVICE, uuid));
        }
    }

    #[test]
    fn excluded_characteristics_never_reach_the_file() {
        let (mut report, path) = scratch("excluded");
        for uuid in EXCLUDED {
            report.notification(uuid, b"secret").unwrap();
        }
        report.notification(ftms::STATUS, &[0xFF]).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        let text = text(&path);
        assert_eq!(text.lines().count(), 1, "{text}");
        assert!(text.contains(" ff  ControlLost"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_finished_control_test_releases() {
        let mut fake = Fake::default();
        let (result, text) = test(&mut fake, "ok", "yes", pending(), Ok(())).await;
        result.unwrap();
        assert_eq!(sent(&fake), [0, 7, 17, 17, 5, 5, 17, 1]);
        assert!(text.contains("TargetPower(50): accepted (0 ms)"), "{text}");
        assert!(text.contains("release: confirmed"), "{text}");
        // A trainer whose lowest target is too hard for the test.
        let mut fake = Fake::default();
        fake.erg_range = (120, 400);
        let (_, text) = test(&mut fake, "hard", "yes", pending(), Ok(())).await;
        assert_eq!(sent(&fake), [0, 7, 17, 17, 17, 1]);
        assert!(text.contains("lowest is 120 W"), "{text}");
        // Grade only: watts are tried once, but not used for the release.
        let mut fake = Fake::default();
        fake.control = Control::Sim;
        fake.erg_range = (120, 400);
        let (_, text) = test(&mut fake, "grade", "yes", pending(), Ok(())).await;
        assert_eq!(sent(&fake), [0, 7, 17, 17, 5, 17, 1]);
        assert!(text.contains("TargetPower(50) rejected"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_rejected_command_is_written_and_the_test_goes_on_to_the_release() {
        for rejected in 0..5 {
            let mut fake = Fake::default();
            fake.reject = Some(rejected);
            let name = format!("rejected-{rejected}");
            let (result, text) = test(&mut fake, &name, "yes", pending(), Ok(())).await;
            result.unwrap();
            assert_eq!(sent(&fake), [0, 7, 17, 17, 5, 5, 17, 1]);
            assert!(text.contains("rejected: operation failed (0 ms)"), "{text}");
        }
    }

    #[tokio::test(start_paused = true)]
    async fn an_unanswered_command_ends_the_test_and_releases() {
        let mut fake = Fake::default();
        fake.unanswered = 1;
        let (result, text) = test(&mut fake, "silent", "yes", pending(), Ok(())).await;
        assert!(result.is_err());
        // The release, then all of it again on a new connection.
        assert_eq!(sent(&fake), [0, 5, 17, 1, 0, 7, 5, 17, 1]);
        assert_eq!(fake.release_attempts, 1);
        assert!(text.contains("no response to RequestControl"), "{text}");
        assert!(text.contains("(5000 ms)"), "{text}");
        assert!(text.contains("release: confirmed"), "{text}");
        // The climb gets no answer: its late reply could confirm the first release.
        let mut fake = Fake::default().at(14.0, Step::Silent(1));
        fake.forgotten = true;
        let (_, text) = test(&mut fake, "late", "yes", pending(), Ok(())).await;
        assert_eq!(sent(&fake), [0, 7, 17, 17, 5, 17, 1]);
        assert!(text.contains("release: NOT confirmed"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn a_lost_connection_is_released_after_a_direct_reconnect() {
        // During the climb.
        let mut fake = Fake::default().at(17.0, Step::Drop);
        let (result, text) = test(&mut fake, "lost", "yes", pending(), Ok(())).await;
        assert!(result.is_err());
        assert_eq!(fake.release_attempts, 1);
        assert!(sent(&fake).ends_with(&RELEASE));
        assert!(text.contains("release: confirmed"), "{text}");
        // Never back: said so.
        let mut fake = Fake::default().at(17.0, Step::Vanish);
        let (_, text) = test(&mut fake, "gone", "yes", pending(), Ok(())).await;
        assert!(text.contains("release: NOT confirmed"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn ctrl_c_ends_the_test_and_releases() {
        // During the climb.
        let mut fake = Fake::default();
        let stop = sleep(Duration::from_secs(17));
        let (result, text) = test(&mut fake, "stop", "yes", stop, Ok(())).await;
        result.unwrap();
        assert_eq!(fake.release_attempts, 0);
        assert!(text.contains("stopped by the user"), "{text}");
        assert_eq!(sent(&fake), [0, 7, 17, 17, 5, 17, 1]);
        assert!(text.contains("release: confirmed"), "{text}");
    }

    #[tokio::test(start_paused = true)]
    async fn nothing_is_sent_without_yes_or_while_another_program_rides() {
        for answer in ["", "no", "yes please"] {
            let mut fake = Fake::default();
            let (result, _) = test(&mut fake, "no", answer, pending(), Ok(())).await;
            result.unwrap();
            assert!(fake.commands.is_empty(), "{answer}");
        }
        let mut fake = Fake::default();
        let stop = std::future::ready(());
        test(&mut fake, "stopped", "yes", stop, Ok(()))
            .await
            .0
            .unwrap();
        assert!(fake.commands.is_empty());
        let locked = Err(anyhow::anyhow!("open /Users/someone/rides.lock"));
        let (_, text) = test(&mut fake, "locked", "yes", pending(), locked).await;
        assert!(fake.commands.is_empty());
        assert!(!text.contains("someone"), "{text}");
    }
}
