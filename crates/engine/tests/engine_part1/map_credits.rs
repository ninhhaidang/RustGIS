//! A map export whose view is narrower than its credits says so (#3581).

use crate::common::credit_fixture::{Dir, credited, credited_with};
use crate::common::world;
use rustgis_engine::Session;
use serde_json::{Value, json};

/// The notice, with the points the credit overruns by as `N` ([`credits_said`] writes it so).
const SAID: &str = "the map's credits are N points wider than the picture, so their ends are cut off; fewer credited layers, or a wider picture, would show them whole";

/// What the notices since `mark` say of the map's credits, each with its overrun written as `N`.
fn credits_said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().filter_map(|n| overrun(&n.text).map(|(said, _)| said)).collect()
}

/// A tile-credit notice with its overrun in points written as `N`, and that overrun.
fn overrun(text: &str) -> Option<(String, u32)> {
    let at = text.find("the map's credits are ")? + "the map's credits are ".len();
    let (points, tail) = text.get(at..)?.split_once(' ')?;
    let tail = tail.replacen("point wider", "points wider", 1);
    Some((format!("{}N {tail}", &text[..at]), points.parse().ok()?))
}

/// What `share.exportMap` to `name` at a view `width` points wide and `dpi` says of the map's credits.
fn exported_at(s: &mut Session, dir: &Dir, name: &str, width: f64, dpi: f64) -> Vec<String> {
    let mark = s.notice_mark();
    s.run("share.exportMap", &json!({"path": dir.0.join(name), "width": width, "height": 100, "dpi": dpi})).unwrap();
    credits_said(s, mark)
}

fn exported(s: &mut Session, dir: &Dir, name: &str, width: f64) -> Vec<String> {
    exported_at(s, dir, name, width, 72.0)
}

#[test]
fn an_export_narrower_than_its_credit_says_so() {
    let dir = Dir::new("map-narrow");
    let mut s = credited(&dir);
    let said = exported(&mut s, &dir, "m.png", 100.0);
    assert_eq!(said, [format!("{}: {SAID}", dir.0.join("m.png").display())]);
}

#[test]
fn an_export_that_holds_its_credit_says_nothing() {
    let dir = Dir::new("map-whole");
    let mut s = credited(&dir);
    assert_eq!(exported(&mut s, &dir, "m.png", 800.0), Vec::<String>::new());
}

/// The canvas is measured in points, however many pixels a point has: the same view says the same
/// overrun at 72 and at 144 DPI, and one that fits in points doesn't say it at a DPI whose pixels
/// alone would be more than the credit.
#[test]
fn the_credit_is_measured_in_points_at_any_dpi() {
    let dir = Dir::new("map-dpi");
    let mut s = credited(&dir);
    let points = |s: &mut Session, name: &str, width: f64, dpi: f64| {
        let mark = s.notice_mark();
        s.run("share.exportMap", &json!({"path": dir.0.join(name), "width": width, "height": 100, "dpi": dpi})).unwrap();
        s.notices_since(mark).iter().find_map(|n| overrun(&n.text).map(|(_, p)| p))
    };
    let low = points(&mut s, "low.png", 100.0, 72.0);
    assert!(low.is_some());
    assert_eq!(points(&mut s, "high.png", 100.0, 144.0), low);
    assert_eq!(points(&mut s, "wide.png", 800.0, 300.0), None);
}

#[test]
fn the_map_pdf_that_holds_its_credit_says_nothing() {
    let dir = Dir::new("map-pdf-whole");
    let mut s = credited(&dir);
    s.view_size = (800.0, 100.0);
    let mark = s.notice_mark();
    s.run("share.exportMap", &json!({"path": dir.0.join("map.pdf")})).unwrap();
    assert_eq!(credits_said(&s, mark), Vec::<String>::new());
}

#[test]
fn an_export_without_tile_layers_says_nothing() {
    let dir = Dir::new("map-plain");
    let mut s = world();
    assert_eq!(exported(&mut s, &dir, "m.png", 100.0), Vec::<String>::new());
}

#[test]
fn the_map_pdf_narrower_than_its_credit_says_so() {
    let dir = Dir::new("map-pdf");
    let mut s = credited(&dir);
    s.view_size = (100.0, 100.0);
    let mark = s.notice_mark();
    let path = dir.0.join("map.pdf").display().to_string();
    s.run("share.exportMap", &json!({"path": path})).unwrap();
    assert_eq!(credits_said(&s, mark), [format!("{path}: {SAID}")]);
}

#[test]
fn the_map_image_narrower_than_its_credit_says_so() {
    let dir = Dir::new("map-image");
    let mut s = credited(&dir);
    let mark = s.notice_mark();
    rustgis_engine::cmd::share::map_png(&mut s, Some(100.0), Some(100.0), None).unwrap();
    assert_eq!(credits_said(&s, mark), [format!("The map image: {SAID}")]);
}

