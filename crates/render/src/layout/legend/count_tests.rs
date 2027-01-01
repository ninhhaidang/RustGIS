//! Feature counts of a legend's streamed layers (#3238).

use super::*;
use rustgis_data::source::{Batch, FeatureSource, Request, SourceInfo};
use rustgis_data::{Dataset, Feature, Field, FieldType, Geometry, Value};
use rustgis_map::source::SourceLayer;
use rustgis_map::{Layer, Renderer, Symbol};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

/// A file source holding `ds`, whose view reads the first feature alone.
struct Whole {
    info: SourceInfo,
    ds: Dataset,
    /// Whether the map draws it by complete traversal, as a Shapefile; else it can only be read
    /// whole, as a GeoPackage.
    streams: bool,
    visits: bool,
    /// A whole read stops after its first chunk.
    fails: bool,
    passes: Arc<AtomicUsize>,
}

impl FeatureSource for Whole {
    fn info(&self) -> &SourceInfo {
        &self.info
    }
    fn read(&self, _: &Request) -> rustgis_data::Result<Batch> {
        Ok(Batch {
            features: self.ds.features.iter().take(1).cloned().collect(),
            matched: self.ds.features.len() as u64,
            ..Default::default()
        })
    }
    fn streams_chunks(&self) -> bool {
        self.streams
    }
    fn visits_chunks(&self) -> bool {
        self.visits
    }
    fn visit_chunks(
        &self,
        _: Option<Extent>,
        _: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> rustgis_data::Result<()>,
    ) -> rustgis_data::Result<Batch> {
        self.passes.fetch_add(1, Ordering::Relaxed);
        for chunk in self.ds.features.chunks(2) {
            visit(chunk.to_vec())?;
            if self.fails {
                return Err(rustgis_data::DataError::Format("the file broke off".into()));
            }
        }
        Ok(Batch { complete: true, matched: self.ds.features.len() as u64, ..Default::default() })
    }
}

#[derive(Clone, Copy)]
struct Reads {
    streams: bool,
    visits: bool,
    fails: bool,
    format: &'static str,
}

const FILE: Reads = Reads { streams: false, visits: true, fails: false, format: "test" };

/// `layer` read in place from a source holding all its features, holding the first alone, and the
/// source's count of whole reads.
fn in_place(layer: &mut Layer, reads: Reads) -> Arc<AtomicUsize> {
    let ds = layer.dataset.clone();
    let info = SourceInfo {
        name: ds.name.clone(),
        format: reads.format,
        geometry_type: ds.geometry_type,
        fields: ds.fields.clone(),
        extent: ds.extent(),
        count: Some(ds.features.len() as u64),
        crs: "EPSG:4326".into(),
        indexed: true,
        notes: Default::default(),
        zm_dropped: false,
        crs_block: None,
    };
    let passes = Arc::new(AtomicUsize::new(0));
    let Reads { streams, visits, fails, .. } = reads;
    layer.dataset.features = ds.features.iter().take(1).cloned().collect::<Vec<_>>().into();
    layer.dataset.windowed = true;
    let source = Whole { info, ds, streams, visits, fails, passes: passes.clone() };
    layer.source = Some(SourceLayer::from_path("test.gpkg", None, Box::new(source)));
    passes
}

/// Points `"pts"` with these values of `g`, in Unique Values of `a`, `b` and `c`.
fn classed(values: &[&str]) -> Map {
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("g", FieldType::Text)]);
    for v in values {
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Text((*v).into())]);
    }
    let mut map = Map::new("m");
    map.add_dataset(ds);
    let symbol = Symbol::default_for(GeometryType::Point, 0);
    map.layers[0].renderer = unique(["a", "b", "c"].map(String::from).to_vec(), symbol, None);
    map
}

fn unique(classes: Vec<String>, symbol: Symbol, expression: Option<String>) -> Renderer {
    Renderer::Unique {
        field: "g".into(),
        classes: classes.into_iter().map(|c| (c, symbol)).collect(),
        other: symbol,
        ramp: rustgis_map::Ramp::Ember,
        class_labels: Default::default(),
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: Vec::new(),
        class_fills: Default::default(),
        other_fills: Vec::new(),
        expression,
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    }
}

