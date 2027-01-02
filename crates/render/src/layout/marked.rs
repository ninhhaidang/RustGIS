//! A layout text as it is drawn, its lines in one look or, its marks read (#5198), in several.

use super::*;
use rustgis_map::layout::{MARK_SIZE, MarkLook, MarkedPart, read_markup};
use std::ops::Range;

/// Where a part of a line ends, in bytes, and its look.
pub(crate) type PartLook = (usize, MarkLook);

/// What separates a marked text's parts while their tokens are filled in together: a control
/// character no text draws.
const PART: char = '\u{1f}';

/// A text's lines as they are drawn ([`drawn_text`]).
pub(crate) struct DrawnText {
    /// The lines, joined by line breaks.
    pub(crate) s: String,
    /// Which lines are spread to the box's width, by index ([`drawn_lines`]).
    pub(crate) spread: Vec<bool>,
    /// The looks of each line's parts, by index: none for a text without marks.
    pub(crate) looks: Vec<Vec<PartLook>>,
    /// The looks of the parts with letters after the last of the lines, where the wrap stopped.
    pub(crate) rest: Vec<MarkLook>,
    /// The text's size in points, which a part's own is a share of.
    size: f32,
}

impl DrawnText {
    pub(crate) fn words(&self) -> Words<'_> {
        Words { spread: &self.spread, ..Words::of(&self.s, &self.looks, self.size) }
    }

    /// `text`, its line `i`.
    pub(crate) fn line<'a>(&'a self, i: usize, text: &'a str) -> Line<'a> {
        Line::new(text, self.looks.get(i), self.size)
    }

    /// `line`, a part of a line, as a text of its own: as tall as its own largest part.
    pub(crate) fn of_part(line: Line, spread: bool) -> DrawnText {
        let mut end = 0;
        let looks = line.parts().map(|(part, look)| {
            end += part.len();
            (end, look)
        });
        let looks = if line.looks.is_empty() { Vec::new() } else { vec![looks.collect()] };
        DrawnText { s: line.text.into(), spread: vec![spread], looks, rest: Vec::new(), size: line.size }
    }

    /// `s` at `size` points, without marks.
    #[cfg(test)]
    pub(crate) fn plain(s: &str, size: f64) -> DrawnText {
        DrawnText { s: s.into(), spread: Vec::new(), looks: Vec::new(), rest: Vec::new(), size: size as f32 }
    }
}

/// [`DrawnText`], lent.
#[derive(Clone, Copy)]
pub(crate) struct Words<'a> {
    pub(crate) s: &'a str,
    spread: &'a [bool],
    looks: &'a [Vec<PartLook>],
    size: f32,
}

impl<'a> Words<'a> {
    /// Lines in the text's own look, none spread.
    #[cfg(test)]
    pub(crate) fn plain(s: &'a str) -> Words<'a> {
        Words::of(s, &[], 1.0)
    }

    /// The lines `s` of a text of `size` points, the looks of each one's parts by index, none
    /// spread.
    pub(crate) fn of(s: &'a str, looks: &'a [Vec<PartLook>], size: f32) -> Words<'a> {
        Words { s, spread: &[], looks, size }
    }

    /// Each line, and whether it is to be spread.
    pub(crate) fn lines(self) -> impl Iterator<Item = (Line<'a>, bool)> {
        self.s.lines().enumerate().map(move |(i, l)| (Line::new(l, self.looks.get(i), self.size), self.spread.get(i) == Some(&true)))
    }
}

/// A line of a text, or a part of one.
#[derive(Clone, Copy)]
pub(crate) struct Line<'a> {
    pub(crate) text: &'a str,
    /// The looks of the whole line's parts; empty, all of it in the text's own.
    looks: &'a [PartLook],
    /// Where `text` starts in the whole line.
    from: usize,
    /// The text's size in points.
    size: f32,
    /// Where the letters the whole line draws ([`text::MAX_LINE_CHARS`]) end in it.
    drawn: usize,
}

