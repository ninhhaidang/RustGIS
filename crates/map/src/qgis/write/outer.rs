//! What a written QGIS style holds around a layer's renderer (#882 piece 14a-2), as Import QGIS
//! Style reads it back: the layer's drop shadow and outer glow as the renderer's effects, its
//! heat map, point clusters and point displacement as QGIS's renderers of them, its extrusion as
//! QGIS's 2.5D renderer, and its merged features and fill outside its polygons as the merged
//! feature and inverted polygon renderers around its own.

use std::fmt::Write as _;

use rustgis_data::GeometryType;

use super::{MM_PER_POINT, Said, Setting, color, esc, num, renderer, renderer_open, symbol};
use crate::effects::{Cluster, Displacement, DropShadow, Extrusion, HeatMap, OuterGlow, Placement};
use crate::symbol_by::{SizeBy, SizeScaling};
use crate::{Layer, Renderer, Rgba};

/// A length in RustGIS points as millimetres.
fn mm(points: f64) -> String {
    steady(points * MM_PER_POINT)
}

/// `v` to nine places: a length made millimetres and read back as points, or a shadow's offset
/// turned to a distance and an angle and back, comes back within a rounding of itself, and is
/// written the same again.
fn steady(v: f64) -> String {
    num((v * 1e9).round() / 1e9)
}

/// The layer's renderer with what wraps it or takes its place; false, stopped, once the text
/// passes `most` bytes.
pub(super) fn renderers(out: &mut String, layer: &Layer, g: GeometryType, said: &mut Said, most: usize) -> bool {
    let effect = effects(layer, "    ");
    let points = g == GeometryType::Point;
    let aggregation = layer.aggregation.as_ref().filter(|_| points);
    // An extrusion on a layer that isn't of polygons, said before a heat map takes the place of
    // its renderer.
    if layer.extrusion.is_some()
        && g != GeometryType::Polygon
        && let Err(why) = extruded(layer, g)
    {
        said.dropped(why);
    }
    // A heat map hides the points, as QGIS's heat map renderer takes the place of the layer's.
    if let Some(h) = aggregation.and_then(|a| a.heat.as_ref()) {
        // (RustGIS draws clusters and displacement only where there is no heat map.)
        if aggregation.is_some_and(|a| a.cluster.is_some() || a.displacement.is_some()) {
            said.dropped(
                "its point clusters or displacement, kept but not drawn under its heat map, which a QGIS style can't keep undrawn",
            );
        }
        heat_map(out, layer, h, &effect, said);
        return out.len() <= most;
    }
    if !points && layer.aggregation.as_ref().is_some_and(|a| a.heat.is_some() || a.cluster.is_some() || a.displacement.is_some()) {
        said.dropped("its heat map, clusters or displacement, kept but not drawn (RustGIS draws them for points only), which a QGIS style can't keep undrawn");
    }
    // Said before an extrusion takes the renderer's place: merging or filling outside is kept,
    // undrawn, under one.
    merged_notes(layer, said);
    if layer.extrusion.is_some() && g == GeometryType::Polygon {
        match extruded(layer, g) {
            Ok((x, roof)) => return two_and_a_half_d(out, layer, x, roof, &effect, said, most),
            Err(why) => said.dropped(why),
        }
    }
    if let Some(c) = aggregation.and_then(|a| a.cluster.as_ref()) {
        let (distance, _) = c.drawn();
        let attrs = format!(" tolerance=\"{}\" toleranceUnit=\"MM\" toleranceUnitScale=\"3x:0,0,0,0,0,0\"", mm(distance));
        return wrapped(out, layer, g, "pointCluster", &attrs, &cluster_symbol(layer, c), &effect, said, most);
    }
    if let Some(d) = aggregation.and_then(|a| a.displacement.as_ref()) {
        return wrapped(out, layer, g, "pointDisplacement", &displacement_attrs(d), &centre_symbol(d), &effect, said, most);
    }
    // (Only as a map draws them: not for a layer read in place, which a map draws apart.)
    if layer.inverts() && layer.inverted_apart_on(false, false).is_none() {
        // QGIS's "Merge polygons before rendering": RustGIS's fill outside merged polygons.
        let attrs = format!(" preprocessing=\"{}\"", u8::from(layer.merges() && layer.merged_apart_on(false).is_none()));
        return wrapped(out, layer, g, "invertedPolygonRenderer", &attrs, "", &effect, said, most);
    }
    if layer.merges() && layer.merged_apart_on(false).is_none() {
        said.wrote_interpolated = false;
        let whole = wrapped(out, layer, g, "mergedFeatureRenderer", "", "", &effect, said, most);
        if said.wrote_interpolated {
            said.approximated("the gradients along its merged lines: RustGIS fades each merged line on its own, which QGIS may not do");
        }
        return whole;
    }
    renderer(out, layer, g, said, most, 0, &effect)
}