/// `a` three times, `b` twice and one value no class has: in chunks of two, in file order.
const VALUES: [&str; 6] = ["a", "b", "a", "zz", "b", "a"];

static NO_CLASS_LABELS: ClassLabels = ClassLabels::NONE;
static NO_HIDDEN_CLASSES: rustgis_map::layout::HiddenClasses = rustgis_map::layout::HiddenClasses::NONE;
static NO_PATCHES: rustgis_map::layout::LegendPatches = rustgis_map::layout::LegendPatches::NONE;

fn asked(all_classes: bool, show_no_data: bool, show_counts: bool) -> LegendAsked<'static> {
    static LABELS: BTreeMap<String, String> = BTreeMap::new();
    LegendAsked {
        all_classes,
        hide_other: false,
        show_no_data,
        layer_names: true,
        text_size: 9.0,
        exclude: &[],
        layer_order: &[],
        column_breaks: &[],
        one_row: false,
        labels: &LABELS,
        class_labels: &NO_CLASS_LABELS,
        hidden_classes: &NO_HIDDEN_CLASSES,
        headings: &[],
        class_details: None,
        patches: &NO_PATCHES,
        show_counts,
        sizes: Default::default(),
        patch: (16.0, 9.0),
        scaling: Default::default(),
        font: Default::default(),
        styles: Default::default(),
        wrap: None,
        ground: None,
    }
}

/// The text of each row of the legend `asked`, or `None` when it can't be read.
fn texts(map: &mut Map, asked: &LegendAsked) -> Option<Vec<String>> {
    asked_rows(map, 1e6, asked, |rows, _| {
        rows.iter()
            .map(|r| match r {
                LegendRow::Head(n, ..) => n.to_string(),
                LegendRow::Plain(_, n, _) => n.to_string(),
                LegendRow::Class(_, e, _) => e.label.clone(),
                LegendRow::Picture(..) => "picture".into(),
                LegendRow::Sizes(..) => "sizes".into(),
                LegendRow::Heat(..) => "heat".into(),
                LegendRow::Break | LegendRow::OneRow => "break".into(),
                LegendRow::Under => "under".into(),
                LegendRow::Heading(h) => format!("# {h}"),
            })
            .collect()
    })
}

fn counted(map: &mut Map, all_classes: bool, show_no_data: bool) -> Vec<String> {
    texts(map, &asked(all_classes, show_no_data, true)).unwrap()
}

#[test]
fn a_streamed_layers_classes_count_the_whole_source() {
    for streams in [false, true] {
        let mut map = classed(&VALUES);
        in_place(&mut map.layers[0], Reads { streams, ..FILE });
        assert_eq!(counted(&mut map, false, false), ["pts", "a (3)", "b (2)", "<all other values> (1)"], "streams {streams}");
        assert_eq!(counted(&mut map, true, false), ["pts", "a (3)", "b (2)", "c (0)", "<all other values> (1)"], "streams {streams}");
    }
}

/// A bivariate key's shares (#5197) are of the features the layer's definition query keeps, held
/// whole or read in place.
#[test]
fn a_bivariate_keys_classes_count_the_features_the_query_keeps() {
    for streamed in [false, true] {
        let mut map = classed(&["1-1", "2-1", "1-1", "zz", "2-2", "1-1"]);
        let symbol = Symbol::default_for(GeometryType::Point, 0);
        map.layers[0].renderer = unique(["1-1", "2-1", "1-2", "2-2"].map(String::from).to_vec(), symbol, None);
        if streamed {
            in_place(&mut map.layers[0], FILE);
        }
        let key = rustgis_map::layout::BivariateKey::new(1, "pts".into());
        let mut counts = |query: &str| {
            map.layers[0].definition_query = Some(query.into());
            counted_classes(&mut map, &key, 1e6, &mut None, &Env::default()).unwrap().unwrap()[..4].to_vec()
        };
        assert_eq!(counts("g <> '2-1'"), [3, 0, 0, 1], "streamed {streamed}");
        assert_eq!(counts("g = 'nothing'"), [0; 4], "streamed {streamed}");
    }
}

