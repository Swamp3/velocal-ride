//! Heart rate straps (Bluetooth Heart Rate service). A strap is optional: nothing
//! here can pause or end a ride.

use crate::{Adapter, Event, Peripheral, Trainer, ftms, limited, same_device};
use anyhow::{Context, Result};
use btleplug::api::{Central, Peripheral as _, RetrievePeripheralsOptions};
use futures::StreamExt;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::time::{Instant, sleep, timeout};
use uuid::Uuid;

pub const SERVICE: Uuid = Uuid::from_u128(0x0000180d_0000_1000_8000_00805f9b34fb);
const MEASUREMENT: Uuid = Uuid::from_u128(0x00002a37_0000_1000_8000_00805f9b34fb);
/// An older reading is not shown or recorded.
const FRESH: Duration = Duration::from_secs(5);
const SILENCE: Duration = Duration::from_secs(10);
const RETRY: Duration = Duration::from_secs(5);

/// Heart Rate Measurement. Flag bit 0 selects a 16-bit value.
pub fn parse(bytes: &[u8]) -> Option<u8> {
    let bpm = match bytes {
        [flags, low, high, ..] if flags & 1 != 0 => u16::from_le_bytes([*low, *high]),
        [flags, bpm, ..] if flags & 1 == 0 => u16::from(*bpm),
        _ => return None,
    };
    u8::try_from(bpm).ok().filter(|&bpm| bpm > 0)
}

/// The newest reading, shared between the strap and the ride.
#[derive(Clone, Default)]
pub struct Latest(Arc<Mutex<Option<(Instant, u8)>>>);

impl Latest {
    pub fn set(&self, bpm: Option<u8>) {
        *self.0.lock().unwrap_or_else(PoisonError::into_inner) =
            bpm.map(|bpm| (Instant::now(), bpm));
    }

    pub fn fresh(&self) -> Option<u8> {
        let latest = *self.0.lock().unwrap_or_else(PoisonError::into_inner);
        latest
            .filter(|(at, _)| at.elapsed() <= FRESH)
            .map(|(_, bpm)| bpm)
    }
}

/// A trainer whose telemetry carries the strap's heart rate.
pub struct WithHeartRate<'a, T> {
    pub trainer: &'a mut T,
    pub latest: Latest,
}

impl<T: Trainer> Trainer for WithHeartRate<'_, T> {
    async fn next(&mut self) -> Result<Event> {
        let mut event = self.trainer.next().await?;
        if let Event::Telemetry(data) = &mut event {
            data.heart_rate_bpm = self.latest.fresh().or(data.heart_rate_bpm);
        }
        Ok(event)
    }

    async fn command_with_limit(&mut self, command: ftms::Command, limit: Duration) -> Result<()> {
        self.trainer.command_with_limit(command, limit).await
    }

    async fn reconnect_for_release(&mut self) -> Result<()> {
        self.trainer.reconnect_for_release().await
    }

    async fn control(&mut self) -> Result<(ride_core::ride::Control, (u16, u16))> {
        self.trainer.control().await
    }

    async fn reconnect(&mut self) -> Result<()> {
        self.trainer.reconnect().await
    }

    async fn disconnect(&mut self) -> Result<()> {
        self.trainer.disconnect().await
    }
}

/// A handle that can connect to a known strap again, see `same_device`. On macOS the
/// Bluetooth library drops a device when it disconnects. This does not scan.
async fn retrieve(adapter: &Adapter, strap: &Peripheral) -> Result<Peripheral> {
    let options = RetrievePeripheralsOptions {
        identifiers: Some(vec![strap.id()]),
        services: None,
    };
    let found = limited("finding the strap", adapter.retrieve_peripherals(options)).await?;
    Ok(same_device(found, strap.clone(), |p| p.id()))
}

/// Keeps a found strap connected until the task is aborted. It never scans: a
/// scan ending here would cut off a scan for a lost trainer.
pub async fn follow(adapter: Adapter, strap: Peripheral, latest: Latest) {
    loop {
        // Reasons are not shown: the screen shows "-" while there is no reading.
        if let Ok(strap) = retrieve(&adapter, &strap).await {
            let _ = listen(&strap, &latest).await;
            // Also cancels a connect request that is still pending.
            let _ = limited("disconnect", strap.disconnect()).await;
        }
        sleep(RETRY).await;
    }
}

/// Disconnects the strap after the `follow` task has been aborted.
pub async fn stop(adapter: &Adapter, strap: &Peripheral) {
    if let Ok(strap) = retrieve(adapter, strap).await {
        let _ = limited("disconnect", strap.disconnect()).await;
    }
}

async fn listen(strap: &Peripheral, latest: &Latest) -> Result<()> {
    limited("connect", strap.connect()).await?;
    limited("service discovery", strap.discover_services()).await?;
    let measurement = strap
        .characteristics()
        .into_iter()
        .find(|c| c.uuid == MEASUREMENT)
        .context("no heart rate measurement")?;
    let mut notifications = limited("listening", strap.notifications()).await?;
    limited("subscribe", strap.subscribe(&measurement)).await?;
    loop {
        let n = timeout(SILENCE, notifications.next())
            .await?
            .context("notification stream closed")?;
        if n.uuid == MEASUREMENT {
            latest.set(parse(&n.value));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fake::Fake;

    #[test]
    fn parses_both_widths() {
        assert_eq!(parse(&[0x00, 72]), Some(72));
        assert_eq!(parse(&[0x16, 72, 0x34, 0x02]), Some(72)); // with RR intervals
        assert_eq!(parse(&[0x01, 150, 0]), Some(150));
        assert_eq!(parse(&[0x01, 0, 1]), None); // 256 is not a heart rate
        assert_eq!(parse(&[0x00, 0]), None); // no contact
        assert_eq!(parse(&[0x01, 150]), None); // too short
        assert_eq!(parse(&[]), None);
    }

    #[tokio::test(start_paused = true)]
    async fn only_a_fresh_reading_reaches_the_ride() {
        let mut fake = Fake::default();
        let latest = Latest::default();
        let mut with = WithHeartRate {
            trainer: &mut fake,
            latest: latest.clone(),
        };
        async fn bpm(trainer: &mut impl Trainer) -> Option<u8> {
            match trainer.next().await.unwrap() {
                Event::Telemetry(d) => d.heart_rate_bpm,
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(bpm(&mut with).await, None); // no strap
        latest.set(Some(140));
        assert_eq!(bpm(&mut with).await, Some(140));
        tokio::time::advance(Duration::from_secs(6)).await;
        assert_eq!(bpm(&mut with).await, None); // stale
    }
}
