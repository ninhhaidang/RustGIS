//! What a page's texts lose: cut lines, boxes off the page, and the notices that say so.

use super::*;
use rustgis_map::layout::{Element, LineDir, LineHead};

/// Visible text elements (and legend and colorbar titles) whose ink crosses the page boundary,
/// or whose lines the text renderer omits at its box's vertical limit or its 200-line limit.
/// Text is not clipped horizontally to its element: a line wider than its box alone is not a
/// loss. Dynamic text uses this page and its first frame, rotated text is checked after its
/// turn, and a wrapped text (a colorbar's title too) by the lines it is broken into.
pub fn clipped_text(layout: &Layout, maps: &[Map], dpi: f64, info: &PageInfo) -> Vec<(u32, String)> {
    text_losses(layout, maps, dpi, info).into_iter().map(|l| (l.id, l.name)).collect()
}

/// A text element (or a legend's title) [`clipped_text`] finds cut off, with the lines of it
/// left out of the page (#2346).
#[derive(Clone, PartialEq)]
pub struct TextLoss {
    pub id: u32,
    pub name: String,
    /// Its lines with ink that aren't drawn: below its box, or past the 200 a text draws. 0 when
    /// only its ink crosses the page's edge.
    pub left_out: usize,
    pub flow: Option<polygon_flow::Overflow>,
    /// It has more lines left out than `left_out` counts: a wrapped text is broken only up to
    /// the line past the 200 drawn ([`wrapped`]).
    pub at_least: bool,
    /// Some of them are left out below its box, among the first 200: a taller box or a smaller
    /// text draws them. For a scale bar, its box is too small for its labels and bar
    /// ([`BarLayout::cramped`]): its bar drawn below it, or its end label past its side or over
    /// its first label. For a colorbar, also set, with no line counted, when its labels would
    /// spill out of its box, or an end is left out for touching the other, or any of a raster's
    /// stops for touching another label ([`colorbar_plan`]). For a profile, also set, with no line counted, when its title is shortened or left out between
    /// its section's names ([`profile_title_cut`]). For a bivariate key, also set, with no line
    /// counted, when its titles or shares don't fit ([`bivariate_cut`]).
    pub below_box: bool,
    /// Some of them come past the 200 lines a text draws, whatever its box: only splitting the
    /// text draws them.
    pub past_limit: bool,
    /// Some of its ink crosses the page's edge: a text's drawn lines, or a scale bar's labels.
    pub off_page: bool,
    /// A scale bar's unit label shortened with an ellipsis to fit its room, or left out with no
    /// room for even its first character; `None` for a text, or a unit label drawn whole.
    pub unit_label: Option<UnitLabelCut>,
}

// Keep the measured diagnostics of rectangular text and legend titles stable.
// Only polygon overflow adds a word count to the existing line counts.
impl std::fmt::Debug for TextLoss {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let Self { id, name, left_out, flow, at_least, below_box, past_limit, off_page, unit_label } = self;
        let mut loss = f.debug_struct("TextLoss");
        loss.field("id", id).field("name", name).field("left_out", left_out);
        if let Some(flow) = flow {
            loss.field("flow", flow);
        }
        loss.field("at_least", at_least)
            .field("below_box", below_box)
            .field("past_limit", past_limit)
            .field("off_page", off_page)
            .field("unit_label", unit_label)
            .finish()
    }
}

/// How a scale bar's unit label is cut to fit its room ([`TextLoss::unit_label`]).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitLabelCut {
    /// Shortened with an ellipsis.
    Shortened,
    /// Left out: not even its first character fits.
    LeftOut,
}

/// [`clipped_text`], with how many of each text's lines are left out of its box ([`TextLoss`]):
/// what the layout view, an export and the commands say, so they never tell it apart.
pub fn text_losses(layout: &Layout, maps: &[Map], dpi: f64, info: &PageInfo) -> Vec<TextLoss> {
    losses(layout, maps, dpi, info, None)
}

/// [`text_losses`] for the element `id` alone, measuring no other: `None` when it isn't cut off.
pub fn text_loss(layout: &Layout, maps: &[Map], dpi: f64, info: &PageInfo, id: u32) -> Option<TextLoss> {
    losses(layout, maps, dpi, info, Some(&[id])).pop()
}

/// [`text_loss`] for each of the elements `ids`, in the layout's order, from one placement of the
/// anchored boxes (#3925): asked one by one, each would place the whole layout again.
pub fn text_losses_of(layout: &Layout, maps: &[Map], dpi: f64, info: &PageInfo, ids: &[u32]) -> Vec<TextLoss> {
    losses(layout, maps, dpi, info, Some(ids))
}

/// Whether ink bounded by `[left, top, right, bottom]` pixels, in element `e` drawn upright in `r`
/// and turned with it about the box's centre, crosses the edge of a page of `w` × `h` pixels.
fn ink_off_page(e: &Element, r: Rect, [left, top, right, bottom]: [f32; 4], (w, h): (f32, f32)) -> bool {
    let turn = Transform::from_rotate_at(e.rotation() as f32, r.x() + r.width() / 2.0, r.y() + r.height() / 2.0);
    let mut corners = [(left, top), (right, top), (left, bottom), (right, bottom)].map(|(x, y)| tiny_skia::Point::from_xy(x, y));
    turn.map_points(&mut corners);
    corners.iter().any(|p| p.x < 0.0 || p.y < 0.0 || p.x > w || p.y > h)
}

/// Whether a scale bar `e` drawn in `r` puts a label's ink past the page's `size` in pixels, and
/// whether its box is too small for its labels and bar ([`BarLayout::cramped`]), its labels placed
/// by [`bar_layout`] as the drawing places them: their line's middle at `label_y`, each centred on
/// its advance in the bar's face as the drawing writes it, and its unit label where it is drawn;
/// and whether that unit label is shortened or left out to fit ([`BarLayout::unit_cut`]). `None`
/// when it draws no bar.
pub(super) fn bar_labels_cut(
    layout: &Layout,
    maps: &[Map],
    e: &rustgis_map::layout::Element,
    r: Rect,
    ppp: f32,
    size: (f32, f32),
) -> Option<(bool, bool, Option<UnitLabelCut>)> {
    let ElementKind::ScaleBar { frame, .. } = &e.kind else { return None };
    let ElementKind::MapFrame { map, center, scale, bearing, pitch, .. } = &layout.element(*frame)?.kind else { return None };
    let m = maps.get(map_index(maps, map)?)?;
    let ground = m.ground_res_at(&frame_camera(m, *center, *scale, *bearing, *pitch));
    let options = BarOptions::of(&e.kind)?;
    let bar = bar_layout(r, ground, &options, f64::from(ppp), layout.decimal_comma)?;
    let face = options.face;
    let (w, h) = size;
    // Its labels, centred on their divisions, and its unit label where it is drawn.
    let unit = bar.unit.as_ref().map(|u| (u.x, u.y, u.text.as_str(), matches!(u.align, text::Align::Center)));
    let drawn = bar.labels.iter().map(|(x, s)| (*x, bar.label_y, s.as_str(), true)).chain(unit);
    let off_page = drawn.into_iter().any(|(x, y, s, centred)| {
        let pen = if centred { x - text::measure_in(s, bar.px / 1.33, face) / 2.0 } else { x };
        text::styled_bounds(s, bar.px, face, 0.0)
            .is_some_and(|ink| ink_off_page(e, r, [pen + ink.left(), y + ink.top(), pen + ink.right(), y + ink.bottom()], (w, h)))
    });
    Some((off_page, bar.cramped, bar.unit_cut))
}

