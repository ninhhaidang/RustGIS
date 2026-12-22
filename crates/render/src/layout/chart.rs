//! The chart element: bars, values and key.

use super::*;

/// A chart as a page drew it ([`drawn_charts`]): its element's id and the data it read.
pub type DrawnChart = (u32, rustgis_map::layout::ChartData);

thread_local! {
    /// While [`drawn_charts`] runs on this thread: the charts drawn, each with each data once.
    static DRAWN: std::cell::RefCell<Option<Vec<DrawnChart>>> = const { std::cell::RefCell::new(None) };
}

/// Ends the list [`drawn_charts`] opened when dropped, even by a panic.
struct DrawnList(bool);

impl Drop for DrawnList {
    fn drop(&mut self) {
        if self.0 {
            DRAWN.set(None);
        }
    }
}

/// `f`, and the charts the pages it drew on this thread drew, each once for each data it was
/// drawn with (a map series draws a chart a page), in the order first drawn: what an export says
/// of them, from the rows each page read, which a streamed layer holds only as it is drawn. A
/// call inside another lists nothing and leaves its charts to the outer one.
pub fn drawn_charts<T>(f: impl FnOnce() -> T) -> (T, Vec<DrawnChart>) {
    let opened = DRAWN.with_borrow_mut(|d| {
        let none = d.is_none();
        if none {
            *d = Some(Vec::new());
        }
        none
    });
    let _list = DrawnList(opened);
    let out = f();
    let listed = if opened { DRAWN.with_borrow_mut(Option::take).unwrap_or_default() } else { Vec::new() };
    (out, listed)
}

/// Lists the chart `id` drawn with `data`, while [`drawn_charts`] runs.
pub(super) fn drawn_chart(id: u32, data: &rustgis_map::layout::ChartData) {
    DRAWN.with_borrow_mut(|d| {
        if let Some(listed) = d
            && !listed.iter().any(|(i, drawn)| *i == id && drawn == data)
        {
            listed.push((id, data.clone()));
        }
    });
}

/// The look a chart is drawn in, following the data it was read as: a range look over rows with
/// no second values (read as bars) draws them as bars, in its own colours. The page takes its look
/// from [`rustgis_map::layout::ElementKind::chart_drawn_look`], which already does (#5314).
fn drawn_look(data: &rustgis_map::layout::ChartData, look: &ChartLook) -> ChartLook {
    if look.form != ChartForm::Range || data.ends.len() == data.bars.len() {
        return *look;
    }
    ChartLook { form: ChartForm::Bars, ..*look }
}

/// A bar chart of `data`'s bars ([`ElementKind::chart_data_of`]) drawn as `look` says, its title,
/// labels and values in `dark`, its values with a decimal comma when `comma`. With a negative
/// value, bars run either way from a zero line (#2487). Stacked, each bar is drawn as its
/// stretches in the colours of the key under the title, those above zero from it on and those
/// below from it back, its value past the end of the side it ends on.
pub(super) fn chart(pm: &mut Canvas, r: Rect, data: &rustgis_map::layout::ChartData, look: &ChartLook, dark: Rgba, ppp: f64, comma: bool) {
    let ppp = ppp as f32;
    let vals = &data.bars;
    let look = &drawn_look(data, look);
    if look.form == ChartForm::Range {
        let px = 7.5 * 1.33 * ppp;
        let title_h = if data.title.is_empty() { 0.0 } else { px * 1.6 };
        let (key_h, _) = range_key(None, r, 0.0, &data.end_names, &look.end_colors, (px, ppp), dark);
        match RangeRows::new(r, title_h + key_h, data, look, (px, ppp), comma) {
            Some(rows) if rows.has_room() => {
                if !data.title.is_empty() {
                    text::text_at(pm, &data.title, r.x(), r.y() + title_h / 2.0, px * 1.15, dark, true, text::Align::Left, false);
                }
                range_key(Some(pm), r, r.y() + title_h, &data.end_names, &look.end_colors, (px, ppp), dark);
                rows.draw(pm, data, look, dark);
            }
            _ => placeholder(pm, r, "Chart", ppp as f64),
        }
        return;
    }
    if look.form == ChartForm::Treemap {
        let px = 7.5 * 1.33 * ppp;
        if treemap(Some(pm), r, data, look, (px, ppp), comma, dark).is_err() {
            placeholder(pm, r, "Chart", ppp as f64);
        } else if !data.title.is_empty() {
            text::text_at(pm, &data.title, r.x(), r.y() + px * 0.8, px * 1.15, dark, true, text::Align::Left, false);
        }
        return;
    }
    if !has_bars(data) {
        placeholder(pm, r, "Chart", ppp as f64);
        return;
    }
    let px = 7.5 * 1.33 * ppp;
    let Some((title_h, key_h)) = chart_head(r, data, look, px, ppp) else {
        placeholder(pm, r, "Chart", ppp as f64);
        return;
    };
    if !data.title.is_empty() {
        text::text_at(pm, &data.title, r.x(), r.y() + title_h / 2.0, px * 1.15, dark, true, text::Align::Left, false);
    }
    chart_key(Some(pm), r, r.y() + title_h, &data.key, px, ppp, dark);
    let values = written_values(vals, look, comma);
    let bars = ChartBars::new(r, title_h + key_h, data, &values, look, (px, ppp), dark);
    let labelled = data.labelled && !look.hide_labels;
    match look.orientation {
        Orientation::Horizontal => bars.across(pm, labelled),
        Orientation::Vertical => bars.columns(pm, labelled),
    }
}

/// The span a chart's bars run over: from the most a bar reaches below zero to the most above,
/// stacked its stretches below zero added up and those above.
pub fn chart_span(data: &rustgis_map::layout::ChartData) -> (f64, f64) {
    data.bars
        .iter()
        .enumerate()
        .map(|(i, (v, _))| data.stretches.get(i).filter(|s| !s.is_empty()).map_or_else(|| reach(&[*v]), |s| reach(s)))
        .fold((0.0_f64, 0.0_f64), |(lo, hi), (l, h)| (lo.min(l), hi.max(h)))
}

/// The heights of a chart's title and key over its bars in `r`, its text `px` high: no title
/// leaves its room to the bars. Stacked, a box too short to leave the bars a line under its title
/// and key has none (it draws its placeholder rather than a key past its bottom and bars with no
/// room); as columns, the bars' line is past the room their labels and values may take (written
/// at most `px` high, [`ChartBars::columns`]), so they always have it. Not stacked, it draws as
/// before.
pub(super) fn chart_head(r: Rect, data: &rustgis_map::layout::ChartData, look: &ChartLook, px: f32, ppp: f32) -> Option<(f32, f32)> {
    let title_h = if data.title.is_empty() { 0.0 } else { px * 1.6 };
    let key_h = chart_key(None, r, 0.0, &data.key, px, ppp, INK);
    let line = px * 1.4;
    let below = match look.orientation {
        Orientation::Horizontal => 0.0,
        Orientation::Vertical => {
            let (min, max) = chart_span(data);
            let values = |on: bool| if look.values && on { line } else { 0.0 };
            (if data.labelled && !look.hide_labels { line } else { 0.0 }) + values(max > 0.0) + values(min < 0.0)
        }
    };
    (data.key.is_empty() || title_h + key_h + line + below <= r.height()).then_some((title_h, key_h))
}

/// Why a treemap ([`treemap`]) draws its placeholder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum NoBoxes {
    /// No value has an area: it has no box to draw, whatever its box.
    Empty,
    /// Its title leaves its boxes no room.
    Head,
    /// Its key, under its boxes, leaves them no room, or the box is too narrow for it.
    Key,
}

