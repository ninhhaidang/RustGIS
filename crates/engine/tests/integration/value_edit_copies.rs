//! Undo and Redo of an edit that changed only values keep what drawing made of the layer's
//! geometry (projected and simplified copies), and still draw the values as they are; an edit to
//! a shape, to which rows there are or to the coordinate system makes it again.
use super::common::new_session;
use data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
use rustgis_data as data;
use rustgis_engine::{Project, Session, render};
use serde_json::json;

/// Four squares in longitude/latitude, each with a kind and a name, classed and labelled by kind,
/// drawn once on the default (Web Mercator) map.
fn squares() -> Session {
    let mut s = new_session(Project::default());
    s.map_mut().layers.clear();
    let fields = vec![Field::new("kind", FieldType::Text), Field::new("name", FieldType::Text)];
    let mut ds = Dataset::new("Squares", GeometryType::Polygon, fields);
    for (i, kind) in ["a", "b", "a", "b"].into_iter().enumerate() {
        let x = i as f64 * 2.0;
        let ring = vec![
            data::Coord::new(x, 0.0),
            data::Coord::new(x + 1.5, 0.0),
            data::Coord::new(x + 1.5, 1.5),
            data::Coord::new(x, 1.5),
            data::Coord::new(x, 0.0),
        ];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text(kind.into()), Value::Text(format!("square {i}"))]);
    }
    s.map_mut().add_dataset(ds);
    s.run("edit.enable", &json!({"on": true})).unwrap();
    s.run("layer.symbology", &json!({"layer": "Squares", "type": "unique", "field": "kind"})).unwrap();
    s.run("labels.enable", &json!({"layer": "Squares", "on": true})).unwrap();
    s.run("labels.field", &json!({"layer": "Squares", "field": "kind"})).unwrap();
    s.run("map.goToXY", &json!({"lon": 3.5, "lat": 0.75, "scale": 5_000_000})).unwrap();
    picture(&mut s);
    s
}

/// The map as drawn now.
fn picture(s: &mut Session) -> Vec<u8> {
    let view = render::View { width: 320.0, height: 160.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    render::render(s.map_mut(), &view).unwrap().pixmap.data().to_vec()
}

fn layer(s: &Session) -> &rustgis_map::Layer {
    s.map().layers.iter().find(|l| l.name == "Squares").unwrap()
}

/// What drawing made of the geometry, and its revision, as the layer holds them now.
fn drawn(s: &Session) -> (rustgis_map::Layer, u64) {
    let l = layer(s).clone();
    assert!(matches!(l.projected_cache(), rustgis_map::Shapes::Copies(c) if c.len() == 4), "drawn on Web Mercator: a projected copy");
    let rev = l.geometry_rev;
    (l, rev)
}

/// An edit to one value, undone and redone: the projected copy and the geometry's revision are
/// kept throughout, and each picture shows the values of its step.
#[test]
fn undo_and_redo_of_a_value_edit_keep_the_drawn_geometry_and_show_the_values() {
    let mut s = squares();
    let before = picture(&mut s);
    let (kept, rev) = drawn(&s);
    s.run("edit.setValue", &json!({"layer": "Squares", "row": 0, "field": "kind", "value": "b"})).unwrap();
    let edited = picture(&mut s);
    assert_ne!(edited, before, "the class colour and label follow the value");
    for (step, want) in [("edit.undo", &before), ("edit.redo", &edited), ("edit.undo", &before), ("edit.redo", &edited)] {
        s.run(step, &json!({})).unwrap();
        assert_eq!(layer(&s).geometry_rev, rev, "{step}: the geometry is the same");
        assert!(layer(&s).projected_cache().same(kept.projected_cache()), "{step}: its projected copy is kept, not made again");
        assert_eq!(&picture(&mut s), want, "{step}: the picture shows the values of the step");
    }
}

/// Undo and Redo of an edit to a shape, to which rows there are, or to the coordinate system draw
/// each step as it is: Redo makes what drawing made of the geometry again. (Undo gives back the
/// geometry from before the edit, and may draw it from what was made of it then.)
#[test]
fn undo_and_redo_of_a_geometry_edit_draw_the_geometry_again() {
    // Each with what it needs first (Undo of a delete gives back the selection it deleted), and
    // the edit.
    let edits: [(&str, fn(&mut Session), fn(&mut Session)); 3] = [
        (
            "a shape",
            |_| {},
            |s| {
                let square = json!({"type": "Polygon", "coordinates": [[[0, 0], [0.5, 0], [0.5, 0.5], [0, 0.5], [0, 0]]]});
                s.run("edit.setGeometry", &json!({"layer": "Squares", "row": 0, "geometry": square})).unwrap();
            },
        ),
        (
            "the rows",
            |s| {
                s.run("select.rows", &json!({"layer": "Squares", "rows": [1], "mode": "new"})).unwrap();
            },
            |s| {
                s.run("edit.delete", &json!({})).unwrap();
            },
        ),
        (
            "the coordinate system",
            |_| {},
            |s| {
                s.run("layer.defineProjection", &json!({"layer": "Squares", "crs": "EPSG:3857"})).unwrap();
            },
        ),
    ];
    for (what, first, edit) in edits {
        let mut s = squares();
        first(&mut s);
        let before = picture(&mut s);
        let (kept, _) = drawn(&s);
        edit(&mut s);
        let edited = picture(&mut s);
        assert_ne!(edited, before, "{what}: the edit shows");
        for (step, want) in [("edit.undo", &before), ("edit.redo", &edited)] {
            s.run(step, &json!({})).unwrap();
            let got = picture(&mut s);
            if step == "edit.redo" {
                assert!(!layer(&s).projected_cache().same(kept.projected_cache()), "{what}: drawn again after Redo");
            }
            assert_eq!(&got, want, "{what}, {step}: the picture shows the step");
        }
    }
}

/// A definition query, undone and redone, still decides which features are drawn.
#[test]
fn undo_and_redo_of_a_definition_query_draw_the_features_it_leaves() {
    let mut s = squares();
    let before = picture(&mut s);
    s.run("layer.definitionQuery", &json!({"layer": "Squares", "where": "kind = 'a'"})).unwrap();
    let queried = picture(&mut s);
    assert_ne!(queried, before);
    for (step, want) in [("edit.undo", &before), ("edit.redo", &queried)] {
        s.run(step, &json!({})).unwrap();
        assert_eq!(&picture(&mut s), want, "{step}");
    }
}
