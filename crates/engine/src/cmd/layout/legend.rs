//! Legends and colorbars.

use super::*;
use crate::notice_text::NoticeText;
use rustgis_map::layout::LEGEND_LEVEL_SIZE;
use std::collections::HashSet;

pub(in crate::cmd::layout) const ONLY_LEGEND_COLUMNS: &str = "only legends have columns";
/// A legend's layer names given to another element.
pub(in crate::cmd::layout) const ONLY_LEGEND_NAMES: &str = "only legends take showLayerNames";
pub(in crate::cmd::layout) const ONLY_LEGEND_COUNTS: &str = "only legends take showCounts";
/// A legend's order of layers given to another element.
pub(in crate::cmd::layout) const ONLY_LEGEND_ORDER: &str = "only legends take layerOrder";
/// The layers a legend starts its columns at, given to another element.
pub(in crate::cmd::layout) const ONLY_LEGEND_BREAKS: &str = "only legends take columnBreaks";
/// A fit given to an element that is neither a legend nor a scale bar, each of which reads `fit`
/// as its own.
pub(in crate::cmd::layout) const ONLY_FIT: &str = "only legends and scale bars take fit";
/// Refuse the optional no-data key on an element that cannot display it.
pub(in crate::cmd::layout) const ONLY_LEGEND_NO_DATA: &str = "only legends take showNoData";
pub(in crate::cmd::layout) const ONLY_LEGEND_LABELS: &str = "only legends label layers";
/// A legend's headings given to another element (#5196).
pub(in crate::cmd::layout) const ONLY_LEGEND_HEADINGS: &str = "only legends take headings";

/// A box sized to its content, less the padding again, can come out a rounding error short of it:
/// that still fits.
pub(in crate::cmd::layout) const LEGEND_FIT_MM: f64 = 1e-6;

/// Whether a legend's rows `(w, h)` in mm are wider and taller than their room: none are when it
/// has no rows, in a box shorter than its title too.
pub(in crate::cmd::layout) fn overflows((w, h): (f64, f64), (room_w, room_h): (f64, f64)) -> (bool, bool) {
    (h > 0.0 && w > room_w + LEGEND_FIT_MM, h > 0.0 && h > room_h + LEGEND_FIT_MM)
}

/// What a legend drawn in `columns` columns loses in its box when its rows are `too_wide` or
/// `too_tall` for it, each said once. A manual legend says it as it always has; a fit that still
/// leaves them out says what it tried: the smallest text, the most columns its box takes across,
/// or both. One column that is only too narrow leaves nothing out: a long label is drawn past the
/// box, and that is said.
pub(in crate::cmd::layout) fn legend_fit_warnings(fit: LegendFit, columns: usize, (too_wide, too_tall): (bool, bool)) -> Vec<String> {
    let smallest = LAYOUT_TEXT_SIZE.start();
    let across = if columns == 1 { "one column".to_string() } else { format!("{columns} columns") };
    let even = match fit.kept() {
        LegendFit::AdjustSize => format!(" even with its text shrunk to {smallest} points"),
        LegendFit::AdjustColumns => format!(" even in {across}"),
        LegendFit::AdjustColumnsAndSize => format!(" even in {across} with its text shrunk to {smallest} points"),
        LegendFit::Manual | LegendFit::Invalid => String::new(),
    };
    let mut said = Vec::new();
    if columns > 1 {
        // Its columns close up rather than leave one out.
        if too_wide {
            said.push(format!(
                "the legend's columns are wider than its box{even}: they close up, long labels run into the next, and the last column's past the box"
            ));
        }
        if too_tall {
            said.push(format!("the legend lists more than fits its box{even}: its last rows are left out"));
        }
    } else if too_tall {
        said.push(format!("the legend lists more than fits its box{even}: its last rows or the ends of long labels are left out"));
    } else if too_wide {
        said.push(format!("the legend lists more than fits its box's width{even}: the ends of long labels run past it"));
    }
    said
}

/// What a legend of `map` can't key, or keys only in part, for the rasters it shows by classes
/// (#1679), those `exclude` leaves out aside: one warning a kind, with how many and their names.
/// A colour table over more values than a legend can list (over 256, or not whole numbers) gives
/// no class and no key; classes taken from an overview's statistics (a COG read in place), or from
/// a sample of a large raster under a mask, can miss a rare one the map draws, unless
/// `all_classes` lists every class of the renderer.
pub(in crate::cmd::layout) fn raster_key_notices(map: &Map, exclude: &[String], all_classes: bool) -> Vec<String> {
    let shown: Vec<(&str, &rustgis_map::RasterLayer)> = map
        .layers
        .iter()
        .filter(|l| map.shows(l) && !exclude.iter().any(|n| n.eq_ignore_ascii_case(&l.name)))
        .filter_map(|l| Some((l.name.as_str(), l.raster.as_ref()?)))
        .collect();
    let names = |kind: &dyn Fn(&rustgis_map::RasterLayer) -> bool| -> Vec<&str> {
        shown.iter().filter(|(_, r)| kind(r)).map(|(n, _)| *n).collect()
    };
    let unlisted = names(&rustgis_map::RasterLayer::classes_unknown);
    let reduced = names(&|r| r.classes_from_overview(all_classes));
    let sampled = names(&|r| r.classes_from_sample(all_classes));
    let mut said = Vec::new();
    if !unlisted.is_empty() {
        said.push(format!(
            "{} raster(s) drawn by a colour table over more values than a legend can list (over 256, or not whole numbers) have no key in the legend: {}",
            unlisted.len(),
            unlisted.join(", ")
        ));
    }
    if !reduced.is_empty() {
        said.push(format!(
            "{} raster(s) drawn by classes were read through an overview, so the legend lists the classes found there and may miss a rare one the map draws: {}",
            reduced.len(),
            reduced.join(", ")
        ));
    }
    if !sampled.is_empty() {
        said.push(format!(
            "{} raster(s) drawn by classes under a mask have more cells than their masked statistics read, so the legend lists the classes of a sample and may miss a rare one the map draws: {}",
            sampled.len(),
            sampled.join(", ")
        ));
    }
    said
}

/// Says, a kind once, what the legend `id` of the layout `li` can't key ([`raster_key_notices`]),
/// as `layout.publication` does for its own: for a legend added, or told what it leaves out or
/// whether it lists every class.
pub(in crate::cmd::layout) fn say_raster_keys(s: &mut Session, li: usize, id: u32) {
    let Some(l) = s.project.layouts.get(li) else { return };
    let Some(ElementKind::Legend { frame, exclude, all_classes, .. }) = l.element(id).map(|e| &e.kind) else { return };
    let said = l.frame_shows(&s.project.maps, *frame).map(|m| raster_key_notices(&m, exclude, *all_classes));
    for said in said.unwrap_or_default() {
        s.warn(said);
    }
}

/// Whether the legend `id` of the layout `li`, `added` or updated with `p`, says what it loses in its
/// box (#2581): the one rule `layout.addElement` and `layout.update` both take. Told when it is given
/// what sets what it needs of its box (its columns, its missing-value row, its fit, its layer names,
/// its title, which wraps to the box and takes the rows' room (#3129), or its text size, `null`
/// included, which gives the default back) or labels (text chosen for the box), and when it is added
/// or its box or what it lists changes. A move changes neither. For a legend of one column, set by
/// hand at the usual text size, those last don't tell it when its frame shows a layer read in place,
/// which telling reads whole: its export says it.
pub(in crate::cmd::layout) fn tells_legend_fit(s: &Session, li: usize, id: u32, p: &Value, added: bool) -> bool {
    let Some(l) = s.project.layouts.get(li) else { return false };
    let Some(ElementKind::Legend { frame, columns, column_breaks, one_row, text_size, fit, .. }) = l.element(id).map(|e| &e.kind) else {
        return false;
    };
    let given = |k: &str| p.get(k).is_some_and(|v| !v.is_null());
    ["columns", "showNoData", "labels", "classLabels", "hiddenClasses", "patches", "fit", "showLayerNames", "showCounts", "title", "subtitle", "sizes", "oneRow"]
        .iter()
        .chain(&["headings", "classDetails"])
        .any(|k| given(k))
        || given("patchWidth")
        || given("patchHeight")
        || given("wrapWidth")
        || LEGEND_SCALING_KEYS.iter().any(|k| p.get(*k).is_some())
        // A weight changes how wide the rows are, a size how tall too; `null` too, which gives a level
        // its own.
        || LEGEND_LEVEL_KEYS.iter().any(|(bold, _, size)| p.get(*bold).is_some() || p.get(*size).is_some())
        || super::text::gives_font(p)
        || p.get("textSize").is_some()
        || given("columnBreaks")
        || (added || ["w", "h", "allClasses", "hideOther", "exclude", "layerOrder"].iter().any(|k| given(k)))
            && (*columns > 1
                || *one_row
                || !column_breaks.is_empty()
                || *text_size != rustgis_map::layout::LEGEND_TEXT_PT
                || fit.kept() != LegendFit::Manual
                || !shows_layer_in_place(s, l, *frame))
}

/// Whether the frame `frame` of `l` shows a map with a layer read in place in chunks, which a
/// legend's rows are found by reading whole.
fn shows_layer_in_place(s: &Session, l: &rustgis_map::layout::Layout, frame: u32) -> bool {
    let Some(ElementKind::MapFrame { map, .. }) = l.element(frame).map(|f| &f.kind) else { return false };
    s.project
        .maps
        .iter()
        .find(|m| m.is_called(map))
        .is_some_and(|m| m.layers.iter().any(|layer| layer.source.as_ref().and_then(|src| src.chunk_source()).is_some()))
}

/// Says what a legend's headings name that it doesn't show under them (#5196), the first ten.
fn say_unshown(say: &mut Said, unshown: &[String]) {
    if unshown.is_empty() {
        return;
    }
    let more = unshown.len().saturating_sub(10);
    let mut said = unshown.iter().take(10).cloned().collect::<Vec<_>>().join("; ");
    if more > 0 {
        said.push_str(&format!("; and {more} more"));
    }
    say.warn(format!("the legend's headings name what it doesn't show under them, so they leave it out: {said}"));
}

/// Says what a legend loses in its box, as `layout.publication` does for its own, or that it can't
/// tell; and what its headings name that it doesn't show under them (#5196).
///
/// The desktop's layout view has it done with the page's drawing, off its thread
/// ([`super::checks`]); elsewhere it runs within the `layout.addElement` or `layout.update` that
/// changed the legend. As before #4495, it classes every row the
/// frame's layers draw and reads a layer read in place whole; on the frame's ground it also
/// tests each row's shape for a turned frame or one that cuts a layer. A frame holding a layer
/// whole ([`rustgis_map::Layer::on_ground_whole`]) needs no test of its shapes, only one look at
/// each row for a place (to its first), made once per geometry revision and kept until the
/// geometry changes; a layer with a row that has none is tested as a cut one is. In a release
/// build, on two million points of three classes, the test added about 60 ms to the classing's
/// 66 for a turned frame cutting the layer, and nothing for a frame holding it before that look
/// was added; the look's cost has not been measured. A manual legend is measured in its own
/// columns at its own size; a fitted one by the drawing's own fit
/// ([`crate::render::layout::legend_fitted_mm`]), in the room its wrapped title leaves, so it says
/// nothing when the page draws it whole and what it tried when it can't.
pub(in crate::cmd::layout) fn say_legend_fit(s: &mut Session, li: usize, id: u32) {
    super::checks::say(s, li, id, ElementCheck::LegendFit);
}

