//! A point layer drawn displaced (#882 piece 8c): each point of a group drawn with its own symbol
//! at its place around the group's middle, the ring and centre symbol, and the map's hit tests
//! finding a point where its symbol is drawn.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Value};
use rustgis_map::effects::{Aggregation, Displacement, Placement, displaced_layout};

/// Degrees of longitude for `px` pixels at 10 m a pixel on the equator.
fn east(px: f64) -> f64 {
    px * 10.0 / 111_319.49
}

/// A map of points `px` pixels east of (0, 0) at 10 m a pixel, drawn displaced as `d`.
fn points(px: &[f64], d: Displacement) -> Map {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for (i, x) in px.iter().enumerate() {
        ds.push(Some(Geometry::Point(Coord::new(east(*x), 0.0))), vec![Value::Int(i as i64)]);
    }
    let id = m.add_dataset(ds);
    if let Some(l) = m.layer_mut(id) {
        l.aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
    }
    m
}

fn view(res: f64) -> View {
    View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), res), sky: false }
}

/// The colour `(x, y)` pixels right of and below the centre.
fn at(r: &Rendered, (x, y): (f64, f64)) -> tiny_skia::PremultipliedColorU8 {
    let (x, y) = ((100.0 + x).floor() as usize, (100.0 + y).floor() as usize);
    r.pixmap.pixels()[y * 200 + x]
}

fn like(c: tiny_skia::PremultipliedColorU8, o: Rgba) -> bool {
    c.red().abs_diff(o.r()) < 10 && c.green().abs_diff(o.g()) < 10 && c.blue().abs_diff(o.b()) < 10
}

#[test]
fn a_group_is_drawn_around_its_middle_with_its_own_symbols() {
    let centre = Rgba::rgb(20, 20, 220);
    // A gap of 10 points keeps the ring clear of the symbols.
    let d = Displacement {
        distance: 20.0,
        centre: Some(centre),
        centre_size: 6.0,
        ring: Some(Rgba::rgb(0, 200, 0)),
        gap: 10.0,
        ..Displacement::default()
    };
    // Three points 2 px apart: one group, and one 80 px off, alone. Each its own colour.
    let mut m = points(&[-2.0, 0.0, 2.0, 80.0], d.clone());
    let l = &mut m.layers[0];
    let all = vec![true; l.dataset.features.len()];
    l.renderer = rustgis_map::Renderer::unique(&l.dataset, &all, "n", rustgis_map::Ramp::Ember, l.symbol(0)).unwrap();
    let fills: Vec<Rgba> = (0..4).map(|r| m.layers[0].symbol(r).fill).collect();
    assert!(fills.iter().enumerate().all(|(i, f)| !fills[..i].contains(f)), "{fills:?}");
    let own = m.layers[0].symbol(0);
    let r = render(&mut m, &view(10.0)).unwrap();
    let layout = displaced_layout(3, f64::from(own.size), d.drawn_centre(), 10.0, Placement::Ring);
    // Each point's own symbol at its place: the first below the middle, the others counter-clockwise.
    for (i, off) in layout.offsets.iter().enumerate() {
        assert!(like(at(&r, *off), fills[i]), "{i} at {off:?}: {:?} {:?}", at(&r, *off), fills[i]);
    }
    assert!(layout.offsets[0].1 > 0.0 && layout.offsets[1].0 > 0.0, "{layout:?}");
    // The centre symbol at the middle, over where the points are.
    assert!(like(at(&r, (0.0, 0.0)), centre), "{:?}", at(&r, (0.0, 0.0)));
    // The ring between the places, at its radius (left of the middle, clear of the symbols).
    let ring = layout.ring.unwrap();
    let left = at(&r, (-ring, 0.0));
    assert!(left.green() > 120 && left.red() < 100, "{left:?} at {ring}");
    // The point alone keeps its place.
    assert!(like(at(&r, (80.0, 0.0)), fills[3]));
}

#[test]
fn a_displaced_points_label_stays_at_its_own_place() {
    // 30 px apart, as close as their labels fit side by side, within 40 points of each other.
    let d = Displacement { distance: 40.0, ..Displacement::default() };
    let mut m = points(&[-15.0, 15.0], d);
    let l = &mut m.layers[0];
    l.labels.enabled = true;
    l.labels.default.field = "n".into();
    let r = render(&mut m, &view(10.0)).unwrap();
    // Both labelled, though their symbols are drawn displaced.
    let mut texts: Vec<&str> = r.labels.iter().map(|l| l.text.as_str()).collect();
    texts.sort_unstable();
    assert_eq!(texts, ["0", "1"], "{:?}", r.labels.iter().map(|l| (&l.text, l.x, l.y)).collect::<Vec<_>>());
    // Each where it is with the layer drawn plainly.
    m.layers[0].aggregation = None;
    let plain = render(&mut m, &view(10.0)).unwrap();
    for l in &r.labels {
        let p = plain.labels.iter().find(|p| p.text == l.text).unwrap();
        assert!((l.x - p.x).abs() < 0.5 && (l.y - p.y).abs() < 0.5, "{}: {:?} plainly {:?}", l.text, (l.x, l.y), (p.x, p.y));
    }
}

