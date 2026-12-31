//! Layout texts: their style, fonts, fit and figures.

use super::*;

/// For each layout, the map its `{map}` texts name: the id of its first map frame and the map it
/// shows, as the project names it; None when that frame or its map is gone.
pub(crate) fn maps_layouts_name(project: &crate::project::Project) -> Vec<Option<(u32, String)>> {
    let named = |l: &Layout| {
        let frame = l.first_frame().and_then(|id| l.element(id))?;
        let ElementKind::MapFrame { map, .. } = &frame.kind else { return None };
        crate::render::layout::map_index(&project.maps, map).and_then(|i| project.maps.get(i)).map(|m| (frame.id, m.name.clone()))
    };
    project.layouts.iter().map(named).collect()
}

/// Says which `{map}` texts a change (`before` it, [`maps_layouts_name`], layouts in the same
/// order) left naming another map or none: `{map}` follows the layout's first map frame, which
/// is the lowest in the drawing order, so removing or reordering frames can change it, and
/// renaming its map renames it. One notice for each, with the count.
pub(crate) fn say_map_texts(s: &mut Session, before: &[Option<(u32, String)>]) {
    let after = maps_layouts_name(&s.project);
    let (mut empty, mut moved, mut renamed) = (Vec::new(), Vec::new(), Vec::new());
    // The layouts whose first frame shows another map, or none: their texts' layer statistics
    // (#2853) are read from it.
    let mut figures = Vec::new();
    for (i, (l, (was, now))) in s.project.layouts.iter().zip(before.iter().zip(&after)).enumerate() {
        let Some((was_frame, was)) = was else { continue };
        if now.as_ref().is_none_or(|(_, now)| !now.eq_ignore_ascii_case(was)) {
            figures.push(i);
        }
        let n = l.elements.iter().filter(|e| e.kind.dynamic_text().is_some_and(|t| t.contains("{map}"))).count();
        match now {
            _ if n == 0 => {}
            None => empty.push((l.name.as_str(), n)),
            // The same frame showing another name: its map was renamed (a map's frame follows its
            // renames, and no other map takes a name one has), not another frame made first.
            Some((frame, now)) if !now.eq_ignore_ascii_case(was) && frame == was_frame => renamed.push((l.name.as_str(), n, now.as_str())),
            Some((_, now)) if !now.eq_ignore_ascii_case(was) => moved.push((l.name.as_str(), n, now.as_str())),
            Some(_) => {}
        }
    }
    let texts = |n: usize| if n == 1 { format!("{n} text with {{map}}") } else { format!("{n} texts with {{map}}") };
    let n: usize = empty.iter().map(|(_, n)| n).sum();
    let notice = match empty.as_slice() {
        [] => None,
        [(name, _)] => Some(format!("Layout '{name}': {}", texts(n))),
        more => Some(format!("{} layouts: {}", more.len(), texts(n))),
    };
    let mut said = Vec::new();
    if let Some(whose) = notice {
        let have = if n == 1 { "has" } else { "have" };
        said.push(format!("{whose} {have} no first map frame showing a map in the project, so {{map}} draws empty"));
    }
    let n: usize = renamed.iter().map(|(_, n, _)| n).sum();
    let notice = match renamed.as_slice() {
        [] => None,
        [(name, _, map)] => {
            Some(format!("Layout '{name}': its map is now named '{map}', so {} {} it", texts(n), if n == 1 { "names" } else { "name" }))
        }
        more => Some(format!(
            "{} layouts: their map was renamed, so {} {} it by its new name",
            more.len(),
            texts(n),
            if n == 1 { "names" } else { "name" }
        )),
    };
    said.extend(notice);
    let n: usize = moved.iter().map(|(_, n, _)| n).sum();
    let notice = match moved.as_slice() {
        [] => None,
        [(name, _, map)] => Some(format!(
            "Layout '{name}': its first map frame, the lowest in the drawing order, now shows '{map}', so {} {} it",
            texts(n),
            if n == 1 { "names" } else { "name" }
        )),
        more => Some(format!(
            "{} layouts: their first map frame, the lowest in the drawing order, now shows another map, so {} {} that one",
            more.len(),
            texts(n),
            if n == 1 { "names" } else { "name" }
        )),
    };
    said.extend(notice);
    for text in said {
        s.notify(text, false);
    }
    for i in figures {
        say_layout_text_statistics(s, i);
    }
}

