//! A justified layout text (#5198): each line its wrap breaks off a paragraph spread to its box's
//! width by widening its spaces, the rest at the left.

use super::*;

/// Wraps over several lines at 12 pt in a box 40 mm wide.
const PARAGRAPH: &str = "Rivers carry water from the hills to the sea, and towns grew up along their banks.";

/// The dots per inch the pages are drawn at: 0.1 mm is more than two pixels.
const DPI: f64 = 600.0;

/// A white page with `text` at 12 pt in (10, 10, 40, 60) mm, wrapped, justified or not, `f`
/// changing the rest.
fn page(text: &str, justify: bool, f: impl FnOnce(&mut ElementKind)) -> Layout {
    let mut l = Layout::new("L", 100.0, 100.0);
    l.paper = Some(Rgba::rgb(255, 255, 255));
    let mut kind = ElementKind::text(text, 12.0, Rgba::rgb(0, 0, 0), false);
    if let ElementKind::Text { wrap, justify: j, .. } = &mut kind {
        (*wrap, *j) = (true, justify);
    }
    f(&mut kind);
    l.add("Note", (10.0, 10.0, 40.0, 60.0), kind);
    l
}

/// Each line's ink, top to bottom: its leftmost and rightmost dark pixels' edges in mm from the
/// page's left, in the band a line of a 12 pt text at the top of a box 10 mm down the page is
/// drawn in (its centre 0.6 of the size below the box's top, 1.25 of it apart), while one has ink.
fn lines(pm: &Pixmap) -> Vec<(f64, f64)> {
    let px = 12.0 * 1.33 * DPI / 96.0;
    let first = 10.0 / 25.4 * DPI + 0.6 * px;
    ink_bands(pm, first, 1.25 * px, 0.6 * px)
}

/// Centre the bands on the actual font's ink. On Windows a descender can cross the nominal
/// line band, where counting it in the next band looks like an extra rendered line.
fn paragraph_ink(pm: &Pixmap) -> Vec<(f64, f64)> {
    let px = (12.0 * 1.33 * DPI / 96.0) as f32;
    let style = text_style(false, false, Default::default(), None, TextAlign::Left, 0.0);
    let bounds = text::styled_bounds(PARAGRAPH, px, style.face, 0.0).unwrap();
    let pitch = f64::from(1.25 * px);
    assert!(f64::from(bounds.height()) < pitch, "paragraph ink fits in one line band: {bounds:?}");
    let first = 10.0 / 25.4 * DPI + f64::from(0.6 * px + (bounds.top() + bounds.bottom()) / 2.0);
    ink_bands(pm, first, pitch, pitch / 2.0)
}

fn ink_bands(pm: &Pixmap, first: f64, pitch: f64, half_height: f64) -> Vec<(f64, f64)> {
    let mm = |x: u32| f64::from(x) * 25.4 / DPI;
    let mut out = Vec::new();
    for i in 0.. {
        let centre = first + pitch * f64::from(i);
        let rows = (centre - half_height).max(0.0) as u32..((centre + half_height) as u32).min(pm.height());
        let dark: Vec<u32> = rows.flat_map(|y| (0..pm.width()).filter(move |&x| rgb(pm, x, y).0 < 128)).collect();
        match (dark.iter().min(), dark.iter().max()) {
            (Some(&l), Some(&r)) => out.push((mm(l), mm(r + 1))),
            _ => break,
        }
    }
    out
}

fn drawn(l: &Layout) -> Pixmap {
    render(l, &mut [], DPI, &PageInfo::default()).unwrap()
}

/// The box's right edge, mm from the page's left.
const RIGHT: f64 = 50.0;

#[test]
fn a_justified_paragraph_ends_its_wrapped_lines_on_the_right_edge() {
    let wrapped = paragraph_lines();
    assert!(wrapped.len() >= 3, "the paragraph wraps to at least three lines: {wrapped:?}");
    let ink = paragraph_ink(&drawn(&page(PARAGRAPH, true, |_| {})));
    assert_eq!(ink.len(), wrapped.len(), "{ink:?}");
    for (i, (left, right)) in ink.iter().enumerate() {
        assert!((left - 10.0).abs() < 0.5, "line {} starts at the left: {left} mm", i + 1);
        if i + 1 < ink.len() {
            assert!((right - RIGHT).abs() <= 0.1, "line {} ends on the edge: {right} mm", i + 1);
        } else {
            assert!(*right < RIGHT - 1.0, "the last line stays at the left: {right} mm");
        }
    }
}

