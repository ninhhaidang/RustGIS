//! The colorbar and its title.

use super::*;

/// A label's line height, as a multiple of its size.
const LABEL_LINE: f32 = 1.2;
/// A tick's length past the bar, in pixels at 96 dpi.
const TICK_PX: f32 = 2.5;
/// The gap between a tick and its label, in pixels at 96 dpi.
pub(super) const GAP_PX: f32 = 1.5;
/// The thinnest horizontal bar drawn with its labels, in pixels at 96 dpi.
const MIN_BAR_PX: f32 = 3.0;

/// How a colorbar is laid out.
pub(super) struct Bar<'a> {
    pub(super) title: &'a str,
    pub(super) orientation: Orientation,
    pub(super) ticks: usize,
    pub(super) side: TickSide,
    pub(super) reverse: bool,
    /// Labels with a decimal comma ([`Layout::decimal_comma`]).
    pub(super) comma: bool,
    /// Its title, outline, ticks and labels (#2257).
    pub(super) ink: Rgba,
    /// Its labels' size in points, and the decimals chosen for them (#3437).
    pub(super) text_pt: f64,
    pub(super) decimals: Option<u8>,
}

/// `n` values from `lo` to `hi`, the ends included, with the fewest decimals that keep each within
/// a twentieth of the step of its value.
pub(super) fn tick_labels(lo: f64, hi: f64, n: usize) -> Vec<(f64, String)> {
    if !(lo.is_finite() && hi.is_finite()) {
        return Vec::new();
    }
    let n = if hi > lo { n.clamp(2, rustgis_map::layout::MAX_COLORBAR_TICKS) } else { 1 };
    let step = if n > 1 { (hi - lo) / (n - 1) as f64 } else { 0.0 };
    let values: Vec<f64> = (0..n).map(|i| if i + 1 == n { hi } else { lo + step * i as f64 }).collect();
    if values.iter().any(|v| v.abs() >= 1e6) {
        return values.into_iter().map(|v| (v, rustgis_map::symbology::fmt_num(v))).collect();
    }
    let tol = if step > 0.0 { step * 0.05 } else { (lo.abs() * 1e-3).max(1e-9) };
    let decimals = (0..=6)
        .find(|d| {
            let k = 10f64.powi(*d);
            values.iter().all(|v| ((v * k).round() / k - v).abs() <= tol)
        })
        .unwrap_or(6) as usize;
    // Rounded first, then + 0.0, so a value rounded to zero isn't printed "-0".
    let k = 10f64.powi(decimals as i32);
    values.into_iter().map(|v| (v, format!("{:.*}", decimals, (v * k).round() / k + 0.0))).collect()
}

/// A colorbar laid out in its element ([`colorbar_plan`]): what [`colorbar`] draws, and what the
/// page's cut-off check ([`text_losses`]) says of it, from one layout.
pub(super) struct ColorbarPlan {
    /// The title's lines drawn, each with the middle of its line (pixels).
    pub(super) title: Vec<(String, f32)>,
    /// The bar's blocks or samples, low to high, each with where it starts and ends along the bar
    /// (0 to 1), and its rectangle (x, y, width, height).
    pub(super) blocks: Vec<(f32, f32, Rgba)>,
    pub(super) rect: (f32, f32, f32, f32),
    /// The bar runs down the page, and from high to low along it (its start is left or top).
    pub(super) vertical: bool,
    pub(super) flip: bool,
    /// The labels drawn: each one's text, its tick's two ends, where it is drawn, and whether
    /// centred on it (else from its left).
    pub(super) labels: Vec<(String, [(f32, f32); 2], (f32, f32), bool)>,
    /// How many labels a short or narrow element leaves out that the page's cut-off check says:
    /// those that would spill out of it, or all of them with no room for a bar (#2638), and the
    /// last one where the first and last would touch (#3501). Labels thinned between the two
    /// aren't counted, but for a raster's stops (#4002), whose values follow no step a reader
    /// could fill in.
    pub(super) spilled: usize,
}

