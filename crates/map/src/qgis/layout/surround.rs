//! A QGIS layout's surrounds tied to a map (piece 12b of #882): scale bars, north arrows and map
//! overviews, each linked, once its QGIS layout is read, to the frame its map item became on its
//! page. One whose map isn't on its page is left out, said.

use super::*;
use crate::layout::{
    ExtentIndicator, LAYOUT_TEXT_SIZE, MAX_EXTENT_INDICATORS, MAX_SCALE_BEFORE_ZERO, MAX_SCALE_DIVISION_VALUE, MAX_SCALE_DIVISIONS,
    MAX_UNIT_LABEL_CHARS, MIN_SCALE_DIVISION_VALUE,
};
use crate::layout::{ScaleBarFit, ScaleBarStyle, ScaleLabelPosition, ScaleUnits};

/// The width an overview's hairline outline (QGIS's outline of no width, a pixel on screen) is
/// drawn at, in layout points (1/96 inch, not the typographic 1/72): a pixel at 96 dpi.
pub(super) const HAIRLINE_PT: f64 = 1.0;

/// What an element links to its map item as.
pub(super) enum Link {
    /// A scale bar, a north arrow or a legend: its `frame`.
    Surround,
    /// A legend naming no map: the first frame on its page, as QGIS lists the project's layers then.
    FirstFrame,
    /// A numeric scale bar, a text printing `{scale}`: the layout's first frame's scale.
    Numeric,
    /// A map overview on the element (a frame): an extent indicator of its map's frame.
    Overview { color: Rgba, width: f64 },
}

/// An element waiting for the frame of a map item (by its `uuid`) on its page, with what it is
/// said as: counted once it links, so one left out says only that.
pub(super) struct Linked {
    pub(super) page: usize,
    pub(super) element: u32,
    pub(super) map: String,
    pub(super) link: Link,
    pub(super) counts: Counts,
}

/// What a surround or overview, or another item, counts in the layouts' notes ([`Tally`]'s
/// fields of the same names), and what reading its text size noted.
macro_rules! counts {
    ($($field:ident),* $(,)?) => {
        #[derive(Default)]
        pub(super) struct Counts {
            $(pub(super) $field: usize,)*
            pub(super) notes: Report,
        }

        impl Counts {
            /// Counted in the layouts' notes.
            pub(super) fn add_to(self, tally: &mut Tally) {
                $(tally.$field += self.$field;)*
                tally.notes.merge_as("", &self.notes);
            }

            /// Added to these, waiting with them.
            pub(super) fn merge(&mut self, other: Counts) {
                $(self.$field += other.$field;)*
                self.notes.merge_as("", &other.notes);
            }
        }
    };
}

counts!(
    north_arrows,
    true_north,
    numeric_formats,
    numeric_sizes,
    bar_styles,
    bar_colors,
    bar_units,
    bar_divisions,
    bar_subdivisions,
    bar_values,
    bar_left_split,
    bar_layout,
    bar_text_sizes,
    bar_text_styles,
    bar_symbols,
    legend_text_sizes,
    legend_styles,
    legend_groups,
    legend_class_labels,
    legend_hidden,
    legend_cut,
    legend_columns,
    legend_patches,
    legend_layout,
    legend_sized,
    legend_other,
    legend_split,
    legend_rows,
    legend_names,
    legend_far,
    legend_long,
    legend_labels_dropped,
    cut_texts,
    braces,
    overview_fills,
    overview_ways,
    cut_names,
    pixels,
    oversized,
    tiny,
    blended,
    data_defined,
    translucent,
    not_exported,
    table_names,
    table_columns,
    table_headings,
    table_sorts,
    table_rows,
    table_rows_raised,
    table_text_sizes,
    table_styles,
    table_grid,
    table_cells,
    table_layout,
    table_filters,
    table_grow,
    table_frames,
    table_no_text,
);

