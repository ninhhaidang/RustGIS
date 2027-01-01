//! `layer.styleRoads`: roads drawn by their type (#6288).

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Cell};
use rustgis_geom::Coord;
use rustgis_map::Renderer;
use rustgis_map::symbology::LineStroke;

/// A layer with a line for each value of `field`, one above another.
fn roads(field: &str, values: &[&str]) -> Session {
    let mut ds =
        Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text), Field::new(field, FieldType::Text)]);
    for (i, v) in values.iter().enumerate() {
        let y = i as f64 / 100.0;
        ds.push(
            Some(Geometry::Line(vec![vec![Coord::new(0.0, y), Coord::new(1.0, y)]])),
            vec![Cell::Text("A".into()), Cell::Text((*v).into())],
        );
    }
    let mut s = Session::new(Project::default());
    let id = s.map_mut().add_dataset(ds);
    s.active_layer = Some(id);
    s
}

fn layer(s: &Session) -> &rustgis_map::Layer {
    s.map().layer_by_name("roads").unwrap()
}

fn offered(l: &rustgis_map::Layer) -> bool {
    crate::cmd::roads::has_road_types(l).unwrap()
}

/// Class values with their legend label, in the order listed.
fn labels(s: &Session) -> Vec<(String, String)> {
    let Renderer::Unique { classes, class_labels, .. } = &layer(s).renderer else { panic!("not Unique Values") };
    classes.iter().map(|(v, _)| (v.clone(), class_labels.get(v).cloned().unwrap_or_default())).collect()
}

fn strokes(s: &Session, value: &str) -> Vec<LineStroke> {
    let Renderer::Unique { class_strokes, .. } = &layer(s).renderer else { panic!("not Unique Values") };
    class_strokes.get(value).cloned().unwrap_or_default()
}

/// The level the top stroke of a value draws at.
fn level(s: &Session, value: &str) -> u8 {
    strokes(s, value).last().and_then(|st| st.level).unwrap()
}

#[test]
fn each_road_type_gets_its_class_and_an_unknown_one_is_named() {
    let mut s = roads("highway", &["residential", "motorway_link", "path", "motorway", "raceway"]);
    let mark = s.notice_mark();
    let out = s.run("layer.styleRoads", &json!({})).unwrap();
    assert_eq!(
        out,
        json!({
            "field": "highway",
            "palette": "classic",
            "classes": [
                {"label": "Motorway", "values": ["motorway", "motorway_link"]},
                {"label": "Local street", "values": ["residential"]},
                {"label": "Path", "values": ["path"]},
            ],
            "other": ["raceway"],
            "otherCount": 1,
        })
    );
    let expected = [("motorway", "Motorway"), ("motorway_link", "Motorway"), ("residential", "Local street"), ("path", "Path")];
    assert_eq!(labels(&s), expected.map(|(v, l)| (v.to_string(), l.to_string())));
    let said = s.notices_since(mark);
    assert!(said.iter().any(|n| n.text.contains("'raceway'")), "{said:?}");
    // Nothing is said when it knows them all.
    let mut known = roads("highway", &["residential", "path"]);
    let mark = known.notice_mark();
    known.run("layer.styleRoads", &json!({})).unwrap();
    assert!(known.notices_since(mark).is_empty(), "{:?}", known.notices_since(mark));
    // The link shares its road's entry in the legend.
    let legend: Vec<String> = layer(&s).renderer.legend().into_iter().map(|e| e.label).collect();
    assert_eq!(legend.iter().filter(|l| *l == "Motorway").count(), 1, "{legend:?}");
}

