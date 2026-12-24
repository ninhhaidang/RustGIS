//! A map frame whose credits don't fit in it says so on export (#3474).

use super::*;

const CREDIT: &str = "© A tile provider whose credit is longer than a small map frame holds";
const ADVICE: &str = "its credits don't fit in it, so their ends are cut off; make it larger, or show fewer credited layers in it";

/// A temporary directory of this thread's, removed however the test ends.
pub(super) struct Dir(pub(super) std::path::PathBuf);

impl Dir {
    pub(super) fn new(tag: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("rustgis-3474-{tag}-{}-{:?}", std::process::id(), std::thread::current().id()));
        std::fs::create_dir_all(&dir).unwrap();
        Dir(dir)
    }
}

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// The world with a one-tile MBTiles layer crediting `CREDIT`, and a blank layout "Credits".
pub(super) fn credited(dir: &Dir) -> Session {
    credited_with(dir, CREDIT)
}

/// [`credited`] with a credit of its own.
pub(super) fn credited_with(dir: &Dir, credit: &str) -> Session {
    let path = dir.0.join("tiles.mbtiles");
    let mut tile = tiny_skia::Pixmap::new(256, 256).unwrap();
    tile.fill(tiny_skia::Color::from_rgba8(200, 220, 240, 255));
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TABLE metadata (name text, value text); CREATE TABLE tiles (zoom_level integer, tile_column integer, tile_row integer, tile_data blob);
         INSERT INTO metadata VALUES ('name', 'Blue'), ('format', 'png'), ('minzoom', '0'), ('maxzoom', '0');",
    )
    .unwrap();
    db.execute("INSERT INTO metadata VALUES ('attribution', ?1)", [credit]).unwrap();
    db.execute("INSERT INTO tiles VALUES (0, 0, 0, ?1)", [tile.encode_png().unwrap()]).unwrap();
    drop(db);
    let mut s = four_layer_world();
    s.run("layer.addData", &json!({"path": path})).unwrap();
    s.run("layout.new", &json!({"name": "Credits", "template": "blank"})).unwrap();
    s
}

/// Adds a map frame `w` mm wide, zoomed to everything; its element id.
fn frame(s: &mut Session, x: f64, w: f64) -> u64 {
    let id = s.run("layout.addFrame", &json!({"x": x, "y": 20, "w": w, "h": 60})).unwrap()["element"].as_u64().unwrap();
    s.run("layout.frameZoom", &json!({"element": id, "to": "full"})).unwrap();
    id
}

/// What exporting the layout to a file of `ext` says of its credits.
fn exported(s: &mut Session, dir: &Dir, ext: &str) -> Vec<String> {
    let mark = s.notice_mark();
    s.run("layout.export", &json!({"path": dir.0.join(format!("page.{ext}")), "dpi": 36})).unwrap();
    s.notices_since(mark)
        .iter()
        .map(|n| n.text.clone())
        .filter(|t| t.contains("credits don't") || t.contains("hold their credits"))
        .collect()
}

fn named(s: &Session, id: u64) -> String {
    let name = &s.project.layouts.last().unwrap().element(id as u32).unwrap().name;
    format!("\"{name}\" ({id})")
}

#[test]
fn a_frame_that_holds_its_credit_says_nothing() {
    let dir = Dir::new("whole");
    let mut s = credited(&dir);
    frame(&mut s, 10.0, 200.0);
    for ext in ["png", "svg", "pdf"] {
        assert_eq!(exported(&mut s, &dir, ext), Vec::<String>::new(), "{ext}");
    }
}

#[test]
fn a_frame_narrower_than_its_credit_says_so_on_every_export() {
    let dir = Dir::new("narrow");
    let mut s = credited(&dir);
    let id = frame(&mut s, 10.0, 20.0);
    for ext in ["png", "svg", "pdf"] {
        let said = exported(&mut s, &dir, ext);
        assert_eq!(said, [format!("Map frame {}: {ADVICE}", named(&s, id))], "{ext}");
    }
}

#[test]
fn two_narrow_frames_are_said_in_one_notice() {
    let dir = Dir::new("two");
    let mut s = credited(&dir);
    let (a, b) = (frame(&mut s, 10.0, 20.0), frame(&mut s, 40.0, 20.0));
    let said = exported(&mut s, &dir, "png");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(said[0].starts_with("2 map frames don't hold their credits"), "{said:?}");
    assert!(said[0].contains(&format!("{}; {}", named(&s, a), named(&s, b))), "{said:?}");
}

#[test]
fn a_frame_without_tile_layers_says_nothing() {
    let mut s = world();
    s.run("layout.new", &json!({"name": "Plain", "template": "blank"})).unwrap();
    frame(&mut s, 10.0, 20.0);
    let dir = Dir::new("plain");
    assert_eq!(exported(&mut s, &dir, "png"), Vec::<String>::new());
}

