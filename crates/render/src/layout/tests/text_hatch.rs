//! A layout text's letters hatched with lines in its colour (#3459).

use super::*;
use rustgis_map::layout::{TextFill, TextHatch};

/// A 60 × 40 mm white page with a black 40 pt "H", filled as `fill`.
fn page(fill: TextFill) -> Layout {
    let mut l = Layout::new("Hatch", 60.0, 40.0);
    l.paper = Some(Rgba::rgb(255, 255, 255));
    let mut kind = ElementKind::text("H", 40.0, Rgba::rgb(0, 0, 0), true);
    if let ElementKind::Text { fill: f, .. } = &mut kind {
        *f = fill;
    }
    l.add("Title", (5.0, 2.0, 50.0, 36.0), kind);
    l
}

fn hatch(angle: f64, spacing: f64) -> TextFill {
    TextFill::Hatch(TextHatch { angle, spacing: Some(spacing), width: Some(0.5) })
}

/// Whether each pixel of the page at 288 dpi has ink, and the page's width.
fn inked(l: &Layout) -> (usize, Vec<bool>) {
    let pm = render(l, &mut [], 288.0, &PageInfo::default()).unwrap();
    (pm.width() as usize, pm.pixels().iter().map(|p| p.red() < 160).collect())
}

/// How often ink starts or stops going down the page's columns, and across its rows.
fn crossings(w: usize, ink: &[bool]) -> (usize, usize) {
    let h = ink.len() / w;
    let down = (0..w).map(|x| (1..h).filter(|y| ink[y * w + x] != ink[(y - 1) * w + x]).count()).sum();
    let across = (0..h).map(|y| (1..w).filter(|x| ink[y * w + x] != ink[y * w + x - 1]).count()).sum();
    (down, across)
}

/// The issue's case: a level hatch two points apart has rows of ink inside the letter with paper
/// between them, and no ink outside it.
#[test]
fn a_level_hatch_is_rows_of_ink_inside_the_letter() {
    let (w, plain) = inked(&page(TextFill::Solid));
    let (_, hatched) = inked(&page(hatch(0.0, 2.0)));
    // Down the stem's middle column: as many rows of ink as two points go into its height
    // (8 pixels at 288 dpi), each with paper after it.
    let column = |ink: &[bool], x: usize| (0..ink.len() / w).map(|y| ink[y * w + x]).collect::<Vec<_>>();
    let stem = (0..w).max_by_key(|&x| column(&plain, x).iter().filter(|i| **i).count()).unwrap();
    let (tall, down) = (column(&plain, stem), column(&hatched, stem));
    let rows = (1..down.len()).filter(|&y| down[y] && !down[y - 1]).count();
    let height = tall.iter().filter(|i| **i).count();
    assert!(height > 80 && rows.abs_diff(height / 8) <= 1, "{rows} rows in {height}");
    assert!(down.iter().filter(|i| **i).count() * 2 < height, "paper between the rows");
    // Nothing outside the letter: within a pixel of its plain ink.
    let near = |i: usize| {
        let (x, y) = (i % w, i / w);
        (y.saturating_sub(1)..=y + 1).any(|y| (x.saturating_sub(1)..=x + 1).any(|x| plain.get(y * w + x).copied().unwrap_or(false)))
    };
    assert!((0..hatched.len()).filter(|&i| hatched[i]).all(near));
}

/// The angle turns the lines: level ones cross a column of the letter many times and a row
/// seldom; turned a quarter, the other way round.
#[test]
fn a_hatchs_angle_turns_its_lines() {
    let (w, level) = inked(&page(hatch(0.0, 2.0)));
    let (_, upright) = inked(&page(hatch(90.0, 2.0)));
    let ((down, across), (up_down, up_across)) = (crossings(w, &level), crossings(w, &upright));
    assert!(down > 3 * across && up_across > 3 * up_down, "{down} {across} / {up_down} {up_across}");
}

/// A positive angle turns counter-clockwise: at 45° the lines rise to the right, at 135° they
/// fall, as SVG and a PDF draw them.
#[test]
fn a_hatchs_angle_turns_counter_clockwise() {
    let rising = |fill| {
        let (w, ink) = inked(&page(fill));
        let pairs = |dy: isize| (w..ink.len() - w).filter(|&i| ink[i] && ink[(i as isize + 1 + dy * w as isize) as usize]).count();
        (pairs(-1), pairs(1))
    };
    let ((up, down), (up_turned, down_turned)) = (rising(hatch(45.0, 2.0)), rising(hatch(135.0, 2.0)));
    assert!(up > 2 * down && down_turned > 2 * up_turned, "{up} {down} / {up_turned} {down_turned}");
}

/// Its spacing sets how many lines there are, and their width how much ink.
#[test]
fn a_hatchs_spacing_and_width_are_drawn() {
    let ink = |fill| inked(&page(fill)).1.iter().filter(|i| **i).count();
    let (close, wide) = (ink(hatch(0.0, 1.0)), ink(hatch(0.0, 4.0)));
    assert!(close as f64 > 2.5 * wide as f64, "{close} {wide}");
    let thick = ink(TextFill::Hatch(TextHatch { angle: 0.0, spacing: Some(4.0), width: Some(2.0) }));
    assert!(thick as f64 > 2.5 * wide as f64, "{thick} {wide}");
}

