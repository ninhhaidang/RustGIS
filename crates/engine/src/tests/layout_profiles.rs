//! Profiles beside a layout's map frame (#2863 part 2): the commands, what they say, and how a
//! profile agrees with `profile.create`.

use crate::{Session, sample};
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Data};
use rustgis_geom::Coord;
use rustgis_map::layout::{ElementKind, Profile, ProfileSide};
use serde_json::{Value, json};

/// A profile put beside the first frame of the session's first layout, and its id.
fn put_profile(s: &mut Session, frame: u32, side: ProfileSide) -> u32 {
    let l = &mut s.project.layouts[0];
    let e = l.element(frame).expect("the frame");
    let at = (e.x, e.y, e.w, e.h);
    let p = Profile::new(frame, "A".into(), "DEM".into(), side);
    l.add("Profile", p.rect(at), ElementKind::Profile(p))
}

/// A layout with a frame of the sample's map round (10, 50), a raster "DEM" of one degree's hundred
/// metres of latitude over it, and the frame's id.
fn with_dem() -> (Session, u32) {
    let mut s = Session::new(sample::world_project());
    let (n, cell) = (400usize, 0.05);
    let data = (0..n * n).map(|i| ((60.0 - ((i / n) as f64 + 0.5) * cell) * 100.0) as f32).collect();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 60.0, pixel_width: cell, pixel_height: -cell };
    let r = Raster::new("dem", n as u32, n as u32, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("DEM", rustgis_map::RasterLayer::from_path(r, "dem.tif"));
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    s.run("layout.update", &json!({"element": frame, "center": [10, 50], "scale": 1e7})).unwrap();
    (s, frame)
}

/// A profile's copy stays beside its frame, over the original, and says it took no offset.
#[test]
fn a_profiles_copy_keeps_beside_its_frame_and_says_so() {
    let mut s = Session::new(sample::world_project());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let id = put_profile(&mut s, frame, ProfileSide::Bottom);
    let mark = s.notice_mark();
    let copy = s.run("layout.duplicateElement", &json!({"element": id, "dx": 20})).unwrap()["element"].as_u64().unwrap();
    let box_of = |id: u64| s.project.layouts[0].element(id as u32).map(|e| (e.x, e.y, e.w, e.h));
    assert_eq!(box_of(copy), box_of(u64::from(id)));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("beside its frame") && t.contains("offset")), "{said:?}");
}

/// A box given to a profile is its frame's side again, and said; the frame's own move is not.
#[test]
fn a_box_given_to_a_profile_is_said_not_kept() {
    let mut s = Session::new(sample::world_project());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let id = put_profile(&mut s, frame, ProfileSide::Bottom);
    let box_of = |s: &Session| s.project.layouts[0].element(id).map(|e| (e.x, e.y, e.w, e.h));
    let at = box_of(&s);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "x": 5, "h": 50})).unwrap();
    assert_eq!(box_of(&s), at);
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("Profile") && t.contains("beside its frame")), "{said:?}");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "x": 20})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "the frame takes its profile along");
}

fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

/// Profile `id` of the first layout, and its box (x, y, w, h).
fn profile(s: &Session, id: u64) -> (Profile, [f64; 4]) {
    let e = s.project.layouts[0].element(id as u32).expect("the element");
    match &e.kind {
        ElementKind::Profile(p) => (p.clone(), [e.x, e.y, e.w, e.h]),
        _ => panic!("a profile"),
    }
}

/// Element `frame`'s box (x, y, w, h) in the first layout.
fn frame_box(s: &Session, frame: u32) -> [f64; 4] {
    let e = s.project.layouts[0].element(frame).expect("the frame");
    [e.x, e.y, e.w, e.h]
}

