//! A feature layer's look written as a QGIS layer style (`.qml`), as the importer reads one back
//! (#882 piece 14a): its renderer (Single Symbol, Unique Values, Graduated Colors), its symbols'
//! markers, strokes (with markers, hash marks and arrows along them) and fills (patterns,
//! gradients and shapebursts too) with their symbol levels, its opacity, blending, visibility range
//! and reference scale, and what wraps the renderer or takes its place ([`outer`]: shadows and
//! glows, heat maps, clusters, displacement, extrusion, merged and inverted polygons), and its
//! labels ([`labels`]). What a style can't hold yet is said with a loss code, never left out
//! silently.
//!
//! Sizes are written in millimetres, which QGIS takes at 96 dots to the inch as RustGIS's points
//! are, so a style read back gives the sizes it was written with.

use std::fmt::Write as _;

use rustgis_data::GeometryType;
use rustgis_data::loss::{LossCode, Note, Notes};

use super::QGIS_SCALE;
use crate::effects::Blend;
use crate::fills::{FillLayer, FillPattern, GradientPoint, GradientShape, Spread, Stops};
use crate::symbol_by::{SizeBy, SizeScaling};
use crate::symbology::{
    ArrowHalf, ArrowHeads, LineArrow, LineCap, LineGradient, LineJoin, LineMark, LineMarkers, LineStroke, MAX_LINE_MARKER_SIZE,
    MAX_MARKER_INTERVAL, MAX_STROKE_OFFSET, MIN_MARKER_SIZE, Marker, OTHER_VALUES, Placements, graduated_label,
};
use crate::{Layer, Renderer, Rgba, Symbol};

mod labels;
mod outer;

/// The QGIS version a written style says it is from: one every QGIS since 3.40 reads.
const VERSION: &str = "3.40.0-Bratislava";

/// A layer's style as QGIS's `.qml` text, and what it couldn't hold.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Written {
    pub text: String,
    pub notes: Notes,
}

/// What a written style says about the layer, each once.
#[derive(Default)]
struct Said {
    notes: Notes,
    /// Whether any symbol layer in the current renderer was written as an `InterpolatedLine`.
    wrote_interpolated: bool,
}

impl Said {
    fn note(&mut self, code: LossCode, text: impl Into<String>) {
        let text = text.into();
        if !self.notes.iter().any(|n| n.text == text) {
            self.notes.push(Note::loss(code, text));
        }
    }

    /// A setting left out of the style.
    fn dropped(&mut self, text: impl Into<String>) {
        self.note(LossCode::DroppedQgisExport, text);
    }

    /// A setting the style holds otherwise than RustGIS draws it.
    fn approximated(&mut self, text: impl Into<String>) {
        self.note(LossCode::ApproximatedQgisExport, text);
    }

    /// What QGIS may draw otherwise, depending on what the style isn't written from (the rows,
    /// the drawing): not a loss.
    fn plain(&mut self, text: impl Into<String>) {
        let text = text.into();
        if !self.notes.iter().any(|n| n.text == text) {
            self.notes.push(Note::plain(text));
        }
    }
}

/// `layer`'s style as a QGIS layer style: refused for a raster (whose colouring isn't written
/// yet), a graphics layer (each graphic has its own look) and a table (no style).
pub fn write_style(layer: &Layer) -> Result<Written, String> {
    write_style_within(layer, usize::MAX)?.ok_or_else(|| "the style would be too large".into())
}

/// [`write_style`], stopped (`None`) as soon as the text passes `most` bytes: a layer of many
/// classes isn't written whole to be refused after.
pub fn write_style_within(layer: &Layer, most: usize) -> Result<Option<Written>, String> {
    if layer.raster.is_some() {
        return Err("a raster layer's style can't be exported as a QGIS style yet: only feature layers' can".into());
    }
    if layer.graphics {
        return Err("a graphics layer's look is each graphic's own, which a QGIS style can't hold".into());
    }
    let g = layer.geometry_type();
    if g == GeometryType::None {
        return Err("a table has no style to export as a QGIS style".into());
    }
    let mut said = Said::default();
    left_out(layer, &mut said);
    let mut out = String::new();
    out.push_str("<!DOCTYPE qgis PUBLIC 'http://mrcc.com/qgis.dtd' 'SYSTEM'>\n");
    let scaled = layer.min_scale.is_some() || layer.max_scale.is_some();
    // QGIS's minScale is the out-beyond limit (RustGIS's `min_scale`), maxScale the in-beyond; 0
    // is none. RustGIS's scales are QGIS's times `QGIS_SCALE`.
    let qgis_scale = |s: Option<f64>| s.map_or_else(|| "0".to_string(), |s| num(s / QGIS_SCALE));
    let _ = writeln!(
        out,
        "<qgis version=\"{VERSION}\" styleCategories=\"Symbology|Labeling|Rendering{}\" labelsEnabled=\"{}\" hasScaleBasedVisibilityFlag=\"{}\" minScale=\"{}\" maxScale=\"{}\">",
        // A 2.5D renderer's height and angle are the layer's variables, which QGIS reads from a
        // style only with its custom properties.
        if outer::extruded(layer, g).is_ok() { "|CustomProperties" } else { "" },
        u8::from(layer.labels.enabled && labels::set_up(layer)),
        u8::from(scaled),
        qgis_scale(layer.min_scale),
        qgis_scale(layer.max_scale),
    );
    if !outer::renderers(&mut out, layer, g, &mut said, most) {
        return Ok(None);
    }
    if !labels::labeling(&mut out, layer, g, &mut said, most) {
        return Ok(None);
    }
    for (tag, blend, what) in
        [("blendMode", layer.blend, "the layer's blend"), ("featureBlendMode", layer.feature_blend, "its features' blend")]
    {
        let mode = blend_mode(blend).unwrap_or_else(|| {
            said.approximated(format!("{what}, {}, which QGIS doesn't have, written as Normal", blend.label()));
            0
        });
        let _ = writeln!(out, "  <{tag}>{mode}</{tag}>");
    }
    // (A transparency that isn't a number, which no command sets, is written opaque, and said.)
    let opacity = layer.opacity();
    if opacity.is_nan() {
        said.approximated("a transparency that isn't a number, written opaque");
    }
    let _ = writeln!(out, "  <layerOpacity>{}</layerOpacity>", num(if opacity.is_nan() { 1.0 } else { f64::from(opacity) }));
    let _ = writeln!(out, "  <layerGeometryType>{}</layerGeometryType>", geometry_code(g));
    out.push_str("</qgis>\n");
    Ok((out.len() <= most).then_some(Written { text: out, notes: said.notes }))
}

/// What of `layer` the style doesn't hold yet, each said.
fn left_out(layer: &Layer, said: &mut Said) {
    // (Heat maps, clusters and displacement are written as QGIS's renderers, `outer`.)
    if layer.aggregation.as_ref().is_some_and(|a| a.heat.is_none() && a.cluster.is_none() && a.displacement.is_none()) {
        said.dropped("its hexagon or square bins, which QGIS has no renderer for");
    }
    if layer.diagram.is_some() {
        said.dropped("its diagrams, which a QGIS style written by RustGIS doesn't hold yet");
    }
    if !layer.display_filters.is_empty() {
        said.dropped("its display filters, which QGIS has no setting for");
    }
    if layer.mask.is_some() || layer.raster_mask.is_some() {
        said.dropped("its mask, which a QGIS style written by RustGIS doesn't hold yet");
    }
    // A time binding filters only while the slider applies a window.
    let query = layer.definition_query.as_deref().is_some_and(|q| !q.trim().is_empty());
    let time = layer.time.as_ref().is_some_and(|t| t.window.is_some());
    if query || time {
        said.dropped("its definition query or time window, which filter the features drawn, and which a QGIS style doesn't hold");
    }
    if layer.priority != 0 {
        said.dropped("its draw priority over or under other layers, which a QGIS style has no setting for");
    }
}

/// Whether XML 1.0 can hold `c` (as itself or as a character reference).
fn xml_char(c: char) -> bool {
    !((c as u32) < 0x20 && !matches!(c, '\n' | '\r' | '\t')) && !matches!(c, '\u{FFFE}' | '\u{FFFF}')
}

/// Says `text` (a class value or label, an expression, a font character or name) loses the characters
/// XML can't hold.
fn say_control(text: &str, said: &mut Said) {
    if text.chars().any(|c| !xml_char(c)) {
        said.approximated("class values, labels, expressions or font names with characters XML can't hold, written without them");
    }
}

