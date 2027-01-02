//! Loss notices from vector and standalone table exports.

use crate::common::{isolate, new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// CSV and GPX exports say what the format couldn't hold (a line layer's geometry and a
/// multipoint's other points in CSV; other fields, polygons' holes and multipoints in GPX), and
/// Data Interop's KML and GPX the rows without geometry, and Export Table the same for a table
/// that keeps geometry; a layer or table each holds whole gets no such notice.
#[test]
fn csv_and_gpx_exports_say_what_they_leave_out() {
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    let dir = std::env::temp_dir().join(format!("rustgis-engine-csv-gpx-losses-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let square = |x: f64, hole: bool| {
        let ring = |a: f64, b: f64| vec![Coord::new(a, a), Coord::new(b, a), Coord::new(b, b), Coord::new(a, b), Coord::new(a, a)];
        let mut rings = vec![ring(x, x + 4.0)];
        if hole {
            rings.push(ring(x + 1.0, x + 2.0));
        }
        Geometry::Polygon(vec![rings])
    };
    let layer = |name: &str, kind, rows: Vec<(Geometry, Vec<V>)>| {
        let mut ds = Dataset::new(name, kind, vec![Field::new("name", FieldType::Text), Field::new("height", FieldType::Double)]);
        for (g, a) in rows {
            ds.push(Some(g), a);
        }
        ds
    };
    let mut s = new_session(Project::default());
    s.map_mut().add_dataset(layer("Areas", GeometryType::Polygon, vec![(square(0.0, true), vec![V::Text("A".into()), V::Float(2.5)])]));
    let pts = vec![
        (Geometry::Point(Coord::new(1.0, 2.0)), vec![V::Text("P".into()), V::Null]),
        (Geometry::MultiPoint(vec![Coord::new(3.0, 4.0), Coord::new(5.0, 6.0)]), vec![V::Text("M".into()), V::Null]),
    ];
    s.map_mut().add_dataset(layer("Sites", GeometryType::Point, pts));
    let clean = vec![(Geometry::Point(Coord::new(1.0, 2.0)), vec![V::Text("P".into()), V::Null])];
    s.map_mut().add_dataset(layer("Clean", GeometryType::Point, clean.clone()));
    // Names alone, which GPX holds whole.
    let named = |mut ds: Dataset| {
        ds.fields.truncate(1);
        ds.features.edit_rows(|rows| {
            rows.iter_mut().for_each(|f| f.attrs.truncate(1));
        });
        ds
    };
    s.map_mut().add_dataset(named(layer("Names", GeometryType::Point, clean)));
    let said = |s: &mut Session, id: &str, p: Value| {
        let mark = s.notice_mark();
        s.run(id, &p).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| !t.starts_with("Exported ")).collect::<Vec<_>>()
    };
    let out = |name: &str| dir.join(name).display().to_string();
    let n = said(&mut s, "share.exportLayer", json!({"layer": "Areas", "path": out("areas.csv")}));
    assert!(n.len() == 1 && n[0].contains("the geometry of 1 feature wasn't written"), "{n:?}");
    let n = said(&mut s, "share.exportLayer", json!({"layer": "Sites", "path": out("sites.csv")}));
    assert!(n.len() == 1 && n[0].contains("1 feature has more than one point"), "{n:?}");
    let n = said(&mut s, "share.exportLayer", json!({"layer": "Areas", "path": out("areas.gpx")}));
    assert_eq!(n.len(), 2, "{n:?}");
    assert!(
        n[0].contains("1 field wasn't written: 'height'")
            && n[1].contains("1 polygon was written as tracks")
            && n[1].contains("1 hole left out"),
        "{n:?}"
    );
    let n = said(&mut s, "share.exportLayer", json!({"layer": "Sites", "path": out("sites.gpx")}));
    assert!(n.len() == 2 && n[0].contains("'height'") && n[1].contains("1 multipoint was written as a waypoint for each"), "{n:?}");
    let n = said(&mut s, "data.convert", json!({"layer": "Areas", "format": "gpx"}));
    assert!(n.iter().any(|t| t.contains("'height'")) && n.iter().any(|t| t.contains("tracks")), "{n:?}");
    let n = said(&mut s, "data.convert", json!({"layer": "Areas", "format": "csv"}));
    assert!(n.iter().any(|t| t.contains("wasn't written, only the attributes")), "{n:?}");
    // Both formats count the row without geometry; KML also declares the all-null field.
    let mut rows = layer("Rows", GeometryType::Point, vec![(Geometry::Point(Coord::new(1.0, 2.0)), vec![V::Text("P".into()), V::Null])]);
    rows.push(None, vec![V::Text("no place".into()), V::Null]);
    s.map_mut().add_dataset(rows);
    for format in ["kml", "gpx"] {
        let n = said(&mut s, "data.convert", json!({"layer": "Rows", "format": format}));
        assert!(n.iter().any(|t| t.contains("1 features without drawable geometry were left out")), "{format}: {n:?}");
        if format == "kml" {
            assert_eq!(n.len(), 1, "{n:?}");
        } else {
            assert_eq!(n.len(), 2, "{n:?}");
            assert!(n.iter().any(|t| t.contains("1 field wasn't written: 'height'")), "{n:?}");
        }
    }
    // A standalone table keeps geometry too: Export Table says the same, and nothing for a clean one.
    let areas = layer("Area table", GeometryType::Polygon, vec![(square(0.0, true), vec![V::Text("A".into()), V::Float(2.5)])]);
    let points =
        layer("Point table", GeometryType::Point, vec![(Geometry::Point(Coord::new(1.0, 2.0)), vec![V::Text("P".into()), V::Null])]);
    s.project.tables.push(rustgis_engine::project::Table::new(9001, areas));
    s.project.tables.push(rustgis_engine::project::Table::new(9002, points));
    let n = said(&mut s, "share.exportTable", json!({"table": 9001, "path": out("table.csv")}));
    assert!(n.len() == 1 && n[0].contains("the geometry of 1 feature wasn't written"), "{n:?}");
    let n = said(&mut s, "share.exportTable", json!({"table": 9001, "path": out("table.gpx")}));
    assert!(n.iter().any(|t| t.contains("'height'")) && n.iter().any(|t| t.contains("1 hole left out")), "{n:?}");
    let n = said(&mut s, "share.exportTable", json!({"table": 9002, "path": out("clean-table.csv")}));
    assert_eq!(n, Vec::<String>::new());
    // Points alone, their other field empty: CSV holds them whole; GPX names the field it leaves out.
    assert_eq!(said(&mut s, "share.exportLayer", json!({"layer": "Clean", "path": out("clean.csv")})), Vec::<String>::new());
    assert_eq!(said(&mut s, "data.convert", json!({"layer": "Clean", "format": "csv"})), Vec::<String>::new());
    for n in [
        said(&mut s, "share.exportTable", json!({"table": 9002, "path": out("clean-table.gpx")})),
        said(&mut s, "share.exportLayer", json!({"layer": "Clean", "path": out("clean.gpx")})),
        said(&mut s, "data.convert", json!({"layer": "Clean", "format": "gpx"})),
    ] {
        assert!(n.len() == 1 && n[0].contains("1 field wasn't written: 'height'"), "{n:?}");
    }
    // Names alone: GPX holds them whole.
    assert_eq!(said(&mut s, "share.exportLayer", json!({"layer": "Names", "path": out("names.gpx")})), Vec::<String>::new());
    assert_eq!(said(&mut s, "data.convert", json!({"layer": "Names", "format": "gpx"})), Vec::<String>::new());
    std::fs::remove_dir_all(dir).unwrap();
}

/// A layer whose Z or M values were dropped on import says so when added, and again when exported
/// or converted: a GeoJSON number past the height, which itself is kept, read whole or in place. A
/// 2D layer's export says nothing of it.
#[test]
fn dropped_z_values_are_said_on_import_and_export() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-zm-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("wells.geojson");
    std::fs::write(
        &src,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2,30,7]}}]}"#,
    )
    .unwrap();
    isolate();
    let mut s = new_session(Project::default());
    for stream in [false, true] {
        let mark = s.notice_mark();
        let id = s.run("layer.addData", &json!({"path": src, "stream": stream})).unwrap()["layer"].as_u64().unwrap();
        let what = "more numbers than x, y and a height";
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains(what)), "stream {stream}: {:?}", s.notices_since(mark));
        let said = |s: &Session, mark, path: &std::path::Path| {
            // Heights kept but not written to WKT are said beside it, as another loss.
            let lost =
                |n: &&rustgis_engine::Notice| (n.text.contains("Z or M") || n.text.contains(what)) && !n.text.contains("are left out");
            let notes: Vec<_> = s.notices_since(mark).iter().filter(lost).map(|n| &n.text).collect();
            let loss = if stream {
                "wells: 1 feature had a position with more numbers than x, y and a height, or a height that isn't a number, which were dropped: GeoJSON doesn't say what they are"
            } else {
                "its geometry lacks the Z or M values that were dropped when wells was read"
            };
            assert_eq!(notes, [&format!("{}: {loss}", path.display())], "stream {stream}");
        };
        // Every output describes its loss, even after import or an earlier export said it.
        // A counted reader diagnostic replaces the generic export warning, rather than adding one.
        for repeat in 0..2 {
            let out = dir.join(format!("out-{stream}-{repeat}.geojson"));
            let mark = s.notice_mark();
            s.run("share.exportLayer", &json!({"layer": id, "path": out})).unwrap();
            said(&s, mark, &out);
            assert!(std::fs::read_to_string(&out).unwrap().contains("[1.0,2.0,30.0]"));
        }
        let converted = dir.join(format!("converted-{stream}.csv"));
        let mark = s.notice_mark();
        s.run("data.convert", &json!({"layer": id, "format": "wkt", "path": converted})).unwrap();
        said(&s, mark, &converted);
    }
    let mut s = world();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": dir.join("cities.geojson")})).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("Z or M")), "{:?}", s.notices_since(mark));
    std::fs::remove_dir_all(dir).unwrap();
}