/// A sheet's footer of two columns, its right one moved to start where a legend at the right of the
/// frame (`frame` its left edge and width, page mm) does, when that is between 45 % and 70 % of the
/// frame's width, so the two line up (#1379). Each column's heading and lines are wrapped again to
/// its new width (`sections`, as the footer wraps them); when they'd need a taller box, the
/// footer stays as it is.
pub(crate) fn align_footer(
    around: &mut [(String, Rect, ElementKind)],
    legend: Rect,
    (fx, fw): (f64, f64),
    sections: &dyn Fn(f64, f64, f64) -> Vec<(&'static str, Broken, Broken)>,
) {
    let at = (legend.0 - fx) / fw;
    if !(0.45..=0.70).contains(&at) || legend.0 + legend.2 < fx + 0.9 * fw {
        return;
    }
    let find = |name: &str| around.iter().position(|(n, ..)| n == name);
    let size = |i: Option<usize>| match i.and_then(|i| around.get(i)).map(|e| &e.2) {
        Some(ElementKind::Text { size, .. }) => Some(*size),
        _ => None,
    };
    let (Some(a), Some(b), Some(head_at)) = (find("Sources Box"), find("Reference Box"), find("Sources Heading")) else { return };
    let (Some(head_pt), Some(body_pt)) = (size(Some(head_at)), size(find("Sources")).or_else(|| size(find("Reference")))) else { return };
    let (Some(left), Some(right), Some(head)) = (around.get(a), around.get(b), around.get(head_at)) else { return };
    let (left, right, inner) = (left.1, right.1, head.1.0 - left.1.0);
    let gap = right.0 - (left.0 + left.2);
    let (lw, rw) = (legend.0 - gap - left.0, right.0 + right.2 - legend.0);
    // Side by side, and the move a real one.
    if (left.1 - right.1).abs() > 1e-6 || lw <= 2.0 * inner || rw <= 2.0 * inner || (legend.0 - right.0).abs() < 0.5 {
        return;
    }
    let pitch = crate::render::layout::line_pitch_mm;
    let column = |w: f64, name: &str| sections(w - 2.0 * inner, head_pt, body_pt).into_iter().find(|(n, ..)| *n == name);
    let (Some((_, l_head, l_lines)), Some((_, r_head, r_lines))) = (column(lw, "Sources"), column(rw, "Reference")) else { return };
    let head_h = l_head.lines.len().max(r_head.lines.len()) as f64 * pitch(head_pt);
    let rows = l_lines.lines.len().max(r_lines.lines.len());
    if 2.0 * inner + head_h + rows as f64 * pitch(body_pt) > left.3 + 1e-6 {
        return;
    }
    for (name, x, w, head, lines) in [("Sources", left.0, lw, l_head, l_lines), ("Reference", legend.0, rw, r_head, r_lines)] {
        let y = left.1;
        for (part, r, text) in [
            (format!("{name} Box"), (x, y, w, left.3), None),
            (format!("{name} Heading"), (x + inner, y + inner, w - 2.0 * inner, head.lines.len() as f64 * pitch(head_pt)), Some(head)),
            (name.to_string(), (x + inner, y + inner + head_h, w - 2.0 * inner, lines.lines.len() as f64 * pitch(body_pt)), Some(lines)),
        ] {
            if let Some(e) = around.iter_mut().find(|(n, ..)| *n == part) {
                e.1 = r;
                if let (Some(new), ElementKind::Text { text, wrap, .. }) = (text, &mut e.2) {
                    (*text, *wrap) = (new.text, new.wrap);
                }
            }
        }
    }
}

pub(in crate::cmd::layout) const ONLY_LAYOUT_TEXT_SIZE: &str =
    "only legends, scale bars, tables, colorbars and bivariate keys take textSize";

/// What a scale bar's `fit` given alongside a division asked for by length says (#3741): the
/// divisions take the length asked, so the fit isn't read.
pub(in crate::cmd::layout) const FIT_UNREAD: &str = "fit isn't read while divisionValue is given: the divisions take the length asked";

/// Says, once, that the `fit` `p` gives isn't read when scale bar `id` has a division asked for by
/// length (#3741), rather than storing it without a word.
pub(in crate::cmd::layout) fn say_fit_unread(s: &mut Session, li: usize, id: u32, p: &Value) {
    let fixed = s.project.layouts.get(li).and_then(|l| l.element(id)).is_some_and(|e| e.kind.scale_bar_uses_division_value());
    if fixed && p.get("fit").is_some_and(|v| !v.is_null()) {
        s.notify(FIT_UNREAD.to_string(), false);
    }
}

/// What the scale bar `id` of the layout `li`, of asked divisions (#3741), needs past its box:
/// its name, the width its divisions need and its box's width, in millimetres. It is drawn whole,
/// past the box's right edge. Asked wherever the bar or its frame's view changes, since either
/// changes the length the divisions need.
fn bar_needed_width(s: &Session, li: usize, id: u32) -> Option<(String, f64, f64)> {
    let l = s.project.layouts.get(li)?;
    let e = l.element(id)?;
    rustgis_render::layout::scale_bar_needed_width_mm(l, &s.project.maps, e).map(|w| (e.name.clone(), w, e.w))
}

/// Says, in one notice, which of the scale bars `ids` of the layout `li` are drawn past their
/// boxes and the width each needs: one bar by itself, several with their count.
pub(in crate::cmd::layout) fn say_bars_needed_width(s: &mut Session, li: usize, ids: &[u32]) {
    let past: Vec<_> = ids.iter().filter_map(|&id| bar_needed_width(s, li, id)).collect();
    match past.as_slice() {
        [] => {}
        [(name, needed, w)] => {
            s.warn(format!("{name}: its divisions need a box {needed:.1} mm wide; drawn past its {w:.1} mm box's right edge"));
        }
        many => {
            let each: Vec<String> =
                many.iter().map(|(name, needed, w)| format!("{name} needs {needed:.1} mm (its box {w:.1} mm)")).collect();
            s.warn(format!(
                "{} scale bars' divisions need wider boxes; drawn past their boxes' right edges: {}",
                many.len(),
                each.join(", ")
            ));
        }
    }
}

/// Says how many lines of the text `id` of the layout `li` don't fit its box (#2346), as the
/// layout view and an export count them: on the series' current page, measured at 300 dpi as a
/// wrapped text is broken, and, a notice of its own, that its ink runs off the page (#2703). A
/// `lines` of false (a move or a turn, which change no line) says only the edge. For a scale bar
/// `id`, whether its box is too short for its labels or one runs off the page (#2581). A legend's
/// title is said as a text's lines are, its wrapped lines that its box has no height for (#3129).
pub(in crate::cmd::layout) fn say_text_fit(s: &mut Session, li: usize, id: u32, lines: bool) {
    say_text_fits(s, li, &[id], lines);
}

/// Says that the text `id` of the layout `li` is justified but doesn't wrap, so no line of it is
/// spread ([`JUSTIFY_UNWRAPPED`], #5198), when `p` gives its alignment or its wrap.
pub(in crate::cmd::layout) fn say_justify_unwrapped(s: &mut Session, li: usize, id: u32, p: &Value) {
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    let unwrapped = matches!(
        s.project.layouts.get(li).and_then(|l| l.element(id)).map(|e| &e.kind),
        Some(ElementKind::Text { justify: true, wrap: false, flow_polygon: None, .. })
    );
    if unwrapped && (given("align") || given("wrap")) {
        s.notify(JUSTIFY_UNWRAPPED, false);
    }
}

/// [`say_text_fit`] for each of the elements `ids`, measured from one placement of the layout
/// (#3925): the elements that follow a frame, when it changes.
pub(in crate::cmd::layout) fn say_text_fits(s: &mut Session, li: usize, ids: &[u32], lines: bool) {
    let kinds: Vec<(u32, bool)> = ids
        .iter()
        .filter_map(|&id| match s.project.layouts.get(li).and_then(|l| l.element(id)).map(|e| &e.kind) {
            Some(ElementKind::Text { .. } | ElementKind::Legend { .. }) => Some((id, false)),
            Some(ElementKind::ScaleBar { .. }) => Some((id, true)),
            _ => None,
        })
        .collect();
    let bars: Vec<u32> = kinds.iter().filter(|(_, bar)| *bar).map(|(id, _)| *id).collect();
    if !bars.is_empty() {
        say_bars_needed_width(s, li, &bars);
    }
    let measured: Vec<u32> = kinds.iter().map(|(id, _)| *id).collect();
    let (bar_losses, texts): (Vec<_>, Vec<_>) =
        text_fit_losses(s, li, &measured).into_iter().partition(|l| kinds.iter().any(|(id, bar)| *id == l.id && *bar));
    // One notice a kind, however many elements follow a frame (#4013). A scale bar's labels
    // (#2581): its box too small for them, or one off the page.
    let mut notices = rustgis_render::layout::scale_bar_fit_notices(&bar_losses);
    if lines {
        notices.extend(texts.iter().filter_map(rustgis_render::layout::lines_left_out_notice));
    }
    notices.extend(rustgis_render::layout::texts_off_page_notice(&texts));
    for notice in notices {
        s.warn(notice);
    }
}

/// Says that the element `id` of the layout `li` runs past the page's edge, or lies wholly off
/// it (#3389), by its drawn box ([`rustgis_render::layout::element_off_page`]). A plain notice:
/// nothing is lost until the layout is exported, which says it with `dropped.off-page`
/// ([`super::export::say_off_page_elements`]). Texts and scale bars are said by [`say_text_fit`],
/// from their ink.
pub(in crate::cmd::layout) fn say_off_page(s: &mut Session, li: usize, id: u32) {
    if let Some(off) = off_page(s, li, id) {
        s.warn(rustgis_render::layout::element_off_page_notice(&off));
    }
}

/// How the element `id` of the layout `li` runs off the page (#3389), as
/// [`rustgis_render::layout::element_off_page`] finds it: `None` when it doesn't, or isn't there.
pub(in crate::cmd::layout) fn off_page(s: &Session, li: usize, id: u32) -> Option<rustgis_render::layout::OffPage> {
    let l = s.project.layouts.get(li)?;
    rustgis_render::layout::element_off_page_placed(l, &s.project.maps, id)
}

/// How the element `id` runs off the page now, when that differs from `before`, as a change found
/// it before it changed anything: a colour picked step by step, or a rename, finds nothing new of
/// an element that stays where it was (its name aside).
pub(in crate::cmd::layout) fn off_page_changed(
    s: &Session,
    li: usize,
    id: u32,
    before: Option<&rustgis_render::layout::OffPage>,
) -> Option<rustgis_render::layout::OffPage> {
    off_page(s, li, id).filter(|off| !before.is_some_and(|b| same_off_page(off, b)))
}

/// Whether two [`rustgis_render::layout::OffPage`]s run off the page the same way, names aside.
pub(in crate::cmd::layout) fn same_off_page(o: &rustgis_render::layout::OffPage, b: &rustgis_render::layout::OffPage) -> bool {
    (o.past, o.whole, o.frame) == (b.past, b.whole, b.frame)
}

/// Says, in one notice, which of the elements `off` a change takes past the page's edge (#4013):
/// one by itself as [`say_off_page`] says it, several with their count, naming up to ten.
pub(in crate::cmd::layout) fn say_off_pages(s: &mut Session, off: &[rustgis_render::layout::OffPage]) {
    match off {
        [] => {}
        [one] => s.warn(rustgis_render::layout::element_off_page_notice(one)),
        many => {
            if let Some(note) = rustgis_render::layout::elements_off_page_notice(many) {
                s.warn(note);
            }
        }
    }
}

/// Whether two maps of a first frame are the same map, as the project names maps (case aside); two
/// frames with none are.
pub(in crate::cmd::layout) fn same_map(a: Option<&str>, b: Option<&str>) -> bool {
    match (a, b) {
        (Some(a), Some(b)) => a.eq_ignore_ascii_case(b),
        (None, None) => true,
        _ => false,
    }
}

/// The map of the first frame of the layout `li`, which the figures of its texts are read from.
pub(in crate::cmd::layout) fn first_frame_map(s: &Session, li: usize) -> Option<String> {
    let l = s.project.layouts.get(li)?;
    match &l.element(l.first_frame()?)?.kind {
        ElementKind::MapFrame { map, .. } => Some(map.clone()),
        _ => None,
    }
}

/// What [`say_text_statistics`] says, for every text of the layout `li`, a publication's or an
/// import's, which come with their texts already in it; their figures read together, one pass over
/// each layer.
pub(in crate::cmd::layout) fn say_layout_text_statistics(s: &mut Session, li: usize) {
    let Some(l) = s.project.layouts.get(li) else { return };
    let texts: Vec<&str> = l.elements.iter().filter_map(|e| e.kind.dynamic_text()).collect();
    for w in rustgis_render::layout::statistic_notices_each(l, &s.project.maps, &texts).into_iter().flatten() {
        s.warn(w);
    }
}

/// Says which layer statistics (#2853) of the text `id` of the layout `li` are drawn as written,
/// and what each misses ([`rustgis_render::layout::statistic_notices`]).
/// One pass over each layer the text names, whatever the number of its figures (they are tallied
/// together), as the text-fit measure beside it makes one: about 8 to 33 ms a pass over a million
/// rows (a debug build; a layer read in place holds only its loaded window), the same read a bar
/// chart on the layer makes each time it is drawn.
pub(in crate::cmd::layout) fn say_text_statistics(s: &mut Session, li: usize, id: u32) {
    let Some(l) = s.project.layouts.get(li) else { return };
    let Some(text) = l.element(id).and_then(|e| e.kind.dynamic_text()) else { return };
    let said = rustgis_render::layout::statistic_notices(l, &s.project.maps, text);
    for w in said {
        s.warn(w);
    }
}

/// Whether `kind` is a text that shows the page's number or name, so it needs the series.
fn reads_page_token(kind: &ElementKind) -> bool {
    kind.dynamic_text()
        .is_some_and(|text| rustgis_map::layout::PAGE_TOKENS.iter().any(|(token, _)| *token != "{layout}" && text.contains(token)))
}

/// What each of the elements `ids` that is there loses of its text on the page its series shows, as
/// an export at 300 dpi measures it ([`rustgis_render::layout::text_losses_of`]), from one placement
/// of the layout.
pub(crate) fn text_fit_losses(s: &mut Session, li: usize, ids: &[u32]) -> Vec<rustgis_render::layout::TextLoss> {
    let Some(l) = s.project.layouts.get(li) else { return Vec::new() };
    let ids: Vec<u32> = ids.iter().copied().filter(|&id| l.element(id).is_some()).collect();
    if ids.is_empty() {
        return Vec::new();
    }
    let page = l.series.as_ref().map_or(0, |sr| sr.page);
    let reads_page = |l: &rustgis_map::layout::Layout, id: u32| l.element(id).is_some_and(|e| reads_page_token(&e.kind));
    let (series, ids) = if ids.iter().any(|&id| reads_page(l, id)) {
        match series_info(s, li, page) {
            Ok(series) => (series, ids),
            // The page's number and name can't be filled in, so the texts that read them aren't
            // measured; the others don't depend on the series.
            Err(error) => {
                s.warn(error);
                let l = s.project.layouts.get(li);
                let others = ids.into_iter().filter(|&id| !l.is_some_and(|l| reads_page(l, id))).collect();
                (None, others)
            }
        }
    } else {
        (None, ids)
    };
    let Some(l) = s.project.layouts.get(li) else { return Vec::new() };
    let info = rustgis_render::layout::PageInfo {
        page: page + 1,
        pages: series.as_ref().map_or(1, |i| i.0),
        page_name: series.map(|i| i.1).unwrap_or_default(),
    };
    rustgis_render::layout::text_losses_of(l, &s.project.maps, 300.0, &info, &ids)
}

/// What a text is given that changes the lines it breaks into or the room they have, or shows it
/// (#2346): its line spacing, which moves its lines apart, and its case, which widens or narrows
/// them, among them. A move, a turn or a block alignment changes no line, so `update` says only
/// whether the text runs off the page then (#2703); nor does a colour (the Format pane sets one at
/// each step of a pick), except one that shows a text without ink, which `update` tells apart.
pub(in crate::cmd::layout) const TEXT_FIT_KEYS: [&str; 17] = [
    "text",
    "size",
    "w",
    "h",
    "wrap",
    "font",
    "fallback",
    "bold",
    "italic",
    "letterSpacing",
    "align",
    "visible",
    "lineSpacing",
    "case",
    "markup",
    "flowPolygon",
    "literal",
];

/// A text size given as `key` (#2581): a legend's or a scale bar's `textSize`, a grid's
/// `labelSize`, in points within [`LAYOUT_TEXT_SIZE`]; `null` gives its `default` back, as for its
/// ink. Not given, `None`; a size out of the range is refused, as `columns` is, rather than drawn
/// at another size than the one asked for.
pub(in crate::cmd::layout) fn text_size_param(p: &Value, key: &str, default: f64) -> Result<Option<f64>, String> {
    match p.get(key) {
        None => Ok(None),
        Some(Value::Null) => Ok(Some(default)),
        Some(v) => v
            .as_f64()
            .filter(|v| LAYOUT_TEXT_SIZE.contains(v))
            .map(Some)
            .ok_or_else(|| format!("{key} is a number of points, {} to {}", LAYOUT_TEXT_SIZE.start(), LAYOUT_TEXT_SIZE.end())),
    }
}

/// What a `"align": "justify"` given to a text that can't be justified is told (#5198).
pub(crate) const NO_JUSTIFY: &str = "align 'justify' is only for a layout text; a text graphic is left, center or right";

/// What a `"align": "justify"` given to a layout element that isn't a text is told (#5198).
pub(in crate::cmd::layout) const ONLY_TEXT_JUSTIFY: &str = "only text elements are justified (\"align\": \"justify\")";

/// Whether `p` gives `"align": "justify"`, in any case.
pub(in crate::cmd::layout) fn gives_justify(p: &Value) -> bool {
    ps(p, "align").is_some_and(|a| a.trim().eq_ignore_ascii_case("justify"))
}

/// What a layout text justified but not wrapped is told (#5198): no line of it is spread.
pub(in crate::cmd::layout) const JUSTIFY_UNWRAPPED: &str = "justify spreads only the lines a text's wrap breaks, and this text doesn't wrap, so its lines stay at the left; turn on wrap (\"wrap\": true) to spread them";

/// A text element's italic, alignment, justification and letter spacing (points) from `italic`,
/// `align` and `letterSpacing` in `p`, each keeping the current one when not given; one given but
/// not of its kind is an error. `justify` is the current justification of a layout text, `None`
/// for a text that can't be justified (a text graphic), which refuses `"align": "justify"`
/// ([`NO_JUSTIFY`]). A layout text justified (#5198) is aligned left, so its lines that aren't
/// spread sit there; given another alignment, it is no longer justified.
pub(crate) fn text_style(
    p: &Value,
    italic: bool,
    (align, justify): (TextAlign, Option<bool>),
    spacing: f64,
) -> Result<(bool, (TextAlign, bool), f64), String> {
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    let italic = match p.get("italic") {
        None | Some(Value::Null) => italic,
        Some(Value::Bool(v)) => *v,
        Some(Value::String(t)) if ["true", "yes", "1", "on"].contains(&t.trim()) => true,
        Some(Value::String(t)) if ["false", "no", "0", "off"].contains(&t.trim()) => false,
        Some(_) => return Err("italic must be true or false".into()),
    };
    let names = if justify.is_some() { "left, center, right or justify" } else { "left, center or right" };
    let (align, justify) = match ps(p, "align") {
        Some(_) if gives_justify(p) => match justify {
            Some(_) => (TextAlign::Left, true),
            None => return Err(NO_JUSTIFY.into()),
        },
        Some(a) => (TextAlign::from_name(a).ok_or_else(|| format!("unknown alignment '{a}' ({names})"))?, false),
        None if given("align") => return Err(format!("align must be {names}")),
        None => (align, justify.unwrap_or(false)),
    };
    let spacing = match (given("letterSpacing"), f(p, "letterSpacing")) {
        (_, Some(v)) => v.clamp(rustgis_map::layout::MIN_LETTER_SPACING, rustgis_map::layout::MAX_LETTER_SPACING),
        (true, None) => return Err("letterSpacing must be a number of points".into()),
        (false, None) => spacing,
    };
    Ok((italic, (align, justify), spacing))
}

/// What a `rotation` given for an element that doesn't turn is told.
pub(in crate::cmd::layout) const NO_ROTATION: &str = "map frames, what is drawn on them, and lines don't take a rotation";

/// A `rotation` when given: degrees clockwise, kept within -180..=180 (450 is 90); refused
/// when not a number, as the other numbers of a layout are.
pub(in crate::cmd::layout) fn given_rotation(p: &Value) -> Result<Option<f64>, String> {
    Ok(given_num(p, "rotation", "a number of degrees, clockwise")?.map(rustgis_map::layout::rotation))
}

/// What a `wrap` given for an element that isn't a text is told.
pub(in crate::cmd::layout) const ONLY_TEXT_WRAP: &str = "only text elements wrap";

/// A text's `wrap` when given (#2346): true or false as [`crate::cmd::bool_value`] reads it; refused
/// when neither, so a script isn't left with a text that silently doesn't wrap.
pub(in crate::cmd::layout) fn text_wrap(p: &Value) -> Result<Option<bool>, String> {
    match p.get("wrap").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => crate::cmd::bool_value(v).map(Some).ok_or_else(|| "wrap must be true or false".into()),
    }
}

