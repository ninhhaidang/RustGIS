//! The GeoLens map plan: each renderer's style and loss items, the map's layers, basemap and view,
//! and the manifest checked against GeoLens's published schema, style cases and loss kinds
//! (vendored in `testdata/geolens/`, Apache-2.0 OR MIT).

use rustgis_data::FieldType;
use rustgis_map::symbology::{ClassMethod, LabelPlacement, LineStroke, Marker, Renderer, Symbol};
use rustgis_map::{Layer, Map, Ramp, Rgba};
use serde_json::{Value, json};

use super::map::{self, Shows};
use super::style::{self, Loss, LossKind, Losses};

const SCHEMA: &str = include_str!("../../../testdata/geolens/geolens-manifest-v2.schema.json");
const LOSS_KINDS: &str = include_str!("../../../testdata/geolens/geolens-loss-kinds.json");
const STYLE_CASES: &str = include_str!("../../../testdata/geolens/geolens-style-fixtures.json");

const POLYGONS: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"land_use":"residential","density":50,"name":"a","pop":1.5},"geometry":{"type":"Polygon","coordinates":[[[0,0],[1,0],[1,1],[0,0]]]}},
{"type":"Feature","properties":{"land_use":"park","density":499,"name":"b","pop":2.5},"geometry":{"type":"Polygon","coordinates":[[[1,1],[2,1],[2,2],[1,1]]]}},
{"type":"Feature","properties":{"land_use":null,"density":null,"name":"c","pop":3.5},"geometry":{"type":"Polygon","coordinates":[[[2,2],[3,2],[3,3],[2,2]]]}}]}"#;
const LINES: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"street":"Main"},"geometry":{"type":"LineString","coordinates":[[0,0],[1,1]]}}]}"#;
const POINTS: &str = r#"{"type":"FeatureCollection","features":[
{"type":"Feature","properties":{"name":"a","population":100},"geometry":{"type":"Point","coordinates":[0,0]}},
{"type":"Feature","properties":{"name":"b","population":600},"geometry":{"type":"Point","coordinates":[1,1]}},
{"type":"Feature","properties":{"name":"c","population":null},"geometry":{"type":"Point","coordinates":[2,2]}}]}"#;

fn rgb(hex: &str) -> Rgba {
    let n = u32::from_str_radix(hex.trim_start_matches('#'), 16).unwrap();
    Rgba::rgb((n >> 16) as u8, (n >> 8) as u8, n as u8)
}

fn sym(fill: &str, stroke: &str, stroke_width: f32, size: f32) -> Symbol {
    Symbol { fill: rgb(fill), stroke: rgb(stroke), stroke_width, size, marker: Marker::Circle }
}

/// A map holding one layer read from `geojson`.
fn map_with(geojson: &str, name: &str) -> (Map, u32) {
    let mut p = crate::Project::new("t");
    let (ds, _) = rustgis_data::io::read_geojson(geojson, name).unwrap();
    let m = p.map_mut();
    let id = m.add_dataset(ds);
    (m.clone(), id)
}

/// `l`'s style and loss items.
fn styled(l: &Layer) -> (style::Styled, Vec<Loss>) {
    let mut items = Vec::new();
    let st = style::vector(l, &l.dataset, &mut Losses { layer: &l.name, items: &mut items }).unwrap();
    (st, items)
}

fn kinds(loss: &[Loss]) -> Vec<(&str, &str)> {
    loss.iter().map(|l| (l.kind.name(), l.detail.as_str())).collect()
}

/// The GeoLens style case `id`'s layer.
fn case(id: &str) -> Value {
    let cases: Value = serde_json::from_str(STYLE_CASES).unwrap();
    cases["cases"].as_array().unwrap().iter().find(|c| c["id"] == id).unwrap_or_else(|| panic!("no style case {id}"))["layer"].clone()
}

fn paint(st: &style::Styled) -> Value {
    Value::Object(st.paint.clone())
}

#[test]
fn single_symbols_match_the_geolens_style_cases() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(Symbol { fill: rgb("4f7cac").with_alpha(153), ..sym("4f7cac", "1e3a5f", 1.5, 0.0) });
    let (st, loss) = styled(l);
    let want = case("polygon_single_fill");
    assert_eq!((paint(&st), st.style_config.clone().unwrap()), (want["paint"].clone(), want["style_config"].clone()));
    assert!(loss.is_empty(), "{loss:?}");

    let (mut m, id) = map_with(LINES, "streets");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(sym("d95f02", "d95f02", 2.0, 0.0));
    let (st, loss) = styled(l);
    assert_eq!((paint(&st), st.style_config), (case("line_solid")["paint"].clone(), None));
    assert!(loss.is_empty(), "{loss:?}");

    // One stacked stroke carries over, its dashes in line widths.
    l.renderer = Renderer::Single(sym("7570b3", "7570b3", 1.5, 0.0));
    l.line_strokes = vec![LineStroke { dash: rustgis_map::symbology::Dash::new(&[6.0, 3.0]), ..LineStroke::default() }];
    let (st, loss) = styled(l);
    assert_eq!(paint(&st), case("line_dashed")["paint"]);
    assert!(loss.is_empty(), "{loss:?}");

    let (mut m, id) = map_with(POINTS, "sites");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(sym("1b9e77", "ffffff", 1.0, 12.0));
    let (st, loss) = styled(l);
    assert_eq!((paint(&st), st.style_config), (case("point_circle")["paint"].clone(), None));
    assert!(loss.is_empty(), "{loss:?}");
}

#[test]
fn unique_values_are_categories_with_their_labels_and_a_null_branch() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    let class = |fill: &str| Symbol { fill: rgb(fill).with_alpha(204), ..sym(fill, "ffffff", 0.5, 0.0) };
    l.renderer = Renderer::Unique {
        field: "land_use".into(),
        classes: vec![("residential".into(), class("fdbf6f")), ("commercial".into(), class("e31a1c")), ("park".into(), class("33a02c"))],
        other: class("cccccc"),
        ramp: Ramp::Greys,
        class_labels: [("residential", "Residential"), ("commercial", "Commercial"), ("park", "Park")]
            .into_iter()
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .collect(),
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
    let (st, loss) = styled(l);
    let want = case("polygon_categorized");
    assert_eq!((paint(&st), st.style_config.clone().unwrap()), (want["paint"].clone(), want["style_config"].clone()));
    assert!(loss.is_empty(), "{loss:?}");

    // A heading over the classes (#2549) has no place in GeoLens's style: said, the rest the same.
    let headed = |l: &mut rustgis_map::Layer, text: Option<&str>| {
        let Renderer::Unique { heading, .. } = &mut l.renderer else { panic!() };
        *heading = text.map(str::to_string);
    };
    headed(l, Some("Land use"));
    let (with_heading, loss) = styled(l);
    assert_eq!((paint(&with_heading), with_heading.style_config), (paint(&st), st.style_config));
    assert_eq!(kinds(&loss), [("symbol_style", "the heading over its classes is left out")]);
    headed(l, None);

    // A null class of its own is the null branch's colour; a decimal value can't be matched.
    if let Renderer::Unique { classes, .. } = &mut l.renderer {
        classes.push(("<Null>".into(), class("000000")));
        classes.push(("2.5".into(), class("111111")));
        classes.push(("7".into(), class("222222")));
    }
    l.dataset.fields.iter_mut().find(|f| f.name == "land_use").unwrap().ty = FieldType::Double;
    let (st, loss) = styled(l);
    assert_eq!(st.paint["fill-color"][2], "#000000", "{}", paint(&st));
    assert_eq!(
        st.style_config.unwrap()["categories"],
        json!([{"value": 7, "label": "7", "color": "#222222"}]),
        "a number field's classes are matched as whole numbers"
    );
    assert_eq!(
        kinds(&loss),
        [(
            "rule_style",
            "4 class values GeoLens can't match are drawn in the other values' colour: residential, commercial, park and 1 more"
        )]
    );

    // Classes by expression have no field to match on.
    if let Renderer::Unique { expression, .. } = &mut l.renderer {
        *expression = Some("upper(land_use)".into());
    }
    let (st, loss) = styled(l);
    assert_eq!(
        (st.paint["fill-color"].clone(), st.style_config),
        (json!("#cccccc"), Some(json!({"builder": {"outline_color": "#ffffff", "outline_width": 0.5}})))
    );
    assert_eq!(
        kinds(&loss),
        [("rule_style", "6 classes by the expression upper(land_use) are drawn in one colour: GeoLens matches classes on a field")]
    );
    headed(l, Some("Land use"));
    let (_, loss) = styled(l);
    assert_eq!(kinds(&loss).get(1), Some(&("symbol_style", "the heading over its classes is left out")));
}

#[test]
fn graduated_colors_send_their_bounds_as_manual_breaks() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    l.dataset.fields.iter_mut().find(|f| f.name == "density").unwrap().ty = FieldType::Integer;
    let class = |fill: &str| Symbol { fill: rgb(fill).with_alpha(204), ..sym(fill, "ffffff", 0.5, 0.0) };
    // RustGIS's bounds are each class's highest value; GeoLens steps up at the next one.
    l.renderer = Renderer::Graduated {
        normalization: None,
        field: "density".into(),
        breaks: vec![99.0, 499.0, 1999.0, rustgis_map::symbology::OPEN_ABOVE],
        symbols: vec![class("fee5d9"), class("fcae91"), class("fb6a4a"), class("cb181d")],
        ramp: Ramp::Greys,
        method: ClassMethod::NaturalBreaks,
        min: rustgis_map::symbology::OPEN_BELOW,
        classes: 4,
        class_labels: Default::default(),
        class_strokes: Default::default(),
        class_fills: Default::default(),
        off: Default::default(),
    };
    let (st, loss) = styled(l);
    let mut want = case("polygon_graduated_color");
    // RustGIS draws a feature without a value as the lowest class, not in a colour of its own.
    want["style_config"]["nullColor"] = json!("#fee5d9");
    want["paint"]["fill-color"][2] = json!("#fee5d9");
    assert_eq!((paint(&st), st.style_config.clone().unwrap()), (want["paint"].clone(), want["style_config"].clone()));
    // 499 sits on a bound: it stays in the lower class, drawn as RustGIS draws it, and only the
    // bound GeoLens's legend shows moves (to 500), which isn't worth a loss item.
    assert!(loss.is_empty(), "{loss:?}");
    if let Renderer::Graduated { normalization, .. } = &mut l.renderer {
        *normalization = Some("area".into());
    }
    let (one, loss) = styled(l);
    assert!(one.paint["fill-color"].is_string(), "{}", paint(&one));
    assert!(loss.iter().any(|item| item.detail.contains("normalized classes")), "{loss:?}");
}

