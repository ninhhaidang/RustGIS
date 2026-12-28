//! A layer whose source says each polygon lies on the left of its rings (`polygon_on_left`,
//! #1354): a ring that loops around a pole then encloses the side on its left, in the tools and the
//! measures, where otherwise it encloses its smaller side. The flag is saved with the layer,
//! requiring `polygon-on-left`, and the ring itself is kept as it was read.

use serde_json::{Value, json};

use crate::project::ALL_PARTS;
use crate::{Project, Session};

/// A layer named `name` with `rings` (longitude, latitude), its source saying or not that they lie
/// on the left.
fn polygons(name: &str, rings: &[&[(f64, f64)]], left: bool) -> rustgis_data::Dataset {
    let mut ds = rustgis_data::Dataset::new(name, rustgis_data::GeometryType::Polygon, vec![]);
    for ring in rings {
        let ring = ring.iter().map(|&(x, y)| rustgis_geom::Coord::new(x, y)).collect();
        ds.push(Some(rustgis_data::Geometry::Polygon(vec![vec![ring]])), vec![]);
    }
    ds.polygon_on_left = left;
    ds
}

const CAP: &[(f64, f64)] = &[(0.0, 80.0), (-90.0, 80.0), (180.0, 80.0), (90.0, 80.0), (0.0, 80.0)];
/// [`CAP`] the other way round: its left is the cap, its smaller side.
const EASTWARD: &[(f64, f64)] = &[(0.0, 80.0), (90.0, 80.0), (180.0, 80.0), (-90.0, 80.0), (0.0, 80.0)];
const SQUARE: &[(f64, f64)] = &[(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 0.0)];

/// Make Layer From Selected Features and Paste Special keep the flag (#1354). A layer made from
/// Copy's text says nothing of the side, as Copy said, whatever session the text is pasted in.
#[test]
fn a_copy_of_the_selection_keeps_the_side_on_the_left() {
    for left in [true, false] {
        let mut s = Session::new(Project::default());
        s.map_mut().add_dataset(polygons("caps", &[CAP], left));
        s.run("select.all", &json!({"layer": "caps"})).unwrap();
        s.run("select.layerFromSelection", &json!({"layer": "caps"})).unwrap();
        assert_eq!(s.map().layer_by_name("caps selection").unwrap().dataset.polygon_on_left, left);
        let text = s.run("edit.copy", &Value::Null).unwrap()["text"].clone();
        s.run("edit.pasteSpecial", &json!({"name": "new"})).unwrap();
        assert_eq!(s.map().layer_by_name("new").unwrap().dataset.polygon_on_left, left);
        s.run("edit.pasteSpecial", &json!({"name": "from text", "text": text})).unwrap();
        assert!(!s.map().layer_by_name("from text").unwrap().dataset.polygon_on_left);
    }
}

fn ring_side_notes(s: &Session, mark: u64) -> Vec<String> {
    let lost = Some(rustgis_data::loss::LossCode::DroppedRingSide);
    s.notices_since(mark).iter().filter(|n| n.loss() == lost).map(|n| n.text.clone()).collect()
}

