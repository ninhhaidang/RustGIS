//! Heights (Z) and measures (M) saved with a project's features (#726): `z` and `m` beside a
//! feature's geometry, a value for each vertex and `null` for a vertex without one. A project
//! that has any requires `feature-heights`, so a RustGIS from before them refuses it instead of
//! opening it in x and y alone and saving it again without them.

use serde_json::{Value, json};
use std::borrow::Cow;

use crate::Project;
use crate::project::ALL_PARTS;

const FIXTURE: &str = include_str!("../../../../schema/fixtures/feature_heights.rgis");

fn fixture() -> Value {
    serde_json::from_str(FIXTURE).unwrap()
}

/// The heights and the measures of the first layer's row `row`, a vertex without one as `None`.
type PerVertex = Option<Vec<Option<f64>>>;
fn zm(p: &Project, row: usize) -> (PerVertex, PerVertex) {
    let list = |v: &[f64]| v.iter().map(|v| v.is_finite().then_some(*v)).collect::<Vec<_>>();
    let zm = p.maps[0].layers[0].dataset.features.zm(row);
    let zm = zm.as_deref();
    (zm.and_then(|zm| zm.z()).map(list), zm.and_then(|zm| zm.m()).map(list))
}

fn features(saved: &Value) -> &Value {
    &saved["maps"][0]["layers"][0]["dataset"]["features"]
}

/// The fixture's borehole has three vertices at one place, told apart only by their heights: 0,
/// which is a height and not a missing one, then -12.5 and -40, and a last measure it doesn't
/// have. Opened, saved and opened again, every vertex has what the file gave it, the feature in x
/// and y has neither, and the saved project requires `feature-heights`.
#[test]
fn the_fixture_keeps_each_vertexs_height_and_measure_and_saves_them_again() {
    let mut p = Project::from_json(FIXTURE).unwrap();
    assert!(p.take_read_notices(&ALL_PARTS).is_empty());
    let expected = |p: &Project| {
        assert_eq!(zm(p, 0), (Some(vec![Some(0.0), Some(-12.5), Some(-40.0)]), Some(vec![Some(0.0), Some(12.5), None])));
        assert_eq!(zm(p, 1), (None, None));
        assert_eq!(zm(p, 2), (Some(vec![Some(100.5), Some(101.25)]), None));
    };
    expected(&p);
    assert!(p.required_capabilities().contains(&"feature-heights"));

    let saved = serde_json::to_value(&p).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("feature-heights")));
    // Saved as they were read: the same lists, and none for the feature that has none.
    assert_eq!(features(&saved), features(&fixture()));
    assert!(features(&saved)[1].get("z").is_none() && features(&saved)[1].get("m").is_none());
    let again = Project::from_json(&saved.to_string()).unwrap();
    expected(&again);
    assert_eq!(again.maps[0].layers[0].dataset.features, p.maps[0].layers[0].dataset.features);
}

/// Clean: a project whose features are in x and y alone requires nothing for them and is saved
/// as it was before features had heights, with no `z` or `m`.
#[test]
fn a_project_in_x_and_y_requires_nothing_and_saves_neither() {
    let mut text = fixture();
    text["requires"] = json!([]);
    for feature in text["maps"][0]["layers"][0]["dataset"]["features"].as_array_mut().unwrap() {
        let feature = feature.as_object_mut().unwrap();
        feature.remove("z");
        feature.remove("m");
    }
    let p = Project::from_json(&text.to_string()).unwrap();
    assert!(!p.required_capabilities().contains(&"feature-heights"));
    let saved = serde_json::to_value(&p).unwrap();
    assert!(saved.get("requires").is_none(), "{:?}", saved.get("requires"));
    assert_eq!(features(&saved), features(&text));
    // An explicit null is no heights either.
    text["maps"][0]["layers"][0]["dataset"]["features"][0]["z"] = Value::Null;
    let p = Project::from_json(&text.to_string()).unwrap();
    assert_eq!(zm(&p, 0), (None, None));
}

/// Heights that aren't one for each vertex can't be given to vertices: the project is refused,
/// naming the feature, never opened with the values fitted or left out.
#[test]
fn heights_that_arent_one_for_each_vertex_are_refused() {
    let refused = |change: &dyn Fn(&mut Value)| {
        let mut text = fixture();
        change(&mut text["maps"][0]["layers"][0]["dataset"]["features"][0]);
        Project::from_json(&text.to_string()).unwrap_err()
    };
    let e = refused(&|f| f["z"] = json!([0.0, -12.5]));
    assert!(e.contains("feature 1") && e.contains("z or m"), "{e}");
    let e = refused(&|f| f["m"] = json!([0.0]));
    assert!(e.contains("feature 1"), "{e}");
    let e = refused(&|f| f["geometry"] = Value::Null);
    assert!(e.contains("feature 1") && e.contains("no geometry"), "{e}");
    // A value that isn't a number or `null` is no height: refused where the file has it.
    let e = refused(&|f| f["z"] = json!(["a", 1.0, 2.0]));
    assert!(e.contains("invalid type") && e.contains("line"), "{e}");
}

