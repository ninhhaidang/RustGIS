//! Publication arrangements, legend fitting, and map-series export.

#[cfg(not(target_arch = "wasm32"))]
use crate::common::fnv_bytes;
use crate::common::layer_fixtures::grid_fgb;
use crate::common::layout_notices::legend_said;
use crate::common::raster_fixture::dem_b64;
use crate::common::{NO_CLASS_LABELS, NO_HIDDEN_CLASSES, four_layer_world, isolate, new_session, world};
use rustgis_engine::{Project, Session};
use serde_json::{Value, json};

static NO_PATCHES: rustgis_map::layout::LegendPatches = rustgis_map::layout::LegendPatches::NONE;

/// The size in mm of the legend `asked` of the frame `frame` of the first layout in one to six
/// columns, measured as the page and the notices measure it.
fn legend_sizes(s: &mut Session, frame: u32, asked: &rustgis_engine::render::layout::LegendAsked) -> [(f64, f64); 6] {
    use rustgis_map::layout::ElementKind;
    let (map, center, scale) = match &s.project.layouts[0].element(frame).unwrap().kind {
        ElementKind::MapFrame { map, center, scale, .. } => (map.clone(), *center, *scale),
        k => panic!("{k:?}"),
    };
    let map = s.project.maps.iter_mut().find(|m| m.name.eq_ignore_ascii_case(&map)).unwrap();
    let at = rustgis_engine::render::layout::frame_render_scale(map, center, scale);
    rustgis_engine::render::layout::legend_sizes_asked_mm(map, at, asked).unwrap()
}

/// A title that wraps to a legend's box takes the rows' room (#3129): the legend whose box held
/// its rows under a title of one line says what it loses when its title is made long, as it would
/// when its rows grew, and says nothing for a title that fits in a line.
#[test]
fn a_legend_titled_past_its_box_says_the_rows_the_wrapped_title_takes() {
    use std::collections::BTreeMap;
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let labels = BTreeMap::new();
    let asked = rustgis_engine::render::layout::LegendAsked {
        all_classes: true,
        hide_other: false,
        show_no_data: false,
        layer_names: true,
        text_size: 9.0,
        exclude: &[],
        layer_order: &[],
        column_breaks: &[],
        labels: &labels,
        class_labels: &NO_CLASS_LABELS,
        hidden_classes: &NO_HIDDEN_CLASSES,
        headings: &[],
        class_details: None,
        patches: &NO_PATCHES,
        show_counts: false,
        one_row: false,
        patch: (16.0, 9.0),
        scaling: Default::default(),
        sizes: Default::default(),
        font: Default::default(),
        styles: Default::default(),
        wrap: None,
        ground: None,
    };
    let rows = legend_sizes(&mut s, frame, &asked)[0];
    let title = rustgis_engine::render::layout::legend_title_mm(9.0);
    let mark = s.notice_mark();
    let added = json!({"kind": "legend", "allClasses": true, "columns": 1, "title": "Key", "x": 10, "y": 10, "w": rows.0 + 5.0, "h": title + rows.1 + 0.5});
    let id = s.run("layout.addElement", &added).unwrap()["element"].clone();
    assert_eq!(legend_said(&s, mark), Vec::<String>::new());
    let long = "A very long legend title that is much wider than the legend itself";
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "title": long})).unwrap();
    assert_eq!(legend_said(&s, mark), ["the legend lists more than fits its box: its last rows or the ends of long labels are left out"]);
    // Back to a title of one line, it fits again; and a box that is taller holds the long one.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "title": "Key"})).unwrap();
    assert_eq!(legend_said(&s, mark), Vec::<String>::new());
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "title": long, "h": 200.0})).unwrap();
    assert_eq!(legend_said(&s, mark), Vec::<String>::new());
}

/// A legend of default settings says what its box loses when it is added, when its box is made
/// smaller, and in every export, with the loss code; one whose box holds its rows says nothing.
#[test]
fn a_default_legend_in_too_small_a_box_says_what_it_leaves_out() {
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    for e in s.project.layouts[0].elements.iter_mut().filter(|e| matches!(e.kind, rustgis_map::layout::ElementKind::Legend { .. })) {
        e.visible = false;
    }
    let cut = "the legend lists more than fits its box: its last rows or the ends of long labels are left out";
    let mark = s.notice_mark();
    let legend = json!({"kind": "legend", "x": 10, "y": 10, "w": 120, "h": 190});
    let id = s.run("layout.addElement", &legend).unwrap()["element"].clone();
    rustgis_engine::cmd::layout::layout_png(&mut s, 0, 48.0, None).unwrap();
    assert_eq!(legend_said(&s, mark), Vec::<String>::new(), "it fits");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": 12})).unwrap();
    assert_eq!(legend_said(&s, mark), [cut]);
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "legend", "x": 150, "y": 10, "w": 120, "h": 12})).unwrap();
    assert_eq!(legend_said(&s, mark), [cut]);
    // One column only too narrow for its labels draws them past its box: it isn't said to leave
    // anything out.
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "legend", "columns": 1, "x": 150, "y": 10, "w": 15, "h": 190})).unwrap();
    assert_eq!(legend_said(&s, mark), ["the legend lists more than fits its box's width: the ends of long labels run past it"]);
    let mark = s.notice_mark();
    rustgis_engine::cmd::layout::layout_png(&mut s, 0, 48.0, None).unwrap();
    let said: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains(cut)).cloned().collect();
    assert!(said.len() == 1 && said[0].text.starts_with("2 legends ("), "{said:?}");
    assert_eq!(said[0].loss(), Some(rustgis_data::loss::LossCode::ChangedCut));
    // Added with no box given, its default one is checked too.
    for i in 0..40 {
        s.run("layer.addDataText", &json!({"fileName": format!("extra{i}.csv"), "text": "lon,lat\n1,2\n"})).unwrap();
    }
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "legend"})).unwrap();
    assert_eq!(legend_said(&s, mark), [cut]);
    // A label longer than its box is drawn past it whole: an export says no row is left out.
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    s.project.layouts[0].elements.retain(|e| !matches!(e.kind, rustgis_map::layout::ElementKind::Legend { .. }));
    s.run("layout.addElement", &json!({"kind": "legend", "x": 10, "y": 10, "w": 12, "h": 190})).unwrap();
    let mark = s.notice_mark();
    rustgis_engine::cmd::layout::layout_png(&mut s, 0, 48.0, None).unwrap();
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains(cut)));
}

/// A manual legend that overflows its box says so as it always has; the same legend set to a fit
/// that makes it fit says nothing, made a little smaller still nothing; given back manual, it says
/// so again, word for word.
#[test]
fn a_manual_legend_that_overflows_still_warns_and_a_fitted_one_does_not() {
    use std::collections::BTreeMap;
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let labels = BTreeMap::new();
    let at = |pt: f64| rustgis_engine::render::layout::LegendAsked {
        all_classes: true,
        hide_other: false,
        show_no_data: false,
        layer_names: true,
        text_size: pt,
        exclude: &[],
        layer_order: &[],
        column_breaks: &[],
        one_row: false,
        labels: &labels,
        class_labels: &NO_CLASS_LABELS,
        hidden_classes: &NO_HIDDEN_CLASSES,
        headings: &[],
        class_details: None,
        patches: &NO_PATCHES,
        show_counts: false,
        sizes: Default::default(),
        patch: (16.0, 9.0),
        scaling: Default::default(),
        font: Default::default(),
        styles: Default::default(),
        wrap: None,
        ground: None,
    };
    // A box as wide as its rows at 9 points, and half-way between their heights at 9 and at 4.
    let (big, small) = (legend_sizes(&mut s, frame, &at(9.0))[0], legend_sizes(&mut s, frame, &at(4.0))[0]);
    assert!(big.1 > small.1 + 10.0, "rows enough to tell the sizes apart: {big:?} {small:?}");
    let title = rustgis_engine::render::layout::legend_title_mm(9.0);
    let h = title + (big.1 + small.1) / 2.0;
    let manual = "the legend lists more than fits its box: its last rows or the ends of long labels are left out";
    let mark = s.notice_mark();
    let added = json!({"kind": "legend", "allClasses": true, "columns": 1, "x": 10, "y": 10, "w": big.0 + 5.0, "h": h});
    let id = s.run("layout.addElement", &added).unwrap()["element"].clone();
    assert_eq!(legend_said(&s, mark), [manual]);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fit": "adjustSize"})).unwrap();
    assert_eq!(legend_said(&s, mark), Vec::<String>::new(), "it fits at a smaller size");
    // Under a fit its box is watched: smaller, it still fits, and says nothing.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": h - (big.1 - small.1) / 4.0})).unwrap();
    assert_eq!(legend_said(&s, mark), Vec::<String>::new());
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "fit": "manual"})).unwrap();
    assert_eq!(legend_said(&s, mark), [manual]);
    // And a fit given back says nothing again; under a fit, a box too small for it is said.
    s.run("layout.update", &json!({"element": id, "fit": "adjustSize"})).unwrap();
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "h": title + small.1 / 2.0})).unwrap();
    assert_eq!(
        legend_said(&s, mark),
        [
            "the legend lists more than fits its box even with its text shrunk to 4 points: its last rows or the ends of long labels are left out"
        ]
    );
}

