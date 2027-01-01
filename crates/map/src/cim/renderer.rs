//! CIM renderer and symbol layers, in display points (96 pixels per 72 points).
use super::{Coverage, Item, TOO_LARGE, check};
use crate::{
    Ramp, Rgba,
    symbology::{ClassMethod, MAX_LABEL, MAX_MARKER_SIZE, MAX_STROKE_WIDTH, Marker, OPEN_BELOW, Renderer, Symbol, one_line},
};
use rustgis_data::loss::LossCode::{
    ApproximatedArcgisSymbol as APPROX, DroppedArcgisExpression as EXPR, DroppedArcgisSetting as SETTING, DroppedArcgisSymbol as DROP,
};
use std::collections::{BTreeMap, BTreeSet};

fn clear() -> Symbol {
    Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, stroke_width: 0., size: 7., marker: Marker::Circle }
}

// Class switches affect clustering and displacement only. Ordinary layers
// draw the symbol itself, so a hidden class must also have transparent ink.
fn visible_symbol(s: Symbol, visible: bool, c: &mut Coverage<'_>) -> Symbol {
    if visible || (s.fill.a() == 0 && s.stroke.a() == 0) {
        return s;
    }
    c.lost(APPROX, "visible");
    let hidden = |ink: Rgba| Rgba::new(ink.r(), ink.g(), ink.b(), 0);
    Symbol { fill: hidden(s.fill), stroke: hidden(s.stroke), ..s }
}

// CIE 1976 L*a*b* inverse (ISO/CIE 11664-4), Bradford D50 to D65
// and IEC 61966-2-1 sRGB transfer. Assume ICC PCS D50 for untagged
// Lab, consistent with the ICC colour spaces in CIM libraries. Matrix
// combines adaptation and XYZ to linear sRGB (CSS Color 4, conversion).
fn lab(l: f64, a: f64, b: f64) -> [f64; 3] {
    let inverse = |t: f64| if t > 6. / 29. { t.powi(3) } else { 3. * (6. / 29.) * (6. / 29.) * (t - 4. / 29.) };
    let fy = (l + 16.) / 116.;
    let x = 0.96422 * inverse(fy + a / 500.);
    let y = inverse(fy);
    let z = 0.82521 * inverse(fy - b / 200.);
    [
        3.1338561 * x - 1.6168667 * y - 0.4906146 * z,
        -0.9787684 * x + 1.9161415 * y + 0.0334540 * z,
        0.0719453 * x - 0.2289914 * y + 1.4052427 * z,
    ]
    .map(|u| 255. * if u <= 0.0031308 { 12.92 * u } else { 1.055 * u.powf(1. / 2.4) - 0.055 })
}

// CIM v2/v3 Color.values uses byte grey/RGB, degrees for hue and percentages
// for saturation, value, ink and opacity. HSV is the hexcone in A. R. Smith,
// "Color Gamut Transform Pairs" (SIGGRAPH 1978). For unprofiled CMYK use
// W3C CSS Color 5, "Naively converting CMYK to RGB". Grey replicates its
// intensity in each channel as in PNG (ISO/IEC 15948, greyscale expansion).
fn colour(v: Item<'_>, c: &mut Coverage<'_>) -> Rgba {
    let values = v.list("values");
    let mut changed = false;
    let mut read = |index: usize, max: f64, default: f64| {
        let Some(n) = values.get(index).and_then(|item| item.num()) else {
            changed = true;
            return default;
        };
        changed |= !(0. ..=max).contains(&n);
        n.clamp(0., max)
    };
    let (rgb, channels) = match v.kind() {
        "CIMRGBColor" | "Color" | "" => ([read(0, 255., 96.), read(1, 255., 96.), read(2, 255., 96.)], 3),
        "CIMLABColor" => {
            let channel = |i: usize| values.get(i).and_then(|v| v.num());
            let (Some(a), Some(b)) = (channel(1), channel(2)) else {
                c.lost(APPROX, "color");
                return Rgba::rgb(96, 96, 96);
            };
            (lab(read(0, 100., 50.), a, b), 3)
        }
        "CIMGrayColor" => ([read(0, 255., 96.); 3], 1),
        "CIMCMYKColor" => {
            let light = 1. - read(3, 100., 0.) / 100.;
            ([0, 1, 2].map(|i| 255. * (1. - read(i, 100., 0.) / 100.) * light), 4)
        }
        "CIMHSVColor" => {
            let h = read(0, 360., 0.) / 60.;
            let s = read(1, 100., 0.) / 100.;
            let high = 255. * read(2, 100., 0.) / 100.;
            let low = high * (1. - s);
            let middle = low + (high - low) * (1. - (h % 2. - 1.).abs());
            let rgb = match h as u8 {
                1 => [middle, high, low],
                2 => [low, high, middle],
                3 => [low, middle, high],
                4 => [middle, low, high],
                5 => [high, low, middle],
                _ => [high, middle, low],
            };
            (rgb, 3)
        }
        _ => {
            c.lost(APPROX, "color");
            c.rest(v, &["values"]);
            return Rgba::rgb(96, 96, 96);
        }
    };
    let alpha = if values.len() > channels { read(channels, 100., 100.) } else { 100. };
    if changed || rgb.iter().any(|x| !(-0.0001..=255.0001).contains(x)) || values.len() > channels + 1 {
        c.lost(APPROX, "color");
    }
    c.rest(v, &["values"]);
    let [r, g, b] = rgb.map(|n| n.round() as u8);
    Rgba::new(r, g, b, (alpha * 255. / 100.).round() as u8)
}

