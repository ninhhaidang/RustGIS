//! Saving GeoPackage edits and reopening the saved table.

use crate::common::gpkg_regression_fixture::{GpkgRegressionFixture, assert_gpkg_regression_clean};
use crate::common::new_session;
use rustgis_engine::{Project, Session};
use serde_json::json;

/// A map moved past its copy keeps its GeoPackage rows' keys: the copy shares the rows' versions,
/// and a row the original deleted is still the copy's, not a new one to give a fresh key (#2802).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn moving_a_map_past_its_copy_keeps_its_geopackage_keys() {
    let fixture = GpkgRegressionFixture::new("moved-copy");
    let mut s = fixture.session();
    let original = s.project.maps[s.project.active_map].name.clone();
    s.run("map.duplicate", &json!({"name": "Copy"})).unwrap();
    let keys = |s: &Session, map: &str| -> Vec<u64> {
        let m = s.project.maps.iter().find(|m| m.name == map).unwrap();
        m.layer_by_name("R").unwrap().dataset.features.iter().map(|f| f.id).collect()
    };
    let copy_keys = keys(&s, "Copy");
    assert!(copy_keys.contains(&3), "{copy_keys:?}");
    s.run("map.activate", &json!({"name": original})).unwrap();
    let id = s.map().layer_by_name("R").unwrap().id;
    let r3 = s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == 3).unwrap();
    s.map_mut().layer_mut(id).unwrap().selection = vec![r3];
    s.active_layer = Some(id);
    s.run("edit.delete", &json!({})).unwrap();
    s.run("map.move", &json!({"name": "Copy", "to": 0})).unwrap();
    assert_eq!(s.project.maps[0].name, "Copy");
    assert_eq!(keys(&s, "Copy"), copy_keys);
}

