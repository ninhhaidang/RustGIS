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
        ElementKind::Picture { image, source, .. } => Some((image.clone(), source.clone())),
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

/// A scale bar keeping QGIS's fixed division length (#3741) that this map's scale makes longer
/// than its box is drawn past the box's right edge, said, inline and from a copy; one that fits
/// is not.
#[test]
fn a_kept_scale_division_past_its_box_is_said() {
    let qgs_shown = |per_segment: &str, shown: &str| {
        format!(
            r#"<qgis><title>T</title><projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs>
      <Layouts><Layout name="Bars"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="297,210,mm"/></PageCollection>
      <LayoutItem type="65639" uuid="{{main}}" zValue="1" position="10,10,mm" size="150,100,mm"><Extent xmin="2696300" ymin="1261200" xmax="2698000" ymax="1262475"/></LayoutItem>
      <LayoutItem type="65646" mapUuid="{{main}}" style="Single Box" segmentSizeMode="0" numUnitsPerSegment="{per_segment}" unitType="km" numSegments="2" numSegmentsLeft="0" visibility="{shown}" zValue="2" position="10,115,mm" size="60,12,mm"/>
      </Layout></Layouts></qgis>"#
        )
    };
    let qgs = |per_segment: &str| qgs_shown(per_segment, "1");
    // Said once, counting the one bar.
    let said = |notes: &[serde_json::Value]| {
        let said: Vec<&str> = notes
            .iter()
            .filter_map(|n| n["text"].as_str())
            .filter(|t| t.contains("scale bars whose kept divisions need a wider box"))
            .collect();
        assert!(said.len() <= 1 && said.iter().all(|t| t.ends_with("(1)")), "{said:?}");
        !said.is_empty()
    };
    for (per_segment, past) in [("1", true), ("0.1", false)] {
        let text = qgs(per_segment);
        let mut s = Session::new(Project::default());
        let answer = s.run("project.importQgis", &json!({"text": text})).unwrap();
        let notes = answer["notes"].as_array().cloned().unwrap_or_default();
        assert_eq!(said(&notes), past, "{per_segment}: {notes:?}");
        let mut s = Session::new(Project::default());
        let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &json!({"text": text})).unwrap();
        let done = read.run(&Control::new()).unwrap();
        let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
        let notes = answer["notes"].as_array().cloned().unwrap_or_default();
        assert_eq!(said(&notes), past, "{per_segment}, from a copy: {notes:?}");
    }
    // A hidden bar isn't drawn, so isn't said, inline or from a copy.
    let hidden = qgs_shown("1", "0");
    let mut s = Session::new(Project::default());
    let answer = s.run("project.importQgis", &json!({"text": hidden})).unwrap();
    assert!(!said(&answer["notes"].as_array().cloned().unwrap_or_default()), "hidden");
    let mut s = Session::new(Project::default());
    let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &json!({"text": hidden})).unwrap();
    let done = read.run(&Control::new()).unwrap();
    let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
    assert!(!said(&answer["notes"].as_array().cloned().unwrap_or_default()), "hidden, from a copy");
    // A copy's layout left out at landing (the project full by then) says nothing of its bars.
    let mut s = Session::new(Project::default());
    let read = crate::cmd::reads::read_ahead(&mut s, "project.importQgis", &json!({"text": qgs("1")})).unwrap();
    let done = read.run(&Control::new()).unwrap();
    for i in 0..crate::project::MAX_LAYOUTS {
        s.project.layouts.push(rustgis_map::layout::Layout::new(format!("L{i}"), 210.0, 297.0));
    }
    let answer = crate::cmd::reads::read_land(&mut s, done).unwrap();
    let notes = answer["notes"].as_array().cloned().unwrap_or_default();
    assert!(!said(&notes), "left out: {notes:?}");
    assert!(notes.iter().any(|n| n["text"].as_str().is_some_and(|t| t.contains("print layouts past the"))), "{notes:?}");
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

