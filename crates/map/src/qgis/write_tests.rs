//! A layer's look written as a QGIS style and read back (#882 piece 14a).

use super::*;
use crate::Symbol;
use crate::fills::{FillLayer, FillPattern};
use crate::layout::TextAlign;
use crate::symbology::{Dash, Glyph, LabelClass, LineCap, LineJoin, LineStroke, MIN_MARKER_SIZE, Marker};
use rustgis_data::GeometryType;
use rustgis_data::loss::LossCode;

fn layer(g: GeometryType) -> crate::Layer {
    crate::Layer::new(1, rustgis_data::Dataset::new("l", g, vec![]))
}

/// `l`'s style written and read back onto a new layer of its kind, with what reading it said.
fn round_trip(l: &crate::Layer) -> (crate::Layer, Report) {
    let written = write_style(l).unwrap();
    let mut report = Report::default();
    let style = super::read_style(&written.text, "l", "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report)
        .unwrap_or_else(|e| panic!("{e}\n{}", written.text));
    let mut back = layer(l.geometry_type());
    style.apply(&mut back);
    (back, report)
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() <= 1e-4 * a.abs().max(1.0)
}

fn same_symbol(a: &Symbol, b: &Symbol) -> bool {
    a.fill == b.fill && a.stroke == b.stroke && close(a.stroke_width, b.stroke_width) && close(a.size, b.size) && a.marker == b.marker
}

fn same_stroke(a: &LineStroke, b: &LineStroke) -> bool {
    a.color == b.color
        && a.width.zip(b.width).is_some_and(|(x, y)| close(x, y))
        && close(a.offset, b.offset)
        && a.cap == b.cap
        && a.join == b.join
        && a.level == b.level
        && match (a.dash, b.dash) {
            (None, None) => true,
            (Some(x), Some(y)) => x.steps().len() == y.steps().len() && x.steps().iter().zip(y.steps()).all(|(p, q)| close(*p, *q)),
            _ => false,
        }
}

fn codes(w: &Written) -> Vec<(Option<LossCode>, &str)> {
    w.notes.iter().map(|n| (n.loss, n.text.as_str())).collect()
}

#[test]
fn normalized_graduated_style_guards_and_reports_undefined_ratios() {
    use rustgis_data::{Dataset, Field, FieldType};
    let mut l = crate::Layer::new(
        1,
        Dataset::new(
            "l",
            GeometryType::Point,
            vec![Field::new("cases & visits", FieldType::Integer), Field::new("pop\"count", FieldType::Integer)],
        ),
    );
    // Undefined ratios and a defined ratio share one style; the export can explain the rule
    // without scanning rows on the command's UI thread.
    l.dataset.push(None, vec![rustgis_data::Value::Int(8), rustgis_data::Value::Int(0)]);
    l.dataset.push(None, vec![rustgis_data::Value::Int(8), rustgis_data::Value::Null]);
    l.dataset.push(None, vec![rustgis_data::Value::Int(8), rustgis_data::Value::Int(2)]);
    l.renderer = Renderer::Graduated {
        field: "cases & visits".into(),
        normalization: Some("pop\"count".into()),
        breaks: vec![1.0],
        symbols: vec![Symbol::default_for(GeometryType::Point, 0)],
        ramp: Default::default(),
        method: Default::default(),
        min: 0.0,
        classes: 1,
        class_labels: Default::default(),
        class_strokes: Default::default(),
        class_fills: Default::default(),
        off: Default::default(),
    };
    let written = write_style(&l).unwrap();
    assert!(
        written.text.contains(r#"attr="&quot;cases &amp; visits&quot; / nullif(&quot;pop&quot;&quot;count&quot;, 0)""#),
        "{}",
        written.text
    );
    assert_eq!(
        codes(&written),
        [(None, "QGIS doesn't draw features whose normalization divisor is NULL or zero; the style doesn't check for them")]
    );

    // Losing the joined divisor leaves the expression in the style and names the missing input.
    l.dataset.fields.truncate(1);
    let missing = write_style(&l).unwrap();
    assert_eq!(missing.text, written.text);
    assert_eq!(
        codes(&missing),
        [(
            Some(LossCode::ApproximatedQgisExport),
            "its graduated ratio cannot be evaluated on this layer because 1 field is missing (pop\"count)"
        )]
    );

    // Without normalization, export keeps the original field expression and has no ratio warning.
    if let Renderer::Graduated { normalization, .. } = &mut l.renderer {
        *normalization = None;
    }
    let unnormalized = write_style(&l).unwrap();
    assert!(unnormalized.text.contains(r#"attr="&quot;cases &amp; visits&quot;"#), "{}", unnormalized.text);
    assert!(!unnormalized.text.contains("nullif"), "{}", unnormalized.text);
    assert!(unnormalized.notes.is_empty(), "{:?}", unnormalized.notes);
}

/// Points by class: each class's marker (a shape or a font's character), its label, a class
/// switched off, the rest with its own label; the layer's opacity, blending and scale range.
#[test]
fn unique_values_on_points_read_back_as_written() {
    let mut l = layer(GeometryType::Point);
    let a = Symbol { fill: Rgba::rgb(200, 10, 10), stroke: Rgba::rgb(0, 0, 0), stroke_width: 1.5, size: 9.0, marker: Marker::Square };
    let b = Symbol {
        fill: Rgba::new(10, 200, 10, 128),
        stroke: Rgba::TRANSPARENT,
        stroke_width: 0.0,
        size: 14.0,
        marker: Marker::Char(Glyph::new('★', "DejaVu Sans")),
    };
    let c = Symbol { marker: Marker::Star, ..a };
    // Switched off, as a QGIS category read: drawing nothing.
    let hidden = Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..a };
    let other = Symbol { fill: Rgba::rgb(90, 90, 90), marker: Marker::Diamond, ..a };
    l.renderer = Renderer::Unique {
        field: "kind name".into(),
        classes: vec![("A & B".into(), a), ("b".into(), b), ("c".into(), c), ("d".into(), hidden)],
        other,
        ramp: Default::default(),
        class_labels: [("b".to_string(), "Bees <2>".to_string())].into(),
        other_label: Some("the rest".into()),
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: ["c".to_string(), "d".to_string()].into(),
        other_off: false,
        heading: None,
    };
    l.transparency = 25.0;
    l.blend = crate::effects::Blend::Multiply;
    (l.min_scale, l.max_scale) = (Some(250_000.0), Some(5_000.0));
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let Renderer::Unique { field, classes, other: o, class_labels, other_label, off, other_off, .. } = &back.renderer else {
        panic!("{:?}", back.renderer)
    };
    assert_eq!(field, "kind name");
    assert_eq!(classes.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["A & B", "b", "c", "d"]);
    assert!(same_symbol(&classes[0].1, &a) && same_symbol(&classes[1].1, &b), "{classes:?}");
    // Switched off but drawn (RustGIS leaves it out of groups only): drawn in QGIS too. One that
    // draws nothing is switched off in QGIS, and reads back drawing nothing.
    assert!(same_symbol(&classes[2].1, &c), "{classes:?}");
    assert!(!classes[3].1.draws(GeometryType::Point), "{classes:?}");
    assert!(same_symbol(o, &other), "{o:?}");
    assert_eq!(class_labels.get("b").map(String::as_str), Some("Bees <2>"));
    assert_eq!((other_label.as_deref(), *other_off), (Some("the rest"), false));
    // (Classes switched off are kept only on a layer drawn in groups.)
    assert!(off.is_empty(), "{off:?}");
    assert_eq!((back.transparency, back.blend), (25.0, crate::effects::Blend::Multiply));
    let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-6 * b);
    assert!(near(back.min_scale, 250_000.0) && near(back.max_scale, 5_000.0), "{:?} {:?}", back.min_scale, back.max_scale);
}

/// Every blend QGIS has is written as the number that reads back as it, with nothing to say (#2521);
/// one it hasn't is written as Normal, saying so (#3998).
#[test]
fn every_blend_reads_back_as_written() {
    use crate::effects::Blend;
    for (blend, label) in [(Blend::Color, "Color"), (Blend::Luminosity, "Luminosity")] {
        let mut l = layer(GeometryType::Point);
        (l.blend, l.feature_blend) = (blend, blend);
        let said: Vec<_> = write_style(&l).unwrap().notes.iter().map(|n| (n.loss, n.text.clone())).collect();
        let wants =
            ["the layer's blend", "its features' blend"].map(|what| format!("{what}, {label}, which QGIS doesn't have, written as Normal"));
        let coded = |loss: Option<LossCode>| loss == Some(LossCode::ApproximatedQgisExport);
        assert!(said.len() == 2 && said.iter().zip(&wants).all(|((loss, said), want)| coded(*loss) && said.contains(want)), "{said:?}");
        let back = round_trip(&l).0;
        assert_eq!((back.blend, back.feature_blend), (Blend::Normal, Blend::Normal));
    }
    for blend in Blend::ALL.into_iter().filter(|b| !matches!(b, Blend::Color | Blend::Luminosity)) {
        let mut l = layer(GeometryType::Point);
        l.blend = blend;
        let (back, report) = round_trip(&l);
        assert_eq!((back.blend, back.feature_blend, report.notes.len()), (blend, crate::effects::Blend::Normal, 0), "{:?}", report.notes);
        // And how its features blend with each other, on its own.
        (l.blend, l.feature_blend) = (crate::effects::Blend::Normal, blend);
        let (back, report) = round_trip(&l);
        assert_eq!((back.blend, back.feature_blend, report.notes.len()), (crate::effects::Blend::Normal, blend, 0), "{:?}", report.notes);
    }
}

/// A line of stacked strokes in levels: a casing under a dashed, shifted core, each with its cap,
/// join and level; one taking the class's colour and width.
#[test]
fn stacked_strokes_in_levels_read_back_as_written() {
    let mut l = layer(GeometryType::Polyline);
    let s = Symbol { fill: Rgba::rgb(250, 200, 0), stroke: Rgba::rgb(250, 200, 0), stroke_width: 3.0, size: 0.0, marker: Marker::Circle };
    l.renderer = Renderer::Single(s);
    l.stroke_levels = true;
    l.line_strokes = vec![
        LineStroke {
            color: Some(Rgba::rgb(40, 40, 40)),
            width: Some(6.0),
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            level: Some(0),
            ..LineStroke::default()
        },
        LineStroke {
            color: None,
            width: None,
            offset: -1.5,
            cap: LineCap::Square,
            join: LineJoin::Bevel,
            level: Some(3),
            dash: Dash::new(&[6.0, 3.0, 1.0, 3.0]),
            ..LineStroke::default()
        },
    ];
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert!(back.stroke_levels);
    // The core takes the symbol's colour and width, as written.
    let core = LineStroke { color: Some(s.stroke), width: Some(s.stroke_width), ..l.line_strokes[1] };
    assert_eq!(back.line_strokes.len(), 2, "{:?}", back.line_strokes);
    assert!(same_stroke(&back.line_strokes[0], &l.line_strokes[0]), "{:?}", back.line_strokes[0]);
    assert!(same_stroke(&back.line_strokes[1], &core), "{:?}", back.line_strokes[1]);
}

/// Polygons by range: a class with stacked fills (a colour, hatch lines, dots), the outline at a
/// level of its own; the ranges open at both ends, as RustGIS draws values outside them.
#[test]
fn graduated_polygons_with_stacked_fills_read_back_as_written() {
    let mut l = layer(GeometryType::Polygon);
    let sym = |c: Rgba| Symbol { fill: c, stroke: Rgba::rgb(20, 20, 20), stroke_width: 1.0, size: 0.0, marker: Marker::Circle };
    let fills = vec![
        FillLayer { color: Some(Rgba::rgb(230, 230, 200)), pattern: FillPattern::Solid, level: Some(0) },
        FillLayer { color: Some(Rgba::rgb(0, 0, 200)), level: Some(1), ..FillLayer::hatch(30.0, 8.0, 1.5) },
        FillLayer {
            color: Some(Rgba::rgb(200, 0, 0)),
            level: Some(2),
            pattern: FillPattern::Dots {
                marker: Marker::Triangle,
                size: 5.0,
                outline: None,
                outline_width: 0.0,
                spacing: [20.0, 24.0],
                displacement: [10.0, 0.0],
                offset: [0.0, 0.0],
            },
        },
    ];
    l.renderer = Renderer::Graduated {
        normalization: None,
        field: "pop".into(),
        breaks: vec![10.0, 100.0, 1000.0],
        symbols: vec![sym(Rgba::rgb(255, 240, 220)), sym(Rgba::rgb(250, 170, 120)), sym(Rgba::rgb(200, 60, 40))],
        ramp: Default::default(),
        method: Default::default(),
        min: 0.0,
        classes: 3,
        class_labels: [(2usize, "most".to_string())].into(),
        class_strokes: Default::default(),
        class_fills: [(1usize, fills.clone())].into(),
        off: [0usize].into(),
    };
    l.stroke_levels = true;
    if let Renderer::Graduated { symbols, .. } = &mut l.renderer {
        symbols[0] = Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..symbols[0] };
    }
    l.fill_outline_level = Some(5);
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    assert!(written.text.contains("lower=\"-1.7976931348623157e308\"") && written.text.contains("upper=\"1.7976931348623157e308\""));
    let (back, _) = round_trip(&l);
    let Renderer::Graduated { field, breaks, symbols, class_labels, class_fills, off, .. } = &back.renderer else {
        panic!("{:?}", back.renderer)
    };
    assert_eq!((field.as_str(), breaks.len()), ("pop", 3));
    assert!(off.is_empty(), "kept only on a layer drawn in groups: {off:?}");
    assert_eq!(&breaks[..2], &[10.0, 100.0]);
    assert!(!symbols[0].draws(GeometryType::Polygon), "switched off: {:?}", symbols[0]);
    // (A class of stacked fills shows its top fill's tint in the legend, as QGIS's pattern does.)
    assert_eq!((symbols[1].stroke, symbols[2].fill), (Rgba::rgb(20, 20, 20), Rgba::rgb(200, 60, 40)));
    assert!(same_symbol(&symbols[2], &sym(Rgba::rgb(200, 60, 40))));
    // Its legend reads as RustGIS's: the classes' ranges, the label set by hand.
    assert_eq!(class_labels.values().map(String::as_str).collect::<Vec<_>>(), ["0 – 10", "10 – 100", "most"]);
    let got = class_fills.get(&1).unwrap_or_else(|| panic!("{class_fills:?}"));
    assert_eq!(got.len(), 3, "{got:?}");
    assert_eq!((got[0].color, got[0].pattern, got[0].level), (fills[0].color, FillPattern::Solid, Some(0)));
    let FillPattern::Hatch { angle, spacing, width, .. } = got[1].pattern else { panic!("{got:?}") };
    assert!(close(angle, 30.0) && close(spacing, 8.0) && close(width, 1.5) && got[1].color == fills[1].color && got[1].level == Some(1));
    let FillPattern::Dots { marker, size, spacing, displacement, .. } = got[2].pattern else { panic!("{got:?}") };
    assert!(marker == Marker::Triangle && close(size, 5.0) && close(spacing[1], 24.0) && close(displacement[0], 10.0), "{got:?}");
    assert_eq!((back.stroke_levels, back.fill_outline_level), (true, Some(5)));
}

/// What a style can't hold yet is said, each with its code; a raster's style isn't written.
#[test]
fn what_a_style_cant_hold_is_said_with_its_code() {
    let mut l = layer(GeometryType::Point);
    l.labels.enabled = true;
    l.labels.default.field = "name".into();
    l.labels.default.stack = true;
    l.shadow = Some(Default::default());
    l.aggregation = Some(crate::effects::Aggregation { hexagons: true, size: 20.0, heat: None, cluster: None, displacement: None });
    l.renderer = Renderer::Proportional {
        field: "v".into(),
        base: Symbol::default_for(GeometryType::Point, 0),
        min_size: 4.0,
        max_size: 20.0,
        min: 0.0,
        max: 1.0,
        legend_values: Vec::new(),
    };
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    let has = |code: LossCode, start: &str| said.iter().any(|(c, t)| *c == Some(code) && t.starts_with(start));
    assert!(!has(LossCode::ApproximatedQgisExport, "its proportional symbols"), "{said:?}");
    assert!(has(LossCode::DroppedQgisExport, "its label settings QGIS has no setting for (two lines"), "{said:?}");
    assert!(has(LossCode::DroppedQgisExport, "its hexagon or square bins"), "{said:?}");
    assert!(said.iter().all(|(c, _)| c.is_some()), "every note has its code: {said:?}");
}

/// The rest of the settings a style can't hold, each said with its code; and what it holds
/// otherwise than RustGIS draws it.
#[test]
fn every_setting_left_out_or_approximated_is_said() {
    let mut l = layer(GeometryType::Polygon);
    l.merged = true;
    l.extrusion = Some(serde_json::from_str("{}").unwrap());
    l.reference_scale = Some(10_000.0);
    l.display_filters = vec![crate::effects::DisplayFilter { name: "f".into(), min_scale: None, max_scale: None, where_: "1 = 1".into() }];
    l.mask = Some("Areas".into());
    l.priority = 2;
    l.definition_query = Some("kind <> 'sea'".into());
    l.renderer = Renderer::Unique {
        field: String::new(),
        classes: vec![
            ("a\u{1}b".into(), Symbol::default_for(GeometryType::Polygon, 0)),
            ("c\u{FFFF}".into(), Symbol::default_for(GeometryType::Polygon, 2)),
            (String::new(), Symbol::default_for(GeometryType::Polygon, 3)),
        ],
        other: Symbol::default_for(GeometryType::Polygon, 1),
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: Some("upper(\"k\") || 'x'".into()),
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    let has = |code: LossCode, start: &str| said.iter().any(|(c, t)| *c == Some(code) && t.starts_with(start));
    for start in [
        "its Merge features, kept but not drawn",
        "its extrusion, whose symbols differ",
        "its display filters",
        "its mask",
        "its draw priority",
        "its definition query",
    ] {
        assert!(has(LossCode::DroppedQgisExport, start), "{start}: {said:?}");
    }
    assert!(has(LossCode::ApproximatedQgisExport, "class values, labels, expressions or font names"), "{said:?}");
    assert!(!written.text.contains('\u{1}') && !written.text.contains('\u{FFFF}'), "XML 1.0 can't hold them");
    // A class of the empty value would be QGIS's rest: left out, said.
    assert!(has(LossCode::DroppedQgisExport, "its class of the value \"\""), "{said:?}");
    assert_eq!(written.text.matches("<category value=\"\"").count(), 1, "the rest only: {}", written.text);

    // A field whose name holds a character XML can't hold.
    let mut f = layer(GeometryType::Point);
    f.renderer = Renderer::Graduated {
        normalization: None,
        field: "v\u{2}".into(),
        breaks: vec![1.0],
        symbols: vec![Symbol::default_for(GeometryType::Point, 0)],
        ramp: Default::default(),
        method: Default::default(),
        min: 0.0,
        classes: 1,
        class_labels: Default::default(),
        class_strokes: Default::default(),
        class_fills: Default::default(),
        off: Default::default(),
    };
    let written = write_style(&f).unwrap();
    assert!(
        codes(&written).iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.contains("characters XML can't hold")),
        "{:?}",
        codes(&written)
    );
    // A font marker's character XML can't hold.
    let mut c = layer(GeometryType::Point);
    c.renderer = Renderer::Single(Symbol {
        marker: Marker::Char(Glyph::new('\u{1}', "DejaVu Sans")),
        ..Symbol::default_for(GeometryType::Point, 0)
    });
    let written = write_style(&c).unwrap();
    assert!(
        codes(&written).iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.contains("written as A")),
        "{:?}",
        codes(&written)
    );
    assert!(written.text.contains("<Option name=\"chr\" type=\"QString\" value=\"A\"/>"), "{}", written.text);
    // A clean layer says nothing.
    assert!(write_style(&layer(GeometryType::Point)).unwrap().notes.is_empty());

    // An image marker is written as a circle.
    let mut p = layer(GeometryType::Point);
    p.renderer = Renderer::Single(Symbol { marker: Marker::Picture(Default::default()), ..Symbol::default_for(GeometryType::Point, 0) });
    let written = write_style(&p).unwrap();
    assert!(
        codes(&written).iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.starts_with("its image markers")),
        "{:?}",
        codes(&written)
    );
    assert!(written.text.contains("<Option name=\"name\" type=\"QString\" value=\"circle\"/>"), "{}", written.text);
}