/// A profile is added along a section line of its frame (its first unless named), of the top
/// raster shown unless named, beside the frame on the side the line runs along; it follows the
/// frame when moved or resized, and goes with it; and all of it is undone.
#[test]
fn a_profile_is_added_follows_its_frame_and_is_undone() {
    let (mut s, frame) = with_dem();
    let err = s.run("layout.addElement", &json!({"kind": "profile"})).unwrap_err();
    assert!(err.contains("the frame has no section line"), "{err}");
    // At 1:5,000,000 the line lies on the DEM end to end, so the profile has nothing to say.
    s.run("layout.update", &json!({"element": frame, "scale": 5e6})).unwrap();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10, 50]})).unwrap();
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &json!({"kind": "profile", "unit": "m", "layout": 0, "text": null})).unwrap()["element"]
        .as_u64()
        .unwrap();
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    let (p, at) = profile(&s, id);
    assert_eq!(
        (p.section.as_str(), p.layer.as_str(), p.side, p.title.as_str(), p.unit.as_str()),
        ("A", "DEM", ProfileSide::Bottom, "DEM", "m")
    );
    let [fx, fy, fw, fh] = frame_box(&s, frame);
    assert_eq!(at, [fx, fy + fh + p.gap, fw, p.thickness]);
    // Refused, nothing changed: a side across its line, a key it doesn't read, a box of its own.
    for (bad, says) in [
        (json!({"kind": "profile", "side": "left"}), "goes bottom or top of its frame"),
        (json!({"kind": "profile", "rows": 5}), "a profile takes no \"rows\""),
        (json!({"kind": "profile", "x": 5}), "a profile's box is its frame's side"),
        (json!({"kind": "profile", "layer": "Countries"}), "no raster layer 'Countries'"),
        (json!({"kind": "profile", "band": 2}), "'DEM' has 1 band(s)"),
        (json!({"kind": "profile", "band": 0}), "band is a whole number from 1"),
        (json!({"kind": "profile", "min": 9, "max": 1}), "min (9) isn't below max (1)"),
        (json!({"kind": "profile", "min": 5, "max": 5}), "min (5) isn't below max (5)"),
    ] {
        let err = s.run("layout.addElement", &bad).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    assert_eq!(s.project.layouts[0].elements.iter().filter(|e| e.kind.is_profile()).count(), 1);
    // The frame moved and resized: the profile with it.
    s.run("layout.update", &json!({"element": frame, "x": 20, "y": 30, "w": 120})).unwrap();
    let (p, at) = profile(&s, id);
    assert_eq!(at, [20.0, 30.0 + fh + p.gap, 120.0, p.thickness]);
    // Its frame removed, it goes with it; undone, both are back.
    s.run("layout.removeElement", &json!({"element": frame})).unwrap();
    assert!(s.project.layouts[0].element(id as u32).is_none());
    s.run("edit.undo", &Value::Null).unwrap();
    assert!(s.project.layouts[0].element(id as u32).is_some());
    // Added beside a tilted frame, it says it isn't drawn, and why.
    s.run("layout.update", &json!({"element": frame, "pitch": 40})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "profile"})).unwrap();
    let notes = said(&s, mark);
    assert!(notes.len() == 1 && notes[0].contains("1 profile(s) not drawn") && notes[0].contains("tilted"), "{notes:?}");
}

