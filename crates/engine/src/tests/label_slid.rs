//! Labels moved along their lines (#6173): converted by a script that changed the line (#6284), and right for the steps
//! after one undone or refused part way.

use super::*;

/// A script that slides a label, changes its line and converts the labels takes the annotation made ahead, with the
/// label where the same commands run one at a time put it: beside the line, on the side it was on the ground.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_converts_a_slid_label_whose_line_it_changed() {
    use rustgis_analysis::control::Control;
    use rustgis_data::raster::Crs::WebMercator;
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType};
    use rustgis_geom::Coord;
    let session = || {
        let mut s = Session::new(Project::default());
        let mut ds = Dataset::new("Roads", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
        for y in [45.0, 45.3] {
            let line = [10.0, 10.5, 11.0, 11.5].map(|x| Coord::new(x, y)).to_vec();
            ds.push(Some(Geometry::Line(vec![line])), vec![rustgis_data::Value::Int(1)]);
        }
        ds.hold_as(WebMercator, Some(WebMercator)).unwrap();
        crate::cmd::layer::add_dataset(&mut s, ds);
        s.run("labels.by", &json!({"layer": "Roads", "text": "n"})).unwrap();
        s.run("labels.placement", &json!({"layer": "Roads", "position": "curved", "lineOffset": 8})).unwrap();
        s.run("map.zoomFull", &json!({})).unwrap();
        s
    };
    let made = |s: &Session| {
        let ds = &s.map().layer_by_name("Roads Annotation").unwrap().dataset;
        ds.features.to_rows().iter().map(|row| format!("{row:?}")).collect::<Vec<_>>()
    };
    let slide = |side: &str| vec![("labels.move", json!({"layer": "Roads", "row": 0, "along": 0.25, "side": side}))];
    let flip = vec![("select.rows", json!({"layer": "Roads", "rows": [0]})), ("edit.flip", json!({}))];
    let geometry = vec![("gp.run", json!({"tool": "calculateGeometry", "params": {"input": "Roads"}}))];
    for side in ["left", "right"] {
        let mut unchanged = Vec::new();
        for (what, changes) in [
            ("nothing", vec![]),
            ("a flip", flip.clone()),
            ("its fields", geometry.clone()),
            ("both", [flip.clone(), geometry.clone()].concat()),
        ] {
            let lines = [slide(side), changes, vec![("labels.convert", json!({"layer": "Roads"}))]].concat();
            let mut apart = session();
            for (id, p) in &lines {
                apart.run(id, p).unwrap_or_else(|e| panic!("{what}, {side}, {id}: {e}"));
            }
            let mut s = session();
            let script: String = lines.iter().map(|(id, p)| format!("{id} {p}\n")).collect();
            let read = crate::cmd::reads::read_ahead(&mut s, "script.run", &json!({"script": script})).unwrap();
            let read = std::thread::spawn(move || read.run(&Control::new())).join().unwrap().unwrap();
            crate::cmd::reads::read_land(&mut s, read).unwrap_or_else(|e| panic!("{what}, {side}: {e}"));
            assert_eq!(made(&s), made(&apart), "{what}, {side}");
            let place = |s: &Session| s.map().layer_by_name("Roads").unwrap().labels.default.moved.clone();
            assert_eq!(place(&s), place(&apart), "{what}, {side}");
            // Where the label is on the ground: the annotation's point, whatever was done to the line.
            let l = s.map().layer_by_name("Roads Annotation").unwrap();
            let point = match l.dataset.features.geometry(0).as_deref() {
                Some(Geometry::Point(c)) => *c,
                other => panic!("{other:?}"),
            };
            unchanged.push((what, point));
        }
        let (_, first) = unchanged[0];
        assert!(first.x > 1e6, "held in metres, as its layer is: {first:?}");
        for (what, point) in &unchanged {
            assert!((point.x - first.x).hypot(point.y - first.y) < 1.0, "{side}, {what}: {point:?}, not {first:?}");
        }
    }
}

