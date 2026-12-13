//! A QGIS layout's attribute tables (piece 12c of #882), written in the shapes QGIS 4.4 writes
//! them: the layer they list, their columns, sort, rows, header and text, and what a RustGIS
//! table draws otherwise.

use super::*;
use crate::layout::ElementKind;

fn read(text: &str, report: &mut Report) -> Project {
    super::read_project(text, "/data/proj", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), report).unwrap()
}

fn said(report: &Report, part: &str) -> bool {
    report.notes.iter().any(|n| n.text.contains(part))
}

/// The layout notes (not the layers' own).
fn layout_notes(report: &Report) -> Vec<&str> {
    report.notes.iter().map(|n| n.text.as_str()).filter(|t| t.contains("print layouts'")).collect()
}

/// A project of two memory layers (Places; Roads, or a second Places when `twice`), a page with
/// a map `{m}` and `items`, and a second page without a map holding `second`.
fn project_with(twice: bool, items: &str, second: &str) -> String {
    let layer = |id: &str, name: &str, geom: &str| {
        format!(
            r#"<maplayer type="vector" geometry="{geom}"><id>{id}</id><layername>{name}</layername><datasource>{geom}?crs=EPSG:2056&amp;field=name:string&amp;field=value:integer</datasource><provider>memory</provider></maplayer>"#
        )
    };
    let other = if twice { "Places" } else { "Roads" };
    format!(
        r#"<qgis version="4.4.0"><title>T</title><projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs>
        <layer-tree-group><layer-tree-layer id="places_1" name="Places" checked="Qt::Checked"/><layer-tree-layer id="roads_1" name="{other}" checked="Qt::Checked"/></layer-tree-group>
        <projectlayers>{}{}</projectlayers>
        <Layouts><Layout name="L"><PageCollection><LayoutItem type="65638" position="0,0,mm" size="297,210,mm"/><LayoutItem type="65638" position="0,220,mm" size="297,210,mm"/></PageCollection>
        <LayoutItem type="65639" uuid="{{m}}" position="10,10,mm" size="150,100,mm"><Extent xmin="2696300" ymin="1261200" xmax="2698000" ymax="1262475"/></LayoutItem>
        {items}{second}</Layout></Layouts></qgis>"#,
        layer("places_1", "Places", "Point"),
        layer("roads_1", other, "LineString"),
    )
}

fn project(items: &str) -> String {
    project_with(false, items, "")
}

