//! QGIS symbols (`<symbol type="fill|line|marker">`) as a RustGIS [`Symbol`], and a line's
//! symbol layers as stacked [`LineStroke`]s. A symbol layer RustGIS has no match for is drawn
//! as near as it can (a pattern fill as a tint of its colour, a marker whose image can't be used as
//! a circle in its colour) or left out, and noted.

use roxmltree::Node;

use super::{NoteKind, ReadImage, Report, SvgColours, color, data_defined_on, has_effect, points, prop, props, signed_points};
use crate::Rgba;
use crate::fills::{FillLayer, FillPattern, GradientPoint, GradientShape, Spread, Stop, Stops};
use crate::symbol_by::{MAX_SIZE, SizeBy, SizeScaling, SymbolBy};
use crate::symbology::{
    ArrowHalf, ArrowHeads, Dash, Glyph, LineArrow, LineCap, LineGradient, LineJoin, LineMark, LineMarkers, LineStroke, MAX_ARROW_SIZE,
    MAX_DASH_STEPS, MAX_MARKER_INTERVAL, MAX_PICTURES, MAX_PICTURES_BYTES, MAX_STROKE_OFFSET, MAX_STROKE_WIDTH, MAX_STROKES, Marker,
    MarkerRotation, Picture, Placements, Symbol,
};
use rustgis_data::loss::LossCode;

mod interpolated;

/// A symbol layer's settings by name.
type Props = Vec<(String, String)>;

/// The setting that stands for QGIS 1's symbol-wide unit (`<symbol outputUnit>`), for sizes a
/// layer gives no unit of its own. No symbol layer setting is named so.
const SYMBOL_UNIT: &str = "(symbol unit)";

/// A QGIS symbol in RustGIS's terms: the symbol, and a line's strokes bottom first (each simple
/// line of it; empty for fills and markers, and for a line with none).
#[derive(Clone, Debug, PartialEq)]
pub(super) struct Converted {
    pub symbol: Symbol,
    pub strokes: Vec<LineStroke>,
    /// A marker symbol turned by a field (its data-defined angle).
    pub rotation: Option<MarkerRotation>,
    /// Its data-defined size, colours, outline width and angle, as expressions.
    pub by: SymbolBy,
    /// Its size (a line's width) in `by` as the range of a field's values it stands for, where
    /// RustGIS sizes by one alike ([`size_range`]): the renderer takes it in the expression's place.
    pub sized: Option<SizeBy>,
    /// A fill symbol's stacked fills, bottom first: empty when its one fill is a colour (the
    /// symbol's own), as before patterns were read.
    pub fills: Vec<FillLayer>,
    /// A fill symbol's outline, drawn in levels; `None` for a symbol with no outline, or not a
    /// fill's.
    pub outline_level: Option<Outline>,
    /// The shadows and glows its layers' draw effects give, each layer's that has any.
    pub effects: Vec<super::effects::Effects>,
    /// Whether the renderer draws in symbol levels, so a lone stroke's level above 0 matters.
    pub levels: bool,
}

/// A fill symbol's outline in levels: the pass it is drawn at, and its top fill's (level 0 with no
/// stacked fills). At its top fill's pass it is drawn with that fill, over it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outline {
    pub pass: u8,
    pub top: u8,
}

impl Converted {
    /// Whether the strokes say more than the symbol's single line does: more than one, or one
    /// shifted sideways, dashed, of markers, an arrow, a gradient, or at a symbol level above 0
    /// when symbol levels are on.
    pub fn stacked(&self) -> bool {
        self.strokes.len() > 1
            || self.strokes.iter().any(|s| {
                s.offset != 0.0
                    || s.dash.is_some()
                    || s.markers.is_some()
                    || s.arrow.is_some()
                    || s.gradient.is_some()
                    || (self.levels && s.level.unwrap_or(0) > 0)
            })
    }
}

/// Nothing drawn: QGIS's hidden categories and empty symbols.
pub(super) fn hidden() -> Symbol {
    let none = Rgba::new(0, 0, 0, 0);
    Symbol { fill: none, stroke: none, stroke_width: 0.0, size: 0.0, marker: Marker::Circle }
}

/// Whether a symbol or symbol-layer node has an active angle property from a field.
fn node_turns_by_field(node: Node) -> bool {
    active_properties(node).into_iter().any(|(name, p)| name == "angle" && field_angle(p).is_some())
}

/// Whether a symbol or symbol-layer node turns: by a field angle, or by an active angle expression
/// when the symbol kept an angle expression (`has_angle_expr`).
fn node_turns_angle(node: Node, has_angle_expr: bool) -> bool {
    active_properties(node).into_iter().any(|(name, p)| name == "angle" && (field_angle(p).is_some() || has_angle_expr))
}

/// Whether the marker symbol `sym` turns by a field (its data-defined angle, or a layer's).
pub(super) fn turns_by_field(sym: Node) -> bool {
    sym.attribute("type") == Some("marker")
        && std::iter::once(sym)
            // The layers `read` keeps: a marker's bottom MAX_STROKES enabled ones.
            .chain(sym.children().filter(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0")).take(MAX_STROKES))
            .any(node_turns_by_field)
}

/// [`read`] for a symbol that isn't a layer's (an annotation's, a layout item's): the shadows and
/// glows of its layers' draw effects, which RustGIS draws only for a layer, are noted.
pub(super) fn read_alone(sym: Node, layer: &str, report: &mut Report) -> Converted {
    let c = convert(sym, None, false, false, false, layer, report);
    if !c.effects.is_empty() {
        super::effects::dropped(report, layer, "drop shadows and outer glows of annotations' and layout items' symbols");
    }
    c
}

/// The note for the shadows and glows of a pattern fill's own symbol.
const INNER_EFFECTS: &str = "drop shadows and outer glows of a pattern fill's lines or markers";

/// The draw effects of symbol layers `layers` that aren't drawn: only the effects RustGIS has
/// none of are said, not how the shadows and glows would be drawn.
pub(super) fn left_out<'a>(
    layers: impl Iterator<Item = Node<'a, 'a>>,
    reference: Option<f64>,
    layer: &str,
    report: &mut Report,
) -> Vec<super::effects::Effects> {
    let mut how = Report::default();
    let effects = layers.filter_map(|l| super::effects::read(l, reference, layer, &mut how)).collect();
    for n in how.notes.iter().filter(|n| n.kind == NoteKind::Skipped) {
        for _ in 0..n.count.max(1) {
            match n.loss {
                Some(code) => report.lost(layer, n.kind, code, n.text.clone()),
                None => report.skipped(layer, n.text.clone()),
            }
        }
    }
    effects
}

/// The note of an arrow line's data-defined settings, or of its fill symbol's, RustGIS doesn't take.
const ARROW_SETTINGS: &str = "data-defined settings of arrow lines (colours, widths, heads, offsets, kinds)";

/// Whether `node` is an arrow line or inside one (its fill symbol and that symbol's layers).
fn in_arrow(node: Node) -> bool {
    node.ancestors().any(|a| a.has_tag_name("layer") && a.attribute("class") == Some("ArrowLine"))
}

/// A file's value as a note quotes it: its first 16 characters, so a long one neither fills the
/// note nor keeps a note of its own for each.
fn echoed(value: &str) -> String {
    let mut shown: String = value.chars().take(16).collect();
    if value.chars().nth(16).is_some() {
        shown.push('…');
    }
    shown
}

/// The most elements a symbol may be nested in, in its file, to be read: a symbol of a project or
/// layout sits about 10 deep, and each pattern fill or arrow line around it adds 2.
pub(super) const MAX_SYMBOL_DEPTH: usize = 64;

/// [`read`] for the symbol inside a pattern fill (its hatch lines, its markers): the shadows and
/// glows of its layers' draw effects, which RustGIS draws only under a whole layer, are noted.
fn read_inner(sym: Node, reference: Option<f64>, layer: &str, report: &mut Report) -> Converted {
    let c = convert(sym, reference, false, false, false, layer, report);
    if !c.effects.is_empty() {
        super::effects::dropped(report, layer, INNER_EFFECTS);
    }
    c
}

/// The symbol `sym` (a `<symbol>` element), its sizes at the reference scale `reference` where
/// they are in map units. `turned`: the layer's markers turn by a field, so a marker symbol that
/// doesn't is drawn as a mark that keeps still. `levels`: the renderer draws in symbol levels, so
/// a marker layer's pass is its mark's level (QGIS ignores passes otherwise).
pub(super) fn read(sym: Node, reference: Option<f64>, turned: bool, levels: bool, layer: &str, report: &mut Report) -> Converted {
    convert(sym, reference, turned, levels, true, layer, report)
}

/// [`read`], its draw effects' shadows and glows drawn (`drawn`) or left out: then how they would
/// be drawn isn't said, only the effects RustGIS has none of.
fn convert(sym: Node, reference: Option<f64>, turned: bool, levels: bool, drawn: bool, layer: &str, report: &mut Report) -> Converted {
    // Symbols inside symbols (pattern fills' and arrow lines' own) are read only so deep, well
    // within a thread's stack (a document nests at most 256 elements). Said, and drawn as none.
    if sym.ancestors().filter(|n| n.is_element()).count() > MAX_SYMBOL_DEPTH {
        report.lost(
            layer,
            NoteKind::Skipped,
            LossCode::DroppedSymbolLayers,
            format!("symbols nested deeper than {MAX_SYMBOL_DEPTH} elements in their file"),
        );
        return Converted {
            symbol: hidden(),
            strokes: Vec::new(),
            rotation: None,
            by: SymbolBy::default(),
            sized: None,
            fills: Vec::new(),
            outline_level: None,
            effects: Vec::new(),
            levels: false,
        };
    }
    // Noted once for the symbol, whichever of its opacities (its own, an image layer's, a marker
    // line's) is see-through.
    let seen = report.noted(layer, NoteKind::Approximated, SEE_THROUGH_IMAGES);
    let alpha = sym.attribute("alpha").and_then(|a| a.trim().parse::<f32>().ok()).filter(|a| a.is_finite()).unwrap_or(1.0).clamp(0.0, 1.0);
    let fade = |c: Rgba| c.with_alpha((f32::from(c.a()) * alpha).round() as u8);
    let unit = sym.attribute("outputUnit");
    // A marker symbol's angle from a field turns the layer's markers; its size, colours, outline
    // width and other angles become expressions; other data-defined settings are noted.
    let is_marker = !matches!(sym.attribute("type"), Some("fill") | Some("line"));
    let enabled = || sym.children().filter(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0"));
    // A marker keeps its bottom MAX_STROKES layers (a layer it can't draw takes its place among
    // them): the rest set nothing, neither its look nor its data-defined settings. A line or fill
    // symbol reads its bottom 64, then keeps as many strokes or fills as a layer holds.
    let keep = if is_marker { MAX_STROKES } else { 64 };
    let total = enabled().count();
    if total > keep {
        report.lost(
            layer,
            NoteKind::Skipped,
            rustgis_data::loss::LossCode::DroppedSymbolLayers,
            format!(
                "{} symbol layers past the first {keep} ({} left out)",
                if is_marker {
                    "marker"
                } else if sym.attribute("type") == Some("line") {
                    "line"
                } else {
                    "fill"
                },
                total - keep
            ),
        );
    }
    let layers: Vec<(Node, Props)> = enabled().take(keep).map(|l| (l, settings(l, unit))).collect();
    let mut rotation = None;
    let mut by = SymbolBy::default();
    // Its size or width by a field's range of values, and the size of a feature of no value.
    let mut sized: Option<(SizeBy, f64)> = None;
    // The size (in points) of the layer whose size expression was taken.
    let mut sized_layer: Option<f32> = None;
    // How that layer is sized against its own size, which the other layers' are held to.
    let mut taken: Option<Sizing> = None;
    // How many of its layers are sized by expression the same way as the one taken is.
    let mut sized_layers = 0;
    // A marker of several layers draws as marks scaled with its size: the top layer's is read first.
    let marks = is_marker && layers.len() > 1;
    // Its largest layer's size (points), which the marks scale by; and whether the size taken is that
    // one's (QGIS writes the other layers' as their share of it).
    let own_size = |p: &[(String, String)]| size(p, "size", reference, layer, &mut Report::default()).unwrap_or(2.0 * 96.0 / 25.4);
    let largest = if is_marker { layers.iter().map(|(_, p)| own_size(p)).fold(0.0, f32::max) } else { 0.0 };
    // A layer shifted but not by its size, though it is sized by expression.
    let mut shifted_apart = false;
    let order: Vec<&(Node, Props)> = if marks { layers.iter().rev().collect() } else { layers.iter().collect() };
    for (node, p) in std::iter::once((sym, None)).chain(order.into_iter().map(|(l, p)| (*l, Some(p.as_slice())))) {
        let active = active_properties(node);
        // A layout `active_properties` doesn't read (QGIS 2's `dd_properties`) is still noted.
        if active.is_empty() && data_defined_on(node) {
            if in_arrow(node) {
                report.lost(layer, NoteKind::Skipped, LossCode::DroppedArrowLine, ARROW_SETTINGS);
            } else {
                report.skipped(layer, "data-defined symbol settings (from fields or expressions)");
            }
        }
        let sizes = active.iter().find(|(name, _)| *name == "size").map(|(_, property)| *property).filter(|_| is_marker);
        let shifts = active.iter().find(|(name, _)| *name == "offset").map(|(_, property)| *property);
        let with_size = p.is_some_and(|p| {
            sizes.zip(shifts).is_some_and(|(sizes, shifts)| scales_with_size(shifts, sizes, p, largest, reference, layer))
        });
        if let Some(p) = p.filter(|_| sizes.is_some() && !with_size) {
            shifted_apart |= offset_pair(p, layer, &mut Report::default()) != (0.0, 0.0);
        }
        for (name, property) in active {
            // A mark's offset scaled with its size, as RustGIS scales it. An interpolated line's ends
            // are read with the line.
            if (name == "offset" && with_size) || interpolated::is_end(node, name) {
                continue;
            }
            // The share of the symbol's size this layer's is.
            let part = p.filter(|_| is_marker && name == "size" && largest > 0.0).map(|p| f64::from(own_size(p) / largest));
            match field_angle(property).filter(|_| is_marker && name == "angle") {
                Some(r) if rotation.as_ref().is_none_or(|had| *had == r) => rotation = Some(r),
                Some(_) => report.approximated(layer, "marker layers turned by different fields, all turned by the first"),
                // A lower layer's size: the marks scale with the top one's. One that QGIS sizes
                // otherwise (or when a symbol-level size took `by.size`, leaving `taken` empty)
                // isn't counted, which is said below.
                None if marks && name == "size" && by.size.is_some() => {
                    let own = p.and_then(|p| Sizing::of(property, p, own_size(p), largest, reference, layer));
                    if own.zip(taken.as_ref()).is_some_and(|(own, taken)| own.alike(taken)) {
                        sized_layers += 1;
                        if curved(property) {
                            report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, CURVED);
                        }
                    }
                }
                None if by_expression(sym.attribute("type"), name, property, p, part, reference, &mut by, &mut sized, layer, report) => {
                    // (A size on the symbol itself scales the whole symbol: nothing to turn.)
                    if name == "size" && p.is_some() {
                        sized_layers += 1;
                        taken = p.and_then(|p| Sizing::of(property, p, own_size(p), largest, reference, layer));
                        let whole = part.is_some_and(|part| expression(property).is_some_and(|e| whole_size(e, part).is_some()));
                        sized_layer = p.map(|p| if whole { largest } else { own_size(p) });
                    }
                    if !(marks && name == "size") && layers.len() > 1 {
                        report.approximated(layer, "data-defined settings of one symbol layer, applied to the whole symbol");
                    }
                }
                // An arrow line's own (its widths, heads, offset, kinds) or its fill symbol's: with
                // the arrow's code.
                None if in_arrow(node) => report.lost(layer, NoteKind::Skipped, LossCode::DroppedArrowLine, ARROW_SETTINGS),
                None => report.skipped(layer, "data-defined symbol settings (from fields or expressions)"),
            }
        }
    }
    // Each layer sized by expression scales as QGIS scales them together; a layer of a fixed size, or
    // sized otherwise, scales with the rest.
    if marks && by.size.is_some() && sized_layers < layers.len() {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            "the layers of a marker sized by expression, all scaled with its size",
        );
    }
    let effects: Vec<_> = if drawn {
        layers.iter().filter_map(|(l, _)| super::effects::read(*l, reference, layer, report)).collect()
    } else {
        left_out(layers.iter().map(|(l, _)| *l), reference, layer, report)
    };
    let sym_turns = is_marker && node_turns_angle(sym, by.angle.is_some());
    let mut out = match sym.attribute("type") {
        Some("fill") => fill(&layers, reference, levels, layer, report),
        Some("line") => line(&layers, reference, levels, layer, report),
        _ => marker(&layers, reference, turned, sym_turns, by.angle.is_some(), levels, layer, report),
    };
    out.rotation = rotation;
    out.effects = effects;
    if sym.attribute("type") == Some("fill") {
        // A fill kept alone for its symbol level, whose colour an expression sets: it takes the
        // symbol's colour, as the plain fill it stands for does.
        if by.fill.is_some()
            && let [only] = out.fills.as_mut_slice()
            && only.pattern == FillPattern::Solid
            && only.color == Some(out.symbol.fill)
        {
            only.color = None;
        }
        // An outline keeps its level where it shows, or where an expression may show it.
        let s = &out.symbol;
        if !((s.stroke.a() > 0 || by.stroke.is_some()) && (s.stroke_width > 0.0 || by.stroke_width.is_some())) {
            out.outline_level = None;
        }
    }
    let data_colours = by.fill.is_some() || by.stroke.is_some() || by.stroke_width.is_some();
    // A lone marker a mark only to keep its symbol level, whose colours an expression sets: the
    // symbol itself at level 0 (said), which takes them as a plain marker does.
    if is_marker
        && data_colours
        && let [only] = out.strokes.as_slice()
        && only.level.unwrap_or(0) > 0
        && only.offset == 0.0
        && only.markers.is_some_and(|k| k.offset_along == 0.0 && k.angle == 0.0 && k.rotate && k.mark != LineMark::Hash)
    {
        report.lost(
            layer,
            NoteKind::Approximated,
            rustgis_data::loss::LossCode::ApproximatedLevels,
            "a marker's symbol level above 0, where an expression sets its colours: drawn as the plain marker, at level 0",
        );
        out.strokes.clear();
    }
    let drawn_as_marks = is_marker && !out.strokes.is_empty();
    if drawn_as_marks && by.size.is_some() && shifted_apart {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            "the offsets of a marker's layers sized by expression, scaled with its size",
        );
    }
    if drawn_as_marks
        && by.size.is_some()
        && layers.iter().any(|(l, p)| {
            l.attribute("class") == Some("SimpleMarker")
                && prop(p, "name") == Some("line")
                && prop(p, "outline_style") != Some("no")
                && prop(p, "cap_style") != Some("flat")
                && size(p, "outline_width", reference, layer, &mut Report::default()).unwrap_or(0.0) > 0.0
        })
    {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            "the square or round ends of a line marker sized by expression, scaled with its length",
        );
    }
    // Marks keep their own colours and outlines.
    if drawn_as_marks && (by.fill.is_some() || by.stroke.is_some() || by.stroke_width.is_some()) {
        report.skipped(layer, "data-defined colours and outline widths of a marker drawn as marks");
        (by.fill, by.stroke, by.stroke_width) = (None, None, None);
    }
    // A picture draws none of the symbol's colours, so one painted in its layer's whose colours or
    // outline width an expression sets stays a circle, which takes them.
    if (by.fill.is_some() || by.stroke.is_some() || by.stroke_width.is_some())
        && matches!(out.symbol.marker, Marker::Picture(_))
        && layers.iter().any(|(l, _)| painted(*l, report))
    {
        out.symbol.marker = Marker::Circle;
        report.approximated(
            layer,
            "SVG markers whose colours the style sets, with colours or outline widths from a field or an expression, drawn as circles",
        );
    }
    // A lone plain line kept only for its symbol level, whose colour or width an expression sets:
    // the plain line at level 0 (said), which takes the expression and field-range sizing.
    if sym.attribute("type") == Some("line")
        && (by.stroke.is_some() || by.stroke_width.is_some())
        && out.levels
        && let [only] = out.strokes.as_slice()
        && only.level.unwrap_or(0) > 0
        && only.offset == 0.0
        && only.dash.is_none()
        && only.markers.is_none()
        && only.arrow.is_none()
        && only.gradient.is_none()
    {
        report.lost(
            layer,
            NoteKind::Approximated,
            rustgis_data::loss::LossCode::ApproximatedLevels,
            "a line's symbol level above 0, where an expression sets its colour or width: drawn as the plain line, at level 0",
        );
        out.strokes.clear();
    }
    // A line of stacked strokes draws each with its own colour and width.
    if sym.attribute("type") == Some("line") && out.stacked() && (by.stroke.is_some() || by.stroke_width.is_some()) {
        // (A lone arrow is stacked too, and its colour and outline are its fill symbol's: with an
        // arrow among the strokes, the setting may be its own, so it is said with the arrow's code.)
        if out.strokes.iter().any(|s| s.arrow.is_some()) {
            report.lost(layer, NoteKind::Skipped, LossCode::DroppedArrowLine, "data-defined colours and widths of lines with arrow lines");
        } else {
            report.skipped(layer, "data-defined colours and widths of a line of several strokes");
        }
        (by.stroke, by.stroke_width) = (None, None);
    }
    // Marks scale with the symbol's size, its largest layer's: the expression, taken from one
    // layer, is turned into the size it gives that one, so every mark scales as that layer does.
    if let (true, Some(text), Some(own)) = (drawn_as_marks, by.size.as_ref(), sized_layer.map(|s| s.clamp(0.0, 200.0)))
        && own > 0.0
        && out.symbol.size > 0.0
        && (out.symbol.size / own - 1.0).abs() > 1e-6
    {
        let k = (f64::from(out.symbol.size / own)).clamp(1e-3, 1e3);
        let scaled = format!("({text}) * {}", (k * 1e6).round() / 1e6);
        if scaled.chars().count() <= rustgis_data::query::MAX_LEN {
            by.size = Some(scaled);
        } else {
            report.skipped(layer, "a data-defined marker size too long to read");
            by.size = None;
        }
    }
    // (An expression's colour is drawn as it is: the symbol's opacity doesn't fade it.)
    if alpha < 1.0 && (by.fill.is_some() || by.stroke.is_some()) {
        report.approximated(layer, "data-defined colours of a see-through symbol, drawn opaque");
    }
    // An image marker is drawn at the layer's opacity alone.
    let picture = |m: Marker| matches!(m, Marker::Picture(_));
    let faded = alpha < 1.0
        && (picture(out.symbol.marker)
            || out.strokes.iter().any(|s| s.markers.is_some_and(|m| matches!(m.mark, LineMark::Marker(k) if picture(k)))));
    let now = report.noted(layer, NoteKind::Approximated, SEE_THROUGH_IMAGES);
    if now > seen + 1 {
        for _ in seen + 1..now {
            report.forget(layer, NoteKind::Approximated, SEE_THROUGH_IMAGES);
        }
    } else if now == seen && faded {
        report.approximated(layer, SEE_THROUGH_IMAGES);
    }
    // Sized by a field's range as RustGIS sizes: a marker, each of its layers sized (by its largest
    // one's size), or a plain line, whose features of no value keep its own size.
    let own = if is_marker { out.symbol.size } else { out.symbol.stroke_width };
    let as_one = if drawn_as_marks {
        sized_layers == layers.len() && sized_layer.is_some_and(|s| (s - own).abs() < 1e-3)
    } else {
        layers.len() == 1 && !out.stacked()
    };
    out.sized = sized.filter(|(_, none)| as_one && (none - f64::from(own)).abs() < 1e-3).map(|(by, _)| by);
    out.by = by;
    out.symbol.fill = fade(out.symbol.fill);
    out.symbol.stroke = fade(out.symbol.stroke);
    for s in &mut out.strokes {
        s.color = s.color.map(fade);
        s.gradient = s.gradient.map(|g| LineGradient { from: fade(g.from), to: fade(g.to) });
        if let Some(m) = &mut s.markers {
            m.outline = m.outline.map(fade);
        }
        if let Some(a) = &mut s.arrow {
            a.outline = a.outline.map(fade);
        }
    }
    for f in &mut out.fills {
        f.color = f.color.map(fade);
        match &mut f.pattern {
            FillPattern::Dots { outline, .. } => *outline = outline.map(fade),
            FillPattern::Gradient { color2, stops, .. } | FillPattern::Shapeburst { color2, stops, .. } => {
                *color2 = fade(*color2);
                *stops = Stops::new(stops.as_slice().iter().map(|s| Stop { at: s.at, color: fade(s.color) }));
            }
            _ => {}
        }
    }
    out
}