/// A renderer of `kind` (its attributes `attrs`) around the layer's own, with `own` (its own
/// symbol) and `effect` after it.
#[expect(clippy::too_many_arguments, reason = "a wrapper writes the renderer inside it with its own symbol and effects in one pass")]
fn wrapped(
    out: &mut String,
    layer: &Layer,
    g: GeometryType,
    kind: &str,
    attrs: &str,
    own: &str,
    effect: &str,
    said: &mut Said,
    most: usize,
) -> bool {
    renderer_open(out, "  ", layer, kind, attrs);
    if !renderer(out, layer, g, said, most, 1, "") {
        return false;
    }
    out.push_str(own);
    out.push_str(effect);
    out.push_str("  </renderer-v2>\n");
    out.len() <= most
}

/// Says Merge features or Fill outside set on a layer that draws its features apart, which a
/// renderer written around its own would merge (QGIS has no such setting kept undrawn).
fn merged_notes(layer: &Layer, said: &mut Said) {
    if let Some(why) = layer.inverted_apart_on(false, false) {
        said.dropped(format!("its Fill outside polygons, kept but not drawn ({why}), which a QGIS style can't keep undrawn"));
    }
    if let Some(why) = layer.merged_apart_on(false) {
        said.dropped(format!("its Merge features, kept but not drawn ({why}), which a QGIS style can't keep undrawn"));
    }
}

/// The layer's drop shadow and outer glow as a renderer's effect stack (empty with neither), each
/// line after `pad`: the shadow, the glow over it and the layer's drawing over both, as RustGIS
/// draws them. Sizes in millimetres as Import QGIS Style reads them, its blur and spread scaled
/// back by the factors it reads them with.
fn effects(layer: &Layer, pad: &str) -> String {
    let shadow = layer.shadow.as_ref().map(DropShadow::drawn);
    let glow = layer.glow.as_ref().map(OuterGlow::drawn);
    if shadow.is_none() && glow.is_none() {
        return String::new();
    }
    let mut out = String::new();
    let _ = writeln!(out, "{pad}<effect enabled=\"1\" type=\"effectStack\">");
    let mut one = |kind: &str, props: &[(&str, String)]| {
        let _ = writeln!(out, "{pad}  <effect type=\"{kind}\">");
        let _ = writeln!(out, "{pad}    <Option type=\"Map\">");
        for (k, v) in props {
            let _ = writeln!(out, "{pad}      <Option name=\"{k}\" type=\"QString\" value=\"{}\"/>", esc(v));
        }
        let _ = writeln!(out, "{pad}    </Option>");
        let _ = writeln!(out, "{pad}  </effect>");
    };
    if let Some(s) = shadow {
        let distance = s.dx.hypot(s.dy);
        // Clockwise from up, as QGIS turns it (135: down to the right); none for no offset.
        let angle = if distance > 0.0 { s.dx.atan2(-s.dy).to_degrees().rem_euclid(360.0) } else { 135.0 };
        one(
            "dropShadow",
            &[
                ("blend_mode", "0".into()),
                ("blur_level", steady(s.blur / super::super::effects::BLUR_SCALE * MM_PER_POINT)),
                ("blur_unit", "MM".into()),
                ("color", color(s.color)),
                ("draw_mode", "2".into()),
                ("enabled", "1".into()),
                ("offset_angle", steady(angle)),
                ("offset_distance", steady(distance * MM_PER_POINT)),
                ("offset_unit", "MM".into()),
                ("opacity", num(s.opacity)),
            ],
        );
    }
    if let Some(g) = glow {
        one(
            "outerGlow",
            &[
                ("blend_mode", "0".into()),
                ("blur_level", steady(g.blur / super::super::effects::BLUR_SCALE * MM_PER_POINT)),
                ("blur_unit", "MM".into()),
                ("color_type", "0".into()),
                ("draw_mode", "2".into()),
                ("enabled", "1".into()),
                ("opacity", num(g.opacity)),
                ("single_color", color(g.color)),
                ("spread", steady(g.spread / super::super::effects::SPREAD_SCALE * MM_PER_POINT)),
                ("spread_unit", "MM".into()),
            ],
        );
    }
    one("drawSource", &[("blend_mode", "0".into()), ("draw_mode", "2".into()), ("enabled", "1".into()), ("opacity", "1".into())]);
    let _ = writeln!(out, "{pad}</effect>");
    out
}

/// A marker symbol named `name` of the layers `layers` (each a class and its settings), written
/// after a renderer inside another, as QGIS writes a cluster's or a displacement's own symbol.
fn marker_symbol(name: &str, layers: &[(&str, Vec<(&str, String)>, Option<&str>)]) -> String {
    let mut out = String::new();
    let _ = writeln!(out, "    <symbol type=\"marker\" name=\"{name}\" alpha=\"1\" clip_to_extent=\"1\" force_rhr=\"0\">");
    for (class, props, char_by) in layers {
        let _ = writeln!(out, "      <layer class=\"{class}\" enabled=\"1\" locked=\"0\" pass=\"0\">");
        out.push_str("        <Option type=\"Map\">\n");
        for (k, v) in props {
            let _ = writeln!(out, "          <Option name=\"{k}\" type=\"QString\" value=\"{}\"/>", esc(v));
        }
        out.push_str("        </Option>\n");
        if let Some(expression) = char_by {
            data_defined(&mut out, "          ", &[("char", expression)]);
        }
        out.push_str("      </layer>\n");
    }
    out.push_str("    </symbol>\n");
    out
}