/// Odd dash patterns (drawn twice over, as QGIS draws them too) are written twice over: three
/// steps as six, five and seven as ten and fourteen (past the eight a pattern holds). They read
/// back as the pattern once, which RustGIS doubles and draws the same.
#[test]
fn odd_dash_patterns_are_written_as_drawn() {
    for steps in [&[6.0, 3.0, 1.5][..], &[6.0, 3.0, 2.0, 3.0, 1.0], &[6.0, 3.0, 2.0, 3.0, 1.0, 2.0, 4.0]] {
        let mut l = layer(GeometryType::Polyline);
        let dash = Dash::new(steps).unwrap();
        l.line_strokes = vec![LineStroke { dash: Some(dash), ..LineStroke::default() }];
        let written = write_style(&l).unwrap();
        let at = written.text.find("name=\"customdash\"").expect("a custom dash");
        let value = written.text[at..].split("value=\"").nth(1).and_then(|v| v.split('"').next()).unwrap_or_default();
        assert_eq!(value.split(';').count(), 2 * steps.len(), "{value}");
        let (back, report) = round_trip(&l);
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        let read: Vec<f32> = back.line_strokes.iter().find_map(|s| s.dash).map(|d| d.steps().to_vec()).unwrap_or_default();
        assert_eq!(read.len(), steps.len(), "{read:?}");
        assert!(read.iter().zip(steps).all(|(a, b)| close(*a, *b)), "{read:?}");
    }
}

/// A style past the room it may take is stopped, not written whole.
#[test]
fn a_style_past_its_room_is_stopped() {
    let mut l = layer(GeometryType::Point);
    let a = Symbol::default_for(GeometryType::Point, 0);
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: (0..200).map(|i| (i.to_string(), a)).collect(),
        other: a,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    let whole = write_style(&l).unwrap().text.len();
    assert!(write_style_within(&l, whole - 1).unwrap().is_none());
    assert!(write_style_within(&l, 4_000).unwrap().is_none());
    assert_eq!(write_style_within(&l, whole).unwrap().map(|w| w.text.len()), Some(whole));
}

/// A point's stacked marks are written as a marker of their layers, each with its colour, size,
/// outline, angle, offset and level, and read back as the same marks; marks with no marker draw
/// nothing, as in RustGIS; a class switched off whose marks draw is still written drawn.
#[test]
fn points_stacked_marks_read_back_as_written() {
    use crate::symbology::{LineMark, LineMarkers};
    let mark = |shape: Marker, color: Rgba, size: f32, along: f32, across: f32, angle: f32, level: u8| LineStroke {
        color: Some(color),
        width: Some(1.5),
        offset: across,
        level: Some(level),
        markers: Some(LineMarkers {
            mark: LineMark::Marker(shape),
            size,
            offset_along: along,
            angle,
            outline: Some(Rgba::rgb(0, 0, 0)),
            ..LineMarkers::default()
        }),
        ..LineStroke::default()
    };
    let mut l = layer(GeometryType::Point);
    l.stroke_levels = true;
    l.line_strokes = vec![
        mark(Marker::Circle, Rgba::rgb(200, 0, 0), 16.0, 0.0, 0.0, 0.0, 0),
        mark(Marker::Triangle, Rgba::rgb(0, 0, 200), 8.0, 3.0, -2.0, 45.0, 1),
    ];
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(back.line_strokes.len(), 2, "{:?}", back.line_strokes);
    for (a, b) in back.line_strokes.iter().zip(&l.line_strokes) {
        let (ma, mb) = (a.markers.unwrap(), b.markers.unwrap());
        assert_eq!((ma.mark, a.color, a.level), (mb.mark, b.color, b.level), "{a:?}");
        assert!(
            close(ma.size, mb.size) && close(ma.offset_along, mb.offset_along) && close(a.offset, b.offset) && close(ma.angle, mb.angle),
            "{a:?}"
        );
        assert!(close(a.width.unwrap_or(0.0), 1.5) && ma.outline == mb.outline, "{a:?}");
    }

    // Strokes with no marker: RustGIS draws no mark, nor the symbol's marker.
    l.line_strokes = vec![LineStroke::default()];
    let (back, _) = round_trip(&l);
    let Renderer::Single(sym) = &back.renderer else { panic!("{:?}", back.renderer) };
    let drawn = if back.line_strokes.is_empty() {
        sym.draws(GeometryType::Point)
    } else {
        back.line_strokes.iter().any(|st| st.markers.is_some() && st.color.is_some_and(|c| c.a() > 0))
    };
    assert!(!drawn, "{sym:?} {:?}", back.line_strokes);

    // A class switched off drawing nothing of its own symbol but its marks: still written drawn.
    let none = Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..Symbol::default_for(GeometryType::Point, 0) };
    l.line_strokes = vec![mark(Marker::Circle, Rgba::rgb(200, 0, 0), 16.0, 0.0, 0.0, 0.0, 0)];
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), none)],
        other: none,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: ["a".to_string()].into(),
        other_off: true,
        heading: None,
    };
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("<category value=\"a\" label=\"a\" symbol=\"0\" render=\"true\""), "{}", written.text);
    assert!(written.text.contains("<category value=\"\""), "the rest, drawn by its marks: {}", written.text);
}

/// The classes are written in the legend's order: sorted as RustGIS sorts them, or as set by
/// hand, which QGIS lists as written and Import QGIS Style sorts again (said).
#[test]
fn the_class_order_reads_back_as_written() {
    let a = Symbol::default_for(GeometryType::Point, 0);
    let unique = |values: &[&str], keep_order: bool| Renderer::Unique {
        field: "k".into(),
        classes: values.iter().map(|v| (v.to_string(), a)).collect(),
        other: a,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    let listed = |r: &Renderer| -> Vec<String> {
        let Renderer::Unique { classes, .. } = r else { panic!("{r:?}") };
        r.class_order().into_iter().map(|i| classes[i].0.clone()).collect()
    };
    let mut l = layer(GeometryType::Point);
    l.renderer = unique(&["High", "Medium", "Low"], false);
    let (back, _) = round_trip(&l);
    assert_eq!(listed(&back.renderer), listed(&l.renderer));
    assert!(write_style(&l).unwrap().notes.is_empty());
    // Set by hand: written so (QGIS lists it), said, as RustGIS's import sorts it again.
    l.renderer = unique(&["High", "Medium", "Low"], true);
    let written = write_style(&l).unwrap();
    let at = |v: &str| written.text.find(&format!("<category value=\"{v}\"")).unwrap();
    assert!(at("High") < at("Medium") && at("Medium") < at("Low"), "{}", written.text);
    assert!(
        codes(&written).iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.starts_with("its classes' order")),
        "{:?}",
        codes(&written)
    );
    // Set by hand but already sorted: nothing lost.
    l.renderer = unique(&["a", "b"], true);
    assert!(write_style(&l).unwrap().notes.is_empty());
}

/// A QGIS style has no heading over its classes: one set by hand (#2549) is said to be left out.
#[test]
fn a_heading_over_the_classes_is_said_to_be_left_out() {
    let mut l = layer(GeometryType::Point);
    let a = Symbol::default_for(GeometryType::Point, 0);
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), a)],
        other: a,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    let plain = write_style(&l).unwrap();
    assert!(plain.notes.is_empty(), "{:?}", codes(&plain));
    let Renderer::Unique { heading, .. } = &mut l.renderer else { panic!() };
    *heading = Some("Localities".into());
    let written = write_style(&l).unwrap();
    let said = "the heading over its classes in the Layers pane, which a QGIS style doesn't hold";
    assert_eq!(codes(&written), [(Some(LossCode::DroppedQgisExport), said)]);
    assert_eq!(written.text, plain.text);
}

/// Marks of no ink draw nothing, so a class switched off of such marks is written switched off;
/// a marker smaller than a point is written at a point, as RustGIS draws it; a mark far along
/// reads back where it was.
#[test]
fn marks_are_written_as_drawn() {
    use crate::symbology::{LineMark, LineMarkers};
    let mut l = layer(GeometryType::Point);
    let none = Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..Symbol::default_for(GeometryType::Point, 0) };
    let mark = |color: Rgba, size: f32, along: f32| LineStroke {
        color: Some(color),
        markers: Some(LineMarkers {
            mark: LineMark::Marker(Marker::Circle),
            size,
            offset_along: along,
            outline: None,
            ..LineMarkers::default()
        }),
        ..LineStroke::default()
    };
    l.line_strokes = vec![mark(Rgba::TRANSPARENT, 8.0, 0.0)];
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), none)],
        other: none,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: ["a".to_string()].into(),
        other_off: false,
        heading: None,
    };
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("render=\"false\""), "{}", written.text);
    // A hash mark of no width in a colour still draws its line.
    l.line_strokes = vec![LineStroke {
        color: Some(Rgba::rgb(200, 0, 0)),
        width: Some(0.0),
        markers: Some(LineMarkers { mark: LineMark::Hash, ..LineMarkers::default() }),
        ..LineStroke::default()
    }];
    assert!(write_style(&l).unwrap().text.contains("render=\"true\""));

    let mut p = layer(GeometryType::Point);
    p.renderer = Renderer::Single(Symbol { size: 0.25, ..Symbol::default_for(GeometryType::Point, 0) });
    let written = write_style(&p).unwrap();
    assert!(codes(&written).iter().any(|(_, t)| t.starts_with("markers smaller than a point")), "{:?}", codes(&written));
    let (back, _) = round_trip(&p);
    let Renderer::Single(s) = &back.renderer else { panic!("{:?}", back.renderer) };
    assert!(close(s.size, MIN_MARKER_SIZE), "{s:?}");

    p.line_strokes = vec![mark(Rgba::rgb(200, 0, 0), 6.0, 2000.0), mark(Rgba::rgb(0, 0, 200), 0.0, 0.0)];
    let (back, _) = round_trip(&p);
    let along: Vec<f32> = back.line_strokes.iter().filter_map(|st| st.markers.map(|m| m.offset_along)).collect();
    let sizes: Vec<f32> = back.line_strokes.iter().filter_map(|st| st.markers.map(|m| m.size)).collect();
    assert!(close(along[0], 2000.0) && close(sizes[1], MIN_MARKER_SIZE), "{along:?} {sizes:?}");
}

/// A size expression scales stacked marks but does not give invisible ones ink: a class switched
/// off stays switched off without a dropped-settings notice. Other expressions on the stack are
/// still said, and a plain point keeps its existing switched-on approximation.
#[test]
fn expressions_on_invisible_points_are_written_as_drawn() {
    use crate::symbology::{LineMark, LineMarkers};

    let clear = Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..Symbol::default_for(GeometryType::Point, 0) };
    let mut l = layer(GeometryType::Point);
    l.line_strokes = vec![LineStroke {
        color: Some(Rgba::TRANSPARENT),
        markers: Some(LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 8.0, outline: None, ..LineMarkers::default() }),
        ..LineStroke::default()
    }];
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), clear)],
        other: clear,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: ["a".to_string()].into(),
        other_off: false,
        heading: None,
    };
    l.symbol_by.size = Some("\"size\"".into());

    let written = write_style(&l).unwrap();
    assert!(written.text.contains("<category value=\"a\" label=\"a\" symbol=\"0\" render=\"false\""), "{}", written.text);
    assert_eq!(codes(&written), []);

    l.symbol_by.fill = Some("'#123456'".into());
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("<category value=\"a\" label=\"a\" symbol=\"0\" render=\"false\""), "{}", written.text);
    assert_eq!(
        codes(&written),
        [(
            Some(LossCode::DroppedQgisExport),
            "its colours, outline widths and angles from expressions on a marker of several marks, which a QGIS style written by RustGIS doesn't hold yet"
        )]
    );

    l.line_strokes.clear();
    l.symbol_by.fill = None;
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("<category value=\"a\" label=\"a\" symbol=\"0\" render=\"true\""), "{}", written.text);
    assert_eq!(
        codes(&written),
        [(
            Some(LossCode::ApproximatedQgisExport),
            "classes switched off that draw only by the colours, sizes or widths of expressions, written switched on, as RustGIS draws them"
        )]
    );
}

/// A size expression scales a Graduated range's stacked marks but does not give invisible ones
/// ink: a switched-off range stays switched off without a notice.
#[test]
fn a_graduated_range_of_invisible_marks_stays_switched_off() {
    use crate::symbology::{LineMark, LineMarkers};

    let clear = Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..Symbol::default_for(GeometryType::Point, 0) };
    let mut l = layer(GeometryType::Point);
    l.line_strokes = vec![LineStroke {
        color: Some(Rgba::TRANSPARENT),
        markers: Some(LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 8.0, outline: None, ..LineMarkers::default() }),
        ..LineStroke::default()
    }];
    l.renderer = Renderer::Graduated {
        normalization: None,
        field: "v".into(),
        breaks: vec![10.0],
        symbols: vec![clear],
        ramp: Default::default(),
        method: Default::default(),
        min: 0.0,
        classes: 1,
        class_labels: Default::default(),
        class_strokes: Default::default(),
        class_fills: Default::default(),
        off: [0usize].into(),
    };
    l.symbol_by.size = Some("\"size\"".into());

    let written = write_style(&l).unwrap();
    assert!(
        written.text.contains(
            "<range lower=\"-1.7976931348623157e308\" upper=\"1.7976931348623157e308\" label=\"0 – 10\" symbol=\"0\" render=\"false\"/>"
        ),
        "{}",
        written.text
    );
    assert_eq!(codes(&written), []);
}

