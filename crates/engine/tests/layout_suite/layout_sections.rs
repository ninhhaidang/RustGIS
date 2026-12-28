//! Section lines on a layout's map frame (#2863): the commands, what they say, and the capability
//! their layouts and commands require.

use rustgis_data::raster::Crs;
use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value as Data};
use rustgis_engine::{Project, Session, sample};
use rustgis_geom::Coord;
use rustgis_map::layout::{ElementKind, MAX_SECTIONS, SECTION_COLOR, SECTION_WIDTH, SECTION_WIDTHS, Section, SectionLine};
use rustgis_render::layout::{ProfileSamples, profile_samples};
use rustgis_render::testing::grid;
use serde_json::{Value, json};

/// A layout with a frame of the sample's map round (10, 50), and the frame's id.
fn with_frame() -> (Session, u64) {
    let mut s = crate::common::new_session(sample::world_project());
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let frame = u64::from(s.project.layouts[0].first_frame().unwrap());
    s.run("layout.update", &json!({"element": frame, "center": [10, 50], "scale": 1e7})).unwrap();
    (s, frame)
}

fn sections(s: &Session, frame: u64) -> Vec<Section> {
    match s.project.layouts[0].element(frame as u32).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { sections, .. }) => sections.clone(),
        _ => panic!("a map frame"),
    }
}

fn said(s: &Session, mark: u64) -> Vec<String> {
    s.notices_since(mark).iter().map(|n| n.text.clone()).collect()
}

