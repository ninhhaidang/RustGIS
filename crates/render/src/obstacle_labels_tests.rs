//! A layer's points, lines, polygon outlines or fills as obstacles for labels (#3526, #3613,
//! #3675, #3696): a label whose class's weight isn't above the layer's obstacle weight isn't
//! placed over one of them.

use super::*;
use rustgis_data::{Dataset, Field, FieldType, Value};
use rustgis_map::{Camera, LabelPlacement};

fn view() -> View {
    let camera = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 100.0, bearing: 0.0, pitch: 0.0 };
    View { width: 800.0, height: 600.0, pixels_per_point: 1.0, camera, sky: false }
}

/// The longitude and latitude under a place on the screen.
fn at(v: &View, (x, y): (f32, f32)) -> Coord {
    rustgis_geom::merc_to_lonlat(v.camera.to_map(f64::from(x), f64::from(y), v.width, v.height))
}

/// A point layer of the places `points`, each named or left without a name.
fn points(m: &mut Map, layer: &str, points: &[(Coord, Option<&str>)]) -> u32 {
    let mut d = Dataset::new(layer, GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for &(p, name) in points {
        d.push(Some(Geometry::Point(p)), vec![name.map_or(Value::Null, |n| Value::Text(n.into()))]);
    }
    m.add_dataset(d)
}

/// A map with one town, "Town", at the view's centre.
fn town() -> (Map, u32) {
    let mut m = Map::new("Map");
    let id = points(&mut m, "towns", &[(Coord::new(0.0, 0.0), Some("Town"))]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    (m, id)
}

/// A layer, its labels off, with one 16 point marker without an outline at `p` and the obstacle
/// weight `weight`.
fn obstacle(m: &mut Map, p: Coord, weight: u8) -> u32 {
    let id = points(m, "hospitals", &[(p, None)]);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 16.0, stroke_width: 0.0, ..l.symbol(0) });
    l.labels.enabled = false;
    l.labels.obstacle_weight = weight;
    id
}

fn label_of(r: &Rendered) -> Option<PlacedLabel> {
    r.labels.iter().find(|l| l.text == "Town").cloned()
}

fn placed(m: &mut Map, v: &View) -> Option<(f32, f32)> {
    label_of(&render(m, v).unwrap()).map(|l| (l.x, l.y))
}

/// Where the town's label goes with nothing in its way.
fn free(m: &Map, v: &View) -> (f32, f32) {
    placed(&mut m.clone(), v).unwrap()
}

fn near(a: (f32, f32), b: (f32, f32)) -> bool {
    (a.0 - b.0).hypot(a.1 - b.1) < 1.0
}

/// Whether the town's label, as `r` placed it, reaches the screen place `p`.
fn covers(r: &Rendered, p: (f32, f32)) -> bool {
    label_of(r).is_some_and(|l| {
        let face = text::Face { bold: false, italic: false, serif: false, family: None };
        let (hw, hh) = (text::spaced_block_width("Town", l.size, face, 0.0) / 2.0, text::block_height("Town", l.size) / 2.0);
        (l.center_x() - p.0).abs() < hw && (l.y - p.1).abs() < hh
    })
}

#[test]
fn a_layer_with_no_obstacle_weight_moves_nothing() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 0);
    assert!(near(placed(&mut m, &v).unwrap(), here));
}

#[test]
fn a_label_no_heavier_than_the_obstacle_tries_another_place() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.other_positions = true;
    let v = view();
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 5);
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_some() && !covers(&r, here), "{:?}", label_of(&r));
}

#[test]
fn with_no_other_place_it_is_unplaced() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 5);
    m.label_display.show_unplaced = true;
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_none(), "{:?}", label_of(&r));
    assert_eq!(r.unplaced.iter().filter(|l| l.text == "Town").count(), 1);
}

#[test]
fn a_heavier_label_goes_over_the_obstacle() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.weight = 6;
    let v = view();
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 5);
    assert!(near(placed(&mut m, &v).unwrap(), here));
}

#[test]
fn weight_ten_keeps_the_heaviest_label_off_but_not_one_moved_by_hand() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.weight = 10;
    let v = view();
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 10);
    assert_eq!(placed(&mut m, &v), None);
    let to = at(&v, here);
    let layer = m.layer_mut(id).unwrap();
    let feature = layer.dataset.features.first().unwrap().id;
    layer.labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: feature, at: [to.x, to.y], line: None }];
    assert!(near(placed(&mut m, &v).unwrap(), here), "moved by hand, where it was put");
}

#[test]
fn a_class_showing_all_labels_goes_over_the_obstacle() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.show_all = true;
    let v = view();
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 10);
    assert!(near(placed(&mut m, &v).unwrap(), here));
}

#[test]
fn a_label_never_keeps_off_its_own_point() {
    let (mut m, id) = town();
    let l = m.layer_mut(id).unwrap();
    l.labels.default.placement = LabelPlacement::Center;
    l.labels.obstacle_weight = 10;
    assert!(placed(&mut m, &view()).is_some());
}

#[test]
fn another_point_of_its_own_layer_is_an_obstacle() {
    let v = view();
    let (m, _) = town();
    let here = free(&m, &v);
    // The town, and a point with no name where its name would go.
    let mut m = Map::new("Map");
    let id = points(&mut m, "towns", &[(Coord::new(0.0, 0.0), Some("Town")), (at(&v, here), None)]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    assert!(near(placed(&mut m, &v).unwrap(), here), "weight 0");
    m.layer_mut(id).unwrap().labels.obstacle_weight = 5;
    assert_eq!(placed(&mut m, &v), None);
}

#[test]
fn points_not_drawn_are_no_obstacle() {
    let v = view();
    let (base, _) = town();
    let here = free(&base, &v);
    let hide: [(&str, fn(&mut rustgis_map::Layer)); 3] = [
        ("hidden", |l| l.visible = false),
        ("out of its scale range", |l| l.min_scale = Some(1.0)),
        ("left out by its query", |l| l.definition_query = Some("name = 'none'".into())),
    ];
    for (case, set) in hide {
        let mut m = base.clone();
        let id = obstacle(&mut m, at(&v, here), 10);
        set(m.layer_mut(id).unwrap());
        assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)), "{case}");
    }
}

#[test]
fn a_locked_label_stays_where_it_was_locked() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    let id = obstacle(&mut m, at(&v, here), 0);
    m.label_display.locked = true;
    assert!(near(placed(&mut m, &v).unwrap(), here));
    m.layer_mut(id).unwrap().labels.obstacle_weight = 10;
    assert!(near(placed(&mut m, &v).unwrap(), here));
}

#[test]
fn a_callouts_free_spot_is_off_the_obstacles() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.callout = Some(60.0);
    let v = view();
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 5);
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_some_and(|l| l.collide.callout.is_some()), "{:?}", label_of(&r));
    assert!(!covers(&r, here));
}

#[test]
fn turned_tilted_and_globe_views_keep_off_too() {
    for (bearing, pitch, globe) in [(90.0, 0.0, false), (0.0, 30.0, false), (30.0, 30.0, false), (0.0, 0.0, true)] {
        let (mut m, _) = town();
        if globe {
            m.projection = rustgis_map::Projection::Globe;
        }
        let mut v = view();
        (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
        let here = free(&m, &v);
        obstacle(&mut m, at(&v, here), 5);
        let r = render(&mut m, &v).unwrap();
        assert!(label_of(&r).is_none(), "turned {bearing}, tilted {pitch}, globe {globe}: {:?}", label_of(&r));
    }
}

/// A frame drawn from a kept picture, or with a layer's kept labels, keeps off as one drawn
/// whole does.
#[test]
fn a_frame_drawn_from_a_kept_one_keeps_off_too() {
    let v = view();
    let (mut m, towns) = town();
    let here = free(&m, &v);
    let hospitals = obstacle(&mut m, at(&v, here), 5);
    m.layers.swap(0, 1);
    for (i, id) in [towns, towns, towns, towns, hospitals, towns].into_iter().enumerate() {
        let l = m.layer_mut(id).unwrap();
        let size = 16.0 + (i % 2) as f32;
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size, ..l.symbol(0) });
        assert_eq!(placed(&mut m, &v), None, "frame {i}");
    }
}

#[test]
fn a_tile_label_keeps_off_the_obstacle() {
    let text = PlacedLabel { x: 100.0, y: 100.0, text: "Road".into(), ..tests::label("Road", 100.0, None, 0.0) };
    let point = Obstacle { owner: (1, 1), x: 100.0, y: 100.0, r: 8.0, weight: 1 };
    let place = |obstacles: Vec<Obstacle>| {
        place_labels_with_previews([tile_candidate(text.clone(), 0.0, 0)], Vec::new(), obstacles, 400.0, 300.0, false, true).labels.len()
    };
    assert_eq!(place(Vec::new()), 1);
    assert_eq!(place(vec![point]), 0);
}

#[test]
fn many_obstacles_are_placed_quickly() {
    let cands: Vec<Candidate> = (0..20_000)
        .map(|i| {
            let (x, y) = ((i % 200) as f32 * 10.0, (i / 200) as f32 * 10.0);
            let l = PlacedLabel { x, y, ..tests::label("ab", x, None, 0.0) };
            let alternatives = [(-6.0, -6.0), (6.0, -6.0), (-6.0, 6.0), (6.0, 6.0), (-8.0, 0.0), (8.0, 0.0), (0.0, 8.0)]
                .map(|(dx, dy)| LabelPlace::from((x + dx, y + dy)))
                .to_vec();
            Candidate { alternatives, ..(l, -f64::from(i), (1, i as u64, 0, 0)).into() }
        })
        .collect();
    let obstacles: Vec<Obstacle> = (0..200_000)
        .map(|i| Obstacle { owner: (2, i), x: (i % 500) as f32 * 4.0, y: (i / 500) as f32 * 2.5, r: 2.0, weight: (i % 10) as u8 + 1 })
        .collect();
    let start = web_time::Instant::now();
    place_labels_with_previews(cands, Vec::new(), obstacles, 2000.0, 1000.0, false, true);
    assert!(start.elapsed() < web_time::Duration::from_secs(5), "{:?}", start.elapsed());
}

/// What a band `band` of the tilted view `shown` hands back to place its labels by.
fn gathered(m: &mut Map, band: &View, shown: View) -> Gathered {
    let mut out = Gathered::default();
    render_frame(m, band, false, Backend::Cpu, Labels::Tilted(&shown, &mut out), false, &mut None, &Env::default()).unwrap();
    // The markers standing up are the view's own, as a tilted view hands them over.
    let markers = upright_markers_with(m, &shown, 0.0, &Env::default());
    out.raised = upright_obstacles(m, &shown, &markers, out.obstacles.len());
    out
}

/// The view tilted 30 degrees.
fn tilted() -> View {
    let mut v = view();
    v.camera.pitch = 30.0;
    v
}

/// Every obstacle of a tilted view: those of its bands and those of its markers standing up.
fn held(g: &Gathered) -> Vec<Obstacle> {
    g.obstacles.iter().chain(&g.raised).copied().collect()
}

/// In a tilted view an obstacle reaches as far as its marker does on the screen: one standing up
/// is drawn at the view's size, smaller further away; one on the ground as large as its band is
/// shown. Held to a reference scale or not.
#[test]
fn a_tilted_views_obstacles_reach_as_far_as_their_markers() {
    let mut shown = view();
    shown.camera.pitch = 45.0;
    // A flat band at half the sharpness: each of its points is two of the view's at the centre.
    let mut band = view();
    band.camera.res = 200.0;
    let scale = Map::new("Map").ground_res_at(&shown.camera) / rustgis_geom::PIXEL_M;
    // Far from the centre, where upright markers shrink; and at it.
    let far = shown.camera.to_map(400.0, 100.0, shown.width, shown.height);
    let k = shown.camera.depth_scale(far, shown.height).unwrap();
    assert!(k < 0.9, "{k}");
    for reference in [None, Some(scale)] {
        let mut m = Map::new("Map");
        let id = obstacle(&mut m, rustgis_geom::merc_to_lonlat(far), 5);
        m.layer_mut(id).unwrap().reference_scale = reference;
        let r = held(&gathered(&mut m, &band, shown))[0].r;
        assert!((r - 9.6 * k as f32).abs() < 0.5, "upright, {reference:?}: {r}, k {k}");
        // Blended, its markers lie on the ground, drawn on the band.
        let mut m = Map::new("Map");
        let id = obstacle(&mut m, Coord::new(0.0, 0.0), 5);
        let l = m.layer_mut(id).unwrap();
        (l.reference_scale, l.blend) = (reference, rustgis_map::effects::Blend::Multiply);
        let r = held(&gathered(&mut m, &band, shown))[0].r;
        // Its band's marker, held to the reference scale, is half the size.
        let on_band = if reference.is_some() { 4.8 } else { 9.6 };
        let o = shown.camera.to_screen(Coord::new(0.0, 0.0), shown.width, shown.height);
        let e = shown.camera.to_screen(band.camera.to_map(400.0 + on_band, 300.0, band.width, band.height), shown.width, shown.height);
        let expected = (e.0 - o.0).hypot(e.1 - o.1) as f32;
        assert!((r - expected).abs() < 0.5, "ground, {reference:?}: {r}, expected {expected}");
    }
}

/// Only the points near enough the frame to reach a label are gathered, so a layer costs what is
/// in view.
#[test]
fn points_far_off_the_view_are_not_gathered() {
    let mut m = Map::new("Map");
    let id = points(&mut m, "hospitals", &[(Coord::new(0.0, 0.0), None), (Coord::new(20.0, 0.0), None)]);
    m.layer_mut(id).unwrap().labels.obstacle_weight = 5;
    let mut shown = view();
    shown.camera.pitch = 30.0;
    assert_eq!(held(&gathered(&mut m, &view(), shown)).len(), 1);
}

