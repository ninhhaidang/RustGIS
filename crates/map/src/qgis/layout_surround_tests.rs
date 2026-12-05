//! A QGIS layout's surrounds tied to a map (piece 12b of #882): scale bars, north arrows and map
//! overviews, each showing the frame its map item became, written in the shapes QGIS writes them.

use super::*;
use crate::layout::{ElementKind, ExtentIndicator, ScaleBarFit, ScaleBarStyle, ScaleLabelPosition, ScaleUnits, TextAlign};

fn read(text: &str, report: &mut Report) -> Project {
    super::read_project(text, "/data/proj", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), report).unwrap()
}

fn said(report: &Report, part: &str) -> bool {
    report.notes.iter().any(|n| n.text.contains(part))
}

const PAGE: &str = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="297,210,mm"/></PageCollection>"#;
const TWO_PAGES: &str = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="297,210,mm"/><LayoutItem type="65638" position="0,220,mm" size="297,210,mm"/></PageCollection>"#;

/// A map item of `uuid` at `y` down the layout.
fn map(uuid: &str, y: f64, z: u32, more: &str) -> String {
    format!(
        r#"<LayoutItem type="65639" uuid="{uuid}" position="10,{y},mm" size="150,100,mm" zValue="{z}"><Extent xmin="2696300" ymin="1261200" xmax="2698000" ymax="1262475"/>{more}</LayoutItem>"#
    )
}

/// A scale bar of `map` with these attributes and children.
fn bar(map: &str, attrs: &str, children: &str) -> String {
    format!(
        r#"<LayoutItem type="65646" mapUuid="{map}" position="10,180,mm" size="60,12,mm" zValue="1" {attrs}><text-style fontFamily="DejaVu Sans" fontSize="9" fontSizeUnit="Point" textColor="0,0,0,255"/>{children}</LayoutItem>"#
    )
}

fn layout(pages: &str, items: &str) -> String {
    format!(
        r#"<qgis version="4.4.0"><title>T</title><projectCrs><spatialrefsys><authid>EPSG:2056</authid></spatialrefsys></projectCrs><Layouts><Layout name="S">{pages}{items}</Layout></Layouts></qgis>"#
    )
}

/// The colours of a QGIS 4 scale bar's lines and divisions.
const BAR_COLOURS: &str = r#"<fillColor red="0" green="0" blue="0" alpha="255"/><fillColor2 red="255" green="255" blue="255" alpha="255"/><strokeColor red="0" green="0" blue="0" alpha="255"/>"#;

fn bars(l: &crate::layout::Layout) -> Vec<&crate::layout::Element> {
    l.elements.iter().filter(|e| matches!(e.kind, ElementKind::ScaleBar { .. })).collect()
}

/// A scale bar fitted to its box comes in as RustGIS's, showing its map's frame (drawn above it
/// in QGIS's order, so read after it), with nothing said.
#[test]
fn a_scale_bar_comes_in_showing_its_maps_frame() {
    let attrs = r#"style="Single Box" unitType="km" unitLabelString="km" numSegments="3" numSegmentsLeft="1" numSubdivisions="1" segmentSizeMode="1" labelVerticalPlacement="1" alignment="0" height="3""#;
    let qgs = layout(PAGE, &format!("{}{}", bar("{m}", attrs, BAR_COLOURS), map("{m}", 10.0, 2, "")));
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    let l = &p.layouts[0].layout;
    let frame = l.first_frame().unwrap();
    let b = bars(l);
    assert_eq!(b.len(), 1);
    let ElementKind::ScaleBar {
        frame: f,
        units,
        divisions,
        style,
        divisions_before_zero,
        label_position,
        unit_label,
        text_size,
        fit,
        font_name,
        color,
        fill,
        ..
    } = &b[0].kind
    else {
        panic!("not a scale bar")
    };
    assert_eq!(*f, frame);
    assert_eq!((*units, *divisions, *style, *divisions_before_zero), (ScaleUnits::Kilometers, 3, ScaleBarStyle::Alternating, 1));
    assert_eq!((*label_position, unit_label.clone(), *fit), (ScaleLabelPosition::Below, None, ScaleBarFit::AdjustDivisionValue));
    assert!((text_size - 9.0).abs() < 1e-9);
    assert_eq!(font_name.as_deref(), Some("DejaVu Sans"));
    assert_eq!((*color, *fill), (Rgba::rgb(0, 0, 0), Rgba::rgb(255, 255, 255)));
    // Only its division values, RustGIS's own (QGIS fits them within its bar's widths).
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(texts, ["its print layouts' scale bars' division values, chosen anew to fit their box (1)"]);
}

/// QGIS's styles as RustGIS's nearest: a single box, ticks up and a stepped line as they are; a
/// double box, a hollow bar, ticks down or across and another style said.
#[test]
fn scale_bar_styles_are_rustgis_nearest() {
    let styles = [
        ("Single Box", ScaleBarStyle::Alternating),
        ("Line Ticks Up", ScaleBarStyle::Line),
        ("stepped", ScaleBarStyle::Stepped),
        ("Double Box", ScaleBarStyle::Alternating),
        ("hollow", ScaleBarStyle::Alternating),
        ("Line Ticks Middle", ScaleBarStyle::Line),
        ("Line Ticks Down", ScaleBarStyle::Line),
        ("Fancy", ScaleBarStyle::Alternating),
    ];
    let items: String = styles.iter().map(|(s, _)| bar("{m}", &format!(r#"style="{s}" segmentSizeMode="1""#), BAR_COLOURS)).collect();
    let mut report = Report::default();
    let p = read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &items)), &mut report);
    // Of the same height, QGIS draws them last listed first.
    let got: Vec<ScaleBarStyle> = bars(&p.layouts[0].layout)
        .into_iter()
        .rev()
        .map(|e| match e.kind {
            ElementKind::ScaleBar { style, .. } => style,
            _ => ScaleBarStyle::Alternating,
        })
        .collect();
    assert_eq!(got, styles.map(|(_, s)| s));
    assert!(
        said(&report, "scale bars of a double box, hollow, ticks down or across, or another style, in RustGIS's nearest (5)"),
        "{:?}",
        report.notes
    );
}