#[test]
fn a_road_is_drawn_over_a_lesser_one_and_every_casing_under_all_lines() {
    let types =
        ["motorway", "trunk", "primary", "secondary", "tertiary", "residential", "service", "pedestrian", "cycleway", "path", "track"];
    let mut s = roads("highway", &types);
    s.run("layer.styleRoads", &json!({})).unwrap();
    assert!(layer(&s).stroke_levels);
    let levels: Vec<u8> = types.iter().map(|t| level(&s, t)).collect();
    assert!(levels.windows(2).all(|w| w[0] > w[1]), "{levels:?}");
    let Renderer::Unique { other_strokes, .. } = &layer(&s).renderer else { panic!() };
    assert!(levels.iter().all(|l| Some(*l) > other_strokes[0].level));
    for t in types {
        let st = strokes(&s, t);
        let cased = ["motorway", "trunk", "primary", "secondary", "tertiary"].contains(&t);
        assert_eq!(st.len(), if cased { 2 } else { 1 }, "{t}");
        if cased {
            assert_eq!(st[0].level, Some(0), "{t}");
            assert!(other_strokes[0].level > st[0].level, "{t}");
        }
        assert_eq!(st.last().unwrap().dash.is_some(), ["cycleway", "path", "track"].contains(&t), "{t}");
        // The class's own colour and width draw the line, so they can be edited there.
        assert_eq!((st.last().unwrap().color, st.last().unwrap().width), (None, None), "{t}");
    }
}

#[test]
fn the_style_is_offered_where_it_works() {
    let mut s = roads("highway", &["path", "A", "B"]);
    assert!(offered(layer(&s)));
    // Neither the menu nor the command counts what the definition query leaves out.
    s.run("layer.definitionQuery", &json!({"layer": "roads", "where": "highway <> 'path'"})).unwrap();
    assert!(!offered(layer(&s)));
    assert!(s.run("layer.styleRoads", &json!({})).is_err());
    // A road type counts wherever it is.
    let mut late = vec!["raceway"; 150];
    late.push("primary");
    assert!(offered(layer(&roads("highway", &late))));
    // Also the only one of 100,001, and where a query keeps nothing else.
    let mut one = vec!["raceway"; 100_001];
    one[1] = "primary";
    let mut s = roads("highway", &one);
    assert!(offered(layer(&s)));
    s.run("layer.definitionQuery", &json!({"layer": "roads", "where": "highway = 'primary'"})).unwrap();
    assert!(offered(layer(&s)));
    let none = roads("highway", &[]);
    assert!(!offered(layer(&none)));
}

#[test]
fn a_layer_read_in_place_says_what_was_not_looked_at() {
    // Read in place, with the first `read` of its features here.
    let said = |values: &[&str], read: usize| {
        let mut s = roads("class", values);
        let mut ds = layer(&s).dataset.clone();
        let path = std::env::temp_dir().join(format!("rustgis-6288-{}-{read}.shp", std::process::id()));
        rustgis_data::io::write_path(&ds, &path).unwrap();
        let handle = rustgis_data::source::open_path(&path, None).unwrap();
        let id = s.map_mut().add_streamed("streets", rustgis_map::source::SourceLayer::from_path(path.to_str().unwrap(), None, handle));
        for ext in ["shp", "shx", "dbf", "prj", "cpg"] {
            std::fs::remove_file(path.with_extension(ext)).ok();
        }
        if read < values.len() {
            ds = roads("class", &values[..read]).map().layer_by_name("roads").unwrap().dataset.clone();
        }
        s.map_mut().layer_mut(id).unwrap().dataset = ds;
        let mark = s.notice_mark();
        s.run("layer.styleRoads", &json!({"layer": id})).unwrap();
        s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>()
    };
    let nothing = said(&["A", "B"], 0);
    assert!(
        nothing.len() == 1 && nothing[0].contains("none of its features has been read yet") && nothing[0].contains("'class'"),
        "{nothing:?}"
    );
    let some = said(&["primary", "raceway"], 2);
    assert!(some.len() == 1 && some[0].contains("1 road type(s) it doesn't know among the features read for the view"), "{some:?}");
    assert!(said(&["primary", "path"], 2).is_empty());
}