/// Edits go back to one local GeoPackage table atomically, without replacing the file or
/// losing columns RustGIS doesn't edit. No external database or program is needed.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_edits_save_back() {
    use rusqlite::functions::FunctionFlags;
    use rusqlite::types::ValueRef;
    use rustgis_data::raster::Crs;
    use rustgis_data::source::{Request, gpkg, open_path};
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType};

    struct Cleanup(std::path::PathBuf);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            // Also clean up if an assertion fails during the read-only check.
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                let _ = std::fs::set_permissions(self.0.join("roads.gpkg"), std::fs::Permissions::from_mode(0o600));
            }
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }
    let serial = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_nanos();
    let dir = std::env::temp_dir().join(format!("rustgis-gpkg-edits-{}-{serial}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let _cleanup = Cleanup(dir.clone());
    let path = dir.join("roads.gpkg");
    let mut roads =
        Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text), Field::new("lanes", FieldType::Integer)]);
    for (i, name) in ["a", "b", "c"].iter().enumerate() {
        let x = 1_000_000.0 + i as f64 * 10_000.0;
        roads.push(
            Some(Geometry::Line(vec![vec![Coord::new(x, 2_000_000.0), Coord::new(x + 1_000.0, 2_002_000.0)]])),
            vec![rustgis_data::Value::Text((*name).into()), rustgis_data::Value::Int(i as i64 + 1)],
        );
    }
    gpkg::write_in(&roads, &path, Crs::from_epsg(3857).unwrap()).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    // Even attribute-only external UPDATEs compile the file's R-tree triggers. Supply their
    // functions on this independent connection too; these fixture blobs all have XY envelopes.
    let flags = FunctionFlags::SQLITE_UTF8 | FunctionFlags::SQLITE_DETERMINISTIC | FunctionFlags::SQLITE_INNOCUOUS;
    db.create_scalar_function("ST_IsEmpty", 1, flags, |ctx| {
        Ok(match ctx.get_raw(0) {
            ValueRef::Blob(b) => b.get(3).map(|f| i64::from(f & 0x10 != 0)),
            _ => None,
        })
    })
    .unwrap();
    for (name, offset) in [("ST_MinX", 8), ("ST_MaxX", 16), ("ST_MinY", 24), ("ST_MaxY", 32)] {
        db.create_scalar_function(name, 1, flags, move |ctx| {
            Ok(match ctx.get_raw(0) {
                ValueRef::Blob(b) => b.get(offset..offset + 8).and_then(|v| v.try_into().ok()).map(f64::from_le_bytes),
                _ => None,
            })
        })
        .unwrap();
    }
    db.execute_batch(
        "ALTER TABLE roads ADD COLUMN photo BLOB;
         UPDATE roads SET photo = x'00ff' WHERE fid = 1;
         ALTER TABLE roads ADD COLUMN seen DATETIME;
         UPDATE roads SET seen = 'soon' WHERE fid = 2;
         UPDATE roads SET seen = '2026-01-01T00:00:00+02:00' WHERE fid = 1;
         CREATE TABLE other (id INTEGER PRIMARY KEY, v TEXT);
         INSERT INTO other VALUES (1, 'keep');
         CREATE TRIGGER no_bad BEFORE INSERT ON roads WHEN NEW.name = 'bad'
             BEGIN SELECT RAISE(ABORT, 'bad name'); END;
         UPDATE gpkg_contents SET last_change = '2000-01-01T00:00:00.000Z' WHERE table_name = 'roads';",
    )
    .unwrap();
    let name_of = |key: i64| -> String { db.query_row("SELECT name FROM roads WHERE fid = ?1", [key], |r| r.get(0)).unwrap() };
    let count = || -> i64 { db.query_row("SELECT count(*) FROM roads", [], |r| r.get(0)).unwrap() };
    let changed_at =
        || -> String { db.query_row("SELECT last_change FROM gpkg_contents WHERE table_name = 'roads'", [], |r| r.get(0)).unwrap() };
    let counts = |s: &mut Session| {
        let r = s.run("gpkg.pendingEdits", &json!({"layer": "R"})).unwrap();
        (r["inserts"].as_u64().unwrap(), r["updates"].as_u64().unwrap(), r["deletes"].as_u64().unwrap())
    };
    let p = json!({"layer": "R"});
    let mut s = new_session(Project::default());
    let mark = s.notice_mark();
    let loaded = s.run("gpkg.addLayer", &json!({"path": path, "table": "roads", "name": "R"})).unwrap();
    assert_eq!((loaded["features"].as_u64(), loaded["matched"].as_u64(), loaded["skipped"].as_u64()), (Some(3), Some(3), Some(0)));
    assert_eq!(loaded["writable"], true);
    // A stored date that isn't one loads as null, said; saving leaves it unless it's edited.
    let said = "R: 1 value isn't a date and was read as empty, in 'seen'; saving leaves them as they are unless they're edited";
    assert!(s.notices_since(mark).iter().any(|n| n.text == said), "{:?}", s.notices_since(mark));
    // Saving can't change a column's type, so a text column isn't converted to dates here.
    let err = s.run("edit.convertField", &json!({"layer": "R", "field": "name", "type": "date"})).unwrap_err();
    assert!(err.contains("saving can't change a column's type"), "{err}");
    let id = loaded["layer"].as_u64().unwrap() as u32;
    let row_of = |s: &Session, key: u64| s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == key).unwrap();
    let ids: Vec<_> = s.map().layer(id).unwrap().dataset.features.iter().map(|f| f.id).collect();
    assert_eq!(ids, vec![1, 2, 3]);
    assert_eq!(s.map().layer(id).unwrap().dataset.crs, Some(Crs::from_epsg(3857).unwrap()));
    assert_eq!(counts(&mut s), (0, 0, 0));
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["saved"], false);
    s.map_mut().editing.settings.enabled = true;

    let r1 = row_of(&s, 1);
    s.run("edit.setValue", &json!({"layer": "R", "row": r1, "field": "name", "value": "renamed"})).unwrap();
    let moved = vec![Coord::new(15.0, 25.0), Coord::new(15.2, 25.3)];
    {
        let r2 = row_of(&s, 2);
        let l = s.map_mut().layer_mut(id).unwrap();
        // The layer holds the table's own Web Mercator coordinates.
        assert_eq!(l.dataset.coord_crs(), Crs::from_epsg(3857).unwrap());
        l.dataset.features.set_geometry(
            r2,
            Some(Geometry::Line(vec![moved.iter().copied().map(rustgis_geom::lonlat_to_merc).collect()])),
            &mut rustgis_data::ZmDrops::default(),
        );
        l.touch_geometry();
    }
    let r3 = row_of(&s, 3);
    s.map_mut().layer_mut(id).unwrap().selection = vec![r3];
    s.active_layer = Some(id);
    s.run("edit.delete", &json!({})).unwrap();
    let new_line = |name: &str| {
        json!({"layer": "R", "geometry": {"type": "LineString", "coordinates": [[13, 22], [13.1, 22.1]]},
            "attributes": {"name": name, "lanes": 4}})
    };
    let added = s.run("edit.addFeature", &new_line("new")).unwrap()["row"].as_u64().unwrap() as usize;
    s.run("edit.setValue", &json!({"layer": "R", "row": added, "field": "seen", "value": "2026-03-05T14:30:00+02:00"})).unwrap();
    // Deleting the highest loaded key must not make the new feature reuse its baseline id.
    let l = s.map().layer(id).unwrap();
    assert_eq!(l.dataset.features.len(), 3);
    assert!(l.dataset.features.iter().any(|f| f.id > 3));
    assert!(!l.dataset.features.iter().any(|f| f.id == 3));
    assert_eq!(counts(&mut s), (1, 2, 1));

    // Saving the project keeps pending edits, not database writes, and stores the file beside
    // it relatively. Reopening restores both the absolute source path and the baseline.
    let project = dir.join("edit.rgis");
    s.run("project.saveAs", &json!({"path": project})).unwrap();
    let saved: Project = serde_json::from_str(&std::fs::read_to_string(&project).unwrap()).unwrap();
    assert!(std::path::Path::new(&saved.maps[0].layers[0].gpkg.as_ref().unwrap().path).is_relative());
    assert_eq!(name_of(1), "a");
    assert_eq!(count(), 3);
    {
        let mut reopened = new_session(Project::default());
        reopened.run("project.open", &json!({"path": project})).unwrap();
        let edit = reopened.map().layer_by_name("R").unwrap().gpkg.as_ref().unwrap();
        assert_eq!(std::fs::canonicalize(&edit.path).unwrap(), std::fs::canonicalize(&path).unwrap());
        assert_eq!(counts(&mut reopened), (1, 2, 1));
    }

    let before = changed_at();
    let mark = s.notice_mark();
    let r = s.run("gpkg.saveEdits", &p).unwrap();
    assert_eq!((r["inserted"].as_u64(), r["updated"].as_u64(), r["deleted"].as_u64()), (Some(1), Some(2), Some(1)), "{r}");
    // The new date-time is saved in UTC, and said. Row 1's stored offset is left as it is (only its
    // name was edited), and isn't counted; the value that wasn't a date is kept.
    let said = "R: roads: 1 date-time was written in UTC, as GeoPackage stores them, without their own offsets, in 'seen'";
    assert!(s.notices_since(mark).iter().any(|n| n.text == said), "{:?}", s.notices_since(mark));
    let seen = |key: i64| -> Option<String> { db.query_row("SELECT seen FROM roads WHERE fid = ?1", [key], |r| r.get(0)).unwrap() };
    assert_eq!(
        (seen(1).as_deref(), seen(2).as_deref(), seen(4).as_deref()),
        (Some("2026-01-01T00:00:00+02:00"), Some("soon"), Some("2026-03-05T12:30:00.000Z"))
    );
    assert_eq!(r["keys"], json!([4]));
    assert!(s.map().layer(id).unwrap().dataset.features.iter().any(|f| f.id == 4));
    assert_eq!(counts(&mut s), (0, 0, 0));
    let row: (String, i64, Vec<u8>) =
        db.query_row("SELECT name, lanes, photo FROM roads WHERE fid = 1", [], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?))).unwrap();
    assert_eq!(row, ("renamed".into(), 1, vec![0, 255]));
    assert_eq!(db.query_row("SELECT count(*) FROM roads WHERE fid = 3", [], |r| r.get::<_, i64>(0)).unwrap(), 0);
    assert_eq!(name_of(4), "new");
    assert_eq!(db.query_row("SELECT v FROM other WHERE id = 1", [], |r| r.get::<_, String>(0)).unwrap(), "keep");
    assert_ne!(changed_at(), before);
    let native: Vec<_> = moved.iter().copied().map(rustgis_geom::lonlat_to_merc).collect();
    let expected = rustgis_geom::Extent::from_points(native[0], native[1]);
    let indexed: (f64, f64, f64, f64) = db
        .query_row("SELECT minx, maxx, miny, maxy FROM rtree_roads_geom WHERE id = 2", [], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?))
        })
        .unwrap();
    for (actual, wanted) in
        [(indexed.0, expected.min_x), (indexed.1, expected.max_x), (indexed.2, expected.min_y), (indexed.3, expected.max_y)]
    {
        // SQLite's R-tree stores outward-rounded float32 bounds.
        assert!((actual - wanted).abs() < wanted.abs() * 1e-6, "{actual} != {wanted}");
    }
    assert_eq!(db.query_row("SELECT count(*) FROM rtree_roads_geom", [], |r| r.get::<_, i64>(0)).unwrap(), 3);
    let bounds: (f64, f64) =
        db.query_row("SELECT max_x, max_y FROM gpkg_contents WHERE table_name = 'roads'", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert!(bounds.0 >= expected.max_x && bounds.1 >= expected.max_y, "{bounds:?}");
    {
        let source = open_path(&path, Some("roads")).unwrap();
        assert_eq!(source.info().crs, "EPSG:3857");
        let batch = source.read(&Request::all()).unwrap();
        assert_eq!(batch.features.len(), 3);
        let f = batch.features.iter().find(|f| f.id == 2).unwrap();
        // Given in the file's system (Web Mercator); placed in longitude/latitude.
        let to = source.coord_crs().to(Crs::LonLat).unwrap();
        let geometry = f.geometry.as_ref().map(|g| to.geometry(g));
        let Some(Geometry::Line(parts)) = &geometry else { panic!("reopened line: {geometry:?}") };
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].len(), moved.len());
        for (a, b) in parts[0].iter().zip(&moved) {
            assert!((a.x - b.x).abs() < 1e-6 && (a.y - b.y).abs() < 1e-6, "{a:?} != {b:?}");
        }
    }
    assert!(s.run("edit.undo", &serde_json::Value::Null).is_ok());
    let e = s.run("gpkg.saveEdits", &p).unwrap_err();
    assert!(e.contains("back before an edit saved"), "{e}");
    assert!(s.run("edit.redo", &serde_json::Value::Null).is_ok());
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["saved"], false);

    // Fingerprints include unchanged attributes, not just the name edited in the layer.
    db.execute("UPDATE roads SET lanes = 9 WHERE fid = 1", []).unwrap();
    let r1 = row_of(&s, 1);
    s.run("edit.setValue", &json!({"layer": "R", "row": r1, "field": "name", "value": "mine"})).unwrap();
    let e = s.run("gpkg.saveEdits", &p).unwrap_err();
    assert!(e.contains("row 1 was changed") && e.contains("roads.gpkg"), "{e}");
    assert_eq!(name_of(1), "renamed");
    assert_eq!(counts(&mut s), (0, 1, 0));
    s.run("gpkg.discardEdits", &p).unwrap();
    db.execute("DELETE FROM roads WHERE fid = 2", []).unwrap();
    let r2 = row_of(&s, 2);
    s.run("edit.setValue", &json!({"layer": "R", "row": r2, "field": "name", "value": "gone"})).unwrap();
    let e = s.run("gpkg.saveEdits", &p).unwrap_err();
    assert!(e.contains("row 2 was deleted"), "{e}");
    assert_eq!(counts(&mut s), (0, 1, 0));

    // An insert rejected by a file-owned trigger rolls back an earlier UPDATE as well.
    s.run("gpkg.discardEdits", &p).unwrap();
    let r1 = row_of(&s, 1);
    s.run("edit.setValue", &json!({"layer": "R", "row": r1, "field": "name", "value": "partial"})).unwrap();
    s.run("edit.addFeature", &new_line("bad")).unwrap();
    let before = changed_at();
    let e = s.run("gpkg.saveEdits", &p).unwrap_err();
    assert!(e.contains("bad name"), "{e}");
    assert_eq!(name_of(1), "renamed");
    assert_eq!(count(), 2);
    assert_eq!(changed_at(), before);
    assert_eq!(counts(&mut s), (1, 1, 0));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let original = std::fs::metadata(&path).unwrap().permissions();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o444)).unwrap();
        let result = s.run("gpkg.saveEdits", &p);
        std::fs::set_permissions(&path, original).unwrap();
        let e = result.unwrap_err();
        assert!(e.contains("read-only"), "{e}");
        assert_eq!(counts(&mut s), (1, 1, 0));
    }
    s.run("gpkg.discardEdits", &p).unwrap();

    // A limit scopes the baseline: rows not loaded are never treated as deletions.
    let one = s.run("gpkg.addLayer", &json!({"path": path, "table": "roads", "limit": 1, "name": "One"})).unwrap();
    assert_eq!((one["features"].as_u64(), one["matched"].as_u64()), (Some(1), Some(2)));
    s.run("edit.setValue", &json!({"layer": "One", "row": 0, "field": "name", "value": "limited"})).unwrap();
    assert_eq!(s.run("gpkg.saveEdits", &json!({"layer": "One"})).unwrap()["updated"], 1);
    assert_eq!(count(), 2);
    assert_eq!(name_of(4), "new");
    assert_eq!(s.run("gpkg.discardEdits", &json!({"layer": "One"})).unwrap()["features"], 1);

    // Required Z and M dimensions forbid changed/new geometry, not attribute-only saves.
    for (sql, name) in [
        ("UPDATE gpkg_geometry_columns SET z = 1, m = 0", "attributes with Z"),
        ("UPDATE gpkg_geometry_columns SET z = 0, m = 1", "attributes with M"),
    ] {
        db.execute(sql, []).unwrap();
        s.run("gpkg.discardEdits", &p).unwrap();
        let r1 = row_of(&s, 1);
        {
            let l = s.map_mut().layer_mut(id).unwrap();
            l.dataset.features.set_geometry(r1, Some(Geometry::Line(vec![moved.clone()])), &mut rustgis_data::ZmDrops::default());
            l.touch_geometry();
        }
        let blob: Vec<u8> = db.query_row("SELECT geom FROM roads WHERE fid = 1", [], |r| r.get(0)).unwrap();
        let e = s.run("gpkg.saveEdits", &p).unwrap_err();
        assert!(e.contains("Z or M"), "{e}");
        assert_eq!(db.query_row("SELECT geom FROM roads WHERE fid = 1", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), blob);
        s.run("gpkg.discardEdits", &p).unwrap();
        s.run("edit.addFeature", &new_line("needs dimensions")).unwrap();
        let e = s.run("gpkg.saveEdits", &p).unwrap_err();
        assert!(e.contains("Z or M"), "{e}");
        assert_eq!(count(), 2);
        s.run("gpkg.discardEdits", &p).unwrap();
        let r1 = row_of(&s, 1);
        s.run("edit.setValue", &json!({"layer": "R", "row": r1, "field": "name", "value": name})).unwrap();
        assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["updated"], 1);
        assert_eq!(name_of(1), name);
        assert_eq!(db.query_row("SELECT geom FROM roads WHERE fid = 1", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), blob);
    }
    for _ in 0..2 {
        let discarded = s.run("gpkg.discardEdits", &p).unwrap();
        assert_eq!((discarded["features"].as_u64(), discarded["matched"].as_u64()), (Some(2), Some(2)));
        assert_eq!(counts(&mut s), (0, 0, 0));
    }
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["saved"], false);

    // A collection of a line and a point loads as the line, said with its code however it is
    // loaded, and a changed shape isn't saved over it.
    db.execute("UPDATE gpkg_geometry_columns SET m = 0, geometry_type_name = 'GEOMETRY'", []).unwrap();
    let blob: Vec<u8> = db.query_row("SELECT geom FROM roads WHERE fid = 1", [], |r| r.get(0)).unwrap();
    let point = rustgis_data::wkb::encode(&Geometry::Point(Coord::new(1_000_000.0, 2_000_000.0)));
    let collection = [&blob[..40], &[1, 7, 0, 0, 0, 2, 0, 0, 0], &blob[40..], &point].concat();
    db.execute("UPDATE roads SET geom = ?1 WHERE fid = 1", [&collection]).unwrap();
    for (command, params) in [("gpkg.discardEdits", p.clone()), ("gpkg.addLayer", json!({"path": path, "table": "roads", "name": "R2"}))] {
        let mark = s.notice_mark();
        s.run(command, &params).unwrap();
        let said = |n: &rustgis_engine::Notice| {
            n.loss() == Some(rustgis_data::loss::LossCode::DroppedGeometry)
                && n.text.contains("1 feature lost parts of its geometry")
                && n.text.ends_with("refuses an edited shape")
        };
        assert_eq!(s.notices_since(mark).iter().filter(|n| said(n)).count(), 1, "{command}: {:?}", s.notices_since(mark));
    }
    let r1 = row_of(&s, 1);
    let l = s.map_mut().layer_mut(id).unwrap();
    l.dataset.features.set_geometry(r1, Some(Geometry::Line(vec![moved.clone()])), &mut rustgis_data::ZmDrops::default());
    l.touch_geometry();
    let e = s.run("gpkg.saveEdits", &p).unwrap_err();
    assert!(e.contains("row 1 has an edited shape"), "{e}");
    assert_eq!(db.query_row("SELECT geom FROM roads WHERE fid = 1", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), collection);

    // However the table is loaded, the notice on curves says what saving does with them.
    let arc = [1_000_000.0, 2_000_000.0, 1_000_005.0, 2_000_005.0, 1_000_010.0, 2_000_000.0_f64].map(f64::to_le_bytes).concat();
    db.execute("UPDATE roads SET geom = ?1 WHERE fid = 1", [&blob]).unwrap();
    let arc = [&[1, 8, 0, 0, 0, 3, 0, 0, 0], &arc[..]].concat();
    let arcs = [&blob[..40], &[1, 11, 0, 0, 0, 2, 0, 0, 0], &arc, &arc].concat();
    db.execute("UPDATE roads SET geom = ?1 WHERE fid = 4", [arcs]).unwrap();
    db.execute("INSERT INTO roads (fid, geom, name) VALUES (5, ?1, 'other')", [&blob]).unwrap();
    let not_whole = |s: &Session, layer: &str| s.map().layer_by_name(layer).unwrap().gpkg.as_ref().unwrap().not_whole.clone();
    let listed = |keys: &[u64]| Some(std::sync::Arc::new(keys.iter().copied().collect()));
    for (command, params) in [("gpkg.discardEdits", p.clone()), ("gpkg.addLayer", json!({"path": path, "table": "roads", "name": "R3"}))] {
        let mark = s.notice_mark();
        s.run(command, &params).unwrap();
        let said = |n: &rustgis_engine::Notice| {
            n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedCurve)
                && n.text.contains("1 feature had curves")
                && n.text.ends_with("refuses an edited shape")
        };
        assert_eq!(s.notices_since(mark).iter().filter(|n| said(n)).count(), 1, "{command}: {:?}", s.notices_since(mark));
        assert_eq!(not_whole(&s, params["name"].as_str().unwrap_or("R")), listed(&[4]), "{command}");
    }

    // Putting the curve's shape, or a piece of it, in another row is refused, as a save could then delete
    // the only curve. Nothing changes, and an edit of another row is saved.
    let stored = || -> Vec<(i64, Vec<u8>)> {
        let mut rows = db.prepare("SELECT fid, geom FROM roads ORDER BY fid").unwrap();
        rows.query_map([], |r| Ok((r.get(0)?, r.get(1)?))).unwrap().map(Result::unwrap).collect()
    };
    let select = |s: &mut Session, keys: &[u64]| {
        let rows = keys.iter().map(|&key| row_of(s, key)).collect();
        s.map_mut().layer_mut(id).unwrap().selection = rows;
    };
    let before = stored();
    let r5 = row_of(&s, 5);
    s.run("edit.setValue", &json!({"layer": "R", "row": r5, "field": "name", "value": "pending"})).unwrap();
    let at = |x: f64, y: f64| rustgis_geom::merc_to_lonlat(Coord::new(1_000_000.0 + x, 2_000_000.0 + y));
    let (top, below) = (at(5.0, 5.0), at(5.0, -5.0));
    for (command, keys, params) in [
        ("edit.merge", &[1, 4][..], json!({})),
        ("edit.cut", &[4], json!({})),
        ("edit.explode", &[1, 4], json!({})),
        ("edit.split", &[4], json!({"lon": top.x, "lat": top.y})),
    ] {
        select(&mut s, keys);
        let e = s.run(command, &params).unwrap_err();
        assert!(e.contains("for feature 4, which"), "{command}: {e}");
        assert_eq!((counts(&mut s), s.clipboard.is_none()), ((0, 1, 0), true), "{command}");
    }
    // Cut Polygon, with a polygon in the curve's row. Its one part isn't refused where nothing would change.
    let layer = s.map().layer(id).unwrap().clone();
    let corners = [(0.0, 0.0), (10.0, 0.0), (10.0, 2.0), (0.0, 2.0), (0.0, 0.0)];
    let ring = corners.map(|(x, y)| Coord::new(1_000_000.0 + x, 2_000_000.0 + y)).to_vec();
    let r4 = row_of(&s, 4);
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    features.set_geometry(r4, Some(Geometry::Polygon(vec![vec![ring]])), &mut rustgis_data::ZmDrops::default());
    assert_eq!(s.run("edit.explode", &json!({})).unwrap_err(), "no selected feature has several parts");
    let across = json!({"line": {"type": "LineString", "coordinates": [[top.x, top.y], [below.x, below.y]]}});
    let e = s.run("edit.cutPolygon", &across).unwrap_err();
    assert!(e.contains("for feature 4, which"), "{e}");
    *s.map_mut().layer_mut(id).unwrap() = layer;
    // The project file keeps the list. In one that hasn't it, any loaded row may be a curve.
    let edit = s.map().layer(id).unwrap().gpkg.clone().unwrap();
    let mut file = serde_json::to_value(&edit).unwrap();
    assert_eq!(serde_json::from_value::<rustgis_map::source::GpkgEdit>(file.clone()).unwrap().not_whole, edit.not_whole);
    file.as_object_mut().unwrap().remove("not_whole");
    s.map_mut().layer_mut(id).unwrap().gpkg = Some(serde_json::from_value(file).unwrap());
    select(&mut s, &[1]);
    assert!(s.run("edit.cut", &json!({})).unwrap_err().contains("use Discard Edits"));
    s.map_mut().layer_mut(id).unwrap().gpkg = Some(edit);
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["updated"], 1);
    assert_eq!((name_of(5).as_str(), stored(), not_whole(&s, "R")), ("pending", before, listed(&[4])));
    // Whole features are merged, and the curve is deleted when asked.
    let added = s.run("edit.addFeature", &new_line("joined")).unwrap()["row"].as_u64().unwrap() as usize;
    s.map_mut().layer_mut(id).unwrap().selection = vec![r5, added];
    s.run("edit.merge", &json!({})).unwrap();
    s.run("gpkg.discardEdits", &p).unwrap();
    select(&mut s, &[4]);
    s.run("edit.delete", &json!({})).unwrap();
    // A row that can't be read may lie anywhere, which the save says of the table's bounds.
    db.execute("INSERT INTO roads (fid, geom) VALUES (6, x'00')", []).unwrap();
    let mark = s.notice_mark();
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["deleted"], 1);
    assert_eq!(s.notices_since(mark).iter().filter(|n| n.text.ends_with("may be missing or not exact")).count(), 1);
    assert_eq!((count(), not_whole(&s, "R")), (3, listed(&[])));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_delete_trigger_restored_rows_rejoin_the_saved_baseline() {
    use rustgis_data::{Coord, Geometry, Value};
    let fixture = GpkgRegressionFixture::new("restored-delete");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER restore_deleted AFTER DELETE ON roads WHEN OLD.fid=1 BEGIN
         INSERT INTO roads(fid,geom,name,lanes) VALUES(OLD.fid,OLD.geom,'restored',9); END;",
    )
    .unwrap();
    let mut s = fixture.session();
    s.run("select.rows", &json!({"layer":"R","rows":[0,1]})).unwrap();
    s.run("edit.delete", &json!({})).unwrap();
    let result = s.run("gpkg.saveEdits", &json!({"layer":"R"})).unwrap();
    assert_eq!(result["deleted"], 1, "only key 2 remained deleted after triggers");
    let layer = s.map().layer_by_name("R").unwrap();
    let mut keys: Vec<_> = layer.dataset.features.iter().map(|f| f.id).collect();
    keys.sort_unstable();
    assert_eq!(keys, vec![1, 3]);
    let row = layer.dataset.features.iter().position(|f| f.id == 1).unwrap();
    assert_eq!(layer.dataset.value(row, layer.dataset.field_index("name").unwrap()), &Value::Text("restored".into()));
    assert_eq!(layer.dataset.value(row, layer.dataset.field_index("lanes").unwrap()), &Value::Int(9));
    assert_eq!(layer.dataset.features[row].geometry, Some(Geometry::Point(Coord::new(1.0, 20.0))));
    assert_gpkg_regression_clean(&mut s);
    s.run("edit.setValue", &json!({"layer":"R","row":row,"field":"name","value":"next"})).unwrap();
    assert_eq!(s.run("gpkg.saveEdits", &json!({"layer":"R"})).unwrap()["updated"], 1);
    let stored: (String, i64) = db.query_row("SELECT name,lanes FROM roads WHERE fid=1", [], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(stored, ("next".into(), 9));
    assert_eq!(db.query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    assert_gpkg_regression_clean(&mut s);
    let project = fixture.dir.join("restored.rgis");
    s.run("project.saveAs", &json!({"path":project})).unwrap();
    let mut reopened = new_session(Project::default());
    reopened.run("project.open", &json!({"path":project})).unwrap();
    assert_gpkg_regression_clean(&mut reopened);
    assert_eq!(reopened.run("gpkg.saveEdits", &json!({"layer":"R"})).unwrap()["saved"], false);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_cross_row_triggers_refresh_residents_without_expanding_scope() {
    use rustgis_data::{Coord, Geometry, Value};
    for deleted in [false, true] {
        let fixture = GpkgRegressionFixture::new("resident-triggers");
        let db = rusqlite::Connection::open(fixture.path()).unwrap();
        let mut s = fixture.session();
        let p = json!({"layer":"R"});
        s.run("edit.addField", &json!({"layer":"R","name":"local","type":"text"})).unwrap();
        for row in 0..3 {
            s.run("edit.setValue", &json!({"layer":"R","row":row,"field":"local","value":format!("local {row}")})).unwrap();
        }
        s.run("gpkg.saveEdits", &p).unwrap();
        assert_gpkg_regression_clean(&mut s);
        s.run("gpkg.addLayer", &json!({"path":fixture.path(),"table":"roads","name":"Other"})).unwrap();
        let action = if deleted {
            "DELETE FROM roads WHERE fid=2;"
        } else {
            "UPDATE roads SET name='intermediate',lanes=8 WHERE fid=2;
             UPDATE roads SET name='trigger result',lanes=9,geom=(SELECT geom FROM roads WHERE fid=3) WHERE fid=2;"
        };
        db.execute_batch(&format!(
            "CREATE TRIGGER affect_resident AFTER UPDATE OF name ON roads WHEN NEW.fid=1 AND NEW.name='save row1' BEGIN
             {action}
             INSERT INTO roads(fid,geom,name) VALUES(4,NEW.geom,'trigger only');
             END;"
        ))
        .unwrap();
        s.run("edit.setValue", &json!({"layer":"R","row":0,"field":"name","value":"save row1"})).unwrap();
        s.run(
            "edit.addFeature",
            &json!({"layer":"R","geometry":{"type":"Point","coordinates":[10,20]},
                "attributes":{"name":"synthetic","local":"new local"}}),
        )
        .unwrap();
        // A surviving selected row follows its identity when an earlier resident disappears.
        s.run("select.rows", &json!({"layer":"R","rows":[2]})).unwrap();
        let saved = s.run("gpkg.saveEdits", &p).unwrap();
        assert_eq!(saved["deleted"], 0, "trigger-only deletions are not submitted deletions");
        let key = saved["keys"][0].as_u64().unwrap();
        assert!(key > 4);
        let layer = s.map().layer_by_name("R").unwrap();
        let ds = &layer.dataset;
        let row_of = |key| ds.features.iter().position(|f| f.id == key).unwrap();
        assert!(!ds.features.iter().any(|f| f.id == 4), "trigger-only inserts must not replace a pending synthetic feature");
        assert_eq!(ds.value(row_of(key), ds.field_index("name").unwrap()), &Value::Text("synthetic".into()));
        assert_eq!(ds.value(row_of(key), ds.field_index("local").unwrap()), &Value::Text("new local".into()));
        assert_eq!(layer.selection, vec![row_of(3)]);
        if deleted {
            assert!(!ds.features.iter().any(|f| f.id == 2));
            assert_eq!(ds.features.len(), 3);
        } else {
            assert_eq!(ds.features.len(), 4);
            assert_eq!(ds.value(row_of(2), ds.field_index("name").unwrap()), &Value::Text("trigger result".into()));
            assert_eq!(ds.value(row_of(2), ds.field_index("lanes").unwrap()), &Value::Int(9));
            assert_eq!(ds.value(row_of(2), ds.field_index("local").unwrap()), &Value::Text("local 1".into()));
            assert_eq!(ds.features[row_of(2)].geometry, Some(Geometry::Point(Coord::new(3.0, 20.0))));
        }
        let other = &s.map().layer_by_name("Other").unwrap().dataset;
        assert_eq!(other.value(1, other.field_index("name").unwrap()), &Value::Text("b".into()));
        assert_eq!(other.features.len(), 3, "saving one copy must not refresh another");
        let next_key = if deleted { 3 } else { 2 };
        let next_row = row_of(next_key);
        assert_gpkg_regression_clean(&mut s);
        s.run("edit.setValue", &json!({"layer":"R","row":next_row,"field":"name","value":"next edit"})).unwrap();
        assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["updated"], 1);
        let stored: (String, i64) =
            db.query_row("SELECT name,lanes FROM roads WHERE fid=?1", [next_key as i64], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
        assert_eq!(stored, ("next edit".into(), if deleted { 2 } else { 9 }));
        assert_gpkg_regression_clean(&mut s);
        let project = fixture.dir.join("residents.rgis");
        s.run("project.saveAs", &json!({"path":project})).unwrap();
        let mut reopened = new_session(Project::default());
        reopened.run("project.open", &json!({"path":project})).unwrap();
        assert_gpkg_regression_clean(&mut reopened);
        assert_eq!(reopened.run("gpkg.saveEdits", &p).unwrap()["saved"], false);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_trigger_snapshots_respect_partial_loaded_scope() {
    let fixture = GpkgRegressionFixture::new("partial-residents");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    db.execute_batch(
        "CREATE TRIGGER affect_unloaded AFTER UPDATE OF name ON roads WHEN NEW.fid=1 BEGIN
         UPDATE roads SET name='outside scope' WHERE fid=2;
         DELETE FROM roads WHERE fid=3;
         INSERT INTO roads(fid,name) VALUES(9,'trigger insert');
         END;",
    )
    .unwrap();
    let mut s = new_session(Project::default());
    s.run("gpkg.addLayer", &json!({"path":fixture.path(),"table":"roads","name":"R","limit":1})).unwrap();
    s.map_mut().editing.settings.enabled = true;
    s.run("edit.setValue", &json!({"layer":"R","row":0,"field":"name","value":"limited"})).unwrap();
    let saved = s.run("gpkg.saveEdits", &json!({"layer":"R"})).unwrap();
    assert_eq!(saved["deleted"], 0);
    let keys: Vec<_> = s.map().layer_by_name("R").unwrap().dataset.features.iter().map(|f| f.id).collect();
    assert_eq!(keys, vec![1]);
    let stored: Vec<(i64, String)> = db
        .prepare("SELECT fid,name FROM roads ORDER BY fid")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    assert_eq!(stored, vec![(1, "limited".into()), (2, "outside scope".into()), (9, "trigger insert".into())]);
    assert_gpkg_regression_clean(&mut s);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_trigger_rebuild_rejects_a_valid_envelope_with_unreadable_wkb() {
    use rustgis_data::{Coord, Geometry};
    let fixture = GpkgRegressionFixture::new("unreadable-enveloped-body");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    let mut bad = GpkgRegressionFixture::point_blob(3.0, 20.0);
    bad.truncate(40);
    bad.push(0);
    db.execute("UPDATE roads SET geom=?1 WHERE fid=3", [&bad]).unwrap();
    db.execute_batch(
        "CREATE VIRTUAL TABLE rtree_roads_geom USING rtree(id,minx,maxx,miny,maxy);
         INSERT INTO rtree_roads_geom VALUES(1,1,1,20,20),(2,2,2,20,20),(3,3,3,20,20);",
    )
    .unwrap();
    let index = || {
        db.prepare("SELECT id,minx,maxx,miny,maxy FROM rtree_roads_geom ORDER BY id")
            .unwrap()
            .query_map([], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, f64>(1)?, r.get::<_, f64>(2)?, r.get::<_, f64>(3)?, r.get::<_, f64>(4)?))
            })
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    let mut s = new_session(Project::default());
    let loaded = s.run("gpkg.addLayer", &json!({"path":fixture.path(),"table":"roads","name":"R"})).unwrap();
    assert_eq!((loaded["features"].as_u64(), loaded["skipped"].as_u64()), (Some(2), Some(1)));
    let id = loaded["layer"].as_u64().unwrap() as u32;
    // Ordinary saves leave the skipped row and its existing index entry untouched.
    s.map_mut().layer_mut(id).unwrap().dataset.features.set_geometry(
        0,
        Some(Geometry::Point(Coord::new(10.0, 20.0))),
        &mut rustgis_data::ZmDrops::default(),
    );
    s.run("gpkg.saveEdits", &json!({"layer":"R"})).unwrap();
    assert_eq!(index().last(), Some(&(3, 3.0, 3.0, 20.0, 20.0)));
    db.execute_batch(
        "CREATE TRIGGER force_rebuild AFTER UPDATE OF name ON roads WHEN NEW.fid=1
         BEGIN UPDATE roads SET lanes=9 WHERE fid=2; END;",
    )
    .unwrap();
    let before_index = index();
    let before_revision: String = db.query_row("SELECT last_change FROM gpkg_contents", [], |r| r.get(0)).unwrap();
    s.map_mut().editing.settings.enabled = true;
    s.run("edit.setValue", &json!({"layer":"R","row":0,"field":"name","value":"must roll back"})).unwrap();
    let error = s.run("gpkg.saveEdits", &json!({"layer":"R"})).unwrap_err();
    assert!(error.contains("stored geometry can't be read"), "{error}");
    assert_eq!(index(), before_index);
    assert_eq!(db.query_row("SELECT last_change FROM gpkg_contents", [], |r| r.get::<_, String>(0)).unwrap(), before_revision);
    assert_eq!(db.query_row("SELECT name FROM roads WHERE fid=1", [], |r| r.get::<_, String>(0)).unwrap(), "a");
    assert_eq!(db.query_row("SELECT lanes FROM roads WHERE fid=2", [], |r| r.get::<_, i64>(0)).unwrap(), 2);
    assert_eq!(db.query_row("SELECT geom FROM roads WHERE fid=3", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), bad);
    assert_eq!(s.run("gpkg.pendingEdits", &json!({"layer":"R"})).unwrap()["updates"], 1);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_template_drops_edit_binding() {
    let fixture = GpkgRegressionFixture::new("template");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    let rows = || {
        db.prepare("SELECT fid, name, lanes, geom FROM roads ORDER BY fid")
            .unwrap()
            .query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?, r.get::<_, i64>(2)?, r.get::<_, Vec<u8>>(3)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let before = rows();
    let mut s = fixture.session();
    let template = fixture.dir.join("roads.rgistemplate");
    let mark = s.notice_mark();
    s.run("project.saveTemplate", &json!({"path": template})).unwrap();
    let notices: Vec<_> = s
        .notices_since(mark)
        .iter()
        .filter(|notice| notice.text.contains("data source reference(s)"))
        .map(|notice| notice.text.as_str())
        .collect();
    assert_eq!(notices, ["2 data source reference(s) left out of the template, which keeps no features"]);
    let mut restored = new_session(Project::default());
    restored.run("project.fromTemplate", &json!({"path": template, "name": "Road setup"})).unwrap();
    let layer = restored.map().layer_by_name("R").unwrap();
    assert!(layer.dataset.features.is_empty());
    assert!(layer.gpkg.is_none());
    let error = restored.run("gpkg.saveEdits", &json!({"layer": "R"})).unwrap_err();
    assert!(error.contains("not a GeoPackage layer loaded for editing"), "{error}");
    assert_eq!(rows(), before, "saving a feature-less template must not delete or modify its original source");
}

/// A row added after the last one is deleted takes a key of its own, in one script as in separate
/// commands: with the deleted row's, saving would write over that row.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_gives_a_new_row_no_key_it_deleted() {
    let delete = "select.rows {\"layer\": \"R\", \"rows\": [ROW]}\nedit.delete {\"layer\": \"R\"}\n";
    let add = "edit.addFeature {\"layer\": \"R\", \"geometry\": {\"type\": \"Point\", \"coordinates\": [9, 0]}, \"attributes\": {\"name\": \"new\"}}\n";
    let back = "project.checkpoint {\"name\": \"a\"}\nDELETEproject.restore {\"name\": \"a\"}\n";
    for script in [format!("{delete}{add}"), format!("{}{delete}{add}", back.replace("DELETE", delete))] {
        let fixture = GpkgRegressionFixture::new("script-key");
        let db = rusqlite::Connection::open(fixture.path()).unwrap();
        let keys = || {
            let mut q = db.prepare("SELECT fid, name FROM roads ORDER BY fid").unwrap();
            q.query_map([], |r| Ok((r.get::<_, i64>(0)?, r.get::<_, String>(1)?))).unwrap().collect::<Result<Vec<_>, _>>().unwrap()
        };
        let before = keys();
        let last = before.last().unwrap().0;
        let mut s = fixture.session();
        s.run("script.run", &json!({"script": script.replace("ROW", &(before.len() - 1).to_string())})).unwrap();
        let pending = s.run("gpkg.pendingEdits", &json!({"layer": "R"})).unwrap();
        assert_eq!((&pending["inserts"], &pending["updates"], &pending["deletes"]), (&json!(1), &json!(0), &json!(1)), "{script}");
        s.run("gpkg.saveEdits", &json!({"layer": "R"})).unwrap();
        let mut want = before[..before.len() - 1].to_vec();
        want.push((last + 1, "new".into()));
        assert_eq!(keys(), want, "{script}");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_stale_project_insert_replay_is_refused() {
    for undo_before_project_save in [false, true] {
        let fixture = GpkgRegressionFixture::new("stale-insert");
        let db = rusqlite::Connection::open(fixture.path()).unwrap();
        let mut s = fixture.session();
        let project = fixture.dir.join("pending.rgis");
        s.run(
            "edit.addFeature",
            &json!({
                "layer": "R", "geometry": {"type": "Point", "coordinates": [10, 20]},
                "attributes": {"name": "one new row"}
            }),
        )
        .unwrap();
        if undo_before_project_save {
            s.run("gpkg.saveEdits", &json!({"layer": "R"})).unwrap();
            assert!(s.run("edit.undo", &serde_json::Value::Null).is_ok());
            s.run("project.saveAs", &json!({"path": project})).unwrap();
        } else {
            s.run("project.saveAs", &json!({"path": project})).unwrap();
            // Pending inserts from a project are safe before their source revision changes.
            let mut fresh = new_session(Project::default());
            fresh.run("project.open", &json!({"path": project})).unwrap();
            assert_eq!(fresh.run("gpkg.saveEdits", &json!({"layer": "R"})).unwrap()["inserted"], 1);
        }
        let mut reopened = new_session(Project::default());
        reopened.run("project.open", &json!({"path": project})).unwrap();
        assert!(reopened.run("gpkg.saveEdits", &json!({"layer": "R"})).is_err());
        assert_eq!(db.query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 4);
        assert_eq!(reopened.run("gpkg.pendingEdits", &json!({"layer": "R"})).unwrap()["inserts"], 1);
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_project_requires_a_baseline_but_allows_an_empty_loaded_table() {
    let fixture = GpkgRegressionFixture::new("required-baseline");
    let mut s = fixture.session();
    let project = fixture.dir.join("missing.rgis");
    s.run("project.saveAs", &json!({"path": project})).unwrap();
    let mut saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&project).unwrap()).unwrap();
    saved["maps"][0]["layers"][0]["gpkg"].as_object_mut().unwrap().remove("versions");
    std::fs::write(&project, serde_json::to_vec(&saved).unwrap()).unwrap();
    assert!(new_session(Project::default()).run("project.open", &json!({"path": project})).is_err());
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    assert_eq!(db.query_row("SELECT count(*) FROM roads", [], |r| r.get::<_, i64>(0)).unwrap(), 3);

    db.execute("DELETE FROM roads", []).unwrap();
    let mut empty = new_session(Project::default());
    empty.run("gpkg.addLayer", &json!({"path": fixture.path(), "table": "roads", "name": "R"})).unwrap();
    empty.map_mut().editing.settings.enabled = true;
    empty
        .run(
            "edit.addFeature",
            &json!({
                "layer": "R", "geometry": {"type": "Point", "coordinates": [10, 20]}, "attributes": {"name": "first"}
            }),
        )
        .unwrap();
    empty.run("project.saveAs", &json!({"path": project})).unwrap();
    let mut reopened = new_session(Project::default());
    reopened.run("project.open", &json!({"path": project})).unwrap();
    assert_eq!(reopened.run("gpkg.saveEdits", &json!({"layer": "R"})).unwrap()["inserted"], 1);
    assert_eq!(db.query_row("SELECT name FROM roads", [], |r| r.get::<_, String>(0)).unwrap(), "first");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_srs_change_refuses_attribute_save_until_discard() {
    let fixture = GpkgRegressionFixture::new("changed-srs");
    let mut s = fixture.session();
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    let before: Vec<u8> = db.query_row("SELECT geom FROM roads WHERE fid = 1", [], |r| r.get(0)).unwrap();
    db.execute("UPDATE gpkg_geometry_columns SET srs_id = 3857", []).unwrap();
    s.run("edit.setValue", &json!({"layer": "R", "row": 0, "field": "name", "value": "pending"})).unwrap();
    assert!(s.run("gpkg.saveEdits", &json!({"layer": "R"})).is_err());
    assert_eq!(db.query_row("SELECT geom FROM roads WHERE fid = 1", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), before);
    assert_eq!(db.query_row("SELECT name FROM roads WHERE fid = 1", [], |r| r.get::<_, String>(0)).unwrap(), "a");
    assert_eq!(s.run("gpkg.pendingEdits", &json!({"layer": "R"})).unwrap()["updates"], 1);
    s.run("gpkg.discardEdits", &json!({"layer": "R"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "R", "row": 0, "field": "name", "value": "after reload"})).unwrap();
    assert_eq!(s.run("gpkg.saveEdits", &json!({"layer": "R"})).unwrap()["updated"], 1);
    assert_eq!(db.query_row("SELECT geom FROM roads WHERE fid = 1", [], |r| r.get::<_, Vec<u8>>(0)).unwrap(), before);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_discard_refreshes_geometry_family_and_visible_point_symbols() {
    let fixture = GpkgRegressionFixture::new("changed-geometry-family");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    db.execute_batch("UPDATE gpkg_geometry_columns SET geometry_type_name = 'LINESTRING'; UPDATE roads SET geom = NULL;").unwrap();
    let mut s = fixture.session();
    db.execute("UPDATE gpkg_geometry_columns SET geometry_type_name = 'POINT'", []).unwrap();
    db.execute("UPDATE roads SET geom = ?1 WHERE fid = 1", [GpkgRegressionFixture::point_blob(10.0, 20.0)]).unwrap();
    s.run("gpkg.discardEdits", &json!({"layer": "R"})).unwrap();
    let layer = s.map().layer_by_name("R").unwrap();
    assert_eq!(layer.geometry_type(), rustgis_data::GeometryType::Point);
    assert!(layer.renderer.base_symbol().size > 0.0, "reloaded point features need visible markers");
    s.run(
        "edit.addFeature",
        &json!({
            "layer": "R", "geometry": {"type": "Point", "coordinates": [11, 21]}, "attributes": {"name": "new point"}
        }),
    )
    .unwrap();
    assert_eq!(s.run("gpkg.saveEdits", &json!({"layer": "R"})).unwrap()["inserted"], 1);
    let stored: Vec<u8> = db.query_row("SELECT geom FROM roads WHERE name = 'new point'", [], |r| r.get(0)).unwrap();
    assert_eq!(rustgis_data::wkb::decode(&stored[40..]), Some(rustgis_data::Geometry::Point(rustgis_data::Coord::new(11.0, 21.0))));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_saved_defaults_and_trigger_values_become_baseline() {
    use rustgis_data::source::{Request, open_path};
    use rustgis_data::{Coord, Geometry, Value};

    let fixture = GpkgRegressionFixture::new("stored-values");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    let mut s = fixture.session();
    let p = json!({"layer": "R"});
    let add = |name: &str| json!({"layer": "R", "geometry": {"type": "Point", "coordinates": [10, 20]}, "attributes": {"name": name}});
    let row_of = |s: &Session, key: u64| s.map().layer_by_name("R").unwrap().dataset.features.iter().position(|f| f.id == key).unwrap();
    let lanes_of = |s: &Session, key: u64| {
        let dataset = &s.map().layer_by_name("R").unwrap().dataset;
        dataset.value(row_of(s, key), dataset.field_index("lanes").unwrap()).to_value()
    };
    let name_of = |s: &Session, key: u64| {
        let dataset = &s.map().layer_by_name("R").unwrap().dataset;
        dataset.value(row_of(s, key), dataset.field_index("name").unwrap()).to_value()
    };
    let geometry_of = |s: &Session, key: u64| s.map().layer_by_name("R").unwrap().dataset.features[row_of(s, key)].geometry.clone();
    let stored_lanes = |key: u64| -> i64 { db.query_row("SELECT lanes FROM roads WHERE fid = ?1", [key as i64], |r| r.get(0)).unwrap() };

    s.run("edit.addFeature", &add("default")).unwrap();
    let saved = s.run("gpkg.saveEdits", &p).unwrap();
    let default_key = saved["keys"][0].as_u64().unwrap();
    assert_eq!(lanes_of(&s, default_key), Value::Int(2), "omitted attributes must reflect SQLite defaults after saving");
    assert_eq!(stored_lanes(default_key), 2);
    assert_gpkg_regression_clean(&mut s);
    let row = row_of(&s, default_key);
    s.run("edit.setValue", &json!({"layer": "R", "row": row, "field": "name", "value": "default renamed"})).unwrap();
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["updated"], 1);
    assert_eq!(stored_lanes(default_key), 2, "a later name edit must not replace the stored default with NULL");
    assert_gpkg_regression_clean(&mut s);

    db.execute_batch("CREATE TABLE normalized_shapes (kind TEXT PRIMARY KEY, geom BLOB);").unwrap();
    for (kind, x, y) in [("insert", 30.0, 40.0), ("update", 31.0, 41.0)] {
        db.execute("INSERT INTO normalized_shapes VALUES (?1, ?2)", rusqlite::params![kind, GpkgRegressionFixture::point_blob(x, y)])
            .unwrap();
    }
    db.execute_batch(
        "CREATE TRIGGER normalize_insert AFTER INSERT ON roads BEGIN
             UPDATE roads SET name = upper(trim(NEW.name)), lanes = 7,
                 geom = (SELECT geom FROM normalized_shapes WHERE kind = 'insert') WHERE fid = NEW.fid;
         END;
         CREATE TRIGGER normalize_update AFTER UPDATE OF name ON roads
             WHEN NEW.name != upper(trim(NEW.name)) BEGIN
             UPDATE roads SET name = upper(trim(NEW.name)), lanes = NEW.lanes + 1,
                 geom = (SELECT geom FROM normalized_shapes WHERE kind = 'update') WHERE fid = NEW.fid;
         END;",
    )
    .unwrap();
    s.run("edit.addFeature", &add(" inserted ")).unwrap();
    let key = s.run("gpkg.saveEdits", &p).unwrap()["keys"][0].as_u64().unwrap();
    assert_eq!(name_of(&s, key), Value::Text("INSERTED".into()));
    assert_eq!(lanes_of(&s, key), Value::Int(7));
    assert_eq!(geometry_of(&s, key), Some(Geometry::Point(Coord::new(30.0, 40.0))));
    assert_gpkg_regression_clean(&mut s);

    let row = row_of(&s, key);
    s.run("edit.setValue", &json!({"layer": "R", "row": row, "field": "name", "value": " updated "})).unwrap();
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["updated"], 1);
    assert_eq!(name_of(&s, key), Value::Text("UPDATED".into()));
    assert_eq!(lanes_of(&s, key), Value::Int(8));
    assert_eq!(geometry_of(&s, key), Some(Geometry::Point(Coord::new(31.0, 41.0))));
    assert_gpkg_regression_clean(&mut s);

    let row = row_of(&s, key);
    s.run("edit.setValue", &json!({"layer": "R", "row": row, "field": "name", "value": "NEXT"})).unwrap();
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["updated"], 1);
    let stored: (String, i64) =
        db.query_row("SELECT name, lanes FROM roads WHERE fid = ?1", [key as i64], |r| Ok((r.get(0)?, r.get(1)?))).unwrap();
    assert_eq!(stored, ("NEXT".into(), 8), "an ordinary later edit must retain trigger-normalized attributes");
    let batch = open_path(&fixture.path(), Some("roads")).unwrap().read(&Request::all()).unwrap();
    assert_eq!(
        batch.features.iter().find(|f| f.id == key).unwrap().geometry,
        Some(Geometry::Point(Coord::new(31.0, 41.0))),
        "an ordinary later edit must retain trigger-normalized geometry",
    );
    assert_gpkg_regression_clean(&mut s);
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["saved"], false);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_insert_reserves_externally_deleted_loaded_keys() {
    use rustgis_data::Value;

    let fixture = GpkgRegressionFixture::new("reserved-keys");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    let mut s = fixture.session();
    let p = json!({"layer": "R"});
    db.execute("DELETE FROM roads WHERE fid = 3", []).unwrap();
    s.run("edit.addFeature", &json!({"layer": "R", "geometry": {"type": "Point", "coordinates": [10, 20]}, "attributes": {"name": "new"}}))
        .unwrap();
    let saved = s.run("gpkg.saveEdits", &p).unwrap();
    let key = saved["keys"][0].as_u64().unwrap();
    assert!(key > 3, "a newly committed row must not alias the externally deleted loaded key: {saved}");
    {
        let dataset = &s.map().layer_by_name("R").unwrap().dataset;
        assert_eq!(dataset.features.len(), 4);
        let ids: std::collections::HashSet<_> = dataset.features.iter().map(|f| f.id).collect();
        assert_eq!(ids.len(), 4, "the unchanged stale feature and inserted feature must remain distinguishable");
        let name = dataset.field_index("name").unwrap();
        assert_eq!(dataset.features.iter().find(|f| f.id == 3).unwrap().attrs[name], Value::Text("c".into()));
        assert_eq!(dataset.features.iter().find(|f| f.id == key).unwrap().attrs[name], Value::Text("new".into()));
    }
    assert_gpkg_regression_clean(&mut s);
    for _ in 0..2 {
        assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["saved"], false, "saving again must not insert a phantom duplicate");
    }
    let rows: Vec<(i64, String)> = db
        .prepare("SELECT fid, name FROM roads ORDER BY fid")
        .unwrap()
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap();
    assert_eq!(rows, vec![(1, "a".into()), (2, "b".into()), (key as i64, "new".into())]);
    assert_eq!(s.run("gpkg.discardEdits", &p).unwrap()["features"], 3);
    let features = &s.map().layer_by_name("R").unwrap().dataset.features;
    assert!(!features.iter().any(|f| f.id == 3));
    assert!(features.iter().any(|f| f.id == key));
    assert_gpkg_regression_clean(&mut s);
}

/// The declaration is compared with the one loaded, not with a table reopened just before saving.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_command_save_refuses_a_declaration_changed_since_loading() {
    for (mutation, label) in [
        ("UPDATE gpkg_geometry_columns SET geometry_type_name = 'MULTIPOINT'", "type"),
        ("UPDATE gpkg_geometry_columns SET z = 1", "z"),
        ("UPDATE gpkg_geometry_columns SET m = 1", "m"),
    ] {
        let fixture = GpkgRegressionFixture::new(&format!("declaration-{label}"));
        let db = rusqlite::Connection::open(fixture.path()).unwrap();
        let name_of = || -> String { db.query_row("SELECT name FROM roads WHERE fid = 1", [], |r| r.get(0)).unwrap() };
        let mut s = fixture.session();
        let p = json!({"layer": "R"});
        db.execute(mutation, []).unwrap();
        s.run("edit.setValue", &json!({"layer": "R", "row": 0, "field": "name", "value": "must not save"})).unwrap();
        let e = s.run("gpkg.saveEdits", &p).unwrap_err();
        assert!(e.contains("changed shape"), "{label}: {e}");
        assert_eq!(name_of(), "a", "{label}");
        // Discard reloads the current declaration, after which attribute saves work again.
        s.run("gpkg.discardEdits", &p).unwrap();
        s.run("edit.setValue", &json!({"layer": "R", "row": 0, "field": "name", "value": "after reload"})).unwrap();
        assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["updated"], 1, "{label}");
        assert_eq!(name_of(), "after reload", "{label}");
    }
}

/// Reopened projects keep exact coordinates (no edits appear, nothing is rewritten), and the
/// globe locator's simplified sketches can't be saved over the source.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_reopened_polygons_stay_clean_and_locator_sketches_are_unbound() {
    use rustgis_data::raster::Crs;
    use rustgis_data::source::gpkg;
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};

    let fixture = GpkgRegressionFixture::new("locator-sketch");
    let path = fixture.dir.join("parcels.gpkg");
    let mut data = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for k in 1..=3 {
        let centre = 10.0 * f64::from(k);
        // Many irregular vertices: coordinates whose shortest decimal form needs exact parsing.
        let ring = (0..=64)
            .map(|i| {
                let j = i % 64;
                let a = std::f64::consts::TAU * f64::from(j) / 64.0;
                Coord::new(centre + 5.0 * a.cos() + 0.01 * f64::from(j % 3), centre + 5.0 * a.sin())
            })
            .collect();
        data.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(format!("p{k}"))]);
    }
    gpkg::write_in(&data, &path, Crs::LonLat).unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let blobs = || -> Vec<Vec<u8>> {
        db.prepare("SELECT geom FROM parcels ORDER BY fid").unwrap().query_map([], |r| r.get(0)).unwrap().collect::<Result<_, _>>().unwrap()
    };
    let before = blobs();
    let mut s = new_session(Project::default());
    s.run("gpkg.addLayer", &json!({"path": path, "table": "parcels", "name": "P"})).unwrap();
    let project = fixture.dir.join("parcels.rgis");
    s.run("project.saveAs", &json!({"path": project})).unwrap();

    let mut s = new_session(Project::default());
    s.run("project.open", &json!({"path": project})).unwrap();
    s.map_mut().editing.settings.enabled = true;
    let p = json!({"layer": "P"});
    let pending = s.run("gpkg.pendingEdits", &p).unwrap();
    assert_eq!((pending["inserts"].as_u64(), pending["updates"].as_u64(), pending["deletes"].as_u64()), (Some(0), Some(0), Some(0)));
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["saved"], false);
    assert_eq!(blobs(), before, "reopening a project must not rewrite untouched rows");

    let locator = s.run("layout.publication", &json!({"locator": "globe"})).unwrap()["locator"].as_str().unwrap().to_string();
    let sketch = s.project.maps.iter().find(|m| m.name == locator).unwrap();
    let layer = sketch.layer_by_name("P").unwrap();
    assert!(layer.gpkg.is_none() && layer.postgis.is_none(), "a simplified sketch must not keep the source binding");
    s.run("map.activate", &json!({"name": locator})).unwrap();
    let e = s.run("gpkg.saveEdits", &p).unwrap_err();
    assert!(e.contains("not a GeoPackage layer loaded for editing"), "{e}");
    assert_eq!(blobs(), before);
}

