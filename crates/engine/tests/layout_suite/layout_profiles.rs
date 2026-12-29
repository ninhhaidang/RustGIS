//! Profiles beside a layout's map frame (#2863 part 2): the commands, what they say, and how a
//! profile agrees with `profile.create`.

use rustgis_data::raster::Crs;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Data};
use rustgis_engine::{Session, sample};
use rustgis_geom::Coord;
use rustgis_map::layout::{ElementKind, Profile, ProfileSide};
use rustgis_render::testing::{grid, mantiqueira};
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
    let mut s = crate::common::new_session(sample::world_project());
    let r = grid(Crs::LonLat, (0.0, 60.0), 0.05, (400, 400), |_, lat| lat * 100.0).unwrap();
    s.map_mut().add_raster("DEM", rustgis_map::RasterLayer::from_path(r, "dem.tif"));
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    s.run("layout.update", &json!({"element": frame, "center": [10, 50], "scale": 1e7})).unwrap();
    (s, frame)
}

/// An `svg` is a north arrow's alone, even null: a profile refuses it as it does a text one (#4308).
#[test]
fn a_profile_refuses_an_svg_even_null() {
    let mut s = crate::common::new_session(sample::world_project());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let id = put_profile(&mut s, frame, ProfileSide::Bottom);
    for svg in [json!(null), json!("<svg/>")] {
        let err = s.run("layout.update", &json!({"element": id, "svg": svg})).unwrap_err();
        assert!(err.contains("only a north arrow takes an svg"), "{svg}: {err}");
    }
}

/// A profile's copy stays beside its frame, over the original, and says it took no offset.
#[test]
fn a_profiles_copy_keeps_beside_its_frame_and_says_so() {
    let mut s = crate::common::new_session(sample::world_project());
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

/// A box given to a profile sets its gap and thickness, along its frame it keeping the frame's; the
/// frame's own move takes it along and says nothing.
#[test]
fn a_box_given_to_a_profile_sets_its_gap_and_thickness() {
    let mut s = crate::common::new_session(sample::world_project());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let id = put_profile(&mut s, frame, ProfileSide::Bottom);
    let box_of = |s: &Session| s.project.layouts[0].element(id).map(|e| (e.x, e.y, e.w, e.h));
    let (x, y, w, _) = box_of(&s).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "x": 5, "h": 50})).unwrap();
    assert_eq!(box_of(&s), Some((x, y, w, 50.0)));
    let notes: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(notes.iter().any(|n| n.contains("x 5 not used")), "the frame's x kept, said: {notes:?}");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "x": x, "h": 45})).unwrap();
    // Its box, thinner, still past the A4 page's foot is said (#3389), but nothing of its x.
    let notes = said(&s, mark);
    assert!(
        notes.len() == 1 && notes[0].contains(&format!("({id}) runs")) && notes[0].contains("past the page's bottom edge"),
        "its own x is no change: {notes:?}"
    );
    let err = s.run("layout.update", &json!({"element": id, "y": "far"})).unwrap_err();
    assert!(err.contains("y is a number of mm"), "{err}");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "x": 20})).unwrap();
    // Taken along, it runs past the page's foot as far as before (#3389), which isn't said again.
    assert!(said(&s, mark).is_empty(), "the frame takes its profile along: {:?}", said(&s, mark));
    assert_eq!(box_of(&s).map(|b| b.0), Some(20.0));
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

/// A profile titled after a layer whose name is longer than a title holds keeps the first
/// characters and says it cut the rest; a short name says nothing.
#[test]
fn a_profiles_title_cut_from_a_long_layer_name_is_said() {
    let (mut s, frame) = with_dem();
    s.run("layout.update", &json!({"element": frame, "scale": 5e6})).unwrap();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10, 50]})).unwrap();
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &json!({"kind": "profile"})).unwrap()["element"].as_u64().unwrap();
    assert!(said(&s, mark).iter().all(|t| !t.contains("title cut")), "{:?}", said(&s, mark));
    assert_eq!(profile(&s, id).0.title, "DEM");
    let long = "D".repeat(150);
    s.run("layer.rename", &json!({"layer": "DEM", "name": long})).unwrap();
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &json!({"kind": "profile"})).unwrap()["element"].as_u64().unwrap();
    let cut: Vec<String> = said(&s, mark).into_iter().filter(|t| t.contains("title cut")).collect();
    assert_eq!(cut.len(), 1, "{:?}", said(&s, mark));
    assert_eq!(profile(&s, id).0.title.chars().count(), rustgis_map::layout::MAX_PROFILE_TEXT);
}