/// A marker sized under a point is drawn at one point, and takes that room.
#[test]
fn a_marker_of_no_size_reaches_as_far_as_it_is_drawn() {
    let mut m = Map::new("Map");
    let id = obstacle(&mut m, Coord::new(0.0, 0.0), 5);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 0.0, ..l.symbol(0) });
    let r = held(&gathered(&mut m, &view(), tilted()))[0].r;
    assert!((r - 0.6).abs() < 0.01, "{r}");
}

/// Points in one point of the screen are one obstacle, so what a frame holds follows its size,
/// not the layer's rows. With more than one feature there, none goes over it; the points of one
/// feature stay its own.
#[test]
fn points_in_one_point_of_the_screen_are_one_obstacle() {
    let v = view();
    let at_screen = |x: f32, y: f32| at(&v, (x, y));
    let crowd: Vec<_> = (0..1000).map(|i| (at_screen(400.0 + (i % 10) as f32 * 0.02, 300.0), None)).collect();
    let mut m = Map::new("Map");
    let id = points(&mut m, "hospitals", &[crowd, vec![(at_screen(410.0, 300.0), None)]].concat());
    m.layer_mut(id).unwrap().labels.obstacle_weight = 5;
    let held = held(&gathered(&mut m, &v, v));
    assert_eq!(held.len(), 2, "{held:?}");

    // Two features in one place, labelled on their points: it is the point each marks.
    let mut m = Map::new("Map");
    let here = Coord::new(0.0, 0.0);
    let id = points(&mut m, "towns", &[(here, Some("Town")), (here, None)]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.placement = LabelPlacement::Center;
    l.labels.obstacle_weight = 5;
    assert!(placed(&mut m, &v).is_some());

    // One feature of two points in one place: still its own.
    let mut m = Map::new("Map");
    let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::MultiPoint(vec![here, here])), vec![Value::Text("Town".into())]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.placement = LabelPlacement::Center;
    l.labels.obstacle_weight = 5;
    assert!(placed(&mut m, &v).is_some());
}

/// A point that draws nothing is in no label's way: a symbol with nothing visible, or a layer
/// wholly transparent, in a frame drawn whole or from a kept one.
#[test]
fn points_that_draw_nothing_are_no_obstacle() {
    let v = view();
    let (base, towns) = town();
    let here = free(&base, &v);
    let mut m = base.clone();
    let id = obstacle(&mut m, at(&v, here), 10);
    let l = m.layer_mut(id).unwrap();
    let none = Rgba::new(0, 0, 0, 0);
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { fill: none, stroke: none, ..l.symbol(0) });
    assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)), "nothing visible");
    let mut m = base;
    let hospitals = obstacle(&mut m, at(&v, here), 10);
    m.layers.swap(0, 1);
    for (i, t) in [0.0, 0.0, 100.0, 100.0, 0.0].into_iter().enumerate() {
        m.layer_mut(hospitals).unwrap().transparency = t;
        let l = m.layer_mut(towns).unwrap();
        let size = 8.0 + (i % 2) as f32;
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size, ..l.symbol(0) });
        assert_eq!(placed(&mut m, &v).is_some(), t == 100.0, "frame {i}, transparency {t}");
    }
}

/// A marker's outline is part of how far it reaches.
#[test]
fn a_markers_outline_reaches_as_far_as_it_is_drawn() {
    let mut m = Map::new("Map");
    let id = obstacle(&mut m, Coord::new(0.0, 0.0), 5);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 2.0, stroke_width: 20.0, ..l.symbol(0) });
    let r = held(&gathered(&mut m, &view(), tilted()))[0].r;
    assert!((r - 11.2).abs() < 0.01, "{r}");
}

/// A label never keeps off an obstacle where the point it marks is, whichever layer holds it:
/// an annotation on its source's point, a layer added twice. A polygon's label marks no point,
/// so one at its label point is in its way.
#[test]
fn a_label_goes_over_the_point_it_marks_in_any_layer() {
    let v = view();
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.placement = LabelPlacement::Center;
    let mut off = m.clone();
    obstacle(&mut m, Coord::new(0.0, 0.0), 10);
    assert!(placed(&mut m, &v).is_some());
    // Off its point, it is in the way.
    obstacle(&mut off, at(&v, (404.0, 300.0)), 10);
    assert!(placed(&mut off, &v).is_none());
    let mut m = Map::new("Map");
    let h = 0.1;
    let ring = [(-h, -h), (h, -h), (h, h), (-h, h), (-h, -h)].map(|(x, y)| Coord::new(x, y)).to_vec();
    let mut d = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Text("Town".into())]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    assert!(placed(&mut m, &v).is_some());
    obstacle(&mut m, Coord::new(0.0, 0.0), 10);
    assert!(placed(&mut m, &v).is_none());
}

/// An obstacle on the ground reaches as far as its band's marker does there: from its east point,
/// else its west, else as large as its band, never dropped for one point that doesn't project.
#[test]
fn a_ground_obstacles_reach_does_not_depend_on_one_point_showing() {
    let near_the_edge = |x: f32, y: f32| (x < 100.0).then_some((2.0 * x, 2.0 * y));
    assert_eq!(shown_reach(&near_the_edge, (50.0, 50.0), 5.0), 10.0, "east shows");
    // The east point past the edge: the west one measures it.
    assert_eq!(shown_reach(&near_the_edge, (98.0, 50.0), 5.0), 10.0);
    let nowhere_else = |x: f32, y: f32| ((x - 98.0).abs() < 1e-3).then_some((x, y));
    assert_eq!(shown_reach(&nowhere_else, (98.0, 50.0), 5.0), 5.0, "else its band's size");
}

/// With no obstacle the placement makes no grid for them.
#[test]
fn no_obstacles_make_no_grid() {
    assert!(Obstacles::new(Vec::new(), 400.0, 300.0).grid.is_none());
    let far = Obstacle { owner: (1, 1), x: 1e9, y: 0.0, r: 2.0, weight: 5 };
    assert!(Obstacles::new(vec![far], 400.0, 300.0).grid.is_none(), "none kept");
}

/// A tilted view's standing-up obstacles are the markers it draws: a layer out of scale range at
/// the view's centre draws none there, however far bands with another scale gather it.
#[test]
fn a_tilted_views_upright_obstacles_follow_the_markers_drawn() {
    let mut shown = view();
    shown.camera.pitch = 60.0;
    let far = shown.camera.to_map(400.0, 150.0, shown.width, shown.height);
    let mut m = Map::new("Map");
    let id = points(&mut m, "towns", &[(rustgis_geom::merc_to_lonlat(far), Some("Town"))]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    let here = placed(&mut m, &shown).expect("a town in the far part of the view");
    let centre = m.ground_res_at(&shown.camera) / rustgis_geom::PIXEL_M;
    let hospitals = obstacle(
        &mut m,
        rustgis_geom::merc_to_lonlat(shown.camera.to_map(f64::from(here.0), f64::from(here.1), shown.width, shown.height)),
        10,
    );
    assert!(placed(&mut m, &shown).is_none(), "in range everywhere, its marker is in the way");
    // Out of range at the centre, in range at the far bands: no marker is drawn, none is in the way.
    m.layer_mut(hospitals).unwrap().max_scale = Some(centre * 1.2);
    assert!(placed(&mut m, &shown).is_some_and(|p| near(p, here)));
}

/// A picture marker that doesn't draw falls back to a circle, and is an obstacle as that circle:
/// as far as it reaches with its outline, and none with nothing visible.
#[test]
fn a_picture_marker_drawn_as_a_circle_is_an_obstacle_as_the_circle() {
    let reach_of = |fill: Rgba, stroke: Rgba, size: f32, stroke_width: f32| {
        let mut m = Map::new("Map");
        let id = obstacle(&mut m, Coord::new(0.0, 0.0), 5);
        let l = m.layer_mut(id).unwrap();
        let marker = Marker::Picture(rustgis_map::Picture::default());
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { fill, stroke, size, stroke_width, marker });
        held(&gathered(&mut m, &view(), tilted())).first().map(|o| o.r)
    };
    let (none, red) = (Rgba::new(0, 0, 0, 0), Rgba::new(200, 0, 0, 255));
    assert_eq!(reach_of(none, none, 8.0, 1.0), None, "nothing visible");
    let r = reach_of(red, red, 2.0, 20.0).unwrap();
    assert!((r - 11.2).abs() < 0.01, "{r}");
}

/// A Show All label stays over an obstacle: no callout search starts for a crowd of obstacles
/// alone, though it still does for one of labels.
#[test]
fn a_show_all_label_with_callouts_stays_over_an_obstacle() {
    let v = view();
    let (mut m, id) = town();
    let l = m.layer_mut(id).unwrap();
    (l.labels.default.show_all, l.labels.default.callout) = (true, Some(60.0));
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 10);
    let r = render(&mut m, &v).unwrap();
    let label = label_of(&r).expect("shown");
    assert!(near((label.x, label.y), here) && label.collide.callout.is_none(), "{label:?}");
}

/// On the ground of a tilted view a marker reaches farther up and down the screen than across
/// it: the larger reach is the obstacle's.
#[test]
fn a_ground_obstacles_reach_takes_the_larger_way() {
    let taller = |x: f32, y: f32| Some((2.0 * x, 3.0 * y));
    assert_eq!(shown_reach(&taller, (50.0, 50.0), 5.0), 15.0);
    let wider = |x: f32, y: f32| Some((3.0 * x, 2.0 * y));
    assert_eq!(shown_reach(&wider, (50.0, 50.0), 5.0), 15.0);
}

/// What a frame holds of an obstacle layer follows the frame, whatever its markers' size: points
/// in one point of the screen are one obstacle, and a marker counts as no more than
/// [`MAX_OBSTACLE_REACH`] from its centre, so it spans few cells of the placement grid.
#[test]
fn big_markers_keep_the_obstacles_and_their_grid_small() {
    let mut merged = Vec::new();
    let mut cells = ObstacleMerge::default();
    // 200,000 points over a 2000 × 1500 frame, each of a marker 2,000 points across.
    for i in 0..200_000u64 {
        let (x, y) = ((i * 7919 % 2000) as f32, (i * 104_729 % 1500) as f32);
        cells.add(&mut merged, Obstacle { owner: (1, i), x, y, r: 1000.0, weight: 5 }, usize::MAX);
    }
    assert!(merged.iter().all(|o| o.r <= MAX_OBSTACLE_REACH + 1.0), "no marker counts beyond its limit, merged ones apart");
    let obstacles = Obstacles::new(merged, 2000.0, 1500.0);
    // A box 64 points across spans at most 3 × 3 of the grid's cells of 32 points or more.
    assert!(obstacles.references() <= 200_000 * 9, "{}", obstacles.references());
}

/// Two points in one point of the screen merge into one obstacle covering both, and each
/// feature's label still goes over its own point; a point 3 points off is another obstacle, so
/// one label's point is never what lets it over another's.
#[test]
fn merged_points_keep_each_features_exemption() {
    let v = view();
    // Two towns in one point of the screen, both labelled on their points, with an obstacle
    // weight that would keep them off each other: they are one obstacle at the point's centre.
    let (a, b) = (at(&v, (400.0, 300.0)), at(&v, (400.3, 300.2)));
    let mut m = Map::new("Map");
    let id = points(&mut m, "towns", &[(a, Some("Town")), (b, Some("Other"))]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.placement = LabelPlacement::Center;
    l.labels.obstacle_weight = 5;
    let labels = render(&mut m, &v).unwrap().labels;
    assert!(labels.iter().any(|l| l.text == "Town") || labels.iter().any(|l| l.text == "Other"), "{labels:?}");
    // A neighbour 3 points away is in the way of the label over the point beside it.
    let mut m = Map::new("Map");
    let id = points(&mut m, "towns", &[(a, Some("Town")), (at(&v, (403.0, 300.0)), None)]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.placement = LabelPlacement::Center;
    l.labels.obstacle_weight = 5;
    assert_eq!(placed(&mut m, &v), None);
}

/// The merged obstacle covers each point it took.
#[test]
fn a_merged_obstacle_still_covers_each_of_its_points() {
    let mut merged = Vec::new();
    let mut cells = ObstacleMerge::default();
    let points = [(100.0, 100.0), (100.4, 100.4)];
    for (i, (x, y)) in points.into_iter().enumerate() {
        cells.add(&mut merged, Obstacle { owner: (1, i as u64), x, y, r: 6.0, weight: 5 }, usize::MAX);
    }
    assert_eq!(merged.len(), 1);
    let o = merged[0];
    assert_eq!(o.owner, (1, NO_OWNER), "of more than one feature, none's own");
    for (x, y) in points {
        assert!((o.x - x).hypot(o.y - y) + 6.0 <= o.r + 1e-3, "{o:?} covers ({x}, {y})");
    }
}

/// A plain marker the drawing doesn't reach, centred past its cull, is no obstacle.
#[test]
fn a_plain_marker_the_drawing_culls_is_no_obstacle() {
    let v = view();
    let mut m = Map::new("Map");
    let id = points(&mut m, "towns", &[(at(&v, (0.0, 300.0)), Some("Town"))]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.placement = LabelPlacement::Center;
    // A marker 60 points across centred 42 past the left edge: its disc reaches x = -10, but the
    // map draws nothing centred past 5% of the view's width.
    let id = obstacle(&mut m, at(&v, (-42.0, 300.0)), 10);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 60.0, ..l.symbol(0) });
    assert!(placed(&mut m, &v).is_some());
}

/// A marker that draws nothing, a space, is no obstacle.
#[test]
fn a_blank_character_marker_is_no_obstacle() {
    let mut m = Map::new("Map");
    let id = obstacle(&mut m, Coord::new(0.0, 0.0), 5);
    let l = m.layer_mut(id).unwrap();
    let marker = Marker::Char(rustgis_map::symbology::Glyph::new(' ', ""));
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { marker, ..l.symbol(0) });
    assert!(held(&gathered(&mut m, &view(), tilted())).is_empty());
}

