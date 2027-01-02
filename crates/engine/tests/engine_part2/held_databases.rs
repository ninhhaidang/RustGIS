//! Database tables and GeoPackage edit sessions held in their own coordinate system (#2032
//! C2f-2): read as the table holds it, and edits written back into it, without a round trip
//! through longitude/latitude.

use rustgis_engine::{Project, Session};
use serde_json::json;

/// Reads `RUSTGIS_TEST_POSTGIS`, stripping a `postgres:` label prefix without touching `postgres://` URIs.
#[cfg(not(target_arch = "wasm32"))]
fn test_postgis_url() -> Option<String> {
    let url = match std::env::var("RUSTGIS_TEST_POSTGIS") {
        Ok(url) if !url.trim().is_empty() => url,
        _ => {
            assert!(
                std::env::var_os("RUSTGIS_REQUIRE_POSTGIS").is_none(),
                "RUSTGIS_REQUIRE_POSTGIS is set but RUSTGIS_TEST_POSTGIS is missing or empty"
            );
            return None;
        }
    };
    Some(url.strip_prefix("postgres:").filter(|r| !r.starts_with("//")).unwrap_or(&url).to_string())
}

/// Date-times without a zone go into a `timestamptz` column as the moment their field's time zone
/// makes them, by the server's own reckoning; with none set they go in as UTC, and that notice
/// offers to set one. A `timestamp` column holds them as written either way (#1994).
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_time_zone_live() {
    /// Drops the test's tables, however the test ends.
    struct Cleanup(String, String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(mut c) = postgres::Client::connect(&self.0, postgres::NoTls) {
                let _ = c.batch_execute(&format!("DROP TABLE IF EXISTS public.{0}; DROP TABLE IF EXISTS public.{0}_out", self.1));
            }
        }
    }
    let Some(url) = test_postgis_url() else { return };
    let mut db = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let table = format!("rustgis_zone_test_{}", std::process::id());
    let _cleanup = Cleanup(url.clone(), table.clone());
    db.batch_execute(&format!(
        "CREATE TABLE public.{table} (id int PRIMARY KEY, seen timestamptz, wall timestamp, short timestamptz(0), geom geometry(Point, 4326));
         INSERT INTO public.{table} SELECT n, '2020-01-01Z', '2020-01-01', NULL, ST_SetSRID(ST_MakePoint(n, n), 4326) FROM generate_series(1, 4) n;"
    ))
    .unwrap();
    let mut held = |sql: &str| -> Vec<String> { db.query(sql, &[]).unwrap().iter().map(|r| r.get(0)).collect() };
    let as_utc = |table: &str, column: &str| {
        format!("SELECT to_char({column} AT TIME ZONE 'UTC', 'YYYY-MM-DD HH24:MI') FROM public.{table} ORDER BY id")
    };

    let mut s = crate::common::new_session(Project::default());
    s.run("pg.connect", &json!({"connection": url})).unwrap();
    let r = s.run("pg.addLayer", &json!({"table": format!("public.{table}"), "name": "T"})).unwrap();
    let id = r["layers"][0].as_u64().unwrap() as u32;
    s.run("edit.enable", &json!({"on": true})).unwrap();
    let edit = |s: &mut Session, times: [&str; 4]| {
        for (key, time) in (1u64..).zip(times) {
            let row = s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == key).unwrap();
            for field in ["seen", "wall"] {
                s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": field, "value": time})).unwrap();
            }
        }
    };
    let texts = |s: &Session, mark: u64| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();

    // None set: UTC, said, and the notice knows which field a time zone would settle.
    edit(&mut s, ["2026-01-05T14:30:00", "2026-07-05T14:30:00", "2026-01-05T14:30:00Z", "2026-01-05T14:30:00"]);
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert_eq!(held(&as_utc(&table, "seen")), ["2026-01-05 14:30", "2026-07-05 14:30", "2026-01-05 14:30", "2026-01-05 14:30"]);
    let instance = s.map().layer(id).unwrap().instance_id();
    let offered: Vec<_> =
        s.notices_since(mark).iter().filter_map(|n| n.unzoned().map(|(l, f)| (l, f.to_string(), n.text.clone()))).collect();
    assert_eq!(offered.len(), 1, "{:?}", texts(&s, mark));
    assert_eq!((offered[0].0, offered[0].1.as_str()), (instance, "seen"));
    assert!(
        offered[0].2.contains("3 date-times") && offered[0].2.contains("saved as UTC") && offered[0].2.contains("'seen'"),
        "{}",
        offered[0].2
    );

    // The layer holds the moments saved: a zone set now doesn't move them when the row is saved again.
    s.run("edit.fieldTimeZone", &json!({"layer": "T", "field": "seen", "zone": "Asia/Tokyo"})).unwrap();
    for row in 0..4 {
        s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": "wall", "value": "2026-01-08T00:00:00"})).unwrap();
    }
    s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert_eq!(held(&as_utc(&table, "seen")), ["2026-01-05 14:30", "2026-07-05 14:30", "2026-01-05 14:30", "2026-01-05 14:30"]);

    // Chicago's: six hours behind in January, five in July; one with a zone of its own stays, and
    // the server agrees on which moment a repeated hour is.
    s.run("edit.fieldTimeZone", &json!({"layer": "T", "field": "seen", "zone": "America/Chicago"})).unwrap();
    edit(&mut s, ["2026-01-05T14:31:00", "2026-07-05T14:31:00", "2026-01-05T14:31:00Z", "2026-11-01T01:30:00"]);
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
    let want = ["2026-01-05 20:31", "2026-07-05 19:31", "2026-01-05 14:31", "2026-11-01 06:30"];
    assert_eq!(held(&as_utc(&table, "seen")), want);
    let said = texts(&s, mark);
    assert!(said.iter().any(|t| t.contains("America/Chicago time")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("happen") && t.contains("twice")), "{said:?}");
    assert!(!said.iter().any(|t| t.contains("as UTC")), "{said:?}");
    assert!(s.notices_since(mark).iter().all(|n| n.unzoned().is_none()));
    let wall = format!("SELECT to_char(wall, 'YYYY-MM-DD HH24:MI') FROM public.{table} ORDER BY id");
    assert_eq!(held(&wall), ["2026-01-05 14:31", "2026-07-05 14:31", "2026-01-05 14:31", "2026-11-01 01:30"]);

    // The layer holds the moments saved, so another zone set, or none, moves none of them when an
    // edit elsewhere in the row is saved, and nothing is said of them again.
    let row = s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == 1).unwrap();
    let seen = s.map().layer(id).unwrap().dataset.fields.iter().position(|f| f.name == "seen").unwrap();
    assert_eq!(s.map().layer(id).unwrap().dataset.value(row, seen).to_string(), "2026-01-05T20:31:00Z");
    for (zone, wall) in [
        (json!("Asia/Tokyo"), "2026-01-06T00:00:00"),
        (json!(null), "2026-01-07T00:00:00"),
        (json!("America/Chicago"), "2026-01-05T14:31:00"),
    ] {
        s.run("edit.fieldTimeZone", &json!({"layer": "T", "field": "seen", "zone": zone})).unwrap();
        s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": "wall", "value": wall})).unwrap();
        let mark = s.notice_mark();
        s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
        assert_eq!(held(&as_utc(&table, "seen")), want, "{zone}");
        assert!(!texts(&s, mark).iter().any(|t| t.contains("'seen'")), "{:?}", texts(&s, mark));
    }

    // A column of whole seconds rounds: the layer holds what it does. A copy of a row, with that
    // row's id, takes its own moment and leaves the row's alone.
    s.run("edit.fieldTimeZone", &json!({"layer": "T", "field": "short", "zone": "America/Chicago"})).unwrap();
    s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": "short", "value": "2026-01-05T14:30:00.600"})).unwrap();
    s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
    let ds = |s: &Session| s.map().layer(id).unwrap().dataset.clone();
    let short = ds(&s).fields.iter().position(|f| f.name == "short").unwrap();
    assert_eq!(ds(&s).value(row, short).to_string(), "2026-01-05T20:30:01Z");
    // The end of 9999 in Chicago is in 10000 in UTC, which can't be read back: nothing is saved.
    s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": "short", "value": "9999-12-31T23:59:59"})).unwrap();
    let refused = s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap_err();
    assert!(refused.contains("'short'") && refused.contains("America/Chicago") && refused.contains("Nothing was saved"), "{refused}");
    assert_eq!(held(&format!("SELECT short::text FROM public.{table} WHERE id = 1")), ["2026-01-05 20:30:01+00"]);
    s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": "short", "value": "2026-01-05T20:30:01Z"})).unwrap();
    let mut copy = ds(&s).features.row(row).unwrap().to_feature();
    let key = ds(&s).fields.iter().position(|f| f.name == "id").unwrap();
    copy.attrs[key] = rustgis_data::Value::Int(9);
    copy.attrs[short] = rustgis_data::Value::parse("2026-01-05T08:00:00", rustgis_data::FieldType::DateTime);
    s.map_mut().layer_mut(id).unwrap().dataset.features.push_row(copy);
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.loss().is_some_and(|c| c.spec().id == "changed.database")), "{:?}", texts(&s, mark));
    assert_eq!(ds(&s).value(row, short).to_string(), "2026-01-05T20:30:01Z");
    assert_eq!(ds(&s).value(ds(&s).features.len() - 1, short).to_string(), "2026-01-05T14:00:00Z");
    assert!(ds(&s).features.iter().any(|f| f.id == 9));
    s.map_mut().layer_mut(id).unwrap().dataset.features.retain_rows(|f| f.id() != 9);
    s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();

    // Discarded edits keep the zone, and the name a column is shown by.
    s.run("edit.fieldAlias", &json!({"layer": "T", "field": "seen", "alias": "First seen"})).unwrap();
    s.run("pg.discardEdits", &json!({"layer": "T"})).unwrap();
    let seen = s.map().layer(id).unwrap().dataset.fields.iter().find(|f| f.name == "seen").unwrap();
    assert_eq!((seen.zone, seen.alias.as_deref()), (rustgis_data::Zone::find("America/Chicago"), Some("First seen")));

    // A new table's column holds the same moments.
    s.run("pg.exportLayer", &json!({"layer": "T", "table": format!("{table}_out")})).unwrap();
    let kind =
        held(&format!("SELECT data_type::text FROM information_schema.columns WHERE table_name = '{table}_out' AND column_name = 'seen'"));
    assert_eq!(kind, ["timestamp with time zone"]);
    assert_eq!(held(&as_utc(&format!("{table}_out"), "seen")), want);
}

