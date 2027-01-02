//! Text in a box: style, wrapping, vertical alignment and drawing.

use super::*;

/// What a text element's letters are drawn with besides their colour: the halo behind them, and
/// the outline along their edges and what fills them (#3459).
#[derive(Clone, Copy, Default)]
pub(crate) struct TextLook {
    pub(crate) halo: TextHalo,
    pub(crate) outline: Option<TextOutline>,
    pub(crate) fill: TextFill,
}

impl TextLook {
    /// Its outline's width in points, brought into its range; 0 without one.
    pub(crate) fn outline_width(self) -> f32 {
        self.outline.map_or(0.0, |o| o.in_range().width as f32)
    }
}

/// How a text element's lines are drawn, beyond their size and colour.
#[derive(Clone, Copy)]
pub(crate) struct TextStyle {
    /// Bold, italic and the family.
    pub(crate) face: text::Face,
    pub(crate) align: TextAlign,
    /// Letter spacing in points.
    pub(crate) spacing: f32,
    /// Where its block of lines sits down its box ([`block_shift`]).
    pub(crate) valign: TextVAlign,
    /// The distance between its lines, a multiple of the usual (0.5 to 3).
    pub(crate) line_spacing: f32,
    /// Justified (#5198): its wrapped lines spread to its box's width ([`drawn_lines`]), the
    /// rest at the left.
    pub(crate) justify: bool,
}

impl TextStyle {
    /// This style with a text's block alignment and line spacing, brought into range here, so every
    /// reader of `line_spacing` may trust it: an unknown alignment is the top, and the spacing is
    /// as [`rustgis_map::layout::line_spacing_in_range`] reads it (not finite is the usual one, one
    /// outside 0.5..=3 the nearer limit). The usual spacing is exactly 1, so a plain text is placed
    /// as it always was.
    pub(crate) fn with_block(self, valign: TextVAlign, line_spacing: f64) -> TextStyle {
        TextStyle { valign: valign.kept(), line_spacing: rustgis_map::layout::line_spacing_in_range(line_spacing) as f32, ..self }
    }

    /// This style justified when `on` (#5198), its lines that aren't spread then at the left
    /// whatever its alignment; not justified otherwise.
    pub(crate) fn justified(self, on: bool) -> TextStyle {
        if on { TextStyle { justify: true, align: TextAlign::Left, ..self } } else { TextStyle { justify: false, ..self } }
    }
}

/// A text element's style: its face in an installed family by name (#762), else its generic one.
/// The app doesn't wait for the font index while it is being built; a script or the command line
/// builds it now (`families::find_ready`). One for the page, its clipping check and the SVG, so
/// each measures and breaks a text alike.
pub(crate) fn text_style(
    bold: bool,
    italic: bool,
    font: rustgis_map::layout::FontFamily,
    font_name: Option<&str>,
    align: TextAlign,
    letter_spacing: f64,
) -> TextStyle {
    let family = font_name.and_then(crate::families::find_ready);
    let face = text::Face { bold, italic, serif: font == rustgis_map::layout::FontFamily::Serif, family };
    TextStyle { face, align, spacing: letter_spacing as f32, valign: TextVAlign::Top, line_spacing: USUAL_LINE_SPACING, justify: false }
}

/// Pixels per millimetre a wrapped text's lines are measured at (300 dpi), whatever the
/// resolution it is drawn at, so the layout view, each export and the SVG break the same lines.
pub(super) const WRAP_PX_PER_MM: f64 = 300.0 / 25.4;

/// The size of a text's letters and the spacing between them, in pixels, where its wrap is measured.
pub(super) fn wrap_px(size: f64, style: TextStyle) -> (f32, f32) {
    let ppp = (WRAP_PX_PER_MM / PT_PER_MM) as f32;
    ((size as f32).clamp(2.0, 400.0) * 1.33 * ppp, style.spacing * 1.33 * ppp)
}

