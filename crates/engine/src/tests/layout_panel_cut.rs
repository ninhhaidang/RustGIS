//! The cut of `layout.publication`'s panel sheet, and its editorial page, for an area much wider
//! than tall (#3266, #3331): cut as far as the column allows, with the legend whole, rather than
//! not at all or with rows lost.

use super::*;
use rustgis_map::layout::{Element, ElementKind, Layout};

/// West, east and north of the areas; each test picks the south.
fn area(south: f64) -> Value {
    json!([-60.0, south, -30.0, -2.0])
}

/// Taller than any frame: never cut.
const TALL: [f64; 4] = [-46.8, -30.0, -38.5, -2.2];

/// A panel sheet with a title, a subtitle and sources, `extra`'s parameters over these.
fn panel(extra: Value) -> Result<Layout, String> {
    panel_of(&mut world(), extra).map(|(l, _)| l)
}

/// The same over `s`'s map, with the command's warnings.
fn panel_of(s: &mut Session, extra: Value) -> Result<(Layout, String), String> {
    let mut p = json!({"profile": "a4-portrait", "style": "panel", "extent": area(-3.0), "title": "Piauí",
        "subtitle": "Vegetation trend, 2001–2025", "sources": ["Boundaries: IBGE 2022"]});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    let r = s.run("layout.publication", &p)?;
    Ok((s.project.layouts.last().unwrap().clone(), r["warnings"].to_string()))
}

/// What a legend with more rows than its box takes is warned with.
const LEGEND_CUT: &str = "the legend lists more than fits its box";

/// A cut sheet whose legend is whole.
fn assert_cut_whole(extra: Value, uncut: f64, what: &str) -> Layout {
    let (l, warnings) = panel_of(&mut world(), extra).unwrap_or_else(|e| panic!("{what}: {e}"));
    assert_cut(&l, uncut, what);
    assert!(!warnings.contains(LEGEND_CUT), "{what}: {warnings}");
    l
}

fn named<'a>(l: &'a Layout, name: &str) -> &'a Element {
    l.elements.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"))
}

fn frame(l: &Layout) -> f64 {
    named(l, "Map Frame").h
}

/// The same sheet in the editorial style.
fn editorial(extra: Value) -> Value {
    let mut p = json!({"style": "editorial"});
    for (k, v) in extra.as_object().unwrap() {
        p[k] = v.clone();
    }
    p
}

/// The height left to the locator and the legend, from the first of them to their column's foot,
/// which is the map frame's.
fn column(l: &Layout) -> f64 {
    let map = named(l, "Map Frame");
    let top = l
        .elements
        .iter()
        .filter(|e| e.name.starts_with("Locator") || e.name.starts_with("Legend"))
        .map(|e| e.y)
        .fold(f64::INFINITY, f64::min);
    map.y + map.h - top
}

/// Cut well short of the uncut frame, the locator and the legend still with their 30 mm (on A4).
fn assert_cut(l: &Layout, uncut: f64, what: &str) {
    assert!(frame(l) < 0.97 * uncut, "{what}: a frame of {} mm is not cut from {uncut}", frame(l));
    assert!(column(l) >= 30.0, "{what}: {} mm for the locator and the legend", column(l));
}

#[test]
fn a_panel_of_a_very_wide_area_is_cut_rather_than_left_whole() {
    let uncut = frame(&panel(json!({"extent": TALL})).unwrap());
    assert_cut(&panel(json!({"extent": area(-16.0)})).unwrap(), uncut, "the issue's area");
}

#[test]
fn a_wider_area_never_takes_a_taller_frame() {
    let uncut = frame(&panel(json!({"extent": TALL})).unwrap());
    let mut last = uncut;
    for south in [-20.0, -18.0, -16.0, -14.0, -10.0, -6.0, -3.0] {
        let l = panel(json!({"extent": area(south)})).unwrap();
        assert_cut(&l, uncut, &format!("south {south}"));
        assert!(frame(&l) <= last + 0.5, "south {south}: {} after {last}", frame(&l));
        last = frame(&l);
    }
}