#[test]
fn proportional_sizes_become_size_classes() {
    let (mut m, id) = map_with(POINTS, "sites");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Proportional {
        field: "population".into(),
        base: sym("3182bd", "ffffff", 1.0, 8.0),
        min_size: 4.0,
        max_size: 24.0,
        min: 100.0,
        max: 600.0,
        legend_values: Vec::new(),
    };
    l.renderer = match &l.renderer {
        Renderer::Proportional { field, base, min_size, max_size, min, max, legend_values: _ } => Renderer::Proportional {
            field: field.clone(),
            base: Symbol { marker: Marker::Square, ..*base },
            min_size: *min_size,
            max_size: *max_size,
            min: *min,
            max: *max,
            legend_values: Vec::new(),
        },
        r => r.clone(),
    };
    let (st, loss) = styled(l);
    // Each class at the size RustGIS draws its middle value: half of 4 + 20 × √t points.
    let sizes = [5.16, 7.48, 9.07, 10.37, 11.49];
    assert_eq!(
        st.paint["circle-radius"],
        json!([
            "case",
            ["==", ["get", "population"], null],
            0,
            ["step", ["get", "population"], sizes[0], 200, sizes[1], 300, sizes[2], 400, sizes[3], 500, sizes[4]]
        ]),
    );
    assert_eq!(
        st.style_config.unwrap(),
        json!({"mode": "graduated", "target": "radius", "column": "population", "classCount": 5, "method": "manual",
            "breaks": [200, 300, 400, 500], "sizes": sizes, "sizeRange": [2, 12]})
    );
    assert_eq!(
        kinds(&loss),
        [
            ("symbol_style", "Square markers drawn as circles"),
            ("symbol_style", "sizes that grow with population are drawn in 5 size classes"),
            ("symbol_style", "features without a value are hidden in GeoLens and drawn at the base size in RustGIS"),
        ]
    );
    // The values chosen for its legend (#3388) have no place in GeoLens's style: said.
    if let Renderer::Proportional { legend_values, .. } = &mut l.renderer {
        *legend_values = vec![200.0, 500.0];
    }
    let (_, loss) = styled(l);
    assert_eq!(kinds(&loss).last(), Some(&("symbol_style", "the values chosen for its legend of sizes are left out")));
}

#[test]
fn labels_carry_their_field_size_colours_and_place() {
    let (mut m, id) = map_with(POINTS, "sites");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(sym("1b9e77", "ffffff", 1.0, 10.0));
    l.labels.enabled = true;
    // A label's points are 1/72 inch, GeoLens's pixels 1/96; the symbols' sizes are pixels in both.
    let c = &mut l.labels.default;
    (c.field, c.size, c.color, c.halo, c.halo_color, c.placement) =
        ("name".into(), 9.0, rgb("1f2937"), true, Some(rgb("ffffff")), LabelPlacement::Above);
    let (st, loss) = styled(l);
    assert_eq!(st.label_config.unwrap(), case("point_label_halo")["label_config"]);
    assert!(loss.is_empty(), "{loss:?}");

    let (mut m, id) = map_with(LINES, "streets");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(sym("6b7280", "6b7280", 3.0, 0.0));
    l.labels.enabled = true;
    let c = &mut l.labels.default;
    (c.field, c.size, c.color, c.halo, c.halo_color, c.halo_width, c.placement) =
        ("street".into(), 8.25, rgb("374151"), true, Some(rgb("ffffff")), Some(0.75), LabelPlacement::Curved);
    let (st, loss) = styled(l);
    let want = case("line_label_along_line");
    assert_eq!((paint(&st), st.label_config.unwrap()), (want["paint"].clone(), want["label_config"].clone()));
    assert!(loss.is_empty(), "{loss:?}");

    // What the builder has no setting for, other classes, and a label by an expression.
    let c = &mut l.labels.default;
    (c.bold, c.font) = (true, Some("Serif".into()));
    l.labels.classes.push(rustgis_map::symbology::LabelClass { name: "Major".into(), ..l.labels.default.clone() });
    let (_, loss) = styled(l);
    assert_eq!(
        kinds(&loss),
        [("label_style", "1 label classes besides Default aren't published"), ("label_style", "not published: bold, the font")]
    );
    l.labels.classes.clear();
    (l.labels.default.bold, l.labels.default.font, l.labels.default.slide) = (false, None, true);
    assert_eq!(kinds(&styled(l).1), [("label_style", "not published: labels that slide along their lines when dragged")]);
    // A label moved by hand, along its line or off it, however its class's labels move.
    let line = Some(rustgis_map::line_place::LinePlace { along: 0.5, side: rustgis_map::line_place::LineSide::Left });
    for line in [line, None] {
        l.labels.default.moved = vec![rustgis_map::symbology::MovedLabel { id: 1, at: [8.0, 47.0], line }];
        l.labels.default.slide = true;
        let both = "not published: labels that slide along their lines when dragged, the places labels were moved to by hand";
        assert_eq!(kinds(&styled(l).1), [("label_style", both)]);
        l.labels.default.slide = false;
        assert_eq!(kinds(&styled(l).1), [("label_style", "not published: the places labels were moved to by hand")]);
    }
    l.labels.default.moved.clear();
    l.labels.classes.push(rustgis_map::symbology::LabelClass { name: "Major".into(), ..l.labels.default.clone() });
    l.labels.default.field = "upper(street)".into();
    let (st, loss) = styled(l);
    assert_eq!(st.label_config, None);
    let by_expression = ("label_style", "labels from an expression aren't published, as GeoLens labels from one field");
    assert_eq!(kinds(&loss)[1], by_expression);

    // The text's expression is drawn in place of the class's field; the other expressions vary the
    // field's own label.
    l.labels.classes.clear();
    l.labels.default =
        rustgis_map::symbology::LabelClass { field: "street".into(), ..rustgis_map::symbology::LabelClass::default_for(&l.dataset) };
    l.labels.default.by.text = Some("upper(street)".into());
    let (st, loss) = styled(l);
    assert_eq!((st.label_config, kinds(&loss)), (None, vec![by_expression]));
    l.labels.default.by =
        rustgis_map::label_by::LabelBy { text: None, size: Some("9".into()), color: Some("'red'".into()), angle: Some("30".into()) };
    let (st, loss) = styled(l);
    assert_eq!(st.label_config.unwrap()["column"], "street");
    let varied = "not published: sizes from an expression, colours from an expression, angles from an expression";
    assert_eq!(kinds(&loss), [("label_style", varied)]);
}

#[test]
fn a_strokes_own_colour_replaces_the_symbols_opacity() {
    let (mut m, id) = map_with(LINES, "streets");
    let l = m.layer_mut(id).unwrap();
    let base = sym("6b7280", "6b7280", 3.0, 0.0);
    l.renderer = Renderer::Single(Symbol { stroke: base.stroke.with_alpha(128), ..base });
    let half = paint(&styled(l).0)["line-opacity"].clone();
    assert_ne!(half, json!(1));
    for (color, opacity) in [(Some(rgb("ff0000")), json!(1)), (Some(rgb("ff0000").with_alpha(128)), half.clone()), (None, half.clone())] {
        l.line_strokes = vec![LineStroke { color, ..Default::default() }];
        assert_eq!(paint(&styled(l).0)["line-opacity"], opacity, "{color:?}");
    }

    // A gradient of one colour is that colour, with nothing to say.
    let gradient = Some(rustgis_map::LineGradient { from: rgb("ff0000"), to: rgb("ff0000") });
    l.line_strokes = vec![LineStroke { gradient, ..Default::default() }];
    let (st, loss) = styled(l);
    assert_eq!((paint(&st)["line-color"].clone(), kinds(&loss)), (json!("#ff0000"), vec![]));

    // A gradient along the line has no counterpart: its middle colour, said.
    let gradient = Some(rustgis_map::LineGradient { from: rgb("ff0000"), to: rgb("0000ff") });
    l.line_strokes = vec![LineStroke { gradient, ..Default::default() }];
    let (st, loss) = styled(l);
    assert_eq!(paint(&st)["line-color"], json!("#800080"));
    assert_eq!(kinds(&loss), [("symbol_style", "a colour gradient along the line is drawn in its middle colour")]);
}

/// The scale denominator that is MapLibre zoom `z`, by GeoLens's publishing constant.
fn scale_at(z: f64) -> f64 {
    591_657_550.5 / 2f64.powf(z + 1.0)
}

