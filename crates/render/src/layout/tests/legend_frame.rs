//! A legend lists the classes its frame shows, not the whole layer's (#4495): each page of a map
//! series its own, and a zoomed-in or turned frame what it shows.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
use rustgis_map::layout::{fit_scale, series_extent};

/// A rectangle `w` by `h` degrees from (`x`, `y`).
fn rect(x: f64, y: f64, w: f64, h: f64) -> Geometry {
    let ring = [(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)];
    Geometry::Polygon(vec![vec![ring.map(|(x, y)| Coord::new(x, y)).to_vec()]])
}

/// The page rectangles of the issue's atlas, 0.015 by 0.01 degrees, 0.03 apart.
fn page(k: usize) -> rustgis_geom::Extent {
    let x = k as f64 * 0.03;
    rustgis_geom::Extent::new(x, 0.0, x + 0.015, 0.01)
}

/// A map of three page rectangles (`Paginas`) with one small square inside each (`Classes`), of
/// classes A, B and C, drawn by class; and a landscape A4 layout with one frame on it and its legend
/// beside it.
fn atlas() -> (Layout, [Map; 1]) {
    let mut map = Map::new("Map");
    let mut classes = Dataset::new("Classes", GeometryType::Polygon, vec![Field::new("classe", FieldType::Text)]);
    for (k, c) in ["A", "B", "C"].iter().enumerate() {
        let x = page(k).min_x + 0.005;
        classes.push(Some(rect(x, 0.003, 0.005, 0.004)), vec![Value::Text((*c).into())]);
    }
    let mut pages = Dataset::new("Paginas", GeometryType::Polygon, vec![Field::new("nome", FieldType::Text)]);
    for k in 0..3 {
        let e = page(k);
        pages.push(Some(rect(e.min_x, e.min_y, e.width(), e.height())), vec![Value::Text(format!("Page {}", k + 1))]);
    }
    let symbol = rustgis_map::Symbol::default_for(GeometryType::Polygon, 0);
    let renderer = rustgis_map::Renderer::unique(&classes, &[], "classe", rustgis_map::Ramp::Harbour, symbol).unwrap();
    let id = map.add_dataset(classes);
    map.add_dataset(pages);
    map.layers.iter_mut().find(|l| l.id == id).unwrap().renderer = renderer;
    let mut layout = Layout::new("L", 297.0, 210.0);
    let frame =
        serde_json::from_value(serde_json::json!({"MapFrame": {"map": "Map", "center": {"x": 0, "y": 0}, "scale": 1_000_000}})).unwrap();
    let frame = layout.add("Frame", (10.0, 10.0, 210.0, 140.0), frame);
    let legend = serde_json::from_value(serde_json::json!({"Legend": {"frame": frame, "title": "Legend"}})).unwrap();
    layout.add("Legend", (225.0, 10.0, 60.0, 60.0), legend);
    (layout, [map])
}

/// Puts the frame of `layout` at `center` (longitude/latitude) and 1:`scale`, turned `bearing`.
fn place(layout: &mut Layout, center: Coord, scale: f64, bearing: f64) {
    for e in &mut layout.elements {
        if let ElementKind::MapFrame { center: c, scale: s, bearing: b, .. } = &mut e.kind {
            (*c, *s, *b) = (center, scale, bearing);
        }
    }
}

/// Puts the frame of `layout` on `extent`, as a map series puts it on a page's feature.
fn fit(layout: &mut Layout, maps: &[Map], extent: &rustgis_geom::Extent) {
    let (c, s) = fit_scale(&maps[0], &series_extent(extent, 0.0), 210.0, 140.0).unwrap();
    place(layout, c, s, 0.0);
}

const ALL: [&str; 4] = ["A", "B", "C", "Paginas"];

/// Which of the class labels and layer names the legend draws on the page.
fn listed(layout: &Layout, maps: &mut [Map]) -> Vec<&'static str> {
    LINES_DRAWN.set(Some(Vec::new()));
    render(layout, maps, 36.0, &PageInfo::default()).unwrap();
    let lines = LINES_DRAWN.take().unwrap_or_default();
    ALL.into_iter().filter(|t| lines.iter().any(|(line, _)| line == t)).collect()
}