#[test]
fn a_type_of_a_layer_read_in_place_has_its_class_however_a_later_view_writes_it() {
    let mut s = roads("class", &["Motorway", "primary"]);
    let path = std::env::temp_dir().join(format!("rustgis-6288-{}-written.geojson", std::process::id()));
    rustgis_data::io::write_path(&layer(&s).dataset, &path).unwrap();
    let handle = rustgis_data::source::open_path(&path, None).unwrap();
    let id = s.map_mut().add_streamed("streets", rustgis_map::source::SourceLayer::from_path(path.to_str().unwrap(), None, handle));
    std::fs::remove_file(path).ok();
    s.map_mut().layer_mut(id).unwrap().dataset = layer(&s).dataset.clone();
    let out = s.run("layer.styleRoads", &json!({"layer": id})).unwrap();
    assert_eq!(out["classes"][0], json!({"label": "Motorway", "values": ["Motorway", "motorway", "motorway_link"]}), "{out}");
    // One class, so one legend entry.
    assert_eq!(out["classes"].as_array().unwrap().iter().filter(|c| c["label"] == "Motorway").count(), 1, "{out}");
}

#[test]
fn however_many_values_there_are_only_some_are_kept() {
    // Eleven ways to write a motorway where ten are kept, and more unknown values than are counted.
    let mut values: Vec<String> = (0..11).map(|n| format!("{}motorway", " ".repeat(n))).collect();
    values.push(format!("{}motorway", " ".repeat(10)));
    values.extend((0..100).map(|n| format!("{}{n:03}", "x".repeat(100))));
    let run = |values: &[String]| {
        let mut s = roads("highway", &values.iter().map(String::as_str).collect::<Vec<_>>());
        let mark = s.notice_mark();
        let out = s.run("layer.styleRoads", &json!({})).unwrap();
        (out, s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>())
    };
    let (out, said) = run(&values);
    assert_eq!(out["classes"][0]["values"].as_array().unwrap().len(), 10, "{out}");
    assert_eq!((&out["otherCount"], out.get("otherCountIsLeast")), (&json!(100), None), "{out}");
    assert!(out["other"].as_array().unwrap().iter().all(|v| v.as_str().unwrap().chars().count() == 61), "{out}");
    assert!(said.iter().any(|t| t.contains("100 road type(s) it doesn't know are drawn as")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("2 feature(s) are drawn as") && t.contains("in more than 10 ways")), "{said:?}");
    // Values that are cut to the same name are named once and all counted.
    let alike: Vec<String> = std::iter::once("primary".to_string()).chain((0..20).map(|n| format!("{}{n:03}", "x".repeat(100)))).collect();
    let (_, said_alike) = run(&alike);
    assert!(said_alike.iter().any(|t| t.contains("20 road type(s)") && t.contains(" and 19 more")), "{said_alike:?}");
    values.push("another".into());
    let (out, said) = run(&values);
    assert_eq!((&out["otherCount"], &out["otherCountIsLeast"]), (&json!(100), &json!(true)), "{out}");
    assert!(said.iter().any(|t| t.contains("more than 100 road types it doesn't know")), "{said:?}");
}

#[test]
fn a_width_and_colour_by_other_means_give_way_to_the_road_types() {
    let mut s = roads("highway", &["motorway", "path"]);
    let id = layer(&s).id;
    s.map_mut().layer_mut(id).unwrap().size_by = Some(rustgis_map::symbol_by::SizeBy {
        field: "lanes".into(),
        min: 0.0,
        max: 8.0,
        min_size: 9.0,
        max_size: 12.0,
        scaling: rustgis_map::symbol_by::SizeScaling::Radius,
        legend_values: Vec::new(),
    });
    s.run("layer.symbolBy", &json!({"layer": id, "stroke": "'#00FF00'", "strokeWidth": "7 + 1"})).unwrap();
    let before = (layer(&s).size_by.clone(), layer(&s).symbol_by.clone());
    let (depth, mark) = (s.undo_depth(), s.notice_mark());
    s.run("layer.styleRoads", &json!({})).unwrap();
    let drawn = |s: &Session, row: usize| {
        let sym = layer(s).styler(None).symbol(row);
        (sym.stroke, sym.stroke_width)
    };
    let classic = rustgis_map::Rgba::rgb;
    assert_eq!(drawn(&s, 0), (classic(0xD6, 0x54, 0x4B), 4.2));
    assert_eq!(drawn(&s, 1), (classic(0x8B, 0x69, 0x4C), 0.9));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(
        said.len() == 1 && ["'lanes'", "'#00FF00'", "7 + 1", "Undo brings it back"].iter().all(|part| said[0].contains(part)),
        "{said:?}"
    );
    assert_eq!(s.undo_depth(), depth + 1);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!((layer(&s).size_by.clone(), layer(&s).symbol_by.clone()), before);
    assert_eq!(drawn(&s, 0), (classic(0, 0xFF, 0), 8.0));
}

