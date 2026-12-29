//! A point layer's rows of sizes drawn as one block (#3347): its markers one inside another on a
//! common base, each led to its value.

use super::*;
use std::borrow::Cow;

/// The width in points of the line that edges a bare marker, which grows only as the marker does,
/// and of the leaders at the default size, which follow the legend's.
const EDGE: f32 = 0.5;
/// The least two labels' middles are apart in a block, in points at the default size: a line of
/// their text, closer than rows are.
pub(super) const LINE: f32 = 12.0;

/// What a marker of a block takes at the frame's scale, in points: how far its ink reaches above
/// and below its point, and the square its row would give it ([`point_side`]), which can be larger.
#[derive(Clone, Copy)]
pub(in crate::layout) struct Ink {
    up: f32,
    down: f32,
    pub(super) side: f32,
    /// Drawn in a patch of the legend's own (#3735): without stacked strokes.
    plain: bool,
    /// Its patch gives the outline's width, which is final: no edge is added to it.
    no_edge: bool,
    /// The legend gives it a title (#5196), which a block doesn't draw.
    pub(super) detailed: bool,
}

impl Ink {
    /// From the marker's top to its bottom, which stands on the block's base.
    pub(super) fn height(self) -> f32 {
        self.up + self.down
    }

    /// What it takes `points` times as large ([`grown`]).
    fn times(self, points: f32) -> Ink {
        let side = grown(self.side, points);
        let (up, down) = (self.up * points, self.down * points);
        // One past the largest a legend draws is cut to its square.
        let (up, down) = if up + down > MAX_LEGEND_SIDE as f32 { (side / 2.0, side / 2.0) } else { (up, down) };
        Ink { up, down, side, ..self }
    }
}

/// The symbol and stacked strokes a block draws for `s` with `strokes` at the reference factor
/// `k`. Each marker that shows and has no outline of its own gets one in `ink`: the symbol's, or
/// each such mark of its stack. One sized zero or with a fully transparent fill gets none.
fn edged<'a>(
    s: &rustgis_map::Symbol,
    strokes: &'a [rustgis_map::LineStroke],
    k: f32,
    ink: Rgba,
) -> (rustgis_map::Symbol, Cow<'a, [rustgis_map::LineStroke]>) {
    let bare = |size: f32, fill: Rgba, outline: Option<Rgba>, width: f32| {
        size > 0.0 && fill.a() > 0 && !(outline.is_some_and(|c| c.a() > 0) && width > 0.0)
    };
    let (mut symbol, mut stack) = (*s, Cow::Borrowed(strokes));
    if point_marks::plain(strokes, 0.0) {
        if bare(s.size, s.fill, Some(s.stroke), s.stroke_width) {
            (symbol.stroke, symbol.stroke_width) = (ink, EDGE / k);
        }
        return (symbol, stack);
    }
    for st in stack.to_mut() {
        let (fill, width) = (st.color.unwrap_or(s.fill), st.width.unwrap_or(s.stroke_width));
        if let Some(m) = &mut st.markers
            && matches!(m.mark, rustgis_map::LineMark::Marker(_))
            && bare(m.size, fill, m.outline, width)
        {
            (m.outline, st.width) = (Some(ink), Some(EDGE / k));
        }
    }
    (symbol, stack)
}

/// The [`Ink`] of the layer `l`'s marker `s` with its stacked `strokes` at 1:`scale`, as a block
/// draws it ([`edged`]); one with no ink takes nothing.
fn ink_of(l: &rustgis_map::Layer, s: &rustgis_map::Symbol, strokes: &[rustgis_map::LineStroke], scale: f64, no_edge: bool) -> Ink {
    let side = point_side(l, s, strokes, scale);
    // One its row would give no room is not drawn.
    if side <= 0.0 {
        return Ink { up: 0.0, down: 0.0, side: 0.0, plain: false, no_edge: false, detailed: false };
    }
    let k = l.size_factor(scale);
    // Its colour changes nothing here.
    let (symbol, stack) = if no_edge { (*s, Cow::Borrowed(strokes)) } else { edged(s, strokes, k, INK) };
    let Some((up, down)) = point_marks::ink_reach(&symbol, &stack) else {
        return Ink { up: 0.0, down: 0.0, side: 0.0, plain: false, no_edge: false, detailed: false };
    };
    Ink { up: up * k, down: down * k, side, plain: false, no_edge, detailed: false }
}