/// An image marker of a wholly transparent layer standing up in a tilted view is no obstacle,
/// where one with some opacity is.
#[test]
fn a_transparent_images_upright_obstacle_is_none() {
    use base64::Engine;
    let mut red = tiny_skia::Pixmap::new(4, 4).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let png = base64::engine::general_purpose::STANDARD.encode(red.encode_png().unwrap());
    let on = |transparency: f32| {
        let mut m = Map::new("Map");
        let id = obstacle(&mut m, Coord::new(0.0, 0.0), 5);
        let l = m.layer_mut(id).unwrap();
        let marker = Marker::Picture(rustgis_map::Picture::new(&png));
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { marker, size: 12.0, ..l.symbol(0) });
        l.transparency = transparency;
        held(&gathered(&mut m, &view(), tilted())).len()
    };
    assert_eq!((on(0.0), on(100.0)), (1, 0));
}

/// An image too wide to draw (100,000 pixels across or more) is the circle `draw_marker` falls
/// back to, an obstacle as that circle is.
#[test]
fn an_image_too_wide_to_draw_is_the_circle_it_falls_back_to() {
    use base64::Engine;
    let mut red = tiny_skia::Pixmap::new(4, 4).unwrap();
    red.fill(tiny_skia::Color::from_rgba8(255, 0, 0, 255));
    let png = base64::engine::general_purpose::STANDARD.encode(red.encode_png().unwrap());
    let reach_of = |size: f32| {
        let mut m = Map::new("Map");
        let id = obstacle(&mut m, Coord::new(0.0, 0.0), 5);
        let l = m.layer_mut(id).unwrap();
        let none = Rgba::new(0, 0, 0, 0);
        let marker = Marker::Picture(rustgis_map::Picture::new(&png));
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { fill: none, stroke: none, size, stroke_width: 0.0, marker });
        held(&gathered(&mut m, &view(), tilted())).first().map(|o| o.r)
    };
    assert!(reach_of(12.0).is_some(), "an image that draws is in the way");
    assert_eq!(reach_of(150_000.0), None, "too wide to draw, a circle with nothing visible");
}

/// A frame holds only the obstacles memory allows: the points of a layer past the limit are left
/// out of it, said once, and a point in a cell it holds still merges into it.
#[test]
fn obstacles_past_the_limit_are_left_out_and_said() {
    let mut merge = ObstacleMerge::default();
    let mut list = Vec::new();
    let o = |x: f32| Obstacle { owner: (1, x as u64), x, y: 0.0, r: 3.0, weight: 5 };
    assert!(merge.add(&mut list, o(10.0), 2));
    assert!(merge.add(&mut list, o(20.0), 2));
    assert!(!merge.add(&mut list, o(30.0), 2), "a third cell is past the limit");
    assert!(merge.add(&mut list, o(10.2), 2), "a point of a cell it holds merges");
    assert_eq!(list.len(), 2);

    let v = view();
    let mut m = Map::new("Map");
    let places: Vec<_> = (0..10).map(|i| (at(&v, (100.0 + 40.0 * i as f32, 300.0)), None)).collect();
    let id = points(&mut m, "hospitals", &places);
    let l = m.layer_mut(id).unwrap();
    // Blended, its markers lie on the ground: its obstacles are gathered by the bands.
    (l.labels.obstacle_weight, l.blend) = (5, rustgis_map::effects::Blend::Multiply);
    OBSTACLE_LIMIT.with(|l| l.set(Some(3)));
    approximations::take();
    let made = held(&gathered(&mut m, &v, tilted())).len();
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert_eq!(made, 3);
    assert!(said.iter().any(|t| t.starts_with("hospitals: 7 points, lines or polygons in view aren't kept off by labels")), "{said:?}");
}

/// A layer's points far from the view aren't projected: its rows are skipped by their extent,
/// as the drawing skips them.
#[test]
fn rows_far_from_the_view_are_skipped_before_they_are_projected() {
    let v = view();
    let mut m = Map::new("Map");
    let mut places = vec![(at(&v, (400.0, 300.0)), None)];
    places.extend((0..500).map(|i| (Coord::new(40.0 + f64::from(i) * 0.01, 40.0), None)));
    let id = points(&mut m, "hospitals", &places);
    m.layer_mut(id).unwrap().labels.obstacle_weight = 5;
    OBSTACLE_ROWS.with(|c| c.set(0));
    render(&mut m, &v).unwrap();
    assert_eq!(OBSTACLE_ROWS.with(std::cell::Cell::get), 1);
}

/// In a GPU frame, a layer the GPU doesn't draw (a see-through one) is drawn on the CPU, so its plain
/// markers count where the CPU's cull has their point, not the wider one of the GPU's meshes.
#[test]
fn a_gpu_frames_cpu_layer_is_culled_as_the_cpu_does() {
    let v = view();
    let mut m = Map::new("Map");
    let id = points(&mut m, "towns", &[(at(&v, (0.0, 300.0)), Some("Town"))]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.placement = LabelPlacement::Center;
    let id = obstacle(&mut m, at(&v, (-42.0, 300.0)), 10);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 60.0, ..l.symbol(0) });
    l.transparency = 50.0;
    let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &v, Backend::Gpu) else { panic!("a gpu scene") };
    assert!(scene.labels.iter().any(|l| l.text == "Town"), "{:?}", scene.labels);
}

/// The points of a graphics layer (its text and images) are no obstacle, as the guide says.
#[test]
fn a_graphics_layers_points_are_no_obstacle() {
    let v = view();
    let (mut m, _) = town();
    let here = free(&m, &v);
    let id = obstacle(&mut m, at(&v, here), 10);
    assert_eq!(placed(&mut m.clone(), &v), None, "an ordinary layer's point is in the way");
    m.layer_mut(id).unwrap().graphics = true;
    assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)));
}

/// A frame with few obstacles doesn't ask the system for the memory left: a tilted view makes a
/// frame for each of its bands.
#[test]
fn a_frame_with_few_obstacles_asks_nothing_of_the_system() {
    let v = view();
    let (mut m, _) = town();
    let here = free(&m, &v);
    obstacle(&mut m, at(&v, here), 5);
    OBSTACLE_ASKED.with(|c| c.set(0));
    render(&mut m, &v).unwrap();
    assert_eq!(OBSTACLE_ASKED.with(std::cell::Cell::get), 0);
}

/// The bands of a tilted view share one list of obstacles: bands that overlap, a point within the
/// margin of two of them, make it once, and what the frame may hold is for all of them.
#[test]
fn a_tilted_views_bands_share_their_obstacles_and_their_limit() {
    let v = view();
    let mut shown = view();
    shown.camera.pitch = 30.0;
    let mut m = Map::new("Map");
    let places: Vec<_> = (0..10).map(|i| (at(&v, (100.0 + 40.0 * i as f32, 300.0)), None)).collect();
    let id = points(&mut m, "hospitals", &places);
    let l = m.layer_mut(id).unwrap();
    // Blended, its markers lie on the ground: its obstacles come from the bands.
    (l.labels.obstacle_weight, l.blend) = (5, rustgis_map::effects::Blend::Multiply);
    let two_bands = |m: &mut Map| {
        let mut out = Gathered::default();
        for _ in 0..2 {
            render_frame(m, &v, false, Backend::Cpu, Labels::Tilted(&shown, &mut out), false, &mut None, &Env::default()).unwrap();
        }
        out.obstacles.len()
    };
    let one = {
        let mut out = Gathered::default();
        render_frame(&mut m, &v, false, Backend::Cpu, Labels::Tilted(&shown, &mut out), false, &mut None, &Env::default()).unwrap();
        out.obstacles.len()
    };
    assert!(one >= 5, "{one}");
    assert_eq!(two_bands(&mut m), one, "the same points in two bands are made once");
    OBSTACLE_LIMIT.with(|l| l.set(Some(4)));
    let limited = two_bands(&mut m);
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(limited <= 4, "{limited}");
}

/// A ground marker shown near the camera counts as no more than the limit, as on the flat map.
#[test]
fn a_ground_obstacle_shown_larger_counts_no_more_than_the_limit() {
    let mut shown = view();
    shown.camera.pitch = 45.0;
    let low = shown.camera.to_map(400.0, 500.0, shown.width, shown.height);
    let mut m = Map::new("Map");
    let id = obstacle(&mut m, rustgis_geom::merc_to_lonlat(low), 5);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 50.0, ..l.symbol(0) });
    l.blend = rustgis_map::effects::Blend::Multiply;
    let all = held(&gathered(&mut m, &view(), shown));
    assert_eq!(all.len(), 1, "{all:?}");
    assert!(all[0].r <= MAX_OBSTACLE_REACH + 0.01, "{}", all[0].r);
}

/// A streamed point layer with an obstacle weight and its labels off still reads only the features
/// near the view: its markers count only where the drawing's cull has their point, which the read
/// holds.
#[test]
fn an_obstacle_only_point_layer_still_reads_its_view_only() {
    let mut m = Map::new("Map");
    let id = obstacle(&mut m, Coord::new(0.0, 0.0), 5);
    let layer = m.layer(id).unwrap();
    assert!(draws_in_view_only(layer, true, false, false));
    // With its labels on, labels reach in from beyond the view: all of it.
    let mut labelled = layer.clone();
    labelled.labels.enabled = true;
    assert!(!draws_in_view_only(&labelled, true, false, false));
}

/// Bands that each fit the limit but not together leave points out at the sink they share, and
/// say so, as a flat frame does.
#[test]
fn bands_that_pass_the_limit_together_say_what_they_left_out() {
    let v = view();
    let mut shown = view();
    shown.camera.pitch = 30.0;
    let layer = |name: &str, y: f32| {
        let mut m = Map::new("Map");
        let places: Vec<_> = (0..10).map(|i| (at(&v, (100.0 + 40.0 * i as f32, y)), None)).collect();
        let id = points(&mut m, name, &places);
        let l = m.layer_mut(id).unwrap();
        (l.labels.obstacle_weight, l.blend) = (5, rustgis_map::effects::Blend::Multiply);
        m
    };
    let (mut a, mut b) = (layer("hospitals", 300.0), layer("clinics", 400.0));
    let mut out = Gathered::default();
    let band = |m: &mut Map, out: &mut Gathered| {
        render_frame(m, &v, false, Backend::Cpu, Labels::Tilted(&shown, out), false, &mut None, &Env::default()).unwrap();
        out.obstacles.len()
    };
    let one = band(&mut a, &mut out);
    assert!(one >= 5, "{one}");
    OBSTACLE_LIMIT.with(|l| l.set(Some(one + 2)));
    approximations::take();
    band(&mut b, &mut out);
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(out.obstacles.len() <= one + 2, "{}", out.obstacles.len());
    let lost = format!("clinics: {} points, lines or polygons in view aren't kept off by labels", one - 2);
    assert!(said.iter().any(|t| t.starts_with(&lost)), "{lost}: {said:?}");
}

/// What a layer's chunks, or a tilted view's bands, each leave out is said as one total.
#[test]
fn what_is_left_out_is_said_as_one_total() {
    approximations::take();
    approximations::obstacles_left_out("hospitals", 3);
    approximations::obstacles_left_out("hospitals", 4);
    approximations::obstacles_left_out("clinics", 1);
    let said = approximations::take();
    assert!(said.iter().any(|t| t.starts_with("hospitals: 7 points, lines or polygons in view")), "{said:?}");
    assert!(said.iter().any(|t| t.starts_with("clinics: 1 points, lines or polygons in view")), "{said:?}");
    assert!(approximations::take().is_empty(), "said once, then forgotten");
}

/// The markers standing up in a tilted view are held to the frame's limit as the ground ones are,
/// and say what they leave out; none while labels are paused.
#[test]
fn standing_markers_share_the_frames_limit_and_are_none_when_paused() {
    let shown = tilted();
    let v = view();
    let mut m = Map::new("Map");
    let places: Vec<_> = (0..10).map(|i| (at(&v, (100.0 + 40.0 * i as f32, 300.0)), None)).collect();
    let id = points(&mut m, "hospitals", &places);
    m.layer_mut(id).unwrap().labels.obstacle_weight = 5;
    let markers = upright_markers_with(&mut m, &shown, 0.0, &Env::default());
    let all = upright_obstacles(&m, &shown, &markers, 0);
    assert!(all.len() >= 5, "{}", all.len());
    OBSTACLE_LIMIT.with(|l| l.set(Some(all.len() + 2)));
    approximations::take();
    let rest = upright_obstacles(&m, &shown, &markers, all.len());
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(rest.len() <= 2, "{}", rest.len());
    assert!(said.iter().any(|t| t.starts_with("hospitals: ") && t.contains("points, lines or polygons in view")), "{said:?}");
    m.label_display.paused = true;
    assert!(upright_obstacles(&m, &shown, &markers, 0).is_empty());
}

/// A view drawn on the GPU that falls back to the CPU draws its bands again: what the first
/// attempt counted as left out is put back as it was, not counted twice.
#[test]
fn a_fallback_does_not_count_what_it_left_out_twice() {
    approximations::take();
    approximations::obstacles_left_out("hospitals", 4);
    let before = approximations::obstacles_counted();
    approximations::obstacles_left_out("hospitals", 4);
    approximations::obstacles_left_out("clinics", 2);
    approximations::obstacles_uncount(before);
    approximations::obstacles_left_out("hospitals", 4);
    let said = approximations::take();
    assert!(said.iter().any(|t| t.starts_with("hospitals: 8 points, lines or polygons in view")), "{said:?}");
    assert!(!said.iter().any(|t| t.starts_with("clinics")), "{said:?}");
}

/// A merged obstacle still reaches no more than the limit the guide says.
#[test]
fn merged_obstacles_reach_no_more_than_the_limit() {
    let mut list = Vec::new();
    let mut merge = ObstacleMerge::default();
    for i in 0..5 {
        merge.add(&mut list, Obstacle { owner: (2, i), x: 10.2, y: 10.1, r: MAX_OBSTACLE_REACH, weight: 5 }, usize::MAX);
    }
    assert_eq!(list.len(), 1);
    assert!(list[0].r <= MAX_OBSTACLE_REACH, "{}", list[0].r);
}