/// A treemap's box as laid out ([`treemap`]): where it is drawn, its colour, the band of its
/// outline inside it, and the lines written in it; `keyed`, it has text with no room in it, which
/// the key under the boxes gives instead.
struct LaidBox {
    bar: usize,
    at: (f32, f32, f32, f32),
    colour: Rgba,
    band: f32,
    lines: Vec<String>,
    keyed: Option<KeyLine>,
}

/// A line of a treemap's key: its text, and whether its name was cut at [`KEY_NAME_CHARS`].
type KeyLine = (String, bool);

/// The most characters of a box's name its key line keeps: past it, the name is cut with "…" and
/// counted among the lines cut short, so a long attribute value costs little to lay out.
pub const KEY_NAME_CHARS: usize = 200;

/// `name` as one line, its runs of spaces and line breaks one space, kept to [`KEY_NAME_CHARS`]
/// characters with "…" after them past it; and whether it was cut.
fn key_name(name: &str) -> KeyLine {
    // Read a character at a time, so a name of no spaces stops at the cap too.
    let mut out = String::new();
    let (mut count, mut space) = (0, false);
    for c in name.chars() {
        if c.is_whitespace() {
            space = count > 0;
            continue;
        }
        let needed = if space { 2 } else { 1 };
        if count + needed > KEY_NAME_CHARS {
            out.push('…');
            return (out, true);
        }
        if space {
            out.push(' ');
            space = false;
        }
        out.push(c);
        count += needed;
    }
    (out, false)
}

/// The most times a treemap lays its boxes out under its key ([`treemap`]) before it gives every box
/// with text in the key, which settles at once. A box once in the key stays there, so the key only
/// grows; a chart settles in a few passes (`KEY_PASSES_TAKEN` in the tests counts them), so this
/// only bounds the cost of one that takes longer.
pub const KEY_PASSES: usize = 8;

