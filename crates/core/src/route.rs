//! GPX import and route processing (PLAN.md section 5). The file is untrusted.

use anyhow::{Context, Result, bail, ensure};
use roxmltree::Document;

/// The caller checks this before reading the file.
pub const MAX_FILE_BYTES: u64 = 20 * 1024 * 1024;
const MAX_POINTS: usize = 100_000;
pub(crate) const MIN_LENGTH_M: f64 = 100.0;
const MAX_LENGTH_M: f64 = 300_000.0;
const MIN_ELEVATION_M: f64 = -500.0;
const MAX_ELEVATION_M: f64 = 9000.0;
const SPACING_M: f64 = 10.0;
/// Samples on each side used for smoothing: about 75 m in total.
const SMOOTH_HALF: usize = 4;
const MAX_GRADE_PCT: f64 = 25.0;

#[derive(Debug, Clone, Copy)]
pub struct Point {
    pub lat: f64,
    pub lng: f64,
    pub altitude_m: f64,
    pub grade_pct: f64,
}

#[derive(Debug, Clone)]
pub struct Route {
    /// Every `SPACING_M` from the start; the last one is at the finish.
    points: Vec<Point>,
    /// What it was made from, so it can grow.
    raw: Vec<(f64, f64, f64)>,
    repeating: bool,
    length_m: f64,
    ascent_m: f64,
}

impl Route {
    /// Only offer a rolling start when the finish is close enough to be the same road.
    /// Limit elevation drift to one percentage point of grade on short courses.
    pub fn is_circuit(&self) -> bool {
        let start = self.at(0.0);
        let end = self.at(self.length_m);
        haversine_m(start.lat, start.lng, end.lat, end.lng) <= 30.0
            && (end.altitude_m - start.altitude_m).abs() <= 10.0_f64.min(self.length_m * 0.01)
    }

    /// Remove small GPS elevation drift once so each lap starts at exactly the
    /// previous finish height. This copy lives only for the current ride.
    pub fn repeat_laps(&mut self) -> Result<()> {
        ensure!(
            self.is_circuit(),
            "This route does not finish close enough to its start to repeat."
        );
        let drift = self.at(self.length_m).altitude_m - self.at(0.0).altitude_m;
        let slope = drift / self.length_m;
        for (i, p) in self.points.iter_mut().enumerate() {
            p.altitude_m -= slope * (i as f64 * SPACING_M).min(self.length_m);
            p.grade_pct = (p.grade_pct - slope * 100.0).clamp(-MAX_GRADE_PCT, MAX_GRADE_PCT);
        }
        self.repeating = true;
        Ok(())
    }

    pub fn repeating(&self) -> bool {
        self.repeating
    }

    pub fn length_m(&self) -> f64 {
        self.length_m
    }

    pub fn ascent_m(&self) -> f64 {
        self.ascent_m
    }

    /// Adds points at the end and processes the whole route again. Positions and
    /// grades only change near the old end, where spikes and smoothing reach.
    pub fn extend(&mut self, more: &[(f64, f64, f64)]) -> Result<()> {
        *self = process(&[&self.raw[..], more].concat())?;
        Ok(())
    }

    /// The last point it was made from: latitude, longitude, elevation.
    pub fn last_raw(&self) -> (f64, f64, f64) {
        self.raw[self.raw.len() - 1]
    }

    /// Interpolated. Distances outside the route give its start or end.
    pub fn at(&self, distance_m: f64) -> Point {
        let last = self.points.len() - 1;
        let distance_m = distance_m.clamp(0.0, self.length_m);
        let i = ((distance_m / SPACING_M) as usize).min(last - 1);
        let from = i as f64 * SPACING_M;
        // The last gap may be shorter.
        let gap = self.length_m.min(from + SPACING_M) - from;
        let t = ((distance_m - from) / gap).clamp(0.0, 1.0);
        let (a, b) = (self.points[i], self.points[i + 1]);
        let mix = |a: f64, b: f64| a + (b - a) * t;
        Point {
            lat: mix(a.lat, b.lat),
            // shortcut: wrong between two points on either side of 180 degrees,
            // unwrap the difference if a route ever crosses it.
            lng: mix(a.lng, b.lng),
            altitude_m: mix(a.altitude_m, b.altitude_m),
            grade_pct: mix(a.grade_pct, b.grade_pct),
        }
    }
}