#[test]
fn a_panel_with_no_title_is_cut_further() {
    let uncut = frame(&panel(json!({"extent": TALL})).unwrap());
    let titled = panel(json!({})).unwrap();
    let bare = panel(json!({"title": null, "subtitle": null})).unwrap();
    assert_cut(&titled, uncut, "titled");
    assert_cut(&bare, uncut, "no title");
    assert!(frame(&bare) < frame(&titled), "{} and {}", frame(&bare), frame(&titled));
}

#[test]
fn a_panels_tall_sources_never_fail_a_wide_area() {
    let uncut = frame(&panel(json!({"extent": TALL})).unwrap());
    let long = "Boundaries and statistics of the municipalities, revised edition ".repeat(3);
    let mut cut = 0;
    for n in 1..=20 {
        let texts = json!({"sources": vec![long.clone(); n], "reference": long});
        // Sources an uncut sheet has no room for are the request's own failure.
        let mut tall = texts.clone();
        tall["extent"] = json!(TALL);
        if let Err(e) = panel(tall) {
            assert!(e.contains("no room"), "{n} sources: {e}");
            continue;
        }
        let l = panel(texts).unwrap_or_else(|e| panic!("{n} sources: {e}"));
        assert!(column(&l) >= 30.0, "{n} sources: {}", column(&l));
        if frame(&l) < 0.97 * uncut {
            cut += 1;
        }
    }
    assert!(cut > 0);
}

#[test]
fn a_wide_area_is_cut_on_every_paper_page_size() {
    for profile in crate::cmd::layout::PUBLICATION_PROFILES.iter().filter(|p| p.sheet && !rustgis_map::layout::is_slide_page(p.id)) {
        let id = profile.id;
        let uncut = frame(&panel(json!({"profile": id, "extent": TALL})).unwrap());
        let l = panel(json!({"profile": id})).unwrap_or_else(|e| panic!("{id}: {e}"));
        assert!(frame(&l) < 0.97 * uncut, "{id}: {} from {uncut}", frame(&l));
        // The sheet's sizes are A4's, scaled by its short side.
        let k = l.width.min(l.height) / 210.0;
        assert!(column(&l) >= 30.0 * k, "{id}: {} mm for the locator and the legend", column(&l));
    }
}

#[test]
fn a_cut_panel_keeps_its_legend_whole() {
    let uncut = frame(&panel(json!({"extent": TALL})).unwrap());
    // -20 was cut already, its legend short of its last layer; -3 is a band 1° tall.
    for south in [-20.0, -16.0, -3.0] {
        assert_cut_whole(json!({"extent": area(south)}), uncut, &format!("south {south}"));
    }
}

#[test]
fn the_cut_leaves_room_for_the_legend_asked_for() {
    let uncut = frame(&panel(json!({"extent": TALL})).unwrap());
    let all = frame(&assert_cut_whole(json!({}), uncut, "every layer"));
    let fewer = assert_cut_whole(json!({"legend": {"exclude": ["Countries"]}}), uncut, "a layer left out");
    assert!(frame(&fewer) < all, "{} and {all}", frame(&fewer));
    let (none, _) = panel_of(&mut world(), json!({"legend": "none"})).unwrap();
    assert!(frame(&none) < frame(&fewer), "{} and {}", frame(&none), frame(&fewer));
    assert_cut_whole(json!({"legend": {"columns": 2}}), uncut, "two columns");
    assert_cut_whole(json!({"locator": ["inset", "globe"]}), uncut, "two locators");
    assert_cut_whole(json!({"locator": "none"}), uncut, "no locator");
}

#[test]
fn a_legend_no_cut_sheet_could_hold_leaves_the_sheet_whole() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "name"})).unwrap();
    let uncut = frame(&panel(json!({"extent": TALL})).unwrap());
    let (l, warnings) = panel_of(&mut s, json!({})).unwrap();
    assert!(frame(&l) >= 0.97 * uncut, "{} from {uncut}", frame(&l));
    assert!(warnings.contains(LEGEND_CUT), "{warnings}");
}

