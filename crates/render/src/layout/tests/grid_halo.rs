//! The halo behind a layout grid's labels.

use super::*;
use rustgis_map::layout::{Grid, GridEdges, GridKind, TextHalo};

const MAGENTA: Rgba = Rgba::rgb(255, 0, 255);

fn halo(on: bool, color: Option<Rgba>, width: f64) -> TextHalo {
    TextHalo { on, color, width, damaged: false }
}

/// A grid with clear lines, so only its labels and MGRS names are drawn.
fn clear_lines(halo: TextHalo) -> Grid {
    Grid { step: 30.0, color: Rgba::new(0, 0, 0, 0), label_size: 16.0, halo, ..Grid::default() }
}

/// An 80 mm frame at two pixels a point over green paper, `g` drawn on it; the labels' boxes too.
fn drawn_at(g: &Grid, center: Coord, scale: f64) -> (Pixmap, Vec<(Edge, [f32; 4])>) {
    let (fw, fh, ppp) = (80.0 * PT_PER_MM, 80.0 * PT_PER_MM, 2.0);
    let map = Map::new("m");
    let view = View { width: fw, height: fh, pixels_per_point: ppp, camera: frame_camera(&map, center, scale, 0.0, 0.0), sky: false };
    let mut pm = Pixmap::new((fw * ppp) as u32, (fh * ppp) as u32).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(0, 255, 0, 255));
    let boxes = crate::canvas::with_canvas(&mut pm, |c| draw_grid(c, &map, &view, g, false));
    (pm, boxes)
}

fn drawn(g: &Grid) -> (Pixmap, Vec<(Edge, [f32; 4])>) {
    drawn_at(g, Coord::new(0.0, 0.0), 2e8)
}

fn is_magenta(p: &tiny_skia::PremultipliedColorU8) -> bool {
    p.red() > 200 && p.green() < 60 && p.blue() > 200
}

fn is_ink(p: &tiny_skia::PremultipliedColorU8) -> bool {
    p.red() == 0x20 && p.green() == 0x20 && p.blue() == 0x20
}

fn is_white(p: &tiny_skia::PremultipliedColorU8) -> bool {
    p.red() > 200 && p.green() > 200 && p.blue() > 200
}

fn count(pm: &Pixmap, of: impl Fn(&tiny_skia::PremultipliedColorU8) -> bool) -> usize {
    pm.pixels().iter().filter(|p| of(p)).count()
}

#[test]
fn a_grids_usual_halo_is_its_white_border_and_off_draws_none() {
    let (usual, _) = drawn(&clear_lines(Grid::default().halo));
    let (off, _) = drawn(&clear_lines(halo(false, None, 1.0)));
    assert!(count(&usual, is_white) > 50);
    assert_eq!(count(&off, is_white), 0);
    assert!(count(&off, is_ink) > 50, "the labels are still drawn");
}

#[test]
fn a_grids_halo_of_its_own_colour_replaces_the_white_border() {
    let (pm, _) = drawn(&clear_lines(halo(true, Some(MAGENTA), 3.0)));
    assert!(count(&pm, is_magenta) > 100);
    assert_eq!(count(&pm, is_white), 0);
    // The automatic colour on a width of its own is white behind the dark ink.
    let (auto, _) = drawn(&clear_lines(halo(true, None, 4.0)));
    assert!(count(&auto, is_white) > count(&drawn(&clear_lines(Grid::default().halo)).0, is_white));
}

/// Every halo is drawn before any label, so a wide one covers no neighbour's letters.
#[test]
fn a_grids_wide_halo_covers_no_label() {
    let dense = |h| Grid { step: 5.0, ..clear_lines(h) };
    let (plain, _) = drawn(&dense(halo(false, None, 1.0)));
    let (haloed, _) = drawn(&dense(halo(true, Some(MAGENTA), 10.0)));
    assert!(count(&plain, is_ink) > 100);
    for (before, after) in plain.pixels().iter().zip(haloed.pixels()) {
        assert!(!is_ink(before) || before == after, "{before:?} became {after:?}");
    }
}

