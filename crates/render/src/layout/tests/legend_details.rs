//! What a legend writes for a class (#5196): a code in its patch, a title in place of its label.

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

/// The text a file gives a class beside its title, or alone, isn't drawn, which is said with the
/// classes counted.
#[test]
fn a_text_is_not_drawn_and_said() {
    let map = classed(GeometryType::Polygon, &[NAVY, SAND, NAVY]);
    let given = details("shapes", &[("a", ["", "Quartz", "in veins"]), ("b", ["", "", "alone"]), ("c", ["", "Clay", ""])]);
    let (_, (lines, said)) = drawn(&map, Some(&given), own(opts(false)), (300.0, 200.0, 1), WHITE);
    assert_eq!(lines.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Quartz", "b", "Clay"]);
    let want = "the text of 2 class(es) isn't drawn".to_string();
    assert_eq!(said, [(Some(LossCode::DroppedLegendDetail), want)]);
}

/// When a file gives a class both a title and a `classLabels` text, the title is drawn and the
/// skipped `classLabels` text is said with the classes counted; a class with only a text
/// still draws its `classLabels` text.
#[test]
fn a_class_with_both_a_title_and_a_class_label_draws_the_title_and_says_so() {
    let map = classed(GeometryType::Polygon, &[NAVY, SAND]);
    let given = details("shapes", &[("a", ["", "Quartz", ""]), ("b", ["", "", "Sand"])]);
    let mut labels = rustgis_map::layout::ClassLabels::default();
    labels.by_layer.insert("shapes".into(), [("a".into(), "Label A".into()), ("b".into(), "Label B".into())].into());
    let o = LegendOptions { class_labels: &labels, ..own(opts(false)) };
    let (_, (lines, said)) = drawn(&map, Some(&given), o, (300.0, 200.0, 1), WHITE);
    assert_eq!(lines.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["Quartz", "Label B"]);
    let want = "the text of 1 class(es) isn't drawn; the classLabels text of 1 class(es) isn't drawn, as each has a title in classDetails"
        .to_string();
    assert_eq!(said, [(Some(LossCode::DroppedLegendDetail), want)]);
}

/// The box of pixels of `pm` in `area` near `c`, as `(left, top, right, bottom)`.
fn ink_box(pm: &Pixmap, area: Rect, c: Rgba) -> Option<(f32, f32, f32, f32)> {
    let near = |p: tiny_skia::PremultipliedColorU8| {
        [(p.red(), c.r()), (p.green(), c.g()), (p.blue(), c.b())].iter().all(|(a, b)| a.abs_diff(*b) <= 40)
    };
    let mut found: Option<(f32, f32, f32, f32)> = None;
    for y in area.top() as u32 + 3..area.bottom() as u32 - 3 {
        for x in area.left() as u32 + 3..area.right() as u32 - 3 {
            if pm.pixel(x, y).is_some_and(near) {
                let (l, t, r, b) = found.unwrap_or((f32::MAX, f32::MAX, 0.0, 0.0));
                found = Some((l.min(x as f32), t.min(y as f32), r.max(x as f32 + 1.0), b.max(y as f32 + 1.0)));
            }
        }
    }
    found
}

/// The patch, `width` × `height` points, of the row whose label is at `line`, in [`drawn`]'s legend.
fn patch_at(line: &(String, f32, f32, f32), width: f32, height: f32) -> Rect {
    let (swatch_in, label_in) = class_indents(true);
    let left = line.1 - (label_in - swatch_in + width) * 4.0;
    Rect::from_xywh(left, line.2 - height * 2.0, width * 4.0, height * 4.0).unwrap()
}

fn patched_to(width: f64, height: f64) -> LegendOptions<'static> {
    LegendOptions { patch: Patch::new(width, height), ..own(opts(false)) }
}

const BLACK: Rgba = Rgba::rgb(0, 0, 0);

/// A class's code is written in the middle of its patch, light on a dark one and dark on a light one,
/// and moves nothing else; a class with a code alone keeps its label.
#[test]
fn a_code_is_in_the_middle_of_its_patch_and_stands_out() {
    let map = classed(GeometryType::Polygon, &[NAVY, SAND]);
    let given = details("shapes", &[("a", ["H", "Quartz", ""]), ("b", ["HH", "", ""])]);
    let o = patched_to(30.0, 14.0);
    let plain = drawn(&map, None, o, (300.0, 200.0, 1), WHITE).1.0;
    let (pm, (lines, said)) = drawn(&map, Some(&given), o, (300.0, 200.0, 1), WHITE);
    assert_eq!(lines.iter().map(|l| l.0.as_str()).collect::<Vec<_>>(), ["H", "Quartz", "HH", "b"]);
    assert_eq!(((lines[1].1, lines[1].2), &lines[3], said), ((plain[0].1, plain[0].2), &plain[1], vec![]));
    for (row, ink, other) in [(1, WHITE, BLACK), (3, BLACK, WHITE)] {
        let patch = patch_at(&lines[row], 30.0, 14.0);
        let (l, t, r, b) = ink_box(&pm, patch, ink).unwrap_or_else(|| panic!("no code in row {row}"));
        assert_eq!(ink_box(&pm, patch, other), None, "row {row}");
        assert!(((l + r) - (patch.left() + patch.right())).abs() <= 3.0, "row {row}: {l}..{r} in {patch:?}");
        assert!(((t + b) - (patch.top() + patch.bottom())).abs() <= 3.0, "row {row}: {t}..{b} in {patch:?}");
    }
}

