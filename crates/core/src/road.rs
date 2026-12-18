//! The road of a free ride (PLAN.md M3c, M3d): OpenStreetMap ways from an imported
//! extract, elevation from Mapterhorn terrain tiles, and the junctions the rider
//! chooses at. All of it is untrusted.
//! No I/O: the caller fetches, this reads the answers and says what to fetch next.

use crate::route::{MIN_LENGTH_M, Route, haversine_m};
use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

mod planner;
pub use planner::{Destination, PlannedRoad};

pub type NodeId = i64;
/// Elevation is fetched per stretch of road, named by its first two nodes.
pub type Key = (NodeId, NodeId);

/// The caller stops reading an answer at this size.
pub const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_WAYS: usize = 50_000;
const MAX_NODES: usize = 500_000;
/// Elevation is looked up this many points at a time.
pub const MAX_POINTS_PER_REQUEST: usize = 100;
/// Half the side of a box of road data.
pub const BOX_HALF_M: f64 = 1500.0;
/// A new box is wanted when the planned path ends this close to the known edge.
const EDGE_M: f64 = 1000.0;
/// How much of a way the map draws when the rider points at it.
const PREVIEW_M: f64 = 40.0;

/// A stretch of road ends at the next junction or after this.
const STRETCH_M: f64 = 1000.0;
/// Elevation points along a stretch are at most this far apart.
const HEIGHT_SPACING_M: f64 = 30.0;
/// A junction's choice is final this close.
pub const FINAL_M: f64 = 30.0;
/// The card lists junctions this far ahead, at most `MAX_ROWS`.
const AHEAD_M: f64 = 1000.0;
const MAX_ROWS: usize = 4;
/// A click further than this from any road snaps to none.
const SNAP_M: f64 = 300.0;
/// The road a free ride starts with, before any choice.
const START_M: f64 = 150.0;
/// The rider this close to the end of the route gets a stretch whose elevation has not
/// come yet, ridden flat: waiting longer would stall the bike.
const WAIT_M: f64 = 10.0;
/// A ring drawn as several ways is a roundabout if it is at least this round: 4 pi area
/// over the squared length is 1 for a circle and 0.79 for a square block.
const MIN_ROUND: f64 = 0.85;
/// Ways in a split ring, at most, and steps of the search for one.
const MAX_RING_WAYS: usize = 24;
const MAX_RING_STEPS: usize = 2_000;
/// A closed way, or a closed ring of ways drawn one after the other, up to this long, with
/// roads joining it at three nodes or more, is taken for a roundabout and ridden the way
/// it is drawn. The import keeps no `junction` or
/// `oneway` tag, and a way's direction is all it has.
const RING_M: f64 = 300.0;
const MIN_ELEVATION_M: f64 = -500.0;
const MAX_ELEVATION_M: f64 = 9000.0;

/// `highway` values a bike may ride on. Not `service`: access roads to buildings, car
/// parks and yards, mostly dead ends that only add junction choices.
const CYCLABLE: &str = "primary|primary_link|secondary|secondary_link|tertiary|tertiary_link|\
unclassified|residential|living_street|track|cycleway|road";
/// `highway` values that are a cycle path with `bicycle=designated`: how Germany maps a shared
/// foot and cycle path (sign 240), most of the cycle paths around Oldenburg.
const DESIGNATED: &str = "path|footway";
/// `access` values that close a road, unless `bicycle` is one of `OPEN_BICYCLE`.
const CLOSED: &str = "private|no";
const OPEN_BICYCLE: &str = "yes|designated";

/// OpenStreetMap tags of a way.
pub type Tags = HashMap<String, String>;