#[cfg(test)]
thread_local! {
    /// How many passes the last treemap laid out on this thread took.
    pub(super) static KEY_PASSES_TAKEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// A lower [`KEY_PASSES`] for the tests on this thread, to reach what follows it.
    pub(super) static KEY_PASSES_HELD: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// [`KEY_PASSES`], or in the tests the number held on this thread.
fn key_passes() -> usize {
    #[cfg(test)]
    if let Some(n) = KEY_PASSES_HELD.get() {
        return n;
    }
    KEY_PASSES
}

/// What a treemap's box writes of the value `v` with values on (#2860): the value, or with
/// `percent` its share of the whole ([`rustgis_map::layout::ChartData::share`]), with a decimal
/// comma when `comma`; none with values off.
fn box_value(data: &rustgis_map::layout::ChartData, look: &ChartLook, v: f64, comma: bool) -> Option<String> {
    if !look.values {
        return None;
    }
    let text = if look.percent {
        rustgis_map::layout::chart_share_text(data.share(v)?, look.decimals)
    } else {
        rustgis_map::layout::chart_value_text(v, look.decimals)
    };
    Some(decimal(text, comma))
}

/// A treemap of `data`'s bars in `r` (#2860), its text `px` high at `ppp` pixels per point, its values
/// with a decimal comma when `comma`: a box per bar with a value above 0, its area in proportion to
/// it ([`rustgis_map::layout::treemap`]), under its title (which the caller writes), a gap between
/// boxes, in the bar's colour (the look's without one), with the look's bar outline inside it. Each
/// box has its name, wrapped at spaces, and its value (or its share, [`box_value`]) when the look has
/// values, in the ink that contrasts more with it ([`rustgis_map::layout::chart_ink_on`]), from its
/// top left inside the outline. A box too small for all of it, a name past [`TREEMAP_NAME_CHARS`]
/// characters among them, keeps its colour, and the key under the boxes gives its swatch, name and
/// value instead ([`treemap_key`]); the boxes are laid out again in the room the key leaves them,
/// until the boxes it lists are those with no room. A box under a pixel across is drawn a pixel
/// across ([`inset`]). Returns how many of the key's lines are cut short and how many boxes are
/// drawn under a point across, or why it draws none. Without a canvas it only
/// measures, as [`chart_crowded`] does.
fn treemap(
    mut pm: Option<&mut Canvas>,
    r: Rect,
    data: &rustgis_map::layout::ChartData,
    look: &ChartLook,
    (px, ppp): (f32, f32),
    comma: bool,
    dark: Rgba,
) -> Result<Boxes, NoBoxes> {
    if !data.bars.iter().any(|(v, _)| *v > 0.0) {
        return Err(NoBoxes::Empty);
    }
    let line = px * 1.4;
    let title_h = if data.title.is_empty() { 0.0 } else { px * 1.6 };
    let room_h = r.height() - title_h;
    if title_h > 0.0 && room_h < line {
        return Err(NoBoxes::Head);
    }
    let top = r.y() + title_h;
    // The key's height and the boxes laid out over it: each layout lists the boxes without room,
    // whose key takes room from the boxes, until the key it lists fits the room it was given. A
    // smaller room leaves more boxes without room, so it settles in a few passes; one that hasn't
    // in KEY_PASSES gives every box with text in the key.
    let key_gap = 2.0 * ppp;
    let mut key_h = 0.0_f32;
    let mut settled = None;
    // A box once given in the key stays there, so the key only grows and settles: a box that
    // would have room again in a smaller key is named in the key all the same.
    let mut keyed = vec![false; data.bars.len()];
    // The pass is counted only in the tests.
    for _pass in 1..=key_passes() {
        #[cfg(test)]
        KEY_PASSES_TAKEN.set(_pass);
        // A key needs the boxes a line of room at least; with none, they take what there is.
        let boxes_h = room_h - if key_h > 0.0 { key_h + key_gap } else { 0.0 };
        if key_h > 0.0 && boxes_h < line {
            return Err(NoBoxes::Key);
        }
        let laid = lay_boxes(r, (top, boxes_h), data, look, (px, ppp), comma, &keyed);
        let mut grew = false;
        for b in laid.iter().filter(|b| b.keyed.is_some()) {
            if let Some(k) = keyed.get_mut(b.bar).filter(|k| !**k) {
                (*k, grew) = (true, true);
            }
        }
        let entries: Vec<(Rgba, KeyLine)> = laid.iter().filter_map(|b| Some((b.colour, b.keyed.clone()?))).collect();
        let needed = treemap_key_height(r, &entries, px, ppp);
        if !needed.is_finite() {
            return Err(NoBoxes::Key);
        }
        if !grew {
            settled = Some((boxes_h, laid, entries));
            break;
        }
        key_h = needed;
    }
    // Not settled in KEY_PASSES: every box with text is given in the key, which then settles at once.
    let settled = match settled {
        Some(settled) => settled,
        None => {
            keyed.fill(true);
            let all = lay_boxes(r, (top, room_h), data, look, (px, ppp), comma, &keyed);
            let entries: Vec<(Rgba, KeyLine)> = all.iter().filter_map(|b| Some((b.colour, b.keyed.clone()?))).collect();
            let needed = treemap_key_height(r, &entries, px, ppp);
            let boxes_h = room_h - if needed > 0.0 { needed + key_gap } else { 0.0 };
            if !needed.is_finite() || (needed > 0.0 && boxes_h < line) {
                return Err(NoBoxes::Key);
            }
            (boxes_h, lay_boxes(r, (top, boxes_h), data, look, (px, ppp), comma, &keyed), entries)
        }
    };
    let (boxes_h, laid, entries) = settled;
    let thin = laid.iter().filter(|b| b.at.2.min(b.at.3) < POINT * ppp).count();
    let line_h = px * 1.2;
    if let Some(pm) = pm.as_deref_mut() {
        for b in &laid {
            let (x, y, w, h) = b.at;
            fill(pm, b.colour, x, y, w, h);
            if let Some(o) = look.bar_outline {
                box_outline(pm, b.at, b.band, o.color);
            }
            let ink = rustgis_map::layout::chart_ink_on(b.colour, look.paper);
            let pad = 2.0 * ppp + b.band;
            for (n, t) in b.lines.iter().enumerate() {
                text::text_at(pm, t, x + pad, y + pad + line_h * (n as f32 + 0.5), px, ink, false, text::Align::Left, false);
            }
        }
    }
    let (_, cut) = treemap_key(pm, r, top + boxes_h + key_gap, &entries, px, ppp, dark);
    Ok(Boxes { cut, thin })
}

/// A treemap's boxes laid out in the room `boxes_h` high from `top` in `r` ([`treemap`]): each one's
/// place, a half gap in from each edge it shares with another, colour and outline, and the lines
/// written in it, or the key's line for it when they have no room there.
fn lay_boxes(
    r: Rect,
    (top, boxes_h): (f32, f32),
    data: &rustgis_map::layout::ChartData,
    look: &ChartLook,
    (px, ppp): (f32, f32),
    comma: bool,
    keyed: &[bool],
) -> Vec<LaidBox> {
    let gap = ppp;
    let values: Vec<f64> = data.bars.iter().map(|(v, _)| *v).collect();
    let bottom = top + boxes_h;
    let room = (f64::from(r.x()), f64::from(top), f64::from(r.width()), f64::from(boxes_h));
    let boxes = rustgis_map::layout::treemap(&values, room);
    let line_h = px * 1.2;
    let width = |t: &str| text::measure(t, px / 1.33, false);
    let mut laid = Vec::with_capacity(boxes.len());
    for (i, ((v, name), b)) in data.bars.iter().zip(&boxes).enumerate() {
        let Some((x, y, w, h)) = *b else { continue };
        let (x, w) = inset(x as f32, w as f32, (r.x(), r.right()), gap);
        let (y, h) = inset(y as f32, h as f32, (top, bottom), gap);
        let colour = data.colors.get(i).copied().flatten().unwrap_or(look.bar_color);
        // The outline's band as drawn inside the box, which its text keeps clear of.
        let band = look.bar_outline.map_or(0.0, |o| (o.width as f32 * ppp).min(w / 3.0).min(h / 3.0).max(0.0));
        // Its name when the chart has names, and its value when it has values.
        let named = data.labelled && !name.trim().is_empty();
        let value = box_value(data, look, *v, comma);
        let mut lines = Vec::new();
        let mut key_line = None;
        if named || value.is_some() {
            let pad = 2.0 * ppp + band;
            let room_w = w - 2.0 * pad;
            let wrapped = if named { wrap_at_spaces(name, room_w, &width) } else { Some(Vec::new()) };
            let fits = wrapped.is_some() && value.as_ref().is_none_or(|t| width(t) <= room_w);
            lines.extend(wrapped.unwrap_or_default());
            lines.extend(value.clone());
            let given = keyed.get(i).copied().unwrap_or(false);
            if given || !fits || lines.len() as f32 * line_h > h - 2.0 * pad {
                lines.clear();
                let (name, capped) = if named { key_name(name) } else { (String::new(), false) };
                let line = match (named, value) {
                    (true, Some(v)) => format!("{name}: {v}"),
                    (true, None) => name,
                    (false, Some(v)) => v,
                    (false, None) => String::new(),
                };
                key_line = Some((line, capped));
            }
        }
        laid.push(LaidBox { bar: i, at: (x, y, w, h), colour, band, lines, keyed: key_line });
    }
    laid
}

/// How many of a treemap's boxes, `w` × `h` mm with no title or key, have no room for their text:
/// those its key would name.
#[cfg(test)]
pub(super) fn treemap_unfit(data: &rustgis_map::layout::ChartData, look: &ChartLook, w: f64, h: f64) -> usize {
    let Some(r) = Rect::from_xywh(0.0, 0.0, (w * PT_PER_MM) as f32, (h * PT_PER_MM) as f32) else { return 0 };
    lay_boxes(r, (0.0, r.height()), data, look, (7.5 * 1.33, 1.0), false, &[]).iter().filter(|b| b.keyed.is_some()).count()
}

/// A treemap's key from `top` (#2860 part 2): for each box with no room for its text, its swatch and
/// its line (name and value), in the boxes' order, down columns as wide as the widest line, as many
/// as fit across the chart. A line wider than the chart is cut to it with "…", as is a name past
/// [`KEY_NAME_CHARS`] characters ([`key_name`]). Returns the height it
/// takes (0 without lines, infinite in a chart narrower than a swatch and a gap) and how many lines it
/// cuts. Without a canvas it only measures.
fn treemap_key(mut pm: Option<&mut Canvas>, r: Rect, top: f32, entries: &[(Rgba, KeyLine)], px: f32, ppp: f32, dark: Rgba) -> (f32, usize) {
    let Some(KeyGrid { size, line_h, sw, gap, col_gap, col_w, rows }) = key_grid(r, entries, px, ppp) else {
        return (if entries.is_empty() { 0.0 } else { f32::INFINITY }, 0);
    };
    let room = col_w - sw - gap;
    let mut cut = 0;
    for (k, (colour, (t, capped))) in entries.iter().enumerate() {
        let fitted = super::picture::fitted_name(t, room, size / 1.33);
        if *capped || fitted != *t {
            cut += 1;
        }
        if let Some(pm) = pm.as_deref_mut() {
            let (col, row) = (k / rows, k % rows);
            let (x, y) = (r.x() + col as f32 * (col_w + col_gap), top + row as f32 * line_h);
            fill(pm, *colour, x, y + (line_h - sw) / 2.0, sw, sw);
            text::text_at(pm, &fitted, x + sw + gap, y + line_h / 2.0, size, dark, false, text::Align::Left, false);
        }
    }
    (rows as f32 * line_h, cut)
}

/// The height a treemap's key of `entries` takes in `r` ([`treemap_key`]), without cutting its
/// lines: 0 without lines, infinite in a chart narrower than a swatch and a gap.
fn treemap_key_height(r: Rect, entries: &[(Rgba, KeyLine)], px: f32, ppp: f32) -> f32 {
    match key_grid(r, entries, px, ppp) {
        Some(g) => g.rows as f32 * g.line_h,
        None if entries.is_empty() => 0.0,
        None => f32::INFINITY,
    }
}

/// How a treemap's key lays out its lines ([`treemap_key`]): its text size and line, its swatch and
/// gaps, its columns' width and how many rows they take. None without lines, or in a chart
/// narrower than a swatch and a gap.
struct KeyGrid {
    size: f32,
    line_h: f32,
    sw: f32,
    gap: f32,
    col_gap: f32,
    col_w: f32,
    rows: usize,
}

fn key_grid(r: Rect, entries: &[(Rgba, KeyLine)], px: f32, ppp: f32) -> Option<KeyGrid> {
    let size = px * 0.9;
    let (sw, gap) = (size * 0.8, 2.0 * ppp);
    let col_gap = 3.0 * gap;
    if entries.is_empty() || r.width() < sw + gap + 1.0 {
        return None;
    }
    let measure = |t: &str| text::measure(t, size / 1.33, false);
    let widest = entries.iter().map(|(_, (t, _))| sw + gap + measure(t)).fold(0.0_f32, f32::max);
    let col_w = widest.min(r.width());
    let cols = (((r.width() + col_gap) / (col_w + col_gap)).floor() as usize).clamp(1, entries.len());
    Some(KeyGrid { size, line_h: px * 1.4, sw, gap, col_gap, col_w, rows: entries.len().div_ceil(cols) })
}

/// What a treemap's boxes and key are too small for ([`treemap`]): how many of the key's lines are
/// cut short, and how many boxes are under a point across.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Boxes {
    cut: usize,
    thin: usize,
}