/// A colorbar in `r` at `ppp` (#2638): its title's lines that fit over the bar's own room
/// ([`colorbar_title_drawn`]), the bar, leaving room for the labels on their side and for the end
/// labels to stand past its ends, and the labels that stay inside the element, thinned evenly where
/// they would touch, as a scale bar's are ([`scale_bar_kept`], #3501): the first and last of those
/// always, unless the two would touch, and then only the first along the bar, the last counted
/// in `spilled`. A raster's stops (#4002) aren't evenly spaced: of theirs, each label that clears the
/// one before it and the last is kept.
pub(super) fn colorbar_plan(r: Rect, scale: &ColorScale, bar: &Bar, ppp: f32) -> ColorbarPlan {
    let px = label_px(bar.text_pt, ppp);
    let width = |s: &str| text::measure(s, px / 1.33, false);
    let (mut top, bottom) = (r.y(), r.y() + r.height());
    let mut title = Vec::new();
    if !bar.title.is_empty() {
        let tpx = COLORBAR_TITLE_PT as f32 * 1.33 * ppp;
        // Wrapped to the element's width (#2493).
        let lines = colorbar_title_lines(bar.title, f64::from(r.width()) / (f64::from(ppp) * PT_PER_MM));
        let drawn = colorbar_title_drawn(lines.len(), top, bottom - colorbar_bar_room(ppp, bar.orientation, bar.text_pt), tpx);
        title = lines.into_iter().take(drawn).enumerate().map(|(i, line)| (line, top + tpx * (0.6 + 1.25 * i as f32))).collect();
        // A title held back whole takes no room: the bar starts at the element's top.
        if drawn > 0 {
            top += tpx * (1.4 + 1.25 * (drawn - 1) as f32);
        }
    }
    // A label as chosen: with its decimals, or as the scale writes it. The comma is put in below.
    let written = |v: f64, auto: String| match bar.decimals {
        Some(d) => fixed_number(v, usize::from(d.min(rustgis_map::layout::MAX_COLORBAR_DECIMALS)), false),
        None => auto,
    };
    // Where each block or sample sits along the bar (0 low to 1 high), and the labels with theirs.
    let even = |colors: &[Rgba]| -> Vec<(f32, f32, Rgba)> {
        let n = colors.len() as f32;
        colors.iter().enumerate().map(|(i, c)| (i as f32 / n, (i + 1) as f32 / n, *c)).collect()
    };
    let (blocks, labels): (Vec<(f32, f32, Rgba)>, Vec<(f32, String)>) = match scale {
        ColorScale::Ramp { lo, hi, colors } => {
            let span = hi - lo;
            let labels = tick_labels(*lo, *hi, bar.ticks)
                .into_iter()
                .map(|(v, s)| ((if span > 0.0 { (v - lo) / span } else { 0.5 }) as f32, written(v, s)))
                .collect();
            (even(colors), labels)
        }
        // Each stop's own value, not shortened, however many ticks are asked for (#4002).
        ColorScale::Stops { stops, colors, stepped } => {
            let text = |v: f64| written(v, rustgis_map::raster::short_num(v));
            if *stepped {
                let n = stops.len().max(1) as f32;
                let labels = stops.iter().enumerate().map(|(i, v)| (i as f32 / n, text(*v))).collect();
                (even(&colors.iter().map(|(_, c)| *c).collect::<Vec<_>>()), labels)
            } else {
                let (lo, hi) = (stops.first().copied().unwrap_or(0.0), stops.last().copied().unwrap_or(1.0));
                let at = |v: f64| ((v - lo) / (hi - lo)) as f32;
                // Each colour reaches half-way to its neighbours.
                let mut from = 0.0;
                let mut blocks = Vec::with_capacity(colors.len());
                for (i, (v, c)) in colors.iter().enumerate() {
                    let to = colors.get(i + 1).map_or(1.0, |(next, _)| at((v + next) / 2.0));
                    blocks.push((from, to, *c));
                    from = to;
                }
                (blocks, stops.iter().map(|v| (at(*v), text(*v))).collect())
            }
        }
        ColorScale::Steps { edges, colors } => {
            let n = colors.len().max(1) as f32;
            let labels = edges.iter().enumerate().map(|(i, v)| (i as f32 / n, written(*v, rustgis_map::symbology::fmt_num(*v)))).collect();
            (even(colors), labels)
        }
        // A box per class, its bounds at its edges as Steps' are: two where a class is left out
        // between them, none at an open end (#5197).
        ColorScale::Classes { edges, colors, normalized } => {
            use rustgis_map::symbology::{OPEN_BELOW, graduated_bound};
            let n = colors.len().max(1) as f32;
            let bounds: Vec<f64> = edges.iter().flatten().copied().collect();
            let labels = edges
                .iter()
                .enumerate()
                .filter(|(_, e)| !e.is_empty())
                .map(|(i, e)| {
                    let text: Vec<String> = e.iter().map(|v| written(*v, graduated_bound(*v, *normalized, OPEN_BELOW, &bounds))).collect();
                    (i as f32 / n, text.join(" / "))
                })
                .collect();
            (even(colors), labels)
        }
        ColorScale::Values(v) => {
            let n = v.len().max(1) as f32;
            let labels = v
                .iter()
                .enumerate()
                .map(|(i, (val, _))| ((i as f32 + 0.5) / n, written(*val, rustgis_map::symbology::fmt_num(*val))))
                .collect();
            (even(&v.iter().map(|(_, c)| *c).collect::<Vec<_>>()), labels)
        }
    };
    let vertical = bar.orientation == Orientation::Vertical;
    let flip = if vertical { !bar.reverse } else { bar.reverse };
    let mut plan = ColorbarPlan { title, blocks: Vec::new(), rect: (0.0, 0.0, 0.0, 0.0), vertical, flip, labels: Vec::new(), spilled: 0 };
    if blocks.is_empty() {
        return plan;
    }
    // No room for a bar: none is drawn, nor its labels.
    if r.width() < 2.0 || bottom - top < 2.0 {
        plan.spilled = labels.len();
        return plan;
    }
    let labels: Vec<(f32, String)> = labels.into_iter().map(|(at, s)| (at, decimal(s, bar.comma))).collect();
    let tick = TICK_PX * ppp;
    let gap = GAP_PX * ppp;
    let (bx, by, bw, bh) = if vertical {
        let label_w = labels.iter().map(|(_, s)| width(s)).fold(0.0f32, f32::max);
        let bw = (r.width() - label_w - tick - gap).clamp(2.0 * ppp, (r.width() * 0.45).max(2.0 * ppp)).min(r.width());
        let inset = (px / 2.0).min((bottom - top) * 0.25);
        let bx = if bar.side == TickSide::Start { r.x() + r.width() - bw } else { r.x() };
        (bx, top + inset, bw, (bottom - top - 2.0 * inset).max(1.0))
    } else {
        let ends = labels.first().map(|(_, s)| width(s)).unwrap_or(0.0).max(labels.last().map(|(_, s)| width(s)).unwrap_or(0.0));
        let inset = (ends / 2.0).min(r.width() * 0.25);
        // Too short for its labels (left out below, and said), the bar fills the element.
        let bh = match bottom - top - px * LABEL_LINE - tick - gap {
            h if h >= MIN_BAR_PX * ppp => h,
            _ => bottom - top,
        };
        let by = if bar.side == TickSide::Start { bottom - bh } else { top };
        (r.x() + inset, by, (r.width() - 2.0 * inset).max(1.0), bh)
    };
    plan.blocks = blocks;
    plan.rect = (bx, by, bw, bh);
    let len = if vertical { bh } else { bw };
    let along = |t: f32| if flip { (1.0 - t) * len } else { t * len };
    // A label (and its tick) is left out where it would spill out of a short or narrow element.
    let inside =
        |x: f32, y: f32, w: f32, h: f32| x >= r.x() - 1.0 && y >= r.y() - 1.0 && x + w <= r.right() + 1.0 && y + h <= r.bottom() + 1.0;
    let mut ordered: Vec<(f32, String)> = labels.into_iter().map(|(t, s)| (along(t.clamp(0.0, 1.0)), s)).collect();
    ordered.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Each label that stays inside the element, with the room it takes along the bar. One left out
    // takes none, so it doesn't thin the others.
    let (mut spans, mut placed) = (Vec::new(), Vec::new());
    for (d, label) in ordered {
        let lw = width(&label);
        let extent = if vertical { px } else { lw };
        let (tick_ends, at, centred, fits) = if vertical {
            let (y, x0) = (by + d, if bar.side == TickSide::Start { bx } else { bx + bw });
            let x1 = if bar.side == TickSide::Start { x0 - tick } else { x0 + tick };
            let lx = if bar.side == TickSide::Start { x1 - gap - lw } else { x1 + gap };
            ([(x0, y), (x1, y)], (lx, y), false, inside(lx, y - px / 2.0, lw, px))
        } else {
            let (x, y0) = (bx + d, if bar.side == TickSide::Start { by } else { by + bh });
            let y1 = if bar.side == TickSide::Start { y0 - tick } else { y0 + tick };
            let ly = if bar.side == TickSide::Start { y1 - gap - px * 0.5 } else { y1 + gap + px * 0.5 };
            ([(x, y0), (x, y1)], (x, ly), true, inside(x - lw / 2.0, ly - px / 2.0, lw, px))
        };
        if fits {
            spans.push((d - extent / 2.0, d + extent / 2.0));
            placed.push((label, tick_ends, at, centred));
        } else {
            plan.spilled += 1;
        }
    }
    // Where even the first and last would touch, only the first is drawn, never one label over
    // another, and the last is said with the labels that don't fit.
    let ends_touch = matches!((spans.first(), spans.last()), (Some(a), Some(b)) if spans.len() > 1 && a.1 + gap > b.0);
    let stops = matches!(scale, ColorScale::Stops { .. });
    let kept = if ends_touch {
        plan.spilled += if stops { spans.len() - 1 } else { 1 };
        vec![0]
    } else if stops {
        let mut kept: Vec<usize> = Vec::new();
        let mut free = f32::NEG_INFINITY;
        for (i, (from, to)) in spans.iter().enumerate() {
            if i + 1 == spans.len() || (free <= *from && spans.last().is_some_and(|(last, _)| to + gap <= *last)) {
                kept.push(i);
                free = to + gap;
            }
        }
        plan.spilled += spans.len() - kept.len();
        kept
    } else {
        scale_bar_kept(&spans, 0, gap)
    };
    plan.labels = placed.into_iter().enumerate().filter(|(i, _)| kept.contains(i)).map(|(_, l)| l).collect();
    plan
}

