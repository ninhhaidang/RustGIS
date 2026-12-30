//! The symbol a legend row shows.

use super::*;
use rustgis_map::LineStroke;
use rustgis_map::layout::{LegendLinePatch, LegendPatchShape};
use std::borrow::Cow;

/// A legend entry's symbol `s` of the layer `l` in the box (`x`, `y`, `w`, `h`), with its stacked
/// `strokes` and `fills` (#2490): a point as [`point_swatch`] draws it, or a line or a filled shape a
/// swatch wide in the middle of the box (`across` pixels: the legend's [`Patch`] at its size),
/// by the paths the map draws its features with, its widths at `ppp`. A line or polygon swatch's
/// ink ([`swatch_ink`]) is held to its row's top and bottom and, at its sides, to the `room` (left,
/// right, in pixels) its row leaves empty: left, its indent and what lies left of its column, none
/// at the legend's edge; right, the gap before its text. Stacked, see-through (`opacity`), grown
/// with the layer's reference scale at 1:`scale` or reaching past that, it is composited as one and
/// cut there. A layer's drop shadow and outer glow ([`beneath`]) are cast under any swatch, a
/// point's too, and it is then cut to its row and that room alike. As drawn for the layer's own
/// shape; a legend draws its rows by [`swatch_as`].
#[cfg(test)]
pub(super) fn swatch(
    pm: &mut Canvas,
    cell: (f32, f32, f32, f32),
    l: &rustgis_map::Layer,
    sym: (&rustgis_map::Symbol, &[rustgis_map::LineStroke], &[rustgis_map::fills::FillLayer]),
    opacity: f32,
    scale: f64,
    room: (f32, PatchSize, (f32, f32)),
) {
    swatch_as(pm, cell, (l, l.geometry_type()), sym, opacity, l.size_factor(scale), room);
}

/// [`swatch`] drawn as a feature of the shape `gt`, which a legend's own patch can give a line or
/// polygon layer's row (#3735), at `k` times its symbol's size ([`LegendOptions::size_factor`]).
pub(super) fn swatch_as(
    pm: &mut Canvas,
    (x, y, w, h): (f32, f32, f32, f32),
    (l, gt): (&rustgis_map::Layer, GeometryType),
    (s, strokes, fills): (&rustgis_map::Symbol, &[rustgis_map::LineStroke], &[rustgis_map::fills::FillLayer]),
    opacity: f32,
    k: f32,
    (ppp, across, (lead, gap)): (f32, PatchSize, (f32, f32)),
) {
    // A layer of no opacity shows nothing, so it needs no picture and says nothing.
    if opacity <= 0.0 || opacity.is_nan() {
        return;
    }
    // A line drawn as a box has its strokes on the box's edge.
    let edge = if gt == GeometryType::Polygon && l.geometry_type() == GeometryType::Polyline {
        in_levels(l, strokes)
    } else {
        Cow::Borrowed(&[][..])
    };
    let plain = if gt == GeometryType::Polyline { strokes.is_empty() } else { fills.is_empty() };
    if let Some(b) = beneath(l, opacity) {
        // Cast as the map casts them, at the swatch's own scale, and cut with it.
        let (lo, hi) = (x - lead, x + w + gap);
        let ink = if gt == GeometryType::Point {
            let (r, (cx, cy)) = (point_marks::reach(s, strokes) * ppp * k, (x + w / 2.0, y + h / 2.0));
            Rect::from_ltrb(cx - r, cy - r, cx + r, cy + r)
        } else {
            swatch_ink((x, y, w, h), gt, (s, strokes, fills), (across, ppp * k))
        };
        // Whether the swatch shows ink anywhere, not only in its row: a shadow can be cast into
        // the row from ink outside it. A swatch that shows no ink casts no shadow: none of it is
        // cut off, and none is lost.
        let anywhere = (-1e30, -1e30, 2e30, 2e30);
        let shows = ink.is_some() && shows_ink((x, y, w, h), anywhere, gt, (s, strokes, fills), (across, ppp * k));
        let mut capped = false;
        let cast = composited(pm, (lo, y, hi - lo, h), opacity, |c, (cl, ct)| {
            // Said only of a row that shows, as its marks are.
            say_past_row(l, b, ink.filter(|_| shows), (lo, y, hi - lo, h), ppp * k);
            let cell = (x - cl, y - ct, w, h);
            if gt == GeometryType::Point {
                draw_point(c, (x + w / 2.0 - cl, y + h / 2.0 - ct), s, &in_levels(l, strokes), ppp * k);
            } else if plain {
                flat_swatch(c, cell, gt, (s, &edge), (across, ppp * k));
            } else {
                capped = stacked_swatch(c, cell, l, (s, strokes, fills), (ppp, across), k);
            }
            cast_beneath(c, l, b, ppp * k);
        });
        if cast {
            // A line's marks left out, said as below (its opacity is above 0 here).
            if capped {
                crate::approximations::marks_capped();
            }
            return;
        }
        // No picture to cast them in: the swatch alone, as without them, and said when they would
        // show.
        if shows {
            crate::approximations::legend_shadow_left_out(&l.name, b.what());
        }
    }
    if gt == GeometryType::Point {
        if !point_swatch(pm, (x, y, w, h), (s, &in_levels(l, strokes)), opacity, ppp * k)
            && shows_ink((x, y, w, h), (x, y, w, h), gt, (s, strokes, fills), (across, ppp * k))
        {
            crate::approximations::legend_swatch_left_out(&l.name);
        }
        return;
    }
    // Every line or polygon swatch is cut to its row's top and bottom, so a line wider than its row,
    // or shifted off it, doesn't paint over the rows beside it (#2518), and at its sides to the room
    // its row leaves empty, so it doesn't paint over its label, the column before or past the
    // legend's edge; within those it keeps its ink, as wide as the map draws it (#2581).
    let ink = swatch_ink((x, y, w, h), gt, (s, strokes, fills), (across, ppp * k));
    let (lo, hi) = (x - lead, x + w + gap);
    let within = ink.is_none_or(|b| b.top() >= y - 0.01 && b.bottom() <= y + h + 0.01 && b.left() >= lo - 0.01 && b.right() <= hi + 0.01);
    if plain && opacity >= 0.999 && k == 1.0 && within {
        // A layer with no stack, within its row: the swatch it always had.
        flat_swatch(pm, (x, y, w, h), gt, (s, &edge), (across, ppp));
        return;
    }
    let (left, right) = ink.map_or((x, x + w), |b| (x.min(b.left()).max(lo), (x + w).max(b.right()).min(hi)));
    let mut capped = false;
    let drawn = composited(pm, (left, y, right - left, h), opacity, |c, (cl, ct)| {
        let cell = (x - cl, y - ct, w, h);
        if plain {
            flat_swatch(c, cell, gt, (s, &edge), (across, ppp * k));
        } else {
            capped = stacked_swatch(c, cell, l, (s, strokes, fills), (ppp, across), k);
        }
    });
    if !drawn
        && on_canvas(pm, (left, y, right - left, h))
            .is_some_and(|clip| shows_ink((x, y, w, h), clip, gt, (s, strokes, fills), (across, ppp * k)))
    {
        crate::approximations::legend_swatch_left_out(&l.name);
    }
    // A line's marks left out, said as a line outside any layer.
    if capped {
        crate::approximations::marks_capped();
    }
}

/// A legend row's symbol with its stacked strokes and fills, as [`patched`] gives them.
pub(super) type Patched<'a> = (rustgis_map::Symbol, Cow<'a, [LineStroke]>, &'a [rustgis_map::fills::FillLayer]);

/// Where a line or polygon row draws its swatch: its cell and patch in pixels, and the pixels per
/// point its widths are drawn at.
pub(super) type Placed = ((f32, f32, f32, f32), PatchSize, f32);

