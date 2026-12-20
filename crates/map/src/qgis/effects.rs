//! QGIS paint effects (`<effect>` under a renderer or a symbol layer) as a layer's drop shadow and
//! outer glow (#882 piece 9a): what RustGIS draws of them (#3734). QGIS draws the effects of a
//! stack in its order, each over the last; the source (the symbols themselves) only where the
//! stack has a `drawSource`.

use roxmltree::Node;

use rustgis_data::loss::LossCode;

use super::{NoteKind, Report, child, color, in_points, prop, props};
use crate::effects::{DropShadow, OuterGlow};

/// Notes draw effects of a style left out (`dropped.style-effect`).
pub(super) fn dropped(report: &mut Report, layer: &str, text: impl Into<String>) {
    report.lost(layer, NoteKind::Skipped, LossCode::DroppedStyleEffect, text);
}

/// Notes draw effects of a style drawn otherwise than QGIS draws them
/// (`approximated.style-effect`).
pub(super) fn approximated(report: &mut Report, layer: &str, text: impl Into<String>) {
    report.lost(layer, NoteKind::Approximated, LossCode::ApproximatedStyleEffect, text);
}

/// What a QGIS effect stack gives a layer: its first drop shadow and outer glow that draw.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(super) struct Effects {
    pub shadow: Option<DropShadow>,
    pub glow: Option<OuterGlow>,
}

impl Effects {
    pub fn is_empty(&self) -> bool {
        self.shadow.is_none() && self.glow.is_none()
    }
}

/// The effects of `node` (a renderer or a symbol layer) switched on, read as RustGIS's shadow and
/// glow, with what doesn't read that way noted on `layer`. `None` when it has none on, or only
/// the plain drawing QGIS's stack starts with.
pub(super) fn read(node: Node, reference: Option<f64>, layer: &str, report: &mut Report) -> Option<Effects> {
    read_taking(node, reference, layer, report, (true, true))
}

/// [`read`] for a layer that takes the stack's shadow, its glow, or each (`take`; one it has
/// already from a renderer around this one it doesn't): how one it doesn't take would be drawn
/// isn't said, only what of the stack is left out.
pub(super) fn read_taking(node: Node, reference: Option<f64>, layer: &str, report: &mut Report, take: (bool, bool)) -> Option<Effects> {
    if !super::has_effect(node) {
        return None;
    }
    let top = child(node, "effect")?;
    // A stack's effects, or the one effect on its own.
    let list: Vec<Node> = if top.attribute("type") == Some("effectStack") {
        top.children().filter(|c| c.has_tag_name("effect")).collect()
    } else {
        vec![top]
    };
    // A nested stack keeps its switch as an attribute: off where it says so.
    let on = |e: &Node| e.attribute("enabled") != Some("0") && prop(&props(*e), "enabled").is_none_or(|v| v == "1");
    let mut out = Effects::default();
    // The notes of a shadow or glow not taken, not said.
    let mut unsaid = Report::default();
    let mut unread: Vec<&'static str> = Vec::new();
    let mut source = false;
    // Whether the stack's first shadow and first glow are drawn over its symbols.
    let mut over_source = (false, false);
    let mut second = false;
    for e in list.iter().filter(|e| on(e)) {
        let p = props(*e);
        // Modifier only (QGIS's draw mode 0): changes what the next effect draws, draws nothing.
        let draws = prop(&p, "draw_mode").is_none_or(|m| m.trim() != "0");
        match e.attribute("type").unwrap_or_default() {
            "drawSource" => source |= draws,
            "dropShadow" if draws => match out.shadow {
                None => {
                    over_source.0 = source;
                    out.shadow = Some(shadow(&p, reference, layer, if take.0 { &mut *report } else { &mut unsaid }));
                }
                Some(_) => second = true,
            },
            "outerGlow" if draws => match out.glow {
                None => {
                    over_source.1 = source;
                    out.glow = Some(glow(&p, reference, layer, if take.1 { &mut *report } else { &mut unsaid }));
                }
                Some(_) => second = true,
            },
            "dropShadow" | "outerGlow" => unread.push("drop shadows and outer glows that only change the next effect"),
            "innerShadow" => unread.push("inner shadows"),
            "innerGlow" => unread.push("inner glows"),
            "blur" => unread.push("blurs"),
            "color" => unread.push("colour effects (greyscale, colorise and the like)"),
            "transform" => unread.push("transforms"),
            "effectStack" => unread.push("effect stacks inside a stack"),
            _ => unread.push("draw effects of other kinds"),
        }
    }
    unread.sort_unstable();
    unread.dedup();
    if !unread.is_empty() {
        dropped(report, layer, format!("draw effects RustGIS hasn't: {}", unread.join(", ")));
    }
    if second {
        dropped(report, layer, "a second drop shadow or outer glow in one effect stack");
    }
    // Drawn over the symbols: said of a shadow or glow the layer takes.
    if (over_source.0 && take.0) || (over_source.1 && take.1) {
        approximated(report, layer, "drop shadows and outer glows drawn over its symbols, drawn under them");
    }
    if !source && ((out.shadow.is_some() && take.0) || (out.glow.is_some() && take.1)) {
        approximated(report, layer, "a shadow or glow drawn without its symbols (no Source effect with it), drawn with them");
    }
    (!out.is_empty()).then_some(out)
}

