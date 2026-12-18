//! Roads for free rides from regional OpenStreetMap extracts (PLAN.md M3d), in their own
//! `roads.db` beside `rides.db`. Each imported `.osm.pbf` is a region; ways and nodes are
//! kept once by OSM id, so neighbouring extracts that overlap at a border join into one
//! road network. The file is untrusted: limits on its size, ways, nodes and coordinates.

use anyhow::{Context, Result, bail, ensure};
use osmpbf::{BlobDecode, BlobReader, Element, PrimitiveBlock};
use ride_core::road::{self, Bounds, Graph, NodeId, Tags};
use rusqlite::{Connection, OptionalExtension, params};
use std::collections::{HashMap, HashSet};
use std::path::Path;

/// Niedersachsen is about 700 MB; larger countries need a sub-region or an area.
pub const MAX_FILE_BYTES: u64 = 2 * 1024 * 1024 * 1024;
const MAX_WAYS: usize = 3_000_000;
/// Road nodes kept.
const MAX_NODES: usize = 20_000_000;
/// Nodes of any kind inside an area, held in memory while the ways are read.
const MAX_AREA_NODES: usize = if cfg!(test) { 5 } else { MAX_NODES };
/// OpenStreetMap allows 2000 nodes in a way.
const MAX_WAY_NODES: usize = 2000;
/// `road::build` takes at most this many ways for one box.
const MAX_BOX_WAYS: usize = 50_000;
/// The tags `road::build` reads; the rest are not kept.
const KEYS: [&str; 6] = ["highway", "name", "ref", "bicycle", "access", "service"];

/// A cut with no road of the file in it: the area is empty, the file is fine.
#[derive(Debug)]
pub struct EmptyArea;

impl std::fmt::Display for EmptyArea {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(EMPTY_AREA)
    }
}

impl std::error::Error for EmptyArea {}

/// What the Maps tab looks for to offer the whole region.
pub const EMPTY_AREA: &str = "the area on the map has no roads in this file. \
    The file is kept: import the whole region, or move the map onto the region";

const SCHEMA: &str = "
CREATE TABLE IF NOT EXISTS regions (
    name TEXT PRIMARY KEY,
    source TEXT NOT NULL,
    south REAL NOT NULL, west REAL NOT NULL, north REAL NOT NULL, east REAL NOT NULL,
    data_unix INTEGER,
    imported_unix INTEGER NOT NULL,
    file_bytes INTEGER NOT NULL,
    area INTEGER NOT NULL DEFAULT 0,
    remote_unix INTEGER,
    checked_unix INTEGER,
    newer_unix INTEGER
);
CREATE TABLE IF NOT EXISTS region_ways (
    region TEXT NOT NULL, way INTEGER NOT NULL, PRIMARY KEY (region, way)
) WITHOUT ROWID;
CREATE INDEX IF NOT EXISTS region_ways_way ON region_ways(way);
CREATE TABLE IF NOT EXISTS nodes (id INTEGER PRIMARY KEY, lat REAL NOT NULL, lon REAL NOT NULL);
CREATE TABLE IF NOT EXISTS ways (
    id INTEGER PRIMARY KEY,
    nodes BLOB NOT NULL,
    highway TEXT, name TEXT, ref TEXT, bicycle TEXT, access TEXT, service TEXT
);
CREATE VIRTUAL TABLE IF NOT EXISTS way_boxes USING rtree(id, south, north, west, east);
";

/// Columns added after the first release of `roads.db`.
const COLUMNS: [&str; 4] = [
    "area INTEGER NOT NULL DEFAULT 0",
    "remote_unix INTEGER",
    "checked_unix INTEGER",
    "newer_unix INTEGER",
];

/// Where downloaded regions come from; only these can be updated.
pub const GEOFABRIK: &str = "https://download.geofabrik.de/";

/// An imported extract.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Region {
    pub name: String,
    /// The file name, or the address it was downloaded from.
    pub source: String,
    /// Around the roads kept from it, within the area asked for.
    pub south: f64,
    pub west: f64,
    pub north: f64,
    pub east: f64,
    /// When the extract's data was taken, if the file says.
    pub data_unix: Option<i64>,
    pub imported_unix: i64,
    pub file_bytes: u64,
    pub ways: usize,
    /// Only roads reaching into an area were kept; the bounds are that area.
    pub area: bool,
    /// For a download: the file's `Last-Modified` when it was downloaded.
    pub remote_unix: Option<i64>,
    /// When the server was last asked for a newer file, and its `Last-Modified` then.
    pub checked_unix: Option<i64>,
    pub newer_unix: Option<i64>,
}

impl Region {
    pub fn bounds(&self) -> Bounds {
        Bounds {
            south: self.south,
            west: self.west,
            north: self.north,
            east: self.east,
        }
    }

    /// Downloaded from Geofabrik, so it can be downloaded again.
    pub fn downloaded(&self) -> bool {
        self.source.starts_with(GEOFABRIK)
    }