/// What a legend row of layer `l` draws with the legend's own `patch` (#3735), as a feature of the
/// shape the patch gives a line or polygon row, else the layer's. Without a patch, all as given. What the patch
/// leaves out stays what the row draws (#3736):
///
/// - A line keeps its stacked `strokes` unless the patch gives an `outline`; its width goes to them,
///   as far as they fit the row drawn at `placed` ([`widened`]). As a box, which is clear inside
///   unless the patch gives a fill, it keeps those the map draws as lines, on the box's edge: its
///   symbol, [`line_symbol`], stands for them, or for the marks of a line of nothing else.
/// - An area keeps its stacked `fills` unless the patch gives a fill or draws it as a line.
/// - A point stays a point, drawn plain from its symbol `s`, without its stacked marks.
pub(super) fn patched<'a>(
    l: &rustgis_map::Layer,
    (s, strokes, fills): (rustgis_map::Symbol, &'a [LineStroke], &'a [rustgis_map::fills::FillLayer]),
    patch: Option<rustgis_map::layout::LegendPatch>,
    placed: Option<Placed>,
) -> (Patched<'a>, GeometryType) {
    let gt = l.geometry_type();
    let Some(patch) = patch else { return ((s, Cow::Borrowed(strokes), fills), gt) };
    let shown = match (gt, patch.shape) {
        (GeometryType::Point, _) | (_, None) => gt,
        (_, Some(rustgis_map::layout::PatchForm::Box)) => GeometryType::Polygon,
        (_, Some(rustgis_map::layout::PatchForm::Line)) => GeometryType::Polyline,
    };
    let clear = rustgis_map::Rgba::new(0, 0, 0, 0);
    if gt != GeometryType::Polyline {
        let fills = if patch.fill.is_some() || shown == GeometryType::Polyline { &[] } else { fills };
        return ((patch.apply(&s), Cow::Borrowed(&[]), fills), shown);
    }
    let boxed = shown != gt;
    // One solid stroke like the symbol, as a diagram's category has, is drawn as the symbol is.
    let same = LineStroke { color: Some(s.stroke), width: Some(s.stroke_width), ..Default::default() };
    let strokes = if strokes == [same] && s.stroke_width > 0.0 { &[] } else { strokes };
    let none = if strokes.is_empty() { s } else { rustgis_map::Symbol { stroke: clear, ..s } };
    let mut out = patch.apply(&line_symbol(l, &s, strokes).unwrap_or(none));
    if boxed {
        out.fill = patch.fill.unwrap_or(clear);
    }
    if patch.outline.is_some() {
        return ((out, Cow::Borrowed(&[]), &[]), shown);
    }
    // In the colours and widths of `s`, which the patch changes, and at their own levels.
    let own = strokes.iter().enumerate().filter(|(_, st)| !boxed || strokes_line(st, &s)).map(|(i, st)| {
        let ((color, width), offset) = (st.resolve(&s), if boxed { 0.0 } else { st.offset });
        LineStroke { color: Some(color), width: Some(width), offset, level: st.level.or(u8::try_from(i).ok()), ..*st }
    });
    let mut own: Vec<LineStroke> = own.collect();
    if let Some(width) = patch.width {
        own = widened(&s, &own, width as f32, |own| placed.is_none_or(|at| offsets_fit(&s, own, at)));
    }
    ((out, Cow::Owned(own), &[]), shown)
}

/// The width `st` strokes a line of symbol `s` with, in points; 0 for one that is no number.
fn stroke_width(st: &LineStroke, s: &rustgis_map::Symbol) -> f32 {
    let (_, w) = st.resolve(s);
    if w.is_finite() { w.max(0.0) } else { 0.0 }
}

/// Whether the map strokes a line of symbol `s` with `st`, rather than drawing marks or an arrow
/// along it, or nothing.
fn strokes_line(st: &LineStroke, s: &rustgis_map::Symbol) -> bool {
    st.markers.is_none() && st.arrow.is_none() && st.resolve(s).0.a() > 0 && stroke_width(st, s) > 0.0
}

/// Whether the map draws marks or an arrow of `st` along a line of symbol `s`.
fn marks_line(st: &LineStroke, s: &rustgis_map::Symbol) -> bool {
    let (c, w) = (st.resolve(s).0, stroke_width(st, s));
    st.markers.is_some_and(|m| crate::line_markers::shows(&m, c, w)) || st.arrow.is_some_and(|a| crate::line_arrows::shows(&a, c, w))
}

/// A line's symbol `s` in the one colour and width that stand for its stacked `strokes` (#3736) in
/// layer `l`: the colour of the last the map draws, by their levels with symbol levels on, and the
/// width of its widest. Of marks and arrows alone, the last one's colour, or a hollow one's
/// outline's, at the width of `s`. `None` when the map draws none.
pub(super) fn line_symbol(l: &rustgis_map::Layer, s: &rustgis_map::Symbol, strokes: &[LineStroke]) -> Option<rustgis_map::Symbol> {
    let strokes = &in_levels(l, strokes)[..];
    if let Some(top) = strokes.iter().rfind(|st| strokes_line(st, s)) {
        let widest = strokes.iter().filter(|st| strokes_line(st, s)).map(|st| stroke_width(st, s)).fold(0.0, f32::max);
        return Some(rustgis_map::Symbol { stroke: top.resolve(s).0, stroke_width: widest, ..*s });
    }
    let mark = strokes.iter().rfind(|st| marks_line(st, s))?;
    let colours = [Some(mark.resolve(s).0), mark.markers.and_then(|m| m.outline), mark.arrow.and_then(|a| a.outline)];
    let stroke = colours.into_iter().flatten().find(|c| c.a() > 0).unwrap_or(s.stroke);
    Some(rustgis_map::Symbol { stroke, ..*s })
}

/// A line's stacked `strokes`, over its symbol `s`, drawn larger or smaller as a whole, so the
/// widest is `width` points wide (#3736): the others' widths, every dash and every offset by the
/// same factor. Offsets grow no further than `fits` lets them, and no less than the layer's own.
/// Marks and arrows along the line keep their size and their outline's width, except in a stack of
/// nothing else: their outline takes the width. What the map doesn't draw stays undrawn.
fn widened(s: &rustgis_map::Symbol, strokes: &[LineStroke], width: f32, fits: impl Fn(&[LineStroke]) -> bool) -> Vec<LineStroke> {
    /// The width in points a dash and an offset are at least drawn for: a thinner line is a
    /// hairline as wide, and dashes in proportion to it would run together.
    const HAIRLINE: f32 = 0.25;
    let lines = strokes.iter().any(|st| strokes_line(st, s));
    let takes = |st: &LineStroke| if lines { strokes_line(st, s) } else { marks_line(st, s) };
    let widest = strokes.iter().filter(|st| takes(st)).map(|st| stroke_width(st, s)).fold(0.0, f32::max);
    // A stroke of no width isn't drawn, where a line without strokes is a hairline.
    let width = width.max(1e-6);
    let own = |st: &LineStroke| if widest > 0.0 { stroke_width(st, s) / widest * width } else { width };
    // What the widest is drawn as, so that no step of a widest next to nothing is out of proportion.
    let grown = width.max(HAIRLINE.min(widest));
    let k = if lines { (grown / widest).min(1e6) } else { 1.0 };
    let dashes = |d: rustgis_map::symbology::Dash| {
        let step = |v: &f32| if lines { (v / widest * grown).min(rustgis_map::symbology::MAX_DASH_STEP) } else { *v };
        let steps: Vec<f32> = d.steps().iter().map(step).collect();
        rustgis_map::symbology::Dash::new(&steps).unwrap_or(d)
    };
    let shifted = |by: f32| -> Vec<LineStroke> {
        let one = |st: &LineStroke| {
            let st = LineStroke { offset: st.offset * by, ..*st };
            if takes(&st) { LineStroke { width: Some(own(&st)), dash: st.dash.map(dashes), ..st } } else { st }
        };
        strokes.iter().map(one).collect()
    };
    let whole = shifted(k);
    if k <= 1.0 || fits(&whole) {
        return whole;
    }
    let (mut least, mut most) = (1.0, k);
    for _ in 0..16 {
        // (Halfway between them as factors, as `k` can be large.)
        let by = f32::sqrt(least * most);
        if fits(&shifted(by)) { least = by } else { most = by }
    }
    shifted(least)
}

/// Whether those of a line's stacked `strokes`, over its symbol `s`, that are drawn beside it stay
/// within the top and bottom of the row drawn at `at`.
fn offsets_fit(s: &rustgis_map::Symbol, strokes: &[LineStroke], (cell, across, wppp): Placed) -> bool {
    let Some(path) = swatch_line_path(cell, across) else { return true };
    let ink = |st: &LineStroke| stroke_ink(&swatch_line(cell, across), &path, s, st, wppp);
    // One the map doesn't draw has no ink.
    let mut beside = strokes.iter().filter(|st| st.offset != 0.0).filter_map(ink);
    beside.all(|b| b.top() >= cell.1 - 0.01 && b.bottom() <= cell.1 + cell.3 + 0.01)
}

/// The drop shadow and outer glow (#3734) layer `l`'s legend swatches cast at the layer's
/// `opacity`, as the map casts them under the layer: those that show, none for a raster or a layer
/// of no opacity (which the map draws without them).
pub(super) fn beneath(l: &rustgis_map::Layer, opacity: f32) -> Option<crate::shadow::Beneath> {
    if l.raster.is_some() || opacity <= 0.0 {
        return None;
    }
    crate::shadow::Beneath::of(l.shadow, l.glow)
}

/// Casts `b` under what a swatch's picture `c` holds, `ppp` pixels a point (the swatch's own, its
/// layer's reference scale included), from its own drawing as the map casts it
/// ([`crate::shadow::under`]); said when the pictures it needs can't be allocated.
pub(super) fn cast_beneath(c: &mut Canvas, l: &rustgis_map::Layer, b: crate::shadow::Beneath, ppp: f32) {
    if !crate::shadow::under(c, b, ppp) {
        crate::approximations::legend_shadow_left_out(&l.name, b.what());
    }
}