/// A colorbar: the bar, ticks and labels along it, and its title above, as [`colorbar_plan`] lays
/// them out. Title lines and labels left out are said with the page's cut-off texts
/// ([`text_losses`]).
pub(super) fn colorbar(pm: &mut Canvas, r: Rect, scale: &ColorScale, bar: &Bar, ppp: f64) {
    let ppp = ppp as f32;
    let dark = bar.ink;
    let px = label_px(bar.text_pt, ppp);
    let plan = colorbar_plan(r, scale, bar, ppp);
    let tpx = COLORBAR_TITLE_PT as f32 * 1.33 * ppp;
    for (line, y) in &plan.title {
        text::text_at(pm, line, r.x(), *y, tpx, dark, true, text::Align::Left, false);
    }
    if plan.blocks.is_empty() {
        return;
    }
    let (bx, by, bw, bh) = plan.rect;
    let len = if plan.vertical { bh } else { bw };
    let along = |t: f32| if plan.flip { (1.0 - t) * len } else { t * len };
    for (from, to, c) in &plan.blocks {
        let (a, b) = (along(*from), along(*to));
        let (s0, s1) = (a.min(b), a.max(b));
        // A touch longer than its share, so neighbours leave no seam.
        let rect =
            if plan.vertical { Rect::from_xywh(bx, by + s0, bw, s1 - s0 + 0.6) } else { Rect::from_xywh(bx + s0, by, s1 - s0 + 0.6, bh) };
        if let Some(rect) = rect.and_then(|q| q.intersect(&Rect::from_xywh(bx, by, bw, bh)?)) {
            pm.fill_rect(rect, &paint(*c, 1.0), Transform::identity(), None);
        }
    }
    let line = Stroke { width: 0.6 * ppp, ..Stroke::default() };
    if let Some(b) = Rect::from_xywh(bx, by, bw, bh) {
        pm.stroke_path(&PathBuilder::from_rect(b), &paint(dark, 1.0), &line, Transform::identity(), None);
    }
    for (label, [(x0, y0), (x1, y1)], (x, y), centred) in &plan.labels {
        let align = if *centred { text::Align::Center } else { text::Align::Left };
        text::text_at(pm, label, *x, *y, px, dark, false, align, false);
        let mut pb = PathBuilder::new();
        pb.move_to(*x0, *y0);
        pb.line_to(*x1, *y1);
        if let Some(p) = pb.finish() {
            pm.stroke_path(&p, &paint(dark, 1.0), &line, Transform::identity(), None);
        }
    }
}

