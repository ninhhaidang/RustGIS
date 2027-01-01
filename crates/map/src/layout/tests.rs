use super::*;
use crate::symbology::MAX_DASH_STEP;
use rustgis_data::query::Env;

/// Several figures of one layer, worked out in one pass over its rows, are the figures worked out
/// one by one, errors included (#2853).
#[test]
fn a_layers_figures_in_one_pass_are_the_figures_one_by_one() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
    let fields = vec![Field::new("n", FieldType::Double), Field::new("m", FieldType::Integer), Field::new("name", FieldType::Text)];
    let mut ds = Dataset::new("sites", GeometryType::None, fields);
    for (n, m) in [(Value::Float(2.5), 3), (Value::Float(-1.0), 4), (Value::Null, 5), (Value::Float(f64::NAN), 6), (Value::Float(100.0), 7)]
    {
        ds.push(None, vec![n, Value::Int(m), Value::Text("x".into())]);
    }
    let mut layer = crate::Layer::new(1, ds);
    let wanted = [
        (StatKind::Count, None),
        (StatKind::Sum, Some("n")),
        (StatKind::Mean, Some("n")),
        (StatKind::Min, Some("m")),
        (StatKind::Max, Some("m")),
        (StatKind::Sum, Some("name")),
        (StatKind::Sum, Some("nosuch")),
        (StatKind::Sum, None),
        (StatKind::Mean, Some("n")),
    ];
    for query in [None, Some("m > 3")] {
        layer.definition_query = query.map(String::from);
        let one_by_one: Vec<_> = wanted.iter().map(|(stat, field)| layer_statistic(&layer, *stat, *field)).collect();
        assert_eq!(layer_statistics(&layer, &wanted), one_by_one, "{query:?}");
    }
}

/// A layer renamed is renamed in the tokens that name it, whatever their statistic or field, and
/// a text none of them names is left as it is (#2853).
#[test]
fn statistic_tokens_follow_a_renamed_layer() {
    let to_z = |l: &str| (l == "A").then(|| "Z".to_string());
    assert_eq!(
        rename_stat_layers("{count:A} {sum:A:f} {count:A} {max:B:A} {scale}", to_z).as_deref(),
        Some("{count:Z} {sum:Z:f} {count:Z} {max:B:A} {scale}")
    );
    assert_eq!(rename_stat_layers("{count:B} {sum:B:A} A", to_z), None);
}

/// The tokens a notice reads also include the figure kinds written without their field, which
/// are no tokens to draw or to require a capability for (#2853).
#[test]
fn statistic_tokens_and_gaps_include_a_figure_without_its_field() {
    fn read(t: &str) -> Vec<(&str, StatKind, &str, Option<&str>)> {
        stat_tokens_and_gaps(t).into_iter().map(|s| (s.token, s.stat, s.layer, s.field)).collect()
    }
    assert_eq!(
        read("{sum:A} {sum:A:b} {count:C} {mean:Zone: north} {max:} {sum::x} {min:A:} {foo:A}"),
        vec![
            ("{sum:A}", StatKind::Sum, "A", None),
            ("{sum:A:b}", StatKind::Sum, "A", Some("b")),
            ("{count:C}", StatKind::Count, "C", None),
            ("{mean:Zone: north}", StatKind::Mean, "Zone", Some(" north")),
            ("{min:A:}", StatKind::Min, "A", None),
        ]
    );
    assert_eq!(stat_tokens("{sum:A} {sum:A:b}").len(), 1, "a figure without its field is no token");
}

/// A text's statistic tokens (#2853): each kind, a layer named with a colon, and braces that
/// aren't one left alone.
#[test]
fn statistic_tokens_are_read_from_a_text() {
    fn read(t: &str) -> Vec<(&str, StatKind, &str, Option<&str>)> {
        stat_tokens(t).into_iter().map(|s| (s.token, s.stat, s.layer, s.field)).collect()
    }
    assert_eq!(
        read("{count:Houses} houses, {sum:Plants:mw} MW at {scale}"),
        vec![("{count:Houses}", StatKind::Count, "Houses", None), ("{sum:Plants:mw}", StatKind::Sum, "Plants", Some("mw")),]
    );
    assert_eq!(
        read("{mean:Zone: north:pop}{min:A:b}{max:A:b}{count:Zone: north}"),
        vec![
            ("{mean:Zone: north:pop}", StatKind::Mean, "Zone: north", Some("pop")),
            ("{min:A:b}", StatKind::Min, "A", Some("b")),
            ("{max:A:b}", StatKind::Max, "A", Some("b")),
            ("{count:Zone: north}", StatKind::Count, "Zone: north", None),
        ]
    );
    // Not tokens: other names, an empty layer or field, a sum without its field, an alias the
    // chart's codes take, a brace left open, a brace inside.
    for t in ["{foo}", "{sum:}", "{count:}", "{sum:A}", "{sum::b}", "{sum:A:}", "{average:A:b}", "{Count:A}", "{count:A", "{count:{A}}"] {
        assert_eq!(read(t), vec![], "{t}");
    }
}

/// A layer's statistic (#2853) over the features its definition query keeps, its numbers read
/// as a chart's: nulls and non-finite values skipped; a field it lacks, one with no numbers, or
/// no number among the kept features, none.
#[test]
fn layer_statistics_read_the_features_the_definition_query_keeps() {
    use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};
    let fields = vec![Field::new("n", FieldType::Double), Field::new("name", FieldType::Text), Field::new("keep", FieldType::Integer)];
    let mut ds = Dataset::new("sites", GeometryType::None, fields);
    for (n, keep) in
        [(Value::Float(2.5), 1), (Value::Float(-1.0), 1), (Value::Null, 1), (Value::Float(f64::NAN), 1), (Value::Float(100.0), 0)]
    {
        ds.push(None, vec![n, Value::Text("x".into()), Value::Int(keep)]);
    }
    let mut layer = crate::Layer::new(1, ds);
    let stat = layer_statistic;
    // Every feature: five, and the 100 counted.
    assert_eq!(stat(&layer, StatKind::Count, None), Ok(5.0));
    assert_eq!(stat(&layer, StatKind::Max, Some("n")), Ok(100.0));
    layer.definition_query = Some("keep = 1".into());
    assert_eq!(stat(&layer, StatKind::Count, None), Ok(4.0));
    assert_eq!(stat(&layer, StatKind::Sum, Some("n")), Ok(1.5));
    assert_eq!(stat(&layer, StatKind::Mean, Some("n")), Ok(0.75));
    assert_eq!(stat(&layer, StatKind::Min, Some("n")), Ok(-1.0));
    assert_eq!(stat(&layer, StatKind::Max, Some("n")), Ok(2.5));
    assert_eq!(stat(&layer, StatKind::Sum, Some("nosuch")), Err(StatMissing::Field));
    assert_eq!(stat(&layer, StatKind::Sum, None), Err(StatMissing::Field));
    assert_eq!(stat(&layer, StatKind::Sum, Some("name")), Err(StatMissing::NotNumeric));
    // A figure is over the whole layer, so a query that reads the series page's values (`@page_number`)
    // is read with no page: the values are null and it keeps nothing.
    layer.definition_query = Some("@page_number > 0".into());
    assert_eq!(stat(&layer, StatKind::Count, None), Ok(0.0));
    // A query keeping none: a count of 0, no sum.
    layer.definition_query = Some("keep = 7".into());
    assert_eq!(stat(&layer, StatKind::Count, None), Ok(0.0));
    assert_eq!(stat(&layer, StatKind::Sum, Some("n")), Err(StatMissing::NoValue));
    // A query that doesn't read keeps every feature, as the map draws them all.
    layer.definition_query = Some("keep = = 1".into());
    assert_eq!(stat(&layer, StatKind::Count, None), Ok(5.0));
}

/// A chart of layer "t" with `extra` keys (its field among them).
fn chart(extra: serde_json::Value) -> ElementKind {
    let mut c = serde_json::json!({"frame": 1, "layer": "t"});
    if let (Some(c), Some(e)) = (c.as_object_mut(), extra.as_object()) {
        c.extend(e.clone());
    }
    serde_json::from_value(serde_json::json!({ "Chart": c })).unwrap()
}

/// Places: name, region, people; a missing number for region "S", a blank region.
fn places() -> rustgis_data::Dataset {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let mut ds = Dataset::new(
        "t",
        rustgis_data::GeometryType::Point,
        vec![Field::new("name", FieldType::Text), Field::new("region", FieldType::Text), Field::new("people", FieldType::Double)],
    );
    let text = |t: &str| Value::Text(t.into());
    for (name, region, people) in [
        ("a", text("N"), Value::Float(10.0)),
        ("b", text("S"), Value::Float(4.0)),
        ("c", text("N"), Value::Float(2.0)),
        ("d", text("E"), Value::Float(7.0)),
        ("e", text("S"), Value::Null),
        ("f", Value::Null, Value::Float(1.0)),
        ("g", text("W"), Value::Float(-3.0)),
    ] {
        ds.push(None, vec![text(name), region, people]);
    }
    ds
}

fn bars(d: &ChartData) -> Vec<(f64, &str)> {
    d.bars.iter().map(|(v, n)| (*v, n.as_str())).collect()
}

/// A chart outside a layout (#3678) reads the rows it is given, as a layout's grouped chart reads
/// its layer's: a sum per region, the largest first, the feature with no number counted.
#[test]
fn grouped_bars_sum_the_rows_they_are_given_by_group() {
    let ds = places();
    let all = grouped_bars(&ds, None, "region", "people", StatKind::Sum, CHART_BARS).unwrap();
    assert_eq!(bars(&all), [(12.0, "N"), (7.0, "E"), (4.0, "S"), (1.0, CHART_BLANK), (-3.0, "W")]);
    assert_eq!((all.no_number, all.left_out), (1, 0));
    // Only the first four rows: a, b, c and d.
    let kept = [true, true, true, true, false, false, false];
    let some = grouped_bars(&ds, Some(&kept), "region", "people", StatKind::Sum, CHART_BARS).unwrap();
    assert_eq!(bars(&some), [(12.0, "N"), (7.0, "E"), (4.0, "S")]);
    assert_eq!(some.no_number, 0);
}

/// A count reads no number, so it counts the feature a sum leaves out; past its limit the rest
/// are gathered in an Other bar, none left out.
#[test]
fn grouped_bars_count_every_row_and_gather_those_past_the_limit() {
    let ds = places();
    let d = grouped_bars(&ds, None, "region", "region", StatKind::Count, 3).unwrap();
    assert_eq!(bars(&d), [(2.0, "N"), (2.0, "S"), (3.0, CHART_OTHER)]);
    assert_eq!((d.no_number, d.left_out), (0, 0));
    assert!(grouped_bars(&ds, None, "nowhere", "people", StatKind::Sum, 3).is_none());
}

/// A layer of `n` rows: a text `id` and a number `num` unique per row, `few` of three values, and a
/// `people` to sum.
fn many_values(n: usize) -> rustgis_data::Dataset {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let fields = vec![
        Field::new("id", FieldType::Text),
        Field::new("num", FieldType::Integer),
        Field::new("few", FieldType::Text),
        Field::new("people", FieldType::Double),
    ];
    let mut ds = Dataset::new("t", rustgis_data::GeometryType::None, fields);
    for i in 0..n {
        ds.push(None, vec![Value::Text(format!("id-{i}")), Value::Int(i as i64), Value::Text(format!("v{}", i % 3)), Value::Float(1.0)]);
    }
    ds
}

/// A grouped chart (#4191) tallies the distinct values of its group field, and of its stack field and
/// their pairs, within what memory gives it: past that it reads no bars and says so, whatever the
/// number of rows, so a field with a value per row is refused rather than held.
#[test]
fn a_grouped_chart_with_more_values_than_its_memory_holds_is_refused_not_cut() {
    let ds = many_values(2000);
    let small = Some(100 * chart::PER_GROUP);
    let by = |group: &str| chart(serde_json::json!({"field": "people", "group": group, "statistic": "count"}));
    // A text and a number of its own on every row.
    for group in ["id", "num"] {
        let d = by(group).chart_data_within(&ds, None, None, small).unwrap();
        assert!(d.too_many_values && d.bars.is_empty(), "{group}: {d:?}");
        let d = by(group).chart_data_within(&ds, None, None, Some(1 << 30)).unwrap();
        assert!(!d.too_many_values, "{group}");
        assert_eq!(d.bars.len(), CHART_BARS, "{group}");
    }
    // The limit counts values, not rows: three values of 2,000 rows fit the same small limit.
    let d = by("few").chart_data_within(&ds, None, None, small).unwrap();
    assert_eq!((d.too_many_values, d.bars.len()), (false, 3));
    // Rows the query keeps are the ones tallied.
    let kept: Vec<bool> = (0..2000).map(|i| i < 50).collect();
    assert!(!by("id").chart_data_within(&ds, Some(&kept), None, small).unwrap().too_many_values);
    // A stack field with a value per row: one group, a pair per row.
    let stacked = chart(serde_json::json!({"field": "people", "group": "few", "statistic": "count", "stack": "id"}));
    assert!(stacked.chart_data_within(&ds, None, None, small).unwrap().too_many_values);
    assert!(!stacked.chart_data_within(&ds, None, None, Some(1 << 30)).unwrap().too_many_values);
    // The limit is never below its floor, so a layer of ordinary size is never refused.
    assert!(tally_limit() >= TALLY_FLOOR);
    assert_eq!(std::mem::size_of::<stats::Tally>(), 48);
}

/// Numbers that are written alike but differ in their bits are one group, as ever, and each one
/// is still a key the tally holds (#4191): 2,000 of them past a small cap are refused, grouped or
/// stacked, though the groups and the names stay at one.
#[test]
fn a_chart_charges_the_keys_of_values_that_read_alike() {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let mut ds =
        Dataset::new("t", rustgis_data::GeometryType::None, vec![Field::new("d", FieldType::Double), Field::new("s", FieldType::Text)]);
    for i in 0..2000 {
        ds.push(None, vec![Value::Float(1.0 + i as f64 * (-44.0_f64).exp2()), Value::Text("x".into())]);
    }
    let first = ds.value(0, 0).to_string();
    assert!((1..2000).all(|i| ds.value(i, 0).to_string() == first), "the values must read alike");
    let small = Some(100 * chart::PER_GROUP);
    let grouped = chart(serde_json::json!({"field": "d", "group": "d", "statistic": "count"}));
    // As many bits as keys: the one group they make is unchanged under a roomy cap.
    let d = grouped.chart_data_within(&ds, None, None, Some(1 << 30)).unwrap();
    assert_eq!((d.too_many_values, d.bars.len(), d.bars.first().map(|b| b.0)), (false, 1, Some(2000.0)));
    assert!(grouped.chart_data_within(&ds, None, None, small).unwrap().too_many_values);
    // The same as a stack field.
    let stacked = chart(serde_json::json!({"field": "d", "group": "s", "statistic": "count", "stack": "d"}));
    let d = stacked.chart_data_within(&ds, None, None, Some(1 << 30)).unwrap();
    assert_eq!((d.too_many_values, d.bars.len()), (false, 1));
    assert!(stacked.chart_data_within(&ds, None, None, small).unwrap().too_many_values);
}

/// A layer's colours as its map frame draws them (#2487 part 3): each feature by its own
/// geometry (a line in a point layer by its stroke), one without by the layer's, and a colour
/// that depends on `@map_scale` at the frame's scale.
#[test]
fn chart_bars_read_their_layers_colours_as_the_frame_draws_them() {
    use rustgis_data::query::Env;
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let mut ds = Dataset::new("mixed", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Float(3.0)]);
    ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])), vec![Value::Float(2.0)]);
    ds.push(None, vec![Value::Float(1.0)]);
    let mut layer = crate::Layer::new(1, ds);
    let (fill, stroke) = (Rgba::rgb(0, 0, 200), Rgba::rgb(200, 0, 0));
    let mut symbol = layer.renderer.base_symbol();
    (symbol.fill, symbol.stroke, symbol.stroke_width) = (fill, stroke, 1.0);
    layer.renderer = crate::symbology::Renderer::Single(symbol);
    let kind = chart(serde_json::json!({"field": "n", "classes": true}));
    // Largest first: the point, the line, the row without a geometry (drawn as a point).
    let d = kind.chart_data_of(&layer, &Env::default()).unwrap();
    assert_eq!(d.colors, vec![Some(fill), Some(stroke), Some(fill)]);
    // A fill that depends on the scale: the frame's, or none without one.
    layer.symbol_by.fill = Some("CASE WHEN @map_scale < 100000 THEN '#00ff00' ELSE '#ff00ff' END".into());
    let near = kind.chart_data_of(&layer, &Env::default().at_scale(Some(25_000.0))).unwrap();
    assert_eq!(near.colors.first(), Some(&Some(Rgba::rgb(0, 255, 0))));
    let far = kind.chart_data_of(&layer, &Env::default().at_scale(Some(1e6))).unwrap();
    assert_eq!(far.colors.first(), Some(&Some(Rgba::rgb(255, 0, 255))));
}

/// Coloured by classes (#2487 part 3): a bar per feature takes its feature's colour, a grouped
/// bar the colour its counted features share, none (the chart's) when they have several, which
/// are counted, and an Other bar none. Without `classes`, or without colours, none are held.
#[test]
fn chart_bars_take_their_features_colours() {
    let ds = places();
    // A colour per name, so every feature has its own; and per region, shared within one.
    let by_name = |row: usize| Some(Rgba::rgb(row as u8, 0, 0));
    let region = ds.field_index("region").unwrap();
    let by_region = |row: usize| match ds.value(row, region) {
        rustgis_data::ValueRef::Text("N") => Some(Rgba::rgb(1, 0, 0)),
        _ => Some(Rgba::rgb(2, 0, 0)),
    };
    let one = chart(serde_json::json!({"field": "people", "classes": true}));
    let d = one.chart_data_with(&ds, None, Some(&by_name)).unwrap();
    // Largest first: a (10), d (7), b (4), c (2), f (1), g (-3).
    let rows = [0u8, 3, 1, 2, 5, 6];
    assert_eq!(d.colors, rows.iter().map(|r| Some(Rgba::rgb(*r, 0, 0))).collect::<Vec<_>>());
    assert_eq!(d.mixed, 0);
    // Grouped by region: N is a and c, which have a colour each by name.
    let grouped = chart(serde_json::json!({"field": "people", "group": "region", "classes": true}));
    let d = grouped.chart_data_with(&ds, None, Some(&by_name)).unwrap();
    assert_eq!(bars(&d), vec![(12.0, "N"), (7.0, "E"), (4.0, "S"), (1.0, CHART_BLANK), (-3.0, "W")]);
    // S is b alone: e has no number, so its sum doesn't read it.
    assert_eq!(
        d.colors,
        vec![None, Some(Rgba::rgb(3, 0, 0)), Some(Rgba::rgb(1, 0, 0)), Some(Rgba::rgb(5, 0, 0)), Some(Rgba::rgb(6, 0, 0))]
    );
    assert_eq!(d.mixed, 1);
    // A count reads every feature: S is b and e then.
    let counted = chart(serde_json::json!({"field": "people", "group": "region", "statistic": "count", "classes": true}));
    let d = counted.chart_data_with(&ds, None, Some(&by_name)).unwrap();
    assert_eq!(d.mixed, 2);
    // By region, every bar has one colour; the Other bar keeps the chart's.
    let cut = chart(serde_json::json!({"field": "people", "group": "region", "bars": 3, "other": true, "classes": true}));
    let d = cut.chart_data_with(&ds, None, Some(&by_region)).unwrap();
    assert_eq!(bars(&d).last().map(|b| b.1), Some(CHART_OTHER));
    assert_eq!(d.colors, vec![Some(Rgba::rgb(1, 0, 0)), Some(Rgba::rgb(2, 0, 0)), None]);
    assert_eq!((d.mixed, d.unshown), (0, 0), "the Other bar is neither");
    // Features drawn with nothing (a hidden class) give their bar none, not a clear one: N's
    // features are hidden, so N keeps the chart's colour without being mixed, and is counted.
    let hidden_n = |row: usize| by_region(row).filter(|c| *c != Rgba::rgb(1, 0, 0));
    let d = grouped.chart_data_with(&ds, None, Some(&hidden_n)).unwrap();
    assert_eq!(d.colors.first(), Some(&None));
    assert_eq!((d.mixed, d.unshown), (0, 1));
    let d = one.chart_data_with(&ds, None, Some(&hidden_n)).unwrap();
    assert_eq!(d.colors.first(), Some(&None), "a, in N");
    assert_eq!(d.unshown, 2, "a and c, in N");
    // Only some hidden, the bar takes the colour of those that show: N is a, hidden, and c.
    let hidden_a = |row: usize| by_name(row).filter(|_| row != 0);
    let d = grouped.chart_data_with(&ds, None, Some(&hidden_a)).unwrap();
    assert_eq!(d.colors.first(), Some(&Some(Rgba::rgb(2, 0, 0))));
    assert_eq!((d.mixed, d.unshown), (0, 0));
    // The colour a symbol shows: a line's stroke, an area's fill or its outline where the
    // fill is clear, none when it draws nothing.
    use crate::symbology::Symbol;
    use rustgis_data::GeometryType as G;
    let red = Rgba::rgb(200, 0, 0);
    let area = Symbol { fill: red, ..Symbol::default_for(G::Polygon, 0) };
    assert_eq!(area.shown_colour(G::Polygon), Some(red));
    assert_eq!(area.shown_colour(G::Polyline), Some(area.stroke));
    let outline = Symbol { fill: Rgba::new(0, 0, 0, 0), ..area };
    assert_eq!(outline.shown_colour(G::Polygon), Some(area.stroke));
    let hidden = Symbol { stroke: Rgba::new(0, 0, 0, 0), ..outline };
    assert_eq!(hidden.shown_colour(G::Polygon), None);
    // A point drawn as an image shows no one colour; drawn as a shape, its fill.
    let dot = Symbol { fill: red, ..Symbol::default_for(G::Point, 0) };
    assert_eq!(dot.shown_colour(G::Point), Some(red));
    let image = Symbol { marker: crate::symbology::Marker::Picture(crate::symbology::Picture::new("iVBORw0KGgo=")), ..dot };
    assert_eq!(image.shown_colour(G::Point), None);
    // Not coloured: no colours are read.
    assert!(one.chart_data(&ds).unwrap().colors.is_empty());
    let plain = chart(serde_json::json!({"field": "people"}));
    assert!(plain.chart_data(&ds).unwrap().colors.is_empty());
    assert!(!plain.chart_uses_classes() && one.chart_uses_classes());
}

/// Places by region and kind (#2487 part 3b): N has an x and a y, S an x and a y with no
/// number, E a y and one without a kind, W a negative x.
fn kinds() -> rustgis_data::Dataset {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let mut ds = Dataset::new(
        "t",
        rustgis_data::GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Text), Field::new("people", FieldType::Double)],
    );
    let text = |t: &str| Value::Text(t.into());
    for (region, kind, people) in [
        ("N", text("x"), Value::Float(10.0)),
        ("N", text("y"), Value::Float(2.0)),
        ("S", text("x"), Value::Float(4.0)),
        ("S", text("y"), Value::Null),
        ("E", text("y"), Value::Float(7.0)),
        ("E", Value::Null, Value::Float(1.0)),
        ("W", text("x"), Value::Float(-3.0)),
    ] {
        ds.push(None, vec![text(region), kind, people]);
    }
    ds
}

fn key(d: &ChartData) -> Vec<&str> {
    d.key.iter().map(|(n, _)| n.as_str()).collect()
}

/// A grouped chart that sums or counts splits each bar by the values of its stack field, in
/// the order of the key: their totals, largest first, or by label A to Z; the stretches add up
/// to the bar, an Other bar's to its groups'. Ungrouped, by its own group field, or taking a
/// mean, it isn't stacked.
#[test]
fn stacked_bars_split_by_a_second_field() {
    let ds = kinds();
    let palette = crate::diagram::CATEGORY_COLORS;
    let summed = chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind"}));
    let d = summed.chart_data(&ds).unwrap();
    assert_eq!(bars(&d), vec![(12.0, "N"), (8.0, "E"), (4.0, "S"), (-3.0, "W")]);
    assert_eq!(key(&d), vec!["x", "y", CHART_BLANK]);
    assert_eq!(d.key.iter().map(|k| k.1).collect::<Vec<_>>(), palette[..3].to_vec());
    assert_eq!(d.stretches, vec![vec![10.0, 2.0, 0.0], vec![0.0, 7.0, 1.0], vec![4.0, 0.0, 0.0], vec![-3.0, 0.0, 0.0]]);
    assert_eq!((d.no_number, d.key_kept), (1, 0));
    assert!(d.colors.is_empty());

    // Counted, every feature is in a stretch, the one with no number too.
    let counted = chart(serde_json::json!({"field": "people", "group": "region", "statistic": "count", "stack": "kind"}));
    let d = counted.chart_data(&ds).unwrap();
    assert_eq!(bars(&d), vec![(2.0, "N"), (2.0, "S"), (2.0, "E"), (1.0, "W")]);
    assert_eq!(d.stretches, vec![vec![1.0, 1.0, 0.0], vec![1.0, 1.0, 0.0], vec![0.0, 1.0, 1.0], vec![1.0, 0.0, 0.0]]);

    // An Other bar adds up the stretches of the groups it gathers.
    let cut = chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind", "bars": 2, "other": true}));
    let d = cut.chart_data(&ds).unwrap();
    assert_eq!(bars(&d), vec![(12.0, "N"), (9.0, CHART_OTHER)]);
    assert_eq!(d.stretches, vec![vec![10.0, 2.0, 0.0], vec![1.0, 7.0, 1.0]]);
    // The bars left out leave the key too: N shows no blank kind.
    let left = chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind", "bars": 1}));
    let d = left.chart_data(&ds).unwrap();
    assert_eq!((key(&d), d.stretches.clone(), d.left_out), (vec!["x", "y"], vec![vec![10.0, 2.0]], 3));

    // By label, the key goes A to Z as the bars do.
    let by_label = chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind", "order": "category"}));
    let d = by_label.chart_data(&ds).unwrap();
    assert_eq!(key(&d), vec![CHART_BLANK, "x", "y"]);
    assert_eq!(d.stretches.first(), Some(&vec![1.0, 0.0, 7.0]));

    for flat in [
        serde_json::json!({"field": "people", "stack": "kind"}),
        serde_json::json!({"field": "people", "group": "region", "stack": "Region"}),
        serde_json::json!({"field": "people", "group": "region", "statistic": "mean", "stack": "kind"}),
        serde_json::json!({"field": "people", "group": "region", "stack": " "}),
        serde_json::json!({"field": "people", "group": "region", "stack": "region "}),
    ] {
        let kind = chart(flat.clone());
        // A blank one doesn't ask a reader for stacking.
        assert!(kind.chart_uses_stack() != (flat["stack"] == " ") && kind.chart_stack().is_none());
        let d = kind.chart_data(&ds).unwrap();
        assert!(d.key.is_empty() && d.stretches.is_empty());
    }
    assert!(summed.chart_uses_stack() && !chart(serde_json::json!({"field": "people"})).chart_uses_stack());
    // A stack field the layer hasn't (deleted since, say) leaves the bars whole, and says so.
    let gone = chart(serde_json::json!({"field": "people", "group": "region", "stack": "gone"})).chart_data(&ds).unwrap();
    let whole = chart(serde_json::json!({"field": "people", "group": "region"})).chart_data(&ds).unwrap();
    assert!(gone.stack_gone && gone.key.is_empty() && gone.stretches.is_empty() && gone.bars == whole.bars && !whole.stack_gone);
}

/// A bar a stretch of which adds up past a number's range, or whose stretches do once stacked,
/// its total within it, is drawn whole and counted, its stretches left empty rather than that
/// one taken as 0; the others stack.
#[test]
fn a_stretch_past_a_numbers_range_leaves_its_bar_whole() {
    let names = || vec![Some("x".to_string()), Some("y".to_string())];
    // Bar 0: x = 1e308 twice, past the range, y = -1e308. Bar 1, Other of groups 1 and 2,
    // each with an x of 1e308 and group 1 a y of -1e308: x adds up past it once merged.
    let cells =
        |c: &[((usize, usize), f64)]| c.iter().map(|(p, v)| (*p, (*v, Shade::Unread))).collect::<std::collections::BTreeMap<_, _>>();
    let pairs =
        [((0, 0), f64::INFINITY), ((0, 1), -1e308), ((1, 0), 1e308), ((1, 1), -1e308), ((2, 0), 1e308), ((3, 0), 2.0), ((3, 1), 1.0)];
    let bar_of = [Some(0), Some(1), Some(1), Some(2)];
    let (key, stretches, _, _, whole) = stack_bars(&cells(&pairs), &bar_of, 3, names(), false, true);
    assert_eq!(key.len(), 2);
    assert_eq!(stretches, vec![Vec::new(), Vec::new(), vec![2.0, 1.0]]);
    assert_eq!(whole, 2);
    // Each stretch within the range, x and y above zero adding up past it once stacked, the
    // bar's total (z below zero) still within it.
    let names = vec![Some("x".to_string()), Some("y".to_string()), Some("z".to_string())];
    let pairs = [((0, 0), 1e308), ((0, 1), 1e308), ((0, 2), -1e308)];
    let (_, stretches, _, _, whole) = stack_bars(&cells(&pairs), &[Some(0)], 1, names, false, true);
    assert_eq!((stretches, whole), (vec![Vec::new()], 1));
    // Its values' totals past the range too, x and y order as 0, after z's 1.
    let names = vec![Some("x".to_string()), Some("y".to_string()), Some("z".to_string())];
    let pairs = [((0, 0), 1e308), ((0, 1), 1e308), ((1, 0), 1e308), ((1, 1), 1e308), ((1, 2), 1.0)];
    let (key, ..) = stack_bars(&cells(&pairs), &[Some(0), Some(1)], 2, names, false, false);
    assert_eq!(key.first().map(|k| k.0.as_str()), Some("z"));
}