/// A layer bound to both sources (a hand-made project) reserves both baselines' keys.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_new_features_avoid_keys_of_either_bound_baseline() {
    let fixture = GpkgRegressionFixture::new("dual-binding");
    let mut s = fixture.session();
    let id = s.map().layer_by_name("R").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().postgis = Some(rustgis_map::source::PostgisEdit {
        origin: rustgis_map::source::PostgisOrigin {
            database: "postgres:host=127.0.0.1 port=1 dbname=gis".into(),
            table: "roads".into(),
            family: None,
            crs: None,
        },
        key: "fid".into(),
        srid: 4326,
        writable: false,
        condition: None,
        limit: 0,
        versions: Default::default(),
    });
    let r3 = s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == 3).unwrap();
    s.map_mut().layer_mut(id).unwrap().selection = vec![r3];
    s.active_layer = Some(id);
    s.run("edit.delete", &json!({})).unwrap();
    s.run("edit.addFeature", &json!({"layer": "R", "geometry": {"type": "Point", "coordinates": [10, 20]}})).unwrap();
    let ids: Vec<u64> = s.map().layer(id).unwrap().dataset.features.iter().map(|f| f.id).collect();
    assert!(!ids.contains(&3), "a new feature must not take the GeoPackage key it deleted: {ids:?}");
    assert!(ids.iter().any(|&k| k > 3), "{ids:?}");
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_discard_refreshes_renamed_key_and_geometry() {
    use rustgis_data::source::{Request, open_path};
    use rustgis_data::{Coord, Geometry};

    let fixture = GpkgRegressionFixture::new("renamed-columns");
    let db = rusqlite::Connection::open(fixture.path()).unwrap();
    let mut s = fixture.session();
    let p = json!({"layer": "R"});
    db.execute_batch(
        "ALTER TABLE roads RENAME COLUMN fid TO id;
         ALTER TABLE roads RENAME COLUMN geom TO shape;
         UPDATE gpkg_geometry_columns SET column_name = 'shape' WHERE table_name = 'roads';",
    )
    .unwrap();
    assert_eq!(s.run("gpkg.discardEdits", &p).unwrap()["features"], 3);
    let layer = s.map().layer_by_name("R").unwrap();
    let binding = layer.gpkg.as_ref().unwrap();
    assert_eq!(binding.key, "id");
    assert_eq!(binding.geometry, "shape");
    let id = layer.id;
    let row = layer.dataset.features.iter().position(|f| f.id == 1).unwrap();
    s.run("edit.setValue", &json!({"layer": "R", "row": row, "field": "name", "value": "renamed columns work"})).unwrap();
    let moved = Geometry::Point(Coord::new(15.0, 25.0));
    {
        let layer = s.map_mut().layer_mut(id).unwrap();
        layer.dataset.features.set_geometry(row, Some(moved.clone()), &mut rustgis_data::ZmDrops::default());
        layer.touch_geometry();
    }
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["updated"], 1);
    assert_eq!(db.query_row("SELECT name FROM roads WHERE id = 1", [], |r| r.get::<_, String>(0)).unwrap(), "renamed columns work");
    let batch = open_path(&fixture.path(), Some("roads")).unwrap().read(&Request::all()).unwrap();
    assert_eq!(batch.features.iter().find(|f| f.id == 1).unwrap().geometry, Some(moved));
    assert_eq!(batch.features.len(), 3);
    assert_gpkg_regression_clean(&mut s);
    assert_eq!(s.run("gpkg.saveEdits", &p).unwrap()["saved"], false);
}