/// The texts cut off, of the whole page or of the element `only`. A text's lines are the ones the
/// page draws ([`drawn_lines`]), placed as [`text_block`] places them: its block shifted down its
/// box by its alignment and stepped by its spaced pitch. A block taller than its box starts at its
/// top whatever its alignment, so the same trailing lines are left out and counted as for a text
/// at the top.
pub(super) fn losses(layout: &Layout, maps: &[Map], dpi: f64, info: &PageInfo, only: Option<&[u32]>) -> Vec<TextLoss> {
    // Measured where the page draws each element: an anchored one is where its frame shows its
    // place (#3925), and not drawn where it doesn't.
    let placed = super::with_anchors(layout, maps);
    let layout = placed.as_ref().unwrap_or(layout);
    let (w, h, k) = page_geometry(layout, dpi);
    let ppp = (k / PT_PER_MM) as f32;
    let first = layout.first_frame().and_then(|id| layout.element(id)).and_then(|e| {
        let ElementKind::MapFrame { map, center, scale, bearing, pitch, .. } = &e.kind else { return None };
        let m = maps.get(map_index(maps, map)?)?;
        Some((m, frame_camera(m, *center, *scale, *bearing, *pitch)))
    });
    layout
        .elements
        .iter()
        .filter(|e| e.visible && only.is_none_or(|ids| ids.contains(&e.id)))
        .filter_map(|e| {
            // At least a pixel each way, as the page draws it.
            let r = Rect::from_xywh((e.x * k) as f32, (e.y * k) as f32, ((e.w * k) as f32).max(1.0), ((e.h * k) as f32).max(1.0))?;
            // A scale bar's labels where it draws them, at their size (#2581); a bar drawn without
            // ink draws none, as a text without ink.
            if let ElementKind::ScaleBar { color, .. } = &e.kind {
                if color.a() == 0 {
                    return None;
                }
                let (off_page, cramped, unit_label) = bar_labels_cut(layout, maps, e, r, ppp, (w as f32, h as f32))?;
                return (off_page || cramped || unit_label.is_some()).then(|| TextLoss {
                    flow: None,
                    id: e.id,
                    name: e.name.clone(),
                    left_out: 0,
                    at_least: false,
                    below_box: cramped,
                    past_limit: false,
                    off_page,
                    unit_label,
                });
            }
            // A horizontal profile's title shortened, or left out, between its section's names
            // (#3316).
            if let ElementKind::Profile(p) = &e.kind {
                return profile_title_cut(layout, maps, p, r, ppp).then(|| TextLoss {
                    flow: None,
                    id: e.id,
                    name: e.name.clone(),
                    left_out: 0,
                    at_least: false,
                    below_box: true,
                    past_limit: false,
                    off_page: false,
                    unit_label: None,
                });
            }
            // A bivariate key's titles or shares without the room to be drawn whole (#5197).
            if let ElementKind::Bivariate(key) = &e.kind {
                return bivariate_cut(layout, maps, key, r, ppp).then(|| TextLoss {
                    flow: None,
                    id: e.id,
                    name: e.name.clone(),
                    left_out: 0,
                    at_least: false,
                    below_box: true,
                    past_limit: false,
                    off_page: false,
                    unit_label: None,
                });
            }
            // A colorbar's labels left out for want of height, said with its title (#2638).
            let mut labels_cut = false;
            // How tall a legend's first title row is, in pixels.
            let mut title_row = 0.0;
            // The lines a justified text spreads to its box's right edge (#5198), by index.
            let mut spread = Vec::new();
            // The looks a marked text's lines are drawn in (#5198), by index; none for the rest.
            let mut looks = Vec::new();
            // Those of what its wrap left off past the most lines drawn.
            let mut rest = Vec::new();
            // A text's outline is centred on its letters' edge, so half its width lies outside
            // their ink (#3459), and can run off the page where the letters don't.
            let stroke = match &e.kind {
                ElementKind::Text { outline: Some(o), .. } if o.color.a() > 0 => o.in_range().width as f32 * 1.33 * ppp / 2.0,
                _ => 0.0,
            };
            // Whether a part of a marked text in a colour of its own (none, the text's) has ink.
            let shows = |own: Option<Rgba>| match &e.kind {
                ElementKind::Text { color, fill, outline, markup: true, .. } => {
                    rustgis_map::layout::text_shows(own.unwrap_or(*color), *fill, *outline)
                }
                _ => true,
            };
            // `fits`: how many of its lines the element draws, when it decides that itself.
            let (s, size, face, align, spacing, title, broken, fits, block) = match &e.kind {
                ElementKind::Text {
                    text: t,
                    size,
                    color,
                    bold,
                    italic,
                    align,
                    justify,
                    letter_spacing,
                    font,
                    font_name,
                    wrap,
                    valign,
                    line_spacing,
                    case,
                    outline,
                    fill,
                    markup,
                    literal,
                    flow_polygon,
                    ..
                } if rustgis_map::layout::text_shows(*color, *fill, *outline) || *markup && marked_shows(t, *fill) => {
                    let style = text_style(*bold, *italic, *font, font_name.as_deref(), *align, *letter_spacing)
                        .with_block(*valign, *line_spacing)
                        .justified(*justify);
                    // Its lines as they are drawn: in its case, a wrapped text's broken to its box.
                    let s;
                    let filled = |t: &str| if *literal { t.to_string() } else { expand(t, layout, info, first) };
                    let drawn = drawn_text(t, *markup, filled, *case, *wrap && flow_polygon.is_none(), e.w, *size, style);
                    if flow_polygon.is_some() {
                        let plan = polygon_flow::compose(drawn, e, *size, style);
                        let off_page = plan.pieces.iter().any(|p| {
                            let (x, y, width, _) = p.rect;
                            let mm = |v: f64| (v * k) as f32;
                            let Some((line, spread)) = p.drawn.words().lines().next() else { return false };
                            let px = size.clamp(2., 400.) as f32 * 1.33 * ppp;
                            let space = style.spacing * 1.33 * ppp;
                            let parts = spread.then(|| spread_line(line, mm(width), px, style.face, space)).flatten();
                            let middle = 0.6 * px * line.scale();
                            let ink = match parts {
                                Some(parts) => spread_bounds(&parts, px, style.face, space, shows),
                                None => line.bounds_of(px, style.face, space, shows),
                            };
                            let (x, y) = (r.x() + mm(x), r.y() + mm(y) + middle);
                            ink.is_some_and(|i| {
                                ink_off_page(
                                    e,
                                    r,
                                    [x + i.left() - stroke, y + i.top() - stroke, x + i.right() + stroke, y + i.bottom() + stroke],
                                    (w as f32, h as f32),
                                )
                            })
                        });
                        return (off_page || plan.overflow.is_some()).then(|| TextLoss {
                            id: e.id,
                            name: e.name.clone(),
                            flow: plan.overflow,
                            off_page,
                            left_out: 0,
                            at_least: false,
                            below_box: plan.overflow.is_some(),
                            past_limit: plan.overflow.is_some_and(|o| o.limited),
                            unit_label: None,
                        });
                    }
                    DrawnText { s, spread, looks, rest, .. } = drawn;
                    (
                        s,
                        *size as f32,
                        style.face,
                        style.align,
                        *letter_spacing as f32,
                        false,
                        *wrap,
                        None,
                        (style.valign, style.line_spacing),
                    )
                }
                // Its title at the size it is drawn at, its legend's text size (#2581), in the
                // lines it is wrapped to and draws in its box's height (#3129).
                ElementKind::Legend { title, subtitle, frame, text_size, color, font, font_name, styles, .. } => {
                    // A title without ink loses no line, as a text without ink. The legend is then
                    // looked at only for a subtitle that has ink, which is the legend's own.
                    let clear = |c: Option<Rgba>| c.is_some_and(|c| c.a() == 0);
                    let titled = !clear(styles.title.color.or(*color));
                    if !titled && (subtitle.is_empty() || clear(*color)) {
                        return None;
                    }
                    let ElementKind::MapFrame { map, .. } = &layout.element(*frame)?.kind else { return None };
                    map_index(maps, map)?;
                    let (factor, rows) = (styles.title.factor(), styles.title.row_factor());
                    let size = LEGEND_TITLE_PT * legend_size(*text_size) * factor;
                    let face = level_face(styles.title, legend_face(*font, font_name.as_deref()), true);
                    let lines = if titled { legend_title_lines_in(title, e.w, *text_size, (face, factor)) } else { Vec::new() };
                    let room = r.height() - subtitle_row(subtitle, legend_size(*text_size), ppp);
                    let fits = legend_title_drawn(lines.len(), room, legend_size(*text_size) * rows, ppp);
                    title_row = LEGEND_ROW * legend_size(*text_size) * rows * ppp;
                    // A title smaller than usual keeps its lines as far apart.
                    let block = (TextVAlign::Top, USUAL_LINE_SPACING * (rows / factor));
                    (lines.join("\n"), size, face, TextAlign::Left, 0.0, true, true, Some(fits), block)
                }
                // A colorbar's title in the lines it is drawn in (#2493), when it draws one: its
                // frame's map has a raster with a colour scale, or the Graduated Colors layer it
                // names has a class shown (else it draws a placeholder).
                // Its labels, too, when they would spill out of the element (#2638), as the colorbar
                // lays them out ([`colorbar_plan`]).
                ElementKind::Colorbar { frame, layer, title, orientation, ticks, tick_side, reverse, text_size, decimals, .. } => {
                    let ElementKind::MapFrame { map, .. } = &layout.element(*frame)?.kind else { return None };
                    let m = maps.get(map_index(maps, map)?)?;
                    let scale = rustgis_map::layout::colorbar_layer(m, layer.as_deref()).and_then(rustgis_map::layout::colorbar_scale)?;
                    let bar = Bar {
                        title,
                        orientation: *orientation,
                        ticks: *ticks,
                        side: *tick_side,
                        reverse: *reverse,
                        comma: layout.decimal_comma,
                        ink: INK,
                        text_pt: *text_size,
                        decimals: *decimals,
                    };
                    let plan = colorbar_plan(r, &scale, &bar, ppp);
                    let lines = if title.is_empty() { Vec::new() } else { colorbar_title_lines(title, e.w) };
                    let fits = plan.title.len();
                    labels_cut = plan.spilled > 0;
                    if lines.is_empty() && !labels_cut {
                        return None;
                    }
                    let s = lines.join("\n");
                    (
                        s,
                        COLORBAR_TITLE_PT as f32,
                        colorbar_title_style().face,
                        TextAlign::Left,
                        0.0,
                        false,
                        true,
                        Some(fits),
                        (TextVAlign::Top, USUAL_LINE_SPACING),
                    )
                }
                _ => return None,
            };
            let px = size.clamp(2.0, 400.0) * 1.33 * ppp;
            // A legend's title sits in the middle of its first row, which grows with its size.
            // A text's first line, where its block alignment puts it ([`block_shift`]).
            let mut tall = px;
            let mut cy = if title {
                r.y() + title_row / 2.0
            } else {
                let shift =
                    text_shift(block.0, f64::from(r.height()), f64::from(px), Words::of(&s, &looks, size), f64::from(block.1)) as f32;
                r.y() + shift + px * 0.6
            };
            let turn = Transform::from_rotate_at(e.rotation() as f32, r.x() + r.width() / 2.0, r.y() + r.height() / 2.0);
            let lines = s.lines();
            let mut stopped = false;
            let (mut cut, mut left_out, mut below_box, mut past_limit, mut off_page) = (false, 0, false, false, false);
            for (i, line) in lines.enumerate() {
                let line = Line::new(line, looks.get(i), size);
                // A line's middle is 0.6 of its size under its top, as [`text_block`] has it.
                let own = px * line.scale();
                cy += (own - tall) * 0.6;
                tall = own;
                // The page stops at the first line past its box, whatever the size of those after it.
                let drawn = !stopped
                    && match fits {
                        Some(n) => i < n,
                        None => i < 200 && (title || cy <= r.bottom() + tall),
                    };
                stopped |= !drawn;
                // A line not drawn is only looked at for a letter, as a wrapped text tells its
                // ink ([`crate::report::wrap_lines`]): a long text isn't shaped past its box.
                if !drawn {
                    let inked = |(part, look): (&str, rustgis_map::layout::MarkLook)| shows(look.color) && !part.trim().is_empty();
                    // The wrap stops at the line past the limit, so what shows after it counts there.
                    let goes_on = i + 1 == looks.len() && rest.iter().any(|look| shows(look.color));
                    if line.parts().any(inked) || goes_on {
                        (cut, left_out) = (true, left_out + 1);
                        if i < 200 {
                            below_box = true;
                        } else {
                            past_limit = true;
                        }
                    }
                    continue;
                }
                let spaced = spacing * 1.33 * ppp;
                let ink = line.bounds(px, face, spaced);
                let pieces = (spread.get(i) == Some(&true)).then(|| spread_line(line, r.width(), px, face, spaced)).flatten();
                // What of it shows, which a part in a clear colour doesn't.
                let seen = match &pieces {
                    _ if looks.is_empty() => ink,
                    Some(pieces) => spread_bounds(pieces, px, face, spaced, shows),
                    None => line.bounds_of(px, face, spaced, shows),
                };
                // A spread line's ink ends on its box's right edge.
                let to_edge = pieces.is_some() && looks.is_empty();
                off_page |= ink.zip(seen).is_some_and(|(ink, seen)| {
                    let left = match align {
                        TextAlign::Left => r.x(),
                        TextAlign::Center => r.x() + (r.width() - ink.width()) / 2.0 - ink.left(),
                        TextAlign::Right => r.right() - ink.width() - ink.left(),
                    };
                    let right = if to_edge { r.width() } else { seen.right() };
                    let (l, rt, t, b) = (seen.left() - stroke, right + stroke, seen.top() - stroke, seen.bottom() + stroke);
                    let mut corners = [
                        tiny_skia::Point::from_xy(left + l, cy + t),
                        tiny_skia::Point::from_xy(left + rt, cy + t),
                        tiny_skia::Point::from_xy(left + l, cy + b),
                        tiny_skia::Point::from_xy(left + rt, cy + b),
                    ];
                    turn.map_points(&mut corners);
                    corners.iter().any(|p| p.x < 0.0 || p.y < 0.0 || p.x > w as f32 || p.y > h as f32)
                });
                cy += tall * 1.25 * block.1;
            }
            // A legend's subtitle, one line under its title, can run off the page too (#3324).
            if let ElementKind::Legend { title, subtitle, text_size, color, font, font_name, styles, .. } = &e.kind
                && !subtitle.is_empty()
                && color.is_none_or(|c| c.a() != 0)
            {
                let size = legend_size(*text_size);
                let row = LEGEND_ROW * size * ppp;
                // Under the title's lines as it is drawn, wrapped to its box (#3129).
                let head = if title.is_empty() {
                    0.0
                } else {
                    let face = level_face(styles.title, legend_face(*font, font_name.as_deref()), true);
                    let lines = legend_title_lines_in(title, e.w, *text_size, (face, styles.title.factor()));
                    let size = size * styles.title.row_factor();
                    title_block(legend_title_drawn(lines.len(), r.height() - row, size, ppp), size, ppp)
                };
                let cy = r.y() + head + row / 2.0;
                let face = legend_face(*font, font_name.as_deref());
                let ink = text::styled_bounds(subtitle, LEGEND_LABEL_PT * size * 1.33 * ppp, face, 0.0);
                off_page |= ink.is_some_and(|ink| {
                    let at = [r.x() + ink.left(), cy + ink.top(), r.x() + ink.right(), cy + ink.bottom()];
                    ink_off_page(e, r, at, (w as f32, h as f32))
                });
            }
            // A wrapped text ends at the line past the 200 drawn ([`wrapped`]): it may go on.
            let at_least = broken && s.lines().nth(200).is_some();
            below_box |= labels_cut;
            (cut || off_page || labels_cut).then(|| TextLoss {
                flow: None,
                id: e.id,
                name: e.name.clone(),
                left_out,
                at_least,
                below_box,
                past_limit,
                off_page,
                unit_label: None,
            })
        })
        .collect()
}