/// Past the palette's colours, the key keeps all but the last of the values with the largest
/// totals and gathers the rest in a grey Other.
#[test]
fn a_stack_key_past_its_colours_gathers_an_other() {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let mut ds = Dataset::new(
        "t",
        rustgis_data::GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Integer), Field::new("people", FieldType::Double)],
    );
    for k in 0..10 {
        ds.push(None, vec![Value::Text("A".into()), Value::Int(k), Value::Float(10.0 - k as f64)]);
    }
    let d = chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind"})).chart_data(&ds).unwrap();
    assert_eq!(key(&d), vec!["0", "1", "2", "3", "4", "5", "6", CHART_OTHER]);
    assert_eq!(d.key.len(), CHART_STACKS);
    assert_eq!(d.key.last().map(|k| k.1), Some(crate::symbology::OTHER_FILL));
    assert_eq!(d.stretches, vec![vec![10.0, 9.0, 8.0, 7.0, 6.0, 5.0, 4.0, 6.0]]);
    assert_eq!(d.key_gathered, 3);
    assert_eq!(
        chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind", "bars": 1}))
            .chart_data(&kinds())
            .unwrap()
            .key_gathered,
        0
    );
    // By label, the key still keeps the largest values, ordered A to Z once kept.
    let mut ds = Dataset::new(
        "t",
        rustgis_data::GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Integer), Field::new("people", FieldType::Double)],
    );
    for k in 0..10 {
        ds.push(None, vec![Value::Text("A".into()), Value::Int(k), Value::Float(k as f64 + 1.0)]);
    }
    let d = chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind", "order": "category"})).chart_data(&ds).unwrap();
    assert_eq!(key(&d), vec!["3", "4", "5", "6", "7", "8", "9", CHART_OTHER]);
    assert_eq!(d.stretches, vec![vec![4.0, 5.0, 6.0, 7.0, 8.0, 9.0, 10.0, 6.0]]);
}

/// Stacked and coloured by classes, each value of the key takes the colour all its features on
/// the bars shown share on the map; one whose features have several, or show none, keeps its
/// palette colour and is counted. The bars hold no colours of their own.
#[test]
fn stacked_bars_colour_their_key_by_classes() {
    let ds = kinds();
    let palette = crate::diagram::CATEGORY_COLORS;
    let kind = chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind", "classes": true}));
    let ki = ds.field_index("kind").unwrap();
    let (red, blue, green) = (Rgba::rgb(200, 0, 0), Rgba::rgb(0, 0, 200), Rgba::rgb(0, 200, 0));
    let by_kind = |row: usize| match ds.value(row, ki) {
        rustgis_data::ValueRef::Text("x") => Some(red),
        rustgis_data::ValueRef::Text(_) => Some(blue),
        _ => Some(green),
    };
    let d = kind.chart_data_with(&ds, None, Some(&by_kind)).unwrap();
    assert_eq!(d.key.iter().map(|k| k.1).collect::<Vec<_>>(), vec![red, blue, green]);
    assert_eq!((d.key_kept, d.mixed, d.unshown), (0, 0, 0));
    assert!(d.colors.is_empty());
    // A colour per feature: x and y have several, the blank one feature's own.
    let by_row = |row: usize| Some(Rgba::rgb(row as u8, 0, 0));
    let d = kind.chart_data_with(&ds, None, Some(&by_row)).unwrap();
    assert_eq!(d.key.iter().map(|k| k.1).collect::<Vec<_>>(), vec![palette[0], palette[1], Rgba::rgb(5, 0, 0)]);
    assert_eq!(d.key_kept, 2);
    // Drawn with nothing, every value keeps its palette colour.
    let d = kind.chart_data_with(&ds, None, Some(&|_| None)).unwrap();
    assert_eq!(d.key.iter().map(|k| k.1).collect::<Vec<_>>(), palette[..3].to_vec());
    assert_eq!(d.key_kept, 3);
    // A value's colour is read over the bars shown: x red on A's bar, blue on B's left out,
    // and mixed once B is gathered in an Other bar.
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let mut ds = Dataset::new(
        "t",
        rustgis_data::GeometryType::Point,
        vec![Field::new("region", FieldType::Text), Field::new("kind", FieldType::Text), Field::new("people", FieldType::Double)],
    );
    ds.push(None, vec![Value::Text("A".into()), Value::Text("x".into()), Value::Float(10.0)]);
    ds.push(None, vec![Value::Text("B".into()), Value::Text("x".into()), Value::Float(1.0)]);
    let by_region = |row: usize| Some(if row == 0 { red } else { blue });
    let one = |other: bool| {
        chart(serde_json::json!({"field": "people", "group": "region", "stack": "kind", "classes": true, "bars": 1, "other": other}))
            .chart_data_with(&ds, None, Some(&by_region))
            .unwrap()
    };
    let d = one(false);
    assert_eq!((d.key.iter().map(|k| k.1).collect::<Vec<_>>(), d.key_kept), (vec![red], 0));
    let d = one(true);
    assert_eq!((d.key.iter().map(|k| k.1).collect::<Vec<_>>(), d.key_kept), (vec![palette[0]], 1));
}

/// Ungrouped, a bar per feature with a number, largest first, labelled by its field; the
/// rest are counted, not drawn.
#[test]
fn an_ungrouped_chart_draws_a_bar_per_feature() {
    let d = chart(serde_json::json!({"field": "people", "label": "name"})).chart_data(&places()).unwrap();
    assert_eq!(bars(&d), [(10.0, "a"), (7.0, "d"), (4.0, "b"), (2.0, "c"), (1.0, "f"), (-3.0, "g")]);
    assert_eq!((d.labelled, d.left_out, d.no_number, d.title.as_str()), (true, 0, 1, "people"));
    // A label field the layer hasn't leaves the bars unlabelled; a field it hasn't, no chart.
    assert!(!chart(serde_json::json!({"field": "people", "label": "gone"})).chart_data(&places()).unwrap().labelled);
    assert!(chart(serde_json::json!({"field": "gone"})).chart_data(&places()).is_none());
    assert!(chart(serde_json::json!({"field": "people", "group": "gone"})).chart_data(&places()).is_none());
}

/// Grouped, a bar per value (blank ones together), the statistic over its features; a count
/// counts features with no number, the others leave them out and say how many.
#[test]
fn a_grouped_chart_draws_the_statistic_per_value() {
    let ds = places();
    let grouped = |stat: &str| chart(serde_json::json!({"field": "people", "group": "region", "statistic": stat})).chart_data(&ds).unwrap();
    let sum = grouped("sum");
    assert_eq!(bars(&sum), [(12.0, "N"), (7.0, "E"), (4.0, "S"), (1.0, CHART_BLANK), (-3.0, "W")]);
    assert_eq!((sum.labelled, sum.no_number, sum.title.as_str()), (true, 1, "Sum of people by region"));
    let count = grouped("count");
    assert_eq!(bars(&count), [(2.0, "N"), (2.0, "S"), (1.0, "E"), (1.0, CHART_BLANK), (1.0, "W")]);
    assert_eq!((count.no_number, count.title.as_str()), (0, "Count by region"));
    assert_eq!(bars(&grouped("mean")), [(7.0, "E"), (6.0, "N"), (4.0, "S"), (1.0, CHART_BLANK), (-3.0, "W")]);
    assert_eq!(bars(&grouped("min"))[0], (7.0, "E"));
    assert_eq!(bars(&grouped("max"))[0], (10.0, "N"));
    // A value whose features have no number has no bar.
    let mut only_null = places();
    only_null.features.truncate_rows(1);
    let i = only_null.field_index("people").unwrap();
    only_null.features.set_value(0, i, rustgis_data::Value::Null);
    let d = chart(serde_json::json!({"field": "people", "group": "region"})).chart_data(&only_null).unwrap();
    assert_eq!((d.bars.len(), d.no_number), (0, 1));
    // A value that reads "(blank)" is a bar of its own; a blank one joins the features with none.
    let mut blanks = places();
    let i = blanks.field_index("region").unwrap();
    blanks.features.set_value(0, i, rustgis_data::Value::Text(CHART_BLANK.into()));
    blanks.features.set_value(1, i, rustgis_data::Value::Text("  ".into()));
    let d = chart(serde_json::json!({"field": "people", "group": "region", "statistic": "count", "order": "layer"}))
        .chart_data(&blanks)
        .unwrap();
    assert_eq!(bars(&d), [(1.0, CHART_BLANK), (2.0, CHART_BLANK), (1.0, "N"), (1.0, "E"), (1.0, "S"), (1.0, "W")]);
}

/// The four orders; ties keep the layer's order.
#[test]
fn a_chart_orders_its_bars() {
    let ds = places();
    let ordered = |order: &str| {
        let d =
            chart(serde_json::json!({"field": "people", "group": "region", "statistic": "count", "order": order})).chart_data(&ds).unwrap();
        d.bars.into_iter().map(|(_, n)| n).collect::<Vec<_>>()
    };
    assert_eq!(ordered("descending"), ["N", "S", "E", CHART_BLANK, "W"]);
    assert_eq!(ordered("ascending"), ["E", CHART_BLANK, "W", "N", "S"]);
    assert_eq!(ordered("category"), [CHART_BLANK, "E", "N", "S", "W"]);
    assert_eq!(ordered("layer"), ["N", "S", "E", CHART_BLANK, "W"]);
}

/// Past its limit, bars are left out and counted, or gathered in a last Other bar measured
/// over their features, whatever the order; a limit of 1 gathers them all.
#[test]
fn a_chart_past_its_limit_leaves_bars_out_or_gathers_them() {
    let ds = places();
    let cut = |extra: serde_json::Value| {
        let mut keys = serde_json::json!({"field": "people", "group": "region"});
        if let (Some(k), Some(e)) = (keys.as_object_mut(), extra.as_object()) {
            k.extend(e.clone());
        }
        chart(keys).chart_data(&ds).unwrap()
    };
    let left = cut(serde_json::json!({"bars": 2}));
    assert_eq!((bars(&left), left.left_out), (vec![(12.0, "N"), (7.0, "E")], 3));
    let other = cut(serde_json::json!({"bars": 3, "other": true}));
    assert_eq!((bars(&other), other.left_out), (vec![(12.0, "N"), (7.0, "E"), (2.0, CHART_OTHER)], 0));
    // Ascending, Other still comes last; its mean is over the features of the bars it gathers.
    let mean = cut(serde_json::json!({"bars": 2, "other": true, "order": "ascending", "statistic": "mean"}));
    assert_eq!(bars(&mean), [(-3.0, "W"), (4.8, CHART_OTHER)]);
    let all = cut(serde_json::json!({"bars": 1, "other": true, "statistic": "count"}));
    assert_eq!(bars(&all), [(7.0, CHART_OTHER)]);
    // Fewer bars than the limit: no Other bar.
    assert_eq!(cut(serde_json::json!({"bars": 9, "other": true})).bars.len(), 5);
    // Ungrouped, Other sums the features past the limit; a limit out of range is read clamped.
    // Unlabelled, the bars are labelled then, so the Other bar is named.
    let ungrouped = chart(serde_json::json!({"field": "people", "bars": 3, "other": true})).chart_data(&ds).unwrap();
    assert_eq!((bars(&ungrouped), ungrouped.labelled), (vec![(10.0, ""), (7.0, ""), (4.0, CHART_OTHER)], true));
    assert!(!chart(serde_json::json!({"field": "people", "bars": 3})).chart_data(&ds).unwrap().labelled);
    assert_eq!(cut(serde_json::json!({"bars": 0})).bars.len(), 1);
    let mut many = rustgis_data::Dataset::new(
        "t",
        rustgis_data::GeometryType::Point,
        vec![rustgis_data::Field::new("people", rustgis_data::FieldType::Double)],
    );
    for i in 0..150 {
        many.push(None, vec![rustgis_data::Value::Float(i as f64)]);
    }
    let d = chart(serde_json::json!({"field": "people", "bars": 5000})).chart_data(&many).unwrap();
    assert_eq!((d.bars.len(), d.left_out), (MAX_CHART_BARS, 50));
    // An Other bar past a number's range isn't drawn: the bars it would gather are left out.
    let mut huge = places();
    let i = huge.field_index("people").unwrap();
    huge.features.edit_rows(|rows| {
        for f in rows.iter_mut() {
            f.attrs[i] = rustgis_data::Value::Float(f64::MAX);
        }
    });
    let d = chart(serde_json::json!({"field": "people", "bars": 2, "other": true})).chart_data(&huge).unwrap();
    assert_eq!((d.bars.len(), d.left_out, d.out_of_range), (1, 0, 6));
    // So is a grouped bar's: N sums two of them; a count of the same features is drawn.
    let grouped =
        |stat: &str| chart(serde_json::json!({"field": "people", "group": "region", "statistic": stat})).chart_data(&huge).unwrap();
    let sum = grouped("sum");
    assert_eq!((sum.bars.len(), sum.out_of_range), (3, 2));
    assert!(sum.bars.iter().all(|(v, n)| v.is_finite() && n != "N" && n != "S"));
    assert_eq!((grouped("count").bars.len(), grouped("count").out_of_range), (5, 0));
}

/// The options are left out at their defaults, so a chart saved before keeps its bytes, and
/// read back as written otherwise.
#[test]
fn a_charts_options_are_saved_only_when_set() {
    let plain = chart(serde_json::json!({"field": "people"}));
    assert_eq!(
        serde_json::to_value(&plain).unwrap(),
        serde_json::json!({"Chart": {"frame": 1, "layer": "t", "field": "people", "label": null}})
    );
    assert!(!plain.chart_uses_data_options());
    let set = chart(
        serde_json::json!({"field": "people", "group": "region", "statistic": "mean", "order": "category", "bars": 5, "other": true}),
    );
    let back: ElementKind = serde_json::from_value(serde_json::to_value(&set).unwrap()).unwrap();
    assert_eq!(back, set);
    assert!(set.chart_uses_data_options());
    for one in [
        serde_json::json!({"group": "region"}),
        // Kept while ungrouped, which an older reader would save without.
        serde_json::json!({"statistic": "count"}),
        serde_json::json!({"order": "layer"}),
        serde_json::json!({"bars": 21}),
        serde_json::json!({"other": true}),
    ] {
        let mut keys = one.clone();
        keys["field"] = serde_json::json!("people");
        assert!(chart(keys).chart_uses_data_options(), "{one}");
    }
}

/// Its look options are left out at their defaults too, read back as written otherwise, and
/// each one alone tells an older reader it can't draw the chart.
#[test]
fn a_charts_look_is_saved_only_when_set() {
    let plain = chart(serde_json::json!({"field": "people"}));
    assert!(!plain.chart_uses_look_options());
    assert_eq!(plain.chart_look(), Some(ChartLook::default()));
    let set = chart(serde_json::json!({
        "field": "people", "orientation": "Vertical", "values": true, "decimals": 0, "title": "",
        "bar_color": [194, 24, 91, 255], "label_align": "Right"
    }));
    let back: ElementKind = serde_json::from_value(serde_json::to_value(&set).unwrap()).unwrap();
    assert_eq!(back, set);
    let look = set.chart_look().unwrap();
    assert_eq!((look.orientation, look.values, look.decimals), (Orientation::Vertical, true, Some(0)));
    assert_eq!((look.bar_color, look.label_align), (Rgba::rgb(194, 24, 91), TextAlign::Right));
    for one in [
        serde_json::json!({"orientation": "Vertical"}),
        serde_json::json!({"values": true}),
        serde_json::json!({"decimals": 2}),
        serde_json::json!({"title": ""}),
        serde_json::json!({"bar_color": [0, 0, 0, 255]}),
        serde_json::json!({"label_align": "Right"}),
    ] {
        let mut keys = one.clone();
        keys["field"] = serde_json::json!("people");
        let c = chart(keys);
        assert!(c.chart_uses_look_options() && !c.chart_uses_data_options(), "{one}");
    }
}

/// Its own title, none, or the title it is given; the data's title follows it.
#[test]
fn a_chart_takes_its_own_title_or_none() {
    let ds = places();
    let titled = |extra: serde_json::Value| {
        let mut keys = serde_json::json!({"field": "people", "group": "region", "statistic": "mean"});
        if let (Some(k), Some(e)) = (keys.as_object_mut(), extra.as_object()) {
            k.extend(e.clone());
        }
        chart(keys).chart_data(&ds).unwrap().title
    };
    assert_eq!(titled(serde_json::json!({})), "Mean of people by region");
    assert_eq!(titled(serde_json::json!({"title": "People"})), "People");
    assert_eq!(titled(serde_json::json!({"title": ""})), "");
    assert_eq!(ElementKind::text("x", 9.0, INK, false).chart_title(), None);
}

/// A value as written on its bar: thousands apart, up to two decimals with the zeros they
/// end in dropped, or a fixed number of them.
#[test]
fn a_charts_values_are_written_with_thousands_and_decimals() {
    for (v, decimals, written) in [
        (2095.0, None, "2,095"),
        (13.3, None, "13.3"),
        (1_349_524.0, None, "1,349,524"),
        (0.126, None, "0.13"),
        (0.5, None, "0.5"),
        (-1234.5, None, "-1,234.5"),
        (100.0, None, "100"),
        (-0.001, None, "0"),
        (6.6, Some(0), "7"),
        (6.0, Some(2), "6.00"),
        (-12345.678, Some(1), "-12,345.7"),
        (1.0, Some(9), "1.000000"),
    ] {
        assert_eq!(chart_value_text(v, decimals), written, "{v} {decimals:?}");
    }
}

/// Numbers group by their value, looked up without writing each one out, and values written
/// alike stay one bar: a whole number and its decimal spelling, a number and its text.
#[test]
fn a_chart_groups_numbers_by_what_they_read() {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let mut ds = Dataset::new(
        "t",
        rustgis_data::GeometryType::Point,
        vec![Field::new("code", FieldType::Double), Field::new("people", FieldType::Double)],
    );
    for code in [Value::Int(3), Value::Float(3.0), Value::Float(2.5), Value::Text("3".into()), Value::Float(2.5), Value::Bool(true)] {
        ds.push(None, vec![code, Value::Float(1.0)]);
    }
    let d = chart(serde_json::json!({"field": "people", "group": "code", "statistic": "count", "order": "layer"})).chart_data(&ds).unwrap();
    assert_eq!(bars(&d), [(3.0, "3"), (2.0, "2.5"), (1.0, "True")]);
}

/// A mean past what a sum can hold is still drawn: kept as the numbers come, not summed.
#[test]
fn a_charts_mean_stays_in_range_where_its_sum_doesnt() {
    let mut huge = places();
    let i = huge.field_index("people").unwrap();
    huge.features.edit_rows(|rows| {
        for f in rows.iter_mut() {
            f.attrs[i] = rustgis_data::Value::Float(f64::MAX);
        }
    });
    let mean = chart(serde_json::json!({"field": "people", "group": "region", "statistic": "mean"})).chart_data(&huge).unwrap();
    assert_eq!((mean.bars.len(), mean.out_of_range), (5, 0));
    assert!(mean.bars.iter().all(|(v, _)| *v == f64::MAX), "{:?}", mean.bars);
    // So is an Other bar's, gathered from such groups.
    let other = chart(serde_json::json!({"field": "people", "group": "region", "statistic": "mean", "bars": 2, "other": true}))
        .chart_data(&huge)
        .unwrap();
    assert_eq!((bars(&other).last().copied(), other.out_of_range), (Some((f64::MAX, CHART_OTHER)), 0));
    // Gathered from groups of opposite signs, too: the largest number and twice its opposite.
    let mut mixed = places();
    mixed.features.truncate_rows(0);
    for (region, n) in [("A", f64::MAX), ("B", -f64::MAX), ("B", -f64::MAX)] {
        mixed.push(
            None,
            vec![rustgis_data::Value::Text("x".into()), rustgis_data::Value::Text(region.into()), rustgis_data::Value::Float(n)],
        );
    }
    let all =
        chart(serde_json::json!({"field": "people", "group": "region", "statistic": "mean", "order": "layer", "bars": 1, "other": true}))
            .chart_data(&mixed)
            .unwrap();
    let (v, name) = bars(&all)[0];
    assert!(name == CHART_OTHER && (v / (-f64::MAX / 3.0) - 1.0).abs() < 1e-9, "{:?}", bars(&all));
}

