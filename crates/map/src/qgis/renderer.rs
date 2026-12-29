//! QGIS renderers (`<renderer-v2>`) as RustGIS ones: single symbol, categorized (Unique Values, by
//! a field or an expression), graduated (Graduated Colors), rule-based (Unique Values on one field
//! or by an expression), the null renderer, 2.5D (an extrusion), the heat map, point clusters and
//! displacement (each with the renderer inside it), and the renderers that wrap another (inverted
//! polygons, merged features) by the one inside.

use std::collections::BTreeMap;

use roxmltree::Node;
use rustgis_data::loss::LossCode;

use super::symbol::{self, Converted};
use super::{NoteKind, QGIS_SCALE, Report, Style, child, expr, two_places};
use crate::color::Ramp;
use crate::symbol_by::{SizeBy, SizeScaling, SymbolBy};
use crate::symbology::{ClassMethod, LineStroke, Renderer, Symbol};

/// The expression a cluster's circle is filled by from its points' colour (QGIS's own colour
/// where they differ): read as a cluster of no fill of its own.
pub(super) const CLUSTER_COLOUR: &str = "@cluster_color";

/// The most classes a renderer is imported with: every feature is matched against them.
pub(super) const MAX_CLASSES: usize = 4096;

/// Renderer `r`'s reference scale (`referencescale`), QGIS's own, if it has one.
pub(super) fn reference_scale(r: Node) -> Option<f64> {
    r.attribute("referencescale").and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0)
}

/// Reads the renderer `r` into `style`: its renderer, a line layer's strokes, and its reference
/// scale and symbol levels.
pub(super) fn read(r: Node, layer: &str, style: &mut Style, report: &mut Report) {
    read_depth(r, layer, style, report, 0);
    // A renderer read (a heat map's too) sets the layer's shadow and glow, to none where QGIS
    // draws no effect.
    if style.renderer.is_some() || style.heat.is_some() {
        style.shadow.get_or_insert(None);
        style.glow.get_or_insert(None);
    }
    // Classes switched off are kept only where they matter: in a point cluster or displacement
    // renderer, which leaves them out of its groups. Elsewhere a switched-off class draws
    // nothing either way, and the project needn't require what an older RustGIS can't read.
    if style.cluster.is_none()
        && style.displacement.is_none()
        && let Some(renderer) = style.renderer.as_mut()
    {
        renderer.clear_off();
    }
}

fn read_depth(r: Node, layer: &str, style: &mut Style, report: &mut Report, depth: usize) {
    // QGIS's reference scale (its own scale, at 96 dpi): kept for sizes in map units.
    let reference = reference_scale(r);
    if let Some(s) = reference {
        style.reference_scale = Some((s * QGIS_SCALE).clamp(1.0, 1e9));
    }
    match r.attribute("symbollevels") {
        Some("1") => style.stroke_levels = Some(true),
        // Off, said so: a style applied to a layer drawn in levels turns them off. On wins over
        // off between a wrapping renderer (read first) and the one it wraps.
        Some("0") if style.stroke_levels.is_none() => style.stroke_levels = Some(false),
        _ => {}
    }
    // Marker layers' passes as levels: the outer renderer's switch (a point cluster or
    // displacement renderer's) reaches the one it wraps.
    let levels = style.stroke_levels == Some(true);
    let order_by = "features drawn in the order QGIS's order-by sets, drawn in the data's order";
    if r.attribute("enableorderby") == Some("1") {
        if r.attribute("type") == Some("25dRenderer") {
            // A 2.5D renderer's order-by is QGIS's farthest-first: RustGIS paints its extrusions
            // by their depth itself, in the oblique and the tilted view alike, so it is said only
            // for a layer left flat.
            style.extrusion_flat_notes.push(order_by.to_string());
        } else {
            report.approximated(layer, order_by);
        }
    }
    // The renderer's own effect is the layer's, drawn under all of it as QGIS draws it; a wrapper's
    // wins over the one inside it, read after: how the one inside would be drawn isn't said.
    let had = (style.shadow.flatten().is_some(), style.glow.flatten().is_some());
    if let Some(fx) = super::effects::read_taking(r, reference, layer, report, (!had.0, !had.1))
        && take_effects(style, fx)
    {
        super::effects::dropped(report, layer, "a shadow or glow of the renderer inside another renderer that has its own");
    }
    // The symbols the renderer names, by name.
    let symbols: BTreeMap<String, Node> = child(r, "symbols")
        .map(|s| {
            s.children()
                .filter(|c| c.has_tag_name("symbol"))
                .filter_map(|c| Some((c.attribute("name")?.to_string(), c)))
                .take(MAX_CLASSES * 2)
                .collect()
        })
        .unwrap_or_default();
    // The first symbol turned by a field turns the layer's markers.
    let rotation = std::cell::RefCell::new(None);
    let turned = symbols.values().any(|n| symbol::turns_by_field(*n));
    // Every symbol's data-defined expressions: the first that has any are the layer's.
    let by: std::cell::RefCell<Vec<(SymbolBy, Option<SizeBy>)>> = std::cell::RefCell::new(Vec::new());
    // Every symbol layer's shadows and glows.
    let effects: std::cell::RefCell<Vec<super::effects::Effects>> = std::cell::RefCell::new(Vec::new());
    let read = |n: Node, report: &mut Report| {
        let c = symbol::read(n, reference, turned, levels, layer, report);
        if let Ok(mut all) = effects.try_borrow_mut() {
            all.extend(c.effects.iter().copied());
        }
        if let (Some(r), Ok(mut had)) = (&c.rotation, rotation.try_borrow_mut())
            && *had.get_or_insert_with(|| r.clone()) != *r
        {
            report.approximated(layer, "marker layers turned by different fields, all turned by the first");
        }
        if let Ok(mut all) = by.try_borrow_mut()
            && !all.iter().any(|(by, sized)| *by == c.by && *sized == c.sized)
        {
            all.push((c.by.clone(), c.sized.clone()));
        }
        c
    };
    let sym = |name: Option<&str>, report: &mut Report| -> Option<Converted> { symbols.get(name?).map(|n| read(*n, report)) };
    let kind = r.attribute("type").unwrap_or_default();
    match kind {
        "singleSymbol" => {
            let Some(c) = sym(Some("0"), report).or_else(|| symbols.values().next().map(|n| read(*n, report))) else {
                return;
            };
            single(style, &c);
        }
        "nullSymbol" => nothing_drawn(style),
        "categorizedSymbol" => categorized(r, layer, style, report, &sym),
        "graduatedSymbol" => graduated(r, layer, style, report, &sym),
        "RuleRenderer" => rules(r, layer, style, report, &sym),
        "25dRenderer" => two_and_a_half_d(r, layer, style, report, read),
        "pointCluster" | "pointDisplacement" => {
            if let Some(inner) = child(r, "renderer-v2").filter(|_| depth < 8) {
                read_depth(inner, layer, style, report, depth + 1);
            }
            // Around a renderer that draws no point, QGIS groups none: nor does RustGIS.
            if !style.draws_nothing {
                grouping(r, kind, layer, style, report);
            }
        }
        "invertedPolygonRenderer" | "mergedFeatureRenderer" => {
            let inner = child(r, "renderer-v2").filter(|_| depth < 8);
            let inverted = kind == "invertedPolygonRenderer";
            // An inverted polygon renderer around a merged feature renderer QGIS 4.4 draws as
            // nothing at all: nor does RustGIS (the other way round, it is filled outside the
            // merged polygons, as with "Merge polygons before rendering").
            if inverted && inner.is_some_and(|i| i.attribute("type") == Some("mergedFeatureRenderer")) {
                // Said by `Style::check_merged`, which knows whether the layer is one of graphics.
                style.inverted_around_merged = true;
                nothing_drawn(style);
            } else if inner.is_none() {
                let (what, code) = if inverted {
                    ("inverted polygon", LossCode::ApproximatedPolygonsInverted)
                } else {
                    ("merged feature", LossCode::ApproximatedMergedFeatures)
                };
                report.lost(
                    layer,
                    NoteKind::Approximated,
                    code,
                    format!("its {what} renderer, which has no renderer inside it to draw with"),
                );
            } else {
                if inverted {
                    style.inverted = true;
                    // QGIS's "Merge polygons before rendering".
                    style.merged_first |= r.attribute("preprocessing") == Some("1");
                } else {
                    style.merged = true;
                }
                if let Some(inner) = inner {
                    read_depth(inner, layer, style, report, depth + 1);
                }
                // A renderer inside it that draws no symbol RustGIS reads (a single symbol without
                // its symbol), or a heat map, which the wrapper doesn't go with: said here, as
                // `Style::apply` takes the wrapper only with a renderer.
                if style.renderer.is_none() {
                    let (what, code) = if inverted {
                        ("inverted polygon", LossCode::ApproximatedPolygonsInverted)
                    } else {
                        ("merged feature", LossCode::ApproximatedMergedFeatures)
                    };
                    let text = if style.heat.is_some() {
                        format!("its {what} renderer, around a heat map renderer: the heat map drawn without it")
                    } else {
                        format!("its {what} renderer, whose renderer inside it has nothing to draw with")
                    };
                    report.lost(layer, NoteKind::Approximated, code, text);
                }
            }
        }
        "heatmapRenderer" => heatmap(r, layer, style, report),
        other => report.skipped(layer, format!("its {other} renderer")),
    }
    // Those of the symbols the renderer keeps, where it set them; else every symbol's read.
    let read_all = effects.try_borrow_mut().map(|mut all| std::mem::take(&mut *all)).unwrap_or_default();
    let effects = match style.kept_effects.take() {
        Some(kept) => kept.into_iter().map(|(shadow, glow)| super::effects::Effects { shadow, glow }).collect(),
        None => read_all,
    };
    symbol_effects(&effects, layer, style, report);
    // A renderer read here (not by the one inside a wrapper) says whether its markers turn.
    let wrapper = matches!(kind, "pointCluster" | "pointDisplacement" | "invertedPolygonRenderer" | "mergedFeatureRenderer");
    if style.renderer.is_some() && !wrapper {
        style.marker_rotation = Some(rotation.try_borrow().ok().and_then(|r| r.clone()));
        let read = by.try_borrow().map(|b| b.clone()).unwrap_or_default();
        let lines = symbols.values().any(|n| n.attribute("type") == Some("line"));
        let mut all = sized_by_range(read, lines, style);
        // A switched-off class draws nothing: expressions applied to every feature would paint it.
        let off =
            r.descendants().any(|n| (n.has_tag_name("category") || n.has_tag_name("range")) && n.attribute("render") == Some("false"));
        if off && !all.iter().any(SymbolBy::is_empty) {
            all.push(SymbolBy::default());
        }
        // The expressions apply to every feature: each kept only when every symbol has the same.
        let mut one = all.first().cloned().unwrap_or_default();
        let mut differ = false;
        for by in all.iter().skip(1) {
            for (had, is) in [
                (&mut one.size, &by.size),
                (&mut one.fill, &by.fill),
                (&mut one.stroke, &by.stroke),
                (&mut one.stroke_width, &by.stroke_width),
                (&mut one.angle, &by.angle),
            ] {
                if had != is {
                    (*had, differ) = (None, true);
                }
            }
        }
        if differ {
            report.skipped(layer, "data-defined settings that differ between its classes (or a class switched off)");
        }
        style.symbol_by = Some(one);
        // Its polygons' outlines: one level for the layer. With every kept class's outline at its
        // top fill's pass, each is drawn with that fill; else all at the highest any class sets.
        let all = std::mem::take(&mut style.outlines);
        let level = if all.iter().all(|o| o.pass == o.top) { None } else { all.iter().map(|o| o.pass).max() };
        if let Some(l) = level
            && all.iter().any(|o| o.pass != l)
        {
            report.lost(
                layer,
                NoteKind::Approximated,
                LossCode::ApproximatedLevels,
                format!("polygon outlines at different symbol levels in its classes, all drawn at level {l}"),
            );
        }
        style.fill_outline_level = Some(level);
    }
}

