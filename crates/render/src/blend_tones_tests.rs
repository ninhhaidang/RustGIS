//! Layers blended with Soft Light, Hard Light, Color and Luminosity (#3998), against the formulas
//! of the W3C's Compositing and Blending, which PDF and SVG share.

use super::layer_tone_tests::{area, drawn, photos, view};
use super::*;
use rustgis_map::Renderer;
use rustgis_map::effects::Blend;

const TONES: [Blend; 4] = [Blend::SoftLight, Blend::HardLight, Blend::Color, Blend::Luminosity];

type Rgb = [f32; 3];

/// The first photo, and over its western two columns a polygon layer of `fill`, blended.
fn photo_under([r, g, b]: [u8; 3], blend: Blend) -> Map {
    let (mut m, ..) = photos();
    let id = area(&mut m, -40.0, -20.0);
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(Symbol { fill: Rgba::rgb(r, g, b), stroke: Rgba::TRANSPARENT, ..l.symbol(0) });
    (l.visible, l.blend) = (true, blend);
    m
}

fn brightness([r, g, b]: Rgb) -> f32 {
    0.3 * r + 0.59 * g + 0.11 * b
}

/// `c` moved to the brightness `to`, its colours held within 0 to 1 about it.
fn with_brightness(c: Rgb, to: f32) -> Rgb {
    let moved = c.map(|v| v + to - brightness(c));
    let (low, high) = (moved[0].min(moved[1]).min(moved[2]), moved[0].max(moved[1]).max(moved[2]));
    moved.map(|v| {
        let v = if low < 0.0 { to + (v - to) * to / (to - low) } else { v };
        if high > 1.0 { to + (v - to) * (1.0 - to) / (high - to) } else { v }
    })
}

fn soft(under: f32, over: f32) -> f32 {
    if over <= 0.5 {
        return under - (1.0 - 2.0 * over) * under * (1.0 - under);
    }
    let lit = if under <= 0.25 { ((16.0 * under - 12.0) * under + 4.0) * under } else { under.sqrt() };
    under + (2.0 * over - 1.0) * (lit - under)
}

fn hard(under: f32, over: f32) -> f32 {
    if over <= 0.5 { 2.0 * under * over } else { 1.0 - 2.0 * (1.0 - under) * (1.0 - over) }
}

fn blended(blend: Blend, under: Rgb, over: Rgb) -> Rgb {
    match blend {
        Blend::SoftLight => [0, 1, 2].map(|c| soft(under[c], over[c])),
        Blend::HardLight => [0, 1, 2].map(|c| hard(under[c], over[c])),
        Blend::Color => with_brightness(over, brightness(under)),
        Blend::Luminosity => with_brightness(under, brightness(over)),
        other => panic!("{other:?}"),
    }
}

/// Each gives the colours of its formula over each colour beneath, those that leave the range at its
/// dark and its light end among them, and leaves the rest as it was.
#[test]
fn each_mode_gives_the_colours_of_its_formula() {
    let under = drawn(&mut photos().0);
    let unit = |c: &[u8]| [0, 1, 2].map(|i| f32::from(c[i]) / 255.0);
    for blend in TONES {
        for fill in [[90, 100, 60], [230, 210, 160], [255, 220, 0], [70, 70, 70], [200, 200, 200]] {
            let seen = drawn(&mut photo_under(fill, blend));
            for i in 0..2 {
                let want = blended(blend, unit(&under[i]), unit(&fill)).map(|v| v * 255.0);
                assert!(
                    (0..3).all(|c| (f32::from(seen[i][c]) - want[c]).abs() <= 3.0) && seen[i][3] == 255,
                    "{blend:?} {fill:?} {i}: {:?}, not {want:?}",
                    seen[i]
                );
            }
            assert_eq!(seen[2..], under[2..], "{blend:?}");
        }
    }
}

/// What a relief over imagery is for: in Soft Light its mid grey, the flat ground, leaves the image
/// as it is, its shadow darkens it and its lit slope lightens it.
#[test]
fn a_grey_relief_in_soft_light_shades_an_image_both_ways() {
    let under = drawn(&mut photos().0);
    let sum = |c: [u8; 4]| c[..3].iter().map(|v| i32::from(*v)).sum::<i32>();
    let [shadow, flat, lit] = [60, 128, 210].map(|v| drawn(&mut photo_under([v; 3], Blend::SoftLight)));
    for i in 0..2 {
        assert!((0..3).all(|c| flat[i][c].abs_diff(under[i][c]) <= 1), "{:?} over {:?}", flat[i], under[i]);
    }
    // (The first column is a pure red, whose channels are at the ends of the range and stay there.)
    let i = 1;
    assert!(sum(shadow[i]) + 30 < sum(under[i]) && sum(under[i]) + 30 < sum(lit[i]), "{:?} {:?} {:?}", shadow[i], under[i], lit[i]);
}

/// A see-through layer goes its share of the way to the blend's colours.
#[test]
fn a_see_through_layer_blends_by_its_share() {
    let under = drawn(&mut photos().0);
    for blend in TONES {
        let whole = drawn(&mut photo_under([70, 70, 70], blend));
        let mut m = photo_under([70, 70, 70], blend);
        m.layers.iter_mut().filter(|l| l.blend == blend).for_each(|l| l.transparency = 50.0);
        for (i, seen) in drawn(&mut m).iter().enumerate().take(2) {
            let half = |c: usize| u8::midpoint(under[i][c], whole[i][c]);
            assert!((0..3).all(|c| seen[c].abs_diff(half(c)) <= 2), "{blend:?} {i}: {seen:?}, from {:?} to {:?}", under[i], whole[i]);
        }
    }
}

/// A PDF names each mode as its format does, and so has it.
#[test]
fn a_pdf_names_each_mode() {
    for (blend, name) in TONES.into_iter().zip(["SoftLight", "HardLight", "Color", "Luminosity"]) {
        let page = || pdf::Page::drawing(render_drawing(&mut photo_under([90, 100, 60], blend), &view()).unwrap(), 100.0, 20.0);
        let file = pdf::write(&[page()], "Relief");
        assert!(String::from_utf8_lossy(&file).contains(&format!("/BM /{name}")), "{blend:?}");
    }
}
