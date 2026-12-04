//! A halo behind a layout legend's texts (#3722).

use super::*;

/// A map layout with a legend of its own; the legend's element id.
fn keyed(params: Value) -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let mut p = params;
    p["kind"] = json!("legend");
    p["title"] = json!("Key");
    p["allClasses"] = json!(true);
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored legend `id`'s halo, as the project saves it.
fn halo(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Legend"]["halo"].clone()
}

fn colour(r: u8, g: u8, b: u8) -> Value {
    serde_json::to_value(rustgis_map::Rgba::rgb(r, g, b)).unwrap()
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Whether the project, as saved, requires the legend's halo capability.
fn requires_halo(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-halo")))
}

/// Runs `command` and expects it refused naming `said`, with nothing changed and no undo step.
fn refused(s: &mut Session, command: &str, params: Value, said: &str) {
    let before = serde_json::to_value(&s.project).unwrap();
    let undo = s.undo_label();
    let err = s.run(command, &params).expect_err(&params.to_string());
    assert!(err.contains(said), "{params}: {err}");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{params}");
    assert_eq!(s.undo_label(), undo, "{params}");
}

fn svg(s: &mut Session) -> String {
    rustgis_render::svg::layout_svg(&s.project.layouts[0], &mut s.project.maps, 72.0, &Default::default()).unwrap().0
}

#[test]
fn a_legend_without_a_halo_saves_none() {
    for params in [json!({}), json!({"halo": false}), json!({"haloColor": null}), json!({"haloColor": ""}), json!({"haloWidth": null})] {
        let (s, id) = keyed(params.clone());
        assert_eq!(halo(&s, id), Value::Null, "{params}");
        assert!(!requires_halo(&s), "{params}");
    }
}

#[test]
fn a_legends_halo_goes_on_and_off_each_one_undo_step() {
    let (mut s, id) = keyed(json!({}));
    let plain = svg(&mut s);
    update(&mut s, id, json!({"halo": true})).unwrap();
    assert_eq!(halo(&s, id), json!({"on": true, "width": 1.0}));
    assert!(requires_halo(&s));
    assert_ne!(svg(&mut s), plain, "the halo is drawn");
    update(&mut s, id, json!({"haloColor": "#ff00ff"})).unwrap();
    // The legend's letters are outlines in SVG: their halo is a stroked copy of them.
    let copy = r##"stroke="#ff00ff""##;
    assert!(!plain.contains(copy) && svg(&mut s).contains(copy));
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(halo(&s, id), Value::Null);
    assert_eq!(svg(&mut s), plain);
}

#[test]
fn a_legends_halo_takes_a_colour_and_width_and_keeps_them_off() {
    let (mut s, id) = keyed(json!({"halo": true, "haloColor": "#ff0000", "haloWidth": 3}));
    assert_eq!(halo(&s, id), json!({"on": true, "color": colour(255, 0, 0), "width": 3.0}));
    for (given, kept) in [(json!(25), 10.0), (json!(-3), 0.0), (Value::Null, 1.0)] {
        update(&mut s, id, json!({"haloWidth": given})).unwrap();
        assert_eq!(halo(&s, id)["width"], json!(kept), "{given}");
    }
    update(&mut s, id, json!({"haloColor": null})).unwrap();
    assert_eq!(halo(&s, id), json!({"on": true, "width": 1.0}));
    update(&mut s, id, json!({"haloColor": "#00ff00", "haloWidth": 2, "halo": false})).unwrap();
    assert_eq!(halo(&s, id), json!({"on": false, "color": colour(0, 255, 0), "width": 2.0}));
    assert!(!requires_halo(&s));
}

#[test]
fn a_legends_halo_with_no_width_or_no_ink_draws_nothing() {
    let (mut s, id) = keyed(json!({}));
    let plain = svg(&mut s);
    for none in [json!({"haloWidth": 0}), json!({"haloWidth": 2, "haloColor": "#ff000000"})] {
        let mut p = none.clone();
        p["halo"] = json!(true);
        update(&mut s, id, p).unwrap();
        assert_eq!(svg(&mut s), plain, "{none}");
    }
    // Nor behind clear text, which would show as a halo alone.
    update(&mut s, id, json!({"halo": false, "color": "#22222200"})).unwrap();
    let clear = svg(&mut s);
    update(&mut s, id, json!({"halo": true, "haloColor": null, "haloWidth": 2})).unwrap();
    assert_eq!(svg(&mut s), clear);
}

#[test]
fn a_legends_halo_goes_through_a_save_and_a_damaged_one_opens() {
    let (s, id) = keyed(json!({"halo": true, "haloColor": "#00ff00"}));
    let saved = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let back: rustgis_map::layout::Layout = serde_json::from_value(saved.clone()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
    let at = s.project.layouts[0].elements.iter().position(|e| u64::from(e.id) == id).unwrap();
    for (damaged, kept) in [
        (json!(5), Value::Null),
        (json!({"on": "yes"}), Value::Null),
        (json!({"on": true, "color": 4, "width": "wide"}), json!({"on": true, "width": 1.0})),
        (json!({"on": true, "width": 900}), json!({"on": true, "width": 10.0})),
    ] {
        let mut l = saved.clone();
        l["elements"][at]["kind"]["Legend"]["halo"] = damaged.clone();
        let mut l: rustgis_map::layout::Layout = serde_json::from_value(l).unwrap();
        // As a load does, which also clears the damage it counts.
        l.clamp();
        let k = serde_json::to_value(&l.elements[at].kind).unwrap();
        assert_eq!(k["Legend"]["halo"], kept, "{damaged}");
    }
}

#[test]
fn a_bad_legend_halo_is_refused() {
    let (mut s, id) = keyed(json!({}));
    for (bad, said) in [
        (json!({"halo": "yes"}), "halo is true or false"),
        (json!({"haloColor": "rojo"}), "haloColor must be #RRGGBB or #RRGGBBAA"),
        (json!({"haloWidth": "x"}), "haloWidth must be a number of points, or null"),
    ] {
        let mut add = bad.clone();
        add["kind"] = json!("legend");
        refused(&mut s, "layout.addElement", add, said);
        let mut change = bad;
        change["element"] = json!(id);
        refused(&mut s, "layout.update", change, said);
    }
}

#[test]
fn a_saved_command_that_gives_a_legend_halo_requires_it() {
    for (params, required) in [
        (json!({"kind": "legend", "halo": true}), true),
        (json!({"kind": "legend", "haloColor": "#ffffff"}), false),
        (json!({"kind": "legend", "halo": false}), false),
        (json!({"kind": "legend"}), false),
    ] {
        let mut document = serde_json::to_value(Project::default()).unwrap();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Legend", "command": "layout.addElement", "params": params}]}]);
        let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        let has = saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-halo")));
        assert_eq!(has, required, "{params}");
    }
}

#[test]
fn a_publications_legends_take_no_halo() {
    let mut s = world();
    s.run("layout.publication", &json!({"title": "A title"})).unwrap();
    let legends: Vec<Value> = s.project.layouts[0]
        .elements
        .iter()
        .map(|e| serde_json::to_value(&e.kind).unwrap()["Legend"].clone())
        .filter(|a| !a.is_null())
        .collect();
    assert!(legends.iter().all(|a| a.get("halo").is_none()), "{legends:?}");
    assert!(!requires_halo(&s));
}
