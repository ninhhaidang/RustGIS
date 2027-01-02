//! Raster styling, grid creation, and export behavior.

use crate::common::raster_fixture::out_raster;
use crate::common::{new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

/// Metadata limits are reported from downloads, mosaics and warped files, with the files checked.
#[test]
fn raster_export_paths_report_band_class_and_credit_changes() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let dir = std::env::temp_dir().join(format!("rustgis-raster-export-metadata-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let mut r =
        Raster::new("Metadata", 2, 2, vec![vec![1.0; 4]; 5], gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "Float32").unwrap();
    r.bands[0].name = "red\u{1}name".into();
    r.bands[0].classes = vec!["zero".into(), "one\u{2}name".into()];
    r.bands[1].classes = vec!["zero".into(), "green class".into()];
    r.copyright = Some("© Owner".into());
    let mut other = r.clone();
    other.name = "Other".into();
    other.copyright = Some("Another owner".into());
    let bytes = geotiff::write(&r, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "Metadata", rustgis_map::RasterLayer::from_bytes(r, "metadata.tif", bytes)).unwrap();
    let bytes = geotiff::write(&other, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "Other", rustgis_map::RasterLayer::from_bytes(other, "other.tif", bytes)).unwrap();
    let check = |s: &Session, mark, bytes: &[u8], all: bool| {
        let notes = s.notices_since(mark).iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("\n");
        for text in [
            if all { "all 5 bands written" } else { "3 of its 5 bands written" },
            "class names of band(s) 2 aren't written",
            "Copyright tag holds ASCII",
            "2 band or class name(s) held control characters",
        ] {
            assert!(notes.contains(text), "missing {text}: {notes}");
        }
        let credits: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("Copyright tag holds ASCII")).collect();
        assert_eq!(credits.len(), 1);
        assert_eq!(credits[0].loss(), Some(rustgis_data::loss::LossCode::ChangedEncoding));
        let written = rustgis_data::raster::read_bytes("written.tif", bytes).unwrap();
        assert_eq!(written.band_count(), if all { 5 } else { 3 });
        assert_eq!(written.bands[0].name, "red name");
        assert_eq!(written.bands[0].classes, ["zero", "one name"]);
        assert_eq!(written.copyright.as_deref(), Some("(c) Owner"));
    };
    for cog in [false, true] {
        let mark = s.notice_mark();
        let (_, bytes) = rustgis_engine::cmd::raster::geotiff_bytes(&mut s, &json!({"layer": "Metadata", "cog": cog})).unwrap();
        check(&s, mark, &bytes, false);
    }
    let points = [[0, 0, 10, 42], [2, 0, 12, 42], [0, 2, 10, 40]];
    for (cmd, mut params) in [
        ("raster.mosaic", json!({"inputs": ["Metadata", "Metadata"], "name": "mosaic"})),
        (
            "raster.georeference",
            json!({"layer": "Metadata", "transform": "affine", "points": points, "resampling": "nearest", "name": "warped"}),
        ),
    ] {
        let path = dir.join(format!("{cmd}.tif"));
        params["path"] = json!(path);
        // The warp reopens from the file. Refuse a three-band COG and check the metadata on the plain file keeping all five.
        let all = cmd == "raster.georeference";
        if all {
            let error = s.run(cmd, &params).unwrap_err();
            assert!(error.contains("3 of") && error.contains("5 bands"), "{error}");
            assert!(!path.exists());
            params["cog"] = json!(false);
        }
        let mark = s.notice_mark();
        s.run(cmd, &params).unwrap();
        check(&s, mark, &std::fs::read(path).unwrap(), all);
    }
    for (second, changed) in [("Metadata", false), ("Other", true)] {
        let mark = s.notice_mark();
        let out = s.run("raster.mosaic", &json!({"inputs": ["Metadata", second], "name": "rights"})).unwrap();
        assert_eq!(out_raster(&s, &out).copyright.as_deref(), Some("© Owner"));
        let credits: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("copyright differs")).collect();
        assert_eq!(credits.len(), usize::from(changed));
        assert!(credits.iter().all(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedCopyright)));
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// A plain GeoTIFF keeps a raster's colour table where its samples are the table's indexes, and says
/// so where they aren't (#2008).
#[test]
fn a_plain_geotiff_keeps_the_colour_table_or_says_so() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = new_session(Project::default());
    let gt = GeoTransform { origin_x: 10.0, origin_y: 42.0, pixel_width: 1.0, pixel_height: -1.0 };
    let colors: Vec<[u8; 4]> = (0..256u32).map(|i| [i as u8, 9, 9, 255]).collect();
    for (name, bands, band, data_type, kept) in [
        ("one", vec![vec![1.0; 4]], 1, "UInt8", true),
        ("two", vec![vec![1.0; 4]; 2], 2, "UInt8", false),
        ("wide", vec![vec![1.0; 4]], 1, "UInt16", false),
    ] {
        let r = Raster::new(name, 2, 2, bands, gt, Crs::LonLat, None, ColorHint::Palette(colors.clone()), data_type).unwrap();
        let bytes = geotiff::write_all(&r).unwrap();
        rustgis_engine::cmd::raster::add_raster(&mut s, name, rustgis_map::RasterLayer::from_bytes(r, "r.tif", bytes)).unwrap();
        let mark = s.notice_mark();
        let (_, bytes) = rustgis_engine::cmd::raster::geotiff_bytes(&mut s, &json!({"layer": name, "band": band})).unwrap();
        let written = rustgis_data::raster::read_bytes("written.tif", &bytes).unwrap();
        assert_eq!(matches!(&written.color, ColorHint::Palette(t) if *t == colors), kept, "{name}");
        let said = s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedColorTable)).count();
        assert_eq!(said, usize::from(!kept), "{name}");
    }
}

