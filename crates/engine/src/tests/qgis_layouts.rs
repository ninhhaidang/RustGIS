//! A QGIS project's print layouts imported as layouts of the project (piece 12a of #882): their
//! map frames showing the map the import makes, where QGIS's map items show it; their pictures
//! read; Undo taking them away with the map; and the same from an import run on a copy.

use super::{Project, Session};
use rustgis_analysis::control::Control;
use rustgis_map::layout::ElementKind;
use serde_json::json;

fn sheets() -> serde_json::Value {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qgs/layout-sheets.qgs");
    json!({"path": path.display().to_string()})
}

/// The A4 sheet's map frame: the map it shows, its centre and scale.
fn frame(s: &Session, layout: &str) -> (String, rustgis_geom::Coord, f64, f64) {
    let l = s.project.layouts.iter().find(|l| l.name == layout).unwrap();
    l.elements
        .iter()
        .find_map(|e| match &e.kind {
            ElementKind::MapFrame { map, center, scale, bearing, .. } => Some((map.clone(), *center, *scale, *bearing)),
            _ => None,
        })
        .unwrap()
}

#[test]
fn a_qgis_projects_layouts_come_in_showing_its_map() {
    let mut s = Session::new(Project::default());
    let layouts = s.project.layouts.len();
    let answer = s.run("project.importQgis", &sheets()).unwrap();
    assert_eq!(answer["layouts"], json!(["Sheet A4", "Sheet A4 (page 2)", "Sheet Letter"]));
    assert_eq!(s.project.layouts.len(), layouts + 3);
    // Within a layout's limits as read: nothing brought within them.
    let notes = answer["notes"].as_array().unwrap();
    assert!(
        !notes.iter().any(|n| n["text"].as_str().is_some_and(|t| t.contains("brought within") || t.contains("past what a layout holds"))),
        "{notes:?}"
    );
    let (map, center, scale, bearing) = frame(&s, "Sheet A4");
    assert_eq!(map, "Sheets");
    // The item shows 1,700 m of LV95 across 200 mm: 1:8,500, centred on its extent's centre.
    let back = rustgis_data::raster::crs::Crs::parse("EPSG:2056")
        .unwrap()
        .transformer()
        .unwrap()
        .to_lonlat(rustgis_geom::Coord::new(2697150.0, 1261837.5))
        .unwrap();
    assert!((center.x - back.x).abs() < 1e-6 && (center.y - back.y).abs() < 1e-6, "{center:?} {back:?}");
    // 1:8,500 on LV95's grid; the frame shows the same 1,700 m of it across its 200 mm.
    let m = s.project.maps.iter().find(|m| m.name == "Sheets").unwrap();
    let cam = rustgis_map::layout::frame_camera(m, center, scale, 0.0, 0.0);
    let across = cam.res * 200.0 * rustgis_map::layout::PT_PER_MM;
    assert!((across - 1700.0).abs() < 1e-3, "{across} ({scale})");
    assert!((bearing + 10.0).abs() < 1e-9);
    // Its picture read from its file.
    let a4 = s.project.layouts.iter().find(|l| l.name == "Sheet A4").unwrap();
    let picture = a4.elements.iter().find_map(|e| match &e.kind {
        ElementKind::Picture { image, source } => Some((image.clone(), source.clone())),
        _ => None,
    });
    let (image, source) = picture.unwrap();
    assert!(!image.is_empty());
    assert!(source.is_some_and(|s| s.replace('\\', "/").ends_with("data/picture.png")));
    // One Undo step takes the map and its layouts away.
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project.layouts.len(), layouts);
}

/// A layout name the project has already is numbered, as a new layout's is; its frame shows the
/// map the import made.
#[test]
fn an_imported_layout_named_as_one_there_is_numbered() {
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &sheets()).unwrap();
    let answer = s.run("project.importQgis", &sheets()).unwrap();
    assert_eq!(answer["map"], "Sheets2");
    assert_eq!(answer["layouts"], json!(["Sheet A4 2", "Sheet A4 (page 2) 2", "Sheet Letter 2"]));
    assert_eq!(frame(&s, "Sheet A4 2").0, "Sheets2");
    assert_eq!(frame(&s, "Sheet A4").0, "Sheets");
}