/// What QGIS's blur radius is multiplied by to give RustGIS's: RustGIS blurs a radius with three
/// box passes, each a third of it to either side, which reaches less far than QGIS's blur of the
/// same radius. Measured across the edges of QGIS 4.4.0's drop shadow and outer glow against
/// RustGIS's.
pub(super) const BLUR_SCALE: f64 = 1.5;

/// The share of QGIS's glow spread RustGIS widens solidly by: QGIS fades a glow out across its
/// spread, RustGIS widens the shapes by it whole and then blurs them, so half of it draws closest
/// (measured as [`BLUR_SCALE`] is).
pub(super) const SPREAD_SCALE: f64 = 0.5;

/// A size setting `k` of an effect, `or` when it has none, in its unit `unit_key` (`offset_unit`,
/// `blur_unit`, `spread_unit`; millimetres when it has none), in points.
fn size(p: &[(String, String)], (k, unit_key): (&str, &str), or: f64, reference: Option<f64>, layer: &str, report: &mut Report) -> f64 {
    let v = number(p, k, layer, report).unwrap_or(or);
    let unit = prop(p, unit_key);
    // A unit taken otherwise than QGIS takes it (map units at a fixed scale, an unknown unit as
    // millimetres) is said with the effects' code.
    let mut units = Report::default();
    let points = in_points(v, unit, reference, layer, &mut units);
    for n in &units.notes {
        for _ in 0..n.count.max(1) {
            approximated(report, layer, format!("a shadow's or glow's {}", n.text));
        }
    }
    points
}

/// An effect's blur radius (`blur_level`) in points. One saved before blurs had a unit (no
/// `blur_unit`) is in pixels at 96 dpi: QGIS converts it to millimetres by multiplying it by
/// 0.2645, and so does this.
fn blur(p: &[(String, String)], reference: Option<f64>, layer: &str, report: &mut Report) -> f64 {
    let legacy =
        prop(p, "blur_unit").is_none() && prop(p, "blur_level").and_then(|v| v.trim().parse::<f64>().ok()).is_some_and(f64::is_finite);
    let v = size(p, ("blur_level", "blur_unit"), 2.645, reference, layer, report);
    if legacy { v * 0.2645 } else { v }
}

/// The note for an effect's setting that is there but doesn't read.
const UNREAD_SETTING: &str = "a shadow's or glow's settings that don't read, drawn at QGIS's defaults";

/// An effect's number setting `k`; one that is there but isn't a number is noted.
fn number(p: &[(String, String)], k: &str, layer: &str, report: &mut Report) -> Option<f64> {
    let n = prop(p, k)?.trim().parse::<f64>().ok().filter(|v| v.is_finite());
    if n.is_none() {
        approximated(report, layer, UNREAD_SETTING);
    }
    n
}

