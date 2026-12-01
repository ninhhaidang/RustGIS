//! `layout.publication`'s mosaic style (#3513): a key map and detail frames numbered on it.

use super::*;
use rustgis_geom::Coord;
use rustgis_map::layout::{Element, ElementKind};

const PANELS: [[f64; 4]; 3] = [[-46.0, -11.0, -43.0, -8.0], [-42.0, -8.0, -39.0, -5.0], [-45.0, -5.0, -42.0, -2.0]];

fn publish(s: &mut Session, parts: Value) -> Result<Value, String> {
    let mut p = json!({"profile": "a4-portrait", "style": "mosaic", "panels": PANELS});
    p.as_object_mut().unwrap().extend(parts.as_object().unwrap().clone());
    p.as_object_mut().unwrap().retain(|_, v| !v.is_null());
    s.run("layout.publication", &p).map_err(|e| e.to_string())
}

fn sheet(parts: Value) -> (Session, Value) {
    let mut s = world();
    let r = publish(&mut s, parts).unwrap();
    (s, r)
}

fn elements(s: &Session) -> &[Element] {
    &s.project.layouts.last().unwrap().elements
}

fn find<'a>(s: &'a Session, name: &str) -> &'a Element {
    elements(s).iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"))
}

fn panel_names(s: &Session) -> Vec<&str> {
    elements(s).iter().filter(|e| e.name.starts_with("Panel ")).map(|e| e.name.as_str()).collect()
}

/// The panels' frames, in order.
fn panels(s: &Session, n: usize) -> Vec<&Element> {
    (1..=n).map(|i| find(s, &format!("Panel {i}"))).collect()
}

fn apart(a: &Element, b: &Element) -> bool {
    a.x + a.w <= b.x + 1e-6 || b.x + b.w <= a.x + 1e-6 || a.y + a.h <= b.y + 1e-6 || b.y + b.h <= a.y + 1e-6
}

fn inside(a: &Element, b: &Element) -> bool {
    a.x >= b.x - 1e-6 && a.y >= b.y - 1e-6 && a.x + a.w <= b.x + b.w + 1e-6 && a.y + a.h <= b.y + b.h + 1e-6
}

fn scale_of(e: &Element) -> f64 {
    match &e.kind {
        ElementKind::MapFrame { scale, .. } => *scale,
        k => panic!("{k:?}"),
    }
}

fn warnings(r: &Value) -> Vec<String> {
    r["warnings"].as_array().unwrap().iter().map(|w| w.as_str().unwrap().to_string()).collect()
}

/// The guide outlines the panels in order, numbered.
fn assert_outlines(s: &Session, n: usize) {
    let guide = &find(s, "Map Frame").kind;
    let outlined: Vec<u32> = guide.extent_indicators().iter().map(|i| i.of).collect();
    assert_eq!(outlined, panels(s, n).iter().map(|p| p.id).collect::<Vec<_>>());
    assert!(guide.numbers_extents());
}

#[test]
fn a_mosaic_has_a_key_map_outlining_its_numbered_panels() {
    let (s, r) = sheet(json!({}));
    assert_eq!(r["style"], "mosaic", "{r}");
    assert_eq!(
        panel_names(&s),
        [
            "Panel 1",
            "Panel 2",
            "Panel 3",
            "Panel 1 Box",
            "Panel 1 Number",
            "Panel 2 Box",
            "Panel 2 Number",
            "Panel 3 Box",
            "Panel 3 Number"
        ]
    );
    assert_outlines(&s, 3);
    for (i, panel) in panels(&s, 3).into_iter().enumerate() {
        let (plate, number) = (find(&s, &format!("Panel {} Box", i + 1)), find(&s, &format!("Panel {} Number", i + 1)));
        assert!(inside(plate, panel) && inside(number, plate), "{plate:?} {panel:?}");
        assert!(plate.x - panel.x < panel.w / 4.0 && plate.y - panel.y < panel.h / 4.0, "{plate:?} {panel:?}");
        assert!(matches!(&number.kind, ElementKind::Text { text, .. } if *text == (i + 1).to_string()), "{number:?}");
        assert!(matches!(&panel.kind, ElementKind::MapFrame { grid: None, .. }), "{panel:?}");
    }
}

#[test]
fn one_panel_is_enough() {
    let (s, _) = sheet(json!({"panels": [PANELS[0]]}));
    assert_outlines(&s, 1);
    assert!(apart(find(&s, "Map Frame"), find(&s, "Panel 1")));
}

