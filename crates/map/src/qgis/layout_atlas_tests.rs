//! A QGIS layout's atlas as a map series (piece 12c of #882, second part), from the corpus's
//! project QGIS 4.4 wrote, and changed where a test needs a setting it doesn't have.

use super::*;
use crate::layout::ElementKind;

fn corpus() -> (String, String) {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    (std::fs::read_to_string(root.join("layout-atlas.qgs")).unwrap(), root.to_string_lossy().into_owned())
}

fn read(text: &str, report: &mut Report) -> Project {
    let (_, dir) = corpus();
    super::read_project(text, &dir, &mut |_, _| Err((super::IMAGE_UNOPENED, false)), report).unwrap()
}

/// The layout notes (not the layers' own).
fn layout_notes(report: &Report) -> Vec<&str> {
    report.notes.iter().map(|n| n.text.as_str()).filter(|t| t.contains("print layouts'")).collect()
}

/// The texts of a layout's labels, in order.
fn texts(l: &crate::layout::Layout) -> Vec<&str> {
    l.elements
        .iter()
        .filter_map(|e| match &e.kind {
            ElementKind::Text { text, .. } => Some(text.as_str()),
            _ => None,
        })
        .collect()
}

/// The map item following the atlas (the corpus's has `atlasDriven="1"` once, the overview "0").
const FOLLOWING: &str = r#"<AtlasMap atlasDriven="1" margin="0.25" scalingMode="2"/>"#;
const OVERVIEW: &str = r#"<AtlasMap atlasDriven="0" margin="0.10000000000000001" scalingMode="2"/>"#;

/// The corpus's atlas steps the map following it, its pages named by their "name", at its
/// margin as a series takes it; its label prints the series' page; nothing is said.
#[test]
fn an_atlas_becomes_its_maps_map_series() {
    let (text, _) = corpus();
    let mut report = Report::default();
    let p = read(&text, &mut report);
    assert_eq!(p.layouts.len(), 1);
    let pl = &p.layouts[0];
    let series = pl.series.as_ref().unwrap();
    assert_eq!((p.layers[series.layer].name.as_str(), series.name.as_str()), ("polygons", "\"name\""));
    // The map at 10 mm from the left, not the overview at 200 mm.
    let frame = pl.layout.element(series.frame).unwrap();
    assert!(matches!(frame.kind, ElementKind::MapFrame { .. }) && (frame.x - 10.0).abs() < 1e-9, "{frame:?}");
    // QGIS grows the feature's box by 25% across in all: a series pads each side by half of it.
    assert!((series.margin - 0.125).abs() < 1e-12, "{}", series.margin);
    assert_eq!(texts(&pl.layout), ["{pageName}, page {page} of {pages}"]);
    assert!(!layout_notes(&report).iter().any(|n| n.contains("atlas")), "{:?}", report.notes);
}

/// An atlas without a page name prints an empty one, as QGIS does; on its page, the layout's
/// page number is its own (1), not the series' page.
#[test]
fn an_unnamed_atlas_prints_no_name_and_the_layouts_own_page() {
    let (text, _) = corpus();
    let text = text
        .replace("pageNameExpression=\"&quot;name&quot;\"", "pageNameExpression=\"\"")
        .replace("[% @atlas_pagename %], page", "[% @atlas_pagename %]: [% @layout_page %]/[% @layout_numpages %], page");
    let mut report = Report::default();
    let p = read(&text, &mut report);
    assert_eq!(p.layouts[0].series.as_ref().unwrap().name, "");
    assert_eq!(texts(&p.layouts[0].layout), [": 1/1, page {page} of {pages}"]);
    assert!(!layout_notes(&report).iter().any(|n| n.contains("atlas")), "{:?}", report.notes);
}