/// Classes that look alike and share a label are one row, counting the features of all of them
/// (#3298), on a layer held whole or read in place.
#[test]
fn classes_listed_as_one_count_all_their_features() {
    for streamed in [false, true] {
        let mut map = classed(&VALUES);
        if let Renderer::Unique { class_labels, .. } = &mut map.layers[0].renderer {
            class_labels.extend([("a".to_string(), "ab".to_string()), ("b".to_string(), "ab".to_string())]);
        }
        if streamed {
            in_place(&mut map.layers[0], FILE);
        }
        assert_eq!(counted(&mut map, false, false), ["pts", "ab (5)", "<all other values> (1)"], "streamed {streamed}");
        assert_eq!(counted(&mut map, true, false), ["pts", "ab (5)", "c (0)", "<all other values> (1)"], "streamed {streamed}");
    }
}

/// A layer read in place that holds none of its rows yet is measured with the classes its whole
/// source counts, as before: only a page's read of its frame leaves out what it doesn't draw (#4495).
#[test]
fn a_streamed_layer_holding_no_rows_is_measured_with_its_count() {
    let mut map = classed(&VALUES);
    in_place(&mut map.layers[0], FILE);
    map.layers[0].dataset.features = Vec::new().into();
    assert_eq!(counted(&mut map, false, false), ["pts", "a (3)", "b (2)", "<all other values> (1)"]);
}

#[test]
fn a_streamed_layer_of_one_symbol_counts_the_whole_source() {
    let mut map = classed(&VALUES);
    map.layers[0].renderer = Renderer::Single(Symbol::default_for(GeometryType::Point, 0));
    in_place(&mut map.layers[0], FILE);
    assert_eq!(counted(&mut map, false, false), ["pts (6)"]);
    assert_eq!(counted(&mut map, true, false), ["pts (6)"]);
}

/// Points `"g"` with these values of `v`, in two ranges of Graduated Colors.
fn graduated(values: &[Value]) -> Map {
    let mut ds = Dataset::new("g", GeometryType::Point, vec![Field::new("v", FieldType::Double)]);
    for v in values.iter().cloned() {
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![v]);
    }
    let mut map = Map::new("m");
    map.add_dataset(ds);
    let symbol = Symbol::default_for(GeometryType::Point, 0);
    map.layers[0].renderer = Renderer::Graduated {
        normalization: None,
        field: "v".into(),
        breaks: vec![5.0, 10.0],
        symbols: vec![symbol, symbol],
        ramp: rustgis_map::Ramp::Ember,
        method: rustgis_map::ClassMethod::NaturalBreaks,
        min: 0.0,
        classes: 2,
        class_labels: BTreeMap::from([(0, "Low".into()), (1, "High".into())]),
        class_strokes: Default::default(),
        class_fills: Default::default(),
        off: Default::default(),
    };
    map
}

#[test]
fn a_streamed_layers_ranges_and_missing_values_are_counted() {
    let mut map = graduated(&[Value::Float(1.0), Value::Float(2.0), Value::Null, Value::Float(9.0), Value::Null]);
    in_place(&mut map.layers[0], FILE);
    assert_eq!(counted(&mut map, false, true), ["g", "Low (2)", "High (1)", "No data (2)"]);
}

#[test]
fn a_streamed_layer_counts_only_what_it_draws() {
    let mut map = classed(&VALUES);
    in_place(&mut map.layers[0], FILE);
    map.layers[0].definition_query = Some("g <> 'b'".into());
    assert_eq!(counted(&mut map, false, false), ["pts", "a (3)", "<all other values> (1)"]);
    map.layers[0].display_filters =
        vec![rustgis_map::effects::DisplayFilter { name: "a".into(), min_scale: None, max_scale: None, where_: "g = 'a'".into() }];
    assert_eq!(counted(&mut map, false, false), ["pts", "a (3)"]);
    // Nothing kept: what the frame draws leaves it out, and every class says none.
    map.layers[0].definition_query = Some("g = 'nothing'".into());
    assert_eq!(counted(&mut map, false, false), [""; 0]);
    assert_eq!(counted(&mut map, true, false), ["pts", "a (0)", "b (0)", "c (0)", "<all other values> (0)"]);
    // Out of its scale range at the frame's 1:1,000,000.
    map.layers[0].definition_query = None;
    map.layers[0].display_filters = Vec::new();
    map.layers[0].max_scale = Some(5e6);
    assert_eq!(counted(&mut map, false, false), [""; 0]);
}

