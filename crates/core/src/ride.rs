//! State of one ride: sensor values and time in, trainer targets and samples out.
//! Times are seconds since the ride started.

use crate::physics;
use crate::profile::Profile;
use crate::road::{FreeRoad, NodeId};
use crate::route::{Point, Route};
use crate::workout::{Block, Load, Workout};
use std::collections::VecDeque;

/// The trainer gets the grade this far ahead, to offset its lag.
const LEAD_M: f64 = 10.0;
const MIN_CHANGE_PCT: f64 = 0.2;
const MIN_WRITE_GAP_S: f64 = 1.0;
const MAX_STEP_S: f64 = 1.0;
/// Slower than this without power is a rest break.
const STILL_MPS: f64 = 1.0;
/// Ticks in the power average: 3 s at 4 Hz.
const POWER_TICKS: usize = 12;
const MIN_CHANGE_W: u16 = 2;
/// How long the climb or fall from the rider's power to the target takes.
const RAMP_S: f64 = 5.0;
/// ERG holds the watts whatever the cadence, so a slow rider is stuck: below this
/// for `STALL_AFTER_S` eases the target, and `RECOVERED_RPM` brings it back.
const STALL_RPM: f32 = 50.0;
const RECOVERED_RPM: f32 = 60.0;
const STALL_AFTER_S: f64 = 3.0;
const RECOVERED_AFTER_S: f64 = 1.0;
/// For a trainer without cadence, less power than this is not pedalling.
const STALL_W: u16 = 20;
/// The length of the one block of an ERG target, which never ends.
const ENDLESS_S: u32 = u32::MAX;
/// Intensity of a workout, in percent.
const INTENSITY: (u16, u16) = (50, 150);
/// One step of "-" or "+" on a free ERG target, as a share of FTP.
const TARGET_STEP_FTP: f64 = 0.05;
/// One step of "-" or "+" on watts held outside a workout.
const HOLD_STEP_W: i32 = 5;

/// What the trainer is asked to do.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Target {
    Grade(f64),
    Watts(u16),
}

/// What the trainer accepts, from its features. Physics always use the route grade.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Control {
    /// Watts and grades: a workout is held in ERG.
    Erg,
    /// Grades only: a workout's target is shown for the rider to follow.
    Sim,
    /// Nothing is written: the trainer only reports.
    None,
}

/// One recorded second.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Sample {
    pub elapsed_s: u32,
    pub distance_m: f64,
    /// Empty in sessions recorded without a route before M3c.
    pub lat: Option<f64>,
    pub lng: Option<f64>,
    pub altitude_m: Option<f64>,
    /// The true grade, not the one sent to the trainer.
    pub grade_pct: f64,
    pub speed_mps: f64,
    pub power_w: u16,
    pub cadence_rpm: Option<f64>,
    pub hr_bpm: Option<u8>,
    /// The workout target in effect, held by the trainer or only shown.
    pub target_power_w: Option<u16>,
    /// A counter that only grows, so each value is one stretch of the ride: 0 before
    /// the first workout, then one value per block, one for the ride after the
    /// workout's end, and so on for each workout started later. Blocks a workout
    /// was ended in leave gaps. Laps are the runs of equal values.
    pub lap: u32,
}

/// A ride on a route, optionally with workouts, one at a time. The route moves the
/// bike; the workout's clock picks the target. Each has its own end.
pub struct Ride {
    pub route: Route,
    /// A free ride's road, which grows the route as the rider chooses.
    pub road: Option<FreeRoad>,
    /// The running workout, or the last one, over.
    pub workout: Option<Workout>,
    /// The lap of the workout's first block.
    lap_base: u32,
    control: Control,
    /// An ERG target the rider may step with "-" and "+".
    free_target: bool,
    /// Watts held outside a workout, switched on and off by the rider.
    hold_w: Option<u16>,
    pub profile: Profile,
    /// Lowest and highest grade the trainer may be sent.
    limits_pct: (f64, f64),
    pub speed_mps: f64,
    pub distance_m: f64,
    pub power_w: u16,
    pub cadence_rpm: Option<f32>,
    pub hr_bpm: Option<u8>,
    /// Left, right.
    brakes: [bool; 2],
    last_tick_s: Option<f64>,
    last_sample_s: Option<u32>,
    /// Lowest and highest watts the trainer takes. The lowest is the easy one.
    watts: (u16, u16),
    last_write_s: Option<f64>,
    /// Last riding target. An easy setup or pause command has different drag,
    /// so even flat terrain must send its own target after that command.
    written: Option<Target>,
    /// Recorded seconds of the workout, plus what was skipped.
    clock_s: u32,
    intensity_pct: u16,
    /// When the ramp to the target began and the watts it began at. None: the next
    /// watt target starts one from the rider's power.
    ramp: Option<(f64, u16)>,
    eased: bool,
    /// Since when the rider has been too slow, or when eased, fast enough again.
    since_s: Option<f64>,
    recent_power: VecDeque<u16>,
    /// Seconds recorded, so breaks do not count.
    pub recorded_s: u32,
    power_sum: u64,
    pub ascent_m: f64,
    altitude_m: f64,
}

impl Ride {
    /// A ride on the route's grade, for a trainer that takes everything.
    pub fn new(route: Route, profile: Profile, limits_pct: (f64, f64)) -> Self {
        Self {
            altitude_m: route.at(0.0).altitude_m,
            route,
            road: None,
            workout: None,
            lap_base: 0,
            control: Control::Erg,
            free_target: false,
            hold_w: None,
            profile,
            limits_pct,
            watts: (0, 0),
            clock_s: 0,
            intensity_pct: 100,
            ramp: None,
            eased: false,
            since_s: None,
            speed_mps: 0.0,
            distance_m: 0.0,
            power_w: 0,
            cadence_rpm: None,
            hr_bpm: None,
            brakes: [false; 2],
            last_tick_s: None,
            last_sample_s: None,
            last_write_s: None,
            written: None,
            recent_power: VecDeque::new(),
            recorded_s: 0,
            power_sum: 0,
            ascent_m: 0.0,
        }
    }

    /// The range of watts a target may take, its lowest being easy. Set it before
    /// `with_target`, and for every ride that may start a workout.
    pub fn with_watts(mut self, watts: (u16, u16)) -> Self {
        self.watts = watts;
        self
    }

    /// A ride that begins as a workout.
    pub fn with_workout(mut self, workout: Workout) -> Self {
        self.workout = Some(workout);
        self
    }

