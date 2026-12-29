//! A map frame that follows a map theme (#4887): `"theme": name` shows what the theme records.

use super::*;
use rustgis_data::loss::LossCode;
use rustgis_data::{Coord, Dataset, Geometry, GeometryType};
use rustgis_map::layout::ElementKind;
use rustgis_map::symbology::{Renderer, Symbol};
use rustgis_map::{Map, Rgba};

const RED: [u8; 3] = [220, 0, 0];
const BLUE: [u8; 3] = [0, 0, 220];
const GREEN: [u8; 3] = [0, 160, 0];

/// Adds a polygon layer `w` degrees each side of the middle of the world, in one colour.
fn area(s: &mut Session, name: &str, w: f64, [r, g, b]: [u8; 3]) {
    let mut ds = Dataset::new(name, GeometryType::Polygon, vec![]);
    let ring = [(-w, -40.0), (w, -40.0), (w, 40.0), (-w, 40.0), (-w, -40.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    let map = s.map_mut();
    let id = map.add_dataset(ds);
    map.layer_mut(id).unwrap().renderer =
        Renderer::Single(Symbol { fill: Rgba::rgb(r, g, b), ..Symbol::default_for(GeometryType::Polygon, 0) });
}

fn show(s: &mut Session, name: &str, visible: bool) {
    s.map_mut().layers.iter_mut().find(|l| l.name == name).unwrap().visible = visible;
}

/// The map "Map" of a red and a blue layer over each other, with the themes "Reds" and "Blues"
/// showing one each while the map shows neither, and the blank layout "Sheet".
fn maps() -> Session {
    let mut s = crate::common::new_session(Project::default());
    area(&mut s, "Red", 60.0, RED);
    area(&mut s, "Blue", 60.0, BLUE);
    for (theme, red) in [("Reds", true), ("Blues", false)] {
        show(&mut s, "Red", red);
        show(&mut s, "Blue", !red);
        s.run("map.theme.add", &json!({"name": theme})).unwrap();
    }
    show(&mut s, "Blue", false);
    s.run("layout.new", &json!({"name": "Sheet", "template": "blank"})).unwrap();
    s
}

/// Adds a frame following `theme` in column `at` of the page, and its legend under it; the frame's id.
fn frame(s: &mut Session, at: usize, theme: Option<&str>) -> u64 {
    let x = 10.0 + 60.0 * at as f64;
    let p = json!({"theme": theme, "x": x, "y": 10, "w": 50, "h": 50});
    let id = s.run("layout.addFrame", &p).unwrap()["element"].as_u64().unwrap();
    s.run("layout.update", &json!({"element": id, "center": [0, 0], "scale": 400_000_000})).unwrap();
    s.run("layout.addElement", &json!({"kind": "legend", "frame": id, "x": x, "y": 70, "w": 50, "h": 50})).unwrap();
    id
}

/// Which of the red, blue and green layers are in the frame of column `at`, then in its legend.
fn colours(png: &[u8], at: usize) -> [String; 2] {
    let page = rustgis_render::decode_png(png).unwrap();
    let k = f64::from(page.width()) / 297.0;
    [10.0, 70.0].map(|top| {
        let x = 10.0 + 60.0 * at as f64;
        let mut found = String::new();
        for (name, colour) in [("R", RED), ("B", BLUE), ("G", GREEN)] {
            let within = |v: f64| ((v * k) as u32)..(((v + 50.0) * k) as u32);
            let is = |x, y| page.pixel(x, y).is_some_and(|p| [p.red(), p.green(), p.blue()] == colour);
            if within(top).any(|y| within(x).any(|x| is(x, y))) {
                found.push_str(name);
            }
        }
        found
    })
}

fn page(s: &mut Session) -> Vec<u8> {
    rustgis_engine::cmd::layout::layout_png(s, 0, 72.0, None).unwrap()
}

fn both(s: &str) -> [String; 2] {
    [s.into(), s.into()]
}

/// The themes the frames of the first layout follow.
fn followed(s: &Session) -> Vec<Option<String>> {
    let frames = s.project.layouts[0].elements.iter().filter(|e| matches!(e.kind, ElementKind::MapFrame { .. }));
    frames.map(|e| e.kind.theme().map(str::to_string)).collect()
}

fn text(s: &Session) -> String {
    serde_json::to_string(&s.project).unwrap()
}

struct Dir(std::path::PathBuf);

impl Drop for Dir {
    fn drop(&mut self) {
        std::fs::remove_dir_all(&self.0).ok();
    }
}

/// What command `id` with `params` wrote to a file of `ext`.
pub(crate) fn written(s: &mut Session, id: &str, mut params: Value, ext: &str) -> Vec<u8> {
    let dir = std::env::temp_dir().join(format!("rustgis-4887-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = Dir(dir);
    let path = dir.0.join(format!("page.{ext}"));
    params["path"] = json!(path);
    params["dpi"] = json!(72);
    s.run(id, &params).unwrap();
    std::fs::read(path).unwrap()
}

/// How many times `pdf` sets the red layer's colour to fill with.
fn red_fills(pdf: &[u8]) -> usize {
    crate::layout_grid_halo::pdf_streams(pdf).matches("0.863 0 0 rg").count()
}

#[test]
fn two_frames_of_one_map_each_draw_and_list_their_own_theme() {
    let mut s = maps();
    frame(&mut s, 0, Some("Reds"));
    frame(&mut s, 1, Some("blues"));
    frame(&mut s, 2, None);
    assert_eq!(followed(&s), [Some("Reds".to_string()), Some("Blues".into()), None], "as the map spells them");
    let info = s.run("info.project", &Value::Null).unwrap();
    let themes = [0, 1, 2].map(|i| info["layouts"][0]["mapFrames"][i].get("theme").cloned());
    assert_eq!(themes, [Some(json!("Reds")), Some(json!("Blues")), None]);
    let check = |s: &mut Session, map: &str| {
        let before = text(s);
        let drawn = |png: &[u8]| (0..3).map(|at| colours(png, at)).collect::<Vec<_>>();
        let wanted = [both("R"), both("B"), both(map)];
        assert_eq!(drawn(&page(s)), wanted, "the page the assistant sees");
        assert_eq!(drawn(&written(s, "layout.export", json!({"layout": "Sheet"}), "png")), wanted, "the export");
        // The Layout view's page, twice on the copy of the maps it keeps.
        let mut copy = s.page_maps();
        let layout = s.project.layouts[0].clone();
        for _ in 0..2 {
            let (page, maps) = copy.for_page(&layout);
            assert_eq!(maps.len(), 3, "one copy for each theme, used again");
            let view = rustgis_engine::cmd::layout::draw_view_page(&page, maps, 72.0, &Default::default(), true).ok().unwrap();
            assert_eq!(drawn(&view.pixmap.encode_png().unwrap()), wanted, "the view's page");
        }
        s.land_noted(&mut copy);
        // And where it is drawn on the session itself.
        let view = s.on_page(&layout, |page, maps| {
            rustgis_engine::cmd::layout::draw_view_page(page, maps, 72.0, &Default::default(), true).ok().unwrap()
        });
        assert_eq!(drawn(&view.pixmap.encode_png().unwrap()), wanted, "the page without a thread");
        assert_eq!((text(s), s.project.maps.len()), (before, 1), "drawing changes nothing");
    };
    show(&mut s, "Red", true);
    check(&mut s, "R");
    show(&mut s, "Red", false);
    show(&mut s, "Blue", true);
    check(&mut s, "B");
    show(&mut s, "Blue", false);
    check(&mut s, "");
}

/// A page whose frame follows a theme is, dot for dot, that of a map showing what the theme records:
/// frame, legend, colour bar, profile and scale bar, the layers they pick for themselves too.
#[test]
fn a_page_that_follows_a_theme_is_that_of_a_map_showing_it() {
    use rustgis_data::raster::Crs;
    let drawn = |view: [bool; 2], theme: Option<&str>| {
        let mut s = world();
        for (name, slope) in [("Low", 1.0), ("High", 90.0)] {
            let dem = rustgis_render::testing::grid(Crs::LonLat, (-20.0, 60.0), 0.5, (100, 100), |_, lat| lat * slope).unwrap();
            s.map_mut().add_raster(name, rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
        }
        let look = |s: &mut Session, [low, high]: [bool; 2]| {
            for (name, visible) in [("Low", low), ("High", high), ("Cities", low), ("Rivers", high)] {
                show(s, name, visible);
            }
        };
        look(&mut s, [true, false]);
        s.run("map.theme.add", &json!({"name": "Low"})).unwrap();
        look(&mut s, view);
        s.run("layout.new", &json!({"template": "blank"})).unwrap();
        s.run("layout.addFrame", &json!({"x": 10, "y": 10, "w": 120, "h": 100, "theme": theme})).unwrap();
        s.run("layout.update", &json!({"element": 1, "center": [5, 35], "scale": 30_000_000})).unwrap();
        for kind in ["section", "legend", "colorbar", "scaleBar", "profile"] {
            s.run("layout.addElement", &json!({"kind": kind})).unwrap();
        }
        page(&mut s)
    };
    let shown = drawn([true, false], None);
    assert!(drawn([false, true], Some("low")) == shown, "the theme's layers, whatever the map shows");
    assert!(drawn([false, true], None) != shown);
}

/// A PDF's layers, an SVG and a report's page, exported or in the Report pane's preview, show the
/// frame's layers too.
#[test]
fn every_export_draws_the_theme() {
    let mut s = maps();
    let id = frame(&mut s, 0, None);
    s.run("report.new", &json!({"layer": "Red", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": "Sheet", "end": false})).unwrap();
    let out = |s: &mut Session| {
        let svg = String::from_utf8(written(s, "layout.export", json!({"layout": "Sheet"}), "svg")).unwrap().to_lowercase();
        let report = colours(&written(s, "report.export", json!({"report": "R"}), "png"), 0);
        let pdf = red_fills(&written(s, "layout.export", json!({"layout": "Sheet"}), "pdf"));
        // On the session, and on the copy a thread of its own draws.
        let here = rustgis_engine::cmd::report::preview(s, 0, 0, None);
        for preview in [here, rustgis_engine::cmd::report::preview_work(s, 0, 0, None)().0] {
            assert_eq!(colours(&preview.unwrap().pixmap.encode_png().unwrap(), 0), report, "the preview");
        }
        assert_eq!(s.project.maps.len(), 1);
        (svg.contains("dc0000"), report, pdf)
    };
    let (svg, report, pdf) = out(&mut s);
    assert!(!svg);
    assert_eq!((report, pdf), (both(""), 0));
    s.run("layout.update", &json!({"element": id, "theme": "Reds"})).unwrap();
    let (svg, report, pdf) = out(&mut s);
    assert!(svg);
    assert_eq!(report, both("R"));
    assert_eq!(pdf, 2, "in the frame and in its legend");
}

/// Every page of a map series' PDF shows what the theme records, though the map shows none of it.
#[test]
fn a_map_series_draws_the_theme_on_every_page() {
    let mut s = maps();
    let ring = [(100.0, 0.0), (109.0, 0.0), (100.0, 9.0), (100.0, 0.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    let red = s.map_mut().layers.iter_mut().find(|l| l.name == "Red").unwrap();
    red.dataset.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
    red.touch_geometry();
    let id = frame(&mut s, 0, Some("Reds"));
    s.run("layout.series", &json!({"layer": "Red", "frame": id})).unwrap();
    let pdf = written(&mut s, "layout.export", json!({"layout": "Sheet"}), "pdf");
    let pages = String::from_utf8_lossy(&pdf).matches("/Type /Page ").count();
    assert_eq!((pages, red_fills(&pdf)), (2, 4), "in the frame and in its legend, on each page");
    s.run("layout.seriesPage", &json!({"page": 1})).unwrap();
    assert_eq!(colours(&page(&mut s), 0), both("R"));
    assert_eq!(followed(&s), [Some("Reds".to_string())]);
}

/// Two maps whose names differ by the case of a letter past ASCII are two maps: each frame shows
/// its own map's theme.
#[test]
fn maps_named_alike_past_ascii_do_not_share_a_theme_s_drawing() {
    let mut s = crate::common::new_session(Project::default());
    s.map_mut().name = "ÁGUA".into();
    s.project.maps.push(Map::new("água"));
    for (i, name, colour) in [(0, "Red", RED), (1, "Blue", BLUE)] {
        s.project.active_map = i;
        area(&mut s, name, 60.0, colour);
        s.run("map.theme.add", &json!({"name": "T"})).unwrap();
        show(&mut s, name, false);
    }
    s.run("layout.new", &json!({"name": "Sheet", "template": "blank"})).unwrap();
    for (at, map) in ["ÁGUA", "água"].into_iter().enumerate() {
        let id = frame(&mut s, at, None);
        s.run("layout.update", &json!({"element": id, "map": map})).unwrap();
        s.run("layout.update", &json!({"element": id, "theme": "T"})).unwrap();
    }
    let png = page(&mut s);
    assert_eq!([0, 1].map(|at| colours(&png, at)), [both("R"), both("B")]);
}

/// An export says how many features have a place it can't draw, of a layer only the theme shows as
/// of one the map shows.
#[test]
fn an_export_says_what_a_layer_only_the_theme_shows_could_not_place() {
    let mut s = maps();
    let mut lines = Dataset::new("Lines", GeometryType::Polyline, vec![]);
    lines.held_in = rustgis_data::raster::Crs::Epsg(32632);
    // One end far beyond any place UTM 32N holds.
    let ends = [Coord::new(500_000.0, 5_000_000.0), Coord::new(1e12, 1e12)];
    lines.push(Some(Geometry::Line(vec![ends.to_vec()])), vec![]);
    s.map_mut().add_dataset(lines);
    s.run("map.theme.add", &json!({"name": "Lines"})).unwrap();
    let id = frame(&mut s, 0, None);
    let unplaced = |s: &mut Session, shown: bool, theme: Option<&str>| {
        show(s, "Lines", shown);
        s.run("layout.update", &json!({"element": id, "theme": theme})).unwrap();
        let mark = s.notice_mark();
        written(s, "layout.export", json!({"layout": "Sheet"}), "png");
        let said = s.notices_since(mark).iter().map(|n| n.text.clone());
        said.filter(|t| t.contains("1 feature(s) have a place that can't be given")).count()
    };
    let shown = [(false, None), (true, None), (false, Some("Lines"))].map(|(map, theme)| unplaced(&mut s, map, theme));
    assert_eq!(shown, [0, 1, 1]);
}

/// A layer the theme doesn't record is shown as the map shows it, and giving the theme says so.
#[test]
fn what_the_theme_does_not_record_follows_the_map() {
    let mut s = maps();
    area(&mut s, "Green", 80.0, GREEN);
    // Under the others, round which it shows.
    let green = s.map_mut().layers.remove(0);
    assert_eq!(green.name, "Green");
    s.map_mut().layers.push(green);
    let mark = s.notice_mark();
    frame(&mut s, 0, Some("Blues"));
    let said: Vec<_> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said, ["Theme 'Blues' doesn't cover 1 layer(s) or group(s) of this map: the frame shows them as the map does"]);
    assert_eq!(colours(&page(&mut s), 0), both("BG"));
    show(&mut s, "Green", false);
    assert_eq!(colours(&page(&mut s), 0), both("B"));
}

#[test]
fn a_frame_takes_a_theme_of_its_map_and_null_clears_it() {
    let mut s = maps();
    let id = frame(&mut s, 0, None);
    let legend = s.project.layouts[0].elements.iter().find(|e| !matches!(e.kind, ElementKind::MapFrame { .. })).unwrap().id;
    s.run("map.new", &json!({"name": "Other"})).unwrap();
    for (call, params, why) in [
        ("layout.update", json!({"element": id, "theme": "Nope"}), "no map theme 'Nope'"),
        ("layout.update", json!({"element": id, "theme": "Reds", "map": "Other"}), "no map theme 'Reds'"),
        ("layout.update", json!({"element": id, "theme": false}), "theme is a map theme's name, or null for none"),
        ("layout.update", json!({"element": id, "theme": "  "}), "theme is a map theme's name, or null for none"),
        ("layout.update", json!({"element": legend, "theme": "Reds"}), "only map frames follow a theme"),
        ("layout.update", json!({"element": legend, "theme": null}), "only map frames follow a theme"),
        ("layout.addFrame", json!({"map": "Map", "theme": "Nope"}), "no map theme 'Nope'"),
        ("layout.addFrame", json!({"theme": "Reds"}), "no map theme 'Reds'"),
        ("layout.addFrame", json!({"map": "Map", "theme": 1}), "theme is a map theme's name, or null for none"),
    ] {
        let before = text(&s);
        assert_eq!(s.run(call, &params).unwrap_err().to_string(), why, "{call} {params}");
        assert_eq!(text(&s), before, "{call} {params}");
    }
    s.run("layout.update", &json!({"element": id, "theme": " REDS "})).unwrap();
    assert_eq!(followed(&s), [Some("Reds".to_string())]);
    s.run("layout.update", &json!({"element": id, "scale": 100_000_000})).unwrap();
    assert_eq!(followed(&s), [Some("Reds".to_string())], "not given, it stays");
    s.run("layout.update", &json!({"element": id, "theme": null})).unwrap();
    assert_eq!(followed(&s), [None]);
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(followed(&s), [Some("Reds".to_string())]);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(followed(&s), [None]);
    s.run("edit.undo", &Value::Null).unwrap();
    // A locked frame refuses a null theme, as any change.
    s.run("layout.update", &json!({"element": id, "locked": true})).unwrap();
    s.run("layout.update", &json!({"element": id, "theme": null})).unwrap_err();
    assert_eq!(followed(&s), [Some("Reds".to_string())]);
}

#[test]
fn a_frame_follows_its_theme_renamed_and_updated() {
    let mut s = maps();
    frame(&mut s, 0, Some("Reds"));
    frame(&mut s, 1, Some("Blues"));
    // Another map's theme of the same name is another's.
    s.run("map.duplicate", &json!({"map": "Map", "name": "Copy"})).unwrap();
    s.run("map.theme.rename", &json!({"map": "Copy", "name": "Reds", "newName": "Others"})).unwrap();
    assert_eq!(followed(&s), [Some("Reds".to_string()), Some("Blues".into())]);
    let mark = s.notice_mark();
    s.run("map.theme.rename", &json!({"map": "Map", "name": "reds", "newName": "Dry"})).unwrap();
    assert_eq!(followed(&s), [Some("Dry".to_string()), Some("Blues".into())]);
    assert!(s.notices_since(mark).is_empty());
    assert_eq!(colours(&page(&mut s), 0), both("R"));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(followed(&s), [Some("Reds".to_string()), Some("Blues".into())]);
    s.run("edit.redo", &Value::Null).unwrap();
    assert_eq!(followed(&s), [Some("Dry".to_string()), Some("Blues".into())]);
    // Recorded anew, it is drawn as it is now.
    for l in &mut s.project.maps[0].layers {
        l.visible = l.name == "Blue";
    }
    s.run("map.theme.update", &json!({"map": "Map", "name": "Dry"})).unwrap();
    assert_eq!(colours(&page(&mut s), 0), both("B"));
}

/// What is said as frames stop following: the counted text and its loss code.
fn stopped(n: usize, places: &str) -> (String, Option<LossCode>) {
    let text = format!(
        "{n} map frame(s) followed a map theme their map doesn't have, and show the layers their map shows instead (layout, frame and theme: {places})"
    );
    (text, Some(LossCode::ChangedRepaired))
}

fn said(s: &Session, mark: u64) -> Vec<(String, Option<LossCode>)> {
    s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).filter(|(t, _)| t.contains("theme")).collect()
}

/// Whatever leaves a frame without its theme says so, and Undo gives it back.
#[test]
fn a_frame_whose_theme_goes_shows_its_map_again_and_says_so() {
    for (call, params) in [
        ("map.theme.remove", json!({"map": "Map", "name": "Reds"})),
        ("layout.update", json!({"element": 1, "map": "Plain"})),
        ("script.run", json!({"script": "map.theme.remove {\"map\": \"Map\", \"name\": \"Reds\"}"})),
    ] {
        let mut s = maps();
        assert_eq!(frame(&mut s, 0, Some("Reds")), 1);
        s.run("map.new", &json!({"name": "Plain"})).unwrap();
        let mark = s.notice_mark();
        s.run(call, &params).unwrap();
        assert_eq!(followed(&s), [None], "{call}");
        assert_eq!(said(&s, mark), [stopped(1, "\"Sheet: Map Frame, Reds\"")], "{call}");
        s.run("edit.undo", &Value::Null).unwrap();
        assert_eq!(followed(&s), [Some("Reds".to_string())], "{call}");
        assert_eq!(colours(&page(&mut s), 0), both("R"), "{call}");
        s.run("edit.redo", &Value::Null).unwrap();
        assert_eq!(followed(&s), [None], "{call}");
    }
    // A map removed leaves the frame without one, not with other layers; a new map of its name has
    // no such theme.
    let mut s = maps();
    frame(&mut s, 0, Some("Reds"));
    s.run("map.new", &json!({"name": "Plain"})).unwrap();
    let mark = s.notice_mark();
    s.run("map.remove", &json!({"name": "Map"})).unwrap();
    assert_eq!((colours(&page(&mut s), 0), said(&s, mark)), (both(""), vec![]));
    s.run("map.new", &json!({"name": "Map"})).unwrap();
    assert_eq!((followed(&s), said(&s, mark)), (vec![None], vec![stopped(1, "\"Sheet: Map Frame, Reds\"")]));
    for _ in 0..2 {
        s.run("edit.undo", &Value::Null).unwrap();
    }
    assert_eq!((followed(&s), colours(&page(&mut s), 0)), (vec![Some("Reds".to_string())], both("R")));
    // Another map with a theme of the name: it is that map's it follows, and nothing is said.
    let mut s = maps();
    frame(&mut s, 0, Some("Reds"));
    s.run("map.duplicate", &json!({"map": "Map", "name": "Copy"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": 1, "map": "Copy"})).unwrap();
    assert_eq!((followed(&s), said(&s, mark)), (vec![Some("Reds".to_string())], vec![]));
}

/// A task's or script's later line draws a page as the line before left it.
#[test]
fn a_script_that_removes_the_theme_then_exports_draws_the_map() {
    let mut s = maps();
    show(&mut s, "Red", true);
    frame(&mut s, 0, Some("Blues"));
    let dir = std::env::temp_dir().join(format!("rustgis-4887-script-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let dir = Dir(dir);
    let path = dir.0.join("page.png");
    let export = json!({"layout": "Sheet", "path": path, "dpi": 72});
    s.run("script.run", &json!({"script": format!("map.theme.remove {{\"name\": \"Blues\"}}\nlayout.export {export}")})).unwrap();
    assert_eq!(colours(&std::fs::read(path).unwrap(), 0), both("R"), "what the map shows");
}

#[test]
fn a_layout_file_keeps_the_theme_where_the_project_has_it() {
    let mut s = maps();
    frame(&mut s, 0, Some("Reds"));
    let file = String::from_utf8(written(&mut s, "layout.save", json!({"layout": "Sheet"}), "rgislayout")).unwrap();
    assert!(serde_json::from_str::<Value>(&file).unwrap()["requires"].as_array().unwrap().contains(&json!("layout-frame-theme")));
    let read = |s: &mut Session| {
        s.project.layouts.clear();
        let mark = s.notice_mark();
        s.run("layout.import", &json!({"text": file})).unwrap();
        (followed(s), said(s, mark))
    };
    assert_eq!(read(&mut s), (vec![Some("Reds".to_string())], vec![]));
    s.run("map.theme.remove", &json!({"name": "Reds"})).unwrap();
    assert_eq!(read(&mut s), (vec![None], vec![stopped(1, "\"Sheet: Map Frame, Reds\"")]));
}

#[test]
fn the_theme_is_saved_and_a_file_that_names_none_of_its_map_s_says_so() {
    let mut s = maps();
    frame(&mut s, 0, None);
    let requires =
        |s: &Session| serde_json::to_value(&s.project).unwrap()["requires"].as_array().unwrap().contains(&json!("layout-frame-theme"));
    assert!(!requires(&s) && !text(&s).contains("\"theme\""), "a frame that follows none keeps its bytes");
    s.run("layout.update", &json!({"element": 1, "theme": "Reds"})).unwrap();
    assert!(requires(&s));
    let open = |text: &str| crate::common::new_session(Project::from_json(text).unwrap());
    let mut s = open(&text(&s));
    assert_eq!(said(&s, 0), []);
    assert_eq!(colours(&page(&mut s), 0), both("R"));
    // A hand edit: a name in another case still finds its theme, and an unknown one is said.
    for (name, follows, says) in [("REDS", Some("Reds"), vec![]), ("Wet", None, vec![stopped(1, "\"Sheet: Map Frame, Wet\"")])] {
        let edited = open(&text(&s).replace("\"theme\":\"Reds\"", &format!("\"theme\":\"{name}\"")));
        assert_eq!(said(&edited, 0), says);
        assert_eq!(followed(&edited), [follows.map(str::to_string)]);
    }
}

#[test]
fn the_fixture_s_frame_draws_its_theme() {
    let text = include_str!("../../../../schema/fixtures/layout_frame_theme.rgis");
    let mut s = crate::common::new_session(Project::from_json(text).unwrap());
    assert_eq!(followed(&s), [Some("Huts only".to_string())]);
    assert_eq!(serde_json::to_value(&s.project).unwrap()["requires"], json!(["map-themes", "layout-frame-theme"]));
    let layout = s.project.layouts[0].clone();
    let shown = s.on_page(&layout, |page, maps| {
        let map = page.frame_shows(maps, 1).unwrap();
        map.layers.iter().filter(|l| map.shows(l)).map(|l| l.name.clone()).collect::<Vec<_>>()
    });
    assert_eq!(shown, ["Huts"]);
}

/// A saved step that gives a theme needs a reader that knows it; `null` asks for none.
#[test]
fn a_saved_step_that_gives_a_theme_requires_the_capability() {
    let needs = |id: &str, params: Value| {
        let mut p = Project::default();
        let task = json!({"name": "t", "title": "t", "steps": [{"title": "s", "command": id, "params": params}]});
        p.tasks.push(serde_json::from_value(task).unwrap());
        serde_json::to_value(&p).unwrap()["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-frame-theme")))
    };
    for id in ["layout.addFrame", "layout.update"] {
        assert!(needs(id, json!({"theme": "Reds"})), "{id}");
        assert!(!needs(id, json!({"theme": null})) && !needs(id, json!({})), "{id}");
    }
    assert!(needs("script.run", json!({"script": "layout.update {\"element\": 1, \"theme\": \"Reds\"}"})));
    let project = include_str!("../../../../schema/fixtures/layout_frame_theme.rgis");
    let layout = &serde_json::from_str::<Value>(project).unwrap()["layouts"][0];
    assert!(needs("project.openText", json!({"text": project})));
    assert!(needs("layout.import", json!({"text": layout.to_string()})));
}

/// What is worked out on the project's own maps, not on a page's, reads the frame's theme too: the
/// zoom to all a frame shows.
#[test]
fn a_frame_zooms_to_what_its_theme_shows() {
    let mut s = maps();
    let mut far = Dataset::new("Far", GeometryType::Point, vec![]);
    far.push(Some(Geometry::Point(Coord::new(150.0, 60.0))), vec![]);
    far.push(Some(Geometry::Point(Coord::new(160.0, 50.0))), vec![]);
    s.map_mut().add_dataset(far);
    s.run("map.theme.add", &json!({"name": "All"})).unwrap();
    show(&mut s, "Red", false);
    s.run("map.theme.add", &json!({"name": "Far"})).unwrap();
    show(&mut s, "Red", true);
    show(&mut s, "Far", false);
    let id = frame(&mut s, 0, Some("Far"));
    s.run("layout.frameZoom", &json!({"element": id, "to": "full"})).unwrap();
    let ElementKind::MapFrame { center, .. } = &s.project.layouts[0].element(id as u32).unwrap().kind else { panic!("a frame") };
    assert!((center.x - 155.0).abs() < 1.0, "{center:?}");
}

/// A bug while a page is drawn on the session leaves the project as it was.
#[test]
fn a_panic_while_drawing_puts_the_project_back() {
    let mut s = maps();
    frame(&mut s, 0, Some("Blues"));
    let before = text(&s);
    let drawing = |s: &mut Session| {
        s.on_pages(&[0], |s| {
            assert_eq!(s.project.maps.iter().map(|m| m.name.as_str()).collect::<Vec<_>>(), ["Map", "Map"]);
            panic!("a bug in the drawing");
        })
    };
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| drawing(&mut s))).unwrap_err();
    assert_eq!((text(&s), s.project.maps.len()), (before, 1));
}

/// A copy showing a theme keeps the map's name, so a text that names the map reads the same, and
/// shares its rows.
#[test]
fn a_themed_copy_shares_the_map_s_rows() {
    let mut s = maps();
    frame(&mut s, 0, Some("Blues"));
    let layout = s.project.layouts[0].clone();
    let own: Map = s.map().clone();
    s.on_page(&layout, |page, maps| {
        let shown = page.frame_shows(maps, 1).unwrap();
        assert_eq!(shown.name, "Map");
        for (a, b) in shown.layers.iter().zip(&own.layers) {
            assert!(a.dataset.features.shares(&b.dataset.features), "{}", a.name);
        }
    });
}