fn size(v: Item<'_>, key: &str, max: f32, c: &mut Coverage<'_>) -> f32 {
    let n = v.get(key).num().unwrap_or(1.) * 4. / 3.;
    let kept = n.clamp(0., max as f64);
    if kept != n {
        c.lost(APPROX, key)
    }
    kept as f32
}

fn symbol(reference: Item<'_>, c: &mut Coverage<'_>) -> Result<Option<Symbol>, String> {
    let v = reference.get("symbol");
    if v.present() {
        c.rest(reference, &["symbol"])
    }
    let v = if v.present() { v } else { reference };
    let mut s = clear();
    if matches!(v.kind(), "CIMLineSymbol" | "CIMPolygonSymbol") {
        s.size = 0.;
    }
    let mut painted = false;
    c.rest(v, &["symbolLayers"]);
    let mut seen = BTreeSet::new();
    let layers = v.list("symbolLayers");
    let mut all_disabled = !layers.is_empty();
    for layer in layers {
        check()?;
        if !layer.get("enable").enabled() {
            continue;
        }
        all_disabled = false;
        let kind = layer.kind();
        if !seen.insert(kind) {
            c.lost(DROP, kind);
            continue;
        }
        match kind {
            "CIMSolidFill" => {
                c.rest(layer, &["enable", "color"]);
                s.fill = colour(layer.get("color"), c);
            }
            "CIMSolidStroke" => {
                c.rest(layer, &["enable", "color", "width"]);
                s.stroke = colour(layer.get("color"), c);
                s.stroke_width = size(layer, "width", MAX_STROKE_WIDTH, c);
            }
            "CIMVectorMarker" => {
                c.rest(layer, &["enable", "size", "markerGraphics", "frame"]);
                s.size = size(layer, "size", MAX_MARKER_SIZE, c);
                let graphics = layer.list("markerGraphics");
                let mut fill = false;
                let mut graphic_disabled = false;
                for (i, g) in graphics.iter().enumerate() {
                    check()?;
                    if i > 0 {
                        c.lost(DROP, "markerGraphic");
                        continue;
                    }
                    c.rest(*g, &["symbol", "geometry"]);
                    let inner = g.get("symbol");
                    c.rest(inner, &["symbolLayers"]);
                    let mut used = BTreeSet::new();
                    let parts = inner.list("symbolLayers");
                    graphic_disabled = !parts.is_empty();
                    for part in parts {
                        check()?;
                        if !part.get("enable").enabled() {
                            continue;
                        }
                        graphic_disabled = false;
                        if !used.insert(part.kind()) {
                            c.lost(DROP, part.kind());
                            continue;
                        }
                        match part.kind() {
                            "CIMSolidFill" => {
                                c.rest(part, &["color", "enable"]);
                                s.fill = colour(part.get("color"), c);
                                fill = true;
                            }
                            "CIMSolidStroke" => {
                                c.rest(part, &["color", "enable", "width"]);
                                s.stroke = colour(part.get("color"), c);
                                s.stroke_width = size(part, "width", MAX_STROKE_WIDTH, c);
                                fill = true;
                            }
                            _ => c.lost(DROP, part.kind()),
                        }
                    }
                    if !graphic_disabled && g.get("geometry").present() {
                        // This step handles plain markers only. No path is partly consumed.
                        c.lost(APPROX, "marker geometry");
                    }
                }
                if !fill && !graphic_disabled {
                    c.lost(APPROX, "marker fill");
                    s.fill = Rgba::rgb(96, 96, 96)
                }
            }
            _ => {
                c.lost(DROP, kind);
                continue;
            }
        }
        painted = true;
    }
    if !painted && !all_disabled && seen.is_empty() {
        c.lost(DROP, "symbol")
    }
    Ok((painted || all_disabled).then_some(s))
}