/// A wrapped text (#2346) as the lines it is drawn in, joined by line breaks: each of its own
/// lines broken at spaces to fit `width` mm at `size` points, a word wider than that broken
/// across lines ([`crate::report::wrap_lines`]). A line is measured as [`text_block`] places it:
/// a left-aligned one from the box's edge to its ink's right, an aligned one by its ink.
pub(crate) fn wrapped(s: &str, width: f64, size: f64, style: TextStyle) -> String {
    wrapped_marked(s, width, size, style).into_iter().map(|(line, _)| line).collect::<Vec<_>>().join("\n")
}

/// [`wrapped`]'s lines, each with whether the wrap broke it off its paragraph
/// ([`crate::report::wrap_lines_marked`]).
fn wrapped_marked(s: &str, width: f64, size: f64, style: TextStyle) -> Vec<(String, bool)> {
    let (px, spacing) = wrap_px(size, style);
    let measure = |t: &str| {
        let (lo, hi) = text::styled_extent(t, px, style.face, spacing);
        f64::from(if style.align == TextAlign::Left { hi } else { hi - lo })
    };
    // Lines past the 200 a text draws aren't broken: one more, with text, tells the cut-off check
    // it goes on.
    crate::report::wrap_lines_marked(s, width * WRAP_PX_PER_MM, measure, 200)
}

/// A text element's lines as they are drawn, from its text with its tokens filled in ([`expand`]):
/// in its case, then, when it wraps, broken to its box `width_mm` wide ([`wrapped`]), so an upper
/// case text breaks at its own, wider, width. One for the page, its cut-off check and the SVG, so
/// they draw and count the same lines. Those that don't fit its box are left out from the bottom
/// whatever its block alignment: a block taller than its box starts at its top ([`block_shift`]).
///
/// With them, which of its lines are spread to its box's width (#5198): a justified text's lines
/// that its wrap broke off a paragraph. A paragraph's last line, so one that ends in
/// a line break, isn't, nor is any line of a text that doesn't wrap or isn't justified (the list
/// is then empty). Whether a line has the spaces to spread is [`spread_line`]'s to say.
pub(crate) fn drawn_lines(expanded: String, case: TextCase, wrap: bool, width_mm: f64, size: f64, style: TextStyle) -> (String, Vec<bool>) {
    let s = case.kept().apply(expanded);
    if !wrap {
        return (s, Vec::new());
    }
    let lines = wrapped_marked(&s, width_mm, size, style);
    let spread = if style.justify { lines.iter().map(|(_, broken)| *broken).collect() } else { Vec::new() };
    (lines.into_iter().map(|(line, _)| line).collect::<Vec<_>>().join("\n"), spread)
}

/// A spread line (#5198) as the pieces it is drawn in: each word with the spaces after it, and
/// where its pen starts, in pixels from the box's left edge, with every space between two words
/// widened alike so the line's ink ends on `width`. Only spaces (U+0020) widen; letters keep
/// their spacing. `None`, so the line is drawn at the left as it is, when it has no space between
/// two words, or no room to spread into (it already reaches `width`, a word would end past it, or
/// a measure isn't a number).
pub(crate) fn spread_line<'a>(line: Line<'a>, width: f32, px: f32, face: text::Face, spacing: f32) -> Option<Vec<(Line<'a>, f32)>> {
    let body = line.text.trim_end_matches(' ');
    let lead = body.len() - body.trim_start_matches(' ').len();
    let (head, words) = body.split_at(lead);
    let gaps = words.matches(' ').count();
    if gaps == 0 {
        return None;
    }
    // Each piece, its pen's start unspread, and how many widened spaces come before it.
    let mut pieces = Vec::new();
    let mut pen = 0.0;
    if !head.is_empty() {
        let head = line.part(0..lead);
        pieces.push((head, 0.0, 0));
        pen = head.advance(px, face, spacing);
    }
    let (mut before, mut at) = (0, lead);
    for word in words.split_inclusive(' ') {
        let piece = line.part(at..at + word.len());
        pieces.push((piece, pen, before));
        pen += piece.advance(px, face, spacing);
        before += word.matches(' ').count();
        at += word.len();
    }
    let &(last, last_pen, _) = pieces.last()?;
    let extra = (width - last_pen - last.extent(px, face, spacing).1) / gaps as f32;
    if !(extra.is_finite() && extra > 0.0) {
        return None;
    }
    let spread: Vec<_> = pieces.into_iter().map(|(p, pen, n)| (p, pen + extra * n as f32)).collect();
    // A negative spacing can draw a word's letters back over each other, so its ink may end past
    // the next word's: a line whose words would reach past `width` stays as it is.
    let fits = spread.iter().all(|&(p, pen)| pen + p.extent(px, face, spacing).1 <= width + 0.5);
    fits.then_some(spread)
}