/// A symbol layer's settings set by expressions (`by`: each setting's name and expression), as
/// QGIS writes them, each line after `pad`.
fn data_defined(out: &mut String, pad: &str, by: &[(&str, &str)]) {
    properties(out, pad, "data_defined_properties", by);
}

/// Settings set by expressions (`by`: each setting's name and expression) in QGIS's `tag`, as
/// QGIS writes them, each line after `pad`.
pub(super) fn properties(out: &mut String, pad: &str, tag: &str, by: &[(&str, &str)]) {
    let by: Vec<_> = by.iter().map(|(name, e)| (*name, Setting::Expression((*e).to_string()))).collect();
    settings(out, pad, tag, &by);
}

/// [`properties`] set by expressions or by fields' ranges of values.
pub(super) fn settings(out: &mut String, pad: &str, tag: &str, by: &[(&str, Setting)]) {
    let _ = writeln!(out, "{pad}<{tag}>");
    let _ = writeln!(out, "{pad}  <Option type=\"Map\">");
    let _ = writeln!(out, "{pad}    <Option name=\"name\" type=\"QString\" value=\"\"/>");
    let _ = writeln!(out, "{pad}    <Option name=\"properties\" type=\"Map\">");
    for (name, setting) in by {
        let _ = writeln!(out, "{pad}      <Option name=\"{name}\" type=\"Map\">");
        let _ = writeln!(out, "{pad}        <Option name=\"active\" type=\"bool\" value=\"true\"/>");
        match setting {
            Setting::Expression(expression) => {
                let _ = writeln!(out, "{pad}        <Option name=\"expression\" type=\"QString\" value=\"{}\"/>", esc(expression));
                let _ = writeln!(out, "{pad}        <Option name=\"type\" type=\"int\" value=\"3\"/>");
            }
            Setting::Range(by, none) => size_assistant(out, &format!("{pad}        "), by, *none),
        }
        let _ = writeln!(out, "{pad}      </Option>");
    }
    let _ = writeln!(out, "{pad}    </Option>");
    let _ = writeln!(out, "{pad}    <Option name=\"type\" type=\"QString\" value=\"collection\"/>");
    let _ = writeln!(out, "{pad}  </Option>");
    let _ = writeln!(out, "{pad}</{tag}>");
}

/// A setting by a field's range of values: the field through QGIS's size assistant, its sizes in
/// millimetres, `none` (points) that of a feature of no value.
fn size_assistant(out: &mut String, pad: &str, by: &SizeBy, none: f32) {
    // With no range RustGIS draws every value at one size, as QGIS does between two alike.
    let (least, most) = if by.max > by.min { (by.min_size, by.max_size) } else { (by.size(by.min), by.size(by.min)) };
    // (QGIS's Area scaling is of exponent 0.5: the size with the value's square root.)
    let (kind, exponent) = match by.scaling {
        SizeScaling::Radius => (0, 1.0),
        SizeScaling::Area => (1, 0.5),
    };
    let size = |points: f32| num(f64::from(points) * MM_PER_POINT);
    let _ = writeln!(out, "{pad}<Option name=\"field\" type=\"QString\" value=\"{}\"/>", esc(&by.field));
    let _ = writeln!(out, "{pad}<Option name=\"transformer\" type=\"Map\">");
    let _ = writeln!(out, "{pad}  <Option name=\"d\" type=\"Map\">");
    for (name, value) in [
        ("exponent", num(exponent)),
        ("maxSize", size(most)),
        ("maxValue", num(by.max)),
        ("minSize", size(least)),
        ("minValue", num(by.min)),
        ("nullSize", size(none)),
    ] {
        let _ = writeln!(out, "{pad}    <Option name=\"{name}\" type=\"double\" value=\"{value}\"/>");
    }
    let _ = writeln!(out, "{pad}    <Option name=\"scaleType\" type=\"int\" value=\"{kind}\"/>");
    let _ = writeln!(out, "{pad}  </Option>");
    let _ = writeln!(out, "{pad}  <Option name=\"t\" type=\"int\" value=\"1\"/>");
    let _ = writeln!(out, "{pad}</Option>");
    let _ = writeln!(out, "{pad}<Option name=\"type\" type=\"int\" value=\"2\"/>");
}