#[test]
fn six_panels_lie_apart_on_the_map_area() {
    for profile in ["a5-portrait", "a4-portrait", "a4-landscape", "a0-landscape"] {
        let six = [PANELS[0], PANELS[1], PANELS[2], PANELS[0], PANELS[1], PANELS[2]];
        let (s, _) = sheet(json!({"profile": profile, "panels": six}));
        assert_outlines(&s, 6);
        let layout = s.project.layouts.last().unwrap();
        let mut frames = panels(&s, 6);
        frames.push(find(&s, "Map Frame"));
        for (i, a) in frames.iter().enumerate() {
            assert!(a.x >= 0.0 && a.y >= 0.0 && a.x + a.w <= layout.width && a.y + a.h <= layout.height, "{profile}: {a:?}");
            assert!(a.w > 0.0 && a.h > 0.0, "{profile}: {a:?}");
            for b in &frames[i + 1..] {
                assert!(apart(a, b), "{profile}: {a:?} {b:?}");
            }
        }
    }
}

#[test]
fn a_mosaic_takes_one_to_six_panels() {
    for panels in [json!(null), json!([]), json!(vec![PANELS[0]; 7]), json!("all"), json!({})] {
        let err = publish(&mut world(), json!({"panels": panels})).unwrap_err();
        assert!(err.contains("1 to 6"), "{panels}: {err}");
    }
}

#[test]
fn a_malformed_panel_is_named() {
    let bad = [
        json!([1, 2, 3]),
        json!([3, 0, 3, 1]),
        json!([0, 1, 1, 0]),
        json!([0, 0, 1, 91]),
        json!([-181, 0, 1, 1]),
        json!("here"),
        json!(null),
    ];
    for panel in bad {
        let mut s = world();
        let err = publish(&mut s, json!({"panels": [PANELS[0], panel]})).unwrap_err();
        assert!(err.contains("panels[1] is [west, south, east, north] in degrees"), "{panel}: {err}");
        assert!(s.project.layouts.is_empty());
    }
}

#[test]
fn panels_are_for_a_mosaic_sheet() {
    for parts in [json!({"style": null}), json!({"style": "classic"}), json!({"style": "panel"})] {
        let mut s = world();
        let err = publish(&mut s, parts.clone()).unwrap_err();
        assert!(err.contains("panels is for a sheet with \"style\": \"mosaic\""), "{parts}: {err}");
        assert!(s.project.layouts.is_empty());
    }
    // Whatever their shape: the style is what is wrong.
    for panels in [json!([]), json!("all"), json!([[1, 2, 3]])] {
        let err = publish(&mut world(), json!({"style": "classic", "panels": panels})).unwrap_err();
        assert!(err.contains("panels is for a sheet with \"style\": \"mosaic\""), "{panels}: {err}");
    }
}

#[test]
fn a_figure_is_told_it_takes_no_panels() {
    for style in [json!("mosaic"), json!("classic"), json!(null)] {
        let mut s = world();
        let err = publish(&mut s, json!({"profile": "figure-1col", "style": style})).unwrap_err();
        assert!(err.contains("panels is for a sheet: a figure takes none"), "{style}: {err}");
        assert!(s.project.layouts.is_empty());
    }
}

#[test]
fn a_figure_leaves_the_mosaic_to_its_caption() {
    let (s, r) = sheet(json!({"profile": "figure-1col", "panels": null}));
    assert!(warnings(&r).iter().any(|w| w.starts_with("style \"mosaic\" arranges a sheet's texts")), "{r}");
    assert!(panel_names(&s).is_empty());
}

#[test]
fn panels_stay_in_degrees_beside_an_extent_in_the_maps_system() {
    // Web Mercator metres around the three panels.
    let (s, r) = sheet(json!({"crs": "EPSG:3857", "extent": [-5_300_000, -1_400_000, -4_200_000, -100_000]}));
    assert_outlines(&s, 3);
    assert!(!warnings(&r).iter().any(|w| w.contains("what the key map shows")), "{r}");
    let (degrees, _) = sheet(json!({}));
    for (a, b) in panels(&s, 3).into_iter().zip(panels(&degrees, 3)) {
        assert_eq!(scale_of(a), scale_of(b));
    }
}

#[test]
fn without_an_extent_the_key_map_holds_every_panel() {
    let (s, r) = sheet(json!({}));
    assert!(!warnings(&r).iter().any(|w| w.contains("what the key map shows")), "{r}");
    let guide = find(&s, "Map Frame");
    let union = rustgis_geom::Extent::new(-46.0, -11.0, -39.0, -2.0);
    let (_, fitted) = rustgis_map::layout::fit_scale(s.map(), &union, guide.w, guide.h).unwrap();
    assert!(scale_of(guide) >= fitted, "{} {fitted}", scale_of(guide));
}

