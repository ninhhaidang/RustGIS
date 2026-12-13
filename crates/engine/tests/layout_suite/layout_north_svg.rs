//! A layout north arrow drawn from the user's own SVG (#4308).

use super::*;

const SQUARE: &str =
    r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10" fill="param(fill) #f00"/></svg>"#;

/// A scratch folder for one test, removed when it ends, a failed assertion too.
struct Scratch(std::path::PathBuf);

impl std::ops::Deref for Scratch {
    type Target = std::path::Path;
    fn deref(&self) -> &std::path::Path {
        &self.0
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

fn scratch(tag: &str) -> Scratch {
    let dir = std::env::temp_dir().join(format!("rustgis-north-svg-{tag}-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    Scratch(dir)
}

fn arrowed(params: Value) -> Result<(Session, u64), String> {
    let mut s = world();
    map_layout(&mut s);
    let mut p = params;
    p["kind"] = json!("northArrow");
    let id = s.run("layout.addElement", &p)?["element"].as_u64().unwrap();
    Ok((s, id))
}

fn saved(s: &Session, id: u64) -> Value {
    let e = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    serde_json::to_value(&e.kind).unwrap()["NorthArrow"].clone()
}

/// Runs `params` as `layout.update` of `id`, expecting it refused naming `said`, nothing changed.
fn refused(s: &mut Session, id: u64, mut params: Value, said: &str) {
    params["element"] = json!(id);
    let before = serde_json::to_value(&s.project).unwrap();
    let undo = s.undo_label();
    let err = s.run("layout.update", &params).expect_err(&params.to_string());
    assert!(err.contains(said), "{params}: {err}");
    assert_eq!(serde_json::to_value(&s.project).unwrap(), before, "{params}");
    assert_eq!(s.undo_label(), undo, "{params}");
}

#[test]
fn an_arrow_without_an_svg_saves_none() {
    let (s, id) = arrowed(json!({})).unwrap();
    assert!(saved(&s, id).get("svg").is_none());
}

#[test]
fn an_svg_is_kept_and_null_or_blank_takes_it_away() {
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
    for none in [json!(null), json!("  ")] {
        s.run("layout.update", &json!({"element": id, "svg": none})).unwrap();
        assert!(saved(&s, id).get("svg").is_none());
        s.run("layout.update", &json!({"element": id, "svg": SQUARE})).unwrap();
    }
}

#[test]
fn an_svg_that_cant_be_drawn_is_refused_with_nothing_changed() {
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    let svg = |body: &str| format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">{body}</svg>"#);
    refused(&mut s, id, json!({"svg": "not an svg"}), "north arrow's image");
    refused(&mut s, id, json!({"svg": svg("<text>N</text>")}), "text");
    refused(
        &mut s,
        id,
        json!({"svg": svg(r#"<filter id="f"><feGaussianBlur stdDeviation="1"/></filter><rect width="9" height="9" filter="url(#f)"/>"#)}),
        "filters",
    );
    refused(&mut s, id, json!({"svg": svg(r#"<image href="a.png" width="9" height="9"/>"#)}), "images");
    refused(&mut s, id, json!({"svg": 5}), "text of an SVG");
    refused(&mut s, id, json!({"svg": SQUARE, "path": "a.svg"}), "not both");
    // Refused on add too.
    assert!(arrowed(json!({"svg": svg("<text>N</text>")})).is_err());
}

#[test]
fn another_element_takes_no_svg() {
    let mut s = world();
    map_layout(&mut s);
    assert!(s.run("layout.addElement", &json!({"kind": "scaleBar", "svg": SQUARE})).is_err());
}

#[test]
fn a_path_reads_the_file() {
    let dir = scratch("file");
    let file = dir.join("n.svg");
    std::fs::write(&file, SQUARE).unwrap();
    let (s, id) = arrowed(json!({"path": file.to_str().unwrap()})).unwrap();
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
}

#[test]
fn an_svg_given_to_another_element_is_refused_not_ignored() {
    let mut s = world();
    map_layout(&mut s);
    let id = s.run("layout.addElement", &json!({"kind": "scaleBar"})).unwrap()["element"].as_u64().unwrap();
    refused(&mut s, id, json!({"svg": SQUARE}), "only a north arrow takes an svg");
    refused(&mut s, id, json!({"svg": null}), "only a north arrow takes an svg");
}

#[test]
fn a_locked_north_arrow_keeps_its_svg_when_told_null() {
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    s.run("layout.update", &json!({"element": id, "locked": true})).unwrap();
    refused(&mut s, id, json!({"svg": null}), "locked");
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
    s.run("layout.update", &json!({"element": id, "svg": null, "locked": false})).unwrap();
    assert!(saved(&s, id).get("svg").is_none());
}

#[test]
fn a_null_svg_beside_a_path_gives_the_path() {
    let dir = scratch("null");
    let file = dir.join("n.svg");
    std::fs::write(&file, SQUARE).unwrap();
    let (s, id) = arrowed(json!({"svg": null, "path": file.to_str().unwrap()})).unwrap();
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
}

/// A copy of the layout (an undo step, the view's placed copy) shares the arrow's SVG text, not a
/// copy of up to 256 KiB, and a colour edit keeps the very text the arrow has.
#[test]
fn a_copied_layout_and_a_colour_edit_share_the_arrows_svg_text() {
    use rustgis_map::layout::ElementKind;
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    let text = |layout: &rustgis_map::layout::Layout| match &layout.elements.iter().find(|e| u64::from(e.id) == id).unwrap().kind {
        ElementKind::NorthArrow { svg: Some(t), .. } => t.clone(),
        other => panic!("{other:?}"),
    };
    let first = text(&s.project.layouts[0]);
    assert!(std::sync::Arc::ptr_eq(&first, &text(&s.project.layouts[0].clone())));
    s.run("layout.update", &json!({"element": id, "fill": "#0a141e"})).unwrap();
    assert!(std::sync::Arc::ptr_eq(&first, &text(&s.project.layouts[0])));
}

#[test]
fn an_address_given_as_a_north_arrows_path_says_svg_not_picture() {
    let Err(err) = arrowed(json!({"path": "https://example.com/n.svg"})) else { panic!("an address was read") };
    assert!(err.contains("a north arrow's svg is read from a file") && !err.contains("a picture"), "{err}");
}

#[test]
fn an_image_given_to_a_north_arrow_is_refused_not_ignored() {
    let (mut s, id) = arrowed(json!({})).unwrap();
    refused(&mut s, id, json!({"image": "AAAA"}), "a north arrow takes an svg or a path, not an image");
    refused(&mut s, id, json!({"svg": SQUARE, "image": "AAAA"}), "a north arrow takes an svg or a path, not an image");
}

#[test]
fn a_blank_svg_beside_a_path_gives_the_path() {
    let dir = scratch("blank");
    let file = dir.join("n.svg");
    std::fs::write(&file, SQUARE).unwrap();
    let (s, id) = arrowed(json!({"svg": "", "path": file.to_str().unwrap()})).unwrap();
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
}

#[test]
fn an_svg_over_the_cap_is_refused() {
    let (mut s, id) = arrowed(json!({})).unwrap();
    let big = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><!--{}--></svg>", "x".repeat(2 << 20));
    refused(&mut s, id, json!({"svg": big}), "over 256 KiB");
    // Over the arrow's own cap, well under a marker's.
    let mid = format!("<svg xmlns=\"http://www.w3.org/2000/svg\"><!--{}--></svg>", "x".repeat(300 << 10));
    refused(&mut s, id, json!({"svg": mid}), "over 256 KiB");
    let dir = scratch("cap");
    let file = dir.join("big.svg");
    std::fs::write(&file, &mid).unwrap();
    refused(&mut s, id, json!({"path": file.to_str().unwrap()}), "over 256 KiB");
}

#[test]
fn a_path_refusal_speaks_of_an_svg() {
    let (mut s, id) = arrowed(json!({})).unwrap();
    refused(&mut s, id, json!({"path": "  "}), "path is the path of an SVG file");
}

#[test]
fn an_edit_that_is_not_a_colour_keeps_the_svg() {
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    s.run("layout.update", &json!({"element": id, "style": "compass"})).unwrap();
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
    // A colour reads it again, and keeps it.
    s.run("layout.update", &json!({"element": id, "fill": "#112233"})).unwrap();
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
}

#[test]
fn a_path_on_an_existing_arrow_reads_the_file_and_one_that_is_not_an_svg_leaves_it() {
    let dir = scratch("update");
    let (file, bad) = (dir.join("n.svg"), dir.join("bad.svg"));
    std::fs::write(&file, SQUARE).unwrap();
    std::fs::write(&bad, "not an svg").unwrap();
    let (mut s, id) = arrowed(json!({})).unwrap();
    s.run("layout.update", &json!({"element": id, "path": file.to_str().unwrap()})).unwrap();
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
    refused(&mut s, id, json!({"path": bad.to_str().unwrap()}), "north arrow's image");
    assert_eq!(saved(&s, id)["svg"], json!(SQUARE));
}

#[test]
fn an_empty_file_is_refused_and_leaves_the_svg() {
    let dir = scratch("empty");
    let empty = dir.join("empty.svg");
    std::fs::write(&empty, "  \n").unwrap();
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    refused(&mut s, id, json!({"path": empty.to_str().unwrap()}), "SVG file is empty");
    assert!(arrowed(json!({"path": empty.to_str().unwrap()})).is_err());
}

/// A saved SVG that can't be drawn leaves the built-in arrow, and every export says so, once
/// (#4308); an arrow whose SVG draws, or one with none, says nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_saved_svg_that_cant_be_drawn_is_said_by_every_export() {
    let dir = scratch("said");
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    let said_of = |s: &mut Session, file: &str| -> Vec<String> {
        let mark = s.notice_mark();
        let path = dir.join(file).display().to_string();
        s.run("layout.export", &json!({"path": path, "dpi": 36})).unwrap();
        let coded = s.notices_since(mark).iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::DroppedNorthSvg)).count();
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("north arrow(s)")).collect();
        // Said as a loss, so --strict, Python and MCP see it: the coded notices are the ones said.
        assert_eq!(coded, said.len(), "{said:?}");
        said
    };
    // Clean side: it draws.
    for file in ["a.png", "a.pdf", "a.svg"] {
        assert!(said_of(&mut s, file).is_empty(), "{file}");
    }
    // A saved file the command would refuse: not an image.
    let kind = &mut s.project.layouts[0].elements.iter_mut().find(|e| u64::from(e.id) == id).unwrap().kind;
    let rustgis_map::layout::ElementKind::NorthArrow { svg, .. } = kind else { panic!("a north arrow") };
    *svg = Some("not an image".into());
    for file in ["b.png", "b.pdf", "b.svg"] {
        let said = said_of(&mut s, file);
        assert_eq!(said.len(), 1, "{file}: {said:?}");
        assert!(said[0].starts_with("1 north arrow(s) have an SVG that can't be drawn"), "{file}: {said:?}");
        assert!(said[0].contains("are drawn as the built-in arrow: North Arrow 2 ("), "{file}: {said:?}");
        assert!(said[0].contains("take it away with \"svg\": null"), "{file}: {said:?}");
        // A locked arrow refuses that call, so the way back says to unlock it first.
        assert!(said[0].contains("unlock the arrow first"), "{file}: {said:?}");
    }
    // Taking the SVG away, as the notice says, ends it.
    s.run("layout.update", &json!({"element": id, "svg": null})).unwrap();
    assert!(said_of(&mut s, "c.png").is_empty());
}

/// The keys an SVG arrow takes and doesn't draw (#4308): `layout.update` and `layout.addElement`
/// say so, naming those given; keys that do apply, an arrow with none, or an SVG taken away in the
/// same call say nothing.
#[test]
fn keys_an_svg_arrow_does_not_draw_are_said() {
    let said_by = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("the SVG draws the arrow")).collect()
    };
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    let update = |s: &mut Session, p: Value| {
        let mark = s.notice_mark();
        let mut p = p;
        p["element"] = json!(id);
        s.run("layout.update", &p).unwrap();
        said_by(s, mark)
    };
    let said = update(&mut s, json!({"style": "star", "haloWidth": 1.0, "font": "serif"}));
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("Element Properties: "), "{said:?}");
    assert!(said[0].contains("style, font, haloWidth"), "{said:?}");
    assert!(!said[0].contains("fill"), "{said:?}");
    // One key reads as one: "style isn't drawn".
    let said = update(&mut s, json!({"style": "compass"}));
    assert!(said.len() == 1 && said[0].contains("style isn't drawn:"), "{said:?}");
    // The colours reach the SVG only where it has `param(fill)` or `param(outline)`: SQUARE has
    // the first, so `fill` is drawn and says nothing, and `outline` is told it isn't.
    let param_notes = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("has no param(")).collect()
    };
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fill": "#336699"})).unwrap();
    assert!(param_notes(&s, mark).is_empty());
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "outline": "#112233"})).unwrap();
    let said = param_notes(&s, mark);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("Element Properties: outline isn't applied: the SVG has no param(outline)"), "{said:?}");
    // An SVG with neither names both.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "svg": r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="10" height="10"/></svg>"#, "fill": "#336699", "outline": "#112233"})).unwrap();
    let said = param_notes(&s, mark);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains(
            "fill, outline aren't applied: the SVG has no param(fill), param(fill-opacity), param(outline) or param(outline-opacity) to set"
        ),
        "{said:?}"
    );
    s.run("layout.update", &json!({"element": id, "svg": SQUARE})).unwrap();
    // The same keys, with the SVG taken away in the same call: the arrow is drawn from them.
    assert!(update(&mut s, json!({"svg": null, "style": "star"})).is_empty());
    // An arrow with none says nothing for them.
    assert!(update(&mut s, json!({"style": "compass"})).is_empty());
    // The same for an arrow added with an SVG.
    let mut w = world();
    map_layout(&mut w);
    let mark = w.notice_mark();
    w.run("layout.addElement", &json!({"kind": "northArrow", "svg": SQUARE, "style": "star"})).unwrap();
    let said = said_by(&w, mark);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("Add Element: ") && said[0].contains("style"), "{said:?}");
    let mark = w.notice_mark();
    w.run("layout.addElement", &json!({"kind": "northArrow", "style": "star"})).unwrap();
    assert!(said_by(&w, mark).is_empty());
}