/// Without justify the lines are ragged, drawn as a text whose lines each end in a line break is
/// drawn justified: no line of either is spread.
#[test]
fn a_text_without_justify_draws_as_before() {
    let plain = drawn(&page(PARAGRAPH, false, |_| {}));
    let ink = paragraph_ink(&plain);
    let style = text_style(false, false, Default::default(), None, TextAlign::Left, 0.0).justified(true);
    let (broken, spread) = drawn_lines(PARAGRAPH.into(), TextCase::None, true, 40.0, 12.0, style);
    let n = spread.len();
    assert!(n >= 3, "the paragraph wraps to at least three lines: {broken:?}");
    assert_eq!(ink.len(), n, "{ink:?}");
    assert!(ink.iter().take(n - 1).any(|(_, right)| *right < RIGHT - 0.5), "ragged: {ink:?}");
    assert!(spread[..n - 1].iter().all(|&on| on), "every continuation line is spread: {spread:?}");
    assert!(!spread[n - 1], "the last line is not spread: {spread:?}");
    let hard = drawn(&page(&broken, true, |_| {}));
    assert!(plain.data() == hard.data(), "lines that end in a line break stay at the left");
    // A paragraph each: the line before a break isn't spread, the wrapped one before it is.
    let (_, spread) = drawn_lines(format!("{PARAGRAPH}\nEnd."), TextCase::None, true, 40.0, 12.0, style);
    assert_eq!(spread.len(), n + 1, "{spread:?}");
    assert!(spread[..n - 1].iter().all(|&on| on), "every continuation line is spread: {spread:?}");
    assert!(spread[n - 1..].iter().all(|&on| !on), "the paragraph ends stay at the left: {spread:?}");
    // Not wrapped or not justified, nothing is spread.
    assert!(drawn_lines(PARAGRAPH.into(), TextCase::None, false, 40.0, 12.0, style).1.is_empty());
    assert!(drawn_lines(PARAGRAPH.into(), TextCase::None, true, 40.0, 12.0, style.justified(false)).1.is_empty());
}

/// A justified line is aligned left whatever the text's alignment: a centred one justified draws
/// as a left-aligned one does.
#[test]
fn justify_draws_its_lines_from_the_left_whatever_the_alignment() {
    let left = drawn(&page(PARAGRAPH, true, |_| {}));
    let centre = drawn(&page(PARAGRAPH, true, |k| {
        if let ElementKind::Text { align, .. } = k {
            *align = TextAlign::Center;
        }
    }));
    assert!(left.data() == centre.data());
}

/// A line without a space between two words (a word broken across lines, a line of spaces) isn't
/// spread, nor one without room to spread into; a measure not a number spreads nothing.
#[test]
fn a_line_without_a_space_or_room_stays_as_it_is() {
    let face = text::Face::default();
    for line in ["", " ", "   ", "Pneumonoultramicroscopic", " lead", "trail  "] {
        assert!(spread_pieces(line, 400.0, 40.0, face, 0.0).is_none(), "{line:?}");
    }
    for width in [0.0, -10.0, f32::NAN, f32::INFINITY, f32::NEG_INFINITY, 10.0] {
        assert!(spread_pieces("two words", width, 40.0, face, 0.0).is_none(), "{width}");
    }
    // Room past any page spreads, finite.
    let far = spread_pieces("two words", 1e20, 40.0, face, 0.0).unwrap();
    assert!(far.iter().all(|(_, pen)| pen.is_finite()) && far[1].1 > 1e19);
    // Each space widened alike; the pieces keep the line's text, spaces included.
    let pieces = spread_pieces("a  b c", 400.0, 40.0, face, 0.0).unwrap();
    assert_eq!(pieces.iter().map(|p| p.0).collect::<String>(), "a  b c");
    let (a, b, c) = (pieces[0].1, pieces[2].1, pieces[3].1);
    assert_eq!(a, 0.0);
    let gap = |from: f32, to: f32| to - from;
    let space = text::styled_advance(" ", 40.0, face, 0.0);
    let (ab, bc) = (gap(a, b) - text::styled_advance("a", 40.0, face, 0.0), gap(b, c) - text::styled_advance("b", 40.0, face, 0.0));
    assert!((ab - 2.0 * bc).abs() < 0.01 && bc > space, "two spaces, twice the room: {ab} {bc}");
    // A word wider than its box is broken into lines without a space: drawn at the left.
    let long = "Pneumonoultramicroscopicsilicovolcanoconiosis";
    let ink = lines(&drawn(&page(long, true, |_| {})));
    assert!(ink.len() > 1 && ink.iter().all(|(left, _)| (left - 10.0).abs() < 0.5), "{ink:?}");
    // Thousands of words: only the lines a text draws are measured, without a panic.
    let many = "word ".repeat(20_000);
    let style = text_style(false, false, Default::default(), None, TextAlign::Left, 0.0).justified(true);
    let (s, spread) = drawn_lines(many, TextCase::None, true, 40.0, 12.0, style);
    assert_eq!(s.lines().count(), spread.len());
    assert!(spread.len() <= MAX_TEXT_LINES + 1);
    drawn(&page(&"word ".repeat(20_000), true, |_| {}));
}

