//! A legend leaves out the classes it hides (#3735), by the label their layer gives them, in its
//! rows and in what is measured; the layer keeps its classes.

use super::*;
use rustgis_map::layout::HiddenClasses;

/// Hiding `classes` of the layer `layer`.
fn hiding(layer: &str, classes: &[&str]) -> HiddenClasses {
    let mut hidden = HiddenClasses::default();
    hidden.by_layer.insert(layer.into(), classes.iter().map(|c| c.to_string()).collect());
    hidden
}

/// The rows of `map`'s legend hiding `hidden`: a layer's name as `head <name>`, a class by its label.
fn rows_of(map: &Map, hidden: &HiddenClasses) -> Vec<String> {
    let rows = legend_rows(map, None, &LegendOptions { hidden_classes: hidden, ..opts(true) });
    rows.iter()
        .map(|r| match r {
            LegendRow::Head(name, ..) => format!("head {name}"),
            LegendRow::Class(_, e, _) => e.label.clone(),
            _ => "other".into(),
        })
        .collect()
}

#[test]
fn a_legend_leaves_out_the_classes_it_hides() {
    // Three classes and the fallback row, of a layer called "pts".
    let map = rows_map(5);
    let all = ["head pts", "c0", "c1", "c2", "c99"];
    assert_eq!(rows_of(&map, &HiddenClasses::NONE), all);
    // By the layer's name in any case; the other classes keep their place.
    assert_eq!(rows_of(&map, &hiding("PTS", &["c1"])), ["head pts", "c0", "c2", "c99"]);
    // The fallback row is a class like the others.
    assert_eq!(rows_of(&map, &hiding("pts", &["c99"])), ["head pts", "c0", "c1", "c2"]);
    // Another layer's classes, or a label the layer doesn't give, leave every row.
    assert_eq!(rows_of(&map, &hiding("other", &["c1"])), all);
    assert_eq!(rows_of(&map, &hiding("pts", &["C1"])), all);
    // Matched by the layer's label, before the legend's own text for it.
    let mut own = rustgis_map::layout::ClassLabels::default();
    own.by_layer.insert("pts".into(), [("c1".into(), "X".into())].into());
    let c1 = hiding("pts", &["c1"]);
    let rows = legend_rows(&map, None, &LegendOptions { hidden_classes: &c1, class_labels: &own, ..opts(true) });
    assert_eq!(rows.len(), 4);
    assert!(!rows.iter().any(|r| matches!(r, LegendRow::Class(_, e, _) if e.label == "X")));
    // With every class hidden, the layer goes, its name too.
    assert!(rows_of(&map, &hiding("pts", &["c0", "c1", "c2", "c99"])).is_empty());
    // The layer still has its three classes and its fallback row.
    assert_eq!(class_row_labels(&map.layers[0]), ["c0", "c1", "c2", "c99"]);
}

/// The fit and the commands that size a legend measure it without the rows it hides, among the
/// classes its frame draws.
#[test]
fn a_hidden_class_is_not_measured() {
    let map = rows_map(5);
    let height = |hidden: &HiddenClasses| {
        let asked = LegendAsked {
            all_classes: false,
            hide_other: false,
            show_no_data: false,
            layer_names: true,
            text_size: rustgis_map::layout::LEGEND_TEXT_PT,
            exclude: &[],
            layer_order: &[],
            column_breaks: &[],
            one_row: false,
            labels: &NO_LABELS,
            class_labels: &NO_CLASS_LABELS,
            hidden_classes: hidden,
            headings: &[],
            class_details: None,
            patches: &rustgis_map::layout::LegendPatches::NONE,
            show_counts: false,
            sizes: Default::default(),
            patch: (16.0, 9.0),
            scaling: Default::default(),
            font: Default::default(),
            styles: Default::default(),
            wrap: None,
            ground: None,
        };
        legend_sizes_asked_mm(&mut map.clone(), 1e6, &asked).map(|sizes| sizes[0].1).unwrap()
    };
    let (every, other, drawn) = (height(&HiddenClasses::NONE), height(&hiding("pts", &["c1"])), height(&hiding("pts", &["c0"])));
    // The frame draws one "c0": hiding another class measures the same, hiding it leaves nothing.
    assert!(every > 0.0 && other == every, "{every} and {other} mm");
    assert_eq!(drawn, 0.0);
}