/// A part of a line in one look, where [`Line::pieces`] draws it.
pub(crate) struct Piece<'a> {
    pub(crate) text: &'a str,
    pub(crate) face: text::Face,
    /// Its letters' size in pixels.
    pub(crate) px: f32,
    /// Its own colour; none, the text's.
    pub(crate) color: Option<Rgba>,
    /// Where its pen starts, in pixels from the line's.
    pub(crate) pen: f32,
    /// How far down its centre sits, so its baseline is the line's.
    pub(crate) down: f32,
}

impl<'a> Line<'a> {
    /// A line of a text of `size` points.
    pub(crate) fn new(text: &'a str, looks: Option<&'a Vec<PartLook>>, size: f32) -> Line<'a> {
        let drawn = looks.and_then(|_| text.char_indices().nth(text::MAX_LINE_CHARS)).map_or(text.len(), |(at, _)| at);
        Line { text, looks: looks.map_or(&[], Vec::as_slice), from: 0, size, drawn }
    }

    /// How many times the text's size the part of `look` is.
    pub(crate) fn scale_of(self, look: MarkLook) -> f32 {
        let within = |size: f32| size.clamp(*MARK_SIZE.start(), *MARK_SIZE.end());
        look.size.map_or(1.0, |own| within(own) / within(self.size))
    }

    /// How many times the text's size each part of the whole line is that gives it its height: those
    /// with a letter it draws, or, in an empty line, all.
    fn scales(self) -> impl Iterator<Item = f32> {
        let mut start = 0;
        let counted = self.looks.iter().filter(move |&&(end, _)| {
            let from = std::mem::replace(&mut start, end);
            self.drawn == 0 || (from < end && from < self.drawn)
        });
        counted.map(move |&(_, look)| self.scale_of(look))
    }

    /// Whether a part of the whole line ([`Line::scales`]) is in another size than the text's.
    pub(crate) fn resized(self) -> bool {
        self.scales().any(|scale| scale != 1.0)
    }

    /// How many times as tall as a line in the text's size the whole line is: by its largest part
    /// with a letter it draws, or, in an empty line, by its largest.
    pub(crate) fn scale(self) -> f32 {
        self.scales().reduce(f32::max).unwrap_or(1.0)
    }

    /// The part of this line at `range`, in bytes.
    pub(crate) fn part(self, range: Range<usize>) -> Line<'a> {
        Line { from: self.from + range.start, text: self.text.get(range).unwrap_or_default(), ..self }
    }

    /// Its parts, each in one look; one, in the text's own, without marks.
    pub(crate) fn parts(self) -> impl Iterator<Item = (&'a str, MarkLook)> {
        let whole = self.looks.is_empty().then_some((self.text, MarkLook::default()));
        let mut start = 0;
        let marked = self.looks.iter().filter_map(move |&(end, look)| {
            let part = start..end.saturating_sub(self.from).min(self.text.len());
            start = part.end.max(start);
            (!part.is_empty()).then(|| self.text.get(part).map(|t| (t, look))).flatten()
        });
        whole.into_iter().chain(marked)
    }

    /// Its parts as they are drawn in a text of `px` pixels and `face` with `spacing` pixels between
    /// its letters: each after the one before it, on one baseline, that of a line as tall as its
    /// largest part ([`Line::scale`]).
    pub(crate) fn pieces(self, px: f32, face: text::Face, spacing: f32) -> impl Iterator<Item = Piece<'a>> {
        let one = self.looks.is_empty();
        let tall = px * self.scale();
        let (mut pen, mut room) = (0.0, text::MAX_LINE_CHARS);
        self.parts().map(move |(text, look)| {
            // A line draws so many characters whatever its parts, so none is left out before one
            // that is drawn.
            let text = if one { text } else { text.char_indices().nth(room).map_or(text, |(i, _)| &text[..i]) };
            room -= if one { 0 } else { text.chars().count() };
            let own = text::Face { bold: face.bold || look.bold, italic: face.italic || look.italic, ..face };
            let px = px * self.scale_of(look);
            let down = if own == face && px == tall { 0.0 } else { text::styled_base(tall, face) - text::styled_base(px, own) };
            let piece = Piece { text, face: own, px, color: look.color, pen, down };
            if !one {
                pen += text::styled_advance(text, px, own, spacing);
            }
            piece
        })
    }

    /// [`text::styled_advance`] of the line.
    pub(crate) fn advance(self, px: f32, face: text::Face, spacing: f32) -> f32 {
        self.pieces(px, face, spacing).last().map_or(0.0, |p| p.pen + text::styled_advance(p.text, p.px, p.face, spacing))
    }

    /// [`text::styled_bounds`] of the line.
    pub(crate) fn bounds(self, px: f32, face: text::Face, spacing: f32) -> Option<Rect> {
        self.bounds_of(px, face, spacing, |_| true)
    }

    /// [`Line::bounds`] of the parts whose own colour (none, the text's) `shows`.
    pub(crate) fn bounds_of(self, px: f32, face: text::Face, spacing: f32, shows: impl Fn(Option<Rgba>) -> bool) -> Option<Rect> {
        self.pieces(px, face, spacing)
            .filter(|p| shows(p.color))
            .filter_map(|p| {
                let ink = text::styled_bounds(p.text, p.px, p.face, spacing)?;
                Rect::from_ltrb(ink.left() + p.pen, ink.top() + p.down, ink.right() + p.pen, ink.bottom() + p.down)
            })
            .reduce(around)
    }

    /// [`text::styled_extent`] of the line.
    pub(crate) fn extent(self, px: f32, face: text::Face, spacing: f32) -> (f32, f32) {
        self.bounds(px, face, spacing).map_or((0.0, 0.0), |r| (r.left(), r.right()))
    }
}

