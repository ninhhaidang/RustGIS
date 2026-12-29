//! A legend's names and labels broken into lines at a width (#3854).

use super::*;
use rustgis_map::layout::{LegendLevel, LegendStyles};

const LONG: &str = "Protected areas for sustainable use and conservation";
/// The width the tests wrap to, in mm.
const WRAP: f64 = 30.0;

/// A polygon layer named `name`, drawn in one red symbol without an outline.
fn one(name: &str) -> Map {
    let fill =
        rustgis_map::Symbol { fill: Rgba::rgb(255, 0, 0), stroke_width: 0.0, ..rustgis_map::Symbol::default_for(GeometryType::Polygon, 0) };
    shape_legend_map(GeometryType::Polygon, |l| {
        l.name = name.into();
        l.renderer = rustgis_map::Renderer::Single(fill);
    })
}

/// A polygon layer named `name` in one class a value of `values`.
fn classes(name: &str, values: &[&str]) -> Map {
    let symbol = rustgis_map::Symbol::default_for(GeometryType::Polygon, 0);
    shape_legend_map(GeometryType::Polygon, |l| {
        l.name = name.into();
        l.renderer = rustgis_map::Renderer::Unique {
            field: "g".into(),
            classes: values.iter().map(|v| (v.to_string(), symbol)).collect(),
            other: symbol,
            ramp: rustgis_map::Ramp::Ember,
            class_labels: Default::default(),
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
    })
}

fn wrapping(mm: f64) -> LegendOptions<'static> {
    LegendOptions { wrap: Some(mm), hide_other: true, ..opts(true) }
}

fn plain() -> LegendOptions<'static> {
    LegendOptions { hide_other: true, ..opts(true) }
}

/// Of each row of `map`'s legend as `o` measures it: its lines and its height.
fn rows_of(map: &Map, o: LegendOptions) -> Vec<(Vec<String>, f32)> {
    let rows = legend_rows(map, None, &o);
    let sides = symbol_sides(&rows, o.scale);
    let sizes = RowSizes::of(&rows, &sides, o.size, o.look());
    let m = Measured::new(&rows, &sides, &sizes);
    m.lines.iter().cloned().zip(m.heights.iter().copied()).collect()
}

fn width_of(map: &Map, o: LegendOptions) -> f32 {
    let rows = legend_rows(map, None, &o);
    let sides = symbol_sides(&rows, o.scale);
    let sizes = RowSizes::of(&rows, &sides, o.size, o.look());
    widest(Measured::new(&rows, &sides, &sizes))
}