/// Side labels run along their edge take the whole halo, as flat ones do.
#[test]
fn a_vertical_labels_halo_is_not_cut() {
    let edges = GridEdges { top: false, bottom: false, left: true, right: false };
    let side = |h| Grid { edges, label_orientation: Orientation::Vertical, tick_length: 5.0, ..clear_lines(h) };
    let (plain, boxes) = drawn(&side(halo(false, None, 1.0)));
    let (haloed, _) = drawn(&side(halo(true, Some(MAGENTA), 6.0)));
    // The bounds of the pixels `of` picks round the lowest label, whose box is in points.
    let [x0, y0, x1, y1] = boxes.iter().map(|(_, b)| *b).max_by(|a, b| a[1].total_cmp(&b[1])).unwrap();
    let bounds = |pm: &Pixmap, of: &dyn Fn(&tiny_skia::PremultipliedColorU8) -> bool| {
        let (xs, ys): (Vec<u32>, Vec<u32>) = pm
            .pixels()
            .iter()
            .enumerate()
            .filter(|(_, p)| of(p))
            .map(|(i, _)| (i as u32 % pm.width(), i as u32 / pm.width()))
            .filter(|&(x, y)| {
                let (x, y) = (x as f32 / 2.0, y as f32 / 2.0);
                (x0 - 15.0..x1 + 15.0).contains(&x) && (y0 - 15.0..y1 + 15.0).contains(&y)
            })
            .unzip();
        [*xs.iter().min().unwrap(), *ys.iter().min().unwrap(), *xs.iter().max().unwrap(), *ys.iter().max().unwrap()]
    };
    let (ink, around) = (bounds(&plain, &is_ink), bounds(&haloed, &is_magenta));
    // 6 points at two pixels a point and 1.33 pixels a point: about 16 pixels all round.
    let reach = [ink[0] - around[0], around[2] - ink[2], around[3] - ink[3]];
    assert!(reach.iter().all(|r| (12..=20).contains(r)), "{reach:?}");
}

#[test]
fn a_grids_mgrs_names_take_its_halo() {
    let g = |h| Grid {
        kind: GridKind::Measured,
        mgrs: true,
        step: 0.0,
        edges: GridEdges { top: false, bottom: false, left: false, right: false },
        // At the default size a name has room whatever this computer's font measures; a larger
        // one all but fills the room a square's name needs in this frame.
        label_size: rustgis_map::layout::GRID_LABEL_PT,
        ..clear_lines(h)
    };
    let at = Coord::new(8.73, 47.5);
    let (plain, _) = drawn_at(&g(halo(false, None, 1.0)), at, 250_000.0);
    assert!(count(&plain, is_ink) > 20, "a square's name is drawn");
    assert_eq!(count(&plain, is_white), 0);
    let (haloed, _) = drawn_at(&g(halo(true, Some(MAGENTA), 3.0)), at, 250_000.0);
    assert!(count(&haloed, is_magenta) > 100);
    // Round the name: every pixel of the halo within its reach (about 8 pixels) of the letters.
    let spread = |pm: &Pixmap, of: &dyn Fn(&tiny_skia::PremultipliedColorU8) -> bool| {
        let (xs, ys): (Vec<u32>, Vec<u32>) =
            pm.pixels().iter().enumerate().filter(|(_, p)| of(p)).map(|(i, _)| (i as u32 % pm.width(), i as u32 / pm.width())).unzip();
        [*xs.iter().min().unwrap(), *ys.iter().min().unwrap(), *xs.iter().max().unwrap(), *ys.iter().max().unwrap()]
    };
    let (ink, around) = (spread(&plain, &is_ink), spread(&haloed, &is_magenta));
    let past = [ink[0] - around[0], ink[1] - around[1], around[2] - ink[2], around[3] - ink[3]];
    assert!(past.iter().all(|d| (4..=14).contains(d)), "{past:?}");
}

#[test]
fn a_grids_halo_moves_no_label() {
    let (_, plain) = drawn(&clear_lines(halo(false, None, 1.0)));
    for h in [Grid::default().halo, halo(true, Some(MAGENTA), 10.0)] {
        assert_eq!(drawn(&clear_lines(h)).1, plain);
    }
}

/// A map label a grid's own halo would paint over is left out, as one under its letters is
/// (#3359); the usual border reaches no further than it did.
#[test]
fn a_map_label_under_a_grids_own_halo_is_left_out() {
    let (fw, fh, ppp) = (80.0 * PT_PER_MM, 80.0 * PT_PER_MM, 2.0);
    let map = Map::new("m");
    let view =
        View { width: fw, height: fh, pixels_per_point: ppp, camera: frame_camera(&map, Coord::new(0.0, 0.0), 2e8, 0.0, 0.0), sky: false };
    let wide = clear_lines(halo(true, Some(MAGENTA), 10.0));
    let (_, boxes) = drawn(&wide);
    let (_, [x0, y0, x1, y1]) = *boxes.iter().find(|(e, _)| *e == Edge::Bottom).unwrap();
    let label = map_label("i", 0.0, (y0 + y1) / 2.0);
    let half = crate::text::label_width(&label) / 2.0;
    // Past the label's end, and above it: 5 points clear of its box, within 10 points of halo.
    let beside = crate::PlacedLabel { x: x1 + 5.0 + half, ..label.clone() };
    let above = crate::PlacedLabel { x: (x0 + x1) / 2.0, y: y0 - 12.0, ..label };
    for at in [beside, above] {
        for (g, left_out) in
            [(wide.clone(), true), (clear_lines(Grid::default().halo), false), (clear_lines(halo(false, None, 10.0)), false)]
        {
            let kept = finished(&map, &view, vec![at.clone()], &g).data() != finished(&map, &view, Vec::new(), &g).data();
            assert_eq!(kept, !left_out, "{:?} at {} {}", g.halo, at.x, at.y);
        }
    }
}

