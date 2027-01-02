//! QGIS's interpolated line: its colour and width follow a value that runs evenly from one end of
//! the line to the other, the colour through a ramp. Read as a stroke that fades between the
//! colours at its ends ([`LineGradient`]); what two colours and one width don't hold is noted.

use super::*;
use crate::qgis::in_points;
use crate::symbology::LineGradient;

/// The data-defined settings the values at a line's ends come from.
const COLOR_ENDS: [&str; 2] = ["lineStartColorValue", "lineEndColorValue"];
const WIDTH_ENDS: [&str; 2] = ["lineStartWidthValue", "lineEndWidthValue"];

/// Whether the data-defined setting `name` of `node` is one of an interpolated line's ends, which
/// [`interpolated_line`] reads.
pub(super) fn is_end(node: Node, name: &str) -> bool {
    node.attribute("class") == Some("InterpolatedLine") && (COLOR_ENDS.contains(&name) || WIDTH_ENDS.contains(&name))
}

/// The values the settings `names` give a line's two ends, where both are plain numbers: not a
/// field's, an expression's or a transformer's, which differ by feature or transform the value.
fn ends(l: Node, names: [&str; 2]) -> Option<(f64, f64)> {
    let set = active_properties(l);
    let number = |name: &str| {
        let property = set.iter().find(|(n, _)| *n == name)?.1;
        if transformer(property).is_some() {
            return None;
        }
        let text = match option(property, "type").map(str::trim) {
            Some("1") => option(property, "val")?,
            Some("2") => return None,
            Some("3") => expression(property)?,
            _ => expression(property).or_else(|| option(property, "val"))?,
        };
        text.trim().parse::<f64>().ok().filter(|v| v.is_finite())
    };
    Some((number(names[0])?, number(names[1])?))
}

/// The option `name` of a node's `Option`s, at any depth in them.
fn nested<'a, 'i>(l: Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    l.children().filter(|c| c.has_tag_name("Option")).flat_map(|c| c.descendants()).find(|o| o.attribute("name") == Some(name))
}

/// The colours of the line's ramp by their value, lowest first; those that don't read are noted. In
/// steps, the last may have no bound (infinity).
fn ramp(l: Node, layer: &str, report: &mut Report) -> Vec<(f64, Rgba)> {
    let Some(items) = nested(l, "color_ramp_shader_items_list") else { return Vec::new() };
    let items = items.children().filter(|i| i.has_tag_name("Option"));
    let mut stops: Vec<(f64, Rgba)> = items
        .clone()
        .filter_map(|i| {
            Some((option(i, "value")?.trim().parse::<f64>().ok().filter(|v| !v.is_nan())?, option(i, "color").and_then(color)?))
        })
        .collect();
    stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    let unread = items.count().saturating_sub(stops.len());
    if unread > 0 {
        let text = format!("{unread} of an interpolated line's colour ramp colours, which don't read");
        report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, text);
    }
    stops
}

/// A ramp's colour at `v`, its first or last past its ends: in steps (`stepped`), the first whose
/// value `v` isn't past; else between the two around it. Where the ramp jumps at `v`, the colour just
/// above it (`above`) or just below.
fn color_at(stops: &[(f64, Rgba)], v: f64, stepped: bool, above: bool) -> Option<Rgba> {
    let after = stops.partition_point(|s| s.0 < v || (s.0 == v && above && !stepped));
    let next = stops.get(after).or(stops.last())?;
    let last = after.checked_sub(1).and_then(|i| stops.get(i)).unwrap_or(next);
    let span = next.0 - last.0;
    Some(if !stepped && span > 0.0 { last.1.lerp(next.1, (v - last.0) / span) } else { next.1 })
}

/// Whether two colours are the same but for rounding.
fn alike(a: Rgba, b: Rgba) -> bool {
    [(a.r(), b.r()), (a.g(), b.g()), (a.b(), b.b()), (a.a(), b.a())].iter().all(|(x, y)| x.abs_diff(*y) <= 2)
}