#[test]
fn section_lines_are_added_changed_removed_and_undone() {
    let (mut s, frame) = with_frame();
    let mark = s.notice_mark();
    let r = s.run("layout.addElement", &json!({"kind": "section"})).unwrap();
    assert_eq!(r, json!({"element": frame, "section": "A"}));
    let middle = Coord::new(10.0, 50.0);
    assert_eq!(sections(&s, frame), vec![Section::new("A".into(), SectionLine::Horizontal(middle))]);
    let r = s
        .run(
            "layout.addElement",
            &json!({"kind": "section", "frame": frame, "name": "a2", "direction": "vertical", "at": [11, 49], "color": "#1F5C84", "width": 1, "dash": [6, 3], "layout": 0, "text": null}),
        )
        .unwrap();
    assert_eq!(r["section"], json!("a2"));
    s.run("layout.addElement", &json!({"kind": "section"})).unwrap();
    assert_eq!(sections(&s, frame).iter().map(|x| x.name.clone()).collect::<Vec<_>>(), ["A", "a2", "B"]);
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    // Changed by name (any case), the keys not given keeping theirs.
    s.run("layout.update", &json!({"element": frame, "section": {"name": "A2", "newName": "Serra", "at": [9, 51]}})).unwrap();
    let serra = &sections(&s, frame)[1];
    assert_eq!((serra.name.as_str(), serra.line.clone()), ("Serra", SectionLine::Vertical(Coord::new(9.0, 51.0))));
    assert_eq!((serra.color.hex(), serra.width, serra.dash.is_some()), ("#1F5C84".to_string(), 1.0, true));
    s.run("layout.update", &json!({"element": frame, "section": {"name": "serra", "direction": "horizontal", "dash": null}})).unwrap();
    assert_eq!(sections(&s, frame)[1].line, SectionLine::Horizontal(Coord::new(9.0, 51.0)), "the place kept");
    assert!(sections(&s, frame)[1].dash.is_none());
    // A copy of the frame has its own; removed, and undone in one step.
    let copy = s.run("layout.duplicateElement", &json!({"element": frame})).unwrap()["element"].as_u64().unwrap();
    s.run("layout.update", &json!({"element": frame, "section": {"name": "Serra", "remove": true}})).unwrap();
    assert_eq!((sections(&s, frame).len(), sections(&s, copy).len()), (2, 3));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(sections(&s, frame).len(), 3);
    // A bad value is refused, changing nothing else either; so is a change to a locked frame.
    let before = s.project.layouts[0].clone();
    for (bad, key) in [
        (json!({"name": "A", "at": [200, 0]}), "at is"),
        (json!({"name": "A", "at": "here"}), "at is"),
        (json!({"name": "A", "direction": "spiral"}), "direction is"),
        (json!({"name": "A", "direction": "line"}), "needs from and to"),
        (json!({"name": "A", "color": 3}), "color"),
        (json!({"name": "A", "width": "thin"}), "width"),
        (json!({"name": "A", "dash": "dotted"}), "dash"),
        (json!({"name": "A", "newName": "b"}), "already has a section line 'B'"),
        (json!({"name": "A", "newName": " "}), "newName"),
        (json!({"name": "A", "newName": "n".repeat(21)}), "at most 20"),
        (json!({"name": "A", "rows": 3}), "rows"),
        (json!({"name": "A", "remove": "x"}), "remove"),
        // A line being removed has no place or width to change: refused rather than dropped.
        (json!({"name": "A", "remove": true, "at": [1, 2]}), "a removed section line takes no \"at\""),
        (json!({"name": "A", "width": 3, "remove": true}), "a removed section line takes no \"width\""),
        (json!({"name": "Z"}), "no section line 'Z'"),
        (json!({"at": [0, 0]}), "name"),
        (json!(false), "section is an object"),
    ] {
        let err = s.run("layout.update", &json!({"element": frame, "x": 3, "section": bad})).unwrap_err();
        assert!(err.contains(key), "{bad}: {err}");
    }
    for (bad, key) in [
        (json!({"name": "b"}), "already has"),
        (json!({"name": 5}), "name"),
        (json!({"direction": "spiral"}), "direction is"),
        (json!({"at": [0]}), "at is"),
        (json!({"background": {}}), "takes no background"),
        // What it doesn't read, a box or a text's, is refused rather than dropped.
        (json!({"x": 10}), "a section takes no \"x\""),
        (json!({"text": "hi"}), "a section takes no \"text\""),
        (json!({"angle": 30}), "a section takes no \"angle\""),
        (json!({"newName": "b"}), "a section takes no \"newName\""),
    ] {
        let mut p = bad.clone();
        p["kind"] = json!("section");
        assert!(s.run("layout.addElement", &p).unwrap_err().contains(key), "{bad}");
    }
    assert_eq!(s.project.layouts[0], before);
    s.run("layout.update", &json!({"element": frame, "locked": true})).unwrap();
    assert!(s.run("layout.addElement", &json!({"kind": "section", "frame": frame})).is_err());
    assert!(s.run("layout.update", &json!({"element": frame, "section": {"name": "A", "remove": true}})).is_err());
    s.run("layout.update", &json!({"element": frame, "locked": false})).unwrap();
    // Only a section has a direction and a place, and only a map frame holds one; a name given for
    // another kind is ignored, and said so, as it was before sections took one.
    for key in ["direction", "at"] {
        let mut p = json!({"kind": "rectangle"});
        p[key] = json!("x");
        assert!(s.run("layout.addElement", &p).unwrap_err().contains("only sections"), "{key}");
    }
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "rectangle", "name": "x"})).unwrap();
    assert!(said(&s, mark)[0].contains("ignores \"name\""), "{:?}", said(&s, mark));
    // A grid and an extent indicator refuse any key they don't read (#2890).
    for kind in ["grid", "extentIndicator"] {
        let e = s.run("layout.addElement", &json!({"kind": kind, "name": "x"})).unwrap_err();
        assert!(e.contains("takes no \"name\""), "{e}");
    }
    let rect = s.run("layout.addElement", &json!({"kind": "rectangle"})).unwrap()["element"].clone();
    let err = s.run("layout.update", &json!({"element": rect, "section": {"name": "A"}})).unwrap_err();
    assert!(err.contains("only map frames"), "{err}");
    // A width out of range is held to it, and said; the most a frame holds, refused past it.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": frame, "section": {"name": "A", "width": 99}})).unwrap();
    assert_eq!(sections(&s, frame)[0].width, SECTION_WIDTHS.1);
    assert!(said(&s, mark)[0].contains("section width 99 held to 20"), "{:?}", said(&s, mark));
    for _ in sections(&s, frame).len()..MAX_SECTIONS {
        s.run("layout.addElement", &json!({"kind": "section"})).unwrap();
    }
    let err = s.run("layout.addElement", &json!({"kind": "section"})).unwrap_err();
    assert!(err.contains("at most 26"), "{err}");
    assert_eq!((sections(&s, frame)[2].color, sections(&s, frame)[2].width), (SECTION_COLOR, SECTION_WIDTH));
}