/// One counted notice per kind, naming the affected elements by their stable address. Exports
/// can merge repeated element IDs across series pages before calling this, so a PDF's fallback
/// rendering and repeated pages never multiply the count. Its advice fits the texts of `layout`
/// named: breaking lines by hand or wrapping them for a text not wrapped (#2346), only the box or
/// the size when all are wrapped to their boxes, a legend's and a colorbar's titles being so.
pub fn clipped_text_notice(layout: &Layout, clipped: &[(u32, String)]) -> Option<String> {
    if clipped.is_empty() {
        return None;
    }
    let mut names = clipped.iter().take(10).map(|(id, name)| format!("{name} ({id})")).collect::<Vec<_>>().join(", ");
    if clipped.len() > 10 {
        names.push_str(&format!(" and {} more", clipped.len() - 10));
    }
    // Each text's wrap; `None` for an element gone since, which keeps the advice it always had.
    let wraps = clipped
        .iter()
        .map(|(id, _)| match layout.element(*id).map(|e| &e.kind) {
            Some(ElementKind::Text { wrap, flow_polygon, .. }) => Some(*wrap || flow_polygon.is_some()),
            // A legend's title (#3129) and a colorbar's wrap to their boxes.
            Some(ElementKind::Legend { .. } | ElementKind::Colorbar { .. }) => Some(true),
            _ => None,
        })
        .collect::<Vec<_>>();
    // Scale bars alone: their labels are no text to break (#2581).
    let bars = clipped.iter().all(|(id, _)| matches!(layout.element(*id).map(|e| &e.kind), Some(ElementKind::ScaleBar { .. })));
    // Colorbars alone: their titles already wrap, and a tick label isn't fixed by a line break
    // (#2638).
    let colorbars = clipped.iter().all(|(id, _)| matches!(layout.element(*id).map(|e| &e.kind), Some(ElementKind::Colorbar { .. })));
    // Profiles alone: their titles are shortened to the room between their section's names (#3316).
    let profiles = clipped.iter().all(|(id, _)| matches!(layout.element(*id).map(|e| &e.kind), Some(ElementKind::Profile(_))));
    // Bivariate keys alone: their titles are broken to their axes already (#5197).
    let keys = clipped.iter().all(|(id, _)| matches!(layout.element(*id).map(|e| &e.kind), Some(ElementKind::Bivariate(_))));
    let advice = if bars && clipped.len() == 1 {
        "move it inside the page or make its box larger, or reduce its text size"
    } else if bars {
        "move them inside the page or make their boxes larger, or reduce their text size"
    } else if colorbars {
        "make the colorbar larger, its title shorter or its text size smaller, so its title lines and tick labels fit"
    } else if profiles {
        "make the profile longer or its title shorter, so its title fits between its section's names"
    } else if keys {
        "make the bivariate key larger, its axis titles shorter or its text size smaller, so its titles and shares fit"
    } else if wraps.contains(&Some(false)) {
        "resize or move the text, reduce its size, add line breaks, or turn on Wrap to the box"
    } else if wraps.iter().all(|w| *w == Some(true)) {
        "resize or move the text, or reduce its size"
    } else {
        "resize or move the text, reduce its size, or add line breaks"
    };
    Some(format!("Text is cut off in {} layout element(s): {names}; {advice}", clipped.len()))
}