/// An effect's colour setting `k`; one that is there but isn't a colour is noted.
fn colour(p: &[(String, String)], k: &str, layer: &str, report: &mut Report) -> Option<crate::Rgba> {
    let c = color(prop(p, k)?);
    if c.is_none() {
        approximated(report, layer, UNREAD_SETTING);
    }
    c
}

/// An effect's opacity, 0 to 1: `opacity`, or QGIS 2's `transparency`.
fn opacity(p: &[(String, String)], layer: &str, report: &mut Report) -> f64 {
    // An opacity that doesn't read (noted) gives way to a transparency, as QGIS reads them.
    let o = number(p, "opacity", layer, report).or_else(|| number(p, "transparency", layer, report).map(|t| 1.0 - t));
    let o = o.unwrap_or(1.0);
    if !(0.0..=1.0).contains(&o) {
        approximated(report, layer, "a shadow's or glow's opacity outside 0 to 1, drawn at its nearest");
    }
    o.clamp(0.0, 1.0)
}

/// Notes a blending mode other than normal (0), the one RustGIS draws shadows and glows with
/// (beneath the layer). `own`: the effect's mode where it saves none (QGIS's multiply, 13, for a
/// shadow, so one without a mode is noted too; normal, 0, for a glow).
fn blending(p: &[(String, String)], own: &str, what: &str, layer: &str, report: &mut Report) {
    if prop(p, "blend_mode").map_or(own, str::trim) != "0" {
        approximated(report, layer, format!("{what} blending modes, drawn as RustGIS blends them"));
    }
}

/// QGIS's drop shadow (`dropShadow`): offset `offset_distance` at `offset_angle` (clockwise from
/// up, QGIS's 135 down to the right), blurred by `blur_level`.
fn shadow(p: &[(String, String)], reference: Option<f64>, layer: &str, report: &mut Report) -> DropShadow {
    let d = size(p, ("offset_distance", "offset_unit"), 2.0, reference, layer, report);
    let angle = number(p, "offset_angle", layer, report).unwrap_or(135.0);
    let (sin, cos) = angle.to_radians().sin_cos();
    blending(p, "13", "drop shadows'", layer, report);
    let shadow = DropShadow {
        dx: d * sin,
        dy: -d * cos,
        blur: BLUR_SCALE * blur(p, reference, layer, report),
        color: colour(p, "color", layer, report).unwrap_or(crate::Rgba::rgb(0, 0, 0)),
        opacity: opacity(p, layer, report),
    };
    held(shadow.drawn() != shadow, layer, report);
    shadow.drawn()
}

/// QGIS's outer glow (`outerGlow`): spread by `spread`, blurred by `blur_level`, in its single
/// colour (a ramp's first colour, noted).
fn glow(p: &[(String, String)], reference: Option<f64>, layer: &str, report: &mut Report) -> OuterGlow {
    let ramp = prop(p, "color_type").is_some_and(|t| t.trim() == "1");
    let key = if ramp {
        approximated(report, layer, "outer glows coloured by a ramp, drawn in its first colour");
        "color1"
    } else {
        "single_color"
    };
    blending(p, "0", "outer glows'", layer, report);
    let glow = OuterGlow {
        spread: SPREAD_SCALE * size(p, ("spread", "spread_unit"), 2.0, reference, layer, report),
        blur: BLUR_SCALE * blur(p, reference, layer, report),
        color: colour(p, key, layer, report).unwrap_or(crate::Rgba::rgb(255, 255, 255)),
        opacity: opacity(p, layer, report),
    };
    held(glow.drawn() != glow, layer, report);
    glow.drawn()
}

/// Notes an offset, a spread or a blur outside what RustGIS draws, drawn at its nearest.
fn held(past: bool, layer: &str, report: &mut Report) {
    if past {
        approximated(
            report,
            layer,
            "shadows and glows outside what RustGIS draws (offsets up to 100 points either way, spreads and blurs from 0 to 50), drawn at its nearest",
        );
    }
}