/// What [`size_assistant`] gives as an expression, as QGIS writes one for the other layers of a
/// symbol sized by it: its sizes in millimetres, `none` (points) that of a feature of no value.
pub(super) fn assistant_expression(by: &SizeBy, none: f32) -> String {
    let size = |points: f32| num(f64::from(points) * MM_PER_POINT);
    let field = format!("\"{}\"", by.field.replace('"', "\"\""));
    // (QGIS's scale functions take no range without a width, where the assistant gives one size.)
    if by.max - by.min <= super::super::symbol::NO_RANGE {
        let one = if by.max > by.min { by.min_size } else { by.size(by.min) };
        return format!("CASE WHEN {field} IS NULL THEN {} ELSE {} END", size(none), size(one));
    }
    let ends = format!("{field}, {}, {}, {}, {}", num(by.min), num(by.max), size(by.min_size), size(by.max_size));
    let scaled = match by.scaling {
        SizeScaling::Radius => format!("scale_linear({ends})"),
        SizeScaling::Area => format!("scale_exp({ends}, 0.5)"),
    };
    format!("coalesce({scaled}, {})", size(none))
}

/// A circle of `size` points filled `fill`, outlined half a point wide in `outline` (none: no
/// outline), as a simple marker's settings.
fn circle(size: f64, fill: Rgba, outline: Option<Rgba>) -> Vec<(&'static str, String)> {
    vec![
        ("angle", "0".into()),
        ("color", color(fill)),
        ("horizontal_anchor_point", "1".into()),
        ("name", "circle".into()),
        ("offset", "0,0".into()),
        ("offset_unit", "MM".into()),
        ("outline_color", color(outline.unwrap_or(Rgba::TRANSPARENT))),
        ("outline_style", if outline.is_some() { "solid" } else { "no" }.into()),
        ("outline_width", mm(0.5)),
        ("outline_width_unit", "MM".into()),
        ("scale_method", "diameter".into()),
        ("size", mm(size)),
        ("size_unit", "MM".into()),
        ("vertical_anchor_point", "1".into()),
    ]
}

/// A cluster's symbol: its circle and the number of its points written on it in four fifths of
/// its size, in DejaVu Sans as QGIS's own cluster symbol writes it (a sans-serif, as RustGIS's
/// label font is).
fn cluster_symbol(layer: &Layer, c: &Cluster) -> String {
    let (_, size) = c.drawn();
    // With none of its own, QGIS's `@cluster_color` fills it with its points' colour where they
    // all have one, else with its own colour: the first point's, as RustGIS fills it.
    let fill = c.fill.unwrap_or_else(|| layer.symbol(0).fill);
    let mut layers = vec![("SimpleMarker", circle(size, fill, Some(c.outline).filter(|o| o.a() > 0)), None)];
    let mut symbol = String::new();
    if let Some(count) = c.count {
        let number = vec![
            ("angle", "0".into()),
            ("chr", "A".into()),
            ("color", color(count)),
            ("font", "DejaVu Sans".into()),
            ("horizontal_anchor_point", "1".into()),
            ("offset", "0,-0.4".into()),
            ("offset_unit", "MM".into()),
            ("outline_width", "0".into()),
            ("size", mm(0.8 * size)),
            ("size_unit", "MM".into()),
            ("vertical_anchor_point", "1".into()),
        ];
        layers.push(("FontMarker", number, Some("@cluster_size")));
    }
    symbol.push_str(&marker_symbol("centerSymbol", &layers));
    if c.fill.is_none() {
        // The circle's fill by the points' colour: set on the first layer, before its end.
        let at = symbol.find("      </layer>\n").unwrap_or(symbol.len());
        let mut by = String::new();
        data_defined(&mut by, "        ", &[("fillColor", crate::qgis::renderer::CLUSTER_COLOUR)]);
        symbol.insert_str(at, &by);
    }
    symbol
}

/// A displacement's settings as QGIS's point displacement renderer's attributes.
fn displacement_attrs(d: &Displacement) -> String {
    let (distance, ring_width, gap, _) = d.drawn();
    let placement = match d.placement {
        Placement::Ring => 0,
        Placement::Rings => 1,
        Placement::Grid => 2,
    };
    // A clear ring draws none, as QGIS draws a clear one.
    let ring = d.ring.unwrap_or(Rgba::TRANSPARENT);
    format!(
        " tolerance=\"{}\" toleranceUnit=\"MM\" toleranceUnitScale=\"3x:0,0,0,0,0,0\" placement=\"{placement}\" circleColor=\"{}\" circleWidth=\"{}\" circleRadiusAddition=\"{}\" labelAttributeName=\"\" labelColor=\"\" labelDistanceFactor=\"0.5\" maxLabelScaleDenominator=\"-1\"",
        mm(distance),
        color(ring),
        mm(ring_width),
        mm(gap),
    )
}