struct Raw {
    distance_m: f64,
    lat: f64,
    lng: f64,
    elevation_m: f64,
}

pub fn parse_gpx(xml: &str) -> Result<Route> {
    process(&read_gpx(xml)?)
}

/// Turns (latitude, longitude, elevation) points, from a file or generated, into a
/// route: checks them, resamples, removes spikes, smooths and derives the grade.
pub fn process(points: &[(f64, f64, f64)]) -> Result<Route> {
    let raw = measure(points)?;
    let kept = points.to_vec();
    let length_m = raw.last().map_or(0.0, |p| p.distance_m);
    ensure!(
        (MIN_LENGTH_M..=MAX_LENGTH_M).contains(&length_m),
        "route is {:.1} km long, it must be between 0.1 and 300 km",
        length_m / 1000.0
    );

    // Spikes are removed from the raw points: one bad point on a sparse track
    // would otherwise be spread over many resampled ones.
    let elevations = without_spikes(&raw.iter().map(|p| p.elevation_m).collect::<Vec<_>>());

    // A fixed spacing, so a route that grows keeps its earlier samples.
    let steps = (length_m / SPACING_M).ceil() as usize;
    let spacing = SPACING_M;
    let mut j = 0;
    let (positions, heights): (Vec<(f64, f64)>, Vec<f64>) = (0..=steps)
        .map(|k| {
            let distance = (k as f64 * spacing).min(length_m);
            while j + 2 < raw.len() && raw[j + 1].distance_m < distance {
                j += 1;
            }
            let (a, b) = (&raw[j], &raw[j + 1]);
            let t = ((distance - a.distance_m) / (b.distance_m - a.distance_m)).clamp(0.0, 1.0);
            let mix = |a: f64, b: f64| a + (b - a) * t;
            (
                (mix(a.lat, b.lat), mix(a.lng, b.lng)),
                mix(elevations[j], elevations[j + 1]),
            )
        })
        .unzip();

    let points: Vec<Point> = positions
        .into_iter()
        .enumerate()
        .map(|(i, (lat, lng))| {
            let (altitude_m, rise) = fit_line(&heights, i);
            Point {
                lat,
                lng,
                altitude_m,
                grade_pct: (rise / spacing * 100.0).clamp(-MAX_GRADE_PCT, MAX_GRADE_PCT),
            }
        })
        .collect();
    let ascent_m = points
        .windows(2)
        .map(|w| (w[1].altitude_m - w[0].altitude_m).max(0.0))
        .sum();
    Ok(Route {
        points,
        raw: kept,
        repeating: false,
        length_m,
        ascent_m,
    })
}

/// Track points of all segments in file order: (latitude, longitude, elevation).
fn read_gpx(xml: &str) -> Result<Vec<(f64, f64, f64)>> {
    // roxmltree rejects DTDs by default, so there is no entity expansion.
    let document = Document::parse(xml).context("not a readable GPX file")?;
    let mut points = Vec::new();
    let nodes = document.descendants().filter(|n| n.has_tag_name("trkpt"));
    for (index, node) in nodes.enumerate() {
        ensure!(index < MAX_POINTS, "more than {MAX_POINTS} track points");
        let number = index + 1;
        let coordinate = |name: &str, limit: f64| {
            node.attribute(name)
                .and_then(|v| v.trim().parse::<f64>().ok())
                .filter(|v| (-limit..=limit).contains(v))
                .with_context(|| format!("track point {number}: bad or missing {name}"))
        };
        let (lat, lng) = (coordinate("lat", 90.0)?, coordinate("lon", 180.0)?);
        let Some(text) = node
            .children()
            .find(|c| c.has_tag_name("ele"))
            .and_then(|e| e.text())
        else {
            bail!("track point {number} has no elevation, which every point needs");
        };
        let elevation_m = text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|v| (MIN_ELEVATION_M..=MAX_ELEVATION_M).contains(v))
            .with_context(|| format!("track point {number}: bad elevation"))?;
        points.push((lat, lng, elevation_m));
    }
    Ok(points)
}