/// A map theme is a map frame's alone (#4887), even null: a profile refuses it as any other element.
#[test]
fn a_profile_takes_no_map_theme() {
    let (mut s, frame) = with_dem();
    s.run("layout.update", &json!({"element": frame, "scale": 5e6})).unwrap();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10, 50]})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "profile"})).unwrap()["element"].as_u64().unwrap();
    for theme in [Value::Null, json!("Relief")] {
        let err = s.run("layout.update", &json!({"element": id, "theme": theme})).unwrap_err();
        assert_eq!(err.to_string(), "only map frames follow a theme");
    }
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
    // Below the template's frame it runs past the A4 page's foot, which is said (#3389); nothing
    // else is.
    let notes = said(&s, mark);
    assert!(notes.len() == 1 && notes[0].contains(&format!("({id}) runs 21 mm past the page's bottom edge")), "{notes:?}");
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
    assert!(notes.iter().filter(|t| t.contains("past the page's")).count() == 1, "{notes:?}");
    let notes: Vec<String> = notes.into_iter().filter(|t| !t.contains("past the page's")).collect();
    assert!(notes.len() == 1 && notes[0].contains("1 profile(s) not drawn") && notes[0].contains("tilted"), "{notes:?}");
}

/// A profile left on a band its raster no longer has (a one-band file put in its place) is still
/// renamed, hidden and locked; only a band or layer given is checked against the raster.
#[test]
fn a_profile_on_a_lost_band_still_takes_its_name_and_visibility() {
    let (mut s, frame) = with_dem();
    let id = put_profile(&mut s, frame, ProfileSide::Bottom);
    if let Some(ElementKind::Profile(p)) = s.project.layouts[0].element_mut(id).map(|e| &mut e.kind) {
        p.band = 2;
    }
    s.run("layout.update", &json!({"element": id, "name": "Perfil", "visible": false, "locked": true})).unwrap();
    let e = s.project.layouts[0].element(id).unwrap();
    assert_eq!((e.name.as_str(), e.visible, e.locked), ("Perfil", false, true));
    let err = s.run("layout.update", &json!({"element": id, "locked": false, "band": 2})).unwrap_err();
    assert!(err.contains("'DEM' has 1 band(s)"), "{err}");
}

/// A profile is changed with `layout.update`: dragged along its frame and away from it, only its
/// gap follows, and resized, its thickness; a value past its limits is held there and said; it
/// follows its section line and its layer when they are renamed.
#[test]
fn a_profile_is_changed_and_follows_its_names() {
    let (mut s, frame) = with_dem();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10, 50]})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "profile"})).unwrap()["element"].as_u64().unwrap();
    let (_, at) = profile(&s, id);
    s.run("layout.update", &json!({"element": id, "x": 60, "y": at[1] + 4.0, "h": 40})).unwrap();
    let (p, moved) = profile(&s, id);
    assert_eq!((moved[0], p.gap, p.thickness), (at[0], 7.0, 40.0));
    // Moved to a vertical line with only x given: it goes to the right side, 8 mm off, keeping its
    // thickness, not taking the frame's width it had along the bottom.
    s.run("layout.addElement", &json!({"kind": "section", "name": "B", "at": [10, 50], "direction": "vertical"})).unwrap();
    let [fx, _, fw, _] = frame_box(&s, frame);
    s.run("layout.update", &json!({"element": id, "section": "B", "x": fx + fw + 8.0})).unwrap();
    let (p, _) = profile(&s, id);
    assert_eq!((p.side, p.gap, p.thickness), (ProfileSide::Right, 8.0, 40.0));
    s.run("layout.update", &json!({"element": id, "section": "A"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "thickness": 1000, "fill": null, "lineColor": "#1F5C84", "min": 0})).unwrap();
    assert!(said(&s, mark).iter().any(|n| n.contains("thickness 1000 held to 300")), "{:?}", said(&s, mark));
    let (p, _) = profile(&s, id);
    assert_eq!((p.thickness, p.fill, p.line_color.hex(), p.min), (300.0, None, "#1F5C84".to_string(), Some(0.0)));
    s.run("layout.update", &json!({"element": id, "min": null})).unwrap();
    assert_eq!(profile(&s, id).0.min, None, "null gives back the samples' own");
    for (bad, says) in [
        (json!({"element": id, "gap": 2, "y": 9}), "not both"),
        (json!({"element": id, "rows": 3}), "a profile takes no \"rows\""),
        (json!({"element": id, "side": "right"}), "goes bottom or top of its frame"),
    ] {
        let err = s.run("layout.update", &bad).unwrap_err();
        assert!(err.contains(says), "{bad}: {err}");
    }
    // Its section line and its layer renamed: it follows them.
    s.run("layout.update", &json!({"element": frame, "section": {"name": "a", "newName": "Serra"}})).unwrap();
    s.run("layer.rename", &json!({"layer": "DEM", "name": "Relevo"})).unwrap();
    let (p, _) = profile(&s, id);
    assert_eq!((p.section.as_str(), p.layer.as_str()), ("Serra", "Relevo"));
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
        ("png", Box::new(|s| drop(rustgis_engine::cmd::layout::layout_bytes(s, 0, false, 48.0, false).unwrap()))),
        ("pdf", Box::new(|s| drop(rustgis_engine::cmd::layout::layout_bytes(s, 0, true, 48.0, true).unwrap()))),
        ("view", Box::new(|s| drop(rustgis_engine::cmd::layout::layout_png(s, 0, 48.0, None).unwrap()))),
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