/// The row of the sizes `entries` of the point layer `l` at 1:`scale`: the tallest marker first.
///
/// An entry with a patch of the legend's own (#3735) takes its colours and draws no stacked strokes,
/// as its row would.
pub(super) fn block<'a>(l: &'a rustgis_map::Layer, entries: Vec<(LegendEntry, super::details::Own)>, scale: f64) -> LegendRow<'a> {
    let mut block: Vec<(LegendEntry, Ink)> = entries
        .into_iter()
        .map(|(mut en, own)| {
            let patch = own.patch;
            if let Some(patch) = patch {
                en.symbol = patch.apply(&en.symbol);
            }
            let plain = patch.is_some();
            let no_edge = patch.is_some_and(|p| p.width.is_some());
            let ink = ink_of(l, &en.symbol, if plain { &[] } else { row_strokes(l, &en) }, scale, no_edge);
            let ink = Ink { plain, detailed: own.detail.is_some(), ..ink };
            (en, ink)
        })
        .collect();
    // The entries list the smallest value first. The sort is stable, so reversed before it, markers
    // of one size are labelled from the largest value down, as the others are.
    block.reverse();
    block.sort_by(|a, b| b.1.height().total_cmp(&a.1.height()));
    LegendRow::Sizes(l, block)
}

/// The heights of a block's markers drawn `points` times as large, in its order.
pub(super) fn heights(block: &[(LegendEntry, Ink)], points: f32) -> Vec<f32> {
    block.iter().map(|(_, ink)| ink.times(points).height()).collect()
}

/// Where a block's parts go, in points from its top, its labels' lines `line` high, its
/// markers `sides` high, the tallest first: the base they stand on, each label's middle, and the
/// block's height. A label is level with the top of its marker, or a line under the label above
/// where the tops are closer than that.
pub(super) fn places(sides: &[f32], line: f32) -> (f32, Vec<f32>, f32) {
    let base = line / 2.0 + sides.first().copied().unwrap_or(0.0);
    let mut above = f32::NEG_INFINITY;
    let middles: Vec<f32> = sides
        .iter()
        .map(|&side| {
            above = (base - side).max(above + line);
            above
        })
        .collect();
    let height = middles.last().map_or(base, |&m| (m + line / 2.0).max(base));
    (base, middles, height)
}