/// A section line whose place its frame doesn't show isn't drawn, which adding it, changing it and
/// every export say, a series' PDF with the pages; one drawn says nothing.
#[test]
fn a_section_line_not_drawn_is_said() {
    let (mut s, frame) = with_frame();
    let said_of = |s: &mut Session, run: &mut dyn FnMut(&mut Session)| {
        let mark = s.notice_mark();
        run(s);
        said(s, mark).into_iter().filter(|t| t.contains("section line(s)")).collect::<Vec<_>>()
    };
    let drawn: Vec<(&str, Box<dyn Fn(&mut Session)>)> = vec![
        ("png", Box::new(|s| drop(rustgis_engine::cmd::layout::layout_bytes(s, 0, false, 96.0, false).unwrap()))),
        ("pdf", Box::new(|s| drop(rustgis_engine::cmd::layout::layout_bytes(s, 0, true, 96.0, true).unwrap()))),
        ("view", Box::new(|s| drop(rustgis_engine::cmd::layout::layout_png(s, 0, 96.0, None).unwrap()))),
    ];
    let one = |s: &mut Session, p: Value| s.run("layout.addElement", &p).map(drop).unwrap();
    assert!(said_of(&mut s, &mut |s| one(s, json!({"kind": "section"}))).is_empty());
    for (how, export) in &drawn {
        assert!(said_of(&mut s, &mut |s| export(s)).is_empty(), "{how}");
    }
    let note = said_of(&mut s, &mut |s| one(s, json!({"kind": "section", "at": [-150, 0]})));
    assert_eq!(note.len(), 1, "{note:?}");
    assert!(note[0].starts_with("1 section line(s) not drawn: 'B' of ") && note[0].ends_with("its place is outside the frame"), "{note:?}");
    for (how, export) in &drawn {
        assert_eq!(said_of(&mut s, &mut |s| export(s)), note, "{how}");
    }
    let change = |s: &mut Session, p: Value| s.run("layout.update", &json!({"element": frame, "section": p})).map(drop).unwrap();
    assert!(said_of(&mut s, &mut |s| change(s, json!({"name": "B", "at": [10, 50]}))).is_empty(), "brought into the frame");
    assert_eq!(said_of(&mut s, &mut |s| change(s, json!({"name": "B", "at": [-150, 0]}))), note);
    assert!(said_of(&mut s, &mut |s| change(s, json!({"name": "B", "remove": true}))).is_empty());
    // On a hidden frame nothing is drawn, so nothing is missing.
    one(&mut s, json!({"kind": "section", "at": [-150, 0]}));
    s.run("layout.update", &json!({"element": frame, "visible": false})).unwrap();
    assert!(said_of(&mut s, &mut |s| drop(rustgis_engine::cmd::layout::layout_bytes(s, 0, false, 96.0, false).unwrap())).is_empty());
    s.run("layout.update", &json!({"element": frame, "visible": true})).unwrap();
    // A series moves the frame, and the line stays at its place: the PDF says how many pages lack
    // it, and the layout is left as it was.
    change(&mut s, json!({"name": "B", "remove": true}));
    s.run("layout.series", &json!({"layer": "Lakes"})).unwrap();
    let before = s.project.layouts[0].clone();
    let note = said_of(&mut s, &mut |s| drop(rustgis_engine::cmd::layout::layout_bytes(s, 0, true, 36.0, true).unwrap()));
    assert!(note.len() == 1 && note[0].contains("'A' of ") && note[0].contains(" pages: its place"), "{note:?}");
    assert_eq!(s.project.layouts[0], before);
    // On the globe some pages are too far round for its place, others only beside it: one line all
    // the same, each reason with its pages.
    s.project.maps[0].projection = rustgis_map::Projection::Globe;
    let note = said_of(&mut s, &mut |s| drop(rustgis_engine::cmd::layout::layout_bytes(s, 0, true, 36.0, true).unwrap()));
    assert_eq!(note.len(), 1, "{note:?}");
    assert!(note[0].starts_with("1 section line(s) not drawn: 'A' of ") && note[0].matches("'A' of ").count() == 1, "{note:?}");
    for why in [" pages: its place is outside the frame", " pages: its place isn't one the frame's map shows"] {
        assert!(note[0].contains(why), "{note:?}");
    }
}