/// A step undone inside a command, which goes on, leaves the labels moved along lines compared with the lines
/// as that put them back.
#[test]
fn a_step_undone_leaves_slid_labels_compared_with_what_it_put_back() {
    let mut s = Session::new(Project::default());
    s.run("layer.template", &json!({"template": "lines", "name": "Trails"})).unwrap();
    let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
    s.run("edit.addFeature", &json!({"layer": "Trails", "geometry": line})).unwrap();
    s.run("labels.placement", &json!({"layer": "Trails", "position": "curved"})).unwrap();
    s.run("labels.move", &json!({"layer": "Trails", "row": 0, "along": 0.25, "side": "left"})).unwrap();
    s.run("select.rows", &json!({"layer": "Trails", "rows": [0]})).unwrap();
    let side = |s: &Session| json!(s.map().layer_by_name("Trails").unwrap().labels.default.moved[0].line)["side"].clone();
    s.guarded("Test", true, |s| {
        s.run("edit.flip", &json!({}))?;
        assert_eq!(side(s), "right");
        let undone = s.savepoint("Undone", |s| {
            s.run("edit.flip", &json!({}))?;
            assert_eq!(side(s), "left");
            Err("undone".into())
        });
        assert!(undone.is_err());
        assert_eq!(side(s), "right");
        s.run("edit.flip", &json!({}))
    })
    .unwrap();
    assert_eq!(side(&s), "left");
    assert!(s.slid_layers.is_empty(), "let go of once done");
}

/// An edit that a later layer refuses, as a plugin's step, leaves the layers it had written, and their labels
/// right for the steps after it: half a turn puts a straight line on itself, run the other way, and isn't taken
/// for a flip; a flip is one, for a label then moved without saying its side.
#[test]
fn an_edit_refused_part_way_leaves_slid_labels_right_for_the_next_step() {
    for (id, params, side) in [("edit.rotate", json!({"angle": 180}), "left"), ("edit.flip", json!({}), "right")] {
        let mut s = Session::new(Project::default());
        let line = json!({"type": "LineString", "coordinates": [[0, 0], [10, 0]]});
        for name in ["One", "Two"] {
            s.run("layer.template", &json!({"template": "lines", "name": name})).unwrap();
            s.run("edit.addFeature", &json!({"layer": name, "geometry": line})).unwrap();
        }
        let names: Vec<String> = s.map().layers.iter().filter(|l| !l.is_raster()).map(|l| l.name.clone()).collect();
        let [written, refused] = names.as_slice() else { panic!("{names:?}") };
        s.run("labels.placement", &json!({"layer": written, "position": "curved"})).unwrap();
        s.run("labels.move", &json!({"layer": written, "row": 0, "along": 0.25, "side": "left"})).unwrap();
        s.run("data.attributeRule", &json!({"layer": refused, "name": "short", "kind": "constraint", "expression": "$length < 1"}))
            .unwrap();
        for name in &names {
            s.run("select.rows", &json!({"layer": name, "rows": [0], "mode": "add"})).unwrap();
        }
        let shape = |s: &Session| s.map().layer_by_name(written).unwrap().dataset.features.geometry(0).map(std::borrow::Cow::into_owned);
        let now = |s: &Session| json!(s.map().layer_by_name(written).unwrap().labels.default.moved[0].line)["side"].clone();
        let before = shape(&s);
        s.guarded("Test", true, |s| {
            let op = s.authorize(id, &params).unwrap();
            let err = s.invoke(op, crate::policy::Txn::Shared).unwrap_err();
            assert!(err.contains("short"), "{err}");
            assert_eq!(now(s), side, "{id}, as the next step finds it");
            let op = s.authorize("labels.move", &json!({"layer": written, "row": 0, "along": 0.4})).unwrap();
            s.invoke(op, crate::policy::Txn::Shared)
        })
        .unwrap();
        assert_ne!(shape(&s), before, "the step keeps its write");
        assert_eq!(now(&s), side, "{id}");
    }
}
