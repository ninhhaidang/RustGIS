use crate::View;
use rustgis_data::{Dataset, Geometry, GeometryType};
use rustgis_geom::{Coord, merc_to_lonlat};
use rustgis_map::{Basemap, Camera, LineCap, LineGradient, LineJoin, LineStroke, Map, Projection, Rgba};
use tiny_skia::Pixmap;

const RED: Rgba = Rgba::rgb(255, 0, 0);
const BLUE: Rgba = Rgba::rgb(0, 0, 255);
const FADE: LineGradient = LineGradient { from: RED, to: BLUE };

fn stroke(width: f32) -> LineStroke {
    LineStroke { width: Some(width), gradient: Some(FADE), ..LineStroke::default() }
}

/// One line of `parts`, in metres on the default map, drawn with `st`.
fn line(parts: &[&[(f64, f64)]], st: LineStroke) -> Map {
    let parts = parts.iter().map(|p| p.iter().map(|&(x, y)| merc_to_lonlat(Coord::new(x, y))).collect()).collect();
    lonlat(parts, st)
}

fn lonlat(parts: Vec<Vec<Coord>>, st: LineStroke) -> Map {
    let mut d = Dataset::new("line", GeometryType::Polyline, Vec::new());
    d.push(Some(Geometry::Line(parts)), Vec::new());
    let mut map = Map::new("Map");
    (map.basemap, map.graticule) = (Basemap::Blank, false);
    let id = map.add_dataset(d);
    map.layer_mut(id).unwrap().line_strokes = vec![st];
    map
}

/// The map drawn 400 by 200 pixels, `res` metres a pixel round (`x`, `y`).
fn drawn(map: &mut Map, (x, y): (f64, f64), res: f64) -> Pixmap {
    let camera = Camera { center: Coord::new(x, y), res, bearing: 0.0, pitch: 0.0 };
    let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
    crate::render(map, &view).unwrap().pixmap
}

/// How far from red to blue the pixel is, 0 to 1; `None` for one that isn't on the line.
fn along(pm: &Pixmap, x: u32, y: u32) -> Option<f32> {
    let p = pm.pixel(x, y).unwrap();
    // Less what a globe's light adds to every colour alike.
    let (r, b) = (f32::from(p.red()) - f32::from(p.green()), f32::from(p.blue()) - f32::from(p.green()));
    (r + b > 200.0).then_some(b / (r + b))
}

fn assert_along(pm: &Pixmap, (x, y): (u32, u32), want: f32) {
    let got = along(pm, x, y);
    assert!(got.is_some_and(|t| (t - want).abs() < 0.012), "({x}, {y}): {got:?}, not {want}");
}

/// The colour follows the distance along the line, not its vertices, from its first to its last.
#[test]
fn the_colour_follows_the_distance_not_the_vertices() {
    // 300 pixels, 60 vertices in the first tenth.
    let mut pts: Vec<(f64, f64)> = (0..60).map(|i| (-150.0 + f64::from(i) * 0.5, 0.0)).collect();
    pts.push((150.0, 0.0));
    let pm = drawn(&mut line(&[&pts], stroke(8.0)), (0.0, 0.0), 1.0);
    for (x, want) in [(51, 0.0), (125, 0.25), (200, 0.5), (275, 0.75), (348, 1.0)] {
        assert_along(&pm, (x, 100), want);
    }
    // The other way round, the colours swap ends.
    pts.reverse();
    let pm = drawn(&mut line(&[&pts], stroke(8.0)), (0.0, 0.0), 1.0);
    assert_along(&pm, (125, 100), 0.75);
}

/// Zoomed in until both ends are far off the view, and out until the line would draw from its
/// thinned copy, a place on the line keeps its colour.
#[test]
fn a_place_keeps_its_colour_at_every_zoom() {
    // Half its length in zigzags far smaller than a pixel when seen whole, half straight.
    let n = rustgis_map::lod::THIN_ABOVE as u32 + 2_000;
    let zigzag = f64::hypot(0.005, 2.0);
    let mut pts: Vec<(f64, f64)> = (0..=n).map(|i| (-1000.0 + f64::from(i) * 0.005, if i % 2 == 0 { 0.0 } else { 2.0 })).collect();
    let bend = pts[n as usize];
    pts.push((bend.0 + f64::from(n) * zigzag, bend.1));
    let mut map = line(&[&pts], stroke(8.0));
    // Seen whole, 2 km of map a pixel: the bend is where the colours are halfway.
    let far = drawn(&mut map, (bend.0 + 200_000.0, 0.0), 2_000.0);
    assert_along(&far, (100, 100), 0.5);
    let quarter = (bend.0 + f64::from(n) * zigzag / 2.0, bend.1);
    let near = drawn(&mut map, quarter, 10.0);
    assert_along(&near, (200, 100), 0.75);
    assert_along(&drawn(&mut map, quarter, 2_000.0), (200, 100), 0.75);
}

