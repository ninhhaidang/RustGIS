//! A layer's labels written as QGIS's `<labeling>` (#882 piece 14a-3), as the importer reads them
//! back: the Default class alone as simple labels, else each class a rule of rule-based labels
//! (its SQL clause its filter, the classes first and the Default class last, as RustGIS places
//! them); each class's text (a field or an expression), font, size, colour, weight, slant and
//! letter spacing, its halo as QGIS's buffer, its background as a rectangle, its wrapping and how
//! its lines line up, its placement, offset, distance from its line, repeat and overrun, its
//! weight as QGIS's label priority, its scale range, and its size, colour and angle by
//! expression. What QGIS has no setting for, or a style written by RustGIS doesn't hold yet, is
//! said with its loss code.
//!
//! Lengths are written in typographic points (QGIS's `Point`), as RustGIS's label sizes are.

use std::fmt::Write as _;

use rustgis_data::GeometryType;

use super::{Said, color, esc, num, say_control};
use crate::Layer;
use crate::layout::TextAlign;
use crate::symbology::{DEFAULT_LABEL_CLEARANCE, LabelBackground, LabelClass, LabelPlacement, auto_halo, label_overrun};

/// Pixels per typographic point at which RustGIS draws label sizes, halos and default overruns.
const LABEL_PX_PER_PT: f64 = 1.33;

/// How far RustGIS's halo reaches when its class sets no width (points): the 1.2 pixels a point
/// it draws round each letter, as a width.
const DRAWN_HALO: f64 = 1.2 / LABEL_PX_PER_PT;

/// QGIS's own name for the system's sans-serif, the family its labels are in until set.
const QGIS_SANS: &str = "Sans Serif";

/// Whether `layer`'s labels are set up: a class with text to label with, on or off.
pub(super) fn set_up(layer: &Layer) -> bool {
    layer.labels.in_order().any(has_text)
}

fn has_text(c: &LabelClass) -> bool {
    !c.field.trim().is_empty() || c.by.text.as_deref().is_some_and(|t| !t.trim().is_empty())
}

/// `layer`'s labels as QGIS's `<labeling>`, each line two spaces in, when they are set up; false,
/// stopped, once the text passes `most` bytes.
pub(super) fn labeling(out: &mut String, layer: &Layer, g: GeometryType, said: &mut Said, most: usize) -> bool {
    if !set_up(layer) {
        return true;
    }
    let l = &layer.labels;
    say_layer(layer, said);
    let clause = |c: &LabelClass| c.where_.as_deref().map(str::trim).filter(|w| !w.is_empty()).map(str::to_string);
    // The Default class alone, on and taking every feature: QGIS's simple labels.
    if l.classes.is_empty() && l.default.visible && clause(&l.default).is_none() {
        out.push_str("  <labeling type=\"simple\">\n");
        settings(out, "    ", layer, &l.default, g, said);
        out.push_str("  </labeling>\n");
        return out.len() <= most;
    }
    out.push_str("  <labeling type=\"rule-based\">\n");
    out.push_str("    <rules key=\"{00000000-0000-0000-0000-000000000000}\">\n");
    // Classes first and the Default class last, the order RustGIS places them in; one without
    // text labels nothing, in QGIS too.
    for (i, c) in l.in_order().enumerate().filter(|(_, c)| has_text(c)) {
        if out.len() > most {
            return false;
        }
        say_control(&c.name, said);
        let filter = clause(c).map_or_else(String::new, |w| {
            if crate::qgis::to_sql(&w).as_deref() != Some(w.as_str()) {
                said.approximated(format!(
                    "its label class \"{}\" by the clause `{}`, written as RustGIS has it, which QGIS may read otherwise",
                    c.name,
                    crate::qgis::quoted_expression(&w)
                ));
            }
            say_control(&w, said);
            format!(" filter=\"{}\"", esc(&w))
        });
        let _ = writeln!(
            out,
            "      <rule key=\"{{00000000-0000-0000-0000-{:012}}}\" description=\"{}\"{filter}{}>",
            i + 1,
            esc(&c.name),
            if c.visible { "" } else { " active=\"0\"" }
        );
        settings(out, "        ", layer, c, g, said);
        out.push_str("      </rule>\n");
    }
    out.push_str("    </rules>\n");
    out.push_str("  </labeling>\n");
    out.len() <= most
}

