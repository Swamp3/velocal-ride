//! Trainer control: the `Trainer` trait, the FTMS client over Bluetooth LE and a fake.

pub mod control;
pub mod cps;
pub mod fake;
pub mod ftms;
pub mod hr;
pub mod ride;
pub mod shutdown;
pub mod wahoo;

use anyhow::{Context, Result, anyhow, bail};
use btleplug::api::{
    Central, CharPropFlags, Characteristic, Manager as _, Peripheral as _,
    RetrievePeripheralsOptions, ScanFilter, ValueNotification, WriteType,
};
pub use btleplug::platform::Adapter;
use btleplug::platform::Manager;
pub use btleplug::platform::Peripheral;
use futures::{Stream, StreamExt, future::try_join};
use ride_core::ride::Control;
use std::collections::VecDeque;
use std::io::{Write, stderr};
use std::pin::Pin;
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};
pub use uuid::Uuid;

const SCAN_TIME: Duration = Duration::from_secs(10);
/// Limit for every operation on a connected trainer: a dead link must not hang.
const REPLY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Debug)]
pub enum Event {
    /// Power and cadence are already corrected with the crank turn counter.
    Telemetry(ftms::BikeData),
    Brake {
        left: bool,
        down: bool,
    },
    /// Any button other than a brake.
    Button {
        name: &'static str,
        down: bool,
    },
    Gear(wahoo::Gear),
    /// The trainer no longer accepts our commands.
    ControlLost,
    /// Indoor Bike Data that could not be parsed.
    Unreadable(Vec<u8>),
}

// Only ever awaited on the current task, so no `Send` bound is needed.
#[allow(async_fn_in_trait)]
pub trait Trainer {
    /// The next event. Safe to drop half way, for use in `select!`.
    async fn next(&mut self) -> Result<Event>;
    /// Sends one command and waits for the confirmation. Do not drop half way:
    /// a late reply could then confirm the next command. After an error, reconnect.
    async fn command(&mut self, command: ftms::Command) -> Result<()> {
        self.command_with_limit(command, REPLY_TIMEOUT).await
    }
    /// Limit the exchange at the transport, not by cancelling a control sequence.
    async fn command_with_limit(&mut self, command: ftms::Command, limit: Duration) -> Result<()>;
    /// Fresh connection to this peripheral only. Dropping setup must leave the
    /// pending handle on self so disconnect can cancel it. Never take control here.
    async fn reconnect_for_release(&mut self) -> Result<()>;
    /// What the trainer accepts, and the watts a target may take.
    async fn control(&mut self) -> Result<(Control, (u16, u16))>;
    /// One attempt to find the trainer again. Control must then be taken again.
    async fn reconnect(&mut self) -> Result<()>;
    async fn disconnect(&mut self) -> Result<()>;
}

/// Turns raw notifications into events.
#[derive(Default)]
pub struct Decoder {
    crank: cps::CrankTracker,
}

impl Decoder {
    pub fn decode(&mut self, now_s: f32, uuid: Uuid, value: &[u8]) -> Option<Event> {
        match uuid {
            ftms::INDOOR_BIKE_DATA => {
                let Some(mut data) = ftms::parse_bike_data(value) else {
                    return Some(Event::Unreadable(value.to_vec()));
                };
                if let Some(cadence) = self.crank.cadence_rpm(now_s) {
                    data.cadence_rpm = Some(cadence);
                    // The bike repeats the last power for seconds after pedalling stops.
                    if cadence == 0.0 {
                        data.power_w = Some(0);
                    }
                }
                Some(Event::Telemetry(data))
            }
            cps::MEASUREMENT => {
                self.crank.update(now_s, cps::parse_crank(value)?);
                None
            }
            wahoo::GEAR => wahoo::parse_gear(value).map(Event::Gear),
            wahoo::BUTTONS => {
                let button = wahoo::parse_button(value);
                if button.is_none() && value.len() == 3 {
                    // For the next `make capture`: a button with no name yet, or two at once.
                    // Not `eprintln!`, which panics when the terminal is gone.
                    let _ = writeln!(stderr(), "debug: unknown button packet {value:02x?}");
                }
                button.map(|(name, down)| match name {
                    "left brake" => Event::Brake { left: true, down },
                    "right brake" => Event::Brake { left: false, down },
                    _ => Event::Button { name, down },
                })
            }
            ftms::STATUS => (value.first() == Some(&0xFF)).then_some(Event::ControlLost),
            _ => None,
        }
    }
}