/// A report's layout page is drawn as the layout's own export is, and says the same of a section
/// line it can't draw, once a layout, as an image as in a PDF.
#[test]
fn a_report_says_a_section_line_its_layout_page_does_not_draw() {
    let (mut s, _) = with_frame();
    s.run("layout.addElement", &json!({"kind": "section", "at": [-150, 0]})).unwrap();
    let layout = s.project.layouts[0].name.clone();
    s.run("report.new", &json!({"layer": "Countries", "name": "R", "fields": ["name"], "where": "name LIKE 'F%'"})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": layout})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": layout, "end": true})).unwrap();
    /// Removed however the test ends.
    struct Dir(std::path::PathBuf);
    impl Drop for Dir {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }
    let dir = Dir(std::env::temp_dir().join(format!("rustgis-report-sections-{}", std::process::id())));
    std::fs::create_dir_all(&dir.0).unwrap();
    for file in ["r.pdf", "r.png"] {
        let mark = s.notice_mark();
        s.run("report.export", &json!({"report": "R", "path": dir.0.join(file).display().to_string(), "dpi": 36})).unwrap();
        let note: Vec<_> = said(&s, mark).into_iter().filter(|t| t.contains("section line(s)")).collect();
        assert_eq!(note.len(), 1, "{file}: {note:?}");
        assert!(
            note[0].contains(&format!("'{layout}'")) && note[0].contains("'A' of ") && note[0].ends_with("its place is outside the frame"),
            "{note:?}"
        );
    }
    // Two layouts that each leave one out: one notice counting both, each named with its layout.
    s.run("layout.new", &json!({"page": "a4", "template": "map"})).unwrap();
    let second = s.project.layouts[1].name.clone();
    let other = u64::from(s.project.layouts[1].first_frame().unwrap());
    s.run("layout.update", &json!({"layout": 1, "element": other, "center": [10, 50], "scale": 1e7})).unwrap();
    s.run("layout.addElement", &json!({"layout": 1, "kind": "section", "at": [-150, 0]})).unwrap();
    s.run("report.existingTemplate", &json!({"report": "R", "layout": second})).unwrap();
    let mark = s.notice_mark();
    s.run("report.export", &json!({"report": "R", "path": dir.0.join("r.pdf").display().to_string(), "dpi": 36})).unwrap();
    let note: Vec<_> = said(&s, mark).into_iter().filter(|t| t.contains("section line(s)")).collect();
    assert_eq!(note.len(), 1, "{note:?}");
    assert!(
        note[0].contains("2 section line(s) not drawn")
            && note[0].contains(&format!("'{layout}'"))
            && note[0].contains(&format!("'{second}'")),
        "{note:?}"
    );
    s.run("layout.update", &json!({"layout": 1, "element": other, "section": {"name": "A", "remove": true}})).unwrap();
    // Brought into the frame, nothing is said.
    let frame = u64::from(s.project.layouts[0].first_frame().unwrap());
    s.run("layout.update", &json!({"layout": 0, "element": frame, "section": {"name": "A", "at": [10, 50]}})).unwrap();
    let mark = s.notice_mark();
    s.run("report.export", &json!({"report": "R", "path": dir.0.join("r.pdf").display().to_string(), "dpi": 36})).unwrap();
    assert!(!said(&s, mark).iter().any(|t| t.contains("section line(s)")));
}

/// Section lines are required where they are saved, so an older reader refuses the project instead
/// of drawing its frames without them and saving it so. A layout without one needs nothing.
#[test]
fn section_capability_follows_saved_layouts_and_commands() {
    let fixture = Project::from_json(include_str!("../../../../schema/fixtures/layout_section.rgis")).unwrap();
    let saved = serde_json::to_value(&fixture).unwrap();
    assert_eq!(saved["requires"], json!(["layout-section"]));
    let frames = &saved["layouts"][0]["elements"];
    assert!(frames[0]["kind"]["MapFrame"].get("sections").is_none());
    let file: Value = serde_json::from_str(include_str!("../../../../schema/fixtures/layout_section.rgis")).unwrap();
    assert_eq!(
        frames[1]["kind"]["MapFrame"]["sections"][1]["name"],
        file["layouts"][0]["elements"][1]["kind"]["MapFrame"]["sections"][1]["name"]
    );
    assert_eq!(Project::from_json(&saved.to_string()).unwrap().layouts, fixture.layouts);
    let mut clean = fixture;
    for e in &mut clean.layouts[0].elements {
        if let ElementKind::MapFrame { sections, .. } = &mut e.kind {
            sections.clear();
        }
    }
    let base = serde_json::to_value(&clean).unwrap();
    assert!(base.get("requires").is_none(), "no section lines need nothing");
    let layout = |v: &Value| json!({"text": v["layouts"][0].to_string()});
    for (command, params, required) in [
        ("layout.addElement", json!({"kind": "section", "name": "A"}), true),
        ("layout.addElement", json!({"kind": "grid"}), false),
        ("layout.update", json!({"element": 2, "section": {"name": "A", "width": 2}}), true),
        ("layout.update", json!({"element": 2, "section": null}), false),
        ("layout.import", layout(&saved), true),
        ("layout.import", layout(&base), false),
        // A report's template is a layout file read as `layout.import` reads it.
        ("report.existingTemplate", layout(&saved), true),
        ("report.existingTemplate", layout(&base), false),
    ] {
        let script = format!("{command} {params}");
        for step in [
            json!({"title": "S", "command": command, "params": params}),
            json!({"title": "S", "command": "script.run", "params": {"script": script}}),
        ] {
            let mut document = base.clone();
            document["tasks"] = json!([{"name": "Task", "steps": [step]}]);
            let saved = serde_json::to_value(Project::from_json(&document.to_string()).unwrap()).unwrap();
            let expected = if required { json!(["layout-section"]) } else { Value::Null };
            assert_eq!(saved.get("requires").cloned().unwrap_or_default(), expected, "{command} {params}");
        }
    }
    let mut unknown = saved;
    unknown["requires"] = json!(["layout-section", "future-section"]);
    assert!(Project::from_json(&unknown.to_string()).unwrap_err().contains("future-section"));
}