/// Letter spacing and upper case are drawn into the spread: their lines still end on the edge.
#[test]
fn a_spaced_upper_case_text_justifies_alike() {
    let ink = lines(&drawn(&page(PARAGRAPH, true, |k| {
        if let ElementKind::Text { letter_spacing, case, .. } = k {
            (*letter_spacing, *case) = (2.0, TextCase::Upper);
        }
    })));
    let unspaced_lines = paragraph_lines().len();
    assert!(ink.len() > unspaced_lines, "uppercase text with added spacing wraps more than {unspaced_lines} lines: {ink:?}");
    let (last, spread) = ink.split_last().unwrap();
    for (i, (_, right)) in spread.iter().enumerate() {
        assert!((right - RIGHT).abs() <= 0.1, "line {} ends on the edge: {right} mm", i + 1);
    }
    assert!(last.1 < RIGHT - 1.0, "{last:?}");
}

/// The paragraph's lines as a justified text draws them.
fn paragraph_lines() -> Vec<String> {
    let style = text_style(false, false, Default::default(), None, TextAlign::Left, 0.0).justified(true);
    drawn_lines(PARAGRAPH.into(), TextCase::None, true, 40.0, 12.0, style).0.lines().map(str::to_string).collect()
}

/// On a recording (a vector PDF) a spread line stays text, a run a word with its space, its halo
/// and outline with it, placed where the picture of the page draws it.
#[test]
fn a_recorded_justified_text_keeps_its_words_as_text() {
    use crate::vector::Item;
    let l = page(PARAGRAPH, true, |k| {
        if let ElementKind::Text { halo, outline, .. } = k {
            *halo = rustgis_map::layout::TextHalo { on: true, ..Default::default() };
            *outline = Some(rustgis_map::layout::TextOutline::new(Rgba::rgb(0, 0, 0), 0.3));
        }
    });
    let info = PageInfo::default();
    let png = render(&l, &mut [], 150.0, &info).unwrap();
    let (drawing, _) = render_drawing(&l, &mut [], 150.0, &info).unwrap();
    let (_, _, items) = drawing.finish();
    let mut replayed = Pixmap::new(png.width(), png.height()).unwrap();
    crate::vector::replay(&items, &mut replayed, Transform::identity());
    let items = crate::vector::without_layers(items);
    let runs: Vec<_> = items.iter().filter_map(|i| if let Item::Glyphs(r) = i { Some(r) } else { None }).collect();
    let text: String = runs.iter().flat_map(|r| r.glyphs.iter().map(|g| g.ch)).collect();
    // The words in order, their spaces kept for copying (after the halo's copy, if it is one).
    assert!(text.ends_with(&paragraph_lines().concat()), "{text}");
    let lines = paragraph_lines();
    let spread_words: usize = lines.iter().take(lines.len() - 1).map(|l| l.split(' ').count()).sum();
    assert!(runs.len() > spread_words, "a run a spread word, and the last line: {}", runs.len());
    let differ = png.pixels().iter().zip(replayed.pixels()).filter(|(a, b)| {
        let (a, b) = (a.demultiply(), b.demultiply());
        a.red().abs_diff(b.red()).max(a.green().abs_diff(b.green())).max(a.blue().abs_diff(b.blue())) > 48
    });
    let share = differ.count() as f64 / png.pixels().len() as f64;
    assert!(share < 0.005, "{:.3}% of pixels differ", share * 100.0);
}