/// A database, a file read over the web or a source not open: no whole read, so no numbers, and
/// the classes of what the layer holds, as before.
#[test]
fn a_layer_whose_source_cannot_be_read_whole_has_no_counts() {
    let mut map = classed(&VALUES);
    let passes = in_place(&mut map.layers[0], Reads { visits: false, ..FILE });
    assert_eq!(counted(&mut map, false, false), ["pts", "a"]);
    assert_eq!(passes.load(Ordering::Relaxed), 0);
    map.layers[0].source = None;
    assert_eq!(counted(&mut map, false, false), ["pts", "a"]);
}

#[test]
fn a_failed_count_stops_the_legend() {
    for all_classes in [false, true] {
        let mut map = classed(&VALUES);
        in_place(&mut map.layers[0], Reads { fails: true, ..FILE });
        assert_eq!(texts(&mut map, &asked(all_classes, false, true)), None);
        assert!(map.layers[0].source.as_ref().unwrap().read_error().unwrap().contains("the file broke off"));
    }
}

#[test]
fn a_legend_without_counts_reads_no_source_whole() {
    let mut map = classed(&VALUES);
    let passes = in_place(&mut map.layers[0], FILE);
    for all_classes in [false, true] {
        texts(&mut map, &asked(all_classes, false, false)).unwrap();
    }
    assert_eq!(passes.load(Ordering::Relaxed), 0);
    // A layer the legend leaves out isn't read for it.
    let exclude = ["PTS".to_string()];
    texts(&mut map, &LegendAsked { exclude: &exclude, ..asked(false, false, true) }).unwrap();
    assert_eq!(passes.load(Ordering::Relaxed), 0);
}

/// Classing by expression is bounded over the whole source, not chunk by chunk.
#[test]
fn a_streamed_layer_too_large_to_class_by_expression_has_no_counts() {
    let mut map = classed(&["0"; 101]);
    let symbol = Symbol::default_for(GeometryType::Point, 0);
    let classes: Vec<String> = (0..20_000).map(|n| n.to_string()).collect();
    map.layers[0].renderer = unique(classes, symbol, Some("g".into()));
    let loaded = counted(&mut map, false, false);
    in_place(&mut map.layers[0], FILE);
    let streamed = counted(&mut map, false, false);
    assert_eq!(streamed, loaded);
    assert!(streamed.iter().all(|t| !t.ends_with(')')), "{:?}", &streamed[..3]);
}

#[test]
fn a_streamed_layers_diagram_rows_have_no_counts() {
    let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    for n in 0..3 {
        ds.push(Some(Geometry::Point(Coord::new(0.0, 0.0))), vec![Value::Int(n)]);
    }
    let mut map = Map::new("m");
    map.add_dataset(ds);
    map.layers[0].renderer = Renderer::Single(Symbol::default_for(GeometryType::Point, 0));
    map.layers[0].diagram = Some(rustgis_map::DiagramSettings {
        kind: rustgis_map::DiagramKind::Pie,
        categories: vec![rustgis_map::DiagramCategory { field: "n".into(), colour: Rgba::rgb(255, 0, 0) }],
        size: rustgis_map::DiagramSize::Fixed(12.0),
        start_angle: 0.0,
        background: None,
        stroke: rustgis_map::DiagramSettings::default_stroke(),
        stroke_width: 0.75,
        labels: rustgis_map::DiagramLabel::None,
    });
    in_place(&mut map.layers[0], FILE);
    assert_eq!(counted(&mut map, false, false), ["pts (3)", "n"]);
}

/// A live service is read a view at a time, whatever it can give a tool or an export.
#[test]
fn a_live_service_is_not_read_for_counts() {
    let mut map = classed(&VALUES);
    let passes = in_place(&mut map.layers[0], Reads { format: rustgis_data::source::arcgis::FORMAT, ..FILE });
    assert_eq!(counted(&mut map, false, false), ["pts", "a"]);
    assert_eq!(passes.load(Ordering::Relaxed), 0);
}

