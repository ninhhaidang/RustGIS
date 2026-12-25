//! QGIS print layouts as RustGIS layouts (piece 12a of #882): the generated map sheets of the
//! corpus, and items written by hand in the shapes QGIS writes them.

use super::*;
use crate::layout::{ElementKind, LineDir, LineHead, PT_PER_MM, TextAlign, TextVAlign};

fn read(text: &str, report: &mut Report) -> Project {
    super::read_project(text, "/data/proj", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), report).unwrap()
}

fn sheets() -> (Project, Report) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("layout-sheets.qgs")).unwrap();
    let mut report = Report::default();
    let p = super::read_project(&text, &root.to_string_lossy(), &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    (p, report)
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() < 1e-3
}

fn text_of<'a>(l: &'a ProjectLayout, text: &str) -> &'a crate::layout::Element {
    l.layout.elements.iter().find(|e| matches!(&e.kind, ElementKind::Text { text: t, .. } if t == text)).unwrap()
}

fn said(report: &Report, part: &str) -> bool {
    report.notes.iter().any(|n| n.text.contains(part))
}

/// The corpus's A4 sheet of two pages and its Letter sheet, as QGIS 4.4 wrote them: each page a
/// layout, each item where QGIS draws it.
#[test]
fn qgis_map_sheets_come_in_as_layouts() {
    let (p, report) = sheets();
    let names: Vec<&str> = p.layouts.iter().map(|l| l.layout.name.as_str()).collect();
    assert_eq!(names, ["Sheet A4", "Sheet A4 (page 2)", "Sheet Letter"]);
    let a4 = &p.layouts[0];
    assert!(near(a4.layout.width, 297.0) && near(a4.layout.height, 210.0));
    let letter = &p.layouts[2];
    assert!(near(letter.layout.width, 215.9) && near(letter.layout.height, 279.4), "{} {}", letter.layout.width, letter.layout.height);

    // The map item, bottom of the drawing order (its `zValue` is the lowest), framed and turned.
    let map = &a4.layout.elements[0];
    assert!((near(map.x, 10.0), near(map.y, 25.0), near(map.w, 200.0), near(map.h, 150.0)) == (true, true, true, true), "{map:?}");
    let ElementKind::MapFrame { bearing, border_color, border_width, .. } = &map.kind else { panic!("{:?}", map.kind) };
    assert!(near(*bearing, -10.0));
    assert_eq!(*border_color, Rgba::rgb(40, 40, 120));
    assert!(near(*border_width, 0.6 * PT_PER_MM));
    assert_eq!(a4.frames.len(), 1);
    assert_eq!(a4.frames[0].element, map.id);
    assert_eq!(a4.frames[0].extent, [2696300.0, 1261200.0, 2698000.0, 1262475.0]);
    assert_eq!(a4.frames[0].crs, None);

    // The title: bold, coloured, centred across and down.
    let title = text_of(a4, "Sample sheet");
    let ElementKind::Text { size, color, bold, align, valign, wrap, font_name, rotation, .. } = &title.kind else {
        panic!("not the kind expected")
    };
    assert!(near(*size, 20.0) && *bold && *wrap && near(*rotation, 0.0));
    assert_eq!((*color, *align, *valign), (Rgba::rgb(20, 60, 140), TextAlign::Center, TextVAlign::Middle));
    assert_eq!(font_name.as_deref(), Some("DejaVu Sans"));
    // In centimetres, its margins inside its box; its expressions as tokens.
    let made = text_of(a4, "Made {date} for {map}");
    assert!(near(made.x, 216.0) && near(made.y, 201.5) && near(made.w, 68.0) && near(made.h, 7.0), "{made:?}");
    assert!(matches!(made.kind, ElementKind::Text { align: TextAlign::Right, .. }));
    // Turned about its centre: its box the unturned one, where it was placed.
    let note = text_of(a4, "Turned note");
    assert!(near(note.x, 230.0) && near(note.y, 120.0) && near(note.w, 50.0) && near(note.h, 10.0), "{note:?}");
    assert!(matches!(note.kind, ElementKind::Text { rotation, .. } if near(rotation, -30.0)));
    let b = note.background.unwrap();
    assert_eq!((b.fill, b.outline), (Rgba::rgb(255, 250, 200), Rgba::rgb(160, 120, 0)));
    assert!(near(b.width, 0.3 * PT_PER_MM));

    // The picture, in inches, from its file beside the project.
    assert_eq!(a4.pictures.len(), 1);
    let pic = a4.layout.element(a4.pictures[0].element).unwrap();
    assert!(near(pic.x, 8.9 * 25.4) && near(pic.y, 0.4 * 25.4) && near(pic.w, 1.6 * 25.4), "{pic:?}");
    assert!(a4.pictures[0].source.replace('\\', "/").ends_with("data/picture.png"), "{}", a4.pictures[0].source);

    // The rounded rectangle in points; the half-transparent ellipse.
    let rect = a4.layout.elements.iter().find(|e| matches!(e.kind, ElementKind::Rectangle { .. })).unwrap();
    assert!(near(rect.x, 650.0 * 25.4 / 72.0) && near(rect.w, 150.0 * 25.4 / 72.0));
    let ElementKind::Rectangle { fill, outline, width, radius, .. } = rect.kind else { panic!("not the kind expected") };
    assert_eq!((fill, outline), (Rgba::rgb(255, 230, 200), Rgba::rgb(200, 100, 0)));
    assert!(near(radius, 3.0) && near(width, 0.8 * 96.0 / 25.4), "{width}");
    let ellipse = a4.layout.elements.iter().find(|e| matches!(e.kind, ElementKind::Ellipse { .. })).unwrap();
    assert!(matches!(ellipse.kind, ElementKind::Ellipse { fill, .. } if fill == Rgba::new(120, 200, 120, 128)));

    // The triangle's three edges; the polyline's two, dashed, falling to the right.
    let lines: Vec<_> = a4.layout.elements.iter().filter(|e| matches!(e.kind, ElementKind::Line { .. })).collect();
    assert_eq!(lines.len(), 5);
    let red: Vec<_> = lines.iter().filter(|e| matches!(e.kind, ElementKind::Line { color, .. } if color == Rgba::rgb(200, 0, 0))).collect();
    assert_eq!(red.len(), 2);
    assert!(matches!(red[0].kind, ElementKind::Line { dir: LineDir::Horizontal, head: LineHead::None, dash: Some(_), .. }));
    assert!(near(red[0].x, 10.0) && near(red[0].w, 110.0), "{:?}", red[0]);
    assert!(matches!(red[1].kind, ElementKind::Line { dir: LineDir::Falling, .. }));
    assert!(near(red[1].x, 120.0) && near(red[1].y, 182.0) && near(red[1].w, 20.0) && near(red[1].h, 13.0), "{:?}", red[1]);

    // Hidden, and left out of exports: kept hidden. Grouped: kept.
    assert!(!text_of(a4, "Hidden").visible && !text_of(a4, "Not exported").visible);
    assert!(text_of(a4, "Grouped A").visible && text_of(a4, "Grouped B").visible);
    // The second page's label, on its own page.
    let second = text_of(&p.layouts[1], "Second page");
    assert!(near(second.x, 10.0) && near(second.y, 0.0));

    for part in [
        "print layouts of several pages, each page a layout of its own (1: Sheet A4)",
        "item groups, their items kept on their own (1)",
        "items left out of exports, kept hidden (1)",
        "labels showing the project's title",
        "filled polygons and triangles, drawn as their outlines (1)",
        "map items' background colours",
    ] {
        assert!(said(&report, part), "{part}: {:?}", report.notes);
    }
    assert!(!said(&report, "print layouts (") && !said(&report, "label expressions"), "{:?}", report.notes);
}