/// `raster.rasterize` burns a polygon layer onto a grid given as `raster.project`'s is: holes cut
/// out, a later polygon over an earlier one, a text field's codes in a table, numbers in the
/// smallest pixel type that holds them, the selection alone, another raster's grid exactly, and
/// bad parameters refused before anything is made.
#[test]
fn polygons_burned_onto_a_chosen_grid() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    let mut s = world();
    let ring = |x0: f64, y0: f64, x1: f64, y1: f64| {
        vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
    };
    let fields = vec![Field::new("unit", FieldType::Text), Field::new("clay", FieldType::Double), Field::new("code", FieldType::Integer)];
    let mut soils = Dataset::new("soils", GeometryType::Polygon, fields.clone());
    // A square with a hole, a second square over part of it, and a polygon with no unit.
    let holed = Geometry::Polygon(vec![vec![ring(0.0, 0.0, 8.0, 8.0), ring(3.0, 3.0, 5.0, 5.0)]]);
    soils.push(Some(holed), vec![V::Text("Latossolo".into()), V::Float(35.5), V::Int(2)]);
    soils.push(
        Some(Geometry::Polygon(vec![vec![ring(4.0, 4.0, 10.0, 10.0)]])),
        vec![V::Text("Argissolo".into()), V::Float(20.25), V::Int(7)],
    );
    soils.push(Some(Geometry::Polygon(vec![vec![ring(20.0, 0.0, 21.0, 1.0)]])), vec![V::Null, V::Null, V::Null]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, soils);
    // The value of the cell whose centre is (x, y) on a raster of 1° cells whose top is at 10°.
    let at = |r: &Raster, x: f64, y: f64| r.value(0, x.floor() as i64, (10.0 - y).floor() as i64);

    // A text field: codes 1 and 2 in sorted order, listed in a table; the polygon with no unit
    // is skipped, so the grid covers the other two (10 × 10 cells of 1°).
    let mark = s.notice_mark();
    let v = s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "cellSize": 1})).unwrap();
    assert_eq!(
        (v["name"].as_str(), v["crs"].as_str(), v["dataType"].as_str()),
        (Some("soils raster"), Some("EPSG:4326"), Some("UInt8")),
        "{v}"
    );
    assert_eq!((v["width"].as_u64(), v["height"].as_u64(), v["corner"].clone()), (Some(10), Some(10), json!([0.0, 10.0])), "{v}");
    assert_eq!(v["classes"], json!([{"code": 1, "value": "Argissolo"}, {"code": 2, "value": "Latossolo"}]));
    assert_eq!((v["features"].as_u64(), v["skipped"].clone()), (Some(2), json!({"noValue": 1})));
    let skipped = |n: &&rustgis_engine::Notice| n.text == "soils: features skipped: 1 with no value";
    assert!(s.notices_since(mark).iter().filter(skipped).all(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature)), "coded");
    assert!(s.notices_since(mark).iter().any(|n| skipped(&n)), "lossy input is said");
    // 60 cells of the holed square and 36 of the other, 15 of them in both.
    assert_eq!(v["cells"].as_u64(), Some(81));
    let r = out_raster(&s, &v);
    assert_eq!(at(&r, 1.5, 1.5), Some(2.0));
    assert_eq!(at(&r, 3.5, 3.5), None, "the hole stays out");
    assert_eq!((at(&r, 4.5, 4.5), at(&r, 6.5, 6.5), at(&r, 9.5, 9.5)), (Some(1.0), Some(1.0), Some(1.0)), "the later polygon wins");
    assert_eq!(at(&r, 9.5, 0.5), None, "no polygon there");
    let table = s.project.tables.iter().find(|t| t.name == "soils raster classes").expect("the codes' table");
    assert_eq!(
        (table.features.len(), table.value(1, 0), table.value(1, 1)),
        (2, rustgis_data::ValueRef::Int(2), rustgis_data::ValueRef::Text("Latossolo"))
    );
    assert!(matches!(
        s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().style.renderer,
        rustgis_map::RasterRenderer::UniqueValues { .. }
    ));

    // A floating-point field keeps its values; a whole-number one fits in bytes; one value gives
    // a mask.
    let clay = s.run("raster.rasterize", &json!({"layer": "soils", "field": "clay", "cellSize": 1, "name": "clay"})).unwrap();
    let r = out_raster(&s, &clay);
    assert_eq!((clay["dataType"].as_str(), at(&r, 1.5, 1.5), at(&r, 9.5, 9.5)), (Some("Float32"), Some(35.5), Some(20.25)));
    let code =
        s.run("raster.rasterize", &json!({"layer": "soils", "field": "code", "cellSize": 1, "nodata": 300, "name": "code"})).unwrap();
    let r = out_raster(&s, &code);
    assert_eq!((code["dataType"].as_str(), at(&r, 1.5, 1.5), at(&r, 3.5, 3.5)), (Some("UInt16"), Some(2.0), None), "{code}");
    let mask = s.run("raster.rasterize", &json!({"layer": "soils", "cellSize": 1, "name": "mask"})).unwrap();
    let r = out_raster(&s, &mask);
    // With no field, the polygon with no unit is burned too: the grid reaches it.
    assert_eq!((mask["dataType"].as_str(), mask["width"].as_u64(), at(&r, 20.5, 0.5)), (Some("UInt8"), Some(21), Some(1.0)), "{mask}");

    // The selection alone: the second square, 6 × 6 cells.
    s.run("select.byAttributes", &json!({"layer": "soils", "where": "unit = 'Argissolo'"})).unwrap();
    let mark = s.notice_mark();
    let sel = s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "cellSize": 1, "name": "selected"})).unwrap();
    assert_eq!(
        (sel["width"].as_u64(), sel["cells"].as_u64(), sel["classes"].clone()),
        (Some(6), Some(36), json!([{"code": 1, "value": "Argissolo"}]))
    );
    assert!(s.notices_since(mark).is_empty() && sel.get("skipped").is_none(), "clean input says nothing: {sel}");
    s.run("select.clear", &json!({})).unwrap();

    // A date field: codes in date order, as a text field's are; the polygon with no date has no value.
    s.run("edit.addField", &json!({"layer": "soils", "name": "surveyed", "type": "date"})).unwrap();
    for (row, day) in [(0, "2026-03-05"), (1, "1999-12-31")] {
        s.run("edit.setValue", &json!({"layer": "soils", "row": row, "field": "surveyed", "value": day})).unwrap();
    }
    let dated = s.run("raster.rasterize", &json!({"layer": "soils", "field": "surveyed", "cellSize": 1, "name": "surveyed"})).unwrap();
    assert_eq!(dated["classes"], json!([{"code": 1, "value": "1999-12-31"}, {"code": 2, "value": "2026-03-05"}]), "{dated}");
    assert_eq!(dated["skipped"], json!({"noValue": 1}), "{dated}");
    let r = out_raster(&s, &dated);
    assert_eq!((at(&r, 1.5, 1.5), at(&r, 9.5, 9.5)), (Some(2.0), Some(1.0)));
    // Date-times by instant, not by their text: 00:30+02:00 is before 23:00Z the day before, and
    // one moment at two offsets is one class.
    s.run("edit.addField", &json!({"layer": "soils", "name": "seen", "type": "datetime"})).unwrap();
    for (row, when) in [(0, "2026-03-04T23:00:00Z"), (1, "2026-03-05T00:30:00+02:00"), (2, "2026-03-05T01:00:00+02:00")] {
        s.run("edit.setValue", &json!({"layer": "soils", "row": row, "field": "seen", "value": when})).unwrap();
    }
    let seen = s.run("raster.rasterize", &json!({"layer": "soils", "field": "seen", "cellSize": 1, "name": "seen"})).unwrap();
    assert_eq!(
        seen["classes"],
        json!([{"code": 1, "value": "2026-03-05T00:30:00+02:00"}, {"code": 2, "value": "2026-03-04T23:00:00Z"}]),
        "{seen}"
    );

    // On a grid projected from a raster: exactly that grid, and the cells in place there.
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 0.5, pixel_height: -0.5 };
    let dem = Raster::new("dem", 20, 20, vec![vec![1.0; 400]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let bytes = rustgis_data::raster::geotiff::write(&dem, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "dem", rustgis_map::RasterLayer::from_bytes(dem, "dem.tif", bytes)).unwrap();
    let merc = s.run("raster.project", &json!({"layer": "dem", "crs": 3857, "cellSize": 50_000, "name": "dem merc"})).unwrap();
    let on = s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "grid": "dem merc", "name": "on dem"})).unwrap();
    let (t, r) = (out_raster(&s, &merc), out_raster(&s, &on));
    assert_eq!((r.width, r.height, r.transform, r.crs), (t.width, t.height, t.transform, t.crs));
    let cell = |lon: f64, lat: f64| {
        let p = r.transform.to_pixel(r.transformer().from_lonlat(Coord::new(lon, lat)).unwrap());
        r.value(0, p.0.floor() as i64, p.1.floor() as i64)
    };
    assert_eq!((cell(1.5, 1.5), cell(9.0, 9.0), cell(3.8, 3.8)), (Some(2.0), Some(1.0), None), "{on}");
    // The same crs and cellSize as a projection line up with it, without the template; with
    // nothing skipped, rounded or left out, nothing is said as a loss.
    let mark = s.notice_mark();
    let same = s.run("raster.rasterize", &json!({"layer": "soils", "crs": 3857, "cellSize": 50_000, "name": "same"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{:?}", s.notices_since(mark));
    assert_eq!((same["corner"][0].as_f64().unwrap() / 50_000.0).fract(), 0.0, "{same}");

    // Written to a file, as bytes with 0 for no-data.
    let dir = std::env::temp_dir().join(format!("rustgis-rasterize-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("soils.tif");
    let _ = std::fs::remove_file(&path);
    let f = s
        .run(
            "raster.rasterize",
            &json!({"layer": "soils", "field": "unit", "cellSize": 1, "path": path.display().to_string(), "name": "file"}),
        )
        .unwrap();
    assert!(f["cog"]["bytes"].as_u64().is_some_and(|b| b > 0), "{f}");
    let back = rustgis_data::raster::read_bytes("soils.tif", &std::fs::read(&path).unwrap()).unwrap();
    assert_eq!((back.data_type.as_str(), back.nodata, at(&back, 1.5, 1.5), at(&back, 3.5, 3.5)), ("UInt8", Some(0.0), Some(2.0), None));
    let _ = std::fs::remove_dir_all(&dir);

    // A whole number past what a pixel holds exactly is refused; a decimal one is rounded, and
    // said, and one that would round to the no-data value is refused. A polygon that holds no cell
    // centre is said too.
    let mut big = Dataset::new("big", GeometryType::Polygon, fields);
    big.push(Some(Geometry::Polygon(vec![vec![ring(0.0, 0.0, 1.0, 1.0)]])), vec![V::Null, V::Float(35.1), V::Int(20_000_001)]);
    big.push(Some(Geometry::Polygon(vec![vec![ring(5.6, 5.6, 5.7, 5.7)]])), vec![V::Null, V::Float(1e-50), V::Null]);
    rustgis_engine::cmd::layer::add_dataset(&mut s, big);
    let e = s.run("raster.rasterize", &json!({"layer": "big", "field": "code", "cellSize": 1})).unwrap_err();
    assert!(e.contains("text field"), "{e}");
    let e = s.run("raster.rasterize", &json!({"layer": "big", "field": "clay", "cellSize": 1})).unwrap_err();
    assert!(e.contains("no-data value"), "{e}");
    let mark = s.notice_mark();
    let v = s.run("raster.rasterize", &json!({"layer": "big", "field": "clay", "nodata": -1, "cellSize": 1, "name": "rounded"})).unwrap();
    let said: Vec<(String, Option<rustgis_data::loss::LossCode>)> =
        s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    assert_eq!((v["features"].as_u64(), v["skipped"].clone()), (Some(1), json!({"noCell": 1})), "{v}");
    let rounded = "big: 2 value(s) of clay rounded to the raster's 32-bit pixels";
    assert!(said.iter().any(|(n, code)| n == rounded && *code == Some(rustgis_data::loss::LossCode::ChangedRounded)), "{said:?}");
    let no_cell = "big: features skipped: 1 that hold no cell centre (narrower than a cell, or off the grid)";
    assert!(said.iter().any(|(n, code)| n == no_cell && *code == Some(rustgis_data::loss::LossCode::DroppedFeature)), "{said:?}");
    // A template read from its overview: its grid is taken, and said.
    let mut over = Raster::new("over", 20, 20, vec![vec![1.0; 400]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    over.overview = Some((80, 80));
    let bytes = rustgis_data::raster::geotiff::write(&over, 0).unwrap();
    rustgis_engine::cmd::raster::add_raster(&mut s, "over", rustgis_map::RasterLayer::from_bytes(over, "over.tif", bytes)).unwrap();
    let mark = s.notice_mark();
    s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "grid": "over", "name": "on over"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|n| n == "over: the grid is its 20 × 20 overview's, of the 80 × 80 raster"), "{said:?}");

    // Refused before anything is made.
    let bad = [
        json!({"cellSize": 1}),
        json!({"layer": "dem", "cellSize": 1}),
        json!({"layer": "Cities", "cellSize": 1}),
        json!({"layer": "soils", "field": "unit", "value": 3, "cellSize": 1}),
        json!({"layer": "soils", "field": "nope", "cellSize": 1}),
        json!({"layer": "soils", "field": 5, "cellSize": 1}),
        json!({"layer": "soils", "value": "x", "cellSize": 1}),
        json!({"layer": "soils", "value": 1e300, "cellSize": 1}),
        json!({"layer": "soils", "nodata": "x", "cellSize": 1}),
        json!({"layer": "soils", "nodata": 1, "cellSize": 1}),
        json!({"layer": "soils", "field": "code", "nodata": 7, "cellSize": 1}),
        json!({"layer": "soils"}),
        json!({"layer": "soils", "grid": "dem merc", "cellSize": 1}),
        json!({"layer": "soils", "grid": "Countries"}),
        json!({"layer": "soils", "cellSize": -1}),
        json!({"layer": "soils", "cellSize": 1e-9}),
        json!({"layer": "soils", "cellSize": 1, "extent": 5}),
        json!({"layer": "soils", "cellSize": 1, "path": "out.png"}),
        // No cell centre falls in any polygon.
        json!({"layer": "soils", "cellSize": 1, "extent": [-30.0, -30.0, -29.0, -29.0]}),
    ];
    let (layers, tables) = (s.map().layers.len(), s.project.tables.len());
    for p in bad {
        assert!(s.run("raster.rasterize", &p).is_err(), "{p}");
    }
    assert_eq!((s.map().layers.len(), s.project.tables.len()), (layers, tables), "nothing added by a refused run");
    let e = s.run("raster.rasterize", &json!({"layer": "soils"})).unwrap_err();
    assert!(e.contains("cellSize is required"), "{e}");
    let e = s.run("raster.rasterize", &json!({"layer": "soils", "nodata": 1, "cellSize": 1})).unwrap_err();
    assert!(e.contains("no-data value"), "{e}");
    // An extent layer read in place holds only the part in view: refused before the run.
    let mut part = Dataset::new("part", GeometryType::Polygon, vec![Field::new("unit", FieldType::Text)]);
    part.push(Some(Geometry::Polygon(vec![vec![ring(0.0, 0.0, 1.0, 1.0)]])), vec![V::Text("x".into())]);
    part.windowed = true;
    rustgis_engine::cmd::layer::add_dataset(&mut s, part);
    let e = s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "cellSize": 1, "extent": "part"})).unwrap_err();
    assert!(e.contains("part: load all its features first"), "{e}");
    let layers = layers + 1;
    // An extent layer with no features: refused (as the run sizes its grid), nothing added.
    rustgis_engine::cmd::layer::add_dataset(
        &mut s,
        Dataset::new("nothing", GeometryType::Polygon, vec![Field::new("unit", FieldType::Text)]),
    );
    let e = s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "cellSize": 1, "extent": "nothing"})).unwrap_err();
    assert!(e.contains("nothing has no features to take an extent from"), "{e}");
    let layers = layers + 1;
    assert_eq!((s.map().layers.len(), s.project.tables.len()), (layers, tables), "nothing added by a refused run");
    // A GeoTIFF that can't be put in its place (a folder holds its name): refused, with what the
    // run had to say, and nothing added.
    let dir = std::env::temp_dir().join(format!("rustgis-rasterize-commit-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let taken = dir.join("soils.tif");
    std::fs::create_dir_all(taken.join("inside")).unwrap();
    let e =
        s.run("raster.rasterize", &json!({"layer": "soils", "field": "unit", "cellSize": 1, "path": taken.to_string_lossy()})).unwrap_err();
    assert!(e.contains("soils.tif") && e.contains("features skipped: 1 with no value"), "{e}");
    assert_eq!((s.map().layers.len(), s.project.tables.len()), (layers, tables), "nothing added by a refused run");
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1, "the staged file is removed");
    std::fs::remove_dir_all(dir).unwrap();
}