/// Says when `b`'s drop shadow falls mostly outside the box (`x`, `y`, `w`, `h`) its swatch is cut
/// to: its offset, `ppp` pixels a point, moves less than half of the swatch's `ink` within it. What
/// falls within is still drawn. A glow, cast round the ink, isn't moved off it, though its row may
/// cut it.
pub(super) fn say_past_row(
    l: &rustgis_map::Layer,
    b: crate::shadow::Beneath,
    ink: Option<Rect>,
    (x, y, w, h): (f32, f32, f32, f32),
    ppp: f32,
) {
    let (Some(s), Some(ink)) = (b.shadow, ink) else { return };
    let s = s.drawn();
    let (dx, dy) = (s.dx as f32 * ppp, s.dy as f32 * ppp);
    // Half a pixel round it, so that a line's ink, as thin as a pixel, still has an area.
    let (l0, t0, r0, b0) = (ink.left() + dx - 0.5, ink.top() + dy - 0.5, ink.right() + dx + 0.5, ink.bottom() + dy + 0.5);
    let within = (r0.min(x + w) - l0.max(x)).max(0.0) * (b0.min(y + h) - t0.max(y)).max(0.0);
    if within < (r0 - l0) * (b0 - t0) / 2.0 {
        crate::approximations::legend_shadow_past_row(&l.name);
    }
}

/// Whether `b` overlaps the box `(x, y, w, h)` with positive area.
fn overlaps(b: Rect, (x, y, w, h): (f32, f32, f32, f32)) -> bool {
    w > 0.0 && h > 0.0 && b.right() > x && b.left() < x + w && b.bottom() > y && b.top() < y + h
}

/// The part of the box `(x, y, w, h)` that lies on `pm` (`0..width`, `0..height`), or `None` when
/// it is empty or not finite.
fn on_canvas(pm: &Canvas, (x, y, w, h): (f32, f32, f32, f32)) -> Option<(f32, f32, f32, f32)> {
    if !(x.is_finite() && y.is_finite() && w.is_finite() && h.is_finite()) {
        return None;
    }
    let (x0, y0) = (x.max(0.0), y.max(0.0));
    let (x1, y1) = ((x + w).min(pm.width() as f32), (y + h).min(pm.height() as f32));
    (x1 > x0 && y1 > y0).then_some((x0, y0, x1 - x0, y1 - y0))
}

/// Pixel bounds `(left, top, right, bottom)` enclosing the polyline `pts` shifted `d` pixels to the
/// right of its direction (screen y down), including intermediate normals at the middle vertex
/// (`line_markers`). `None` when `pts` has no length or `d` isn't finite.
fn offset_bounds(pts: &[(f32, f32); 3], d: f32) -> Option<(f32, f32, f32, f32)> {
    if !d.is_finite() || !pts.iter().all(|(x, y)| x.is_finite() && y.is_finite()) {
        return None;
    }
    let &[a, b, c] = pts;
    let normal = |p: (f32, f32), q: (f32, f32)| {
        let (dx, dy) = (q.0 - p.0, q.1 - p.1);
        let l = dx.hypot(dy);
        (l > 1e-9).then_some((-dy / l, dx / l))
    };
    let (n1, n2) = match (normal(a, b), normal(b, c)) {
        (Some(n1), Some(n2)) => (n1, n2),
        (Some(n), None) | (None, Some(n)) => (n, n),
        (None, None) => return None,
    };
    let (min_x, max_x) = pts.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(x, _)| (lo.min(x), hi.max(x)));
    let (min_y, max_y) = pts.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(_, y)| (lo.min(y), hi.max(y)));
    if d == 0.0 {
        return Some((min_x, min_y, max_x, max_y));
    }
    let (sx, sy) = (n1.0 + n2.0, n1.1 + n2.1);
    let s2 = sx * sx + sy * sy;
    let (dnx_lo, dnx_hi, dny_lo, dny_hi) = if s2 >= 0.25 {
        // The mitre point where the circle's tangents at `n1 * d` and `n2 * d` meet encloses every
        // unit normal on the shorter arc between them.
        let k = 2.0 * d / s2;
        let shifts = [(n1.0 * d, n1.1 * d), (n2.0 * d, n2.1 * d), (sx * k, sy * k)];
        let (x0, x1) = shifts.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(x, _)| (lo.min(x), hi.max(x)));
        let (y0, y1) = shifts.iter().fold((f32::INFINITY, f32::NEG_INFINITY), |(lo, hi), &(_, y)| (lo.min(y), hi.max(y)));
        (x0, x1, y0, y1)
    } else {
        let r = d.abs();
        (-r, r, -r, r)
    };
    Some((min_x + dnx_lo, min_y + dny_lo, max_x + dnx_hi, max_y + dny_hi))
}

/// Where a stacked line's `st` drawn along `pts` (`path`) at `wppp` pixels a point puts ink, in
/// the same pixel coordinates as `pts`: `None` when the map skips `st`.
fn stroke_ink(
    pts: &[(f32, f32); 3],
    path: &tiny_skia::Path,
    s: &rustgis_map::Symbol,
    st: &rustgis_map::LineStroke,
    wppp: f32,
) -> Option<Rect> {
    let (c, w) = st.resolve(s);
    let w = if w.is_finite() { w.max(0.0) } else { 0.0 };
    if let Some(a) = &st.arrow {
        // An arrow the map skips (no fill, no outline) puts no ink; markers a file gives the
        // stroke too put theirs.
        let line: Vec<(f64, f64)> = pts.iter().map(|&(x, y)| (f64::from(x), f64::from(y))).collect();
        let arrow = crate::line_arrows::ink(&line, a, w, st.offset, wppp)
            .filter(|_| crate::line_arrows::shows(a, c, w))
            .and_then(|e| Rect::from_ltrb(e.min_x as f32, e.min_y as f32, e.max_x as f32, e.max_y as f32));
        let marks = st.markers.and_then(|_| stroke_ink(pts, path, s, &rustgis_map::LineStroke { arrow: None, ..*st }, wppp));
        return match (arrow, marks) {
            (Some(a), Some(m)) => {
                Rect::from_ltrb(a.left().min(m.left()), a.top().min(m.top()), a.right().max(m.right()), a.bottom().max(m.bottom()))
            }
            (a, m) => a.or(m),
        };
    }
    if let Some(m) = &st.markers {
        // Marks the map skips (no colour, no outline) put no ink.
        if !crate::line_markers::shows(m, c, w) {
            return None;
        }
        // Each mark's outline is stroked at least `MIN_STROKE_PX` wide, however thin its width.
        let r = crate::line_markers::reach(std::slice::from_ref(&rustgis_map::LineStroke { offset: 0.0, ..*st }), w) * wppp
            + crate::MIN_STROKE_PX;
        if !r.is_finite() {
            return None;
        }
        let (l, t, right, b) = offset_bounds(pts, st.offset * wppp)?;
        return Rect::from_ltrb(l - r, t - r, right + r, b + r);
    }
    // One the map skips (no width or no colour) puts no ink.
    if w <= 0.0 || c.a() == 0 || !st.offset.is_finite() {
        return None;
    }
    let shifted;
    let drawn = if st.offset != 0.0 {
        shifted = crate::offset_path(path, st.offset * wppp)?;
        &shifted
    } else {
        path
    };
    let stroke = crate::line_stroke(st, (w * wppp).max(crate::MIN_STROKE_PX));
    drawn.stroke(&stroke, 1.0).map(|p| p.bounds())
}

/// Whether a swatch of `s`, with its stacked `strokes` and `fills`, shows any ink within `clip`,
/// as it is drawn in `cell` at `across` and `wppp`: a point's marks that have ink
/// ([`point_marks::ink_reach`]); a plain line's or a plain area's outline with some alpha,
/// whatever its width (a line is stroked at least a hairline, an area's outline at least half a
/// point); a stacked line's strokes whose shifted ink meets `clip`; a plain area's fill; a stacked
/// area's fills that draw ([`rustgis_map::fills::FillLayer::draws`]), or its outline with some
/// alpha and some width. An area's stacked strokes aren't drawn, so they don't count. One that
/// shows none casts no shadow, so [`say_past_row`] has nothing to say of it, and leaves no ink out
/// when its picture can't be allocated.
pub(super) fn shows_ink(
    cell: (f32, f32, f32, f32),
    clip: (f32, f32, f32, f32),
    gt: GeometryType,
    (s, strokes, fills): (&rustgis_map::Symbol, &[rustgis_map::LineStroke], &[rustgis_map::fills::FillLayer]),
    (across, wppp): (PatchSize, f32),
) -> bool {
    let outline = s.stroke.a() > 0;
    match gt {
        GeometryType::Point => point_marks::ink_reach(s, strokes).is_some(),
        GeometryType::Polyline if strokes.is_empty() => {
            outline
                && flat_swatch_outline(cell, gt, s, (across, wppp))
                    .and_then(|(p, stroke)| p.stroke(&stroke, 1.0))
                    .is_some_and(|p| overlaps(p.bounds(), clip))
        }
        GeometryType::Polyline => {
            let pts = swatch_line(cell, across);
            let Some(path) = swatch_line_path(cell, across) else { return false };
            strokes.iter().any(|st| stroke_ink(&pts, &path, s, st, wppp).is_some_and(|b| overlaps(b, clip)))
        }
        // An area's stacked strokes aren't drawn ([`flat_swatch`], [`stacked_swatch`], as on the map).
        _ => {
            let filled = if fills.is_empty() { s.fill.a() > 0 } else { fills.iter().any(|f| f.draws(s.fill)) };
            let outlined = outline && (fills.is_empty() || s.stroke_width > 0.0);
            if !(filled || outlined) {
                return false;
            }
            let Some(b) = swatch_box(cell, across) else { return false };
            let o = if outlined {
                let w = if s.stroke_width.is_finite() { s.stroke_width } else { 0.0 };
                let o = (if fills.is_empty() { w.max(0.5) } else { w.max(0.0) }) * wppp / 2.0;
                if o.is_finite() { o } else { 0.0 }
            } else {
                0.0
            };
            Rect::from_ltrb(b.left() - o, b.top() - o, b.right() + o, b.bottom() + o).is_some_and(|r| overlaps(r, clip))
        }
    }
}