/// A point of no size in a colour is drawn at a point by RustGIS: written so, and said.
#[test]
fn a_point_of_no_size_is_written_as_drawn() {
    let mut p = layer(GeometryType::Point);
    p.renderer = Renderer::Single(Symbol { size: 0.0, ..Symbol::default_for(GeometryType::Point, 0) });
    let written = write_style(&p).unwrap();
    assert!(codes(&written).iter().any(|(_, t)| t.starts_with("markers smaller than a point")), "{:?}", codes(&written));
    let (back, _) = round_trip(&p);
    let Renderer::Single(s) = &back.renderer else { panic!("{:?}", back.renderer) };
    assert!(close(s.size, MIN_MARKER_SIZE) && s.draws(GeometryType::Point), "{s:?}");
}

/// A mark's offset is anchored before it is held to the farthest a mark goes: 110 px down, of a
/// 40 px mark anchored at its bottom, is 90 px from the point.
#[test]
fn a_marks_offset_is_anchored_before_it_is_held() {
    let layer_xml = |extra: &str| {
        format!(
            r#"<layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" type="QString" value="circle"/><Option name="color" type="QString" value="200,0,0,255"/><Option name="size" type="QString" value="40"/><Option name="size_unit" type="QString" value="Pixel"/>{extra}</Option></layer>"#
        )
    };
    let qml = format!(
        r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="marker" name="0" alpha="1">{}{}</symbol></symbols></renderer-v2></qgis>"#,
        layer_xml(""),
        layer_xml(
            r#"<Option name="offset" type="QString" value="0,110"/><Option name="offset_unit" type="QString" value="Pixel"/><Option name="vertical_anchor_point" type="QString" value="2"/>"#
        )
    );
    let mut report = Report::default();
    let style = super::read_style(&qml, "l", "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    let mut back = layer(GeometryType::Point);
    style.apply(&mut back);
    let across: Vec<f32> = back.line_strokes.iter().map(|st| st.offset).collect();
    assert!(across.iter().any(|y| close(*y, 90.0)), "{across:?} {:?}", report.notes);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
}

/// Under No Fill (one transparent fill over every symbol), a class given its own fills since
/// draws them: written so; a class without draws no fill. A dot smaller than a point is written
/// at a point, as RustGIS draws it, and said.
#[test]
fn fills_under_no_fill_and_small_dots_are_written_as_drawn() {
    let dots = |size: f32| FillLayer {
        color: Some(Rgba::rgb(0, 0, 200)),
        pattern: FillPattern::Dots {
            marker: Marker::Circle,
            size,
            outline: None,
            outline_width: 0.0,
            spacing: [20.0, 20.0],
            displacement: [0.0, 0.0],
            offset: [0.0, 0.0],
        },
        ..FillLayer::default()
    };
    let a = Symbol::default_for(GeometryType::Polygon, 0);
    let mut l = layer(GeometryType::Polygon);
    l.no_fill = Some(crate::NoFill::Override);
    l.fill_layers = vec![FillLayer { color: Some(Rgba::rgb(0, 0, 0).with_alpha(0)), ..FillLayer::default() }];
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), a), ("b".into(), a)],
        other: a,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: [("b".to_string(), vec![dots(4.0)])].into(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: true,
        heading: None,
    };
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("PointPatternFill"), "class b's own dots: {}", written.text);
    // Class a takes No Fill's transparent fill.
    let a_symbol = written.text.split("<symbol ").nth(1).unwrap_or_default();
    assert!(a_symbol.contains("value=\"0,0,0,0\"") && !a_symbol.contains("PointPatternFill"), "{a_symbol}");
    // A class switched off drawing nothing under No Fill is written switched off.
    if let Renderer::Unique { off, classes, .. } = &mut l.renderer {
        off.insert("a".into());
        // (Its own fill opaque: No Fill's transparent fill takes its place.)
        classes[0].1 = Symbol { fill: Rgba::rgb(200, 0, 0), stroke: Rgba::TRANSPARENT, ..a };
    }
    assert!(write_style(&l).unwrap().text.contains("<category value=\"a\" label=\"a\" symbol=\"0\" render=\"false\""));
    assert!(written.notes.is_empty(), "{:?}", codes(&written));

    let mut d = layer(GeometryType::Polygon);
    d.fill_layers = vec![dots(0.5)];
    let written = write_style(&d).unwrap();
    assert!(codes(&written).iter().any(|(_, t)| t.starts_with("markers smaller than a point")), "{:?}", codes(&written));
    let (back, _) = round_trip(&d);
    let got: Vec<f32> =
        back.fill_layers.iter().filter_map(|f| if let FillPattern::Dots { size, .. } = f.pattern { Some(size) } else { None }).collect();
    assert!(got.len() == 1 && close(got[0], MIN_MARKER_SIZE), "{:?}", back.fill_layers);
    d.fill_layers = vec![dots(2.0)];
    assert!(write_style(&d).unwrap().notes.is_empty());
}

/// A marker line's mark offset past the farthest RustGIS puts one is held there and said; one
/// within is read as is, unsaid.
#[test]
fn a_marker_lines_offset_past_the_farthest_is_said() {
    let read = |offset: &str, line_offset: &str| {
        let qml = format!(
            r#"<qgis version="3.40.0"><renderer-v2 type="singleSymbol"><symbols><symbol type="line" name="0" alpha="1"><layer class="MarkerLine" enabled="1"><Option type="Map"><Option name="interval" type="QString" value="10"/><Option name="placements" type="QString" value="Interval"/><Option name="rotate" type="QString" value="1"/><Option name="offset" type="QString" value="{line_offset}"/><Option name="offset_unit" type="QString" value="Pixel"/></Option><symbol type="marker" name="@0@0" alpha="1"><layer class="SimpleMarker" enabled="1"><Option type="Map"><Option name="name" type="QString" value="circle"/><Option name="color" type="QString" value="200,0,0,255"/><Option name="size" type="QString" value="2"/><Option name="offset" type="QString" value="{offset}"/><Option name="offset_unit" type="QString" value="Pixel"/></Option></layer></symbol></layer></symbol></symbols></renderer-v2></qgis>"#
        );
        let mut report = Report::default();
        let style = super::read_style(&qml, "l", "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
        let mut back = layer(GeometryType::Polyline);
        style.apply(&mut back);
        let said = |start: &str| report.notes.iter().any(|n| n.text.starts_with(start) && n.loss == Some(LossCode::ApproximatedMarkOffset));
        let (cut, not_number) = (said("markers' offsets past"), said("markers' offsets that aren't numbers, or infinite both ways"));
        let across: Vec<f32> = back.line_strokes.iter().map(|st| st.offset).collect();
        let along: Vec<f32> = back.line_strokes.iter().filter_map(|st| st.markers.map(|m| m.offset_along)).collect();
        (cut, across, along, not_number)
    };
    let most = crate::symbology::MAX_STROKE_OFFSET;
    let (cut, across, _, _) = read("0,1500", "0");
    assert!(cut && across.iter().any(|y| close(*y, most)), "{across:?}");
    let (cut, across, _, not_number) = read("0,5", "0");
    assert!(!cut && !not_number && across.iter().any(|y| close(*y, 5.0)), "{across:?}");
    // The line's own offset and its mark's add up past the farthest: held there and said; one
    // past it with a mark's taking it back is read as is.
    let (cut, across, _, _) = read("0,60", "60");
    assert!(cut && across.iter().any(|y| close(*y, most)), "{across:?}");
    let (cut, across, _, _) = read("0,-1100", "1150");
    assert!(!cut && across.iter().any(|y| close(*y, 50.0)), "{across:?}");
    // An offset that isn't a number is none, said.
    for (mark, line) in [("abc,2", "0"), ("NaN,0", "0"), ("abc", "0"), ("0,0", "abc")] {
        let (_, across, along, not_number) = read(mark, line);
        assert!(
            not_number && across.iter().all(|y| y.abs() < 3.0) && along.iter().all(|x| x.abs() < 1e-6),
            "{mark} {line}: {across:?} {along:?}"
        );
    }
    // The line's own along offset past the farthest, a mark's taking it back: read as is.
    let line_along = r#"0"/><Option name="offset_along_line" type="QString" value="20000"/><Option name="offset_along_line_unit" type="QString" value="Pixel"#;
    let (cut, _, along, _) = read("-15000,0", line_along);
    assert!(!cut && along.iter().any(|x| close(*x, 5000.0)), "{along:?}");
    // An infinite one is past the farthest.
    let (cut, across, _, not_number) = read("0,inf", "0");
    assert!(cut && !not_number && across.iter().any(|y| close(*y, most)), "{across:?}");
    let (cut, _, along, _) = read("20000,0", "0");
    assert!(cut && along.iter().any(|x| close(*x, crate::symbology::MAX_MARKER_INTERVAL)), "{along:?}");
}

/// A size by field is kept, unused, on a point layer of a single symbol: nothing is lost, nothing
/// said. On a line of a single symbol it sets the widths, which the style holds.
#[test]
fn a_size_by_field_unused_is_not_said() {
    let mut l = layer(GeometryType::Point);
    l.size_by =
        Some(serde_json::from_value(serde_json::json!({"field": "v", "min": 0.0, "max": 1.0, "min_size": 4.0, "max_size": 20.0})).unwrap());
    assert!(write_style(&l).unwrap().notes.is_empty(), "{:?}", codes(&write_style(&l).unwrap()));
    assert!(!write_style(&l).unwrap().text.contains("transformer"));
    let mut line = layer(GeometryType::Polyline);
    line.size_by = l.size_by.clone();
    let written = write_style(&line).unwrap();
    assert!(written.notes.is_empty() && written.text.contains("transformer"), "{:?}\n{}", codes(&written), written.text);
}

/// The rest switched off is still drawn by RustGIS when its symbol draws (it's left out of point
/// groups only): written for QGIS to draw it. One that draws nothing is left out, as QGIS's style
/// with no category for the rest.
#[test]
fn the_rest_switched_off_is_written_when_it_draws() {
    let mut l = layer(GeometryType::Point);
    let a = Symbol::default_for(GeometryType::Point, 0);
    let other = Symbol { fill: Rgba::rgb(90, 90, 90), ..a };
    let unique = |other: Symbol| Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), a)],
        other,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: true,
        heading: None,
    };
    l.renderer = unique(other);
    let (back, _) = round_trip(&l);
    let Renderer::Unique { other: o, .. } = &back.renderer else { panic!("{:?}", back.renderer) };
    assert!(same_symbol(o, &other), "{o:?}");

    l.renderer = unique(Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..a });
    let written = write_style(&l).unwrap();
    assert!(!written.text.contains("<category value=\"\""), "{}", written.text);
    let (back, _) = round_trip(&l);
    let Renderer::Unique { other: o, .. } = &back.renderer else { panic!("{:?}", back.renderer) };
    assert!(!o.draws(GeometryType::Point), "{o:?}");
}

/// A class switched off whose stacked marks show nothing stays off, and its size by an expression,
/// which the marks take, isn't said to be lost; a colour, which they don't, is.
#[test]
fn a_point_class_off_with_unseen_marks_keeps_its_size_expression() {
    use crate::symbology::{LineMark, LineMarkers, Placements};
    let mut l = layer(GeometryType::Point);
    let mark = |color: Rgba| LineStroke {
        color: Some(color),
        width: Some(0.0),
        markers: Some(LineMarkers { mark: LineMark::Marker(Marker::Circle), size: 9.0, at: Placements::FIRST, ..LineMarkers::default() }),
        ..LineStroke::default()
    };
    let s = Symbol { size: 9.0, ..Symbol::default_for(GeometryType::Point, 0) };
    let seen = vec![mark(Rgba::rgb(9, 90, 200)), mark(Rgba::rgb(200, 9, 90))];
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), s), ("b".into(), s)],
        other: s,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: [("a".to_string(), vec![mark(Rgba::TRANSPARENT); 2]), ("b".to_string(), seen.clone())].into(),
        other_strokes: seen,
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: ["a".to_string()].into(),
        other_off: false,
        heading: None,
    };
    l.symbol_by.size = Some("\"v\"".into());
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    assert_eq!(written.text.matches("render=\"false\"").count(), 1, "{}", written.text);
    l.symbol_by.fill = Some("\"c\"".into());
    assert!(codes(&write_style(&l).unwrap()).iter().any(|(_, t)| t.starts_with("its colours, outline widths and angles")));
}

/// A transparency that isn't a number is written opaque, and said; one that is, unsaid.
#[test]
fn a_transparency_not_a_number_is_written_opaque() {
    let mut l = layer(GeometryType::Polygon);
    l.transparency = f32::NAN;
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("<layerOpacity>1</layerOpacity>"), "{}", written.text);
    assert!(codes(&written).iter().any(|(_, t)| t.starts_with("a transparency that isn't a number")), "{:?}", codes(&written));
    l.transparency = 40.0;
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("<layerOpacity>0.6") && written.notes.is_empty(), "{}", written.text);
}

/// A line class switched off is written switched off where its strokes show nothing: they take
/// its symbol's stroke's place.
#[test]
fn a_line_class_off_draws_by_its_strokes() {
    let mut l = layer(GeometryType::Polyline);
    let clear = Symbol { stroke: Rgba::TRANSPARENT, ..Symbol::default_for(GeometryType::Polyline, 0) };
    let shown = Symbol { stroke: Rgba::rgb(200, 0, 0), ..clear };
    let unique = |a: Symbol, strokes: Vec<LineStroke>| Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), a)],
        other: shown,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: [("a".to_string(), strokes)].into(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: ["a".to_string()].into(),
        other_off: false,
        heading: None,
    };
    let render = |l: &crate::Layer| {
        let text = write_style(l).unwrap().text;
        text.split("<category value=\"a\"")
            .nth(1)
            .and_then(|t| t.split("render=\"").nth(1))
            .map(|t| t.starts_with("true"))
            .unwrap_or_default()
    };
    let stroke = |c: Rgba| LineStroke { color: Some(c), width: Some(2.0), ..LineStroke::default() };
    // A clear stroke over a shown symbol's: nothing shows.
    l.renderer = unique(shown, vec![stroke(Rgba::TRANSPARENT)]);
    assert!(!render(&l));
    l.renderer = unique(clear, vec![stroke(Rgba::rgb(0, 0, 200))]);
    assert!(render(&l));
    // An arrow of a clear fill with an outline that shows, and one with marks that show.
    let arrow = |outline: Option<Rgba>| crate::symbology::LineArrow { outline, ..crate::symbology::LineArrow::default() };
    let clear_stroke = stroke(Rgba::TRANSPARENT);
    l.renderer = unique(clear, vec![LineStroke { arrow: Some(arrow(Some(Rgba::rgb(0, 0, 0)))), ..clear_stroke }]);
    assert!(render(&l));
    l.renderer = unique(clear, vec![LineStroke { arrow: Some(arrow(None)), ..clear_stroke }]);
    assert!(!render(&l));
}

/// Every style of the corpus, read and written, writes the same again when read back: what the
/// writer holds, it holds as the reader reads it.
#[test]
fn corpus_styles_write_back_the_same() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qml");
    let mut paths: Vec<_> = std::fs::read_dir(&root).unwrap().map(|e| e.unwrap().path()).collect();
    paths.sort();
    let (mut checked, mut skipped) = (0, Vec::new());
    for path in paths {
        let name = path.file_name().unwrap().to_string_lossy().to_string();
        let text = std::fs::read_to_string(&path).unwrap();
        // Its geometry, as the file says it (rasters have none).
        let Some(code) = text.split("<layerGeometryType>").nth(1).and_then(|t| t.split('<').next()) else { continue };
        let g = match code.trim() {
            "0" => GeometryType::Point,
            "1" => GeometryType::Polyline,
            "2" => GeometryType::Polygon,
            _ => continue,
        };
        let style = super::read_style(&text, "l", "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut Report::default()).unwrap();
        let mut first = layer(g);
        style.apply(&mut first);
        let once = write_style(&first).unwrap();
        // What the style can't hold yet, or holds as RustGIS has it, reads back otherwise: every
        // other style (what it says left out or drawn otherwise included) reads back the same.
        if once.notes.iter().any(|n| n.text.contains(" yet") || n.text.contains("written as RustGIS has it")) {
            skipped.push(name);
            continue;
        }
        let (again, _) = round_trip(&first);
        let twice = write_style(&again).unwrap();
        assert_eq!(once.text, twice.text, "{name}");
        checked += 1;
    }
    assert!(checked >= 128, "{checked} corpus styles checked, {} said something left out: {skipped:?}", skipped.len());
}

fn near(a: f64, b: f64) -> bool {
    (a - b).abs() <= 1e-6 * a.abs().max(1.0)
}