fn pitch(pt: f32) -> f32 {
    (line_pitch_mm(f64::from(pt)) * PT_PER_MM) as f32
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

/// The legend of `map` under `o`, in a box `h` units high, a unit a pixel, on white.
fn drawn(map: &Map, o: LegendOptions, h: f32) -> Pixmap {
    let mut pm = Pixmap::new(600, 600).unwrap();
    pm.fill(tiny_skia::Color::WHITE);
    crate::canvas::with_canvas(&mut pm, |c| legend(c, Rect::from_xywh(0.0, 0.0, 600.0, h).unwrap(), map, ("", 1), None, o, 1.0));
    pm
}

/// The rows of pixels with ink right of `left`.
fn inked_rows(pm: &Pixmap, left: u32) -> Vec<u32> {
    (0..pm.height()).filter(|&y| (left..pm.width()).any(|x| pm.pixel(x, y).is_some_and(|p| p.red() < 128))).collect()
}

/// Right of a one-symbol row's patch.
const TEXT_FROM: u32 = 21;

#[test]
fn a_long_name_is_broken_within_the_width_and_its_row_grows_by_its_lines() {
    let map = one(LONG);
    let before = rows_of(&map, plain());
    let after = rows_of(&map, wrapping(WRAP));
    let (lines, height) = &after[0];
    assert!(lines.len() >= 2, "{lines:?}");
    assert_eq!(lines.join(" "), LONG);
    for line in lines {
        let w = text::measure(line, LEGEND_NAME_PT, false);
        assert!(f64::from(w) <= WRAP * PT_PER_MM + 0.5, "{line}: {w}");
    }
    assert!(close(*height, before[0].1 + (lines.len() - 1) as f32 * pitch(LEGEND_NAME_PT)), "{height}");
    assert!(width_of(&map, wrapping(WRAP)) < width_of(&map, plain()) - 50.0);
}

#[test]
fn a_name_that_fits_keeps_its_row() {
    let map = one("Parks");
    let (before, after) = (rows_of(&map, plain()), rows_of(&map, wrapping(WRAP)));
    assert_eq!(after[0].0, Vec::<String>::new(), "no copy of a name that isn't broken");
    assert!(close(before[0].1, after[0].1));
    assert!(close(width_of(&map, plain()), width_of(&map, wrapping(WRAP))));
    assert!(drawn(&map, plain(), 600.0).data() == drawn(&map, wrapping(WRAP), 600.0).data());
}

#[test]
fn a_head_and_its_class_labels_are_broken_at_their_own_sizes() {
    let map = classes(LONG, &[LONG, "z"]);
    let before = rows_of(&map, plain());
    let after = rows_of(&map, wrapping(WRAP));
    assert_eq!(after.len(), 3);
    for (i, pt) in [(0, LEGEND_NAME_PT), (1, LEGEND_LABEL_PT)] {
        let (lines, height) = &after[i];
        assert!(lines.len() >= 2, "row {i}: {lines:?}");
        assert!(close(*height, before[i].1 + (lines.len() - 1) as f32 * pitch(pt)), "row {i}: {height}");
    }
    assert!(close(after[2].1, before[2].1));
}

#[test]
fn a_word_wider_than_the_width_is_broken_inside_and_a_written_line_break_is_kept() {
    let word = "a".repeat(80);
    let (lines, _) = &rows_of(&one(&word), wrapping(WRAP))[0];
    assert!(lines.len() >= 2 && lines.concat() == word, "{lines:?}");
    let (lines, _) = &rows_of(&one("North\nSouth"), wrapping(WRAP))[0];
    assert_eq!(lines, &["North", "South"]);
}

#[test]
fn a_larger_or_bolder_level_breaks_at_its_own_measure() {
    let map = one(LONG);
    let large = LegendStyles { layer: LegendLevel { size: Some(2.0), ..Default::default() }, ..Default::default() };
    let usual = rows_of(&map, wrapping(WRAP))[0].0.len();
    let larger = rows_of(&map, LegendOptions { styles: large, ..wrapping(WRAP) })[0].0.len();
    assert!(larger > usual, "{larger} > {usual}");
}

#[test]
fn every_line_is_drawn_and_the_next_row_starts_under_the_last() {
    let mut map = one(LONG);
    let below = one("Zzzz");
    map.layers.extend(below.layers);
    let rows = rows_of(&map, wrapping(WRAP));
    assert!(rows[0].0.len() >= 2, "{rows:?}");
    let first = rows[0].1;
    let pm = drawn(&map, wrapping(WRAP), 600.0);
    // Each line of the first row, centred a pitch apart from the middle of its usual row.
    for (i, _) in rows[0].0.iter().enumerate() {
        let middle = (LEGEND_ROW / 2.0 + pitch(LEGEND_NAME_PT) * i as f32) as u32;
        assert!(inked_rows(&pm, TEXT_FROM).iter().any(|y| y.abs_diff(middle) <= 2), "line {i}");
    }
    let second = (first + LEGEND_ROW / 2.0) as u32;
    assert!(inked_rows(&pm, TEXT_FROM).iter().any(|y| y.abs_diff(second) <= 2), "the next row");
}

#[test]
fn a_patch_stays_beside_the_first_line() {
    assert!(rows_of(&one(LONG), wrapping(WRAP))[0].0.len() >= 2);
    let pm = drawn(&one(LONG), wrapping(WRAP), 600.0);
    let red: Vec<u32> =
        (0..pm.height()).filter(|&y| (0..16).any(|x| pm.pixel(x, y).is_some_and(|p| p.red() > 200 && p.green() < 60))).collect();
    assert!(!red.is_empty() && red.iter().all(|&y| (y as f32) < LEGEND_ROW), "{red:?}");
}

#[test]
fn a_row_the_box_has_no_height_for_is_left_out_whole() {
    let map = one(LONG);
    let height = rows_of(&map, wrapping(WRAP))[0].1;
    assert!(inked_rows(&drawn(&map, wrapping(WRAP), height), 0).len() > 10);
    assert_eq!(inked_rows(&drawn(&map, wrapping(WRAP), height - 2.0), 0), Vec::<u32>::new());
}

#[test]
fn a_wrapped_row_stays_in_one_column() {
    let values = [LONG.to_string(), format!("{LONG} b"), format!("{LONG} c")];
    let map = classes("g", &values.each_ref().map(String::as_str));
    let rows = legend_rows(&map, None, &wrapping(WRAP));
    let sides = symbol_sides(&rows, 1e6);
    let sizes = RowSizes::of(&rows, &sides, 1.0, wrapping(WRAP).look());
    let m = Measured::new(&rows, &sides, &sizes);
    let (starts, tallest) = balanced(m, 2, f32::INFINITY);
    assert_eq!(starts.len(), 2);
    let columns: f32 = column_widths(m, &starts).iter().sum();
    assert!(columns < 2.0 * width_of(&map, plain()));
    assert!(tallest >= m.heights[0] + m.heights[1], "whole rows: {tallest}");
}

#[test]
fn in_one_row_the_tallest_sets_the_height_and_first_lines_align() {
    let mut map = one(LONG);
    map.layers.extend(one("Parks").layers);
    let o = || LegendOptions { one_row: true, ..wrapping(WRAP) };
    let rows = rows_of(&map, o());
    // The entries, of the rows the legend lays: those with a swatch.
    let entry: Vec<bool> = legend_rows(&map, None, &o()).iter().map(|row| matches!(row, LegendRow::Plain(..))).collect();
    let entries: Vec<&(Vec<String>, f32)> = rows.iter().zip(entry).filter(|(_, entry)| *entry).map(|(row, _)| row).collect();
    assert_eq!(entries.len(), 2);
    assert!(close(entries[0].1, entries[1].1), "{entries:?}");
    // Both patches are at the same height, beside their first lines.
    let pm = drawn(&map, o(), 600.0);
    let red = |p: tiny_skia::PremultipliedColorU8| p.red() > 200 && p.green() < 60 && p.blue() < 60;
    let tops: Vec<u32> = (0..pm.width()).filter_map(|x| (0..pm.height()).find(|&y| pm.pixel(x, y).is_some_and(red))).collect();
    // Within the pixel an edge can differ by; a line apart is 15.
    assert!(!tops.is_empty() && tops.iter().all(|&y| y.abs_diff(tops[0]) <= 1), "{tops:?}");
    assert!(tops[0] < LEGEND_ROW as u32);
}

#[test]
fn in_one_row_a_wrapped_name_over_classes_moves_every_entry_down_alike() {
    let mut map = classes(LONG, &["a", "b"]);
    map.layers.extend(one("Parks").layers);
    let rows = rows_of(&map, LegendOptions { one_row: true, ..wrapping(WRAP) });
    let named = rows.iter().find(|(lines, _)| lines.len() > 1).expect("a wrapped name").1;
    let short = rows.iter().filter(|(lines, height)| lines.len() <= 1 && close(*height, named)).count();
    assert!(short >= 2, "the other columns' name lines are as tall: {rows:?}");
}

#[test]
fn a_fit_breaks_anew_at_each_size_it_tries() {
    let map = one(LONG);
    let rows = legend_rows(&map, None, &wrapping(WRAP));
    let look = wrapping(WRAP).look();
    let (lines, full) = rows_of(&map, wrapping(WRAP))[0].clone();
    assert!(lines.len() >= 2, "{lines:?}");
    let fitted = fit_legend_patched(&rows, look, (1, LegendFit::AdjustSize), (600.0, full - 1.0), (1e6, 9.0));
    assert!(fitted.fits() && fitted.text_size < 9.0, "{fitted:?}");
    let small = LegendOptions { size: fitted.size, text_size: fitted.text_size, ..wrapping(WRAP) };
    assert!(rows_of(&map, small)[0].1 <= full - 1.0);
}

#[test]
fn a_halo_is_drawn_behind_every_line() {
    let map = one(LONG);
    let halo = rustgis_map::layout::TextHalo { on: true, width: 4.0, color: Some(Rgba::rgb(255, 0, 255)), ..Default::default() };
    let count = rows_of(&map, wrapping(WRAP))[0].0.len();
    assert!(count >= 2);
    let pm = drawn(&map, LegendOptions { halo, ..wrapping(WRAP) }, 600.0);
    let magenta = |p: tiny_skia::PremultipliedColorU8| p.red() > 200 && p.green() < 60 && p.blue() > 200;
    for i in 0..count {
        let middle = (LEGEND_ROW / 2.0 + pitch(LEGEND_NAME_PT) * i as f32) as u32;
        assert!((TEXT_FROM..pm.width()).any(|x| (middle - 7..middle + 7).any(|y| pm.pixel(x, y).is_some_and(magenta))), "line {i}");
    }
}

/// Every width a legend may be given, a tenth of a mm apart over those that break this name: no
/// line is wider than it, measured as the legend lays its columns out, in any face.
#[test]
fn no_broken_line_is_wider_than_the_width_in_any_face() {
    let map = one(LONG);
    let serif = text::Face { serif: true, ..Default::default() };
    let bold = LegendStyles { layer: LegendLevel { bold: Some(true), ..Default::default() }, ..Default::default() };
    for (face, styles) in [(text::Face::default(), LegendStyles::default()), (serif, LegendStyles::default()), (serif, bold)] {
        for tenth in 150..600 {
            let mm = f64::from(tenth) / 10.0;
            let (lines, _) = rows_of(&map, LegendOptions { face, styles, ..wrapping(mm) }).remove(0);
            for line in lines {
                let w = text::measure_in(&line, LEGEND_NAME_PT, level_face(styles.layer, face, false));
                assert!(f64::from(w) <= mm * PT_PER_MM + 0.05, "{mm} mm, {face:?}: {line}: {w}");
            }
        }
    }
}

#[test]
fn a_name_that_would_take_more_than_200_lines_stays_on_one() {
    let name = "word ".repeat(400);
    let map = one(&name);
    let (lines, height) = rows_of(&map, wrapping(5.0)).remove(0);
    assert_eq!(lines, Vec::<String>::new());
    assert!(close(height, rows_of(&map, plain())[0].1), "{height}");
    assert!(close(width_of(&map, wrapping(5.0)), width_of(&map, plain())));
}

#[test]
fn a_point_symbol_taller_than_its_name_stays_beside_the_first_line() {
    let map = shape_legend_map(GeometryType::Polygon, |l| l.name = LONG.into());
    let mut map = map;
    let mut points = rustgis_data::Dataset::new(LONG, GeometryType::Point, vec![]);
    points.push(Some(rustgis_data::Geometry::Point(Coord::new(0.0, 0.0))), vec![]);
    map.layers.clear();
    map.add_dataset(points);
    map.layers[0].renderer =
        rustgis_map::Renderer::Single(rustgis_map::Symbol { size: 30.0, ..rustgis_map::Symbol::default_for(GeometryType::Point, 0) });
    let before = rows_of(&map, plain()).remove(0).1;
    let (lines, height) = rows_of(&map, wrapping(WRAP)).remove(0);
    assert!(before > LEGEND_ROW && lines.len() >= 2, "{before} {lines:?}");
    assert!(close(height, before + (lines.len() - 1) as f32 * pitch(LEGEND_NAME_PT)), "{height}");
}

#[test]
fn in_one_row_a_wrapped_name_spans_its_columns() {
    let mut map = classes(LONG, &["a", "b"]);
    map.layers.extend(one("Parks").layers);
    let across_of = |o: LegendOptions| {
        let rows = legend_rows(&map, None, &o);
        let sides = symbol_sides(&rows, o.scale);
        let sizes = RowSizes::of(&rows, &sides, o.size, o.look());
        let m = Measured::new(&rows, &sides, &sizes);
        across(m, &balanced(m, 1, f32::INFINITY).0)
    };
    let one_row = |mm: Option<f64>| LegendOptions { one_row: true, wrap: mm, hide_other: true, ..opts(true) };
    assert!(across_of(one_row(Some(WRAP))) < across_of(one_row(None)) - 40.0);
}

#[test]
fn a_character_wider_than_the_width_has_a_line_of_its_own() {
    // At six times the usual size, a capital W alone is past 5 mm.
    let (lines, _) = rows_of(&one("WWW"), LegendOptions { size: 6.0, text_size: 54.0, ..wrapping(5.0) }).remove(0);
    assert_eq!(lines, ["W", "W", "W"]);
    assert!(f64::from(text::measure("W", LEGEND_NAME_PT * 6.0, false)) > 5.0 * PT_PER_MM);
}

/// A name broken at a width can be narrower at a middle size than at the least one, whose smaller
/// letters put more words on a line: a fit that shrinks the text finds that size.
#[test]
fn a_fit_finds_a_middle_size_where_broken_rows_are_narrower_than_at_the_least() {
    let map = one("CCCC CCCC");
    let at = |mm: f64, pt: f64| width_of(&map, LegendOptions { size: legend_size(pt), text_size: pt, ..wrapping(mm) });
    let (mm, pt) = (50..300)
        .flat_map(|tenth| (1..20).map(move |step| (f64::from(tenth) / 10.0, 4.0 + 0.25 * f64::from(step))))
        .find(|&(mm, pt)| at(mm, pt) < at(mm, 4.0) - 1.0 && at(mm, pt) < at(mm, 9.0) - 1.0)
        .expect("a width that breaks the name at a middle size and not at the least");
    let rows = legend_rows(&map, None, &wrapping(mm));
    let room = (at(mm, pt) + 0.5, 600.0);
    for fit in [LegendFit::AdjustSize, LegendFit::AdjustColumnsAndSize] {
        let fitted = fit_legend_patched(&rows, wrapping(mm).look(), (1, fit), room, (1e6, 9.0));
        assert!(fitted.fits() && fitted.text_size >= pt, "{mm} mm, {pt} pt, {fit:?}: {fitted:?}");
    }
    // In a room no size is short enough for, the least size is what is left, as without a width.
    let fitted = fit_legend_patched(&rows, wrapping(mm).look(), (1, LegendFit::AdjustSize), (room.0, 1.0), (1e6, 9.0));
    assert!(!fitted.fits() && fitted.text_size == 4.0, "{fitted:?}");
}

/// A legend with a width that breaks none of its names fits as without one: the sizes between its
/// ends are not tried, as no smaller text can make a row of it narrower.
#[test]
fn a_fit_that_breaks_no_name_tries_no_more_sizes_than_without_a_width() {
    let map = classes("g", &["a", "b", "c"]);
    let measured = |wrap: Option<f64>| {
        let o = LegendOptions { wrap, ..plain() };
        let rows = legend_rows(&map, None, &o);
        TEXT_MEASURES.with(|n| n.set(0));
        let fitted = fit_legend_patched(&rows, o.look(), (1, LegendFit::AdjustSize), (1.0, 600.0), (1e6, 100.0));
        assert!(!fitted.fits(), "{fitted:?}");
        TEXT_MEASURES.with(std::cell::Cell::get)
    };
    assert_eq!(measured(Some(2000.0)), measured(None));
}

/// The width offered to start a wrap from is the room a class label has: the box less the patch and
/// the label's indent, and one column's share of it with several (#3854).
#[test]
fn the_wrap_room_is_what_a_label_has_in_its_column() {
    let pt = rustgis_map::layout::LEGEND_TEXT_PT;
    let patch = f64::from(LEGEND_SWATCH);
    let (indent, gap) = (f64::from(class_indents(false).1), f64::from(LEGEND_COLUMN_GAP));
    let near = |a: f64, b: f64| assert!((a - b).abs() < 1e-9, "{a} against {b}");
    near(legend_wrap_room_mm(60.0, 1, pt, patch), 60.0 - (patch + indent) / PT_PER_MM);
    near(legend_wrap_room_mm(80.0, 2, pt, patch), (80.0 * PT_PER_MM - gap) / 2.0 / PT_PER_MM - (patch + indent) / PT_PER_MM);
    // A patch and indent twice the size take twice as much of the box, so the room is less.
    let big = legend_wrap_room_mm(60.0, 1, pt * 2.0, patch);
    assert!(big < legend_wrap_room_mm(60.0, 1, pt, patch), "{big}");
    // No column count of 0, and never a negative room in a box the patch fills.
    near(legend_wrap_room_mm(60.0, 0, pt, patch), legend_wrap_room_mm(60.0, 1, pt, patch));
    assert_eq!(legend_wrap_room_mm(2.0, 1, pt, patch), 0.0);
}