#[test]
fn a_panel_outside_the_extent_given_is_warned_about() {
    let far = [20.0, 10.0, 23.0, 13.0];
    let (s, r) = sheet(json!({"extent": [-47, -12, -38, -1], "panels": [PANELS[0], far]}));
    assert_outlines(&s, 2);
    let said: Vec<_> = warnings(&r).into_iter().filter(|w| w.contains("what the key map shows")).collect();
    assert_eq!(said, ["1 panel isn't numbered on the key map, its middle outside what the key map shows: panel 2"]);
}

#[test]
fn the_panels_outside_the_extent_given_are_warned_about_once() {
    let (far, further) = ([20.0, 10.0, 23.0, 13.0], [60.0, 10.0, 63.0, 13.0]);
    let (_, r) = sheet(json!({"extent": [-47, -12, -38, -1], "panels": [far, PANELS[0], further]}));
    let said: Vec<_> = warnings(&r).into_iter().filter(|w| w.contains("what the key map shows")).collect();
    assert_eq!(said, ["2 panels aren't numbered on the key map, their middles outside what the key map shows: panels 1, 3"]);
}

#[test]
fn the_panels_sit_under_the_key_map_on_a_tall_sheet_and_beside_it_on_a_wide_one() {
    let (tall, _) = sheet(json!({}));
    let guide = find(&tall, "Map Frame");
    for p in panels(&tall, 3) {
        assert!(p.y >= guide.y + guide.h && guide.h > p.h, "{guide:?} {p:?}");
    }
    let (wide, _) = sheet(json!({"profile": "a3-landscape"}));
    let guide = find(&wide, "Map Frame");
    for p in panels(&wide, 3) {
        assert!(p.x >= guide.x + guide.w && guide.w > p.w, "{guide:?} {p:?}");
    }
}

#[test]
fn each_panel_fits_its_extent_at_a_round_scale() {
    let (s, _) = sheet(json!({}));
    for ([w, so, e, n], panel) in PANELS.into_iter().zip(panels(&s, 3)) {
        let (_, fitted) = rustgis_map::layout::fit_scale(s.map(), &rustgis_geom::Extent::new(w, so, e, n), panel.w, panel.h).unwrap();
        assert_eq!(scale_of(panel), crate::cmd::layout::round_scale(fitted));
    }
}

#[test]
fn the_surrounds_sit_on_the_key_map() {
    let (s, _) = sheet(json!({"northArrow": "always"}));
    let guide = find(&s, "Map Frame");
    for name in ["Legend Box", "Scale Box", "North Arrow", "Locator"] {
        assert!(inside(find(&s, name), guide), "{name}: {:?} {guide:?}", find(&s, name));
    }
}

#[test]
fn texts_that_leave_the_map_no_room_are_refused() {
    let err = publish(&mut world(), json!({"profile": "a5-portrait", "title": "word ".repeat(380)})).unwrap_err();
    assert!(err.contains("the texts leave the map no room"), "{err}");
}

#[test]
fn one_undo_removes_the_whole_mosaic() {
    let (mut s, _) = sheet(json!({}));
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.project.layouts.is_empty());
}

#[test]
fn a_saved_mosaic_opens_with_its_numbered_outlines() {
    let (s, _) = sheet(json!({}));
    let text = serde_json::to_string(&s.project).unwrap();
    let opened = crate::Project::from_json(&text).unwrap();
    assert_eq!(serde_json::to_value(&opened.layouts).unwrap(), serde_json::to_value(&s.project.layouts).unwrap());
    let requires = opened.required_capabilities();
    assert!(requires.contains(&"layout-extent-numbers") && requires.contains(&"layout-extent-indicators"), "{requires:?}");
}

#[test]
fn on_the_globe_the_key_map_shows_its_panels_not_the_whole_earth() {
    let mut s = world();
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    let (whole, r) = {
        let mut other = world();
        other.run("map.projection", &json!({"type": "globe"})).unwrap();
        let r = other.run("layout.publication", &json!({"profile": "a4-portrait"})).unwrap();
        (scale_of(find(&other, "Map Frame")), r)
    };
    assert!(r["locator"].is_null(), "{r}");
    let r = publish(&mut s, json!({})).unwrap();
    assert!(scale_of(find(&s, "Map Frame")) < whole / 2.0, "{r}");
    assert!(r["locator"].is_string(), "{r}");
}