/// A table in LV95 is loaded for editing held in LV95, with the table's coordinates exactly; an
/// attribute edit leaves its geometry as it was, to the bit, and a feature added lands in LV95
/// where `cs2cs` puts it. A layer held in longitude/latitude, as a project saved by an older
/// release holds one, still saves through the server's conversion, leaving the geometry of a row
/// whose name changed untouched. `RUSTGIS_TEST_POSTGIS` names a database (`postgresql://…`)
/// where the test may make and drop a table of its own.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_lv95_live() {
    /// Drops the test's table, however the test ends.
    struct Cleanup(String, String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(mut c) = postgres::Client::connect(&self.0, postgres::NoTls) {
                let _ = c.batch_execute(&format!("DROP TABLE IF EXISTS public.{}", self.1));
            }
        }
    }
    let Some(url) = test_postgis_url() else { return };
    let mut db = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let table = format!("rustgis_lv95_test_{}", std::process::id());
    let _cleanup = Cleanup(url.clone(), table.clone());
    db.batch_execute(&format!(
        "CREATE TABLE public.{table} (id int PRIMARY KEY, name text, geom geometry(Point, 2056));
         INSERT INTO public.{table} VALUES (1, 'Bern', ST_SetSRID(ST_MakePoint(2600000.123, 1200000.456), 2056)),
           (2, 'Thun', ST_SetSRID(ST_MakePoint(2614000.5, 1178000.25), 2056));"
    ))
    .unwrap();
    let text = |db: &mut postgres::Client, id: i32| -> String {
        db.query_one(format!("SELECT ST_AsText(geom) || ' ' || ST_SRID(geom) FROM public.{table} WHERE id = $1").as_str(), &[&id])
            .unwrap()
            .get(0)
    };
    let before = text(&mut db, 1);

    let mut s = crate::common::new_session(Project::default());
    s.run("pg.connect", &json!({"connection": url})).unwrap();
    let r = s.run("pg.addLayer", &json!({"table": format!("public.{table}"), "name": "T"})).unwrap();
    let id = r["layers"][0].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    let lv95 = rustgis_data::raster::Crs::from_epsg(2056).unwrap();
    {
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.dataset.coord_crs(), lv95);
        let bern = l.dataset.features.iter().find(|f| f.id == 1).unwrap();
        assert_eq!(bern.geometry, Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(2_600_000.123, 1_200_000.456))));
    }
    let row_of = |s: &Session, key: u64| s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == key).unwrap();
    s.run("edit.setValue", &json!({"layer": "T", "row": row_of(&s, 1), "field": "name", "value": "Bärn"})).unwrap();
    // Thun in WGS 84, as `cs2cs EPSG:4326 EPSG:2056` places it: 2614000.0 1178000.0 (to 1 mm).
    s.run(
        "edit.addFeature",
        &json!({"layer": "T", "geometry": {"type": "Point", "coordinates": [7.6280021, 46.7536016]}, "attributes": {"id": 3, "name": "new"}}),
    )
    .unwrap();
    let r = s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert_eq!((r["inserted"].as_u64(), r["updated"].as_u64()), (Some(1), Some(1)), "{r}");
    assert_eq!(text(&mut db, 1), before, "an attribute edit leaves the geometry as the table held it");
    let (x, y, srid): (f64, f64, i32) = {
        let row =
            db.query_one(format!("SELECT ST_X(geom), ST_Y(geom), ST_SRID(geom) FROM public.{table} WHERE id = 3").as_str(), &[]).unwrap();
        (row.get(0), row.get(1), row.get(2))
    };
    assert_eq!(srid, 2056);
    let want = rustgis_data::raster::Crs::LonLat
        .to(lv95)
        .unwrap()
        .geometry(&rustgis_data::Geometry::Point(rustgis_geom::Coord::new(7.6280021, 46.7536016)));
    let rustgis_data::Geometry::Point(want) = want else { panic!() };
    assert!((x - want.x).abs() < 1e-6 && (y - want.y).abs() < 1e-6, "{x} {y} vs {want:?}");

    // Held in longitude/latitude, as a project saved before RustGIS kept a table's own
    // coordinates holds it: saved through the server's conversion, as before.
    s.run("pg.discardEdits", &json!({"layer": "T"})).unwrap();
    {
        // Its geometry as the server converted it then.
        let l = s.map_mut().layer_mut(id).unwrap();
        let mut rows: Vec<_> = l.dataset.features.iter().cloned().collect();
        for f in &mut rows {
            let wkb: Vec<u8> = db
                .query_one(
                    format!("SELECT ST_AsBinary(ST_Transform(geom, 4326)) FROM public.{table} WHERE id = $1").as_str(),
                    &[&(f.id as i32)],
                )
                .unwrap()
                .get(0);
            f.geometry = rustgis_data::wkb::decode(&wkb);
        }
        l.dataset.features = rows.into();
        l.dataset.held_in = rustgis_data::raster::Crs::LonLat;
        l.touch_geometry();
    }
    let baseline = s.map().layer(id).unwrap().dataset.features.clone();
    if let Some(pg) = s.map_mut().layer_mut(id).unwrap().postgis.as_mut() {
        pg.versions = rustgis_map::source::versions_of(baseline.rows(), &pg.versions, &Default::default());
    }
    let before = text(&mut db, 2);
    s.run("edit.setValue", &json!({"layer": "T", "row": row_of(&s, 2), "field": "name", "value": "Thoune"})).unwrap();
    let r = s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert_eq!(r["updated"].as_u64(), Some(1), "{r}");
    assert_eq!(text(&mut db, 2), before, "the server's lon/lat compares equal, so the geometry isn't rewritten");
    let name: String = db.query_one(format!("SELECT name FROM public.{table} WHERE id = 2").as_str(), &[]).unwrap().get(0);
    assert_eq!(name, "Thoune");

    // Held in a third system (UTM 32N): converted straight to LV95 and back, so an attribute
    // edit leaves the stored geometry as it is, byte for byte, and a moved point lands where
    // LV95 puts it.
    s.run("pg.discardEdits", &json!({"layer": "T"})).unwrap();
    let utm = rustgis_data::raster::Crs::from_epsg(32632).unwrap();
    {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.dataset = rustgis_data::io::project(&l.dataset, utm).unwrap();
        l.touch_geometry();
    }
    let baseline = s.map().layer(id).unwrap().dataset.features.clone();
    if let Some(pg) = s.map_mut().layer_mut(id).unwrap().postgis.as_mut() {
        pg.versions = rustgis_map::source::versions_of(baseline.rows(), &pg.versions, &Default::default());
    }
    let bytes = |db: &mut postgres::Client, id: i32| -> String {
        db.query_one(
            format!("SELECT encode(ST_AsBinary(geom), 'hex') || ' ' || ST_SRID(geom) FROM public.{table} WHERE id = $1").as_str(),
            &[&id],
        )
        .unwrap()
        .get(0)
    };
    let before = bytes(&mut db, 1);
    s.run("edit.setValue", &json!({"layer": "T", "row": row_of(&s, 1), "field": "name", "value": "Berne"})).unwrap();
    let r = s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert_eq!(r["updated"].as_u64(), Some(1), "{r}");
    assert_eq!(bytes(&mut db, 1), before, "an attribute edit leaves the geometry as the table holds it");
    assert_eq!(s.map().layer(id).unwrap().dataset.coord_crs(), utm);
}

/// A GeoPackage table in LV95 loaded for editing is held in LV95 with its stored coordinates; an
/// attribute edit leaves the stored geometry as it was, byte for byte, and a feature added lands
/// where `cs2cs` puts it. A layer held in longitude/latitude, as a project saved by an older
/// release holds one, still saves, leaving the geometry of a row whose name changed untouched.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geopackage_edit_session_works_in_the_tables_own_system() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, raster::Crs};
    let dir = std::env::temp_dir().join(format!("rustgis-held-gpkg-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("towns.gpkg");
    let lv95 = Crs::from_epsg(2056).unwrap();
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push(Some(Geometry::Point(Coord::new(2_600_000.123, 1_200_000.456))), vec![Value::Text("Bern".into())]);
    ds.push(Some(Geometry::Point(Coord::new(2_614_000.5, 1_178_000.25))), vec![Value::Text("Thun".into())]);
    ds.crs = Some(lv95);
    ds.held_in = lv95;
    rustgis_data::io::write_path_in(&ds, &path, lv95).unwrap();
    let blob = |fid: i64| -> Vec<u8> {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.query_row("SELECT geom FROM towns WHERE fid = ?1", [fid], |r| r.get(0)).unwrap()
    };
    let (bern, thun) = (blob(1), blob(2));

    let mut s = crate::common::new_session(Project::default());
    let loaded = s.run("gpkg.addLayer", &json!({"path": path, "table": "towns", "name": "T"})).unwrap();
    let id = loaded["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    {
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.dataset.coord_crs(), lv95);
        assert_eq!(l.dataset.features.iter().next().unwrap().geometry, Some(Geometry::Point(Coord::new(2_600_000.123, 1_200_000.456))));
    }
    let row_of = |s: &Session, key: u64| s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == key).unwrap();
    s.run("edit.setValue", &json!({"layer": "T", "row": row_of(&s, 1), "field": "name", "value": "Bärn"})).unwrap();
    s.run(
        "edit.addFeature",
        &json!({"layer": "T", "geometry": {"type": "Point", "coordinates": [7.6280021, 46.7536016]}, "attributes": {"name": "new"}}),
    )
    .unwrap();
    let r = s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert_eq!(r["saved"], true, "{r}");
    assert_eq!(blob(1), bern, "an attribute edit leaves the stored geometry as it was");
    let (back, _) = rustgis_data::io::read_path(&path).unwrap();
    let added = back.features.iter().find(|f| f.attrs[0] == Value::Text("new".into())).unwrap();
    let want = Crs::LonLat.to(lv95).unwrap().geometry(&Geometry::Point(Coord::new(7.6280021, 46.7536016)));
    let (Some(Geometry::Point(a)), Geometry::Point(w)) = (added.geometry.clone(), want) else { panic!() };
    assert!((a.x - w.x).abs() < 1e-6 && (a.y - w.y).abs() < 1e-6, "{a:?} vs {w:?}");
    assert_eq!(s.map().layer(id).unwrap().dataset.coord_crs(), lv95);

    // Saved and opened again: the project says it keeps native coordinates, and the layer, held
    // in LV95 as read back, saves its next edit in LV95.
    let (text, _) = s.project.saved_text(None).unwrap();
    assert!(text.contains("native-coordinates"), "the project requires native coordinates");
    let mut s = crate::common::new_session(Project::from_json(&text).unwrap());
    let id = s.map().layers.iter().find(|l| l.name == "T").unwrap().id;
    s.map_mut().editing.settings.enabled = true;
    assert_eq!(s.map().layer(id).unwrap().dataset.coord_crs(), lv95);
    s.run("edit.setValue", &json!({"layer": "T", "row": row_of(&s, 1), "field": "name", "value": "Berne"})).unwrap();
    let r = s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert_eq!(r["saved"], true, "{r}");
    assert_eq!(blob(1), bern, "still the stored geometry");

    // Held in longitude/latitude, as a project saved before RustGIS kept a table's own
    // coordinates holds it: saved as before.
    {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.dataset = rustgis_data::io::project(&l.dataset, Crs::LonLat).unwrap();
        l.touch_geometry();
        if let Some(g) = l.gpkg.as_mut() {
            g.versions = rustgis_map::source::versions_of(l.dataset.features.rows(), &g.versions, &Default::default());
        }
    }
    s.run("edit.setValue", &json!({"layer": "T", "row": row_of(&s, 2), "field": "name", "value": "Thoune"})).unwrap();
    let r = s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap();
    assert_eq!(r["saved"], true, "{r}");
    assert_eq!(blob(2), thun, "the geometry of a renamed row isn't rewritten");
    assert_eq!(s.map().layer(id).unwrap().dataset.coord_crs(), Crs::LonLat);
    let _ = std::fs::remove_dir_all(&dir);
}