/// [`spread_line`] of a line in one look, its pieces as their words.
#[cfg(test)]
pub(crate) fn spread_pieces(line: &str, width: f32, px: f32, face: text::Face, spacing: f32) -> Option<Vec<(&str, f32)>> {
    let pieces = spread_line(Line::new(line, None, 1.0), width, px, face, spacing)?;
    Some(pieces.into_iter().map(|(p, pen)| (p.text, pen)).collect())
}

/// [`spread_line`] for a box `width_mm` wide and a text of `size` points, the pens' starts in
/// mm, measured at the resolution a wrap is (300 dpi): for a writer that places words on the page
/// itself (the SVG).
pub(crate) fn spread_pieces_mm(line: Line, width_mm: f64, size: f64, style: TextStyle) -> Option<Vec<(Line, f64)>> {
    let (px, spacing) = wrap_px(size, style);
    let pieces = spread_line(line, (width_mm * WRAP_PX_PER_MM) as f32, px, style.face, spacing)?;
    Some(pieces.into_iter().map(|(p, pen)| (p, f64::from(pen) / WRAP_PX_PER_MM)).collect())
}

/// The most lines a text draws.
pub(super) const MAX_TEXT_LINES: usize = 200;

/// How tall the block of `words`' lines is, in lines of the text's own size: each line as tall as
/// its largest part ([`Line::scale`]), the pitch of all but the last times `line_spacing`. 0
/// without a line.
pub(super) fn block_lines(words: Words, line_spacing: f64) -> f64 {
    let (mut above, mut last) = (0.0, None);
    for (line, _) in words.lines().take(MAX_TEXT_LINES) {
        above += last.replace(f64::from(line.scale())).unwrap_or(0.0);
    }
    last.map_or(0.0, |last| last + above * line_spacing)
}

/// [`block_shift`] for the text `words` as it is drawn ([`drawn_text`]), by its lines. A text of more
/// lines than a text draws is cut at them, so it starts at the top like any block that doesn't fit
/// its box, though the lines kept would: one rule for the page, its cut-off check, a turned text's
/// picture and the SVG.
pub(crate) fn text_shift(valign: TextVAlign, box_h: f64, px: f64, words: Words, line_spacing: f64) -> f64 {
    let cut = words.s.lines().nth(MAX_TEXT_LINES).is_some();
    if cut { 0.0 } else { block_shift(valign, box_h, px, block_lines(words, line_spacing)) }
}

/// How far down its box of `box_h` pixels a text's block as tall as `lines` lines at `px` pixels
/// ([`block_lines`]) starts: 0 at the top; half the room it leaves in the middle;
/// all of it at the bottom, its last line's pitch ending on the box's bottom edge. A block taller
/// than its box (or with no line) starts at its top whatever its alignment, so its first lines are
/// the ones kept and none is drawn above the box.
pub(crate) fn block_shift(valign: TextVAlign, box_h: f64, px: f64, lines: f64) -> f64 {
    if lines == 0.0 || valign.kept() == TextVAlign::Top {
        return 0.0;
    }
    let block = px * 1.25 * lines;
    let free = box_h - block;
    // A measure not a number, or past any page, is no room.
    if !free.is_finite() || free <= 0.0 {
        return 0.0;
    }
    match valign.kept() {
        TextVAlign::Middle => free / 2.0,
        TextVAlign::Bottom => free,
        _ => 0.0,
    }
}