/// `defaults` (`k="v"` pairs) with those of `changes` replacing them, in order, as attributes.
fn merged(defaults: &str, changes: &str) -> String {
    let pairs = |t: &str| -> Vec<(String, String)> {
        t.split('"')
            .collect::<Vec<_>>()
            .chunks(2)
            .filter_map(|c| match c {
                [k, v] => Some((k.trim().trim_end_matches('=').to_string(), v.to_string())),
                _ => None,
            })
            .filter(|(k, _)| !k.is_empty())
            .collect()
    };
    let mut out = pairs(defaults);
    for (k, v) in pairs(changes) {
        match out.iter_mut().find(|(o, _)| *o == k) {
            Some(o) => o.1 = v,
            None => out.push((k, v)),
        }
    }
    out.iter().map(|(k, v)| format!(r#"{k}="{v}""#)).collect::<Vec<_>>().join(" ")
}

/// Text as QGIS writes it by default (10 pt, black, in its default font), `attrs` changed.
fn text(attrs: &str) -> String {
    let defaults = r#"fontFamily="Sans Serif" fontSize="10" fontSizeUnit="Point" fontWeight="400" textColor="0,0,0,255" textOpacity="1""#;
    format!("<text-style {}/>", merged(defaults, attrs))
}

/// A column of `attribute`, headed by `heading`, with QGIS's defaults, `attrs` changed.
fn column(attribute: &str, heading: &str, attrs: &str) -> String {
    let defaults =
        format!(r#"attribute="{attribute}" heading="{heading}" hAlignment="1" vAlignment="128" sortByRank="0" sortOrder="0" width="0""#);
    format!(r#"<column {}><backgroundColor alpha="0" red="0" green="0" blue="0"/></column>"#, merged(&defaults, attrs))
}

/// QGIS's defaults for an attribute table, as it writes them, its grid switched off (RustGIS's
/// table bands its rows instead).
const DEFAULTS: &[(&str, &str)] = &[
    ("backgroundColor", "255,255,255,255"),
    ("cellMargin", "1"),
    ("emptyTableMessage", ""),
    ("emptyTableMode", "0"),
    ("featureFilter", ""),
    ("filterFeatures", "false"),
    ("filterToAtlasIntersection", "0"),
    ("gridColor", "0,0,0,255"),
    ("gridStrokeWidth", "0.5"),
    ("headerHAlignment", "0"),
    ("headerMode", "0"),
    ("horizontalGrid", "1"),
    ("maxFeatures", "30"),
    ("resizeMode", "0"),
    ("showEmptyRows", "0"),
    ("showGrid", "0"),
    ("showOnlyVisibleFeatures", "0"),
    ("showUniqueRowsOnly", "0"),
    ("source", "0"),
    ("useConditionalStyling", "0"),
    ("vectorLayer", "places_1"),
    ("verticalGrid", "1"),
    ("wrapBehavior", "0"),
    ("wrapString", ""),
];

/// An attribute table `{t}` (QGIS's defaults, `changes` replacing them) with `children`, and its
/// frames at `frames` (each a position, 80 × 40 mm), the first frame first.
fn table(changes: &[(&str, &str)], children: &str, frames: &[&str]) -> String {
    let attrs: Vec<String> = DEFAULTS
        .iter()
        .map(|(k, v)| {
            let v = changes.iter().find(|(c, _)| c == k).map_or(*v, |(_, v)| *v);
            format!(r#"{k}="{v}""#)
        })
        .collect();
    let children_frames: String = (0..frames.len()).map(|i| format!(r#"<childFrame uuid="{{f{i}}}"/>"#)).collect();
    let items: String = frames
        .iter()
        .enumerate()
        .map(|(i, at)| format!(r#"<LayoutItem type="65647" uuid="{{f{i}}}" multiFrame="{{t}}" position="{at},mm" size="80,40,mm"/>"#))
        .collect();
    format!(r#"<LayoutMultiFrame type="65649" uuid="{{t}}" {}>{children_frames}{children}</LayoutMultiFrame>{items}"#, attrs.join(" "))
}

/// Columns name and value, QGIS's default text for its header and cells, and `more`.
fn plain_children(more: &str) -> String {
    format!(
        "<headerTextFormat>{}</headerTextFormat><contentTextFormat>{}</contentTextFormat><displayColumns>{}{}</displayColumns><sortColumns/>{more}",
        text(""),
        text(""),
        column("name", "name", ""),
        column("value", "value", "")
    )
}

/// The first layout's tables, and its first frame.
fn tables(p: &Project) -> (Vec<&crate::layout::Element>, Option<u32>) {
    let l = &p.layouts[0].layout;
    (l.elements.iter().filter(|e| matches!(e.kind, ElementKind::Table { .. })).collect(), l.first_frame())
}

/// A table as QGIS draws one by default comes in listing its layer's columns, linked to its page's
/// map, with nothing said.
#[test]
fn a_table_comes_in_listing_its_layer() {
    let mut report = Report::default();
    let p = read(&project(&table(&[], &plain_children(""), &["170,10"])), &mut report);
    let (found, frame) = tables(&p);
    let [e] = found.as_slice() else { panic!("one table: {found:?}") };
    let ElementKind::Table { frame: f, layer, rows, color, fields, text_size, header, sort, descending, selected_only, .. } = &e.kind
    else {
        panic!("a table")
    };
    assert_eq!(Some(*f), frame);
    assert_eq!(layer, "Places");
    assert_eq!(*rows, 30);
    assert_eq!(*color, Some(Rgba::rgb(0, 0, 0)));
    assert_eq!(fields, &["name", "value"]);
    assert_eq!(*text_size, 10.0);
    assert!(*header);
    assert_eq!(*sort, None);
    assert!(!descending);
    assert!(!selected_only);
    assert_eq!((e.x, e.y, e.w, e.h), (170.0, 10.0, 80.0, 40.0));
    assert!(layout_notes(&report).is_empty(), "{:?}", layout_notes(&report));
}

/// A column comes in as written (the engine finds its field, in quotes or not); one headed in
/// words of its own is headed by its field,
/// said; an expression is kept for the engine to leave out once it knows the layer's fields.
#[test]
fn columns_come_in_as_their_fields() {
    let mut report = Report::default();
    let children = format!(
        "<contentTextFormat>{}</contentTextFormat><displayColumns>{}{}{}</displayColumns>",
        text(""),
        column("&quot;name&quot;", "", ""),
        column("value", "Amount", ""),
        column("&quot;value&quot; * 2", "Twice", "")
    );
    let p = read(&project(&table(&[], &children, &["170,10"])), &mut report);
    let (found, _) = tables(&p);
    let ElementKind::Table { fields, .. } = &found[0].kind else { panic!("a table") };
    // As written, the engine finding each field.
    assert_eq!(fields, &["\"name\"", "value", "\"value\" * 2"]);
    assert!(said(&report, "columns headed in words of their own, headed by their fields' names (2)"), "{:?}", layout_notes(&report));
}

/// A heading QGIS 3.16 leaves empty, or the field's own name, is no heading of its own.
#[test]
fn a_heading_of_the_field_is_not_said() {
    let mut report = Report::default();
    let children = format!("<displayColumns>{}{}</displayColumns>", column("name", "", ""), column("&quot;value&quot;", "value", ""));
    read(&project(&table(&[], &children, &["170,10"])), &mut report);
    assert!(!said(&report, "headed in words"), "{:?}", layout_notes(&report));
}

/// A table sorted by several columns is sorted by the first, its order kept; one before QGIS 3.16
/// ranks its columns instead.
#[test]
fn a_table_is_sorted_by_its_first_sort_column() {
    let mut report = Report::default();
    let sorts = format!(r#"<sortColumns>{}{}</sortColumns>"#, column("value", "", r#"sortOrder="1""#), column("name", "", ""));
    let p = read(&project(&table(&[], &plain_children("").replace("<sortColumns/>", &sorts), &["170,10"])), &mut report);
    let ElementKind::Table { sort, descending, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert_eq!((sort.as_deref(), *descending), (Some("value"), true));
    assert!(said(&report, "attribute tables sorted by several columns, by the first alone (1)"));

    // Ranked: `name` second, `value` first, ascending; one column ranked says nothing.
    let mut report = Report::default();
    let children = format!(
        "<displayColumns>{}{}</displayColumns>",
        column("name", "name", r#"sortByRank="2" sortOrder="1""#),
        column("value", "value", r#"sortByRank="1""#)
    );
    let p = read(&project(&table(&[], &children, &["170,10"])), &mut report);
    let ElementKind::Table { sort, descending, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert_eq!((sort.as_deref(), *descending), (Some("value"), false));
    assert!(said(&report, "sorted by several columns"));
    let mut report = Report::default();
    let children = format!(
        "<displayColumns>{}{}</displayColumns>",
        column("name", "name", r#"sortByRank="1" sortOrder="1""#),
        column("value", "", "")
    );
    let p = read(&project(&table(&[], &children, &["170,10"])), &mut report);
    let ElementKind::Table { sort, descending, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert_eq!((sort.as_deref(), *descending), (Some("name"), true));
    assert!(!said(&report, "sorted by several columns"));
}

/// Its most rows within RustGIS's, those past 500 said as left out and none as one; its header
/// off when QGIS shows none.
#[test]
fn rows_and_header() {
    for (max, rows, past, raised) in [
        ("30", 30, false, false),
        ("500", 500, false, false),
        ("1000", 500, true, false),
        ("0", 1, false, true),
        ("12.7", 12, false, false),
    ] {
        let mut report = Report::default();
        let p = read(&project(&table(&[("maxFeatures", max), ("headerMode", "2")], &plain_children(""), &["170,10"])), &mut report);
        let ElementKind::Table { rows: r, header, .. } = &tables(&p).0[0].kind else { panic!("a table") };
        assert_eq!((*r, *header), (rows, false), "{max}");
        assert_eq!(said(&report, "attribute tables' rows past the 500 RustGIS's table lists (1)"), past, "{max}");
        let one = report.notes.iter().find(|n| n.text.contains("attribute tables showing no row, showing one (1)"));
        assert_eq!(one.is_some(), raised, "{max}");
        // Showing more than asked isn't a loss.
        assert!(one.is_none_or(|n| n.loss.is_none()), "{max}");
    }
    // On every frame is the same on its one frame.
    let p = read(&project(&table(&[("headerMode", "1")], &plain_children(""), &["170,10"])), &mut Report::default());
    let ElementKind::Table { header, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert!(*header);
}

/// Its cells' text size (in its unit) and colour, faded by its opacity; a size outside RustGIS's
/// at the nearest, a face or font of its own and a header unlike its cells said.
#[test]
fn text_size_and_colour() {
    let read_with = |content: &str, header: &str| {
        let mut report = Report::default();
        let children = format!(
            "<headerTextFormat>{}</headerTextFormat><contentTextFormat>{}</contentTextFormat><displayColumns>{}</displayColumns>",
            text(header),
            text(content),
            column("name", "name", "")
        );
        let p = read(&project(&table(&[], &children, &["170,10"])), &mut report);
        let ElementKind::Table { text_size, color, .. } = tables(&p).0[0].kind.clone() else { panic!("a table") };
        (text_size, color, report)
    };
    let (size, color, report) = read_with(r#"fontSize="2" fontSizeUnit="MM" textColor="200,0,0,255" textOpacity="0.5""#, "");
    assert!((size - 2.0 * 72.0 / 25.4).abs() < 1e-9);
    assert_eq!(color, Some(Rgba::new(200, 0, 0, 128)));
    // The header in its own size and colour, said.
    assert!(
        said(&report, "attribute tables' text bold, italic, buffered or in a font of its own, or headers"),
        "{:?}",
        layout_notes(&report)
    );
    let (size, _, report) = read_with(r#"fontSize="2" textColor="200,0,0,255""#, r#"fontSize="2" textColor="200,0,0,255""#);
    assert_eq!(size, 4.0);
    assert!(said(&report, "attribute tables' text sizes outside 4 to 100 pt, drawn at the nearest (1)"));
    assert!(!said(&report, "attribute tables' text bold"), "{:?}", layout_notes(&report));
    let (_, _, report) = read_with(r#"fontWeight="700" textColor="200,0,0,255""#, r#"fontWeight="700" textColor="200,0,0,255""#);
    assert!(said(&report, "attribute tables' text bold"));
    let (_, _, report) = read_with(r#"fontFamily="Garamond" textColor="200,0,0,255""#, r#"fontFamily="Garamond" textColor="200,0,0,255""#);
    assert!(said(&report, "attribute tables' text bold"));
}

/// What a RustGIS table draws otherwise, each said once a table, and not at QGIS's defaults.
#[test]
fn what_a_table_draws_otherwise_is_said() {
    let cases: &[(&[(&str, &str)], &str)] = &[
        (&[("showGrid", "1")], "attribute tables' grid lines, drawn as RustGIS's banded rows (1)"),
        (&[("showGrid", "1"), ("verticalGrid", "0")], "attribute tables' grid lines, drawn as RustGIS's banded rows (1)"),
        (&[("showGrid", "1"), ("horizontalGrid", "0")], "attribute tables' grid lines, drawn as RustGIS's banded rows (1)"),
        (&[("backgroundColor", "250,240,200,255")], "attribute tables' background colours and cell styles"),
        (&[("useConditionalStyling", "1")], "attribute tables' background colours and cell styles"),
        (&[("cellMargin", "2")], "attribute tables' column widths, alignment, margins"),
        (&[("headerHAlignment", "1")], "attribute tables' column widths, alignment, margins"),
        (&[("wrapString", ",")], "attribute tables' column widths, alignment, margins"),
        (&[("emptyTableMode", "2")], "attribute tables' column widths, alignment, margins"),
        (&[("showEmptyRows", "1")], "attribute tables' column widths, alignment, margins"),
        (&[("filterFeatures", "true"), ("featureFilter", "&quot;value&quot; &gt; 1")], "attribute tables filtered by an expression"),
        (&[("showOnlyVisibleFeatures", "1")], "attribute tables filtered by an expression"),
        (&[("filterToAtlasIntersection", "1")], "attribute tables filtered by an expression"),
        (&[("showUniqueRowsOnly", "1")], "attribute tables filtered by an expression"),
        (&[("resizeMode", "1")], "attribute tables adding frames as their rows need them"),
    ];
    for (changes, note) in cases {
        let mut report = Report::default();
        let p = read(&project(&table(changes, &plain_children(""), &["170,10"])), &mut report);
        assert_eq!(tables(&p).0.len(), 1, "{changes:?}");
        assert!(said(&report, note), "{changes:?}: {:?}", layout_notes(&report));
        assert_eq!(layout_notes(&report).len(), 1, "{changes:?}: {:?}", layout_notes(&report));
    }
    // Grid lines switched off both ways say nothing.
    let mut report = Report::default();
    read(
        &project(&table(&[("showGrid", "1"), ("verticalGrid", "0"), ("horizontalGrid", "0")], &plain_children(""), &["170,10"])),
        &mut report,
    );
    assert!(layout_notes(&report).is_empty(), "{:?}", layout_notes(&report));
    // A filter switched on with no expression filters nothing.
    let mut report = Report::default();
    read(&project(&table(&[("filterFeatures", "true")], &plain_children(""), &["170,10"])), &mut report);
    assert!(layout_notes(&report).is_empty(), "{:?}", layout_notes(&report));
    // A column's own width or alignment.
    let mut report = Report::default();
    let children = format!("<displayColumns>{}</displayColumns>", column("name", "name", r#"width="30""#));
    read(&project(&table(&[], &children, &["170,10"])), &mut report);
    assert!(said(&report, "attribute tables' column widths"), "{:?}", layout_notes(&report));
    let mut report = Report::default();
    let children = format!("<displayColumns>{}</displayColumns>", column("name", "name", r#"hAlignment="4""#));
    read(&project(&table(&[], &children, &["170,10"])), &mut report);
    assert!(said(&report, "attribute tables' column widths"), "{:?}", layout_notes(&report));
}

/// Only a table's first frame comes in, wherever its frames are drawn: the others are said.
#[test]
fn a_tables_first_frame_comes_in() {
    let mut report = Report::default();
    // The second frame listed first among the items, the first drawn above it.
    let t = table(&[], &plain_children(""), &["170,10", "170,60"]);
    let (multi, frames) = t.split_at(t.find("<LayoutItem").unwrap());
    let (first, second) = frames.split_at(frames.find("/>").unwrap() + 2);
    let p = read(&project(&format!("{multi}{second}{first}")), &mut report);
    let (found, _) = tables(&p);
    let [e] = found.as_slice() else { panic!("one table: {found:?}") };
    assert_eq!((e.x, e.y), (170.0, 10.0));
    assert!(said(&report, "attribute tables' frames past their first, their rows left out (1)"), "{:?}", layout_notes(&report));
}

/// A table RustGIS can't list is left out, said: on a page without a map, of the atlas's feature
/// or a relation's children, of a layer that didn't come in, or showing no column.
#[test]
fn a_table_that_cant_be_listed_is_left_out() {
    let cases: Vec<(String, &str)> = vec![
        (project_with(false, "", &table(&[], &plain_children(""), &["170,230"])), "attribute tables on a page without a map"),
        (
            project(&table(&[("source", "1")], &plain_children(""), &["170,10"])),
            "attribute tables of the atlas's feature or of a relation's children (1)",
        ),
        (
            project(&table(&[("source", "2")], &plain_children(""), &["170,10"])),
            "attribute tables of the atlas's feature or of a relation's children (1)",
        ),
        (
            project(&table(&[("vectorLayer", "gone_1")], &plain_children(""), &["170,10"])),
            "attribute tables of a layer that didn't come in (1)",
        ),
        (project(&table(&[], "<displayColumns/>", &["170,10"])), "attribute tables showing no column (1)"),
        (project(&table(&[], "", &["170,10"])), "attribute tables showing no column (1)"),
    ];
    for (text, note) in cases {
        let mut report = Report::default();
        let p = read(&text, &mut report);
        assert!(p.layouts.iter().all(|l| l.layout.elements.iter().all(|e| !matches!(e.kind, ElementKind::Table { .. }))), "{note}");
        assert!(said(&report, note), "{note}: {:?}", layout_notes(&report));
        assert_eq!(layout_notes(&report).len(), 1, "{note}: {:?}", layout_notes(&report));
    }
}

/// A table of one of two layers of a name lists the first, said.
#[test]
fn a_table_of_one_of_two_layers_of_a_name_is_said() {
    let mut report = Report::default();
    let p = read(&project_with(true, &table(&[("vectorLayer", "roads_1")], &plain_children(""), &["170,10"]), ""), &mut report);
    let ElementKind::Table { layer, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert_eq!(layer, "Places");
    assert!(said(&report, "attribute tables of one of two layers of a name, listing the first (1)"));
}

/// HTML frames are still left out, said, beside a table that comes in.
#[test]
fn html_frames_are_still_said() {
    let mut report = Report::default();
    let html = r#"<LayoutMultiFrame type="65648" uuid="{h}"><childFrame uuid="{hf}"/></LayoutMultiFrame><LayoutItem type="65647" uuid="{hf}" multiFrame="{h}" position="20,150,mm" size="50,30,mm"/>"#;
    let p = read(&project(&format!("{}{html}", table(&[], &plain_children(""), &["170,10"]))), &mut report);
    assert_eq!(tables(&p).0.len(), 1);
    assert!(said(&report, "its print layouts' HTML frames (1)"), "{:?}", layout_notes(&report));
    assert!(!said(&report, "attribute tables"), "{:?}", layout_notes(&report));
}

/// A hostile table: columns past what's read, a column of no name or one longer than any field's
/// name, rows not a number: within bounds, said.
#[test]
fn a_hostile_table_is_held_within_bounds() {
    let mut report = Report::default();
    let many: String = (0..super::layout::table_columns_read() + 5).map(|i| column(&format!("f{i}"), "", "")).collect();
    let long = column(&"x".repeat(5000), "", "");
    let children = format!("<displayColumns>{many}{}{long}</displayColumns>", column("", "", ""));
    let p = read(&project(&table(&[("maxFeatures", "lots"), ("headerMode", "x")], &children, &["170,10"])), &mut report);
    let ElementKind::Table { fields, rows, header, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert_eq!(fields.len(), super::layout::table_columns_read());
    assert_eq!((*rows, *header), (30, true));
    assert!(
        said(&report, "attribute tables' columns past the first 1000, naming nothing, or longer than a field's name (7)"),
        "{:?}",
        layout_notes(&report)
    );
}

/// A turned table comes in turned, with nothing said.
#[test]
fn a_turned_table_keeps_its_turn() {
    for (turn, kept) in [("0", 0.0), ("360", 0.0), ("90", 90.0)] {
        let mut report = Report::default();
        let t = table(&[], &plain_children(""), &["170,10"])
            .replace(r#"multiFrame="{t}""#, &format!(r#"multiFrame="{{t}}" itemRotation="{turn}""#));
        let p = read(&project(&t), &mut report);
        let found = tables(&p).0;
        assert_eq!(found.len(), 1);
        assert!((found[0].rotation() - kept).abs() < 1e-9, "{turn}: {}", found[0].rotation());
        assert!(!said(&report, "upright"), "{turn}: {:?}", layout_notes(&report));
    }
}

/// A table with no text format RustGIS reads is drawn at QGIS's default, said.
#[test]
fn a_table_of_no_text_format_is_said() {
    let mut report = Report::default();
    let children = format!("<displayColumns>{}</displayColumns>", column("name", "name", ""));
    let p = read(&project(&table(&[], &children, &["170,10"])), &mut report);
    let ElementKind::Table { text_size, color, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert_eq!((*text_size, *color), (10.0, Some(Rgba::rgb(0, 0, 0))));
    assert!(said(&report, "attribute tables whose text format doesn't read, drawn at 10 pt in black (1)"), "{:?}", layout_notes(&report));
}

/// A header's size written otherwise but the same says nothing; a header in italics or a font of
/// its own is said.
#[test]
fn a_headers_own_style_is_said() {
    let with_header = |header: &str| {
        let mut report = Report::default();
        let children = format!(
            "<headerTextFormat>{}</headerTextFormat><contentTextFormat>{}</contentTextFormat><displayColumns>{}</displayColumns>",
            text(header),
            text(""),
            column("name", "name", "")
        );
        read(&project(&table(&[], &children, &["170,10"])), &mut report);
        said(&report, "attribute tables' text bold")
    };
    assert!(!with_header(r#"fontSize="10.0" textColor="0,0,0""#));
    assert!(with_header(r#"fontItalic="1" namedStyle="Italic""#));
    assert!(with_header(r#"fontFamily="Garamond""#));
}

/// Cell styles switched on are said; written but switched off, not.
#[test]
fn cell_styles_are_said() {
    for (enabled, noted) in [("0", false), ("1", true)] {
        let mut report = Report::default();
        let styles = format!(r#"<cellStyles><oddColumns cellBackgroundColor="255,0,0,255" enabled="{enabled}"/></cellStyles>"#);
        read(&project(&table(&[], &plain_children(&styles), &["170,10"])), &mut report);
        assert_eq!(said(&report, "attribute tables' background colours and cell styles (1)"), noted, "{enabled}");
    }
}

/// A frame item repeated (of the table's first frame, or of one naming no child frame) brings its
/// table in once, the rest said as its other frames.
#[test]
fn a_repeated_frame_brings_its_table_in_once() {
    let t = table(&[], &plain_children(""), &["170,10"]);
    let frame = &t[t.find("<LayoutItem").unwrap()..];
    for text in [format!("{t}{frame}{frame}"), format!("{}{frame}{frame}", t.replace(r#"<childFrame uuid="{f0}"/>"#, ""))] {
        let mut report = Report::default();
        let p = read(&project(&text), &mut report);
        assert_eq!(tables(&p).0.len(), 1);
        assert!(said(&report, "attribute tables' frames past their first, their rows left out (2)"), "{:?}", layout_notes(&report));
    }
    // A table left out (of a layer that didn't come in) says nothing of its frames.
    let mut report = Report::default();
    read(&project(&table(&[("vectorLayer", "gone_1")], &plain_children(""), &["170,10", "170,60"])), &mut report);
    assert!(!said(&report, "frames past their first"), "{:?}", layout_notes(&report));
}

/// Past the columns an import's tables keep, a table is left out, said.
#[test]
fn tables_past_the_columns_kept_are_left_out() {
    let per = super::layout::table_columns_read();
    let n = super::layout::table_fields_kept_read() / per + 1;
    let columns: String = (0..per).map(|_| r#"<column attribute="name"/>"#).collect();
    let children = format!("<displayColumns>{columns}</displayColumns>");
    let items: String = (0..n)
        .map(|i| table(&[], &children, &["170,10"]).replace("{t}", &format!("{{t{i}}}")).replace("{f0}", &format!("{{f{i}}}")))
        .collect();
    let mut report = Report::default();
    let p = read(&project(&items), &mut report);
    assert_eq!(tables(&p).0.len(), n - 1);
    assert!(said(&report, "attribute tables past the 100000 columns an import's tables keep (1)"), "{:?}", layout_notes(&report));
}

/// A bold header over cells of no text format read is said with the format.
#[test]
fn a_bold_header_over_no_cell_format_is_said() {
    let mut report = Report::default();
    let children = format!(
        "<headerTextFormat>{}</headerTextFormat><displayColumns>{}</displayColumns>",
        text(r#"fontWeight="700""#),
        column("name", "name", "")
    );
    read(&project(&table(&[], &children, &["170,10"])), &mut report);
    assert!(said(&report, "attribute tables' text bold"), "{:?}", layout_notes(&report));
    assert!(said(&report, "whose text format doesn't read"), "{:?}", layout_notes(&report));
}

/// A frame naming no multi-frame, shown by a table of no id, still brings it in once.
#[test]
fn a_frame_naming_no_multi_frame_is_read_as_its_table() {
    let t = table(&[], &plain_children(""), &["170,10"]).replace("{t}", "").replace(r#" multiFrame="""#, "");
    let mut report = Report::default();
    let p = read(&project(&t), &mut report);
    assert_eq!(tables(&p).0.len(), 1, "{:?}", layout_notes(&report));
}

/// A sort column naming nothing is left out, said, and with it the table's sort when it is the
/// first: the table isn't sorted by the one after it. Several sorted by the first are said.
#[test]
fn a_sort_column_naming_nothing_is_said() {
    let sorted = |first: &str, second: &str| {
        let mut report = Report::default();
        let sorts = format!(r#"<sortColumns>{}{}</sortColumns>"#, column(first, "", ""), column(second, "", ""));
        let p = read(&project(&table(&[], &plain_children("").replace("<sortColumns/>", &sorts), &["170,10"])), &mut report);
        let ElementKind::Table { sort, .. } = &tables(&p).0[0].kind else { panic!("a table") };
        (sort.clone(), report)
    };
    let (sort, report) = sorted("", "value");
    assert_eq!(sort, None);
    assert!(said(&report, "naming nothing, or longer than a field's name (1)"), "{:?}", layout_notes(&report));
    assert!(!said(&report, "sorted by several columns"), "{:?}", layout_notes(&report));
    let (sort, report) = sorted("value", "");
    assert_eq!(sort.as_deref(), Some("value"));
    assert!(said(&report, "naming nothing, or longer than a field's name (1)"), "{:?}", layout_notes(&report));
    assert!(said(&report, "sorted by several columns, by the first alone (1)"), "{:?}", layout_notes(&report));
    // Two usable: several said, nothing left out.
    let (_, report) = sorted("value", "name");
    assert!(!said(&report, "naming nothing"), "{:?}", layout_notes(&report));
}

/// A table's columns that name nothing don't count against the columns all tables keep: only
/// those it keeps do.
#[test]
fn only_the_columns_kept_count_against_the_budget() {
    let mut report = Report::default();
    let children =
        format!("<displayColumns>{}{}{}</displayColumns>", column("name", "name", ""), column("", "", ""), column("value", "value", ""));
    let p = read(&project(&table(&[], &children, &["170,10"])), &mut report);
    let ElementKind::Table { fields, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert_eq!(fields, &["name", "value"]);
    // A table of nothing but such columns is left out without using any.
    let per = super::layout::table_columns_read();
    let n = super::layout::table_fields_kept_read() / per + 1;
    let empty: String = (0..per).map(|_| r#"<column attribute=""/>"#).collect();
    let mut items: String = (0..n)
        .map(|i| {
            table(&[], &format!("<displayColumns>{empty}</displayColumns>"), &["170,10"])
                .replace("{t}", &format!("{{t{i}}}"))
                .replace("{f0}", &format!("{{f{i}}}"))
        })
        .collect();
    items.push_str(&table(&[], &plain_children(""), &["170,10"]).replace("{t}", "{kept}").replace("{f0}", "{kept_frame}"));
    let mut report = Report::default();
    let p = read(&project(&items), &mut report);
    assert_eq!(tables(&p).0.len(), 1, "{:?}", layout_notes(&report));
    assert!(!said(&report, "columns an import's tables keep"), "{:?}", layout_notes(&report));
}

/// A header and cells of one colour but not one opacity are said as of a colour of its own; of
/// one opacity, not.
#[test]
fn a_headers_opacity_is_compared() {
    let with = |header: &str, cells: &str| {
        let mut report = Report::default();
        let children = format!(
            "<headerTextFormat>{}</headerTextFormat><contentTextFormat>{}</contentTextFormat><displayColumns>{}</displayColumns>",
            text(header),
            text(cells),
            column("name", "name", "")
        );
        read(&project(&table(&[], &children, &["170,10"])), &mut report);
        said(&report, "attribute tables' text bold")
    };
    assert!(with(r#"textOpacity="1""#, r#"textOpacity="0.5""#));
    assert!(!with(r#"textOpacity="0.5""#, r#"textOpacity="0.5""#));
}

/// A column's own background is said; transparent, as QGIS writes it by default, not.
#[test]
fn a_columns_own_background_is_said() {
    for (alpha, noted) in [("0", false), ("255", true)] {
        let mut report = Report::default();
        let c = column("name", "name", "").replace(r#"alpha="0" red="0""#, &format!(r#"alpha="{alpha}" red="255""#));
        read(&project(&table(&[], &format!("<displayColumns>{c}</displayColumns>"), &["170,10"])), &mut report);
        assert_eq!(said(&report, "attribute tables' background colours and cell styles (1)"), noted, "{alpha}");
    }
}

/// A table records the project's layer it lists, by its index, for the engine to list it as it
/// came in; its losses are said with their codes.
#[test]
fn a_table_records_its_layer_and_codes_its_losses() {
    let mut report = Report::default();
    let p = read(&project(&table(&[("vectorLayer", "roads_1")], &plain_children(""), &["170,10", "170,60"])), &mut report);
    let element = tables(&p).0[0].id;
    let recorded = &p.layouts[0].tables;
    assert_eq!(recorded.len(), 1);
    assert_eq!(recorded[0].element, element);
    assert_eq!(p.layers[recorded[0].layer].id, "roads_1");
    let frames = report.notes.iter().find(|n| n.text.contains("frames past their first")).expect("its frames said");
    assert_eq!(frames.loss, Some(rustgis_data::loss::LossCode::DroppedFeature));
    // A column naming nothing: a dropped column.
    let mut report = Report::default();
    let children = format!("<displayColumns>{}{}</displayColumns>", column("name", "name", ""), column("", "", ""));
    read(&project(&table(&[], &children, &["170,10"])), &mut report);
    let columns = report.notes.iter().find(|n| n.text.contains("naming nothing")).expect("the column said");
    assert_eq!(columns.loss, Some(rustgis_data::loss::LossCode::DroppedColumn));
}

/// Rows a table doesn't show, past RustGIS's most or in frames added as they need them, are said
/// with their code.
#[test]
fn rows_not_shown_are_said_with_their_code() {
    for (changes, part) in [
        (&[("maxFeatures", "900")][..], "rows past the 500 RustGIS's table lists"),
        (&[("resizeMode", "1")][..], "adding frames as their rows need them"),
    ] {
        let mut report = Report::default();
        read(&project(&table(changes, &plain_children(""), &["170,10"])), &mut report);
        let note = report.notes.iter().find(|n| n.text.contains(part)).expect(part);
        assert_eq!(note.loss, Some(rustgis_data::loss::LossCode::DroppedFeature), "{part}");
    }
}

/// A column naming a field with a quote in it, doubled in its quotes, headed by that field's
/// name, says nothing of its heading.
#[test]
fn a_quote_in_a_fields_name_is_read_doubled() {
    let mut report = Report::default();
    let children = format!("<displayColumns>{}</displayColumns>", column("&quot;a&quot;&quot;b&quot;", "a&quot;b", ""));
    let p = read(&project(&table(&[], &children, &["170,10"])), &mut report);
    let ElementKind::Table { fields, .. } = &tables(&p).0[0].kind else { panic!("a table") };
    assert_eq!(fields, &[r#""a""b""#]);
    assert!(!said(&report, "headed in words of their own"), "{:?}", layout_notes(&report));
}

/// A field in quotes, its quotes doubled within; an expression isn't one.
#[test]
fn a_quoted_name_is_read_with_its_doubled_quotes() {
    for (written, name) in [
        (r#""value""#, Some("value")),
        (r#""a""b""#, Some(r#"a"b"#)),
        (r#""""""#, Some(r#"""#)),
        (r#""value" * 2"#, None),
        (r#""a" || "b""#, None),
        (r#""""#, None),
        ("value", None),
    ] {
        assert_eq!(super::unquoted_field(written).as_deref(), name, "{written}");
    }
}
