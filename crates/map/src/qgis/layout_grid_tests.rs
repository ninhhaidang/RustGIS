//! A QGIS map item's grids (piece 12b of #882): the first one shown becomes its frame's grid,
//! written in the shapes QGIS writes them; what RustGIS draws differently is said.

use super::*;
use crate::layout::{CoordFormat, ElementKind, Grid, GridEdges, GridKind, GridStyle, LabelPosition, Orientation, PT_PER_MM};

fn read(text: &str, report: &mut Report) -> Project {
    super::read_project(text, "/data/proj", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), report).unwrap()
}

fn texts(report: &Report) -> Vec<&str> {
    report.notes.iter().map(|n| n.text.as_str()).collect()
}

const PAGE: &str = r#"<PageCollection><LayoutItem type="65638" position="0,0,mm" size="297,210,mm"/></PageCollection>"#;

/// A grid's line: black, `width` in `unit`, of `style`.
fn line(width: &str, unit: &str, style: &str) -> String {
    format!(
        r#"<lineStyle><symbol alpha="1" type="line" name=""><layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" type="QString" value="0,0,0,255"/><Option name="line_width" type="QString" value="{width}"/><Option name="line_width_unit" type="QString" value="{unit}"/><Option name="line_style" type="QString" value="{style}"/></Option></layer></symbol></lineStyle>"#
    )
}

/// Annotations' text: 8 pt in QGIS's default font, black.
const TEXT: &str = r#"<text-style fontFamily="Sans Serif" fontSize="8" fontSizeUnit="Point" textColor="0,0,0,255" textOpacity="1"/>"#;

/// A grid RustGIS draws as QGIS does: lines 500 m apart in the map's system, ticks inside on all
/// sides, whole annotations inside the map on all sides, across.
const PLAIN: &str = r#"show="1" gridStyle="0" gridFrameStyle="2" gridFrameSideFlags="15" gridFrameWidth="2" gridFramePenColor="0,0,0,255" gridFramePenThickness="0.3" intervalX="500" intervalY="500" offsetX="0" offsetY="0" unit="0" showAnnotation="1" annotationFormat="0" annotationPrecision="0" blendMode="0" leftAnnotationPosition="0" rightAnnotationPosition="0" topAnnotationPosition="0" bottomAnnotationPosition="0""#;