#[test]
fn scale_limits_become_zoom_limits_and_those_past_the_range_are_clamped() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(Symbol { fill: rgb("a6cee3").with_alpha(128), ..sym("a6cee3", "1e3a5f", 1.0, 0.0) });
    (l.min_scale, l.max_scale) = (Some(scale_at(10.0)), Some(scale_at(16.0)));
    l.labels.enabled = true;
    (l.labels.default.field, l.labels.default.min_scale) = ("name".into(), Some(scale_at(13.0)));
    let (st, loss) = styled(l);
    let want = case("polygon_zoom_limits");
    assert_eq!((st.min_zoom, st.max_zoom), (want["min_zoom"].as_f64(), want["max_zoom"].as_f64()));
    assert_eq!(st.label_config.unwrap()["minZoom"], want["label_config"]["minZoom"]);
    assert!(loss.is_empty(), "{loss:?}");

    // The same constant as GeoLens's ArcGIS translator, to one decimal, wherever the map is.
    (l.min_scale, l.max_scale) = (Some(73_957_193.812_5), Some(100_000.0));
    let (st, _) = styled(l);
    assert_eq!((st.min_zoom, st.max_zoom), (Some(2.0), Some(11.5)));

    // A minimum zoom at or below 0 limits nothing; one past 24 is moved to 24.
    (l.min_scale, l.max_scale) = (Some(scale_at(-1.0)), Some(scale_at(25.0)));
    let (st, loss) = styled(l);
    assert_eq!((st.min_zoom, st.max_zoom), (None, None));
    assert!(loss.is_empty(), "{loss:?}");
    (l.min_scale, l.max_scale) = (Some(scale_at(26.0)), Some(scale_at(-2.0)));
    let (st, loss) = styled(l);
    assert_eq!((st.min_zoom, st.max_zoom), (Some(24.0), Some(0.0)));
    assert_eq!(kinds(&loss).iter().map(|k| k.0).collect::<Vec<_>>(), ["scale_range_clamped", "scale_range_clamped"]);
}

#[test]
fn effects_and_stacks_geolens_has_no_setting_for_are_loss_items() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(sym("4f7cac", "1e3a5f", 1.0, 0.0));
    let (_, clean) = styled(l);
    assert!(clean.is_empty(), "{clean:?}");
    l.blend = rustgis_map::effects::Blend::Multiply;
    l.feature_blend = rustgis_map::effects::Blend::Add;
    l.fill_layers = vec![Default::default(), Default::default()];
    l.extrusion = Some(rustgis_map::effects::Extrusion { field: Some("density".into()), factor: 2.0, ..Default::default() });
    let (st, loss) = styled(l);
    assert_eq!(
        st.style_config.unwrap()["builder"],
        json!({"outline_color": "#1e3a5f", "outline_width": 1, "height_column": "density", "height_scale": 2})
    );
    assert_eq!(
        kinds(&loss),
        [
            ("symbol_style", "2 stacked fills are drawn as the symbol's fill colour"),
            ("symbol_style", "not published: Multiply blending, Additive blending of its features"),
        ]
    );
}

#[test]
fn loss_items_are_sent_as_one_line_whatever_the_layer_is_called() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    l.name = "north\nparcels\u{2028}2024\t".into();
    l.blend = rustgis_map::effects::Blend::Multiply;
    let shows = |l: &Layer| Shows::Upload(format!("k-l{}", l.id));
    let plan = map::plan(&m, "k", &shows, &[]).unwrap();
    let items = plan.entry["loss_report"]["items"].as_array().unwrap();
    assert!(items.iter().any(|i| i["path"] == "layers[north parcels 2024 ].style"), "{items:?}");
    for text in items.iter().flat_map(|i| [&i["path"], &i["detail"]]).filter_map(Value::as_str) {
        assert!(!text.chars().any(|c| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')), "{text:?}");
    }
}

#[test]
fn a_view_and_its_bookmarks_keep_the_way_they_face_and_their_tilt() {
    let (mut m, _) = map_with(POLYGONS, "parcels");
    let planned = |m: &Map| map::plan(m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
    let tilts = |p: &map::MapPlan| p.loss.iter().any(|l| l.path == "settings" && l.detail.contains("tilted past 60"));
    let flat = rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 10.0);
    m.camera = flat;
    m.bookmarks = vec![rustgis_map::Bookmark::new("Flat", flat)];
    let p = planned(&m);
    assert_eq!((&p.entry["view"]["bearing"], &p.entry["view"]["pitch"]), (&json!(0), &json!(0)));
    let plain = p.entry["bookmarks"][0].clone();
    assert!(plain.get("bearing").is_none() && plain.get("pitch").is_none(), "{plain}");

    // East up: the 800 pixels up the view are 800 along the ground's width. GeoLens turns the
    // extent and fits it, so the box that lands on this scale is 800 by 500.
    (m.camera.bearing, m.camera.pitch) = (-120.5, 45.0);
    m.bookmarks.push(rustgis_map::Bookmark::new("Turned", rustgis_map::Camera { bearing: 90.0, pitch: 45.0, ..flat }));
    let p = planned(&m);
    assert_eq!((&p.entry["view"]["bearing"], &p.entry["view"]["pitch"]), (&json!(-120.5), &json!(45)));
    let turned = &p.entry["bookmarks"][1];
    assert_eq!((&turned["bearing"], &turned["pitch"]), (&json!(90), &json!(45)));
    let width = |b: &Value| b["extent"][2].as_f64().unwrap() - b["extent"][0].as_f64().unwrap();
    assert!((width(turned) / width(&plain) - 800.0 / 1280.0).abs() < 1e-4, "{turned} beside {plain}");
    assert!(!tilts(&p), "{:?}", p.loss);

    // GeoLens tilts to 60 degrees and warns past it, which would stop the publish.
    m.bookmarks[1].camera.pitch = 75.0;
    let p = planned(&m);
    assert_eq!(p.entry["bookmarks"][1]["pitch"], json!(60));
    assert!(tilts(&p), "{:?}", p.loss);
    (m.camera.pitch, m.bookmarks[1].camera.pitch) = (85.0, 0.0);
    let p = planned(&m);
    assert_eq!(p.entry["view"]["pitch"], json!(60));
    assert!(tilts(&p), "{:?}", p.loss);
}

#[test]
fn a_bookmark_across_the_antimeridian_reports_a_clamped_extent_loss() {
    let (mut m, _) = map_with(POLYGONS, "parcels");
    let planned = |m: &Map| map::plan(m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
    let clamped = |p: &map::MapPlan| {
        p.loss
            .iter()
            .filter(|l| l.path == "bookmarks" && l.kind == LossKind::SymbolStyle && l.detail.contains("clamped extent"))
            .map(|l| l.detail.clone())
            .collect::<Vec<_>>()
    };

    // A normal bookmark well inside ±180° / ±90° reports no extent clamp loss.
    m.bookmarks = vec![rustgis_map::Bookmark::new("Inside", rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 10.0))];
    assert!(clamped(&planned(&m)).is_empty());

    // A bookmark centred near 179°E reaches past +180° in Web Mercator and is clamped to 180°.
    let near_180 = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(179.0, 0.0));
    m.bookmarks.push(rustgis_map::Bookmark::new("Antimeridian", rustgis_map::Camera::new(near_180, 1_000.0)));
    let p = planned(&m);
    assert_eq!(p.entry["bookmarks"][1]["extent"][2], json!(180.0));
    assert_eq!(
        clamped(&p),
        ["the extent of 1 bookmark(s) reaches past longitude ±180° or latitude ±90°, so GeoLens opens a clamped extent"]
    );

    // A bookmark in a projection that wraps longitudes into [-180, 180] across the antimeridian
    // also reports the clamp loss rather than silently spanning most of the world.
    m.projection = rustgis_map::Projection::Custom("EPSG:32760".into());
    let utm_180 = m.to_map(rustgis_geom::Coord::new(180.0, -18.0)).unwrap();
    m.bookmarks = vec![rustgis_map::Bookmark::new("Fiji", rustgis_map::Camera::new(utm_180, 500.0))];
    let p = planned(&m);
    assert_eq!(
        clamped(&p),
        ["the extent of 1 bookmark(s) reaches past longitude ±180° or latitude ±90°, so GeoLens opens a clamped extent"]
    );
}

#[test]
fn a_view_past_the_zooms_geolens_shows_is_sent_at_the_nearest_and_listed() {
    let (mut m, _) = map_with(POLYGONS, "parcels");
    let center = rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(-71.09, 42.36));
    let mut sent = |res: f64| {
        m.camera = rustgis_map::Camera::new(center, res);
        let p = map::plan(&m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
        let said = p.loss.iter().filter(|l| l.path == "settings").map(|l| l.detail.clone()).collect::<String>();
        let view = &p.entry["view"];
        let at = [&view["center"][0], &view["center"][1]].map(|v| (v.as_f64().unwrap() * 100.0).round() / 100.0);
        assert_eq!(at, [-71.09, 42.36], "the centre stays the map's");
        (view["zoom"].as_f64().unwrap(), said)
    };
    let (wide, close) = ("wider than zoom 1 (GeoLens opens it at 1,", "closer than zoom 22 (GeoLens opens it at 22)");
    // Zoom 0 is 78,271.5 metres a pixel, and each zoom halves it.
    for (res, zoom, want) in
        [(78_271.5, 1.0, wide), (59_300.0, 1.0, wide), (39_135.0, 1.0, ""), (0.0187, 22.0, ""), (0.0093, 22.0, close), (0.001, 22.0, close)]
    {
        let (at, said) = sent(res);
        assert_eq!(at, zoom, "{res}");
        assert!(said.contains(want) && said.is_empty() == want.is_empty(), "{res}: {said}");
    }
}

