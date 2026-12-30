//! A raster or tile layer drawn in a tone of its own (#5200).

use super::*;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_map::effects::{Blend, Tone, ToneMask};

const GREY: Tone = Tone { saturation: -100.0, brightness: 0.0, contrast: 0.0, mask: None };

/// A colour raster of 4 x 2 pixels, 10 degrees each, from (`west`, 10): columns red, green, blue
/// and one of no colour (transparent).
pub(super) fn photo(m: &mut Map, name: &str, west: f64) -> u32 {
    let columns = [[200.0, 60.0, 40.0, 255.0], [40.0, 180.0, 90.0, 255.0], [30.0, 70.0, 220.0, 255.0], [0.0; 4]];
    let bands = (0..4).map(|b| columns.iter().chain(&columns).map(|c| c[b] as f32).collect()).collect();
    let gt = GeoTransform { origin_x: west, origin_y: 10.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new(name, 4, 2, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: true }, "Byte").unwrap();
    let id = m.add_raster(name, rustgis_map::RasterLayer::from_path(r, "photo.tif"));
    m.layer_mut(id).unwrap().raster.as_mut().unwrap().style.resampling = rustgis_map::raster::Resampling::Nearest;
    id
}

/// Two photos side by side, the first from 40 degrees west, the second from the middle.
pub(super) fn photos() -> (Map, u32, u32) {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    m.graticule = false;
    let (a, b) = (photo(&mut m, "a", -40.0), photo(&mut m, "b", 0.0));
    (m, a, b)
}

/// The view in which a degree of longitude is 5 pixels: 400 by 80, the photos across it.
pub(super) fn view() -> View {
    let camera = Camera::new(Coord::new(0.0, 0.0), rustgis_geom::MERCATOR_R.to_radians() / 5.0);
    View { width: 400.0, height: 80.0, pixels_per_point: 1.0, camera, sky: false }
}

/// The colours at the middle of the eight columns, west to east.
pub(super) fn columns(pm: &Pixmap) -> Vec<[u8; 4]> {
    (0..8).map(|i| pm.pixel(25 + i * 50, 30).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap()).collect()
}

pub(super) fn drawn(m: &mut Map) -> Vec<[u8; 4]> {
    columns(&render(m, &view()).unwrap().pixmap)
}

fn is_grey(c: &[u8; 4]) -> bool {
    c[0].abs_diff(c[1]) <= 1 && c[1].abs_diff(c[2]) <= 1
}

#[test]
fn a_greyed_raster_is_grey_and_the_others_keep_their_pixels() {
    let (mut m, a, _) = photos();
    let plain = render(&mut m, &view()).unwrap().pixmap;
    m.layer_mut(a).unwrap().tone = Some(GREY);
    let toned = drawn(&mut m);
    let before = columns(&plain);
    for i in 0..3 {
        assert!(!is_grey(&before[i]) && is_grey(&toned[i]), "column {i}: {:?} then {:?}", before[i], toned[i]);
        assert_eq!(toned[i][3], 255);
    }
    assert_eq!(toned[3..], before[3..], "the transparent column shows what is beneath, and the other photo is as it was");
    // One that changes nothing draws as none, pixel for pixel; so does a tone taken off.
    for none in [Some(Tone::default()), None] {
        m.layer_mut(a).unwrap().tone = none.clone();
        assert!(render(&mut m, &view()).unwrap().pixmap.data() == plain.data(), "{none:?}");
    }
    // One out of range (edited by hand) is held to it, and junk is 0.
    m.layer_mut(a).unwrap().tone = Some(Tone { saturation: -900.0, brightness: f64::NAN, ..Tone::default() });
    assert_eq!(drawn(&mut m), toned);
}