/// What a `markup` given for an element that isn't a text is told (#5198).
pub(in crate::cmd::layout) const ONLY_TEXT_MARKUP: &str = "only text elements take markup";

/// A text's `markup` when given (#5198): read and refused as its [`text_wrap`] is.
pub(in crate::cmd::layout) fn text_markup(p: &Value) -> Result<Option<bool>, String> {
    match p.get("markup").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => crate::cmd::bool_value(v).map(Some).ok_or_else(|| "markup must be true or false".into()),
    }
}

/// What a `literal` given for an element that isn't a text is told (#5303).
pub(in crate::cmd::layout) const ONLY_TEXT_LITERAL: &str = "only text elements take literal";

/// A text's `literal` when given (#5303): read and refused as its [`text_wrap`] is.
pub(in crate::cmd::layout) fn text_literal(p: &Value) -> Result<Option<bool>, String> {
    match p.get("literal").filter(|v| !v.is_null()) {
        None => Ok(None),
        Some(v) => crate::cmd::bool_value(v).map(Some).ok_or_else(|| "literal must be true or false".into()),
    }
}

/// Says which marks in braces of the marked text `id` of the layout `li` aren't read, so they are
/// drawn as typed (#5198), when `p` gives its text or its markup.
pub(in crate::cmd::layout) fn say_marks_unread(s: &mut Session, li: usize, id: u32, p: &Value) {
    let Some(ElementKind::Text { text, markup: true, .. }) =
        s.project.layouts.get(li).and_then(|l| l.element(id)).map(|e| &e.kind).filter(|_| gives(p, "text") || gives(p, "markup"))
    else {
        return;
    };
    let unread = rustgis_map::layout::read_markup(text).unread;
    if unread.is_empty() {
        return;
    }
    // Named once each, five at most.
    let mut names: Vec<&str> = Vec::new();
    for mark in &unread {
        if !names.contains(&mark.as_str()) {
            names.push(mark);
        }
    }
    let more = if names.len() > 5 { ", …" } else { "" };
    names.truncate(5);
    let (n, marks) = (unread.len(), names.join(", "));
    let what =
        if n == 1 { "1 mark isn't read, so it is drawn as typed" } else { &format!("{n} marks aren't read, so they are drawn as typed") };
    s.notify(
        format!("{what}: {marks}{more} (a colour is {{color=#RRGGBB}}…{{/color}}; a size is {{size=8}}…{{/size}}, from 2 to 400 points)"),
        false,
    );
}