/// How many `names` there are, and the first ten of them joined, the rest counted: a notice of
/// every scale bar a frame carries stays short.
fn up_to_ten(names: Vec<String>) -> (usize, String) {
    let n = names.len();
    let mut joined = names.into_iter().take(10).collect::<Vec<_>>().join(", ");
    if n > 10 {
        joined.push_str(&format!(" and {} more", n - 10));
    }
    (n, joined)
}

/// What scale bars whose labels don't fit are told (#2581), from their [`TextLoss`]es: one notice
/// a kind, with the bars' count and names. Their boxes too small for their labels and bars (a bar
/// drawn below its box, or an end label past its side), a label off the page, and a unit label
/// shortened or left out to fit ([`UnitLabelCut`]), each said of every bar it is true of.
pub fn scale_bar_fit_notices(losses: &[TextLoss]) -> Vec<String> {
    let said = |small: bool| {
        let kind = |l: &&TextLoss| if small { l.below_box } else { l.off_page };
        let (n, names) = up_to_ten(losses.iter().filter(kind).map(|l| format!("\"{}\"", l.name)).collect());
        match (n, small) {
            (0, _) => None,
            (1, true) => Some(format!(
                "Scale bar {names}: its box is too small for its labels at their size, so they crowd each other, run past it, or leave its bar below it; make it larger or reduce its text size"
            )),
            (1, false) => Some(format!("Scale bar {names}: a label runs off the page; move it inside the page or reduce its text size")),
            (_, true) => Some(format!(
                "{n} scale bars ({names}): their boxes are too small for their labels at their size, so they crowd each other, run past them, or leave their bars below them; make them larger or reduce their text size"
            )),
            (_, false) => {
                Some(format!("{n} scale bars ({names}): a label runs off the page; move them inside the page or reduce their text size"))
            }
        }
    };
    // A unit label shortened to fit, or left out with no room for it.
    let unit_said = |cut: UnitLabelCut| {
        let (n, names) = up_to_ten(losses.iter().filter(|l| l.unit_label == Some(cut)).map(|l| format!("\"{}\"", l.name)).collect());
        match (n, cut) {
            (0, _) => None,
            (1, UnitLabelCut::Shortened) => Some(format!(
                "Scale bar {names}: its unit label is shortened to fit; make its box larger, reduce its text size or shorten the unit label"
            )),
            (1, UnitLabelCut::LeftOut) => Some(format!(
                "Scale bar {names}: its unit label is left out, as there is no room for it; make its box larger, reduce its text size or shorten the unit label"
            )),
            (_, UnitLabelCut::Shortened) => Some(format!(
                "{n} scale bars ({names}): their unit labels are shortened to fit; make their boxes larger, reduce their text size or shorten the unit labels"
            )),
            (_, UnitLabelCut::LeftOut) => Some(format!(
                "{n} scale bars ({names}): their unit labels are left out, as there is no room for them; make their boxes larger, reduce their text size or shorten the unit labels"
            )),
        }
    };
    [said(true), said(false), unit_said(UnitLabelCut::Shortened), unit_said(UnitLabelCut::LeftOut)].into_iter().flatten().collect()
}