/// The lines a wrapped text element (#2346), upright and without letter spacing or a named family,
/// is drawn in: `s`, its text with the dynamic text filled in, in a box `width` mm wide. For a
/// caller that sizes the box around the text.
pub fn wrapped_lines(s: &str, width: f64, size: f64, bold: bool, font: rustgis_map::layout::FontFamily, align: TextAlign) -> Vec<String> {
    wrapped(s, width, size, text_style(bold, false, font, None, align, 0.0)).lines().map(str::to_string).collect()
}

/// The usual line spacing ([`rustgis_map::layout::LINE_SPACING`]) as the drawing holds it.
pub(super) const USUAL_LINE_SPACING: f32 = rustgis_map::layout::LINE_SPACING as f32;

/// The distance between two lines of text at `size` points, in mm, at the usual line spacing (1),
/// as [`text_block`] sets them there; a text's line spacing multiplies it.
pub fn line_pitch_mm(size: f64) -> f64 {
    size.clamp(2.0, 400.0) * 1.33 * 1.25 * 25.4 / 96.0
}

/// The part of a text element's box (pixels, from its top-left corner) [`text_block`] inks, a line's
/// height more each way: across, its lines as each is aligned (past the box where one overruns
/// it); down, its lines from where its block starts ([`block_shift`]), or the box and the line
/// [`text_block`] still draws past it. `None` when it has no line.
pub(super) fn text_area(r: Rect, words: Words, size: f32, style: TextStyle, ppp: f64) -> Option<Rect> {
    let px = size.clamp(2.0, 400.0) * 1.33 * ppp as f32;
    let spacing = style.spacing * 1.33 * ppp as f32;
    let w = r.width();
    // Its tallest line's size.
    let mut tall = 0.0_f32;
    let (mut x0, mut x1) = (f32::INFINITY, f32::NEG_INFINITY);
    for (line, spread) in words.lines().take(200) {
        let (lo, hi) = line.extent(px, style.face, spacing);
        // A spread line's ink ends on the box's right edge.
        let spread = spread && spread_line(line, w, px, style.face, spacing).is_some();
        // Where `text_block` puts the ink: from the edge (left), or by the ink (centre, right).
        let (a, b) = match style.align {
            TextAlign::Left if spread => (lo, w),
            TextAlign::Left => (lo, hi),
            TextAlign::Center => ((w - (hi - lo)) / 2.0, (w + (hi - lo)) / 2.0),
            TextAlign::Right => (w - (hi - lo), w),
        };
        (x0, x1, tall) = (x0.min(a), x1.max(b), tall.max(px * line.scale()));
    }
    // Down to its last line, where its block alignment and line spacing put it.
    let spaced = f64::from(style.line_spacing);
    let shift = text_shift(style.valign, f64::from(r.height()), f64::from(px), words, spaced) as f32;
    let block = block_lines(words, spaced) as f32 * px * 1.25;
    let down = (r.height() + tall).min(shift + block);
    (tall > 0.0).then(|| Rect::from_ltrb(x0 - tall, shift - tall, x1 + tall, down + tall)).flatten()
}