/// Each line fades in the colours its own row's expressions give (#2524), drawn one by one, in
/// symbol levels, and selected; a stroke of two ends alike fades when an expression parts them.
#[test]
fn each_line_fades_in_the_colours_its_expressions_give() {
    let mut d = Dataset::new("lines", GeometryType::Polyline, vec![rustgis_data::Field::new("out", rustgis_data::FieldType::Text)]);
    for (y, out) in [(50.0, "blue"), (-50.0, "none of them")] {
        let ends = [-150.0, 150.0].map(|x| merc_to_lonlat(Coord::new(x, y))).to_vec();
        d.push(Some(Geometry::Line(vec![ends])), vec![rustgis_data::Value::Text(out.into())]);
    }
    let mut map = Map::new("Map");
    (map.basemap, map.graticule) = (Basemap::Blank, false);
    let id = map.add_dataset(d);
    let l = map.layer_mut(id).unwrap();
    l.line_strokes = vec![LineStroke { gradient: Some(LineGradient { from: RED, to: RED }), ..stroke(8.0) }];
    l.symbol_by.gradient_to = Some("out".into());
    for (levels, selected) in [(false, false), (true, false), (false, true)] {
        let l = map.layer_mut(id).unwrap();
        l.stroke_levels = levels;
        l.selection = selected.then_some(0).into_iter().collect();
        let pm = drawn(&mut map, (0.0, 0.0), 1.0);
        for (x, want) in [(51, 0.0), (125, 0.25), (200, 0.5), (348, 1.0)] {
            assert_along(&pm, (x, 50), want);
            assert_along(&pm, (x, 150), 0.0);
        }
    }
}

/// A line of several parts has one fade, through its parts in turn; so does one cut in two where
/// the map's edge crosses it, whichever way it runs.
#[test]
fn parts_share_one_fade() {
    let pm = drawn(&mut line(&[&[(-150.0, 0.0), (-50.0, 0.0)], &[(50.0, 0.0), (150.0, 0.0)]], stroke(8.0)), (0.0, 0.0), 1.0);
    for (x, want) in [(100, 0.25), (148, 0.49), (252, 0.51), (300, 0.75)] {
        assert_along(&pm, (x, 100), want);
    }
    // 170° E to 170° W, across the edge of a map centred on Greenwich, and back.
    let (east, west) = (Coord::new(170.0, 0.0), Coord::new(190.0, 0.0));
    for (ends, start) in [([east, west], 0.0), ([west, east], 1.0)] {
        let mut map = lonlat(vec![ends.to_vec()], stroke(8.0));
        map.set_projection(Projection::Custom("ESRI:54030".into()));
        let row = |lon: f64, map: &mut Map| {
            let at = map.flat().forward(Coord::new(lon, 0.0)).unwrap();
            along(&drawn(map, (at.x, at.y), 2_000.0), 200, 100).unwrap()
        };
        for (lon, want) in [(172.0, 0.1), (179.0, 0.45), (-179.0, 0.55), (-172.0, 0.9)] {
            let (got, want) = (row(lon, &mut map), f32::abs(start - want));
            assert!((got - want).abs() < 0.012, "{lon}: {got}, not {want}");
        }
    }
}

/// On the globe a place keeps its colour as the globe turns, the hidden stretch still counted.
#[test]
fn the_globe_keeps_a_place_its_colour() {
    let equator = (0..=120).map(|lon| Coord::new(f64::from(lon), 0.0)).collect();
    let mut map = lonlat(vec![equator], stroke(8.0));
    map.projection = Projection::Globe;
    for turned in [0.0, 30.0, 60.0] {
        let at = rustgis_geom::lonlat_to_merc(Coord::new(30.0 + turned / 2.0, 0.0));
        let pm = drawn(&mut map, (at.x, at.y), 40_000.0);
        assert_along(&pm, (200, 100), (0.25 + turned / 240.0) as f32);
    }
    // Zoomed in, where most of the line is far off the picture.
    assert_along(&drawn(&mut map, (rustgis_geom::lonlat_to_merc(Coord::new(30.0, 0.0)).x, 0.0), 10.0), (200, 100), 0.25);
}