/// Gives `style` the shadow and the glow of `fx` it hasn't one of yet: renderers are read outermost
/// first, so a wrapper's shadow wins over the one inside it. Whether `fx` had one `style` already
/// had.
fn take_effects(style: &mut Style, fx: super::effects::Effects) -> bool {
    let mut lost = false;
    if let Some(sh) = fx.shadow {
        match style.shadow {
            Some(Some(_)) => lost = true,
            _ => style.shadow = Some(Some(sh)),
        }
    }
    if let Some(g) = fx.glow {
        match style.glow {
            Some(Some(_)) => lost = true,
            _ => style.glow = Some(Some(g)),
        }
    }
    lost
}

/// Its symbol layers' shadows and glows (`all`) as the layer's, where the renderer gave it none: the
/// first of each, drawn under the whole layer rather than under each feature's symbol layer in
/// turn, as QGIS draws it. Different ones, or ones besides the renderer's, are noted.
fn symbol_effects(all: &[super::effects::Effects], layer: &str, style: &mut Style, report: &mut Report) {
    if all.is_empty() {
        return;
    }
    let shadow = all.iter().find_map(|f| f.shadow);
    let glow = all.iter().find_map(|f| f.glow);
    let had = (style.shadow.flatten().is_some(), style.glow.flatten().is_some());
    if take_effects(style, super::effects::Effects { shadow, glow }) {
        super::effects::dropped(report, layer, "its symbol layers' shadows and glows besides the layer's own");
    }
    if (shadow.is_some() && !had.0) || (glow.is_some() && !had.1) {
        super::effects::approximated(
            report,
            layer,
            "a symbol layer's drop shadow or outer glow, drawn under the whole layer, not under each feature in turn",
        );
    }
    // Only a kind taken from them can be drawn as their first; one the renderer had is left out.
    let differ = (!had.0 && all.iter().any(|f| f.shadow.is_some_and(|sh| Some(sh) != shadow)))
        || (!had.1 && all.iter().any(|f| f.glow.is_some_and(|g| Some(g) != glow)));
    if differ {
        super::effects::approximated(report, layer, "different shadows and glows in its symbol layers or classes, all drawn as the first");
    }
}

/// A renderer's classifying attribute as a field: `name` or `"name"` (a quote in it doubled, as
/// QGIS writes one: `"roof""height"`); `None` for an expression.
pub(super) fn field_name(attr: &str) -> Option<String> {
    let a = attr.trim();
    if let Some(quoted) = a.strip_prefix('"').and_then(|s| s.strip_suffix('"')) {
        // Each quote inside doubled; a lone one ends the name, so this is more than a name.
        let name = quoted.replace("\"\"", "\"");
        return (!name.is_empty() && quoted.matches('"').count() == 2 * name.matches('"').count()).then_some(name);
    }
    (!a.is_empty() && a.chars().all(|c| c.is_alphanumeric() || c == '_')).then(|| a.to_string())
}

/// QGIS's 2.5D renderer as RustGIS's extrusion: polygons raised by the height its layer variable
/// `qgis_25d_height` gives (an expression: a number, a field, or a field times a number here; in
/// the layer's units, made metres where the layer is added, [`super::Style::check_extrusion`]),
/// roofs of its roof colour, walls shaded when its wall shading is on, and a cast shadow when its
/// shadow is. QGIS draws the roof shifted by the height at its angle (`qgis_25d_angle`, 70° from
/// east by default) on the map; RustGIS's oblique view raises it straight up the screen.
fn two_and_a_half_d<'a, 'i>(
    r: Node<'a, 'i>,
    layer: &str,
    style: &mut Style,
    report: &mut Report,
    read: impl Fn(Node<'a, 'i>, &mut Report) -> Converted,
) {
    // Its symbol's layers: the shadow (a glow under the footprint), the walls, the roof.
    let unread = "its 2.5D renderer, whose symbol isn't the roof, walls and shadow QGIS writes: drawn flat";
    // A 2.5D renderer whose height or symbol can't be read lies flat: an extrusion the layer had
    // is taken off.
    style.extrusion = Some(None);
    let Some(symbol) = child(r, "symbol") else {
        report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, unread);
        return;
    };
    let layers: Vec<Node> = symbol.children().filter(|c| c.has_tag_name("layer")).collect();
    let sub = |i: usize| layers.get(i).and_then(|l| child(*l, "symbol"));
    let fill_of = |n: Node| child(n, "layer").and_then(|l| super::prop(&super::props(l), "color").and_then(super::color));
    let Some(roof) = sub(2) else {
        report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, unread);
        return;
    };
    // Read as the renderer's other symbols are, so the roof's data-defined colours and outline
    // are the layer's (the extrusion draws by them).
    let c = read(roof, report);
    // Its stacked outlines too, as a single symbol's.
    style.line_strokes = Some(if c.stacked() { c.strokes.clone() } else { Vec::new() });
    style.fill_layers = Some(c.fills.clone());
    let roof_fill = c.symbol.fill;
    style.renderer = Some(Renderer::Single(c.symbol));
    style.outlines.extend(c.outline_level);
    let wall = sub(1);
    // Wall shading: QGIS's walls lighter or darker by the way they face.
    let shading = wall
        .and_then(|w| child(w, "layer"))
        .is_some_and(|l| symbol::active_properties_in(l, "data_defined_properties").iter().any(|(name, _)| *name == "fillColor"));
    let glow = layers.first().and_then(|l| l.descendants().find(|e| e.has_tag_name("effect") && e.attribute("type") == Some("outerGlow")));
    let glow_props = glow.map(super::props).unwrap_or_default();
    let shadow = glow.is_some() && super::prop(&glow_props, "enabled").is_none_or(|on| on == "1");
    let vars = layer_variables(r);
    let var = |name: &str| vars.iter().find(|(n, _)| n == name).map(|(_, v)| v.trim());
    let Some(height) = var("qgis_25d_height").filter(|h| !h.is_empty()) else {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            "its 2.5D height, which isn't set (QGIS draws such a layer flat): drawn flat",
        );
        return;
    };
    let Some((field, height, factor)) = extrusion_height(height) else {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            format!(
                "its 2.5D height `{}`, which RustGIS's extrusion doesn't take (a number above 0, a field, or a field times a number above 0): drawn flat",
                super::quoted_expression(height)
            ),
        );
        return;
    };
    style.extrusion = Some(Some(crate::effects::Extrusion {
        field,
        height,
        factor,
        face_culling: true,
        lighting: shading,
        shadows: shadow,
        base_field: None,
        base: 0.0,
    }));
    // QGIS's default angle when none is set; one that is no number is noted without a figure.
    let angle = match var("qgis_25d_angle").filter(|a| !a.is_empty()) {
        None => Some(70.0),
        Some(a) => a.parse::<f64>().ok().filter(|a| a.is_finite()),
    };
    let at = angle.map_or("QGIS's angle".to_string(), |a| format!("QGIS's {}° from east", super::two_places(a)));
    let mut notes =
        vec![format!("its 2.5D renderer, drawn as an extrusion: roofs raised straight up the map (RustGIS's oblique view), not at {at}")];
    if let Some(w) = wall.and_then(fill_of)
        && w.with_alpha(255) != roof_fill.with_alpha(255)
    {
        notes.push(format!("its 2.5D walls' colour ({}), drawn as its roofs' colour shaded", w.hex()));
    }
    if shadow {
        notes.push("its 2.5D shadow, a glow around each footprint, drawn as RustGIS's cast shadow".into());
    }
    for n in &notes {
        report.approximated(layer, n.clone());
    }
    style.extrusion_notes = notes;
}

