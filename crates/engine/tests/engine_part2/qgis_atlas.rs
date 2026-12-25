//! A QGIS layout's atlas imported as its layout's map series (piece 12c of #882, second part):
//! stepping through its coverage layer as it came in, its pages named by the field its page name
//! expression names, its frame on its first page; and what it can't be made of, said.

use super::{Project, Session};
use rustgis_map::layout::ElementKind;
use serde_json::json;

fn corpus() -> (String, String) {
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../map/testdata/qgis/generated/qgs/layout-atlas.qgs");
    (std::fs::read_to_string(&path).unwrap(), path.parent().unwrap().display().to_string())
}

/// The project `text` imported: the session and the answer's notes.
fn import(text: &str) -> (Session, Vec<String>) {
    let (_, dir) = corpus();
    let mut s = crate::common::new_session(Project::default());
    let answer = s.run("project.importQgis", &json!({"text": text, "dir": dir})).unwrap();
    let notes = answer["notes"].as_array().unwrap().iter().filter_map(|n| n["text"].as_str().map(String::from)).collect();
    (s, notes)
}

/// The loss codes of the notes importing `text` gives, one a note (empty for a plain note).
fn loss_codes(text: &str) -> Vec<String> {
    let (_, dir) = corpus();
    let mut s = crate::common::new_session(Project::default());
    let answer = s.run("project.importQgis", &json!({"text": text, "dir": dir})).unwrap();
    answer["notes"].as_array().unwrap().iter().map(|n| n["loss"].as_str().unwrap_or_default().to_string()).collect()
}

/// The frame `id`'s centre and scale.
fn shown(s: &Session, id: u32) -> (rustgis_geom::Coord, f64) {
    match &s.project.layouts[0].element(id).unwrap().kind {
        ElementKind::MapFrame { center, scale, .. } => (*center, *scale),
        _ => panic!("a map frame"),
    }
}

/// The corpus's atlas comes in as its layout's map series: of the polygons, its pages named by
/// their "name", its frame (the map following it, not the overview) on its first page as the
/// series shows it; it steps, and exports, and nothing of it is said.
#[test]
fn a_layouts_atlas_comes_in_as_its_map_series() {
    let (text, _) = corpus();
    let (mut s, notes) = import(&text);
    let l = &s.project.layouts[0];
    assert_eq!(l.name, "Atlas");
    let series = l.series.clone().unwrap();
    assert_eq!((series.layer.as_str(), series.name_field.as_str(), series.page), ("polygons", "name", 0));
    assert!((series.margin - 0.125).abs() < 1e-12, "{}", series.margin);
    assert!((l.element(series.frame).unwrap().x - 10.0).abs() < 1e-9);
    assert!(!notes.iter().any(|n| n.contains("atlas")), "{notes:?}");
    // Shown as the series' first page shows it: stepping to it changes nothing.
    let first = shown(&s, series.frame);
    let page = s.run("layout.seriesPage", &json!({"layout": "Atlas", "page": 0})).unwrap();
    let again = shown(&s, series.frame);
    // Zoomed to the feature and its margin: far closer than with a kilometre around it.
    let feature = s.map().layer_by_name("polygons").unwrap().rows_extent([0]);
    let w = s.project.layouts[0].element(series.frame).map(|e| (e.w, e.h)).unwrap();
    let wide = rustgis_map::layout::fit_scale(s.map(), &feature.padded(series.margin, 0.01), w.0, w.1).unwrap().1;
    assert!(first.1 < wide / 4.0, "{} {wide}", first.1);
    assert!((first.0.x - again.0.x).abs() < 1e-12 && (first.0.y - again.0.y).abs() < 1e-12 && (first.1 - again.1).abs() < 1e-6);
    let polygons = s.map().layer_by_name("polygons").unwrap().dataset.features.len();
    assert_eq!(page["pages"], json!(polygons));
    // Its next page shows its next feature, named by it.
    let next = s.run("layout.seriesPage", &json!({"layout": "Atlas", "page": "next"})).unwrap();
    assert_eq!(next["page"], json!(1));
    assert!(next["name"].as_str().is_some_and(|n| !n.is_empty() && n != "2"), "{next}");
    assert_ne!(shown(&s, series.frame).0, again.0);
    // The overview keeps QGIS's extent.
    let overview = s.project.layouts[0].elements.iter().find(|e| matches!(e.kind, ElementKind::MapFrame { .. }) && e.id != series.frame);
    assert!(overview.is_some());
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-atlas-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let pdf = dir.join("atlas.pdf");
    let exported = s.run("layout.export", &json!({"layout": "Atlas", "path": pdf.display().to_string(), "dpi": 36}));
    let written = std::fs::metadata(&pdf).map(|m| m.len()).unwrap_or(0);
    let _ = std::fs::remove_dir_all(&dir);
    exported.unwrap();
    assert!(written > 0);
}

