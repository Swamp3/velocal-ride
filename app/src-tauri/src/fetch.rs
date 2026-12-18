//! Road and elevation data for a free ride. Roads come from the imported regions in
//! `roads.db`; elevation from Mapterhorn under the duties in PLAN.md (External
//! services): a fixed endpoint, a User-Agent with the rider's chosen contact, no
//! redirects, one request in flight, a minimum gap, and backing off. Tiles are kept on disk.

use crate::controller::{Handle, lock_shared};
use anyhow::Result;
use ride_core::calendar::MAX_FEED_BYTES;
use ride_core::road::{self, Bounds, Key, MAX_POINTS_PER_REQUEST, TILE_PX};
use serde::Deserialize;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Duration;
use store::Home;
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};
use tokio::sync::watch;
use tokio::time::{Instant, sleep};
use trainer::ride::Input;

/// Terrarium tiles, `/{z}/{x}/{y}.webp`. Caching and offline use allowed (mapterhorn.com/faq).
pub const MAPTERHORN: &str = "https://tiles.mapterhorn.com";
const TIMEOUT: Duration = Duration::from_secs(40);
/// Place search for the home place (policy: operations.osmfoundation.org/policies/nominatim).
/// Fixed host; the policy asks for at most one request a second.
const NOMINATIM: &str = "https://nominatim.openstreetmap.org/search";
const GEOCODE_GAP: Duration = Duration::from_secs(1);
const GEOCODE_BYTES: usize = 64 * 1024;
const GEOCODE_TEXT_CHARS: usize = 200;
/// A 512-pixel lossless tile is about 200 kB.
const TILE_BYTES: usize = 2 * 1024 * 1024;
/// Mapterhorn sends `max-age` of 7 days. An older tile is fetched again when the
/// network allows, else ridden as it is.
const TILE_FRESH: Duration = Duration::from_secs(7 * 24 * 3600);
/// Zoom 15 is metres a pixel; zoom 12 covers where 15 is missing.
const ZOOMS: [u8; 2] = [15, 12];
const RETRY: Duration = Duration::from_secs(30);
/// After 429 (too many requests) or 504 (server busy).
const BACK_OFF: Duration = Duration::from_secs(300);
/// A stretch whose elevation failed this often is ridden flat.
const TRIES: usize = 3;

/// The least time between two tile requests; Mapterhorn sets no rate limit.
const GAP: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Kind {
    /// Try again later.
    Retry,
    /// 429 or 504: wait longer.
    Busy,
    /// 404: the server has nothing there.
    Missing,
    /// An answer that will never read: do not ask again.
    Bad,
}

#[derive(Debug)]
pub struct Failure {
    pub error: String,
    pub kind: Kind,
}

impl Failure {
    fn bad(error: impl std::fmt::Display) -> Self {
        Self {
            error: format!("{error:#}"),
            kind: Kind::Bad,
        }
    }
}

/// One blocking GET. The real one is `Http`; tests use a fake.
pub trait Get: Send + Sync {
    fn get(
        &self,
        url: &str,
        query: &[(&str, String)],
        user_agent: &str,
        limit: usize,
    ) -> Result<Vec<u8>, Failure>;
}

/// `velocal-trainer/<version> (<contact>)`, without the brackets when no contact is set.
pub fn user_agent(contact: &str) -> String {
    let app = concat!("velocal-trainer/", env!("CARGO_PKG_VERSION"));
    match contact.trim() {
        "" => app.into(),
        contact => format!("{app} ({contact})"),
    }
}

pub struct Http(ureq::Agent);

impl Http {
    pub fn new() -> Self {
        // No redirects: no answer may send us to another host.
        let config = ureq::Agent::config_builder()
            .timeout_global(Some(TIMEOUT))
            .max_redirects(0)
            .build();
        Self(config.into())
    }
}