/// A GeoPackage layer held in a system that is neither the table's nor longitude/latitude saves
/// straight from it, and the rows read back come in it too, so two attribute saves leave the
/// stored geometry and the layer's as they were, byte for byte.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geopackage_layer_held_in_a_third_system_saves_twice_in_place() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, raster::Crs};
    let dir = std::env::temp_dir().join(format!("rustgis-held-gpkg3-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("towns.gpkg");
    let lv95 = Crs::from_epsg(2056).unwrap();
    let utm = Crs::from_epsg(32632).unwrap();
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push(Some(Geometry::Point(Coord::new(2_600_000.123, 1_200_000.456))), vec![Value::Text("Bern".into())]);
    ds.crs = Some(lv95);
    ds.held_in = lv95;
    rustgis_data::io::write_path_in(&ds, &path, lv95).unwrap();
    let mut s = crate::common::new_session(Project::default());
    let loaded = s.run("gpkg.addLayer", &json!({"path": path, "table": "towns", "name": "T"})).unwrap();
    let id = loaded["layer"].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    let in_utm = {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.dataset = rustgis_data::io::project(&l.dataset, utm).unwrap();
        l.touch_geometry();
        if let Some(g) = l.gpkg.as_mut() {
            g.versions = rustgis_map::source::versions_of(l.dataset.features.rows(), &g.versions, &Default::default());
        }
        let Some(shape) = l.dataset.features.geometry(0) else { panic!() };
        let Geometry::Point(c) = &*shape else { panic!() };
        *c
    };
    let blob = || -> Vec<u8> {
        let db = rusqlite::Connection::open(&path).unwrap();
        db.query_row("SELECT geom FROM towns WHERE fid = 1", [], |r| r.get(0)).unwrap()
    };
    let bern = blob();
    // Converted straight from LV95 and back, as the layer was: an attribute edit leaves the
    // stored geometry as it is, byte for byte, and the layer keeps its point.
    for name in ["Bärn", "Berne"] {
        s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": name})).unwrap();
        let r = s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap();
        assert_eq!(r["saved"], true, "{r}");
        let l = s.map().layer(id).unwrap();
        assert_eq!(l.dataset.coord_crs(), utm);
        assert_eq!(l.dataset.features.iter().next().unwrap().geometry, Some(Geometry::Point(in_utm)), "{name}");
        assert_eq!(blob(), bern, "{name}: the table keeps it as stored");
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// An update a GeoPackage trigger skips leaves the saved value in the layer. Say that once,
/// without saying the save rounded a time or left out a zone it never wrote (#5866).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn an_ignored_geopackage_update_reports_the_skipped_edit() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};

    let dir = std::env::temp_dir().join(format!("rustgis-ignored-update-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("t.gpkg");
    let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("seen", FieldType::DateTime)]);
    let original = Value::parse("2026-03-05T14:30:00", FieldType::DateTime);
    ds.push(Some(Geometry::Point(rustgis_data::Coord::new(1.0, 2.0))), vec![original.clone()]);
    rustgis_data::io::write_path(&ds, &path).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TRIGGER skip BEFORE UPDATE ON t WHEN NEW.seen LIKE '2026-03-05%' BEGIN SELECT RAISE(IGNORE); END;")
        .unwrap();
    let mut s = crate::common::new_session(Project::default());
    s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.run("edit.fieldTimeZone", &json!({"layer": "T", "field": "seen", "zone": "America/Chicago"})).unwrap();
    for (time, updated) in [("2026-03-05T14:31:00.123456", 0), ("2026-03-06T14:31:00Z", 1)] {
        s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "seen", "value": time})).unwrap();
        let mark = s.notice_mark();
        let result = s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap();
        let losses: Vec<_> = s.notices_since(mark).iter().filter_map(|n| n.loss()).collect();
        assert_eq!(result["updated"], updated, "{losses:?}");
        let ds = &s.map().layer_by_name("T").unwrap().dataset;
        let seen = ds.value(0, ds.field_index("seen").unwrap()).to_value();
        if updated == 0 {
            assert_eq!(losses, [LossCode::ChangedDatabase]);
            assert_eq!(seen, original);
        } else {
            assert!(losses.is_empty(), "{losses:?}");
            assert_eq!(seen, Value::parse(time, FieldType::DateTime));
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A skipped height edit leaves the stored height. A measure only the layer has can stay
/// on that point, but must not be transferred from a point moved elsewhere.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_skipped_geopackage_update_keeps_measures_only_at_the_same_place() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Shape, Value, Zm, ZmDrops};

    let dir = std::env::temp_dir().join(format!("rustgis-skipped-height-{}", std::process::id()));
    std::fs::create_dir(&dir).unwrap();
    let path = dir.join("t.gpkg");
    let point = |x, z, m| {
        let zm = Zm::new(Some(vec![z]), m).unwrap();
        Shape::with_zm(Geometry::Point(Coord::new(x, 1.0)), zm).unwrap()
    };
    let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for _ in 0..2 {
        ds.push_shape(Some(point(1.0, 5.0, None)), vec![Value::Text("a".into())]);
    }
    rustgis_data::io::write_path(&ds, &path).unwrap();
    rusqlite::Connection::open(&path)
        .unwrap()
        .execute_batch("CREATE TRIGGER skip BEFORE UPDATE ON t BEGIN SELECT RAISE(IGNORE); END;")
        .unwrap();
    let mut s = crate::common::new_session(Project::default());
    let loaded = s.run("gpkg.addLayer", &json!({"path": path, "table": "t", "name": "T"})).unwrap();
    let id = loaded["layer"].as_u64().unwrap() as u32;
    s.run("edit.enable", &json!({"on": true})).unwrap();
    let features = &mut s.map_mut().layer_mut(id).unwrap().dataset.features;
    for (row, x) in [1.0, 3.0].into_iter().enumerate() {
        features.set_shape(row, Some(point(x, 8.0, Some(vec![42.0]))), &mut ZmDrops::default());
    }
    let mark = s.notice_mark();
    let saved = s.run("gpkg.saveEdits", &json!({"layer": id})).unwrap();
    assert_eq!(saved["updated"], 0);
    let features = &s.map().layer(id).unwrap().dataset.features;
    for row in 0..2 {
        assert_eq!(features.geometry(row).as_deref(), Some(&Geometry::Point(Coord::new(1.0, 1.0))));
        assert_eq!(features.zm(row).unwrap().z(), Some([5.0].as_slice()));
    }
    assert_eq!(features.zm(0).unwrap().m(), Some([42.0].as_slice()));
    assert_eq!(features.zm(1).unwrap().m(), None);
    let skipped: Vec<_> = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::ChangedDatabase)).collect();
    assert_eq!(skipped.len(), 1);
    assert!(skipped[0].text.contains("2 GeoPackage updates"), "{}", skipped[0].text);
    std::fs::remove_dir_all(dir).unwrap();
}

/// A new feature of a GeoPackage layer held in a third system with a coordinate that isn't a
/// number is named as one on save, not as "row new".
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_geopackage_save_names_a_new_feature_as_one() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, raster::Crs};
    let dir = std::env::temp_dir().join(format!("rustgis-held-gpkg-unread-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("towns.gpkg");
    let lv95 = Crs::from_epsg(2056).unwrap();
    let utm = Crs::from_epsg(32632).unwrap();
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    ds.push(Some(Geometry::Point(Coord::new(2_600_000.123, 1_200_000.456))), vec![Value::Text("Bern".into())]);
    ds.push(Some(Geometry::Point(Coord::new(2_601_000.0, 1_201_000.0))), vec![Value::Text("Thun".into())]);
    ds.crs = Some(lv95);
    ds.held_in = lv95;
    rustgis_data::io::write_path_in(&ds, &path, lv95).unwrap();
    let load = |s: &mut Session| {
        let loaded = s.run("gpkg.addLayer", &json!({"path": path, "table": "towns", "name": "T"})).unwrap();
        let id = loaded["layer"].as_u64().unwrap() as u32;
        s.map_mut().editing.settings.enabled = true;
        let l = s.map_mut().layer_mut(id).unwrap();
        l.dataset = rustgis_data::io::project(&l.dataset, utm).unwrap();
        l.touch_geometry();
        if let Some(g) = l.gpkg.as_mut() {
            g.versions = rustgis_map::source::versions_of(l.dataset.features.rows(), &g.versions, &Default::default());
        }
        id
    };
    // A new feature whose coordinate isn't a number.
    let mut s = crate::common::new_session(Project::default());
    let id = load(&mut s);
    {
        let l = s.map_mut().layer_mut(id).unwrap();
        l.dataset.push(Some(Geometry::Point(Coord::new(f64::NAN, 5_000_000.0))), vec![Value::Text("Nowhere".into())]);
        l.touch_geometry();
    }
    let e = s.run("gpkg.saveEdits", &json!({"layer": "T"})).unwrap_err();
    assert!(e.contains("a new feature: its geometry has a coordinate that isn't a number") && !e.contains("row new"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A column of no fixed coordinate system whose rows say none (SRID 0), loaded with `"crs"`, is
/// held in that system: read as stored, and edits written back as stored, still with SRID 0.
/// `RUSTGIS_TEST_POSTGIS` names a database (`postgresql://…`) where the test may make and drop a
/// table of its own.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_srid_zero_with_a_crs_live() {
    /// Drops the test's table, however the test ends.
    struct Cleanup(String, String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(mut c) = postgres::Client::connect(&self.0, postgres::NoTls) {
                let _ = c.batch_execute(&format!("DROP TABLE IF EXISTS public.{}", self.1));
            }
        }
    }
    let Some(url) = test_postgis_url() else { return };
    let mut db = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let table = format!("rustgis_srid0_test_{}", std::process::id());
    let _cleanup = Cleanup(url.clone(), table.clone());
    db.batch_execute(&format!(
        "CREATE TABLE public.{table} (id int PRIMARY KEY, name text, geom geometry);
         INSERT INTO public.{table} VALUES (1, 'Bern', ST_MakePoint(2600000.123, 1200000.456));"
    ))
    .unwrap();
    let mut s = crate::common::new_session(Project::default());
    s.run("pg.connect", &json!({"connection": url})).unwrap();
    let r = s.run("pg.addLayer", &json!({"table": format!("public.{table}"), "name": "Z", "crs": "EPSG:2056"})).unwrap();
    let id = r["layers"][0].as_u64().unwrap() as u32;
    s.map_mut().editing.settings.enabled = true;
    let lv95 = rustgis_data::raster::Crs::from_epsg(2056).unwrap();
    let l = s.map().layer(id).unwrap();
    assert_eq!(l.dataset.coord_crs(), lv95);
    assert_eq!(
        l.dataset.features.iter().next().unwrap().geometry,
        Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(2_600_000.123, 1_200_000.456)))
    );
    s.run(
        "edit.addFeature",
        &json!({"layer": "Z", "geometry": {"type": "Point", "coordinates": [7.6280021, 46.7536016]}, "attributes": {"id": 2, "name": "new"}}),
    )
    .unwrap();
    let r = s.run("pg.saveEdits", &json!({"layer": "Z"})).unwrap();
    assert_eq!(r["inserted"].as_u64(), Some(1), "{r}");
    let row = db.query_one(format!("SELECT ST_X(geom), ST_Y(geom), ST_SRID(geom) FROM public.{table} WHERE id = 2").as_str(), &[]).unwrap();
    let (x, y, srid): (f64, f64, i32) = (row.get(0), row.get(1), row.get(2));
    assert_eq!(srid, 0, "the column's rows keep saying none");
    let want = rustgis_data::raster::Crs::LonLat
        .to(lv95)
        .unwrap()
        .geometry(&rustgis_data::Geometry::Point(rustgis_geom::Coord::new(7.6280021, 46.7536016)));
    let rustgis_data::Geometry::Point(want) = want else { panic!() };
    assert!((x - want.x).abs() < 1e-6 && (y - want.y).abs() < 1e-6, "{x} {y} vs {want:?}");
}

/// A live database for the PostGIS export tests (`RUSTGIS_TEST_POSTGIS`, a `postgresql://…`
/// address of a database where the test may make and drop tables of its own), and the tables and
/// views of the test, dropped however it ends.
#[cfg(not(target_arch = "wasm32"))]
struct ExportDb {
    url: String,
    db: postgres::Client,
    tables: Vec<String>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ExportDb {
    /// The database, and `names` made unique to this run; `None` when no database is given.
    fn open(names: &[&str]) -> Option<ExportDb> {
        let url = test_postgis_url()?;
        let db = postgres::Client::connect(&url, postgres::NoTls).unwrap();
        let tables = names.iter().map(|n| format!("rustgis_{n}_{}", std::process::id())).collect();
        let mut live = ExportDb { url, db, tables };
        live.clean();
        Some(live)
    }

    fn clean(&mut self) {
        for t in &self.tables {
            let _ = self.db.batch_execute(&format!("DROP VIEW IF EXISTS public.\"{t}_view\"; DROP TABLE IF EXISTS public.\"{t}\""));
        }
    }

    /// A session connected to the database.
    fn session(&self) -> Session {
        let mut s = crate::common::new_session(Project::default());
        s.run("pg.connect", &json!({"connection": self.url})).unwrap();
        s
    }

    fn count(&mut self, table: &str) -> i64 {
        self.db.query_one(format!("SELECT count(*) FROM public.\"{table}\"").as_str(), &[]).unwrap().get(0)
    }

    fn exists(&mut self, table: &str) -> bool {
        let found: Option<String> = self.db.query_one("SELECT to_regclass($1)::text", &[&format!("public.\"{table}\"")]).unwrap().get(0);
        found.is_some()
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ExportDb {
    fn drop(&mut self) {
        self.clean();
    }
}

/// What adding the whole database at `address`, or its table `layer`, says it left out for having no
/// geometry column: how many, and with which loss.
#[cfg(not(target_arch = "wasm32"))]
fn said_non_spatial(s: &mut Session, address: &str, layer: Option<&str>) -> Vec<(usize, Option<rustgis_data::loss::LossCode>)> {
    let mark = s.notice_mark();
    s.run("layer.addDatabase", &json!({"database": address, "layer": layer})).unwrap();
    let ending = " table(s) or view(s) not added: no geometry column";
    s.notices_since(mark)
        .iter()
        .filter_map(|n| {
            let count = n.text.strip_suffix(ending)?.rsplit(' ').next()?.parse().ok()?;
            Some((count, n.loss()))
        })
        .collect()
}

/// Adding a whole PostGIS database counts its tables and views without a geometry column, as
/// adding a DuckDB file does (#6402): not PostGIS's own, nor each partition of one.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_add_database_counts_the_tables_without_geometry_live() {
    use rustgis_data::loss::LossCode::DroppedTable;
    let Some(mut live) = ExportDb::open(&["others_sites", "others_plain", "others_parts"]) else { return };
    let [sites, plain, parts] = [0, 1, 2].map(|i| format!("public.{}", live.tables[i]));
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {sites} (id int PRIMARY KEY, geom geometry(Point, 4326));
             INSERT INTO {sites} VALUES (1, ST_SetSRID(ST_MakePoint(5, 6), 4326));"
        ))
        .unwrap();
    let mut s = live.session();
    let url = live.url.clone();
    // PostGIS's own tables aren't counted, and the test needs a database without others.
    assert_eq!(said_non_spatial(&mut s, &url, None), [], "the database has tables of its own without geometry");
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {plain} (id int PRIMARY KEY, result text);
             CREATE VIEW {plain}_view AS SELECT * FROM {plain};
             CREATE TABLE {parts} (id int) PARTITION BY RANGE (id);
             CREATE TABLE {parts}_a PARTITION OF {parts} FOR VALUES FROM (0) TO (9);
             CREATE TABLE {parts}_b PARTITION OF {parts} FOR VALUES FROM (9) TO (19);"
        ))
        .unwrap();
    assert_eq!(said_non_spatial(&mut s, &url, None), [(3, Some(DroppedTable))]);
    // One asked for by name leaves nothing out.
    assert_eq!(said_non_spatial(&mut s, &url, Some(&sites)), []);
}