#[test]
fn a_turned_view_keeps_the_layout_upright_where_a_click_finds_it() {
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 10.0, ..Displacement::default() };
    let mut m = points(&[-2.0, 2.0], d);
    let own = m.layers[0].symbol(0);
    let size = f64::from(own.size);
    let layout = displaced_layout(2, size, 0.0, 10.0, Placement::Ring);
    let v = View { camera: Camera { bearing: 90.0, ..view(10.0).camera }, ..view(10.0) };
    m.camera = v.camera;
    let r = render(&mut m, &v).unwrap();
    // The first still below the middle on the page, the second above it.
    for (i, off) in layout.offsets.iter().enumerate() {
        assert!(like(at(&r, *off), own.fill), "{i} at {off:?}: {:?}", at(&r, *off));
        // And a click there, through the turned camera, finds it.
        let p = m.camera.ground_to_map(off.0, off.1);
        assert_eq!(m.hits_at(p, 1.0, 1e5, |_| true, false, 10), vec![(m.layers[0].id, i)], "{i}");
    }
}

#[test]
fn a_click_finds_a_displaced_point_where_it_is_drawn() {
    let d = Displacement { distance: 20.0, ..Displacement::default() };
    let mut m = points(&[-2.0, 0.0, 2.0], d.clone());
    let v = view(10.0);
    m.camera = v.camera;
    let id = m.layers[0].id;
    let size = f64::from(m.layers[0].symbol(0).size);
    let layout = displaced_layout(3, size, d.drawn_centre(), 0.0, Placement::Ring);
    // Each place, in map units (10 m a pixel, down the page is south).
    for (row, (dx, dy)) in layout.offsets.iter().enumerate() {
        let p = Coord::new(dx * 10.0, -dy * 10.0);
        assert_eq!(m.hits_at(p, 1.0, 1e5, |_| true, false, 10), vec![(id, row)], "{row}");
    }
    // Not at their own place, under the centre symbol.
    assert_eq!(m.hits_at(Coord::new(0.0, 0.0), 1.0, 1e5, |_| true, false, 10), vec![]);
    // A rectangle over the first symbol's place selects only that point.
    let (dx, dy) = layout.offsets[0];
    let e = Extent::new(dx * 10.0 - 5.0, -dy * 10.0 - 5.0, dx * 10.0 + 5.0, -dy * 10.0 + 5.0);
    assert_eq!(m.hits_in(&e, 1e5), vec![(id, vec![0])]);
}

#[test]
fn a_selected_displaced_point_is_ringed_where_it_is_drawn() {
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 10.0, ..Displacement::default() };
    let mut m = points(&[-2.0, 2.0], d.clone());
    let plain = render(&mut m, &view(10.0)).unwrap();
    m.layers[0].selection = vec![1];
    let picked = render(&mut m, &view(10.0)).unwrap();
    let size = f64::from(m.layers[0].symbol(0).size);
    let layout = displaced_layout(2, size, 0.0, 10.0, Placement::Ring);
    // Just past the second symbol's edge, on the far side from the middle: its halo.
    let (dx, dy) = layout.offsets[1];
    let edge = (dx, dy + (size / 2.0 + 1.0) * dy.signum());
    assert_ne!(at(&plain, edge), at(&picked, edge), "{edge:?}");
    // The first isn't ringed.
    let (ax, ay) = layout.offsets[0];
    let other = (ax, ay + (size / 2.0 + 1.0) * ay.signum());
    assert_eq!(at(&plain, other), at(&picked, other));
}

#[test]
fn a_grid_draws_its_lines_between_places() {
    let d = Displacement {
        distance: 20.0,
        placement: Placement::Grid,
        centre: None,
        ring: Some(Rgba::rgb(0, 200, 0)),
        ring_width: 2.0,
        gap: 10.0,
        ..Displacement::default()
    };
    let mut m = points(&[-2.0, -1.0, 1.0, 2.0], d.clone());
    let size = f64::from(m.layers[0].symbol(0).size);
    let r = render(&mut m, &view(10.0)).unwrap();
    let layout = displaced_layout(4, size, 0.0, 10.0, Placement::Grid);
    // Halfway between the first two places, across: the line.
    let (a, b) = (layout.offsets[0], layout.offsets[1]);
    let mid = at(&r, ((a.0 + b.0) / 2.0, a.1));
    assert!(mid.green() > 120 && mid.red() < 100, "{mid:?} {layout:?}");
    // No ring around it.
    assert!(layout.ring.is_none());
}