/// Whether a bike may ride this way: a cyclable `highway` or a designated cycle path, not
/// `bicycle=no`, and not private or closed unless bikes are let in.
pub fn cyclable(tags: &Tags) -> bool {
    let tag = |key: &str| tags.get(key).map(String::as_str);
    let is = |key: &str, list: &str| tag(key).is_some_and(|v| list.split('|').any(|c| c == v));
    (is("highway", CYCLABLE) || is("highway", DESIGNATED) && tag("bicycle") == Some("designated"))
        && tag("bicycle") != Some("no")
        && (!is("access", CLOSED) || is("bicycle", OPEN_BICYCLE))
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Bounds {
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
}

impl Bounds {
    pub fn around(lat: f64, lng: f64, half_m: f64) -> Self {
        let (dlat, dlng) = (
            half_m / M_PER_DEG,
            half_m / (M_PER_DEG * lat.to_radians().cos()),
        );
        Self {
            south: (lat - dlat).max(-90.0),
            west: (lng - dlng).max(-180.0),
            north: (lat + dlat).min(90.0),
            east: (lng + dlng).min(180.0),
        }
    }

    fn contains(&self, (lat, lng): (f64, f64)) -> bool {
        (self.south..=self.north).contains(&lat) && (self.west..=self.east).contains(&lng)
    }

    /// Metres from a point inside to the nearest edge.
    fn inside_m(&self, (lat, lng): (f64, f64)) -> f64 {
        let x = (lng - self.west).min(self.east - lng) * M_PER_DEG * lat.to_radians().cos();
        let y = (lat - self.south).min(self.north - lat) * M_PER_DEG;
        x.min(y)
    }
}

const M_PER_DEG: f64 = 111_194.93;

/// The roads known so far: which nodes link to which, and the names on the way.
#[derive(Debug, Clone, Default)]
pub struct Graph {
    nodes: HashMap<NodeId, (f64, f64)>,
    links: HashMap<NodeId, Vec<(NodeId, String)>>,
    /// The roundabouts: each node's next node along the ring. Rings are one-way.
    ring: HashMap<NodeId, NodeId>,
    boxes: Vec<Bounds>,
}

#[derive(Deserialize)]
struct Answer {
    #[serde(default)]
    elements: Vec<Element>,
    remark: Option<String>,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Element {
    Node {
        id: NodeId,
        lat: f64,
        lon: f64,
    },
    Way {
        nodes: Vec<NodeId>,
        #[serde(default)]
        tags: Tags,
    },
    #[serde(other)]
    Other,
}

/// Reads an Overpass JSON answer for the box `bounds`: the road tests' fixtures, and a
/// way to check an extract against a hand-made answer.
pub fn parse_overpass(text: &str, bounds: Bounds) -> Result<Graph> {
    ensure!(
        text.len() <= MAX_BYTES,
        "the road data is larger than 32 MB"
    );
    let answer: Answer =
        serde_json::from_str(text).context("the road data is not an Overpass JSON answer")?;
    if let Some(remark) = answer.remark.filter(|r| r.contains("error")) {
        bail!(
            "the road data server reported: {}",
            remark.chars().take(200).collect::<String>()
        );
    }
    let mut nodes = HashMap::new();
    let mut ways = Vec::new();
    for element in answer.elements {
        match element {
            Element::Node { id, lat, lon } => {
                nodes.insert(id, (lat, lon));
            }
            Element::Way { nodes, tags } => ways.push((nodes, tags)),
            Element::Other => {}
        }
    }
    build(nodes, ways, vec![bounds])
}

/// The roads in `boxes` from OpenStreetMap nodes and ways, from Overpass or an
/// extract: only `cyclable` ways, every node of them present and on the globe.
pub fn build(
    nodes: HashMap<NodeId, (f64, f64)>,
    ways: Vec<(Vec<NodeId>, Tags)>,
    boxes: Vec<Bounds>,
) -> Result<Graph> {
    ensure!(
        nodes.len() <= MAX_NODES && ways.len() <= MAX_WAYS,
        "the road data has more than {MAX_WAYS} ways or {MAX_NODES} nodes"
    );
    for (id, (lat, lon)) in &nodes {
        ensure!(
            (-90.0..=90.0).contains(lat) && (-180.0..=180.0).contains(lon),
            "node {id} is outside the world"
        );
    }
    let mut graph = Graph {
        nodes,
        boxes,
        ..Graph::default()
    };
    let mut closed = Vec::new();
    let mut arcs = Vec::new();
    for (nodes, tags) in ways {
        if !cyclable(&tags) {
            continue;
        }
        let tag = |key: &str| tags.get(key).map(String::as_str);
        let name = tag("name").or(tag("ref")).or(tag("highway")).unwrap_or("");
        let name: String = name.chars().filter(|c| !c.is_control()).take(80).collect();
        for pair in nodes.windows(2) {
            for id in pair {
                ensure!(
                    graph.nodes.contains_key(id),
                    "a way refers to node {id}, which is missing"
                );
            }
            if pair[0] != pair[1] {
                graph.link(pair[0], pair[1], &name);
                graph.link(pair[1], pair[0], &name);
            }
        }
        let perimeter: f64 = nodes.windows(2).map(|p| graph.distance(p[0], p[1])).sum();
        if nodes.len() >= 4 && nodes[0] == nodes[nodes.len() - 1] && perimeter <= RING_M {
            closed.push(nodes);
        } else if nodes.len() >= 2 && nodes[0] != nodes[nodes.len() - 1] && perimeter <= RING_M {
            arcs.push(nodes);
        }
    }
    // A roundabout has roads joining it in at least three places; a closed way with fewer
    // is a loop road or a turning circle, ridden both ways.
    // shortcut: a ring cut by the edge of a box, some of its ways in the other box, is not
    // seen in either; boxes are 3 km wide and rings 100 m.
    closed.extend(graph.split_rings(&arcs));
    for nodes in closed {
        if graph.arms(&nodes) >= 3 {
            graph.ring.extend(nodes.windows(2).map(|p| (p[0], p[1])));
        }
    }
    Ok(graph)
}

/// Mapterhorn terrain tiles are this many pixels a side.
pub const TILE_PX: usize = 512;

/// The Web Mercator tile at `zoom` holding a point, and the point's place in it in pixels.
pub fn tile_at(lat: f64, lng: f64, zoom: u8) -> ((u32, u32), (f64, f64)) {
    let n = f64::from(1u32 << zoom);
    let lat = lat.clamp(-85.05, 85.05).to_radians();
    let x = ((lng + 180.0) / 360.0 * n).clamp(0.0, n - 1e-9);
    let y = ((1.0 - lat.tan().asinh() / std::f64::consts::PI) / 2.0 * n).clamp(0.0, n - 1e-9);
    let px = TILE_PX as f64;
    ((x as u32, y as u32), (x.fract() * px, y.fract() * px))
}

/// The height at `(x, y)` pixels in a Terrarium tile (`TILE_PX` square, `channels`
/// bytes a pixel, red first), between the four nearest pixel centres. `None` for a
/// bad tile or a height out of range.
pub fn terrarium_height(pixels: &[u8], channels: usize, (x, y): (f64, f64)) -> Option<f64> {
    if channels < 3 || pixels.len() != TILE_PX * TILE_PX * channels {
        return None;
    }
    let last = (TILE_PX - 1) as f64;
    let (x, y) = ((x - 0.5).clamp(0.0, last), (y - 0.5).clamp(0.0, last));
    let height = |col: usize, row: usize| {
        let p = &pixels[(row * TILE_PX + col) * channels..];
        f64::from(p[0]) * 256.0 + f64::from(p[1]) + f64::from(p[2]) / 256.0 - 32768.0
    };
    let (c0, r0) = (x.floor() as usize, y.floor() as usize);
    let (c1, r1) = ((c0 + 1).min(TILE_PX - 1), (r0 + 1).min(TILE_PX - 1));
    let (tx, ty) = (x - c0 as f64, y - r0 as f64);
    let top = height(c0, r0) * (1.0 - tx) + height(c1, r0) * tx;
    let bottom = height(c0, r1) * (1.0 - tx) + height(c1, r1) * tx;
    Some(top * (1.0 - ty) + bottom * ty).filter(|h| (MIN_ELEVATION_M..=MAX_ELEVATION_M).contains(h))
}

/// A piece of road between two nodes, whichever way it is ridden.
fn edge(a: NodeId, b: NodeId) -> (NodeId, NodeId) {
    (a.min(b), a.max(b))
}

/// One way out of a junction, as the card shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct WayOut {
    pub name: String,
    /// The turn, negative to the left. For the start: the compass bearing.
    pub angle_deg: f64,
    pub straightest: bool,
    pub turn_round: bool,
    /// A point on the way `PREVIEW_M` from the junction, or its next node if nearer: for
    /// the map to draw the way's start.
    pub first_lat: f64,
    pub first_lng: f64,
    #[serde(skip)]
    next: NodeId,
}

/// A stretch of road from one node to the next junction, dead end or unknown node.
#[derive(Debug, Clone)]
struct Stretch {
    nodes: Vec<NodeId>,
    length_m: f64,
}

impl Graph {
    /// Roads joining a closed run of nodes, drawn first node to first node again.
    fn arms(&self, nodes: &[NodeId]) -> usize {
        let joined = |n: &&NodeId| self.links.get(*n).is_some_and(|l| l.len() > 2);
        nodes[1..].iter().filter(joined).count()
    }

    /// The closed rings (first node again at the end) of `arcs`, ways drawn one after
    /// the other as the traffic goes round: up to `RING_M` in all, round, with roads
    /// joining at three nodes or more. A square block of streets is not round.
    fn split_rings(&self, arcs: &[Vec<NodeId>]) -> Vec<Vec<NodeId>> {
        let mut starting: HashMap<NodeId, Vec<usize>> = HashMap::new();
        for (i, arc) in arcs.iter().enumerate() {
            starting.entry(arc[0]).or_default().push(i);
        }
        let lengths: Vec<f64> = arcs
            .iter()
            .map(|a| a.windows(2).map(|p| self.distance(p[0], p[1])).sum())
            .collect();
        let mut rings: Vec<Vec<NodeId>> = Vec::new();
        let mut used = HashSet::new();
        for first in 0..arcs.len() {
            if used.contains(&first) {
                continue;
            }
            let (mut path, mut steps) = (vec![first], 0);
            if self.close_ring(arcs, &lengths, &starting, &mut path, &mut steps) {
                used.extend(path.iter().copied());
                let mut nodes = arcs[path[0]].clone();
                for &i in &path[1..] {
                    nodes.extend_from_slice(&arcs[i][1..]);
                }
                rings.push(nodes);
            }
        }
        rings
    }

    /// Extends `path` with arcs that start where it ends, until it comes back to its first
    /// node as a ring.
    fn close_ring(
        &self,
        arcs: &[Vec<NodeId>],
        lengths: &[f64],
        starting: &HashMap<NodeId, Vec<usize>>,
        path: &mut Vec<usize>,
        steps: &mut usize,
    ) -> bool {
        let end = arcs[path[path.len() - 1]][arcs[path[path.len() - 1]].len() - 1];
        if end == arcs[path[0]][0] {
            return self.is_ring(arcs, path);
        }
        let length: f64 = path.iter().map(|&i| lengths[i]).sum();
        if path.len() >= MAX_RING_WAYS || *steps >= MAX_RING_STEPS {
            return false;
        }
        for &next in starting.get(&end).into_iter().flatten() {
            if path.contains(&next) || length + lengths[next] > RING_M {
                continue;
            }
            *steps += 1;
            path.push(next);
            if self.close_ring(arcs, lengths, starting, path, steps) {
                return true;
            }
            path.pop();
        }
        false
    }

    fn is_ring(&self, arcs: &[Vec<NodeId>], path: &[usize]) -> bool {
        let mut nodes = arcs[path[0]].clone();
        for &i in &path[1..] {
            nodes.extend_from_slice(&arcs[i][1..]);
        }
        let (lat0, lng0) = self.at(nodes[0]);
        let scale = lat0.to_radians().cos();
        let xy: Vec<(f64, f64)> = nodes
            .iter()
            .map(|&n| {
                let (lat, lng) = self.at(n);
                ((lng - lng0) * scale * M_PER_DEG, (lat - lat0) * M_PER_DEG)
            })
            .collect();
        let area = xy
            .windows(2)
            .map(|p| p[0].0 * p[1].1 - p[1].0 * p[0].1)
            .sum::<f64>()
            / 2.0;
        let length: f64 = nodes.windows(2).map(|p| self.distance(p[0], p[1])).sum();
        let round = 4.0 * std::f64::consts::PI * area.abs() / (length * length) >= MIN_ROUND;
        length > 0.0 && round && self.arms(&nodes) >= 3
    }

    fn link(&mut self, from: NodeId, to: NodeId, name: &str) {
        let links = self.links.entry(from).or_default();
        if !links.iter().any(|(next, _)| *next == to) {
            links.push((to, name.to_string()));
        }
    }

    /// Adds another box of roads.
    pub fn merge(&mut self, other: Graph) {
        self.nodes.extend(other.nodes);
        self.ring.extend(other.ring);
        for (from, links) in other.links {
            for (to, name) in links {
                self.link(from, to, &name);
            }
        }
        self.boxes.extend(other.boxes);
    }

    /// Whether the roads around a point are known, at least 500 m from the edge.
    pub fn covers(&self, lat: f64, lng: f64) -> bool {
        let here = (lat, lng);
        self.boxes
            .iter()
            .any(|b| b.contains(here) && b.inside_m(here) >= 500.0)
    }

    fn at(&self, node: NodeId) -> (f64, f64) {
        self.nodes[&node]
    }

    /// The start of the way from `node` to `next`, as the map draws it.
    fn first(&self, node: NodeId, next: NodeId) -> (f64, f64) {
        first_point(self.at(node), self.at(next))
    }

    /// Inside a fetched box, so every road through it is known.
    fn known(&self, node: NodeId) -> bool {
        let here = self.at(node);
        self.boxes.iter().any(|b| b.contains(here))
    }

    fn distance(&self, a: NodeId, b: NodeId) -> f64 {
        let ((lat1, lng1), (lat2, lng2)) = (self.at(a), self.at(b));
        haversine_m(lat1, lng1, lat2, lng2)
    }

    /// Whether a move would go against the ring it is on.
    fn against_ring(&self, from: NodeId, to: NodeId) -> bool {
        self.ring.get(&to) == Some(&from)
    }

    fn forward(&self, node: NodeId, before: NodeId) -> Vec<&(NodeId, String)> {
        let links = self.links.get(&node).map_or(&[][..], Vec::as_slice);
        let ahead = |next: &NodeId| *next != before && !self.against_ring(node, *next);
        links.iter().filter(|(next, _)| ahead(next)).collect()
    }

    /// The ways out of `node` when coming from `before`, left to right, the
    /// straightest marked. A dead end offers only the way back.
    pub fn ways_out(&self, node: NodeId, before: NodeId) -> Vec<WayOut> {
        let heading = bearing(self.at(before), self.at(node));
        let forward = self.forward(node, before);
        let mut ways: Vec<WayOut> = if forward.is_empty() {
            let back = self.links.get(&node).into_iter().flatten();
            let back = back.filter(|(next, _)| *next == before);
            back.map(|(next, name)| WayOut {
                name: name.clone(),
                angle_deg: 180.0,
                straightest: true,
                turn_round: true,
                first_lat: self.first(node, *next).0,
                first_lng: self.first(node, *next).1,
                next: *next,
            })
            .collect()
        } else {
            forward
                .into_iter()
                .map(|(next, name)| WayOut {
                    name: name.clone(),
                    angle_deg: turn(heading, bearing(self.at(node), self.at(*next))),
                    straightest: false,
                    turn_round: false,
                    first_lat: self.first(node, *next).0,
                    first_lng: self.first(node, *next).1,
                    next: *next,
                })
                .collect()
        };
        ways.sort_by(|a, b| a.angle_deg.total_cmp(&b.angle_deg));
        if let Some(best) = ways
            .iter_mut()
            .min_by(|a, b| a.angle_deg.abs().total_cmp(&b.angle_deg.abs()))
        {
            best.straightest = true;
        }
        ways
    }

    /// From `from` towards `to`, on through nodes with one way on, until a junction,
    /// a dead end, a node outside the known boxes, or `STRETCH_M`.
    fn follow(&self, from: NodeId, to: NodeId) -> Stretch {
        let mut nodes = vec![from, to];
        let mut length_m = self.distance(from, to);
        while length_m < STRETCH_M && nodes.len() < 100_000 {
            let (before, here) = (nodes[nodes.len() - 2], nodes[nodes.len() - 1]);
            if !self.known(here) {
                break;
            }
            let [(next, _)] = self.forward(here, before)[..] else {
                break;
            };
            length_m += self.distance(here, *next);
            nodes.push(*next);
        }
        Stretch { nodes, length_m }
    }

    /// Points along `nodes`, at most `HEIGHT_SPACING_M` apart: the ones that get an elevation.
    fn dense(&self, start: Option<(f64, f64)>, nodes: &[NodeId]) -> Vec<(f64, f64)> {
        let corners: Vec<(f64, f64)> = start
            .into_iter()
            .chain(
                nodes
                    .iter()
                    .skip(usize::from(start.is_some()))
                    .map(|&n| self.at(n)),
            )
            .collect();
        let mut points = vec![corners[0]];
        for pair in corners.windows(2) {
            let ((lat1, lng1), (lat2, lng2)) = (pair[0], pair[1]);
            let steps = (haversine_m(lat1, lng1, lat2, lng2) / HEIGHT_SPACING_M)
                .ceil()
                .max(1.0);
            for k in 1..=steps as usize {
                let t = k as f64 / steps;
                points.push((lat1 + (lat2 - lat1) * t, lng1 + (lng2 - lng1) * t));
            }
        }
        points
    }

    /// The nearest point on a road, and the road's two nodes there.
    fn snap(&self, lat: f64, lng: f64) -> Option<((f64, f64), NodeId, NodeId)> {
        let scale = lat.to_radians().cos();
        let local = |(la, ln): (f64, f64)| ((ln - lng) * scale * M_PER_DEG, (la - lat) * M_PER_DEG);
        let mut best: Option<(f64, (f64, f64), NodeId, NodeId)> = None;
        for (&a, links) in &self.links {
            for &(b, _) in links {
                if a > b {
                    continue;
                }
                let ((ax, ay), (bx, by)) = (local(self.at(a)), local(self.at(b)));
                let (dx, dy) = (bx - ax, by - ay);
                // Distinct OSM nodes can coincide. A NaN projection would prevent
                // all further candidates from winning the nearest-road search.
                if dx == 0.0 && dy == 0.0 {
                    continue;
                }
                let t = (-(ax * dx + ay * dy) / (dx * dx + dy * dy)).clamp(0.0, 1.0);
                let (x, y) = (ax + dx * t, ay + dy * t);
                let off = x.hypot(y);
                if best.is_none_or(|(d, _, x, y)| (off, a, b) < (d, x, y)) {
                    let point = (lat + y / M_PER_DEG, lng + x / (scale * M_PER_DEG));
                    best = Some((off, point, a, b));
                }
            }
        }
        best.filter(|(d, ..)| *d <= SNAP_M)
            .map(|(_, point, a, b)| (point, a, b))
    }

    /// Where a click lands on a road, and the ways along it as compass bearings.
    pub fn start_options(&self, lat: f64, lng: f64) -> Result<((f64, f64), Vec<WayOut>)> {
        let (point, a, b) = self
            .snap(lat, lng)
            .context("no road to ride on within 300 m of that point")?;
        let ways = [b, a]
            .into_iter()
            .filter(|&n| self.at(n) != point)
            .filter(|&n| !self.against_ring(if n == b { a } else { b }, n))
            .map(|next| {
                let name = self.links[&a].iter().find(|(n, _)| *n == b);
                WayOut {
                    name: name.map(|(_, n)| n.clone()).unwrap_or_default(),
                    angle_deg: bearing(point, self.at(next)),
                    straightest: false,
                    turn_round: false,
                    first_lat: first_point(point, self.at(next)).0,
                    first_lng: first_point(point, self.at(next)).1,
                    next,
                }
            });
        Ok((point, ways.collect()))
    }
}

/// The point `PREVIEW_M` from `from` towards `to`, or `to` if that is nearer.
fn first_point(from: (f64, f64), to: (f64, f64)) -> (f64, f64) {
    let d = haversine_m(from.0, from.1, to.0, to.1);
    let f = if d > PREVIEW_M { PREVIEW_M / d } else { 1.0 };
    (from.0 + (to.0 - from.0) * f, from.1 + (to.1 - from.1) * f)
}

/// Compass bearing in degrees.
fn bearing((lat1, lng1): (f64, f64), (lat2, lng2): (f64, f64)) -> f64 {
    let x = (lng2 - lng1) * lat1.to_radians().cos();
    x.atan2(lat2 - lat1).to_degrees()
}

/// From one bearing to the next, -180 to 180, negative to the left.
fn turn(from: f64, to: f64) -> f64 {
    let mut angle = (to - from) % 360.0;
    if angle > 180.0 {
        angle -= 360.0;
    } else if angle <= -180.0 {
        angle += 360.0;
    }
    angle
}

/// A junction on the planned path, as the card shows it.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct Junction {
    pub node: NodeId,
    pub lat: f64,
    pub lng: f64,
    /// From the rider.
    pub distance_m: f64,
    pub ways: Vec<WayOut>,
    pub chosen: usize,
    /// Chosen by the rider, not the straightest by default.
    pub queued: bool,
    /// Final: the route already goes on along the chosen way.
    pub locked: bool,
}