/// The picture the globe wears while it turns has the colours it has at rest: measured over the
/// ground, not on that picture, whose scale grows towards the poles.
#[test]
fn a_turning_globe_keeps_the_colours_it_has_at_rest() {
    let mut map = lonlat(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.0, 75.0)]], stroke(8.0));
    map.projection = Projection::Globe;
    for lat in [15.0, 37.5, 60.0] {
        let at = rustgis_geom::lonlat_to_merc(Coord::new(0.0, lat));
        assert_along(&drawn(&mut map, (at.x, at.y), 40_000.0), (200, 100), (lat / 75.0) as f32);
        let camera = Camera { center: at, res: 40_000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let shown = rustgis_geom::Extent { min_x: -10.0, min_y: -5.0, max_x: 10.0, max_y: 80.0 };
        let worn = crate::render_globe_drape(&mut map, &view, &[shown], 1024);
        let [patch] = &worn[..] else { panic!("{} pictures", worn.len()) };
        let y = (patch.merc.max_y - at.y) / patch.merc.height() * f64::from(patch.pixmap.height());
        assert_along(&patch.pixmap, (patch.pixmap.width() / 2, y as u32), (lat / 75.0) as f32);
    }
}

/// Features merged into one shape are still lines of their own, each from the first colour to the
/// last; two that join head to tail are one line.
#[test]
fn merged_lines_each_fade_on_their_own() {
    let mut map = line(&[&[(-150.0, 50.0), (0.0, 50.0)]], stroke(8.0));
    let more = [[(0.0, 50.0), (150.0, 50.0)], [(-150.0, -50.0), (150.0, -50.0)]];
    for ends in more {
        let ends = ends.map(|(x, y)| merc_to_lonlat(Coord::new(x, y))).to_vec();
        map.layers[0].dataset.push(Some(Geometry::Line(vec![ends])), Vec::new());
    }
    map.layers[0].merged = true;
    let pm = drawn(&mut map, (0.0, 0.0), 1.0);
    for y in [50, 150] {
        for (x, want) in [(51, 0.0), (125, 0.25), (200, 0.5), (275, 0.75), (348, 1.0)] {
            assert_along(&pm, (x, y), want);
        }
    }
}

/// In two colours of one opacity, the stroke covers what a plain one covers:
/// its edges, joins, caps, dashes and offset, where it crosses itself, and over several pictures.
#[test]
fn it_covers_what_a_plain_stroke_covers() {
    let bends: Vec<(f64, f64)> = (0..60).map(|i| (-180.0 + f64::from(i) * 5.0, 40.0 * (f64::from(i) * 0.55).sin())).collect();
    let sharp = [(-180.0, -80.0), (150.0, -60.0), (-150.0, 0.0), (900.0, 80.0)];
    let dash = rustgis_map::symbology::Dash::new(&[9.0, 14.0]);
    for alpha in [255, 128] {
        for (join, cap) in [(LineJoin::Round, LineCap::Round), (LineJoin::Miter, LineCap::Butt), (LineJoin::Bevel, LineCap::Square)] {
            for (width, offset, dash) in [
                (0.5, 0.0, None),
                (3.0, 4.0, None),
                (25.0, 0.0, None),
                (6.0, 0.0, dash),
                (6.0, -5.0, dash),
                (16.1, 0.0, None),
                (45.5, 0.0, None),
            ] {
                let g = LineGradient { from: RED.with_alpha(alpha), to: BLUE.with_alpha(alpha) };
                let st = LineStroke { width: Some(width), offset, join, cap, dash, gradient: Some(g), ..LineStroke::default() };
                let plain = LineStroke { color: Some(Rgba::new(0, 0, 0, alpha)), gradient: None, ..st };
                for pts in [&bends[..], &sharp] {
                    // White shows through by the green alone, whatever the colour along the line.
                    let of = |st| drawn(&mut line(&[pts], st), (0.0, 0.0), 1.0);
                    let (fades, plain) = (of(st), of(plain));
                    let apart = fades.pixels().iter().zip(plain.pixels()).map(|(a, b)| a.green().abs_diff(b.green()));
                    let (worst, off) = (apart.clone().max().unwrap(), apart.filter(|d| *d > 16).count());
                    // Drawn from another corner, an edge may round to a few of a pixel's 16
                    // samples more or less, here and there.
                    assert!(
                        worst <= if width > 40.0 { 64 } else { 48 } && off < 20,
                        "{st:?}: {off} pixels more than 16 levels apart, up to {worst}"
                    );
                    assert!(plain.pixels().iter().any(|p| p.green() < 200), "{st:?} drawn");
                }
            }
        }
    }
}