/// What a legend's headings name that it doesn't show under them (#5196), alone: said when what a
/// legend with headings lists is changed, which [`tells_legend_fit`] needn't cover. It builds the
/// legend's rows, as the fit's check does; a move or a change of its look doesn't call it.
pub(in crate::cmd::layout) fn say_legend_headings(s: &mut Session, li: usize, id: u32) {
    super::checks::say(s, li, id, ElementCheck::LegendHeadings);
}

/// [`say_legend_fit`] for legend `id` of `l`, its frame showing one of `maps`, or with `whole`
/// false its headings' notice alone. It fetches no legend picture, as the commands that say it
/// don't declare the network: one not held yet isn't measured.
pub(in crate::cmd::layout) fn check_legend(l: &Layout, maps: &mut [Map], id: u32, whole: bool, say: &mut Said) {
    crate::render::layout::held_pictures(|| check_legend_held(l, maps, id, whole, say));
}

fn check_legend_held(l: &Layout, maps: &mut [Map], id: u32, whole: bool, say: &mut Said) {
    let Some(e) = l.element(id) else { return };
    let ElementKind::Legend {
        frame,
        title,
        all_classes,
        hide_other,
        show_no_data,
        exclude,
        layer_order,
        column_breaks,
        one_row,
        columns,
        labels,
        text_size,
        fit,
        show_layer_names,
        class_labels,
        hidden_classes,
        headings,
        class_details,
        patches,
        show_counts,
        subtitle,
        sizes,
        patch_width,
        patch_height,
        scaling,
        wrap_width,
        font,
        font_name,
        styles,
        ..
    } = &e.kind
    else {
        return;
    };
    // The frame as the page draws it, for the ground its legend lists (#4495).
    let frame_element = l.element(*frame).cloned();
    let shown = match l.element(*frame).map(|f| &f.kind) {
        Some(ElementKind::MapFrame { map, center, scale, .. }) => Some((map.clone(), *center, *scale)),
        _ => None,
    };
    // The title wraps to the box (#3129) less the row a subtitle takes under it (#3522): the rows
    // have what is left.
    let subtitle_mm = crate::render::layout::legend_head_mm("", subtitle, *text_size);
    let head = crate::render::layout::legend_title_block_in_mm(
        title,
        (e.w, e.h - subtitle_mm),
        *text_size,
        ((*font, font_name.as_deref()), styles.title),
    ) + subtitle_mm;
    let room = (e.w, e.h - head);
    let (all_classes, hide_other, show_no_data, exclude, columns, labels, text_size) =
        (*all_classes, *hide_other, *show_no_data, exclude.clone(), *columns, labels.clone(), *text_size);
    let (fit, layer_names, class_labels, hidden_classes, patches) =
        (fit.kept(), show_layer_names.shown(), class_labels.clone(), hidden_classes.clone(), patches.clone());
    let show_counts = show_counts.shown();
    let layer_order = layer_order.clone();
    let column_breaks = column_breaks.clone();
    let sizes = *sizes;
    let (patch, scaling) = ((*patch_width, *patch_height), *scaling);
    let (font, font_name) = (*font, font_name.clone());
    let styles = *styles;
    let wrap = *wrap_width;
    let one_row = *one_row;
    let (headings, class_details) = (headings.list.clone(), class_details.clone());
    let found = shown.and_then(|(name, center, scale)| Some((maps.iter_mut().find(|m| m.is_called(&name))?, center, scale)));
    let Some((map, center, scale)) = found else {
        if whole {
            say.warn("the legend's frame shows no map of this project, so the legend lists nothing");
        }
        // Listing nothing, it shows nothing its headings name.
        say_unshown(say, &crate::render::layout::legend_headings_named(&headings));
        return;
    };
    let at = crate::render::layout::frame_render_scale(map, center, scale);
    // What the frame shows, as the page lists it (#4495).
    let ground = frame_element.and_then(|f| crate::render::layout::frame_ground(map, &f));
    let asked = crate::render::layout::LegendAsked {
        all_classes,
        hide_other,
        show_no_data,
        layer_names,
        text_size,
        exclude: &exclude,
        layer_order: &layer_order,
        column_breaks: &column_breaks,
        one_row,
        labels: &labels,
        class_labels: &class_labels,
        hidden_classes: &hidden_classes,
        headings: &headings,
        class_details: Some(&class_details),
        patches: &patches,
        show_counts,
        sizes,
        patch,
        scaling,
        font: (font, font_name.as_deref()),
        styles,
        wrap,
        ground: ground.as_ref(),
    };
    const UNCHECKED: &str = "a layer's source couldn't be read through, so the legend's fit in its box wasn't checked; exporting says why";
    // Its headings' notice alone comes from its rows: nothing measured or fitted (#5196).
    if !whole {
        match crate::render::layout::legend_headings_unshown(map, at, &asked) {
            Some(unshown) => say_unshown(say, &unshown),
            None => say.warn(UNCHECKED),
        }
        return;
    }
    // Broken into columns or in one row, how many it draws is the drawing's to say. Measured in the
    // room its rows have, as the drawing splits a heading's block taller than that (#5196).
    let measured = if fit == LegendFit::Manual && column_breaks.is_empty() && !one_row {
        let n = rustgis_map::layout::legend_columns_in_range(columns);
        crate::render::layout::legend_size_asked_unshown_mm(map, at, &asked, n, room.1)
            .map(|(size, unshown)| ((n, overflows(size, room)), unshown))
    } else {
        crate::render::layout::legend_fitted_unshown_mm(map, at, &asked, (columns, fit), room)
            .map(|(f, unshown)| ((f.columns, (f.too_wide, f.too_tall)), unshown))
    };
    // What the headings name and the legend doesn't show, from the same pass (#5196).
    let (measured, unshown) = measured.map_or((None, Vec::new()), |(m, unshown)| (Some(m), unshown));
    say_unshown(say, &unshown);
    let Some((drawn, verdict)) = measured else {
        say.warn(UNCHECKED);
        return;
    };
    for said in legend_fit_warnings(fit, drawn, verdict) {
        say.warn(said);
    }
}

/// The legend names one unfitted-legends notice joins, in bytes: each name carries its rows-left-out
/// detail, so ten long-named legends would pass the 8 KiB a notice shows before it is cut (and the
/// 16 KiB past which it is omitted whole). The rest are counted, as a legend's own groups are.
const NOTICE_NAMES_BYTES: usize = 4 * 1024;

/// Says what the legends an export drew lose in their boxes
/// ([`rustgis_render::layout::unfitted_legends`]), in the words setting them gave
/// ([`legend_fit_warnings`]), as a loss where rows are left out: a legend can stop fitting after it
/// is set, as when a layer is added to its map. One notice a reason, with how many legends it is
/// true of and which, by name (shortened, as [`crate::project::short_name`] does) and id, the first
/// ten that fit [`NOTICE_NAMES_BYTES`], as a scale bar's notices count theirs; a legend that left
/// rows out also says how many, and of which layer or heading ([`dropped_rows_said`], #5508).
pub(in crate::cmd::layout) fn say_unfitted_legends(s: &mut Session, unfitted: &[rustgis_render::layout::UnfittedLegend]) {
    let listed: Vec<_> = unfitted.iter().map(|l| (None, l.clone())).collect();
    say_unfitted_legends_in(s, &listed);
}

/// [`say_unfitted_legends`] of legends each in the layout it names (by its index and name), when
/// one does: a report draws several layouts, whose legends' ids can be the same, and names each
/// legend's layout (shortened as its name is), `"Legend" (3) in "Atlas"`. A legend is the same
/// legend by its layout's index and its id: listed again (another page of a series), it is named and
/// counted once under each reason.
pub(in crate::cmd) fn say_unfitted_legends_in(
    s: &mut Session,
    unfitted: &[(Option<(usize, String)>, rustgis_render::layout::UnfittedLegend)],
) {
    // Each reason, in the order first met, and whether it left rows out, with the legends it is
    // true of, each once.
    let mut said: Vec<(String, bool, Vec<((Option<usize>, u32), String)>)> = Vec::new();
    for (layout, l) in unfitted {
        let mut named = format!("\"{}\" ({})", crate::project::short_name(&l.name), l.id);
        if let Some((_, layout)) = layout {
            named.push_str(&format!(" in \"{}\"", crate::project::short_name(layout)));
        }
        let legend = (layout.as_ref().map(|(li, _)| *li), l.id);
        // Rows left out are what a legend too tall says; one too wide draws them all.
        let left_out = legend_fit_warnings(l.fit, l.columns, (false, l.too_tall));
        for reason in legend_fit_warnings(l.fit, l.columns, (l.too_wide, l.too_tall)) {
            let cut = left_out.contains(&reason);
            // The rows it left out, counted by layer, as its name says them (#5508).
            let named = if cut {
                let rows = dropped_rows_said(&l.left_out);
                if rows.is_empty() { named.clone() } else { format!("{named} [{rows}]") }
            } else {
                named.clone()
            };
            match said.iter_mut().find(|(r, ..)| *r == reason) {
                Some((.., legends)) if legends.iter().any(|(at, _)| *at == legend) => {}
                Some((.., legends)) => legends.push((legend, named)),
                None => said.push((reason, cut, vec![(legend, named)])),
            }
        }
    }
    for (reason, cut, legends) in said {
        let n = legends.len();
        // The names listed stay within what a notice can show: it is cut at 8 KiB and omitted
        // whole past 16 KiB, so the join stops at a byte budget and counts the rest, as the
        // rows' groups do.
        let mut names = String::new();
        let mut shown = 0;
        for (_, named) in legends.iter().take(10) {
            if shown > 0 && names.len() + named.len() + 2 > NOTICE_NAMES_BYTES {
                break;
            }
            if shown > 0 {
                names.push_str(", ");
            }
            names.push_str(named);
            shown += 1;
        }
        if n > shown {
            names.push_str(&format!(" and {} more", n - shown));
        }
        let notice = if n == 1 { format!("Legend {names}: {reason}") } else { format!("{n} legends ({names}): {reason}") };
        if cut {
            s.notify_loss(rustgis_data::loss::LossCode::ChangedCut, notice.into());
        } else {
            s.warn(notice);
        }
    }
}

/// What the rows a legend left out say of themselves (#5508): how many, and of which layer or
/// heading, in the order first met — `85 rows of "zones"`, `1 row of heading "Water"`, or
/// `85 rows: 60 of "zones", 25 rows`.
fn dropped_rows_said(left_out: &[(rustgis_render::layout::LeftOutOf, usize)]) -> String {
    use rustgis_render::layout::LeftOutOf;
    let total: usize = left_out.iter().map(|(_, n)| *n).sum();
    if total == 0 {
        return String::new();
    }
    let rows = |n: usize| if n == 1 { "1 row".to_string() } else { format!("{n} rows") };
    // Nothing for a layer without a name.
    let of = |of: &LeftOutOf| match of {
        LeftOutOf::Layer(name) if name.is_empty() => String::new(),
        LeftOutOf::Layer(name) => format!(" of \"{}\"", crate::project::short_name(name)),
        LeftOutOf::Heading(text) => format!(" of heading \"{}\"", crate::project::short_name(text)),
    };
    if let [(owner, n)] = left_out {
        return format!("{}{}", rows(*n), of(owner));
    }
    let mut parts: Vec<String> = left_out
        .iter()
        .take(10)
        .map(|(owner, n)| {
            let of = of(owner);
            if of.is_empty() { rows(*n) } else { format!("{n}{of}") }
        })
        .collect();
    if left_out.len() > 10 {
        parts.push(format!("and {} more layers or headings", left_out.len() - 10));
    }
    format!("{}: {}", rows(total), parts.join(", "))
}