/// `with_frame`, with a raster "DEM" whose value is a hundred times the latitude, and a line layer
/// "Ridges" of one three-vertex line (`n` = 1), one of two parts that don't join (`n` = 2) and one
/// of two that do (`n` = 3).
fn with_ground() -> (Session, u64) {
    let (mut s, frame) = with_frame();
    let dem = grid(Crs::LonLat, (0.0, 60.0), 0.05, (400, 400), |_, lat| lat * 100.0).unwrap();
    s.map_mut().add_raster("DEM", rustgis_map::RasterLayer::from_path(dem, "dem.tif"));
    let c = Coord::new;
    let mut ds = Dataset::new("Ridges", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
    ds.push(Some(Geometry::Line(vec![vec![c(8.0, 49.0), c(10.0, 50.5), c(12.0, 49.5)]])), vec![Data::Int(1)]);
    ds.push(Some(Geometry::Line(vec![vec![c(8.0, 49.0), c(9.0, 49.0)], vec![c(10.0, 49.0), c(11.0, 49.0)]])), vec![Data::Int(2)]);
    ds.push(Some(Geometry::Line(vec![vec![c(8.0, 50.0), c(9.0, 50.0)], vec![c(9.0, 50.0), c(9.0, 51.0)]])), vec![Data::Int(3)]);
    s.map_mut().add_dataset(ds);
    (s, frame)
}

/// A new profile of section `name`, its element and what it reads.
fn profile_of(s: &mut Session, name: &str) -> (u32, ProfileSamples) {
    let added = s.run("layout.addElement", &json!({"kind": "profile", "section": name, "layer": "DEM"})).unwrap();
    let id = added["element"].as_u64().unwrap() as u32;
    let l = &s.project.layouts[0];
    let Some(ElementKind::Profile(p)) = l.element(id).map(|e| &e.kind) else { panic!("a profile") };
    let (samples, _) = profile_samples(l, &s.project.maps, p).unwrap();
    (id, samples)
}

#[test]
fn a_line_section_reads_the_ground_from_a_to_b_and_places_its_profile_freely() {
    let (mut s, frame) = with_ground();
    let (a, b) = (Coord::new(9.0, 49.0), Coord::new(11.0, 50.2));
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "section", "direction": "line", "from": [a.x, a.y], "to": [b.x, b.y]})).unwrap();
    assert_eq!(sections(&s, frame)[0].line, SectionLine::Line([a, b]));
    let (id, samples) = profile_of(&mut s, "A");
    // Under a frame that fills the page, the new profile runs past it: said, as any element's.
    assert!(said(&s, mark).iter().all(|t| t.contains("past the page")), "{:?}", said(&s, mark));
    // The ground distance A to B, and the values `profile.create` reads along the same two places.
    let length = *samples.metres.last().unwrap();
    assert!((length / rustgis_geom::wgs84_distance_m(a, b) - 1.0).abs() < 1e-3, "{length}");
    let n = samples.values.len();
    let read = s.run("profile.create", &json!({"layer": "DEM", "points": [[a.x, a.y], [b.x, b.y]], "samples": n})).unwrap();
    for (row, value) in read["samples"].as_array().unwrap().iter().zip(&samples.values) {
        assert!((row["elevation"].as_f64().unwrap() - value.unwrap()).abs() < 0.2, "{row} {value:?}");
    }
    // Under its frame unless placed; its box is its own, which the frame's move leaves.
    let box_of = |s: &Session| s.project.layouts[0].element(id).map(|e| (e.x, e.y, e.w, e.h)).unwrap();
    s.run("layout.update", &json!({"element": id, "x": 11, "y": 12, "w": 90, "h": 33})).unwrap();
    s.run("layout.update", &json!({"element": frame, "x": 20})).unwrap();
    assert_eq!(box_of(&s), (11.0, 12.0, 90.0, 33.0));
    // Its copy takes the offset, as any element's does, and no notice says otherwise.
    let mark = s.notice_mark();
    let copy = s.run("layout.duplicateElement", &json!({"element": id, "dx": 20, "dy": 0})).unwrap()["element"].as_u64().unwrap();
    assert_eq!(s.project.layouts[0].element(copy as u32).map(|e| e.x), Some(31.0));
    assert!(said(&s, mark).iter().all(|t| !t.contains("takes no offset")), "{:?}", said(&s, mark));
    for bad in [json!({"gap": 4}), json!({"thickness": 40}), json!({"side": "top"})] {
        let mut p = bad.clone();
        p["element"] = json!(id);
        let err = s.run("layout.update", &p).unwrap_err();
        assert!(err.contains("takes no"), "{bad}: {err}");
    }
    // One end changed, the other kept; back to horizontal, its profile goes beside the frame.
    s.run("layout.update", &json!({"element": frame, "section": {"name": "A", "to": [11, 49.5]}})).unwrap();
    assert_eq!(sections(&s, frame)[0].line, SectionLine::Line([a, Coord::new(11.0, 49.5)]));
    s.run("layout.update", &json!({"element": frame, "section": {"name": "A", "direction": "horizontal"}})).unwrap();
    assert_eq!(sections(&s, frame)[0].line, SectionLine::Horizontal(a));
    assert_ne!(box_of(&s), (11.0, 12.0, 90.0, 33.0));
}