/// A colorbar's title's size in points; it is drawn bold.
pub const COLORBAR_TITLE_PT: f64 = 9.0;

/// A colorbar's title's style, as [`colorbar_title_lines`] measures it: bold, from the left edge.
pub(super) fn colorbar_title_style() -> TextStyle {
    TextStyle {
        face: text::Face { bold: true, ..Default::default() },
        align: TextAlign::Left,
        spacing: 0.0,
        valign: TextVAlign::Top,
        line_spacing: USUAL_LINE_SPACING,
        justify: false,
    }
}

/// A colorbar's title's width in mm, its widest line, measured as [`colorbar_title_lines`] breaks
/// it.
pub fn colorbar_title_width_mm(title: &str) -> f64 {
    title_width_mm(title, COLORBAR_TITLE_PT, colorbar_title_style().face)
}

/// A title's width in mm at `pt` points in `face`, its widest line, at the resolution titles are broken at.
fn title_width_mm(title: &str, pt: f64, face: text::Face) -> f64 {
    let px = (pt * 1.33 * WRAP_PX_PER_MM / PT_PER_MM) as f32;
    title.lines().map(|line| f64::from(text::styled_extent(line, px, face, 0.0).1)).fold(0.0, f64::max) / WRAP_PX_PER_MM
}