pub struct Found {
    pub name: String,
    pub peripheral: Peripheral,
    /// Offers the Fitness Machine service.
    pub trainer: bool,
    /// Offers the Heart Rate service.
    pub heart_rate: bool,
    /// Every advertised service.
    pub services: Vec<Uuid>,
}

/// Create once and reuse: on macOS every adapter keeps a thread until exit.
pub async fn adapter() -> Result<Adapter> {
    Manager::new()
        .await?
        .adapters()
        .await?
        .into_iter()
        .next()
        .context("no Bluetooth adapter")
}

/// Scans for trainers and heart rate straps. Stops early once a device name
/// contains `wanted`.
pub async fn scan(adapter: &Adapter, wanted: Option<&str>) -> Result<Vec<Found>> {
    let offers = |f: &Found| f.trainer || f.heart_rate;
    let wanted = |f: &Found| offers(f) && wanted.is_some_and(|w| f.name.contains(w));
    let mut found = scan_until(adapter, wanted).await?;
    found.retain(offers);
    Ok(found)
}

/// Every device in range, also those that offer neither service. For the device report.
pub async fn scan_all(adapter: &Adapter) -> Result<Vec<Found>> {
    scan_until(adapter, |_| false).await
}

async fn scan_until(adapter: &Adapter, matches: impl Fn(&Found) -> bool) -> Result<Vec<Found>> {
    adapter.start_scan(ScanFilter::default()).await?;

    let result = collect_scan(adapter, matches).await;
    adapter.stop_scan().await?;
    result
}

async fn collect_scan(adapter: &Adapter, matches: impl Fn(&Found) -> bool) -> Result<Vec<Found>> {
    let deadline = Instant::now() + SCAN_TIME;
    let mut found = Vec::new();
    while Instant::now() < deadline {
        sleep(Duration::from_millis(500)).await;
        found.clear();
        for peripheral in adapter.peripherals().await? {
            let Some(props) = peripheral.properties().await? else {
                continue;
            };
            let offers = |service| {
                props.services.contains(&service) || props.service_data.contains_key(&service)
            };
            let (trainer, heart_rate) = (offers(ftms::SERVICE), offers(hr::SERVICE));
            let name = props.local_name.unwrap_or_else(|| "(unnamed)".into());
            found.push(Found {
                name,
                peripheral,
                trainer,
                heart_rate,
                services: props.services,
            });
        }
        if found.iter().any(&matches) {
            break;
        }
    }
    Ok(found)
}

/// Runs one Bluetooth operation with a time limit.
async fn limited<T>(what: &str, operation: impl Future<Output = btleplug::Result<T>>) -> Result<T> {
    timeout(REPLY_TIMEOUT, operation)
        .await
        .with_context(|| format!("{what} timed out"))?
        .with_context(|| format!("{what} failed"))
}

/// A connected FTMS trainer.
pub struct Ftms {
    adapter: Adapter,
    /// Part of the device name, to find it again.
    wanted: String,
    peripheral: Peripheral,
    notifications: Pin<Box<dyn Stream<Item = ValueNotification> + Send>>,
    /// Notifications that arrived while a command waited for its reply.
    queue: VecDeque<ValueNotification>,
    decoder: Decoder,
    started: Instant,
    control_subscribed: bool,
    scanning: bool,
    connecting: bool,
}

impl Ftms {
    pub async fn connect(adapter: Adapter, wanted: &str, peripheral: Peripheral) -> Result<Self> {
        let setup = async {
            timeout(SCAN_TIME, peripheral.connect())
                .await
                .context("connect timed out (is Zwift or another app holding the trainer?)")??;
            timeout(SCAN_TIME, peripheral.discover_services())
                .await
                .context("service discovery timed out")??;
            limited("listening", peripheral.notifications()).await
        };
        let notifications = match setup.await {
            Ok(notifications) => notifications,
            Err(e) => {
                // macOS keeps a connect request pending until it is cancelled.
                let _ = limited("disconnect", peripheral.disconnect()).await;
                return Err(e);
            }
        };
        Ok(Self {
            adapter,
            wanted: wanted.into(),
            peripheral,
            notifications,
            queue: VecDeque::new(),
            decoder: Decoder::default(),
            started: Instant::now(),
            control_subscribed: false,
            scanning: false,
            connecting: false,
        })
    }

