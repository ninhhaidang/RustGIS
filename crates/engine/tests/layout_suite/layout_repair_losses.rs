//! What reading a layout repairs is said with a loss code, from a layout file and from a project
//! (#3756).

use super::*;
use rustgis_data::loss::LossCode;
use rustgis_map::layout::{ElementKind, FrameShape};

/// A session with a map layout, and that layout as JSON.
fn with_layout() -> (Session, Value) {
    let mut s = world();
    s.run("layout.new", &json!({"template": "map"})).unwrap();
    let layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    (s, layout)
}

/// The code and text of each notice carrying one.
fn losses<'a>(notices: impl IntoIterator<Item = &'a rustgis_engine::Notice>) -> Vec<(LossCode, String)> {
    notices.into_iter().filter_map(|n| n.loss().map(|code| (code, n.text.clone()))).collect()
}

fn codes(said: &[(LossCode, String)]) -> Vec<&'static str> {
    said.iter().map(|(code, _)| code.spec().id).collect()
}

fn imported(s: &mut Session, layout: &Value) -> Vec<(LossCode, String)> {
    let mark = s.notice_mark();
    s.run("layout.import", &json!({"text": layout.to_string()})).unwrap();
    losses(s.notices_since(mark))
}

/// The project of `s` with `layouts` in place of its own.
fn project_with(s: &Session, layouts: Vec<Value>) -> String {
    let mut project = serde_json::to_value(&s.project).unwrap();
    project["layouts"] = Value::Array(layouts);
    project.to_string()
}

/// What importing `layout` says, checked to be what opening its project says, both at the start
/// of a session and with `project.openText`.
fn said_by_every_read(layout: Value) -> Vec<(LossCode, String)> {
    let (mut s, _) = with_layout();
    let project = project_with(&s, vec![layout.clone()]);
    let on_import = imported(&mut s, &layout);
    let at_start = losses(&new_session(Project::from_json(&project).unwrap()).notices);
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": project})).unwrap();
    let reopened = losses(s.notices_since(mark));
    assert_eq!(codes(&at_start), codes(&on_import), "{at_start:?}");
    assert_eq!(codes(&reopened), codes(&on_import), "{reopened:?}");
    on_import
}

fn element_of<'a>(layout: &'a mut Value, kind: &str) -> &'a mut Value {
    layout["elements"].as_array_mut().unwrap().iter_mut().find(|e| e["kind"].get(kind).is_some()).unwrap()
}

#[test]
fn a_sound_layout_says_no_loss() {
    let (_, layout) = with_layout();
    assert_eq!(said_by_every_read(layout), []);
}

#[test]
fn a_value_brought_into_range_is_a_repair() {
    let (_, mut layout) = with_layout();
    element_of(&mut layout, "Legend")["w"] = json!(99999);
    let said = said_by_every_read(layout);
    assert_eq!(codes(&said), ["changed.repaired"], "{said:?}");
    assert!(said[0].1.contains("1 layout element(s) with a value out of range"), "{said:?}");
}

#[test]
fn an_adjusted_page_and_mgrs_labels_turned_off_are_repairs() {
    let (_, mut page) = with_layout();
    page["width"] = json!(1);
    let said = said_by_every_read(page);
    assert!(said.iter().any(|(code, text)| code.spec().id == "changed.repaired" && text.contains("page size")), "{said:?}");

    let (mut s, _) = with_layout();
    let frame = s.project.layouts[0].elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    s.run("layout.update", &json!({"element": frame, "grid": {"kind": "graticule"}})).unwrap();
    let mut layout = serde_json::to_value(&s.project.layouts[0]).unwrap();
    element_of(&mut layout, "MapFrame")["kind"]["MapFrame"]["grid"]["mgrs"] = json!(true);
    let said = said_by_every_read(layout);
    assert!(said.iter().any(|(code, text)| code.spec().id == "changed.repaired" && text.contains("MGRS")), "{said:?}");
}