/// Pages named by what isn't a field of the layer are named by their numbers, said; a field in
/// another case, or in double quotes, names them.
#[test]
fn an_atlas_named_by_an_expression_is_named_by_its_numbers() {
    let (text, _) = corpus();
    let named = |expr: &str| {
        let (s, notes) = import(&text.replace("pageNameExpression=\"&quot;name&quot;\"", &format!("pageNameExpression=\"{expr}\"")));
        (s.project.layouts[0].series.clone().unwrap().name_field, notes)
    };
    for expr in ["NAME", "&quot;Name&quot;"] {
        let (field, notes) = named(expr);
        assert_eq!(field, "name", "{expr}");
        assert!(!notes.iter().any(|n| n.contains("atlas")), "{expr}: {notes:?}");
    }
    let (field, notes) = named("upper(&quot;name&quot;)");
    assert_eq!(field, "");
    assert!(
        notes
            .iter()
            .any(|n| n.ends_with("atlases naming their pages by an expression or a field their layer hasn't, named by their numbers (1)")),
        "{notes:?}"
    );
}

/// An atlas of points zooms to an area around each, where QGIS keeps its map's scale: said.
#[test]
fn an_atlas_of_points_is_said() {
    let (text, _) = corpus();
    let points = text.replacen(
        "<Atlas coverageLayer=\"polygons_2ee372cc_6a9b_45e2_af29_fce2a21a82f0\"",
        "<Atlas coverageLayer=\"points_da61d07d_337a_49f1_ba0d_adc713f721de\"",
        1,
    );
    assert_ne!(points, text);
    let (s, notes) = import(&points);
    assert_eq!(s.project.layouts[0].series.as_ref().unwrap().layer, "points");
    assert!(
        notes.iter().any(|n| n.ends_with("atlases of points, zoomed to an area around each where QGIS keeps its map's scale (1)")),
        "{notes:?}"
    );
}