/// What a text that loses lines is told (#2346), from its [`TextLoss`]: `None` when none of its
/// lines is left out. Lines below its box want a taller box or a smaller text; lines past the 200
/// a text draws, splitting the text, as no box draws them.
pub fn lines_left_out_notice(loss: &TextLoss) -> Option<String> {
    if let Some(o) = loss.flow {
        let unit = if o.words == 1 { "word" } else { "words" };
        let partial = if o.partial { " (including one partial word)" } else { "" };
        let remedy = if o.limited { "Split the paragraph into shorter texts." } else { "Enlarge the polygon or reduce the font size." };
        return Some(format!("Polygon text {} ({}): {} unplaced {unit}{partial}. {remedy}", loss.name, loss.id, o.words));
    }
    let n = loss.left_out;
    if n == 0 && !loss.at_least {
        return None;
    }
    let (count, one) = match (n, loss.at_least) {
        (1, false) => ("1 line".to_string(), true),
        (n, false) => (format!("{n} lines"), false),
        (n, true) => (format!("{} or more lines", n.max(1)), false),
    };
    let said = match (loss.below_box, loss.past_limit) {
        (_, false) => {
            let verbs = if one { "doesn't fit its box and isn't" } else { "don't fit its box and aren't" };
            format!("{verbs} drawn; make the box taller or the text smaller")
        }
        (false, true) => {
            format!("{} drawn: a text draws at most 200 lines; split it into more than one text", if one { "isn't" } else { "aren't" })
        }
        (true, true) => format!(
            "{} drawn: make the box taller or the text smaller, and split it, as a text draws at most 200 lines",
            if one { "isn't" } else { "aren't" }
        ),
    };
    Some(format!("{count} of the text \"{}\" ({}) {said}", loss.name, loss.id))
}

/// What a text whose ink crosses the page's edge is told (#2703), from its [`TextLoss`]: `None`
/// when none does. Its lines left out below its box are [`lines_left_out_notice`]'s: a text can
/// have both, and each is said.
pub fn off_page_notice(loss: &TextLoss) -> Option<String> {
    loss.off_page.then(|| {
        format!(
            "The text \"{}\" ({}) runs off the page, so part of it isn't drawn; move it inside the page, resize it or reduce its size",
            loss.name, loss.id
        )
    })
}

/// [`off_page_notice`] for the texts of `losses` whose ink crosses the page's edge, in one notice
/// (#4013): one text by itself as that says it, several with their count, naming up to ten. `None`
/// when none does.
pub fn texts_off_page_notice(losses: &[TextLoss]) -> Option<String> {
    let off: Vec<&TextLoss> = losses.iter().filter(|l| l.off_page).collect();
    match off.as_slice() {
        [] => None,
        [one] => off_page_notice(one),
        many => {
            let (n, names) = up_to_ten(many.iter().map(|l| format!("\"{}\" ({})", l.name, l.id)).collect());
            Some(format!(
                "{n} texts run off the page, so part of each isn't drawn: {names}; move them inside the page, resize them or reduce their size"
            ))
        }
    }
}