#[test]
fn a_name_cut_to_its_limit_is_a_cut() {
    let (_, mut layout) = with_layout();
    element_of(&mut layout, "Legend")["name"] = json!("n".repeat(10_000));
    let said = said_by_every_read(layout);
    // An over-long name counts the element as repaired too, as the notices have always said.
    assert_eq!(codes(&said), ["changed.repaired", "changed.cut"], "{said:?}");
}

/// `layout`'s legend repeated until it holds `count` elements.
fn filled(mut layout: Value, count: usize) -> Value {
    let legend = element_of(&mut layout, "Legend").clone();
    let elements = layout["elements"].as_array_mut().unwrap();
    let top = elements.iter().filter_map(|e| e["id"].as_u64()).max().unwrap();
    for id in (top + 1..).take(count - elements.len()) {
        let mut e = legend.clone();
        e["id"] = json!(id);
        elements.push(e);
    }
    layout
}

#[test]
fn elements_past_the_limit_are_dropped_as_over_the_limit() {
    let (_, layout) = with_layout();
    let said = said_by_every_read(filled(layout, 501));
    assert_eq!(codes(&said), ["dropped.over-limit"], "{said:?}");
    assert!(said[0].1.contains("1 layout element(s) beyond the 500"), "{said:?}");
}

#[test]
fn elements_and_a_map_series_without_their_frame_are_dropped_references() {
    let (_, mut layout) = with_layout();
    element_of(&mut layout, "Legend")["kind"]["Legend"]["frame"] = json!(9999);
    let said = said_by_every_read(layout);
    assert_eq!(codes(&said), ["dropped.reference"], "{said:?}");
    assert!(said[0].1.contains("1 layout element(s) tied to a missing map frame"), "{said:?}");

    let (_, mut layout) = with_layout();
    layout["series"] = json!({"layer": "World", "frame": 9999});
    let said = said_by_every_read(layout);
    assert_eq!(codes(&said), ["dropped.reference"], "{said:?}");
    assert!(said[0].1.contains("map series"), "{said:?}");
}

#[test]
fn each_reason_an_element_is_removed_for_is_counted_apart() {
    let (_, mut layout) = with_layout();
    element_of(&mut layout, "Legend")["kind"]["Legend"]["frame"] = json!(9999);
    // The first legend, orphaned, is within the limit; the one element past it is a sound one.
    let mut layout = filled(layout, 501);
    let elements = layout["elements"].as_array_mut().unwrap();
    let frame = elements.iter().find(|e| e["kind"].get("MapFrame").is_some()).unwrap()["id"].clone();
    let orphan = elements.iter().position(|e| e["kind"].get("Legend").is_some()).unwrap();
    for (i, e) in elements.iter_mut().enumerate() {
        if i != orphan && e["kind"].get("Legend").is_some() {
            e["kind"]["Legend"]["frame"] = frame.clone();
        }
    }
    let said = said_by_every_read(layout);
    assert_eq!(codes(&said), ["dropped.over-limit", "dropped.reference"], "{said:?}");
    assert!(said.iter().all(|(_, text)| text.contains(": 1 layout element(s)")), "{said:?}");
}

#[test]
fn layouts_past_the_limit_are_dropped_as_over_the_limit() {
    let (s, layout) = with_layout();
    let layouts = (0..201)
        .map(|i| {
            let mut l = layout.clone();
            l["name"] = json!(format!("Layout {i}"));
            l
        })
        .collect();
    let opened = new_session(Project::from_json(&project_with(&s, layouts)).unwrap());
    let said = losses(&opened.notices);
    assert_eq!(codes(&said), ["dropped.over-limit"], "{said:?}");
    assert!(said[0].1.contains("1 layout(s) beyond the 200"), "{said:?}");
}

#[test]
fn maps_imported_from_a_project_say_nothing_of_its_layouts() {
    let (mut s, mut layout) = with_layout();
    element_of(&mut layout, "Legend")["w"] = json!(99999);
    let project = project_with(&s, vec![layout]);
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": project.clone()})).unwrap();
    assert_eq!(losses(s.notices_since(mark)), []);
    // The same text does say its repair when it opens, so the silence above is the import's.
    let opened = new_session(Project::from_json(&project).unwrap());
    assert_eq!(codes(&losses(&opened.notices)), ["changed.repaired"]);
}