// Only a sequence of field references and quoted literals separated by +.
// Construct a new expression from quoted atoms, never evaluate source text.
fn expression(text: &str) -> Option<(String, Option<String>)> {
    if text.len() > 2048 {
        return None;
    }
    let mut args = Vec::new();
    let mut field = None;
    let mut text_prefix = false;
    let mut rest = text.trim();
    loop {
        if args.len() >= 32 {
            return None;
        }
        if let Some(f) = rest.strip_prefix("$feature") {
            let (name, tail) = if let Some(id) = f.strip_prefix('.') {
                let end = id.find(|c: char| !c.is_alphanumeric() && c != '_').unwrap_or(id.len());
                (id.get(..end)?, id.get(end..)?)
            } else {
                let inner = f.strip_prefix('[')?;
                let (name, tail) = literal(inner)?;
                (name, tail.strip_prefix(']')?)
            };
            if name.is_empty() {
                return None;
            }
            // Arcade may add two fields numerically. Concatenation is only certain
            // once a quoted literal has made the left-to-right result text.
            if !text_prefix && !args.is_empty() {
                return None;
            }
            field = Some(name.to_string());
            args.push(format!("to_string(\"{}\")", name.replace('"', "\"\"")));
            rest = tail;
        } else {
            let (s, tail) = literal(rest)?;
            text_prefix = true;
            args.push(format!("'{}'", s.replace('\'', "''")));
            rest = tail;
        }
        rest = rest.trim_start();
        if rest.is_empty() {
            break;
        }
        rest = rest.strip_prefix('+')?.trim_start();
    }
    let field = field?;
    if args.len() == 1 { Some((field, None)) } else { Some((String::new(), Some(format!("concat({})", args.join(", "))))) }
}

fn literal(s: &str) -> Option<(&str, &str)> {
    let q = s.chars().next().filter(|q| matches!(q, '\'' | '"'))?;
    let (body, rest) = s.strip_prefix(q)?.split_once(q)?;
    (!body.contains('\\')).then_some((body, rest))
}

pub(super) fn read(v: Item<'_>, c: &mut Coverage<'_>) -> Result<Option<Renderer>, String> {
    if !v.present() {
        return Ok(None);
    }
    match v.kind() {
        "CIMSimpleRenderer" => {
            c.rest(v, &["symbol"]);
            Ok(symbol(v.get("symbol"), c)?.map(Renderer::Single))
        }
        "CIMUniqueValueRenderer" => unique(v, c),
        "CIMClassBreaksRenderer" => graduated(v, c),
        _ => {
            c.lost(DROP, v.kind());
            c.rest(v, &[]);
            Ok(None)
        }
    }
}