/// What an import says about positions, an export says again: a NAD 27 Shapefile whose `.prj`
/// has no shift to WGS 84 (read whole or in place, and after the project is saved and opened)
/// exported to GeoJSON, but not written back to a Shapefile in NAD 27; and a Shapefile without a
/// `.prj` or a CSV whose coordinates aren't longitude/latitude, exported, converted or shared.
/// Sample layers say neither.
#[test]
fn exports_say_what_import_said_about_positions() {
    // NAD 27's ellipsoid under a datum name no one knows a shift of: NAD 27 itself is transformed
    // by its name, as PROJ 9.8.1 does, with nothing to say.
    const NAD27: &str = r#"PROJCS["NAD_1927_UTM_Zone_16N",GEOGCS["GCS_Local",DATUM["D_Local_Survey",SPHEROID["Clarke_1866",6378206.4,294.9786982]],PRIMEM["Greenwich",0.0],UNIT["Degree",0.0174532925199433]],PROJECTION["Transverse_Mercator"],PARAMETER["False_Easting",500000.0],PARAMETER["False_Northing",0.0],PARAMETER["Central_Meridian",-87.0],PARAMETER["Scale_Factor",0.9996],PARAMETER["Latitude_Of_Origin",0.0],UNIT["Meter",1.0]]"#;
    let dir = std::env::temp_dir().join(format!("rustgis-engine-positions-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    isolate();
    let pt = dir.join("pt.geojson");
    std::fs::write(
        &pt,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"id":1},"geometry":{"type":"Point","coordinates":[-89.9,35.1]}}]}"#,
    )
    .unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": pt, "name": "pt"})).unwrap();
    let (nad27, bare) = (dir.join("nad27.shp"), dir.join("bare.shp"));
    s.run("share.exportLayer", &json!({"layer": "pt", "path": nad27, "crs": "EPSG:32616"})).unwrap();
    std::fs::write(nad27.with_extension("prj"), NAD27).unwrap();
    s.run("share.exportLayer", &json!({"layer": "pt", "path": bare, "crs": "EPSG:32616"})).unwrap();
    std::fs::remove_file(bare.with_extension("prj")).unwrap();
    let csv = dir.join("utm.csv");
    std::fs::write(&csv, "id,x,y\n1,500000,3800000\n").unwrap();

    let said = |s: &Session, mark, what: &str| s.notices_since(mark).iter().any(|n| n.text.contains(what));
    const APPROXIMATE: &str = "are approximate, possibly a few hundred metres off";
    const NOT_LONLAT: &str = "aren't longitude/latitude, so they're out of place";
    for stream in [false, true] {
        let mut s = new_session(Project::default());
        let mark = s.notice_mark();
        let id = s.run("layer.addData", &json!({"path": nad27, "stream": stream})).unwrap()["layer"].as_u64().unwrap();
        assert!(said(&s, mark, "has no conversion to WGS 84"), "stream {stream}: {:?}", s.notices_since(mark));
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": dir.join(format!("nad27-{stream}.geojson"))})).unwrap();
        assert!(said(&s, mark, APPROXIMATE), "stream {stream}: {:?}", s.notices_since(mark));
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": dir.join(format!("back-{stream}.shp"))})).unwrap();
        assert!(!said(&s, mark, APPROXIMATE), "stream {stream}: {:?}", s.notices_since(mark));
        let mark = s.notice_mark();
        let id = s.run("layer.addData", &json!({"path": bare, "stream": stream})).unwrap()["layer"].as_u64().unwrap();
        assert!(said(&s, mark, "not longitude/latitude"), "stream {stream}");
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": dir.join(format!("bare-{stream}.geojson"))})).unwrap();
        assert!(said(&s, mark, NOT_LONLAT), "stream {stream}: {:?}", s.notices_since(mark));
    }

    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": nad27, "name": "nad27"})).unwrap();
    s.run("layer.addData", &json!({"path": csv, "name": "utm"})).unwrap();
    let saved = s.project.saved_text(None).unwrap().0;
    let mut s = new_session(Project::from_json(&saved).unwrap());
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "nad27", "path": dir.join("reopened.geojson")})).unwrap();
    assert!(said(&s, mark, APPROXIMATE), "{:?}", s.notices_since(mark));
    for (cmd, params) in [
        ("share.exportLayer", json!({"layer": "utm", "path": dir.join("utm.geojson")})),
        ("data.convert", json!({"layer": "utm", "format": "geojson"})),
    ] {
        let mark = s.notice_mark();
        s.run(cmd, &params).unwrap();
        assert!(said(&s, mark, NOT_LONLAT), "{cmd}: {:?}", s.notices_since(mark));
    }
    for (layer, expected) in [("nad27", APPROXIMATE), ("utm", NOT_LONLAT)] {
        let mut dataset = s.map().layer_by_name(layer).unwrap().dataset.clone();
        dataset.name = format!("table-{layer}");
        s.project.add_table(dataset);
        let mark = s.notice_mark();
        s.run("share.exportTable", &json!({"table":format!("table-{layer}"),"path":dir.join(format!("table-{layer}.geojson"))})).unwrap();
        assert!(said(&s, mark, expected), "{layer}: {:?}", s.notices_since(mark));
    }
    let mark = s.notice_mark();
    s.run("share.webMap", &json!({"path": dir.join("map.html")})).unwrap();
    let notes: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(notes.iter().filter(|n| n.contains(APPROXIMATE) || n.contains(NOT_LONLAT)).count(), 2, "{notes:?}");

    let mut s = world();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Cities", "path": dir.join("cities.geojson")})).unwrap();
    assert!(!said(&s, mark, APPROXIMATE) && !said(&s, mark, NOT_LONLAT), "{:?}", s.notices_since(mark));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Exporting to a GeoPackage says which field names it changed to be unique ignoring case, as