#[test]
fn many_frames_say_it_once() {
    let dir = Dir::new("map-frames");
    let mut s = credited(&dir);
    let view = rustgis_render::View { width: 100.0, height: 100.0, pixels_per_point: 1.0, camera: s.map().camera, sky: false };
    let (_, said) = rustgis_render::shadows_said(|| {
        for _ in 0..3 {
            rustgis_render::render_png(s.map_mut(), &view).unwrap();
        }
    });
    assert_eq!(said.notices.iter().filter(|n| n.contains("map's credits")).count(), 1, "{:?}", said.notices);
}

/// An animation draws a frame for each step of each move, and says it once, not once a frame.
#[test]
fn an_animation_says_it_once() {
    let dir = Dir::new("map-animation");
    let mut s = credited(&dir);
    s.run("animation.add", &Value::Null).unwrap();
    s.run("map.goToXY", &json!({"lon": 2.35, "lat": 48.85, "scale": 4_000_000})).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    let mark = s.notice_mark();
    s.run("animation.export", &json!({"path": dir.0.join("a.zip"), "fps": 5, "width": 100, "height": 100})).unwrap();
    assert_eq!(credits_said(&s, mark), [format!("The animation: {SAID}")]);
}

/// Animation export writes a zip of PNG frames, so a name that isn't a zip is refused before any frame is drawn.
#[test]
fn an_animation_export_refuses_a_name_that_is_not_a_zip() {
    let dir = Dir::new("map-animation-name");
    let mut s = credited(&dir);
    s.run("animation.add", &Value::Null).unwrap();
    s.run("map.goToXY", &json!({"lon": 2.35, "lat": 48.85, "scale": 4_000_000})).unwrap();
    s.run("animation.add", &json!({"seconds": 1})).unwrap();
    for name in ["a.mp4", "a.gif"] {
        let path = dir.0.join(name);
        let err = s.run("animation.export", &json!({"path": path, "fps": 5, "width": 100, "height": 100})).unwrap_err();
        assert!(err.contains("must end in .zip"), "{err}");
        assert!(!path.exists(), "{name} was written");
    }
    let upper = dir.0.join("A.ZIP");
    s.run("animation.export", &json!({"path": upper, "fps": 5, "width": 100, "height": 100})).unwrap();
    assert!(upper.exists());
}

/// The project thumbnail is a fixed 240 × 160 picture the credit can't fit, and says so.
#[test]
fn the_project_thumbnail_says_it_too() {
    let dir = Dir::new("map-thumbnail");
    let mut s = credited(&dir);
    let mark = s.notice_mark();
    s.run("project.thumbnail", &json!({"create": true})).unwrap();
    assert_eq!(credits_said(&s, mark), [format!("The map image: {SAID}")]);
}

/// The notice says by how many points the credit is wider than the picture: 50 points less width,
/// 50 points more overrun (each rounded to a point).
#[test]
fn the_notice_says_how_far_the_credit_overruns() {
    let dir = Dir::new("map-overrun");
    let mut s = credited(&dir);
    let points = |s: &mut Session, name: &str, width: f64| {
        let mark = s.notice_mark();
        s.run("share.exportMap", &json!({"path": dir.0.join(name), "width": width, "height": 100, "dpi": 72})).unwrap();
        s.notices_since(mark).iter().find_map(|n| overrun(&n.text).map(|(_, p)| p)).unwrap()
    };
    let (narrow, wide) = (points(&mut s, "narrow.png", 100.0), points(&mut s, "wide.png", 150.0));
    assert!(narrow > 50, "{narrow}");
    assert!((i64::from(narrow) - i64::from(wide) - 50).abs() <= 1, "{narrow} and {wide}");
}

/// A tile source's credit with line breaks is drawn as one line: tile sources collapse every run of
/// white space to one space (`plain_text`), so its width is that of the whole credit, and the notice
/// says so when that whole doesn't fit. (One typed on a layer keeps its breaks: see the render
/// test `a_credit_with_line_breaks_is_as_wide_as_its_widest_line`.)
#[test]
fn a_tile_sources_credit_with_line_breaks_is_one_line() {
    let line = "© A provider whose credit has lines";
    let dir = Dir::new("map-lines");
    let mut s = credited_with(&dir, &[line; 8].join("\n"));
    // Each line fits 300 points; the eight of them, drawn as one line, don't.
    assert_eq!(exported(&mut s, &dir, "cut.png", 300.0).len(), 1);
    assert_eq!(exported(&mut s, &dir, "whole.png", 2000.0), Vec::<String>::new());
}