/// So is a database table, which a tool or an export may walk whole too.
#[test]
fn a_database_table_is_not_read_for_counts() {
    let mut map = classed(&VALUES);
    let passes = in_place(&mut map.layers[0], FILE);
    if let Some(source) = map.layers[0].source.as_mut() {
        source.postgis = Some(rustgis_map::source::PostgisOrigin {
            database: "postgres:host=db dbname=gis".into(),
            table: "pts".into(),
            family: None,
            crs: None,
        });
    }
    assert_eq!(counted(&mut map, false, false), ["pts", "a"]);
    assert_eq!(passes.load(Ordering::Relaxed), 0);
}

#[test]
fn a_streamed_layer_of_no_features_counts_none_in_every_class() {
    let mut map = classed(&[]);
    in_place(&mut map.layers[0], FILE);
    assert_eq!(counted(&mut map, true, false), ["pts", "a (0)", "b (0)", "c (0)", "<all other values> (0)"]);
    let mut map = graduated(&[]);
    in_place(&mut map.layers[0], FILE);
    assert_eq!(counted(&mut map, true, true), ["g", "Low (0)", "High (0)", "No data (0)"]);
}

/// A legend's size is measured on the rows as drawn, numbers included.
#[test]
fn a_streamed_legend_is_measured_with_its_numbers() {
    let mut loaded = classed(&VALUES);
    let mut map = classed(&VALUES);
    in_place(&mut map.layers[0], FILE);
    for all_classes in [false, true] {
        let asked = asked(all_classes, false, true);
        assert_eq!(legend_size_asked_mm(&mut map, 1e6, &asked, 1), legend_size_asked_mm(&mut loaded, 1e6, &asked, 1));
    }
}

/// A map frame of the map `"m"` and a legend of it that counts features.
fn counts_page(all_classes: bool) -> rustgis_map::layout::Layout {
    use rustgis_map::layout::{ElementKind, Layout};
    let mut page = Layout::new("Counts", 120.0, 90.0);
    let frame = page.add(
        "Frame",
        (5.0, 5.0, 50.0, 50.0),
        ElementKind::MapFrame {
            map: "m".into(),
            center: Coord::new(0.0, 0.0),
            scale: 1e6,
            bearing: 0.0,
            pitch: 0.0,
            shape: Default::default(),
            grid: None,
            grids: Vec::new(),
            sections: Vec::new(),
            extent_of: None,
            extent_color: rustgis_map::layout::INDICATOR_COLOR,
            extent_width: rustgis_map::layout::INDICATOR_WIDTH,
            extent_fill: None,
            more_extents: Vec::new(),
            extent_numbers: false,
            hide_graticule: false,
            theme: None,
            border_color: rustgis_map::layout::FRAME_BORDER_COLOR,
            border_width: rustgis_map::layout::FRAME_BORDER_WIDTH,
        },
    );
    page.add(
        "Legend",
        (60.0, 5.0, 55.0, 80.0),
        ElementKind::Legend {
            frame,
            title: String::new(),
            all_classes,
            hide_other: false,
            show_no_data: false,
            exclude: Vec::new(),
            layer_order: Default::default(),
            column_breaks: Default::default(),
            one_row: false,
            columns: 1,
            labels: BTreeMap::new(),
            color: None,
            text_size: rustgis_map::layout::LEGEND_TEXT_PT,
            fit: rustgis_map::layout::LegendFit::Manual,
            show_layer_names: rustgis_map::layout::LayerNames::Shown,
            class_labels: Default::default(),
            hidden_classes: Default::default(),
            headings: Default::default(),
            class_details: Default::default(),
            patches: Default::default(),
            show_counts: rustgis_map::layout::FeatureCounts::from_shown(true),
            subtitle: Default::default(),
            sizes: Default::default(),
            patch_width: rustgis_map::layout::LEGEND_PATCH_WIDTH_PT,
            patch_height: rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT,
            patch_shape: Default::default(),
            line_patch: Default::default(),
            scaling: Default::default(),
            wrap_width: None,
            font: Default::default(),
            font_name: None,
            styles: Default::default(),
            halo: Default::default(),
        },
    );
    page
}