/// What a map series has no place for is said, each once: a filter, a sort, the coverage layer
/// hidden, a file name pattern; a map at a fixed scale, at a margin past a series' most,
/// clipped to the feature, and a second map following it on its page (kept at its extent).
#[test]
fn an_atlas_settings_a_series_has_no_place_for_are_said() {
    let (text, _) = corpus();
    let text = text
        .replace(r#"filterFeatures="0""#, r#"filterFeatures="1" featureFilter="&quot;value&quot; &gt; 2""#)
        .replace(r#"sortFeatures="0""#, r#"sortFeatures="1" sortKey="&quot;name&quot;" sortAscending="0""#)
        .replace(r#"hideCoverage="0""#, r#"hideCoverage="1""#)
        .replace("filenamePattern=\"'output_'||@atlas_featurenumber\"", "filenamePattern=\"&quot;name&quot;\"")
        .replace(FOLLOWING, r#"<AtlasMap atlasDriven="1" margin="20" scalingMode="0"/>"#)
        .replace(OVERVIEW, r#"<AtlasMap atlasDriven="1" margin="0.1" scalingMode="2"/>"#)
        .replacen(r#"<atlasClippingSettings clippingType="1" enabled="0""#, r#"<atlasClippingSettings clippingType="1" enabled="1""#, 2);
    let mut report = Report::default();
    let p = read(&text, &mut report);
    // The map at 10 mm is first in QGIS's drawing order (the lower `zValue`): the series' frame.
    let pl = &p.layouts[0];
    let series = pl.series.as_ref().unwrap();
    assert!((pl.layout.element(series.frame).unwrap().x - 10.0).abs() < 1e-9);
    assert_eq!(series.margin, 5.0);
    let notes = layout_notes(&report);
    for part in [
        "atlases' filters, a map series' page for each of their layer's features (1)",
        "atlases' sort orders, a map series' pages in their layer's order (1)",
        "atlases hiding their coverage layer, shown (1)",
        "atlases' file name patterns, as a map series exports as one PDF (1)",
        "maps following an atlas at a fixed or predefined scale, zoomed to each feature with their margin (1)",
        "maps following an atlas with a margin a map series doesn't take (below 0% or over 1,000%), at the nearest it takes (1)",
        // Counted for the series' own map only: the other keeps its extent.
        "maps clipped to their atlas's feature, drawn whole (1)",
        "maps following an atlas past the first on their page, at their own extent (1)",
    ] {
        assert!(notes.iter().any(|n| n.ends_with(part)), "{part}: {notes:?}");
    }
}

/// An atlas a series can't be made of is left out, said: of a layer that isn't the project's,
/// or with no map following it; one switched off isn't read, and says nothing.
#[test]
fn an_atlas_left_out_is_said() {
    let (text, _) = corpus();
    let unknown = text.replacen("<Atlas coverageLayer=\"polygons_", "<Atlas coverageLayer=\"gone_", 1);
    let mut report = Report::default();
    let p = read(&unknown, &mut report);
    assert!(p.layouts[0].series.is_none());
    assert!(layout_notes(&report).contains(&"its print layouts' atlases whose coverage layer isn't one of the project's (1)"));
    // Its label prints the atlas's page as written: kept, said as expressions.
    assert_eq!(texts(&p.layouts[0].layout), ["[% @atlas_pagename %], page [% @atlas_featurenumber %] of [% @atlas_totalfeatures %]"]);
    assert!(
        report.notes.iter().any(|n| n.text.contains("label expressions with no RustGIS counterpart, kept as written (3)")),
        "{:?}",
        report.notes
    );
    let mapless = text.replace(FOLLOWING, r#"<AtlasMap atlasDriven="0" margin="0.25" scalingMode="2"/>"#);
    let mut report = Report::default();
    let p = read(&mapless, &mut report);
    assert!(p.layouts[0].series.is_none());
    assert!(layout_notes(&report).contains(&"its print layouts' atlases with no map item following them (1)"), "{:?}", report.notes);
    let off = text.replace(r#"enabled="1" filenamePattern"#, r#"enabled="0" filenamePattern"#);
    let mut report = Report::default();
    let p = read(&off, &mut report);
    assert!(p.layouts[0].series.is_none());
    assert!(!layout_notes(&report).iter().any(|n| n.contains("atlas")), "{:?}", report.notes);
}

/// On a second page without a map following the atlas, a label printing the atlas's page is kept
/// as written, said; the first page's prints the series'.
#[test]
fn an_atlas_page_printed_on_a_page_without_its_map_is_kept_and_said() {
    let (text, _) = corpus();
    let label = r#"<LayoutItem type="65641" labelText="[% @atlas_featurenumber %] on [% @layout_page %]" position="10,230,mm" size="100,10,mm" zValue="4" halign="1" valign="32"><text-style fontSize="12" fontSizeUnit="Point" fontWeight="400" textColor="0,0,0,255"/></LayoutItem>"#;
    let text = text
        .replacen("</PageCollection>", r#"<LayoutItem type="65638" position="0,220,mm" size="297,210,mm"/></PageCollection>"#, 1)
        .replacen("</Layout>", &format!("{label}</Layout>"), 1);
    let mut report = Report::default();
    let p = read(&text, &mut report);
    assert_eq!(p.layouts.len(), 2);
    assert!(p.layouts[0].series.is_some() && p.layouts[1].series.is_none());
    assert_eq!(texts(&p.layouts[0].layout), ["{pageName}, page {page} of {pages}"]);
    assert_eq!(texts(&p.layouts[1].layout), ["[% @atlas_featurenumber %] on 2"]);
    let notes = layout_notes(&report);
    assert!(
        notes.contains(&"its print layouts' texts printing an atlas's page on a page without a map following it, kept as written (1)"),
        "{notes:?}"
    );
    // Not counted again as an expression with no counterpart.
    assert!(!notes.iter().any(|n| n.contains("label expressions")), "{notes:?}");
}

/// QGIS's margin grows the feature's box in all; a series' pads each side by its own, and fits
/// what that gives edge to edge (#4496), so QGIS's no margin is a series' too.
#[test]
fn an_atlas_margin_is_a_series_margin() {
    let m = layout::atlas_margin(0.1);
    assert!((m.0 - 0.05).abs() < 1e-12 && !m.1, "{m:?}");
    let m = layout::atlas_margin(0.2);
    assert!((m.0 - 0.1).abs() < 1e-12 && !m.1, "{m:?}");
    assert_eq!(layout::atlas_margin(0.0), (0.0, false));
    assert_eq!(layout::atlas_margin(-0.2), (0.0, true));
    assert_eq!(layout::atlas_margin(100.0), (5.0, true));
}

/// A margin that doesn't read is QGIS's default, said with those a series doesn't take.
#[test]
fn an_atlas_margin_that_doesnt_read_is_said() {
    let (text, _) = corpus();
    let text = text.replace(FOLLOWING, r#"<AtlasMap atlasDriven="1" margin="nan" scalingMode="2"/>"#);
    let mut report = Report::default();
    let p = read(&text, &mut report);
    assert!((p.layouts[0].series.as_ref().unwrap().margin - 0.05).abs() < 1e-12);
    assert!(layout_notes(&report).iter().any(|n| n.contains("with a margin a map series doesn't take") && n.ends_with("(1)")));
}

/// An atlas over two pages, each with a map following it: a series a page, the first page's
/// marked as its atlas's first, where the engine counts it (it lands if any does).
#[test]
fn an_atlas_over_two_pages_marks_its_first() {
    let (text, _) = corpus();
    let map = text.split("<LayoutItem").find(|i| i.contains(r#"atlasDriven="1""#)).unwrap();
    let (map, _) = map.split_once("</LayoutItem>").unwrap();
    let second = format!("<LayoutItem{}</LayoutItem>", map.replace(r#"position="10,20,mm""#, r#"position="10,240,mm""#));
    let text = text
        .replacen("</PageCollection>", r#"<LayoutItem type="65638" position="0,220,mm" size="297,210,mm"/></PageCollection>"#, 1)
        .replacen("</Layout>", &format!("{second}</Layout>"), 1);
    let mut report = Report::default();
    let p = read(&text, &mut report);
    let first: Vec<bool> = p.layouts.iter().map(|l| l.series.as_ref().unwrap().first).collect();
    assert_eq!(first, [true, false]);
}

/// An atlas exporting a PDF for each feature is said, as a series exports one; QGIS's one PDF
/// (the corpus's, above) and a project of an older QGIS writing it as a `property` alike.
#[test]
fn an_atlas_exporting_a_pdf_a_feature_is_said() {
    let (text, _) = corpus();
    const SINGLE: &str = r#"<Option name="singleFile" type="bool" value="true"/>"#;
    assert!(text.contains(SINGLE));
    let note = "its print layouts' atlases exporting a PDF for each feature, as a map series exports one PDF of all (1)";
    for (with, said) in [
        (r#"<Option name="singleFile" type="bool" value="false"/>"#, true),
        (r#"<property key="singleFile" value="false"/>"#, true),
        (r#"<property key="singleFile" value="true"/>"#, false),
    ] {
        let mut report = Report::default();
        let p = read(&text.replace(SINGLE, with), &mut report);
        assert!(p.layouts[0].series.is_some());
        assert_eq!(layout_notes(&report).contains(&note), said, "{with}: {:?}", report.notes);
    }
}

/// A map following an atlas with its view turned fits each feature's box turned with it, said;
/// upright (the corpus's, above) or by quarter turns, which fit alike, nothing.
#[test]
fn an_atlas_map_turned_is_said() {
    let (text, _) = corpus();
    let map = text.split("<LayoutItem").find(|i| i.contains(r#"atlasDriven="1""#)).unwrap();
    let (map, _) = map.split_once("</LayoutItem>").unwrap();
    assert!(map.contains(r#"mapRotation="0""#));
    let note = "its print layouts' maps following an atlas with their view turned, each feature fitted by its box turned with the view (it may have more room round it than it needs) (1)";
    for (turn, said) in [("45", true), ("-30", true), ("-90", false), ("180", false), ("270", false), ("360", false)] {
        let turned = text.replacen(map, &map.replace(r#"mapRotation="0""#, &format!(r#"mapRotation="{turn}""#)), 1);
        assert_ne!(turned, text);
        let mut report = Report::default();
        let p = read(&turned, &mut report);
        assert!(p.layouts[0].series.is_some());
        assert_eq!(layout_notes(&report).contains(&note), said, "{turn}: {:?}", report.notes);
    }
}