/// A treemap box's start and length along one side, `at` and `len`, a half `gap` in from each end
/// it shares with another box: not at the room's ends (`edges`), which the boxes reach. A box too
/// short for its gaps gives them up to half its length, and one under a pixel is drawn a pixel
/// long, as a bar's stretch is, so it keeps its colour; either way it stays inside the room.
fn inset(at: f32, len: f32, (lo, hi): (f32, f32), gap: f32) -> (f32, f32) {
    let near = |a: f32, b: f32| (a - b).abs() <= 1e-3;
    let start = if near(at, lo) { 0.0 } else { gap / 2.0 };
    let end = if near(at + len, hi) { 0.0 } else { gap / 2.0 };
    // Each end's gap scaled to leave at least half the box.
    let scale = if start + end > len / 2.0 && start + end > 0.0 { len / 2.0 / (start + end) } else { 1.0 };
    let (at, len) = (at + start * scale, len - (start + end) * scale);
    if len >= 1.0 || hi - lo < 1.0 {
        return (at, len);
    }
    (at.min(hi - 1.0).max(lo), 1.0)
}

/// The most characters of a name a treemap's box writes: a box with a longer name is given in the
/// key, its line cut to the box's width there.
pub const TREEMAP_NAME_CHARS: usize = 100;

/// `name` in lines at most `room` wide by `width`, broken at its spaces, filling each line; none when
/// a word is wider than that, or the name is past [`TREEMAP_NAME_CHARS`] characters.
fn wrap_at_spaces(name: &str, room: f32, width: &dyn Fn(&str) -> f32) -> Option<Vec<String>> {
    if name.chars().nth(TREEMAP_NAME_CHARS).is_some() {
        return None;
    }
    let mut lines: Vec<String> = Vec::new();
    for word in name.split_whitespace() {
        if width(word) > room {
            return None;
        }
        match lines.last_mut() {
            Some(l) if width(&format!("{l} {word}")) <= room => {
                l.push(' ');
                l.push_str(word);
            }
            _ => lines.push(word.to_string()),
        }
    }
    Some(lines)
}

/// A line `line` wide just inside the box `(x, y, w, h)`, in `colour`, filled as one shape so a
/// see-through one has no darker corners.
fn box_outline(pm: &mut Canvas, (x, y, w, h): (f32, f32, f32, f32), line: f32, colour: Rgba) {
    if line.partial_cmp(&0.0) != Some(std::cmp::Ordering::Greater) {
        return;
    }
    let mut shape = PathBuilder::new();
    for (bx, by, bw, bh) in
        [(x, y, w, line), (x, y + h - line, w, line), (x, y + line, line, h - 2.0 * line), (x + w - line, y + line, line, h - 2.0 * line)]
    {
        if let Some(b) = Rect::from_xywh(bx, by, bw, bh) {
            shape.push_rect(b);
        }
    }
    if let Some(shape) = shape.finish() {
        pm.fill_path(&shape, &paint(colour, 1.0), FillRule::Winding, Transform::identity(), None);
    }
}

/// Whether a chart has a bar to draw: without one it draws its placeholder whatever its box.
fn has_bars(data: &rustgis_map::layout::ChartData) -> bool {
    let (min, reach) = chart_span(data);
    !data.bars.is_empty() && (reach > 0.0 || min < 0.0)
}

/// Each bar's value as written past its end, when the look has them.
fn written_values(vals: &[(f64, String)], look: &ChartLook, comma: bool) -> Vec<String> {
    if !look.values {
        return Vec::new();
    }
    vals.iter().map(|(v, _)| decimal(rustgis_map::layout::chart_value_text(*v, look.decimals), comma)).collect()
}

/// Why a chart's box is too small for it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Crowded {
    /// A treemap whose title leaves its boxes no room: it draws its placeholder.
    TreemapHead,
    /// A treemap whose key leaves its boxes no room, or a box too narrow for its key: it draws
    /// its placeholder.
    TreemapKey,
    /// A treemap with lines of its key cut short to its width, and boxes under a point across,
    /// drawn a pixel across at least.
    Boxes { cut: usize, thin: usize },
    /// Stacked, its title and key leave its bars no room: it draws its placeholder.
    Head,
    /// As columns, their labels and values leave them no height: it draws its placeholder.
    Columns,
    /// Its bars, or the room they run in, come under a point.
    Thin,
    /// A range (#5314) whose title, key, labels, values and marks leave its rows no room: it draws
    /// its placeholder.
    RangeRoom,
    /// A range with names of its key cut short to its width, and `thin`, its rows or the room they
    /// run in under a point.
    RangeKey { cut: usize, thin: bool },
}

/// Why a chart with bars to draw, `w` × `h` mm in its look, can't be read in that box, if it
/// can't: what the commands warn of, worked out as [`chart`] lays it out at a pixel per
/// [`PT_PER_MM`] unit, so the page and the commands never tell it apart.
pub fn chart_crowded(data: &rustgis_map::layout::ChartData, look: &ChartLook, w: f64, h: f64) -> Option<Crowded> {
    let r = Rect::from_xywh(0.0, 0.0, (w * PT_PER_MM).max(1.0) as f32, (h * PT_PER_MM).max(1.0) as f32)?;
    let px = 7.5 * 1.33;
    let look = &drawn_look(data, look);
    if look.form == ChartForm::Range {
        let title_h = if data.title.is_empty() { 0.0 } else { px * 1.6 };
        let (key_h, cut) = range_key(None, r, 0.0, &data.end_names, &look.end_colors, (px, 1.0), INK);
        let rows = RangeRows::new(r, title_h + key_h, data, look, (px, 1.0), false)?;
        if !rows.has_room() {
            return Some(Crowded::RangeRoom);
        }
        let thin = rows.row_h * BAR_SHARE < POINT || rows.plot_w < POINT;
        return if cut > 0 { Some(Crowded::RangeKey { cut, thin }) } else { thin.then_some(Crowded::Thin) };
    }
    if look.form == ChartForm::Treemap {
        return match treemap(None, r, data, look, (px, 1.0), false, INK) {
            Err(NoBoxes::Head) => Some(Crowded::TreemapHead),
            Err(NoBoxes::Key) => Some(Crowded::TreemapKey),
            Ok(Boxes { cut, thin }) if cut > 0 || thin > 0 => Some(Crowded::Boxes { cut, thin }),
            _ => None,
        };
    }
    if !has_bars(data) {
        return None;
    }
    let Some((title_h, key_h)) = chart_head(r, data, look, px, 1.0) else { return Some(Crowded::Head) };
    let values = written_values(&data.bars, look, false);
    let bars = ChartBars::new(r, title_h + key_h, data, &values, look, (px, 1.0), INK);
    let labelled = data.labelled && !look.hide_labels;
    match look.orientation {
        Orientation::Horizontal => {
            let room = bars.across_room(labelled);
            (room.bar_h * BAR_SHARE < POINT || room.bar_area < POINT).then_some(Crowded::Thin)
        }
        Orientation::Vertical => {
            let room = bars.column_room(labelled);
            if room.plot_h <= 0.0 {
                Some(Crowded::Columns)
            } else {
                (room.plot_h < POINT || room.slot * BAR_SHARE < POINT).then_some(Crowded::Thin)
            }
        }
    }
}

