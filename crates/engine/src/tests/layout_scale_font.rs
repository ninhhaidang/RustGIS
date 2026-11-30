//! A layout scale bar's font (#3468).

use super::*;

/// A map layout with a scale bar of its own; the bar's element id.
fn barred(params: Value) -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let mut p = params;
    p["kind"] = json!("scaleBar");
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored scale bar `id`, as the project saves it.
fn bar(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["ScaleBar"].clone()
}

/// The font and its name as `bar` saves them.
fn font(s: &Session, id: u64) -> (Value, Value) {
    let b = bar(s, id);
    (b["font"].clone(), b["font_name"].clone())
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Whether the project, as saved, requires the scale bar's font capability.
fn requires_font(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-scale-bar-font")))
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
fn a_scale_bar_without_a_font_saves_none() {
    for params in [json!({}), json!({"font": null, "fallback": null}), json!({"font": "sans"}), json!({"font": "sans-serif"})] {
        let (s, id) = barred(params.clone());
        assert_eq!(font(&s, id), (Value::Null, Value::Null), "{params}");
        assert!(!requires_font(&s), "{params}");
    }
}

#[test]
fn a_scale_bar_takes_the_serif_and_draws_its_labels_in_it() {
    let (mut s, id) = barred(json!({}));
    let plain = svg(&mut s);
    let out = update(&mut s, id, json!({"font": "serif"})).unwrap();
    assert_eq!(font(&s, id), (json!("Serif"), Value::Null));
    assert!(requires_font(&s));
    let serif = rustgis_render::fonts::serif_available();
    assert_eq!(out.get("warning").is_some(), !serif, "{out}");
    if serif {
        assert_ne!(svg(&mut s), plain, "the labels are drawn in the serif");
    }
    // Another change keeps the font and says nothing of it.
    assert_eq!(update(&mut s, id, json!({"divisions": 2})).unwrap(), Value::Null);
    assert_eq!(font(&s, id).0, json!("Serif"));
    s.run("edit.undo", &json!({})).unwrap();
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(font(&s, id), (Value::Null, Value::Null), "one step each");
    assert_eq!(svg(&mut s), plain);
}

#[test]
fn a_scale_bars_family_not_installed_is_kept_drawn_in_its_fallback_and_said() {
    let (mut s, id) = barred(json!({"font": " No Such Family 3468 "}));
    assert_eq!(font(&s, id), (Value::Null, json!("No Such Family 3468")));
    assert!(requires_font(&s));
    let out = s.run("layout.addElement", &json!({"kind": "scaleBar", "font": "No Such Family 3468"})).unwrap();
    assert!(out["warning"].as_str().is_some_and(|w| w.starts_with("No Such Family 3468 is not installed")), "{out}");
    let out = update(&mut s, id, json!({"fallback": "serif"})).unwrap();
    assert!(out["warning"].as_str().is_some_and(|w| w.starts_with("No Such Family 3468")), "{out}");
    assert_eq!(font(&s, id), (json!("Serif"), json!("No Such Family 3468")));
    // Through a save and back.
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
    // A generic family clears the name.
    update(&mut s, id, json!({"font": "sans"})).unwrap();
    assert_eq!(font(&s, id), (Value::Null, Value::Null));
}

#[test]
fn a_scale_bar_keeps_an_installed_family_as_the_font_names_it() {
    let small = |f: &&rustgis_render::families::Family| {
        f.listed && f.faces.iter().all(|face| std::fs::metadata(&face.path).is_ok_and(|m| m.len() < 4 << 20))
    };
    let Some(f) = rustgis_render::families::installed().iter().find(small) else { return };
    let (s, id) = barred(json!({"font": f.name.to_uppercase()}));
    assert_eq!(font(&s, id).1, json!(f.name));
}

#[test]
fn a_scale_bars_bad_font_or_fallback_is_refused() {
    let (mut s, id) = barred(json!({}));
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
        add["kind"] = json!("scaleBar");
        refused(&mut s, "layout.addElement", add, said);
        let mut change = bad;
        change["element"] = json!(id);
        refused(&mut s, "layout.update", change, said);
    }
}

/// A publication's scale bar box is measured again for the labels' new face, as for any other
/// change to them.
#[test]
fn a_publication_scale_box_follows_the_bars_font() {
    if !rustgis_render::fonts::serif_available() {
        return;
    }
    let mut s = world();
    s.run("layout.publication", &json!({"profile": "thesis-half", "extent": [-46.8, -11.6, -38.5, -2.2]})).unwrap();
    let li = s.project.layouts.len() - 1;
    let named = |s: &Session, n: &str| s.project.layouts[li].elements.iter().find(|e| e.name == n).unwrap().clone();
    let auto = |s: &Session| crate::cmd::layout::scale_box_auto(s, li).expect("an automatic box");
    let bar = named(&s, "Scale Bar").id;
    // A unit after the bar, whose width follows the face.
    let unit = json!({"layout": li, "element": bar, "unitLabel": "Kilometres", "unitLabelPosition": "afterBar"});
    s.run("layout.update", &unit).unwrap();
    let sans = named(&s, "Scale Box").w;
    s.run("layout.update", &json!({"layout": li, "element": bar, "font": "serif"})).unwrap();
    let serif = named(&s, "Scale Box").w;
    assert!((auto(&s) - sans).abs() > 0.05, "the faces measure differently: {sans} vs {}", auto(&s));
    assert!((serif - auto(&s)).abs() < 0.01, "measured for the serif: {serif} vs {}", auto(&s));
}
