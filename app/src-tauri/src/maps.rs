//! Map regions from Geofabrik (PLAN.md M3d): the list of regions, downloads and the
//! check for newer files. Only `download.geofabrik.de` is asked, also after a
//! redirect (`-latest` answers 307 to a dated file, a moved region 301).

use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;
use store::roads::GEOFABRIK;
use tauri::Url;

/// Geofabrik's machine-readable list of extracts, without their outlines (about 0.5 MB).
pub const INDEX: &str = "https://download.geofabrik.de/index-v1-nogeom.json";
const INDEX_BYTES: u64 = 4 * 1024 * 1024;
/// The index lists about 550 extracts.
const MAX_CHOICES: usize = 5000;
const MAX_HOPS: usize = 5;
/// A downloaded region older than this is offered an update.
pub const STALE_DAYS: i64 = 30;
/// The server is asked for a newer file at most this often.
pub const CHECK_EVERY_S: i64 = 24 * 3600;

/// What the server answered, without the body.
#[derive(Debug, Clone, Default)]
pub struct Answer {
    pub status: u16,
    pub location: Option<String>,
    /// `Last-Modified`, in Unix seconds.
    pub last_modified: Option<i64>,
}

/// Told the bytes so far and the total if known; returns false to stop.
pub type Progress<'a> = &'a mut dyn FnMut(u64, Option<u64>) -> bool;

/// One request that never follows a redirect. The real one is `Http`; tests use a fake.
pub trait Net: Send + Sync {
    fn head(&self, url: &str, user_agent: &str) -> Result<Answer>;
    /// For a 2xx answer, writes the body to `into`: at most `limit` bytes.
    fn get(
        &self,
        url: &str,
        user_agent: &str,
        into: &mut dyn Write,
        limit: u64,
        progress: Progress,
    ) -> Result<Answer>;
}

/// An address on Geofabrik's download server, or an error.
fn geofabrik(url: &str) -> Result<Url> {
    let parsed = Url::parse(url).with_context(|| format!("'{url}' is not an address"))?;
    ensure!(
        parsed.as_str().starts_with(GEOFABRIK),
        "only {GEOFABRIK} is used for maps, not {url}"
    );
    Ok(parsed)
}

/// Asks `url`, then where its redirects lead, as long as that stays on Geofabrik.
fn follow(url: &str, mut ask: impl FnMut(&str) -> Result<Answer>) -> Result<Answer> {
    let mut url = geofabrik(url)?;
    for _ in 0..MAX_HOPS {
        let answer = ask(url.as_str())?;
        match answer.status {
            200..=299 => return Ok(answer),
            301 | 302 | 303 | 307 | 308 => {
                let to = answer
                    .location
                    .with_context(|| format!("{url} redirects nowhere"))?;
                let next = url.join(&to).context("a bad redirect")?;
                url = geofabrik(next.as_str())?;
            }
            status => bail!("{url} answered {status}"),
        }
    }
    bail!("{url}: too many redirects")
}

/// A region on offer, for the picker.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Choice {
    /// With the larger regions it is in: "Europe / Germany / Bremen".
    pub name: String,
    pub url: String,
}

#[derive(Deserialize)]
struct Index {
    features: Vec<Feature>,
}

#[derive(Deserialize)]
struct Feature {
    properties: Properties,
}

#[derive(Deserialize)]
struct Properties {
    id: String,
    name: String,
    parent: Option<String>,
    urls: Urls,
}

#[derive(Deserialize)]
struct Urls {
    pbf: Option<String>,
}

/// Reads Geofabrik's index: every `.osm.pbf` on its server, sorted by name.
pub fn parse_index(json: &[u8]) -> Result<Vec<Choice>> {
    let index: Index =
        serde_json::from_slice(json).context("Geofabrik's list of regions does not read")?;
    ensure!(
        index.features.len() <= MAX_CHOICES,
        "Geofabrik's list of regions is too long"
    );
    let by_id: std::collections::HashMap<&str, &Properties> = index
        .features
        .iter()
        .map(|f| (f.properties.id.as_str(), &f.properties))
        .collect();
    let mut choices: Vec<Choice> = index
        .features
        .iter()
        .filter_map(|f| {
            let p = &f.properties;
            let url = p.urls.pbf.as_ref()?;
            geofabrik(url).ok().filter(|_| url.ends_with(".osm.pbf"))?;
            let mut names = vec![p.name.as_str()];
            let mut parent = p.parent.as_deref();
            // Bounded: a loop in the parents must not hang.
            while let Some(up) = parent.and_then(|id| by_id.get(id))
                && names.len() < 10
            {
                names.push(&up.name);
                parent = up.parent.as_deref();
            }
            names.reverse();
            Some(Choice {
                name: names.join(" / "),
                url: url.clone(),
            })
        })
        .collect();
    choices.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(choices)
}