/// The opening tag of a `<renderer-v2>` of `kind` with its attributes `attrs` (each with a space
/// before it), at `pad`: the layer's symbol levels and reference scale, as Import QGIS Style reads
/// them from every renderer.
fn renderer_open(out: &mut String, pad: &str, layer: &Layer, kind: &str, attrs: &str) {
    let levels = u8::from(layer.stroke_levels);
    // QGIS's scale is RustGIS's over `QGIS_SCALE`; -1 is none.
    let reference = layer.reference_scale.filter(|r| r.is_finite() && *r > 0.0).map_or_else(|| "-1".to_string(), |r| num(r / QGIS_SCALE));
    let _ = writeln!(
        out,
        "{pad}<renderer-v2 type=\"{kind}\"{attrs} symbollevels=\"{levels}\" forceraster=\"0\" enableorderby=\"0\" referencescale=\"{reference}\">"
    );
}

/// The renderer: `<renderer-v2>` with its symbols, `depth` renderers in (inside a renderer that
/// wraps it), with `effect` (the layer's shadow and glow, or nothing) inside it; false, stopped,
/// once it passes `most` bytes.
fn renderer(out: &mut String, layer: &Layer, g: GeometryType, said: &mut Said, most: usize, depth: usize, effect: &str) -> bool {
    let pad = "  ".repeat(depth + 1);
    let open = |out: &mut String, kind: &str, attr: Option<&str>| {
        let attr = attr.map(|a| format!(" attr=\"{}\"", esc(a))).unwrap_or_default();
        renderer_open(out, &pad, layer, kind, &attr);
    };
    if !layer.legend_values().is_empty() {
        said.dropped("the values chosen for its legend of sizes, which QGIS picks itself");
    }
    let mut symbols: Vec<String> = Vec::new();
    // The bytes of the symbols written so far.
    let mut held = 0usize;
    let mut room = |out: &String, symbols: &[String]| {
        held += symbols.last().map_or(0, String::len);
        out.len().saturating_add(held) <= most
    };
    match &layer.renderer {
        Renderer::Single(s) => {
            open(out, "singleSymbol", None);
            symbols.push(symbol(layer, g, s, &layer.line_strokes, &layer.fill_layers, said, depth));
        }
        Renderer::Proportional { base, .. } => {
            // (A point's marker takes its sizes, `data_defined`; RustGIS sizes nothing else by them.)
            if g != GeometryType::Point {
                said.approximated("its proportional symbols, written as one symbol of their base size");
            }
            open(out, "singleSymbol", None);
            symbols.push(symbol(layer, g, base, &layer.line_strokes, &layer.fill_layers, said, depth));
        }
        Renderer::Unique {
            field,
            classes,
            other,
            class_labels,
            other_label,
            class_strokes,
            other_strokes,
            class_fills,
            other_fills,
            expression,
            off,
            other_off,
            keep_order,
            ..
        } => {
            if layer.renderer.heading().is_some() {
                said.dropped("the heading over its classes in the Layers pane, which a QGIS style doesn't hold");
            }
            let attr = match expression {
                Some(e) => {
                    if super::to_sql(e).as_deref() != Some(e.trim()) {
                        said.approximated(format!(
                            "its classes by the expression `{}`, written as RustGIS has it, which QGIS may read otherwise",
                            super::quoted_expression(e)
                        ));
                    }
                    say_control(e, said);
                    e.clone()
                }
                None => quoted_field(field, said),
            };
            open(out, "categorizedSymbol", Some(&attr));
            // An order set by hand that isn't RustGIS's own sort: QGIS lists it, RustGIS's import sorts.
            if *keep_order && sorted_differently(&layer.renderer) {
                said.approximated("its classes' order set by hand, written in that order, which Import QGIS Style sorts again");
            }
            let _ = writeln!(out, "{pad}  <categories>");
            // A value listed twice draws with its first class, as QGIS's first category of it does.
            // In the legend's order (QGIS lists the categories as written): sorted, or as set by
            // hand (`keep_order`); the sort is stable, so a value's first class stays first.
            let mut seen = std::collections::BTreeSet::new();
            for (value, s) in layer.renderer.class_order().into_iter().filter_map(|i| classes.get(i)) {
                if !seen.insert(value.as_str()) {
                    continue;
                }
                // QGIS (and Import QGIS Style) takes a category of an empty value, or of NULL, as
                // the rest of the values: such a class can't be written as one.
                if value.is_empty() || value == "NULL" {
                    said.dropped(format!("its class of the value \"{value}\", which QGIS reads as all other values"));
                    continue;
                }
                let strokes = class_strokes.get(value).unwrap_or(&layer.line_strokes);
                let fills = class_fills.get(value).unwrap_or(&layer.fill_layers);
                let label = class_labels.get(value).unwrap_or(value);
                say_control(value, said);
                say_control(label, said);
                let shown = !off.contains(value) || draws(g, s, strokes, fills);
                let render = shown || painted_by_expressions(layer, g, strokes, fills, said);
                let _ = writeln!(
                    out,
                    "{pad}    <category value=\"{}\" label=\"{}\" symbol=\"{}\" render=\"{render}\" type=\"string\"/>",
                    esc(value),
                    esc(label),
                    symbols.len(),
                );
                symbols.push(symbol(layer, g, s, strokes, fills, said, depth));
                if !room(out, &symbols) {
                    return false;
                }
            }
            // QGIS's category of no value takes every other value. The rest switched off is left out
            // only when it draws nothing: RustGIS still draws it otherwise (as a class switched off).
            let strokes = if other_strokes.is_empty() { &layer.line_strokes } else { other_strokes };
            let fills = if other_fills.is_empty() { &layer.fill_layers } else { other_fills };
            let shown = !*other_off || draws(g, other, strokes, fills);
            if shown || painted_by_expressions(layer, g, strokes, fills, said) {
                let label = other_label.as_deref().unwrap_or(OTHER_VALUES);
                say_control(label, said);
                let _ = writeln!(
                    out,
                    "{pad}    <category value=\"\" label=\"{}\" symbol=\"{}\" render=\"true\" type=\"string\"/>",
                    esc(label),
                    symbols.len()
                );
                symbols.push(symbol(layer, g, other, strokes, fills, said, depth));
            }
            let _ = writeln!(out, "{pad}  </categories>");
        }
        Renderer::Graduated { field, breaks, symbols: syms, min, class_labels, class_strokes, class_fills, off, .. } => {
            let mut attr = quoted_field(field, said);
            if let Some(divisor) = layer.renderer.normalization() {
                // A saved style can outlive its join. Keep the expression so it still works
                // on a complete layer, but say which inputs are absent on this one.
                let mut missing = [field.as_str(), divisor].into_iter().filter(|f| layer.dataset.field_index(f).is_none());
                if let Some(first) = missing.next() {
                    let fields = match missing.next() {
                        Some(other) if !first.eq_ignore_ascii_case(other) => format!("2 fields are missing ({first}, {other})"),
                        _ => format!("1 field is missing ({first})"),
                    };
                    said.approximated(format!("its graduated ratio cannot be evaluated on this layer because {fields}"));
                } else {
                    // Exporting a style stays one pass over the renderer, not the feature rows, so
                    // it can't tell whether any ratio is undefined. RustGIS draws those with a
                    // fallback symbol; QGIS has no graduated range for NULLIF's NULL result.
                    said.plain("QGIS doesn't draw features whose normalization divisor is NULL or zero; the style doesn't check for them");
                }
                // A QGIS expression uses floating-point division. NULLIF keeps zero out of the ranges.
                let by = quoted_field(divisor, said);
                attr = format!("{attr} / nullif({by}, 0)");
            }
            open(out, "graduatedSymbol", Some(&attr));
            let _ = writeln!(out, "{pad}  <ranges>");
            let mut lo = crate::symbology::graduated_low(breaks, *min);
            let last = breaks.len().saturating_sub(1);
            for (i, (b, s)) in breaks.iter().zip(syms).enumerate() {
                let label = class_labels
                    .get(&i)
                    .cloned()
                    .unwrap_or_else(|| graduated_label(lo, *b, layer.renderer.normalization().is_some(), *min, breaks));
                say_control(&label, said);
                // RustGIS draws a value below the first class's low end in it, and one above the
                // last bound in the last: the ranges are open at both ends, as QGIS draws nothing
                // outside them.
                let lower = if i == 0 { -f64::MAX } else { lo };
                let upper = if i == last { f64::MAX } else { *b };
                let strokes = class_strokes.get(&i).unwrap_or(&layer.line_strokes);
                let fills = class_fills.get(&i).unwrap_or(&layer.fill_layers);
                let shown = !off.contains(&i) || draws(g, s, strokes, fills);
                let render = shown || painted_by_expressions(layer, g, strokes, fills, said);
                let _ = writeln!(
                    out,
                    "{pad}    <range lower=\"{}\" upper=\"{}\" label=\"{}\" symbol=\"{}\" render=\"{render}\"/>",
                    bound(lower),
                    bound(upper),
                    esc(&label),
                    symbols.len(),
                );
                symbols.push(symbol(layer, g, s, strokes, fills, said, depth));
                if !room(out, &symbols) {
                    return false;
                }
                lo = *b;
            }
            let _ = writeln!(out, "{pad}  </ranges>");
        }
    }
    let _ = writeln!(out, "{pad}  <symbols>");
    for (i, s) in symbols.iter().enumerate() {
        out.push_str(&s.replacen("name=\"\"", &format!("name=\"{i}\""), 1));
    }
    let _ = writeln!(out, "{pad}  </symbols>");
    out.push_str(effect);
    let _ = writeln!(out, "{pad}</renderer-v2>");
    out.len() <= most
}