/// Draws a block ([`block`]) of the layer `l` from `y` down: its markers in the column of swatches
/// `column` pixels wide from `x`, over one another from the largest, composited as one when the
/// layer is see-through (`opacity`) or casts a drop shadow or outer glow ([`beneath`]), which are
/// cut to the block's rows, from `lead` pixels left of its column; then each one's leader, from its
/// top to its label at `text_x`, in `label_ink` and `face`. A marker with no edge of its own gets
/// one in the legend's `ink`, so that nested markers of one fill can be told apart. The layer's
/// markers are `k` times their size at the frame's scale, and drawn `points` times that, edges
/// included. `size` times the default, `ppp` pixels a point; in the legend's halo pass, its labels'
/// halos alone.
pub(super) fn draw(
    pm: &mut Canvas,
    (x, y, column, lead): (f32, f32, f32, f32),
    (l, block): (&rustgis_map::Layer, &[(LegendEntry, Ink)]),
    (opacity, k, points): (f32, f32, f32),
    (size, text): (f32, (super::Pass, rustgis_map::layout::TextHalo, f32)),
    (text_x, ink, label_ink, face, label): (f32, Rgba, Rgba, crate::text::Face, rustgis_map::layout::LegendLevel),
) {
    let (pass, _, ppp) = text;
    let (base, middles, height) = places(&heights(block, points), LINE * size * label.row_factor());
    let (cx, base) = (x + column / 2.0, y + base * ppp);
    let inks: Vec<Ink> = block.iter().map(|(_, ink)| ink.times(points)).collect();
    let max_side = inks.iter().map(|ink| ink.side * ppp).fold(0.0, f32::max);
    // Its markers and leaders take no halo. A block whose markers show no ink needs no picture.
    if pass == super::Pass::Ink && max_side > 0.0 {
        // Room round each marker's box for an edge it didn't have.
        let room = EDGE * points * ppp;
        let widest = max_side + 2.0 * room;
        let markers = |c: &mut Canvas, (left, top): (f32, f32)| {
            let mut missed = false;
            for ((en, _), ink_box) in block.iter().zip(&inks) {
                // A marker sized zero has no ink to edge or to draw.
                if ink_box.side <= 0.0 {
                    continue;
                }
                let strokes = if ink_box.plain { &[] } else { row_strokes(l, en) };
                let (symbol, strokes) =
                    if ink_box.no_edge { (en.symbol, Cow::Borrowed(strokes)) } else { edged(&en.symbol, strokes, k, ink) };
                let across = ink_box.side * ppp + 2.0 * room;
                // Its point as far above the base as its ink reaches below it.
                let cy = base - ink_box.down * ppp;
                let cell = (cx - across / 2.0 - left, cy - across / 2.0 - top, across, across);
                missed |= !point_swatch(c, cell, (&symbol, &in_levels(l, &strokes)), 1.0, ppp * k * points);
            }
            if missed {
                crate::approximations::legend_swatch_left_out(&l.name);
            }
        };
        // The block casts its drop shadow and outer glow (#3734) as one, as the map's layer does,
        // cut to its rows from the room left of its column to its labels.
        let cast = beneath(l, opacity).is_some_and(|b| {
            let cut = (x - lead, y, text_x - x + lead, height * ppp);
            // Its markers' ink, which stands on the base.
            let tallest = inks.iter().map(|ink| ink.height()).fold(0.0, f32::max) * ppp;
            // A block whose markers show no ink ([`ink_of`]) casts no shadow: none of it is cut off.
            let ink = Rect::from_ltrb(cx - widest / 2.0 + room, base - tallest, cx + widest / 2.0 - room, base).filter(|_| tallest > 0.0);
            let drawn = composited(pm, cut, opacity, |c, at| {
                // Said only of a block that shows.
                say_past_row(l, b, ink, cut, ppp * k * points);
                markers(c, at);
                cast_beneath(c, l, b, ppp * k * points);
            });
            if !drawn {
                // No picture to cast them in: the markers alone, as without them, and said.
                crate::approximations::legend_shadow_left_out(&l.name, b.what());
            }
            drawn
        });
        if !cast && opacity >= 0.999 {
            markers(pm, (0.0, 0.0));
        } else if !cast && opacity > 0.0 && !composited(pm, (cx - widest / 2.0, y, widest, height * ppp), opacity, markers) {
            crate::approximations::legend_swatch_left_out(&l.name);
        }
    }
    let stroke = Stroke { width: EDGE * size * ppp, ..Stroke::default() };
    for (((en, _), ink_box), middle) in block.iter().zip(&inks).zip(middles) {
        let (top, middle) = (base - ink_box.height() * ppp, y + middle * ppp);
        if pass == super::Pass::Ink {
            let mut leader = PathBuilder::new();
            leader.move_to(cx, top);
            // Level to the column's edge, then to a label pushed down.
            if middle - top > 0.01 {
                leader.line_to(x + column, top);
            }
            leader.line_to(text_x - 2.0 * size * ppp, middle);
            if let Some(path) = leader.finish() {
                pm.stroke_path(&path, &paint(ink, 1.0), &stroke, Transform::identity(), None);
            }
        }
        super::legend_line(pm, &en.label, (text_x, middle), LEGEND_LABEL_PT * size * label.factor() * 1.33 * ppp, label_ink, face, text);
    }
}

#[cfg(test)]
mod tests;