/// SQLite's columns are, and as the file has them: from a layer read whole or in place, and from
/// a table; names that differ otherwise give no such notice.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn geopackage_exports_say_which_field_names_they_changed() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-gpkg-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("sites.geojson");
    std::fs::write(
        &src,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"name":"a","NAME":"b","id":3},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
    )
    .unwrap();
    isolate();
    let mut s = new_session(Project::default());
    let changed = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("changed to fit a GeoPackage")).map(|n| n.text.clone()).collect()
    };
    let names = |s: &mut Session, out: &str| -> Vec<String> {
        let back = s.run("layer.addData", &json!({"path": out})).unwrap()["layer"].as_u64().unwrap() as u32;
        s.map().layer(back).unwrap().dataset.fields.iter().map(|f| f.name.clone()).collect()
    };
    for stream in [false, true] {
        let id = s.run("layer.addData", &json!({"path": src, "stream": stream})).unwrap()["layer"].as_u64().unwrap();
        let out = dir.join(format!("out-{stream}.gpkg")).display().to_string();
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": out})).unwrap();
        let said = changed(&s, mark);
        assert_eq!(said.len(), 1, "stream {stream}: {:?}", s.notices_since(mark));
        // The notice names the field the file renamed, as the file has it.
        let back = names(&mut s, &out);
        let renamed = back.iter().find(|n| n.ends_with("_1")).unwrap();
        let old = renamed.trim_end_matches("_1");
        assert!(said[0].ends_with(&format!("unique ignoring case): '{old}' → '{renamed}'")), "stream {stream}: {said:?} {back:?}");
    }
    // A table, the same way; names that differ otherwise say nothing.
    use rustgis_data::{Dataset, Field, FieldType, GeometryType};
    let table = |name: &str, fields: &[&str]| {
        let mut ds = Dataset::new(name, GeometryType::None, fields.iter().map(|f| Field::new(*f, FieldType::Integer)).collect());
        ds.push(None, fields.iter().map(|_| rustgis_data::Value::Int(1)).collect());
        ds
    };
    s.project.add_table(table("Cased", &["A", "a"]));
    s.project.add_table(table("Fits", &["a", "b", "fid"]));
    let out = dir.join("cased.gpkg").display().to_string();
    let mark = s.notice_mark();
    s.run("share.exportTable", &json!({"table": "Cased", "path": out})).unwrap();
    assert_eq!(changed(&s, mark), [format!("{out}: 1 field name was changed to fit a GeoPackage (unique ignoring case): 'a' → 'a_1'")]);
    let mark = s.notice_mark();
    s.run("share.exportTable", &json!({"table": "Fits", "path": dir.join("fits.gpkg")})).unwrap();
    assert!(changed(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Exporting to a Shapefile says which field names it changed to fit dBase's 10 bytes, as the
/// file has them, from a layer read whole or in place; names that fit, and other formats, give no
/// such notice.
#[test]
fn shapefile_exports_say_which_field_names_they_changed() {
    let dir = std::env::temp_dir().join(format!("rustgis-engine-shp-names-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let src = dir.join("sites.geojson");
    std::fs::write(
        &src,
        r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"population_2020":1,"Population_2021":2,"id":3},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#,
    )
    .unwrap();
    isolate();
    let mut s = new_session(Project::default());
    let changed = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("changed to fit a Shapefile")).map(|n| n.text.clone()).collect()
    };
    for stream in [false, true] {
        let id = s.run("layer.addData", &json!({"path": src, "stream": stream})).unwrap()["layer"].as_u64().unwrap();
        for ext in ["shp", "zip"] {
            let out = dir.join(format!("out-{stream}.{ext}")).display().to_string();
            let mark = s.notice_mark();
            s.run("share.exportLayer", &json!({"layer": id, "path": out})).unwrap();
            assert_eq!(
                changed(&s, mark),
                [format!(
                    "{out}: 2 field names were changed to fit a Shapefile (10 bytes at most, unique ignoring case): \
                     'population_2020' → 'population', 'Population_2021' → 'Populati_1'"
                )],
                "stream {stream}, .{ext}"
            );
            // The names the notice gives are the file's.
            let back = s.run("layer.addData", &json!({"path": out})).unwrap()["layer"].as_u64().unwrap() as u32;
            let names: Vec<&str> = s.map().layer(back).unwrap().dataset.fields.iter().map(|f| f.name.as_str()).collect();
            // In the source file's order (#4196).
            assert_eq!(names, ["population", "Populati_1", "id"], "stream {stream}, .{ext}");
        }
        // Other formats keep the names and say nothing of them.
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": dir.join(format!("out-{stream}.geojson"))})).unwrap();
        assert!(changed(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    }
    // Names that fit: no notice.
    let mut s = world();
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": "Countries", "path": dir.join("countries.shp")})).unwrap();
    assert!(changed(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    // A standalone table can hold geometry (a plugin's output table is read from GeoJSON whole,
    // and a project file keeps a table's geometry), so `share.exportTable` can write a Shapefile
    // too, and says the same of its names.
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType};
    use rustgis_geom::Coord;
    let table = |name: &str, field: &str| {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![Field::new(field, FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![rustgis_data::Value::Int(1)]);
        ds
    };
    s.project.add_table(table("Sites", "population_2020"));
    for ext in ["shp", "zip"] {
        let out = dir.join(format!("sites.{ext}")).display().to_string();
        let mark = s.notice_mark();
        s.run("share.exportTable", &json!({"table": "Sites", "path": out})).unwrap();
        assert_eq!(
            changed(&s, mark),
            [format!(
                "{out}: 1 field name was changed to fit a Shapefile (10 bytes at most, unique ignoring case): \
                 'population_2020' → 'population'"
            )],
            ".{ext}"
        );
        let back = s.run("layer.addData", &json!({"path": out})).unwrap()["layer"].as_u64().unwrap() as u32;
        let names: Vec<&str> = s.map().layer(back).unwrap().dataset.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["population"], ".{ext}");
    }
    // To another format, or with names that fit: no notice.
    s.project.add_table(table("Fits", "population"));
    for (table, ext) in [("Sites", "geojson"), ("Fits", "shp")] {
        let mark = s.notice_mark();
        s.run("share.exportTable", &json!({"table": table, "path": dir.join(format!("{table}.{ext}"))})).unwrap();
        assert!(changed(&s, mark).is_empty(), "{table}.{ext}: {:?}", s.notices_since(mark));
    }
    // A table without geometry is never a Shapefile: an error, and nothing said of its names.
    s.run("gp.run", &json!({"tool": "summaryStatistics", "params": {"input": "Countries", "field": "pop_est"}})).unwrap();
    let stats = s.project.tables.last().unwrap().name.clone();
    let mark = s.notice_mark();
    assert!(s.run("share.exportTable", &json!({"table": stats, "path": dir.join("stats.shp")})).is_err());
    assert!(changed(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    std::fs::remove_dir_all(dir).unwrap();
}

/// Exporting to a Shapefile says how many vertices with a missing or infinite coordinate it left
/// out, from a layer and from a standalone table; clean geometry gives no such notice (#1687).
#[test]
fn shapefile_exports_say_which_vertices_they_leave_out() {
    use rustgis_data::{Dataset, Geometry, GeometryType};
    use rustgis_geom::Coord;
    let dir = std::env::temp_dir().join(format!("rustgis-engine-shp-vertices-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    isolate();
    let mut s = new_session(Project::default());
    let said = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("missing or infinite")).map(|n| n.text.clone()).collect()
    };
    let stations = |name: &str, x: f64| {
        let mut ds = Dataset::new(name, GeometryType::Point, vec![]);
        let members = vec![Coord::new(0.0, 0.0), Coord::new(x, 1.0), Coord::new(2.0, 2.0), Coord::new(3.0, 3.0)];
        ds.push(Some(Geometry::MultiPoint(members)), vec![]);
        ds
    };
    let id = s.map_mut().add_layer(rustgis_map::Layer::new(0, stations("mp", f64::NAN)));
    for ext in ["shp", "zip"] {
        let out = dir.join(format!("mp.{ext}")).display().to_string();
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": out})).unwrap();
        assert_eq!(
            said(&s, mark),
            [format!("{out}: 1 vertex with a missing or infinite coordinate was left out of the Shapefile")],
            ".{ext}"
        );
    }
    s.project.add_table(stations("Stations", f64::INFINITY));
    let out = dir.join("stations.shp").display().to_string();
    let mark = s.notice_mark();
    s.run("share.exportTable", &json!({"table": "Stations", "path": out})).unwrap();
    assert_eq!(said(&s, mark), [format!("{out}: 1 vertex with a missing or infinite coordinate was left out of the Shapefile")]);
    // Clean geometry: no notice.
    let clean = s.map_mut().add_layer(rustgis_map::Layer::new(0, stations("clean", 1.0)));
    let mark = s.notice_mark();
    s.run("share.exportLayer", &json!({"layer": clean, "path": dir.join("clean.shp")})).unwrap();
    assert!(said(&s, mark).is_empty(), "{:?}", s.notices_since(mark));
    // Projected, an infinite latitude is written (Web Mercator puts it at 85.05°, which the 85.05°
    // notice says), and isn't said to be left out; in longitude/latitude it's left out, and said.
    let mut polar = Dataset::new("polar", GeometryType::Point, vec![]);
    polar.push(Some(Geometry::MultiPoint(vec![Coord::new(0.0, 0.0), Coord::new(1.0, f64::INFINITY), Coord::new(2.0, 2.0)])), vec![]);
    let polar = s.map_mut().add_layer(rustgis_map::Layer::new(0, polar));
    for (crs, file, notes) in [("EPSG:3857", "polar-3857.shp", 0), ("EPSG:4326", "polar-4326.shp", 1)] {
        let out = dir.join(file).display().to_string();
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": polar, "path": out, "crs": crs})).unwrap();
        assert_eq!(said(&s, mark).len(), notes, "{crs}: {:?}", s.notices_since(mark));
    }
    std::fs::remove_dir_all(dir).unwrap();
}