/// The colour, or the two colours it fades between, of an interpolated line (its settings `p`):
/// `None` where it draws none.
fn colours(l: Node, p: &Props, layer: &str, report: &mut Report) -> Option<LineGradient> {
    let same = |c: Rgba| LineGradient { from: c, to: c };
    if prop(p, "coloring_method") != Some("1") {
        let one = prop(p, "single_color").and_then(color);
        if one.is_none() {
            report.lost(layer, NoteKind::Skipped, LossCode::DroppedSymbolLayers, "interpolated lines whose colour doesn't read");
        }
        return one.map(same);
    }
    let setting = |name: &str| nested(l, name).and_then(|o| o.attribute("value")).unwrap_or("0");
    // Blended between its colours; else in steps, or each colour at its own value alone.
    let (stepped, exact) = (setting("color_ramp_shader_type") != "0", setting("color_ramp_shader_type") == "2");
    let mut stops = ramp(l, layer, report);
    if !stepped {
        stops.retain(|s| s.0.is_finite());
    }
    let (Some(first), Some(last)) = (stops.first(), stops.last()) else {
        report.lost(layer, NoteKind::Skipped, LossCode::DroppedSymbolLayers, "interpolated lines whose colour ramp has no colours");
        return None;
    };
    let mut left_out = |text: &str| report.lost(layer, NoteKind::Skipped, LossCode::DroppedSymbolLayers, text);
    let known = ends(l, COLOR_ENDS);
    // The values that are drawn: up to the last step, and, where QGIS leaves out those past the
    // ramp's own range, in it.
    let bound = |name: &str| nested(l, name)?.attribute("value")?.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    let clipped = setting("color_ramp_shader_value_out_of_range") == "1";
    let bottom = if clipped { bound("color_ramp_shader_minimum_value").unwrap_or(first.0) } else { f64::NEG_INFINITY };
    let top = if clipped { bound("color_ramp_shader_maximum_value").unwrap_or(last.0) } else { f64::INFINITY };
    let top = if stepped { top.min(last.0) } else { top };
    if let Some((start, end)) = known {
        let (low, high) = (start.min(end), start.max(end));
        if low > top || high < bottom || (exact && !stops.iter().any(|s| s.0 >= low && s.0 <= high)) {
            left_out("interpolated lines whose values are all outside their colour ramp");
            return None;
        }
    }
    let mut near = |text: &str| report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, text);
    let Some((start, end)) = known else {
        near(
            "interpolated lines whose values at their ends aren't two numbers (a field, an expression or none), drawn in one colour, the middle of their ramp",
        );
        let middle = if stepped { stops.get(stops.len() / 2).map(|s| s.1) } else { None };
        return middle.or_else(|| color_at(&stops, first.0 + (last.0 - first.0) / 2.0, false, true)).map(same);
    };
    let at = |v: f64, above: bool| color_at(&stops, v, stepped, above);
    let fade = LineGradient { from: at(start, end > start)?, to: at(end, start > end)? };
    let (low, high) = (start.min(end), start.max(end));
    let undrawn = low < bottom || high > top || (exact && low < high);
    let mut between = stops.iter().filter(|s| s.0 > low && s.0 < high);
    let uneven = (stepped && fade.from != fade.to) || undrawn;
    if uneven || between.any(|(v, c)| !alike(*c, fade.from.lerp(fade.to, (v - start) / (end - start)))) {
        if fade.from.a() == 0 && fade.to.a() == 0 {
            let text = "interpolated lines clear at both ends, which show only between them";
            report.lost(layer, NoteKind::Skipped, LossCode::DroppedSymbolLayers, text);
            return None;
        }
        near("interpolated lines whose colours aren't one even fade, drawn with the colours at their ends alone");
    }
    Some(fade)
}

/// Converts a finite width `v` in `unit` to points, keeping positive overflow above
/// [`MAX_STROKE_WIDTH`] so [`interpolated_line`] clamps and reports it instead of turning it to 0.
/// One below 0, which a stroke can't be, is 0, noted.
fn width_points(v: f64, unit: Option<&str>, reference: Option<f64>, layer: &str, report: &mut Report) -> f32 {
    let pt = in_points(v, unit, reference, layer, report);
    if pt < 0.0 {
        let text = "interpolated lines of a width below 0, taken as 0";
        report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, text);
    }
    if pt.is_nan() { 0.0 } else { pt.clamp(0.0, 1000.0) as f32 }
}