/// Where a dashed line crosses itself, the dash that shows gives its colour, not a gap over it.
#[test]
fn a_gap_leaves_the_dash_it_crosses_its_colour() {
    // 60 pixels long, crossing itself after 10, on the first dash, and after 50, in the second gap.
    let pts = [(0.0, 0.0), (20.0, 0.0), (20.0, -10.0), (10.0, -10.0), (10.0, 10.0)];
    let dash = rustgis_map::symbology::Dash::new(&[15.0, 15.0]);
    let st = LineStroke { dash, cap: LineCap::Butt, ..stroke(4.0) };
    let pm = drawn(&mut line(&[&pts], st), (0.0, 0.0), 1.0);
    assert_along(&pm, (210, 100), 10.5 / 60.0);
}

/// A dash that ends short of an earlier one it would cross leaves it its colour: flat ends give
/// theirs no further than they are drawn.
#[test]
fn a_dash_ending_short_of_another_leaves_it_its_colour() {
    // Along the top for 100 pixels, then back up to it: the dash ends 5 pixels under the middle of
    // the first, whose lower edge is 10 under it.
    let pts = [(-50.0, 0.0), (50.0, 0.0), (50.0, -100.0), (0.0, -100.0), (0.0, 60.0)];
    // The first dash is the top; the last stretch starts at 250 and passes the top at 350.
    // (The one of no length between them draws nothing.)
    let dash = rustgis_map::symbology::Dash::new(&[100.0, 72.5, 0.0, 72.5]).unwrap();
    let st = LineStroke { dash: Some(dash), cap: LineCap::Butt, ..stroke(20.0) };
    let pm = drawn(&mut line(&[&pts], st), (0.0, 0.0), 1.0);
    assert_along(&pm, (200, 98), 50.5 / 410.0);
}

/// A closed line, as a legend's box is, is joined at its first corner as at its others, not capped.
#[test]
fn a_closed_line_joins_its_first_corner() {
    let mut pb = tiny_skia::PathBuilder::new();
    pb.move_to(20.0, 20.0);
    [(150.0, 20.0), (150.0, 90.0), (20.0, 90.0)].into_iter().for_each(|(x, y)| pb.line_to(x, y));
    pb.close();
    let path = pb.finish().unwrap();
    for line_join in [tiny_skia::LineJoin::Miter, tiny_skia::LineJoin::Round, tiny_skia::LineJoin::Bevel] {
        let stroke = tiny_skia::Stroke { width: 12.0, line_join, line_cap: tiny_skia::LineCap::Butt, ..Default::default() };
        let [mut fades, mut plain] = [(); 2].map(|()| crate::Canvas::new(170, 110).unwrap());
        super::draw(&mut fades, &super::Along::of_path(&path), FADE, &stroke, None, 0.0);
        plain.stroke_path(&path, &crate::paint(RED, 1.0), &stroke, tiny_skia::Transform::identity(), None);
        let apart = fades
            .into_pixmap()
            .pixels()
            .iter()
            .zip(plain.into_pixmap().pixels())
            .filter(|(a, b)| a.alpha().abs_diff(b.alpha()) > 48)
            .count();
        assert_eq!(apart, 0, "{line_join:?}");
    }
}

