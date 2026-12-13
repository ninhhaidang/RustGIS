//! An outline along a layout text's letters, and letters without a fill (#3459).

use super::*;

/// A map layout with a text of its own, added with `params`; the text's element id.
fn texted(params: Value) -> (Session, u64) {
    let mut s = world();
    map_layout(&mut s);
    let mut p = params;
    p["kind"] = json!("text");
    p["text"] = json!("Mare Nostrum");
    if p.get("color").is_none() {
        p["color"] = json!("#112233");
    }
    let id = s.run("layout.addElement", &p).unwrap()["element"].as_u64().unwrap();
    (s, id)
}

/// The stored text `id`'s outline and fill, as the project saves them.
fn look(s: &Session, id: u64) -> (Value, Value) {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    let k = serde_json::to_value(&e.kind).unwrap();
    (k["Text"]["outline"].clone(), k["Text"]["fill"].clone())
}

fn colour(r: u8, g: u8, b: u8, a: u8) -> Value {
    serde_json::to_value(rustgis_map::Rgba::new(r, g, b, a)).unwrap()
}

fn update(s: &mut Session, id: u64, mut params: Value) -> Result<Value, String> {
    params["element"] = json!(id);
    s.run("layout.update", &params)
}

/// Whether the project, as saved, requires the text's outline capability.
fn requires_outline(s: &Session) -> bool {
    let saved = serde_json::to_value(&s.project).unwrap();
    saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-text-outline")))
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

fn svg(s: &mut Session) -> String {
    rustgis_render::svg::layout_svg(&s.project.layouts[0], &mut s.project.maps, 72.0, &Default::default()).unwrap().0
}

#[test]
fn a_text_without_an_outline_saves_none() {
    for params in [json!({}), json!({"outline": null}), json!({"fill": null}), json!({"fill": "solid"}), json!({"fill": " SOLID "})] {
        let (s, id) = texted(params.clone());
        assert_eq!(look(&s, id), (Value::Null, Value::Null), "{params}");
        assert!(!requires_outline(&s), "{params}");
    }
}

#[test]
fn a_new_outline_is_the_texts_colour_and_half_a_point() {
    let (mut s, id) = texted(json!({}));
    let plain = svg(&mut s);
    update(&mut s, id, json!({"outline": {}})).unwrap();
    assert_eq!(look(&s, id), (json!({"color": colour(0x11, 0x22, 0x33, 255), "width": 0.5}), Value::Null));
    assert!(requires_outline(&s));
    let drawn = svg(&mut s);
    assert!(drawn.contains(r##"stroke="#112233""##) && drawn.matches(">Mare Nostrum<").count() == 1, "{drawn}");
    // Given with a new colour, a new outline takes it.
    let (s2, id2) = texted(json!({"color": "#445566", "outline": {"width": 2}}));
    assert_eq!(look(&s2, id2).0, json!({"color": colour(0x44, 0x55, 0x66, 255), "width": 2.0}));
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(look(&s, id), (Value::Null, Value::Null), "one step");
    assert_eq!(svg(&mut s), plain);
}

#[test]
fn an_outlines_keys_left_out_are_kept() {
    let (mut s, id) = texted(json!({"outline": {"color": "#ff000080", "width": 1.5}}));
    update(&mut s, id, json!({"outline": {"width": 3}})).unwrap();
    assert_eq!(look(&s, id).0, json!({"color": colour(255, 0, 0, 128), "width": 3.0}));
    update(&mut s, id, json!({"outline": {"color": "#00ff00", "width": null}})).unwrap();
    assert_eq!(look(&s, id).0, json!({"color": colour(0, 255, 0, 255), "width": 3.0}));
    // The text's new colour doesn't change an outline it has, but a new outline given with it
    // takes it.
    update(&mut s, id, json!({"color": "#0000ff"})).unwrap();
    assert_eq!(look(&s, id).0, json!({"color": colour(0, 255, 0, 255), "width": 3.0}));
    update(&mut s, id, json!({"outline": null})).unwrap();
    update(&mut s, id, json!({"color": "#ff00ff", "outline": {}})).unwrap();
    assert_eq!(look(&s, id).0, json!({"color": colour(255, 0, 255, 255), "width": 0.5}));
    for (width, kept) in [(json!(0.1), 0.1), (json!(5), 5.0)] {
        update(&mut s, id, json!({"outline": {"width": width}})).unwrap();
        assert_eq!(look(&s, id).0["width"], json!(kept));
    }
}

#[test]
fn letters_without_a_fill_keep_their_outline() {
    let (mut s, id) = texted(json!({"outline": {}, "fill": "None"}));
    assert_eq!(look(&s, id).1, json!("none"));
    assert!(requires_outline(&s));
    let drawn = svg(&mut s);
    // The layout's own title is a text too: this one is the one that says the text's words.
    let text = drawn.split("<text ").find(|t| t.contains(">Mare Nostrum<")).and_then(|t| t.split('>').next()).unwrap();
    assert!(text.contains(r#"fill="none""#) && text.contains(r##"stroke="#112233""##), "{text}");
    // Their outline can't be taken away alone, but it can with their fill.
    let alone = json!({"element": id, "outline": null});
    refused(&mut s, "layout.update", alone, "a text with \"fill\": \"none\" needs an \"outline\", or its letters wouldn't show");
    update(&mut s, id, json!({"outline": null, "fill": null})).unwrap();
    assert_eq!(look(&s, id), (Value::Null, Value::Null));
    assert!(!requires_outline(&s));
    refused(
        &mut s,
        "layout.update",
        json!({"element": id, "fill": "none"}),
        "a text with \"fill\": \"none\" needs an \"outline\", or its letters wouldn't show",
    );
}

/// Taking a locked text's outline or fill back to its default is a change, refused until it is
/// unlocked.
#[test]
fn a_locked_text_keeps_its_outline_and_fill() {
    let (mut s, id) = texted(json!({"outline": {}, "fill": "none"}));
    update(&mut s, id, json!({"locked": true})).unwrap();
    for change in [json!({"fill": null}), json!({"outline": null, "fill": null}), json!({"outline": {"width": 2}})] {
        let mut p = change;
        p["element"] = json!(id);
        refused(&mut s, "layout.update", p, "'Text' is locked: unlock it first");
    }
}

#[test]
fn a_bad_outline_or_fill_is_refused() {
    let (mut s, id) = texted(json!({}));
    for (bad, said) in [
        (json!({"outline": "#ff0000"}), "a text's outline is {\"color\", \"width\"}, or null for none"),
        (json!({"outline": true}), "a text's outline is {\"color\", \"width\"}, or null for none"),
        (json!({"outline": {"color": "rojo"}}), "a text's outline color must be #RRGGBB or #RRGGBBAA"),
        (json!({"outline": {"color": 3}}), "a text's outline color must be #RRGGBB or #RRGGBBAA"),
        (json!({"outline": {"width": 0.05}}), "a text's outline width is 0.1 to 5 points"),
        (json!({"outline": {"width": 5.5}}), "a text's outline width is 0.1 to 5 points"),
        (json!({"outline": {"width": "thin"}}), "a text's outline width is 0.1 to 5 points"),
        (json!({"outline": {"dash": [1, 2]}}), "a text's outline takes a color and a width, not \"dash\""),
        (
            json!({"fill": "crosshatch"}),
            "a text's fill is \"solid\", \"none\", \"hatch\" or {\"hatch\": {\"angle\", \"spacing\", \"width\"}}",
        ),
        (json!({"fill": "#ff0000"}), "a text's fill is \"solid\", \"none\", \"hatch\" or {\"hatch\": {\"angle\", \"spacing\", \"width\"}}"),
        (json!({"fill": false}), "a text's fill is \"solid\", \"none\", \"hatch\" or {\"hatch\": {\"angle\", \"spacing\", \"width\"}}"),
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
fn other_elements_take_a_fill_and_an_outline_as_before() {
    let (mut s, _) = texted(json!({}));
    let rect =
        s.run("layout.addElement", &json!({"kind": "rectangle", "fill": "#112233", "outline": "#445566"})).unwrap()["element"].clone();
    s.run("layout.update", &json!({"element": rect, "fill": "#ffffff", "outline": "#000000"})).unwrap();
    // A picture takes neither, and is told so as before.
    let pic = json!({"kind": "picture", "outline": {"width": 1}});
    refused(&mut s, "layout.addElement", pic, "only texts, north arrows, rectangles, ellipses and circles take an outline");
    let pic = json!({"kind": "legend", "fill": "none"});
    refused(
        &mut s,
        "layout.addElement",
        pic,
        "only texts, north arrows, rectangles, ellipses, circles, scale bars and extent indicators take a fill",
    );
}

#[test]
fn a_dynamic_text_takes_an_outline_too() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "dynamicText", "outline": {}, "fill": "none"})).unwrap();
    assert!(requires_outline(&s));
}

#[test]
fn an_outline_goes_through_a_save() {
    let (s, _) = texted(json!({"outline": {"color": "#1b1815", "width": 0.6}, "fill": "none"}));
    let back: rustgis_map::layout::Layout = serde_json::from_str(&serde_json::to_string(&s.project.layouts[0]).unwrap()).unwrap();
    assert_eq!(back, s.project.layouts[0]);
}

/// A file's outline is held to its widths, an unknown fill is solid, and letters left with
/// neither are filled; each counted as an element adjusted.
#[test]
fn a_files_outline_and_fill_are_brought_into_range() {
    let (s, id) = texted(json!({"outline": {}}));
    let saved = serde_json::to_value(&s.project.layouts[0]).unwrap();
    let at = s.project.layouts[0].elements.iter().position(|e| u64::from(e.id) == id).unwrap();
    let blue = colour(0x11, 0x22, 0x33, 255);
    for (outline, fill, kept, adjusted) in [
        (json!({"color": blue, "width": 900}), json!("none"), (json!({"color": blue, "width": 5.0}), json!("none")), 1),
        (json!({"color": blue, "width": 0}), Value::Null, (json!({"color": blue, "width": 0.1}), Value::Null), 1),
        (json!({"color": blue, "width": 1}), json!("hatched"), (json!({"color": blue, "width": 1.0}), Value::Null), 1),
        (json!({"color": blue, "width": 1}), json!(7), (json!({"color": blue, "width": 1.0}), Value::Null), 1),
        (Value::Null, json!("none"), (Value::Null, Value::Null), 1),
        (json!({"color": blue, "width": 1}), json!("none"), (json!({"color": blue, "width": 1.0}), json!("none")), 0),
        // Damaged, read as far as it can be: an unread colour is the text's, an unread width half a
        // point, and the project still opens.
        (json!({"color": "red", "width": 2}), json!("none"), (json!({"color": blue, "width": 2.0}), json!("none")), 1),
        (
            json!({"color": [255, 0, 0, 255], "width": "wide"}),
            Value::Null,
            (json!({"color": colour(255, 0, 0, 255), "width": 0.5}), Value::Null),
            1,
        ),
        (json!({"color": [255, 0, 0, 255]}), Value::Null, (json!({"color": colour(255, 0, 0, 255), "width": 0.5}), Value::Null), 1),
        (json!("#ff0000"), json!("none"), (json!({"color": blue, "width": 0.5}), json!("none")), 1),
    ] {
        let mut l = saved.clone();
        l["elements"][at]["kind"]["Text"]["outline"] = outline.clone();
        l["elements"][at]["kind"]["Text"]["fill"] = fill.clone();
        let mut l: rustgis_map::layout::Layout = serde_json::from_value(l).unwrap();
        let repairs = l.clamp();
        let k = serde_json::to_value(&l.elements[at].kind).unwrap();
        assert_eq!((k["Text"]["outline"].clone(), k["Text"]["fill"].clone()), kept, "{outline} {fill}");
        assert_eq!(repairs.elements_adjusted, adjusted, "{outline} {fill}");
    }
}

/// A text without ink but with an outline shows: the lines its box leaves out are said, and
/// given an outline, it says them as given ink does.
#[test]
fn an_outlined_text_without_ink_says_the_lines_it_leaves_out() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    let said = |s: &mut Session, cmd: &str, p: Value| {
        s.notices.clear();
        let out = s.run(cmd, &p).unwrap();
        let n = s.notices.iter().filter(|n| n.text.contains("fit its box")).count();
        (out, n)
    };
    let three = json!({"kind": "text", "text": "one\ntwo\nthree", "x": 10, "y": 10, "w": 60, "h": 2, "color": "#00000000"});
    let (out, n) = said(&mut s, "layout.addElement", three.clone());
    assert_eq!(n, 0, "without ink or an outline, nothing shows");
    let id = out["element"].as_u64().unwrap();
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "outline": {"color": "#000000"}})).1, 1);
    let mut outlined = three.clone();
    outlined["outline"] = json!({"color": "#000000"});
    assert_eq!(said(&mut s, "layout.addElement", outlined).1, 1);
    // An outline that doesn't show leaves nothing on the page, till its colour shows.
    let mut unseen = three.clone();
    unseen["outline"] = json!({"color": "#00000000"});
    let (out, n) = said(&mut s, "layout.addElement", unseen);
    assert_eq!(n, 0);
    let id = out["element"].as_u64().unwrap();
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "outline": {"color": "#000000"}})).1, 1);
    // Nor do letters without a fill, however inked, round an outline that doesn't show, till
    // they are filled.
    let mut empty = three;
    (empty["color"], empty["fill"], empty["outline"]) = (json!("#000000"), json!("none"), json!({"color": "#00000000"}));
    let (out, n) = said(&mut s, "layout.addElement", empty);
    assert_eq!(n, 0);
    let id = out["element"].as_u64().unwrap();
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "fill": "solid"})).1, 1);
}