/// The ink is taken against what the patch shows: its stacked fills, and the page through a clear
/// or see-through one.
#[test]
fn a_codes_ink_follows_what_its_patch_shows() {
    let given = details("shapes", &[("a", ["H", "", ""])]);
    let written = |map: &Map, paper: Rgba| {
        let o = LegendOptions { patch: Patch { paper, ..Patch::new(30.0, 14.0) }, ..own(opts(false)) };
        let (pm, (lines, _)) = drawn(map, Some(&given), o, (300.0, 200.0, 1), paper);
        let patch = patch_at(&lines[1], 30.0, 14.0);
        (ink_box(&pm, patch, WHITE).is_some(), ink_box(&pm, patch, BLACK).is_some())
    };
    let (light, dark) = ((true, false), (false, true));
    let mut stacked = classed(GeometryType::Polygon, &[SAND]);
    assert_eq!(written(&stacked, WHITE), dark);
    stacked.layers[0].fill_layers = vec![rustgis_map::fills::FillLayer { color: Some(NAVY), ..Default::default() }];
    assert_eq!(written(&stacked, WHITE), light);
    // Lines a point wide: close together they darken the patch, far apart they don't.
    stacked.layers[0].fill_layers = vec![hatch(NAVY, 1.1)];
    assert!(!written(&stacked, WHITE).1);
    stacked.layers[0].fill_layers = vec![hatch(NAVY, 6.0)];
    assert!(written(&stacked, WHITE).1);
    let clear = classed(GeometryType::Polygon, &[NAVY.with_alpha(0)]);
    assert_eq!(written(&clear, SAND), dark);
    assert_eq!(written(&clear, NAVY), light);
    let mut faint = classed(GeometryType::Polygon, &[NAVY]);
    faint.layers[0].transparency = 80.0;
    assert_eq!(written(&faint, WHITE), dark);
}

/// A code too wide for its patch is written smaller, and left out and said when it would be less than
/// half the labels' size; one of a line's row, unless the legend gives it a box.
#[test]
fn a_code_with_no_room_or_no_box_is_said() {
    let one = |map: &Map, code: &str, o: LegendOptions| {
        let given = details("shapes", &[("a", [code, "", ""])]);
        let (_, (lines, said)) = drawn(map, Some(&given), o, (300.0, 200.0, 1), WHITE);
        (lines.iter().find(|l| l.0 == code).map(|l| l.3), said.into_iter().map(|s| s.1).collect::<Vec<_>>())
    };
    let map = classed(GeometryType::Polygon, &[NAVY]);
    let (Some(short), said) = one(&map, "Q", patched_to(24.0, 14.0)) else { panic!("no code") };
    assert_eq!(said, Vec::<String>::new());
    let (Some(long), said) = one(&map, "NP3sg", patched_to(24.0, 14.0)) else { panic!("no code") };
    assert_eq!(said, Vec::<String>::new());
    assert!(long < short && long >= short / 2.0, "{long} {short}");
    let cramped = "the code of 1 class(es) isn't drawn, as its patch has no room for it: a larger one (patchWidth, patchHeight) or a shorter code gives it some";
    assert_eq!(one(&map, "NP3sg_mucajai", patched_to(24.0, 14.0)), (None, vec![cramped.to_string()]));
    assert_eq!(one(&map, "NP3sg_mucajai", patched_to(100.0, 14.0)), (Some(short), vec![]));
    let lines = classed(GeometryType::Polyline, &[NAVY]);
    let no_box = "the code of 1 class(es) isn't drawn, as a line or point row has no box to write it in";
    assert_eq!(one(&lines, "Q", patched_to(24.0, 14.0)), (None, vec![no_box.to_string()]));
    let mut patches = rustgis_map::layout::LegendPatches::default();
    let shape = Some(rustgis_map::layout::PatchForm::Box);
    let patch = rustgis_map::layout::LegendPatch { shape, ..Default::default() };
    patches.by_layer.insert("shapes".into(), rustgis_map::layout::LayerPatches::Layer(patch));
    assert_eq!(one(&lines, "Q", LegendOptions { patches: &patches, ..patched_to(24.0, 14.0) }), (Some(short), vec![]));
}

