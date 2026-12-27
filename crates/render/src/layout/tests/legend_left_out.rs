//! The rows a legend too tall for its box leaves out, counted by layer (#5508).

use super::*;
use legend::LeftOutOf;

/// A layer's group, as [`legend::left_out_rows`] keys it.
fn of_layer(name: &str) -> LeftOutOf {
    LeftOutOf::Layer(name.into())
}

/// `first` listed over `second`, each a classified raster drawn by its colour table.
fn rasters(first: &str, first_classes: usize, second: &str, second_classes: usize) -> Map {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let mut map = Map::new("m");
    for (name, n) in [(second, second_classes), (first, first_classes)] {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.01, pixel_height: -0.01 };
        let mut palette = vec![[0, 0, 0, 0]; 256];
        for (v, px) in palette.iter_mut().enumerate().take(n + 1).skip(1) {
            *px = [v as u8, 255 - v as u8, 128, 255];
        }
        let data: Vec<f32> = (1..=n).map(|v| v as f32).collect();
        let mut r = Raster::new(name, n as u32, 1, vec![data], gt, Crs::LonLat, None, ColorHint::Palette(palette), "UInt8").unwrap();
        r.bands[0].classes = vec![String::new(), "Forest".into()];
        let mut rl = rustgis_map::raster::RasterLayer::from_path(r, format!("{name}.tif"));
        rl.style.renderer = rustgis_map::raster::RasterRenderer::colormap();
        map.add_raster(name, rl);
    }
    map
}

/// What `legend_missing` fitted `map`'s legend in a box `h` points tall at 1:1, untitled, with
/// `opts`' labels and the rest.
fn fitted(map: &Map, opts: LegendOptions, h: f32) -> legend::Fitted {
    let mut pm = Pixmap::new(400, 400).unwrap();
    let mut fitted = None;
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 400.0, h).unwrap();
        fitted = legend::legend_missing(c, r, map, (("", ""), 1, LegendFit::Manual), None, opts, INK, 1.0).1;
    });
    fitted.expect("a legend is fitted")
}

/// Where the one column of `map`'s legend in a box `h` points tall at 1:1 stops: its first row it
/// leaves undrawn.
fn column_stop(map: &Map, opts: &LegendOptions, h: f32) -> usize {
    let rows = legend::legend_rows(map, None, opts);
    let sides = legend::symbol_sides(&rows, opts.scale);
    let sizes = legend::RowSizes::of(&rows, &sides, opts.size, opts.look());
    let m = legend::Measured::new(&rows, &sides, &sizes);
    let starts = legend::drawn_starts(m, 1, legend::balanced(m, 1, h).1, h);
    assert_eq!(starts, [0], "one column holds every row");
    let mut pm = Pixmap::new(400, 400).unwrap();
    let mut stop = 0;
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, 400.0, h).unwrap();
        let mut undrawn = Default::default();
        stop = legend::legend_column(c, r, m, (false, 0.0), map, opts, INK, 1.0, (legend::Pass::Ink, &mut undrawn));
    });
    stop
}

/// A legend too tall for its box is fitted with the rows it left out counted by the layer they
/// belong to, in the order first met — the very rows its column stops at.
#[test]
fn a_too_tall_legend_counts_the_rows_it_left_out_by_layer() {
    let map = rasters("Alpha", 8, "Beta", 20);
    // Beta shows under a label of its own; its dropped rows still count under its name.
    let labels: &'static std::collections::BTreeMap<String, String> =
        Box::leak(Box::new(std::collections::BTreeMap::from([("Beta".to_string(), "Second raster".to_string())])));
    let mut opts = opts(true);
    opts.labels = labels;
    let total = legend::legend_rows(&map, None, &opts).len();
    assert_eq!(total, 30, "Alpha's head and 8 classes, then Beta's head and 20");
    let mut seen = Vec::new();
    for h_rows in [total / 2, 9] {
        // Room for `h_rows` of its rows.
        let h = h_rows as f32 * LEGEND_ROW;
        let f = fitted(&map, opts, h);
        assert!(f.too_tall, "{f:?}");
        let stop = column_stop(&map, &opts, h);
        assert!(stop > 0 && stop < total, "{stop} of {total}");
        // Every dropped row counts once.
        assert_eq!(f.left_out.iter().map(|(_, n)| n).sum::<usize>(), total - stop);
        seen.push((stop, f.left_out));
    }
    // Half the rows leaves Beta's last 15 classes; nine rows leaves its head and all 20 classes,
    // counted under "Beta" though its head shows "Second raster".
    assert_eq!(seen, vec![(15, vec![(of_layer("Beta"), 15)]), (9, vec![(of_layer("Beta"), 21)])]);
}

