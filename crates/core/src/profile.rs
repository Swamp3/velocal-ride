//! Rider and bike settings.

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Profile {
    pub rider_kg: f64,
    pub bike_kg: f64,
    pub ftp_w: f64,
    pub cda: f64,
    pub crr: f64,
    /// Share of the true grade sent to the trainer.
    pub difficulty: f64,
    /// Where heart rate zones 2 to 5 start.
    pub hr_zones_bpm: [u8; 4],
}

impl Default for Profile {
    fn default() -> Self {
        Self {
            rider_kg: 75.0,
            bike_kg: 8.0,
            ftp_w: 200.0,
            cda: 0.32,
            crr: 0.004,
            difficulty: 1.0,
            hr_zones_bpm: [115, 135, 150, 165],
        }
    }
}

impl Profile {
    pub fn validate(&self) -> Result<()> {
        for (name, value, min, max) in [
            ("rider weight (kg)", self.rider_kg, 30.0, 200.0),
            ("bike weight (kg)", self.bike_kg, 5.0, 30.0),
            ("FTP (W)", self.ftp_w, 50.0, 500.0),
            ("CdA", self.cda, 0.15, 0.6),
            ("Crr", self.crr, 0.002, 0.02),
            ("difficulty", self.difficulty, 0.0, 1.0),
        ] {
            // A range never contains NaN.
            ensure!(
                (min..=max).contains(&value),
                "{name} must be between {min} and {max}"
            );
        }
        let z = self.hr_zones_bpm;
        ensure!(
            z.windows(2).all(|w| w[0] < w[1]) && z[0] >= 60 && z[3] <= 220,
            "heart rate zones must rise from 60 to at most 220 bpm"
        );
        Ok(())
    }

    /// The Coggan power zone, 1 to 7.
    pub fn power_zone(&self, watts: u16) -> u8 {
        let above = [0.55, 0.75, 0.90, 1.05, 1.20, 1.50]
            .iter()
            .filter(|&&share| f64::from(watts) > share * self.ftp_w);
        1 + above.count() as u8
    }

    /// The heart rate zone, 1 to 5.
    pub fn hr_zone(&self, bpm: u8) -> u8 {
        1 + self
            .hr_zones_bpm
            .iter()
            .filter(|&&from| bpm >= from)
            .count() as u8
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_values_out_of_range_or_not_finite() {
        Profile::default().validate().unwrap();
        let bad: [fn(&mut Profile); 8] = [
            |p| p.rider_kg = 29.0,
            |p| p.bike_kg = 31.0,
            |p| p.ftp_w = f64::INFINITY,
            |p| p.cda = f64::NAN,
            |p| p.crr = 0.0,
            |p| p.difficulty = 1.1,
            |p| p.hr_zones_bpm = [115, 135, 135, 165],
            |p| p.hr_zones_bpm = [115, 135, 150, 230],
        ];
        for change in bad {
            let mut profile = Profile::default();
            change(&mut profile);
            assert!(profile.validate().is_err(), "{profile:?}");
        }
    }

    #[test]
    fn zones_follow_ftp_and_the_heart_rate_boundaries() {
        let p = Profile::default(); // FTP 200 W
        let watts = [0, 110, 111, 150, 180, 210, 240, 300, 301];
        assert_eq!(watts.map(|w| p.power_zone(w)), [1, 1, 2, 2, 3, 4, 5, 6, 7]);
        let bpm = [60, 114, 115, 135, 150, 165, 200];
        assert_eq!(bpm.map(|b| p.hr_zone(b)), [1, 1, 2, 3, 4, 5, 5]);
    }
}