/// The numbers are `map.effects`' own: a map of one layer toned is the view adjusted alike.
#[test]
fn a_tone_is_the_views_postprocessing_for_one_layer() {
    let (mut m, a, b) = photos();
    let t = Tone { saturation: -40.0, brightness: 15.0, contrast: 30.0, mask: None };
    for id in [a, b] {
        m.layer_mut(id).unwrap().tone = Some(t.clone());
    }
    let layers = drawn(&mut m);
    let (mut m, ..) = photos();
    let mut pm = render(&mut m, &view()).unwrap().pixmap;
    let fx = rustgis_map::view::ViewEffects { saturation: -40.0, brightness: 15.0, contrast: 30.0, ..Default::default() };
    post::apply(&mut pm, &fx, Default::default(), &|_, _| None);
    let whole = columns(&pm);
    for i in [0, 1, 2, 4, 5, 6] {
        assert_eq!(layers[i], whole[i], "column {i}");
    }
}

/// The tone goes on the layer before its opacity and its blend: a see-through grey layer over a
/// coloured one is the two mixed as before, and one multiplied darkens by its grey.
#[test]
fn a_toned_layer_keeps_its_opacity_and_blend() {
    let (mut m, a, _) = photos();
    // One more over the first.
    let over = photo(&mut m, "over", -40.0);
    let under = drawn(&mut m)[1];
    let l = m.layer_mut(over).unwrap();
    l.tone = Some(GREY);
    let grey = drawn(&mut m)[1];
    assert!(is_grey(&grey) && !is_grey(&under), "{grey:?} {under:?}");
    assert_eq!(m.layer(a).unwrap().tone, None);
    m.layer_mut(over).unwrap().transparency = 50.0;
    let mixed = drawn(&mut m)[1];
    m.layer_mut(over).unwrap().transparency = 0.0;
    m.layer_mut(over).unwrap().blend = Blend::Multiply;
    let multiplied = drawn(&mut m)[1];
    for c in 0..3 {
        let (g, u) = (i32::from(grey[c]), i32::from(under[c]));
        assert!((i32::from(mixed[c]) - (g + u) / 2).abs() <= 2, "channel {c}: {mixed:?}");
        assert!((i32::from(multiplied[c]) - g * u / 255).abs() <= 2, "channel {c}: {multiplied:?}");
    }
}

/// On the GPU's scene and in a recording (a PDF's or SVG's page) the layer is as on pixels.
#[test]
fn the_gpu_scene_and_a_recording_draw_the_tone() {
    let (mut m, a, _) = photos();
    m.layer_mut(a).unwrap().tone = Some(GREY);
    let want = drawn(&mut m);
    let Some(RenderOutput::Gpu(scene)) = render_backend(&mut m, &view(), Backend::Gpu) else { panic!("gpu scene") };
    let mut pm = Pixmap::new(400, 80).unwrap();
    for c in &scene.cmds {
        let gpu_scene::DrawCmd::Image { pixmap, opacity } = c else { panic!("a raster is a picture") };
        let paint = PixmapPaint { opacity: *opacity, ..PixmapPaint::default() };
        pm.draw_pixmap(0, 0, Pixmap::as_ref(pixmap), &paint, Transform::identity(), None);
    }
    assert_eq!(columns(&pm)[..3], want[..3]);
    let mut recorded = render_complete_recorded(&mut m, &view(), &mut None).unwrap().recorded.expect("a recording");
    let pm = recorded.with_replayed(shadow::Pad::default(), Pixmap::clone).unwrap();
    assert_eq!(columns(&pm)[..3], want[..3]);
    assert_eq!(columns(&pm)[4..7], want[4..7]);
}

/// Several threads give the bytes one gives.
#[test]
fn a_large_picture_is_toned_alike_on_every_thread() {
    let mut pm = Pixmap::new(400, 300).unwrap();
    for (i, p) in pm.pixels_mut().iter_mut().enumerate() {
        let c = tiny_skia::ColorU8::from_rgba((i % 251) as u8, (i % 83) as u8, (i % 7 * 30) as u8, (i % 256) as u8);
        *p = c.premultiply();
    }
    let tone = post::Adjust::of(Some(&Tone { saturation: -60.0, brightness: 20.0, contrast: -10.0, mask: None })).unwrap();
    let mut whole = pm.clone();
    tone.pixels(&mut whole, |_| 255);
    let row = Pixmap::new(400, 1).unwrap();
    for (y, line) in pm.data().as_chunks::<1600>().0.iter().enumerate() {
        let mut one = row.clone();
        one.data_mut().copy_from_slice(line.as_slice());
        tone.pixels(&mut one, |_| 255);
        assert!(one.data() == &whole.data()[y * 1600..(y + 1) * 1600], "row {y}");
    }
}