    /// One target that never ends: a workout of one endless block. `free` lets the
    /// rider step it with `step_target`.
    pub fn with_target(self, target_w: u16, free: bool) -> Self {
        let watts = self.watts;
        let share = f64::from(target_w.clamp(watts.0, watts.1)) / self.profile.ftp_w;
        let block = Block {
            seconds: ENDLESS_S,
            load: Load::Ftp(share, share),
        };
        let workout = Workout {
            name: "ERG target".into(),
            blocks: vec![block],
        };
        Self {
            free_target: free,
            ..self.with_workout(workout)
        }
    }

    pub fn with_road(mut self, road: FreeRoad) -> Self {
        self.road = Some(road);
        self
    }

    /// The rider's choice at a junction of a free ride, checked by the road.
    pub fn choose(&mut self, junction: NodeId, way: usize) {
        if let Some(road) = &mut self.road {
            road.choose(junction, way, self.route.length_m(), self.distance_m);
        }
    }

    pub fn with_control(mut self, control: Control) -> Self {
        self.control = control;
        self
    }

    pub fn control(&self) -> Control {
        self.control
    }

    /// A value the packet does not carry keeps its last reading, except heart rate.
    pub fn telemetry(&mut self, power_w: Option<i16>, cadence: Option<f32>, hr: Option<u8>) {
        if let Some(power) = power_w {
            self.power_w = power.max(0) as u16;
        }
        self.cadence_rpm = cadence.or(self.cadence_rpm);
        self.hr_bpm = hr.filter(|&bpm| bpm > 0);
    }

    pub fn brake(&mut self, left: bool, down: bool) {
        self.brakes[usize::from(!left)] = down;
    }

    /// For a pause: the bike stands still and no time passes until the next tick.
    pub fn stop(&mut self) {
        self.speed_mps = 0.0;
        self.last_tick_s = None;
        self.recent_power.clear();
        self.restart_erg();
    }

    /// The next watt target ramps from the rider's power again.
    fn restart_erg(&mut self) {
        self.ramp = None;
        self.since_s = None;
        self.eased = false;
    }

    /// For a lost link: a brake release may never arrive.
    pub fn clear_sensors(&mut self) {
        self.brakes = [false; 2];
        self.power_w = 0;
        self.cadence_rpm = None;
        self.hr_bpm = None;
    }

    /// Whether a workout runs: started and not yet at its end. An ERG target always does.
    pub fn workout_running(&self) -> bool {
        self.workout
            .as_ref()
            .is_some_and(|w| self.clock_s < w.seconds())
    }

    /// Starts `workout` at once, unless one is running. The clock, the intensity and
    /// the ramp start again, and the laps go on from the last one. True if started.
    pub fn start_workout(&mut self, workout: Workout) -> bool {
        if self.workout_running() {
            return false;
        }
        // The ride before the workout is lap 0, or the last lap of the one before.
        self.lap_base = self.workout.as_ref().map_or(self.lap_base + 1, |old| {
            self.lap_base + old.blocks.len() as u32 + 1
        });
        self.workout = Some(workout);
        self.clock_s = 0;
        self.intensity_pct = 100;
        self.hold_w = None;
        self.restart_erg();
        true
    }

    /// ERG at fixed watts outside a workout, from the rider's 3 s power within the
    /// range. Off gives way to the grade as a workout's end does: flat first. Only on
    /// a trainer that holds watts and while no workout (or ERG target) runs.
    pub fn hold(&mut self, on: bool) {
        if on == self.hold_w.is_some()
            || (on && (self.workout_running() || self.control != Control::Erg))
        {
            return;
        }
        let (low, high) = self.watts;
        self.hold_w = on.then(|| self.power_3s_w().max(low).min(high));
        self.restart_erg();
    }

    /// Changes the held watts by `steps` of 5 W, within the range.
    pub fn step_hold(&mut self, steps: i8) {
        let (low, high) = self.watts;
        if let Some(watts) = &mut self.hold_w {
            let stepped = i32::from(*watts) + i32::from(steps) * HOLD_STEP_W;
            *watts = stepped.max(i32::from(low)).min(i32::from(high)) as u16;
        }
    }

    pub fn hold_w(&self) -> Option<u16> {
        self.hold_w
    }

    /// Ends the running workout, which then counts as finished. An ERG target has no
    /// end to reach, so it stays. True if ended.
    pub fn end_workout(&mut self) -> bool {
        let seconds = self.workout.as_ref().map(Workout::seconds);
        match seconds {
            Some(end) if end != ENDLESS_S && self.clock_s < end => {
                self.clock_s = end;
                true
            }
            _ => false,
        }
    }

    /// Past the end of the workout, or of the route in a ride without one. A free
    /// ride's road has no end.
    pub fn finished(&self) -> bool {
        match &self.workout {
            Some(workout) => self.clock_s >= workout.seconds(),
            None => self.road.is_none() && self.route_done(),
        }
    }

    /// Past the end of the route, whatever the workout does.
    pub fn route_done(&self) -> bool {
        !self.route.repeating() && self.distance_m >= self.length_m()
    }

    fn course_position(&self, distance: f64) -> f64 {
        if self.route.repeating() {
            distance % self.length_m()
        } else {
            distance
        }
    }

    pub fn length_m(&self) -> f64 {
        self.route.length_m()
    }

    /// Where the bike is on its route. After its end it stays there on a flat road.
    pub fn here(&self) -> Point {
        let mut point = self.route.at(self.course_position(self.distance_m));
        if self.route_done() {
            point.grade_pct = 0.0;
        }
        point
    }

    pub fn grade_pct(&self) -> f64 {
        self.here().grade_pct
    }

    /// Changes a free ERG target by `steps` of 5 % of FTP, within the range. Does
    /// nothing in any other ride.
    pub fn step_target(&mut self, steps: i8) {
        let ftp = self.profile.ftp_w;
        let (low, high) = (f64::from(self.watts.0) / ftp, f64::from(self.watts.1) / ftp);
        let block = self.workout.as_mut().and_then(|w| w.blocks.first_mut());
        if let (true, Some(block)) = (self.free_target, block)
            && let Load::Ftp(share, _) = block.load
        {
            let share = (share + f64::from(steps) * TARGET_STEP_FTP).clamp(low, high);
            block.load = Load::Ftp(share, share);
        }
    }

    /// The easy target of a workout: 50 W, or the least the trainer takes.
    pub fn easy_watts(&self) -> u16 {
        self.watts.0
    }