/// QGIS's heat map renderer as RustGIS's heat map ([`crate::effects::HeatMap`]): its radius in
/// millimetres, points, pixels or inches as RustGIS points, in metres as metres, and in map units
/// as the map's units (made metres where the layer is added, [`super::Style::check_heat`]); its
/// weight expression; its fixed maximum (0: the densest place in the view, as RustGIS's); and its
/// colour ramp. Its render quality sets how coarse QGIS's cells are: RustGIS picks its own, noted.
fn heatmap(r: Node, layer: &str, style: &mut Style, report: &mut Report) {
    // Noted once read, and kept so they can be taken back where no heat map is drawn.
    let mut notes: Vec<(NoteKind, String)> = Vec::new();
    let mut note = |kind: NoteKind, text: String| notes.push((kind, text));
    let num = |k: &str| r.attribute(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
    let mut heat = crate::effects::HeatMap::default();
    // QGIS's default radius: 50 in its unit (50 millimetres in its default unit). Its unit by
    // number (`Qgis::RenderUnit`); QGIS reads anything else (a unit's name) as millimetres, as
    // here, noted.
    let radius = match r.attribute("radius").map(str::trim) {
        None => 50.0,
        Some(v) => num("radius").unwrap_or_else(|| {
            let shown: String = v.chars().take(40).collect();
            note(
                NoteKind::Approximated,
                format!("its heat map radius `{shown}`, which doesn't read: taken as 50 in its unit, QGIS's default"),
            );
            50.0
        }),
    };
    let mm = radius * 96.0 / 25.4;
    (heat.radius, heat.metres) = match r.attribute("radius_unit").map(str::trim).unwrap_or("0") {
        "0" => (mm, false),
        "4" => (radius * 96.0 / 72.0, false),
        "2" => (radius, false),
        "5" => (radius * 96.0, false),
        "7" => (radius, true),
        "1" => {
            style.heat_in_map_units = true;
            (radius, true)
        }
        other => {
            let unit = match other {
                "3" => "percent".to_string(),
                "6" => "an unknown unit".to_string(),
                o => format!("unit `{}`", super::quoted_expression(o)),
            };
            note(NoteKind::Approximated, format!("its heat map radius in {unit}, taken as millimetres"));
            (mm, false)
        }
    };
    let limited = r
        .attribute("radius_map_unit_scale")
        .is_some_and(|v| v.trim_start_matches("3x:").split(',').any(|n| n.trim().parse::<f64>().is_ok_and(|n| n != 0.0)));
    if heat.metres && limited {
        note(NoteKind::Approximated, "its heat map radius's size limits, left out".into());
    }
    // Kept as written: a field of its name is looked up before it is read as an expression, once
    // the layer's fields are known ([`super::Style::check_heat`]).
    heat.weight = r.attribute("weight_expression").map(str::trim).filter(|w| !w.is_empty()).map(str::to_string);
    // The data isn't read here, so whether a weight goes below 0 isn't known: said as a may,
    // not a loss.
    let may = heat
        .weight
        .is_some()
        .then(|| "its heat map weight, where a weight below 0 adds nothing (QGIS takes it off), if there is one".to_string());
    // QGIS takes a maximum that doesn't read, or isn't above 0, as none: the densest place.
    heat.max = num("max_value").filter(|m| *m > 0.0);
    match child(r, "colorramp").and_then(|c| heat_ramp(c, &mut note)) {
        Some((ramp, first)) => {
            heat.ramp = ramp;
            // QGIS paints its ramp's first colour wherever no point reaches; RustGIS fades the
            // lowest densities to transparent (alike where that colour is transparent).
            if first.a() > 0 {
                note(
                    NoteKind::Approximated,
                    format!(
                        "its heat map's lowest density, which QGIS paints over the whole view in its ramp's first colour ({}): faded to transparent",
                        first.hex()
                    ),
                );
            }
        }
        None => {
            let kind = child(r, "colorramp").and_then(|c| c.attribute("type")).filter(|k| !matches!(*k, "gradient" | "preset"));
            let kind = kind.map(|k| format!("{} ", k.chars().take(40).collect::<String>())).unwrap_or_default();
            note(NoteKind::Approximated, format!("its heat map {kind}colour ramp, which isn't read: drawn with Inferno"));
        }
    }
    if r.attribute("quality").is_some_and(|q| q.trim() != "3") {
        note(NoteKind::Approximated, "its heat map render quality, which RustGIS picks for itself".into());
    }
    let legend = "its heat map legend's colour bar settings and labels, left out: RustGIS draws its own colour bar";
    note(NoteKind::Approximated, legend.into());
    // How it is drawn otherwise than in QGIS: a loss of its look, of its code's kind (a part
    // left out of the heat map is drawn otherwise all the same).
    for (_, text) in &notes {
        report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, text.clone());
    }
    let mut notes: Vec<(NoteKind, Option<LossCode>, String)> =
        notes.into_iter().map(|(_, t)| (NoteKind::Approximated, Some(LossCode::ApproximatedQgisImport), t)).collect();
    if let Some(t) = may {
        report.note(layer, NoteKind::Approximated, t.clone());
        notes.push((NoteKind::Approximated, None, t));
    }
    style.heat = Some(heat);
    style.heat_notes = notes;
}

/// QGIS's point cluster or displacement renderer (`kind`) as RustGIS's clusters
/// ([`crate::effects::Cluster`]) or displacement ([`crate::effects::Displacement`]) on a point
/// layer, the renderer inside it read as the layer's: its distance on the page; a cluster's
/// symbol as its circle's size, fill and outline and the colour of the number written on it; a
/// displacement's placement, ring colour and width, the room added to the ring, and its centre
/// symbol's fill and size. What RustGIS draws otherwise is noted, and taken back where the layer
/// draws neither ([`super::Style::not_grouped`]). Inside another of them, only the outer one is
/// drawn, as RustGIS draws one; around a heat map, the heat map is.
fn grouping(r: Node, kind: &str, layer: &str, style: &mut Style, report: &mut Report) {
    use crate::effects::{Cluster, Displacement, Placement};
    let cluster = kind == "pointCluster";
    let what = if cluster { "point cluster" } else { "point displacement" };
    if style.heat.is_some() {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            format!("its {what} renderer around a heat map, which is drawn alone"),
        );
        return;
    }
    let mut notes: Vec<(NoteKind, String)> = Vec::new();
    let mut note = |kind: NoteKind, text: String| notes.push((kind, text));
    // One inside it gives way, its notes with it.
    if style.cluster.is_some() || style.displacement.is_some() {
        for (k, loss, t) in std::mem::take(&mut style.grouping_notes) {
            report.forget_coded(layer, k, loss, &t);
        }
        let inner = if style.cluster.is_some() { "point cluster" } else { "point displacement" };
        note(NoteKind::Skipped, format!("the {inner} renderer inside its {what} renderer (RustGIS draws one of them: the outer)"));
        (style.cluster, style.displacement) = (None, None);
    }
    let distance = grouping_distance(r, what, &mut note);
    let centre = child(r, "symbol");
    // RustGIS draws the centre in its own way: the symbol's shadows and glows are left out, said
    // (coded) with the other grouping notes, so they go where the grouping does.
    let mut fx = Report::default();
    if let Some(sym) = centre
        && !super::symbol::left_out(marker_layers(sym).0.into_iter(), None, layer, &mut fx).is_empty()
    {
        super::effects::dropped(&mut fx, layer, format!("drop shadows and outer glows of a {what} renderer's own symbol"));
    }
    let mut coded: Vec<(NoteKind, Option<LossCode>, String)> = Vec::new();
    for n in fx.notes {
        for _ in 0..n.count.max(1) {
            match n.loss {
                Some(code) => report.lost(layer, n.kind, code, n.text.clone()),
                None => report.note(layer, n.kind, n.text.clone()),
            }
            coded.push((n.kind, n.loss, n.text.clone()));
        }
    }
    if cluster {
        let mut c = Cluster { distance, ..Cluster::default() };
        match centre {
            Some(sym) => {
                let fill_by = style.symbol_by.as_ref().is_some_and(|b| b.fill.is_some());
                cluster_symbol(sym, &mut c, style.renderer.as_ref(), fill_by, &mut note);
            }
            // Its symbol left out: QGIS's own, a 4 mm circle in its red with the number in white.
            None => c.fill = Some(crate::Rgba::rgb(245, 75, 80)),
        }
        style.cluster = Some(c);
    } else {
        let mut d = Displacement { distance, ..Displacement::default() };
        let num = |k: &str, or: f64| r.attribute(k).map_or(Some(or), |v| v.trim().parse::<f64>().ok().filter(|v| v.is_finite()));
        d.placement = match r.attribute("placement").map(str::trim).unwrap_or("0") {
            "0" => Placement::Ring,
            "1" => Placement::Rings,
            "2" => Placement::Grid,
            other => {
                let shown = super::quoted_expression(other);
                note(NoteKind::Approximated, format!("its point displacement placement `{shown}`, which doesn't read: placed on a ring"));
                Placement::Ring
            }
        };
        // QGIS draws no ring where its colour doesn't read (noted) or is clear.
        let ring = r.attribute("circleColor");
        if let Some(v) = ring.filter(|v| super::color(v).is_none()) {
            let v = super::quoted_expression(v);
            note(
                NoteKind::Approximated,
                format!("its point displacement ring colour `{v}`, which doesn't read: no ring drawn, as in QGIS"),
            );
        }
        d.ring = ring.and_then(super::color).filter(|c| c.a() > 0);
        // In millimetres, as QGIS draws them.
        let mm = |v: f64| v * crate::layout::PT_PER_MM;
        let held = |name: &str, v: Option<f64>, hi: f64, or: f64, note: &mut dyn FnMut(NoteKind, String)| match v {
            Some(v) if (0.0..=hi).contains(&mm(v)) => mm(v),
            Some(v) => {
                note(
                    NoteKind::Approximated,
                    format!("its point displacement {name} of {} mm, held to RustGIS's 0 to {} points", two_places(v), two_places(hi)),
                );
                mm(v).clamp(0.0, hi)
            }
            None => {
                note(NoteKind::Approximated, format!("its point displacement {name}, which doesn't read: taken as QGIS's default"));
                or
            }
        };
        d.ring_width = held("ring width", num("circleWidth", 0.4), crate::effects::DISPLACEMENT_RING_WIDTH_POINTS, d.ring_width, &mut note);
        d.gap = held("ring's added radius", num("circleRadiusAddition", 0.0), crate::effects::DISPLACEMENT_GAP_POINTS, 0.0, &mut note);
        if let Some(sym) = centre {
            centre_symbol(sym, &mut d, &mut note);
        }
        if let Some(field) = r.attribute("labelAttributeName").map(str::trim).filter(|f| !f.is_empty()) {
            let shown: String = field.chars().take(40).collect();
            note(
                NoteKind::Skipped,
                format!(
                    "its point displacement labels of `{shown}` beside each displaced point (the layer's own labels stay at each point's place)"
                ),
            );
        }
        style.displacement = Some(d);
    }
    // How they are drawn otherwise than in QGIS: a loss of the layer's look, of its code's kind.
    for (_, text) in &notes {
        report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, text.clone());
    }
    style
        .grouping_notes
        .extend(notes.into_iter().map(|(_, t)| (NoteKind::Approximated, Some(LossCode::ApproximatedQgisImport), t)).chain(coded));
}

/// A point cluster or displacement renderer's distance (`tolerance` in its `toleranceUnit`) in
/// RustGIS points on the page, held to RustGIS's range. One in map units (QGIS's unit where none
/// is saved) or metres has no fixed size on the page: QGIS's default 3 mm, noted.
fn grouping_distance(r: Node, what: &str, note: &mut impl FnMut(NoteKind, String)) -> f64 {
    use crate::layout::PT_PER_MM;
    let (lo, hi) = crate::effects::CLUSTER_DISTANCE_POINTS;
    // QGIS reads a distance that isn't a number as 0.
    let v = r.attribute("tolerance").map_or(0.00001, |v| v.trim().parse::<f64>().ok().filter(|v| v.is_finite()).unwrap_or(0.0));
    let pt = match r.attribute("toleranceUnit").map(str::trim).unwrap_or("MapUnit") {
        "MM" => v * PT_PER_MM,
        "Point" => v * 96.0 / 72.0,
        "Pixel" => v,
        "Inch" => v * 96.0,
        unit => {
            note(
                NoteKind::Approximated,
                format!(
                    "its {what} distance in {}, taken as QGIS's default 3 mm on the page (RustGIS groups points by where they are drawn)",
                    unit_name(unit)
                ),
            );
            return 3.0 * PT_PER_MM;
        }
    };
    if !(lo..=hi).contains(&pt) {
        note(NoteKind::Approximated, format!("its {what} distance of {} points, held to RustGIS's {lo} to {hi}", shown_points(pt)));
    }
    pt.clamp(lo, hi)
}