/// An export written a chunk at a time, as with a definition query, says the side as one written
/// whole does, counting only the rings the query keeps.
#[test]
fn an_export_in_chunks_says_the_side_of_the_rings_it_writes() {
    let dir = std::env::temp_dir().join(format!("rustgis-chunked-ring-side-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    for (i, (ring, left, query, lost)) in
        [(CAP, true, "$id > 0", true), (CAP, true, "$id < 0", false), (EASTWARD, true, "$id > 0", false), (CAP, false, "$id > 0", false)]
            .into_iter()
            .enumerate()
    {
        for (ext, crs) in [("gpkg", None), ("geojson", None), ("gpkg", Some("EPSG:3413")), ("shp", None), ("shp", Some("EPSG:3413"))] {
            // A Shapefile with no features isn't written.
            if ext == "shp" && query == "$id < 0" {
                continue;
            }
            let mut s = Session::new(Project::default());
            let id = s.map_mut().add_dataset(polygons("caps", &[ring], left));
            s.map_mut().layer_mut(id).unwrap().definition_query = Some(query.into());
            let path = dir.join(format!("{i}-{}.{ext}", crs.is_some()));
            let _ = std::fs::remove_file(&path);
            let mark = s.notice_mark();
            s.run("share.exportLayer", &json!({"layer": id, "path": path, "crs": crs})).unwrap();
            let said = ring_side_notes(&s, mark);
            if lost {
                assert!(said.len() == 1 && said[0].contains("1 ring(s)"), "{ext} {crs:?}: {said:?}");
            } else {
                assert!(said.is_empty(), "{ext} {crs:?} {query} {left}: {said:?}");
            }
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}

/// Copy's GeoJSON text can't say the side, so Copy says the rings it changes; pasting that text back
/// into its own layer says nothing, as no ring changes side.
#[test]
fn copied_text_says_the_side_and_pasting_text_does_not() {
    for (ring, left, lost) in [(CAP, true, true), (EASTWARD, true, false), (CAP, false, false)] {
        let mut s = Session::new(Project::default());
        let id = s.map_mut().add_dataset(polygons("caps", &[ring], left));
        s.run("select.all", &json!({"layer": id})).unwrap();
        let mark = s.notice_mark();
        let text = s.run("edit.copy", &Value::Null).unwrap()["text"].clone();
        let said = ring_side_notes(&s, mark);
        if lost {
            assert!(said.len() == 1 && said[0].starts_with("Copied text:") && said[0].contains("1 ring(s)"), "{said:?}");
        } else {
            assert!(said.is_empty(), "{left}: {said:?}");
        }
        let mark = s.notice_mark();
        s.run("edit.paste", &json!({"layer": id, "text": text})).unwrap();
        assert!(ring_side_notes(&s, mark).is_empty(), "{:?}", ring_side_notes(&s, mark));
    }
}

/// A keyboard paste sends Copy's text: into a layer that says otherwise it is counted as a paste
/// without text is, and text that Copy didn't give isn't, as it declares no side.
#[test]
fn pasting_the_copied_text_across_the_flag_says_the_rings_that_change_side() {
    for (from, ring, expected) in [
        (false, CAP, Some("read as enclosing the side their winding gives")),
        (true, CAP, Some("read as their smaller side")),
        (false, EASTWARD, None),
    ] {
        let mut s = Session::new(Project::default());
        let source = s.map_mut().add_dataset(polygons("source", &[ring], from));
        let target = s.map_mut().add_dataset(polygons("target", &[], !from));
        s.run("select.all", &json!({"layer": source})).unwrap();
        let text = s.run("edit.copy", &Value::Null).unwrap()["text"].clone();
        let mark = s.notice_mark();
        s.run("edit.paste", &json!({"layer": target, "text": text})).unwrap();
        let said = ring_side_notes(&s, mark);
        match expected {
            Some(words) => {
                assert!(said.len() == 1 && said[0].contains(words) && said[0].contains("1 pasted ring(s)"), "{said:?}")
            }
            None => assert!(said.is_empty(), "{from}: {said:?}"),
        }
        let other = text.as_str().unwrap().replacen('{', "{ ", 1);
        let mark = s.notice_mark();
        s.run("edit.paste", &json!({"layer": target, "text": other})).unwrap();
        assert!(ring_side_notes(&s, mark).is_empty(), "{:?}", ring_side_notes(&s, mark));
    }
}

/// A hole lies on the right of a ring whose polygon lies on the left: an eastward hole changes side
/// where an eastward outer ring doesn't.
#[test]
fn pasting_counts_a_hole_that_changes_side() {
    let mut s = Session::new(Project::default());
    let mut copied = polygons("copied", &[EASTWARD], true);
    let coords = |lat: f64| EASTWARD.iter().map(|&(x, _)| rustgis_geom::Coord::new(x, lat)).collect::<Vec<_>>();
    let hole = rustgis_data::Geometry::Polygon(vec![vec![coords(70.0), coords(80.0)]]);
    copied.features.set_geometry(0, Some(hole), &mut Default::default());
    let id = s.map_mut().add_dataset(polygons("target", &[], false));
    s.clipboard = Some(crate::cmd::clipboard::Clipboard { data: copied });
    let mark = s.notice_mark();
    s.run("edit.paste", &json!({"layer": id})).unwrap();
    let said = ring_side_notes(&s, mark);
    assert!(said.len() == 1 && said[0].contains("1 pasted ring(s)"), "{said:?}");
}

/// Paste into a layer that disagrees with the copied features on the side says how many of the
/// pasted rings around a pole change sides, whatever system the layer holds them in; nothing where
/// they agree or no pasted ring goes around a pole.
#[test]
fn pasting_across_the_flag_says_the_rings_that_change_side() {
    let point = rustgis_data::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0));
    for (from, into, ring, projected, expected) in [
        (true, false, CAP, false, Some("read as their smaller side")),
        (false, true, CAP, false, Some("read as enclosing the side their winding gives")),
        (true, false, CAP, true, Some("read as their smaller side")),
        (true, true, CAP, false, None),
        (false, false, CAP, false, None),
        (true, false, SQUARE, false, None),
        (true, false, EASTWARD, false, None),
        (false, true, EASTWARD, false, None),
    ] {
        let mut s = Session::new(Project::default());
        let mut copied = polygons("copied", &[ring], from);
        // Left out of the paste for its shape, so never counted.
        copied.geometry_type = rustgis_data::GeometryType::None;
        copied.push(Some(point.clone()), vec![]);
        let mut target = polygons("target", &[], into);
        if projected {
            target.hold_in(rustgis_data::raster::Crs::WebMercator).unwrap();
        }
        let id = s.map_mut().add_dataset(target);
        s.clipboard = Some(crate::cmd::clipboard::Clipboard { data: copied });
        let mark = s.notice_mark();
        s.run("edit.paste", &json!({"layer": id})).unwrap();
        let said = ring_side_notes(&s, mark);
        match expected {
            Some(words) => {
                assert!(said.len() == 1 && said[0].contains(words) && said[0].contains("1 pasted ring(s)"), "{said:?}")
            }
            None => assert!(said.is_empty(), "{from} {into}: {said:?}"),
        }
    }
}

/// A pasted polygon with a place that has no longitude/latitude can't be checked: said, though not
/// as a loss, where the sides disagree; one that can be checked, or sides that agree, say nothing.
#[test]
fn pasting_says_the_polygons_it_could_not_check() {
    let utm = rustgis_data::raster::Crs::from_epsg(32631).unwrap();
    for (into, east, said) in [(false, 1e9, true), (false, 452_000.0, false), (true, 1e9, false)] {
        let ring: &[(f64, f64)] = &[(451_000.0, 5_411_000.0), (east, 5_411_000.0), (451_500.0, 5_412_000.0), (451_000.0, 5_411_000.0)];
        let mut s = Session::new(Project::default());
        let (mut copied, mut target) = (polygons("copied", &[ring], true), polygons("target", &[], into));
        (copied.held_in, copied.crs) = (utm, Some(utm));
        (target.held_in, target.crs) = (utm, Some(utm));
        let id = s.map_mut().add_dataset(target);
        s.clipboard = Some(crate::cmd::clipboard::Clipboard { data: copied });
        let mark = s.notice_mark();
        s.run("edit.paste", &json!({"layer": id})).unwrap();
        assert!(ring_side_notes(&s, mark).is_empty());
        let notes = s.notices_since(mark);
        let unchecked: Vec<_> = notes.iter().filter(|n| n.text.contains("weren't checked")).collect();
        assert_eq!(unchecked.len(), usize::from(said), "{into} {east}");
        assert!(unchecked.iter().all(|n| n.loss().is_none() && n.text.contains("1 pasted polygon(s)")));
    }
}

const FIXTURE: &str = include_str!("../../../../schema/fixtures/polygon_on_left.rgis");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

/// The area (km²) Calculate Geometry Attributes gives the fixture's loop, and whether Spatial Join
/// finds a point on the equator in it.
fn area_and_equator(p: Project) -> (f64, bool) {
    let mut s = Session::new(p);
    let mut pts = rustgis_data::Dataset::new("pts", rustgis_data::GeometryType::Point, vec![]);
    pts.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(10.0, 0.0))), vec![]);
    s.map_mut().add_dataset(pts);
    s.run("gp.run", &json!({"tool": "calculateGeometry", "params": {"input": "Caps", "output": "Measured"}})).unwrap();
    // Calculate Geometry Attributes adds its fields to the layer itself, or to the output named.
    let measured = &s.map().layer_by_name("Measured").or_else(|| s.map().layer_by_name("Caps")).unwrap().dataset;
    let area = measured.features.value(0, measured.field_index("area_km2").unwrap()).as_f64().unwrap();
    // The attribute table's Calculate Geometry reads the same side.
    s.run("edit.enable", &json!({"on": true})).unwrap();
    let table = json!({"layer": "Caps", "field": "a", "create": true, "property": "area", "unit": "km2", "scope": "all"});
    s.run("edit.calculateGeometry", &table).unwrap();
    let caps = &s.map().layer_by_name("Caps").unwrap().dataset;
    let in_table = caps.value(0, caps.field_index("a").unwrap()).as_f64().unwrap();
    assert!((in_table / area - 1.0).abs() < 1e-9, "{in_table} vs {area}");
    s.run("gp.run", &json!({"tool": "spatialJoin", "params": {"target": "pts", "join": "Caps", "output": "Joined"}})).unwrap();
    let joined = &s.map().layer_by_name("Joined").unwrap().dataset;
    let count = joined.field_index("join_count").map(|f| joined.features.value(0, f).as_f64().unwrap_or(0.0));
    (area, count.unwrap_or(0.0) > 0.0)
}

