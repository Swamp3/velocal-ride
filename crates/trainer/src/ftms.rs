//! Byte-level FTMS encoding and decoding. No I/O. All values are little-endian.

use uuid::Uuid;

pub const fn uuid16(short: u16) -> Uuid {
    Uuid::from_u128(0x0000_0000_0000_1000_8000_0080_5f9b_34fb | ((short as u128) << 96))
}

pub const SERVICE: Uuid = uuid16(0x1826);
pub const FEATURE: Uuid = uuid16(0x2ACC);
pub const INDOOR_BIKE_DATA: Uuid = uuid16(0x2AD2);
pub const POWER_RANGE: Uuid = uuid16(0x2AD8);
pub const CONTROL_POINT: Uuid = uuid16(0x2AD9);
pub const STATUS: Uuid = uuid16(0x2ADA);

#[derive(Debug, Default, PartialEq)]
pub struct BikeData {
    /// Flywheel speed as reported by the trainer, not road speed.
    pub speed_kmh: Option<f32>,
    pub cadence_rpm: Option<f32>,
    pub power_w: Option<i16>,
    pub heart_rate_bpm: Option<u8>,
}

/// Returns `None` if the packet is shorter than its flags announce.
pub fn parse_bike_data(bytes: &[u8]) -> Option<BikeData> {
    let mut rest = bytes;
    let mut take = |n: usize| {
        let (head, tail) = rest.split_at_checked(n)?;
        rest = tail;
        Some(head)
    };
    let u16_of = |b: &[u8]| u16::from_le_bytes([b[0], b[1]]);

    let flags = u16_of(take(2)?);
    let has = |bit: u16| flags & (1 << bit) != 0;
    let mut data = BikeData::default();

    // Bit 0 ("More Data") is inverted: speed is present when it is clear.
    if !has(0) {
        data.speed_kmh = Some(f32::from(u16_of(take(2)?)) / 100.0);
    }
    if has(1) {
        take(2)?; // average speed
    }
    if has(2) {
        data.cadence_rpm = Some(f32::from(u16_of(take(2)?)) / 2.0);
    }
    if has(3) {
        take(2)?; // average cadence
    }
    if has(4) {
        take(3)?; // total distance
    }
    if has(5) {
        take(2)?; // resistance level
    }
    if has(6) {
        data.power_w = Some(u16_of(take(2)?) as i16);
    }
    if has(7) {
        take(2)?; // average power
    }
    if has(8) {
        take(5)?; // expended energy
    }
    if has(9) {
        data.heart_rate_bpm = Some(take(1)?[0]);
    }
    Some(data)
}

#[derive(Debug, Clone, Copy)]
pub struct Features {
    pub machine: u32,
    pub target: u32,
}

impl Features {
    pub fn parse(bytes: &[u8]) -> Option<Self> {
        Some(Self {
            machine: u32::from_le_bytes(bytes.get(0..4)?.try_into().ok()?),
            target: u32::from_le_bytes(bytes.get(4..8)?.try_into().ok()?),
        })
    }

    pub fn power_target(&self) -> bool {
        self.target & (1 << 3) != 0
    }

    pub fn simulation(&self) -> bool {
        self.target & (1 << 13) != 0
    }
}

/// Supported Power Range: (minimum, maximum) in watts.
pub fn parse_power_range(bytes: &[u8]) -> Option<(i16, i16)> {
    Some((
        i16::from_le_bytes(bytes.get(0..2)?.try_into().ok()?),
        i16::from_le_bytes(bytes.get(2..4)?.try_into().ok()?),
    ))
}

#[derive(Debug, Clone, Copy)]
pub enum Command {
    RequestControl,
    Reset,
    TargetPower(i16),
    Start,
    Simulation { grade_pct: f32, crr: f32, cw: f32 },
}

impl Command {
    pub fn encode(self) -> Vec<u8> {
        match self {
            Self::RequestControl => vec![0x00],
            Self::Reset => vec![0x01],
            Self::TargetPower(watts) => {
                let [a, b] = watts.to_le_bytes();
                vec![0x05, a, b]
            }
            Self::Start => vec![0x07],
            Self::Simulation { grade_pct, crr, cw } => {
                let [a, b] = ((grade_pct * 100.0).round() as i16).to_le_bytes();
                // Wind speed is fixed at zero.
                vec![
                    0x11,
                    0,
                    0,
                    a,
                    b,
                    (crr * 10_000.0).round() as u8,
                    (cw * 100.0).round() as u8,
                ]
            }
        }
    }
}

/// Parses a Control Point indication into (request opcode, result code).
pub fn parse_response(bytes: &[u8]) -> Option<(u8, u8)> {
    match bytes {
        [0x80, opcode, result, ..] => Some((*opcode, *result)),
        _ => None,
    }
}

pub fn result_name(result: u8) -> &'static str {
    match result {
        0x01 => "success",
        0x02 => "op code not supported",
        0x03 => "invalid parameter",
        0x04 => "operation failed",
        0x05 => "control not permitted",
        _ => "unknown result",
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uuids_use_the_bluetooth_base() {
        assert_eq!(SERVICE.to_string(), "00001826-0000-1000-8000-00805f9b34fb");
    }

    #[test]
    fn bike_data_with_speed_cadence_power() {
        // flags 0x0044: speed (bit 0 clear), cadence, power
        let data = parse_bike_data(&[0x44, 0x00, 0xB8, 0x0B, 0xB4, 0x00, 0xC8, 0x00]).unwrap();
        assert_eq!(data.speed_kmh, Some(30.0));
        assert_eq!(data.cadence_rpm, Some(90.0));
        assert_eq!(data.power_w, Some(200));
        assert_eq!(data.heart_rate_bpm, None);
    }

    #[test]
    fn bike_data_skips_unused_fields() {
        // More Data set (no speed), distance (3 bytes), power, heart rate
        let data = parse_bike_data(&[0x51, 0x02, 1, 2, 3, 0x2C, 0x01, 142]).unwrap();
        assert_eq!(data.speed_kmh, None);
        assert_eq!(data.power_w, Some(300));
        assert_eq!(data.heart_rate_bpm, Some(142));
    }

    #[test]
    fn truncated_bike_data_is_rejected() {
        assert_eq!(parse_bike_data(&[0x44, 0x00, 0xB8]), None);
        assert_eq!(parse_bike_data(&[]), None);
    }

    #[test]
    fn commands_encode() {
        assert_eq!(Command::TargetPower(200).encode(), [0x05, 0xC8, 0x00]);
        let sim = Command::Simulation {
            grade_pct: -2.5,
            crr: 0.004,
            cw: 0.2,
        };
        assert_eq!(sim.encode(), [0x11, 0, 0, 0x06, 0xFF, 40, 20]);
    }

    #[test]
    fn responses_and_features_parse() {
        assert_eq!(parse_response(&[0x80, 0x05, 0x01]), Some((0x05, 0x01)));
        assert_eq!(parse_response(&[0x05, 0x01]), None);
        let features = Features::parse(&[0, 0, 0, 0, 0x08, 0x20, 0, 0]).unwrap();
        assert!(features.power_target() && features.simulation());
    }
}