#[test]
fn a_layer_that_cant_be_selected_keeps_its_pop_ups_where_the_mode_shows_them() {
    use rustgis_map::PopupMode;
    let (mut m, id) = map_with(POLYGONS, "parcels");
    for selectable in [true, false] {
        m.layer_mut(id).unwrap().selectable = selectable;
        for mode in PopupMode::ALL {
            m.popup_mode = mode;
            let p = map::plan(&m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
            let shown = mode != PopupMode::None && (selectable || mode != PopupMode::Selectable);
            assert_eq!(p.entry["layers"][0]["popup_config"]["enabled"], json!(shown), "{mode:?} {selectable}");
            let said = p.loss.iter().any(|l| l.path == "settings" && l.detail.contains("pop-ups of only the layer selected"));
            assert_eq!(said, mode == PopupMode::SelectedInContents, "{mode:?}");
        }
    }
}

#[test]
fn bookmarks_and_field_aliases_left_out_are_counted_by_their_reason() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let planned = |m: &Map| {
        let p = map::plan(m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
        let said = |path: &str| p.loss.iter().filter(|l| l.path.ends_with(path)).map(|l| l.detail.clone()).collect::<Vec<_>>();
        (p.entry["bookmarks"].as_array().map_or(0, Vec::len), p.uploads[0].attributes.len(), said("bookmarks"), said("fields"))
    };
    let at = |x: f64| rustgis_map::Bookmark::new("Here", rustgis_map::Camera::new(rustgis_geom::Coord::new(x, 0.0), 10.0));
    let (unplaced, past) = (
        "3 bookmark(s) aren't published: what they show has no extent in longitude and latitude",
        "2 bookmark(s) aren't published: GeoLens takes 100 for a map",
    );
    // Those without a place take none of the hundred.
    m.bookmarks = (0..103).map(|i| at(if i < 3 { f64::NAN } else { 0.0 })).collect();
    assert_eq!(planned(&m), (100, 0, vec![unplaced.to_string()], vec![]));
    m.bookmarks.extend([at(0.0), at(0.0)]);
    assert_eq!(planned(&m), (100, 0, vec![unplaced.to_string(), past.to_string()], vec![]));
    m.bookmarks.drain(..3);
    assert_eq!(planned(&m), (100, 0, vec![past.to_string()], vec![]));

    m.bookmarks.clear();
    for n in [500, 512] {
        let field = |i: usize| {
            let mut f = rustgis_data::Field::new(format!("f{i}"), rustgis_data::FieldType::Text);
            f.alias = Some(format!("Field {i}"));
            f
        };
        m.layer_mut(id).unwrap().dataset.fields = (0..n).map(field).collect();
        let (_, titles, _, said) = planned(&m);
        assert_eq!((titles, said.len()), (500, usize::from(n > 500)), "{said:?}");
        assert!(said.iter().all(|s| s.starts_with("12 field alias(es) aren't published") && s.contains("takes 500")), "{said:?}");
    }
}

#[test]
fn a_name_or_alias_a_map_publish_cuts_is_listed() {
    for over in [0, 1] {
        let (mut m, id) = map_with(POLYGONS, "parcels");
        let long = |n: usize| "x".repeat(n + over);
        m.name = long(255);
        let l = m.layer_mut(id).unwrap();
        (l.name, l.dataset.fields[0].alias) = (long(255), Some(long(500)));
        let mut g = rustgis_map::LayerGroup::new("Land");
        (g.id, g.name, g.children) = (7, long(255), vec![id]);
        m.groups.push(g);
        m.bookmarks = vec![rustgis_map::Bookmark::new(long(120), rustgis_map::Camera::new(rustgis_geom::Coord::new(0.0, 0.0), 10.0))];
        let p = map::plan(&m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
        let layer = &p.entry["layers"][0];
        let sent = [
            &p.entry["name"],
            &layer["display_name"],
            &layer["style_config"]["builder"]["folder_group_name"],
            &p.entry["bookmarks"][0]["name"],
            &p.uploads[0].attributes[0]["title"],
        ];
        assert_eq!(sent.map(|v| v.as_str().unwrap().len()), [255, 255, 255, 120, 500]);
        let mut cut: Vec<&str> =
            p.loss.iter().filter(|l| l.detail.contains(" cut to ")).map(|l| l.path.rsplit('.').next().unwrap()).collect();
        cut.sort_unstable();
        assert_eq!(cut, if over == 0 { vec![] } else { vec!["bookmarks", "fields", "group", "name", "name"] });
    }
}

/// A map of parcels (in a group), streets and a graphics layer, under two web tile layers.
fn atlas() -> Map {
    let (mut m, parcels) = map_with(POLYGONS, "parcels");
    let (ds, _) = rustgis_data::io::read_geojson(LINES, "streets").unwrap();
    let streets = m.add_dataset(ds);
    let (ds, _) = rustgis_data::io::read_geojson(POINTS, "notes").unwrap();
    let notes = m.add_dataset(ds);
    m.layer_mut(notes).unwrap().graphics = true;
    m.layer_mut(parcels).unwrap().transparency = 50.0;
    let mut g = rustgis_map::LayerGroup::new("Land");
    (g.id, g.visible, g.transparency, g.children) = (7, false, 50.0, vec![parcels]);
    m.groups.push(g);
    let tile = |name: &str, url: &str, overlay: bool| rustgis_map::TileLayer {
        overlay,
        ..rustgis_map::TileLayer::new(name, rustgis_map::TileKind::Raster, url)
    };
    m.tiles = vec![
        tile("Hillshade", "https://tiles.example.org/hill/{z}/{x}/{y}.png?key=secret", true),
        tile("OpenStreetMap", "https://tile.openstreetmap.org/{z}/{x}/{y}.png", false),
    ];
    let _ = streets;
    m.name = "Atlas".into();
    m
}

#[test]
fn a_map_plan_lists_its_layers_top_first_with_their_groups_basemap_and_losses() {
    let m = atlas();
    let basemaps = vec![("openstreetmap".to_string(), "OpenStreetMap".to_string())];
    let shows = |l: &Layer| Shows::Upload(format!("rustgis-map-l{}", l.id));
    let plan = map::plan(&m, "rustgis-map", &shows, &basemaps).unwrap();
    let layers = plan.entry["layers"].as_array().unwrap();
    let names: Vec<&str> = layers.iter().map(|l| l["display_name"].as_str().unwrap()).collect();
    let top_first: Vec<String> = m.layers.iter().filter(|l| !l.graphics).map(|l| l.name.clone()).collect();
    assert_eq!(names, top_first, "the manifest lists the top layer first, as the map draws them");
    let parcels = layers.iter().find(|l| l["display_name"] == "parcels").unwrap();
    assert_eq!(
        (parcels["visible"].clone(), parcels["opacity"].clone()),
        (json!(false), json!(0.25)),
        "its hidden, half-clear group applies"
    );
    assert_eq!(parcels["style_config"]["builder"]["folder_group_id"], "group-7");
    assert_eq!(parcels["dataset_key"], format!("rustgis-map-l{}", m.layers.iter().find(|l| l.name == "parcels").unwrap().id));
    assert_eq!(plan.entry["basemap_style"], "openstreetmap");
    assert_eq!(plan.uploads.iter().map(|u| u.title.as_str()).collect::<Vec<_>>().len(), 2);
    let items: Vec<(&str, &str, &str)> = plan.loss.iter().map(|l| (l.layer.as_str(), l.kind.name(), l.detail.as_str())).collect();
    assert!(items.contains(&("notes", "unsupported_layer", "a graphics layer: GeoLens maps show datasets")), "{items:?}");
    assert!(
        items.contains(&("Hillshade", "external_layer", "Raster tiles (XYZ) from https://tiles.example.org aren't hosted by GeoLens")),
        "{items:?}"
    );
    assert!(!plan.entry.to_string().contains("secret"), "a tile address's key stays out of the report");
    assert_eq!(plan.entry["loss_report"]["summary"], json!({"external_layer": 1, "unsupported_layer": 1}));

    // Without a basemap the server offers, the map is on the server's default, and that is said.
    let plan = map::plan(&m, "rustgis-map", &shows, &[]).unwrap();
    assert!(plan.entry.get("basemap_style").is_none());
    assert!(plan.loss.iter().any(|l| l.kind == LossKind::Basemap && l.path == "basemap"), "{:?}", plan.loss);

    // A layer read from the server is shown by its dataset there, with nothing uploaded.
    let id = "3f6c2a1e-0000-4000-8000-000000000001";
    let on_server = |l: &Layer| if l.name == "streets" { Shows::Dataset(id.into()) } else { Shows::Upload(format!("k-{}", l.id)) };
    let plan = map::plan(&m, "rustgis-map", &on_server, &basemaps).unwrap();
    let streets = plan.entry["layers"].as_array().unwrap().iter().find(|l| l["display_name"] == "streets").unwrap();
    assert_eq!((streets["dataset_id"].as_str(), streets.get("dataset_key")), (Some(id), None));
    assert_eq!(plan.uploads.len(), 1);
}

#[test]
fn the_manifest_lists_first_the_layer_drawn_on_top_with_a_raster_at_the_bottom() {
    // GeoLens draws a map's manifest layers in their order, the first on top.
    let mut p = crate::Project::new("t");
    let m = p.map_mut();
    let transform = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = rustgis_data::raster::Raster::new(
        "dem",
        2,
        2,
        vec![vec![1.0, 2.0, 3.0, 4.0]],
        transform,
        rustgis_data::raster::Crs::LonLat,
        None,
        rustgis_data::raster::ColorHint::Gray,
        "UInt8",
    )
    .unwrap();
    let tif = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
    // Each layer added goes on top of those before it.
    let dem = m.add_raster("dem", rustgis_map::RasterLayer::from_bytes(r, "dem.tif", tif));
    let streets = m.add_dataset(rustgis_data::io::read_geojson(LINES, "streets").unwrap().0);
    let towns = m.add_dataset(rustgis_data::io::read_geojson(POINTS, "towns").unwrap().0);
    let shows = |l: &Layer| Shows::Upload(format!("k-l{}", l.id));
    let plan = map::plan(m, "k", &shows, &[]).unwrap();
    let sent: Vec<(&str, &str)> = plan.entry["layers"]
        .as_array()
        .unwrap()
        .iter()
        .map(|l| (l["display_name"].as_str().unwrap(), l["key"].as_str().unwrap()))
        .collect();
    let (towns, streets, dem) = (format!("layer-{towns}"), format!("layer-{streets}"), format!("layer-{dem}"));
    assert_eq!(sent, [("towns", towns.as_str()), ("streets", streets.as_str()), ("dem", dem.as_str())]);
}

#[test]
fn every_loss_kind_is_a_shared_one() {
    let shared: Value = serde_json::from_str(LOSS_KINDS).unwrap();
    let names: Vec<&str> = shared["kinds"].as_array().unwrap().iter().filter_map(|k| k["name"].as_str()).collect();
    for kind in LossKind::ALL {
        assert!(names.contains(&kind.name()), "{} isn't one of GeoLens's shared loss kinds", kind.name());
    }
}

#[test]
fn the_manifest_is_valid_against_the_geolens_schema() {
    let m = atlas();
    let shows = |l: &Layer| Shows::Upload(format!("rustgis-map-l{}", l.id));
    let plan = map::plan(&m, "rustgis-map", &shows, &[("openstreetmap".into(), "OpenStreetMap".into())]).unwrap();
    let datasets: Vec<Value> = plan
        .uploads
        .iter()
        .map(|u| json!({"key": u.key, "title": u.title, "publication": {"intent": "published"},
            "sources": [{"type": "vector", "uri": "upload:00000000-0000-4000-8000-000000000001", "checksum": format!("sha256:{}", "0".repeat(64))}]}))
        .collect();
    let manifest = json!({"manifest_version": "2", "catalog": {"title": "t"}, "client": {"id": "rustgis", "version": "1"},
        "dry_run": true, "datasets": datasets, "maps": [plan.entry]});
    let schema: Value = serde_json::from_str(SCHEMA).unwrap();
    let errors = schema::check(&schema, &schema, &manifest, "");
    assert!(errors.is_empty(), "{errors:#?}");
    // The check finds what the schema refuses.
    let mut bad = manifest.clone();
    bad["maps"][0]["layers"][0]["opacity"] = json!(2);
    bad["maps"][0]["layers"][1]["dataset_id"] = json!("not-a-uuid");
    bad["maps"][0]["surprise"] = json!(true);
    let found = schema::check(&schema, &schema, &bad, "");
    let wanted = [
        ".maps[0].layers[0].opacity: above 1",
        ".maps[0].layers[1].dataset_id: doesn't match",
        ".maps[0].layers[1]: doesn't match exactly one of oneOf",
        ".maps[0]: surprise isn't allowed",
    ];
    assert!(found.len() == wanted.len() && found.iter().zip(wanted).all(|(f, w)| f.starts_with(w)), "{found:#?}");
}

/// The part of JSON Schema (2020-12) GeoLens's manifest schema uses. Its patterns end in a
/// lookahead that Rust's regular expressions don't have, so each is checked by a function of its
/// own, and a pattern without one fails the check.
mod schema {
    use serde_json::Value;

    fn pattern(p: &str, s: &str) -> bool {
        let uuid = |s: &str| {
            s.len() == 36
                && s.chars()
                    .enumerate()
                    .all(|(i, c)| if matches!(i, 8 | 13 | 18 | 23) { c == '-' } else { c.is_ascii_digit() || ('a'..='f').contains(&c) })
        };
        match p {
            r"^[a-z0-9][a-z0-9._-]{0,127}(?![\s\S])" => {
                s.len() <= 128
                    && s.chars().next().is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
                    && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '.' | '_' | '-'))
            }
            r"^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?![\s\S])" => uuid(s),
            r"^upload:[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}(?![\s\S])" => {
                s.strip_prefix("upload:").is_some_and(uuid)
            }
            r"^sha256:[0-9a-f]{64}(?![\s\S])" => s
                .strip_prefix("sha256:")
                .is_some_and(|h| h.len() == 64 && h.chars().all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c))),
            r"^EPSG:[0-9]{1,6}(?![\s\S])" => {
                s.strip_prefix("EPSG:").is_some_and(|n| (1..=6).contains(&n.len()) && n.chars().all(|c| c.is_ascii_digit()))
            }
            "^[^<>]*$" => !s.contains(['<', '>']),
            other => panic!("the schema has a pattern this check doesn't know: {other}"),
        }
    }

    fn type_is(t: &str, v: &Value) -> bool {
        match t {
            "object" => v.is_object(),
            "array" => v.is_array(),
            "string" => v.is_string(),
            "boolean" => v.is_boolean(),
            "null" => v.is_null(),
            "integer" => v.as_f64().is_some_and(|n| n.fract() == 0.0),
            "number" => v.is_number(),
            other => panic!("unknown type {other}"),
        }
    }

    /// What `v` at `at` breaks of schema `s` (`root` resolves `$ref`).
    pub fn check(root: &Value, s: &Value, v: &Value, at: &str) -> Vec<String> {
        let mut out = Vec::new();
        let Some(o) = s.as_object() else { return out };
        let mut said = Vec::new();
        for (k, rule) in o {
            match k.as_str() {
                "$schema" | "$id" | "$comment" | "title" | "description" | "$defs" | "default" => {}
                "$ref" => {
                    let name = rule.as_str().and_then(|r| r.strip_prefix("#/$defs/")).unwrap();
                    out.extend(check(root, &root["$defs"][name], v, at));
                }
                "type" => {
                    let ok = match rule {
                        Value::String(t) => type_is(t, v),
                        Value::Array(ts) => ts.iter().any(|t| type_is(t.as_str().unwrap(), v)),
                        _ => panic!("type {rule}"),
                    };
                    if !ok {
                        said.push(format!("not {rule}"));
                    }
                }
                "const" if v != rule => said.push(format!("not {rule}")),
                "enum" if !rule.as_array().unwrap().contains(v) => said.push(format!("not one of {rule}")),
                "minLength" if v.as_str().is_some_and(|t| (t.chars().count() as u64) < rule.as_u64().unwrap()) => {
                    said.push("too short".into())
                }
                "maxLength" if v.as_str().is_some_and(|t| (t.chars().count() as u64) > rule.as_u64().unwrap()) => {
                    said.push("too long".into())
                }
                "pattern" if v.as_str().is_some_and(|t| !pattern(rule.as_str().unwrap(), t)) => said.push(format!("doesn't match {rule}")),
                "minimum" if v.as_f64().is_some_and(|n| n < rule.as_f64().unwrap()) => said.push(format!("below {rule}")),
                "maximum" if v.as_f64().is_some_and(|n| n > rule.as_f64().unwrap()) => said.push(format!("above {rule}")),
                "minItems" if v.as_array().is_some_and(|a| (a.len() as u64) < rule.as_u64().unwrap()) => said.push("too few items".into()),
                "maxItems" if v.as_array().is_some_and(|a| (a.len() as u64) > rule.as_u64().unwrap()) => said.push("too many items".into()),
                "uniqueItems" => {
                    if let Some(a) = v.as_array().filter(|_| rule == true)
                        && a.iter().enumerate().any(|(i, x)| a[..i].contains(x))
                    {
                        said.push("items repeat".into());
                    }
                }
                "required" => {
                    if let Some(obj) = v.as_object() {
                        for r in rule.as_array().unwrap() {
                            if !obj.contains_key(r.as_str().unwrap()) {
                                said.push(format!("{r} is missing"));
                            }
                        }
                    }
                }
                "properties" => {
                    if let Some(obj) = v.as_object() {
                        for (name, sub) in rule.as_object().unwrap() {
                            if let Some(x) = obj.get(name) {
                                out.extend(check(root, sub, x, &format!("{at}.{name}")));
                            }
                        }
                    }
                }
                "additionalProperties" => {
                    if let Some(obj) = v.as_object() {
                        let known = o.get("properties").and_then(Value::as_object);
                        for (name, x) in obj {
                            if known.is_some_and(|k| k.contains_key(name)) {
                                continue;
                            }
                            match rule {
                                Value::Bool(false) => said.push(format!("{name} isn't allowed")),
                                Value::Bool(true) => {}
                                sub => out.extend(check(root, sub, x, &format!("{at}.{name}"))),
                            }
                        }
                    }
                }
                "items" => {
                    if let Some(a) = v.as_array() {
                        let from = o.get("prefixItems").and_then(Value::as_array).map_or(0, Vec::len);
                        for (i, x) in a.iter().enumerate().skip(from) {
                            out.extend(check(root, rule, x, &format!("{at}[{i}]")));
                        }
                    }
                }
                "prefixItems" => {
                    if let Some(a) = v.as_array() {
                        for (i, (x, sub)) in a.iter().zip(rule.as_array().unwrap()).enumerate() {
                            out.extend(check(root, sub, x, &format!("{at}[{i}]")));
                        }
                    }
                }
                "anyOf" if !rule.as_array().unwrap().iter().any(|sub| check(root, sub, v, at).is_empty()) => {
                    said.push("matches none of anyOf".into())
                }
                "oneOf" if rule.as_array().unwrap().iter().filter(|sub| check(root, sub, v, at).is_empty()).count() != 1 => {
                    said.push("doesn't match exactly one of oneOf".into())
                }
                "not" if check(root, rule, v, at).is_empty() => said.push(format!("matches {rule}, which it must not")),
                "const" | "enum" | "minLength" | "maxLength" | "pattern" | "minimum" | "maximum" | "minItems" | "maxItems" | "anyOf"
                | "oneOf" | "not" => {}
                other => panic!("the schema has a keyword this check doesn't know: {other}"),
            }
        }
        out.extend(said.into_iter().map(|w| format!("{at}: {w}")));
        out
    }
}