/// A layer's drop shadow and outer glow, written as its renderer's effects, read back as they
/// were; with its reference scale.
#[test]
fn shadow_glow_and_reference_scale_read_back_as_written() {
    use crate::effects::{DropShadow, OuterGlow};
    let mut l = layer(GeometryType::Polygon);
    l.shadow = Some(DropShadow { dx: 3.0, dy: -4.0, blur: 6.0, color: Rgba::rgb(20, 0, 60), opacity: 0.4 });
    l.glow = Some(OuterGlow { spread: 2.5, blur: 3.0, color: Rgba::new(255, 240, 0, 200), opacity: 0.8 });
    l.reference_scale = Some(25_000.0);
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let (s, b) = (l.shadow.unwrap(), back.shadow.expect("a shadow"));
    assert!(near(s.dx, b.dx) && near(s.dy, b.dy) && near(s.blur, b.blur) && s.color == b.color && near(s.opacity, b.opacity), "{b:?}");
    let (g, b) = (l.glow.unwrap(), back.glow.expect("a glow"));
    assert!(near(g.spread, b.spread) && near(g.blur, b.blur) && g.color == b.color && near(g.opacity, b.opacity), "{b:?}");
    assert!(back.reference_scale.is_some_and(|r| near(r, 25_000.0)), "{:?}", back.reference_scale);
    // A shadow of no offset reads back as none.
    l.shadow = Some(DropShadow { dx: 0.0, dy: 0.0, ..DropShadow::default() });
    let (back, _) = round_trip(&l);
    assert!(back.shadow.is_some_and(|b| near(b.dx, 0.0) && near(b.dy, 0.0)), "{:?}", back.shadow);
}

/// Point clusters and point displacement, written as QGIS's renderers around the layer's own,
/// read back as they were: a cluster of its own fill and of its points' colour, with and without
/// its number; a displacement on rings with and without a centre symbol.
#[test]
fn a_faded_cluster_symbol_in_its_points_colour_keeps_its_opacity() {
    use crate::effects::{Aggregation, Cluster};
    let mut l = layer(GeometryType::Point);
    l.renderer = Renderer::Single(Symbol { fill: Rgba::rgb(10, 120, 200), ..Symbol::default_for(GeometryType::Point, 0) });
    let c = Cluster { distance: 15.0, size: 20.0, fill: None, outline: Rgba::rgb(0, 0, 0), count: None };
    l.aggregation = Some(Aggregation { hexagons: false, size: 24.0, heat: None, cluster: Some(c), displacement: None });
    // Faded by `alpha`, and with the points' fill set by an expression where `fill_by`.
    let read_by = |l: &crate::Layer, alpha: &str, fill_by: bool| {
        let mut text =
            write_style(l).unwrap().text.replace("name=\"centerSymbol\" alpha=\"1\"", &format!("name=\"centerSymbol\" alpha=\"{alpha}\""));
        if fill_by {
            // The cluster symbol's own (`@cluster_color`) as the points' symbol's, by another expression.
            let from = text.find("<data_defined_properties>").expect("the cluster symbol's");
            let to = text.find("</data_defined_properties>").expect("its end") + "</data_defined_properties>".len();
            let by = text[from..to].replace("@cluster_color", "case when $id = 1 then '#ff0000' else '#0000ff' end");
            let inner = text.find("</layer>").expect("the points' symbol");
            text.insert_str(inner, &by);
        }
        let mut report = Report::default();
        let style = super::read_style(&text, "l", "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
        let mut back = layer(GeometryType::Point);
        style.apply(&mut back);
        let notes: Vec<String> = report.notes.iter().map(|n| n.text.clone()).collect();
        (back.aggregation.and_then(|a| a.cluster).expect("clusters").fill, notes)
    };
    let read = |l: &crate::Layer, alpha: &str| read_by(l, alpha, false);
    let opacity = |n: &Vec<String>| n.iter().any(|t| t.starts_with("its cluster symbol's opacity"));
    // Opaque: its points' colour, nothing said.
    let (fill, notes) = read(&l, "1");
    assert!(fill.is_none() && !opacity(&notes), "{fill:?} {notes:?}");
    // Faded over one symbol: that symbol's colour, faded.
    let (fill, notes) = read(&l, "0.5");
    assert_eq!(fill, Some(Rgba::new(10, 120, 200, 128)));
    assert!(!opacity(&notes), "{notes:?}");
    // One symbol whose fill an expression sets: its points' colours, which differ, each said.
    let (fill, notes) = read_by(&l, "0.5", true);
    assert!(fill.is_none() && opacity(&notes), "{fill:?} {notes:?}");
    assert!(notes.iter().any(|t| t.contains("where its points' colours differ")), "{notes:?}");
    // Faded over classes: its points' colours as they are, said.
    l.renderer = Renderer::Unique {
        field: "v".into(),
        classes: vec![("a".into(), Symbol::default_for(GeometryType::Point, 0))],
        other: Symbol::default_for(GeometryType::Point, 1),
        ramp: crate::Ramp::Ember,
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: Vec::new(),
        class_fills: Default::default(),
        other_fills: Vec::new(),
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    let (fill, notes) = read(&l, "0.5");
    assert!(fill.is_none() && opacity(&notes), "{fill:?} {notes:?}");
}

#[test]
fn clusters_and_displacement_read_back_as_written() {
    use crate::effects::{Aggregation, Cluster, Displacement, Placement};
    let mut l = layer(GeometryType::Point);
    l.renderer = Renderer::Single(Symbol { fill: Rgba::rgb(10, 120, 200), ..Symbol::default_for(GeometryType::Point, 0) });
    let grouped = |cluster, displacement| Aggregation { hexagons: true, size: 24.0, heat: None, cluster, displacement };
    for c in [
        Cluster { distance: 15.0, size: 20.0, fill: None, outline: Rgba::rgb(0, 0, 0), count: Some(Rgba::rgb(255, 255, 0)) },
        Cluster { distance: 4.0, size: 9.0, fill: Some(Rgba::new(250, 0, 0, 128)), outline: Rgba::TRANSPARENT, count: None },
    ] {
        l.aggregation = Some(grouped(Some(c.clone()), None));
        let written = write_style(&l).unwrap();
        assert!(written.notes.is_empty(), "{:?}", codes(&written));
        let (back, report) = round_trip(&l);
        assert!(report.notes.iter().all(|n| n.kind != super::NoteKind::Skipped), "{:?}", report.notes);
        let b = back.aggregation.and_then(|a| a.cluster).expect("clusters");
        assert!(near(b.distance, c.distance) && near(b.size, c.size), "{b:?}");
        assert_eq!((b.fill, b.outline, b.count), (c.fill, c.outline, c.count), "{}", written.text);
        assert!(matches!(&back.renderer, Renderer::Single(s) if s.fill == Rgba::rgb(10, 120, 200)), "the renderer inside it");
    }
    for d in [
        Displacement {
            distance: 12.0,
            placement: Placement::Rings,
            ring: Some(Rgba::rgb(0, 0, 255)),
            ring_width: 2.0,
            gap: 5.0,
            centre: Some(Rgba::rgb(0, 160, 0)),
            centre_size: 11.0,
            centre_outline: None,
        },
        Displacement { placement: Placement::Grid, ring: None, centre: None, ..Displacement::default() },
    ] {
        l.aggregation = Some(grouped(None, Some(d.clone())));
        let written = write_style(&l).unwrap();
        assert!(written.notes.is_empty(), "{:?}", codes(&written));
        let (back, _) = round_trip(&l);
        let b = back.aggregation.and_then(|a| a.displacement).expect("displacement");
        let (x, y) = (d.drawn(), b.drawn());
        assert!(near(x.0, y.0) && near(x.1, y.1) && near(x.2, y.2) && near(d.drawn_centre(), b.drawn_centre()), "{b:?}");
        // (No centre symbol has no outline either.)
        let outline = |d: &Displacement| d.centre.and(d.centre_outline);
        assert_eq!((b.placement, b.ring, b.centre, outline(&b)), (d.placement, d.ring, d.centre, outline(&d)), "{}", written.text);
    }
}

/// A heat map, written as QGIS's heat map renderer: its radius on the page or in metres, its
/// weight by a field and by an expression, its maximum and its ramp, faded over the lowest fifth
/// as RustGIS draws it (QGIS paints its first colour over the whole view).
#[test]
fn a_heat_map_reads_back_as_written() {
    use crate::effects::{Aggregation, HeatMap};
    let mut ds = rustgis_data::Dataset::new("l", GeometryType::Point, vec![]);
    ds.fields.push(rustgis_data::Field::new("value", rustgis_data::FieldType::Double));
    let mut l = crate::Layer::new(1, ds);
    let heat = |h: HeatMap| Some(Aggregation { hexagons: false, size: 12.0, heat: Some(h), cluster: None, displacement: None });
    l.aggregation = heat(HeatMap { radius: 30.0, metres: false, weight: Some("value".into()), max: Some(5.0), ramp: crate::Ramp::Inferno });
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    // A weight below 0 may take heat off in QGIS: said, not as a loss.
    assert!(said.iter().any(|(c, t)| c.is_none() && t.starts_with("its heat map weight, where a weight below 0")), "{said:?}");
    // A field of text read bare: its values that aren't numbers may count 1 in QGIS, said the same way.
    let mut texts = l.clone();
    texts.dataset.fields.push(rustgis_data::Field::new("label", rustgis_data::FieldType::Text));
    texts.aggregation = heat(HeatMap { weight: Some("label".into()), ..HeatMap::default() });
    let text_written = write_style(&texts).unwrap();
    let text_said = codes(&text_written);
    assert!(text_said.iter().any(|(c, t)| c.is_none() && t.starts_with("its heat map weight from a field of text")), "{text_said:?}");
    assert!(said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.starts_with("its symbols, kept under")), "{said:?}");
    assert!(written.text.contains("weight_expression=\"value\""), "{}", written.text);
    let (back, report) = round_trip(&l);
    let h = back.aggregation.and_then(|a| a.heat).expect("a heat map");
    assert!(near(h.radius, 30.0) && !h.metres && h.max == Some(5.0), "{h:?}");
    // Read back, a weight below 0 is a may too: a plain note.
    assert!(
        report.notes.iter().any(|n| n.text.starts_with("its heat map weight, where a weight below 0") && n.loss.is_none()),
        "{:?}",
        report.notes
    );
    // The first colour is clear: QGIS paints nothing where no point reaches.
    assert!(!report.notes.iter().any(|n| n.text.contains("lowest density")), "{:?}", report.notes);
    // As written, nothing below a fifth is more opaque than RustGIS's fade draws.
    assert!(!report.notes.iter().any(|n| n.text.contains("fainter")), "{:?}", report.notes);
    // One more opaque there (as a QGIS ramp may be): drawn fainter, said.
    let text = write_style(&l).unwrap().text;
    let at = text.find("value=\"0.025;").expect("a stop at a fortieth") + "value=\"0.025;".len();
    let end = at + text[at..].find(";rgb").expect("its colour");
    let rgb: Vec<&str> = text[at..end].split(',').take(3).collect();
    let text = format!("{}{},255{}", &text[..at], rgb.join(","), &text[end..]);
    let mut report = Report::default();
    super::read_style(&text, "l", "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    assert!(
        report.notes.iter().any(|n| n.text.contains("drawn fainter than QGIS") && n.loss == Some(LossCode::ApproximatedQgisImport)),
        "{:?}",
        report.notes
    );
    // (Opaque from the start: the fade takes it down to clear at 0, as written.)
    assert_eq!(crate::effects::heat_colour(&h.ramp, 0.0).a(), 0);
    let low = |r: &crate::Ramp| crate::effects::heat_colour(r, 0.0125).a();
    assert!(
        (i16::from(low(&h.ramp)) - i16::from(low(&crate::Ramp::Inferno))).abs() <= 2,
        "{} {}",
        low(&h.ramp),
        low(&crate::Ramp::Inferno)
    );
    for t in [0.2, 0.5, 0.77, 1.0] {
        let (a, b) = (crate::Ramp::Inferno.at(t), h.ramp.at(t));
        let off = |x: u8, y: u8| (i16::from(x) - i16::from(y)).abs();
        assert!(off(a.r(), b.r()) <= 3 && off(a.g(), b.g()) <= 3 && off(a.b(), b.b()) <= 3 && b.a() == 255, "{t}: {a:?} {b:?}");
    }
    // In metres, by an expression counting 0 where it gives no number (QGIS counts 1).
    l.aggregation = heat(HeatMap { radius: 250.0, metres: true, weight: Some("value * 2".into()), max: None, ramp: crate::Ramp::Viridis });
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("weight_expression=\"coalesce(to_real(value * 2), 0)\""), "{}", written.text);
    assert!(written.text.contains("radius_unit=\"7\"") && written.text.contains("max_value=\"0\""), "{}", written.text);
    let (back, _) = round_trip(&l);
    let h = back.aggregation.and_then(|a| a.heat).expect("a heat map");
    assert!(near(h.radius, 250.0) && h.metres && h.max.is_none(), "{h:?}");
    // Import QGIS Style's own form of a QGIS weight is written as the weight it wraps.
    l.aggregation = heat(HeatMap { weight: Some("coalesce(to_real(\"value\" / 10), 1)".into()), ..HeatMap::default() });
    assert!(write_style(&l).unwrap().text.contains("weight_expression=\"&quot;value&quot; / 10\""));
    // Its own form is written as it is; two such calls aren't one.
    for (w, written) in [
        ("coalesce(to_real(value * 2), 0)", "coalesce(to_real(value * 2), 0)"),
        ("coalesce(to_real(a), 1) + coalesce(to_real(b), 1)", "coalesce(to_real(coalesce(to_real(a), 1) + coalesce(to_real(b), 1)), 0)"),
        ("coalesce(to_real(')'), 1)", "&apos;)&apos;"),
    ] {
        l.aggregation = heat(HeatMap { weight: Some(w.into()), ..HeatMap::default() });
        let text = write_style(&l).unwrap().text;
        assert!(text.contains(&format!("weight_expression=\"{}\"", written)), "{w}: {text}");
    }
    // A field whose name doesn't read on its own is quoted, its empty values counting 0.
    l.dataset.fields.push(rustgis_data::Field::new("Total \"pop\"", rustgis_data::FieldType::Integer));
    l.aggregation = heat(HeatMap { weight: Some("Total \"pop\"".into()), ..HeatMap::default() });
    let text = write_style(&l).unwrap().text;
    assert!(text.contains("weight_expression=\"coalesce(to_real(&quot;Total &quot;&quot;pop&quot;&quot;&quot;), 0)\""), "{text}");
    // A name with a character XML can't hold: written without it, said.
    l.dataset.fields.push(rustgis_data::Field::new("w\u{1}", rustgis_data::FieldType::Integer));
    l.aggregation = heat(HeatMap { weight: Some("w\u{1}".into()), ..HeatMap::default() });
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    assert!(said.iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.contains("XML can't hold")), "{said:?}");
    // A custom ramp's own stops are kept, a jump's two colours too.
    let ramp = crate::color::CustomRamp::new(
        "c",
        crate::color::RampKind::Sequential,
        vec![
            (Some(0.0), Rgba::new(0, 0, 0, 0)),
            (Some(0.21), Rgba::new(0, 0, 0, 0)),
            (Some(0.21), Rgba::rgb(255, 0, 0)),
            (Some(1.0), Rgba::rgb(255, 0, 0)),
        ],
    )
    .unwrap();
    l.aggregation = heat(HeatMap { ramp: crate::Ramp::Custom(Box::new(ramp)), ..HeatMap::default() });
    let text = write_style(&l).unwrap().text;
    // (At 0.21 in single precision, as Import QGIS Style reads it back.)
    let at = format!("{}", f64::from(0.21_f32));
    assert!(text.contains(&format!("{at};0,0,0,0;rgb;ccw:{at};255,0,0,255;rgb;ccw")), "{text}");
    let (back, _) = round_trip(&l);
    assert!(write_style(&back).unwrap().text.contains(&format!("{at};0,0,0,0;rgb;ccw:{at};255,0,0,255;rgb;ccw")));
    // A qualitative ramp keeps the edges between its swatches: each density in its nearest
    // swatch's colour, also between the samples.
    for ramp in [crate::Ramp::Harbour, crate::Ramp::from_name("Paired").unwrap()] {
        l.aggregation = heat(HeatMap { ramp: ramp.clone(), ..HeatMap::default() });
        let (back, _) = round_trip(&l);
        let h = back.aggregation.as_ref().and_then(|a| a.heat.as_ref()).expect("a heat map");
        assert!(!ramp.turns().is_empty());
        for edge in ramp.turns() {
            for t in [edge - 0.004, edge + 0.004] {
                let (want, got) = (crate::effects::heat_colour(&ramp, t), crate::effects::heat_colour(&h.ramp, t));
                let off = [want.r().abs_diff(got.r()), want.g().abs_diff(got.g()), want.b().abs_diff(got.b()), want.a().abs_diff(got.a())];
                assert!(off.iter().all(|d| *d <= 3), "{t}: {want:?} {got:?}");
            }
        }
    }
    // Two jumps closer than a millionth (apart in single precision): both kept.
    let blue = Rgba::rgb(0, 0, 255);
    let red = Rgba::rgb(255, 0, 0);
    let second_jump = f64::from(0.2100005_f32);
    let ramp = crate::color::CustomRamp::new(
        "j",
        crate::color::RampKind::Sequential,
        vec![
            (Some(0.0), blue),
            (Some(0.21), blue),
            (Some(0.21), red),
            (Some(second_jump), red),
            (Some(second_jump), blue),
            (Some(1.0), blue),
        ],
    )
    .unwrap();
    let ramp = crate::Ramp::Custom(Box::new(ramp));
    l.aggregation = heat(HeatMap { ramp: ramp.clone(), ..HeatMap::default() });
    let (back, _) = round_trip(&l);
    let h = back.aggregation.as_ref().and_then(|a| a.heat.as_ref()).expect("a heat map");
    // Blue on either side, red between the two jumps.
    for t in [0.205, 0.2100002, 0.215] {
        let (want, got) = (crate::effects::heat_colour(&ramp, t), crate::effects::heat_colour(&h.ramp, t));
        let off = [want.r().abs_diff(got.r()), want.g().abs_diff(got.g()), want.b().abs_diff(got.b()), want.a().abs_diff(got.a())];
        assert!(off.iter().all(|d| *d <= 3), "{t}: {want:?} {got:?}");
    }
    assert_eq!(crate::effects::heat_colour(&h.ramp, 0.2100002).r(), 255);
    // Three turns closer than a millionth: the last one's colour, the same as the first jump's
    // below, doesn't make it one of that jump's.
    let green = Rgba::rgb(0, 255, 0);
    let (second, third) = (f64::from(0.2100001_f32), f64::from(0.2100009_f32));
    let ramp = crate::color::CustomRamp::new(
        "k",
        crate::color::RampKind::Sequential,
        vec![
            (Some(0.0), blue),
            (Some(0.21), blue),
            (Some(0.21), red),
            (Some(second), red),
            (Some(second), green),
            (Some(third), blue),
            (Some(1.0), blue),
        ],
    )
    .unwrap();
    let ramp = crate::Ramp::Custom(Box::new(ramp));
    l.aggregation = heat(HeatMap { ramp: ramp.clone(), ..HeatMap::default() });
    let (back, _) = round_trip(&l);
    let h = back.aggregation.as_ref().and_then(|a| a.heat.as_ref()).expect("a heat map");
    for t in [0.205, 0.211, 0.215] {
        let (want, got) = (crate::effects::heat_colour(&ramp, t), crate::effects::heat_colour(&h.ramp, t));
        let off = [want.r().abs_diff(got.r()), want.g().abs_diff(got.g()), want.b().abs_diff(got.b()), want.a().abs_diff(got.a())];
        assert!(off.iter().all(|d| *d <= 3), "{t}: {want:?} {got:?}");
    }
    // More edges than the style has room for: those left out said, counted.
    let swatches: Vec<_> = (0..200u32).map(|k| (None, Rgba::rgb((k % 2 * 255) as u8, 0, (k % 3 * 100) as u8))).collect();
    let many = crate::color::CustomRamp::new("q", crate::color::RampKind::Qualitative, swatches).unwrap();
    l.aggregation = heat(HeatMap { ramp: crate::Ramp::Custom(Box::new(many)), ..HeatMap::default() });
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    assert!(
        said.iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport)
            && t.ends_with("of the places where its heat map colour ramp turns, drawn as its colours sampled a fortieth apart")
            && t.split(' ').next().and_then(|n| n.parse::<usize>().ok()).is_some_and(|n| n > 0 && n < 199)),
        "{said:?}"
    );
    // A weight QGIS counts its own way (as Import QGIS Style writes it) that reads otherwise in
    // QGIS (the drawing's scale) is said as any other.
    l.aggregation = heat(HeatMap { weight: Some("coalesce(to_real(if(@map_scale < 10000, 1, 2)), 1)".into()), ..HeatMap::default() });
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    assert!(
        said.iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.contains("which QGIS may read otherwise")),
        "{said:?}"
    );
}