#[test]
fn a_tilted_view_groups_by_the_scale_shown_as_a_click_does() {
    // 18 px apart at the view's 10 m a pixel, within its 20: one group, though a band nearer the
    // eye is drawn at a finer scale.
    let d = Displacement { distance: 20.0, centre: None, ring: None, ..Displacement::default() };
    let mut m = points(&[-9.0, 9.0], d);
    let own = m.layers[0].symbol(0);
    let v = View { camera: Camera { pitch: 60.0, ..view(10.0).camera }, ..view(10.0) };
    m.camera = v.camera;
    let r = render(&mut m, &v).unwrap();
    for x in [-9.0, 9.0] {
        let (sx, sy) = v.camera.to_screen(rustgis_geom::lonlat_to_merc(Coord::new(east(x), 0.0)), 200.0, 200.0);
        let c = at(&r, (sx - 100.0, sy - 100.0));
        assert!(!like(c, own.fill), "a symbol left at its own place {x}: {c:?}");
    }
}

#[test]
fn a_tilted_view_draws_the_places_where_a_click_finds_them() {
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = points(&[-1.0, 1.0], d);
    let own = m.layers[0].symbol(0);
    let layout = displaced_layout(2, f64::from(own.size), 0.0, 40.0, Placement::Ring);
    let v = View { camera: Camera { pitch: 60.0, ..view(10.0).camera }, ..view(10.0) };
    m.camera = v.camera;
    let r = render(&mut m, &v).unwrap();
    for (i, off) in layout.offsets.iter().enumerate() {
        // Where a click on the page's place lands on the map, and where the view shows that.
        let p = m.camera.ground_to_map(off.0, off.1);
        assert_eq!(m.hits_at(p, 1.0, 1e5, |_| true, false, 10), vec![(m.layers[0].id, i)], "{i}");
        let (sx, sy) = v.camera.to_screen(p, 200.0, 200.0);
        let c = at(&r, (sx - 100.0, sy - 100.0));
        assert!(like(c, own.fill), "{i} at {off:?}, shown at {:?}: {c:?}", (sx, sy));
    }
}

/// A tilted view of the map, 10 m a pixel at its middle.
fn tilted() -> View {
    View { camera: Camera { pitch: 60.0, ..view(10.0).camera }, ..view(10.0) }
}

/// Two points together near the bottom of a tilted view (a band nearer the eye, drawn at a finer
/// scale than the view's), laid out as the view shown lays them out: each place a click there
/// finds, and the view shows its symbol at.
fn tilted_places_match(m: &mut Map, size: f64) {
    let v = tilted();
    m.camera = v.camera;
    let scale = m.ground_res_at(&v.camera) / rustgis_geom::PIXEL_M;
    let own = m.layers[0].symbol(0);
    let layout = displaced_layout(2, size, 0.0, 40.0, Placement::Ring);
    let r = render(m, &v).unwrap();
    let (u, w) = m.camera.ground_px(near_the_eye());
    for (i, off) in layout.offsets.iter().enumerate() {
        let p = m.camera.ground_to_map(u + off.0, w + off.1);
        assert_eq!(m.hits_at(p, 1.0, scale, |_| true, false, 10), vec![(m.layers[0].id, i)], "{i}");
        let (sx, sy) = v.camera.to_screen(p, 200.0, 200.0);
        let c = at(&r, (sx - 100.0, sy - 100.0));
        assert!(like(c, own.fill), "{i} at {off:?}, shown at {:?}: {c:?}", (sx, sy));
    }
}

/// Where the bottom of [`tilted`]'s view shows, on the map.
fn near_the_eye() -> Coord {
    tilted().camera.to_map(100.0, 150.0, 200.0, 200.0)
}

/// Two points together at [`near_the_eye`], displaced by `d`.
fn pair_near_the_eye(d: Displacement) -> Map {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..2 {
        ds.push(Some(Geometry::Point(rustgis_geom::merc_to_lonlat(near_the_eye()))), vec![Value::Int(i)]);
    }
    let id = m.add_dataset(ds);
    if let Some(l) = m.layer_mut(id) {
        l.aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
    }
    m
}

#[test]
fn a_tilted_view_lays_out_symbols_sized_by_the_scale_as_shown() {
    // A size by `@map_scale`: 10 points at the view's scale, much larger in a band drawn finer
    // (about 43 at the band's 1:29,757 to the view's 1:35,714).
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = pair_near_the_eye(d);
    let scale = m.ground_res_at(&tilted().camera) / rustgis_geom::PIXEL_M;
    let finer = vec![format!("{scale} / @map_scale"); 8].join(" * ");
    m.layers[0].symbol_by.size = Some(format!("10 * {finer}"));
    tilted_places_match(&mut m, 10.0);
}