/// A map of one 2 × 2 single-band raster, `dem`, on top of the parcels.
fn with_raster() -> (Map, u32) {
    raster_of(vec![1.0, 2.0, 3.0, 4.0], "UInt8")
}

/// A map with a 2 by 2 one-band raster of `values`, read from a file of `data_type`.
fn raster_of(values: Vec<f32>, data_type: &str) -> (Map, u32) {
    let (mut m, _) = map_with(POLYGONS, "parcels");
    let transform = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = rustgis_data::raster::Raster::new(
        "dem",
        2,
        2,
        vec![values],
        transform,
        rustgis_data::raster::Crs::LonLat,
        None,
        rustgis_data::raster::ColorHint::Gray,
        data_type,
    )
    .unwrap();
    let tif = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
    let id = m.add_raster("dem", rustgis_map::RasterLayer::from_bytes(r, "dem.tif", tif));
    (m, id)
}

#[test]
fn map_themes_are_said_to_be_unpublished() {
    let (mut m, _) = with_raster();
    let said = |m: &Map| {
        let plan = map::plan(m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
        plan.loss.iter().any(|l| l.path == "settings" && l.detail.contains("map themes"))
    };
    assert!(!said(&m));
    let theme = m.record_theme("All".into()).unwrap();
    m.themes.push(theme);
    assert!(said(&m));
}

#[test]
fn a_raster_layer_is_uploaded_with_its_colormap_and_stretch() {
    use rustgis_map::{RasterRenderer, Stretch};
    let (mut m, id) = with_raster();
    let l = m.layer_mut(id).unwrap();
    l.raster.as_mut().unwrap().style.renderer = RasterRenderer::Stretch { band: 0, ramp: Ramp::Viridis, invert: false, stops: None };
    l.raster.as_mut().unwrap().style.stretch = Stretch::PercentClip { low: 2.0, high: 2.0 };
    let shows = |l: &Layer| Shows::Upload(format!("k-l{}", l.id));
    let plan = map::plan(&m, "k", &shows, &[]).unwrap();
    let dem = &plan.entry["layers"][0];
    assert_eq!((dem["display_name"].as_str(), dem["dataset_key"].as_str()), (Some("dem"), Some(format!("k-l{id}").as_str())));
    assert_eq!(dem["style_config"], json!({"builder": {"colormap": "viridis", "stretch": "percentile", "pmin": 2, "pmax": 98}}));
    assert_eq!(dem["popup_config"]["enabled"], false);
    assert!(plan.uploads.iter().any(|u| u.raster && u.title == "dem"), "{:?}", plan.uploads);
    assert!(plan.loss.iter().all(|l| l.layer != "dem"), "{:?}", plan.loss);

    // What the server has no setting for is drawn its way, and said.
    let l = m.layer_mut(id).unwrap();
    let st = &mut l.raster.as_mut().unwrap().style;
    (st.renderer, st.stretch, st.gamma) =
        (RasterRenderer::Stretch { band: 0, ramp: Ramp::Turbo, invert: false, stops: None }, Stretch::HistogramEqualize, 1.5);
    let mut items = Vec::new();
    let styled = style::raster(l, &mut Losses { layer: "dem", items: &mut items });
    assert_eq!(styled.style_config, None);
    assert_eq!(kinds(&items).iter().map(|k| k.0).collect::<Vec<_>>(), ["raster_style"; 3], "{items:?}");
}

#[test]
fn a_colour_tables_edited_colours_and_labels_are_said_to_be_left_out() {
    use rustgis_map::RasterRenderer;
    let (mut m, id) = with_raster();
    let l = m.layer_mut(id).unwrap();
    let said = |l: &Layer| {
        let mut items = Vec::new();
        style::raster(l, &mut Losses { layer: "dem", items: &mut items });
        items.into_iter().filter(|i| i.detail.contains("colour table")).map(|i| i.detail).collect::<Vec<_>>()
    };
    l.raster.as_mut().unwrap().style.renderer =
        RasterRenderer::Colormap { class_labels: Default::default(), class_colors: Default::default() };
    assert_eq!(said(l), Vec::<String>::new());

    l.raster.as_mut().unwrap().style.renderer =
        RasterRenderer::Colormap { class_labels: [(0, "Water".to_string())].into(), class_colors: [(0, rgb("#0000ff"))].into() };
    let details = said(l);
    assert_eq!(details.len(), 1, "{details:?}");
    assert!(details[0].contains("edited colours and legend labels"), "{details:?}");
}

#[test]
fn analyze_gives_the_shared_codes_for_what_is_left_out_drawn_otherwise_or_refused() {
    let m = atlas();
    let shows = |l: &Layer| {
        if l.name == "streets" {
            Shows::Dataset("3f6c2a1e-0000-4000-8000-000000000001".into())
        } else {
            Shows::Upload(format!("k-l{}", l.id))
        }
    };
    let plan = map::plan(&m, "k", &shows, &[]).unwrap();
    let rows = map::analyze_messages(&plan, 2, true, false);
    let codes: Vec<(&str, &str, Option<&str>)> =
        rows.iter().map(|r| (r["code"].as_str().unwrap(), r["severity"].as_str().unwrap(), r["layer"].as_str())).collect();
    assert_eq!(
        codes,
        [
            ("A030", "warning", Some("notes")),
            ("A034", "info", Some("streets")),
            ("A030", "warning", Some("Hillshade")),
            ("A030", "warning", Some("OpenStreetMap")),
            ("A060", "warning", None),
            ("A035", "info", None),
        ],
        "{rows:#?}"
    );

    // A raster: refused where the server takes no GeoTIFF, and on a republish its data can't change.
    let (m, _) = with_raster();
    let plan = map::plan(&m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
    let codes = |rows: Vec<Value>| {
        rows.iter()
            .filter(|r| r.get("layer") == Some(&json!("dem")) && r["code"] != "A060")
            .map(|r| r["code"].as_str().unwrap().to_string())
            .collect::<Vec<_>>()
    };
    assert_eq!(codes(map::analyze_messages(&plan, 0, false, false)), ["A011"]);
    assert_eq!(codes(map::analyze_messages(&plan, 0, true, true)), ["A054"]);
    assert!(codes(map::analyze_messages(&plan, 0, true, false)).is_empty());

    // Nothing left to show is an error.
    let empty = map::plan(&m, "k", &|_: &Layer| Shows::Empty, &[]).unwrap();
    assert!(map::analyze_messages(&empty, 0, true, false).iter().any(|r| r["code"] == "A036" && r["severity"] == "error"));
}

fn assert_cancelled_scanning(m: &Map) {
    use rustgis_data::progress;
    use std::sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    };
    struct Stop(AtomicUsize);
    impl progress::Probe for Stop {
        fn cancelled(&self) -> bool {
            self.0.fetch_add(1, Ordering::Relaxed) >= 1
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }

    let stop = Arc::new(Stop(AtomicUsize::new(0)));
    let _guard = progress::install(Some(stop.clone()));
    let result = map::plan(m, "k", &|_| Shows::Upload("k-l1".into()), &[]);
    assert_eq!(result.err(), Some(rustgis_data::DataError::Cancelled.to_string()));
    assert_eq!(stop.0.load(Ordering::Relaxed), 2);
}

#[test]
fn a_graduated_style_checks_for_cancel_while_scanning_empty_values() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    l.renderer =
        Renderer::graduated(&l.dataset, &[], "pop", 2, ClassMethod::NaturalBreaks, Ramp::Greys, sym("fee5d9", "ffffff", 0.5, 0.0)).unwrap();
    for _ in 0..8192 {
        l.dataset.push_next(None, vec![]);
    }
    assert_cancelled_scanning(&m);
}

#[test]
fn proportional_symbols_check_for_cancel_while_looking_for_an_empty_value() {
    let (mut m, id) = map_with(&POINTS.replace("null", "300"), "sites");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::proportional(&l.dataset, &[], "population", sym("fee5d9", "ffffff", 0.5, 6.0)).unwrap();
    let mut row = vec![rustgis_data::Value::Null; l.dataset.fields.len()];
    row[l.dataset.field_index("population").unwrap()] = rustgis_data::Value::Int(200);
    for _ in 0..8192 {
        l.dataset.push_next(None, row.clone());
    }
    assert_cancelled_scanning(&m);
}

#[test]
fn unique_values_check_for_cancel_while_looking_for_a_literal_null() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::unique(&l.dataset, &[], "land_use", Ramp::Greys, sym("fee5d9", "ffffff", 0.5, 0.0)).unwrap();
    let field = l.dataset.field_index("land_use").unwrap();
    let mut row = vec![rustgis_data::Value::Null; l.dataset.fields.len()];
    row[field] = rustgis_data::Value::Text("park".into());
    for _ in 0..8192 {
        l.dataset.push_next(None, row.clone());
    }
    assert_cancelled_scanning(&m);

    let l = m.layer_mut(id).unwrap();
    let has_literal = |st: style::Styled| st.style_config.unwrap()["categories"].as_array().unwrap().iter().any(|c| c["value"] == "<Null>");
    assert!(!has_literal(styled(l).0));
    row[field] = rustgis_data::Value::Text("<Null>".into());
    l.dataset.push_next(None, row);
    let st = styled(l).0;
    assert!(st.paint["fill-color"][3].as_array().unwrap().iter().any(|v| v == "<Null>"));
    assert!(has_literal(st));
}

