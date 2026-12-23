//! Local diagnostics. The trainer can only enqueue a fixed event, never a message,
//! sensor value or device identifier. Dropping an event beats delaying release.
use ride_core::ride::Control;
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{OnceLock, mpsc};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use trainer::ride::Report;

const KEEP: usize = 200;
const UNAVAILABLE: &str = "Local diagnostics unavailable. Check storage and try again.";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
pub enum Event {
    AppStarted,
    DemoStarted,
    AppClosed,
    CommandFailed,
    ScanStarted,
    ScanComplete,
    ScanFailed,
    CompatibilityCheck,
    CompatibilityFailed,
    TrainerReadOnly,
    TrainerGrade,
    TrainerGradeAndErg,
    RideConnecting,
    OptionalDataMissing,
    StrapUnavailable,
    RideStarted,
    RideCancelled,
    RideFailed,
    RideEnded,
    Paused,
    Resumed,
    LinkLost,
    ReconnectFailed,
    Reconnected,
    RecordingFailed,
    RecordingRecovered,
    Releasing,
    ReleaseRetry,
    ReleaseConfirmed,
    ReleaseUnconfirmed,
    ManualRelease,
}

impl From<Control> for Event {
    fn from(control: Control) -> Self {
        match control {
            Control::None => Self::TrainerReadOnly,
            Control::Sim => Self::TrainerGrade,
            Control::Erg => Self::TrainerGradeAndErg,
        }
    }
}

fn category(report: &Report) -> Option<Event> {
    Some(match report {
        Report::Paused(true) => Event::Paused,
        Report::Paused(false) => Event::Resumed,
        Report::LinkLost(_) => Event::LinkLost,
        Report::ReconnectFailed(_) => Event::ReconnectFailed,
        Report::Reconnected => Event::Reconnected,
        Report::NotSaved(_) => Event::RecordingFailed,
        Report::Saved => Event::RecordingRecovered,
        Report::Releasing => Event::Releasing,
        Report::ReleaseRetry => Event::ReleaseRetry,
        Report::Released { ok: true } => Event::ReleaseConfirmed,
        Report::Released { ok: false } => Event::ReleaseUnconfirmed,
        Report::Sampled { .. }
        | Report::Status { .. }
        | Report::Pad(_)
        | Report::Zoom(_)
        | Report::Finished => return None,
    })
}

pub fn report(report: &Report) {
    if let Some(event) = category(report) {
        record(event);
    }
}

type Entries = VecDeque<(u64, Event)>;
type Reply = Result<String, String>;
enum Request {
    Append(u64, Event),
    Read(mpsc::SyncSender<Reply>),
    Clear(mpsc::SyncSender<Reply>),
}

static QUEUE: OnceLock<mpsc::SyncSender<Request>> = OnceLock::new();

pub fn start(path: PathBuf, demo: bool) {
    let (sender, receiver) = mpsc::sync_channel(64);
    if std::thread::Builder::new()
        .name("diagnostics".into())
        .spawn(move || {
            for request in receiver {
                match request {
                    Request::Append(time, event) => {
                        let _ = access(&path, Action::Append(time, event));
                    }
                    Request::Read(reply) => respond(&path, Action::Read, reply),
                    Request::Clear(reply) => respond(&path, Action::Clear, reply),
                }
            }
        })
        .is_ok()
    {
        let _ = QUEUE.set(sender);
        record(if demo {
            Event::DemoStarted
        } else {
            Event::AppStarted
        });
    }
}

pub fn record(event: Event) {
    if let Some(queue) = QUEUE.get() {
        let time = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let _ = queue.try_send(Request::Append(time, event));
    }
}

enum Action {
    Append(u64, Event),
    Read,
    Clear,
}