/// A layer wholly transparent takes none of the frame's room: the points of a visible layer after
/// it are all kept, and nothing is said of them.
#[test]
fn a_transparent_layer_takes_none_of_the_frames_room() {
    let v = view();
    let mut m = Map::new("Map");
    for (name, y, transparency) in [("ghosts", 300.0, 100.0), ("clinics", 400.0, 0.0)] {
        let places: Vec<_> = (0..10).map(|i| (at(&v, (100.0 + 40.0 * i as f32, y)), None)).collect();
        let id = points(&mut m, name, &places);
        let l = m.layer_mut(id).unwrap();
        (l.labels.obstacle_weight, l.blend, l.transparency) = (5, rustgis_map::effects::Blend::Multiply, transparency);
    }
    let all = held(&gathered(&mut m, &v, tilted())).len();
    OBSTACLE_LIMIT.with(|l| l.set(Some(12)));
    approximations::take();
    let made = held(&gathered(&mut m, &v, tilted())).len();
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(all >= 5, "{all}");
    assert_eq!(made, all, "the visible layer's points are all kept: {said:?}");
    assert!(said.is_empty(), "{said:?}");
}

/// A stopped frame stops gathering a layer's obstacles part-way, as it stops drawing it.
#[test]
fn a_stopped_frame_stops_gathering_obstacles() {
    let v = view();
    let mut m = Map::new("Map");
    let places: Vec<_> = (0..5000).map(|i| (at(&v, (10.0 + (i % 700) as f32, 10.0 + (i / 700) as f32 * 20.0)), None)).collect();
    let id = points(&mut m, "hospitals", &places);
    m.layer_mut(id).unwrap().labels.obstacle_weight = 5;
    let rows = |stopped: bool| {
        let flag = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let _guard = crate::cancel::install(flag.clone());
        OBSTACLE_ROWS.with(|c| c.set(0));
        OBSTACLE_STOP.with(|s| *s.borrow_mut() = stopped.then_some((100, flag)));
        let _ = render_frame(&mut m.clone(), &v, false, Backend::Cpu, Labels::Own, false, &mut None, &Env::default());
        OBSTACLE_STOP.with(|s| *s.borrow_mut() = None);
        OBSTACLE_ROWS.with(std::cell::Cell::get)
    };
    assert_eq!(rows(false), 5000);
    let stopped = rows(true);
    assert!(stopped <= crate::cancel::EVERY, "{stopped} rows gathered after a stop");
}

// Lines as obstacles (#3613).

/// A layer, its labels off, with one 6 point line from `a` to `b` and the obstacle weight `weight`.
fn road(m: &mut Map, a: Coord, b: Coord, weight: u8) -> u32 {
    let mut d = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Line(vec![vec![a, b]])), vec![Value::Null]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 6.0, ..l.symbol(0) });
    l.labels.enabled = false;
    l.labels.obstacle_weight = weight;
    id
}

/// A road of the weight `weight` straight across the view through the screen place `p`.
fn road_through(m: &mut Map, v: &View, p: (f32, f32), weight: u8) -> u32 {
    road(m, at(v, (p.0 - 300.0, p.1)), at(v, (p.0 + 300.0, p.1)), weight)
}

#[test]
fn a_line_layer_with_no_obstacle_weight_moves_nothing() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    road_through(&mut m, &v, here, 0);
    assert!(near(placed(&mut m, &v).unwrap(), here));
}

#[test]
fn a_label_no_heavier_than_the_line_tries_another_place() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.other_positions = true;
    let v = view();
    let here = free(&m, &v);
    road_through(&mut m, &v, here, 5);
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_some() && !covers(&r, here), "{:?}", label_of(&r));
}

#[test]
fn with_no_other_place_a_label_over_a_line_is_unplaced() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    road_through(&mut m, &v, here, 5);
    m.label_display.show_unplaced = true;
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_none(), "{:?}", label_of(&r));
    assert_eq!(r.unplaced.iter().filter(|l| l.text == "Town").count(), 1);
}

#[test]
fn a_heavier_label_goes_over_the_line() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.weight = 6;
    let v = view();
    let here = free(&m, &v);
    road_through(&mut m, &v, here, 5);
    assert!(near(placed(&mut m, &v).unwrap(), here));
}

#[test]
fn a_label_moved_by_hand_or_showing_all_goes_over_the_line() {
    let v = view();
    let (base, id) = town();
    let here = free(&base, &v);
    let mut shown = base.clone();
    shown.layer_mut(id).unwrap().labels.default.show_all = true;
    road_through(&mut shown, &v, here, 10);
    assert!(near(placed(&mut shown, &v).unwrap(), here));
    let mut moved = base;
    road_through(&mut moved, &v, here, 10);
    let to = at(&v, here);
    let layer = moved.layer_mut(id).unwrap();
    let feature = layer.dataset.features.first().unwrap().id;
    layer.labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: feature, at: [to.x, to.y], line: None }];
    assert!(near(placed(&mut moved, &v).unwrap(), here));
}

#[test]
fn a_line_nobody_sees_is_no_obstacle() {
    let v = view();
    let (base, _) = town();
    let here = free(&base, &v);
    let hide: [(&str, fn(&mut rustgis_map::Layer)); 4] = [
        ("a clear stroke", |l| {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke: Rgba::new(0, 0, 0, 0), ..l.symbol(0) });
        }),
        ("hidden", |l| l.visible = false),
        ("out of its scale range", |l| l.min_scale = Some(1.0)),
        ("a transparent layer", |l| l.transparency = 100.0),
    ];
    for (case, set) in hide {
        let mut m = base.clone();
        let id = road_through(&mut m, &v, here, 10);
        set(m.layer_mut(id).unwrap());
        assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)), "{case}");
    }
    // A gradient clear at both ends, until an expression gives one a colour (#2524).
    let mut m = base.clone();
    let id = road_through(&mut m, &v, here, 10);
    let clear = Rgba::new(0, 0, 0, 0);
    let gradient = Some(rustgis_map::LineGradient { from: clear, to: clear });
    m.layer_mut(id).unwrap().line_strokes = vec![LineStroke { gradient, ..LineStroke::default() }];
    assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)), "a clear gradient");
    m.layer_mut(id).unwrap().symbol_by.gradient_to = Some("'red'".into());
    assert!(!placed(&mut m, &v).is_some_and(|p| near(p, here)), "coloured by expression");
}

#[test]
fn a_line_longer_than_the_view_is_still_an_obstacle_where_it_crosses_it() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    road(&mut m, at(&v, (here.0 - 5.0e6, here.1)), at(&v, (here.0 + 5.0e6, here.1)), 5);
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)));
}

#[test]
fn a_label_of_the_line_is_not_kept_off_its_own_line() {
    let mut m = Map::new("Map");
    let v = view();
    let mut d = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Line(vec![vec![at(&v, (100.0, 300.0)), at(&v, (700.0, 300.0))]])), vec![Value::Text("Road".into())]);
    let road_id = m.add_dataset(d);
    let l = m.layer_mut(road_id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.obstacle_weight = 10;
    let r = render(&mut m, &v).unwrap();
    // The name lies on the line, which is as heavy as it: placed by the exemption alone.
    assert!(r.labels.iter().any(|l| l.text == "Road"), "{:?}", r.labels.iter().map(|l| &l.text).collect::<Vec<_>>());
}

#[test]
fn a_line_layer_takes_an_obstacle_weight() {
    let (mut m, _) = town();
    let v = view();
    let id = road_through(&mut m, &v, (400.0, 300.0), 5);
    assert!(m.layer(id).unwrap().takes_obstacle_weight());
}

/// A layer of many lines costs what a layer of as many points does, not its vertices: its frame
/// holds no more obstacles than the limit and says what it left out.
#[test]
fn a_layer_of_many_long_lines_says_what_the_limit_left_out() {
    let (mut m, _) = town();
    let v = view();
    let mut d = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    // 2,000 lines against a limit of 5,000 (set below): the proportion 20,000 lines had to 50,000.
    for i in 0..2_000 {
        let (x0, y0) = ((i % 200) as f32 * 4.0 - 50.0, (i / 200) as f32 * 6.0 - 50.0);
        let part: Vec<Coord> = (0..50).map(|k| at(&v, (x0 + k as f32 * 20.0, y0 + (k % 3) as f32 * 5.0))).collect();
        d.push(Some(Geometry::Line(vec![part])), vec![Value::Null]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    OBSTACLE_LIMIT.with(|l| l.set(Some(5_000)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("roads: ") && t.contains("points, lines or polygons")), "{said:?}");
}

/// A line of no width is drawn half a pixel wide, so it is an obstacle as that line.
#[test]
fn a_line_of_no_width_is_drawn_as_a_hairline_and_is_an_obstacle() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    let id = road_through(&mut m, &v, here, 5);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 0.0, ..l.symbol(0) });
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)));
}

#[test]
fn another_line_of_its_own_layer_is_an_obstacle() {
    let v = view();
    let (alone, _) = town();
    let here = free(&alone, &v);
    // The town's layer has a line through where its name would go.
    let mut m = Map::new("Map");
    let mut d = Dataset::new("towns", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("Town".into())]);
    d.push(Some(Geometry::Line(vec![vec![at(&v, (here.0 - 300.0, here.1)), at(&v, (here.0 + 300.0, here.1))]])), vec![Value::Null]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    assert!(near(placed(&mut m, &v).unwrap(), here), "weight 0");
    m.layer_mut(id).unwrap().labels.obstacle_weight = 5;
    assert_eq!(placed(&mut m, &v), None);
}

#[test]
fn turned_and_tilted_views_keep_off_a_line_too() {
    for (bearing, pitch) in [(90.0, 0.0), (0.0, 30.0), (30.0, 30.0)] {
        let (mut m, _) = town();
        let mut v = view();
        (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
        let here = free(&m, &v);
        road_through(&mut m, &v, here, 5);
        let r = render(&mut m, &v).unwrap();
        assert!(label_of(&r).is_none(), "turned {bearing}, tilted {pitch}: {:?}", label_of(&r));
    }
}

/// A frame drawn from a kept picture keeps off a line as one drawn whole does.
#[test]
fn a_frame_drawn_from_a_kept_one_keeps_off_a_line_too() {
    let v = view();
    let (mut m, towns) = town();
    let here = free(&m, &v);
    let roads = road_through(&mut m, &v, here, 5);
    m.layers.swap(0, 1);
    for (i, id) in [towns, towns, towns, towns, roads, towns].into_iter().enumerate() {
        let l = m.layer_mut(id).unwrap();
        let size = 16.0 + (i % 2) as f32;
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size, ..l.symbol(0) });
        assert_eq!(placed(&mut m, &v), None, "frame {i}");
    }
}

#[test]
fn a_layer_of_lines_in_the_limit_says_nothing() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    road_through(&mut m, &v, here, 5);
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    assert!(!said.iter().any(|t| t.contains("aren't kept off")), "{said:?}");
}

#[test]
fn a_layer_with_points_and_lines_keeps_both_off() {
    let v = view();
    let (base, _) = town();
    let here = free(&base, &v);
    for (case, line) in [("a point", false), ("a line", true)] {
        let mut m = base.clone();
        let mut d = Dataset::new("mixed", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
        if line {
            d.push(Some(Geometry::Line(vec![vec![at(&v, (here.0 - 300.0, here.1)), at(&v, (here.0 + 300.0, here.1))]])), vec![Value::Null]);
            d.push(Some(Geometry::Point(at(&v, (10.0, 10.0)))), vec![Value::Null]);
        } else {
            d.push(Some(Geometry::Point(at(&v, here))), vec![Value::Null]);
            d.push(Some(Geometry::Line(vec![vec![at(&v, (10.0, 10.0)), at(&v, (20.0, 10.0))]])), vec![Value::Null]);
        }
        let id = m.add_dataset(d);
        let l = m.layer_mut(id).unwrap();
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 16.0, stroke_width: 6.0, ..l.symbol(0) });
        l.labels.enabled = false;
        l.labels.obstacle_weight = 5;
        assert_eq!(placed(&mut m, &v), None, "{case}");
    }
}

/// A stroke wider than an obstacle counts as reaching leaves no gap along it: its samples are as
/// close as the obstacles they make are wide.
#[test]
fn a_very_wide_line_leaves_no_gap_along_it() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    let id = road(&mut m, at(&v, (here.0 - 100.0, here.1)), at(&v, (here.0 + 100.0, here.1)), 5);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 400.0, ..l.symbol(0) });
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)));
}

#[test]
fn a_lines_reach_covers_its_markers_and_its_hairline() {
    let (mut m, _) = town();
    let id = road(&mut m, Coord::new(0.0, 0.0), Coord::new(0.1, 0.0), 5);
    let sym = rustgis_map::Symbol { stroke_width: 0.0, ..m.layer(id).unwrap().symbol(0) };
    // Half a pixel, whatever the points in it.
    assert_eq!(line_obstacle_lanes(&sym, &[], 2.0, false), [(0.0, 0.125)]);
    let marked: rustgis_map::LineStroke = serde_json::from_value(serde_json::json!({"markers": {"size": 20.0}})).unwrap();
    assert!(mark_obstacle_reach(&sym, &marked).unwrap() >= 12.0, "a 20 point circle reaches past half its size");
}