#[test]
fn each_page_of_a_series_lists_its_own_classes() {
    let (mut layout, mut maps) = atlas();
    for (k, class) in ["A", "B", "C"].into_iter().enumerate() {
        fit(&mut layout, &maps, &page(k));
        // The page's own square and the rectangle it is in, no other.
        assert_eq!(listed(&layout, &mut maps), [class, "Paginas"], "page {}", k + 1);
    }
    // Every class still with All classes.
    for e in &mut layout.elements {
        if let ElementKind::Legend { all_classes, .. } = &mut e.kind {
            *all_classes = true;
        }
    }
    assert_eq!(listed(&layout, &mut maps), ALL);
}

#[test]
fn a_frame_lists_what_it_shows_zoomed_in_turned_or_whole() {
    let (mut layout, mut maps) = atlas();
    // Every feature in the frame: every class and layer, as before.
    fit(&mut layout, &maps, &maps[0].layers[1].extent());
    assert_eq!(listed(&layout, &mut maps), ALL);
    // Inside the second square, at 1:2,000 (420 by 280 m): B and the rectangle around it.
    let b = Coord::new(page(1).min_x + 0.0075, 0.005);
    place(&mut layout, b, 2_000.0, 0.0);
    assert_eq!(listed(&layout, &mut maps), ["B", "Paginas"]);
    // Over the gap between the second and third rectangles: no layer, so no row.
    place(&mut layout, Coord::new(page(1).max_x + 0.0075, 0.005), 2_000.0, 0.0);
    assert!(listed(&layout, &mut maps).is_empty());
    // Its corner 33 m into the third square: upright, it shows the square; turned 90°, its box
    // reaches 140 m east of its centre, not the 177 m to the square.
    let corner = Coord::new(page(2).min_x + 0.005, 0.003);
    let (half_w, half_h) = (210.0 / 2.0 * 2.0 / 111_320.0, 140.0 / 2.0 * 2.0 / 110_574.0);
    let off = Coord::new(corner.x - half_w + 0.0003, corner.y - half_h + 0.0003);
    place(&mut layout, off, 2_000.0, 0.0);
    assert_eq!(listed(&layout, &mut maps), ["C", "Paginas"]);
    place(&mut layout, off, 2_000.0, 90.0);
    assert_eq!(listed(&layout, &mut maps), ["Paginas"]);
}

/// A legend that counts features lists the classes its frame shows, each numbered with the
/// features of the whole layer, as the guide says of its numbers.
#[test]
fn a_counting_legend_lists_the_frames_classes() {
    let (mut layout, mut maps) = atlas();
    for e in &mut layout.elements {
        if let ElementKind::Legend { show_counts, .. } = &mut e.kind {
            *show_counts = rustgis_map::layout::FeatureCounts::from_shown(true);
        }
    }
    fit(&mut layout, &maps, &page(1));
    LINES_DRAWN.set(Some(Vec::new()));
    render(&layout, &mut maps, 36.0, &PageInfo::default()).unwrap();
    let lines: Vec<String> = LINES_DRAWN.take().unwrap_or_default().into_iter().map(|(t, _)| t).collect();
    let drawn = |t: &str| lines.iter().any(|l| l == t);
    assert!(drawn("B (1)") && drawn("Paginas (3)"), "{lines:?}");
    assert!(!drawn("A (1)") && !drawn("C (1)"), "{lines:?}");
}

/// A frame of another shape than its box shows less than the box: its legend counts every feature
/// at its scale, as before, rather than list what lies in the box's cut-away corners.
#[test]
fn a_shaped_frame_lists_what_its_layers_draw_at_its_scale() {
    let (mut layout, mut maps) = atlas();
    // Over the gap between the second and third rectangles: a box there lists nothing.
    place(&mut layout, Coord::new(page(1).max_x + 0.0075, 0.005), 2_000.0, 0.0);
    assert!(listed(&layout, &mut maps).is_empty());
    for shape in [FrameShape::Circle, FrameShape::Ellipse, FrameShape::Polygon(vec![(0.0, 0.0), (1.0, 0.0), (0.5, 1.0)])] {
        for e in &mut layout.elements {
            if let ElementKind::MapFrame { shape: s, .. } = &mut e.kind {
                *s = shape.clone();
            }
        }
        assert_eq!(listed(&layout, &mut maps), ALL, "{shape:?}");
    }
}