/// The corpus's layout of every item: what a RustGIS layout has no place for is noted, kind by
/// kind.
#[test]
fn qgis_layout_items_without_a_place_are_noted() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("layout-every-item-atlas.qgs")).unwrap();
    let mut report = Report::default();
    let p = super::read_project(&text, &root.to_string_lossy(), &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    assert_eq!(p.layouts.len(), 1);
    // Its scale bar and north arrow come in, showing its map's frame.
    let l = &p.layouts[0].layout;
    let frame = l.first_frame().unwrap();
    assert!(l.elements.iter().any(|e| matches!(e.kind, ElementKind::ScaleBar { frame: f, .. } if f == frame)));
    assert!(l.elements.iter().any(|e| matches!(e.kind, ElementKind::NorthArrow { frame: f, .. } if f == frame)));
    assert!(l.elements.iter().any(|e| matches!(e.kind, ElementKind::Legend { frame: f, .. } if f == frame)));
    // Its attribute table too, listing its points' columns (the engine leaves out `fid`, which
    // RustGIS doesn't read as a field).
    let table = l.elements.iter().find_map(|e| match &e.kind {
        ElementKind::Table { frame: f, layer, fields, .. } if *f == frame => Some((layer.as_str(), fields.clone())),
        _ => None,
    });
    assert_eq!(table, Some(("points", ["fid", "id", "name", "kind", "value", "angle", "day"].map(String::from).to_vec())));
    // Its grid lines (QGIS's default) are drawn as RustGIS's banded rows, said; nothing else of it.
    let tables: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).filter(|t| t.contains("attribute tables")).collect();
    assert_eq!(tables, ["its print layouts' attribute tables' grid lines, drawn as RustGIS's banded rows (1)"]);
    for part in [
        "north arrows (pictures turned with a map), drawn as RustGIS's arrow (1)",
        "HTML frames (1)",
        "marker items (1)",
        "labels showing the project's title",
    ] {
        assert!(said(&report, part), "{part}: {:?}", report.notes);
    }
    // Its atlas, of the polygons, steps its map's frame at QGIS's 10% margin (5% a side),
    // its pages unnamed as QGIS leaves them; nothing of it is said.
    let series = p.layouts[0].series.as_ref().unwrap();
    assert_eq!((series.frame, p.layers[series.layer].name.as_str(), series.name.as_str()), (frame, "polygons", ""));
    assert!((series.margin - 0.05).abs() < 1e-9, "{}", series.margin);
    assert!(!report.notes.iter().any(|n| n.text.contains("atlases") || n.text.contains("following an atlas")), "{:?}", report.notes);
}

const PLAIN: &str = r#"<qgis version="4.4.0"><title>T</title>
  <projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs>
  <Layouts><Layout name="Plain" units="mm" printResolution="300">
    <PageCollection>
      <LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/>
    </PageCollection>
    <LayoutItem type="65639" position="10,10,mm" size="190,150,mm" zValue="1" frame="false" background="true">
      <BackgroundColor red="255" green="255" blue="255" alpha="255"/>
      <Extent xmin="2600000" ymin="1200000" xmax="2619000" ymax="1215000"/>
    </LayoutItem>
    <LayoutItem type="65641" labelText="Plan" position="10,165,mm" size="190,10,mm" zValue="2" halign="1" valign="32">
      <text-style fontSize="12" fontSizeUnit="Point" fontWeight="400" textColor="0,0,0,255"/>
    </LayoutItem>
  </Layout></Layouts></qgis>"#;

