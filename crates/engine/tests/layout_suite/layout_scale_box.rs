//! A publication's scale bar box measured again stays off the legend box, a locator or a north
//! arrow whatever they are called and whether or not they are a copy (#4406): a kind says what
//! some of them are, and the names a publication gives them are found with a copy's number aside.

use super::*;
use rustgis_map::layout::{Element, ElementKind, ExtentIndicator};

fn publish(s: &mut Session, parts: Value) -> Result<Value, String> {
    let mut p = json!({"profile": "a4-portrait", "extent": [-30.0, -30.0, -20.0, -22.0]});
    p.as_object_mut().unwrap().extend(parts.as_object().unwrap().clone());
    s.run("layout.publication", &p)
}

fn sheet(parts: Value) -> (Session, Value) {
    let mut s = world();
    let r = publish(&mut s, parts).unwrap();
    (s, r)
}

fn find<'a>(s: &'a Session, name: &str) -> &'a Element {
    s.project.layouts.last().unwrap().elements.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"))
}

fn id(s: &Session, name: &str) -> u32 {
    find(s, name).id
}

/// The scale bar box narrowed by a short text and a small scale, as the tests below grow it again.
fn narrow(s: &mut Session) -> Element {
    s.run("layout.update", &json!({"element": id(s, "Scale"), "text": "{scale}"})).unwrap();
    s.run("layout.update", &json!({"element": id(s, "Map Frame"), "scale": 1_500_000.0})).unwrap();
    find(s, "Scale Box").clone()
}

/// Puts every element of `elements` beside the narrow box `boxed`, on the side the box grows to:
/// their left when the box keeps its right edge.
fn beside(s: &mut Session, boxed: &Element, elements: &[u32]) {
    let map = find(s, "Map Frame");
    let x = if boxed.x + boxed.w / 2.0 > map.x + map.w / 2.0 { boxed.x - 5.5 } else { boxed.x + boxed.w + 0.5 };
    for element in elements {
        s.run("layout.update", &json!({"element": element, "x": x, "y": boxed.y, "w": 5.0, "h": 5.0})).unwrap();
    }
}

/// The scale box after a longer text and another scale, and what the notices said.
fn grow(s: &mut Session) -> (Element, Vec<String>) {
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id(s, "Scale"), "text": "Escala aproximada da folha {scale}"})).unwrap();
    s.run("layout.update", &json!({"element": id(s, "Map Frame"), "scale": 30_000_000.0})).unwrap();
    let said = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    (find(s, "Scale Box").clone(), said)
}

/// Grows the box `boxed` with `elements` beside it and checks it stayed as it was, giving what the
/// notices said.
fn grow_over(s: &mut Session, boxed: &Element, elements: &[u32]) -> Vec<String> {
    beside(s, boxed, elements);
    let (after, said) = grow(s);
    assert_eq!((after.id, after.x, after.w), (boxed.id, boxed.x, boxed.w), "the box stays as it was");
    said
}

fn said(notices: &[String], what: &str) {
    let want = format!("would now cover the {what}");
    assert!(notices.iter().any(|t| t.contains(&want)), "{want} not in {notices:?}");
}

fn grew_over_no_one(s: &mut Session, boxed: &Element) {
    let (after, said) = grow(s);
    assert!(after.w > boxed.w, "the box grew from {} mm", boxed.w);
    assert!(!said.iter().any(|t| t.contains("would now cover")), "nothing said: {said:?}");
}

/// The scale box stays off the legend box under its own name, and under one its user gives it: a
/// renamed box hugging its legend is still the legend's box (#4398, #4406).
#[test]
fn a_scale_box_measured_again_stays_off_the_legend_box_however_named() {
    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    let legend_box = id(&s, "Legend Box");
    said(&grow_over(&mut s, &boxed, &[legend_box]), "legend");

    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    let (legend_box, legend) = (id(&s, "Legend Box"), id(&s, "Legend"));
    s.run("layout.update", &json!({"element": legend_box, "name": "Key"})).unwrap();
    said(&grow_over(&mut s, &boxed, &[legend_box, legend]), "key");
}

