//! Local planning on a disposable graph. Splitting the actual snapped edges lets the
//! search handle mid-road starts, destinations on the same road, and one-way rings.
use super::*;
use std::cmp::Reverse;
use std::collections::BinaryHeap;

type Point = (f64, f64);
const MAX_ROUTE_M: f64 = 300_000.0;

#[derive(Clone, Copy)]
pub enum Destination {
    Point(f64, f64),
    RoundTrip(f64),
}

impl Destination {
    /// Search locally. Retry once with a wider box for detours such as a river crossing.
    pub fn bounds(self, (lat, lng): Point, wider: bool) -> Result<Bounds> {
        let factor = if wider { 3.0 } else { 1.0 };
        match self {
            Self::Point(y, x) => {
                let d = haversine_m(lat, lng, y, x);
                ensure!(
                    d <= 50_000.0 && (lng - x).abs() < 180.0,
                    "Choose a destination within 50 km on the same side of the date line."
                );
                let margin = (0.1 * d).max(2000.0) * factor;
                let a = Bounds::around(lat, lng, margin);
                let b = Bounds::around(y, x, margin);
                Ok(Bounds {
                    south: a.south.min(b.south),
                    west: a.west.min(b.west),
                    north: a.north.max(b.north),
                    east: a.east.max(b.east),
                })
            }
            Self::RoundTrip(target) => {
                ensure!(
                    (500.0..=100_000.0).contains(&target),
                    "Choose a round trip between 0.5 and 100 km."
                );
                Ok(Bounds::around(lat, lng, 500.0 + target * 0.5))
            }
        }
    }
}

#[derive(Debug)]
pub struct PlannedRoad {
    pub points: Vec<Point>,
    /// Fraction of distance already covered, including traversals in reverse.
    pub repeated_pct: f64,
    pub out_and_back: bool,
}

#[derive(Clone, Copy)]
struct Visit {
    cost: f64,
    via: NodeId,
}

type Tree = HashMap<NodeId, Visit>;

fn path(tree: &Tree, mut to: NodeId) -> Vec<NodeId> {
    let mut result = vec![to];
    while tree[&to].via != to {
        to = tree[&to].via;
        result.push(to);
    }
    result.reverse();
    result
}

impl Graph {
    /// Insert a waypoint without changing the map or any saved road.
    fn waypoint(&mut self, (lat, lng): Point) -> Result<NodeId> {
        let (p, a, b) = self
            .snap(lat, lng)
            .context("No road to ride on within 300 m of that point.")?;
        for n in [a, b] {
            let at = self.at(n);
            if haversine_m(at.0, at.1, p.0, p.1) < 0.01 {
                return Ok(n);
            }
        }
        let mut id = NodeId::MIN;
        while self.nodes.contains_key(&id) {
            id += 1;
        }
        self.nodes.insert(id, p);
        for (u, v) in [(a, b), (b, a)] {
            self.links.get_mut(&u).unwrap().retain(|&(n, _)| n != v);
            self.link(u, id, "");
            self.link(id, u, "");
            if self.ring.get(&u) == Some(&v) {
                self.ring.insert(u, id);
                self.ring.insert(id, v);
            }
        }
        Ok(id)
    }

    /// A* to a particular destination. With no destination, Dijkstra's tree gives
    /// outward journeys in all directions with one search. The return leg may pay a
    /// penalty on reused roads, so straight-line distance is still a lower bound.
    fn search(
        &self,
        start: NodeId,
        goal: Option<NodeId>,
        avoid: &HashSet<Key>,
        limit: f64,
        reversible: bool,
    ) -> Tree {
        let mut tree = Tree::from([(
            start,
            Visit {
                cost: 0.0,
                via: start,
            },
        )]);
        // All distances are non-negative, so the bit pattern sorts as an unsigned integer.
        let mut queue = BinaryHeap::from([Reverse((0_u64, 0_u64, start))]);
        while let Some(Reverse((_, bits, u))) = queue.pop() {
            if Some(u) == goal {
                break;
            }
            let cost = f64::from_bits(bits);
            if cost > tree[&u].cost || cost >= limit {
                continue;
            }
            for &(v, _) in &self.links[&u] {
                if self.against_ring(u, v) || reversible && self.against_ring(v, u) {
                    continue;
                }
                let factor = if avoid.contains(&edge(u, v)) {
                    3.0
                } else {
                    1.0
                };
                let next = cost + factor * self.distance(u, v);
                if (!reversible && next > limit)
                    || tree.get(&v).is_some_and(|visit| next >= visit.cost)
                {
                    continue;
                }
                tree.insert(v, Visit { cost: next, via: u });
                let estimate = next + goal.map_or(0.0, |to| self.distance(v, to));
                queue.push(Reverse((estimate.to_bits(), next.to_bits(), v)));
            }
        }
        tree
    }