/// A symbol layer's settings, with those QGIS 2 named otherwise also under today's names (where
/// the layer has only the old), and the symbol's own unit (QGIS 1) for sizes without one.
fn settings(l: Node, unit: Option<&str>) -> Props {
    let mut p = props(l);
    let renamed: &[(&str, &str)] = match l.attribute("class") {
        Some("SimpleLine") => {
            &[("color", "line_color"), ("width", "line_width"), ("width_unit", "line_width_unit"), ("penstyle", "line_style")]
        }
        Some("SimpleFill") => &[
            ("color_border", "outline_color"),
            ("width_border", "outline_width"),
            ("border_width_unit", "outline_width_unit"),
            ("style_border", "outline_style"),
        ],
        Some("SimpleMarker") => &[("color_border", "outline_color")],
        _ => &[],
    };
    for (old, new) in renamed {
        if prop(&p, new).is_none()
            && let Some(v) = prop(&p, old).map(str::to_string)
        {
            p.push((new.to_string(), v));
        }
    }
    if let Some(u) = unit {
        p.push((SYMBOL_UNIT.to_string(), u.to_string()));
    }
    p
}

/// A size setting `k` (with its `k_unit`) of a symbol layer, in points.
fn size(p: &[(String, String)], k: &str, reference: Option<f64>, layer: &str, report: &mut Report) -> Option<f32> {
    let v = prop(p, k)?.trim().parse::<f64>().ok().filter(|v| v.is_finite())?;
    let unit = prop(p, &format!("{k}_unit")).or(prop(p, SYMBOL_UNIT));
    Some(points(v, unit, reference, layer, report))
}

/// An offset setting `k` (with its `k_unit`) of a symbol layer, in points: negative to the left.
fn offset(p: &[(String, String)], k: &str, reference: Option<f64>, layer: &str, report: &mut Report) -> Option<f32> {
    let v = prop(p, k)?.trim().parse::<f64>().ok().filter(|v| v.is_finite())?;
    let unit = prop(p, &format!("{k}_unit")).or(prop(p, SYMBOL_UNIT));
    Some(signed_points(v, unit, reference, layer, report))
}

/// Whether a line style (`line_style`, `outline_style`) is dashed or dotted.
fn dashed(style: Option<&str>) -> bool {
    !matches!(style, None | Some("solid" | "no"))
}

/// A simple line's dash pattern in points: its own (`use_custom_dash`, in its unit), or Qt's for
/// a named pen style (in line widths, as Qt sizes them). `None` for a solid line, and for a
/// pattern RustGIS can't draw (noted).
fn dash(p: &[(String, String)], width: f32, reference: Option<f64>, layer: &str, report: &mut Report) -> Option<Dash> {
    let style = prop(p, "line_style").unwrap_or("solid");
    let steps: Vec<f32> = if prop(p, "use_custom_dash") == Some("1") {
        let unit = prop(p, "customdash_unit").or(prop(p, SYMBOL_UNIT));
        let parsed: Option<Vec<f64>> = prop(p, "customdash")
            .unwrap_or_default()
            .split(';')
            .filter(|s| !s.trim().is_empty())
            // (An odd pattern written twice over is read whole, below.)
            .take(2 * MAX_DASH_STEPS + 2)
            .map(|s| s.trim().parse::<f64>().ok().filter(|v| v.is_finite()))
            .collect();
        let mut v = parsed.unwrap_or_default();
        // An odd pattern ending in a step of no length: that step adds nothing.
        if v.len() % 2 == 1 && v.last() == Some(&0.0) {
            v.pop();
        }
        // An odd pattern written twice over (as RustGIS writes one, and draws it): drawn the
        // same as the pattern once, which RustGIS doubles itself.
        let half = v.len() / 2;
        if v.len().is_multiple_of(2) && !half.is_multiple_of(2) && v.get(..half) == v.get(half..) {
            v.truncate(half);
        }
        v.into_iter().map(|s| points(s, unit, reference, layer, report)).collect()
    } else {
        let qt: &[f32] = match style {
            "solid" | "no" => return None,
            "dash" => &[4.0, 2.0],
            "dot" => &[1.0, 2.0],
            "dash dot" => &[4.0, 2.0, 1.0, 2.0],
            "dash dot dot" => &[4.0, 2.0, 1.0, 2.0, 1.0, 2.0],
            _ => &[],
        };
        // Qt takes a line thinner than a pixel as a pixel wide for its pattern.
        qt.iter().map(|s| s * width.max(1.0)).collect()
    };
    let d = Dash::new(&steps);
    if d.is_none() {
        report.approximated(layer, "dashed lines whose pattern RustGIS can't draw, drawn solid");
    }
    if d.is_some() && prop(p, "dash_pattern_offset").and_then(|o| o.trim().parse::<f64>().ok()).is_some_and(|o| o != 0.0) {
        report.approximated(layer, "dash patterns' offsets along the line, left out");
    }
    d
}

/// A Qt brush's hatch lines (QGIS's simple fill styles), as (angle anticlockwise from east, points
/// across between lines): 1 px lines 8 px apart, the diagonals 8 px apart along a row (measured on
/// QGIS 4.2.3 at 96 dpi: `b_diagonal` rises to the right, `f_diagonal` falls).
fn brush_hatches(style: &str) -> Option<&'static [(f32, f32)]> {
    const DIAG: f32 = 8.0 * std::f32::consts::FRAC_1_SQRT_2;
    Some(match style {
        "horizontal" => &[(0.0, 8.0)],
        "vertical" => &[(90.0, 8.0)],
        "b_diagonal" => &[(45.0, DIAG)],
        "f_diagonal" => &[(135.0, DIAG)],
        "cross" => &[(0.0, 8.0), (90.0, 8.0)],
        "diagonal_x" => &[(45.0, DIAG), (135.0, DIAG)],
        _ => return None,
    })
}