#[test]
fn every_row_of_panels_reaches_the_end_of_their_area() {
    for profile in ["a4-portrait", "a3-landscape"] {
        for n in 1..=6 {
            let some: Vec<[f64; 4]> = PANELS.into_iter().cycle().take(n).collect();
            let (s, _) = sheet(json!({"profile": profile, "panels": some}));
            let frames = panels(&s, n);
            let end = frames.iter().map(|p| p.x + p.w).fold(0.0, f64::max);
            for row in &frames {
                let reaches = frames.iter().filter(|p| (p.y - row.y).abs() < 1e-6).map(|p| p.x + p.w).fold(0.0, f64::max);
                assert!((reaches - end).abs() < 1e-6, "{profile} {n}: {reaches} {end}");
            }
        }
    }
}

#[test]
fn on_the_globe_panels_on_both_sides_of_180_are_on_the_side_the_key_map_faces() {
    let mut s = world();
    s.run("map.projection", &json!({"type": "globe"})).unwrap();
    // Together, then with a third that makes the shortest run start west of the seam.
    for (panels, middle) in [
        (json!([[178, -1, 179, 1], [-179, -1, -178, 1]]), 180.0),
        (json!([[-179, -1, -178, 1], [150, -1, 152, 1], [178, -1, 179, 1]]), 166.0),
    ] {
        publish(&mut s, json!({"panels": panels})).unwrap();
        let ElementKind::MapFrame { center, .. } = &find(&s, "Map Frame").kind else { panic!("no frame") };
        let off = (center.x - middle + 180.0_f64).rem_euclid(360.0) - 180.0;
        assert!(off.abs() < 1.0, "{panels}: {center:?}");
    }
}

#[test]
fn no_surround_covers_a_panels_number_on_the_key_map() {
    // Open sea: with nothing to cover, each surround stays in its home corner.
    let base = json!({"extent": [-30, -30, -20, -22], "northArrow": "always", "panels": [[-25.5, -26.5, -24.5, -25.5]]});
    let (plain, _) = sheet(base.clone());
    let guide = find(&plain, "Map Frame");
    let ElementKind::MapFrame { center, scale, .. } = &guide.kind else { panic!("no frame") };
    let cam = rustgis_map::layout::frame_camera(plain.map(), *center, *scale, 0.0, 0.0);
    let pt = rustgis_map::layout::PT_PER_MM;
    let names = ["Locator", "North Arrow", "Legend Box", "Scale Box"];
    for home in names {
        // A panel around the place the surround takes with none there.
        let r = find(&plain, home);
        let (x, y) = (r.x + r.w / 2.0 - guide.x, r.y + r.h / 2.0 - guide.y);
        let at = plain.map().to_lonlat(cam.to_map(x * pt, y * pt, guide.w * pt, guide.h * pt)).unwrap();
        let mut parts = base.clone();
        parts["panels"] = json!([[at.x - 0.2, at.y - 0.2, at.x + 0.2, at.y + 0.2]]);
        let (s, r) = sheet(parts);
        let (px, py) = (guide.x + x, guide.y + y);
        for name in names {
            let Some(e) = elements(&s).iter().find(|e| e.name == name) else { continue };
            let covers = px > e.x - 2.0 && px < e.x + e.w + 2.0 && py > e.y - 2.0 && py < e.y + e.h + 2.0;
            assert!(!covers, "{home}: {name} covers the number at {px} {py}: {e:?} {r}");
        }
        assert!(has_all(&s, &names), "{home}: a surround is left out: {r}");
    }
}

fn has_all(s: &Session, names: &[&str]) -> bool {
    names.iter().all(|n| elements(s).iter().any(|e| e.name == *n))
}

#[test]
fn a_panel_the_key_map_cant_number_is_warned_about_on_any_view() {
    // The globe's far side, then a flat panel half on the key map with its middle off it.
    for (globe, panel) in [(true, [140, -35, 150, -25]), (false, [-20, 35, 130, 40])] {
        let mut s = world();
        if globe {
            s.run("map.projection", &json!({"type": "globe"})).unwrap();
        }
        let r = publish(&mut s, json!({"extent": [-10, 35, 12, 60], "panels": [[0, 45, 5, 50], panel]})).unwrap();
        let said: Vec<_> = warnings(&r).into_iter().filter(|w| w.contains("what the key map shows")).collect();
        assert_eq!(said, ["1 panel isn't numbered on the key map, its middle outside what the key map shows: panel 2"], "globe {globe}");
    }
}