/// Draws with `draw` (given the box to draw in and how many of the page's pixels one of its own
/// is) turned `degrees` clockwise about the centre of `r`: kept turned on a recording canvas (a
/// vector PDF), else drawn upright in a picture of `area` (pixels from the box's top-left corner:
/// what it inks), which is placed turned. A picture past the page's budget is drawn at a lower
/// resolution and scaled up, as a frame that large is. Its size is at least a pixel and at most
/// the budget, and `r` and `area` have a size, so the picture is always made.
///
/// A quarter turn at full resolution maps the picture's pixels one for one onto the page's: it is
/// placed on whole pixels and not filtered, the part of a pixel that moved it drawn into the
/// picture instead, so its text is sampled once, as upright text is, and keeps as sharp. Another
/// turn is sampled once more, by the turn.
pub(super) fn draw_turned_box(pm: &mut Canvas, r: Rect, degrees: f32, area: Rect, draw: impl FnOnce(&mut Canvas, Rect, f64)) {
    let (cx, cy) = (r.x() + r.width() / 2.0, r.y() + r.height() / 2.0);
    if pm.is_recording() {
        pm.with_transform(Transform::from_rotate_at(degrees, cx, cy), |c| draw(c, r, 1.0));
        return;
    }
    let (w, h) = (f64::from(area.width()), f64::from(area.height()));
    let k = (MAX_PIXELS / (w * h)).sqrt().min(MAX_SIDE / w.max(h)).min(1.0) as f32;
    let (pw, ph) = ((w as f32 * k).ceil().max(1.0), (h as f32 * k).ceil().max(1.0));
    let mut place =
        Transform::from_scale(1.0 / k, 1.0 / k).post_translate(r.x() + area.x(), r.y() + area.y()).post_rotate_at(degrees, cx, cy);
    let quarter = k == 1.0 && degrees.rem_euclid(90.0) == 0.0;
    let (mut dx, mut dy) = (0.0, 0.0);
    if quarter {
        // Its turn exactly (0 or ±1 each way), and its corner on a whole pixel: the picture's
        // content moves back by as much, turned back (the turn's inverse is its transpose).
        let [sx, ky, kx, sy] = [place.sx, place.ky, place.kx, place.sy].map(f32::round);
        let (ex, ey) = (place.tx.round() - place.tx, place.ty.round() - place.ty);
        (dx, dy) = (-(sx * ex + ky * ey), -(kx * ex + sy * ey));
        place = Transform::from_row(sx, ky, kx, sy, place.tx.round(), place.ty.round());
    }
    // The box in the picture: its corner `area`'s offset away from the picture's (and less than a
    // pixel more, within the room `area` leaves round the ink).
    let inner = Rect::from_xywh(-area.x() * k + dx, -area.y() * k + dy, r.width() * k, r.height() * k);
    let Some(inner) = inner else { return };
    let Some(mut pic) = Canvas::try_new(pw as u32, ph as u32) else {
        pm.mark_allocation_failed();
        return;
    };
    draw(&mut pic, inner, f64::from(k));
    if pic.allocation_failed() {
        pm.mark_allocation_failed();
        return;
    }
    let quality = if quarter { tiny_skia::FilterQuality::Nearest } else { tiny_skia::FilterQuality::Bilinear };
    let paint = PixmapPaint { quality, ..PixmapPaint::default() };
    pm.draw_pixmap(0, 0, pic.pixmap().as_ref(), &paint, place, None);
}

/// Text in an element: lines split at `\n`, the block of them at the top, middle or bottom of the
/// box ([`block_shift`]) and spaced by the style's line spacing, each placed by the style's
/// alignment. A block taller than its box starts at its top whatever its alignment, so its first
/// lines are drawn and the ones past the box left out ([`text_losses`] counts them). A centred or
/// right-aligned line wider than the element runs out past its left edge, as a left-aligned one
/// runs past its right.
///
/// A halo that shows ([`TextHalo::drawn`]) is one coat round every line, drawn before any line's
/// text, so none covers the line above it. Each line's outline is drawn with its letters (#3459).
/// Letters without a fill are filled when there is no outline ([`text::styled_outlined_at`]).
///
/// A justified text's line to spread ([`drawn_lines`]) is drawn a word at a time, its spaces
/// widened so it ends on the box's right edge ([`spread_line`]); its outline goes with each
/// word, and on a recording each word stays text. So does each part of a marked text's line
/// (#5198), in its own look on the line's one baseline, its halo the text's. A line is as tall as
/// its largest part.
#[expect(clippy::too_many_arguments, reason = "the box, the words and their look, and the page's scale")]
pub(super) fn text_block<'w>(
    pm: &mut Canvas,
    r: Rect,
    words: Words<'w>,
    size: f32,
    color: Rgba,
    look: TextLook,
    style: TextStyle,
    ppp: f64,
) {
    text_blocks(pm, std::iter::once((r, words)), size, color, look, style, ppp);
}