/// The glyph runs a recording holds, in its groups too.
fn runs_of<'a>(items: &'a [crate::vector::Item], out: &mut Vec<&'a crate::vector::GlyphRun>) {
    for i in items {
        match i {
            crate::vector::Item::Glyphs(g) => out.push(g),
            crate::vector::Item::Group(g) => runs_of(&g.items, out),
            _ => {}
        }
    }
}

/// A vector export keeps the hatch on the text's run, in its pixels and the angle in radians, its
/// glyphs unfilled; a halo's copy under it is no hatch.
#[test]
fn a_hatch_is_recorded_on_the_texts_own_run() {
    let mut l = page(TextFill::Hatch(TextHatch { angle: 45.0, spacing: Some(2.0), width: Some(0.5) }));
    l.paper = None;
    if let Some(ElementKind::Text { halo, .. }) = l.elements.first_mut().map(|e| &mut e.kind) {
        halo.on = true;
    }
    let id = l.elements[0].id;
    let env = Default::default();
    let (drawing, ..) = record_element(&l, id, &mut [], 72.0, (&PageInfo::default(), &env), &mut Vec::new(), &mut None).unwrap().unwrap();
    let (_, _, items) = drawing.finish();
    let mut found = Vec::new();
    runs_of(&items, &mut found);
    let [halo, text] = found.as_slice() else { panic!("a halo's copy and the text") };
    assert!(halo.drawn_hatch().is_none() && halo.filled());
    let h = text.drawn_hatch().unwrap();
    // Points at 72 dpi are pixels (as a point is 1.33 of the page's 96ths).
    assert!((h.spacing - 2.0).abs() < 0.01 && (h.width - 0.5).abs() < 0.01 && !text.filled(), "{h:?}");
    assert!((h.angle - std::f32::consts::FRAC_PI_4).abs() < 1e-4, "{h:?}");
}

/// An italic's lines stay at their angle on the page, not leant with its letters: upright ones
/// run straight down its leaning stems, drawn and recorded.
#[test]
fn an_italics_hatch_stays_at_its_angle() {
    let italic = |fill| {
        let mut l = page(fill);
        if let Some(ElementKind::Text { italic, .. }) = l.elements.first_mut().map(|e| &mut e.kind) {
            *italic = true;
        }
        l
    };
    let (w, plain) = inked(&italic(TextFill::Solid));
    let (_, upright) = inked(&italic(hatch(90.0, 2.0)));
    // Ink 20 pixels under a line's ink, inside the letter, is the same line: leant as the letters
    // are, it would be 4 pixels aside, half the spacing.
    let below = 20 * w;
    let inside: Vec<usize> = (0..plain.len() - below).filter(|&i| upright[i] && plain[i + below]).collect();
    let kept = inside.iter().filter(|&&i| upright[i + below]).count();
    assert!(inside.len() > 100 && kept * 10 > inside.len() * 8, "{kept} of {}", inside.len());
    // A recording keeps the run's own lean as the hatch's slant, to lean its lines back.
    let mut l = italic(hatch(90.0, 2.0));
    l.paper = None;
    let id = l.elements[0].id;
    let env = Default::default();
    let (drawing, ..) = record_element(&l, id, &mut [], 72.0, (&PageInfo::default(), &env), &mut Vec::new(), &mut None).unwrap().unwrap();
    let (_, _, items) = drawing.finish();
    let mut found = Vec::new();
    runs_of(&items, &mut found);
    let run = found.last().expect("the text's run");
    let h = run.drawn_hatch().unwrap();
    assert!(run.transform.kx != 0.0 && (h.slant - run.transform.kx).abs() < 1e-6, "{h:?} {:?}", run.transform);
}

/// Lines too close to draw leave the letters filled, never blank.
#[test]
fn a_hatch_too_close_to_draw_fills_the_letters() {
    let outlined_ink = |fill, outline| {
        let mut pm = crate::canvas::Canvas::new(80, 80).unwrap();
        crate::text::styled_outlined_at(&mut pm, "H", 8.0, 40.0, 60.0, (Rgba::rgb(0, 0, 0), fill), Default::default(), 0.0, outline);
        pm.pixmap().pixels().iter().filter(|p| p.alpha() > 128).count()
    };
    let ink = |fill| outlined_ink(fill, None);
    // A hatch that can't be drawn at all is a solid fill, under an outline too.
    let red = Some((Rgba::rgb(255, 0, 0), 2.0));
    let nothing = crate::vector::GlyphHatch { angle: 0.0, spacing: 0.0, width: 1.0, slant: 0.0 };
    let (solid_outlined, undrawn) =
        (outlined_ink(crate::text::LetterFill::Solid, red), outlined_ink(crate::text::LetterFill::Hatch(nothing), red));
    assert_eq!(undrawn, solid_outlined);
    let solid = ink(crate::text::LetterFill::Solid);
    let close = crate::vector::GlyphHatch { angle: 0.0, spacing: 1e-4, width: 1e-5, slant: 0.0 };
    let filled = ink(crate::text::LetterFill::Hatch(close));
    assert!(solid > 200 && filled * 10 > solid * 9 && filled * 10 < solid * 11, "{filled} {solid}");
}