/// An atlas whose coverage layer didn't come in, or came in empty, is left out, said.
#[test]
fn an_atlas_of_a_layer_not_in_or_empty_is_left_out() {
    let (text, _) = corpus();
    let gone = text.replace("../data/sample.gpkg|layername=polygons", "../data/missing.gpkg|layername=polygons");
    assert_ne!(gone, text);
    let (s, notes) = import(&gone);
    assert!(s.project.layouts[0].series.is_none());
    assert!(notes.iter().any(|n| n.ends_with("atlases whose coverage layer didn't come in as a feature layer (1)")), "{notes:?}");
    // Its label, printing its page, prints a first page of one: said.
    assert!(notes.iter().any(|n| n.ends_with(&format!("{} (1)", rustgis_map::qgis::ATLAS_TEXTS_LEFT))), "{notes:?}");
    // A memory layer comes in empty, with its fields.
    let (head, tail) = text.split_once("<datasource>../data/sample.gpkg|layername=polygons</datasource>").unwrap();
    let tail = tail.replacen(r#"<provider encoding="UTF-8">ogr</provider>"#, r#"<provider encoding="UTF-8">memory</provider>"#, 1);
    let empty = format!("{head}<datasource>Polygon?crs=EPSG:2056&amp;field=name:string</datasource>{tail}");
    let (s, notes) = import(&empty);
    assert!(s.project.layouts[0].series.is_none());
    assert!(notes.iter().any(|n| n.ends_with("atlases whose coverage layer has no features (1)")), "{notes:?}");
}

/// An atlas over two pages, each with a map following it, gives each page's layout a series,
/// said as they step apart; one left out is said once, its texts on each page counted.
#[test]
fn an_atlas_over_two_pages_is_a_series_a_page_and_said_once() {
    let (text, _) = corpus();
    let map = text.split("<LayoutItem").find(|i| i.contains(r#"atlasDriven="1""#)).unwrap();
    let (map, _) = map.split_once("</LayoutItem>").unwrap();
    let second = format!("<LayoutItem{}</LayoutItem>", map.replace(r#"position="10,20,mm""#, r#"position="10,240,mm""#));
    assert!(second.contains("10,240,mm"));
    let label = r#"<LayoutItem type="65641" labelText="[% @atlas_pagename %]" position="10,225,mm" size="100,10,mm" zValue="4" halign="1" valign="32"><text-style fontSize="12" fontSizeUnit="Point" fontWeight="400" textColor="0,0,0,255"/></LayoutItem>"#;
    let two = text
        .replacen("</PageCollection>", r#"<LayoutItem type="65638" position="0,220,mm" size="297,210,mm"/></PageCollection>"#, 1)
        .replacen("</Layout>", &format!("{second}{label}</Layout>"), 1);
    let (s, notes) = import(&two);
    let series: Vec<_> = s.project.layouts.iter().map(|l| l.series.as_ref().map(|r| r.layer.clone())).collect();
    assert_eq!(series, [Some("polygons".to_string()), Some("polygons".to_string())]);
    // Each page's series steps on its own, where QGIS draws both for the same feature: said once.
    let paged = "atlases over several pages, a map series on each page stepping through their features on its own (1)";
    let atlas: Vec<_> = notes.iter().filter(|n| n.contains("atlas")).collect();
    assert!(atlas.len() == 1 && atlas[0].ends_with(paged), "{notes:?}");
    let gone = two.replace("../data/sample.gpkg|layername=polygons", "../data/missing.gpkg|layername=polygons");
    let (s, notes) = import(&gone);
    assert!(s.project.layouts.iter().all(|l| l.series.is_none()));
    assert!(notes.iter().any(|n| n.ends_with("atlases whose coverage layer didn't come in as a feature layer (1)")), "{notes:?}");
    assert!(notes.iter().any(|n| n.ends_with(&format!("{} (2)", rustgis_map::qgis::ATLAS_TEXTS_LEFT))), "{notes:?}");
    // No series landed, so none steps apart.
    assert!(!notes.iter().any(|n| n.contains("atlases over several pages")), "{notes:?}");
}

/// A series page frames its feature with its margin alone, however small, as the import does;
/// a point, with no size, 0.01° around it.
#[test]
fn a_series_page_frames_a_small_feature_with_its_margin_alone() {
    let (text, _) = corpus();
    let (mut s, _) = import(&text);
    let frame = s.project.layouts[0].series.as_ref().unwrap().frame;
    let (w, h) = s.project.layouts[0].element(frame).map(|e| (e.w, e.h)).unwrap();
    for (layer, margin) in [("polygons", 0.1), ("points", 0.1)] {
        s.run("layout.series", &json!({"layout": "Atlas", "frame": frame, "layer": layer, "margin": margin})).unwrap();
        s.run("layout.seriesPage", &json!({"layout": "Atlas", "page": 2})).unwrap();
        let plane = rustgis_map::layout::series_plane(s.map().layer_by_name(layer).unwrap(), &s.map().flat(), 2, margin);
        let (c, scale) = rustgis_map::layout::fit_scale_plane_exact(s.map(), &plane.extent, (w, h), 0.0).unwrap();
        let got = shown(&s, frame);
        assert!((got.0.x - c.x).abs() < 1e-12 && (got.0.y - c.y).abs() < 1e-12 && (got.1 - scale).abs() < 1e-6, "{layer}");
    }
}

/// A first feature too small for a frame's largest scale is shown at that scale, said; the
/// corpus's, larger, says nothing (above).
#[test]
fn an_atlas_of_a_feature_too_small_for_its_frame_is_said() {
    let (text, _) = corpus();
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-atlas-small-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    // A centimetre across, near Bern.
    let path = dir.join("tiny.geojson");
    let ring = "[[7.44,46.95],[7.4400001,46.95],[7.4400001,46.9500001],[7.44,46.9500001],[7.44,46.95]]";
    let geojson = format!(
        r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"name":"Tiny"}},"geometry":{{"type":"Polygon","coordinates":[{ring}]}}}}]}}"#
    );
    std::fs::write(&path, geojson).unwrap();
    let tiny = text.replace("../data/sample.gpkg|layername=polygons", &path.display().to_string());
    assert_ne!(tiny, text);
    let (s, notes) = import(&tiny);
    let _ = std::fs::remove_dir_all(&dir);
    let series = s.project.layouts[0].series.clone().unwrap();
    assert_eq!(shown(&s, series.frame).1, rustgis_map::layout::MIN_FRAME_SCALE);
    assert!(
        notes
            .iter()
            .any(|n| n
                .ends_with("maps following an atlas whose first feature is too small for a frame's largest scale (2:1), shown at 2:1 (1)")),
        "{notes:?}"
    );
}