/// What a `valign`, `lineSpacing` or `case` given for an element that isn't a text is told.
pub(in crate::cmd::layout) const ONLY_TEXT_BLOCK: &str = "only text elements take a vertical alignment, line spacing or case";

/// Whether `p` gives a text's `valign`, `lineSpacing` or `case`: `null` is not given.
pub(in crate::cmd::layout) fn gives_text_block(p: &Value) -> bool {
    ["valign", "lineSpacing", "case"].iter().any(|k| gives(p, k))
}

/// A text's block alignment, line spacing and case from `p`, `current` where a key is not given
/// or null: `valign` and `case` a name as [`TextVAlign::from_name`] and [`TextCase::from_name`]
/// read it, `lineSpacing` a number (or a numeric string) from [`MIN_LINE_SPACING`] to
/// [`MAX_LINE_SPACING`]. Anything else is refused, so nothing changes, rather than drawn otherwise
/// than asked. The one reader of these keys: the commands and their capability check
/// (`command_uses_text_block`) both read them here.
pub(crate) fn text_block_settings(p: &Value, current: (TextVAlign, f64, TextCase)) -> Result<(TextVAlign, f64, TextCase), String> {
    let (mut valign, mut spacing, mut case) = current;
    if gives(p, "valign") {
        valign = ps(p, "valign").and_then(TextVAlign::from_name).ok_or("valign is top, middle or bottom")?;
    }
    if gives(p, "lineSpacing") {
        spacing = f(p, "lineSpacing")
            .filter(|v| (MIN_LINE_SPACING..=MAX_LINE_SPACING).contains(v))
            .ok_or("lineSpacing is a multiple of the usual line spacing, from 0.5 to 3")?;
    }
    if gives(p, "case") {
        case = ps(p, "case").and_then(TextCase::from_name).ok_or("case is none, upper or lower")?;
    }
    Ok((valign, spacing, case))
}