/// Checks the points and adds the distance along them, without repeated positions.
fn measure(points: &[(f64, f64, f64)]) -> Result<Vec<Raw>> {
    ensure!(
        points.len() <= MAX_POINTS,
        "more than {MAX_POINTS} track points"
    );
    let mut raw: Vec<Raw> = Vec::new();
    for (index, &(lat, lng, elevation_m)) in points.iter().enumerate() {
        // Already checked for a GPX file, with clearer messages; not for generated points.
        ensure!(
            (-90.0..=90.0).contains(&lat)
                && (-180.0..=180.0).contains(&lng)
                && (MIN_ELEVATION_M..=MAX_ELEVATION_M).contains(&elevation_m),
            "point {}: position or elevation out of range",
            index + 1
        );
        let distance_m = match raw.last() {
            None => 0.0,
            Some(last) => {
                let step = haversine_m(last.lat, last.lng, lat, lng);
                if step < 0.01 {
                    continue;
                }
                last.distance_m + step
            }
        };
        raw.push(Raw {
            distance_m,
            lat,
            lng,
            elevation_m,
        });
    }
    ensure!(!raw.is_empty(), "no track points (<trkpt>) in the file");
    Ok(raw)
}

pub(crate) fn haversine_m(lat1: f64, lng1: f64, lat2: f64, lng2: f64) -> f64 {
    let (a, b) = (lat1.to_radians(), lat2.to_radians());
    let h = ((b - a) / 2.0).sin().powi(2)
        + a.cos() * b.cos() * ((lng2 - lng1).to_radians() / 2.0).sin().powi(2);
    2.0 * 6_371_000.0 * h.sqrt().min(1.0).asin()
}

/// Median of 5, with a narrower window near the ends so slopes are kept.
fn without_spikes(values: &[f64]) -> Vec<f64> {
    let median = |window: &[f64]| {
        let mut sorted = window.to_vec();
        sorted.sort_by(f64::total_cmp);
        sorted[sorted.len() / 2]
    };
    let n = values.len();
    let mut out: Vec<f64> = (0..n)
        .map(|i| {
            let half = i.min(n - 1 - i).min(2);
            median(&values[i - half..=i + half])
        })
        .collect();
    // Tukey's end rule, so a bad first or last point is removed too.
    if n >= 3 {
        out[0] = median(&[values[0], out[1], 3.0 * out[1] - 2.0 * out[2]]);
        out[n - 1] = median(&[
            values[n - 1],
            out[n - 2],
            3.0 * out[n - 2] - 2.0 * out[n - 3],
        ]);
    }
    out
}