/// What a free ride wants fetched.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Needs {
    /// A box of roads around the end of the planned path.
    pub roads: Option<Bounds>,
    /// Points of road stretches that have no elevation yet.
    pub heights: Vec<(Key, Vec<(f64, f64)>)>,
}

/// The free ride's road: the route grows along it as the rider's choices become final.
#[derive(Debug, Clone)]
pub struct FreeRoad {
    graph: Graph,
    /// The route ends at `end`, reached from `before`.
    end: NodeId,
    before: NodeId,
    /// Choices for junctions not yet final: (junction, index of the way out).
    queue: Vec<(NodeId, usize)>,
    /// How often the ride went along each piece of road, in either direction, by the two
    /// nodes of it (lower first): the default way is the least ridden.
    ridden: HashMap<(NodeId, NodeId), u32>,
    /// Elevation of stretches, once answered: empty for a stretch that has none.
    heights: HashMap<Key, Vec<f64>>,
    /// Final junctions the rider has not reached, with their distance on the route.
    passed: Vec<(f64, Junction)>,
}

/// One step along the planned path.
struct Planned {
    node: NodeId,
    /// Distance on the route.
    at_m: f64,
    ways: Vec<WayOut>,
    chosen: usize,
    queued: bool,
}

impl FreeRoad {
    /// Starts at the road point nearest to the click, along way `toward` of
    /// `start_options`. Returns the road and the points of its first stretch, which
    /// need elevations before `first_route`. Junctions in the first 150 m take the
    /// straightest way.
    pub fn start(
        graph: Graph,
        lat: f64,
        lng: f64,
        toward: usize,
    ) -> Result<(Self, Vec<(f64, f64)>)> {
        let (point, ways) = graph.start_options(lat, lng)?;
        let way = ways.get(toward).context("no such way along the road")?;
        let (_, a, b) = graph.snap(lat, lng).context("no road")?;
        let from = if way.next == b { a } else { b };
        let stretch = graph.follow(from, way.next);
        let mut points = graph.dense(Some(point), &stretch.nodes);
        let last = stretch.nodes.len() - 1;
        let mut road = Self {
            end: stretch.nodes[last],
            before: stretch.nodes[last - 1],
            graph,
            queue: Vec::new(),
            ridden: HashMap::new(),
            heights: HashMap::new(),
            passed: Vec::new(),
        };
        road.ride(&stretch);
        // The first stretch starts at the click, not at `from`.
        let first = road.graph.at(way.next);
        let mut length_m = stretch.length_m - road.graph.distance(from, way.next)
            + haversine_m(point.0, point.1, first.0, first.1);
        // Bounded: each step is a whole stretch, except where it cannot go on.
        for _ in 0..100 {
            if length_m >= START_M || !road.graph.known(road.end) {
                break;
            }
            let ways = road.graph.ways_out(road.end, road.before);
            if ways.is_empty() {
                break;
            }
            let next = &ways[road.default_way(road.end, &ways)];
            let stretch = road.graph.follow(road.end, next.next);
            road.ride(&stretch);
            points.extend(road.graph.dense(None, &stretch.nodes).into_iter().skip(1));
            length_m += stretch.length_m;
            road.move_to(&stretch);
        }
        ensure!(
            length_m >= MIN_LENGTH_M,
            "this road is too short to ride: pick a longer one"
        );
        Ok((road, points))
    }

    /// The way taken at `node` without a choice: the one along the least ridden road, the
    /// straightest of those. A dead end offers only turning round; a loop is ridden once
    /// and left by a road not ridden yet.
    fn default_way(&self, node: NodeId, ways: &[WayOut]) -> usize {
        let times = |w: &WayOut| self.ridden.get(&edge(node, w.next)).copied().unwrap_or(0);
        let best = ways.iter().enumerate().min_by(|(_, a), (_, b)| {
            let (angle_a, angle_b) = (a.angle_deg.abs(), b.angle_deg.abs());
            times(a).cmp(&times(b)).then(angle_a.total_cmp(&angle_b))
        });
        best.map_or(0, |(i, _)| i)
    }