    /// The watts last written if the trainer holds watts. A trainer without ERG
    /// gets the full target to show instead.
    pub fn target_w(&self) -> Option<u16> {
        if self.control != Control::Erg {
            let (block, into) = self.position();
            return self.block_watts(block, into);
        }
        match self.written {
            Some(Target::Watts(watts)) => Some(watts),
            _ => None,
        }
    }

    /// Whether the target is held down because the rider stalled.
    pub fn eased(&self) -> bool {
        self.eased
    }

    pub fn intensity_pct(&self) -> u16 {
        self.intensity_pct
    }

    pub fn set_intensity(&mut self, percent: u16) {
        self.intensity_pct = percent.clamp(INTENSITY.0, INTENSITY.1) / 5 * 5;
    }

    /// The running block and how far into it, see `Workout::at`. (0, 0) without a workout.
    pub fn position(&self) -> (usize, u32) {
        self.workout.as_ref().map_or((0, 0), |w| w.at(self.clock_s))
    }

    /// Jumps to the end of `block` if it is still the running one, so a repeat does no harm.
    pub fn skip(&mut self, block: u32) {
        let (running, into) = self.position();
        if running == block as usize
            && let Some(skipped) = self.workout.as_ref().and_then(|w| w.blocks.get(running))
        {
            self.clock_s += skipped.seconds - into;
        }
    }

    /// The watts `block` asks for `into` seconds in, at this intensity and within
    /// the trainer's range. None for a free block and after the end.
    pub fn block_watts(&self, block: usize, into: u32) -> Option<u16> {
        let watts = self
            .workout
            .as_ref()?
            .watts(block, into, self.profile.ftp_w)?
            * f64::from(self.intensity_pct)
            / 100.0;
        let (low, high) = (f64::from(self.watts.0), f64::from(self.watts.1));
        Some(watts.max(low).min(high).round() as u16)
    }

    /// Standing still without pedalling. Coasting downhill moves, so it is not this.
    pub fn waiting(&self) -> bool {
        self.speed_mps < STILL_MPS && self.power_w == 0
    }

    pub fn power_3s_w(&self) -> u16 {
        let sum: u32 = self.recent_power.iter().map(|&w| u32::from(w)).sum();
        (sum / self.recent_power.len().max(1) as u32) as u16
    }

    /// Over the recorded seconds.
    pub fn avg_power_w(&self) -> f64 {
        self.power_sum as f64 / f64::from(self.recorded_s.max(1))
    }

    /// Moves the bike. Returns a sample once per second, none during a rest break.
    pub fn tick(&mut self, now_s: f64) -> Option<Sample> {
        let dt = self
            .last_tick_s
            .replace(now_s)
            .map_or(0.0, |last| (now_s - last).clamp(0.0, MAX_STEP_S));
        self.speed_mps = physics::step(
            self.speed_mps,
            f64::from(self.power_w),
            self.grade_pct(),
            self.brakes.iter().filter(|&&held| held).count(),
            &self.profile,
            dt,
        );
        let before = self.distance_m;
        self.distance_m += self.speed_mps * dt;
        // Count circuit laps in FIT until a structured workout needs the lap field.
        if self.route.repeating()
            && self.workout.is_none()
            && self.course_position(before) > self.course_position(self.distance_m)
        {
            self.lap_base += 1;
        }
        if let Some(road) = &mut self.road {
            road.grow(&mut self.route, self.distance_m);
        }
        self.recent_power.push_back(self.power_w);
        if self.recent_power.len() > POWER_TICKS {
            self.recent_power.pop_front();
        }

        let second = now_s as u32;
        if self.waiting() || self.last_sample_s.is_some_and(|last| second <= last) {
            return None;
        }
        self.last_sample_s = Some(second);
        let here = self.here();
        let lap = self.lap_base + self.position().0 as u32;
        self.clock_s += 1;
        self.recorded_s += 1;
        self.power_sum += u64::from(self.power_w);
        self.ascent_m += (here.altitude_m - self.altitude_m).max(0.0);
        self.altitude_m = here.altitude_m;
        Some(Sample {
            elapsed_s: second,
            distance_m: self.distance_m,
            lat: Some(here.lat),
            lng: Some(here.lng),
            altitude_m: Some(here.altitude_m),
            grade_pct: self.grade_pct(),
            speed_mps: self.speed_mps,
            power_w: self.power_w,
            cadence_rpm: self.cadence_rpm.map(f64::from),
            hr_bpm: self.hr_bpm,
            target_power_w: self.target_w(),
            lap,
        })
    }

    /// The target to write to the trainer now, if any. Counts it as written.
    /// Call it on every tick: stalls are timed here.
    pub fn target_to_write(&mut self, now_s: f64) -> Option<Target> {
        let (block, into) = self.position();
        let target = match self.block_watts(block, into).or(self.hold_w) {
            _ if self.control == Control::None => return None,
            Some(watts) if self.control == Control::Erg => Target::Watts(self.erg(now_s, watts)),
            _ => {
                self.restart_erg();
                let grade = self.grade_ahead()?;
                // ERG gives way to the road in two steps: flat first, the grade a second later.
                let from_watts = matches!(self.written, Some(Target::Watts(_)));
                Target::Grade(if from_watts { 0.0 } else { grade })
            }
        };
        if !self.can_write(now_s) {
            return None;
        }
        if let Some(last) = self.written {
            let same = match (last, target) {
                (Target::Grade(a), Target::Grade(b)) => (a - b).abs() < MIN_CHANGE_PCT - 1e-9,
                (Target::Watts(a), Target::Watts(b)) => a.abs_diff(b) < MIN_CHANGE_W,
                _ => false,
            };
            if same {
                return None;
            }
        }
        self.last_write_s = Some(now_s);
        self.written = Some(target);
        Some(target)
    }

    fn grade_ahead(&self) -> Option<f64> {
        let ahead_m = self.course_position(self.distance_m + LEAD_M);
        let ahead = if ahead_m < self.length_m() {
            self.route.at(ahead_m).grade_pct * self.profile.difficulty
        } else {
            0.0
        };
        let grade = ahead.clamp(self.limits_pct.0, self.limits_pct.1);
        grade.is_finite().then_some(grade)
    }