/// A fit that can't make the legend fit, even at its smallest text and in the most columns its box
/// takes, says what it tried and what is lost, once.
#[test]
fn a_fit_that_cannot_make_a_legend_fit_says_so() {
    use std::collections::BTreeMap;
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let labels = BTreeMap::new();
    let at = |pt: f64| rustgis_engine::render::layout::LegendAsked {
        all_classes: true,
        hide_other: false,
        show_no_data: false,
        layer_names: true,
        text_size: pt,
        exclude: &[],
        layer_order: &[],
        column_breaks: &[],
        one_row: false,
        labels: &labels,
        class_labels: &NO_CLASS_LABELS,
        hidden_classes: &NO_HIDDEN_CLASSES,
        headings: &[],
        class_details: None,
        patches: &NO_PATCHES,
        show_counts: false,
        sizes: Default::default(),
        patch: (16.0, 9.0),
        scaling: Default::default(),
        font: Default::default(),
        styles: Default::default(),
        wrap: None,
        ground: None,
    };
    let (big, small) = (legend_sizes(&mut s, frame, &at(9.0)), legend_sizes(&mut s, frame, &at(4.0)));
    // A box less than half as tall as its rows in six columns at 4 points: no fit makes them fit.
    let h = small[5].1 / 2.0;
    assert!(h > 1.0, "{small:?}");
    // The most columns that fit across a box `w` wide, at the sizes `sizes`.
    let across = |sizes: &[(f64, f64); 6], w: f64| (1..=6).filter(|c| sizes[c - 1].0 <= w).max().unwrap_or(1);
    // Two columns wide at a size: wider than two of its columns, narrower than three.
    let two = |sizes: &[(f64, f64); 6]| (sizes[1].0 + sizes[2].0) / 2.0;
    let one = (big[0].0 + big[1].0) / 2.0;
    assert_eq!((across(&big, two(&big)), across(&small, two(&small)), across(&big, one)), (2, 2, 1), "{big:?} {small:?}");
    for (fit, w, expected) in [
        (
            "adjustSize",
            big[0].0 + 5.0,
            "the legend lists more than fits its box even with its text shrunk to 4 points: its last rows or the ends of long labels are left out",
        ),
        ("adjustColumns", two(&big), "the legend lists more than fits its box even in 2 columns: its last rows are left out"),
        (
            "adjustColumnsAndSize",
            two(&small),
            "the legend lists more than fits its box even in 2 columns with its text shrunk to 4 points: its last rows are left out",
        ),
        (
            "adjustColumns",
            one,
            "the legend lists more than fits its box even in one column: its last rows or the ends of long labels are left out",
        ),
    ] {
        let mark = s.notice_mark();
        s.run(
            "layout.addElement",
            &json!({"kind": "legend", "allClasses": true, "title": "", "fit": fit, "x": 10, "y": 10, "w": w, "h": h}),
        )
        .unwrap();
        assert_eq!(legend_said(&s, mark), [expected], "{fit} in {w} mm");
    }
    // Set to three columns in a box narrower than three at 9 points, and as tall as three: no
    // count of columns from three up fits across, so it stays in three, too wide, and says so.
    let (w, h) = (two(&big), big[2].1 + 5.0);
    assert!(big[2].0 > w && big[2].1 < h, "{big:?}");
    let mark = s.notice_mark();
    s.run(
        "layout.addElement",
        &json!({"kind": "legend", "allClasses": true, "title": "", "columns": 3, "fit": "adjustColumns", "x": 10, "y": 10, "w": w, "h": h}),
    )
    .unwrap();
    assert_eq!(
        legend_said(&s, mark),
        [
            "the legend's columns are wider than its box even in 3 columns: they close up, long labels run into the next, and the last column's past the box"
        ],
        "in {w} × {h} mm"
    );
}

/// A report whose pages draw layouts says, as a PDF and as a PNG of its first page, the fitted
/// legends on them that no longer fit, as a layout's export says them, each with its layout: two
/// layouts' legends sharing an id are both named, and a layout on two pages is said once. While
/// they fit, nothing is said.
#[test]
fn a_report_says_the_fitted_legends_on_its_layouts_that_no_longer_fit() {
    use std::collections::BTreeMap;
    let mut s = world();
    for name in ["Atlas A", "Atlas B"] {
        s.run("layout.new", &json!({"name": name, "page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    }
    let frame = s.project.layouts[0].first_frame().unwrap();
    let labels = BTreeMap::new();
    let at = |pt: f64| rustgis_engine::render::layout::LegendAsked {
        all_classes: true,
        hide_other: false,
        show_no_data: false,
        layer_names: true,
        text_size: pt,
        exclude: &[],
        layer_order: &[],
        column_breaks: &[],
        one_row: false,
        labels: &labels,
        class_labels: &NO_CLASS_LABELS,
        hidden_classes: &NO_HIDDEN_CLASSES,
        headings: &[],
        class_details: None,
        patches: &NO_PATCHES,
        show_counts: false,
        sizes: Default::default(),
        patch: (16.0, 9.0),
        scaling: Default::default(),
        font: Default::default(),
        styles: Default::default(),
        wrap: None,
        ground: None,
    };
    let point = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[2.35,48.85]}}]}"#;
    let added = json!({"fileName": "extra.geojson", "text": point, "name": "Extra"});
    // Its rows in one column at 4 points, and at 9, without the layer and with it.
    let (small, big) = (legend_sizes(&mut s, frame, &at(4.0))[0], legend_sizes(&mut s, frame, &at(9.0))[0]);
    s.run("layer.addDataText", &added).unwrap();
    let more = legend_sizes(&mut s, frame, &at(4.0))[0];
    s.run("layer.remove", &json!({"layer": "Extra"})).unwrap();
    assert!(more.1 > small.1, "the layer adds a row: {small:?} {more:?}");
    // Shrunk, its rows fit without the layer, and not with it.
    let title = rustgis_engine::render::layout::legend_title_mm(9.0);
    let (w, h) = (big.0.max(more.0) + 5.0, title + (small.1 + more.1) / 2.0);
    let mut ids = Vec::new();
    for (layout, name) in [("Atlas A", "Key A"), ("Atlas B", "Key B")] {
        let legend = json!({"layout": layout, "kind": "legend", "allClasses": true, "fit": "adjustSize", "x": 10, "y": 10, "w": w, "h": h});
        let id = s.run("layout.addElement", &legend).unwrap()["element"].as_u64().unwrap() as u32;
        s.run("layout.update", &json!({"layout": layout, "element": id, "name": name})).unwrap();
        ids.push(id);
    }
    assert_eq!(ids[0], ids[1], "the two layouts' legends share an id");
    let id = ids[0];
    s.run("report.new", &json!({"layer": "Countries", "name": "Atlas", "fields": ["name"], "where": "name LIKE 'F%'"})).unwrap();
    for layout in ["Atlas A", "Atlas B", "Atlas A"] {
        s.run("report.existingTemplate", &json!({"report": "Atlas", "layout": layout})).unwrap();
    }
    // What a legend's fit in its box is said to lose by the report as a PDF and as a PNG.
    let said = |s: &mut Session| -> [Vec<String>; 2] {
        [true, false].map(|pdf| {
            let mark = s.notice_mark();
            rustgis_engine::cmd::report::report_bytes(s, 0, 48.0, pdf).unwrap();
            s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|n| n.contains("the legend lists")).collect()
        })
    };
    assert_eq!(said(&mut s), [Vec::<String>::new(), Vec::new()], "they fit");
    s.run("layer.addDataText", &added).unwrap();
    let shrunk = "the legend lists more than fits its box even with its text shrunk to 4 points: its last rows or the ends of long labels are left out";
    let [pdf, png] = said(&mut s);
    assert_eq!(
        pdf,
        [format!(
            "2 legends (\"Key A\" ({id}) in \"Atlas A\" [1 row of \"Countries\"], \"Key B\" ({id}) in \"Atlas B\" [1 row of \"Countries\"]): {shrunk}"
        )]
    );
    // A PNG is the report's first page: the first layout.
    assert_eq!(png, [format!("Legend \"Key A\" ({id}) in \"Atlas A\" [1 row of \"Countries\"]: {shrunk}")]);
}

