//! Rider-selected starts are distinct from Home (the preferred map view).
use crate::{Home, Store};
use anyhow::{Result, ensure};
use rusqlite::params;
use serde::Serialize;

#[derive(Debug, Serialize)]
pub struct Place {
    id: i64,
    #[serde(flatten)]
    point: Home,
    preferred: bool,
}

impl Store {
    fn ensure_places(&self) -> Result<()> {
        self.db.execute_batch(
            "CREATE TABLE IF NOT EXISTS places (
             id INTEGER PRIMARY KEY, name TEXT NOT NULL, lat REAL NOT NULL, lng REAL NOT NULL,
             preferred INTEGER NOT NULL DEFAULT 0);
             CREATE UNIQUE INDEX IF NOT EXISTS one_default ON places(preferred) WHERE preferred=1;",
        )?;
        Ok(())
    }

    pub fn places(&self) -> Result<Vec<Place>> {
        self.ensure_places()?;
        let mut query = self.db.prepare("SELECT id,name,lat,lng,preferred FROM places ORDER BY preferred DESC,name COLLATE NOCASE,id")?;
        Ok(query
            .query_map([], |r| {
                Ok(Place {
                    id: r.get(0)?,
                    point: Home {
                        name: r.get(1)?,
                        lat: r.get(2)?,
                        lng: r.get(3)?,
                    },
                    preferred: r.get(4)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?)
    }

    /// Setting a default and clearing its predecessor must be atomic, including on failure.
    pub fn save_place(&mut self, id: Option<i64>, point: Home, preferred: bool) -> Result<()> {
        let name = point.name.trim();
        ensure!(
            !name.is_empty() && name.chars().count() <= 80 && !name.chars().any(char::is_control),
            "Use a place name of 1–80 characters."
        );
        ensure!(
            (-85.0..=85.0).contains(&point.lat) && (-180.0..=180.0).contains(&point.lng),
            "This place is outside the ride map."
        );
        self.ensure_places()?;
        let tx = self.db.transaction()?;
        if preferred {
            tx.execute("UPDATE places SET preferred=0 WHERE preferred=1", [])?;
        }
        let args = params![name, point.lat, point.lng, preferred];
        if let Some(id) = id {
            ensure!(
                tx.execute(
                    "UPDATE places SET name=?1, lat=?2, lng=?3, preferred=?4 WHERE id=?5",
                    params![name, point.lat, point.lng, preferred, id]
                )? == 1,
                "Place no longer exists."
            );
        } else {
            tx.execute(
                "INSERT INTO places(name,lat,lng,preferred) VALUES(?,?,?,?)",
                args,
            )?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete_place(&self, id: i64) -> Result<()> {
        self.ensure_places()?;
        self.db.execute("DELETE FROM places WHERE id=?1", [id])?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn places_have_one_explicit_default_and_leave_home_alone() {
        let mut s = Store::open(std::path::Path::new(":memory:")).unwrap();
        let home = Home {
            name: "Home".into(),
            lat: 53.,
            lng: 8.,
        };
        s.save_home(Some(&home)).unwrap();
        assert!(s.places().unwrap().is_empty());
        s.save_place(None, home.clone(), true).unwrap();
        let park = Home {
            name: "Park".into(),
            lat: 50.,
            lng: 9.,
        };
        s.save_place(None, park.clone(), true).unwrap();
        assert!(s.save_place(Some(500), home.clone(), true).is_err());
        let rows = s.places().unwrap();
        assert_eq!(rows[0].point, park);
        assert!(rows[0].preferred && !rows[1].preferred);
        s.save_place(
            Some(rows[0].id),
            Home {
                name: "Hill".into(),
                lat: 49.,
                lng: 10.,
            },
            true,
        )
        .unwrap();
        assert_eq!(s.places().unwrap()[0].point.name, "Hill");
        s.delete_place(rows[0].id).unwrap();
        assert!(!s.places().unwrap()[0].preferred);
        assert!(
            s.save_place(
                None,
                Home {
                    lat: 90.,
                    ..home.clone()
                },
                true
            )
            .is_err()
        );
        assert_eq!(s.settings().unwrap().home, Some(home));
    }
}