#[test]
fn an_import_inside_a_script_keeps_the_code() {
    let (mut s, mut layout) = with_layout();
    element_of(&mut layout, "Legend")["w"] = json!(99999);
    let mark = s.notice_mark();
    s.run("script.run", &json!({"script": format!("layout.import {}", json!({"text": layout.to_string()}))})).unwrap();
    assert_eq!(codes(&losses(s.notices_since(mark))), ["changed.repaired"]);
}

#[test]
fn the_repair_notices_are_translatable() {
    let (mut s, mut layout) = with_layout();
    element_of(&mut layout, "Legend")["w"] = json!(99999);
    let mark = s.notice_mark();
    s.run("layout.import", &json!({"text": layout.to_string()})).unwrap();
    let notice = s.notices_since(mark).iter().find(|n| n.loss().is_some()).unwrap();
    let said = notice.translated(|key, _| format!("<{key}>")).unwrap();
    assert!(said.starts_with("<{name}: {n} layout element(s) with a value out of range"), "{said}");
}

#[test]
fn a_list_cut_to_its_limit_is_a_cut() {
    let (mut s, _) = with_layout();
    for e in &mut s.project.layouts[0].elements {
        if let ElementKind::MapFrame { shape, .. } = &mut e.kind {
            *shape = FrameShape::Polygon((0..10_001).map(|i| (f64::from(i % 100) / 100.0, f64::from(i / 100 % 100) / 100.0)).collect());
        }
    }
    let said = said_by_every_read(serde_json::to_value(&s.project.layouts[0]).unwrap());
    assert!(codes(&said).contains(&"changed.cut"), "{said:?}");
}

#[test]
fn a_reference_cleared_from_a_kept_element_is_a_repair() {
    let (_, mut layout) = with_layout();
    element_of(&mut layout, "MapFrame")["kind"]["MapFrame"]["extent_of"] = json!(9999);
    let said = said_by_every_read(layout);
    assert_eq!(codes(&said), ["changed.repaired"], "{said:?}");
}

#[test]
fn a_frame_shown_another_map_for_a_missing_one_is_a_repair() {
    let (mut s, mut layout) = with_layout();
    element_of(&mut layout, "MapFrame")["kind"]["MapFrame"]["map"] = json!("Nowhere");
    let said = imported(&mut s, &layout);
    assert_eq!(codes(&said), ["changed.repaired"], "{said:?}");
    assert!(said[0].1.contains("1 map frame(s) showing a map this project lacks"), "{said:?}");
}

#[test]
fn an_imported_layout_name_cut_to_its_limit_is_a_cut() {
    let (mut s, mut layout) = with_layout();
    layout["name"] = json!("n".repeat(1_000));
    let said = imported(&mut s, &layout);
    assert_eq!(codes(&said), ["changed.cut"], "{said:?}");
}

/// What opening the project of a map layout says as losses, `edit` made to its text.
fn opened_with(edit: impl FnOnce(&mut Value)) -> Vec<(LossCode, String)> {
    let (s, _) = with_layout();
    let mut project = serde_json::to_value(&s.project).unwrap();
    edit(&mut project);
    losses(&new_session(Project::from_json(&project.to_string()).unwrap()).notices)
}

#[test]
fn an_unusable_environment_or_graticule_value_left_out_is_a_dropped_value() {
    for (crs, cell, what) in [(json!("LonLat"), 250.0, "environment's coordinate system"), (json!({"Epsg": 32616}), -5.0, "cell size")] {
        let said = opened_with(|p| p["gp_env"] = json!({"projected": {"crs": crs, "cell_size": cell}}));
        assert_eq!(codes(&said), ["dropped.value"], "{said:?}");
        assert!(said[0].1.contains(what), "{said:?}");
    }
    let said = opened_with(|p| p["maps"][0]["graticule_crs"] = json!("EPSG:4326"));
    assert_eq!(codes(&said), ["dropped.value"], "{said:?}");
    assert!(said[0].1.contains("measured graticule"), "{said:?}");
}