#[test]
fn a_path_section_keeps_the_feature_and_its_axis_is_the_lines_length() {
    let (mut s, frame) = with_ground();
    // The selection is not what is read: `where` is.
    s.run("select.byAttributes", &json!({"layer": "Ridges", "where": "n = 3"})).unwrap();
    s.run("layout.addElement", &json!({"kind": "section", "direction": "path", "layer": "Ridges", "where": "n = 1"})).unwrap();
    let c = Coord::new;
    let path = vec![c(8.0, 49.0), c(10.0, 50.5), c(12.0, 49.5)];
    assert_eq!(sections(&s, frame)[0].line, SectionLine::Path(path.clone()));
    let (_, samples) = profile_of(&mut s, "A");
    let length: f64 = path.windows(2).map(|w| rustgis_geom::wgs84_distance_m(w[0], w[1])).sum();
    let axis = *samples.metres.last().unwrap();
    assert!((axis / length - 1.0).abs() < 1e-3, "{axis} {length}");
    // The middle vertex, the highest place, falls where the line turns.
    let turn = rustgis_geom::wgs84_distance_m(path[0], path[1]);
    let top = samples.values.iter().enumerate().max_by(|a, b| a.1.unwrap().total_cmp(&b.1.unwrap())).unwrap().0;
    assert!((samples.metres[top] - turn).abs() < 2.0 * axis / samples.values.len() as f64, "{}", samples.metres[top]);
    // Parts that join end to end are one line.
    s.run("layout.addElement", &json!({"kind": "section", "direction": "path", "layer": "Ridges", "where": "n = 3"})).unwrap();
    assert_eq!(sections(&s, frame)[1].line, SectionLine::Path(vec![c(8.0, 50.0), c(9.0, 50.0), c(9.0, 51.0)]));
    // Its layer by id too, as other elements take one.
    let ridges = s.map().layer_by_name("Ridges").unwrap().id;
    s.run("layout.addElement", &json!({"kind": "section", "direction": "path", "layer": ridges, "where": "n = 1"})).unwrap();
    assert_eq!(sections(&s, frame)[2].line, SectionLine::Path(path));
    let before = s.project.layouts[0].clone();
    for (bad, key) in [
        (json!({"layer": "Ridges", "where": "n > 1"}), "matches 2"),
        (json!({"layer": "Ridges", "where": "n = 9"}), "matches 0"),
        (json!({"layer": "Ridges", "where": "n = 2"}), "don't join"),
        (json!({"layer": "DEM", "where": "n = 1"}), "no line layer"),
        (json!({"layer": "Ridges"}), "needs layer"),
        (json!({"layer": "Ridges", "where": "n = 1", "at": [0, 0]}), "\"at\" is for"),
        (json!({"layer": "Ridges", "where": "n = 1", "from": [0, 0]}), "\"from\" is for"),
    ] {
        let mut p = bad.clone();
        (p["kind"], p["direction"]) = (json!("section"), json!("path"));
        let err = s.run("layout.addElement", &p).unwrap_err();
        assert!(err.contains(key), "{bad}: {err}");
    }
    for (bad, key) in [
        (json!({"direction": "line", "from": [1, 2], "to": [1, 2]}), "same place"),
        (json!({"from": [1, 2], "to": [3, 4]}), "\"from\" is for"),
    ] {
        let mut p = bad.clone();
        p["kind"] = json!("section");
        let err = s.run("layout.addElement", &p).unwrap_err();
        assert!(err.contains(key), "{bad}: {err}");
    }
    assert_eq!(s.project.layouts[0], before);
}

#[test]
fn a_line_section_outside_its_frame_and_a_box_too_low_for_the_exaggeration_are_said() {
    let (mut s, _) = with_ground();
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "section", "direction": "line", "from": [10, 50], "to": [100, 50]})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t.contains("it runs outside the frame")), "{:?}", said(&s, mark));
    s.run("layout.addElement", &json!({"kind": "section", "direction": "line", "from": [10, 49], "to": [10.1, 51]})).unwrap();
    let (id, _) = profile_of(&mut s, "B");
    let mark = s.notice_mark();
    // 200 m of relief on 220 km: at 100 times, well inside a box 30 mm high and 120 mm wide.
    s.run("layout.update", &json!({"element": id, "w": 120, "exaggeration": 100})).unwrap();
    assert!(said(&s, mark).is_empty(), "{:?}", said(&s, mark));
    s.run("layout.update", &json!({"element": id, "exaggeration": 5000})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t.contains("too low for their exaggeration")), "{:?}", said(&s, mark));
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "exaggeration": 1e9, "max": 9000})).unwrap();
    let notes = said(&s, mark);
    assert!(notes.iter().any(|t| t.contains("exaggeration 1000000000 held to 10000")), "{notes:?}");
    assert!(notes.iter().any(|t| t.contains("max not read")), "{notes:?}");
}