/// Straight line through the samples around `i`: (height at `i`, rise per sample).
/// The window keeps its width at the ends, where noise would otherwise show.
fn fit_line(heights: &[f64], i: usize) -> (f64, f64) {
    let width = (2 * SMOOTH_HALF + 1).min(heights.len());
    let from = i.saturating_sub(SMOOTH_HALF).min(heights.len() - width);
    let window = &heights[from..from + width];
    let count = window.len() as f64;
    let mean_x = (count - 1.0) / 2.0;
    let mean_y = window.iter().sum::<f64>() / count;
    let (mut top, mut bottom) = (0.0, 0.0);
    for (x, y) in window.iter().enumerate() {
        let dx = x as f64 - mean_x;
        top += dx * (y - mean_y);
        bottom += dx * dx;
    }
    let rise = top / bottom;
    (mean_y + rise * ((i - from) as f64 - mean_x), rise)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resistance_reference_is_a_flat_repeatable_circuit() {
        let mut route = parse_gpx(include_str!("../../../docs/flat-test.gpx")).unwrap();
        route.repeat_laps().unwrap();
        assert!(route.length_m() > 3000.0);
        for metre in 0..route.length_m() as usize {
            assert!(route.at(metre as f64).grade_pct.abs() < 1e-8);
        }
    }

    /// Metres per degree of latitude for the radius used above.
    const M_PER_DEG: f64 = 111_194.93;

    /// A track heading north with the given (distance, elevation) points.
    fn gpx(points: &[(f64, f64)]) -> String {
        let points: String = points
            .iter()
            .map(|(d, e)| {
                format!(
                    r#"<trkpt lat="{}" lon="7"><ele>{e}</ele></trkpt>"#,
                    d / M_PER_DEG
                )
            })
            .collect();
        format!(
            r#"<?xml version="1.0"?><gpx xmlns="http://www.topografix.com/GPX/1/1"><trk><trkseg>{points}</trkseg></trk></gpx>"#
        )
    }

    fn track(length: f64, spacing: f64, elevation: impl Fn(usize, f64) -> f64) -> Route {
        let count = (length / spacing).round() as usize;
        let points: Vec<_> = (0..=count)
            .map(|i| (i as f64 * spacing, elevation(i, i as f64 * spacing)))
            .collect();
        parse_gpx(&gpx(&points)).unwrap()
    }

    fn steepest(route: &Route) -> f64 {
        route
            .points
            .iter()
            .map(|p| p.grade_pct.abs())
            .fold(0.0, f64::max)
    }

    #[test]
    fn steady_climb() {
        for spacing in [7.0, 10.0, 100.0] {
            let route = track(1000.0, spacing, |_, d| 200.0 + 0.05 * d);
            assert!((route.length_m() - 1000.0).abs() < 7.0);
            assert!(
                (route.ascent_m() - 50.0).abs() < 1.0,
                "{}",
                route.ascent_m()
            );
            for d in (100..900).step_by(50) {
                let grade = route.at(f64::from(d)).grade_pct;
                assert!((grade - 5.0).abs() <= 0.2, "{spacing} {d} {grade}");
            }
        }
    }

    #[test]
    fn noisy_flat_road_stays_flat() {
        // Deterministic noise of up to 0.75 m either way. (1 m peaks at 1.07 %.)
        let route = track(3000.0, 10.0, |i, _| {
            let random = f64::from((i as u32).wrapping_mul(2_654_435_761) >> 24) / 255.0;
            100.0 + 1.5 * (random - 0.5)
        });
        assert!(steepest(&route) < 1.0, "{}", steepest(&route));
    }

    #[test]
    fn a_single_spike_is_removed() {
        for spacing in [5.0, 10.0, 40.0] {
            let count = (1000.0 / spacing) as usize;
            for bad in [0, 1, count / 2, count] {
                let route = track(1000.0, spacing, |i, _| if i == bad { 130.0 } else { 100.0 });
                assert!(
                    steepest(&route) < 0.1,
                    "{spacing} {bad} {}",
                    steepest(&route)
                );
            }
        }
    }

    #[test]
    fn lookup_interpolates_and_clamps() {
        let route = track(1000.0, 10.0, |_, d| 0.1 * d);
        let mid = route.at(505.0);
        assert!((mid.altitude_m - 50.5).abs() < 0.01);
        assert!((mid.lat - 505.0 / M_PER_DEG).abs() < 1e-7);
        assert_eq!(route.at(-5.0).altitude_m, route.at(0.0).altitude_m);
        assert_eq!(route.at(5000.0).lat, route.at(route.length_m()).lat);
    }

    #[test]
    fn extreme_grades_are_clamped() {
        let route = track(500.0, 10.0, |_, d| d);
        assert_eq!(steepest(&route), MAX_GRADE_PCT);
    }

    #[test]
    fn repeated_points_and_segments() {
        let mut points = vec![(0.0, 10.0); 20];
        points.extend((0..30).flat_map(|i| [(f64::from(i) * 10.0, 10.0); 3]));
        let xml = gpx(&points).replacen("</trkpt><trkpt", "</trkpt></trkseg><trkseg><trkpt", 1);
        let route = parse_gpx(&xml).unwrap();
        assert!((route.length_m() - 290.0).abs() < 0.1);
        assert!(route.at(100.0).grade_pct.abs() < 1e-9);
    }

    #[test]
    fn bad_files_are_errors() {
        let good = gpx(&[(0.0, 1.0), (500.0, 1.0)]);
        assert!(parse_gpx(&good).is_ok());
        let error = |xml: String| format!("{:#}", parse_gpx(&xml).unwrap_err());
        let cases = [
            (good.replacen("<ele>1</ele>", "", 1), "no elevation"),
            (good.replace("</gpx>", ""), "not a readable GPX"),
            (good.replace("trkpt", "rtept"), "no track points"),
            (good.replacen("<ele>1<", "<ele>NaN<", 1), "bad elevation"),
            (good.replacen("<ele>1<", "<ele>9001<", 1), "bad elevation"),
            (good.replacen("lat=\"0\"", "lat=\"91\"", 1), "lat"),
            (good.replacen("lon=\"7\"", "lon=\"inf\"", 1), "lon"),
            (good.replacen("lat=", "x=", 1), "lat"),
            (gpx(&[(0.0, 1.0), (50.0, 1.0)]), "between 0.1 and 300 km"),
            (
                gpx(&[(0.0, 1.0), (301_000.0, 1.0)]),
                "between 0.1 and 300 km",
            ),
            (gpx(&vec![(0.0, 1.0); MAX_POINTS + 1]), "more than 100000"),
            (
                format!("<!DOCTYPE gpx [<!ENTITY a \"b\">]>{}", "<gpx/>"),
                "not a readable GPX",
            ),
        ];
        for (xml, expected) in cases {
            let text = error(xml);
            assert!(text.contains(expected), "{expected}: {text}");
        }
    }

    #[test]
    fn generated_points_get_the_same_checks_and_processing() {
        let points: Vec<_> = (0..=50)
            .map(|i| (f64::from(i) * 10.0 / M_PER_DEG, 7.0, 100.0 + f64::from(i)))
            .collect();
        let route = process(&points).unwrap();
        assert!((route.length_m() - 500.0).abs() < 0.1);
        assert!((route.at(250.0).grade_pct - 10.0).abs() < 0.01);
        let mut bad = points.clone();
        bad[3].2 = f64::NAN;
        assert!(format!("{:#}", process(&bad).unwrap_err()).contains("point 4"));
        assert!(process(&points[..2]).is_err());
    }

    #[test]
    fn a_route_grows_without_changing_what_lies_behind() {
        // A hilly road with a bend, a raw point every 30 m as a free ride fetches them.
        let point = |i: usize| {
            let d = i as f64 * 30.0;
            let (north, east) = if d < 1500.0 {
                (d, 0.0)
            } else {
                (1500.0, d - 1500.0)
            };
            let ele =
                300.0 + 20.0 * (d / 400.0).sin() + if i.is_multiple_of(7) { 0.8 } else { 0.0 };
            // Near the equator a degree of longitude is as long as one of latitude.
            (north / M_PER_DEG, 7.0 + east / M_PER_DEG, ele)
        };
        let all: Vec<_> = (0..=100).map(point).collect();
        let mut route = process(&all[..60]).unwrap();
        let before = route.clone();
        route.extend(&all[59..]).unwrap();
        assert!((route.length_m() - 3000.0).abs() < 0.5);
        // Unchanged up to the old end minus the reach of spike removal and smoothing.
        let mut d = 0.0;
        while d < before.length_m() - 150.0 {
            let (a, b) = (before.at(d), route.at(d));
            assert_eq!((a.lat, a.lng), (b.lat, b.lng), "{d}");
            assert!((a.grade_pct - b.grade_pct).abs() < 1e-9, "{d}");
            assert!((a.altitude_m - b.altitude_m).abs() < 1e-9, "{d}");
            d += 7.0;
        }
        // The same as a GPX file with all the points.
        let file: String = all
            .iter()
            .map(|(lat, lng, e)| {
                format!(r#"<trkpt lat="{lat}" lon="{lng}"><ele>{e}</ele></trkpt>"#)
            })
            .collect();
        let gpx = parse_gpx(&format!("<gpx><trk><trkseg>{file}</trkseg></trk></gpx>")).unwrap();
        for d in (0..3000).step_by(13).map(f64::from) {
            assert!(
                (gpx.at(d).grade_pct - route.at(d).grade_pct).abs() < 1e-6,
                "{d}"
            );
        }
        assert_eq!(route.last_raw(), all[100]);
    }
}