#[test]
fn coincident_graduated_stops_keep_the_colour_rustgis_draws() {
    for high in [json!(1), json!(0.1)] {
        let mut parcels: Value = serde_json::from_str(POLYGONS).unwrap();
        for (row, value) in [json!(0), high.clone(), high.clone()].into_iter().enumerate() {
            parcels["features"][row]["properties"]["pop"] = value;
        }
        let (mut m, id) = map_with(&parcels.to_string(), "parcels");
        let l = m.layer_mut(id).unwrap();
        l.renderer =
            Renderer::graduated(&l.dataset, &[], "pop", 3, ClassMethod::EqualInterval, Ramp::Greys, sym("fee5d9", "ffffff", 0.5, 0.0))
                .unwrap();
        let colour = |row| l.renderer.symbol_for(&l.dataset, row).fill.hex().to_ascii_lowercase();
        assert_ne!(colour(0), colour(1));
        assert_eq!(colour(1), colour(2));
        let (st, loss) = styled(l);
        assert!(loss.is_empty(), "{loss:?}");
        let config = st.style_config.unwrap();
        assert_eq!(config["classCount"], 2);
        assert_eq!(config["breaks"], json!([high]));
        assert_eq!(config["colors"], json!([colour(0), colour(1)]));
        assert_eq!(st.paint["fill-color"][3], json!(["step", ["get", "pop"], colour(0), high, colour(1)]));
    }
}