/// The keys a text's (#3690), scale bar's (#3633), north arrow's (#3645) or legend's (#3722) halo
/// is given by.
pub(crate) const HALO_KEYS: [&str; 3] = ["halo", "haloColor", "haloWidth"];

/// What halo keys given for an element that takes none are told.
pub(in crate::cmd::layout) const ONLY_HALO: &str =
    "only texts, scale bars, north arrows, legends and grids take a halo (a map frame's in its \"grid\" options)";

/// An element's halo from [`HALO_KEYS`] in `p` over `current`, its colour and width read as
/// `labels.style` reads a label's: ""/null the automatic colour, a width held to its range and
/// null the default one.
pub(in crate::cmd::layout) fn text_halo(p: &Value, current: TextHalo) -> Result<TextHalo, String> {
    let on = match p.get("halo") {
        None | Some(Value::Null) => current.on,
        Some(Value::Bool(on)) => *on,
        Some(_) => return Err("halo is true or false".into()),
    };
    let color = match p.get("haloColor") {
        None => current.color,
        Some(Value::Null) => None,
        Some(Value::String(c)) if c.trim().is_empty() => None,
        Some(v) => Some(v.as_str().and_then(Rgba::from_hex).ok_or("haloColor must be #RRGGBB or #RRGGBBAA")?),
    };
    let range = rustgis_map::symbology::HALO_WIDTH;
    let width = match p.get("haloWidth") {
        None => current.width,
        Some(Value::Null) => TEXT_HALO_PT,
        Some(_) => f(p, "haloWidth").ok_or("haloWidth must be a number of points, or null")?.clamp(*range.start(), *range.end()),
    };
    Ok(TextHalo { on, color, width, damaged: false })
}

