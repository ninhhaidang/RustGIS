//! `publication_preview` (#3475): the sheet `layout.publication` would make, the project left
//! as it was.

use super::*;
use crate::cmd::layout::{PREVIEW_DPI, PublicationPreview, layout_png, preview_copy, publication_preview};

fn preview(s: &Session, params: Value) -> PublicationPreview {
    publication_preview(s, &params).unwrap_or_else(|e| panic!("{params}: {e}"))
}

/// The preview of `params` over the session `set` leaves, against the layout Create then makes,
/// drawn as an export draws it.
fn is_what_create_draws(set: impl Fn(&mut Session), params: Value) {
    // The computer's day, as `{date}` prints it (#4214).
    let day = || rustgis_map::graphics::local_now() / 86_400;
    // The default credit holds `{date}`: a pair drawn either side of midnight is drawn again (#4020).
    let (drawn, want) = loop {
        let today = day();
        let mut s = world();
        set(&mut s);
        let drawn = preview(&s, params.clone()).pixmap;
        s.run("layout.publication", &params).unwrap();
        let made = s.project.layouts.len() - 1;
        let png = layout_png(&mut s, made, PREVIEW_DPI, None).unwrap();
        if day() == today {
            break (drawn, tiny_skia::Pixmap::decode_png(&png).unwrap());
        }
    };
    assert_eq!((drawn.width(), drawn.height()), (want.width(), want.height()), "{params}");
    assert!(drawn.data() == want.data(), "{params}: the preview differs from the sheet made");
}

#[test]
fn a_preview_draws_the_page_and_leaves_the_project_alone() {
    let mut s = world();
    s.mark_saved();
    let (project, undo) = (serde_json::to_value(&s.project).unwrap(), s.undo_label());
    let p = preview(&s, json!({"profile": "a4-portrait"})).pixmap;
    let ratio = f64::from(p.height()) / f64::from(p.width());
    assert!((ratio - 297.0 / 210.0).abs() < 0.01, "{} x {}", p.width(), p.height());
    assert!((f64::from(p.width()) - 210.0 / 25.4 * PREVIEW_DPI).abs() <= 1.0, "{}", p.width());
    assert_eq!(serde_json::to_value(&s.project).unwrap(), project);
    assert_eq!((s.undo_label(), s.dirty()), (undo, false));
}

#[test]
fn a_preview_is_the_sheet_create_draws() {
    is_what_create_draws(|_| {}, json!({"profile": "a4-portrait"}));
}

#[test]
fn a_preview_takes_the_saved_favourite() {
    is_what_create_draws(
        |s| {
            s.run("layout.arrangement", &json!({"favourite": "mirrored"})).unwrap();
        },
        json!({"profile": "a4-portrait"}),
    );
}

#[test]
fn a_preview_of_the_view_takes_the_views_size() {
    is_what_create_draws(|s| s.view_size = (400.0, 900.0), json!({"profile": "a4-portrait"}));
}

#[test]
fn a_figure_preview_has_the_figures_proportions() {
    let p = preview(&world(), json!({"profile": "thesis-half"})).pixmap;
    let ratio = f64::from(p.height()) / f64::from(p.width());
    assert!((ratio - 110.0 / 160.0).abs() < 0.01, "{} x {}", p.width(), p.height());
}

#[test]
fn a_refused_sheet_says_what_create_says() {
    let mut s = world();
    let params = json!({"profile": "a4-portrait", "style": "unknown"});
    let said = publication_preview(&s, &params).err().expect("refused");
    assert_eq!(said, s.run("layout.publication", &params).unwrap_err());
    assert!(s.project.layouts.is_empty());
}

#[test]
fn a_preview_warns_of_what_create_warns_of() {
    let mut s = world();
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    let params = json!({"profile": "a4-portrait", "scaleBar": {"units": "miles"}});
    let said = preview(&s, params.clone()).warnings;
    let r = s.run("layout.publication", &params).unwrap();
    assert!(!said.is_empty());
    assert_eq!(json!(said), r["warnings"]);
}

#[test]
fn the_copy_previewed_on_keeps_the_sessions_settings() {
    let mut s = world();
    s.in_place_wait = false;
    s.view_size = (400.0, 900.0);
    s.opened = 7;
    s.active_layer = s.map().layers.first().map(|l| l.id);
    s.layout_favourite = json!("mirrored");
    s.layout_arrangements.insert("mine".into(), json!({"legend": "top-left"}));
    let copy = preview_copy(&s);
    assert!(!copy.in_place_wait);
    assert_eq!((copy.view_size, copy.opened, copy.active_layer), (s.view_size, s.opened, s.active_layer));
    assert_eq!(copy.layout_favourite, s.layout_favourite);
    assert_eq!(copy.layout_arrangements, s.layout_arrangements);
    assert_eq!(copy.project.maps.len(), s.project.maps.len());
}