/// Where a line or polygon swatch drawn in `cell`, `across` pixels, its widths at `wppp`,
/// puts ink: a plain one's line stroked as [`flat_swatch`] strokes it (its joins too); a stacked
/// line's `strokes` the map draws, as it strokes them ([`crate::line_stroke`]), an offset one as
/// wide as its width and twice its offset, mitred, as its shifted line's corners are
/// (`offset_polyline`), a marked one as far as [`crate::line_markers::reach`], an arrow where it
/// is drawn ([`crate::line_arrows::ink`]); a stacked polygon's
/// box and its outline. `None` for no shape. [`swatch`] keeps it within its row and the room its
/// row leaves empty.
pub(super) fn swatch_ink(
    cell: (f32, f32, f32, f32),
    gt: GeometryType,
    (s, strokes, fills): (&rustgis_map::Symbol, &[rustgis_map::LineStroke], &[rustgis_map::fills::FillLayer]),
    (across, wppp): (PatchSize, f32),
) -> Option<Rect> {
    let line = gt == GeometryType::Polyline;
    if (line && strokes.is_empty()) || (!line && fills.is_empty()) {
        let (p, stroke) = flat_swatch_outline(cell, gt, s, (across, wppp))?;
        return p.stroke(&stroke, 1.0).map(|p| p.bounds());
    }
    if !line {
        let b = swatch_box(cell, across)?;
        let o = if s.stroke.a() > 0 { s.stroke_width.max(0.0) * wppp / 2.0 } else { 0.0 };
        return Rect::from_ltrb(b.left() - o, b.top() - o, b.right() + o, b.bottom() + o);
    }
    let path = swatch_line_path(cell, across)?;
    let b = path.bounds();
    let pts = swatch_line(cell, across);
    strokes
        .iter()
        .filter_map(|st| {
            let (c, w) = st.resolve(s);
            let w = if w.is_finite() { w.max(0.0) } else { 0.0 };
            if st.arrow.is_some() {
                return stroke_ink(&pts, &path, s, st, wppp);
            }
            if let Some(m) = &st.markers {
                // Marks the map skips (no colour, no outline) put no ink.
                if !crate::line_markers::shows(m, c, w) {
                    return None;
                }
                let r = crate::line_markers::reach(std::slice::from_ref(st), w) * wppp;
                return Rect::from_ltrb(b.left() - r, b.top() - r, b.right() + r, b.bottom() + r);
            }
            // One the map skips (no width or no colour) puts no ink.
            if w <= 0.0 || c.a() == 0 {
                return None;
            }
            let mut stroke = crate::line_stroke(st, (w * wppp).max(0.5) + 2.0 * st.offset.abs() * wppp);
            if st.offset != 0.0 {
                stroke.line_join = tiny_skia::LineJoin::Miter;
            }
            path.stroke(&stroke, 1.0).map(|p| p.bounds())
        })
        .reduce(|a, c| {
            Rect::from_ltrb(a.left().min(c.left()), a.top().min(c.top()), a.right().max(c.right()), a.bottom().max(c.bottom())).unwrap_or(a)
        })
}

/// A line swatch's line ([`swatch_line`]) as a path.
pub(super) fn swatch_line_path(cell: (f32, f32, f32, f32), across: PatchSize) -> Option<tiny_skia::Path> {
    let [a, b, c] = swatch_line(cell, across);
    let mut pb = PathBuilder::new();
    pb.move_to(a.0, a.1);
    pb.line_to(b.0, b.1);
    pb.line_to(c.0, c.1);
    pb.finish()
}

/// A plain line or polygon swatch's line, `across` pixels in the box: a line's own or a
/// polygon's shape, and the stroke it is drawn with, its width at `wppp`.
pub(super) fn flat_swatch_outline(
    cell: (f32, f32, f32, f32),
    gt: GeometryType,
    s: &rustgis_map::Symbol,
    (across, wppp): (PatchSize, f32),
) -> Option<(tiny_skia::Path, Stroke)> {
    if gt == GeometryType::Polyline {
        // As wide as the map strokes it: half a pixel at least, so a thin or 0-wide line is the
        // map's hairline, not a point wide (#3730).
        Some((swatch_line_path(cell, across)?, Stroke { width: (s.stroke_width * wppp).max(crate::MIN_STROKE_PX), ..Stroke::default() }))
    } else {
        Some((swatch_area(cell, across)?, Stroke { width: s.stroke_width.max(0.5) * wppp, ..Stroke::default() }))
    }
}

/// The part of the box (`x`, `w`) a line or polygon swatch `across` pixels takes, in its
/// middle.
pub(super) fn swatch_across(x: f32, w: f32, across: f32) -> (f32, f32) {
    (x + (w - across) / 2.0, across)
}

/// How wide and how tall a line or polygon swatch is, in pixels (#3559): its box's sides, a line's
/// zigzag as wide and its bends within the same height, the shape a polygon swatch takes within
/// that box (#3835), and whether a line swatch is a zigzag or straight (#3736).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct PatchSize {
    pub(super) width: f32,
    pub(super) height: f32,
    pub(super) shape: LegendPatchShape,
    pub(super) line: LegendLinePatch,
}

/// The three points of a line swatch `across` pixels in the box, in pixels: a zigzag's, or a
/// straight one's ends and middle, so marks at a line's vertices show on either.
pub(super) fn swatch_line((x, y, w, h): (f32, f32, f32, f32), size: PatchSize) -> [(f32, f32); 3] {
    let (x, w) = swatch_across(x, w, size.width);
    let tall = size.height;
    let cy = y + h / 2.0;
    if !size.line.is_zigzag() {
        return [(x, cy), (x + w / 2.0, cy), (x + w, cy)];
    }
    // A third of the patch's height either way: 3 points at the default 9, the 3 a row of 15 always had.
    let bend = tall / 3.0;
    [(x, cy + bend), (x + w * 0.4, cy - bend), (x + w, cy + bend / 2.0)]
}

/// The bounds of a polygon swatch's shape, `across` pixels, in the box, in pixels: the patch, or
/// for a circle the square of its shorter side in the patch's middle.
pub(super) fn swatch_box((x, y, w, h): (f32, f32, f32, f32), size: PatchSize) -> Option<Rect> {
    let short = size.width.min(size.height);
    let (across, tall) = match size.shape {
        LegendPatchShape::Circle => (short, short),
        _ => (size.width, size.height),
    };
    let (x, w) = swatch_across(x, w, across);
    Rect::from_xywh(x, y + (h - tall) / 2.0, w, tall)
}

/// The points around a polygon swatch's shape, `across` pixels in the box, in pixels, clockwise:
/// a rectangle's corners from its top left; another shape's corner arcs from the left end of the
/// top left one, where a circle's arcs share their ends. What both the flat and the stacked swatch
/// fill and outline (#3835).
fn swatch_corners(cell: (f32, f32, f32, f32), across: PatchSize) -> Option<Vec<(f32, f32)>> {
    /// The straight pieces a quarter turn is drawn in.
    const PIECES: u8 = 32;
    let b = swatch_box(cell, across)?;
    let short = b.width().min(b.height());
    let radius = match across.shape {
        LegendPatchShape::Rounded => short / 4.0,
        LegendPatchShape::Circle => short / 2.0,
        LegendPatchShape::Rectangle | LegendPatchShape::Invalid => {
            return Some(vec![(b.left(), b.top()), (b.right(), b.top()), (b.right(), b.bottom()), (b.left(), b.bottom())]);
        }
    };
    // Each corner's centre, and the quarter turn it starts at.
    let corners = [
        (b.left() + radius, b.top() + radius, 2.0),
        (b.right() - radius, b.top() + radius, 3.0),
        (b.right() - radius, b.bottom() - radius, 0.0),
        (b.left() + radius, b.bottom() - radius, 1.0),
    ];
    Some(
        corners
            .into_iter()
            .flat_map(|(cx, cy, quarter)| {
                (0..=PIECES).map(move |i| {
                    let a = (quarter + f32::from(i) / f32::from(PIECES)) * std::f32::consts::FRAC_PI_2;
                    (cx + radius * a.cos(), cy + radius * a.sin())
                })
            })
            .collect(),
    )
}

/// A polygon swatch's shape ([`swatch_corners`]) as a closed path.
pub(super) fn swatch_area(cell: (f32, f32, f32, f32), across: PatchSize) -> Option<tiny_skia::Path> {
    let points = swatch_corners(cell, across)?;
    let (first, rest) = points.split_first()?;
    let mut pb = PathBuilder::new();
    pb.move_to(first.0, first.1);
    for (x, y) in rest {
        pb.line_to(*x, *y);
    }
    pb.close();
    pb.finish()
}