/// What a scale bar is given that changes its labels (#2581): its text size (`null` included, which
/// gives the default back), its units and divisions, which change what they say, and its details,
/// which change its rows, its labels and the room they have (`null` included: a unit label given
/// back is its abbreviation again), and the font they are measured in.
pub(in crate::cmd::layout) const BAR_FIT_KEYS: [&str; 13] = [
    "textSize",
    "units",
    "divisions",
    "subdivisions",
    "divisionsBeforeZero",
    "labelPosition",
    "unitLabel",
    "unitLabelPosition",
    "decimals",
    "fit",
    "divisionValue",
    "font",
    "fallback",
];

/// What a legend given a font is told when it isn't drawn as asked: its labels are regular, and
/// its title and the names over its classes bold, so both faces are looked at.
pub(in crate::cmd::layout) fn legend_font_warning(
    font: rustgis_map::layout::FontFamily,
    name: Option<&str>,
    fallback_given: bool,
) -> Option<String> {
    [false, true].into_iter().find_map(|bold| super::text::font_warning(font, name, fallback_given, (bold, false)))
}

/// The `"columns"` a legend is given, refused outside 1 to [`MAX_LEGEND_COLUMNS`]: the one reader
/// the commands and the `layout-legend-fit` capability check share.
pub(crate) fn legend_columns_param(p: &Value) -> Result<Option<usize>, String> {
    let Some(v) = p.get("columns").filter(|v| !v.is_null()) else { return Ok(None) };
    v.as_u64()
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| (1..=MAX_LEGEND_COLUMNS).contains(n))
        .map(Some)
        .ok_or_else(|| format!("columns is a whole number from 1 to {MAX_LEGEND_COLUMNS}"))
}

/// The `"fit"` a legend is given, by name in any case: the one reader the commands and the
/// `layout-legend-fit` capability check share. A scale bar reads its own `fit` (`restyle`).
pub(crate) fn legend_fit_param(p: &Value) -> Result<Option<LegendFit>, String> {
    given_choice(p, "fit", LegendFit::from_name, "manual, adjustSize, adjustColumns or adjustColumnsAndSize")
}

/// The `"showLayerNames"` a legend is given, `true` or `false` only (`null` is not given): the one
/// reader the commands and the `layout-legend-fit` capability check share.
pub(crate) fn legend_names_param(p: &Value) -> Result<Option<bool>, String> {
    match p.get("showLayerNames") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(shown)) => Ok(Some(*shown)),
        Some(_) => Err("showLayerNames is true or false".into()),
    }
}

/// The refusal for `oneRow` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_ONE_ROW: &str = "only legends take oneRow";

/// The `"oneRow"` a legend is given, `true` or `false` only (`null` is not given): the one reader
/// the commands and the `layout-legend-one-row` capability check share.
pub(crate) fn legend_one_row_param(p: &Value) -> Result<Option<bool>, String> {
    match p.get("oneRow") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(one)) => Ok(Some(*one)),
        Some(_) => Err("oneRow is true or false".into()),
    }
}

/// The refusal for `subtitle` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_SUBTITLE: &str = "only legends take subtitle";

/// The `"subtitle"` a legend is given (#3324), text within its limit, `""` for none (`null` is not
/// given): the one reader the commands and the `layout-legend-subtitle` capability check share.
pub(crate) fn legend_subtitle_param(p: &Value) -> Result<Option<String>, String> {
    given_name(p, "subtitle", "text")?
        .map(|t| crate::cmd::within("subtitle", "a legend's subtitle", t, rustgis_map::layout::MAX_LEGEND_SUBTITLE_CHARS))
        .transpose()
}

/// The refusal for `patchWidth` and `patchHeight` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_PATCH_WIDTH: &str = "only legends take patchWidth";
pub(in crate::cmd::layout) const ONLY_LEGEND_PATCH_HEIGHT: &str = "only legends take patchHeight";

/// The `"patchWidth"` a legend is given (#3559), in points at the default text size, 4 to 100
/// (`null` is not given): the one reader the commands and the `layout-legend-patch-size`
/// capability check share.
pub(crate) fn legend_patch_width_param(p: &Value) -> Result<Option<f64>, String> {
    patch_param(p, "patchWidth", &rustgis_map::layout::LEGEND_PATCH_WIDTH_RANGE)
}

/// The `"patchHeight"` a legend is given, 3 to 100: see [`legend_patch_width_param`].
pub(crate) fn legend_patch_height_param(p: &Value) -> Result<Option<f64>, String> {
    patch_param(p, "patchHeight", &rustgis_map::layout::LEGEND_PATCH_HEIGHT_RANGE)
}

fn patch_param(p: &Value, key: &str, range: &std::ops::RangeInclusive<f64>) -> Result<Option<f64>, String> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_f64()
            .filter(|v| range.contains(v))
            .map(Some)
            .ok_or_else(|| format!("{key} is a number of points, {} to {}", range.start(), range.end())),
    }
}

/// The refusal for `patchShape` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_PATCH_SHAPE: &str = "only legends take patchShape";

/// The `"patchShape"` a legend is given (#3835), a name (`null` is not given): the one reader the
/// commands and the `layout-legend-patch-shape` capability check share.
pub(crate) fn legend_patch_shape_param(p: &Value) -> Result<Option<LegendPatchShape>, String> {
    given_choice(p, "patchShape", LegendPatchShape::from_name, "rectangle, rounded or circle")
}

/// The refusal for `linePatch` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_LINE_PATCH: &str = "only legends take linePatch";

/// The `"linePatch"` a legend is given (#3736), a name (`null` is not given): the one reader the
/// commands and the `layout-legend-line-patch` capability check share.
pub(crate) fn legend_line_patch_param(p: &Value) -> Result<Option<LegendLinePatch>, String> {
    given_choice(p, "linePatch", LegendLinePatch::from_name, "zigzag or straight")
}

/// What sizes a legend's point symbols and spaces its rows (#3736).
pub(crate) const LEGEND_SCALING_KEYS: [&str; 3] = ["pointSymbols", "pointScale", "rowGap"];

/// The refusal for the first of [`LEGEND_SCALING_KEYS`] given to an element other than a legend.
pub(in crate::cmd::layout) fn only_legend_scaling(p: &Value) -> Result<(), String> {
    LEGEND_SCALING_KEYS.iter().find(|k| gives(p, k)).map_or(Ok(()), |k| Err(format!("only legends take {k}")))
}

/// A legend's scaling from [`LEGEND_SCALING_KEYS`] in `p` over `current`, `null` giving a key's
/// default back: the one reader the commands and the `layout-legend-scaling` capability check share.
pub(crate) fn legend_scaling_param(p: &Value, current: LegendScaling) -> Result<LegendScaling, String> {
    let times = |key: &str, of: &str, range: std::ops::RangeInclusive<f64>, current: f64| match p.get(key) {
        None => Ok(current),
        Some(Value::Null) => Ok(1.0),
        Some(v) => v
            .as_f64()
            .filter(|v| range.contains(v))
            .ok_or_else(|| format!("{key} is a number of times {of}, {} to {}", range.start(), range.end())),
    };
    let from = |name: &str| match name.trim().to_ascii_lowercase().as_str() {
        "map" => Some(false),
        "text" => Some(true),
        _ => None,
    };
    let with_text = given_choice(p, "pointSymbols", from, "map or text")?;
    Ok(LegendScaling {
        points_with_text: with_text.unwrap_or(p.get("pointSymbols").is_none() && current.points_with_text),
        point_scale: times("pointScale", "the point symbols' size", LEGEND_POINT_SCALE, current.point_scale)?,
        row_gap: times("rowGap", "the usual row spacing", LEGEND_ROW_GAP, current.row_gap)?,
        ..current
    })
}

/// The refusal for `wrapWidth` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_WRAP_WIDTH: &str = "only legends take wrapWidth";

/// The `"wrapWidth"` a legend is given (#3854), in mm, `Some(None)` for 0, which turns it off
/// (`null` is not given): the one reader the commands and the `layout-legend-wrap` capability
/// check share.
pub(crate) fn legend_wrap_width_param(p: &Value) -> Result<Option<Option<f64>>, String> {
    let range = rustgis_map::layout::LEGEND_WRAP_RANGE;
    match p.get("wrapWidth") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => match v.as_f64() {
            Some(0.0) => Ok(Some(None)),
            Some(w) if range.contains(&w) => Ok(Some(Some(w))),
            _ => Err(format!("wrapWidth is a number of mm, {} to {}, or 0 for none", range.start(), range.end())),
        },
    }
}

/// The keys a legend's levels of text are styled by (#3676): each one's weight, colour and size,
/// in the order of [`LegendStyles`]. `ElementKind::null_resets` lists each of them too, which the
/// locked legend's test holds it to.
pub(crate) const LEGEND_LEVEL_KEYS: [(&str, &str, &str); 3] = [
    ("titleBold", "titleColor", "titleSizeFactor"),
    ("layerNameBold", "layerNameColor", "layerNameSizeFactor"),
    ("labelBold", "labelColor", "labelSizeFactor"),
];

/// The refusal for the first of [`LEGEND_LEVEL_KEYS`], a weight, a colour or a size, given to an
/// element other than a legend.
pub(in crate::cmd::layout) fn only_legend_levels(p: &Value) -> Result<(), String> {
    let mut keys = LEGEND_LEVEL_KEYS.iter().flat_map(|&(bold, color, size)| [bold, color, size]);
    keys.find(|k| p.get(*k).is_some_and(|v| !v.is_null())).map_or(Ok(()), |k| Err(format!("only legends take {k}")))
}

/// A legend's levels from [`LEGEND_LEVEL_KEYS`] in `p` over `current`: `null`, and "" for a
/// colour, give a level its own again. The one reader the commands and the
/// `layout-legend-level-style` capability check share.
pub(crate) fn legend_styles_param(p: &Value, current: LegendStyles) -> Result<LegendStyles, String> {
    let level = |(bold, color, size): (&str, &str, &str), current: LegendLevel| -> Result<LegendLevel, String> {
        let weight = match p.get(bold) {
            None => current.bold,
            Some(Value::Null) => None,
            Some(Value::Bool(b)) => Some(*b),
            Some(_) => return Err(format!("{bold} is true or false, or null")),
        };
        let ink = match p.get(color) {
            None => current.color,
            Some(Value::Null) => None,
            Some(Value::String(c)) if c.trim().is_empty() => None,
            Some(v) => Some(v.as_str().and_then(Rgba::from_hex).ok_or_else(|| format!("{color} must be #RRGGBB or #RRGGBBAA"))?),
        };
        let times = match p.get(size) {
            None => current.size,
            Some(Value::Null) => None,
            Some(v) => LegendLevel::own_size(v.as_f64().filter(|v| LEGEND_LEVEL_SIZE.contains(v)).ok_or_else(|| {
                format!("{size} is a number of times its usual size, {} to {}", LEGEND_LEVEL_SIZE.start(), LEGEND_LEVEL_SIZE.end())
            })?),
        };
        Ok(LegendLevel { bold: weight, color: ink, size: times })
    };
    let [title, layer, label] = LEGEND_LEVEL_KEYS;
    Ok(LegendStyles {
        title: level(title, current.title)?,
        layer: level(layer, current.layer)?,
        label: level(label, current.label)?,
        ..current
    })
}