/// A hidden polygon layer over the longitudes `west` to `east`.
pub(super) fn area(m: &mut Map, west: f64, east: f64) -> u32 {
    let mut d = Dataset::new("Area", GeometryType::Polygon, vec![]);
    d.push(Some(square(west, east)), vec![]);
    let id = m.add_dataset(d);
    m.layer_mut(id).unwrap().visible = false;
    id
}

fn square(west: f64, east: f64) -> Geometry {
    let ring = [(west, -20.0), (east, -20.0), (east, 20.0), (west, 20.0), (west, -20.0)];
    Geometry::Polygon(vec![vec![ring.map(|(x, y)| Coord::new(x, y)).to_vec()]])
}

fn masked(inside: bool, feather: f64) -> Option<Tone> {
    Some(Tone { mask: Some(ToneMask { layer: "area".into(), inside, feather }), ..GREY })
}

/// Only inside, or only outside, a polygon layer's shapes; an edit of the shapes is drawn, a
/// polygon layer that is gone leaves the tone over the whole layer.
#[test]
fn a_masked_tone_greys_one_side_of_the_polygons() {
    let (mut m, a, _) = photos();
    let plain = drawn(&mut m);
    // Over the first photo's western two columns.
    let mask = area(&mut m, -40.0, -20.0);
    let greyed = |m: &mut Map, tone| {
        m.layer_mut(a).unwrap().tone = tone;
        let now = drawn(m);
        assert_eq!(now[3..], plain[3..]);
        [0, 1, 2].map(|i| {
            assert!(now[i] == plain[i] || is_grey(&now[i]) && now[i][3] == 255, "column {i}: {:?}", now[i]);
            is_grey(&now[i])
        })
    };
    assert_eq!(greyed(&mut m, masked(true, 0.0)), [true, true, false]);
    assert_eq!(greyed(&mut m, masked(false, 0.0)), [false, false, true]);
    // The layer's table edited, with a frame kept from before.
    let l = m.layer_mut(mask).unwrap();
    l.dataset.features.set_geometry(0, Some(square(-40.0, -30.0)), &mut rustgis_data::ZmDrops::default()).unwrap();
    l.touch_geometry();
    assert_eq!(greyed(&mut m, masked(false, 0.0)), [false, true, true]);
    m.layer_mut(mask).unwrap().name = "Other".into();
    assert_eq!(greyed(&mut m, masked(false, 0.0)), [true, true, true]);
}

/// #6335: a mask is the union of its shapes, so where two overlap is inside, and the features the
/// mask layer's definition query hides don't count, held in memory or read in place.
#[test]
fn a_mask_is_the_union_of_the_features_its_layer_draws() {
    use rustgis_data::{Field, FieldType, Value};
    for stream in [false, true] {
        for turned in [false, true] {
            let (mut m, a, _) = photos();
            let plain = drawn(&mut m);
            // The first photo's western two columns, and its middle two: they overlap in the
            // second. Their rings turn the same way, or against each other.
            let mut d = Dataset::new("Area", GeometryType::Polygon, vec![Field::new("n", FieldType::Integer)]);
            d.push(Some(square(-40.0, -20.0)), vec![Value::Int(1)]);
            let mut second = square(-30.0, -10.0);
            if turned && let Geometry::Polygon(p) = &mut second {
                p[0][0].reverse();
            }
            d.push(Some(second), vec![Value::Int(2)]);
            let mask = if stream { add_chunked(&mut m, d) } else { m.add_dataset(d) };
            m.layer_mut(mask).unwrap().visible = false;
            m.layer_mut(a).unwrap().tone = masked(true, 0.0);
            let greyed = |m: &mut Map| {
                while sync_view(m, &view()) {
                    std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for streamed map reads
                }
                let now = drawn(m);
                [0, 1, 2].map(|i| {
                    assert!(now[i] == plain[i] || is_grey(&now[i]), "column {i}: {:?}", now[i]);
                    is_grey(&now[i])
                })
            };
            assert_eq!(greyed(&mut m), [true; 3], "stream {stream}, turned {turned}");
            m.layer_mut(mask).unwrap().definition_query = Some("n = 1".into());
            assert_eq!(greyed(&mut m), [true, true, false], "stream {stream}, turned {turned}");
            m.layer_mut(mask).unwrap().definition_query = Some("n = 2".into());
            assert_eq!(greyed(&mut m), [false, true, true], "stream {stream}, turned {turned}");
            m.layer_mut(mask).unwrap().definition_query = Some("@row_number = 1".into());
            assert_eq!(greyed(&mut m).iter().filter(|g| **g).count(), 2, "stream {stream}: one of the two");
            // The frame's page reaches the mask layer's query, as it does a drawn layer's.
            m.layer_mut(mask).unwrap().definition_query = Some("n = @page_number".into());
            let page = rustgis_data::query::SeriesPage { feature_id: 1, name: "x".into(), number: 2 };
            let env = Env { page: Some(std::sync::Arc::new(page)), ..Env::default() };
            let frame = render_cpu(&mut m, &view(), true, false, &mut None, &env).unwrap();
            assert_eq!(columns(&frame.pixmap)[..3].iter().map(is_grey).collect::<Vec<_>>(), [false, true, true], "stream {stream}");
        }
    }
}