    /// Counts the pieces of road of a stretch as ridden.
    fn ride(&mut self, stretch: &Stretch) {
        for pair in stretch.nodes.windows(2) {
            *self.ridden.entry(edge(pair[0], pair[1])).or_default() += 1;
        }
    }

    fn move_to(&mut self, stretch: &Stretch) {
        let n = stretch.nodes.len();
        (self.before, self.end) = (stretch.nodes[n - 2], stretch.nodes[n - 1]);
    }

    /// The first route from the points of `start` and their elevations; flat
    /// without them.
    pub fn first_route(points: &[(f64, f64)], heights: Option<&[f64]>) -> Result<Route> {
        let flat = vec![0.0; points.len()];
        let heights = heights.filter(|h| h.len() == points.len()).unwrap_or(&flat);
        let raw: Vec<_> = points
            .iter()
            .zip(heights)
            .map(|(&(lat, lng), &e)| (lat, lng, e))
            .collect();
        crate::route::process(&raw)
    }

    pub fn add_roads(&mut self, graph: Graph) {
        self.graph.merge(graph);
    }

    /// Used for a stretch only if it has as many heights as the stretch has points, which
    /// it may not any more when the roads known grew; an empty answer is a stretch that
    /// has none. An answer replaces an older one.
    pub fn add_heights(&mut self, key: Key, heights: Vec<f64>) {
        self.heights.insert(key, heights);
    }

    /// The planned path from the end of the route: queued choices, else the
    /// straightest way, up to `AHEAD_M` past the rider (or the first junction, if none is
    /// nearer) or `MAX_ROWS` junctions. It
    /// ends where it comes back to a node, so a node is on it once and a choice is
    /// for one visit. Also returns where it ends, and the node before that.
    fn plan(&self, route_m: f64, rider_m: f64) -> (Vec<Planned>, NodeId, NodeId) {
        let (mut node, mut before, mut at_m) = (self.end, self.before, route_m);
        let mut steps = Vec::new();
        let rows = |steps: &Vec<Planned>| {
            steps
                .iter()
                .filter(|s| s.ways.len() > 1 || s.ways[0].turn_round)
                .count()
        };
        for _ in 0..50 {
            // Past `AHEAD_M` only to the first row, so a dead end far off is offered at once.
            let far = at_m - rider_m > AHEAD_M && rows(&steps) > 0;
            if rows(&steps) >= MAX_ROWS || far || !self.graph.known(node) {
                break;
            }
            let ways = self.graph.ways_out(node, before);
            if ways.is_empty() || steps.iter().any(|s| s.node == node) {
                break;
            }
            let queued = self.queue.iter().find(|(j, _)| *j == node).map(|&(_, w)| w);
            let chosen = queued
                .filter(|&w| w < ways.len())
                .unwrap_or_else(|| self.default_way(node, &ways));
            let stretch = self.graph.follow(node, ways[chosen].next);
            steps.push(Planned {
                node,
                at_m,
                ways,
                chosen,
                queued: queued.is_some(),
            });
            at_m += stretch.length_m;
            let n = stretch.nodes.len();
            (before, node) = (stretch.nodes[n - 2], stretch.nodes[n - 1]);
        }
        (steps, node, before)
    }

    /// The card: final junctions still ahead, then the planned ones.
    pub fn junctions(&self, route_m: f64, rider_m: f64) -> Vec<Junction> {
        let passed = self.passed.iter().filter(|(at, _)| *at > rider_m);
        let passed = passed.map(|(at, j)| Junction {
            distance_m: at - rider_m,
            ..j.clone()
        });
        let planned = self.plan(route_m, rider_m).0.into_iter();
        let planned = planned
            .filter(|s| s.ways.len() > 1 || s.ways[0].turn_round)
            .map(|s| Junction {
                node: s.node,
                lat: self.graph.at(s.node).0,
                lng: self.graph.at(s.node).1,
                distance_m: s.at_m - rider_m,
                locked: s.at_m - rider_m <= FINAL_M,
                ways: s.ways,
                chosen: s.chosen,
                queued: s.queued,
            });
        passed.chain(planned).take(MAX_ROWS).collect()
    }

    /// The rider chooses way `way` at `junction`. Ignored for a junction that is
    /// final or not listed, or a bad index. A different way drops the choices
    /// queued for the junctions after it.
    pub fn choose(&mut self, junction: NodeId, way: usize, route_m: f64, rider_m: f64) {
        let rows = self.junctions(route_m, rider_m);
        let Some(index) = rows.iter().position(|j| j.node == junction && !j.locked) else {
            return;
        };
        if way >= rows[index].ways.len() {
            return;
        }
        if rows[index].chosen != way {
            let later: HashSet<NodeId> = rows[index + 1..].iter().map(|j| j.node).collect();
            self.queue.retain(|(j, _)| !later.contains(j));
        }
        self.queue.retain(|(j, _)| *j != junction);
        self.queue.push((junction, way));
    }

    /// Grows the route along the chosen ways while the rider is within `FINAL_M`
    /// of its end; a junction closer than that to the one before becomes final with
    /// it. A stretch whose elevation has not come yet waits until the rider is `WAIT_M`
    /// from the end, then is ridden flat; one without elevation is flat. Returns whether
    /// it grew.
    pub fn grow(&mut self, route: &mut Route, rider_m: f64) -> bool {
        let mut grown = false;
        let mut close = false;
        self.passed.retain(|(at, _)| *at > rider_m);
        for _ in 0..100 {
            let route_m = route.length_m();
            if route_m - rider_m > FINAL_M && !close {
                break;
            }
            let (steps, ..) = self.plan(route_m, rider_m);
            let Some(step) = steps.into_iter().next() else {
                break;
            };
            let taken = step.ways[step.chosen].next;
            let stretch = self.graph.follow(step.node, taken);
            let points = self.graph.dense(None, &stretch.nodes);
            let base = route.last_raw().2;
            let key = (stretch.nodes[0], stretch.nodes[1]);
            if !self.has_heights(key, points.len()) && route_m - rider_m > WAIT_M {
                break;
            }
            // Each stretch starts at the height the route ends at, so a stretch that
            // was ridden flat leaves no step behind it.
            let heights: Vec<f64> = match self.heights.get(&key) {
                Some(h) if h.len() == points.len() => h.iter().map(|e| e - h[0] + base).collect(),
                _ => vec![base; points.len()],
            };
            let raw: Vec<_> = points
                .iter()
                .zip(heights)
                .map(|(&(lat, lng), e)| (lat, lng, e.clamp(MIN_ELEVATION_M, MAX_ELEVATION_M)))
                .collect();
            if route.extend(&raw).is_err() {
                break;
            }
            if step.ways.len() > 1 || step.ways[0].turn_round {
                self.passed.push((
                    route_m,
                    Junction {
                        node: step.node,
                        lat: self.graph.at(step.node).0,
                        lng: self.graph.at(step.node).1,
                        distance_m: 0.0,
                        locked: true,
                        ways: step.ways,
                        chosen: step.chosen,
                        queued: step.queued,
                    },
                ));
            }
            self.queue.retain(|(j, _)| *j != step.node);
            self.ride(&stretch);
            self.move_to(&stretch);
            // Not along a ring: its exits stay open, a lap on too.
            close = stretch.length_m < FINAL_M && !self.graph.ring.contains_key(&self.end);
            grown = true;
        }
        grown
    }

    /// Whether `key` has been answered for a stretch of `points`: with heights that fit,
    /// or with none to be had.
    fn has_heights(&self, key: Key, points: usize) -> bool {
        let answer = self.heights.get(&key);
        answer.is_some_and(|h| h.is_empty() || h.len() == points)
    }

    /// Roads around the end of the planned path when it nears the known edge, and
    /// elevation for every way out of every junction on it.
    pub fn needs(&self, route_m: f64, rider_m: f64) -> Needs {
        let (steps, last, before) = self.plan(route_m, rider_m);
        let here = self.graph.at(last);
        let near_edge = !self
            .graph
            .boxes
            .iter()
            .any(|b| b.inside_m(here) >= EDGE_M && b.contains(here));
        let mut heights = Vec::new();
        // The planned path ends where it comes back to a node. The ways out of it, the other
        // way round, are ridden next: asked for now, not when the rider is already there.
        let known = self.graph.known(last);
        let back = if known {
            self.graph.ways_out(last, before)
        } else {
            Vec::new()
        };
        let ways = steps
            .iter()
            .flat_map(|s| s.ways.iter().map(|w| (s.node, w)));
        for (node, way) in ways.chain(back.iter().map(|w| (last, w))) {
            let key = (node, way.next);
            if !heights.iter().any(|(k, _)| *k == key) {
                let stretch = self.graph.follow(node, way.next);
                let points = self.graph.dense(None, &stretch.nodes);
                if !self.has_heights(key, points.len()) {
                    heights.push((key, points));
                }
            }
        }
        Needs {
            roads: near_edge.then(|| Bounds::around(here.0, here.1, BOX_HALF_M)),
            heights,
        }
    }