/// The partitions of a table the user can't read are counted, as nothing else stands for them, and
/// those of one they can read aren't.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database in RUSTGIS_TEST_POSTGIS whose user may make roles"]
fn postgis_partitions_of_an_unreadable_table_are_counted_live() {
    struct Role(postgres::Client, String);
    impl Drop for Role {
        fn drop(&mut self) {
            let _ = self.0.batch_execute(&format!("DROP OWNED BY {0}; DROP ROLE {0}", self.1));
        }
    }
    let Some(mut live) = ExportDb::open(&["role_sites", "role_parts"]) else { return };
    let [sites, parts] = [0, 1].map(|i| format!("public.{}", live.tables[i]));
    let name = format!("rustgis_reader_{}", std::process::id());
    let mut role = Role(postgres::Client::connect(&live.url, postgres::NoTls).unwrap(), name.clone());
    role.0.batch_execute(&format!("CREATE ROLE {name}")).unwrap();
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {sites} (id int PRIMARY KEY, geom geometry(Point, 4326));
             INSERT INTO {sites} VALUES (1, ST_SetSRID(ST_MakePoint(5, 6), 4326));
             CREATE TABLE {parts} (id int) PARTITION BY RANGE (id);
             CREATE TABLE {parts}_a PARTITION OF {parts} FOR VALUES FROM (0) TO (9);
             CREATE TABLE {parts}_b PARTITION OF {parts} FOR VALUES FROM (9) TO (19);
             GRANT SELECT ON {sites}, {parts}_a, {parts}_b TO {name};"
        ))
        .unwrap();
    let url = if live.url.contains("://") {
        let sep = if live.url.contains('?') { '&' } else { '?' };
        format!("{}{sep}options=-c%20role%3D{name}", live.url)
    } else {
        format!("{} options='-c role={name}'", live.url)
    };
    let mut s = crate::common::new_session(Project::default());
    let counts = |s: &mut Session| said_non_spatial(s, &url, None).into_iter().map(|(n, _)| n).collect::<Vec<_>>();
    assert_eq!(counts(&mut s), [2]);
    live.db.batch_execute(&format!("GRANT SELECT ON {parts} TO {name}")).unwrap();
    assert_eq!(counts(&mut s), [1]);
}

/// A shape edit must not replace a stored curve type with the segments drawn on the map (#6167).
/// Exercise the command path in the live PostGIS job, including an attribute-only save.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_save_preserves_curves_live() {
    let Some(mut live) = ExportDb::open(&["curve_edits"]) else { return };
    let table = format!("public.{}", live.tables[0]);
    live.db.batch_execute(&format!("CREATE TABLE {table} (id int PRIMARY KEY, name text, geom geometry(Geometry, 4326))")).unwrap();
    for (wkt, approximated) in [
        ("CIRCULARSTRING(0 0,1 1,2 0)", true),
        ("CIRCULARSTRING(0 0,1 0,2 0)", false),
        ("COMPOUNDCURVE((0 0,1 0),(1 0,2 0))", false),
        ("MULTICURVE((0 0,1 0))", false),
        ("CURVEPOLYGON((0 0,1 0,1 1,0 0))", false),
        ("MULTISURFACE(((0 0,1 0,1 1,0 0)))", false),
        ("GEOMETRYCOLLECTION(MULTICURVE((0 0,1 0)))", false),
        ("CIRCULARSTRING(0 0,1 0,2 0,3 0.000001,4 0)", true),
        ("CIRCULARSTRING(0 0,1 0,0 0)", true),
        ("CURVEPOLYGON(CIRCULARSTRING(0 0,1 1,2 0,1 -1,0 0))", true),
        ("GEOMETRYCOLLECTION(MULTICURVE(CIRCULARSTRING(0 0,1 1,2 0)))", true),
        ("COMPOUNDCURVE((0 0,0 1,0 2),CIRCULARSTRING(0 2,1 3,2 2))", true),
    ] {
        live.db.batch_execute(&format!("TRUNCATE {table}; INSERT INTO {table} VALUES (1, 'Curve', 'SRID=4326;{wkt}')")).unwrap();
        let mut s = live.session();
        let mark = s.notice_mark();
        s.run("pg.addLayer", &json!({"table": table, "name": "Shapes"})).unwrap();
        let curves: Vec<_> = s
            .notices_since(mark)
            .iter()
            .filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedCurve))
            .map(|n| n.text.clone())
            .collect();
        assert_eq!(curves.len(), usize::from(approximated), "{wkt}: {curves:?}");
        if approximated {
            assert!(curves[0].contains("1 feature had curves"), "{wkt}: {curves:?}");
        }
        s.run("edit.enable", &json!({"on": true})).unwrap();
        s.run("edit.setValue", &json!({"layer": "Shapes", "row": 0, "field": "name", "value": "Bend"})).unwrap();
        s.run("pg.saveEdits", &json!({"layer": "Shapes"})).unwrap();
        s.run("edit.vertex", &json!({"layer": "Shapes", "row": 0, "action": "move", "index": 0, "lon": -0.1, "lat": 0})).unwrap();
        let refused = s.run("pg.saveEdits", &json!({"layer": "Shapes"})).unwrap_err();
        assert!(refused.contains("curve type"), "{wkt}: {refused}");
        let sql = format!("SELECT name, ST_AsEWKB(geom) = ST_AsEWKB(ST_GeomFromText($1, 4326)) FROM {table} WHERE id = 1");
        let row = live.db.query_one(&sql, &[&wkt]).unwrap();
        assert_eq!(row.get::<_, String>(0), "Bend", "{wkt}");
        assert!(row.get::<_, bool>(1), "{wkt}");
    }
}

/// What opening a table loses is said when it is loaded for editing and when its rows are read
/// again: the system assumed when none is given, a shift its `crs` gives that isn't applied, the rows
/// in another system than the first (#5426). Heights are kept, so nothing is said of them (#726).
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_add_layer_says_what_opening_lost_live() {
    use rustgis_data::loss::LossCode::{self, ApproximatedTransformation, AssumedCrs, DroppedFeature};
    let bound = r#"BOUNDCRS[SOURCECRS[PROJCRS["ED50 / UTM zone 31N",BASEGEOGCRS["ED50",DATUM["European Datum 1950",ELLIPSOID["International 1924",6378388,297]]],CONVERSION["UTM zone 31N",METHOD["Transverse Mercator"],PARAMETER["Latitude of natural origin",0],PARAMETER["Longitude of natural origin",3],PARAMETER["Scale factor at natural origin",0.9996],PARAMETER["False easting",500000],PARAMETER["False northing",0]],CS[Cartesian,2],AXIS["easting",east],AXIS["northing",north],LENGTHUNIT["metre",1],ID["EPSG",23031]]],TARGETCRS[GEOGCRS["WGS 84",DATUM["World Geodetic System 1984",ELLIPSOID["WGS 84",6378137,298.257223563]],CS[ellipsoidal,2],AXIS["latitude",north],AXIS["longitude",east],ANGLEUNIT["degree",0.0174532925199433],ID["EPSG",4326]]],ABRIDGEDTRANSFORMATION["ED50 to WGS 84 (NTv2)",METHOD["NTv2"],PARAMETERFILE["Latitude and longitude difference file","SPED2ETV2.gsb"]]]"#;
    let shifted = r#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563],TOWGS84[1,2,3,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433],AUTHORITY["EPSG","4326"]]"#;
    let Some(mut live) = ExportDb::open(&["notes_flat", "notes_z", "notes_mixed"]) else { return };
    let [flat, z, mixed] = [0, 1, 2].map(|i| format!("public.{}", live.tables[i]));
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {flat} (id int PRIMARY KEY, geom geometry);
             INSERT INTO {flat} VALUES (1, ST_MakePoint(5, 6));
             CREATE TABLE {z} (id int PRIMARY KEY, geom geometry);
             INSERT INTO {z} VALUES (1, ST_SetSRID(ST_MakePoint(1, 2, 7), 4326)), (2, ST_SetSRID(ST_MakePoint(3, 4), 4326));
             CREATE TABLE {mixed} (id int PRIMARY KEY, geom geometry);
             INSERT INTO {mixed} VALUES (1, ST_SetSRID(ST_MakePoint(1, 2), 4326)), (2, ST_SetSRID(ST_MakePoint(3, 4), 3857)),
                 (3, ST_SetSRID(ST_MakePoint(5, 6), 3857)), (4, NULL), (5, ST_GeomFromText('POINT EMPTY', 3857));"
        ))
        .unwrap();
    let mut s = live.session();
    let near = "ST_Intersects(geom, ST_MakeEnvelope(0, 0, 9, 9, 4326))";
    let cases: [(&str, serde_json::Value, &[LossCode]); 10] = [
        ("None", json!({"table": flat}), &[AssumedCrs]),
        ("Grid", json!({"table": flat, "crs": bound}), &[ApproximatedTransformation]),
        ("Shift", json!({"table": flat, "crs": shifted}), &[ApproximatedTransformation]),
        ("Code", json!({"table": flat, "crs": "EPSG:23031"}), &[]),
        ("Heights", json!({"table": z}), &[]),
        ("Flat row", json!({"table": z, "where": "id = 2"}), &[]),
        ("Mixed", json!({"table": mixed}), &[DroppedFeature]),
        ("One other", json!({"table": mixed, "where": "id < 3"}), &[DroppedFeature]),
        ("No other", json!({"table": mixed, "where": "id = 1"}), &[]),
        // PostGIS refuses to compare the rows in another system with the envelope.
        ("Near", json!({"table": mixed, "where": near}), &[DroppedFeature]),
    ];
    for (name, mut params, lost) in cases {
        params["name"] = json!(name);
        for (command, params) in [("pg.addLayer", params), ("pg.discardEdits", json!({"layer": name}))] {
            let mark = s.notice_mark();
            s.run(command, &params).unwrap();
            let said = s.notices_since(mark);
            assert_eq!(said.iter().filter_map(|n| n.loss()).collect::<Vec<_>>(), lost, "{command} {name}: {said:?}");
            let left_out = match name {
                "Mixed" => Some("2 rows in one other than EPSG:4326 are left out"),
                "One other" => Some("1 row in one other than EPSG:4326 is left out"),
                "Near" => Some("rows in one other than EPSG:4326 are left out, and couldn't be counted"),
                _ => None,
            };
            let others: Vec<_> = said.iter().filter(|n| n.text.contains("doesn't fix a coordinate system")).collect();
            assert_eq!(others.len(), usize::from(left_out.is_some()), "{command} {name}: {said:?}");
            assert!(left_out.is_none_or(|text| others.iter().all(|n| n.text.ends_with(&format!(": {text}")))), "{others:?}");
            let layer = s.map().layers.iter().find(|l| l.name == name).unwrap();
            assert!(!layer.dataset.zm_dropped, "{command} {name}");
            // The table's SRID gives no vertical system.
            let block = (name == "Heights").then(rustgis_data::crs_block::CrsBlock::unknown);
            assert_eq!(layer.dataset.crs_block, block, "{command} {name}");
            let heights: Vec<_> =
                layer.dataset.features.rows().map(|row| row.zm().as_deref().and_then(|zm| zm.z()).map(<[f64]>::to_vec)).collect();
            assert!(heights.iter().skip(1).all(Option::is_none), "{command} {name}: {heights:?}");
            assert_eq!(heights.first().cloned().flatten(), (name == "Heights").then(|| vec![7.0]), "{command} {name}");
        }
    }
    // A layer whose name is taken is said by the name it gets.
    let mark = s.notice_mark();
    s.run("pg.addLayer", &json!({"table": mixed, "name": "Mixed"})).unwrap();
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.starts_with("Mixed (2): ") && n.loss() == Some(DroppedFeature)), "{said:?}");
    assert!(!said.iter().any(|n| n.text.starts_with("Mixed: ")), "{said:?}");
    // Add From Database reads its `crs` the same way.
    let mark = s.notice_mark();
    s.run("layer.addDatabase", &json!({"database": live.url, "layer": flat, "crs": shifted})).unwrap();
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.loss() == Some(ApproximatedTransformation)), "{said:?}");
}

