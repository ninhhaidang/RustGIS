//! A layout legend's font (#3639).

use super::*;

/// A world layout and its legend.
fn laid_out() -> (Session, u64) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let legend = s.project.layouts[0].elements.iter().find(|e| e.kind.code() == "legend").unwrap().id.into();
    (s, legend)
}

/// The font and its name as the legend `id` saves them.
fn font(s: &Session, id: u64) -> (Value, Value) {
    let e = s.project.layouts[0].element(id as u32).unwrap();
    let l = serde_json::to_value(&e.kind).unwrap()["Legend"].clone();
    (l["font"].clone(), l["font_name"].clone())
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

fn requires_font(saved: Value) -> bool {
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-legend-font")))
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
fn a_legend_without_a_font_saves_none() {
    let (mut s, legend) = laid_out();
    for params in [json!({"font": null, "fallback": null}), json!({"font": "sans"}), json!({"font": "sans-serif"})] {
        update(&mut s, legend, params.clone()).unwrap();
        assert_eq!(font(&s, legend), (Value::Null, Value::Null), "{params}");
        assert!(!requires_font(serde_json::to_value(&s.project).unwrap()), "{params}");
    }
}

#[test]
fn a_legend_takes_the_serif_in_one_step_and_draws_in_it() {
    let (mut s, legend) = laid_out();
    let plain = svg(&mut s);
    let depth = s.undo_depth();
    let out = update(&mut s, legend, json!({"font": "serif"})).unwrap();
    assert_eq!(s.undo_depth(), depth + 1);
    assert_eq!(font(&s, legend), (json!("Serif"), Value::Null));
    assert!(requires_font(serde_json::to_value(&s.project).unwrap()));
    let serif = rustgis_render::fonts::serif_available();
    assert_eq!(out.get("warning").is_some(), !serif, "{out}");
    if serif {
        assert_ne!(svg(&mut s), plain);
    }
    // Another change keeps the font.
    update(&mut s, legend, json!({"title": "Key"})).unwrap();
    assert_eq!(font(&s, legend).0, json!("Serif"));
    s.run("edit.undo", &Value::Null).unwrap();
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(font(&s, legend), (Value::Null, Value::Null));
    assert_eq!(svg(&mut s), plain);
}

#[test]
fn a_legends_family_not_installed_is_kept_drawn_in_its_fallback_and_said() {
    let (mut s, legend) = laid_out();
    let out = s.run("layout.addElement", &json!({"kind": "legend", "font": " No Such Family 3639 "})).unwrap();
    assert!(out["warning"].as_str().is_some_and(|w| w.starts_with("No Such Family 3639 is not installed")), "{out}");
    let added = out["element"].as_u64().unwrap();
    assert_eq!(font(&s, added), (Value::Null, json!("No Such Family 3639")));
    assert!(requires_font(serde_json::to_value(&s.project).unwrap()));
    let out = update(&mut s, added, json!({"fallback": "serif"})).unwrap();
    assert!(out["warning"].as_str().is_some_and(|w| w.starts_with("No Such Family 3639")), "{out}");
    assert_eq!(font(&s, added), (json!("Serif"), json!("No Such Family 3639")));
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
    update(&mut s, added, json!({"font": "sans"})).unwrap();
    assert_eq!(font(&s, added), (Value::Null, Value::Null));
    assert_eq!(font(&s, legend), (Value::Null, Value::Null), "the other legend is left alone");
}

#[test]
fn a_legends_bad_font_or_fallback_is_refused() {
    let (mut s, legend) = laid_out();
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
        add["kind"] = json!("legend");
        refused(&mut s, "layout.addElement", add, said);
        let mut change = bad;
        change["element"] = json!(legend);
        refused(&mut s, "layout.update", change, said);
    }
}

#[test]
fn a_legends_font_requires_its_capability_wherever_it_is_saved() {
    let (mut s, legend) = laid_out();
    let plain = serde_json::to_string(&s.project.layouts[0]).unwrap();
    update(&mut s, legend, json!({"font": "serif"})).unwrap();
    let text = serde_json::to_string(&s.project).unwrap();
    let again: Project = serde_json::from_str(&text).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), text);
    let fonted = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let requires = |id: &str, params: Value| {
        let mut p = Project::default();
        p.tasks.push(
            serde_json::from_value(json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]})).unwrap(),
        );
        requires_font(serde_json::to_value(&p).unwrap())
    };
    for (id, params, required) in [
        ("layout.addElement", json!({"kind": "legend", "font": "serif"}), true),
        ("layout.addElement", json!({"kind": "legend", "font": "Some Family"}), true),
        // A saved update isn't told what it changes (a text takes a font too): an older reader
        // refuses a legend's font when the step runs, as a scale bar's.
        ("layout.update", json!({"element": 3, "font": "serif"}), false),
        ("layout.update", json!({"element": 3, "font": "sans"}), false),
        ("layout.update", json!({"element": 3, "font": null, "fallback": null}), false),
        ("layout.import", json!({"text": fonted}), true),
        ("layout.import", json!({"text": plain}), false),
        ("report.existingTemplate", json!({"text": fonted}), true),
        ("script.run", json!({"script": format!("layout.addElement {}", json!({"kind": "legend", "font": "serif"}))}), true),
    ] {
        assert_eq!(requires(id, params.clone()), required, "{id} {params}");
    }
}

/// A file's `font` is read as a text's, north arrow's and scale bar's: one that isn't a family
/// is refused rather than drawn in the sans and saved without, and a name that isn't text is none.
#[test]
fn a_files_font_is_read_as_a_scale_bars() {
    let (s, legend) = laid_out();
    let read = |key: &str, value: Value| {
        let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
        let e = layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["id"] == json!(legend)).unwrap();
        e["kind"]["Legend"][key] = value;
        serde_json::from_value::<rustgis_map::layout::Layout>(layout)
    };
    for family in [json!("Wingdings"), json!(7), Value::Null] {
        assert!(read("font", family.clone()).is_err(), "{family}");
    }
    for name in [json!(4), json!(["x"]), Value::Null] {
        assert_eq!(read("font_name", name.clone()).unwrap(), s.project.layouts[0], "{name}");
    }
    assert_eq!(read("font", json!("sans")).unwrap(), s.project.layouts[0]);
}

#[test]
fn a_legend_given_a_font_is_checked_for_its_fit() {
    let (mut s, legend) = laid_out();
    // A box too short for its rows, so whatever checks the fit says so.
    update(&mut s, legend, json!({"w": 90, "h": 8})).unwrap();
    for params in [json!({"font": "serif"}), json!({"font": "sans"})] {
        s.notices.clear();
        update(&mut s, legend, params.clone()).unwrap();
        assert!(
            s.notices.iter().any(|n| n.text.starts_with("the legend")),
            "{params}: {:?}",
            s.notices.iter().map(|n| &n.text).collect::<Vec<_>>()
        );
    }
}
