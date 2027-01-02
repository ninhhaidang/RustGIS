//! QGIS's interpolated lines as strokes that fade along the line (#2524), and back.

use super::*;
use crate::LineGradient;
use crate::layout::ElementKind;
use rustgis_data::GeometryType;

const RED: Rgba = Rgba::rgb(255, 0, 0);
const BLUE: Rgba = Rgba::rgb(0, 0, 255);
const HALFWAY: Rgba = Rgba::rgb(128, 0, 128);
const RED_TO_BLUE: [(&str, &str); 2] = [("0", "255,0,0,255"), ("10", "0,0,255,255,rgb:0,0,1,1")];

/// An interpolated line as QGIS 3.40 saves one: its ramp's `stops` (value, colour), its `settings`
/// over a new one's, and what sets its ends' values (`by`: the setting, the expression).
fn interpolated(stops: &[(&str, &str)], settings: &[(&str, &str)], by: &[(&str, &str)]) -> String {
    let items: String = stops
        .iter()
        .map(|(value, color)| {
            format!(r#"<Option type="Map"><Option name="color" type="QString" value="{color}"/><Option name="value" type="double" value="{value}"/></Option>"#)
        })
        .collect();
    let set = |k: &str, new: &str| settings.iter().find(|(name, _)| *name == k).map_or(new, |(_, v)| v).to_string();
    let plain: String = [
        ("coloring_method", "1"),
        ("line_width", "1"),
        ("line_width_unit", "MM"),
        ("single_color", "0,0,255,255"),
        ("width_varying_ignore_out_of_range", "0"),
        ("width_varying_is_variable_width", "0"),
        ("width_varying_maximum_value", "10"),
        ("width_varying_maximum_width", "3"),
        ("width_varying_minimum_value", "0"),
        ("width_varying_minimum_width", "1"),
        ("width_varying_use_absolute_value", "0"),
    ]
    .iter()
    .map(|(k, new)| format!(r#"<Option name="{k}" type="QString" value="{}"/>"#, set(k, new)))
    .collect();
    let by: String = by
        .iter()
        .map(|(k, e)| {
            format!(r#"<Option name="{k}" type="Map"><Option name="active" type="bool" value="true"/><Option name="expression" type="QString" value="{e}"/><Option name="type" type="int" value="3"/></Option>"#)
        })
        .collect();
    format!(
        r#"<layer class="InterpolatedLine" enabled="1" pass="0"><Option type="Map"><Option name="color_ramp_shader" type="Map">
        <Option name="color_ramp_shader_items_list" type="List">{items}</Option>
        <Option name="color_ramp_shader_type" type="int" value="{}"/><Option name="color_ramp_shader_value_out_of_range" type="int" value="{}"/>
        </Option>{plain}</Option><data_defined_properties><Option type="Map"><Option name="properties" type="Map">{by}</Option></Option></data_defined_properties></layer>"#,
        set("color_ramp_shader_type", "0"),
        set("color_ramp_shader_value_out_of_range", "0"),
    )
}

/// The values at its ends, as the settings of [`interpolated`].
fn from_to<'a>(from: &'a str, to: &'a str) -> [(&'static str, &'a str); 2] {
    [("lineStartColorValue", from), ("lineEndColorValue", to)]
}

/// A style of one `kind` symbol of opacity `alpha`, holding `layers`.
fn style(kind: &str, alpha: &str, layers: &str) -> String {
    format!(
        r#"<qgis version="3.40.5"><renderer-v2 type="singleSymbol"><symbols><symbol type="{kind}" name="0" alpha="{alpha}">{layers}</symbol></symbols></renderer-v2></qgis>"#
    )
}

fn read(qml: &str) -> (Style, Report) {
    let mut report = Report::default();
    let style = super::read_style(qml, "Flows", "", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    (style, report)
}

fn texts(report: &Report) -> Vec<&str> {
    report.notes.iter().map(|n| n.text.as_str()).collect()
}

/// A line drawn between two values of a ramp of two colours fades between them, whole, with nothing
/// to say: in either direction, over part of the ramp, and see-through as its symbol is.
#[test]
fn an_interpolated_line_fades_between_its_ends_colours() {
    let mm = 96.0 / 25.4;
    for (from, to, want) in [
        ("0", "10", LineGradient { from: RED, to: BLUE }),
        ("10", "0", LineGradient { from: BLUE, to: RED }),
        ("0", "5", LineGradient { from: RED, to: HALFWAY }),
    ] {
        let (s, report) = read(&style("line", "1", &interpolated(&RED_TO_BLUE, &[], &from_to(from, to))));
        assert_eq!(texts(&report), Vec::<&str>::new());
        let strokes = s.line_strokes.unwrap();
        // Its single colour is kept for when the gradient is taken off.
        assert_eq!((strokes.len(), strokes[0].gradient, strokes[0].color), (1, Some(want), Some(BLUE)));
        assert!((strokes[0].width.unwrap() - mm).abs() < 1e-3, "{strokes:?}");
        // What shows one colour (a chart, an outline) takes the one halfway.
        let Some(Renderer::Single(symbol)) = s.renderer else { panic!("{:?}", s.renderer) };
        assert_eq!(symbol.stroke, want.from.lerp(want.to, 0.5));
    }
    // A ramp that leaves out the values past it, with its range saved, saved as none, or not saved.
    let clipped = interpolated(&RED_TO_BLUE, &[("color_ramp_shader_value_out_of_range", "1")], &from_to("5", "10"));
    let range = |low: &str, high: &str| {
        let bound = |k: &str, v: &str| format!(r#"<Option name="color_ramp_shader_{k}_value" type="double" value="{v}"/>"#);
        let at = r#"<Option name="color_ramp_shader_type""#;
        clipped.replace(at, &format!("{}{}{at}", bound("minimum", low), bound("maximum", high)))
    };
    for layers in [clipped.clone(), range("nan", "nan"), range("5", "10")] {
        let (s, report) = read(&style("line", "1", &layers));
        assert_eq!(texts(&report), Vec::<&str>::new(), "{layers}");
        assert_eq!(s.line_strokes.unwrap()[0].gradient, Some(LineGradient { from: HALFWAY, to: BLUE }));
    }
    let (_, report) = read(&style("line", "1", &range("0", "4")));
    assert_eq!(texts(&report), ["interpolated lines whose values are all outside their colour ramp"]);
    let (s, _) = read(&style("line", "0.5", &interpolated(&RED_TO_BLUE, &[], &from_to("0", "10"))));
    let faded = LineGradient { from: Rgba::new(255, 0, 0, 128), to: Rgba::new(0, 0, 255, 128) };
    assert_eq!(s.line_strokes.unwrap()[0].gradient, Some(faded));
}

/// One in a single colour, or with one value at both ends, is a plain line.
#[test]
fn an_interpolated_line_of_one_colour_is_a_plain_line() {
    let single = interpolated(&RED_TO_BLUE, &[("coloring_method", "0")], &from_to("0", "10"));
    let level = interpolated(&RED_TO_BLUE, &[], &from_to("10", "10"));
    for layers in [single, level] {
        let (s, report) = read(&style("line", "1", &layers));
        assert_eq!(texts(&report), Vec::<&str>::new());
        let Some(Renderer::Single(symbol)) = s.renderer else { panic!("{:?}", s.renderer) };
        assert_eq!((symbol.stroke, s.line_strokes), (BLUE, Some(Vec::new())));
    }
}

/// What a fade between two colours doesn't hold is drawn as near as it can, and said once with the
/// import's code: other colours between, colours in steps, parts left undrawn past the ramp, ends
/// by a field. A ramp of no colours, one that shows only between the ends, and values or widths that
/// are all outside what is drawn draw nothing, said too.
#[test]
fn what_an_interpolated_line_loses_is_said() {
    let uneven = "interpolated lines whose colours aren't one even fade, drawn with the colours at their ends alone";
    let by_data = "interpolated lines whose values at their ends aren't two numbers (a field, an expression or none), drawn in one colour, the middle of their ramp";
    let three = [("0", "255,0,0,255"), ("5", "0,255,0,255"), ("10", "0,0,255,255")];
    let ends = Some(LineGradient { from: RED, to: BLUE });
    for (stops, settings, by, gradient, said) in [
        (&three[..], &[][..], from_to("0", "10"), ends, uneven),
        (&RED_TO_BLUE, &[("color_ramp_shader_type", "1")], from_to("0", "10"), ends, uneven),
        // Past the ramp: its last colour, or nothing.
        (&RED_TO_BLUE, &[], from_to("0", "20"), ends, uneven),
        (&RED_TO_BLUE, &[("color_ramp_shader_value_out_of_range", "1")], from_to("0", "20"), ends, uneven),
        (&RED_TO_BLUE, &[], from_to("0", "&quot;speed&quot;"), None, by_data),
        (&RED_TO_BLUE, &[], [("lineStartColorValue", "0"); 2], None, by_data),
    ] {
        let (s, report) = read(&style("line", "1", &interpolated(stops, settings, &by)));
        assert_eq!(texts(&report), [said], "{settings:?} {by:?}");
        assert_eq!(report.notes[0].loss, Some(LossCode::ApproximatedQgisImport));
        assert_eq!(s.line_strokes.unwrap().first().and_then(|st| st.gradient), gradient);
        let Some(Renderer::Single(symbol)) = s.renderer else { panic!("{:?}", s.renderer) };
        assert_eq!(symbol.stroke, HALFWAY);
    }
    let middle = [("0", "255,0,0,0"), ("5", "255,0,0,255"), ("10", "255,0,0,0")];
    let outside = "interpolated lines whose values are all outside their colour ramp";
    let narrow = "interpolated lines whose widths are all outside the range they are drawn in";
    let clipped = [("color_ramp_shader_value_out_of_range", "1")];
    let widths = [("coloring_method", "0"), ("width_varying_is_variable_width", "1"), ("width_varying_ignore_out_of_range", "1")];
    for (stops, settings, by, said) in [
        (&[][..], &[][..], from_to("0", "10"), "interpolated lines whose colour ramp has no colours"),
        (&middle, &[], from_to("0", "10"), "interpolated lines clear at both ends, which show only between them"),
        (&RED_TO_BLUE, &clipped, from_to("20", "30"), outside),
        (&RED_TO_BLUE, &clipped, from_to("-1", "-1"), outside),
        (&RED_TO_BLUE, &[("color_ramp_shader_type", "1")], from_to("12", "15"), outside),
        (&three, &[("color_ramp_shader_type", "2")], from_to("3", "3"), outside),
        (&[], &[("coloring_method", "0"), ("single_color", "red-ish")], from_to("0", "10"), "interpolated lines whose colour doesn't read"),
        (&[], &widths, [("lineStartWidthValue", "20"), ("lineEndWidthValue", "30")], narrow),
    ] {
        let (s, report) = read(&style("line", "1", &interpolated(stops, settings, &by)));
        assert_eq!(texts(&report), [said], "{settings:?} {by:?}");
        assert_eq!(report.notes[0].kind, NoteKind::Skipped);
        let Some(Renderer::Single(symbol)) = s.renderer else { panic!("{:?}", s.renderer) };
        assert_eq!(symbol.stroke.a(), 0);
    }
    let unread = [RED_TO_BLUE[0], ("five", "0,255,0,255"), RED_TO_BLUE[1]];
    let (s, report) = read(&style("line", "1", &interpolated(&unread, &[], &from_to("0", "10"))));
    assert_eq!(texts(&report), ["1 of an interpolated line's colour ramp colours, which don't read"]);
    assert_eq!((report.notes[0].kind, report.notes[0].loss), (NoteKind::Approximated, Some(LossCode::ApproximatedQgisImport)));
    assert_eq!(s.line_strokes.unwrap()[0].gradient, ends);
}

/// A ramp in steps gives an end the colour of the first step its value isn't past, the last one
/// without a bound; two ends in one step are one colour, whole. A ramp that jumps at an end's value
/// starts there with the colour on the line's side.
#[test]
fn an_interpolated_lines_ends_take_their_own_step() {
    let green = Rgba::rgb(0, 255, 0);
    let steps = [("5", "255,0,0,255"), ("10", "0,255,0,255"), ("inf", "0,0,255,255")];
    let jump = [("0", "255,0,0,255"), ("5", "0,255,0,255"), ("5", "0,0,255,255"), ("10", "255,0,0,255")];
    let discrete = [("color_ramp_shader_type", "1")];
    for (stops, settings, from, to, want, said) in [
        (&steps[..], &discrete[..], "0", "12", (RED, BLUE), true),
        (&steps, &discrete, "7", "12", (green, BLUE), true),
        (&steps, &discrete, "6", "9", (green, green), false),
        (&steps[2..], &discrete, "0", "1", (BLUE, BLUE), false),
        // Past the last step, nothing.
        (&steps[..2], &discrete, "7", "12", (green, green), true),
        // Exact values: a line of one value takes its colour.
        (&steps[..2], &[("color_ramp_shader_type", "2")], "10", "10", (green, green), false),
        (&steps[..2], &[("color_ramp_shader_type", "2")], "6", "10", (green, green), true),
        (&jump, &[], "5", "10", (BLUE, RED), false),
        (&jump, &[], "10", "5", (RED, BLUE), false),
        (&jump, &[], "5", "0", (green, RED), false),
    ] {
        let (s, report) = read(&style("line", "1", &interpolated(stops, settings, &from_to(from, to))));
        assert_eq!(!report.notes.is_empty(), said, "{from} to {to}: {:?}", texts(&report));
        let gradient = s.line_strokes.unwrap().first().and_then(|st| st.gradient);
        let Some(Renderer::Single(symbol)) = s.renderer else { panic!("{:?}", s.renderer) };
        let got = gradient.map_or((symbol.stroke, symbol.stroke), |g| (g.from, g.to));
        assert_eq!(got, want, "{from} to {to}");
    }
}

/// Graduated classes by an expression, drawn with their first class's symbol, keep its fade.
#[test]
fn graduated_classes_by_an_expression_keep_the_first_ones_fade() {
    let fading = interpolated(&RED_TO_BLUE, &[], &from_to("0", "10"));
    let qml = format!(
        r#"<qgis version="3.40.5"><renderer-v2 type="graduatedSymbol" attr="&quot;speed&quot; * 2"><ranges><range symbol="0" lower="0" upper="1" label=""/></ranges>
        <symbols><symbol type="line" name="0" alpha="1">{fading}</symbol></symbols></renderer-v2></qgis>"#
    );
    let (s, _) = read(&qml);
    assert!(matches!(s.renderer, Some(Renderer::Single(_))), "{:?}", s.renderer);
    assert_eq!(s.line_strokes.unwrap()[0].gradient, Some(LineGradient { from: RED, to: BLUE }));
}

/// A width between two values, from 1 mm at 0 to 3 mm at 10: the one halfway along, said where it
/// changes along the line, at its ends or only between them.
#[test]
fn an_interpolated_lines_width_is_the_one_halfway() {
    let varies = [("coloring_method", "0"), ("width_varying_is_variable_width", "1")];
    let absolute = [varies[0], varies[1], ("width_varying_use_absolute_value", "1")];
    let undrawn = [varies[0], varies[1], ("width_varying_ignore_out_of_range", "1")];
    let equal_bounds = [varies[0], varies[1], ("width_varying_minimum_value", "5"), ("width_varying_maximum_value", "5")];
    for (settings, from, to, want, said) in [
        (&varies[..], "0", "10", 2.0, true),
        (&varies, "5", "5", 2.0, false),
        (&varies, "10", "99", 3.0, false),
        (&undrawn, "10", "99", 3.0, true),
        (&varies, "0", "100", 3.0, true),
        (&absolute, "-10", "10", 1.0, true),
        (&varies, "-10", "-10", 1.0, false),
        (&absolute, "-10", "-10", 3.0, false),
        (&varies, "0", "&quot;speed&quot;", 2.0, true),
        (&equal_bounds, "10", "10", 3.0, false),
        (&equal_bounds, "2", "2", 1.0, false),
    ] {
        let by = [("lineStartWidthValue", from), ("lineEndWidthValue", to)];
        let (s, report) = read(&style("line", "1", &interpolated(&[], settings, &by)));
        let note = "interpolated lines whose width changes along them, drawn in one width, the one halfway";
        assert_eq!(texts(&report), if said { vec![note] } else { vec![] }, "{from} to {to}");
        let Some(Renderer::Single(symbol)) = s.renderer else { panic!("{:?}", s.renderer) };
        assert!((symbol.stroke_width - want * 96.0 / 25.4).abs() < 1e-3, "{from} to {to}: {}", symbol.stroke_width);
    }
}

/// A line wider than a stroke can be is drawn as wide as it can, and said, including when unit
/// conversion overflows `f64`, while an explicit 0 width stays 0 without a notice.
#[test]
fn an_interpolated_line_too_wide_is_said() {
    let too_wide = "interpolated lines wider than 50 points, drawn 50 wide";
    for width in ["20", "1e308"] {
        let (s, report) = read(&style("line", "1", &interpolated(&RED_TO_BLUE, &[("line_width", width)], &from_to("0", "10"))));
        assert_eq!(texts(&report), [too_wide], "width={width}");
        assert_eq!(s.line_strokes.unwrap()[0].width, Some(50.0), "width={width}");
    }
    let var_overflow = [
        ("coloring_method", "0"),
        ("width_varying_is_variable_width", "1"),
        ("width_varying_minimum_width", "1e308"),
        ("width_varying_maximum_width", "1e308"),
    ];
    let (s, report) =
        read(&style("line", "1", &interpolated(&[], &var_overflow, &[("lineStartWidthValue", "0"), ("lineEndWidthValue", "10")])));
    assert_eq!(texts(&report), [too_wide]);
    let Some(Renderer::Single(symbol)) = s.renderer else { panic!("{:?}", s.renderer) };
    assert_eq!(symbol.stroke_width, 50.0);

    let (s, report) = read(&style("line", "1", &interpolated(&RED_TO_BLUE, &[("line_width", "0")], &from_to("0", "10"))));
    assert_eq!(texts(&report), Vec::<&str>::new());
    assert_eq!(s.line_strokes.unwrap()[0].width, Some(0.0));
}

/// Transformers on interpolated-line endpoint properties are not silently ignored as plain numbers.
#[test]
fn a_transformer_on_interpolated_line_ends_is_said() {
    let tx = r#"<Option name="transformer" type="Map"><Option name="d" type="Map"><Option name="minValue" type="double" value="0"/><Option name="maxValue" type="double" value="10"/><Option name="minOutput" type="double" value="10"/><Option name="maxOutput" type="double" value="0"/><Option name="nullOutput" type="double" value="0"/></Option><Option name="t" type="int" value="0"/></Option>"#;
    let color_layer = interpolated(&RED_TO_BLUE, &[], &from_to("0", "10"))
        .replace(r#"<Option name="lineStartColorValue" type="Map">"#, &format!(r#"<Option name="lineStartColorValue" type="Map">{tx}"#));
    let (s, report) = read(&style("line", "1", &color_layer));
    assert_eq!(
        texts(&report),
        [
            "interpolated lines whose values at their ends aren't two numbers (a field, an expression or none), drawn in one colour, the middle of their ramp"
        ]
    );
    assert_eq!(report.notes[0].loss, Some(LossCode::ApproximatedQgisImport));
    assert_eq!(s.line_strokes, Some(Vec::new()));

    let varies = [("coloring_method", "0"), ("width_varying_is_variable_width", "1")];
    let width_layer = interpolated(&[], &varies, &[("lineStartWidthValue", "5"), ("lineEndWidthValue", "5")])
        .replace(r#"<Option name="lineStartWidthValue" type="Map">"#, &format!(r#"<Option name="lineStartWidthValue" type="Map">{tx}"#));
    let (_, report) = read(&style("line", "1", &width_layer));
    assert_eq!(texts(&report), ["interpolated lines whose width changes along them, drawn in one width, the one halfway"]);
}

/// A single-colour interpolated line at a symbol level above 0 keeps its stroke when symbol levels
/// are on so it draws above lower-level fading classes, and stays unstacked when levels are off.
#[test]
fn a_single_color_interpolated_line_keeps_its_symbol_level() {
    let fading = interpolated(&RED_TO_BLUE, &[], &from_to("0", "10"));
    let plain = interpolated(&RED_TO_BLUE, &[("coloring_method", "0")], &from_to("0", "10")).replace(r#"pass="0""#, r#"pass="7""#);
    for levels in [1, 0] {
        let qml = format!(
            r#"<qgis version="3.40.5"><renderer-v2 type="categorizedSymbol" attr="kind" symbollevels="{levels}">
            <categories><category symbol="0" value="fade" label="fade"/><category symbol="1" value="plain" label="plain"/></categories>
            <symbols><symbol type="line" name="0" alpha="1">{fading}</symbol><symbol type="line" name="1" alpha="1">{plain}</symbol></symbols>
            </renderer-v2></qgis>"#
        );
        let (s, report) = read(&qml);
        assert_eq!(texts(&report), Vec::<&str>::new());
        let Some(Renderer::Unique { class_strokes, .. }) = s.renderer else { panic!("{:?}", s.renderer) };
        if levels == 1 {
            assert_eq!(class_strokes["plain"].len(), 1);
            assert_eq!(class_strokes["plain"][0].level, Some(7));
        } else {
            assert!(!class_strokes.contains_key("plain"));
        }
    }
    // A lone plain line at pass > 0 with a data-defined colour keeps its expression at level 0
    // with an ApproximatedLevels notice instead of dropping the expression as "several strokes".
    let expr_line = r#"<qgis version="3.40.5"><renderer-v2 type="singleSymbol" symbollevels="1"><symbols><symbol type="line" name="0" alpha="1">
        <layer class="SimpleLine" enabled="1" pass="7"><Option type="Map"><Option name="line_color" value="0,0,255,255"/><Option name="line_width" value="1"/></Option>
        <data_defined_properties><Option type="Map"><Option name="properties" type="Map">
        <Option name="outlineColor" type="Map"><Option name="active" value="true"/><Option name="expression" value="'red'"/><Option name="type" value="3"/></Option>
        </Option></Option></data_defined_properties></layer></symbol></symbols></renderer-v2></qgis>"#;
    let (s, report) = read(expr_line);
    assert!(s.line_strokes.unwrap_or_default().is_empty());
    assert_eq!(s.symbol_by.as_ref().and_then(|b| b.stroke.as_deref()), Some("'red'"));
    assert!(
        report.notes.iter().any(|n| n.text.contains("drawn as the plain line, at level 0") && n.loss == Some(LossCode::ApproximatedLevels)),
        "{:?}",
        report.notes
    );
}

/// Where a line has one colour only, a fading one takes the colour halfway, and that is said: the
/// lines of a pattern fill, an annotation, a layout's line (also one with another over the fade); and
/// a style put on a layer of points or polygons, or of graphics.
#[test]
fn a_fading_line_where_only_one_colour_draws_is_said() {
    let fading = interpolated(&RED_TO_BLUE, &[], &from_to("0", "10"));
    let hatch = format!(r#"<layer class="LinePatternFill" enabled="1"><symbol type="line" name="l" alpha="1">{fading}</symbol></layer>"#);
    let (s, report) = read(&style("fill", "1", &hatch));
    assert_eq!(texts(&report), ["interpolated lines in line pattern fills, drawn in the colour halfway along them"]);
    assert_eq!(s.fill_layers.unwrap()[0].color, Some(HALFWAY));

    let over =
        r#"<layer class="SimpleLine" enabled="1"><Option type="Map"><Option name="line_color" value="255,0,0,255"/></Option></layer>"#;
    for (over, want) in [("", HALFWAY), (over, RED)] {
        let line = format!(r#"<symbol type="line" name="" alpha="1">{fading}{over}</symbol>"#);
        let qgs = format!(
            r#"<qgis><Layouts><Layout name="A"><LayoutItem type="65645" position="1,1,mm" size="10,1,mm"><nodes><node x="0" y="0"/><node x="10" y="0"/></nodes>{line}</LayoutItem></Layout></Layouts></qgis>"#
        );
        let mut report = Report::default();
        let p = super::read_project(&qgs, "/p", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
        let said = "its print layouts' lines with an interpolated line, drawn as one line in their top layer's colour, an interpolated one's halfway along it (1)";
        assert!(texts(&report).contains(&said), "{:?}", texts(&report));
        let color = p.layouts[0]
            .layout
            .elements
            .iter()
            .find_map(|e| if let ElementKind::Line { color, .. } = &e.kind { Some(*color) } else { None });
        assert_eq!(color, Some(want));
    }

    let (s, _) = read(&style("line", "1", &fading));
    let (line, polygon, point) = (GeometryType::Polyline, GeometryType::Polygon, GeometryType::Point);
    for (kind, graphics, said) in [(line, false, false), (polygon, false, true), (point, false, true), (line, true, true)] {
        let mut l = crate::Layer::new(1, rustgis_data::Dataset::new("l", kind, vec![]));
        l.graphics = graphics;
        s.apply(&mut l);
        let mut report = Report::default();
        s.check_line_gradients(&l, "l", &mut report);
        let note = "its interpolated lines, which draw only on a line layer (a polygon's outline has one colour)";
        assert_eq!(texts(&report), if said { vec![note] } else { vec![] }, "{kind:?}");
    }
    // Merged lines, whose fade QGIS may run over all of them at once.
    let mut l = crate::Layer::new(1, rustgis_data::Dataset::new("l", line, vec![]));
    let mut report = Report::default();
    Style { merged: true, ..s }.apply(&mut l);
    Style::default().check_line_gradients(&l, "l", &mut report);
    assert_eq!(texts(&report), Vec::<&str>::new(), "not this style's");
    let (s, _) = read(&style("line", "1", &fading));
    s.check_line_gradients(&l, "l", &mut report);
    assert_eq!(texts(&report), ["its merged features' interpolated lines: each merged line fades on its own, which QGIS may not do"]);
}

/// An annotation's interpolated line is drawn in the colour halfway, counted with the other symbols
/// drawn plainer than QGIS draws them.
#[test]
fn an_annotations_interpolated_line_is_said() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/qgis/generated/qgs");
    let text = std::fs::read_to_string(root.join("annotations-styled.qgs")).unwrap();
    let start = text.find(r#"<layer class="SimpleLine" enabled="1" id="{29d5d8ec"#).unwrap();
    let end = start + text[start..].find("</layer>").unwrap() + "</layer>".len();
    let fading = interpolated(&RED_TO_BLUE, &[], &from_to("0", "10"));
    let text = format!("{}{fading}{}", &text[..start], &text[end..]);
    let mut report = Report::default();
    let p = super::read_project(&text, "/p", &mut |_, _| Err((super::IMAGE_UNOPENED, false)), &mut report).unwrap();
    let layer = p.layers.iter().find(|l| l.kind == "annotation").unwrap();
    assert!(layer.annotations.iter().any(|a| a.graphic.kind == "line" && a.graphic.outline == Some(HALFWAY)));
    let said = "annotations' symbols of dashes, offsets, patterns, gradients or several layers, drawn in one colour and outline";
    assert!(texts(&report).iter().any(|t| t.contains(said)), "{:?}", texts(&report));
}

/// A width below 0, set for the whole line or reached halfway along one that varies, is taken as 0
/// and said.
#[test]
fn an_interpolated_line_of_a_negative_width_is_said() {
    let varies = [("width_varying_is_variable_width", "1"), ("width_varying_minimum_width", "-4"), ("width_varying_maximum_width", "-2")];
    let ends = [("lineStartColorValue", "0"), ("lineEndColorValue", "10"), ("lineStartWidthValue", "5"), ("lineEndWidthValue", "5")];
    let negative = "interpolated lines of a width below 0, taken as 0";
    for (settings, said) in [(&[("line_width", "-3")][..], vec![negative]), (&varies, vec![negative]), (&[("line_width", "0")], vec![])] {
        let (s, report) = read(&style("line", "1", &interpolated(&RED_TO_BLUE, settings, &ends)));
        assert_eq!(texts(&report), said, "{settings:?}");
        assert!(report.notes.iter().all(|n| n.loss == Some(LossCode::ApproximatedQgisImport)), "{:?}", report.notes);
        assert_eq!(s.line_strokes.unwrap()[0].width, Some(0.0), "{settings:?}");
    }
}
