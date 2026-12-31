//! A layout export past the page's pixel limit says the dpi it is drawn at (#3463).

use super::credit_fixture::Dir;
use super::*;
use rustgis_data::loss::LossCode;

/// The world with a blank layout "Strip", 5000 mm by 20 mm: at 150 dpi it would be 29,528 pixels
/// wide, past the 12,000 a side a page holds, but only 12,000 by 118 pixels once drawn.
fn strip() -> Session {
    let mut s = world();
    s.run("layout.new", &json!({"name": "Strip", "template": "blank", "width": 5000, "height": 20})).unwrap();
    s
}

/// What exporting the layout to a file of `ext` at `dpi` says of its resolution, with each
/// notice's loss code, and the file's bytes.
fn exported(s: &mut Session, dir: &Dir, ext: &str, dpi: f64) -> (Vec<(String, Option<LossCode>)>, Vec<u8>) {
    let path = dir.0.join(format!("page.{ext}"));
    let mark = s.notice_mark();
    s.run("layout.export", &json!({"path": path, "dpi": dpi})).unwrap();
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains("dpi asked")).map(|n| (n.text.clone(), n.loss())).collect();
    (said, std::fs::read(path).unwrap())
}

/// A PNG's width and height from its header.
fn png_size(bytes: &[u8]) -> (u32, u32) {
    let side = |at: usize| u32::from_be_bytes(bytes[at..at + 4].try_into().unwrap());
    (side(16), side(20))
}

#[test]
fn a_layout_export_past_the_pixel_limit_says_the_dpi_it_is_drawn_at() {
    let dir = Dir::new("scale-past");
    let mut s = strip();
    let limits = "a page holds at most 12000 pixels a side and";
    let (said, png) = exported(&mut s, &dir, "png", 150.0);
    let (w, h) = png_size(&png);
    // What it says of the size is the file's.
    let text = format!("{w} × {h} pixels");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].0.starts_with("The PNG is drawn at 60 dpi, not the 150 dpi asked: "), "{said:?}");
    assert!(said[0].0.contains(limits) && said[0].0.ends_with(&text), "{said:?}");
    assert_eq!(said[0].1, Some(LossCode::ApproximatedResolution));
    for ext in ["pdf", "svg"] {
        let (said, _) = exported(&mut s, &dir, ext, 150.0);
        assert_eq!(said.len(), 1, "{ext}: {said:?}");
        let kind = ext.to_ascii_uppercase();
        let start = format!("The {kind}'s pictures and the detail of its vectors are drawn at 60 dpi, not the 150 dpi asked: ");
        assert!(said[0].0.starts_with(&start) && said[0].0.contains(limits), "{ext}: {said:?}");
        assert_eq!(said[0].1, Some(LossCode::ApproximatedResolution), "{ext}");
    }
}

#[test]
fn a_layout_export_inside_the_pixel_limit_says_nothing() {
    let dir = Dir::new("scale-inside");
    let mut s = strip();
    // 5000 mm at 60 dpi is 11,811 pixels.
    for ext in ["png", "pdf", "svg"] {
        assert_eq!(exported(&mut s, &dir, ext, 60.0).0, [], "{ext}");
    }
    let mut a4 = world();
    a4.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    for ext in ["png", "pdf", "svg"] {
        assert_eq!(exported(&mut a4, &dir, ext, 150.0).0, [], "{ext}");
    }
}

#[test]
fn the_assistants_picture_of_a_layout_says_it_for_the_whole_page_only() {
    let mut s = strip();
    let mark = s.notice_mark();
    crate::cmd::layout::layout_png(&mut s, 0, 150.0, None).unwrap();
    let said = s.notices_since(mark).iter().filter(|n| n.text.contains("dpi asked")).count();
    assert_eq!(said, 1);
    // A region has a budget of its own.
    let mark = s.notice_mark();
    crate::cmd::layout::layout_png(&mut s, 0, 150.0, Some([0.0, 0.0, 100.0, 20.0])).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("dpi asked")));
}

#[test]
fn a_hostile_dpi_says_it_at_most_once() {
    let dir = Dir::new("scale-hostile");
    let mut s = strip();
    for dpi in [json!("1e400"), json!("x"), json!(-1), json!(1e300)] {
        let mark = s.notice_mark();
        let _ = s.run("layout.export", &json!({"path": dir.0.join("page.png"), "dpi": dpi}));
        let said = s.notices_since(mark).iter().filter(|n| n.text.contains("dpi asked")).count();
        assert!(said <= 1, "{dpi}: {said}");
    }
}

/// The browser's Export Layout (a download, drawn on a copy of the project) says it with its code,
/// as the desktop's does, and says nothing for a page inside the limit.
#[test]
fn a_browsers_layout_download_says_it() {
    let mut s = strip();
    s.queue_gp_files = true;
    for (dpi, said) in [(150.0, 1), (60.0, 0)] {
        for name in ["page.png", "page.pdf", "page.svg"] {
            let mark = s.notice_mark();
            let pending = s.run("layout.export", &json!({"path": name, "dpi": dpi})).unwrap();
            // What drawing it said is said as the browser takes the file.
            let files = s.take_gp_files();
            assert_eq!(files.len(), 1, "{name}: {pending}");
            let _ = s.acknowledge_gp_file(files[0].0, None);
            let notes: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("dpi asked")).collect();
            assert_eq!(notes.len(), said, "{name} at {dpi}: {notes:?}");
            assert!(notes.iter().all(|n| n.loss() == Some(LossCode::ApproximatedResolution)), "{name}");
        }
    }
}

/// A page inside the limit with a map frame past the longest side a map is drawn at: the export
/// says the frame's dpi, with the same loss code, and nothing where the frame fits (#6212).
#[test]
fn a_layout_export_says_the_dpi_of_a_frame_drawn_lower_than_its_page() {
    let dir = Dir::new("scale-frame");
    let mut s = strip();
    s.run("layout.page", &json!({"width": 1000, "height": 20})).unwrap();
    s.run("layout.addFrame", &json!({"x": 0, "y": 0, "w": 1000, "h": 20})).unwrap();
    for (dpi, said) in [(300.0, 1), (200.0, 0)] {
        for ext in ["png", "pdf", "svg"] {
            let mark = s.notice_mark();
            s.run("layout.export", &json!({"path": dir.0.join(format!("page.{ext}")), "dpi": dpi})).unwrap();
            let notes: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("map frame(s) are drawn")).collect();
            assert_eq!(notes.len(), said, "{ext} at {dpi}: {notes:?}");
            assert!(
                notes.iter().all(|n| n.text.ends_with("at 208 dpi") && n.loss() == Some(LossCode::ApproximatedResolution)),
                "{notes:?}"
            );
        }
    }
}
