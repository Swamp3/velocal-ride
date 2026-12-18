//! Structured workouts: `.zwo`, `.erg` and `.mrc` import. The file is untrusted.

use anyhow::{Context, Result, bail, ensure};
use roxmltree::{Document, Node};

/// The caller checks this before reading the file.
pub const MAX_FILE_BYTES: u64 = 1024 * 1024;
const MAX_BLOCKS: usize = 500;
const MAX_SECONDS: u32 = 12 * 3600;
const MAX_FTP_SHARE: f64 = 3.0;
const MAX_WATTS: f64 = 2000.0;

/// What a block asks of the rider, from its start to its end.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Load {
    /// No target: the pedals behave as on a flat road.
    Free,
    /// Shares of FTP.
    Ftp(f64, f64),
    Watts(f64, f64),
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Block {
    pub seconds: u32,
    pub load: Load,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Workout {
    pub name: String,
    pub blocks: Vec<Block>,
}

impl Workout {
    pub fn seconds(&self) -> u32 {
        self.blocks.iter().map(|b| b.seconds).sum()
    }

    /// The block running `second` seconds in, and how far into it. After the end
    /// the index is the number of blocks.
    pub fn at(&self, mut second: u32) -> (usize, u32) {
        for (i, block) in self.blocks.iter().enumerate() {
            if second < block.seconds {
                return (i, second);
            }
            second -= block.seconds;
        }
        (self.blocks.len(), second)
    }

    /// The watts `block` asks for `into` seconds in, for this FTP, before any limit.
    /// None for a free block and after the end.
    pub fn watts(&self, block: usize, into: u32, ftp_w: f64) -> Option<f64> {
        let block = self.blocks.get(block)?;
        let (from, to, unit) = match block.load {
            Load::Free => return None,
            Load::Ftp(from, to) => (from, to, ftp_w),
            Load::Watts(from, to) => (from, to, 1.0),
        };
        let done = f64::from(into) / f64::from(block.seconds);
        Some((from + (to - from) * done) * unit)
    }
}

/// `format` is the file's extension. A name inside a `.zwo` wins over `name`.
pub fn parse(format: &str, name: &str, text: &str) -> Result<Workout> {
    ensure!(
        text.len() as u64 <= MAX_FILE_BYTES,
        "the file is larger than 1 MB"
    );
    let workout = match format {
        "zwo" => zwo(name, text)?,
        "erg" => course(name, text, "MINUTES WATTS")?,
        "mrc" => course(name, text, "MINUTES PERCENT")?,
        "velocal" => velocal(name, text)?,
        _ => bail!("not a .zwo, .erg or .mrc file"),
    };
    check(&workout)?;
    Ok(workout)
}

/// The marker line that starts a calendar workout block.
pub const VELOCAL_MARKER: &str = "velocal-workout 1";
const MAX_LINES: usize = 100;
const MAX_REPEAT: usize = 50;

/// A `velocal-workout 1` block, the marker its line 1 (PLAN.md, Training plans).
fn velocal(name: &str, text: &str) -> Result<Workout> {
    let lines: Vec<&str> = text.lines().collect();
    ensure!(lines.len() <= MAX_LINES, "more than {MAX_LINES} lines");
    let first = lines.first().map_or("", |l| l.trim());
    if first != VELOCAL_MARKER {
        bail!(
            "line 1: the marker must be \"{VELOCAL_MARKER}\" (1 is the format version, \
             not a counter), found \"{first}\""
        );
    }
    let mut blocks = Vec::new();
    for (i, line) in lines.iter().enumerate().skip(1) {
        let line_steps = velocal_line(line).with_context(|| format!("line {}", i + 1))?;
        blocks.extend(line_steps);
        // Before `check`, so a long repeat never fills memory.
        ensure!(
            blocks.len() <= MAX_BLOCKS,
            "line {}: more than {MAX_BLOCKS} steps once repeats are counted out",
            i + 1
        );
    }
    Ok(Workout {
        name: name.to_string(),
        blocks,
    })
}

/// A step, or a repeat of steps, expanded.
fn velocal_line(line: &str) -> Result<Vec<Block>> {
    let line = line.trim();
    let Some((count, rest)) = line.split_once('(') else {
        return Ok(vec![velocal_step(line)?]);
    };
    let count = count.trim();
    let times = count
        .strip_suffix(['x', 'X'])
        .filter(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        .and_then(|n| n.parse::<usize>().ok())
        .filter(|n| (1..=MAX_REPEAT).contains(n))
        .with_context(|| {
            format!("a repeat starts with 1x( to {MAX_REPEAT}x(, found \"{count}(\"")
        })?;
    let inner = rest
        .trim_end()
        .strip_suffix(')')
        .context("the repeat has no closing \")\"")?;
    ensure!(!inner.contains(['(', ')']), "no repeat inside a repeat");
    let steps = inner
        .split(',')
        .map(velocal_step)
        .collect::<Result<Vec<_>>>()?;
    // Checked before expanding.
    ensure!(
        steps.len() * times <= MAX_BLOCKS,
        "more than {MAX_BLOCKS} steps once repeats are counted out"
    );
    Ok(steps.repeat(times))
}

/// `12m 90%` or `10m 50-75%`.
fn velocal_step(step: &str) -> Result<Block> {
    let mut parts = step.split_whitespace();
    let (Some(duration), Some(target), None) = (parts.next(), parts.next(), parts.next()) else {
        bail!(
            "expected a duration and a target, like \"12m 90%\", found \"{}\"",
            step.trim()
        );
    };
    let seconds = velocal_duration(duration).with_context(|| {
        format!("\"{duration}\" is not a duration of 1 s to 12 h, like 30s, 12m, 1h or 1m30s")
    })?;
    let share = |n: &str| {
        (!n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
            .then(|| n.parse::<u32>().ok())
            .flatten()
            .filter(|&p| p <= 300)
            .map(|p| f64::from(p) / 100.0)
    };
    let percent = target
        .strip_suffix('%')
        .with_context(|| format!("\"{target}\": the target must be in % of FTP, like 90%"))?;
    let (from, to) = percent.split_once('-').unwrap_or((percent, percent));
    let (Some(from), Some(to)) = (share(from), share(to)) else {
        bail!("\"{target}\": the target must be 0 to 300 % of FTP, like 90% or 50-75%");
    };
    Ok(Block {
        seconds,
        load: Load::Ftp(from, to),
    })
}

/// Whole numbers with `h`, `m`, `s` in that order, each at most once.
fn velocal_duration(text: &str) -> Option<u32> {
    let mut seconds = 0u32;
    let mut rest = text;
    let mut units = [('h', 3600), ('m', 60), ('s', 1)].as_slice();
    while !rest.is_empty() {
        let digits = rest.bytes().take_while(u8::is_ascii_digit).count();
        let unit = rest[digits..].chars().next()?.to_ascii_lowercase();
        let at = units.iter().position(|&(u, _)| u == unit)?;
        // Six digits at most, so the sum cannot overflow before the range check.
        (1..=6).contains(&digits).then_some(())?;
        seconds += rest[..digits].parse::<u32>().ok()? * units[at].1;
        units = &units[at + 1..];
        rest = &rest[digits + 1..];
    }
    (1..=MAX_SECONDS).contains(&seconds).then_some(seconds)
}

fn check(workout: &Workout) -> Result<()> {
    ensure!(!workout.blocks.is_empty(), "the workout has no blocks");
    ensure!(
        workout.blocks.len() <= MAX_BLOCKS,
        "more than {MAX_BLOCKS} blocks"
    );
    let mut total = 0u32;
    for (i, block) in workout.blocks.iter().enumerate() {
        let number = i + 1;
        ensure!(block.seconds >= 1, "block {number} is shorter than 1 s");
        total = total.saturating_add(block.seconds);
        // A range never contains NaN.
        let within =
            |(a, b): (f64, f64), max: f64| (0.0..=max).contains(&a) && (0.0..=max).contains(&b);
        match block.load {
            Load::Free => {}
            Load::Ftp(a, b) => ensure!(
                within((a, b), MAX_FTP_SHARE),
                "block {number}: the target must be 0 to 300 % of FTP"
            ),
            Load::Watts(a, b) => ensure!(
                within((a, b), MAX_WATTS),
                "block {number}: the target must be 0 to {MAX_WATTS} W"
            ),
        }
    }
    ensure!(total <= MAX_SECONDS, "longer than 12 hours");
    Ok(())
}

fn zwo(name: &str, text: &str) -> Result<Workout> {
    // roxmltree rejects DTDs by default, so there is no entity expansion.
    let document = Document::parse(text).context("not a readable .zwo file")?;
    let root = document.root_element();
    let child = |tag| root.children().find(|c| c.has_tag_name(tag));
    let name = child("name")
        .and_then(|n| n.text())
        .map(str::trim)
        .filter(|n| !n.is_empty())
        .unwrap_or(name)
        .to_string();
    let workout = child("workout").context("no <workout> in the file")?;
    let note = |n: &Node| n.tag_name().name().eq_ignore_ascii_case("textevent");

    let mut blocks = Vec::new();
    for node in workout.children().filter(|n| n.is_element() && !note(n)) {
        let tag = node.tag_name().name();
        if let Some(inside) = node.children().find(|n| n.is_element() && !note(n)) {
            bail!(
                "<{}> inside <{tag}> is not supported",
                inside.tag_name().name()
            );
        }
        let number = |attribute: &str| {
            node.attribute(attribute)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| v.is_finite())
                .with_context(|| format!("<{tag}>: bad or missing {attribute}"))
        };
        let seconds = |attribute: &str| {
            let value = number(attribute)?;
            ensure!(
                (1.0..=f64::from(MAX_SECONDS)).contains(&value),
                "<{tag}>: {attribute} must be 1 s to 12 hours"
            );
            Ok(value.round() as u32)
        };
        let block = |seconds, from, to| Block {
            seconds,
            load: Load::Ftp(from, to),
        };
        match tag {
            "SteadyState" => {
                let power = number("Power")?;
                blocks.push(block(seconds("Duration")?, power, power));
            }
            "Warmup" | "Ramp" | "Cooldown" => blocks.push(block(
                seconds("Duration")?,
                number("PowerLow")?,
                number("PowerHigh")?,
            )),
            "IntervalsT" => {
                let repeat = number("Repeat")?;
                // Checked before expanding.
                ensure!(
                    repeat.fract() == 0.0 && (1.0..=(MAX_BLOCKS / 2) as f64).contains(&repeat),
                    "<{tag}>: Repeat must be 1 to {}",
                    MAX_BLOCKS / 2
                );
                let (on, off) = (number("OnPower")?, number("OffPower")?);
                let pair = [
                    block(seconds("OnDuration")?, on, on),
                    block(seconds("OffDuration")?, off, off),
                ];
                for _ in 0..repeat as usize {
                    blocks.extend(pair);
                }
            }
            "FreeRide" | "Freeride" | "MaxEffort" => blocks.push(Block {
                seconds: seconds("Duration")?,
                load: Load::Free,
            }),
            // Never skipped: the rider would get another workout than the file's.
            _ => bail!("<{tag}> is not supported"),
        }
        ensure!(blocks.len() <= MAX_BLOCKS, "more than {MAX_BLOCKS} blocks");
    }
    Ok(Workout { name, blocks })
}

/// `.erg` and `.mrc`: "minutes value" points. Two points make a block, and two at
/// the same minute are a step.
fn course(name: &str, text: &str, columns: &str) -> Result<Workout> {
    let mut header = false;
    let mut data = false;
    let mut points: Vec<(f64, f64)> = Vec::new();
    for (i, line) in text.lines().enumerate() {
        let line = line.trim();
        let upper = line
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .to_uppercase();
        // Watts read as percent, or the other way round, would ask for another load.
        header |= !data && upper == columns;
        match upper.as_str() {
            "[COURSE DATA]" => data = true,
            "[END COURSE DATA]" => data = false,
            "" => {}
            _ if data => {
                let mut fields = line.split_whitespace().map(str::parse::<f64>);
                let (Some(Ok(minute)), Some(Ok(value)), None) =
                    (fields.next(), fields.next(), fields.next())
                else {
                    bail!("line {}: expected minutes and a value", i + 1);
                };
                let before = points.last().map_or(0.0, |p| p.0);
                ensure!(
                    (before..=f64::from(MAX_SECONDS / 60)).contains(&minute) && value.is_finite(),
                    "line {}: minutes must rise, up to 12 hours, and values be numbers",
                    i + 1
                );
                points.push((minute, value));
                // A step uses two points, so more cannot give 500 blocks.
                ensure!(
                    points.len() <= 2 * MAX_BLOCKS,
                    "more than {MAX_BLOCKS} blocks"
                );
            }
            _ => {}
        }
    }
    ensure!(header, "the header has no \"{columns}\" line");

    let mut blocks = Vec::new();
    for pair in points.windows(2) {
        let ((from_min, from), (to_min, to)) = (pair[0], pair[1]);
        if to_min == from_min {
            continue;
        }
        // Rounding each end, not each length, so nothing drifts.
        let second = |minute: f64| (minute * 60.0).round() as u32;
        blocks.push(Block {
            seconds: second(to_min) - second(from_min),
            load: if columns.ends_with("PERCENT") {
                Load::Ftp(from / 100.0, to / 100.0)
            } else {
                Load::Watts(from, to)
            },
        });
    }
    Ok(Workout {
        name: name.to_string(),
        blocks,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn zwo_file(blocks: &str) -> String {
        format!("<workout_file><name>Test</name><workout>{blocks}</workout></workout_file>")
    }

    fn course_file(columns: &str, data: &str) -> String {
        format!(
            "[COURSE HEADER]\nVERSION = 2\n{columns}\n[END COURSE HEADER]\n[COURSE DATA]\n{data}\n[END COURSE DATA]\n"
        )
    }

    fn block(seconds: u32, load: Load) -> Block {
        Block { seconds, load }
    }

    #[test]
    fn zwo_blocks() {
        let text = zwo_file(
            r#"<Warmup Duration="60" PowerLow="0.25" PowerHigh="0.75"><textevent timeoffset="1"/></Warmup>
            <textevent timeoffset="2"/>
            <SteadyState Duration="30.0" Power="0.9"/>
            <IntervalsT Repeat="2" OnDuration="20" OffDuration="10" OnPower="1.2" OffPower="0.5"/>
            <FreeRide Duration="15"/><Freeride Duration="5"/><MaxEffort Duration="5"/>
            <Ramp Duration="10" PowerLow="0.5" PowerHigh="1"/>
            <Cooldown Duration="10" PowerLow="0.7" PowerHigh="0.3"/>"#,
        );
        let workout = parse("zwo", "file", &text).unwrap();
        assert_eq!(workout.name, "Test");
        let (on, off) = (
            block(20, Load::Ftp(1.2, 1.2)),
            block(10, Load::Ftp(0.5, 0.5)),
        );
        assert_eq!(
            workout.blocks,
            [
                block(60, Load::Ftp(0.25, 0.75)),
                block(30, Load::Ftp(0.9, 0.9)),
                on,
                off,
                on,
                off,
                block(15, Load::Free),
                block(5, Load::Free),
                block(5, Load::Free),
                block(10, Load::Ftp(0.5, 1.0)),
                block(10, Load::Ftp(0.7, 0.3)),
            ]
        );
        assert_eq!(workout.seconds(), 195);
        assert_eq!(workout.at(0), (0, 0));
        assert_eq!(workout.at(90), (2, 0));
        assert_eq!(workout.at(197), (11, 2));
    }

    #[test]
    fn erg_and_mrc_points_make_blocks_and_steps() {
        let data = "0.00\t100\n1.00\t100\n1.00\t200\n2.50\t250";
        let erg = parse("erg", "file", &course_file("MINUTES WATTS", data)).unwrap();
        assert_eq!(erg.name, "file");
        assert_eq!(
            erg.blocks,
            [
                block(60, Load::Watts(100.0, 100.0)),
                block(90, Load::Watts(200.0, 250.0)),
            ]
        );
        let mrc = parse(
            "mrc",
            "file",
            &course_file("MINUTES  PERCENT", "0 50\n1 75"),
        )
        .unwrap();
        assert_eq!(mrc.blocks, [block(60, Load::Ftp(0.5, 0.75))]);
    }

    #[test]
    fn bad_files_are_refused() {
        let steady = r#"<SteadyState Duration="60" Power="0.5"/>"#;
        let zwo = |blocks: &str| parse("zwo", "w", &zwo_file(blocks));
        let erg = |data: &str| parse("erg", "w", &course_file("MINUTES WATTS", data));
        let many = |n: usize| steady.repeat(n);
        assert!(zwo(&many(MAX_BLOCKS)).is_ok());
        let cases = [
            (zwo(""), "no blocks"),
            (zwo(&many(MAX_BLOCKS + 1)), "more than 500 blocks"),
            (
                zwo(r#"<Sprint Duration="9"/>"#),
                "<Sprint> is not supported",
            ),
            (
                zwo(r#"<FreeRide Duration="9"><Sprint/></FreeRide>"#),
                "<Sprint> inside <FreeRide>",
            ),
            (zwo(r#"<SteadyState Duration="60"/>"#), "missing Power"),
            (zwo(r#"<SteadyState Duration="0" Power="1"/>"#), "Duration"),
            (
                zwo(r#"<SteadyState Duration="inf" Power="1"/>"#),
                "Duration",
            ),
            (zwo(r#"<SteadyState Duration="60" Power="NaN"/>"#), "Power"),
            (zwo(r#"<SteadyState Duration="60" Power="3.1"/>"#), "300 %"),
            (zwo(r#"<SteadyState Duration="60" Power="-1"/>"#), "300 %"),
            (
                zwo(&r#"<FreeRide Duration="21601"/>"#.repeat(2)),
                "longer than 12 hours",
            ),
            (
                zwo(
                    r#"<IntervalsT Repeat="1000000000" OnDuration="1" OffDuration="1" OnPower="1" OffPower="1"/>"#,
                ),
                "Repeat",
            ),
            (erg("0 100\n1 2001"), "2000 W"),
            (erg("0 100\n1 NaN"), "numbers"),
            (erg("1 100\n0 100"), "rise"),
            (erg("0 100\n721 100"), "12 hours"),
            (erg("0 100\n0.001 100"), "shorter than 1 s"),
            (erg("0 100 5"), "line 6"),
            (erg(&"0 100\n".repeat(1001)), "more than 500 blocks"),
            (erg(""), "no blocks"),
            (
                parse("erg", "w", &course_file("MINUTES PERCENT", "0 90\n1 90")),
                "MINUTES WATTS",
            ),
            (
                parse("mrc", "w", &course_file("MINUTES WATTS", "0 90\n1 90")),
                "MINUTES PERCENT",
            ),
            (parse("zwo", "w", "<gpx/>"), "no <workout>"),
            (
                parse("zwo", "w", "<!DOCTYPE a [<!ENTITY b \"c\">]><a/>"),
                "not a readable",
            ),
            (parse("fit", "w", ""), "not a .zwo"),
            (
                parse("zwo", "w", &" ".repeat(MAX_FILE_BYTES as usize + 1)),
                "1 MB",
            ),
        ];
        for (result, expected) in cases {
            let error = format!("{:#}", result.unwrap_err());
            assert!(error.contains(expected), "{expected}: {error}");
        }
    }

    fn velocal_block(lines: &str) -> Result<Workout> {
        parse("velocal", "Plan", &format!("velocal-workout 1\n{lines}"))
    }

    #[test]
    fn a_velocal_block_reads_steps_ramps_and_repeats() {
        let workout = parse(
            "velocal",
            "Sweet spot",
            " velocal-workout 1 \n10m 50-75%\n3x(12m 90%, 4m 55%)\n10m 60-45%",
        )
        .unwrap();
        let (on, off) = (
            block(720, Load::Ftp(0.9, 0.9)),
            block(240, Load::Ftp(0.55, 0.55)),
        );
        assert_eq!(
            workout.blocks,
            [
                block(600, Load::Ftp(0.5, 0.75)),
                on,
                off,
                on,
                off,
                on,
                off,
                block(600, Load::Ftp(0.6, 0.45)),
            ]
        );
        assert_eq!(
            (workout.name.as_str(), workout.seconds()),
            ("Sweet spot", 68 * 60)
        );

        let seconds = |line: &str| velocal_block(line).unwrap().seconds();
        assert_eq!(seconds("1m30s 90%"), 90);
        assert_eq!(seconds("1h 90%"), 3600);
        assert_eq!(seconds("45S 0%"), 45);
        assert_eq!(seconds("1h15m 300%"), 4500);
        assert_eq!(seconds("3X( 12m 90% , 4m 55% )"), 3 * 16 * 60);
        assert_eq!(seconds(&"1m 90%\n".repeat(MAX_LINES - 1)), 99 * 60);
        assert_eq!(seconds("50x(1m 90%, 1m 50%)"), 6000);
        let ten = ["1s 90%"; 10].join(", ");
        assert_eq!(seconds(&format!("50x({ten})")), 500);
    }

    #[test]
    fn a_bad_velocal_block_is_refused_with_its_line() {
        let cases = [
            ("12m", "line 2: expected a duration and a target"),
            ("90%", "line 2: expected a duration and a target"),
            ("12 m 90%", "line 2: expected a duration and a target"),
            ("1m1h 90%", "line 2: \"1m1h\" is not a duration"),
            ("0s 90%", "line 2: \"0s\" is not a duration"),
            ("13h 90%", "line 2: \"13h\" is not a duration"),
            (
                "1m 90%\n12m 301%",
                "line 3: \"301%\": the target must be 0 to 300 %",
            ),
            (
                "12m 90-%",
                "line 2: \"90-%\": the target must be 0 to 300 %",
            ),
            ("12m 90", "line 2: \"90\": the target must be in % of FTP"),
            ("51x(1m 90%)", "line 2: a repeat starts with 1x( to 50x("),
            ("3x()", "line 2: expected a duration and a target"),
            ("3x(12m 90%", "line 2: the repeat has no closing"),
            ("2x(3x(1m 100%))", "line 2: no repeat inside a repeat"),
            ("", "the workout has no blocks"),
            (&"1m 90%\n".repeat(MAX_LINES), "more than 100 lines"),
            (
                &format!("50x({})\n1s 90%", ["1s 90%"; 10].join(", ")),
                "line 3: more than 500 steps",
            ),
            ("12h 90%\n1s 90%", "longer than 12 hours"),
        ];
        for (lines, expected) in cases {
            let error = format!("{:#}", velocal_block(lines).unwrap_err());
            assert!(error.contains(expected), "{lines}: {error}");
        }
        let error = parse("velocal", "w", "velocal-workout 2\n1m 90%").unwrap_err();
        assert!(error.to_string().contains("line 1"), "{error}");
        assert!(parse("velocal", "w", "").is_err());
    }
}