#[test]
fn a_tilted_view_groups_the_points_its_scale_shows() {
    // A display filter keeping only the first point applies to a band drawn finer than the view,
    // not to the view shown: both points are grouped and drawn apart, as a click finds them.
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = pair_near_the_eye(d);
    let scale = m.ground_res_at(&tilted().camera) / rustgis_geom::PIXEL_M;
    m.layers[0].display_filters = vec![rustgis_map::effects::DisplayFilter {
        name: "near".into(),
        min_scale: Some(scale * 0.9),
        max_scale: None,
        where_: "n = 0".into(),
    }];
    let size = f64::from(m.layers[0].symbol(0).size);
    tilted_places_match(&mut m, size);
}

#[test]
fn on_the_globe_a_click_finds_a_displaced_point_where_it_is_drawn() {
    // Two points together at 45°E, seen from over (0, 0): their places are laid out on the screen
    // around where the globe shows them, which the flat map's camera would put elsewhere.
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    m.projection = rustgis_map::Projection::Globe;
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..2 {
        ds.push(Some(Geometry::Point(Coord::new(45.0, 0.0))), vec![Value::Int(i)]);
    }
    let id = m.add_dataset(ds);
    if let Some(l) = m.layer_mut(id) {
        l.aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
    }
    let own = m.layers[0].symbol(0);
    let layout = displaced_layout(2, f64::from(own.size), 0.0, 40.0, Placement::Ring);
    let res = rustgis_geom::MERCATOR_R / 400.0;
    let v = View { width: 800.0, height: 800.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), res), sky: false };
    m.camera = v.camera;
    let r = render(&mut m, &v).unwrap();
    let globe = rustgis_map::globe::Globe::new(&v.camera, 800.0, 800.0);
    let (sx, sy) = globe.forward(Coord::new(45.0, 0.0)).unwrap();
    for (i, (dx, dy)) in layout.offsets.iter().enumerate() {
        let (x, y) = (sx + dx, sy + dy);
        let c = r.pixmap.pixels()[y.floor() as usize * 800 + x.floor() as usize];
        // (The globe's shading darkens it off its centre of view.)
        let near = c.red().abs_diff(own.fill.r()) < 40 && c.green().abs_diff(own.fill.g()) < 40 && c.blue().abs_diff(own.fill.b()) < 40;
        assert!(near, "{i} drawn at {:?}: {c:?}", (x, y));
        let p = rustgis_geom::lonlat_to_merc(globe.inverse(x, y).unwrap());
        assert_eq!(m.hits_at(p, 1.0, 1e5, |_| true, false, 10), vec![(id, i)], "{i}");
    }
}

#[test]
fn a_flat_view_with_a_reference_scale_draws_the_places_where_a_click_finds_them() {
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = points(&[-1.0, 1.0], d);
    let v = view(10.0);
    m.camera = v.camera;
    let scale = m.ground_res_at(&v.camera) / rustgis_geom::PIXEL_M;
    // Symbols half again as large as at the reference scale, at the view's scale.
    m.layers[0].reference_scale = Some(scale * 1.5);
    let factor = f64::from(m.layers[0].size_factor(scale));
    assert!((factor - 1.5).abs() < 1e-6, "{factor}");
    let own = m.layers[0].symbol(0);
    let layout = displaced_layout(2, f64::from(own.size), 0.0, 40.0, Placement::Ring);
    let r = render(&mut m, &v).unwrap();
    for (i, off) in layout.offsets.iter().enumerate() {
        let (x, y) = (off.0 * factor, off.1 * factor);
        let p = m.camera.ground_to_map(x, y);
        assert_eq!(m.hits_at(p, 1.0, scale, |_| true, false, 10), vec![(m.layers[0].id, i)], "{i}");
        assert!(like(at(&r, (x, y)), own.fill), "{i} at {:?}: {:?}", (x, y), at(&r, (x, y)));
    }
}