// Serialize short read-modify-write cycles across app instances, including demo mode.
// A crash leaves either the previous snapshot or the new one. Clear removes both.
fn access(path: &Path, action: Action) -> io::Result<String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let lock = File::options()
        .create(true)
        .read(true) // Windows locks no file that is open only for append.
        .append(true)
        .open(path.with_extension("lock"))?;
    lock.lock()?;
    let temp = path.with_extension("tmp");
    if matches!(action, Action::Clear) {
        for file in [temp.as_path(), path] {
            match fs::remove_file(file) {
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                result => result?,
            }
        }
        return Ok(String::new());
    }
    // Parse only known categories. Never display arbitrary text from a damaged log.
    let mut entries: Entries = match File::open(path) {
        Ok(file) => serde_json::from_reader(file.take(32 * 1024)).unwrap_or_default(),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Entries::new(),
        Err(e) => return Err(e),
    };
    if let Action::Append(time, event) = action {
        entries.push_back((time, event));
        while entries.len() > KEEP {
            entries.pop_front();
        }
        fs::write(&temp, serde_json::to_vec(&entries)?)?;
        fs::rename(temp, path)?;
        return Ok(String::new());
    }
    if entries.is_empty() {
        return Ok(String::new());
    }
    let mut result = format!(
        "Velocal Ride {} · {} {} · Unix seconds (newest first)\n",
        env!("CARGO_PKG_VERSION"),
        std::env::consts::OS,
        std::env::consts::ARCH
    );
    for (time, event) in entries.iter().rev().take(KEEP) {
        result.push_str(&format!("{time}  {event:?}\n"));
    }
    Ok(result)
}

fn respond(path: &Path, action: Action, reply: mpsc::SyncSender<Reply>) {
    let _ = reply.send(access(path, action).map_err(|_| UNAVAILABLE.into()));
}

fn request(make: fn(mpsc::SyncSender<Reply>) -> Request, wait: Duration) -> Reply {
    let (sender, receiver) = mpsc::sync_channel(1);
    QUEUE
        .get()
        .ok_or(UNAVAILABLE)?
        .try_send(make(sender))
        .map_err(|_| UNAVAILABLE)?;
    receiver.recv_timeout(wait).map_err(|_| UNAVAILABLE)?
}

#[tauri::command(async)]
pub fn read_diagnostics() -> Reply {
    request(Request::Read, Duration::from_secs(2))
}

#[tauri::command(async)]
pub fn clear_diagnostics() -> Result<(), String> {
    request(Request::Clear, Duration::from_secs(2)).map(drop)
}

pub fn close() {
    record(Event::AppClosed);
    // Only after trainer shutdown. Bound the exit wait even on a stalled disk.
    let _ = request(Request::Read, Duration::from_millis(500));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_fixed_categories_survive() {
        let private = "secret name, https://example.invalid/private";
        assert_eq!(
            category(&Report::LinkLost(private.into())),
            Some(Event::LinkLost)
        );
        assert_eq!(
            category(&Report::NotSaved(private.into())),
            Some(Event::RecordingFailed)
        );
        assert_eq!(
            category(&Report::ReconnectFailed(private.into())),
            Some(Event::ReconnectFailed)
        );
        assert_eq!(
            category(&Report::Released { ok: false }),
            Some(Event::ReleaseUnconfirmed)
        );
        assert_eq!(
            category(&Report::Released { ok: true }),
            Some(Event::ReleaseConfirmed)
        );
        assert_eq!(category(&Report::Zoom(1)), None);
        assert_eq!(Event::from(Control::None), Event::TrainerReadOnly);
    }

    #[test]
    fn persisted_log_is_bounded_and_clearable() {
        let dir = std::env::temp_dir().join(format!(
            "velocal-diagnostics-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let path = dir.join("diagnostics.json");
        assert_eq!(access(&path, Action::Read).unwrap(), "");
        fs::write(&path, b"private text").unwrap();
        assert_eq!(access(&path, Action::Read).unwrap(), "");
        for i in 0..=KEEP {
            access(&path, Action::Append(i as u64, Event::RideStarted)).unwrap();
        }
        let log = access(&path, Action::Read).unwrap();
        assert_eq!(log.lines().count(), KEEP + 1);
        assert_eq!(log.lines().nth(1), Some("200  RideStarted"));
        assert_eq!(log.lines().last(), Some("1  RideStarted"));
        assert!(!log.contains("private"));
        fs::write(path.with_extension("tmp"), b"interrupted").unwrap();
        access(&path, Action::Clear).unwrap();
        assert!(!path.exists() && !path.with_extension("tmp").exists());
        assert_eq!(access(&path, Action::Read).unwrap(), "");
        fs::remove_dir_all(dir).unwrap();
    }
}
