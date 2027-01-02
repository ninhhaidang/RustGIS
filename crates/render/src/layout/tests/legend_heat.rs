//! The colour bar of a heat map (#5082) or of bins in its legend row.

use super::*;
use rustgis_map::Ramp;
use rustgis_map::effects::{Aggregation, HeatMap, heat_colour};

/// The pixels a point the legends below are drawn at.
const PPP: f32 = 4.0;

/// The pure red of the point symbol a heat map is drawn in place of.
const RED: Rgba = Rgba::rgb(255, 0, 0);

/// A map of one point layer in a red symbol, drawn as a heat map with `heat`.
fn heat_points(heat: HeatMap) -> Map {
    use rustgis_data::{Dataset, Geometry};
    let mut map = Map::new("m");
    let mut d = Dataset::new("points", GeometryType::Point, vec![]);
    d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    map.add_dataset(d);
    if let Some(l) = map.layers.last_mut() {
        let symbol = rustgis_map::Symbol { fill: RED, stroke: RED, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) };
        l.renderer = rustgis_map::Renderer::Single(symbol);
        l.aggregation = Some(Aggregation { heat: Some(heat), ..Aggregation::bins(true, 24.0) });
    }
    map
}

/// A map of one point layer in a red symbol, drawn as bins.
fn binned_points(hexagons: bool) -> Map {
    let mut map = heat_points(HeatMap::default());
    if let Some(l) = map.layers.last_mut() {
        l.aggregation = Some(Aggregation::bins(hexagons, 24.0));
    }
    map
}

fn viridis(max: Option<f64>) -> HeatMap {
    HeatMap { ramp: Ramp::Viridis, max, ..HeatMap::default() }
}

/// The legend of `map` in a 100-point box at [`PPP`], drawn on white; recorded for a vector export
/// and drawn back on white when `record`.
fn drawn(map: &Map, record: bool) -> Pixmap {
    drawn_with(map, record, opts(true))
}

/// [`drawn`] with the legend's options given.
fn drawn_with(map: &Map, record: bool, options: LegendOptions) -> Pixmap {
    let side = 400;
    let r = Rect::from_xywh(0.0, 0.0, side as f32, side as f32).unwrap();
    let mut pm = Pixmap::new(side, side).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    if record {
        let mut c = Canvas::recording(side, side).unwrap();
        legend(&mut c, r, map, ("", 1), None, options, f64::from(PPP));
        let (_, _, items) = c.into_drawing().unwrap().finish();
        crate::vector::replay(&items, &mut pm, Transform::identity());
    } else {
        crate::canvas::with_canvas(&mut pm, |c| legend(c, r, map, ("", 1), None, options, f64::from(PPP)));
    }
    pm
}

/// The first and last rows of pixels holding `c`, within 12 a channel.
fn rows_of(pm: &Pixmap, c: Rgba) -> Option<(u32, u32)> {
    let near = |a: u8, b: u8| a.abs_diff(b) <= 12;
    let mut rows = (0..pm.height()).filter(|&y| {
        (0..pm.width()).any(|x| pm.pixel(x, y).is_some_and(|p| near(p.red(), c.r()) && near(p.green(), c.g()) && near(p.blue(), c.b())))
    });
    let first = rows.next()?;
    Some((first, rows.next_back().unwrap_or(first)))
}

#[test]
fn a_heat_mapped_layers_legend_is_its_ramp_high_at_the_top() {
    let map = heat_points(viridis(None));
    for record in [false, true] {
        let pm = drawn(&map, record);
        assert_eq!(rows_of(&pm, RED), None, "the point symbol isn't drawn, recorded {record}");
        let high = rows_of(&pm, heat_colour(&Ramp::Viridis, 1.0));
        let middle = rows_of(&pm, heat_colour(&Ramp::Viridis, 0.5));
        let (Some(high), Some(middle)) = (high, middle) else {
            panic!("the ramp's high and middle colours are drawn, recorded {record}: {high:?} {middle:?}");
        };
        assert!(high.1 < middle.0, "high above middle, recorded {record}: {high:?} {middle:?}");
    }
}