    /// Whether the roads around the end of the route are known.
    pub fn known_ahead(&self) -> bool {
        self.graph.known(self.end)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const GRID: &str = include_str!("../testdata/overpass-grid.json");

    /// Metres east and north of 47 N 8 E, as in the grid's file.
    fn at(east: f64, north: f64) -> (f64, f64) {
        (
            47.0 + north / M_PER_DEG,
            8.0 + east / (M_PER_DEG * 47f64.to_radians().cos()),
        )
    }

    pub(crate) fn grid() -> Graph {
        let (lat, lng) = at(0.0, 0.0);
        parse_overpass(GRID, Bounds::around(lat, lng, 1000.0)).unwrap()
    }

    fn names(ways: &[WayOut]) -> Vec<(&str, i64, bool)> {
        ways.iter()
            .map(|w| (w.name.as_str(), w.angle_deg.round() as i64, w.straightest))
            .collect()
    }

    #[test]
    fn a_crossroads_gives_three_ways_out_left_to_right() {
        let graph = grid();
        // Coming north from node 2 to the crossroads at node 3.
        assert_eq!(
            names(&graph.ways_out(3, 2)),
            [
                ("Querweg", -90, false),
                ("Hauptstrasse", 0, true),
                ("Querweg", 88, false)
            ]
        );
        // The footway is not cyclable; neither is a track with bicycle=no.
        assert_eq!(graph.ways_out(5, 7).len(), 1);
        // A way that only continues another one is no junction.
        assert_eq!(graph.forward(9, 1).len(), 1);
    }

    #[test]
    fn service_roads_and_closed_roads_are_left_out() {
        let graph = grid();
        // A service spur at node 3, a driveway at node 4 and a private road at node 6
        // add no ways out.
        assert_eq!(graph.ways_out(3, 2).len(), 3);
        assert_eq!(graph.ways_out(4, 3).len(), 2);
        assert_eq!(graph.ways_out(6, 4).len(), 2);
        assert!(!graph.links.contains_key(&52));
        assert!(!graph.links.contains_key(&50) && !graph.links.contains_key(&51));
        let tags = |pairs: &[(&str, &str)]| -> Tags {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert!(cyclable(&tags(&[("highway", "residential")])));
        for kind in ["", "alley", "driveway", "parking_aisle", "drive-through"] {
            let mut service = tags(&[("highway", "service")]);
            if !kind.is_empty() {
                service.insert("service".into(), kind.into());
            }
            assert!(!cyclable(&service), "service {kind:?}");
            assert!(!cyclable(&{
                let mut open = service.clone();
                open.insert("bicycle".into(), "designated".into());
                open
            }));
        }
        assert!(!cyclable(&tags(&[("highway", "track"), ("access", "no")])));
        assert!(cyclable(&tags(&[
            ("highway", "track"),
            ("access", "private"),
            ("bicycle", "designated")
        ])));
        assert!(!cyclable(&tags(&[("highway", "footway")])));
    }

    #[test]
    fn a_dead_end_offers_only_turning_round() {
        let ways = grid().ways_out(20, 2);
        assert_eq!(ways.len(), 1);
        assert!(ways[0].turn_round && ways[0].straightest && ways[0].next == 2);
        assert_eq!(ways[0].name, "residential");
    }

    #[test]
    fn a_stretch_runs_to_the_next_junction_or_the_known_edge() {
        let graph = grid();
        // Through node 9, which only joins two ways, to the junction at 2.
        assert_eq!(graph.follow(1, 9).nodes, [1, 9, 2]);
        // Node 8 is outside the box: the road beyond it is unknown.
        assert_eq!(graph.follow(7, 5).nodes, [7, 5, 8]);
        let points = graph.dense(None, &[1, 9, 2]);
        assert!(
            points
                .windows(2)
                .all(|w| haversine_m(w[0].0, w[0].1, w[1].0, w[1].1) <= 30.0)
        );
        let (first, last) = (points[0], points[points.len() - 1]);
        assert!((haversine_m(first.0, first.1, last.0, last.1) - 300.0).abs() < 0.5);
    }

    #[test]
    fn a_click_snaps_to_the_nearest_road() {
        let graph = grid();
        let (lat, lng) = at(40.0, -100.0);
        let (point, ways) = graph.start_options(lat, lng).unwrap();
        let (east, north) = at(0.0, -100.0);
        assert!(haversine_m(point.0, point.1, east, north) < 0.5);
        let bearings: Vec<i64> = ways.iter().map(|w| w.angle_deg.round() as i64).collect();
        assert_eq!(bearings, [0, 180]);
        let (lat, lng) = at(-800.0, -800.0);
        assert!(graph.start_options(lat, lng).is_err());
    }

    #[test]
    fn bad_or_oversized_answers_are_clear_errors() {
        let bounds = Bounds::around(47.0, 8.0, 1000.0);
        let error = |text: &str| format!("{:#}", parse_overpass(text, bounds).unwrap_err());
        // A real answer from a server that was down, sent with status 200.
        let down = "<!doctype html><html><title>Service unavailable</title></html>";
        assert!(error(down).contains("not an Overpass JSON answer"));
        assert!(
            error(r#"{"elements":[],"remark":"runtime error: Query timed out"}"#)
                .contains("timed out")
        );
        assert!(
            error(r#"{"elements":[{"type":"node","id":1,"lat":91,"lon":0}]}"#).contains("outside")
        );
        let missing =
            r#"{"elements":[{"type":"way","id":1,"nodes":[1,2],"tags":{"highway":"track"}}]}"#;
        assert!(error(missing).contains("missing"));
        let huge = format!("{{\"elements\":[]{}}}", " ".repeat(MAX_BYTES));
        assert!(error(&huge).contains("larger"));
        let many: Vec<String> = (0..=MAX_WAYS)
            .map(|i| format!(r#"{{"type":"way","id":{i},"nodes":[]}}"#))
            .collect();
        assert!(error(&format!("{{\"elements\":[{}]}}", many.join(","))).contains("more than"));
    }

    #[test]
    fn terrarium_heights_are_read_between_pixel_centres() {
        // Säntis, 2502 m, in zoom 15 tile 17234/11492 (the fixture fetch.rs reads).
        let ((x, y), (px, py)) = tile_at(47.24936, 9.34333, 15);
        assert_eq!((x, y), (17234, 11492));
        assert!((px - 230.7).abs() < 0.1 && (py - 3.2).abs() < 0.1);
        // A tile rising 1 m a pixel to the east, from 100 m: 256 * 128 + 100 = 32868.
        let mut pixels = vec![0u8; TILE_PX * TILE_PX * 3];
        for (i, p) in pixels.chunks_mut(3).enumerate() {
            let h = 32868 + i % TILE_PX;
            (p[0], p[1]) = ((h / 256) as u8, (h % 256) as u8);
        }
        assert_eq!(terrarium_height(&pixels, 3, (10.5, 7.0)), Some(110.0));
        assert_eq!(terrarium_height(&pixels, 3, (11.0, 7.0)), Some(110.5));
        assert_eq!(terrarium_height(&pixels, 3, (0.0, 0.0)), Some(100.0));
        assert_eq!(terrarium_height(&pixels, 3, (512.0, 512.0)), Some(611.0));
        assert_eq!(terrarium_height(&pixels[3..], 3, (1.0, 1.0)), None);
        // All zero is -32768 m: out of range.
        assert_eq!(
            terrarium_height(&vec![0; TILE_PX * TILE_PX * 4], 4, (1.0, 1.0)),
            None
        );
    }

    /// A free ride from 100 m south of the crossroads, heading north. Flat: no elevation.
    fn start() -> (FreeRoad, Route) {
        start_at(10.0, -100.0)
    }

    fn start_at(east: f64, north: f64) -> (FreeRoad, Route) {
        let (lat, lng) = at(east, north);
        let (road, points) = FreeRoad::start(grid(), lat, lng, 0).unwrap();
        (road, FreeRoad::first_route(&points, None).unwrap())
    }

    /// Rides in 5 m steps, growing the route as a ride does. Elevation is asked for and
    /// answered at once, with none: the roads are flat.
    fn ride(road: &mut FreeRoad, route: &mut Route, from_m: f64, to_m: f64) {
        ride_with(road, route, from_m, to_m, |_| Some(vec![]));
    }

    /// As `ride`, with `answer` giving the heights of a stretch from its points, or none
    /// for one that has not come yet.
    fn ride_with(
        road: &mut FreeRoad,
        route: &mut Route,
        from_m: f64,
        to_m: f64,
        answer: impl Fn(&[(f64, f64)]) -> Option<Vec<f64>>,
    ) {
        let mut d = from_m;
        while d <= to_m {
            for (key, points) in road.needs(route.length_m(), d).heights {
                if let Some(heights) = answer(&points) {
                    road.add_heights(key, heights);
                }
            }
            road.grow(route, d);
            d += 5.0;
        }
    }

    /// Metres east and north of the route's end.
    fn end(route: &Route) -> (i64, i64) {
        let (lat, lng, _) = route.last_raw();
        let east = (lng - 8.0) * M_PER_DEG * 47f64.to_radians().cos();
        (
            (east.round()) as i64,
            ((lat - 47.0) * M_PER_DEG).round() as i64,
        )
    }

    fn rows(road: &FreeRoad, route: &Route, rider_m: f64) -> Vec<(NodeId, usize, bool, bool)> {
        let rows = road.junctions(route.length_m(), rider_m);
        rows.iter()
            .map(|j| (j.node, j.chosen, j.queued, j.locked))
            .collect()
    }

    #[test]
    fn the_start_takes_the_straightest_way_to_the_first_junction() {
        let (road, route) = start();
        // Straight over the crossroads, which is in the first 150 m, to node 4.
        assert!(
            (route.length_m() - 400.0).abs() < 1.0,
            "{}",
            route.length_m()
        );
        assert_eq!(end(&route), (0, 300));
        // Three junctions 20 m apart, then the edge of the known roads.
        assert_eq!(
            rows(&road, &route, 0.0),
            [
                (4, 1, false, false),
                (6, 0, false, false),
                (7, 1, false, false)
            ]
        );
    }

    #[test]
    fn choices_queued_through_close_junctions_are_ridden_in_order() {
        let (mut road, mut route) = start();
        let length = route.length_m();
        // Straight on at 4 and 6, chosen explicitly, then left at 7, in any order.
        road.choose(7, 0, length, 0.0);
        road.choose(4, 1, length, 0.0);
        road.choose(6, 0, length, 0.0);
        assert_eq!(
            rows(&road, &route, 0.0),
            [
                (4, 1, true, false),
                (6, 0, true, false),
                (7, 0, true, false),
                (32, 0, false, false)
            ]
        );
        ride(&mut road, &mut route, 0.0, 380.0);
        // All three became final together, and the route turned left at 7.
        assert_eq!(
            rows(&road, &route, 380.0),
            [
                (4, 1, true, true),
                (6, 0, true, true),
                (7, 0, true, true),
                (32, 0, false, false)
            ]
        );
        // The Bergweg is a dead end: turning round is all it offers.
        assert!(road.junctions(route.length_m(), 380.0)[3].ways[0].turn_round);
        assert_eq!(end(&route), (-200, 380));
        assert!(road.queue.is_empty());
    }

    #[test]
    fn a_junction_reached_without_a_choice_takes_the_straightest_way() {
        let (mut road, mut route) = start();
        ride(&mut road, &mut route, 0.0, 600.0);
        // Straight on at 4, 6 and 7, then the road ends where nothing is known.
        assert_eq!(end(&route), (0, 1500));
        let length = route.length_m();
        ride(&mut road, &mut route, 600.0, length + 100.0);
        assert_eq!(route.length_m(), length);
        assert!(!road.known_ahead());
        // It asks for roads around there.
        let wanted = road.needs(length, length).roads.unwrap();
        assert!(wanted.contains(at(0.0, 1500.0)) && wanted.contains(at(0.0, 2800.0)));
    }

    #[test]
    fn a_way_carries_the_start_of_its_road_for_the_map() {
        let graph = grid();
        let from = |j: NodeId, b: NodeId| graph.ways_out(j, b);
        // North from the crossroads: a long road, cut at 40 m, straight north.
        let way = from(3, 2).into_iter().find(|w| w.angle_deg == 0.0).unwrap();
        let (lat, lng) = graph.at(3);
        let d = haversine_m(lat, lng, way.first_lat, way.first_lng);
        assert!((d - 40.0).abs() < 0.5, "{d}");
        assert!((way.first_lng - lng).abs() < 1e-6 && way.first_lat > lat);
        // Nodes 20 m apart: the way ends at the next node.
        let way = from(4, 3).into_iter().find(|w| w.straightest).unwrap();
        let next = graph.at(way.next);
        assert_eq!((way.first_lat, way.first_lng), next);
        assert!(haversine_m(graph.at(4).0, graph.at(4).1, next.0, next.1) < 40.0);
    }

    #[test]
    fn a_junction_carries_the_position_of_its_node() {
        let (mut road, mut route) = start();
        let near = |j: &Junction, (lat, lng): (f64, f64)| {
            assert!(
                (j.lat - lat).abs() < 1e-5 && (j.lng - lng).abs() < 1e-5,
                "{j:?}"
            );
        };
        // Planned: node 4 is 300 m north of the grid's origin.
        let rows = road.junctions(route.length_m(), 0.0);
        near(&rows[0], at(0.0, 300.0));
        // Final and not yet reached: the same position, kept in the passed list.
        ride(&mut road, &mut route, 0.0, 380.0);
        let rows = road.junctions(route.length_m(), 380.0);
        let locked = rows.iter().find(|j| j.node == 4 || j.locked).unwrap();
        near(locked, at(0.0, 300.0));
    }

    #[test]
    fn a_choice_for_a_final_junction_is_ignored_and_the_next_one_taken() {
        // From the south: junction 2 (a side road) after 250 m, the crossroads 200 m on.
        let (mut road, mut route) = start_at(0.0, -450.0);
        assert_eq!(end(&route), (0, -200));
        ride(&mut road, &mut route, 0.0, 225.0);
        let length = route.length_m();
        road.choose(2, 1, length, 225.0);
        road.choose(3, 2, length, 225.0);
        road.choose(3, 9, length, 225.0);
        road.choose(99, 0, length, 225.0);
        assert_eq!(road.queue, [(3, 2)]);
        ride(&mut road, &mut route, 225.0, 430.0);
        // Straight on at 2, then right onto the Querweg at the crossroads.
        assert_eq!(end(&route), (300, 10));
    }

    #[test]
    fn changing_a_junction_drops_the_choices_after_it() {
        let (mut road, route) = start();
        let length = route.length_m();
        road.choose(6, 1, length, 0.0);
        road.choose(4, 1, length, 0.0);
        assert_eq!(road.queue, [(6, 1), (4, 1)]);
        // The same way again keeps them; another one drops them.
        road.choose(4, 0, length, 0.0);
        assert_eq!(road.queue, [(4, 0)]);
        road.choose(4, 1, length, 0.0);
        assert_eq!(
            rows(&road, &route, 0.0),
            [
                (4, 1, true, false),
                (6, 0, false, false),
                (7, 1, false, false)
            ]
        );
    }

    #[test]
    fn a_stretch_without_elevation_rides_flat() {
        let (mut road, mut route) = start();
        let needs = road.needs(route.length_m(), 0.0);
        // Every way out of the three junctions, and roads further north.
        assert_eq!(needs.heights.len(), 6);
        assert!(needs.roads.is_some());
        let (key, points) = needs.heights.iter().find(|(k, _)| *k == (4, 6)).unwrap();
        let rising: Vec<f64> = (0..points.len()).map(|i| 500.0 + i as f64).collect();
        road.add_heights(*key, rising.clone());
        ride(&mut road, &mut route, 0.0, 380.0);
        // 4 to 6 climbs from the height the route had; 6 to 7 has none and is flat.
        let climbed = rising.len() as f64 - 1.0;
        assert_eq!(route.last_raw().2, climbed);
        assert!(
            !road
                .needs(route.length_m(), 380.0)
                .heights
                .iter()
                .any(|(k, _)| *k == (4, 6))
        );
    }

    #[test]
    fn a_long_ride_without_choices_covers_the_roads_instead_of_turning_between_two_dead_ends() {
        // All of the grid known: the roads end at dead ends, 12 of them.
        let graph = parse_overpass(GRID, Bounds::around(47.0, 8.0, 100_000.0)).unwrap();
        let pieces = graph.links.values().map(Vec::len).sum::<usize>() / 2;
        let (lat, lng) = at(10.0, -100.0);
        let (mut road, points) = FreeRoad::start(graph, lat, lng, 0).unwrap();
        let mut route = FreeRoad::first_route(&points, None).unwrap();
        let mut covered = Vec::new();
        for km in 1..=20 {
            ride(
                &mut road,
                &mut route,
                f64::from(km - 1) * 1000.0,
                f64::from(km) * 1000.0,
            );
            covered.push(road.ridden.len());
        }
        // Every piece of road is ridden, in the first 8 km, and none is ridden far more
        // often than the others. Straightest only would ride the main road end to end.
        assert_eq!(*covered.last().unwrap(), pieces, "{covered:?}");
        assert!(covered[7] == pieces, "{covered:?}");
        let (least, most) = road
            .ridden
            .values()
            .fold((u32::MAX, 0), |(l, m), &n| (l.min(n), m.max(n)));
        assert!(most <= 3 * least, "{least} {most}");
    }

    #[test]
    fn the_least_ridden_way_wins_and_the_straightest_breaks_ties() {
        let graph = grid();
        let ways = graph.ways_out(3, 2);
        let (mut road, _) = start();
        road.ridden.clear();
        let straight = ways.iter().position(|w| w.angle_deg == 0.0).unwrap();
        // Nothing ridden: straight on.
        assert_eq!(road.default_way(3, &ways), straight);
        // The road ahead ridden once, the Querweg's two arms not: the straightest of them.
        road.ridden.insert(edge(3, ways[straight].next), 1);
        let chosen = road.default_way(3, &ways);
        assert_ne!(chosen, straight);
        assert!(!ways[chosen].turn_round);
        // All ridden as often: straight on again.
        for w in &ways {
            road.ridden.insert(edge(3, w.next), 2);
        }
        assert_eq!(road.default_way(3, &ways), straight);
    }

    /// A made-up terrain: a 3 % climb north with bumps.
    fn terrain(lat: f64) -> f64 {
        let north = (lat - 47.0) * M_PER_DEG;
        100.0 + 0.03 * north + 3.0 * (north / 80.0).sin()
    }

    /// A road 700 m north from the origin, dead ends at both ends, with six side roads
    /// 15 m apart at 300 m, each 40 m long, ridden from 50 m. The junctions are too many
    /// and too close for the planned path to see them all: the route grows through them.
    fn comb() -> (FreeRoad, Route) {
        let node = |id: i64, east: f64, north: f64| {
            let (lat, lng) = at(east, north);
            format!(r#"{{"type":"node","id":{id},"lat":{lat},"lon":{lng}}}"#)
        };
        let way = |id: i64, nodes: &str| {
            format!(
                r#"{{"type":"way","id":{id},"nodes":[{nodes}],"tags":{{"highway":"residential"}}}}"#
            )
        };
        let mut elements = vec![node(1, 0.0, 0.0), node(2, 0.0, 150.0)];
        let mut main = "1,2".to_string();
        for i in 0..6 {
            let north = 300.0 + 15.0 * f64::from(i);
            elements.push(node(10 + i64::from(i), 0.0, north));
            elements.push(node(20 + i64::from(i), 40.0, north));
            elements.push(way(20 + i64::from(i), &format!("{},{}", 10 + i, 20 + i)));
            main += &format!(",{}", 10 + i);
        }
        elements.extend([node(3, 0.0, 500.0), node(4, 0.0, 700.0)]);
        elements.push(way(1, &format!("{main},3,4")));
        let text = format!(r#"{{"elements":[{}]}}"#, elements.join(","));
        let graph = parse_overpass(&text, Bounds::around(47.0, 8.0, 5000.0)).unwrap();
        let (lat, lng) = at(0.0, 50.0);
        let (_, ways) = graph.start_options(lat, lng).unwrap();
        let north = ways.iter().position(|w| w.angle_deg.abs() < 1.0).unwrap();
        let (road, points) = FreeRoad::start(graph, lat, lng, north).unwrap();
        (road, FreeRoad::first_route(&points, None).unwrap())
    }

    #[test]
    fn the_way_back_out_of_a_junction_turned_at_a_spur_is_asked_for_ahead() {
        // A road with a 6 m dead-end spur at node 3, ridden from the south. Going out the
        // spur the planned path comes back to node 3, where it ends.
        let node = |id: i64, east: f64, north: f64| {
            let (lat, lng) = at(east, north);
            format!(r#"{{"type":"node","id":{id},"lat":{lat},"lon":{lng}}}"#)
        };
        let way = |id: i64, nodes: &str, name: &str| {
            format!(
                r#"{{"type":"way","id":{id},"nodes":[{nodes}],"tags":{{"highway":"residential","name":"{name}"}}}}"#
            )
        };
        let elements = [
            node(1, 0.0, 0.0),
            node(2, 0.0, 150.0),
            node(3, 0.0, 300.0),
            node(4, 6.0, 300.0),
            node(5, 0.0, 500.0),
            way(1, "1,2,3,5", "Main"),
            way(2, "3,4", "Spur"),
        ];
        let text = format!(r#"{{"elements":[{}]}}"#, elements.join(","));
        let graph = parse_overpass(&text, Bounds::around(47.0, 8.0, 5000.0)).unwrap();
        let (lat, lng) = at(0.0, 50.0);
        let (_, ways) = graph.start_options(lat, lng).unwrap();
        let north = ways.iter().position(|w| w.angle_deg.abs() < 1.0).unwrap();
        let (mut road, points) = FreeRoad::start(graph, lat, lng, north).unwrap();
        let route = FreeRoad::first_route(&points, None).unwrap();
        let length = route.length_m();
        let row = road.junctions(length, 0.0).into_iter().next().unwrap();
        assert_eq!(row.node, 3);
        let spur = row.ways.iter().position(|w| w.name == "Spur").unwrap();
        road.choose(3, spur, length, 0.0);
        let keys: Vec<Key> = road
            .needs(length, 0.0)
            .heights
            .iter()
            .map(|h| h.0)
            .collect();
        // Out the spur and round (3, 4) (4, 3); the road on, and the road back south, which
        // only the end of the planned path knows.
        for key in [(3, 4), (4, 3), (3, 5), (3, 2)] {
            assert!(keys.contains(&key), "{key:?} in {keys:?}");
        }
        assert_eq!(keys.len(), 4);
    }

    #[test]
    fn a_route_grown_through_close_junctions_has_the_height_of_the_ground() {
        let (mut road, mut route) = comb();
        let climb = |points: &[(f64, f64)]| Some(points.iter().map(|p| terrain(p.0)).collect());
        // Each side road is ridden out and back, then the main road to its end and back.
        ride_with(&mut road, &mut route, 0.0, 6000.0, climb);
        assert!(route.length_m() > 5000.0, "{}", route.length_m());
        // The same ground is at the same height every time the ride passes it. Without
        // the wait the stretches after the fourth junction were flat: 4 m off and more.
        for north in [150.0, 450.0, 600.0] {
            let mut off = Vec::new();
            let mut last = f64::MIN;
            // From past the first stretch, which is flat: it was taken from the click.
            for d in 260..route.length_m() as u32 {
                let p = route.at(f64::from(d));
                if ((p.lat - 47.0) * M_PER_DEG - north).abs() < 1.0 && f64::from(d) - last > 20.0 {
                    off.push(p.altitude_m - terrain(p.lat));
                    last = f64::from(d);
                }
            }
            let (low, high) = off
                .iter()
                .fold((f64::MAX, f64::MIN), |(l, h), o| (l.min(*o), h.max(*o)));
            assert!(off.len() >= 3 && high - low < 0.5, "{north}: {off:?}");
        }
    }

    #[test]
    fn a_stretch_waits_for_its_elevation_until_the_rider_is_close() {
        let (mut road, mut route) = start();
        let length = route.length_m();
        // Nothing has come: the route does not grow from far off, as a stretch ridden flat
        // cannot be taken back.
        for rider in [0.0, 200.0, length - 20.0, length - 11.0] {
            assert!(!road.grow(&mut route, rider), "{rider}");
        }
        // The elevation of the way on arrives, a climb of 7.5 m a stretch point.
        let needs = road.needs(length, length - 11.0);
        let (key, points) = needs.heights.iter().find(|(k, _)| *k == (4, 6)).unwrap();
        let rising: Vec<f64> = (0..points.len()).map(|i| 500.0 + i as f64).collect();
        road.add_heights(*key, rising.clone());
        assert!(road.grow(&mut route, length - 11.0));
        assert_eq!(route.last_raw().2, rising.len() as f64 - 1.0);
        // Slow on the next one: the rider gets to its end first. It is ridden flat, so
        // the bike does not stand still.
        let (end, climbed) = (route.length_m(), route.last_raw().2);
        assert!(!road.grow(&mut route, end - 15.0));
        assert!(road.grow(&mut route, end - 9.0));
        assert!(route.length_m() > end);
        assert_eq!(route.last_raw().2, climbed);
    }

    #[test]
    fn heights_of_another_length_are_asked_for_again_and_waited_for() {
        let (mut road, mut route) = start();
        let length = route.length_m();
        let west = road.junctions(length, 0.0)[0]
            .ways
            .iter()
            .position(|w| w.name == "Westweg")
            .unwrap();
        road.choose(4, west, length, 0.0);
        // An answer from when the stretch was shorter, as the known roads were fewer.
        road.add_heights((4, 30), vec![500.0, 501.0]);
        let needs = road.needs(length, 0.0);
        let (_, points) = needs.heights.iter().find(|(k, _)| *k == (4, 30)).unwrap();
        assert!(points.len() > 2);
        assert!(!road.grow(&mut route, length - 20.0));
        road.add_heights((4, 30), (0..points.len()).map(|i| i as f64).collect());
        assert!(
            road.needs(length, 0.0)
                .heights
                .iter()
                .all(|(k, _)| *k != (4, 30))
        );
        assert!(road.grow(&mut route, length - 20.0));
    }

    #[test]
    fn a_stretch_whose_elevation_failed_is_ridden_flat_at_once() {
        let (mut road, mut route) = start();
        let length = route.length_m();
        // The fetch gave up on it: an empty answer, not a wait.
        let needs = road.needs(length, 0.0);
        for (key, _) in needs.heights {
            road.add_heights(key, vec![]);
        }
        assert!(road.grow(&mut route, length - 25.0));
        assert!(route.length_m() > length);
    }

    const ROUNDABOUT: &str = include_str!("../testdata/overpass-roundabout.json");

    /// A ring of 12 nodes, 7.8 m apart, drawn counter-clockwise, with roads out at nodes
    /// 1 (east), 4 (north), 7 (west) and 10 (south).
    fn roundabout() -> Graph {
        parse_overpass(ROUNDABOUT, Bounds::around(47.0, 8.0, 1000.0)).unwrap()
    }

    /// A free ride on the south road, heading north into the roundabout.
    fn into_the_ring() -> (FreeRoad, Route) {
        let (lat, lng) = at(0.0, -300.0);
        let graph = roundabout();
        let (_, ways) = graph.start_options(lat, lng).unwrap();
        let north = ways.iter().position(|w| w.angle_deg.abs() < 1.0).unwrap();
        let (road, points) = FreeRoad::start(graph, lat, lng, north).unwrap();
        (road, FreeRoad::first_route(&points, None).unwrap())
    }

    fn way_named(road: &FreeRoad, route: &Route, rider_m: f64, node: NodeId, name: &str) -> usize {
        let rows = road.junctions(route.length_m(), rider_m);
        let row = rows.iter().find(|j| j.node == node && !j.locked).unwrap();
        row.ways.iter().position(|w| w.name == name).unwrap()
    }

    #[test]
    fn a_roundabout_is_ridden_once_by_default() {
        let (mut road, mut route) = into_the_ring();
        ride(&mut road, &mut route, 0.0, 700.0);
        // 285 m up the road, one lap of 94 m, then out at the east node, the first one met
        // twice. Every node's straightest way would go round and round: it did, at (0, 15).
        let (east, north) = end(&route);
        assert!(east > 100 && north.abs() < 2, "{east} {north}");
        assert!(route.length_m() < 1000.0, "{}", route.length_m());
    }

    #[test]
    fn a_chosen_exit_is_taken_the_first_time_the_ring_offers_it() {
        let (mut road, mut route) = into_the_ring();
        let nodes: Vec<NodeId> = road
            .junctions(route.length_m(), 0.0)
            .iter()
            .map(|j| j.node)
            .collect();
        // The south node is no choice on the way in: only the ring goes on.
        assert_eq!(nodes, [1, 4, 7, 10]);
        let north = way_named(&road, &route, 0.0, 4, "North");
        road.choose(4, north, route.length_m(), 0.0);
        ride(&mut road, &mut route, 0.0, 500.0);
        // Round the east node, out at the north one.
        let (east, north) = end(&route);
        assert!(east.abs() < 2 && north > 100, "{east} {north}");
    }

    #[test]
    fn a_second_lap_offers_open_choices_again() {
        let (mut road, mut route) = into_the_ring();
        let seen = |road: &FreeRoad, route: &Route, d| {
            let rows = road.junctions(route.length_m(), d);
            rows.iter().map(|j| (j.node, j.locked)).collect::<Vec<_>>()
        };
        // 5 m before the east node the first time round: it is final, the north one is not.
        ride(&mut road, &mut route, 0.0, 280.0);
        assert_eq!(seen(&road, &route, 280.0)[..2], [(1, true), (4, false)]);
        // Past the north node. The east node a lap on is a new row, open, going out by
        // default as it is met twice.
        ride(&mut road, &mut route, 280.0, 340.0);
        let rows = road.junctions(route.length_m(), 340.0);
        let east = rows.iter().find(|j| j.node == 1).unwrap();
        assert!(!east.locked && !east.queued && east.ways[east.chosen].name == "East");
        // Choosing the ring there keeps the rider on it for the next lap.
        let ring = way_named(&road, &route, 340.0, 1, "Ring");
        road.choose(1, ring, route.length_m(), 340.0);
        ride(&mut road, &mut route, 340.0, 370.0);
        let (east, north) = end(&route);
        assert!(east.abs() < 20 && north.abs() < 20, "{east} {north}");
        // The north node is open again as well.
        assert!(seen(&road, &route, 370.0).contains(&(4, false)));
        // A node is on the open rows once, so the card's rows are told apart by it.
        let open: HashSet<NodeId> = road
            .junctions(route.length_m(), 370.0)
            .iter()
            .filter(|j| !j.locked)
            .map(|j| j.node)
            .collect();
        assert_eq!(
            open.len(),
            road.junctions(route.length_m(), 370.0)
                .iter()
                .filter(|j| !j.locked)
                .count()
        );
    }

    #[test]
    fn a_roundabout_is_ridden_the_way_it_is_drawn() {
        let graph = roundabout();
        // Coming in from the east road: on round to node 2, not back to 12.
        let out: Vec<NodeId> = graph.ways_out(1, 101).iter().map(|w| w.next).collect();
        assert_eq!(out, [2]);
        // A click on the ring offers one way, the one it is drawn in.
        let (lat, lng) = at(15.0, 0.0);
        let (_, ways) = graph.start_options(lat + 0.00001, lng + 0.00001).unwrap();
        assert_eq!(ways.len(), 1);
    }

    const SPLIT_ROUNDABOUT: &str = include_str!("../testdata/overpass-roundabout-split.json");

    fn split_roundabout(change: impl Fn(&mut serde_json::Value)) -> Graph {
        let mut file: serde_json::Value = serde_json::from_str(SPLIT_ROUNDABOUT).unwrap();
        change(&mut file);
        parse_overpass(&file.to_string(), Bounds::around(47.0, 8.0, 1000.0)).unwrap()
    }

    #[test]
    fn a_ring_drawn_as_several_ways_is_a_roundabout_too() {
        let whole = roundabout();
        let split = split_roundabout(|_| {});
        assert_eq!(split.ring, whole.ring);
        assert_eq!(split.ring.len(), 12);
        // Ridden the way it is drawn, as the one way is.
        let out: Vec<NodeId> = split.ways_out(1, 101).iter().map(|w| w.next).collect();
        assert_eq!(out, [2]);
        let (lat, lng) = at(15.0, 0.0);
        let (_, ways) = split.start_options(lat + 0.00001, lng + 0.00001).unwrap();
        assert_eq!(ways.len(), 1);
        // And ridden once by default: round, then out at the east node met twice.
        let (lat, lng) = at(0.0, -300.0);
        let (_, ways) = split.start_options(lat, lng).unwrap();
        let north = ways.iter().position(|w| w.angle_deg.abs() < 1.0).unwrap();
        let (mut road, points) = FreeRoad::start(split, lat, lng, north).unwrap();
        let mut route = FreeRoad::first_route(&points, None).unwrap();
        ride(&mut road, &mut route, 0.0, 700.0);
        let (east, north) = end(&route);
        assert!(east > 100 && north.abs() < 2, "{east} {north}");
    }

    #[test]
    fn a_split_ring_that_is_not_round_or_not_one_way_round_or_has_no_roads_is_none() {
        // Two of the ways drawn the other way: no run of ways goes all the way round.
        let against = split_roundabout(|file| {
            for e in file["elements"].as_array_mut().unwrap() {
                if e["id"] == 203 || e["id"] == 208 {
                    e["nodes"].as_array_mut().unwrap().reverse();
                }
            }
        });
        assert!(against.ring.is_empty());
        // Only two roads join it.
        let two = split_roundabout(|file| {
            file["elements"]
                .as_array_mut()
                .unwrap()
                .retain(|e| e["id"] != 103 && e["id"] != 104);
        });
        assert!(two.ring.is_empty());
        // A block of four streets, drawn one after the other, with a road at each corner:
        // 280 m round, but square.
        let corner = |id: i64, east: f64, north: f64| {
            let (lat, lng) = at(east, north);
            format!(r#"{{"type":"node","id":{id},"lat":{lat},"lon":{lng}}}"#)
        };
        let way = |id: i64, nodes: &str| {
            format!(
                r#"{{"type":"way","id":{id},"nodes":[{nodes}],"tags":{{"highway":"residential"}}}}"#
            )
        };
        let elements = [
            corner(1, 0.0, 0.0),
            corner(2, 70.0, 0.0),
            corner(3, 70.0, 70.0),
            corner(4, 0.0, 70.0),
            corner(5, -100.0, 0.0),
            corner(6, 170.0, 0.0),
            corner(7, 70.0, 170.0),
            way(1, "1,2"),
            way(2, "2,3"),
            way(3, "3,4"),
            way(4, "4,1"),
            way(5, "5,1"),
            way(6, "2,6"),
            way(7, "3,7"),
        ];
        let text = format!(r#"{{"elements":[{}]}}"#, elements.join(","));
        let block = parse_overpass(&text, Bounds::around(47.0, 8.0, 1000.0)).unwrap();
        assert!(block.ring.is_empty());
    }

    /// The roundabout's file with only the roads named in `keep`.
    fn roundabout_of(keep: &[&str]) -> Graph {
        let mut file: serde_json::Value = serde_json::from_str(ROUNDABOUT).unwrap();
        let wanted = |e: &serde_json::Value| {
            e["type"] == "node" || keep.iter().any(|k| e["tags"]["name"] == *k)
        };
        file["elements"].as_array_mut().unwrap().retain(wanted);
        parse_overpass(&file.to_string(), Bounds::around(47.0, 8.0, 1000.0)).unwrap()
    }

    #[test]
    fn a_closed_loop_with_fewer_than_three_roads_is_no_roundabout() {
        let graph = roundabout_of(&["Ring", "East"]);
        let out: Vec<NodeId> = graph.ways_out(1, 101).iter().map(|w| w.next).collect();
        assert_eq!(out, [12, 2]);
        let (lat, lng) = at(15.0, 0.0);
        assert_eq!(graph.start_options(lat, lng).unwrap().1.len(), 2);
    }

    #[test]
    fn a_loop_without_exits_is_ridden_without_stopping_or_panicking() {
        let (lat, lng) = at(15.0, 0.0);
        let (mut road, points) = FreeRoad::start(roundabout_of(&["Ring"]), lat, lng, 0).unwrap();
        let mut route = FreeRoad::first_route(&points, None).unwrap();
        ride(&mut road, &mut route, 0.0, 2000.0);
        assert!(route.length_m() > 2000.0);
        assert!(road.junctions(route.length_m(), 2000.0).is_empty());
    }

    /// Real roads near Oldenburg, from OpenStreetMap (ODbL), with the tags the import keeps.
    fn oldenburg(file: &str) -> Graph {
        parse_overpass(file, Bounds::around(53.1, 8.07, 5000.0)).unwrap()
    }

    #[test]
    fn a_designated_cycle_path_is_a_way_out() {
        // Roter Steinweg south ends at Küstenkanalstraße (B 401, bicycle=no). The cycle paths
        // along it (highway=path, bicycle=designated) join Roter Steinweg 7 m before.
        let graph = oldenburg(include_str!("../testdata/overpass-kuestenkanal.json"));
        let ways = graph.ways_out(965086106, 12474523711);
        assert_eq!(
            names(&ways),
            [
                ("path", -89, false),
                ("Roter Steinweg", 0, true),
                ("path", 90, false)
            ]
        );
        let end = graph.ways_out(262198960, 965086106);
        assert!(end.len() == 1 && end[0].turn_round);
        let tags = |pairs: &[(&str, &str)]| -> Tags {
            pairs
                .iter()
                .map(|(k, v)| (k.to_string(), v.to_string()))
                .collect()
        };
        assert!(cyclable(&tags(&[
            ("highway", "footway"),
            ("bicycle", "designated")
        ])));
        assert!(!cyclable(&tags(&[("highway", "path"), ("bicycle", "yes")])));
        assert!(!cyclable(&tags(&[("highway", "path")])));
    }

    #[test]
    fn a_dead_end_further_than_the_card_looks_is_offered_at_once() {
        // Hafenstraße west of Am Hafen runs on as Hogenset, 1.8 km without a junction, to where
        // the imported area ends.
        let graph = oldenburg(include_str!("../testdata/overpass-hogenset.json"));
        let (mut road, points) = FreeRoad::start(graph, 53.0893, 8.044, 1).unwrap();
        let mut route = FreeRoad::first_route(&points, None).unwrap();
        let rows = road.junctions(route.length_m(), 0.0);
        assert_eq!(rows.len(), 1, "{rows:?}");
        assert_eq!(rows[0].node, 271837388);
        assert!(rows[0].ways[0].turn_round && rows[0].distance_m > AHEAD_M);
        // It stays on the card all the way there.
        ride(&mut road, &mut route, 0.0, 1700.0);
        let rows = road.junctions(route.length_m(), 1700.0);
        assert_eq!(rows[0].node, 271837388);
        assert!(rows[0].ways[0].turn_round && rows[0].distance_m < 200.0);
    }
}