fn unique(v: Item<'_>, c: &mut Coverage<'_>) -> Result<Option<Renderer>, String> {
    c.rest(v, &["fields", "groups", "valueExpressionInfo", "defaultSymbol", "defaultLabel", "useDefaultSymbol", "isDefaultSymbolVisible"]);
    let info = v.get("valueExpressionInfo");
    let fields = v.list("fields");
    let (field, expression) = if info.present() {
        c.rest(info, &["expression"]);
        let Some(by) = expression(info.get("expression").text()) else {
            c.lost(EXPR, "valueExpressionInfo");
            c.lost(DROP, v.kind());
            return Ok(None);
        };
        by
    } else if let [one] = fields.as_slice()
        && !one.text().is_empty()
    {
        (one.text().to_string(), None)
    } else {
        c.lost(DROP, "fields");
        return Ok(None);
    };
    let mut classes = Vec::new();
    let mut class_labels = BTreeMap::new();
    let mut off = BTreeSet::new();
    let mut seen = BTreeSet::new();
    let mut headings = Vec::new();
    for group in v.list("groups") {
        check()?;
        c.rest(group, &["classes", "heading"]);
        let heading = one_line(group.get("heading").text());
        if !heading.is_empty() {
            headings.push(heading);
        }
        for class in group.list("classes") {
            check()?;
            c.rest(class, &["symbol", "label", "values", "visible"]);
            let Some(s) = symbol(class.get("symbol"), c)? else { continue };
            let label = class.get("label").text();
            if label.len() > 512 {
                return Err(TOO_LARGE.into());
            }
            let visible = class.get("visible").enabled();
            let s = visible_symbol(s, visible, c);
            for value in class.list("values") {
                check()?;
                c.rest(value, &["fieldValues"]);
                let values = value.list("fieldValues");
                let [one] = values.as_slice() else {
                    c.lost(DROP, "fieldValues");
                    continue;
                };
                // XML class values are strings even when they look numeric.
                let key = match one {
                    Item::Json(serde_json::Value::Number(n)) => n.to_string(),
                    _ => one.text().to_owned(),
                };
                if classes.len() >= 1000 || !seen.insert(key.clone()) {
                    c.lost(DROP, "class");
                    continue;
                }
                if !label.is_empty() {
                    class_labels.insert(key.clone(), label.into());
                }
                if !visible {
                    off.insert(key.clone());
                }
                classes.push((key, s));
            }
        }
    }
    let fallback = v.get("defaultSymbol");
    let use_default = v.get("useDefaultSymbol");
    let default_visible = v.get("isDefaultSymbolVisible");
    // Older exports use useDefaultSymbol. Recent exports can set only isDefaultSymbolVisible.
    let show_other =
        fallback.present() && use_default.enabled() && default_visible.enabled() && (use_default.is_true() || default_visible.is_true());
    let other = if fallback.present() { symbol(fallback, c)?.unwrap_or_else(clear) } else { clear() };
    let label = v.get("defaultLabel").text();
    if classes.is_empty() {
        c.lost(DROP, v.kind());
        return Ok(None);
    }
    // RustGIS has one heading over all the classes, and shows the field's name without one.
    let heading = match headings.as_slice() {
        [one] if one.chars().count() <= MAX_LABEL => Some(one.clone()).filter(|h| *h != field),
        _ => {
            for _ in &headings {
                c.lost(SETTING, "class group heading");
            }
            None
        }
    };
    Ok(Some(Renderer::Unique {
        field,
        heading,
        expression,
        classes,
        other: visible_symbol(other, show_other, c),
        ramp: Ramp::default(),
        class_labels,
        other_label: (!label.is_empty()).then(|| label.into()),
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        keep_order: true,
        off,
        other_off: !show_other,
    }))
}

fn graduated(v: Item<'_>, c: &mut Coverage<'_>) -> Result<Option<Renderer>, String> {
    c.rest(v, &["field", "minimumBreak", "breaks", "valueExpressionInfo"]);
    let info = v.get("valueExpressionInfo");
    let field = if info.present() {
        c.rest(info, &["expression"]);
        let Some((field, None)) = expression(info.get("expression").text()) else {
            c.lost(EXPR, "valueExpressionInfo");
            c.lost(DROP, v.kind());
            return Ok(None);
        };
        field
    } else {
        v.get("field").text().into()
    };
    let lower = v.get("minimumBreak");
    let mut min = lower.num().unwrap_or(OPEN_BELOW);
    if !matches!(lower, Item::Missing) && lower.num().is_none() {
        c.lost(DROP, "minimumBreak");
    }
    let mut breaks = Vec::new();
    let mut symbols = Vec::new();
    let mut class_labels = BTreeMap::new();
    let mut off = BTreeSet::new();
    for b in v.list("breaks") {
        check()?;
        c.rest(b, &["symbol", "label", "upperBound", "visible"]);
        // CIM may omit numeric zero. Null and malformed values are explicit,
        // and must never introduce a new class at zero.
        let bound = match b.get("upperBound") {
            Item::Missing => Some(0.),
            n => n.num(),
        };
        let Some(upper) = bound else {
            c.lost(DROP, "upperBound");
            continue;
        };
        if breaks.len() >= 1000 || upper < min || breaks.last().is_some_and(|x| *x >= upper) {
            c.lost(DROP, "class break");
            continue;
        }
        let Some(s) = symbol(b.get("symbol"), c)? else { continue };
        let label = b.get("label").text();
        if !label.is_empty() {
            class_labels.insert(breaks.len(), label.into());
        }
        let visible = b.get("visible").enabled();
        if !visible {
            off.insert(breaks.len());
        }
        breaks.push(upper);
        symbols.push(visible_symbol(s, visible, c));
    }
    if field.is_empty() || breaks.is_empty() {
        c.lost(DROP, v.kind());
        return Ok(None);
    }
    // For a negative first break, zero would exclude the first class.
    if matches!(lower, Item::Missing) && breaks.first().is_some_and(|b| *b >= 0.) {
        min = 0.;
    }
    Ok(Some(Renderer::Graduated {
        field,
        normalization: None,
        classes: breaks.len(),
        breaks,
        symbols,
        min,
        class_labels,
        off,
        ramp: Ramp::default(),
        method: ClassMethod::Manual,
        class_strokes: Default::default(),
        class_fills: Default::default(),
    }))
}