/// A typographic point (1/72 inch) in the layout's units ([`PT_PER_MM`], 96 to the inch).
const POINT: f32 = (PT_PER_MM * 25.4 / 72.0) as f32;

/// The part of its row, or of its slot, that a bar is thick.
const BAR_SHARE: f32 = 0.7;

/// The room [`ChartBars::across`] lays its bars in: the labels' column, each bar's row and the
/// size its label and value are written at, the room for values at either side and the bars'.
pub(super) struct AcrossRoom {
    label_w: f32,
    bar_h: f32,
    size: f32,
    value_size: f32,
    room_lo: f32,
    bar_area: f32,
}

/// The room [`ChartBars::columns`] stands its columns in: each one's slot, the size and the line
/// of its value, the line of the labels, and the columns' top and height.
pub(super) struct ColumnRoom {
    slot: f32,
    value_px: f32,
    value_h: f32,
    label_h: f32,
    top: f32,
    plot_h: f32,
}

/// How far a bar's stretches reach below zero (its negative ones added up) and above it.
pub(super) fn reach(stretches: &[f64]) -> (f64, f64) {
    stretches.iter().fold((0.0, 0.0), |(lo, hi), v| if *v < 0.0 { (lo + v, hi) } else { (lo, hi + v) })
}

/// A stacked chart's key from `top`: a swatch in each value's colour and its name, in rows as
/// wide as the box, a name cut to fit one; the height it takes, 0 without a key, infinite in a
/// box narrower than a swatch. Without a canvas it only measures.
pub(super) fn chart_key(mut pm: Option<&mut Canvas>, r: Rect, top: f32, key: &[(String, Rgba)], px: f32, ppp: f32, dark: Rgba) -> f32 {
    if key.is_empty() {
        return 0.0;
    }
    let size = px * 0.9;
    let line_h = px * 1.4;
    let (sw, gap) = (size * 0.8, 2.0 * ppp);
    // A box narrower than a swatch has no room for the key at all.
    if r.width() < sw + gap {
        return f32::INFINITY;
    }
    let (mut x, mut y) = (r.x(), top);
    for (name, colour) in key {
        let t = fit_label(name, |t| sw + gap + text::measure(t, size / 1.33, false) > r.width());
        let w = sw + gap + text::measure(&t, size / 1.33, false);
        // A name that doesn't fit after the others starts a row of its own.
        if x > r.x() && x + w > r.right() {
            (x, y) = (r.x(), y + line_h);
        }
        if let Some(pm) = pm.as_deref_mut() {
            fill(pm, *colour, x, y + (line_h - sw) / 2.0, sw, sw);
            text::text_at(pm, &t, x + sw + gap, y + line_h / 2.0, size, dark, false, text::Align::Left, false);
        }
        x += w + 3.0 * gap;
    }
    y + line_h - top
}

/// `name`'s first 30 characters, cut from their end while `too_wide` says they don't fit.
pub(super) fn fit_label(name: &str, too_wide: impl Fn(&str) -> bool) -> String {
    let mut t: String = name.chars().take(30).collect();
    while !t.is_empty() && too_wide(&t) {
        t.pop();
    }
    t
}

/// What [`chart`] draws its bars from: its box, the height of its title (and key) over the bars,
/// the bars and their values written out (none without), each bar's own colour (none: the look's
/// bar colour), stacked each bar's stretches and the key that colours them, the least a bar
/// reaches and the value at the far end of the bars' room (the greatest a bar reaches, or a fixed
/// maximum in its place; 0 among them), its text size and pixels per point.
pub(super) struct ChartBars<'a> {
    pub(super) r: Rect,
    pub(super) title_h: f32,
    pub(super) vals: &'a [(f64, String)],
    pub(super) values: &'a [String],
    pub(super) colors: &'a [Option<Rgba>],
    pub(super) stretches: &'a [Vec<f64>],
    pub(super) key: &'a [(String, Rgba)],
    pub(super) min: f64,
    pub(super) max: f64,
    pub(super) px: f32,
    pub(super) ppp: f32,
    pub(super) dark: Rgba,
    pub(super) look: &'a ChartLook,
}

impl<'a> ChartBars<'a> {
    /// The bars of `data` in `r`, under a title and key `title_h` high, `values` written out, text
    /// `px` high at `ppp` pixels per point.
    fn new(
        r: Rect,
        title_h: f32,
        data: &'a rustgis_map::layout::ChartData,
        values: &'a [String],
        look: &'a ChartLook,
        (px, ppp): (f32, f32),
        dark: Rgba,
    ) -> Self {
        let (min, reach) = chart_span(data);
        // A fixed maximum is the far end of the bars' room, whatever they reach (#2487 part 4).
        let max = look.max.unwrap_or(reach);
        Self {
            r,
            title_h,
            vals: &data.bars,
            values,
            colors: &data.colors,
            stretches: &data.stretches,
            key: &data.key,
            min,
            max,
            px,
            ppp,
            dark,
            look,
        }
    }

    /// Bar `i` (of value `v`) as the stretches it is drawn in, each with the share of the span
    /// ([`ChartBars::share`]) where it starts from zero, its own share (negative running back) and
    /// its colour. A whole bar (none stacked, or no stretches) is one stretch, in its own colour or
    /// the look's; a stacked one a stretch per value of the key, those above zero on from it and
    /// those below back from it, one of 0 not drawn.
    pub(super) fn stretches(&self, i: usize, v: f64) -> Vec<(f32, f32, Rgba)> {
        let Some(s) = self.stretches.get(i).filter(|s| !s.is_empty()) else {
            return vec![(0.0, self.share(v.min(self.max)), self.colors.get(i).copied().flatten().unwrap_or(self.look.bar_color))];
        };
        let (mut lo, mut hi) = (0.0_f64, 0.0_f64);
        // Past a fixed maximum a stretch above zero is cut at it, and one wholly past it isn't
        // drawn; one running back from zero is drawn whole.
        s.iter()
            .zip(self.key)
            .filter(|(v, _)| **v != 0.0)
            .filter_map(|(v, (_, c))| {
                let end = if *v < 0.0 { &mut lo } else { &mut hi };
                let from = *end;
                *end += v;
                if *v < 0.0 {
                    return Some((self.share(from), self.share(*v), *c));
                }
                let len = (from + v).min(self.max) - from;
                (len > 0.0).then(|| (self.share(from), self.share(len), *c))
            })
            .collect()
    }

    /// What part `v` is of the span from the lowest value (or zero) to the highest (or zero). A span
    /// past a number's range (the largest number and its opposite) is taken by halves.
    pub(super) fn share(&self, v: f64) -> f32 {
        let span = self.max - self.min;
        (if span.is_finite() { v / span } else { (v / 2.0) / (self.max / 2.0 - self.min / 2.0) }) as f32
    }

    /// The widest of the values written at `size` pixels past the bars running one way:
    /// positive ones, or negative ones (`negative`); 0 without values.
    pub(super) fn widest(&self, size: f32, negative: bool) -> f32 {
        self.vals
            .iter()
            .zip(self.values)
            .filter(|((v, _), _)| (*v < 0.0) == negative)
            .map(|(_, t)| text::measure(t, size / 1.33, false))
            .fold(0.0, f32::max)
    }