/// The refusal for `sizes` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_SIZES: &str = "only legends take sizes";

/// The `"sizes"` a legend is given (#3347), a name (`null` is not given): the one reader the
/// commands and the `layout-legend-nested-sizes` capability check share.
pub(crate) fn legend_sizes_param(p: &Value) -> Result<Option<LegendSizes>, String> {
    given_choice(p, "sizes", LegendSizes::from_name, "rows or nested")
}

/// The `"showCounts"` a legend is given, `true` or `false` only (`null` is not given): the one
/// reader the commands and the `layout-legend-counts` capability check share.
pub(crate) fn legend_counts_param(p: &Value) -> Result<Option<bool>, String> {
    match p.get("showCounts") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(shown)) => Ok(Some(*shown)),
        Some(_) => Err("showCounts is true or false".into()),
    }
}

/// What a colorbar with no layer of its own on `frame` says when the frame's map shows no raster
/// with a colour scale for it but one drawn by classes (#1679): it draws an empty placeholder; the
/// legend lists those classes, unless a colour table has more values than it can list. `None`
/// otherwise. Said when the colorbar is added, or set back to no layer.
pub(in crate::cmd::layout) fn colorbar_without_raster(s: &Session, li: usize, frame: u32) -> Option<String> {
    let l = s.project.layouts.get(li)?;
    let m = l.frame_shows(&s.project.maps, frame)?;
    if rustgis_map::layout::colorbar_layer(&m, None).is_some() {
        return None;
    }
    // Those the legend lists, and colour tables over more values than it can list, which nothing keys.
    let (mut listed, mut unlisted) = (Vec::new(), Vec::new());
    for l in m.layers.iter().filter(|l| m.shows(l)) {
        match l.raster.as_ref().filter(|r| r.style.renderer.draws_classes()) {
            Some(r) if r.classes_unknown() => unlisted.push(l.name.as_str()),
            Some(_) => listed.push(l.name.as_str()),
            None => {}
        }
    }
    let mut why = Vec::new();
    if !listed.is_empty() {
        why.push(format!(
            "{} is drawn by classes, which a legend lists rather than a colorbar (give \"layer\" to show its colours on one anyway)",
            listed.join(", ")
        ));
    }
    if !unlisted.is_empty() {
        why.push(format!(
            "{} draws a colour table over more values than a legend or a colorbar can list (over 256, or not whole numbers), so nothing keys it",
            unlisted.join(", ")
        ));
    }
    (!why.is_empty())
        .then(|| format!("the colorbar has no raster with a colour scale to show, so it draws an empty placeholder: {}", why.join("; ")))
}

/// What a colorbar's `layer` is, when it is given as something else than a name or an id.
pub(in crate::cmd::layout) const COLORBAR_LAYER_NAMES: &str = "the name of a raster layer or of a vector layer drawn by Graduated Colors";

/// The layer a colorbar on `frame` shows: `name` checked against the frame's map (a raster, or a
/// vector layer drawn by Graduated Colors, #5197; another is refused saying what a colorbar
/// shows), or the map's top visible raster with a colour scale, not drawn by classes
/// ([`rustgis_map::layout::colorbar_layer`]; `None` when the map has none yet).
pub(in crate::cmd::layout) fn colorbar_layer(
    input: &impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
    name: Option<&str>,
) -> Result<Option<String>, String> {
    let context = input.input_context();
    let s = &context;
    let map = match l.element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { map, .. }) => map.clone(),
        _ => return Err("no such frame".into()),
    };
    let m = s.project.maps.iter().find(|m| m.is_called(&map)).ok_or_else(|| format!("no map '{map}'"))?;
    match name.map(str::trim).filter(|n| !n.is_empty()) {
        Some(n) => {
            match (m.layer_by_name(n), rustgis_map::layout::colorbar_layer(m, Some(n))) {
                (_, Some(layer)) => Ok(Some(layer.name.clone())),
                (Some(layer), None) => Err(rustgis_map::layout::colorbar_refusal(layer)
                    .unwrap_or_else(|| format!("'{n}': {}", rustgis_map::layout::COLORBAR_SHOWS))),
                (None, None) => Err(format!("no layer '{n}' in {map}: {}", rustgis_map::layout::COLORBAR_SHOWS)),
            }
        }
        None => Ok(rustgis_map::layout::colorbar_layer(&*frame_shown(input, l, frame)?, None).map(|l| l.name.clone())),
    }
}

/// Says which Graduated Colors classes the colorbar `id` of layout `li` leaves out, switched off
/// on the layer it names (#5197), as a notice: the map draws none of their features, so nothing
/// is lost; a warning when every class is off and it draws an empty placeholder. Also warns of
/// the class bounds it leaves unwritten, not being numbers. Nothing for a colorbar of a raster,
/// or of no layer.
pub(in crate::cmd::layout) fn say_colorbar_classes_off(s: &mut Session, li: usize, id: u32) {
    let said = (|| {
        let l = s.project.layouts.get(li)?;
        let ElementKind::Colorbar { frame, layer: Some(name), .. } = &l.element(id)?.kind else { return None };
        let Some(ElementKind::MapFrame { map, .. }) = l.element(*frame).map(|f| &f.kind) else { return None };
        let m = s.project.maps.iter().find(|m| m.is_called(map))?;
        let layer = rustgis_map::layout::colorbar_layer(m, Some(name))?;
        // Every class off leaves nothing to show: said as a colorbar with no raster is.
        let off = rustgis_map::layout::colorbar_classes_off(layer).map(|said| (said, rustgis_map::layout::colorbar_scale(layer).is_none()));
        Some((off, rustgis_map::layout::colorbar_bounds_unwritten(layer)))
    })();
    let Some((off, unwritten)) = said else { return };
    match off {
        Some((said, true)) => s.warn(said),
        Some((said, false)) => s.notify(said, false),
        None => {}
    }
    // Bounds that aren't numbers go unwritten on the bar (#5197).
    if let Some(said) = unwritten {
        s.warn(said);
    }
}

/// A legend's `exclude` from `p`: the names of layers in its frame's map, as the map spells them;
/// `None` when not given. Not a list of names, or a name the map hasn't, is an error.
pub(in crate::cmd::layout) fn legend_exclude(
    input: &impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
    p: &Value,
) -> Result<Option<Vec<String>>, String> {
    let Some(v) = p.get("exclude").filter(|v| !v.is_null()) else { return Ok(None) };
    excluded_layers(legend_map(input, l, frame)?, v).map(Some)
}

/// A legend's `columnBreaks` from `p` (#3445), read as [`legend_exclude`] reads its list: no more
/// layers than it has columns after the first.
pub(in crate::cmd::layout) fn legend_column_breaks(
    input: &impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
    p: &Value,
) -> Result<Option<Vec<String>>, String> {
    let Some(v) = p.get("columnBreaks").filter(|v| !v.is_null()) else { return Ok(None) };
    let names = listed_layers(legend_map(input, l, frame)?, v, "columnBreaks", "starts columns for")?;
    if names.len() >= MAX_LEGEND_COLUMNS {
        return Err(format!(
            "a legend has at most {MAX_LEGEND_COLUMNS} columns: columnBreaks names {} layers at most",
            MAX_LEGEND_COLUMNS - 1
        ));
    }
    Ok(Some(names))
}

/// Refuses columns of its own, or a fit that adds them, beside what sets a legend's columns: the
/// layers it starts them at (#3445), or its one row (#3487), which takes no such layers either.
/// `one_row`, `breaks`, `columns` and `fit` are what the legend would end with; all but the first
/// each with whether this command gave it, since what a legend already held beside breaks is refused
/// only when the command gives it breaks. A legend in one row holds none of them.
pub(in crate::cmd::layout) fn columns_set_elsewhere(
    one_row: bool,
    (breaks, breaks_given): (&[String], bool),
    (columns, columns_given): (usize, bool),
    (fit, fit_given): (LegendFit, bool),
) -> Result<(), String> {
    let adds = matches!(fit.kept(), LegendFit::AdjustColumns | LegendFit::AdjustColumnsAndSize);
    if one_row && (columns > 1 || adds || !breaks.is_empty()) {
        return Err(
            r#"oneRow sets the legend's columns: give "columns": 1, "columnBreaks": [] and a fit that adds none, or "oneRow": false"#
                .into(),
        );
    }
    if !breaks.is_empty() && (columns > 1 && (breaks_given || columns_given) || adds && (breaks_given || fit_given)) {
        return Err(
            r#"columnBreaks sets the legend's columns: give "columns": 1 and a fit that adds none, or take the breaks off with []"#.into(),
        );
    }
    Ok(())
}

/// Refuses headings (#5196) beside what sets a legend's columns otherwise, its column breaks or its
/// one row: what the legend would end with.
pub(in crate::cmd::layout) fn headings_beside_breaks(headings: bool, one_row: bool, breaks: &[String]) -> Result<(), String> {
    if headings && (one_row || !breaks.is_empty()) {
        return Err(
            r#"headings lay the legend's blocks in its columns: give "oneRow": false and "columnBreaks": [], or "headings": []"#.into()
        );
    }
    Ok(())
}

/// The shape a legend's `headings` takes.
const HEADINGS_SHAPE: &str =
    r#"headings is a list of {"text": "<heading>", "layers"?: ["<layer>"], "classes"?: {"<layer>": ["<class label>"]}}"#;

