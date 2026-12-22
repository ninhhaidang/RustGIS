//! A raster or tile layer drawn in a tone of its own (#5200).

use super::*;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
use rustgis_map::effects::{Blend, Tone};

const GREY: Tone = Tone { saturation: -100.0, brightness: 0.0, contrast: 0.0 };

/// A colour raster of 4 x 2 pixels, 10 degrees each, from (`west`, 10): columns red, green, blue
/// and one of no colour (transparent).
fn photo(m: &mut Map, name: &str, west: f64) -> u32 {
    let columns = [[200.0, 60.0, 40.0, 255.0], [40.0, 180.0, 90.0, 255.0], [30.0, 70.0, 220.0, 255.0], [0.0; 4]];
    let bands = (0..4).map(|b| columns.iter().chain(&columns).map(|c| c[b] as f32).collect()).collect();
    let gt = GeoTransform { origin_x: west, origin_y: 10.0, pixel_width: 10.0, pixel_height: -10.0 };
    let r = Raster::new(name, 4, 2, bands, gt, Crs::LonLat, None, ColorHint::Rgb { alpha: true }, "Byte").unwrap();
    let id = m.add_raster(name, rustgis_map::RasterLayer::from_path(r, "photo.tif"));
    m.layer_mut(id).unwrap().raster.as_mut().unwrap().style.resampling = rustgis_map::raster::Resampling::Nearest;
    id
}

/// Two photos side by side, the first from 40 degrees west, the second from the middle.
fn photos() -> (Map, u32, u32) {
    let mut m = Map::new("Map");
    m.basemap = rustgis_map::Basemap::Blank;
    m.graticule = false;
    let (a, b) = (photo(&mut m, "a", -40.0), photo(&mut m, "b", 0.0));
    (m, a, b)
}

/// The view in which a degree of longitude is 5 pixels: 400 by 80, the photos across it.
fn view() -> View {
    let camera = Camera::new(Coord::new(0.0, 0.0), rustgis_geom::MERCATOR_R.to_radians() / 5.0);
    View { width: 400.0, height: 80.0, pixels_per_point: 1.0, camera, sky: false }
}

/// The colours at the middle of the eight columns, west to east.
fn columns(pm: &Pixmap) -> Vec<[u8; 4]> {
    (0..8).map(|i| pm.pixel(25 + i * 50, 30).map(|p| [p.red(), p.green(), p.blue(), p.alpha()]).unwrap()).collect()
}

fn drawn(m: &mut Map) -> Vec<[u8; 4]> {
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
        m.layer_mut(a).unwrap().tone = none;
        assert!(render(&mut m, &view()).unwrap().pixmap.data() == plain.data(), "{none:?}");
    }
    // One out of range (edited by hand) is held to it, and junk is 0.
    m.layer_mut(a).unwrap().tone = Some(Tone { saturation: -900.0, brightness: f64::NAN, contrast: 0.0 });
    assert_eq!(drawn(&mut m), toned);
}

/// The numbers are `map.effects`' own: a map of one layer toned is the view adjusted alike.
#[test]
fn a_tone_is_the_views_postprocessing_for_one_layer() {
    let (mut m, a, b) = photos();
    let t = Tone { saturation: -40.0, brightness: 15.0, contrast: 30.0 };
    for id in [a, b] {
        m.layer_mut(id).unwrap().tone = Some(t);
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
    let tone = post::Adjust::of(Some(Tone { saturation: -60.0, brightness: 20.0, contrast: -10.0 })).unwrap();
    let mut whole = pm.clone();
    tone.pixels(&mut whole);
    let row = Pixmap::new(400, 1).unwrap();
    for (y, line) in pm.data().as_chunks::<1600>().0.iter().enumerate() {
        let mut one = row.clone();
        one.data_mut().copy_from_slice(line.as_slice());
        tone.pixels(&mut one);
        assert!(one.data() == &whole.data()[y * 1600..(y + 1) * 1600], "row {y}");
    }
}