/// A PDF or SVG export draws an arrow's SVG as a picture, not vectors, and says so with the arrow's
/// name (#4308); a PNG, which is pixels anyway, and an arrow with none say nothing.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_pdf_or_svg_export_says_it_draws_the_arrows_svg_as_a_picture() {
    use rustgis_data::loss::LossCode;
    let dir = scratch("picture");
    let said_of = |s: &mut Session, file: &str| -> Vec<(String, Option<LossCode>)> {
        let mark = s.notice_mark();
        let path = dir.join(file).display().to_string();
        s.run("layout.export", &json!({"path": path, "dpi": 36})).unwrap();
        let notices = s.notices_since(mark);
        notices.iter().filter(|n| n.text.contains("as a picture")).map(|n| (n.text.clone(), n.loss())).collect()
    };
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    assert!(said_of(&mut s, "a.png").is_empty());
    for file in ["a.pdf", "a.svg"] {
        let said = said_of(&mut s, file);
        assert_eq!(said.len(), 1, "{file}: {said:?}");
        assert_eq!(said[0].1, Some(LossCode::ApproximatedNorthSvg), "{file}");
        assert!(said[0].0.contains("\"North Arrow 2\" (") && said[0].0.contains("256 to 700 pixels"), "{file}: {said:?}");
    }
    // Without an SVG the arrow is vectors: nothing to say in any format.
    s.run("layout.update", &json!({"element": id, "svg": null})).unwrap();
    for file in ["b.pdf", "b.svg"] {
        assert!(said_of(&mut s, file).is_empty(), "{file}");
    }
}