/// A legend's `headings` from `p` (#5196): `None` when not given or `null`; an empty list for `[]`,
/// which takes them off. Each heading's text is not blank and at most
/// [`rustgis_map::layout::MAX_LEGEND_HEADING_CHARS`] characters, refused rather than cut, and it
/// names at least one layer or class; at most [`rustgis_map::layout::MAX_LEGEND_HEADINGS`] headings
/// naming at most [`MAX_LEGEND_LABELS`] layers and classes. A layer the map hasn't, a class its layer
/// doesn't list (by the label the layer gives it, as `hiddenClasses` names it), a layer or class
/// named twice, or another key is an error, but a name the legend's headings hold already (`kept`)
/// is taken as it is: one gone stale since, its layer removed or its class no longer listed, must
/// not block an edit of the rest, and the legend says it doesn't show it.
pub(in crate::cmd::layout) fn legend_headings(
    input: &impl crate::cmd::InputSource,
    (l, frame): (&Layout, u32),
    kept: &[rustgis_map::layout::LegendHeading],
    p: &Value,
) -> Result<Option<Vec<rustgis_map::layout::LegendHeading>>, String> {
    use rustgis_map::layout::{LegendHeading, MAX_LEGEND_HEADING_CHARS, MAX_LEGEND_HEADINGS};
    let Some(v) = p.get("headings").filter(|v| !v.is_null()) else { return Ok(None) };
    let given = v.as_array().ok_or(HEADINGS_SHAPE)?;
    if given.len() > MAX_LEGEND_HEADINGS {
        return Err(format!("a legend has at most {MAX_LEGEND_HEADINGS} headings ({} given)", given.len()));
    }
    // Looked up by name, as the names given are checked against them and each other one at a time:
    // a layer in any case, a class by its label as given.
    let kept_layers: std::collections::HashSet<String> = kept.iter().flat_map(|h| &h.layers).map(|x| x.to_ascii_lowercase()).collect();
    let kept_classes: std::collections::HashSet<(String, &str)> = kept
        .iter()
        .flat_map(|h| &h.classes)
        .flat_map(|(x, classes)| classes.iter().map(move |c| (x.to_ascii_lowercase(), c.as_str())))
        .collect();
    let kept_layer = |n: &str| kept_layers.contains(&n.to_ascii_lowercase());
    let kept_class = |n: &str, c: &str| kept_classes.contains(&(n.to_ascii_lowercase(), c));
    let map = if given.is_empty() { None } else { Some(legend_map(input, l, frame)?) };
    let mut out = Vec::new();
    // Taken a name at a time, so a list past the limit is refused at the name that passes it.
    let mut room = MAX_LEGEND_LABELS;
    let mut take = || {
        room = room.checked_sub(1).ok_or_else(|| format!("a legend's headings name at most {MAX_LEGEND_LABELS} layers and classes"))?;
        Ok::<(), String>(())
    };
    let (mut layers_named, mut classes_named) = (std::collections::HashSet::new(), std::collections::HashSet::new());
    for h in given {
        let h = h.as_object().ok_or(HEADINGS_SHAPE)?;
        if h.keys().any(|k| !matches!(k.as_str(), "text" | "layers" | "classes")) {
            return Err(HEADINGS_SHAPE.into());
        }
        let text = h.get("text").and_then(Value::as_str).ok_or(HEADINGS_SHAPE)?;
        if text.trim().is_empty() {
            return Err("a legend's heading needs a text that isn't blank".into());
        }
        let chars = text.chars().count();
        if chars > MAX_LEGEND_HEADING_CHARS {
            return Err(format!(
                "a legend's heading is at most {MAX_LEGEND_HEADING_CHARS} characters ('{}…' has {chars})",
                text.chars().take(20).collect::<String>()
            ));
        }
        let Some(map) = map else { break };
        let mut heading = LegendHeading { text: text.to_string(), ..Default::default() };
        if let Some(v) = h.get("layers").filter(|v| !v.is_null()) {
            for n in v.as_array().ok_or(HEADINGS_SHAPE)? {
                let n = n.as_str().ok_or(HEADINGS_SHAPE)?;
                take()?;
                let name = match legend_layer(map, n) {
                    Ok(name) => name.clone(),
                    Err(_) if kept_layer(n) => n.to_string(),
                    Err(e) => return Err(e),
                };
                if !layers_named.insert(name.to_ascii_lowercase()) {
                    return Err(format!("headings name layer '{name}' twice"));
                }
                heading.layers.push(name);
            }
        }
        if let Some(v) = h.get("classes").filter(|v| !v.is_null()) {
            for (n, classes) in v.as_object().ok_or(HEADINGS_SHAPE)? {
                let classes = classes.as_array().ok_or(HEADINGS_SHAPE)?;
                let classes = classes.iter().map(|c| c.as_str().ok_or(HEADINGS_SHAPE)).collect::<Result<Vec<&str>, _>>()?;
                let stale = !classes.is_empty() && classes.iter().all(|c| kept_class(n, c));
                let name = match legend_layer(map, n) {
                    Ok(name) => name.clone(),
                    Err(_) if stale => n.clone(),
                    Err(e) => return Err(e),
                };
                let listed = class_rows(map, &name);
                let mut named = Vec::new();
                for class in classes {
                    take()?;
                    if !kept_class(&name, class) {
                        if listed.is_empty() {
                            return Err(format!("'{name}' has no classes to put under a heading; give its name in layers"));
                        }
                        if !listed.iter().any(|c| c == class) {
                            return Err(not_listed(&name, class, &listed));
                        }
                    }
                    if !classes_named.insert((name.to_ascii_lowercase(), class.to_string())) {
                        return Err(format!("headings name class '{class}' of '{name}' twice"));
                    }
                    named.push(class.to_string());
                }
                if !named.is_empty() {
                    heading.classes.entry(name).or_default().extend(named);
                }
            }
        }
        if heading.names() == 0 {
            return Err(format!(r#"the legend's heading '{text}' names no layer or class to put under it: give "layers" or "classes""#));
        }
        out.push(heading);
    }
    Ok(Some(out))
}

/// The layers of `map` that `v`, a legend's `exclude`, names, as the map spells them, each once.
pub(in crate::cmd::layout) fn excluded_layers(map: &Map, v: &Value) -> Result<Vec<String>, String> {
    listed_layers(map, v, "exclude", "leaves out")
}

/// A legend's `layerOrder` from `p` (#3279), read as [`legend_exclude`] reads its list.
pub(in crate::cmd::layout) fn legend_layer_order(
    input: &impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
    p: &Value,
) -> Result<Option<Vec<String>>, String> {
    let Some(v) = p.get("layerOrder").filter(|v| !v.is_null()) else { return Ok(None) };
    listed_layers(legend_map(input, l, frame)?, v, "layerOrder", "orders").map(Some)
}

/// The layers of `map` that `v`, a legend's list `key`, names, as the map spells them, each once;
/// `does` is what the legend does with them, for the refusal of too long a list.
fn listed_layers(map: &Map, v: &Value, key: &str, does: &str) -> Result<Vec<String>, String> {
    let not_names = || format!("{key} is a list of layer names");
    let names = v.as_array().ok_or_else(not_names)?;
    if names.len() > rustgis_map::layout::MAX_LEGEND_EXCLUDED {
        return Err(format!("a legend {does} at most {} layers", rustgis_map::layout::MAX_LEGEND_EXCLUDED));
    }
    let mut out: Vec<String> = Vec::new();
    for n in names {
        let n = n.as_str().ok_or_else(not_names)?;
        let name = legend_layer(map, n)?;
        if !out.iter().any(|o| o.eq_ignore_ascii_case(name)) {
            out.push(name.clone());
        }
    }
    Ok(out)
}

/// The map a legend's frame shows.
pub(in crate::cmd::layout) fn legend_map<'m>(input: &'m impl crate::cmd::InputSource, l: &Layout, frame: u32) -> Result<&'m Map, String> {
    let context = input.input_context();
    let s = &context;
    let map_name = match l.element(frame).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { map, .. }) => map,
        _ => return Err("the legend's frame isn't a map frame".into()),
    };
    s.project.maps.iter().find(|m| m.is_called(map_name)).ok_or_else(|| format!("no map '{map_name}'"))
}

/// Says how many layouts' legends keep settings for the classes or patches of a layer now drawn as
/// a heat map or bins, which its colour bar has no place for (#6580). They stay in the project and apply
/// again once the points are drawn. Called as `layer.aggregation` or `style.importQgis` stops drawing the
/// points: `layout.update` refuses these settings for a layer listed by a bar. A layer added with a QGIS
/// style beside its file has none yet: legends forget a layer's settings as it is removed.
pub(in crate::cmd) fn bar_settings_notice(s: &mut Session, id: u32) {
    let text = s.map().layer(id).filter(|l| l.bins_points()).and_then(|l| {
        let keeps = |layout: &Layout, kind: &ElementKind| {
            let ElementKind::Legend { frame, hide_other, show_no_data, .. } = kind else { return false };
            let frames = matches!(layout.element(*frame).map(|e| &e.kind), Some(ElementKind::MapFrame { map: of, .. }) if s.map().is_called(of));
            // Most legends keep nothing for the layer, whatever its classes.
            if !frames || !keeps_class_settings(kind, &l.name, &|_| true, true) {
                return false;
            }
            // A theme the frame follows may hide the layer, or one of its name.
            let Some(map) = layout.frame_shows(&s.project.maps, *frame) else { return false };
            let Some(l) = map.layer(id).filter(|l| map.shows(l) && l.bins_points()) else { return false };
            let labels = |l: &rustgis_map::Layer| crate::render::layout::class_row_labels_of_points(l, *hide_other, *show_no_data);
            let mut classes: HashSet<String> = labels(l).into_iter().collect();
            // A setting another layer of the name takes still shows there.
            let mut alone = true;
            for other in map.layers.iter().filter(|o| {
                o.id != id && o.name.eq_ignore_ascii_case(&l.name) && map.shows(o) && !o.bins_points() && crate::render::layout::legend_lists(o)
            }) {
                alone = false;
                for class in labels(other) {
                    classes.remove(&class);
                }
            }
            keeps_class_settings(kind, &l.name, &|class| classes.contains(class), alone)
        };
        let legends = s.project.layouts.iter().flat_map(|layout| layout.elements.iter().filter(|e| keeps(layout, &e.kind))).count();
        let text = match legends {
            0 => return None,
            1 => {
                "Layer '{layer}': a layout legend keeps settings for its classes or patches, which don't show while its points are {drawn}; they apply again once the points are drawn"
            }
            _ => {
                "Layer '{layer}': {count} layout legends keep settings for its classes or patches, which don't show while its points are {drawn}; they apply again once the points are drawn"
            }
        };
        Some(NoticeText::format(
            text,
            [
                ("layer", crate::project::short_name(&l.name).to_string().into()),
                ("count", legends.to_string().into()),
                ("drawn", NoticeText::term(crate::cmd::diagram::aggregated_as(l))),
            ],
        ))
    });
    if let Some(text) = text {
        s.notify_text(text, false);
    }
}

/// Whether a legend that lists the layer named `name` has a setting that changes one of its class
/// rows, those `lists` says it has, or with `patch` its own patch. A setting for a class the layer
/// doesn't list changes none.
fn keeps_class_settings(kind: &ElementKind, name: &str, lists: &dyn Fn(&str) -> bool, patch: bool) -> bool {
    let ElementKind::Legend { exclude, class_labels, hidden_classes, headings, class_details, patches, .. } = kind else { return false };
    let named = |n: &String| n.eq_ignore_ascii_case(name);
    !exclude.iter().any(named)
        && (class_labels.of(name).is_some_and(|c| c.iter().any(|(class, text)| lists(class) && !text.trim().is_empty()))
            || hidden_classes.of(name).is_some_and(|c| c.iter().any(|class| lists(class)))
            || headings.list.iter().any(|h| h.classes.iter().any(|(n, c)| named(n) && c.iter().any(|class| lists(class))))
            || class_details.of(name).is_some_and(|c| c.iter().any(|(class, d)| lists(class) && !d.is_blank()))
            || patches.of(name).is_some_and(|p| match p {
                LayerPatches::Layer(p) => patch && !p.is_empty(),
                LayerPatches::Classes(c) => c.iter().any(|(class, p)| lists(class) && !p.is_empty()),
            }))
}

/// The name of the layer `n` (any case) of a legend's `map`, as the map spells it: one of its
/// layers, or a WMS or WMTS layer's (whose legend is its service's picture). `n` is looked up as
/// given first, as a layer's name may begin or end with a space, then with its ends trimmed. One
/// the map hasn't is an error.
pub(in crate::cmd::layout) fn legend_layer<'m>(map: &'m Map, n: &str) -> Result<&'m String, String> {
    let named = |n: &str| {
        map.layer_by_name(n).map(|l| &l.name).or_else(|| map.tiles.iter().find(|t| t.name.eq_ignore_ascii_case(n)).map(|t| &t.name))
    };
    named(n).or_else(|| named(n.trim())).ok_or_else(|| format!("no layer '{n}' in map '{}'", map.name))
}

/// The shape a legend's `labels` takes.
pub(in crate::cmd::layout) const LABELS_SHAPE: &str = r#"labels is an object of layer names and labels: {"<layer>": "<label>" | null}"#;