/// The desktop reads the types on a thread of its own, which Cancel stops, and lands them only on
/// the features they were read from.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_large_layer_is_read_off_the_window_thread_and_a_cancelled_read_changes_nothing() {
    use crate::cmd::reads::{read_ahead, read_land};
    use rustgis_analysis::control::Control;
    let mut s = roads("highway", &["primary", "path"].repeat(10_000));
    s.statistics_need_read_ahead(true);
    let state = |s: &Session| (layer(s).renderer.clone(), layer(s).stroke_levels, s.undo_depth());
    let before = state(&s);
    let p = json!({"layer": "roads"});
    let e = s.run("layer.styleRoads", &p).unwrap_err();
    assert!(e.contains("background read queue"), "{e}");
    // Stopped some way into the features.
    let control = Control::cancelled_at_look(12);
    let read = read_ahead(&mut s, "layer.styleRoads", &p).unwrap();
    assert!(read.reads());
    let landed = read.run(&control).and_then(|read| read_land(&mut s, read));
    assert!(landed.is_err() && control.looked() >= 12, "{landed:?}");
    let (done, all) = control.progress().unwrap();
    assert!(all == 20_000 && (1..all).contains(&done), "{done} of {all}");
    assert_eq!(state(&s), before);
    // Changed while it was read.
    let read = read_ahead(&mut s, "layer.styleRoads", &p).unwrap().run(&Control::new()).unwrap();
    let id = layer(&s).id;
    s.map_mut().layer_mut(id).unwrap().dataset.features.set_value(0, 1, Cell::Text("track".into()));
    let e = read_land(&mut s, read).unwrap_err();
    assert!(e.contains("the layer changed"), "{e}");
    assert_eq!(state(&s), before);
    let read = read_ahead(&mut s, "layer.styleRoads", &p).unwrap().run(&Control::new()).unwrap();
    assert_eq!(read_land(&mut s, read).unwrap()["classes"].as_array().unwrap().len(), 3);
    assert_eq!(s.undo_depth(), before.2 + 1);
}

/// A script's line reads the types with the script, off the window's thread.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_script_reads_the_types_off_the_window_thread() {
    use crate::cmd::reads::{read_ahead, read_land};
    use rustgis_analysis::control::Control;
    let mut s = roads("highway", &["primary", "path", "raceway"]);
    s.statistics_need_read_ahead(true);
    let (id, before) = (layer(&s).id, serde_json::to_string(&layer(&s).renderer).unwrap());
    let p =
        json!({"script": format!("layer.styleRoads {{\"layer\": {id}}}\nlayer.styleRoads {{\"layer\": {id}, \"palette\": \"night\"}}")});
    let read = read_ahead(&mut s, "script.run", &p).unwrap().run(&Control::cancelled_once_started());
    assert!(read.and_then(|read| read_land(&mut s, read)).is_err());
    assert_eq!((serde_json::to_string(&layer(&s).renderer).unwrap(), s.undo_depth()), (before.clone(), 0));
    let read = read_ahead(&mut s, "script.run", &p).unwrap().run(&Control::new()).unwrap();
    assert_eq!(serde_json::to_string(&layer(&s).renderer).unwrap(), before);
    let ran = read_land(&mut s, read).unwrap();
    assert_eq!((&ran["ran"][1]["result"]["palette"], &ran["ran"][1]["result"]["otherCount"]), (&json!("night"), &json!(1)), "{ran}");
    assert_eq!((labels(&s).len(), s.undo_depth()), (2, 1));
}