    fn find(&self, uuid: Uuid) -> Option<Characteristic> {
        self.peripheral
            .characteristics()
            .into_iter()
            .find(|c| c.uuid == uuid)
    }

    pub fn characteristics(&self) -> Vec<(Uuid, Uuid, String)> {
        self.peripheral
            .characteristics()
            .into_iter()
            .map(|c| (c.service_uuid, c.uuid, format!("{:?}", c.properties)))
            .collect()
    }

    /// `Ok(None)` when the trainer does not have the characteristic.
    pub async fn read(&self, uuid: Uuid) -> Result<Option<Vec<u8>>> {
        match self.find(uuid) {
            Some(c) => Ok(Some(limited("read", self.peripheral.read(&c)).await?)),
            None => Ok(None),
        }
    }

    /// Optional Device Information Service field. Only retain dotted numeric versions.
    pub async fn firmware_version(&self) -> Option<String> {
        let bytes = self
            .read(Uuid::from_u128(0x00002a26_0000_1000_8000_00805f9b34fb))
            .await
            .ok()??;
        let version = std::str::from_utf8(&bytes).ok()?.trim_end_matches('\0');
        let parts: Vec<_> = version.split('.').collect();
        ((2..=4).contains(&parts.len())
            && parts
                .iter()
                .all(|p| !p.is_empty() && p.len() <= 4 && p.bytes().all(|b| b.is_ascii_digit())))
        .then(|| version.to_owned())
    }

    pub async fn subscribe(&self, uuid: Uuid) -> Result<()> {
        let c = self
            .find(uuid)
            .ok_or_else(|| anyhow!("trainer lacks {uuid}"))?;
        limited("subscribe", self.peripheral.subscribe(&c)).await
    }

    /// Everything the events come from. Returns why optional data is missing:
    /// without it cadence stays as the bike reports it and no gear or brakes show.
    pub async fn subscribe_ride(&self) -> Result<Vec<String>> {
        self.subscribe(ftms::INDOOR_BIKE_DATA)
            .await
            .context("No indoor bike data. Choose a Bluetooth FTMS cycling trainer")?;
        self.subscribe(ftms::STATUS).await?;
        let mut missing = Vec::new();
        for uuid in [cps::MEASUREMENT, wahoo::GEAR, wahoo::BUTTONS] {
            if self.find(uuid).is_some()
                && let Err(e) = self.subscribe(uuid).await
            {
                missing.push(format!("{e:#}"));
            }
        }
        Ok(missing)
    }

    /// Optional proprietary services advertised by the connected bike.
    pub fn wahoo_inputs(&self) -> (bool, bool) {
        (
            self.find(wahoo::BUTTONS).is_some(),
            self.find(wahoo::GEAR).is_some(),
        )
    }

    /// Subscribes to everything that can notify, for protocol captures. Returns what worked.
    pub async fn subscribe_all(&self) -> Vec<Uuid> {
        let mut subscribed = Vec::new();
        for c in self.peripheral.characteristics() {
            if c.properties
                .intersects(CharPropFlags::NOTIFY | CharPropFlags::INDICATE)
                && limited("subscribe", self.peripheral.subscribe(&c))
                    .await
                    .is_ok()
            {
                subscribed.push(c.uuid);
            }
        }
        subscribed
    }

    pub async fn connected(&self) -> bool {
        limited("connection check", self.peripheral.is_connected())
            .await
            .unwrap_or(false)
    }

    pub async fn next_raw(&mut self) -> Result<ValueNotification> {
        if let Some(n) = self.queue.pop_front() {
            return Ok(n);
        }
        timeout(REPLY_TIMEOUT, self.notifications.next())
            .await
            .context("no data from trainer (disconnected?)")?
            .context("notification stream closed")
    }
}