/// The QGIS layout's map items that will come in, by (uuid, layout): those with an id, an extent
/// and a place, looked at before its items are read, so that a surround whose map isn't on its
/// page is left out (said) before anything else of it is counted.
pub(super) fn known_maps(items: &[(f64, usize, Node)], pages: &Pages, dpi: f64) -> std::collections::HashSet<(String, usize)> {
    items
        .iter()
        .map(|(_, _, n)| *n)
        // As `map_item` reads it: one whose extent doesn't read doesn't come in.
        .filter(|n| n.attribute("type") == Some(MAP) && map_extent(*n).is_some())
        .filter_map(|n| {
            // One without an id is known too (a legend naming no map shows it), and no surround
            // names it.
            let uuid = n.attribute("uuid").map(str::trim).unwrap_or_default();
            // Where it lands, counted nowhere: its own reading counts it.
            let place = placed(n, pages, dpi, &mut Tally::default())?;
            Some((uuid.to_string(), place.page))
        })
        .collect()
}

/// Whether map item `uuid` comes in on layout `page`.
pub(super) fn on_page(tally: &Tally, uuid: &str, page: usize) -> bool {
    !uuid.is_empty() && tally.known.contains(&(uuid.to_string(), page))
}

/// Links each element of the QGIS layout just read to the frame its map item became on its page
/// (`tally.maps`); one whose map was left out after all (a full layout) is left out too, said.
pub(super) fn link(layouts: &mut [ProjectLayout], tally: &mut Tally) {
    let maps = std::mem::take(&mut tally.maps);
    for l in std::mem::take(&mut tally.linked) {
        let Some(target) = layouts.get_mut(l.page) else { continue };
        let frame = maps.get(&(l.map, l.page)).copied();
        let counts = l.counts;
        match (l.link, frame) {
            (Link::Overview { color, width }, Some(of)) if of != l.element => {
                if let Some(e) = target.layout.element_mut(l.element) {
                    let mut shown = e.kind.extent_indicators();
                    // A frame outlines no more than a layout keeps; the others said.
                    if shown.len() >= MAX_EXTENT_INDICATORS {
                        tally.overviews_past += 1;
                        continue;
                    }
                    shown.push(ExtentIndicator { of, color, width });
                    e.kind.set_extent_indicators(shown);
                    counts.add_to(tally);
                }
            }
            (Link::Overview { .. }, _) => tally.overviews_unlinked += 1,
            (Link::Surround, Some(of)) => {
                if let Some(e) = target.layout.element_mut(l.element)
                    && let ElementKind::ScaleBar { frame, .. } | ElementKind::NorthArrow { frame, .. } | ElementKind::Legend { frame, .. } =
                        &mut e.kind
                {
                    *frame = of;
                }
                counts.add_to(tally);
            }
            (Link::Numeric, Some(of)) => {
                // `{scale}` prints the layout's first frame's scale.
                tally.numeric_other += usize::from(target.layout.first_frame() != Some(of));
                counts.add_to(tally);
            }
            (Link::FirstFrame, _) => match target.layout.first_frame() {
                Some(of) => {
                    if let Some(e) = target.layout.element_mut(l.element)
                        && let ElementKind::Legend { frame, .. } | ElementKind::Table { frame, .. } = &mut e.kind
                    {
                        *frame = of;
                    }
                    counts.add_to(tally);
                }
                None => {
                    // A table on a page whose map a full layout left out is said as one on a page
                    // without a map.
                    let table = target.layout.element(l.element).is_some_and(|e| matches!(e.kind, ElementKind::Table { .. }));
                    target.layout.remove(l.element);
                    if table {
                        tally.tables_mapless += 1;
                    } else {
                        tally.unlinked += 1;
                    }
                }
            },
            // A legend whose map a full layout left out: its page's first map instead, every class
            // listed, said (QGIS lists the legend's layers still).
            (Link::Surround, None)
                if target.layout.element_mut(l.element).is_some_and(|e| matches!(e.kind, ElementKind::Legend { .. }))
                    && target.layout.first_frame().is_some() =>
            {
                let first = target.layout.first_frame();
                if let Some(e) = target.layout.element_mut(l.element)
                    && let (ElementKind::Legend { frame, all_classes, .. }, Some(of)) = (&mut e.kind, first)
                {
                    (*frame, *all_classes) = (of, true);
                }
                let mut counts = counts;
                counts.legend_far += 1;
                counts.add_to(tally);
            }
            (Link::Surround | Link::Numeric, None) => {
                target.layout.remove(l.element);
                tally.unlinked += 1;
            }
        }
    }
}