/// A PNG draws the arrow's SVG from its picture of 256 to 700 pixels too: said when the page
/// enlarges it (a big arrow at a high resolution), and only then (#4308).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_png_that_enlarges_the_arrows_svg_says_so_and_one_that_doesnt_does_not() {
    use rustgis_data::loss::LossCode;
    let dir = scratch("enlarged");
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    s.run("layout.update", &json!({"element": id, "x": 20, "y": 20, "w": 80, "h": 80})).unwrap();
    let said_at = |s: &mut Session, dpi: u32| -> Vec<(String, Option<LossCode>)> {
        let mark = s.notice_mark();
        let path = dir.join(format!("a{dpi}.png")).display().to_string();
        s.run("layout.export", &json!({"path": path, "dpi": dpi})).unwrap();
        let notices = s.notices_since(mark);
        notices.iter().filter(|n| n.text.contains("enlarges")).map(|n| (n.text.clone(), n.loss())).collect()
    };
    // 80 mm at 36 dpi is about 113 pixels: the picture is shrunk, nothing to say.
    assert!(said_at(&mut s, 36).is_empty());
    // At 300 dpi it is about 945 pixels, past the 700 the picture has.
    let said = said_at(&mut s, 300);
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].1, Some(LossCode::ApproximatedNorthSvg));
    assert!(said[0].0.contains("\"North Arrow 2\" (") && said[0].0.contains("softer than the built-in arrow"), "{said:?}");
}

