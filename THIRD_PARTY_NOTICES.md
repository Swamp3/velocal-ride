# Third-party review for the desktop preview

This is a working inventory. Complete the notices for the exact distributed
build before publishing. Project terms cannot override third-party licenses.

| Component | Source and review |
| --- | --- |
| Road data and fixtures | The OpenStreetMap data in `crates/core/testdata/overpass-hogenset.json` and `crates/core/testdata/overpass-kuestenkanal.json` is © OpenStreetMap contributors and remains under the [Open Data Commons Open Database License (ODbL) 1.0](https://opendatacommons.org/licenses/odbl/1-0/), not the project license. See [OpenStreetMap attribution](https://www.openstreetmap.org/copyright). Region downloads come from [Geofabrik](https://download.geofabrik.de/). |
| Vector maps | [OpenFreeMap](https://openfreemap.org/), OpenMapTiles and OpenStreetMap contributors. Retain the visible map attribution. |
| Terrain | [Mapterhorn and its sources](https://mapterhorn.com/attribution). Terrain is fetched at runtime; offline tests generate a synthetic tile. |
| Satellite | Esri World Imagery with each user's ArcGIS key. Preserve the on-map provider credits. No imagery is bundled for offline use. |
| Optional place search | [Nominatim usage policy](https://operations.osmfoundation.org/policies/nominatim/). Disabled in the standard build. |
| Rust and JavaScript | Cargo.lock and app/pnpm-lock.yaml identify dependencies. Review build and runtime licenses separately. |

For a local inventory run `python3 scripts/dependency-inventory.py` after
installing dependencies. The inventory includes build tools and transitive
dependencies installed on the current system. Repeat for each target.
A manifest license string alone does not satisfy distribution obligations.

Before distributing binaries, collect notices and license texts, provide applicable
source availability information for covered components, and investigate
missing metadata. Review the rights and provenance of application icons,
illustrations, bundled workouts and other materials included in the build. Trainer, calendar and level circuit test data are synthetic.