#[test]
fn equal_intervals_keep_the_colour_of_a_value_just_above_a_computed_bound() {
    let mut parcels: Value = serde_json::from_str(POLYGONS).unwrap();
    for (row, value) in [0.1, 0.8, 1.5].into_iter().enumerate() {
        parcels["features"][row]["properties"]["pop"] = json!(value);
    }
    let (mut m, id) = map_with(&parcels.to_string(), "parcels");
    let l = m.layer_mut(id).unwrap();
    l.renderer =
        Renderer::graduated(&l.dataset, &[], "pop", 2, ClassMethod::EqualInterval, Ramp::Greys, sym("fee5d9", "ffffff", 0.5, 0.0)).unwrap();
    let colour = |row| l.renderer.symbol_for(&l.dataset, row).fill;
    assert_ne!(colour(0), colour(1));
    assert_eq!(colour(1), colour(2));
    let st = styled(l).0;
    assert_eq!(st.style_config.unwrap()["breaks"], json!([0.8]));
    assert_eq!(st.paint["fill-color"][3][3], json!(0.8));
}

#[test]
fn graduated_bounds_are_written_at_the_precision_of_the_fields_values() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    let class = |fill: &str| sym(fill, "ffffff", 0.5, 0.0);
    let graduated = |field: &str, breaks: Vec<f64>| Renderer::Graduated {
        normalization: None,
        field: field.into(),
        breaks,
        symbols: vec![class("fee5d9"), class("fcae91"), class("fb6a4a")],
        ramp: Ramp::Greys,
        method: ClassMethod::NaturalBreaks,
        min: rustgis_map::symbology::OPEN_BELOW,
        classes: 3,
        class_labels: Default::default(),
        class_strokes: Default::default(),
        class_fills: Default::default(),
        off: Default::default(),
    };
    let breaks = |l: &Layer| styled(l).0.style_config.unwrap()["breaks"].clone();
    // Whole numbers in a real field: the bound above 23568378 is 23568379, not 23568378.000000004.
    l.dataset.fields.iter_mut().find(|f| f.name == "density").unwrap().ty = FieldType::Double;
    l.renderer = graduated("density", vec![499.0, 23_568_378.0, rustgis_map::symbology::OPEN_ABOVE]);
    assert_eq!(breaks(l), json!([500, 23_568_379]));
    // Values with one decimal: the next tenth, also above a bound between two of them.
    l.renderer = graduated("pop", vec![1.5, 2.55, rustgis_map::symbology::OPEN_ABOVE]);
    assert_eq!(breaks(l), json!([1.6, 2.6]));
    for (value, bound) in [(-0.000_000_001, 1.500_000_001), (0.000_000_000_1, 1.5_f64.next_up())] {
        let mut row = vec![rustgis_data::Value::Null; l.dataset.fields.len()];
        row[l.dataset.field_index("pop").unwrap()] = rustgis_data::Value::Float(value);
        l.dataset.push_next(None, row);
        assert_eq!(breaks(l)[0], json!(bound));
    }

    // A layer read in place holds only its view's values; others may have more decimals.
    let dir = super::desktop::Scratch::new().unwrap();
    let path = dir.0.join("parcels.geojson");
    std::fs::write(&path, POLYGONS).unwrap();
    let mut s = crate::Session::new(crate::Project::default());
    s.run("layer.addData", &json!({"path": path, "stream": true, "name": "parcels"})).unwrap();
    let id = s.map().layer_by_name("parcels").unwrap().id;
    let l = s.map_mut().layer_mut(id).unwrap();
    assert!(l.is_streamed());
    l.renderer = graduated("density", vec![499.0, 600.0, rustgis_map::symbology::OPEN_ABOVE]);
    for (ty, bound) in [(FieldType::Double, json!(499.0_f64.next_up())), (FieldType::Integer, json!(500))] {
        l.dataset.fields.iter_mut().find(|f| f.name == "density").unwrap().ty = ty;
        assert_eq!(breaks(l)[0], bound, "{ty:?}");
    }
}

#[test]
fn a_colour_stretch_on_a_raster_geolens_takes_for_elevation_is_said_to_draw_as_hillshade() {
    use rustgis_map::{RasterRenderer, Stretch};
    let relief = "GeoLens draws one-band floating-point rasters as hillshade; the colour stretch is saved but not drawn";
    let losses = |values: Vec<f32>, data_type: &str| {
        let (mut m, id) = raster_of(values, data_type);
        let l = m.layer_mut(id).unwrap();
        let st = &mut l.raster.as_mut().unwrap().style;
        (st.renderer, st.stretch) = (RasterRenderer::Stretch { band: 0, ramp: Ramp::Viridis, invert: false, stops: None }, Stretch::MinMax);
        let mut items = Vec::new();
        let styled = style::raster(l, &mut Losses { layer: "dem", items: &mut items });
        assert_eq!(styled.style_config.unwrap()["builder"]["colormap"], "viridis", "the stretch is still sent");
        items.into_iter().map(|i| i.detail).collect::<Vec<_>>()
    };
    // Floating-point heights are sent as floats, so GeoLens takes them for elevation.
    assert_eq!(losses(vec![12.5, 40.25, 7.75, 99.5], "Float32"), [relief]);
    // A byte band is sent as bytes, which GeoLens draws in colour.
    assert!(losses(vec![1.0, 2.0, 3.0, 4.0], "UInt8").is_empty());
}

#[test]
fn label_sizes_and_halos_are_sent_within_what_geolens_takes() {
    let (mut m, id) = map_with(POINTS, "sites");
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    let c = &mut l.labels.default;
    // RustGIS draws a label of 10 points 13.3 pixels high.
    (c.field, c.size, c.halo, c.halo_color, c.halo_width) = ("name".into(), 10.0, true, Some(rgb("ffffff").with_alpha(128)), Some(1.0));
    let (st, loss) = styled(l);
    let cfg = st.label_config.unwrap();
    assert_eq!((cfg["fontSize"].as_f64(), cfg["haloColor"].as_str()), (Some(13.33), Some("rgba(255, 255, 255, 0.502)")));
    assert_eq!(cfg["haloWidth"], 1.33);
    assert!(loss.is_empty(), "{loss:?}");

    let c = &mut l.labels.default;
    (c.size, c.halo_width) = (900.0, Some(f32::NAN));
    let (st, loss) = styled(l);
    let cfg = st.label_config.unwrap();
    assert_eq!((cfg["fontSize"].as_f64(), cfg["haloWidth"].as_f64()), (Some(512.0), Some(1.5)));
    assert_eq!(kinds(&loss)[0], ("label_style", "its size of 900 points is published as 512 pixels, a size GeoLens takes"));
    l.labels.default.halo_width = Some(30.0);
    let (st, loss) = styled(l);
    assert_eq!(st.label_config.unwrap()["haloWidth"].as_f64(), Some(20.0));
    assert!(kinds(&loss).iter().any(|k| k.1.starts_with("its halo of 40 pixels is published as 20,")), "{loss:?}");
}