/// Whether a class switched off that draws nothing of its own is painted by the layer's
/// expressions ([`data_defined`] writes them on its symbol): written switched on, so QGIS draws it
/// as RustGIS does (said, since QGIS then clusters it too).
///
/// On a stack, a size expression is not ink here: [`data_defined`] calls [`scaled_layers`] to
/// write it, or says what the stack can't hold.
fn painted_by_expressions(layer: &Layer, g: GeometryType, strokes: &[LineStroke], fills: &[FillLayer], said: &mut Said) -> bool {
    let by = &layer.symbol_by;
    let plain = match g {
        GeometryType::Point | GeometryType::Polyline => strokes.is_empty(),
        _ => fills.is_empty(),
    };
    let has = |e: &Option<String>| e.as_deref().is_some_and(|e| !e.trim().is_empty());
    let ink = match g {
        GeometryType::Point => (plain && has(&by.size)) || has(&by.fill) || has(&by.stroke) || has(&by.stroke_width),
        GeometryType::Polyline => has(&by.stroke) || has(&by.stroke_width),
        _ => has(&by.fill) || has(&by.stroke) || has(&by.stroke_width),
    };
    if plain && ink {
        said.approximated(
            "classes switched off that draw only by the colours, sizes or widths of expressions, written switched on, as RustGIS draws them",
        );
        return true;
    }
    if !plain && ink {
        dropped_stacked(layer, g, said);
    }
    false
}

/// Whether a class draws anything: its symbol, or a stack of its own. A class switched off (its
/// value in the renderer's `off`) is written switched off only where it draws nothing, as a QGIS
/// category switched off reads: RustGIS draws one with its symbol, and leaves it out of clusters
/// and displacement only.
fn draws(g: GeometryType, s: &Symbol, strokes: &[LineStroke], fills: &[FillLayer]) -> bool {
    match g {
        // A point's marks are drawn in place of its marker.
        GeometryType::Point if !strokes.is_empty() => strokes.iter().any(|st| mark_draws(s, st)),
        GeometryType::Point => point_draws(s),
        // A line's strokes take its symbol's stroke's place; one that shows draws.
        GeometryType::Polyline if !strokes.is_empty() => strokes.iter().any(|st| line_stroke_draws(s, st)),
        GeometryType::Polygon if fills.is_empty() => s.draws(g),
        // Stacked fills take the symbol's fill's place (No Fill's one transparent fill shows
        // nothing); its outline stays.
        GeometryType::Polygon => (s.stroke.a() > 0 && s.stroke_width > 0.0) || fills.iter().any(|f| f.draws(s.fill)),
        _ => s.draws(g),
    }
}

/// Whether a point's own marker puts ink down: as [`Symbol::draws`], at the point RustGIS draws a
/// marker of no size at.
fn point_draws(s: &Symbol) -> bool {
    Symbol { size: s.size.max(MIN_MARKER_SIZE), ..*s }.draws(GeometryType::Point)
}

/// Whether a line's stroke `st` (of symbol `s`) puts ink down, as RustGIS draws it: an arrow (a
/// fill or an outline that shows) and marks (an image; a hash of some width and colour; a marker
/// in a colour or with an outline that shows) instead of a line, else a line of some width in a
/// colour that shows. (An image that doesn't decode, or a blank character, counts as ink.)
fn line_stroke_draws(s: &Symbol, st: &LineStroke) -> bool {
    let (c, w) = st.resolve(s);
    let w = if w.is_nan() { 0.0 } else { w };
    let arrow = st.arrow.is_some_and(|a| c.a() > 0 || a.outline.is_some_and(|o| o.a() > 0 && w > 0.0));
    let marks = st.markers.is_some_and(|m| match m.mark {
        LineMark::Marker(Marker::Picture(p)) if !p.is_default() => true,
        LineMark::Hash => w > 0.0 && c.a() > 0,
        LineMark::Marker(_) => c.a() > 0 || m.outline.is_some_and(|o| o.a() > 0 && w > 0.0),
    });
    if st.arrow.is_some() || st.markers.is_some() {
        return arrow || marks;
    }
    w > 0.0 && c.a() > 0
}

/// Whether a point's mark `st` (of symbol `s`) puts ink down, as `point_marks` draws it: its
/// fill (the stroke's colour, else the symbol's), or its outline; a hash mark, its line.
fn mark_draws(s: &Symbol, st: &LineStroke) -> bool {
    let Some(m) = st.markers else { return false };
    let fill = st.color.unwrap_or(s.fill);
    let width = st.width.unwrap_or(s.stroke_width);
    match m.mark {
        // (A hash mark's line is drawn at least half a pixel wide.)
        LineMark::Hash => fill.a() > 0,
        // An image shows whatever its colours (one that didn't decode is a circle of them).
        LineMark::Marker(Marker::Picture(p)) if !p.is_default() => true,
        LineMark::Marker(_) => fill.a() > 0 || m.outline.is_some_and(|c| c.a() > 0 && width > 0.0),
    }
}

/// A field named in a renderer's `attr`: quoted, as QGIS reads a name with spaces, a double
/// quote in it doubled (as QGIS 4.4.0 reads `"a""b"` as the field `a"b`).
fn quoted_field(field: &str, said: &mut Said) -> String {
    say_field(field, said);
    format!("\"{}\"", field.replace('"', "\"\""))
}

/// Says a field's name loses the characters XML can't hold.
fn say_field(field: &str, said: &mut Said) {
    if field.chars().any(|c| !xml_char(c)) {
        said.approximated("a field whose name holds characters XML can't hold, written without them");
    }
}

/// What sets a data-defined setting.
#[derive(Clone)]
enum Setting {
    Expression(String),
    /// A field's range of values, as QGIS's size assistant, and the size (points) of a feature of
    /// no value.
    Range(SizeBy, f32),
}