/// A displacement's centre symbol: its circle, or for none a clear circle of no size with no
/// outline, which keeps no room among the points, as none does (Import QGIS Style reads it back as
/// none).
fn centre_symbol(d: &Displacement) -> String {
    let props = match d.centre {
        Some(fill) => circle(d.drawn().3, fill, d.centre_outline.filter(|o| o.a() > 0)),
        None => circle(0.0, Rgba::TRANSPARENT, None),
    };
    marker_symbol("centerSymbol", &[("SimpleMarker", props, None)])
}

/// The stops a heat map's colour ramp is written with: its colours from 0 to 1, the lowest fifth
/// fading in from clear as RustGIS draws them (where QGIS paints the ramp's first colour over the
/// whole view), sampled closely enough to draw alike between them.
const HEAT_STOPS: usize = 40;

/// The heat map as QGIS's heat map renderer: its radius in millimetres (in metres as metres on the
/// ground), its weight, its maximum (0: the densest place, as RustGIS's none) and its ramp.
fn heat_map(out: &mut String, layer: &Layer, h: &HeatMap, effect: &str, said: &mut Said) {
    let radius = h.drawn_radius();
    let (radius, unit) = if h.metres { (num(radius), "7") } else { (mm(radius), "0") };
    let weight = h.weight.as_deref().map(|w| heat_weight(layer, w, said)).unwrap_or_default();
    // A field's name or an expression with characters XML can't hold names another: said.
    super::say_control(&weight, said);
    let attrs = format!(
        " radius=\"{radius}\" radius_unit=\"{unit}\" radius_map_unit_scale=\"3x:0,0,0,0,0,0\" max_value=\"{}\" quality=\"3\" weight_expression=\"{}\"",
        num(h.drawn_max().unwrap_or(0.0)),
        esc(&weight),
    );
    renderer_open(out, "  ", layer, "heatmapRenderer", &attrs);
    let at = |k: usize| k as f64 / HEAT_STOPS as f64;
    // As RustGIS draws a density `t` (Import QGIS Style takes the fade back off).
    let drawn = |t: f64| crate::effects::heat_colour(&h.ramp, t);
    // Where the ramp turns between the samples (a custom ramp's own stops, a qualitative ramp's
    // edges between swatches), written too: its colours just below and just past, both where it
    // jumps.
    let mut places: Vec<(f64, crate::Rgba)> = (1..HEAT_STOPS).map(|k| (at(k), drawn(at(k)))).collect();
    // (As many as Import QGIS Style takes back with room to unfade: past them, sampled only.)
    let room = crate::color::MAX_RAMP_STOPS - 2 - crate::qgis::renderer::UNFADED_STEPS;
    let turns = h.ramp.turns();
    if !turns.is_empty() {
        let mut left = 0;
        // Apart from the samples: a jump takes a sample's place, never another turn's.
        let mut turned: Vec<(f64, crate::Rgba)> = Vec::new();
        // Each place once: a jump's two stops share one.
        for t in turns {
            // (At a stop placed twice, a jump, the ramp gives the first colour: its second just past.)
            let (below, there) = (drawn(t - 1e-9), drawn(t + 1e-9));
            // One on a sample (as a ramp read back holds them) adds nothing but a jump.
            if below == there && places.iter().any(|(p, c)| (p - t).abs() < 1e-6 && *c == there) {
                continue;
            }
            // Placed as Import QGIS Style reads a stop's place back (single precision), so it
            // writes the same again.
            let t = f64::from(t as f32);
            let own = if below == there { vec![(t, there)] } else { vec![(t, below), (t, there)] };
            // A jump on a sample takes its place (the sample is one of its two colours).
            let on_sample = below != there && places.iter().any(|(p, _)| (p - t).abs() < 1e-6);
            if places.len() + turned.len() + own.len() - usize::from(on_sample) > room {
                left += 1;
                continue;
            }
            if on_sample {
                places.retain(|(p, _)| (p - t).abs() >= 1e-6);
            }
            turned.extend(own);
        }
        places.extend(turned);
        if left > 0 {
            said.approximated(format!(
                "{left} of the places where its heat map colour ramp turns, drawn as its colours sampled a fortieth apart"
            ));
        }
    }
    // (In order; a jump's two colours keep theirs.)
    places.sort_by(|a, b| a.0.total_cmp(&b.0));
    places.dedup();
    let stops: Vec<String> = places.iter().map(|&(t, c)| format!("{};{};rgb;ccw", num(t), color(c))).collect();
    out.push_str("    <colorramp name=\"[source]\" type=\"gradient\">\n      <Option type=\"Map\">\n");
    for (k, v) in [
        ("color1", color(drawn(0.0))),
        ("color2", color(drawn(1.0))),
        ("direction", "ccw".into()),
        ("discrete", "0".into()),
        ("rampType", "gradient".into()),
        ("spec", "rgb".into()),
        ("stops", stops.join(":")),
    ] {
        let _ = writeln!(out, "        <Option name=\"{k}\" type=\"QString\" value=\"{}\"/>", esc(&v));
    }
    out.push_str("      </Option>\n    </colorramp>\n");
    out.push_str(effect);
    out.push_str("  </renderer-v2>\n");
    said.dropped("its symbols, kept under its heat map, which QGIS's heat map renderer has no place for");
}