/// Clusters or displacement kept under a heat map (which RustGIS draws alone): left out, said.
#[test]
fn grouping_under_a_heat_map_is_said() {
    use crate::effects::{Aggregation, Cluster, HeatMap};
    let mut l = layer(GeometryType::Point);
    let alone = Aggregation { hexagons: false, size: 12.0, heat: Some(HeatMap::default()), cluster: None, displacement: None };
    l.aggregation = Some(alone.clone());
    let written = write_style(&l).unwrap();
    assert!(!codes(&written).iter().any(|(_, t)| t.contains("not drawn under its heat map")), "{:?}", codes(&written));
    l.aggregation = Some(Aggregation { cluster: Some(Cluster::default()), ..alone });
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    assert!(
        said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport)
            && t.starts_with("its point clusters or displacement, kept but not drawn under its heat map")),
        "{said:?}"
    );
    assert!(written.text.contains("heatmapRenderer") && !written.text.contains("pointCluster"), "{}", written.text);
}

#[test]
fn grouping_on_a_layer_not_of_points_is_said() {
    use crate::effects::{Aggregation, Cluster, HeatMap};
    for agg in [
        Aggregation { hexagons: false, size: 12.0, heat: Some(HeatMap::default()), cluster: None, displacement: None },
        Aggregation { hexagons: false, size: 12.0, heat: None, cluster: Some(Cluster::default()), displacement: None },
    ] {
        let mut l = layer(GeometryType::Polygon);
        l.aggregation = Some(agg);
        let written = write_style(&l).unwrap();
        let said = codes(&written);
        assert!(
            said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.starts_with("its heat map, clusters or displacement")),
            "{said:?}"
        );
        assert!(!written.text.contains("heatmapRenderer") && !written.text.contains("pointCluster"), "{}", written.text);
    }
}

/// Merge features and Fill outside polygons, written as QGIS's merged feature and inverted
/// polygon renderers around the layer's own (both: "Merge polygons before rendering"); kept but
/// not drawn, they are left out, said.
#[test]
fn merged_and_inverted_read_back_as_written() {
    for (g, merged, inverted) in [
        (GeometryType::Polygon, true, false),
        (GeometryType::Polygon, false, true),
        (GeometryType::Polygon, true, true),
        (GeometryType::Polyline, true, false),
    ] {
        let mut l = layer(g);
        (l.merged, l.inverted) = (merged, inverted);
        let written = write_style(&l).unwrap();
        assert!(written.notes.is_empty(), "{:?}", codes(&written));
        let (back, report) = round_trip(&l);
        assert!(report.notes.is_empty(), "{:?}", report.notes);
        assert_eq!((back.merged, back.inverted), (merged, inverted), "{}", written.text);
    }
    // Drawn apart (sizes by expression style each feature): left out, said.
    let mut l = layer(GeometryType::Polygon);
    (l.merged, l.inverted) = (true, true);
    l.symbol_by.size = Some("2".into());
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    for start in ["its Fill outside polygons, kept but not drawn", "its Merge features, kept but not drawn"] {
        assert!(said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.starts_with(start)), "{start}: {said:?}");
    }
    assert!(!written.text.contains("invertedPolygonRenderer") && !written.text.contains("mergedFeatureRenderer"));
    // Read in place, a map draws them apart too: left out, said.
    let mut l = layer(GeometryType::Polygon);
    (l.merged, l.inverted) = (true, true);
    l.source = Some(Default::default());
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    for start in ["its Fill outside polygons, kept but not drawn", "its Merge features, kept but not drawn"] {
        assert!(
            said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.starts_with(start) && t.contains("read in place")),
            "{start}: {said:?}"
        );
    }
    assert!(!written.text.contains("invertedPolygonRenderer") && !written.text.contains("mergedFeatureRenderer"));
}

/// A class field whose name holds a double quote: written doubled, as QGIS reads it, and read
/// back as the field.
#[test]
fn a_class_field_with_a_double_quote_reads_back() {
    let mut l = layer(GeometryType::Point);
    let a = Symbol { fill: Rgba::rgb(200, 10, 10), stroke: Rgba::rgb(0, 0, 0), stroke_width: 1.5, size: 9.0, marker: Marker::Square };
    l.renderer = Renderer::Unique {
        field: "roof\"height".into(),
        classes: vec![("a".into(), a)],
        other: a,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    assert!(written.text.contains("attr=\"&quot;roof&quot;&quot;height&quot;\""), "{}", written.text);
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    let Renderer::Unique { field, expression, .. } = &back.renderer else { panic!("{:?}", back.renderer) };
    assert_eq!((field.as_str(), expression), ("roof\"height", &None));
}

/// An extrusion written as QGIS's 2.5D renderer: its height by a field times its factor in the
/// layer's units, its walls lit, its cast shadow, the layer's symbol as the roof; with classes, or
/// on a layer in degrees, written flat, said.
#[test]
fn an_extrusion_reads_back_as_written() {
    use crate::effects::Extrusion;
    let mut ds = rustgis_data::Dataset::new("l", GeometryType::Polygon, vec![]);
    ds.fields.push(rustgis_data::Field::new("floors", rustgis_data::FieldType::Integer));
    ds.hold_in(rustgis_data::raster::Crs::Epsg(32632)).unwrap();
    let mut l = crate::Layer::new(1, ds);
    let roof = Symbol { fill: Rgba::rgb(200, 80, 60), ..Symbol::default_for(GeometryType::Polygon, 0) };
    l.renderer = Renderer::Single(roof);
    for x in [
        Extrusion { field: Some("floors".into()), factor: 3.0, lighting: true, shadows: true, ..Extrusion::default() },
        Extrusion { field: None, height: 12.0, factor: 1.0, lighting: false, shadows: false, ..Extrusion::default() },
        Extrusion { field: Some("floors".into()), height: 4.0, factor: 3.0, lighting: true, shadows: false, ..Extrusion::default() },
    ] {
        l.extrusion = Some(x.clone());
        let written = write_style(&l).unwrap();
        let said = codes(&written);
        assert!(said.iter().all(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.starts_with("its extrusion")), "{said:?}");
        assert_eq!(said.iter().any(|(_, t)| t.starts_with("its extrusion's cast shadow")), x.shadows, "{said:?}");
        // QGIS reads the height and angle, the layer's variables, only with its custom properties.
        assert!(written.text.contains("styleCategories=\"Symbology|Labeling|Rendering|CustomProperties\""), "{}", written.text);
        // Drawn in the order QGIS's 2.5D renderer sorts its features by (farthest first).
        assert!(written.text.contains("type=\"25dRenderer\"") && written.text.contains("enableorderby=\"1\""), "{}", written.text);
        assert!(written.text.contains("<orderByClause asc=\"0\" nullsFirst=\"1\">distance("), "{}", written.text);
        let (back, _) = round_trip(&l);
        let b = back.extrusion.clone().expect("an extrusion");
        assert_eq!((&b.field, b.lighting, b.shadows), (&x.field, x.lighting, x.shadows), "{}", written.text);
        if x.field.is_some() {
            // The factor and the height of a row whose field holds no number, each kept.
            assert!(near(b.factor, x.factor) && near(b.height, x.height), "{b:?}");
        } else {
            assert!(near(b.height * b.factor, x.height * x.factor), "{b:?}");
        }
        assert!(matches!(&back.renderer, Renderer::Single(s) if s.fill == roof.fill), "{:?}", back.renderer);
    }
    // With classes: written flat, said.
    l.renderer = Renderer::Graduated {
        normalization: None,
        field: "v".into(),
        breaks: vec![1.0],
        symbols: vec![roof],
        ramp: Default::default(),
        method: Default::default(),
        min: 0.0,
        classes: 1,
        class_labels: Default::default(),
        class_strokes: Default::default(),
        class_fills: Default::default(),
        off: Default::default(),
    };
    let written = write_style(&l).unwrap();
    assert!(
        codes(&written)
            .iter()
            .any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.starts_with("its extrusion, whose symbols differ"))
    );
    assert!(!written.text.contains("25dRenderer"));
    // Merged and filled outside, kept but not drawn under an extrusion: said.
    l.renderer = Renderer::Single(roof);
    l.merged = true;
    l.inverted = true;
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    for start in ["its Merge features, kept but not drawn", "its Fill outside polygons, kept but not drawn"] {
        assert!(said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.starts_with(start)), "{start}: {said:?}");
    }
    // Of no height above 0 (drawn flat): written flat, said.
    l.merged = false;
    l.inverted = false;
    l.extrusion = Some(Extrusion { field: None, height: 0.0, ..Extrusion::default() });
    let written = write_style(&l).unwrap();
    assert!(codes(&written).iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("can't take")));
    assert!(!written.text.contains("25dRenderer") && !written.text.contains("CustomProperties"));
    // A fixed height and factor both below 0 raise it by their product, as RustGIS draws it.
    l.extrusion = Some(Extrusion { field: None, height: -5.0, factor: -2.0, ..Extrusion::default() });
    let (back, _) = round_trip(&l);
    let b = back.extrusion.expect("an extrusion");
    assert!(near(b.height * b.factor, 10.0), "{b:?}");
    // A field the layer hasn't (deleted since): its fixed height, as RustGIS draws every feature.
    l.extrusion = Some(Extrusion { field: Some("gone".into()), height: 4.0, factor: 2.0, ..Extrusion::default() });
    let (back, _) = round_trip(&l);
    let b = back.extrusion.expect("an extrusion");
    assert!(b.field.is_none() && near(b.height * b.factor, 8.0), "{b:?}");
    // A name of quotes alone reads as that name; a lone quote inside makes an expression.
    assert_eq!(super::renderer::field_name("\"\"\"\"").as_deref(), Some("\""));
    assert_eq!(super::renderer::field_name("\"a\" + \"b\""), None);
    // A field whose name holds a quote reads back.
    let mut q = l.clone();
    q.dataset.fields.push(rustgis_data::Field::new("roof\"height", rustgis_data::FieldType::Double));
    q.extrusion = Some(Extrusion { field: Some("roof\"height".into()), height: 4.0, factor: 1.0, ..Extrusion::default() });
    let written = write_style(&q).unwrap();
    let mut report = Report::default();
    let style = super::read_style(&written.text, "l", "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    let mut back = q.clone();
    back.extrusion = None;
    style.apply(&mut back);
    assert_eq!(back.extrusion.and_then(|b| b.field).as_deref(), Some("roof\"height"), "{}", written.text);
    // One with a character XML can't hold: written without it, said.
    q.dataset.fields.push(rustgis_data::Field::new("h\u{1}", rustgis_data::FieldType::Double));
    q.extrusion = Some(Extrusion { field: Some("h\u{1}".into()), height: 4.0, factor: 1.0, ..Extrusion::default() });
    let written = write_style(&q).unwrap();
    assert!(codes(&written).iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.contains("XML can't hold")));
    // On a layer that isn't of polygons: kept but not drawn, said.
    let mut line = layer(GeometryType::Polyline);
    line.extrusion = Some(Extrusion { height: 10.0, ..Extrusion::default() });
    let written = write_style(&line).unwrap();
    assert!(codes(&written).iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("RustGIS raises only polygons")));
    assert!(!written.text.contains("25dRenderer"));
    // Also under a heat map, which takes the renderer's place.
    let mut points = layer(GeometryType::Point);
    points.extrusion = Some(Extrusion { height: 10.0, ..Extrusion::default() });
    points.aggregation = Some(crate::effects::Aggregation {
        hexagons: false,
        size: 12.0,
        heat: Some(crate::effects::HeatMap::default()),
        cluster: None,
        displacement: None,
    });
    let written = write_style(&points).unwrap();
    assert!(codes(&written).iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("RustGIS raises only polygons")));
    // On a layer in degrees: written flat, said.
    let mut d = layer(GeometryType::Polygon);
    d.extrusion = Some(Extrusion { height: 10.0, ..Extrusion::default() });
    let written = write_style(&d).unwrap();
    assert!(codes(&written).iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("in degrees")));
    assert!(!written.text.contains("25dRenderer"));
}