/// A first feature without geometry leaves the map at its extent in QGIS, said; the corpus's
/// first feature, with one, says nothing (above).
#[test]
fn an_atlas_whose_first_feature_has_no_geometry_is_said() {
    let (text, _) = corpus();
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-atlas-unplaced-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("unplaced.geojson");
    let ring = "[[7.44,46.95],[7.45,46.95],[7.45,46.96],[7.44,46.96],[7.44,46.95]]";
    let geojson = format!(
        r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"name":"None"}},"geometry":null}},{{"type":"Feature","properties":{{"name":"Some"}},"geometry":{{"type":"Polygon","coordinates":[{ring}]}}}}]}}"#
    );
    std::fs::write(&path, geojson).unwrap();
    let unplaced = text.replace("../data/sample.gpkg|layername=polygons", &path.display().to_string());
    assert_ne!(unplaced, text);
    let (s, notes) = import(&unplaced);
    // Said with the code stepping the series says it with; the corpus, placed, gives neither code.
    let codes = loss_codes(&unplaced);
    let clean = loss_codes(&text);
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(codes.iter().filter(|c| *c == "changed.series-frame").count(), 1, "{codes:?}");
    assert!(!clean.iter().any(|c| c == "changed.series-frame" || c == "approximated.series-fit"), "{clean:?}");
    let frame = s.project.layouts[0].series.as_ref().unwrap().frame;
    // Kept where QGIS's map shows, not at the second feature.
    let second = s.map().layer_by_name("polygons").unwrap().rows_extent([1]);
    let (w, h) = s.project.layouts[0].element(frame).map(|e| (e.w, e.h)).unwrap();
    let at_second = rustgis_map::layout::fit_scale(s.map(), &second, w, h).unwrap();
    assert_ne!(shown(&s, frame).0, at_second.0);
    assert!(
        notes
            .iter()
            .any(|n| n.ends_with("atlases whose first feature has no geometry, or none the map can place, their map at its extent in QGIS until a page with one (1)")),
        "{notes:?}"
    );
}

/// A first feature of more than 20,000 places, in longitude/latitude on the project's Swiss map, is
/// fitted by the box round it, said with `approximated.series-fit`; one of a few places, drawn as it
/// is, isn't.
#[test]
fn an_atlas_whose_first_feature_is_fitted_by_its_box_is_said() {
    let (text, _) = corpus();
    let dir = std::env::temp_dir().join(format!("rustgis-qgis-atlas-boxed-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let codes = |places: usize| {
        // A square ring round Bern with `places` places along its sides.
        let side = places / 4;
        let mut ring = Vec::new();
        for k in 0..4 {
            for i in 0..side {
                let t = i as f64 / side as f64 * 0.01;
                ring.push(match k {
                    0 => (7.44 + t, 46.95),
                    1 => (7.45, 46.95 + t),
                    2 => (7.45 - t, 46.96),
                    _ => (7.44, 46.96 - t),
                });
            }
        }
        ring.push((7.44, 46.95));
        let ring: Vec<String> = ring.iter().map(|(x, y)| format!("[{x},{y}]")).collect();
        let geojson = format!(
            r#"{{"type":"FeatureCollection","features":[{{"type":"Feature","properties":{{"name":"Dense"}},"geometry":{{"type":"Polygon","coordinates":[[{}]]}}}}]}}"#,
            ring.join(",")
        );
        let path = dir.join(format!("dense-{places}.geojson"));
        std::fs::write(&path, geojson).unwrap();
        let boxed = text.replace("../data/sample.gpkg|layername=polygons", &path.display().to_string());
        assert_ne!(boxed, text);
        loss_codes(&boxed)
    };
    let limit = rustgis_map::layout::SERIES_DRAWN_MAX_VERTICES;
    let (over, few) = (codes(limit + 8), codes(100));
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(over.iter().filter(|c| *c == "approximated.series-fit").count(), 1, "{over:?}");
    assert!(!few.iter().any(|c| c == "approximated.series-fit"), "{few:?}");
}