fn fill(layers: &[(Node, Props)], reference: Option<f64>, levels: bool, layer: &str, report: &mut Report) -> Converted {
    let none = Rgba::new(0, 0, 0, 0);
    let (mut fill, mut stroke, mut width) = (None::<Rgba>, None::<Rgba>, 0.0f32);
    // Its fills, bottom first, as QGIS lists its layers; the symbol's fill stays the colour a
    // legend shows (a pattern's as a tint of it).
    let mut stack: Vec<FillLayer> = Vec::new();
    let num = |p: &Props, k: &str| prop(p, k).and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite());
    // The fill colour as the fills kept left it: fills past the first MAX_FILLS set none of it (a
    // layer that crosses the cap keeps its first fills but not its colour, unless no layer before
    // it set one). Outlines aren't fills, so every layer's outline still counts.
    let mut kept = fill;
    // Drawn in levels: the pass of the layer that drew its outline last, and of the last one that
    // shows (or an expression may show).
    let (mut outline_pass, mut shown_pass, mut shown) = (None, None, false);
    let shows = |l: Node, stroke: Option<Rgba>, width: f32| {
        let by = |name: &str| active_properties_in(l, "data_defined_properties").iter().any(|(n, _)| *n == name);
        (stroke.is_some_and(|c| c.a() > 0) || by("outlineColor")) && (width > 0.0 || by("outlineWidth"))
    };
    for (l, p) in layers {
        if stack.len() <= crate::fills::MAX_FILLS {
            kept = fill;
        }
        // Its level (QGIS's pass), in levels only: its fills take it.
        // (A layer with no pass is at 0, as QGIS reads it.)
        let pass = levels.then(|| pass_of(*l, true, layer, report).unwrap_or(0));
        let before = stack.len();
        match l.attribute("class").unwrap_or_default() {
            "SimpleFill" => {
                let c = prop(p, "color").and_then(color).unwrap_or(none);
                let style = prop(p, "style").unwrap_or("solid");
                fill = Some(match style {
                    "solid" => {
                        stack.push(FillLayer { level: None, color: Some(c), pattern: FillPattern::Solid });
                        c
                    }
                    "no" => fill.unwrap_or(none),
                    hatched => {
                        match brush_hatches(hatched) {
                            Some(lines) => {
                                for &(angle, spacing) in lines {
                                    stack.push(FillLayer { color: Some(c), ..FillLayer::hatch(angle, spacing, 1.0) });
                                }
                            }
                            // Qt's dense dot brushes.
                            None => {
                                report.approximated(layer, "fills of dense dots, drawn as a light tint of their colour");
                                stack.push(FillLayer { level: None, color: Some(tint(c)), pattern: FillPattern::Solid });
                            }
                        }
                        tint(c)
                    }
                });
                if prop(p, "outline_style") != Some("no") {
                    if dashed(prop(p, "outline_style")) {
                        report.approximated(layer, "dashed polygon outlines, drawn solid");
                    }
                    let (s, w) = (
                        prop(p, "outline_color").and_then(color).or(stroke),
                        size(p, "outline_width", reference, layer, report).unwrap_or(0.26 * 96.0 / 25.4),
                    );
                    // One that doesn't show draws nothing over one that does.
                    let on = shows(*l, s, w);
                    if on || !shown {
                        if on && shown {
                            outline_over(shown_pass, pass, (stroke, width), (s, w), layer, report);
                        }
                        (stroke, width, shown, outline_pass) = (s, w, on, pass);
                        if on {
                            shown_pass = pass;
                        }
                    }
                }
            }
            "SimpleLine" => {
                if prop(p, "line_style") != Some("no") {
                    if dashed(prop(p, "line_style")) || prop(p, "use_custom_dash") == Some("1") {
                        report.approximated(layer, "dashed polygon outlines, drawn solid");
                    }
                    let (s, w) = (
                        prop(p, "line_color").and_then(color).or(stroke),
                        size(p, "line_width", reference, layer, report).unwrap_or(width),
                    );
                    // One that doesn't show draws nothing over one that does.
                    let on = shows(*l, s, w);
                    if on || !shown {
                        if on && shown {
                            outline_over(shown_pass, pass, (stroke, width), (s, w), layer, report);
                        }
                        (stroke, width, shown, outline_pass) = (s, w, on, pass);
                        if on {
                            shown_pass = pass;
                        }
                    }
                }
            }
            class @ ("GradientFill" | "ShapeburstFill") => {
                let (first, pattern) = gradient(class == "ShapeburstFill", *l, p, reference, layer, report);
                stack.push(FillLayer { level: None, color: Some(first), pattern });
                fill = Some(first);
            }
            // Hatch lines: its line's colour and width, its angle and spacing.
            "LinePatternFill" => {
                let sub = l.children().find(|c| c.has_tag_name("symbol")).map(|s| read_inner(s, reference, layer, report));
                // QGIS 3 saves it as `angle`, QGIS 2 as `lineangle`.
                let angle = num(p, "angle").or(num(p, "lineangle")).unwrap_or(45.0);
                // QGIS's default: 5 mm apart.
                let spacing = size(p, "distance", reference, layer, report).unwrap_or(5.0 * 96.0 / 25.4);
                let shift = offset(p, "offset", reference, layer, report).unwrap_or(0.0);
                // A hatch for each of the line's strokes, bottom first (a cased line hatches with
                // its casing under its core); a line of one stroke is its symbol's line.
                let base = sub.as_ref().map(|s| s.symbol);
                let lines: Vec<(Option<Rgba>, Option<f32>)> = match sub.as_ref().map(|s| s.strokes.as_slice()) {
                    Some(strokes) if !strokes.is_empty() => {
                        if strokes.iter().any(|st| st.dash.is_some() || st.markers.is_some()) {
                            report.approximated(layer, "dashed and marker lines in line pattern fills, drawn solid");
                        }
                        if strokes.iter().any(|st| st.arrow.is_some()) {
                            report.lost(
                                layer,
                                NoteKind::Approximated,
                                LossCode::ApproximatedArrowLine,
                                format!(
                                    "arrow lines in line pattern fills, drawn as plain lines as wide as the arrow's body (at most {} points), without heads or outline",
                                    crate::fills::MAX_HATCH_WIDTH
                                ),
                            );
                        }
                        if strokes.iter().any(|st| st.fade().is_some()) {
                            report.lost(
                                layer,
                                NoteKind::Approximated,
                                LossCode::ApproximatedQgisImport,
                                "interpolated lines in line pattern fills, drawn in the colour halfway along them",
                            );
                        }
                        // An arrow's hatch: its body, filled in its colour (its stroke's width is its outline's).
                        strokes.iter().map(|st| (st.one_color(), st.arrow.map(|a| a.start_width.max(a.end_width)).or(st.width))).collect()
                    }
                    _ => vec![(None, None)],
                };
                for (c, w) in lines {
                    let c = c.or_else(|| base.map(|s| s.stroke)).or_else(|| prop(p, "color").and_then(color)).unwrap_or(Rgba::rgb(0, 0, 0));
                    let w = w.or_else(|| base.map(|s| s.stroke_width)).unwrap_or(0.26 * 96.0 / 25.4);
                    let pattern = FillPattern::Hatch { angle, spacing, width: w, offset: shift };
                    stack.push(FillLayer { level: None, color: Some(c), pattern }.clamped());
                    fill = Some(tint(c));
                }
            }
            // Markers on a grid: its marker, its spacing and shifted rows and columns.
            "PointPatternFill" => {
                let sub = l.children().find(|c| c.has_tag_name("symbol")).map(|s| read_inner(s, reference, layer, report));
                let m = sub.as_ref().map_or_else(
                    || Symbol {
                        fill: Rgba::rgb(0, 0, 0),
                        stroke: Rgba::new(0, 0, 0, 0),
                        stroke_width: 0.0,
                        size: 2.0 * 96.0 / 25.4,
                        marker: Marker::Circle,
                    },
                    |s| s.symbol,
                );
                // QGIS's default: 15 mm apart each way.
                let apart = |k: &str, report: &mut Report| size(p, k, reference, layer, report).unwrap_or(15.0 * 96.0 / 25.4);
                let shift = |k: &str, report: &mut Report| offset(p, k, reference, layer, report).unwrap_or(0.0);
                let spacing = [apart("distance_x", report), apart("distance_y", report)];
                let displacement = [shift("displacement_x", report), shift("displacement_y", report)];
                let moved = [shift("offset_x", report), shift("offset_y", report)];
                let outline = (m.stroke.a() > 0 && m.stroke_width > 0.0).then_some(m.stroke);
                stack.push(
                    FillLayer {
                        level: None,
                        color: Some(m.fill),
                        pattern: FillPattern::Dots {
                            marker: m.marker,
                            size: m.size,
                            outline,
                            outline_width: m.stroke_width,
                            spacing,
                            displacement,
                            offset: moved,
                        },
                    }
                    .clamped(),
                );
                fill = Some(tint(if m.fill.a() > 0 { m.fill } else { m.stroke }));
            }
            class @ ("SVGFill" | "RasterFill" | "RandomMarkerFill") => {
                // The pattern's own symbol's colour, as a tint over what's below (its other notes
                // don't apply: only its colour is taken; its shadows and glows are said).
                let inner = l.children().find(|c| c.has_tag_name("symbol"));
                let sub = inner.map(|s| read(s, reference, false, false, layer, &mut Report::default()));
                let on =
                    inner.into_iter().flat_map(|s| s.children().filter(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0")));
                if !left_out(on, reference, layer, report).is_empty() {
                    super::effects::dropped(report, layer, INNER_EFFECTS);
                }
                let c = sub.map(|s| if s.symbol.stroke.a() > 0 && s.symbol.fill.a() == 0 { s.symbol.stroke } else { s.symbol.fill });
                if let Some(c) = c.or_else(|| prop(p, "color").and_then(color)) {
                    fill = Some(tint(c));
                    stack.push(FillLayer { level: None, color: Some(tint(c)), pattern: FillPattern::Solid });
                }
                report.approximated(layer, format!("{} fills, drawn as a light tint of their colour", pattern_name(class)));
            }
            "CentroidFill" => report.skipped(layer, "markers at polygon centroids (centroid fills)"),
            other => report.skipped(layer, format!("{other} symbol layers")),
        }
        for f in stack.iter_mut().skip(before) {
            f.level = pass;
        }
    }
    // One colour and nothing over it is the symbol's fill alone, as before fills were stacked
    // (drawn at level 0: one at a level of its own stays a fill of the stack).
    if stack.len() <= 1 && stack.iter().all(|f| f.pattern == FillPattern::Solid && f.level.unwrap_or(0) == 0) {
        stack.clear();
    }
    if stack.len() > crate::fills::MAX_FILLS {
        report.lost(
            layer,
            NoteKind::Skipped,
            rustgis_data::loss::LossCode::DroppedSymbolLayers,
            format!("fills past the first {} ({} left out)", crate::fills::MAX_FILLS, stack.len() - crate::fills::MAX_FILLS),
        );
        stack.truncate(crate::fills::MAX_FILLS);
        fill = kept.or(fill);
    }
    let symbol =
        Symbol { fill: fill.unwrap_or(none), stroke: stroke.unwrap_or(none), stroke_width: width, size: 0.0, marker: Marker::Circle };
    // Its outline's level, beside its top fill's (level 0 with no stacked fills): the renderer
    // decides, over all its classes, whether outlines are drawn with their top fills.
    let top = stack.iter().enumerate().map(|(i, f)| f.level_at(i)).max().unwrap_or(0);
    // (Whether it shows, an expression's colour or width included, `read` decides.)
    let outline_level = levels.then(|| Outline { pass: outline_pass.unwrap_or(top), top });
    Converted {
        symbol,
        strokes: Vec::new(),
        rotation: None,
        by: SymbolBy::default(),
        sized: None,
        fills: stack,
        outline_level,
        effects: Vec::new(),
        levels: false,
    }
}

/// A shown polygon outline (at `pass` in levels, its colour and width `now`) over one shown
/// before it (`had`): RustGIS draws one outline, the last, so a different one under it is said.
fn outline_over(
    had_pass: Option<u8>,
    pass: Option<u8>,
    had: (Option<Rgba>, f32),
    now: (Option<Rgba>, f32),
    layer: &str,
    report: &mut Report,
) {
    if let (Some(a), Some(b)) = (had_pass, pass)
        && a != b
    {
        report.lost(
            layer,
            NoteKind::Approximated,
            rustgis_data::loss::LossCode::ApproximatedLevels,
            "polygon outlines at different symbol levels in one symbol: drawn once, at the last one's level",
        );
    } else if had != now {
        report.lost(
            layer,
            NoteKind::Skipped,
            rustgis_data::loss::LossCode::DroppedSymbolLayers,
            "polygon outlines of several symbol layers in one symbol, drawn as the last one",
        );
    }
}

/// A gradient fill's (or a shapeburst fill's, `burst`) first colour and the rest of it: its two
/// colours, or its colour ramp (a gradient's stops; another kind of ramp by its two ends), how
/// it runs, and for a shapeburst how deep it shades.
fn gradient(burst: bool, l: Node, p: &Props, reference: Option<f64>, layer: &str, report: &mut Report) -> (Rgba, FillPattern) {
    let num = |k: &str| prop(p, k).and_then(|v| v.trim().parse::<f32>().ok()).filter(|v| v.is_finite());
    let white = Rgba::rgb(255, 255, 255);
    // QGIS's defaults: blue to white.
    let two =
        (prop(p, "color").and_then(color).unwrap_or(Rgba::rgb(0, 0, 255)), prop(p, "gradient_color2").and_then(color).unwrap_or(white));
    let (first, color2, stops, discrete) = if prop(p, "color_type") == Some("1") {
        // The ramp's settings: in a `colorramp` of the layer's own where it has one, else among
        // the layer's.
        let ramp = l.children().find(|c| c.has_tag_name("colorramp"));
        let own = ramp.map(props);
        let r = own.as_ref().map_or(p, |o| o);
        let kind = ramp.and_then(|c| c.attribute("type"));
        // Another kind of ramp is drawn by its two ends alone, its stops left out.
        let gradient = matches!(prop(r, "rampType").or(kind), None | Some("gradient"));
        if !gradient {
            report.approximated(layer, "gradient fills' colour ramps other than gradients, drawn from their first colour to their last");
        }
        let stops = if gradient {
            let read = read_gradient_stops(prop(r, "stops").unwrap_or_default(), crate::fills::MAX_STOPS);
            if read.unread > 0 {
                report.skipped(layer, format!("{} of a gradient fill's colour ramp stops, which don't read", read.unread));
            }
            if read.stops.len() > crate::fills::MAX_STOPS {
                report.skipped(layer, format!("gradient fills' colour ramp stops past the first {}", crate::fills::MAX_STOPS));
            }
            // Its colour model, or one a stop sets for its own interval: blended in RGB.
            if prop(r, "spec").is_some_and(|m| m.trim() != "rgb") || read.other_model > 0 {
                report.approximated(layer, "gradient fills' colour ramps, blended in RGB rather than their colour model");
            }
            Stops::new(read.stops)
        } else {
            Stops::default()
        };
        match (prop(r, "color1").and_then(color), prop(r, "color2").and_then(color)) {
            (Some(a), Some(b)) => (a, b, stops, gradient && prop(r, "discrete") == Some("1")),
            _ => (two.0, two.1, Stops::default(), false),
        }
    } else {
        (two.0, two.1, Stops::default(), false)
    };
    if prop(p, "offset").is_some_and(|o| o.split(',').any(|v| v.trim().parse::<f64>().is_ok_and(|v| v != 0.0))) {
        report.approximated(layer, "gradient and shapeburst fills' offsets, left out");
    }
    if burst {
        // QGIS's default: over the whole shape.
        let distance = (prop(p, "use_whole_shape") == Some("0")).then(|| {
            let v = prop(p, "max_distance").and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite()).unwrap_or(5.0);
            points(v, prop(p, "distance_unit").or(prop(p, SYMBOL_UNIT)), reference, layer, report)
        });
        let blur = num("blur_radius").map_or(0, |b| b.clamp(0.0, f32::from(crate::fills::MAX_BURST_BLUR)).round() as u8);
        let ignore_rings = prop(p, "ignore_rings") == Some("1");
        let pattern = FillPattern::Shapeburst { color2, stops, discrete, distance, blur, ignore_rings };
        return (first, FillLayer { level: None, color: None, pattern }.clamped().pattern);
    }
    let point = |k: &str, default: [f32; 2]| {
        if prop(p, &format!("{k}_iscentroid")) == Some("1") {
            return GradientPoint::CENTROID;
        }
        let xy: Option<Vec<f32>> = prop(p, k).map(|v| v.split(',').filter_map(|c| c.trim().parse::<f32>().ok()).collect());
        match xy.as_deref() {
            Some([x, y]) => GradientPoint::At([*x, *y]),
            _ => GradientPoint::At(default),
        }
    };
    let shape = match prop(p, "type") {
        Some("1") => GradientShape::Radial,
        Some("2") => GradientShape::Conical,
        _ => GradientShape::Linear,
    };
    let spread = match prop(p, "spread") {
        Some("1") => Spread::Reflect,
        Some("2") => Spread::Repeat,
        _ => Spread::Pad,
    };
    let pattern = FillPattern::Gradient {
        shape,
        color2,
        stops,
        discrete,
        from: point("reference_point1", [0.5, 0.0]),
        to: point("reference_point2", [0.5, 1.0]),
        spread,
        angle: num("angle").unwrap_or(0.0),
        in_view: prop(p, "coordinate_mode") == Some("1"),
    };
    (first, FillLayer { level: None, color: None, pattern }.clamped().pattern)
}