/// An arrow with no ink on the page says nothing of its SVG in any export, and one whose box is
/// off the page but is turned onto it by its frame's bearing is said (#4308).
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn only_an_arrow_that_can_reach_the_page_is_said() {
    use rustgis_data::loss::LossCode;
    let dir = scratch("reach");
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    let width = s.project.layouts[0].width;
    let coded = |s: &mut Session, file: &str, code: LossCode| -> usize {
        let mark = s.notice_mark();
        let path = dir.join(file).display().to_string();
        s.run("layout.export", &json!({"path": path, "dpi": 300})).unwrap();
        s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).count()
    };
    // Wholly off the page: it draws no pixel, so there is nothing to say.
    s.run("layout.update", &json!({"element": id, "x": width + 400.0, "y": 500, "w": 100, "h": 100})).unwrap();
    for file in ["off.png", "off.pdf", "off.svg"] {
        assert_eq!(coded(&mut s, file, LossCode::ApproximatedNorthSvg), 0, "{file}");
    }
    // A saved SVG that can't be drawn, its box just past the page's edge, the frame turned by 90°:
    // the built-in arrow that takes its place is turned onto the page.
    let frame =
        s.project.layouts[0].elements.iter().find(|e| matches!(e.kind, rustgis_map::layout::ElementKind::MapFrame { .. })).unwrap().id;
    s.run("layout.update", &json!({"element": frame, "bearing": 90})).unwrap();
    s.run("layout.update", &json!({"element": id, "x": width + 2.0, "y": 25, "w": 10, "h": 40})).unwrap();
    let kind = &mut s.project.layouts[0].elements.iter_mut().find(|e| u64::from(e.id) == id).unwrap().kind;
    let rustgis_map::layout::ElementKind::NorthArrow { svg, .. } = kind else { panic!("a north arrow") };
    *svg = Some("not an image".into());
    assert_eq!(coded(&mut s, "near.png", LossCode::DroppedNorthSvg), 1);
    // Still far from the page: not said.
    s.run("layout.update", &json!({"element": id, "x": width + 400.0})).unwrap();
    assert_eq!(coded(&mut s, "far.png", LossCode::DroppedNorthSvg), 0);
}