/// A legend whose fit made it fit when it was set, and no longer does once a layer is added to its
/// map, says so at export, once an export, in the words setting the fit gave, after its name and
/// id: as PNG, PDF and SVG, and as the page the Assistant is shown. Two that fail alike are one
/// notice, counted and both named; one failing otherwise is a notice of its own; a long name is
/// shortened, and an empty one, quotes or a line break in one keep the notice whole. While a legend
/// still fits, an export says nothing of it. Each is a loss; a manual legend's is said too.
#[test]
fn a_fitted_legend_that_no_longer_fits_says_so_at_export() {
    use std::collections::BTreeMap;
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let frame = s.project.layouts[0].first_frame().unwrap();
    let labels = BTreeMap::new();
    let at = |pt: f64| rustgis_engine::render::layout::LegendAsked {
        all_classes: true,
        hide_other: false,
        show_no_data: false,
        layer_names: true,
        text_size: pt,
        exclude: &[],
        layer_order: &[],
        column_breaks: &[],
        one_row: false,
        labels: &labels,
        class_labels: &NO_CLASS_LABELS,
        hidden_classes: &NO_HIDDEN_CLASSES,
        headings: &[],
        class_details: None,
        patches: &NO_PATCHES,
        show_counts: false,
        sizes: Default::default(),
        patch: (16.0, 9.0),
        scaling: Default::default(),
        font: Default::default(),
        styles: Default::default(),
        wrap: None,
        ground: None,
    };
    let point = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[2.35,48.85]}}]}"#;
    let added = json!({"fileName": "extra.geojson", "text": point, "name": "Extra"});
    // Its rows at 4 points, and at 9, without the layer and with it.
    let (small, big) = (legend_sizes(&mut s, frame, &at(4.0)), legend_sizes(&mut s, frame, &at(9.0)));
    s.run("layer.addDataText", &added).unwrap();
    let more = legend_sizes(&mut s, frame, &at(4.0))[0];
    s.run("layer.remove", &json!({"layer": "Extra"})).unwrap();
    assert_eq!(legend_sizes(&mut s, frame, &at(4.0)), small, "the layer gone, its rows are as they were");
    let small = small[0];
    assert!(more.1 > small.1, "the layer adds a row: {small:?} {more:?}");
    // As wide as any of them in one column, and as tall as its title and half-way between its rows
    // at 4 points without the layer and with it: shrunk, they fit without it, and not with it.
    let title = rustgis_engine::render::layout::legend_title_mm(9.0);
    let (w, h) = (big[0].0.max(more.0) + 5.0, title + (small.1 + more.1) / 2.0);
    // Too narrow for two columns at 9 points, so adding columns leaves it in one, too short.
    assert!(big[1].0 > w && big[0].1 > h, "{big:?}");
    let dir = std::env::temp_dir().join(format!("rustgis-unfitted-legend-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // What a legend's fit in its box is said to lose since `mark`, as it is set or at export.
    let fit_said = |s: &Session, mark: u64| -> Vec<String> {
        let lost = |n: &str| n.contains("the legend lists") || n.contains("the legend's columns");
        s.notices_since(mark).iter().map(|n| n.text.clone()).filter(|n| lost(n)).collect()
    };
    // Whether what was said of legends' boxes since `mark` is a loss where rows are left out, and
    // only there (columns that close up leave none out).
    let coded = |s: &Session, mark: u64| {
        let cut = Some(rustgis_data::loss::LossCode::ChangedCut);
        let rows = s.notices_since(mark).iter().filter(|n| n.text.contains("the legend lists")).all(|n| n.loss() == cut);
        rows && s.notices_since(mark).iter().filter(|n| n.text.contains("the legend's columns")).all(|n| n.loss().is_none())
    };
    // What each export says of the legends' boxes.
    let exports = |s: &mut Session| -> Vec<(&'static str, Vec<String>)> {
        let mut told = Vec::new();
        for ext in ["png", "pdf", "svg"] {
            let mark = s.notice_mark();
            s.run("layout.export", &json!({"path": dir.join(format!("page.{ext}")), "dpi": 48})).unwrap();
            assert!(coded(s, mark), "{ext}");
            told.push((ext, fit_said(s, mark)));
        }
        let mark = s.notice_mark();
        rustgis_engine::cmd::layout::layout_png(s, 0, 48.0, None).unwrap();
        told.push(("view", fit_said(s, mark)));
        told
    };
    // The exports that said something of them.
    let told = |s: &mut Session| exports(s).into_iter().filter(|(_, said)| !said.is_empty()).collect::<Vec<_>>();
    // A legend added in the box `w` × `h` under `fit`, named `name`: its id.
    let add = |s: &mut Session, fit: &str, (w, h): (f64, f64), name: &str| {
        let legend = json!({"kind": "legend", "allClasses": true, "fit": fit, "x": 10, "y": 10, "w": w, "h": h});
        let id = s.run("layout.addElement", &legend).unwrap()["element"].as_u64().unwrap() as u32;
        s.run("layout.update", &json!({"element": id, "name": name})).unwrap();
        id
    };
    // A long name with quotes and a line break, shortened to its first 100 characters.
    let long = format!("Key \"A\"\nsecond line {}", "x".repeat(120));
    let shortened = format!("{}…", long.chars().take(100).collect::<String>());
    let mark = s.notice_mark();
    let a = add(&mut s, "adjustSize", (w, h), &long);
    assert_eq!(fit_said(&s, mark), Vec::<String>::new(), "it fits as added");
    let said = told(&mut s);
    assert!(said.is_empty(), "still fitting, its exports say nothing of it: {said:?}");
    s.run("layer.addDataText", &added).unwrap();
    let shrunk = "the legend lists more than fits its box even with its text shrunk to 4 points: its last rows or the ends of long labels are left out";
    for (ext, said) in exports(&mut s) {
        assert_eq!(said, [format!("Legend \"{shortened}\" ({a}) [1 row of \"Countries\"]: {shrunk}")], "{ext}");
    }
    // A second that fails alike, its name empty; a third that fails otherwise; a fourth that fits.
    let b = add(&mut s, "adjustSize", (w, h), "");
    // A command given an empty name keeps the one it had; a hand-edited file can hold one.
    s.project.layouts[0].elements.iter_mut().find(|e| e.id == b).unwrap().name.clear();
    let c = add(&mut s, "adjustColumns", (w, h), "Key C");
    add(&mut s, "adjustSize", (w, big[0].1 + title + 20.0), "Roomy");
    let one = "the legend lists more than fits its box even in one column: its last rows or the ends of long labels are left out";
    for (ext, said) in exports(&mut s) {
        assert_eq!(
            said,
            [
                format!("2 legends (\"{shortened}\" ({a}) [1 row of \"Countries\"], \"\" ({b}) [1 row of \"Countries\"]): {shrunk}"),
                format!("Legend \"Key C\" ({c}) [7 rows: 1 of \"Disputed areas\", 6 of \"Countries\"]: {one}")
            ],
            "{ext}"
        );
    }
    // Made manual, their exports still say what their boxes lose, together, in the manual words.
    for id in [a, b, c] {
        s.run("layout.update", &json!({"element": id, "fit": "manual"})).unwrap();
    }
    let manual = "the legend lists more than fits its box: its last rows or the ends of long labels are left out";
    for (ext, said) in exports(&mut s) {
        assert_eq!(
            said,
            [format!(
                "3 legends (\"{shortened}\" ({a}) [7 rows: 1 of \"Disputed areas\", 6 of \"Countries\"], \"\" ({b}) [7 rows: 1 of \"Disputed areas\", 6 of \"Countries\"], \"Key C\" ({c}) [7 rows: 1 of \"Disputed areas\", 6 of \"Countries\"]): {manual}"
            )],
            "{ext}"
        );
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// What [`legend_notices_and_publications_are_as_before`] heard and laid out before legends had a
/// fit or more than three columns, in the built-in face: what each of its legends was told, in
/// turn. A one-column legend at the default size (2 and 5) is since told when its box changes too,
/// and one only too narrow (2) that its labels run past the box, not that they are left out.
#[cfg(not(target_arch = "wasm32"))]
const PINNED_LEGEND_NOTICES: [u64; 6] = [
    0x214b_b413_045f_6d4e, // 1: two columns, too narrow and too short
    0x2a03_2912_1394_bded, // 2: one column, too narrow, and too short as well once shorter
    0x98c3_7e4b_aff1_2feb, // 3: text of 20 points
    0x66ee_667f_12a6_c320, // 4: three columns that fit, then too short
    0xbeac_65b5_9e45_eda0, // 5: no-data rows, what the frame draws, and said again once shorter
    0x7010_ddb2_f99e_6f4a, // 6: three columns, too narrow only
];
/// The answer and the layout of each of its publications, in turn (updated after Proportional
/// Symbols' middle legend row switched from 0.707 to `scaled_size`'s exact `sqrt(0.5)`).
#[cfg(not(target_arch = "wasm32"))]
const PINNED_PUBLICATIONS: [u64; 3] = [
    0xb138_5d7a_cc7d_fb09, // the default: two columns
    0xe7b6_a5ec_0e9b_2709, // a panel: one column
    0xb62f_d36d_0c42_eef2, // a thesis's half page: three columns
];

/// What main says about a legend's fit in its box, word for word, as added and when made 12 mm
/// tall, case by case, and how `layout.publication` lays out the sample, its answer and its layout
/// (the legend, its column count and box included), for a legend in two, one and three columns,
/// before legends had a fit or more than three columns; in the built-in face, in a process of its
/// own.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn legend_notices_and_publications_are_as_before() {
    use rustgis_map::layout::ElementKind;
    if std::env::var_os("RUSTGIS_LEGEND_NOTICE_PIN_CHILD").is_none() {
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "publication_and_legend::legend_notices_and_publications_are_as_before", "--nocapture"])
            .env("RUSTGIS_LEGEND_NOTICE_PIN_CHILD", "1")
            .env("RUSTGIS_BUILTIN_FONTS", "1")
            .output()
            .unwrap();
        assert!(output.status.success(), "{}\n{}", String::from_utf8_lossy(&output.stdout), String::from_utf8_lossy(&output.stderr));
        assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"), "the test didn't run in the child process");
        return;
    }
    // Each hash that isn't its pinned one, named, with both values and all of them to pin.
    let mismatches = |what: &str, got: &[(String, u64)], pinned: &[u64]| {
        let mut wrong: Vec<String> = got
            .iter()
            .zip(pinned)
            .filter(|((_, g), p)| g != *p)
            .map(|((name, g), p)| format!("{what} {name}: got {g:#018x}, pinned {p:#018x}"))
            .collect();
        if got.len() != pinned.len() || !wrong.is_empty() {
            let all: Vec<String> = got.iter().map(|(name, g)| format!("{g:#018x}, // {name}")).collect();
            wrong.push(format!("{what}s, {} of {} pinned, all:\n{}", got.len(), pinned.len(), all.join("\n")));
        }
        wrong
    };
    let mut s = four_layer_world();
    s.run("layout.new", &json!({"name": "Notices", "page": "a4", "orientation": "landscape"})).unwrap();
    let mut said = Vec::new();
    for (i, p) in [
        // Too narrow and too short in two columns.
        json!({"kind": "legend", "columns": 2, "allClasses": true, "w": 30, "h": 20}),
        // One column, too narrow.
        json!({"kind": "legend", "columns": 1, "allClasses": true, "w": 15, "h": 80}),
        json!({"kind": "legend", "textSize": 20, "allClasses": true, "w": 60, "h": 30}),
        // Fits as added: said only once it is made 12 mm tall.
        json!({"kind": "legend", "columns": 3, "allClasses": true, "w": 200, "h": 150}),
        json!({"kind": "legend", "showNoData": true, "w": 40, "h": 10}),
        // Too narrow only, in three columns, as added.
        json!({"kind": "legend", "columns": 3, "allClasses": true, "w": 20, "h": 150}),
    ]
    .into_iter()
    .enumerate()
    {
        // The legend's fit, word for word: not that its box runs past the page's edge (#3389),
        // which came after.
        let fit = |n: &&rustgis_engine::Notice| !n.text.contains("mm past the page's");
        let mark = s.notice_mark();
        let id = s.run("layout.addElement", &p).unwrap()["element"].clone();
        let added: Vec<_> = s.notices_since(mark).iter().filter(fit).map(|n| n.text.clone()).collect();
        let mark = s.notice_mark();
        s.run("layout.update", &json!({"element": id, "h": 12})).unwrap();
        let updated: Vec<_> = s.notices_since(mark).iter().filter(fit).map(|n| n.text.clone()).collect();
        if i == 5 {
            assert!(added.len() == 1 && added.iter().all(|n| n.contains("close up")), "{added:?}");
        }
        said.push((format!("case {} {p}", i + 1), fnv_bytes(format!("{p}: {added:?} {updated:?}\n").as_bytes())));
    }
    let mut laid = Vec::new();
    let mut columns = Vec::new();
    for p in [json!({"sources": []}), json!({"style": "panel", "sources": []}), json!({"profile": "thesis-half", "sources": []})] {
        let mut s = four_layer_world();
        let r = s.run("layout.publication", &p).unwrap();
        let layout = s.project.layouts.last().unwrap();
        columns.extend(layout.elements.iter().find_map(|e| match &e.kind {
            ElementKind::Legend { columns, .. } => Some(*columns),
            _ => None,
        }));
        laid.push((format!("publication {p}"), fnv_bytes(format!("{r}\n{}\n", serde_json::to_string(layout).unwrap()).as_bytes())));
    }
    // The sample's publications lay their legend in two columns (the default), one (a panel) and
    // three (a thesis's half page).
    assert_eq!(columns, [2, 1, 3]);
    let mut wrong = mismatches("notice", &said, &PINNED_LEGEND_NOTICES);
    wrong.extend(mismatches("publication", &laid, &PINNED_PUBLICATIONS));
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// A colorbar shows a raster's colour scale on a layout (#326): added and edited through
/// commands, checked against the frame's map, and saved with the layout.
#[test]
fn layout_colorbars_follow_a_raster() {
    use rustgis_map::layout::{ElementKind, Orientation, TickSide};
    let mut s = world();
    s.run("layout.new", &json!({"page": "a4", "orientation": "landscape", "template": "map"})).unwrap();
    let kind = |s: &Session, id: u32| s.project.layouts[0].element(id).unwrap().kind.clone();
    // No raster yet: it follows the top visible one once there is one.
    let id = s.run("layout.addElement", &json!({"kind": "colorbar"})).unwrap()["element"].as_u64().unwrap() as u32;
    assert!(matches!(kind(&s, id), ElementKind::Colorbar { layer: None, ticks: 5, reverse: false, .. }), "{:?}", kind(&s, id));
    // A feature layer without Graduated Colors has no scale, and the refusal says what a colorbar shows (#5197).
    let err = s.run("layout.addElement", &json!({"kind": "colorbar", "layer": "Lakes"})).unwrap_err();
    assert_eq!(err, format!("'Lakes' is drawn by a single symbol: {}", rustgis_map::layout::COLORBAR_SHOWS));
    // Countries is drawn by Graduated Colors: its colorbar shows its classes.
    let classes =
        s.run("layout.addElement", &json!({"kind": "colorbar", "layer": "Countries"})).unwrap()["element"].as_u64().unwrap() as u32;
    assert!(matches!(kind(&s, classes), ElementKind::Colorbar { layer: Some(ref l), .. } if l == "Countries"), "{:?}", kind(&s, classes));
    s.run("layout.removeElement", &json!({"element": classes})).unwrap();
    // A tick count out of range is refused, not held to 2 or 21; one in range says nothing.
    let count = s.project.layouts[0].elements.len();
    for ticks in [json!(100), json!(1e9), json!(0), json!(1), json!(3.6)] {
        let err = s.run("layout.addElement", &json!({"kind": "colorbar", "ticks": ticks})).unwrap_err();
        assert_eq!(err, "ticks is a whole number from 2 to 21", "{ticks}");
        assert!(s.run("layout.update", &json!({"element": id, "ticks": ticks})).is_err(), "{ticks}");
    }
    assert_eq!(s.project.layouts[0].elements.len(), count, "a refused colorbar isn't added");
    assert!(matches!(kind(&s, id), ElementKind::Colorbar { ticks: 5, .. }), "a refused update changes nothing");
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "ticks": 7})).unwrap();
    assert!(s.notices_since(mark).is_empty(), "{:?}", s.notices_since(mark));
    assert!(matches!(kind(&s, id), ElementKind::Colorbar { ticks: 7, .. }));
    s.run("layout.update", &json!({"element": id, "ticks": 5})).unwrap();
    s.run("layer.addDataBytes", &json!({"fileName": "dem.tif", "data": dem_b64()})).unwrap();
    let dem = s.map().layers.iter().find(|l| l.is_raster()).unwrap().name.clone();
    let named = s
        .run("layout.addElement", &json!({"kind": "colorbar", "layer": dem.to_uppercase(), "orientation": "vertical", "ticks": 21, "tickSide": "left", "reverse": true}))
        .unwrap()["element"]
        .as_u64()
        .unwrap() as u32;
    // "" follows the top raster, as in layout.update.
    let blank = s.run("layout.addElement", &json!({"kind": "colorbar", "layer": " "})).unwrap()["element"].as_u64().unwrap() as u32;
    assert!(matches!(kind(&s, blank), ElementKind::Colorbar { layer: None, .. }), "{:?}", kind(&s, blank));
    let e = s.project.layouts[0].element(named).unwrap().clone();
    assert!(e.h > e.w, "a vertical bar is tall: {} × {}", e.w, e.h);
    match &e.kind {
        ElementKind::Colorbar { layer, title, orientation, ticks, tick_side, reverse, .. } => {
            assert_eq!(layer.as_deref(), Some(dem.as_str()), "the layer's own name");
            assert_eq!(title, &dem, "titled after the layer");
            assert_eq!(
                (*orientation, *ticks, *tick_side, *reverse),
                (Orientation::Vertical, rustgis_map::layout::MAX_COLORBAR_TICKS, TickSide::Start, true)
            );
        }
        k => panic!("{k:?}"),
    }
    // Edited: a bad value changes nothing.
    for bad in [json!({"orientation": "diagonal"}), json!({"tickSide": "inside"}), json!({"layer": "Lakes"}), json!({"layer": "nope"})] {
        let mut p = bad.clone();
        p["element"] = json!(named);
        assert!(s.run("layout.update", &p).is_err(), "{bad}");
    }
    assert_eq!(s.project.layouts[0].element(named).unwrap(), &e);
    // Turned horizontal, it swaps its length and thickness; "" follows the top raster again.
    s.run(
        "layout.update",
        &json!({"element": named, "orientation": "horizontal", "title": "Elevation (m)", "ticks": 3, "tickSide": "below", "layer": ""}),
    )
    .unwrap();
    let turned = s.project.layouts[0].element(named).unwrap().clone();
    assert_eq!((turned.w, turned.h), (e.h, e.w));
    assert!(
        matches!(
            &turned.kind,
            ElementKind::Colorbar { layer: None, orientation: Orientation::Horizontal, ticks: 3, tick_side: TickSide::End, reverse: true, title, .. } if title == "Elevation (m)"
        ),
        "{:?}",
        turned.kind
    );
    // It draws the raster's ramp: the export differs from the page without it.
    let png = |s: &mut Session| rustgis_engine::cmd::layout::layout_bytes(s, 0, false, 72.0, false).unwrap();
    let with = png(&mut s);
    s.run("layout.update", &json!({"element": named, "visible": false})).unwrap();
    s.run("layout.update", &json!({"element": id, "visible": false})).unwrap();
    assert_ne!(with, png(&mut s));
    // Saved and read back, and layouts from before colorbars had their defaults read as before.
    let text = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let back: rustgis_map::layout::Layout = serde_json::from_str(&text).unwrap();
    assert_eq!(back, s.project.layouts[0]);
    let old: ElementKind = serde_json::from_str(r#"{"Colorbar":{"frame":1}}"#).unwrap();
    assert!(matches!(
        old,
        ElementKind::Colorbar { layer: None, ticks: 5, orientation: Orientation::Horizontal, tick_side: TickSide::End, reverse: false, .. }
    ));
    // Undone with the rest of the layout's edits.
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(s.project.layouts[0].element(id).map(|e| e.visible), Some(true), "undo brings it back");
}