/// Once a frame is full, a line that doesn't come near it isn't counted as left out.
#[test]
fn a_line_that_misses_the_frame_is_not_counted_as_left_out() {
    let (mut m, _) = town();
    let v = view();
    let mut d = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    for (a, b) in [((100.0, 100.0), (700.0, 100.0)), ((-2000.0, 300.0), (400.0, -2000.0))] {
        d.push(Some(Geometry::Line(vec![vec![at(&v, a), at(&v, b)]])), vec![Value::Null]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    OBSTACLE_LIMIT.with(|l| l.set(Some(3)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("roads: 1 points, lines or polygons")), "{said:?}");
}

#[test]
fn a_vertex_two_stretches_share_is_sampled_once() {
    let mut xs = Vec::new();
    let part = [(0.0, 0.0), (10.0, 0.0), (20.0, 0.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
    sample_line(&[part], &|c| Some((c.x, c.y)), 5.0, [-100.0, -100.0, 100.0, 100.0], &mut |x, _| {
        xs.push(x);
        true
    });
    assert_eq!(xs, [0.0, 5.0, 10.0, 15.0, 20.0]);
}

/// On a globe a long edge is drawn along its great circle, and its obstacles lie on that arc, not
/// on the straight line between its ends on the screen.
#[test]
fn a_long_line_on_a_globe_is_kept_off_along_the_arc_it_draws() {
    let mut m = Map::new("Map");
    // The middle of the great circle from 60° west to 60° east at 40° north.
    let middle = Coord::new(0.0, (40.0_f64.to_radians().tan() / 60.0_f64.to_radians().cos()).atan().to_degrees());
    let id = points(&mut m, "towns", &[(middle, Some("Town"))]);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    m.projection = rustgis_map::Projection::Globe;
    let mut v = view();
    (v.camera.center, v.camera.res) = (lonlat_to_merc(Coord::new(0.0, 45.0)), 20_000.0);
    assert!(placed(&mut m, &v).is_some(), "the label shows without the line");
    let roads = road(&mut m, Coord::new(-60.0, 40.0), Coord::new(60.0, 40.0), 5);
    let l = m.layer_mut(roads).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 60.0, ..l.symbol(0) });
    assert_eq!(placed(&mut m, &v), None);
}

/// A segment with ends far past any view is sampled no more than the view's diagonal holds: the
/// rounding of where it is cut grows with its length (this one was cut to 5,395 samples).
#[test]
fn a_stretch_with_ends_far_off_is_sampled_no_more_than_the_view_holds() {
    let part = vec![Coord::new(1.82138025360104e19, 1.6849219897048633e19), Coord::new(-1.2442822639079865e20, -1.1510603256586877e20)];
    let mut count = 0usize;
    sample_line(&[part], &|c| Some((c.x, c.y)), 1.0, [-512.0, -512.0, 1312.0, 1112.0], &mut |_, _| {
        count += 1;
        true
    });
    // The diagonal of the rectangle (1,824 by 1,624 points) is 2,442.2: at most 2,443 steps of a
    // point, and a sample more than steps.
    assert!(count <= 2_444, "{count}");
}

/// Ends so far apart that the stretch between them overflows give no sample that isn't a place.
#[test]
fn a_stretch_too_long_to_measure_gives_no_place_that_is_not_a_number() {
    let part = vec![Coord::new(-f64::MAX, 100.0), Coord::new(f64::MAX, 100.0)];
    let mut bad = 0usize;
    sample_line(&[part], &|c| Some((c.x, c.y)), 1.0, [-512.0, -512.0, 1312.0, 1112.0], &mut |x, y| {
        bad += usize::from(!x.is_finite() || !y.is_finite());
        true
    });
    assert_eq!(bad, 0);
}

/// Marks drawn in a clear colour without an outline show nothing, so keep nothing off; an outline
/// shows, and reaches past the mark by half the stroke.
#[test]
fn a_marked_stroke_reaches_only_as_it_shows() {
    let (mut m, _) = town();
    let id = road(&mut m, Coord::new(0.0, 0.0), Coord::new(0.1, 0.0), 5);
    let sym = rustgis_map::Symbol { stroke: Rgba::new(0, 0, 0, 0), stroke_width: 4.0, ..m.layer(id).unwrap().symbol(0) };
    let mut marked: rustgis_map::LineStroke = serde_json::from_value(serde_json::json!({"markers": {"size": 20.0}})).unwrap();
    assert_eq!(mark_obstacle_reach(&sym, &marked), None);
    let bare = {
        let sym = rustgis_map::Symbol { stroke: Rgba::new(0, 0, 0, 255), ..sym };
        mark_obstacle_reach(&sym, &marked).unwrap()
    };
    marked.markers.as_mut().unwrap().outline = Some(Rgba::new(0, 0, 0, 255));
    assert_eq!(mark_obstacle_reach(&sym, &marked), Some(bare + 2.0));
}

/// Non-point features of a layer whose points stand up over a tilted view still draw on the
/// ground, so they remain label obstacles.
#[test]
fn the_lines_of_a_layer_standing_up_in_a_tilted_view_are_an_obstacle() {
    let (mut m, _) = town();
    let mut v = view();
    v.camera.pitch = 30.0;
    let here = free(&m, &v);
    let mut d = Dataset::new("mixed", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Point(at(&v, (-3000.0, 580.0)))), vec![Value::Null]);
    d.push(Some(Geometry::Line(vec![vec![at(&v, (here.0 - 300.0, here.1)), at(&v, (here.0 + 300.0, here.1))]])), vec![Value::Null]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke: Rgba::new(255, 0, 0, 255), stroke_width: 8.0, ..l.symbol(0) });
    l.labels.enabled = false;
    let red = |m: &mut Map| {
        let r = render(m, &v).unwrap();
        r.pixmap.pixels().iter().filter(|p| p.red() > 200 && p.green() < 60 && p.blue() < 60).count()
    };
    assert!(red(&mut m) > 500, "line should draw on the ground in the tilted view");
    m.layer_mut(id).unwrap().labels.obstacle_weight = 5;
    assert!(!placed(&mut m, &v).is_some_and(|p| near(p, here)));
}

/// A plain line the drawing culls, off the view but near enough a label's reach, is no obstacle.
#[test]
fn a_plain_line_the_drawing_culls_is_no_obstacle() {
    let (mut m, _) = town();
    let v = view();
    road(&mut m, at(&v, (100.0, -400.0)), at(&v, (700.0, -400.0)), 5);
    // A frame that may hold none says so of anything it gathers.
    OBSTACLE_LIMIT.with(|l| l.set(Some(0)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(!said.iter().any(|t| t.starts_with("roads: ")), "{said:?}");
}

/// A stacked stroke of no width isn't drawn, unlike a plain line of none: no obstacle.
#[test]
fn a_stacked_stroke_of_no_width_is_no_obstacle() {
    let (mut m, _) = town();
    let id = road(&mut m, Coord::new(0.0, 0.0), Coord::new(0.1, 0.0), 5);
    let sym = rustgis_map::Symbol { stroke: Rgba::new(0, 0, 0, 255), ..m.layer(id).unwrap().symbol(0) };
    let flat: rustgis_map::LineStroke = serde_json::from_value(serde_json::json!({"width": 0.0})).unwrap();
    assert!(line_obstacle_lanes(&sym, &[flat], 1.0, false).is_empty());
}

/// An arrow per part on a line whose every part is closed draws none, so keeps nothing off; one
/// per segment draws, and so does one per part on an open line.
#[test]
fn a_closed_lines_arrow_per_part_is_no_obstacle() {
    let (mut m, _) = town();
    let id = road(&mut m, Coord::new(0.0, 0.0), Coord::new(0.1, 0.0), 5);
    let sym = m.layer(id).unwrap().symbol(0);
    let arrow = |per_segment: bool| -> rustgis_map::LineStroke {
        serde_json::from_value(serde_json::json!({"color": [0, 0, 0, 255], "width": 1.0, "arrow": {"perSegment": per_segment}})).unwrap()
    };
    assert!(line_obstacle_lanes(&sym, &[arrow(false)], 1.0, true).is_empty());
    assert_eq!(line_obstacle_lanes(&sym, &[arrow(true)], 1.0, true).len(), 1);
    assert_eq!(line_obstacle_lanes(&sym, &[arrow(false)], 1.0, false).len(), 1);
}

/// Marks that are a blank character draw nothing along a line, so keep nothing off.
#[test]
fn blank_character_marks_along_a_line_are_no_obstacle() {
    let (mut m, _) = town();
    let id = road(&mut m, Coord::new(0.0, 0.0), Coord::new(0.1, 0.0), 5);
    let sym = rustgis_map::Symbol { stroke: Rgba::new(0, 0, 0, 255), ..m.layer(id).unwrap().symbol(0) };
    let mut marked: rustgis_map::LineStroke = serde_json::from_value(serde_json::json!({"markers": {"size": 20.0}})).unwrap();
    let letter = |ch| rustgis_map::LineMark::Marker(Marker::Char(rustgis_map::symbology::Glyph::new(ch, "")));
    marked.markers.as_mut().unwrap().mark = letter(' ');
    assert_eq!(mark_obstacle_reach(&sym, &marked), None);
    marked.markers.as_mut().unwrap().mark = letter('A');
    assert!(mark_obstacle_reach(&sym, &marked).is_some());
}

/// A line of many vertices close together on the screen is sampled by its length there, not once
/// a vertex: each sample is at least half a step from the one before.
#[test]
fn a_line_of_many_vertices_is_sampled_by_its_length_on_the_screen() {
    let part: Vec<Coord> = (0..=10_000).map(|i| Coord::new(f64::from(i) * 0.01, 0.0)).collect();
    let mut xs: Vec<f32> = Vec::new();
    sample_line(&[part], &|c| Some((c.x, c.y)), 5.0, [-512.0, -512.0, 1312.0, 1112.0], &mut |x, _| {
        xs.push(x);
        true
    });
    assert!(xs.len() <= 41, "{}", xs.len());
    // And leaves no gap of more than a step and a half along it.
    assert!(xs.windows(2).all(|w| w[1] - w[0] <= 7.5), "{xs:?}");
    assert!(xs.first().is_some_and(|x| *x == 0.0) && xs.last().is_some_and(|x| *x >= 97.5), "{xs:?}");
}

/// A part of one vertex isn't drawn as a line, so is no obstacle.
#[test]
fn a_part_of_one_vertex_is_no_obstacle() {
    let mut count = 0usize;
    sample_line(&[vec![Coord::new(10.0, 10.0)]], &|c| Some((c.x, c.y)), 1.0, [-512.0, -512.0, 1312.0, 1112.0], &mut |_, _| {
        count += 1;
        true
    });
    assert_eq!(count, 0);
}

/// A road of one stroke of marks 20 points wide, from `a` to `b`, marked where `markers` says.
fn marked_road(m: &mut Map, v: &View, a: (f32, f32), b: (f32, f32), markers: serde_json::Value) -> u32 {
    let id = road(m, at(v, a), at(v, b), 5);
    let stroke: rustgis_map::LineStroke =
        serde_json::from_value(serde_json::json!({ "color": [0, 0, 0, 255], "markers": markers })).unwrap();
    m.layer_mut(id).unwrap().line_strokes = vec![stroke];
    id
}

/// Marks keep labels off where each is drawn, and the line between them is bare.
#[test]
fn marks_keep_labels_off_where_they_are_drawn_alone() {
    let v = view();
    let (base, _) = town();
    let here = free(&base, &v);
    for (case, a, b, markers, blocked) in [
        ("a last mark there", -300.0, 0.0, serde_json::json!({"size": 20.0, "at": ["last"]}), true),
        ("a last mark far off", -300.0, 300.0, serde_json::json!({"size": 20.0, "at": ["last"]}), false),
        ("between two marks at intervals", -100.0, 300.0, serde_json::json!({"size": 8.0, "at": ["interval"], "interval": 200.0}), false),
        ("a mark at an interval there", -200.0, 300.0, serde_json::json!({"size": 20.0, "at": ["interval"], "interval": 200.0}), true),
    ] {
        let mut m = base.clone();
        marked_road(&mut m, &v, (here.0 + a, here.1), (here.0 + b, here.1), markers);
        let stays = placed(&mut m, &v).is_some_and(|p| near(p, here));
        assert_eq!(!stays, blocked, "{case}");
    }
}

/// A line's stretches a mask hides keep nothing off.
#[test]
fn a_masked_off_stretch_of_a_line_is_no_obstacle() {
    let v = view();
    let (mut m, _) = town();
    let here = free(&m, &v);
    let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring: Vec<Coord> = [(10.0, 10.0), (100.0, 10.0), (100.0, 590.0), (10.0, 590.0), (10.0, 10.0)].map(|p| at(&v, p)).to_vec();
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Null]);
    let area = m.add_dataset(d);
    m.layer_mut(area).unwrap().visible = false;
    let id = road_through(&mut m, &v, here, 5);
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)), "unmasked");
    m.layer_mut(id).unwrap().mask = Some("area".into());
    assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)), "masked away there");
}

/// A frame walks only so much of its lines: past that it says what it left out.
#[test]
fn lines_past_the_frames_samples_are_left_out_and_said() {
    let (mut m, _) = town();
    let v = view();
    let mut d = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    for _ in 0..4 {
        d.push(Some(Geometry::Line(vec![vec![at(&v, (100.0, 100.0)), at(&v, (700.0, 100.0))]])), vec![Value::Null]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    // The first line's samples fill the budget; they merge, so no obstacle limit is near.
    LINE_SAMPLES.with(|l| l.set(Some(700)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    LINE_SAMPLES.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("roads: 3 points, lines or polygons")), "{said:?}");
}

/// Once a globe's frame is full, a line shown only by its arcs, no vertex of two in a row facing
/// the viewer, is still counted as left out.
#[test]
fn a_full_globe_frame_counts_a_line_cut_at_the_horizon() {
    let mut m = Map::new("Map");
    m.projection = rustgis_map::Projection::Globe;
    let mut v = view();
    (v.camera.center, v.camera.res) = (lonlat_to_merc(Coord::new(0.0, 0.0)), 20_000.0);
    let mut d = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Line(vec![[-130.0, 0.0, 130.0].map(|x| Coord::new(x, 0.0)).to_vec()])), vec![Value::Null]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    OBSTACLE_LIMIT.with(|l| l.set(Some(0)));
    approximations::take();
    // Twice the line, so the second meets a full frame.
    let line = m.layer(id).unwrap().dataset.features[0].geometry.clone();
    m.layer_mut(id).unwrap().dataset.push(line, vec![Value::Null]);
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("roads: 2 points, lines or polygons")), "{said:?}");
}