/// One symbol layer: its QGIS class, its pass (symbol level) and settings, and a symbol inside it.
struct SymbolLayer {
    class: &'static str,
    pass: u8,
    props: Vec<(&'static str, String)>,
    inner: Option<String>,
    /// Its settings by field or expression: QGIS's name for each and what sets it.
    by: Vec<(&'static str, Setting)>,
    /// Whether a point's mark turns with the layer's [`Layer::marker_rotation`].
    turns: bool,
    /// The colours an interpolated line's ramp runs between, from the value 0 to 1.
    ramp: Option<LineGradient>,
}

/// A symbol of `g`'s kind: `s` drawn with the stacked `strokes` (a line's) or `fills` (a
/// polygon's), as RustGIS draws a class of the layer. Written with an empty `name`, which the
/// renderer numbers.
fn symbol(
    layer: &Layer,
    g: GeometryType,
    s: &Symbol,
    strokes: &[LineStroke],
    fills: &[FillLayer],
    said: &mut Said,
    depth: usize,
) -> String {
    let (kind, mut layers) = match g {
        GeometryType::Point => ("marker", marker_layers(layer.stroke_levels, s, strokes, said)),
        GeometryType::Polyline => ("line", line_layers(layer.stroke_levels, s, strokes, said)),
        _ => ("fill", fill_layers(layer, s, fills, said)),
    };
    let plain = match g {
        GeometryType::Point | GeometryType::Polyline => strokes.is_empty(),
        _ => fills.is_empty(),
    };
    data_defined(layer, g, s, if g == GeometryType::Point { strokes } else { &[] }, plain, &mut layers, said);
    symbol_xml(kind, &layers, 6 + 2 * depth)
}

/// RustGIS's lengths (1/96 inch) as the millimetres the style's sizes are in (Import QGIS Style
/// reads a size expression of this factor back as it was).
const MM_PER_POINT: f64 = 25.4 / 96.0;

/// The layer's sizes, colours and angles from fields or expressions ([`Layer::symbol_by`], and a
/// point's [`Layer::marker_rotation`]) as data-defined settings of the symbol layers that draw them,
/// as Import QGIS Style reads them back: on a `plain` symbol (one marker, line or fill), and the
/// sizes and a field's angle on a point's stacked `marks` ([`scaled_layers`]). The rest on those, on
/// a line of several strokes or a polygon of several fills, and those RustGIS draws on no layer of
/// the kind, are said.
fn data_defined(
    layer: &Layer,
    g: GeometryType,
    s: &Symbol,
    marks: &[LineStroke],
    plain: bool,
    layers: &mut [SymbolLayer],
    said: &mut Said,
) {
    let by = &layer.symbol_by;
    let text = |e: &Option<String>| e.as_deref().map(str::trim).filter(|e| !e.is_empty()).map(str::to_string);
    let points = g == GeometryType::Point;
    let scaled = |e: String| format!("({e}) * {}", num(MM_PER_POINT));
    // Each as QGIS names it, where RustGIS draws it on this kind of layer.
    let (size, fill) = (text(&by.size).filter(|_| points), text(&by.fill).filter(|_| g != GeometryType::Polyline));
    // (Each with the expression as RustGIS has it, and as written: sizes in millimetres.)
    let set: Vec<(&'static str, String, String)> = [
        ("size", size, true),
        ("fillColor", fill, false),
        ("outlineColor", text(&by.stroke), false),
        ("outlineWidth", text(&by.stroke_width), true),
        ("angle", text(&by.angle).filter(|_| points), false),
    ]
    .into_iter()
    .filter_map(|(name, e, size)| e.map(|e| (name, e.clone(), if size { scaled(e) } else { e })))
    .collect();
    let undrawn: Vec<&str> = [
        (!points && text(&by.size).is_some(), "sizes"),
        (g == GeometryType::Polyline && text(&by.fill).is_some(), "fill colours"),
        (!points && (text(&by.angle).is_some() || layer.marker_rotation.is_some()), "angles"),
    ]
    .into_iter()
    .filter_map(|(on, what)| on.then_some(what))
    .collect();
    if !undrawn.is_empty() {
        let on = if g == GeometryType::Polyline { "lines" } else { "polygons" };
        said.dropped(format!(
            "its {} from fields or expressions, kept but not drawn (RustGIS doesn't draw them on {on}), which a QGIS style can't keep undrawn",
            joined(&undrawn)
        ));
    }
    if g == GeometryType::Polyline && by.sets_gradient() {
        said.dropped("the colours of its gradients from expressions, which a QGIS style written by RustGIS doesn't hold yet");
    }
    // A field's angle: QGIS's clockwise, minus for one counterclockwise.
    let turn = layer.marker_rotation.as_ref().filter(|_| points).map(|r| {
        let field = quoted_field(&r.field, said);
        if r.counterclockwise { format!("-{field}") } else { field }
    });
    let mut range = ranged(layer, g);
    let sized = if points { "size" } else { "outlineWidth" };
    if plain || points {
        // RustGIS sizes by the expression, by the range where it gives no finite number.
        if range.is_some() && set.iter().any(|(name, ..)| *name == sized) {
            said.approximated(
                "its sizes or widths by a field's range of values under an expression's, left out: a feature the expression gives no number is drawn at its symbol's own size",
            );
            range = None;
        }
    }
    if plain {
        for (_, e, _) in &set {
            say_expression(e, said);
        }
        let mut set: Vec<(&'static str, String)> = set.into_iter().map(|(name, _, written)| (name, written)).collect();
        // RustGIS turns by the expression's angle, by the field's where it gives no finite number.
        if let Some(t) = turn {
            match set.iter_mut().find(|(name, _)| *name == "angle") {
                Some((_, a)) => {
                    *a = format!("coalesce(to_real({a}), {t})");
                    if a.chars().count() > rustgis_data::query::MAX_LEN {
                        said.approximated("its combined angle expression and field rotation, longer than Import QGIS Style reads back");
                    }
                }
                None => set.push(("angle", t)),
            }
        }
        // A fill or outline of no colour or width of its own that an expression sets is drawn:
        // QGIS draws none under the style "no".
        let filled = g != GeometryType::Point && g != GeometryType::Polyline && set.iter().any(|(name, _)| *name == "fillColor");
        let colour = s.stroke.a() > 0 || set.iter().any(|(name, _)| *name == "outlineColor");
        let width_by = set.iter().any(|(name, _)| *name == "outlineWidth");
        let outlined = g != GeometryType::Polyline && colour && (s.stroke_width > 0.0 || width_by);
        if outlined && s.stroke_width <= 0.0 {
            said.approximated(
                "outlines of no width of their own whose width an expression sets, drawn by QGIS as hairlines where it gives none",
            );
        }
        let range = range.map(|by| {
            // A class of no size hides its features of no value; one under a point is drawn at one.
            // (A line class of no width draws them as hairlines, as QGIS does.)
            let own = if !points {
                s.stroke_width.max(0.0)
            } else if s.size == 0.0 {
                0.0
            } else {
                s.size.max(MIN_MARKER_SIZE)
            };
            say_field(&by.field, said);
            say_range(&by, points, points.then_some(1.0), said);
            (sized, Setting::Range(by, own))
        });
        for l in layers.iter_mut() {
            l.by.extend(set.iter().map(|(name, e)| (*name, Setting::Expression(e.clone()))));
            l.by.extend(range.clone());
            if outlined || filled {
                for (k, v) in &mut l.props {
                    if (outlined && *k == "outline_style") || (filled && *k == "style") {
                        *v = "solid".into();
                    }
                }
            }
        }
        return;
    }
    // A marker of several marks scales them with its size and turns its rotating ones by a field, as
    // Import QGIS Style reads it; the rest isn't read back from such a symbol.
    let (size, set): (Vec<_>, Vec<_>) = set.into_iter().partition(|(name, ..)| points && *name == "size");
    if points {
        let size = match size.into_iter().next() {
            Some((_, e, _)) => Some(Setting::Expression(e)),
            None => range.take().map(|by| Setting::Range(by, s.size)),
        };
        if let Some(size) = size {
            scaled_layers(size, s, marks, layers, said);
        }
    }
    if let Some(t) = turn.filter(|_| !set.iter().any(|(name, ..)| *name == "angle")) {
        for l in layers.iter_mut().filter(|l| l.turns) {
            if l.props.iter().any(|(k, v)| *k == "angle" && v.parse::<f64>().is_ok_and(|a| a != 0.0)) {
                said.approximated(
                    "turned marks of an angle of their own, where QGIS turns by the field alone rather than adding the mark's own angle",
                );
            }
            l.by.push(("angle", Setting::Expression(t.clone())));
        }
    }
    if !set.is_empty() {
        dropped_stacked(layer, g, said);
    }
    if range.is_some() {
        said.dropped(format!(
            "its widths by a field's range of values on {}, which a QGIS style written by RustGIS doesn't hold yet",
            stacked(g)
        ));
    }
}

/// The size a point's mark is written at (points): a marker no smaller than RustGIS draws one.
fn mark_size(m: &LineMarkers) -> f32 {
    if matches!(m.mark, LineMark::Hash) { m.size.max(0.0) } else { m.size.max(MIN_MARKER_SIZE) }
}

/// Sets the `layers` written for a point's stacked `marks` to scale with `size` (in points, of
/// symbol `s`), their offsets too, as RustGIS scales them against the symbol's own size. Written as
/// QGIS's own symbols of several layers are when sized as a whole, by their largest layer's size:
/// that layer takes the size itself, the others their share of it as an expression, and each
/// layer's offset is an expression of it.
fn scaled_layers(size: Setting, s: &Symbol, marks: &[LineStroke], layers: &mut [SymbolLayer], said: &mut Said) {
    let marks: Vec<(&LineStroke, LineMarkers)> = marks.iter().filter_map(|st| Some((st, st.markers?))).collect();
    let largest = marks.iter().map(|(_, m)| mark_size(m)).fold(0.0, f32::max);
    if marks.is_empty() {
        said.dropped("its sizes from a field or an expression on a point's strokes with no marker, which draw nothing and a QGIS style can't keep undrawn");
        return;
    }
    if !(s.size.is_finite() && s.size > 0.0) || largest <= 0.0 {
        said.dropped("its sizes from a field or an expression on marks of no size, or of a symbol of no size, which RustGIS doesn't scale");
        return;
    }
    // How much larger the largest mark is than the symbol's size, which the marks are set for.
    let k = largest / s.size;
    if !k.is_finite() {
        said.dropped("its sizes from a field or an expression on marks of no size, or of a symbol of no size, which RustGIS doesn't scale");
        return;
    }
    let (whole, text) = match size {
        Setting::Expression(e) => {
            say_expression(&e, said);
            let text = format!("({e}) * {}", num(f64::from(k) * MM_PER_POINT));
            (Setting::Expression(text.clone()), text)
        }
        Setting::Range(by, _) => {
            let (min_size, max_size) = (by.min_size * k, by.max_size * k);
            let most = by.min_size.max(by.max_size) / s.size;
            if !min_size.is_finite() || !max_size.is_finite() || !most.is_finite() {
                said.dropped(
                    "its sizes from a field or an expression on marks of no size, or of a symbol of no size, which RustGIS doesn't scale",
                );
                return;
            }
            say_field(&by.field, said);
            // The smallest marker's sizes (a hash mark has no smallest size).
            let least = marks.iter().filter(|(_, m)| !matches!(m.mark, LineMark::Hash)).map(|(_, m)| mark_size(m)).reduce(f32::min);
            say_range(&by, true, least.map(|l| l / s.size), said);
            if marks.iter().any(|(st, m)| mark_size(m) * most > MAX_LINE_MARKER_SIZE || st.offset.abs() * most > MAX_STROKE_OFFSET) {
                said.approximated(
                    "stacked marks a field's range of values makes larger, or puts farther off, than 100 points, where RustGIS holds them and QGIS doesn't",
                );
            }
            if marks.iter().any(|(_, m)| m.offset_along.abs() * most > MAX_MARKER_INTERVAL) {
                said.approximated(
                    "stacked marks' offsets along the line that a field's range of values puts farther off than 10000 points, where RustGIS holds them and QGIS doesn't",
                );
            }
            let by = SizeBy { min_size, max_size, ..by };
            let text = outer::assistant_expression(&by, largest);
            (Setting::Range(by, largest), text)
        }
    };
    let share = |v: f32| super::symbol::share(v, largest);
    for (l, (st, m)) in layers.iter_mut().zip(&marks) {
        let own = mark_size(m);
        l.by.push(("size", if own == largest { whole.clone() } else { Setting::Expression(format!("{}*({text})", share(own))) }));
        if m.offset_along != 0.0 || st.offset != 0.0 {
            let part = |v: f32| if v == 0.0 { "'0'".to_string() } else { format!("tostring({}*({text}))", share(v)) };
            l.by.push(("offset", Setting::Expression(format!("{}|| ',' || {}", part(m.offset_along), part(st.offset)))));
        }
    }
}

/// The layer's marker sizes (a line layer's widths) by a field's range of values, where RustGIS
/// draws them: its size mapping, or Proportional Symbols.
fn ranged(layer: &Layer, g: GeometryType) -> Option<SizeBy> {
    match &layer.renderer {
        Renderer::Proportional { field, min_size, max_size, min, max, .. } => (g == GeometryType::Point).then(|| SizeBy {
            field: field.clone(),
            min: *min,
            max: *max,
            min_size: *min_size,
            max_size: *max_size,
            scaling: SizeScaling::Area,
            legend_values: Vec::new(),
        }),
        _ => layer.size_by.clone().filter(|_| SizeBy::applies_to(layer)),
    }
}

/// Says what QGIS draws otherwise of the smallest sizes (or widths) `by` gives, and of a range it
/// takes for none. `marker`: the size of the layer's smallest marker where `by` gives 1 (none: no
/// marker is held to a smallest size).
fn say_range(by: &SizeBy, points: bool, marker: Option<f32>, said: &mut Said) {
    let least = by.min_size.min(by.max_size);
    if marker.is_some_and(|k| least * k < MIN_MARKER_SIZE) && by.min_size.max(by.max_size) > 0.0 {
        said.approximated("markers smaller than a point by a field's range of values, which RustGIS draws at a point and QGIS smaller");
    }
    if !points && least <= 0.0 {
        said.approximated("lines of no width by a field's range of values, which RustGIS doesn't draw and QGIS draws as hairlines");
    }
    if by.max > by.min && by.max - by.min <= super::symbol::NO_RANGE && by.min_size != by.max_size {
        said.approximated(format!(
            "{} by a field's range of values too narrow for QGIS, which draws every value at the first",
            if points { "sizes" } else { "widths" }
        ));
    }
}

/// Says that data-defined settings on a stacked symbol aren't held yet.
fn dropped_stacked(layer: &Layer, g: GeometryType, said: &mut Said) {
    let of = stacked(g);
    let points = g == GeometryType::Point;
    let what = if points { "colours, outline widths and angles" } else { "colours and widths" };
    // (A field's angle turns the marks only where no expression sets one.)
    let under = points && layer.marker_rotation.is_some() && layer.symbol_by.angle.as_deref().is_some_and(|a| !a.trim().is_empty());
    let turned = if under { " (and its angles from a field)" } else { "" };
    said.dropped(format!("its {what} from expressions on {of}{turned}, which a QGIS style written by RustGIS doesn't hold yet"));
}

/// A stacked symbol of `g`'s kind, as notes name it.
fn stacked(g: GeometryType) -> &'static str {
    match g {
        GeometryType::Point => "a marker of several marks",
        GeometryType::Polyline => "a line of several strokes",
        _ => "a polygon of several fills",
    }
}

/// `items` as a list in a sentence: "a", "a and b", "a, b and c".
fn joined(items: &[&str]) -> String {
    match items {
        [first @ .., last] if !first.is_empty() => format!("{} and {last}", first.join(", ")),
        _ => items.concat(),
    }
}

/// Says `e`, an expression written as RustGIS has it, may read otherwise in QGIS when it isn't a
/// clause both read alike.
fn say_expression(e: &str, said: &mut Said) {
    if super::to_sql(e).as_deref() != Some(e.trim()) {
        said.approximated(format!(
            "its sizes, colours or angles by the expression `{}`, written as RustGIS has it, which QGIS may read otherwise",
            super::quoted_expression(e)
        ));
    }
    say_control(e, said);
}

fn symbol_xml(kind: &str, layers: &[SymbolLayer], indent: usize) -> String {
    let pad = " ".repeat(indent);
    let mut out = String::new();
    let _ = writeln!(out, "{pad}<symbol type=\"{kind}\" name=\"\" alpha=\"1\" clip_to_extent=\"1\" force_rhr=\"0\">");
    for l in layers {
        let _ = writeln!(out, "{pad}  <layer class=\"{}\" enabled=\"1\" locked=\"0\" pass=\"{}\">", l.class, l.pass);
        let _ = writeln!(out, "{pad}    <Option type=\"Map\">");
        for (k, v) in &l.props {
            let _ = writeln!(out, "{pad}      <Option name=\"{k}\" type=\"QString\" value=\"{}\"/>", esc(v));
        }
        if let Some(g) = l.ramp {
            color_ramp(&mut out, &format!("{pad}      "), g);
        }
        let _ = writeln!(out, "{pad}    </Option>");
        if !l.by.is_empty() {
            outer::settings(&mut out, &format!("{pad}    "), "data_defined_properties", &l.by);
        }
        if let Some(inner) = &l.inner {
            out.push_str(&inner.replacen("name=\"\"", "name=\"@0@0\"", 1));
        }
        let _ = writeln!(out, "{pad}  </layer>");
    }
    let _ = writeln!(out, "{pad}</symbol>");
    out
}

/// An interpolated line's colour ramp between two colours, as QGIS keeps one: its colours by value,
/// and the ramp they were made from, which its dialog shows.
fn color_ramp(out: &mut String, pad: &str, g: LineGradient) {
    let (from, to) = (color(g.from), color(g.to));
    let _ = writeln!(out, "{pad}<Option name=\"color_ramp_shader\" type=\"Map\">");
    for (k, v) in [("classification_mode", 1), ("label_precision", 6), ("type", 0), ("value_out_of_range", 0)] {
        let _ = writeln!(out, "{pad}  <Option name=\"color_ramp_shader_{k}\" type=\"int\" value=\"{v}\"/>");
    }
    for (k, v) in [("minimum", 0), ("maximum", 1)] {
        let _ = writeln!(out, "{pad}  <Option name=\"color_ramp_shader_{k}_value\" type=\"double\" value=\"{v}\"/>");
    }
    let _ = writeln!(out, "{pad}  <Option name=\"color_ramp_shader_items_list\" type=\"List\">");
    for (v, c) in [(0, &from), (1, &to)] {
        let _ = writeln!(out, "{pad}    <Option type=\"Map\">");
        let _ = writeln!(out, "{pad}      <Option name=\"color\" type=\"QString\" value=\"{c}\"/>");
        let _ = writeln!(out, "{pad}      <Option name=\"label\" type=\"QString\" value=\"{v}\"/>");
        let _ = writeln!(out, "{pad}      <Option name=\"value\" type=\"double\" value=\"{v}\"/>");
        let _ = writeln!(out, "{pad}    </Option>");
    }
    let _ = writeln!(out, "{pad}  </Option>");
    let _ = writeln!(out, "{pad}  <Option name=\"color_ramp_source\" type=\"Map\">");
    let _ = writeln!(out, "{pad}    <Option name=\"name\" type=\"QString\" value=\"\"/>");
    let _ = writeln!(out, "{pad}    <Option name=\"properties\" type=\"Map\">");
    for (k, v) in [("color1", from.as_str()), ("color2", &to), ("discrete", "0"), ("rampType", "gradient")] {
        let _ = writeln!(out, "{pad}      <Option name=\"{k}\" type=\"QString\" value=\"{v}\"/>");
    }
    let _ = writeln!(out, "{pad}    </Option>");
    let _ = writeln!(out, "{pad}    <Option name=\"type\" type=\"QString\" value=\"gradient\"/>");
    let _ = writeln!(out, "{pad}  </Option>");
    let _ = writeln!(out, "{pad}</Option>");
}

/// Whether Unique Values' classes, sorted as RustGIS sorts them, are in another order than listed.
fn sorted_differently(r: &Renderer) -> bool {
    let mut sorted = r.clone();
    if let Renderer::Unique { keep_order, .. } = &mut sorted {
        *keep_order = false;
    }
    sorted.class_order().iter().enumerate().any(|(i, k)| i != *k)
}

/// Said of a marker smaller than RustGIS draws one.
const SMALLEST: &str = "markers smaller than a point, written at a point, as RustGIS draws them";

/// Says a gradient that a stroke of markers or an arrow keeps, which isn't drawn.
fn undrawn_gradient(st: &LineStroke, said: &mut Said) {
    if st.gradient.is_some() {
        said.dropped("its colour gradients on markers or arrows, kept but not drawn, which a QGIS style can't keep undrawn");
    }
}

/// A point's marker, or its stacked marks (`marks`, a point layer's strokes of markers), bottom
/// first, each a marker layer of its own as Import QGIS Style reads them back: drawn in place of
/// the marker, as RustGIS draws them, a hash mark as QGIS's line marker. Strokes with no marker draw
/// nothing and are left out (when none is written, a marker of no ink stands for them).
fn marker_layers(levels: bool, s: &Symbol, marks: &[LineStroke], said: &mut Said) -> Vec<SymbolLayer> {
    // RustGIS draws a marker no smaller than a point (one of no size too).
    if marks.is_empty() {
        if s.size < MIN_MARKER_SIZE && point_draws(s) {
            said.approximated(SMALLEST);
        }
        return vec![marker_layer(&Symbol { size: s.size.max(MIN_MARKER_SIZE), ..*s }, said)];
    }
    let mut out = Vec::new();
    for (i, st) in marks.iter().enumerate() {
        let Some(m) = st.markers else { continue };
        undrawn_gradient(st, said);
        let width = st.width.unwrap_or(s.stroke_width).max(0.0);
        let fill = st.color.unwrap_or(s.fill);
        let size = mark_size(&m);
        let mut l = match m.mark {
            LineMark::Marker(shape) => {
                if m.size < MIN_MARKER_SIZE && mark_draws(s, st) {
                    said.approximated(SMALLEST);
                }
                let outline = m.outline.filter(|c| c.a() > 0 && width > 0.0);
                let stroke_width = if outline.is_some() { width } else { 0.0 };
                marker_layer(&Symbol { fill, stroke: outline.unwrap_or(Rgba::TRANSPARENT), stroke_width, size, marker: shape }, said)
            }
            LineMark::Hash => {
                let mut l = marker_layer(&Symbol { fill, stroke: fill, stroke_width: width, size, marker: Marker::Circle }, said);
                for (name, value) in &mut l.props {
                    match *name {
                        "name" => *value = "line".into(),
                        // (One of no width is a hairline in both.)
                        "outline_style" => *value = if fill.a() > 0 && size > 0.0 { "solid" } else { "no" }.into(),
                        _ => {}
                    }
                }
                // Square-cut ends: QGIS's own reach past the line's length.
                l.props.push(("cap_style", "flat".into()));
                l
            }
        };
        for (name, value) in &mut l.props {
            match *name {
                "angle" => *value = num(f64::from(m.angle)),
                "offset" => *value = format!("{},{}", mm(m.offset_along), mm(st.offset)),
                _ => {}
            }
        }
        l.pass = if levels { st.level.unwrap_or_else(|| u8::try_from(i).unwrap_or(u8::MAX)) } else { 0 };
        l.turns = m.rotate;
        out.push(l);
    }
    if out.is_empty() {
        out.push(marker_layer(&Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..*s }, said));
    }
    out
}

fn marker_layer(s: &Symbol, said: &mut Said) -> SymbolLayer {
    let outlined = s.stroke.a() > 0 && s.stroke_width > 0.0;
    let mut props = vec![
        ("color", color(s.fill)),
        ("outline_color", color(s.stroke)),
        ("outline_style", if outlined { "solid" } else { "no" }.to_string()),
        ("outline_width", mm(s.stroke_width)),
        ("outline_width_unit", "MM".into()),
        ("size", mm(s.size)),
        ("size_unit", "MM".into()),
        ("angle", "0".into()),
        ("offset", "0,0".into()),
        ("offset_unit", "MM".into()),
        ("horizontal_anchor_point", "1".into()),
        ("vertical_anchor_point", "1".into()),
    ];
    let class = match s.marker {
        Marker::Char(glyph) => {
            // One XML can't hold is read back as `A` (an empty character): written so.
            let ch = if xml_char(glyph.ch) {
                glyph.ch.to_string()
            } else {
                said.approximated("font markers' characters XML can't hold, written as A");
                "A".to_string()
            };
            props.push(("chr", ch));
            say_control(glyph.font.as_str(), said);
            props.push(("font", glyph.font.as_str().to_string()));
            "FontMarker"
        }
        shape => {
            let name = match shape {
                Marker::Square => "square",
                Marker::Triangle => "triangle",
                Marker::Diamond => "diamond",
                Marker::Star => "star",
                Marker::Picture(p) => {
                    said.approximated("its image markers, written as circles (a QGIS style written by RustGIS doesn't hold images yet)");
                    let ink = s.fill.a() > 0 || (s.stroke.a() > 0 && s.stroke_width > 0.0);
                    if !p.is_default() && !ink {
                        said.approximated("image markers of no colour of their own, written as circles that draw nothing");
                    }
                    "circle"
                }
                _ => "circle",
            };
            props.push(("name", name.into()));
            props.push(("scale_method", "diameter".into()));
            "SimpleMarker"
        }
    };
    SymbolLayer { class, pass: 0, props, inner: None, by: Vec::new(), turns: true, ramp: None }
}

/// A line's strokes, bottom first: its stacked strokes, or its symbol's line.
fn line_layers(levels: bool, s: &Symbol, strokes: &[LineStroke], said: &mut Said) -> Vec<SymbolLayer> {
    let own = [LineStroke { color: Some(s.stroke), width: Some(s.stroke_width), ..LineStroke::default() }];
    let strokes = if strokes.is_empty() { &own[..] } else { strokes };
    let mut out = Vec::new();
    for (i, st) in strokes.iter().enumerate() {
        let pass = if levels { st.level.unwrap_or_else(|| u8::try_from(i).unwrap_or(u8::MAX)) } else { 0 };
        if st.markers.is_none() && st.arrow.is_none() {
            if let Some(g) = st.fade().filter(|g| g.from != g.to) {
                if st.dash.is_none() && st.offset == 0.0 {
                    out.push(interpolated_line(st, g, s, pass, said));
                    continue;
                }
                said.approximated(
                    "its colour gradients along dashed or offset lines, written in the colour halfway along (QGIS's interpolated line has neither)",
                );
            }
            out.push(SymbolLayer {
                class: "SimpleLine",
                pass,
                props: simple_line(st, s),
                inner: None,
                by: Vec::new(),
                turns: true,
                ramp: None,
            });
            continue;
        }
        undrawn_gradient(st, said);
        // A stroke of an arrow and markers draws both, the arrow under them: two layers at its
        // level, read back as two strokes.
        if let Some(a) = st.arrow {
            out.push(arrow_line(st, a, s, pass));
        }
        if let Some(m) = st.markers {
            out.push(marks_along(st, m, s, pass, said));
        }
    }
    out
}

/// A stroke that fades along its line (`g`) as QGIS's interpolated line: a value from 0 at its first
/// vertex to 1 at its last, coloured by a ramp between the two colours.
fn interpolated_line(st: &LineStroke, g: LineGradient, s: &Symbol, pass: u8, said: &mut Said) -> SymbolLayer {
    said.wrote_interpolated = true;
    if st.cap != LineCap::Round || st.join != LineJoin::Round {
        said.approximated("the caps and joins of its lines that fade, which QGIS's interpolated line has no setting for");
    }
    let (halfway, w) = st.resolve(s);
    let props = vec![
        ("coloring_method", "1".into()),
        // What QGIS shows with the ramp turned off: the stroke's own colour, where it keeps one.
        ("single_color", color(st.color.unwrap_or(halfway))),
        ("line_width", mm(w)),
        ("line_width_unit", "MM".into()),
        ("width_varying_is_variable_width", "0".into()),
    ];
    let by = [("lineStartColorValue", "0"), ("lineEndColorValue", "1")].map(|(k, v)| (k, Setting::Expression(v.into()))).into();
    SymbolLayer { class: "InterpolatedLine", pass, props, inner: None, by, turns: true, ramp: Some(g) }
}

/// QGIS's names for where marks go along a line, as Import QGIS Style reads them.
fn placements(at: Placements) -> String {
    let names = [
        (Placements::INTERVAL, "Interval"),
        (Placements::VERTICES, "Vertex"),
        (Placements::INNER_VERTICES, "InnerVertices"),
        (Placements::FIRST, "FirstVertex"),
        (Placements::LAST, "LastVertex"),
        (Placements::MIDDLE, "CentralPoint"),
        (Placements::SEGMENT_MIDDLES, "SegmentCenter"),
    ];
    names.iter().filter(|(p, _)| at.has(*p)).map(|(_, n)| *n).collect::<Vec<_>>().join("|")
}

/// A stroke's markers or hash marks along the line (`m`), in its colour and width (else the
/// symbol `s`'s line's): a marker line, or a hashed line, with one layer of the mark inside it.
fn marks_along(st: &LineStroke, m: LineMarkers, s: &Symbol, pass: u8, said: &mut Said) -> SymbolLayer {
    let (c, w) = st.resolve(s);
    let w = if w.is_finite() { w.max(0.0) } else { 0.0 };
    let mut props = vec![
        ("placements", placements(m.at)),
        ("interval", mm(m.interval)),
        ("interval_unit", "MM".into()),
        ("offset_along_line", mm(m.offset_along)),
        ("offset_along_line_unit", "MM".into()),
        ("offset", mm(st.offset)),
        ("offset_unit", "MM".into()),
        ("rotate", if m.rotate { "1" } else { "0" }.into()),
        ("average_angle_length", mm(m.average_angle)),
        ("average_angle_unit", "MM".into()),
        ("place_on_every_part", "true".into()),
    ];
    match m.mark {
        LineMark::Hash => {
            props.push(("hash_length", mm(m.size)));
            props.push(("hash_length_unit", "MM".into()));
            props.push(("hash_angle", num(f64::from(m.angle))));
            // (A hash mark is drawn with square-cut ends.)
            let line = LineStroke { color: Some(c), width: Some(w), cap: LineCap::Butt, ..LineStroke::default() };
            let mut line = simple_line(&line, s);
            // RustGIS draws no hash mark of no width (QGIS would draw a hairline).
            if w <= 0.0 {
                for (name, value) in &mut line {
                    if *name == "line_style" {
                        *value = "no".into();
                    }
                }
            }
            let inner = SymbolLayer { class: "SimpleLine", pass: 0, props: line, inner: None, by: Vec::new(), turns: true, ramp: None };
            SymbolLayer {
                class: "HashLine",
                pass,
                props,
                inner: Some(symbol_xml("line", &[inner], 8)),
                by: Vec::new(),
                turns: true,
                ramp: None,
            }
        }
        LineMark::Marker(shape) => {
            let outline = m.outline.filter(|o| o.a() > 0 && w > 0.0);
            // RustGIS draws a marker along a line no smaller than a point (one of no size too).
            let size = if m.size.is_finite() { m.size.max(0.0) } else { 0.0 };
            if size < MIN_MARKER_SIZE && (c.a() > 0 || outline.is_some()) {
                said.approximated(SMALLEST);
            }
            let mark = Symbol {
                fill: c,
                stroke: outline.unwrap_or(Rgba::TRANSPARENT),
                stroke_width: if outline.is_some() { w } else { 0.0 },
                size: size.max(MIN_MARKER_SIZE),
                marker: shape,
            };
            let mut inner = marker_layer(&mark, said);
            for (name, value) in &mut inner.props {
                if *name == "angle" {
                    *value = num(f64::from(m.angle));
                }
            }
            SymbolLayer {
                class: "MarkerLine",
                pass,
                props,
                inner: Some(symbol_xml("marker", &[inner], 8)),
                by: Vec::new(),
                turns: true,
                ramp: None,
            }
        }
    }
}

/// A stroke's arrow (`a`), filled in the stroke's colour (else the symbol `s`'s line's) and
/// outlined as wide as the stroke: an arrow line with its fill symbol inside it.
fn arrow_line(st: &LineStroke, a: LineArrow, s: &Symbol, pass: u8) -> SymbolLayer {
    let (c, w) = st.resolve(s);
    let w = if w.is_finite() { w.max(0.0) } else { 0.0 };
    let length = |v: f32| mm(v.max(0.0));
    let props = vec![
        ("arrow_start_width", length(a.start_width)),
        ("arrow_start_width_unit", "MM".into()),
        ("arrow_width", length(a.end_width)),
        ("arrow_width_unit", "MM".into()),
        ("head_length", length(a.head_length)),
        ("head_length_unit", "MM".into()),
        ("head_thickness", length(a.head_thickness)),
        ("head_thickness_unit", "MM".into()),
        (
            "head_type",
            match a.heads {
                ArrowHeads::End => "0",
                ArrowHeads::Start => "1",
                ArrowHeads::Both => "2",
            }
            .into(),
        ),
        (
            "arrow_type",
            match a.half {
                ArrowHalf::Whole => "0",
                ArrowHalf::Left => "1",
                ArrowHalf::Right => "2",
            }
            .into(),
        ),
        ("is_curved", if a.curved { "1" } else { "0" }.into()),
        ("is_repeated", if a.per_segment { "1" } else { "0" }.into()),
        ("offset", mm(st.offset)),
        ("offset_unit", "MM".into()),
    ];
    // RustGIS draws no outline of no width (QGIS would draw a hairline).
    let outline = a.outline.filter(|o| o.a() > 0 && w > 0.0);
    let fill = vec![
        ("color", color(c)),
        ("style", if c.a() == 0 { "no" } else { "solid" }.into()),
        ("outline_color", color(outline.unwrap_or(Rgba::TRANSPARENT))),
        ("outline_style", if outline.is_some() { "solid" } else { "no" }.into()),
        ("outline_width", mm(if outline.is_some() { w } else { 0.0 })),
        ("outline_width_unit", "MM".into()),
        ("joinstyle", "miter".into()),
    ];
    let inner = SymbolLayer { class: "SimpleFill", pass: 0, props: fill, inner: None, by: Vec::new(), turns: true, ramp: None };
    SymbolLayer { class: "ArrowLine", pass, props, inner: Some(symbol_xml("fill", &[inner], 8)), by: Vec::new(), turns: true, ramp: None }
}

/// A simple line's settings for the stroke `st` of a symbol `s` (whose colour and width it takes
/// where it has none of its own).
fn simple_line(st: &LineStroke, s: &Symbol) -> Vec<(&'static str, String)> {
    let (c, w) = st.resolve(s);
    let mut props = vec![
        ("line_color", color(c)),
        ("line_width", mm(w)),
        ("line_width_unit", "MM".into()),
        ("line_style", "solid".into()),
        ("offset", mm(st.offset)),
        ("offset_unit", "MM".into()),
        (
            "capstyle",
            match st.cap {
                LineCap::Butt => "flat",
                LineCap::Square => "square",
                LineCap::Round => "round",
            }
            .into(),
        ),
        (
            "joinstyle",
            match st.join {
                LineJoin::Miter => "miter",
                LineJoin::Bevel => "bevel",
                LineJoin::Round => "round",
            }
            .into(),
        ),
    ];
    match st.dash {
        Some(d) => {
            props.push(("use_custom_dash", "1".into()));
            props.push(("customdash", d.even_steps().iter().map(|v| mm(*v)).collect::<Vec<_>>().join(";")));
            props.push(("customdash_unit", "MM".into()));
        }
        None => props.push(("use_custom_dash", "0".into())),
    }
    props
}

/// A polygon's fills, bottom first, and its outline over them.
fn fill_layers(layer: &Layer, s: &Symbol, fills: &[FillLayer], said: &mut Said) -> Vec<SymbolLayer> {
    let levels = layer.stroke_levels;
    // (No Fill is in the fills themselves: the symbols' made transparent, or one transparent fill
    // over them; a class given fills of its own since draws them. Written as they are.)
    let outlined = s.stroke.a() > 0 && s.stroke_width > 0.0;
    let outline = |props: &mut Vec<(&'static str, String)>| {
        props.push(("outline_color", color(s.stroke)));
        props.push(("outline_style", if outlined { "solid" } else { "no" }.into()));
        props.push(("outline_width", mm(s.stroke_width)));
        props.push(("outline_width_unit", "MM".into()));
        props.push(("joinstyle", "bevel".into()));
    };
    // One colour: the symbol's fill and outline in one layer.
    if fills.is_empty() {
        let mut props = vec![("color", color(s.fill)), ("style", if s.fill.a() == 0 { "no" } else { "solid" }.into())];
        outline(&mut props);
        let pass = if levels { layer.fill_outline_level.unwrap_or(0) } else { 0 };
        return vec![SymbolLayer { class: "SimpleFill", pass, props, inner: None, by: Vec::new(), turns: true, ramp: None }];
    }
    let mut out = Vec::new();
    let mut top = 0;
    for (i, f) in fills.iter().enumerate() {
        let pass = if levels { f.level_at(i) } else { 0 };
        top = top.max(pass);
        let c = f.color.unwrap_or(s.fill);
        let plain = |c: Rgba| vec![("color", color(c)), ("style", "solid".to_string()), ("outline_style", "no".to_string())];
        let (class, props, inner) = match f.pattern {
            FillPattern::Solid => ("SimpleFill", plain(c), None),
            FillPattern::Hatch { angle, spacing, width, offset } => {
                let line = SymbolLayer {
                    class: "SimpleLine",
                    pass: 0,
                    props: simple_line(&LineStroke { color: Some(c), width: Some(width), cap: LineCap::Butt, ..LineStroke::default() }, s),
                    inner: None,
                    by: Vec::new(),
                    turns: true,
                    ramp: None,
                };
                let props = vec![
                    ("angle", num(f64::from(angle))),
                    ("distance", mm(spacing)),
                    ("distance_unit", "MM".into()),
                    ("offset", mm(offset)),
                    ("offset_unit", "MM".into()),
                    ("color", color(c)),
                ];
                ("LinePatternFill", props, Some(symbol_xml("line", &[line], 8)))
            }
            FillPattern::Dots { marker, size, outline, outline_width, spacing, displacement, offset } => {
                // RustGIS draws a dot no smaller than a point (one of no size not at all).
                if size > 0.0 && size < MIN_MARKER_SIZE && (c.a() > 0 || outline.is_some_and(|o| o.a() > 0 && outline_width > 0.0)) {
                    said.approximated(SMALLEST);
                }
                let size = if size > 0.0 { size.max(MIN_MARKER_SIZE) } else { size };
                let dot = Symbol { fill: c, stroke: outline.unwrap_or(Rgba::TRANSPARENT), stroke_width: outline_width, size, marker };
                let props = vec![
                    ("distance_x", mm(spacing[0])),
                    ("distance_y", mm(spacing[1])),
                    ("distance_x_unit", "MM".into()),
                    ("distance_y_unit", "MM".into()),
                    ("displacement_x", mm(displacement[0])),
                    ("displacement_y", mm(displacement[1])),
                    ("displacement_x_unit", "MM".into()),
                    ("displacement_y_unit", "MM".into()),
                    ("offset_x", mm(offset[0])),
                    ("offset_y", mm(offset[1])),
                    ("offset_x_unit", "MM".into()),
                    ("offset_y_unit", "MM".into()),
                ];
                ("PointPatternFill", props, Some(symbol_xml("marker", &[marker_layer(&dot, said)], 8)))
            }
            FillPattern::Gradient { shape, color2, stops, discrete, from, to, spread, angle, in_view } => {
                let mut props = ramp(c, color2, &stops, discrete);
                let point = |props: &mut Vec<(&'static str, String)>, k: &'static str, centroid: &'static str, p: GradientPoint| match p {
                    GradientPoint::At([x, y]) => {
                        props.push((k, format!("{},{}", num(f64::from(x)), num(f64::from(y)))));
                        props.push((centroid, "0".into()));
                    }
                    GradientPoint::Centroid(_) => {
                        props.push((k, "0.5,0.5".into()));
                        props.push((centroid, "1".into()));
                    }
                };
                props.push((
                    "type",
                    match shape {
                        GradientShape::Linear => "0",
                        GradientShape::Radial => "1",
                        GradientShape::Conical => "2",
                    }
                    .into(),
                ));
                props.push((
                    "spread",
                    match spread {
                        Spread::Pad => "0",
                        Spread::Reflect => "1",
                        Spread::Repeat => "2",
                    }
                    .into(),
                ));
                point(&mut props, "reference_point1", "reference_point1_iscentroid", from);
                point(&mut props, "reference_point2", "reference_point2_iscentroid", to);
                props.push(("angle", num(f64::from(angle))));
                props.push(("coordinate_mode", if in_view { "1" } else { "0" }.into()));
                props.push(("offset", "0,0".into()));
                ("GradientFill", props, None)
            }
            FillPattern::Shapeburst { color2, stops, discrete, distance, blur, ignore_rings } => {
                let mut props = ramp(c, color2, &stops, discrete);
                props.push(("use_whole_shape", if distance.is_none() { "1" } else { "0" }.into()));
                // (Over the whole shape, QGIS's default depth: 5 mm.)
                props.push(("max_distance", distance.map_or_else(|| "5".into(), mm)));
                props.push(("distance_unit", "MM".into()));
                props.push(("blur_radius", blur.to_string()));
                props.push(("ignore_rings", if ignore_rings { "1" } else { "0" }.into()));
                props.push(("offset", "0,0".into()));
                ("ShapeburstFill", props, None)
            }
        };
        out.push(SymbolLayer { class, pass, props, inner, by: Vec::new(), turns: true, ramp: None });
    }
    // The outline over the fills: at its own level where the layer gives one, else with the top fill.
    let mut props = vec![("color", color(Rgba::TRANSPARENT)), ("style", "no".to_string())];
    outline(&mut props);
    let pass = if levels { layer.fill_outline_level.unwrap_or(top) } else { 0 };
    out.push(SymbolLayer { class: "SimpleFill", pass, props, inner: None, by: Vec::new(), turns: true, ramp: None });
    out
}

/// A gradient's or shapeburst's colours, `first` to `last`: two colours, or (with stops between, or
/// each colour held to the next) a gradient colour ramp, whose settings QGIS keeps among the fill's.
fn ramp(first: Rgba, last: Rgba, stops: &Stops, discrete: bool) -> Vec<(&'static str, String)> {
    let mut props = vec![("color", color(first)), ("gradient_color2", color(last))];
    if stops.is_empty() && !discrete {
        props.push(("color_type", "0".into()));
        return props;
    }
    let stops = stops.as_slice().iter().map(|st| format!("{};{}", num(f64::from(st.at)), color(st.color))).collect::<Vec<_>>().join(":");
    props.extend([
        ("color_type", "1".to_string()),
        ("rampType", "gradient".to_string()),
        ("color1", color(first)),
        ("color2", color(last)),
        ("discrete", if discrete { "1" } else { "0" }.to_string()),
        ("spec", "rgb".to_string()),
        ("stops", stops),
    ]);
    props
}

/// QGIS's number for a blending mode, as its style files hold it (and Import QGIS Style reads it);
/// `None` for one QGIS doesn't have.
fn blend_mode(b: Blend) -> Option<u8> {
    Some(match b {
        Blend::Normal => 0,
        Blend::Lighten => 1,
        Blend::Screen => 2,
        Blend::Add => 4,
        Blend::Darken => 5,
        Blend::Multiply => 6,
        Blend::Overlay => 8,
        Blend::SoftLight => 9,
        Blend::HardLight => 10,
        Blend::Difference => 11,
        Blend::Color | Blend::Luminosity => return None,
    })
}

/// QGIS's `layerGeometryType`: 0 points, 1 lines, 2 polygons.
fn geometry_code(g: GeometryType) -> u8 {
    match g {
        GeometryType::Point => 0,
        GeometryType::Polyline => 1,
        _ => 2,
    }
}

/// A colour as QGIS writes one: `r,g,b,a`.
fn color(c: Rgba) -> String {
    format!("{},{},{},{}", c.r(), c.g(), c.b(), c.a())
}

/// A length in RustGIS points (1/96 inch) as millimetres.
fn mm(points: f32) -> String {
    num(f64::from(points) * MM_PER_POINT)
}

/// A number as Rust writes it shortest, so it reads back as the same `f64`.
fn num(v: f64) -> String {
    if v.is_finite() { format!("{v}") } else { "0".into() }
}

/// A range's bound: an open end as the largest number.
fn bound(v: f64) -> String {
    if v.abs() == f64::MAX { format!("{v:e}") } else { num(v) }
}

/// Text in an XML attribute.
fn esc(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&apos;"),
            '\n' => out.push_str("&#10;"),
            '\r' => out.push_str("&#13;"),
            '\t' => out.push_str("&#9;"),
            // Characters XML 1.0 can't hold at all.
            c if !xml_char(c) => {}
            c => out.push(c),
        }
    }
    out
}