/// A layer read in place from a table Save Edits wrote counts the rows the table now has (#5796).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn save_edits_recounts_a_streamed_layer_of_the_same_table() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let path = std::env::temp_dir().join(format!("rustgis-5796-{}.gpkg", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut ds = Dataset::new("sites", GeometryType::Point, Vec::new());
    for x in [1.0, 2.0, 3.0] {
        ds.push(Some(Geometry::Point(Coord::new(x, 1.0))), Vec::new());
    }
    rustgis_data::source::gpkg::write(&ds, &path).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "streamed"})).unwrap();
    s.run("gpkg.addLayer", &json!({"path": path.display().to_string(), "table": "sites", "name": "edited"})).unwrap();
    s.map_mut().editing.settings.enabled = true;
    let count = |s: &Session, name: &str| s.map().layer_by_name(name).unwrap().feature_count();
    assert_eq!(count(&s, "streamed"), Some(3));
    let edited = s.map().layer_by_name("edited").unwrap().id;
    s.map_mut().layer_mut(edited).unwrap().selection = vec![0];
    s.active_layer = Some(edited);
    s.run("edit.delete", &json!({})).unwrap();
    s.run("gpkg.saveEdits", &json!({"layer": "edited"})).unwrap();
    assert_eq!(count(&s, "streamed"), Some(2));
    assert_eq!(s.map().layer_by_name("streamed").unwrap().source.as_ref().unwrap().saved_count, Some(2));
    // A reload afterwards has nothing missing to report.
    let mark = s.notice_mark();
    s.run("layer.reloadData", &json!({"layer": "streamed"})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("before reloading")), "{:?}", s.notices_since(mark));
    assert_eq!(count(&s, "streamed"), Some(2));
    // An added row counts too.
    s.run("edit.addFeature", &json!({"layer": "edited", "geometry": {"type": "Point", "coordinates": [4.0, 1.0]}})).unwrap();
    s.run("gpkg.saveEdits", &json!({"layer": "edited"})).unwrap();
    assert_eq!(count(&s, "streamed"), Some(3));
    let _ = std::fs::remove_file(&path);
}