impl Get for Http {
    fn get(
        &self,
        url: &str,
        query: &[(&str, String)],
        user_agent: &str,
        limit: usize,
    ) -> Result<Vec<u8>, Failure> {
        let mut request = self.0.get(url).header("User-Agent", user_agent);
        for (key, value) in query {
            request = request.query(*key, value);
        }
        let failed = |error: ureq::Error| Failure {
            kind: match error {
                ureq::Error::StatusCode(429 | 504) => Kind::Busy,
                ureq::Error::StatusCode(404) => Kind::Missing,
                _ => Kind::Retry,
            },
            error: error.to_string(),
        };
        let mut response = request.call().map_err(failed)?;
        // With redirects off, a 3xx arrives here as an answer.
        if !response.status().is_success() {
            return Err(Failure {
                error: format!("{url} answered {}, not followed", response.status()),
                kind: Kind::Retry,
            });
        }
        response
            .body_mut()
            .with_config()
            .limit(limit as u64)
            .read_to_vec()
            .map_err(failed)
    }
}

/// A failed calendar request in words that name the host and none of the address's path,
/// which is the password.
fn redact(error: &str, url: &str, host: &str) -> String {
    let path = &url["https://".len() + host.len()..];
    let mut text = error.replace(url, host);
    if !path.is_empty() {
        text = text.replace(path, "");
    }
    // Long parts are the secret ones (a token, the calendar's id); short ones read as words.
    for part in path
        .split(['/', '?', '&', '=', '#'])
        .filter(|p| p.len() >= 12)
    {
        text = text.replace(part, "...");
    }
    match text.strip_prefix("http status: ") {
        Some(code) => format!("{host} answered {code}"),
        None if text.contains(host) => text,
        None => format!("{host}: {text}"),
    }
}

/// "lat, lon" in decimal degrees, read without any request.
fn coordinates(text: &str) -> Option<Home> {
    let (lat, lng) = text.split_once(',')?;
    let (lat, lng) = (
        lat.trim().parse::<f64>().ok()?,
        lng.trim().parse::<f64>().ok()?,
    );
    ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng)).then(|| Home {
        name: format!("{lat:.4}, {lng:.4}"),
        lat,
        lng,
    })
}

/// One Nominatim `jsonv2` result; it sends the numbers as text.
#[derive(Deserialize)]
struct Found {
    lat: String,
    lon: String,
    display_name: String,
}

/// The first of Nominatim's answer, or an error if it found nothing or answered oddly.
fn first_found(body: &[u8], text: &str) -> Result<Home> {
    let found: Vec<Found> = serde_json::from_slice(body)
        .map_err(|e| anyhow::anyhow!("the place search answered something unreadable: {e}"))?;
    let first = found
        .into_iter()
        .next()
        .ok_or_else(|| anyhow::anyhow!("no place found for '{text}'"))?;
    let (lat, lng) = (first.lat.parse::<f64>(), first.lon.parse::<f64>());
    let (Ok(lat), Ok(lng)) = (lat, lng) else {
        anyhow::bail!("the place search gave no coordinates");
    };
    // Checked again by `Store::save_home`, but a wrong answer should fail here.
    anyhow::ensure!(
        (-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lng),
        "the place search gave a point outside the map"
    );
    Ok(Home {
        name: first
            .display_name
            .chars()
            .filter(|c| !c.is_control())
            .take(GEOCODE_TEXT_CHARS)
            .collect(),
        lat,
        lng,
    })
}

/// A terrain tile as pixels, and the bytes a pixel.
type Pixels = (Vec<u8>, usize);

/// Reads a lossless Terrarium WebP tile of `TILE_PX` square.
fn decode_tile(bytes: &[u8]) -> Result<Pixels, Failure> {
    let mut decoder = image_webp::WebPDecoder::new(std::io::Cursor::new(bytes))
        .map_err(|e| Failure::bad(format!("the terrain tile is not a WebP image: {e}")))?;
    let px = TILE_PX as u32;
    if decoder.dimensions() != (px, px) || decoder.is_lossy() || decoder.is_animated() {
        return Err(Failure::bad(
            "the terrain tile is not a 512-pixel lossless image",
        ));
    }
    let channels = if decoder.has_alpha() { 4 } else { 3 };
    let mut pixels = vec![0; TILE_PX * TILE_PX * channels];
    decoder
        .read_image(&mut pixels)
        .map_err(|e| Failure::bad(format!("the terrain tile does not decode: {e}")))?;
    Ok((pixels, channels))
}