/// Bins list the colours the map fills them with, not the symbol it doesn't draw (#6402).
#[test]
fn a_binned_layers_legend_is_the_colours_of_its_bins() {
    // As drawn on the white page: the bins let some of it through.
    let on_white = |t: f64| {
        let c = rustgis_map::effects::bin_colour(t);
        let mix = |v: u8| ((f64::from(v) * f64::from(c.a()) + 255.0 * (255.0 - f64::from(c.a()))) / 255.0).round() as u8;
        Rgba::rgb(mix(c.r()), mix(c.g()), mix(c.b()))
    };
    for hexagons in [true, false] {
        let map = binned_points(hexagons);
        for record in [false, true] {
            let pm = drawn(&map, record);
            assert_eq!(rows_of(&pm, RED), None, "the point symbol isn't drawn, recorded {record}");
            let (Some(high), Some(low)) = (rows_of(&pm, on_white(1.0)), rows_of(&pm, on_white(0.0))) else {
                panic!("both ends of the bar are drawn, recorded {record}");
            };
            assert!(high.1 < low.0, "the most points above the fewest, recorded {record}: {high:?} {low:?}");
        }
        assert_eq!(class_row_labels(&map.layers[0]), Vec::<String>::new());
        assert!(class_row_symbols(&map.layers[0]).is_empty());
    }
    // Clusters and displaced points draw the symbol, which the legend keeps.
    let bins = Aggregation::bins(true, 24.0);
    for drawn_as in [
        Aggregation { cluster: Some(rustgis_map::effects::Cluster::default()), ..bins.clone() },
        Aggregation { displacement: Some(rustgis_map::effects::Displacement::default()), ..bins.clone() },
    ] {
        let mut map = heat_points(HeatMap::default());
        map.layers[0].aggregation = Some(drawn_as.clone());
        assert!(rows_of(&drawn(&map, false), RED).is_some(), "{drawn_as:?}");
    }
    // The setting on a layer that isn't of points, which the map draws as it is, changes nothing.
    let polygon = shape_legend_map(GeometryType::Polygon, |l| {
        let symbol = rustgis_map::Symbol { fill: RED, stroke_width: 0.0, ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 0) };
        l.renderer = rustgis_map::Renderer::Single(symbol);
        l.aggregation = Some(Aggregation::bins(true, 24.0));
    });
    assert!(rows_of(&drawn(&polygon, false), RED).is_some());
}

#[test]
fn a_fixed_maximum_labels_the_bar() {
    let densest = drawn(&heat_points(viridis(None)), false);
    let fixed = drawn(&heat_points(viridis(Some(10.0))), false);
    assert!(densest.data() != fixed.data(), "High and Low become 10 and 0");
}

/// A maximum the map doesn't draw with (a file edited by hand) labels the bar as none does, a
/// layer of no opacity draws no bar, and a layer that isn't of points keeps its patch.
#[test]
fn a_bar_follows_what_the_map_draws() {
    let densest = drawn(&heat_points(viridis(None)), false);
    for max in [f64::NAN, -1.0, 0.0, f64::INFINITY] {
        assert!(drawn(&heat_points(viridis(Some(max))), false).data() == densest.data(), "max {max}");
    }
    let mut clear = heat_points(viridis(None));
    if let Some(l) = clear.layers.last_mut() {
        l.transparency = 100.0;
    }
    assert_eq!(rows_of(&drawn(&clear, false), heat_colour(&Ramp::Viridis, 1.0)), None);
    let fill = rustgis_map::Symbol { fill: RED, stroke_width: 0.0, ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 0) };
    let polygon = shape_legend_map(GeometryType::Polygon, |l| {
        l.renderer = rustgis_map::Renderer::Single(fill);
        l.aggregation = Some(Aggregation { heat: Some(viridis(None)), ..Aggregation::bins(true, 24.0) });
    });
    assert!(rows_of(&drawn(&polygon, false), RED).is_some());
}

/// The bar doesn't say which layer it is, so its name and its count stay with layer names off, as
/// a layer drawn in one symbol keeps its name.
#[test]
fn a_bar_keeps_its_name_and_count_with_layer_names_off() {
    let map = heat_points(viridis(None));
    let env = Env::default();
    let labels = BTreeMap::from([("points".to_owned(), "Density".to_owned())]);
    let counts = Some(Counts { env: &env, streamed: &[], framed: false });
    let options = LegendOptions { labels: &labels, counts, ..opts(false) };
    let said: Vec<String> = legend_rows(&map, None, &options)
        .iter()
        .map(|row| match row {
            LegendRow::Head(name, ..) => name.to_string(),
            LegendRow::Bar(..) => "bar".into(),
            _ => "another row".into(),
        })
        .collect();
    assert_eq!(said, ["Density (1)", "bar"]);
}

/// `patchHeight` sizes line, polygon and raster class patches, not the bar; `patchWidth` sizes it.
#[test]
fn a_bar_takes_the_patch_width_and_not_the_patch_height() {
    let map = heat_points(viridis(None));
    let sized = |patch: Patch| drawn_with(&map, false, LegendOptions { patch, ..opts(true) });
    let usual = sized(Patch::default());
    for height in [3.0, 100.0] {
        assert!(sized(Patch { height, ..Patch::default() }).data() == usual.data(), "patch height {height}");
    }
    assert!(sized(Patch { width: 40.0, ..Patch::default() }).data() != usual.data(), "patch width");
}