/// An SVG writes a spread line a word at a time, each where the page draws it, and the rest of
/// the lines whole from the left.
#[test]
fn an_svg_justified_line_places_each_word() {
    let wrapped = paragraph_lines();
    let n = wrapped.len();
    assert!(n >= 3, "the paragraph wraps to at least three lines: {wrapped:?}");
    let svg = |justify| crate::svg::layout_svg(&page(PARAGRAPH, justify, |_| {}), &mut [], 72.0, &PageInfo::default()).unwrap().0;
    let (plain, justified) = (svg(false), svg(true));
    assert_eq!(plain.matches("<tspan").count(), n, "{plain}");
    assert!(justified.contains(r#"<tspan x="10" y="#) && justified.contains(">Rivers </tspan>"), "{justified}");
    // Each word of the spread lines its own tspan, the last line one.
    let last = wrapped.last().unwrap();
    let spread_words: usize = wrapped[..n - 1].iter().map(|line| line.split(' ').count()).sum();
    assert_eq!(justified.matches("<tspan").count(), spread_words + 1, "{justified}");
    assert!(justified.contains(&format!(">{last}</tspan>")), "{justified}");
    let spans: Vec<_> = justified.split("<tspan").skip(1).filter_map(|t| t.split('>').nth(1)?.split('<').next()).collect();
    assert_eq!(spans.concat(), wrapped.concat());
    // Compare the emitted words with the source, independently of how the font wraps them.
    let words: Vec<_> = spans.iter().flat_map(|span| span.split_whitespace()).collect();
    assert_eq!(words, PARAGRAPH.split_whitespace().collect::<Vec<_>>());
    let xs: Vec<f64> = justified.split("<tspan x=\"").skip(1).filter_map(|t| t.split('"').next()?.parse().ok()).collect();
    assert!(xs.iter().all(|x| (10.0..RIGHT).contains(x)) && xs.iter().any(|x| *x > 40.0), "{xs:?}");
}

/// A negative letter spacing can draw a word's letters back over each other, so a line's ink
/// needn't end with its last word: no word of a spread line reaches past the box's right edge,
/// where `text_area` takes the line's ink to end, and the page draws nothing past it. Without the
/// spacing, the same text still spreads to the edge.
#[test]
fn a_tightened_justified_line_stays_in_its_box() {
    let ppp = (WRAP_PX_PER_MM / PT_PER_MM) as f32;
    let (px, width) = (12.0 * 1.33 * ppp, (40.0 * WRAP_PX_PER_MM) as f32);
    let text = format!("a b {} c {}", "i".repeat(100), "W".repeat(100));
    for letter_spacing in [-5.0, 0.0] {
        let style = text_style(false, false, Default::default(), None, TextAlign::Left, letter_spacing).justified(true);
        let spacing = style.spacing * 1.33 * ppp;
        let (s, spread) = drawn_lines(text.clone(), TextCase::None, true, 40.0, 12.0, style);
        for (line, _) in s.lines().zip(&spread).filter(|(_, on)| **on) {
            for (piece, pen) in spread_pieces(line, width, px, style.face, spacing).unwrap_or_default() {
                let right = pen + text::styled_extent(piece, px, style.face, spacing).1;
                assert!(right <= width + 0.5, "{letter_spacing}: {piece:?} ends at {right} px, past {width}");
            }
        }
        let ink = lines(&drawn(&page(&text, true, |k| {
            if let ElementKind::Text { letter_spacing: l, .. } = k {
                *l = letter_spacing;
            }
        })));
        assert!(ink.len() > 2 && ink.iter().all(|(_, right)| *right <= RIGHT + 0.1), "{letter_spacing}: {ink:?}");
        if letter_spacing == 0.0 {
            assert!((ink[0].1 - RIGHT).abs() <= 0.1, "{ink:?}");
        }
    }
}