/// Whether a text whose own colour doesn't show has a part marked in one that does, filled.
pub(super) fn marked_shows(t: &str, fill: TextFill) -> bool {
    fill.kept() != TextFill::None && read_markup(t).parts.iter().any(|p| p.look.color.is_some_and(|c| c.a() > 0))
}

/// The parts of the marked text `t` (#5198), their tokens filled in by `filled` ([`expand`]): a
/// token a mark breaks is none. Filled in together, so a layer's figures are read in one pass
/// however many parts show them; each by itself when a value holds the separator.
pub fn filled_parts(t: &str, filled: impl Fn(&str) -> String) -> Vec<MarkedPart> {
    let mut parts = read_markup(t).parts;
    let tokens: Vec<usize> = (0..parts.len()).filter(|&i| parts[i].text.contains('{')).collect();
    if tokens.is_empty() {
        return parts;
    }
    let all = filled(&tokens.iter().map(|&i| parts[i].text.as_str()).collect::<Vec<_>>().join(&PART.to_string()));
    let each: Vec<String> = all.split(PART).map(str::to_string).collect();
    let each = if each.len() == tokens.len() { each } else { tokens.iter().map(|&i| filled(&parts[i].text)).collect() };
    for (i, text) in tokens.into_iter().zip(each) {
        parts[i].text = text;
    }
    parts
}

/// The colour a text of `base` takes its halo for: its own, or, clear, that of the first of its
/// parts (`own`, none in the text's) that shows.
pub(crate) fn halo_ink(base: Rgba, mut own: impl Iterator<Item = Option<Rgba>>) -> Rgba {
    if base.a() > 0 { base } else { own.find_map(|c| c.filter(|c| c.a() > 0)).unwrap_or(base) }
}

/// [`Line::bounds_of`] a line spread in `pieces` ([`spread_line`]), from the box's left edge.
pub(super) fn spread_bounds(
    pieces: &[(Line, f32)],
    px: f32,
    face: text::Face,
    spacing: f32,
    shows: impl Fn(Option<Rgba>) -> bool,
) -> Option<Rect> {
    let placed = |(piece, pen): &(Line, f32)| {
        let ink = piece.bounds_of(px, face, spacing, &shows)?;
        Rect::from_ltrb(ink.left() + pen, ink.top(), ink.right() + pen, ink.bottom())
    };
    pieces.iter().filter_map(placed).reduce(around)
}

/// The rectangle round both.
fn around(a: Rect, b: Rect) -> Rect {
    let (l, t) = (a.left().min(b.left()), a.top().min(b.top()));
    Rect::from_ltrb(l, t, a.right().max(b.right()), a.bottom().max(b.bottom())).unwrap_or(a)
}