/// A map item's overviews (`ComposerMapOverview`), each an extent indicator of the frame its map
/// (`frameMap`) became, linked once the layout is read: its outline's colour and width, or, with
/// no outline, its fill's colour opaque.
pub(super) fn overviews(item: Node, page: usize, element: u32, tally: &mut Tally) {
    let own = item.attribute("uuid").map(str::trim).unwrap_or_default();
    // The maps its overviews outline: one outlined twice is kept once, as a layout keeps it.
    let mut kept: Vec<String> = Vec::new();
    for o in item.children().filter(|c| c.has_tag_name("ComposerMapOverview")) {
        // Switched off, QGIS draws it not; said, as an indicator can't be kept switched off.
        if o.attribute("show") == Some("0") {
            tally.overviews_off += 1;
            continue;
        }
        let map = o.attribute("frameMap").map(str::trim).unwrap_or_default().to_string();
        // Of its own map, or of one not on its page: not drawn, said, and nothing else of it.
        if map == own || !on_page(tally, &map, page) {
            tally.overviews_unlinked += 1;
            continue;
        }
        let mut counts = Counts::default();
        let (fill, outline, width, dash) = fill_of(o, &|c| c, &mut counts.notes);
        // An outline of no width is QGIS's hairline, drawn a pixel wide.
        let drawn_outline = outline.a() > 0;
        // Neither fill nor outline: QGIS draws nothing of it, nor does RustGIS.
        if !drawn_outline && fill.a() == 0 {
            continue;
        }
        let (color, width) =
            if drawn_outline { (outline, if width > 0.0 { width } else { HAIRLINE_PT }) } else { (fill.with_alpha(255), INDICATOR_WIDTH) };
        counts.overview_fills += usize::from(fill.a() > 0);
        counts.overview_ways += usize::from(
            o.attribute("inverted") == Some("1")
                || o.attribute("centered") == Some("1")
                || num(o, "blendMode").is_some_and(|b| b != 0.0)
                || dash.is_some(),
        );
        if kept.contains(&map) {
            tally.overviews_twice += 1;
            continue;
        }
        // A frame outlines no more than a layout keeps: those past it said, and not held.
        if kept.len() >= MAX_EXTENT_INDICATORS {
            tally.overviews_past += 1;
            continue;
        }
        kept.push(map.clone());
        tally.linked.push(Linked { page, element, map, link: Link::Overview { color, width }, counts });
    }
}

/// A picture following a map's north (`mapUuid`, `northMode`) as a north arrow linked to that
/// map's frame.
pub(super) fn north_arrow(
    item: Node,
    place: &Placed,
    id: Option<String>,
    fade: impl Fn(Rgba) -> Rgba,
    target: &mut ProjectLayout,
    tally: &mut Tally,
) {
    let map = item.attribute("mapUuid").map(str::trim).unwrap_or_default().to_string();
    if !on_page(tally, &map, place.page) {
        tally.unlinked += 1;
        return;
    }
    if target.layout.elements.len() >= MAX_ELEMENTS {
        tally.over += 1;
        return;
    }
    // QGIS's arrow is a picture (an SVG); RustGIS draws its own, in ink faded as the item is.
    let mut counts = Counts { north_arrows: 1, ..Counts::default() };
    // Grid north 0 is the map's; true north 1 and an offset turn it from there.
    counts.true_north +=
        usize::from(num(item, "northMode").is_some_and(|m| m != 0.0) || num(item, "northOffset").is_some_and(|o| o != 0.0));
    let mut kind = ElementKind::north_arrow(0);
    if let ElementKind::NorthArrow { fill, outline, .. } = &mut kind {
        (*fill, *outline) = (fade(*fill), fade(*outline));
    }
    let element = target.layout.add(name_or(id, "North arrow"), (place.x, place.y, place.w, place.h), kind);
    if let Some(e) = target.layout.element_mut(element) {
        e.background = backdrop(item, true, place.dpi, &fade);
    }
    tally.linked.push(Linked { page: place.page, element, map, link: Link::Surround, counts });
}