/// Arrangements of a publication layout's surrounds (#1379): by name, corner by corner, the
/// favourite (`layout.arrangement`, kept by the app) and `best`, the default, which keeps the
/// favourite unless another keeps more surrounds in their own corners. Bad ones are refused before
/// anything changes.
#[test]
fn publication_arrangements_and_the_favourite() {
    let dir = std::env::temp_dir().join(format!("rustgis-arrangement-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let square = |name: &str, (w, so, e, n): (f64, f64, f64, f64)| {
        let path = dir.join(format!("{name}.geojson"));
        let ring = format!("[[{w},{so}],[{e},{so}],[{e},{n}],[{w},{n}],[{w},{so}]]");
        std::fs::write(
            &path,
            format!(r#"{{"type": "FeatureCollection", "features": [{{"type": "Feature", "properties": {{"name": "{name}"}}, "geometry": {{"type": "Polygon", "coordinates": [{ring}]}}}}]}}"#),
        )
        .unwrap();
        path.display().to_string()
    };
    let corner_of = |s: &Session, name: &str| {
        let l = s.project.layouts.last().unwrap();
        let frame = l.elements.iter().find(|e| e.name == "Map Frame").unwrap();
        let e = l.elements.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"));
        let (right, low) = (e.x + e.w / 2.0 > frame.x + frame.w / 2.0, e.y + e.h / 2.0 > frame.y + frame.h / 2.0);
        match (low, right) {
            (false, false) => "top left",
            (false, true) => "top right",
            (true, false) => "bottom left",
            (true, true) => "bottom right",
        }
    };
    let corners = |s: &Session| ["Locator", "North Arrow", "Legend Box", "Scale Box"].map(|n| corner_of(s, n));
    let extent = json!([0, 0, 10, 10]);
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": square("middle", (4.0, 4.0, 6.0, 6.0))})).unwrap();
    // Nothing asked: classic, as before there was a choice.
    let r = s.run("layout.publication", &json!({"extent": extent, "author": ""})).unwrap();
    assert_eq!(
        (r["arrangement"].as_str(), corners(&s)),
        (Some("classic"), ["top left", "top right", "bottom left", "bottom right"]),
        "{r}"
    );
    // By name, and corner by corner.
    let r = s.run("layout.publication", &json!({"extent": extent, "author": "", "arrangement": "legendRight"})).unwrap();
    assert_eq!(corners(&s), ["top left", "top right", "bottom right", "bottom left"], "{r}");
    let custom = json!({"locator": "bottom-left", "northArrow": "top-left", "legend": "top-right", "scaleBar": "bottom-right"});
    let r = s.run("layout.publication", &json!({"extent": extent, "author": "", "arrangement": custom})).unwrap();
    assert_eq!((r["arrangement"].as_str(), corners(&s)), (Some("custom"), ["bottom left", "top left", "top right", "bottom right"]), "{r}");
    // Corner names, like arrangement names, are read whatever their case.
    let shouted = json!({"locator": "Bottom-Left", "northArrow": "TOP-LEFT", "legend": "top-Right", "scaleBar": "bottom-right"});
    let r = s.run("layout.publication", &json!({"extent": extent, "author": "", "arrangement": shouted})).unwrap();
    assert_eq!(corners(&s), ["bottom left", "top left", "top right", "bottom right"], "{r}");
    // The favourite: shown, set, then the one the default and "favourite" take.
    let shown = s.run("layout.arrangement", &json!({})).unwrap();
    assert_eq!((shown["favourite"].as_str(), shown["corners"]["legend"].as_str()), (Some("classic"), Some("bottom-left")));
    let set = s.run("layout.arrangement", &json!({"favourite": "mirrored"})).unwrap();
    assert_eq!(set["favourite"], "mirrored");
    for p in [json!({"extent": extent, "author": ""}), json!({"extent": extent, "author": "", "arrangement": "favourite"})] {
        let r = s.run("layout.publication", &p).unwrap();
        assert_eq!(
            (r["arrangement"].as_str(), corners(&s)),
            (Some("mirrored"), ["top right", "top left", "bottom right", "bottom left"]),
            "{r}"
        );
    }
    // Refused, naming what is wrong, with nothing changed.
    let layouts = s.project.layouts.len();
    for (bad, why) in [
        (json!("tidy"), "arrangement is \"classic\""),
        (
            json!({"locator": "top-left", "northArrow": "top-left", "legend": "bottom-left", "scaleBar": "bottom-right"}),
            "a corner of its own",
        ),
        (json!({"locator": "top-left", "arrow": "top-right", "legend": "bottom-left", "scaleBar": "bottom-right"}), "not \"arrow\""),
        (json!({"locator": "top-left", "northArrow": "middle", "legend": "bottom-left", "scaleBar": "bottom-right"}), "\"northArrow\" is"),
        (json!(3), "arrangement is"),
    ] {
        let e = s.run("layout.publication", &json!({"extent": extent, "arrangement": bad})).unwrap_err();
        assert!(e.contains(why), "{bad}: {e}");
        let e = s.run("layout.arrangement", &json!({"favourite": bad})).unwrap_err();
        assert!(e.contains(why), "{bad}: {e}");
    }
    assert_eq!((s.project.layouts.len(), s.layout_favourite.as_str()), (layouts, Some("mirrored")));
    // Best: data filling the top right, where the favourite (mirrored) has the locator at home;
    // classic has its small north arrow there and moves only that, less than mirrored's locator, so
    // it wins. "favourite" keeps mirrored, the locator off the data.
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": square("corner", (5.0, 5.0, 30.0, 30.0))})).unwrap();
    s.run("layout.arrangement", &json!({"favourite": "mirrored"})).unwrap();
    let best = s.run("layout.publication", &json!({"extent": extent, "author": ""})).unwrap();
    assert_eq!(best["arrangement"], "classic", "{best}");
    assert_eq!(corner_of(&s, "Locator"), "top left", "{best}");
    let fav = s.run("layout.publication", &json!({"extent": extent, "author": "", "arrangement": "favourite"})).unwrap();
    assert_eq!(fav["arrangement"], "mirrored", "{fav}");
    assert_ne!(corner_of(&s, "Locator"), "top right", "{fav}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The legend is placed first (#1379): with data everywhere but the top right, it leaves its own
/// covered corner for the free quarter, the north arrow's, and the two don't overlap.
#[test]
fn the_legend_is_placed_before_the_smaller_surrounds() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-first-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("l.geojson");
    let square = |(w, so, e, n): (f64, f64, f64, f64)| format!("[[[{w},{so}],[{e},{so}],[{e},{n}],[{w},{n}],[{w},{so}]]]");
    std::fs::write(
        &path,
        format!(
            r#"{{"type": "FeatureCollection", "features": [{{"type": "Feature", "properties": {{}}, "geometry": {{"type": "MultiPolygon", "coordinates": [{}, {}]}}}}]}}"#,
            square((-20.0, -20.0, 30.0, 5.0)),
            square((-20.0, 5.0, 5.0, 30.0))
        ),
    )
    .unwrap();
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": path.display().to_string()})).unwrap();
    let r =
        s.run("layout.publication", &json!({"extent": [0, 0, 10, 10], "author": "", "arrangement": "classic", "locator": "none"})).unwrap();
    let l = s.project.layouts.last().unwrap();
    let rect = |name: &str| l.elements.iter().find(|e| e.name == name).map(|e| (e.x, e.y, e.w, e.h)).unwrap();
    let (frame, legend, arrow) = (rect("Map Frame"), rect("Legend Box"), rect("North Arrow"));
    let moved = r["moved"].as_array().unwrap();
    assert!(moved.contains(&json!("legend")), "{r}");
    assert!(!r["warnings"].to_string().contains("overlap"), "{r}");
    // The legend in the free quarter, the top right.
    assert!(legend.0 + legend.2 / 2.0 > frame.0 + frame.2 / 2.0 && legend.1 + legend.3 / 2.0 < frame.1 + frame.3 / 2.0, "{r}");
    // The arrow off it.
    let apart =
        legend.0 + legend.2 <= arrow.0 || arrow.0 + arrow.2 <= legend.0 || legend.1 + legend.3 <= arrow.1 || arrow.1 + arrow.3 <= legend.1;
    assert!(apart, "{r} {legend:?} {arrow:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A publication layout's surrounds keep off the map's data (#682, part 3): with a polygon filling
/// the bottom left of the frame, the surround each arrangement puts there leaves it for a free place
/// in the frame, the smallest to move winning: here the classic legend of one row (#1379); with
/// data everywhere, nothing moves and nothing is said; with none, they stay in their own corners. `"decimal": ","` gives the layout a decimal comma, which
/// `layout.page` also sets.
#[test]
fn publication_surrounds_keep_off_the_data() {
    let dir = std::env::temp_dir().join(format!("rustgis-placement-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let square = |name: &str, (w, so, e, n): (f64, f64, f64, f64)| {
        let path = dir.join(format!("{name}.geojson"));
        let ring = format!("[[{w},{so}],[{e},{so}],[{e},{n}],[{w},{n}],[{w},{so}]]");
        std::fs::write(
            &path,
            format!(r#"{{"type": "FeatureCollection", "features": [{{"type": "Feature", "properties": {{"name": "{name}"}}, "geometry": {{"type": "Polygon", "coordinates": [{ring}]}}}}]}}"#),
        )
        .unwrap();
        path.display().to_string()
    };
    let corner_of = |s: &Session, name: &str| {
        let l = s.project.layouts.last().unwrap();
        let frame = l.elements.iter().find(|e| e.name == "Map Frame").unwrap();
        let e = l.elements.iter().find(|e| e.name == name).unwrap_or_else(|| panic!("no {name}"));
        let (right, low) = (e.x + e.w / 2.0 > frame.x + frame.w / 2.0, e.y + e.h / 2.0 > frame.y + frame.h / 2.0);
        match (low, right) {
            (false, false) => "top left",
            (false, true) => "top right",
            (true, false) => "bottom left",
            (true, true) => "bottom right",
        }
    };
    let extent = json!([0, 0, 10, 10]);
    // No data in any corner: each in its own.
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": square("middle", (4.0, 4.0, 6.0, 6.0))})).unwrap();
    let r = s.run("layout.publication", &json!({"extent": extent, "author": "", "sources": []})).unwrap();
    let corners: Vec<_> = ["Locator", "North Arrow", "Legend Box", "Scale Box"].iter().map(|n| corner_of(&s, n)).collect();
    assert_eq!(corners, ["top left", "top right", "bottom left", "bottom right"], "{r}");
    assert!(r["warnings"].as_array().unwrap().is_empty() && r["moved"] == json!([]), "{r}");
    // A polygon filling the bottom left: the legend keeps out of it.
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": square("corner", (-20.0, -20.0, 5.0, 5.0))})).unwrap();
    // The coverage is drawn on the map itself, its basemap set aside meanwhile and put back.
    // Web tiles, a background like the basemap, are set aside too: they don't make every corner
    // look covered (a closed port, never asked).
    s.map_mut().basemap = rustgis_map::Basemap::Ocean;
    s.map_mut().tiles.push(rustgis_map::TileLayer::new("Streets", rustgis_map::TileKind::Raster, "http://127.0.0.1:9/{z}/{x}/{y}.png"));
    let r = s.run("layout.publication", &json!({"extent": extent, "author": "", "sources": []})).unwrap();
    assert!(s.map().basemap == rustgis_map::Basemap::Ocean && s.map().label_lock.is_none() && s.map().tiles.len() == 1);
    assert_ne!(corner_of(&s, "Legend Box"), "bottom left", "{r}");
    s.map_mut().tiles.clear();
    // Four surrounds, three free corners: the legend of one row is smaller to move than the scale
    // bar or the locator other arrangements put there, so classic wins; its legend leaves the
    // covered corner for a free place, out of the data's quarter, and nothing is left to say (#1379).
    assert_eq!((r["arrangement"].as_str(), &r["moved"]), (Some("classic"), &json!(["legend"])), "{r}");
    assert!(!r["warnings"].to_string().contains("on what the map shows"), "{r}");
    // A pale fill with no outline counts as data too: the legend leaves it the same way.
    let mut pale = new_session(Project::default());
    pale.run("layer.addData", &json!({"path": square("pale", (-20.0, -20.0, 5.0, 5.0))})).unwrap();
    pale.run("layer.color", &json!({"layer": "pale", "color": "#FAFAF5"})).unwrap();
    pale.run("layer.outline", &json!({"layer": "pale", "color": "#00000000", "width": 0})).unwrap();
    let rp = pale.run("layout.publication", &json!({"extent": extent, "author": "", "sources": []})).unwrap();
    assert_ne!(corner_of(&pale, "Legend Box"), "bottom left", "{rp}");
    s.run("layout.export", &json!({"path": dir.join("corner.png").display().to_string(), "dpi": 72})).unwrap();
    // Data everywhere (a context layer filling the frame): nowhere better, so nothing said and each
    // in its own corner.
    let mut s = new_session(Project::default());
    s.run("layer.addData", &json!({"path": square("all", (-30.0, -30.0, 40.0, 40.0))})).unwrap();
    let r = s.run("layout.publication", &json!({"extent": extent, "author": "", "sources": [], "decimal": ","})).unwrap();
    assert!(!r["warnings"].to_string().contains("on what the map shows") && r["moved"] == json!([]), "{r}");
    assert_eq!(corner_of(&s, "Legend Box"), "bottom left");
    // A decimal comma, set by the command and by layout.page; anything else refused.
    assert!(s.project.layouts.last().unwrap().decimal_comma);
    let r = s.run("layout.page", &json!({"decimal": "."})).unwrap();
    assert_eq!(r["decimal"], ".");
    assert!(!s.project.layouts.last().unwrap().decimal_comma);
    for p in [json!({"decimal": ";"}), json!({"decimal": 1})] {
        assert!(s.run("layout.page", &p).unwrap_err().contains("decimal is"), "{p}");
        assert!(s.run("layout.publication", &json!({"extent": extent, "decimal": p["decimal"]})).unwrap_err().contains("decimal is"));
    }
    s.run("layout.export", &json!({"path": dir.join("comma.png").display().to_string(), "dpi": 72})).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Context around the data is left out of a publication's legend, which a warning names (#1379):
/// a layer that only outlines its polygons, and one in one colour running on past the frame beside
/// a layer drawn by classes. A study area in one colour inside the frame is data, and stays listed,
/// and so does a context layer sharing its name. `"contextInLegend": true` lists them all; a choice
/// that isn't true or false is refused.
#[test]
fn a_publication_legend_leaves_out_context_layers() {
    let dir = std::env::temp_dir().join(format!("rustgis-legend-context-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let square = |[w, s, e, n]: [f64; 4], k: &str| {
        json!({"type": "Feature", "properties": {"k": k}, "geometry":
            {"type": "Polygon", "coordinates": [[[w, s], [e, s], [e, n], [w, n], [w, s]]]}})
    };
    let file = |name: &str, features: Vec<Value>| {
        let path = dir.join(name);
        std::fs::write(&path, json!({"type": "FeatureCollection", "features": features}).to_string()).unwrap();
        path.display().to_string()
    };
    let data = file("data.geojson", vec![square([0.0, 0.0, 5.0, 10.0], "a"), square([5.0, 0.0, 10.0, 10.0], "b")]);
    let around = file("around.geojson", vec![square([-30.0, -30.0, 40.0, 40.0], "x")]);
    let border = file("border.geojson", vec![square([1.0, 1.0, 9.0, 9.0], "x")]);
    let study = file("study.geojson", vec![square([2.0, 2.0, 4.0, 4.0], "x")]);
    let laid = |extra: Value| {
        let mut s = new_session(Project::default());
        for path in [&around, &data, &study, &border] {
            s.run("layer.addData", &json!({"path": path})).unwrap();
        }
        // The study area under the name of the context layer around: that name stays listed.
        if extra.get("mixed").is_some() {
            s.run("layer.rename", &json!({"layer": "study", "name": "around"})).unwrap();
        }
        s.run("layer.symbology", &json!({"layer": "data", "type": "unique", "field": "k"})).unwrap();
        s.run("layer.color", &json!({"layer": "border", "color": "#00000000"})).unwrap();
        let mut p = json!({"profile": "a4-portrait", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
        p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone().into_iter().filter(|(k, _)| k != "mixed"));
        let r = s.run("layout.publication", &p)?;
        let layout = s.project.layouts.last().unwrap();
        let exclude = layout
            .elements
            .iter()
            .find_map(|e| match &e.kind {
                rustgis_map::layout::ElementKind::Legend { exclude, .. } => Some(exclude.clone()),
                _ => None,
            })
            .expect("a legend");
        let said =
            r["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).find(|w| w.contains("context layer")).map(String::from);
        Ok::<_, String>((exclude, said))
    };
    let (mut exclude, said) = laid(json!({})).unwrap();
    exclude.sort();
    assert_eq!(exclude, ["around", "border"], "the context, not the data nor the study area");
    let said = said.expect("said");
    assert!(said.contains("2 context layers") && said.contains("around") && said.contains("border"), "{said}");
    let (exclude, said) = laid(json!({"mixed": true})).unwrap();
    assert_eq!(exclude, ["border"], "a name a data layer shares stays: {said:?}");
    let (exclude, said) = laid(json!({"contextInLegend": true})).unwrap();
    assert!(exclude.is_empty() && said.is_none(), "{exclude:?} {said:?}");
    // One asked to be left out isn't named: "contextInLegend" wouldn't list it.
    let (mut exclude, said) = laid(json!({"legend": {"exclude": ["Border"]}})).unwrap();
    exclude.sort();
    assert_eq!(exclude, ["around", "border"]);
    let said = said.expect("said");
    assert!(said.contains("1 context layer around the data (around)"), "{said}");
    let bad = laid(json!({"contextInLegend": "yes"})).unwrap_err();
    assert!(bad.contains("contextInLegend is true or false"), "{bad}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// Adds a land cover raster over 0–10° east and north drawn by its colour table: `classes`'
/// values, each a run of cells, named as the file names them (an empty name shows the value).
fn add_land_cover(s: &mut Session, name: &str, classes: &[(u8, &str)]) {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let (w, h) = (40usize, 40usize);
    let z: Vec<f32> = (0..w * h).map(|i| f32::from(classes[i * classes.len() / (w * h)].0)).collect();
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 0.25, pixel_height: -0.25 };
    let mut palette = vec![[0, 0, 0, 0]; 256];
    let mut names = vec![String::new(); 256];
    for (v, n) in classes {
        palette[usize::from(*v)] = [v.wrapping_mul(37), v.wrapping_mul(91), 255 - v, 255];
        names[usize::from(*v)] = (*n).to_string();
    }
    let mut r = Raster::new(name, w as u32, h as u32, vec![z], gt, Crs::LonLat, None, ColorHint::Palette(palette), "Byte").unwrap();
    r.bands[0].classes = names;
    let bytes = geotiff::write(&r, 0).unwrap();
    let mut rl = rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes);
    rl.style.renderer = rustgis_map::raster::RasterRenderer::colormap();
    rustgis_engine::cmd::raster::add_raster(s, name, rl).unwrap();
}

/// A publication of a land cover (MapBiomas clipped to a municipality: 11 classes in its colour
/// table) lists its classes in the legend instead of a colorbar, and sizes the box to them (#1679).
/// A raster on a ramp under it still gets the colorbar.
#[test]
fn a_publication_lists_a_land_covers_classes_instead_of_a_colorbar() {
    let mapbiomas = [
        (3, "Formação Florestal"),
        (4, "Formação Savânica"),
        (9, "Silvicultura"),
        (12, "Formação Campestre"),
        (15, "Pastagem"),
        (21, "Mosaico de Usos"),
        (24, "Área Urbanizada"),
        (33, "Rio, Lago e Oceano"),
        (39, "Soja"),
        (41, "Outras Lavouras Temporárias"),
        (46, "Café"),
    ];
    let mut s = new_session(Project::default());
    add_land_cover(&mut s, "Uso do solo", &mapbiomas);
    let p = json!({"profile": "a4-portrait", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
    let r = s.run("layout.publication", &p).unwrap();
    let l = s.project.layouts.last().unwrap();
    let el = |name: &str| l.elements.iter().find(|e| e.name == name);
    assert!(el("Colorbar").is_none(), "the classes are the key: {r}");
    let (bx, legend) = (el("Legend Box").unwrap().h, el("Legend").unwrap().h);
    assert!((bx - legend - 4.0).abs() < 1e-6, "{bx} {legend}: {r}");
    // Its name and 11 classes, in the columns it took.
    let row = 15.0 * 25.4 / 96.0;
    let columns = r["legendColumns"].as_f64().unwrap_or(1.0);
    assert!(legend >= (12.0 / columns).floor() * row - 1e-6, "{legend} mm in {columns}: {r}");
    assert!(!r["warnings"].to_string().contains("more than fits"), "{r}");
    let map = s.map_mut();
    let sizes = rustgis_engine::render::layout::legend_sizes_mm(map, 1e6, false, false, (&[], &Default::default())).unwrap();
    assert!((sizes[0].1 - 12.0 * row).abs() < 1e-6, "{sizes:?}");
    // A stretched raster under it: its colorbar stays, and the classes too.
    {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 0.5, pixel_height: -0.5 };
        let z: Vec<f32> = (0..400).map(|i| i as f32 * 1.5).collect();
        let dem = Raster::new("dem", 20, 20, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let bytes = rustgis_data::raster::geotiff::write(&dem, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(
            &mut s,
            "Altitude",
            rustgis_map::RasterLayer::from_bytes(dem, "dem.tif".to_string(), bytes),
        )
        .unwrap();
    }
    s.run("layer.move", &json!({"layer": "Altitude", "to": 99})).unwrap();
    // A colorbar added with the DEM to show says nothing of a placeholder.
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "colorbar"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("empty placeholder")));
    let r = s.run("layout.publication", &p).unwrap();
    let l = s.project.layouts.last().unwrap();
    let bar = l.elements.iter().find_map(|e| match &e.kind {
        rustgis_map::layout::ElementKind::Colorbar { layer, .. } => Some(layer.clone()),
        _ => None,
    });
    assert_eq!(bar, Some(Some("Altitude".to_string())), "{r}");
    assert!(l.elements.iter().any(|e| e.name == "Legend"), "{r}");
}

/// The colorbar goes to the topmost visible raster with a colour scale: an RGB composite over a
/// stretched DEM leaves it to the DEM. A colour table over more values than a legend lists gives
/// neither classes nor a colorbar, and the publication says so; one with its classes known says
/// nothing (#1679).
#[test]
fn a_publication_keys_the_raster_under_an_rgb_and_says_an_unlisted_colour_table() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    use rustgis_map::layout::ElementKind;
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 0.5, pixel_height: -0.5 };
    let add = |s: &mut Session, name: &str, r: Raster| {
        let bytes = geotiff::write(&r, 0).unwrap();
        rustgis_engine::cmd::raster::add_raster(s, name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)).unwrap();
    };
    let p = json!({"profile": "a4-portrait", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
    let bar_of = |s: &Session| {
        s.project.layouts.last().unwrap().elements.iter().find_map(|e| match &e.kind {
            ElementKind::Colorbar { layer, .. } => Some(layer.clone()),
            _ => None,
        })
    };
    // A stretched DEM under an RGB composite.
    let mut s = new_session(Project::default());
    let z: Vec<f32> = (0..400).map(|i| i as f32 * 1.5).collect();
    add(&mut s, "Altitude", Raster::new("dem", 20, 20, vec![z], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap());
    let band = |k: f32| (0..400).map(|i| (i as f32 * k) % 255.0).collect::<Vec<f32>>();
    let rgb =
        Raster::new("rgb", 20, 20, vec![band(1.0), band(2.0), band(3.0)], gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "Byte");
    add(&mut s, "Imagem", rgb.unwrap());
    assert!(s.map().layers[0].raster.as_ref().is_some_and(|r| matches!(r.style.renderer, rustgis_map::RasterRenderer::Rgb { .. })));
    let r = s.run("layout.publication", &p).unwrap();
    assert_eq!(bar_of(&s), Some(Some("Altitude".to_string())), "{r}");
    // A colour table over 300 values: no class to list, no colorbar, and a warning.
    let mut s = new_session(Project::default());
    let mut palette = vec![[0, 0, 0, 0]; 256];
    for (i, c) in palette.iter_mut().enumerate() {
        *c = [i as u8, 100, 255 - i as u8, 255];
    }
    let z: Vec<f32> = (0..400).map(|i| (i % 300) as f32).collect();
    let many = Raster::new("many", 20, 20, vec![z], gt, Crs::LonLat, None, ColorHint::Palette(palette), "UInt16").unwrap();
    assert!(many.bands[0].stats.categories.is_none());
    for name in ["Classes", "Mais classes"] {
        let mut rl = rustgis_map::RasterLayer::from_path(many.clone(), "many.tif");
        rl.style.renderer = rustgis_map::RasterRenderer::colormap();
        rustgis_engine::cmd::raster::add_raster(&mut s, name, rl).unwrap();
    }
    let said = "2 raster(s) drawn by a colour table over more values than a legend can list (over 256, or not whole numbers) have no key in the legend: Mais classes, Classes";
    let r = s.run("layout.publication", &p).unwrap();
    assert_eq!(bar_of(&s), None, "{r}");
    let warnings: Vec<String> = serde_json::from_value(r["warnings"].clone()).unwrap();
    assert_eq!(
        warnings.iter().filter(|w| w.contains("over more values than a legend")).collect::<Vec<_>>(),
        [said],
        "one, with the count: {r}"
    );
    // A colorbar with no layer has nothing to show either, and doesn't promise the legend.
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "colorbar"})).unwrap();
    let empty: Vec<String> =
        s.notices_since(mark).iter().filter(|n| n.text.contains("empty placeholder")).map(|n| n.text.clone()).collect();
    assert_eq!(
        empty,
        [
            "the colorbar has no raster with a colour scale to show, so it draws an empty placeholder: Mais classes, Classes draws a colour table over more values than a legend or a colorbar can list (over 256, or not whole numbers), so nothing keys it"
        ]
    );
    // A legend added says it too, once; told to leave one out, it names the other.
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap();
    let notices = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("over more values than a legend")).map(|n| n.text.clone()).collect()
    };
    assert_eq!(notices(&s, mark), [said]);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "exclude": ["classes"]})).unwrap();
    assert_eq!(notices(&s, mark), [said.replace("2 raster(s)", "1 raster(s)").replace(": Mais classes, Classes", ": Mais classes")]);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "exclude": ["Classes", "Mais classes"]})).unwrap();
    assert!(notices(&s, mark).is_empty(), "both left out: nothing to say");
    // Its classes known: nothing said.
    let mut s = new_session(Project::default());
    add_land_cover(&mut s, "Uso do solo", &[(3, "Floresta"), (15, "Pastagem")]);
    let r = s.run("layout.publication", &p).unwrap();
    assert!(!r["warnings"].to_string().contains("more values than a legend"), "{r}");
    assert!(!r["warnings"].to_string().contains("through an overview"), "{r}");
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "legend"})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("more values than a legend") && !n.text.contains("through an overview")));
    // A colorbar added by hand with no layer: none of the land cover's codes.
    let r = s.run("layout.addElement", &json!({"kind": "colorbar"})).unwrap();
    let colorbar = r["element"].as_u64().unwrap() as u32;
    let l = s.project.layouts.last().unwrap();
    let shown = |l: &rustgis_map::layout::Layout| match l.element(colorbar).map(|e| &e.kind) {
        Some(ElementKind::Colorbar { frame, layer, .. }) => match l.element(*frame).map(|f| &f.kind) {
            Some(ElementKind::MapFrame { map, .. }) => {
                let m = s.project.maps.iter().find(|m| m.name.eq_ignore_ascii_case(map)).unwrap();
                rustgis_map::layout::colorbar_layer(m, layer.as_deref()).map(|l| l.name.clone())
            }
            _ => panic!("no frame"),
        },
        _ => panic!("no colorbar"),
    };
    assert_eq!(shown(l), None, "the land cover's classes are in the legend, not on a colorbar");
    // It says so, once; one naming the land cover shows it, and says nothing.
    let placeholder = |s: &Session, mark| -> Vec<String> {
        s.notices_since(mark).iter().filter(|n| n.text.contains("empty placeholder")).map(|n| n.text.clone()).collect()
    };
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "colorbar"})).unwrap();
    assert_eq!(
        placeholder(&s, mark),
        [
            "the colorbar has no raster with a colour scale to show, so it draws an empty placeholder: Uso do solo is drawn by classes, which a legend lists rather than a colorbar (give \"layer\" to show its colours on one anyway)"
        ]
    );
    let mark = s.notice_mark();
    let named = s.run("layout.addElement", &json!({"kind": "colorbar", "layer": "Uso do solo"})).unwrap()["element"].clone();
    assert!(placeholder(&s, mark).is_empty());
    // Set back to no layer, it says so again.
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": named, "layer": ""})).unwrap();
    assert_eq!(placeholder(&s, mark).len(), 1, "{:?}", s.notices_since(mark));
    // Its classes read through an overview: said once, by the publication and the legend, unless the
    // land cover is left out.
    if let Some(r) = s.map_mut().layers[0].raster.as_mut().and_then(|r| r.data.as_mut()) {
        r.update("marking the test overview", |raster| raster.overview = Some((10, 10)));
    }
    let r = s.run("layout.publication", &p).unwrap();
    let warnings: Vec<String> = serde_json::from_value(r["warnings"].clone()).unwrap();
    let reduced = "1 raster(s) drawn by classes were read through an overview, so the legend lists the classes found there and may miss a rare one the map draws: Uso do solo";
    assert_eq!(warnings.iter().filter(|w| w.contains("through an overview")).collect::<Vec<_>>(), [reduced], "{r}");
    let mark = s.notice_mark();
    let id = s.run("layout.addElement", &json!({"kind": "legend"})).unwrap()["element"].as_u64().unwrap();
    let said: Vec<String> =
        s.notices_since(mark).iter().filter(|n| n.text.contains("through an overview")).map(|n| n.text.clone()).collect();
    assert_eq!(said, [reduced]);
    let mark = s.notice_mark();
    s.run("layout.update", &json!({"element": id, "exclude": ["Uso do solo"]})).unwrap();
    assert!(s.notices_since(mark).iter().all(|n| !n.text.contains("through an overview")), "left out");
}

