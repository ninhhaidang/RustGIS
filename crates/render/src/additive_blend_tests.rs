//! A layer blended additively (#2521): its colours and those beneath it summed, on every canvas.

use super::layer_tone_tests::{area, columns, drawn, photo, photos, view};
use super::*;
use rustgis_data::loss::LossCode;
use rustgis_map::Renderer;
use rustgis_map::effects::Blend;

const FILL: [u8; 3] = [90, 100, 60];

/// The first photo, and over its western two columns a polygon layer of [`FILL`], blended.
fn photo_and_polygon(blend: Blend) -> (Map, u32) {
    let (mut m, ..) = photos();
    let id = area(&mut m, -40.0, -20.0);
    let l = m.layer_mut(id).unwrap();
    let [r, g, b] = FILL;
    l.renderer = Renderer::Single(Symbol { fill: Rgba::rgb(r, g, b), stroke: Rgba::TRANSPARENT, ..l.symbol(0) });
    (l.visible, l.blend) = (true, blend);
    (m, id)
}

fn sum(under: [u8; 4], over: [u8; 3], opacity: f32) -> [f32; 3] {
    [0, 1, 2].map(|c| (f32::from(under[c]) + f32::from(over[c]) * opacity).min(255.0))
}

fn near(got: [u8; 4], want: [f32; 3]) -> bool {
    (0..3).all(|c| (f32::from(got[c]) - want[c]).abs() <= 2.0) && got[3] == 255
}

/// A feature layer and a raster add their colours, by their opacity, to what is beneath, up to
/// white; where they have none, what is beneath stays as it is.
#[test]
fn an_additive_layer_adds_its_colours_to_those_beneath() {
    let under = drawn(&mut photos().0);
    let (mut m, id) = photo_and_polygon(Blend::Add);
    let lit = drawn(&mut m);
    for i in 0..2 {
        assert!(near(lit[i], sum(under[i], FILL, 1.0)), "column {i}: {:?} over {:?}", lit[i], under[i]);
    }
    assert_eq!(lit[0][0], 255, "200 and 90: held to white, not wrapped");
    assert_eq!(lit[2..], under[2..]);
    m.layer_mut(id).unwrap().transparency = 50.0;
    let half = drawn(&mut m)[1];
    assert!(near(half, sum(under[1], FILL, 0.5)), "{half:?}");
    // A raster over another: twice the photo's colours.
    let (mut m, ..) = photos();
    let over = photo(&mut m, "over", -40.0);
    m.layer_mut(over).unwrap().blend = Blend::Add;
    let twice = drawn(&mut m);
    for i in 0..3 {
        let own = [under[i][0], under[i][1], under[i][2]];
        assert!(near(twice[i], sum(under[i], own, 1.0)), "column {i}: {:?}", twice[i]);
    }
    assert_eq!(twice[3], under[3], "a transparent pixel adds nothing");
}

/// With GPU Rendering on, a blended layer over a vector layer, which the GPU would draw itself, is
/// blended as without it, and so is one over the paper; one that isn't shown keeps the GPU.
#[test]
fn a_blended_layer_is_blended_with_gpu_rendering_too() {
    let mut m = photos().0;
    m.layers.clear();
    let fill = |m: &mut Map, west, east, [r, g, b]: [u8; 3]| {
        let id = area(m, west, east);
        let l = m.layer_mut(id).unwrap();
        l.renderer = Renderer::Single(Symbol { fill: Rgba::rgb(r, g, b), stroke: Rgba::TRANSPARENT, ..l.symbol(0) });
        l.visible = true;
        id
    };
    fill(&mut m, -40.0, -20.0, [40, 80, 120]);
    let over = fill(&mut m, -30.0, -10.0, FILL);
    for blend in Blend::ALL {
        m.layer_mut(over).unwrap().blend = blend;
        let want = drawn(&mut m);
        for backend in [Backend::Gpu, Backend::GpuLive] {
            match render_backend(&mut m, &view(), backend) {
                Some(RenderOutput::Cpu(r)) => assert_eq!((blend != Blend::Normal, columns(&r.pixmap)), (true, want.clone()), "{blend:?}"),
                Some(RenderOutput::Gpu(_)) => assert_eq!(blend, Blend::Normal),
                None => panic!("{blend:?}"),
            }
        }
    }
    m.layer_mut(over).unwrap().blend = Blend::Add;
    let lit = drawn(&mut m);
    assert!(near(lit[1], [130.0, 180.0, 180.0]), "{lit:?}");
    assert_eq!(lit[2], [255; 4], "white paper stays white");
    m.layer_mut(over).unwrap().visible = false;
    assert!(matches!(render_backend(&mut m, &view(), Backend::Gpu), Some(RenderOutput::Gpu(_))), "a hidden one blends nothing");
    // One in range only far from a tilted view's middle, or in a group that is, is blended there.
    let mut tilted = view();
    tilted.camera.pitch = 60.0;
    let middle = drawn_scales(&m, &tilted)[0];
    let l = m.layer_mut(over).unwrap();
    (l.visible, l.max_scale) = (true, Some(middle * 1.01));
    assert!(!l.in_scale_range(middle) && !blends(&m, &view()) && blends(&m, &tilted));
    m.layer_mut(over).unwrap().max_scale = Some(middle * 1e6);
    assert!(!blends(&m, &tilted), "in range nowhere");
    m.layer_mut(over).unwrap().visible = false;
    let mut t = rustgis_map::TileLayer::new("tiles", rustgis_map::TileKind::Raster, "https://example.invalid/{z}/{x}/{y}.png");
    t.blend = Blend::Add;
    m.tiles.push(t);
    assert!(matches!(render_backend(&mut m, &view(), Backend::GpuLive), Some(RenderOutput::Cpu(_))), "a tile layer's");
}