/// Millimetres in a point: outline and line widths are in points.
const MM_PER_PT: f64 = 25.4 / 72.0;

/// How far past the page's edge a drawn box may reach and not be said (#3389): less is rounding.
const OFF_PAGE_SLACK_MM: f64 = 0.01;

/// A layout element whose drawn box crosses the page's edge (#3389), so an export cuts it there or
/// leaves it out. Texts and scale bars are measured by their ink instead ([`off_page_notice`],
/// [`scale_bar_fit_notices`]).
#[derive(Debug, Clone, PartialEq)]
pub struct OffPage {
    pub id: u32,
    pub name: String,
    /// How far, in millimetres, its drawn box reaches past the page's left, top, right and bottom
    /// edges: 0 where it doesn't.
    pub past: [f64; 4],
    /// None of it is on the page: an export leaves it out.
    pub whole: bool,
    /// A map frame, said only when more than half of it is off the page: a frame may bleed past the
    /// edge on purpose.
    pub frame: bool,
}

/// The box element `e` draws in, in millimetres from the page's top left (`x0, y0, x1, y1`): a
/// line's stroke along its direction (its ends butt, as it is drawn) and the arrowheads at the
/// ends that have one, a shape's
/// or a frame's box grown by half its outline, and its background's box (#2257), padding and half
/// its outline included, all turned as the element is drawn; a background with neither
/// fill nor outline to show draws nothing. A text's or a scale bar's own ink is measured where it
/// is laid out ([`off_page_notice`]), so only its background counts here, as it does for a line or
/// shape that draws nothing that shows. `None` when it has no finite box, or for a text, scale
/// bar, invisible line or invisible shape without a background that shows.
pub(super) fn drawn_box(e: &Element) -> Option<(f64, f64, f64, f64)> {
    let half = |pt: f64| if pt.is_finite() { pt.max(0.0) * MM_PER_PT / 2.0 } else { 0.0 };
    let (x0, y0, x1, y1) = (e.x, e.y, e.x + e.w, e.y + e.h);
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let own = match &e.kind {
        ElementKind::Text { .. } | ElementKind::ScaleBar { .. } => None,
        // A line or shape that draws nothing that shows (#3706) has no ink of its own to leave the
        // page; its background, if any, still counts below.
        ElementKind::Line { color, .. } if color.a() == 0 => None,
        ElementKind::Rectangle { fill, outline, width, .. } | ElementKind::Ellipse { fill, outline, width, .. }
            if fill.a() == 0 && (outline.a() == 0 || !(width.is_finite() && *width > 0.0)) =>
        {
            None
        }
        // A curve reaches as far as its stroke's sides along it, and its heads' tips and wings.
        ElementKind::Line { width, head, points, .. } if !points.is_empty() => {
            let width = if width.is_finite() { width.max(0.0) } else { 0.0 };
            let c = rustgis_map::layout::curve_drawn(points, (e.x, e.y, e.w, e.h), 1.0, width, *head);
            // As wide as it is drawn: 96 points to an inch.
            let w = width / PT_PER_MM;
            let mut reach = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
            let mut add = |(x, y): (f64, f64), r: f64, (ux, uy): (f64, f64)| {
                for (px, py) in [(x - r * uy, y + r * ux), (x + r * uy, y - r * ux)] {
                    reach = (reach.0.min(px), reach.1.min(py), reach.2.max(px), reach.3.max(py));
                }
            };
            for s in c.shaft.windows(2) {
                let (dx, dy) = (s[1].0 - s[0].0, s[1].1 - s[0].1);
                let len = dx.hypot(dy);
                if len > 0.0 {
                    add(s[0], w / 2.0, (dx / len, dy / len));
                    add(s[1], w / 2.0, (dx / len, dy / len));
                }
            }
            // Its joins are round: where the stroke turns, a side of its circle is outside the turn
            // when it is ahead of the stretch before and behind the one after.
            for s in c.shaft.windows(3) {
                let along = |(ux, uy): (f64, f64), i: usize| ux * (s[i + 1].0 - s[i].0) + uy * (s[i + 1].1 - s[i].1);
                for (ux, uy) in [(1.0, 0.0), (-1.0, 0.0), (0.0, 1.0), (0.0, -1.0)] {
                    if along((ux, uy), 0) >= 0.0 && along((ux, uy), 1) <= 0.0 {
                        add((s[1].0 + ux * w / 2.0, s[1].1 + uy * w / 2.0), 0.0, (ux, uy));
                    }
                }
            }
            for (tip, way) in c.heads {
                add(tip, 0.0, way);
                add((tip.0 - way.0 * c.head_len, tip.1 - way.1 * c.head_len), (c.head_len * 0.45).max(w), way);
            }
            reach.0.is_finite().then_some(reach)
        }
        ElementKind::Line { width, dir, head, .. } => {
            // A head is a triangle as wide as 0.45 of its length either side of the line (at least
            // the stroke's width), its length growing with the width but never past 40% of the
            // line, as the line is drawn.
            let heads = match head {
                LineHead::None => 0.0,
                LineHead::Start | LineHead::End => 1.0,
                LineHead::Both => 2.0,
            };
            let w = if width.is_finite() { width.max(0.0) } else { 0.0 };
            let (head_len, head_half) = if heads > 0.0 {
                let len = (e.w * e.w + e.h * e.h).sqrt();
                let along = match dir {
                    LineDir::Horizontal => e.w.abs(),
                    LineDir::Vertical => e.h.abs(),
                    LineDir::Falling | LineDir::Rising => len,
                };
                let head_len = ((6.0 + 2.5 * w) * MM_PER_PT).min(along * 0.4 / heads);
                (head_len, (head_len * 0.45).max(w * MM_PER_PT))
            } else {
                (0.0, 0.0)
            };
            let s = half(*width).max(head_half);
            Some(match dir {
                // Its ends butt and stop at the box's: only across it do the stroke and heads reach
                // past.
                LineDir::Horizontal => (x0, cy - s, x1, cy + s),
                LineDir::Vertical => (cx - s, y0, cx + s, y1),
                // A slanted line reaches as far as its stroke's corners at each end and, at an end
                // with a head, the head's tip and wings: a headless end reaches only half the
                // stroke past itself, however wide a head at the other end is.
                LineDir::Falling | LineDir::Rising => {
                    let len = (e.w * e.w + e.h * e.h).sqrt();
                    if len > 0.0 {
                        let [a, b] = dir.ends((e.x, e.y, e.w, e.h));
                        let hw = half(*width);
                        let mut reach = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
                        let mut add = |(x, y): (f64, f64), r: f64, (nx, ny): (f64, f64)| {
                            for (px, py) in [(x + r * nx, y + r * ny), (x - r * nx, y - r * ny)] {
                                reach = (reach.0.min(px), reach.1.min(py), reach.2.max(px), reach.3.max(py));
                            }
                        };
                        for (end, from, headed) in [
                            (a, b, matches!(head, LineHead::Start | LineHead::Both)),
                            (b, a, matches!(head, LineHead::End | LineHead::Both)),
                        ] {
                            // Along the line towards this end, and across it.
                            let (ux, uy) = ((end.0 - from.0) / len, (end.1 - from.1) / len);
                            let n = (-uy, ux);
                            add(end, hw, n);
                            if headed {
                                add((end.0 - head_len * ux, end.1 - head_len * uy), head_half, n);
                            }
                        }
                        reach
                    } else {
                        (x0 - s, y0 - s, x1 + s, y1 + s)
                    }
                }
            })
        }
        ElementKind::Rectangle { outline, width, .. } | ElementKind::Ellipse { outline, width, .. } => {
            let s = if outline.a() > 0 { half(*width) } else { 0.0 };
            Some((x0 - s, y0 - s, x1 + s, y1 + s))
        }
        ElementKind::MapFrame { border_color, border_width, .. } => {
            let s = if border_color.a() > 0 { half(*border_width) } else { 0.0 };
            Some((x0 - s, y0 - s, x1 + s, y1 + s))
        }
        _ => Some((x0, y0, x1, y1)),
    };
    // Turned about the element's centre, its own box takes up the box of its turned corners; an
    // ellipse, the box of its turned curve.
    let own = own.map(|(x0, y0, x1, y1)| {
        let (sin, cos) = e.rotation().to_radians().sin_cos();
        if sin == 0.0 && cos > 0.0 {
            return (x0, y0, x1, y1);
        }
        if matches!(e.kind, ElementKind::Ellipse { .. }) {
            // The curve turned, and its outline's half width (`x1 - x0` past the box) all round.
            let (a, b) = (e.w / 2.0, e.h / 2.0);
            let s = ((x1 - x0) - e.w) / 2.0;
            let (hw, hh) = ((a * cos).hypot(b * sin) + s, (a * sin).hypot(b * cos) + s);
            return (cx - hw, cy - hh, cx + hw, cy + hh);
        }
        // A rounded box turns as its square part does, its corners as circles of their radius.
        if let ElementKind::Rectangle { radius, .. } = e.kind
            && radius > 0.0
        {
            let r = radius.min(e.w.min(e.h) / 2.0).max(0.0);
            let s = ((x1 - x0) - e.w) / 2.0;
            let (iw, ih) = (e.w - 2.0 * r, e.h - 2.0 * r);
            let hw = (iw * cos.abs() + ih * sin.abs()) / 2.0 + r + s;
            let hh = (iw * sin.abs() + ih * cos.abs()) / 2.0 + r + s;
            return (cx - hw, cy - hh, cx + hw, cy + hh);
        }
        let turned = [(x0, y0), (x1, y0), (x1, y1), (x0, y1)].map(|(x, y)| {
            let (dx, dy) = (x - cx, y - cy);
            (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
        });
        turned.iter().fold((f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY), |b, p| {
            (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1))
        })
    });
    // A background fills the element's box and its padding, its corners rounded, its outline
    // centred on that edge, all turned about the element's centre.
    let back = e.background.filter(|b| b.fill.a() > 0 || (b.width > 0.0 && b.outline.a() > 0)).map(|b| {
        let pad = if b.padding.is_finite() { b.padding.max(0.0) } else { 0.0 };
        let stroke = if b.width > 0.0 && b.outline.a() > 0 { half(b.width) } else { 0.0 };
        let (bw, bh) = (e.w + 2.0 * pad, e.h + 2.0 * pad);
        let rad = if b.radius.is_finite() { b.radius.clamp(0.0, bw.min(bh).max(0.0) / 2.0) } else { 0.0 };
        // Turned, the box of its square part grows as a box does, and the rounded corners as
        // circles: by their radius whichever way it turns.
        let (sin, cos) = e.rotation().to_radians().sin_cos();
        let (iw, ih) = (bw - 2.0 * rad, bh - 2.0 * rad);
        let hw = (iw * cos.abs() + ih * sin.abs()) / 2.0 + rad + stroke;
        let hh = (iw * sin.abs() + ih * cos.abs()) / 2.0 + rad + stroke;
        (cx - hw, cy - hh, cx + hw, cy + hh)
    });
    let drawn = match (own, back) {
        (Some(o), Some(b)) => (o.0.min(b.0), o.1.min(b.1), o.2.max(b.2), o.3.max(b.3)),
        (Some(o), None) => o,
        (None, Some(b)) => b,
        (None, None) => return None,
    };
    [drawn.0, drawn.1, drawn.2, drawn.3].iter().all(|v| v.is_finite()).then_some(drawn)
}