/// Opacity is a colour too: an SVG with `param(fill-opacity)` but no `param(fill)` takes the
/// colour's opacity and not its colour, and says which (#4308).
#[test]
fn a_colour_an_svg_takes_only_in_part_says_which_part() {
    let svg = |inner: &str| format!(r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10">{inner}</svg>"#);
    let notes = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark)
            .iter()
            .map(|n| n.text.clone())
            .filter(|t| t.contains("isn't applied") || t.contains("aren't applied"))
            .collect()
    };
    let (mut s, id) = arrowed(json!({"svg": svg(r#"<rect width="9" height="9" fill-opacity="param(fill-opacity) 1"/>"#)})).unwrap();
    // Only its opacity reaches the SVG: the colour is told it isn't.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fill": "#ff000080"})).unwrap();
    let said = notes(&s, mark);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("fill's colour isn't applied, only its opacity: the SVG has no param(fill)"), "{said:?}");
    // The same for the outline, with its own parameter.
    let (mut s, id) = arrowed(json!({"svg": svg(r#"<rect width="9" height="9" stroke-opacity="param(outline-opacity) 1"/>"#)})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "outline": "#112233"})).unwrap();
    let said = notes(&s, mark);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("outline's colour isn't applied, only its opacity: the SVG has no param(outline)"), "{said:?}");
    // Its colour taken but not its opacity: a colour that isn't opaque says so; an opaque one says nothing.
    let (mut s, id) = arrowed(json!({"svg": svg(r#"<rect width="9" height="9" fill="param(fill) #00f"/>"#)})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fill": "#336699"})).unwrap();
    assert!(notes(&s, mark).is_empty());
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fill": "#33669980"})).unwrap();
    let said = notes(&s, mark);
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("fill's opacity isn't applied: the SVG has no param(fill-opacity)"), "{said:?}");
    // Neither of the two: as before, the key isn't applied at all.
    let (mut s, id) = arrowed(json!({"svg": svg(r#"<rect width="9" height="9"/>"#)})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fill": "#336699"})).unwrap();
    let said = notes(&s, mark);
    assert!(
        said.len() == 1 && said[0].contains("fill isn't applied: the SVG has no param(fill) or param(fill-opacity) to set"),
        "{said:?}"
    );
}

/// A saved SVG that can't be drawn leaves the built-in arrow, said by every export (#4308): a
/// colour edit on that arrow isn't refused for it, keeps the text, and the export still says so.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_colour_edit_is_not_refused_for_a_saved_svg_that_cant_be_drawn() {
    use rustgis_data::loss::LossCode;
    let dir = scratch("saved-bad");
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    let kind = &mut s.project.layouts[0].elements.iter_mut().find(|e| u64::from(e.id) == id).unwrap().kind;
    let rustgis_map::layout::ElementKind::NorthArrow { svg, .. } = kind else { panic!("a north arrow") };
    *svg = Some("not an image".into());
    s.run("layout.update", &json!({"element": id, "fill": "#336699", "outline": "#112233"})).unwrap();
    let element = s.project.layouts[0].elements.iter().find(|e| u64::from(e.id) == id).unwrap();
    let rustgis_map::layout::ElementKind::NorthArrow { svg, fill, .. } = &element.kind else { panic!("a north arrow") };
    assert_eq!(svg.as_deref(), Some("not an image"));
    assert_eq!((fill.r(), fill.g(), fill.b()), (0x33, 0x66, 0x99));
    let mark = s.notice_mark();
    let path = dir.join("saved.png").display().to_string();
    s.run("layout.export", &json!({"path": path, "dpi": 36})).unwrap();
    assert_eq!(s.notices_since(mark).iter().filter(|n| n.loss() == Some(LossCode::DroppedNorthSvg)).count(), 1);
    // An SVG that draws is still checked with a new colour: this one only has to draw.
    s.run("layout.update", &json!({"element": id, "svg": SQUARE, "fill": "#445566"})).unwrap();
}

/// A saved SVG that can't be drawn leaves the built-in arrow, which does apply the arrow's style,
/// font and halo: an update that gives them isn't told the SVG draws the arrow (#4308).
#[test]
fn keys_are_not_said_ignored_for_a_saved_svg_that_cant_be_drawn() {
    let said_by = |s: &Session, mark: u64| -> Vec<String> {
        s.notices_since(mark)
            .iter()
            .map(|n| n.text.clone())
            .filter(|t| t.contains("the SVG draws the arrow") || t.contains("has no param("))
            .collect()
    };
    let (mut s, id) = arrowed(json!({"svg": SQUARE})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "style": "star", "outline": "#112233"})).unwrap();
    assert!(!said_by(&s, mark).is_empty(), "the control: an SVG that draws says it");
    let kind = &mut s.project.layouts[0].elements.iter_mut().find(|e| u64::from(e.id) == id).unwrap().kind;
    let rustgis_map::layout::ElementKind::NorthArrow { svg, .. } = kind else { panic!("a north arrow") };
    *svg = Some("not an image".into());
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "style": "compass", "font": "serif", "outline": "#334455"})).unwrap();
    let said = said_by(&s, mark);
    assert!(said.is_empty(), "{said:?}");
}

/// An `image` on a north arrow is the mistake the call says, before any `path` is read (#4308).
#[test]
fn an_image_given_with_a_path_is_refused_before_the_file_is_read() {
    let (mut s, id) = arrowed(json!({})).unwrap();
    refused(&mut s, id, json!({"image": "x", "path": "/nonexistent/folder/arrow.svg"}), "not an image");
    refused(&mut s, id, json!({"image": "x"}), "not an image");
}

/// Two colours an SVG takes only in part are said in one notice, as two it takes not at all are (#4308).
#[test]
fn colours_taken_only_in_part_are_said_in_one_notice() {
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 10 10"><rect width="9" height="9" fill-opacity="param(fill-opacity) 1" stroke-opacity="param(outline-opacity) 1"/></svg>"#;
    let (mut s, id) = arrowed(json!({"svg": svg})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fill": "#ff000080", "outline": "#11223380"})).unwrap();
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|t| t.contains("only its opacity")).collect();
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].contains("fill's colour isn't applied") && said[0].contains("outline's colour isn't applied"), "{said:?}");
}