/// What requires `feature-heights`: features saved with heights, in a layer, a table or a
/// layer's archive of edits. A window onto a source saves no rows, so it requires nothing.
#[test]
fn feature_heights_is_required_where_heights_are_saved() {
    let requires = |p: &Project| p.required_capabilities().contains(&"feature-heights");
    let tall = Project::from_json(FIXTURE).unwrap();
    let flat = |p: &mut Project| {
        let ds = &mut p.maps[0].layers[0].dataset;
        for row in 0..ds.features.len() {
            let geometry = ds.features.geometry(row).map(Cow::into_owned);
            ds.features.set_geometry(row, geometry, &mut rustgis_data::ZmDrops::default());
        }
    };

    let mut p = tall.clone();
    p.maps[0].layers[0].dataset.windowed = true;
    assert!(!requires(&p));
    let saved = serde_json::to_value(&p).unwrap();
    assert_eq!(features(&saved), &json!([]));

    // Only the archive has them: the feature as it was before an edit.
    let mut p = tall.clone();
    let before = p.maps[0].layers[0].dataset.features.row(0).map(|row| row.to_feature());
    flat(&mut p);
    assert!(!requires(&p));
    p.maps[0].layers[0].design.archive = Some(vec![rustgis_map::design::ArchiveEntry { time: 0.0, id: 1, before, after: None }]);
    assert!(requires(&p));
    let saved = serde_json::to_value(&p).unwrap();
    let entry = &saved["maps"][0]["layers"][0]["design"]["archive"][0]["before"];
    assert_eq!((&entry["z"], &entry["m"]), (&json!([0.0, -12.5, -40.0]), &json!([0.0, 12.5, null])));
    let again = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(again.maps[0].layers[0].design.archive, p.maps[0].layers[0].design.archive);

    // A layer file and a map file of the layer require it too.
    for bytes in
        [crate::project::layer_file_bytes(&tall.maps[0].layers[0]).unwrap(), crate::project::map_file_bytes(&tall.maps[0]).unwrap()]
    {
        let file: Value = serde_json::from_slice(&bytes).unwrap();
        assert!(file["requires"].as_array().unwrap().contains(&json!("feature-heights")), "{}", file["requires"]);
    }
}

/// A mobile map package simplifies geometry, and the vertices it keeps keep their heights and
/// measures, 0 and a missing one among them, whatever system the layer is held in.
#[test]
#[cfg(not(target_arch = "wasm32"))]
fn a_mobile_map_package_keeps_the_heights_of_the_vertices_it_keeps() {
    use rustgis_data::raster::Crs;
    use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops};
    // The second vertex of the first line is on the way to the third, and is left out.
    let lines = [
        ([(1.0, 1.0), (1.5, 1.0), (2.0, 1.0), (2.0, 2.0)], Some(([0.0, 5.0, -12.5, 7.0], [0.0, 1.0, f64::NAN, 3.0]))),
        ([(3.0, 1.0), (3.5, 1.0), (4.0, 1.0), (4.0, 2.0)], None),
    ];
    let path = std::env::temp_dir().join(format!("rustgis-mobile-heights-{}.rgismpk", std::process::id()));
    for crs in [Crs::LonLat, Crs::Epsg(3857)] {
        let mut ds = Dataset::new("bores", GeometryType::Polyline, Vec::new());
        ds.held_in = crs;
        let to = Crs::LonLat.to(crs).unwrap();
        for (at, zm) in lines {
            let line = Geometry::Line(vec![at.iter().map(|(x, y)| to.point(Coord::new(*x, *y)).unwrap()).collect()]);
            ds.push(Some(line.clone()), Vec::new());
            if let Some((z, m)) = zm {
                let zm = Zm::new(Some(z.to_vec()), Some(m.to_vec())).unwrap();
                ds.features.set_shape(ds.features.len() - 1, Some(Shape::with_zm(line, zm).unwrap()), &mut ZmDrops::default());
            }
        }
        let mut s = crate::Session::new(Project::default());
        s.map_mut().add_dataset(ds);
        let mark = s.notice_mark();
        s.run("map.package", &json!({"path": path, "mobile": true, "tolerance": 0.001})).unwrap();
        assert!(s.notices_since(mark).iter().all(|n| n.loss().is_none()), "{crs:?}: {:?}", s.notices_since(mark));
        let entries = rustgis_data::zip::read_matching(&std::fs::read(&path).unwrap(), |n| n.ends_with(".rgismap")).unwrap();
        let file: Value = serde_json::from_slice(&entries[0].1).unwrap();
        assert!(file["requires"].as_array().unwrap().contains(&json!("feature-heights")), "{}", file["requires"]);
        let rows = &file["layers"][0]["dataset"]["features"];
        assert_eq!((&rows[0]["z"], &rows[0]["m"]), (&json!([0.0, -12.5, 7.0]), &json!([0.0, null, 3.0])), "{crs:?}");
        assert!(rows[1].get("z").is_none() && rows[1].get("m").is_none(), "{crs:?}: {}", rows[1]);
        crate::Session::new(Project::default()).run("map.import", &json!({"path": path})).unwrap();
    }
    let _ = std::fs::remove_file(path);
}

/// A layer's description says how many of its features have heights and measures; one with neither
/// says so too.
#[test]
fn the_project_listing_says_which_layers_have_heights_and_measures() {
    let held = |project: Project| {
        let out = crate::Session::new(project).run("info.project", &json!({})).unwrap();
        let layer = &out["layers"][0];
        (layer["heights"].clone(), layer["measures"].clone())
    };
    assert_eq!(held(Project::from_json(FIXTURE).unwrap()), (json!("some"), json!("some")));
    let mut flat = Project::from_json(FIXTURE).unwrap();
    let rows = &mut flat.maps[0].layers[0].dataset.features;
    for row in 0..rows.len() {
        let geometry = rows.row(row).and_then(|r| r.geometry()).map(|g| g.into_owned());
        rows.set_geometry(row, geometry, &mut Default::default());
    }
    assert_eq!(held(flat), (json!("none"), json!("none")));
}