/// Waits for the Control Point reply to `opcode`. Everything else is kept, so
/// that for example a brake release is not lost.
async fn reply(
    notifications: &mut (impl Stream<Item = ValueNotification> + Unpin),
    queue: &mut VecDeque<ValueNotification>,
    opcode: u8,
) -> Result<u8> {
    loop {
        let n = notifications
            .next()
            .await
            .context("notification stream closed")?;
        if n.uuid != ftms::CONTROL_POINT {
            queue.push_back(n);
            continue;
        }
        if let Some((op, result)) = ftms::parse_response(&n.value)
            && op == opcode
        {
            return Ok(result);
        }
    }
}

/// The handle for a new connection to the same bike or strap: fresh if the lookup returned it. Windows
/// only returns connected devices, so after a disconnect the stored handle has to do.
fn same_device<P, I: PartialEq>(found: Vec<P>, stored: P, id: impl Fn(&P) -> I) -> P {
    let wanted = id(&stored);
    found
        .into_iter()
        .find(|p| id(p) == wanted)
        .unwrap_or(stored)
}

impl Trainer for Ftms {
    async fn next(&mut self) -> Result<Event> {
        loop {
            let n = self.next_raw().await?;
            let now_s = self.started.elapsed().as_secs_f32();
            if let Some(event) = self.decoder.decode(now_s, n.uuid, &n.value) {
                return Ok(event);
            }
        }
    }

    async fn command_with_limit(&mut self, command: ftms::Command, limit: Duration) -> Result<()> {
        if self.scanning || self.connecting {
            bail!("trainer reconnect interrupted");
        }
        let c = self
            .find(ftms::CONTROL_POINT)
            .context("trainer lacks a Control Point")?;
        let bytes = command.encode();
        let exchange = async {
            if !self.control_subscribed {
                self.peripheral.subscribe(&c).await?;
                self.control_subscribed = true;
            }
            let write = async {
                self.peripheral
                    .write(&c, &bytes, WriteType::WithResponse)
                    .await
                    .map_err(anyhow::Error::from)
            };
            // Read while writing: btleplug drops notifications nobody collects.
            let read = reply(&mut self.notifications, &mut self.queue, bytes[0]);
            anyhow::Ok(try_join(write, read).await?.1)
        };
        match timeout(limit, exchange)
            .await
            .with_context(|| format!("no response to {command:?}"))??
        {
            0x01 => Ok(()),
            result => bail!("{command:?} rejected: {}", ftms::result_name(result)),
        }
    }

    async fn control(&mut self) -> Result<(Control, (u16, u16))> {
        let feature = if self.find(ftms::CONTROL_POINT).is_some() {
            self.read(ftms::FEATURE).await?
        } else {
            None
        };
        // Optional: without it the default limits apply.
        let range = self.read(ftms::POWER_RANGE).await.unwrap_or_default();
        Ok(control::control(feature.as_deref(), range.as_deref()))
    }

    async fn reconnect(&mut self) -> Result<()> {
        let _ = self.disconnect().await;
        // Never transfer a ride's active resistance to a similarly named trainer.
        let id = self.peripheral.id();
        let same = |f: &Found| f.trainer && f.peripheral.id() == id;
        // A quit may cancel this future mid-scan. disconnect() then stops it.
        self.scanning = true;
        let found = scan_until(&self.adapter, same).await?;
        self.scanning = false;
        let found = found
            .into_iter()
            .find(same)
            .with_context(|| format!("no FTMS device matching '{}'", self.wanted))?;
        self.peripheral = found.peripheral;
        self.connecting = true;
        let mut new =
            Self::connect(self.adapter.clone(), &self.wanted, self.peripheral.clone()).await?;
        if let Err(e) = new.subscribe_ride().await {
            // A bike left connected stops advertising, so no scan would find it.
            let _ = new.disconnect().await;
            return Err(e);
        }
        *self = new;
        Ok(())
    }

