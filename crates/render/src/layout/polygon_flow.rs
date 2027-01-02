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

/// The polygon and the text's measures, for filling its rows.
struct Flow<'a> {
    points: &'a [Point],
    style: TextStyle,
    px: f32,
    spacing: f32,
    /// How tall a row in the text's own size is, and how far under it the next one is.
    height: f64,
    step: f64,
    inset: f64,
    min_y: f64,
    max_y: f64,
    /// Bytes left to shape, which bounds the work even on the synchronous command fit check.
    budget: usize,
    /// The widest span of each row asked for, by how far down and how tall it is ([`Flow::widest`]).
    widths: std::collections::HashMap<(u64, u32), f64>,
}

/// What [`Flow::fill`] put in a row.
#[derive(Default)]
struct Row {
    /// Each piece's left edge and width, and where its words are in the line.
    pieces: Vec<(Span, std::ops::Range<usize>)>,
    /// The largest size of its pieces, as a share of the text's.
    tall: f32,
    /// Where the words after it start.
    next: usize,
    /// It ended with a span still to fill: no room for another piece, or nothing left to shape with.
    full: bool,
}

/// Why a span wasn't filled.
enum Stop {
    /// Its next piece is this many times the text's size, taller than the row.
    Taller(f32),
    /// Nothing is left to shape with.
    Budget,
}

fn mm(v: f32) -> f64 {
    f64::from(v) / WRAP_PX_PER_MM
}

/// Where the first letter at or after `at` that doesn't separate words is.
fn past_spaces(text: &str, at: usize) -> usize {
    text.len() - text.get(at..).unwrap_or_default().trim_start_matches(word_separator).len()
}

/// Where the word that starts at `at` ends.
fn word_end(text: &str, at: usize) -> usize {
    at + text.get(at..).unwrap_or_default().split(word_separator).next().unwrap_or_default().len()
}

/// Where the letter that starts at `at` ends.
fn first_letter(text: &str, at: usize) -> usize {
    at + text.get(at..).and_then(|t| t.graphemes(true).next()).map_or(0, str::len)
}

/// How many times as tall as the text's size `line`, a part of a line, is by itself.
fn scale(line: Line) -> f32 {
    DrawnText::of_part(line, false).words().lines().next().map_or(1., |(l, _)| l.scale())
}