/// The corpus's attribute tables come in listing the imported points, showing their page's map
/// frame: QGIS's default table without the GeoPackage's fid, which RustGIS doesn't read as a
/// field; one of its own without its expression column, sorted largest first, five rows. A table
/// on a page without a map, a frame past a table's first, a heading of its own and the columns
/// left out are said, and the layout exports.
#[test]
fn a_layouts_tables_list_the_imported_layer() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qgs/layout-tables.qgs");
    let mut s = Session::new(Project::default());
    let answer = s.run("project.importQgis", &json!({"path": path.display().to_string()})).unwrap();
    let l = s.project.layouts.iter().find(|l| l.name == "Tables").unwrap();
    let frame = l.first_frame().unwrap();
    let column = rustgis_map::layout::table_column_mm(8.0);
    let mut tables: Vec<(f64, String, Vec<String>, usize, Option<String>, bool)> = l
        .elements
        .iter()
        .filter_map(|e| match &e.kind {
            ElementKind::Table { frame: f, layer, fields, rows, sort, descending, .. } => {
                assert_eq!(*f, frame);
                // Widened from QGIS's frame, sized to its text, to hold its columns as RustGIS
                // draws them.
                assert!(e.w >= column * fields.len() as f64 && e.w < column * (fields.len() as f64 + 0.1), "{} {fields:?}", e.w);
                Some((e.y, layer.clone(), fields.clone(), *rows, sort.clone(), *descending))
            }
            _ => None,
        })
        .collect();
    tables.sort_by(|a, b| a.0.total_cmp(&b.0));
    let fields = |f: &[&str]| f.iter().map(|f| f.to_string()).collect::<Vec<_>>();
    let got: Vec<_> = tables.into_iter().map(|(_, layer, fields, rows, sort, d)| (layer, fields, rows, sort, d)).collect();
    assert_eq!(
        got,
        [
            ("points".to_string(), fields(&["id", "name", "kind", "value", "angle", "day"]), 30, None, false),
            ("points".to_string(), fields(&["name", "value"]), 5, Some("value".to_string()), true),
        ]
    );
    // Its second page has no map: it comes in without its table.
    let second = s.project.layouts.iter().find(|l| l.name == "Tables (page 2)").unwrap();
    assert!(second.elements.iter().all(|e| !matches!(e.kind, ElementKind::Table { .. })));
    let notes: Vec<&str> = answer["notes"].as_array().unwrap().iter().filter_map(|n| n["text"].as_str()).collect();
    for part in [
        "attribute tables on a page without a map (a RustGIS table lists a layer of a map frame's map) (1)",
        "attribute tables' frames past their first, their rows left out (1)",
        "attribute tables' columns headed in words of their own, headed by their fields' names (2)",
        "attribute tables' columns of an expression, of a field their layer hasn't (such as a GeoPackage's fid) or of a field shown again (2)",
        "attribute tables widened to hold their columns as RustGIS draws them (QGIS sizes a table's columns to their text) (2)",
    ] {
        assert!(notes.iter().any(|n| n.contains(part)), "{part}: {notes:?}");
    }
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-tables-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = dir.join("tables.png");
    let exported = s.run("layout.export", &json!({"layout": "Tables", "path": png.display().to_string(), "dpi": 36}));
    let written = std::fs::metadata(&png).map(|m| m.len()).unwrap_or(0);
    let _ = std::fs::remove_dir_all(&dir);
    exported.unwrap();
    assert!(written > 0);
}