/// What [`read_gradient_stops`] read of a gradient's `stops`.
pub(super) struct GradientStops {
    /// The valid stops, up to one more than asked for.
    pub stops: Vec<Stop>,
    /// Entries that don't read as a stop (no position, or no colour), among those looked at.
    pub unread: usize,
    /// Valid stops whose interval QGIS blends in a colour model of its own other than RGB.
    pub other_model: usize,
}

/// A QGIS gradient ramp's `stops`: `position;colour` pairs split by colons (a colour may carry
/// its own colon, in `…,rgb:0.2,0.4,…`, and a stop its colour spec and direction after it). The
/// valid ones, up to one more than `most` (so a caller can tell there were more), with the
/// entries that don't read and the stops blended in another colour model than RGB counted.
pub(super) fn read_gradient_stops(stops: &str, most: usize) -> GradientStops {
    // Each stop read as it ends, so only valid ones count towards what is kept (and one more,
    // to tell it has more), however many entries before them aren't.
    let parse = |s: &str| {
        let mut f = s.split(';');
        let at = f.next()?.trim().parse::<f32>().ok().filter(|a| a.is_finite())?;
        let stop = Stop { at, color: color(f.next()?)? };
        let other = f.next().map(str::trim).is_some_and(|m| !m.is_empty() && m != "rgb");
        Some((stop, other))
    };
    let mut read = GradientStops { stops: Vec::new(), unread: 0, other_model: 0 };
    let take = |read: &mut GradientStops, s: Option<String>| {
        let Some(s) = s.filter(|s| !s.trim().is_empty()) else { return };
        match parse(&s) {
            // Past the stops kept, only those that don't read are counted.
            Some(_) if read.stops.len() > most => {}
            Some((stop, other)) => {
                read.other_model += usize::from(other);
                read.stops.push(stop);
            }
            None => read.unread += 1,
        }
    };
    let mut current: Option<String> = None;
    for part in stops.split(':') {
        // A new stop starts with its position and a semicolon; anything else goes on the last.
        let starts = part.split_once(';').is_some_and(|(at, _)| at.trim().parse::<f32>().is_ok());
        match current.as_mut() {
            Some(last) if !starts => {
                last.push(':');
                last.push_str(part);
            }
            _ => {
                take(&mut read, current.take());
                current = Some(part.to_string());
            }
        }
    }
    take(&mut read, current);
    read
}

/// A symbol layer's level (QGIS's pass), where it gives one QGIS reads as a number; past the last
/// level, the last, said so, where the layer is drawn in levels (none kept where it isn't).
fn pass_of(l: Node, levels: bool, layer: &str, report: &mut Report) -> Option<u8> {
    let read = l.attribute("pass")?.trim().parse::<u32>().ok()?;
    if !levels && read > u32::from(u8::MAX) {
        return None;
    }
    if read > u32::from(u8::MAX) {
        report.lost(
            layer,
            NoteKind::Approximated,
            rustgis_data::loss::LossCode::ApproximatedLevels,
            "symbol levels past 255: drawn at level 255, together, so their order among themselves is lost",
        );
    }
    Some(read.min(u32::from(u8::MAX)) as u8)
}

fn line(layers: &[(Node, Props)], reference: Option<f64>, levels: bool, layer: &str, report: &mut Report) -> Converted {
    let mut strokes = Vec::new();
    for (l, p) in layers {
        match l.attribute("class").unwrap_or_default() {
            "SimpleLine" => {
                let style = prop(p, "line_style").unwrap_or("solid");
                let Some(c) = prop(p, "line_color").and_then(color) else { continue };
                if style == "no" || c.a() == 0 {
                    continue;
                }
                let pass = pass_of(*l, levels, layer, report);
                let width = size(p, "line_width", reference, layer, report).unwrap_or(0.26 * 96.0 / 25.4);
                strokes.push(
                    LineStroke {
                        color: Some(c),
                        width: Some(width),
                        // Positive to the right of the line's direction on the screen, in both.
                        offset: offset(p, "offset", reference, layer, report).unwrap_or(0.0),
                        cap: match prop(p, "capstyle") {
                            Some("flat") => LineCap::Butt,
                            Some("square") => LineCap::Square,
                            _ => LineCap::Round,
                        },
                        join: match prop(p, "joinstyle") {
                            Some("miter") => LineJoin::Miter,
                            Some("bevel") => LineJoin::Bevel,
                            _ => LineJoin::Round,
                        },
                        level: pass,
                        dash: dash(p, width, reference, layer, report),
                        markers: None,
                        arrow: None,
                        gradient: None,
                    }
                    .clamped(),
                );
            }
            class @ ("MarkerLine" | "HashLine") => strokes.extend(along(*l, p, class == "HashLine", reference, levels, layer, report)),
            "ArrowLine" => strokes.extend(arrow_line(*l, p, reference, levels, layer, report)),
            "InterpolatedLine" => strokes.extend(interpolated::interpolated_line(*l, p, reference, levels, layer, report)),
            other => report.skipped(layer, format!("{other} line symbol layers")),
        }
    }
    if strokes.len() > MAX_STROKES {
        report.lost(
            layer,
            NoteKind::Skipped,
            rustgis_data::loss::LossCode::DroppedSymbolLayers,
            format!("line strokes past the first {MAX_STROKES} ({} left out)", strokes.len() - MAX_STROKES),
        );
        strokes.truncate(MAX_STROKES);
    }
    // The symbol's line: the top stroke.
    let top = strokes.last();
    let symbol = match top {
        Some(s) => {
            let c = s.one_color().unwrap_or(Rgba::new(0, 0, 0, 0));
            // An arrow's line is its body, filled in its colour (its stroke's width is its outline's).
            // (A body past a line's widest is cut where the symbol is drawn as a line, and said.)
            let width = s.arrow.map_or_else(|| s.width.unwrap_or(1.0), |a| a.start_width.max(a.end_width));
            Symbol { fill: c, stroke: c, stroke_width: width, size: 0.0, marker: Marker::Circle }
        }
        None => hidden(),
    };
    Converted {
        symbol,
        strokes,
        rotation: None,
        by: SymbolBy::default(),
        sized: None,
        fills: Vec::new(),
        outline_level: None,
        effects: Vec::new(),
        levels,
    }
}

/// An arrow line (its settings `p`) as a stroke drawing an arrow: filled in its fill symbol's
/// colour, outlined in its outline's colour and width. `None` for one without its fill symbol.
fn arrow_line(l: Node, p: &Props, reference: Option<f64>, levels: bool, layer: &str, report: &mut Report) -> Option<LineStroke> {
    let Some(sym) = l.children().find(|c| c.has_tag_name("symbol")) else {
        report.lost(layer, NoteKind::Skipped, LossCode::DroppedArrowLine, "arrow lines without their fill symbol");
        return None;
    };
    // QGIS's new arrow: 1 mm wide, a 1.5 mm head.
    let mm = |v: f32| v * 96.0 / 25.4;
    let mut out_of_range = false;
    let mut length = |k: &str, default: f32, report: &mut Report| {
        // Turned into points here, not by `size`, which takes a negative length or one too large
        // to turn as 0: such a one is the nearest RustGIS draws (said).
        let Some(text) = prop(p, k) else { return default };
        // (A number too large for a float, `1e400`, reads as infinite: past the largest.)
        let Some(raw) = text.trim().parse::<f64>().ok().filter(|v| !v.is_nan()) else {
            report.lost(
                layer,
                NoteKind::Approximated,
                LossCode::ApproximatedArrowLine,
                "arrow line widths and heads that don't read as a number, drawn as a new QGIS arrow's",
            );
            return default;
        };
        let unit = prop(p, &format!("{k}_unit")).or(prop(p, SYMBOL_UNIT));
        let pt = super::in_points(raw, unit, reference, layer, report);
        let max = f64::from(MAX_ARROW_SIZE);
        out_of_range |= !(0.0..=max).contains(&pt);
        if pt.is_nan() { 0.0 } else { pt.clamp(0.0, max) as f32 }
    };
    let start_width = length("arrow_start_width", mm(1.0), report);
    let end_width = length("arrow_width", mm(1.0), report);
    let head_length = length("head_length", mm(1.5), report);
    let head_thickness = length("head_thickness", mm(1.5), report);
    if out_of_range {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedArrowLine,
            format!("arrow line widths and heads outside 0 to {MAX_ARROW_SIZE} points, drawn at the nearest"),
        );
    }
    // On unless `0` or `false`, QGIS's default when left out; another value is noted.
    let on = |k: &str, report: &mut Report| match prop(p, k).map(str::trim) {
        None | Some("1" | "true") => true,
        Some("0" | "false") => false,
        Some(other) => {
            report.lost(
                layer,
                NoteKind::Approximated,
                LossCode::ApproximatedArrowLine,
                format!("arrow lines' curve or repeat settings RustGIS doesn't read ({}), taken as on", echoed(other)),
            );
            true
        }
    };
    let fill = convert(sym, reference, false, false, false, layer, report);
    if !fill.effects.is_empty() {
        super::effects::dropped(report, layer, "drop shadows and outer glows of an arrow line's fill");
    }
    if fill.by != SymbolBy::default() {
        report.lost(
            layer,
            NoteKind::Skipped,
            LossCode::DroppedArrowLine,
            "data-defined colours and outline widths of an arrow line's fill",
        );
    }
    // Several layers, or a pattern: the colour a legend shows for them, and one of their outlines
    // (said, not matched to QGIS's drawing of each).
    let layers = sym.children().filter(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0")).count();
    if !fill.fills.is_empty() || layers > 1 {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedArrowLine,
            "arrow lines filled with a pattern or several layers, filled in one colour with one outline",
        );
    }
    let s = fill.symbol;
    // An outline width too large to turn into points (`1e308` mm, `-1e400`) or not a number (`NaN`, `abc`)
    // isn't used: `fill` reads it as 0 (a hairline) or as QGIS's default. Said, not guessed at, for
    // any layer of the fill symbol.
    let unit = sym.attribute("outputUnit");
    let unreadable =
        sym.children().filter(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0")).map(|c| settings(c, unit)).any(|p| {
            [("outline_width", "outline_style"), ("line_width", "line_style")].iter().any(|(k, style)| {
                prop(&p, style) != Some("no")
                    && prop(&p, k).is_some_and(|v| match v.trim().parse::<f64>() {
                        // (`abc`: QGIS's default, as `fill` reads it.)
                        Err(_) => true,
                        Ok(v) => {
                            let unit = prop(&p, &format!("{k}_unit")).or(prop(&p, SYMBOL_UNIT));
                            v != 0.0 && !super::in_points(v, unit, reference, layer, &mut Report::default()).is_finite()
                        }
                    })
            })
        });
    if unreadable {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedArrowLine,
            "arrow line outline widths too large or not a number, drawn as a hairline or QGIS's default width",
        );
    }
    let (outline, width) = match (s.stroke.a() > 0, s.stroke_width > 0.0) {
        (true, true) => (Some(s.stroke), s.stroke_width),
        // QGIS's outline of no width is a hairline: one pixel at 96 dpi is a point.
        (true, false) => {
            report.lost(
                layer,
                NoteKind::Approximated,
                LossCode::ApproximatedArrowLine,
                "hairline outlines of arrow lines, drawn 1 point wide",
            );
            (Some(s.stroke), 1.0)
        }
        (false, _) => (None, 0.0),
    };
    let arrow = LineArrow {
        start_width,
        end_width,
        head_length,
        head_thickness,
        heads: match prop(p, "head_type").map(str::trim) {
            Some("1") => ArrowHeads::Start,
            Some("2") => ArrowHeads::Both,
            None | Some("0") => ArrowHeads::End,
            Some(other) => {
                report.lost(
                    layer,
                    NoteKind::Approximated,
                    LossCode::ApproximatedArrowLine,
                    format!("arrow lines' heads of a kind RustGIS doesn't read ({}), drawn at the end", echoed(other)),
                );
                ArrowHeads::End
            }
        },
        half: match prop(p, "arrow_type").map(str::trim) {
            Some("1") => ArrowHalf::Left,
            Some("2") => ArrowHalf::Right,
            None | Some("0") => ArrowHalf::Whole,
            Some(other) => {
                report.lost(
                    layer,
                    NoteKind::Approximated,
                    LossCode::ApproximatedArrowLine,
                    format!("arrow lines of a kind RustGIS doesn't read ({}), drawn whole", echoed(other)),
                );
                ArrowHalf::Whole
            }
        },
        curved: on("is_curved", report),
        per_segment: on("is_repeated", report),
        outline,
    };
    let stroke = LineStroke {
        color: Some(s.fill),
        width: Some(width),
        // Positive to the right of the line's direction, as a simple line's.
        // (Turned here, not by `offset`, which takes one too large to turn as none: it goes past
        // the furthest, which the clamp below says.)
        offset: match prop(p, "offset").map(|v| v.trim().parse::<f64>().ok().filter(|v| !v.is_nan())) {
            None => 0.0,
            Some(None) => {
                report.lost(
                    layer,
                    NoteKind::Approximated,
                    LossCode::ApproximatedArrowLine,
                    "arrow line offsets that don't read as a number, drawn on the line",
                );
                0.0
            }
            Some(Some(v)) => {
                let pt = super::in_points(v, prop(p, "offset_unit").or(prop(p, SYMBOL_UNIT)), reference, layer, report);
                if pt.is_nan() { 0.0 } else { pt.clamp(-f64::from(f32::MAX), f64::from(f32::MAX)) as f32 }
            }
        },
        level: pass_of(l, levels, layer, report),
        arrow: Some(arrow),
        ..LineStroke::default()
    };
    // Kept within what any stroke takes, so it reads back the same from a saved project (said).
    let clamped = stroke.clamped();
    if clamped.width != stroke.width {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedArrowLine,
            format!("arrow lines' outlines wider than {MAX_STROKE_WIDTH} points, drawn {MAX_STROKE_WIDTH} wide"),
        );
    }
    if clamped.offset != stroke.offset {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedArrowLine,
            format!("arrow lines' offsets past {MAX_STROKE_OFFSET} points, drawn {MAX_STROKE_OFFSET} points to their side"),
        );
    }
    Some(clamped)
}

