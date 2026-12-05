//! A halo behind a layout text's letters (#3690).

use super::*;

/// A map layout with a text of its own; the text's element id.
fn texted(params: Value) -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let mut p = params;
    p["kind"] = json!("text");
    p["text"] = json!("First line\nSecond line");
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored text `id`'s halo, as the project saves it.
fn halo(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Text"]["halo"].clone()
}

fn colour(r: u8, g: u8, b: u8) -> Value {
    serde_json::to_value(rustgis_map::Rgba::rgb(r, g, b)).unwrap()
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Whether the project, as saved, requires the text's halo capability.
fn requires_halo(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-halo")))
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
fn a_text_without_a_halo_saves_none() {
    for params in [json!({}), json!({"halo": false}), json!({"haloColor": null}), json!({"haloColor": ""}), json!({"haloWidth": null})] {
        let (s, id) = texted(params.clone());
        assert_eq!(halo(&s, id), Value::Null, "{params}");
        assert!(!requires_halo(&s), "{params}");
    }
}

#[test]
fn a_halo_turned_on_is_automatic_and_a_point_wide() {
    let (mut s, id) = texted(json!({}));
    let plain = svg(&mut s);
    update(&mut s, id, json!({"halo": true})).unwrap();
    assert_eq!(halo(&s, id), json!({"on": true, "width": 1.0}));
    assert!(requires_halo(&s));
    assert_ne!(svg(&mut s), plain, "the halo is drawn");
    update(&mut s, id, json!({"haloColor": "#ff00ff"})).unwrap();
    let drawn = svg(&mut s);
    let copy = drawn.find(r##"stroke="#ff00ff""##).expect("a stroked copy of the text");
    let text = drawn.rfind(">Second line<").unwrap();
    assert!(copy < text, "the copy goes under the text");
    assert_eq!(drawn.matches(">First line<").count(), 2, "the text stays live over its copy");
    assert!(!plain.to_lowercase().contains(r##"stroke="#ff00ff""##));
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(halo(&s, id), Value::Null, "each change one step");
    assert_eq!(svg(&mut s), plain);
}

#[test]
fn a_halos_colour_and_width_are_taken_as_a_labels_are() {
    let (mut s, id) = texted(json!({"halo": true, "haloColor": "#ff0000", "haloWidth": 3}));
    assert_eq!(halo(&s, id), json!({"on": true, "color": colour(255, 0, 0), "width": 3.0}));
    for automatic in [json!(""), Value::Null] {
        update(&mut s, id, json!({"haloColor": "#ff0000"})).unwrap();
        update(&mut s, id, json!({"haloColor": automatic})).unwrap();
        assert_eq!(halo(&s, id), json!({"on": true, "width": 3.0}), "{automatic}");
    }
    for (given, kept) in [(json!(50), 10.0), (json!(-3), 0.0), (json!(0), 0.0), (Value::Null, 1.0)] {
        update(&mut s, id, json!({"haloWidth": given})).unwrap();
        assert_eq!(halo(&s, id)["width"], json!(kept), "{given}");
    }
}

#[test]
fn a_halo_turned_off_keeps_its_colour_and_width() {
    let (mut s, id) = texted(json!({}));
    let plain = svg(&mut s);
    update(&mut s, id, json!({"halo": true, "haloColor": "#ff0000", "haloWidth": 3})).unwrap();
    update(&mut s, id, json!({"halo": false})).unwrap();
    assert_eq!(halo(&s, id), json!({"on": false, "color": colour(255, 0, 0), "width": 3.0}));
    assert!(!requires_halo(&s));
    assert_eq!(svg(&mut s), plain);
    update(&mut s, id, json!({"halo": true})).unwrap();
    assert_eq!(halo(&s, id), json!({"on": true, "color": colour(255, 0, 0), "width": 3.0}));
}

#[test]
fn a_halo_with_no_width_or_no_ink_draws_nothing() {
    let (mut s, id) = texted(json!({}));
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
    update(&mut s, id, json!({"halo": true, "haloColor": null})).unwrap();
    assert_eq!(svg(&mut s), clear);
}

#[test]
fn a_halo_goes_through_a_save() {
    let (mut s, id) = texted(json!({}));
    let plain = svg(&mut s);
    update(&mut s, id, json!({"halo": true, "haloColor": "#00ff00"})).unwrap();
    assert_ne!(svg(&mut s), plain);
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
}

#[test]
fn a_damaged_halo_still_opens() {
    let (s, id) = texted(json!({"halo": true}));
    let saved = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let at = s.project.layouts[0].elements.iter().position(|e| u64::from(e.id) == id).unwrap();
    for (damaged, kept) in [
        (json!(5), Value::Null),
        (json!("on"), Value::Null),
        (json!({"on": "yes"}), Value::Null),
        (json!({"on": true, "color": 4, "width": "wide"}), json!({"on": true, "width": 1.0})),
        (json!({"on": true, "width": 900}), json!({"on": true, "width": 10.0})),
    ] {
        let mut l = saved.clone();
        l["elements"][at]["kind"]["Text"]["halo"] = damaged.clone();
        let mut l: rustgis_map::layout::Layout = serde_json::from_value(l).unwrap();
        // As a load does, which also clears the damage it counts.
        l.clamp();
        let k = serde_json::to_value(&l.elements[at].kind).unwrap();
        assert_eq!(k["Text"]["halo"], kept, "{damaged}");
    }
}

#[test]
fn a_bad_halo_is_refused() {
    let (mut s, id) = texted(json!({}));
    for (bad, said) in [
        (json!({"halo": "yes"}), "halo is true or false"),
        (json!({"haloColor": "rojo"}), "haloColor must be #RRGGBB or #RRGGBBAA"),
        (json!({"haloColor": 3}), "haloColor must be #RRGGBB or #RRGGBBAA"),
        (json!({"haloWidth": "x"}), "haloWidth must be a number of points, or null"),
    ] {
        let mut add = bad.clone();
        add["kind"] = json!("text");
        refused(&mut s, "layout.addElement", add, said);
        let mut change = bad;
        change["element"] = json!(id);
        refused(&mut s, "layout.update", change, said);
    }
}

#[test]
fn other_elements_take_no_halo() {
    let (mut s, _) = texted(json!({}));
    for kind in ["rectangle", "ellipse"] {
        let id = s.run("layout.addElement", &json!({"kind": kind})).unwrap()["element"].clone();
        for key in [("halo", json!(true)), ("haloColor", json!("#ffffff")), ("haloWidth", json!(2))] {
            let mut change = json!({"element": id});
            change[key.0] = key.1.clone();
            refused(&mut s, "layout.update", change, "only texts, scale bars, north arrows, legends and grids take a halo");
            let mut add = json!({"kind": kind});
            add[key.0] = key.1;
            refused(&mut s, "layout.addElement", add, key.0);
        }
    }
}

#[test]
fn a_dynamic_text_takes_a_halo_too() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "dynamicText", "halo": true})).unwrap();
    assert!(requires_halo(&s));
}

#[test]
fn a_saved_command_that_gives_a_halo_requires_it() {
    for (params, required) in [
        (json!({"kind": "text", "halo": true}), true),
        (json!({"kind": "text", "haloColor": "#ffffff"}), false),
        (json!({"kind": "text", "haloWidth": 3}), false),
        (json!({"kind": "text", "halo": false, "haloColor": null}), false),
        (json!({"kind": "text"}), false),
    ] {
        let mut document = serde_json::to_value(Project::default()).unwrap();
        document["tasks"] = json!([{"name": "Task", "steps": [{"title": "Text", "command": "layout.addElement", "params": params}]}]);
        let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
        let has = saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-halo")));
        assert_eq!(has, required, "{params}");
    }
}

#[test]
fn a_publications_texts_take_no_halo() {
    let mut s = world();
    s.run("layout.publication", &json!({"title": "A title", "source": "A source"})).unwrap();
    let texts: Vec<Value> = s.project.layouts[0]
        .elements
        .iter()
        .map(|e| serde_json::to_value(&e.kind).unwrap()["Text"].clone())
        .filter(|a| !a.is_null())
        .collect();
    assert!(!texts.is_empty());
    assert!(texts.iter().all(|a| a.get("halo").is_none()), "{texts:?}");
    assert!(!requires_halo(&s));
}