/// A legend's `labels` from `p` (#1654): each layer's name, as its frame's map spells it, with the
/// label to show for it, or `None` to show its name again (a `null` or blank label). `None` when
/// not given; an empty list for `{}`, which shows every layer's name again. Not an object of
/// labels, a name the map hasn't, or a layer named twice is an error.
pub(in crate::cmd::layout) fn legend_labels(
    input: &impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
    p: &Value,
) -> Result<Option<Vec<(String, Option<String>)>>, String> {
    let Some(v) = p.get("labels").filter(|v| !v.is_null()) else { return Ok(None) };
    let given = v.as_object().ok_or(LABELS_SHAPE)?;
    if given.len() > MAX_LEGEND_LABELS {
        return Err(format!("a legend can label at most {MAX_LEGEND_LABELS} layers"));
    }
    let map = legend_map(input, l, frame)?;
    let mut out: Vec<(String, Option<String>)> = Vec::new();
    for (n, label) in given {
        let label = match label {
            Value::Null => None,
            Value::String(t) if t.trim().is_empty() => None,
            // Refused rather than cut, so a label is never shown other than as given.
            Value::String(t) if t.chars().count() > MAX_LEGEND_LABEL_CHARS => {
                return Err(format!("a legend's label is at most {MAX_LEGEND_LABEL_CHARS} characters ('{n}' has {})", t.chars().count()));
            }
            Value::String(t) => Some(t.clone()),
            _ => return Err(LABELS_SHAPE.into()),
        };
        let name = legend_layer(map, n)?;
        // Which of two spellings of a name counts is not the caller's to guess: refused.
        if out.iter().any(|(o, _)| o.eq_ignore_ascii_case(name)) {
            return Err(format!("labels names layer '{name}' twice"));
        }
        out.push((name.clone(), label));
    }
    Ok(Some(out))
}

/// A legend's `labels` with those `given` ([`legend_labels`]) put in: each layer's label replaced,
/// or dropped for `None`; none at all for an empty list. More than a legend keeps is an error.
pub(in crate::cmd::layout) fn with_labels(
    labels: &BTreeMap<String, String>,
    given: Vec<(String, Option<String>)>,
) -> Result<BTreeMap<String, String>, String> {
    let mut out = if given.is_empty() { BTreeMap::new() } else { labels.clone() };
    for (name, label) in given {
        out.retain(|n, _| !n.eq_ignore_ascii_case(&name));
        if let Some(t) = label {
            out.insert(name, t);
        }
    }
    if out.len() > MAX_LEGEND_LABELS {
        return Err(format!("a legend can label at most {MAX_LEGEND_LABELS} layers"));
    }
    Ok(out)
}

/// The refusal for `classDetails` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_CLASS_DETAILS: &str = "only legends take classDetails";

/// The refusal for `classLabels` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_CLASS_LABELS: &str = "only legends take classLabels";

/// The shape a legend's `classLabels` takes.
pub(in crate::cmd::layout) const CLASS_LABELS_SHAPE: &str =
    r#"classLabels is an object of layer names and their classes' labels: {"<layer>": {"<class label>": "<text>" | null} | null}"#;

/// The most class names a refusal lists.
pub(in crate::cmd::layout) const CLASSES_SAID: usize = 10;

/// What a legend is given for its layers' classes: each layer, as the map spells it, with each class
/// and what it gets (`None`: what the legend holds for it goes), or `None` for all of the layer's.
pub(in crate::cmd::layout) type GivenByClass<T> = Vec<(String, Option<Vec<(String, Option<T>)>>)>;

/// A legend's `classLabels` as given: the text to show for each class, or the layer's own again.
pub(in crate::cmd::layout) type GivenClassLabels = GivenByClass<String>;

/// A legend's `classDetails` as given (#5196): what each class gets.
pub(in crate::cmd::layout) type GivenClassDetails = GivenByClass<GivenDetail>;

/// The parts of a class's details a command gives (#5196), a blank one taking off what the class has;
/// one it doesn't name stays.
#[derive(Clone, Debug, Default, serde::Serialize)]
pub(in crate::cmd::layout) struct GivenDetail {
    #[serde(skip_serializing_if = "Option::is_none")]
    code: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    text: Option<String>,
}

/// How a key that gives something to a legend's classes by name is refused.
pub(in crate::cmd::layout) struct ByClass {
    key: &'static str,
    pub(in crate::cmd::layout) shape: &'static str,
    /// Of more classes than a legend holds.
    too_many: &'static str,
    /// Of a layer without classes, after its name.
    no_classes: &'static str,
}

const CLASS_LABELS: ByClass = ByClass {
    key: "classLabels",
    shape: CLASS_LABELS_SHAPE,
    too_many: "a legend can label at most",
    no_classes: "has no classes to rename; give its name in labels",
};

pub(in crate::cmd::layout) const CLASS_DETAILS: ByClass = ByClass {
    key: "classDetails",
    shape: r#"classDetails is an object of layer names and their classes' details: {"<layer>": {"<class label>": {"code"?: "<text>", "title"?: "<text>", "text"?: "<text>"} | null} | null}, or of the fields to read them from: {"<layer>": {"code"?: "<field>", "title"?: "<field>", "text"?: "<field>"}}"#,
    too_many: "a legend can give details to at most",
    no_classes: "has no classes to give details",
};

/// A legend's `classLabels` from `p` (#3187), as [`given_by_class`] reads them.
pub(in crate::cmd::layout) fn legend_class_labels(
    input: &impl crate::cmd::InputSource,
    l: &Layout,
    frame: u32,
    p: &Value,
) -> Result<Option<GivenClassLabels>, String> {
    given_by_class(
        input,
        (l, frame),
        p,
        &CLASS_LABELS,
        |(name, class), text| match text {
            Value::String(t) if t.trim().is_empty() => Ok(None),
            Value::String(t) if t.chars().count() > MAX_LEGEND_LABEL_CHARS => Err(format!(
                "a legend's label is at most {MAX_LEGEND_LABEL_CHARS} characters ('{class}' of '{name}' has {})",
                t.chars().count()
            )),
            Value::String(t) => Ok(Some(t.clone())),
            _ => Err(CLASS_LABELS.shape.into()),
        },
        |_| true,
    )
}

/// A legend's `classDetails` from `p` (#5196), as [`given_by_class`] reads them: a class's code,
/// title and text, each within its limit; a blank or `null` one clears that one alone, while `{}` or
/// `null` takes off all the class holds; another key is an error. Those a command reads from fields
/// are put in `p` first ([`read_class_details`]).
pub(in crate::cmd::layout) fn legend_class_details(
    input: &impl crate::cmd::InputSource,
    (l, frame): (&Layout, u32),
    p: &Value,
) -> Result<Option<GivenClassDetails>, String> {
    given_by_class(
        input,
        (l, frame),
        p,
        &CLASS_DETAILS,
        |(name, class), given| {
            let map = given.as_object().ok_or(CLASS_DETAILS.shape)?;
            if map.is_empty() {
                return Ok(None);
            }
            let mut detail = GivenDetail::default();
            for (key, text) in map {
                let (part, most) = match key.as_str() {
                    "code" => (&mut detail.code, MAX_LEGEND_CODE_CHARS),
                    "title" => (&mut detail.title, MAX_LEGEND_LABEL_CHARS),
                    "text" => (&mut detail.text, MAX_LEGEND_TEXT_CHARS),
                    _ => return Err(format!("a class's details are its code, title and text: a legend draws no '{key}' for one")),
                };
                *part = Some(match text {
                    Value::Null => String::new(),
                    Value::String(t) if t.trim().is_empty() => String::new(),
                    Value::String(t) if t.chars().count() > most => {
                        let chars = t.chars().count();
                        return Err(format!("a class's {key} is at most {most} characters ('{class}' of '{name}' has {chars})"));
                    }
                    Value::String(t) => t.clone(),
                    _ => return Err(CLASS_DETAILS.shape.into()),
                });
            }
            Ok(Some(detail))
        },
        |detail| [&detail.code, &detail.title, &detail.text].into_iter().flatten().any(|t| !t.is_empty()),
    )
}

/// What `p` gives a legend's classes under a [`ByClass`] key, each read by `read` from the layer's
/// and the class's name and the value: `None` when not given; an empty list for `{}`, which takes
/// off all the legend holds under it. Something for a class the layer doesn't list or for a layer
/// with no classes (when `sets` holds), a layer the map hasn't or a layer named twice is an error;
/// taking off isn't, whatever the layer lists now.
fn given_by_class<T>(
    input: &impl crate::cmd::InputSource,
    (l, frame): (&Layout, u32),
    p: &Value,
    by: &ByClass,
    read: impl Fn((&str, &str), &Value) -> Result<Option<T>, String>,
    sets: impl Fn(&T) -> bool,
) -> Result<Option<GivenByClass<T>>, String> {
    let Some(v) = p.get(by.key).filter(|v| !v.is_null()) else { return Ok(None) };
    let given = v.as_object().ok_or(by.shape)?;
    if given.len() > MAX_LEGEND_LABELS {
        return Err(format!("{} names at most {MAX_LEGEND_LABELS} layers", by.key));
    }
    let map = legend_map(input, l, frame)?;
    let mut room = MAX_LEGEND_LABELS;
    let mut out: GivenByClass<T> = Vec::new();
    for (n, classes) in given {
        let classes = match classes {
            Value::Null => None,
            Value::Object(c) if c.is_empty() => None,
            Value::Object(c) => Some(c),
            _ => return Err(by.shape.into()),
        };
        let name = legend_layer(map, n)?;
        if out.iter().any(|(o, _)| o.eq_ignore_ascii_case(name)) {
            return Err(format!("{} names layer '{name}' twice", by.key));
        }
        let Some(classes) = classes else {
            out.push((name.clone(), None));
            continue;
        };
        room = room.checked_sub(classes.len()).ok_or_else(|| format!("{} {MAX_LEGEND_LABELS} classes", by.too_many))?;
        // Read once a layer, and only if something is given: layers may share a name.
        let mut listed: Option<Vec<String>> = None;
        let mut entries = Vec::new();
        for (class, value) in classes {
            let value = if value.is_null() { None } else { read((name, class), value)? };
            if value.as_ref().is_some_and(&sets) {
                let listed = listed.get_or_insert_with(|| class_rows(map, name));
                if listed.is_empty() {
                    return Err(format!("'{name}' {}", by.no_classes));
                }
                if !listed.contains(class) {
                    return Err(not_listed(name, class, listed));
                }
            }
            entries.push((class.clone(), value));
        }
        out.push((name.clone(), Some(entries)));
    }
    Ok(Some(out))
}

/// The labels of the class rows the layers named `name` (any case) give a legend.
pub(in crate::cmd::layout) fn class_rows(map: &Map, name: &str) -> Vec<String> {
    map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name)).flat_map(crate::render::layout::class_row_labels).collect()
}

/// The refusal for a class `name`'s layers don't list, naming some they do.
fn not_listed(name: &str, class: &str, listed: &[String]) -> String {
    let more = if listed.len() > CLASSES_SAID { ", …" } else { "" };
    let some = listed.iter().take(CLASSES_SAID).cloned().collect::<Vec<_>>().join(", ");
    format!("'{name}' lists no class '{class}' (it lists: {some}{more})")
}

/// The refusal for `hiddenClasses` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_HIDDEN_CLASSES: &str = "only legends take hiddenClasses";

/// The shape a legend's `hiddenClasses` takes.
const HIDDEN_CLASSES_SHAPE: &str =
    r#"hiddenClasses is an object of layer names and the labels of the classes to leave out: {"<layer>": ["<class label>"] | null}"#;