/// Each notice since `mark` that says `words`, and its loss code.
fn coded(s: &Session, mark: u64, words: &str) -> Vec<(String, Option<&'static str>)> {
    let notices = s.notices_since(mark).iter().filter(|n| n.text.contains(words));
    notices.map(|n| (n.text.clone(), n.loss().map(|c| c.spec().id))).collect()
}

/// A profile's notices carry a loss code, so a strict run, Python and MCP see them (#6163): from
/// an export and a report alike, and none when the profile is drawn whole.
#[test]
fn a_profiles_losses_carry_their_codes() {
    let (mut s, frame) = with_dem();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10, 50], "direction": "vertical"})).unwrap();
    s.run("layout.update", &json!({"element": frame, "pitch": 40})).unwrap();
    put_profile(&mut s, frame, ProfileSide::Right);
    let layout = s.project.layouts[0].name.clone();
    let mut shops = Dataset::new("Shops", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    shops.push(Some(Geometry::Point(Coord::new(10.0, 50.0))), vec![Data::Float(1.0)]);
    s.map_mut().add_dataset(shops);
    s.run("report.new", &json!({"layer": "Shops", "name": "R"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": layout, "end": true})).unwrap();
    let mark = s.notice_mark();
    rustgis_engine::cmd::layout::layout_bytes(&mut s, 0, false, 48.0, false).unwrap();
    let said = coded(&s, mark, "profile(s) not drawn");
    assert!(said.len() == 1 && said[0].1 == Some("dropped.profile"), "png: {said:?}");
    let dir = std::env::temp_dir().join(format!("rustgis-6163-{}-{:?}", std::process::id(), std::thread::current().id()));
    std::fs::create_dir_all(&dir).unwrap();
    let export = json!({"report": "R", "path": dir.join("r.pdf"), "dpi": 36});
    let mark = s.notice_mark();
    let exported = s.run("report.export", &export);
    std::fs::remove_dir_all(&dir).ok();
    exported.unwrap();
    let said = coded(&s, mark, "profile(s) not drawn");
    assert!(said.len() == 1 && said[0].0.starts_with("The report: ") && said[0].1 == Some("dropped.profile"), "report: {said:?}");
    // Flat again, it is drawn, and no profile loss is said.
    s.run("layout.update", &json!({"element": frame, "pitch": 0, "scale": 5e6})).unwrap();
    let mark = s.notice_mark();
    rustgis_engine::cmd::layout::layout_bytes(&mut s, 0, false, 48.0, false).unwrap();
    let said = coded(&s, mark, "profile(s)");
    assert!(said.is_empty(), "{said:?}");
}

/// Profiles held off their map's scale together are said in one notice with their count, not one
/// each, whether the command says it or the page drawn off the interface's thread does (#6163).
#[test]
fn profiles_held_off_their_scale_are_said_in_one_notice() {
    use rustgis_engine::cmd::layout::{ElementCheck, check_elements};
    let (mut s, frame) = with_dem();
    s.run("layout.addElement", &json!({"kind": "section", "direction": "line", "from": [9, 49], "to": [11, 50.2]})).unwrap();
    for _ in 0..2 {
        s.run("layout.addElement", &json!({"kind": "profile", "section": "A", "layer": "DEM", "scale": "frame"})).unwrap();
    }
    let one_notice = |s: &Session, mark: u64| {
        let said = coded(s, mark, "not at their map's scale");
        assert!(
            said.len() == 1 && said[0].0.starts_with("2 profile(s)") && said[0].1 == Some("approximated.profile"),
            "one notice of both: {said:?}"
        );
    };
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "scale": 1000})).unwrap();
    one_notice(&s, mark);
    let of = s.project.layouts[0].instance_id();
    s.check_elements_with_page(Some(of));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "scale": 2000})).unwrap();
    let checks = s.take_element_checks(of);
    assert_eq!(checks.iter().filter(|(_, c)| *c == ElementCheck::Profile).count(), 2, "{checks:?}");
    let page = s.project.layouts[0].clone();
    let found = check_elements(&page, &mut s.project.maps, &checks);
    s.say_element_checks(found);
    one_notice(&s, mark);
}