/// Sections over the ground and exaggerations are required where they are saved (#5194).
#[test]
fn section_line_capability_follows_saved_layouts_and_commands() {
    let text = include_str!("../../../../schema/fixtures/layout_section_line.rgis");
    let fixture = Project::from_json(text).unwrap();
    let saved = serde_json::to_value(&fixture).unwrap();
    assert!(saved["requires"].as_array().unwrap().contains(&json!("layout-section-line")), "{}", saved["requires"]);
    assert_eq!(Project::from_json(&saved.to_string()).unwrap().layouts, fixture.layouts);
    let mut base = json!({"format": 2, "name": "p", "maps": saved["maps"], "active_map": 0});
    for (command, params, required) in [
        ("layout.addElement", json!({"kind": "section", "direction": "line", "from": [0, 0], "to": [1, 1]}), true),
        ("layout.addElement", json!({"kind": "section", "direction": "path", "layer": "l", "where": "n = 1"}), true),
        ("layout.addElement", json!({"kind": "section", "direction": "vertical"}), false),
        ("layout.update", json!({"element": 1, "section": {"name": "A", "to": [1, 1]}}), true),
        ("layout.update", json!({"element": 1, "exaggeration": 5}), true),
        ("layout.update", json!({"element": 1, "section": {"name": "A", "width": 2}}), false),
    ] {
        base["tasks"] = json!([{"name": "Task", "steps": [{"title": "S", "command": command, "params": params}]}]);
        let saved = serde_json::to_value(Project::from_json(&base.to_string()).unwrap()).unwrap();
        let needs = saved["requires"].as_array().is_some_and(|r| r.contains(&json!("layout-section-line")));
        assert_eq!(needs, required, "{command} {params}");
    }
}

#[test]
fn a_path_over_the_antimeridian_joins_and_one_outside_longitude_latitude_is_refused() {
    let (mut s, frame) = with_ground();
    let c = Coord::new;
    let mut ds = Dataset::new("Odd", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
    // Split at 180°, as data often is; metres read as degrees; one place under both its names.
    ds.push(Some(Geometry::Line(vec![vec![c(179.0, 0.0), c(180.0, 0.0)], vec![c(-180.0, 0.0), c(-179.0, 0.0)]])), vec![Data::Int(1)]);
    ds.push(Some(Geometry::Line(vec![vec![c(500_000.0, 7_500_000.0), c(501_000.0, 7_500_000.0)]])), vec![Data::Int(2)]);
    ds.push(Some(Geometry::Line(vec![vec![c(180.0, 0.0), c(-180.0, 0.0)]])), vec![Data::Int(3)]);
    ds.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)], vec![c(721.0, 0.0), c(2.0, 0.0)]])), vec![Data::Int(4)]);
    s.map_mut().add_dataset(ds);
    let path = |n: u8| json!({"kind": "section", "direction": "path", "layer": "Odd", "where": format!("n = {n}")});
    s.run("layout.addElement", &path(1)).unwrap();
    assert_eq!(sections(&s, frame)[0].line, SectionLine::Path(vec![c(179.0, 0.0), c(180.0, 0.0), c(-179.0, 0.0)]));
    for (params, key) in [
        (path(2), "aren't all longitude/latitude"),
        (path(3), "no length"),
        (path(4), "aren't all longitude/latitude"),
        (json!({"kind": "section", "direction": "line", "from": [180, 0], "to": [-180, 0]}), "same place"),
    ] {
        let err = s.run("layout.addElement", &params).unwrap_err();
        assert!(err.contains(key), "{params}: {err}");
    }
    assert_eq!(sections(&s, frame).len(), 1);
}