    /// When its data was taken, as well as known.
    pub fn data_time(&self) -> i64 {
        self.data_unix
            .or(self.remote_unix)
            .unwrap_or(self.imported_unix)
    }
}

pub struct Roads {
    db: Connection,
}

/// Calls `each` for every data block of an `.osm.pbf`, after checking its header.
/// Returns the data's replication time, if the file has one.
/// `read` is told the bytes of the file read so far, after each block.
fn read_blocks(
    pbf: &Path,
    mut read: impl FnMut(u64),
    mut each: impl FnMut(&PrimitiveBlock) -> Result<()>,
) -> Result<Option<i64>> {
    let unreadable = || format!("{} is not a readable .osm.pbf map file", pbf.display());
    let mut header = None;
    for blob in BlobReader::seekable_from_path(pbf).with_context(unreadable)? {
        let blob = blob.with_context(unreadable)?;
        read(blob.offset().map_or(0, |o| o.0));
        match blob.decode().with_context(unreadable)? {
            BlobDecode::OsmHeader(h) => {
                if let Some(f) = h
                    .required_features()
                    .iter()
                    .find(|f| !matches!(f.as_str(), "OsmSchema-V0.6" | "DenseNodes"))
                {
                    bail!("the map file needs '{f}', which this app cannot read");
                }
                header = Some(h.osmosis_replication_timestamp().filter(|t| *t > 0));
            }
            BlobDecode::OsmData(block) => {
                ensure!(header.is_some(), "{}", unreadable());
                each(&block)?;
            }
            BlobDecode::Unknown(_) => {}
        }
    }
    header.with_context(unreadable)
}

// Phase weights describe work completed, not an estimate of remaining time.
const READ_SHARE: f32 = 0.60;
const WRITE_SHARE: f32 = 0.35;

/// A `read_blocks` callback that tells `progress` how far in the file it is, in words and
/// as the fraction of all `passes` over the file done, `pass` counted from 0.
fn megabytes<'a>(
    progress: &'a mut dyn FnMut(&str, Option<f32>),
    what: &'a str,
    (pass, passes): (u32, u32),
    total: u64,
) -> impl FnMut(u64) + 'a {
    move |done| {
        let text = format!("{what}: {} of {} MB", done / 1_000_000, total / 1_000_000);
        let inside = (done as f64 / total.max(1) as f64).min(1.0);
        progress(
            &text,
            Some(((f64::from(pass) + inside) / f64::from(passes)) as f32 * READ_SHARE),
        )
    }
}

fn inside(area: &Bounds, (lat, lon): (f64, f64)) -> bool {
    (area.south..=area.north).contains(&lat) && (area.west..=area.east).contains(&lon)
}

