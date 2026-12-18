//! Road speed from power and grade (PLAN.md section 4).

use crate::profile::Profile;

const G: f64 = 9.81;
const EFFICIENCY: f64 = 0.976;
const AIR_DENSITY: f64 = 1.225;
const ROTATING_MASS_KG: f64 = 1.0;
/// Braking in g with one and with both brakes held.
const BRAKE_G: [f64; 3] = [0.0, 0.3, 0.5];

/// Drag coefficient in kg/m. The virtual road uses 0.5 * cw * v².
/// The trainer computes drag from its own speed and firmware interpretation of cw.
pub fn wind_coefficient(profile: &Profile) -> f64 {
    AIR_DENSITY * profile.cda
}

/// Speed in m/s after `dt` seconds.
pub fn step(
    speed_mps: f64,
    power_w: f64,
    grade_pct: f64,
    brakes_held: usize,
    profile: &Profile,
    dt: f64,
) -> f64 {
    let mass_kg = profile.rider_kg + profile.bike_kg;
    let theta = (grade_pct / 100.0).atan();
    let gravity = mass_kg * G * theta.sin();
    let rolling = mass_kg * G * profile.crr * theta.cos();
    let air = 0.5 * wind_coefficient(profile) * speed_mps * speed_mps.abs();
    let brake = mass_kg * G * BRAKE_G[brakes_held.min(2)];
    let drive = power_w * EFFICIENCY / speed_mps.max(1.0);
    let acceleration = (drive - gravity - rolling - air - brake) / (mass_kg + ROTATING_MASS_KG);
    // `max` also turns NaN into 0.
    (speed_mps + acceleration * dt).max(0.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 83 kg with the bike, the reference mass.
    const RIDER: Profile = Profile {
        rider_kg: 75.0,
        bike_kg: 8.0,
        ftp_w: 200.0,
        cda: 0.32,
        crr: 0.004,
        difficulty: 0.5,
        hr_zones_bpm: [115, 135, 150, 165],
    };

    fn settle(power: f64, grade: f64) -> f64 {
        (0..4000).fold(0.0, |v, _| step(v, power, grade, 0, &RIDER, 0.25)) * 3.6
    }

    #[test]
    fn matches_the_reference_speeds() {
        let flat = settle(200.0, 0.0);
        assert!((flat - 34.0).abs() <= 0.2, "{flat}");
        let climb = settle(250.0, 8.0);
        assert!((climb - 12.5).abs() <= 0.2, "{climb}");
    }

    #[test]
    fn never_negative_or_nan() {
        for grade in [-25.0, 0.0, 15.0, 25.0] {
            for power in [0.0, 50.0, 2500.0] {
                for brakes in 0..3 {
                    let mut v = 0.0;
                    for _ in 0..100 {
                        v = step(v, power, grade, brakes, &RIDER, 1.0);
                        assert!(v.is_finite() && v >= 0.0, "{grade} {power} {brakes} {v}");
                    }
                }
            }
        }
        assert_eq!(step(0.0, 0.0, 15.0, 0, &RIDER, 0.25), 0.0);
        assert_eq!(step(5.0, f64::NAN, 0.0, 0, &RIDER, 0.25), 0.0);
    }

    #[test]
    fn the_profile_changes_the_speed() {
        let heavy = Profile {
            rider_kg: 100.0,
            ..RIDER
        };
        let upright = Profile { cda: 0.5, ..RIDER };
        let soft = Profile { crr: 0.01, ..RIDER };
        for worse in [heavy, upright, soft] {
            assert!(
                step(8.0, 200.0, 3.0, 0, &worse, 1.0) < step(8.0, 200.0, 3.0, 0, &RIDER, 1.0),
                "{worse:?}"
            );
        }
    }

    #[test]
    fn rolls_downhill_from_rest() {
        assert!(step(0.0, 0.0, -5.0, 0, &RIDER, 0.25) > 0.0);
    }

    #[test]
    fn two_brakes_stop_faster_than_one() {
        let one = step(10.0, 0.0, 0.0, 1, &RIDER, 0.25);
        let both = step(10.0, 0.0, 0.0, 2, &RIDER, 0.25);
        assert!(both < one && one < step(10.0, 0.0, 0.0, 0, &RIDER, 0.25));
    }
}