/// `raster.rasterize` burns the features the tools read: the selection, else every one, less those
/// the layer's definition query hides, which size no grid and get no code either.
#[test]
fn polygons_a_definition_query_hides_are_not_burned() {
    use rustgis_data::loss::LossCode;
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as V};
    use rustgis_geom::Coord;
    // Squares of 2 × 2 cells, 10° apart: two depths, and a code for a missing one.
    let all = [(0.0, "clay", 5.5), (10.0, "sand", 7.5), (20.0, "none", -9997.0)];
    let plots = |of: &[(f64, &str, f64)]| {
        let mut s = world();
        let fields = vec![Field::new("soil", FieldType::Text), Field::new("depth", FieldType::Double)];
        let mut ds = Dataset::new("plots", GeometryType::Polygon, fields);
        for &(x, soil, depth) in of {
            let ring = [(x, 0.0), (x + 2.0, 0.0), (x + 2.0, 2.0), (x, 2.0), (x, 0.0)].map(|(x, y)| Coord::new(x, y));
            ds.push(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![V::Text(soil.into()), V::Float(depth)]);
        }
        rustgis_engine::cmd::layer::add_dataset(&mut s, ds);
        s
    };
    // The answer, the raster's place and pixels, and the notices with their codes and what is
    // translated of them, burned from `field`.
    let burn = |s: &mut Session, field: &str| {
        let mark = s.notice_mark();
        let v = s.run("raster.rasterize", &json!({"layer": "plots", "field": field, "cellSize": 1}))?;
        let r = out_raster(s, &v);
        let pixels: Vec<_> =
            (0..r.height as i64).flat_map(|y| (0..r.width as i64).map(move |x| (x, y))).map(|(x, y)| r.value(0, x, y)).collect();
        let said: Vec<_> = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss(), n.translated(|key, _| key.into()))).collect();
        Ok::<_, String>((v, (r.width, r.height, r.transform, pixels), said))
    };
    let narrowed = |query: &str, selection: &[usize], field: &str| {
        let mut s = plots(&all);
        let id = s.map().layer_by_name("plots").unwrap().id;
        let l = s.map_mut().layer_mut(id).unwrap();
        l.definition_query = Some(query.into());
        l.selection = selection.to_vec();
        burn(&mut s, field)
    };
    let of = |of: &[(f64, &str, f64)], field: &str| burn(&mut plots(of), field).unwrap();

    // The hidden square is neither burned nor in the grid's extent, as if it weren't there.
    let (v, raster, said) = narrowed("depth <> -9997", &[], "depth").unwrap();
    assert_eq!((v["features"].as_u64(), v["cells"].as_u64(), v["width"].as_u64()), (Some(2), Some(8), Some(12)), "{v}");
    assert_eq!(raster, of(&all[..2], "depth").1);
    assert!(said.is_empty() && v.get("skipped").is_none(), "a query's own doing is no loss: {said:?} {v}");
    // Nor does its text get a code.
    let (v, raster, _) = narrowed("soil <> 'none'", &[], "soil").unwrap();
    assert_eq!(v["classes"], json!([{"code": 1, "value": "clay"}, {"code": 2, "value": "sand"}]));
    assert_eq!(raster, of(&all[..2], "soil").1);
    // A selection is cut to what the query shows.
    let (v, raster, _) = narrowed("depth <> -9997", &[0, 2], "depth").unwrap();
    assert_eq!(v["features"].as_u64(), Some(1), "{v}");
    assert_eq!(raster, of(&all[..1], "depth").1);
    // With nothing left to burn, the run is refused, in the tools' words.
    for (query, selection) in [("depth > 100", &[][..]), ("depth <> -9997", &[2])] {
        let e = narrowed(query, selection, "depth").unwrap_err();
        assert!(e.contains("plots: its definition query hides every feature the tool would read"), "{query}: {e}");
    }
    // But not where the query shows a feature that has no polygon: that one was read.
    let mut s = plots(&all);
    let id = s.map().layer_by_name("plots").unwrap().id;
    let l = s.map_mut().layer_mut(id).unwrap();
    l.dataset.push(None, vec![V::Text("unmapped".into()), V::Float(1.0)]);
    l.definition_query = Some("soil = 'unmapped'".into());
    let e = burn(&mut s, "depth").unwrap_err();
    assert!(e.contains("plots has no polygons with a value to burn"), "{e}");
    // A query that can't be read isn't applied, as on the map, and that is said with its code, in
    // the words other commands use, which are translated.
    let (_, raster, said) = narrowed("no_such_field = 1", &[], "depth").unwrap();
    assert_eq!(raster, of(&all, "depth").1);
    assert!(
        matches!(&said[..], [(text, Some(LossCode::AssumedNoQuery), Some(key))]
            if text.starts_with("1 layer with an unreadable definition query; reading without that query: plots: ")
                && key == "{count} layer with an unreadable definition query; reading without that query: {layers}"),
        "{said:?}"
    );
    // A run that then fails says it with its error.
    let mut s = plots(&[(0.0, "clay", 5.5)]);
    let id = s.map().layer_by_name("plots").unwrap().id;
    s.map_mut().layer_mut(id).unwrap().definition_query = Some("no_such_field = 1".into());
    let e = s.run("raster.rasterize", &json!({"layer": "plots", "cellSize": 1, "extent": [50, 50, 60, 60]})).unwrap_err();
    assert!(e.contains("no cell centre") && e.contains("reading without that query: plots: "), "{e}");
}