/// What a text whose letters would have neither a fill nor an outline is told (#3459).
pub(in crate::cmd::layout) const NO_FILL_NEEDS_OUTLINE: &str =
    "a text with \"fill\": \"none\" needs an \"outline\", or its letters wouldn't show";

/// A text's outline and fill (#3459) from `"outline"` and `"fill"` in `p` over `current`, for a
/// text of `ink` and `size` points. An outline is an object of a `color` ("#RRGGBB" or
/// "#RRGGBBAA") and a `width` (points, 0.1 to 5), each kept when left out or null: a new one's
/// are the text's `ink` and 0.5 points; null takes it away. The fill is "solid", "none", "hatch"
/// or `{"hatch": {"angle", "spacing", "width"}}` ([`text_hatch`]); null is solid. Letters with
/// neither a fill nor an outline are refused, and so are hatch lines wider than their spacing.
pub(in crate::cmd::layout) fn text_outline_fill(
    p: &Value,
    (outline, fill): (Option<TextOutline>, TextFill),
    (ink, size): (Rgba, f64),
) -> Result<(Option<TextOutline>, TextFill), String> {
    let outline = match p.get("outline") {
        None => outline,
        Some(Value::Null) => None,
        Some(Value::Object(given)) => {
            if let Some(key) = given.keys().find(|k| !matches!(k.as_str(), "color" | "width")) {
                let shown: String = key.chars().take(40).map(|c| if c.is_control() { '?' } else { c }).collect();
                return Err(format!("a text's outline takes a color and a width, not \"{shown}\""));
            }
            let base = outline.unwrap_or(TextOutline::new(ink, TEXT_OUTLINE_PT));
            let color = match given.get("color").filter(|c| !c.is_null()) {
                None => base.color,
                Some(c) => c.as_str().and_then(Rgba::from_hex).ok_or("a text's outline color must be #RRGGBB or #RRGGBBAA")?,
            };
            let (lo, hi) = (*TEXT_OUTLINE_WIDTH.start(), *TEXT_OUTLINE_WIDTH.end());
            let width = match given.get("width").filter(|w| !w.is_null()) {
                None => base.width,
                Some(w) => {
                    w.as_f64().filter(|w| (lo..=hi).contains(w)).ok_or_else(|| format!("a text's outline width is {lo} to {hi} points"))?
                }
            };
            Some(TextOutline::new(color, width))
        }
        Some(_) => return Err("a text's outline is {\"color\", \"width\"}, or null for none".into()),
    };
    let fill = match p.get("fill") {
        None => fill.kept(),
        Some(Value::Null) => TextFill::Solid,
        Some(Value::Object(given)) => TextFill::Hatch(text_hatch(given, fill)?),
        Some(v) => v.as_str().and_then(TextFill::from_name).ok_or(TEXT_FILL_IS)?,
    };
    if fill == TextFill::None && outline.is_none() {
        return Err(NO_FILL_NEEDS_OUTLINE.into());
    }
    // Lines wider than their spacing would fill the letters: refused, naming the least spacing.
    if let TextFill::Hatch(h) = fill {
        let width = h.drawn(size).1;
        let spacing = h.spacing.unwrap_or(0.9 * size / 30.0).clamp(*TEXT_HATCH_SPACING.start(), *TEXT_HATCH_SPACING.end());
        if spacing < width {
            return Err(format!(
                "a text's hatch spacing of {} points is less than its {}-point lines, which would fill the letters: the smallest spacing is {} points",
                round2(spacing),
                round2(width),
                least_spacing(width)
            ));
        }
    }
    Ok((outline, fill))
}