/// A marker symbol's enabled layers (as [`super::symbol::read`] takes them) and its opacity.
fn marker_layers<'a, 'i>(sym: Node<'a, 'i>) -> (Vec<Node<'a, 'i>>, f32) {
    // All of its enabled layers; the callers note those they don't draw.
    let layers = sym.children().filter(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0")).collect();
    let alpha = sym.attribute("alpha").and_then(|a| a.trim().parse::<f32>().ok()).filter(|a| a.is_finite()).unwrap_or(1.0).clamp(0.0, 1.0);
    (layers, alpha)
}

/// The size in RustGIS points of a simple or font marker's settings `p` (QGIS's 2 mm where it
/// has none); else why it has none, for a note: a size in map units, metres, percent or another
/// unit, which have no fixed size on the page, or one that isn't a number.
fn marker_size(p: &[(String, String)]) -> Result<f64, String> {
    let v = match super::prop(p, "size") {
        None => 2.0,
        Some(v) => v.trim().parse::<f64>().ok().filter(|v| v.is_finite()).ok_or_else(|| "that isn't a number".to_string())?,
    };
    match super::prop(p, "size_unit").map(str::trim).unwrap_or("MM") {
        "MM" => Ok(v * crate::layout::PT_PER_MM),
        "Point" => Ok(v * 96.0 / 72.0),
        "Pixel" => Ok(v),
        "Inch" => Ok(v * 96.0),
        o => Err(format!("in {}", unit_name(o))),
    }
}

/// A QGIS unit RustGIS has no fixed page size for, named for a note.
fn unit_name(unit: &str) -> String {
    match unit {
        "MapUnit" => "map units".to_string(),
        "RenderMetersInMapUnits" => "metres".to_string(),
        "Percentage" => "percent".to_string(),
        o => format!("unit `{}`", super::quoted_expression(o)),
    }
}

/// Notes the settings of a grouping symbol's layer `l` (its `what`) set by expressions, which
/// RustGIS draws as set; `but` names one read elsewhere.
fn data_defined_notes(l: Node, what: &str, but: Option<&str>, note: &mut impl FnMut(NoteKind, String)) {
    let names: Vec<String> = super::symbol::active_properties_in(l, "data_defined_properties")
        .into_iter()
        .map(|(name, _)| name)
        .filter(|name| Some(*name) != but)
        .map(super::quoted_expression)
        .collect();
    if !names.is_empty() {
        note(
            NoteKind::Approximated,
            format!("its {what}'s settings set by expressions ({}), drawn with their fixed values", names.join(", ")),
        );
    }
}

/// A number of points for a note: to two places, or "more than RustGIS holds" where converting
/// it overflowed.
fn shown_points(v: f64) -> String {
    if v.is_finite() { two_places(v) } else { "more than RustGIS holds".into() }
}

/// The colour of a marker's setting `key` in `p`: `or` (QGIS's default, called `shown` in a note)
/// where it has none, and where it has one that doesn't read, noted as `what`.
fn colour_or(
    p: &[(String, String)],
    key: &str,
    or: crate::Rgba,
    what: &str,
    shown: &str,
    note: &mut impl FnMut(NoteKind, String),
) -> crate::Rgba {
    let Some(v) = super::prop(p, key) else { return or };
    super::color(v).unwrap_or_else(|| {
        let v = super::quoted_expression(v);
        note(NoteKind::Approximated, format!("its {what} `{v}`, which doesn't read: drawn {shown}"));
        or
    })
}

/// Notes how a marker's outline (its settings `p`, of `what`) is drawn otherwise than QGIS draws
/// it: RustGIS draws it solid, half a point wide. A width up to a point (about 0.26 mm, QGIS's
/// hairline 0 among them) passes unnoted.
fn outline_notes(p: &[(String, String)], what: &str, note: &mut impl FnMut(NoteKind, String)) {
    let style = super::prop(p, "outline_style").map(str::trim).unwrap_or("solid");
    if style != "solid" && style != "no" {
        let shown = super::quoted_expression(style);
        note(NoteKind::Approximated, format!("its {what}'s outline style `{shown}`, drawn solid"));
    }
    let Some(w) = super::prop(p, "outline_width").and_then(|v| v.trim().parse::<f64>().ok()).filter(|w| w.is_finite()) else { return };
    let unit = super::prop(p, "outline_width_unit").map(str::trim).unwrap_or("MM");
    let points = match unit {
        "MM" => Some(w * crate::layout::PT_PER_MM),
        "Point" => Some(w * 96.0 / 72.0),
        "Pixel" => Some(w),
        "Inch" => Some(w * 96.0),
        _ => None,
    };
    match points {
        Some(pt) if pt.is_finite() && pt <= 1.0 => {}
        Some(pt) => note(NoteKind::Approximated, format!("its {what}'s outline {} points wide, drawn half a point wide", shown_points(pt))),
        None if w == 0.0 => {}
        None => {
            note(NoteKind::Approximated, format!("its {what}'s outline width in {}, drawn half a point wide", unit_name(unit)));
        }
    }
}

/// `c` faded by a symbol's opacity `alpha`.
fn faded(c: crate::Rgba, alpha: f32) -> crate::Rgba {
    c.with_alpha((f32::from(c.a()) * alpha).round() as u8)
}

/// A cluster's symbol (`sym`) into `c`: its first simple marker as the circle (its size, fill and
/// outline colour, none of its own where it is filled by its points' colour, [`CLUSTER_COLOUR`])
/// and a font marker writing `@cluster_size` as the number's colour; another layer, another
/// shape, a number of another size or by another expression (RustGIS writes the count), noted.
/// `renderer` draws the points, `fill_by` whether their fill is set by an expression.
fn cluster_symbol(
    sym: Node,
    c: &mut crate::effects::Cluster,
    renderer: Option<&Renderer>,
    fill_by: bool,
    note: &mut impl FnMut(NoteKind, String),
) {
    let (layers, alpha) = marker_layers(sym);
    let mut circle = None;
    let mut count = None;
    let mut others = 0;
    for l in &layers {
        // The expression its characters are written by, where it writes the number of points.
        let writes_count = || {
            super::symbol::active_properties_in(*l, "data_defined_properties")
                .into_iter()
                .filter(|(name, _)| *name == "char")
                .find_map(|(_, p)| super::symbol::property_text(p).filter(|t| t.contains("@cluster_size")))
        };
        match l.attribute("class") {
            Some("SimpleMarker") if circle.is_none() => {
                // Filled by its points' colour (QGIS's `@cluster_color`, its own colour where they
                // differ): RustGIS's cluster of no fill of its own.
                let by_points = super::symbol::active_properties_in(*l, "data_defined_properties")
                    .into_iter()
                    .filter(|(name, _)| *name == "fillColor")
                    .find_map(|(_, p)| super::symbol::property_text(p))
                    .is_some_and(|t| t.trim() == CLUSTER_COLOUR);
                data_defined_notes(*l, "cluster symbol", by_points.then_some("fillColor"), note);
                circle = Some((super::props(*l), by_points));
            }
            Some("FontMarker") if count.is_none() => match writes_count() {
                Some(e) => {
                    data_defined_notes(*l, "cluster symbol's number", Some("char"), note);
                    count = Some((super::props(*l), e));
                }
                None => others += 1,
            },
            _ => others += 1,
        }
    }
    // A number of its own: none unless a layer writes it.
    c.count = None;
    match &circle {
        Some((p, by_points)) => {
            let shape = super::prop(p, "name").map(str::trim).unwrap_or("circle");
            if shape != "circle" {
                let shown = super::quoted_expression(shape);
                note(NoteKind::Approximated, format!("its cluster symbol's {shown} shape, drawn as a circle"));
            }
            c.fill = Some(faded(colour_or(p, "color", crate::Rgba::rgb(255, 0, 0), "cluster symbol's colour", "red", note), alpha));
            if *by_points {
                // Where they differ, QGIS fills it with its own colour, RustGIS with the first
                // point's symbol's: alike where every point is drawn with one symbol.
                if fill_by || !matches!(renderer, Some(Renderer::Single(_)) | None) {
                    note(
                        NoteKind::Approximated,
                        "its cluster symbol's colour where its points' colours differ, drawn as the first point's".into(),
                    );
                }
                c.fill = match renderer {
                    // A symbol faded: its points' one colour, as faded (QGIS fades it so).
                    // (Not one whose fill an expression sets: its colours differ.)
                    Some(Renderer::Single(s)) if alpha < 1.0 && !fill_by => Some(faded(s.fill, alpha)),
                    _ if alpha < 1.0 => {
                        note(
                            NoteKind::Approximated,
                            format!("its cluster symbol's opacity ({alpha}), drawn in its points' colours as they are"),
                        );
                        None
                    }
                    _ => None,
                };
            }
            let none = super::prop(p, "outline_style").map(str::trim) == Some("no");
            if !none {
                outline_notes(p, "cluster symbol", note);
            }
            c.outline = if none {
                crate::Rgba::new(0, 0, 0, 0)
            } else {
                faded(
                    colour_or(p, "outline_color", crate::Rgba::rgb(35, 35, 35), "cluster symbol's outline colour", "dark grey", note),
                    alpha,
                )
            };
            let (lo, hi) = crate::effects::CLUSTER_SIZE_POINTS;
            match marker_size(p) {
                Ok(s) => {
                    if !(lo..=hi).contains(&s) {
                        note(
                            NoteKind::Approximated,
                            format!("its cluster symbol's size of {} points, held to RustGIS's {lo} to {hi}", shown_points(s)),
                        );
                    }
                    c.size = s.clamp(lo, hi);
                }
                Err(why) => note(NoteKind::Approximated, format!("its cluster symbol's size {why}, taken as QGIS's default 4 mm")),
            }
        }
        None => {
            note(NoteKind::Approximated, "its cluster symbol, which has no simple marker: drawn as a circle in the points' colour".into())
        }
    }
    if let Some((p, expression)) = &count {
        // Written in RustGIS's label font, a sans-serif as QGIS's default DejaVu Sans is.
        if let Some(font) = super::prop(p, "font").map(str::trim).filter(|f| !f.is_empty() && *f != "DejaVu Sans") {
            let shown = super::quoted_expression(font);
            note(NoteKind::Approximated, format!("its cluster symbol's number in the font `{shown}`, written in RustGIS's label font"));
        }
        c.count = Some(faded(colour_or(p, "color", crate::Rgba::rgb(0, 0, 0), "cluster symbol's number colour", "black", note), alpha));
        // RustGIS writes it at four fifths of the circle as drawn, as QGIS's default symbol does.
        if !marker_size(p).is_ok_and(|s| (s / c.size - 0.8).abs() <= 0.1) {
            note(NoteKind::Approximated, "its cluster symbol's number, written at four fifths of the circle's size".into());
        }
        // Only the number itself, as QGIS's default symbol writes it.
        if expression.trim() != "@cluster_size" {
            let shown = super::quoted_expression(expression);
            note(NoteKind::Approximated, format!("its cluster symbol's text by the expression `{shown}`, written as the number of points"));
        }
    }
    if others > 0 {
        note(NoteKind::Skipped, format!("{others} of its cluster symbol's layers (RustGIS draws a circle and the number of its points)"));
    }
}

/// A displacement's centre symbol (`sym`) into `d`: its first simple marker's fill, outline and
/// size, the circle RustGIS draws; none with no layer drawn. A clear one keeps its room and draws
/// nothing, as QGIS's does. One with no simple marker keeps its room (its first layer's size), its
/// layers not drawn, noted; another shape, or layers past the first simple marker, noted.
fn centre_symbol(sym: Node, d: &mut crate::effects::Displacement, note: &mut impl FnMut(NoteKind, String)) {
    let (layers, alpha) = marker_layers(sym);
    let first = layers.iter().position(|l| l.attribute("class") == Some("SimpleMarker"));
    let others = layers.len() - usize::from(first.is_some());
    if others > 0 {
        let drawn = if first.is_some() {
            "RustGIS draws a circle"
        } else {
            "no simple marker among them: the centre is drawn empty, its room kept"
        };
        note(NoteKind::Skipped, format!("{others} of its point displacement centre symbol's layers ({drawn})"));
    }
    let Some(&centre) = first.and_then(|i| layers.get(i)) else {
        // QGIS lays the points out around the symbol's size whatever it draws.
        match layers.first() {
            Some(l) => {
                d.centre = Some(crate::Rgba::new(0, 0, 0, 0));
                d.centre_outline = None;
                centre_size(&super::props(*l), d, note);
            }
            None => d.centre = None,
        }
        return;
    };
    data_defined_notes(centre, "point displacement centre symbol", None, note);
    let p = super::props(centre);
    let shape = super::prop(&p, "name").map(str::trim).unwrap_or("circle");
    if shape != "circle" {
        let shown = super::quoted_expression(shape);
        note(NoteKind::Approximated, format!("its point displacement centre symbol's {shown} shape, drawn as a circle"));
    }
    // Its opacity fades its fill and outline alike; wholly clear, it draws nothing and keeps its
    // place among the displaced points, as QGIS's does whatever its opacity.
    d.centre =
        Some(faded(colour_or(&p, "color", crate::Rgba::rgb(255, 0, 0), "point displacement centre symbol's colour", "red", note), alpha));
    d.centre_outline = if super::prop(&p, "outline_style").map(str::trim) == Some("no") {
        None
    } else {
        outline_notes(&p, "point displacement centre symbol", note);
        let o = colour_or(
            &p,
            "outline_color",
            crate::effects::CENTRE_OUTLINE,
            "point displacement centre symbol's outline colour",
            "dark grey",
            note,
        );
        Some(faded(o, alpha)).filter(|o| o.a() > 0)
    };
    centre_size(&p, d, note);
    // A clear circle of no size and no outline (as RustGIS writes none) keeps no room: none.
    if d.centre.is_some_and(|c| c.a() == 0) && d.centre_outline.is_none() && d.centre_size == 0.0 {
        d.centre = None;
    }
}

/// The centre symbol's size from its marker layer's settings `p` into `d`, held to RustGIS's
/// range; one RustGIS can't size (in map units, or not a number), QGIS's default 2 mm, noted.
fn centre_size(p: &[(String, String)], d: &mut crate::effects::Displacement, note: &mut impl FnMut(NoteKind, String)) {
    let hi = crate::effects::DISPLACEMENT_CENTRE_POINTS;
    match marker_size(p) {
        Ok(s) => {
            if !(0.0..=hi).contains(&s) {
                note(
                    NoteKind::Approximated,
                    format!("its point displacement centre symbol's size of {} points, held to RustGIS's 0 to {hi}", shown_points(s)),
                );
            }
            d.centre_size = s.clamp(0.0, hi);
        }
        Err(why) => {
            note(NoteKind::Approximated, format!("its point displacement centre symbol's size {why}, taken as QGIS's default 2 mm"))
        }
    }
}

/// A heat map's QGIS colour ramp (`<colorramp>`) as a RustGIS ramp, and its first colour: a
/// gradient with its stops, or a preset ramp's n colours as QGIS steps them, each in an equal
/// n-th of the densities. Another kind isn't read.
fn heat_ramp(c: Node, note: &mut impl FnMut(NoteKind, String)) -> Option<(Ramp, crate::Rgba)> {
    use crate::color::{CustomRamp, MAX_RAMP_STOPS, RampKind};
    let p = super::props(c);
    let get = |k: &str| p.iter().find(|(n, _)| n == k).map(|(_, v)| v.as_str());
    let kind = c.attribute("type").or(get("rampType")).unwrap_or("gradient");
    let stops: Vec<(Option<f64>, crate::Rgba)> = match kind {
        "gradient" => {
            let (first, last) = (get("color1").and_then(super::color)?, get("color2").and_then(super::color)?);
            let read = super::symbol::read_gradient_stops(get("stops").unwrap_or_default(), MAX_RAMP_STOPS - 2);
            let inner = read.stops;
            if read.unread > 0 {
                note(NoteKind::Skipped, format!("{} of its heat map colour ramp's stops, which don't read", read.unread));
            }
            if inner.len() > MAX_RAMP_STOPS - 2 {
                note(NoteKind::Approximated, format!("its heat map colour ramp's stops past the first {}, left out", MAX_RAMP_STOPS - 2));
            }
            if get("discrete") == Some("1") {
                note(NoteKind::Approximated, "its heat map colour ramp's steps, drawn blended".into());
            }
            // The ramp's colour model, or one a stop sets for its own interval.
            if get("spec").is_some_and(|s| s.trim() != "rgb") || read.other_model > 0 {
                note(NoteKind::Approximated, "its heat map colour ramp, blended in RGB rather than its colour model".into());
            }
            let mut inner: Vec<_> = inner.into_iter().take(MAX_RAMP_STOPS - 2).collect();
            let count = inner.len();
            inner.retain(|s| (0.0..=1.0).contains(&s.at));
            if inner.len() < count {
                note(NoteKind::Skipped, format!("{} of its heat map colour ramp's stops, placed outside the ramp", count - inner.len()));
            }
            inner.sort_by(|a, b| a.at.total_cmp(&b.at));
            std::iter::once((Some(0.0), first))
                .chain(inner.into_iter().map(|s| (Some(f64::from(s.at)), s.color)))
                .chain(std::iter::once((Some(1.0), last)))
                .collect()
        }
        // QGIS gives colour k of n to the densities from k/n to (k+1)/n (its last also to 1): a
        // hard step at each k/n, each colour held across its share.
        "preset" => {
            // In index order, up to the first index missing (as QGIS reads them).
            let mut indexed: Vec<(usize, &str)> =
                p.iter().filter_map(|(k, v)| Some((k.strip_prefix("preset_color_")?.parse::<usize>().ok()?, v.as_str()))).collect();
            indexed.sort_by_key(|(i, _)| *i);
            let given: Vec<&str> = indexed.iter().enumerate().take_while(|(k, (i, _))| k == i).map(|(_, (_, v))| *v).collect();
            let colors: Vec<crate::Rgba> = given.iter().filter_map(|v| super::color(v)).collect();
            if colors.len() < given.len() {
                note(NoteKind::Skipped, format!("{} of its heat map's preset colours, which don't read", given.len() - colors.len()));
            }
            let most = MAX_RAMP_STOPS / 2;
            if colors.len() > most {
                note(NoteKind::Approximated, format!("its heat map's preset colours past the first {most}, left out"));
            }
            let colors = &colors[..colors.len().min(most)];
            let n = colors.len() as f64;
            colors.iter().enumerate().flat_map(|(k, c)| [(Some(k as f64 / n), *c), (Some((k + 1) as f64 / n), *c)]).collect()
        }
        // Another kind: said by the caller, as a ramp that isn't read.
        _ => return None,
    };
    let first = stops.first()?.1;
    let (stops, faint, coarse) = unfaded(stops.into_iter().map(|(at, c)| (at.unwrap_or(0.0), c)).collect());
    if faint {
        note(
            NoteKind::Approximated,
            "its heat map colour ramp below a fifth of the densities, drawn fainter than QGIS draws it where RustGIS's fade from clear can't reach its opacity".into(),
        );
    }
    if coarse {
        note(
            NoteKind::Approximated,
            "its heat map colour ramp below a fifth of the densities, faded between its own stops (too many to add more), so drawn otherwise than QGIS draws it there".into(),
        );
    }
    let ramp = CustomRamp::new("QGIS heat map", RampKind::Sequential, stops.into_iter().map(|(at, c)| (Some(at), c)).collect()).ok()?;
    Some((Ramp::Custom(Box::new(ramp)), first))
}

/// How many positions below [`crate::effects::HEAT_FADE`] a heat map ramp is given, so its fade is
/// taken off between its own stops there too (a fortieth of the ramp apart).
pub(super) const UNFADED_STEPS: usize = 8;

/// A QGIS heat map ramp's stops (by position, 0 to 1, in order) as RustGIS draws QGIS's colours:
/// RustGIS fades the densities below [`crate::effects::HEAT_FADE`] in from clear
/// ([`crate::effects::heat_colour`]), so the stops there are made as much more opaque (one that
/// would pass opaque stays opaque: a ramp opaque at its start keeps RustGIS's fade, noted by the
/// caller). Positions are added there, where the ramp has room for them. The one at 0 takes the
/// opacity the ramp reaches just past it, so RustGIS's fade from there gives QGIS's colours
/// rising from it (no density at all is drawn by neither). It also says whether RustGIS draws a
/// colour there fainter than QGIS does, being more opaque than RustGIS's fade reaches; and
/// whether the fade runs between the ramp's own stops there, with no room to add the positions,
/// where a colour changes between them.
fn unfaded(mut stops: Vec<(f64, crate::Rgba)>) -> (Vec<(f64, crate::Rgba)>, bool, bool) {
    use crate::effects::HEAT_FADE;
    let room = stops.len() + UNFADED_STEPS <= crate::color::MAX_RAMP_STOPS;
    // Without room, the fade runs between the ramp's own stops below it: drawn otherwise than
    // QGIS between two of them (the next past it among them) unless both are clear.
    let coarse = !room && {
        let last_low = stops.iter().rposition(|(at, _)| *at < HEAT_FADE);
        let upto = last_low.map_or(0, |i| (i + 2).min(stops.len()));
        stops.get(..upto).unwrap_or_default().windows(2).any(|w| w[0].1.a() > 0 || w[1].1.a() > 0)
    };
    let mut faint = false;
    if room {
        let colour_at = |stops: &[(f64, crate::Rgba)], t: f64| {
            let i = stops.partition_point(|(at, _)| *at <= t);
            match (i.checked_sub(1).and_then(|i| stops.get(i)), stops.get(i)) {
                (Some((a, x)), Some((b, y))) if b > a => x.lerp(*y, (t - a) / (b - a)),
                (Some((_, x)), _) | (None, Some((_, x))) => *x,
                (None, None) => crate::Rgba::TRANSPARENT,
            }
        };
        let added: Vec<(f64, crate::Rgba)> = (1..=UNFADED_STEPS)
            .map(|k| k as f64 * HEAT_FADE / UNFADED_STEPS as f64)
            .filter(|t| !stops.iter().any(|(at, _)| (at - t).abs() < 1e-9))
            .map(|t| (t, colour_at(&stops, t)))
            .collect();
        stops.extend(added);
        stops.sort_by(|a, b| a.0.total_cmp(&b.0));
    }
    for (at, c) in &mut stops {
        if *at > 0.0 && *at < HEAT_FADE {
            let a = f64::from(c.a()) * HEAT_FADE / *at;
            // Past opaque by more than a written alpha's rounding (half a step, made as much
            // larger): QGIS's colour there is more opaque than RustGIS's fade can draw.
            faint |= a > 255.0 + 0.5 * HEAT_FADE / *at + 1e-9;
            *c = c.with_alpha(a.round().min(255.0) as u8);
        }
    }
    // (Only from a stop the fade was taken off: a ramp with none below the fade, as one with no
    // room for the added positions may be, keeps the stop at 0 as it is.)
    if let Some(a) = stops.iter().find(|(at, _)| *at > 0.0 && *at < HEAT_FADE).map(|(_, c)| c.a()) {
        for (_, c) in stops.iter_mut().filter(|(at, _)| *at <= 0.0) {
            *c = c.with_alpha(a);
        }
    }
    (stops, faint, coarse)
}

/// A 2.5D height expression as an extrusion's field, height and factor: a number (`25`), a field
/// (`"floors"`), a field with the height of a row it gives no number for
/// (`coalesce(to_real("floors"), 4)`), or either field times a number either way round
/// (`"floors" * 3`). A height or factor of 0 or less (QGIS's roof at or below the ground) isn't
/// taken.
pub(super) fn extrusion_height(expr: &str) -> Option<(Option<String>, f64, f64)> {
    let number = |s: &str| s.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    if let Some(h) = number(expr) {
        return (h > 0.0).then_some((None, h, 1.0));
    }
    // A field with the height of a row whose field holds no number, as Export QGIS Style
    // writes RustGIS's (`coalesce(to_real("f"), 12)`).
    let fallback = |s: &str| {
        let inner = s.trim().strip_prefix("coalesce(to_real(")?.strip_suffix(')')?;
        let (f, h) = inner.rsplit_once("),")?;
        Some((field_name(f)?, number(h).filter(|&h| h > 0.0)?))
    };
    let field = |s: &str| field_name(s).map(|f| (f, 0.0)).or_else(|| fallback(s));
    if let Some((f, h)) = field(expr) {
        return Some((Some(f), h, 1.0));
    }
    let (a, b) = split_outside_quotes(expr, '*')?;
    match (field(a), number(b), number(a), field(b)) {
        // (A bare number is never a field here: `2020 * 2` is no field named 2020.)
        (Some((f, h)), Some(k), None, _) | (_, None, Some(k), Some((f, h))) if k > 0.0 => Some((Some(f), h, k)),
        _ => None,
    }
}

/// `expr` split at its one `c` outside double-quoted names (`"height*storey" * 3`); none when
/// there is none or more than one.
fn split_outside_quotes(expr: &str, c: char) -> Option<(&str, &str)> {
    let mut quoted = false;
    let mut at = None;
    for (i, ch) in expr.char_indices() {
        match ch {
            '"' => quoted = !quoted,
            _ if ch == c && !quoted => {
                if at.is_some() {
                    return None;
                }
                at = Some(i);
            }
            _ => {}
        }
    }
    let i = at?;
    Some((&expr[..i], &expr[i + c.len_utf8()..]))
}

/// A layer's 2.5D variables (`qgis_25d_…`, in QGIS's layer scope, as its renderer widget sets
/// them), by name, from the `<customproperties>` beside renderer `r`: QGIS 3.26 and later write
/// them as `<Option>` string lists, earlier ones as `<property>` values.
fn layer_variables(r: Node) -> Vec<(String, String)> {
    // The layer's own properties: beside the renderer, or beside the renderer it sits inside, up
    // to the layer (or the style's root), never another element's.
    let mut scope = r.ancestors().skip(1);
    let custom = loop {
        let Some(p) = scope.next() else { return Vec::new() };
        if let Some(c) = child(p, "customproperties") {
            break c;
        }
        if p.has_tag_name("maplayer") || p.has_tag_name("qgis") {
            return Vec::new();
        }
    };
    let list = |name: &str| -> Vec<String> {
        if let Some(o) = custom.descendants().find(|o| o.has_tag_name("Option") && o.attribute("name") == Some(name)) {
            return o
                .children()
                .filter(|c| c.has_tag_name("Option"))
                .map(|c| c.attribute("value").unwrap_or_default().to_string())
                .collect();
        }
        if let Some(p) = custom.children().find(|p| p.has_tag_name("property") && p.attribute("key") == Some(name)) {
            let values: Vec<String> =
                p.children().filter(|c| c.has_tag_name("value")).map(|c| c.text().unwrap_or_default().to_string()).collect();
            return if values.is_empty() { p.attribute("value").map(str::to_string).into_iter().collect() } else { values };
        }
        Vec::new()
    };
    // Only the 2.5D renderer's own: none of them is left out, however many others the layer has.
    list("variableNames").into_iter().zip(list("variableValues")).filter(|(n, _)| n.starts_with("qgis_25d_")).collect()
}

/// [`field_name`], an expression noted as skipped: Graduated Colors classes only by a field.
fn field_of(attr: &str, layer: &str, report: &mut Report) -> Option<String> {
    let f = field_name(attr);
    if f.is_none() {
        report.skipped(layer, format!("ranges by the expression `{}` (only by a field)", attr.trim()));
    }
    f
}

/// A switched-off class (`render="false"`): it draws nothing.
fn switched_off() -> Converted {
    Converted {
        symbol: symbol::hidden(),
        strokes: Vec::new(),
        rotation: None,
        sized: None,
        by: Default::default(),
        fills: Vec::new(),
        outline_level: None,
        effects: Vec::new(),
    }
}

type SymbolOf<'a> = dyn Fn(Option<&str>, &mut Report) -> Option<Converted> + 'a;

fn categorized(r: Node, layer: &str, style: &mut Style, report: &mut Report, sym: &SymbolOf) {
    let cats: Vec<Node> = child(r, "categories").map(|c| c.children().filter(|n| n.has_tag_name("category")).collect()).unwrap_or_default();
    // By a field, or by an expression (as RustGIS reads it; whether it reads on the layer's
    // fields is checked where the layer is added, and a field's name with spaces or other
    // characters, which QGIS writes unquoted, is taken as that field there).
    let attr = r.attribute("attr").unwrap_or_default();
    let (field, expression) = match field_name(attr) {
        Some(f) => (f, None),
        None => {
            let Some(e) = expr::to_sql(attr) else {
                // Drawn as one: the first switched-on category's symbol (none: nothing drawn, as
                // where a readable expression has none).
                let c = cats.iter().filter(|c| c.attribute("render") != Some("false")).find_map(|c| sym(c.attribute("symbol"), report));
                let drawn = if c.is_some() {
                    "with its first category's symbol (of those switched on)"
                } else {
                    "as nothing: no category is drawn"
                };
                // (Quoted up to 80 characters: one too long to read is longer than `expr::MAX_LEN`.)
                let shown = super::quoted_expression(attr);
                report.approximated(
                    layer,
                    format!("its classes by the expression `{shown}`, empty or too long to read: every feature drawn {drawn}"),
                );
                match c {
                    Some(c) => single(style, &c),
                    None => nothing_drawn(style),
                }
                return;
            };
            // Its first drawn category is taken below, for where the expression can't be read.
            style.categories_by = Some(super::CategoriesBy { qgis: attr.trim().to_string(), first: None });
            (String::new(), Some(e))
        }
    };
    let mut classes: Vec<(String, Symbol)> = Vec::new();
    let (mut class_labels, mut class_strokes) = (BTreeMap::new(), BTreeMap::new());
    let mut other = symbol::hidden();
    // The rest's own legend label, where it has one other than QGIS's.
    let mut other_label = None;
    let mut other_strokes = Vec::new();
    let (mut class_fills, mut other_fills) = (BTreeMap::new(), Vec::new());
    let mut other_outline = None;
    let mut bools: Vec<String> = Vec::new();
    // The classes switched off, and whether the rest is (none listed for it: QGIS draws it not).
    let mut off = std::collections::BTreeSet::new();
    let mut other_off = true;
    for cat in &cats {
        // A switched-off class draws nothing; its symbol isn't read (its field would turn the rest).
        let switched = cat.attribute("render") == Some("false");
        let c = if switched {
            switched_off()
        } else {
            // (A category past the classes kept isn't read: its symbol would count where it draws
            // none. One for the rest still is.)
            let rest = cat.attribute("value").is_none_or(|v| v.is_empty() || v == "NULL");
            if classes.len() >= MAX_CLASSES && !rest {
                report.skipped(layer, format!("categories past the first {MAX_CLASSES}"));
                continue;
            }
            let Some(c) = sym(cat.attribute("symbol"), report) else { continue };
            if let Some(by) = style.categories_by.as_mut().filter(|b| b.first.is_none()) {
                by.first = Some((c.symbol, if c.stacked() { c.strokes.clone() } else { Vec::new() }, c.fills.clone()));
            }
            c
        };
        // A category of several values (QGIS's merged categories) lists them as <val>s, or as a
        // list <Option>.
        let mut values: Vec<String> = cat
            .descendants()
            .filter(|v| v.has_tag_name("val") || (v.has_tag_name("Option") && v.attribute("type") == Some("QString")))
            .filter_map(|v| v.attribute("value").map(str::to_string))
            .collect();
        if values.is_empty() {
            values.push(cat.attribute("value").unwrap_or_default().to_string());
        }
        // A boolean category's values (`true`, `false`) are matched to the layer's field or the
        // expression's value where the layer is added: recorded for each class it makes.
        let boolean = cat.attribute("type") == Some("bool");
        for v in values {
            // An empty value is QGIS's "all other values".
            if v.is_empty() || v == "NULL" {
                style.other_values = true;
                other_off = switched;
                other = c.symbol;
                other_label = cat.attribute("label").filter(|l| !l.is_empty() && *l != crate::symbology::OTHER_VALUES).map(str::to_string);
                other_strokes = if c.stacked() { c.strokes.clone() } else { Vec::new() };
                other_fills.clone_from(&c.fills);
                other_outline = c.outline_level;
                continue;
            }
            if classes.len() >= MAX_CLASSES {
                report.skipped(layer, format!("categories past the first {MAX_CLASSES}"));
                break;
            }
            if let Some(label) = cat.attribute("label").filter(|l| *l != v && !l.is_empty()) {
                class_labels.insert(v.clone(), label.to_string());
            }
            if c.stacked() {
                class_strokes.insert(v.clone(), c.strokes.clone());
            }
            if !c.fills.is_empty() {
                class_fills.insert(v.clone(), c.fills.clone());
            }
            if boolean && super::bool_key(&v, false).is_some() {
                bools.push(v.clone());
            }
            if switched {
                off.insert(v.clone());
            }
            style.outlines.extend(c.outline_level);
            classes.push((v, c.symbol));
        }
    }
    style.outlines.extend(other_outline.filter(|_| style.other_values && !other_off));
    style.line_strokes = Some(Vec::new());
    style.fill_layers = Some(Vec::new());
    let unique = Renderer::Unique {
        field,
        classes,
        other,
        ramp: Ramp::default(),
        class_labels,
        other_label,
        class_strokes,
        other_strokes,
        class_fills,
        other_fills,
        expression,
        keep_order: false,
        off,
        other_off,
        heading: None,
    };
    style.renderer = Some(unique);
    // Its boolean categories, matched to the layer's field or the expression's value where the
    // layer is added (each value once).
    let mut seen = std::collections::BTreeSet::new();
    bools.retain(|k| seen.insert(k.clone()));
    style.bool_classes = bools;
}

fn graduated(r: Node, layer: &str, style: &mut Style, report: &mut Report, sym: &SymbolOf) {
    let mut ranges: Vec<(f64, f64, Converted, Option<String>, bool)> = Vec::new();
    for rg in child(r, "ranges").map(|c| c.children().filter(|n| n.has_tag_name("range")).collect::<Vec<_>>()).unwrap_or_default() {
        let num = |k: &str| rg.attribute(k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
        let (Some(lower), Some(upper)) = (num("lower"), num("upper")) else { continue };
        let switched = rg.attribute("render") == Some("false");
        let c = if switched {
            switched_off()
        } else {
            let Some(c) = sym(rg.attribute("symbol"), report) else { continue };
            c
        };
        ranges.push((lower, upper, c, rg.attribute("label").map(str::to_string), switched));
        if ranges.len() >= MAX_CLASSES {
            report.skipped(layer, format!("ranges past the first {MAX_CLASSES}"));
            break;
        }
    }
    let Some(field) = field_of(r.attribute("attr").unwrap_or_default(), layer, report) else {
        if let Some((_, _, c, ..)) = ranges.first() {
            style.fill_layers = Some(c.fills.clone());
            style.renderer = Some(Renderer::Single(c.symbol));
            style.outlines.extend(c.outline_level);
            style.kept_effects = Some(c.effects.iter().map(|f| (f.shadow, f.glow)).collect());
        }
        return;
    };
    if ranges.is_empty() {
        return;
    }
    ranges.sort_by(|a, b| a.0.total_cmp(&b.0));
    if ranges.windows(2).any(|w| w.first().map(|a| a.1) != w.get(1).map(|b| b.0)) {
        report.approximated(layer, "ranges with gaps or overlaps between them, drawn as if each began where the one before ends");
    }
    let min = ranges.first().map_or(0.0, |r| r.0);
    // QGIS draws nothing for a value outside every range; a RustGIS graduated renderer gives it the
    // first or last class. The import doesn't read the data, so it can't tell whether any value
    // falls outside: the note is always given, on purpose.
    report.approximated(layer, "values below the first range or above the last, drawn in the first or last class (QGIS leaves them out)");
    let mut class_labels = BTreeMap::new();
    let mut class_strokes: BTreeMap<usize, Vec<LineStroke>> = BTreeMap::new();
    let mut class_fills = BTreeMap::new();
    for (i, (_, _, c, label, _)) in ranges.iter().enumerate() {
        style.outlines.extend(c.outline_level);
        if let Some(l) = label.as_ref().filter(|l| !l.is_empty()) {
            class_labels.insert(i, l.clone());
        }
        if c.stacked() {
            class_strokes.insert(i, c.strokes.clone());
        }
        if !c.fills.is_empty() {
            class_fills.insert(i, c.fills.clone());
        }
    }
    style.line_strokes = Some(Vec::new());
    style.fill_layers = Some(Vec::new());
    style.renderer = Some(Renderer::Graduated {
        field,
        breaks: ranges.iter().map(|r| r.1).collect(),
        symbols: ranges.iter().map(|r| r.2.symbol).collect(),
        ramp: Ramp::default(),
        method: ClassMethod::default(),
        min,
        classes: ranges.len(),
        class_labels,
        class_strokes,
        class_fills,
        off: ranges.iter().enumerate().filter(|(_, r)| r.4).map(|(i, _)| i).collect(),
    });
}

/// A rule of a rule-based renderer that draws: its filter and its parents' (an else rule's own
/// left out), for an else rule and each else rule above it the siblings it takes the rest of (what
/// none of them draws), and the scale range along the way (RustGIS's scales: drawn out to 1:`.0`,
/// in to 1:`.1`).
struct Rule<'a, 'i> {
    filters: Vec<String>,
    else_of: Vec<std::rc::Rc<Option<Vec<super::Sibling>>>>,
    node: Node<'a, 'i>,
    scales: (Option<f64>, Option<f64>),
}

impl Rule<'_, '_> {
    fn scaled(&self) -> bool {
        self.scales.0.is_some() || self.scales.1.is_some()
    }
}

fn rules(r: Node, layer: &str, style: &mut Style, report: &mut Report, sym: &SymbolOf) {
    let mut leaves = Vec::new();
    let mut left = 0;
    let root = child(r, "rules");
    if let Some(root) = root {
        flatten(root, Vec::new(), (None, None), Vec::new(), &mut leaves, 0, &mut left);
    }
    if left > 0 {
        report.skipped(layer, format!("{left} of its rules, past the {MAX_CLASSES} RustGIS reads or nested more than 32 deep"));
    }
    // Each symbol read once, however many ways the rules are tried (its notes said once).
    let seen: std::cell::RefCell<BTreeMap<Option<String>, Option<Converted>>> = Default::default();
    let sym = |name: Option<&str>, report: &mut Report| -> Option<Converted> {
        let key = name.map(str::to_string);
        if let Some(c) = seen.borrow().get(&key) {
            return c.clone();
        }
        let c = sym(name, report);
        seen.borrow_mut().insert(key, c.clone());
        c
    };
    // Rules that draw: those with a symbol and not switched off.
    let drawn: Vec<&Rule> =
        leaves.iter().filter(|l| l.node.attribute("symbol").is_some() && l.node.attribute("active") != Some("0")).collect();
    // None draws (each switched off, or with no symbol): QGIS draws no feature, as its null
    // renderer. (Not where rules past those read were left out, said above: one of them may draw.)
    if drawn.is_empty() && root.is_some() && left == 0 {
        nothing_drawn(style);
        return;
    }
    // Every rule picks values of one field (an else rule for the rest), at every scale: Unique
    // Values.
    let mut field: Option<String> = None;
    let mut classes: Vec<(String, Converted, Option<String>)> = Vec::new();
    let mut other: Option<Converted> = None;
    let mut other_label: Option<String> = None;
    let mut simple = !drawn.is_empty() && !drawn.iter().any(|l| l.scaled());
    // Values past the classes kept (one rule can pick many: `"f" IN (…)`), said below.
    let mut past = 0usize;
    for rule in drawn.iter().filter(|_| simple) {
        let label = rule.node.attribute("label").map(str::to_string);
        if !rule.else_of.is_empty() {
            // (Only the first draws the rest; a later one's symbol isn't read.)
            if rule.filters.is_empty() && rule.else_of.len() == 1 {
                if other.is_none()
                    && let Some(c) = sym(rule.node.attribute("symbol"), report)
                {
                    (other, other_label) = (Some(c), else_label(rule));
                }
                continue;
            }
            simple = false;
            break;
        }
        let parts: Option<Vec<(String, Vec<String>)>> = rule.filters.iter().map(|f| expr::equality(f)).collect();
        match parts.as_deref() {
            Some([(f, values)]) if field.as_ref().is_none_or(|g| g.eq_ignore_ascii_case(f)) => {
                field = Some(f.clone());
                // (A rule past the classes kept isn't read: its symbol would count where it draws none.)
                if classes.len() >= MAX_CLASSES {
                    past += values.len();
                    continue;
                }
                let Some(c) = sym(rule.node.attribute("symbol"), report) else { continue };
                for v in values {
                    if classes.len() < MAX_CLASSES {
                        classes.push((v.clone(), c.clone(), label.clone()));
                    } else {
                        past += 1;
                    }
                }
            }
            _ => {
                simple = false;
                break;
            }
        }
    }
    if simple && let Some(field) = field {
        if past > 0 {
            report.lost(
                layer,
                NoteKind::Skipped,
                LossCode::DroppedOverLimit,
                format!("{past} rule values past the first {MAX_CLASSES} classes"),
            );
        }
        unique(style, field, None, classes, other.as_ref(), other_label);
        return;
    }
    // One rule (or none but an else, beside nothing that draws): its symbol for every feature.
    let plain = |r: &&Rule| r.filters.is_empty() && r.else_of.iter().all(|s| s.as_ref().as_ref().is_some_and(Vec::is_empty)) && !r.scaled();
    if drawn.len() == 1 && drawn.first().is_some_and(plain) || drawn.is_empty() {
        if let Some(c) = drawn.first().and_then(|r| sym(r.node.attribute("symbol"), report)) {
            single(style, &c);
        }
        return;
    }
    // Any other rules: Unique Values classed by the first rule a feature meets, each a class.
    let mut kept: Vec<&str> = Vec::new();
    if by_expression(&drawn, style, report, &sym, &mut kept) {
        // (Only the rules it kept, and the siblings an else rule among them takes the rest of:
        // a rule whose symbol can't be read draws nothing itself.)
        let f: Vec<(&str, expr::Dialect)> = kept.iter().map(|f| (*f, expr::Dialect::Qgis)).collect();
        super::note_matching(layer, "its rules", &f, report);
        return;
    }
    report.approximated(
        layer,
        format!("its {} rules (filters too long or too many to class by), drawn with the first rule's symbol", drawn.len()),
    );
    // Only that symbol's shadow and glow, not those of the rules read before giving up.
    let first = drawn.first().and_then(|r| sym(r.node.attribute("symbol"), report));
    style.kept_effects = Some(first.iter().flat_map(|c| c.effects.iter().map(|f| (f.shadow, f.glow))).collect());
    if let Some(c) = first {
        single(style, &c);
    }
}

/// The symbols' expressions (`read`, with the field's range each one's size stands for), and
/// `style`'s size by a field's range of values where every symbol has the same: the layer's own
/// ([`SizeBy`]), or Proportional Symbols for points of one symbol sized by area. The expressions
/// keep the size otherwise.
fn sized_by_range(read: Vec<(SymbolBy, Option<SizeBy>)>, lines: bool, style: &mut Style) -> Vec<SymbolBy> {
    style.size_by = Some(None);
    let one = match read.as_slice() {
        [(_, Some(one)), rest @ ..] if rest.iter().all(|(_, s)| s.as_ref() == Some(one)) => Some(one.clone()),
        _ => None,
    };
    let taken = match (one, &style.renderer) {
        (Some(one), Some(Renderer::Unique { .. } | Renderer::Graduated { .. })) => {
            style.size_by = Some(Some(one));
            true
        }
        (Some(one), Some(Renderer::Single(_))) if lines => {
            style.size_by = Some(Some(one));
            true
        }
        (Some(SizeBy { field, min, max, min_size, max_size, scaling: SizeScaling::Area }), Some(Renderer::Single(base))) => {
            style.renderer = Some(Renderer::Proportional { field, base: *base, min_size, max_size, min, max });
            true
        }
        _ => false,
    };
    let mut all: Vec<SymbolBy> = Vec::new();
    for (mut by, _) in read {
        if taken {
            *(if lines { &mut by.stroke_width } else { &mut by.size }) = None;
        }
        if !all.contains(&by) {
            all.push(by);
        }
    }
    all
}

/// No feature drawn: QGIS's null renderer, a rule-based one with no rule that draws, and
/// categories by an expression that doesn't read with none switched on. An extrusion the layer
/// had is taken off: its roofs and walls would still be drawn, and so are the layer's own symbol
/// expressions, which would paint the hidden symbol.
fn nothing_drawn(style: &mut Style) {
    style.renderer = Some(Renderer::Single(symbol::hidden()));
    style.line_strokes = Some(Vec::new());
    style.fill_layers = Some(Vec::new());
    style.extrusion = Some(None);
    style.symbol_by = Some(Default::default());
    style.size_by = Some(None);
    style.draws_nothing = true;
}

/// One symbol for every feature, with its stacked strokes and fills.
fn single(style: &mut Style, c: &Converted) {
    style.line_strokes = Some(if c.stacked() { c.strokes.clone() } else { Vec::new() });
    style.fill_layers = Some(c.fills.clone());
    style.renderer = Some(Renderer::Single(c.symbol));
    style.outlines.extend(c.outline_level);
}

/// A Unique Values renderer on `field`, or by `expression`, with these classes (value, symbol,
/// legend label) and the rest drawn with `other` (none: not drawn).
fn unique(
    style: &mut Style,
    field: String,
    expression: Option<String>,
    classes: Vec<(String, Converted, Option<String>)>,
    other: Option<&Converted>,
    other_label: Option<String>,
) {
    // A rule for the rest: QGIS's "all other values".
    style.other_values |= other.is_some();
    let mut class_strokes = BTreeMap::new();
    let mut class_fills = BTreeMap::new();
    let mut class_labels = BTreeMap::new();
    style.outlines.extend(classes.iter().map(|(_, c, _)| c.outline_level).chain(other.map(|c| c.outline_level)).flatten());
    for (v, c, label) in &classes {
        if c.stacked() {
            class_strokes.insert(v.clone(), c.strokes.clone());
        }
        if !c.fills.is_empty() {
            class_fills.insert(v.clone(), c.fills.clone());
        }
        if let Some(l) = label.as_ref().filter(|l| !l.is_empty() && *l != v) {
            class_labels.insert(v.clone(), l.clone());
        }
    }
    let (other_symbol, other_strokes, other_fills) = match other {
        Some(c) => (c.symbol, if c.stacked() { c.strokes.clone() } else { Vec::new() }, c.fills.clone()),
        None => (symbol::hidden(), Vec::new(), Vec::new()),
    };
    style.line_strokes = Some(Vec::new());
    style.fill_layers = Some(Vec::new());
    style.renderer = Some(Renderer::Unique {
        field,
        classes: classes.into_iter().map(|(v, c, _)| (v, c.symbol)).collect(),
        other: other_symbol,
        ramp: Ramp::default(),
        class_labels,
        other_label,
        class_strokes,
        other_strokes,
        class_fills,
        other_fills,
        expression,
        keep_order: false,
        off: Default::default(),
        // With no rule for the rest, QGIS draws it not.
        other_off: other.is_none(),
        heading: None,
    });
}

/// The most rules classed by expression: one `WHEN` each.
const MAX_RULE_CLASSES: usize = crate::symbology::MAX_EXPRESSION_CLASSES;

/// The rules as Unique Values by an expression ([`super::rules_expression`]): `CASE WHEN <rule
/// 1> THEN 'Rule 1' … END`, each rule's condition its filters and its parents', an else rule's
/// that none of its siblings draws, and its scale range. A feature meets the first rule it can
/// (QGIS draws it with every rule it meets: the engine counts such features, from
/// `style.rules`). A top-level else rule draws the rest. False when the rules don't fit in one
/// expression.
fn by_expression<'r>(drawn: &[&'r Rule], style: &mut Style, report: &mut Report, sym: &SymbolOf, kept: &mut Vec<&'r str>) -> bool {
    let mut rules: Vec<super::RuleFilter> = Vec::new();
    let mut classes: Vec<(String, Converted, Option<String>)> = Vec::new();
    let mut other: Option<Converted> = None;
    let mut other_label: Option<String> = None;
    let mut keys = std::collections::HashSet::new();
    let quoted = |f: &String| expr::to_sql(f).map(|e| format!("({e})"));
    for (i, &rule) in drawn.iter().enumerate() {
        // A top-level else rule at every scale: the rest. (A later one draws nothing more, a
        // feature being drawn with the first rule it meets: its symbol isn't read.)
        let rest = rule.else_of.len() == 1 && rule.filters.is_empty() && !rule.scaled();
        if rest && other.is_some() {
            continue;
        }
        let Some(c) = sym(rule.node.attribute("symbol"), report) else { continue };
        if rest {
            (other, other_label) = (Some(c), else_label(rule));
            continue;
        }
        let Some(mut parts) = rule.filters.iter().map(quoted).collect::<Option<Vec<String>>>() else { return false };
        for siblings in rule.else_of.iter().filter(|s| s.as_ref().as_ref().is_none_or(|s| !s.is_empty())) {
            let Some(rest) = super::none_of(siblings) else { return false };
            parts.push(rest);
        }
        // What it picks (an else rule: what none of its siblings draws), then at its scales.
        let filter = if parts.is_empty() { "TRUE".to_string() } else { parts.join(" AND ") };
        let when = super::within(filter.clone(), rule.scales);
        // Its legend label, or its number, once.
        let label = rule.node.attribute("label").map(str::trim).filter(|l| !l.is_empty()).map(str::to_string);
        let mut key = label.clone().unwrap_or_else(|| format!("Rule {}", i + 1));
        let mut n = 2;
        while !keys.insert(key.to_lowercase()) {
            key = format!("{} ({n})", label.as_deref().unwrap_or("Rule"));
            n += 1;
        }
        rules.push(super::RuleFilter { key: key.clone(), when, condition: filter, out: rule.scales.0, inside: rule.scales.1 });
        classes.push((key, c, None));
        // Its filters, and for an else rule its siblings', which pick what it doesn't take.
        kept.extend(rule.filters.iter().map(String::as_str));
        for siblings in &rule.else_of {
            sibling_filters(siblings.as_ref().as_deref().unwrap_or_default(), kept);
        }
        if rules.len() > MAX_RULE_CLASSES || super::rules_expression(&rules).chars().count() > rustgis_data::query::MAX_LEN {
            return false;
        }
    }
    if rules.is_empty() {
        return false;
    }
    unique(style, String::new(), Some(super::rules_expression(&rules)), classes, other.as_ref(), other_label);
    style.rules = rules;
    true
}