/// A marker line (`hash` false) or hashed line as strokes of markers or hash marks along the line:
/// one for each layer of the symbol it places, bottom first, all at its places.
fn along(
    l: Node,
    p: &[(String, String)],
    hash: bool,
    reference: Option<f64>,
    levels: bool,
    layer: &str,
    report: &mut Report,
) -> Vec<LineStroke> {
    let num = |k: &str| prop(p, k).and_then(|v| v.trim().parse::<f64>().ok()).filter(|v| v.is_finite());
    let at = placements(p, layer, report);
    if at.is_empty() {
        return Vec::new();
    }
    if prop(p, "place_on_every_part") == Some("false") {
        report.approximated(layer, "markers along only the first part of a line, drawn along every part");
    }
    if num("trim_distance_start").is_some_and(|v| v != 0.0) || num("trim_distance_end").is_some_and(|v| v != 0.0) {
        report.approximated(layer, "markers along lines trimmed at their ends, drawn along the whole line");
    }
    let base = LineMarkers {
        at,
        interval: size(p, "interval", reference, layer, report).unwrap_or(3.0 * 96.0 / 25.4),
        // Held where the mark's own adds up to it (below).
        offset_along: 0.0,
        rotate: prop(p, "rotate") != Some("0"),
        // QGIS's default stretch is 4 mm.
        // (Its unit is `average_angle_unit`, not the `_length_unit` `size` would look for.)
        average_angle: prop(p, "average_angle_length")
            .and_then(|v| v.trim().parse::<f64>().ok())
            .filter(|v| v.is_finite())
            .map(|v| points(v, prop(p, "average_angle_unit").or(prop(p, SYMBOL_UNIT)), reference, layer, report))
            .unwrap_or(4.0 * 96.0 / 25.4),
        ..LineMarkers::default()
    };
    let along = whole_offset(p, "offset_along_line", reference, layer, report);
    let across = whole_offset(p, "offset", reference, layer, report);
    let pass = pass_of(l, levels, layer, report);
    let Some(sym) = l.children().find(|c| c.has_tag_name("symbol")) else { return Vec::new() };
    let alpha = sym.attribute("alpha").and_then(|a| a.trim().parse::<f32>().ok()).filter(|a| a.is_finite()).unwrap_or(1.0).clamp(0.0, 1.0);
    let fade = |c: Rgba| c.with_alpha((f32::from(c.a()) * alpha).round() as u8);
    let unit = sym.attribute("outputUnit");
    let mut out = Vec::new();
    let subs = || sym.children().filter(|c| c.has_tag_name("layer") && c.attribute("enabled") != Some("0"));
    if subs().nth(MAX_STROKES).is_some() {
        report.lost(
            layer,
            NoteKind::Skipped,
            rustgis_data::loss::LossCode::DroppedSymbolLayers,
            format!("marker line symbol layers past the first {MAX_STROKES} ({} left out)", subs().count() - MAX_STROKES),
        );
    }
    for sub in subs().take(MAX_STROKES) {
        if data_defined_on(sub) {
            report.skipped(layer, "data-defined symbol settings (from fields or expressions)");
        }
        if has_effect(sub) {
            super::effects::dropped(report, layer, "draw effects of the markers along a line");
        }
        let sp = settings(sub, unit);
        let class = sub.attribute("class").unwrap_or_default();
        let stroke = if hash {
            hash_mark(class, &sp, p, base, reference, layer, report)
        } else {
            marker_mark(sub, &sp, base, reference, layer, report)
        };
        // Each mark's offsets with the line's own, whole, held where they add up.
        if let Some((mut st, mark_along, mark_across)) = stroke {
            // An image mark is drawn at the layer's opacity alone.
            if alpha < 1.0 && st.markers.is_some_and(|m| matches!(m.mark, LineMark::Marker(Marker::Picture(_)))) {
                report.approximated(layer, SEE_THROUGH_IMAGES);
            }
            st.offset = held_offset(mark_across + across, MAX_STROKE_OFFSET, layer, report);
            if let Some(m) = &mut st.markers {
                m.offset_along = held_offset(mark_along + along, MAX_MARKER_INTERVAL, layer, report);
            }
            st.level = pass;
            st.color = st.color.map(fade);
            if let Some(m) = &mut st.markers {
                m.outline = m.outline.map(fade);
            }
            out.push(st.clamped());
        }
    }
    out
}

/// Where a marker or hashed line puts its marks: `placements` (QGIS 3.24 on, several at once) or
/// `placement` (before); none for a placement RustGIS has no match for (noted).
fn placements(p: &[(String, String)], layer: &str, report: &mut Report) -> Placements {
    let text = prop(p, "placements").or(prop(p, "placement")).unwrap_or("Interval");
    let mut at = Placements::NONE;
    for code in text.split('|').map(str::trim).filter(|c| !c.is_empty()) {
        at = at.with(match code.to_ascii_lowercase().as_str() {
            "interval" => Placements::INTERVAL,
            "vertex" => Placements::VERTICES,
            "innervertices" => Placements::INNER_VERTICES,
            "firstvertex" => Placements::FIRST,
            "lastvertex" => Placements::LAST,
            "centralpoint" => Placements::MIDDLE,
            "segmentcenter" => Placements::SEGMENT_MIDDLES,
            "curvepoint" => {
                report.approximated(layer, "markers at curve points, drawn at the vertices");
                Placements::VERTICES
            }
            other => {
                report.skipped(layer, format!("markers along lines placed at \"{other}\""));
                Placements::NONE
            }
        });
    }
    at
}

/// A marker line's marker layer `l` (its settings `p`) as a stroke of markers at `base`'s
/// places, with its own offsets along and across (points, not held), or `None` for one RustGIS
/// has no match for (noted).
fn marker_mark(
    l: Node,
    p: &[(String, String)],
    base: LineMarkers,
    reference: Option<f64>,
    layer: &str,
    report: &mut Report,
) -> Option<(LineStroke, f64, f64)> {
    let class = l.attribute("class").unwrap_or_default();
    let length = size(p, "size", reference, layer, report).unwrap_or(2.0 * 96.0 / 25.4);
    // A line marker: a hash mark.
    let hash = line_marker(class, p, length, reference, layer, report);
    let shape = match class {
        "SimpleMarker" if hash.is_some() => Marker::Circle,
        "SimpleMarker" => {
            let name = prop(p, "name").unwrap_or("circle");
            shape_of(name).unwrap_or_else(|| {
                report.approximated(layer, format!("{name} markers, drawn as circles"));
                Marker::Circle
            })
        }
        "FontMarker" => font_char(p, layer, report)?,
        "RasterMarker" | "SvgMarker" => marker_image(l, p, layer, report).map_or(Marker::Circle, |image| Marker::Picture(image.picture)),
        "EllipseMarker" | "FilledMarker" => {
            report.approximated(layer, format!("{} markers, drawn as circles in their colour", marker_name(class)));
            Marker::Circle
        }
        other => {
            report.skipped(layer, format!("{other} marker symbol layers"));
            return None;
        }
    };
    if class == "FontMarker" && anchored(p) {
        report.approximated(layer, "font markers anchored off their centre, drawn centred");
    }
    if matches!(shape, Marker::Picture(_)) && anchored(p) {
        report.approximated(layer, "image markers along lines anchored off their centre, drawn centred");
    }
    let fill = prop(p, "color").and_then(color).unwrap_or(Rgba::new(0, 0, 0, 0));
    let outline = if prop(p, "outline_style") == Some("no") { None } else { prop(p, "outline_color").and_then(color) };
    let width = if outline.is_some() { size(p, "outline_width", reference, layer, report).unwrap_or(0.0) } else { 0.0 };
    let (fill, outline, width) = hash.map_or((fill, outline, width), |h| (h.color, None, h.width));
    let (along_x, across) = marker_offset(p, base.rotate, reference, layer, report);
    let markers = LineMarkers {
        mark: if hash.is_some() { LineMark::Hash } else { LineMark::Marker(shape) },
        size: hash.map_or(length, |h| h.length),
        offset_along: 0.0,
        angle: prop(p, "angle").and_then(|a| a.trim().parse::<f32>().ok()).unwrap_or(0.0),
        outline,
        ..base
    };
    // (Its offsets, held with the line's own where they add up.)
    Some((LineStroke { color: Some(fill), width: Some(width), markers: Some(markers), ..LineStroke::default() }, along_x, across))
}

/// A simple marker of QGIS's shape "line", as a hash mark draws it.
#[derive(Clone, Copy)]
struct HashMark {
    color: Rgba,
    /// Its length, its ends counted, and its width, in points.
    length: f32,
    width: f32,
}

/// A marker layer `class` (its settings `p`) of QGIS's shape "line", `length` points long: drawn
/// with its outline alone, up and down until it is turned, as a hash mark is. `None` for another.
fn line_marker(
    class: &str,
    p: &[(String, String)],
    length: f32,
    reference: Option<f64>,
    layer: &str,
    report: &mut Report,
) -> Option<HashMark> {
    if class != "SimpleMarker" || prop(p, "name") != Some("line") {
        return None;
    }
    let none = Rgba::new(0, 0, 0, 0);
    let color = if prop(p, "outline_style") == Some("no") { none } else { prop(p, "outline_color").and_then(color).unwrap_or(none) };
    if dashed(prop(p, "outline_style")) {
        report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, "dashed line markers, drawn solid");
    }
    let width = size(p, "outline_width", reference, layer, report).unwrap_or(0.0).max(0.0);
    // A hash mark's ends are cut square at its length: QGIS's others reach half its width past it
    // (the square ones, which it draws where none are named, too).
    let cap = prop(p, "cap_style");
    if cap == Some("round") {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedQgisImport,
            "line markers with round ends, drawn with square ones",
        );
    }
    Some(HashMark { color, length: if cap == Some("flat") { length } else { length + width }, width })
}

/// A hashed line's line layer `class` (its settings `p`; the hashed line's `hp`) as a stroke of
/// hash marks at `base`'s places, with its own offsets along and across (as [`marker_mark`]'s),
/// or `None` for one RustGIS has no match for (noted).
fn hash_mark(
    class: &str,
    p: &[(String, String)],
    hp: &[(String, String)],
    base: LineMarkers,
    reference: Option<f64>,
    layer: &str,
    report: &mut Report,
) -> Option<(LineStroke, f64, f64)> {
    if class != "SimpleLine" {
        report.skipped(layer, format!("{class} line symbol layers in hash marks"));
        return None;
    }
    if prop(p, "line_style") == Some("no") {
        return None;
    }
    if dashed(prop(p, "line_style")) || prop(p, "use_custom_dash") == Some("1") {
        report.approximated(layer, "dashed hash marks, drawn solid");
    }
    let c = prop(p, "line_color").and_then(color)?;
    let markers = LineMarkers {
        mark: LineMark::Hash,
        size: size(hp, "hash_length", reference, layer, report).unwrap_or(3.0 * 96.0 / 25.4),
        angle: prop(hp, "hash_angle").and_then(|a| a.trim().parse::<f32>().ok()).unwrap_or(0.0),
        ..base
    };
    let width = size(p, "line_width", reference, layer, report).unwrap_or(0.26 * 96.0 / 25.4);
    let across = whole_offset(p, "offset", reference, layer, report);
    Some((LineStroke { color: Some(c), width: Some(width), markers: Some(markers), ..LineStroke::default() }, 0.0, across))
}

/// A marker's offset (`offset`, "x,y" in its unit) along and across the line, in points: when it
/// turns with the line its x runs along it and its y to the right of it; when it doesn't, taken
/// the same way (noted).
fn marker_offset(p: &[(String, String)], rotate: bool, reference: Option<f64>, layer: &str, report: &mut Report) -> (f64, f64) {
    let (x, y) = offset_pair(p, layer, report);
    if x == 0.0 && y == 0.0 {
        return (0.0, 0.0);
    }
    if !rotate {
        report.approximated(layer, "offsets of upright markers along lines, taken along and across the line");
    }
    let unit = prop(p, "offset_unit").or(prop(p, SYMBOL_UNIT));
    // Held where they add up to the mark's place, with the line's own.
    (super::in_points(x, unit, reference, layer, report), super::in_points(y, unit, reference, layer, report))
}

/// `turned`: the layer's markers turn by a field; `sym_turns`: this symbol node itself turns
/// (otherwise each layer turns only if it has its own field angle, or an angle expression when
/// `has_angle_expr` is true).
#[expect(clippy::too_many_arguments, reason = "marker layers, symbol rotation flags, and report")]
fn marker(
    layers: &[(Node, Props)],
    reference: Option<f64>,
    turned: bool,
    sym_turns: bool,
    has_angle_expr: bool,
    levels: bool,
    layer: &str,
    report: &mut Report,
) -> Converted {
    let mut symbol = hidden();
    // Each layer as a mark, bottom first: drawn as marks when one alone (the symbol) can't say it.
    let mut marks: Vec<LineStroke> = Vec::new();
    for (l, p) in layers {
        let class = l.attribute("class").unwrap_or_default();
        let fill = prop(p, "color").and_then(color);
        let outline = prop(p, "outline_color").and_then(color);
        let sz = size(p, "size", reference, layer, report).unwrap_or(2.0 * 96.0 / 25.4);
        // Its height over its width: an image's own, else a shape's square.
        let mut aspect = 1.0;
        // A line marker: a hash mark.
        let hash = line_marker(class, p, sz, reference, layer, report);
        let shape = match class {
            "SimpleMarker" if hash.is_some() => Marker::Circle,
            "SimpleMarker" => {
                let name = prop(p, "name").unwrap_or("circle");
                shape_of(name).unwrap_or_else(|| {
                    report.approximated(layer, format!("{name} markers, drawn as circles"));
                    Marker::Circle
                })
            }
            "FontMarker" => match font_char(p, layer, report) {
                Some(m) => m,
                None => continue,
            },
            "RasterMarker" | "SvgMarker" => match marker_image(*l, p, layer, report) {
                Some(image) => {
                    aspect = image.aspect;
                    Marker::Picture(image.picture)
                }
                None => Marker::Circle,
            },
            "EllipseMarker" | "FilledMarker" => {
                report.approximated(layer, format!("{} markers, drawn as circles in their colour", marker_name(class)));
                Marker::Circle
            }
            other => {
                report.skipped(layer, format!("{other} marker symbol layers"));
                continue;
            }
        };
        let fill = hash.map_or(fill.unwrap_or(Rgba::new(0, 0, 0, 0)), |h| h.color);
        let width = hash.map_or_else(|| size(p, "outline_width", reference, layer, report).unwrap_or(0.0), |h| h.width);
        let angle = prop(p, "angle").and_then(|a| a.trim().parse::<f32>().ok()).filter(|a| a.is_finite()).unwrap_or(0.0);
        let (x, y) = point_offset(p, (sz, sz * aspect), reference, layer, report);
        // (Anchored by its length alone, drawn with its ends.)
        let sz = hash.map_or(sz, |h| h.length);
        let drawn_outline = outline.filter(|_| hash.is_none() && prop(p, "outline_style") != Some("no") && width > 0.0);
        // Its symbol level, for a layer drawn in levels (QGIS's pass: 0 where it has none, or none
        // QGIS reads as a number; past the last level, the last).
        let pass = levels.then(|| pass_of(*l, true, layer, report).unwrap_or(0));
        let turns = !turned || sym_turns || node_turns_angle(*l, has_angle_expr);
        marks.push(LineStroke {
            color: Some(fill),
            width: Some(width),
            offset: y,
            level: pass,
            markers: Some(LineMarkers {
                mark: if hash.is_some() { LineMark::Hash } else { LineMark::Marker(shape) },
                size: sz,
                offset_along: x,
                angle,
                outline: drawn_outline,
                rotate: turns,
                at: Placements::FIRST,
                ..LineMarkers::default()
            }),
            ..LineStroke::default()
        });
        // Each layer drawn over the one before: the top one's look, the biggest size (the legend's
        // and the symbol's when it is drawn alone).
        symbol = Symbol {
            fill,
            stroke: outline.filter(|_| hash.is_none()).unwrap_or(fill),
            stroke_width: width,
            size: sz.max(if symbol.size > 0.0 { symbol.size } else { 0.0 }).clamp(0.0, 200.0),
            marker: shape,
        };
    }
    // One layer, centred and upright, is the symbol itself (drawn the quickest); more, or one shifted
    // or turned, are marks, as is a hash mark (no marker's shape), one that keeps still where the
    // layer's markers turn, and one at a symbol level above 0 (a lone marker draws at level 0).
    let alone = marks.len() <= 1
        && marks.iter().all(|m| {
            m.offset == 0.0
                && m.level.unwrap_or(0) == 0
                && m.markers.is_some_and(|k| k.offset_along == 0.0 && k.angle == 0.0 && k.mark != LineMark::Hash && k.rotate)
        });
    let strokes = if alone { Vec::new() } else { marks.into_iter().map(LineStroke::clamped).collect() };
    Converted {
        symbol,
        strokes,
        rotation: None,
        by: SymbolBy::default(),
        sized: None,
        fills: Vec::new(),
        outline_level: None,
        effects: Vec::new(),
        levels: false,
    }
}