/// What a fill that is none of a text's is told (#3459).
const TEXT_FILL_IS: &str = "a text's fill is \"solid\", \"none\", \"hatch\" or {\"hatch\": {\"angle\", \"spacing\", \"width\"}}";

/// A text's hatch (#3459) from `{"hatch": {"angle", "spacing", "width"}}` over its `current` fill:
/// each kept from a hatch it has when left out, and null brings back its default (level, and a
/// spacing and width in step with the text's size); `{"hatch": null}` is the default hatch. The
/// angle is degrees from the baseline, counter-clockwise, kept in 0 to 180; the spacing 0.1 to 20
/// points, the width 0.05 to 5.
fn text_hatch(given: &serde_json::Map<String, Value>, current: TextFill) -> Result<TextHatch, String> {
    let given = match (given.len(), given.get("hatch")) {
        (1, Some(Value::Object(h))) => h.clone(),
        (1, Some(Value::Null)) => return Ok(TextHatch::default()),
        _ => return Err(TEXT_FILL_IS.into()),
    };
    if let Some(key) = given.keys().find(|k| !matches!(k.as_str(), "angle" | "spacing" | "width")) {
        let shown: String = key.chars().take(40).map(|c| if c.is_control() { '?' } else { c }).collect();
        return Err(format!("a text's hatch takes an angle, a spacing and a width, not \"{shown}\""));
    }
    let base = match current {
        TextFill::Hatch(h) => h,
        _ => TextHatch::default(),
    };
    let points = |key: &str, range: &std::ops::RangeInclusive<f64>, set: Option<f64>| match given.get(key) {
        None => Ok(set),
        Some(Value::Null) => Ok(None),
        Some(v) => v.as_f64().filter(|v| range.contains(v)).map(Some).ok_or_else(|| {
            format!("a text's hatch {key} is {} to {} points, or null for one in step with its size", range.start(), range.end())
        }),
    };
    let angle = match given.get("angle") {
        None => base.angle,
        Some(Value::Null) => 0.0,
        Some(v) => TextHatch::turned(v.as_f64().filter(|a| a.is_finite()).ok_or("a text's hatch angle is a number of degrees")?),
    };
    Ok(TextHatch {
        angle,
        spacing: points("spacing", &TEXT_HATCH_SPACING, base.spacing)?,
        width: points("width", &TEXT_HATCH_WIDTH, base.width)?,
    })
}

/// `v` to two decimals, as a refusal names it.
fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// The least spacing in hundredths of a point that isn't under lines `width` wide: what a refused
/// spacing is told, so the figure given is one the command takes.
fn least_spacing(width: f64) -> f64 {
    let near = round2(width);
    if near >= width {
        return near;
    }
    let up = (width * 100.0).ceil() / 100.0;
    if up >= width { up } else { up + 0.01 }
}

/// What a `font` given for an element that draws no text of a chosen family is told.
pub(in crate::cmd::layout) const ONLY_TEXT_FONT: &str =
    "only text elements, north arrows, scale bars and legends take a font or a fallback";

/// Whether `p` gives a `font` or a `fallback`, which only text elements, north arrows,
/// scale bars and legends take.
pub(in crate::cmd::layout) fn gives_font(p: &Value) -> bool {
    ["font", "fallback"].iter().any(|k| p.get(*k).is_some_and(|v| !v.is_null()))
}