/// A layer too large for memory to hold whole draws its fade from the thinned copy, and says so.
#[test]
fn a_layer_past_memory_fades_thinned_and_says_so() {
    let n = rustgis_map::lod::THIN_ABOVE as u32 + 2_000;
    let pts: Vec<(f64, f64)> = (0..=n).map(|i| (-200_000.0 + f64::from(i) * 2.0, if i % 2 == 0 { 0.0 } else { 2.0 })).collect();
    for (room, whole) in [(Some(pts.len() - 1), false), (Some(pts.len()), true)] {
        let mut map = line(&[&pts], stroke(8.0));
        crate::approximations::take();
        rustgis_map::merge::ROOM_AT_MOST.with(|a| a.set(room));
        let pm = drawn(&mut map, (0.0, 0.0), 2_000.0);
        rustgis_map::merge::ROOM_AT_MOST.with(|a| a.set(None));
        assert_along(&pm, (200, 100), 0.5);
        assert_eq!(map.layers[0].projected_cache().len(), usize::from(whole), "the whole copy held");
        let said = crate::approximations::take();
        let coded = |n: &rustgis_data::loss::Note| {
            n.loss == Some(rustgis_data::loss::LossCode::ApproximatedLineGradient) && n.text.contains("may shift")
        };
        assert_eq!(said.iter().filter(|n| coded(n)).count(), usize::from(!whole), "{said:?}");
        assert!(!whole || said.is_empty(), "{said:?}");
    }
}

/// One of straight lines, which no thinning shortens, has no colours to move and says nothing.
#[test]
fn a_layer_past_memory_drawn_whole_says_nothing() {
    let mut map = line(&[&[(-150.0, 0.0), (150.0, 0.0)]], stroke(8.0));
    // Far off the view.
    for i in 0..=rustgis_map::lod::THIN_ABOVE / 2 {
        let ends = [(5e6, i as f64), (5e6 + 100.0, i as f64)].map(|(x, y)| merc_to_lonlat(Coord::new(x, y))).to_vec();
        map.layers[0].dataset.push(Some(Geometry::Line(vec![ends])), Vec::new());
    }
    crate::approximations::take();
    rustgis_map::merge::ROOM_AT_MOST.with(|a| a.set(Some(10)));
    let pm = drawn(&mut map, (0.0, 0.0), 1.0);
    rustgis_map::merge::ROOM_AT_MOST.with(|a| a.set(None));
    assert_along(&pm, (200, 100), 0.5);
    let said: Vec<String> = crate::approximations::take().into_iter().map(|n| n.text).collect();
    assert_eq!(said, Vec::<String>::new());
}

/// Between two opacities it fades through them, and a clear end shows nothing.
#[test]
fn it_fades_through_opacity() {
    let g = LineGradient { from: Rgba::new(0, 0, 0, 0), to: Rgba::rgb(0, 0, 0) };
    let pm = drawn(&mut line(&[&[(-150.0, 0.0), (150.0, 0.0)]], LineStroke { gradient: Some(g), ..stroke(8.0) }), (0.0, 0.0), 1.0);
    for (x, want) in [(52, 254), (200, 127), (347, 2)] {
        let got = pm.pixel(x, 100).unwrap().red();
        assert!(got.abs_diff(want) <= 3, "{x}: {got}, not {want}");
    }
}

/// Selected, the line keeps its colours on a halo of the selection's one.
#[test]
fn a_selected_line_keeps_its_colours_over_one_halo() {
    let mut map = line(&[&[(-150.0, 0.0), (150.0, 0.0)]], stroke(8.0));
    map.layers[0].selection = vec![0];
    let pm = drawn(&mut map, (0.0, 0.0), 1.0);
    let at = |x, y| pm.pixel(x, y).unwrap();
    assert_along(&pm, (125, 100), 0.25);
    assert_eq!((at(100, 95), at(300, 95)), (at(200, 95), at(200, 95)));
    let halo = at(200, 95);
    assert_eq!((halo.red(), halo.green(), halo.blue()), (crate::SELECTION.r(), crate::SELECTION.g(), crate::SELECTION.b()));
}