#[test]
fn a_displaced_groups_diagrams_are_drawn_over_its_centre() {
    // The pair's pie chart, at their own place, over the centre symbol drawn there.
    let centre = Rgba::rgb(20, 20, 220);
    let d = Displacement { distance: 20.0, centre: Some(centre), centre_size: 12.0, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = points(&[0.0, 0.0], d);
    let magenta = Rgba::rgb(230, 0, 230);
    m.layers[0].diagram = Some(rustgis_map::DiagramSettings {
        kind: rustgis_map::DiagramKind::Pie,
        categories: vec![rustgis_map::DiagramCategory { field: "n".into(), colour: magenta }],
        size: rustgis_map::DiagramSize::Fixed(8.0),
        start_angle: 0.0,
        background: None,
        stroke: rustgis_map::DiagramSettings::default_stroke(),
        stroke_width: 0.75,
        labels: rustgis_map::DiagramLabel::None,
    });
    let v = view(10.0);
    m.camera = v.camera;
    let r = render(&mut m, &v).unwrap();
    let c = at(&r, (0.0, 0.0));
    assert!(like(c, magenta), "the middle shows {c:?}, not the chart");
}

/// A clear centre with no outline (QGIS's clear centre symbol) draws nothing at the middle, and the
/// points are laid out around its room as around a centre drawn.
#[test]
fn a_clear_centre_with_no_outline_draws_nothing_but_keeps_its_room() {
    // On concentric rings, where the first ring starts from the centre's room, too.
    for placement in [Placement::Ring, Placement::Rings] {
        let clear = clear_of(placement);
        let shown =
            Displacement { centre: Some(Rgba::rgb(20, 20, 220)), centre_outline: Displacement::default().centre_outline, ..clear.clone() };
        let v = view(10.0);
        let draw = |d: Displacement| {
            let mut m = points(&[0.0, 0.0], d);
            m.camera = v.camera;
            render(&mut m, &v).unwrap()
        };
        let (shown_r, clear_r) = (draw(shown), draw(clear.clone()));
        assert!(like(at(&shown_r, (0.0, 0.0)), Rgba::rgb(20, 20, 220)), "{placement:?}: {:?}", at(&shown_r, (0.0, 0.0)));
        // The middle shows the background, as a corner far from the points does.
        assert_eq!(at(&clear_r, (0.0, 0.0)), at(&clear_r, (-95.0, -95.0)), "{placement:?}");
        // The points where they were: every pixel off the middle alike.
        let off_middle = |i: &usize| ((i % 200) as i32 - 100).abs() > 8 || ((i / 200) as i32 - 100).abs() > 8;
        let (a, b) = (shown_r.pixmap.pixels(), clear_r.pixmap.pixels());
        let differ = (0..200 * 200).filter(off_middle).filter(|&i| a[i] != b[i]).count();
        assert_eq!(differ, 0, "{placement:?}: the displaced points moved");
        // On concentric rings, with no centre and so no room, they would: the test tells them apart.
        if placement == Placement::Rings {
            let none = draw(Displacement { centre: None, ..clear });
            let c = none.pixmap.pixels();
            assert!((0..200 * 200).filter(off_middle).any(|i| b[i] != c[i]), "the test tells room from none");
        }
    }
}

/// `a_clear_centre_with_no_outline_draws_nothing_but_keeps_its_room`'s settings with `placement`.
fn clear_of(placement: Placement) -> Displacement {
    Displacement {
        distance: 20.0,
        centre: Some(Rgba::new(0, 0, 0, 0)),
        centre_outline: None,
        centre_size: 12.0,
        ring: None,
        placement,
        ..Displacement::default()
    }
}

/// A clear centre with an outline draws the outline alone: a ring of its colour at its edge, the
/// background inside.
#[test]
fn a_clear_centre_with_an_outline_draws_a_ring() {
    let d = Displacement {
        distance: 20.0,
        centre: Some(Rgba::new(0, 0, 0, 0)),
        centre_outline: Some(Rgba::rgb(0, 0, 255)),
        centre_size: 40.0,
        ring: None,
        gap: 40.0,
        ..Displacement::default()
    };
    let mut m = points(&[0.0, 0.0], d);
    let v = view(10.0);
    m.camera = v.camera;
    let r = render(&mut m, &v).unwrap();
    assert_eq!(at(&r, (0.0, 0.0)), at(&r, (-95.0, -95.0)), "the middle shows the background");
    // On its edge, 20 points out (one pixel a point), its half-point line shows blue, smoothed.
    let bluish = |c: tiny_skia::PremultipliedColorU8| c.blue() > 200 && c.blue() > c.red().saturating_add(40);
    let edge = (-2..=2).any(|dy| (18..=21).any(|dx| bluish(at(&r, (f64::from(dx), f64::from(dy))))));
    assert!(edge, "no ring at the edge: {:?}", at(&r, (20.0, 0.0)));
    assert!(!bluish(at(&r, (10.0, 0.0))), "inside it is clear");
}

#[test]
fn a_tilted_view_with_a_reference_scale_draws_the_places_where_a_click_finds_them() {
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = points(&[-1.0, 1.0], d);
    let v = View { camera: Camera { pitch: 60.0, ..view(10.0).camera }, ..view(10.0) };
    m.camera = v.camera;
    let scale = m.ground_res_at(&v.camera) / rustgis_geom::PIXEL_M;
    // Symbols half again as large as at the reference scale, at the view's scale.
    m.layers[0].reference_scale = Some(scale * 1.5);
    let factor = f64::from(m.layers[0].size_factor(scale));
    assert!((factor - 1.5).abs() < 1e-6, "{factor}");
    let own = m.layers[0].symbol(0);
    let layout = displaced_layout(2, f64::from(own.size), 0.0, 40.0, Placement::Ring);
    let r = render(&mut m, &v).unwrap();
    for (i, off) in layout.offsets.iter().enumerate() {
        let p = m.camera.ground_to_map(off.0 * factor, off.1 * factor);
        assert_eq!(m.hits_at(p, 1.0, scale, |_| true, false, 10), vec![(m.layers[0].id, i)], "{i}");
        let (sx, sy) = v.camera.to_screen(p, 200.0, 200.0);
        let c = at(&r, (sx - 100.0, sy - 100.0));
        assert!(like(c, own.fill), "{i} at {off:?}, shown at {:?}: {c:?}", (sx, sy));
    }
}

#[test]
fn on_the_globe_off_the_equator_a_click_by_a_displaced_symbol_finds_it() {
    // A pair at 50°N, 30°E seen from over 40°N, 20°E: the globe foreshortens its symbols unevenly.
    // A click 8 pixels from either symbol's middle, sideways or up and down, finds it.
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    m.projection = rustgis_map::Projection::Globe;
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..2 {
        ds.push(Some(Geometry::Point(Coord::new(30.0, 50.0))), vec![Value::Int(i)]);
    }
    let id = m.add_dataset(ds);
    if let Some(l) = m.layer_mut(id) {
        l.renderer = rustgis_map::Renderer::Single(Symbol { size: 20.0, ..l.symbol(0) });
        l.aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
    }
    m.camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(20.0, 40.0)), rustgis_geom::MERCATOR_R / 400.0);
    let layout = displaced_layout(2, 20.0, 0.0, 40.0, Placement::Ring);
    let globe = rustgis_map::globe::Globe::new(&m.camera, 1000.0, 1000.0);
    let (sx, sy) = globe.forward(Coord::new(30.0, 50.0)).unwrap();
    for (i, (dx, dy)) in layout.offsets.iter().enumerate() {
        for (x, y) in [(8.0, 0.0), (-8.0, 0.0), (0.0, 8.0), (0.0, -8.0)] {
            let p = rustgis_geom::lonlat_to_merc(globe.inverse(sx + dx + x, sy + dy + y).unwrap());
            assert_eq!(m.hits_at(p, 1.0, 1e5, |_| true, false, 10), vec![(id, i)], "{i} clicked {:?} from it", (x, y));
        }
    }
}