    /// The watts to hold now on the way to `full`: eased after a stall, and
    /// ramping from the rider's own power once they pedal.
    fn erg(&mut self, now_s: f64, full: u16) -> u16 {
        let (slow, fast) = match self.cadence_rpm {
            Some(rpm) => (rpm < STALL_RPM, rpm >= RECOVERED_RPM),
            None => (self.power_w < STALL_W, self.power_w >= STALL_W),
        };
        let (changing, after) = if self.eased {
            (fast, RECOVERED_AFTER_S)
        } else {
            (slow, STALL_AFTER_S)
        };
        if !changing {
            self.since_s = None;
        } else if now_s - *self.since_s.get_or_insert(now_s) >= after {
            let eased = !self.eased;
            self.restart_erg();
            self.eased = eased;
        }

        let (low, high) = self.watts;
        if self.eased {
            return low;
        }
        // A stopped rider is left at the easy watts until pedalling. The ramp begins
        // with the first write, so a write held back by the rate limit does not eat into it.
        let open = self.can_write(now_s);
        if self.ramp.is_none() && !slow && open {
            let start = self.power_3s_w().max(low).min(high);
            self.ramp = Some((now_s, start));
        }
        let Some((from_s, start)) = self.ramp else {
            return low;
        };
        let share = ((now_s - from_s) / RAMP_S).clamp(0.0, 1.0);
        let (start, full) = (f64::from(start), f64::from(full));
        (start + (full - start) * share).round() as u16
    }

    fn can_write(&self, now_s: f64) -> bool {
        self.last_write_s
            .is_none_or(|at| now_s - at >= MIN_WRITE_GAP_S)
    }