#[test]
fn a_layer_without_road_types_is_refused_and_left_as_it_was() {
    let mut s = roads("kind", &["motorway"]);
    let before = (serde_json::to_string(&s.project).unwrap(), s.undo_depth());
    let e = s.run("layer.styleRoads", &json!({})).unwrap_err();
    assert!(e.contains("highway, class, fclass"), "{e}");
    let e = s.run("layer.styleRoads", &json!({"field": "nowhere"})).unwrap_err();
    assert!(e.contains("no field named 'nowhere'"), "{e}");
    let e = s.run("layer.styleRoads", &json!({"field": "name"})).unwrap_err();
    assert!(e.contains("'name'"), "{e}");
    let e = s.run("layer.styleRoads", &json!({"field": "kind", "palette": "neon"})).unwrap_err();
    assert!(e.contains("classic, quiet, night"), "{e}");
    assert_eq!((serde_json::to_string(&s.project).unwrap(), s.undo_depth()), before);
    // A field of that name with something else in it isn't one of road types.
    let mut s = roads("class", &["A", "B"]);
    assert!(s.run("layer.styleRoads", &json!({})).is_err());
    assert!(!offered(layer(&s)));
    assert!(offered(layer(&roads("class", &["A", "primary"]))));
    let mut ds = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("highway", FieldType::Text)]);
    let c = Coord::new;
    ds.push(
        Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]]])),
        vec![Cell::Text("pedestrian".into())],
    );
    let mut s = Session::new(Project::default());
    s.map_mut().add_dataset(ds);
    let e = s.run("layer.styleRoads", &json!({"layer": "areas"})).unwrap_err();
    assert!(e.contains("line layers"), "{e}");
}

#[test]
fn a_field_named_by_hand_works_like_highway() {
    let values = ["motorway", "residential", "track"];
    let (mut osm, mut own) = (roads("highway", &values), roads("kind", &values));
    osm.run("layer.styleRoads", &json!({})).unwrap();
    assert_eq!(own.run("layer.styleRoads", &json!({"field": "KIND"})).unwrap()["field"], "kind");
    assert_eq!(labels(&own), labels(&osm));
    assert!(values.iter().all(|v| strokes(&own, v) == strokes(&osm, v)));
    // Overture Maps' field and Geofabrik's are found too, and other spellings are read.
    for field in ["class", "fclass"] {
        let mut s = roads(field, &["Living Street", "primary"]);
        let out = s.run("layer.styleRoads", &json!({})).unwrap();
        assert_eq!(out["classes"][1], json!({"label": "Local street", "values": ["Living Street"]}), "{out}");
    }
}

#[test]
fn the_palettes_change_only_the_colours() {
    let values = ["motorway", "residential"];
    let drawn = |palette: &str| {
        let mut s = roads("highway", &values);
        assert_eq!(s.run("layer.styleRoads", &json!({"palette": palette})).unwrap()["palette"], palette);
        let Renderer::Unique { classes, .. } = layer(&s).renderer.clone() else { panic!() };
        (classes.iter().map(|c| c.1.stroke).collect::<Vec<_>>(), classes.iter().map(|c| c.1.stroke_width).collect::<Vec<_>>())
    };
    let (classic, quiet, night) = (drawn("classic"), drawn("quiet"), drawn("night"));
    assert!(classic.0 != quiet.0 && quiet.0 != night.0 && classic.0 != night.0);
    assert!(classic.1 == quiet.1 && quiet.1 == night.1);
    assert!(quiet.0.iter().all(|c| c.r().abs_diff(c.b()) < 12), "{:?}", quiet.0);
}

#[test]
fn styling_is_one_undo_step_and_is_saved_with_the_project() {
    let mut s = roads("highway", &["motorway", "residential", "raceway"]);
    let (before, depth) = (layer(&s).renderer.clone(), s.undo_depth());
    s.run("layer.styleRoads", &json!({"palette": "night"})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    let styled = (layer(&s).renderer.clone(), layer(&s).stroke_levels);
    let saved: Project = serde_json::from_str(&serde_json::to_string(&s.project).unwrap()).unwrap();
    let opened = saved.map().layer_by_name("roads").unwrap();
    assert_eq!((opened.renderer.clone(), opened.stroke_levels), styled);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!((layer(&s).renderer.clone(), layer(&s).stroke_levels), (before, false));
}