/// An MGRS square name's halo of the grid's own leaves out a map label it would paint over, as an
/// edge label's does; the usual border covers no more than it did.
#[test]
fn a_map_label_under_an_mgrs_names_own_halo_is_left_out() {
    let (fw, fh, ppp) = (80.0 * PT_PER_MM, 80.0 * PT_PER_MM, 2.0);
    let map = Map::new("m");
    let at = Coord::new(8.73, 47.5);
    let view = View { width: fw, height: fh, pixels_per_point: ppp, camera: frame_camera(&map, at, 250_000.0, 0.0, 0.0), sky: false };
    let g = |h| Grid {
        kind: GridKind::Measured,
        mgrs: true,
        step: 0.0,
        edges: GridEdges { top: false, bottom: false, left: false, right: false },
        label_size: rustgis_map::layout::GRID_LABEL_PT,
        ..clear_lines(h)
    };
    // The name's letters, in points.
    let (plain, _) = drawn_at(&g(halo(false, None, 1.0)), at, 250_000.0);
    let ink: Vec<(u32, u32)> = plain
        .pixels()
        .iter()
        .enumerate()
        .filter(|(_, p)| is_ink(p))
        .map(|(i, _)| (i as u32 % plain.width(), i as u32 / plain.width()))
        .collect();
    let right = ink.iter().map(|p| p.0).max().unwrap() as f32 / 2.0;
    let middle = (ink.iter().map(|p| p.1).min().unwrap() + ink.iter().map(|p| p.1).max().unwrap()) as f32 / 4.0;
    // Longer than the halo reaches, so one painted over still shows apart from one left out.
    let mut label = map_label("Trinidad", 0.0, middle);
    label.x = right + 6.0 + crate::text::label_width(&label) / 2.0;
    for (h, left_out) in [(halo(true, Some(MAGENTA), 10.0), true), (Grid::default().halo, false), (halo(false, None, 10.0), false)] {
        let grid = g(h);
        let with = finished(&map, &view, vec![label.clone()], &grid);
        let kept = with.data() != finished(&map, &view, Vec::new(), &grid).data();
        assert_eq!(kept, !left_out, "{h:?}");
    }
}

/// A map label with no clearance of its own, at (`x`, `y`) points.
fn map_label(text: &str, x: f32, y: f32) -> crate::PlacedLabel {
    let mut label = crate::PlacedLabel {
        text: text.into(),
        x,
        y,
        size: 10.0,
        color: Rgba::rgb(0, 0, 0),
        halo: None,
        halo_width: None,
        bold: false,
        icon: None,
        align: 0.0,
        framed: false,
        italic: false,
        spacing: 0.0,
        font: None,
        line_align: rustgis_map::layout::TextAlign::Left,
        angle: None,
        collide: Default::default(),
        glyphs: Vec::new(),
        background: None,
    };
    label.collide.text_padding = 0.0;
    label
}

/// A white frame of `view` finished with `labels` and grid `g`.
fn finished(map: &Map, view: &View, labels: Vec<crate::PlacedLabel>, g: &Grid) -> Pixmap {
    let ppp = view.pixels_per_point;
    let mut pixmap = Pixmap::new((view.width * ppp) as u32, (view.height * ppp) as u32).unwrap();
    pixmap.fill(tiny_skia::Color::WHITE);
    let img = crate::Rendered {
        pixmap,
        labels,
        unplaced: Vec::new(),
        attribution: Vec::new(),
        tiles_pending: false,
        data_pending: false,
        tile_errors: Vec::new(),
        absent: Vec::new(),
        partial: Vec::new(),
        pending_in_place: Vec::new(),
        recorded: None,
        label_layers: Default::default(),
    };
    finish_frame(img, map, ppp, Some((map, view, g, false)), &[], None).0.into_pixmap()
}