/// What of the layer's labels as a whole a style doesn't hold, each said.
fn say_layer(layer: &Layer, said: &mut Said) {
    let l = &layer.labels;
    if l.obstacle_weight > 0 {
        said.approximated(
            "how much its labels keep off its features, written as QGIS's obstacle weight, which QGIS weighs against each label's cost rather than its weight",
        );
    }
}

/// One class's QGIS label `<settings>`, each line after `pad`.
fn settings(out: &mut String, pad: &str, layer: &Layer, c: &LabelClass, g: GeometryType, said: &mut Said) {
    say_class(c, g, said);
    let _ = writeln!(out, "{pad}<settings calloutType=\"simple\">");
    text_style(out, pad, c, said);
    // Its lines: wrapped at a character or a length, lined up as the class has them.
    let align = match c.line_align {
        TextAlign::Left => 0,
        TextAlign::Center => 1,
        TextAlign::Right => 2,
    };
    let wrap = c.wrap_char.as_deref().unwrap_or_default();
    say_control(wrap, said);
    let _ = writeln!(
        out,
        "{pad}  <text-format wrapChar=\"{}\" autoWrapLength=\"{}\" useMaxLineLengthForAutoWrap=\"1\" multilineAlign=\"{align}\"/>",
        esc(wrap),
        c.wrap_length
    );
    placement(out, pad, c, g, said);
    // Within its scale range: RustGIS's scales are QGIS's times `QGIS_SCALE`.
    let scale = |s: Option<f64>| s.map_or_else(|| "0".to_string(), |s| num(s / super::QGIS_SCALE));
    let scaled = c.min_scale.is_some() || c.max_scale.is_some();
    // The layer's features an obstacle to labels only when it says so (RustGIS's default is none);
    // its weight of 0 to 10 as QGIS's factor of 0 to 2.
    let w = layer.labels.obstacle_weight;
    let _ = writeln!(
        out,
        "{pad}  <rendering drawLabels=\"1\" scaleVisibility=\"{}\" scaleMin=\"{}\" scaleMax=\"{}\" obstacle=\"{}\" obstacleFactor=\"{}\" obstacleType=\"1\" upsidedownLabels=\"0\" mergeLines=\"0\" zIndex=\"0\"/>",
        u8::from(scaled),
        scale(c.min_scale),
        scale(c.max_scale),
        u8::from(w > 0),
        num(f64::from(w) / 5.0),
    );
    let mut by: Vec<(&str, &str)> = Vec::new();
    for (name, what, e) in [
        ("Size", "sizes", c.by.size.as_deref()),
        ("Color", "colours", c.by.color.as_deref()),
        ("LabelRotation", "angles", c.by.angle.as_deref()),
    ] {
        if let Some(e) = e.map(str::trim).filter(|e| !e.is_empty()) {
            expression(e, &format!("label {what} by the expression"), said);
            by.push((name, e));
        }
    }
    super::outer::properties(out, &format!("{pad}  "), "dd_properties", &by);
    let _ = writeln!(out, "{pad}</settings>");
}

/// Says `e` (the `what` named) may read otherwise in QGIS when it isn't a clause both read alike.
fn expression(e: &str, what: &str, said: &mut Said) {
    if crate::qgis::to_sql(e).as_deref() != Some(e.trim()) {
        said.approximated(format!(
            "its {what} `{}`, written as RustGIS has it, which QGIS may read otherwise",
            crate::qgis::quoted_expression(e)
        ));
    }
    say_control(e, said);
}

