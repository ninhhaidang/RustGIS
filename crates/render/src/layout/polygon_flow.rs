//! Styled page text in a simple polygon. All coordinates are page millimetres.
use super::{
    TextStyle, WRAP_PX_PER_MM, line_pitch_mm,
    marked::{DrawnText, Line},
    wrap_px,
};
use crate::report::word_separator;
use rustgis_map::layout::{Element, ElementKind, TextAlign, TextVAlign};
use unicode_segmentation::UnicodeSegmentation;
type Point = (f64, f64);
type Span = (f64, f64);
const ROWS: usize = 200;
const PAD: f64 = 0.8;
pub(crate) struct Fragment {
    pub rect: (f64, f64, f64, f64),
    pub drawn: DrawnText,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Overflow {
    /// Includes a partially placed word, if any.
    pub words: usize,
    pub partial: bool,
    pub limited: bool,
}
pub(crate) struct Plan {
    pub pieces: Vec<Fragment>,
    pub overflow: Option<Overflow>,
    pub style: TextStyle,
}
fn edges(p: &[Point]) -> impl Iterator<Item = (Point, Point)> + '_ {
    p.iter().copied().zip(p.iter().copied().cycle().skip(1))
}

// Between successive vertex heights a simple ring's crossing edges cannot swap.
// Pair them in order, take each pair's worst endpoints, then intersect across
// slabs. Intersecting only the two outer scanlines can bridge an entire notch.
fn spans(p: &[Point], top: f64, bottom: f64) -> Vec<Span> {
    let mut cuts = vec![top, bottom];
    cuts.extend(p.iter().map(|q| q.1).filter(|&y| top < y && y < bottom));
    cuts.sort_by(f64::total_cmp);
    cuts.dedup();
    let mut safe = vec![(0_f64, 5000_f64)];
    for slab in cuts.windows(2) {
        let &[lo, hi] = slab else { continue };
        let mut ends = Vec::new();
        for (a, b) in edges(p) {
            if a.1.min(b.1) <= lo && a.1.max(b.1) >= hi {
                let x = |y: f64| a.0 + (b.0 - a.0) * ((y - a.1) / (b.1 - a.1));
                ends.push((x(lo), x(hi)));
            }
        }
        ends.sort_by(|a, b| (a.0 + a.1).total_cmp(&(b.0 + b.1)));
        let mut next = Vec::new();
        for &[a, b] in ends.as_chunks::<2>().0 {
            for &(l, r) in &safe {
                let (x, z) = (l.max(a.0.max(a.1)), r.min(b.0.min(b.1)));
                if z - x >= 2. * PAD + rustgis_map::layout::MIN_ELEMENT_MM {
                    next.push((x, z));
                }
            }
        }
        safe = next;
        if safe.is_empty() {
            break;
        }
    }
    safe
}

/// An ordinary box stays whole. For a polygon, break the expanded, styled
/// source only once, in mm, before any device-dependent scaling or rotation.
pub(crate) fn compose(drawn: DrawnText, e: &Element, size: f64, style: TextStyle) -> Plan {
    let (w, h) = (e.w, e.h);
    let ElementKind::Text { flow_polygon: Some(ring), halo, color, outline, fill, .. } = &e.kind else {
        return Plan { pieces: vec![Fragment { rect: (0., 0., w, h), drawn }], overflow: None, style };
    };
    let points: Vec<_> = ring.points().iter().map(|&(x, y)| (x * w, y * h)).collect();
    let ink = super::halo_ink(*color, drawn.looks.iter().flatten().map(|(_, look)| look.color));
    let halo_reach = halo.drawn(ink).map_or(0., |(_, w)| crate::text::halo_reach(w as f32));
    let look = super::TextLook { halo: *halo, outline: outline.filter(|o| o.color.a() > 0), fill: *fill };
    let effect = f64::from(halo_reach.max(look.outline_width() / 2.)) * 1.33 / super::PT_PER_MM;
    plan(&points, drawn, size, style, effect, |own| rustgis_map::layout::text_shows(own.unwrap_or(*color), *fill, *outline))
}