/// The services and when each may be asked next. Shared by the start map and the
/// ride, so the gaps hold across both.
pub struct Services {
    get: Box<dyn Get>,
    user_agent: Mutex<String>,
    /// When Mapterhorn may be asked next.
    next: Mutex<Option<Instant>>,
    /// When the place search was last asked.
    geocoded: Mutex<Option<std::time::Instant>>,
    pub name_search: bool,
    /// Held during a request from the start map, so it makes one at a time.
    busy: Mutex<()>,
    /// Terrain tiles, `<z>/<x>/<y>.webp`, and `.missing` where the server has none.
    tiles: PathBuf,
}

impl Services {
    pub fn new(get: Box<dyn Get>, tiles: PathBuf) -> Self {
        Self {
            get,
            user_agent: Mutex::new(user_agent("")),
            next: Mutex::new(None),
            geocoded: Mutex::new(None),
            name_search: false,
            busy: Mutex::new(()),
            tiles,
        }
    }

    pub fn set_contact(&self, contact: &str) {
        *self.user_agent.lock().unwrap_or_else(|e| e.into_inner()) = user_agent(contact);
    }

    fn agent(&self) -> String {
        self.user_agent
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    /// Blocking. A home place from typed text: "lat, lon" is read here, anything else is
    /// one request to Nominatim with only that text. Only for the rider's Find click.
    pub fn geocode(&self, text: &str) -> Result<Home> {
        let text = text.trim();
        anyhow::ensure!(!text.is_empty(), "type a place or 'lat, lon'");
        if let Some(home) = coordinates(text) {
            return Ok(home);
        }
        anyhow::ensure!(
            self.name_search,
            "Enter latitude and longitude separated by a comma. Online place search is off."
        );
        anyhow::ensure!(
            text.chars().count() <= GEOCODE_TEXT_CHARS && !text.chars().any(char::is_control),
            "the place is at most {GEOCODE_TEXT_CHARS} plain characters"
        );
        {
            let mut last = self.geocoded.lock().unwrap_or_else(|e| e.into_inner());
            let now = std::time::Instant::now();
            anyhow::ensure!(
                last.is_none_or(|at| now.duration_since(at) >= GEOCODE_GAP),
                "wait a second before searching again"
            );
            *last = Some(now);
        }
        let query = [
            ("q", text.to_string()),
            ("format", "jsonv2".into()),
            ("limit", "1".into()),
        ];
        let body = self
            .get
            .get(NOMINATIM, &query, &self.agent(), GEOCODE_BYTES)
            .map_err(|f| anyhow::anyhow!("the place search failed: {}", f.error))?;
        first_found(&body, text)
    }

    /// Blocking. The rider's calendar feed: one GET to the stored address, no query added,
    /// at most 4 MB. Errors name only the host, never the secret path.
    pub fn calendar(&self, url: &str) -> Result<Vec<u8>> {
        let host = store::calendar_host(url)
            .ok_or_else(|| anyhow::anyhow!("the calendar address is not an https address"))?;
        self.get
            .get(url, &[], &self.agent(), MAX_FEED_BYTES)
            .map_err(|f| anyhow::anyhow!(redact(&f.error, url, host)))
    }

    /// Takes the next slot, or says how long until there is one.
    pub fn reserve(&self, now: Instant) -> Result<(), Duration> {
        let mut slot = self.next.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(at) = *slot
            && at > now
        {
            return Err(at - now);
        }
        *slot = Some(now + GAP);
        Ok(())
    }

    /// After a failure the next try waits 30 s, or 5 minutes if the server is busy,
    /// and never less than the gap: a failed request counts too.
    fn failed(&self, now: Instant, kind: Kind) {
        let wait = if kind == Kind::Busy { BACK_OFF } else { RETRY };
        let mut slot = self.next.lock().unwrap_or_else(|e| e.into_inner());
        *slot = (*slot).max(Some(now + wait));
    }

    /// Blocking. One terrain tile, from disk when there and fresh, else fetched and
    /// kept; a stale one when fetching fails. `Missing` where the server has none.
    fn tile(&self, zoom: u8, x: u32, y: u32) -> Result<Pixels, Failure> {
        let path = self.tiles.join(format!("{zoom}/{x}/{y}.webp"));
        let missing = path.with_extension("missing");
        let fresh = |p: &PathBuf| {
            std::fs::metadata(p)
                .and_then(|m| m.modified())
                .is_ok_and(|t| t.elapsed().is_ok_and(|age| age < TILE_FRESH))
        };
        if fresh(&missing) {
            return Err(Failure {
                error: "no terrain data here".into(),
                kind: Kind::Missing,
            });
        }
        let cached = std::fs::read(&path).ok().and_then(|b| decode_tile(&b).ok());
        if let Some(pixels) = cached.as_ref().filter(|_| fresh(&path)) {
            return Ok(pixels.clone());
        }
        let url = format!("{MAPTERHORN}/{zoom}/{x}/{y}.webp");
        let fetched = self
            .get
            .get(&url, &[], &self.agent(), TILE_BYTES)
            .and_then(|bytes| decode_tile(&bytes).map(|pixels| (bytes, pixels)));
        match fetched {
            Ok((bytes, pixels)) => {
                // Written whole, then renamed, so a crash leaves no half tile.
                let part = path.with_extension("part");
                let _ = std::fs::create_dir_all(path.parent().unwrap_or(&self.tiles))
                    .and_then(|()| std::fs::write(&part, &bytes))
                    .and_then(|()| std::fs::rename(&part, &path));
                let _ = std::fs::remove_file(&missing);
                Ok(pixels)
            }
            Err(f) if f.kind == Kind::Missing => {
                let _ = std::fs::create_dir_all(path.parent().unwrap_or(&self.tiles))
                    .and_then(|()| std::fs::write(&missing, b""));
                Err(f)
            }
            Err(f) => cached.ok_or(f),
        }
    }

    /// Blocking. Elevations of at most 100 points, from zoom 15 tiles, or zoom 12
    /// where 15 is missing.
    fn heights(&self, points: &[(f64, f64)]) -> Result<Vec<f64>, Failure> {
        let mut tiles: HashMap<(u8, u32, u32), Option<Pixels>> = HashMap::new();
        let mut heights = Vec::with_capacity(points.len());
        'point: for &(lat, lng) in points {
            for zoom in ZOOMS {
                let ((x, y), at) = road::tile_at(lat, lng, zoom);
                let key = (zoom, x, y);
                let tile = match tiles.entry(key) {
                    std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
                    std::collections::hash_map::Entry::Vacant(new) => {
                        new.insert(match self.tile(zoom, x, y) {
                            Ok(pixels) => Some(pixels),
                            Err(f) if f.kind == Kind::Missing => None,
                            Err(f) => return Err(f),
                        })
                    }
                };
                if let Some((pixels, channels)) = tile {
                    let height = road::terrarium_height(pixels, *channels, at)
                        .ok_or_else(|| Failure::bad("a terrain height is out of range"))?;
                    heights.push(height);
                    continue 'point;
                }
            }
            return Err(Failure {
                error: "no terrain data here".into(),
                kind: Kind::Missing,
            });
        }
        Ok(heights)
    }