/// A weight by the field `name`, as QGIS reads it back the way RustGIS counts it: bare where the
/// name reads as that field on its own (QGIS reads an empty value as 0 then, as RustGIS does);
/// otherwise quoted, its empty values counted 0 as RustGIS counts them (QGIS counts 1).
fn field_weight(layer: &Layer, name: &str) -> String {
    let plain = name.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    let bare = plain && matches!(rustgis_data::query::parse_fields(name, &layer.dataset), Ok(rustgis_data::query::Expr::Field(_)));
    if bare { name.to_string() } else { format!("coalesce(to_real(\"{}\"), 0)", name.replace('"', "\"\"")) }
}

/// A heat map's weight (a field's name or an expression) as QGIS's: a field named on its own,
/// which QGIS reads from the row (empty counting 0, as in RustGIS); an expression as RustGIS
/// writes it, counting 0 where it gives no number, as RustGIS counts it (QGIS counts 1). Import QGIS
/// Style's own form of a weight (`coalesce(to_real(…), 1)`, QGIS's counting) is written as what
/// it wraps.
fn heat_weight(layer: &Layer, w: &str, said: &mut Said) -> String {
    let w = w.trim();
    // A weight below 0 adds nothing in RustGIS; QGIS takes it off. Whether a point weighs so
    // depends on the rows and the drawing (its scale), which a style is written without reading:
    // said as what may be, not a loss.
    said.plain("its heat map weight, where a weight below 0 takes heat off in QGIS (RustGIS adds nothing), if there is one");
    let field = layer.dataset.field_index(w).and_then(|i| layer.dataset.fields.get(i));
    if let Some(f) = field {
        use rustgis_data::FieldType;
        let bare = field_weight(layer, &f.name);
        // Read bare, a text that isn't a number counts 1 in QGIS (none in RustGIS).
        if !matches!(f.ty, FieldType::Integer | FieldType::Double | FieldType::Boolean) && bare == f.name {
            said.plain("its heat map weight from a field of text, whose values that aren't numbers (blank ones too), if there are any, QGIS counts as 1 (RustGIS: none)");
        }
        return bare;
    }
    // QGIS's counting, as Import QGIS Style writes it (QGIS counts the weight inside so), or
    // RustGIS's (as written here): what it wraps is read as any other weight.
    let (inner, written) = match (counted(w, "1"), counted(w, "0")) {
        (Some(inner), _) => (inner, inner.to_string()),
        (None, Some(inner)) => (inner, w.to_string()),
        (None, None) => (w, format!("coalesce(to_real({w}), 0)")),
    };
    if crate::qgis::to_sql(inner).as_deref() != Some(inner) {
        said.approximated(format!(
            "its heat map weight `{}`, written as RustGIS has it, which QGIS may read otherwise",
            crate::qgis::quoted_expression(inner)
        ));
    }
    written
}

/// The weight `inner` of `w` when `w` is `coalesce(to_real(inner), or)` as a whole (not one
/// such call among others): its parentheses close only at its end, outside quoted text.
fn counted<'w>(w: &'w str, or: &str) -> Option<&'w str> {
    let inner = w.strip_prefix("coalesce(to_real(")?.strip_suffix(&format!("), {or})"))?;
    let mut depth = 0i64;
    let mut quote: Option<char> = None;
    for c in inner.chars() {
        match (quote, c) {
            (Some(q), _) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => {
                depth -= 1;
                if depth < 0 {
                    return None;
                }
            }
            _ => {}
        }
    }
    (depth == 0 && quote.is_none()).then_some(inner)
}

/// A polygon layer's (`g`) extrusion written as QGIS's 2.5D renderer, with its roof: QGIS's
/// 2.5D renderer draws one symbol over every feature, the layer's single symbol. Else why not, the
/// note it is written flat with: it has none, has classes, raises nothing (a height or factor of
/// 0 or less), or is in degrees, whose height QGIS would read in degrees.
pub(super) fn extruded(layer: &Layer, g: GeometryType) -> Result<(&Extrusion, &crate::Symbol), &'static str> {
    let Some(x) = layer.extrusion.as_ref().filter(|_| g == GeometryType::Polygon) else {
        return Err("its extrusion, kept but not drawn (RustGIS raises only polygons), which a QGIS style can't keep undrawn");
    };
    let Renderer::Single(roof) = &layer.renderer else {
        return Err(
            "its extrusion, whose symbols differ by feature (classes or proportional sizes), where QGIS's 2.5D renderer draws one symbol: written flat",
        );
    };
    // A fixed height (or none read from a field) raises by its product with the factor; a field
    // by its values times a factor above 0, as Import QGIS Style takes one. (Not above 0 includes
    // a NaN.)
    let above_zero = |v: f64| v > 0.0;
    let raised = match height_field(layer, x) {
        Some(_) => above_zero(x.factor),
        None => above_zero(x.height * x.factor),
    };
    if !raised {
        return Err(
            "its extrusion, whose height QGIS's 2.5D renderer can't take (a field by a factor of 0 or less, or no fixed height above 0): written flat",
        );
    }
    if layer_units(layer).is_some_and(|c| c.is_geographic()) {
        return Err("its extrusion, on a layer in degrees, whose height QGIS's 2.5D renderer would read in degrees: written flat");
    }
    Ok((x, roof))
}