/// A gradient of one colour is drawn as a plain stroke, so merged lines that meet end to end join
/// for it as they do for that: its dashes run on over the place they meet.
#[test]
fn a_gradient_of_one_colour_merges_as_a_plain_stroke() {
    let dash = Some(rustgis_map::symbology::Dash::new(&[30.0, 20.0]).unwrap());
    let merged = |gradient: Option<LineGradient>| {
        let st = LineStroke { color: Some(RED), gradient, dash, cap: LineCap::Butt, ..stroke(8.0) };
        let mut map = line(&[&[(-150.0, 0.0), (10.0, 0.0)]], st);
        // The other way round: they end at the same place.
        let ends = [(150.0, 0.0), (10.0, 0.0)].map(|(x, y)| merc_to_lonlat(Coord::new(x, y))).to_vec();
        map.layers[0].dataset.push(Some(Geometry::Line(vec![ends])), Vec::new());
        map.layers[0].merged = true;
        drawn(&mut map, (0.0, 0.0), 1.0)
    };
    let plain = merged(None);
    assert!(merged(Some(LineGradient { from: RED, to: RED })) == plain);
    assert!(merged(Some(FADE)) != plain);
}

/// A PDF or SVG keeps a fading line as pictures, which it says once a layer, by its code; a line in
/// one colour stays a vector and says nothing, and neither does the map on screen.
#[test]
fn a_recorded_gradient_says_it_is_a_picture() {
    let parts: [&[(f64, f64)]; 1] = [&[(-150.0, 0.0), (150.0, 0.0)]];
    let camera = Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 };
    let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
    crate::approximations::take();
    let recorded = |st: LineStroke| {
        let mut map = line(&parts, st);
        let again = map.layers[0].dataset.features[0].geometry.clone();
        map.layers[0].dataset.push(again, Vec::new());
        crate::render_drawing(&mut map, &view).unwrap();
        crate::approximations::take()
    };
    let said = recorded(stroke(8.0));
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].loss, Some(rustgis_data::loss::LossCode::ApproximatedLineGradient));
    assert_eq!(said[0].text, "line: its colour gradients along lines are pictures, not vectors, in the exported file");
    let plain = recorded(LineStroke { gradient: None, ..stroke(8.0) });
    assert!(plain.is_empty(), "{plain:?}");
    // Under a mask the whole layer is a picture, its gradients in it.
    let mut masked = line(&parts, stroke(8.0));
    let mut area = Dataset::new("area", GeometryType::Polygon, Vec::new());
    let ring = [(-100.0, -50.0), (100.0, -50.0), (100.0, 50.0), (-100.0, 50.0), (-100.0, -50.0)];
    area.push(Some(Geometry::Polygon(vec![vec![ring.map(|(x, y)| merc_to_lonlat(Coord::new(x, y))).to_vec()]])), Vec::new());
    let id = masked.add_dataset(area);
    masked.layer_mut(id).unwrap().visible = false;
    masked.layers.iter_mut().find(|l| l.name == "line").unwrap().mask = Some("area".into());
    crate::render_drawing(&mut masked, &view).unwrap();
    let under = crate::approximations::take();
    assert_eq!(under.iter().map(|n| (n.loss, n.text.as_str())).collect::<Vec<_>>(), [(said[0].loss, said[0].text.as_str())]);
    drawn(&mut masked, (0.0, 0.0), 1.0);
    drawn(&mut line(&parts, stroke(8.0)), (0.0, 0.0), 1.0);
    // Nor does one that passes a corner of the page without touching it.
    crate::render_drawing(&mut line(&[&[(-300.0, 50.0), (-150.0, 200.0)]], stroke(8.0)), &view).unwrap();
    let none = crate::approximations::take();
    assert!(none.is_empty(), "{none:?}");
}

/// A drawing kept for PDF or SVG holds the same colours at the same places.
#[test]
fn a_recorded_line_replays_the_same() {
    let mut map = line(&[&[(-150.0, 0.0), (150.0, 0.0)]], stroke(8.0));
    let camera = Camera { center: Coord::new(0.0, 0.0), res: 1.0, bearing: 0.0, pitch: 0.0 };
    let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
    let mut kept = Pixmap::new(400, 200).unwrap();
    assert!(crate::render_drawing(&mut map, &view).unwrap().replay_onto(&mut kept, tiny_skia::Transform::identity()));
    for (x, want) in [(51, 0.0), (125, 0.25), (200, 0.5), (275, 0.75), (348, 1.0)] {
        assert_along(&kept, (x, 97), want);
        assert_along(&kept, (x, 102), want);
    }
    assert!([(200, 94), (200, 105), (44, 100), (355, 100)].iter().all(|&(x, y)| along(&kept, x, y).is_none()));
}