/// A profile its page can't draw says so when the page is drawn: beside a tilted frame, one notice
/// naming it and why, from a PNG, a PDF and the picture `view_map` draws alike, and from a report
/// with its layout named.
#[test]
fn a_profile_not_drawn_is_said() {
    let (mut s, frame) = with_dem();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10, 50], "direction": "vertical"})).unwrap();
    s.run("layout.update", &json!({"element": frame, "pitch": 40})).unwrap();
    let id = put_profile(&mut s, frame, ProfileSide::Right);
    let notes = vec![format!(
        "1 profile(s) not drawn: 'Profile' ({id}): its frame is tilted or on the globe, where a line straight on the page isn't a section of the ground"
    )];
    let drawn: Vec<(&str, Box<dyn Fn(&mut Session)>)> = vec![
        ("png", Box::new(|s| drop(crate::cmd::layout::layout_bytes(s, 0, false, 48.0, false).unwrap()))),
        ("pdf", Box::new(|s| drop(crate::cmd::layout::layout_bytes(s, 0, true, 48.0, true).unwrap()))),
        ("view", Box::new(|s| drop(crate::cmd::layout::layout_png(s, 0, 48.0, None).unwrap()))),
    ];
    let profile_notes = |s: &Session, mark: u64| said(s, mark).into_iter().filter(|n| n.contains("profile(s)")).collect::<Vec<_>>();
    for (how, export) in &drawn {
        let mark = s.notice_mark();
        export(&mut s);
        assert_eq!(profile_notes(&s, mark), notes, "{how}");
    }
    let layout = s.project.layouts[0].name.clone();
    let mut shops = Dataset::new("Shops", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    shops.push(Some(Geometry::Point(Coord::new(10.0, 50.0))), vec![Data::Float(1.0)]);
    s.map_mut().add_dataset(shops);
    s.run("report.new", &json!({"layer": "Shops", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": layout, "end": true})).unwrap();
    let dir = std::env::temp_dir().join(format!("rustgis-2863c-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mark = s.notice_mark();
    let exported = s.run("report.export", &json!({"report": "R", "path": dir.join("r.pdf"), "dpi": 36}));
    std::fs::remove_dir_all(&dir).ok();
    exported.unwrap();
    let why = "its frame is tilted or on the globe, where a line straight on the page isn't a section of the ground";
    assert_eq!(profile_notes(&s, mark), [format!("The report: 1 profile(s) not drawn: 'Profile' ({id}) in layout '{layout}': {why}")]);
    // Flat again, it is drawn, and nothing is said.
    s.run("layout.update", &json!({"element": frame, "pitch": 0})).unwrap();
    for (how, export) in &drawn {
        let mark = s.notice_mark();
        export(&mut s);
        assert!(profile_notes(&s, mark).is_empty(), "{how}: {:?}", said(&s, mark));
    }
}

/// The Mantiqueira of #2863: a vertical section line of a UTM 23S frame through the Pedra da Mina,
/// whose profile `profile.create` gave again within 0.11 m over 1,600 samples of the Copernicus DEM.
/// On a relief of that frame, the profile's samples and `profile.create`'s between the line's ends,
/// as many, agree as closely: a vertical line of a UTM frame strays little from the straight line
/// of longitude and latitude between its ends.
#[test]
fn the_mantiqueira_profile_agrees_with_profile_create() {
    let mut s = Session::new(sample::world_project());
    s.run("map.projection", &json!({"type": "EPSG:31983"})).unwrap();
    let crs = Crs::from_epsg(31983).unwrap();
    let to = crs.transformer().unwrap();
    let mid = to.from_lonlat(Coord::new(-44.715, -22.412)).unwrap();
    let (cols, rows, cell) = (1600usize, 1000usize, 30.0);
    let (x0, y0) = (((mid.x - 24_000.0) / cell).round() * cell, ((mid.y + 15_000.0) / cell).round() * cell);
    // Ridges and valleys a few kilometres across, some 2,000 m of relief, as the Mantiqueira's.
    let z = |e: f64, n: f64| 1500.0 + 600.0 * (e / 2_300.0).sin() * (n / 1_700.0).cos() + 300.0 * ((e + n) / 900.0).sin();
    let data = (0..rows * cols).map(|i| z(x0 + ((i % cols) as f64 + 0.5) * cell, y0 - ((i / cols) as f64 + 0.5) * cell) as f32).collect();
    let gt = GeoTransform { origin_x: x0, origin_y: y0, pixel_width: cell, pixel_height: -cell };
    let r = Raster::new("dem", cols as u32, rows as u32, vec![data], gt, crs, None, ColorHint::Gray, "Float32").unwrap();
    s.map_mut().add_raster("DEM", rustgis_map::RasterLayer::from_path(r, "dem.tif"));
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "blank"})).unwrap();
    s.run("layout.addFrame", &json!({})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    s.run(
        "layout.update",
        &json!({"element": frame, "x": 30, "y": 34, "w": 186, "h": 112, "center": [-44.715, -22.412], "scale": 200_000}),
    )
    .unwrap();
    s.run("layout.addElement", &json!({"kind": "section", "direction": "vertical", "at": [-44.8429, -22.4282]})).unwrap();
    let id = put_profile(&mut s, frame, ProfileSide::Right);
    let ElementKind::Profile(p) = &s.project.layouts[0].element(id).unwrap().kind else { panic!("a profile") };
    let (samples, _) = rustgis_render::layout::profile_samples(&s.project.layouts[0], &s.project.maps, p).unwrap();
    // The line's ends on the ground, as the frame shows them.
    let map = &s.project.maps[0];
    let ElementKind::MapFrame { center, scale, .. } = &s.project.layouts[0].element(frame).unwrap().kind else { panic!("a frame") };
    let cam = rustgis_map::layout::frame_camera(map, *center, *scale, 0.0, 0.0);
    let (fw, fh) = (186.0 * rustgis_map::layout::PT_PER_MM, 112.0 * rustgis_map::layout::PT_PER_MM);
    let (x, _) = cam.try_to_screen(map.to_map(Coord::new(-44.8429, -22.4282)).unwrap(), fw, fh).unwrap();
    let ends: Vec<[f64; 2]> =
        [0.0, fh].iter().map(|y| map.to_lonlat(cam.try_to_map(x, *y, fw, fh).unwrap()).unwrap()).map(|c| [c.x, c.y]).collect();
    let n = samples.values.len();
    assert!(n > 700, "a sample a cell: {n}");
    let got = s.run("profile.create", &json!({"layer": "DEM", "points": ends, "samples": n})).unwrap();
    let theirs: Vec<f64> = got["samples"].as_array().unwrap().iter().map(|r| r["elevation"].as_f64().unwrap()).collect();
    assert_eq!(theirs.len(), n);
    let off = samples.values.iter().zip(&theirs).map(|(a, b)| (a.unwrap() - b).abs()).fold(0.0, f64::max);
    assert!(off < 0.5, "{off} m apart");
    // Its length is the frame's height on the ground (112 mm at 1:200,000, the UTM scale factor
    // aside) on the ellipsoid; profile.create's, on the sphere, a few tenths of a percent longer.
    let (ours, theirs) = (*samples.metres.last().unwrap(), got["length"].as_f64().unwrap());
    assert!((ours / 22_400.0 - 1.0).abs() < 0.002, "{ours} m");
    assert!((theirs / ours - 1.0).abs() < 0.006, "{theirs} m against {ours} m");
}