pub fn regions(net: &dyn Net, user_agent: &str) -> Result<Vec<Choice>> {
    let mut json = Vec::new();
    follow(INDEX, |url| {
        net.get(url, user_agent, &mut json, INDEX_BYTES, &mut |_, _| true)
    })?;
    parse_index(&json)
}

/// The region an address is named after, as for an imported file: `estonia`.
pub fn region_name(url: &str) -> Result<String> {
    let url = geofabrik(url)?;
    let file = url
        .path_segments()
        .and_then(|mut s| s.next_back())
        .unwrap_or_default();
    let name = file
        .strip_suffix(".osm.pbf")
        .context("only .osm.pbf files are maps")?
        .trim_end_matches("-latest");
    ensure!(!name.is_empty(), "the address names no region");
    Ok(name.into())
}

/// Downloads `url` to `into`, written whole or not at all. Returns its `Last-Modified`.
pub fn download(
    net: &dyn Net,
    user_agent: &str,
    url: &str,
    into: &Path,
    limit: u64,
    progress: Progress,
) -> Result<Option<i64>> {
    let part = into.with_extension("part");
    let result = (|| {
        let mut file = std::fs::File::create(&part)
            .with_context(|| format!("cannot write {}", part.display()))?;
        // A redirect writes nothing.
        let answer = follow(url, |hop| {
            net.get(hop, user_agent, &mut file, limit, &mut *progress)
        })?;
        file.sync_all()?;
        std::fs::rename(&part, into)?;
        Ok(answer.last_modified)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    result
}

/// `Last-Modified` of the file at `url`, after its redirects.
pub fn last_modified(net: &dyn Net, user_agent: &str, url: &str) -> Result<Option<i64>> {
    Ok(follow(url, |hop| net.head(hop, user_agent))?.last_modified)
}

/// What `<name>.osm.pbf.json` says about a kept download. Written after the file is whole.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Cached {
    pub url: String,
    /// `Last-Modified` of the dated file the GET ended at.
    pub last_modified: Option<i64>,
    pub bytes: u64,
    pub fetched_unix: i64,
}

pub fn sidecar(file: &Path) -> PathBuf {
    let mut name = file.as_os_str().to_owned();
    name.push(".json");
    name.into()
}

pub fn load_cached(file: &Path) -> Option<Cached> {
    serde_json::from_slice(&std::fs::read(sidecar(file)).ok()?).ok()
}

/// Written whole or not at all.
pub fn save_cached(file: &Path, cached: &Cached) -> Result<()> {
    let to = sidecar(file);
    let part = to.with_extension("json.part");
    std::fs::write(&part, serde_json::to_vec(cached)?)?;
    std::fs::rename(part, to)?;
    Ok(())
}

/// The kept download at `file` for `url`, if it can be used instead of a new one: its
/// record matches and it is whole, and it was fetched less than a day ago or Geofabrik
/// still has the same `Last-Modified` (one HEAD; the fetched time is then renewed).
pub fn reuse(net: &dyn Net, user_agent: &str, file: &Path, url: &str, now: i64) -> Option<Cached> {
    let mut cached = load_cached(file)?;
    let whole = std::fs::metadata(file).is_ok_and(|m| m.len() == cached.bytes);
    if cached.url != url || !whole {
        return None;
    }
    if now - cached.fetched_unix >= CHECK_EVERY_S {
        let same = cached.last_modified.is_some()
            && last_modified(net, user_agent, url).ok()? == cached.last_modified;
        if !same {
            return None;
        }
        cached.fetched_unix = now;
        let _ = save_cached(file, &cached);
    }
    Some(cached)
}

/// An HTTP date such as `Sun, 13 Dec 2026 00:19:00 GMT`, in Unix seconds.
fn http_date(text: &str) -> Option<i64> {
    let parts: Vec<&str> = text.split_whitespace().collect();
    let [_, day, month, year, time, "GMT"] = parts[..] else {
        return None;
    };
    const MONTHS: [&str; 12] = [
        "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
    ];
    let month = MONTHS.iter().position(|m| *m == month)? as i64 + 1;
    let (day, year): (i64, i64) = (day.parse().ok()?, year.parse().ok()?);
    let hms: Vec<i64> = time
        .split(':')
        .map(|t| t.parse().ok())
        .collect::<Option<_>>()?;
    let [h, m, s] = hms[..] else { return None };
    // Days since 1970 of a civil date (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * ((month + 9) % 12) + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    Some(days * 86_400 + h * 3600 + m * 60 + s)
}

pub struct Http(ureq::Agent);

impl Http {
    pub fn new() -> Self {
        // No redirects: `follow` checks each host. Per-read timeouts, as a download takes minutes.
        let config = ureq::Agent::config_builder()
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_connect(Some(Duration::from_secs(30)))
            .timeout_recv_response(Some(Duration::from_secs(60)))
            .timeout_per_read(Some(Duration::from_secs(60)))
            .build();
        Self(config.into())
    }
}

fn answer<B>(response: &ureq::http::Response<B>) -> Answer {
    let header = |name| {
        response
            .headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(str::to_string)
    };
    Answer {
        status: response.status().as_u16(),
        location: header("location"),
        last_modified: header("last-modified").and_then(|d| http_date(&d)),
    }
}

impl Net for Http {
    fn head(&self, url: &str, user_agent: &str) -> Result<Answer> {
        let response = self.0.head(url).header("User-Agent", user_agent).call()?;
        Ok(answer(&response))
    }

    fn get(
        &self,
        url: &str,
        user_agent: &str,
        into: &mut dyn Write,
        limit: u64,
        progress: Progress,
    ) -> Result<Answer> {
        let mut response = self.0.get(url).header("User-Agent", user_agent).call()?;
        let found = answer(&response);
        if !(200..300).contains(&found.status) {
            return Ok(found);
        }
        let total = response.body().content_length();
        ensure!(
            total.is_none_or(|t| t <= limit),
            "the file is larger than {} MB",
            limit / 1_000_000
        );
        let mut reader = response.body_mut().with_config().limit(limit).reader();
        let mut buffer = vec![0; 1 << 20];
        let mut done = 0;
        loop {
            let n = reader.read(&mut buffer).context("the download broke off")?;
            if n == 0 {
                break;
            }
            into.write_all(&buffer[..n])?;
            done += n as u64;
            ensure!(progress(done, total), "the download was stopped");
        }
        ensure!(
            total.is_none_or(|t| t == done),
            "the download broke off at {done} bytes"
        );
        Ok(found)
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::sync::{Arc, Mutex};

    type Answers = HashMap<String, (Answer, Vec<u8>)>;

    /// A Geofabrik with fixed answers by address, and a log of what was asked.
    #[derive(Clone, Default)]
    pub struct FakeNet {
        pub answers: Arc<Mutex<Answers>>,
        pub asked: Arc<Mutex<Vec<String>>>,
        /// A download waits here between its two halves while a test holds it.
        pub pause: Arc<Mutex<()>>,
    }

    impl FakeNet {
        pub fn file(&self, url: &str, body: &[u8], last_modified: i64) {
            let answer = Answer {
                status: 200,
                last_modified: Some(last_modified),
                ..Answer::default()
            };
            self.answers
                .lock()
                .unwrap()
                .insert(url.into(), (answer, body.into()));
        }

        pub fn redirect(&self, url: &str, to: &str) {
            let answer = Answer {
                status: 307,
                location: Some(to.into()),
                ..Answer::default()
            };
            self.answers
                .lock()
                .unwrap()
                .insert(url.into(), (answer, Vec::new()));
        }

        fn answer(&self, method: &str, url: &str) -> Result<(Answer, Vec<u8>)> {
            self.asked.lock().unwrap().push(format!("{method} {url}"));
            let known = self.answers.lock().unwrap().get(url).cloned();
            Ok(known.unwrap_or((
                Answer {
                    status: 404,
                    ..Answer::default()
                },
                Vec::new(),
            )))
        }
    }

    impl Net for FakeNet {
        fn head(&self, url: &str, _: &str) -> Result<Answer> {
            Ok(self.answer("HEAD", url)?.0)
        }

        fn get(
            &self,
            url: &str,
            _: &str,
            into: &mut dyn Write,
            limit: u64,
            progress: Progress,
        ) -> Result<Answer> {
            let (answer, body) = self.answer("GET", url)?;
            if answer.status == 200 {
                ensure!(body.len() as u64 <= limit, "too large");
                // In two halves, as a network would.
                let half = body.len() / 2;
                for (done, chunk) in [(half, &body[..half]), (body.len(), &body[half..])] {
                    into.write_all(chunk)?;
                    ensure!(
                        progress(done as u64, Some(body.len() as u64)),
                        "the download was stopped"
                    );
                    drop(self.pause.lock().unwrap());
                }
            }
            Ok(answer)
        }
    }

    #[test]
    fn redirects_are_followed_only_on_geofabrik() {
        let net = FakeNet::default();
        let latest = "https://download.geofabrik.de/europe/estonia-latest.osm.pbf";
        net.redirect(latest, "/europe/estonia/estonia-latest.osm.pbf");
        net.redirect(
            "https://download.geofabrik.de/europe/estonia/estonia-latest.osm.pbf",
            "estonia-261211.osm.pbf",
        );
        net.file(
            "https://download.geofabrik.de/europe/estonia/estonia-261211.osm.pbf",
            b"pbf",
            7,
        );
        let dir = std::env::temp_dir().join(format!("vt-maps-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("estonia.osm.pbf");
        let got = download(&net, "ua", latest, &file, 10, &mut |_, _| true).unwrap();
        assert_eq!(
            (got, std::fs::read(&file).unwrap()),
            (Some(7), b"pbf".to_vec())
        );
        assert_eq!(last_modified(&net, "ua", latest).unwrap(), Some(7));

        // Elsewhere, or plain http: refused, never asked, and nothing is left behind.
        for to in [
            "https://example.org/estonia.osm.pbf",
            "http://download.geofabrik.de/europe/estonia-latest.osm.pbf",
            "https://download.geofabrik.de.example.org/x.osm.pbf",
            "https://user@download.geofabrik.de/x.osm.pbf",
        ] {
            net.redirect(latest, to);
            let asked = net.asked.lock().unwrap().len();
            let other = dir.join("other.osm.pbf");
            let error = download(&net, "ua", latest, &other, 10, &mut |_, _| true).unwrap_err();
            assert!(
                error
                    .to_string()
                    .contains("only https://download.geofabrik.de/"),
                "{error}"
            );
            assert_eq!(net.asked.lock().unwrap().len(), asked + 1, "{to}");
            assert!(!other.exists() && !other.with_extension("part").exists());
        }
        // Too large, or a missing file.
        let error = download(
            &net,
            "ua",
            "https://download.geofabrik.de/europe/estonia/estonia-261211.osm.pbf",
            &dir.join("big"),
            2,
            &mut |_, _| true,
        );
        assert!(error.is_err());
        let error = download(
            &net,
            "ua",
            "https://download.geofabrik.de/none.osm.pbf",
            &dir.join("none"),
            10,
            &mut |_, _| true,
        )
        .unwrap_err();
        assert!(error.to_string().contains("404"), "{error}");
    }

    /// A fresh scratch folder for `make live`, never the app's data folder.
    pub fn live_dir(name: &str) -> std::path::PathBuf {
        let dir = live_path(name);
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    pub fn live_path(name: &str) -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../target/live")
            .join(name)
    }

    pub const NIEDERSACHSEN: &str =
        "https://download.geofabrik.de/europe/germany/niedersachsen/niedersachsen-latest.osm.pbf";
    pub const BREMEN: &str =
        "https://download.geofabrik.de/europe/germany/bremen/bremen-latest.osm.pbf";

    #[test]
    #[ignore = "live: asks Geofabrik, run `make live`"]
    fn live_the_index_lists_bremen_and_a_head_follows_redirects() {
        let (net, agent) = (Http::new(), crate::fetch::user_agent(""));
        let choices = regions(&net, &agent).unwrap();
        println!("index: {} regions", choices.len());
        let bremen = choices
            .iter()
            .find(|c| c.name == "Europe / Germany / Bremen")
            .expect("Bremen is not in the index");
        assert_eq!(bremen.url, BREMEN);
        // The plain HEAD is a redirect; `last_modified` follows it to the dated file.
        assert_eq!(net.head(BREMEN, &agent).unwrap().status / 100, 3);
        let modified = last_modified(&net, &agent, BREMEN).unwrap().unwrap();
        let age_days = (now_s() - modified) / 86_400;
        println!("bremen Last-Modified: {modified} ({age_days} days old)");
        assert!((0..60).contains(&age_days), "{age_days}");
    }

    fn now_s() -> i64 {
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64
    }

    #[test]
    fn the_index_lists_each_region_with_where_it_lies() {
        let json = br#"{"type":"FeatureCollection","features":[
          {"properties":{"id":"europe","name":"Europe","parent":null,"urls":{"pbf":"https://download.geofabrik.de/europe-latest.osm.pbf"}},"geometry":null},
          {"properties":{"id":"estonia","name":"Estonia","parent":"europe","urls":{"pbf":"https://download.geofabrik.de/europe/estonia/estonia-latest.osm.pbf","shp":"x"}},"geometry":null},
          {"properties":{"id":"evil","name":"Evil","parent":"evil","urls":{"pbf":"https://example.org/evil-latest.osm.pbf"}},"geometry":null},
          {"properties":{"id":"loop","name":"Loop","parent":"loop","urls":{"pbf":"https://download.geofabrik.de/loop-latest.osm.pbf"}},"geometry":null},
          {"properties":{"id":"none","name":"None","urls":{}},"geometry":null}
        ]}"#;
        let names: Vec<String> = parse_index(json)
            .unwrap()
            .into_iter()
            .map(|c| c.name)
            .collect();
        assert_eq!(names[..2], ["Europe", "Europe / Estonia"]);
        assert_eq!(names.len(), 3);
        assert!(names[2].starts_with("Loop / Loop"));
        assert!(parse_index(b"<html>").is_err());
    }

    #[test]
    fn names_and_dates_read_as_for_an_imported_file() {
        assert_eq!(
            region_name("https://download.geofabrik.de/europe/estonia/estonia-latest.osm.pbf")
                .unwrap(),
            "estonia"
        );
        assert!(region_name("https://download.geofabrik.de/europe/estonia.html").is_err());
        assert!(region_name("https://example.org/estonia-latest.osm.pbf").is_err());
        assert_eq!(
            http_date("Sun, 13 Dec 2026 00:19:00 GMT"),
            Some(1_797_121_140)
        );
        assert_eq!(http_date("Thu, 01 Jan 1970 00:00:00 GMT"), Some(0));
        assert_eq!(http_date("yesterday"), None);
    }

    #[test]
    fn a_kept_download_is_reused_for_a_day_then_only_while_geofabrik_has_the_same_file() {
        let net = FakeNet::default();
        let url = "https://download.geofabrik.de/europe/estonia-latest.osm.pbf";
        net.file(url, b"pbf", 7);
        let dir = std::env::temp_dir().join(format!("vt-reuse-{}", std::process::id()));
        // Windows hands out process ids again soon.
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("estonia.osm.pbf");
        let asked = || net.asked.lock().unwrap().len();
        let cached = Cached {
            url: url.into(),
            last_modified: Some(7),
            bytes: 3,
            fetched_unix: 1000,
        };
        // No file, or a file with no record: not trusted.
        assert_eq!(reuse(&net, "ua", &file, url, 1000), None);
        std::fs::write(&file, b"pbf").unwrap();
        assert_eq!(reuse(&net, "ua", &file, url, 1000), None);
        save_cached(&file, &cached).unwrap();
        assert!(!sidecar(&file).with_extension("json.part").exists());

        // Under a day: used, nothing asked.
        assert_eq!(
            reuse(&net, "ua", &file, url, 1000 + CHECK_EVERY_S - 1),
            Some(cached.clone())
        );
        assert_eq!(asked(), 0);
        // A day: one HEAD, the same file, and the fetched time is renewed.
        let later = 1000 + CHECK_EVERY_S;
        assert_eq!(
            reuse(&net, "ua", &file, url, later).unwrap().fetched_unix,
            later
        );
        assert_eq!(asked(), 1);
        assert_eq!(load_cached(&file).unwrap().fetched_unix, later);
        // A newer file on the server, or a HEAD that fails: download.
        net.file(url, b"pbf2", 8);
        assert_eq!(reuse(&net, "ua", &file, url, later + CHECK_EVERY_S), None);
        net.answers.lock().unwrap().clear();
        assert_eq!(reuse(&net, "ua", &file, url, later + CHECK_EVERY_S), None);
        // Another address, or a file of another size.
        let other = "https://download.geofabrik.de/europe/other/estonia-latest.osm.pbf";
        assert_eq!(reuse(&net, "ua", &file, other, 1000), None);
        std::fs::write(&file, b"pbf!").unwrap();
        assert_eq!(reuse(&net, "ua", &file, url, 1000), None);
    }
}