/// A land cover with more classes than its legend's box holds: the publication says it leaves the
/// last out, and so does a legend added in a small box; five classes fit, and nothing is said
/// (#1679).
#[test]
fn a_legend_with_too_many_raster_classes_says_it_leaves_some_out() {
    let names: Vec<String> = (1..=200).map(|v| format!("Classe {v}")).collect();
    let classes: Vec<(u8, &str)> = names.iter().enumerate().map(|(i, n)| (i as u8 + 1, n.as_str())).collect();
    let publication = json!({"profile": "a4-portrait", "extent": [0, 0, 10, 10], "author": "", "locator": "none"});
    let legend = json!({"kind": "legend", "x": 10, "y": 10, "w": 60, "h": 60, "columns": 2});
    for (n, cut) in [(200, true), (5, false)] {
        let mut s = new_session(Project::default());
        add_land_cover(&mut s, "Uso do solo", &classes[..n]);
        let r = s.run("layout.publication", &publication).unwrap();
        assert_eq!(r["warnings"].to_string().contains("more than fits its box"), cut, "{n} classes: {r}");
        let mark = s.notice_mark();
        s.run("layout.addElement", &legend).unwrap();
        let said = s.notices_since(mark).iter().any(|n| n.text.contains("more than fits its box"));
        assert_eq!(said, cut, "{n} classes: {:?}", s.notices_since(mark));
    }
}

