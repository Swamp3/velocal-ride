//! Planned workouts from an ICS calendar feed (PLAN.md, Training plans). The feed is
//! untrusted. Only events with a `velocal-workout` block are read. No I/O, no "today".

use crate::workout;
use anyhow::{Result, anyhow, bail, ensure};

/// The caller limits the download to this.
pub const MAX_FEED_BYTES: usize = 4 * 1024 * 1024;
const MAX_EVENTS: usize = 5000;
const MAX_LINE_BYTES: usize = 64 * 1024;
const MAX_NOTE_CHARS: usize = 1000;

#[derive(Debug, Clone, PartialEq)]
pub enum Start {
    /// `YYYY-MM-DD` as written: all day, floating, or in a `TZID`.
    Day(String),
    /// `YYYY-MM-DD HH:MM:SS` in UTC; the store finds its local day.
    Utc(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Event {
    pub uid: String,
    pub start: Start,
    pub title: String,
    pub note: String,
    /// The block's lines, the marker first: the source of a `velocal` workout.
    pub block: String,
}

#[derive(Debug, Default, PartialEq)]
pub struct Feed {
    pub events: Vec<Event>,
    /// Events with a block that was not read: (title, start if readable, why). Cancelled
    /// events are left out silently: nothing to fix.
    pub bad: Vec<(String, Option<Start>, String)>,
}

/// One `VEVENT`'s properties, text values unescaped.
#[derive(Default)]
struct Raw {
    uid: Option<String>,
    summary: String,
    description: String,
    start: Option<String>,
    cancelled: bool,
    repeats: bool,
}

pub fn parse(bytes: &[u8]) -> Result<Feed> {
    ensure!(
        bytes.len() <= MAX_FEED_BYTES,
        "the calendar is larger than 4 MB"
    );
    let lines = unfold(bytes)?;
    ensure!(
        lines
            .iter()
            .find(|l| !l.trim().is_empty())
            .is_some_and(|l| l.trim().eq_ignore_ascii_case("BEGIN:VCALENDAR")),
        "not a calendar (ICS) feed"
    );
    let mut raws = Vec::new();
    // Inside a VEVENT, and how deep in a component inside it (VALARM).
    let mut event: Option<Raw> = None;
    let mut depth = 0;
    for line in &lines {
        let (name, value) = property(line);
        let value_upper = value.trim().to_ascii_uppercase();
        match (name.as_str(), &mut event) {
            ("BEGIN", None) if value_upper == "VEVENT" => {
                ensure!(raws.len() < MAX_EVENTS, "more than {MAX_EVENTS} events");
                event = Some(Raw::default());
            }
            ("END", Some(_)) if depth == 0 && value_upper == "VEVENT" => {
                raws.extend(event.take());
            }
            ("BEGIN", Some(_)) => depth += 1,
            ("END", Some(_)) => depth -= 1,
            (_, Some(raw)) if depth == 0 => match name.as_str() {
                "UID" => raw.uid = Some(unescape(value)),
                "SUMMARY" => raw.summary = unescape(value),
                "DESCRIPTION" => raw.description = unescape(value),
                "DTSTART" => raw.start = Some(value.trim().to_string()),
                "STATUS" => raw.cancelled = value_upper == "CANCELLED",
                "RRULE" | "RECURRENCE-ID" => raw.repeats = true,
                _ => {}
            },
            _ => {}
        }
    }

    let mut feed = Feed::default();
    let mut seen = std::collections::HashSet::new();
    for raw in raws {
        let text = html_to_text(&raw.description);
        let lines: Vec<&str> = text.split('\n').map(str::trim).collect();
        // Any version, so a newer block is named as unknown rather than ignored.
        let Some(begin) = lines.iter().position(|l| l.starts_with("velocal-workout")) else {
            continue;
        };
        if raw.cancelled {
            continue;
        }
        let end = lines[begin..]
            .iter()
            .position(|l| l.is_empty())
            .map_or(lines.len(), |n| begin + n);
        let block = lines[begin..end].join("\n");
        let note = [&lines[..begin], &lines[end..]]
            .map(|part| part.join("\n").trim().to_string())
            .into_iter()
            .filter(|part| !part.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n")
            .chars()
            .take(MAX_NOTE_CHARS)
            .collect();
        let start = (raw.start.as_deref())
            .map(start)
            .unwrap_or_else(|| Err(anyhow!("the event has no start")));
        let read = (|| {
            let start = start.as_ref().map_err(|e| anyhow!("{e:#}"))?.clone();
            ensure!(
                !raw.repeats,
                "a repeating event: make one single event per workout"
            );
            let uid = raw.uid.clone().filter(|u| !u.trim().is_empty());
            let Some(uid) = uid else {
                bail!("the event has no UID")
            };
            ensure!(seen.insert(uid.clone()), "a second event with the same UID");
            workout::parse("velocal", &raw.summary, &block).map_err(|e| anyhow!("{e:#}"))?;
            Ok((uid, start))
        })();
        match read {
            Ok((uid, start)) => feed.events.push(Event {
                uid,
                start,
                title: raw.summary,
                note,
                block,
            }),
            Err(e) => feed.bad.push((raw.summary, start.ok(), format!("{e:#}"))),
        }
    }
    Ok(feed)
}

/// Lines split at CRLF, LF or CR, folded lines joined on bytes, then decoded.
fn unfold(bytes: &[u8]) -> Result<Vec<String>> {
    let mut lines: Vec<Vec<u8>> = Vec::new();
    let mut rest = bytes;
    while !rest.is_empty() {
        let end = rest
            .iter()
            .position(|&b| b == b'\r' || b == b'\n')
            .unwrap_or(rest.len());
        let (line, after) = rest.split_at(end);
        rest = after
            .strip_prefix(b"\r\n")
            .or_else(|| after.get(1..))
            .unwrap_or(&[]);
        match (line.first(), lines.last_mut()) {
            (Some(b' ' | b'\t'), Some(last)) => last.extend_from_slice(&line[1..]),
            _ => lines.push(line.to_vec()),
        }
        ensure!(
            lines.last().is_none_or(|l| l.len() <= MAX_LINE_BYTES),
            "a line longer than 64 KB"
        );
    }
    Ok(lines
        .into_iter()
        .map(|l| String::from_utf8_lossy(&l).into_owned())
        .collect())
}

/// The name in upper case and the value; parameters are dropped.
fn property(line: &str) -> (String, &str) {
    let mut quoted = false;
    let colon = line
        .char_indices()
        .find(|&(_, c)| {
            quoted ^= c == '"';
            c == ':' && !quoted
        })
        .map_or(line.len(), |(i, _)| i);
    let head = &line[..colon];
    let name = head.split(';').next().unwrap_or("").trim();
    (
        name.to_ascii_uppercase(),
        line.get(colon + 1..).unwrap_or(""),
    )
}

fn unescape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut chars = value.chars();
    while let Some(c) = chars.next() {
        match (c, c == '\\') {
            (_, true) => match chars.next() {
                Some('n' | 'N') => out.push('\n'),
                Some(other) => out.push(other),
                None => out.push('\\'),
            },
            _ => out.push(c),
        }
    }
    out
}

/// Line-breaking tags become line breaks, other tags go, then entities are decoded,
/// so `&lt;b&gt;` stays text.
fn html_to_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len());
    let mut rest = html;
    while let Some(at) = rest.find('<') {
        text.push_str(&rest[..at]);
        let after = &rest[at + 1..];
        let looks_like_tag = after
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_alphabetic() || c == '/' || c == '!');
        let Some(close) = after.find('>').filter(|_| looks_like_tag) else {
            text.push('<');
            rest = after;
            continue;
        };
        let tag = after[..close].trim().to_ascii_lowercase();
        let (closing, tag) = match tag.strip_prefix('/') {
            Some(t) => (true, t),
            None => (false, tag.as_str()),
        };
        let name = tag
            .split(|c: char| c.is_whitespace() || c == '/')
            .next()
            .unwrap_or("");
        if name == "br" || (closing && matches!(name, "p" | "div" | "li")) {
            text.push('\n');
        }
        rest = &after[close + 1..];
    }
    text.push_str(rest);
    decode_entities(&text).replace('\u{a0}', " ")
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find('&') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        // The longest known entity, `&#x10FFFF;`, has 8 characters between `&` and `;`.
        let entity = rest.as_bytes()[1..]
            .iter()
            .take(10)
            .position(|&b| b == b';')
            .map(|end| &rest[1..1 + end]);
        let decoded = entity.and_then(|e| match e {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "#39" | "apos" => Some('\''),
            "nbsp" => Some(' '),
            _ => {
                let number = e.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (entity, decoded) {
            (Some(e), Some(c)) => {
                out.push(c);
                rest = &rest[e.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// `DTSTART`'s value: `20261216`, `20261216T070000` or `20261216T060000Z`.
fn start(value: &str) -> Result<Start> {
    let bad = || anyhow::anyhow!("the start \"{value}\" is not a date");
    let (date, time) = match value.split_once(['T', 't']) {
        Some((date, time)) => (date, Some(time)),
        None => (value, None),
    };
    let number = |text: &str, range: std::ops::RangeInclusive<u32>| {
        text.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| text.parse::<u32>().ok())
            .flatten()
            .filter(|n| range.contains(n))
    };
    ensure!(date.len() == 8, bad());
    let year = number(&date[..4], 1..=9999).ok_or_else(bad)?;
    let month = number(&date[4..6], 1..=12).ok_or_else(bad)?;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    let day_of_month = number(&date[6..], 1..=days).ok_or_else(bad)?;
    let day = format!("{year:04}-{month:02}-{day_of_month:02}");
    let Some(time) = time else {
        return Ok(Start::Day(day));
    };
    let (time, utc) = match time.strip_suffix(['Z', 'z']) {
        Some(time) => (time, true),
        None => (time, false),
    };
    ensure!(time.len() == 6 && time.is_ascii(), bad());
    let hour = number(&time[..2], 0..=23).ok_or_else(bad)?;
    let minute = number(&time[2..4], 0..=59).ok_or_else(bad)?;
    let second = number(&time[4..], 0..=60).ok_or_else(bad)?;
    Ok(if utc {
        Start::Utc(format!("{day} {hour:02}:{minute:02}:{second:02}"))
    } else {
        Start::Day(day)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const FIXTURE: &[u8] = include_bytes!("../testdata/google-training.ics");

    fn steps(event: &Event) -> (usize, u32) {
        let w = workout::parse("velocal", "w", &event.block).unwrap();
        (w.blocks.len(), w.seconds())
    }

    #[test]
    fn the_google_fixture_gives_the_three_good_events() {
        let feed = parse(FIXTURE).unwrap();
        let day = |d: &str| Start::Day(d.into());
        let got: Vec<_> = feed
            .events
            .iter()
            .map(|e| (e.title.as_str(), e.start.clone(), steps(e)))
            .collect();
        assert_eq!(
            got,
            [
                ("Sweet spot 3 x 12", day("2026-12-16"), (8, 68 * 60)),
                (
                    "Grundlage Küste",
                    Start::Utc("2026-12-16 23:30:00".into()),
                    (3, 90 * 60)
                ),
                ("Schwelle 2 x 20", day("2026-12-18"), (5, 70 * 60)),
            ]
        );
        let notes: Vec<_> = feed.events.iter().map(|e| e.note.as_str()).collect();
        assert_eq!(
            notes,
            [
                "Cadence 85 to 95 & stay seated.",
                "Ruhig fahren.\n\nAfterwards: stretch, eat.",
                "Two long ones. Stay below 105 %.",
            ]
        );
        assert!(
            feed.events[0]
                .block
                .starts_with("velocal-workout 1\n10m 50-75%\n")
        );
        let uids: Vec<_> = feed.events.iter().map(|e| e.uid.as_str()).collect();
        assert_eq!(
            uids,
            [
                "0a1sweetspot1@google.com",
                "0a2grundlage2@google.com",
                "0a3schwelle3@google.com"
            ]
        );
        let bad: Vec<_> = feed
            .bad
            .iter()
            .map(|(t, s, m)| (t.as_str(), s.clone(), m.as_str()))
            .collect();
        // The cancelled event is left out.
        assert_eq!(bad.len(), 3);
        assert_eq!(
            (bad[0].0, bad[0].2),
            (
                "Weekly spin",
                "a repeating event: make one single event per workout"
            )
        );
        assert_eq!(
            (bad[1].0, bad[1].1.clone()),
            ("VO2 max", Some(day("2026-12-17")))
        );
        assert!(bad[1].2.starts_with("line 2: ") && bad[1].2.contains("0 to 300 % of FTP"));
        assert_eq!(
            bad[2],
            (
                "Nested",
                Some(day("2026-12-19")),
                "line 2: no repeat inside a repeat"
            )
        );
    }

    #[test]
    fn the_fixture_holds_no_real_address_name_or_e_mail() {
        let text = String::from_utf8_lossy(FIXTURE);
        for word in [
            "mailto",
            "ORGANIZER",
            "ATTENDEE",
            "/ical/",
            "private-",
            "http",
        ] {
            assert!(!text.contains(word), "{word}");
        }
        let at = text.matches('@').count();
        assert_eq!(at, text.matches("@google.com").count());
    }

    fn calendar(body: &str) -> String {
        format!("BEGIN:VCALENDAR\r\n{body}END:VCALENDAR\r\n")
    }

    fn one_event(properties: &str) -> String {
        calendar(&format!(
            "BEGIN:VEVENT\r\nUID:a\r\nDTSTART;VALUE=DATE:20261216\r\nSUMMARY:S\r\n{properties}END:VEVENT\r\n"
        ))
    }

    fn only(text: &str) -> Event {
        let mut feed = parse(text.as_bytes()).unwrap();
        assert_eq!(feed.bad, [], "{text}");
        assert_eq!(feed.events.len(), 1, "{text}");
        feed.events.remove(0)
    }

    #[test]
    fn unfolding_joins_a_split_utf8_character() {
        let mut bytes = b"BEGIN:VCALENDAR\r\nBEGIN:VEVENT\r\nUID:a\r\nDTSTART:20261216\r\nSUMMARY:K\xc3\r\n \xbcste\r\nDESCRIPTION:velocal-work\r\n\tout 1\\n1m 90%\r\n".to_vec();
        bytes.extend_from_slice(b"END:VEVENT\r\nEND:VCALENDAR\r\n");
        let feed = parse(&bytes).unwrap();
        assert_eq!(feed.events[0].title, "Küste");
        assert_eq!(feed.events[0].block, "velocal-workout 1\n1m 90%");
    }

    #[test]
    fn text_escapes_html_and_line_ends() {
        let event = only(&one_event(
            "DESCRIPTION:a\\, b\\; c\\\\d &lt\\;b&gt\\; <b>bold</b> &#x41;&#66;&quot;&#39;\\nvelocal-workout 1\\N1m 90%\r\n",
        ));
        assert_eq!(event.note, "a, b; c\\d <b> bold AB\"'");
        // A blank line made of <br><br> ends the block; after it is note.
        let event = only(&one_event(
            "DESCRIPTION:<div>velocal-workout&nbsp\\;1</div><div>1m&nbsp\\;90%<BR /><br>after</div>x<br/>\r\n",
        ));
        assert_eq!(event.block, "velocal-workout 1\n1m 90%");
        assert_eq!(event.note, "after\nx");
        // LF only and CR only.
        for end in ["\n", "\r"] {
            let text =
                one_event("DESCRIPTION:velocal-workout 1\\n2m 50-60%\r\n").replace("\r\n", end);
            assert_eq!(only(&text).block, "velocal-workout 1\n2m 50-60%");
        }
        // Parameters with a quoted colon are split off.
        let text = one_event("DESCRIPTION;ALTREP=\"cid:x\":velocal-workout 1\\n1m 9%\r\n");
        assert_eq!(only(&text).block, "velocal-workout 1\n1m 9%");
        // A plain "<" is text, and a long note is cut.
        let long = "y".repeat(2000);
        let event = only(&one_event(&format!(
            "DESCRIPTION:a < b\\n\\nvelocal-workout 1\\n1m 90%\\n\\n{long}\r\n"
        )));
        assert_eq!(event.note.chars().count(), 1000);
        assert!(event.note.starts_with("a < b\n\nyyy"));
    }

    #[test]
    fn events_without_a_block_and_alarms_are_skipped() {
        let feed = parse(
            calendar(
                "BEGIN:VEVENT\r\nUID:b\r\nDTSTART:20261216\r\nDESCRIPTION:dentist\r\nEND:VEVENT\r\n\
                 BEGIN:VEVENT\r\nUID:c\r\nDTSTART:20261216\r\nDESCRIPTION:velocal-workout 1\\n1m 90%\r\n\
                 BEGIN:VALARM\r\nDESCRIPTION:velocal-workout 1\\n9m 9%\r\nEND:VALARM\r\nEND:VEVENT\r\n\
                 BEGIN:VEVENT\r\nUID:c\r\nDTSTART:20261217\r\nDESCRIPTION:velocal-workout 1\\n1m 90%\r\nEND:VEVENT\r\n",
            )
            .as_bytes(),
        )
        .unwrap();
        assert_eq!(feed.events.len(), 1);
        assert_eq!(feed.events[0].block, "velocal-workout 1\n1m 90%");
        assert_eq!(feed.bad[0].2, "a second event with the same UID");
    }

    #[test]
    fn a_counted_marker_is_refused_with_the_marker_to_use() {
        let feed =
            parse(one_event("DESCRIPTION:velocal-workout 2\\n1m 90%\r\n").as_bytes()).unwrap();
        assert_eq!(feed.events, []);
        assert_eq!(
            feed.bad[0].2,
            "line 1: the marker must be \"velocal-workout 1\" (1 is the format version, \
             not a counter), found \"velocal-workout 2\""
        );
    }

    #[test]
    fn bad_feeds_are_refused_whole() {
        let event = "BEGIN:VEVENT\r\nEND:VEVENT\r\n";
        let cases = [
            ("<html></html>".to_string(), "not a calendar"),
            (String::new(), "not a calendar"),
            (calendar(&" ".repeat(MAX_FEED_BYTES)), "larger than 4 MB"),
            (
                calendar(&event.repeat(MAX_EVENTS + 1)),
                "more than 5000 events",
            ),
            (
                calendar(&format!("X-A:{}\r\n", "a".repeat(65 * 1024))),
                "longer than 64 KB",
            ),
        ];
        for (text, expected) in cases {
            let error = parse(text.as_bytes()).unwrap_err().to_string();
            assert!(error.contains(expected), "{expected}: {error}");
        }
        assert!(parse(calendar(&event.repeat(MAX_EVENTS)).as_bytes()).is_ok());
    }

    #[test]
    fn starts_are_checked_for_month_length_and_leap_years() {
        let day = |s: &str| Start::Day(s.into());
        assert_eq!(start("20240229").unwrap(), day("2024-02-29"));
        assert_eq!(start("20261216T070000").unwrap(), day("2026-12-16"));
        assert_eq!(
            start("20261216T233000Z").unwrap(),
            Start::Utc("2026-12-16 23:30:00".into())
        );
        for bad in [
            "20260230",
            "20250229",
            "21000229",
            "20261131",
            "2026121",
            "20261216T2500",
            "20261216T250000Z",
            "2026-1216",
            "x",
        ] {
            assert!(start(bad).is_err(), "{bad}");
        }
        let feed = parse(
            one_event("")
                .replace("20261216", "20260230")
                .replace(
                    "SUMMARY:S\r\n",
                    "SUMMARY:S\r\nDESCRIPTION:velocal-workout 1\\n1m 9%\r\n",
                )
                .as_bytes(),
        )
        .unwrap();
        assert_eq!(feed.events, []);
        assert_eq!(feed.bad[0].1, None);
        assert!(feed.bad[0].2.contains("not a date"));
    }
}