/// #6335: the runs a gap splits a hole into are each a hole, whichever way each turns.
#[test]
fn the_runs_of_a_mask_hole_with_a_gap_both_cut_out() {
    let (mut m, a, _) = photos();
    let ring = |west: f64, east: f64| [(west, -15.0), (east, -15.0), (east, 15.0), (west, 15.0)].map(|(x, y)| Coord::new(x, y));
    let mut hole = ring(-39.0, -31.0).to_vec();
    hole.push(Coord::new(f64::NAN, f64::NAN));
    hole.extend(ring(-29.0, -21.0).into_iter().rev());
    let Geometry::Polygon(mut polys) = square(-40.0, -10.0) else { return };
    polys[0].push(hole);
    let mut d = Dataset::new("Area", GeometryType::Polygon, vec![]);
    d.push(Some(Geometry::Polygon(polys)), vec![]);
    let mask = m.add_dataset(d);
    m.layer_mut(mask).unwrap().visible = false;
    m.layer_mut(a).unwrap().tone = masked(true, 0.0);
    let now = drawn(&mut m);
    assert_eq!([0, 1, 2].map(|i| is_grey(&now[i])), [false, false, true]);
}

/// A mask of these features over the first photo, and which of its western three columns grey.
fn greys(features: Vec<Geometry>) -> [bool; 3] {
    let (mut m, a, _) = photos();
    let mut d = Dataset::new("Area", GeometryType::Polygon, vec![]);
    for g in features {
        d.push(Some(g), vec![]);
    }
    let mask = m.add_dataset(d);
    m.layer_mut(mask).unwrap().visible = false;
    m.layer_mut(a).unwrap().tone = masked(true, 0.0);
    let now = drawn(&mut m);
    [0, 1, 2].map(|i| is_grey(&now[i]))
}

/// Both lobes of a bow-tie, one turning each way, join the features over them.
#[test]
fn a_mask_ring_that_crosses_itself_cancels_no_other_feature() {
    let ring = [(-40.0, -20.0), (-20.0, 20.0), (-20.0, -20.0), (-40.0, 20.0), (-40.0, -20.0)];
    let bow = Geometry::Polygon(vec![vec![ring.map(|(x, y)| Coord::new(x, y)).to_vec()]]);
    assert_eq!(greys(vec![bow.clone()]), [true, true, false]);
    assert_eq!(greys(vec![square(-40.0, -30.0), bow, square(-30.0, -10.0)]), [true; 3]);
}