/// Under the balanced light (#1977) flat ground is drawn in the ramp's own colour, so a relief's
/// colour bar is that colour, whatever the sun's height; under the plain light, the ramp.
#[test]
fn a_balanced_reliefs_colour_bar_is_its_flat_ground() {
    use crate::Ramp;
    use crate::raster::{Colorizer, RasterLayer, hillshade};
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
    let r = Raster::new("dem", 10, 10, vec![(0..100).map(|v| v as f32).collect()], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32")
        .unwrap();
    for (altitude, balanced) in [(45.0, true), (20.0, true), (45.0, false)] {
        let mut rl = RasterLayer::from_path(r.clone(), "dem.tif");
        rl.style.renderer = RasterRenderer::ShadedRelief {
            band: 0,
            ramp: Some(Ramp::Terrain),
            azimuth: 315.0,
            altitude,
            z_factor: 1.0,
            shadow: 0.0,
            sky: 0.0,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        };
        let Some(ColorScale::Ramp { lo, hi, colors }) = color_scale(&rl) else { panic!("a ramp") };
        let colorizer = Colorizer::new(&rl.style, &r, None);
        let flat = if balanced { hillshade(&[0.0; 9], 1.0, 1.0, 315.0, altitude, 1.0) } else { 255 };
        for (i, c) in colors.iter().enumerate() {
            let v = lo + (hi - lo) * i as f64 / (colors.len() - 1) as f64;
            assert_eq!(Some(c.0), colorizer.color(&[v as f32], Some(flat)), "{altitude}° balanced {balanced}: sample {i}");
        }
    }
}

#[test]
fn elements_are_arranged_in_the_drawing_order() {
    let mut l = Layout::new("L", 100.0, 100.0);
    let rect = || ElementKind::Rectangle { fill: Rgba::rgb(0, 0, 0), outline: Rgba::rgb(0, 0, 0), width: 0.0, radius: 0.0, dash: None };
    let ids: Vec<u32> = (0..4).map(|i| l.add(format!("E{i}"), (10.0, 10.0, 50.0, 50.0), rect())).collect();
    let order = |l: &Layout| l.elements.iter().map(|e| e.id).collect::<Vec<_>>();
    // All four overlap: the one drawn last is the one a click picks.
    assert_eq!(l.hit(20.0, 20.0), Some(ids[3]));
    assert_eq!(l.arrange(ids[0], Arrange::Front), Some(3));
    assert_eq!(order(&l), [ids[1], ids[2], ids[3], ids[0]]);
    assert_eq!(l.hit(20.0, 20.0), Some(ids[0]), "brought to the front, it's on top");
    assert_eq!(l.arrange(ids[0], Arrange::Backward), Some(2));
    assert_eq!(l.arrange(ids[0], Arrange::Back), Some(0));
    assert_eq!(l.arrange(ids[0], Arrange::Forward), Some(1));
    assert_eq!(order(&l), [ids[1], ids[0], ids[2], ids[3]]);
    // At an end, a step that way stays put.
    assert_eq!(l.arrange(ids[3], Arrange::Forward), Some(3));
    assert_eq!(l.arrange(ids[1], Arrange::Backward), Some(0));
    assert_eq!(l.arrange(999, Arrange::Front), None);
    assert_eq!(l.draw_order(ids[0]), Some((1, 4)));
    assert_eq!(Arrange::from_name(" Back "), Some(Arrange::Back));
}

#[test]
fn lines_turn_to_any_angle_and_keep_their_length() {
    // Within half a degree: lines within a quarter millimetre of level or upright are made so.
    let near = |a: f64, b: f64| ((a - b + 540.0).rem_euclid(360.0) - 180.0).abs() < 0.5;
    for head in LineHead::ALL {
        for angle in (-180..=180).step_by(5).map(f64::from).chain([0.1, 89.9, 179.95]) {
            let (r, dir, h) = line_at_angle((100.0, 80.0), 40.0, angle, head);
            // Centred where asked; Both and None stay; one head moves to keep pointing.
            assert!(((r.0 + r.2 / 2.0) - 100.0).abs() < 1e-9 && ((r.1 + r.3 / 2.0) - 80.0).abs() < 1e-9);
            assert_eq!(h == LineHead::None || h == LineHead::Both, head == LineHead::None || head == LineHead::Both);
            assert!((line_length(r, dir) - 40.0).abs() < 0.3, "{angle}°: {}", line_length(r, dir));
            // Read back as it was set: plain lines and two-headed ones have no way to point, so
            // either way along them will do.
            let back = line_angle(r, dir, h);
            let pointed = matches!(head, LineHead::End | LineHead::Start);
            assert!(near(back, angle) || (!pointed && near(back, angle + 180.0)), "{head:?} {angle}° came back {back}°");
        }
    }
    // Level and upright lines keep a box to pick them up by.
    assert_eq!(line_at_angle((50.0, 50.0), 30.0, 0.0, LineHead::End).0, (35.0, 47.0, 30.0, LINE_BOX_MM));
    assert_eq!(line_at_angle((50.0, 50.0), 30.0, 90.0, LineHead::End).1, LineDir::Vertical);
    // Pointing left or down puts the single head on the start.
    assert_eq!(line_at_angle((0.0, 0.0), 10.0, 180.0, LineHead::End).2, LineHead::Start);
    assert_eq!(line_at_angle((0.0, 0.0), 10.0, -90.0, LineHead::Start).2, LineHead::End);
    // Junk in: a usable line out.
    let (r, ..) = line_at_angle((0.0, 0.0), f64::NAN, f64::INFINITY, LineHead::End);
    assert!(r.2.is_finite() && r.3.is_finite() && r.2 > 0.0);
}

#[test]
fn elements_add_hit_and_remove_with_surrounds() {
    let mut l = Layout::new("Layout", 297.0, 210.0);
    let f = l.add(
        "Map Frame",
        (10.0, 10.0, 200.0, 150.0),
        ElementKind::MapFrame {
            map: "Map".into(),
            center: Coord::new(0.0, 0.0),
            scale: 1e8,
            shape: FrameShape::Rectangle,
            grid: None,
            grids: Vec::new(),
            sections: Vec::new(),
            extent_of: None,
            extent_color: INDICATOR_COLOR,
            extent_width: INDICATOR_WIDTH,
            extent_fill: None,
            more_extents: Vec::new(),
            extent_numbers: false,
            hide_graticule: false,
            theme: None,
            border_color: FRAME_BORDER_COLOR,
            border_width: FRAME_BORDER_WIDTH,
            bearing: 0.0,
            pitch: 0.0,
        },
    );
    let n = l.add("North Arrow", (215.0, 10.0, 15.0, 20.0), ElementKind::north_arrow(f));
    let t = l.add("Title", (20.0, 165.0, 100.0, 12.0), ElementKind::text("World", 18.0, Rgba::rgb(0, 0, 0), true));
    assert_eq!(l.hit(50.0, 50.0), Some(f));
    assert_eq!(l.hit(220.0, 15.0), Some(n));
    assert_eq!(l.hit(290.0, 200.0), None);
    assert!(l.remove(f));
    assert!(l.element(n).is_none(), "the frame's north arrow goes with it");
    assert!(l.element(t).is_some());
}

/// A table's text size from a file is kept in range, counted, and the default isn't written
/// (#3409).
#[test]
fn a_tables_text_size_is_kept_in_range() {
    let page = |size: &str| {
        format!(
            r#"{{"name":"L","width":100,"height":80,"elements":[{{"id":2,"name":"Frame","x":0,"y":0,"w":50,"h":40,"kind":{{"MapFrame":{{"map":"M","center":{{"x":0,"y":0}},"scale":1000000}}}}}},{{"id":1,"name":"Table","x":0,"y":0,"w":50,"h":40,"kind":{{"Table":{{"frame":2,"layer":"a"{size}}}}}}}]}}"#
        )
    };
    let mut plain: Layout = serde_json::from_str(&page("")).unwrap();
    assert_eq!(plain.clamp().elements_adjusted, 0);
    assert_eq!(plain.elements.len(), 2);
    assert!(!serde_json::to_string(&plain).unwrap().contains("text_size"));
    for (given, kept) in [("1e9", 100.0), ("1", 4.0)] {
        let mut l: Layout = serde_json::from_str(&page(&format!(r#","text_size":{given}"#))).unwrap();
        assert_eq!(l.clamp().elements_adjusted, 1, "{given}");
        let ElementKind::Table { text_size, .. } = &l.elements[1].kind else { panic!("a table") };
        assert_eq!(*text_size, kept);
    }
}

/// A legend's text size (#2581): 9 points unless set, and left out then, so a layout saved
/// before keeps its bytes; one past its range is brought into it, and counted.
#[test]
fn a_legends_text_size_defaults_and_is_kept_in_range() {
    let page = |legend: &str| {
        format!(
            r#"{{"name":"x","width":297,"height":210,"elements":[
                {{"id":1,"name":"f","x":0,"y":0,"w":100,"h":100,"kind":{{"MapFrame":{{"map":"M","center":{{"x":0,"y":0}},"scale":1e6}}}}}},
                {{"id":2,"name":"l","x":0,"y":0,"w":50,"h":50,"kind":{{"Legend":{legend}}}}}]}}"#
        )
    };
    let size = |l: &Layout| match &l.elements[1].kind {
        ElementKind::Legend { text_size, .. } => *text_size,
        _ => panic!("legend expected"),
    };
    let old: Layout = serde_json::from_str(&page(r#"{"frame":1,"title":"L"}"#)).unwrap();
    assert_eq!(size(&old), LEGEND_TEXT_PT);
    assert!(!old.elements[1].kind.has_custom_text_size());
    assert!(!serde_json::to_string(&old).unwrap().contains("text_size"), "the default isn't written");
    let mut big: Layout = serde_json::from_str(&page(r#"{"frame":1,"title":"L","text_size":1e9}"#)).unwrap();
    assert_eq!(big.clamp().elements_adjusted, 1);
    assert_eq!(size(&big), *LAYOUT_TEXT_SIZE.end());
    assert!(big.elements[1].kind.has_custom_text_size());
    let saved = serde_json::to_string(&big).unwrap();
    assert!(saved.contains(r#""text_size":100.0"#), "{saved}");
    assert_eq!(serde_json::from_str::<Layout>(&saved).unwrap(), big);
}

/// A legend of `columns` columns, as a file would hold it, otherwise plain.
fn legend_with_columns(columns: usize) -> ElementKind {
    serde_json::from_value(serde_json::json!({"Legend": {"frame": 1, "title": "L", "columns": columns}})).unwrap()
}

/// A legend's fit and layer names: left out at their defaults, so a legend saved before saves
/// byte for byte; written and read back when set; and a hand-edited value of the wrong kind or
/// not a name loads as the default, counted. Four to six columns are kept now.
#[test]
fn legend_fit_and_layer_names_save_only_when_set_and_load_into_range() {
    use serde_json::json;
    for plain in [
        r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false}}"#,
        r#"{"Legend":{"frame":1,"title":"","all_classes":true,"hide_other":true,"show_no_data":true,"exclude":["a"],"columns":3,"labels":{"a":"A"},"color":[1,2,3,255],"text_size":12.0}}"#,
    ] {
        let k: ElementKind = serde_json::from_str(plain).unwrap();
        assert_eq!(serde_json::to_string(&k).unwrap(), plain);
        assert!(!k.legend_uses_fit());
    }
    let plain: ElementKind = serde_json::from_str(r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false}}"#).unwrap();
    let plain_json = serde_json::to_string(&plain).unwrap();
    let mut set = plain.clone();
    if let ElementKind::Legend { fit, show_layer_names, .. } = &mut set {
        (*fit, *show_layer_names) = (LegendFit::AdjustColumnsAndSize, LayerNames::Hidden);
    }
    let s = serde_json::to_string(&set).unwrap();
    assert!(s.ends_with(r#""hide_other":false,"fit":"adjustColumnsAndSize","show_layer_names":false}}"#), "{s}");
    assert_eq!(serde_json::from_str::<ElementKind>(&s).unwrap(), set);
    assert!(set.legend_uses_fit());
    for (name, f) in [(" ADJUSTSIZE ", LegendFit::AdjustSize), ("adjustColumns", LegendFit::AdjustColumns), ("Manual", LegendFit::Manual)] {
        assert_eq!(LegendFit::from_name(name), Some(f), "{name}");
    }
    assert_eq!((LegendFit::from_name("adjustFrame"), LegendFit::from_name("adjustWidth")), (None, None));
    assert_eq!(LegendFit::ALL.len(), 4);
    for f in LegendFit::ALL {
        assert_eq!(LegendFit::from_name(f.code()), Some(f), "{f:?}");
    }
    assert_eq!(LegendFit::ALL.map(LegendFit::label), ["Manual", "Shrink the text", "Add columns", "Add columns, then shrink the text"]);
    assert_eq!((LegendFit::Invalid.kept(), LayerNames::Invalid.kept()), (LegendFit::Manual, LayerNames::Shown));
    assert!(LayerNames::Invalid.shown() && LayerNames::from_shown(true).shown() && !LayerNames::from_shown(false).shown());
    // An unclamped marker writes as the default, and needs nothing: byte for byte the plain one.
    for (f, n) in
        [(LegendFit::Invalid, LayerNames::Invalid), (LegendFit::Invalid, LayerNames::Shown), (LegendFit::Manual, LayerNames::Invalid)]
    {
        let mut odd = plain.clone();
        if let ElementKind::Legend { fit, show_layer_names, .. } = &mut odd {
            (*fit, *show_layer_names) = (f, n);
        }
        assert_eq!(serde_json::to_string(&odd).unwrap(), plain_json, "{f:?} {n:?}");
        assert!(!odd.legend_uses_fit(), "{f:?} {n:?}");
    }
    // A hand-edited layout.
    let extras = [
        json!({"fit": "adjustFrame"}),                                // 2: manual, said
        json!({"fit": 7}),                                            // 3: manual, said
        json!({"fit": ["adjustSize"]}),                               // 4: manual, said
        json!({"show_layer_names": "no"}),                            // 5: shown, said
        json!({"show_layer_names": 0}),                               // 6: shown, said
        json!({"columns": 5}),                                        // 7: kept, not said
        json!({"columns": 9}),                                        // 8: 6, said
        json!({"fit": " adjustcolumns ", "show_layer_names": false}), // 9: kept, not said
        json!({"fit": null, "show_layer_names": null}),               // 10: defaults, not said
    ];
    let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
        "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
    let elements: Vec<_> = std::iter::once(frame)
        .chain(extras.iter().enumerate().map(|(i, extra)| {
            let mut legend = json!({"frame": 1, "title": "L", "all_classes": false, "hide_other": false});
            legend.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!({"id": i + 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50, "kind": {"Legend": legend}})
        }))
        .collect();
    let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": elements})).unwrap();
    let repairs = l.clamp();
    let got = |id| match &l.element(id).unwrap().kind {
        ElementKind::Legend { fit, show_layer_names, columns, .. } => (*fit, *show_layer_names, *columns),
        k => panic!("{k:?}"),
    };
    use {LayerNames as N, LegendFit as F};
    let want = [
        (2, (F::Manual, N::Shown, 1)),
        (3, (F::Manual, N::Shown, 1)),
        (4, (F::Manual, N::Shown, 1)),
        (5, (F::Manual, N::Shown, 1)),
        (6, (F::Manual, N::Shown, 1)),
        (7, (F::Manual, N::Shown, 5)),
        (8, (F::Manual, N::Shown, 6)),
        (9, (F::AdjustColumns, N::Hidden, 1)),
        (10, (F::Manual, N::Shown, 1)),
    ];
    for (id, b) in want {
        assert_eq!(got(id), b, "{id}");
    }
    assert_eq!((repairs.elements_adjusted, repairs.elements_cut), (6, 0));
    let saved = serde_json::to_string(&l).unwrap();
    assert!(
        !saved.contains("adjustFrame") && saved.matches("\"fit\"").count() == 1 && saved.matches("show_layer_names").count() == 1,
        "{saved}"
    );
    // Columns past the three a reader without the capability lays need it.
    assert!(legend_with_columns(4).legend_uses_fit() && !legend_with_columns(3).legend_uses_fit());
    assert!(legend_with_columns(MAX_LEGEND_COLUMNS).legend_uses_fit() && !legend_with_columns(0).legend_uses_fit());
}

#[test]
fn scale_bar_and_grid_label_sizes_default_and_are_kept_in_range() {
    let page = |grid: &str, bar: &str| {
        format!(
            r#"{{"name":"x","width":297,"height":210,"elements":[
                {{"id":1,"name":"f","x":0,"y":0,"w":100,"h":100,"kind":{{"MapFrame":{{"map":"M","center":{{"x":0,"y":0}},"scale":1e6,"grid":{grid}}}}}}},
                {{"id":2,"name":"s","x":0,"y":0,"w":50,"h":10,"kind":{{"ScaleBar":{bar}}}}}]}}"#
        )
    };
    let sizes = |l: &Layout| match (&l.elements[0].kind, &l.elements[1].kind) {
        (ElementKind::MapFrame { grid: Some(g), .. }, ElementKind::ScaleBar { text_size, .. }) => (g.label_size, *text_size),
        _ => panic!("a frame with a grid and a scale bar expected"),
    };
    let old: Layout = serde_json::from_str(&page(r#"{"step":10,"color":[0,0,0,255]}"#, r#"{"frame":1}"#)).unwrap();
    assert_eq!(sizes(&old), (GRID_LABEL_PT, SCALE_BAR_TEXT_PT));
    assert!(old.elements.iter().all(|e| !e.kind.has_custom_text_size()));
    let text = serde_json::to_string(&old).unwrap();
    assert!(!text.contains("text_size") && !text.contains("label_size"), "the defaults aren't written: {text}");
    assert_eq!(ElementKind::scale_bar(1), old.elements[1].kind, "a new bar is the default one");
    // Out of range, or not a number a reader can draw at, each is brought in and counted.
    for (bad, (grid, bar)) in [("1e9", (100.0, 100.0)), ("-3", (4.0, 4.0)), ("0.5", (4.0, 4.0))] {
        let mut l: Layout = serde_json::from_str(&page(
            &format!(r#"{{"step":10,"color":[0,0,0,255],"label_size":{bad}}}"#),
            &format!(r#"{{"frame":1,"text_size":{bad}}}"#),
        ))
        .unwrap();
        assert_eq!(l.clamp().elements_adjusted, 2, "{bad}");
        assert_eq!(sizes(&l), (grid, bar), "{bad}");
        assert!(l.elements.iter().all(|e| e.kind.has_custom_text_size()), "{bad}");
        assert!(l.clamp().is_empty(), "{bad}: a repaired layout needs nothing more");
    }
    let mut sized: Layout =
        serde_json::from_str(&page(r#"{"step":10,"color":[0,0,0,255],"label_size":14}"#, r#"{"frame":1,"text_size":16}"#)).unwrap();
    assert!(sized.clamp().is_empty(), "sizes in range are left as they are");
    assert_eq!(sizes(&sized), (14.0, 16.0));
    let saved = serde_json::to_string(&sized).unwrap();
    assert!(saved.contains(r#""label_size":14.0"#) && saved.contains(r#""text_size":16.0"#), "{saved}");
    assert_eq!(serde_json::from_str::<Layout>(&saved).unwrap(), sized);
    // A non-finite size, as a program may hand it, falls back to the default.
    assert_eq!(layout_text_in_range(f64::NAN, SCALE_BAR_TEXT_PT), SCALE_BAR_TEXT_PT);
    assert_eq!(layout_text_in_range(f64::INFINITY, GRID_LABEL_PT), GRID_LABEL_PT);
}

/// A picture's image past what the commands accept is dropped and counted, and a corner radius that
/// is no size goes to square; what the commands give is kept (#2008).
#[test]
fn a_picture_too_large_and_a_radius_out_of_range_are_repaired() {
    let most = crate::presentation::MAX_IMAGE;
    for (length, dropped) in [(most, 0), (most + 1, 1)] {
        let mut l = Layout::new("x", 100.0, 80.0);
        l.add("p", (0.0, 0.0, 10.0, 10.0), ElementKind::picture("A".repeat(length), None));
        let repairs = l.clamp();
        assert_eq!(repairs, LayoutRepairs { pictures_dropped: dropped, ..LayoutRepairs::default() });
        let ElementKind::Picture { image, .. } = &l.elements[0].kind else { panic!("a picture") };
        assert_eq!(image.len(), if dropped > 0 { 0 } else { most });
    }
    for (radius, kept) in [(-5.0, 0.0), (f64::NAN, 0.0), (1e300, 50.0), (50.0, 50.0), (2.0, 2.0)] {
        let mut l = Layout::new("x", 100.0, 80.0);
        l.add(
            "r",
            (0.0, 0.0, 10.0, 10.0),
            ElementKind::Rectangle { fill: Rgba::rgb(9, 9, 9), outline: Rgba::rgb(9, 9, 9), width: 1.0, radius, dash: Default::default() },
        );
        let adjusted = l.clamp().elements_adjusted;
        let ElementKind::Rectangle { radius: now, .. } = &l.elements[0].kind else { panic!("a rectangle") };
        assert_eq!((*now, adjusted), (kept, usize::from(radius != kept)));
    }
}

#[test]
fn hostile_layouts_are_repaired() {
    let text = r#"{"name":"x","width":1e300,"height":-5,"elements":[
            {"id":3,"name":"a","x":0,"y":0,"w":1e9,"h":10,"kind":{"MapFrame":{"map":"M","center":{"x":1e300,"y":200},"scale":-1,"shape":{"Polygon":[[0,0],[1,1]]},"extent_of":3,"extent_width":1e9,"border_width":1e9}}},
            {"id":3,"name":"b","x":0,"y":0,"w":10,"h":10,"kind":{"Text":{"text":"t","size":1e9,"color":[0,0,0,255],"letter_spacing":-1e9}}},
            {"id":9,"name":"c","x":0,"y":0,"w":10,"h":10,"kind":{"Legend":{"frame":42,"title":"L"}}}],
            "series":{"frame":77,"layer":"x"}}"#;
    let mut l: Layout = serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}"));
    let repairs = l.clamp();
    assert_eq!(
        repairs,
        LayoutRepairs {
            elements_adjusted: 2,
            elements_cut: 0,
            elements_removed: 1,
            elements_over_limit: 0,
            page_adjusted: 1,
            series_removed: 1,
            mgrs_off: 0,
            label_positions_unread: 0,
            styles_unread: 0,
            halos_unread: 0,
            turns_dropped: 0,
            fonts_unread: 0,
            pictures_dropped: 0
        },
        "what changed is counted"
    );
    assert!(l.clamp().is_empty(), "a repaired layout needs nothing more");
    if let ElementKind::MapFrame { bearing, .. } = &mut l.elements[0].kind {
        *bearing = 270.0;
    }
    assert!(l.clamp().is_empty(), "a bearing of 270 is -90 by another name, not a repair");
    if let ElementKind::MapFrame { pitch, .. } = &mut l.elements[0].kind {
        *pitch = 1e-7;
    }
    assert!(l.clamp().is_empty(), "a pitch too small to tilt is flat, not a repair");
    let ids: Vec<u32> = l.elements.iter().map(|e| e.id).collect();
    assert_eq!(ids.len(), 2, "the legend of a missing frame goes");
    assert_ne!(ids[0], ids[1], "duplicate ids are renumbered");
    assert!(l.width <= 5000.0 && l.height >= 20.0 && l.series.is_none());
    match &l.elements[0].kind {
        ElementKind::MapFrame { scale, shape, extent_of, center, extent_width, border_width, .. } => {
            assert!(*scale == MIN_FRAME_SCALE && *shape == FrameShape::Rectangle && extent_of.is_none() && center.is_finite());
            assert_eq!(*extent_width, MAX_INDICATOR_WIDTH);
            assert_eq!(*border_width, MAX_FRAME_BORDER_WIDTH, "a border past the widest is brought into range");
        }
        _ => panic!("frame expected"),
    }
    // A buffer round a frame's polygons (#3457) is kept in range, and one past the widest is
    // brought into it.
    let buffered = |l: &mut Layout, buffer: f64| {
        if let ElementKind::MapFrame { shape, .. } = &mut l.elements[0].kind {
            *shape = FrameShape::Layer { layer: "A".into(), filter: None, buffer, selected_only: false };
        }
    };
    buffered(&mut l, -2.0);
    assert!(l.clamp().is_empty(), "a buffer in range is no repair");
    buffered(&mut l, -500.0);
    assert_eq!(l.clamp().elements_adjusted, 1);
    assert!(
        matches!(&l.elements[0].kind, ElementKind::MapFrame { shape: FrameShape::Layer { buffer, .. }, .. } if *buffer == -MAX_FRAME_SHAPE_BUFFER)
    );
    assert!(
        matches!(&l.elements[1].kind, ElementKind::Text { size, letter_spacing, .. } if *size <= 400.0 && *letter_spacing == MIN_LETTER_SPACING)
    );
    let id = l.add("n", (0.0, 0.0, 1.0, 1.0), ElementKind::north_arrow(ids[0]));
    assert!(!ids.contains(&id));
    // An id at u32::MAX is renumbered, and adding after it doesn't overflow.
    let mut big: Layout = serde_json::from_str(r#"{"name":"b","width":100,"height":100,"elements":[{"id":4294967295,"name":"t","x":0,"y":0,"w":5,"h":5,"kind":{"Text":{"text":"t","size":10,"color":[0,0,0,255]}}}]}"#).unwrap_or_else(|e| panic!("{e}"));
    big.clamp();
    assert!(big.elements[0].id <= MAX_ID);
    let a = big.add(
        "a",
        (0.0, 0.0, 1.0, 1.0),
        ElementKind::Rectangle { fill: Rgba::rgb(0, 0, 0), outline: Rgba::rgb(0, 0, 0), width: 1.0, radius: 0.0, dash: None },
    );
    assert!(a != big.elements[0].id && a <= MAX_ID + 1);
}

#[test]
fn hairline_rectangles_keep_their_height() {
    let mut l = Layout::new("Layout", 210.0, 297.0);
    let rule = ElementKind::Rectangle { fill: Rgba::rgb(0, 0, 0), outline: Rgba::rgb(0, 0, 0), width: 0.0, radius: 0.0, dash: None };
    let id = l.add("Rule", (14.0, 33.0, 182.0, 0.15), rule.clone());
    assert_eq!(l.element(id).map(|e| e.h), Some(0.15));
    // A zero height becomes the thinnest element, not a 1 mm box.
    let zero = l.add("Zero", (14.0, 40.0, 182.0, 0.0), rule);
    assert_eq!(l.element(zero).map(|e| e.h), Some(MIN_ELEMENT_MM));
    // So does a loaded one.
    let text = r#"{"name":"x","width":210,"height":297,"elements":[
            {"id":1,"name":"a","x":14,"y":33,"w":182,"h":0.15,"kind":{"Rectangle":{"fill":[0,0,0,255],"outline":[0,0,0,0],"width":0}}},
            {"id":2,"name":"b","x":14,"y":40,"w":182,"h":0,"kind":{"Rectangle":{"fill":[0,0,0,0],"outline":[0,0,0,255],"width":0.4}}}]}"#;
    let mut l: Layout = serde_json::from_str(text).unwrap();
    l.clamp();
    assert_eq!(l.element(1).map(|e| e.h), Some(0.15));
    assert_eq!(l.element(2).map(|e| e.h), Some(MIN_ELEMENT_MM));
}

#[test]
fn frame_camera_keeps_paper_scale() {
    let map = Map::new("Map");
    let cam = frame_camera(&map, Coord::new(0.0, 0.0), 1_000_000.0, 0.0, 0.0);
    // At the equator one logical point of paper (0.2646 mm) covers 264.6 m at 1:1,000,000.
    assert!((cam.res - 264.583).abs() < 0.5, "{}", cam.res);
    let (c, s) = fit_scale(&map, &rustgis_geom::Extent::new(-10.0, -10.0, 10.0, 10.0), 200.0, 200.0).unwrap_or_default();
    assert!(c.x.abs() < 1e-6 && s > 1e7 && s < 2e7, "{c:?} {s}");
    // A finds drawing at 2:1 on the equator, where a frame's camera is closest (#902).
    let cam = frame_camera(&map, Coord::new(0.0, 0.0), MIN_FRAME_SCALE, 0.0, 0.0);
    assert!((cam.res / (MIN_FRAME_SCALE * PAPER_M_PER_PT) - 1.0).abs() < 1e-9, "{}", cam.res);
    // A 2 cm find fitted into a 100 mm frame would print at about 4.5:1: held at 2:1.
    let find = rustgis_geom::Extent::new(0.0, 0.0, 0.02 / 111_320.0, 0.02 / 111_320.0);
    assert_eq!(fit_scale(&map, &find, 100.0, 100.0).map(|(_, s)| s), Some(MIN_FRAME_SCALE));
}

/// A frame's camera keeps its scale past the map view's coarsest zoom (#3362), up to the coarsest
/// a frame takes; the view itself stops there.
#[test]
fn frame_camera_keeps_a_scale_past_the_views_coarsest_zoom() {
    use crate::camera::MAX_RES;
    let map = Map::new("Map");
    for (lat, scale) in [(0.0, 1e9), (0.0, MAX_FRAME_SCALE), (60.0, 3.5e8)] {
        let cam = frame_camera(&map, Coord::new(0.0, lat), scale, 0.0, 0.0);
        let ground = map.ground_res_at(&cam) / PAPER_M_PER_PT;
        assert!(cam.res > MAX_RES, "{lat}° at 1:{scale}: {}", cam.res);
        assert!((ground / scale - 1.0).abs() < 1e-9, "{lat}° at 1:{scale}: drawn at 1:{ground}");
    }
    for bad in [f64::NAN, f64::INFINITY] {
        let res = frame_camera(&map, Coord::new(0.0, 0.0), bad, 0.0, 0.0).res;
        assert!(res.is_finite() && res <= MAX_RES, "{bad}: {res}");
    }
    let mut view = map.camera;
    view.res = 1e9;
    view.clamp();
    assert_eq!(view.res, MAX_RES);
}

#[test]
fn automatic_scale_bars_count_in_what_the_plan_shows() {
    assert_eq!(ScaleUnits::Auto.resolve(5_000.0), (1000.0, "km"));
    assert_eq!(ScaleUnits::Auto.resolve(20.0), (1.0, "m"));
    assert_eq!(ScaleUnits::Auto.resolve(1.0), (1.0, "m"));
    assert_eq!(ScaleUnits::Auto.resolve(0.05), (0.01, "cm"));
    assert_eq!(ScaleUnits::Auto.resolve(0.005), (0.001, "mm"));
    assert_eq!(ScaleUnits::Meters.resolve(0.005), (1.0, "m"), "a chosen unit stays");
}

/// A frame centred on a pole keeps that centre, and is drawn centred there on a polar map;
/// Web Mercator, whose poles are at infinity, draws it at 85° as frames always were, and
/// [`frame_center_placed`] tells it can't place it (#2684).
#[test]
fn a_frame_centred_on_a_pole_is_drawn_there_on_a_polar_map() {
    let mut l = Layout::new("Polo", 150.0, 150.0);
    let frame: ElementKind =
        serde_json::from_value(serde_json::json!({"MapFrame":{"map":"Mapa", "center":{"x":0,"y":-90}, "scale":60000000.0}})).unwrap();
    let id = l.add("Mapa", (5.0, 5.0, 140.0, 140.0), frame);
    l.clamp();
    let center = |l: &Layout| match l.element(id).map(|e| &e.kind) {
        Some(ElementKind::MapFrame { center, .. }) => *center,
        _ => panic!("no frame"),
    };
    assert_eq!(center(&l).y, -90.0, "the pole kept");
    // On a south polar stereographic map, the pole is the frame's centre.
    let mut polar = Map::new("Mapa");
    polar.set_projection(crate::Projection::from_code("EPSG:3031").unwrap());
    let south = Coord::new(0.0, -90.0);
    assert!(frame_center_placed(&polar, south));
    let cam = frame_camera(&polar, south, 60_000_000.0, 0.0, 0.0);
    let pole = polar.to_map(south).unwrap();
    assert!((cam.center.x - pole.x).abs() < 1e-3 && (cam.center.y - pole.y).abs() < 1e-3, "{:?} {pole:?}", cam.center);
    // On Web Mercator it can't be: drawn at 85° S.
    let merc = Map::new("Mapa");
    assert!(!frame_center_placed(&merc, south) && frame_center_placed(&merc, Coord::new(0.0, -85.0)));
    // A longitude past ±180° (the sanitizer keeps up to ±540°) is placed: only the latitude counts.
    assert!(frame_center_placed(&merc, Coord::new(300.0, 40.0)) && frame_center_placed(&merc, Coord::new(-500.0, -60.0)));
    // And drawn there: the same meridian a turn of the globe nearer, not the view's edge at 270°.
    for (lon, lat) in [(300.0, 40.0), (-500.0, -60.0)] {
        let at = merc.to_lonlat(frame_camera(&merc, Coord::new(lon, lat), 60_000_000.0, 0.0, 0.0).center).unwrap();
        let turns = (at.x - lon).rem_euclid(360.0);
        assert!(!(1e-6..=360.0 - 1e-6).contains(&turns) && (at.y - lat).abs() < 1e-6, "({lon}, {lat}) drawn at {at:?}");
    }
    let cam = frame_camera(&merc, south, 60_000_000.0, 0.0, 0.0);
    let at = merc.to_lonlat(cam.center).unwrap();
    assert!((at.y + 85.0).abs() < 1e-6, "{at:?}");
}

#[test]
fn frame_camera_follows_the_frame_on_the_globe() {
    let mut map = Map::new("Map");
    map.projection = crate::Projection::Globe;
    let near = frame_camera(&map, Coord::new(10.0, 20.0), 60_000_000.0, 0.0, 0.0);
    let far = frame_camera(&map, Coord::new(10.0, 20.0), 300_000_000.0, 0.0, 0.0);
    assert!((far.res / near.res - 5.0).abs() < 1e-6, "{} {}", near.res, far.res);
    let c = map.to_lonlat(near.center).unwrap_or_default();
    assert!((c.x - 10.0).abs() < 1e-6 && (c.y - 20.0).abs() < 1e-6, "{c:?}");
    // The globe's ground scale at the centre is the frame's paper scale.
    let ground = near.res * 20f64.to_radians().cos();
    assert!((ground - 60_000_000.0 * PAPER_M_PER_PT).abs() < 1e-3, "{ground}");
}

#[test]
fn repeated_ids_keep_references_on_the_first_element() {
    let text = r#"{"name":"x","width":200,"height":100,"elements":[
            {"id":1,"name":"frame","x":0,"y":0,"w":100,"h":80,"kind":{"MapFrame":{"map":"M","center":{"x":0,"y":0},"scale":1e7}}},
            {"id":1,"name":"box","x":0,"y":0,"w":10,"h":10,"kind":{"Rectangle":{"fill":[0,0,0,255],"outline":[0,0,0,255],"width":1}}},
            {"id":2,"name":"arrow","x":110,"y":0,"w":10,"h":10,"kind":{"NorthArrow":{"frame":1}}}]}"#;
    let mut l: Layout = serde_json::from_str(text).unwrap();
    l.clamp();
    assert_eq!(l.element(1).map(|e| e.name.as_str()), Some("frame"));
    let ids: std::collections::HashSet<u32> = l.elements.iter().map(|e| e.id).collect();
    assert_eq!(ids.len(), 3, "the box got a fresh id");
    assert!(matches!(l.element(2).map(|e| &e.kind), Some(ElementKind::NorthArrow { frame: 1, .. })));
}

#[test]
fn loaded_guides_are_limited() {
    let mut l = Layout::new("Layout", 297.0, 210.0);
    l.guides.x = (0..200).map(f64::from).collect();
    l.guides.y = vec![f64::NAN, 1e9, -20.0, f64::INFINITY, 50.0];
    l.clamp();
    assert_eq!(l.guides.x.len(), MAX_GUIDES);
    assert_eq!(l.guides.y, vec![-20.0, 50.0]);
}

/// A measured grid's labels: whole values, or the kilometres' last two digits; a graticule
/// saved before measured grids is written as it was; the UTM zone at a point.
#[test]
fn measured_grids_label_eastings_and_northings() {
    let g = Grid { kind: GridKind::Measured, ..Grid::default() };
    assert_eq!(g.measured_label(543_000.0, 1000.0), "543000");
    assert_eq!(g.measured_label(5_262_000.0, 1000.0), "5262000");
    assert_eq!(g.measured_label(2_500.5, 0.5), "2500.5");
    assert_eq!(g.measured_label(-1_000.0, 1000.0), "-1000");
    // Off the step by rounding error from the stepped loop: back on it.
    assert_eq!(g.measured_label(543_000.000_000_1, 1000.0), "543000");
    assert_eq!(g.measured_label(-0.000_000_1, 1000.0), "0");
    let short = Grid { short: true, ..g.clone() };
    assert_eq!(short.measured_label(543_000.0, 1000.0), "43");
    assert_eq!(short.measured_label(5_262_000.0, 1000.0), "62");
    assert_eq!(short.measured_label(5_200_000.0, 1000.0), "0");
    assert_eq!(short.measured_label(543_500.0, 500.0), "43.5");
    assert_eq!(short.measured_label(-1_000.0, 1000.0), "99");
    // The UTM zone (WGS 84) at a point, north and south of the Equator.
    assert_eq!(utm_epsg(8.73, 47.5), 32632);
    assert_eq!(utm_epsg(-180.0, 10.0), 32601);
    assert_eq!(utm_epsg(179.9, -10.0), 32760);
    assert_eq!(utm_epsg(180.0, -10.0), 32701, "the antimeridian is -180°, zone 1's west edge");
    assert_eq!(utm_epsg(151.2, -33.9), 32756);
    assert_eq!(utm_epsg(f64::NAN, 0.0), 32631);
    assert_eq!(utm_epsg(190.0, 10.0), 32602, "a world copy east of the antimeridian");
    assert_eq!(short.measured_label(500_000.0, 100_000.0), "500000", "too wide a step for short labels");
    // A graticule saved as it always was; a measured grid keeps its type, system and labels.
    let saved = serde_json::to_value(Grid::default()).unwrap();
    for k in ["kind", "crs", "short"] {
        assert!(saved.get(k).is_none(), "{k} written for a graticule");
    }
    let m = Grid { kind: GridKind::Measured, crs: Some("EPSG:25832".into()), short: true, step: 1000.0, ..Grid::default() };
    let v = serde_json::to_value(&m).unwrap();
    assert_eq!((v["kind"].as_str(), v["crs"].as_str(), v["short"].as_bool()), (Some("measured"), Some("EPSG:25832"), Some(true)));
    assert_eq!(serde_json::from_value::<Grid>(v).unwrap(), m);
    assert_eq!(GridKind::from_name(" Measured "), Some(GridKind::Measured));
    assert_eq!(GridKind::from_name("utm"), None);
}

/// MGRS labels: the kilometres' last two digits on the lines, saved only when on; a WGS 84 UTM
/// zone is read from its EPSG code alone; a file with them on a graticule or naming another
/// system has them left off, counted on their own.
#[test]
fn mgrs_labels_need_a_wgs84_utm_zone() {
    let g = Grid { kind: GridKind::Measured, mgrs: true, ..Grid::default() };
    assert_eq!(g.measured_label(543_000.0, 1000.0), "43");
    assert_eq!(g.measured_label(5_262_500.0, 500.0), "62.5");
    assert_eq!(g.measured_label(500_000.0, 1000.0), "00", "two digits, as MGRS prints them");
    assert_eq!(g.measured_label(505_500.0, 500.0), "05.5");
    assert_eq!(Grid { mgrs: false, short: true, ..g.clone() }.measured_label(505_000.0, 1000.0), "5");
    assert_eq!(g.measured_label(500_000.0, 100_000.0), "500000");
    assert!(serde_json::to_value(Grid::default()).unwrap().get("mgrs").is_none());
    let v = serde_json::to_value(&g).unwrap();
    assert_eq!(v["mgrs"].as_bool(), Some(true));
    assert_eq!(serde_json::from_value::<Grid>(v).unwrap(), g);
    for (crs, zone) in [
        ("EPSG:32632", Some((32, true))),
        (" epsg:32760 ", Some((60, false))),
        ("32601", Some((1, true))),
        ("EPSG: 32733", Some((33, false))),
        ("epsg 32632", Some((32, true))),
        (" EPSG 32733 ", Some((33, false))),
        ("EPSG:32600", None),
        ("EPSG:32661", None),
        ("EPSG:32761", None),
        ("EPSG:25832", None),
        ("EPSG:2056", None),
        ("EPSG:326320", None),
        ("+proj=utm +zone=32 +datum=WGS84", None),
        ("", None),
    ] {
        assert_eq!(utm_zone_of(crs), zone, "{crs}");
    }
    let frame = |crs: Option<&str>, kind: GridKind| {
        let mut l = Layout::new("Layout", 297.0, 210.0);
        l.add(
            "Map Frame",
            (10.0, 10.0, 200.0, 150.0),
            ElementKind::MapFrame {
                map: "Map".into(),
                center: Coord::new(8.7, 47.5),
                scale: 25_000.0,
                shape: FrameShape::Rectangle,
                grid: Some(Grid { crs: crs.map(Into::into), kind, ..g.clone() }),
                grids: Vec::new(),
                sections: Vec::new(),
                extent_of: None,
                extent_color: INDICATOR_COLOR,
                extent_width: INDICATOR_WIDTH,
                extent_fill: None,
                more_extents: Vec::new(),
                extent_numbers: false,
                hide_graticule: false,
                theme: None,
                border_color: FRAME_BORDER_COLOR,
                border_width: FRAME_BORDER_WIDTH,
                bearing: 0.0,
                pitch: 0.0,
            },
        );
        let r = l.clamp();
        let ElementKind::MapFrame { grid: Some(g), .. } = &l.elements[0].kind else { panic!() };
        (g.mgrs, r.mgrs_off, r.elements_adjusted)
    };
    assert_eq!(frame(None, GridKind::Measured), (true, 0, 0));
    assert_eq!(frame(Some("EPSG:32632"), GridKind::Measured), (true, 0, 0));
    assert_eq!(frame(Some(" "), GridKind::Measured), (true, 0, 0));
    assert_eq!(frame(Some("EPSG:2056"), GridKind::Measured), (false, 1, 0), "said on its own, not as a value out of range");
    assert_eq!(frame(None, GridKind::Graticule), (false, 1, 0));
}

/// A chart's maximum not above 0, which only a hand-edited file holds and the chart can't
/// draw to, is let go on read (the chart on its bars' own scale) and counted as a value out of
/// range, so the project says so (#2487 part 4); one above 0 is kept.
#[test]
fn a_charts_maximum_not_above_zero_is_repaired_and_counted() {
    for (max, kept, adjusted) in [(-5.0, None, 1), (0.0, None, 1), (40.0, Some(40.0), 0)] {
        let mut l: Layout = serde_json::from_value(serde_json::json!({
            "name": "L", "width": 120, "height": 90, "elements": [
                {"id": 1, "name": "Frame", "x": 10, "y": 10, "w": 60, "h": 70,
                 "kind": {"MapFrame": {"map": "Map", "center": {"x": 0, "y": 0}, "scale": 1000000}}},
                {"id": 2, "name": "Chart", "x": 75, "y": 10, "w": 35, "h": 40,
                 "kind": {"Chart": {"frame": 1, "layer": "Places", "field": "people", "max": max}}}
            ]
        }))
        .unwrap();
        let r = l.clamp();
        let ElementKind::Chart { max: m, .. } = &l.elements[1].kind else { panic!("a chart") };
        assert_eq!((*m, r.elements_adjusted), (kept, adjusted), "{max}");
    }
}

/// A bar outline's keys left out of a hand-edited file take those it is first given, as a
/// background's do, rather than leaving the layout unreadable (#2487 part 4b).
#[test]
fn a_charts_bar_outline_takes_its_defaults_for_keys_left_out() {
    let read = |outline: serde_json::Value| {
        let kind: ElementKind = serde_json::from_value(serde_json::json!(
            {"Chart": {"frame": 1, "layer": "Places", "field": "people", "bar_outline": outline}}
        ))
        .unwrap();
        let ElementKind::Chart { bar_outline, .. } = kind else { panic!("a chart") };
        bar_outline
    };
    let red = Rgba::rgb(0xD0, 0x10, 0x10);
    assert_eq!(read(serde_json::json!({"width": 2.0})), Some(ChartOutline { width: 2.0, ..CHART_OUTLINE }));
    assert_eq!(read(serde_json::json!({"color": [208, 16, 16, 255]})), Some(ChartOutline { color: red, ..CHART_OUTLINE }));
    assert_eq!(read(serde_json::json!({})), Some(CHART_OUTLINE));
}

/// A bar outline's width out of range, which only a hand-edited file holds, is repaired on
/// read and counted as a value out of range, so the project says so (#2487 part 4b): past 5
/// points it is held to 5, below 0 the outline is let go. A width of 0 draws none, as the
/// commands take it, so it is let go without a word; one in range is kept.
#[test]
fn a_charts_bar_outline_out_of_range_is_repaired_and_counted() {
    let ink = Rgba::rgb(0x22, 0x22, 0x22);
    for (width, kept, adjusted) in [(8.0, Some(5.0), 1), (-1.0, None, 1), (0.0, None, 0), (2.0, Some(2.0), 0)] {
        let mut l: Layout = serde_json::from_value(serde_json::json!({
            "name": "L", "width": 120, "height": 90, "elements": [
                {"id": 1, "name": "Frame", "x": 10, "y": 10, "w": 60, "h": 70,
                 "kind": {"MapFrame": {"map": "Map", "center": {"x": 0, "y": 0}, "scale": 1000000}}},
                {"id": 2, "name": "Chart", "x": 75, "y": 10, "w": 35, "h": 40,
                 "kind": {"Chart": {"frame": 1, "layer": "Places", "field": "people",
                                    "bar_outline": {"color": [34, 34, 34, 255], "width": width}}}}
            ]
        }))
        .unwrap();
        let r = l.clamp();
        let ElementKind::Chart { bar_outline, .. } = &l.elements[1].kind else { panic!("a chart") };
        let expected = kept.map(|w| ChartOutline { color: ink, width: w });
        assert_eq!((*bar_outline, r.elements_adjusted), (expected, adjusted), "{width}");
    }
}

/// A page colour with alpha, which only a hand-edited file holds, is read as it looks on white
/// paper (a page has nothing else under it), so a clear one is the white page, and every one
/// is counted as a page repaired (#2855). An opaque one is kept, and opaque white is the page's
/// own, so it is let go without a word.
#[test]
fn a_translucent_page_colour_is_made_opaque_and_counted() {
    for (paper, kept, adjusted) in [
        (serde_json::json!([11, 27, 43, 128]), Some(Rgba::rgb(133, 141, 149)), 1),
        (serde_json::json!([11, 27, 43, 0]), None, 1),
        (serde_json::json!([11, 27, 43, 255]), Some(Rgba::rgb(11, 27, 43)), 0),
        (serde_json::json!([255, 255, 255, 255]), None, 0),
        (serde_json::json!([255, 255, 255, 128]), None, 1),
    ] {
        let mut l: Layout =
            serde_json::from_value(serde_json::json!({"name": "L", "width": 120, "height": 90, "elements": [], "paper": paper})).unwrap();
        let r = l.clamp();
        assert_eq!((l.paper, r.page_adjusted), (kept, adjusted), "{paper}");
    }
}

#[test]
fn grid_labels_follow_the_format() {
    let g = Grid::default();
    // #210: the Equator and prime meridian are 0°, the antimeridian 180°, with no letter.
    assert_eq!(g.label(0.0, false, 10.0), "0°");
    assert_eq!(g.label(-0.0, false, 10.0), "0°");
    assert_eq!(g.label(0.0, true, 10.0), "0°");
    assert_eq!(g.label(180.0, true, 10.0), "180°");
    assert_eq!(g.label(-180.0, true, 10.0), "180°");
    assert_eq!(g.label(10.0, false, 10.0), "10°N");
    assert_eq!(g.label(-10.0, false, 10.0), "10°S");
    assert_eq!(g.label(20.0, true, 10.0), "20°E");
    assert_eq!(g.label(-20.0, true, 10.0), "20°W");
    // As many decimals as the step needs.
    assert_eq!(g.label(0.5, false, 0.25), "0.50°N");
    assert_eq!(g.label(-112.5, true, 0.5), "112.5°W");
    // Accumulated decimal steps miss 0 and 180 by rounding error.
    let mut v = -0.5;
    for _ in 0..5 {
        v += 0.1;
    }
    assert_ne!(v, 0.0);
    assert_eq!(g.label(v, false, 0.1), "0.0°");
    let mut v = 179.5;
    for _ in 0..5 {
        v += 0.1;
    }
    assert_eq!(g.label(v, true, 0.1), "180.0°");
    // Signed rather than lettered.
    let signed = Grid { hemisphere: false, ..Grid::default() };
    assert_eq!(signed.label(-112.5, true, 0.5), "-112.5°");
    assert_eq!(signed.label(45.0, false, 15.0), "45°");
    assert_eq!(signed.label(0.0, false, 15.0), "0°");
    // Degrees, minutes and seconds, leaving out what the step doesn't need.
    let dms = Grid { format: CoordFormat::Dms, ..Grid::default() };
    assert_eq!(dms.label(30.0, false, 5.0), "30°N");
    assert_eq!(dms.label(-112.5, true, 0.5), "112°30′W");
    assert_eq!(dms.label(-112.0, true, 0.5), "112°00′W");
    assert_eq!(dms.label(12.0 + 1.0 / 120.0, false, 1.0 / 120.0), "12°00′30″N");
    // Rounding up a second carries into the minutes and degrees.
    assert_eq!(dms.label(12.999_999_9, false, 0.25), "13°00′N");
}

#[test]
fn grid_labels_wrap_longitudes_across_the_antimeridian() {
    let g = Grid::default();
    assert_eq!(g.label(182.0, true, 2.0), "178°W");
    assert_eq!(g.label(185.0, true, 5.0), "175°W");
    assert_eq!(g.label(-185.0, true, 5.0), "175°E");
    assert_eq!(g.label(180.0, true, 5.0), "180°");
    assert_eq!(g.label(-180.0, true, 5.0), "180°");
    assert_eq!(g.label(540.0, true, 5.0), "180°");
    assert_eq!(g.label(0.0, true, 5.0), "0°");
    assert_eq!(g.label(360.0, true, 5.0), "0°");
    assert_eq!(g.label(170.0, true, 5.0), "170°E");
    // Values that round to 180° or 0° stay unsigned, never 180°W/-180° or 0°W/-0°.
    assert_eq!(g.label(179.999_999_9, true, 0.01), "180.00°");
    assert_eq!(g.label(-179.999_999_9, true, 0.01), "180.00°");
    assert_eq!(g.label(180.000_000_1, true, 0.01), "180.00°");
    assert_eq!(g.label(359.999_999_9, true, 0.01), "0.00°");
    let signed = Grid { hemisphere: false, ..Grid::default() };
    assert_eq!(signed.label(185.0, true, 5.0), "-175°");
    assert_eq!(signed.label(-185.0, true, 5.0), "175°");
    assert_eq!(signed.label(179.999_999_9, true, 0.01), "180.00°");
    assert_eq!(signed.label(180.000_000_1, true, 0.01), "180.00°");
    assert_eq!(signed.label(540.0, true, 5.0), "180°");
    assert_eq!(signed.label(360.0, true, 5.0), "0°");
    let dms = Grid { format: CoordFormat::Dms, ..Grid::default() };
    assert_eq!(dms.label(185.5, true, 0.5), "174°30′W");
    assert_eq!(dms.label(179.999_999_9, true, 0.25), "180°00′");
    assert_eq!(dms.label(180.000_000_1, true, 0.25), "180°00′");
    // Whole turns are subtracted, so a wrapped longitude labels like the same meridian in range.
    assert_eq!(dms.label(180.001_25, true, 0.001_25), dms.label(-179.998_75, true, 0.001_25));
    // A huge longitude keeps its remainder: 1e20 is 280° past whole turns, so 80°W.
    assert_eq!(g.label(1e20, true, 1.0), "80°W");
    // Latitude labels are unchanged (not wrapped).
    assert_eq!(g.label(45.0, false, 15.0), "45°N");
    assert_eq!(g.label(-45.0, false, 15.0), "45°S");
    assert_eq!(g.label(90.0, false, 15.0), "90°N");
    assert_eq!(g.label(-90.0, false, 15.0), "90°S");
    assert_eq!(signed.label(-45.0, false, 15.0), "-45°");
    assert_eq!(signed.label(45.0, false, 15.0), "45°");
    // A latitude that rounds to 0 keeps its letter or sign; only longitudes take the rounded-unsigned rule.
    assert_eq!(g.label(0.001, false, 0.01), "0.00°N");
    assert_eq!(g.label(-0.001, false, 0.01), "0.00°S");
    assert_eq!(signed.label(-0.001, false, 0.01), "-0.00°");
    // An in-range longitude is formatted as given, not round-tripped through the wrap.
    assert_eq!(dms.label(0.00125, true, 0.00125), "0°00′05″E");
}

#[test]
fn surrounds_saved_before_their_options_open_as_they_were() {
    let arrow: ElementKind = serde_json::from_str(r#"{"NorthArrow":{"frame":3}}"#).unwrap();
    assert_eq!(arrow, ElementKind::north_arrow(3));
    assert!(matches!(arrow, ElementKind::NorthArrow { style: ArrowStyle::Classic, .. }));
    let bar: ElementKind = serde_json::from_str(r#"{"ScaleBar":{"frame":3}}"#).unwrap();
    assert_eq!(bar, ElementKind::scale_bar(3));
    assert!(matches!(bar, ElementKind::ScaleBar { units: ScaleUnits::Auto, divisions: 4, style: ScaleBarStyle::Alternating, .. }));
    assert!(matches!(bar, ElementKind::ScaleBar { color, fill, .. } if color == ink() && fill == white()));
    let grid: Grid = serde_json::from_str(r#"{"step":10,"color":[64,72,85,150],"labels":true}"#).unwrap();
    assert_eq!(grid, Grid { step: 10.0, ..Grid::default() });
    assert_eq!(grid.edges, GridEdges { top: false, bottom: true, left: true, right: false });
    assert_eq!(grid.style, GridStyle::Lines);
}

/// Lines and the outlines of rectangles and ellipses keep a dash pattern through a save
/// (#1763); solid, nothing is written, so a layout saved before is written back byte for
/// byte; a pattern read from a file is brought into range as a line layer's is.
#[test]
fn dashes_round_trip_and_old_layouts_keep_their_bytes() {
    let black = Rgba::rgb(0, 0, 0);
    let mut l = Layout::new("L", 100.0, 100.0);
    let line = l.add(
        "Line",
        (10.0, 10.0, 60.0, 6.0),
        ElementKind::Line { color: black, width: 1.0, dir: LineDir::Horizontal, head: LineHead::End, dash: None, points: Vec::new() },
    );
    let rect =
        l.add("Box", (10.0, 30.0, 60.0, 30.0), ElementKind::Rectangle { fill: black, outline: black, width: 1.0, radius: 0.0, dash: None });
    let oval = l.add("Oval", (10.0, 70.0, 30.0, 20.0), ElementKind::Ellipse { fill: black, outline: black, width: 1.0, dash: None });
    let old = serde_json::to_string(&l).unwrap();
    assert!(!old.contains("dash"), "solid writes no pattern");
    assert_eq!(serde_json::to_string(&serde_json::from_str::<Layout>(&old).unwrap()).unwrap(), old, "written back byte for byte");
    let dash_of = |l: &Layout, id: u32| match l.element(id).map(|e| &e.kind) {
        Some(ElementKind::Line { dash, .. } | ElementKind::Rectangle { dash, .. } | ElementKind::Ellipse { dash, .. }) => {
            dash.map(|d| d.steps().to_vec())
        }
        _ => panic!("a line or a shape"),
    };
    let pattern = Dash::new(&[4.0, 2.0, 1.0, 2.0]);
    for id in [line, rect, oval] {
        if let Some(ElementKind::Line { dash, .. } | ElementKind::Rectangle { dash, .. } | ElementKind::Ellipse { dash, .. }) =
            l.element_mut(id).map(|e| &mut e.kind)
        {
            *dash = pattern;
        }
    }
    let saved = serde_json::to_string(&l).unwrap();
    assert!(saved.contains(r#""dash":[4.0,2.0,1.0,2.0]"#), "{saved}");
    let back: Layout = serde_json::from_str(&saved).unwrap();
    for id in [line, rect, oval] {
        assert_eq!(dash_of(&back, id), Some(vec![4.0, 2.0, 1.0, 2.0]));
    }
    // From a file, as a line layer's pattern: steps clamped, all-zero read as solid.
    let file = saved.replacen("[4.0,2.0,1.0,2.0]", "[4,1e9,-2]", 1).replacen("[4.0,2.0,1.0,2.0]", "[0,0]", 1);
    let read: Layout = serde_json::from_str(&file).unwrap();
    assert_eq!(dash_of(&read, line), Some(vec![4.0, MAX_DASH_STEP, 0.0]));
    assert_eq!(dash_of(&read, rect), None);
    assert_eq!(dash_of(&read, oval), Some(vec![4.0, 2.0, 1.0, 2.0]));
}

/// A text turned 90° or -90° (#1763) keeps its turn through a save; one saved before reads
/// upright and is written back byte for byte; a turn read from a file is kept within -180 to
/// 180.
#[test]
fn text_rotation_round_trips_and_old_layouts_keep_their_bytes() {
    let turn_of = |l: &Layout, id: u32| l.element(id).map(Element::rotation);
    let mut l = Layout::new("L", 100.0, 100.0);
    let upright = l.add("Title", (10.0, 10.0, 60.0, 10.0), ElementKind::text("Brasil", 12.0, Rgba::rgb(0, 0, 0), false));
    let old = serde_json::to_string(&l).unwrap();
    assert!(!old.contains("rotation"), "an upright text writes no turn");
    let back: Layout = serde_json::from_str(&old).unwrap();
    assert_eq!(turn_of(&back, upright), Some(0.0));
    assert_eq!(serde_json::to_string(&back).unwrap(), old, "written back byte for byte");
    for turn in [90.0, -90.0] {
        let mut l = l.clone();
        if let Some(ElementKind::Text { rotation, .. }) = l.element_mut(upright).map(|e| &mut e.kind) {
            *rotation = turn;
        }
        let back: Layout = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
        assert_eq!(turn_of(&back, upright), Some(turn));
    }
    // Read from a file, a turn is kept within -180..=180.
    let file = old.replace(r#""bold":false"#, r#""bold":false,"rotation":450"#);
    let mut read: Layout = serde_json::from_str(&file).unwrap();
    read.clamp();
    assert_eq!(turn_of(&read, upright), Some(90.0));
    assert_eq!(
        [rotation(270.0), rotation(-270.0), rotation(180.0), rotation(-180.0), rotation(f64::NAN)],
        [-90.0, 90.0, 180.0, 180.0, 0.0]
    );
}

/// A turned text is hit, and takes up the page, where it is drawn: its box turned about its
/// centre (#1763).
#[test]
fn a_turned_text_is_hit_on_its_turned_box() {
    let mut l = Layout::new("L", 100.0, 100.0);
    let id = l.add("Source", (20.0, 45.0, 60.0, 10.0), ElementKind::text("Fonte: IBGE", 8.0, Rgba::rgb(0, 0, 0), false));
    // Upright: 60 wide, 10 high, centred on (50, 50).
    assert_eq!((l.hit(25.0, 50.0), l.hit(50.0, 25.0)), (Some(id), None));
    if let Some(ElementKind::Text { rotation, .. }) = l.element_mut(id).map(|e| &mut e.kind) {
        *rotation = 90.0;
    }
    // Turned: 10 wide, 60 high, about the same centre.
    assert_eq!((l.hit(25.0, 50.0), l.hit(50.0, 25.0)), (None, Some(id)));
    let (x, y, w, h) = l.element(id).unwrap().bounds();
    assert!((x - 45.0).abs() < 1e-9 && (y - 20.0).abs() < 1e-9 && (w - 10.0).abs() < 1e-9 && (h - 60.0).abs() < 1e-9);
    // The element keeps its unturned box.
    let e = l.element(id).unwrap();
    assert_eq!((e.x, e.y, e.w, e.h), (20.0, 45.0, 60.0, 10.0));
}

#[test]
fn loaded_grids_and_scale_bars_are_limited() {
    let text = r#"{"name":"x","width":200,"height":100,"elements":[
            {"id":1,"name":"frame","x":0,"y":0,"w":100,"h":80,"kind":{"MapFrame":{"map":"M","center":{"x":0,"y":0},"scale":1e7,
                "grid":{"step":10,"color":[0,0,0,255],"tick_length":1e9,"width":-5}}}},
            {"id":2,"name":"bar","x":110,"y":0,"w":50,"h":10,"kind":{"ScaleBar":{"frame":1,"divisions":100000}}}]}"#;
    let mut l: Layout = serde_json::from_str(text).unwrap();
    l.clamp();
    let Some(ElementKind::MapFrame { grid: Some(g), .. }) = l.element(1).map(|e| &e.kind) else { panic!() };
    assert_eq!((g.tick_length, g.width), (MAX_TICK_MM, 0.0));
    assert!(matches!(l.element(2).map(|e| &e.kind), Some(ElementKind::ScaleBar { divisions: MAX_SCALE_DIVISIONS, .. })));
    // A step in degrees for a graticule, in the system's units for a measured grid: 1 km
    // kept, and limited as `layout.setGrid` limits it.
    let step = |kind: &str, step: f64| {
        let text = text.replace(r#""step":10"#, &format!(r#""step":{step},"kind":"{kind}""#));
        let mut l: Layout = serde_json::from_str(&text).unwrap();
        l.clamp();
        let Some(ElementKind::MapFrame { grid: Some(g), .. }) = l.element(1).map(|e| &e.kind) else { panic!() };
        g.step
    };
    assert_eq!((step("graticule", 1000.0), step("graticule", -1.0)), (MAX_GRATICULE_STEP, 0.0));
    assert_eq!((step("measured", 1000.0), step("measured", 1e12), step("measured", 0.25)), (1000.0, MAX_MEASURED_STEP, MIN_MEASURED_STEP));
    assert_eq!(step("measured", 0.0), 0.0, "Auto");
    // The step across (#4019) is limited the same way; one that isn't above zero is the first's again.
    let step_y = |kind: &str, y: &str| {
        let text = text.replace(r#""step":10"#, &format!(r#""step":10,"step_y":{y},"kind":"{kind}""#));
        let mut l: Layout = serde_json::from_str(&text).unwrap();
        l.clamp();
        let Some(ElementKind::MapFrame { grid: Some(g), .. }) = l.element(1).map(|e| &e.kind) else { panic!() };
        g.step_y
    };
    assert_eq!((step_y("graticule", "1000"), step_y("graticule", "-1"), step_y("graticule", "0")), (Some(MAX_GRATICULE_STEP), None, None));
    assert_eq!(
        (step_y("measured", "1e12"), step_y("measured", "0.25"), step_y("measured", "null")),
        (Some(MAX_MEASURED_STEP), Some(MIN_MEASURED_STEP), None)
    );
    // An MGRS grid's step across is kept, limited like any: not drawn while MGRS is on.
    let mgrs = text.replace(r#""step":10"#, r#""step":1000,"step_y":7000,"kind":"measured","mgrs":true"#);
    let mut l: Layout = serde_json::from_str(&mgrs).unwrap();
    l.clamp();
    let Some(ElementKind::MapFrame { grid: Some(g), .. }) = l.element(1).map(|e| &e.kind) else { panic!() };
    assert!(g.mgrs && g.step_y == Some(MAX_MEASURED_STEP.min(7000.0)));
}

/// A background (#2257) is left out of a saved element that has none, so older layouts read and
/// write as before; read back, it keeps its fill, outline, corners and padding, and a hand-edited
/// one is brought into range, a map frame's dropped.
#[test]
fn element_backgrounds_are_saved_read_back_and_repaired() {
    let mut l = Layout::new("L", 100.0, 100.0);
    let t = l.add("T", (40.0, 40.0, 20.0, 10.0), ElementKind::text("t", 12.0, Rgba::rgb(0, 0, 0), false));
    let saved = serde_json::to_value(&l).unwrap();
    assert!(saved["elements"][0].get("background").is_none(), "none, not written: {saved}");
    let b = Background { fill: Rgba::new(255, 255, 255, 204), outline: Rgba::rgb(0, 0, 0), width: 0.5, radius: 1.0, padding: 1.5 };
    l.element_mut(t).unwrap().background = Some(b);
    let back: Layout = serde_json::from_value(serde_json::to_value(&l).unwrap()).unwrap();
    assert_eq!(back.element(t).unwrap().background, Some(b));
    // Only a fill given: no outline, square corners, no padding.
    let fill: Background = serde_json::from_str(r#"{"fill":[1,2,3,255]}"#).unwrap();
    assert_eq!(fill, Background::filled(Rgba::rgb(1, 2, 3)));
    // An empty one is white, as `layout.update` makes `{"background": {}}`, not a file that fails to open.
    let empty: Background = serde_json::from_str("{}").unwrap();
    assert_eq!(empty, Background::filled(Rgba::rgb(255, 255, 255)));

    let text = r#"{"name":"x","width":100,"height":100,"elements":[
            {"id":1,"name":"f","x":0,"y":0,"w":50,"h":50,"background":{"fill":[255,0,0,255]},"kind":{"MapFrame":{"map":"M","center":{"x":0,"y":0},"scale":1000000}}},
            {"id":2,"name":"t","x":0,"y":0,"w":10,"h":10,"background":{"fill":[255,0,0,255],"width":1e9,"radius":-3,"padding":1e300},"kind":{"Text":{"text":"t","size":12,"color":[0,0,0,255]}}},
            {"id":3,"name":"u","x":0,"y":0,"w":10,"h":10,"background":{"fill":[255,0,0,255],"padding":2},"kind":{"Text":{"text":"u","size":12,"color":[0,0,0,255]}}}]}"#;
    let mut l: Layout = serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}"));
    let repairs = l.clamp();
    assert_eq!(repairs.elements_adjusted, 2, "the frame's background and the text's numbers: {repairs:?}");
    assert_eq!(l.element(1).unwrap().background, None, "a map frame has none");
    let b = l.element(2).unwrap().background.unwrap();
    assert_eq!((b.width, b.radius, b.padding), (MAX_BACKGROUND_WIDTH, 0.0, MAX_BACKGROUND_PADDING));
    assert_eq!(l.element(3).unwrap().background.unwrap().padding, 2.0, "in range, kept");
    assert!(l.clamp().is_empty(), "a repaired layout needs nothing more");
}

/// A click on an element's background picks it, padding included; without one, its box only.
#[test]
fn a_background_is_part_of_what_a_click_picks() {
    let mut l = Layout::new("L", 100.0, 100.0);
    let t = l.add("T", (40.0, 40.0, 20.0, 10.0), ElementKind::text("t", 12.0, Rgba::rgb(0, 0, 0), false));
    assert_eq!(l.hit(38.0, 45.0), None);
    l.element_mut(t).unwrap().background = Some(Background { padding: 3.0, ..Background::filled(Rgba::rgb(255, 255, 255)) });
    assert_eq!(l.hit(38.0, 45.0), Some(t));
    assert_eq!(l.hit(36.0, 45.0), None, "past the padding");
    assert_eq!(l.element(t).unwrap().background_box(), (37.0, 37.0, 26.0, 16.0));
}

/// An unrotated, unfilled rectangle that encloses elements beneath it (such as a page frame or
/// neatline) lets clicks through to what lies inside while remaining selectable along its own
/// border (#5858).
#[test]
fn unfilled_border_lets_clicks_through_to_enclosed_elements() {
    let rect = |fill: Rgba| ElementKind::Rectangle { fill, outline: Rgba::rgb(0, 0, 0), width: 0.8, radius: 0.0, dash: None };
    let hollow = || rect(Rgba::TRANSPARENT);
    let map_frame = || ElementKind::MapFrame {
        map: "Map".into(),
        center: Coord::new(0.0, 0.0),
        scale: 1e7,
        shape: FrameShape::Rectangle,
        grid: None,
        grids: Vec::new(),
        sections: Vec::new(),
        extent_of: None,
        extent_color: INDICATOR_COLOR,
        extent_width: INDICATOR_WIDTH,
        extent_fill: None,
        more_extents: Vec::new(),
        extent_numbers: false,
        hide_graticule: false,
        theme: None,
        border_color: FRAME_BORDER_COLOR,
        border_width: FRAME_BORDER_WIDTH,
        bearing: 0.0,
        pitch: 0.0,
    };

    // 1. Hollow border over a map frame and a surround lets clicks reach both, and stays pickable
    // along its margin.
    let mut l = Layout::new("Sheet", 200.0, 150.0);
    let frame = l.add("Map Frame", (20.0, 20.0, 100.0, 80.0), map_frame());
    let title = l.add("Title", (130.0, 25.0, 50.0, 12.0), ElementKind::text("World", 12.0, Rgba::rgb(0, 0, 0), true));
    let border = l.add("Frame", (10.0, 10.0, 180.0, 130.0), hollow());
    assert_eq!(l.hit(60.0, 60.0), Some(frame), "click inside map reaches map frame");
    assert_eq!(l.hit(150.0, 30.0), Some(title), "click on enclosed surround reaches surround");
    assert_eq!(l.hit(12.0, 60.0), Some(border), "click on border margin picks the border");

    // 2. Filled rectangle, unfilled rectangle with a filled background, and rotated unfilled
    // rectangle over a map frame still catch clicks.
    let filled = l.add("Filled", (10.0, 10.0, 180.0, 130.0), rect(Rgba::new(255, 255, 255, 40)));
    assert_eq!(l.hit(60.0, 60.0), Some(filled), "filled rectangle blocks clicks");
    l.remove(filled);

    let bg_border = l.add("BgBorder", (10.0, 10.0, 180.0, 130.0), hollow());
    l.element_mut(bg_border).unwrap().background = Some(Background::filled(Rgba::new(255, 255, 255, 40)));
    assert_eq!(l.hit(60.0, 60.0), Some(bg_border), "rectangle with filled background blocks clicks");
    l.remove(bg_border);

    let turned = l.add("Turned", (10.0, 10.0, 180.0, 130.0), hollow());
    l.element_mut(turned).unwrap().set_rotation(15.0);
    assert_eq!(l.hit(60.0, 60.0), Some(turned), "rotated unfilled rectangle blocks clicks");
    l.remove(turned);

    // 3. A small hollow rectangle inside a larger map frame still catches clicks.
    let callout = l.add("Callout", (40.0, 40.0, 30.0, 20.0), hollow());
    assert_eq!(l.hit(55.0, 50.0), Some(callout), "smaller hollow rectangle inside map catches clicks");
    l.remove(callout);

    // 4. Two identical-sized hollow rectangles keep top-element draw order.
    let mut same = Layout::new("Same", 100.0, 100.0);
    let r1 = same.add("R1", (10.0, 10.0, 50.0, 50.0), hollow());
    let r2 = same.add("R2", (10.0, 10.0, 50.0, 50.0), hollow());
    assert_eq!(same.hit(30.0, 30.0), Some(r2));
    same.arrange(r1, Arrange::Front);
    assert_eq!(same.hit(30.0, 30.0), Some(r1));

    // 5. Full-page filled background [0] + map frame [1] + unfilled neatline [2].
    let mut poster = Layout::new("Poster", 200.0, 150.0);
    let bg = poster.add("Background", (0.0, 0.0, 200.0, 150.0), rect(Rgba::rgb(20, 30, 40)));
    let pframe = poster.add("Map Frame", (20.0, 20.0, 160.0, 110.0), map_frame());
    let neat = poster.add("Frame", (10.0, 10.0, 180.0, 130.0), hollow());
    assert_eq!(poster.hit(100.0, 75.0), Some(pframe), "map over page background");
    assert_eq!(poster.hit(15.0, 75.0), Some(neat), "neatline margin over page background");
    assert_eq!(poster.hit(5.0, 75.0), Some(bg), "outside neatline hits page background");

    // 6. A solid cover extending past the neatline still blocks the enclosed map beneath it.
    let mut covered = Layout::new("Covered", 200.0, 150.0);
    let cframe = covered.add("Map Frame", (20.0, 20.0, 100.0, 80.0), map_frame());
    let _cover = covered.add("Cover", (50.0, 0.0, 150.0, 150.0), rect(Rgba::rgb(255, 0, 0)));
    let cneat = covered.add("Frame", (10.0, 10.0, 180.0, 130.0), hollow());
    assert_eq!(covered.hit(30.0, 60.0), Some(cframe), "uncovered part of map is reachable");
    assert_eq!(covered.hit(80.0, 60.0), Some(cneat), "neatline does not click through non-enclosed solid cover to hidden map");

    // 7. Nested double neatlines.
    let mut nested = Layout::new("Nested", 200.0, 150.0);
    let nframe = nested.add("Map Frame", (30.0, 30.0, 140.0, 90.0), map_frame());
    let inner = nested.add("Inner", (20.0, 20.0, 160.0, 110.0), hollow());
    let outer = nested.add("Outer", (10.0, 10.0, 180.0, 130.0), hollow());
    assert_eq!(nested.hit(100.0, 75.0), Some(nframe));
    assert_eq!(nested.hit(25.0, 75.0), Some(inner));
    assert_eq!(nested.hit(15.0, 75.0), Some(outer));

    // 8. Hidden map frame beneath an unfilled border is ignored.
    let mut hidden = Layout::new("Hidden", 200.0, 150.0);
    let hframe = hidden.add("Map Frame", (20.0, 20.0, 100.0, 80.0), map_frame());
    hidden.element_mut(hframe).unwrap().visible = false;
    let hborder = hidden.add("Frame", (10.0, 10.0, 180.0, 130.0), hollow());
    assert_eq!(hidden.hit(60.0, 60.0), Some(hborder));

    // 9. Padded or rotated inner element: enclosed only when its hit box fits inside the border.
    let mut pad = Layout::new("Pad", 200.0, 150.0);
    let t = pad.add("T", (15.0, 40.0, 20.0, 10.0), ElementKind::text("t", 12.0, Rgba::rgb(0, 0, 0), false));
    let pborder = pad.add("Frame", (10.0, 10.0, 180.0, 130.0), hollow());
    assert_eq!(pad.hit(20.0, 45.0), Some(t), "inner text inside border");
    pad.element_mut(t).unwrap().background = Some(Background { padding: 8.0, ..Background::filled(Rgba::rgb(255, 255, 255)) });
    assert_eq!(pad.hit(20.0, 45.0), Some(pborder), "padding extends past border so border stays on top");
}

/// A legend's, colorbar's, table's or chart's ink (#2257): none in a layout saved before it,
/// not written when none, and read back when set. Other kinds have none to set.
#[test]
fn inks_are_saved_and_read_back() {
    let text = r#"{"name":"x","width":100,"height":100,"elements":[
            {"id":1,"name":"f","x":0,"y":0,"w":50,"h":50,"kind":{"MapFrame":{"map":"M","center":{"x":0,"y":0},"scale":1000000}}},
            {"id":2,"name":"l","x":0,"y":0,"w":10,"h":10,"kind":{"Legend":{"frame":1,"title":"L"}}},
            {"id":3,"name":"c","x":0,"y":0,"w":10,"h":10,"kind":{"Colorbar":{"frame":1}}},
            {"id":4,"name":"t","x":0,"y":0,"w":10,"h":10,"kind":{"Table":{"frame":1,"layer":"A"}}},
            {"id":5,"name":"g","x":0,"y":0,"w":10,"h":10,"kind":{"Chart":{"frame":1,"layer":"A","field":"n"}}}]}"#;
    let mut l: Layout = serde_json::from_str(text).unwrap_or_else(|e| panic!("{e}"));
    assert!(l.elements[1..].iter().all(|e| e.kind.takes_ink() && e.kind.ink().is_none()), "the default ink in an older layout");
    assert!(!l.elements[0].kind.takes_ink(), "a map frame has no ink");
    let saved = serde_json::to_string(&l).unwrap();
    assert!(!saved.contains("\"color\""), "none is not written: {saved}");
    let white = Rgba::new(255, 255, 255, 230);
    for e in &mut l.elements[1..] {
        *e.kind.ink_mut().unwrap() = Some(white);
    }
    let back: Layout = serde_json::from_str(&serde_json::to_string(&l).unwrap()).unwrap();
    assert!(back.elements[1..].iter().all(|e| e.kind.ink() == Some(white)), "{back:?}");
    assert_eq!(back, l);
    let mut text = ElementKind::text("t", 12.0, Rgba::rgb(0, 0, 0), false);
    assert!(!text.takes_ink() && text.ink_mut().is_none(), "a text's colour is its own option");
}

/// A frame's section lines (#2863): not written when none, read back as saved, and a hostile
/// file's brought into range, a blank or repeated name given a free letter, with what was cut
/// counted; a repaired frame needs nothing more.
#[test]
fn section_lines_are_saved_and_repaired() {
    let frame = |sections: &str| -> Layout {
        let text = format!(
            r#"{{"name":"x","width":100,"height":100,"elements":[{{"id":1,"name":"f","x":0,"y":0,"w":50,"h":50,
            "kind":{{"MapFrame":{{"map":"M","center":{{"x":0,"y":0}},"scale":1000000{sections}}}}}}}]}}"#
        );
        serde_json::from_str(&text).unwrap_or_else(|e| panic!("{e}"))
    };
    let held = |l: &Layout| match &l.elements[0].kind {
        ElementKind::MapFrame { sections, .. } => sections.clone(),
        _ => panic!("a map frame"),
    };
    let mut l = frame("");
    assert!(!serde_json::to_string(&l).unwrap().contains("sections"), "none is not written");
    assert!(l.clamp().is_empty() && !l.elements[0].kind.has_sections());
    let one =
        |name: &str| format!(r#"{{"name":"{name}","line":{{"Vertical":{{"x":1,"y":2}}}},"color":[1,2,3,255],"width":2,"dash":[4,2]}}"#);
    let mut l = frame(&format!(r#","sections":[{}]"#, one("B")));
    assert!(l.clamp().is_empty() && l.elements[0].kind.has_sections());
    assert_eq!(held(&l)[0].line, SectionLine::Vertical(Coord::new(1.0, 2.0)));
    assert_eq!(serde_json::from_str::<Layout>(&serde_json::to_string(&l).unwrap()).unwrap(), l);
    // Spaces round a name are trimmed, which adjusts the frame; nothing of the name is cut.
    let padded = format!("  {}  ", "n".repeat(MAX_SECTION_NAME));
    let mut l = frame(&format!(r#","sections":[{}]"#, one(&padded)));
    let repairs = l.clamp();
    assert_eq!((repairs.elements_adjusted, repairs.elements_cut, held(&l)[0].name.as_str()), (1, 0, padded.trim()));
    let hostile = r#"{"name":" a ","line":{"Horizontal":{"x":1e300,"y":-200}},"color":[0,0,0,255],"width":1e9}"#;
    let long = "n".repeat(50);
    let list = [hostile.to_string(), one("A"), one(""), one(&long)].into_iter().chain((0..40).map(|i| one(&format!("s{i}"))));
    let mut l = frame(&format!(r#","sections":[{}]"#, list.collect::<Vec<_>>().join(",")));
    let repairs = l.clamp();
    assert_eq!((repairs.elements_adjusted, repairs.elements_cut), (1, 1));
    let s = held(&l);
    assert_eq!(s.len(), MAX_SECTIONS);
    assert_eq!((s[0].name.as_str(), s[0].line.at(), s[0].width), ("a", Coord::new(-180.0, -90.0), SECTION_WIDTHS.1));
    assert_eq!((s[1].name.as_str(), s[2].name.as_str(), s[3].name.len()), ("B", "C", MAX_SECTION_NAME), "the first A keeps its name");
    assert!(l.clamp().is_empty(), "a repaired frame needs nothing more");
}

/// A text's block alignment, line spacing and case: left out of the file at their defaults, so a
/// text saved before saves byte for byte; written and read back when set; and a hand-edited value
/// out of range, of the wrong kind or not a name loads, brought into range and counted.
#[test]
fn text_block_settings_save_only_when_set_and_load_into_range() {
    use serde_json::json;
    for plain in [
        r#"{"Text":{"text":"a","size":10.0,"color":[0,0,0,255],"bold":false}}"#,
        r#"{"Text":{"text":"a\nb","size":12.0,"color":[31,41,55,255],"bold":true,"italic":true,"align":"Center","letter_spacing":2.0,"font":"Serif","font_name":"Georgia","rotation":90.0,"wrap":true}}"#,
    ] {
        let k: ElementKind = serde_json::from_str(plain).unwrap();
        assert_eq!(serde_json::to_string(&k).unwrap(), plain);
        assert!(!k.text_uses_block());
    }
    let mut set = ElementKind::text("a", 10.0, Rgba::rgb(0, 0, 0), false);
    if let ElementKind::Text { valign, line_spacing, case, .. } = &mut set {
        (*valign, *line_spacing, *case) = (TextVAlign::Bottom, 1.5, TextCase::Upper);
    }
    let s = serde_json::to_string(&set).unwrap();
    assert!(s.ends_with(r#""bold":false,"valign":"bottom","line_spacing":1.5,"case":"upper"}}"#), "{s}");
    assert_eq!(serde_json::from_str::<ElementKind>(&s).unwrap(), set);
    assert!(set.text_uses_block());
    // Unclamped, a value that is not a name or not a finite number saves as the default does:
    // nothing, never "top" or a null spacing.
    let plain = ElementKind::text("a", 10.0, Rgba::rgb(0, 0, 0), false);
    let plain_json = serde_json::to_string(&plain).unwrap();
    for (v, ls, c) in [
        (TextVAlign::Invalid, f64::NAN, TextCase::Invalid),
        (TextVAlign::Invalid, LINE_SPACING, TextCase::None),
        (TextVAlign::Top, f64::NAN, TextCase::None),
        (TextVAlign::Top, f64::INFINITY, TextCase::None),
        (TextVAlign::Top, f64::NEG_INFINITY, TextCase::Invalid),
    ] {
        let mut odd = plain.clone();
        if let ElementKind::Text { valign, line_spacing, case, .. } = &mut odd {
            (*valign, *line_spacing, *case) = (v, ls, c);
        }
        assert_eq!(serde_json::to_string(&odd).unwrap(), plain_json, "{v:?} {ls} {c:?}");
        assert!(!odd.text_uses_block(), "{v:?} {ls} {c:?}");
    }
    // One reader for the range: not finite is the usual spacing, else the nearer limit.
    for (ls, want) in [(f64::NAN, 1.0), (f64::INFINITY, 1.0), (f64::NEG_INFINITY, 1.0), (9.0, 3.0), (0.1, 0.5), (1.5, 1.5), (3.0, 3.0)] {
        assert_eq!(line_spacing_in_range(ls), want, "{ls}");
    }
    for (name, v) in [
        (" MIDDLE ", TextVAlign::Middle),
        ("centre", TextVAlign::Middle),
        ("Center", TextVAlign::Middle),
        ("Top", TextVAlign::Top),
        ("bottom", TextVAlign::Bottom),
    ] {
        assert_eq!(TextVAlign::from_name(name), Some(v), "{name}");
    }
    assert_eq!((TextVAlign::from_name("baseline"), TextCase::from_name("title")), (None, None));
    assert_eq!(TextCase::from_name(" Upper "), Some(TextCase::Upper));
    assert_eq!(TextCase::Upper.apply("Straße {9}".into()), "STRASSE {9}");
    assert_eq!(TextCase::Lower.apply("ÉTÉ".into()), "été");
    assert_eq!(TextCase::None.apply("As Typed".into()), "As Typed");
    // A hand-edited layout.
    let extras = [
        json!({"line_spacing": 9}),                                      // 2: to 3, said
        json!({"line_spacing": 0.1}),                                    // 3: to 0.5, said
        json!({"line_spacing": "1.5"}),                                  // 4: no number: 1, said
        json!({"line_spacing": [2]}),                                    // 5: 1, said
        json!({"valign": "sideways"}),                                   // 6: top, said
        json!({"valign": 7}),                                            // 7: top, said
        json!({"case": "title"}),                                        // 8: none, said
        json!({"case": {"x": 1}}),                                       // 9: none, said
        json!({"valign": "Middle", "case": "UPPER", "line_spacing": 2}), // 10: kept, not said
        json!({"valign": null, "case": null, "line_spacing": null}),     // 11: defaults, not said
        json!({"valign": "centre", "line_spacing": 3.0}),                // 12: kept, not said
    ];
    let elements: Vec<_> = extras
        .iter()
        .enumerate()
        .map(|(i, extra)| {
            let mut t = json!({"text": "a", "size": 10.0, "color": [0, 0, 0, 255], "bold": false});
            t.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
            json!({"id": i + 2, "name": "t", "x": 0, "y": 0, "w": 10, "h": 10, "kind": {"Text": t}})
        })
        .collect();
    let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 100, "height": 100, "elements": elements})).unwrap();
    let repairs = l.clamp();
    let block = |id| match &l.element(id).unwrap().kind {
        ElementKind::Text { valign, line_spacing, case, .. } => (*valign, *line_spacing, *case),
        k => panic!("{k:?}"),
    };
    use {TextCase as C, TextVAlign as V};
    let want = [
        (2, (V::Top, 3.0, C::None)),
        (3, (V::Top, 0.5, C::None)),
        (4, (V::Top, 1.0, C::None)),
        (5, (V::Top, 1.0, C::None)),
        (6, (V::Top, 1.0, C::None)),
        (7, (V::Top, 1.0, C::None)),
        (8, (V::Top, 1.0, C::None)),
        (9, (V::Top, 1.0, C::None)),
        (10, (V::Middle, 2.0, C::Upper)),
        (11, (V::Top, 1.0, C::None)),
        (12, (V::Middle, 3.0, C::None)),
    ];
    for (id, b) in want {
        assert_eq!(block(id), b, "{id}");
    }
    assert_eq!((repairs.elements_adjusted, repairs.elements_cut), (8, 0));
    // Repaired to the defaults, they save nothing; no marker is ever written.
    let saved = serde_json::to_string(&l).unwrap();
    assert!(!saved.contains("sideways") && !saved.contains("title") && saved.matches("\"valign\"").count() == 2, "{saved}");
}

#[test]
fn scale_bars_without_details_save_as_before() {
    // As main writes a plain bar: colour and fill always, nothing new.
    let plain =
        r#"{"ScaleBar":{"frame":2,"units":"Auto","divisions":4,"style":"Alternating","color":[34,34,34,255],"fill":[255,255,255,255]}}"#;
    let bar: ElementKind = serde_json::from_str(plain).unwrap();
    assert_eq!(serde_json::to_string(&bar).unwrap(), plain);
    assert_eq!(bar, ElementKind::scale_bar(2));
    assert!(!bar.scale_bar_uses_details());
    let ElementKind::ScaleBar {
        subdivisions,
        divisions_before_zero,
        label_position,
        unit_label,
        unit_label_position,
        decimals,
        text_size,
        fit,
        ..
    } = &bar
    else {
        panic!("a scale bar")
    };
    assert_eq!((*subdivisions, *divisions_before_zero, *decimals, *text_size), (0, 0, None, SCALE_BAR_TEXT_PT));
    assert_eq!(
        (*label_position, unit_label.clone(), *unit_label_position, *fit),
        (ScaleLabelPosition::Above, None, UnitLabelPosition::AfterLabels, ScaleBarFit::AdjustDivisionValue)
    );
    // Every setting, saved under its own key and read back equal.
    let mut all = bar.clone();
    if let ElementKind::ScaleBar {
        subdivisions,
        divisions_before_zero,
        label_position,
        unit_label,
        unit_label_position,
        decimals,
        text_size,
        fit,
        ..
    } = &mut all
    {
        (*subdivisions, *divisions_before_zero, *label_position) = (4, 1, ScaleLabelPosition::Below);
        (*unit_label, *unit_label_position) = (Some("Kilometres".into()), UnitLabelPosition::AfterBar);
        (*decimals, *text_size, *fit) = (Some(2), 10.5, ScaleBarFit::AdjustWidth);
    }
    assert!(all.scale_bar_uses_details());
    // Its text size alone is no detail: the text size capability covers it.
    let mut sized = bar.clone();
    if let ElementKind::ScaleBar { text_size, .. } = &mut sized {
        *text_size = 16.0;
    }
    assert!(!sized.scale_bar_uses_details() && sized.has_custom_text_size());
    let s = serde_json::to_string(&all).unwrap();
    // The middle fit saves as the camelCase of its variant.
    let mut middle = all.clone();
    if let ElementKind::ScaleBar { fit, .. } = &mut middle {
        *fit = ScaleBarFit::AdjustDivision;
    }
    assert!(serde_json::to_string(&middle).unwrap().contains(r#""fit":"adjustDivision""#));
    assert!(
        s.starts_with(
            r#"{"ScaleBar":{"frame":2,"units":"Auto","divisions":4,"style":"Alternating","color":[34,34,34,255],"fill":[255,255,255,255],"#
        ),
        "{s}"
    );
    for part in [
        r#""subdivisions":4"#,
        r#""divisions_before_zero":1"#,
        r#""label_position":"below""#,
        r#""unit_label":"Kilometres""#,
        r#""unit_label_position":"afterBar""#,
        r#""decimals":2"#,
        r#""text_size":10.5"#,
        r#""fit":"adjustWidth""#,
    ] {
        assert!(s.contains(part), "{part} in {s}");
    }
    assert_eq!(serde_json::from_str::<ElementKind>(&s).unwrap(), all);
    // An empty unit label is a setting too: it prints none.
    let mut blank = bar.clone();
    if let ElementKind::ScaleBar { unit_label, .. } = &mut blank {
        *unit_label = Some(String::new());
    }
    assert!(blank.scale_bar_uses_details());
    assert!(serde_json::to_string(&blank).unwrap().contains(r#""unit_label":"""#));
    // Fixed at no decimals is a setting too, apart from auto: its thousands are set apart.
    let mut whole = bar.clone();
    if let ElementKind::ScaleBar { decimals, .. } = &mut whole {
        *decimals = Some(0);
    }
    assert!(whole.scale_bar_uses_details());
    assert!(serde_json::to_string(&whole).unwrap().contains(r#""decimals":0"#));
    // A loaded layout's out-of-range values are brought into range, and said.
    let text = format!(
        r#"{{"name":"x","width":200,"height":100,"elements":[
            {{"id":1,"name":"a","x":0,"y":0,"w":10,"h":10,"kind":{{"MapFrame":{{"map":"m","center":{{"x":0,"y":0}},"scale":1000}}}}}},
            {{"id":2,"name":"b","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"subdivisions":99,"divisions_before_zero":9,"decimals":9,"text_size":1e9,"unit_label":"{}"}}}}}},
            {{"id":3,"name":"c","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"text_size":-4,"unit_label":"a\r\nb\rc\nd"}}}}}},
            {{"id":4,"name":"d","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"subdivisions":1}}}}}},
            {{"id":5,"name":"e","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"decimals":300}}}}}},
            {{"id":6,"name":"f","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"decimals":-1}}}}}},
            {{"id":7,"name":"g","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"decimals":2.5}}}}}},
            {{"id":8,"name":"h","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"decimals":" Auto "}}}}}},
            {{"id":9,"name":"i","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"decimals":"two"}}}}}},
            {{"id":10,"name":"j","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"decimals":[2]}}}}}},
            {{"id":11,"name":"k","x":0,"y":0,"w":10,"h":10,"kind":{{"ScaleBar":{{"frame":1,"divisions":10,"divisions_before_zero":2}}}}}}]}}"#,
        "x".repeat(150)
    );
    let mut l: Layout = serde_json::from_str(&text).unwrap();
    let repairs = l.clamp();
    let got = |id| match l.element(id).map(|e| &e.kind) {
        Some(ElementKind::ScaleBar { subdivisions, divisions_before_zero, decimals, text_size, unit_label, .. }) => {
            (*subdivisions, *divisions_before_zero, *decimals, *text_size, unit_label.clone().unwrap_or_default())
        }
        _ => (0, 0, None, 0.0, String::new()),
    };
    assert_eq!(
        got(2),
        (
            MAX_SCALE_SUBDIVISIONS,
            MAX_SCALE_BEFORE_ZERO,
            Some(MAX_SCALE_DECIMALS as u8),
            *LAYOUT_TEXT_SIZE.end(),
            "x".repeat(MAX_UNIT_LABEL_CHARS)
        )
    );
    assert_eq!(got(3), (0, 0, None, *LAYOUT_TEXT_SIZE.start(), "a b c d".to_string()));
    // One subdivision is the division whole: it loads as none, quietly, and asks for no details.
    assert_eq!(got(4), (0, 0, None, SCALE_BAR_TEXT_PT, String::new()));
    assert!(l.element(4).is_some_and(|e| !e.kind.scale_bar_uses_details()));
    // A count past 255 loads too (it would not fit a byte) and ends at the most, said.
    assert_eq!(got(5), (0, 0, Some(MAX_SCALE_DECIMALS as u8), SCALE_BAR_TEXT_PT, String::new()));
    // A negative or fractional count is no count: it goes back to automatic, and is said too.
    assert_eq!(got(6), (0, 0, None, SCALE_BAR_TEXT_PT, String::new()));
    assert_eq!(got(7), (0, 0, None, SCALE_BAR_TEXT_PT, String::new()));
    // Any JSON kind loads: the word "auto" is automatic and no repair; other words and lists
    // are no count, so they go back to automatic and are said too.
    for id in [8, 9, 10] {
        assert_eq!(got(id), (0, 0, None, SCALE_BAR_TEXT_PT, String::new()), "{id}");
    }
    // Ten divisions with two before zero are more than the ten a bar draws: the ones before zero
    // give way, and it is said.
    assert_eq!(got(11), (0, 0, None, SCALE_BAR_TEXT_PT, String::new()));
    assert!(matches!(l.element(11).map(|e| &e.kind), Some(ElementKind::ScaleBar { divisions: 10, .. })));
    assert_eq!((repairs.elements_adjusted, repairs.elements_cut), (8, 1));
    for v in ScaleLabelPosition::ALL {
        assert_eq!(ScaleLabelPosition::from_name(&format!(" {} ", v.code().to_uppercase())), Some(v));
    }
    for v in UnitLabelPosition::ALL {
        assert_eq!(UnitLabelPosition::from_name(v.code()), Some(v));
    }
    for v in ScaleBarFit::ALL {
        assert_eq!(ScaleBarFit::from_name(v.code()), Some(v));
    }
    assert_eq!(ScaleBarFit::from_name("manual"), None);
}

/// A legend's own layer order (#3279) saves only when set; a hand-edited file's keeps one entry a
/// name and stays in range, what is cut being counted.
#[test]
fn a_legends_layer_order_saves_only_when_set_and_loads_into_range() {
    use serde_json::json;
    let plain = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false}}"#;
    let set = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false,"layer_order":["b","a"]}}"#;
    for text in [plain, set] {
        let k: ElementKind = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_string(&k).unwrap(), text);
    }
    let load = |given: &[String]| {
        let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
            "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
        let legend = json!({"id": 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50,
            "kind": {"Legend": {"frame": 1, "title": "L", "all_classes": false, "hide_other": false, "layer_order": given}}});
        let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": [frame, legend]})).unwrap();
        let repairs = l.clamp();
        let saved = serde_json::to_value(&l.element(2).unwrap().kind).unwrap()["Legend"]["layer_order"].clone();
        (saved, repairs.elements_adjusted, repairs.elements_cut)
    };
    let names = |n: &[&str]| n.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    assert_eq!(load(&names(&["B", "a"])), (json!(["B", "a"]), 0, 0));
    // One entry a name, in any case: the first stays, and the other is cut.
    assert_eq!(load(&names(&["B", "a", "b"])), (json!(["B", "a"]), 1, 1));
    let many: Vec<String> = (0..=MAX_LEGEND_EXCLUDED).map(|i| format!("l{i}")).collect();
    let (saved, _, cut) = load(&many);
    assert_eq!((saved.as_array().unwrap().len(), cut), (MAX_LEGEND_EXCLUDED, 1));
}

/// The layers a legend starts its columns at (#3445) save only when set; a hand-edited file's keep
/// one entry a name and no more than the columns after the first, what is cut being counted, and
/// its own columns stay as they were.
#[test]
fn a_legends_column_breaks_save_only_when_set_and_load_into_range() {
    use serde_json::json;
    let set = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false,"column_breaks":["b","a"],"columns":3}}"#;
    let k: ElementKind = serde_json::from_str(set).unwrap();
    assert_eq!(serde_json::to_string(&k).unwrap(), set);
    let load = |given: &[&str]| {
        let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
            "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
        let legend = json!({"id": 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50,
            "kind": {"Legend": {"frame": 1, "title": "L", "all_classes": false, "hide_other": false, "column_breaks": given}}});
        let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": [frame, legend]})).unwrap();
        let repairs = l.clamp();
        let saved = serde_json::to_value(&l.element(2).unwrap().kind).unwrap()["Legend"]["column_breaks"].clone();
        (saved, repairs.elements_adjusted, repairs.elements_cut)
    };
    assert_eq!(load(&["B", "a", "b"]), (json!(["B", "a"]), 1, 1));
    assert_eq!(load(&["a", "b", "c", "d", "e", "f", "g"]), (json!(["a", "b", "c", "d", "e"]), 1, 1));
}

/// A legend's one row (#3487) saves only when on; a hand-edited file's columns beside it are
/// dropped, as the commands refuse them, and counted.
#[test]
fn a_legends_one_row_saves_only_when_on_and_drops_the_columns_beside_it() {
    use serde_json::json;
    let set = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false,"one_row":true}}"#;
    let k: ElementKind = serde_json::from_str(set).unwrap();
    assert_eq!(serde_json::to_string(&k).unwrap(), set);
    let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
        "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
    let legend = json!({"id": 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50, "kind": {"Legend": {"frame": 1, "title": "L",
        "all_classes": false, "hide_other": false, "one_row": true, "columns": 4, "column_breaks": ["a"], "fit": "adjustColumnsAndSize"}}});
    let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": [frame, legend]})).unwrap();
    let repairs = l.clamp();
    let saved = serde_json::to_value(&l.element(2).unwrap().kind).unwrap()["Legend"].clone();
    assert_eq!(saved["columns"], serde_json::Value::Null);
    assert_eq!(saved["column_breaks"], serde_json::Value::Null);
    assert_eq!(saved["fit"], json!("adjustSize"));
    assert_eq!(repairs.elements_adjusted, 1);
}

/// A legend's class labels (#3187) save only when set; a hand-edited file's are brought into
/// range and counted, and never fail the read.
#[test]
fn legend_class_labels_save_only_when_set_and_load_into_range() {
    use serde_json::json;
    let plain = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false}}"#;
    let set = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false,"class_labels":{"a":{"x":"X"}}}}"#;
    for (text, labelled) in [(plain, false), (set, true)] {
        let k: ElementKind = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_string(&k).unwrap(), text);
        assert_eq!(k.legend_labels_classes(), labelled);
    }
    let long = "x".repeat(MAX_LEGEND_LABEL_CHARS + 1);
    let many: serde_json::Map<String, serde_json::Value> = (0..=MAX_LEGEND_LABELS).map(|i| (format!("c{i:05}"), json!("t"))).collect();
    // (what the file holds, what is kept, adjusted, cut: a cut element counts as adjusted too)
    let cases = [
        (json!(7), json!(null), 1, 0),
        (json!(["a"]), json!(null), 1, 0),
        (json!({"a": "X"}), json!(null), 1, 0),
        (json!({"a": {"x": 3, "y": "Y"}}), json!({"a": {"y": "Y"}}), 1, 0),
        (json!(null), json!(null), 0, 0),
        // Blank texts and layers left with none only mean the layer's own labels.
        (json!({"a": {"x": " "}, "b": {}}), json!(null), 1, 0),
        (json!({"A": {"x": "X"}, "a": {"y": "Y"}}), json!({"A": {"x": "X"}}), 1, 1),
        (json!({"a": {"x": long}}), json!({"a": {"x": "x".repeat(MAX_LEGEND_LABEL_CHARS)}}), 1, 1),
        // A text blank once cut is no text: the layer's own label shows.
        (json!({"a": {"x": format!("{}X", " ".repeat(MAX_LEGEND_LABEL_CHARS))}}), json!(null), 1, 1),
    ];
    let load = |given: &serde_json::Value| {
        let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
            "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
        let legend = json!({"id": 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50,
            "kind": {"Legend": {"frame": 1, "title": "L", "all_classes": false, "hide_other": false, "class_labels": given}}});
        let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": [frame, legend]})).unwrap();
        let repairs = l.clamp();
        let saved = serde_json::to_value(&l.element(2).unwrap().kind).unwrap()["Legend"]["class_labels"].clone();
        (saved, repairs.elements_adjusted, repairs.elements_cut)
    };
    for (given, kept, adjusted, cut) in cases {
        assert_eq!(load(&given), (kept, adjusted, cut), "{given}");
    }
    let (saved, _, cut) = load(&json!({"a": many}));
    assert_eq!((saved["a"].as_object().unwrap().len(), cut), (MAX_LEGEND_LABELS, 1));
}

/// A profile beside its frame (#2863 part 2): its box is the frame's side, which it takes back after
/// the frame moves or is resized, a box asked of it read as its gap and thickness; saved with only
/// what isn't its default, read back as saved; a hostile file's brought into range and counted,
/// and one saved elsewhere than its frame's side put back there.
#[test]
fn a_profile_keeps_to_its_frames_side() {
    let frame = (30.0, 34.0, 186.0, 112.0);
    for (side, rect) in [
        (ProfileSide::Bottom, (30.0, 149.0, 186.0, 30.0)),
        (ProfileSide::Top, (30.0, 1.0, 186.0, 30.0)),
        (ProfileSide::Right, (219.0, 34.0, 30.0, 112.0)),
        (ProfileSide::Left, (-3.0, 34.0, 30.0, 112.0)),
    ] {
        let mut p = Profile::new(1, "A".into(), "DEM".into(), side);
        assert_eq!(p.rect(frame), rect, "{side:?}");
        // Dragged off along the frame, 5 mm further from it and 4 mm thicker: only the gap and
        // thickness follow.
        let (x, y, w, h) = rect;
        let moved = match side {
            ProfileSide::Bottom => (x + 40.0, y + 5.0, w, h + 4.0),
            ProfileSide::Top => (x + 40.0, y - 9.0, w, h + 4.0),
            ProfileSide::Right => (x + 5.0, y + 40.0, w + 4.0, h),
            ProfileSide::Left => (x - 9.0, y + 40.0, w + 4.0, h),
        };
        assert!(!p.take_rect(frame, moved));
        assert_eq!((p.gap, p.thickness), (8.0, 34.0), "{side:?}");
        // Into the frame, or too thin: held.
        assert!(p.take_rect(frame, if side.is_horizontal() { (x, 60.0, w, 2.0) } else { (100.0, y, 2.0, h) }));
        assert_eq!((p.gap, p.thickness), (PROFILE_GAPS.0, PROFILE_THICKNESSES.0), "{side:?}");
        // At a limit already, given back its own box off a frame whose edges aren't round: nothing held.
        let odd = (30.1, 0.1, 186.3, 112.7);
        for gap in [PROFILE_GAPS.0, PROFILE_GAPS.1] {
            p.gap = gap;
            assert!(!p.take_rect(odd, p.rect(odd)), "{side:?} at gap {gap}");
        }
    }
    assert!(ProfileSide::Bottom.suits(&SectionLine::Horizontal(Coord::new(0.0, 0.0))));
    assert!(!ProfileSide::Left.suits(&SectionLine::Horizontal(Coord::new(0.0, 0.0))));
    assert_eq!(ProfileSide::default_for(&SectionLine::Vertical(Coord::new(0.0, 0.0))), ProfileSide::Right);
    // On the page, it follows its frame.
    let mut l = Layout::new("L", 297.0, 210.0);
    let f = l.add(
        "Map",
        frame,
        ElementKind::MapFrame {
            map: "M".into(),
            center: Coord::new(0.0, 0.0),
            scale: 1e6,
            shape: FrameShape::Rectangle,
            grid: None,
            grids: Vec::new(),
            sections: vec![Section::new("A".into(), SectionLine::Horizontal(Coord::new(0.0, 0.0)))],
            extent_of: None,
            extent_color: INDICATOR_COLOR,
            extent_width: INDICATOR_WIDTH,
            extent_fill: None,
            more_extents: Vec::new(),
            extent_numbers: false,
            hide_graticule: false,
            theme: None,
            border_color: FRAME_BORDER_COLOR,
            border_width: FRAME_BORDER_WIDTH,
            bearing: 0.0,
            pitch: 0.0,
        },
    );
    let p = Profile::new(f, "A".into(), "DEM".into(), ProfileSide::Bottom);
    let id = l.add("Profile", p.rect(frame), ElementKind::Profile(p));
    if let Some(e) = l.element_mut(f) {
        (e.x, e.y, e.w) = (10.0, 20.0, 150.0);
    }
    assert_eq!(l.fit_profiles(), 1);
    let e = l.element(id).unwrap();
    assert_eq!((e.x, e.y, e.w, e.h), (10.0, 135.0, 150.0, 30.0));
    assert_eq!(l.fit_profiles(), 0, "already beside it");
    // Saved with only what isn't its default; read back as saved; a repaired one needs nothing more.
    let text = serde_json::to_string(&l).unwrap();
    let value: serde_json::Value = serde_json::from_str(&text).unwrap();
    let saved = value["elements"].as_array().unwrap().iter().find_map(|e| e["kind"]["Profile"].as_object()).unwrap();
    for left_out in ["band", "min", "max", "units", "guides", "color", "title", "unit"] {
        assert!(!saved.contains_key(left_out), "{left_out} in {saved:?}");
    }
    assert!(saved.contains_key("section"), "the profile's own object: {saved:?}");
    let back: Layout = serde_json::from_str(&text).unwrap();
    assert_eq!(back, l);
    assert!(l.clamp().is_empty());
    // A hostile file: out of range, a text too long, saved away from its frame.
    let hostile = text
        .replace("\"gap\":3.0", "\"gap\":-1e9")
        .replace("\"line_width\":1.0", "\"line_width\":1e9,\"band\":0,\"title\":\"x\\ny\",\"unit\":\"%UNIT%\"")
        .replace("\"y\":135.0", "\"y\":0.0")
        .replace("%UNIT%", &"m".repeat(MAX_PROFILE_TEXT + 5));
    let mut l: Layout = serde_json::from_str(&hostile).unwrap_or_else(|e| panic!("{e}: {hostile}"));
    let repairs = l.clamp();
    assert_eq!((repairs.elements_adjusted, repairs.elements_cut), (1, 1), "{repairs:?}");
    let e = l.element(id).unwrap();
    let ElementKind::Profile(p) = &e.kind else { panic!("a profile") };
    assert_eq!((p.gap, p.line_width, p.band), (PROFILE_GAPS.0, PROFILE_LINE_WIDTHS.1, 1));
    assert_eq!((p.title.as_str(), p.unit.chars().count()), ("x y", MAX_PROFILE_TEXT));
    assert_eq!((e.x, e.y), (10.0, 132.0), "beside its frame again");
    assert!(l.clamp().is_empty(), "a repaired profile needs nothing more");
    // A value axis whose ends cross is the samples' own again, counted.
    let crossed = text.replace("\"line_width\":1.0", "\"line_width\":1.0,\"min\":900.0,\"max\":900.0");
    let mut l: Layout = serde_json::from_str(&crossed).unwrap_or_else(|e| panic!("{e}: {crossed}"));
    assert_eq!(l.clamp().elements_adjusted, 1);
    let ElementKind::Profile(p) = &l.element(id).unwrap().kind else { panic!("a profile") };
    assert_eq!((p.min, p.max), (None, None));
    // Beside a frame at the page's limit it lies past it, and that is no repair, however often read.
    if let Some(e) = l.element_mut(f) {
        (e.y, e.h) = (5000.0, 100.0);
    }
    assert_eq!(l.fit_profiles(), 1);
    assert!(l.clamp().is_empty() && l.element(id).is_some_and(|e| e.y == 5103.0));
    // Its frame removed, it goes with it.
    assert!(l.remove(f) && l.element(id).is_none());
}

/// A file's colorbar label size and decimals out of range are brought into it and counted as one
/// adjusted element; ones in range, or the automatic decimals, are counted as none (#3437).
#[test]
fn a_colorbars_label_size_and_decimals_out_of_range_are_counted() {
    for (size, decimals, kept, adjusted) in [
        (12.0, serde_json::json!(2), (12.0, Some(2)), 0),
        (8.0, serde_json::json!("auto"), (8.0, None), 0),
        (500.0, serde_json::json!(2), (100.0, Some(2)), 1),
        (12.0, serde_json::json!(40), (12.0, Some(MAX_COLORBAR_DECIMALS)), 1),
        (12.0, serde_json::json!(-1), (12.0, None), 1),
    ] {
        let kind = serde_json::json!({"Colorbar": {"frame": 1, "text_size": size, "decimals": decimals}});
        let mut l = Layout::new("Page", 120.0, 90.0);
        l.add(
            "Frame",
            (0.0, 0.0, 50.0, 50.0),
            serde_json::from_value(serde_json::json!({"MapFrame":{"map":"m", "center":{"x":0,"y":0}, "scale":1000000}})).unwrap(),
        );
        let id = l.add("Colorbar", (60.0, 10.0, 40.0, 15.0), serde_json::from_value(kind).unwrap());
        let repairs = l.clamp();
        let Some(ElementKind::Colorbar { text_size, decimals: d, .. }) = l.element(id).map(|e| &e.kind) else { panic!("a colorbar") };
        assert_eq!(((*text_size, *d), repairs.elements_adjusted), (kept, adjusted), "{size} {decimals}");
    }
}

/// The rows a table lists: the layer's first, a field's order either way with equal values as the
/// layer holds them, the selected ones alone, and never more than asked (#3409).
#[test]
fn a_table_lists_rows_sorted_and_selected() {
    let mut layer = crate::Layer::new(1, places());
    let order = |layer: &crate::Layer, sort: Option<&str>, descending, selected_only, limit| {
        table_listing(layer, TableRows { sort, descending, selected_only, shown: None }, &Env::default()).first(limit)
    };
    assert_eq!(order(&layer, None, false, false, 3), [0, 1, 2]);
    assert_eq!(order(&layer, None, true, false, 20), [0, 1, 2, 3, 4, 5, 6], "no field to turn round");
    // The missing number first going up, last going down.
    assert_eq!(order(&layer, Some("people"), false, false, 20), [4, 6, 5, 2, 1, 3, 0]);
    assert_eq!(order(&layer, Some("people"), true, false, 20), [0, 3, 1, 2, 5, 6, 4]);
    assert_eq!(order(&layer, Some("people"), true, false, 2), [0, 3]);
    assert_eq!(order(&layer, Some("people"), false, false, 3), [4, 6, 5]);
    assert!(order(&layer, Some("people"), false, false, 0).is_empty());
    // Equal values in the layer's order, either way.
    assert_eq!(order(&layer, Some("region"), false, false, 20), [5, 3, 0, 2, 1, 4, 6]);
    assert_eq!(order(&layer, Some("region"), true, false, 20), [6, 1, 4, 0, 2, 3, 5]);
    // A field the layer hasn't, or spelled another way, leaves the layer's order.
    assert_eq!(order(&layer, Some("gone"), true, false, 3), [0, 1, 2]);
    assert_eq!(order(&layer, Some("PEOPLE"), false, false, 3), [0, 1, 2]);
    let selected = TableRows { selected_only: true, ..TableRows::default() };
    assert!(order(&layer, None, false, true, 20).is_empty() && table_listing(&layer, selected, &Env::default()).count() == 0);
    // Each once, in the layer's order, and none past its last row.
    layer.selection = vec![6, 0, 3, 0, 99];
    assert_eq!(table_listing(&layer, selected, &Env::default()).count(), 3);
    assert_eq!(order(&layer, None, false, true, 20), [0, 3, 6]);
    assert_eq!(order(&layer, None, false, true, 2), [0, 3]);
    assert_eq!(order(&layer, Some("people"), false, true, 20), [6, 3, 0]);
    assert_eq!(order(&layer, Some("people"), true, true, 2), [0, 3]);
    assert_eq!(table_listing(&layer, TableRows::default(), &Env::default()).count(), 7);
    layer.dataset.features.truncate_rows(0);
    assert!(order(&layer, Some("people"), false, false, 500).is_empty());
}

/// A table's rows and a chart's bars are those the definition query keeps in the page it is read
/// on (#3478); a query that doesn't read keeps every row.
#[test]
fn a_table_and_a_chart_read_the_definition_query_on_the_page() {
    let mut layer = crate::Layer::new(1, places());
    layer.selection = vec![0, 1, 2];
    let page = |number| Env {
        page: Some(std::sync::Arc::new(rustgis_data::query::SeriesPage { feature_id: 1, name: String::new(), number })),
        ..Env::default()
    };
    let rows = |layer: &crate::Layer, env: &Env, selected_only, sort| {
        let listing = table_listing(layer, TableRows { sort, descending: false, selected_only, shown: None }, env);
        (listing.count(), listing.first(20))
    };
    let chart: ElementKind = serde_json::from_value(
        serde_json::json!({"Chart": {"frame": 1, "layer": "t", "field": "people", "label": "name", "order": "layer"}}),
    )
    .unwrap();
    let names =
        |layer: &crate::Layer, env: &Env| chart.chart_data_of(layer, env).unwrap().bars.into_iter().map(|b| b.1).collect::<Vec<_>>();
    layer.definition_query = Some("people > 3 * @page_number".into());
    assert_eq!(rows(&layer, &page(1), false, None), (3, vec![0, 1, 3]));
    assert_eq!(rows(&layer, &page(2), false, None), (2, vec![0, 3]));
    assert_eq!(rows(&layer, &page(1), false, Some("people")), (3, vec![1, 3, 0]));
    assert_eq!(rows(&layer, &page(2), true, None), (1, vec![0]));
    assert_eq!(names(&layer, &page(1)), ["a", "b", "d"]);
    assert_eq!(names(&layer, &page(2)), ["a", "d"]);
    layer.definition_query = Some("people = = 1".into());
    assert_eq!(rows(&layer, &page(1), false, None).0, 7);
    assert_eq!(names(&layer, &page(1)).len(), 6, "every row with a number");
}

/// Text sorts ignoring case, dates by instant, and a number that isn't one with the nulls.
#[test]
fn a_tables_sort_reads_values_as_the_attribute_table_does() {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let sorted = |ty: FieldType, values: Vec<Value>| {
        let mut ds = Dataset::new("t", rustgis_data::GeometryType::Point, vec![Field::new("v", ty)]);
        for v in values {
            ds.push(None, vec![v]);
        }
        let look = TableRows { sort: Some("v"), ..TableRows::default() };
        table_listing(&crate::Layer::new(1, ds), look, &Env::default()).first(10)
    };
    let text = |t: &str| Value::Text(t.into());
    assert_eq!(sorted(FieldType::Text, vec![text("beta"), text("Alpha"), text("gamma")]), [1, 0, 2]);
    let date = |d: &str| Value::Date(rustgis_data::Date::parse(d).unwrap());
    assert_eq!(sorted(FieldType::Date, vec![date("2024-02-01"), date("2023-12-31"), date("2024-01-15")]), [1, 2, 0]);
    let float = Value::Float;
    assert_eq!(sorted(FieldType::Double, vec![float(2.0), float(f64::NAN), float(1.0), Value::Null]), [1, 3, 2, 0]);
}

/// A field holding several kinds of value still lists the first rows of one order, however the
/// layer holds them: empty, yes or no, numbers, dates, then text.
#[test]
fn a_tables_sort_of_mixed_values_does_not_depend_on_the_rows_order() {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let date = Value::Date(rustgis_data::Date::parse("2024-01-15").unwrap());
    let noon = Value::DateTime(rustgis_data::DateTime::parse("2024-01-15T12:00Z").unwrap());
    let text = |t: &str| Value::Text(t.into());
    let float = Value::Float;
    // Infinities and the floats whose text is "inf" among them, zero twice, and a negative one.
    let ordered = [
        Value::Null,
        Value::Bool(false),
        Value::Bool(true),
        float(f64::NEG_INFINITY),
        float(-1e303),
        Value::Int(-5),
        float(-0.5),
        Value::Int(0),
        float(-0.0),
        float(0.5),
        Value::Int(9),
        float(9.5),
        float(1e303),
        float(1e304),
        float(f64::INFINITY),
        date,
        noon,
        text("10a"),
        text("Alpha"),
        text("alpha"),
        text("beta"),
    ];
    // Every rotation of them, forwards and backwards.
    for turn in 0..ordered.len() {
        for back in [false, true] {
            let mut values = ordered.to_vec();
            values.rotate_left(turn);
            if back {
                values.reverse();
            }
            let mut ds = Dataset::new("t", rustgis_data::GeometryType::Point, vec![Field::new("v", FieldType::Text)]);
            for v in &values {
                ds.push(None, vec![v.clone()]);
            }
            let layer = crate::Layer::new(1, ds);
            for descending in [false, true] {
                let mut want = ordered.to_vec();
                if descending {
                    want.reverse();
                }
                for limit in 1..=ordered.len() {
                    let look = TableRows { sort: Some("v"), descending, selected_only: false, shown: None };
                    let listed: Vec<Value> =
                        table_listing(&layer, look, &Env::default()).first(limit).into_iter().map(|row| values[row].clone()).collect();
                    assert_eq!(listed, want[..limit], "turn {turn} back {back} descending {descending}");
                }
            }
        }
    }
}

/// Many rows give the same first ones a whole sort would.
#[test]
fn a_tables_first_rows_of_many_are_the_whole_sorts_first() {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let mut ds = Dataset::new("t", rustgis_data::GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for i in 0..20_000_i64 {
        ds.push(None, vec![Value::Int((i * 7919) % 1009)]);
    }
    let layer = crate::Layer::new(1, ds);
    for descending in [false, true] {
        let mut whole: Vec<usize> = (0..layer.dataset.features.len()).collect();
        whole.sort_by_key(|&row| {
            let n = layer.dataset.value(row, 0).as_f64().unwrap_or_default() as i64;
            (if descending { -n } else { n }, row)
        });
        let look = TableRows { sort: Some("n"), descending, selected_only: false, shown: None };
        assert_eq!(table_listing(&layer, look, &Env::default()).first(500), whole[..500]);
    }
}

/// Counts its looks, and says Cancel from look `from` on (the first is 1).
struct CancelFrom {
    from: usize,
    looked: std::sync::atomic::AtomicUsize,
}

impl rustgis_data::progress::Probe for CancelFrom {
    fn cancelled(&self) -> bool {
        self.looked.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1 >= self.from
    }
    fn begin(&self, _: u64) {}
    fn advance(&self, _: u64) {}
}

/// What `read` returns while Cancel is asked from look `from` on, and how often it looked.
fn cancelled_from<T>(from: usize, read: impl FnOnce() -> T) -> (T, usize) {
    let probe = std::sync::Arc::new(CancelFrom { from, looked: Default::default() });
    let _guard = rustgis_data::progress::install(Some(probe.clone()));
    let out = read();
    (out, probe.looked.load(std::sync::atomic::Ordering::Relaxed))
}

/// A layer of 10,000 rows: a number and a text in each.
fn ten_thousand() -> crate::Layer {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let fields = vec![Field::new("n", FieldType::Integer), Field::new("t", FieldType::Text)];
    let mut ds = Dataset::new("t", rustgis_data::GeometryType::Point, fields);
    for i in 0..10_000_i64 {
        ds.push(None, vec![Value::Int(i), Value::Text(format!("group {}", i % 7))]);
    }
    crate::Layer::new(1, ds)
}

/// A table's rows are read looking at Cancel every few thousand, sorted and selected alike, and
/// the read stops at the first look that says so (#3493).
#[test]
fn a_tables_sort_looks_at_cancel_between_rows() {
    let mut layer = ten_thousand();
    layer.selection = (0..10_000).collect();
    for selected_only in [false, true] {
        let look = TableRows { sort: Some("n"), descending: true, selected_only, shown: None };
        let (rows, looked) = cancelled_from(usize::MAX, || table_listing(&layer, look, &Env::default()).first(3));
        assert_eq!((rows, looked), (vec![9999, 9998, 9997], 3), "selected {selected_only}");
        let (rows, looked) = cancelled_from(1, || table_listing(&layer, look, &Env::default()).first(3));
        assert_eq!((rows, looked), (vec![], 1), "selected {selected_only}");
        let (rows, looked) = cancelled_from(2, || table_listing(&layer, look, &Env::default()).first(3));
        assert_eq!((rows, looked), (vec![4095, 4094, 4093], 2), "selected {selected_only}");
    }
}

/// A chart's rows too, grouped or not, and a cancelled read is no chart (#3493).
#[test]
fn a_charts_read_looks_at_cancel_between_rows() {
    let layer = ten_thousand();
    for group in [None, Some("t")] {
        let chart = chart(serde_json::json!({"field":"n", "label":null, "group":group, "statistic":"sum", "order":"layer"}));
        let (data, looked) = cancelled_from(usize::MAX, || chart.chart_data(&layer.dataset));
        assert_eq!((data.is_some(), looked), (true, 3), "group {group:?}");
        for from in 1..=3 {
            let (data, looked) = cancelled_from(from, || chart.chart_data(&layer.dataset));
            assert_eq!((data.is_none(), looked), (true, from), "group {group:?}, from {from}");
        }
    }
}

/// Text in a table's order reads as it always did: ignoring case, character by character (a final
/// sigma as the character it is), then by case.
#[test]
fn a_tables_sort_of_text_keeps_the_comparators_order() {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let texts = ["", "a", "A", "aB", "Ab", "ab", "İ", "i", "i̇", "ß", "ss", "SS", "ẞ", "ΟΔΟΣ", "οδος", "οδοσ", "Οδός", "Z", "z", "É", "é"];
    let mut ds = Dataset::new("t", rustgis_data::GeometryType::Point, vec![Field::new("v", FieldType::Text)]);
    for t in texts {
        ds.push(None, vec![Value::Text(t.into())]);
    }
    let layer = crate::Layer::new(1, ds);
    for descending in [false, true] {
        let mut want: Vec<usize> = (0..texts.len()).collect();
        want.sort_by(|&a, &b| {
            let by_value = rustgis_data::value::cmp_values(layer.dataset.value(a, 0), layer.dataset.value(b, 0));
            if descending { by_value.reverse() } else { by_value }.then(a.cmp(&b))
        });
        for limit in 1..=texts.len() {
            let look = TableRows { sort: Some("v"), descending, selected_only: false, shown: None };
            assert_eq!(table_listing(&layer, look, &Env::default()).first(limit), want[..limit], "descending {descending} limit {limit}");
        }
    }
}

/// A chart's form (#2860) is left out at bars, read back as written, and the form a chart is drawn
/// in is its own only when it can take it: a treemap grouped and taking a mean, least or greatest
/// is drawn as bars, its form kept so it still tells an older reader it can't draw the chart.
#[test]
fn a_charts_form_is_saved_when_set_and_drawn_only_where_it_adds_up() {
    let plain = chart(serde_json::json!({"field": "people"}));
    assert!(!serde_json::to_string(&plain).unwrap().contains("form"));
    assert_eq!((plain.chart_form(), plain.chart_uses_form(ChartForm::Treemap)), (Some(ChartForm::Bars), false));
    let tree = chart(serde_json::json!({"field": "people", "group": "region", "form": "treemap"}));
    assert_eq!(serde_json::to_value(&tree).unwrap()["Chart"]["form"], "treemap");
    let back: ElementKind = serde_json::from_value(serde_json::to_value(&tree).unwrap()).unwrap();
    assert_eq!(back, tree);
    assert_eq!((tree.chart_form(), tree.chart_uses_form(ChartForm::Treemap)), (Some(ChartForm::Treemap), true));
    assert_eq!(tree.chart_look().map(|l| l.form), Some(ChartForm::Treemap));
    // Its look options for bars aside, a treemap is its own capability.
    assert!(!tree.chart_uses_look_options());
    for (stat, drawn) in [("sum", ChartForm::Treemap), ("count", ChartForm::Treemap), ("mean", ChartForm::Bars), ("min", ChartForm::Bars)] {
        let c = chart(serde_json::json!({"field": "people", "group": "region", "statistic": stat, "form": "treemap"}));
        assert_eq!((c.chart_form(), c.chart_uses_form(ChartForm::Treemap)), (Some(drawn), true), "{stat}");
    }
    // A bar per feature is each feature's own value, which adds up whatever the statistic says.
    let ungrouped = chart(serde_json::json!({"field": "people", "statistic": "mean", "form": "treemap"}));
    assert_eq!(ungrouped.chart_form(), Some(ChartForm::Treemap));
    assert!(chart_form_refusal(ChartForm::Treemap, Some("region"), StatKind::Mean, None).is_some());
    assert!(chart_form_refusal(ChartForm::Bars, Some("region"), StatKind::Mean, None).is_none());
    assert_eq!(ChartForm::from_code(" Treemap "), Some(ChartForm::Treemap));
    assert_eq!(ChartForm::from_code("pie"), None);
    assert_eq!((ChartForm::Bars.capability(), ChartForm::Treemap.capability()), (None, Some("layout-chart-treemap")));
    // A form a newer RustGIS draws can't be read as one of these.
    assert!(
        serde_json::from_value::<ElementKind>(serde_json::json!({"Chart": {"frame": 1, "layer": "t", "field": "people", "form": "pie"}}))
            .is_err()
    );
}

/// Places with two numbers each, March and September (#5314): one with only one of them, one with
/// neither.
fn seasons() -> rustgis_data::Dataset {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let fields = ["name", "region", "mar", "sep"]
        .iter()
        .enumerate()
        .map(|(i, n)| Field::new(*n, if i < 2 { FieldType::Text } else { FieldType::Double }))
        .collect();
    let mut ds = Dataset::new("t", rustgis_data::GeometryType::Point, fields);
    let n = |v: Option<f64>| v.map_or(Value::Null, Value::Float);
    for (name, region, mar, sep) in [
        ("a", "N", Some(8.0), Some(4.0)),
        ("b", "N", Some(6.0), Some(5.0)),
        ("c", "S", Some(3.0), None),
        ("d", "S", Some(5.0), Some(7.0)),
        ("e", "E", None, None),
        ("f", "E", None, Some(2.0)),
    ] {
        ds.push(None, vec![Value::Text(name.into()), Value::Text(region.into()), n(mar), n(sep)]);
    }
    ds
}

/// A range (#5314) draws a row per feature with both its values, its second in `ends`; a feature
/// with one of them is counted in `one_end`, one with neither in `no_number`. Grouped, each field
/// takes the statistic, a group with only one of them is counted, and each field's features with
/// no number are counted apart. It gathers nothing in an Other row, and without a second field, or
/// counting, it is drawn as bars.
#[test]
fn a_range_pairs_two_fields_and_counts_rows_with_one_of_them() {
    let ds = seasons();
    let d = chart(serde_json::json!({"field": "mar", "field2": "sep", "label": "name", "form": "range"})).chart_data(&ds).unwrap();
    assert_eq!(bars(&d), [(8.0, "a"), (6.0, "b"), (5.0, "d")]);
    assert_eq!(d.ends, [4.0, 5.0, 7.0]);
    assert_eq!((d.one_end, d.no_number, d.no_number2, d.title.as_str()), (2, 1, 0, "mar and sep"));
    let grouped = chart(serde_json::json!({"field": "mar", "field2": "sep", "group": "region", "statistic": "mean", "form": "range"}));
    let d = grouped.chart_data(&ds).unwrap();
    assert_eq!((bars(&d), d.ends.as_slice()), (vec![(7.0, "N"), (4.0, "S")], [4.5, 7.0].as_slice()));
    assert_eq!((d.one_end, d.no_number, d.no_number2, d.title.as_str()), (1, 2, 2, "Mean of mar and sep by region"));
    // Past its limit, rows are left out, never gathered.
    let d = chart(serde_json::json!({"field": "mar", "field2": "sep", "form": "range", "bars": 1, "other": true})).chart_data(&ds).unwrap();
    assert_eq!((d.bars.len(), d.ends.len(), d.left_out), (1, 1, 2));
    // Drawn as bars: no second values, and its features counted as bars count them.
    for kept in [
        serde_json::json!({"form": "range"}),
        serde_json::json!({"field2": "sep", "group": "region", "statistic": "count", "form": "range"}),
    ] {
        let mut c = serde_json::json!({"field": "mar"});
        c.as_object_mut().unwrap().extend(kept.as_object().unwrap().clone());
        let c = chart(c);
        assert_eq!(c.chart_form(), Some(ChartForm::Bars), "{c:?}");
        let d = c.chart_data(&ds).unwrap();
        assert!(d.ends.is_empty() && d.one_end == 0, "{d:?}");
    }
    // A second field the layer hasn't draws it as bars, and says so.
    let d = chart(serde_json::json!({"field": "mar", "field2": "gone", "form": "range"})).chart_data(&ds).unwrap();
    assert_eq!((d.field2_gone, d.bars.len(), d.ends.len(), d.one_end, d.no_number), (true, 4, 0, 0, 2));
    assert!(!chart(serde_json::json!({"field": "mar", "field2": "sep", "form": "range"})).chart_data(&ds).unwrap().field2_gone);
}

/// Grouped without a second field, a range (#5314) draws each group's least and greatest value,
/// whatever its statistic, naming its ends so; a group with no number has no row. Ordered by
/// difference, the row with the largest gap between its two values comes first, either way round,
/// before its limit cuts the rows; bars kept in that order go largest first.
#[test]
fn a_range_spans_its_groups_and_orders_by_difference() {
    let ds = seasons();
    for (field2, statistic) in [(None, "sum"), (None, "count"), (Some(" "), "mean")] {
        let c = chart(serde_json::json!({"field": "mar", "group": "region", "statistic": statistic, "field2": field2, "form": "range"}));
        let d = c.chart_data(&ds).unwrap();
        assert_eq!((bars(&d), d.ends.as_slice()), (vec![(6.0, "N"), (3.0, "S")], [8.0, 5.0].as_slice()), "{field2:?} {statistic}");
        assert_eq!((d.no_number, d.one_end, d.no_number2, d.field2_gone), (2, 0, 0, false));
        assert_eq!((d.title.as_str(), d.end_names), ("Minimum and maximum of mar by region", ["Minimum", "Maximum"].map(String::from)));
    }
    let by_difference = |more: serde_json::Value| {
        let mut c = serde_json::json!({"field": "mar", "field2": "sep", "label": "name", "form": "range", "order": "difference"});
        c.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        let c = chart(c);
        assert!(c.chart_uses_range(), "an older reader knows no such order");
        c.chart_data(&ds).unwrap()
    };
    let d = by_difference(serde_json::json!({}));
    assert_eq!((bars(&d), d.ends.as_slice()), (vec![(8.0, "a"), (5.0, "d"), (6.0, "b")], [4.0, 7.0, 5.0].as_slice()));
    let d = by_difference(serde_json::json!({"bars": 2}));
    assert_eq!((bars(&d), d.left_out), (vec![(8.0, "a"), (5.0, "d")], 1));
    // Grouped by the mean: N from 7 to 4.5, S from 4 to 7.
    let d = by_difference(serde_json::json!({"group": "region", "statistic": "mean"}));
    assert_eq!(bars(&d), [(4.0, "S"), (7.0, "N")]);
    let d = by_difference(serde_json::json!({"form": "bars"}));
    assert_eq!(bars(&d), [(8.0, "a"), (6.0, "b"), (5.0, "d"), (3.0, "c")]);
    assert_eq!(ChartOrder::from_code("Difference"), Some(ChartOrder::Difference));
}

/// A range (#5314) is its own capability, with its second field and end colours, kept on a chart
/// drawn as bars; left out when none, and read back as written. Its line is light grey and its
/// ends green and orange unless given others, which aren't look options of bars.
#[test]
fn a_ranges_fields_are_saved_when_set_and_its_look_has_its_own_defaults() {
    let plain = chart(serde_json::json!({"field": "mar"}));
    let text = serde_json::to_string(&plain).unwrap();
    assert!(!text.contains("field2") && !text.contains("end_colors"), "{text}");
    assert!(!plain.chart_uses_range());
    let range =
        chart(serde_json::json!({"field": "mar", "field2": "sep", "form": "range", "end_colors": [[17, 34, 51, 255], [68, 85, 102, 255]]}));
    let back: ElementKind = serde_json::from_value(serde_json::to_value(&range).unwrap()).unwrap();
    assert_eq!(back, range);
    // A stored range it can't take, with no second field or grouped by count, is looked at as bars.
    for refused in [
        serde_json::json!({"field": "mar", "form": "range"}),
        serde_json::json!({"field": "mar", "field2": "sep", "form": "range", "group": "region", "statistic": "count"}),
    ] {
        let look = chart(refused).chart_look().unwrap();
        assert_eq!((look.form, look.bar_color), (crate::layout::ChartForm::Bars, crate::layout::CHART_BAR));
    }
    assert!(range.chart_uses_range() && !range.chart_uses_look_options());
    let look = range.chart_look().unwrap();
    assert_eq!((look.form, look.bar_color), (ChartForm::Range, CHART_RANGE_LINE));
    assert_eq!(look.end_colors, [Rgba::from_hex("#112233").unwrap(), Rgba::from_hex("#445566").unwrap()]);
    let own = chart(serde_json::json!({"field": "mar", "field2": "sep", "form": "range"})).chart_look().unwrap();
    assert_eq!(own.end_colors, CHART_RANGE_ENDS);
    assert!(chart(serde_json::json!({"field": "mar", "field2": "sep"})).chart_uses_range());
    assert_eq!((ChartForm::from_code("Range"), ChartForm::Range.capability()), (Some(ChartForm::Range), Some("layout-chart-range")));
    assert!(chart_form_refusal(ChartForm::Range, None, StatKind::Sum, Some(" ")).is_some());
    assert!(chart_form_refusal(ChartForm::Range, Some("region"), StatKind::Max, Some("sep")).is_none());
}

/// A range whose second field is gone from its layer (#5314) is drawn as bars in every way: its
/// stack is read, its given title names its one field, and its colour is the bars' unless given.
#[test]
fn a_range_with_its_second_field_gone_is_drawn_as_bars_in_every_way() {
    use crate::layout::{CHART_BAR, CHART_RANGE_LINE, ChartForm};
    let ds = seasons();
    let stacked = chart(
        serde_json::json!({"field": "mar", "field2": "gone", "form": "range", "group": "region", "statistic": "sum", "stack": "name"}),
    );
    let d = stacked.chart_data(&ds).unwrap();
    assert!(d.field2_gone && !d.stack_gone && d.stretches.iter().any(|s| !s.is_empty()), "{d:?}");
    assert_eq!(d.title, "Sum of mar by region");
    assert_eq!(stacked.chart_drawn_form(&d), Some(ChartForm::Bars));
    assert_eq!(stacked.chart_drawn_look(&d).map(|l| (l.form, l.bar_color)), Some((ChartForm::Bars, CHART_BAR)));
    // With both its fields, a range neither stacks nor names one field.
    let both = chart(
        serde_json::json!({"field": "mar", "field2": "sep", "form": "range", "group": "region", "statistic": "sum", "stack": "name"}),
    );
    let d = both.chart_data(&ds).unwrap();
    assert!(d.stretches.iter().all(|s| s.is_empty()) && d.title == "Sum of mar and sep by region", "{d:?}");
    // A colour given, even the range's grey, is kept.
    let grey = chart(serde_json::json!({"field": "mar", "field2": "gone", "form": "range", "bar_color": [189, 189, 189, 255]}));
    let d = grey.chart_data(&ds).unwrap();
    assert_eq!(grey.chart_drawn_look(&d).map(|l| l.bar_color), Some(CHART_RANGE_LINE));
}

/// Each form names the keys it doesn't read (#2860, #5314), which the commands say and the Format
/// pane hides: a range reads its order, labels and maximum, not an Other row, classes or outline.
#[test]
fn each_chart_form_names_the_keys_it_doesnt_read() {
    use crate::layout::ChartForm;
    assert!(ChartForm::Bars.unread_keys().is_empty());
    let range = ChartForm::Range.unread_keys();
    for read in ["order", "hideLabels", "max", "labelAlign", "orientation"] {
        assert!(!range.contains(&read), "{read}");
    }
    assert_eq!(range, ["other", "mirror", "stack", "classes", "barOutline"]);
    assert!(ChartForm::Treemap.unread_keys().contains(&"max"));
}

/// A range's scale (#5314) starts at its smallest value rounded down, not at zero, and ends at its
/// largest, or at a maximum above that start; a span of nothing still has a length.
#[test]
fn a_ranges_axis_starts_at_its_smallest_value_rounded_down() {
    let (lo, hi) = range_axis(0.31, 0.82, None, None).unwrap();
    assert!((lo - 0.3).abs() < 1e-12 && hi == 0.82, "{lo} {hi}");
    assert_eq!(range_axis(12.0, 20.0, None, None), Some((12.0, 20.0)));
    assert_eq!(range_axis(-3.5, 2.0, None, None), Some((-4.0, 2.0)));
    assert_eq!(range_axis(5.0, 5.0, None, None), Some((5.0, 6.0)));
    assert_eq!(range_axis(0.0, 0.0, None, None), Some((0.0, 1.0)));
    assert_eq!(range_axis(12.0, 20.0, None, Some(50.0)), Some((10.0, 50.0)));
    assert_eq!(range_axis(12.0, 20.0, None, Some(10.0)), Some((12.0, 20.0)));
    assert_eq!(range_axis(f64::NAN, 1.0, None, None), None);
    assert_eq!(range_axis(2.0, 1.0, None, None), None);
    let (lo, hi) = range_axis(-f64::MAX, f64::MAX, None, None).unwrap();
    assert!(lo.is_finite() && lo <= -f64::MAX && hi == f64::MAX, "{lo} {hi}");
}

/// A range's scale (#5314) runs between a minimum and maximum given, any two numbers, wherever its
/// values are, so two charts share one; one alone is taken only on its side of the values, and two
/// the wrong way round not at all.
#[test]
fn a_ranges_axis_runs_between_the_limits_it_takes() {
    let (a, b) = (Some(0.0), Some(1.0));
    assert_eq!(range_axis(0.31, 0.82, a, b), Some((0.0, 1.0)));
    assert_eq!(range_axis(5.0, 9.0, a, b), Some((0.0, 1.0)), "shared, its values past it");
    assert_eq!(range_axis(5.0, 9.0, b, a), range_axis(5.0, 9.0, None, None), "the wrong way round");
    assert_eq!(range_axis(-20.0, -5.0, Some(-30.0), Some(-1.0)), Some((-30.0, -1.0)));
    assert_eq!(range_axis(-20.0, -5.0, None, Some(0.0)), Some((-20.0, 0.0)));
    assert_eq!(range_limits(5.0, 9.0, Some(6.0), None), (Some(6.0), None), "inside its values");
    assert_eq!(range_limits(5.0, 9.0, Some(9.0), None), (None, None));
    assert_eq!(range_limits(5.0, 9.0, None, Some(5.0)), (None, None));
    assert_eq!(range_limits(5.0, 9.0, Some(f64::NAN), Some(7.0)), (None, Some(7.0)));
}

/// A range's key (#5314) names its ends by their fields, or by the names given, a blank one its
/// field's; its own maximum may be any number, bars' only above 0. The names and minimum are kept
/// on bars, need the range's capability and are left out when none; a name past the most characters
/// is cut when a layout is read, where a maximum bars can't draw to is let go without a second field.
#[test]
fn a_ranges_names_and_limits_are_its_own() {
    let ds = seasons();
    let base = serde_json::json!({"field": "mar", "field2": "sep", "form": "range"});
    let with = |more: serde_json::Value| {
        let mut c = base.clone();
        c.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        chart(c)
    };
    let names = |c: &ElementKind| c.chart_data(&ds).unwrap().end_names;
    assert_eq!(names(&with(serde_json::json!({}))), ["mar", "sep"]);
    assert_eq!(names(&with(serde_json::json!({"end_names": ["March", " "]}))), ["March", "sep"]);
    assert_eq!(names(&with(serde_json::json!({"form": "bars", "end_names": ["March", "x"]}))), ["", ""]);
    let limits = |c: &ElementKind| c.chart_look().map(|l| (l.min, l.max)).unwrap();
    assert_eq!(limits(&with(serde_json::json!({"min": -9.0, "max": -1.0}))), (Some(-9.0), Some(-1.0)));
    assert_eq!(limits(&with(serde_json::json!({"min": -9.0, "max": -1.0, "form": "bars"}))), (None, None));
    for own in [serde_json::json!({"field": "mar", "min": 1.0}), serde_json::json!({"field": "mar", "end_names": ["a", "b"]})] {
        assert!(chart(own).chart_uses_range());
    }
    let text = serde_json::to_string(&chart(serde_json::json!({"field": "mar"}))).unwrap();
    assert!(!text.contains("end_names") && !text.contains("\"min\""), "{text}");
    let mut l = Layout::new("Page", 120.0, 90.0);
    let frame = serde_json::json!({"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 1000000}});
    l.add("Frame", (0.0, 0.0, 50.0, 50.0), serde_json::from_value(frame).unwrap());
    let long = "é".repeat(MAX_END_NAME_CHARS + 1);
    let a = l.add("a", (0.0, 0.0, 50.0, 50.0), with(serde_json::json!({"max": -1.0, "end_names": [long, "b"]})));
    let b = l.add("b", (0.0, 0.0, 50.0, 50.0), chart(serde_json::json!({"field": "mar", "max": -1.0})));
    // Grouped, a range needs no second field; with neither (a hand-edited file) it draws bars.
    let grouped =
        l.add("c", (0.0, 0.0, 50.0, 50.0), chart(serde_json::json!({"field": "mar", "group": "region", "form": "range", "max": -1.0})));
    let neither = l.add("d", (0.0, 0.0, 50.0, 50.0), chart(serde_json::json!({"field": "mar", "form": "range", "max": -1.0})));
    l.clamp();
    let kept = |id: u32| match &l.element(id).unwrap().kind {
        ElementKind::Chart { max, end_names, .. } => (*max, end_names.as_ref().map(|n| n[0].chars().count())),
        k => panic!("{k:?}"),
    };
    assert_eq!((kept(a), kept(b)), ((Some(-1.0), Some(MAX_END_NAME_CHARS)), (None, None)));
    assert_eq!((kept(grouped), kept(neither)), ((Some(-1.0), None), (None, None)));
}

/// A treemap always takes its largest values first, so its limit keeps the largest whatever its
/// order says, and stacks nothing: its stack field is kept for bars (#2860).
#[test]
fn a_treemaps_data_is_largest_first_and_unstacked() {
    let ds = places();
    let d = chart(serde_json::json!({"field": "people", "group": "region", "order": "ascending", "bars": 3, "form": "treemap"}))
        .chart_data(&ds)
        .unwrap();
    assert_eq!((bars(&d), d.left_out), (vec![(12.0, "N"), (7.0, "E"), (4.0, "S")], 2));
    let stacked = chart(serde_json::json!({"field": "people", "group": "region", "stack": "name", "form": "treemap"}));
    assert_eq!(stacked.chart_stack(), None);
    let d = stacked.chart_data(&ds).unwrap();
    assert!(d.key.is_empty() && d.stretches.is_empty());
    // Values of zero and below have no area.
    let d = chart(serde_json::json!({"field": "people", "group": "region", "form": "treemap"})).chart_data(&ds).unwrap();
    assert_eq!(d.without_area(), 1);
    let none = ChartData {
        bars: vec![(3.0, "a".into()), (0.0, "b".into()), (-1.0, "c".into()), (f64::NAN, "d".into()), (f64::INFINITY, "e".into())],
        ..ChartData::default()
    };
    assert_eq!(none.without_area(), 4);
    assert_eq!(ChartData::default().without_area(), 0);
}

/// The boxes of a treemap fill its box, each one's area in proportion to its value, the largest at
/// the top left, none for a value without area (#2860).
#[test]
fn a_treemap_squarifies_its_boxes_in_proportion_to_their_values() {
    // The paper's example: 6, 6, 4, 3, 2, 2, 1 in a 6 × 4 box.
    let values = [6.0, 6.0, 4.0, 3.0, 2.0, 2.0, 1.0];
    let boxes = treemap(&values, (0.0, 0.0, 6.0, 4.0));
    let near = |a: f64, b: f64| (a - b).abs() < 1e-9;
    let mut area = 0.0;
    for (v, b) in values.iter().zip(&boxes) {
        let (x, y, w, h) = b.unwrap();
        assert!(near(w * h, *v), "{v}: {w} × {h}");
        assert!(x >= -1e-9 && y >= -1e-9 && x + w <= 6.0 + 1e-9 && y + h <= 4.0 + 1e-9, "{b:?}");
        area += w * h;
    }
    assert!(near(area, 24.0));
    // The first two take the left column, stacked, as in the paper.
    assert_eq!(boxes[0], Some((0.0, 0.0, 3.0, 2.0)));
    assert_eq!(boxes[1], Some((0.0, 2.0, 3.0, 2.0)));
    // No two boxes overlap.
    for (i, a) in boxes.iter().flatten().enumerate() {
        for b in boxes.iter().flatten().skip(i + 1) {
            let apart = a.0 + a.2 <= b.0 + 1e-9 || b.0 + b.2 <= a.0 + 1e-9 || a.1 + a.3 <= b.1 + 1e-9 || b.1 + b.3 <= a.1 + 1e-9;
            assert!(apart, "{a:?} and {b:?}");
        }
    }
    // Values without area have no box, and leave the others the whole box.
    let some = treemap(&[5.0, 0.0, -2.0, f64::NAN, f64::INFINITY, 5.0], (10.0, 20.0, 4.0, 2.0));
    assert_eq!(some.iter().filter(|b| b.is_some()).count(), 2);
    assert_eq!((some[0], some[5]), (Some((10.0, 20.0, 2.0, 2.0)), Some((12.0, 20.0, 2.0, 2.0))));
    // One value fills the box; equal values share it; nothing, or no box, has no boxes.
    assert_eq!(treemap(&[3.0], (1.0, 1.0, 5.0, 2.0)), [Some((1.0, 1.0, 5.0, 2.0))]);
    let equal = treemap(&[1.0; 4], (0.0, 0.0, 2.0, 2.0));
    assert!(equal.iter().all(|b| b.is_some_and(|(_, _, w, h)| near(w * h, 1.0))));
    assert!(treemap(&[], (0.0, 0.0, 2.0, 2.0)).is_empty());
    assert_eq!(treemap(&[0.0, -1.0], (0.0, 0.0, 2.0, 2.0)), [None, None]);
    assert_eq!(treemap(&[1.0], (0.0, 0.0, 0.0, 2.0)), [None]);
    assert_eq!(treemap(&[1.0], (0.0, 0.0, f64::NAN, 2.0)), [None]);
    // Values near the largest number add up without passing it, and a tiny one keeps its box.
    let huge = treemap(&[f64::MAX, f64::MAX, f64::MAX * 1e-300], (0.0, 0.0, 10.0, 10.0));
    assert!(huge.iter().all(Option::is_some), "{huge:?}");
    let (_, _, w, h) = huge[0].unwrap();
    assert!(near(w * h, 50.0), "{w} × {h}");
    // A value so small beside the largest that its part rounds to nothing keeps a box, however
    // thin, and no box is past a number.
    let tiny = treemap(&[1e308, 1e-308, 1e-308], (0.0, 0.0, 10.0, 10.0));
    for b in &tiny {
        let (x, y, w, h) = b.unwrap();
        assert!([x, y, w, h].iter().all(|v| v.is_finite() && *v >= 0.0), "{tiny:?}");
    }
    // The Other bar comes last though it is larger than the bar before it.
    let other = treemap(&[5.0, 1.0, 3.0], (0.0, 0.0, 9.0, 1.0));
    assert!(other.iter().all(|b| b.is_some_and(|(_, _, w, h)| w * h > 0.0)), "{other:?}");
    // A tall box lays its rows across, the largest at the top.
    let tall = treemap(&[2.0, 1.0, 1.0], (0.0, 0.0, 2.0, 4.0));
    assert_eq!(tall[0], Some((0.0, 0.0, 2.0, 2.0)));
}

/// Text on a chart's shape is black on a light fill and white on a dark one, a see-through fill
/// taken over what the page shows under it (#2860).
#[test]
fn a_charts_ink_contrasts_with_its_shape() {
    let chart_ink_on_white = |fill: Rgba| chart_ink_on(fill, Rgba::rgb(0xFF, 0xFF, 0xFF));
    // A faint black over black paper is black: white ink on it.
    assert_eq!(chart_ink_on(Rgba([0, 0, 0, 64]), Rgba::rgb(0, 0, 0)), Rgba::rgb(0xFF, 0xFF, 0xFF));
    // An opaque fill is read alone, whatever is behind it.
    assert_eq!(chart_ink_on(Rgba::rgb(0xFF, 0xEB, 0x3B), Rgba::rgb(0, 0, 0)), Rgba::rgb(0, 0, 0));
    let (black, white) = (Rgba::rgb(0, 0, 0), Rgba::rgb(0xFF, 0xFF, 0xFF));
    assert_eq!(chart_ink_on_white(Rgba::rgb(0xFF, 0xFF, 0xFF)), black);
    assert_eq!(chart_ink_on_white(Rgba::rgb(0xFF, 0xEB, 0x3B)), black);
    assert_eq!(chart_ink_on_white(Rgba::rgb(0, 0, 0)), white);
    // The bars' blue is light enough for black, by contrast.
    assert_eq!(chart_ink_on_white(CHART_BAR), black);
    assert_eq!(chart_ink_on_white(Rgba::rgb(0x1F, 0x3A, 0x93)), white);
    assert_eq!(chart_ink_on_white(Rgba::rgb(0x8B, 0x45, 0x13)), white);
    assert_eq!(chart_ink_on_white(Rgba([0, 0, 0, 20])), black);
}

/// A map series' page shows a feature with its margin alone, however small (a parcel isn't lost
/// in a kilometre around it); a lone point, with no size to take a margin of, 0.01° around it.
#[test]
fn a_series_page_shows_a_small_feature_with_its_margin_alone() {
    let parcel = rustgis_geom::Extent::new(7.0, 46.0, 7.002, 46.001);
    let shown = series_extent(&parcel, 0.1);
    assert!((shown.width() - 0.0024).abs() < 1e-12 && (shown.height() - 0.0012).abs() < 1e-12, "{shown:?}");
    let point = rustgis_geom::Extent::new(7.0, 46.0, 7.0, 46.0);
    let shown = series_extent(&point, 0.1);
    assert!((shown.width() - 0.02).abs() < 1e-12 && (shown.height() - 0.02).abs() < 1e-12, "{shown:?}");
}

/// A chart's shares are of every value above zero, those of the bars left out past its limit
/// included (#2860 part 2), so leaving bars out doesn't make the others' larger; gathered in an
/// Other bar, the boxes' shares add up to the whole. A value of zero or below has none, and values
/// near the largest number add up without passing it.
#[test]
fn a_charts_shares_take_in_the_bars_left_out() {
    let ds = places();
    let group = |extra: serde_json::Value| {
        let mut keys = serde_json::json!({"field": "people", "group": "region", "form": "treemap"});
        if let (Some(k), Some(e)) = (keys.as_object_mut(), extra.as_object()) {
            k.extend(e.clone());
        }
        chart(keys).chart_data(&ds).unwrap()
    };
    let all = group(serde_json::json!({}));
    let whole: f64 = all.bars.iter().map(|(v, _)| *v).filter(|v| *v > 0.0).sum();
    let cut = group(serde_json::json!({"bars": 2}));
    assert_eq!(cut.left_out, 3);
    let (first, _) = cut.bars[0];
    assert!(cut.share(first).is_some_and(|s| (s - first / whole).abs() < 1e-12), "{:?}", cut.share(first));
    // Gathered in an Other bar, the same whole: W's sum below zero doesn't take from it.
    let other = group(serde_json::json!({"bars": 3, "other": true}));
    assert!(other.share(first).is_some_and(|s| (s - first / whole).abs() < 1e-12), "{:?}", other.share(first));
    // None for a value without area; values at the largest number halve the whole between them.
    let near = ChartData { bars: vec![(f64::MAX, "a".into()), (f64::MAX, "b".into())], ..Default::default() };
    assert_eq!(near.share(f64::MAX), Some(0.5));
    for v in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(near.share(v), None, "{v}");
    }
    // Left out past the limit at the largest number too: a third each.
    let past = ChartData { whole_parts: 3.0, share_unit: f64::MAX, ..near };
    assert!(past.share(f64::MAX).is_some_and(|s| (s - 1.0 / 3.0).abs() < 1e-12));
    // A share too small for a number is the smallest there is, written as less than the least shown.
    let tiny = ChartData { bars: vec![(1e308, "a".into()), (1e-200, "b".into())], ..Default::default() };
    assert_eq!(tiny.share(1e-200), Some(f64::MIN_POSITIVE));
    assert_eq!(chart_share_text(f64::MIN_POSITIVE, None), "< 0.01%");
}

/// Drawn as parts of a whole, an Other box is its bars' own values above zero (#2860 part 2), as
/// their own boxes would be: a value below zero gathered in it neither takes from its box nor from
/// the whole, and has no area, which is counted. Its share and the others' add up to the whole.
#[test]
fn an_other_box_is_its_bars_values_above_zero() {
    use rustgis_data::{Dataset, Field, FieldType, Value};
    let of = |values: &[f64], form: &str| {
        let mut ds = Dataset::new("t", rustgis_data::GeometryType::None, vec![Field::new("n", FieldType::Double)]);
        for n in values {
            ds.push(None, vec![Value::Float(*n)]);
        }
        chart(serde_json::json!({"field": "n", "form": form, "bars": 2, "other": true})).chart_data(&ds).unwrap()
    };
    let near = |a: Option<f64>, b: f64| a.is_some_and(|a| (a - b).abs() < 1e-12);
    for rest in [-3.0, -5.0] {
        let d = of(&[10.0, 5.0, rest], "treemap");
        assert_eq!(bars(&d), vec![(10.0, ""), (5.0, CHART_OTHER)], "{rest}");
        assert!(near(d.share(10.0), 10.0 / 15.0) && near(d.share(5.0), 5.0 / 15.0), "{rest}");
        assert_eq!((d.without_area(), d.gathered_below_zero, d.gathered_negative), (1, rest, 1), "{rest}");
    }
    // Bars keep the net value.
    assert_eq!(bars(&of(&[10.0, 5.0, -3.0], "bars")), vec![(10.0, ""), (2.0, CHART_OTHER)]);
    // Nothing above zero to gather: no Other box, every bar it would gather counted.
    let d = of(&[10.0, -1.0, -2.0], "treemap");
    assert_eq!((bars(&d), d.without_area(), d.gathered_below_zero), (vec![(10.0, "")], 2, 0.0));
}

/// A share is written as a percentage with the chart's decimals (#2860 part 2), and one above
/// zero that would be written as 0 as less than the least one shown.
#[test]
fn a_share_is_written_as_a_percentage() {
    assert_eq!(chart_share_text(0.6, None), "60%");
    assert_eq!(chart_share_text(0.123456, Some(1)), "12.3%");
    assert_eq!(chart_share_text(0.123456, None), "12.35%");
    assert_eq!(chart_share_text(1.0, Some(0)), "100%");
    assert_eq!(chart_share_text(0.0004, Some(1)), "< 0.1%");
    assert_eq!(chart_share_text(0.000_001, None), "< 0.01%");
    assert_eq!(chart_share_text(0.004, Some(0)), "< 1%");
    assert_eq!(chart_share_text(0.0, Some(1)), "0.0%");
}

/// `percent` is read only by a form whose shapes are parts of a whole (#2860 part 2); it is saved
/// only when on, so layouts saved before keep their bytes, and kept on bars.
#[test]
fn percent_is_read_by_a_treemap_and_saved_only_when_on() {
    let on = chart(serde_json::json!({"field": "people", "form": "treemap", "values": true, "percent": true}));
    assert!(on.chart_look().is_some_and(|l| l.percent) && on.chart_uses_percent());
    let bars = chart(serde_json::json!({"field": "people", "values": true, "percent": true}));
    assert!(bars.chart_look().is_some_and(|l| !l.percent) && bars.chart_uses_percent());
    let off = chart(serde_json::json!({"field": "people", "form": "treemap"}));
    assert!(!off.chart_uses_percent());
    assert!(!serde_json::to_string(&off).unwrap().contains("percent"));
    assert!(serde_json::to_string(&on).unwrap().contains("\"percent\":true"));
}

#[test]
fn a_grids_y_step_is_left_out_unless_set() {
    use serde_json::json;
    let plain = serde_json::to_value(Grid::default()).unwrap();
    assert!(plain.get("step_y").is_none(), "{plain}");
    let set = Grid { step_y: Some(2.5), ..Grid::default() };
    let back: Grid = serde_json::from_value(serde_json::to_value(&set).unwrap()).unwrap();
    assert_eq!(back.step_y, Some(2.5));
    // A file saved before reads as the same step both ways.
    let old: Grid = serde_json::from_value(json!({"step": 5.0, "color": [1, 2, 3, 255]})).unwrap();
    assert_eq!(old.step_y, None);
}

/// A legend's hidden classes (#3735) save only when set; a hand-edited file's are brought into
/// range and counted, and never fail the read.
#[test]
fn legend_hidden_classes_save_only_when_set_and_load_into_range() {
    use serde_json::json;
    let plain = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false}}"#;
    let set = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false,"hidden_classes":{"a":["x"]}}}"#;
    for (text, hides) in [(plain, false), (set, true)] {
        let k: ElementKind = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_string(&k).unwrap(), text);
        assert_eq!(k.legend_hides_classes(), hides);
    }
    let many: Vec<String> = (0..=MAX_LEGEND_LABELS).map(|i| format!("c{i:05}")).collect();
    // (what the file holds, what is kept, adjusted, cut: a cut element counts as adjusted too)
    let cases = [
        (json!(7), json!(null), 1, 0),
        (json!({"a": ["x", 3], "b": "y"}), json!({"a": ["x"]}), 1, 0),
        (json!(null), json!(null), 0, 0),
        // A layer left with no class means every class listed.
        (json!({"a": []}), json!(null), 1, 0),
        (json!({"A": ["x"], "a": ["y"]}), json!({"A": ["x"]}), 1, 1),
        // A long class name is kept whole: cut, it would match no class.
        (json!({"a": ["x".repeat(500)]}), json!({"a": ["x".repeat(500)]}), 0, 0),
    ];
    let load = |given: &serde_json::Value| {
        let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
            "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
        let legend = json!({"id": 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50,
            "kind": {"Legend": {"frame": 1, "title": "L", "all_classes": false, "hide_other": false, "hidden_classes": given}}});
        let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": [frame, legend]})).unwrap();
        let repairs = l.clamp();
        let saved = serde_json::to_value(&l.element(2).unwrap().kind).unwrap()["Legend"]["hidden_classes"].clone();
        (saved, repairs.elements_adjusted, repairs.elements_cut)
    };
    for (given, kept, adjusted, cut) in cases {
        assert_eq!(load(&given), (kept, adjusted, cut), "{given}");
    }
    let (saved, _, cut) = load(&json!({"a": many}));
    assert_eq!((saved["a"].as_array().unwrap().len(), cut), (MAX_LEGEND_LABELS, 1));
}

/// A legend's headings (#5196) save only when set; a hand-edited file's are brought into range and
/// counted, and never fail the read; beside them, column breaks and one row go.
#[test]
fn legend_headings_save_only_when_set_and_load_into_range() {
    use serde_json::json;
    let plain = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false}}"#;
    let set = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false,"headings":[{"text":"H","layers":["a"]}]}}"#;
    for (text, headed) in [(plain, false), (set, true)] {
        let k: ElementKind = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_string(&k).unwrap(), text);
        assert_eq!(k.legend_has_headings(), headed);
    }
    let load = |given: serde_json::Value, more: serde_json::Value| {
        let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
            "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
        let mut kind = json!({"frame": 1, "title": "L", "all_classes": false, "hide_other": false, "headings": given});
        kind.as_object_mut().unwrap().extend(more.as_object().cloned().unwrap_or_default());
        let legend = json!({"id": 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50, "kind": {"Legend": kind}});
        let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": [frame, legend]})).unwrap();
        let repairs = l.clamp();
        let saved = serde_json::to_value(&l.element(2).unwrap().kind).unwrap()["Legend"].clone();
        (saved, repairs.elements_adjusted, repairs.elements_cut)
    };
    let many: Vec<serde_json::Value> =
        (0..=MAX_LEGEND_HEADINGS).map(|i| json!({"text": format!("h{i}"), "layers": [format!("l{i}")]})).collect();
    let names: Vec<String> = (0..=MAX_LEGEND_LABELS).map(|i| format!("l{i:05}")).collect();
    // (what the file holds, the headings kept, adjusted, cut: a cut element counts as adjusted too)
    let cases = [
        (json!(7), json!(null), 1, 0),
        (json!(null), json!(null), 0, 0),
        (
            json!([{"text": "A", "layers": ["a", 3], "classes": {"b": ["x"], "c": "y"}}, 5, {"layers": ["z"]}]),
            json!([{"text": "A", "layers": ["a"], "classes": {"b": ["x"]}}]),
            1,
            0,
        ),
        (json!([{"text": "A", "layers": ["a"], "extra": 1}]), json!([{"text": "A", "layers": ["a"]}]), 1, 0),
        (
            json!([{"text": "  ", "layers": ["a"]}, {"text": "B", "layers": ["b"], "classes": {"b": []}}]),
            json!([{"text": "B", "layers": ["b"]}]),
            1,
            1,
        ),
        (
            json!([{"text": "é".repeat(MAX_LEGEND_HEADING_CHARS + 1), "layers": ["a"]}]),
            json!([{"text": "é".repeat(MAX_LEGEND_HEADING_CHARS), "layers": ["a"]}]),
            1,
            1,
        ),
        // Blank once cut to its length, a text goes with its heading; so does a heading naming nothing.
        (json!([{"text": format!("{}X", " ".repeat(MAX_LEGEND_HEADING_CHARS)), "layers": ["a"]}]), json!(null), 1, 1),
        (json!([{"text": "N"}, {"text": "M", "layers": [], "classes": {"b": []}}]), json!(null), 1, 1),
        // Named twice, by one heading or two, a layer or class stays where it is named first.
        (
            json!([{"text": "A", "layers": ["a", "A"], "classes": {"b": ["x", "x"]}}, {"text": "B", "layers": ["a", "c"], "classes": {"B": ["x", "y"]}}]),
            json!([{"text": "A", "layers": ["a"], "classes": {"b": ["x"]}}, {"text": "B", "layers": ["c"], "classes": {"B": ["y"]}}]),
            1,
            1,
        ),
    ];
    for (given, kept, adjusted, cut) in cases {
        let (saved, a, c) = load(given.clone(), json!({}));
        assert_eq!((saved["headings"].clone(), a, c), (kept, adjusted, cut), "{given}");
    }
    let (saved, _, cut) = load(json!(many), json!({}));
    assert_eq!((saved["headings"].as_array().unwrap().len(), cut), (MAX_LEGEND_HEADINGS, 1));
    let (saved, _, cut) = load(json!([{"text": "A", "layers": names}]), json!({}));
    assert_eq!((saved["headings"][0]["layers"].as_array().unwrap().len(), cut), (MAX_LEGEND_LABELS, 1));
    let (saved, adjusted, _) = load(json!([{"text": "A", "layers": ["a"]}]), json!({"one_row": true, "column_breaks": ["a"]}));
    assert_eq!((saved.get("one_row"), saved.get("column_breaks"), adjusted), (None, None, 1));
    // Beside headings, one row goes before it could set the columns and the fit.
    let row = json!({"one_row": true, "columns": 3, "fit": "adjustColumns"});
    let (saved, adjusted, _) = load(json!([{"text": "A", "layers": ["a"]}]), row.clone());
    assert_eq!((saved.get("one_row"), &saved["columns"], &saved["fit"], adjusted), (None, &json!(3), &json!("adjustColumns"), 1));
    // Without headings, one row still sets them.
    let (saved, ..) = load(json!(null), row);
    assert_eq!((&saved["one_row"], saved.get("columns"), saved.get("fit")), (&json!(true), None, None));
}

/// A legend's class details (#5196) save only when set; a hand-edited file's are brought into range
/// and counted, and never fail the read.
#[test]
fn legend_class_details_save_only_when_set_and_load_into_range() {
    use serde_json::json;
    let plain = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false}}"#;
    let titled = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false,"class_details":{"a":{"x":{"title":"T"}}}}}"#;
    let coded = titled.replace("title\":\"T", "code\":\"Q");
    let texted = titled.replace("title\":\"T", "text\":\"t");
    for (text, needs) in [(plain, false), (titled, true), (&coded, true), (&texted, true)] {
        let k: ElementKind = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_string(&k).unwrap(), text);
        assert_eq!(k.legend_details_classes(), needs);
    }
    let load = |given: &serde_json::Value| {
        let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
            "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
        let kind = json!({"frame": 1, "title": "L", "all_classes": false, "hide_other": false, "class_details": given});
        let legend = json!({"id": 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50, "kind": {"Legend": kind}});
        let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": [frame, legend]})).unwrap();
        let repairs = l.clamp();
        let saved = serde_json::to_value(&l.element(2).unwrap().kind).unwrap()["Legend"]["class_details"].clone();
        (saved, repairs.elements_adjusted, repairs.elements_cut)
    };
    let of = |key: &str, chars: usize| json!({"a": {"x": {key: "é".repeat(chars)}}});
    // (what the file holds, the details kept, adjusted, cut: a cut element counts as adjusted too)
    let cases = [
        (json!(7), json!(null), 1, 0),
        (json!(null), json!(null), 0, 0),
        (json!({"a": {"x": {"title": "T"}, "y": 3}, "b": "z"}), json!({"a": {"x": {"title": "T"}}}), 1, 0),
        (json!({"a": {"x": {"code": 5, "title": "T", "extra": "e"}}}), json!({"a": {"x": {"title": "T"}}}), 1, 0),
        (json!({"a": {"x": {"title": " "}}, "b": {"y": {"code": "Q", "text": ""}}}), json!({"b": {"y": {"code": "Q"}}}), 1, 0),
        (json!({"A": {"x": {"code": "1"}}, "a": {"x": {"code": "2"}}}), json!({"A": {"x": {"code": "1"}}}), 1, 1),
        (of("code", 21), of("code", 20), 1, 1),
        (of("title", 201), of("title", 200), 1, 1),
        (of("text", 1001), of("text", 1000), 1, 1),
        (of("text", 1000), of("text", 1000), 0, 0),
    ];
    for (given, kept, adjusted, cut) in cases {
        assert_eq!(load(&given), (kept, adjusted, cut), "{given}");
    }
    let many: serde_json::Map<_, _> = (0..=MAX_LEGEND_LABELS).map(|i| (format!("c{i:05}"), json!({"code": "Q"}))).collect();
    let (saved, _, cut) = load(&json!({"a": many}));
    assert_eq!((saved["a"].as_object().unwrap().len(), cut), (MAX_LEGEND_LABELS, 1));
}

/// A legend's own patches (#3735) save only when set; a hand-edited file's are brought into range
/// and counted, and never fail the read.
#[test]
fn legend_patches_save_only_when_set_and_load_into_range() {
    use serde_json::json;
    let plain = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false}}"#;
    let set = r#"{"Legend":{"frame":1,"title":"L","all_classes":false,"hide_other":false,"patches":{"a":{"layer":{"fill":[140,140,140,255],"width":2.0,"shape":"box"}},"b":{"classes":{"x":{"outline":[255,255,255,255]}}}}}}"#;
    for (text, patched) in [(plain, false), (set, true)] {
        let k: ElementKind = serde_json::from_str(text).unwrap();
        assert_eq!(serde_json::to_string(&k).unwrap(), text);
        assert_eq!(k.legend_has_patches(), patched);
    }
    // (what the file holds, what is kept, adjusted, cut: a cut element counts as adjusted too)
    let cases = [
        (json!(7), json!(null), 1, 0),
        (json!(null), json!(null), 0, 0),
        // What can't be read goes, the rest stays.
        (
            json!({"a": {"layer": {"fill": "#8C8C8C", "outline": 3, "shape": "oval", "dash": 1}}}),
            json!({"a": {"layer": {"fill": [140, 140, 140, 255]}}}),
            1,
            0,
        ),
        (json!({"a": {"layer": {"width": 99}}}), json!({"a": {"layer": {"width": 20.0}}}), 1, 0),
        (json!({"a": {"layer": {"width": -1}}}), json!({"a": {"layer": {"width": 0.0}}}), 1, 0),
        (json!({"a": {"neither": {}}, "b": 3}), json!(null), 1, 0),
        // A patch that changes nothing, and a layer left with none, go.
        (json!({"a": {"layer": {}}}), json!(null), 1, 0),
        (json!({"a": {"classes": {"x": {}}}}), json!(null), 1, 0),
        (json!({"A": {"layer": {"width": 1}}, "a": {"layer": {"width": 2}}}), json!({"A": {"layer": {"width": 1.0}}}), 1, 1),
    ];
    let load = |given: &serde_json::Value| {
        let frame = json!({"id": 1, "name": "f", "x": 0, "y": 0, "w": 100, "h": 100,
            "kind": {"MapFrame": {"map": "M", "center": {"x": 0, "y": 0}, "scale": 1e6}}});
        let legend = json!({"id": 2, "name": "l", "x": 0, "y": 0, "w": 50, "h": 50,
            "kind": {"Legend": {"frame": 1, "title": "L", "all_classes": false, "hide_other": false, "patches": given}}});
        let mut l: Layout = serde_json::from_value(json!({"name": "x", "width": 297, "height": 210, "elements": [frame, legend]})).unwrap();
        let repairs = l.clamp();
        let saved = serde_json::to_value(&l.element(2).unwrap().kind).unwrap()["Legend"]["patches"].clone();
        (saved, repairs.elements_adjusted, repairs.elements_cut)
    };
    for (given, kept, adjusted, cut) in cases {
        assert_eq!(load(&given), (kept, adjusted, cut), "{given}");
    }
    let many: serde_json::Map<String, serde_json::Value> =
        (0..=MAX_LEGEND_LABELS).map(|i| (format!("c{i:05}"), json!({"width": 1}))).collect();
    let (saved, _, cut) = load(&json!({"a": {"classes": many}}));
    assert_eq!((saved["a"]["classes"].as_object().unwrap().len(), cut), (MAX_LEGEND_LABELS, 1));
}

/// A frame shaped by a layer's polygons (#3457) is saved by the layer's name, its filter and its
/// buffer, each left out when it has none, and its outline is its box until it is drawn.
#[test]
fn a_frame_shape_from_a_layer_is_saved_by_name_and_filter() {
    let shape = FrameShape::Layer { layer: "Maciço".into(), filter: Some("nome = 'Caparaó'".into()), buffer: 2.5, selected_only: false };
    let text = serde_json::to_string(&shape).unwrap();
    assert_eq!(text, r#"{"Layer":{"layer":"Maciço","where":"nome = 'Caparaó'","buffer":2.5}}"#);
    assert_eq!(serde_json::from_str::<FrameShape>(&text).unwrap(), shape);
    let all = FrameShape::Layer { layer: "Maciço".into(), filter: None, buffer: 0.0, selected_only: false };
    assert_eq!(serde_json::to_string(&all).unwrap(), r#"{"Layer":{"layer":"Maciço"}}"#);
    assert_eq!(serde_json::from_str::<FrameShape>(r#"{"Layer":{"layer":"Maciço"}}"#).unwrap(), all);
    assert_eq!(all.outline(), FrameShape::Rectangle.outline());
}

/// A shadow read from a file is kept as it is when it is in range on a rectangle; one out of range
/// is brought into it, and one on a kind that doesn't cast one yet goes, each counted (#3458).
#[test]
fn a_shadow_read_out_of_range_or_on_another_kind_is_repaired_and_counted() {
    let page = |shadow: &str| {
        format!(
            r#"{{"name":"x","width":297,"height":210,"elements":[
                {{"id":1,"name":"r","x":0,"y":0,"w":50,"h":20,"kind":{{"Rectangle":{{"fill":[0,0,0,255],"outline":[0,0,0,255],"width":0}}}},"shadow":{shadow}}},
                {{"id":2,"name":"t","x":0,"y":30,"w":50,"h":10,"kind":{{"Text":{{"text":"T","size":12,"color":[0,0,0,255]}}}},"shadow":{shadow}}}]}}"#
        )
    };
    let mut l: Layout = serde_json::from_str(&page(r#"{"dx":26,"blur":40,"opacity":0.5}"#)).unwrap();
    assert_eq!(l.clamp().elements_adjusted, 2);
    assert_eq!(l.elements[0].shadow, Some(Shadow { dx: 25.0, blur: 12.0, opacity: 0.5, ..Shadow::default() }));
    assert_eq!(l.elements[1].shadow, None);
    assert!(l.clamp().is_empty(), "a repaired layout needs nothing more");
    let mut kept: Layout = serde_json::from_str(&page("{}")).unwrap();
    assert_eq!(kept.clamp().elements_adjusted, 1, "only the text's goes");
    assert_eq!(kept.elements[0].shadow, Some(Shadow::default()));
    let mut clean: Layout = serde_json::from_str(&page("null")).unwrap();
    assert!(clean.clamp().is_empty());
}

/// A text casts a shadow only with a background, a map frame and a picture always (#3458): read
/// from a file, a text's shadow with a background is kept, and goes without one.
#[test]
fn a_texts_shadow_is_kept_only_with_a_background() {
    let page = r#"{"name":"x","width":297,"height":210,"elements":[
        {"id":1,"name":"boxed","x":0,"y":0,"w":50,"h":10,"kind":{"Text":{"text":"T","size":12,"color":[0,0,0,255]}},"background":{"fill":[255,255,255,255]},"shadow":{}},
        {"id":2,"name":"bare","x":0,"y":20,"w":50,"h":10,"kind":{"Text":{"text":"T","size":12,"color":[0,0,0,255]}},"shadow":{}},
        {"id":3,"name":"pic","x":0,"y":40,"w":50,"h":10,"kind":{"Picture":{"image":""}},"shadow":{}}]}"#;
    let mut l: Layout = serde_json::from_str(page).unwrap();
    assert_eq!(l.clamp().elements_adjusted, 1, "only the bare text's goes");
    let shadows: Vec<_> = l.elements.iter().map(|e| e.shadow.is_some()).collect();
    assert_eq!(shadows, [true, false, true]);
    assert!(l.elements[0].casts_shadow() && !l.elements[1].casts_shadow() && l.elements[2].casts_shadow());
}

/// A grid's damaged halo is said once, as a halo, not as an adjusted element too; a file's `grids`
/// without a `grid` are read as the frame's grids, the first one first (#4019).
#[test]
fn a_frames_grids_are_repaired_on_load() {
    let frame = |kind: &str| -> Layout {
        serde_json::from_str(&format!(
            r#"{{"name":"L","width":100,"height":80,"elements":[{{"id":1,"name":"Frame","x":0,"y":0,"w":50,"h":40,"kind":{{"MapFrame":{{"map":"M","center":{{"x":0,"y":0}},"scale":1000000,{kind}}}}}}}]}}"#
        ))
        .unwrap()
    };
    for kind in [r#""grid":{"color":[0,0,0,255],"halo":5}"#, r#""grid":{"color":[0,0,0,255]},"grids":[{"color":[0,0,0,255],"halo":5}]"#] {
        let repairs = frame(kind).clamp();
        assert_eq!((repairs.elements_adjusted, repairs.halos_unread), (0, 1), "{kind}");
    }
    // Two damaged halos in one frame are one element, as the notice counts elements.
    let two = r#""grid":{"color":[0,0,0,255],"halo":5},"grids":[{"color":[0,0,0,255],"halo":5}]"#;
    assert_eq!(frame(two).clamp().halos_unread, 1);
    let mut l = frame(r#""grids":[{"color":[0,0,0,255],"step":7},{"color":[0,0,0,255],"step":3}]"#);
    l.clamp();
    let ElementKind::MapFrame { grid, grids, .. } = &l.elements[0].kind else { panic!("a frame") };
    assert_eq!((grid.as_ref().map(|g| g.step), grids.len()), (Some(7.0), 1));
}

/// A file's grids past the fourth are kept but not drawn: said as a cut, as a section or an extent
/// indicator past its limit is (#4019).
#[test]
fn a_frames_grids_past_the_limit_are_counted_as_cut() {
    let cut = |count: usize| {
        let grids = vec![r#"{"color":[0,0,0,255]}"#; count].join(",");
        let mut l: Layout = serde_json::from_str(&format!(
            r#"{{"name":"L","width":100,"height":80,"elements":[{{"id":1,"name":"Frame","x":0,"y":0,"w":50,"h":40,"kind":{{"MapFrame":{{"map":"M","center":{{"x":0,"y":0}},"scale":1000000,"grids":[{grids}]}}}}}}]}}"#
        ))
        .unwrap();
        let repairs = l.clamp();
        let held = l.elements[0].kind.grid_list().count();
        (repairs.elements_cut, held)
    };
    assert_eq!(cut(4), (0, 4));
    assert_eq!(cut(5), (1, 5));
}

/// Placing a frame on a map in a system whose datum needs a transformation (NAD27 / UTM zone 17N)
/// only measures the map: its centre, its camera and the scale that fits an extent convert no
/// data, so no conversion is noted; one that places data still is (#4903).
#[test]
fn placing_a_frame_notes_no_conversion() {
    use rustgis_data::raster::crs::take_converted;
    let mut map = Map::new("Map");
    map.projection = crate::Projection::Custom("EPSG:26717".into());
    let at = Coord::new(-81.0, 28.0);
    let _ = take_converted();
    assert!(frame_center_placed(&map, at));
    let cam = frame_camera(&map, at, 100_000.0, 0.0, 0.0);
    let fitted = fit_scale(&map, &rustgis_geom::Extent::new(-81.4, 27.9, -80.4, 28.4), 200.0, 150.0);
    assert!(cam.res > 0.0 && fitted.is_some(), "{fitted:?}");
    assert!(map.to_lonlat_unnoted(cam.center).is_some() && map.to_map_unnoted(at).is_some());
    assert_eq!(take_converted(), Vec::<String>::new());
    assert!(map.to_map(at).is_some());
    assert!(!take_converted().is_empty(), "a conversion that places data is noted");
}

/// How near `line` comes to `p`, at its corners.
fn nearest(line: &[(f64, f64)], p: (f64, f64)) -> f64 {
    line.iter().map(|q| (q.0 - p.0).hypot(q.1 - p.1)).fold(f64::INFINITY, f64::min)
}

/// A line's curve goes through each of its points, in the box it gives, and its heads point the way
/// it runs at its ends (#5199).
#[test]
fn a_curve_goes_through_its_points_and_its_heads_follow_it() {
    let points = [(20.0, 60.0), (45.0, 30.0), (80.0, 40.0)];
    let (r, across) = curve_box(&points);
    let c = curve_drawn(&across, r, 1.0, 1.0, LineHead::None);
    for p in points {
        assert!(nearest(&c.shaft, p) < 1e-6, "{p:?} is {} mm off", nearest(&c.shaft, p));
    }
    // The curve rises past the middle point's top, and the box holds all of it.
    assert!(r.1 < 30.0 && r.1 > 25.0, "{r:?}");
    assert!(c.shaft.iter().all(|p| p.0 >= r.0 - 1e-6 && p.0 <= r.0 + r.2 + 1e-6 && p.1 >= r.1 - 1e-6 && p.1 <= r.1 + r.3 + 1e-6));
    assert!(c.heads.is_empty() && c.head_len == 0.0);

    let both = curve_drawn(&across, r, 1.0, 1.0, LineHead::Both);
    let whole = &c.shaft;
    let ends = [(whole[0], whole[1]), (whole[whole.len() - 1], whole[whole.len() - 2])];
    for ((tip, way), (end, before)) in both.heads.iter().zip(ends) {
        assert!((tip.0 - end.0).hypot(tip.1 - end.1) < 1e-9, "a tip is on the curve's end");
        let (dx, dy) = (end.0 - before.0, end.1 - before.1);
        assert!((way.0 * dx + way.1 * dy) / dx.hypot(dy) > 0.999, "{way:?} runs along ({dx}, {dy})");
        assert!(nearest(&both.shaft, end) > both.head_len * 0.7, "the shaft stops inside the head");
    }
    assert_eq!(both.heads.len(), 2);
    // The end's head runs down the page, though the last two points rise less than that from the first.
    assert!(both.heads[1].1.1 > 0.3, "{:?}", both.heads[1]);

    // Two points are a straight line; a level one has a box to pick it up by.
    let (r, across) = curve_box(&[(10.0, 20.0), (50.0, 20.0)]);
    assert_eq!(r, (10.0, 17.0, 40.0, LINE_BOX_MM));
    assert_eq!(across, [(0.0, 0.5), (1.0, 0.5)]);
    assert!(curve_drawn(&across, r, 1.0, 1.0, LineHead::End).shaft.iter().all(|p| (p.1 - 20.0).abs() < 1e-9));
}

/// A file's points outside what a command gives are held to it, and said as cut (#5199).
#[test]
fn a_files_curve_points_are_held_to_their_limits() {
    let read = |points: Vec<(f64, f64)>| {
        let mut l = Layout::new("Layout", 100.0, 80.0);
        let kind =
            ElementKind::Line { color: Rgba::rgb(0, 0, 0), width: 1.0, dir: LineDir::Falling, head: LineHead::None, dash: None, points };
        let id = l.add("Line", (10.0, 10.0, 40.0, 30.0), kind);
        let cut = l.clamp().elements_cut;
        let Some(ElementKind::Line { points, .. }) = l.element(id).map(|e| e.kind.clone()) else { panic!("a line") };
        (points, cut)
    };
    let good = vec![(0.0, 1.0), (0.5, 0.0), (1.0, 1.0)];
    assert_eq!(read(good.clone()), (good, 0));
    assert_eq!(read(vec![(0.0, 0.0), (0.0, 0.0), (f64::NAN, 0.0), (3.0, 1.0)]), (vec![(0.0, 0.0), (1.0, 1.0)], 1));
    assert_eq!(read(vec![(0.2, 0.2); 5]).0, [], "one place is no curve");
    assert_eq!(read((0..40).map(|i| (f64::from(i) / 40.0, 0.5)).collect()).0.len(), LINE_POINTS.1);
}

/// Points a file's curve lost or had moved leave a box fitted to what is left, each kept point where
/// it was on the page, so a later size change doesn't move them (#6011).
#[test]
fn a_cut_curve_gets_the_box_of_the_points_kept() {
    let points: Vec<_> = (0..=LINE_POINTS.1).map(|i| (i as f64 / LINE_POINTS.1 as f64, 0.5)).collect();
    let mut l = Layout::new("Layout", 100.0, 80.0);
    let kind = ElementKind::Line { color: Rgba::rgb(0, 0, 0), width: 1.0, dir: LineDir::Falling, head: LineHead::None, dash: None, points };
    let id = l.add("Line", (10.0, 10.0, 64.0, 30.0), kind);
    assert_eq!(l.clamp().elements_cut, 1);
    let e = l.element(id).unwrap();
    let ElementKind::Line { points, .. } = &e.kind else { panic!("a line") };
    let placed: Vec<_> = points.iter().map(|(u, v)| (e.x + u * e.w, e.y + v * e.h)).collect();
    assert_eq!(placed.len(), LINE_POINTS.1);
    for (i, p) in placed.iter().enumerate() {
        assert!((p.0 - (10.0 + 2.0 * i as f64)).abs() < 1e-9 && (p.1 - 25.0).abs() < 1e-9, "{i}: {p:?}");
    }
    assert!((e.w - 62.0).abs() < 1e-9 && (e.h - LINE_BOX_MM).abs() < 1e-9, "{} x {}", e.w, e.h);
    // Read again, nothing more changes.
    assert_eq!(l.clamp().elements_cut, 0);
}

/// When the refitted box of a cut curve starts past +5000 mm, the box is clamped first and widened
/// to still hold the kept points at their page positions, with fractions computed from that stored
/// box (#6011).
#[test]
fn a_cut_curve_past_page_limit_keeps_its_points_on_the_clamped_box() {
    for (rect, expected_w, expected_xs) in
        [((4990.0, 10.0, 40.0, 30.0), 30.0, [5010.0, 5030.0]), ((4000.0, 10.0, 5000.0, 30.0), 4000.0, [6500.0, 9000.0])]
    {
        let mut l = Layout::new("Layout", 100.0, 80.0);
        let kind = ElementKind::Line {
            color: Rgba::rgb(0, 0, 0),
            width: 1.0,
            dir: LineDir::Falling,
            head: LineHead::None,
            dash: None,
            points: vec![(0.5, 0.5), (0.5, 0.5), (1.0, 0.5)],
        };
        let id = l.add("Line", rect, kind);
        assert_eq!(l.clamp().elements_cut, 1);
        let e = l.element(id).unwrap();
        let ElementKind::Line { points, .. } = &e.kind else { panic!("a line") };
        assert!((e.x - 5000.0).abs() < 1e-9, "x = {}", e.x);
        assert!((e.w - expected_w).abs() < 1e-9, "w = {} != {expected_w}", e.w);
        assert_eq!(points.len(), 2);
        let placed: Vec<_> = points.iter().map(|(u, v)| (e.x + u * e.w, e.y + v * e.h)).collect();
        for (got, want_x) in placed.iter().zip(expected_xs) {
            assert!((got.0 - want_x).abs() < 1e-9 && (got.1 - 25.0).abs() < 1e-9, "{got:?} != ({want_x}, 25.0)");
        }
        assert_eq!(l.clamp().elements_cut, 0);
    }
}

/// If refitting a cut curve would expand the box so far that kept points collapse below the
/// duplicate threshold, the original sanitized box and kept points stay intact (#6011).
#[test]
fn a_tiny_cut_curve_does_not_collapse_into_an_expanded_straight_line() {
    let mut l = Layout::new("Layout", 100.0, 80.0);
    let kind = ElementKind::Line {
        color: Rgba::rgb(0, 0, 0),
        width: 1.0,
        dir: LineDir::Falling,
        head: LineHead::None,
        dash: None,
        points: vec![(0.0, 0.0), (0.0, 0.0), (1e-8, 0.0)],
    };
    let id = l.add("Line", (10.0, 10.0, MIN_ELEMENT_MM, MIN_ELEMENT_MM), kind);
    assert_eq!(l.clamp().elements_cut, 1);
    let e = l.element(id).unwrap();
    let ElementKind::Line { points, .. } = &e.kind else { panic!("a line") };
    assert_eq!((e.x, e.y, e.w, e.h), (10.0, 10.0, MIN_ELEMENT_MM, MIN_ELEMENT_MM));
    assert_eq!(points.as_slice(), [(0.0, 0.0), (1e-8, 0.0)]);
    assert_eq!(l.clamp().elements_cut, 0);
}