/// Whether element `e` of `layout` runs off the page, and how far ([`OffPage`]): `None` when it
/// doesn't, when it is hidden (an export doesn't draw it), or for a rectangle whose box is the
/// page's own, a neatline, whose outline the page's edge cuts on purpose. A text or a scale bar is
/// measured by its background only ([`drawn_box`]). An anchored element isn't measured: the page
/// draws it where its frame shows its place, and not at all where it doesn't (#3925).
pub fn element_off_page(layout: &Layout, e: &Element) -> Option<OffPage> {
    // An anchored element is drawn where its frame shows its place (#3925), not at its box.
    if !e.visible || e.anchor.is_some() {
        return None;
    }
    let (pw, ph) = (layout.width, layout.height);
    let near = |a: f64, b: f64| (a - b).abs() <= OFF_PAGE_SLACK_MM;
    if matches!(e.kind, ElementKind::Rectangle { .. })
        && e.background.is_none()
        && e.rotation() == 0.0
        && near(e.x, 0.0)
        && near(e.y, 0.0)
        && near(e.x + e.w, pw)
        && near(e.y + e.h, ph)
    {
        return None;
    }
    let (x0, y0, x1, y1) = drawn_box(e)?;
    let past = [-x0, -y0, x1 - pw, y1 - ph].map(|v| if v > OFF_PAGE_SLACK_MM { v } else { 0.0 });
    if past.iter().all(|v| *v == 0.0) {
        return None;
    }
    let whole = x1 <= 0.0 || y1 <= 0.0 || x0 >= pw || y0 >= ph;
    let frame = matches!(e.kind, ElementKind::MapFrame { .. });
    if frame && !whole {
        // On the page: the part of the box between its edges.
        let on = (x1.min(pw) - x0.max(0.0)).max(0.0) * (y1.min(ph) - y0.max(0.0)).max(0.0);
        if on >= (x1 - x0) * (y1 - y0) / 2.0 {
            return None;
        }
    }
    Some(OffPage { id: e.id, name: e.name.clone(), past, whole, frame })
}