/// A point layer's Default class read back as written: its text, font, size, colour, weight and
/// slant, letter spacing, halo, background, wrapping, line alignment, placement and offset, weight,
/// scale range, and its size, colour and angle by expression (#882 piece 14a-3).
#[test]
fn simple_labels_read_back_as_written() {
    use crate::symbology::{LabelBackground, LabelPlacement};
    let mut l = layer(GeometryType::Point);
    l.labels.enabled = true;
    let c = &mut l.labels.default;
    c.field = "name".into();
    c.size = 12.5;
    c.color = Rgba::new(20, 40, 60, 200);
    c.bold = true;
    c.italic = true;
    c.font = Some("Noto Serif".into());
    c.halo = true;
    c.halo_color = Some(Rgba::rgb(250, 240, 230));
    c.halo_width = Some(1.5);
    c.spacing = 0.75;
    c.background = Some(LabelBackground { radius: 1.25, ..LabelBackground::default() });
    c.wrap_char = Some(";".into());
    c.wrap_length = 12;
    c.line_align = TextAlign::Center;
    c.placement = LabelPlacement::AboveRight;
    c.offset = [3.0, -2.0];
    c.weight = 8;
    c.min_scale = Some(200_000.0);
    c.max_scale = Some(1_000.0);
    c.by.size = Some("\"pop\" / 1000".into());
    c.by.color = Some("'#ff0000'".into());
    c.by.angle = Some("\"turn\"".into());
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("labelsEnabled=\"1\"") && written.text.contains("<labeling type=\"simple\">"), "{}", written.text);
    // Its weight as QGIS's label priority, its features no obstacle (RustGIS's default).
    assert!(written.text.contains("priority=\"8\"") && written.text.contains("obstacle=\"0\""), "{}", written.text);
    let (back, report) = round_trip(&l);
    let (a, b) = (&l.labels.default, &back.labels.default);
    assert!(back.labels.enabled && back.labels.classes.is_empty(), "{:?}", back.labels);
    assert_eq!((&b.field, b.bold, b.italic, &b.font), (&a.field, a.bold, a.italic, &a.font));
    assert!(close(b.size, a.size) && close(b.spacing, a.spacing), "{b:?}");
    assert_eq!((b.color, b.halo, b.halo_color), (a.color, a.halo, a.halo_color));
    assert!(close(b.halo_width.unwrap(), 1.5), "{b:?}");
    assert_eq!(b.background, a.background);
    assert_eq!((&b.wrap_char, b.wrap_length, b.line_align, b.placement), (&a.wrap_char, a.wrap_length, a.line_align, a.placement));
    assert!(close(b.offset[0], 3.0) && close(b.offset[1], -2.0), "{b:?}");
    assert!(near(b.min_scale.unwrap(), 200_000.0) && near(b.max_scale.unwrap(), 1_000.0), "{b:?}");
    assert_eq!(b.by, a.by);
    // (Its priority, which the import doesn't read yet, is all it says.)
    assert!(report.notes.iter().all(|n| n.text.starts_with("label priorities")), "{:?}", report.notes);
}

/// Label classes as rule-based labels: each class a rule by its clause, a class switched off
/// written switched off, the Default class last; labels switched off read back switched off.
#[test]
fn label_classes_read_back_as_rules() {
    let mut l = layer(GeometryType::Polygon);
    l.labels.enabled = false;
    l.labels.default.field = "name".into();
    l.labels.default.where_ = Some("\"kind\" = 'b'".into());
    let class = |name: &str, clause: &str, size: f32| LabelClass {
        name: name.into(),
        where_: Some(clause.into()),
        size,
        ..l.labels.default.clone()
    };
    let big = class("Big", "\"pop\" > 1000", 14.0);
    let off = LabelClass { visible: false, ..class("Off", "\"kind\" = 'c'", 9.0) };
    l.labels.classes = vec![big.clone(), off];
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("labelsEnabled=\"0\"") && written.text.contains("<labeling type=\"rule-based\">"), "{}", written.text);
    assert!(written.text.contains("description=\"Off\" filter=\"&quot;kind&quot; = &apos;c&apos;\" active=\"0\""), "{}", written.text);
    assert!(written.notes.is_empty(), "{:?}", written.notes);
    let (back, _) = round_trip(&l);
    assert!(!back.labels.enabled, "{:?}", back.labels);
    // (The switched-off rule isn't read: it labels nothing.)
    let got: Vec<(&str, Option<&str>, f32)> = back.labels.classes.iter().map(|c| (c.name.as_str(), c.where_.as_deref(), c.size)).collect();
    assert_eq!(got, vec![("Big", Some("\"pop\" > 1000"), 14.0), ("Default", Some("\"kind\" = 'b'"), l.labels.default.size)]);
    assert!(!back.labels.default.visible, "{:?}", back.labels.default);
}

/// A line's labels along it: their repeat and overrun read back; their distance from the line is
/// written as QGIS's, above or below the line as it runs; placements QGIS has none of are said.
#[test]
fn line_labels_read_back_as_written() {
    use crate::symbology::LabelPlacement;
    let mut l = layer(GeometryType::Polyline);
    l.labels.enabled = true;
    let c = &mut l.labels.default;
    c.field = "name".into();
    c.placement = LabelPlacement::Curved;
    c.repeat = Some(150.0);
    c.overrun = Some(6.0);
    c.line_offset = -3.0;
    let written = write_style(&l).unwrap();
    assert!(
        written.text.contains("placement=\"3\"") && written.text.contains("dist=\"3\" distUnits=\"Point\" placementFlags=\"12\""),
        "{}",
        written.text
    );
    assert!(written.notes.is_empty(), "{:?}", written.notes);
    // No font of its own: QGIS's sans-serif (an empty family QGIS draws in a serif on some systems).
    assert!(written.text.contains("fontFamily=\"Sans Serif\""), "{}", written.text);
    let (back, _) = round_trip(&l);
    let b = &back.labels.default;
    assert_eq!(b.placement, LabelPlacement::Curved);
    assert!(close(b.repeat.unwrap(), 150.0) && close(b.overrun.unwrap(), 6.0), "{b:?}");
    // Above the line uses MapOrientation too (8 | 2 = 10), and an unset overrun writes RustGIS's
    // drawn default (size / 1.33 points) while an explicit 0 stays 0.
    l.labels.default.line_offset = 3.0;
    l.labels.default.size = 12.0;
    l.labels.default.overrun = None;
    let unset_overrun = write_style(&l).unwrap();
    assert!(unset_overrun.text.contains("dist=\"3\" distUnits=\"Point\" placementFlags=\"10\""), "{}", unset_overrun.text);
    let (back_unset, _) = round_trip(&l);
    assert!(close(back_unset.labels.default.overrun.unwrap(), (12.0_f64 / 1.33) as f32), "{:?}", back_unset.labels.default.overrun);
    l.labels.default.overrun = Some(0.0);
    assert!(write_style(&l).unwrap().text.contains("overrunDistance=\"0\""));
    // On the line at 0 (QGIS's own default is above it).
    l.labels.default.line_offset = 0.0;
    assert!(write_style(&l).unwrap().text.contains("placementFlags=\"1\""));
    // Beside a line's middle: centred on it, said.
    l.labels.default.placement = LabelPlacement::Above;
    let said = codes(&write_style(&l).unwrap()).into_iter().map(|(c, t)| (c, t.to_string())).collect::<Vec<_>>();
    assert_eq!(
        said,
        vec![(Some(LossCode::ApproximatedQgisExport), "labels above their lines' middles, written centred on them".to_string())]
    );
    // A polygon's curved along its centre line: centred, said.
    let mut p = layer(GeometryType::Polygon);
    p.labels.default.field = "name".into();
    p.labels.default.placement = LabelPlacement::Curved;
    let said = codes(&write_style(&p).unwrap()).into_iter().map(|(_, t)| t.to_string()).collect::<Vec<_>>();
    assert_eq!(said, vec!["polygon labels curved along their centre lines, written centred".to_string()]);
}

/// The label settings QGIS has none of, or a style doesn't hold yet, are said with their code;
/// labels by expressions QGIS may read otherwise are said too.
#[test]
fn label_settings_left_out_are_said() {
    use crate::symbology::MovedLabel;
    let mut l = layer(GeometryType::Point);
    l.labels.enabled = true;
    l.labels.obstacle_weight = 4;
    let c = &mut l.labels.default;
    c.field = "name".into();
    c.stack = true;
    c.min_size = Some(6.0);
    c.closest = Some(100.0);
    c.other_positions = true;
    c.show_all = true;
    c.slide = true;
    c.callout = Some(20.0);
    c.moved = vec![MovedLabel { id: 1, at: [8.0, 47.0], line: None }];
    c.by.text = Some("upper(\"name\") || ' ' || to_string(@map_scale)".into());
    c.offset = [0.0, -4.0];
    let written = write_style(&l).unwrap();
    // Automatic: centred above the point, from its symbol's edge (QGIS's cartographic placement
    // with only its top).
    assert!(
        written.text.contains("placement=\"6\" quadOffset=\"4\" offsetType=\"1\"")
            && written.text.contains("predefinedPositionOrder=\"T\""),
        "{}",
        written.text
    );
    let said = codes(&written);
    let has = |code: LossCode, start: &str| said.iter().any(|(c, t)| *c == Some(code) && t.starts_with(start));
    assert!(has(LossCode::DroppedQgisExport, "its label settings QGIS has no setting for (viewing distances, two lines"), "{said:?}");
    assert!(has(LossCode::DroppedQgisExport, "its label settings other places tried round a point, every label drawn"), "{said:?}");
    assert!(has(LossCode::DroppedQgisExport, "its labels moved by hand"), "{said:?}");
    let none = said.iter().find(|(_, t)| t.starts_with("its label settings QGIS has no setting for")).unwrap();
    assert!(none.1.contains("labels that slide along their lines when dragged"), "{said:?}");
    assert!(has(LossCode::ApproximatedQgisExport, "how much its labels keep off its features"), "{said:?}");
    assert!(has(LossCode::ApproximatedQgisExport, "its label text by the expression"), "{said:?}");
    assert!(has(LossCode::ApproximatedQgisExport, "label offsets of labels QGIS doesn't offset"), "{said:?}");
    assert!(written.text.contains("obstacle=\"1\" obstacleFactor=\"0.8\""), "{}", written.text);
    assert!(written.text.contains("isExpression=\"1\""), "{}", written.text);
    // `other_positions` is also said on non-repeated line labels and inside-polygon labels, and
    // left quiet when the renderer doesn't use it (a repeated line).
    let mut line = layer(GeometryType::Polyline);
    line.labels.enabled = true;
    line.labels.default.field = "name".into();
    line.labels.default.placement = crate::symbology::LabelPlacement::Curved;
    line.labels.default.other_positions = true;
    let line_written = write_style(&line).unwrap();
    assert!(
        codes(&line_written).iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("other places tried along a line")),
        "{:?}",
        codes(&line_written)
    );
    line.labels.default.repeat = Some(100.0);
    assert!(codes(&write_style(&line).unwrap()).is_empty());
    let mut poly = layer(GeometryType::Polygon);
    poly.labels.enabled = true;
    poly.labels.default.field = "name".into();
    poly.labels.default.other_positions = true;
    let poly_written = write_style(&poly).unwrap();
    assert!(
        codes(&poly_written)
            .iter()
            .any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("other places tried inside a polygon")),
        "{:?}",
        codes(&poly_written)
    );
}

/// A gradient along a line is written as QGIS's interpolated line, which reads back as it was, its
/// level too. QGIS's has no dashes or offset: a stroke with either is written in its middle colour,
/// said, as are a cap or join of another kind. A stroke in one colour, one whose gradient is of one
/// colour, or one drawn as markers, which don't take a gradient, is no interpolated line.
#[test]
fn a_gradient_along_a_line_reads_back_as_written() {
    let mut l = layer(GeometryType::Polyline);
    l.stroke_levels = true;
    let gradient = Some(crate::LineGradient { from: Rgba::new(255, 0, 0, 64), to: Rgba::rgb(0, 0, 255) });
    let under = LineStroke { color: Some(Rgba::rgb(9, 9, 9)), width: Some(5.0), level: Some(2), ..LineStroke::default() };
    let line = LineStroke { width: Some(2.0), level: Some(3), gradient, ..LineStroke::default() };
    l.line_strokes = vec![under, line];
    let written = write_style(&l).unwrap();
    assert_eq!(codes(&written), []);
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}\n{}", report.notes, written.text);
    assert_eq!(back.line_strokes.len(), 2);
    assert!(same_stroke(&back.line_strokes[0], &under) && same_stroke(&back.line_strokes[1], &line), "{:?}", back.line_strokes);
    assert_eq!((back.line_strokes[0].gradient, back.line_strokes[1].gradient), (None, gradient));

    // A colour by expression (#2524) isn't written, and is said once.
    l.symbol_by.gradient_to = Some("'red'".into());
    let written = write_style(&l).unwrap();
    let by = "the colours of its gradients from expressions, which a QGIS style written by RustGIS doesn't hold yet";
    assert_eq!(codes(&written).iter().map(|(_, said)| *said).collect::<Vec<_>>(), [by]);
    assert_eq!(round_trip(&l).0.line_strokes[1].gradient, gradient);
    l.symbol_by.gradient_to = None;

    let halfway =
        "its colour gradients along dashed or offset lines, written in the colour halfway along (QGIS's interpolated line has neither)";
    let dash = Dash::new(&[4.0, 2.0]);
    for st in [LineStroke { dash, ..line }, LineStroke { offset: 3.0, ..line }] {
        l.line_strokes = vec![st, st];
        assert_eq!(codes(&write_style(&l).unwrap()), [(Some(LossCode::ApproximatedQgisExport), halfway)]);
        let (back, _) = round_trip(&l);
        assert_eq!((back.line_strokes[0].color, back.line_strokes[0].gradient), (Some(Rgba::new(128, 0, 128, 160)), None));
        assert_eq!(back.line_strokes[0].dash.is_some(), st.dash.is_some());
    }
    l.line_strokes = vec![LineStroke { cap: LineCap::Butt, ..line }, LineStroke { join: LineJoin::Miter, ..line }];
    let ends = "the caps and joins of its lines that fade, which QGIS's interpolated line has no setting for";
    assert_eq!(codes(&write_style(&l).unwrap()), [(Some(LossCode::ApproximatedQgisExport), ends)]);

    let one = crate::LineGradient { from: Rgba::rgb(255, 0, 0), to: Rgba::rgb(255, 0, 0) };
    let plain = LineStroke { gradient: None, ..line };
    let kept = "its colour gradients on markers or arrows, kept but not drawn, which a QGIS style can't keep undrawn";
    let arrow = LineStroke { arrow: Some(Default::default()), ..line };
    for (plain, said) in [
        (plain, None),
        (LineStroke { gradient: Some(one), ..line }, None),
        (LineStroke { markers: Some(Default::default()), ..line }, Some(kept)),
        (arrow, Some(kept)),
    ] {
        l.line_strokes = vec![plain];
        let written = write_style(&l).unwrap();
        let said: Vec<_> = said.into_iter().map(|t| (Some(LossCode::DroppedQgisExport), t)).collect();
        assert_eq!((codes(&written), written.text.contains("InterpolatedLine")), (said, false), "{plain:?}");
    }

    // A colour kept under the gradient is the one QGIS shows with its ramp turned off.
    l.line_strokes = vec![LineStroke { color: Some(Rgba::rgb(1, 2, 3)), ..line }];
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("name=\"single_color\" type=\"QString\" value=\"1,2,3,255"), "{}", written.text);
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert!(same_stroke(&back.line_strokes[0], &l.line_strokes[0]), "{:?}", back.line_strokes);
    assert_eq!((back.line_strokes[0].color, back.line_strokes[0].gradient), (Some(Rgba::rgb(1, 2, 3)), gradient));
    l.merged = true;
    let merged = "the gradients along its merged lines: RustGIS fades each merged line on its own, which QGIS may not do";
    assert_eq!(codes(&write_style(&l).unwrap()), [(Some(LossCode::ApproximatedQgisExport), merged)]);
    l.line_strokes = vec![LineStroke { dash, ..line }];
    assert_eq!(codes(&write_style(&l).unwrap()), [(Some(LossCode::ApproximatedQgisExport), halfway)], "written in one colour");
    let mut points = layer(GeometryType::Point);
    points.line_strokes = vec![LineStroke { markers: Some(Default::default()), ..line }];
    assert!(codes(&write_style(&points).unwrap()).contains(&(Some(LossCode::DroppedQgisExport), kept)));
}