/// The width of an interpolated line (its settings `p`), in points: one that changes along it, the
/// one halfway. `None` where its widths are all left undrawn.
fn width(l: Node, p: &Props, reference: Option<f64>, layer: &str, report: &mut Report) -> Option<f32> {
    let unit = prop(p, "line_width_unit").or(prop(p, SYMBOL_UNIT));
    if prop(p, "width_varying_is_variable_width") != Some("1") {
        let v = prop(p, "line_width").and_then(|s| s.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
        return Some(v.map_or(0.26 * 96.0 / 25.4, |v| width_points(v, unit, reference, layer, report)));
    }
    let number = |k: &str, new: f64| prop(p, k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(new);
    let (low, high) = (number("width_varying_minimum_value", 0.0), number("width_varying_maximum_value", 10.0));
    let (least, most) = (number("width_varying_minimum_width", 0.26), number("width_varying_maximum_width", 3.0));
    let absolute = prop(p, "width_varying_use_absolute_value") == Some("1");
    let ignored = prop(p, "width_varying_ignore_out_of_range") == Some("1");
    // The width at a value, none where it isn't drawn.
    let at = |v: f64| {
        let v = if absolute { v.abs() } else { v };
        let t = if high > low {
            let half_span = high / 2.0 - low / 2.0;
            ((v / 2.0 - low / 2.0) / half_span).clamp(0.0, 1.0)
        } else if v > high {
            1.0
        } else {
            0.0
        };
        (!ignored || (v >= low && v <= high)).then_some(least * (1.0 - t) + most * t)
    };
    let known = ends(l, WIDTH_ENDS);
    let (start, end) = known.unwrap_or((low, high));
    // It runs evenly from one of these values to the next: the ends, and where it turns between them.
    let turns = [low, high, 0.0, -low, -high].into_iter().filter(|v| *v > start.min(end) && *v < start.max(end));
    let widths: Vec<Option<f64>> = [start, end].into_iter().chain(turns).map(at).collect();
    if widths.iter().all(Option::is_none) {
        let text = "interpolated lines whose widths are all outside the range they are drawn in";
        report.lost(layer, NoteKind::Skipped, LossCode::DroppedSymbolLayers, text);
        return None;
    }
    if known.is_none() || widths.iter().any(|w| w.is_none() || *w != at(start)) {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            "interpolated lines whose width changes along them, drawn in one width, the one halfway",
        );
    }
    let halfway = start / 2.0 + end / 2.0;
    Some(width_points(at(halfway).or(at(start)).or(at(end)).unwrap_or(least), unit, reference, layer, report))
}

/// An interpolated line (its settings `p`) as a stroke, drawn from its first vertex to its last;
/// `None` for one that draws nothing.
pub(super) fn interpolated_line(
    l: Node,
    p: &Props,
    reference: Option<f64>,
    levels: bool,
    layer: &str,
    report: &mut Report,
) -> Option<LineStroke> {
    let fade = colours(l, p, layer, report)?;
    if fade.from.a() == 0 && fade.to.a() == 0 {
        return None;
    }
    let one = fade.from == fade.to;
    // What QGIS shows with the ramp turned off, kept under the gradient. An export writes the colour
    // halfway along for a stroke with none of its own, so that one is read back as none.
    let own = || prop(p, "single_color").and_then(color).filter(|c| *c != fade.from.lerp(fade.to, 0.5));
    let stroke = LineStroke {
        color: if one { Some(fade.from) } else { own() },
        gradient: (!one).then_some(fade),
        width: Some(width(l, p, reference, layer, report)?),
        level: pass_of(l, levels, layer, report),
        ..LineStroke::default()
    };
    let clamped = stroke.clamped();
    if clamped.width != stroke.width {
        let text = format!("interpolated lines wider than {MAX_STROKE_WIDTH} points, drawn {MAX_STROKE_WIDTH} wide");
        report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, text);
    }
    Some(clamped)
}
