//! Preview a ride using installed roads. All work happens before trainer control.
//! Only the latest successful preview can become a stored route.
use super::*;
use ride_core::road::{Destination, PlannedRoad};
use ride_core::route::parse_gpx;

#[derive(Default)]
pub(super) struct Planner {
    current: Mutex<Preview>,
}

#[derive(Default)]
struct Preview {
    token: u32,
    file: Option<(String, String)>,
}

impl Planner {
    fn lock(&self) -> MutexGuard<'_, Preview> {
        self.current.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn clear(&self) {
        self.lock().file = None;
    }
}

#[derive(Serialize)]
pub struct BuiltRoute {
    token: u32,
    geometry: crate::Geometry,
    length_m: f64,
    ascent_m: f64,
    repeated_pct: f64,
    out_and_back: bool,
}

/// A 100 km request does not need every road in a 100 × 100 km square.
/// Check the spatial index before decoding anything. In dense areas try a
/// compact box, then a corridor to one side with room for a different return.
/// Never merge disconnected graphs or relax the per-query memory limit.
fn planning_area(
    maps: &Roads,
    start: (f64, f64),
    destination: Destination,
    wider: bool,
) -> Result<Bounds> {
    let full = destination.bounds(start, wider)?;
    if maps.fits_query(full)? {
        return Ok(full);
    }
    if let Destination::RoundTrip(target) = destination {
        let (lat, lng) = start;
        let compact = Bounds::around(lat, lng, target * 0.32 + 500.);
        if maps.fits_query(compact)? {
            return Ok(compact);
        }
        let far = Bounds::around(lat, lng, target * 0.43);
        for half in [target * 0.08, target * 0.035] {
            let near = Bounds::around(lat, lng, half.max(500.));
            for (bounds, y, x) in [
                (
                    Bounds {
                        north: far.north,
                        ..near
                    },
                    far.north,
                    lng,
                ),
                (
                    Bounds {
                        east: far.east,
                        ..near
                    },
                    lat,
                    far.east,
                ),
                (
                    Bounds {
                        south: far.south,
                        ..near
                    },
                    far.south,
                    lng,
                ),
                (
                    Bounds {
                        west: far.west,
                        ..near
                    },
                    lat,
                    far.west,
                ),
            ] {
                if maps.covers((lat + 3. * y) / 4., (lng + 3. * x) / 4.)?
                    && maps.fits_query(bounds)?
                {
                    return Ok(bounds);
                }
            }
        }
    }
    bail!("Too many roads to plan in this area. Try a shorter route or a different start.")
}

impl Controller {
    pub fn build_route(
        &self,
        start: [f64; 2],
        end: Option<[f64; 2]>,
        target_m: Option<f64>,
    ) -> Result<BuiltRoute> {
        let _one = self
            .downloading
            .try_lock()
            .map_err(|_| anyhow!("The map is busy. Please try again."))?;
        ensure!(!self.busy(), "Stop the ride before building a route.");
        self.planner.clear();
        let destination = match (end, target_m) {
            (Some([lat, lng]), None) => Destination::Point(lat, lng),
            (None, Some(distance)) => Destination::RoundTrip(distance),
            _ => bail!("Choose either a destination or a round-trip distance."),
        };
        let maps = Roads::open(&self.roads_db)?;
        for [lat, lng] in std::iter::once(start).chain(end) {
            ensure!(
                (-85.0..=85.0).contains(&lat) && (-180.0..=180.0).contains(&lng),
                "That point is outside the map."
            );
            ensure!(
                maps.covers(lat, lng)?,
                "No roads installed here. Add the region in Maps."
            );
        }
        let result = self.preview(&maps, start.into(), destination);
        self.say(None, None);
        result
    }