#[test]
fn on_the_globe_a_rectangle_reaches_a_group_its_curved_side_holds() {
    // A pair at 39°N inside a rectangle from 60°W to 60°E and 20°N to 40°N: on the globe its north
    // side bows above the box of its corners, where the pair is shown.
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 0.0, ..Displacement::default() };
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    m.projection = rustgis_map::Projection::Globe;
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..2 {
        ds.push(Some(Geometry::Point(Coord::new(0.0, 39.0))), vec![Value::Int(i)]);
    }
    let id = m.add_dataset(ds);
    if let Some(l) = m.layer_mut(id) {
        l.renderer = rustgis_map::Renderer::Single(Symbol { size: 4.0, ..l.symbol(0) });
        l.aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
    }
    m.camera = Camera::new(Coord::new(0.0, 0.0), rustgis_geom::MERCATOR_R / 400.0);
    let (a, b) = (rustgis_geom::lonlat_to_merc(Coord::new(-60.0, 20.0)), rustgis_geom::lonlat_to_merc(Coord::new(60.0, 40.0)));
    assert_eq!(m.hits_in(&Extent::from_points(a, b), 1e5), vec![(id, vec![0, 1])]);
}

#[test]
fn on_the_globe_a_group_by_the_antimeridian_reaches_no_further_than_its_symbols() {
    // A place of the pair lies across 180° from its symbol's edge: measured the short way round.
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 40.0, ..Displacement::default() };
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    m.projection = rustgis_map::Projection::Globe;
    let mut ds = Dataset::new("towns", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..2 {
        ds.push(Some(Geometry::Point(Coord::new(179.28377, 0.0))), vec![Value::Int(i)]);
    }
    let id = m.add_dataset(ds);
    if let Some(l) = m.layer_mut(id) {
        l.renderer = rustgis_map::Renderer::Single(Symbol { size: 20.0, ..l.symbol(0) });
        l.aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
    }
    m.camera = Camera::new(rustgis_geom::lonlat_to_merc(Coord::new(180.0, 0.0)), rustgis_geom::MERCATOR_R / 400.0);
    assert_eq!(m.hits_at(rustgis_geom::lonlat_to_merc(Coord::new(120.0, 0.0)), 1.0, 1e5, |_| true, false, 10), vec![]);
    // A click or a rectangle within a symbol finds it, on whichever side of 180° it is, sideways
    // or up and down from its middle.
    let layout = displaced_layout(2, 20.0, 0.0, 40.0, Placement::Ring);
    let globe = rustgis_map::globe::Globe::new(&m.camera, 1000.0, 1000.0);
    let (sx, sy) = globe.forward(Coord::new(179.28377, 0.0)).unwrap();
    let mut across = 0;
    for (i, (dx, dy)) in layout.offsets.iter().enumerate() {
        let east = |x: f64, y: f64| globe.inverse(sx + dx + x, sy + dy + y).unwrap();
        across += usize::from(east(-8.0, 0.0).x.signum() != east(8.0, 0.0).x.signum());
        for (x, y) in [(8.0, 0.0), (-8.0, 0.0), (0.0, 8.0), (0.0, -8.0)] {
            let p = rustgis_geom::lonlat_to_merc(east(x, y));
            assert_eq!(m.hits_at(p, 1.0, 1e5, |_| true, false, 10), vec![(id, i)], "{i} clicked {:?} from it", (x, y));
            let e = Extent::new(p.x - 1.0, p.y - 1.0, p.x + 1.0, p.y + 1.0);
            assert_eq!(m.hits_in(&e, 1e5), vec![(id, vec![i])], "{i} boxed {:?} from it", (x, y));
        }
    }
    assert!(across > 0, "no symbol lies across 180°");
}