impl Roads {
    pub fn open(path: &Path) -> Result<Self> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let db = Connection::open(path).with_context(|| format!("open {}", path.display()))?;
        // WAL: the list of regions and the roads can be read while an import writes.
        db.execute_batch("PRAGMA busy_timeout = 5000; PRAGMA journal_mode = WAL;")?;
        db.execute_batch(SCHEMA)?;
        for column in COLUMNS {
            let name = column.split(' ').next().unwrap_or_default();
            if db
                .prepare(&format!("SELECT {name} FROM regions LIMIT 0"))
                .is_err()
            {
                db.execute_batch(&format!("ALTER TABLE regions ADD COLUMN {column}"))?;
            }
        }
        Ok(Self { db })
    }

    /// Reads the cyclable ways of a `.osm.pbf` and their nodes, only those that reach
    /// into `area` if given, as region `name`. One transaction: a bad file leaves the
    /// roads as they were. A region of the same name is replaced; ways another region
    /// also has are kept.
    pub fn import(
        &mut self,
        pbf: &Path,
        name: &str,
        source: &str,
        area: Option<Bounds>,
    ) -> Result<Region> {
        self.import_with(pbf, name, source, area, &mut |_, _| {})
    }

    /// `import`, telling `progress` what it is doing, in words and as the fraction done
    /// (0 to 1 across reading, writing and cleanup): the file is read twice, three times with an area,
    /// which takes a minute for a big file.
    pub fn import_with(
        &mut self,
        pbf: &Path,
        name: &str,
        source: &str,
        area: Option<Bounds>,
        progress: &mut dyn FnMut(&str, Option<f32>),
    ) -> Result<Region> {
        let file_bytes = std::fs::metadata(pbf)
            .with_context(|| format!("open {}", pbf.display()))?
            .len();
        ensure!(
            file_bytes <= MAX_FILE_BYTES,
            "the map file is larger than 2 GiB. Import smaller neighboring extracts from download.geofabrik.de"
        );
        let too_many = || {
            format!(
                "the map file has more than {MAX_WAYS} roads or {MAX_NODES} road nodes: \
                 take a smaller region or area"
            )
        };

        // Passes over the file; one dropped for too many nodes still counts as done.
        let passes = 2 + u32::from(area.is_some());
        // Nodes come before ways in the file. With an area: the nodes inside it first.
        // An area with more nodes than that (a map view of a whole country, which holds
        // every tree and building) is no cut: the whole file is read under the road limits
        // and `area` is dropped, so the region is not marked as cut.
        let mut area = area;
        let mut wanted: Option<HashSet<NodeId>> = None;
        if let Some(a) = area {
            let mut ids = HashSet::new();
            read_blocks(
                pbf,
                megabytes(
                    progress,
                    "finding the nodes in the area",
                    (0, passes),
                    file_bytes,
                ),
                |block| {
                    if ids.len() <= MAX_AREA_NODES {
                        block.for_each_element(|e| {
                            let (id, at) = match e {
                                Element::Node(n) => (n.id(), (n.lat(), n.lon())),
                                Element::DenseNode(n) => (n.id(), (n.lat(), n.lon())),
                                _ => return,
                            };
                            if inside(&a, at) {
                                ids.insert(id);
                            }
                        });
                    }
                    Ok(())
                },
            )?;
            if ids.len() > MAX_AREA_NODES {
                area = None;
            } else {
                wanted = Some(ids);
            }
        }

        let mut ways: Vec<(i64, Vec<NodeId>, Tags)> = Vec::new();
        let mut nodes: HashMap<NodeId, Option<(f64, f64)>> = HashMap::new();
        let data_unix = read_blocks(
            pbf,
            megabytes(
                progress,
                "reading the roads",
                (passes - 2, passes),
                file_bytes,
            ),
            |block| {
                let mut long = false;
                block.for_each_element(|e| {
                    let Element::Way(way) = e else { return };
                    if !way.tags().any(|(k, _)| k == "highway") {
                        return;
                    }
                    let tags: Tags = way
                        .tags()
                        .filter(|(k, _)| KEYS.contains(k))
                        .map(|(k, v)| (k.to_string(), v.to_string()))
                        .collect();
                    if !road::cyclable(&tags) {
                        return;
                    }
                    let refs: Vec<NodeId> = way.refs().collect();
                    if wanted
                        .as_ref()
                        .is_some_and(|w| !refs.iter().any(|n| w.contains(n)))
                    {
                        return;
                    }
                    long |= refs.len() > MAX_WAY_NODES;
                    for id in &refs {
                        nodes.insert(*id, None);
                    }
                    ways.push((way.id(), refs, tags));
                });
                ensure!(!long, "a way has more than {MAX_WAY_NODES} nodes");
                ensure!(
                    ways.len() <= MAX_WAYS && nodes.len() <= MAX_NODES,
                    "{}",
                    too_many()
                );
                Ok(())
            },
        )?;
        drop(wanted);
        if ways.is_empty() {
            // `area` is still set only if it was a cut.
            if area.is_some() {
                return Err(EmptyArea.into());
            }
            bail!("the map file has no roads to ride on here");
        }

        read_blocks(
            pbf,
            megabytes(
                progress,
                "reading the road nodes",
                (passes - 1, passes),
                file_bytes,
            ),
            |block| {
                let mut outside = false;
                block.for_each_element(|e| {
                    let (id, lat, lon) = match e {
                        Element::Node(n) => (n.id(), n.lat(), n.lon()),
                        Element::DenseNode(n) => (n.id(), n.lat(), n.lon()),
                        _ => return,
                    };
                    if let Some(slot) = nodes.get_mut(&id) {
                        outside |=
                            !(-90.0..=90.0).contains(&lat) || !(-180.0..=180.0).contains(&lon);
                        *slot = Some((lat, lon));
                    }
                });
                ensure!(!outside, "the map file has a node outside the world");
                Ok(())
            },
        )?;

        progress("preparing road storage", Some(READ_SHARE));
        let transaction = self.db.transaction()?;
        transaction.execute("DELETE FROM region_ways WHERE region = ?1", [name])?;
        let (mut south, mut west, mut north, mut east) = (90.0f64, 180.0f64, -90.0f64, -180.0f64);
        let mut kept = 0;
        {
            let mut add_node =
                transaction.prepare("INSERT OR REPLACE INTO nodes VALUES (?1, ?2, ?3)")?;
            let mut add_way = transaction
                .prepare("INSERT OR REPLACE INTO ways VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)")?;
            let mut add_box = transaction
                .prepare("INSERT OR REPLACE INTO way_boxes VALUES (?1, ?2, ?3, ?4, ?5)")?;
            let mut add_member =
                transaction.prepare("INSERT OR IGNORE INTO region_ways VALUES (?1, ?2)")?;
            let interval = (ways.len() / 500).max(1);
            for (index, (id, refs, tags)) in ways.iter().enumerate() {
                if index % interval == 0 {
                    progress(
                        &format!("saving roads: {index} of {}", ways.len()),
                        Some(READ_SHARE + WRITE_SHARE * index as f32 / ways.len() as f32),
                    );
                }
                // A way cut by the extract's edge is left out.
                let Some(points) = refs
                    .iter()
                    .map(|n| nodes[n])
                    .collect::<Option<Vec<(f64, f64)>>>()
                else {
                    continue;
                };
                let lats = points.iter().map(|p| p.0);
                let lons = points.iter().map(|p| p.1);
                let (s, n) = (
                    lats.clone().fold(90.0, f64::min),
                    lats.fold(-90.0, f64::max),
                );
                let (w, e) = (
                    lons.clone().fold(180.0, f64::min),
                    lons.fold(-180.0, f64::max),
                );
                (south, west, north, east) = (south.min(s), west.min(w), north.max(n), east.max(e));
                for (node, (lat, lon)) in refs.iter().zip(&points) {
                    add_node.execute(params![node, lat, lon])?;
                }
                let blob: Vec<u8> = refs.iter().flat_map(|n| n.to_le_bytes()).collect();
                let tag = |key: &str| tags.get(key);
                add_way.execute(params![
                    id,
                    blob,
                    tag("highway"),
                    tag("name"),
                    tag("ref"),
                    tag("bicycle"),
                    tag("access"),
                    tag("service")
                ])?;
                add_box.execute(params![id, s, n, w, e])?;
                add_member.execute(params![name, id])?;
                kept += 1;
            }
        }
        ensure!(kept > 0, "the map file has no complete roads to ride on");
        // Every road reaching into the area is kept, whole; roads beyond it are not known.
        // shortcut: an area larger than the file claims more than it has; clip to the
        // header's bounding box if that misleads the map-edge note.
        if let Some(a) = area {
            (south, west, north, east) = (a.south, a.west, a.north, a.east);
        }
        let imported_unix = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_secs() as i64;
        transaction.execute(
            "INSERT OR REPLACE INTO regions (name, source, south, west, north, east,
                 data_unix, imported_unix, file_bytes, area)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            params![
                name,
                source,
                south,
                west,
                north,
                east,
                data_unix,
                imported_unix,
                file_bytes as i64,
                area.is_some()
            ],
        )?;
        progress("removing unused roads", Some(READ_SHARE + WRITE_SHARE));
        forget_unused(&transaction)?;
        progress("committing road data", Some(0.99));
        transaction.commit()?;
        progress("roads saved", Some(1.0));
        self.regions()?
            .into_iter()
            .find(|r| r.name == name)
            .context("the region was not saved")
    }

    /// Removes a region; ways another region also has stay. Then gives the space back to
    /// the disk, which takes seconds on a big database: the file shrinks only by a vacuum.
    pub fn delete(&mut self, name: &str) -> Result<()> {
        let transaction = self.db.transaction()?;
        transaction.execute("DELETE FROM region_ways WHERE region = ?1", [name])?;
        transaction.execute("DELETE FROM regions WHERE name = ?1", [name])?;
        forget_unused(&transaction)?;
        transaction.commit()?;
        self.db
            .execute_batch("VACUUM; PRAGMA wal_checkpoint(TRUNCATE);")?;
        Ok(())
    }

    /// The existing primary key doubles as a stable user-facing section label.
    /// A source filename/URL may back any number of independent labels. Resolve
    /// under the controller's import lock, before opening or downloading the file.
    pub fn section_name(&self, source_name: &str, label: &str, replace: bool) -> Result<String> {
        let exists = |name: &str| {
            self.db.query_row(
                "SELECT EXISTS(SELECT 1 FROM regions WHERE name = ?1)",
                [name],
                |r| r.get::<_, bool>(0),
            )
        };
        if replace {
            ensure!(exists(label)?, "that map section no longer exists");
            return Ok(label.to_owned());
        }
        let label = label.trim();
        ensure!(
            label.chars().count() <= 80 && !label.contains(char::is_control),
            "use a section name of up to 80 characters"
        );
        if !label.is_empty() {
            ensure!(
                !exists(label)?,
                "that name is in use. Choose another or select Replace"
            );
            return Ok(label.to_owned());
        }
        let base = if source_name.trim().is_empty() {
            "Region"
        } else {
            source_name
        };
        let mut candidate = base.to_owned();
        let mut n = 2;
        while exists(&candidate)? {
            candidate = format!("{base} ({n})");
            n += 1;
        }
        Ok(candidate)
    }

    pub fn regions(&self) -> Result<Vec<Region>> {
        let mut query = self.db.prepare(
            "SELECT name, source, south, west, north, east, data_unix, imported_unix, file_bytes,
                    (SELECT count(*) FROM region_ways WHERE region = name),
                    area, remote_unix, checked_unix, newer_unix
             FROM regions ORDER BY name",
        )?;
        let rows = query.query_map([], |r| {
            Ok(Region {
                name: r.get(0)?,
                source: r.get(1)?,
                south: r.get(2)?,
                west: r.get(3)?,
                north: r.get(4)?,
                east: r.get(5)?,
                data_unix: r.get(6)?,
                imported_unix: r.get(7)?,
                file_bytes: r.get::<_, i64>(8)?.max(0) as u64,
                ways: r.get::<_, i64>(9)?.max(0) as usize,
                area: r.get(10)?,
                remote_unix: r.get(11)?,
                checked_unix: r.get(12)?,
                newer_unix: r.get(13)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Notes what the server said of a region's file: its `Last-Modified`, if it
    /// sent one, at `checked_unix`. With `download`, that is the file just imported.
    pub fn checked(
        &self,
        name: &str,
        checked_unix: i64,
        last_modified: Option<i64>,
        download: bool,
    ) -> Result<()> {
        let sql = if download {
            "UPDATE regions SET checked_unix = ?2, newer_unix = ?3, remote_unix = ?3 WHERE name = ?1"
        } else {
            "UPDATE regions SET checked_unix = ?2, newer_unix = ?3 WHERE name = ?1"
        };
        self.db
            .execute(sql, params![name, checked_unix, last_modified])?;
        Ok(())
    }

    /// Start and routing queries only need the extents. Avoid counting every
    /// membership row for each box when several large regions are installed.
    fn extents(&self) -> Result<Vec<Bounds>> {
        let mut query = self
            .db
            .prepare("SELECT south, west, north, east FROM regions")?;
        let rows = query.query_map([], |r| {
            Ok(Bounds {
                south: r.get(0)?,
                west: r.get(1)?,
                north: r.get(2)?,
                east: r.get(3)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Whether a point lies in an imported region.
    pub fn covers(&self, lat: f64, lng: f64) -> Result<bool> {
        Ok(self.extents()?.iter().any(|r| inside(r, (lat, lng))))
    }

    /// Whether all of `bounds` lies in imported regions: if not, the map ends in it.
    pub fn covers_all(&self, b: Bounds) -> Result<bool> {
        let corners = [
            (b.south, b.west),
            (b.south, b.east),
            (b.north, b.west),
            (b.north, b.east),
        ];
        let regions = self.extents()?;
        Ok(corners
            .iter()
            .all(|&c| regions.iter().any(|r| inside(r, c))))
    }

    /// Test a planning box against the graph limit using only the spatial index.
    /// No nodes are loaded and the scan stops at the first road over the limit.
    pub fn fits_query(&self, bounds: Bounds) -> Result<bool> {
        self.fits_limit(bounds, MAX_BOX_WAYS)
    }

    fn fits_limit(&self, b: Bounds, limit: usize) -> Result<bool> {
        Ok(self.db.query_row(
            "SELECT NOT EXISTS(
                SELECT 1 FROM way_boxes
                WHERE north >= ?1 AND south <= ?2 AND east >= ?3 AND west <= ?4
                LIMIT 1 OFFSET ?5
            )",
            params![b.south, b.north, b.west, b.east, limit as i64],
            |r| r.get(0),
        )?)
    }

    /// The roads in `bounds`, as Overpass would give them: every cyclable way that
    /// crosses the box, whole. All of the box counts as known, so where the imported
    /// regions end the road is a dead end, never an unknown that is waited for.
    pub fn roads(&self, bounds: Bounds) -> Result<Graph> {
        let near = self.extents()?.iter().any(|r| {
            r.south <= bounds.north
                && r.north >= bounds.south
                && r.west <= bounds.east
                && r.east >= bounds.west
        });
        ensure!(near, "no map here: import the region in Maps");
        let mut query = self.db.prepare(
            "SELECT w.nodes, w.highway, w.name, w.ref, w.bicycle, w.access, w.service
             FROM way_boxes b JOIN ways w ON w.id = b.id
             WHERE b.north >= ?1 AND b.south <= ?2 AND b.east >= ?3 AND b.west <= ?4",
        )?;
        let mut node = self
            .db
            .prepare("SELECT lat, lon FROM nodes WHERE id = ?1")?;
        let mut ways = Vec::new();
        let mut nodes = HashMap::new();
        let mut rows = query.query(params![
            bounds.south,
            bounds.north,
            bounds.west,
            bounds.east
        ])?;
        while let Some(row) = rows.next()? {
            // `road::build` refuses more; stop before it is all in memory.
            ensure!(
                ways.len() < MAX_BOX_WAYS,
                "the map has too many roads here to ride"
            );
            let blob: Vec<u8> = row.get(0)?;
            let refs: Vec<NodeId> = blob
                .chunks_exact(8)
                .map(|b| NodeId::from_le_bytes(b.try_into().unwrap_or_default()))
                .collect();
            let mut tags = Tags::new();
            for (i, key) in KEYS.iter().enumerate() {
                if let Some(value) = row.get::<_, Option<String>>(i + 1)? {
                    tags.insert(key.to_string(), value);
                }
            }
            for id in &refs {
                if !nodes.contains_key(id)
                    && let Some(at) = node
                        .query_row([id], |r| Ok((r.get(0)?, r.get(1)?)))
                        .optional()?
                {
                    nodes.insert(*id, at);
                }
            }
            ways.push((refs, tags));
        }
        road::build(nodes, ways, vec![bounds])
    }
}

/// Drops ways no region has.
// shortcut: their nodes stay, a few MB at most per re-import; deleting a region vacuums,
// but only deleting roads.db and importing again drops the nodes.
fn forget_unused(db: &Connection) -> Result<()> {
    db.execute_batch(
        "DELETE FROM ways WHERE id NOT IN (SELECT way FROM region_ways);
         DELETE FROM way_boxes WHERE id NOT IN (SELECT way FROM region_ways);",
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use ride_core::road::{WayOut, parse_overpass};

    const GRID_JSON: &str = include_str!("../../core/testdata/overpass-grid.json");
    const GRID: &[u8] = include_bytes!("../testdata/grid.osm.pbf");
    /// The grid's roads up to the crossroads, and Hauptstrasse on north to node 7.
    const SOUTH: &[u8] = include_bytes!("../testdata/grid-south.osm.pbf");
    /// From the crossroads north; shares Hauptstrasse 3-4-6-7 with `SOUTH`.
    const NORTH: &[u8] = include_bytes!("../testdata/grid-north.osm.pbf");

    fn folder(name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("vt-roads-{}-{name}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// `roads.db` in a new folder, with `files` imported as regions of their names.
    fn imported(test: &str, files: &[(&str, &[u8])]) -> (Roads, std::path::PathBuf) {
        let dir = folder(test);
        let mut roads = Roads::open(&dir.join("roads.db")).unwrap();
        for (name, bytes) in files {
            let pbf = dir.join(format!("{name}.osm.pbf"));
            std::fs::write(&pbf, bytes).unwrap();
            roads.import(&pbf, name, "test", None).unwrap();
        }
        (roads, dir)
    }

    fn ways_count(roads: &Roads) -> i64 {
        roads
            .db
            .query_row("SELECT count(*) FROM ways", [], |r| r.get(0))
            .unwrap()
    }

    fn shown(ways: &[WayOut]) -> Vec<(String, i64)> {
        ways.iter()
            .map(|w| (w.name.clone(), w.angle_deg.round() as i64))
            .collect()
    }

    /// Every junction of the grid looks the same as from its Overpass answer.
    fn same_as_overpass(local: &Graph, online: &Graph) {
        for (node, before) in [(3, 2), (2, 9), (4, 3), (6, 4), (7, 6), (20, 2), (5, 7)] {
            assert_eq!(
                shown(&local.ways_out(node, before)),
                shown(&online.ways_out(node, before)),
                "at node {node}"
            );
        }
        let (lat, lng) = (47.0 - 100.0 / 111_194.93, 8.0002);
        let (a, b) = (
            local.start_options(lat, lng).unwrap(),
            online.start_options(lat, lng).unwrap(),
        );
        assert_eq!((a.0, shown(&a.1)), (b.0, shown(&b.1)));
    }

    #[test]
    fn an_extract_gives_the_same_junctions_as_overpass() {
        let (roads, _) = imported("same", &[("grid", GRID)]);
        let region = &roads.regions().unwrap()[0];
        // Footway, bicycle=no track, service roads and private road are left out.
        assert_eq!((region.ways, region.file_bytes), (9, GRID.len() as u64));
        assert_eq!(region.data_unix, Some(1_765_497_600));
        let bounds = Bounds::around(47.0, 8.0, 1000.0);
        let online = parse_overpass(GRID_JSON, bounds).unwrap();
        same_as_overpass(&roads.roads(bounds).unwrap(), &online);
    }

    #[test]
    fn service_roads_stored_by_an_earlier_import_are_not_offered() {
        let (roads, _) = imported("old-service", &[("grid", GRID)]);
        // A region imported while `service` was cyclable has such a way in the table.
        roads
            .db
            .execute_batch(
                "INSERT INTO nodes VALUES (900, 47.0009, 8.0009);
                 INSERT INTO ways (id, nodes, highway) VALUES (900, x'03000000000000008403000000000000', 'service');
                 INSERT INTO way_boxes VALUES (900, 47.0, 47.0009, 8.0, 8.0009);",
            )
            .unwrap();
        let graph = roads.roads(Bounds::around(47.0, 8.0, 1000.0)).unwrap();
        assert_eq!(graph.ways_out(3, 2).len(), 3);
    }

    #[test]
    fn overlapping_regions_join_into_one_network() {
        let (mut roads, dir) = imported("two", &[("south", SOUTH), ("north", NORTH)]);
        // The shared Hauptstrasse is kept once.
        assert_eq!(ways_count(&roads), 9);
        let bounds = Bounds::around(47.0, 8.0, 1000.0);
        let online = parse_overpass(GRID_JSON, bounds).unwrap();
        same_as_overpass(&roads.roads(bounds).unwrap(), &online);

        // Without the north, the shared road stays and ends where the south's data does.
        roads.delete("north").unwrap();
        assert_eq!(ways_count(&roads), 5);
        let south = roads.roads(bounds).unwrap();
        assert_eq!(shown(&south.ways_out(3, 2))[1].0, "Hauptstrasse");
        assert_eq!(south.ways_out(7, 6).len(), 1);
        assert!(south.ways_out(7, 6)[0].turn_round);
        // Importing it again replaces it, not adds to it.
        let north = dir.join("north.osm.pbf");
        roads.import(&north, "north", "test", None).unwrap();
        roads.import(&north, "north", "test", None).unwrap();
        assert_eq!(ways_count(&roads), 9);
        assert_eq!(roads.regions().unwrap().len(), 2);
    }

    #[test]
    fn deleting_a_region_gives_its_space_back_to_the_disk() {
        let (mut roads, dir) = imported("shrink", &[("grid", GRID)]);
        // Free pages left by earlier deletes.
        roads
            .db
            .execute_batch(
                "CREATE TABLE filler(x BLOB);
                 INSERT INTO filler VALUES (zeroblob(2000000));
                 DROP TABLE filler;",
            )
            .unwrap();
        let size = || std::fs::metadata(dir.join("roads.db")).unwrap().len();
        roads
            .db
            .execute_batch("PRAGMA wal_checkpoint(TRUNCATE);")
            .unwrap();
        assert!(size() > 1_000_000);
        roads.delete("grid").unwrap();
        assert!(size() < 200_000, "{}", size());
        assert!(roads.regions().unwrap().is_empty());
    }

    #[test]
    fn planning_boxes_check_only_intersecting_roads_against_the_limit() {
        let (roads, _dir) = imported("planning-box", &[("grid", GRID)]);
        let grid = Bounds::around(47.0, 8.0, 5000.0);
        assert!(roads.fits_query(grid).unwrap());
        assert!(roads.fits_limit(grid, 9).unwrap());
        assert!(!roads.fits_limit(grid, 8).unwrap());
        assert!(
            roads
                .fits_limit(Bounds::around(40.0, 0.0, 5000.0), 0)
                .unwrap()
        );
    }

    #[test]
    fn adding_sections_keeps_existing_names_and_replacement_is_explicit() {
        let (roads, _dir) = imported("section-name", &[("grid", GRID), ("grid (2)", NORTH)]);
        assert_eq!(roads.section_name("grid", "", false).unwrap(), "grid (3)");
        assert_eq!(roads.section_name("grid", " Park ", false).unwrap(), "Park");
        assert!(roads.section_name("grid", "grid", false).is_err());
        assert_eq!(roads.section_name("other", "grid", true).unwrap(), "grid");
        assert!(roads.section_name("other", "deleted", true).is_err());
        assert!(roads.section_name("grid", &"x".repeat(81), false).is_err());
    }

    #[test]
    fn an_area_keeps_only_the_roads_that_reach_into_it() {
        let dir = folder("area");
        let pbf = dir.join("grid.osm.pbf");
        std::fs::write(&pbf, GRID).unwrap();
        let mut roads = Roads::open(&dir.join("roads.db")).unwrap();
        // 100 m around node 8, 1500 m north of the crossroads: only the way 7-5-8.
        let area = Bounds::around(47.0134898, 8.0, 100.0);
        let region = roads.import(&pbf, "north end", "test", Some(area)).unwrap();
        assert!(region.area);
        assert_eq!(region.ways, 1);
        assert_eq!(region.bounds(), area);
        let graph = roads
            .roads(Bounds::around(47.0134898, 8.0, 1500.0))
            .unwrap();
        // The way is whole, but the junction at 7 is outside what is known.
        assert_eq!(graph.ways_out(5, 7).len(), 1);
        assert!(graph.start_options(47.0, 8.0).is_err());
        assert!(roads.covers(47.0134898, 8.0).unwrap() && !roads.covers(47.0, 8.0).unwrap());
        assert!(
            !roads
                .covers_all(Bounds::around(47.0134898, 8.0, 1500.0))
                .unwrap()
        );
        assert!(
            roads
                .covers_all(Bounds::around(47.0134898, 8.0, 50.0))
                .unwrap()
        );
        let error = roads.roads(Bounds::around(59.4, 24.7, 1500.0)).unwrap_err();
        assert!(error.to_string().contains("import the region"));
    }

    #[test]
    fn an_import_tells_where_it_is_and_the_regions_can_be_read_while_another_writes() {
        let (mut roads, dir) = imported("progress", &[("grid", GRID)]);
        let pbf = dir.join("grid.osm.pbf");
        let mut said = Vec::new();
        let mut fractions = Vec::new();
        let area = Bounds::around(47.0, 8.0, 100_000.0);
        roads
            .import_with(&pbf, "grid", "test", Some(area), &mut |t, f| {
                said.push(t.to_string());
                fractions.push(f);
            })
            .unwrap();
        // Three passes with an area, then saving and cleanup share a single rising bar.
        let bar: Vec<f32> = fractions.iter().flatten().copied().collect();
        assert!(bar.windows(2).all(|w| w[0] <= w[1]), "{bar:?}");
        assert!(bar.iter().all(|f| (0.0..=1.0).contains(f)), "{bar:?}");
        assert!(
            bar[0] < 1.0 / 3.0 + 1e-6 && *bar.last().unwrap() > 2.0 / 3.0,
            "{bar:?}"
        );
        assert_eq!(fractions.last(), Some(&Some(1.0)));
        assert!(fractions.iter().all(Option::is_some));
        assert!(
            said.iter()
                .zip(&fractions)
                .any(|(s, f)| s.starts_with("saving roads:")
                    && f.is_some_and(|p| p > READ_SHARE && p < 1.))
        );
        let has = |start: &str| said.iter().any(|t| t.starts_with(start));
        assert!(has("reading the roads: "), "{said:?}");
        assert!(has("reading the road nodes: "), "{said:?}");
        assert!(has("saving "), "{said:?}");
        let mode: String = roads
            .db
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode, "wal");

        // Another connection in the middle of a write: this one neither fails nor waits.
        roads.db.execute_batch("BEGIN IMMEDIATE").unwrap();
        roads.db.execute("DELETE FROM region_ways", []).unwrap();
        let reader = Roads::open(&dir.join("roads.db")).unwrap();
        assert_eq!(reader.regions().unwrap().len(), 1);
        roads.db.execute_batch("ROLLBACK").unwrap();
    }

    #[test]
    fn an_area_with_no_roads_is_an_empty_area_not_a_bad_file() {
        let dir = folder("empty-area");
        let pbf = dir.join("grid.osm.pbf");
        std::fs::write(&pbf, GRID).unwrap();
        let mut roads = Roads::open(&dir.join("roads.db")).unwrap();
        let away = Bounds::around(0.0, 0.0, 1000.0);
        let error = roads.import(&pbf, "grid", "test", Some(away)).unwrap_err();
        assert!(error.is::<EmptyArea>(), "{error:#}");
        assert!(roads.regions().unwrap().is_empty());
        // Without a cut the same words never appear.
        assert!(roads.import(&pbf, "grid", "test", None).is_ok());
    }

    #[test]
    fn an_area_with_too_many_nodes_is_no_cut_and_imports_the_whole_file() {
        let dir = folder("wide-area");
        let pbf = dir.join("grid.osm.pbf");
        std::fs::write(&pbf, GRID).unwrap();
        let mut roads = Roads::open(&dir.join("roads.db")).unwrap();
        // Over the (test) limit of 5 nodes: the whole grid is inside.
        let world = Bounds::around(47.0, 8.0, 100_000.0);
        let region = roads.import(&pbf, "wide", "test", Some(world)).unwrap();
        assert!(!region.area);
        assert_eq!(region.ways as i64, ways_count(&roads));
        assert!(region.ways > 1);
    }

    #[test]
    fn a_broken_file_is_a_clear_error_and_changes_nothing() {
        let (mut roads, dir) = imported("broken", &[("grid", GRID)]);
        let cut = dir.join("cut.osm.pbf");
        std::fs::write(&cut, &GRID[..GRID.len() - 40]).unwrap();
        let error = format!(
            "{:#}",
            roads.import(&cut, "grid", "test", None).unwrap_err()
        );
        assert!(error.contains("not a readable .osm.pbf"), "{error}");
        let text = dir.join("text.osm.pbf");
        std::fs::write(&text, "<osm></osm>").unwrap();
        assert!(roads.import(&text, "text", "test", None).is_err());
        assert!(
            roads
                .import(&dir.join("none.osm.pbf"), "none", "test", None)
                .is_err()
        );
        assert_eq!(roads.regions().unwrap().len(), 1);
        assert_eq!(ways_count(&roads), 9);
    }

    #[test]
    fn an_older_roads_db_gains_the_download_columns() {
        let dir = folder("columns");
        let path = dir.join("roads.db");
        Connection::open(&path)
            .unwrap()
            .execute_batch(
                "CREATE TABLE regions (name TEXT PRIMARY KEY, source TEXT NOT NULL,
                 south REAL NOT NULL, west REAL NOT NULL, north REAL NOT NULL, east REAL NOT NULL,
                 data_unix INTEGER, imported_unix INTEGER NOT NULL, file_bytes INTEGER NOT NULL);
                 INSERT INTO regions VALUES ('old', 'old.osm.pbf', 0, 0, 1, 1, NULL, 5, 9);",
            )
            .unwrap();
        let roads = Roads::open(&path).unwrap();
        let old = &roads.regions().unwrap()[0];
        assert!(!old.area && !old.downloaded() && old.remote_unix.is_none());
        assert_eq!(old.data_time(), 5);
        roads.checked("old", 7, Some(6), true).unwrap();
        roads.checked("old", 8, Some(9), false).unwrap();
        let old = &roads.regions().unwrap()[0];
        assert_eq!(
            (old.remote_unix, old.checked_unix, old.newer_unix),
            (Some(6), Some(8), Some(9))
        );
    }
}