impl Flow<'_> {
    fn top(&self, above: f64) -> f64 {
        self.min_y + self.inset + above * self.step
    }

    /// Whether a row `tall` times the text's size, `above` rows down, ends in the polygon.
    fn holds(&self, above: f64, tall: f32) -> bool {
        self.top(above) + self.height * f64::from(tall) <= self.max_y - self.inset
    }

    /// The left edge and width of each span of that row.
    fn spans(&self, above: f64, tall: f32) -> Vec<Span> {
        if !self.holds(above, tall) {
            return Vec::new();
        }
        let (y, inset) = (self.top(above), self.inset);
        let bottom = (y + self.height * f64::from(tall) + inset).min(self.max_y);
        let spans = spans(self.points, (y - inset).max(self.min_y), bottom);
        spans.into_iter().filter(|(l, r)| r - l > 2. * inset).map(|(l, r)| (l + inset, r - l - 2. * inset)).collect()
    }

    /// The widest span of the rows from `above` on, `left` of them, each as tall as `tall`.
    fn widest(&mut self, above: f64, left: usize, tall: f32) -> f64 {
        let mut widest = 0_f64;
        for above in (0..left).map(|n| above + n as f64) {
            if !self.holds(above, tall) {
                break;
            }
            let row = (above.to_bits(), tall.to_bits());
            let width = self.widths.get(&row).copied().unwrap_or_else(|| {
                let width = self.spans(above, tall).iter().map(|s| s.1).fold(0., f64::max);
                self.widths.insert(row, width);
                width
            });
            widest = widest.max(width);
        }
        widest
    }

    /// Whether `line` fits a span `width` wide in a row as tall as it, and how tall it is; `None`
    /// with nothing left to shape with. One past the native character limit isn't shaped.
    fn fits(&mut self, line: Line, width: f64) -> Option<(bool, f32)> {
        if line.text.chars().nth(crate::text::MAX_LINE_CHARS).is_some() {
            return Some((false, 1.));
        }
        self.budget = self.budget.checked_sub(line.text.len() + 1)?;
        let own = DrawnText::of_part(line, false);
        let (line, _) = own.words().lines().next()?;
        let tall = line.scale();
        let Some(b) = line.bounds(self.px, self.style.face, self.spacing) else {
            return Some((mm(line.advance(self.px, self.style.face, self.spacing)) <= width, tall));
        };
        let middle = 0.6 * self.px * tall;
        let down = mm(middle + b.top()) >= -PAD && mm(middle + b.bottom()) <= self.height * f64::from(tall) + PAD;
        Some((down && mm(b.left()) >= -PAD && mm(b.right()) <= width, tall))
    }

    /// The words of `line` from `start` in the spans of the row `above` rows down and `tall` times
    /// the text's size, `left` rows with it and at most `room` pieces. A piece larger than the row
    /// is an error with its size, or, when `capped`, is left for the next one.
    fn fill(&mut self, line: Line, start: usize, (above, tall): (f64, f32), capped: bool, left: usize, room: usize) -> Result<Row, f32> {
        let spans = self.spans(above, tall);
        let mut row = Row { next: start, ..Row::default() };
        for (k, &(x, width)) in spans.iter().enumerate() {
            let begin = past_spaces(line.text, row.next);
            row.next = begin;
            if begin == line.text.len() {
                break;
            }
            // Where a word too large for this span could go whole: a later one, as tall as it is.
            let under = above + if row.pieces.is_empty() { 1. } else { f64::from(tall) };
            let later = |flow: &mut Self, own: f32| {
                let beside = if capped && own > tall { Vec::new() } else { flow.spans(above, tall.max(own)) };
                let beside = beside.get(k + 1..).unwrap_or_default().iter().map(|s| s.1).fold(0., f64::max);
                beside.max(flow.widest(under, left.saturating_sub(1), own))
            };
            let piece = if row.pieces.len() == room { Err(Stop::Budget) } else { self.piece(line, begin, width, (tall, capped), later) };
            match piece {
                Ok((end, _, next)) if end == begin => row.next = next,
                Ok((end, own, next)) => {
                    row.pieces.push(((x, width), begin..end));
                    (row.tall, row.next) = (row.tall.max(own), next);
                }
                Err(Stop::Taller(own)) => return Err(own),
                Err(Stop::Budget) => {
                    row.full = true;
                    break;
                }
            }
        }
        Ok(row)
    }

    /// The words of `line` from `begin` that a span `width` wide takes in a row `tall` times the
    /// text's size: where they end, how tall they are and where the next one starts. A word that
    /// fits no span whole, `later` giving the widest there is for one so tall, is split.
    fn piece(
        &mut self,
        line: Line,
        begin: usize,
        width: f64,
        (tall, capped): (f32, bool),
        later: impl Fn(&mut Self, f32) -> f64,
    ) -> Result<(usize, f32, usize), Stop> {
        let text = line.text;
        let (mut end, mut largest, mut next) = (begin, 0_f32, begin);
        while next < text.len() {
            let until = word_end(text, next);
            let (fits, own) = self.fits(line.part(begin..until), width).ok_or(Stop::Budget)?;
            if fits && own > tall && !capped {
                return Err(Stop::Taller(own));
            }
            if fits && own <= tall {
                (end, largest, next) = (until, own, past_spaces(text, until));
                continue;
            }
            if end > begin {
                break;
            }
            // Don't split a word that will fit intact in a later usable span.
            let later = later(self, scale(line.part(begin..until)));
            if (fits || later > width) && later > 0. && self.fits(line.part(begin..until), later).ok_or(Stop::Budget)?.0 {
                break;
            }
            // A piece of it is as tall as its own letters, not the word's.
            let mut takes = |cut: usize| {
                let (fits, own) = self.fits(line.part(begin..cut), width).ok_or(Stop::Budget)?;
                Ok((fits && (own <= tall || !capped), own))
            };
            // Probe only complete extended grapheme clusters.
            // Grow from the start so a narrow column never repeatedly shapes
            // hundreds of characters from the remaining unbroken word.
            let word = text.get(begin..until).unwrap_or_default();
            let mut cuts = Vec::new();
            for (j, c) in word.grapheme_indices(true).take(crate::text::MAX_LINE_CHARS) {
                let cut = begin + j + c.len();
                cuts.push(cut);
                if cuts.len().is_power_of_two() {
                    let (fits, own) = takes(cut)?;
                    if !fits {
                        cuts.pop();
                        break;
                    }
                    (end, largest) = (cut, own);
                }
            }
            let mut low = cuts.partition_point(|&cut| cut <= end);
            let mut high = cuts.len();
            while low < high {
                let mid = (low + high) / 2;
                let Some(&cut) = cuts.get(mid) else { break };
                let (fits, own) = takes(cut)?;
                if fits {
                    (end, largest) = (cut, own);
                    low = mid + 1;
                } else {
                    high = mid;
                }
            }
            if largest > tall {
                return Err(Stop::Taller(largest));
            }
            next = end;
            break;
        }
        Ok((end, largest, next))
    }

    /// The row of `line` from `start`, its first letter `first` times the text's size, and how tall
    /// it is: as its largest piece, as a line in a box is.
    fn row(&mut self, line: Line, start: usize, above: f64, first: f32, left: usize, room: usize) -> (Row, f32) {
        let (mut tall, mut capped) = (first, false);
        loop {
            match self.fill(line, start, (above, tall), capped, left, room) {
                Err(own) => tall = own,
                Ok(row) => {
                    // Made taller for a piece that then found no room in its narrower spans: filled
                    // again as tall as what it holds, without that piece.
                    let used = row.tall.max(first);
                    if used >= tall || row.full {
                        return (row, tall);
                    }
                    (tall, capped) = (used, true);
                }
            }
        }
    }
}