/// A smaller scale whose legend can't be measured (a streamed layer shown only there, whose file is
/// gone) isn't tried, and the result says so.
#[test]
fn a_publication_says_a_smaller_scale_whose_legend_cant_be_measured() {
    let dir = std::env::temp_dir().join(format!("rustgis-unmeasured-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (fill, gone) = (dir.join("fill.geojson"), dir.join("gone.shp"));
    let square = |w: f64, s0: f64, e: f64, n: f64| {
        json!({"type": "FeatureCollection", "features": [{"type": "Feature", "properties": {"k": "a"}, "geometry":
            {"type": "Polygon", "coordinates": [[[w, s0], [e, s0], [e, n], [w, n], [w, s0]]]}}]})
    };
    std::fs::write(&fill, square(0.0, 0.0, 15.0, 10.0).to_string()).unwrap();
    // A shapefile: its legend is read from the whole source, a chunk at a time.
    {
        use rustgis_data::{Dataset, Field, FieldType, Geometry, GeometryType, Value};
        use rustgis_geom::Coord;
        let mut d = Dataset::new("gone", GeometryType::Polygon, vec![Field::new("k", FieldType::Text)]);
        let ring = [(1.0, 1.0), (14.0, 1.0), (14.0, 9.0), (1.0, 9.0), (1.0, 1.0)];
        d.push(Some(Geometry::Polygon(vec![vec![ring.map(|(x, y)| Coord::new(x, y)).to_vec()]])), vec![Value::Text("a".into())]);
        rustgis_data::io::write_path(&d, &gone).unwrap();
    }
    let mut s = new_session(Project::default());
    for _ in 0..12 {
        s.run("layer.addData", &json!({"path": fill.display().to_string()})).unwrap();
    }
    let p = json!({"profile": "a4-landscape", "extent": [5, 4, 8.7, 6], "author": "", "locator": "none"});
    let asked = s
        .run(
            "layout.publication",
            &json!({"profile": "a4-landscape", "extent": [5, 4, 8.7, 6], "author": "", "locator": "none", "veil": false}),
        )
        .unwrap()["scale"]
        .as_f64()
        .unwrap();
    let id = s.run("layer.addData", &json!({"path": gone.display().to_string(), "stream": true, "name": "Gone"})).unwrap()["layer"]
        .as_u64()
        .unwrap();
    // Drawn by classes, which the legend reads the whole source for; shown only at scales smaller
    // than the one asked for; then its files are gone.
    s.run("layer.symbology", &json!({"layer": id, "type": "unique", "field": "k"})).unwrap();
    s.run("layer.scaleRange", &json!({"layer": id, "max": asked * 1.1})).unwrap();
    for ext in ["shp", "shx", "dbf"] {
        let _ = std::fs::remove_file(gone.with_extension(ext));
    }
    assert!(!gone.exists(), "the shapefile is gone");
    let r = s.run("layout.publication", &p).unwrap();
    let said = r["warnings"].as_array().unwrap().iter().filter_map(|w| w.as_str()).any(|w| w.contains("isn't moved or veiled at 1:"));
    assert!(said, "the scale not tried is said: {r}");
    assert!(r["warnings"].to_string().contains("can't be read through"), "and why: {r}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// A read-in-place layer can hold the whole index or only the rows in a drawing window.
#[test]
fn map_series_requires_all_index_features() {
    let path = grid_fgb("series-index", 20);
    let mut s = new_session(Project::default());
    let added = s.run("layer.addData", &json!({"path": path, "stream": true})).unwrap();
    let id = added["layer"].as_u64().unwrap() as u32;
    s.run("layout.new", &json!({"name": "Atlas"})).unwrap();
    let setup = json!({"layer": "series-index", "nameField": "i"});
    let world = rustgis_geom::Extent::WORLD_LONLAT;
    s.map_mut().layer_mut(id).unwrap().sync_source(&world, true);
    assert_eq!(s.run("layout.series", &setup).unwrap()["pages"], 400);
    let saved = s.project.layouts[0].clone();
    let text = serde_json::to_string(&s.project).unwrap();
    s.run("project.openText", &json!({"text": text})).unwrap();
    assert_eq!(s.project.layouts[0], saved);
    let corner = rustgis_geom::Extent::new(0.0, 0.0, 20.0, 20.0);
    let layer = s.map_mut().layer_mut(id).unwrap();
    layer.sync_source(&corner, true);
    assert!((1..400).contains(&layer.dataset.features.len()));
    assert!(layer.source.as_ref().unwrap().window().unwrap().complete);
    let refused = |error: String| {
        assert!(error.contains("series-index") && error.contains("Load All Features"), "{error}");
    };
    refused(s.run("layout.series", &setup).unwrap_err());
    refused(s.run("layout.seriesPage", &json!({"page": "next"})).unwrap_err());
    refused(s.run("layout.seriesRefresh", &Value::Null).unwrap_err());
    for (ext, all) in [("png", false), ("svg", false), ("pdf", false), ("pdf", true)] {
        let out = path.with_extension(ext);
        let params = json!({"path": out, "allPages": all, "dpi": 36});
        refused(s.run("layout.export", &params).unwrap_err());
        assert!(!out.exists());
        #[cfg(not(target_arch = "wasm32"))]
        refused(rustgis_engine::cmd::exports::export_start(&mut s, "layout.export", &params).err().unwrap());
    }
    refused(rustgis_engine::cmd::layout::layout_png(&mut s, 0, 36.0, None).unwrap_err());
    refused(rustgis_render::layout::series_env(&s.project.layouts[0], &s.project.maps).unwrap_err());
    let doc = rustgis_map::report::Doc::default();
    let pages = [rustgis_render::report::Page::Layout(0)];
    refused(rustgis_render::report::draw_page(&doc, &pages, 0, 36.0, &s.project.layouts, &mut s.project.maps).unwrap_err());
    refused(rustgis_render::report::pdf_page(&doc, &pages, 0, 36.0, &s.project.layouts, &mut s.project.maps).err().unwrap());
    assert_eq!(s.project.layouts[0], saved);
    let mark = s.notice_mark();
    s.run("layout.addElement", &json!({"kind": "text", "text": "{pageName} of {pages}"})).unwrap();
    let said = s.notices_since(mark);
    assert_eq!(said.iter().filter(|n| n.text.contains("Load All Features")).count(), 1, "{said:?}");
    s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().error = Some("permission denied".into());
    let error = s.run("layout.seriesPage", &json!({"page": "next"})).unwrap_err();
    assert!(error.contains("series-index") && error.contains("permission denied"), "{error}");
    assert!(!error.contains("Use Load All Features"), "{error}");
    s.map_mut().layer_mut(id).unwrap().source.as_mut().unwrap().clear_error();
    let mark = s.notice_mark();
    s.run("layer.loadAll", &json!({"layer": id})).unwrap();
    let next = s.run("layout.seriesPage", &json!({"page": "next"})).unwrap();
    assert_eq!(next["pages"], 400);
    let env = rustgis_render::layout::series_env(&s.project.layouts[0], &s.project.maps).unwrap();
    let page = env.page.unwrap();
    assert_eq!(page.number, 2);
    assert_eq!(page.name, next["name"].as_str().unwrap());
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("Load All Features")));
    let _ = std::fs::remove_file(path);
}

/// The template's element list is additive; scripts can use its IDs without reading a project.
#[test]
fn layout_creation_and_info_return_element_addresses() {
    isolate();
    let mut s = new_session(Project::default());
    let made = s.run("layout.new", &json!({"name": "Addressable"})).unwrap();
    assert_eq!(made["layout"], 0);
    assert_eq!(made["name"], "Addressable");
    let elements = made["elements"].as_array().unwrap();
    assert_eq!(elements.len(), 6);
    let title = elements.iter().find(|e| e["name"] == "Title").unwrap();
    assert_eq!(title["kind"], "text");
    s.run("layout.update", &json!({"element": title["element"], "text": "Addressed"})).unwrap();
    let info = s.run("info.project", &Value::Null).unwrap();
    assert_eq!(info["layouts"][0]["elements"], made["elements"]);
    assert_eq!(info["layouts"][0]["mapFrames"][0]["id"], 1);
    let blank = s.run("layout.new", &json!({"template": "blank"})).unwrap();
    assert_eq!(blank["elements"], json!([]));
}

/// All export formats deliver a counted notice through the real Session command path; a long
/// line inside the page is kept even outside its box, and clean exports produce no such notice.
#[test]
fn layout_exports_report_cut_text_and_clean_exports_do_not() {
    isolate();
    let dir = std::env::temp_dir().join(format!("rustgis-layout-clipping-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut s = new_session(Project::default());
    s.run("layout.new", &json!({"template": "blank", "width": 120, "height": 90})).unwrap();
    let a = s.run("layout.addElement", &json!({"kind":"text", "text":"Long title on the page", "x":110, "y":10, "w":5, "h":12})).unwrap()["element"].clone();
    let b = s
        .run("layout.addElement", &json!({"kind":"text", "text":"one\ntwo\nthree\nfour\nfive", "x":10, "y":30, "w":60, "h":2}))
        .unwrap()["element"]
        .clone();
    s.run("layout.update", &json!({"element":a, "name":"Heading"})).unwrap();
    s.run("layout.update", &json!({"element":b, "name":"Sources"})).unwrap();
    for clean in [false, true] {
        if clean {
            s.run("layout.update", &json!({"element":a, "x":10})).unwrap();
            s.run("layout.update", &json!({"element":b, "h":50})).unwrap();
        }
        for ext in ["png", "pdf", "svg"] {
            s.notices.clear();
            s.run("layout.export", &json!({"path":dir.join(format!("page.{ext}")), "dpi":48})).unwrap();
            let notes: Vec<_> = s.notices.iter().filter(|n| n.text.contains("Text is cut off")).collect();
            if clean {
                assert!(notes.is_empty(), "{ext}: {notes:?}");
            } else {
                assert_eq!(notes.len(), 1, "{ext}: {notes:?}");
                let note = &notes[0].text;
                assert!(note.contains("2 layout element(s)") && note.contains("Heading (1)") && note.contains("Sources (2)"), "{note}");
            }
        }
    }
    std::fs::remove_dir_all(dir).unwrap();
}

/// The optional legend flag survives serialization and undo, while old layouts omit it and
/// retain their appearance. Creation and updates use the same command parameter.
#[test]
fn layout_no_data_legend_is_optional_and_saved() {
    isolate();
    use rustgis_map::layout::ElementKind;
    let mut s = new_session(Project::default());
    s.run("layout.new", &Value::Null).unwrap();
    let old = serde_json::to_value(&s.project.layouts[0]).unwrap();
    assert!(old["elements"][2]["kind"]["Legend"].get("show_no_data").is_none());
    assert!(s.run("layout.addElement", &json!({"kind":"text", "showNoData":true})).unwrap_err().contains("only legends"));
    assert!(s.run("layout.update", &json!({"element":2, "showNoData":true})).unwrap_err().contains("only legends"));
    s.run("layout.update", &json!({"element":3, "showNoData":true})).unwrap();
    assert!(matches!(s.project.layouts[0].element(3).unwrap().kind, ElementKind::Legend { show_no_data: true, .. }));
    let saved = serde_json::to_string(&s.project.layouts[0]).unwrap();
    let loaded: rustgis_map::layout::Layout = serde_json::from_str(&saved).unwrap();
    assert!(matches!(loaded.element(3).unwrap().kind, ElementKind::Legend { show_no_data: true, .. }));
    s.run("edit.undo", &Value::Null).unwrap();
    assert_eq!(serde_json::to_value(&s.project.layouts[0]).unwrap(), old);
    let made = s.run("layout.addElement", &json!({"kind":"legend", "showNoData":true})).unwrap();
    assert!(matches!(
        s.project.layouts[0].element(made["element"].as_u64().unwrap() as u32).unwrap().kind,
        ElementKind::Legend { show_no_data: true, .. }
    ));
    let old: rustgis_map::layout::Layout = serde_json::from_value(old).unwrap();
    assert!(matches!(old.element(3).unwrap().kind, ElementKind::Legend { show_no_data: false, .. }));
}