/// A save that leaves a row's heights in the table, though the layer has none, says so and counts it.
/// Loaded again after the table's SRID changed, a layer takes the new one's vertical system (#726).
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_heights_kept_and_loaded_again_live() {
    use rustgis_data::crs_block::CrsBlock;
    let Some(mut live) = ExportDb::open(&["zm_kept", "zm_again"]) else { return };
    let [kept, again] = [0, 1].map(|i| format!("public.{}", live.tables[i]));
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {kept} (id int PRIMARY KEY, geom geometry(PointZ, 4326), label text);
             INSERT INTO {kept} VALUES (1, ST_SetSRID(ST_MakePoint(1, 2, 7), 4326), 'original');
             CREATE TABLE {again} (id int PRIMARY KEY, geom geometry(PointZ, 7415));
             INSERT INTO {again} VALUES (1, ST_SetSRID(ST_MakePoint(155000, 463000, 7), 7415));"
        ))
        .unwrap();
    let mut s = live.session();
    s.map_mut().editing.settings.enabled = true;
    s.run("pg.addLayer", &json!({"table": kept, "name": "Kept"})).unwrap();
    let set_point = |s: &mut Session, point| {
        s.run("edit.setGeometry", &json!({"layer": "Kept", "row": 0, "geometry": {"type": "Point", "coordinates": point}})).unwrap();
    };
    set_point(&mut s, json!([1, 2]));
    let layer = s.map_mut().layers.iter_mut().find(|l| l.name == "Kept").unwrap();
    assert_eq!(layer.dataset.features.zm(0).as_deref().and_then(rustgis_data::Zm::z), Some(&[7.0][..]));

    // Simulate a layer saved by a version that read the point without its height.
    let point = layer.dataset.features.geometry(0).unwrap().into_owned();
    layer.dataset.features.set_geometry(0, Some(point), &mut rustgis_data::ZmDrops::default());
    s.run("edit.setValue", &json!({"layer": "Kept", "row": 0, "field": "label", "value": "edited"})).unwrap();
    for (said, expected) in [(1, "POINT Z (1 2 7)"), (0, "POINT Z (1 2 9)")] {
        if said == 0 {
            set_point(&mut s, json!([1, 2, 9]));
        }
        let mark = s.notice_mark();
        s.run("pg.saveEdits", &json!({"layer": "Kept"})).unwrap();
        let notices = s.notices_since(mark);
        assert_eq!(notices.iter().filter(|n| n.text.contains("1 feature(s) without heights")).count(), said, "{notices:?}");
        let row = live.db.query_one(format!("SELECT ST_AsText(geom), label FROM {kept}").as_str(), &[]).unwrap();
        assert_eq!(row.get::<_, String>(0), expected);
        assert_eq!(row.get::<_, String>(1), "edited");
    }

    s.run("pg.addLayer", &json!({"table": again, "name": "Again"})).unwrap();
    let block = |s: &Session| s.map().layers.iter().find(|l| l.name == "Again").unwrap().dataset.crs_block.clone();
    assert_eq!(block(&s), CrsBlock::of_epsg(7415));
    live.db
        .batch_execute(&format!("ALTER TABLE {again} ALTER COLUMN geom TYPE geometry(PointZ, 28992) USING ST_SetSRID(geom, 28992)"))
        .unwrap();
    s.run("pg.discardEdits", &json!({"layer": "Again"})).unwrap();
    assert_eq!(block(&s), Some(CrsBlock::unknown()));
}

/// Adding a table says the codes for missing values its numbers hold, and nothing for ordinary ones.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_add_layer_says_missing_codes_live() {
    /// Drops the test's tables, however the test ends.
    struct Cleanup(String, String);
    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Ok(mut c) = postgres::Client::connect(&self.0, postgres::NoTls) {
                let _ = c.batch_execute(&format!("DROP TABLE IF EXISTS public.{0}; DROP TABLE IF EXISTS public.{0}_clean", self.1));
            }
        }
    }
    let Some(url) = test_postgis_url() else { return };
    let mut db = postgres::Client::connect(&url, postgres::NoTls).unwrap();
    let table = format!("rustgis_codes_test_{}", std::process::id());
    let _cleanup = Cleanup(url.clone(), table.clone());
    for (name, v) in [(table.clone(), "-99997"), (format!("{table}_clean"), "5")] {
        db.batch_execute(&format!(
            "CREATE TABLE public.{name} (id int PRIMARY KEY, v int, geom geometry(Point, 4326));
             INSERT INTO public.{name} SELECT n, CASE WHEN n < 4 THEN {v} ELSE 7 END, ST_SetSRID(ST_MakePoint(n, n), 4326)
             FROM generate_series(1, 4) n;"
        ))
        .unwrap();
    }
    let said = |name: &str| {
        let mut s = crate::common::new_session(Project::default());
        s.run("pg.connect", &json!({"connection": url})).unwrap();
        let mark = s.notice_mark();
        s.run("pg.addLayer", &json!({"table": format!("public.{name}"), "name": "T"})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.text.contains("missing values")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let lossy = said(&table);
    assert_eq!(lossy.len(), 1, "{lossy:?}");
    assert!(lossy[0].starts_with("T: ") && lossy[0].contains("-99997 in 'v' (3 rows)"), "{lossy:?}");
    let clean = said(&format!("{table}_clean"));
    assert!(clean.is_empty(), "{clean:?}");
}

#[cfg(not(target_arch = "wasm32"))]
fn check_postgis_readback(case: &str, trigger: Option<&str>, expected: (f64, f64, &str)) {
    let Some(mut live) = ExportDb::open(&[case]) else { return };
    let table = format!("public.{}", live.tables[0]);
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {table} (id int PRIMARY KEY, name text, geom geometry(Point, 3826));
             INSERT INTO {table} VALUES (1, 'seed', ST_SetSRID(ST_MakePoint(305990, 2769990), 3826))"
        ))
        .unwrap();
    if let Some(body) = trigger {
        live.db
            .batch_execute(&format!(
                "CREATE FUNCTION pg_temp.adjust() RETURNS trigger LANGUAGE plpgsql AS $$
                   BEGIN {body}; RETURN NEW; END $$;
                 CREATE TRIGGER adjust BEFORE UPDATE ON {table} FOR EACH ROW EXECUTE FUNCTION pg_temp.adjust()"
            ))
            .unwrap();
    }
    let mut s = live.session();
    let layer = json!({"layer": "T"});
    s.run("pg.addLayer", &json!({"table": table, "name": "T"})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    if expected.2 == "seed" {
        s.run("edit.vertex", &json!({"layer":"T", "row":0, "index":0, "action":"move", "x":306000.4, "y":2770000.6})).unwrap();
    } else {
        s.run("edit.setValue", &json!({"layer":"T", "row":0, "field":"name", "value":"Maple"})).unwrap();
    }
    assert_eq!(s.run("pg.pendingEdits", &layer).unwrap()["updates"], 1);
    let mark = s.notice_mark();
    assert_eq!(s.run("pg.saveEdits", &layer).unwrap()["updated"], 1);
    let sql = format!("SELECT ST_X(geom), ST_Y(geom), name, xmin::text::int8 FROM {table} WHERE id = 1");
    let stored = live.db.query_one(sql.as_str(), &[]).unwrap();
    let actual = (stored.get::<_, f64>(0), stored.get::<_, f64>(1), stored.get::<_, &str>(2));
    assert_eq!(actual, expected);
    let check = |s: &mut Session| {
        let l = s.map().layers.iter().find(|l| l.name == "T").unwrap();
        let ds = &l.dataset;
        assert_eq!(ds.coord_crs().epsg(), 3826);
        let rustgis_data::Geometry::Point(p) = *ds.features.geometry(0).unwrap() else { panic!() };
        let name = ds.value(0, ds.field_index("name").unwrap()).as_str().unwrap();
        assert_eq!((p.x, p.y, name), actual);
        assert_eq!(l.postgis.as_ref().unwrap().versions.get(1).unwrap().version, stored.get::<_, i64>(3));
        assert_eq!(s.run("pg.pendingEdits", &layer).unwrap()["updates"], 0);
    };
    check(&mut s);
    let notices = s.notices_since(mark);
    let changed: Vec<_> = notices.iter().filter(|n| n.loss().is_some_and(|c| c.spec().id == "changed.database")).collect();
    assert_eq!(changed.len(), usize::from(trigger.is_some()), "{notices:?}");
    if let Some(n) = changed.first() {
        assert!(n.text.contains("1 feature") && n.text.contains(&live.tables[0]), "{n:?}");
    }
    assert_eq!(s.run("pg.saveEdits", &layer).unwrap()["saved"], false);
    s.run("pg.discardEdits", &layer).unwrap();
    check(&mut s);
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_snapped_point_live() {
    check_postgis_readback("xy_snap", Some("NEW.geom := ST_SnapToGrid(NEW.geom, 1)"), (306000.0, 2770001.0, "seed"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_plain_point_live() {
    check_postgis_readback("xy_plain", None, (306000.4, 2770000.6, "seed"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_normalized_text_live() {
    check_postgis_readback("attr_upper", Some("NEW.name := upper(NEW.name)"), (305990.0, 2769990.0, "MAPLE"));
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_plain_text_live() {
    check_postgis_readback("attr_plain", None, (305990.0, 2769990.0, "Maple"));
}

/// RETURNING sees the BEFORE trigger's value, while a subsequent AFTER trigger sets the final
/// stored moment. Covers an unzoned timestamp changed by BEFORE+AFTER, an unzoned timestamp
/// restored by AFTER to the submitted UTC instant, and a BEFORE-only shift on an unzoned timestamp.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_final_moment_live() {
    let Some(mut live) = ExportDb::open(&["final_moment"]) else { return };
    let table = format!("public.{}", live.tables[0]);
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {table} (id int PRIMARY KEY, seen timestamptz, geom geometry(Point, 3826)); \
             INSERT INTO {table} VALUES (1, '2026-01-01T00:00:00Z', ST_SetSRID(ST_MakePoint(305990, 2769990), 3826)); \
             CREATE FUNCTION pg_temp.before_moment() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN IF pg_trigger_depth() = 1 THEN NEW.seen := NEW.seen + interval '1 hour'; END IF; RETURN NEW; END $$; \
             CREATE FUNCTION pg_temp.after_moment() RETURNS trigger LANGUAGE plpgsql AS $$ \
             BEGIN IF pg_trigger_depth() = 1 THEN UPDATE {table} SET seen = '2026-01-02T00:00:00Z' WHERE id = NEW.id; END IF; RETURN NULL; END $$; \
             CREATE TRIGGER before_moment BEFORE UPDATE ON {table} FOR EACH ROW EXECUTE FUNCTION pg_temp.before_moment(); \
             CREATE TRIGGER after_moment AFTER UPDATE ON {table} FOR EACH ROW EXECUTE FUNCTION pg_temp.after_moment();"
        ))
        .unwrap();
    let mut s = live.session();
    let result = s.run("pg.addLayer", &json!({"table": table, "name": "T"})).unwrap();
    let id = result["layers"][0].as_u64().unwrap() as u32;
    let layer = json!({"layer": "T"});
    s.run("edit.enable", &json!({"on": true})).unwrap();

    // Unzoned 2026-01-03T00:00:00 -> RETURNING has +1h, AFTER replaces with 2026-01-02T00:00:00Z.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "seen", "value": "2026-01-03T00:00:00"})).unwrap();
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    let table_time = |db: &mut postgres::Client| -> String {
        db.query_one(format!("SELECT to_char(seen AT TIME ZONE 'UTC', 'YYYY-MM-DD\"T\"HH24:MI:SS\"Z\"') FROM {table}").as_str(), &[])
            .unwrap()
            .get(0)
    };
    let stored = table_time(&mut live.db);
    let ds = &s.map().layer(id).unwrap().dataset;
    assert_eq!(stored, "2026-01-02T00:00:00Z");
    assert_eq!(ds.value(0, ds.field_index("seen").unwrap()).to_string(), stored);
    assert_eq!(s.run("pg.pendingEdits", &layer).unwrap()["updates"], 0);
    assert!(
        s.notices_since(mark).iter().any(|n| n.loss().is_some_and(|c| c.spec().id == "changed.database")),
        "{:?}",
        s.notices_since(mark)
    );

    // Unzoned 2026-01-02T00:00:00 -> RETURNING has +1h, AFTER restores the submitted UTC instant.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "seen", "value": "2026-01-02T00:00:00"})).unwrap();
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    let stored = table_time(&mut live.db);
    let ds = &s.map().layer(id).unwrap().dataset;
    assert_eq!(stored, "2026-01-02T00:00:00Z");
    assert_eq!(ds.value(0, ds.field_index("seen").unwrap()).to_string(), stored);
    assert!(s.notices_since(mark).iter().all(|n| !n.loss().is_some_and(|c| c.spec().id == "changed.database")));

    // Drop AFTER trigger: BEFORE trigger adds +1h to an unzoned timestamp and must report changed.database.
    live.db.batch_execute(&format!("DROP TRIGGER after_moment ON {table}")).unwrap();
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "seen", "value": "2026-01-04T00:00:00"})).unwrap();
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    let stored = table_time(&mut live.db);
    let ds = &s.map().layer(id).unwrap().dataset;
    assert_eq!(stored, "2026-01-04T01:00:00Z");
    assert_eq!(ds.value(0, ds.field_index("seen").unwrap()).to_string(), stored);
    assert!(
        s.notices_since(mark).iter().any(|n| n.loss().is_some_and(|c| c.spec().id == "changed.database")),
        "{:?}",
        s.notices_since(mark)
    );

    // Drop BEFORE trigger: an offset-valued timestamp stored as the same UTC instant must update
    // the layer to UTC without emitting a false changed.database notice (the offset notice covers it).
    live.db.batch_execute(&format!("DROP TRIGGER before_moment ON {table}")).unwrap();
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "seen", "value": "2026-01-05T10:00:00+02:00"})).unwrap();
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    let stored = table_time(&mut live.db);
    let ds = &s.map().layer(id).unwrap().dataset;
    assert_eq!(stored, "2026-01-05T08:00:00Z");
    assert_eq!(ds.value(0, ds.field_index("seen").unwrap()).to_string(), stored);
    assert_eq!(s.run("pg.pendingEdits", &layer).unwrap()["updates"], 0);
    assert!(
        s.notices_since(mark).iter().all(|n| !n.loss().is_some_and(|c| c.spec().id == "changed.database")),
        "{:?}",
        s.notices_since(mark)
    );
}