    /// Keep the write interval after engagement or pause, but restore the riding
    /// coefficients on the next road target and restart any ERG ramp.
    pub fn wrote_easy(&mut self, now_s: f64) {
        self.last_write_s = Some(now_s);
        self.written = None;
        self.restart_erg();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::route::parse_gpx;
    use crate::workout::Block;

    /// The grade of the next write, on a route.
    fn grade(ride: &mut Ride, now_s: f64) -> Option<f64> {
        ride.target_to_write(now_s).map(|target| match target {
            Target::Grade(grade) => grade,
            other => panic!("{other:?}"),
        })
    }

    /// A road heading north that climbs at `grade_pct`.
    fn ride(length_m: u32, grade_pct: f64) -> Ride {
        let points: String = (0..=length_m / 10)
            .map(|i| {
                let d = f64::from(i * 10);
                let (lat, ele) = (d / 111_194.93, 500.0 + d * grade_pct / 100.0);
                format!(r#"<trkpt lat="{lat}" lon="7"><ele>{ele}</ele></trkpt>"#)
            })
            .collect();
        let route = parse_gpx(&format!("<gpx><trk><trkseg>{points}</trkseg></trk></gpx>")).unwrap();
        Ride::new(route, Profile::default(), (-10.0, 15.0)).with_watts((50, 400))
    }

    #[test]
    fn circuits_wrap_position_and_grade_but_never_the_recording() {
        let mut r = ride(500, 0.0);
        assert!(r.route.repeat_laps().is_err());
        let points: Vec<_> = (0..=40)
            .map(|i| {
                let a = std::f64::consts::TAU * f64::from(i) / 40.0;
                (0.0004 * a.cos(), 0.0004 * a.sin(), 10.0 + 1.5 * a.sin())
            })
            .collect();
        let mut route = crate::route::process(&points).unwrap();
        route.repeat_laps().unwrap();
        let length = route.length_m();
        let mut r = Ride::new(route, Profile::default(), (-10.0, 15.0));
        r.distance_m = length - 5.0;
        assert!((r.grade_ahead().unwrap() - r.route.at(5.0).grade_pct).abs() < 1e-8);
        r.telemetry(Some(250), Some(90.0), None);
        let samples: Vec<_> = (0..400)
            .filter_map(|i| r.tick(f64::from(i) * 0.25))
            .collect();
        let last = samples.last().unwrap();
        assert!(last.distance_m > length * 3.0 && !r.finished() && !r.route_done());
        assert_eq!(last.lat, Some(r.route.at(last.distance_m % length).lat));
        assert!(
            samples
                .windows(2)
                .all(|s| s[0].distance_m <= s[1].distance_m)
        );
        assert_eq!(last.lap, (last.distance_m / length) as u32);
    }

    #[test]
    fn trainer_gets_the_grade_within_limits() {
        assert!((grade(&mut ride(500, 8.0), 0.0).unwrap() - 8.0).abs() < 0.01);
        assert!((grade(&mut ride(500, -6.0), 0.0).unwrap() + 6.0).abs() < 0.01);
        // 25 % at full difficulty is cut off at 15 %, below -10 % too.
        assert_eq!(grade(&mut ride(500, 25.0), 0.0), Some(15.0));
        assert_eq!(grade(&mut ride(500, -25.0), 0.0), Some(-10.0));
        let mut narrow = ride(500, 25.0);
        narrow.limits_pct = (-1.0, 2.0);
        assert_eq!(grade(&mut narrow, 0.0), Some(2.0));
    }

    #[test]
    fn flat_setup_respects_the_write_gap_then_restores_drag_once() {
        let mut ride = ride(500, 0.0);
        ride.wrote_easy(0.0);
        assert_eq!(grade(&mut ride, 0.9), None);
        assert_eq!(grade(&mut ride, 1.0), Some(0.0));
        assert_eq!(grade(&mut ride, 2.0), None);
    }

    #[test]
    fn writes_only_on_change_and_at_most_once_a_second() {
        let mut ride = ride(500, 8.0);
        ride.wrote_easy(0.0);
        assert_eq!(grade(&mut ride, 0.9), None);
        assert!(grade(&mut ride, 1.0).is_some());
        assert_eq!(grade(&mut ride, 60.0), None);
        ride.written = Some(Target::Grade(7.85));
        assert_eq!(grade(&mut ride, 70.0), None);
        ride.written = Some(Target::Grade(7.75));
        assert!(grade(&mut ride, 71.0).is_some());
    }

    #[test]
    fn samples_once_a_second_and_goes_on_flat_after_the_finish() {
        let mut ride = ride(200, 5.0);
        ride.telemetry(Some(300), Some(90.0), Some(0));
        let samples: Vec<Sample> = (0..400)
            .filter_map(|i| ride.tick(f64::from(i) * 0.25))
            .collect();
        let seconds: Vec<u32> = samples.iter().map(|s| s.elapsed_s).collect();
        assert_eq!(seconds, (0..100).collect::<Vec<_>>());
        let (length, last) = (ride.length_m(), samples.last().unwrap());
        assert!(ride.finished() && last.distance_m > length + 100.0);
        assert_eq!(last.altitude_m, Some(ride.route.at(length).altitude_m));
        assert_eq!((last.grade_pct, last.hr_bpm), (0.0, None));
        assert_eq!(grade(&mut ride, 100.0), Some(0.0));
        assert_eq!((ride.recorded_s, ride.avg_power_w()), (100, 300.0));
        assert_eq!(ride.power_3s_w(), 300);
        assert!((ride.ascent_m - 10.0).abs() < 0.5, "{}", ride.ascent_m);
    }

    #[test]
    fn a_rest_break_is_not_recorded() {
        let mut ride = ride(500, 8.0);
        ride.telemetry(Some(200), Some(90.0), None);
        assert!(ride.tick(0.0).is_some());
        ride.telemetry(Some(0), Some(0.0), None);
        // Uphill without power the bike soon stands still.
        let rest = (1..80).filter_map(|i| ride.tick(f64::from(i) * 0.25));
        assert!(rest.count() < 10);
        assert!(ride.waiting() && ride.tick(30.0).is_none());
        ride.telemetry(Some(200), Some(90.0), None);
        assert!(!ride.waiting());
        assert_eq!(ride.tick(31.0).unwrap().elapsed_s, 31);
    }

    #[test]
    fn coasting_downhill_is_not_a_break() {
        let mut ride = ride(500, -5.0);
        let samples = (0..40).filter_map(|i| ride.tick(f64::from(i) * 0.25));
        assert!(samples.count() >= 6);
        assert!(!ride.waiting());
    }

    #[test]
    fn a_stall_moves_at_most_one_second() {
        let mut ride = ride(500, 0.0);
        ride.speed_mps = 10.0;
        ride.tick(0.0);
        ride.tick(100.0);
        assert!(ride.distance_m <= 10.0, "{}", ride.distance_m);
    }

    #[test]
    fn brakes_slow_the_ride_until_cleared() {
        let mut ride = ride(500, 0.0);
        ride.speed_mps = 10.0;
        ride.brake(true, true);
        ride.tick(0.0);
        ride.tick(1.0);
        let braked = ride.speed_mps;
        assert!(braked < 7.5, "{braked}");
        ride.clear_sensors();
        ride.tick(2.0);
        assert!(braked - ride.speed_mps < 1.0);
    }

    fn blocks(blocks: &[(u32, Load)]) -> Workout {
        let blocks = blocks
            .iter()
            .map(|&(seconds, load)| Block { seconds, load })
            .collect();
        Workout {
            name: "test".into(),
            blocks,
        }
    }

    /// A workout of (seconds, load) blocks for a 200 W FTP, on a flat road.
    fn workout(blocks: &[(u32, Load)]) -> Ride {
        ride(5000, 0.0).with_workout(self::blocks(blocks))
    }

    const STEADY: Load = Load::Ftp(1.0, 1.0);

    /// Rides from `from` to `to` seconds at 4 Hz and 200 W and returns the writes.
    fn pedal(ride: &mut Ride, from: u32, to: u32, rpm: Option<f32>) -> Vec<(u32, Target)> {
        pedal_at(ride, from, to, (200, rpm))
    }

    /// As `pedal`, at `power_w` and `rpm`.
    fn pedal_at(
        ride: &mut Ride,
        from: u32,
        to: u32,
        (power_w, rpm): (i16, Option<f32>),
    ) -> Vec<(u32, Target)> {
        let mut writes = Vec::new();
        for i in from * 4..to * 4 {
            let now = f64::from(i) * 0.25;
            ride.telemetry(Some(power_w), rpm, None);
            ride.tick(now);
            if let Some(target) = ride.target_to_write(now) {
                writes.push((i / 4, target));
            }
        }
        writes
    }

    fn watts(writes: &[(u32, Target)]) -> Vec<(u32, u16)> {
        writes
            .iter()
            .map(|&(at, target)| match target {
                Target::Watts(watts) => (at, watts),
                other => panic!("{other:?} at {at}"),
            })
            .collect()
    }

    #[test]
    fn workout_targets_follow_steady_ramp_and_interval_blocks() {
        let mut ride = workout(&[
            (10, STEADY),
            (5, Load::Ftp(1.0, 1.5)),
            (5, Load::Watts(120.0, 120.0)),
            (5, Load::Free),
            (5, STEADY),
        ]);
        // A rider at 50 W, the easy watts: the soft start, the ramp block in steps of
        // 20 W, then the next block. A new target goes out as the last second of the
        // old one is recorded, like a lead.
        let writes = pedal_at(&mut ride, 0, 28, (50, Some(90.0)));
        assert_eq!(
            watts(&writes[..11]),
            [
                (0, 50),
                (1, 80),
                (2, 110),
                (3, 140),
                (4, 170),
                (5, 200),
                (10, 220),
                (11, 240),
                (12, 260),
                (13, 280),
                (14, 120),
            ]
        );
        assert_eq!(writes[11], (19, Target::Grade(0.0)));
        // After the free block the climb starts from the rider's own power again.
        assert_eq!(writes[12], (24, Target::Watts(50)));
    }

    #[test]
    fn a_free_block_and_the_end_are_a_flat_road_and_samples_carry_lap_and_target() {
        let mut ride = workout(&[(3, STEADY), (3, Load::Free), (3, STEADY)]);
        let mut samples = Vec::new();
        let mut writes = Vec::new();
        for i in 0..60 {
            let now = f64::from(i) * 0.25;
            ride.telemetry(Some(100), Some(90.0), None);
            samples.extend(ride.tick(now));
            if let Some(target) = ride.target_to_write(now) {
                writes.push((i / 4, target));
            }
        }
        use Target::{Grade, Watts};
        assert_eq!(
            writes,
            [
                (0, Watts(100)),
                (1, Watts(120)),
                (2, Grade(0.0)),
                // The climb starts again after the free block, from the rider's 100 W.
                (5, Watts(100)),
                (6, Watts(120)),
                (7, Watts(140)),
                (8, Grade(0.0)),
            ]
        );
        let laps: Vec<u32> = samples.iter().map(|s| s.lap).collect();
        assert_eq!(laps, [0, 0, 0, 1, 1, 1, 2, 2, 2, 3, 3, 3, 3, 3, 3]);
        assert_eq!(samples[1].target_power_w, Some(100));
        assert_eq!(samples[2].target_power_w, Some(120));
        assert_eq!(samples[5].target_power_w, None);
        // The workout ends while the route goes on.
        assert!(ride.finished() && !ride.route_done() && ride.distance_m > 0.0);
    }

    #[test]
    fn a_stall_eases_and_pedalling_brings_the_target_back() {
        let mut ride = workout(&[(600, STEADY)]);
        pedal(&mut ride, 0, 10, Some(90.0));
        // Slow, but not for 3 s.
        assert!(pedal(&mut ride, 10, 12, Some(40.0)).is_empty());
        assert!(pedal(&mut ride, 12, 14, Some(55.0)).is_empty());
        assert_eq!(watts(&pedal(&mut ride, 14, 20, Some(40.0))), [(17, 50)]);
        assert!(ride.eased());
        // 55 rpm is not enough to come back. The rider now gives 60 W, and the climb
        // back starts from there.
        assert!(pedal_at(&mut ride, 20, 25, (60, Some(55.0))).is_empty());
        assert_eq!(
            watts(&pedal_at(&mut ride, 25, 35, (60, Some(60.0)))),
            [
                (26, 60),
                (27, 88),
                (28, 116),
                (29, 144),
                (30, 172),
                (31, 200)
            ]
        );
        assert!(!ride.eased());
    }

    #[test]
    fn without_cadence_power_tells_a_stall() {
        let mut ride = workout(&[(600, STEADY)]);
        pedal(&mut ride, 0, 10, None);
        for i in 40..60 {
            ride.telemetry(Some(5), None, None);
            ride.tick(f64::from(i) * 0.25);
            ride.target_to_write(f64::from(i) * 0.25);
        }
        assert!(ride.eased());
        assert_eq!(ride.target_w(), Some(50));
        assert!(!pedal(&mut ride, 15, 25, None).is_empty() && !ride.eased());
    }

    #[test]
    fn a_rider_who_has_not_started_is_left_at_easy() {
        let mut ride = workout(&[(600, STEADY)]);
        assert_eq!(watts(&pedal(&mut ride, 0, 10, Some(0.0))), [(0, 50)]);
        assert!(ride.eased());
    }

    #[test]
    fn a_pause_does_not_advance_and_watts_climb_again_after_it() {
        let mut ride = workout(&[(20, STEADY), (20, STEADY)]);
        pedal(&mut ride, 0, 10, Some(90.0));
        assert_eq!(ride.position(), (0, 10));
        // What the ride loop does on a pause: no ticks until resumed.
        ride.stop();
        ride.wrote_easy(10.0);
        assert_eq!(ride.position(), (0, 10));
        // The pause emptied the average: the first power read, 50 W, is the start.
        assert_eq!(
            watts(&pedal_at(&mut ride, 100, 103, (50, Some(90.0)))),
            [(100, 50), (101, 80), (102, 110)]
        );
        assert_eq!(ride.position(), (0, 13));
    }

    #[test]
    fn skip_and_intensity() {
        let mut ride = workout(&[(60, STEADY), (60, Load::Ftp(0.5, 0.5)), (60, STEADY)]);
        pedal(&mut ride, 0, 10, Some(90.0));
        ride.skip(0);
        // A double click names a block that is no longer running.
        ride.skip(0);
        assert_eq!(ride.position(), (1, 0));
        assert_eq!(watts(&pedal(&mut ride, 10, 11, Some(90.0))), [(10, 100)]);
        ride.set_intensity(113);
        assert_eq!(ride.intensity_pct(), 110);
        assert_eq!(watts(&pedal(&mut ride, 11, 12, Some(90.0))), [(11, 110)]);
        assert_eq!(ride.block_watts(2, 0), Some(220));
        ride.set_intensity(0);
        assert_eq!(ride.intensity_pct(), 50);
        ride.set_intensity(u16::MAX);
        assert_eq!(ride.intensity_pct(), 150);
        ride.skip(1);
        ride.skip(2);
        ride.skip(3);
        assert_eq!(ride.position(), (3, 0));
        assert!(ride.finished());
        assert_eq!(
            pedal(&mut ride, 12, 13, Some(90.0)),
            [(12, Target::Grade(0.0))]
        );
    }

    #[test]
    fn watts_stay_within_the_trainer_range() {
        let blocks = [(10, Load::Ftp(3.0, 3.0)), (10, Load::Watts(0.0, 0.0))];
        let mut ride = workout(&blocks);
        ride.set_intensity(150);
        assert_eq!(ride.block_watts(0, 0), Some(400));
        assert_eq!(ride.block_watts(1, 0), Some(50));
        let writes = pedal(&mut ride, 0, 18, Some(90.0));
        assert!(watts(&writes).iter().all(|&(_, w)| (50..=400).contains(&w)));
        // A trainer with a narrower range.
        let narrow = self::ride(5000, 0.0)
            .with_watts((80, 150))
            .with_workout(ride.workout.clone().unwrap());
        assert_eq!(narrow.block_watts(0, 0), Some(150));
        // The rider's own power starts the ramp, within the range: 60 W is lifted to
        // the easy 80 W, 100 W stays, and 200 W is cut to the top.
        for (rider, start) in [(60, 80), (100, 100), (200, 150)] {
            let mut ride = self::ride(5000, 0.0)
                .with_watts((80, 150))
                .with_workout(narrow.workout.clone().unwrap());
            assert_eq!(
                watts(&pedal_at(&mut ride, 0, 1, (rider, Some(90.0)))),
                [(0, start)]
            );
        }
    }

    /// The writes of a rider at `power_w` and 90 rpm on a first block of `target_w`.
    fn entry(power_w: i16, target_w: f64, seconds: u32) -> Vec<(u32, u16)> {
        let block = [(600, Load::Watts(target_w, target_w))];
        watts(&pedal_at(
            &mut workout(&block),
            0,
            seconds,
            (power_w, Some(90.0)),
        ))
    }

    #[test]
    fn the_climb_or_fall_to_the_first_block_starts_at_the_riders_power() {
        // A straight line over 5 s, within 1 W of rounding, and then it stops.
        for (from, to) in [(200_i16, 300_u16), (200, 150)] {
            let writes = entry(from, f64::from(to), 12);
            assert_eq!(writes[0], (0, from as u16));
            assert_eq!(writes.last(), Some(&(5, to)));
            for &(at, w) in &writes {
                let line = f64::from(from)
                    + (f64::from(to) - f64::from(from)) * f64::from(at.min(5)) / 5.0;
                assert!((f64::from(w) - line).abs() <= 1.0, "{at} s: {w} W");
            }
            assert_eq!(writes.len(), 6);
        }
    }

    #[test]
    fn a_rider_who_is_not_pedalling_starts_at_easy_and_waits() {
        // Below the easy watts: easy, then the climb to 300 W.
        for power in [0, 30] {
            assert_eq!(entry(power, 300.0, 3), [(0, 50), (1, 100), (2, 150)]);
        }
        // No pedalling: easy, and nothing more.
        for (power, rpm) in [(0, Some(0.0)), (0, None), (5, None), (300, Some(30.0))] {
            let mut ride = workout(&[(600, Load::Watts(300.0, 300.0))]);
            let writes = pedal_at(&mut ride, 0, 10, (power, rpm));
            assert_eq!(watts(&writes), [(0, 50)], "{power} W {rpm:?}");
            assert!(ride.eased() || ride.target_w() == Some(50));
        }
        // Pedalling again (a stall is over after 1 s at 60 rpm) climbs from there.
        let mut ride = workout(&[(600, Load::Watts(300.0, 300.0))]);
        pedal_at(&mut ride, 0, 10, (0, Some(0.0)));
        assert_eq!(
            watts(&pedal_at(&mut ride, 10, 14, (0, Some(90.0)))),
            [(11, 63), (12, 113), (13, 163)]
        );
    }

    #[test]
    fn a_sprint_starts_at_the_top_of_the_range() {
        assert_eq!(entry(1200, 300.0, 3), [(0, 400), (1, 380), (2, 360)]);
    }

    #[test]
    fn a_free_block_then_an_erg_block_does_not_drop_to_easy() {
        let mut ride = workout(&[(3, STEADY), (3, Load::Free), (30, STEADY)]);
        let writes = pedal(&mut ride, 0, 12, Some(90.0));
        assert!(watts(&writes[..1]) == [(0, 200)]);
        assert!(writes.iter().all(|&(_, t)| t != Target::Watts(50)));
    }

    #[test]
    fn erg_gives_way_to_the_road_flat_first_and_a_second_later() {
        let blocks = blocks(&[(3, STEADY)]);
        let mut climb = ride(5000, 8.0).with_workout(blocks.clone());
        let mut flat = ride(5000, 0.0).with_workout(blocks);
        for (ride, expected) in [(&mut climb, 2), (&mut flat, 1)] {
            let mut grades = Vec::new();
            for i in 0..40 {
                let now = f64::from(i) * 0.25;
                ride.telemetry(Some(200), Some(90.0), None);
                ride.tick(now);
                if let Some(Target::Grade(g)) = ride.target_to_write(now) {
                    grades.push((now, g));
                }
            }
            assert_eq!(grades.len(), expected, "{grades:?}");
            assert_eq!(grades[0].1, 0.0);
            if let Some(&(at, grade)) = grades.get(1) {
                assert!(at - grades[0].0 >= MIN_WRITE_GAP_S && (grade - 8.0).abs() < 0.01);
            }
        }
    }

    /// Rides `seconds` at 200 W and 90 rpm: (samples, writes).
    fn spin(ride: &mut Ride, seconds: u32) -> (Vec<Sample>, Vec<Target>) {
        let (mut samples, mut writes) = (Vec::new(), Vec::new());
        for i in 0..seconds * 4 {
            let now = f64::from(i) * 0.25;
            ride.telemetry(Some(200), Some(90.0), None);
            samples.extend(ride.tick(now));
            writes.extend(ride.target_to_write(now));
        }
        (samples, writes)
    }

    #[test]
    fn a_workout_on_a_climb_holds_watts_and_moves_on_the_route_grade() {
        let steady = blocks(&[(60, STEADY)]);
        let mut flat = ride(5000, 0.0).with_workout(steady.clone());
        let mut climb = ride(5000, 8.0).with_workout(steady);
        let (_, flat_writes) = spin(&mut flat, 40);
        let (samples, writes) = spin(&mut climb, 40);
        // The same watts on both, and the climb is slower.
        assert_eq!(writes, flat_writes);
        assert!(writes.iter().all(|w| matches!(w, Target::Watts(_))));
        assert!(
            climb.speed_mps < flat.speed_mps - 3.0,
            "{}",
            climb.speed_mps
        );
        let last = samples.last().unwrap();
        assert!((last.grade_pct - 8.0).abs() < 0.01);
        assert!(
            samples
                .iter()
                .all(|s| s.lat.is_some() && s.altitude_m.is_some())
        );
        assert!(last.lat.unwrap() > samples[0].lat.unwrap());
        assert_eq!(last.target_power_w, Some(200));
    }

    #[test]
    fn a_free_block_sends_the_route_grade_ahead_and_the_ends_are_independent() {
        let mut ride = ride(150, 8.0).with_workout(blocks(&[(3, STEADY), (600, Load::Free)]));
        let (_, writes) = spin(&mut ride, 5);
        assert!(matches!(writes.last(), Some(Target::Grade(g)) if (g - 8.0).abs() < 0.01));
        // Past the end of the route the workout goes on, on a flat road.
        let mut writes = Vec::new();
        for i in 20..1200 {
            let now = f64::from(i) * 0.25;
            ride.telemetry(Some(200), Some(90.0), None);
            ride.tick(now);
            writes.extend(ride.target_to_write(now));
        }
        assert!(ride.route_done() && !ride.finished());
        assert_eq!(
            (ride.grade_pct(), writes.last()),
            (0.0, Some(&Target::Grade(0.0)))
        );
    }

    /// The samples of seconds `from` to `to` at 200 W and 90 rpm.
    fn lapped(ride: &mut Ride, from: u32, to: u32) -> Vec<u32> {
        let mut laps = Vec::new();
        for i in from * 4..to * 4 {
            let now = f64::from(i) * 0.25;
            ride.telemetry(Some(200), Some(90.0), None);
            laps.extend(ride.tick(now).map(|s| s.lap));
            ride.target_to_write(now);
        }
        laps
    }

    #[test]
    fn workouts_started_and_ended_in_a_ride_get_growing_laps() {
        let block = |seconds| (seconds, STEADY);
        let mut ride = ride(5000, 0.0);
        assert!(!ride.workout_running() && !ride.end_workout());
        let mut laps = lapped(&mut ride, 0, 10);
        // Workout A of 3 blocks, ended during its second.
        assert!(ride.start_workout(blocks(&[block(5), block(5), block(5)])));
        laps.extend(lapped(&mut ride, 10, 17));
        assert!(ride.workout_running() && ride.end_workout() && !ride.workout_running());
        assert!(ride.finished() && !ride.end_workout());
        laps.extend(lapped(&mut ride, 17, 22));
        // Workout B of 2 blocks, run to the end, then 2 s of riding.
        assert!(ride.start_workout(blocks(&[block(3), block(3)])));
        laps.extend(lapped(&mut ride, 22, 30));
        let mut seen: Vec<u32> = laps.clone();
        seen.dedup();
        assert_eq!(seen, [0, 1, 2, 4, 5, 6, 7]);
        assert_eq!(laps.iter().filter(|&&lap| lap == 0).count(), 10);
        assert_eq!(laps.iter().filter(|&&lap| lap == 7).count(), 2);
    }

    #[test]
    fn a_ride_that_began_as_a_workout_takes_another_after_it() {
        let mut ride = workout(&[(3, STEADY), (3, STEADY)]);
        // The workout is running: a second one is refused and nothing changes.
        assert!(!ride.start_workout(blocks(&[(5, STEADY)])));
        let mut laps = lapped(&mut ride, 0, 8);
        assert!(ride.finished());
        assert!(ride.start_workout(blocks(&[(2, STEADY), (2, Load::Free)])));
        laps.extend(lapped(&mut ride, 8, 12));
        // The first one's blocks 0 and 1, the ride after it (2), then 3 and 4.
        laps.dedup();
        assert_eq!(laps, [0, 1, 2, 3, 4]);
    }

    #[test]
    fn an_erg_target_never_takes_a_workout_and_cannot_be_ended() {
        let mut ride = ride(5000, 0.0).with_target(150, true);
        lapped(&mut ride, 0, 5);
        assert!(!ride.start_workout(blocks(&[(5, STEADY)])) && !ride.end_workout());
        assert!(ride.workout_running() && !ride.finished());
        assert_eq!(ride.block_watts(0, 0), Some(150));
    }

    #[test]
    fn starting_and_ending_a_workout_leave_the_course_alone() {
        let mut ride = ride(5000, 4.0);
        lapped(&mut ride, 0, 10);
        let before = (ride.distance_m, ride.grade_pct(), ride.speed_mps);
        ride.set_intensity(130);
        assert!(ride.start_workout(blocks(&[(60, STEADY)])));
        // Intensity, clock and ramp start again.
        assert_eq!((ride.intensity_pct(), ride.position()), (100, (0, 0)));
        assert_eq!((ride.distance_m, ride.grade_pct(), ride.speed_mps), before);
        ride.set_intensity(130);
        ride.end_workout();
        assert_eq!((ride.distance_m, ride.grade_pct(), ride.speed_mps), before);
        // Skip and intensity name a workout that is over.
        ride.skip(0);
        assert_eq!(ride.position(), (1, 0));
        // The next workout starts at 100 % and at its first block again.
        assert!(ride.start_workout(blocks(&[(60, STEADY)])));
        assert_eq!((ride.intensity_pct(), ride.position()), (100, (0, 0)));
    }

    #[test]
    fn a_free_target_steps_by_5_percent_of_ftp_within_the_range() {
        let mut ride = ride(5000, 0.0).with_target(150, true);
        spin(&mut ride, 10);
        assert_eq!(ride.target_w(), Some(150));
        // 5 % of a 200 W FTP is 10 W.
        ride.step_target(2);
        assert_eq!(ride.block_watts(0, 0), Some(170));
        ride.step_target(-1);
        assert_eq!(ride.block_watts(0, 0), Some(160));
        ride.step_target(i8::MAX);
        assert_eq!(ride.block_watts(0, 0), Some(400));
        ride.step_target(i8::MIN);
        assert_eq!(ride.block_watts(0, 0), Some(50));
        // It never ends.
        assert!(!ride.finished());

        let mut fixed = self::ride(5000, 0.0).with_target(150, false);
        fixed.step_target(5);
        assert_eq!(fixed.block_watts(0, 0), Some(150));
        // A target outside the range starts at its edge.
        let high = self::ride(5000, 0.0).with_target(900, false);
        assert_eq!(high.block_watts(0, 0), Some(400));
    }

    #[test]
    fn held_watts_start_at_the_riders_power_step_by_5_w_and_give_way_flat_first() {
        let mut ride = ride(5000, 6.0);
        pedal(&mut ride, 0, 10, Some(90.0));
        ride.step_hold(1);
        assert_eq!(ride.hold_w(), None);
        ride.hold(true);
        assert_eq!(ride.hold_w(), Some(200));
        // Held at the rider's power from the first write: no drop to the easy watts.
        let held = pedal(&mut ride, 10, 13, Some(90.0));
        assert!(!held.is_empty() && held.iter().all(|w| w.1 == Target::Watts(200)));
        ride.step_hold(2);
        assert_eq!(ride.hold_w(), Some(210));
        ride.step_hold(i8::MIN);
        assert_eq!(ride.hold_w(), Some(50));
        ride.step_hold(i8::MAX);
        assert_eq!(ride.hold_w(), Some(400));
        // On again keeps the watts.
        ride.hold(true);
        assert_eq!(ride.hold_w(), Some(400));
        // A step during the ramp goes on climbing from where the ramp began.
        assert_eq!(
            pedal(&mut ride, 13, 16, Some(90.0)).last().unwrap().1,
            Target::Watts(400)
        );
        // Off: a flat grade first, the route grade a second later.
        ride.hold(false);
        let after = pedal(&mut ride, 16, 19, Some(90.0));
        assert_eq!(after[0].1, Target::Grade(0.0));
        assert!(matches!(after[1], (_, Target::Grade(g)) if (g - 6.0).abs() < 0.01));
        // Never laps, and never in a workout or on a trainer without ERG.
        assert_eq!(ride.position(), (0, 0));
        ride.hold(true);
        assert!(ride.start_workout(blocks(&[(60, STEADY)])));
        assert_eq!(ride.hold_w(), None);
        ride.hold(true);
        assert_eq!(ride.hold_w(), None);
        let mut sim = self::ride(5000, 0.0).with_control(Control::Sim);
        sim.hold(true);
        assert_eq!(sim.hold_w(), None);
    }

    #[test]
    fn without_erg_the_target_is_shown_and_recorded_and_the_trainer_gets_the_grade() {
        let workout = blocks(&[(60, STEADY)]);
        let mut sim = ride(5000, 8.0)
            .with_workout(workout.clone())
            .with_control(Control::Sim);
        let (samples, writes) = spin(&mut sim, 10);
        assert!(matches!(writes[..], [Target::Grade(g)] if (g - 8.0).abs() < 0.01));
        assert_eq!(sim.target_w(), Some(200));
        assert!(samples.iter().all(|s| s.target_power_w == Some(200)));

        let mut none = ride(5000, 8.0)
            .with_workout(workout)
            .with_control(Control::None);
        let (samples, writes) = spin(&mut none, 10);
        assert!(writes.is_empty());
        assert_eq!(samples[3].target_power_w, Some(200));
    }
}