/// A line or polygon swatch of the symbol `s` alone, in the box `cell`, drawn at the patch size and
/// the widths' scale `at`; a line drawn as a box with its strokes, if any, on the box's `edge`.
pub(super) fn flat_swatch(
    pm: &mut Canvas,
    cell: (f32, f32, f32, f32),
    gt: GeometryType,
    (s, edge): (&rustgis_map::Symbol, &[LineStroke]),
    at: (PatchSize, f32),
) {
    let Some((p, stroke)) = flat_swatch_outline(cell, gt, s, at) else { return };
    if gt != GeometryType::Polyline {
        // A rectangle is filled as it always was; another shape by its own path.
        if at.0.shape.is_rectangle() {
            pm.fill_rect(p.bounds(), &paint(s.fill, 1.0), Transform::identity(), None);
        } else {
            pm.fill_path(&p, &paint(s.fill, 1.0), FillRule::Winding, Transform::identity(), None);
        }
    }
    if edge.is_empty() {
        pm.stroke_path(&p, &paint(s.stroke, 1.0), &stroke, Transform::identity(), None);
    }
    for st in edge {
        let (c, w) = st.resolve(s);
        let mut stroke = crate::line_stroke(st, (w * at.1).max(crate::MIN_STROKE_PX));
        let steps = st.dash.and_then(|d| crate::dash_steps(&d, at.1, &p));
        if let Some(g) = st.fade().filter(|g| g.from != g.to) {
            crate::line_gradient::draw(pm, &crate::line_gradient::Along::of_path(&p), g, &stroke, steps.as_deref(), 0.0);
            continue;
        }
        stroke.dash = steps.and_then(|steps| tiny_skia::StrokeDash::new(steps, 0.0));
        pm.stroke_path(&p, &paint(c, 1.0), &stroke, Transform::identity(), None);
    }
}

/// A line or polygon swatch with its stacked `strokes` or `fills`, drawn by the map's own paths
/// for a feature of that shape: [`crate::stroke_paths::Paths`] and [`crate::Ctx::filled`], `across`
/// pixels wide, at `ppp` and the layer's reference scale `k`. The canvas stands for a view whose
/// map units are its points, y up, so the shape's pixels are its coordinates. Gives whether a
/// line's stroke left marks out, past what it draws (#4079), for [`swatch`] to say.
pub(super) fn stacked_swatch(
    pm: &mut Canvas,
    cell: (f32, f32, f32, f32),
    l: &rustgis_map::Layer,
    (s, strokes, fills): (&rustgis_map::Symbol, &[rustgis_map::LineStroke], &[rustgis_map::fills::FillLayer]),
    (ppp, across): (f32, PatchSize),
    k: f32,
) -> bool {
    let (w, h) = (f64::from(pm.width()) / f64::from(ppp), f64::from(pm.height()) / f64::from(ppp));
    let camera = rustgis_map::Camera::new(Coord::new(w / 2.0, -h / 2.0), 1.0);
    let view = View { width: w, height: h, pixels_per_point: f64::from(ppp), camera, sky: false };
    let ctx = crate::Ctx {
        view: &view,
        ppp: ppp * k,
        wireframe: false,
        // (The swatch's own view: the stroke and fill paths don't cull today, and one that does
        // still keeps the swatch, where an empty extent would drop it.)
        cull: crate::cull_extent(&view, crate::CULL_MARGIN),
        past: 0.0,
        globe: None,
        sprites: Default::default(),
        bursts: Default::default(),
    };
    let at = |(x, y): (f32, f32)| Coord::new(f64::from(x / ppp), -f64::from(y / ppp));
    if l.geometry_type() == GeometryType::Polyline {
        // Drawn level by level, as the map draws a feature's strokes with symbol levels on.
        let ordered = in_levels(l, strokes);
        let part: Vec<Coord> = swatch_line(cell, across).into_iter().map(at).collect();
        crate::stroke_paths::Paths::default().draw(&ctx, pm, &[part], s, &ordered)
    } else {
        if let Some(points) = swatch_corners(cell, across) {
            let ring: Vec<Coord> = points.iter().chain(points.first()).copied().map(at).collect();
            if l.draws_fill_levels() {
                // Level by level, as the map draws a feature's fills in levels: those at or below
                // its outline's level, the outline, then those above.
                let ordered = rustgis_map::fills::in_levels(fills);
                let top = ordered.last().map_or(0, |(lv, _)| *lv);
                let outline = l.fill_outline_level.unwrap_or(top);
                let none = rustgis_map::Rgba::new(0, 0, 0, 0);
                let (under, over): (Vec<_>, Vec<_>) = ordered.into_iter().partition(|(lv, _)| *lv <= outline);
                let under: Vec<_> = under.into_iter().map(|(_, f)| f).collect();
                let over: Vec<_> = over.into_iter().map(|(_, f)| f).collect();
                let polys = [vec![ring]];
                ctx.filled(pm, &polys, s, &under);
                if !over.is_empty() {
                    ctx.filled(pm, &polys, &rustgis_map::Symbol { stroke: none, ..*s }, &over);
                }
            } else {
                ctx.filled(pm, &[vec![ring]], s, fills);
            }
        }
        false
    }
}

/// A layer's stacked strokes (a point layer's marks) in the order the map draws them: level by level with symbol levels on
/// (as each level's pass draws its marks over the one before), as stored otherwise.
pub(super) fn in_levels<'a>(
    l: &rustgis_map::Layer,
    strokes: &'a [rustgis_map::LineStroke],
) -> std::borrow::Cow<'a, [rustgis_map::LineStroke]> {
    if !l.stroke_levels || strokes.windows(2).enumerate().all(|(i, w)| w[0].level_at(i) <= w[1].level_at(i + 1)) {
        return std::borrow::Cow::Borrowed(strokes);
    }
    let mut ordered: Vec<(usize, rustgis_map::LineStroke)> = strokes.iter().copied().enumerate().collect();
    ordered.sort_by_key(|(i, st)| st.level_at(*i));
    std::borrow::Cow::Owned(ordered.into_iter().map(|(_, st)| st).collect())
}

/// A point's symbol at (`x`, `y`), unturned, by the path the map takes for it: its marker, or
/// `strokes`' stacked marks.
pub(super) fn draw_point(pm: &mut Canvas, (x, y): (f32, f32), s: &rustgis_map::Symbol, strokes: &[rustgis_map::LineStroke], ppp: f32) {
    if point_marks::plain(strokes, 0.0) {
        crate::draw_marker(pm, x, y, s, 1.0, None, ppp);
    } else {
        point_marks::draw(pm, x, y, s, strokes, 0.0, None, ppp);
    }
}

/// A point layer's symbol in the middle of the box, as the map draws its points: `strokes`' stacked
/// marks or its marker, at `ppp` (with the layer's reference scale), unturned. See-through, the
/// marks are composited as one, as the map composites the layer, in a picture no larger than the
/// page. So are those too large for the box (past [`LegendRow::symbol_side`]'s limit), which the
/// picture cuts to it. Gives whether it was drawn (or needed no picture); false when its picture
/// couldn't be allocated ([`composited`]).
#[must_use]
pub(super) fn point_swatch(
    pm: &mut Canvas,
    (x, y, w, h): (f32, f32, f32, f32),
    (s, strokes): (&rustgis_map::Symbol, &[rustgis_map::LineStroke]),
    opacity: f32,
    ppp: f32,
) -> bool {
    let (cx, cy) = (x + w / 2.0, y + h / 2.0);
    // A thousandth of slack: the box's size went through a rounding of its own.
    let fits = 2.0 * point_marks::reach(s, strokes) * ppp <= w.min(h) * 1.001;
    if opacity >= 0.999 && fits {
        draw_point(pm, (cx, cy), s, strokes, ppp);
        return true;
    }
    composited(pm, (x, y, w, h), opacity, |c, (left, top)| draw_point(c, (cx - left, cy - top), s, strokes, ppp))
}

/// Draws by `draw` into a picture of the box (`x`, `y`, `w`, `h`), no larger than the room the
/// canvas leaves past its corner, and composites it as one at `opacity`, cut to the box. `draw`
/// gets the picture and where its corner sits on the canvas, in pixels. A box wholly off the canvas,
/// covering no pixel or not finite is not drawn and needs no picture: it returns true. False when
/// the picture couldn't be allocated, and nothing is drawn.
#[must_use]
pub(super) fn composited(
    pm: &mut Canvas,
    (x, y, w, h): (f32, f32, f32, f32),
    opacity: f32,
    draw: impl FnOnce(&mut Canvas, (f32, f32)),
) -> bool {
    composited_cut(pm, (x, y, w, h), None, opacity, draw)
}