/// Edge cases for PostGIS save readback: attribute-only insert into a nullable geometry column
/// (plus later drawing a shape onto it), unchanged float8 NaN attribute, and attribute-only update
/// keeping table Z/M.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_edge_cases_live() {
    let Some(mut live) = ExportDb::open(&["readback_edges"]) else { return };
    let table = format!("public.{}", live.tables[0]);
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {table} ( \
                 id int PRIMARY KEY, \
                 name text DEFAULT 'from_db', \
                 score float8, \
                 geom geometry(PointZ, 3826) \
             ); \
             INSERT INTO {table} VALUES (1, 'seed', 'NaN'::float8, ST_SetSRID(ST_MakePoint(305990, 2769990, 42), 3826));"
        ))
        .unwrap();
    let mut s = live.session();
    let result = s.run("pg.addLayer", &json!({"table": table, "name": "T"})).unwrap();
    let id = result["layers"][0].as_u64().unwrap() as u32;
    let layer = json!({"layer": "T"});
    s.run("edit.enable", &json!({"on": true})).unwrap();

    // 1. Attribute-only update with unchanged NaN score and stripped local Z: table Z is kept
    //    (zm_kept notice), and neither NaN nor table Z produces a false changed.database notice.
    {
        let l = s.map_mut().layer_mut(id).unwrap();
        let geom = l.dataset.features.geometry(0).unwrap().into_owned();
        l.dataset.features.set_shape(0, Some(rustgis_data::Shape::flat(geom)), &mut rustgis_data::ZmDrops::default());
    }
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "oak"})).unwrap();
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    let notices = s.notices_since(mark);
    assert!(notices.iter().all(|n| !n.loss().is_some_and(|c| c.spec().id == "changed.database")), "{notices:?}");
    assert!(notices.iter().any(|n| n.text.contains("without heights or measures") && n.text.contains("were kept")), "{notices:?}");

    // 2. Attribute-only insert (geometry: None) into a nullable geometry column succeeds and reads
    //    back database defaults; drawing a shape on that NULL-geometry row later saves cleanly too.
    {
        let l = s.map_mut().layer_mut(id).unwrap();
        let fields = l.dataset.fields.clone();
        let mut attrs = vec![rustgis_data::Value::Null; fields.len()];
        attrs[fields.iter().position(|f| f.name == "id").unwrap()] = rustgis_data::Value::Int(2);
        l.dataset.features.push_row(rustgis_data::Feature::new(2, None, attrs));
    }
    let mark = s.notice_mark();
    assert_eq!(s.run("pg.saveEdits", &layer).unwrap()["inserted"], 1);
    let ds = &s.map().layer(id).unwrap().dataset;
    let row2 = ds.features.iter().position(|f| f.id == 2).unwrap();
    assert!(ds.features.geometry(row2).is_none());
    assert_eq!(ds.value(row2, ds.field_index("name").unwrap()).as_str(), Some("from_db"));
    assert!(s.notices_since(mark).iter().any(|n| n.loss().is_some_and(|c| c.spec().id == "changed.database")));
    {
        let l = s.map_mut().layer_mut(id).unwrap();
        let pt = rustgis_data::Geometry::Point(rustgis_geom::Coord::new(305995.0, 2769995.0));
        let zm = rustgis_data::Zm::new(Some(vec![10.0]), None).unwrap();
        let shape = rustgis_data::Shape::with_zm(pt, zm).unwrap();
        l.dataset.features.set_shape(row2, Some(shape), &mut rustgis_data::ZmDrops::default());
    }
    assert_eq!(s.run("pg.saveEdits", &layer).unwrap()["updated"], 1);
    let stored: String = live.db.query_one(format!("SELECT ST_AsText(geom) FROM {table} WHERE id = 2").as_str(), &[]).unwrap().get(0);
    assert_eq!(stored, "POINT Z (305995 2769995 10)");
    let ds = &s.map().layer(id).unwrap().dataset;
    let rustgis_data::Geometry::Point(p2) = *ds.features.geometry(row2).unwrap() else { panic!() };
    assert_eq!((p2.x, p2.y), (305995.0, 2769995.0));
    assert_eq!(ds.features.row(row2).unwrap().zm().as_deref().and_then(|z| z.z()), Some([10.0].as_slice()));
    assert_eq!(s.run("pg.pendingEdits", &layer).unwrap()["updates"], 0);
}

/// A deferred constraint trigger writes the saved rows as the save commits, with the version the
/// save gave them: the layer takes what it stored, a later edit of another field doesn't write the
/// old value over it, and a row it deleted is said and conflicts. Without one nothing is said.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_deferred_trigger_live() {
    let Some(mut live) = ExportDb::open(&["deferred"]) else { return };
    let table = format!("public.{}", live.tables[0]);
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {table} (id int PRIMARY KEY, name text, n int, geom geometry(Point, 3826)); \
             INSERT INTO {table} SELECT i, 'seed', i, ST_SetSRID(ST_MakePoint(305990 + i, 2769990), 3826) FROM generate_series(1, 3) i;"
        ))
        .unwrap();
    let mut s = live.session();
    let result = s.run("pg.addLayer", &json!({"table": table, "name": "T"})).unwrap();
    let id = result["layers"][0].as_u64().unwrap() as u32;
    let layer = json!({"layer": "T"});
    s.run("edit.enable", &json!({"on": true})).unwrap();
    let set = |s: &mut Session, row: usize, field: &str, value: serde_json::Value| {
        s.run("edit.setValue", &json!({"layer": "T", "row": row, "field": field, "value": value})).unwrap();
    };
    let changed = |s: &Session, mark| {
        let notices = s.notices_since(mark);
        notices.iter().filter(|n| n.loss().is_some_and(|c| c.spec().id == "changed.database")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };

    // Nothing runs at commit: nothing is said.
    set(&mut s, 0, "name", json!("plain"));
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    assert!(changed(&s, mark).is_empty(), "{:?}", s.notices_since(mark));

    live.db
        .batch_execute(&format!(
            "CREATE FUNCTION pg_temp.at_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               IF NEW.name = 'gone' THEN DELETE FROM {table} WHERE id = NEW.id; \
               ELSIF NEW.name <> upper(NEW.name) THEN \
                 UPDATE {table} SET name = upper(name), geom = ST_Translate(geom, 0, 10) WHERE id = NEW.id; \
               END IF; RETURN NULL; END $$; \
             CREATE CONSTRAINT TRIGGER at_commit AFTER INSERT OR UPDATE ON {table} \
               DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION pg_temp.at_commit();"
        ))
        .unwrap();
    let stored = |db: &mut postgres::Client, key: i32| {
        let r = db.query_one(format!("SELECT name, n, ST_Y(geom), xmin::text::int8 FROM {table} WHERE id = $1").as_str(), &[&key]).unwrap();
        (r.get::<_, String>(0), r.get::<_, i32>(1), r.get::<_, f64>(2), r.get::<_, i64>(3))
    };
    let held = |s: &Session, key: u64| {
        let l = s.map().layer(id).unwrap();
        let ds = &l.dataset;
        let row = ds.features.iter().position(|f| f.id == key).unwrap();
        let rustgis_data::Geometry::Point(p) = *ds.features.geometry(row).unwrap() else { panic!() };
        let name = ds.value(row, ds.field_index("name").unwrap()).as_str().unwrap().to_string();
        let n = ds.value(row, ds.field_index("n").unwrap()).as_f64().unwrap() as i32;
        (name, n, p.y, l.postgis.as_ref().unwrap().versions.get(key).unwrap().version)
    };

    // An updated and an inserted row, both written again at commit.
    set(&mut s, 0, "name", json!("oak"));
    {
        let l = s.map_mut().layer_mut(id).unwrap();
        let mut attrs = vec![rustgis_data::Value::Null; l.dataset.fields.len()];
        attrs[l.dataset.field_index("id").unwrap()] = rustgis_data::Value::Int(9);
        attrs[l.dataset.field_index("name").unwrap()] = rustgis_data::Value::Text("elm".into());
        attrs[l.dataset.field_index("n").unwrap()] = rustgis_data::Value::Int(9);
        let at = rustgis_data::Geometry::Point(rustgis_geom::Coord::new(306000.0, 2770000.0));
        l.dataset.features.push_row(rustgis_data::Feature::new(9, Some(at), attrs));
    }
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    for (key, name, y) in [(1, "OAK", 2770000.0), (9, "ELM", 2770010.0)] {
        let now = stored(&mut live.db, key);
        assert_eq!((now.0.as_str(), now.2), (name, y));
        assert_eq!(held(&s, key as u64), now);
    }
    let said = changed(&s, mark);
    assert!(said.len() == 1 && said[0].contains("2 feature(s)"), "{said:?}");
    let pending = s.run("pg.pendingEdits", &layer).unwrap();
    assert_eq!((&pending["updates"], &pending["inserts"]), (&json!(0), &json!(0)));

    // The next edit writes only its own field.
    set(&mut s, 0, "n", json!(50));
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    let now = stored(&mut live.db, 1);
    assert_eq!((now.0.as_str(), now.1, now.2), ("OAK", 50, 2770000.0));
    assert_eq!(held(&s, 1), now);
    assert!(changed(&s, mark).is_empty(), "{:?}", s.notices_since(mark));

    // Deleted at commit: said, and a later edit of it is a conflict.
    set(&mut s, 1, "name", json!("gone"));
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    let said = changed(&s, mark);
    assert!(said.len() == 1 && said[0].contains("1 saved feature(s) couldn't be read back"), "{said:?}");
    set(&mut s, 1, "n", json!(7));
    let refused = s.run("pg.saveEdits", &layer).unwrap_err().to_string();
    assert!(refused.contains("row 2 was deleted"), "{refused}");

    // Changed at commit to a polygon, which the layer of points doesn't read back: said, and never written over.
    live.db
        .batch_execute(&format!(
            "ALTER TABLE {table} ALTER COLUMN geom TYPE geometry(Geometry, 3826); \
             CREATE OR REPLACE FUNCTION pg_temp.at_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               IF NEW.name = 'curve' THEN UPDATE {table} SET name = 'at commit', \
                 geom = ST_Buffer(geom, 5) WHERE id = NEW.id; \
               END IF; RETURN NULL; END $$;"
        ))
        .unwrap();
    // (Changing the column's type wrote every row again.)
    s.run("pg.discardEdits", &layer).unwrap();
    let row = s.map().layer(id).unwrap().dataset.features.iter().position(|f| f.id == 3).unwrap();
    set(&mut s, row, "name", json!("curve"));
    let mark = s.notice_mark();
    s.run("pg.saveEdits", &layer).unwrap();
    let said = changed(&s, mark);
    assert!(said.len() == 1 && said[0].contains("couldn't be read back"), "{said:?}");
    set(&mut s, row, "n", json!(8));
    let refused = s.run("pg.saveEdits", &layer).unwrap_err().to_string();
    assert!(refused.contains("row 3 was changed"), "{refused}");
    let name: String = live.db.query_one(format!("SELECT name FROM {table} WHERE id = 3").as_str(), &[]).unwrap().get(0);
    assert_eq!(name, "at commit");
}