/// An outline reaches half its width past its letters: a text whose letters end half a
/// millimetre inside the page's edge runs off it with the widest outline, said when the outline
/// is given and when the text is added with it.
#[test]
fn a_wide_outline_past_the_page_is_said() {
    let mut s = world();
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    let said = |s: &mut Session, cmd: &str, p: Value| {
        s.notices.clear();
        let out = s.run(cmd, &p).unwrap();
        let n = s.notices.iter().filter(|n| n.text.contains("runs off the page")).count();
        (out, n)
    };
    let edge = json!({"kind": "text", "text": "M", "x": 59.5, "y": 30, "w": 60, "h": 30, "size": 40, "align": "right"});
    let (out, n) = said(&mut s, "layout.addElement", edge.clone());
    assert_eq!(n, 0, "the letters alone stay on the page");
    let id = out["element"].as_u64().unwrap();
    assert_eq!(said(&mut s, "layout.update", json!({"element": id, "outline": {"color": "#000000", "width": 5}})).1, 1);
    // Already off: another colour, as the pane gives at each step of a pick, or a narrower outline,
    // reaches no further and says nothing again; a clear one shown again does.
    for (outline, n) in [
        (json!({"color": "#B91C1C"}), 0),
        (json!({"width": 4}), 0),
        (json!({"color": "#B91C1C00"}), 0),
        (json!({"color": "#B91C1C"}), 1),
        (json!({"width": 5}), 1),
    ] {
        assert_eq!(said(&mut s, "layout.update", json!({"element": id, "outline": outline})).1, n, "{outline}");
    }
    let mut outlined = edge;
    outlined["outline"] = json!({"color": "#000000", "width": 5});
    assert_eq!(said(&mut s, "layout.addElement", outlined).1, 1);
}