/// A legend's `hiddenClasses` as given: each layer, as the map spells it, with the classes to leave
/// out of it, none to list them all again.
pub(in crate::cmd::layout) type GivenHiddenClasses = Vec<(String, Vec<String>)>;

/// A legend's `hiddenClasses` from `p` (#3735): `None` when not given; an empty list for `{}`, which
/// lists every class again. A class the layer doesn't list (unless the legend, whose hidden classes
/// are `kept`, hides it already), a layer with no classes, a layer the map hasn't or a layer named
/// twice is an error; listing a layer's classes again isn't, whatever the layer lists now.
pub(in crate::cmd::layout) fn legend_hidden_classes(
    input: &impl crate::cmd::InputSource,
    (l, frame): (&Layout, u32),
    kept: &HiddenClasses,
    p: &Value,
) -> Result<Option<GivenHiddenClasses>, String> {
    let Some(v) = p.get("hiddenClasses").filter(|v| !v.is_null()) else { return Ok(None) };
    let given = v.as_object().ok_or(HIDDEN_CLASSES_SHAPE)?;
    let too_many = || format!("a legend can leave out at most {MAX_LEGEND_LABELS} classes");
    if given.len() > MAX_LEGEND_LABELS {
        return Err(format!("hiddenClasses names at most {MAX_LEGEND_LABELS} layers"));
    }
    let map = legend_map(input, l, frame)?;
    let mut room = MAX_LEGEND_LABELS;
    let mut out: GivenHiddenClasses = Vec::new();
    for (n, classes) in given {
        let classes: &[Value] = match classes {
            Value::Null => &[],
            Value::Array(c) => c,
            _ => return Err(HIDDEN_CLASSES_SHAPE.into()),
        };
        let name = legend_layer(map, n)?;
        if out.iter().any(|(o, _)| o.eq_ignore_ascii_case(name)) {
            return Err(format!("hiddenClasses names layer '{name}' twice"));
        }
        room = room.checked_sub(classes.len()).ok_or_else(too_many)?;
        let listed = if classes.is_empty() { Vec::new() } else { class_rows(map, name) };
        // A class hidden before the layer's classes changed may stay when the layer's list is sent
        // again with another, so the list can still be edited.
        let before = kept.of(name);
        let mut hidden = Vec::new();
        for class in classes {
            let class = class.as_str().ok_or(HIDDEN_CLASSES_SHAPE)?;
            let hid = before.is_some_and(|b| b.contains(class));
            if !hid && listed.is_empty() {
                return Err(format!("'{name}' has no classes to leave out; give its name in exclude"));
            }
            if !hid && !listed.iter().any(|c| c == class) {
                return Err(not_listed(name, class, &listed));
            }
            hidden.push(class.to_string());
        }
        out.push((name.clone(), hidden));
    }
    Ok(Some(out))
}

/// A legend's hidden classes with those `given` ([`legend_hidden_classes`]) put in, each layer's
/// list in place of the one it had; none at all for an empty list. More than a legend keeps is an
/// error.
pub(in crate::cmd::layout) fn with_hidden_classes(kept: &HiddenClasses, given: GivenHiddenClasses) -> Result<HiddenClasses, String> {
    let mut out = if given.is_empty() { HiddenClasses::default() } else { kept.clone() };
    for (name, classes) in given {
        out.by_layer.retain(|n, _| !n.eq_ignore_ascii_case(&name));
        if !classes.is_empty() {
            out.by_layer.insert(name, classes.into_iter().collect());
        }
    }
    if out.by_layer.values().map(std::collections::BTreeSet::len).sum::<usize>() > MAX_LEGEND_LABELS {
        return Err(format!("a legend can leave out at most {MAX_LEGEND_LABELS} classes"));
    }
    Ok(out)
}

/// The refusal for `patches` on an element other than a legend.
pub(in crate::cmd::layout) const ONLY_LEGEND_PATCHES: &str = "only legends take patches";

/// The shape a legend's `patches` takes.
const PATCHES_SHAPE: &str = r#"patches is an object of layer names and patches: {"<layer>": {"fill"?, "outline"?, "width"?, "shape"?} | {"<class label>": {…} | null} | null}"#;

/// What `patches` gives one layer (#3735).
#[derive(Clone, Debug, serde::Serialize)]
pub(in crate::cmd::layout) enum GivenLayerPatch {
    /// Its own symbol again, for all its rows.
    Clear,
    /// One patch for all its rows.
    Layer(LegendPatch),
    /// A patch for each class named; none, the class's own symbol again.
    Classes(Vec<(String, Option<LegendPatch>)>),
}

/// A legend's `patches` as given: each layer, as the map spells it, with what it gives it.
pub(in crate::cmd::layout) type GivenPatches = Vec<(String, GivenLayerPatch)>;

/// One patch from `v` for the layer `name` of `map`: its colours, width (0 to
/// [`rustgis_map::layout::LEGEND_PATCH_OUTLINE_MAX_PT`] points) and form; a key it doesn't take, a
/// value of the wrong kind, or a form for a point layer is an error.
fn given_patch(map: &Map, name: &str, v: &serde_json::Map<String, Value>) -> Result<LegendPatch, String> {
    if let Some(k) = v.keys().find(|k| !LegendPatch::KEYS.contains(&k.as_str())) {
        return Err(format!("a patch takes fill, outline, width and shape, not '{k}'"));
    }
    let p = Value::Object(v.clone());
    let fill = given_color(&p, "fill")?;
    let outline = given_color(&p, "outline")?;
    let most = rustgis_map::layout::LEGEND_PATCH_OUTLINE_MAX_PT;
    let width = match v.get("width").filter(|w| !w.is_null()) {
        Some(w) => Some(w.as_f64().filter(|w| (0.0..=most).contains(w)).ok_or_else(|| format!("a patch's width is 0 to {most} points"))?),
        None => None,
    };
    let shape = match v.get("shape").filter(|s| !s.is_null()) {
        Some(s) => Some(s.as_str().and_then(PatchForm::from_name).ok_or("a patch's shape is \"box\" or \"line\"")?),
        None => None,
    };
    if shape.is_some()
        && map.layers.iter().any(|l| l.name.eq_ignore_ascii_case(name) && l.geometry_type() == rustgis_data::GeometryType::Point)
    {
        return Err(format!("'{name}' is a point layer: a patch's shape is for a line or polygon row"));
    }
    Ok(LegendPatch { fill, outline, width, shape })
}