/// The Mantiqueira of #2863: a vertical section line of a UTM 23S frame through the Pedra da Mina,
/// whose profile `profile.create` gave again within 0.11 m over 1,600 samples of the Copernicus DEM.
/// On a relief of that frame, the profile's samples and `profile.create`'s between the line's ends,
/// as many, agree as closely: a vertical line of a UTM frame strays little from the straight line
/// of longitude and latitude between its ends.
#[test]
fn the_mantiqueira_profile_agrees_with_profile_create() {
    let mut s = crate::common::new_session(sample::world_project());
    s.run("map.projection", &json!({"type": "EPSG:31983"})).unwrap();
    // Ridges and valleys a few kilometres across, some 2,000 m of relief, as the Mantiqueira's.
    let z = |e: f64, n: f64| 1500.0 + 600.0 * (e / 2_300.0).sin() * (n / 1_700.0).cos() + 300.0 * ((e + n) / 900.0).sin();
    let r = mantiqueira(z).unwrap();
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

#[test]
fn a_profile_takes_a_turn_added_and_updated() {
    let (mut s, frame) = with_dem();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10, 50]})).unwrap();
    let id = s.run("layout.addElement", &json!({"kind": "profile", "frame": frame, "rotation": 90})).unwrap()["element"].as_u64().unwrap();
    let turn = |s: &Session| s.project.layouts[0].element(id as u32).unwrap().rotation();
    assert_eq!(turn(&s), 90.0);
    s.run("layout.update", &json!({"element": id, "rotation": 45})).unwrap();
    assert_eq!(turn(&s), 45.0);
}

/// Why a profile isn't drawn waits for a page drawn off the interface's thread, then is said in the
/// command's own words; one that is drawn says nothing (#6128).
#[test]
fn a_profile_left_to_its_page_says_why_it_is_not_drawn() {
    use rustgis_engine::cmd::layout::{ElementCheck, check_elements};
    let (mut s, frame) = with_dem();
    s.run("layout.update", &json!({"element": frame, "scale": 5e6})).unwrap();
    s.run("layout.addElement", &json!({"kind": "section", "at": [10, 50]})).unwrap();
    let of = s.project.layouts[0].instance_id();
    s.check_elements_with_page(Some(of));
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &json!({"kind": "profile"})).unwrap()["element"].as_u64().unwrap() as u32;
    let checked = |s: &mut Session| {
        let page = s.project.layouts[0].clone();
        let found = check_elements(&page, &mut s.project.maps, &[(id, ElementCheck::Profile)]);
        s.say_element_checks(found);
        said(s, mark).iter().filter(|t| t.starts_with("1 profile(s) not drawn")).count()
    };
    assert_eq!(s.take_element_checks(of), [(id, ElementCheck::Profile)]);
    assert_eq!(checked(&mut s), 0);
    // Away from the raster, there is nothing to draw it from.
    s.run("layout.update", &json!({"element": frame, "center": [120, -40]})).unwrap();
    assert_eq!(checked(&mut s), 1, "{:?}", said(&s, mark));
}