/// Units RustGIS counts in come in as they are, their label kept where it isn't RustGIS's
/// abbreviation; others are RustGIS's choice, said; divisions past RustGIS's, a fixed value a
/// division and subdivisions are said.
#[test]
fn scale_bar_units_and_divisions_are_kept_or_said() {
    let one = |attrs: &str| {
        let mut report = Report::default();
        let p = read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", attrs, BAR_COLOURS))), &mut report);
        let kind = bars(&p.layouts[0].layout)[0].kind.clone();
        (kind, report)
    };
    let (kind, report) = one(r#"style="Single Box" segmentSizeMode="1" unitType="km" unitLabelString="Kilometres""#);
    assert!(matches!(kind, ElementKind::ScaleBar { units: ScaleUnits::Kilometers, unit_label: Some(ref l), .. } if l == "Kilometres"));
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(texts, ["its print layouts' scale bars' division values, chosen anew to fit their box (1)"]);
    let (kind, report) = one(r#"style="Single Box" segmentSizeMode="1" unitType="nautical miles" unitLabelString="NM""#);
    assert!(matches!(kind, ElementKind::ScaleBar { units: ScaleUnits::Auto, .. }));
    assert!(said(&report, "in RustGIS's choice of units (1)"), "{:?}", report.notes);
    let (kind, report) = one(r#"style="Line Ticks Up" numSegments="20" numSegmentsLeft="4" numSubdivisions="3""#);
    assert!(matches!(kind, ElementKind::ScaleBar { divisions: 10, divisions_before_zero: 2, .. }));
    assert!(said(&report, "scale bars' divisions brought within RustGIS's (1 to 10, 2 before zero) (1)"), "{:?}", report.notes);
    assert!(said(&report, "scale bars' subdivisions (1)"), "{:?}", report.notes);
    assert!(said(&report, "scale bars' division values, chosen anew to fit their box (1)"), "{:?}", report.notes);
}

/// A scale bar whose lines, labels and dark divisions differ in colour is drawn in its dark
/// divisions', said.
#[test]
fn a_scale_bar_of_several_colours_is_said() {
    let colours = r#"<fillColor red="200" green="0" blue="0" alpha="255"/><fillColor2 red="255" green="255" blue="255" alpha="255"/><strokeColor red="0" green="0" blue="0" alpha="255"/>"#;
    let mut report = Report::default();
    let p =
        read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", r#"style="Single Box" segmentSizeMode="1""#, colours))), &mut report);
    assert!(matches!(bars(&p.layouts[0].layout)[0].kind, ElementKind::ScaleBar { color, .. } if color == Rgba::rgb(200, 0, 0)));
    assert!(said(&report, "scale bars whose lines, labels and dark divisions differ in colour, drawn in one (1)"), "{:?}", report.notes);
}

/// A numeric scale bar is a text printing the scale; one of a map other than the layout's first
/// prints the first's, said.
#[test]
fn a_numeric_scale_bar_prints_the_scale() {
    // `a` drawn first (lowest): the layout's first frame.
    let items = format!("{}{}{}", map("{a}", 10.0, 0, ""), map("{b}", 115.0, 1, ""), bar("{a}", r#"style="Numeric" alignment="1""#, ""));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    let text = p.layouts[0].layout.elements.iter().find_map(|e| match &e.kind {
        ElementKind::Text { text, align, .. } => Some((text.clone(), *align)),
        _ => None,
    });
    assert_eq!(text, Some(("{scale}".to_string(), TextAlign::Center)));
    assert!(said(&report, "numeric scale bars, printing the scale in RustGIS's format (1:25,000) (1)"), "{:?}", report.notes);
    assert!(!said(&report, "numeric scale bars of a map other"), "{:?}", report.notes);
    let items = format!("{}{}{}", map("{a}", 10.0, 0, ""), map("{b}", 115.0, 1, ""), bar("{b}", r#"style="Numeric""#, ""));
    let mut report = Report::default();
    read(&layout(PAGE, &items), &mut report);
    assert!(
        said(&report, "numeric scale bars of a map other than their layout's first, printing the first's scale (1)"),
        "{:?}",
        report.notes
    );
}

/// A picture following a map's north comes in as a north arrow showing that map's frame, said as
/// RustGIS's arrow; one to true north or offset is said too.
#[test]
fn a_north_arrow_shows_its_maps_frame() {
    let arrow = |attrs: &str| {
        format!(
            r#"<LayoutItem type="65640" file=":/images/north_arrows/layout_default_north_arrow.svg" mapUuid="{{m}}" {attrs} position="170,70,mm" size="20,20,mm"/>"#
        )
    };
    let mut report = Report::default();
    let p = read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &arrow(r#"northMode="0" northOffset="0""#))), &mut report);
    let l = &p.layouts[0].layout;
    let frame = l.first_frame().unwrap();
    assert!(l.elements.iter().any(|e| matches!(e.kind, ElementKind::NorthArrow { frame: f, .. } if f == frame)));
    assert!(said(&report, "north arrows (pictures turned with a map), drawn as RustGIS's arrow (1)"), "{:?}", report.notes);
    assert!(!said(&report, "true north"), "{:?}", report.notes);
    let mut report = Report::default();
    read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &arrow(r#"northMode="1" northOffset="5""#))), &mut report);
    assert!(said(&report, "north arrows to true north or offset from the map's, pointing to the map's north (1)"), "{:?}", report.notes);
}

/// A scale bar or north arrow whose map is on another page, or names none, is left out, said as
/// only that (nothing else of it).
#[test]
fn a_surround_without_its_map_on_its_page_is_left_out() {
    let arrow = r#"<LayoutItem type="65640" file="a.svg" mapUuid="{m}" northMode="1" opacity="0.5" position="170,70,mm" size="20,20,mm"/>"#;
    let items = format!(
        "{}{}{}{arrow}",
        map("{m}", 230.0, 0, ""),
        bar("{m}", r#"style="Double Box" unitType="yd""#, BAR_COLOURS),
        bar("", r#"style="Single Box""#, BAR_COLOURS)
    );
    let mut report = Report::default();
    let p = read(&layout(TWO_PAGES, &items), &mut report);
    assert!(p.layouts.iter().all(|l| bars(&l.layout).is_empty()));
    assert!(p.layouts.iter().flat_map(|l| &l.layout.elements).all(|e| !matches!(e.kind, ElementKind::NorthArrow { .. })));
    let texts: Vec<&str> =
        report.notes.iter().filter(|n| !n.text.starts_with("print layouts of several pages")).map(|n| n.text.as_str()).collect();
    assert_eq!(texts, ["its print layouts' scale bars, north arrows and legends whose map isn't on their page, or is left out (3)"]);
}

/// A north arrow's own settings are said as a north arrow's, not given to a picture: a hidden,
/// translucent one is kept hidden and drawn faded; a turned arrow and numeric scale turn.
#[test]
fn a_north_arrows_settings_are_its_own() {
    let arrow = r#"<LayoutItem type="65640" file="a.svg" mapUuid="{m}" northMode="0" opacity="0.5" visibility="0" itemRotation="15" position="170,70,mm" size="20,20,mm"/>"#;
    let numeric = r#"<LayoutItem type="65646" mapUuid="{m}" style="Numeric" itemRotation="90" position="10,180,mm" size="40,10,mm"/>"#;
    let items = format!("{}{arrow}{numeric}", map("{m}", 10.0, 0, ""));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    let l = &p.layouts[0];
    assert!(l.pictures.is_empty());
    let a = l.layout.elements.iter().find(|e| matches!(e.kind, ElementKind::NorthArrow { .. })).unwrap();
    assert!(!a.visible);
    assert!(matches!(a.kind, ElementKind::NorthArrow { fill, .. } if fill.a() < 200));
    let n = l.layout.elements.iter().find(|e| matches!(e.kind, ElementKind::Text { .. })).unwrap();
    assert!(matches!(n.kind, ElementKind::Text { rotation, .. } if rotation.abs() > 1.0));
    assert!((a.rotation() - 15.0).abs() < 1e-9);
    assert!(!said(&report, "upright"), "{:?}", report.notes);
    assert!(!said(&report, "translucent"), "{:?}", report.notes);
}

/// A scale bar in units RustGIS doesn't count in prints RustGIS's abbreviation, not QGIS's label;
/// its text's bold or buffer, and line widths of its own, are said.
#[test]
fn a_scale_bar_in_other_units_prints_rustgis_abbreviation() {
    let attrs = r#"style="Single Box" segmentSizeMode="1" unitType="nautical miles" unitLabelString="NM""#;
    let mut report = Report::default();
    let p = read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", attrs, BAR_COLOURS))), &mut report);
    assert!(matches!(bars(&p.layouts[0].layout)[0].kind, ElementKind::ScaleBar { units: ScaleUnits::Auto, unit_label: None, .. }));
    let styled = bar("{m}", r#"style="Single Box" segmentSizeMode="1" outlineWidth="1.2""#, BAR_COLOURS)
        .replace(r#"textColor="0,0,0,255"/>"#, r#"textColor="0,0,0,255" fontWeight="700"><text-buffer bufferDraw="1"/></text-style>"#);
    let mut report = Report::default();
    read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &styled)), &mut report);
    assert!(said(&report, "scale bars' text bold, italic, underlined, buffered or shadowed, drawn plain (1)"), "{:?}", report.notes);
    assert!(said(&report, "scale bars' heights, line widths, spacing,"), "{:?}", report.notes);
}

/// A map overview is an extent indicator of its map's frame, in its outline's colour and width;
/// its fill, and an overview of a map not on its page, said.
#[test]
fn a_map_overview_outlines_its_maps_frame() {
    let symbol = |fill: &str| {
        format!(
            r#"<symbol type="fill" name=""><layer class="SimpleFill"><Option type="Map"><Option name="color" type="QString" value="{fill}"/><Option name="outline_color" type="QString" value="0,0,200,255"/><Option name="outline_width" type="QString" value="0.5"/><Option name="outline_style" type="QString" value="solid"/><Option name="style" type="QString" value="solid"/></Option></layer></symbol>"#
        )
    };
    let overview = |of: &str, fill: &str| {
        format!(r#"<ComposerMapOverview show="1" frameMap="{of}" inverted="0" centered="0">{}</ComposerMapOverview>"#, symbol(fill))
    };
    let items = format!("{}{}", map("{main}", 10.0, 1, ""), map("{ov}", 115.0, 0, &overview("{main}", "255,0,0,0")));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    let l = &p.layouts[0].layout;
    // The overview map drawn first (lowest), the main map over it.
    let frames: Vec<&crate::layout::Element> = l.elements.iter().filter(|e| matches!(e.kind, ElementKind::MapFrame { .. })).collect();
    let shown = frames[0].kind.extent_indicators();
    assert_eq!(shown.len(), 1);
    assert!(frames[1].kind.extent_indicators().is_empty());
    let ExtentIndicator { of, color, width } = shown[0];
    assert_eq!((of, color), (frames[1].id, Rgba::rgb(0, 0, 200)));
    assert!(width > 0.0);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    // A filled overview, and one of a map on another page.
    let items = format!(
        "{}{}{}",
        map("{main}", 10.0, 0, ""),
        map("{ov}", 115.0, 0, &(overview("{main}", "255,0,0,80") + &overview("{far}", "255,0,0,0"))),
        map("{far}", 230.0, 0, "")
    );
    let mut report = Report::default();
    read(&layout(TWO_PAGES, &items), &mut report);
    assert!(said(&report, "map overviews' fills, drawn as their outlines (1)"), "{:?}", report.notes);
    assert!(said(&report, "map overviews of their own map, or of a map not on their page or left out (1)"), "{:?}", report.notes);
}

/// A scale bar past a full layout is counted with the elements it leaves out.
#[test]
fn a_scale_bar_past_a_full_layout_is_counted() {
    let mut items = map("{m}", 10.0, 0, "");
    for i in 0..499 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#));
    }
    items
        .push_str(&bar("{m}", r#"style="Single Box" segmentSizeMode="1" zValue="5""#, BAR_COLOURS).replace(r#"zValue="1" style"#, "style"));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    assert!(bars(&p.layouts[0].layout).is_empty());
    assert!(said(&report, "elements past the 500 a layout keeps (1)"), "{:?}", report.notes);
}

/// The corpus's sheet of surrounds, as QGIS 4.4 wrote it: its scale bars, numeric scale and north
/// arrow show the main map's frame, its overview map outlines it.
#[test]
fn the_corpus_surrounds_show_the_main_map() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("layout-surrounds.qgs")).unwrap();
    let mut report = Report::default();
    let p = super::read_project(&text, &root.to_string_lossy(), &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    let l = &p.layouts[0].layout;
    let frames: Vec<&crate::layout::Element> = l.elements.iter().filter(|e| matches!(e.kind, ElementKind::MapFrame { .. })).collect();
    assert_eq!(frames.len(), 2);
    // The main map is the larger.
    let (main, overview) = if frames[0].w > frames[1].w { (frames[0], frames[1]) } else { (frames[1], frames[0]) };
    let styles: Vec<ScaleBarStyle> = bars(l)
        .iter()
        .filter_map(|e| match e.kind {
            ElementKind::ScaleBar { frame, style, units: ScaleUnits::Meters, divisions: 4, .. } if frame == main.id => Some(style),
            _ => None,
        })
        .collect();
    assert_eq!(styles.len(), 3, "{:?}", l.elements);
    for s in [ScaleBarStyle::Alternating, ScaleBarStyle::Line, ScaleBarStyle::Stepped] {
        assert!(styles.contains(&s));
    }
    assert!(l.elements.iter().any(|e| matches!(e.kind, ElementKind::NorthArrow { frame, .. } if frame == main.id)));
    assert!(l.elements.iter().any(|e| matches!(&e.kind, ElementKind::Text { text, .. } if text == "{scale}")));
    let shown = overview.kind.extent_indicators();
    assert_eq!(shown.len(), 1);
    assert_eq!((shown[0].of, shown[0].color), (main.id, Rgba::rgb(200, 0, 0)));
    // What it says: the north arrow, the numeric scale's format and the bars' division values,
    // nothing more.
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "its print layouts' north arrows (pictures turned with a map), drawn as RustGIS's arrow (1)",
            "its print layouts' numeric scale bars, printing the scale in RustGIS's format (1:25,000) (1)",
            "its print layouts' scale bars' division values, chosen anew to fit their box (3)"
        ]
    );
}

/// A map whose extent doesn't read doesn't come in, so its scale bar is left out, said as only
/// that.
#[test]
fn a_surround_of_a_map_that_doesnt_come_in_says_only_that() {
    let broken = r#"<LayoutItem type="65639" uuid="{m}" position="10,10,mm" size="150,100,mm"><Extent xmin="5" ymin="0" xmax="5" ymax="1"/></LayoutItem>"#;
    let items = format!("{broken}{}", bar("{m}", r#"style="Double Box" unitType="yd""#, BAR_COLOURS));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    assert!(bars(&p.layouts[0].layout).is_empty());
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "its print layouts' scale bars, north arrows and legends whose map isn't on their page, or is left out (1)",
            "its print layouts' items whose place or shape doesn't read (1)"
        ]
    );
}

/// A numeric scale's text size past what a text takes is drawn at the nearest, said; forced bold
/// on a bar's text is said; an overview and a grid switched off are said.
#[test]
fn numeric_sizes_forced_bold_and_switched_off_overviews_are_said() {
    let numeric = r#"<LayoutItem type="65646" mapUuid="{m}" style="Numeric" position="10,180,mm" size="40,10,mm"><text-style fontSize="500" fontSizeUnit="Point" textColor="0,0,0,255"/></LayoutItem>"#;
    let forced = bar("{m}", r#"style="Single Box" segmentSizeMode="1""#, BAR_COLOURS)
        .replace(r#"textColor="0,0,0,255"/>"#, r#"textColor="0,0,0,255" forcedBold="1"/>"#);
    let off = r#"<ComposerMapOverview show="0" frameMap="{m}"/><ComposerMapGrid show="0"/>"#;
    let items = format!("{}{}{numeric}{forced}", map("{m}", 10.0, 0, ""), map("{o}", 115.0, 0, off));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    let size = p.layouts[0].layout.elements.iter().find_map(|e| match e.kind {
        ElementKind::Text { size, .. } => Some(size),
        _ => None,
    });
    assert_eq!(size, Some(400.0));
    for part in [
        "numeric scale bars' text sizes outside 1 to 400 pt, drawn at the nearest (1)",
        "scale bars' text bold, italic, underlined, buffered or shadowed, drawn plain (1)",
        "map overviews and grids switched off (2)",
    ] {
        assert!(said(&report, part), "{part}: {:?}", report.notes);
    }
}

/// A north arrow read before its map, whose map a full layout then leaves out, is left out too and
/// said only as that: none of its own notes, nor its placement's, are said.
#[test]
fn a_surround_whose_map_a_full_layout_leaves_out_says_only_that() {
    let mut items = String::new();
    for i in 0..499 {
        items.push_str(&format!(r#"<LayoutItem type="65641" labelText="L{i}" zValue="1" position="1,1,mm" size="5,5,mm"/>"#));
    }
    items.push_str(r#"<LayoutItem type="65640" file="a.svg" mapUuid="{m}" northMode="1" blendMode="1" itemRotation="20" zValue="2" position="170,70,mm" size="20,20,mm"/>"#);
    items.push_str(&map("{m}", 10.0, 3, ""));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    assert!(p.layouts[0].layout.elements.iter().all(|e| !matches!(e.kind, ElementKind::NorthArrow { .. })));
    let texts: Vec<&str> = report.notes.iter().map(|n| n.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "its print layouts' scale bars, north arrows and legends whose map isn't on their page, or is left out (1)",
            "its print layouts' elements past the 500 a layout keeps (1)"
        ]
    );
}

/// A scale bar with no unit label written prints its units' abbreviation; one written empty prints
/// none, as QGIS does.
#[test]
fn a_scale_bar_without_a_unit_label_prints_its_abbreviation() {
    let label = |attrs: &str| {
        let p = read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", attrs, BAR_COLOURS))), &mut Report::default());
        match &bars(&p.layouts[0].layout)[0].kind {
            ElementKind::ScaleBar { unit_label, .. } => unit_label.clone(),
            _ => None,
        }
    };
    assert_eq!(label(r#"style="Single Box" unitType="km""#), None);
    assert_eq!(label(r#"style="Single Box" unitType="km" unitLabelString="""#), Some(String::new()));
}

/// An overview with neither fill nor outline draws nothing, in QGIS as here: no indicator, nothing
/// said.
#[test]
fn an_invisible_overview_draws_nothing() {
    let invisible = r#"<ComposerMapOverview show="1" frameMap="{main}"><symbol type="fill" name=""><layer class="SimpleFill"><Option type="Map"><Option name="color" type="QString" value="255,0,0,255"/><Option name="style" type="QString" value="no"/><Option name="outline_style" type="QString" value="no"/></Option></layer></symbol></ComposerMapOverview>"#;
    let items = format!("{}{}", map("{main}", 10.0, 1, ""), map("{ov}", 115.0, 0, invisible));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    assert!(p.layouts[0].layout.elements.iter().all(|e| e.kind.extent_indicators().is_empty()));
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// A scale bar's colours take their symbol's own opacity.
#[test]
fn a_scale_bars_colours_take_their_symbols_opacity() {
    let symbol = |tag: &str, c: &str| {
        format!(
            r#"<{tag}><symbol type="fill" name="" alpha="0.25"><layer class="SimpleFill"><Option type="Map"><Option name="color" type="QString" value="{c}"/></Option></layer></symbol></{tag}>"#
        )
    };
    let children = symbol("fillSymbol1", "0,0,0,255") + &symbol("fillSymbol2", "255,255,255,255");
    let p = read(
        &layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", r#"style="Single Box" segmentSizeMode="1""#, &children))),
        &mut Report::default(),
    );
    assert!(matches!(bars(&p.layouts[0].layout)[0].kind, ElementKind::ScaleBar { color, fill, .. } if color.a() == 64 && fill.a() == 64));
}

/// A scale bar and north arrow that link say their placement's notes as other items do
/// (blending, left out of exports); an overview's hairline outline (no width) is drawn thin.
#[test]
fn linked_surrounds_say_their_placement_and_a_hairline_overview_is_drawn() {
    let arrow = r#"<LayoutItem type="65640" file="a.svg" mapUuid="{m}" northMode="0" blendMode="1" position="170,70,mm" size="20,20,mm"/>"#;
    let hairline = r#"<ComposerMapOverview show="1" frameMap="{m}"><symbol type="fill" name=""><layer class="SimpleFill"><Option type="Map"><Option name="color" type="QString" value="0,0,0,0"/><Option name="outline_color" type="QString" value="0,0,200,255"/><Option name="outline_width" type="QString" value="0"/><Option name="outline_style" type="QString" value="solid"/></Option></layer></symbol></ComposerMapOverview>"#;
    let items = format!(
        "{}{}{arrow}{}",
        map("{m}", 10.0, 1, ""),
        map("{o}", 115.0, 0, hairline),
        bar("{m}", r#"style="Single Box" segmentSizeMode="1" excludeFromExports="1""#, BAR_COLOURS)
    );
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    assert!(said(&report, "items' blending modes, drawn normally (1)"), "{:?}", report.notes);
    assert!(said(&report, "items left out of exports, kept hidden (1)"), "{:?}", report.notes);
    let shown: Vec<ExtentIndicator> = p.layouts[0].layout.elements.iter().flat_map(|e| e.kind.extent_indicators()).collect();
    assert_eq!(shown.len(), 1);
    assert_eq!((shown[0].width, shown[0].color), (super::layout::surround_hairline(), Rgba::rgb(0, 0, 200)));
}

/// A scale bar whose dark divisions' fill is switched off draws in its text's colour, said; its
/// light divisions switched off are transparent.
#[test]
fn a_scale_bars_fill_switched_off_is_said() {
    let fill = |tag: &str, style: &str| {
        format!(
            r#"<{tag}><symbol type="fill" name=""><layer class="SimpleFill"><Option type="Map"><Option name="color" type="QString" value="0,0,0,255"/><Option name="style" type="QString" value="{style}"/></Option></layer></symbol></{tag}>"#
        )
    };
    let children = fill("fillSymbol1", "no") + &fill("fillSymbol2", "no");
    let text = bar("{m}", r#"style="Single Box" segmentSizeMode="1""#, &children)
        .replace(r#"textColor="0,0,0,255""#, r#"textColor="20,40,60,255""#);
    let mut report = Report::default();
    let p = read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &text)), &mut report);
    assert!(
        matches!(bars(&p.layouts[0].layout)[0].kind, ElementKind::ScaleBar { color, fill, .. } if color == Rgba::rgb(20, 40, 60) && fill.a() == 0)
    );
    assert!(said(&report, "scale bars whose lines, labels and dark divisions differ in colour, drawn in one (1)"), "{:?}", report.notes);
}

/// A map item's overviews past what a frame outlines are said as past it, and not held; a second
/// overview of the same map is kept once, said.
#[test]
fn overviews_past_a_frames_are_said() {
    let targets: String = (0..18).map(|i| map(&format!("{{t{i}}}"), 10.0, 1, "")).collect();
    let mut overviews: String = (0..18).map(|i| format!(r#"<ComposerMapOverview show="1" frameMap="{{t{i}}}"/>"#)).collect();
    overviews.push_str(r#"<ComposerMapOverview show="1" frameMap="{t0}"/>"#);
    let items = format!("{targets}{}", map("{ov}", 115.0, 0, &overviews));
    let mut report = Report::default();
    let p = read(&layout(PAGE, &items), &mut report);
    let mut shown: Vec<u32> = p.layouts[0].layout.elements.iter().flat_map(|e| e.kind.extent_indicators()).map(|i| i.of).collect();
    assert_eq!(shown.len(), 16);
    shown.sort_unstable();
    shown.dedup();
    assert_eq!(shown.len(), 16, "each frame outlined once");
    assert!(said(&report, "map overviews past the 16 a frame outlines (2)"), "{:?}", report.notes);
    assert!(said(&report, "map overviews of a map their map item already outlines (kept once) (1)"), "{:?}", report.notes);
}

/// A symbol layer switched off (`enabled="0"`) gives no colour: a light division fill switched off
/// is transparent.
#[test]
fn a_switched_off_symbol_layer_gives_no_colour() {
    let light = r#"<fillSymbol2><symbol type="fill" name=""><layer class="SimpleFill" enabled="0"><Option type="Map"><Option name="color" type="QString" value="255,255,255,255"/><Option name="style" type="QString" value="solid"/></Option></layer></symbol></fillSymbol2>"#;
    let p = read(
        &layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", r#"style="Single Box" segmentSizeMode="1""#, light))),
        &mut Report::default(),
    );
    assert!(matches!(bars(&p.layouts[0].layout)[0].kind, ElementKind::ScaleBar { fill, .. } if fill.a() == 0));
}

/// A scale bar drawn with a symbol of several layers, or a patterned one, is said; a plain one
/// isn't.
#[test]
fn scale_bars_symbols_beyond_a_plain_colour_are_said() {
    let fill = |tag: &str, layers: &str| format!(r#"<{tag}><symbol type="fill" name="">{layers}</symbol></{tag}>"#);
    let layer = |c: &str, style: &str| {
        format!(
            r#"<layer class="SimpleFill" enabled="1"><Option type="Map"><Option name="color" type="QString" value="{c}"/><Option name="style" type="QString" value="{style}"/></Option></layer>"#
        )
    };
    let one = |children: &str| {
        let mut report = Report::default();
        read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", r#"style="Single Box" segmentSizeMode="1""#, children))), &mut report);
        said(
            &report,
            "scale bars drawn with symbols of several layers, patterned, dashed, outlined or of another kind, in a plain colour (1)",
        )
    };
    assert!(one(&fill("fillSymbol2", &(layer("255,255,255,255", "solid") + &layer("255,0,0,255", "solid")))));
    assert!(one(&fill("fillSymbol2", &layer("255,255,255,255", "horizontal"))));
    assert!(!one(&fill("fillSymbol2", &layer("255,255,255,255", "solid"))));
    // A fill outlined of its own; a second layer switched off stays plain.
    let outlined = layer("255,255,255,255", "solid")
        .replace("</Option></layer>", r#"<Option name="outline_style" type="QString" value="solid"/></Option></layer>"#);
    assert!(one(&fill("fillSymbol2", &outlined)));
    let off = layer("255,0,0,255", "solid").replace(r#"enabled="1""#, r#"enabled="0""#);
    assert!(!one(&fill("fillSymbol2", &(layer("255,255,255,255", "solid") + &off))));
    // A line style's tick dashed of its own.
    let tick = r#"<divisionLineSymbol><symbol type="line" name=""><layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" type="QString" value="0,0,0,255"/><Option name="line_style" type="QString" value="solid"/><Option name="use_custom_dash" type="QString" value="1"/></Option></layer></symbol></divisionLineSymbol>"#;
    let mut report = Report::default();
    read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", r#"style="Line Ticks Up" segmentSizeMode="1""#, tick))), &mut report);
    assert!(said(&report, "in a plain colour (1)"), "{:?}", report.notes);
}

/// A bar's line width is compared in millimetres whatever its unit: 0.3 pt is not RustGIS's
/// 0.3 mm, said; 0.3 mm isn't; one in map units is said.
#[test]
fn a_bar_line_width_is_read_in_its_unit() {
    let line = |w: &str, unit: &str| {
        format!(
            r#"<lineSymbol><symbol type="line" name=""><layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" type="QString" value="0,0,0,255"/><Option name="line_style" type="QString" value="solid"/><Option name="line_width" type="QString" value="{w}"/><Option name="line_width_unit" type="QString" value="{unit}"/></Option></layer></symbol></lineSymbol>"#
        )
    };
    let said_width = |children: &str| {
        let mut report = Report::default();
        read(
            &layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", r#"style="Line Ticks Up" segmentSizeMode="1""#, children))),
            &mut report,
        );
        said(&report, "scale bars' heights, line widths, spacing,")
    };
    assert!(said_width(&line("0.3", "Point")));
    assert!(!said_width(&line("0.3", "MM")));
    assert!(said_width(&line("0.3", "MapUnit")));
    // Pixels at 96 dpi and inches converted; a unit in any case, or none, as QGIS reads it.
    assert!(!said_width(&line(&(0.3 * 96.0 / 25.4).to_string(), "Pixel")));
    assert!(!said_width(&line(&(0.3 / 25.4).to_string(), "Inch")));
    assert!(!said_width(&line("0.3", "mm")));
    assert!(!said_width(&line("0.3", "")));
}

/// A bar's spacing (between its labels and its bar, inside its box) other than QGIS's default is
/// said; the default isn't.
#[test]
fn a_bars_spacing_of_its_own_is_said() {
    let spaced = |attrs: &str| {
        let mut report = Report::default();
        read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", attrs, BAR_COLOURS))), &mut report);
        said(&report, "scale bars' heights, line widths, spacing,")
    };
    assert!(!spaced(r#"style="Single Box" segmentSizeMode="1" labelBarSpace="3" boxContentSpace="1""#));
    assert!(spaced(r#"style="Single Box" segmentSizeMode="1" labelBarSpace="6""#));
    assert!(spaced(r#"style="Single Box" segmentSizeMode="1" boxContentSpace="2.5""#));
}

/// A shape and a picture `turned` as QGIS turns them (`itemRotation`).
fn turned_items(turn: &str, more: &str) -> String {
    let at = |x: u32| format!(r#"position="{x},150,mm" size="30,20,mm" itemRotation="{turn}" {more}"#);
    format!(
        r#"<LayoutItem type="65643" id="rect" shapeType="1" {}/><LayoutItem type="65643" id="oval" shapeType="0" {}/><LayoutItem type="65640" id="pic" file="a.png" {}/><LayoutItem type="65640" id="north" file="a.svg" mapUuid="{{m}}" northMode="0" {}/><LayoutItem type="65646" id="bar" mapUuid="{{m}}" style="Single Box" unitType="km" {}><fillColor red="0" green="0" blue="0" alpha="255"/></LayoutItem><LayoutItem type="65646" id="one" mapUuid="{{m}}" style="Numeric" {}/>"#,
        at(10),
        at(50),
        at(90),
        at(130),
        at(170),
        at(210)
    )
}

/// Every item RustGIS can turn comes in turned as QGIS turns it, held within -180..=180, hidden
/// and locked ones too, and keeps its turn through a save; nothing says it was drawn upright.
#[test]
fn turned_items_keep_their_turn() {
    for (turn, kept, more) in [
        ("30", 30.0, ""),
        ("450", 90.0, ""),
        ("-90", -90.0, ""),
        ("270", -90.0, ""),
        ("360", 0.0, ""),
        ("15", 15.0, r#"visibility="0" positionLock="true""#),
    ] {
        let qgs = layout(PAGE, &format!("{}{}", map("{m}", 10.0, 0, ""), turned_items(turn, more)));
        let mut report = Report::default();
        let p = read(&qgs, &mut report);
        let l = &p.layouts[0].layout;
        let found: Vec<_> = l.elements.iter().filter(|e| !matches!(e.kind, ElementKind::MapFrame { .. })).collect();
        assert_eq!(found.len(), 6, "{turn}: {:?}", report.notes);
        for e in found {
            assert!((e.rotation() - kept).abs() < 1e-9, "{turn}: {} {}", e.name, e.rotation());
            let saved = serde_json::to_string(e).unwrap();
            let back: crate::layout::Element = serde_json::from_str(&saved).unwrap();
            assert!((back.rotation() - kept).abs() < 1e-9, "{turn}: {saved}");
            assert_eq!((e.visible, e.locked), (more.is_empty(), !more.is_empty()), "{}", e.name);
        }
        assert!(!said(&report, "upright"), "{turn}: {:?}", report.notes);
        assert!(p.layouts[0].pictures[0].notes.iter().all(|n| !n.contains("upright")), "{:?}", p.layouts[0].pictures[0].notes);
    }
}

/// A map frame still comes in upright, said; a triangle's edges and a picture whose image is
/// turned inside its box are not elements turned.
#[test]
fn what_doesnt_turn_comes_in_upright() {
    let triangle = r#"<LayoutItem type="65643" shapeType="2" position="10,150,mm" size="30,20,mm" itemRotation="30"/>"#;
    let inside = r#"<LayoutItem type="65640" file="a.png" pictureRotation="20" position="90,150,mm" size="30,20,mm"/>"#;
    let frame = r#"<LayoutItem type="65639" uuid="{m}" position="10,10,mm" size="150,100,mm" itemRotation="30"><Extent xmin="2696300" ymin="1261200" xmax="2698000" ymax="1262475"/></LayoutItem>"#;
    let qgs = layout(PAGE, &format!("{frame}{triangle}{inside}"));
    let mut report = Report::default();
    let p = read(&qgs, &mut report);
    let l = &p.layouts[0].layout;
    assert!(l.elements.iter().all(|e| e.rotation() == 0.0), "{:?}", l.elements);
    assert_eq!(l.elements.iter().filter(|e| matches!(e.kind, ElementKind::Line { .. })).count(), 3);
    assert!(said(&report, "turned maps, drawn upright (1)"), "{:?}", report.notes);
    let notes = &p.layouts[0].pictures[0].notes;
    assert!(notes.contains(&"pictures whose image is turned inside their box, drawn upright"), "{notes:?}");
}

/// A bar of several divisions before zero, which QGIS draws as one division split into them and
/// RustGIS as that many whole divisions, is said; one of none or one division before zero is not.
#[test]
fn several_divisions_before_zero_are_said() {
    for (left, split) in [("0", false), ("1", false), ("2", true)] {
        let attrs = format!(
            r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="100" unitType="meters" numSegments="2" numSegmentsLeft="{left}""#
        );
        let mut report = Report::default();
        read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", &attrs, BAR_COLOURS))), &mut report);
        assert_eq!(said(&report, "divisions before zero, drawn each a whole division"), split, "{left}");
    }
}

/// A scale bar of QGIS's fixed division length (`segmentSizeMode` 0, or none, its default) keeps
/// it (#3741), in its units or in metres where RustGIS chooses the units, and says nothing of its
/// division values; a fitted one, or one in degrees, is said as before.
#[test]
fn a_fixed_division_length_is_kept() {
    let one = |attrs: &str| {
        let mut report = Report::default();
        let p = read(&layout(PAGE, &(map("{m}", 10.0, 0, "") + &bar("{m}", attrs, BAR_COLOURS))), &mut report);
        let kind = bars(&p.layouts[0].layout)[0].kind.clone();
        let value = match kind {
            ElementKind::ScaleBar { division_value, .. } => division_value,
            _ => None,
        };
        (value, said(&report, "division values"))
    };
    let kept = [
        (r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="2.5" unitType="km" numSegments="2""#, 2.5),
        (r#"style="Single Box" numUnitsPerSegment="500" unitType="meters""#, 500.0),
        (r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="1" unitType="nautical miles""#, 1852.0),
        (r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="1" unitType="yards""#, 0.9144),
        (r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="1" unitType="cm""#, 0.01),
        (r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="1" unitType="mm""#, 0.001),
        (r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="3" unitType=" Kilometers ""#, 3.0),
    ];
    for (attrs, value) in kept {
        let (got, values_said) = one(attrs);
        assert_eq!(got, Some(value), "{attrs}");
        assert!(!values_said, "{attrs}");
    }
    let fitted = [
        r#"style="Single Box" segmentSizeMode="1" numUnitsPerSegment="500" unitType="meters""#,
        r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="0.5" unitType="degrees""#,
        r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="12" unitType="inches""#,
        r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="0" unitType="meters""#,
        r#"style="Single Box" segmentSizeMode="0" numUnitsPerSegment="5e9" unitType="meters""#,
        r#"style="Single Box" segmentSizeMode="0" unitType="meters""#,
    ];
    for attrs in fitted {
        let (got, values_said) = one(attrs);
        assert_eq!(got, None, "{attrs}");
        assert!(values_said, "{attrs}");
    }
}
