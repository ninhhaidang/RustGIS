//! The line back from a moved label to its feature (#4825): where it starts and ends, and when there
//! is none.

use super::*;
use rustgis_map::symbology::MovedLabel;

/// Half a millimetre on the screen, in points.
const HALF_MM: f32 = 0.5 / 25.4 * 96.0;

/// A map with one polygon named `name`, its label put at `to` by hand, in a class with callouts.
fn moved(geometry: Geometry, name: &str, to: (f64, f64)) -> Map {
    let (mut m, id) = named(geometry, false, name);
    let l = m.layer_mut(id).unwrap();
    let fid = l.dataset.features.first().unwrap().id;
    l.labels.default.moved = vec![MovedLabel { id: fid, at: [to.0, to.1] }];
    l.labels.default.callout = Some(20.0);
    m
}

/// A small square polygon at the middle of [`view`].
fn small() -> Geometry {
    Geometry::Polygon(vec![vec![square(0.0, 0.0, 0.02)]])
}

/// The placed label of a name, and its line where the map draws it.
fn placed(m: &mut Map, name: &str) -> (PlacedLabel, Option<[f32; 4]>) {
    let l = render(m, &view()).unwrap().labels.into_iter().find(|l| l.text == name).expect("placed");
    let line = l.collide.callout.map(|[x0, y0, x1, y1]| [l.x + x0, l.y + y0, l.x + x1, l.y + y1]);
    (l, line)
}

/// How far a place is from the nearest ink of a label's text, as an export draws it.
fn from_ink(l: &PlacedLabel, [x, y]: [f32; 2]) -> f32 {
    const PPP: f32 = 4.0;
    let mut pm = Canvas::new(800 * 4, 600 * 4).unwrap();
    let collide = rustgis_tiles::Collide { callout: None, ..l.collide };
    text::draw(&mut pm, &PlacedLabel { halo: None, collide, ..l.clone() }, PPP);
    let pixels = pm.pixels();
    let inked = pixels.pixels().iter().enumerate().filter(|(_, p)| p.alpha() > 127);
    let at = |i: usize| ((i as u32 % pixels.width()) as f32 + 0.5, (i as u32 / pixels.width()) as f32 + 0.5);
    inked.map(|(i, _)| at(i)).map(|(px, py)| (px / PPP - x).hypot(py / PPP - y)).fold(f32::INFINITY, f32::min)
}

/// How far the middle of a label's text is off the line, drawn on.
fn off_middle(l: &PlacedLabel, [x0, y0, x1, y1]: [f32; 4]) -> f32 {
    let e = label_extent(l).unwrap();
    let (mx, my) = ((e[0] + e[2]) / 2.0, (e[1] + e[3]) / 2.0);
    ((x1 - x0) * (my - y0) - (y1 - y0) * (mx - x0)).abs() / (x1 - x0).hypot(y1 - y0)
}

#[test]
fn a_line_aims_at_the_middle_of_the_name_and_ends_by_its_letters() {
    for to in [(0.0, -0.1), (0.12, -0.08), (-0.2, 0.01)] {
        let (l, line) = placed(&mut moved(small(), "Lagoinha", to), "Lagoinha");
        let line = line.expect("a line");
        assert!((line[0] - 400.0).abs() < 0.5 && (line[1] - 300.0).abs() < 0.5, "{to:?}: from the label point: {line:?}");
        assert!(off_middle(&l, line) < 1.0, "{to:?}: {} points off the middle", off_middle(&l, line));
        let gap = from_ink(&l, [line[2], line[3]]);
        assert!((HALF_MM - 0.6..HALF_MM + 0.6).contains(&gap), "{to:?}: {gap} points from the letters");
        assert_eq!(callout_to(&l), l.collide.callout, "{to:?}: as a drag shows it");
        // The first in another name's way: to the nearest letter, all the way.
        let edge = callout_line(&text_edges(&l), [line[0], line[1]]).expect("past the text");
        let mut tried = 0;
        let second = |_: &[f32; 4]| {
            tried += 1;
            tried == 2
        };
        let near = label_line::Letters::of(&l).line(edge, None, second).expect("a line");
        let gap = from_ink(&l, [near[2], near[3]]);
        assert!((HALF_MM - 0.6..HALF_MM + 0.6).contains(&gap), "{to:?}: {gap} points from the nearest letter");
    }
}