/// The class's `<text-style>`: its text, font, size, colour, weight and slant, letter spacing, halo
/// and background.
fn text_style(out: &mut String, pad: &str, c: &LabelClass, said: &mut Said) {
    // Its text: a field's, else its expression's.
    let (field, expr) = match c.by.text.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
        Some(t) => {
            expression(t, "label text by the expression", said);
            (t.to_string(), 1)
        }
        None => {
            say_control(&c.field, said);
            (c.field.clone(), 0)
        }
    };
    // None: RustGIS's own label font, a sans-serif, written as QGIS's own default family (an empty
    // one QGIS draws in whatever font its system gives first, a serif on some).
    let font = c.font.as_deref().unwrap_or(QGIS_SANS);
    say_control(font, said);
    let _ = writeln!(
        out,
        "{pad}  <text-style fieldName=\"{}\" isExpression=\"{expr}\" fontFamily=\"{}\" namedStyle=\"\" fontSize=\"{}\" fontSizeUnit=\"Point\" fontWeight=\"{}\" fontItalic=\"{}\" fontLetterSpacing=\"{}\" textColor=\"{}\" textOpacity=\"1\" allowHtml=\"0\" capitalization=\"0\" multilineHeight=\"1\" blendMode=\"0\">",
        esc(&field),
        esc(font),
        num(f64::from(c.size)),
        if c.bold { 700 } else { 400 },
        u8::from(c.italic),
        num(f64::from(c.spacing)),
        color(c.color),
    );
    // Its halo as QGIS's buffer: its own colour, else the one RustGIS picks to stand out from the
    // text's colour; its own width, else as far as RustGIS draws one.
    let halo = c.halo_color.unwrap_or_else(|| auto_halo(c.color));
    let width = c.halo_width.map_or(DRAWN_HALO, f64::from);
    let _ = writeln!(
        out,
        "{pad}    <text-buffer bufferDraw=\"{}\" bufferColor=\"{}\" bufferOpacity=\"1\" bufferSize=\"{}\" bufferSizeUnits=\"Point\" bufferJoinStyle=\"128\" bufferNoFill=\"1\" bufferBlendMode=\"0\"/>",
        u8::from(c.halo),
        color(halo),
        num(width),
    );
    if let Some(b) = &c.background {
        background(out, pad, b);
    }
    let _ = writeln!(out, "{pad}  </text-style>");
}

/// A rectangle behind the text, grown by its padding, its corners rounded, filled and outlined by
/// its fill symbol.
fn background(out: &mut String, pad: &str, b: &LabelBackground) {
    let [x, y] = b.padding.map(f64::from);
    let stroke = b.stroke.filter(|_| b.stroke_width > 0.0);
    let _ = writeln!(
        out,
        "{pad}    <background shapeDraw=\"1\" shapeType=\"0\" shapeSizeType=\"0\" shapeSizeUnit=\"Point\" shapeSizeX=\"{}\" shapeSizeY=\"{}\" shapeRadiiUnit=\"Point\" shapeRadiiX=\"{r}\" shapeRadiiY=\"{r}\" shapeOpacity=\"1\" shapeOffsetX=\"0\" shapeOffsetY=\"0\" shapeRotation=\"0\" shapeRotationType=\"0\" shapeBlendMode=\"0\" shapeJoinStyle=\"64\" shapeFillColor=\"{}\" shapeBorderColor=\"{}\" shapeBorderWidth=\"{}\" shapeBorderWidthUnit=\"Point\">",
        num(x),
        num(y),
        color(b.fill.unwrap_or(crate::Rgba::new(0, 0, 0, 0))),
        color(stroke.unwrap_or(crate::Rgba::new(0, 0, 0, 0))),
        num(f64::from(b.stroke_width)),
        r = num(f64::from(b.radius)),
    );
    let _ = writeln!(out, "{pad}      <symbol type=\"fill\" name=\"fillSymbol\" alpha=\"1\" clip_to_extent=\"1\" force_rhr=\"0\">");
    let _ = writeln!(out, "{pad}        <layer class=\"SimpleFill\" enabled=\"1\" locked=\"0\" pass=\"0\">");
    let _ = writeln!(out, "{pad}          <Option type=\"Map\">");
    let options = [
        ("color", color(b.fill.unwrap_or(crate::Rgba::new(0, 0, 0, 0)))),
        ("style", if b.fill.is_some() { "solid" } else { "no" }.to_string()),
        ("outline_color", color(stroke.unwrap_or(crate::Rgba::new(0, 0, 0, 0)))),
        ("outline_style", if stroke.is_some() { "solid" } else { "no" }.to_string()),
        ("outline_width", num(f64::from(b.stroke_width))),
        ("outline_width_unit", "Point".to_string()),
        ("joinstyle", "miter".to_string()),
    ];
    for (k, v) in options {
        let _ = writeln!(out, "{pad}            <Option name=\"{k}\" type=\"QString\" value=\"{}\"/>", esc(&v));
    }
    let _ = writeln!(out, "{pad}          </Option>");
    let _ = writeln!(out, "{pad}        </layer>");
    let _ = writeln!(out, "{pad}      </symbol>");
    let _ = writeln!(out, "{pad}    </background>");
}