/// A mask showing any of a wide stroke, a strip off its centre between its sides too, keeps the
/// obstacle there; one showing nothing within its reach drops it.
#[test]
fn a_strip_of_a_wide_stroke_a_mask_shows_is_found() {
    let shown = |rows: std::ops::Range<usize>| {
        let mut mask = tiny_skia::Mask::new(100, 100).unwrap();
        for row in rows {
            mask.data_mut()[row * 100..(row + 1) * 100].fill(255);
        }
        mask_shows(&mask, 50.0, 50.0, 20.0, 1.0).0
    };
    assert!(shown(59..61), "a strip below its centre");
    assert!(shown(31..32), "a strip near its edge");
    assert!(!shown(75..80), "past its reach");
}

/// Samples a mask hides cost the frame's walk as the ones it shows do.
#[test]
fn masked_off_samples_count_against_the_frames_walk() {
    let (mut m, _) = town();
    let v = view();
    let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring: Vec<Coord> = [(0.0, 500.0), (10.0, 500.0), (10.0, 510.0), (0.0, 500.0)].map(|p| at(&v, p)).to_vec();
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Null]);
    let area = m.add_dataset(d);
    m.layer_mut(area).unwrap().visible = false;
    let id = road(&mut m, at(&v, (100.0, 100.0)), at(&v, (700.0, 100.0)), 5);
    m.layer_mut(id).unwrap().mask = Some("area".into());
    LINE_SAMPLES.with(|l| l.set(Some(10)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    LINE_SAMPLES.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("roads: 1 points, lines or polygons")), "{said:?}");
}

/// A shifted stroke of marks under a reference scale keeps labels off where its marks are drawn:
/// shifted by its offset at that scale's size, once.
#[test]
fn shifted_marks_at_a_reference_scale_are_where_they_are_drawn() {
    let v = view();
    let (base, _) = town();
    let here = free(&base, &v);
    let scale = base.ground_res_at(&v.camera) / rustgis_geom::PIXEL_M;
    // Drawn twice as large: the line 40 points above the label, its marks 20 points under it at 1.
    for (shift, blocked) in [(20.0, true), (40.0, false)] {
        let mut m = base.clone();
        let y = here.1 - shift;
        let id = marked_road(&mut m, &v, (here.0 - 300.0, y), (here.0, y), serde_json::json!({"size": 8.0, "at": ["last"]}));
        let l = m.layer_mut(id).unwrap();
        l.line_strokes[0].offset = 10.0;
        l.reference_scale = Some(2.0 * scale);
        let stays = placed(&mut m, &v).is_some_and(|p| near(p, here));
        assert_eq!(!stays, blocked, "a line {shift} points above");
    }
}

/// Marks off the picture don't use up the marks a stroke may draw before those in it.
#[test]
fn marks_off_the_picture_leave_room_for_those_in_it() {
    let marks: rustgis_map::LineStroke = serde_json::from_value(serde_json::json!({"markers": {"size": 2.0, "at": ["first"]}})).unwrap();
    let mut runs: Vec<line_markers::Run> = (0..20_000).filter_map(|_| line_markers::Run::new([(-100.0, 100.0), (-99.0, 100.0)])).collect();
    runs.extend(line_markers::Run::new([(100.0, 100.0), (110.0, 100.0)]));
    let got = line_markers::mark_places(&runs, &marks.markers.unwrap(), 1.0, 0.0, 1.0, (800.0, 600.0));
    assert_eq!(got, [(100.0, 100.0)]);
}

/// A tilted view's bands share what a frame may walk of its lines, as they share its limit.
#[test]
fn a_tilted_views_bands_share_the_walk_of_their_lines() {
    let (mut m, _) = town();
    let v = view();
    let id = road(&mut m, at(&v, (100.0, 100.0)), at(&v, (700.0, 100.0)), 5);
    m.layer_mut(id).unwrap().labels.enabled = false;
    // Enough for one band's samples of the road, not for two.
    LINE_SAMPLES.with(|l| l.set(Some(300)));
    approximations::take();
    let shown = tilted();
    let mut out = Gathered::default();
    for _ in 0..2 {
        render_frame(&mut m, &v, false, Backend::Cpu, Labels::Tilted(&shown, &mut out), false, &mut None, &Env::default()).unwrap();
    }
    let said = approximations::take();
    LINE_SAMPLES.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("roads: ")), "{said:?}");
}

/// A mark refused is left out for its whole line, though a later mark of it merges into one kept.
#[test]
fn a_refused_mark_stays_said_when_a_later_one_merges() {
    let (mut m, _) = town();
    let v = view();
    let mark = |at: &str| {
        serde_json::from_value::<rustgis_map::LineStroke>(
            serde_json::json!({"color": [0, 0, 0, 255], "markers": {"size": 4.0, "at": [at]}}),
        )
        .unwrap()
    };
    let mut d = Dataset::new("roads", GeometryType::Polyline, vec![Field::new("name", FieldType::Text)]);
    for (a, b) in [(100.0, 300.0), (100.0, 500.0)] {
        d.push(Some(Geometry::Line(vec![vec![at(&v, (a, 100.0)), at(&v, (b, 100.0))]])), vec![Value::Null]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    // The last marks first: the second line's is new and refused, its first mark merges.
    l.line_strokes = vec![mark("last"), mark("first")];
    OBSTACLE_LIMIT.with(|l| l.set(Some(2)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    OBSTACLE_LIMIT.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("roads: 1 points, lines or polygons")), "{said:?}");
}

/// A stroke shifted further than an obstacle reaches keeps labels off where it is drawn, on its
/// side of the line only.
#[test]
fn a_far_shifted_stroke_keeps_labels_off_where_it_is_drawn() {
    let v = view();
    let (base, _) = town();
    let here = free(&base, &v);
    // Eastward, a positive shift is below the line on the screen.
    for (shift, blocked) in [(60.0_f32, true), (-60.0, false)] {
        let mut m = base.clone();
        let id = road(&mut m, at(&v, (here.0 - 300.0, here.1 - 60.0)), at(&v, (here.0 + 300.0, here.1 - 60.0)), 5);
        let stroke: rustgis_map::LineStroke =
            serde_json::from_value(serde_json::json!({"color": [0, 0, 0, 255], "width": 4.0, "offset": shift})).unwrap();
        m.layer_mut(id).unwrap().line_strokes = vec![stroke];
        let stays = placed(&mut m, &v).is_some_and(|p| near(p, here));
        assert_eq!(!stays, blocked, "shifted {shift}");
    }
}

/// Reading a mask round a wide stroke's samples costs the frame's walk by what it reads.
#[test]
fn reading_a_mask_round_wide_samples_counts_against_the_walk() {
    let (mut m, _) = town();
    let v = view();
    let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring: Vec<Coord> = [(0.0, 500.0), (10.0, 500.0), (10.0, 510.0), (0.0, 500.0)].map(|p| at(&v, p)).to_vec();
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Null]);
    let area = m.add_dataset(d);
    m.layer_mut(area).unwrap().visible = false;
    let id = road(&mut m, at(&v, (100.0, 100.0)), at(&v, (700.0, 100.0)), 5);
    let l = m.layer_mut(id).unwrap();
    l.mask = Some("area".into());
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 60.0, ..l.symbol(0) });
    // Far more than its samples, far less than the pixels read round them.
    LINE_SAMPLES.with(|l| l.set(Some(300)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    LINE_SAMPLES.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("roads: 1 points, lines or polygons")), "{said:?}");
}

/// A layer of the polygons of `rings` (screen places, closed here), one part each ring list, its
/// labels off, outlined 4 points wide with no fill, and the obstacle weight `weight`.
fn parcels(m: &mut Map, v: &View, rings: &[Vec<(f32, f32)>], weight: u8) -> u32 {
    let mut d = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let rings = rings.iter().map(|r| r.iter().chain(r.first()).map(|&p| at(v, p)).collect()).collect();
    d.push(Some(Geometry::Polygon(vec![rings])), vec![Value::Null]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 4.0, fill: Rgba::new(0, 0, 0, 0), ..l.symbol(0) });
    l.labels.enabled = false;
    l.labels.obstacle_weight = weight;
    id
}

fn square((x, y): (f32, f32), half: f32) -> Vec<(f32, f32)> {
    vec![(x - half, y - half), (x + half, y - half), (x + half, y + half), (x - half, y + half)]
}

/// A parcel 200 points wide whose lower edge runs through the screen place `p`.
fn edge_through(m: &mut Map, v: &View, p: (f32, f32), weight: u8) -> u32 {
    parcels(m, v, &[square((p.0, p.1 - 100.0), 100.0)], weight)
}

#[test]
fn a_polygon_layer_with_no_obstacle_weight_moves_nothing() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    edge_through(&mut m, &v, here, 0);
    assert!(near(placed(&mut m, &v).unwrap(), here));
}

#[test]
fn a_label_no_heavier_than_the_outline_tries_another_place() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.other_positions = true;
    let v = view();
    let here = free(&m, &v);
    edge_through(&mut m, &v, here, 5);
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_some() && !covers(&r, here), "{:?}", label_of(&r));
}

#[test]
fn with_no_other_place_a_label_over_an_outline_is_unplaced() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    edge_through(&mut m, &v, here, 5);
    m.label_display.show_unplaced = true;
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_none(), "{:?}", label_of(&r));
    assert_eq!(r.unplaced.iter().filter(|l| l.text == "Town").count(), 1);
}

#[test]
fn a_heavier_label_goes_over_the_outline() {
    let (mut m, id) = town();
    m.layer_mut(id).unwrap().labels.default.weight = 6;
    let v = view();
    let here = free(&m, &v);
    edge_through(&mut m, &v, here, 5);
    assert!(near(placed(&mut m, &v).unwrap(), here));
}

/// A polygon `name` over the view's middle, 200 points high, labelled, outlined, of the weight 10.
fn named_parcel(v: &View, rings: &[(&str, Vec<(f32, f32)>)]) -> Map {
    let mut m = Map::new("Map");
    let mut d = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for (name, ring) in rings {
        let ring = ring.iter().chain(ring.first()).map(|&p| at(v, p)).collect();
        let name = if name.is_empty() { Value::Null } else { Value::Text((*name).into()) };
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![name]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 4.0, ..l.symbol(0) });
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.obstacle_weight = 10;
    m
}

#[test]
fn a_label_is_not_kept_off_its_own_outline() {
    let v = view();
    // A sliver the name can only lie across.
    let mut m = named_parcel(&v, &[("Parcel", vec![(300.0, 297.0), (500.0, 297.0), (500.0, 303.0), (300.0, 303.0)])]);
    let r = render(&mut m, &v).unwrap();
    assert!(r.labels.iter().any(|l| l.text == "Parcel"), "{:?}", r.labels.iter().map(|l| &l.text).collect::<Vec<_>>());
}

#[test]
fn another_outline_of_its_own_layer_is_an_obstacle() {
    let v = view();
    let parcel = ("Parcel", square((400.0, 300.0), 100.0));
    let mut alone = named_parcel(&v, std::slice::from_ref(&parcel));
    assert!(render(&mut alone, &v).unwrap().labels.iter().any(|l| l.text == "Parcel"));
    // A nameless sliver across where the name goes.
    let mut m = named_parcel(&v, &[parcel, ("", vec![(300.0, 299.0), (500.0, 299.0), (500.0, 301.0), (300.0, 301.0)])]);
    let r = render(&mut m, &v).unwrap();
    assert!(!r.labels.iter().any(|l| l.text == "Parcel" && (l.y - 300.0).abs() < 4.0), "{:?}", r.labels.first());
}

#[test]
fn an_outline_nobody_sees_is_no_obstacle() {
    let v = view();
    let (base, _) = town();
    let here = free(&base, &v);
    let hide: [(&str, fn(&mut rustgis_map::Layer)); 6] = [
        ("a clear stroke", |l| {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke: Rgba::new(0, 0, 0, 0), ..l.symbol(0) });
        }),
        ("a stroke of no width", |l| {
            l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 0.0, ..l.symbol(0) });
        }),
        ("hidden", |l| l.visible = false),
        ("out of its scale range", |l| l.min_scale = Some(1.0)),
        ("a transparent layer", |l| l.transparency = 100.0),
        ("left out by its query", |l| l.definition_query = Some("name = 'none'".into())),
    ];
    for (case, set) in hide {
        let mut m = base.clone();
        let id = edge_through(&mut m, &v, here, 10);
        set(m.layer_mut(id).unwrap());
        assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)), "{case}");
    }
}

/// A parcel's edge through where the town's name goes, extruded `height` metres (the view is 100 m
/// a point), and whether the name still goes there.
fn stays_by_an_extruded_edge(height: f64, pitch: f64, clear: bool) -> bool {
    let (mut m, _) = town();
    let mut v = view();
    v.camera.pitch = pitch;
    let here = free(&m, &v);
    let id = edge_through(&mut m, &v, here, 10);
    let l = m.layer_mut(id).unwrap();
    l.extrusion = Some(rustgis_map::effects::Extrusion { height, ..Default::default() });
    if clear {
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke: Rgba::new(0, 0, 0, 0), ..l.symbol(0) });
    }
    placed(&mut m, &v).is_some_and(|p| near(p, here))
}

#[test]
fn a_raised_roof_leaves_no_outline_on_the_ground() {
    assert!(stays_by_an_extruded_edge(3000.0, 0.0, false));
}

/// With no height, or one that raises the roof less than its outline reaches, the outline shows
/// where the polygon is.
#[test]
fn an_extruded_outline_that_isnt_raised_past_itself_is_an_obstacle() {
    for height in [0.0, 50.0] {
        assert!(!stays_by_an_extruded_edge(height, 0.0, false), "{height} m");
    }
    // A roof is painted whatever its outline.
    assert!(!stays_by_an_extruded_edge(0.0, 0.0, true), "a clear outline");
}

