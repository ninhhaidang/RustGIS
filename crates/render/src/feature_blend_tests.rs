//! A layer whose features blend with each other (#2521): each is drawn as one picture over those
//! before it, on the layer's own, on every canvas.

use super::layer_tone_tests::{area, columns, drawn, photos, view};
use super::*;
use rustgis_data::Dataset;
use rustgis_data::loss::LossCode;
use rustgis_map::Renderer;
use rustgis_map::effects::{Aggregation, Blend, Displacement, DropShadow, Extrusion};

const FILL: [u8; 3] = [90, 100, 60];

fn square(west: f64, east: f64) -> Geometry {
    let ring = [(west, -20.0), (east, -20.0), (east, 20.0), (west, 20.0), (west, -20.0)];
    Geometry::Polygon(vec![vec![ring.map(|(x, y)| Coord::new(x, y)).to_vec()]])
}

fn plain(l: &mut rustgis_map::Layer) {
    let [r, g, b] = FILL;
    l.renderer = Renderer::Single(Symbol { fill: Rgba::rgb(r, g, b), stroke: Rgba::TRANSPARENT, ..l.symbol(0) });
}

/// The photos, and over their first five columns a layer of two polygons of [`FILL`] that overlap
/// in the third, blended with each other.
fn photos_and_pair(features: Blend) -> (Map, u32) {
    let (mut m, ..) = photos();
    let mut d = Dataset::new("Lights", GeometryType::Polygon, vec![]);
    d.push(Some(square(-40.0, -10.0)), vec![]);
    d.push(Some(square(-20.0, 10.0)), vec![]);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    plain(l);
    l.feature_blend = features;
    (m, id)
}

/// Where two features overlap they show what two layers so blended do; elsewhere, and beneath, the
/// layer covers the map as in Normal.
#[test]
fn features_blend_with_each_other_and_not_with_the_map() {
    let normal = drawn(&mut photos_and_pair(Blend::Normal).0);
    for blend in Blend::ALL {
        let mut layers = photos_and_pair(Blend::Normal).0;
        let over = area(&mut layers, -20.0, -10.0);
        let l = layers.layer_mut(over).unwrap();
        plain(l);
        (l.visible, l.blend) = (true, blend);
        let mut want = normal.clone();
        want[2] = drawn(&mut layers)[2];
        assert_eq!(drawn(&mut photos_and_pair(blend).0), want, "{blend:?}");
    }
    let (mut m, id) = photos_and_pair(Blend::Add);
    assert_eq!(drawn(&mut m)[2], [180, 200, 120, 255]);
    // The layer's own blend and opacity then take that picture.
    m.layer_mut(id).unwrap().blend = Blend::Add;
    let under = drawn(&mut photos().0);
    let lit = drawn(&mut m);
    for (i, over) in [(0, FILL), (2, [180, 200, 120])] {
        let sum = [0, 1, 2].map(|c| under[i][c].saturating_add(over[c]));
        assert_eq!(lit[i][..3], sum, "column {i} over {:?}", under[i]);
    }
}

/// A feature is one picture: its outline covers its own fill, stacked fills and strokes each
/// other, and only another feature's adds to them.
#[test]
fn a_features_own_parts_cover_one_another() {
    let (mut m, id) = photos_and_pair(Blend::Add);
    // An outline that reaches the middle of a column from its side, 25 px off, half inside.
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(Symbol { stroke: Rgba::rgb(20, 30, 40), stroke_width: 60.0, ..l.symbol(0) });
    let seen = drawn(&mut m);
    assert_eq!(seen[0], [20, 30, 40, 255], "the outline alone");
    assert_eq!(seen[2], [40, 60, 80, 255], "the two outlines");
    let l = m.layer_mut(id).unwrap();
    plain(l);
    let hatch = rustgis_map::fills::FillLayer { color: Some(Rgba::rgb(10, 20, 30)), ..Default::default() };
    l.fill_layers = vec![rustgis_map::fills::FillLayer { color: Some(Rgba::rgb(200, 0, 0)), ..hatch }, hatch];
    for levels in [false, true] {
        m.layer_mut(id).unwrap().stroke_levels = levels;
        let seen = drawn(&mut m);
        // In levels each feature's part at each level blends on its own: the lower fills of both go
        // down first, then the upper ones on them.
        let want = if levels { [[210, 20, 30, 255], [255, 40, 60, 255]] } else { [[10, 20, 30, 255], [20, 40, 60, 255]] };
        assert_eq!([seen[0], seen[2]], want, "levels {levels}");
    }
}