/// A legend and the box round it, each turned a quarter about its own centre, are kept clear of
/// even with uneven margins: the box is read in its own turned frame (#4406).
#[test]
fn a_scale_box_measured_again_stays_off_a_turned_box_hugging_its_legend() {
    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    // The legend at (20, 20) 10 mm square, the box round it at (17.5, 20.5) 15 by 12 mm, both turned
    // a quarter: their drawn margins are 1, 1, 1 and 4 mm, and each turns about its own centre.
    let (tx, ty) = (boxed.x - 32.0, boxed.y - 31.0);
    let legend = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": legend, "x": 20.0 + tx, "y": 20.0 + ty, "w": 10.0, "h": 10.0, "rotation": 90.0})).unwrap();
    let key = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": key, "name": "Key", "x": 17.5 + tx, "y": 20.5 + ty, "w": 15.0, "h": 12.0, "rotation": 90.0}))
        .unwrap();
    // The box grows into the 4 mm margin only: the legend itself stays above it.
    let (after, notices) = grow(&mut s);
    assert_eq!((after.x, after.w), (boxed.x, boxed.w), "the box stays as it was");
    said(&notices, "key");
}

/// A surround exactly the reach out, turned with its legend, is still the legend's box after the
/// turn and the unturn round it: a rounding past 4 mm must not lose it (#4406).
#[test]
fn a_scale_box_measured_again_stays_off_a_turned_box_exactly_the_reach_out() {
    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    // The legend at (118.7, 50) 10 mm square and the box round it at (114.7, 46) 18 mm square: 4 mm
    // clear on every side, both turned 30° about their common centre.
    let legend = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": legend, "x": 118.7, "y": 50.0, "w": 10.0, "h": 10.0, "rotation": 30.0})).unwrap();
    let own = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run(
        "layout.update",
        &json!({"element": own, "name": "Frame Of Mine", "x": 114.7, "y": 46.0, "w": 18.0, "h": 18.0, "rotation": 30.0}),
    )
    .unwrap();
    // The scale bar's box brought over it, its bottom edge in the surround's 4 mm margin: a longer
    // text and another scale make it grow into the surround.
    for element in [id(&s, "Scale Box"), id(&s, "Scale Bar"), id(&s, "Scale")] {
        s.run("layout.update", &json!({"element": element, "x": 137.0, "y": 63.0})).unwrap();
    }
    let (after, notices) = grow(&mut s);
    assert_eq!((after.x, after.w), (137.0, boxed.w), "the box stays as it was");
    said(&notices, "frame of mine");
}

/// A numbered copy of the legend box is still a legend's box (#4406), and so is a copy of the copy,
/// numbered again.
#[test]
fn a_scale_box_measured_again_stays_off_a_copy_of_the_legend_box() {
    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    let copy = s.run("layout.duplicateElement", &json!({"element": id(&s, "Legend Box")})).unwrap();
    assert_eq!(copy["name"], "Legend Box 2");
    let copy = copy["element"].as_u64().unwrap() as u32;
    said(&grow_over(&mut s, &boxed, &[copy]), "legend 2");

    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    let copy = s.run("layout.duplicateElement", &json!({"element": id(&s, "Legend Box")})).unwrap()["element"].as_u64().unwrap() as u32;
    let twice = s.run("layout.duplicateElement", &json!({"element": copy})).unwrap();
    assert_eq!(twice["name"], "Legend Box 2 2");
    let twice = twice["element"].as_u64().unwrap() as u32;
    said(&grow_over(&mut s, &boxed, &[twice]), "legend 2 2");
}

/// A rectangle of the user's own is no legend's box: the box is measured again over it as it
/// always was, and nothing is said (#4406).
#[test]
fn a_scale_box_measured_again_grows_over_a_plain_rectangle() {
    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    let own = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": own, "name": "Frame Of Mine"})).unwrap();
    assert_eq!(find(&s, "Frame Of Mine").id, own);
    beside(&mut s, &boxed, &[own]);
    grew_over_no_one(&mut s, &boxed);
}

/// A frame of the user's own drawn round the legend, 30 mm clear of it on every side, is no
/// legend's box either: the box is measured again over it (#4406).
#[test]
fn a_scale_box_measured_again_grows_over_a_frame_drawn_round_the_legend() {
    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    let page_h = s.project.layouts.last().unwrap().height;
    // Its right edge a millimetre into the width the box grows to, and its top and bottom round the
    // box's row: a frame over the map, drawn round a legend 30 mm inside it on every side.
    let (right, top) = (boxed.x - 1.0, (boxed.y - 130.0).max(5.0));
    let bottom = (boxed.y + boxed.h + 10.0).min(page_h - 2.0);
    let (fx, fy, fw, fh) = (right - 100.0, top, 100.0, bottom - top);
    let legend = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": legend, "x": fx + 30.0, "y": fy + 30.0, "w": fw - 60.0, "h": fh - 60.0})).unwrap();
    let own = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": own, "name": "Frame Of Mine", "x": fx, "y": fy, "w": fw, "h": fh})).unwrap();
    grew_over_no_one(&mut s, &boxed);
}