/// Whether a scale bar's map comes in on its page: one whose map doesn't is left out, said, and
/// nothing else of it counted.
pub(super) fn bar_on_page(item: Node, place: &Placed, tally: &mut Tally) -> bool {
    let on = on_page(tally, item.attribute("mapUuid").map(str::trim).unwrap_or_default(), place.page);
    tally.unlinked += usize::from(!on);
    on
}

/// A scale bar, linked to its map's frame; a numeric one (`1:25,000`) as a text printing the
/// scale. Its look as RustGIS's nearest, said where it differs.
pub(super) fn scale_bar_item(
    item: Node,
    place: &Placed,
    id: Option<String>,
    fade: impl Fn(Rgba) -> Rgba,
    target: &mut ProjectLayout,
    tally: &mut Tally,
) {
    let map = item.attribute("mapUuid").map(str::trim).unwrap_or_default().to_string();
    let mut counts = Counts::default();
    let (size, text_color, font) = text_style(item, &mut counts);
    let style = item.attribute("style").map(str::trim).unwrap_or("Single Box");
    let name = name_or(id, "Scale bar");
    let bounds = (place.x, place.y, place.w, place.h);
    if style == "Numeric" {
        let kept = size.clamp(1.0, 400.0);
        counts.numeric_sizes += usize::from(kept != size);
        let mut kind = ElementKind::text("{scale}", kept, fade(text_color), false);
        if let ElementKind::Text { align, valign, font_name, rotation, .. } = &mut kind {
            // Across: left 0, centre 1, right 2; QGIS centres it down its box.
            *align = match num(item, "alignment").map_or(0, |a| a as i64) {
                1 => TextAlign::Center,
                2 => TextAlign::Right,
                _ => TextAlign::Left,
            };
            *valign = TextVAlign::Middle;
            *font_name = font;
            *rotation = crate::layout::rotation(place.turn);
        }
        let element = target.layout.add(name, bounds, kind);
        if let Some(e) = target.layout.element_mut(element) {
            e.background = backdrop(item, true, place.dpi, &fade);
        }
        // QGIS's number format (`1:25'000.5`) as RustGIS's (`1:25,000`), said.
        counts.numeric_formats += 1;
        tally.linked.push(Linked { page: place.page, element, map, link: Link::Numeric, counts });
        return;
    }
    let (style, exact) = match style {
        "Single Box" => (ScaleBarStyle::Alternating, true),
        "Line Ticks Up" => (ScaleBarStyle::Line, true),
        "stepped" => (ScaleBarStyle::Stepped, true),
        "Line Ticks Middle" | "Line Ticks Down" => (ScaleBarStyle::Line, false),
        // A double box, a hollow bar and a style of a plugin: RustGIS's alternating bar.
        _ => (ScaleBarStyle::Alternating, false),
    };
    counts.bar_styles += usize::from(!exact);
    let line = style != ScaleBarStyle::Alternating;
    // Its lines' colour (a line's), its dark divisions' and its light ones'.
    let stroke = symbol_color(item, "lineSymbol").or_else(|| child(item, "strokeColor").and_then(rgba_of)).unwrap_or(Rgba::rgb(0, 0, 0));
    let dark = symbol_color(item, "fillSymbol1").or_else(|| child(item, "fillColor").and_then(rgba_of)).unwrap_or(Rgba::rgb(0, 0, 0));
    let light =
        symbol_color(item, "fillSymbol2").or_else(|| child(item, "fillColor2").and_then(rgba_of)).unwrap_or(Rgba::rgb(255, 255, 255));
    // RustGIS draws a bar's lines, dark divisions and labels in one colour: its dark divisions'
    // (a line's lines'); another in QGIS's is drawn in it, said.
    let drawn = if line { stroke } else { dark };
    // Switched off (transparent), RustGIS would draw the bar's labels so too: its text's colour,
    // said with the colours below.
    let color = if drawn.a() == 0 { text_color } else { drawn };
    // Its ticks' (a line's divisions' and subdivisions') colours too.
    let ticks = ["divisionLineSymbol", "subdivisionLineSymbol"].iter().filter_map(|t| symbol_color(item, t)).any(|c| line && c != color);
    // The symbols it draws with (a box's fills and outline, a line's line and ticks): one of several
    // layers, patterned, dashed, outlined or of another kind, drawn in a plain colour.
    let drawn_with: &[&str] =
        if line { &["lineSymbol", "divisionLineSymbol", "subdivisionLineSymbol"] } else { &["lineSymbol", "fillSymbol1", "fillSymbol2"] };
    counts.bar_symbols += usize::from(drawn_with.iter().any(|t| symbol_not_plain(item, t)));
    counts.bar_colors += usize::from(drawn.a() == 0 || text_color != color || (!line && stroke != color) || ticks);
    // QGIS writes these in lower case; a hand-edited file may not.
    let unit_type = item.attribute("unitType").map_or_else(|| "meters".to_owned(), |u| u.trim().to_ascii_lowercase());
    let (units, abbr) = match unit_type.as_str() {
        "meters" | "m" => (ScaleUnits::Meters, Some("m")),
        "km" | "kilometers" => (ScaleUnits::Kilometers, Some("km")),
        "feet" | "ft" => (ScaleUnits::Feet, Some("ft")),
        "mi" | "miles" => (ScaleUnits::Miles, Some("mi")),
        // Map units, degrees, yards, nautical miles, centimetres, millimetres: RustGIS's choice
        // (millimetres to kilometres), said.
        _ => (ScaleUnits::Auto, None),
    };
    counts.bar_units += usize::from(abbr.is_none());
    // The label QGIS prints for its units: none where it is RustGIS's abbreviation, and none in
    // RustGIS's choice of units (its own abbreviation, for what it counts in).
    // No label written (QGIS before it had one): the abbreviation, as QGIS prints then. One
    // written empty prints none, in both.
    let label = item.attribute("unitLabelString").unwrap_or(abbr.unwrap_or_default());
    let unit_label = (abbr.is_some() && Some(label) != abbr).then(|| {
        counts.cut_texts += usize::from(label.chars().nth(MAX_UNIT_LABEL_CHARS).is_some());
        counts.braces += usize::from(label.contains(['{', '}']));
        as_written(&label.chars().take(MAX_UNIT_LABEL_CHARS).collect::<String>())
    });
    let count = |k: &str, max: usize, least: usize| {
        let n = num(item, k).map_or(least as f64, f64::trunc);
        (n.clamp(least as f64, max as f64) as usize, !(least as f64..=max as f64).contains(&n))
    };
    let (divisions, more) = count("numSegments", MAX_SCALE_DIVISIONS, 1);
    let (before, more_before) = count("numSegmentsLeft", MAX_SCALE_BEFORE_ZERO, 0);
    counts.bar_divisions += usize::from(more || more_before);
    // QGIS splits one division into those before zero; RustGIS draws each whole, so the bar
    // reaches further left than QGIS's, said.
    counts.bar_left_split += usize::from(before > 1);
    // Subdivisions of its divisions: QGIS draws them on its line styles only (a box bar's are
    // drawn as none, as QGIS 4.4 does); left out, said.
    counts.bar_subdivisions += usize::from(line && num(item, "numSubdivisions").is_some_and(|n| n > 1.0));
    // Its division values: QGIS's fixed (`segmentSizeMode` 0, its default) kept as the bar's
    // division length (#3741), in its units, or in metres where RustGIS chooses the units; one
    // fitted between its bar's least and most widths (1), in units RustGIS can't measure in metres
    // (degrees, map units, inches and others it doesn't convert) or out of the lengths a bar
    // takes: RustGIS picks its own to fill the bar's box, said.
    let division_value = fixed_division(item, units, &unit_type);
    counts.bar_values += usize::from(division_value.is_none());
    // Its labels over the middle of their division (1), its bar in the middle or right of its box,
    // its height, its lines' width and its spacing other than RustGIS's (3 mm, 0.3 mm): drawn as
    // RustGIS draws a bar.
    // A width in millimetres, points, pixels (at 96 dpi) or inches; in map units it can't be
    // compared, and is said.
    let width = match symbol_number(item, "lineSymbol", "line_width") {
        Some(w) => match symbol_prop(item, "lineSymbol", "line_width_unit").unwrap_or_default().to_ascii_lowercase().as_str() {
            // As QGIS reads a unit: any case, none or empty millimetres.
            "mm" | "" => Some(w),
            "point" => Some(w * 25.4 / 72.0),
            "pixel" => Some(w * 25.4 / 96.0),
            "inch" => Some(w * 25.4),
            _ => Some(f64::NAN),
        },
        // QGIS's older bars: their outline width, in millimetres.
        None => num(item, "outlineWidth"),
    };
    counts.bar_layout += usize::from(
        num(item, "labelHorizontalPlacement").is_some_and(|p| p != 0.0)
            || num(item, "alignment").is_some_and(|a| a != 0.0)
            || num(item, "height").is_some_and(|h| (h - 3.0).abs() > 1e-9)
            // The room between its labels and its bar (3 mm) and inside its box (1 mm).
            || num(item, "labelBarSpace").is_some_and(|v| (v - 3.0).abs() > 1e-9)
            || num(item, "boxContentSpace").is_some_and(|v| (v - 1.0).abs() > 1e-9)
            || width.is_some_and(|w| w.is_nan() || (w - 0.3).abs() > 1e-9),
    );
    let mut kind = ElementKind::scale_bar(0);
    if let ElementKind::ScaleBar {
        units: u,
        divisions: d,
        style: s,
        color: c,
        fill,
        text_size,
        divisions_before_zero,
        label_position,
        unit_label: ul,
        fit,
        font_name,
        division_value: dv,
        ..
    } = &mut kind
    {
        *dv = division_value;
        (*u, *d, *s, *c, *fill) = (units, divisions, style, fade(color), fade(light));
        *text_size = size.clamp(*LAYOUT_TEXT_SIZE.start(), *LAYOUT_TEXT_SIZE.end());
        *divisions_before_zero = before;
        *label_position = if num(item, "labelVerticalPlacement").is_some_and(|p| p == 1.0) {
            ScaleLabelPosition::Below
        } else {
            ScaleLabelPosition::Above
        };
        *ul = unit_label;
        *fit = ScaleBarFit::AdjustDivisionValue;
        *font_name = font;
    }
    counts.bar_text_sizes += usize::from(!LAYOUT_TEXT_SIZE.contains(&size));
    let element = target.layout.add(name, bounds, kind);
    if let Some(e) = target.layout.element_mut(element) {
        e.background = backdrop(item, true, place.dpi, &fade);
    }
    tally.linked.push(Linked { page: place.page, element, map, link: Link::Surround, counts });
}

