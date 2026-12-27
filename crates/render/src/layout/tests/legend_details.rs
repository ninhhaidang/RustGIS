//! What a legend writes for a class (#5196): a title in place of its label.

use super::*;
use rustgis_data::loss::LossCode;
use rustgis_map::layout::{ClassDetail, ClassDetails, LegendLevel, LegendStyles};

const NAVY: Rgba = Rgba::rgb(20, 20, 90);
const SAND: Rgba = Rgba::rgb(240, 220, 130);

/// A layer called "shapes" of `gt` with a class for each of `fills`, named a, b, c… after it.
fn classed(gt: GeometryType, fills: &[Rgba]) -> Map {
    let symbol = |c: Rgba| rustgis_map::Symbol { fill: c, stroke: c, stroke_width: 0.5, ..rustgis_map::Symbol::default_for(gt, 0) };
    shape_legend_map(gt, |l| {
        l.renderer = rustgis_map::Renderer::Unique {
            field: "g".into(),
            classes: ('a'..).zip(fills).map(|(name, &c)| (name.to_string(), symbol(c))).collect(),
            other: symbol(WHITE),
            ramp: rustgis_map::Ramp::Ember,
            class_labels: Default::default(),
            other_label: None,
            class_strokes: Default::default(),
            other_strokes: Vec::new(),
            class_fills: Default::default(),
            other_fills: Vec::new(),
            expression: None,
            off: Default::default(),
            other_off: false,
            keep_order: false,
        }
    })
}

/// The details of classes of `layer`: a code, a title and a text for each.
fn details(layer: &str, given: &[(&str, [&str; 3])]) -> ClassDetails {
    let mut out = ClassDetails::default();
    let classes = given.iter().map(|(class, [code, title, text])| {
        (class.to_string(), ClassDetail { code: code.to_string(), title: title.to_string(), text: text.to_string() })
    });
    out.by_layer.insert(layer.into(), classes.collect());
    out
}

fn own(o: LegendOptions<'static>) -> LegendOptions<'static> {
    LegendOptions { hide_other: true, ..o }
}

/// What a legend's drawing wrote (each line, its left end and middle, and its size), and said.
type Written = (Vec<(String, f32, f32, f32)>, Vec<(Option<LossCode>, String)>);

/// The legend of `map` with `details` in a box `w` × `h` points at 4 pixels a point, over `behind`.
fn drawn(
    map: &Map,
    details: Option<&ClassDetails>,
    o: LegendOptions,
    (w, h, columns): (f32, f32, usize),
    behind: Rgba,
) -> (Pixmap, Written) {
    let _ = crate::approximations::take();
    LINES_AT.set(Some(Vec::new()));
    let mut pm = Pixmap::new((w * 4.0) as u32, (h * 4.0) as u32).unwrap();
    pm.fill(tiny_skia::Color::from_rgba8(behind.r(), behind.g(), behind.b(), 255));
    crate::canvas::with_canvas(&mut pm, |c| {
        let r = Rect::from_xywh(0.0, 0.0, w * 4.0, h * 4.0).unwrap();
        legend_headed(c, r, map, (("", ""), columns, LegendFit::Manual, (&[], details)), None, o, INK, 4.0, false);
    });
    let said = crate::approximations::take().into_iter().map(|n| (n.loss, n.text)).collect();
    (pm, (LINES_AT.take().unwrap_or_default(), said))
}

/// A class's title takes its label's place, in bold unless the legend's labels say otherwise; a class
/// without one keeps its row.
#[test]
fn a_title_takes_its_labels_place_in_bold() {
    let map = classed(GeometryType::Polygon, &[NAVY, SAND]);
    let given = details("SHAPES", &[("a", ["", "Ferralsols", ""])]);
    let plain = drawn(&map, None, own(opts(false)), (300.0, 200.0, 1), WHITE).1.0;
    let (_, (lines, said)) = drawn(&map, Some(&given), own(opts(false)), (300.0, 200.0, 1), WHITE);
    let title = ("Ferralsols".to_string(), plain[0].1, plain[0].2, plain[0].3);
    assert_eq!((lines, said), (vec![title, plain[1].clone()], vec![]));
    let light = LegendStyles { label: LegendLevel { bold: Some(false), ..Default::default() }, ..Default::default() };
    for (styles, bold) in [(LegendStyles::default(), [true, false]), (light, [false, false])] {
        let o = LegendOptions { styles, ..own(opts(false)) };
        let rows = legend_rows_headed(&map, None, &o, (&[], Some(&given))).0;
        assert_eq!(rows.iter().filter_map(|r| r.label(1.0, o.look()).map(|(_, _, face)| face.bold)).collect::<Vec<_>>(), bold);
    }
}

/// A legend whose details are of no class it lists draws as one without any.
#[test]
fn a_legend_without_details_draws_as_before() {
    let map = classed(GeometryType::Polygon, &[NAVY, SAND]);
    let empty = [ClassDetails::default(), details("other", &[("a", ["Q", "T", "x"])]), details("shapes", &[("z", ["Q", "T", "x"])])];
    let before = drawn(&map, None, own(opts(true)), (200.0, 100.0, 1), WHITE).0;
    for given in &empty {
        assert_eq!(drawn(&map, Some(given), own(opts(true)), (200.0, 100.0, 1), WHITE).0.data(), before.data());
    }
}

/// The code and the text a file gives a class beside its title, or alone, aren't drawn, which is said
/// with the classes counted.
#[test]
fn a_code_and_a_text_are_not_drawn_and_said() {
    let map = classed(GeometryType::Polygon, &[NAVY, SAND, NAVY]);
    let given = details("shapes", &[("a", ["Q", "Quartz", "in veins"]), ("b", ["", "", "alone"]), ("c", ["", "Clay", ""])]);
    let (_, (lines, said)) = drawn(&map, Some(&given), own(opts(false)), (300.0, 200.0, 1), WHITE);
    assert_eq!(lines.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Quartz", "b", "Clay"]);
    let want = "the code or text of 2 class(es) isn't drawn, only their titles".to_string();
    assert_eq!(said, [(Some(LossCode::DroppedLegendDetail), want)]);
}

/// When a file gives a class both a title and a `classLabels` text, the title is drawn and the
/// skipped `classLabels` text is said with the classes counted; a class with only a code or text
/// still draws its `classLabels` text.
#[test]
fn a_class_with_both_a_title_and_a_class_label_draws_the_title_and_says_so() {
    let map = classed(GeometryType::Polygon, &[NAVY, SAND]);
    let given = details("shapes", &[("a", ["", "Quartz", ""]), ("b", ["S", "", ""])]);
    let mut labels = rustgis_map::layout::ClassLabels::default();
    labels.by_layer.insert("shapes".into(), [("a".into(), "Label A".into()), ("b".into(), "Label B".into())].into());
    let o = LegendOptions { class_labels: &labels, ..own(opts(false)) };
    let (_, (lines, said)) = drawn(&map, Some(&given), o, (300.0, 200.0, 1), WHITE);
    assert_eq!(lines.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Quartz", "Label B"]);
    let want = "the code or text of 1 class(es) isn't drawn, only their titles; the classLabels text of 1 class(es) isn't drawn, as each has a title in classDetails".to_string();
    assert_eq!(said, [(Some(LossCode::DroppedLegendDetail), want)]);
}