/// Points whose markers overlap add up, their sprites and turned markers alike, also in a tilted
/// view and displaced around their middle.
#[test]
fn overlapping_markers_add_up() {
    let mut d = Dataset::new("Lights", GeometryType::Point, vec![]);
    for x in [0.0, 0.2, 0.4] {
        d.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
    }
    let mut m = Map::new("Map");
    (m.basemap, m.graticule) = (rustgis_map::Basemap::Blank, false);
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(Symbol { fill: Rgba::rgb(40, 50, 60), stroke: Rgba::TRANSPARENT, size: 24.0, ..l.symbol(0) });
    let mut tilted = view();
    tilted.camera.pitch = 40.0;
    let middle = |m: &mut Map, v: &View| {
        let p = render(m, v).unwrap().pixmap.pixel(201, 40).unwrap();
        [p.red(), p.green(), p.blue()]
    };
    for v in [view(), tilted] {
        m.layer_mut(id).unwrap().feature_blend = Blend::Normal;
        assert_eq!(middle(&mut m, &v), [40, 50, 60]);
        m.layer_mut(id).unwrap().feature_blend = Blend::Add;
        assert_eq!(middle(&mut m, &v), [120, 150, 180], "pitch {}", v.camera.pitch);
    }
    // Two groups drawn displaced, near enough for their points' symbols to overlap.
    let mut d = Dataset::new("Groups", GeometryType::Point, vec![]);
    for x in [0.0, 0.2, 3.0, 3.2] {
        d.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![]);
    }
    let renderer = m.layer_mut(id).unwrap().renderer.clone();
    m.layers.clear();
    let id = m.add_dataset(d);
    let l = m.layer_mut(id).unwrap();
    (l.renderer, l.feature_blend) = (renderer, Blend::Add);
    let marks = Displacement { distance: 5.0, centre: None, ring: None, ..Displacement::default() };
    l.aggregation = Some(Aggregation { displacement: Some(marks), ..Aggregation::bins(true, 24.0) });
    let bright = |m: &mut Map| render(m, &view()).unwrap().pixmap.pixels().iter().filter(|p| p.red() == 80 && p.green() == 100).count();
    let lit = bright(&mut m);
    m.layer_mut(id).unwrap().feature_blend = Blend::Normal;
    assert!(lit > 0 && bright(&mut m) == 0, "displaced symbols that touch: {lit}");
}

/// A recording (a PDF's or SVG's page) blends the features as the pixels do, over the layer's drop
/// shadow without blending with it; a PDF has each in a group of its own, inside the layer's.
#[test]
fn a_recording_blends_the_features_too() {
    for shadow in [None, Some(DropShadow { dx: 0.0, dy: 0.0, blur: 0.0, opacity: 1.0, ..Default::default() })] {
        for blend in [Blend::Add, Blend::Multiply] {
            let (mut m, id) = photos_and_pair(blend);
            m.layer_mut(id).unwrap().shadow = shadow;
            let want = drawn(&mut m);
            let mut recorded = render_complete_recorded(&mut m, &view(), &mut None).unwrap().recorded.expect("a recording");
            let pm = recorded.with_replayed(shadow::Pad::default(), Pixmap::clone).unwrap();
            assert_eq!(columns(&pm)[..5], want[..5], "{blend:?}, shadow {}", shadow.is_some());
        }
    }
    let written = |blend| {
        let drawing = render_drawing(&mut photos_and_pair(blend).0, &view()).unwrap();
        let (file, said) = shadows_said(|| pdf::write(&[pdf::Page::drawing(drawing, 100.0, 20.0)], "Lights"));
        let text = String::from_utf8_lossy(&file);
        let groups = ["/S /Transparency", "/BBox [-1000000 "].map(|t| text.matches(t).count());
        (groups, said.notices.into_iter().filter_map(|n| n.loss).collect::<Vec<_>>())
    };
    let ([groups, unbounded], _) = written(Blend::Normal);
    // The layer's and the two features', each of these no larger than its feature.
    assert_eq!(written(Blend::Multiply), ([groups + 3, unbounded + 1], vec![]));
    assert_eq!(written(Blend::Add), ([groups + 3, unbounded + 1], vec![LossCode::ApproximatedPdfBlend]));
}

/// With GPU Rendering on, the layer is a picture among the others' meshes; extruded, its features
/// aren't blended, which is said.
#[test]
fn a_layer_of_blended_features_is_drawn_by_the_cpu_or_says_it_is_not_blended() {
    let (mut m, id) = photos_and_pair(Blend::Add);
    m.layers.retain(|l| l.id == id);
    let kinds = |m: &mut Map| match render_backend(m, &view(), Backend::Gpu) {
        Some(RenderOutput::Gpu(scene)) => scene.cmds.iter().map(|c| matches!(c, gpu_scene::DrawCmd::Image { .. })).collect::<Vec<_>>(),
        _ => panic!("a GPU scene"),
    };
    assert_eq!(kinds(&mut m), [true]);
    m.layers[0].feature_blend = Blend::Normal;
    assert!(!kinds(&mut m).contains(&true));
    m.layers[0].extrusion = Some(Extrusion { height: 400_000.0, ..Default::default() });
    let mut tilted = view();
    tilted.camera.pitch = 40.0;
    for v in [view(), tilted] {
        let mut said = |blend| {
            m.layers[0].feature_blend = blend;
            let (_, said) = shadows_said(|| render(&mut m, &v).unwrap());
            said.notices.into_iter().filter(|n| n.loss == Some(LossCode::DroppedEffect)).map(|n| n.text).collect::<Vec<_>>()
        };
        assert!(said(Blend::Normal).is_empty());
        assert_eq!(said(Blend::Add), ["Lights: its extruded features cover one another, without its feature blend"]);
    }
}