/// The slack a colorbar's title gets on its width, in mm: a box made exactly as wide as the title
/// still takes it on one line once its width is rounded, or laid out in whole pixels.
pub(super) const COLORBAR_TITLE_SLACK_MM: f64 = 0.01;

/// A colorbar's title as the lines it is drawn in (#2493): broken at spaces to fit `width` mm, a
/// word wider than that across lines, as a wrapped text is ([`wrapped`]), at one resolution
/// whatever it is drawn at, so the page, each export and a publication's sizing break it alike. A
/// title of one line that fits is that line, as it is. Past 200 lines, one more line with text
/// says it goes on, as for a wrapped text.
pub fn colorbar_title_lines(title: &str, width: f64) -> Vec<String> {
    title_lines(title, width, COLORBAR_TITLE_PT, colorbar_title_style().face)
}

/// A title of `pt` points in `face` (bold) as the lines it is drawn in, broken to fit `width` mm
/// ([`colorbar_title_lines`], and a legend's, #3129, which differ in size and face).
pub(super) fn title_lines(title: &str, width: f64, pt: f64, face: text::Face) -> Vec<String> {
    let pt = pt.clamp(2.0, 400.0);
    let width = width + COLORBAR_TITLE_SLACK_MM;
    if !title.contains('\n') && title_width_mm(title, pt, face) <= width {
        return vec![title.to_string()];
    }
    wrapped(title, width, pt, TextStyle { face, ..colorbar_title_style() }).lines().map(str::to_string).collect()
}

/// How many of a colorbar's `lines` of title it draws in an element from `top` (pixels), its
/// title at `px` pixels (#2493): each line only when the room it takes ends by `limit`, the
/// element's bottom less the bar's own room ([`colorbar_bar_room`]), the first too, so the bar
/// always keeps its labels (#2638); at most 200. The page's cut-off check ([`text_losses`])
/// counts the lines left out the same way, so a colorbar too short for its title says so.
pub(super) fn colorbar_title_drawn(lines: usize, top: f32, limit: f32, px: f32) -> usize {
    (0..lines.min(200)).take_while(|i| top + px * (1.4 + 1.25 * *i as f32) <= limit).count()
}

/// A colorbar's labels' size in pixels at `ppp`, `pt` points brought into range as a file's is.
pub(super) fn label_px(pt: f64, ppp: f32) -> f32 {
    layout_text_in_range(pt, COLORBAR_TEXT_PT) as f32 * 1.33 * ppp
}

/// The least room a colorbar's bar takes under its title, in pixels at `ppp` (#2638), as
/// [`colorbar`] lays it out: a horizontal bar 3 pixels thick (at 96 dpi) with its ticks and its
/// labels, of `pt` points, under it; a vertical one, whose labels are at its side, two labels'
/// height, so its end labels, centred on the bar's ends, stay inside the element. A title stops
/// short of it, so its lines never leave the bar without its labels.
pub(super) fn colorbar_bar_room(ppp: f32, orientation: Orientation, pt: f64) -> f32 {
    let px = label_px(pt, ppp);
    match orientation {
        Orientation::Horizontal => px * LABEL_LINE + (TICK_PX + GAP_PX + MIN_BAR_PX) * ppp,
        Orientation::Vertical => 2.0 * px,
    }
}