/// Runs a gap splits one ring into are cut even-odd, as the layer draws and clicks them.
#[test]
fn nested_runs_of_a_mask_ring_cut_out() {
    let ring = |west: f64, east: f64| [(west, -15.0), (east, -15.0), (east, 15.0), (west, 15.0)].map(|(x, y)| Coord::new(x, y));
    let mut runs = ring(-40.0, -10.0).to_vec();
    runs.push(Coord::new(f64::NAN, f64::NAN));
    runs.extend(ring(-29.0, -21.0));
    assert_eq!(greys(vec![Geometry::Polygon(vec![vec![runs]])]), [true, false, true]);
}

/// A coast closed down the antimeridian to the pole turns the same way wherever it starts.
#[test]
fn a_ring_closed_through_a_pole_turns_the_same_from_any_start() {
    let coast = [(-180.0, -78.0), (-90.0, -63.0), (0.0, -70.0), (90.0, -66.0), (180.0, -78.0)];
    let mut ring: Vec<Coord> = coast.iter().chain(&[(180.0, -90.0), (-180.0, -90.0)]).map(|&(x, y)| Coord::new(x, y)).collect();
    for _ in 0..ring.len() {
        let mut closed = ring.clone();
        closed.push(ring[0]);
        assert!(!super::turns_left(&closed, true), "{closed:?}");
        ring.rotate_left(1);
    }
}

/// A mask filter that measures reads a projected source's shapes in its own system.
#[test]
fn a_streamed_projected_mask_can_be_filtered_by_area() {
    let (mut m, a, _) = photos();
    let plain = drawn(&mut m);
    let mut d = Dataset::new("Area", GeometryType::Polygon, vec![]);
    d.hold_in(Crs::Epsg(3857)).unwrap();
    let to = Crs::LonLat.to(Crs::Epsg(3857)).unwrap();
    d.push(Some(to.geometry(&square(-40.0, -10.0))), vec![]);
    let mask = add_chunked(&mut m, d);
    let l = m.layer_mut(mask).unwrap();
    // 30° by 40° at the equator is about 14.8 million square kilometres.
    (l.visible, l.definition_query) = (false, Some("area('km2') > 14000000 and area('km2') < 16000000".into()));
    m.layer_mut(a).unwrap().tone = masked(true, 0.0);
    let now = drawn(&mut m);
    assert_eq!([0, 1, 2].map(|i| is_grey(&now[i])), [true; 3], "{plain:?}");
}

/// A mask filter measures a ring round a pole on the side its source says the polygon lies.
#[test]
fn a_streamed_mask_filter_keeps_the_side_its_polygons_lie_on() {
    let (mut m, a, _) = photos();
    let mut d = Dataset::new("Area", GeometryType::Polygon, vec![]);
    // West along 70° N, so the polygon on its left is all the Earth south of it.
    let round = [0.0, -60.0, -120.0, -180.0, 120.0, 60.0, 0.0].map(|lon| Coord::new(lon, 70.0)).to_vec();
    let Geometry::Polygon(mut polys) = square(-40.0, -10.0) else { return };
    polys.push(vec![round]);
    d.push(Some(Geometry::Polygon(polys)), vec![]);
    let mask = add_chunked(&mut m, d);
    let l = m.layer_mut(mask).unwrap();
    l.dataset.polygon_on_left = true;
    (l.visible, l.definition_query) = (false, Some("area('km2') > 100000000".into()));
    m.layer_mut(a).unwrap().tone = masked(true, 0.0);
    let now = drawn(&mut m);
    assert_eq!([0, 1, 2].map(|i| is_grey(&now[i])), [true; 3]);
}

/// A source drawn a chunk at a time, one feature each, that gives `ds` in its own system.
struct Chunked {
    info: rustgis_data::source::SourceInfo,
    ds: Dataset,
}