/// Two classes may share a label but not a symbol: a counting legend lists the one its frame
/// shows, not both because the other bears the same label.
#[test]
fn a_counting_legend_tells_classes_of_one_label_apart() {
    let (mut layout, mut maps) = atlas();
    let layer = maps[0].layers.iter_mut().find(|l| l.name == "Classes").unwrap();
    let rustgis_map::Renderer::Unique { class_labels, classes, .. } = &mut layer.renderer else { panic!("unique") };
    assert_ne!(classes[0].1, classes[1].1, "A and B are drawn apart");
    class_labels.extend([("A".to_string(), "AB".to_string()), ("B".to_string(), "AB".to_string())]);
    for e in &mut layout.elements {
        if let ElementKind::Legend { show_counts, .. } = &mut e.kind {
            *show_counts = rustgis_map::layout::FeatureCounts::from_shown(true);
        }
    }
    fit(&mut layout, &maps, &page(0));
    LINES_DRAWN.set(Some(Vec::new()));
    render(&layout, &mut maps, 36.0, &PageInfo::default()).unwrap();
    let lines: Vec<String> = LINES_DRAWN.take().unwrap_or_default().into_iter().map(|(t, _)| t).collect();
    assert_eq!(lines.iter().filter(|l| *l == "AB (1)").count(), 1, "{lines:?}");
}

/// A counting legend of points sized by a field keeps its size rows when its frame shows another
/// class first than the whole layer does, with another outline: they are drawn again for the
/// classes it lists.
#[test]
fn a_counting_legend_keeps_its_size_rows_on_its_frame() {
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("g", FieldType::Text), Field::new("v", FieldType::Double)]);
    for (x, g, v) in [(0.0, "A", 1.0), (1.0, "B", 10.0), (2.0, "C", 5.0)] {
        ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![Value::Text(g.into()), Value::Float(v)]);
    }
    let symbol = rustgis_map::Symbol::default_for(GeometryType::Point, 0);
    let mut renderer = rustgis_map::Renderer::unique(&ds, &[], "g", rustgis_map::Ramp::Harbour, symbol).unwrap();
    // Each class its own outline, which its size rows take from the first class listed.
    let rustgis_map::Renderer::Unique { classes, .. } = &mut renderer else { panic!("unique") };
    for (i, (_, s)) in classes.iter_mut().enumerate() {
        s.stroke = [Rgba::rgb(200, 0, 0), Rgba::rgb(0, 0, 200), Rgba::rgb(0, 200, 0)][i % 3];
    }
    let mut map = Map::new("Map");
    let id = map.add_dataset(ds);
    let layer = map.layers.iter_mut().find(|l| l.id == id).unwrap();
    layer.renderer = renderer;
    layer.size_by = Some(rustgis_map::symbol_by::SizeBy {
        field: "v".into(),
        min: 1.0,
        max: 10.0,
        min_size: 4.0,
        max_size: 12.0,
        scaling: Default::default(),
        legend_values: Vec::new(),
    });
    let mut layout = Layout::new("L", 297.0, 210.0);
    let frame =
        serde_json::from_value(serde_json::json!({"MapFrame": {"map": "Map", "center": {"x": 1.0, "y": 0}, "scale": 100_000}})).unwrap();
    let frame = layout.add("Frame", (10.0, 10.0, 210.0, 140.0), frame);
    let legend = serde_json::from_value(serde_json::json!({"Legend": {"frame": frame, "title": "Legend"}})).unwrap();
    let legend = layout.add("Legend", (225.0, 10.0, 60.0, 120.0), legend);
    let mut maps = [map];
    let lines = |layout: &Layout, maps: &mut [Map]| {
        LINES_DRAWN.set(Some(Vec::new()));
        render(layout, maps, 36.0, &PageInfo::default()).unwrap();
        LINES_DRAWN.take().unwrap_or_default().into_iter().map(|(t, _)| t).collect::<Vec<_>>()
    };
    // Without numbers: the frame's class B, and the size rows.
    let plain = lines(&layout, &mut maps);
    assert!(plain.iter().any(|l| l == "B") && !plain.iter().any(|l| l == "A" || l == "C"), "{plain:?}");
    let sizes: Vec<&String> = plain.iter().filter(|l| !["Legend", "pts", "B"].contains(&l.as_str())).collect();
    assert!(!sizes.is_empty(), "{plain:?}");
    if let Some(ElementKind::Legend { show_counts, .. }) = layout.element_mut(legend).map(|e| &mut e.kind) {
        *show_counts = rustgis_map::layout::FeatureCounts::from_shown(true);
    }
    let counted = lines(&layout, &mut maps);
    assert!(counted.iter().any(|l| l == "B (1)") && !counted.iter().any(|l| l.starts_with("A (") || l.starts_with("C (")), "{counted:?}");
    for size in sizes {
        assert!(counted.contains(size), "{size} missing: {counted:?}");
    }
}