fn plan(points: &[Point], drawn: DrawnText, size: f64, style: TextStyle, effect: f64, shows: impl Fn(Option<super::Rgba>) -> bool) -> Plan {
    let inset = PAD + effect;
    let (px, spacing) = wrap_px(size, style);
    let height = line_pitch_mm(size);
    let step = height * f64::from(style.line_spacing);
    let min_y = points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min);
    let top = min_y + inset;
    let max_y = points.iter().map(|p| p.1).fold(0., f64::max);
    let end = max_y - inset;
    let mut slots = Vec::new();
    for n in 0..ROWS {
        let y = top + n as f64 * step;
        if y + height > end {
            break;
        }
        for (l, r) in spans(points, (y - inset).max(min_y), (y + height + inset).min(max_y)) {
            if r - l > 2. * inset {
                slots.push((n, l + inset, y, r - l - 2. * inset, 0.));
            }
        }
    }
    // Don't split a word that will fit intact in a later usable span.
    let mut widest = 0_f64;
    for (_, _, _, width, future) in slots.iter_mut().rev() {
        widest = widest.max(*width);
        *future = widest;
    }
    let mut pieces = Vec::new();
    // Bound repeated shaping even on the synchronous command fit check.
    // A line past the native character limit is rejected before shaping.
    let mut budget = 262144usize;
    let mut limited = false;
    let mm = |v: f32| f64::from(v) / WRAP_PX_PER_MM;
    let mut fits = |line: Line, w: f64| {
        if line.text.chars().nth(crate::text::MAX_LINE_CHARS).is_some() {
            return Some(false);
        }
        budget = budget.checked_sub(line.text.len() + 1)?;
        let Some(b) = line.bounds(px, style.face, spacing) else {
            return Some(mm(line.advance(px, style.face, spacing)) <= w);
        };
        Some(mm(b.left()) >= -PAD && mm(b.right()) <= w && mm(0.6 * px + b.top()) >= -PAD && mm(0.6 * px + b.bottom()) <= height + PAD)
    };
    let mut offset = 0;
    let mut slots = slots.into_iter().peekable();
    'paragraphs: for (i, raw) in drawn.s.split_inclusive('\n').enumerate() {
        let text = raw.trim_end_matches(['\r', '\n']);
        let base = offset;
        let line = Line::new(text, drawn.looks.get(i));
        let mut tail = text;
        loop {
            let Some((row, x, y, width, future)) = slots.next() else { break 'paragraphs };
            if pieces.len() >= ROWS {
                limited = true;
                break 'paragraphs;
            }
            tail = tail.trim_start_matches(word_separator);
            let start = text.len() - tail.len();
            let mut end = start;
            macro_rules! measure {
                ($end:expr,$width:expr) => {
                    match fits(line.part(start..$end), $width) {
                        Some(ok) => ok,
                        None => {
                            limited = true;
                            break 'paragraphs;
                        }
                    }
                };
            }
            while !tail.is_empty() {
                let word = tail.split(word_separator).next().unwrap_or_default();
                let until = text.len() - tail.len() + word.len();
                if measure!(until, width) {
                    end = until;
                    tail = tail.get(word.len()..).unwrap_or_default().trim_start_matches(word_separator);
                    continue;
                }
                if end == start && (width == future || !measure!(until, future)) {
                    // Probe only complete extended grapheme clusters.
                    // Grow from the start so a narrow column never repeatedly shapes
                    // hundreds of characters from the remaining unbroken word.
                    let mut cuts = Vec::new();
                    for (j, c) in word.grapheme_indices(true).take(crate::text::MAX_LINE_CHARS) {
                        cuts.push(j + c.len());
                        if cuts.len().is_power_of_two() {
                            if !measure!(start + j + c.len(), width) {
                                cuts.pop();
                                break;
                            }
                            end = start + j + c.len();
                        }
                    }
                    let mut low = cuts.partition_point(|&cut| start + cut <= end);
                    let mut high = cuts.len();
                    while low < high {
                        let mid = (low + high) / 2;
                        let Some(&cut) = cuts.get(mid) else { break };
                        if measure!(start + cut, width) {
                            end = start + cut;
                            low = mid + 1;
                        } else {
                            high = mid;
                        }
                    }
                    tail = text.get(end..).unwrap_or_default();
                }
                break;
            }
            if end > start {
                let fragment = line.part(start..end);
                let mut pos = 0;
                let looks = if drawn.looks.is_empty() {
                    Vec::new()
                } else {
                    vec![
                        fragment
                            .parts()
                            .map(|(part, look)| {
                                pos += part.len();
                                (pos, look)
                            })
                            .collect(),
                    ]
                };
                let spread = vec![style.justify && !tail.is_empty()];
                let drawn = DrawnText { s: fragment.text.into(), spread, looks, rest: Vec::new() };
                let shift = fragment.bounds(px, style.face, spacing).map_or(0., |b| match style.align {
                    TextAlign::Left => 0.,
                    TextAlign::Right => width - mm(b.right()),
                    TextAlign::Center => (width - mm(b.width())) / 2. - mm(b.left()),
                });
                pieces.push(Fragment { rect: (x + shift, y, width, height), drawn });
            }
            offset = base + text.len() - tail.len();
            if tail.is_empty() {
                offset = base + raw.len();
                // Explicit breaks always advance to another row, even across a gap.
                while slots.peek().is_some_and(|s| s.0 == row) {
                    slots.next();
                }
                break;
            }
        }
    }
    // Clear marks still occupy space. Count a missing word only once,
    // when its first visible character is encountered, even across marks.
    let mut words = 0;
    let mut partial = false;
    let mut base = 0;
    for (i, raw) in drawn.s.split_inclusive('\n').enumerate() {
        let start = offset.saturating_sub(base);
        base += raw.len();
        if start >= raw.len() {
            continue;
        }
        let mut split = raw.get(..start).is_some_and(|s| s.ends_with(|c| !word_separator(c)));
        let mut counted = false;
        for (part, look) in Line::new(raw, drawn.looks.get(i)).part(start..raw.len()).parts() {
            let visible = shows(look.color);
            for c in part.chars() {
                if word_separator(c) {
                    split = false;
                    counted = false;
                } else if visible && !counted && !c.is_whitespace() {
                    words += 1;
                    partial |= split;
                    counted = true;
                }
            }
        }
    }
    limited |= top + ROWS as f64 * step + height <= end;
    let overflow = (words > 0).then_some(Overflow { words, partial, limited });
    Plan { pieces, overflow, style: TextStyle { valign: TextVAlign::Top, align: TextAlign::Left, ..style } }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn plan(p: &[Point], text: &str, size: f64, bold: bool) -> Plan {
        let style = super::super::text_style(bold, false, rustgis_map::layout::FontFamily::Sans, None, TextAlign::Left, 0.);
        super::plan(p, DrawnText { s: text.into(), spread: vec![], looks: vec![], rest: vec![] }, size, style, 0., |_| true)
    }

    #[test]
    fn notch_inside_one_band_and_sloping_edges() {
        let mut p = [(0., 0.), (100., 0.), (100., 2.), (20., 3.), (100., 4.), (100., 20.), (10., 20.)];
        assert_eq!(spans(&p, 1., 5.), [(2.5, 20.)]);
        p.reverse();
        assert_eq!(spans(&p, 1., 5.), [(2.5, 20.)]);
        let before = plan(&p, "These words cross a narrow inward bend", 12., false);
        p[3].0 = 90.;
        let after = plan(&p, "These words cross a narrow inward bend", 12., false);
        assert_ne!(before.pieces[0].drawn.s, after.pieces[0].drawn.s);
        assert!(before.pieces[0].rect.0 + before.pieces[0].rect.2 <= 20.);
    }

    #[test]
    fn disjoint_spans_and_hard_breaks() {
        let p = [(0., 0.), (28., 0.), (28., 35.), (48., 35.), (48., 0.), (80., 0.), (80., 40.), (0., 40.)];
        assert_eq!(spans(&p, 0., 36.), [(0., 28.), (48., 80.)]);
        let a = plan(&p, "one two three four five six seven", 12., true);

        assert!(a.overflow.is_none());
        assert_eq!(a.pieces[0].rect.1, a.pieces[1].rect.1);
        assert!(a.pieces[1].rect.0 >= 48.);
        let b = plan(&p, "Café\r\n\nβ", 12., true);
        assert_eq!(b.pieces.len(), 2);
        assert_eq!(b.pieces[1].rect.1, PAD + 2. * line_pitch_mm(12.));
        assert_eq!(b.pieces[1].drawn.s, "β");
    }
    #[test]
    fn inset_and_inkless_rows_do_not_hide_later_words() {
        let p = [(0., 2.), (60., 2.), (60., 20.), (0., 20.)];
        let a = plan(&p, "First\n\u{200b}\nLast", 12., false);
        assert_eq!(a.pieces[0].rect.1, 2. + PAD);
        assert_eq!(a.pieces.last().unwrap().drawn.s, "Last");
        assert!(a.overflow.is_none());
    }

    #[test]
    fn long_unbroken_text_and_nonbreaking_spaces() {
        let p = [(0., 0.), (45., 0.), (45., 1200.), (0., 1200.)];
        let text = "é".repeat(1600);
        let a = plan(&p, &text, 12., false);
        assert!(a.overflow.is_none());
        assert_eq!(a.pieces.iter().map(|p| p.drawn.s.len()).sum::<usize>(), text.len());
        let tiny = [(0., 0.), (1., 0.), (1., 1.), (0., 1.)];
        assert!(plan(&tiny, "\n\u{a0}", 12., false).overflow.is_none());
        assert_eq!(plan(&tiny, "10\u{a0}km Fig.\u{202f}1", 12., false).overflow.unwrap().words, 2);
    }

    #[test]
    fn utf8_overflow() {
        let p = [(1., 1.), (19., 1.), (19., 35.), (1., 35.)];
        let a = plan(&p, &("é".repeat(100) + " more"), 12., false);
        assert_eq!(a.overflow, Some(Overflow { words: 2, partial: true, limited: false }));
        assert!(a.pieces.len() > 1);
        let accents = plan(&p, &"e\u{301}".repeat(90), 12., false);
        assert!(!accents.pieces.is_empty());
        assert!(accents.pieces.iter().all(|p| p.drawn.s.ends_with('\u{301}')));
        assert!(a.pieces.iter().all(|p| p.drawn.s.chars().all(|c| c == 'é')));
        let tiny = plan(&[(0., 0.), (0.1, 0.), (0., 0.1)], "β", 12., false);
        assert!(tiny.pieces.is_empty());
        assert_eq!(tiny.overflow.unwrap().words, 1);
    }

    #[test]
    fn alignment_marks_and_work_limit() {
        use super::super::{drawn_text, text_style};
        use rustgis_map::layout::FontFamily;
        let p = [(0., 0.), (45., 0.), (45., 70.), (0., 70.)];
        for align in [TextAlign::Left, TextAlign::Center, TextAlign::Right] {
            let style = text_style(false, false, FontFamily::Sans, None, align, 0.).justified(align == TextAlign::Left);
            let source = "**Bold** words in this paragraph break into lines.\nLast.";
            let drawn = drawn_text(source, true, |s| s.to_string(), Default::default(), false, 45., 12., style);
            let a = super::plan(&p, drawn, 12., style, 0., |_| true);
            assert!(a.overflow.is_none());
            assert!(a.pieces[0].drawn.looks[0][0].1.bold);
            assert_eq!(a.pieces[0].drawn.spread[0], align == TextAlign::Left);
            let last = a.pieces.last().unwrap();
            assert!(!last.drawn.spread[0]);
            assert_eq!(last.rect.0 > PAD, align != TextAlign::Left);
        }
        let huge = [(0., 0.), (100., 0.), (100., 2000.), (0., 2000.)];
        let a = plan(&huge, &"x\n".repeat(250), 10., false);
        assert_eq!(a.pieces.len(), ROWS);
        assert_eq!(a.overflow.unwrap(), Overflow { words: 50, partial: false, limited: true });
    }
}