fn plan(points: &[Point], drawn: DrawnText, size: f64, style: TextStyle, effect: f64, shows: impl Fn(Option<super::Rgba>) -> bool) -> Plan {
    let (px, spacing) = wrap_px(size, style);
    let height = line_pitch_mm(size);
    let mut flow = Flow {
        points,
        style,
        px,
        spacing,
        height,
        step: height * f64::from(style.line_spacing),
        inset: PAD + effect,
        min_y: points.iter().map(|p| p.1).fold(f64::INFINITY, f64::min),
        max_y: points.iter().map(|p| p.1).fold(0., f64::max),
        budget: 262144,
        widths: Default::default(),
    };
    let mut pieces = Vec::new();
    let mut limited = false;
    let mut offset = 0;
    // The rows so far, and how tall they are together, in rows of the text's own size.
    let (mut rows, mut above) = (0, 0_f64);
    'paragraphs: for (i, raw) in drawn.s.split_inclusive('\n').enumerate() {
        let text = raw.trim_end_matches(['\r', '\n']);
        let base = offset;
        let line = drawn.line(i, text);
        let mut at = 0;
        loop {
            at = past_spaces(text, at);
            let blank = at == text.len();
            let first = if blank { line.scale() } else { scale(line.part(at..first_letter(text, at))) };
            if !flow.holds(above, first) {
                break 'paragraphs;
            }
            if rows == ROWS {
                limited = true;
                break 'paragraphs;
            }
            rows += 1;
            if flow.spans(above, first).is_empty() {
                above += 1.;
                continue;
            }
            // Explicit breaks always advance to another row, even across a gap.
            if blank {
                above += f64::from(first);
                offset = base + raw.len();
                break;
            }
            let (row, tall) = flow.row(line, at, above, first, ROWS + 1 - rows, ROWS - pieces.len());
            let y = flow.top(above);
            above += if row.pieces.is_empty() { 1. } else { f64::from(tall) };
            for ((x, width), words) in row.pieces {
                let spread = style.justify && past_spaces(text, words.end) < text.len();
                let drawn = DrawnText::of_part(line.part(words), spread);
                let Some((own, bounds)) = drawn.words().lines().next().map(|(l, _)| (l.scale(), l.bounds(px, style.face, spacing))) else {
                    continue;
                };
                let shift = bounds.map_or(0., |b| match style.align {
                    TextAlign::Left => 0.,
                    TextAlign::Right => width - mm(b.right()),
                    TextAlign::Center => (width - mm(b.width())) / 2. - mm(b.left()),
                });
                // On the baseline of the row's largest piece.
                let down = mm((0.6 * px + crate::text::styled_base(px, style.face)) * (tall - own));
                pieces.push(Fragment { rect: (x + shift, y + down, width, height * f64::from(own)), drawn });
            }
            at = row.next;
            offset = base + at;
            if row.full {
                limited = true;
                break 'paragraphs;
            }
            if past_spaces(text, at) == text.len() {
                offset = base + raw.len();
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
        for (part, look) in drawn.line(i, raw).part(start..raw.len()).parts() {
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
    let overflow = (words > 0).then_some(Overflow { words, partial, limited });
    Plan { pieces, overflow, style: TextStyle { valign: TextVAlign::Top, align: TextAlign::Left, ..style } }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn plan(p: &[Point], text: &str, size: f64, bold: bool) -> Plan {
        let style = super::super::text_style(bold, false, rustgis_map::layout::FontFamily::Sans, None, TextAlign::Left, 0.);
        super::plan(p, DrawnText::plain(text, size), size, style, 0., |_| true)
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

    /// `source`, its marks read, in the polygon `p` at 12 points.
    fn sized(p: &[Point], source: &str, line_spacing: f64) -> Plan {
        use super::super::{drawn_text, text_style};
        let style = text_style(false, false, rustgis_map::layout::FontFamily::Sans, None, TextAlign::Left, 0.)
            .with_block(Default::default(), line_spacing);
        let drawn = drawn_text(source, true, |s| s.to_string(), Default::default(), false, 45., 12., style);
        super::plan(p, drawn, 12., style, 0., |_| true)
    }

    fn texts(plan: &Plan) -> Vec<&str> {
        plan.pieces.iter().map(|p| p.drawn.s.as_ref()).collect()
    }

    /// Text in one size breaks and lies as a plain filling of rows of one height has it: each row
    /// under the last by the line spacing, each span given the words that fit it, and a word too
    /// wide for a span left for the next one.
    #[test]
    fn text_in_one_size_fills_rows_of_one_height() {
        let text = "Rivers and lakes of the high plateau, their names as the survey of the year wrote them down. ".repeat(6);
        let words: Vec<&str> = text.split_whitespace().collect();
        let shapes: [&[Point]; 4] = [
            &[(0., 0.), (150., 0.), (150., 300.), (0., 300.)],
            &[(80., 5.), (160., 100.), (160., 300.), (0., 300.), (0., 100.)],
            &[(0., 0.), (60., 0.), (60., 40.), (90., 40.), (90., 0.), (150., 0.), (150., 300.), (0., 300.)],
            &[(0., 0.), (150., 0.), (70., 30.), (150., 60.), (150., 300.), (0., 300.)],
        ];
        for (p, line_spacing) in shapes.into_iter().flat_map(|p| [(p, 1.), (p, 1.4)]) {
            let a = sized(p, &text, line_spacing);
            let (px, spacing) = wrap_px(12., a.style);
            let fits = |s: &str, width: f64| {
                let drawn = DrawnText::plain(s, 12.);
                mm(drawn.words().lines().next().unwrap().0.bounds(px, a.style.face, spacing).unwrap().right()) <= width
            };
            let pitch = line_pitch_mm(12.);
            let top = p.iter().map(|p| p.1).fold(f64::INFINITY, f64::min) + PAD;
            let mut expected = Vec::new();
            let (mut at, mut row) = (0, 0);
            while at < words.len() {
                let y = top + f64::from(row) * pitch * line_spacing;
                for (l, r) in spans(p, y - PAD, y + pitch + PAD) {
                    let width = r - l - 2. * PAD;
                    let end = (at + 1..=words.len()).take_while(|&end| width > 0. && fits(&words[at..end].join(" "), width)).last();
                    if let Some(end) = end {
                        expected.push((words[at..end].join(" "), (l + PAD, y, width, pitch)));
                        at = end;
                    }
                }
                row += 1;
            }
            assert!(a.overflow.is_none() && expected.len() > 4);
            assert_eq!(texts(&a), expected.iter().map(|e| e.0.as_str()).collect::<Vec<_>>(), "{p:?}");
            for (f, (_, rect)) in a.pieces.iter().zip(expected) {
                let off = [f.rect.0 - rect.0, f.rect.1 - rect.1, f.rect.2 - rect.2, f.rect.3 - rect.3];
                assert!(off.iter().all(|d| d.abs() < 1e-4), "{:?}, not {rect:?}", f.rect);
            }
        }
    }

    /// A row is as tall as its largest part, as a line in a box is (#5198): the next row starts
    /// under it, and a larger one too tall for what is left of the polygon isn't drawn past it.
    #[test]
    fn a_row_is_as_tall_as_its_largest_part() {
        let p = [(0., 0.), (60., 0.), (60., 60.), (0., 60.)];
        let pitch = line_pitch_mm(12.);
        let a = sized(&p, "{size=24}Title{/size}\nbody\n{size=6}note{/size}\nend\n\nlast", 1.5);
        assert_eq!(texts(&a), ["Title", "body", "note", "end", "last"]);
        let tops: Vec<f64> = a.pieces.iter().map(|p| (p.rect.1 - PAD) / (pitch * 1.5)).collect();
        for (top, rows) in tops.iter().zip([0., 2., 3., 3.5, 5.5]) {
            assert!((top - rows).abs() < 1e-6, "{tops:?}");
        }
        assert_eq!(a.pieces.iter().map(|p| p.rect.3 / pitch).collect::<Vec<_>>(), [2., 1., 0.5, 1., 1.]);
        // Room for two usual rows and no more.
        let low = [(0., 0.), (60., 0.), (60., 2. * PAD + 2.5 * pitch), (0., 2. * PAD + 2.5 * pitch)];
        assert_eq!(texts(&sized(&low, "one\ntwo", 1.)), ["one", "two"]);
        let cut = sized(&low, "one\n{size=24}two three{/size}", 1.);
        assert_eq!((texts(&cut), cut.overflow.unwrap().words), (vec!["one"], 2));
    }

    /// A larger word further along a row makes the whole row taller, on one baseline across a
    /// notch; one that finds no room once the row is taller leaves it as it was.
    #[test]
    fn a_larger_word_makes_its_row_taller() {
        let pitch = line_pitch_mm(12.);
        // A column that just holds a text, in whichever font this system draws it with.
        let column = |source: &str| {
            let a = sized(&[(0., 0.), (900., 0.), (900., 90.), (0., 90.)], source, 1.);
            let (px, spacing) = wrap_px(12., a.style);
            mm(a.pieces[0].drawn.words().lines().next().unwrap().0.bounds(px, a.style.face, spacing).unwrap().right()) + 2. * PAD + 0.5
        };
        let (small, big) = (column("one two three"), column("{size=24}Big{/size}"));
        // Two columns side by side.
        let (l, r) = (small + 4., small + 4. + small.max(big));
        let p = [(0., 0.), (small, 0.), (small, 45.), (l, 45.), (l, 0.), (r, 0.), (r, 50.), (0., 50.)];
        let a = sized(&p, "one two three {size=24}Big{/size}\nfour", 1.);
        assert_eq!(texts(&a), ["one two three", "Big", "four"]);
        let base = |f: &Fragment| {
            f.rect.1
                + (0.6 * f64::from(wrap_px(12., a.style).0) + f64::from(crate::text::styled_base(wrap_px(12., a.style).0, a.style.face)))
                    / WRAP_PX_PER_MM
                    * (f.rect.3 / pitch)
        };
        assert!((base(&a.pieces[0]) - base(&a.pieces[1])).abs() < 1e-3);
        assert!((a.pieces[1].rect.1 - PAD).abs() < 1e-6);
        assert!((a.pieces[2].rect.1 - PAD - 2. * pitch).abs() < 1e-6);
        // Wide for one usual row, then too narrow for the larger word.
        let step = 2. * PAD + 1.2 * pitch;
        let wide = small + big;
        let p = [(0., 0.), (wide, 0.), (wide, step), (big, step), (big, 50.), (0., 50.)];
        let a = sized(&p, "one two three {size=24}Big{/size}", 1.);
        assert_eq!(texts(&a), ["one two three", "Big"]);
        assert!((a.pieces[1].rect.1 - PAD - pitch).abs() < 1e-6, "{}", a.pieces[1].rect.1);
        assert!(a.overflow.is_none());
    }

    /// No piece's letters leave the polygon or reach over the row above, whatever its parts' sizes.
    #[test]
    fn sized_pieces_stay_in_the_polygon() {
        let p = [(30., 0.), (60., 30.), (45., 90.), (15., 90.), (0., 30.)];
        let words = "{size=20}Alpha{/size} beta {size=7}gamma delta epsilon{/size} zeta {size=30}Eta{/size} theta iota kappa ";
        let a = sized(&p, &words.repeat(3), 1.);
        assert!(a.pieces.len() > 5);
        let mut under = 0.;
        for f in &a.pieces {
            let (x, y, width, height) = f.rect;
            let ends = spans(&p, y, y + height);
            let span = ends.iter().find(|&&(l, r)| l <= x && x + width <= r).unwrap_or_else(|| panic!("{:?}", f.rect));
            let (px, spacing) = wrap_px(12., a.style);
            let ink = f.drawn.words().lines().next().and_then(|(l, _)| l.bounds(px, a.style.face, spacing)).unwrap();
            assert!(x + mm(ink.left()) >= span.0 && x + mm(ink.right()) <= span.1, "{:?} of {span:?}", f.rect);
            assert!(y >= under - 1e-6, "{:?}", f.rect);
            under = y + height;
        }
    }

    /// A word split over several rows (text written without spaces, an address) makes only the rows
    /// with its larger letters taller, and one of them too tall for the polygon takes nothing of
    /// the rest with it.
    #[test]
    fn a_split_word_is_as_tall_as_each_piece() {
        let p = [(0., 0.), (60., 0.), (60., 60.), (0., 60.)];
        let pitch = line_pitch_mm(12.);
        let word = "abcdefghij".repeat(12);
        let plain = sized(&p, &word, 1.);
        let a = sized(&p, &format!("{word}{{size=48}}Z{{/size}}"), 1.);
        assert!(plain.pieces.len() > 3 && plain.overflow.is_none() && a.overflow.is_none());
        assert_eq!(texts(&a).concat(), format!("{word}Z"));
        assert_eq!(texts(&a)[..plain.pieces.len() - 1], texts(&plain)[..plain.pieces.len() - 1]);
        assert!(a.pieces.iter().rev().skip(1).all(|p| p.rect.3 == pitch));
        let huge = sized(&p, &format!("{word}{{size=300}}Z{{/size}}"), 1.);
        assert_eq!((texts(&huge).concat(), huge.overflow), (word, Some(Overflow { words: 1, partial: true, limited: false })));
        // Its larger letter first, in the one row it fits.
        let a = sized(&p, &format!("{{size=48}}Z{{/size}}{}", "abcdefghij".repeat(12)), 1.);
        assert_eq!(a.pieces.iter().map(|p| p.rect.3 / pitch).collect::<Vec<_>>()[..2], [4., 1.]);
        assert!(a.overflow.is_none());
    }
}