#[test]
fn maps_past_the_import_limit_are_dropped_as_over_the_limit() {
    let (mut s, _) = with_layout();
    let mut project = s.project.clone();
    project.layouts.clear();
    project.maps = (0..101)
        .map(|i| {
            let mut m = s.project.maps[0].clone();
            m.name = format!("Imported {i}");
            m
        })
        .collect();
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": serde_json::to_string(&project).unwrap()})).unwrap();
    let said = losses(s.notices_since(mark));
    assert_eq!(codes(&said), ["dropped.over-limit"], "{said:?}");
    assert!(said[0].1.contains("1 map(s) beyond the import limit"), "{said:?}");
}

#[test]
fn the_count_of_layouts_past_the_ones_named_is_translatable() {
    let (s, mut layout) = with_layout();
    element_of(&mut layout, "Legend")["w"] = json!(99999);
    let layouts = (0..4)
        .map(|i| {
            let mut l = layout.clone();
            l["name"] = json!(format!("Layout {i}"));
            l
        })
        .collect();
    let opened = new_session(Project::from_json(&project_with(&s, layouts)).unwrap());
    let notice = opened.notices.iter().find(|n| n.loss().is_some()).unwrap();
    assert!(notice.text.contains("(in \"Layout 0\", \"Layout 1\", \"Layout 2\" and 1 more)"), "{}", notice.text);
    let said = notice.translated(|key, args| format!("<{key}>{}", args.iter().map(|(_, v)| *v).collect::<String>())).unwrap();
    assert!(said.contains("<{names} and {n} more>"), "{said}");
}

/// The kinds of element that take a font name; the map template holds one of each.
const FONTED: [&str; 4] = ["Text", "NorthArrow", "ScaleBar", "Legend"];

/// `layout` with `name` as the font name of one element of each of `kinds`.
fn fonted(mut layout: Value, kinds: &[&str], name: &Value) -> Value {
    for kind in kinds {
        element_of(&mut layout, kind)["kind"][*kind]["font_name"] = name.clone();
    }
    layout
}

/// The font name each fonted element of the layout last imported into `s` was read with.
fn font_names(s: &Session) -> Vec<Option<&str>> {
    let layout = s.project.layouts.last().unwrap();
    layout
        .elements
        .iter()
        .filter_map(|e| match &e.kind {
            ElementKind::Text { font_name, .. }
            | ElementKind::NorthArrow { font_name, .. }
            | ElementKind::ScaleBar { font_name, .. }
            | ElementKind::Legend { font_name, .. } => Some(font_name.as_deref()),
            _ => None,
        })
        .collect()
}

#[test]
fn a_font_name_that_is_not_text_is_a_dropped_value() {
    for damaged in [json!(5), json!([1]), json!({})] {
        let (mut s, layout) = with_layout();
        let layout = fonted(layout, &FONTED, &damaged);
        let said = said_by_every_read(layout.clone());
        assert_eq!(codes(&said), ["dropped.value"], "{damaged}: {said:?}");
        assert!(said[0].1.contains("4 layout element(s) with a font name") && said[0].1.contains("Layout"), "{said:?}");
        imported(&mut s, &layout);
        assert!(font_names(&s).iter().all(Option::is_none), "{damaged}");
    }
}

#[test]
fn a_missing_or_blank_font_name_says_nothing() {
    let (_, sound) = with_layout();
    assert_eq!(said_by_every_read(sound.clone()), []);
    for blank in [Value::Null, json!(""), json!("  ")] {
        let (mut s, _) = with_layout();
        let layout = fonted(sound.clone(), &FONTED, &blank);
        assert_eq!(said_by_every_read(layout.clone()), [], "{blank}");
        imported(&mut s, &layout);
        assert!(font_names(&s).iter().all(Option::is_none), "{blank}");
    }
}