#[test]
fn a_scale_range_that_ends_before_it_starts_shows_nothing_and_says_so() {
    let (mut m, id) = map_with(POINTS, "sites");
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = true;
    (l.labels.default.field, l.labels.default.min_scale, l.labels.default.max_scale) =
        ("name".into(), Some(scale_at(14.0)), Some(scale_at(12.0)));
    let (st, loss) = styled(l);
    assert_eq!(st.label_config, None, "no labels at any zoom");
    assert!(kinds(&loss).iter().any(|k| k.1.starts_with("its labels show at no scale")), "{loss:?}");

    // A layer shown from zoom 12 in a group shown up to zoom 10 shows at none.
    let l = m.layer_mut(id).unwrap();
    l.labels.enabled = false;
    l.min_scale = Some(scale_at(12.0));
    let mut g = rustgis_map::LayerGroup::new("Far");
    (g.id, g.max_scale, g.children) = (3, Some(scale_at(10.0)), vec![id]);
    m.groups.push(g);
    let plan = map::plan(&m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
    assert!(plan.loss.iter().any(|l| l.detail.starts_with("it shows at no scale")), "{:?}", plan.loss);
}

#[test]
fn a_transparency_that_isnt_a_number_draws_the_layer_opaque() {
    let (mut m, id) = map_with(POINTS, "sites");
    m.layer_mut(id).unwrap().transparency = f32::NAN;
    let plan = map::plan(&m, "k", &|l: &Layer| Shows::Upload(format!("k-l{}", l.id)), &[]).unwrap();
    assert_eq!(plan.entry["layers"][0]["opacity"], json!(1.0));
}

#[test]
fn a_see_through_outline_is_said_to_be_drawn_solid() {
    let (mut m, id) = map_with(POLYGONS, "parcels");
    let l = m.layer_mut(id).unwrap();
    l.renderer = Renderer::Single(Symbol { stroke: rgb("1e3a5f").with_alpha(128), ..sym("4f7cac", "1e3a5f", 1.0, 0.0) });
    let (st, loss) = styled(l);
    assert!(!paint(&st).to_string().contains("outline_alpha"), "the marker isn't sent");
    assert_eq!(kinds(&loss), [("symbol_style", "its outline is 50% opaque here and drawn solid in GeoLens, which has no outline opacity")]);
}

#[test]
fn a_one_band_style_of_a_colour_raster_is_said_to_be_left_out() {
    use rustgis_map::{RasterRenderer, Stretch};
    let (mut m, id) = bands_of(3, "UInt8", rustgis_data::raster::ColorHint::Rgb { alpha: false });
    let l = m.layer_mut(id).unwrap();
    let ramp = RasterRenderer::Stretch { band: 2, ramp: Ramp::Viridis, invert: false, stops: None };
    for (renderer, said) in [
        (ramp, vec!["its Stretch renderer of band 3 isn't published: GeoLens draws the raster's own colours"]),
        (RasterRenderer::Rgb { red: 0, green: 1, blue: 2 }, vec![]),
    ] {
        let st = &mut l.raster.as_mut().unwrap().style;
        let own = matches!(renderer, RasterRenderer::Rgb { .. });
        (st.renderer, st.stretch) = (renderer, Stretch::MinMax);
        let mut items = Vec::new();
        let styled = style::raster(l, &mut Losses { layer: "photo", items: &mut items });
        assert_eq!(items.iter().map(|i| i.detail.as_str()).collect::<Vec<_>>(), said);
        assert_eq!(styled.style_config.is_some(), own, "a stretch of one band isn't put on the colours");
    }
}

/// A map with a 2 by 2 raster of three bands, each its own value, read from a file of `data_type`.
fn three_bands(data_type: &str) -> (Map, u32) {
    bands_of(3, data_type, rustgis_data::raster::ColorHint::Gray)
}

fn bands_of(n: u8, data_type: &str, color: rustgis_data::raster::ColorHint) -> (Map, u32) {
    let (mut m, _) = map_with(POLYGONS, "parcels");
    let transform = rustgis_data::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
    let bands = (1..=n).map(|b| vec![f32::from(b) * 10.0; 4]).collect();
    let r = rustgis_data::raster::Raster::new("photo", 2, 2, bands, transform, rustgis_data::raster::Crs::LonLat, None, color, data_type)
        .unwrap();
    let tif = rustgis_data::raster::geotiff::write(&r, 0).unwrap();
    let id = m.add_raster("photo", rustgis_map::RasterLayer::from_bytes(r, "photo.tif", tif));
    (m, id)
}

#[test]
fn an_rgb_renderers_three_byte_bands_are_published_as_colour_in_its_order() {
    use rustgis_map::RasterRenderer;
    let (mut m, id) = three_bands("UInt8");
    let l = m.layer_mut(id).unwrap();
    l.raster.as_mut().unwrap().style.renderer = RasterRenderer::Rgb { red: 2, green: 0, blue: 1 };
    let mut items = Vec::new();
    style::raster(l, &mut Losses { layer: "photo", items: &mut items });
    assert!(items.is_empty(), "{items:?}");
    let r = l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().clone();
    let dir = super::desktop::Scratch::new().unwrap();
    let out = super::web_map::export_raster(l, &r, &dir).unwrap();
    let sent = rustgis_data::raster::geotiff::read(std::fs::File::open(&out.path).unwrap(), "photo.tif").unwrap();
    assert!(matches!(sent.color, rustgis_data::raster::ColorHint::Rgb { alpha: false }), "{:?}", sent.color);
    let firsts: Vec<f32> = sent.bands.iter().map(|b| b.data[0]).collect();
    assert_eq!(firsts, [30.0, 10.0, 20.0]);
    assert!(out.notes.iter().next().is_none(), "{:?}", out.notes);

    // Of a raster with more bands, the ones not drawn are said to be left out.
    let (mut m, id) = bands_of(5, "UInt8", rustgis_data::raster::ColorHint::Gray);
    let l = m.layer_mut(id).unwrap();
    l.raster.as_mut().unwrap().style.renderer = RasterRenderer::Rgb { red: 4, green: 2, blue: 1 };
    let r = l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap().clone();
    let out = super::web_map::export_raster(l, &r, &dir).unwrap();
    let said: Vec<&str> = out.notes.iter().map(|n| n.text.as_str()).collect();
    assert!(matches!(said[..], [one] if one.contains("3 of its 5 bands written (the bands the layer draws are published)")), "{said:?}");

    // A band drawn twice counts once, and so do the values it holds changed.
    for (n, red, blue) in [(3, 0, 1), (5, 2, 4)] {
        let (mut m, id) = bands_of(n, "UInt8", rustgis_data::raster::ColorHint::Gray);
        let l = m.layer_mut(id).unwrap();
        l.raster.as_mut().unwrap().style.renderer = RasterRenderer::Rgb { red, green: red, blue };
        let mut r = rustgis_data::raster::Raster::clone(l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap());
        r.rounded = vec![4; n.into()];
        let out = super::web_map::export_raster(l, &r, &dir).unwrap();
        let said: Vec<&str> = out.notes.iter().map(|n| n.text.as_str()).collect();
        let counts = [format!("2 of its {n} bands written"), "8 values in it".to_string()];
        assert!(matches!(said[..], [one] if counts.iter().all(|c| one.contains(c))), "{said:?}");
    }

    // Bands that aren't bytes can't be sent as colour: the one sent is said.
    let (mut m, id) = three_bands("Float32");
    let l = m.layer_mut(id).unwrap();
    l.raster.as_mut().unwrap().style.renderer = RasterRenderer::Rgb { red: 2, green: 0, blue: 1 };
    let mut items = Vec::new();
    style::raster(l, &mut Losses { layer: "photo", items: &mut items });
    assert!(
        items.iter().any(|i| i.detail == "its bands are Float32 values, not bytes, so band 3 alone is sent, drawn in grey"),
        "{items:?}"
    );
}

#[test]
fn a_raster_drawn_as_its_file_says_nothing_is_left_out() {
    use rustgis_map::{RasterRenderer, Stretch};
    let (mut m, id) = three_bands("UInt8");
    let l = m.layer_mut(id).unwrap();
    let st = &mut l.raster.as_mut().unwrap().style;
    (st.renderer, st.stretch) = (RasterRenderer::Rgb { red: 0, green: 1, blue: 2 }, Stretch::None);
    let mut items = Vec::new();
    style::raster(l, &mut Losses { layer: "photo", items: &mut items });
    assert!(items.is_empty(), "{items:?}");
    let (mut m, id) = with_raster();
    let l = m.layer_mut(id).unwrap();
    let st = &mut l.raster.as_mut().unwrap().style;
    (st.renderer, st.stretch) =
        (RasterRenderer::Colormap { class_labels: Default::default(), class_colors: Default::default() }, Stretch::None);
    let mut items = Vec::new();
    style::raster(l, &mut Losses { layer: "dem", items: &mut items });
    assert!(items.is_empty(), "{items:?}");
}

#[test]
fn the_thumbnail_draws_only_the_layers_the_map_publishes() {
    let m = atlas();
    let ids: Vec<u32> = m.layers.iter().map(|l| l.id).collect();
    let all = super::web_map::thumbnail(&m, &ids, (240.0, 160.0)).unwrap();
    let none_but_one = super::web_map::thumbnail(&m, &ids[..1], (240.0, 160.0)).unwrap();
    assert_ne!(all, none_but_one, "a layer left out isn't drawn");
}

#[test]
fn a_gray_ramp_is_geolens_gray_and_one_running_the_other_way_is_said() {
    use rustgis_map::{RasterRenderer, Stretch};
    let drawn = |ramp: Ramp, invert: bool, stops: Option<rustgis_map::raster::RasterStops>| {
        let (mut m, id) = with_raster();
        let l = m.layer_mut(id).unwrap();
        let st = &mut l.raster.as_mut().unwrap().style;
        (st.renderer, st.stretch) = (RasterRenderer::Stretch { band: 0, ramp, invert, stops }, Stretch::MinMax);
        let mut items = Vec::new();
        let styled = style::raster(l, &mut Losses { layer: "dem", items: &mut items });
        (styled.style_config.unwrap()["builder"].get("colormap").cloned(), items.into_iter().map(|i| i.detail).collect::<Vec<_>>())
    };
    let said = |ramp, invert| drawn(ramp, invert, None);
    // RustGIS's default raster ramp runs black to white, as GeoLens's gray does.
    assert_eq!(said(Ramp::gray(), false), (Some(json!("gray")), vec![]));
    assert_eq!(said(Ramp::gray(), true), (None, vec!["its gray ramp is drawn the other way round".to_string()]));
    assert_eq!(said(Ramp::Greys, true), (Some(json!("gray")), vec![]));
    assert_eq!(said(Ramp::Greys, false), (None, vec!["its Greys ramp is drawn the other way round".to_string()]));
    assert_eq!(said(Ramp::Viridis, true), (None, vec!["its inverted Viridis ramp isn't published, so it is drawn in grey".to_string()]));
    // Colours at fixed values (#4002) aren't published either, nor the ramp under them.
    let at = vec![(0.0, Rgba::rgb(0, 0, 0)), (9.0, Rgba::rgb(9, 9, 9))];
    let stops = rustgis_map::raster::RasterStops::new(at, false).ok();
    let grey = "its colours at fixed values aren't published, so it is drawn in grey".to_string();
    assert_eq!(drawn(Ramp::Viridis, false, stops), (None, vec![grey]));
}