/// A short code has room in the patch a legend has by default, in a circle, in a low one and beside
/// larger labels, at any resolution; not in one its outline fills.
#[test]
fn a_short_code_is_drawn_whatever_the_patch_and_the_resolution() {
    use rustgis_map::layout::LegendPatchShape;
    let mut map = classed(GeometryType::Polygon, &[SAND]);
    let written = |map: &Map, code: &str, o: LegendOptions, ppp: f32| {
        let given = details("shapes", &[("a", [code, "", ""])]);
        let _ = crate::approximations::take();
        LINES_AT.set(Some(Vec::new()));
        crate::canvas::with_canvas(&mut Pixmap::new(1600, 1600).unwrap(), |c| {
            let r = Rect::from_xywh(0.0, 0.0, 300.0 * ppp, 200.0 * ppp).unwrap();
            legend_headed(c, r, map, (("", ""), 1, LegendFit::Manual, (&[], Some(&given))), None, o, INK, f64::from(ppp), false);
        });
        let lines = LINES_AT.take().unwrap_or_default();
        let size = |t: &str| lines.iter().find(|l| l.0 == t).map(|l| l.3);
        (size(code).map(|px| px / size("a").unwrap()), crate::approximations::take().len())
    };
    let larger = LegendStyles { label: LegendLevel { size: Some(1.25), ..Default::default() }, ..Default::default() };
    let circle = Patch { shape: LegendPatchShape::Circle, ..Patch::default() };
    for (code, o) in [
        ("Qg", own(opts(false))),
        ("Q", LegendOptions { patch: circle, ..own(opts(false)) }),
        ("Qg", LegendOptions { styles: larger, ..own(opts(false)) }),
        ("Qg", patched_to(16.0, 7.0)),
    ] {
        let sizes = [0.35, 1.0, 2.0, 4.0].map(|ppp| written(&map, code, o, ppp));
        let (Some(first), 0) = sizes[0] else { panic!("{:?}: {sizes:?}", o.patch) };
        assert!(sizes.iter().all(|(k, said)| k.is_some_and(|k| (k - first).abs() < 1e-3) && *said == 0), "{:?}: {sizes:?}", o.patch);
    }
    if let rustgis_map::Renderer::Unique { classes, .. } = &mut map.layers[0].renderer {
        classes[0].1.stroke_width = 8.0;
    }
    assert_eq!(written(&map, "Qg", own(opts(false)), 4.0), (None, 1));
    // A circular patch's outline shrinks the inner circle before inscribing the code's box.
    let big_circle = LegendOptions { patch: Patch { shape: LegendPatchShape::Circle, ..Patch::new(16.0, 16.0) }, ..own(opts(false)) };
    if let rustgis_map::Renderer::Unique { classes, .. } = &mut map.layers[0].renderer {
        classes[0].1.stroke_width = 0.0;
    }
    let (Some(plain_circle), 0) = written(&map, "Qg", big_circle, 4.0) else { panic!("plain circle code") };
    if let rustgis_map::Renderer::Unique { classes, .. } = &mut map.layers[0].renderer {
        classes[0].1.stroke_width = 4.0;
    }
    let (Some(outlined_circle), 0) = written(&map, "Qg", big_circle, 4.0) else { panic!("outlined circle code") };
    assert!(outlined_circle < plain_circle * 0.8, "{outlined_circle} vs {plain_circle}");
}

/// A raster's class has a box too, and a legend's halo leaves its code as it is.
#[test]
fn a_raster_class_has_its_code_and_a_halo_draws_none_behind_it() {
    let map = classes_map(1);
    let (layer, class) = (map.layers[0].name.clone(), class_row_labels(&map.layers[0])[0].clone());
    let given = details(&layer, &[(class.as_str(), ["Q", "", ""])]);
    let o = patched_to(24.0, 14.0);
    let halo = rustgis_map::layout::TextHalo { on: true, color: Some(Rgba::rgb(255, 0, 0)), ..Default::default() };
    let (plain, (lines, said)) = drawn(&map, Some(&given), o, (300.0, 200.0, 1), WHITE);
    assert_eq!((lines[0].0.as_str(), lines.len(), said), ("Q", 2, vec![]));
    let (haloed, (again, _)) = drawn(&map, Some(&given), LegendOptions { halo, ..o }, (300.0, 200.0, 1), WHITE);
    assert_eq!(again, lines);
    let patch = patch_at(&lines[1], 24.0, 14.0);
    for y in patch.top() as u32 + 2..patch.bottom() as u32 - 2 {
        for x in patch.left() as u32 + 2..patch.right() as u32 - 2 {
            assert_eq!(plain.pixel(x, y), haloed.pixel(x, y), "{x}, {y}");
        }
    }
}