#[test]
fn an_editorial_legend_no_cut_page_could_hold_leaves_the_page_whole() {
    let mut s = world();
    s.run("layer.symbology", &json!({"layer": "Countries", "type": "unique", "field": "name"})).unwrap();
    let uncut = frame(&panel(editorial(json!({"extent": TALL}))).unwrap());
    let (l, warnings) = panel_of(&mut s, editorial(json!({}))).unwrap();
    assert!(frame(&l) >= 0.97 * uncut, "{} from {uncut}", frame(&l));
    assert!(warnings.contains(LEGEND_CUT), "{warnings}");
}

#[test]
fn a_tall_area_stays_whole() {
    let tall = panel(json!({"extent": TALL})).unwrap();
    // A4's margin and padding put an uncut panel's top at 15 mm.
    assert!((named(&tall, "Panel Box").y - 15.0).abs() < 1e-6);
}

#[test]
fn the_cut_counts_the_layers_the_final_frame_lists() {
    // One-colour layers running past the frame are left out of the legend as context: a frame the
    // legend makes taller can take them whole, and its legend lists them.
    for half in [8.0, 9.0, 10.0, 11.0, 12.0, 14.0, 16.0] {
        let mut s = world();
        let (w, so, e, n) = (-55.0, -9.0 - half, -35.0, -9.0 + half);
        let ring = json!([[[w, so], [e, so], [e, n], [w, n], [w, so]]]);
        let fc = json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": ring}}]});
        let path = std::env::temp_dir().join(format!("rustgis-3266-{}-{half}.geojson", std::process::id()));
        std::fs::write(&path, fc.to_string()).unwrap();
        for i in 0..3 {
            s.run("layer.addData", &json!({"path": path.display().to_string(), "name": format!("Block {i}")})).unwrap();
        }
        let _ = std::fs::remove_file(path);
        let (_, warnings) = panel_of(&mut s, json!({"extent": area(-16.0)})).unwrap();
        assert!(!warnings.contains(LEGEND_CUT), "half {half}: {warnings}");
    }
}