/// A layout QGIS draws as RustGIS does says nothing; one with items RustGIS can't carry over says
/// what (never silent, both ways).
#[test]
fn a_plain_layout_comes_in_without_a_note() {
    let mut report = Report::default();
    let p = read(PLAIN, &mut report);
    assert_eq!(p.layouts.len(), 1);
    assert_eq!(p.layouts[0].layout.elements.len(), 2);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let lossy = PLAIN
        .replace(r#"zValue="2""#, r#"zValue="2" blendMode="6" itemRotation="0""#)
        .replace("labelText=\"Plan\"", "labelText=\"Plan [% @atlas_featurenumber %]\"");
    let mut report = Report::default();
    read(&lossy, &mut report);
    assert!(said(&report, "blending modes, drawn normally (1)"), "{:?}", report.notes);
    assert!(said(&report, "label expressions with no RustGIS counterpart, kept as written (1)"), "{:?}", report.notes);
}

/// Expressions printing what a RustGIS token prints become that token; others are kept.
#[test]
fn label_expressions_become_tokens() {
    let mut tally = layout::Tally::default();
    let text = "p [% @layout_page %]/[%@layout_numpages%] [% @map_scale %] [% now() %] [% 1+1 %] [% unclosed";
    let t = layout::tokens(text, &mut tally, (0, 1), "Plan");
    assert_eq!(t, "p {page}/{pages} {scale} {date} {time} [% 1+1 %] [% unclosed");
    assert_eq!(tally.expressions, 1);
    // A layout of several pages is a layout a page: its own number, and how many there were; its
    // name the QGIS layout's on each.
    assert_eq!(
        layout::tokens("[% @layout_page %] of [% @layout_numpages %] of [% @layout_name %]", &mut tally, (1, 3), "Plan"),
        "2 of 3 of Plan"
    );
    // What prints in RustGIS's format (a date and time, a scale) is said; the page tokens print
    // the same, unsaid.
    let mut report = Report::default();
    tally.say(&mut report);
    assert!(
        said(
            &report,
            "the map's scale or the map's coordinate system (its name, nothing on a page without a map), in RustGIS's format (2)"
        ),
        "{:?}",
        report.notes
    );
    let mut tally = layout::Tally::default();
    layout::tokens("[% @layout_page %] [% @layout_name %]", &mut tally, (0, 1), "Plan");
    let mut report = Report::default();
    tally.say(&mut report);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// QGIS places an item by its reference point after its turn: the box it comes in as is the
/// unturned one with the same centre, whichever point it is placed by.
#[test]
fn a_turned_item_is_placed_by_its_reference_point() {
    for (r, (px, py)) in [(0, (0.0, 0.0)), (4, (25.0, 5.0)), (8, (50.0, 10.0))] {
        // A 50 × 10 box at 100, 100, turned 90° clockwise about its centre (125, 105).
        let (sin, cos) = 90f64.to_radians().sin_cos();
        let (dx, dy) = (px - 25.0, py - 5.0);
        let (x, y) = (125.0 + dx * cos - dy * sin, 105.0 + dx * sin + dy * cos);
        let qgs = PLAIN.replace(
            r#"position="10,165,mm" size="190,10,mm""#,
            &format!(r#"position="{x},{y},mm" size="50,10,mm" itemRotation="90" referencePoint="{r}""#),
        );
        let mut report = Report::default();
        let p = read(&qgs, &mut report);
        let e = text_of(&p.layouts[0], "Plan");
        assert!(near(e.x, 100.0) && near(e.y, 100.0), "{r}: {e:?}");
        assert!(matches!(e.kind, ElementKind::Text { rotation, .. } if near(rotation, 90.0)));
    }
}

/// An item on a later page is on that page's layout, placed on it; a layout without pages is A4.
#[test]
fn items_land_on_their_page() {
    let qgs = PLAIN
        .replace(r#"<LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/>"#, r#"<LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/><LayoutItem type="65638" position="0,307,mm" size="297,210,mm"/>"#)
        .replace(r#"position="10,165,mm""#, r#"position="10,320,mm""#);
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    assert_eq!(p.layouts.len(), 2);
    assert!(near(p.layouts[1].layout.width, 297.0));
    assert!(near(text_of(&p.layouts[1], "Plan").y, 13.0));
    assert!(p.layouts[0].layout.elements.iter().all(|e| !matches!(e.kind, ElementKind::Text { .. })));
    let mut report = Report::default();
    let p = read(r#"<qgis><Layouts><Layout name=""/></Layouts><Composer/></qgis>"#, &mut report);
    assert_eq!(p.layouts.len(), 1);
    assert_eq!(p.layouts[0].layout.name, "Layout");
    assert!(near(p.layouts[0].layout.width, 210.0));
    assert!(said(&report, "print composers of QGIS 2 (1)"), "{:?}", report.notes);
}

/// Hostile layouts: numbers that aren't, units that aren't, huge counts, no panics and bounded
/// output.
#[test]
fn hostile_layouts_are_bounded() {
    let mut items = String::new();
    for i in 0..700 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" position="1,1,mm" size="5,5,mm"/>"#));
    }
    items.push_str(r#"<LayoutItem type="65641" labelText="x" position="NaN,1,mm" size="5,5,mm"/>"#);
    items.push_str(r#"<LayoutItem type="65641" labelText="x" position="1,1,furlong" size="5,5,mm"/>"#);
    items.push_str(r#"<LayoutItem type="65645" position="1,1,mm" size="5,5,mm"><nodes><node x="1" y="1"/></nodes></LayoutItem>"#);
    items.push_str(r#"<LayoutItem type="99999" position="1,1,mm" size="5,5,mm"/>"#);
    let qgs = format!(
        r#"<qgis><Layouts><Layout name="H" printResolution="-3"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="1e300,5,mm"/><LayoutItem type="65638" position="0,0,mm" size="100,100,mm"/></PageCollection>{items}</Layout></Layouts></qgis>"#
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    assert!(p.layouts.iter().all(|l| l.layout.elements.len() <= layout::MAX_ELEMENTS));
    assert!(said(&report, "elements past the 500 a layout keeps"), "{:?}", report.notes);
    assert!(said(&report, "items whose place or shape doesn't read (3)"), "{:?}", report.notes);
    assert!(said(&report, "items of other kinds (1: types 99999)"), "{:?}", report.notes);
}

/// What the layouts cut or read in part is said: a long label, a line of too many vertices (a
/// polygon cut so left open), the pages past those read and their items, a map in a coordinate
/// system of its own, and what reading a shape's symbol notes. A picture left out counts for
/// nothing else.
#[test]
fn what_a_layout_cuts_is_said() {
    let long = "x".repeat(6_000);
    let nodes: String = (0..201).map(|i| format!(r#"<node x="{}" y="{}"/>"#, i % 7, i % 5)).collect();
    let mut pages = String::new();
    for i in 0..52 {
        pages.push_str(&format!(r#"<LayoutItem type="65638" position="0,{},mm" size="210,297,mm"/>"#, i * 307));
    }
    let qgs = format!(
        r#"<qgis><Layouts><Layout name="Cut"><PageCollection>{pages}</PageCollection>
        <LayoutItem type="65641" labelText="{long}" position="1,1,mm" size="50,10,mm"/>
        <LayoutItem type="65644" position="1,20,mm" size="7,5,mm"><nodes>{nodes}</nodes></LayoutItem>
        <LayoutItem type="65641" labelText="Far" position="1,{far},mm" size="50,10,mm"/>
        <LayoutItem type="65639" position="1,40,mm" size="50,50,mm"><Extent xmin="0" ymin="0" xmax="1" ymax="1"/>
          <crs><spatialrefsys><authid>EPSG:4326</authid></spatialrefsys></crs></LayoutItem>
        <LayoutItem type="65643" shapeType="1" position="1,100,mm" size="10,10,mm"><symbol type="fill" name="">
          <layer class="GeometryGenerator"><Option type="Map"><Option name="color" value="255,0,0,255"/></Option></layer></symbol></LayoutItem>
        <LayoutItem type="65640" file="sign.svg" opacity="0.5" excludeFromExports="1" position="1,120,mm" size="10,10,mm"/>
        </Layout></Layouts></qgis>"#,
        far = 51 * 307 + 10
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    assert_eq!(p.layouts.len(), 50);
    let first = &p.layouts[0];
    assert!(first.layout.elements.iter().any(|e| matches!(&e.kind, ElementKind::Text { text, .. } if text.chars().count() == 5_000)));
    let lines = first.layout.elements.iter().filter(|e| matches!(e.kind, ElementKind::Line { .. })).count();
    assert_eq!(lines, 199, "200 vertices kept, the polygon left open");
    for part in [
        "labels longer than 5000 characters, cut there (1)",
        "lines and polygons of more than 200 vertices, cut there (a polygon left open) (1)",
        "pages past the first 50 of a layout, or whose size doesn't read (2)",
        "items on those pages (1)",
        "map items in a coordinate system of their own",
        "SVG pictures",
    ] {
        assert!(said(&report, part), "{part}: {:?}", report.notes);
    }
    assert!(report.notes.iter().any(|n| n.layer == "print layouts"), "the shape's symbol notes: {:?}", report.notes);
    assert!(!said(&report, "translucent") && !said(&report, "left out of exports"), "{:?}", report.notes);
}

/// An upright label's background and frame fill its whole box, under its margins: a rectangle
/// under the text, which sits inside its margins.
#[test]
fn a_labels_background_fills_its_box() {
    let qgs = PLAIN.replace(
        r#"halign="1" valign="32">"#,
        r#"halign="1" valign="32" marginX="0" marginY="4" background="true" frame="true" opacity="0.5" outlineWidthM="0.5,mm"><BackgroundColor red="255" green="255" blue="0" alpha="255"/><FrameColor red="0" green="0" blue="255" alpha="255"/>"#,
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    let l = &p.layouts[0].layout;
    let back = l.elements.iter().find(|e| matches!(e.kind, ElementKind::Rectangle { .. })).unwrap();
    assert!(near(back.x, 10.0) && near(back.y, 165.0) && near(back.w, 190.0) && near(back.h, 10.0), "{back:?}");
    let ElementKind::Rectangle { fill, outline, width, .. } = back.kind else { panic!("not the kind expected") };
    assert_eq!((fill, outline), (Rgba::new(255, 255, 0, 128), Rgba::new(0, 0, 255, 128)), "faded with the item");
    assert!(near(width, 0.5 * PT_PER_MM));
    let text = text_of(&p.layouts[0], "Plan");
    assert!(near(text.x, 10.0) && near(text.y, 169.0) && near(text.h, 2.0) && text.background.is_none(), "{text:?}");
    let back_at = l.elements.iter().position(|e| e.id == back.id).unwrap();
    let text_at = l.elements.iter().position(|e| e.id == text.id).unwrap();
    assert!(back_at < text_at, "under it");
}

/// The page count a label prints is the QGIS layout's, though the pages past those read are left
/// out; names and ids too long are cut and said; page entries past those looked at are said.
#[test]
fn page_counts_and_names_are_kept_or_said() {
    let mut pages = String::new();
    for i in 0..52 {
        pages.push_str(&format!(r#"<LayoutItem type="65638" position="0,{},mm" size="210,297,mm"/>"#, i * 307));
    }
    let long = "N".repeat(201);
    let id = "i".repeat(101);
    let qgs = format!(
        r#"<qgis><Layouts><Layout name="{long}"><PageCollection>{pages}</PageCollection>
        <LayoutItem type="65641" id="{id}" labelText="[% @layout_page %] of [% @layout_numpages %]" position="1,1,mm" size="50,10,mm"/>
        </Layout></Layouts></qgis>"#
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    assert!(text_of(&p.layouts[0], "1 of 52").name.chars().count() == 100);
    assert_eq!(p.layouts[0].layout.name.chars().count(), 200);
    // The name, the id, and the 49 later pages' names cut to fit their page numbers.
    assert!(
        said(
            &report,
            "layout names longer than 200 characters (a later page's with its number) and item ids longer than 100, cut to fit (51)"
        ),
        "{:?}",
        report.notes
    );
    let mut many = String::new();
    for _ in 0..10_001 {
        many.push_str(r#"<LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/>"#);
    }
    let mut report = Report::default();
    read(&format!(r#"<qgis><Layouts><Layout name="M"><PageCollection>{many}</PageCollection></Layout></Layouts></qgis>"#), &mut report);
    assert!(said(&report, "pages past the first 50 of a layout, or whose size doesn't read (9951)"), "{:?}", report.notes);
}

/// A label that would come in as a rectangle under its text takes both or neither when the
/// layout is nearly full; a line cut off there counts the edges it loses.
#[test]
fn a_full_layout_counts_what_it_leaves_out() {
    let mut items = String::new();
    for i in 0..499 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#));
    }
    items.push_str(r#"<LayoutItem type="65641" labelText="Boxed" zValue="2" background="true" position="1,1,mm" size="5,5,mm"><BackgroundColor red="255" green="0" blue="0" alpha="255"/></LayoutItem>"#);
    let qgs = format!(r#"<qgis><Layouts><Layout name="F">{items}</Layout></Layouts></qgis>"#);
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    let l = &p.layouts[0].layout;
    assert_eq!(l.elements.len(), 499);
    assert!(l.elements.iter().all(|e| !matches!(e.kind, ElementKind::Rectangle { .. })), "no background without its text");
    assert!(said(&report, "elements past the 500 a layout keeps (2)"), "{:?}", report.notes);
    let mut items = String::new();
    for i in 0..495 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#));
    }
    let nodes: String = (0..11).map(|i| format!(r#"<node x="{}" y="{}"/>"#, i, i % 2)).collect();
    items.push_str(&format!(r#"<LayoutItem type="65645" zValue="2" position="1,1,mm" size="10,1,mm"><nodes>{nodes}</nodes></LayoutItem>"#));
    let mut report = Report::default();
    read(&format!(r#"<qgis><Layouts><Layout name="F">{items}</Layout></Layouts></qgis>"#), &mut report);
    assert!(said(&report, "elements past the 500 a layout keeps (5)"), "{:?}", report.notes);
    // A line arriving at a full layout counts its edges.
    let nodes: String = (0..11).map(|i| format!(r#"<node x="{}" y="{}"/>"#, i, i % 2)).collect();
    let mut items = String::new();
    for i in 0..500 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#));
    }
    items.push_str(&format!(r#"<LayoutItem type="65645" zValue="2" position="1,1,mm" size="10,1,mm"><nodes>{nodes}</nodes></LayoutItem>"#));
    let mut report = Report::default();
    read(&format!(r#"<qgis><Layouts><Layout name="F">{items}</Layout></Layouts></qgis>"#), &mut report);
    assert!(said(&report, "elements past the 500 a layout keeps (10)"), "{:?}", report.notes);
    // A label left out counts for nothing else: not its title, length or size.
    let mut items = String::new();
    for i in 0..500 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#));
    }
    let long = "x".repeat(5001);
    items.push_str(&format!(r#"<LayoutItem type="65641" labelText="[% @project_title %] [% now() %] {{a}} {long}" zValue="2" position="1,1,mm" size="6000,5,mm"/>"#));
    let mut report = Report::default();
    read(&format!(r#"<qgis><title>T</title><Layouts><Layout name="F">{items}</Layout></Layouts></qgis>"#), &mut report);
    assert!(said(&report, "elements past the 500 a layout keeps (1)"), "{:?}", report.notes);
    for part in ["labels longer than", "larger than 5 m", "project's title", "RustGIS's format", "braces"] {
        assert!(!said(&report, part), "{part}: {:?}", report.notes);
    }
}

/// A page left out still counts in the page numbers labels print: the third page is page 3.
#[test]
fn a_page_number_is_the_qgis_pages() {
    let qgs = r#"<qgis><Layouts><Layout name="P"><PageCollection>
        <LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/>
        <LayoutItem type="65638" position="0,307,mm" size="0,0,mm"/>
        <LayoutItem type="65638" position="0,614,mm" size="210,297,mm"/></PageCollection>
        <LayoutItem type="65641" labelText="[% @layout_page %] of [% @layout_numpages %]" position="1,620,mm" size="50,10,mm"/>
        </Layout></Layouts></qgis>"#;
    let mut report = Report::default();
    let p = read(qgs, &mut report);
    assert_eq!(p.layouts.len(), 2);
    text_of(&p.layouts[1], "3 of 3");
    // Named for its place among the QGIS layout's pages, as its label numbers it.
    assert_eq!(p.layouts[1].layout.name, "P (page 3)");
}

/// What reading the items' symbols notes is said once a kind, with how many items said it.
#[test]
fn symbol_notes_keep_their_count() {
    let shape = r#"<LayoutItem type="65643" shapeType="1" position="1,1,mm" size="10,10,mm"><symbol type="fill" name=""><layer class="GeometryGenerator"/></symbol></LayoutItem>"#;
    let qgs = format!(r#"<qgis><Layouts><Layout name="S">{shape}{shape}</Layout></Layouts></qgis>"#);
    let mut report = Report::default();
    read(&qgs, &mut report);
    let notes: Vec<_> = report.notes.iter().filter(|n| n.layer == "print layouts").collect();
    assert!(!notes.is_empty() && notes.iter().all(|n| n.count == 2), "{:?}", report.notes);
}

/// A date in a format of its own is RustGIS's date, said; a date joined to more is kept.
#[test]
fn only_a_whole_date_expression_becomes_the_date() {
    let mut tally = layout::Tally::default();
    assert_eq!(layout::tokens("[% format_date(now(), 'dd.MM.yyyy') %]", &mut tally, (0, 1), "L"), "{date}");
    let kept = "[% format_date(now(),'yyyy') || ' report' %]";
    assert_eq!(layout::tokens(kept, &mut tally, (0, 1), "L"), kept);
    assert_eq!(tally.expressions, 1);
}

/// An item larger than a layout's elements are (5 m a side) is cut to it, said; nine unreadable
/// pictures are counted, the first eight named.
#[test]
fn oversized_items_and_unread_pictures_are_counted() {
    let mut items = String::from(r#"<LayoutItem type="65641" labelText="Wide" position="0,0,mm" size="6000,10,mm"/>"#);
    for i in 0..9 {
        items.push_str(&format!(r#"<LayoutItem type="65640" file="https://example.invalid/p{i}.png" position="1,1,mm" size="5,5,mm"/>"#));
    }
    let mut report = Report::default();
    let p = read(&format!(r#"<qgis><Layouts><Layout name="W">{items}</Layout></Layouts></qgis>"#), &mut report);
    assert!(near(text_of(&p.layouts[0], "Wide").w, 5000.0));
    assert!(said(&report, "items larger than 5 m a side, cut to it (1)"), "{:?}", report.notes);
    assert!(said(&report, "pictures that can't be read (9; the first 8: "), "{:?}", report.notes);
    // A web address is never quoted (it may hold a login), a folder's path neither.
    let qgs = r#"<qgis><Layouts><Layout name="W"><LayoutItem type="65640" file="https://user:s3cret@example.invalid/p.png" position="1,1,mm" size="5,5,mm"/><LayoutItem type="65640" file="attachment:///home/someone/pic.png" position="1,1,mm" size="5,5,mm"/></Layout></Layouts></qgis>"#;
    let mut report = Report::default();
    read(qgs, &mut report);
    assert!(said(&report, "an address: whose image is at a web address"), "{:?}", report.notes);
    assert!(said(&report, "pic.png: whose image is kept inside the .qgz"), "{:?}", report.notes);
    assert!(report.notes.iter().all(|n| !n.text.contains("s3cret") && !n.text.contains("someone")), "{:?}", report.notes);
    // Nor one given without its scheme, nor a query on a file's name.
    let qgs = r#"<qgis><Layouts><Layout name="W"><LayoutItem type="65640" file="//cdn.example.invalid/p.png?key=s3cret" position="1,1,mm" size="5,5,mm"/><LayoutItem type="65640" file="https://x.invalid/q.png" position="1,1,mm" size="5,5,mm"/></Layout></Layouts></qgis>"#;
    let mut report = Report::default();
    read(qgs, &mut report);
    assert!(report.notes.iter().all(|n| !n.text.contains("s3cret") && !n.text.contains("cdn.")), "{:?}", report.notes);
    // A folder whose name holds a `?` or `#` is never named either.
    assert_eq!(layout::picture_named("/home/bob?x/logo.png"), "logo.png");
    assert_eq!(layout::picture_named(r"C:\Users\bob#1\logo.png?k=1"), "logo.png");
    // An attachment's address with a login or a host is not named; one of its own name is.
    for a in ["attachment://user:pw@example.invalid/p.png", "attachment:user@example.invalid"] {
        let named = layout::picture_named(a);
        assert!(!named.contains("pw") && !named.contains("example.invalid"), "{named}");
    }
    assert_eq!(layout::picture_named("attachment:///abc_logo.png"), "abc_logo.png");
}

/// Notes merged into a report past its cap count every occurrence in its closing note.
#[test]
fn merged_notes_keep_their_count_past_the_cap() {
    let mut report = Report::default();
    for i in 0..5000 {
        report.skipped("", format!("note {i}"));
    }
    let mut other = Report::default();
    for _ in 0..40 {
        other.skipped("", "late");
    }
    report.merge_as("print layouts", &other);
    let closing = report.notes.last().unwrap();
    assert_eq!(closing.count, 40, "{closing:?}");
    assert!(closing.text.contains("40 more note(s) not listed"), "{closing:?}");
    // A report merged past its own cap: its closing note is counted in this one's, not listed.
    let mut report = Report::default();
    report.skipped("", "mine");
    let mut other = Report::default();
    for i in 0..5003 {
        other.skipped("", format!("note {i}"));
    }
    report.merge_as("print layouts", &other);
    assert!(report.notes.iter().all(|n| n.layer.is_empty() || !n.text.contains("not listed")), "{:?}", report.notes.last());
    let closing = report.notes.last().unwrap();
    // 4,999 of `other`'s listed notes fit beside "mine"; its last listed one and its 3 past the cap don't.
    assert_eq!((closing.count, closing.text.as_str()), (4, "4 more note(s) not listed"), "{closing:?}");
}

/// Pictures that never come in as elements (SVGs, no file, a path that doesn't check) aren't
/// counted past a full layout: they are said as what they are; a picture that would come in is.
#[test]
fn a_full_layout_counts_only_pictures_that_would_come_in() {
    let mut items = String::new();
    for i in 0..500 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#));
    }
    for _ in 0..3 {
        items.push_str(
            r#"<LayoutItem type="65640" zValue="2" file="arrow.png" mapUuid="{m}" northMode="0" position="1,1,mm" size="5,5,mm"/>"#,
        );
    }
    items.push_str(r#"<LayoutItem type="65640" zValue="2" file="a.svg" position="1,1,mm" size="5,5,mm"/>"#);
    items.push_str(r#"<LayoutItem type="65640" zValue="2" file="" position="1,1,mm" size="5,5,mm"/>"#);
    items.push_str(
        r#"<LayoutItem type="65640" zValue="2" blendMode="1" file="https://example.invalid/p.png" position="1,1,mm" size="5,5,mm"/>"#,
    );
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let qgs = format!(r#"<qgis><Layouts><Layout name="F">{page}{items}</Layout></Layouts></qgis>"#);
    let mut report = Report::default();
    read(&qgs, &mut report);
    // The north arrows' map isn't in the layout: they are said as that, not counted past it.
    assert!(!said(&report, "elements past the 500"), "{:?}", report.notes);
    assert!(said(&report, "scale bars, north arrows and legends whose map isn't on their page, or is left out (3)"), "{:?}", report.notes);
    assert!(said(&report, "pictures that can't be read (1;"), "{:?}", report.notes);
    // What doesn't come in isn't said as drawn otherwise.
    assert!(!said(&report, "blending modes"), "{:?}", report.notes);
    let one = items + r#"<LayoutItem type="65640" zValue="2" file="picture.png" position="1,1,mm" size="5,5,mm"/>"#;
    let mut report = Report::default();
    read(&format!(r#"<qgis><Layouts><Layout name="F">{page}{one}</Layout></Layouts></qgis>"#), &mut report);
    assert!(said(&report, "elements past the 500 a layout keeps (1)"), "{:?}", report.notes);
}

/// A layout with no page that reads is given an A4 page, said; one with its page says nothing.
#[test]
fn a_layout_without_a_page_is_given_a4_said() {
    let label = r#"<LayoutItem type="65641" labelText="A" position="1,1,mm" size="50,10,mm"/>"#;
    let mut report = Report::default();
    let p = read(&format!(r#"<qgis><Layouts><Layout name="N">{label}</Layout></Layouts></qgis>"#), &mut report);
    assert!(near(p.layouts[0].layout.width, 210.0) && near(p.layouts[0].layout.height, 297.0));
    assert!(said(&report, "layouts with no page that reads, given an A4 page (1)"), "{:?}", report.notes);
    // A collection whose only page doesn't read is given one too, and keeps its label.
    let unread = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="0,0,mm"/></PageCollection>"#;
    let mut report = Report::default();
    let p = read(&format!(r#"<qgis><Layouts><Layout name="N">{unread}{label}</Layout></Layouts></qgis>"#), &mut report);
    assert!(near(p.layouts[0].layout.width, 210.0) && near(p.layouts[0].layout.height, 297.0));
    text_of(&p.layouts[0], "A");
    assert!(said(&report, "layouts with no page that reads, given an A4 page (1)"), "{:?}", report.notes);
    assert!(said(&report, "or whose size doesn't read (1)"), "{:?}", report.notes);
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let mut report = Report::default();
    read(&format!(r#"<qgis><Layouts><Layout name="N">{page}{label}</Layout></Layouts></qgis>"#), &mut report);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// `@layout_name` prints the QGIS layout's whole name, though the layout's own is cut to 200.
#[test]
fn a_label_prints_the_whole_layout_name() {
    let long = "N".repeat(201);
    let qgs = format!(
        r#"<qgis><Layouts><Layout name="{long}"><LayoutItem type="65641" labelText="[% @layout_name %]" position="1,1,mm" size="50,10,mm"/></Layout></Layouts></qgis>"#
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    assert_eq!(p.layouts[0].layout.name.chars().count(), 200);
    text_of(&p.layouts[0], &long);
}

/// The pages of all the layouts together make no more than the layouts an import keeps: six
/// layouts of 45 pages make 200, the 25 pages past them and the layout with none left said.
#[test]
fn pages_past_the_layouts_an_import_makes_are_said() {
    let pages: String = (0..45).map(|i| format!(r#"<LayoutItem type="65638" position="0,{},mm" size="210,297,mm"/>"#, i * 307)).collect();
    let layouts: String = (0..6).map(|i| format!(r#"<Layout name="L{i}"><PageCollection>{pages}</PageCollection></Layout>"#)).collect();
    let mut report = Report::default();
    let p = read(&format!("<qgis><Layouts>{layouts}</Layouts></qgis>"), &mut report);
    assert_eq!(p.layouts.len(), layout::MAX_LAYOUTS);
    assert!(said(&report, "pages past the 200 layouts an import makes (a page a layout) (25)"), "{:?}", report.notes);
    assert!(said(&report, "its print layouts past the 200 layouts an import makes (a page a layout) (1)"), "{:?}", report.notes);
    // Both are coded losses past a limit (#4599).
    let codes: Vec<_> = report.notes.iter().filter(|n| n.text.contains("layouts an import makes")).map(|n| n.loss).collect();
    assert_eq!(
        codes,
        [Some(rustgis_data::loss::LossCode::DroppedOverLimit), Some(rustgis_data::loss::LossCode::DroppedOverLimit)],
        "{:?}",
        report.notes
    );
}

/// The project's title written out on pages without a map stops at what an import writes out of
/// it (4 MiB): the labels past it are left without it, said, and the text kept stays within it.
#[test]
fn written_out_titles_are_bounded_over_the_import() {
    let title = "T".repeat(5000);
    let labels: String =
        (0..500).map(|_| r#"<LayoutItem type="65641" labelText="[% @project_title %]" position="1,1,mm" size="5,5,mm"/>"#).collect();
    let layouts: String = (0..2).map(|i| format!(r#"<Layout name="L{i}">{labels}</Layout>"#)).collect();
    let mut report = Report::default();
    let p = read(&format!("<qgis><title>{title}</title><Layouts>{layouts}</Layouts></qgis>"), &mut report);
    let kept: usize = p
        .layouts
        .iter()
        .flat_map(|l| &l.layout.elements)
        .map(|e| if let ElementKind::Text { text, .. } = &e.kind { text.len() } else { 0 })
        .sum();
    assert!(kept <= 4 << 20, "{kept}");
    // 838 labels of 5,000 bytes fit in 4 MiB; the other 162 are left without it.
    assert!(said(&report, "past the 4 MiB of titles and layout names an import writes out, left without it (162)"), "{:?}", report.notes);
    // A layout's name printed in each label is bounded the same way, charged for what the label
    // keeps: printed four times, only the first fits in a text, so it costs as much as once.
    let name = "N".repeat(4999);
    for (times, left) in [(1, 162), (4, 162 * 4)] {
        let printed = "[% @layout_name %]".repeat(times);
        let labels: String =
            (0..500).map(|_| format!(r#"<LayoutItem type="65641" labelText="{printed}" position="1,1,mm" size="5,5,mm"/>"#)).collect();
        let layouts: String = (0..2).map(|i| format!(r#"<Layout name="{name}{i}">{labels}</Layout>"#)).collect();
        let mut report = Report::default();
        let p = read(&format!("<qgis><Layouts>{layouts}</Layouts></qgis>"), &mut report);
        let kept: usize = p
            .layouts
            .iter()
            .flat_map(|l| &l.layout.elements)
            .map(|e| if let ElementKind::Text { text, .. } = &e.kind { text.len() } else { 0 })
            .sum();
        assert!(kept <= 4 << 20, "{kept}");
        // 5,000 bytes a label: 838 fit in 4 MiB, 162 are left out (each of their names).
        let note =
            format!("layout names past the 4 MiB of titles and layout names an import writes out, left out of their labels ({left})");
        assert!(said(&report, &note), "{times}: {:?}", report.notes);
    }
}

/// A polygon cut at 200 vertices is left open, so a full layout counts the 199 edges it would
/// draw; an ordinary unclosed ring counts its closing edge.
#[test]
fn a_full_layout_counts_the_edges_a_polygon_would_draw() {
    let full: String =
        (0..500).map(|i| format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#)).collect();
    for (n, edges) in [(201, 199), (4, 4)] {
        let nodes: String = (0..n).map(|i| format!(r#"<node x="{}" y="{}"/>"#, i, i % 2)).collect();
        let polygon =
            format!(r#"<LayoutItem type="65644" zValue="2" position="1,1,mm" size="10,1,mm"><nodes>{nodes}</nodes></LayoutItem>"#);
        let mut report = Report::default();
        read(&format!(r#"<qgis><Layouts><Layout name="F">{full}{polygon}</Layout></Layouts></qgis>"#), &mut report);
        assert!(said(&report, &format!("elements past the 500 a layout keeps ({edges})")), "{n}: {:?}", report.notes);
    }
    // A polygon of one point repeated draws nothing, so a full layout leaves nothing out for it.
    let polygon = r#"<LayoutItem type="65644" zValue="2" position="1,1,mm" size="10,1,mm"><nodes><node x="1" y="1"/><node x="1" y="1"/><node x="1" y="1"/></nodes></LayoutItem>"#;
    let mut report = Report::default();
    read(&format!(r#"<qgis><Layouts><Layout name="F">{full}{polygon}</Layout></Layouts></qgis>"#), &mut report);
    assert!(!said(&report, "elements past the 500"), "{:?}", report.notes);
}

/// A line's arrowheads go on its first and last edges drawn, past a repeated vertex at either end.
#[test]
fn arrowheads_go_on_the_edges_drawn() {
    let qgs = r#"<qgis><Layouts><Layout name="A"><LayoutItem type="65645" startMarkerMode="1" markerMode="1" position="1,1,mm" size="10,1,mm"><nodes><node x="0" y="0"/><node x="0" y="0"/><node x="10" y="0"/><node x="10" y="0"/></nodes></LayoutItem></Layout></Layouts></qgis>"#;
    let mut report = Report::default();
    let p = read(qgs, &mut report);
    let heads: Vec<LineHead> = p.layouts[0]
        .layout
        .elements
        .iter()
        .filter_map(|e| if let ElementKind::Line { head, .. } = e.kind { Some(head) } else { None })
        .collect();
    assert_eq!(heads, vec![LineHead::Both]);
}

/// A line with an arrow line is drawn as its top layer's line (an arrow as its body), its heads,
/// outline, offset and the layers under the top left out, said once with the arrow's loss code,
/// whether the arrow is on top or under another layer; a simple line isn't.
#[test]
fn a_layout_lines_arrow_is_said() {
    let dashed = r#"<layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" value="0,0,255,255"/><Option name="line_style" value="dash"/></Option></layer>"#;
    let arrow = r#"<layer class="ArrowLine" enabled="1"><Option type="Map"><Option name="arrow_width" value="2"/></Option>
        <symbol type="fill" name="@0@0" alpha="1"><layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="color" value="255,0,0,255"/><Option name="outline_style" value="no"/></Option></layer></symbol></layer>"#;
    let simple =
        r#"<layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" value="0,0,255,255"/></Option></layer>"#;
    // Bottom first: an arrow on a dashed line, an arrow under a line, a simple line, a dashed line
    // on a simple one and under it.
    for (layers, said, dashed_top) in [
        (format!("{dashed}{arrow}"), true, false),
        (format!("{arrow}{simple}"), true, false),
        (simple.to_string(), false, false),
        (format!("{simple}{dashed}"), false, true),
        (format!("{dashed}{simple}"), false, false),
    ] {
        let qgs = format!(
            r#"<qgis><Layouts><Layout name="A"><LayoutItem type="65645" position="1,1,mm" size="10,1,mm"><nodes><node x="0" y="0"/><node x="10" y="0"/></nodes>
            <symbol type="line" name="" alpha="1">{layers}</symbol></LayoutItem></Layout></Layouts></qgis>"#
        );
        let mut report = Report::default();
        let p = read(&qgs, &mut report);
        let noted = report.notes.iter().any(|n| {
            n.text.contains("lines with an arrow line, drawn as one line in their top layer's colour, width and dashes")
                && n.text.ends_with("(1)")
                && n.loss == Some(rustgis_data::loss::LossCode::ApproximatedArrowLine)
        });
        assert_eq!(noted, said, "{layers}: {:?}", report.notes);
        // The dash is the top layer's, as its colour and width are: none on an arrow.
        let dash = p.layouts[0]
            .layout
            .elements
            .iter()
            .find_map(|e| if let ElementKind::Line { dash, .. } = &e.kind { Some(dash.is_some()) } else { None });
        assert_eq!(dash, Some(dashed_top), "{layers}");
    }
}

/// A layout symbol is read with its tally's report, which never looks up marker pictures. It says
/// that plainly without claiming an image limit was reached or reporting a coded picture loss.
#[test]
fn a_layout_symbol_picture_that_is_not_read_is_a_plain_note() {
    let marker = r#"<layer class="MarkerLine" enabled="1"><Option type="Map"><Option name="interval" value="3"/></Option>
        <symbol type="marker" name="@0@0" alpha="1"><layer class="RasterMarker" enabled="1"><Option type="Map"><Option name="imageFile" value="marker.png"/></Option></layer></symbol></layer>"#;
    let qgs = format!(
        r#"<qgis><Layouts><Layout name="A"><LayoutItem type="65645" position="1,1,mm" size="10,1,mm"><nodes><node x="0" y="0"/><node x="10" y="0"/></nodes>
        <symbol type="line" name="" alpha="1">{marker}</symbol></LayoutItem></Layout></Layouts></qgis>"#
    );
    let mut report = Report::default();
    read(&qgs, &mut report);
    let picture = report.notes.iter().find(|n| n.text.contains("marker.png") || n.text.contains("isn't read for a layout's symbol"));
    assert!(picture.is_some_and(|n| n.text.contains("isn't read for a layout's symbol") && n.loss.is_none()), "{:?}", report.notes);
    assert!(!report.notes.iter().any(|n| n.text.contains("past the images an import reads")), "{:?}", report.notes);
}

/// An item narrower than an element can be is widened to it, and said; one of a usual size isn't.
#[test]
fn tiny_items_are_said() {
    for (w, said) in [("0", true), ("20", false)] {
        let qgs = format!(
            r#"<qgis><Layouts><Layout name="A"><LayoutItem type="65641" labelText="x" position="1,1,mm" size="{w},5,mm"/></Layout></Layouts></qgis>"#
        );
        let mut report = Report::default();
        read(&qgs, &mut report);
        let noted = report.notes.iter().any(|n| n.text.contains("items less than 0.05 mm across or down, widened to it (1)"));
        assert_eq!(noted, said, "{w}: {:?}", report.notes);
    }
}

/// A label whose margins fill its box has its text box widened to an element's least size, and
/// said; margins that leave room say nothing.
#[test]
fn labels_filled_by_their_margins_are_said() {
    // A label too narrow itself, filled down by its margins, says both.
    for (margin, size, said) in [("10", "20,5", true), ("9.99", "20,5", true), ("2", "20,5", false), ("0\" marginY=\"10", "0.04,20", true)]
    {
        let qgs = format!(
            r#"<qgis><Layouts><Layout name="A"><LayoutItem type="65641" labelText="x" marginX="{margin}" position="1,1,mm" size="{size},mm"/></Layout></Layouts></qgis>"#
        );
        let mut report = Report::default();
        read(&qgs, &mut report);
        let noted = report
            .notes
            .iter()
            .any(|n| n.text.contains("labels whose margins leave their text less than 0.05 mm across or down, its box widened to it (1)"));
        assert_eq!(noted, said, "{margin}: {:?}", report.notes);
        let small = report.notes.iter().any(|n| n.text.contains("items less than"));
        assert_eq!(small, size.starts_with("0.04"), "{margin}: {:?}", report.notes);
    }
}

/// A slanted edge whose box is thinner than an element can be is widened to it, and said; a
/// clean line says nothing.
#[test]
fn thin_slanted_edges_are_said() {
    for (y, said) in [("0.02", true), ("5", false)] {
        let qgs = format!(
            r#"<qgis><Layouts><Layout name="A"><LayoutItem type="65645" position="1,1,mm" size="10,5,mm"><nodes><node x="0" y="0"/><node x="10" y="{y}"/></nodes></LayoutItem></Layout></Layouts></qgis>"#
        );
        let mut report = Report::default();
        read(&qgs, &mut report);
        let noted = report.notes.iter().any(|n| n.text.contains("less than 0.05 mm across or down, widened to it (1)"));
        assert_eq!(noted, said, "{y}: {:?}", report.notes);
    }
}

/// A picture fitted at a corner of its box (QGIS's zoom mode) is drawn centred, noted with it;
/// one fitted at its centre is not.
#[test]
fn a_pictures_anchor_is_said() {
    for (anchor, noted) in [("0", true), ("4", false)] {
        let qgs = format!(
            r#"<qgis><Layouts><Layout name="P"><LayoutItem type="65640" file="logo.png" resizeMode="0" anchorPoint="{anchor}" position="1,1,mm" size="40,40,mm"/></Layout></Layouts></qgis>"#
        );
        let mut report = Report::default();
        let p = read(&qgs, &mut report);
        // Said by the engine once the picture reads (one that doesn't is left out, so isn't).
        let notes = &p.layouts[0].pictures[0].notes;
        assert_eq!(notes.contains(&"pictures fitted at a corner or side of their box, drawn centred in it"), noted, "{anchor}: {notes:?}");
    }
}

/// An item is on the page QGIS saves it on (`positionOnPage`), or, without it, the one its top
/// left corner is on: a tall label from the foot of page 1 stays there, hanging past its foot.
#[test]
fn an_item_is_on_the_page_its_top_is_on() {
    let pages = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/><LayoutItem type="65638" position="0,307,mm" size="210,297,mm"/></PageCollection>"#;
    for on_page in [r#" positionOnPage="10,285,mm""#, ""] {
        let label = format!(r#"<LayoutItem type="65641" labelText="Tall" position="10,285,mm"{on_page} size="50,50,mm"/>"#);
        let mut report = Report::default();
        let p = read(&format!(r#"<qgis><Layouts><Layout name="P">{pages}{label}</Layout></Layouts></qgis>"#), &mut report);
        let tall = text_of(&p.layouts[0], "Tall");
        assert!(near(tall.y, 285.0), "{on_page}: {tall:?}");
        assert!(p.layouts[1].layout.elements.is_empty());
    }
    // Saved on page 2 (its top 307 mm down): there, though its box starts a little above it.
    let label = r#"<LayoutItem type="65641" labelText="Second" position="10,306.5,mm" positionOnPage="10,-0.5,mm" size="50,10,mm"/>"#;
    let mut report = Report::default();
    let p = read(&format!(r#"<qgis><Layouts><Layout name="P">{pages}{label}</Layout></Layouts></qgis>"#), &mut report);
    assert!(near(text_of(&p.layouts[1], "Second").y, -0.5));
}

/// Each page takes its own paper, else its collection's; white is no paper.
#[test]
fn each_page_takes_its_own_paper() {
    let fill = |c: &str| {
        format!(
            r#"<symbol type="fill" name=""><layer class="SimpleFill"><Option type="Map"><Option name="color" type="QString" value="{c}"/></Option></layer></symbol>"#
        )
    };
    let qgs = format!(
        r#"<qgis><Layouts><Layout name="P"><PageCollection>{}<LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/><LayoutItem type="65638" position="0,307,mm" size="210,297,mm">{}</LayoutItem><LayoutItem type="65638" position="0,614,mm" size="210,297,mm">{}</LayoutItem></PageCollection></Layout></Layouts></qgis>"#,
        fill("255,255,200,255"),
        fill("0,0,255,255"),
        fill("255,255,255,255")
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    let papers: Vec<Option<Rgba>> = p.layouts.iter().map(|l| l.layout.paper).collect();
    assert_eq!(papers, [Some(Rgba::rgb(255, 255, 200)), Some(Rgba::rgb(0, 0, 255)), None]);
}

/// A label in QGIS 3's older style (`LabelFont`, `FontColor`) keeps its font, size and colour; a
/// size that doesn't read is 10 pt, said.
#[test]
fn a_label_in_the_older_style_keeps_its_font() {
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let label = |font: &str| {
        format!(
            r#"<qgis><Layouts><Layout name="O">{page}<LayoutItem type="65641" labelText="Old" position="1,1,mm" size="50,10,mm"><LabelFont description="{font}" style=""/><FontColor red="200" green="0" blue="0" alpha="255"/></LayoutItem></Layout></Layouts></qgis>"#
        )
    };
    for font in ["Serif Name,24,-1,5,75,1,0,0,0,0", "Serif Name,24,-1,5,700,1,0,0,0,0,0,0,0,0,0,1"] {
        let mut report = Report::default();
        let p = read(&label(font), &mut report);
        let ElementKind::Text { size, color, bold, italic, font_name, .. } = &text_of(&p.layouts[0], "Old").kind else {
            panic!("not text")
        };
        assert!(near(*size, 24.0) && *bold && *italic, "{font}");
        assert_eq!(*color, Rgba::rgb(200, 0, 0));
        assert_eq!(font_name.as_deref(), Some("Serif Name"));
        assert!(report.notes.is_empty(), "{:?}", report.notes);
    }
    let mut report = Report::default();
    let p = read(&label("Serif Name,-1,32,5,50,0,0,0,0,0"), &mut report);
    let ElementKind::Text { size, bold, .. } = &text_of(&p.layouts[0], "Old").kind else { panic!("not text") };
    assert!(near(*size, 10.0) && !*bold);
    assert!(said(&report, "older style whose font size doesn't read, drawn at 10 pt (1)"), "{:?}", report.notes);
}

/// The project's title on a page with a map is its map's name (the import names the map for
/// it); on a page without one, the title as written.
#[test]
fn the_project_title_without_a_map_is_written_out() {
    let pages = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/><LayoutItem type="65638" position="0,307,mm" size="210,297,mm"/></PageCollection>"#;
    let qgs = format!(
        r#"<qgis><title>Valley</title><Layouts><Layout name="T">{pages}
        <LayoutItem type="65639" position="10,10,mm" size="100,100,mm"><Extent xmin="0" ymin="0" xmax="1" ymax="1"/></LayoutItem>
        <LayoutItem type="65641" labelText="[% @project_title %] [% @project_title %]" position="10,120,mm" size="50,10,mm"/>
        <LayoutItem type="65641" labelText="Cover: [% @project_title %] [% @project_title %]" position="10,320,mm" size="50,10,mm"/>
        </Layout></Layouts></qgis>"#
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    text_of(&p.layouts[0], "{map} {map}");
    text_of(&p.layouts[1], "Cover: Valley Valley");
    // Counted per label, not per time it shows the title.
    assert!(said(&report, "labels showing the project's title, which show the name of the map the import makes (1)"), "{:?}", report.notes);
}

/// A later page's name keeps its page number when the layout's name is as long as a name goes.
#[test]
fn a_long_layout_name_keeps_its_page_number() {
    let long = "N".repeat(200);
    let pages = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/><LayoutItem type="65638" position="0,307,mm" size="210,297,mm"/></PageCollection>"#;
    let mut report = Report::default();
    let p = read(&format!(r#"<qgis><Layouts><Layout name="{long}">{pages}</Layout></Layouts></qgis>"#), &mut report);
    assert_eq!(p.layouts[0].layout.name, long);
    let second = &p.layouts[1].layout.name;
    assert_eq!(second.chars().count(), 200);
    assert!(second.ends_with("N (page 2)"), "{second}");
    assert!(said(&report, "cut to fit (1)"), "{:?}", report.notes);
    // A cut that ends in a space leaves none before the number.
    let spaced = format!("{} M", "N".repeat(190));
    let mut report = Report::default();
    let p = read(&format!(r#"<qgis><Layouts><Layout name="{spaced}">{pages}</Layout></Layouts></qgis>"#), &mut report);
    assert_eq!(p.layouts[1].layout.name, format!("{} (page 2)", "N".repeat(190)));
}

/// A long title written out on pages without a map, and a long layout name in many labels, stay
/// within a text's characters, cut and said once.
#[test]
fn written_out_names_stay_within_a_text() {
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let title = "T".repeat(1_000_000);
    let label = "[% @project_title %]".repeat(1000);
    let qgs = format!(
        r#"<qgis><title>{title}</title><Layouts><Layout name="L">{page}<LayoutItem type="65641" labelText="{label}" position="1,1,mm" size="50,10,mm"/></Layout></Layouts></qgis>"#
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    let ElementKind::Text { text, .. } = &p.layouts[0].layout.elements[0].kind else { panic!("not text") };
    assert_eq!(text.chars().count(), crate::layout::MAX_TEXT_CHARS);
    assert!(said(&report, "labels longer than 5000 characters, cut there (1)"), "{:?}", report.notes);
    let mut tally = layout::Tally::default();
    let name = "N".repeat(200);
    let out = layout::tokens(&"[%@layout_name%]".repeat(100_000), &mut tally, (0, 1), &name);
    assert!(out.len() <= 4 * crate::layout::MAX_TEXT_CHARS + 200, "{}", out.len());
}

/// An older label's underline and strikeout, which RustGIS's text lacks, are said.
#[test]
fn an_older_labels_underline_is_said() {
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let qgs = format!(
        r#"<qgis><Layouts><Layout name="O">{page}<LayoutItem type="65641" labelText="Old" position="1,1,mm" size="50,10,mm"><LabelFont description="Arial,12,-1,5,50,0,1,1,0,0"/></LayoutItem></Layout></Layouts></qgis>"#
    );
    let mut report = Report::default();
    read(&qgs, &mut report);
    assert!(said(&report, "labels' underlines, strikeouts (1)"), "{:?}", report.notes);
}

/// A label size past what a text takes (1 to 400 pt) is drawn at the nearest, said; a 12 pt one
/// says nothing.
#[test]
fn a_label_size_past_a_texts_is_said() {
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let label = |pt: u32| {
        format!(
            r#"<qgis><Layouts><Layout name="S">{page}<LayoutItem type="65641" labelText="Big" position="1,1,mm" size="50,10,mm"><text-style fontSize="{pt}" fontSizeUnit="Point" textColor="0,0,0,255"/></LayoutItem></Layout></Layouts></qgis>"#
        )
    };
    let mut report = Report::default();
    let p = read(&label(500), &mut report);
    let ElementKind::Text { size, .. } = &text_of(&p.layouts[0], "Big").kind else { panic!("not text") };
    assert!(near(*size, 400.0));
    assert!(said(&report, "label sizes outside 1 to 400 pt, drawn at the nearest (1)"), "{:?}", report.notes);
    let mut report = Report::default();
    read(&label(12), &mut report);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// A layout name or title written into a label keeps its words, its braces as parentheses (a
/// brace starts a RustGIS token), said.
#[test]
fn braces_written_into_a_label_are_parentheses() {
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let qgs = format!(
        r#"<qgis><title>Plan {{date}}</title><Layouts><Layout name="Sheet {{scale}}">{page}
        <LayoutItem type="65641" labelText="[% @project_title %] / [% @layout_name %]" position="1,1,mm" size="50,10,mm"/></Layout></Layouts></qgis>"#
    );
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    text_of(&p.layouts[0], "Plan (date) / Sheet (scale)");
    assert!(said(&report, "with braces, written as parentheses (a brace starts a RustGIS token) (2)"), "{:?}", report.notes);
}

/// A label's own words keep their braces as parentheses, around its expressions, in an unclosed
/// one and in one kept as written: only the tokens put in are read as RustGIS's. The map's
/// coordinate system prints by its name, where QGIS prints the project's code, said.
#[test]
fn a_labels_own_braces_are_parentheses() {
    let mut tally = layout::Tally::default();
    let t = layout::tokens("Scale {scale} [% @map_scale %] [% '{x}' %] [% @project_crs %] {date [% {y}", &mut tally, (0, 1), "Plan");
    assert_eq!(t, "Scale (scale) {scale} [% '(x)' %] {crs} (date [% (y)");
    let mut report = Report::default();
    tally.say(&mut report);
    assert!(said(&report, "with braces, written as parentheses (a brace starts a RustGIS token) (4)"), "{:?}", report.notes);
    assert!(said(&report, "without a map), in RustGIS's format (2)"), "{:?}", report.notes);
    // Words without braces are unchanged and unsaid.
    let mut tally = layout::Tally::default();
    assert_eq!(layout::tokens("Plan (A) [% @layout_page %]", &mut tally, (0, 1), "Plan"), "Plan (A) {page}");
    let mut report = Report::default();
    tally.say(&mut report);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// A label showing the title on a page without a map is cut after the title is written out, so
/// what follows short titles stays; a title longer than a text is said when written out.
#[test]
fn a_written_out_title_is_cut_after_it_is_written() {
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let label = format!("{} Footer", "[% @project_title %]".repeat(1000));
    let qgs = |title: &str| {
        format!(
            r#"<qgis><title>{title}</title><Layouts><Layout name="L">{page}<LayoutItem type="65641" labelText="{label}" position="1,1,mm" size="50,10,mm"/></Layout></Layouts></qgis>"#
        )
    };
    let mut report = Report::default();
    let p = read(&qgs("T"), &mut report);
    text_of(&p.layouts[0], &format!("{} Footer", "T".repeat(1000)));
    assert!(!said(&report, "labels longer than"), "{:?}", report.notes);
    let single = format!(
        r#"<qgis><title>{}</title><Layouts><Layout name="L">{page}<LayoutItem type="65641" labelText="[% @project_title %]" position="1,1,mm" size="50,10,mm"/></Layout></Layouts></qgis>"#,
        "T".repeat(5001)
    );
    let mut report = Report::default();
    read(&single, &mut report);
    assert!(said(&report, "labels longer than 5000 characters, cut there (1)"), "{:?}", report.notes);
    let exact = single.replace(&"T".repeat(5001), &"T".repeat(5000));
    let mut report = Report::default();
    read(&exact, &mut report);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// A label whose expressions are read only so far (past what a text holds) is said as cut, even
/// when the title it then writes out is shorter than its token.
#[test]
fn a_label_read_short_is_said_cut() {
    let page = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>"#;
    let label = format!("{} Footer", "[% @project_title %]".repeat(4500));
    let qgs = |title: &str| {
        format!(
            r#"<qgis><title>{title}</title><Layouts><Layout name="L">{page}<LayoutItem type="65641" labelText="{label}" position="1,1,mm" size="50,10,mm"/></Layout></Layouts></qgis>"#
        )
    };
    // Its titles written out fit: read whole, the footer kept.
    let mut report = Report::default();
    let p = read(&qgs("T"), &mut report);
    text_of(&p.layouts[0], &format!("{} Footer", "T".repeat(4500)));
    assert!(!said(&report, "labels longer than"), "{:?}", report.notes);
    // They don't: cut, said.
    let mut report = Report::default();
    read(&qgs("TT"), &mut report);
    assert!(said(&report, "labels longer than 5000 characters, cut there (1)"), "{:?}", report.notes);
}

/// A page's fill takes its first layer switched on: one switched off gives no colour.
#[test]
fn a_pages_switched_off_fill_layer_gives_no_paper() {
    let layer = |enabled: &str, c: &str| {
        format!(
            r#"<layer class="SimpleFill" enabled="{enabled}"><Option type="Map"><Option name="color" type="QString" value="{c}"/></Option></layer>"#
        )
    };
    let qgs = |layers: &str| {
        format!(
            r#"<qgis><Layouts><Layout name="P"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"><symbol type="fill" name="">{layers}</symbol></LayoutItem></PageCollection></Layout></Layouts></qgis>"#
        )
    };
    let p = read(&qgs(&(layer("0", "0,0,255,255") + &layer("1", "255,255,200,255"))), &mut Report::default());
    assert_eq!(p.layouts[0].layout.paper, Some(Rgba::rgb(255, 255, 200)));
    let p = read(&qgs(&layer("0", "0,0,255,255")), &mut Report::default());
    assert_eq!(p.layouts[0].layout.paper, None);
}

/// A page's fill switched off gives no paper; one of several layers or a pattern is said as drawn
/// in a plain colour; a plain one isn't.
#[test]
fn a_pages_fill_beyond_a_colour_is_said() {
    let layer = |c: &str, style: &str| {
        format!(
            r#"<layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="color" type="QString" value="{c}"/><Option name="style" type="QString" value="{style}"/></Option></layer>"#
        )
    };
    let page = |layers: &str| {
        let qgs = format!(
            r#"<qgis><Layouts><Layout name="P"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"><symbol type="fill" name="">{layers}</symbol></LayoutItem></PageCollection></Layout></Layouts></qgis>"#
        );
        let mut report = Report::default();
        let p = read(&qgs, &mut report);
        (
            p.layouts[0].layout.paper,
            said(&report, "pages whose fill has several layers, a pattern, an outline or is of another kind, drawn as a plain colour (1)"),
        )
    };
    assert_eq!(page(&layer("0,0,255,255", "no")), (None, false));
    assert_eq!(page(&layer("0,0,255,255", "solid")), (Some(Rgba::rgb(0, 0, 255)), false));
    assert_eq!(page(&layer("0,0,255,255", "dense3")), (Some(Rgba::rgb(0, 0, 255)), true));
    assert_eq!(page(&(layer("0,0,255,255", "solid") + &layer("255,0,0,255", "solid"))), (Some(Rgba::rgb(0, 0, 255)), true));
    let outlined = layer("0,0,255,255", "solid")
        .replace("</Option></layer>", r#"<Option name="outline_style" type="QString" value="solid"/></Option></layer>"#);
    assert_eq!(page(&outlined), (Some(Rgba::rgb(0, 0, 255)), true));
    let gradient = layer("0,0,255,255", "solid").replace(r#"class="SimpleFill""#, r#"class="GradientFill""#);
    assert_eq!(page(&gradient), (Some(Rgba::rgb(0, 0, 255)), true));
}

/// An item id another item of the layout has is numbered and counted, whatever its kind or case;
/// items without an id are numbered without a note.
#[test]
fn a_repeated_item_id_is_numbered_and_said() {
    let label = |id: &str| format!(r#"<LayoutItem type="65641" {id} labelText="x" position="1,1,mm" size="50,10,mm"/>"#);
    let qgs = |items: &str| {
        format!(
            r#"<qgis><Layouts><Layout name="L"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="210,297,mm"/></PageCollection>{items}</Layout></Layouts></qgis>"#
        )
    };
    let shape = r#"<LayoutItem type="65643" id="a" shapeType="1" position="1,30,mm" size="20,10,mm"/>"#;
    let mut report = Report::default();
    let p = read(&qgs(&format!(r#"{}{shape}{}"#, label(r#"id="A""#), label(r#"id="B""#))), &mut report);
    let names: Vec<&str> = p.layouts[0].layout.elements.iter().map(|e| e.name.as_str()).collect();
    // Read bottom up, so the one higher in the file is numbered.
    assert_eq!(names, ["B", "a", "A 2"]);
    assert!(said(&report, "items whose id another element's name had, numbered (1)"), "{:?}", report.notes);

    let mut report = Report::default();
    read(&qgs(&format!("{}{}", label(""), label(""))), &mut report);
    assert!(!said(&report, "numbered"), "{:?}", report.notes);
}