    pub(super) fn across_room(&self, labelled: bool) -> AcrossRoom {
        let (r, ppp, px) = (self.r, self.ppp, self.px);
        let label_w = if labelled { r.width() * 0.32 } else { 0.0 };
        let bh = ((r.height() - self.title_h) / self.vals.len() as f32).min(18.0 * ppp);
        let size = px.min(bh * 0.9);
        let gap = 2.0 * ppp;
        let room = |negative: bool, size: f32| {
            let w = self.widest(size, negative);
            if w > 0.0 { w + gap } else { 0.0 }
        };
        // Values take at most half the width beside the labels, written smaller past that.
        let beside = r.width() - label_w - 4.0;
        let mut value_size = size;
        let (mut room_lo, mut room_hi) = (room(true, size), room(false, size));
        if room_lo + room_hi > beside * 0.5 {
            // Only the text grows smaller: the gaps beside it stay as they are.
            let gaps = [room_lo, room_hi].iter().filter(|w| **w > 0.0).count() as f32 * gap;
            let text = room_lo + room_hi - gaps;
            value_size = (size * (beside * 0.5 - gaps) / text).max(0.0);
            (room_lo, room_hi) = (room(true, value_size), room(false, value_size));
        }
        let bar_area = beside - room_lo - room_hi;
        AcrossRoom { label_w, bar_h: bh, size, value_size, room_lo, bar_area }
    }

    /// Bars running across, labels in a column at their left, each value past its bar's end with
    /// room kept for it at the side its bar runs to.
    pub(super) fn across(&self, pm: &mut Canvas, labelled: bool) {
        let (r, ppp) = (self.r, self.ppp);
        let AcrossRoom { label_w, bar_h: bh, size, value_size, room_lo, bar_area } = self.across_room(labelled);
        let gap = 2.0 * ppp;
        // Where the bars start: the left of the bar area when none is negative.
        let zero = r.x() + label_w + room_lo + bar_area * self.share(-self.min);
        let right = self.look.label_align == TextAlign::Right;
        // Laid out the usual way, then placed as its mirror image when mirrored: a box from `x`,
        // `w` wide, and a text written from `x`, the text itself reading as ever.
        let edges = r.x() + r.right();
        let place = |x: f32, w: f32| if self.look.mirror { edges - x - w } else { x };
        let write = |x: f32, align: text::Align| if self.look.mirror { (edges - x, mirrored(align)) } else { (x, align) };
        for (i, (v, name)) in self.vals.iter().enumerate() {
            let y = r.y() + self.title_h + bh * i as f32;
            // Each stretch at least a pixel wide, running back from its start below zero; where the
            // bar ends at its left and at its right.
            let (mut left, mut right_end) = (zero, zero);
            let mut drawn = Vec::new();
            for (start, share, colour) in self.stretches(i, *v) {
                let w = (bar_area * share.abs()).max(1.0);
                let x = zero + bar_area * start - if share < 0.0 { w } else { 0.0 };
                drawn.push((place(x, w), w, colour));
                (left, right_end) = (left.min(x), right_end.max(x + w));
            }
            self.bar(pm, &drawn, (y + bh * (1.0 - BAR_SHARE) / 2.0, bh * BAR_SHARE), true);
            if labelled {
                let t = fit_label(name, |t| text::measure(t, 7.5, false) * ppp > label_w - 4.0 * ppp);
                // At the column's right, the label ends where the bars' side begins.
                let (lx, align) = if right { (r.x() + label_w - 2.0 * ppp, text::Align::Right) } else { (r.x(), text::Align::Left) };
                let (lx, align) = write(lx, align);
                text::text_at(pm, &t, lx, y + bh / 2.0, size, self.dark, false, align, false);
            }
            if let Some(t) = self.values.get(i) {
                let (vx, align) = if *v < 0.0 { (left - gap, text::Align::Right) } else { (right_end + gap, text::Align::Left) };
                let (vx, align) = write(vx, align);
                text::text_at(pm, t, vx, y + bh / 2.0, value_size, self.dark, false, align, false);
            }
        }
        if self.min < 0.0
            && let Some(line) =
                Rect::from_xywh(place(zero - 0.375 * ppp, 0.75 * ppp), r.y() + self.title_h, 0.75 * ppp, bh * self.vals.len() as f32)
        {
            pm.fill_rect(line, &paint(self.dark, 1.0), Transform::identity(), None);
        }
    }

    pub(super) fn column_room(&self, labelled: bool) -> ColumnRoom {
        let (r, px) = (self.r, self.px);
        let slot = r.width() / self.vals.len() as f32;
        let widest = self.widest(px, false).max(self.widest(px, true));
        let value_px = if widest > slot * 0.95 { px * slot * 0.95 / widest } else { px };
        let value_h = value_px * 1.4;
        let room_hi = if self.max > 0.0 && !self.values.is_empty() { value_h } else { 0.0 };
        let room_lo = if self.min < 0.0 && !self.values.is_empty() { value_h } else { 0.0 };
        let label_h = if labelled { px * 1.4 } else { 0.0 };
        let top = r.y() + self.title_h + room_hi;
        let plot_h = r.bottom() - label_h - room_lo - top;
        ColumnRoom { slot, value_px, value_h, label_h, top, plot_h }
    }

    /// Columns standing on a zero line, each label centred under its column and cut to its width,
    /// each value over a column (under one going down), made smaller to fit a narrow column.
    pub(super) fn columns(&self, pm: &mut Canvas, labelled: bool) {
        let (r, ppp, px) = (self.r, self.ppp, self.px);
        let ColumnRoom { slot, value_px, value_h, label_h, top, plot_h } = self.column_room(labelled);
        if plot_h <= 0.0 {
            placeholder(pm, r, "Chart", ppp as f64);
            return;
        }
        // Where the columns stand: the bottom of the plot when none is negative.
        let zero = top + plot_h * self.share(self.max);
        // Laid out the usual way under its title, then placed upside down there when mirrored: a box
        // from `y`, `h` high, and a text centred on `y`, the text itself reading as ever.
        let edges = r.y() + self.title_h + r.bottom();
        let place = |y: f32, h: f32| if self.look.mirror { edges - y - h } else { y };
        let write = |y: f32| if self.look.mirror { edges - y } else { y };
        for (i, (v, name)) in self.vals.iter().enumerate() {
            let cx = r.x() + slot * (i as f32 + 0.5);
            // Each stretch at least a pixel high, standing up from its start above zero and hanging
            // down below it; where the column ends at its top and at its bottom.
            let (mut top_end, mut bottom) = (zero, zero);
            let mut drawn = Vec::new();
            for (start, share, colour) in self.stretches(i, *v) {
                let h = (plot_h * share.abs()).max(1.0);
                let y = zero - plot_h * start - if share < 0.0 { 0.0 } else { h };
                drawn.push((place(y, h), h, colour));
                (top_end, bottom) = (top_end.min(y), bottom.max(y + h));
            }
            self.bar(pm, &drawn, (cx - slot * BAR_SHARE / 2.0, slot * BAR_SHARE), false);
            if let Some(t) = self.values.get(i) {
                let vy = if *v < 0.0 { bottom + value_h / 2.0 } else { top_end - value_h / 2.0 };
                text::text_at(pm, t, cx, write(vy), value_px, self.dark, false, text::Align::Center, false);
            }
            if labelled {
                let t = fit_label(name, |t| text::measure(t, px / 1.33, false) > slot - 2.0 * ppp);
                text::text_at(pm, &t, cx, write(r.bottom() - label_h / 2.0), px, self.dark, false, text::Align::Center, false);
            }
        }
        if self.min < 0.0
            && let Some(line) = Rect::from_xywh(r.x(), place(zero - 0.375 * ppp, 0.75 * ppp), r.width(), 0.75 * ppp)
        {
            pm.fill_rect(line, &paint(self.dark, 1.0), Transform::identity(), None);
        }
    }
}

