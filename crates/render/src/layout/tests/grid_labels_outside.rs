//! A layout grid's labels outside its map frame (#3847).

use super::*;
use rustgis_map::layout::{Grid, GridEdges, GridKind, LabelPosition};

const ALL: GridEdges = GridEdges { top: true, bottom: true, left: true, right: true };

/// Labels outside every edge, with clear lines so only text is drawn.
fn outside() -> Grid {
    Grid { step: 10.0, color: Rgba::new(0, 0, 0, 0), edges: ALL, label_position: LabelPosition::Outside, ..Grid::default() }
}

/// A 100 × 100 mm page with a borderless 50 mm frame in its middle drawing `g`.
fn page(g: Grid, shape: FrameShape) -> (Layout, Vec<Map>) {
    page_at(g, shape, Coord::new(0.0, 0.0), 1e8)
}

fn page_at(g: Grid, shape: FrameShape, center: Coord, scale: f64) -> (Layout, Vec<Map>) {
    let mut l = Layout::new("L", 100.0, 100.0);
    let kind = serde_json::json!({"MapFrame": {"map": "m", "center": center, "scale": scale, "border_color": [255, 255, 255, 255], "border_width": 0}});
    let mut kind: ElementKind = serde_json::from_value(kind).unwrap();
    if let ElementKind::MapFrame { shape: s, grid, .. } = &mut kind {
        (*s, *grid) = (shape, Some(g));
    }
    l.add("Frame", (25.0, 25.0, 50.0, 50.0), kind);
    (l, vec![Map::new("m")])
}

/// 254 dpi: ten pixels a millimetre.
fn png((l, mut maps): (Layout, Vec<Map>)) -> Pixmap {
    render(&l, &mut maps, 254.0, &PageInfo::default()).unwrap()
}

/// The dark pixels of `pm`, those inside the frame's box or those off it.
fn ink(pm: &Pixmap, inside: bool) -> Vec<(u32, u32)> {
    (0..pm.height())
        .flat_map(|y| (0..pm.width()).map(move |x| (x, y)))
        .filter(|&(x, y)| ((250..750).contains(&x) && (250..750).contains(&y)) == inside)
        .filter(|&(x, y)| rgb(pm, x, y).0 < 90)
        .collect()
}

#[test]
fn labels_outside_are_written_round_the_frame_and_none_inside() {
    let pm = png(page(outside(), FrameShape::Rectangle));
    let off = ink(&pm, false);
    assert!(off.iter().any(|p| p.1 < 250) && off.iter().any(|p| p.1 >= 750), "top and bottom");
    assert!(off.iter().any(|p| p.0 < 250) && off.iter().any(|p| p.0 >= 750), "left and right");
    let bare = png(page(Grid { labels: false, ..outside() }, FrameShape::Rectangle));
    assert!(ink(&bare, false).is_empty());
    for y in 250..750 {
        for x in 250..750 {
            assert_eq!(rgb(&pm, x, y), rgb(&bare, x, y), "({x}, {y}) inside the frame");
        }
    }
}

#[test]
fn only_the_edges_named_are_labelled_outside() {
    let left = GridEdges { top: false, bottom: false, left: true, right: false };
    for label_orientation in [Orientation::Horizontal, Orientation::Vertical] {
        let off = ink(&png(page(Grid { edges: left, label_orientation, ..outside() }, FrameShape::Rectangle)), false);
        assert!(!off.is_empty() && off.iter().all(|p| p.0 < 250), "{label_orientation:?}");
    }
}

#[test]
fn labels_outside_keep_off_a_wide_border_at_any_size() {
    for label_size in [4.0, 8.0, 30.0] {
        let (mut l, maps) = page(Grid { label_size, step: 30.0, ..outside() }, FrameShape::Rectangle);
        let ElementKind::MapFrame { border_width, .. } = &mut l.elements[0].kind else { panic!() };
        *border_width = 10.0;
        // Half the 10 pt border reaches 17 pixels past the box.
        let off = ink(&png((l, maps)), false);
        assert!(!off.is_empty(), "{label_size}");
        let under: Vec<_> = off.iter().filter(|&&(x, y)| (233..767).contains(&x) && (233..767).contains(&y)).take(8).collect();
        assert!(under.is_empty(), "{label_size}: {under:?}");
    }
}

#[test]
fn a_shaped_frames_labels_go_round_its_box() {
    let off = ink(&png(page(outside(), FrameShape::Ellipse)), false);
    assert!(off.iter().any(|p| p.0 < 250) && off.iter().any(|p| p.1 >= 750));
}

