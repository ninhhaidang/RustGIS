//! The statistics of many texts read each layer once (#3132).

use super::super::dynamic_text::PASSES;
use super::*;
use rustgis_data::{Dataset, Field, FieldType, GeometryType, Value};

/// Layers `A` (read in place) and `B`, each of one row with a number in `f`.
fn map() -> Map {
    let mut map = Map::new("m");
    for name in ["A", "B"] {
        let mut ds = Dataset::new(name, GeometryType::None, vec![Field::new("f", FieldType::Double)]);
        ds.push(None, vec![Value::Float(2.0)]);
        map.add_dataset(ds);
    }
    map.layers.iter_mut().find(|l| l.name == "A").unwrap().source = Some(Default::default());
    map
}

/// A layout with a frame of the map `frame`, or with no frame.
fn layout(frame: Option<&str>) -> Layout {
    let mut layout = Layout::new("L", 100.0, 100.0);
    if let Some(map) = frame {
        let kind = serde_json::from_value(serde_json::json!({"MapFrame": {"map": map, "center": {"x": 0, "y": 0}, "scale": 6300000}}));
        layout.add("Frame", (0.0, 0.0, 50.0, 50.0), kind.unwrap());
    }
    layout
}

/// What `work` returns, with the passes over a layer it made.
fn passes<T>(work: impl FnOnce() -> T) -> (T, usize) {
    PASSES.with(|n| n.set(0));
    let out = work();
    (out, PASSES.with(std::cell::Cell::get))
}

#[test]
fn a_layer_named_in_many_texts_is_read_once_for_their_figures() {
    let map = map();
    let texts = ["K {count:A}", "", "T {count:A}", "plain {scale}", "S {count:A}", "N {count:a}", "{count:A}"];
    let (pairs, read) = passes(|| statistic_figures(&map, false, &texts));
    assert_eq!(read, 1);
    assert_eq!(pairs, vec![("{count:A}".to_string(), "1".to_string()), ("{count:a}".to_string(), "1".to_string())]);
}

#[test]
fn each_layer_of_the_texts_is_read_once() {
    let map = map();
    let (pairs, read) = passes(|| statistic_figures(&map, false, &["{count:A}", "{sum:B:f} {count:Nowhere}", "{sum:A:f} {count:B}"]));
    assert_eq!(read, 2);
    let tokens: Vec<&str> = pairs.iter().map(|(t, _)| t.as_str()).collect();
    assert_eq!(tokens, ["{count:A}", "{sum:B:f}", "{sum:A:f}", "{count:B}"]);
    assert_eq!(passes(|| statistic_figures(&map, false, &[])), (Vec::new(), 0));
}

#[test]
fn the_notices_of_many_texts_read_a_layer_once_and_say_what_each_text_misses() {
    let maps = [map()];
    let layout = layout(Some("m"));
    let texts = ["{count:A} {sum:A:no}", "", "{sum:A:no} {sum:B} {count:Nowhere}", "{count:Nowhere} {count:A}"];
    let each: Vec<Vec<String>> = texts.iter().map(|t| statistic_notices(&layout, &maps, t)).collect();
    let (said, read) = passes(|| statistic_notices_each(&layout, &maps, &texts));
    assert_eq!(read, 2);
    assert_eq!(said, each);
    // A notice two texts share is each one's.
    assert_eq!(said.iter().map(Vec::len).collect::<Vec<_>>(), [2, 0, 3, 2]);
}

#[test]
fn the_notices_of_texts_with_no_map_to_read_make_no_pass() {
    let maps = [map()];
    for layout in [layout(None), layout(Some("gone"))] {
        let texts = ["{count:A}", "{count:A} {sum:B}"];
        let each: Vec<Vec<String>> = texts.iter().map(|t| statistic_notices(&layout, &maps, t)).collect();
        let (said, read) = passes(|| statistic_notices_each(&layout, &maps, &texts));
        assert_eq!(read, 0);
        assert_eq!(said, each);
    }
}