/// Markers and hash marks along a line, and arrows, read back as written: their places, interval,
/// offsets, turning, marks and colours.
#[test]
fn marker_hash_and_arrow_lines_read_back_as_written() {
    use crate::symbology::{ArrowHalf, ArrowHeads, LineArrow, LineMark, LineMarkers, Placements};
    let mut l = layer(GeometryType::Polyline);
    l.stroke_levels = true;
    let base = Symbol { stroke: Rgba::rgb(10, 20, 30), stroke_width: 1.5, ..Symbol::default_for(GeometryType::Polyline, 0) };
    l.renderer = Renderer::Single(base);
    let markers = LineMarkers {
        mark: LineMark::Marker(Marker::Triangle),
        size: 6.0,
        at: Placements::FIRST.with(Placements::LAST).with(Placements::MIDDLE),
        interval: 20.0,
        offset_along: 3.0,
        rotate: false,
        average_angle: 8.0,
        angle: 30.0,
        outline: Some(Rgba::rgb(0, 0, 0)),
    };
    let hash = LineMarkers { mark: LineMark::Hash, size: 9.0, angle: 45.0, outline: None, at: Placements::INTERVAL, ..markers };
    let arrow = LineArrow {
        start_width: 2.0,
        end_width: 4.0,
        head_length: 7.0,
        head_thickness: 5.0,
        heads: ArrowHeads::Both,
        half: ArrowHalf::Left,
        curved: false,
        per_segment: false,
        outline: Some(Rgba::rgb(200, 0, 0)),
    };
    l.line_strokes = vec![
        LineStroke { color: Some(Rgba::rgb(0, 120, 0)), width: Some(1.0), level: Some(0), arrow: Some(arrow), ..LineStroke::default() },
        LineStroke { width: Some(2.0), offset: -4.0, level: Some(1), markers: Some(hash), ..LineStroke::default() },
        LineStroke {
            color: Some(Rgba::rgb(0, 0, 200)),
            width: Some(0.5),
            offset: 2.0,
            level: Some(2),
            markers: Some(markers),
            ..LineStroke::default()
        },
    ];
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}\n{}", report.notes, written.text);
    assert_eq!(back.line_strokes.len(), 3, "{:?}", back.line_strokes);
    let [a, h, m] = &back.line_strokes[..] else { panic!("{:?}", back.line_strokes) };
    // The arrow: filled in its stroke's colour, outlined as wide as the stroke.
    let got = a.arrow.unwrap();
    assert_eq!((got.heads, got.half, got.curved, got.per_segment, got.outline), (arrow.heads, arrow.half, false, false, arrow.outline));
    for (x, y) in [(got.start_width, 2.0), (got.end_width, 4.0), (got.head_length, 7.0), (got.head_thickness, 5.0)] {
        assert!(close(x, y), "{got:?}");
    }
    assert_eq!(a.color, Some(Rgba::rgb(0, 120, 0)));
    assert!(close(a.width.unwrap(), 1.0) && a.level == Some(0));
    // The hash marks: in the symbol's line colour, which the stroke has none of its own of.
    let got = h.markers.unwrap();
    assert_eq!((got.mark, got.at, got.rotate), (LineMark::Hash, Placements::INTERVAL, false));
    assert!(close(got.size, 9.0) && close(got.angle, 45.0) && close(got.interval, 20.0) && close(got.offset_along, 3.0), "{got:?}");
    assert_eq!(h.color, Some(base.stroke));
    assert!(close(h.offset, -4.0) && close(h.width.unwrap(), 2.0) && h.level == Some(1), "{h:?}");
    // The markers.
    let got = m.markers.unwrap();
    assert_eq!((got.mark, got.at, got.outline, got.rotate), (markers.mark, markers.at, markers.outline, false));
    for (x, y) in [(got.size, 6.0), (got.angle, 30.0), (got.interval, 20.0), (got.offset_along, 3.0), (got.average_angle, 8.0)] {
        assert!(close(x, y), "{got:?}");
    }
    assert_eq!(m.color, Some(Rgba::rgb(0, 0, 200)));
    assert!(close(m.offset, 2.0) && close(m.width.unwrap(), 0.5) && m.level == Some(2), "{m:?}");
    // Written again, the same.
    assert_eq!(write_style(&back).unwrap().text, written.text);
    // A marker smaller than a point is written at a point, as RustGIS draws it, and said.
    l.line_strokes = vec![LineStroke { markers: Some(LineMarkers { size: 0.25, ..markers }), ..LineStroke::default() }];
    let written = write_style(&l).unwrap();
    assert!(
        codes(&written).iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.starts_with("markers smaller than a point"))
    );
    let (back, _) = round_trip(&l);
    assert!(close(back.line_strokes[0].markers.unwrap().size, MIN_MARKER_SIZE));
    // An image along a line is written as a circle, said.
    l.line_strokes = vec![LineStroke {
        markers: Some(LineMarkers { mark: LineMark::Marker(Marker::Picture(Default::default())), ..markers }),
        ..LineStroke::default()
    }];
    let written = write_style(&l).unwrap();
    assert!(codes(&written).iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.starts_with("its image markers")));
    // Hash marks of no width draw nothing, in QGIS too.
    l.line_strokes = vec![LineStroke { width: Some(0.0), markers: Some(hash), ..LineStroke::default() }];
    let written = write_style(&l).unwrap();
    assert!(written.text.contains("<Option name=\"line_style\" type=\"QString\" value=\"no\"/>"), "{}", written.text);
    let (back, _) = round_trip(&l);
    assert!(back.line_strokes.iter().all(|st| st.markers.is_none()), "{:?}", back.line_strokes);
    // An arrow and markers on one stroke: both, the arrow under the markers, at the stroke's level.
    l.line_strokes = vec![LineStroke { level: Some(3), arrow: Some(arrow), markers: Some(markers), ..LineStroke::default() }];
    let (back, _) = round_trip(&l);
    let [a, m] = &back.line_strokes[..] else { panic!("{:?}", back.line_strokes) };
    assert!(a.arrow.is_some() && a.markers.is_none() && m.markers.is_some() && m.arrow.is_none());
    assert_eq!((a.level, m.level), (Some(3), Some(3)));
}

/// Gradient and shapeburst fills read back as written: their colours and stops, how they run,
/// their points (the centroid too) and spread; a shapeburst's depth, blur and holes.
#[test]
fn gradient_and_shapeburst_fills_read_back_as_written() {
    use crate::fills::{GradientPoint, GradientShape, Spread, Stop, Stops};
    let mut l = layer(GeometryType::Polygon);
    let stops = Stops::new([Stop { at: 0.25, color: Rgba::rgb(255, 0, 0) }, Stop { at: 0.6, color: Rgba::new(0, 255, 0, 128) }]);
    let gradients = [
        FillPattern::Gradient {
            shape: GradientShape::Radial,
            color2: Rgba::rgb(0, 0, 90),
            stops,
            discrete: true,
            from: GradientPoint::CENTROID,
            to: GradientPoint::At([0.9, 0.2]),
            spread: Spread::Reflect,
            angle: 30.0,
            in_view: true,
        },
        FillPattern::Gradient {
            shape: GradientShape::Conical,
            color2: Rgba::rgb(9, 9, 9),
            stops: Stops::default(),
            discrete: false,
            from: GradientPoint::At([0.1, 0.3]),
            to: GradientPoint::CENTROID,
            spread: Spread::Repeat,
            angle: 0.0,
            in_view: false,
        },
        FillPattern::Shapeburst { color2: Rgba::rgb(1, 2, 3), stops, discrete: false, distance: Some(12.0), blur: 4, ignore_rings: true },
        FillPattern::Shapeburst {
            color2: Rgba::rgb(4, 5, 6),
            stops: Stops::default(),
            discrete: false,
            distance: None,
            blur: 0,
            ignore_rings: false,
        },
    ];
    l.fill_layers = gradients.iter().map(|&pattern| FillLayer { level: None, color: Some(Rgba::rgb(250, 240, 0)), pattern }).collect();
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}\n{}", report.notes, written.text);
    assert_eq!(back.fill_layers.len(), gradients.len());
    for (b, want) in back.fill_layers.iter().zip(&gradients) {
        assert_eq!(b.color, Some(Rgba::rgb(250, 240, 0)));
        assert_eq!(&b.pattern, want, "{}", written.text);
    }
    assert_eq!(write_style(&back).unwrap().text, written.text);
}

/// Sizes, colours and angles from fields or expressions: on a plain marker, line and fill, read
/// back as written (sizes turned into millimetres and back); a point's angle from a field, alone,
/// with an expression and counterclockwise; a class switched off that only expressions paint.
#[test]
fn data_defined_settings_read_back_as_written() {
    use crate::symbol_by::SymbolBy;
    let by = SymbolBy {
        // (Brackets in quoted text don't count where the size's factor is read back out.)
        size: Some("case when \"k\" = ')(' then \"pop\" / 1000 else (2) end".into()),
        fill: Some("case when \"kind\" = 'a' then '#ff0000' else '0,0,255,128' end".into()),
        stroke: Some("'#123456'".into()),
        stroke_width: Some("\"w\" * 2".into()),
        angle: Some("\"dir\" + 90".into()),
        ..SymbolBy::default()
    };
    for g in [GeometryType::Point, GeometryType::Polyline, GeometryType::Polygon] {
        let mut l = layer(g);
        l.symbol_by = match g {
            GeometryType::Point => by.clone(),
            GeometryType::Polyline => SymbolBy { stroke: by.stroke.clone(), stroke_width: by.stroke_width.clone(), ..SymbolBy::default() },
            _ => SymbolBy { size: None, angle: None, ..by.clone() },
        };
        let written = write_style(&l).unwrap();
        assert!(written.notes.is_empty(), "{g:?}: {:?}", codes(&written));
        let (back, report) = round_trip(&l);
        assert!(report.notes.is_empty(), "{g:?}: {:?}\n{}", report.notes, written.text);
        assert_eq!(back.symbol_by, l.symbol_by, "{g:?}: {}", written.text);
        assert_eq!(write_style(&back).unwrap().text, written.text);
    }
    // A point's angle from a field: alone, counterclockwise, and where an expression gives none.
    for (ccw, expression) in [(false, None), (true, None), (false, Some("\"dir\" + 90")), (true, Some("\"dir\" + 90"))] {
        let mut l = layer(GeometryType::Point);
        l.marker_rotation = Some(crate::symbology::MarkerRotation { field: "heading".into(), counterclockwise: ccw });
        l.symbol_by.angle = expression.map(str::to_string);
        let written = write_style(&l).unwrap();
        assert!(written.notes.is_empty(), "{:?}", codes(&written));
        let (back, report) = round_trip(&l);
        assert!(report.notes.is_empty(), "{:?}\n{}", report.notes, written.text);
        match expression {
            None => assert_eq!(back.marker_rotation, l.marker_rotation, "{}", written.text),
            Some(e) => {
                let field = if ccw { "-\"heading\"" } else { "\"heading\"" };
                assert_eq!(back.symbol_by.angle.as_deref(), Some(format!("coalesce(to_real({e}), {field})").as_str()), "{}", written.text);
            }
        }
    }
    // Several marks turn by a field as a whole; their colours by expression aren't held yet.
    let mut l = layer(GeometryType::Point);
    let mark = |size: f32| LineStroke {
        markers: Some(crate::symbology::LineMarkers { size, ..crate::symbology::LineMarkers::default() }),
        ..LineStroke::default()
    };
    l.line_strokes = vec![mark(12.0), mark(6.0)];
    l.marker_rotation = Some(crate::symbology::MarkerRotation { field: "heading".into(), counterclockwise: false });
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}\n{}", report.notes, written.text);
    assert_eq!(back.marker_rotation, l.marker_rotation);
    l.symbol_by.fill = by.fill.clone();
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    assert!(said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("on a marker of several marks")), "{said:?}");
    assert!(written.text.contains("&quot;heading&quot;") && !written.text.contains("fillColor"), "{}", written.text);
    // A line's size and angle aren't drawn: said.
    let mut l = layer(GeometryType::Polyline);
    l.symbol_by = by.clone();
    let said = codes(&write_style(&l).unwrap()).into_iter().map(|(c, t)| (c, t.to_string())).collect::<Vec<_>>();
    assert!(
        said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport)
            && t.starts_with("its sizes, fill colours and angles from fields or expressions, kept but not drawn")),
        "{said:?}"
    );
    // A class switched off that draws nothing of its own, painted by an expression: switched on.
    let mut l = layer(GeometryType::Point);
    let none = Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..Symbol::default_for(GeometryType::Point, 0) };
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), none)],
        other: Symbol::default_for(GeometryType::Point, 1),
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![],
        expression: None,
        keep_order: false,
        off: ["a".to_string()].into_iter().collect(),
        other_off: false,
        heading: None,
    };
    l.symbol_by.fill = by.fill.clone();
    // The rest switched off and drawing nothing of its own too: written, switched on.
    if let Renderer::Unique { other, other_off, .. } = &mut l.renderer {
        (*other, *other_off) = (none, true);
    }
    let written = write_style(&l).unwrap();
    assert!(!written.text.contains("render=\"false\""), "{}", written.text);
    assert_eq!(written.text.matches("<category value=\"\"").count(), 1, "{}", written.text);
    let said = codes(&written);
    assert!(said.iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.starts_with("classes switched off")), "{said:?}");
    let (back, _) = round_trip(&l);
    assert_eq!(back.symbol_by.fill, by.fill);
    // An outline of no colour of its own that an expression colours is drawn; one of no width of
    // its own that an expression widens too, as a hairline where it gives none (said).
    for g in [GeometryType::Point, GeometryType::Polygon] {
        let mut l = layer(g);
        let mut s = Symbol::default_for(g, 0);
        s.stroke = Rgba::TRANSPARENT;
        l.renderer = Renderer::Single(s);
        l.symbol_by.stroke = by.stroke.clone();
        let written = write_style(&l).unwrap();
        assert!(written.notes.is_empty(), "{g:?}: {:?}", codes(&written));
        assert!(written.text.contains("name=\"outline_style\" type=\"QString\" value=\"solid\""), "{g:?}: {}", written.text);
        s.stroke_width = 0.0;
        l.renderer = Renderer::Single(s);
        l.symbol_by.stroke_width = by.stroke_width.clone();
        let written = write_style(&l).unwrap();
        let said = codes(&written);
        assert!(
            said.iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.starts_with("outlines of no width")),
            "{said:?}"
        );
        let (back, _) = round_trip(&l);
        assert_eq!(back.symbol_by, l.symbol_by, "{g:?}");
    }
    // A polygon of no fill of its own that an expression fills is written solid with a transparent
    // base colour, so QGIS paints the expression's colour and draws nothing where it gives null.
    let mut l = layer(GeometryType::Polygon);
    let mut s = Symbol::default_for(GeometryType::Polygon, 0);
    s.fill = Rgba::TRANSPARENT;
    l.renderer = Renderer::Single(s);
    l.symbol_by.fill = by.fill.clone();
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    assert!(written.text.contains("name=\"style\" type=\"QString\" value=\"solid\""), "{}", written.text);
    assert!(written.text.contains("name=\"color\" type=\"QString\" value=\"0,0,0,0\""), "{}", written.text);
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}\n{}", report.notes, written.text);
    assert_eq!(back.symbol_by.fill, by.fill);
    assert_eq!(back.renderer.base_symbol().fill, Rgba::TRANSPARENT);
    // A switched-off stacked "all other values" painted by an expression is noted, not omitted silently.
    let mut l = layer(GeometryType::Polygon);
    let none_poly = Symbol { fill: Rgba::TRANSPARENT, stroke: Rgba::TRANSPARENT, ..Symbol::default_for(GeometryType::Polygon, 0) };
    l.renderer = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), Symbol::default_for(GeometryType::Polygon, 0))],
        other: none_poly,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: vec![],
        class_fills: Default::default(),
        other_fills: vec![FillLayer { color: Some(Rgba::TRANSPARENT), ..FillLayer::default() }],
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: true,
        heading: None,
    };
    l.symbol_by.fill = by.fill.clone();
    let said = codes(&write_style(&l).unwrap()).into_iter().map(|(c, t)| (c, t.to_string())).collect::<Vec<_>>();
    assert!(said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("on a polygon of several fills")), "{said:?}");
    // A line or polygon layer holding marker_rotation (kept but not drawn) reports it as undrawn.
    for g in [GeometryType::Polyline, GeometryType::Polygon] {
        let mut l = layer(g);
        l.marker_rotation = Some(crate::symbology::MarkerRotation { field: "heading".into(), counterclockwise: false });
        let said = codes(&write_style(&l).unwrap()).into_iter().map(|(c, t)| (c, t.to_string())).collect::<Vec<_>>();
        assert!(
            said.iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport)
                && t.starts_with("its angles from fields or expressions, kept but not drawn")),
            "{g:?}: {said:?}"
        );
    }
    // Fixed marks (`rotate: false`) do not receive field rotation; a turning mark with a static
    // angle of its own notes that QGIS turns by the field alone.
    let mut l = layer(GeometryType::Point);
    let fixed_mark = LineStroke {
        markers: Some(crate::symbology::LineMarkers { size: 10.0, rotate: false, ..crate::symbology::LineMarkers::default() }),
        ..LineStroke::default()
    };
    let tilted_mark = LineStroke {
        markers: Some(crate::symbology::LineMarkers { size: 8.0, angle: 30.0, rotate: true, ..crate::symbology::LineMarkers::default() }),
        ..LineStroke::default()
    };
    l.line_strokes = vec![fixed_mark, tilted_mark];
    l.marker_rotation = Some(crate::symbology::MarkerRotation { field: "heading".into(), counterclockwise: false });
    let written = write_style(&l).unwrap();
    assert_eq!(written.text.matches("data_defined_properties").count(), 2, "{}", written.text);
    let said = codes(&written);
    assert!(
        said.iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.starts_with("turned marks of an angle of their own")),
        "{said:?}"
    );
    // A full-length size expression survives the millimetre wrapper on round-trip.
    let mut l = layer(GeometryType::Point);
    let max = rustgis_data::query::MAX_LEN;
    let long = format!("1{} + 1", " ".repeat(max - 5));
    assert_eq!(long.chars().count(), max);
    l.symbol_by.size = Some(long.clone());
    let written = write_style(&l).unwrap();
    assert!(written.notes.is_empty(), "{:?}", codes(&written));
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(back.symbol_by.size.as_deref(), Some(long.as_str()));
}