impl rustgis_data::source::FeatureSource for Chunked {
    fn info(&self) -> &rustgis_data::source::SourceInfo {
        &self.info
    }
    fn coord_crs(&self) -> Crs {
        self.ds.coord_crs()
    }
    fn read(&self, _: &rustgis_data::source::Request) -> rustgis_data::Result<rustgis_data::source::Batch> {
        Ok(rustgis_data::source::Batch { matched: self.ds.features.len() as u64, ..Default::default() })
    }
    fn streams_chunks(&self) -> bool {
        true
    }
    fn visit_chunks(
        &self,
        _: Option<Extent>,
        _: usize,
        visit: &mut dyn FnMut(Vec<rustgis_data::Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<rustgis_data::source::Batch> {
        for chunk in self.ds.features.iter().collect::<Vec<_>>() {
            visit(vec![chunk.clone()])?;
        }
        Ok(rustgis_data::source::Batch { complete: true, matched: self.ds.features.len() as u64, ..Default::default() })
    }
}

fn add_chunked(m: &mut Map, ds: Dataset) -> u32 {
    let mut schema = Dataset::new("Area", GeometryType::Polygon, ds.fields.clone());
    schema.push(Some(square(0.0, 1.0)), ds.fields.iter().map(|_| rustgis_data::Value::Null).collect());
    let (bytes, _) = rustgis_data::io::write_bytes(&schema, "fgb").unwrap();
    let info = rustgis_data::source::open_bytes("area.fgb", bytes, None).unwrap().info().clone();
    let source = Box::new(Chunked { info, ds });
    m.add_streamed("Area", rustgis_map::source::SourceLayer::from_path("area.fgb", None, source))
}

/// A ring once round a pole turns by the way it goes and which pole it circles.
#[test]
fn a_ring_round_a_pole_has_a_turn() {
    let parallel = |lat: f64| [0.0, 90.0, 180.0, -90.0, 0.0].map(|lon| Coord::new(lon, lat)).to_vec();
    for (lat, east_is_left) in [(70.0, true), (-70.0, false)] {
        let mut ring = parallel(lat);
        assert_eq!(super::turns_left(&ring, true), east_is_left);
        ring.reverse();
        assert_eq!(super::turns_left(&ring, true), !east_is_left);
    }
    // Each corner counts once, wherever the ring starts and whether or not it is closed.
    let [a, b, c] = [(0.0, 80.0), (120.0, -30.0), (-120.0, -30.0)].map(|(x, y)| Coord::new(x, y));
    let turn = super::turns_left(&[a, b, c, a], true);
    for ring in [&[b, c, a, b][..], &[a, b, c], &[b, c, a], &[c, a, b]] {
        assert_eq!(super::turns_left(ring, true), turn, "{ring:?}");
    }
}

/// The edge fades evenly over the feather's millimetres past the shapes, at any pixel density,
/// also from shapes just past the picture.
#[test]
fn a_masked_tones_feather_fades_over_its_millimetres() {
    let (mut m, id, _) = photos();
    // The shapes end between the first photo's first two columns, 50 points across the view.
    area(&mut m, -60.0, -30.0);
    // 10 mm at 96 points to the inch.
    let feather = 10.0 * rustgis_map::layout::PT_PER_MM;
    // The last: moved east, so the shapes end 10 points past the view's western edge.
    for (ppp, inside, east) in [(1.0, true, 0.0), (2.0, true, 0.0), (1.0, false, 0.0), (1.0, true, 60.0)] {
        let mut view = View { pixels_per_point: ppp, ..view() };
        view.camera.center.x += east * view.camera.res;
        let [plain, grey, now] = [None, Some(GREY), masked(inside, 10.0)].map(|tone| {
            m.layer_mut(id).unwrap().tone = tone;
            render(&mut m, &view).unwrap().pixmap
        });
        let edge = 50.0 - east;
        for past in (1..80).map(f64::from).filter(|past| edge + past >= 0.0) {
            let x = ((edge + past) * ppp) as u32;
            let at = |pm: &Pixmap| pm.pixel(x, (30.0 * ppp) as u32).map(|p| [p.red(), p.green(), p.blue()].map(f64::from)).unwrap();
            let (was, all, now) = (at(&plain), at(&grey), at(&now));
            // From the edge to the pixel's middle.
            let inner = (1.0 - ((f64::from(x) + 0.5) / ppp - edge) / feather).max(0.0);
            let share = if inside { inner } else { 1.0 - inner };
            let near = (0..3).all(|c| (now[c] - (was[c] + (all[c] - was[c]) * share)).abs() <= 2.0);
            assert!(near, "{ppp} {inside} {east}, {past}: {now:?}, {share} from {was:?} to {all:?}");
        }
    }
}

/// A FlatGeobuf layer of the square over `west` to `east`, read in place and hidden, named "Area".
fn streamed_area(m: &mut Map, west: f64, east: f64) -> u32 {
    let mut d = Dataset::new("Area", GeometryType::Polygon, vec![]);
    d.push(Some(square(west, east)), vec![]);
    let (bytes, _) = rustgis_data::io::write_bytes(&d, "fgb").unwrap();
    let source = rustgis_data::source::open_bytes("area.fgb", bytes, None).unwrap();
    let id = m.add_streamed("Area", rustgis_map::source::SourceLayer::from_path("area.fgb", None, source));
    m.layer_mut(id).unwrap().visible = false;
    id
}

/// A frame on screen reads the shapes of a mask layer read in place that is hidden, or out of its
/// scale range, for the tone or the layer they mask, and those of no other hidden layer.
#[test]
fn a_hidden_mask_layer_read_in_place_is_read_for_what_it_masks() {
    // The rows read, and which of the first photo's columns, the shapes over its western two, are
    // grey (the blank map's white, where the photo isn't drawn, too).
    let first = |tone: Option<Tone>, mask: Option<&str>, far: bool, tiles: Option<Tone>| {
        let (mut m, a, _) = photos();
        let area = streamed_area(&mut m, -40.0, -20.0);
        if far {
            let l = m.layer_mut(area).unwrap();
            (l.visible, l.max_scale) = (true, Some(1e12));
        }
        let l = m.layer_mut(a).unwrap();
        (l.tone, l.mask) = (tone, mask.map(Into::into));
        let pictures = tiles.is_none();
        if !pictures {
            let mut t = rustgis_map::tiles::TileLayer::new("t", rustgis_map::tiles::TileKind::Raster, "https://tiles.test/none");
            t.tone = tiles;
            m.tiles.push(t);
        }
        while sync_view(&mut m, &view()) {
            std::thread::sleep(std::time::Duration::from_millis(1)); // test-wait: legacy polling for streamed map reads
        }
        let read = m.layer(area).unwrap().dataset.features.len();
        let now = if pictures { drawn(&mut m) } else { vec![[0; 4]; 3] };
        (read, [0, 1, 2].map(|i| is_grey(&now[i])))
    };
    assert_eq!(first(masked(true, 0.0), None, false, None), (1, [true, true, false]));
    assert_eq!(first(masked(false, 0.0), None, false, None), (1, [false, false, true]));
    assert_eq!(first(masked(false, 0.0), None, true, None), (1, [false, false, true]));
    assert_eq!(first(None, Some("Area"), false, None), (1, [false, false, true]));
    assert_eq!(first(None, None, false, masked(true, 0.0)).0, 1);
    // One that names another layer.
    assert_eq!(first(None, Some("Other"), false, None), (0, [false; 3]));
}

/// The shapes of a mask layer read in place are read as far past the view as the tone fades out
/// from them, flat and tilted.
#[test]
fn a_mask_layer_read_in_place_is_read_as_far_as_the_tone_fades() {
    let read = |feather: f64, pitch: f64| {
        let (mut m, asked, _) = super::stream_tests::recording_stream_map(&[(0.0, 0.0)], None);
        let l = &mut m.layers[0];
        (l.name, l.visible, l.dataset.geometry_type) = ("Area".into(), false, GeometryType::Polygon);
        let a = photo(&mut m, "a", -40.0);
        m.layer_mut(a).unwrap().tone = masked(true, feather);
        let camera = Camera { pitch, ..Camera::new(Coord::new(0.0, 0.0), 1000.0) };
        let view = View { width: 400.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        assert!(render_with_backend(&mut m, &view, true, Backend::Cpu).is_some());
        asked.lock().unwrap()[0].expect("an extent")
    };
    for pitch in [0.0, 40.0] {
        let (cut, faded) = (read(0.0, pitch), read(30.0, pitch));
        // The window read is the view and some more on every side, in proportion.
        let past = lonlat_to_merc(Coord::new(faded.max_x, 0.0)).x - lonlat_to_merc(Coord::new(cut.max_x, 0.0)).x;
        let feather = 30.0 * rustgis_map::layout::PT_PER_MM * 1000.0;
        assert!(past >= 0.99 * feather, "{pitch}: {past} past {cut:?}, not {feather}");
    }
}

/// Two layers in one tone mask share its picture, and a feather whose grid is past what memory
/// allows fails the frame, as any other mask that can't be held does.
#[test]
fn a_tones_mask_is_made_once_and_within_the_memory_allowed() {
    let (mut m, a, b) = photos();
    area(&mut m, -60.0, -30.0);
    let looks = |m: &mut Map| {
        shadow::LOOKS.with(|n| n.set(0));
        render(m, &view()).unwrap();
        shadow::LOOKS.with(std::cell::Cell::get)
    };
    m.layer_mut(a).unwrap().tone = masked(false, 5.0);
    let one = looks(&mut m);
    m.layer_mut(b).unwrap().tone = masked(false, 5.0);
    assert!(one > 0);
    assert_eq!(looks(&mut m), one);
    m.layer_mut(b).unwrap().tone = masked(true, 5.0);
    assert_eq!(looks(&mut m), 2 * one, "the other side is another mask");
    struct Reset;
    impl Drop for Reset {
        fn drop(&mut self) {
            shadow::GRID_LIMIT.with(|n| n.set(None));
        }
    }
    let _reset = Reset;
    // The picture's pixels: less than the grid, which the feather widens.
    shadow::GRID_LIMIT.with(|n| n.set(Some(400 * 80)));
    assert!(render(&mut m, &view()).is_none());
    // Tilted, no band is left out of the picture in its place.
    let mut tilted = view();
    tilted.camera.pitch = 60.0;
    assert!(render(&mut m, &tilted).is_none());
    for id in [a, b] {
        m.layer_mut(id).unwrap().tone = masked(true, 0.0);
    }
    assert!(render(&mut m, &tilted).is_some());
    assert!(render(&mut m, &view()).is_some());
}

/// In a tilted view the edge fades over the same ground in every band, so no step shows where one
/// meets the next.
#[test]
fn a_tilted_views_bands_fade_over_the_same_ground() {
    let (mut m, a, _) = photos();
    // Down the middle of the first photo's red column, and of the view.
    area(&mut m, -60.0, -35.0);
    let degree = rustgis_geom::MERCATOR_R.to_radians();
    let camera = Camera { pitch: 60.0, ..Camera::new(Coord::new(-35.0 * degree, 0.0), degree / 40.0) };
    let view = View { width: 300.0, height: 400.0, pixels_per_point: 1.0, camera, sky: false };
    let [plain, grey, now] = [None, Some(GREY), masked(true, 10.0)].map(|tone| {
        m.layer_mut(a).unwrap().tone = tone;
        render(&mut m, &view).unwrap().pixmap
    });
    let feather = 10.0 * rustgis_map::layout::PT_PER_MM * camera.res;
    let (look, bands) = (camera.ground_lookup(300.0, 400.0), camera.tilt_bands(300.0, 400.0));
    let mut seen = vec![0usize; bands.len()];
    for (i, now) in now.pixels().iter().enumerate() {
        let Some((at, depth)) = look.at((i % 300) as f64 + 0.5, (i / 300) as f64 + 0.5) else { continue };
        let past = (at.x + 35.0 * degree) / feather;
        let (was, all) = (plain.pixels()[i], grey.pixels()[i]);
        // Well inside the feather, on the photo.
        if !(0.1..0.9).contains(&past) || at.y.abs() > 9.0 * degree || was.red().abs_diff(all.red()) < 30 {
            continue;
        }
        let want = f64::from(was.red()) + (f64::from(all.red()) - f64::from(was.red())) * (1.0 - past);
        // Within the pixel or so the bands are sampled apart from the view's.
        assert!((f64::from(now.red()) - want).abs() <= 12.0, "{past} of the feather at depth {depth}: {now:?}, not {want}");
        if let Some(n) = bands.iter().position(|b| (b.depth.0..b.depth.1).contains(&depth)) {
            seen[n] += 1;
        }
    }
    assert!(seen.iter().filter(|n| **n > 50).count() > 1, "{seen:?}");
}