#[test]
fn a_tilted_views_flat_roof_edge_is_an_obstacle_and_a_raised_one_isnt() {
    let (m, _) = town();
    let mut v = view();
    v.camera.pitch = 30.0;
    for (height, blocked) in [(0.0, true), (3000.0, false)] {
        let mut m = m.clone();
        let here = free(&m, &v);
        let id = edge_through(&mut m, &v, here, 10);
        m.layer_mut(id).unwrap().extrusion = Some(rustgis_map::effects::Extrusion { height, ..Default::default() });
        let held = held(&gathered(&mut m, &v, v));
        assert_eq!(!held.is_empty(), blocked, "{height} m: {} obstacles", held.len());
    }
}

/// A mask that shows only the middle of a small outlined polygon hides all of its outline.
#[test]
fn a_masked_small_polygon_with_its_outline_hidden_is_no_obstacle() {
    let v = view();
    let mut m = Map::new("Map");
    let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring = square((400.0, 300.0), 1.0);
    d.push(Some(Geometry::Polygon(vec![vec![ring.iter().chain(ring.first()).map(|&p| at(&v, p)).collect()]])), vec![Value::Null]);
    let area = m.add_dataset(d);
    m.layer_mut(area).unwrap().visible = false;
    let id = parcels(&mut m, &v, &[square((400.0, 300.0), 3.5)], 5);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 1.0, ..l.symbol(0) });
    assert_eq!(held(&gathered(&mut m, &v, v)).len(), 1, "unmasked");
    m.layer_mut(id).unwrap().mask = Some("area".into());
    let kept = held(&gathered(&mut m, &v, v));
    assert!(kept.is_empty(), "{kept:?}");
}

#[test]
fn a_wireframe_views_outlines_are_obstacles() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    let id = edge_through(&mut m, &v, here, 10);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke: Rgba::new(0, 0, 0, 0), stroke_width: 0.0, ..l.symbol(0) });
    m.view.wireframe = true;
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)));
}

#[test]
fn a_holes_ring_and_a_second_part_are_obstacles() {
    let v = view();
    let (base, _) = town();
    let here = free(&base, &v);
    let edge = square((here.0, here.1 - 40.0), 40.0);
    let far = square((here.0, here.1), 250.0);
    // The hole's lower edge runs through the label's place.
    let mut holed = base.clone();
    parcels(&mut holed, &v, &[far.clone(), edge.clone()], 10);
    assert!(placed(&mut holed, &v).is_none_or(|p| !near(p, here)), "a hole");
    let mut parts = base.clone();
    let mut d = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring = |r: &[(f32, f32)]| vec![r.iter().chain(r.first()).map(|&p| at(&v, p)).collect::<Vec<_>>()];
    d.push(Some(Geometry::Polygon(vec![ring(&square((100.0, 100.0), 20.0)), ring(&edge)])), vec![Value::Null]);
    let id = parts.add_dataset(d);
    let l = parts.layer_mut(id).unwrap();
    l.labels.enabled = false;
    l.labels.obstacle_weight = 10;
    assert!(placed(&mut parts, &v).is_none_or(|p| !near(p, here)), "a second part");
}

#[test]
fn a_polygon_far_bigger_than_the_view_counts_where_its_outline_shows() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    parcels(&mut m, &v, &[vec![(here.0 - 5.0e6, here.1), (here.0 + 5.0e6, here.1), (here.0, here.1 - 5.0e6)]], 10);
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)));
}

/// A polygon under 8 points across, outlined, is one obstacle over all of it.
#[test]
fn a_small_polygon_is_one_obstacle_over_it() {
    let v = view();
    let mut m = Map::new("Map");
    parcels(&mut m, &v, &[square((200.0, 200.0), 3.0)], 5);
    let g = gathered(&mut m, &v, v);
    let kept = held(&g);
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!((kept[0].x - 200.0).abs() < 1.0 && (kept[0].y - 200.0).abs() < 1.0 && kept[0].r >= 5.0, "{kept:?}");
}

#[test]
fn turned_tilted_and_globe_views_keep_off_an_outline_too() {
    for (bearing, pitch, globe) in [(90.0, 0.0, false), (0.0, 30.0, false), (30.0, 30.0, false), (0.0, 0.0, true)] {
        let (mut m, _) = town();
        if globe {
            m.projection = rustgis_map::Projection::Globe;
        }
        let mut v = view();
        (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
        let here = free(&m, &v);
        edge_through(&mut m, &v, here, 5);
        let r = render(&mut m, &v).unwrap();
        assert!(label_of(&r).is_none(), "turned {bearing}, tilted {pitch}, globe {globe}: {:?}", label_of(&r));
    }
}

#[test]
fn a_frame_drawn_from_a_kept_one_keeps_off_an_outline_too() {
    let v = view();
    let (mut m, towns) = town();
    let here = free(&m, &v);
    let id = edge_through(&mut m, &v, here, 5);
    m.layers.swap(0, 1);
    for (i, id) in [towns, towns, towns, towns, id, towns].into_iter().enumerate() {
        let l = m.layer_mut(id).unwrap();
        let size = 16.0 + (i % 2) as f32;
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { size, ..l.symbol(0) });
        assert_eq!(placed(&mut m, &v), None, "frame {i}");
    }
}

#[test]
fn polygons_past_the_frames_samples_are_left_out_and_said() {
    let (mut m, _) = town();
    let v = view();
    let mut d = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for _ in 0..4 {
        let ring = square((400.0, 300.0), 90.0);
        d.push(Some(Geometry::Polygon(vec![vec![ring.iter().chain(ring.first()).map(|&p| at(&v, p)).collect()]])), vec![Value::Null]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { fill: Rgba::new(0, 0, 0, 0), ..l.symbol(0) });
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    // The first outline, 720 points round, fits the budget; they merge, so no obstacle limit is near.
    LINE_SAMPLES.with(|l| l.set(Some(1000)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    LINE_SAMPLES.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("parcels: 3 points, lines or polygons")), "{said:?}");
}

/// An outline's stretches a mask hides keep nothing off.
#[test]
fn a_masked_off_stretch_of_an_outline_is_no_obstacle() {
    let v = view();
    let (mut m, _) = town();
    let here = free(&m, &v);
    let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring: Vec<Coord> = [(10.0, 10.0), (100.0, 10.0), (100.0, 590.0), (10.0, 590.0), (10.0, 10.0)].map(|p| at(&v, p)).to_vec();
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Null]);
    let area = m.add_dataset(d);
    m.layer_mut(area).unwrap().visible = false;
    let id = edge_through(&mut m, &v, here, 5);
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)), "unmasked");
    m.layer_mut(id).unwrap().mask = Some("area".into());
    assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)), "masked away there");
}

/// A layer of points that also holds a polygon keeps labels off its outline.
#[test]
fn a_mixed_layers_outlines_are_obstacles_too() {
    let v = view();
    let (mut m, _) = town();
    let here = free(&m, &v);
    let mut d = Dataset::new("mixed", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    d.push(Some(Geometry::Point(at(&v, (50.0, 50.0)))), vec![Value::Null]);
    let ring = square((here.0, here.1 - 100.0), 100.0);
    d.push(Some(Geometry::Polygon(vec![vec![ring.iter().chain(ring.first()).map(|&p| at(&v, p)).collect()]])), vec![Value::Null]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    assert!(l.takes_obstacle_weight());
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)));
}

/// At two device pixels a point, an outline keeps off where it is drawn.
#[test]
fn an_outline_keeps_off_at_two_pixels_a_point() {
    let (mut m, _) = town();
    let v = View { pixels_per_point: 2.0, ..view() };
    let here = free(&m, &v);
    edge_through(&mut m, &v, here, 5);
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_none(), "{:?}", label_of(&r));
}

/// A turned view gathers its obstacles north up and turns their places afterwards, so a small
/// polygon's one obstacle reaches its corners however it is turned.
#[test]
fn a_small_polygons_obstacle_covers_it_however_it_is_turned() {
    let v = view();
    let mut m = Map::new("Map");
    parcels(&mut m, &v, &[square((400.0, 300.0), 3.5)], 5);
    let mut turned = v;
    turned.camera.bearing = 45.0;
    let kept = held(&gathered(&mut m, &v, turned));
    let obstacles = Obstacles::new(kept, v.width as f32, v.height as f32);
    // Just inside the turned corner's 4 point outline, which stands to the side of the middle.
    assert!(obstacles.hits(&[406.0, 299.8, 406.4, 300.2], 5, (9, 9), None));
}

/// A small polygon's one obstacle is a square box of half its diagonal and its outline's reach,
/// so it reaches its corners.
#[test]
fn a_small_polygons_obstacle_reaches_its_corners() {
    let v = view();
    let mut m = Map::new("Map");
    parcels(&mut m, &v, &[square((400.0, 300.0), 3.5)], 5);
    let kept = held(&gathered(&mut m, &v, v));
    let obstacles = Obstacles::new(kept, v.width as f32, v.height as f32);
    // Just past the 4 point outline's outer corner, along the diagonal.
    let corner = [404.8, 304.8, 405.3, 305.3];
    assert!(obstacles.hits(&corner, 5, (9, 9), None));
}

/// Only a point layer is drawn as clusters: a polygon layer carrying one draws its polygons.
#[test]
fn a_polygon_layer_carrying_an_aggregation_still_keeps_off_its_outlines() {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    let id = edge_through(&mut m, &v, here, 5);
    let l = m.layer_mut(id).unwrap();
    l.aggregation = Some(rustgis_map::effects::Aggregation::bins(true, 20.0));
    assert!(l.takes_obstacle_weight());
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)));
}

/// A polygon far bigger than the view is cut round the picture to be pathed: the cut's own edges
/// are no outline.
#[test]
fn the_edges_a_big_polygons_path_is_cut_by_are_no_obstacle() {
    let v = view();
    let mut m = Map::new("Map");
    parcels(&mut m, &v, &[square((400.0, 300.0), 50_000.0)], 5);
    let kept = held(&gathered(&mut m, &v, v));
    assert!(kept.is_empty(), "{} obstacles, as {:?}", kept.len(), kept.first());
}

/// A layer of one polygon of `rings`, filled and without an outline, of the obstacle weight
/// `weight`.
fn lake(m: &mut Map, v: &View, rings: &[Vec<(f32, f32)>], weight: u8) -> u32 {
    let id = parcels(m, v, rings, weight);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 0.0, fill: Rgba::new(0, 128, 0, 255), ..l.symbol(0) });
    id
}

/// Whether the town's name still goes where it would with a lake of `rings` about that place, set
/// up by `set`.
fn stays_in_a_lake(rings: impl Fn((f32, f32)) -> Vec<Vec<(f32, f32)>>, set: impl Fn(&mut Map, u32)) -> bool {
    let (mut m, _) = town();
    let v = view();
    let here = free(&m, &v);
    let id = lake(&mut m, &v, &rings(here), 5);
    set(&mut m, id);
    placed(&mut m, &v).is_some_and(|p| near(p, here))
}

/// A square lake 300 points across about `here`.
fn about(here: (f32, f32)) -> Vec<Vec<(f32, f32)>> {
    vec![square(here, 150.0)]
}

fn fill_of(m: &mut Map, id: u32, fill: Rgba) {
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { fill, ..l.symbol(0) });
}

#[test]
fn a_label_no_heavier_than_a_fill_keeps_off_its_inside() {
    assert!(!stays_in_a_lake(about, |_, _| {}));
    assert!(stays_in_a_lake(about, |m, id| m.layer_mut(id).unwrap().labels.obstacle_weight = 0), "no weight");
    let heavier = |m: &mut Map, _| m.layers.iter_mut().for_each(|l| l.labels.default.weight = 6);
    assert!(stays_in_a_lake(about, heavier), "a heavier label");
}

#[test]
fn a_fill_keeps_off_as_far_as_it_is_painted() {
    use rustgis_map::fills::{FillLayer, FillPattern};
    let clear = Rgba::new(0, 0, 0, 0);
    assert!(stays_in_a_lake(about, |m, id| fill_of(m, id, clear)), "a clear fill");
    assert!(!stays_in_a_lake(about, |m, id| fill_of(m, id, Rgba::new(0, 128, 0, 1))), "a faint fill");
    let red = Some(Rgba::new(255, 0, 0, 255));
    let stacked = |colour: Option<Rgba>, pattern: FillPattern| {
        move |m: &mut Map, id: u32| {
            fill_of(m, id, clear);
            m.layer_mut(id).unwrap().fill_layers = vec![FillLayer { level: None, color: colour, pattern }];
        }
    };
    assert!(!stays_in_a_lake(about, stacked(red, FillPattern::Solid)), "a stacked fill");
    assert!(stays_in_a_lake(about, stacked(None, FillPattern::Solid)), "stacked fills that draw nothing");
    let hatch = FillPattern::Hatch { angle: 45.0, spacing: 20.0, width: 1.0, offset: 0.0 };
    assert!(!stays_in_a_lake(about, stacked(red, hatch)), "a hatch, over all it paints");
    assert!(stays_in_a_lake(about, |m, _| m.view.wireframe = true), "a wireframe view");
}

#[test]
fn a_fill_nobody_sees_is_no_obstacle() {
    let hide: [(&str, fn(&mut rustgis_map::Layer)); 4] = [
        ("hidden", |l| l.visible = false),
        ("out of its scale range", |l| l.min_scale = Some(1.0)),
        ("a transparent layer", |l| l.transparency = 100.0),
        ("left out by its query", |l| l.definition_query = Some("name = 'none'".into())),
    ];
    for (case, set) in hide {
        assert!(stays_in_a_lake(about, |m, id| set(m.layer_mut(id).unwrap())), "{case}");
    }
}

#[test]
fn a_hole_keeps_nothing_off_and_an_island_in_it_does() {
    assert!(stays_in_a_lake(|p| vec![square(p, 200.0), square(p, 100.0)], |_, _| {}), "a hole");
    let v = view();
    let (mut m, _) = town();
    let here = free(&m, &v);
    lake(&mut m, &v, &[square(here, 200.0), square(here, 100.0)], 5);
    // The island, a second part inside the first part's hole.
    let island = square(here, 50.0);
    let id = lake(&mut m, &v, std::slice::from_ref(&island), 5);
    m.layer_mut(id).unwrap().name = "island".into();
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)), "an island");
}