/// Many lines of every kind of stroke, on `pm`: thin and wide, dashed, mitred, crossing themselves
/// and each other, and, with `every`, very wide ones and plain ones between them.
fn many(pm: &mut crate::Canvas, every: bool) {
    let (w, h) = (pm.width() as f32, pm.height() as f32);
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut random = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed >> 40) as f32 / (1u64 << 24) as f32
    };
    for i in 0..300 {
        let (mut x, mut y) = (random() * w * 1.1 - 0.05 * w, random() * h * 1.1 - 0.05 * h);
        let mut path = tiny_skia::PathBuilder::new();
        path.move_to(x, y);
        for _ in 0..=random().mul_add(12.0, 1.0) as u32 {
            (x, y) = (x + (random() - 0.5) * 120.0, y + (random() - 0.5) * 120.0);
            path.line_to(x, y);
        }
        let path = path.finish().unwrap();
        let mut stroke = tiny_skia::Stroke { width: [0.8, 2.0, 9.0, if every { 40.0 } else { 20.0 }][i % 4], ..Default::default() };
        if i % 3 == 0 {
            stroke.line_join = tiny_skia::LineJoin::Round;
            stroke.line_cap = tiny_skia::LineCap::Round;
        }
        if every && i % 7 == 0 {
            pm.stroke_path(&path, &crate::paint(Rgba::rgb(0, 120, 0), 0.7), &stroke, tiny_skia::Transform::identity(), None);
            continue;
        }
        let g = LineGradient { from: Rgba::new(255, 0, 0, 200), to: BLUE };
        super::draw(pm, &super::Along::of_path(&path), g, &stroke, (i % 5 == 0).then_some(&[14.0, 6.0][..]), (i % 2) as f32 * 5.0);
    }
}

/// A frame large enough for bands draws the same on one thread as on several and, but for plain
/// lines and very wide ones, whose edges a band cuts, as with each line drawn at once (#6346).
#[test]
fn several_threads_draw_the_same_as_one() {
    let drawn = |waits: bool, every: bool| {
        let mut pm = crate::Canvas::new(1100, 1000).unwrap();
        if waits {
            pm.begin_bands();
        }
        many(&mut pm, every);
        assert_eq!(pm.kept_bytes() > 0, waits);
        pm.end_bands();
        assert!(!pm.allocation_failed());
        pm.into_pixmap()
    };
    // Smoothed, and not, as the fast display draws.
    for (every, smooth) in [(true, true), (false, true), (true, false), (false, false)] {
        let _smooth = crate::Antialias::set(smooth);
        let several = drawn(true, every);
        assert!(several.pixels().iter().filter(|p| p.alpha() > 0).count() > 50_000);
        assert!(several.data() == rustgis_data::threads::within_share(1, usize::MAX, || drawn(true, every)).data());
        let blended = several.pixels().iter().filter(|p| (1..199).contains(&p.alpha())).count();
        assert!(every || (blended > 0) == smooth, "{blended}");
        if !every {
            assert!(several.data() == drawn(false, every).data());
        }
    }
}

/// A recording keeps the same pictures on one thread as on several, in their place among what else
/// is drawn, as when each is kept at once (#6346).
#[test]
fn several_threads_record_the_same_as_one() {
    let recorded = |waits: bool| {
        let mut pm = crate::Canvas::recording(1100, 1000).unwrap();
        if waits {
            pm.begin_bands();
        }
        many(&mut pm, true);
        // Drawn on the pixels, over one that waits and under another.
        for y in [300.0, 500.0] {
            let mut path = tiny_skia::PathBuilder::new();
            path.move_to(100.0, y);
            path.line_to(1000.0, y);
            let path = path.finish().unwrap();
            let stroke = tiny_skia::Stroke { width: 30.0, ..Default::default() };
            super::draw(&mut pm, &super::Along::of_path(&path), FADE, &stroke, None, 0.0);
            pm.pixels().fill_rect(
                tiny_skia::Rect::from_xywh(400.0, 250.0, 60.0, 400.0).unwrap(),
                &crate::paint(Rgba::rgb(0, 0, 0), 1.0),
                tiny_skia::Transform::identity(),
                None,
            );
        }
        pm.end_bands();
        let drawing = pm.into_drawing().unwrap();
        let mut replayed = Pixmap::new(1100, 1000).unwrap();
        assert!(drawing.replay_onto(&mut replayed, tiny_skia::Transform::identity()));
        (drawing.cost(), replayed)
    };
    let (cost, several) = recorded(true);
    let (one_cost, one) = rustgis_data::threads::within_share(1, usize::MAX, || recorded(true));
    let (at_once_cost, at_once) = recorded(false);
    assert!(cost == one_cost && cost == at_once_cost, "{cost} {one_cost} {at_once_cost}");
    assert!(several.data() == one.data() && several.data() == at_once.data());
}