    /// For the start of a ride, blocking: elevations for all points, waiting out
    /// the gaps. `None` at the first failure: the start is then ridden flat.
    pub fn heights_now(&self, points: &[(f64, f64)]) -> Option<Vec<f64>> {
        let _one = self.busy.lock().unwrap_or_else(|e| e.into_inner());
        let mut heights = Vec::new();
        for chunk in points.chunks(MAX_POINTS_PER_REQUEST) {
            while let Err(wait) = self.reserve(Instant::now()) {
                // Never more than the gap, unless backing off: then give up.
                if wait > GAP {
                    return None;
                }
                std::thread::sleep(wait);
            }
            match self.heights(chunk) {
                Ok(found) => heights.extend(found),
                Err(f) => {
                    self.failed(Instant::now(), f.kind);
                    return None;
                }
            }
        }
        Some(heights)
    }
}

/// Shows whether the map data is offline, and why.
fn offline(shared: &Handle, why: Option<String>) {
    lock_shared(shared).state.offline = why;
}

/// Reads the box of roads the ride wants from `roads.db`, and notes when the
/// imported map ends inside it.
pub async fn roads_reader(
    roads_db: PathBuf,
    mut wanted: watch::Receiver<Option<Bounds>>,
    inputs: UnboundedSender<Input>,
    shared: Handle,
) {
    while wanted.changed().await.is_ok() {
        let Some(bounds) = *wanted.borrow_and_update() else {
            continue;
        };
        let path = roads_db.clone();
        let read = move || -> Result<_> {
            let roads = store::roads::Roads::open(&path)?;
            Ok((roads.roads(bounds)?, roads.covers_all(bounds)?))
        };
        let Ok(result) = tokio::task::spawn_blocking(read).await else {
            return;
        };
        let state = &mut lock_shared(&shared).state;
        match result {
            Ok((graph, covered)) => {
                let _ = inputs.send(Input::Roads(Box::new(graph)));
                state.map_edge = !covered;
            }
            Err(_) => state.map_edge = true,
        }
    }
}