/// What the page drawing leaves out, as an export of the sheet says it, is said under the preview.
#[test]
fn a_preview_says_what_the_drawing_leaves_out() {
    let mut s = world();
    let params = json!({"profile": "figure-1col", "legend": {"title": "W".repeat(200)}});
    let warned = preview(&s, params.clone()).warnings;
    s.run("layout.publication", &params).unwrap();
    let seen = s.notices_since(0).len();
    layout_png(&mut s, 0, PREVIEW_DPI, None).unwrap();
    let said = s.notices_since(0)[seen..].to_vec();
    assert!(!said.is_empty(), "the export says the legend's title lines are left out");
    // The text-loss notice the sheet says as it is made is the preview's too.
    assert!(warned.iter().any(|w| w.contains("don't fit its box and aren't")), "{warned:?}");
    for n in said {
        assert!(warned.contains(&n.text), "{}: {warned:?}", n.text);
    }
}

/// A tile that never comes doesn't hold the preview, which says its frames are short of it.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_preview_does_not_wait_for_tiles() {
    use rustgis_map::tiles::{TileKind, TileLayer};
    if isolate_process_test("tests::layout_preview::a_preview_does_not_wait_for_tiles") {
        return;
    }
    isolate_plugins();
    static HELD: std::sync::Mutex<Vec<Box<dyn std::any::Any + Send>>> = std::sync::Mutex::new(Vec::new());
    crate::render::rustgis_tiles::cache::set_fetcher(|url, done| {
        // As a request's failure is noted: under whoever the drawing's thread draws for.
        rustgis_data::diagnostics::Capture::current().note_absence("GET", &url, 404);
        HELD.lock().unwrap().push(Box::new(done));
    });
    let mut s = world();
    s.map_mut().tiles.push(TileLayer::new("Held", TileKind::Raster, "https://tiles.test/held/{z}/{x}/{y}.png"));
    let start = std::time::Instant::now();
    let p = preview(&s, json!({"profile": "a4-portrait"}));
    assert!(start.elapsed() < std::time::Duration::from_secs(20), "waited {:?}", start.elapsed());
    assert!(p.pending.frames);
    assert!(!s.diagnostics.records().is_empty(), "the drawing's requests are the session's to show");
}

/// What Create says as notices (the locator map's name cut short) is a warning of the preview too.
#[test]
fn a_preview_warns_of_what_create_says_as_notices() {
    let mut s = world();
    s.run("map.rename", &json!({"name": "m".repeat(crate::cmd::MAX_NAME)})).unwrap();
    let params = json!({"profile": "a4-portrait"});
    let warned = preview(&s, params.clone()).warnings;
    let seen = s.notices_since(0).len();
    s.run("layout.publication", &params).unwrap();
    let said = s.notices_since(0)[seen..].to_vec();
    assert!(!said.is_empty(), "the cut is said");
    for n in said {
        assert!(warned.contains(&n.text), "{}: {warned:?}", n.text);
    }
}

/// A rejected preview copy must not consume a live layer's pending shared opening notes.
#[test]
fn a_rejected_preview_leaves_live_opening_notes_for_the_session() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use rustgis_geom::Coord;
    use rustgis_map::source::SourceLayer;

    let mut ds = Dataset::new("Dated", GeometryType::Point, vec![Field::new("issued", FieldType::Date)]);
    ds.push(Some(Geometry::Point(Coord::new(8.0, 48.0))), vec![Value::parse("2026-03-05", FieldType::Date)]);
    let mut bytes = rustgis_data::source::fgb::write(&ds).unwrap();
    for (from, to) in [(&b"EPSG"[..], &b"XXXX"[..]), (&b"GEOGCS"[..], &b"XXXXXX"[..])] {
        let mut i = 0;
        while i + from.len() <= bytes.len() {
            if &bytes[i..i + from.len()] == from {
                bytes[i..i + from.len()].copy_from_slice(to);
                i += from.len();
            } else {
                i += 1;
            }
        }
    }
    let mut source = SourceLayer::default();
    source.file_name = Some("dated.fgb".into());
    source.embedded = Some(std::sync::Arc::new(bytes));
    source.open().unwrap();
    source.wait_open(std::time::Duration::from_secs(30)).unwrap();
    assert!(source.is_open());

    let mut s = world();
    s.map_mut().add_streamed("Dated", source);
    let mark = s.notice_mark();
    assert!(publication_preview(&s, &json!({"profile": "no-such-profile"})).is_err());

    s.notice_landed_rasters();
    let notices = s.notices_since(mark);
    assert_eq!(notices.iter().filter(|n| n.loss() == Some(rustgis_data::loss::LossCode::AssumedCrs)).count(), 1, "{notices:?}");
}