/// The filters of `siblings` and the rules under them (nested at most 32 deep, as
/// `super::siblings` reads them).
pub(super) fn sibling_filters<'s>(siblings: &'s [super::Sibling], out: &mut Vec<&'s str>) {
    for s in siblings {
        out.extend(s.filter.as_deref());
        sibling_filters(s.under.as_deref().unwrap_or_default(), out);
    }
}

/// The most rules read from one renderer's rules, and the most an else rule is the rest of.
const MAX_RULES_READ: usize = MAX_CLASSES * 2;

/// The rules under `node` that draw, each with its own filter and its parents', for an else rule
/// its siblings, and the scale range along the way. A rule with a symbol and rules under it comes
/// after them: a feature meets the first rule it can, and QGIS draws the inner rule's symbol on
/// top. A rule under an else rule takes only what the else rule does (`else_of`, the sibling
/// sets of the else rules above). Bounded in depth and number: the rules left out are counted in
/// `left`.
fn flatten<'a, 'i>(
    node: Node<'a, 'i>,
    filters: Vec<String>,
    scales: (Option<f64>, Option<f64>),
    else_of: Vec<std::rc::Rc<Option<Vec<super::Sibling>>>>,
    out: &mut Vec<Rule<'a, 'i>>,
    depth: usize,
    left: &mut usize,
) {
    // A rule draws with a symbol, or with none and no rules under it (as `rules` reads them).
    let draws = |r: Node| r.attribute("symbol").is_some() || !r.children().any(|c| c.has_tag_name("rule"));
    if depth > 32 || out.len() >= MAX_CLASSES {
        *left += super::drawing_rules(node.children(), draws);
        return;
    }
    let rules: Vec<Node> = node.children().filter(|c| c.has_tag_name("rule")).take(MAX_RULES_READ).collect();
    *left += super::drawing_rules(node.children().filter(|c| c.has_tag_name("rule")).skip(rules.len()), draws);
    let range = |rule: Node| super::rule_scales(rule, scales);
    // What an else rule here is the rest of: its siblings where they draw, shared by every else
    // rule (read only when there is one).
    let siblings: std::rc::Rc<Option<Vec<super::Sibling>>> =
        std::rc::Rc::new(if rules.iter().any(|r| r.attribute("filter").is_some_and(is_else)) {
            let itself = |r: Node| r.attribute("symbol").is_some();
            let mut budget = MAX_RULES_READ;
            super::siblings(rules.iter().copied(), scales, &itself, false, depth, &mut budget)
        } else {
            Some(Vec::new())
        });
    for (i, rule) in rules.iter().copied().enumerate() {
        if out.len() >= MAX_CLASSES {
            *left += super::drawing_rules(rules.get(i..).unwrap_or_default().iter().copied(), draws);
            break;
        }
        // Switched off: neither it nor the rules under it draw.
        if rule.attribute("active") == Some("0") {
            continue;
        }
        let mut f = filters.clone();
        let own = rule.attribute("filter").map(str::trim).filter(|f| !f.is_empty());
        let mut else_of = else_of.clone();
        if own.is_some_and(is_else) {
            else_of.push(siblings.clone());
        }
        if let Some(filter) = own.filter(|o| !is_else(o)) {
            f.push(filter.to_string());
        }
        let s = range(rule);
        let children = rule.children().any(|c| c.has_tag_name("rule"));
        if children {
            flatten(rule, f.clone(), s, else_of.clone(), out, depth + 1, left);
        }
        if rule.attribute("symbol").is_some() || !children {
            if out.len() < MAX_CLASSES {
                out.push(Rule { filters: f, else_of, node: rule, scales: s });
            } else {
                // Its rules under it took the last room.
                *left += 1;
            }
        }
    }
}

/// An else rule's legend label for `<all other values>`, if it has one.
fn else_label(rule: &Rule) -> Option<String> {
    rule.node.attribute("label").map(str::trim).filter(|l| !l.is_empty()).map(str::to_string)
}

fn is_else(f: &str) -> bool {
    f.trim().eq_ignore_ascii_case("ELSE")
}