/// A QGIS scale bar's fixed division length (`segmentSizeMode` 0 or none, a positive
/// `numUnitsPerSegment` in its `unitType`) as RustGIS keeps it: in `units`, or in metres where
/// RustGIS chooses the units (`Auto`) and the unit is a length it converts. `None` for a fitted
/// bar, a length in degrees, map units or any other unit not converted below (such as inches), or
/// one outside the lengths a bar takes.
fn fixed_division(item: Node, units: ScaleUnits, unit_type: &str) -> Option<f64> {
    if num(item, "segmentSizeMode").is_some_and(|m| m != 0.0) {
        return None;
    }
    let value = num(item, "numUnitsPerSegment").filter(|v| v.is_finite() && *v > 0.0)?;
    let value = match units {
        ScaleUnits::Auto => {
            let metres = match unit_type {
                "nautical miles" | "nm" | "nautical" => 1852.0,
                "yd" | "yards" => 0.9144,
                "cm" | "centimeters" => 0.01,
                "mm" | "millimeters" => 0.001,
                _ => return None,
            };
            value * metres
        }
        _ => value,
    };
    (MIN_SCALE_DIVISION_VALUE..=MAX_SCALE_DIVISION_VALUE).contains(&value).then_some(value)
}

/// A surround's text style (`text-style`): its size in points, colour and installed font; its
/// bold, italic, underline, buffer and shadow, which a scale bar's text lacks, counted.
fn text_style(item: Node, counts: &mut Counts) -> (f64, Rgba, Option<String>) {
    let Some(s) = child(item, "text-style") else { return (10.0, Rgba::rgb(0, 0, 0), None) };
    let (bold, italic) = labels::bold_italic(s);
    let styled = bold
        || italic
        || s.attribute("forcedBold") == Some("1")
        || s.attribute("forcedItalic") == Some("1")
        || s.attribute("fontUnderline") == Some("1")
        || s.attribute("fontStrikeout") == Some("1")
        || child(s, "text-buffer").is_some_and(|n| n.attribute("bufferDraw") == Some("1"))
        || child(s, "shadow").is_some_and(|n| n.attribute("shadowDraw") == Some("1"))
        || child(s, "background").is_some_and(|n| n.attribute("shapeDraw") == Some("1"));
    counts.bar_text_styles += usize::from(styled);
    let unit = s.attribute("fontSizeUnit").unwrap_or("Point");
    let size = labels::points(num(s, "fontSize").unwrap_or(10.0), unit, "scale bar text sizes", "", &mut counts.notes);
    let opacity = num(s, "textOpacity").unwrap_or(1.0).clamp(0.0, 1.0);
    let c = s.attribute("textColor").and_then(color).unwrap_or(Rgba::rgb(0, 0, 0));
    let c = c.with_alpha((f64::from(c.a()) * opacity).round() as u8);
    let font = s.attribute("fontFamily").map(str::trim).filter(|f| !f.is_empty() && !annotation::generic(f)).map(str::to_string);
    (size, c, font)
}