/// The mark at a range's end (#5314) centred on `(x, y)`: a circle at its first, a diamond reaching
/// `reach` each way at its second (`end` 0 or 1), so the ends are told apart without their colours.
fn end_mark(pm: &mut Canvas, end: usize, (x, y): (f32, f32), reach: f32, colour: Rgba) {
    let path = if end == 0 {
        PathBuilder::from_circle(x, y, reach / MARK_REACH)
    } else {
        let mut diamond = PathBuilder::new();
        diamond.move_to(x, y - reach);
        diamond.line_to(x + reach, y);
        diamond.line_to(x, y + reach);
        diamond.line_to(x - reach, y);
        diamond.close();
        diamond.finish()
    };
    if let Some(path) = path {
        pm.fill_path(&path, &paint(colour, 1.0), FillRule::Winding, Transform::identity(), None);
    }
}

/// How far a range's diamond reaches for a circle's radius of 1, so the two look the same size.
const MARK_REACH: f32 = 1.25;

/// A range's key from `top` (#5314): each end's mark in its colour and its name, the second on a line
/// of its own where the two don't fit side by side, a name wider than the chart cut to it with "…".
/// Returns the height it takes (0 without names, infinite in a chart narrower than a mark) and how
/// many names it cuts. Without a canvas it only measures.
pub(super) fn range_key(
    mut pm: Option<&mut Canvas>,
    r: Rect,
    top: f32,
    names: &[String; 2],
    colours: &[Rgba; 2],
    (px, ppp): (f32, f32),
    dark: Rgba,
) -> (f32, usize) {
    if names.iter().all(String::is_empty) {
        return (0.0, 0);
    }
    let (size, line_h) = (px * 0.9, px * 1.4);
    let (mark, gap) = (size * 0.8, 2.0 * ppp);
    let room = r.width() - mark - gap;
    if room <= 0.0 {
        return (f32::INFINITY, 0);
    }
    let (mut x, mut y, mut cut) = (r.x(), top, 0);
    for (end, (name, colour)) in names.iter().zip(colours).enumerate() {
        let fitted = super::picture::fitted_name(name, room, size / 1.33);
        cut += usize::from(fitted != *name);
        let w = mark + gap + text::measure(&fitted, size / 1.33, false);
        if x > r.x() && x + w > r.right() {
            (x, y) = (r.x(), y + line_h);
        }
        if let Some(pm) = pm.as_deref_mut() {
            end_mark(pm, end, (x + mark / 2.0, y + line_h / 2.0), mark / 2.0, *colour);
            text::text_at(pm, &fitted, x + mark + gap, y + line_h / 2.0, size, dark, false, text::Align::Left, false);
        }
        x += w + 3.0 * gap;
    }
    (y + line_h - top, cut)
}

/// How a range (#5314) lays out its rows under its title and key: a row per bar running across, its
/// label in a column at its left as bars have theirs, or a column per bar standing up, its label
/// under it; a line from its value to its second one ([`rustgis_map::layout::ChartData::ends`]) on
/// the scale [`rustgis_map::layout::range_axis`] gives, a circle at the first end and a diamond at
/// the second. With values, each row's smaller value is written before its end (left of it, or
/// under it in a column) and its larger past its end, with room kept at either side for the widest,
/// written smaller when a row's take over half the width beside the labels, or a column's its width.
pub(super) struct RangeRows {
    columns: bool,
    /// The labels' column at the left of rows, or their line under columns; 0 without labels.
    label_room: f32,
    /// The room each row or column takes beside the next.
    row_h: f32,
    size: f32,
    value_size: f32,
    /// Where the scale starts along the page and how far it runs: right in rows, up in columns.
    plot_x: f32,
    pub(super) plot_w: f32,
    /// How far a mark reaches either side of its value.
    reach: f32,
    axis: (f64, f64),
    top: f32,
    r: Rect,
    ppp: f32,
    /// Each row's smaller and larger value written out, empty without values.
    written: Vec<(String, String)>,
}

impl RangeRows {
    /// The rows of `data` in `r` under a title and key `head` high, text `px` high at `ppp` pixels
    /// per point, values with a decimal comma when `comma`. None without a row with both its values,
    /// whose placeholder it draws.
    pub(super) fn new(
        r: Rect,
        head: f32,
        data: &rustgis_map::layout::ChartData,
        look: &ChartLook,
        (px, ppp): (f32, f32),
        comma: bool,
    ) -> Option<Self> {
        if data.bars.is_empty() || data.ends.len() != data.bars.len() {
            return None;
        }
        let (lo, hi) = data.range_span();
        let axis = rustgis_map::layout::range_axis(lo, hi, look.min, look.max)?;
        let text = |v: f64| decimal(rustgis_map::layout::chart_value_text(v, look.decimals), comma);
        let written: Vec<(String, String)> = if look.values {
            data.bars.iter().zip(&data.ends).map(|((a, _), b)| (text(a.min(*b)), text(a.max(*b)))).collect()
        } else {
            Vec::new()
        };
        let widest = |size: f32, high: bool| {
            written.iter().map(|(l, h)| text::measure(if high { h } else { l }, size / 1.33, false)).fold(0.0, f32::max)
        };
        let labelled = data.labelled && !look.hide_labels;
        let (gap, count, top) = (2.0 * ppp, data.bars.len() as f32, r.y() + head);
        let columns = look.orientation == Orientation::Vertical;
        if columns {
            let row_h = r.width() / count;
            let reach = (row_h * 0.3).min(px * 0.4) * MARK_REACH;
            let wide = widest(px, false).max(widest(px, true));
            let value_size = if wide > row_h * 0.95 { px * row_h * 0.95 / wide } else { px };
            let value_h = if look.values { value_size * 1.4 } else { 0.0 };
            let label_room = if labelled { px * 1.4 } else { 0.0 };
            let plot_x = r.bottom() - label_room - value_h - reach;
            let plot_w = plot_x - reach - value_h - top;
            return Some(RangeRows { columns, label_room, row_h, size: px, value_size, plot_x, plot_w, reach, axis, top, r, ppp, written });
        }
        let label_room = if labelled { r.width() * 0.32 } else { 0.0 };
        let row_h = ((r.height() - head) / count).min(18.0 * ppp);
        let size = px.min(row_h * 0.9);
        let reach = (row_h * 0.3).min(px * 0.4) * MARK_REACH;
        let room = |size: f32, high: bool| match widest(size, high) {
            w if w > 0.0 => w + gap,
            _ => 0.0,
        };
        // Values take at most half the width beside the labels, written smaller past that.
        let beside = r.width() - label_room - 4.0 * ppp;
        let (mut room_lo, mut room_hi) = (room(size, false), room(size, true));
        let mut value_size = size;
        if room_lo + room_hi > beside * 0.5 {
            value_size = (size * (beside * 0.5 - 2.0 * gap) / (room_lo + room_hi - 2.0 * gap)).max(0.0);
            (room_lo, room_hi) = (room(value_size, false), room(value_size, true));
        }
        let plot_x = r.x() + label_room + room_lo + reach;
        let plot_w = beside - room_lo - room_hi - 2.0 * reach;
        Some(RangeRows { columns, label_room, row_h, size, value_size, plot_x, plot_w, reach, axis, top, r, ppp, written })
    }