/// A layer naming no table reads the file's first: a save to another one leaves its count, and a
/// view that samples it counts what the save left (#5796).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn save_edits_leaves_the_count_of_a_streamed_layer_of_another_table() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let path = std::env::temp_dir().join(format!("rustgis-5796-two-{}.gpkg", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut ds = Dataset::new("first", GeometryType::Point, Vec::new());
    for x in [1.0, 2.0, 3.0] {
        ds.push(Some(Geometry::Point(Coord::new(x, 1.0))), Vec::new());
    }
    rustgis_data::source::gpkg::write(&ds, &path).unwrap();
    let second = rustgis_data::io::GpkgTable { mode: rustgis_data::io::GpkgMode::AddTable, name: Some("second".into()) };
    rustgis_data::source::gpkg::write_table_in(&ds, &path, rustgis_data::raster::Crs::LonLat, &second).unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "streamed"})).unwrap();
    let streamed = s.map().layer_by_name("streamed").unwrap().id;
    s.map_mut().layer_mut(streamed).unwrap().source.as_mut().unwrap().table = None;
    s.run("gpkg.addLayer", &json!({"path": path.display().to_string(), "table": "second", "name": "edited"})).unwrap();
    s.map_mut().editing.settings.enabled = true;
    let edited = s.map().layer_by_name("edited").unwrap().id;
    s.map_mut().layer_mut(edited).unwrap().selection = vec![0];
    s.active_layer = Some(edited);
    s.run("edit.delete", &json!({})).unwrap();
    s.run("gpkg.saveEdits", &json!({"layer": "edited"})).unwrap();
    assert_eq!(s.map().layer_by_name("streamed").unwrap().feature_count(), Some(3));
    let _ = std::fs::remove_file(&path);
}

