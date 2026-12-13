//! Letters hatched with lines in the text's colour (#3459).

use super::*;

/// A map layout with a 30 pt text of its own, added with `params`; the text's element id.
fn texted(params: Value) -> (Session, u64) {
    let mut s = world();
    map_layout(&mut s);
    let mut p = params;
    p["kind"] = json!("text");
    p["text"] = json!("Mare Nostrum");
    if p.get("size").is_none() {
        p["size"] = json!(30);
    }
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored text `id`'s fill, as the project saves it.
fn fill(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["Text"]["fill"].clone()
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Runs `command` and expects it refused with `said`, with nothing changed and no undo step.
fn refused(s: &mut Session, command: &str, params: Value, said: &str) {
    let before = serde_json::to_value(&s.project).unwrap();
    let undo = s.undo_label();
    let err = s.run(command, &params).expect_err(&params.to_string());
    assert_eq!(err, said, "{params}");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{params}");
    assert_eq!(s.undo_label(), undo, "{params}");
}

/// A hatch is saved with what was set: its angle, and a spacing or width only once set, so it
/// stays in step with the text's size till then; an angle any way round is kept in 0 to 180.
#[test]
fn a_hatch_keeps_what_was_set() {
    for (given, saved) in [
        (json!("hatch"), json!({"hatch": {"angle": 0.0}})),
        (json!(" Hatch "), json!({"hatch": {"angle": 0.0}})),
        (json!({"hatch": null}), json!({"hatch": {"angle": 0.0}})),
        (json!({"hatch": {}}), json!({"hatch": {"angle": 0.0}})),
        (json!({"hatch": {"angle": 45}}), json!({"hatch": {"angle": 45.0}})),
        (json!({"hatch": {"angle": -30}}), json!({"hatch": {"angle": 150.0}})),
        (json!({"hatch": {"angle": 200, "spacing": 2, "width": 0.5}}), json!({"hatch": {"angle": 20.0, "spacing": 2.0, "width": 0.5}})),
        (json!({"hatch": {"width": 0.2}}), json!({"hatch": {"angle": 0.0, "width": 0.2}})),
    ] {
        let (s, id) = texted(json!({"fill": given}));
        assert_eq!(fill(&s, id), saved, "{given}");
    }
}

/// An update keeps a hatch's keys it leaves out, and null brings one's default back.
#[test]
fn an_update_keeps_a_hatchs_other_keys() {
    let (mut s, id) = texted(json!({"fill": {"hatch": {"angle": 45, "spacing": 2, "width": 0.5}}}));
    update(&mut s, id, json!({"fill": {"hatch": {"spacing": 3}}})).unwrap();
    assert_eq!(fill(&s, id), json!({"hatch": {"angle": 45.0, "spacing": 3.0, "width": 0.5}}));
    update(&mut s, id, json!({"fill": {"hatch": {"angle": null, "width": null}}})).unwrap();
    assert_eq!(fill(&s, id), json!({"hatch": {"angle": 0.0, "spacing": 3.0}}));
    // `{"hatch": null}` is the default hatch, as a file reads it.
    update(&mut s, id, json!({"fill": {"hatch": null}})).unwrap();
    assert_eq!(fill(&s, id), json!({"hatch": {"angle": 0.0}}));
    // An angle a hair under level any way round is level, not 180.
    update(&mut s, id, json!({"fill": {"hatch": {"angle": -1e-20, "spacing": 3}}})).unwrap();
    assert_eq!(fill(&s, id), json!({"hatch": {"angle": 0.0, "spacing": 3.0}}));
    // Any other fill, and back: a new hatch.
    update(&mut s, id, json!({"fill": "solid"})).unwrap();
    update(&mut s, id, json!({"fill": {"hatch": {"spacing": 1}}})).unwrap();
    assert_eq!(fill(&s, id), json!({"hatch": {"angle": 0.0, "spacing": 1.0}}));
    // One undo step back.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(fill(&s, id), Value::Null);
}

/// A spacing under the lines' width would fill the letters: refused, naming the smallest spacing,
/// whether the spacing or the width is set, or the size makes one in step with it too small.
#[test]
fn a_spacing_under_the_width_is_refused() {
    let (mut s, id) = texted(json!({}));
    for (bad, said) in [
        (
            json!({"fill": {"hatch": {"spacing": 0.3, "width": 0.5}}}),
            "a text's hatch spacing of 0.3 points is less than its 0.5-point lines, which would fill the letters: the smallest spacing is 0.5 points",
        ),
        // At 30 points, the spacing in step with the size is 0.9.
        (
            json!({"fill": {"hatch": {"width": 1.2}}}),
            "a text's hatch spacing of 0.9 points is less than its 1.2-point lines, which would fill the letters: the smallest spacing is 1.2 points",
        ),
        // The smallest spacing named is rounded up, so it is one the command takes.
        (
            json!({"fill": {"hatch": {"spacing": 0.3, "width": 0.344}}}),
            "a text's hatch spacing of 0.3 points is less than its 0.34-point lines, which would fill the letters: the smallest spacing is 0.35 points",
        ),
    ] {
        let mut add = bad.clone();
        add["kind"] = json!("text");
        add["size"] = json!(30);
        refused(&mut s, "layout.addElement", add, said);
        let mut change = bad;
        change["element"] = json!(id);
        refused(&mut s, "layout.update", change, said);
    }
    update(&mut s, id, json!({"fill": {"hatch": {"spacing": 0.35, "width": 0.344}}})).unwrap();
    // Equal is not under; and a size the set width would outgrow the spacing at is refused too.
    update(&mut s, id, json!({"fill": {"hatch": {"spacing": 0.5, "width": 0.5}}})).unwrap();
    update(&mut s, id, json!({"fill": {"hatch": {"spacing": null, "width": 0.5}}})).unwrap();
    let mut shrink = json!({"element": id, "size": 12});
    refused(
        &mut s,
        "layout.update",
        shrink.take(),
        "a text's hatch spacing of 0.36 points is less than its 0.5-point lines, which would fill the letters: the smallest spacing is 0.5 points",
    );
}

#[test]
fn a_bad_hatch_is_refused() {
    let (mut s, id) = texted(json!({}));
    let fill_is = "a text's fill is \"solid\", \"none\", \"hatch\" or {\"hatch\": {\"angle\", \"spacing\", \"width\"}}";
    for (bad, said) in [
        (
            json!({"fill": {"hatch": {"spacing": 0.05}}}),
            "a text's hatch spacing is 0.1 to 20 points, or null for one in step with its size",
        ),
        (json!({"fill": {"hatch": {"spacing": 25}}}), "a text's hatch spacing is 0.1 to 20 points, or null for one in step with its size"),
        (json!({"fill": {"hatch": {"width": 0.01}}}), "a text's hatch width is 0.05 to 5 points, or null for one in step with its size"),
        (json!({"fill": {"hatch": {"width": "thin"}}}), "a text's hatch width is 0.05 to 5 points, or null for one in step with its size"),
        (json!({"fill": {"hatch": {"angle": "steep"}}}), "a text's hatch angle is a number of degrees"),
        (json!({"fill": {"hatch": {"color": "#ff0000"}}}), "a text's hatch takes an angle, a spacing and a width, not \"color\""),
        (json!({"fill": {"hatch": 45}}), fill_is),
        (json!({"fill": {"hatch": {}, "solid": true}}), fill_is),
        (json!({"fill": {"stripes": {}}}), fill_is),
    ] {
        let mut add = bad.clone();
        add["kind"] = json!("text");
        refused(&mut s, "layout.addElement", add, said);
        let mut change = bad;
        change["element"] = json!(id);
        refused(&mut s, "layout.update", change, said);
    }
}

/// A hatch needs no outline, and goes through a save; an SVG fills the text with a pattern of
/// lines in its colour.
#[test]
fn a_hatch_goes_through_a_save_and_an_svg() {
    let (mut s, id) = texted(json!({"color": "#112233", "fill": {"hatch": {"angle": 45, "spacing": 2, "width": 0.5}}}));
    let saved = serde_json::to_value(&s.project).unwrap();
    assert!(
        saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-hatch")) && !r.contains(&json!("layout-text-outline")))
    );
    let opened = Project::from_json(&saved.to_string()).unwrap();
    assert_eq!(serde_json::to_value(&opened).unwrap()["layouts"], saved["layouts"]);
    let svg = rustgis_render::svg::layout_svg(&s.project.layouts[0], &mut s.project.maps, 72.0, &Default::default()).unwrap().0;
    let pattern = format!(r#"<pattern id="hatch-{id}" patternUnits="userSpaceOnUse""#);
    assert!(svg.contains(&pattern) && svg.contains(r#"patternTransform="rotate(-45)""#), "{svg}");
    let text = svg.split("<text ").find(|t| t.contains(">Mare Nostrum<")).unwrap();
    assert!(text.contains(&format!(r#"fill="url(#hatch-{id})""#)), "{text}");
}

/// A file's hatch is made good and counted: an angle any way round turned into 0 to 180, values
/// out of range brought in, ones that can't be read unset, a spacing under the width raised to it.
#[test]
fn a_files_hatch_is_made_good() {
    let (s, id) = texted(json!({}));
    let saved = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let at = s.project.layouts[0].elements.iter().position(|e| u64::from(e.id) == id).unwrap();
    for (given, kept, adjusted) in [
        (json!({"hatch": {"angle": 45, "spacing": 2, "width": 0.5}}), json!({"hatch": {"angle": 45.0, "spacing": 2.0, "width": 0.5}}), 0),
        (json!({"hatch": {"angle": 405}}), json!({"hatch": {"angle": 45.0}}), 1),
        (json!({"hatch": {"angle": "steep"}}), json!({"hatch": {"angle": 0.0}}), 1),
        (json!({"hatch": {"spacing": 90, "width": 0}}), json!({"hatch": {"angle": 0.0, "spacing": 20.0, "width": 0.05}}), 1),
        (json!({"hatch": {"spacing": "wide", "width": [1]}}), json!({"hatch": {"angle": 0.0}}), 1),
        (json!({"hatch": {"spacing": 0.3, "width": 0.5}}), json!({"hatch": {"angle": 0.0, "spacing": 0.5, "width": 0.5}}), 1),
        (json!({"hatch": {"width": 2}}), json!({"hatch": {"angle": 0.0, "spacing": 2.0, "width": 2.0}}), 1),
        (json!({"hatch": null}), json!({"hatch": {"angle": 0.0}}), 0),
        (json!({"hatch": 3}), Value::Null, 1),
        (json!({"hatch": {}, "other": 1}), Value::Null, 1),
        // A key a hatch doesn't have isn't dropped unsaid: the fill is repaired and counted.
        (json!({"hatch": {"angle": 45, "cross": 90}}), Value::Null, 1),
    ] {
        let mut l = saved.clone();
        l["elements"][at]["kind"]["Text"]["fill"] = given.clone();
        let mut l: rustgis_map::layout::Layout = serde_json::from_value(l).unwrap();
        let repairs = l.clamp();
        let k = serde_json::to_value(&l.elements[at].kind).unwrap();
        assert_eq!(k["Text"]["fill"], kept, "{given}");
        assert_eq!(repairs.elements_adjusted, adjusted, "{given}");
    }
}

/// A hatch's spacing and width stay in step with the text's size until set: 0.9 and 0.35 points
/// at 30 points; a set one holds whatever the size.
#[test]
fn a_hatch_is_in_step_with_its_size_until_set() {
    let close = |(a, b): (f64, f64), (c, d): (f64, f64)| (a - c).abs() < 1e-9 && (b - d).abs() < 1e-9;
    let level = rustgis_map::layout::TextHatch::default();
    assert!(close(level.drawn(30.0), (0.9, 0.35)) && close(level.drawn(60.0), (1.8, 0.7)), "{:?}", level.drawn(60.0));
    let set = rustgis_map::layout::TextHatch { spacing: Some(2.0), ..level };
    assert!(close(set.drawn(60.0), (2.0, 0.7)) && close(set.drawn(10.0), (2.0, 0.35 / 3.0)), "{:?}", set.drawn(10.0));
    // A small text's spacing in step with its size is drawn at the least, 0.1 points: a file whose
    // lines are thinner than that is sound, as the command took it, and isn't repaired.
    let (mut s, id) = texted(json!({"size": 2, "fill": {"hatch": {"width": 0.08}}}));
    let thin = rustgis_map::layout::TextHatch { width: Some(0.08), ..level };
    assert_eq!(thin.in_range(2.0), thin);
    assert_eq!(s.project.layouts[0].clamp().elements_adjusted, 0);
    assert_eq!(fill(&s, id), json!({"hatch": {"angle": 0.0, "width": 0.08}}));
}

/// A PDF whose hatched line of text would take more than 50 000 lines fills it and says so, with
/// its code; a hatch drawn as lines says nothing (#3459).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_pdf_says_a_hatch_drawn_filled() {
    let dir = std::env::temp_dir().join(format!("rustgis-text-hatch-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let said = |hatch: Value| {
        let (mut s, id) = texted(json!({"size": 100, "w": 3000, "h": 60, "fill": {"hatch": hatch}}));
        update(&mut s, id, json!({"text": "W".repeat(80)})).unwrap();
        let mark = s.notice_mark();
        s.run("layout.export", &json!({"path": dir.join("page.pdf"), "dpi": 36})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::ApproximatedTextHatch)).count()
    };
    assert_eq!(said(json!({"angle": 90, "spacing": 0.1, "width": 0.05})), 1);
    assert_eq!(said(json!({"angle": 90})), 0);
    std::fs::remove_dir_all(&dir).ok();
}