#[test]
fn the_cut_counts_a_streamed_layers_classes() {
    let features: Vec<Value> = (0..200)
        .map(|i| {
            let at = [-58.0 + f64::from(i % 25), -15.0 + f64::from(i / 25)];
            json!({"type": "Feature", "properties": {"k": format!("class {}", i % 6)}, "geometry": {"type": "Point", "coordinates": at}})
        })
        .collect();
    let path = std::env::temp_dir().join(format!("rustgis-3266-{}-streamed.geojson", std::process::id()));
    std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
    let streamed = || {
        let mut s = world();
        s.run("layer.addData", &json!({"path": path.display().to_string(), "stream": true, "name": "Streamed"})).unwrap();
        s
    };
    // The classes are taken from the rows, so from a map that has read them; the sheets under
    // test get them on a layer not read yet.
    let mut read = streamed();
    read.map_mut().sync_sources(&rustgis_data::Extent::new(-60.0, -20.0, -30.0, -2.0), 1e7, true);
    read.run("layer.symbology", &json!({"layer": "Streamed", "type": "unique", "field": "k"})).unwrap();
    let renderer = read.map().layers.iter().find(|l| l.name == "Streamed").unwrap().renderer.clone();
    assert!(matches!(&renderer, rustgis_map::Renderer::Unique { classes, .. } if classes.len() == 6), "{renderer:?}");
    for south in [-20.0, -16.0, -3.0] {
        let mut s = streamed();
        s.map_mut().layers.iter_mut().find(|l| l.name == "Streamed").unwrap().renderer = renderer.clone();
        let (l, warnings) = panel_of(&mut s, json!({"extent": area(south)})).unwrap();
        assert!(!warnings.contains(LEGEND_CUT), "south {south}: {warnings}");
        // The rows as drawn: a row left out for room isn't written.
        let svg = path.with_extension("svg");
        s.run("layout.export", &json!({"path": svg.display().to_string()})).unwrap();
        let drawn = std::fs::read_to_string(&svg).unwrap();
        let _ = std::fs::remove_file(svg);
        for i in 0..6 {
            assert!(drawn.contains(&format!("aria-label=\"class {i}\"")), "south {south}: no row for class {i}");
        }
        let legend = l.elements.iter().find_map(|e| match &e.kind {
            ElementKind::Legend { exclude, .. } => Some(exclude),
            _ => None,
        });
        let exclude = legend.unwrap_or_else(|| panic!("south {south}: no legend"));
        assert!(!exclude.iter().any(|n| n == "Streamed"), "south {south}: {exclude:?}");
    }
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_cut_panel_of_the_whole_globe_keeps_a_long_legend_whole() {
    // More rows from layers with short labels: a long one doesn't fit the column's width in every
    // font, which the same warning says.
    for copies in [4, 6, 8] {
        let mut s = world();
        s.run("map.projection", &json!({"type": "globe"})).unwrap();
        let cities = s.map().layers.iter().find(|l| l.name == "Cities").unwrap().clone();
        for i in 0..copies {
            let mut copy = cities.clone();
            (copy.id, copy.name) = (1000 + i, format!("Cities {i}"));
            s.map_mut().layers.push(copy);
        }
        let (_, warnings) = panel_of(&mut s, json!({"extent": null})).unwrap();
        assert!(!warnings.contains(LEGEND_CUT), "{copies} copies: {warnings}");
    }
}

fn matrix_raster() -> std::path::PathBuf {
    std::env::temp_dir().join(format!("rustgis-3266-{}-matrix.tif", std::process::id()))
}

#[test]
fn no_cut_sheet_clips_its_legend() {
    type Setup = fn(&mut Session);
    let plain: Setup = |_| {};
    let globe: Setup = |s| {
        s.run("map.projection", &json!({"type": "globe"})).unwrap();
    };
    // Layers drawn at some scales alone, which a frame of another height can cross.
    let scaled: Setup = |s| {
        s.run("map.projection", &json!({"type": "globe"})).unwrap();
        for (i, l) in s.map_mut().layers.iter_mut().enumerate() {
            l.min_scale = Some([4e8, 2e8, 1e8, 6e7][i % 4]);
        }
    };
    // The raster is read from its file by each sheet: kept until the last.
    let raster: Setup = |s| {
        std::fs::write(matrix_raster(), rustgis_data::raster::cog::example(256, 128)).unwrap();
        s.run("layer.addData", &json!({"path": matrix_raster().display().to_string()})).unwrap();
    };
    let cases: [(&str, Setup, Value); 9] = [
        ("plain", plain, json!({})),
        ("globe", globe, json!({"extent": null})),
        ("globe, scale limited", scaled, json!({"extent": null})),
        ("raster colorbar", raster, json!({})),
        ("two locators", plain, json!({"locator": ["inset", "globe"]})),
        ("no locator", plain, json!({"locator": "none"})),
        ("no legend", raster, json!({"legend": "none"})),
        ("no key", plain, json!({"legend": "none", "colorbar": "none"})),
        ("context listed", plain, json!({"contextInLegend": true})),
    ];
    let mut cut = [0; 2];
    for profile in crate::cmd::layout::PUBLICATION_PROFILES.iter().filter(|p| p.sheet) {
        for (name, setup, extra) in &cases {
            for (i, (style, top)) in [("panel", "Panel Box"), ("editorial", "Column Rule")].into_iter().enumerate() {
                for south in [-20.0, -3.0] {
                    let mut p = json!({"profile": profile.id, "style": style, "extent": area(south)});
                    for (k, v) in extra.as_object().unwrap() {
                        p[k] = v.clone();
                    }
                    let mut s = world();
                    setup(&mut s);
                    let what = format!("{} {style} {name} {south}", profile.id);
                    let (l, warnings) = panel_of(&mut s, p).unwrap_or_else(|e| panic!("{what}: {e}"));
                    // An uncut sheet's column starts at the page's margin and padding: 15 mm on A4.
                    let whole = named(&l, top).y <= 15.0 * l.width.min(l.height) / 210.0 + 0.5;
                    if !whole {
                        cut[i] += 1;
                        if *name == "raster colorbar" {
                            assert!(l.elements.iter().any(|e| e.kind.code() == "colorbar"), "{what}: no colorbar");
                        }
                        for lost in [LEGEND_CUT, "leaves the legend no room", "colorbar of"] {
                            assert!(!warnings.contains(lost), "{what}: {warnings}");
                        }
                    }
                }
            }
        }
    }
    let _ = std::fs::remove_file(matrix_raster());
    assert!(cut.iter().all(|n| *n > 100), "{cut:?} cut sheets");
}

#[test]
fn a_very_wide_area_is_cut_down_to_what_the_panel_needs() {
    // No legend: under the locator's top, the 30 mm the panel asks for, its 1 mm spare and the
    // panel's 3 mm padding; the room the sources take under the map is given once.
    for sources in [1, 4] {
        let texts = vec!["Boundaries: IBGE 2022"; sources];
        let l = panel(json!({"legend": "none", "sources": texts})).unwrap();
        let room = column(&l);
        assert!((33.0..=35.0).contains(&room), "{sources} sources: {room} mm under the locator's top");
    }
}

#[test]
fn an_editorial_page_of_a_very_wide_area_is_cut_with_its_legend_whole() {
    let uncut = frame(&panel(editorial(json!({"extent": TALL}))).unwrap());
    // -16 and -3 are the issue's, without a subtitle as reported and with one.
    for south in [-20.0, -16.0, -3.0] {
        for subtitle in [json!(null), json!("Vegetation trend, 2001–2025")] {
            let extra = editorial(json!({"extent": area(south), "subtitle": subtitle}));
            assert_cut_whole(extra, uncut, &format!("south {south}, subtitle {subtitle}"));
        }
    }
}

#[test]
fn a_tall_area_keeps_an_editorial_page_whole() {
    let tall = panel(editorial(json!({"extent": TALL}))).unwrap();
    assert!((named(&tall, "Column Rule").y - 15.0).abs() < 1e-6);
}

/// What a column too short under its note is warned with.
const LITTLE_ROOM: &str = "leaves the locator and the legend little room";

#[test]
fn an_editorial_page_is_not_cut_below_what_its_column_needs() {
    let uncut = frame(&panel(editorial(json!({"extent": TALL}))).unwrap());
    let (l, warnings) = panel_of(&mut world(), editorial(json!({"legend": "none"}))).unwrap();
    assert_cut(&l, uncut, "no legend");
    assert!(!warnings.contains(LITTLE_ROOM), "{warnings}");
    let mut cut = 0;
    for n in 1..=12 {
        let note = "The states of the northeast, and the trend of their vegetation. ".repeat(n);
        // A note an uncut page has no room for is the request's own failure.
        let tall = panel_of(&mut world(), editorial(json!({"extent": TALL, "note": note, "legend": "none"})));
        let Ok((tall, said)) = tall else { continue };
        let (l, warnings) =
            panel_of(&mut world(), editorial(json!({"note": note, "legend": "none"}))).unwrap_or_else(|e| panic!("{n} notes: {e}"));
        if frame(&l) < 0.97 * frame(&tall) {
            cut += 1;
            assert!(column(&l) >= 30.0, "{n} notes: {}", column(&l));
        }
        assert!(!warnings.contains(LITTLE_ROOM) || said.contains(LITTLE_ROOM), "{n} notes: {warnings}");
    }
    assert!(cut > 0);
}