    fn preview(
        &self,
        maps: &Roads,
        start: (f64, f64),
        destination: Destination,
    ) -> Result<BuiltRoute> {
        let search = |wider| -> Result<Option<PlannedRoad>> {
            self.say(Some("Reading local roads".into()), None);
            let bounds = planning_area(maps, start, destination, wider)?;
            let graph = maps
                .roads(bounds)
                .context("Could not load this area. Try a shorter route")?;
            self.say(Some("Finding a route".into()), None);
            graph.plan(start, destination)
        };
        let road = match search(false)? {
            Some(road) => road,
            None => search(true)?.context("No road joins these points in the imported maps. Try a nearer destination or add the missing area in Maps.")?,
        };
        self.say(Some("Loading route elevation".into()), None);
        let store = self.store()?;
        self.services.set_contact(&store.settings()?.contact);
        let heights = self
            .services
            .heights_now(&road.points)
            .context("Elevation unavailable. Check your connection and try again.")?;
        let kind = match destination {
            Destination::Point(..) => "Route",
            Destination::RoundTrip(_) if road.out_and_back => "Out and back",
            Destination::RoundTrip(_) => "Loop",
        };
        // Keep the GPX stable so repeating the same build reuses the saved route.
        let xml = store::route_gpx(
            kind,
            road.points
                .iter()
                .zip(heights)
                .map(|(&(lat, lng), height)| (lat, lng, height)),
        );
        let route = parse_gpx(&xml)?;
        let name = format!(
            "{kind} · {:.1} km · {}",
            route.length_m() / 1000.0,
            store.today()?
        );
        let mut current = self.planner.lock();
        current.token = current
            .token
            .checked_add(1)
            .context("Restart the app to plan more routes.")?;
        current.file = Some((name, xml));
        Ok(BuiltRoute {
            token: current.token,
            geometry: crate::geometry(&route),
            length_m: route.length_m(),
            ascent_m: route.ascent_m(),
            repeated_pct: road.repeated_pct,
            out_and_back: road.out_and_back,
        })
    }

    pub fn start_built(&self, token: u32, control: ControlMode, repeat: bool) -> Result<()> {
        let _one = self
            .downloading
            .try_lock()
            .map_err(|_| anyhow!("The map is busy. Please try again."))?;
        ensure!(!self.busy(), "The trainer is already in use.");
        let mut current = self.planner.lock();
        let (name, xml) = current
            .file
            .as_ref()
            .filter(|_| token == current.token)
            .context("The preview has changed. Build the route again.")?;
        if repeat {
            ensure!(
                parse_gpx(xml)?.is_circuit(),
                "Choose a closed circuit to repeat laps."
            );
        }
        let route_id = self.store()?.import_route(name, xml)?;
        self.start_repeating(route_id, control, repeat)?;
        current.file = None;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::controller::tests::{FakeNet, START, import_grid, setup, wait_for};

    fn fixture(name: &str, fail: bool) -> Controller {
        let (config, _) = setup(name, Mode::Fake);
        import_grid(&config);
        let mut net = FakeNet::default();
        net.fail = fail;
        Controller::with_net(
            config,
            Box::new(net),
            Box::new(maps::tests::FakeNet::default()),
        )
        .unwrap()
    }

    #[test]
    fn only_the_last_preview_can_start_and_save() {
        let c = fixture("plan-preview", false);
        let first = c
            .build_route(START.into(), Some([47.002, 8.0]), None)
            .unwrap();
        assert!((first.length_m - 322.4).abs() < 1.0);
        assert_eq!(first.ascent_m, 0.0);
        assert!(!first.geometry.circuit);
        assert!(
            c.start_built(first.token, ControlMode::Grade, true)
                .is_err()
        );
        let next = c.build_route(START.into(), None, Some(800.0)).unwrap();
        assert!(next.geometry.circuit);
        assert!(
            c.start_built(first.token, ControlMode::Grade, false)
                .is_err()
        );
        assert_eq!(c.store().unwrap().routes().unwrap().len(), 1);
        c.start_built(next.token, ControlMode::Grade, true).unwrap();
        wait_for(&c, Phase::Riding);
        assert!(c.state().repeating);
        assert!(c.build_route(START.into(), None, Some(800.0)).is_err());
        assert_eq!(c.store().unwrap().routes().unwrap().len(), 2);
        c.shutdown();
        assert_eq!(c.state().release_ok, Some(true));
    }

    #[test]
    fn failed_plans_do_not_make_routes_or_leave_a_progress_message() {
        let c = fixture("plan-failure", true);
        let start = START.into();
        assert!(c.build_route(start, None, None).is_err());
        assert!(c.build_route(start, Some(start), Some(500.0)).is_err());
        assert!(c.build_route(start, Some([0.0, 0.0]), None).is_err());
        assert!(c.build_route(start, None, Some(101_000.0)).is_err());
        let error = c.build_route(start, None, Some(800.0)).err().unwrap();
        assert!(error.to_string().contains("Elevation"));
        assert!(c.state().download.is_none());
        assert_eq!(c.store().unwrap().routes().unwrap().len(), 1);
    }
}