#[test]
fn a_region_beside_the_frame_shows_its_labels() {
    let (l, mut maps) = page(Grid { label_size: 24.0, step: 30.0, ..outside() }, FrameShape::Rectangle);
    // It ends 10.1 mm left of the frame, past the 10 mm a frame with labels inside reaches.
    let pm = render_region(&l, &mut maps, 254.0, &PageInfo::default(), [0.0, 25.0, 14.9, 50.0]).unwrap();
    assert!(pm.pixels().iter().any(|p| p.red() < 90));
}

#[test]
fn a_hidden_frame_writes_no_label() {
    let (mut l, maps) = page(outside(), FrameShape::Rectangle);
    l.elements[0].visible = false;
    assert!(ink(&png((l, maps)), false).is_empty());
}

#[test]
fn mgrs_square_names_stay_inside_with_the_lines_labels_outside() {
    let g = Grid { kind: GridKind::Measured, mgrs: true, step: 10_000.0, ..outside() };
    let at = Coord::new(9.5, 45.4);
    let pm = png(page_at(g, FrameShape::Rectangle, at, 1e6));
    assert!(!ink(&pm, true).is_empty(), "square names");
    assert!(!ink(&pm, false).is_empty(), "line labels");
}

/// A halo of the grid's own counts in how far its labels reach, for saying the page cuts them.
#[test]
fn an_own_halo_widens_what_the_labels_reach() {
    for label_orientation in [Orientation::Horizontal, Orientation::Vertical] {
        let reach = |halo| {
            let g = Grid { label_orientation, halo, ..outside() };
            let map = Map::new("m");
            let view = View {
                width: 200.0,
                height: 200.0,
                pixels_per_point: 2.0,
                camera: frame_camera(&map, Coord::new(0.0, 0.0), 1e8, 0.0, 0.0),
                sky: false,
            };
            plan_grid((400.0, 400.0), &map, &view, &g, false).unwrap().outside_reach((0.0, 0.0), 0.0).unwrap()
        };
        let usual = reach(Grid::default().halo);
        let wide = reach(rustgis_map::layout::TextHalo { on: true, color: None, width: 10.0, damaged: false });
        let by = text::halo_reach_px(10.0, 2.0);
        assert!(wide[0] <= usual[0] - by / 2.0 && wide[2] >= usual[2] + by / 2.0, "{label_orientation:?}: {usual:?} {wide:?}");
        assert!(wide[1] < usual[1] && wide[3] > usual[3], "{label_orientation:?}: {usual:?} {wide:?}");
    }
}

/// A frame wholly off the page whose labels reach onto it is in the SVG, as in the picture.
#[test]
fn labels_reaching_onto_the_page_from_a_frame_off_it_are_in_the_svg() {
    let svg = |g: Grid| {
        let (mut l, mut maps) = page(g, FrameShape::Rectangle);
        l.elements[0].x = 101.0;
        crate::svg::layout_svg(&l, &mut maps, 96.0, &PageInfo::default()).unwrap().0
    };
    assert_ne!(svg(outside()), svg(Grid { labels: false, ..outside() }));
}

/// A frame on the page keeps its outside labels in the SVG, past its own box.
#[test]
fn a_frame_on_the_page_keeps_its_outside_labels_in_the_svg() {
    let svg = |g: Grid| {
        let (l, mut maps) = page(g, FrameShape::Rectangle);
        crate::svg::layout_svg(&l, &mut maps, 96.0, &PageInfo::default()).unwrap().0
    };
    // Inside the frame the two draw alike, so what differs is outside it.
    let (labelled, bare) = (svg(outside()), svg(Grid { labels: false, ..outside() }));
    assert!(labelled.len() > bare.len() + 1000, "{} {}", labelled.len(), bare.len());
}

/// A frame partly on the page is drawn in a picture that holds its outside labels too, past its box.
#[test]
fn a_frame_straddling_the_page_edge_is_pictured_with_its_outside_labels() {
    let (mut l, _) = page(outside(), FrameShape::Rectangle);
    l.elements[0].x = -10.0;
    let id = l.elements[0].id;
    let (b, k, _) = element_bounds(&l, id, 254.0).unwrap().unwrap();
    // Its box starts 10 mm off the page and runs to 40 mm; the labels on its right reach past that.
    assert!(f64::from(b.x() + b.width() as i32) > 40.0 * k + 40.0, "{b:?} {k}");
}