    /// None means disconnected within this read, so the caller may expand the search.
    pub fn plan(mut self, start: Point, destination: Destination) -> Result<Option<PlannedRoad>> {
        destination.bounds(start, false)?;
        let from = self.waypoint(start)?;
        match destination {
            Destination::Point(lat, lng) => {
                let to = self.waypoint((lat, lng))?;
                let tree = self.search(from, Some(to), &HashSet::new(), MAX_ROUTE_M, false);
                let Some(end) = tree.get(&to) else {
                    return Ok(None);
                };
                ensure!(
                    end.cost >= MIN_LENGTH_M,
                    "Choose an end further from the start (at least 100 m)."
                );
                Ok(Some(self.finish(&path(&tree, to), 0.0, false)?))
            }
            Destination::RoundTrip(target) => self.round_trip(from, target).map(Some),
        }
    }

    fn finish(
        &self,
        nodes: &[NodeId],
        repeated_pct: f64,
        out_and_back: bool,
    ) -> Result<PlannedRoad> {
        let mut points = nodes.len();
        let mut length = 0.0;
        for pair in nodes.windows(2) {
            let step = self.distance(pair[0], pair[1]);
            points += (step / HEIGHT_SPACING_M) as usize;
            length += step;
        }
        ensure!(
            points <= 100_000 && length <= MAX_ROUTE_M,
            "This route is too large. Choose a closer destination."
        );
        Ok(PlannedRoad {
            points: self.dense(None, nodes),
            repeated_pct,
            out_and_back,
        })
    }

    fn round_trip(self, start: NodeId, target: f64) -> Result<PlannedRoad> {
        // Find outward paths near half the target, and favour returning by other
        // roads. Sample different headings to avoid trying adjacent turning points.
        const SECTORS: usize = 12;
        let tree = self.search(start, None, &HashSet::new(), target * 0.65, false);
        let mut choices = [None; SECTORS];
        for (&node, visit) in &tree {
            if node == start {
                continue;
            }
            let bearing = bearing(self.at(start), self.at(node)).rem_euclid(360.0);
            let sector = (bearing * SECTORS as f64 / 360.0) as usize % SECTORS;
            let candidate = ((visit.cost - target * 0.47).abs(), node);
            if choices[sector].is_none_or(|old| candidate < old) {
                choices[sector] = Some(candidate);
            }
        }

        let mut best = None;
        let mut score = f64::INFINITY;
        for (_, turn) in choices.into_iter().flatten() {
            let mut journey = path(&tree, turn);
            let used = journey.windows(2).map(|p| edge(p[0], p[1])).collect();
            let back = self.search(turn, Some(start), &used, target * 2.0, false);
            if !back.contains_key(&start) {
                continue;
            }
            let mut distance = tree[&turn].cost;
            let mut repeated = 0.0;
            let returning = path(&back, start);
            for p in returning.windows(2) {
                let step = self.distance(p[0], p[1]);
                distance += step;
                if used.contains(&edge(p[0], p[1])) {
                    repeated += step;
                }
            }
            // Prefer a real circuit over retracing half the ride for a marginally
            // closer distance. A path along a single road is handled below.
            let error = (distance - target).abs() + repeated * 0.5;
            if distance >= MIN_LENGTH_M && error < score && repeated < 0.49 * distance {
                journey.extend_from_slice(&returning[1..]);
                best = Some((journey, repeated * 100.0 / distance));
                score = error;
                if score < target * 0.01 {
                    break;
                }
            }
        }

        if let Some((journey, repeated)) = best
            && score <= target * 0.3
        {
            return self.finish(&journey, repeated, false);
        }
        self.out_and_back(start, target)
    }