/// The fixture's ring runs west along 80° N: its left is everything south of the parallel, which
/// the tools and the measures read, and the project saves the flag again with what it requires.
/// Without the flag, the same ring is the Arctic cap north of 80° N, its smaller side.
#[test]
fn the_fixture_reads_its_loop_on_the_left_and_saves_the_flag() {
    let mut p = Project::from_json(FIXTURE).unwrap();
    assert!(p.take_read_notices(&ALL_PARTS).is_empty());
    assert!(p.maps[0].layers[0].dataset.polygon_on_left);
    assert!(p.required_capabilities().contains(&"polygon-on-left"));
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(saved["maps"][0]["layers"][0]["dataset"]["polygon_on_left"], json!(true));
    assert!(saved["requires"].as_array().unwrap().contains(&json!("polygon-on-left")));
    // The ring is saved as it was read: the loop, not the polygon the tools read it as.
    assert_eq!(
        saved["maps"][0]["layers"][0]["dataset"]["features"][0]["geometry"],
        fixture()["maps"][0]["layers"][0]["dataset"]["features"][0]["geometry"]
    );
    let again = Project::from_json(&saved.to_string()).unwrap();
    assert!(again.maps[0].layers[0].dataset.polygon_on_left);

    let earth_km2 = 510_065_621.724;
    let (left, equator) = area_and_equator(Project::from_json(FIXTURE).unwrap());
    assert!(left > earth_km2 * 0.9 && left < earth_km2, "{left}");
    assert!(equator);

    let mut text = fixture();
    text["maps"][0]["layers"][0]["dataset"].as_object_mut().unwrap().remove("polygon_on_left");
    text["requires"] = json!([]);
    let p = Project::from_json(&text.to_string()).unwrap();
    assert!(!p.required_capabilities().contains(&"polygon-on-left"));
    let saved = serde_json::to_value(&p).unwrap();
    assert!(saved["maps"][0]["layers"][0]["dataset"].get("polygon_on_left").is_none());
    let (smaller, equator) = area_and_equator(p);
    assert!(((smaller + left) / earth_km2 - 1.0).abs() < 1e-6, "{smaller} + {left}");
    assert!(!equator);
}