/// [`elements_off_page`] of the page as it is drawn: an anchored element is measured where its
/// frame shows its place (#3925), which [`element_off_page`] alone can't know.
pub fn elements_off_page_placed(layout: &Layout, maps: &[Map]) -> Vec<OffPage> {
    let Some(mut placed) = super::with_anchors(layout, maps) else { return elements_off_page(layout) };
    placed.elements.iter_mut().for_each(|e| e.anchor = None);
    elements_off_page(&placed)
}

/// [`element_off_page`] of the element `id` where the page draws it: an anchored one where its
/// frame shows its place (#3925).
pub fn element_off_page_placed(layout: &Layout, maps: &[Map], id: u32) -> Option<OffPage> {
    let Some(mut placed) = super::with_anchors(layout, maps) else { return element_off_page(layout, layout.element(id)?) };
    placed.element_mut(id)?.anchor = None;
    element_off_page(&placed, placed.element(id)?)
}

/// Every element of `layout` [`element_off_page`] finds off the page, in the layout's order.
pub fn elements_off_page(layout: &Layout) -> Vec<OffPage> {
    layout.elements.iter().filter_map(|e| element_off_page(layout, e)).collect()
}

/// A length in millimetres as a notice gives it: up to a tenth (a tenth at least, so a reach past
/// the edge never reads 0), without a trailing `.0`. Rounding noise (40.2 held as 40.2000…01) is
/// not taken up.
pub(super) fn mm(v: f64) -> String {
    let s = format!("{:.1}", ((v * 10.0 - 1e-6).ceil() / 10.0).max(0.1));
    match s.strip_suffix(".0") {
        Some(whole) => whole.to_string(),
        None => s,
    }
}

/// What an element placed, moved or resized past the page's edge is told (#3389), from its
/// [`OffPage`]: how far past which edges it runs, and that an export cuts it there; or that it is
/// off the page and an export leaves it out.
pub fn element_off_page_notice(o: &OffPage) -> String {
    let who = format!("\"{}\" ({})", o.name, o.id);
    if o.whole {
        return format!("{who} is off the page, so an export leaves it out; move it onto the page");
    }
    if o.frame {
        return format!(
            "More than half of the map frame {who} is off the page, so an export cuts it at the page's edge; move it onto the page or make it smaller"
        );
    }
    let edges = ["left", "top", "right", "bottom"]
        .iter()
        .zip(o.past)
        .filter(|(_, v)| *v > 0.0)
        .enumerate()
        .map(|(i, (edge, v))| format!("{} mm past {} {edge} edge", mm(v), if i == 0 { "the page's" } else { "its" }))
        .collect::<Vec<_>>()
        .join(" and ");
    format!("{who} runs {edges}, so an export cuts it there; move it inside the page or make it smaller")
}

/// One counted notice for the elements off the page (#3389), naming up to ten: what an export
/// leaves out of them, and what a change of the page's size takes off it. `None` when there are
/// none.
pub fn elements_off_page_notice(off: &[OffPage]) -> Option<String> {
    named_off_page_notice(off.iter().map(|o| format!("\"{}\" ({})", o.name, o.id)).collect())
}

/// [`elements_off_page_notice`] for elements already named, as a report names each with its
/// layout: one notice however many layouts they are on, counted, naming up to ten.
pub fn named_off_page_notice(named: Vec<String>) -> Option<String> {
    if named.is_empty() {
        return None;
    }
    let (n, names) = up_to_ten(named);
    let (counted, they) = if n == 1 { ("1 layout element runs".to_string(), "it") } else { (format!("{n} layout elements run"), "them") };
    Some(format!(
        "{counted} past the page's edge, so an export cuts {they} there or leaves {they} out: {names}; move {they} inside the page, make {they} smaller or make the page larger"
    ))
}

/// What `layout`'s colorbars that name a vector layer say on the page (#5197): one drawn as an
/// empty placeholder, its layer restyled (to a renderer a colorbar can't show, or as bins) or its
/// classes all switched off since it was named, with why; and otherwise the class bounds one
/// leaves unwritten, not being numbers; each with the colorbar's id. And what its bivariate keys
/// say ([`rustgis_map::layout::bivariate_said`]). An export says them, as it says its other losses.
pub fn colorbars_said(layout: &Layout, maps: &[Map]) -> Vec<(u32, rustgis_data::loss::Note)> {
    use rustgis_data::loss::{LossCode, Note};
    use rustgis_map::layout::{colorbar_bounds_unwritten, colorbar_refusal, colorbar_scale};
    let mut said = Vec::new();
    for e in &layout.elements {
        // A hidden colorbar isn't drawn, so it draws no placeholder and no bounds.
        if !e.visible {
            continue;
        }
        if let ElementKind::Bivariate(key) = &e.kind {
            let layer = bivariate_map(layout, maps, key).and_then(|m| m.layer_by_name(&key.layer));
            said.extend(rustgis_map::layout::bivariate_said(layer, key, &e.name).into_iter().map(|said| (e.id, said)));
            continue;
        }
        let ElementKind::Colorbar { frame, layer: Some(name), .. } = &e.kind else { continue };
        let Some(ElementKind::MapFrame { map, .. }) = layout.element(*frame).map(|f| &f.kind) else { continue };
        let Some(l) = map_index(maps, map).and_then(|i| maps.get(i)).and_then(|m| m.layer_by_name(name)).filter(|l| !l.is_raster()) else {
            continue;
        };
        let empty = |why: String| format!("the colorbar \"{}\" draws an empty placeholder: {why}", e.name);
        match colorbar_refusal(l) {
            Some(why) => said.push((e.id, Note::loss(LossCode::DroppedColorKey, empty(why)))),
            None if colorbar_scale(l).is_none() => said.push((e.id, empty(format!("every class of '{}' is switched off", l.name)).into())),
            None => said.extend(colorbar_bounds_unwritten(l).map(|n| (e.id, n.into()))),
        }
    }
    said
}

/// Exports cannot silently substitute the visible prefix for a paragraph.
pub fn export_clipping(layout: &Layout, maps: &[Map], dpi: f64, info: &PageInfo) -> Result<Vec<(u32, String)>, String> {
    let losses = text_losses(layout, maps, dpi, info);
    if let Some(note) = losses.iter().filter(|l| l.flow.is_some()).find_map(lines_left_out_notice) {
        return Err(format!("{} on page {}. {note}", layout.name, info.page));
    }
    Ok(losses.into_iter().map(|l| (l.id, l.name)).collect())
}