/// Whether `path` starts from a root (`/…`, `\\…`) or names a drive (`C:\…`, or `C:x`, as `is_relative` counts
/// it), not from the project's folder.
fn rooted(path: &str) -> bool {
    let b = path.as_bytes();
    path.starts_with(['/', '\\']) || (b.first().is_some_and(u8::is_ascii_alphabetic) && b.get(1) == Some(&b':'))
}

/// Reads the images of the raster image and SVG markers under `root` (a project or a style), each
/// `imageFile` or SVG `name` once, an SVG with `param(…)` values once for each set of colours its
/// layers give it (a file once for each spelling of its path from the folder: a
/// leading `./` is dropped, so `./a.png` and `a.png` are one), into the report for
/// [`marker_image`]: a `base64:` one as it is, a file's through `read` (relative to `dir`; a
/// `file:` address is the file it names).
/// One at a web address isn't fetched, nor one on a network share (`\\host\share`, `//host/share`,
/// `file://host/share`) outside the project's own folder on it (`source::share_refusal`), nor one
/// kept inside a `.qgz`
/// (`attachment:`); one relative to no folder (or to a drive's working folder) isn't looked
/// for, and those past the pictures a run keeps ([`MAX_PICTURES`],
/// [`MAX_PICTURES_BYTES`]) aren't read. An image is kept when read, before its symbol is: one
/// in a part of the project the import then leaves out stays kept for the run, within those
/// bounds.
pub(super) fn read_images(root: Node, dir: &str, read: &mut ReadImage, report: &mut Report) {
    let (mut bytes, mut reads) = (0, 0);
    // A file's image by its path from the folder (`./a.png` and `a.png` are one).
    let mut files = std::collections::HashMap::<(String, Paint), Result<MarkerImage, String>>::new();
    let layers = root.descendants().filter(|n| n.has_tag_name("layer") && n.attribute("enabled") != Some("0"));
    for (l, key) in layers.filter_map(|l| Some((l, image_file_key(l.attribute("class")?)?))) {
        let p = props(l);
        let Some(file) = prop(&p, key).map(str::trim).filter(|f| !f.is_empty()) else { continue };
        let colours = (l.attribute("class") == Some("SvgMarker")).then(|| svg_colours(l));
        let paints = Paint::of(colours.as_ref());
        if paints.iter().any(|&paint| report.images.contains_key(&(file.to_string(), paint))) {
            continue;
        }
        // A `file:` address is the file it names, decoded as a tile archive's address is; one with
        // a host is a network share.
        let address = file.starts_with("file:");
        let (path, share) = if address {
            match super::source::file_address_path(file) {
                Some(path) => (path, false),
                None => (file.to_string(), true),
            }
        } else {
            (file.to_string(), false)
        };
        let source = if file.starts_with("base64:") {
            Ok(None)
        } else if file.get(..11).is_some_and(|p| p.eq_ignore_ascii_case("attachment:")) {
            Err("whose image is kept inside the .qgz project, which RustGIS doesn't read it from")
        } else if path.contains("://") && (!address || file.trim_start_matches("file:").trim_start_matches('/').contains("://")) {
            Err("whose image is at a web address, which RustGIS doesn't fetch")
        } else if share {
            // Looking a share up can sign in to the host the file names, which a style or
            // project chose (as an archive on one isn't opened either).
            Err("whose image is on a network share, which RustGIS doesn't open")
        } else if let Some(why) = super::source::share_refusal(&path, dir) {
            // Only a project's own folder on a share is read, not the rest of the share.
            Err(why)
        } else if address && !rooted(&path) && path.contains("://") {
            // `%3A%2F%2F` in a name is a name, but `absolute` would leave one from the project's folder to
            // the working folder.
            Err("whose image is a relative file name with `://` in it, which RustGIS doesn't read")
        } else if super::is_drive_relative(&path) {
            Err("whose image file is relative to a drive's working folder, which no project folder tells")
        } else if super::is_relative(&path) && dir.is_empty() {
            Err("whose image file is relative to a folder the import wasn't given")
        } else {
            let joined = super::source::absolute(&path, dir);
            // `.//host/share` from a project at a drive's root (`/`) is `//host/share` once joined; a project
            // that is itself on a share reads the images in its own folder, not the rest of the share.
            match super::source::share_refusal(&joined, dir) {
                Some(why) => Err(why),
                None => Ok(Some(joined)),
            }
        };
        if let Ok(Some(path)) = &source
            && let Some((paint, got)) = paints.iter().find_map(|&paint| Some((paint, files.get(&(path.clone(), paint))?)))
        {
            report.images.insert((file.to_string(), paint), got.clone());
            continue;
        }
        if source.is_ok() && (reads >= MAX_PICTURES || bytes >= MAX_PICTURES_BYTES) {
            // For these colours alone: the same file read before in others is still found for a layer giving those.
            report.images.insert((file.to_string(), paints[0]), Err("past the images an import reads".to_string()));
            continue;
        }
        let got = match &source {
            Ok(Some(path)) => read(path, colours.as_ref()),
            Ok(None) => read(file, colours.as_ref()),
            Err(why) => Err((*why, false)),
        };
        reads += usize::from(source.is_ok());
        // An image no colour was set in, and why one isn't drawn unless its colours are why, hold
        // whatever the colours.
        let (Ok((_, _, own)) | Err((_, own))) = &got;
        let paint = if *own { paints[0] } else { paints[1] };
        let kept = got.map_err(|(why, _)| why.to_string()).and_then(|(b64, aspect, _)| {
            // Past what a run keeps, it isn't (`Picture::new` gives the default then).
            let picture = Picture::new(&b64);
            if picture.is_default() || !(aspect.is_finite() && aspect > 0.0) {
                return Err("past the images RustGIS keeps".to_string());
            }
            bytes += b64.len();
            Ok(MarkerImage { picture, aspect })
        });
        if let Ok(Some(path)) = source {
            files.insert((path, paint), kept.clone());
        }
        report.images.insert((file.to_string(), paint), kept);
    }
}

/// The note for image markers drawn opaque where QGIS draws them see-through: once per symbol
/// ([`read`]).
const SEE_THROUGH_IMAGES: &str = "see-through image markers, drawn opaque";

/// A marker's image as read for the import.
#[derive(Debug, Clone, Copy, PartialEq)]
pub(super) struct MarkerImage {
    picture: Picture,
    /// Its height over its width.
    aspect: f32,
}

/// Which reading of a file a [`MarkerImage`] is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub(super) enum Paint {
    /// A raster image marker's: the file as it is.
    Raster,
    /// An SVG marker's, for any colours: one with no `param(…)` value, or one not drawn.
    AnyColours,
    /// An SVG marker's with these colours set in it ([`SvgColours`], its lengths by their bits).
    In(Rgba, Rgba, u32, u32),
}

impl Paint {
    /// The readings a layer giving `colours` (none: a raster image marker) can show: its own
    /// colours' first, then the one for any.
    fn of(colours: Option<&SvgColours>) -> [Paint; 2] {
        match colours {
            Some(c) => [Paint::In(c.fill, c.outline, c.outline_width.to_bits(), c.size.to_bits()), Paint::AnyColours],
            None => [Paint::Raster, Paint::Raster],
        }
    }
}

/// What SVG marker layer `l` sets in its SVG's `param(…)` values. Read from the layer itself, so
/// the image read for it and the symbol showing it find the same colours.
fn svg_colours(l: Node) -> SvgColours {
    let p = settings(l, l.parent().and_then(|symbol| symbol.attribute("outputUnit")));
    let reference = l.ancestors().find(|n| n.has_tag_name("renderer-v2")).and_then(super::renderer::reference_scale);
    // The symbol's reader reads these sizes too, and notes what their units can't say.
    let mut unsaid = Report::default();
    let mut length = |k: &str| size(&p, k, reference, "", &mut unsaid);
    let colour = |k: &str| prop(&p, k).and_then(color).unwrap_or(Rgba::new(0, 0, 0, 0));
    SvgColours {
        fill: colour("color"),
        outline: colour("outline_color"),
        outline_width: length("outline_width").unwrap_or(0.0),
        size: length("size").unwrap_or(2.0 * 96.0 / 25.4),
    }
}

/// Whether layer `l` is an SVG marker whose image has its colours set in it.
fn painted(l: Node, report: &Report) -> bool {
    if l.attribute("class") != Some("SvgMarker") {
        return false;
    }
    let file = prop(&props(l), "name").map(str::trim).unwrap_or_default().to_string();
    matches!(report.images.get(&(file, Paint::of(Some(&svg_colours(l)))[0])), Some(Ok(_)))
}

/// The setting naming a marker layer `class`'s image file; none for one that shows no file.
fn image_file_key(class: &str) -> Option<&'static str> {
    match class {
        "RasterMarker" => Some("imageFile"),
        "SvgMarker" => Some("name"),
        _ => None,
    }
}

/// The image of a raster image or SVG marker layer `l` (its settings `p`; read before the symbols:
/// [`read_images`]), or `None` for one drawn as a circle (noted, with
/// [`rustgis_data::loss::LossCode::DroppedMarkerPicture`] when it names a picture that was not
/// read).
fn marker_image(l: Node, p: &[(String, String)], layer: &str, report: &mut Report) -> Option<MarkerImage> {
    let class = l.attribute("class").unwrap_or_default();
    let file = image_file_key(class).and_then(|key| prop(p, key)).map(str::trim).unwrap_or_default();
    let svg = class == "SvgMarker";
    let kind = if svg { "SVG markers" } else { "raster image markers" };
    let colours = svg.then(|| svg_colours(l));
    let read = Paint::of(colours.as_ref()).iter().find_map(|&paint| report.images.get(&(file.to_string(), paint)));
    let (why, loss) = match read {
        // QGIS's image path as a field or an expression (`name`) has nothing in its setting to read.
        _ if file.is_empty() && name_from_expression(l) => {
            ("whose image comes from a field or an expression, which RustGIS doesn't evaluate".to_string(), None)
        }
        _ if file.is_empty() => ("with no image".to_string(), None),
        Some(Ok(image)) => {
            let image = *image;
            // QGIS's `fixedAspectRatio`: 0 keeps the image's own.
            let ratio = prop(p, "fixedAspectRatio").and_then(|r| r.trim().parse::<f32>().ok()).filter(|r| r.is_finite() && *r > 0.0);
            if ratio.is_some_and(|r| (r - image.aspect).abs() > 1e-3 * image.aspect) {
                report.approximated(layer, "image markers of a fixed aspect ratio, drawn in their image's own");
            }
            if prop(p, "alpha").and_then(|a| a.trim().parse::<f32>().ok()).is_some_and(|a| a < 1.0) {
                report.approximated(layer, SEE_THROUGH_IMAGES);
            }
            // QGIS's own values for `param(name)`s of a style's choosing.
            let own = |n: Node| n.attribute("name") == Some("parameters") && n.children().any(|c| c.is_element());
            if svg && l.descendants().any(own) {
                report.approximated(layer, "SVG markers with parameters of their own, drawn without them");
            }
            return Some(image);
        }
        // QGIS names its own library's SVGs relative to that library, which RustGIS doesn't bring; a
        // file missing beside the project or style looks the same, so the note covers both.
        // `base64:` names no picture, just as an empty file setting names none. The reader's
        // words are the same as this note, but the value decides that this is not an unread image.
        Some(Err(why)) if file.strip_prefix("base64:").is_some_and(|value| value.trim().is_empty()) => (why.clone(), None),
        Some(Err(why)) if svg && why == super::IMAGE_UNOPENED && !file.starts_with("file:") && super::is_relative(file) => (
            "whose file isn't beside the project or style (or is one of QGIS's own SVG library, which RustGIS doesn't include)".to_string(),
            Some(rustgis_data::loss::LossCode::DroppedMarkerPicture),
        ),
        Some(Err(why)) => (
            why.clone(),
            Some(if why == super::IMAGE_NOT_LISTED {
                rustgis_data::loss::LossCode::DroppedStylePicture
            } else {
                rustgis_data::loss::LossCode::DroppedMarkerPicture
            }),
        ),
        // Print layout shapes and lines take only a symbol's fill, stroke, width and dash
        // (`layout::fill_of`, `layout::line_item`) and pass a fresh `tally.notes` without
        // `read_images`; they never draw marker layers, so a picture named inside a layout symbol
        // is drawing-only and gets a plain note rather than a loss code.
        None => ("whose image isn't read for a layout's symbol".to_string(), None),
    };
    let text = format!("{kind} {why}, drawn as circles");
    match loss {
        Some(code) => report.lost(layer, NoteKind::Approximated, code, text),
        None => report.approximated(layer, text),
    }
    None
}

/// A point marker layer's offset (`offset`, "x,y" in its unit: right and down) in points, its
/// anchor point added: anchored at its left or top edge, a marker `width` wide and `height` tall
/// sits half its width right of or half its height below the point, as QGIS draws it. A font
/// marker's baseline anchor is drawn centred (noted).
fn point_offset(
    p: &[(String, String)],
    (width, height): (f32, f32),
    reference: Option<f64>,
    layer: &str,
    report: &mut Report,
) -> (f32, f32) {
    let (x, y) = offset_pair(p, layer, report);
    let unit = prop(p, "offset_unit").or(prop(p, SYMBOL_UNIT));
    let (mut x, mut y) = if x == 0.0 && y == 0.0 {
        (0.0, 0.0)
    } else {
        (super::in_points(x, unit, reference, layer, report), super::in_points(y, unit, reference, layer, report))
    };
    match prop(p, "horizontal_anchor_point").map(str::trim) {
        Some("0") => x += f64::from(width) / 2.0,
        Some("2") => x -= f64::from(width) / 2.0,
        _ => {}
    }
    match prop(p, "vertical_anchor_point").map(str::trim) {
        Some("0") => y += f64::from(height) / 2.0,
        Some("2") => y -= f64::from(height) / 2.0,
        Some("3") => report.approximated(layer, "markers anchored at their baseline, drawn centred"),
        _ => {}
    }
    // As far as a mark may be put, once anchored: along (x) as a marker line's offset, across (y)
    // as a stroke's.
    (
        held_offset(x, crate::symbology::MAX_MARKER_INTERVAL, layer, report),
        held_offset(y, crate::symbology::MAX_STROKE_OFFSET, layer, report),
    )
}

/// A mark's offset `v` (points) held to `most` either way, as RustGIS puts a mark no farther
/// (one past it, infinite too, at `most`); one cut, or not a number (drawn at none), is said.
fn held_offset(v: f64, most: f32, layer: &str, report: &mut Report) -> f32 {
    if v.is_nan() {
        // (Text that isn't a number, or infinite offsets both ways, whose sum isn't one.)
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedMarkOffset,
            "markers' offsets that aren't numbers, or infinite both ways so their sum isn't one, drawn at none",
        );
        return 0.0;
    }
    let kept = v.clamp(-f64::from(most), f64::from(most)) as f32;
    if (f64::from(kept) - v).abs() > 1e-3 {
        report.lost(
            layer,
            NoteKind::Approximated,
            LossCode::ApproximatedMarkOffset,
            "markers' offsets past the farthest RustGIS puts a mark, drawn at it",
        );
    }
    kept
}