/// A stretch's percentages or deviations past what it takes, or that aren't numbers, are refused,
/// naming the range, and leave the layer's stretch and the default style as they were, not held to
/// 49 % or 0.1 to 10 without a word; a band number that isn't whole is refused as one out of range
/// is, not drawn as the band below (#4221).
#[test]
fn stretch_values_and_band_numbers_a_raster_cant_use_are_refused() {
    use base64::Engine;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    use rustgis_map::{RasterRenderer, Stretch};
    let gt = GeoTransform { origin_x: 10.0, origin_y: 50.0, pixel_width: 0.1, pixel_height: -0.1 };
    let band = |k: f32| (0..100).map(|i| i as f32 * k).collect::<Vec<f32>>();
    let r = Raster::new("rgb", 10, 10, vec![band(1.0), band(2.0), band(0.5)], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    let data = base64::engine::general_purpose::STANDARD.encode(geotiff::write_all(&r).unwrap());
    let mut s = new_session(Project::default());
    s.run("layer.addDataBytes", &json!({"fileName": "rgb.tif", "data": data})).unwrap();
    let style = |s: &Session| s.map().layer_by_name("rgb").and_then(|l| l.raster.as_ref()).unwrap().style.clone();
    let clip = "Percent Clip takes 0 to 49 % at each end";
    let deviations = "Standard Deviation takes 0.1 to 10 deviations";
    let refused = [
        (json!({"type": "percentClip", "low": 60, "high": 60}), format!("low 60: {clip}")),
        (json!({"type": "percentClip", "low": -5}), format!("low -5: {clip}")),
        (json!({"type": "percentClip", "high": 49.5}), format!("high 49.5: {clip}")),
        (json!({"type": "percentClip", "low": "abc"}), format!(r#"low "abc": {clip}"#)),
        (json!({"type": "percentClip", "high": true}), format!("high true: {clip}")),
        (json!({"type": "standardDeviation", "n": -2}), format!("n -2: {deviations}")),
        (json!({"type": "standardDeviation", "n": 0}), format!("n 0: {deviations}")),
        (json!({"type": "standardDeviation", "n": 0.05}), format!("n 0.05: {deviations}")),
        (json!({"type": "standardDeviation", "n": 10.5}), format!("n 10.5: {deviations}")),
        (json!({"type": "standardDeviation", "n": "x"}), format!(r#"n "x": {deviations}"#)),
    ];
    for (p, want) in refused {
        let before = style(&s).stretch;
        assert_eq!(s.run("raster.stretch", &p).unwrap_err(), want, "{p}");
        assert_eq!(style(&s).stretch, before, "{p}: the stretch is as it was");
    }
    let taken = [
        (json!({"type": "percentClip", "low": 0, "high": 49}), Stretch::PercentClip { low: 0.0, high: 49.0 }),
        (json!({"type": "percentClip", "low": " 2 "}), Stretch::PercentClip { low: 2.0, high: 0.5 }),
        (json!({"type": "percentClip", "low": null}), Stretch::PercentClip { low: 0.5, high: 0.5 }),
        (json!({"type": "standardDeviation", "n": 0.1}), Stretch::StandardDeviation { n: 0.1 }),
        (json!({"type": "standardDeviation", "n": 10}), Stretch::StandardDeviation { n: 10.0 }),
        (json!({"type": "minMax", "low": null, "n": null}), Stretch::MinMax),
    ];
    let aside = |s: &Session, mark| {
        s.notices_since(mark).iter().filter(|n| n.text.contains("left aside")).map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    for (p, want) in taken {
        let mark = s.notice_mark();
        s.run("raster.stretch", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!(style(&s).stretch, want, "{p}");
        assert!(aside(&s, mark).is_empty(), "{p}: all it was given is taken");
    }
    // Percentages are a Percent Clip's alone, deviations a Standard Deviation's: another stretch
    // leaves them aside, and says so.
    for (cmd, p, want) in [
        ("raster.stretch", json!({"type": "minMax", "low": 60}), "low left aside: it's for Percent Clip, not Minimum Maximum"),
        ("raster.stretch", json!({"type": "percentClip", "n": 3, "low": 1}), "n left aside: it's for Standard Deviation, not Percent Clip"),
        (
            "raster.stretch",
            json!({"type": "none", "high": 2, "n": 3}),
            "high, n left aside: they're for Percent Clip and Standard Deviation, not None",
        ),
        (
            "raster.setDefaultStyle",
            json!({"stretch": "standardDeviation", "low": 5}),
            "low left aside: it's for Percent Clip, not Standard Deviation",
        ),
        (
            "raster.stretch",
            json!({"type": "custom", "min": 1, "max": 9, "low": 1, "high": 2}),
            "low, high left aside: they're for Percent Clip, not Custom Min/Max",
        ),
        ("raster.stretch", json!({"like": "rgb", "n": 3}), "n left aside: it's for Standard Deviation, not Custom Min/Max"),
        (
            "raster.setDefaultStyle",
            json!({"low": 5, "high": 5}),
            r#"low, high left aside: they're for Percent Clip, and "stretch" wasn't given"#,
        ),
    ] {
        let mark = s.notice_mark();
        s.run(cmd, &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        assert_eq!(aside(&s, mark), [want], "{p}");
    }
    s.run("raster.stretch", &json!({"type": "minMax"})).unwrap();
    // A stretch taken from a layer doesn't take them either: they go with a "stretch" given beside.
    s.run("raster.symbology", &json!({"type": "stretch"})).unwrap();
    s.run("raster.stretch", &json!({"type": "minMax"})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.setDefaultStyle", &json!({"fromLayer": true, "layer": "rgb", "low": 5})).unwrap();
    assert_eq!(s.raster_defaults.stretch, Stretch::MinMax);
    assert_eq!(
        aside(&s, mark),
        [r#"low left aside: it's for Percent Clip, and "stretch" wasn't given: the layer's stretch is taken as it is"#]
    );
    // The default style refuses them alike.
    let defaults = s.raster_defaults.clone();
    for (p, want) in [
        (json!({"stretch": "percentClip", "low": 80, "high": 5}), format!("low 80: {clip}")),
        (json!({"stretch": "standardDeviation", "n": 0}), format!("n 0: {deviations}")),
        (json!({"stretch": "percentClip", "low": "abc"}), format!(r#"low "abc": {clip}"#)),
    ] {
        assert_eq!(s.run("raster.setDefaultStyle", &p).unwrap_err(), want, "{p}");
        assert!(s.raster_defaults == defaults, "{p}: the default style is as it was");
    }
    let got = s.run("raster.setDefaultStyle", &json!({"stretch": "percentClip", "low": 1, "high": 2})).unwrap();
    assert_eq!((got["low"].as_f64(), got["high"].as_f64()), (Some(1.0), Some(2.0)));
    // A band number: whole, from 1 to the raster's bands.
    s.run("raster.bands", &json!({"red": 3.0, "green": "2", "blue": 1})).unwrap();
    assert_eq!(style(&s).renderer, RasterRenderer::Rgb { red: 2, green: 1, blue: 0 });
    let whole = "a band is a whole number; the raster has bands 1–3";
    for (p, want) in [
        (json!({"red": 2.5, "green": 1, "blue": 3}), format!("red 2.5: {whole}")),
        (json!({"green": "abc"}), format!(r#"green "abc": {whole}"#)),
        (json!({"blue": false}), format!("blue false: {whole}")),
        (json!({"red": 5}), "red 5: the raster has bands 1–3".to_string()),
    ] {
        assert_eq!(s.run("raster.bands", &p).unwrap_err(), want, "{p}");
        assert_eq!(style(&s).renderer, RasterRenderer::Rgb { red: 2, green: 1, blue: 0 }, "{p}: the bands are as they were");
    }
    let e = s.run("raster.symbology", &json!({"type": "stretch", "band": 2.9})).unwrap_err();
    assert_eq!(e, format!("band 2.9: {whole}"));
    // An export's band alike, before anything is written.
    let out = std::env::temp_dir().join(format!("rustgis-engine-band-{}.tif", std::process::id()));
    let e = s.run("share.exportRaster", &json!({"layer": "rgb", "path": out, "band": 1.5})).unwrap_err();
    assert_eq!(e, format!("band 1.5: {whole}"));
    assert!(!out.exists(), "nothing written");
    s.run("raster.symbology", &json!({"type": "stretch", "band": 2})).unwrap();
    assert_eq!(style(&s).renderer.bands().first(), Some(&1));
    // Brightness, contrast and gamma alike: none of the values given is set when one is refused.
    s.run("raster.enhance", &json!({"brightness": 100, "contrast": -100, "gamma": 0.1})).unwrap();
    let enhanced = |s: &Session| (style(s).brightness, style(s).contrast, style(s).gamma);
    assert_eq!(enhanced(&s), (100.0, -100.0, 0.1));
    for (p, want) in [
        (json!({"brightness": 150}), "brightness 150: brightness takes -100 to 100"),
        (json!({"contrast": -101, "brightness": 5}), "contrast -101: contrast takes -100 to 100"),
        (json!({"gamma": 20}), "gamma 20: gamma takes 0.1 to 10"),
        (json!({"gamma": 0}), "gamma 0: gamma takes 0.1 to 10"),
        (json!({"brightness": "abc"}), r#"brightness "abc": brightness takes -100 to 100"#),
    ] {
        assert_eq!(s.run("raster.enhance", &p).unwrap_err(), want, "{p}");
        assert_eq!(enhanced(&s), (100.0, -100.0, 0.1), "{p}: as it was");
    }
    s.run("raster.enhance", &json!({"brightness": "20", "gamma": null})).unwrap();
    assert_eq!(enhanced(&s), (20.0, -100.0, 0.1));
    // The other commands that take a band read it alike, not as band 1.
    let range = "the raster has bands 1–3";
    for (cmd, p, want) in [
        ("raster.function", json!({"layer": "rgb", "function": "slope", "band": 2.5}), format!("rgb: band 2.5: {whole}")),
        ("raster.function", json!({"layer": "rgb", "function": "slope", "band": -1}), format!("rgb: band -1: {range}")),
        ("analysis.viewshed", json!({"layer": "rgb", "lon": 10.5, "lat": 49.5, "band": "x"}), format!(r#"rgb: band "x": {whole}"#)),
        ("raster.change", json!({"before": "rgb", "after": "rgb", "band": true}), format!("rgb: band true: {whole}")),
        ("raster.change", json!({"before": "rgb", "after": "rgb", "band": 0}), format!("rgb: band 0: {range}")),
        ("raster.function", json!({"layer": "rgb", "function": "ndvi", "nir": 4.5}), "nir 4.5: a band is a whole number from 1".into()),
        (
            "raster.function",
            json!({"layer": "rgb", "function": "ndvi", "nir": 3, "red": -1}),
            "red -1: a band is a whole number from 1".into(),
        ),
        ("raster.index", json!({"layer": "rgb", "index": "ndvi", "nir": true}), "nir true: a band is a whole number from 1".into()),
        ("raster.index", json!({"layer": "rgb", "index": "ndwi", "green": 0}), "green 0: a band is a whole number from 1".into()),
    ] {
        assert_eq!(s.run(cmd, &p).unwrap_err(), want, "{cmd} {p}");
    }
    // A whole band in range, as a number or as text, is the band read.
    let layers = s.map().layers.len();
    s.run("raster.function", &json!({"layer": "rgb", "function": "slope", "band": "2", "name": "slope2"})).unwrap();
    s.run("raster.function", &json!({"layer": "rgb", "function": "slope", "name": "slope1"})).unwrap();
    s.run("raster.change", &json!({"before": "rgb", "after": "rgb", "band": 3})).unwrap();
    s.run("raster.function", &json!({"layer": "rgb", "function": "ndvi", "nir": "3", "red": 1})).unwrap();
    let mark = s.notice_mark();
    s.run("raster.index", &json!({"layer": "rgb", "index": "ndvi", "nir": 3, "red": 1, "swir": null})).unwrap();
    assert!(aside(&s, mark).is_empty(), "every band given is read");
    // The desktop sends all five, those the index doesn't read at their defaults: nothing to say.
    let mark = s.notice_mark();
    let all = json!({"layer": "rgb", "index": "ndvi", "blue": 1, "green": 2, "red": 1, "nir": 3, "swir": 5});
    s.run("raster.index", &all).unwrap();
    assert!(aside(&s, mark).is_empty(), "the unread bands are at their defaults");
    // A band the index doesn't read is left aside, and the caller told, whatever its value.
    let mark = s.notice_mark();
    s.run("raster.index", &json!({"layer": "rgb", "index": "ndvi", "nir": 3, "red": "2", "swir": true, "blue": 2.5})).unwrap();
    assert_eq!(aside(&s, mark), ["blue, swir left aside: the NDVI index doesn't read them"]);
    assert_eq!(s.map().layers.len(), layers + 7);
    let cells = |s: &Session, name: &str| {
        s.map().layer_by_name(name).and_then(|l| l.raster.as_ref()).and_then(|r| r.preview_ok("test fixture")).unwrap().bands[0]
            .data
            .clone()
    };
    assert_ne!(cells(&s, "slope2"), cells(&s, "slope1"), "band 2 is read, not band 1");
}

#[test]
fn raster_tools_read_projected_zone_files_without_reprojecting_twice() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    use rustgis_data::{Dataset, Geometry, GeometryType, Value};
    let dir = std::env::temp_dir().join(format!("rustgis-zonal-crs-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    // Outputs compared in longitude/latitude bit for bit: not held in a project system taken from
    // the first zones added.
    s.project.crs_from_first_layer = false;
    let gt = GeoTransform { origin_x: 622_000.0, origin_y: 5_164_000.0, pixel_width: 100.0, pixel_height: -100.0 };
    let tr = Crs::Epsg(25832).transformer().unwrap();
    let mut zones = Dataset::new("zones", GeometryType::Polygon, vec![]);
    let ring = [(1.0, 1.0), (3.0, 1.0), (3.0, 3.0), (1.0, 3.0), (1.0, 1.0)]
        .into_iter()
        .map(|(x, y)| tr.to_lonlat(gt.to_world(x, y)).unwrap())
        .collect();
    zones.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    s.map_mut().add_layer(rustgis_map::Layer::new(0, zones));
    let nw = tr.to_lonlat(gt.to_world(0.0, 0.0)).unwrap();
    let se = tr.to_lonlat(gt.to_world(4.0, 4.0)).unwrap();
    let geographic = GeoTransform { origin_x: nw.x, origin_y: nw.y, pixel_width: (se.x - nw.x) / 4.0, pixel_height: (se.y - nw.y) / 4.0 };
    for (name, transform, crs) in [("utm", gt, Crs::Epsg(25832)), ("geographic", geographic, Crs::LonLat)] {
        let raster =
            Raster::new(name, 4, 4, vec![(1..=16).map(|v| v as f32).collect()], transform, crs, None, ColorHint::Gray, "Float32").unwrap();
        s.map_mut().add_raster(name, rustgis_map::RasterLayer::from_path(raster, format!("{name}.tif")));
    }
    for epsg in [4326, 25832, 32632, 3003, 3857] {
        for ext in ["gpkg", "shp"] {
            let path = dir.join(format!("zones_{epsg}.{ext}")).display().to_string();
            s.run("share.exportLayer", &json!({"layer": "zones", "path": path, "crs": format!("EPSG:{epsg}")})).unwrap();
            let loaded = s.run("layer.addData", &json!({"path": path, "name": "loaded_zones"})).unwrap()["layer"].clone();
            let input = s.map().layer(loaded.as_u64().unwrap() as u32).unwrap().dataset.clone();
            assert_eq!(input.crs.map(|c| c.label()).unwrap_or_else(|| "EPSG:4326".into()), format!("EPSG:{epsg}"), "{ext}");
            assert!(
                input.lonlat_extent().contains(tr.to_lonlat(gt.to_world(2.0, 2.0)).unwrap()),
                "{epsg}, {ext}: {:?}",
                input.lonlat_extent()
            );
            for raster in ["utm", "geographic"] {
                let depth = s.undo_depth();
                s.run(
                    "gp.run",
                    &json!({"tool": "zonalStats", "params": {"raster": raster, "polygons": "loaded_zones", "output": "stats"}}),
                )
                .unwrap();
                let out = &s.map().layer_by_name("stats").unwrap().dataset;
                for (stat, expected) in [("count", Value::Int(4)), ("mean", Value::Float(8.5)), ("sum", Value::Float(34.0))] {
                    let field = out.field_index(&format!("{raster}_{stat}")).unwrap();
                    assert_eq!(out.value(0, field), &expected, "EPSG:{epsg}, {ext}, {raster}, {stat}");
                }
                // In longitude/latitude, where the tool works (the input is held in its file's system).
                assert_eq!(out.in_lonlat().unwrap().features[0].geometry, input.in_lonlat().unwrap().features[0].geometry);
                assert_eq!(out.crs, input.crs);
                assert_eq!(s.undo_depth(), depth + 1);
                assert!(s.run("edit.undo", &serde_json::Value::Null).is_ok());
                assert!(s.map().layer_by_name("stats").is_none());
                assert!(s.run("edit.redo", &serde_json::Value::Null).is_ok());
                assert!(s.map().layer_by_name("stats").is_some());
                assert!(s.run("edit.undo", &serde_json::Value::Null).is_ok());
                s.run("raster.process", &json!({"layer": raster, "operation": "clip", "polygon": "loaded_zones", "name": "clipped"}))
                    .unwrap();
                let clipped = s.map().layer_by_name("clipped").unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
                assert_eq!((clipped.width, clipped.height, clipped.bands[0].stats.count), (2, 2, 4), "{epsg}, {ext}, {raster}");
                assert_eq!(clipped.bands[0].data.iter().sum::<f32>(), 34.0, "{epsg}, {ext}, {raster}");
                assert!(s.run("edit.undo", &serde_json::Value::Null).is_ok());
            }
            s.run("layer.remove", &json!({"layer": loaded})).unwrap();
        }
    }
    let _ = std::fs::remove_dir_all(dir);
}

#[test]
fn band_math_functions_conditions_and_other_rasters() {
    use rustgis_analysis::rasterops::NODATA;
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

    let utm = Crs::Epsg(32628);
    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 3_000_000.0, pixel_width: 1000.0, pixel_height: -1000.0 };
    let dem = Raster::new(
        "dem",
        4,
        2,
        vec![vec![-4000.0, -1000.0, -250.0, -10.0, -100.0, -1.0, 5.0, 120.0]],
        gt,
        utm,
        Some(-9999.0),
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    let cover =
        Raster::new("cover", 4, 2, vec![vec![1.0, 1.0, 2.0, 2.0, 1.0, 2.0, 2.0, 3.0]], gt, utm, Some(0.0), ColorHint::Gray, "UInt8")
            .unwrap();
    let multi = Raster::new(
        "multi",
        4,
        2,
        vec![vec![10.0; 8], vec![2.0, 3.0, 4.0, 5.0, 6.0, 7.0, 8.0, 9.0]],
        gt,
        utm,
        Some(-9999.0),
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    // Half-resolution rasters covering the same 4000 × 2000 m footprint.
    let gt_half = GeoTransform { origin_x: 500_000.0, origin_y: 3_000_000.0, pixel_width: 2000.0, pixel_height: -2000.0 };
    let cover_coarse =
        Raster::new("cover_coarse", 2, 1, vec![vec![10.0, 20.0]], gt_half, utm, Some(0.0), ColorHint::Gray, "UInt8").unwrap();
    let float_coarse =
        Raster::new("float_coarse", 2, 1, vec![vec![10.0, 20.0]], gt_half, utm, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    // A raster in another CRS (WGS 84 lon/lat) covering the UTM 28N area (~-15° lon, ~27° lat).
    let ll_gt = GeoTransform { origin_x: -16.0, origin_y: 28.0, pixel_width: 1.0, pixel_height: -1.0 };
    let ll_cover =
        Raster::new("ll_cover", 2, 2, vec![vec![5.0, 5.0, 5.0, 5.0]], ll_gt, Crs::LonLat, Some(0.0), ColorHint::Gray, "UInt8").unwrap();

    let mut s = new_session(Project::default());
    for (name, r) in [
        ("dem", dem),
        ("cover", cover),
        ("multi", multi),
        ("cover_coarse", cover_coarse),
        ("float_coarse", float_coarse),
        ("ll_cover", ll_cover),
    ] {
        s.map_mut().add_raster(name.to_string(), rustgis_map::raster::RasterLayer::from_path(r, format!("{name}.tif")));
    }

    let pixels = |s: &Session, res: &Value| -> Vec<f32> {
        let id = res["layer"].as_u64().unwrap() as u32;
        s.map().layer(id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands[0].data.clone()
    };
    let resampled_notes = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::ApproximatedResampled)).map(|n| n.text.clone()).collect()
    };

    // Issue #4257: wave speed formula with condition, sqrt, int and quoted primary layer.
    let mark = s.notice_mark();
    let res = s
        .run(
            "raster.function",
            &json!({"layer": "dem", "function": "bandMath", "expression": "con('dem' < 0, int(sqrt(9.80665 * -b1)), 0)", "name": "speed"}),
        )
        .unwrap();
    assert_eq!(pixels(&s, &res), vec![198.0, 99.0, 49.0, 9.0, 31.0, 3.0, 0.0, 0.0]);
    assert!(resampled_notes(&s, mark).is_empty(), "{:?}", resampled_notes(&s, mark));

    // Issue #4257: raw sqrt gives sea values and NoData on land.
    let res = s
        .run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "sqrt(9.80665 * -b1)", "name": "speed_raw"}))
        .unwrap();
    let raw = pixels(&s, &res);
    let expected_sea = [198.05707f32, 99.028534, 49.514267, 9.902853, 31.31557, 3.131557];
    for (got, want) in raw.iter().take(6).zip(expected_sea) {
        assert!((got - want).abs() < 1e-3, "got {got}, want {want}");
    }
    assert_eq!(raw[6], NODATA);
    assert_eq!(raw[7], NODATA);

    // Same grid second layer: read directly, no resampling notice.
    let mark = s.notice_mark();
    let res =
        s.run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "b1 * 'cover'", "name": "masked"})).unwrap();
    assert_eq!(pixels(&s, &res), vec![-4000.0, -1000.0, -500.0, -20.0, -100.0, -2.0, 10.0, 360.0]);
    assert!(resampled_notes(&s, mark).is_empty(), "{:?}", resampled_notes(&s, mark));

    // Multi-band second layer with explicit band (.b2) on same grid: no notice.
    let mark = s.notice_mark();
    let res = s
        .run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "'multi' + 'multi'.b2", "name": "mb"}))
        .unwrap();
    assert_eq!(pixels(&s, &res), vec![12.0, 13.0, 14.0, 15.0, 16.0, 17.0, 18.0, 19.0]);
    assert!(resampled_notes(&s, mark).is_empty(), "{:?}", resampled_notes(&s, mark));

    // Different grid (integer): resampled with nearest by default, one LossCode notice even when referenced twice.
    let mark = s.notice_mark();
    let res = s
        .run(
            "raster.function",
            &json!({"layer": "dem", "function": "bandMath", "expression": "'cover_coarse' + 'cover_coarse'", "name": "coarse_int"}),
        )
        .unwrap();
    assert_eq!(pixels(&s, &res), vec![20.0, 20.0, 40.0, 40.0, 20.0, 20.0, 40.0, 40.0]);
    assert_eq!(resampled_notes(&s, mark), vec!["cover_coarse resampled onto dem's grid, nearest"]);

    // Different grid (float): resampled with bilinear by default, notice names bilinear.
    let mark = s.notice_mark();
    let res = s
        .run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "'float_coarse'", "name": "coarse_float"}))
        .unwrap();
    assert_eq!(pixels(&s, &res), vec![10.0, 12.5, 17.5, 20.0, 10.0, 12.5, 17.5, 20.0]);
    assert_eq!(resampled_notes(&s, mark), vec!["float_coarse resampled onto dem's grid, bilinear"]);

    // Explicit resampling override on float raster.
    let mark = s.notice_mark();
    let res = s
        .run(
            "raster.function",
            &json!({"layer": "dem", "function": "bandMath", "expression": "'float_coarse'", "resampling": "nearest", "name": "coarse_override"}),
        )
        .unwrap();
    assert_eq!(pixels(&s, &res), vec![10.0, 10.0, 20.0, 20.0, 10.0, 10.0, 20.0, 20.0]);
    assert_eq!(resampled_notes(&s, mark), vec!["float_coarse resampled onto dem's grid, nearest"]);

    // Different CRS: projected and resampled onto dem's grid with one notice.
    let mark = s.notice_mark();
    let res = s
        .run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "'ll_cover'", "name": "reprojected"}))
        .unwrap();
    assert_eq!(pixels(&s, &res), vec![5.0; 8]);
    assert_eq!(resampled_notes(&s, mark), vec!["ll_cover resampled onto dem's grid, nearest"]);

    // Two layers resampled: one notice for the kind, naming each.
    let mark = s.notice_mark();
    s.run(
        "raster.function",
        &json!({"layer": "dem", "function": "bandMath", "expression": "'cover_coarse' + 'float_coarse'", "name": "two"}),
    )
    .unwrap();
    assert_eq!(
        resampled_notes(&s, mark),
        vec!["2 layers resampled: cover_coarse resampled onto dem's grid, nearest; float_coarse resampled onto dem's grid, bilinear"]
    );

    // Error handling: unknown layer, missing band, invalid resampling, unknown function, wrong arity.
    assert!(
        s.run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "'missing'"}))
            .unwrap_err()
            .contains("no raster layer 'missing'")
    );
    assert!(
        s.run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "'cover'.b2"}))
            .unwrap_err()
            .contains("has no band 2")
    );
    assert!(
        s.run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "b1", "resampling": "lanczos"}))
            .unwrap_err()
            .contains("resampling is")
    );
    let err = s.run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "unknown_fn(b1)"})).unwrap_err();
    assert!(err.contains("unknown_fn") && err.contains("sqrt") && err.contains("nodata"), "{err}");
    assert!(
        s.run("raster.function", &json!({"layer": "dem", "function": "bandMath", "expression": "pow(b1)"}))
            .unwrap_err()
            .contains("2 arguments")
    );
}