/// A frame groups only as many points as memory allows: past that, the layer's further points
/// are drawn alone at their own place, and the layer says how many.
#[test]
fn points_past_the_groupings_memory_are_drawn_alone_and_said() {
    let centre = Rgba::rgb(20, 20, 220);
    let d = Displacement { distance: 20.0, centre: Some(centre), centre_size: 6.0, gap: 10.0, ..Displacement::default() };
    // Two pairs: room for their two groups and three points, so the second pair's last point
    // isn't kept.
    let mut m = points(&[-1.0, 1.0, 79.0, 81.0], d);
    let style = std::mem::size_of::<(Symbol, Vec<LineStroke>, f32, f32)>();
    let room = 2 * effects::GROUP_BYTES + 3 * effects::DISPLACED_POINT_BYTES + style;
    approximations::take();
    let whole = render(&mut m.clone(), &view(10.0)).unwrap();
    assert!(like(at(&whole, (80.0, 0.0)), centre), "both pairs displaced: {:?}", at(&whole, (80.0, 0.0)));
    effects::GROUPING_LIMIT.with(|c| c.set(Some(room)));
    let r = render(&mut m, &view(10.0));
    effects::GROUPING_LIMIT.with(|c| c.set(None));
    let r = r.unwrap();
    assert!(like(at(&r, (0.0, 0.0)), centre), "the first pair displaced: {:?}", at(&r, (0.0, 0.0)));
    assert!(!like(at(&r, (80.0, 0.0)), centre), "the second pair drawn alone: {:?}", at(&r, (80.0, 0.0)));
    let notes = approximations::take();
    assert!(
        notes.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::ApproximatedGrouping)
            && n.contains("towns: 1 of its points aren't clustered or displaced")),
        "{notes:?}"
    );
}

/// Past the grouping's memory a point joining a cluster there is still joins it (a cluster holds
/// nothing a point), while one that would start a cluster is drawn alone; a point with no place
/// (out of the projection's area) takes no room.
#[test]
fn past_the_groupings_memory_a_point_still_joins_its_cluster() {
    let at = |x: f64| Geometry::Point(Coord::new(x, 0.0));
    let shapes = [at(f64::NAN), at(0.0), at(1.0), at(0.5), at(100.0), at(2.0)];
    let geoms: Vec<Option<&Geometry>> = shapes.iter().map(Some).collect();
    let mut rows = vec![true; shapes.len()];
    let mut c = effects::ClusterGroups::default();
    effects::GROUPING_LIMIT.with(|l| l.set(Some(effects::GROUP_BYTES)));
    c.add(rustgis_map::Shapes::Refs(&geoms), &mut rows, 5.0, None, |_| true, |_| Rgba::rgb(0, 0, 0), |_| false);
    effects::GROUPING_LIMIT.with(|l| l.set(None));
    // The cluster at 0 takes the four points near it; the one at 100 would start another.
    assert_eq!(rows, [true, false, false, false, true, false]);
    assert_eq!(c.room.left_out(), 1);
}