    /// Whether its rows have room to be drawn: else it draws its placeholder.
    pub(super) fn has_room(&self) -> bool {
        self.plot_w > 0.0 && self.row_h > 0.0
    }

    /// Where `v` is along the page, across it in rows and up it in columns: a value past an end of
    /// the scale at that end.
    pub(super) fn at(&self, v: f64) -> f32 {
        let (lo, hi) = self.axis;
        let v = v.clamp(lo, hi.max(lo));
        // Taken whole, so a span of the smallest numbers isn't halved to nothing; by halves only
        // when it is past a number's range, so it is measured all the same.
        let span = hi - lo;
        let share = if hi > lo && span.is_finite() {
            (v - lo) / span
        } else if hi > lo {
            (v / 2.0 - lo / 2.0) / (hi / 2.0 - lo / 2.0)
        } else {
            0.5
        };
        let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.5 };
        self.plot_x + self.plot_w * share as f32 * if self.columns { -1.0 } else { 1.0 }
    }

    /// Draws each row: its line, its ends, its label and with values its values.
    fn draw(&self, pm: &mut Canvas, data: &rustgis_map::layout::ChartData, look: &ChartLook, dark: Rgba) {
        let (ppp, r) = (self.ppp, self.r);
        let out = self.reach + 2.0 * ppp;
        let thick = (self.row_h.min(18.0 * ppp) * 0.12).max(0.5 * ppp).min(self.reach / MARK_REACH);
        for (i, ((a, name), b)) in data.bars.iter().zip(&data.ends).enumerate() {
            let along = [self.at(*a), self.at(*b)];
            let (from, to) = (along[0].min(along[1]), along[0].max(along[1]));
            // Its middle across the run: down the page in rows, along it in columns.
            let mid = if self.columns { r.x() } else { self.top } + self.row_h * (i as f32 + 0.5);
            if self.columns {
                fill(pm, look.bar_color, mid - thick / 2.0, from, thick, to - from);
            } else {
                fill(pm, look.bar_color, from, mid - thick / 2.0, to - from, thick);
            }
            for (end, (at, colour)) in along.into_iter().zip(look.end_colors).enumerate() {
                end_mark(pm, end, if self.columns { (mid, at) } else { (at, mid) }, self.reach, colour);
            }
            if self.label_room > 0.0 && self.columns {
                let t = fit_label(name, |t| text::measure(t, self.size / 1.33, false) > self.row_h - 2.0 * ppp);
                text::text_at(pm, &t, mid, r.bottom() - self.label_room / 2.0, self.size, dark, false, text::Align::Center, false);
            } else if self.label_room > 0.0 {
                let t = fit_label(name, |t| text::measure(t, 7.5, false) * ppp > self.label_room - 4.0 * ppp);
                let (lx, align) = if look.label_align == TextAlign::Right {
                    (r.x() + self.label_room - 2.0 * ppp, text::Align::Right)
                } else {
                    (r.x(), text::Align::Left)
                };
                text::text_at(pm, &t, lx, mid, self.size, dark, false, align, false);
            }
            let Some((low, high)) = self.written.get(i) else { continue };
            // Equal values are written once, past their mark.
            let low = (a != b).then_some(low);
            if self.columns {
                let half = self.reach + self.value_size * 0.7;
                text::text_at(pm, high, mid, from - half, self.value_size, dark, false, text::Align::Center, false);
                if let Some(low) = low {
                    text::text_at(pm, low, mid, to + half, self.value_size, dark, false, text::Align::Center, false);
                }
            } else {
                text::text_at(pm, high, to + out, mid, self.value_size, dark, false, text::Align::Left, false);
                if let Some(low) = low {
                    text::text_at(pm, low, from - out, mid, self.value_size, dark, false, text::Align::Right, false);
                }
            }
        }
    }
}

/// A text's alignment in a chart's mirror image: from the right where it was from the left.
pub(super) fn mirrored(align: text::Align) -> text::Align {
    match align {
        text::Align::Left => text::Align::Right,
        text::Align::Right => text::Align::Left,
        other => other,
    }
}

impl ChartBars<'_> {
    /// A bar, filled stretch by stretch, with the look's outline round it (#2487 part 4b). Each
    /// stretch is its start and length along the bar and its colour; `cross` is where the bar
    /// starts across its run and how thick it is, and `across` says it runs across (else down).
    /// The line runs just inside the bar's edge, so it takes no room the bars leave to their
    /// values, labels and title, and is laid once between two stretches, centred where they meet,
    /// so a see-through one reads the same everywhere. So that every stretch keeps its colour, the
    /// edge's line narrows to a third of the bar's thickness, across each end to a third of the
    /// stretch there too, and each line between two stretches to a third of either, kept within
    /// the edge's line.
    pub(super) fn bar(&self, pm: &mut Canvas, stretches: &[(f32, f32, Rgba)], cross: (f32, f32), across: bool) {
        // A box from where it starts and how long it is along the run, and across it.
        let rect = |along: f32, run: f32, across_at: f32, thick: f32| {
            if across { (along, across_at, run, thick) } else { (across_at, along, thick, run) }
        };
        for (at, len, colour) in stretches {
            let (x, y, w, h) = rect(*at, *len, cross.0, cross.1);
            fill(pm, *colour, x, y, w, h);
        }
        let Some(o) = self.look.bar_outline else { return };
        let mut order: Vec<_> = stretches.iter().map(|(at, len, _)| (*at, *len)).collect();
        order.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (Some(first), Some(last)) = (order.first(), order.last()) else { return };
        let (lo, hi) = (first.0, last.0 + last.1);
        let line = (o.width as f32 * self.ppp).min(cross.1 / 3.0);
        if line <= 0.0 {
            return;
        }
        // Across the ends, narrowed only there by the stretch it would cover.
        let (start, end) = (line.min(first.1 / 3.0), line.min(last.1 / 3.0));
        // The whole line, round the bar and between its stretches, is one shape filled once: boxes
        // filled each on its own would cover a pixel they share in part twice over, leaving a
        // lighter seam where they meet and a darker spot where they overlap. Boxes, not a stroke:
        // a stroke thinner than a pixel is drawn a pixel wide, past the bar's end.
        let mut shape = PathBuilder::new();
        let mut boxed = |(x, y, w, h): (f32, f32, f32, f32)| {
            if let Some(b) = Rect::from_xywh(x, y, w, h) {
                shape.push_rect(b);
            }
        };
        boxed(rect(lo, hi - lo, cross.0, line));
        boxed(rect(lo, hi - lo, cross.0 + cross.1 - line, line));
        boxed(rect(lo, start, cross.0 + line, cross.1 - 2.0 * line));
        boxed(rect(hi - end, end, cross.0 + line, cross.1 - 2.0 * line));
        // Between two stretches, inside the edge's line, and kept there along the bar too: a
        // stretch drawn a pixel long though its share is shorter has the next start inside it,
        // near the bar's end.
        for pair in order.windows(2) {
            let &[(_, a), (at, b)] = pair else { continue };
            let d = line.min(a / 3.0).min(b / 3.0);
            let (from, to) = ((at - d / 2.0).max(lo + start), (at + d / 2.0).min(hi - end));
            boxed(rect(from, to - from, cross.0 + line, cross.1 - 2.0 * line));
        }
        if let Some(shape) = shape.finish() {
            pm.fill_path(&shape, &paint(o.color, 1.0), FillRule::Winding, Transform::identity(), None);
        }
    }
}