/// The count follows what the save did to the table, a row its trigger deleted included (#5796).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn save_edits_counts_the_rows_a_trigger_removed() {
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
    let path = std::env::temp_dir().join(format!("rustgis-5796-trigger-{}.gpkg", std::process::id()));
    let _ = std::fs::remove_file(&path);
    let mut ds = Dataset::new("sites", GeometryType::Point, Vec::new());
    for x in [1.0, 2.0, 3.0] {
        ds.push(Some(Geometry::Point(Coord::new(x, 1.0))), Vec::new());
    }
    rustgis_data::source::gpkg::write(&ds, &path).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TRIGGER capped AFTER INSERT ON sites BEGIN DELETE FROM sites WHERE fid = 1; END;")
        .unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "streamed"})).unwrap();
    s.run("gpkg.addLayer", &json!({"path": path.display().to_string(), "table": "sites", "name": "edited"})).unwrap();
    s.map_mut().editing.settings.enabled = true;
    s.run("edit.addFeature", &json!({"layer": "edited", "geometry": {"type": "Point", "coordinates": [4.0, 1.0]}})).unwrap();
    s.run("gpkg.saveEdits", &json!({"layer": "edited"})).unwrap();
    assert_eq!(s.map().layer_by_name("streamed").unwrap().feature_count(), Some(3));
    let _ = std::fs::remove_file(&path);
}