/// A key that a table inheriting from the layer's holds too rolls the save back, whether the layer
/// would show that row or not. One that gets there as the save commits is said, and a later edit of
/// it isn't written over either row.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_twice_the_key_live() {
    // (The child first, to be dropped first.)
    let Some(mut live) = ExportDb::open(&["key_child", "key_parent"]) else { return };
    let (child, table) = (format!("public.{}", live.tables[0]), format!("public.{}", live.tables[1]));
    // When the child's row gets there: with the layer's own, so at the same version (an empty shape,
    // which the layer leaves out), as the row is written, or as the save commits.
    for when_made in ["before", "written", "commit"] {
        let at_commit = when_made == "commit";
        let (kind, when) = if at_commit { ("CONSTRAINT", "DEFERRABLE INITIALLY DEFERRED") } else { ("", "") };
        let word = if when_made == "before" { "never" } else { "oak" };
        let empty = "ST_GeomFromText('POINT EMPTY', 4326)";
        let first = if when_made == "before" { format!("INSERT INTO {child} VALUES (1, 'child', {empty});") } else { String::new() };
        live.db
            .batch_execute(&format!(
                "DROP TABLE IF EXISTS {child}; DROP TABLE IF EXISTS {table}; \
                 CREATE TABLE {table} (id int PRIMARY KEY, name text, geom geometry(Geometry, 4326)); \
                 INSERT INTO {table} VALUES (1, 'seed', ST_SetSRID(ST_MakePoint(1, 1), 4326)); \
                 CREATE TABLE {child} () INHERITS ({table}); {first} \
                 CREATE OR REPLACE FUNCTION pg_temp.copied() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
                   IF NEW.name = '{word}' THEN INSERT INTO {child} VALUES (NEW.id, 'child', NEW.geom); END IF; RETURN NULL; END $$; \
                 CREATE {kind} TRIGGER copied AFTER UPDATE ON {table} {when} FOR EACH ROW EXECUTE FUNCTION pg_temp.copied();"
            ))
            .unwrap();
        let mut s = live.session();
        s.run("pg.addLayer", &json!({"table": table, "name": "T"})).unwrap();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        let set = |s: &mut Session, name: &str| {
            s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": name})).unwrap();
        };
        set(&mut s, "oak");
        let mark = s.notice_mark();
        let saved = s.run("pg.saveEdits", &json!({"layer": "T"}));
        let mut names = || -> Vec<String> {
            live.db.query(format!("SELECT name FROM {table} ORDER BY 1").as_str(), &[]).unwrap().iter().map(|r| r.get(0)).collect()
        };
        if !at_commit {
            let refused = saved.unwrap_err().to_string();
            assert!(refused.contains("more than one row has the key 1") && refused.contains("Nothing was saved"), "{when_made}: {refused}");
            assert_eq!(names(), if when_made == "before" { vec!["child", "seed"] } else { vec!["seed"] });
            continue;
        }
        saved.unwrap();
        let notices = s.notices_since(mark);
        assert_eq!(notices.iter().filter(|n| n.loss().is_some_and(|c| c.spec().id == "changed.database")).count(), 1, "{notices:?}");
        set(&mut s, "elm");
        let refused = s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap_err().to_string();
        assert!(refused.contains("row 1 was changed"), "{refused}");
        assert_eq!(names(), ["child", "oak"]);
    }
}

/// A new row's key given to a second row as it is written, and a key to delete that two rows have,
/// roll the save back too, though a trigger keeps another row so that as many go as were asked.
/// (Both of the second rows have an empty shape, which the layer leaves out.)
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_twice_the_key_inserted_or_deleted_live() {
    let Some(mut live) = ExportDb::open(&["twice_child", "twice_parent"]) else { return };
    let (child, table) = (format!("public.{}", live.tables[0]), format!("public.{}", live.tables[1]));
    let empty = "ST_GeomFromText('POINT EMPTY', 4326)";
    live.db
        .batch_execute(&format!(
            "CREATE TABLE {table} (id serial PRIMARY KEY, name text, geom geometry(Geometry, 4326)); \
             INSERT INTO {table} (name, geom) SELECT 'seed', ST_SetSRID(ST_MakePoint(i, i), 4326) FROM generate_series(1, 2) i; \
             CREATE TABLE {child} () INHERITS ({table}); INSERT INTO {child} VALUES (1, 'child', {empty}); \
             CREATE FUNCTION pg_temp.copied() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               INSERT INTO {child} VALUES (NEW.id, 'child', {empty}); RETURN NULL; END $$; \
             CREATE TRIGGER copied AFTER INSERT ON {table} FOR EACH ROW EXECUTE FUNCTION pg_temp.copied(); \
             CREATE FUNCTION pg_temp.keep() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               IF OLD.id = 2 THEN RETURN NULL; END IF; RETURN OLD; END $$; \
             CREATE TRIGGER keep BEFORE DELETE ON {table} FOR EACH ROW EXECUTE FUNCTION pg_temp.keep();"
        ))
        .unwrap();
    let rows = |live: &mut ExportDb| -> i64 { live.db.query_one(format!("SELECT count(*) FROM {table}").as_str(), &[]).unwrap().get(0) };
    let edits = [
        (
            "edit.addFeature",
            json!({"layer": "T", "geometry": {"type": "Point", "coordinates": [5.0, 5.0]}}),
            "more than one row has the key 3",
        ),
        ("edit.delete", json!({}), "more than one row has the key 1"),
    ];
    for (command, args, why) in edits {
        let mut s = live.session();
        s.run("pg.addLayer", &json!({"table": table, "name": "T"})).unwrap();
        s.run("edit.enable", &json!({"on": true})).unwrap();
        s.run("select.byAttributes", &json!({"layer": "T", "where": "name = 'seed'"})).unwrap();
        s.run(command, &args).unwrap();
        let refused = s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap_err().to_string();
        assert!(refused.contains(why) && refused.contains("Nothing was saved"), "{refused}");
        assert_eq!(rows(&mut live), 3, "{command}");
    }
}

/// When the rows can't be checked after the commit, the save stands and says so, and none of them
/// is written over later: what the trigger stored isn't known.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table and role creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_readback_unchecked_after_commit_live() {
    let Some(mut live) = ExportDb::open(&["unchecked", "unchecked_pid"]) else { return };
    let (table, pids) = (format!("public.{}", live.tables[0]), format!("public.{}", live.tables[1]));
    let role = format!("{}_role", live.tables[0]);
    // At commit the trigger leaves the connection as a role that can't read the table.
    live.db
        .batch_execute(&format!(
            "DROP ROLE IF EXISTS {role}; CREATE ROLE {role} NOLOGIN; GRANT {role} TO CURRENT_USER; CREATE TABLE {pids} (pid int); \
             CREATE TABLE {table} (id int PRIMARY KEY, name text, n int, geom geometry(Point, 4326)); \
             INSERT INTO {table} SELECT i, 'seed', i, ST_SetSRID(ST_MakePoint(i, i), 4326) FROM generate_series(1, 2) i; \
             CREATE FUNCTION pg_temp.at_commit() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN \
               IF NEW.name <> upper(NEW.name) THEN UPDATE {table} SET name = upper(name) WHERE id = NEW.id; \
                 INSERT INTO {pids} VALUES (pg_backend_pid()); PERFORM set_config('role', '{role}', false); \
               END IF; RETURN NULL; END $$; \
             CREATE CONSTRAINT TRIGGER at_commit AFTER UPDATE ON {table} \
               DEFERRABLE INITIALLY DEFERRED FOR EACH ROW EXECUTE FUNCTION pg_temp.at_commit();"
        ))
        .unwrap();
    // A connection of its own: sessions of one address share theirs, and this one's changes role and
    // is ended.
    let more = if !live.url.contains("://") {
        ' '
    } else if live.url.contains('?') {
        '&'
    } else {
        '?'
    };
    live.url.push_str(&format!("{more}application_name={role}"));
    let mut s = live.session();
    s.run("pg.addLayer", &json!({"table": table, "name": "T"})).unwrap();
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "name", "value": "oak"})).unwrap();
    let mark = s.notice_mark();
    let saved = s.run("pg.saveEdits", &json!({"layer": "T"}));
    let ended = live.db.batch_execute(&format!("SELECT pg_terminate_backend(pid) FROM {pids}; DROP ROLE {role};"));
    assert_eq!(saved.unwrap()["saved"], json!(true));
    ended.unwrap();
    let notices = s.notices_since(mark);
    let said: Vec<_> = notices.iter().filter(|n| n.loss().is_some_and(|c| c.spec().id == "changed.database")).collect();
    assert!(said.len() == 1 && said[0].text.contains("1 feature(s) couldn't be checked"), "{notices:?}");

    // The layer holds `oak` and the table `OAK`: another field's edit doesn't write over it.
    s.run("edit.setValue", &json!({"layer": "T", "row": 0, "field": "n", "value": 5})).unwrap();
    let refused = s.run("pg.saveEdits", &json!({"layer": "T"})).unwrap_err().to_string();
    assert!(refused.contains("row 1 was changed"), "{refused}");
    let row = live.db.query_one(format!("SELECT name, n FROM {table} WHERE id = 1").as_str(), &[]).unwrap();
    assert_eq!((row.get::<_, String>(0).as_str(), row.get::<_, i32>(1)), ("OAK", 1));
}

/// A layer `name` of `rows` squares, each with a text value for `field`, added to `s`.
#[cfg(not(target_arch = "wasm32"))]
fn squares(s: &mut Session, name: &str, field: &str, rows: &[&str]) {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let fields = vec![
        Field::new(field, FieldType::Text),
        Field::new("n", FieldType::Integer),
        Field::new("x", FieldType::Double),
        Field::new("born", FieldType::Date),
        Field::new("seen", FieldType::DateTime),
    ];
    let mut ds = Dataset::new(name, GeometryType::Polygon, fields);
    for (i, text) in rows.iter().enumerate() {
        let at = i as f64;
        let c = |x: f64, y: f64| rustgis_geom::Coord::new(at + x, y);
        let square = Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 1.0), c(0.0, 0.0)]]]);
        let attrs = vec![
            Value::Text((*text).into()),
            Value::Int(i as i64 * 10),
            Value::Float(i as f64 + 0.5),
            rustgis_data::date::Date::parse("2020-01-05").map_or(Value::Null, Value::Date),
            rustgis_data::date::DateTime::parse("2026-03-05T14:30:00Z").map_or(Value::Null, Value::DateTime),
        ];
        ds.push(Some(square), attrs);
    }
    s.map_mut().add_dataset(ds);
}