/// The class's `<placement>`: QGIS's placement for how RustGIS places it on `g`'s features, its
/// offset, its distance from its line, its repeat and overrun along a line, and its weight as
/// QGIS's priority.
fn placement(out: &mut String, pad: &str, c: &LabelClass, g: GeometryType, said: &mut Said) {
    use LabelPlacement as P;
    // QGIS's quadrant round the point the label is offset from.
    let quad = |p: P| match p {
        P::AboveLeft => 0,
        P::Above => 1,
        P::AboveRight => 2,
        P::Left => 3,
        P::Right => 5,
        P::BelowLeft => 6,
        P::Below => 7,
        P::BelowRight => 8,
        _ => 4,
    };
    let along = c.placement.along_line() && g == GeometryType::Polyline;
    // (QGIS's: 1 offset from the point, 2 along a line, 3 curved, 4 horizontal, 6 at the first of
    // its positions round the point that has room.)
    let (code, q) = match (g, c.placement) {
        (GeometryType::Polyline, P::Parallel) => (2, 4),
        (GeometryType::Polyline, P::Curved) => (3, 4),
        // A line's label centred on its middle (Perpendicular, a point's placement, labels a line
        // as Automatic).
        (GeometryType::Polyline, P::Auto | P::Center | P::Perpendicular) => (4, 4),
        // A line's label set off its middle: QGIS's line labels sit on the line.
        (GeometryType::Polyline, p) => {
            said.approximated(format!("labels {} their lines' middles, written centred on them", beside(p)));
            (4, 4)
        }
        // A point's labels, Automatic (along a line or turned to one too): centred above it, as
        // QGIS's cartographic placement with its top as the only position (its "round the point"
        // puts them above and right).
        (GeometryType::Point, P::Auto | P::Parallel | P::Curved | P::Perpendicular) => (6, 4),
        // A polygon's labels along a line are centred, as Automatic.
        (_, P::Auto | P::Center | P::Parallel) => (1, 4),
        (_, P::Curved) => {
            said.approximated("polygon labels curved along their centre lines, written centred");
            (1, 4)
        }
        (_, p) => (1, quad(p)),
    };
    if c.placement == P::Perpendicular && g == GeometryType::Point && c.square_to.is_some() {
        said.dropped("labels turned square to the nearest line of another layer, which QGIS has no setting for, written as Automatic");
    }
    // Its offset: QGIS offsets only the labels it offsets from a point.
    let [x, y] = c.offset.map(f64::from);
    let offset = code == 1 && (x != 0.0 || y != 0.0);
    if !offset && (x != 0.0 || y != 0.0) {
        said.approximated("label offsets of labels QGIS doesn't offset (round points, and along or on lines), left out");
    }
    let (x, y) = if offset { (x, y) } else { (0.0, 0.0) };
    // Its distance from its line, along it: above or below it as the text reads (QGIS's flags:
    // 1 on the line, 2 above it, 4 below it, with 8 = MapOrientation so right-to-left lines keep
    // the same side), on it at 0.
    // (RustGIS uses the distance, repeat and overrun only along a line: elsewhere they draw
    // nothing, and are written as none.)
    let d = if along { f64::from(c.line_offset) } else { 0.0 };
    let flags = if d > 0.0 {
        8 | 2
    } else if d < 0.0 {
        8 | 4
    } else {
        1
    };
    let repeat = c.repeat.filter(|_| along).map_or(0.0, f64::from);
    // Unset along a line, RustGIS lets a label run `c.size` pixels (`c.size / 1.33` points, about
    // three quarters of its text size) past each end; QGIS's 0 means no overrun.
    let overrun =
        if along { f64::from(c.overrun.unwrap_or_else(|| label_overrun(f64::from(c.size) / LABEL_PX_PER_PT).unwrap_or(0.0))) } else { 0.0 };
    let _ = writeln!(
        out,
        "{pad}  <placement placement=\"{code}\" quadOffset=\"{q}\" offsetType=\"{}\" xOffset=\"{}\" yOffset=\"{}\" offsetUnits=\"Point\" dist=\"{}\" distUnits=\"Point\" placementFlags=\"{flags}\" repeatDistance=\"{}\" repeatDistanceUnits=\"Point\" overrunDistance=\"{}\" overrunDistanceUnit=\"Point\" priority=\"{}\" predefinedPositionOrder=\"T\" overlapHandling=\"PreventOverlap\"/>",
        // Round the point, from its symbol's edge, as RustGIS sets a label above its marker.
        u8::from(code == 6),
        num(x),
        num(y),
        num(d.abs()),
        num(repeat),
        num(overrun),
        c.weight,
    );
}