/// A feature with vertices past ±180° is kept as a reopened project has it (#5194).
#[test]
fn a_path_past_180_reads_back_as_it_was_added() {
    let (mut s, frame) = with_ground();
    let c = Coord::new;
    let mut ds = Dataset::new("Far", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
    ds.push(Some(Geometry::Line(vec![vec![c(170.0, 0.0), c(185.0, 5.0), c(190.0, 0.0)]])), vec![Data::Int(1)]);
    s.map_mut().add_dataset(ds);
    s.run("layout.addElement", &json!({"kind": "section", "direction": "path", "layer": "Far", "where": "n = 1"})).unwrap();
    let line = sections(&s, frame)[0].line.clone();
    assert_eq!(line, SectionLine::Path(vec![c(170.0, 0.0), c(-175.0, 5.0), c(-170.0, 0.0)]));
    let reopened = Project::from_json(&serde_json::to_string(&s.project).unwrap()).unwrap();
    let kind = reopened.layouts[0].element(frame as u32).map(|e| &e.kind);
    let Some(ElementKind::MapFrame { sections, .. }) = kind else { panic!("a frame") };
    assert_eq!(sections[0].line, line);
}

/// A section turned the other way takes its profile to that line's side, whichever way it ran, and
/// the profile is still drawn (#5194).
#[test]
fn a_section_turned_takes_its_profile_to_a_side_it_can_lie_on() {
    use rustgis_map::layout::ProfileSide;
    let (mut s, frame) = with_ground();
    s.run("layout.addElement", &json!({"kind": "section", "direction": "line", "from": [9, 49], "to": [11, 50.2]})).unwrap();
    let (id, _) = profile_of(&mut s, "A");
    let at = json!([10, 50]);
    for (section, side) in [
        (json!({"name": "A", "direction": "vertical", "at": at}), ProfileSide::Right),
        (json!({"name": "A", "direction": "horizontal", "at": at}), ProfileSide::Bottom),
        (json!({"name": "A", "direction": "vertical", "at": at}), ProfileSide::Right),
        (json!({"name": "A", "direction": "line", "from": [9, 49], "to": [11, 50.2]}), ProfileSide::Bottom),
    ] {
        let direction = section["direction"].clone();
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": frame, "section": section})).unwrap();
        let l = &s.project.layouts[0];
        let Some(ElementKind::Profile(p)) = l.element(id).map(|e| &e.kind) else { panic!("a profile") };
        assert_eq!(p.side, side, "{direction}");
        assert!(profile_samples(l, &s.project.maps, p).is_ok(), "{direction}: {:?}", said(&s, mark));
    }
}

/// A path given with its frame's new map is read from that map (#5194).
#[test]
fn a_path_given_with_another_map_is_read_from_that_map() {
    let (mut s, frame) = with_ground();
    let c = Coord::new;
    let mut other = rustgis_map::Map::new("Other");
    let mut ds = Dataset::new("Ridges", GeometryType::Polyline, vec![Field::new("n", FieldType::Integer)]);
    ds.push(Some(Geometry::Line(vec![vec![c(9.0, 50.0), c(10.0, 50.0)]])), vec![Data::Int(1)]);
    other.add_dataset(ds);
    s.project.maps.push(other);
    s.run("layout.addElement", &json!({"kind": "section"})).unwrap();
    let section = json!({"name": "A", "direction": "path", "layer": "Ridges", "where": "n = 1"});
    s.run("layout.update", &json!({"element": frame, "map": "Other", "section": section})).unwrap();
    assert_eq!(sections(&s, frame)[0].line, SectionLine::Path(vec![c(9.0, 50.0), c(10.0, 50.0)]));
}

/// An exaggerated profile beside its frame made thinner says that it is cut at the top (#5194).
#[test]
fn a_thinner_exaggerated_profile_says_it_is_cut() {
    let (mut s, _) = with_ground();
    s.run("layout.addElement", &json!({"kind": "section", "direction": "vertical", "at": [10, 50]})).unwrap();
    let (id, _) = profile_of(&mut s, "A");
    let cut = |s: &mut Session, p: Value| {
        let mark = s.notice_mark();
        s.run("layout.update", &p).unwrap();
        said(s, mark).iter().any(|t| t.contains("too low for their exaggeration"))
    };
    let most = [2000, 1000, 500, 200, 100, 50, 20, 10]
        .into_iter()
        .find(|e| !cut(&mut s, json!({"element": id, "thickness": 200, "exaggeration": e})));
    assert!(most.is_some());
    assert!(cut(&mut s, json!({"element": id, "thickness": 40})));
    // A max kept beside the exaggeration holds no min back, and cuts again once that is taken off.
    s.run("layout.update", &json!({"element": id, "max": 100})).unwrap();
    s.run("layout.update", &json!({"element": id, "min": 200})).unwrap();
    let kept = |s: &Session| match s.project.layouts[0].element(id).map(|e| &e.kind) {
        Some(ElementKind::Profile(p)) => (p.min, p.max),
        _ => panic!("a profile"),
    };
    assert_eq!(kept(&s), (Some(200.0), Some(100.0)));
    s.project.layouts[0].clamp();
    assert_eq!(kept(&s), (Some(200.0), Some(100.0)), "reopened as it was");
    assert!(s.run("layout.update", &json!({"element": id, "exaggeration": null})).unwrap_err().contains("min"));
    s.run("layout.update", &json!({"element": id, "min": null})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "exaggeration": null})).unwrap();
    assert!(said(&s, mark).iter().any(|t| t.contains("cut at their axis' given ends")), "{:?}", said(&s, mark));
}