    async fn reconnect_for_release(&mut self) -> Result<()> {
        // Never reuse a stream that may have a late acknowledgement, or scan by name.
        if self.scanning || self.connecting || self.peripheral.is_connected().await? {
            self.disconnect().await?;
        }
        let options = RetrievePeripheralsOptions {
            identifiers: Some(vec![self.peripheral.id()]),
            services: None,
        };
        let found = self.adapter.retrieve_peripherals(options).await?;
        self.peripheral = same_device(found, self.peripheral.clone(), |p| p.id());
        // Store the new handle before connect: even a timed-out macOS connect needs disconnect.
        self.connecting = true;
        *self = Self::connect(self.adapter.clone(), &self.wanted, self.peripheral.clone()).await?;
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<()> {
        // Cancelling setup must not leave a scan or a pending connection behind.
        let stop = async {
            if self.scanning {
                limited("stop scan", self.adapter.stop_scan()).await?;
                self.scanning = false;
            }
            anyhow::Ok(())
        };
        let (stopped, disconnected) =
            tokio::join!(stop, limited("disconnect", self.peripheral.disconnect()));
        if disconnected.is_ok() {
            self.connecting = false;
        }
        stopped.and(disconnected)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn notification(uuid: Uuid, value: &[u8]) -> ValueNotification {
        ValueNotification {
            uuid,
            service_uuid: ftms::SERVICE,
            value: value.to_vec(),
        }
    }

    #[test]
    fn a_release_reconnects_to_a_fresh_or_the_stored_handle_of_the_same_bike() {
        let pick = |found| same_device(found, ("bike", "stored"), |p: &(&str, &str)| p.0);
        assert_eq!(pick(vec![("bike", "fresh")]), ("bike", "fresh"));
        // Windows returns nothing for a bike that is not connected.
        assert_eq!(pick(vec![]), ("bike", "stored"));
        assert_eq!(pick(vec![("other", "fresh")]), ("bike", "stored"));
    }

    #[tokio::test]
    async fn a_brake_release_during_a_command_is_kept() {
        let mut stream = futures::stream::iter([
            notification(ftms::INDOOR_BIKE_DATA, &[1]),
            notification(wahoo::BUTTONS, &[1, 0, 0]),
            notification(ftms::CONTROL_POINT, &[0x80, 0x05, 0x01]), // another command's
            notification(ftms::CONTROL_POINT, &[0x80, 0x11, 0x01]),
            notification(wahoo::GEAR, &[2]),
        ]);
        let mut queue = VecDeque::new();
        assert_eq!(reply(&mut stream, &mut queue, 0x11).await.unwrap(), 0x01);
        let kept: Vec<Uuid> = queue.iter().map(|n| n.uuid).collect();
        assert_eq!(kept, [ftms::INDOOR_BIKE_DATA, wahoo::BUTTONS]);
        assert!(reply(&mut stream, &mut queue, 0x11).await.is_err());
    }

    #[test]
    fn stopped_pedalling_zeroes_power() {
        fn read(decoder: &mut Decoder, now_s: f32) -> (f32, i16) {
            // flags: speed, cadence, power. 90 rpm, 200 W.
            let bike = [0x44, 0x00, 0xB8, 0x0B, 0xB4, 0x00, 0xC8, 0x00];
            match decoder.decode(now_s, ftms::INDOOR_BIKE_DATA, &bike) {
                Some(Event::Telemetry(d)) => (d.cadence_rpm.unwrap(), d.power_w.unwrap()),
                other => panic!("{other:?}"),
            }
        }
        let mut decoder = Decoder::default();
        assert_eq!(read(&mut decoder, 0.0), (90.0, 200));
        for (turns, now) in [(1u8, 0.0), (2, 1.0)] {
            let crank = [0x20, 0, 0, 0, turns, 0, 0, 4 * turns];
            assert!(decoder.decode(now, cps::MEASUREMENT, &crank).is_none());
        }
        assert_eq!(read(&mut decoder, 1.2), (60.0, 200));
        assert_eq!(read(&mut decoder, 9.0), (0.0, 0));
    }

    #[test]
    fn decodes_brakes_and_control_loss() {
        let mut decoder = Decoder::default();
        let mut decode = |uuid, value: &[u8]| decoder.decode(0.0, uuid, value);
        assert!(matches!(
            decode(wahoo::BUTTONS, &[0x40, 0x00, 0x80]),
            Some(Event::Brake {
                left: false,
                down: true
            })
        ));
        assert!(matches!(
            decode(ftms::STATUS, &[0xFF]),
            Some(Event::ControlLost)
        ));
        // Other status messages, here "reset", are not a lost link.
        assert!(decode(ftms::STATUS, &[0x01]).is_none());
        assert!(matches!(
            decode(ftms::INDOOR_BIKE_DATA, &[0x44]),
            Some(Event::Unreadable(_))
        ));
    }
}