/// `p`'s side of a line's middle, as said.
fn beside(p: LabelPlacement) -> &'static str {
    match p {
        LabelPlacement::Above => "above",
        LabelPlacement::Below => "below",
        LabelPlacement::Left => "left of",
        LabelPlacement::Right => "right of",
        LabelPlacement::AboveLeft => "above and left of",
        LabelPlacement::AboveRight => "above and right of",
        LabelPlacement::BelowLeft => "below and left of",
        _ => "below and right of",
    }
}

/// What of class `c`'s settings a style doesn't hold, each said.
fn say_class(c: &LabelClass, g: GeometryType, said: &mut Said) {
    // QGIS has no setting for these.
    let mut none: Vec<&str> = Vec::new();
    if c.closest.is_some() || c.farthest.is_some() {
        none.push("viewing distances");
    }
    if c.stack {
        none.push("two lines tried where one doesn't fit");
    }
    if c.min_size.is_some() {
        none.push("smaller sizes tried where a label doesn't fit");
    }
    if c.priority.is_some() {
        none.push("an order by expression");
    }
    if c.clearance != DEFAULT_LABEL_CLEARANCE {
        none.push("room kept round each label");
    }
    if c.remove_duplicates.is_some() {
        none.push("duplicates left out");
    }
    if c.repel.is_some() {
        none.push("crowded labels moved apart");
    }
    if c.guide.is_some() {
        none.push("labels curved along another layer's lines");
    }
    if !c.fit.is_off() || !c.abbreviations.is_empty() || c.stretch.is_some() {
        none.push("names fitted to their lines (abbreviated, set or spread)");
    }
    if c.other_positions {
        match g {
            GeometryType::Polyline if c.placement.along_line() && c.repeat.is_none() => {
                none.push("other places tried along a line");
            }
            GeometryType::Polygon if c.places_inside_polygons() => {
                none.push("other places tried inside a polygon");
            }
            _ => {}
        }
    }
    if c.slide {
        none.push("labels that slide along their lines when dragged");
    }
    if !none.is_empty() {
        said.dropped(format!("its label settings QGIS has no setting for ({})", none.join(", ")));
    }
    // QGIS has these, but a style written by RustGIS doesn't hold them yet.
    let mut yet: Vec<&str> = Vec::new();
    if c.other_positions && g == GeometryType::Point {
        yet.push("other places tried round a point");
    }
    if c.show_all {
        yet.push("every label drawn where they crowd");
    }
    if c.callout.is_some() || c.callout_from.is_some() {
        yet.push("callouts");
    }
    if !yet.is_empty() {
        said.dropped(format!("its label settings {}, which a QGIS style written by RustGIS doesn't hold yet", yet.join(", ")));
    }
    if !c.moved.is_empty() {
        said.dropped("its labels moved by hand, which QGIS keeps in the layer's auxiliary storage rather than in its style");
    }
    if c.by.color.is_some() && c.halo && c.halo_color.is_none() {
        said.approximated(
            "halos in a colour that stands out from each label's own colour, written in the one that stands out from the class's colour",
        );
    }
}