#[test]
fn a_font_name_is_kept_trimmed_without_a_word() {
    for (given, kept) in [(" Arial ".to_string(), "Arial".to_string()), ("é".repeat(128), "é".repeat(128))] {
        let (mut s, layout) = with_layout();
        let layout = fonted(layout, &["Legend"], &json!(given));
        assert_eq!(said_by_every_read(layout.clone()), [], "{given}");
        imported(&mut s, &layout);
        assert!(font_names(&s).contains(&Some(kept.as_str())), "{:?}", font_names(&s));
    }
}

#[test]
fn a_font_name_too_long_or_with_control_characters_is_a_dropped_value() {
    for damaged in ["n".repeat(129), "Ar\u{1}ial".to_string()] {
        let (mut s, layout) = with_layout();
        let layout = fonted(layout, &["Legend"], &json!(damaged));
        let said = said_by_every_read(layout.clone());
        assert_eq!(codes(&said), ["dropped.value"], "{said:?}");
        assert!(said[0].1.contains("1 layout element(s) with a font name"), "{said:?}");
        imported(&mut s, &layout);
        assert!(font_names(&s).iter().all(Option::is_none), "{:?}", font_names(&s));
    }
}

#[test]
fn a_project_saved_after_a_damaged_font_name_opens_without_a_word() {
    let (mut s, layout) = with_layout();
    imported(&mut s, &fonted(layout, &FONTED, &json!(5)));
    let saved = serde_json::to_string(&s.project).unwrap();
    assert_eq!(losses(&new_session(Project::from_json(&saved).unwrap()).notices), []);
}

#[test]
fn a_read_that_fails_leaves_no_font_name_counted_for_the_next() {
    let (mut s, sound) = with_layout();
    let mut broken = fonted(sound.clone(), &["Text"], &json!(5));
    element_of(&mut broken, "Legend")["w"] = json!("wide");
    assert!(s.run("layout.import", &json!({"text": broken.to_string()})).is_err());
    assert_eq!(imported(&mut s, &sound), []);
}

#[test]
fn a_saved_project_with_damaged_font_names_opens_saying_so() {
    let project = Project::from_json(include_str!("../../../../schema/fixtures/layout_damaged_font.rgis")).unwrap();
    let said = losses(&new_session(project).notices);
    assert_eq!(codes(&said), ["dropped.value"], "{said:?}");
    assert!(said[0].1.contains("4 layout element(s) with a font name") && said[0].1.contains("\"Fonts\""), "{said:?}");
}

#[test]
fn an_element_removed_with_a_damaged_font_name_is_only_said_as_removed() {
    let (_, mut layout) = with_layout();
    let legend = element_of(&mut layout, "Legend");
    legend["kind"]["Legend"]["frame"] = json!(9999);
    legend["kind"]["Legend"]["font_name"] = json!(5);
    assert_eq!(codes(&said_by_every_read(layout)), ["dropped.reference"]);

    let (_, layout) = with_layout();
    let mut layout = filled(layout, 501);
    layout["elements"].as_array_mut().unwrap().last_mut().unwrap()["kind"]["Legend"]["font_name"] = json!(5);
    assert_eq!(codes(&said_by_every_read(layout)), ["dropped.over-limit"]);
}

#[test]
fn only_the_layout_with_a_damaged_font_name_is_named_and_only_once() {
    let (mut s, sound) = with_layout();
    let mut damaged = fonted(sound.clone(), &["Legend"], &json!(5));
    damaged["name"] = json!("Damaged");
    let project = project_with(&s, vec![damaged, sound]);
    let mark = s.notice_mark();
    s.run("project.openText", &json!({"text": project})).unwrap();
    let said = losses(s.notices_since(mark));
    assert_eq!(codes(&said), ["dropped.value"], "{said:?}");
    assert!(said[0].1.contains("1 layout element(s) with a font name") && said[0].1.contains("(in \"Damaged\")"), "{said:?}");
    // Importing maps runs the layouts' repair again.
    let mark = s.notice_mark();
    s.run("map.import", &json!({"text": project})).unwrap();
    assert_eq!(losses(s.notices_since(mark)), []);
}