/// The field an extrusion's height is read from: its own where the layer has it, or where its rows
/// are read in place (their fields known once read). A field the layer hasn't (deleted since)
/// gives every feature the fixed height, as RustGIS draws it.
fn height_field<'x>(layer: &Layer, x: &'x Extrusion) -> Option<&'x str> {
    x.field.as_deref().filter(|f| layer.is_streamed() || layer.dataset.field_index(f).is_some())
}

/// The coordinate system the layer's rows are held in, as Import QGIS Style reads a 2.5D height
/// in its units; `None` where its source isn't open to say.
fn layer_units(layer: &Layer) -> Option<rustgis_data::raster::crs::Crs> {
    match &layer.source {
        Some(src) if !src.is_open() => None,
        Some(src) => Some(src.coord_crs()),
        None => Some(layer.dataset.coord_crs()),
    }
}

/// The extrusion as QGIS's 2.5D renderer, as QGIS writes one: a shadow (a glow under the
/// footprint, switched on by RustGIS's cast shadow), the walls in the roof's colour (shaded by the
/// way they face where RustGIS lights them) and the roof (`roof`, the layer's symbol), raised by
/// the height in the layer's units straight up the map (QGIS's 90° from east), as RustGIS's
/// oblique view raises it; the height and angle as QGIS's layer variables.
fn two_and_a_half_d(
    out: &mut String,
    layer: &Layer,
    x: &Extrusion,
    roof: &crate::Symbol,
    effect: &str,
    said: &mut Said,
    most: usize,
) -> bool {
    if x.base_field.is_some() || x.base != 0.0 {
        said.dropped("its extrusion's base, which QGIS's 2.5D renderer hasn't: written rising from the ground");
    }
    if !x.face_culling {
        said.dropped("its extrusion's walls facing away from the viewer, drawn by RustGIS, which QGIS's 2.5D renderer has no setting for");
    }
    if x.shadows {
        said.approximated("its extrusion's cast shadow, written as QGIS's 2.5D shadow, a glow round each footprint");
    }
    // Metres in the layer's units (as Import QGIS Style reads them back).
    let per_unit = match layer_units(layer) {
        Some(c) => c.metres_per_unit(),
        None => {
            said.approximated("its extrusion's height, written as metres (the layer's source isn't open to say its units)");
            1.0
        }
    };
    let factor = x.factor / per_unit;
    let height = match height_field(layer, x) {
        Some(f) => {
            let name = format!("\"{}\"", f.replace('"', "\"\""));
            // A row whose field holds no number stands at the fixed height, as RustGIS draws it.
            let name = if x.height > 0.0 { format!("coalesce(to_real({name}), {})", num(x.height)) } else { name };
            if factor == 1.0 { name } else { format!("{name} * {}", num(factor)) }
        }
        None => num(x.height * factor),
    };
    // A field's name with characters XML can't hold names another: said.
    super::say_control(&height, said);
    said.approximated(
        "its extrusion, written as QGIS's 2.5D renderer: roofs shifted up the map by their height in map units, as RustGIS's oblique view raises them",
    );
    let order = "distance(  @geometry,  translate(    @map_extent_center,    1000 * @map_extent_width * cos( radians( @qgis_25d_angle + 180 ) ),    1000 * @map_extent_width * sin( radians( @qgis_25d_angle + 180 ) )  ))";
    let mut head = String::new();
    renderer_open(&mut head, "  ", layer, "25dRenderer", "");
    // QGIS's own 2.5D renderer draws farthest first.
    out.push_str(&head.replacen("enableorderby=\"0\"", "enableorderby=\"1\"", 1));
    let _ = writeln!(out, "    <orderby>\n      <orderByClause asc=\"0\" nullsFirst=\"1\">{}</orderByClause>\n    </orderby>", esc(order));
    out.push_str("    <symbol type=\"fill\" name=\"symbol\" alpha=\"1\" clip_to_extent=\"1\" force_rhr=\"0\">\n");
    // The shadow: a glow round the footprint, its fill drawn only as the glow.
    let fill = |c: Rgba| {
        [
            ("color", color(c)),
            ("joinstyle", "bevel".to_string()),
            ("offset", "0,0".into()),
            ("offset_unit", "MM".into()),
            ("outline_color", color(c)),
            ("outline_style", "solid".into()),
            ("outline_width", "0.26".into()),
            ("outline_width_unit", "MM".into()),
            ("style", "solid".into()),
        ]
    };
    let option = |out: &mut String, pad: &str, (k, v): &(&str, String)| {
        let _ = writeln!(out, "{pad}<Option name=\"{k}\" type=\"QString\" value=\"{}\"/>", esc(v));
    };
    out.push_str("      <layer class=\"SimpleFill\" enabled=\"1\" locked=\"1\" pass=\"0\">\n        <Option type=\"Map\">\n");
    for p in fill(Rgba::rgb(0, 0, 255)) {
        option(out, "          ", &p);
    }
    out.push_str("        </Option>\n        <effect enabled=\"1\" type=\"effectStack\">\n          <effect type=\"outerGlow\">\n            <Option type=\"Map\">\n");
    for p in [
        ("blend_mode", "0".to_string()),
        ("blur_level", "5".into()),
        ("blur_unit", "MM".into()),
        ("color_type", "0".into()),
        ("draw_mode", "2".into()),
        ("enabled", if x.shadows { "1" } else { "0" }.into()),
        ("opacity", "0.5".into()),
        ("single_color", "17,17,17,255".into()),
        ("spread", "4".into()),
        ("spread_unit", "MapUnit".into()),
    ] {
        option(out, "              ", &p);
    }
    out.push_str("            </Option>\n          </effect>\n        </effect>\n      </layer>\n");
    let generator = |out: &mut String, modifier: &str, colour: Rgba, shaded: bool| {
        out.push_str("      <layer class=\"GeometryGenerator\" enabled=\"1\" locked=\"0\" pass=\"0\">\n        <Option type=\"Map\">\n");
        for p in [("SymbolType", "Fill".to_string()), ("geometryModifier", modifier.to_string()), ("units", "MapUnit".into())] {
            option(out, "          ", &p);
        }
        out.push_str("        </Option>\n");
        out.push_str("        <symbol type=\"fill\" name=\"\" alpha=\"1\" clip_to_extent=\"1\" force_rhr=\"0\">\n");
        out.push_str("          <layer class=\"SimpleFill\" enabled=\"1\" locked=\"0\" pass=\"0\">\n            <Option type=\"Map\">\n");
        for p in fill(colour) {
            option(out, "              ", &p);
        }
        out.push_str("            </Option>\n");
        if shaded {
            data_defined(
                out,
                "            ",
                &[(
                    "fillColor",
                    "set_color_part(   @symbol_color, 'value',  40 + 19 * abs( $pi - azimuth(     point_n( geometry_n(@geometry, @geometry_part_num) , 1 ),     point_n( geometry_n(@geometry, @geometry_part_num) , 2 )  ) ) )",
                )],
            );
        }
        out.push_str("          </layer>\n        </symbol>\n      </layer>\n");
    };
    let walls = format!(
        "order_parts(   extrude(    segments_to_lines( @geometry ),    cos( radians( eval( @qgis_25d_angle ) ) ) * eval( @qgis_25d_height ),    sin( radians( eval( @qgis_25d_angle ) ) ) * eval( @qgis_25d_height )  ),  '{order}',  False)"
    );
    // The walls in the roof's colour, as RustGIS shades its roof's colour for them.
    generator(out, &walls, roof.fill, x.lighting);
    // The roof: the layer's symbol, raised.
    out.push_str("      <layer class=\"GeometryGenerator\" enabled=\"1\" locked=\"0\" pass=\"0\">\n        <Option type=\"Map\">\n");
    for p in [
        ("SymbolType", "Fill".to_string()),
        (
            "geometryModifier",
            "translate(  @geometry,  cos( radians( eval( @qgis_25d_angle ) ) ) * eval( @qgis_25d_height ),  sin( radians( eval( @qgis_25d_angle ) ) ) * eval( @qgis_25d_height ))".into(),
        ),
        ("units", "MapUnit".into()),
    ] {
        option(out, "          ", &p);
    }
    out.push_str("        </Option>\n");
    out.push_str(&symbol(layer, GeometryType::Polygon, roof, &layer.line_strokes, &layer.fill_layers, said, 1));
    out.push_str("      </layer>\n    </symbol>\n");
    out.push_str(effect);
    out.push_str("  </renderer-v2>\n");
    out.push_str("  <customproperties>\n    <Option type=\"Map\">\n");
    out.push_str("      <Option name=\"variableNames\" type=\"StringList\">\n");
    out.push_str("        <Option type=\"QString\" value=\"qgis_25d_height\"/>\n        <Option type=\"QString\" value=\"qgis_25d_angle\"/>\n      </Option>\n");
    out.push_str("      <Option name=\"variableValues\" type=\"StringList\">\n");
    let _ = writeln!(out, "        <Option type=\"QString\" value=\"{}\"/>", esc(&height));
    out.push_str("        <Option type=\"QString\" value=\"90\"/>\n      </Option>\n    </Option>\n  </customproperties>\n");
    out.len() <= most
}