/// Displaced points are kept by group, as clusters are: past the grouping's memory a point
/// joining a group still joins it, one that would start a group is drawn alone, and the rows
/// moved are the grouped ones of this chunk, ascending, the first of a group among them.
#[test]
fn past_the_groupings_memory_a_point_still_joins_its_displaced_group() {
    let at = |x: f64| Geometry::Point(Coord::new(x, 0.0));
    let shapes = [at(0.0), at(0.5), at(100.0), at(1.0), at(100.5)];
    let geoms: Vec<Option<&Geometry>> = shapes.iter().map(Some).collect();
    let mut rows = vec![true; shapes.len()];
    let mut d = effects::DisplacedGroups::default();
    let style = std::mem::size_of::<(Symbol, Vec<LineStroke>, f32, f32)>();
    let symbol = Symbol { fill: Rgba::rgb(0, 0, 0), stroke: Rgba::rgb(0, 0, 0), stroke_width: 0.0, size: 4.0, marker: Marker::Circle };
    effects::GROUPING_LIMIT.with(|l| l.set(Some(effects::GROUP_BYTES + 3 * effects::DISPLACED_POINT_BYTES + style)));
    let moved = d.add(rustgis_map::Shapes::Refs(&geoms), &mut rows, 5.0, None, |_| true, |_| (symbol, Vec::new(), 0.0, 4.0), |_| false);
    effects::GROUPING_LIMIT.with(|l| l.set(None));
    assert_eq!(moved, [0, 1, 3]);
    assert_eq!(rows, [false, false, true, false, true]);
    assert_eq!(d.room.left_out(), 2);
}

/// A point whose class is switched off (given no fill or style) isn't grouped, as QGIS groups only
/// what its renderer draws: its neighbour stays alone in a cluster or a displaced group, while a
/// clear point of no size in a class switched on is grouped still.
#[test]
fn a_point_whose_class_is_switched_off_is_not_grouped() {
    let at = |x: f64| Geometry::Point(Coord::new(x, 0.0));
    let shapes = [at(0.0), at(0.5), at(100.0), at(100.5)];
    let geoms: Vec<Option<&Geometry>> = shapes.iter().map(Some).collect();
    let clear = Rgba::new(0, 0, 0, 0);
    let unseen = Symbol { fill: clear, stroke: clear, stroke_width: 0.0, size: 0.0, marker: Marker::Circle };
    // Row 1's class is switched off; row 3's draws nothing but is switched on.
    let off = |r: usize| r == 1;
    let mut rows = vec![true; shapes.len()];
    let mut c = effects::ClusterGroups::default();
    c.add(rustgis_map::Shapes::Refs(&geoms), &mut rows, 5.0, None, |r| !off(r), |_| unseen.fill, |_| false);
    assert_eq!(rows, [true, true, false, false]);
    let mut rows = vec![true; shapes.len()];
    let mut d = effects::DisplacedGroups::default();
    let moved = d.add(rustgis_map::Shapes::Refs(&geoms), &mut rows, 5.0, None, |r| !off(r), |_| (unseen, Vec::new(), 0.0, 0.0), |_| false);
    assert_eq!(moved, [2, 3]);
    assert_eq!(rows, [true, true, false, false]);
}

/// A displaced layer drawn in symbol levels: its displaced points draw their marks a point at a
/// time, said; with levels off, or no marks, nothing is said.
#[test]
fn displaced_points_in_levels_are_said_to_draw_their_marks_a_point_at_a_time() {
    let d = Displacement { distance: 20.0, ring: None, ..Displacement::default() };
    let mut m = points(&[0.0, 0.0], d);
    let v = view(10.0);
    m.camera = v.camera;
    let said = |m: &mut Map| {
        approximations::take();
        render(m, &v).unwrap();
        approximations::take().iter().any(|n| {
            n.loss == Some(rustgis_data::loss::LossCode::ApproximatedLevels)
                && n.contains("displaced points draw their marks a point at a time")
        })
    };
    m.layers[0].stroke_levels = true;
    assert!(!said(&mut m), "no marks");
    let mark = |size: f32| LineStroke {
        markers: Some(rustgis_map::LineMarkers { size, at: rustgis_map::Placements::FIRST, ..Default::default() }),
        ..LineStroke::default()
    };
    m.layers[0].line_strokes = vec![mark(8.0), mark(4.0)];
    assert!(said(&mut m));
    m.layers[0].stroke_levels = false;
    assert!(!said(&mut m), "levels off");
    // Points too far apart to group, each drawn at its own place in levels: nothing said.
    let mut apart = points(&[-80.0, 80.0], Displacement { distance: 20.0, ring: None, ..Displacement::default() });
    apart.camera = v.camera;
    apart.layers[0].line_strokes = vec![mark(8.0), mark(4.0)];
    apart.layers[0].stroke_levels = true;
    assert!(!said(&mut apart), "no group");
}