/// Run on a copy (the desktop app's way), the layouts land with the map, named as the session
/// has them then, their frames showing the map by its name here.
#[test]
fn an_import_on_a_copy_lands_its_layouts_with_its_map() {
    let mut here = Session::new(Project::default());
    let inline = here.run("project.importQgis", &sheets()).unwrap();
    let mut s = Session::new(Project::default());
    let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &sheets()).unwrap();
    assert!(read.reads());
    let done = read.run(&Control::new()).unwrap();
    let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
    assert_eq!(answer, inline);
    assert!(s.project.layouts == here.project.layouts);
    // Meanwhile, a map took its name and a layout one of its layouts' names.
    let mut s = Session::new(Project::default());
    let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &sheets()).unwrap();
    let done = read.run(&Control::new()).unwrap();
    s.map_mut().name = "Sheets".into();
    s.project.layouts.push(rustgis_map::layout::Layout::new("Sheet Letter", 210.0, 297.0));
    let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
    assert_eq!(answer["map"], "Sheets2");
    assert_eq!(answer["layouts"], json!(["Sheet A4", "Sheet A4 (page 2)", "Sheet Letter 2"]));
    assert_eq!(frame(&s, "Sheet A4").0, "Sheets2");
    s.run("edit.undo", &json!({})).unwrap();
    assert_eq!(s.project.layouts.len(), 1);
}

/// A layout that had a QGIS layout's name when the copy started, renamed to that name numbered by
/// the time it lands, leaves the name free: the QGIS layout takes it, numbered from its own name.
#[test]
fn an_import_on_a_copy_numbers_from_the_qgis_names() {
    let mut s = Session::new(Project::default());
    s.project.layouts.push(rustgis_map::layout::Layout::new("Sheet A4", 210.0, 297.0));
    let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &sheets()).unwrap();
    let done = read.run(&Control::new()).unwrap();
    if let Some(l) = s.project.layouts.iter_mut().find(|l| l.name == "Sheet A4") {
        l.name = "Sheet A4 2".into();
    }
    let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
    assert_eq!(answer["layouts"], json!(["Sheet A4", "Sheet A4 (page 2)", "Sheet Letter"]));
}

/// A project that holds as many layouts as it can by the time the copy's import lands takes none
/// of its layouts, says so, and answers none.
#[test]
fn an_import_landing_on_a_full_project_answers_no_layouts() {
    let mut s = Session::new(Project::default());
    let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &sheets()).unwrap();
    let done = read.run(&Control::new()).unwrap();
    while s.project.layouts.len() < crate::project::MAX_LAYOUTS {
        let n = s.project.layouts.len();
        s.project.layouts.push(rustgis_map::layout::Layout::new(format!("L{n}"), 210.0, 297.0));
    }
    let mark = s.notice_mark();
    let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
    assert!(answer.get("layouts").is_none(), "{answer}");
    assert_eq!(s.project.layouts.len(), crate::project::MAX_LAYOUTS);
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("3 of the QGIS project's print layouts left out")));
    // In the answer's notes too.
    let notes = answer["notes"].as_array().unwrap();
    assert!(
        notes.iter().any(|n| n["text"].as_str().is_some_and(|t| t.contains("print layouts past the 200 a project holds (3)"))),
        "{notes:?}"
    );
}

/// What a layout keeps changes an imported one (a page smaller than 20 mm): said.
#[test]
fn an_imported_layout_brought_within_limits_is_said() {
    let text = r#"<qgis><title>T</title><Layouts><Layout name="Tiny"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="10,10,mm"/></PageCollection></Layout></Layouts></qgis>"#;
    let mut s = Session::new(Project::default());
    let answer = s.run("project.importQgis", &json!({"text": text})).unwrap();
    let l = s.project.layouts.iter().find(|l| l.name == "Tiny").unwrap();
    assert!((l.width - 20.0).abs() < 1e-9);
    let notes = answer["notes"].as_array().unwrap();
    assert!(
        notes.iter().any(|n| n["text"].as_str().is_some_and(|t| t.contains("pages or papers brought within what a layout takes"))),
        "{notes:?}"
    );
}