/// A text element's lines as they are drawn, `t` its text as typed: its marks read when `markup`
/// is on (#5198), its tokens filled in by `filled` ([`expand`]), then its case, wrap and spread as
/// [`drawn_lines`] has them. Marks are read first, so a mark in a value a token shows is drawn as
/// it is, and a wrapped marked line breaks where its parts' own widths take it.
#[expect(clippy::too_many_arguments, reason = "a text element's settings that make its lines")]
pub(crate) fn drawn_text(
    t: &str,
    markup: bool,
    filled: impl Fn(&str) -> String,
    case: TextCase,
    wrap: bool,
    width_mm: f64,
    size: f64,
    style: TextStyle,
) -> DrawnText {
    if !markup {
        let (s, spread) = drawn_lines(filled(t), case, wrap, width_mm, size, style);
        return DrawnText { s, spread, looks: Vec::new(), rest: Vec::new(), size: size as f32 };
    }
    let parts = filled_parts(t, filled);
    let (mut s, mut looks) = (String::new(), Vec::new());
    // Its case is the whole text's, as a letter's can hang on the ones round it (a word's last
    // sigma), but it is as long whichever, so each part ends where its own case ends it.
    let mut end = 0;
    for part in parts {
        s.push_str(&part.text);
        end += case.kept().apply(part.text).len();
        looks.push((end, part.look));
    }
    let s = case.kept().apply(s);
    // The lines, as where their words are in `s`.
    let lines: Vec<(Vec<Range<usize>>, bool)> = if wrap {
        let (px, spacing) = wrap_px(size, style);
        let measure = |line: &[Range<usize>]| {
            let (text, looks) = (crate::report::joined(&s, line), line_looks(&looks, line));
            let (lo, hi) = Line::new(&text, Some(&looks), size as f32).extent(px, style.face, spacing);
            f64::from(if style.align == TextAlign::Left { hi } else { hi - lo })
        };
        crate::report::wrap_ranges(&s, width_mm * WRAP_PX_PER_MM, measure, MAX_TEXT_LINES)
    } else {
        let mut at = 0;
        let whole = |l: &str| {
            let line = at..at + l.strip_suffix('\n').map_or(l, |l| l.strip_suffix('\r').unwrap_or(l)).len();
            at += l.len();
            (vec![line], false)
        };
        s.split_inclusive('\n').map(whole).collect()
    };
    let mut drawn = lines.iter().map(|(line, _)| crate::report::joined(&s, line)).collect::<Vec<_>>().join("\n");
    // A blank last line counts, as it does in a text without marks.
    if !wrap && lines.last().is_some_and(|(line, _)| line.iter().all(|r| r.is_empty())) {
        drawn.push('\n');
    }
    let mut rest = Vec::new();
    if lines.len() > MAX_TEXT_LINES {
        let mut from = lines.last().and_then(|(line, _)| line.last()).map_or(s.len(), |r| r.end);
        for &(end, look) in &looks {
            if s.get(from..end).is_some_and(|part| !part.trim().is_empty()) {
                rest.push(look);
            }
            from = from.max(end);
        }
    }
    DrawnText {
        rest,
        s: drawn,
        spread: if style.justify { lines.iter().map(|(_, broken)| *broken).collect() } else { Vec::new() },
        looks: lines.iter().map(|(line, _)| line_looks(&looks, line)).collect(),
        size: size as f32,
    }
}

/// The looks of a line of words at `line` in a text of `looks`, a space between each two in the
/// look of the one before it.
fn line_looks(looks: &[PartLook], line: &[Range<usize>]) -> Vec<PartLook> {
    let mut out: Vec<PartLook> = Vec::new();
    let mut len = 0;
    for (i, word) in line.iter().enumerate() {
        if i > 0
            && let Some(last) = out.last_mut()
        {
            len += 1;
            last.0 = len;
        }
        let start = len;
        for &(end, look) in &looks[looks.partition_point(|l| l.0 <= word.start)..] {
            len = start + end.min(word.end) - word.start;
            match out.last_mut() {
                Some(last) if last.1 == look => last.0 = len,
                _ => out.push((len, look)),
            }
            if end >= word.end {
                break;
            }
        }
    }
    out
}