/// A text element's family from `font` and `fallback` in `p`, the current ones when not given:
/// `font` is "sans" or "serif" (#517), or an installed family's name (#762), kept as the font names
/// it where it is installed (its case), else as given. A named family is drawn in `fallback`
/// ("sans" or "serif") where it isn't installed: by default the one it has when it is named again,
/// else its own class (a serif's is the serif), else the sans.
pub(crate) fn text_font(p: &Value, current: (FontFamily, Option<String>)) -> Result<(FontFamily, Option<String>), String> {
    let fallback = match (ps(p, "fallback"), p.get("fallback").is_some_and(|v| !v.is_null())) {
        (Some(n), _) => Some(FontFamily::from_name(n).ok_or("fallback must be sans or serif")?),
        (None, true) => return Err("fallback must be sans or serif".into()),
        (None, false) => None,
    };
    let Some(font) = p.get("font").filter(|v| !v.is_null()) else {
        return match (fallback, current) {
            (Some(_), (_, None)) => Err("fallback goes with a font family's name".into()),
            (Some(f), (_, name)) => Ok((f, name)),
            (None, cur) => Ok(cur),
        };
    };
    let n = font.as_str().ok_or("font must be sans, serif or an installed font family's name")?;
    // Kept as a label's font is (trimmed, control characters out), then read as a generic name
    // or a family's.
    let name = rustgis_map::symbology::font_name(n).ok_or("font must be sans, serif or an installed font family's name")?;
    if let Some(generic) = FontFamily::from_name(&name) {
        return match fallback {
            Some(_) => Err("fallback goes with a font family's name, not sans or serif".into()),
            None => Ok((generic, None)),
        };
    }
    let installed = installed_family(&name);
    let kept = installed.map_or(name, |f| f.name.clone());
    let fallback = fallback.unwrap_or_else(|| default_fallback(installed, &kept, &current));
    Ok((fallback, Some(kept)))
}

/// The installed family named `name` (in any case, as the index compares names): none while the
/// app is still indexing them (a command runs on its interface thread, which mustn't wait).
pub(in crate::cmd::layout) fn installed_family(name: &str) -> Option<&'static rustgis_render::families::Family> {
    use rustgis_render::families;
    families::available()?.get(usize::from(families::find_ready(name)?))
}

/// Whether the face of `family` a text in `style` (bold, italic) draws in can be read (a file past
/// the size RustGIS reads, or a damaged one, can't): that face only, read once and kept, as
/// drawing it would.
pub(in crate::cmd::layout) fn readable(family: &rustgis_render::families::Family, (bold, italic): (bool, bool)) -> bool {
    use rustgis_render::families;
    families::pick(family, bold, italic).and_then(|(face, _)| families::bytes(face)).is_some()
}

/// A named family's fallback when none is given: the one it has when it is named again, else its
/// own class (a serif's is the serif), else, where the family isn't known (not installed, or
/// the fonts not indexed yet), a name that says "Serif" without "Sans" (Noto Serif), else the
/// sans.
pub(in crate::cmd::layout) fn default_fallback(
    installed: Option<&rustgis_render::families::Family>,
    name: &str,
    current: &(FontFamily, Option<String>),
) -> FontFamily {
    if current.1.as_deref().is_some_and(|c| c.eq_ignore_ascii_case(name)) {
        return current.0;
    }
    let lower = name.to_lowercase();
    match installed {
        Some(f) if f.serif => FontFamily::Serif,
        None if lower.contains("serif") && !lower.contains("sans") => FontFamily::Serif,
        _ => FontFamily::Sans,
    }
}

/// The faces a text draws in, as (bold, italic): its own, or with `markup` those of its parts
/// (#5198).
pub(in crate::cmd::layout) fn text_faces(text: &str, markup: bool, (bold, italic): (bool, bool)) -> Vec<(bool, bool)> {
    let marked = if markup { rustgis_map::layout::read_markup(text).faces(bold, italic) } else { Vec::new() };
    if marked.is_empty() { vec![(bold, italic)] } else { marked }
}

/// What a text is told when it isn't drawn as asked: a named family this computer hasn't is drawn
/// in its fallback, and a serif asked for where none is installed (the web app, a bare Linux box)
/// in the sans, so an export never differs from what was asked unsaid. While the app is still
/// indexing the installed fonts (its first seconds), a family named with no `fallback` given is
/// told that its fallback came from its name, not the font.
pub(in crate::cmd::layout) fn font_warning(
    font: FontFamily,
    name: Option<&str>,
    fallback_given: bool,
    style: (bool, bool),
) -> Option<String> {
    let serif = rustgis_render::fonts::serif_available();
    let drawn = if font == FontFamily::Serif && serif { "serif" } else { "sans-serif" };
    let indexed = rustgis_render::families::available().is_some();
    match name {
        Some(n) if !indexed && !fallback_given => Some(format!(
            "the installed fonts are still being read, so {n}'s fallback ({drawn}) comes from its name, not the font: give \"fallback\" to choose it"
        )),
        // Installed, but its face can't be loaded (a file too large or damaged, or past the font
        // bytes RustGIS keeps in a session): drawn in its fallback too.
        Some(n) if indexed && installed_family(n).is_some_and(|f| !readable(f, style)) => Some(format!(
            "{n} is installed but its font can't be loaded (a file too large or damaged, or past the fonts RustGIS keeps in memory), so the text is drawn in the {drawn}"
        )),
        Some(n) if indexed && rustgis_render::families::find_ready(n).is_none() => {
            Some(format!("{n} is not installed on this computer, so the text is drawn in the {drawn}"))
        }
        Some(_) => None,
        None => {
            (font == FontFamily::Serif && !serif).then(|| "no serif font is installed here, so the text is drawn in the sans-serif".into())
        }
    }
}

/// Omitted keeps the current boundary, null clears it, an array replaces it.
pub(super) fn flow_change(p: &Value, text: bool) -> Result<Option<Option<rustgis_map::layout::FlowPolygon>>, String> {
    let Some(value) = p.get("flowPolygon") else { return Ok(None) };
    if !text {
        return Err("only text elements take flowPolygon".into());
    }
    if value.is_null() {
        return Ok(Some(None));
    }
    serde::Deserialize::deserialize(value).map(|ring| Some(Some(ring))).map_err(|e| format!("invalid flowPolygon: {e}"))
}
