//! Native GeoPackage edit and conversion fixtures.

use super::{Project, Session, new_session};
use serde_json::json;

pub struct GpkgRegressionFixture {
    pub dir: std::path::PathBuf,
}

impl GpkgRegressionFixture {
    pub fn new(name: &str) -> Self {
        let serial = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
        let dir = std::env::temp_dir().join(format!("rustgis-gpkg-{name}-{}-{serial}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let fixture = Self { dir };
        let db = rusqlite::Connection::open(fixture.path()).unwrap();
        // No AUTOINCREMENT or R-tree triggers: external deletion and column renames exercise
        // ordinary INTEGER PRIMARY KEY tables, not the export writer's schema.
        db.execute_batch(
            "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY, organization TEXT,
                 organization_coordsys_id INTEGER, definition TEXT, description TEXT);
             INSERT INTO gpkg_spatial_ref_sys VALUES ('WGS 84', 4326, 'EPSG', 4326, '', '');
             CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT, identifier TEXT,
                 description TEXT, last_change TEXT, min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
             INSERT INTO gpkg_contents (table_name, data_type, srs_id, last_change) VALUES ('roads', 'features', 4326, '2000-01-01T00:00:00.000Z');
             CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, geometry_type_name TEXT,
                 srs_id INTEGER, z TINYINT, m TINYINT);
             INSERT INTO gpkg_geometry_columns VALUES ('roads', 'geom', 'POINT', 4326, 0, 0);
             CREATE TABLE roads (fid INTEGER PRIMARY KEY, geom BLOB, name TEXT, lanes INTEGER DEFAULT 2);",
        )
        .unwrap();
        for (key, name) in [(1, "a"), (2, "b"), (3, "c")] {
            db.execute(
                "INSERT INTO roads (fid, geom, name) VALUES (?1, ?2, ?3)",
                rusqlite::params![key, Self::point_blob(f64::from(key), 20.0), name],
            )
            .unwrap();
        }
        fixture
    }

    pub fn path(&self) -> std::path::PathBuf {
        self.dir.join("roads.gpkg")
    }

    pub fn point_blob(x: f64, y: f64) -> Vec<u8> {
        let mut blob = b"GP\x00\x03".to_vec();
        blob.extend_from_slice(&4326i32.to_le_bytes());
        for ordinate in [x, x, y, y] {
            blob.extend_from_slice(&ordinate.to_le_bytes());
        }
        blob.push(1);
        blob.extend_from_slice(&1u32.to_le_bytes());
        blob.extend_from_slice(&x.to_le_bytes());
        blob.extend_from_slice(&y.to_le_bytes());
        blob
    }

    pub fn session(&self) -> Session {
        let mut s = new_session(Project::default());
        let loaded = s.run("gpkg.addLayer", &json!({"path": self.path(), "table": "roads", "name": "R"})).unwrap();
        assert_eq!(loaded["features"], 3);
        s.map_mut().editing.settings.enabled = true;
        s
    }
}

impl Drop for GpkgRegressionFixture {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

/// Checks for pending edits on the fixture layer in an already-isolated session.
pub fn assert_gpkg_regression_clean(s: &mut Session) {
    let pending = s.run("gpkg.pendingEdits", &json!({"layer": "R"})).unwrap();
    assert_eq!((pending["inserts"].as_u64(), pending["updates"].as_u64(), pending["deletes"].as_u64()), (Some(0), Some(0), Some(0)));
}

/// Writes one feature whose geometry collection contains a point and a polygon.
#[cfg(not(target_arch = "wasm32"))]
pub fn write_mixed_collection_gpkg(path: &std::path::Path) {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType, wkb};
    let c = Coord::new;
    let point = Geometry::Point(c(1.0, 2.0));
    let polygon = Geometry::Polygon(vec![vec![vec![c(3.0, 3.0), c(4.0, 3.0), c(4.0, 4.0), c(3.0, 3.0)]]]);
    let mut ds = Dataset::new("c", GeometryType::Point, Vec::new());
    ds.push(Some(point.clone()), Vec::new());
    rustgis_data::source::gpkg::write(&ds, path).unwrap();
    {
        let db = rusqlite::Connection::open(path).unwrap();
        // The file's spatial index triggers call functions this connection lacks.
        let sql = "SELECT name FROM sqlite_master WHERE type = 'trigger' AND tbl_name = 'c'";
        let triggers: Vec<String> = db.prepare(sql).unwrap().query_map([], |r| r.get(0)).unwrap().map(Result::unwrap).collect();
        for name in triggers {
            db.execute(&format!("DROP TRIGGER \"{name}\""), []).unwrap();
        }
        // A header without an envelope, then the collection.
        let mut blob = vec![b'G', b'P', 0, 1, 0xE6, 0x10, 0, 0, 1, 7, 0, 0, 0, 2, 0, 0, 0];
        blob.extend(wkb::encode(&point));
        blob.extend(wkb::encode(&polygon));
        db.execute("UPDATE c SET geom = ?1", [blob]).unwrap();
        db.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'GEOMETRYCOLLECTION'", []).unwrap();
    }
}