/// A locator is a frame that outlines another, so a renamed one and a numbered copy are kept clear
/// of too (#4406), as the original is: the name keeps a copy one when its outline is removed.
#[test]
fn a_scale_box_measured_again_stays_off_a_locator_however_named_or_copied() {
    for name in ["Locator", "Detail"] {
        let (mut s, _) = sheet(json!({"locator": "inset"}));
        let boxed = narrow(&mut s);
        let locator = id(&s, "Locator");
        if name != "Locator" {
            s.run("layout.update", &json!({"element": locator, "name": name})).unwrap();
        }
        said(&grow_over(&mut s, &boxed, &[locator]), &name.to_lowercase());
    }

    let (mut s, _) = sheet(json!({"locator": "inset"}));
    let boxed = narrow(&mut s);
    let copy = s.run("layout.duplicateElement", &json!({"element": id(&s, "Locator")})).unwrap();
    assert_eq!(copy["name"], "Locator 2");
    said(&grow_over(&mut s, &boxed, &[copy["element"].as_u64().unwrap() as u32]), "locator 2");

    let (mut s, _) = sheet(json!({"locator": "inset"}));
    let boxed = narrow(&mut s);
    let copy = s.run("layout.duplicateElement", &json!({"element": id(&s, "Locator")})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": copy, "extentIndicator": false})).unwrap();
    said(&grow_over(&mut s, &boxed, &[copy]), "locator 2");
}

/// A frame a file saves with its outline only in `more_extents`, its first empty, is a locator too
/// (#3394, #4406), renamed so only its kind can say so.
#[test]
fn a_scale_box_measured_again_stays_off_a_frame_outlined_through_more_extents() {
    let (mut s, _) = sheet(json!({"locator": "inset"}));
    let boxed = narrow(&mut s);
    let locator = id(&s, "Locator");
    let li = s.project.layouts.len() - 1;
    if let Some(ElementKind::MapFrame { extent_of, more_extents, .. }) =
        s.project.layouts.get_mut(li).and_then(|l| l.element_mut(locator)).map(|e| &mut e.kind)
    {
        more_extents.extend(extent_of.take().map(|of| ExtentIndicator {
            of,
            color: rustgis_map::layout::INDICATOR_COLOR,
            width: rustgis_map::layout::INDICATOR_WIDTH,
            fill: None,
        }));
    }
    let kind = &s.project.layouts[li].element(locator).unwrap().kind;
    let ElementKind::MapFrame { extent_of, more_extents, .. } = kind else { panic!("a frame") };
    assert_eq!((*extent_of, more_extents.len()), (None, 1), "outlined only through more_extents");
    s.run("layout.update", &json!({"element": locator, "name": "Detail"})).unwrap();
    said(&grow_over(&mut s, &boxed, &[locator]), "detail");
}

/// An element of another kind named as one a publication places over its map is kept clear of, as
/// its name always did (#4406): here an ellipse named as the north arrow.
#[test]
fn a_scale_box_measured_again_stays_off_another_kind_named_north_arrow() {
    let (mut s, _) = sheet(json!({"northArrow": "none"}));
    let boxed = narrow(&mut s);
    let arrow = s.run("layout.addElement", &json!({"kind": "ellipse"})).unwrap()["element"].as_u64().unwrap() as u32;
    s.run("layout.update", &json!({"element": arrow, "name": "North Arrow"})).unwrap();
    said(&grow_over(&mut s, &boxed, &[arrow]), "north arrow");
}

/// A legend with no box round it is kept clear of by its kind (#4406).
#[test]
fn a_scale_box_measured_again_stays_off_a_legend_without_a_box() {
    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    let legend = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap() as u32;
    said(&grow_over(&mut s, &boxed, &[legend]), "legend 2");
}

/// A box with nothing near it is measured again and says nothing: the keep-clear rule holds the
/// box only where it would newly cover one of them.
#[test]
fn a_scale_box_measured_again_says_nothing_it_leaves_clear() {
    let (mut s, _) = sheet(json!({}));
    let boxed = narrow(&mut s);
    grew_over_no_one(&mut s, &boxed);
}
