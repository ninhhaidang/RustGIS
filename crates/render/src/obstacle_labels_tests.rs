//! A point layer's points as obstacles for labels (#3526): a label whose class's weight isn't
//! above the layer's obstacle weight isn't placed over one of them.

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
    layer.labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: feature, at: [to.x, to.y] }];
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
    assert!(said.iter().any(|t| t.starts_with("hospitals: 7 points in view aren't kept off by labels")), "{said:?}");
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

/// In a GPU frame, a layer the GPU doesn't draw (a blended one) is drawn on the CPU, so its plain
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
    l.blend = rustgis_map::effects::Blend::Multiply;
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
    assert!(draws_in_view_only(layer, true, false));
    // With its labels on, labels reach in from beyond the view: all of it.
    let mut labelled = layer.clone();
    labelled.labels.enabled = true;
    assert!(!draws_in_view_only(&labelled, true, false));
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
    let lost = format!("clinics: {} points in view aren't kept off by labels", one - 2);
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
    assert!(said.iter().any(|t| t.starts_with("hospitals: 7 points in view")), "{said:?}");
    assert!(said.iter().any(|t| t.starts_with("clinics: 1 points in view")), "{said:?}");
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
    assert!(said.iter().any(|t| t.starts_with("hospitals: ") && t.contains("points in view")), "{said:?}");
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
    assert!(said.iter().any(|t| t.starts_with("hospitals: 8 points in view")), "{said:?}");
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