/// A property of a symbol held under `tag` (its first layer switched on's `key`).
pub(super) fn symbol_prop(item: Node, tag: &str, key: &str) -> Option<String> {
    let symbol = child(item, tag)?.descendants().find(|d| d.has_tag_name("symbol"))?;
    let layer = first_enabled(symbol)?;
    super::super::prop(&super::super::props(layer), key).map(|v| v.trim().to_string())
}

/// A number of a symbol held under `tag` (its first layer switched on's property `key`).
pub(super) fn symbol_number(item: Node, tag: &str, key: &str) -> Option<f64> {
    symbol_prop(item, tag, key)?.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// A symbol's first layer switched on (`enabled` other than 0), as the symbol reader takes them.
fn first_enabled<'a, 'i>(symbol: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    symbol.children().find(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0"))
}

/// Whether a symbol held under `tag` is more than a plain colour: several layers switched on, or
/// its layer not a simple fill or line, or patterned or dashed (a `style` or `line_style` other
/// than solid or none, a dash of its own), or a fill with an outline of its own.
pub(super) fn symbol_not_plain(item: Node, tag: &str) -> bool {
    let Some(symbol) = child(item, tag).and_then(|t| t.descendants().find(|d| d.has_tag_name("symbol"))) else { return false };
    let mut on = symbol.children().filter(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0"));
    let Some(layer) = on.next() else { return false };
    if on.next().is_some() || !matches!(layer.attribute("class"), Some("SimpleFill" | "SimpleLine") | None) {
        return true;
    }
    let props = super::super::props(layer);
    let prop = |k: &str| super::super::prop(&props, k).map(str::trim);
    ["style", "line_style"].iter().any(|k| prop(k).is_some_and(|v| !matches!(v, "solid" | "no")))
        || prop("use_custom_dash") == Some("1")
        || (layer.attribute("class") == Some("SimpleFill") && prop("outline_style").is_some_and(|v| v != "no"))
}

/// The colour of a symbol held under `tag` (its first layer's fill or line colour, of those
/// switched on), faded by the symbol's own opacity (`alpha`); a symbol with none switched on draws
/// nothing: transparent.
pub(super) fn symbol_color(item: Node, tag: &str) -> Option<Rgba> {
    let symbol = child(item, tag)?.descendants().find(|d| d.has_tag_name("symbol"))?;
    let Some(layer) = first_enabled(symbol) else { return Some(Rgba::new(0, 0, 0, 0)) };
    let props = super::super::props(layer);
    let c = super::super::prop(&props, "color").or_else(|| super::super::prop(&props, "line_color")).and_then(color)?;
    // A fill or line switched off (`style`, `line_style` "no") draws nothing: transparent.
    let off = |k: &str| super::super::prop(&props, k).is_some_and(|v| v.trim() == "no");
    let alpha = if off("style") || off("line_style") { 0.0 } else { num(symbol, "alpha").unwrap_or(1.0).clamp(0.0, 1.0) };
    Some(c.with_alpha((f64::from(c.a()) * alpha).round() as u8))
}