/// [`composited`], cut to `cut` (in the canvas's pixels, within the box) rather than to the box
/// when given: a picture cut to a circle, an ellipse or a rounded rectangle (#5200).
#[must_use]
pub(super) fn composited_cut(
    pm: &mut Canvas,
    (x, y, w, h): (f32, f32, f32, f32),
    cut: Option<tiny_skia::Path>,
    opacity: f32,
    draw: impl FnOnce(&mut Canvas, (f32, f32)),
) -> bool {
    // A box wholly off the canvas shows nothing: not drawn, so its marks left out aren't said as if
    // they showed (#4079).
    if x >= pm.width() as f32 || y >= pm.height() as f32 || x + w <= 0.0 || y + h <= 0.0 {
        return true;
    }
    // Kept on the canvas: a picture no larger than the room the canvas leaves past its corner then
    // covers all of it that shows, and no more, for marks past the canvas's edge not to count as
    // shown (#4079).
    let (left, top) = (x.floor().max(0.0), y.floor().max(0.0));
    let (cw, ch) = (((x + w).ceil() - left) as u32, ((y + h).ceil() - top) as u32);
    let (cw, ch) = (cw.min(pm.width() - left as u32), ch.min(pm.height() - top as u32));
    // A box of no size shows nothing: none is needed.
    if cw == 0 || ch == 0 {
        return true;
    }
    let Some(r) = Rect::from_xywh(x, y, w, h) else { return true };
    let Some(mut picture) = pm.sub(cw, ch) else { return false };
    draw(&mut picture, (left, top));
    let path = cut.unwrap_or_else(|| PathBuilder::from_rect(r));
    let clip = if picture.is_recording() {
        // A recording keeps what lies past its picture's edge, so it is cut here, at the box.
        Some(crate::vector::Clip { path, rule: FillRule::Winding, transform: Transform::identity() })
    } else {
        // Pixels are cut in the picture, by a mask its size rather than the page's.
        if let Some(mut m) = Mask::new(cw, ch) {
            m.fill_path(&path, FillRule::Winding, true, Transform::from_translate(-left, -top));
            picture.pixels().apply_mask(&m);
        }
        None
    };
    pm.place(picture, Transform::from_translate(left, top), opacity, rustgis_map::effects::Blend::Normal, clip);
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A legend's line swatch with more marks than a stroke draws, at a small reference-scale
    /// factor, is said as a line outside any layer, partly on the canvas too; at the factor 1,
    /// see-through to nothing or wholly off the canvas, it says nothing (#4079).
    #[test]
    fn a_swatch_with_marks_left_out_is_said() {
        use rustgis_data::Dataset;
        use rustgis_map::{LineMarkers, LineStroke, Map, Rgba};
        let mut map = Map::new("Map");
        let id = map.add_dataset(Dataset::new("line", GeometryType::Polyline, Vec::new()));
        let mut l = map.layer(id).unwrap().clone();
        l.reference_scale = Some(1_000.0);
        let marks = LineMarkers { size: 1.0, interval: 0.5, ..LineMarkers::default() };
        let strokes = [LineStroke { color: Some(Rgba::rgb(200, 0, 0)), width: Some(0.0), markers: Some(marks), ..LineStroke::default() }];
        let s = l.symbol(0);
        // A patch 150 points across: about 300 marks at the factor 1, 30,000 at 0.01 (1:100,000).
        // `at`: the cell's top left corner on a canvas 200 by 40.
        let said = |scale: f64, opacity: f32, at: (f32, f32)| {
            let mut pm = Canvas::new(200, 40).unwrap();
            let across = PatchSize { width: 150.0, height: 9.0, shape: LegendPatchShape::Rectangle, line: Default::default() };
            crate::approximations::take();
            swatch(&mut pm, (at.0, at.1, 160.0, 20.0), &l, (&s, &strokes, &[]), opacity, scale, (1.0, across, (0.0, 0.0)));
            crate::approximations::take().into_iter().map(|n| n.text).collect::<Vec<_>>()
        };
        let none = Vec::<String>::new();
        assert_eq!(said(1_000.0, 1.0, (10.0, 10.0)), none);
        let capped = "Lines outside any layer: 1 line(s) have more marks or arrows than are drawn, as a stroke draws at most 20,000 of them on a line (fewer arrows along huge curves), those past the map's edge for a drop shadow or outer glow included; zooming in, or a longer interval between marks placed at an interval, may draw them all";
        assert_eq!(said(100_000.0, 1.0, (10.0, 10.0)), vec![capped.to_string()]);
        assert_eq!(said(100_000.0, 0.0, (10.0, 10.0)), none);
        // Past the left edge, about 27,000 of its marks still on the canvas: said. Past the right
        // one, the 9,000 or so on the canvas all drawn, and those left out off it: none.
        assert_eq!(said(100_000.0, 1.0, (-20.0, 10.0)), vec![capped.to_string()]);
        for at in [(150.0, 10.0), (210.0, 10.0), (10.0, 50.0), (-200.0, 10.0), (10.0, -40.0)] {
            assert_eq!(said(100_000.0, 1.0, at), none, "{at:?}");
        }
    }

    /// A composited line or polygon swatch whose picture can't be allocated draws nothing and says
    /// so once per layer with `DroppedLegendSwatch` (#4127); when allocation succeeds, or the layer has
    /// no opacity, it says nothing.
    #[test]
    fn a_composited_line_or_polygon_swatch_without_memory_says_so() {
        use rustgis_data::{Dataset, loss::LossCode};
        use rustgis_map::{LineStroke, Map, Rgba};
        let across = PatchSize { width: 16.0, height: 9.0, shape: LegendPatchShape::Rectangle, line: Default::default() };
        let run = |l: &rustgis_map::Layer, strokes: &[LineStroke], opacity: f32, record: bool, fail: bool| {
            let mut pm = if record { Canvas::recording(60, 40).unwrap() } else { Canvas::new(60, 40).unwrap() };
            let s = l.symbol(0);
            let _ = crate::approximations::take();
            let _cap = fail.then(|| crate::canvas::SubLimit::set(0));
            swatch(&mut pm, (10.0, 10.0, 16.0, 15.0), l, (&s, strokes, &[]), opacity, 1.0, (1.0, across, (0.0, 6.0)));
            // A second row of the same layer reports the loss once, not twice.
            swatch(&mut pm, (10.0, 25.0, 16.0, 15.0), l, (&s, strokes, &[]), opacity, 1.0, (1.0, across, (0.0, 6.0)));
            drop(_cap);
            let said: Vec<_> = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
            let inked = if record {
                !pm.into_drawing().unwrap().finish().2.is_empty()
            } else {
                pm.into_pixmap().pixels().iter().any(|p| p.alpha() > 0)
            };
            (inked, said)
        };
        let mut map = Map::new("Map");
        let poly_id = map.add_dataset(Dataset::new("Parks", GeometryType::Polygon, Vec::new()));
        let poly = map.layer(poly_id).unwrap().clone();
        let line_id = map.add_dataset(Dataset::new("Roads", GeometryType::Polyline, Vec::new()));
        let line = map.layer(line_id).unwrap().clone();
        let stacked = [LineStroke { color: Some(Rgba::rgb(200, 0, 0)), width: Some(2.0), ..LineStroke::default() }];
        for record in [false, true] {
            for (l, strokes, opacity) in [(&poly, &[][..], 0.5), (&line, &stacked[..], 1.0)] {
                let want = [(
                    Some(LossCode::DroppedLegendSwatch),
                    format!("{}: its legend swatch isn't drawn, as there isn't memory for its picture", l.name),
                )];
                let (inked, said) = run(l, strokes, opacity, record, true);
                assert!(!inked, "{} failed, recorded {record}", l.name);
                assert_eq!(said, want, "{} failed, recorded {record}", l.name);

                let (inked, said) = run(l, strokes, opacity, record, false);
                assert!(inked, "{} drawn, recorded {record}", l.name);
                assert!(said.is_empty(), "{} drawn, recorded {record}: {said:?}", l.name);

                // A layer of no opacity shows nothing either way: no loss notice.
                let (_, said) = run(l, strokes, 0.0, record, true);
                assert!(said.is_empty(), "{} transparent, recorded {record}: {said:?}", l.name);
            }
        }
    }

    /// A see-through or oversized point swatch whose picture can't be allocated draws nothing and
    /// says so once per layer with `DroppedLegendSwatch` (#4127); when allocation succeeds, or the layer
    /// has no opacity, it says nothing.
    #[test]
    fn a_point_swatch_without_memory_says_so() {
        use rustgis_data::{Dataset, loss::LossCode};
        use rustgis_map::{Map, Rgba};
        let across = PatchSize { width: 16.0, height: 9.0, shape: LegendPatchShape::Rectangle, line: Default::default() };
        let run = |l: &rustgis_map::Layer, s: &rustgis_map::Symbol, opacity: f32, record: bool, fail: bool| {
            let mut pm = if record { Canvas::recording(60, 40).unwrap() } else { Canvas::new(60, 40).unwrap() };
            let _ = crate::approximations::take();
            let _cap = fail.then(|| crate::canvas::SubLimit::set(0));
            swatch(&mut pm, (10.0, 10.0, 16.0, 15.0), l, (s, &[], &[]), opacity, 1.0, (1.0, across, (0.0, 6.0)));
            swatch(&mut pm, (10.0, 25.0, 16.0, 15.0), l, (s, &[], &[]), opacity, 1.0, (1.0, across, (0.0, 6.0)));
            drop(_cap);
            let said: Vec<_> = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
            let inked = if record {
                !pm.into_drawing().unwrap().finish().2.is_empty()
            } else {
                pm.into_pixmap().pixels().iter().any(|p| p.alpha() > 0)
            };
            (inked, said)
        };
        let mut map = Map::new("Map");
        let id = map.add_dataset(Dataset::new("Cities", GeometryType::Point, Vec::new()));
        let cities = map.layer(id).unwrap().clone();
        let small =
            rustgis_map::Symbol { fill: Rgba::rgb(200, 0, 0), size: 6.0, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) };
        let id2 = map.add_dataset(Dataset::new("Peaks", GeometryType::Point, Vec::new()));
        let peaks = map.layer(id2).unwrap().clone();
        // Larger than the 16 × 15 box, so `point_swatch` composites it even at full opacity.
        let big = rustgis_map::Symbol { size: 40.0, ..small };
        for record in [false, true] {
            for (l, s, opacity) in [(&cities, &small, 0.5), (&peaks, &big, 1.0)] {
                let want = [(
                    Some(LossCode::DroppedLegendSwatch),
                    format!("{}: its legend swatch isn't drawn, as there isn't memory for its picture", l.name),
                )];
                let (inked, said) = run(l, s, opacity, record, true);
                assert!(!inked, "{} failed, recorded {record}", l.name);
                assert_eq!(said, want, "{} failed, recorded {record}", l.name);

                let (inked, said) = run(l, s, opacity, record, false);
                assert!(inked, "{} drawn, recorded {record}", l.name);
                assert!(said.is_empty(), "{} drawn, recorded {record}: {said:?}", l.name);

                let (_, said) = run(l, s, 0.0, record, true);
                assert!(said.is_empty(), "{} transparent, recorded {record}: {said:?}", l.name);
            }
        }
    }

    /// A symbol with no drawable ink (transparent fill and transparent or zero-width outline where
    /// unstroked) says nothing when its composited picture can't be allocated at opacity 0.5, while
    /// a visible outline still reports `DroppedLegendSwatch` (#4127).
    #[test]
    fn an_invisible_swatch_without_memory_says_nothing() {
        use rustgis_data::{Dataset, loss::LossCode};
        use rustgis_map::{LineStroke, Map, Rgba, Symbol};
        let clear = Rgba::new(0, 0, 0, 0);
        let red = Rgba::rgb(200, 0, 0);
        let across = PatchSize { width: 16.0, height: 9.0, shape: LegendPatchShape::Rectangle, line: Default::default() };
        let run = |l: &rustgis_map::Layer, s: &Symbol, strokes: &[LineStroke], record: bool, fail: bool| {
            let mut pm = if record { Canvas::recording(60, 40).unwrap() } else { Canvas::new(60, 40).unwrap() };
            let _ = crate::approximations::take();
            let _cap = fail.then(|| crate::canvas::SubLimit::set(0));
            swatch(&mut pm, (10.0, 10.0, 16.0, 15.0), l, (s, strokes, &[]), 0.5, 1.0, (1.0, across, (0.0, 6.0)));
            drop(_cap);
            let said: Vec<_> = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
            let inked = if record {
                !pm.into_drawing().unwrap().finish().2.is_empty()
            } else {
                pm.into_pixmap().pixels().iter().any(|p| p.alpha() > 0)
            };
            (inked, said)
        };
        let mut map = Map::new("Map");
        let poly_id = map.add_dataset(Dataset::new("Parks", GeometryType::Polygon, Vec::new()));
        let poly = map.layer(poly_id).unwrap().clone();
        let line_id = map.add_dataset(Dataset::new("Roads", GeometryType::Polyline, Vec::new()));
        let line = map.layer(line_id).unwrap().clone();
        let point_id = map.add_dataset(Dataset::new("Cities", GeometryType::Point, Vec::new()));
        let point = map.layer(point_id).unwrap().clone();

        let clear_poly = Symbol { fill: clear, stroke: clear, stroke_width: 1.0, ..Symbol::default_for(GeometryType::Polygon, 0) };
        let clear_line = Symbol { fill: clear, stroke: clear, stroke_width: 1.0, ..Symbol::default_for(GeometryType::Polyline, 0) };
        let clear_strokes = [LineStroke { color: Some(clear), width: Some(2.0), ..LineStroke::default() }];
        let clear_point =
            Symbol { fill: clear, stroke: clear, stroke_width: 1.0, size: 6.0, ..Symbol::default_for(GeometryType::Point, 0) };
        let hairless_point = Symbol { fill: clear, stroke: red, stroke_width: 0.0, ..clear_point };
        let outlined_point = Symbol { fill: clear, stroke: red, stroke_width: 1.0, ..clear_point };

        for record in [false, true] {
            for (name, l, s, strokes) in [
                ("clear poly", &poly, &clear_poly, &[][..]),
                ("clear line", &line, &clear_line, &[][..]),
                ("clear stacked line", &line, &clear_line, &clear_strokes[..]),
                ("clear point", &point, &clear_point, &[][..]),
                ("zero-width outline point", &point, &hairless_point, &[][..]),
            ] {
                let (_, said) = run(l, s, strokes, record, true);
                assert!(said.is_empty(), "{name} failed, recorded {record}: {said:?}");
                if !record {
                    let (inked, said) = run(l, s, strokes, false, false);
                    assert!(!inked, "{name} draws no pixels");
                    assert!(said.is_empty(), "{name} drawn: {said:?}");
                }
            }
            // A point with transparent fill but a visible outline still reports `DroppedLegendSwatch`.
            let want = [(
                Some(LossCode::DroppedLegendSwatch),
                "Cities: its legend swatch isn't drawn, as there isn't memory for its picture".to_string(),
            )];
            let (inked, said) = run(&point, &outlined_point, &[], record, true);
            assert!(!inked, "outlined point failed, recorded {record}");
            assert_eq!(said, want, "outlined point failed, recorded {record}");
            let (inked, said) = run(&point, &outlined_point, &[], record, false);
            assert!(inked, "outlined point drawn, recorded {record}");
            assert!(said.is_empty(), "outlined point drawn, recorded {record}: {said:?}");
        }
    }

    /// A line swatch whose strokes are shifted wholly past its clipped row draws no ink in the
    /// row, so it reports no `DroppedLegendSwatch` when allocation fails; the same stroke at
    /// offset 0 still reports `DroppedLegendSwatch` (#4127).
    #[test]
    fn an_offset_stroke_past_its_row_says_nothing_when_unallocated() {
        use rustgis_data::{Dataset, loss::LossCode};
        use rustgis_map::{LineMarkers, LineStroke, Map, Rgba};
        let red = Rgba::rgb(200, 0, 0);
        let across = PatchSize { width: 16.0, height: 9.0, shape: LegendPatchShape::Rectangle, line: Default::default() };
        let mut map = Map::new("Map");
        let id = map.add_dataset(Dataset::new("Roads", GeometryType::Polyline, Vec::new()));
        let line = map.layer(id).unwrap().clone();
        let s = line.symbol(0);
        let run = |strokes: &[LineStroke], record: bool, fail: bool| {
            let mut pm = if record { Canvas::recording(60, 40).unwrap() } else { Canvas::new(60, 40).unwrap() };
            let _ = crate::approximations::take();
            let _cap = fail.then(|| crate::canvas::SubLimit::set(0));
            swatch(&mut pm, (10.0, 10.0, 16.0, 15.0), &line, (&s, strokes, &[]), 1.0, 1.0, (1.0, across, (0.0, 6.0)));
            drop(_cap);
            let said: Vec<_> = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
            let inked = if record {
                !pm.into_drawing().unwrap().finish().2.is_empty()
            } else {
                pm.into_pixmap().pixels().iter().any(|p| p.alpha() > 0)
            };
            (inked, said)
        };
        let stroke_at = |offset: f32| LineStroke { color: Some(red), width: Some(2.0), offset, ..LineStroke::default() };
        let marks_at = |offset: f32| LineStroke {
            color: Some(red),
            width: Some(0.0),
            offset,
            markers: Some(LineMarkers { size: 3.0, ..LineMarkers::default() }),
            ..LineStroke::default()
        };
        let want = [(
            Some(LossCode::DroppedLegendSwatch),
            "Roads: its legend swatch isn't drawn, as there isn't memory for its picture".to_string(),
        )];
        for record in [false, true] {
            for (name, outside) in [
                ("offset -100", vec![stroke_at(-100.0)]),
                ("opposite offsets", vec![stroke_at(-100.0), stroke_at(100.0)]),
                ("marked offset -100", vec![marks_at(-100.0)]),
            ] {
                let (_, said) = run(&outside, record, true);
                assert!(said.is_empty(), "{name} failed, recorded {record}: {said:?}");
                if !record {
                    let (inked, said) = run(&outside, false, false);
                    assert!(!inked, "{name} draws no pixels in the row");
                    assert!(said.is_empty(), "{name} drawn: {said:?}");
                }
            }
            for (name, inside) in [("offset 0", vec![stroke_at(0.0)]), ("marked offset 0", vec![marks_at(0.0)])] {
                let (inked, said) = run(&inside, record, true);
                assert!(!inked, "{name} failed, recorded {record}");
                assert_eq!(said, want, "{name} failed, recorded {record}");
                let (inked, said) = run(&inside, record, false);
                assert!(inked, "{name} drawn, recorded {record}");
                assert!(said.is_empty(), "{name} drawn, recorded {record}: {said:?}");
            }
        }
    }

    /// A row partly above the canvas whose line ink lies wholly above `y = 0` draws no pixels on
    /// the page, so a failed sub-canvas allocation emits no `DroppedLegendSwatch` (#4127).
    #[test]
    fn a_row_whose_line_ink_lies_above_the_canvas_says_nothing_when_unallocated() {
        use rustgis_data::Dataset;
        use rustgis_map::{Map, Rgba, Symbol};
        let across = PatchSize { width: 16.0, height: 9.0, shape: LegendPatchShape::Rectangle, line: Default::default() };
        let mut map = Map::new("Map");
        let id = map.add_dataset(Dataset::new("Roads", GeometryType::Polyline, Vec::new()));
        let line = map.layer(id).unwrap().clone();
        let s = Symbol { stroke: Rgba::rgb(200, 0, 0), stroke_width: 1.0, ..Symbol::default_for(GeometryType::Polyline, 0) };
        let run = |record: bool, fail: bool| {
            let mut pm = if record { Canvas::recording(60, 40).unwrap() } else { Canvas::new(60, 40).unwrap() };
            let _ = crate::approximations::take();
            let _cap = fail.then(|| crate::canvas::SubLimit::set(0));
            swatch(&mut pm, (10.0, -13.0, 16.0, 15.0), &line, (&s, &[], &[]), 0.5, 1.0, (1.0, across, (0.0, 6.0)));
            drop(_cap);
            let said: Vec<_> = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
            let inked = if record {
                !pm.into_drawing().unwrap().finish().2.is_empty()
            } else {
                pm.into_pixmap().pixels().iter().any(|p| p.alpha() > 0)
            };
            (inked, said)
        };
        for record in [false, true] {
            let (_, said) = run(record, true);
            assert!(said.is_empty(), "above canvas failed, recorded {record}: {said:?}");
            if !record {
                let (inked, said) = run(false, false);
                assert!(!inked, "above canvas draws no pixels on the page");
                assert!(said.is_empty(), "above canvas drawn: {said:?}");
            }
        }
    }

    /// The same width-1 line row positioned where its ink intersects the canvas (both fully on the
    /// page and partly clipped at the top edge) reports `DroppedLegendSwatch` when sub-canvas
    /// allocation fails (#4127).
    #[test]
    fn a_row_whose_line_ink_meets_the_canvas_says_so_when_unallocated() {
        use rustgis_data::{Dataset, loss::LossCode};
        use rustgis_map::{Map, Rgba, Symbol};
        let across = PatchSize { width: 16.0, height: 9.0, shape: LegendPatchShape::Rectangle, line: Default::default() };
        let mut map = Map::new("Map");
        let id = map.add_dataset(Dataset::new("Roads", GeometryType::Polyline, Vec::new()));
        let line = map.layer(id).unwrap().clone();
        let s = Symbol { stroke: Rgba::rgb(200, 0, 0), stroke_width: 1.0, ..Symbol::default_for(GeometryType::Polyline, 0) };
        let want = [(
            Some(LossCode::DroppedLegendSwatch),
            "Roads: its legend swatch isn't drawn, as there isn't memory for its picture".to_string(),
        )];
        let run = |y: f32, record: bool, fail: bool| {
            let mut pm = if record { Canvas::recording(60, 40).unwrap() } else { Canvas::new(60, 40).unwrap() };
            let _ = crate::approximations::take();
            let _cap = fail.then(|| crate::canvas::SubLimit::set(0));
            swatch(&mut pm, (10.0, y, 16.0, 15.0), &line, (&s, &[], &[]), 0.5, 1.0, (1.0, across, (0.0, 6.0)));
            drop(_cap);
            let said: Vec<_> = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
            let inked = if record {
                !pm.into_drawing().unwrap().finish().2.is_empty()
            } else {
                pm.into_pixmap().pixels().iter().any(|p| p.alpha() > 0)
            };
            (inked, said)
        };
        for record in [false, true] {
            for y in [10.0, -5.0] {
                let (inked, said) = run(y, record, true);
                assert!(!inked, "y={y} failed, recorded {record}");
                assert_eq!(said, want, "y={y} failed, recorded {record}");

                let (inked, said) = run(y, record, false);
                assert!(inked, "y={y} drawn, recorded {record}");
                assert!(said.is_empty(), "y={y} drawn, recorded {record}: {said:?}");
            }
        }
    }

    /// A swatch with a drop shadow whose picture can't be allocated says the shadow is left out
    /// only when the swatch shows ink: a clear polygon casts none, so it says nothing, with memory
    /// or without; a red one says so with `DroppedEffect`.
    #[test]
    fn a_clear_swatch_with_a_shadow_without_memory_says_nothing() {
        use rustgis_data::{Dataset, loss::LossCode};
        use rustgis_map::effects::DropShadow;
        use rustgis_map::{Map, Rgba, Symbol};
        let across = PatchSize { width: 16.0, height: 9.0, shape: LegendPatchShape::Rectangle, line: Default::default() };
        let mut map = Map::new("Map");
        let id = map.add_dataset(Dataset::new("Parks", GeometryType::Polygon, Vec::new()));
        let mut l = map.layer(id).unwrap().clone();
        l.shadow = Some(DropShadow { dx: 0.0, dy: 2.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 1.0 });
        let clear = Rgba::new(0, 0, 0, 0);
        let base = Symbol::default_for(GeometryType::Polygon, 0);
        let run = |s: &Symbol, record: bool, fail: bool| {
            let mut pm = if record { Canvas::recording(60, 40).unwrap() } else { Canvas::new(60, 40).unwrap() };
            let _ = crate::approximations::take();
            let _cap = fail.then(|| crate::canvas::SubLimit::set(0));
            swatch(&mut pm, (10.0, 10.0, 16.0, 15.0), &l, (s, &[], &[]), 0.5, 1.0, (1.0, across, (0.0, 6.0)));
            drop(_cap);
            crate::approximations::take().into_iter().filter_map(|n| n.loss).collect::<Vec<_>>()
        };
        let clear_poly = Symbol { fill: clear, stroke: clear, ..base };
        let red_poly = Symbol { fill: Rgba::rgb(200, 0, 0), stroke: clear, ..base };
        for record in [false, true] {
            for fail in [true, false] {
                let said = run(&clear_poly, record, fail);
                assert!(said.is_empty(), "clear, recorded {record}, failed {fail}: {said:?}");
            }
            let said = run(&red_poly, record, true);
            assert!(said.contains(&LossCode::DroppedEffect), "red, recorded {record}: {said:?}");
            let said = run(&red_poly, record, false);
            assert!(said.is_empty(), "red drawn, recorded {record}: {said:?}");
        }
        // A line drawn wholly above its row casts its shadow into the row: said when it can't be.
        let line_id = map.add_dataset(Dataset::new("Roads", GeometryType::Polyline, Vec::new()));
        let mut line = map.layer(line_id).unwrap().clone();
        line.shadow = Some(DropShadow { dx: 0.0, dy: 30.0, blur: 0.0, color: Rgba::rgb(0, 0, 0), opacity: 1.0 });
        let s = line.symbol(0);
        let off_row =
            [rustgis_map::LineStroke { color: Some(Rgba::rgb(200, 0, 0)), width: Some(2.0), offset: -30.0, ..Default::default() }];
        for record in [false, true] {
            let mut pm = if record { Canvas::recording(60, 80).unwrap() } else { Canvas::new(60, 80).unwrap() };
            let _ = crate::approximations::take();
            let cap = crate::canvas::SubLimit::set(0);
            swatch(&mut pm, (10.0, 40.0, 16.0, 15.0), &line, (&s, &off_row, &[]), 0.5, 1.0, (1.0, across, (0.0, 6.0)));
            drop(cap);
            let said: Vec<_> = crate::approximations::take().into_iter().filter_map(|n| n.loss).collect();
            assert!(said.contains(&LossCode::DroppedEffect), "off-row line, recorded {record}: {said:?}");
            // With memory, the shadow the row cuts is said as cut, as before.
            line.shadow = Some(DropShadow { dy: 20.0, ..line.shadow.unwrap() });
            let mut pm = if record { Canvas::recording(60, 80).unwrap() } else { Canvas::new(60, 80).unwrap() };
            swatch(&mut pm, (10.0, 40.0, 16.0, 15.0), &line, (&s, &off_row, &[]), 0.5, 1.0, (1.0, across, (0.0, 6.0)));
            let said: Vec<_> = crate::approximations::take().into_iter().filter_map(|n| n.loss).collect();
            assert!(!said.is_empty(), "off-row line cut by its row, recorded {record}");
            line.shadow = Some(DropShadow { dy: 30.0, ..line.shadow.unwrap() });
        }
    }
}