/// A grid of `attrs` (each later one replacing an earlier of the same name) and `children`.
fn grid(attrs: &str, children: &str) -> String {
    let mut seen = std::collections::BTreeMap::new();
    let mut order = Vec::new();
    for a in format!("{PLAIN} {attrs}").split('"').collect::<Vec<_>>().chunks(2) {
        if let [k, v] = a {
            let k = k.trim().trim_end_matches('=').to_string();
            if !seen.contains_key(&k) {
                order.push(k.clone());
            }
            seen.insert(k, v.to_string());
        }
    }
    let attrs: Vec<String> = order.iter().map(|k| format!(r#"{k}="{}""#, seen[k])).collect();
    format!(r#"<ComposerMapGrid {}>{children}</ComposerMapGrid>"#, attrs.join(" "))
}

/// A plain grid with these attributes changed, its line and text as QGIS writes them by default.
fn plain(attrs: &str) -> String {
    grid(attrs, &format!("{}{TEXT}", line("0.3", "MM", "solid")))
}

/// A project (in `crs`) with a 150 mm wide map item holding `grids`, 1,700 m across.
fn project(crs: &str, grids: &str) -> String {
    project_at(crs, [2696300.0, 1261200.0, 2698000.0, 1262475.0], grids)
}

/// A project (in `crs`) with a 150 mm wide map item of `extent` holding `grids`.
fn project_at(crs: &str, [x0, y0, x1, y1]: [f64; 4], grids: &str) -> String {
    format!(
        r#"<qgis version="4.4.0"><title>T</title><projectCrs><spatialrefsys><authid>{crs}</authid></spatialrefsys></projectCrs><Layouts><Layout name="S">{PAGE}<LayoutItem type="65639" uuid="{{m}}" position="10,10,mm" size="150,100,mm" zValue="1"><Extent xmin="{x0}" ymin="{y0}" xmax="{x1}" ymax="{y1}"/>{grids}</LayoutItem></Layout></Layouts></qgis>"#
    )
}

/// Degrees around Zürich.
const DEGREES: [f64; 4] = [8.0, 47.0, 9.5, 48.0];

/// The first layout's frame's grid.
fn grid_of(p: &Project) -> Option<Grid> {
    p.layouts.first()?.layout.elements.iter().find_map(|e| match &e.kind {
        ElementKind::MapFrame { grid, .. } => Some(grid.clone()),
        _ => None,
    })?
}

/// A grid drawn as RustGIS draws one comes in as it is, with nothing said.
#[test]
fn a_measured_grid_comes_in_as_drawn() {
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain("")), &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!(g.kind, GridKind::Measured);
    assert_eq!(g.crs.as_deref(), Some("EPSG:2056"));
    assert_eq!(g.step, 500.0);
    assert_eq!(g.style, GridStyle::LinesAndTicks);
    assert_eq!(g.tick_length, 2.0);
    assert!((g.width - 0.3 * PT_PER_MM).abs() < 1e-9);
    assert_eq!(g.color, Rgba::rgb(0, 0, 0));
    assert!(g.labels);
    assert_eq!(g.edges, GridEdges { top: true, bottom: true, left: true, right: true });
    assert_eq!(g.label_orientation, Orientation::Horizontal);
    assert_eq!(g.label_size, 8.0);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
}

/// A map item without a grid has none, as before.
#[test]
fn a_map_without_a_grid_has_none() {
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", ""), &mut report);
    assert_eq!(grid_of(&p), None);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
}

/// A grid in degrees (its own system, or the project's) is a graticule, its format kept.
#[test]
fn a_grid_in_degrees_is_a_graticule() {
    let wgs84 = r#"<spatialrefsys><authid>EPSG:4326</authid></spatialrefsys>"#;
    let g = grid(
        r#"intervalX="0.005" intervalY="0.005" annotationFormat="6" annotationPrecision="0""#,
        &format!("{}{TEXT}{wgs84}", line("0.3", "MM", "solid")),
    );
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &g), &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!((g.kind, g.crs.as_deref(), g.step), (GridKind::Graticule, None, 0.005));
    assert_eq!((g.format, g.hemisphere), (CoordFormat::Dms, false));
    // (QGIS writes its minutes and seconds unpadded: said.)
    assert_eq!(texts(&report).len(), 1, "{:?}", texts(&report));
    assert!(texts(&report)[0].contains("in degrees and minutes (and seconds)"));
    // The project's own system in degrees, decimal with a suffix; three decimals where the step
    // needs one are said.
    let mut report = Report::default();
    let p = read(
        &project_at("EPSG:4326", DEGREES, &plain(r#"intervalX="0.5" intervalY="0.5" annotationFormat="3" annotationPrecision="3""#)),
        &mut report,
    );
    let g = grid_of(&p).unwrap();
    assert_eq!((g.kind, g.format, g.hemisphere), (GridKind::Graticule, CoordFormat::Decimal, true));
    assert_eq!(texts(&report), ["its print layouts' map grids' annotations' decimals, as many as the step needs (1)"]);
}

/// Degrees in another datum are drawn as WGS 84's, said.
#[test]
fn a_graticule_in_another_datum_is_said() {
    let ch1903 = r#"<spatialrefsys><authid>EPSG:4150</authid></spatialrefsys>"#;
    let g = grid(
        r#"intervalX="0.01" intervalY="0.01" annotationFormat="0" annotationPrecision="2""#,
        &format!("{}{TEXT}{ch1903}", line("0.3", "MM", "solid")),
    );
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &g), &mut report);
    assert_eq!(grid_of(&p).unwrap().kind, GridKind::Graticule);
    assert!(texts(&report).iter().any(|t| t.contains("in a system other than WGS 84")), "{:?}", texts(&report));
}

/// A step in millimetres or centimetres on the page is its map's units at its scale; one in
/// another system than its map's, or fitted to the page, is RustGIS's own, said. QGIS draws one
/// on the page from the map's corner, labelled with the page's distance from there: said.
#[test]
fn a_step_on_the_page_converts_to_map_units() {
    let paper = "its print layouts' map grids spaced in millimetres or centimetres on the page, their lines at round map coordinates and labelled with them rather than from the map's corner on the page (1)";
    // 1,700 m across 150 mm: 15 mm is 170 m, 3 cm 340 m.
    for (unit, interval, want) in [("1", "15", 170.0), ("2", "3", 340.0)] {
        let mut report = Report::default();
        let p =
            read(&project("EPSG:2056", &plain(&format!(r#"unit="{unit}" intervalX="{interval}" intervalY="{interval}""#))), &mut report);
        assert!((grid_of(&p).unwrap().step - want).abs() < 1e-9);
        assert_eq!(texts(&report), [paper]);
    }
    // In map units, nothing is said.
    let mut report = Report::default();
    read(&project("EPSG:2056", &plain(r#"unit="0" intervalX="170" intervalY="170""#)), &mut report);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
    let fitted = "its print layouts' map grids fitted to the page, or spaced on it in a coordinate system other than their map's, given a step of RustGIS's to fit (1)";
    let utm = r#"<spatialrefsys><authid>EPSG:32632</authid></spatialrefsys>"#;
    for g in
        [plain(r#"unit="3""#), grid(r#"unit="1" intervalX="10" intervalY="10""#, &format!("{}{TEXT}{utm}", line("0.3", "MM", "solid")))]
    {
        let mut report = Report::default();
        let p = read(&project("EPSG:2056", &g), &mut report);
        assert_eq!(grid_of(&p).unwrap().step, 0.0);
        assert_eq!(texts(&report), [fitted]);
    }
    // 10 mm is 113.3 m, labelled to four decimals: QGIS's whole labels are said.
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain(r#"unit="1" intervalX="10" intervalY="10""#)), &mut report);
    assert!((grid_of(&p).unwrap().step - 1700.0 / 15.0).abs() < 1e-9);
    assert_eq!(texts(&report), ["its print layouts' map grids' annotations' decimals, as many as the step needs (1)", paper]);
}

/// A page step of one interval both ways converts to the last bit as it did before two steps
/// were kept: multiplied by the unit's millimetres, then by the map's scale.
#[test]
fn equal_page_steps_convert_to_the_same_bits() {
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain(r#"unit="2" intervalX="9" intervalY="9""#)), &mut report);
    let per_mm: f64 = 1700.0 / 150.0;
    assert_eq!(grid_of(&p).unwrap().step.to_bits(), (9.0 * 10.0 * per_mm).to_bits());
}

/// A grid of no step (a new grid's) draws nothing in QGIS: it isn't carried over, nothing said,
/// and the next grid is the frame's.
#[test]
fn a_grid_of_no_step_draws_nothing() {
    for step in ["0", "-5", "NaN"] {
        let mut report = Report::default();
        let p = read(&project("EPSG:2056", &plain(&format!(r#"intervalX="{step}" intervalY="{step}""#))), &mut report);
        assert_eq!(grid_of(&p), None);
        assert!(texts(&report).is_empty(), "{:?}", texts(&report));
    }
    let grids = format!("{}{}", plain(r#"intervalX="0" intervalY="0""#), plain(r#"intervalX="250" intervalY="250""#));
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &grids), &mut report);
    assert_eq!(grid_of(&p).unwrap().step, 250.0);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
}

/// QGIS still draws a zebra or line border frame for a grid of no step: said as left out; one
/// of ticks (drawn at lines it hasn't) isn't.
#[test]
fn a_grid_of_no_step_keeps_its_frame_said() {
    let frames = "its print layouts' map grids' zebra, line border and nautical frames (1)";
    for (style, said) in [("1", true), ("5", true), ("6", true), ("7", true), ("0", false), ("2", false)] {
        let mut report = Report::default();
        let p = read(&project("EPSG:2056", &plain(&format!(r#"intervalX="0" intervalY="0" gridFrameStyle="{style}""#))), &mut report);
        assert_eq!(grid_of(&p), None);
        let want: &[&str] = if said { &[frames] } else { &[] };
        assert_eq!(texts(&report), want, "{style}");
    }
}

/// QGIS's plain decimals print no degree sign, and its minutes and seconds are unpadded and
/// always written: all said; decimals with a suffix are written alike.
#[test]
fn degree_formats_written_otherwise_are_said() {
    let formats = "its print layouts' map grids' annotations by an expression, in plain decimals or in degrees and minutes (and seconds), which QGIS writes otherwise, or in degrees on a measured grid, in RustGIS's nearest format (1)";
    for (format, step, said) in
        [("0", "0.5", true), ("2", "0.5", true), ("6", "1", true), ("2", "0.0125", true), ("7", "0.0125", true), ("3", "0.5", false)]
    {
        let attrs = format!(
            r#"intervalX="{step}" intervalY="{step}" annotationFormat="{format}" annotationPrecision="{}""#,
            if format == "0" || format == "3" { "1" } else { "0" }
        );
        let mut report = Report::default();
        read(&project_at("EPSG:4326", DEGREES, &plain(&attrs)), &mut report);
        let want: &[&str] = if said { &[formats] } else { &[] };
        assert_eq!(texts(&report), want, "format {format}, step {step}");
    }
}

/// Steps finer than RustGIS draws are said; those it draws aren't.
#[test]
fn steps_finer_than_rustgis_draws_are_said() {
    let fine = "map grids finer than RustGIS draws";
    for (crs, extent, step, said) in [
        ("EPSG:2056", [2696300.0, 1261200.0, 2698000.0, 1262475.0], "10", true),
        ("EPSG:2056", [2696300.0, 1261200.0, 2698000.0, 1262475.0], "20", false),
        ("EPSG:4326", DEGREES, "0.0005", true),
        ("EPSG:4326", DEGREES, "0.005", true),
        ("EPSG:4326", DEGREES, "0.01", false),
    ] {
        let mut report = Report::default();
        let attrs = format!(r#"intervalX="{step}" intervalY="{step}" annotationFormat="3" showAnnotation="0""#);
        read(&project_at(crs, extent, &plain(&attrs)), &mut report);
        assert_eq!(texts(&report).iter().any(|t| t.contains(fine)), said, "{crs} {step}: {:?}", texts(&report));
    }
}

/// A custom system's grid reads by its PROJ string; one too long to keep, or the map's that
/// doesn't read, is said.
#[test]
fn a_grids_system_reads_by_its_proj_string() {
    let custom =
        r#"<spatialrefsys><authid>USER:100000</authid><proj4>+proj=utm +zone=32 +datum=WGS84 +units=m +no_defs</proj4></spatialrefsys>"#;
    let mut report = Report::default();
    let p = read(
        &project("EPSG:2056", &grid(r#"intervalX="1000" intervalY="1000""#, &format!("{}{TEXT}{custom}", line("0.3", "MM", "solid")))),
        &mut report,
    );
    let g = grid_of(&p).unwrap();
    assert_eq!(g.kind, GridKind::Measured);
    assert!(g.crs.as_deref().is_some_and(|c| c.starts_with("+proj=utm")), "{:?}", g.crs);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
    let unread = "coordinate system that doesn't read";
    let mut report = Report::default();
    read(&project("USER:100000", &plain("")), &mut report);
    assert!(texts(&report).iter().any(|t| t.contains(unread)), "{:?}", texts(&report));
    let long = format!(r#"<spatialrefsys><authid>EPSG:{}2056</authid></spatialrefsys>"#, "0".repeat(5000));
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &grid("", &format!("{}{TEXT}{long}", line("0.3", "MM", "solid")))), &mut report);
    assert!(grid_of(&p).unwrap().crs.as_deref().is_none_or(|c| c.chars().count() <= crate::layout::MAX_GRID_CRS));
    assert!(texts(&report).iter().any(|t| t.contains(unread)), "{:?}", texts(&report));
}

/// QGIS 3's older grids keep their annotations' font and colour as attributes: read.
#[test]
fn an_older_grids_font_is_read() {
    let older = r#"annotationFont="Sans Serif,12,-1,5,50,0,0,0,0,0" annotationFontColor="0,0,0,255""#;
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &grid(older, &line("0.3", "MM", "solid"))), &mut report);
    assert_eq!(grid_of(&p).unwrap().label_size, 12.0);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
    let mut report = Report::default();
    let red = r#"annotationFont="Georgia,8,-1,5,50,0,0,0,0,0" annotationFontColor="200,0,0,255""#;
    read(&project("EPSG:2056", &grid(red, &line("0.3", "MM", "solid"))), &mut report);
    assert_eq!(texts(&report).len(), 1, "{:?}", texts(&report));
    assert!(texts(&report)[0].contains("in a font, colour or style of their own"));
}

/// The first grid shown is the frame's; those past it, and those switched off, are said.
#[test]
fn grids_past_the_first_are_said() {
    let grids =
        format!("{}{}{}", plain(r#"show="0" intervalX="50" intervalY="50""#), plain(""), plain(r#"intervalX="100" intervalY="100""#));
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &grids), &mut report);
    assert_eq!(grid_of(&p).unwrap().step, 500.0);
    assert_eq!(
        texts(&report),
        [
            "its print layouts' map overviews and grids switched off (1)",
            "its print layouts' map grids past the first one shown on a map item, which a frame draws (1)"
        ]
    );
}

/// Sides showing latitudes or longitudes only show what crosses them; annotations up the sides
/// run vertical, and sides turned differently are said.
#[test]
fn annotation_sides_and_directions() {
    let attrs = r#"topAnnotationDisplay="1" bottomAnnotationDisplay="2" leftAnnotationDisplay="2" rightAnnotationDisplay="3" leftAnnotationDirection="1""#;
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain(attrs)), &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!(g.edges, GridEdges { top: false, bottom: true, left: false, right: false });
    // Left hidden: its direction isn't drawn, so nothing is said.
    assert_eq!(g.label_orientation, Orientation::Horizontal);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain(r#"leftAnnotationDirection="1" rightAnnotationDirection="3""#)), &mut report);
    assert_eq!(grid_of(&p).unwrap().label_orientation, Orientation::Vertical);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain(r#"leftAnnotationDirection="1" topAnnotationDirection="5""#)), &mut report);
    assert_eq!(grid_of(&p).unwrap().label_orientation, Orientation::Vertical);
    assert_eq!(texts(&report).len(), 1);
    assert!(texts(&report)[0].contains("map grids' annotations upright"), "{:?}", texts(&report));
}

/// QGIS's defaults (annotations outside, three decimals) on a measured grid: the labels are kept
/// outside (#3847); only the decimals are said.
#[test]
fn qgis_default_annotations_are_kept_outside() {
    let mut report = Report::default();
    let attrs = r#"annotationPrecision="3" leftAnnotationPosition="1" rightAnnotationPosition="1" topAnnotationPosition="1" bottomAnnotationPosition="1""#;
    let p = read(&project("EPSG:2056", &plain(attrs)), &mut report);
    assert_eq!(grid_of(&p).unwrap().label_position, LabelPosition::Outside);
    assert_eq!(texts(&report), ["its print layouts' map grids' annotations' decimals, as many as the step needs (1)"]);
}

/// Annotations inside the map stay inside, and edges that differ are said: a grid writes all its
/// labels on one side of the frame.
#[test]
fn annotations_inside_stay_inside_and_mixed_ones_are_said() {
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain("")), &mut report);
    assert_eq!(grid_of(&p).unwrap().label_position, LabelPosition::Inside);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain(r#"leftAnnotationPosition="1""#)), &mut report);
    assert_eq!(grid_of(&p).unwrap().label_position, LabelPosition::Inside);
    assert!(texts(&report)[0].contains("on some edges and inside it on others"), "{:?}", texts(&report));
}

/// Its frame and annotations alone: no lines, its ticks in its frame's pen.
#[test]
fn a_frame_only_grid_draws_ticks_in_its_pen() {
    let mut report = Report::default();
    let p =
        read(&project("EPSG:2056", &plain(r#"gridStyle="3" gridFramePenColor="200,0,0,255" gridFramePenThickness="0.5""#)), &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!((g.style, g.tick_length, g.color), (GridStyle::Ticks, 2.0, Rgba::rgb(200, 0, 0)));
    assert!((g.width - 0.5 * PT_PER_MM).abs() < 1e-9);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
    // No frame: annotations alone, without ticks.
    let p = read(&project("EPSG:2056", &plain(r#"gridStyle="3" gridFrameStyle="0""#)), &mut Report::default());
    assert_eq!(grid_of(&p).unwrap().tick_length, 0.0);
    // Ticks in a pen of their own beside lines are said.
    let mut report = Report::default();
    read(&project("EPSG:2056", &plain(r#"gridFramePenColor="200,0,0,255""#)), &mut report);
    assert_eq!(texts(&report), ["its print layouts' map grids' ticks in a colour or width of their own, drawn as their lines (1)"]);
}

/// What RustGIS's grid can't draw is said, each kind once a grid.
#[test]
fn what_a_grid_draws_differently_is_said() {
    let attrs = r#"gridStyle="1" gridFrameStyle="1" intervalY="0" offsetX="5" blendMode="6" rotatedTicksEnabled="1""#;
    let children = format!(
        r#"{}<text-style fontFamily="Georgia" fontSize="8" fontSizeUnit="Point" textColor="200,0,0,255"/>"#,
        line("0.3", "MM", "dash")
    );
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &grid(attrs, &children)), &mut report);
    assert_eq!(grid_of(&p).unwrap().style, GridStyle::Lines);
    let said = texts(&report);
    for part in [
        "map grids' zebra, line border and nautical frames (1)",
        "map grids of crosses or markers, drawn as lines (1)",
        "in a font, colour or style of their own",
        "lines one way only",
        "map grids' offsets",
        "map grids' lines dashed",
        "map grids' blending modes",
        "set to turn with a turned map",
    ] {
        assert!(said.iter().any(|t| t.contains(part)), "{part}: {said:?}");
    }
    assert_eq!(said.len(), 8, "{said:?}");
}

/// Ticks showing latitudes or longitudes only on a side are said.
#[test]
fn ticks_of_some_coordinates_are_said() {
    let mut report = Report::default();
    read(&project("EPSG:2056", &plain(r#"leftFrameDivisions="2""#)), &mut report);
    assert_eq!(
        texts(&report),
        ["its print layouts' map grids' ticks on some sides only, or showing some coordinates only, drawn on all four for all (1)"]
    );
    // Without ticks, divisions show nothing.
    let mut report = Report::default();
    read(&project("EPSG:2056", &plain(r#"leftFrameDivisions="2" gridFrameStyle="0""#)), &mut report);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
}

/// Ticks outside or on some sides only are drawn inside, on all four, said.
#[test]
fn ticks_outside_or_on_some_sides_are_said() {
    let mut report = Report::default();
    read(&project("EPSG:2056", &plain(r#"gridFrameStyle="3" gridFrameSideFlags="5""#)), &mut report);
    assert_eq!(
        texts(&report),
        [
            "its print layouts' map grids' ticks outside their map or across its edge, drawn inside it (1)",
            "its print layouts' map grids' ticks on some sides only, or showing some coordinates only, drawn on all four for all (1)"
        ]
    );
}

/// Hostile numbers are brought within RustGIS's, said, and never panic.
#[test]
fn hostile_grid_numbers_are_brought_within_range() {
    let attrs = r#"intervalX="1e300" intervalY="1e300" gridFrameWidth="1e9" annotationFormat="99" unit="-7" leftAnnotationDisplay="NaN" gridFrameSideFlags="x""#;
    let children = format!(r#"{}<text-style fontSize="1e9" fontSizeUnit="Point"/>"#, line("1e9", "MM", "solid"));
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &grid(attrs, &children)), &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!(g.step, 0.0, "a unit that doesn't read is fitted");
    assert_eq!(g.tick_length, crate::layout::MAX_TICK_MM);
    assert_eq!(g.width, crate::layout::MAX_GRID_WIDTH);
    assert_eq!(g.label_size, 100.0);
    let said = texts(&report);
    assert!(said.iter().any(|t| t.contains("brought within RustGIS's (1 m to 10,000 km")), "{said:?}");
    assert!(said.iter().any(|t| t.contains("annotation sizes outside 4 to 100 pt")), "{said:?}");
    // A step in map units past the widest is brought down to it.
    let mut report = Report::default();
    let p = read(&project("EPSG:2056", &plain(r#"intervalX="1e300" intervalY="1e300""#)), &mut report);
    assert_eq!(grid_of(&p).unwrap().step, crate::layout::MAX_MEASURED_STEP);
    assert_eq!(texts(&report).len(), 1, "{:?}", texts(&report));
    // A step up of none, a line width that doesn't read, a system that doesn't read, and
    // settings past QGIS's.
    let junk = r#"<spatialrefsys><proj4>+proj=nonsense</proj4></spatialrefsys>"#;
    let mut report = Report::default();
    let attrs = r#"intervalY="-5" gridStyle="9" leftAnnotationDirection="40""#;
    let p = read(&project("EPSG:2056", &grid(attrs, &format!("{}{TEXT}{junk}", line("NaN", "MM", "solid")))), &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!((g.kind, g.step), (GridKind::Measured, 500.0));
    assert!(texts(&report).iter().any(|t| t.contains("settings that don't read")), "{:?}", texts(&report));
    assert!(g.width.is_finite());
    assert!(texts(&report).iter().any(|t| t.contains("coordinate system that doesn't read")), "{:?}", texts(&report));
}

/// The corpus's grids: a measured grid as drawn (a second on its map said), and a graticule of
/// crosses with a zebra frame and annotations outside, in degrees, minutes and seconds.
#[test]
fn the_corpus_grids_come_in() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("layout-grids.qgs")).unwrap();
    let mut report = Report::default();
    let p = super::read_project(&text, &root.to_string_lossy(), &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    let l = &p.layouts[0].layout;
    let mut grids: Vec<(f64, Grid)> = l
        .elements
        .iter()
        .filter_map(|e| match &e.kind {
            ElementKind::MapFrame { grid: Some(g), .. } => Some((e.x, g.clone())),
            _ => None,
        })
        .collect();
    grids.sort_by(|a, b| a.0.total_cmp(&b.0));
    let [(_, m), (_, d)] = grids.as_slice() else { panic!("{grids:?}") };
    assert_eq!((m.kind, m.step, m.style, m.tick_length), (GridKind::Measured, 500.0, GridStyle::LinesAndTicks, 2.0));
    assert_eq!(m.crs.as_deref(), Some("EPSG:2056"));
    assert_eq!(m.edges, GridEdges { top: true, bottom: true, left: true, right: true });
    assert_eq!((d.kind, d.step, d.style), (GridKind::Graticule, 0.005, GridStyle::Lines));
    assert_eq!((d.format, d.hemisphere), (CoordFormat::Dms, true));
    assert_eq!((m.label_position, d.label_position), (LabelPosition::Inside, LabelPosition::Outside));
    assert_eq!(
        texts(&report),
        [
            "its print layouts' map overviews and grids switched off (1)",
            "its print layouts' map grids past the first one shown on a map item, which a frame draws (1)",
            "its print layouts' map grids' zebra, line border and nautical frames (1)",
            "its print layouts' map grids of crosses or markers, drawn as lines (1)",
            "its print layouts' map grids' annotations by an expression, in plain decimals or in degrees and minutes (and seconds), which QGIS writes otherwise, or in degrees on a measured grid, in RustGIS's nearest format (1)",
            "its print layouts' map grids' annotations' decimals, as many as the step needs (1)",
            "its print layouts' map grids' annotations in a font, colour or style of their own, in RustGIS's grid labels' font and colour (2)",
        ]
    );
}

/// Finer than RustGIS draws is said for a grid in a system of its own too, over its map's extent
/// in that system.
#[test]
fn steps_finer_than_rustgis_draws_are_said_across_systems() {
    let fine = "map grids finer than RustGIS draws";
    let wgs84 = r#"<spatialrefsys><authid>EPSG:4326</authid></spatialrefsys>"#;
    let utm = r#"<spatialrefsys><authid>EPSG:32632</authid></spatialrefsys>"#;
    // The 1,700 m map is about 0.022° across: 0.0001° is 220 lines, 0.0005° 45; under 0.001° is
    // drawn at it, said whatever the extent. In UTM, 10 m is 170 lines across, 20 m 85.
    for (srs, step, said) in
        [(wgs84, "0.0001", true), (wgs84, "0.0005", true), (wgs84, "0.002", false), (utm, "10", true), (utm, "20", false)]
    {
        let attrs = format!(r#"intervalX="{step}" intervalY="{step}" annotationFormat="3" showAnnotation="0""#);
        let mut report = Report::default();
        read(&project("EPSG:2056", &grid(&attrs, &format!("{}{TEXT}{srs}", line("0.3", "MM", "solid")))), &mut report);
        assert_eq!(texts(&report).iter().any(|t| t.contains(fine)), said, "{step}: {:?}", texts(&report));
    }
}

/// A custom system shifted to WGS 84 is another datum, said; one on WGS 84 itself isn't,
/// whether given as PROJ or as WKT (not collapsing to `Crs::LonLat`).
#[test]
fn a_custom_geographic_systems_datum() {
    for (proj, said) in
        [("+proj=longlat +ellps=bessel +towgs84=674.374,15.056,405.346 +no_defs", true), ("+proj=longlat +datum=WGS84 +no_defs", false)]
    {
        let srs = format!(r#"<spatialrefsys><authid>USER:100001</authid><proj4>{proj}</proj4></spatialrefsys>"#);
        let attrs = r#"intervalX="0.005" intervalY="0.005" annotationFormat="3" showAnnotation="0""#;
        let mut report = Report::default();
        let p = read(&project("EPSG:2056", &grid(attrs, &format!("{}{TEXT}{srs}", line("0.3", "MM", "solid")))), &mut report);
        assert_eq!(grid_of(&p).unwrap().kind, GridKind::Graticule);
        assert_eq!(texts(&report).iter().any(|t| t.contains("other than WGS 84")), said, "{proj}: {:?}", texts(&report));
    }
    // Custom geographic CRS on WGS 84 given as WKT (custom datum name so it parses as Custom, not
    // Crs::LonLat) does not count toward `counts.datum`; a shifted WKT still does.
    let wgs84_wkt = r#"GEOGCS["Custom WGS 84",DATUM["Custom_WGS84",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
    let shifted_wkt = r#"GEOGCS["Custom Bessel",DATUM["Custom_Bessel",SPHEROID["Bessel 1841",6377397.155,299.1528128],TOWGS84[674.374,15.056,405.346,0,0,0,0]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
    assert_ne!(rustgis_data::raster::Crs::parse(wgs84_wkt).unwrap(), rustgis_data::raster::Crs::LonLat);
    for (wkt, said) in [(wgs84_wkt, false), (shifted_wkt, true)] {
        let srs = format!(r#"<spatialrefsys><authid>USER:100001</authid><wkt>{wkt}</wkt></spatialrefsys>"#);
        let attrs = r#"intervalX="0.005" intervalY="0.005" annotationFormat="3" showAnnotation="0""#;
        let mut report = Report::default();
        let p = read(&project("EPSG:2056", &grid(attrs, &format!("{}{TEXT}{srs}", line("0.3", "MM", "solid")))), &mut report);
        assert_eq!(grid_of(&p).unwrap().kind, GridKind::Graticule);
        assert_eq!(texts(&report).iter().any(|t| t.contains("other than WGS 84")), said, "{wkt}: {:?}", texts(&report));
    }
}

/// A project in a custom system reads by its PROJ string: a page step converts, said only as one
/// on the page.
#[test]
fn a_custom_project_system_reads() {
    let text = project("EPSG:2056", &plain(r#"unit="1" intervalX="15" intervalY="15""#)).replace(
        "<authid>EPSG:2056</authid>",
        "<authid>USER:100000</authid><proj4>+proj=somerc +lat_0=46.9524055555556 +lon_0=7.43958333333333 +k_0=1 +x_0=2600000 +y_0=1200000 +ellps=bessel +towgs84=674.374,15.056,405.346,0,0,0,0 +units=m +no_defs</proj4>",
    );
    let mut report = Report::default();
    let p = read(&text, &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!((g.kind, g.step), (GridKind::Measured, 170.0));
    assert!(g.crs.as_deref().is_some_and(|c| c.starts_with("+proj=somerc")), "{:?}", g.crs);
    assert_eq!(texts(&report).len(), 1, "{:?}", texts(&report));
    assert!(texts(&report)[0].contains("spaced in millimetres or centimetres on the page"), "{:?}", texts(&report));
}

const STEPS: &str = "its print layouts' map grids with lines one way only, drawn at one step both ways (1)";

/// A step one way only draws that way's lines in QGIS: the grid is read at that step both ways,
/// said, and isn't passed over for the next one.
#[test]
fn a_step_one_way_only_is_read() {
    for (x, y) in [("0", "400"), ("400", "0"), ("-1", "400")] {
        let grids = format!("{}{}", plain(&format!(r#"intervalX="{x}" intervalY="{y}""#)), plain(r#"intervalX="250" intervalY="250""#));
        let mut report = Report::default();
        let p = read(&project("EPSG:2056", &grids), &mut report);
        assert_eq!(grid_of(&p).unwrap().step, 400.0, "{x} {y}");
        assert_eq!(
            texts(&report),
            ["its print layouts' map grids past the first one shown on a map item, which a frame draws (1)", STEPS],
            "{x} {y}"
        );
    }
}

/// A grid whose map's system doesn't read is drawn by its map's extent as it is: how fine it
/// draws is told from that; one in a system of its own that the extent can't be converted to
/// says it went unchecked.
#[test]
fn fineness_with_a_system_that_doesnt_read() {
    let fine = "map grids finer than RustGIS draws";
    let unchecked = "map grids whose map's extent doesn't convert to their coordinate system, how fine they draw unchecked";
    for (step, said) in [("10", true), ("20", false)] {
        let mut report = Report::default();
        read(&project("USER:999999", &plain(&format!(r#"intervalX="{step}" intervalY="{step}""#))), &mut report);
        let t = texts(&report);
        assert_eq!(t.iter().any(|t| t.contains(fine)), said, "{step}: {t:?}");
        assert!(!t.iter().any(|t| t.contains(unchecked)), "{step}: {t:?}");
    }
    let utm = r#"<spatialrefsys><authid>EPSG:32632</authid></spatialrefsys>"#;
    let g = grid(r#"intervalX="10" intervalY="10""#, &format!("{}{TEXT}{utm}", line("0.3", "MM", "solid")));
    let mut report = Report::default();
    read(&project("USER:999999", &g), &mut report);
    let t = texts(&report);
    assert!(t.iter().any(|t| t.contains(unchecked)), "{t:?}");
    assert!(!t.iter().any(|t| t.contains(fine)), "{t:?}");
    // Its map's reading, nothing of the kind is said.
    let mut report = Report::default();
    read(&project("EPSG:2056", &g), &mut report);
    assert!(!texts(&report).iter().any(|t| t.contains(unchecked)), "{:?}", texts(&report));
}

/// A map turned a quarter shows latitudes (northings) along its top and bottom: a side's
/// latitudes or longitudes only follow them; turned otherwise, a side of one kind shows both,
/// said; facing south, as facing north.
#[test]
fn annotation_sides_on_a_turned_map() {
    let attrs = r#"topAnnotationDisplay="1" bottomAnnotationDisplay="3" leftAnnotationDisplay="3" rightAnnotationDisplay="2""#;
    let turned = |turn: &str, report: &mut Report| {
        let text = project("EPSG:2056", &plain(attrs)).replace(r#"zValue="1""#, &format!(r#"zValue="1" mapRotation="{turn}""#));
        grid_of(&read(&text, report)).unwrap().edges
    };
    let kinds = "its print layouts' map grids' annotations on a turned map's sides set to latitudes or longitudes only, showing both (1)";
    for (turn, want, said) in [
        ("0", GridEdges { top: false, bottom: false, left: false, right: false }, false),
        ("180", GridEdges { top: false, bottom: false, left: false, right: false }, false),
        ("90", GridEdges { top: true, bottom: false, left: false, right: true }, false),
        ("-90", GridEdges { top: true, bottom: false, left: false, right: true }, false),
        ("270", GridEdges { top: true, bottom: false, left: false, right: true }, false),
        ("89.9999999", GridEdges { top: true, bottom: false, left: false, right: true }, false),
        ("30", GridEdges { top: true, bottom: false, left: false, right: true }, true),
    ] {
        let mut report = Report::default();
        assert_eq!(turned(turn, &mut report), want, "{turn}");
        assert_eq!(texts(&report).contains(&kinds), said, "{turn}: {:?}", texts(&report));
    }
    // Every side showing both kinds is said at no angle.
    let mut report = Report::default();
    let text = project("EPSG:2056", &plain("")).replace(r#"zValue="1""#, r#"zValue="1" mapRotation="30""#);
    assert_eq!(grid_of(&read(&text, &mut report)).unwrap().edges, GridEdges { top: true, bottom: true, left: true, right: true });
    assert!(!texts(&report).contains(&kinds), "{:?}", texts(&report));
}

/// The same system spelled by its code and by its PROJ string is one: a page step converts.
#[test]
fn a_page_step_converts_in_its_maps_system_however_spelled() {
    let utm = "+proj=utm +zone=32 +datum=WGS84 +units=m +no_defs";
    let by_code = r#"<spatialrefsys><authid>EPSG:32632</authid></spatialrefsys>"#;
    let spelled = r#"<spatialrefsys><authid>USER:100001</authid><proj4>+proj=utm  +zone=32 +datum=WGS84 +units=m +no_defs +type=crs</proj4></spatialrefsys>"#;
    let extent = [470000.0, 5250000.0, 471700.0, 5251275.0];
    let in_map = |own: &str, report: &mut Report| {
        let g = grid(r#"unit="1" intervalX="15" intervalY="15""#, &format!("{}{TEXT}{own}", line("0.3", "MM", "solid")));
        let text = project_at("EPSG:2056", extent, &g)
            .replace("<authid>EPSG:2056</authid>", &format!("<authid>USER:100002</authid><proj4>{utm}</proj4>"));
        grid_of(&read(&text, report)).unwrap().step
    };
    for own in [by_code, spelled] {
        let mut report = Report::default();
        assert!((in_map(own, &mut report) - 170.0).abs() < 1e-9, "{own}");
        assert!(!texts(&report).iter().any(|t| t.contains("fitted to the page")), "{own}: {:?}", texts(&report));
    }
    // Another system is still another.
    let mut report = Report::default();
    assert_eq!(in_map(r#"<spatialrefsys><authid>EPSG:32631</authid></spatialrefsys>"#, &mut report), 0.0);
    assert!(texts(&report).iter().any(|t| t.contains("fitted to the page")), "{:?}", texts(&report));
}

/// Lines askew across the frame (a graticule on a projected map, a measured grid in another
/// system) may cross a side of the other kind: a side of one kind only is said; all sides of all,
/// or lines straight across, nothing.
#[test]
fn sides_of_one_kind_on_askew_lines_are_said() {
    let askew = "map grids' annotations on sides set to latitudes or longitudes only, on a map their lines cross askew, labelled as if straight: a side kept shows both kinds, one left off neither";
    let wgs84 = r#"<spatialrefsys><authid>EPSG:4326</authid></spatialrefsys>"#;
    let utm = r#"<spatialrefsys><authid>EPSG:32632</authid></spatialrefsys>"#;
    let sides = r#"topAnnotationDisplay="2" leftAnnotationDisplay="1" annotationFormat="3" annotationPrecision="2" intervalX="0.01" intervalY="0.01""#;
    let with = |attrs: &str, srs: &str| grid(attrs, &format!("{}{TEXT}{srs}", line("0.3", "MM", "solid")));
    for (crs, extent, g, said) in [
        ("EPSG:2056", [2696300.0, 1261200.0, 2698000.0, 1262475.0], with(sides, wgs84), true),
        (
            "EPSG:2056",
            [2696300.0, 1261200.0, 2698000.0, 1262475.0],
            with(r#"annotationFormat="3" annotationPrecision="2" intervalX="0.01" intervalY="0.01""#, wgs84),
            false,
        ),
        (
            "EPSG:4326",
            DEGREES,
            with(
                r#"topAnnotationDisplay="2" leftAnnotationDisplay="1" annotationFormat="3" annotationPrecision="1" intervalX="0.5" intervalY="0.5""#,
                wgs84,
            ),
            false,
        ),
        (
            "EPSG:2056",
            [2696300.0, 1261200.0, 2698000.0, 1262475.0],
            with(r#"topAnnotationDisplay="2" leftAnnotationDisplay="1""#, utm),
            true,
        ),
        ("EPSG:2056", [2696300.0, 1261200.0, 2698000.0, 1262475.0], plain(r#"topAnnotationDisplay="2" leftAnnotationDisplay="1""#), false),
        // Mercator's graticules (Web Mercator's, however spelled, the world's) run straight.
        ("EPSG:3857", [890000.0, 5940000.0, 1060000.0, 6100000.0], with(sides, wgs84), false),
        ("EPSG:3395", [890000.0, 5900000.0, 1060000.0, 6060000.0], with(sides, wgs84), false),
        // The map's own system spelled otherwise is no other.
        (
            "EPSG:32632",
            [470000.0, 5250000.0, 471700.0, 5251275.0],
            with(
                r#"topAnnotationDisplay="2" leftAnnotationDisplay="1""#,
                r#"<spatialrefsys><authid>USER:100001</authid><proj4>+proj=utm +zone=32 +datum=WGS84 +units=m +no_defs</proj4></spatialrefsys>"#,
            ),
            false,
        ),
    ] {
        let mut report = Report::default();
        let p = read(&project_at(crs, extent, &g), &mut report);
        // Labelled as straight lines are, by the side's kind.
        assert_eq!(grid_of(&p).unwrap().edges, GridEdges { top: true, bottom: true, left: true, right: true });
        assert_eq!(texts(&report).iter().any(|t| t.contains(askew)), said, "{crs} {g}: {:?}", texts(&report));
    }
}

/// On askew lines, a top side of latitudes only is left off, as on straight ones, though parallels
/// cross it: said.
#[test]
fn a_side_left_off_on_askew_lines_is_said() {
    let wgs84 = r#"<spatialrefsys><authid>EPSG:4326</authid></spatialrefsys>"#;
    let attrs = r#"topAnnotationDisplay="1" annotationFormat="3" annotationPrecision="2" intervalX="0.01" intervalY="0.01""#;
    let g = grid(attrs, &format!("{}{TEXT}{wgs84}", line("0.3", "MM", "solid")));
    let mut report = Report::default();
    let p = read(&project_at("EPSG:2056", [2696300.0, 1261200.0, 2698000.0, 1262475.0], &g), &mut report);
    assert_eq!(grid_of(&p).unwrap().edges, GridEdges { top: false, bottom: true, left: true, right: true });
    assert!(
        texts(&report)
            .iter()
            .any(|t| t.contains("cross askew, labelled as if straight: a side kept shows both kinds, one left off neither")),
        "{:?}",
        texts(&report)
    );
    // On a map in degrees, its lines straight: nothing said.
    let mut report = Report::default();
    let p = read(&project_at("EPSG:4326", DEGREES, &g.replace("0.01", "0.5")), &mut report);
    assert_eq!(grid_of(&p).unwrap().edges, GridEdges { top: false, bottom: true, left: true, right: true });
    assert!(!texts(&report).iter().any(|t| t.contains("cross askew")), "{:?}", texts(&report));
}

/// A Web Mercator map spelled as its PROJ string draws a graticule straight: nothing said.
#[test]
fn a_graticule_on_a_mercator_map_spelled_as_proj_is_straight() {
    let wgs84 = r#"<spatialrefsys><authid>EPSG:4326</authid></spatialrefsys>"#;
    let sides = r#"topAnnotationDisplay="2" leftAnnotationDisplay="1" annotationFormat="3" annotationPrecision="2" intervalX="0.01" intervalY="0.01""#;
    let g = grid(sides, &format!("{}{TEXT}{wgs84}", line("0.3", "MM", "solid")));
    let merc = "+proj=merc +a=6378137 +b=6378137 +lat_ts=0 +lon_0=0 +x_0=0 +y_0=0 +k=1 +units=m +nadgrids=@null +no_defs";
    let text = project_at("EPSG:2056", [890000.0, 5940000.0, 1060000.0, 6100000.0], &g)
        .replace("<authid>EPSG:2056</authid>", &format!("<authid>USER:100003</authid><proj4>{merc}</proj4>"));
    let mut report = Report::default();
    read(&text, &mut report);
    assert!(!texts(&report).iter().any(|t| t.contains("cross askew")), "{:?}", texts(&report));
}

/// No step up is drawn at the step across, said; a setting past QGIS's is said once, as one
/// that doesn't read, and annotations' settings only when it shows them.
#[test]
fn a_missing_step_up_and_odd_settings_are_said_once() {
    let mut report = Report::default();
    read(&project("EPSG:2056", &plain(r#"intervalY="0""#)), &mut report);
    assert_eq!(texts(&report), [STEPS]);
    let mut report = Report::default();
    read(&project("EPSG:2056", &plain(r#"leftAnnotationPosition="5" topAnnotationDirection="40""#)), &mut report);
    assert_eq!(texts(&report), ["its print layouts' map grids' settings that don't read, drawn as RustGIS's (1)"]);
    let mut report = Report::default();
    read(&project("EPSG:2056", &plain(r#"showAnnotation="0" leftAnnotationPosition="5""#)), &mut report);
    assert!(texts(&report).is_empty(), "{:?}", texts(&report));
}

/// Different steps across and up are both kept (#5183): QGIS's `intervalX` between the lines that
/// run up, `intervalY` between those that run across. Nothing is said of them.
#[test]
fn different_steps_across_and_up_are_kept() {
    for (x, y, step, step_y) in [("500", "400", 500.0, Some(400.0)), ("400", "500", 400.0, Some(500.0)), ("500", "500", 500.0, None)] {
        let mut report = Report::default();
        let p = read(&project("EPSG:2056", &plain(&format!(r#"intervalX="{x}" intervalY="{y}""#))), &mut report);
        let g = grid_of(&p).unwrap();
        assert_eq!((g.step, g.step_y), (step, step_y), "{x} {y}");
        assert!(texts(&report).is_empty(), "{x} {y}: {:?}", texts(&report));
    }
    // A step on the page, each way at the map's scale: 1,700 m over 150 mm, 12 to 18 mm a metre.
    for (unit, mm) in [("1", 1.0), ("2", 10.0)] {
        let mut report = Report::default();
        let p = read(&project("EPSG:2056", &plain(&format!(r#"unit="{unit}" intervalX="10" intervalY="20""#))), &mut report);
        let g = grid_of(&p).unwrap();
        let y = g.step_y.unwrap();
        assert!(g.step >= 100.0 * mm && (y / g.step - 2.0).abs() < 1e-9, "{unit}: {} {y}", g.step);
        assert!(!texts(&report).iter().any(|t| t.contains("one step both ways")), "{:?}", texts(&report));
    }
    // A graticule's latitudes and longitudes too.
    let mut report = Report::default();
    let attrs = r#"intervalX="0.5" intervalY="0.25" annotationFormat="3" annotationPrecision="1""#;
    let p = read(&project_at("EPSG:4326", DEGREES, &plain(attrs)), &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!((g.kind, g.step, g.step_y), (GridKind::Graticule, 0.5, Some(0.25)));
    // (One decimal doesn't show the latitudes' quarters: said.)
    assert_eq!(texts(&report), ["its print layouts' map grids' annotations' decimals, as many as the step needs (1)"]);
    // On a page in a system other than its map's, fitted: one step, the difference said.
    let utm = r#"<spatialrefsys><authid>EPSG:32632</authid></spatialrefsys>"#;
    let mut report = Report::default();
    let g = grid(r#"unit="1" intervalX="10" intervalY="20""#, &format!("{}{TEXT}{utm}", line("0.3", "MM", "solid")));
    let p = read(&project("EPSG:2056", &g), &mut report);
    let g = grid_of(&p).unwrap();
    assert_eq!((g.step, g.step_y), (0.0, None));
    assert_eq!(
        texts(&report),
        [
            "its print layouts' map grids fitted to the page, or spaced on it in a coordinate system other than their map's, given a step of RustGIS's to fit (1)"
        ]
    );
}

/// Each step is brought within RustGIS's limits and judged too fine on its own.
#[test]
fn each_of_two_steps_is_limited_and_judged() {
    let brought = "brought within RustGIS's";
    let fine = "map grids finer than RustGIS draws";
    let said = |crs: &str, extent, attrs: &str| {
        let mut report = Report::default();
        let p = read(&project_at(crs, extent, &plain(attrs)), &mut report);
        let g = grid_of(&p).unwrap();
        let has = |part: &str| texts(&report).iter().any(|t| t.contains(part));
        ((g.step, g.step_y), has(brought), has(fine))
    };
    let metres = [2696300.0, 1261200.0, 2698000.0, 1262475.0];
    let lv95 = |attrs| said("EPSG:2056", metres, attrs);
    assert_eq!(lv95(r#"intervalX="500" intervalY="1e300""#), ((500.0, Some(crate::layout::MAX_MEASURED_STEP)), true, false));
    assert_eq!(lv95(r#"intervalX="1e300" intervalY="500""#), ((crate::layout::MAX_MEASURED_STEP, Some(500.0)), true, false));
    assert_eq!(lv95(r#"intervalX="500" intervalY="0.5""#), ((500.0, Some(crate::layout::MIN_MEASURED_STEP)), true, true));
    // Both past the widest are one step once brought within it.
    assert_eq!(lv95(r#"intervalX="1e300" intervalY="1e200""#), ((crate::layout::MAX_MEASURED_STEP, None), true, false));
    // Over 100 lines across one way only: 10 m over 1,700 m.
    assert_eq!(lv95(r#"intervalX="500" intervalY="10""#), ((500.0, Some(10.0)), false, true));
    assert_eq!(lv95(r#"intervalX="10" intervalY="500""#), ((10.0, Some(500.0)), false, true));
    // A graticule: longitudes are cut past 200, latitudes on their own budget past 400, over
    // 1.5° by 1°.
    let deg = |attrs| said("EPSG:4326", DEGREES, attrs);
    assert_eq!(deg(r#"intervalX="0.5" intervalY="0.004""#), ((0.5, Some(0.004)), false, false), "251 latitudes");
    assert_eq!(deg(r#"intervalX="0.5" intervalY="0.002""#), ((0.5, Some(0.002)), false, true), "501 latitudes");
    assert_eq!(deg(r#"intervalX="0.005" intervalY="0.5""#), ((0.005, Some(0.5)), false, true), "301 longitudes");
    assert_eq!(deg(r#"intervalX="0.5" intervalY="100""#), ((0.5, Some(crate::layout::MAX_GRATICULE_STEP)), true, false));
    // Endpoint tolerance matches the renderer: an upper bound within step * 1e-9 of the 201st line
    // counts as past 200 longitudes.
    assert_eq!(
        said("EPSG:4326", [0.0, 0.0, 1.999_999_999_999, 1.0], r#"intervalX="0.01" intervalY="0.5""#),
        ((0.01, Some(0.5)), false, true)
    );
    assert_eq!(said("EPSG:4326", [0.0, 0.0, 1.99, 1.0], r#"intervalX="0.01" intervalY="0.5""#), ((0.01, Some(0.5)), false, false));
    // A positive page step whose conversion underflows to 0.0 still clamps to the minimum rather
    // than becoming 0.0 or dropping the other axis.
    let small = [2_696_300.0, 1_261_200.0, 2_696_315.0, 1_261_215.0];
    assert_eq!(
        said("EPSG:2056", small, r#"unit="1" intervalX="500" intervalY="5e-324""#),
        ((50.0, Some(crate::layout::MIN_MEASURED_STEP)), true, false)
    );
    assert_eq!(
        said("EPSG:2056", small, r#"unit="1" intervalX="5e-324" intervalY="500""#),
        ((crate::layout::MIN_MEASURED_STEP, Some(50.0)), true, false)
    );
}

/// A second step that isn't a number, or is none, leaves lines one way only, as before.
#[test]
fn a_step_that_does_not_read_is_one_way_only() {
    for bad in ["0", "-400", "NaN", "inf", "junk", ""] {
        for attrs in [format!(r#"intervalX="500" intervalY="{bad}""#), format!(r#"intervalX="{bad}" intervalY="500""#)] {
            let mut report = Report::default();
            let p = read(&project("EPSG:2056", &plain(&attrs)), &mut report);
            let g = grid_of(&p).unwrap();
            assert_eq!((g.step, g.step_y), (500.0, None), "{attrs}");
            assert!(texts(&report).iter().any(|t| t.contains("lines one way only")), "{attrs}: {:?}", texts(&report));
        }
    }
}

/// QGIS writes both ways' annotations with one number of decimals, RustGIS each way's with what
/// its step needs: said when either differs.
#[test]
fn decimals_are_judged_for_each_of_two_steps() {
    let said = "annotations' decimals";
    for (x, y, precision, differs) in [
        ("500", "400", "0", false),
        ("500", "2.5", "0", true),
        ("500", "2.5", "1", true),
        ("2.5", "500", "1", true),
        ("2.5", "7.5", "1", false),
    ] {
        let mut report = Report::default();
        read(&project("EPSG:2056", &plain(&format!(r#"intervalX="{x}" intervalY="{y}" annotationPrecision="{precision}""#))), &mut report);
        assert_eq!(texts(&report).iter().any(|t| t.contains(said)), differs, "{x} {y} {precision}: {:?}", texts(&report));
    }
}