/// Where on the map of `s` the middle of its legend sits, as a panel's `[w, s, e, n]` around it.
fn panel_under_the_legend(s: &Session) -> Value {
    let (guide, legend) = (find(s, "Map Frame"), find(s, "Legend Box"));
    let ElementKind::MapFrame { center, scale, .. } = &guide.kind else { panic!("no frame") };
    let cam = rustgis_map::layout::frame_camera(s.map(), *center, *scale, 0.0, 0.0);
    let pt = rustgis_map::layout::PT_PER_MM;
    let (x, y) = (legend.x + legend.w / 2.0 - guide.x, legend.y + legend.h / 2.0 - guide.y);
    let at = s.map().to_lonlat(cam.to_map(x * pt, y * pt, guide.w * pt, guide.h * pt)).unwrap();
    json!([at.x - 0.05, at.y - 0.05, at.x + 0.05, at.y + 0.05])
}

/// A map running on past a narrow extent, with a long legend: veiled, the surrounds in a band.
fn narrow_extent_sheet(name: &str, panels: Value, veil: bool) -> (Session, Value) {
    let path = std::env::temp_dir().join(format!("rustgis-mosaic-{name}-{}.geojson", std::process::id()));
    let ring = json!([[[0.0, 0.0], [15.0, 0.0], [15.0, 10.0], [0.0, 10.0], [0.0, 0.0]]]);
    let feature = json!({"type": "Feature", "properties": {}, "geometry": {"type": "Polygon", "coordinates": ring}});
    std::fs::write(&path, json!({"type": "FeatureCollection", "features": [feature]}).to_string()).unwrap();
    let mut s = Session::new(Project::default());
    for _ in 0..12 {
        s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    }
    std::fs::remove_file(&path).unwrap();
    let parts = json!({"profile": "a4-landscape", "extent": [7, 4, 9, 6], "author": "", "locator": "none", "panels": panels, "veil": veil});
    let r = publish(&mut s, parts).unwrap();
    (s, r)
}

#[test]
fn a_veiled_key_maps_group_covers_no_panels_number() {
    let center = json!([7.9, 4.9, 8.1, 5.1]);
    let (plain, r) = narrow_extent_sheet("veil", json!([center]), true);
    assert_eq!(r["veiled"], json!(true), "{r}");
    let plain_scale = r["scale"].clone();
    // A second panel where the group's legend went, outside the extent.
    let under = panel_under_the_legend(&plain);
    let (s, r) = narrow_extent_sheet("veil", json!([center, under]), true);
    let at = Coord::new(
        (under[0].as_f64().unwrap() + under[2].as_f64().unwrap()) / 2.0,
        (under[1].as_f64().unwrap() + under[3].as_f64().unwrap()) / 2.0,
    );
    // Another band takes the group, so the veil stays, at the same scale (#3538).
    assert_eq!(r["veiled"], json!(true), "{r}");
    assert_eq!(r["scale"], plain_scale, "{r}");
    let guide = find(&s, "Map Frame");
    let ElementKind::MapFrame { center, scale, .. } = &guide.kind else { panic!("no frame") };
    let cam = rustgis_map::layout::frame_camera(s.map(), *center, *scale, 0.0, 0.0);
    let pt = rustgis_map::layout::PT_PER_MM;
    let (nx, ny) = cam.to_screen(s.map().to_map(at).unwrap(), guide.w * pt, guide.h * pt);
    let (px, py) = (guide.x + nx / pt, guide.y + ny / pt);
    for name in ["Legend Box", "Scale Box", "North Arrow"] {
        let Some(e) = elements(&s).iter().find(|e| e.name == name) else { continue };
        let covers = px > e.x - 2.0 && px < e.x + e.w + 2.0 && py > e.y - 2.0 && py < e.y + e.h + 2.0;
        assert!(!covers, "{name} covers the number at {px} {py}: {e:?} {r}");
    }
    assert!(!warnings(&r).iter().any(|w| w.contains("is covered by")), "{r}");
}

#[test]
fn a_mosaic_with_no_band_clear_of_its_numbers_is_as_an_unveiled_one() {
    // A panel under each place the veil's group takes, until no band at any scale is clear.
    let mut panels = vec![json!([7.9, 4.9, 8.1, 5.1])];
    let (s, r) = loop {
        let (s, r) = narrow_extent_sheet("band", json!(panels), true);
        if r["veiled"] != json!(true) || panels.len() == 6 {
            break (s, r);
        }
        panels.push(panel_under_the_legend(&s));
    };
    assert_eq!(r["veiled"], json!(false), "{r}");
    // Nothing the veil's search tried is left behind: its scale, its move, or what it counted as
    // free (#3538).
    let (off, answer) = narrow_extent_sheet("band", json!(panels), false);
    assert_eq!(r, answer);
    let placed = |s: &Session| elements(s).iter().map(|e| (e.name.clone(), e.x, e.y, e.w, e.h)).collect::<Vec<_>>();
    assert_eq!(placed(&s), placed(&off));
}