/// A map item showing more or less than a frame's scales reach is shown at the nearest, said.
#[test]
fn a_map_item_past_a_frames_scales_is_said() {
    let text = r#"<qgis><title>T</title><projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs>
      <Layouts><Layout name="Close"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>
      <LayoutItem type="65639" position="10,10,mm" size="100,100,mm"><Extent xmin="2600000" ymin="1200000" xmax="2600000.00001" ymax="1200000.00001"/></LayoutItem>
      </Layout></Layouts></qgis>"#;
    let mut s = Session::new(Project::default());
    let answer = s.run("project.importQgis", &json!({"text": text})).unwrap();
    assert!((frame(&s, "Close").2 - rustgis_map::layout::MIN_FRAME_SCALE).abs() < 1e-12);
    let notes = answer["notes"].as_array().unwrap();
    assert!(
        notes.iter().any(|n| n["text"]
            .as_str()
            .is_some_and(|t| t.contains("map items whose scale was brought within a frame's range") && t.ends_with("(1)"))),
        "{notes:?}"
    );
}

/// A layout whose name is as long as a name goes, imported where it is taken, is numbered with
/// its page's number kept whole and the cut said, inline and from a copy.
#[test]
fn a_long_layout_name_numbered_keeps_its_page_and_says_the_cut() {
    let long = "N".repeat(200);
    let text = format!(
        r#"<qgis><title>T</title><Layouts><Layout name="{long}"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/><LayoutItem type="65638" position="0,307,mm" size="210,297,mm"/></PageCollection></Layout></Layouts></qgis>"#
    );
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &json!({"text": text})).unwrap();
    let answer = s.run("project.importQgis", &json!({"text": text})).unwrap();
    let names: Vec<String> = serde_json::from_value(answer["layouts"].clone()).unwrap();
    assert!(names[0].ends_with("N 2") && names[0].chars().count() == 200, "{names:?}");
    assert!(names[1].ends_with("N (page 2) 2") && names[1].chars().count() == 200, "{names:?}");
    let said = |answer: &serde_json::Value| {
        answer["notes"]
            .as_array()
            .unwrap()
            .iter()
            .any(|n| n["text"].as_str().is_some_and(|t| t.contains("names cut to fit the number") && t.ends_with("(2)")))
    };
    assert!(said(&answer), "{answer}");
    // From a copy: numbered where it lands, said there.
    let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &json!({"text": text})).unwrap();
    let done = read.run(&Control::new()).unwrap();
    let mark = s.notice_mark();
    let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
    let names: Vec<String> = serde_json::from_value(answer["layouts"].clone()).unwrap();
    assert!(names[1].ends_with("N (page 2) 3"), "{names:?}");
    assert!(said(&answer), "{answer}");
    assert!(s.notices_since(mark).iter().any(|n| n.text.contains("2 of the QGIS project's print layout names cut")));
    // A name with room for its number isn't said.
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &sheets()).unwrap();
    let answer = s.run("project.importQgis", &sheets()).unwrap();
    assert!(!said(&answer), "{answer}");
}

