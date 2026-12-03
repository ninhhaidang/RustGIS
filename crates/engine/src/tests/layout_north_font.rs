//! A layout north arrow's font (#3467).

use super::*;

/// A map layout with a north arrow of its own; the arrow's element id.
fn arrowed(params: Value) -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let mut p = params;
    p["kind"] = json!("northArrow");
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored north arrow `id`, as the project saves it.
fn arrow(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["NorthArrow"].clone()
}

/// The font and its name as `arrow` saves them.
fn font(s: &Session, id: u64) -> (Value, Value) {
    let a = arrow(s, id);
    (a["font"].clone(), a["font_name"].clone())
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Whether the project, as saved, requires the north arrow's font capability.
fn requires_font(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-north-arrow-font")))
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
fn a_north_arrow_without_a_font_saves_none() {
    for params in [json!({}), json!({"font": null, "fallback": null}), json!({"font": "sans"}), json!({"font": "sans-serif"})] {
        let (s, id) = arrowed(params.clone());
        assert_eq!(font(&s, id), (Value::Null, Value::Null), "{params}");
        assert!(!requires_font(&s), "{params}");
    }
}

#[test]
fn a_north_arrow_takes_the_serif_and_draws_its_n_in_it() {
    let (mut s, id) = arrowed(json!({}));
    let plain = svg(&mut s);
    let out = update(&mut s, id, json!({"font": "serif"})).unwrap();
    assert_eq!(font(&s, id), (json!("Serif"), Value::Null));
    assert!(requires_font(&s));
    let serif = rustgis_render::fonts::serif_available();
    assert_eq!(out.get("warning").is_some(), !serif, "{out}");
    if serif {
        assert_ne!(svg(&mut s), plain, "the N is drawn in the serif");
    }
    // Another change keeps the font and says nothing of it.
    assert_eq!(update(&mut s, id, json!({"style": "star"})).unwrap(), Value::Null);
    assert_eq!(font(&s, id).0, json!("Serif"));
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(font(&s, id), (Value::Null, Value::Null), "one step each");
    assert_eq!(svg(&mut s), plain);
}

#[test]
fn a_family_not_installed_is_kept_drawn_in_its_fallback_and_said() {
    let (mut s, id) = arrowed(json!({"font": " No Such Family 3467 "}));
    assert_eq!(font(&s, id), (Value::Null, json!("No Such Family 3467")));
    assert!(requires_font(&s));
    let out = s.run("layout.addElement", &json!({"kind": "northArrow", "font": "No Such Family 3467"})).unwrap();
    assert!(out["warning"].as_str().is_some_and(|w| w.starts_with("No Such Family 3467 is not installed")), "{out}");
    let out = update(&mut s, id, json!({"fallback": "serif"})).unwrap();
    assert!(out["warning"].as_str().is_some_and(|w| w.starts_with("No Such Family 3467")), "{out}");
    assert_eq!(font(&s, id), (json!("Serif"), json!("No Such Family 3467")));
    // Through a save and back.
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
    // A generic family clears the name.
    update(&mut s, id, json!({"font": "sans"})).unwrap();
    assert_eq!(font(&s, id), (Value::Null, Value::Null));
}

#[test]
fn an_installed_family_is_kept_as_the_font_names_it() {
    let small = |f: &&rustgis_render::families::Family| {
        f.listed && f.faces.iter().all(|face| std::fs::metadata(&face.path).is_ok_and(|m| m.len() < 4 << 20))
    };
    let Some(f) = rustgis_render::families::installed().iter().find(small) else { return };
    let (s, id) = arrowed(json!({"font": f.name.to_uppercase()}));
    assert_eq!(font(&s, id).1, json!(f.name));
}

#[test]
fn a_bad_font_or_fallback_is_refused() {
    let (mut s, id) = arrowed(json!({}));
    let name = "font must be sans, serif or an installed font family's name";
    for (bad, said) in [
        (json!({"font": "  "}), name),
        (json!({"font": 2}), name),
        (json!({"font": ["serif"]}), name),
        (json!({"fallback": "serif"}), "fallback goes with a font family's name"),
        (json!({"font": "serif", "fallback": "sans"}), "fallback goes with a font family's name, not sans or serif"),
        (json!({"font": "Arial", "fallback": "mono"}), "fallback must be sans or serif"),
    ] {
        let mut add = bad.clone();
        add["kind"] = json!("northArrow");
        refused(&mut s, "layout.addElement", add, said);
        let mut change = bad;
        change["element"] = json!(id);
        refused(&mut s, "layout.update", change, said);
    }
}

#[test]
fn an_element_without_a_font_still_refuses_one() {
    let (mut s, _) = arrowed(json!({}));
    let said = "only text elements, north arrows, scale bars and legends take a font or a fallback";
    let shape = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].clone();
    refused(&mut s, "layout.update", json!({"element": shape, "font": "serif"}), said);
    refused(&mut s, "layout.addElement", json!({"kind": "rectangle", "font": "serif"}), said);
}