    /// No good circuit. Turn at the requested half distance, even between
    /// intersections. Never retrace a one-way roundabout against traffic.
    fn out_and_back(mut self, start: NodeId, target: f64) -> Result<PlannedRoad> {
        let half = target / 2.0;
        // Reversible search keeps one final edge past the limit. Clip that edge at
        // the desired turning point, so a long straight road can still work.
        let tree = self.search(start, None, &HashSet::new(), half, true);
        let (&turn, visit) = tree
            .iter()
            .max_by_key(|&(id, v)| (v.cost.min(half).to_bits(), id))
            .unwrap();
        ensure!(
            visit.cost >= half * 0.7,
            "Too few connected roads for this distance. Try a shorter loop or add a map region."
        );
        if visit.cost > half {
            let from = visit.via;
            let t = (half - tree[&from].cost) / self.distance(from, turn);
            let (lat, lng) = self.at(from);
            let (y, x) = self.at(turn);
            self.nodes
                .insert(turn, (lat + t * (y - lat), lng + t * (x - lng)));
        }
        let mut journey = path(&tree, turn);
        let middle = journey.len();
        journey.extend_from_within(..middle - 1);
        journey[middle..].reverse();
        self.finish(&journey, 50.0, true)
    }
}

#[cfg(test)]
mod tests {
    use super::super::tests::grid;
    use super::*;

    fn point(east: f64, north: f64) -> Point {
        (north / M_PER_DEG, east / M_PER_DEG)
    }

    fn length(road: &PlannedRoad) -> f64 {
        road.points
            .windows(2)
            .map(|p| {
                let d = haversine_m(p[0].0, p[0].1, p[1].0, p[1].1);
                assert!(d <= HEIGHT_SPACING_M + 0.001);
                d
            })
            .sum()
    }

    fn square() -> Graph {
        let mut graph = Graph::default();
        for (i, p) in [
            (1, point(0., 0.)),
            (2, point(300., 0.)),
            (3, point(300., 300.)),
            (4, point(0., 300.)),
        ] {
            graph.nodes.insert(i, p);
            let next = i % 4 + 1;
            graph.link(i, next, "");
            graph.link(next, i, "");
        }
        graph
    }

    #[test]
    fn snaps_both_ends_on_one_edge_and_respects_ring_direction() {
        let start = point(240., 8.);
        let end = Destination::Point(0., 40. / M_PER_DEG);
        let direct = square().plan(start, end).unwrap().unwrap();
        assert!((length(&direct) - 200.).abs() < 0.01);
        let mut ring = square();
        ring.ring = HashMap::from([(1, 2), (2, 3), (3, 4), (4, 1)]);
        let around = ring.plan(start, end).unwrap().unwrap();
        assert!((length(&around) - 1000.).abs() < 0.01);
    }

    #[test]
    fn shortest_path_cost_matches_dijkstra_for_the_whole_grid() {
        let graph = grid();
        for &a in graph.links.keys() {
            let expected = graph.search(a, None, &HashSet::new(), MAX_ROUTE_M, false);
            for &b in graph.links.keys() {
                let route = graph.search(a, Some(b), &HashSet::new(), MAX_ROUTE_M, false);
                assert_eq!(
                    route.get(&b).map(|v| v.cost),
                    expected.get(&b).map(|v| v.cost)
                );
            }
        }
    }

    #[test]
    fn round_trip_prefers_real_circuits_near_the_target() {
        let road = square()
            .plan(point(80., 2.), Destination::RoundTrip(1250.))
            .unwrap()
            .unwrap();
        assert!(!road.out_and_back);
        assert!(road.repeated_pct < 0.01);
        assert!((length(&road) - 1200.).abs() < 0.01);
        assert_eq!(road.points.first(), road.points.last());
    }

    #[test]
    fn no_circuit_turns_midway_for_the_requested_distance() {
        let road = grid()
            .plan((47., 8.), Destination::RoundTrip(1360.))
            .unwrap()
            .unwrap();
        assert!(road.out_and_back);
        assert_eq!(road.repeated_pct, 50.0);
        assert!((length(&road) - 1360.).abs() < 0.01);
        assert_eq!(road.points.first(), road.points.last());
    }

    #[test]
    fn validates_inputs_and_distinguishes_unconnected_roads() {
        let at = point(0., 0.);
        for target in [0., f64::NAN, 100_001.] {
            assert!(square().plan(at, Destination::RoundTrip(target)).is_err());
        }
        for y in [0., 0.01, 1.] {
            assert!(square().plan(at, Destination::Point(y, 0.)).is_err());
        }
        let mut graph = square();
        graph.nodes.insert(5, point(1300., 0.));
        graph.nodes.insert(6, point(1600., 0.));
        graph.link(5, 6, "");
        graph.link(6, 5, "");
        assert!(
            graph
                .plan(at, Destination::Point(0., 1400. / M_PER_DEG))
                .unwrap()
                .is_none()
        );
    }
}