/// Sizes and widths by a field's range of values are written as QGIS's size assistant, and read
/// back as they were: a point layer's beside its classes, a line's, and Proportional Symbols.
#[test]
fn sizes_by_a_fields_range_read_back_as_written() {
    use crate::symbol_by::{SizeBy, SizeScaling};
    let by =
        |scaling| SizeBy { field: "po\"p".into(), min: -10.5, max: 1e6, min_size: 4.3, max_size: 27.1, scaling, legend_values: Vec::new() };
    let a = Symbol { size: 7.7, stroke_width: 1.3, ..Symbol::default_for(GeometryType::Point, 0) };
    let b = Symbol { size: 11.1, stroke_width: 2.6, fill: Rgba::rgb(9, 90, 200), stroke: Rgba::rgb(200, 9, 9), ..a };
    let classes = |off: &[&str]| Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), a), ("b".into(), b)],
        other: a,
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: Vec::new(),
        class_fills: Default::default(),
        other_fills: Vec::new(),
        expression: None,
        keep_order: false,
        off: off.iter().map(|o| (*o).to_string()).collect(),
        other_off: false,
        heading: None,
    };
    let proportional = Renderer::Proportional {
        field: "v".into(),
        base: a,
        min_size: 4.0,
        max_size: 28.0,
        min: 0.0,
        max: 1234.5,
        legend_values: Vec::new(),
    };
    for (g, renderer, scaling) in [
        (GeometryType::Point, classes(&[]), Some(SizeScaling::Area)),
        (GeometryType::Point, classes(&[]), Some(SizeScaling::Radius)),
        (GeometryType::Polyline, classes(&[]), Some(SizeScaling::Radius)),
        (GeometryType::Polyline, Renderer::Single(b), Some(SizeScaling::Area)),
        (GeometryType::Point, proportional, None),
    ] {
        let mut l = layer(g);
        l.renderer = renderer;
        l.size_by = scaling.map(by);
        // Other settings by expression go beside it.
        l.symbol_by.stroke = Some("'#123456'".into());
        let written = write_style(&l).unwrap();
        assert!(written.notes.is_empty(), "{g:?}: {:?}", codes(&written));
        let (back, report) = round_trip(&l);
        assert!(report.notes.is_empty(), "{g:?}: {:?}\n{}", report.notes, written.text);
        assert_eq!((&back.size_by, &back.symbol_by), (&l.size_by, &l.symbol_by), "{g:?}: {}", written.text);
        if let (Renderer::Proportional { .. }, was) | (was, Renderer::Proportional { .. }) = (&back.renderer, &l.renderer) {
            assert_eq!(&back.renderer, was);
        }
        assert_eq!(write_style(&back).unwrap().text, written.text);
    }
    // A field's name as it is, spaces around it too.
    let mut l = layer(GeometryType::Point);
    l.renderer = classes(&[]);
    l.size_by = Some(SizeBy { field: " v ".into(), ..by(SizeScaling::Area) });
    let (back, _) = round_trip(&l);
    assert_eq!(back.size_by, l.size_by);
    // A class of no size hides its features of no value: read back as the expression that does.
    let mut l = layer(GeometryType::Point);
    l.renderer = Renderer::Proportional {
        field: "v".into(),
        base: Symbol { size: 0.0, ..a },
        min_size: 4.0,
        max_size: 28.0,
        min: 0.0,
        max: 9.0,
        legend_values: Vec::new(),
    };
    let (back, _) = round_trip(&l);
    assert!(matches!(back.renderer, Renderer::Single(_)));
    assert!(
        back.symbol_by
            .size
            .as_deref()
            .is_some_and(|e| e.starts_with("(CASE WHEN (\"v\") IS NULL THEN 0 ELSE scale_exp(\"v\", 0, 9, ") && e.contains(", 0.5) END)")),
        "{:?}",
        back.symbol_by
    );
}

/// What a size by a field's range of values loses, or QGIS draws otherwise, is said.
#[test]
fn sizes_by_a_fields_range_say_what_they_lose() {
    use crate::symbol_by::{SizeBy, SizeScaling};
    let by = SizeBy {
        field: "v".into(),
        min: 0.0,
        max: 9.0,
        min_size: 2.0,
        max_size: 9.0,
        scaling: SizeScaling::Radius,
        legend_values: Vec::new(),
    };
    let line = |s: Symbol, by: &SizeBy| {
        let mut l = layer(GeometryType::Polyline);
        l.renderer = Renderer::Single(s);
        l.size_by = Some(by.clone());
        l
    };
    let s = Symbol::default_for(GeometryType::Polyline, 0);
    let said = |l: &crate::Layer, code: LossCode, part: &str| {
        let written = write_style(l).unwrap();
        assert!(codes(&written).iter().any(|(c, t)| *c == Some(code) && t.contains(part)), "{part}: {:?}", codes(&written));
        written.text
    };
    // Stacked strokes.
    let mut l = line(s, &by);
    l.line_strokes = vec![LineStroke::default(), LineStroke { width: Some(1.0), ..LineStroke::default() }];
    assert!(
        !said(&l, LossCode::DroppedQgisExport, "its widths by a field's range of values on a line of several strokes")
            .contains("transformer")
    );
    // Under an expression, which takes its place.
    let mut l = line(s, &by);
    l.symbol_by.stroke_width = Some("\"w\"".into());
    assert!(!said(&l, LossCode::ApproximatedQgisExport, "under an expression's, left out").contains("transformer"));
    // No width: QGIS's hairline.
    said(&line(s, &SizeBy { min_size: 0.0, ..by.clone() }), LossCode::ApproximatedQgisExport, "hairlines");
    // A range QGIS takes for none; one just wider it doesn't.
    let narrow = |max: f64| line(s, &SizeBy { max, ..by.clone() });
    said(&narrow(1e-16), LossCode::ApproximatedQgisExport, "too narrow for QGIS");
    let wider = write_style(&narrow(1e-15)).unwrap();
    assert!(wider.notes.is_empty(), "{:?}", codes(&wider));
    // Markers under a point.
    let mut p = layer(GeometryType::Point);
    p.renderer = Renderer::Proportional {
        field: "v".into(),
        base: Symbol::default_for(GeometryType::Point, 0),
        min_size: 0.5,
        max_size: 9.0,
        min: 0.0,
        max: 1.0,
        legend_values: Vec::new(),
    };
    said(&p, LossCode::ApproximatedQgisExport, "markers smaller than a point by a field's range");
    if let Renderer::Proportional { legend_values, .. } = &mut p.renderer {
        *legend_values = vec![0.5];
    }
    said(&p, LossCode::DroppedQgisExport, "the values chosen for its legend of sizes");
    // Kept by a size by field that a single symbol leaves unused, they are in no legend to lose.
    p.size_by = Some(SizeBy { legend_values: vec![0.5], ..by });
    p.renderer = Renderer::Single(Symbol::default_for(GeometryType::Point, 0));
    let notes: Vec<String> = write_style(&p).unwrap().notes.iter().map(|n| n.text.clone()).collect();
    assert!(!notes.iter().any(|n| n.contains("legend of sizes")), "{notes:?}");
}

/// Points' hash marks are written as QGIS's line markers, cut square at their length, and read back.
#[test]
fn points_hash_marks_read_back_as_written() {
    use crate::symbology::{LineMark, LineMarkers, Placements};
    let hash = |angle: f32, width: f32| LineStroke {
        color: Some(Rgba::rgb(9, 90, 200)),
        width: Some(width),
        offset: 1.5,
        markers: Some(LineMarkers {
            mark: LineMark::Hash,
            size: 11.3,
            angle,
            offset_along: -2.5,
            at: Placements::FIRST,
            ..LineMarkers::default()
        }),
        ..LineStroke::default()
    };
    let mut l = layer(GeometryType::Point);
    l.line_strokes = vec![hash(0.0, 1.7), hash(90.0, 0.0)];
    l.marker_rotation = Some(crate::symbology::MarkerRotation { field: "heading".into(), counterclockwise: false });
    let written = write_style(&l).unwrap();
    assert_eq!(written.text.matches("name=\"name\" type=\"QString\" value=\"line\"").count(), 2, "{}", written.text);
    assert_eq!(written.text.matches("name=\"cap_style\" type=\"QString\" value=\"flat\"").count(), 2, "{}", written.text);
    let (back, report) = round_trip(&l);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(back.marker_rotation, l.marker_rotation);
    for (a, b) in back.line_strokes.iter().zip(&l.line_strokes) {
        let (m, was) = (a.markers.unwrap(), b.markers.unwrap());
        assert_eq!((m.mark, m.angle, a.color), (LineMark::Hash, was.angle, b.color));
        assert!(close(m.size, was.size) && close(m.offset_along, was.offset_along) && close(a.offset, b.offset), "{a:?}");
        assert!(close(a.width.unwrap(), b.width.unwrap()), "{a:?}");
    }
    assert_eq!(back.line_strokes.len(), 2);
    assert_eq!(write_style(&back).unwrap().text, written.text);
    // One alone stays a mark: no marker has its shape.
    l.line_strokes.truncate(1);
    l.marker_rotation = None;
    assert_eq!(round_trip(&l).0.line_strokes.len(), 1);
}

/// A marker of several marks scales with its size by an expression or a field's range, its offsets
/// too, written as QGIS sizes a symbol of several layers, and reads back so.
#[test]
fn sizes_of_stacked_marks_read_back_as_written() {
    use crate::symbol_by::{SizeBy, SizeScaling};
    use crate::symbology::{LineMark, LineMarkers, Placements};
    let mark = |mark: LineMark, size: f32, along: f32, across: f32| LineStroke {
        color: Some(Rgba::rgb(9, 90, 200)),
        width: Some(1.0),
        offset: across,
        markers: Some(LineMarkers { mark, size, offset_along: along, at: Placements::FIRST, ..LineMarkers::default() }),
        ..LineStroke::default()
    };
    let stack = |size: f32| {
        vec![
            mark(LineMark::Marker(Marker::Circle), size, 0.0, 0.0),
            mark(LineMark::Marker(Marker::Square), size / 2.0, 3.0, -1.5),
            mark(LineMark::Hash, size / 3.0, 0.0, 6.0),
        ]
    };
    let s = |size: f32| Symbol { size, ..Symbol::default_for(GeometryType::Point, 0) };
    let by = |scaling| SizeBy {
        field: "po\"p, (x)".into(),
        min: -10.5,
        max: 1e6,
        min_size: 4.3,
        max_size: 27.1,
        scaling,
        legend_values: Vec::new(),
    };
    // Classes of marks of different sizes, each its symbol's own.
    let classes = Renderer::Unique {
        field: "k".into(),
        classes: vec![("a".into(), s(12.0)), ("b".into(), s(18.0))],
        other: s(12.0),
        ramp: Default::default(),
        class_labels: Default::default(),
        other_label: None,
        class_strokes: [("a".to_string(), stack(12.0)), ("b".to_string(), stack(18.0))].into(),
        other_strokes: stack(12.0),
        class_fills: Default::default(),
        other_fills: Vec::new(),
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    let proportional = Renderer::Proportional {
        field: "v".into(),
        base: s(12.0),
        min_size: 4.0,
        max_size: 28.0,
        min: 0.0,
        max: 1234.5,
        legend_values: Vec::new(),
    };
    for (renderer, size, range) in [
        (Renderer::Single(s(12.0)), Some("\"v\" * (2 + 1)"), None),
        (classes.clone(), Some("\"v\""), None),
        (classes.clone(), None, Some(SizeScaling::Area)),
        (classes, None, Some(SizeScaling::Radius)),
        (proportional, None, None),
    ] {
        let mut l = layer(GeometryType::Point);
        l.renderer = renderer;
        l.line_strokes = stack(12.0);
        l.size_by = range.map(by);
        l.symbol_by.size = size.map(str::to_string);
        l.marker_rotation = Some(crate::symbology::MarkerRotation { field: "heading".into(), counterclockwise: false });
        let written = write_style(&l).unwrap();
        assert!(written.notes.is_empty(), "{:?}", codes(&written));
        assert!(written.text.contains("0.25*("), "{}", written.text);
        let (back, report) = round_trip(&l);
        assert!(report.notes.is_empty(), "{:?}\n{}", report.notes, written.text);
        assert_eq!((&back.size_by, &back.symbol_by), (&l.size_by, &l.symbol_by), "{}", written.text);
        assert_eq!(back.marker_rotation, l.marker_rotation);
        if matches!(l.renderer, Renderer::Proportional { .. }) {
            assert!(
                matches!(&back.renderer, Renderer::Proportional { field, min_size, max_size, .. }
                if field == "v" && close(*min_size, 4.0) && close(*max_size, 28.0)),
                "{:?}",
                back.renderer
            );
        }
        // (A style read back is written the same again.)
        assert_eq!(write_style(&back).unwrap().text, written.text);
    }
    // Marks larger than their symbol's size scale against it: the size is written for the largest.
    let mut l = layer(GeometryType::Point);
    l.renderer = Renderer::Single(s(6.0));
    l.line_strokes = stack(12.0);
    l.symbol_by.size = Some("\"v\"".into());
    let written = write_style(&l).unwrap();
    assert!(written.text.contains(&format!("(&quot;v&quot;) * {}", 2.0 * 25.4 / 96.0)), "{}", written.text);
    // The smallest square on top: the size read back is still the whole symbol's.
    let mut l = layer(GeometryType::Point);
    l.renderer = Renderer::Proportional {
        field: "v".into(),
        base: s(12.0),
        min_size: 4.0,
        max_size: 28.0,
        min: 0.0,
        max: 9.0,
        legend_values: Vec::new(),
    };
    l.line_strokes = stack(12.0);
    l.line_strokes.truncate(2);
    assert!(matches!(round_trip(&l).0.renderer, Renderer::Proportional { max, .. } if max == 9.0));
    // Marks RustGIS holds at their largest, which QGIS doesn't: said.
    if let Renderer::Proportional { max_size, .. } = &mut l.renderer {
        *max_size = 101.0;
    }
    assert!(codes(&write_style(&l).unwrap()).iter().any(|(_, t)| t.contains("than 100 points")));
    // Along-line offsets scaled past RustGIS's 10000-point limit: said.
    let mut far = layer(GeometryType::Point);
    far.renderer = Renderer::Proportional {
        field: "v".into(),
        base: s(10.0),
        min_size: 5.0,
        max_size: 20.0,
        min: 0.0,
        max: 9.0,
        legend_values: Vec::new(),
    };
    far.line_strokes = vec![mark(LineMark::Marker(Marker::Circle), 10.0, 6000.0, 0.0)];
    assert!(
        codes(&write_style(&far).unwrap()).iter().any(|(c, t)| *c == Some(LossCode::ApproximatedQgisExport) && t.contains("10000 points"))
    );
    // Mixed fixed and rotating marks with a field rotation and size expression keep each mark's flag.
    let mut mixed = layer(GeometryType::Point);
    mixed.renderer = Renderer::Single(s(12.0));
    mixed.line_strokes = stack(12.0);
    mixed.line_strokes.truncate(2);
    mixed.line_strokes[0].markers.as_mut().unwrap().rotate = false;
    mixed.line_strokes[1].markers.as_mut().unwrap().rotate = true;
    mixed.symbol_by.size = Some("\"v\"".into());
    mixed.marker_rotation = Some(crate::symbology::MarkerRotation { field: "heading".into(), counterclockwise: false });
    let (back, report) = round_trip(&mixed);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(back.marker_rotation, mixed.marker_rotation);
    let flags: Vec<bool> = back.line_strokes.iter().map(|st| st.markers.unwrap().rotate).collect();
    assert_eq!(flags, [false, true]);
    // Point strokes with no marker draw nothing: a size expression on them is dropped and said.
    let mut empty = layer(GeometryType::Point);
    empty.renderer = Renderer::Single(s(12.0));
    empty.line_strokes = vec![LineStroke { markers: None, ..LineStroke::default() }];
    empty.symbol_by.size = Some("\"v\"".into());
    assert!(
        codes(&write_style(&empty).unwrap())
            .iter()
            .any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("strokes with no marker"))
    );
    // A zero-length hash mark on top of a visible circle still round-trips the whole-symbol size.
    let mut zero_top = layer(GeometryType::Point);
    zero_top.renderer = Renderer::Single(s(12.0));
    zero_top.line_strokes = vec![mark(LineMark::Marker(Marker::Circle), 12.0, 0.0, 0.0), mark(LineMark::Hash, 0.0, 0.0, 0.0)];
    zero_top.symbol_by.size = Some("\"v\"".into());
    let (back, report) = round_trip(&zero_top);
    assert!(report.notes.is_empty(), "{:?}", report.notes);
    assert_eq!(back.symbol_by.size.as_deref(), Some("\"v\""));
    // A symbol of no size gives the marks nothing to scale against: said.
    l.renderer = Renderer::Single(s(0.0));
    l.symbol_by.size = Some("\"v\"".into());
    let written = write_style(&l).unwrap();
    assert!(!written.text.contains("data_defined_properties"), "{}", written.text);
    assert!(codes(&written).iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.contains("a symbol of no size")));
}