/// `left_out_rows` groups dropped rows by the layer's own name: a head's label or count is
/// display only, a picture takes the head before it, and the empty name `in_one_row` lays counts
/// under none.
#[test]
fn left_out_rows_counts_by_the_layers_own_name() {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
    let mut map = Map::new("m");
    let mut d = Dataset::new("b", GeometryType::Point, vec![Field::new("g", FieldType::Text)]);
    d.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text("x".into())]);
    map.add_dataset(d);
    let layer = &map.layers[0];
    let picture = std::sync::Arc::new(rustgis_tiles::cache::Payload::Image(Pixmap::new(4, 4).unwrap()));
    let rows = vec![
        LegendRow::Head("Display (3)".into(), Some("b")),
        LegendRow::Plain(layer, "anything".into(), None),
        LegendRow::Head("web".into(), Some("web")),
        LegendRow::Picture(picture, "web"),
        LegendRow::Head("".into(), None),
        LegendRow::Heading("Block".into()),
        LegendRow::Heading("web".into()),
    ];
    // The head and its row count under the layer's own name "b", not the shown "Display (3)";
    // the picture under its layer's "web"; the empty name counts under none; each heading under
    // its text, apart from a layer of that text.
    let heading = |text: &str| LeftOutOf::Heading(text.into());
    assert_eq!(
        legend::left_out_rows(&rows, &[0, 1, 2, 3, 4, 5, 6]),
        vec![(of_layer("b"), 2), (of_layer("web"), 2), (heading("Block"), 1), (heading("web"), 1)]
    );
    // A picture counts under its layer, with or without a head before it.
    assert_eq!(legend::left_out_rows(&rows, &[3]), vec![(of_layer("web"), 1)]);
    assert_eq!(legend::left_out_rows(&rows[3..], &[0]), vec![(of_layer("web"), 1)]);
}

/// A heading's own row is counted apart from the rows of a layer with the heading's text (#5680).
#[test]
fn a_heading_counts_apart_from_a_layer_of_its_name() {
    let map = rasters("Water", 8, "Beta", 1);
    let headings = [rustgis_map::layout::LegendHeading { text: "Water".into(), layers: vec!["Water".into()], ..Default::default() }];
    let mut pm = Pixmap::new(400, 400).unwrap();
    let mut fitted = None;
    crate::canvas::with_canvas(&mut pm, |c| {
        // Room for no row: every one is left out.
        let r = Rect::from_xywh(0.0, 0.0, 400.0, 1.0).unwrap();
        let rows = (("", ""), 1, LegendFit::Manual, (&headings[..], None));
        fitted = legend::legend_headed(c, r, &map, rows, None, opts(true), INK, 1.0, false).1;
    });
    let left_out = fitted.expect("a legend is fitted").left_out;
    // Beta's head and class, under no heading; the heading; Water's head and 8 classes.
    let heading = LeftOutOf::Heading("Water".into());
    assert_eq!(left_out, [(of_layer("Beta"), 2), (heading, 1), (of_layer("Water"), 9)]);
}

/// Without layer names no head stands over a web layer's legend picture: it is still counted under
/// its own layer (#5680).
#[test]
fn a_web_picture_with_names_hidden_counts_under_its_layer() {
    crate::tiles::tests::serve();
    let mut map = Map::new("m");
    for name in ["Roofs", "Walls"] {
        let mut t = rustgis_map::TileLayer::new(name, rustgis_map::TileKind::Raster, "https://tiles.test/red/{z}/{x}/{y}.png");
        t.legends = vec![rustgis_data::ogc::Legend { url: "https://tiles.test/red/legend.png".into(), ..Default::default() }];
        map.tiles.push(t);
    }
    let o = opts(false);
    legend::wait_for_tile_legends(&map, o.scale, &[], web_time::Instant::now() + legend::LEGEND_WAIT).unwrap();
    assert_eq!(legend::legend_rows(&map, None, &o).len(), 2, "a picture for each layer, and no head");
    let left_out = fitted(&map, o, 1.0).left_out;
    // In the order the legend lists them.
    assert_eq!(left_out, [(of_layer("Roofs"), 1), (of_layer("Walls"), 1)]);
}