#[test]
fn a_report_names_the_layout_whose_frame_cuts_its_credit() {
    let dir = Dir::new("report");
    let mut s = credited(&dir);
    let id = frame(&mut s, 10.0, 20.0);
    s.run("report.new", &json!({"layer": "Countries", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": "Credits", "end": true})).unwrap();
    // A PDF: a PNG is the report's first page, which is not this layout's (it follows the report's own).
    let mark = s.notice_mark();
    s.run("report.export", &json!({"report": "R", "path": dir.0.join("r.pdf"), "dpi": 36})).unwrap();
    let said: Vec<_> = s
        .notices_since(mark)
        .iter()
        .map(|n| n.text.clone())
        .filter(|t| t.contains("credits don't") || t.contains("hold their credits"))
        .collect();
    let name = &s.project.layouts.last().unwrap().element(id as u32).unwrap().name;
    assert_eq!(said, [format!("The report: Map frame \"{name}\" ({id}) in \"Credits\": {ADVICE}")]);
}

#[test]
fn a_presentation_slide_narrower_than_its_credit_says_so() {
    let dir = Dir::new("slides");
    let mut s = credited(&dir);
    s.run("presentation.new", &json!({"name": "Slides"})).unwrap();
    s.run("presentation.mapPage", &json!({"title": "Map"})).unwrap();
    let exported = |s: &mut Session, ext: &str| {
        let mark = s.notice_mark();
        s.run("presentation.export", &json!({"path": dir.0.join(format!("slides.{ext}")), "dpi": 36})).unwrap();
        s.notices_since(mark)
            .iter()
            .map(|n| n.text.clone())
            .filter(|t| t.contains("credits don't") || t.contains("hold their credits"))
            .collect::<Vec<_>>()
    };
    // A slide of the usual size holds the credit.
    assert_eq!(exported(&mut s, "pdf"), Vec::<String>::new());
    // One 60 mm wide doesn't.
    s.project.presentations[0].width = 60.0;
    // A PNG is the first page, the title page `presentation.new` starts with: no map on it.
    assert_eq!(exported(&mut s, "png"), Vec::<String>::new());
    for ext in ["pdf", "html"] {
        let said = exported(&mut s, ext);
        assert_eq!(said.len(), 1, "{ext}: {said:?}");
        assert!(said[0].starts_with("The presentation: Map frame \"Map\" (") && said[0].ends_with(ADVICE), "{ext}: {said:?}");
        assert!(said[0].contains(" in \"Map (page 2)\""), "{ext}: named by its page: {said:?}");
    }
    // Two map pages, even of one title: each slide is a layout of its own, its frame numbered like
    // the other's, and both are said, by their pages.
    s.run("presentation.mapPage", &json!({"title": "Map"})).unwrap();
    let said = exported(&mut s, "pdf");
    assert_eq!(said.len(), 1, "{said:?}");
    assert!(
        said[0].contains("2 map frames") && said[0].contains(" in \"Map (page 2)\"") && said[0].contains(" in \"Map (page 3)\""),
        "{said:?}"
    );
}

/// A layer credit too long for a frame's credit line is left out of it whole and said as
/// `dropped.copyright` on every page format, not as a credit whose ends are cut off.
#[test]
fn a_frame_says_a_credit_left_out_of_its_line() {
    let dir = Dir::new("left-out");
    let mut s = credited(&dir);
    let long = "z".repeat(rustgis_map::MAX_CREDIT + 10);
    let countries = s.map().layers.iter().position(|l| l.name == "Countries").unwrap();
    s.map_mut().layers[countries].credit = Some(long);
    // Two frames leave it out: said once.
    frame(&mut s, 10.0, 200.0);
    frame(&mut s, 10.0, 120.0);
    for ext in ["png", "svg", "pdf"] {
        let mark = s.notice_mark();
        s.run("layout.export", &json!({"path": dir.0.join(format!("long.{ext}")), "dpi": 36})).unwrap();
        let said: Vec<_> =
            s.notices_since(mark).iter().filter(|n| n.text.contains("credit line")).map(|n| (n.text.clone(), n.loss())).collect();
        assert_eq!(said.len(), 1, "{ext}: {said:?}");
        assert!(said[0].0.contains("credits left out of a map frame's credit line"), "{ext}: {said:?}");
        assert_eq!(said[0].1, Some(rustgis_data::loss::LossCode::DroppedCopyright), "{ext}");
        assert_eq!(exported(&mut s, &dir, ext), Vec::<String>::new(), "{ext}: not said as cut off");
    }
}