/// A legend's `patches` from `p` (#3735): `None` when not given; an empty list for `{}`, which gives
/// every row its symbol again. For a layer, `null` or `{}` gives its rows their symbols again; an
/// object of patch keys (`fill`, `outline`, `width`, `shape`) is one patch for all its rows; an
/// object of class labels and patches (or `null`) is a patch for each class, matched by the label
/// the layer shows for it, as `classLabels` names them. A class the layer doesn't list (unless the
/// legend, whose patches are `kept`, already gives it one), a layer the map hasn't, a web layer, or a
/// layer named twice is an error. A layer drawn as a heat map or bins takes no patch; `null` and `{}` still
/// take its kept ones away.
pub(in crate::cmd::layout) fn legend_patches(
    input: &impl crate::cmd::InputSource,
    (l, frame): (&Layout, u32),
    kept: &LegendPatches,
    p: &Value,
) -> Result<Option<GivenPatches>, String> {
    let Some(v) = p.get("patches").filter(|v| !v.is_null()) else { return Ok(None) };
    let given = v.as_object().ok_or(PATCHES_SHAPE)?;
    let too_many = || format!("a legend gives at most {MAX_LEGEND_LABELS} patches");
    if given.len() > MAX_LEGEND_LABELS {
        return Err(format!("patches names at most {MAX_LEGEND_LABELS} layers"));
    }
    let map = legend_map(input, l, frame)?;
    let mut room = MAX_LEGEND_LABELS;
    let mut out: GivenPatches = Vec::new();
    for (n, patch) in given {
        let name = legend_layer(map, n)?;
        if out.iter().any(|(o, _)| o.eq_ignore_ascii_case(name)) {
            return Err(format!("patches names layer '{name}' twice"));
        }
        // A `null` or `{}`, which gives back a symbol.
        let resets = |v: &Value| v.is_null() || v.as_object().is_some_and(serde_json::Map::is_empty);
        // The layer a colour bar stands for, when every layer of that name is drawn as a heat map or bins.
        let named = || map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(name));
        let bar = named().next().filter(|_| named().all(rustgis_map::Layer::bins_points));
        let entry = match patch {
            Value::Null => GivenLayerPatch::Clear,
            Value::Object(o) if o.is_empty() => GivenLayerPatch::Clear,
            // A colour bar lists no classes: classes' resets take away the patches the legend keeps
            // for them, and leave a patch for the whole layer.
            Value::Object(o)
                if bar.is_some()
                    && o.values().all(resets)
                    && (o.values().any(Value::is_object) || o.keys().any(|k| !LegendPatch::KEYS.contains(&k.as_str()))) =>
            {
                match kept.of(name) {
                    Some(LayerPatches::Layer(p)) => GivenLayerPatch::Layer(*p),
                    _ => GivenLayerPatch::Classes(o.keys().map(|class| (class.clone(), None)).collect()),
                }
            }
            Value::Object(o) => {
                if map.layer_by_name(name).is_none() {
                    return Err(format!("'{name}' shows its service's legend picture, which takes no patch"));
                }
                if let Some(l) = bar.filter(|_| !o.values().all(resets)) {
                    return Err(format!("'{name}' is {}: its colour bar takes no patch", crate::cmd::diagram::aggregated_as(l)));
                }
                // Classes, unless only `null`s for a patch's own keys, which give the layer's
                // patch nothing (a class named as a key takes an object).
                let keys = o.keys().all(|k| LegendPatch::KEYS.contains(&k.as_str()));
                let objects = o.values().any(Value::is_object);
                if o.values().all(|c| c.is_object() || c.is_null()) && (objects || !keys) {
                    let listed = class_rows(map, name);
                    let (before, spread) = match kept.of(name) {
                        Some(LayerPatches::Classes(c)) => (Some(c), None),
                        Some(LayerPatches::Layer(p)) => (None, Some(*p)),
                        None => (None, None),
                    };
                    let mut classes = Vec::new();
                    // A layer's one patch goes on to its other classes, each its own now.
                    if let Some(p) = spread {
                        for class in listed.iter().filter(|c| !o.contains_key(c.as_str())) {
                            if !classes.iter().any(|(x, _): &(String, Option<LegendPatch>)| x == class) {
                                classes.push((class.clone(), Some(p)));
                            }
                        }
                    }
                    for (class, c) in o {
                        let had = before.is_some_and(|b| b.contains_key(class));
                        if !had && listed.is_empty() {
                            return Err(format!(r##"'{name}' has no classes; give it one patch: {{"{name}": {{"fill": "#RRGGBB"}}}}"##));
                        }
                        if !had && !listed.iter().any(|x| x == class) {
                            return Err(not_listed(name, class, &listed));
                        }
                        // Over a layer's one patch, a class's keeps the keys it doesn't give.
                        let patch = match c {
                            Value::Object(c) => {
                                let g = given_patch(map, name, c)?;
                                Some(match spread {
                                    Some(p) if !g.is_empty() => LegendPatch {
                                        fill: g.fill.or(p.fill),
                                        outline: g.outline.or(p.outline),
                                        width: g.width.or(p.width),
                                        shape: g.shape.or(p.shape),
                                    },
                                    _ => g,
                                })
                            }
                            _ => None,
                        };
                        classes.push((class.clone(), patch));
                    }
                    // What it keeps counts, not what it takes away.
                    let kept = classes.iter().filter(|(_, p)| p.is_some_and(|p| !p.is_empty())).count();
                    room = room.checked_sub(kept).ok_or_else(too_many)?;
                    GivenLayerPatch::Classes(classes)
                } else {
                    room = room.checked_sub(1).ok_or_else(too_many)?;
                    GivenLayerPatch::Layer(given_patch(map, name, o)?)
                }
            }
            _ => return Err(PATCHES_SHAPE.into()),
        };
        out.push((name.clone(), entry));
    }
    Ok(Some(out))
}

/// A legend's patches with those `given` ([`legend_patches`]) put in: a layer's one patch in place
/// of what it had, its classes' class by class; none at all for an empty list. More than a legend
/// keeps is an error.
pub(in crate::cmd::layout) fn with_patches(kept: &LegendPatches, given: GivenPatches) -> Result<LegendPatches, String> {
    let mut out = if given.is_empty() { LegendPatches::default() } else { kept.clone() };
    for (name, entry) in given {
        let had = out.of(&name).cloned();
        out.by_layer.retain(|n, _| !n.eq_ignore_ascii_case(&name));
        let next = match entry {
            GivenLayerPatch::Clear => None,
            GivenLayerPatch::Layer(patch) => (!patch.is_empty()).then_some(LayerPatches::Layer(patch)),
            GivenLayerPatch::Classes(given) => {
                let mut classes = match had {
                    Some(LayerPatches::Classes(c)) => c,
                    _ => BTreeMap::new(),
                };
                for (class, patch) in given {
                    match patch.filter(|p| !p.is_empty()) {
                        Some(patch) => classes.insert(class, patch),
                        None => classes.remove(&class),
                    };
                }
                Some(LayerPatches::Classes(classes)).filter(|c| c.count() > 0)
            }
        };
        if let Some(next) = next {
            out.by_layer.insert(name, next);
        }
    }
    if out.count() > MAX_LEGEND_LABELS {
        return Err(format!("a legend gives at most {MAX_LEGEND_LABELS} patches"));
    }
    Ok(out)
}

/// A legend's class labels with those `given` ([`legend_class_labels`]) put in ([`put_by_class`]).
pub(in crate::cmd::layout) fn with_class_labels(kept: &ClassLabels, given: GivenClassLabels) -> Result<ClassLabels, String> {
    let mut out = kept.clone();
    put_by_class(&mut out.by_layer, given, &CLASS_LABELS)?;
    Ok(out)
}

/// A legend's class details with those `given` ([`legend_class_details`]) put in ([`put_by_class`]):
/// a class's code, title or text in place of its own (a blank or `null` one clears it alone), beside
/// what the command doesn't name. `null` or `{}` takes off all the class holds.
pub(in crate::cmd::layout) fn with_class_details(kept: &ClassDetails, given: GivenClassDetails) -> Result<ClassDetails, String> {
    let mut out = kept.clone();
    let merged = given
        .into_iter()
        .map(|(layer, classes)| {
            let classes = classes.map(|entries| {
                entries
                    .into_iter()
                    .map(|(class, detail)| {
                        let next = detail.and_then(|given| {
                            let had = kept.of(&layer).and_then(|c| c.get(&class)).cloned().unwrap_or_default();
                            let merged = ClassDetail {
                                code: given.code.unwrap_or(had.code),
                                title: given.title.unwrap_or(had.title),
                                text: given.text.unwrap_or(had.text),
                            };
                            (!merged.is_blank()).then_some(merged)
                        });
                        (class, next)
                    })
                    .collect()
            });
            (layer, classes)
        })
        .collect();
    put_by_class(&mut out.by_layer, merged, &CLASS_DETAILS)?;
    Ok(out)
}

/// Puts what is `given` in what a legend `kept` for its classes, class by class; an empty list takes
/// it all off. More than a legend keeps is an error.
fn put_by_class<T>(kept: &mut BTreeMap<String, BTreeMap<String, T>>, given: GivenByClass<T>, by: &ByClass) -> Result<(), String> {
    if given.is_empty() {
        kept.clear();
    }
    for (name, classes) in given {
        let spellings: Vec<String> = kept.keys().filter(|n| n.eq_ignore_ascii_case(&name)).cloned().collect();
        let mut own: BTreeMap<String, T> = spellings.iter().filter_map(|n| kept.remove(n)).flatten().collect();
        let Some(classes) = classes else { continue };
        for (class, value) in classes {
            match value {
                Some(value) => own.insert(class, value),
                None => own.remove(&class),
            };
        }
        if !own.is_empty() {
            kept.insert(name, own);
        }
    }
    if kept.values().map(BTreeMap::len).sum::<usize>() > MAX_LEGEND_LABELS {
        return Err(format!("{} {MAX_LEGEND_LABELS} classes", by.too_many));
    }
    Ok(())
}

/// Refuses a class `p` names for which the legend would end with both a text in `classLabels` and a
/// title (#5196), which takes the label's place, saying how to take off either. A file's other classes with
/// both don't stand in the way of the command.
pub(in crate::cmd::layout) fn titles_beside_labels(p: &Value, labels: &ClassLabels, details: &ClassDetails) -> Result<(), String> {
    let named = |key: &str, layer: &str, class: &str| {
        let layers = p.get(key).and_then(Value::as_object).into_iter().flatten();
        let mut given = layers.filter(|(n, _)| n.trim().eq_ignore_ascii_case(layer.trim())).map(|(_, given)| given);
        // Details that don't name the title leave it as it was.
        given.any(|given| given.get(class).is_some_and(|d| key != CLASS_DETAILS.key || d.get("title").is_some()))
    };
    for (layer, classes) in &details.by_layer {
        let labelled = labels.of(layer);
        for (class, _) in classes.iter().filter(|(class, d)| !d.title.is_empty() && labelled.is_some_and(|l| l.contains_key(*class))) {
            if named(CLASS_LABELS.key, layer, class) || named(CLASS_DETAILS.key, layer, class) {
                let off = json!({layer.as_str(): {class.as_str(): null}});
                return Err(format!(
                    "'{class}' of '{layer}' has a text in classLabels and a title in classDetails: give it one of them. Take off its text with classLabels {off}, or its details, the title among them, with classDetails {off}"
                ));
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use rustgis_map::layout::LegendFit;
    use rustgis_render::layout::{LeftOutOf, UnfittedLegend};

    use crate::{Project, Session};

    /// What [`super::say_unfitted_legends`] says of `listed`.
    fn said(listed: &[UnfittedLegend]) -> Vec<String> {
        let mut s = Session::new(Project::default());
        super::say_unfitted_legends(&mut s, listed);
        s.notices.iter().map(|n| n.text.clone()).collect()
    }

    /// A one-column legend too wide on one page of a series and too tall on others is named once
    /// under each reason: its labels run past the box, and its rows are left out, a loss. Two legends
    /// under one reason are both counted.
    #[test]
    fn a_legend_is_named_once_under_each_reason() {
        let cut = |id: u32, name: &str, (too_wide, too_tall): (bool, bool)| UnfittedLegend {
            id,
            name: name.into(),
            fit: LegendFit::AdjustSize,
            columns: 1,
            too_wide,
            too_tall,
            left_out: Vec::new(),
        };
        let shrunk = "even with its text shrunk to 4 points";
        let past = format!("the legend lists more than fits its box's width {shrunk}: the ends of long labels run past it");
        let left_out = format!("the legend lists more than fits its box {shrunk}: its last rows or the ends of long labels are left out");
        assert_eq!(
            said(&[
                cut(7, "Roads", (true, false)),
                cut(8, "Rivers", (false, true)),
                cut(7, "Roads", (false, true)),
                cut(7, "Roads", (true, true))
            ]),
            [format!("Legend \"Roads\" (7): {past}"), format!("2 legends (\"Rivers\" (8), \"Roads\" (7)): {left_out}")]
        );
    }

    /// A legend that leaves rows out says how many and of which layer or heading they were
    /// (#5508): all of one layer's as `N rows of "layer"`, of several with the unnamed counted
    /// apart, in the order first met.
    #[test]
    fn a_cut_legend_says_the_rows_it_left_out_by_layer() {
        let cut = |id: u32, name: &str, left_out: Vec<(LeftOutOf, usize)>| UnfittedLegend {
            id,
            name: name.into(),
            fit: LegendFit::AdjustSize,
            columns: 1,
            too_wide: false,
            too_tall: true,
            left_out,
        };
        let layer = |name: &str| LeftOutOf::Layer(name.into());
        let heading = |text: &str| LeftOutOf::Heading(text.into());
        let reason = "the legend lists more than fits its box even with its text shrunk to 4 points: its last rows or the ends of long labels are left out";
        assert_eq!(
            said(&[cut(3, "Overview", vec![(layer("zones"), 85)])]),
            [format!("Legend \"Overview\" (3) [85 rows of \"zones\"]: {reason}")]
        );
        assert_eq!(
            said(&[cut(4, "Atlas", vec![(layer("zones"), 60), (layer(""), 10), (layer("streams"), 15)])]),
            [format!("Legend \"Atlas\" (4) [85 rows: 60 of \"zones\", 10 rows, 15 of \"streams\"]: {reason}")]
        );
        // A heading is said as one, apart from a layer of its text (#5680).
        assert_eq!(
            said(&[cut(6, "Atlas", vec![(heading("Water"), 1)])]),
            [format!("Legend \"Atlas\" (6) [1 row of heading \"Water\"]: {reason}")]
        );
        assert_eq!(
            said(&[cut(7, "Atlas", vec![(heading("Water"), 1), (layer("Water"), 9)])]),
            [format!("Legend \"Atlas\" (7) [10 rows: 1 of heading \"Water\", 9 of \"Water\"]: {reason}")]
        );
        // Past ten groups the list is cut, as the legends' names are.
        let many: Vec<(LeftOutOf, usize)> = (0..12).map(|i| (layer(&format!("l{i}")), 1)).collect();
        let groups = (0..10).map(|i| format!("1 of \"l{i}\"")).collect::<Vec<_>>().join(", ");
        assert_eq!(
            said(&[cut(5, "Many", many)]),
            [format!("Legend \"Many\" (5) [12 rows: {groups}, and 2 more layers or headings]: {reason}")]
        );
    }

    /// Each legend's name carries its rows-left-out detail, so ten long-named legends would pass
    /// what a notice shows: the names join stops at a byte budget and counts the rest (#5508).
    #[test]
    fn a_notice_lists_legends_only_within_a_byte_budget() {
        let long = "x".repeat(100);
        let left_out: Vec<(LeftOutOf, usize)> = (0..10).map(|i| (LeftOutOf::Layer(format!("{long}{i}")), 1)).collect();
        let listed: Vec<UnfittedLegend> = (0..5)
            .map(|i| UnfittedLegend {
                id: i,
                name: format!("Legend {i}"),
                fit: LegendFit::AdjustSize,
                columns: 1,
                too_wide: false,
                too_tall: true,
                left_out: left_out.clone(),
            })
            .collect();
        let out = said(&listed);
        assert_eq!(out.len(), 1, "{out:?}");
        // Three names fit the budget; the other two are counted, and the notice stays short of
        // the 8 KiB a notice is cut at.
        assert!(out[0].contains("and 2 more"), "{}", &out[0][..out[0].len().min(500)]);
        assert!(out[0].len() < 8 * 1024, "{} bytes", out[0].len());
    }
}