/// A turned table widened to hold its columns keeps its top left corner where QGIS draws it, and
/// grows along its turned top edge as far as its page holds.
#[test]
fn a_turned_table_widens_from_its_corner() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qgs/layout-tables.qgs");
    let text = std::fs::read_to_string(&path).unwrap();
    let dir = path.parent().unwrap().display().to_string();
    let of = r#"itemRotation="0" multiFrame="{bb9486a0-69ef-4706-b6c2-78dbea29583e}""#;
    let turned = text.replace(of, &of.replace(r#"itemRotation="0""#, r#"itemRotation="90""#));
    assert_ne!(turned, text);
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &json!({"text": turned, "dir": dir})).unwrap();
    let l = s.project.layouts.iter().find(|l| l.name == "Tables").unwrap();
    let e = l.elements.iter().find(|e| e.rotation() != 0.0).unwrap();
    let ElementKind::Table { fields, text_size, .. } = &e.kind else { panic!("a table") };
    // Turned 90, its top left corner is its bounds' top right.
    let (bx, by, bw, _) = e.bounds();
    assert!((bx + bw - 140.0).abs() < 1e-6 && (by - 10.0).abs() < 1e-6, "{} {by}", bx + bw);
    // Its width runs down the page.
    let need = rustgis_map::layout::table_column_mm(*text_size) * 1.001 * fields.len() as f64;
    assert!((e.w - need.min(l.height - 10.0)).abs() < 1e-6, "{} {need} {}", e.w, l.height);
    // Turned -90, its width runs up the page, and its top left corner is its bounds' bottom left.
    let tag = turned.split("<LayoutItem ").find(|t| t.contains(r#"itemRotation="90" multiFrame="{bb9486a0"#)).unwrap();
    let up = tag.replace(r#"itemRotation="90""#, r#"itemRotation="-90""#).replace("140,10,mm", "140,100,mm");
    let mut s = Session::new(Project::default());
    s.run("project.importQgis", &json!({"text": turned.replace(tag, &up), "dir": dir})).unwrap();
    let l = s.project.layouts.iter().find(|l| l.name == "Tables").unwrap();
    let e = l.elements.iter().find(|e| e.rotation() != 0.0).unwrap();
    let (bx, by, _, bh) = e.bounds();
    assert!((bx - 140.0).abs() < 1e-6 && (by + bh - 100.0).abs() < 1e-6, "{bx} {}", by + bh);
    assert!(need > 100.0 && (e.w - 100.0).abs() < 1e-6, "{} {need}", e.w);
}

/// A table whose columns are all fields of its layer, as RustGIS reads them, says nothing of its
/// columns; one sorted by an expression lists in its layer's order, said; one already as wide as
/// its columns says nothing of its width; one of no field left is left out, said; one of a layer
/// whose file doesn't read (so it doesn't come in) is left out, said.
#[test]
fn a_tables_columns_are_landed_on_its_layers_fields() {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qgs/layout-tables.qgs");
    let text = std::fs::read_to_string(&path).unwrap();
    let dir = path.parent().unwrap().display().to_string();
    let import = |text: &str| {
        let mut s = Session::new(Project::default());
        let answer = s.run("project.importQgis", &json!({"text": text, "dir": dir})).unwrap();
        let tables: Vec<(Vec<String>, Option<String>)> = s
            .project
            .layouts
            .iter()
            .flat_map(|l| &l.elements)
            .filter_map(|e| match &e.kind {
                ElementKind::Table { fields, sort, .. } => Some((fields.clone(), sort.clone())),
                _ => None,
            })
            .collect();
        let notes: Vec<String> = answer["notes"].as_array().unwrap().iter().filter_map(|n| n["text"].as_str().map(String::from)).collect();
        (tables, notes)
    };
    // Without the fid and the expression column, nothing said of columns.
    let fid = |t: &str| t.replace(r#"<column attribute="fid""#, r#"<column attribute="id""#);
    let clean = text.replace("&quot;value&quot; * 2", "kind");
    let clean = clean.split(r#"<column attribute="fid""#).enumerate().fold(String::new(), |mut out, (i, part)| {
        // Each fid column up to its end left out.
        out.push_str(if i == 0 { part } else { part.split_once("</column>").map_or(part, |(_, rest)| rest) });
        out
    });
    let (tables, notes) = import(&clean);
    assert_eq!(tables.len(), 2);
    assert_eq!(tables[0].0, ["id", "name", "kind", "value", "angle", "day"]);
    assert!(!notes.iter().any(|n| n.contains("attribute tables' columns of")), "{notes:?}");
    // The id shown twice: once, said.
    let (tables, notes) = import(&fid(&text));
    assert_eq!(tables[0].0, ["id", "name", "kind", "value", "angle", "day"]);
    assert!(notes.iter().any(|n| n.contains("or of a field shown again (2)")), "{notes:?}");
    // Sorted by an expression: in the layer's order.
    let sorted = clean.replacen(
        r#"<column attribute="value" hAlignment="1" heading="" "#,
        r#"<column attribute="&quot;value&quot; + 1" hAlignment="1" heading="" "#,
        1,
    );
    assert_ne!(sorted, clean);
    let (tables, notes) = import(&sorted);
    assert!(tables.iter().all(|(_, sort)| sort.is_none()), "{tables:?}");
    assert!(
        notes
            .iter()
            .any(|n| n.contains("attribute tables sorted by an expression or a field their layer hasn't, in their layer's order (1)")),
        "{notes:?}"
    );
    // Near its page's right edge: widened to it, and the columns past it said as not drawn.
    let edge = clean.replace(r#"position="140,10,mm""#, r#"position="200,10,mm""#);
    assert_ne!(edge, clean);
    let mut s = Session::new(Project::default());
    let answer = s.run("project.importQgis", &json!({"text": edge, "dir": dir})).unwrap();
    let l = s.project.layouts.iter().find(|l| l.name == "Tables").unwrap();
    let wide = l.elements.iter().find(|e| e.x == 200.0 && matches!(e.kind, ElementKind::Table { .. })).unwrap();
    assert!((wide.x + wide.w - l.width).abs() < 1e-9, "{} {}", wide.x, wide.w);
    let notes: Vec<&str> = answer["notes"].as_array().unwrap().iter().filter_map(|n| n["text"].as_str()).collect();
    let ElementKind::Table { fields, text_size, .. } = &wide.kind else { panic!("a table") };
    let fit = (wide.w / rustgis_map::layout::table_column_mm(*text_size)).floor() as usize;
    assert!(fit < fields.len(), "{fit} of {fields:?}");
    let unfitted = format!("attribute tables' columns past what their page holds, not drawn ({})", fields.len() - fit);
    let note = answer["notes"].as_array().unwrap().iter().find(|n| n["text"].as_str().is_some_and(|t| t.contains(&unfitted)));
    assert_eq!(note.map(|n| n["loss"].clone()), Some(json!("dropped.column")), "{notes:?}");
    assert!(notes.iter().any(|n| n.contains("attribute tables widened to hold their columns") && n.ends_with("(2)")), "{notes:?}");
    let (_, notes) = import(&clean);
    assert!(!notes.iter().any(|n| n.contains("past what their page holds")), "{notes:?}");
    // Already as wide as its columns: nothing said of its width.
    let wide = clean.replace(r#"size="75.7241,90,mm""#, r#"size="150,90,mm""#).replace(r#"size="36.8449,30,mm""#, r#"size="80,30,mm""#);
    let (_, notes) = import(&wide);
    assert!(!notes.iter().any(|n| n.contains("widened")), "{notes:?}");
    // Of a layer that doesn't come in: left out.
    let id = text.split("<id>polygons").nth(1).and_then(|r| r.split("</id>").next()).unwrap();
    let gone = clean
        .replacen(r#"vectorLayer="points_"#, &format!(r#"vectorLayer="polygons{id}" was=""#), 1)
        .replace("layername=polygons", "layername=nowhere");
    let (tables, notes) = import(&gone);
    assert_eq!(tables.len(), 1, "{tables:?}");
    assert!(notes.iter().any(|n| n.contains("attribute tables of a layer that didn't come in as a feature layer (1)")), "{notes:?}");
    // Named as one that does: left out still, not listing that one.
    let named =
        gone.replace("<layername>polygons</layername>", "<layername>points</layername>").replace(r#"name="polygons""#, r#"name="points""#);
    let (tables, notes) = import(&named);
    assert_eq!(tables.len(), 1, "{tables:?}");
    assert!(notes.iter().any(|n| n.contains("attribute tables of a layer that didn't come in as a feature layer (1)")), "{notes:?}");
    let (_, notes) = import(&clean);
    assert!(!notes.iter().any(|n| n.contains("didn't come in")), "{notes:?}");
    // A table of one of two layers of a name that both come in lists the one drawn (the topmost),
    // its columns checked against that layer's fields.
    let both =
        clean.replace("<layername>polygons</layername>", "<layername>points</layername>").replace(r#"name="polygons""#, r#"name="points""#);
    let mut s = Session::new(Project::default());
    let answer = s.run("project.importQgis", &json!({"text": both, "dir": dir})).unwrap();
    let notes = answer["notes"].to_string();
    assert!(notes.contains("of one of two layers of a name, listing the first"), "{notes}");
    for e in s.project.layouts.iter().flat_map(|l| &l.elements) {
        let ElementKind::Table { layer, fields, .. } = &e.kind else { continue };
        let drawn = s.map().layer_by_name(layer).expect("its layer");
        for f in fields {
            assert!(drawn.dataset.fields.iter().any(|d| d.name == *f), "{f} of {layer}: {notes}");
        }
    }
    // Of no field of its layer: left out.
    let none = text.replace(r#"attribute="name""#, r#"attribute="nothing""#).replace(r#"attribute="value""#, r#"attribute="nothing2""#);
    let (tables, notes) = import(&none);
    assert_eq!(tables.len(), 1, "{tables:?}");
    assert!(notes.iter().any(|n| n.contains("attribute tables with no column of a field of their layer (1)")), "{notes:?}");
    let mut s = Session::new(Project::default());
    let answer = s.run("project.importQgis", &json!({"text": none, "dir": dir})).unwrap();
    let code = |part: &str| {
        answer["notes"].as_array().unwrap().iter().find(|n| n["text"].as_str().is_some_and(|t| t.contains(part))).map(|n| n["loss"].clone())
    };
    assert_eq!(code("with no column of a field"), Some(json!("dropped.feature")));
    assert_eq!(code("or of a field shown again"), Some(json!("dropped.column")));
    // The table left out isn't said again for its columns (those said are the kept table's: its
    // fid and the two fields renamed there) or its sort.
    assert!(notes.iter().any(|n| n.contains("or of a field shown again (3)")), "{notes:?}");
    assert!(!notes.iter().any(|n| n.contains("sorted by an expression")), "{notes:?}");
}

/// A column naming a field in double quotes lists that field, unless the layer has a field named
/// with the quotes themselves, which QGIS lists first.
#[test]
fn a_column_in_quotes_lists_the_field_of_that_name_first() {
    let import_as = |fields: &str, column: &str| {
        let text = format!(
            r#"<qgis version="4.4.0"><title>T</title><projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs>
            <layer-tree-group><layer-tree-layer id="places_1" name="Places" checked="Qt::Checked"/></layer-tree-group>
            <projectlayers><maplayer type="vector" geometry="Point"><id>places_1</id><layername>Places</layername><datasource>Point?crs=EPSG:2056{fields}</datasource><provider>memory</provider></maplayer></projectlayers>
            <Layouts><Layout name="L"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="297,210,mm"/></PageCollection>
            <LayoutItem type="65639" uuid="{{m}}" position="10,10,mm" size="150,100,mm"><Extent xmin="2696300" ymin="1261200" xmax="2698000" ymax="1262475"/></LayoutItem>
            <LayoutMultiFrame type="65649" uuid="{{t}}" vectorLayer="places_1" source="0" showGrid="0"><childFrame uuid="{{f}}"/>
            <displayColumns><column attribute="{column}" heading=""/></displayColumns><sortColumns><column attribute="{column}" sortOrder="1"/></sortColumns></LayoutMultiFrame>
            <LayoutItem type="65647" uuid="{{f}}" multiFrame="{{t}}" position="170,10,mm" size="80,40,mm"/></Layout></Layouts></qgis>"#
        );
        let mut s = Session::new(Project::default());
        s.run("project.importQgis", &json!({"text": text, "dir": "/data"})).unwrap();
        s.project
            .layouts
            .iter()
            .flat_map(|l| &l.elements)
            .find_map(|e| match &e.kind {
                ElementKind::Table { fields, sort, .. } => Some((fields.clone(), sort.clone())),
                _ => None,
            })
            .expect("a table")
    };
    let import = |fields: &str| import_as(fields, "&quot;value&quot;");
    let both = import("&amp;field=%22value%22:string&amp;field=value:integer");
    assert_eq!(both, (vec!["\"value\"".to_string()], Some("\"value\"".to_string())));
    let plain = import("&amp;field=value:integer");
    assert_eq!(plain, (vec!["value".to_string()], Some("value".to_string())));
    // A quote in a field's name, doubled in its quotes: that field.
    let quoted = import_as("&amp;field=a%22b:string", "&quot;a&quot;&quot;b&quot;");
    assert_eq!(quoted, (vec!["a\"b".to_string()], Some("a\"b".to_string())));
}