/// A recording (a PDF's or SVG's page) of a layer kept as vectors, of a masked one, which it keeps
/// as a picture, and of a raster, adds as the pixels do.
#[test]
fn a_recording_adds_too() {
    let raster = || {
        let (mut m, ..) = photos();
        let over = photo(&mut m, "over", -40.0);
        m.layer_mut(over).unwrap().blend = Blend::Add;
        m
    };
    let masked = || {
        let (mut m, id) = photo_and_polygon(Blend::Add);
        let mask = area(&mut m, -60.0, -30.0);
        m.layer_mut(mask).unwrap().name = "Mask".into();
        m.layer_mut(id).unwrap().mask = Some("Mask".into());
        m
    };
    for (what, mut m) in [("vector", photo_and_polygon(Blend::Add).0), ("masked", masked()), ("raster", raster())] {
        let want = drawn(&mut m);
        let mut recorded = render_complete_recorded(&mut m, &view(), &mut None).unwrap().recorded.expect("a recording");
        let pm = recorded.with_replayed(shadow::Pad::default(), Pixmap::clone).unwrap();
        assert_eq!(columns(&pm)[..3], want[..3], "{what}");
        m.layers.iter_mut().for_each(|l| l.blend = Blend::Normal);
        assert_ne!(drawn(&mut m)[..3], want[..3], "{what}: not as in Normal");
    }
}

/// Polygons stood up in a tilted view blend too: added to white paper they leave it white.
#[test]
fn extruded_polygons_in_a_tilted_view_add_too() {
    let (mut m, id) = photo_and_polygon(Blend::Normal);
    m.layers.retain(|l| l.id == id);
    m.layers[0].extrusion = Some(rustgis_map::effects::Extrusion { height: 400_000.0, ..Default::default() });
    let mut tilted = view();
    tilted.camera.pitch = 40.0;
    let mut seen = |blend, visible| {
        (m.layers[0].blend, m.layers[0].visible) = (blend, visible);
        render(&mut m, &tilted).unwrap().pixmap
    };
    let (paper, plain, lit) = (seen(Blend::Normal, false), seen(Blend::Normal, true), seen(Blend::Add, true));
    assert!(paper.data() != plain.data() && paper.data() == lit.data());
}

/// A PDF says which layers it blends with Screen instead, once however many pages draw them; one
/// without an additive layer says nothing, and a layer of any other blend is written as it is.
#[test]
fn a_pdf_says_which_additive_layers_it_screens() {
    let page = |blend| {
        let (mut m, id) = photo_and_polygon(blend);
        m.layer_mut(id).unwrap().name = "Lights".into();
        pdf::Page::drawing(render_drawing(&mut m, &view()).unwrap(), 100.0, 20.0)
    };
    let written = |pages: &[pdf::Page]| {
        let (file, said) = shadows_said(|| pdf::write(pages, "Lights"));
        let states = String::from_utf8_lossy(&file);
        (states.contains("/BM /Screen"), said.notices.into_iter().map(|n| (n.loss, n.text)).collect::<Vec<_>>())
    };
    let want = "'Lights': a PDF has no additive blend mode, so what is blended so is drawn with Screen, which can be darker";
    let lit = [page(Blend::Add), page(Blend::Add)];
    assert_eq!(written(&lit), (true, vec![(Some(LossCode::ApproximatedPdfBlend), want.to_string())]));
    assert_eq!(written(&[page(Blend::Screen)]), (true, vec![]));
    assert_eq!(written(&[page(Blend::Multiply)]), (false, vec![]));
    // A named layer with no id of its own (a layout element) is named, inside another too.
    let mut drawing = render_drawing(&mut photo_and_polygon(Blend::Normal).0, &view()).unwrap();
    drawing.begin_layer("Map", Some(1));
    drawing.begin_layer("Frame", None);
    drawing.place(render_drawing(&mut photo_and_polygon(Blend::Normal).0, &view()).unwrap(), Transform::identity(), 1.0, Blend::Add, None);
    let (_, said) = written(&[pdf::Page::drawing(drawing, 100.0, 20.0)]);
    assert!(said.len() == 1 && said[0].1.starts_with("'Frame': "), "{said:?}");
}