/// A mark's offset number `v` as written, or none (0) for one that isn't a number (said); one not
/// written is none, unsaid.
fn offset_number(v: &str, layer: &str, report: &mut Report) -> f64 {
    let v = v.trim();
    if v.is_empty() {
        return 0.0;
    }
    // An infinite one is kept, for `held_offset` to hold at the farthest, as one past it.
    v.parse::<f64>().ok().filter(|v| !v.is_nan()).unwrap_or_else(|| held_offset(f64::NAN, 0.0, layer, report).into())
}

/// A mark's `offset` ("x,y" in its unit, not converted), each part as [`offset_number`]; a value
/// that isn't a pair is none, said.
fn offset_pair(p: &[(String, String)], layer: &str, report: &mut Report) -> (f64, f64) {
    match prop(p, "offset").map(str::trim) {
        None | Some("") => (0.0, 0.0),
        Some(o) => match o.split_once(',') {
            Some((x, y)) => (offset_number(x, layer, report), offset_number(y, layer, report)),
            None => (held_offset(f64::NAN, 0.0, layer, report).into(), 0.0),
        },
    }
}

/// An offset setting `k` (with its `k_unit`) of a symbol layer in points, not held: a mark's is
/// held with the rest of its offset ([`held_offset`]).
fn whole_offset(p: &[(String, String)], k: &str, reference: Option<f64>, layer: &str, report: &mut Report) -> f64 {
    let v = offset_number(prop(p, k).unwrap_or_default(), layer, report);
    // (Infinite: held where it adds up, as past the farthest.)
    if v == 0.0 {
        return 0.0;
    }
    let unit = prop(p, &format!("{k}_unit")).or(prop(p, SYMBOL_UNIT));
    super::in_points(v, unit, reference, layer, report)
}

/// Whether `node`'s image path (`name`) is set by a field or an expression.
fn name_from_expression(node: Node) -> bool {
    active_properties(node).iter().any(|(name, _)| *name == "name")
}

/// The data-defined properties switched on in `node`'s own `data_defined_properties`, by name.
fn active_properties<'a, 'i>(node: Node<'a, 'i>) -> Vec<(&'a str, Node<'a, 'i>)> {
    active_properties_in(node, "data_defined_properties")
}

/// The data-defined properties switched on in `node`'s own `tag` (`data_defined_properties` of a
/// symbol, `dd_properties` of label settings), by name.
pub(super) fn active_properties_in<'a, 'i>(node: Node<'a, 'i>, tag: &str) -> Vec<(&'a str, Node<'a, 'i>)> {
    let Some(dd) = node.children().find(|c| c.has_tag_name(tag)) else { return Vec::new() };
    let mut out = Vec::new();
    for props in dd.descendants().filter(|o| o.has_tag_name("Option") && o.attribute("name") == Some("properties")) {
        for p in props.children().filter(|c| c.has_tag_name("Option")).take(64) {
            let on = p.children().any(|a| a.attribute("name") == Some("active") && a.attribute("value") == Some("true"));
            if let (true, Some(name)) = (on, p.attribute("name")) {
                out.push((name, p));
            }
        }
    }
    out
}

/// A data-defined property's expression: a field's (`type` 2) quoted, its name as written, or the
/// expression's own (`type` 3), through its assistant ([`assisted`]); `None` for a fixed value, an
/// assistant that isn't read (a colour ramp's) or text too long to read.
pub(super) fn property_text(property: Node) -> Option<String> {
    property_text_within(property, rustgis_data::query::MAX_LEN - 32)
}

fn property_text_within(property: Node, max: usize) -> Option<String> {
    let named = |name: &str| {
        property.children().find(|c| c.has_tag_name("Option") && c.attribute("name") == Some(name)).and_then(|o| o.attribute("value"))
    };
    let text = match named("type").map(str::trim) {
        Some("2") => format!("\"{}\"", named("field")?.replace('"', "\"\"")),
        Some("3") => super::expr::rustgis_scales(named("expression")?.trim()),
        _ => return None,
    };
    let text = Some(text).filter(|t| !t.is_empty() && t != "\"\"")?;
    let text = if transformer(property).is_some() { assisted(&text, &Assistant::of(property)?) } else { text };
    Some(text).filter(|t| t.chars().count() <= max)
}

/// A data-defined property's assistant (QGIS's `transformer`), where it has one.
fn transformer<'a, 'i>(property: Node<'a, 'i>) -> Option<Node<'a, 'i>> {
    property.children().find(|c| c.has_tag_name("Option") && c.attribute("name") == Some("transformer"))
}

/// Said of a setting whose assistant bends its values by a curve drawn by hand.
pub(super) const CURVED: &str = "assistants' curves drawn by hand, whose values are read without the curve";

/// Whether `property`'s assistant is read but for a curve drawn by hand ([`CURVED`]).
pub(super) fn curved(property: Node) -> bool {
    Assistant::of(property).is_some_and(|a| a.curved)
}

/// QGIS's size or number assistant: values from `min` to `max` as `from` to `to`, along a power
/// curve, and `null` for a feature of no value, in the setting's unit.
struct Assistant {
    min: f64,
    max: f64,
    from: f64,
    to: f64,
    null: f64,
    exponent: f64,
    /// A curve drawn by hand bends the values too.
    curved: bool,
}

/// The widest range of values QGIS takes for none, giving every value the first size.
pub(super) const NO_RANGE: f64 = 4.0 * f64::EPSILON;

impl Assistant {
    /// Whether `max` is above `min` by more than QGIS takes for none.
    fn ranges(&self) -> bool {
        self.max - self.min > NO_RANGE
    }

    /// `property`'s assistant: `None` where it has none, a colour ramp's, or one whose numbers
    /// don't read.
    fn of(property: Node) -> Option<Assistant> {
        let t = transformer(property)?;
        let option = |n: Node<'_, '_>, name: &str| -> Option<String> {
            n.children().find(|c| c.has_tag_name("Option") && c.attribute("name") == Some(name))?.attribute("value").map(str::to_string)
        };
        let d = t.children().find(|c| c.has_tag_name("Option") && c.attribute("name") == Some("d"))?;
        let number = |name: &str| option(d, name)?.trim().parse::<f64>().ok().filter(|v| v.is_finite());
        // (One not written is 1, as QGIS reads it.)
        let exponent = || if option(d, "exponent").is_some() { number("exponent") } else { Some(1.0) };
        // (0 a number's, 1 a size's, 2 a colour ramp's.)
        let (from, to, null, exponent) = match option(t, "t")?.trim() {
            "0" => ("minOutput", "maxOutput", "nullOutput", exponent()?),
            "1" => {
                // Only a linear one leaves its exponent alone: QGIS scales by area or Flannery's with
                // the exponent written, whatever the kind's own.
                let exponent = if option(d, "scaleType")?.trim() == "0" { 1.0 } else { exponent()? };
                ("minSize", "maxSize", "nullSize", exponent)
            }
            _ => return None,
        };
        let curve = d.children().find(|c| c.has_tag_name("Option") && c.attribute("name") == Some("curve"));
        // Straight: each point on the diagonal, and its ends at 0 and 1, past which QGIS holds the
        // end points' values; or fewer than two values on an axis, which QGIS doesn't bend by.
        let straight = |c: Node<'_, '_>| {
            let axis = |name: &str| -> Option<Vec<f64>> {
                option(c, name)?.split(',').filter(|v| !v.trim().is_empty()).map(|v| v.trim().parse().ok()).collect()
            };
            let (Some(x), Some(y)) = (axis("x"), axis("y")) else { return false };
            let whole = || x.iter().any(|v| *v <= 0.0) && x.iter().any(|v| *v >= 1.0);
            x.len().min(y.len()) < 2 || (x == y && whole())
        };
        Some(Assistant {
            min: number("minValue")?,
            max: number("maxValue")?,
            from: number(from)?,
            to: number(to)?,
            null: number(null)?,
            exponent,
            curved: curve.is_some_and(|c| !straight(c)),
        })
    }

    /// The field and the assistant QGIS writes as the expression `text`, in numbers:
    /// `coalesce(scale_linear("field", min, max, from, to), null)` (`null` the size of a feature of
    /// no value, a number too), or `scale_polynomial`
    /// (in styles RustGIS writes, `scale_exp`, its older name) with an exponent. `None` for any other.
    fn written(text: &str) -> Option<(String, Assistant)> {
        let (of, a) = Assistant::written_over(text)?;
        // The field's name, a double quote in it doubled.
        let name = of.strip_prefix('"')?.strip_suffix('"')?;
        (!name.replace("\"\"", "").contains('"')).then(|| (name.replace("\"\"", "\""), a))
    }

    /// [`Assistant::written`] over any expression, given as it is written: `scale_linear(of, …)`.
    fn written_over(text: &str) -> Option<(&str, Assistant)> {
        let body = unwrapped(text).strip_prefix("coalesce(")?.strip_suffix(')')?;
        if !enclosed(body) {
            return None;
        }
        let (scaled, null) = body.rsplit_once(',')?;
        let (scale, inside) = scaled.trim().strip_suffix(')')?.split_once('(')?;
        if !enclosed(inside) {
            return None;
        }
        let number = |v: &str| v.trim().parse::<f64>().ok().filter(|v| v.is_finite());
        // The numbers are the last ones: what is scaled may hold commas of its own.
        let (rest, exponent) = match scale.trim() {
            "scale_linear" => (inside, 1.0),
            "scale_polynomial" | "scale_exp" => inside.rsplit_once(',').and_then(|(rest, n)| Some((rest, number(n)?)))?,
            _ => return None,
        };
        let mut ends = rest.rsplitn(5, ',');
        let mut next = || number(ends.next()?);
        let (to, from, max, min) = (next()?, next()?, next()?, next()?);
        let of = unwrapped(ends.next()?);
        (!of.is_empty()).then_some((of, Assistant { min, max, from, to, null: number(null)?, exponent, curved: false }))
    }

    /// Whether `other` is this one, its numbers written to six digits.
    fn alike(&self, other: &Assistant) -> bool {
        !self.curved && self.numbers().iter().zip(other.numbers()).all(|(a, b)| (a - b).abs() <= 1e-5 * a.abs().max(b.abs()))
    }

    fn numbers(&self) -> [f64; 6] {
        [self.min, self.max, self.from, self.to, self.null, self.exponent]
    }

    /// The assistant with each size it gives `k` times as large.
    fn times(self, k: f64) -> Assistant {
        Assistant { from: self.from * k, to: self.to * k, null: self.null * k, ..self }
    }
}

/// The value of a property's option `name`.
fn option<'a>(property: Node<'a, '_>, name: &str) -> Option<&'a str> {
    property.children().find(|c| c.has_tag_name("Option") && c.attribute("name") == Some(name))?.attribute("value")
}

/// The expression `text` through the assistant `a`, as RustGIS's scale functions give it. With no
/// range (`max` not above `min`), QGIS gives every value the first size, whatever the exponent.
/// Only a null takes the assistant's size for none: a value that isn't a number gives null, which
/// leaves the symbol's own setting, as in QGIS.
fn assisted(text: &str, a: &Assistant) -> String {
    let (max, to, exponent) = if a.ranges() { (a.max, a.to, a.exponent) } else { (a.min, a.from, 1.0) };
    let ends = format!("{}, {max}, {}, {to}", a.min, a.from);
    let scaled = if exponent == 1.0 { format!("scale_linear({text}, {ends})") } else { format!("scale_exp({text}, {ends}, {exponent})") };
    format!("CASE WHEN ({text}) IS NULL THEN {} ELSE {scaled} END", a.null)
}

/// `v` of a symbol sized `whole` as the part of it QGIS writes in a layer's expressions: to six
/// digits.
pub(super) fn share(v: f32, whole: f32) -> f64 {
    let part = f64::from(v) / f64::from(whole);
    format!("{part:.5e}").parse().unwrap_or(part)
}

/// A property's expression as it is written.
fn expression<'a>(property: Node<'a, '_>) -> Option<&'a str> {
    option(property, "expression").map(str::trim)
}

/// `N*(inner)` as `N` and `inner`, as QGIS writes a part of a symbol's size.
fn part_of(text: &str) -> Option<(f64, &str)> {
    let (n, rest) = text.trim().split_once("*(")?;
    let inner = rest.strip_suffix(')')?;
    if !enclosed(inner) {
        return None;
    }
    Some((n.trim().parse::<f64>().ok().filter(|n| n.is_finite())?, inner))
}

/// The symbol's whole size in a layer's size expression `text`, `part` of it as QGIS writes it
/// (`0.5*(size)`): `None` where it isn't one.
fn whole_size(text: &str, part: f64) -> Option<&str> {
    part_of(text)
        .filter(|(n, inner)| (if part == 0.0 { *n == 0.0 } else { (n / part - 1.0).abs() < 1e-4 }) && !inner.trim().is_empty())
        .map(|(_, inner)| inner)
}

/// How data sizes a marker layer, against the layer's own size: `of` times `by`, through an assistant
/// where it has one (its sizes against the layer's own too). Layers alike in it scale together.
struct Sizing {
    of: String,
    by: f64,
    assistant: Option<Assistant>,
    /// A layer of no size that stays so, whatever the data.
    none: bool,
}

impl Sizing {
    /// The size `property` of a layer (its settings `p`) of `own` points, in a symbol of `largest`:
    /// `None` where it isn't read.
    fn of(property: Node, p: &[(String, String)], own: f32, largest: f32, reference: Option<f64>, layer: &str) -> Option<Sizing> {
        let unit = prop(p, "size_unit").or(prop(p, SYMBOL_UNIT));
        let k = super::in_points(1.0, unit, reference, layer, &mut Report::default());
        let against = |own: f32| Some(k / f64::from(own)).filter(|by| by.is_finite());
        if let Some(a) = Assistant::of(property) {
            let of = match option(property, "type").map(str::trim) {
                Some("2") => {
                    let field = option(property, "field").filter(|f| f.chars().count() <= rustgis_data::query::MAX_LEN)?;
                    format!("\"{}\"", field.replace('"', "\"\""))
                }
                Some("3") => {
                    let expr = expression(property).filter(|e| e.chars().count() <= rustgis_data::query::MAX_LEN + 64)?;
                    canonical_of(&super::expr::rustgis_scales(expr))
                }
                _ => return None,
            };
            return Some(Sizing { of, by: 1.0, assistant: Some(a.times(against(own)?)), none: false });
        }
        let text = property_text_within(property, rustgis_data::query::MAX_LEN + 64)?;
        // A share of none, as QGIS writes a layer of no size: of the symbol's size all the same.
        let none = own == 0.0 && whole_size(&text, 0.0).is_some();
        let (mut of, mut by) = if none { (whole_size(&text, 0.0)?, against(largest)?) } else { (text.trim(), against(own)?) };
        loop {
            of = unwrapped(of);
            let Some((n, inner)) = factored(of) else { break };
            let next = by * n;
            if !next.is_finite() {
                return None;
            }
            (of, by) = (inner, next);
        }
        Some(match Assistant::written_over(of) {
            Some((of, a)) => Sizing { of: canonical_of(of), by: 1.0, assistant: Some(a.times(by)), none },
            None => Sizing { of: canonical_of(of), by, assistant: None, none },
        })
    }