/// A QGIS layout's scale bar, north arrow and map overview come in showing the frames the import
/// made, inline and from a copy, and the layout exports.
#[test]
fn a_layouts_surrounds_show_the_imported_frames() {
    let text = r#"<qgis><title>T</title><projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs>
      <Layouts><Layout name="Surrounds"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="297,210,mm"/></PageCollection>
      <LayoutItem type="65639" uuid="{main}" zValue="1" position="10,10,mm" size="150,100,mm"><Extent xmin="2696300" ymin="1261200" xmax="2698000" ymax="1262475"/></LayoutItem>
      <LayoutItem type="65639" uuid="{ov}" zValue="0" position="170,10,mm" size="60,50,mm"><Extent xmin="2690000" ymin="1255000" xmax="2705000" ymax="1270000"/><ComposerMapOverview show="1" frameMap="{main}"/></LayoutItem>
      <LayoutItem type="65646" mapUuid="{main}" style="Single Box" segmentSizeMode="1" zValue="2" position="10,115,mm" size="60,12,mm"/>
      <LayoutItem type="65640" mapUuid="{main}" northMode="0" file=":/images/north_arrows/layout_default_north_arrow.svg" zValue="2" position="170,70,mm" size="20,20,mm"/>
      </Layout></Layouts></qgis>"#;
    let check = |s: &Session| {
        let l = s.project.layouts.iter().find(|l| l.name == "Surrounds").unwrap();
        let frames: Vec<u32> = l.elements.iter().filter(|e| matches!(e.kind, ElementKind::MapFrame { .. })).map(|e| e.id).collect();
        let (overview, main) = (frames[0], frames[1]);
        assert!(l.elements.iter().any(|e| matches!(e.kind, ElementKind::ScaleBar { frame, .. } if frame == main)));
        assert!(l.elements.iter().any(|e| matches!(e.kind, ElementKind::NorthArrow { frame, .. } if frame == main)));
        let shown = l.elements.iter().find(|e| e.id == overview).unwrap().kind.extent_indicators();
        assert_eq!(shown.iter().map(|i| i.of).collect::<Vec<_>>(), [main]);
    };
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &json!({"text": text})).unwrap();
    check(&s);
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-surrounds-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("surrounds.png");
    s.run("layout.export", &json!({"layout": "Surrounds", "path": png.display().to_string(), "dpi": 36})).unwrap();
    assert!(std::fs::metadata(&png).unwrap().len() > 0);
    let _ = std::fs::remove_dir_all(&dir);
    // From a copy.
    let mut s = Session::new(Project::default());
    let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &json!({"text": text})).unwrap();
    let done = read.run(&Control::new()).unwrap();
    crate::cmd::reads::read_land(&mut s, done).unwrap();
    check(&s);
}

/// The corpus's legends come in naming the imported map's layers, showing its frame, and the
/// layout exports.
#[test]
fn a_layouts_legends_name_the_imported_layers() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qgs/layout-legends.qgs");
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &json!({"path": path.display().to_string()})).unwrap();
    let l = s.project.layouts.iter().find(|l| l.name == "Legends").unwrap();
    let map = s.project.maps.iter().find(|m| m.name == "Legends").unwrap();
    let names: Vec<String> = map.layers.iter().map(|l| l.name.clone()).collect();
    let frame = l.first_frame().unwrap();
    let mut legends = 0;
    for e in &l.elements {
        if let ElementKind::Legend { frame: f, layer_order, exclude, labels, .. } = &e.kind {
            legends += 1;
            assert_eq!(*f, frame);
            for n in layer_order.iter().chain(exclude).chain(labels.keys()) {
                assert!(names.iter().any(|m| m.eq_ignore_ascii_case(n)), "{n} not in {names:?}");
            }
        }
    }
    assert_eq!(legends, 3);
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-legends-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("legends.png");
    let exported = s.run("layout.export", &json!({"layout": "Legends", "path": png.display().to_string(), "dpi": 36}));
    let written = std::fs::metadata(&png).map(|m| m.len()).unwrap_or(0);
    let _ = std::fs::remove_dir_all(&dir);
    exported.unwrap();
    assert!(written > 0);
}

/// The corpus's grids come in on their frames as read (a measured grid in the project's system,
/// a graticule), and the layout exports.
#[test]
fn a_layouts_grids_come_in_on_their_frames() {
    use rustgis_map::layout::GridKind;
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qgs/layout-grids.qgs");
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &json!({"path": path.display().to_string()})).unwrap();
    let l = s.project.layouts.iter().find(|l| l.name == "Grids").unwrap();
    let mut grids: Vec<(f64, GridKind, f64, Option<String>)> = l
        .elements
        .iter()
        .filter_map(|e| match &e.kind {
            ElementKind::MapFrame { grid: Some(g), .. } => Some((e.x, g.kind, g.step, g.crs.clone())),
            _ => None,
        })
        .collect();
    grids.sort_by(|a, b| a.0.total_cmp(&b.0));
    let kinds: Vec<_> = grids.into_iter().map(|(_, k, step, crs)| (k, step, crs)).collect();
    assert_eq!(kinds, [(GridKind::Measured, 500.0, Some("EPSG:2056".to_string())), (GridKind::Graticule, 0.005, None)]);
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-grids-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("grids.png");
    let exported = s.run("layout.export", &json!({"layout": "Grids", "path": png.display().to_string(), "dpi": 36}));
    let written = std::fs::metadata(&png).map(|m| m.len()).unwrap_or(0);
    let _ = std::fs::remove_dir_all(&dir);
    exported.unwrap();
    assert!(written > 0);
}