/// The page draws a streamed layer's numbers as it does a loaded one's, whether the legend lists
/// every class or what its frame draws; a count that fails stops the page, naming the source.
#[test]
fn a_page_counts_a_streamed_layer() {
    let page = counts_page;
    // The legend element alone: the frame's own drawing reads a GeoPackage by view.
    let draw = |page: &Layout, map: &Map| {
        let legend = page.elements[1].id;
        crate::layout::render_element(page, legend, &mut [map.clone()], 96.0, (&Default::default(), &Env::default()), &mut None)
            .map(|e| e.unwrap().0.data().to_vec())
    };
    for all_classes in [false, true] {
        let page = page(all_classes);
        let loaded = classed(&VALUES);
        let mut map = classed(&VALUES);
        in_place(&mut map.layers[0], FILE);
        assert_eq!(draw(&page, &map), draw(&page, &loaded), "all classes {all_classes}");
        in_place(&mut map.layers[0], Reads { fails: true, ..FILE });
        let error = crate::layout::render(&page, &mut [map], 96.0, &Default::default()).unwrap_err();
        assert!(error.contains("pts") && error.contains("the file broke off"), "{error}");
    }
}

/// Legends sharing a frame share its classes' read; each still counts its own numbers.
#[test]
fn every_legend_of_a_frame_counts_a_streamed_layer() {
    use rustgis_map::layout::ElementKind;
    for kinds in [[false, false], [false, true], [true, false]] {
        let mut page = counts_page(kinds[0]);
        // The legends alone are drawn: the frame's own drawing reads a GeoPackage by view.
        page.elements[0].visible = false;
        let mut second = page.elements[1].kind.clone();
        if let ElementKind::Legend { all_classes, .. } = &mut second {
            *all_classes = kinds[1];
        }
        page.add("Second", (5.0, 5.0, 50.0, 80.0), second);
        let draw = |map: Map| crate::layout::render(&page, &mut [map], 96.0, &Default::default()).unwrap().data().to_vec();
        let mut map = classed(&VALUES);
        in_place(&mut map.layers[0], FILE);
        assert!(draw(map) == draw(classed(&VALUES)), "all classes {kinds:?}");
    }
}

/// `@row_number` keeps each feature's position in the layer across chunks in legends (#3271),
/// both when counting features and when listing shown classes.
#[test]
fn streamed_legends_keep_row_number_across_chunks() {
    let values = ["a", "a", "a", "b", "b", "b"];
    let cases: [(&str, fn(&mut Layer)); 2] = [
        ("definition query", |l| l.definition_query = Some("@row_number <= 3".into())),
        ("display filter", |l| {
            l.display_filters = vec![rustgis_map::effects::DisplayFilter {
                name: "first three".into(),
                min_scale: None,
                max_scale: None,
                where_: "@row_number <= 3".into(),
            }];
        }),
    ];
    for (name, configure) in cases {
        let mut loaded = classed(&values);
        configure(&mut loaded.layers[0]);
        let mut streamed_map = loaded.clone();
        in_place(&mut streamed_map.layers[0], Reads { streams: true, ..FILE });

        let (expected_entries, expected_total) = loaded.layers[0].counted_legend(1e6, &Env::default(), false, false);
        assert_eq!(expected_total, 3, "{name}");

        let mut failed = None;
        let counted = complete_counted_legends(&mut streamed_map.clone(), 1e6, (false, false), &[], &mut failed, &Env::default()).unwrap();
        assert_eq!(failed, None, "{name}");
        let (_, got_counted) = counted.into_iter().next().unwrap();
        let (got_entries, got_total) = got_counted.unwrap();
        assert_eq!(got_total, expected_total, "{name}: counted total");
        assert_eq!(
            got_entries.iter().map(|e| (&e.label, e.count)).collect::<Vec<_>>(),
            expected_entries.iter().map(|e| (&e.label, e.count)).collect::<Vec<_>>(),
            "{name}: counted classes",
        );

        let expected_shown = shown_legends(&loaded, 1e6, false, &Env::default(), None);
        let got_shown = complete_shown_legends(&mut streamed_map, 1e6, false, &[], &mut failed, (&Env::default(), None)).unwrap();
        assert_eq!(failed, None, "{name}");
        assert_eq!(
            got_shown.iter().map(|(id, es)| (*id, es.iter().map(|e| &e.label).collect::<Vec<_>>())).collect::<Vec<_>>(),
            expected_shown.iter().map(|(id, es)| (*id, es.iter().map(|e| &e.label).collect::<Vec<_>>())).collect::<Vec<_>>(),
            "{name}: shown classes",
        );
    }
}