    /// Whether this layer scales as `taken`'s does, to the digits the shares are written with.
    fn alike(&self, taken: &Sizing) -> bool {
        let near = |a: f64, b: f64| (a - b).abs() <= 1e-4 * a.abs().max(b.abs());
        self.none
            || self.of == taken.of
                && near(self.by, taken.by)
                && match (&self.assistant, &taken.assistant) {
                    (None, None) => true,
                    // A hand-drawn curve on the taken layer is already reported as ignored; a curve
                    // on a lower layer alone is a mismatch.
                    (Some(a), Some(b)) => (b.curved || !a.curved) && a.numbers().into_iter().zip(b.numbers()).all(|(a, b)| near(a, b)),
                    _ => false,
                }
    }
}

/// Whether a marker layer's offset by expression (`shifts`) only scales the offset it has (its
/// settings `p`) with its own size by expression (`sizes`), as QGIS writes both for a symbol whose
/// largest layer is `largest` points, sized as a whole.
fn scales_with_size(shifts: Node, sizes: Node, p: &[(String, String)], largest: f32, reference: Option<f64>, layer: &str) -> bool {
    let unread = &mut Report::default();
    let unit = |k: &str| prop(p, k).or(prop(p, SYMBOL_UNIT));
    if !largest.is_finite() || largest <= 0.0 || transformer(shifts).is_some() || unit("offset_unit") != unit("size_unit") {
        return false;
    }
    // The share of the symbol's size this layer's is.
    let own = size(p, "size", reference, layer, unread).unwrap_or(2.0 * 96.0 / 25.4);
    let part = f64::from(own / largest);
    let is_largest = (part - 1.0).abs() < 1e-4;
    // (In the settings' unit, as the parts are.)
    let largest = f64::from(largest) / super::in_points(1.0, unit("size_unit"), reference, layer, unread);
    let Some((x, y)) = expression(shifts).and_then(|e| e.split_once("|| ',' ||")) else { return false };
    let offset = offset_pair(p, layer, unread);
    // The size both parts are of, where each gives the offset at the symbol's own size.
    let of = |text: &str, had: f64| -> Option<Option<String>> {
        let text = text.trim();
        if text == "'0'" {
            return (had == 0.0).then_some(None);
        }
        let inner = text.strip_prefix("tostring(").or_else(|| text.strip_prefix("to_string("))?.strip_suffix(')')?;
        let (n, size) = part_of(inner)?;
        ((n * largest - had).abs() <= 1e-4 * had.abs()).then(|| Some(size.to_string()))
    };
    let size = match (of(x, offset.0), of(y, offset.1)) {
        (Some(Some(a)), Some(Some(b))) if a == b => a,
        (Some(Some(a)), Some(None)) | (Some(None), Some(Some(a))) => a,
        _ => return false,
    };
    match (Assistant::of(sizes), expression(sizes)) {
        // (Its numbers written to six digits in an expression.)
        (Some(a), _) => {
            is_largest && Assistant::written(&size).is_some_and(|(field, b)| option(sizes, "field") == Some(field.as_str()) && a.alike(&b))
        }
        (None, Some(e)) => transformer(sizes).is_none() && ((is_largest && e == size) || whole_size(e, part) == Some(size.as_str())),
        (None, None) => false,
    }
}

/// A data-defined size (or a line's width) by a field's range of values as RustGIS sizes by one
/// (its sizes turned into points by `k`), and the size of a feature of no value: `None` for any
/// expression, scaling or size RustGIS's doesn't take. The range is `property`'s assistant's, or the
/// one QGIS writes as the expression `text`.
fn size_range(property: Node, text: Option<&str>, k: f64) -> Option<(SizeBy, f64)> {
    let (field, a) = match text {
        Some(text) => Assistant::written(text)?,
        None => (
            option(property, "field").filter(|_| option(property, "type").map(str::trim) == Some("2"))?.to_string(),
            Assistant::of(property)?,
        ),
    };
    // (As long as a name may be: a longer one stays the expression, held to its length.)
    if field.is_empty() || field.len() > 256 || a.curved || !a.ranges() || !(a.max - a.min).is_finite() {
        return None;
    }
    let scaling = match a.exponent {
        0.5 => SizeScaling::Area,
        1.0 => SizeScaling::Radius,
        _ => return None,
    };
    let size = |v: f64| Some((v * k) as f32).filter(|v| (0.0..=MAX_SIZE).contains(v));
    let by = SizeBy { field, min: a.min, max: a.max, min_size: size(a.from)?, max_size: size(a.to)?, scaling, legend_values: Vec::new() };
    Some((by, a.null * k))
}

/// Takes the data-defined property `name` of a symbol layer (its settings `p`) of a `kind`
/// symbol into `by` when RustGIS draws it by expression: a marker's size and angle, the fill and
/// outline colours and the outline's (a line's) width, sizes turned from the layer's unit into
/// points. False for one it doesn't. A second symbol layer's for the same keeps the first's (noted).
/// A size or a line's width by a field's range of values goes to `ranged` too ([`size_range`]). `part`:
/// the share of its symbol's size a marker layer's is, which its size by expression may be written
/// as ([`whole_size`]): the whole's is taken then.
#[expect(clippy::too_many_arguments, reason = "one property, the symbol layer it is on, and the two places it goes")]
fn by_expression(
    kind: Option<&str>,
    name: &str,
    property: Node,
    p: Option<&[(String, String)]>,
    part: Option<f64>,
    reference: Option<f64>,
    by: &mut SymbolBy,
    ranged: &mut Option<(SizeBy, f64)>,
    layer: &str,
    report: &mut Report,
) -> bool {
    let (marker, fill, line) = (!matches!(kind, Some("fill" | "line")), kind == Some("fill"), kind == Some("line"));
    // A range QGIS writes as an expression, for a layer whose size is a part of the symbol's.
    let mut written: Option<String> = None;
    // Allow the export's millimetre factor through so `unscaled` can strip it before enforcing `MAX_LEN`.
    let Some(text) = property_text_within(property, rustgis_data::query::MAX_LEN + 64) else { return false };
    let text = match part.and_then(|part| whole_size(&text, part)) {
        Some(whole) => {
            written = Some(whole.to_string()).filter(|w| Assistant::written(w).is_some());
            // (RustGIS has the function by its older name.)
            if written.is_some() { whole.replacen("coalesce(scale_polynomial(", "coalesce(scale_exp(", 1) } else { whole.to_string() }
        }
        None => text,
    };
    let mut range = None;
    let mut sized = |key: &str, text: String, report: &mut Report| {
        let unit = p.and_then(|p| prop(p, &format!("{key}_unit")).or(prop(p, SYMBOL_UNIT)));
        let k = super::in_points(1.0, unit, reference, layer, report);
        range = size_range(property, written.as_deref(), k).filter(|_| key != "outline_width");
        if (k - 1.0).abs() < 1e-9 || !k.is_finite() {
            text
        } else {
            // An expression RustGIS's export turned into millimetres reads back as it was.
            unscaled(&text, k).unwrap_or_else(|| format!("({text}) * {}", (k * 1e6).round() / 1e6))
        }
    };
    let (slot, text) = match name {
        "size" if marker => (&mut by.size, sized("size", text, report)),
        "fillColor" if marker || fill => (&mut by.fill, text),
        "outlineColor" => (&mut by.stroke, text),
        "outlineWidth" if line => (&mut by.stroke_width, sized("line_width", text, report)),
        "outlineWidth" => (&mut by.stroke_width, sized("outline_width", text, report)),
        "angle" if marker => (&mut by.angle, text),
        _ => return false,
    };
    if text.chars().count() > rustgis_data::query::MAX_LEN {
        return false;
    }
    match slot {
        Some(had) if *had != text => {
            report.approximated(layer, "symbol layers with different data-defined settings, drawn with the first's")
        }
        Some(_) => {}
        None => {
            *slot = Some(text);
            if range.is_some() {
                *ranged = range;
            }
            if curved(property) {
                report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedQgisImport, CURVED);
            }
        }
    }
    true
}

/// `text` without the factor RustGIS writes a size expression into another unit with: `inner`
/// of `(inner) * f` where `f` undoes `k`, the unit's points; `None` for any other.
fn unscaled(text: &str, k: f64) -> Option<String> {
    let (inner, f) = text.strip_prefix('(')?.rsplit_once(") * ")?;
    let f: f64 = f.trim().parse().ok()?;
    ((f * k - 1.0).abs() < 1e-9 && enclosed(inner) && !inner.trim().is_empty()).then(|| inner.to_string())
}

/// A number times something in brackets or a quoted field, either first, as the number and the rest:
/// as QGIS (`0.5*(size)`), RustGIS (`(size) * 0.264583`) and people (`"size" * 0.5`) write a size.
fn factored(text: &str) -> Option<(f64, &str)> {
    let number = |n: &str| n.trim().parse::<f64>().ok().filter(|n| n.is_finite());
    let first = text.split_once('*').and_then(|(n, of)| Some((number(n)?, of)));
    let (n, of) = first.or_else(|| text.rsplit_once('*').and_then(|(of, n)| Some((number(n)?, of))))?;
    let of = of.trim();
    if let Some(inner) = of.strip_prefix('(').and_then(|of| of.strip_suffix(')')) {
        let inner = inner.trim();
        return (!inner.is_empty() && enclosed(inner)).then_some((n, inner));
    }
    let name = of.strip_prefix('"')?.strip_suffix('"')?;
    (!name.replace("\"\"", "").contains('"')).then_some((n, of))
}

/// Strips redundant outer parentheses around `text` in a single pass, preserving operator precedence.
fn unwrapped(text: &str) -> &str {
    let text = text.trim();
    if !text.starts_with('(') || !text.ends_with(')') {
        return text;
    }
    let mut opens = Vec::new();
    let mut pairs = Vec::new();
    let mut quote = None;
    for (i, c) in text.char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => opens.push(i),
            (None, ')') => {
                let Some(open) = opens.pop() else { return text };
                pairs.push((open, i));
            }
            _ => {}
        }
    }
    if quote.is_some() || !opens.is_empty() {
        return text;
    }
    let mut slice = text;
    let mut base = 0usize;
    for (open, close) in pairs.into_iter().rev() {
        let Some(rel_open) = open.checked_sub(base) else { break };
        let Some(rel_close) = close.checked_sub(base) else { break };
        if rel_open != 0 || rel_close + 1 != slice.len() {
            break;
        }
        let Some(inner) = slice.get(1..rel_close) else { break };
        let trimmed = inner.trim();
        if trimmed.is_empty() {
            break;
        }
        let lead = inner.len() - inner.trim_start().len();
        base += 1 + lead;
        slice = trimmed;
    }
    slice
}

/// Normalizes a sizing input expression for comparison: unwraps redundant outer parentheses and
/// quotes a simple bare field identifier (e.g. `v` -> `"v"`), leaving keywords as-is.
fn canonical_of(text: &str) -> String {
    let text = unwrapped(text);
    let bare = !text.is_empty()
        && text.bytes().enumerate().all(|(i, b)| b == b'_' || b.is_ascii_alphabetic() || (i > 0 && b.is_ascii_digit()))
        && !matches!(text.to_ascii_lowercase().as_str(), "true" | "false" | "null");
    if bare { format!("\"{text}\"") } else { text.to_string() }
}

/// Whether brackets put round `inner` are its own: open nowhere below 0 inside it. (Brackets in
/// quoted text and names don't count.)
fn enclosed(inner: &str) -> bool {
    let (mut depth, mut quote) = (0i32, None);
    for c in inner.chars() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '\'' | '"') => quote = Some(c),
            (None, '(') => depth += 1,
            (None, ')') => depth -= 1,
            _ => {}
        }
        if depth < 0 {
            return false;
        }
    }
    quote.is_none() && depth == 0
}

/// A data-defined angle that is a field's value (a field property, or the expression `"field"`,
/// `- "field"`): the rotation it gives. `None` for any other expression.
fn field_angle(property: Node) -> Option<MarkerRotation> {
    // (Through an assistant it isn't the field's own.)
    if transformer(property).is_some() {
        return None;
    }
    let named = |name: &str| {
        property.children().find(|c| c.has_tag_name("Option") && c.attribute("name") == Some(name)).and_then(|o| o.attribute("value"))
    };
    let field = |f: &str| Some(f.to_string()).filter(|f| !f.is_empty() && f.len() <= 256);
    match named("type").map(str::trim) {
        Some("2") => Some(MarkerRotation { field: field(named("field")?)?, counterclockwise: false }),
        Some("3") => {
            let e = named("expression")?.trim();
            let (minus, e) = match e.strip_prefix('-') {
                Some(rest) => (true, rest.trim()),
                None => (false, e),
            };
            let name = match e.strip_prefix('"').and_then(|e| e.strip_suffix('"')) {
                Some(quoted) if !quoted.contains('"') => quoted,
                Some(_) => return None,
                None if e.chars().all(|c| c.is_alphanumeric() || c == '_') => e,
                None => return None,
            };
            Some(MarkerRotation { field: field(name)?, counterclockwise: minus })
        }
        _ => None,
    }
}

/// A font marker's character (`chr`, of the family `font`) as a character marker: QGIS's `A` when
/// it has none, and the characters it saves escaped ([`unescape_chr`]) decoded. A
/// string of several draws its first (noted).
pub(super) fn font_char(p: &[(String, String)], layer: &str, report: &mut Report) -> Option<Marker> {
    let text = unescape_chr(prop(p, "chr").filter(|c| !c.is_empty()).unwrap_or("A"));
    let mut chars = text.chars();
    let ch = chars.next()?;
    if chars.next().is_some() {
        report.approximated(layer, "font markers of several characters, drawn as their first");
    }
    if prop(p, "font_style").is_some_and(|s| !s.trim().is_empty() && !s.trim().eq_ignore_ascii_case("regular")) {
        report.approximated(layer, "font marker styles (bold, italic and the like), drawn regular");
    }
    Some(Marker::Char(Glyph::new(ch, prop(p, "font").unwrap_or_default())))
}

/// `chr` as QGIS reads it: it saves some characters as their code between two `~!_#!#_!~`.
fn unescape_chr(chr: &str) -> String {
    const FIX: &str = "~!_#!#_!~";
    let (mut out, mut rest) = (String::new(), chr);
    while let Some(i) = rest.find(FIX) {
        let after = &rest[i + FIX.len()..];
        let digits = after.len() - after.trim_start_matches(|c: char| c.is_ascii_digit()).len();
        let code = after[..digits].parse::<u16>().ok().and_then(|n| char::from_u32(n.into()));
        match code {
            Some(c) if after[digits..].starts_with(FIX) => {
                out.push_str(&rest[..i]);
                out.push(c);
                rest = &after[digits + FIX.len()..];
            }
            _ => {
                out.push_str(&rest[..i + FIX.len()]);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

/// Whether a marker is anchored off its centre (`horizontal_anchor_point`,
/// `vertical_anchor_point`: 1 is the centre).
fn anchored(p: &[(String, String)]) -> bool {
    ["horizontal_anchor_point", "vertical_anchor_point"].iter().any(|k| prop(p, k).is_some_and(|v| v.trim() != "1"))
}

/// QGIS's simple marker shapes RustGIS has.
fn shape_of(name: &str) -> Option<Marker> {
    Some(match name {
        "circle" => Marker::Circle,
        "square" | "rectangle" => Marker::Square,
        "triangle" | "equilateral_triangle" => Marker::Triangle,
        "diamond" => Marker::Diamond,
        "star" | "regular_star" => Marker::Star,
        _ => return None,
    })
}

/// A light tint of `c`, standing in for a pattern of it.
fn tint(c: Rgba) -> Rgba {
    c.with_alpha((f32::from(c.a()) * 0.35).round() as u8)
}

fn pattern_name(class: &str) -> &'static str {
    match class {
        "LinePatternFill" => "line pattern",
        "PointPatternFill" => "point pattern",
        "SVGFill" => "SVG",
        "RasterFill" => "raster image",
        _ => "random marker",
    }
}

fn marker_name(class: &str) -> &'static str {
    match class {
        "EllipseMarker" => "ellipse",
        _ => "filled",
    }
}
