//! Gear, brakes and buttons from Wahoo characteristics. Undocumented: worked out
//! from captures of a KICKR BIKE SHIFT, so it may change with firmware.

use uuid::Uuid;

pub const GEAR: Uuid = Uuid::from_u128(0xa026e03a_0a7d_4ab3_97fa_f1500f9feb8b);

pub const BUTTONS: Uuid = Uuid::from_u128(0xa026e03c_0a7d_4ab3_97fa_f1500f9feb8b);

/// Indexed by bit number: 0..6 are on the left, 6..12 on the right.
pub(crate) const BUTTON_NAMES: [&str; 12] = [
    "left brake",
    "left top front",
    "left top back",
    "left shift 1",
    "left shift 2",
    "left steer",
    "right brake",
    "right top back",
    "right top front",
    "right shift 1",
    "right shift 2",
    "right steer",
];

/// A press or release: (button, is pressed). Longer packets on the same
/// characteristic are status summaries and return `None`.
pub fn parse_button(bytes: &[u8]) -> Option<(&'static str, bool)> {
    let &[low, high, state] = bytes else {
        return None;
    };
    let mask = u16::from_le_bytes([low, high]);
    if !mask.is_power_of_two() {
        return None;
    }
    let name = BUTTON_NAMES.get(mask.trailing_zeros() as usize)?;
    Some((name, state & 0x80 != 0))
}

/// Positions count from 1. A higher rear position is a harder gear.
#[derive(Debug, PartialEq)]
pub struct Gear {
    pub front: u8,
    pub front_count: u8,
    pub rear: u8,
    pub rear_count: u8,
}

/// Bytes 2..6 are front index, rear index, front count, rear count.
pub fn parse_gear(bytes: &[u8]) -> Option<Gear> {
    let &[_, _, front, rear, front_count, rear_count, ..] = bytes else {
        return None;
    };
    (front < front_count && rear < rear_count).then(|| Gear {
        front: front + 1,
        front_count,
        rear: rear + 1,
        rear_count,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_the_synthetic_shifts() {
        let mut rear: Vec<u8> = include_str!("../testdata/kickr-shift-ride.log")
            .lines()
            .filter(|l| l.contains("a026e03a"))
            .map(|line| {
                let hex = line.split(' ').nth(2).unwrap();
                let bytes: Vec<u8> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect();
                parse_gear(&bytes).unwrap().rear
            })
            .collect();
        rear.dedup();
        // Three shifts harder, then three back.
        assert_eq!(rear, [7, 8, 9, 10, 9, 8, 7]);
    }

    #[test]
    fn names_every_synthetic_press() {
        let pressed: Vec<&str> = include_str!("../testdata/kickr-shift-buttons.log")
            .lines()
            .filter(|l| l.contains("a026e03c"))
            .filter_map(|line| {
                let hex = line.split(' ').nth(2).unwrap();
                let bytes: Vec<u8> = (0..hex.len())
                    .step_by(2)
                    .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
                    .collect();
                parse_button(&bytes)
            })
            .filter_map(|(name, down)| down.then_some(name))
            .collect();
        // The order in which they were pressed.
        assert_eq!(
            pressed,
            [
                "left brake",
                "right brake",
                "left shift 1",
                "left shift 2",
                "right shift 1",
                "right shift 2",
                "left steer",
                "right steer",
                "left top front",
                "left top back",
                "right top front",
                "right top back",
            ]
        );
    }

    #[test]
    fn rejects_nonsense() {
        assert_eq!(parse_gear(&[7, 0, 0, 6]), None);
        assert_eq!(parse_gear(&[7, 0, 0, 12, 2, 12]), None);
        // Bit 12 has no name, and two buttons at once are not one press.
        assert_eq!(parse_button(&[0, 0x10, 0x80]), None);
        assert_eq!(parse_button(&[0x21, 0, 0x80]), None);
    }
}