/// Features that blend with each other hold gradients whole, each one picture or several, alone or
/// with other strokes: as each feature drawn apart and laid down with the blend.
#[test]
fn blended_features_hold_their_gradients_whole() {
    let blend = rustgis_map::effects::Blend::Multiply;
    let mut together = crate::Canvas::new(500, 400).unwrap();
    let mut apart = Pixmap::new(500, 400).unwrap();
    for (n, ends) in
        [[(20.0, 20.0), (480.0, 380.0)], [(20.0, 380.0), (480.0, 20.0)], [(100.0, 127.5), (130.0, 127.5)]].into_iter().enumerate()
    {
        let mut path = tiny_skia::PathBuilder::new();
        path.move_to(ends[0].0, ends[0].1);
        path.line_to(ends[1].0, ends[1].1);
        let path = path.finish().unwrap();
        let feature = |pm: &mut crate::Canvas| {
            let wide = |width| tiny_skia::Stroke { width, ..Default::default() };
            if n == 1 {
                pm.stroke_path(&path, &crate::paint(Rgba::rgb(0, 120, 0), 1.0), &wide(24.0), tiny_skia::Transform::identity(), None);
            }
            super::draw(pm, &super::Along::of_path(&path), FADE, &wide(12.0), None, 0.0);
        };
        together.next_feature(blend);
        feature(&mut together);
        let mut own = crate::Canvas::new(500, 400).unwrap();
        feature(&mut own);
        let paint = tiny_skia::PixmapPaint { blend_mode: crate::blend_mode(blend), ..Default::default() };
        apart.draw_pixmap(0, 0, own.pixmap().as_ref(), &paint, tiny_skia::Transform::identity(), None);
    }
    together.end_features();
    together.end_bands();
    // (A feature's plain stroke is cut at a band's edge.)
    let most = together.pixmap().data().iter().zip(apart.data()).map(|(a, b)| a.abs_diff(*b)).max();
    assert!(most <= Some(3), "{most:?}");
}

/// A masked layer's pictures drawn in bands say they are pictures in the file, once.
#[test]
fn a_banded_gradient_says_it_is_a_picture() {
    for pictured in [true, false] {
        crate::approximations::take();
        let mut pm = crate::Canvas::new(1100, 1000).unwrap();
        pm.pictured = pictured;
        pm.begin_bands();
        many(&mut pm, true);
        pm.end_bands();
        assert_eq!(crate::approximations::take().len(), usize::from(pictured));
    }
}

/// A picture there is no memory for fails the canvas, waiting or not.
#[test]
fn a_picture_past_memory_fails_the_canvas() {
    let mut path = tiny_skia::PathBuilder::new();
    path.move_to(0.0, 0.0);
    path.line_to(9.0, 9.0);
    let path = path.finish().unwrap();
    for (waits, side) in [(false, 1000), (true, 1000), (false, 1100), (true, 1100)] {
        // Recorded at 1000 pixels, drawn on a plain canvas at 1100.
        let recorded = side == 1000;
        let mut pm = if recorded { crate::Canvas::recording(side, side) } else { crate::Canvas::new(side, side) }.unwrap();
        if waits {
            pm.begin_bands();
        }
        let look = super::Look {
            shades: [tiny_skia::PremultipliedColorU8::TRANSPARENT; 256],
            stroke: tiny_skia::Stroke::default(),
            edge: tiny_skia::Paint::default(),
            near: 1.0,
            past: 1.0,
            reach: 1.0,
            tips: false,
        };
        let ink = super::Along::of_path(&path).0.into_iter().map(|(_, p)| p).collect();
        pm.fade(super::Cell { look: std::sync::Arc::new(look), ink, x: 0, y: 0, width: u32::MAX, height: 64 });
        pm.end_bands();
        assert!(pm.allocation_failed(), "{recorded} {waits}");
    }
}
