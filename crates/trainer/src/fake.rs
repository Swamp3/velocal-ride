//! A trainer without hardware, for development and tests. Runs on tokio time.

use crate::{Event, Trainer, ftms};
use anyhow::{Result, bail};
use ride_core::ride::Control;
use std::collections::VecDeque;
use std::time::Duration;
use tokio::time::{Instant, sleep_until};

const DATA_INTERVAL: Duration = Duration::from_millis(250);
/// Readings come just after the ride's ticks, not at the same instant: a tick that races
/// its reading would sometimes see it and sometimes not.
const LATE: Duration = Duration::from_millis(10);

pub enum Step {
    Emit(Event),
    /// The rider changes their cadence.
    Cadence(f32),
    /// Silence and failing commands until a reconnect.
    Drop,
    /// A drop where every reconnect fails.
    Vanish,
}

pub struct Fake {
    /// Every command sent, accepted or not.
    pub commands: Vec<ftms::Command>,
    /// Successful reconnects.
    pub reconnects: u32,
    /// Index into `commands` of one command to reject.
    pub reject: Option<usize>,
    pub power_w: i16,
    pub cadence_rpm: f32,
    /// `Sim` for a trainer without ERG, `None` for one that only reports.
    pub control: Control,
    pub erg_range: (u16, u16),
    script: VecDeque<(Duration, Step)>,
    started: Instant,
    next_data: Instant,
    dropped: bool,
    gone: bool,
}

impl Default for Fake {
    fn default() -> Self {
        Self {
            commands: Vec::new(),
            reconnects: 0,
            reject: None,
            power_w: 200,
            cadence_rpm: 90.0,
            control: Control::Erg,
            erg_range: (50, 1000),
            script: VecDeque::new(),
            started: Instant::now(),
            next_data: Instant::now() + LATE,
            dropped: false,
            gone: false,
        }
    }
}

impl Fake {
    /// Adds a step, `seconds` after creation. Add them in time order.
    pub fn at(mut self, seconds: f64, step: Step) -> Self {
        self.script
            .push_back((Duration::from_secs_f64(seconds), step));
        self
    }

    /// A press and release of a handlebar button, `seconds` after creation.
    pub fn press(self, seconds: f64, name: &'static str) -> Self {
        let step = |down| Step::Emit(Event::Button { name, down });
        self.at(seconds, step(true)).at(seconds + 0.1, step(false))
    }
}

impl Trainer for Fake {
    async fn next(&mut self) -> Result<Event> {
        loop {
            if self.dropped {
                std::future::pending::<()>().await;
            }
            let due = self.script.front().map(|(after, _)| self.started + *after);
            if let Some(due) = due.filter(|&due| due <= self.next_data) {
                sleep_until(due).await;
                match self.script.pop_front() {
                    Some((_, Step::Emit(event))) => return Ok(event),
                    Some((_, Step::Cadence(rpm))) => self.cadence_rpm = rpm,
                    Some((_, Step::Drop)) => self.dropped = true,
                    Some((_, Step::Vanish)) => (self.dropped, self.gone) = (true, true),
                    None => {}
                }
                continue;
            }
            sleep_until(self.next_data).await;
            self.next_data += DATA_INTERVAL;
            return Ok(Event::Telemetry(ftms::BikeData {
                cadence_rpm: Some(self.cadence_rpm),
                power_w: Some(self.power_w),
                ..Default::default()
            }));
        }
    }

    async fn command(&mut self, command: ftms::Command) -> Result<()> {
        self.commands.push(command);
        if self.dropped {
            bail!("no response to {command:?}");
        }
        if self.reject == Some(self.commands.len() - 1) {
            bail!("{command:?} rejected: operation failed");
        }
        Ok(())
    }

    async fn control(&mut self) -> Result<(Control, (u16, u16))> {
        Ok((self.control, self.erg_range))
    }

    async fn reconnect(&mut self) -> Result<()> {
        if self.gone {
            bail!("trainer not found");
        }
        self.dropped = false;
        self.reconnects += 1;
        self.next_data = Instant::now() + DATA_INTERVAL + LATE;
        Ok(())
    }

    async fn disconnect(&mut self) -> Result<()> {
        Ok(())
    }
}