#[test]
fn function_chain_refuses_non_local_held_cog_overviews_in_inputs_extras_and_resample_targets() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 3_000_000.0, pixel_width: 100.0, pixel_height: -100.0 };
    let utm = Crs::Epsg(32628);
    let small = Raster::new("small", 2, 2, vec![vec![10.0; 4]], gt, utm, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    let mut remote_ov = Raster::new("remote_ov", 2, 2, vec![vec![5.0; 4]], gt, utm, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    remote_ov.overview = Some((800, 600));
    let mut rl = rustgis_map::raster::RasterLayer::from_path(remote_ov, "https://example.com/dem.tif".to_string());
    rl.in_place = true;
    rl.tiled = false;

    let mut s = new_session(Project::default());
    s.map_mut().add_raster("small".to_string(), rustgis_map::raster::RasterLayer::from_path(small, "small.tif".to_string()));
    s.map_mut().add_raster("remote_ov".to_string(), rl);

    // 1. Explicit step input holding a remote COG overview is refused.
    let err = s
        .run("raster.functionChain", &json!({"layer": "small", "steps": [{"function": "slope", "input": "remote_ov"}], "name": "out"}))
        .unwrap_err();
    assert!(err.contains("remote_ov") && err.contains("too large to read whole") && err.contains("clip"), "{err}");

    // 2. Quoted extra in `bandMath` holding a remote COG overview is refused.
    let err = s
        .run(
            "raster.functionChain",
            &json!({"layer": "small", "steps": [{"function": "bandMath", "expression": "b1 + 'remote_ov'"}], "name": "out"}),
        )
        .unwrap_err();
    assert!(err.contains("remote_ov") && err.contains("too large to read whole") && err.contains("clip"), "{err}");

    // 3. Resample step target holding a remote COG overview is refused in chains that use the
    // new multi-input / chain features, while a legacy resample chain keeps its previous admission
    // and still runs on the held target.
    for steps in [
        json!([{"function": "bandMath", "id": "a", "expression": "b1 * 2"}, {"function": "resample", "input": "small", "target": "remote_ov"}]),
        json!([{"function": "bandMath", "id": "a", "expression": "b1 * 2"}, {"function": "resample", "target": "remote_ov"}]),
    ] {
        let err = s.run("raster.functionChain", &json!({"layer": "small", "steps": steps, "name": "out"})).unwrap_err();
        assert!(
            err.contains("remote_ov")
                && err.contains(
                    "too large to read whole at its full size, which a chain that reads another layer or resamples onto one needs"
                )
                && err.contains("clip"),
            "{err}"
        );
    }
    assert!(s.map().layer_by_name("out").is_none());

    let legacy_res = s
        .run(
            "raster.functionChain",
            &json!({"layer": "small", "steps": [{"function": "resample", "target": "remote_ov"}], "name": "legacy_out"}),
        )
        .unwrap();
    let legacy_id = legacy_res["layer"].as_u64().unwrap() as u32;
    let legacy_raster = s.map().layer(legacy_id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!((legacy_raster.width, legacy_raster.height), (2, 2));
    assert_eq!(legacy_raster.bands[0].data, vec![10.0; 4]);
}

#[test]
fn function_refuses_non_local_held_cog_overviews_in_band_math_extras() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

    let gt = GeoTransform { origin_x: 500_000.0, origin_y: 3_000_000.0, pixel_width: 100.0, pixel_height: -100.0 };
    let utm = Crs::Epsg(32628);
    let small = Raster::new("small", 2, 2, vec![vec![10.0; 4]], gt, utm, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    let local_extra = Raster::new("local_extra", 2, 2, vec![vec![3.0; 4]], gt, utm, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    let mut remote_ov = Raster::new("remote_ov", 2, 2, vec![vec![5.0; 4]], gt, utm, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
    remote_ov.overview = Some((800, 600));
    let mut rl = rustgis_map::raster::RasterLayer::from_path(remote_ov, "https://example.com/dem.tif".to_string());
    rl.in_place = true;
    rl.tiled = false;

    let mut s = new_session(Project::default());
    s.map_mut().add_raster("small".to_string(), rustgis_map::raster::RasterLayer::from_path(small, "small.tif".to_string()));
    s.map_mut()
        .add_raster("local_extra".to_string(), rustgis_map::raster::RasterLayer::from_path(local_extra, "local_extra.tif".to_string()));
    s.map_mut().add_raster("remote_ov".to_string(), rl);

    // 1. Extra layer holding a remote COG overview is refused.
    let err = s
        .run("raster.function", &json!({"layer": "small", "function": "bandMath", "expression": "b1 + 'remote_ov'", "name": "out"}))
        .unwrap_err();
    assert!(
        err.contains("remote_ov")
            && err.contains("too large to read whole at its full size, which band math reading other layers needs")
            && err.contains("clip"),
        "{err}"
    );
    assert!(s.map().layer_by_name("out").is_none());

    // 2. Primary layer holding a remote COG overview with bandMath extras is refused.
    let err = s
        .run("raster.function", &json!({"layer": "remote_ov", "function": "bandMath", "expression": "b1 + 'small'", "name": "out"}))
        .unwrap_err();
    assert!(
        err.contains("remote_ov")
            && err.contains("too large to read whole at its full size, which band math reading other layers needs")
            && err.contains("clip"),
        "{err}"
    );
    assert!(s.map().layer_by_name("out").is_none());

    // 3. Resample target holding a remote COG overview is refused, while a plain local target succeeds.
    let err =
        s.run("raster.function", &json!({"layer": "small", "function": "resample", "target": "remote_ov", "name": "out"})).unwrap_err();
    assert!(
        err.contains("remote_ov")
            && err.contains("too large to read whole at its full size, which resampling onto another layer needs")
            && err.contains("clip"),
        "{err}"
    );
    assert!(s.map().layer_by_name("out").is_none());

    let resampled = s
        .run("raster.function", &json!({"layer": "small", "function": "resample", "target": "local_extra", "name": "resampled_ok"}))
        .unwrap();
    let resampled_id = resampled["layer"].as_u64().unwrap() as u32;
    let resampled_raster = s.map().layer(resampled_id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!(resampled_raster.bands[0].data, vec![10.0; 4]);

    // 4. Plain local bandMath extra still works (no regression).
    let ok = s
        .run("raster.function", &json!({"layer": "small", "function": "bandMath", "expression": "b1 + 'local_extra'", "name": "local_ok"}))
        .unwrap();
    let ok_id = ok["layer"].as_u64().unwrap() as u32;
    let ok_raster = s.map().layer(ok_id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!(ok_raster.bands[0].data, vec![13.0; 4]);

    // 5. Without extras, standalone bandMath on a held overview keeps its previous behaviour.
    let no_extras = s
        .run("raster.function", &json!({"layer": "remote_ov", "function": "bandMath", "expression": "b1 * 2", "name": "no_extras_ok"}))
        .unwrap();
    let no_extras_id = no_extras["layer"].as_u64().unwrap() as u32;
    let no_extras_raster = s.map().layer(no_extras_id).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap();
    assert_eq!(no_extras_raster.bands[0].data, vec![10.0; 4]);
}