#[test]
fn a_line_goes_to_the_nearest_letter_where_another_name_is_in_its_way() {
    let mut m = moved(small(), "Lagoa Grande de Cima", (0.1, -0.04));
    let free = placed(&mut m, "Lagoa Grande de Cima").1.expect("a line");
    // A name by the line to the middle, near its end.
    let mut d = Dataset::new("spots", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    let by = |t: f32| (free[0] + (free[2] - free[0]) * t, free[1] + (free[3] - free[1]) * t - 8.0);
    d.push(Some(Geometry::Point(at(&view(), by(0.85)))), vec![Value::Text("Vau".into())]);
    let id = m.add_dataset(d);
    let spots = m.layer_mut(id).unwrap();
    spots.labels.enabled = true;
    spots.labels.default.placement = LabelPlacement::Center;
    let other = label_extent(&placed(&mut m, "Vau").0).unwrap();
    assert!(repel::runs_through(&free, &other), "in the way of {free:?}: {other:?}");
    let (l, line) = placed(&mut m, "Lagoa Grande de Cima");
    let line = line.expect("a line");
    assert!(!repel::runs_through(&line, &other), "{line:?} through {other:?}");
    let left = label_extent(&l).unwrap()[0];
    assert!((line[2] - left).abs() < 5.0, "to the near end of the name at {left}: {line:?}");
    let gap = from_ink(&l, [line[2], line[3]]);
    assert!((HALF_MM - 0.6..HALF_MM + 0.6).contains(&gap), "{gap} points from the letters");
}

/// The line of a C's label starts inside the C, at a dot; a point's has none, its marker being there.
#[test]
fn a_polygons_line_starts_at_a_dot_inside_it() {
    let c_shape =
        vec![ring(&[(-0.2, -0.2), (0.2, -0.2), (0.2, -0.12), (-0.12, -0.12), (-0.12, 0.12), (0.2, 0.12), (0.2, 0.2), (-0.2, 0.2)])];
    let (l, line) = placed(&mut moved(Geometry::Polygon(vec![c_shape.clone()]), "Lake", (0.15, 0.0)), "Lake");
    let line = line.expect("a line");
    assert!(l.collide.callout_dot);
    let start = at(&view(), (line[0], line[1]));
    assert!(depth(&c_shape, start) > 0.0, "{start:?} inside the C");
    // Drawn: ink as far to the side of the start as the line alone doesn't reach.
    let ink = |l: &PlacedLabel| {
        let mut pm = Canvas::new(800, 600).unwrap();
        text::draw(&mut pm, &PlacedLabel { halo: None, ..l.clone() }, 1.0);
        let (x, y) = (line[0].round() as i32, line[1].round() as i32);
        let near = (-3..3).flat_map(|dy| (-3..3).map(move |dx| (x + dx, y + dy)));
        near.filter_map(|(x, y)| pm.pixels().pixel(x as u32, y as u32)).map(|p| u32::from(p.alpha())).sum::<u32>()
    };
    let plain = PlacedLabel { collide: rustgis_tiles::Collide { callout_dot: false, ..l.collide }, ..l.clone() };
    assert!(ink(&l) > 2 * ink(&plain), "{} with the dot, {} without", ink(&l), ink(&plain));
    let (l, line) = placed(&mut moved(Geometry::Point(c(0.0, 0.0)), "Lake", (0.1, -0.1)), "Lake");
    assert!(line.is_some() && !l.collide.callout_dot, "a point has its marker");
}

/// A name with at least half of itself over its own polygon is known by that: no line.
#[test]
fn a_name_mostly_over_its_own_polygon_has_no_line() {
    // The square's right edge is 111 points right of its label point, at 0.1 degrees.
    let big = || Geometry::Polygon(vec![vec![square(0.0, 0.0, 0.1)]]);
    let has = |g: Geometry, x: f64| {
        let (l, line) = placed(&mut moved(g, "Lagoa", (x, 0.05)), "Lagoa");
        assert_eq!(line.is_some(), l.collide.callout.is_some());
        line.is_some()
    };
    assert!(!has(big(), 0.05), "all of it inside");
    assert!(!has(big(), 0.095), "a little more than half inside");
    assert!(has(big(), 0.105), "a little less than half");
    assert!(has(big(), 0.2), "outside");
    // In a hole of it, or between two parts, it is over none of it.
    let hole = Geometry::Polygon(vec![vec![square(0.0, 0.0, 0.2), square(0.1, 0.05, 0.05)]]);
    assert!(has(hole, 0.1), "in a hole");
    let parts = Geometry::Polygon(vec![vec![square(0.0, 0.0, 0.05)], vec![square(0.2, 0.0, 0.02)]]);
    assert!(has(parts, 0.1), "between two parts");
    // So too with the map turned and tilted, the polygon with it, and on the globe.
    for (bearing, pitch, globe) in [(90.0, 0.0, false), (200.0, 0.0, false), (0.0, 40.0, false), (0.0, 0.0, true)] {
        for (x, line) in [(0.05, false), (0.2, true)] {
            let mut v = view();
            (v.camera.bearing, v.camera.pitch) = (bearing, pitch);
            let mut m = moved(big(), "Lagoa", (x, 0.05));
            if globe {
                m.projection = rustgis_map::Projection::Globe;
            }
            let labels = render(&mut m, &v).unwrap().labels;
            let drawn = labels.iter().map(|l| l.collide.callout.is_some()).collect::<Vec<_>>();
            assert_eq!(drawn, [line], "{bearing}, {pitch}, {globe}, {x}");
        }
    }
}

/// Repel draws no line from a name it leaves mostly over its own polygon either, nor does a lock
/// that keeps the name there; the lines it draws stay as they were, locked.
#[test]
fn repel_draws_no_line_over_a_names_own_polygon() {
    let lines = |half: f64| {
        let (mut m, id) = named(Geometry::Polygon(vec![vec![square(0.0, 0.0, half)]]), false, "Lagoa");
        let l = m.layer_mut(id).unwrap();
        let more = l.dataset.features.first().unwrap().clone();
        for _ in 0..6 {
            l.dataset.push(more.geometry.clone(), vec![Value::Text("Lagoa".into())]);
        }
        l.touch_geometry();
        l.labels.default.repel = Some(rustgis_map::LabelRepel::default());
        let free: Vec<_> = render(&mut m, &view()).unwrap().labels.iter().map(|l| l.collide.callout).collect();
        m.label_display.locked = true;
        for _ in 0..2 {
            let labels = render(&mut m, &view()).unwrap().labels;
            assert_eq!(labels.len(), free.len());
            for l in &labels {
                let (line, dot) = (l.collide.callout, l.collide.callout_dot);
                let same = |f: &&Option<[f32; 4]>| match (f, line) {
                    (Some(f), Some(line)) => f.iter().zip(line).all(|(a, b)| (a - b).abs() < 0.05),
                    (f, line) => f.is_none() && line.is_none(),
                };
                assert!(dot && free.iter().any(|f| same(&f)), "{line:?} locked, {free:?} before");
            }
        }
        (free.len(), free.iter().flatten().count())
    };
    let (shown, lined) = lines(0.006);
    assert!(shown == 7 && lined > 1, "past a small polygon: {shown}, {lined} with a line");
    assert_eq!(lines(0.15), (7, 0), "all within a large one");
}

/// Repel keeps the names off the dot another's line starts at, as off a point.
#[test]
fn repel_keeps_names_off_the_dots() {
    // Small polygons crowded together, each name wider than its polygon.
    let mut m = Map::new("Map");
    let mut d = Dataset::new("areas", GeometryType::Polygon, vec![Field::new("name", FieldType::Text)]);
    for i in 0..12u8 {
        let (x, y) = (f64::from(i % 4) * 0.013, f64::from(i / 4) * 0.012);
        d.push(Some(Geometry::Polygon(vec![vec![square(x, y, 0.004)]])), vec![Value::Text(format!("Lagoa {i}"))]);
    }
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    l.labels.default.repel = Some(rustgis_map::LabelRepel { max_overlaps: None, ..Default::default() });
    let labels = render(&mut m, &view()).unwrap().labels;
    assert!(labels.len() > 8, "{}", labels.len());
    let lined: Vec<_> = labels.iter().filter_map(|l| Some((l, l.collide.callout?))).collect();
    assert!(lined.len() > 4, "some moved away with a line: {}", lined.len());
    for (l, [x0, y0, ..]) in &lined {
        assert!(l.collide.callout_dot, "{}", l.text);
        let (x, y) = (l.x + x0, l.y + y0);
        for other in labels.iter().filter(|o| o.text != l.text) {
            let b = label_extent(other).unwrap();
            let covers = b[0] - CALLOUT_DOT < x && x < b[2] + CALLOUT_DOT && b[1] - CALLOUT_DOT < y && y < b[3] + CALLOUT_DOT;
            assert!(!covers, "{} over the dot of {}", other.text, l.text);
        }
    }
}

/// A polygon's name is moved out from under one Repel doesn't move, set on its label point: its line
/// starts under that one, as a point's does, rather than the name being left out.
#[test]
fn repel_moves_a_name_from_under_a_fixed_one() {
    let mut m = Map::new("Map");
    for (kind, weight) in [(GeometryType::Polygon, 1), (GeometryType::Point, 9)] {
        let mut d = Dataset::new("places", kind, vec![Field::new("name", FieldType::Text)]);
        for i in 0..4u8 {
            let (x, y) = (f64::from(i % 2) * 0.15, f64::from(i / 2) * 0.1);
            let (geometry, name) = match kind {
                GeometryType::Point => (Geometry::Point(c(x, y)), "Cidade"),
                _ => (Geometry::Polygon(vec![vec![square(x, y, 0.012)]]), "Lagoa"),
            };
            d.push(Some(geometry), vec![Value::Text(name.into())]);
        }
        let id = m.add_dataset(d);
        let l = &mut m.layer_mut(id).unwrap().labels;
        l.enabled = true;
        (l.default.weight, l.default.placement) = (weight, LabelPlacement::Center);
        l.default.repel = (weight == 1).then(rustgis_map::LabelRepel::default);
    }
    let labels = render(&mut m, &view()).unwrap().labels;
    let lined = |name: &str| labels.iter().filter(|l| l.text == name).map(|l| l.collide.callout.is_some()).collect::<Vec<_>>();
    assert_eq!((lined("Cidade"), lined("Lagoa")), (vec![false; 4], vec![true; 4]));
}

/// A label raised onto its block's roof, or lifted onto the relief, takes its polygon along: it is
/// as much over it as on the ground.
#[test]
fn a_raised_names_polygon_rises_with_it() {
    let camera = Camera { center: c(0.0, 0.0), res: 600.0, bearing: 0.0, pitch: 45.0 };
    let v = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
    let (mut blocks, id) = map(Geometry::Polygon(vec![vec![square(0.0, 0.0, 0.1)]]), false);
    let layer = blocks.layer_mut(id).unwrap();
    layer.extrusion = Some(rustgis_map::effects::Extrusion { field: None, height: 60_000.0, factor: 1.0, ..Default::default() });
    let fid = layer.dataset.features.first().unwrap().id;
    let mut hill = crate::tests::hill_map();
    let source = rustgis_map::view::TerrainSource::Layer("dem".into());
    hill.view.terrain = Some(rustgis_map::view::Terrain { source, exaggeration: 8.0, block: None, water: None });
    let relief = terrain::Ground::of(&hill, &camera).unwrap();
    for roof in [true, false] {
        let label = PlacedLabel { y: 150.0, ..crate::tests::label("Lake", 200.0, None, 0.0) };
        let [x0, y0, x1, y1] = label_extent(&label).unwrap();
        let corners = [[x0, y0], [x1, y0], [x1, y1], [x0, y1]];
        let outline = vec![corners.map(|[x, y]| (f64::from(x), f64::from(y))).to_vec()];
        let ground = label_line::Ground::of(std::iter::once(outline)).map(std::sync::Arc::new);
        let mut raised = vec![Candidate { ground, ..(label, 1.0, (id, fid, 0, 0)).into() }];
        if roof {
            raise_labels(&blocks, &v, &mut raised);
        } else {
            lift_labels(&v, &relief, &mut raised);
        }
        let Candidate { label, ground: Some(ground), .. } = &raised[0] else { panic!("its polygon kept") };
        assert!(label.y < 150.0 - (y1 - y0), "roof {roof}: raised past its own height, to {}", label.y);
        assert!(ground.holds_half(&text_edges(label)), "roof {roof}");
    }
}

/// Where another name is in the way of both the line to the middle and the one to the nearest
/// letter, or whether one is can't be told within the looks left, or neither is within the
/// callout's longest, the line stays as the label was placed with it.
#[test]
fn a_line_that_no_route_is_known_to_be_clear_for_stays_as_placed() {
    let name = PlacedLabel { y: 100.0, ..crate::tests::label("Lagoa Grande", 300.0, None, 0.0) };
    let extent = label_extent(&name).unwrap();
    let from = [extent[0] - 60.0, 160.0];
    let line = callout_line(&text_edges(&name), from).unwrap();
    let relative = [line[0] - name.x, line[1] - name.y, line[2] - name.x, line[3] - name.y];
    let name = PlacedLabel { collide: rustgis_tiles::Collide { callout: Some(relative), ..name.collide }, ..name };
    let drawn = |others: &[(f32, f32)], most: Option<f32>, looks: u64| {
        let (labels, unplaced, unplaced_layers) = (vec![name.clone()], Vec::new(), Vec::new());
        let mut out = Placement { labels, unplaced, unplaced_layers, keys: Vec::new(), line_anchors: Vec::new() };
        out.labels[0].collide.callout_reach = most.unwrap_or(0.0);
        out.labels.extend(others.iter().map(|&(x, y)| PlacedLabel { y, ..crate::tests::label("Vau", x, None, 0.0) }));
        draw_to_letters(&mut out, looks, 600.0, 400.0);
        out.labels[0].collide.callout.unwrap()
    };
    let far = [(60.0, 350.0)];
    let aimed = drawn(&far, None, 1_000);
    assert_ne!(aimed, relative, "with nothing in its way: to the middle");
    let long = |l: [f32; 4]| (l[2] - l[0]).hypot(l[3] - l[1]);
    let near = drawn(&far, Some(long(aimed) - 1.0), 1_000);
    assert!(near != relative && near != aimed, "longer than its callout may be: to the nearest letter");
    assert_eq!(drawn(&far, Some(long(near) - 0.5), 1_000), relative, "both longer");
    // A name over the line to the middle, and looks for none of the cells it goes through.
    let mid = [name.x + (aimed[0] + aimed[2]) / 2.0, name.y + (aimed[1] + aimed[3]) / 2.0];
    assert!(![aimed, relative].contains(&drawn(&[(mid[0] + 8.0, mid[1])], None, 1_000)), "in the way of the first");
    assert_eq!(drawn(&[(mid[0] + 8.0, mid[1])], None, 1), relative, "not looked for");
    assert_eq!(drawn(&[(from[0] + 8.0, from[1] - 12.0)], None, 1_000), relative, "in the way of both");
}

/// Where a class repels too, the line of a name repel left where a callout put it is no longer
/// than the callout's longest, also once the labels are locked.
#[test]
fn a_line_repel_left_alone_is_within_the_callouts_longest() {
    const LONGEST: f32 = 12.0;
    let mut x = 2u64;
    let mut next = || {
        x = x.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        (x >> 40) as f64 / f64::from(1 << 24)
    };
    let mut d = Dataset::new("places", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
    for i in 0..60u8 {
        let at = c(next() * 0.3 - 0.15, next() * 0.2 - 0.1);
        d.push(Some(Geometry::Point(at)), vec![Value::Text(format!("Santa Lagoa Grande {i}"))]);
    }
    let mut m = Map::new("Map");
    let id = m.add_dataset(d);
    let l = &mut m.layer_mut(id).unwrap().labels;
    l.enabled = true;
    l.default.callout = Some(LONGEST);
    let alone = render(&mut m, &view()).unwrap().labels;
    m.layer_mut(id).unwrap().labels.default.repel = Some(rustgis_map::LabelRepel::default());
    for locked in [false, true, true] {
        m.label_display.locked = locked;
        let labels = render(&mut m, &view()).unwrap().labels;
        let left = |l: &&PlacedLabel| alone.iter().any(|a| a.text == l.text && (a.x - l.x).abs() < 0.01 && (a.y - l.y).abs() < 0.01);
        let lines: Vec<f32> =
            labels.iter().filter(left).filter_map(|l| l.collide.callout).map(|c| (c[2] - c[0]).hypot(c[3] - c[1])).collect();
        assert!(lines.len() > 5 && labels.iter().any(|l| !left(&l)), "some left, some moved: {} lines", lines.len());
        assert!(lines.iter().all(|&l| l <= LONGEST + 0.02), "locked {locked}: {lines:?}");
    }
}

/// A label whose feature is as near its letters as a line ends has no line, and so no dot against
/// them.
#[test]
fn a_feature_as_near_the_letters_as_a_line_ends_has_none() {
    let l = PlacedLabel { size: 12.0, ..crate::tests::label("g", 200.0, None, 0.0) };
    let [x0, _, x1, y1] = label_extent(&l).unwrap();
    let k = label_line::Letters::of(&l);
    let lined = |under: f32| {
        // (Its tail reaches under the text's box.)
        let from = [(x0 + x1) / 2.0, y1 + under];
        k.line(callout_line(&text_edges(&l), from)?, None, |_| true)
    };
    assert_eq!(lined(1.0), None);
    assert!(lined(4.0).is_some());
}

/// A polygon with a place the tilted view doesn't reach is not told by the rest of it: the name
/// keeps its line.
#[test]
fn a_polygon_past_the_horizon_is_not_taken_for_what_is_left_of_it() {
    // Its far corner, out of reach, keeps its top side off the name; without it the side cuts in.
    let label = PlacedLabel { y: 150.0, ..crate::tests::label("Lake", 200.0, None, 0.0) };
    let outline = vec![vec![(0.0, 100.0), (0.0, 300.0), (400.0, 300.0), (400.0, 100.0), (200.0, 400.0)]];
    let ground = || label_line::Ground::of(std::iter::once(outline.clone())).map(std::sync::Arc::new);
    assert!(!ground().unwrap().holds_half(&text_edges(&label)), "above its top side");
    let turned = |reach: f32| {
        let c = Candidate { ground: ground(), ..(label.clone(), 1.0, (1, 1, 0, 0)).into() };
        let at = move |x: f32, y: f32| (y < reach).then_some((x, y));
        tilt_candidate(c, &at).unwrap().ground
    };
    assert_eq!(turned(500.0), ground(), "all of it in reach");
    assert!(turned(350.0).is_none_or(|g| !g.holds_half(&text_edges(&label))), "over what is left of it");
}

/// A background narrower than the room a line leaves on both its sides still has a line to it.
#[test]
fn a_narrow_background_still_has_a_line_to_it() {
    let mut l = PlacedLabel { size: 4.0, ..crate::tests::label("i", 200.0, None, 0.0) };
    l.background = Some(rustgis_map::LabelBackground { padding: [0.0; 2], ..Default::default() });
    let b = text::letter_boxes(&l);
    assert!(b.iter().all(|b| b[0] <= b[2] && b[1] <= b[3]), "{b:?}");
    let edge = text::background_box(&l).unwrap()[0];
    let line = label_line::Letters::of(&l).line([100.0, l.y, 150.0, l.y], None, |_| true).unwrap();
    assert!((line[2] - edge).abs() < HALF_MM, "{line:?} to its edge at {edge}");
}
