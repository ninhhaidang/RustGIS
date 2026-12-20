//! A layer's look written as a QGIS style and read back (#882 piece 14a).

use super::*;
use crate::Symbol;
use crate::fills::{FillLayer, FillPattern};
use crate::symbology::{Dash, Glyph, LineCap, LineJoin, LineStroke, MIN_MARKER_SIZE, Marker};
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
    l.shadow = Some(Default::default());
    l.aggregation = Some(crate::effects::Aggregation { hexagons: true, size: 20.0, heat: None, cluster: None, displacement: None });
    l.renderer = Renderer::Proportional {
        field: "v".into(),
        base: Symbol::default_for(GeometryType::Point, 0),
        min_size: 4.0,
        max_size: 20.0,
        min: 0.0,
        max: 1.0,
    };
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    let has = |code: LossCode, start: &str| said.iter().any(|(c, t)| *c == Some(code) && t.starts_with(start));
    assert!(has(LossCode::DroppedQgisExport, "its labels"), "{said:?}");
    assert!(has(LossCode::DroppedQgisExport, "its drop shadow"), "{said:?}");
    assert!(has(LossCode::DroppedQgisExport, "its hexagon or square bins"), "{said:?}");
    assert!(has(LossCode::ApproximatedQgisExport, "its proportional symbols"), "{said:?}");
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
    };
    let written = write_style(&l).unwrap();
    let said = codes(&written);
    let has = |code: LossCode, start: &str| said.iter().any(|(c, t)| *c == Some(code) && t.starts_with(start));
    for start in [
        "its merged features",
        "its extrusion",
        "its reference scale",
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
/// said. On a line of a single symbol it sets the widths, which the style doesn't hold: said.
#[test]
fn a_size_by_field_unused_is_not_said() {
    let mut l = layer(GeometryType::Point);
    l.size_by =
        Some(serde_json::from_value(serde_json::json!({"field": "v", "min": 0.0, "max": 1.0, "min_size": 4.0, "max_size": 20.0})).unwrap());
    assert!(write_style(&l).unwrap().notes.is_empty(), "{:?}", codes(&write_style(&l).unwrap()));
    // On a line of a single symbol it sets the widths: said.
    let mut line = layer(GeometryType::Polyline);
    line.size_by = l.size_by.clone();
    let written = write_style(&line).unwrap();
    assert!(
        codes(&written).iter().any(|(c, t)| *c == Some(LossCode::DroppedQgisExport) && t.starts_with("its sizes")),
        "{:?}",
        codes(&written)
    );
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
        // What the style can't hold yet is said, and reads back otherwise: only a style written
        // whole must read back the same.
        if !once.notes.is_empty() {
            skipped.push(name);
            continue;
        }
        let (again, _) = round_trip(&first);
        let twice = write_style(&again).unwrap();
        assert_eq!(once.text, twice.text, "{name}");
        checked += 1;
    }
    assert!(checked >= 66, "{checked} corpus styles checked, {} said something left out: {skipped:?}", skipped.len());
}