#[test]
fn a_label_is_not_kept_off_its_own_fill_but_off_its_neighbours() {
    let v = view();
    let bare = |m: &mut Map| {
        let l = &mut m.layers[0];
        l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 0.0, ..l.symbol(0) });
    };
    let mut own = named_parcel(&v, &[("Parcel", square((400.0, 300.0), 100.0))]);
    bare(&mut own);
    assert!(render(&mut own, &v).unwrap().labels.iter().any(|l| l.text == "Parcel"));
    // A parcel too small for its name, with a nameless one on each side.
    let side = |x0: f32, x1: f32| vec![(x0, 250.0), (x1, 250.0), (x1, 350.0), (x0, 350.0)];
    let small = ("Parcel", square((400.0, 300.0), 8.0));
    let mut alone = named_parcel(&v, std::slice::from_ref(&small));
    bare(&mut alone);
    assert!(render(&mut alone, &v).unwrap().labels.iter().any(|l| l.text == "Parcel"));
    let mut crowded = named_parcel(&v, &[small, ("", side(300.0, 392.0)), ("", side(408.0, 500.0))]);
    bare(&mut crowded);
    let r = render(&mut crowded, &v).unwrap();
    assert!(!r.labels.iter().any(|l| l.text == "Parcel"), "{:?}", r.labels.first());
}

/// A filled polygon under 8 points across, without an outline, is one obstacle over it.
#[test]
fn a_small_fill_is_one_obstacle_over_it() {
    let v = view();
    let mut m = Map::new("Map");
    lake(&mut m, &v, &[square((200.0, 200.0), 3.0)], 5);
    let kept = held(&gathered(&mut m, &v, v));
    assert_eq!(kept.len(), 1, "{kept:?}");
    assert!((kept[0].x - 200.0).abs() < 1.0 && (kept[0].y - 200.0).abs() < 1.0 && kept[0].r >= 4.0, "{kept:?}");
}

/// A fill far bigger than the view costs one obstacle an 8 point cell of it.
#[test]
fn a_fill_far_bigger_than_the_view_is_an_obstacle_a_cell_of_it() {
    let v = view();
    let mut m = Map::new("Map");
    lake(&mut m, &v, &[square((400.0, 300.0), 50_000.0)], 5);
    let kept = held(&gathered(&mut m, &v, v));
    assert_eq!(kept.len(), 100 * 75, "{:?}", kept.first());
    assert!(kept.iter().all(|o| o.r == 4.0 && o.x > 0.0 && o.x < 800.0 && o.y > 0.0 && o.y < 600.0));
}

/// A layer's fills over one another take no more room than one; another layer's are its own.
#[test]
fn a_layers_fills_over_one_another_merge() {
    let v = view();
    let mut m = Map::new("Map");
    let mut d = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for _ in 0..2 {
        let ring = square((400.0, 300.0), 40.0);
        d.push(Some(Geometry::Polygon(vec![vec![ring.iter().chain(ring.first()).map(|&p| at(&v, p)).collect()]])), vec![Value::Null]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 0.0, ..l.symbol(0) });
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    assert_eq!(held(&gathered(&mut m, &v, v)).len(), 100);
    lake(&mut m, &v, &[square((400.0, 300.0), 40.0)], 5);
    assert_eq!(held(&gathered(&mut m, &v, v)).len(), 200, "two layers");
}

#[test]
fn a_masked_off_fill_is_no_obstacle() {
    let v = view();
    let (mut m, _) = town();
    let here = free(&m, &v);
    let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring: Vec<Coord> = [(10.0, 10.0), (100.0, 10.0), (100.0, 590.0), (10.0, 590.0), (10.0, 10.0)].map(|p| at(&v, p)).to_vec();
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Null]);
    let area = m.add_dataset(d);
    m.layer_mut(area).unwrap().visible = false;
    let id = lake(&mut m, &v, &about(here), 5);
    assert!(placed(&mut m, &v).is_none_or(|p| !near(p, here)), "unmasked");
    m.layer_mut(id).unwrap().mask = Some("area".into());
    assert!(placed(&mut m, &v).is_some_and(|p| near(p, here)), "masked away there");
}

#[test]
fn an_extruded_fill_keeps_off_until_its_roof_is_raised() {
    for (height, pitch, blocked) in [(0.0, 0.0, true), (3000.0, 0.0, false), (0.0, 30.0, true), (3000.0, 30.0, false)] {
        let (mut m, _) = town();
        let mut v = view();
        v.camera.pitch = pitch;
        let here = free(&m, &v);
        let id = lake(&mut m, &v, &about(here), 5);
        m.layer_mut(id).unwrap().extrusion = Some(rustgis_map::effects::Extrusion { height, ..Default::default() });
        let held = held(&gathered(&mut m, &v, v));
        assert_eq!(!held.is_empty(), blocked, "{height} m, pitch {pitch}: {} obstacles", held.len());
    }
}

#[test]
fn turned_tilted_and_globe_views_keep_off_a_fill_too() {
    for (bearing, pitch, globe) in [(90.0, 0.0, false), (0.0, 30.0, false), (30.0, 30.0, false), (0.0, 0.0, true)] {
        let (mut m, _) = town();
        if globe {
            m.projection = rustgis_map::Projection::Globe;
        }
        let mut v = view();
        (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
        let here = free(&m, &v);
        lake(&mut m, &v, &about(here), 5);
        let r = render(&mut m, &v).unwrap();
        assert!(label_of(&r).is_none(), "turned {bearing}, tilted {pitch}, globe {globe}: {:?}", label_of(&r));
    }
}

#[test]
fn a_fill_keeps_off_at_two_pixels_a_point() {
    let (mut m, _) = town();
    let v = View { pixels_per_point: 2.0, ..view() };
    let here = free(&m, &v);
    lake(&mut m, &v, &about(here), 5);
    let r = render(&mut m, &v).unwrap();
    assert!(label_of(&r).is_none(), "{:?}", label_of(&r));
}

/// The cells a fill covers count against the frame's walk, as samples do.
#[test]
fn fills_past_the_frames_samples_are_left_out_and_said() {
    let (mut m, _) = town();
    let v = view();
    let mut d = Dataset::new("parcels", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for _ in 0..4 {
        let ring = square((400.0, 300.0), 90.0);
        d.push(Some(Geometry::Polygon(vec![vec![ring.iter().chain(ring.first()).map(|&p| at(&v, p)).collect()]])), vec![Value::Null]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 0.0, ..l.symbol(0) });
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    // The first fill, about 530 cells, fits the budget.
    LINE_SAMPLES.with(|l| l.set(Some(700)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    LINE_SAMPLES.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("parcels: 3 points, lines or polygons")), "{said:?}");
}

/// Cells a polygon's grid looks at and finds bare count against the frame's walk as painted ones
/// do: polygons that paint no cell can't walk it without end.
#[test]
fn bare_cells_past_the_frames_samples_stop_the_walk_and_are_said() {
    let (mut m, _) = town();
    let v = view();
    let mut d = Dataset::new("strips", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for _ in 0..10 {
        // Two points high, between the middles of two rows of cells: 100 cells, none painted.
        let ring = [(0.0, 5.0), (800.0, 5.0), (800.0, 7.0), (0.0, 7.0), (0.0, 5.0)].map(|p| at(&v, p)).to_vec();
        d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Null]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol { stroke_width: 0.0, ..l.symbol(0) });
    l.labels.enabled = false;
    l.labels.obstacle_weight = 5;
    // Two strips fit the budget; the third runs it out, and the rest aren't walked.
    LINE_SAMPLES.with(|l| l.set(Some(250)));
    approximations::take();
    render(&mut m, &v).unwrap();
    let said = approximations::take();
    LINE_SAMPLES.with(|l| l.set(None));
    assert!(said.iter().any(|t| t.starts_with("strips: 8 points, lines or polygons")), "{said:?}");
}

/// A filled polygon under 8 points across keeps labels off wherever it falls on the grid, also
/// where a mask applies and on the globe, which take no box from its extent.
#[test]
fn a_small_fill_between_cell_middles_is_an_obstacle_under_a_mask_and_on_the_globe() {
    let v = view();
    // A mask showing the place, one showing a point of the fill, one showing only from a point
    // past it, and one showing another place.
    for (shown_at, blocked) in [(200.0, true), (252.0, true), (254.0, false), (600.0, false)] {
        let mut m = Map::new("Map");
        let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
        let ring = square((shown_at, 200.0), 50.0);
        d.push(Some(Geometry::Polygon(vec![vec![ring.iter().chain(ring.first()).map(|&p| at(&v, p)).collect()]])), vec![Value::Null]);
        let area = m.add_dataset(d);
        m.layer_mut(area).unwrap().visible = false;
        // Between the cells' middles at 196 and 204.
        let id = lake(&mut m, &v, &[square((200.0, 200.0), 3.0)], 5);
        m.layer_mut(id).unwrap().mask = Some("area".into());
        let kept = held(&gathered(&mut m, &v, v));
        assert_eq!(kept.len(), usize::from(blocked), "mask shown at {shown_at}: {kept:?}");
        // Shown in part, the box is kept whole: half the diagonal of the square 6 across.
        assert!(kept.iter().all(|o| o.r > 4.2), "{kept:?}");
    }
    // A triangle, under a mask showing only the corner of its box the triangle leaves bare.
    let mut m = Map::new("Map");
    let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring = square((202.0, 198.0), 0.8);
    d.push(Some(Geometry::Polygon(vec![vec![ring.iter().chain(ring.first()).map(|&p| at(&v, p)).collect()]])), vec![Value::Null]);
    let area = m.add_dataset(d);
    m.layer_mut(area).unwrap().visible = false;
    let id = lake(&mut m, &v, &[vec![(197.0, 197.0), (203.0, 203.0), (197.0, 203.0)]], 5);
    m.layer_mut(id).unwrap().mask = Some("area".into());
    let kept = held(&gathered(&mut m, &v, v));
    assert!(kept.is_empty(), "mask over the bare corner: {kept:?}");
    for step in 0..8u8 {
        let mut m = Map::new("Map");
        m.projection = rustgis_map::Projection::Globe;
        lake(&mut m, &v, &[square((400.0 + f32::from(step), 300.0), 2.5)], 5);
        let kept = held(&gathered(&mut m, &v, v));
        assert_eq!(kept.len(), 1, "globe, {step} points along: {kept:?}");
    }
}

/// Which polygons are small: on a flat map the large ones aren't, however little of one the
/// drawing's cut leaves; on the globe it is the size drawn that counts.
#[test]
fn a_small_fill_is_judged_by_its_own_size_on_a_flat_map_and_as_drawn_on_the_globe() {
    // Two parts far apart: the end of one reaches into the margin the paths are cut to, off the
    // view, and the other is past it.
    let v = view();
    let mut m = Map::new("Map");
    let strip = vec![(-1000.0, 300.0), (-460.0, 300.0), (-460.0, 304.0), (-1000.0, 304.0)];
    lake(&mut m, &v, &[strip, square((2000.0, 2000.0), 100.0)], 5);
    let kept = held(&gathered(&mut m, &v, v));
    assert!(kept.is_empty(), "{kept:?}");
    // A degree across at 60° north on a whole globe: over 8 points tall on Mercator, drawn
    // about 3 across.
    let mut v = view();
    v.camera.res = 20_000.0;
    let mut m = Map::new("Map");
    m.projection = rustgis_map::Projection::Globe;
    lake(&mut m, &v, &[vec![(397.2, -125.6), (402.8, -125.6), (402.8, -114.4), (397.2, -114.4)]], 5);
    let kept = held(&gathered(&mut m, &v, v));
    assert!(matches!(kept.as_slice(), [o] if o.r < FILL_CELL / 2.0), "one box as drawn: {kept:?}");
}

/// A displaced point's symbol keeps labels off where it is drawn, not where its point is (#882
/// piece 8c).
#[test]
fn a_displaced_points_symbol_is_an_obstacle_where_it_is_drawn() {
    use rustgis_map::effects::{Aggregation, Displacement, Placement, displaced_layout};
    let (mut m, _) = town();
    let v = view();
    let free_label = label_of(&render(&mut m.clone(), &v).unwrap()).unwrap();
    let spot = (free_label.center_x(), free_label.y);
    // Two points together, the first of them drawn below their middle, on the label's middle.
    let d = Displacement { distance: 20.0, centre: None, ring: None, gap: 10.0, ..Displacement::default() };
    let id = points(&mut m, "hospitals", &[]);
    let size = f64::from(m.layer_mut(id).unwrap().symbol(0).size);
    let off = displaced_layout(2, size, 0.0, 10.0, Placement::Ring).offsets[0];
    let middle = at(&v, (spot.0 - off.0 as f32, spot.1 - off.1 as f32));
    let l = m.layer_mut(id).unwrap();
    for _ in 0..2 {
        l.dataset.push(Some(Geometry::Point(middle)), vec![Value::Null]);
    }
    l.labels.enabled = false;
    l.labels.obstacle_weight = 10;
    l.aggregation = Some(Aggregation { displacement: Some(d), ..Aggregation::bins(true, 24.0) });
    let r = render(&mut m, &v).unwrap();
    assert!(!covers(&r, spot), "{:?} over the symbol at {spot:?}", label_of(&r).map(|l| (l.x, l.y)));
    // Masked to a strip away from it, the symbol isn't shown, and keeps the label off no more.
    let mut d = Dataset::new("area", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    let ring: Vec<Coord> = [(10.0, 10.0), (30.0, 10.0), (30.0, 30.0), (10.0, 30.0), (10.0, 10.0)].map(|p| at(&v, p)).to_vec();
    d.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![Value::Null]);
    let area = m.add_dataset(d);
    m.layer_mut(area).unwrap().visible = false;
    m.layer_mut(id).unwrap().mask = Some("area".into());
    let r = render(&mut m, &v).unwrap();
    assert!(covers(&r, spot), "masked away, {:?} not at {spot:?}", label_of(&r).map(|l| (l.x, l.y)));
}