/// A layer exported to a new table reads back with the same rows, values and geometries.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_export_layer_round_trips_live() {
    let Some(mut live) = ExportDb::open(&["export_round"]) else { return };
    let table = live.tables[0].clone();
    let mut s = live.session();
    squares(&mut s, "Squares", "name", &["a", "b", "c"]);
    let mark = s.notice_mark();
    let r = s.run("pg.exportLayer", &json!({"layer": "Squares", "table": table})).unwrap();
    // Names PostgreSQL takes as they are are not changed, and nothing says so.
    assert_eq!(r["renamed"], json!([]), "{r}");
    let changed = s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedFieldName)).count();
    assert_eq!(changed, 0, "{:?}", s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
    assert_eq!((r["features"].as_u64(), r["replaced"].as_bool()), (Some(3), Some(false)), "{r}");
    let indexed: i64 = live
        .db
        .query_one("SELECT count(*) FROM pg_indexes WHERE schemaname = 'public' AND tablename = $1 AND indexdef LIKE '%gist%'", &[&table])
        .unwrap()
        .get(0);
    assert_eq!(indexed, 1);
    let back = s.run("pg.addLayer", &json!({"table": format!("public.{table}"), "name": "Back"})).unwrap();
    let back = s.map().layer(back["layers"][0].as_u64().unwrap() as u32).unwrap();
    let was = s.map().layers.iter().find(|l| l.name == "Squares").unwrap();
    assert_eq!(back.dataset.features.len(), 3);
    for (i, field) in was.dataset.fields.iter().enumerate() {
        let at = back.dataset.fields.iter().position(|f| f.name == field.name).unwrap_or_else(|| panic!("{} comes back", field.name));
        assert_eq!(back.dataset.fields[at].ty, field.ty, "{}", field.name);
        for (row, (a, b)) in was.dataset.features.rows().zip(back.dataset.features.rows()).enumerate() {
            assert_eq!(a.value(i), b.value(at), "{} of row {row}", field.name);
        }
    }
    for (a, b) in was.dataset.features.rows().zip(back.dataset.features.rows()) {
        assert_eq!(a.geometry(), b.geometry());
    }
}

/// `selectedOnly` writes the selected features alone, less those the layer's query leaves out;
/// without it all are written, and the selection left unused is said.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_export_layer_writes_the_selection_live() {
    let Some(mut live) = ExportDb::open(&["export_selected", "export_whole"]) else { return };
    let (table, whole) = (live.tables[0].clone(), live.tables[1].clone());
    let mut s = live.session();
    squares(&mut s, "Squares", "name", &["a", "b", "c", "d"]);
    s.run("select.byAttributes", &json!({"layer": "Squares", "where": "n >= 10"})).unwrap();
    s.run("layer.definitionQuery", &json!({"layer": "Squares", "where": "n <= 20"})).unwrap();
    let r = s.run("pg.exportLayer", &json!({"layer": "Squares", "table": table, "selectedOnly": true})).unwrap();
    assert_eq!(r["features"].as_u64(), Some(2), "{r}");
    let names: String =
        live.db.query_one(&format!("SELECT string_agg(name, ',' ORDER BY name) FROM public.\"{table}\""), &[]).unwrap().get(0);
    assert_eq!(names, "b,c");
    let mark = s.notice_mark();
    s.run("pg.exportLayer", &json!({"layer": "Squares", "table": whole})).unwrap();
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("was not used: selectedOnly")));
    assert_eq!(live.count(&whole), 3);
    // A query that leaves out all that is selected doesn't replace a table by an empty one.
    s.run("layer.definitionQuery", &json!({"layer": "Squares", "where": "n < 10"})).unwrap();
    let replace = json!({"layer": "Squares", "table": whole, "selectedOnly": true, "replace": true});
    let e = s.run("pg.exportLayer", &replace).unwrap_err();
    assert!(e.contains("leaves out every selected feature"), "{e}");
    assert_eq!(live.count(&whole), 3);
}

/// A name already taken is refused with the table unchanged; `replace` replaces a table that
/// holds a geometry column, and nothing else: not one without, nor one a view uses.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_export_layer_refuses_a_taken_name_and_replaces_live() {
    let Some(mut live) = ExportDb::open(&["export_taken", "export_plain"]) else { return };
    let (table, plain) = (live.tables[0].clone(), live.tables[1].clone());
    let mut s = live.session();
    squares(&mut s, "Squares", "name", &["a", "b", "c"]);
    s.run("pg.exportLayer", &json!({"layer": "Squares", "table": table})).unwrap();
    squares(&mut s, "Fewer", "name", &["only"]);
    let e = s.run("pg.exportLayer", &json!({"layer": "Fewer", "table": table})).unwrap_err();
    assert!(e.contains("already exists, so nothing was exported"), "{e}");
    assert_eq!(live.count(&table), 3);
    // A table with no geometry column isn't replaced, even when asked.
    live.db.batch_execute(&format!("CREATE TABLE public.\"{plain}\" (a int)")).unwrap();
    let e = s.run("pg.exportLayer", &json!({"layer": "Fewer", "table": plain, "replace": true})).unwrap_err();
    assert!(e.contains("holds no geometry column, so it isn't replaced"), "{e}");
    assert!(live.exists(&plain));
    // A view that uses the table stops the drop, and the table stays.
    live.db.batch_execute(&format!("CREATE VIEW public.\"{table}_view\" AS SELECT * FROM public.\"{table}\"")).unwrap();
    assert!(s.run("pg.exportLayer", &json!({"layer": "Fewer", "table": table, "replace": true})).is_err());
    assert_eq!(live.count(&table), 3);
    live.db.batch_execute(&format!("DROP VIEW public.\"{table}_view\"")).unwrap();
    let r = s.run("pg.exportLayer", &json!({"layer": "Fewer", "table": table, "replace": true})).unwrap();
    assert_eq!((r["features"].as_u64(), r["replaced"].as_bool()), (Some(1), Some(true)), "{r}");
    assert_eq!(live.count(&table), 1);
}

/// A field name PostgreSQL can't take as it is, `Order`, is made `order_`, and the notice says so.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_export_layer_renames_fields_live() {
    let Some(mut live) = ExportDb::open(&["export_names"]) else { return };
    let table = live.tables[0].clone();
    let mut s = live.session();
    squares(&mut s, "Squares", "Order", &["a"]);
    let mark = s.notice_mark();
    let r = s.run("pg.exportLayer", &json!({"layer": "Squares", "table": table})).unwrap();
    assert_eq!(r["renamed"], json!([{"from": "Order", "to": "order_"}]), "{r}");
    let want = format!("Squares: 1 field name was changed to fit PostgreSQL in public.{table}: Order to order_");
    let said = s.notices_since(mark).iter().any(|n| n.text == want && n.loss() == Some(rustgis_data::loss::LossCode::ChangedFieldName));
    assert!(said, "{:?}", s.notices_since(mark).iter().map(|n| &n.text).collect::<Vec<_>>());
    let columns: Vec<String> = live
        .db
        .query("SELECT column_name::text FROM information_schema.columns WHERE table_schema = 'public' AND table_name = $1", &[&table])
        .unwrap()
        .iter()
        .map(|r| r.get(0))
        .collect();
    assert!(columns.iter().any(|c| c == "order_") && !columns.iter().any(|c| c == "Order"), "{columns:?}");
}

/// A value the server refuses halfway through the rows creates nothing, and replaces nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_export_layer_failing_halfway_creates_nothing_live() {
    let Some(mut live) = ExportDb::open(&["export_halfway", "export_kept"]) else { return };
    let (table, kept) = (live.tables[0].clone(), live.tables[1].clone());
    let mut s = live.session();
    // PostgreSQL text can't hold a NUL character.
    squares(&mut s, "Bad", "name", &["a", "b", "c\u{0}d", "e", "f"]);
    assert!(s.run("pg.exportLayer", &json!({"layer": "Bad", "table": table})).is_err());
    assert!(!live.exists(&table));
    squares(&mut s, "Good", "name", &["a", "b"]);
    s.run("pg.exportLayer", &json!({"layer": "Good", "table": kept})).unwrap();
    assert!(s.run("pg.exportLayer", &json!({"layer": "Bad", "table": kept, "replace": true})).is_err());
    assert_eq!(live.count(&kept), 2, "the table that was there stays");
}

/// An export cancelled at each of its checks in turn creates nothing, whether it stops before the
/// transaction or after the table was made and its rows went in (the rollback): the export
/// `long_commands` leaves out of its cancellation sweep for want of a database.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_export_layer_cancelled_at_each_check_creates_nothing_live() {
    use rustgis_engine::analysis::control::Control;
    let Some(mut live) = ExportDb::open(&["export_cancel"]) else { return };
    let table = live.tables[0].clone();
    let mut s = live.session();
    squares(&mut s, "Squares", "name", &["a", "b", "c"]);
    let params = json!({"layer": "Squares", "table": table});
    let start = |s: &mut rustgis_engine::Session| rustgis_engine::cmd::exports::export_start(s, "pg.exportLayer", &params).unwrap();
    // An uncancelled run counts the checks. The last of them comes after CREATE TABLE and the
    // rows, so cancelling there is what rolls the transaction back.
    let counting = Control::cancelled_at_look(u64::MAX);
    start(&mut s).run(&counting).unwrap();
    let checks = counting.looked();
    assert!(checks >= 2, "the export looks for Cancel before the transaction and while it writes: {checks}");
    live.db.batch_execute(&format!("DROP TABLE public.\"{table}\"")).unwrap();
    for n in 1..=checks {
        let control = Control::cancelled_at_look(n);
        let e = start(&mut s).run(&control).err().unwrap_or_else(|| panic!("cancelled at check {n} of {checks}: it finished"));
        assert!(e.contains("was cancelled"), "check {n}: {e}");
        assert!(!live.exists(&table), "a table is left after Cancel at check {n} of {checks}");
    }
    // Nothing was left in the way: the same export runs through.
    assert!(start(&mut s).run(&Control::new()).is_ok());
    assert_eq!(live.count(&table), 3);
}

/// Definition-query filtering on `pg.exportLayer` exports only kept rows without cloning the
/// dataset, and replacing a table that was loaded into the session after `export_start` and before
/// the worker runs `DROP TABLE` is refused, leaving the existing table intact.
#[cfg(not(target_arch = "wasm32"))]
#[test]
#[ignore = "needs a live PostGIS database with table creation rights in RUSTGIS_TEST_POSTGIS"]
fn postgis_export_layer_filters_and_guards_mid_flight_loads_live() {
    use rustgis_engine::analysis::control::Control;
    let Some(mut live) = ExportDb::open(&["export_filtered_live"]) else { return };
    let table = live.tables[0].clone();
    let mut s = live.session();
    squares(&mut s, "Squares", "name", &["a", "b", "c"]);
    s.run("layer.definitionQuery", &json!({"layer": "Squares", "where": "n >= 10"})).unwrap();
    // Each has heights, which the table keeps, but not their vertical system, which its SRID doesn't give.
    let id = s.map().layers.iter().find(|l| l.name == "Squares").unwrap().id;
    let dataset = &mut s.map_mut().layer_mut(id).unwrap().dataset;
    dataset.crs_block = rustgis_data::crs_block::CrsBlock::of_epsg(5709);
    let features = &mut dataset.features;
    for row in 0..features.len() {
        let geometry = features.geometry(row).unwrap().into_owned();
        let zm = rustgis_data::Zm::new(Some(vec![5.0; geometry.coord_count()]), None).unwrap();
        let shape = rustgis_data::Shape::with_zm(geometry, zm).unwrap();
        features.set_shape(row, Some(shape), &mut rustgis_data::ZmDrops::default());
    }
    let r = s.run("pg.exportLayer", &json!({"layer": "Squares", "table": table})).unwrap();
    assert_eq!(r["features"].as_u64(), Some(2), "{r}");
    let said: Vec<_> = s.notices.iter().filter(|n| n.text.contains("Z or M values")).map(|n| n.text.clone()).collect();
    assert!(said.is_empty(), "{said:?}");
    let said: Vec<_> = s.notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedVerticalCrs)).collect();
    assert!(matches!(&said[..], [note] if note.text.contains("'NAP height'")), "{said:?}");
    assert_eq!(live.count(&table), 2);
    let tall = format!("SELECT count(*) FROM public.\"{table}\" WHERE ST_ZMin(geom) = 5 AND ST_ZMax(geom) = 5");
    assert_eq!(live.db.query_one(tall.as_str(), &[]).unwrap().get::<_, i64>(0), 2);

    // Prepare a background `replace: true` export while no layer reads the table yet, then load
    // the target table into the session before running the worker: the worker re-checks active
    // readers right before `DROP TABLE` and leaves the table untouched.
    squares(&mut s, "Replacement", "name", &["only"]);
    let job = rustgis_engine::cmd::exports::export_start(
        &mut s,
        "pg.exportLayer",
        &json!({"layer": "Replacement", "table": table, "replace": true}),
    )
    .unwrap();
    s.run("pg.addLayer", &json!({"table": format!("public.{table}"), "name": "LoadedMidFlight"})).unwrap();
    let Err(err) = job.run(&Control::new()) else {
        panic!("expected concurrently loaded table to refuse replace");
    };
    assert!(err.contains("LoadedMidFlight") && err.contains(&table), "{err}");
    assert_eq!(live.count(&table), 2, "concurrently loaded table must remain untouched");
}