/// Place the whole element before painting its single halo, including
/// fragments on opposite sides of a notch or on overlapping rows.
pub(super) fn text_blocks<'w>(
    pm: &mut Canvas,
    blocks: impl IntoIterator<Item = (Rect, Words<'w>)>,
    size: f32,
    color: Rgba,
    look: TextLook,
    style: TextStyle,
    ppp: f64,
) {
    let px = size.clamp(2.0, 400.0) * 1.33 * ppp as f32;
    // Letter spacing is in points, as the size is.
    let spacing = style.spacing * 1.33 * ppp as f32;
    let mut placed = Vec::new();
    let mut place = |line: Line<'w>, left: f32, y: f32| {
        placed.extend(line.pieces(px, style.face, spacing).map(|p| (p.text, left + p.pen, y + p.down, p.px, p.face, p.color)));
    };
    for (r, words) in blocks {
        let shift = text_shift(style.valign, f64::from(r.height()), f64::from(px), words, f64::from(style.line_spacing)) as f32;
        // A line's middle is 0.6 of its size under its top, so it moves with the line's own.
        let (mut y, mut tall) = (r.y() + shift + px * 0.6, px);
        for (line, spread) in words.lines().take(200) {
            let own = px * line.scale();
            y += (own - tall) * 0.6;
            tall = own;
            if y > r.y() + r.height() + tall {
                break;
            }
            if spread && let Some(pieces) = spread_line(line, r.width(), px, style.face, spacing) {
                for (piece, pen) in pieces {
                    place(piece, r.x() + pen, y);
                }
                y += tall * 1.25 * style.line_spacing;
                continue;
            }
            // Centred and right-aligned lines are placed by the ink they draw (italic overhang and a
            // negative spacing included), which an advance doesn't measure; left-aligned ones start
            // at the edge as plain text always has.
            let left = match style.align {
                TextAlign::Left => r.x(),
                aligned => {
                    let (ink_left, ink_right) = line.extent(px, style.face, spacing);
                    let free = r.width() - (ink_right - ink_left);
                    r.x() + if aligned == TextAlign::Center { free / 2.0 } else { free } - ink_left
                }
            };
            place(line, left, y);
            y += tall * 1.25 * style.line_spacing;
        }
    }
    if let Some(halo) = look.halo.drawn(halo_ink(color, placed.iter().map(|p| p.5))) {
        // One call, so one coat: a see-through halo doesn't double between words or lines (#5972).
        let parts: Vec<_> = placed
            .iter()
            // A part in a clear colour takes none, as a clear text doesn't.
            .filter(|(.., own)| own.unwrap_or(color).a() > 0)
            .map(|&(piece, left, y, px, face, _)| (piece, left, y, px, face))
            .collect();
        text::line_halo_at(pm, &parts, spacing, halo, ppp as f32);
    }
    // The outline's width is in points, as the size is.
    let outline = look.outline.map(|o| (o.color, look.outline_width() * 1.33 * ppp as f32));
    // A hatch's angle in radians, its spacing and width in pixels: points, as the size is.
    let fill = match look.fill.kept() {
        TextFill::Solid | TextFill::Invalid => text::LetterFill::Solid,
        TextFill::None => text::LetterFill::None,
        TextFill::Hatch(h) => {
            let (spacing, width) = h.drawn(f64::from(size));
            let pixels = |v: f64| (v * 1.33 * ppp) as f32;
            text::LetterFill::Hatch(crate::vector::GlyphHatch {
                angle: h.angle.to_radians() as f32,
                spacing: pixels(spacing),
                width: pixels(width),
                slant: 0.0,
            })
        }
    };
    for (piece, left, y, px, face, own) in placed {
        text::styled_outlined_at(pm, piece, left, y, px, (own.unwrap_or(color), fill), face, spacing, outline);
    }
}

#[cfg(test)]
mod allocation_tests {
    use super::*;

    #[test]
    fn turned_text_box_allocation_failure_marks_its_canvas_incomplete() {
        let mut canvas = Canvas::new(100, 100).unwrap();
        let r = Rect::from_xywh(10.0, 10.0, 20.0, 10.0).unwrap();
        crate::canvas::FAIL_SIDE.set(Some((20, 10)));
        draw_turned_box(&mut canvas, r, 20.0, r, |_, _, _| {});
        crate::canvas::FAIL_SIDE.set(None);
        assert!(canvas.allocation_failed());
    }
}