/// Fetches elevations stretch by stretch, 100 points at a time. A stretch that fails
/// `TRIES` times, or with an answer that will never read, is sent without heights and
/// ridden flat, so it never holds back the stretches after it.
pub async fn heights_worker(
    services: std::sync::Arc<Services>,
    mut jobs: UnboundedReceiver<(Key, Vec<(f64, f64)>)>,
    inputs: UnboundedSender<Input>,
    shared: Handle,
) {
    while let Some((key, points)) = jobs.recv().await {
        let mut heights = Vec::new();
        let mut failures = 0;
        'stretch: for chunk in points.chunks(MAX_POINTS_PER_REQUEST) {
            loop {
                if let Err(wait) = services.reserve(Instant::now()) {
                    sleep(wait).await;
                    continue;
                }
                let (worker, chunk) = (services.clone(), chunk.to_vec());
                let Ok(result) = tokio::task::spawn_blocking(move || worker.heights(&chunk)).await
                else {
                    return;
                };
                match result {
                    Ok(found) => {
                        heights.extend(found);
                        break;
                    }
                    Err(f) => {
                        failures += 1;
                        if matches!(f.kind, Kind::Retry | Kind::Busy) {
                            services.failed(Instant::now(), f.kind);
                            offline(&shared, Some(format!("elevation: {}", f.error)));
                        }
                        if failures >= TRIES || matches!(f.kind, Kind::Missing | Kind::Bad) {
                            heights.clear();
                            break 'stretch;
                        }
                    }
                }
            }
        }
        let flat = heights.is_empty();
        let _ = inputs.send(Input::Heights(key, heights));
        if !flat {
            offline(&shared, None);
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;

    #[test]
    fn the_user_agent_names_the_app_and_the_chosen_contact_only() {
        let app = format!("velocal-trainer/{}", env!("CARGO_PKG_VERSION"));
        assert_eq!(user_agent(""), app);
        assert_eq!(user_agent("  "), app);
        assert_eq!(
            user_agent("https://example.org/rider"),
            format!("{app} (https://example.org/rider)")
        );
    }

    /// (URL, query, User-Agent) of every request, answered with `Ok(body)`.
    type Searches = Vec<(String, Vec<(String, String)>, String)>;

    struct Geo(std::sync::Arc<Mutex<Searches>>, Result<Vec<u8>, Kind>);

    impl Get for Geo {
        fn get(
            &self,
            url: &str,
            query: &[(&str, String)],
            agent: &str,
            _: usize,
        ) -> Result<Vec<u8>, Failure> {
            let query = query
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect();
            self.0
                .lock()
                .unwrap()
                .push((url.into(), query, agent.into()));
            self.1.clone().map_err(failure)
        }
    }

    fn geo(answer: Result<Vec<u8>, Kind>) -> (Services, std::sync::Arc<Mutex<Searches>>) {
        let asked = std::sync::Arc::default();
        let mut net = Services::new(
            Box::new(Geo(std::sync::Arc::clone(&asked), answer)),
            tiles_dir("geo"),
        );
        net.name_search = true;
        net.set_contact("https://example.org/rider");
        (net, asked)
    }

    const NOMINATIM_SEARCH: &[u8] = include_bytes!("../testdata/nominatim-search.json");

    #[test]
    fn offline_place_lookup_never_transmits_a_name() {
        let (mut net, asked) = geo(Err(Kind::Retry));
        net.name_search = false;
        assert!(net.geocode("Bremen").is_err());
        assert!(net.geocode("53.14, 8.21").is_ok());
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn typed_coordinates_are_read_without_a_request() {
        let (net, asked) = geo(Err(Kind::Retry));
        for (text, lat, lng) in [
            ("53.14, 8.21", 53.14, 8.21),
            (" -33.9,151.2 ", -33.9, 151.2),
            ("90, -180", 90.0, -180.0),
        ] {
            let home = net.geocode(text).unwrap();
            assert_eq!((home.lat, home.lng), (lat, lng), "{text}");
        }
        assert_eq!(net.geocode("53.14, 8.21").unwrap().name, "53.1400, 8.2100");
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn bad_coordinates_and_empty_text_are_refused_before_any_request() {
        let (net, asked) = geo(Err(Kind::Retry));
        // Nothing odd is read as coordinates; such text would be searched by name.
        for text in [
            "", "  ", "91, 8", "53, 181", "nan, 8", "inf, inf", "1,2,3", "a\nb",
        ] {
            assert!(coordinates(text).is_none(), "{text}");
        }
        assert!(net.geocode("").is_err() && net.geocode("  ").is_err());
        assert!(net.geocode("bad\ntext").is_err());
        assert!(net.geocode(&"x".repeat(201)).is_err());
        assert!(asked.lock().unwrap().is_empty());
    }

    #[test]
    fn a_place_name_is_one_fixed_request_with_only_the_typed_text() {
        let (net, asked) = geo(Ok(NOMINATIM_SEARCH.to_vec()));
        let home = net.geocode("  Bremen ").unwrap();
        assert_eq!(home.name, "Bremen, Deutschland");
        assert_eq!((home.lat, home.lng), (53.0758196, 8.8071646));
        let asked = asked.lock().unwrap();
        assert_eq!(asked.len(), 1);
        let (url, query, agent) = &asked[0];
        assert_eq!(url, "https://nominatim.openstreetmap.org/search");
        let query: Vec<_> = query
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        assert_eq!(
            query,
            [("q", "Bremen"), ("format", "jsonv2"), ("limit", "1")]
        );
        assert_eq!(*agent, user_agent("https://example.org/rider"));
    }

    #[test]
    fn the_place_search_is_asked_at_most_once_a_second_and_answers_are_checked() {
        let (net, asked) = geo(Ok(NOMINATIM_SEARCH.to_vec()));
        net.geocode("Bremen").unwrap();
        let again = net.geocode("Bremen").unwrap_err();
        assert!(again.to_string().contains("wait a second"));
        assert_eq!(asked.lock().unwrap().len(), 1);
        std::thread::sleep(GEOCODE_GAP);
        net.geocode("Bremen").unwrap();
        assert_eq!(asked.lock().unwrap().len(), 2);

        for (body, why) in [
            ("[]", "no place found"),
            ("{}", "unreadable"),
            ("not json", "unreadable"),
            (
                r#"[{"lat":"x","lon":"8","display_name":"a"}]"#,
                "no coordinates",
            ),
            (
                r#"[{"lat":"95","lon":"8","display_name":"a"}]"#,
                "outside the map",
            ),
        ] {
            let (net, _) = geo(Ok(body.as_bytes().to_vec()));
            let error = net.geocode("Nowhere").unwrap_err().to_string();
            assert!(error.contains(why), "{body}: {error}");
        }
        let (net, _) = geo(Err(Kind::Busy));
        assert!(
            net.geocode("Bremen")
                .unwrap_err()
                .to_string()
                .contains("failed")
        );
    }

    /// A network that answers each URL with `answer`, and counts what was asked.
    struct Fake {
        answer: fn(&str) -> Result<Vec<u8>, Failure>,
        calls: std::sync::Arc<Mutex<Vec<String>>>,
    }

    impl Get for Fake {
        fn get(
            &self,
            url: &str,
            _: &[(&str, String)],
            _: &str,
            _: usize,
        ) -> Result<Vec<u8>, Failure> {
            self.calls.lock().unwrap().push(url.into());
            (self.answer)(url)
        }
    }

    const SAMPLE_POINT: (f64, f64) = (47.24936, 9.34333);

    fn synthetic_tile() -> Vec<u8> {
        // Terrarium RGB for a known, fictional elevation of 2501.25 m.
        let pixels = [137, 197, 64].repeat(TILE_PX * TILE_PX);
        let mut bytes = Vec::new();
        image_webp::WebPEncoder::new(&mut bytes)
            .encode(
                &pixels,
                TILE_PX as u32,
                TILE_PX as u32,
                image_webp::ColorType::Rgb8,
            )
            .unwrap();
        bytes
    }

    fn tiles_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("vt-tiles-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        dir
    }

    fn services(
        dir: &std::path::Path,
        answer: fn(&str) -> Result<Vec<u8>, Failure>,
    ) -> (Services, std::sync::Arc<Mutex<Vec<String>>>) {
        let calls = std::sync::Arc::default();
        let fake = Fake {
            answer,
            calls: std::sync::Arc::clone(&calls),
        };
        (Services::new(Box::new(fake), dir.into()), calls)
    }

    fn failure(kind: Kind) -> Failure {
        Failure {
            error: format!("{kind:?}"),
            kind,
        }
    }

    /// A synthetic tile for one address, 404 elsewhere.
    fn synthetic_tile_only(url: &str) -> Result<Vec<u8>, Failure> {
        if url.ends_with("/15/17234/11492.webp") {
            Ok(synthetic_tile())
        } else {
            Err(failure(Kind::Missing))
        }
    }

    #[test]
    fn a_synthetic_tile_gives_a_known_height_and_is_fetched_once() {
        let dir = tiles_dir("known");
        let (net, calls) = services(&dir, synthetic_tile_only);
        let heights = net.heights(&[SAMPLE_POINT, SAMPLE_POINT]).unwrap();
        assert!((heights[0] - 2501.25).abs() < 0.001, "{heights:?}");
        assert_eq!(
            *calls.lock().unwrap(),
            [format!("{MAPTERHORN}/15/17234/11492.webp")]
        );
        // From disk now, also for the next ride.
        let (again, calls) = services_with_dir(&dir);
        assert_eq!(again.heights(&[SAMPLE_POINT]).unwrap(), heights[..1]);
        assert!(calls.lock().unwrap().is_empty());
    }

    fn services_with_dir(dir: &std::path::Path) -> (Services, std::sync::Arc<Mutex<Vec<String>>>) {
        services(dir, |_| Err(failure(Kind::Retry)))
    }

    #[test]
    fn a_missing_tile_falls_back_to_zoom_12_then_flat() {
        let dir = tiles_dir("missing");
        let (net, calls) = services(&dir, synthetic_tile_only);
        let error = net.heights(&[(47.0, 8.0)]).unwrap_err();
        assert_eq!(error.kind, Kind::Missing);
        let asked = calls.lock().unwrap().clone();
        assert_eq!(asked.len(), 2);
        assert!(asked[0].contains("/15/") && asked[1].contains("/12/"));
        // Known to be missing: not asked again.
        assert!(net.heights(&[(47.0, 8.0)]).is_err());
        assert_eq!(calls.lock().unwrap().len(), 2);
        // A tile that does not decode is a bad answer, not kept.
        let (bad, _) = services(&tiles_dir("bad"), |_| Ok(b"<html>".to_vec()));
        assert_eq!(bad.heights(&[SAMPLE_POINT]).unwrap_err().kind, Kind::Bad);
    }

    /// Runs `heights_worker` on two stretches: one outside the test tile, then
    /// one inside it. Returns what the ride was sent and how many requests were made.
    async fn two_stretches(
        name: &str,
        answer: fn(&str) -> Result<Vec<u8>, Failure>,
    ) -> (Vec<(Key, usize)>, usize) {
        let dir = tiles_dir(name);
        let (net, calls) = services(&dir, answer);
        let (jobs, queue) = tokio::sync::mpsc::unbounded_channel();
        let (inputs, mut sent) = tokio::sync::mpsc::unbounded_channel();
        jobs.send(((1, 2), vec![(47.0, 8.0)])).unwrap();
        jobs.send(((3, 4), vec![SAMPLE_POINT])).unwrap();
        drop(jobs);
        heights_worker(std::sync::Arc::new(net), queue, inputs, Handle::default()).await;
        let mut got = Vec::new();
        while let Ok(Input::Heights(key, heights)) = sent.try_recv() {
            got.push((key, heights.len()));
        }
        let count = calls.lock().unwrap().len();
        (got, count)
    }

    #[tokio::test(start_paused = true)]
    async fn a_bad_stretch_is_ridden_flat_and_does_not_hold_back_the_next() {
        // A bad answer: given up at once.
        let (got, calls) = two_stretches("worker-bad", |url| {
            if url.contains("/17234/") {
                Ok(synthetic_tile())
            } else {
                Ok(b"junk".to_vec())
            }
        })
        .await;
        assert_eq!(got, [((1, 2), 0), ((3, 4), 1)]);
        assert_eq!(calls, 2);
        // A failing network: given up after three tries.
        let (got, calls) = two_stretches("worker-retry", |url| {
            if url.contains("/17234/") {
                Ok(synthetic_tile())
            } else {
                Err(failure(Kind::Retry))
            }
        })
        .await;
        assert_eq!(got, [((1, 2), 0), ((3, 4), 1)]);
        assert_eq!(calls, TRIES + 1);
    }

    /// The real Mapterhorn for `make live`: records each request and keeps at least `GAP`
    /// of real time between two, as the paused clock of a ride test does not.
    pub struct Counting(pub Http, pub Asked);

    /// (URL, User-Agent) of every request.
    pub type Asked = std::sync::Arc<Mutex<Vec<(String, String)>>>;

    impl Get for Counting {
        fn get(
            &self,
            url: &str,
            query: &[(&str, String)],
            agent: &str,
            limit: usize,
        ) -> Result<Vec<u8>, Failure> {
            let mut asked = self.1.lock().unwrap();
            std::thread::sleep(GAP);
            asked.push((url.into(), agent.into()));
            self.0.get(url, query, agent, limit)
        }
    }

    #[test]
    #[ignore = "live: asks Mapterhorn, run `make live`"]
    fn live_a_tile_is_fetched_decoded_cached_and_not_asked_again() {
        let dir = crate::maps::tests::live_dir("tiles");
        let calls: Asked = std::sync::Arc::default();
        let net = Services::new(Box::new(Counting(Http::new(), calls.clone())), dir.clone());
        // The author's dev place (Oldenburg), about 5 m above the sea.
        const DEV_PLACE: (f64, f64) = (53.14, 8.21);
        let height = net.heights(&[DEV_PLACE]).unwrap()[0];
        println!("dev place height: {height:.2} m");
        assert!((0.0..=20.0).contains(&height), "{height}");
        let ((x, y), _) = road::tile_at(DEV_PLACE.0, DEV_PLACE.1, 15);
        assert!(dir.join(format!("15/{x}/{y}.webp")).exists());
        assert_eq!(
            *calls.lock().unwrap(),
            [(format!("{MAPTERHORN}/15/{x}/{y}.webp"), user_agent(""))]
        );
        assert!(calls.lock().unwrap()[0].1.starts_with("velocal-trainer/"));
        // From disk now.
        assert_eq!(net.heights(&[DEV_PLACE]).unwrap()[0], height);
        assert_eq!(calls.lock().unwrap().len(), 1);
    }

    #[test]
    fn a_redirect_is_an_error_and_not_followed() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        let location = url.clone();
        let server = std::thread::spawn(move || {
            use std::io::{Read, Write};
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0; 4096];
            let _ = stream.read(&mut request).unwrap();
            let answer = format!(
                "HTTP/1.1 302 Found\r\nLocation: {location}elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
            );
            stream.write_all(answer.as_bytes()).unwrap();
            // Only one request: a followed redirect would come back here.
            listener.set_nonblocking(true).unwrap();
            std::thread::sleep(Duration::from_millis(200));
            listener.accept().is_err()
        });
        let error = Http::new().get(&url, &[], "test", 1024).unwrap_err();
        assert!(error.error.contains("302"), "{}", error.error);
        assert!(server.join().unwrap(), "the redirect was followed");
    }

    #[test]
    fn requests_keep_their_gap_and_back_off_after_failures() {
        let (services, _) = services_with_dir(&tiles_dir("gap"));
        let now = Instant::now();
        services.reserve(now).unwrap();
        assert_eq!(services.reserve(now + GAP / 2), Err(GAP / 2));
        assert_eq!(services.reserve(now + GAP), Ok(()));
        services.failed(now + GAP, Kind::Retry);
        assert_eq!(services.reserve(now + GAP), Err(RETRY));
        services.failed(now, Kind::Busy);
        assert_eq!(services.reserve(now), Err(BACK_OFF));
    }
}
