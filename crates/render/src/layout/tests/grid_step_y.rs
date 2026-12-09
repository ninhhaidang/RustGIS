//! A layout grid's own step between the lines across (#4019).

use super::*;
use rustgis_map::layout::Grid;

/// How many lines run up and across a graticule over 0–40° each way.
fn counts(g: &Grid) -> (usize, usize) {
    let ext = Extent { min_x: 0.0, min_y: 0.0, max_x: 40.0, max_y: 40.0 };
    let mut lines = Vec::new();
    graticule_lines(g, ext, false, &mut lines);
    (lines.iter().filter(|l| l.2).count(), lines.iter().filter(|l| !l.2).count())
}

#[test]
fn a_graticule_without_a_y_step_keeps_one_step_both_ways() {
    assert_eq!(counts(&Grid { step: 10.0, ..Grid::default() }), (5, 5));
    // 0 and none are the same: the first step's.
    assert_eq!(counts(&Grid { step: 10.0, step_y: Some(0.0), ..Grid::default() }), (5, 5));
}

/// The lines across have a count of their own, not what the lines up leave of one.
#[test]
fn a_fine_step_up_leaves_the_lines_across_their_own_count() {
    // 0.25° up is 161 lines; 0.125° across is 321, all drawn. (A step that would take 200 or more
    // is widened, #4068, so the shared budget of 400 can't cut the lines across short any more.)
    assert_eq!(counts(&Grid { step: 0.25, step_y: Some(0.125), ..Grid::default() }), (161, 321));
    assert_eq!(counts(&Grid { step: 0.25, ..Grid::default() }), (161, 161));
    // A step across that isn't above zero is no step across, for the budget too.
    assert_eq!(counts(&Grid { step: 0.25, step_y: Some(0.0), ..Grid::default() }), (161, 161));
    assert_eq!(counts(&Grid { step: 0.25, step_y: Some(-1.0), ..Grid::default() }), (161, 161));
}

#[test]
fn a_measured_grid_spaces_its_northings_by_the_y_step() {
    use rustgis_map::layout::GridKind;
    let tr = rustgis_data::raster::Crs::parse("EPSG:25832").unwrap().transformer().unwrap();
    let frame: Vec<Coord> = [(8.71, 47.49), (8.75, 47.49), (8.75, 47.51), (8.71, 47.51)].iter().map(|&(x, y)| Coord::new(x, y)).collect();
    let counts = |g: &Grid| {
        let mut lines = Vec::new();
        measured_lines(g, &tr, &frame, false, &mut lines);
        (lines.iter().filter(|l| l.2).count(), lines.iter().filter(|l| !l.2).count())
    };
    let one = Grid { kind: GridKind::Measured, crs: Some("EPSG:25832".into()), step: 1000.0, ..Grid::default() };
    let (up, across) = counts(&one);
    let (up_y, across_y) = counts(&Grid { step_y: Some(500.0), ..one });
    assert_eq!(up_y, up, "the lines up keep their step");
    assert!(across_y > across, "{across_y} northings at 500 m against {across} at 1 km");
}

#[test]
fn an_mgrs_grid_has_one_step_whatever_a_file_says() {
    use rustgis_map::layout::GridKind;
    let g = Grid { kind: GridKind::Measured, mgrs: true, step: 1000.0, step_y: Some(50.0), ..Grid::default() };
    let wide = Grid { step_y: None, ..g.clone() };
    let mut with = Vec::new();
    let mut without = Vec::new();
    let tr = rustgis_data::raster::Crs::parse("EPSG:32632").unwrap().transformer().unwrap();
    let frame = [Coord::new(9.0, 47.0), Coord::new(9.1, 47.0), Coord::new(9.1, 47.1), Coord::new(9.0, 47.1)];
    measured_lines(&g, &tr, &frame, false, &mut with);
    measured_lines(&wide, &tr, &frame, false, &mut without);
    assert!(!with.is_empty());
    assert_eq!(with, without, "the same lines, whatever step across a file gives");
}

#[test]
fn a_graticule_spaces_the_lines_across_by_its_y_step() {
    let g = Grid { step: 10.0, step_y: Some(5.0), ..Grid::default() };
    assert_eq!(counts(&g), (5, 9));
    // The labels of each way follow its own step: 2.5° needs a decimal, 10° doesn't.
    let ext = Extent { min_x: 0.0, min_y: 0.0, max_x: 40.0, max_y: 40.0 };
    let mut lines = Vec::new();
    graticule_lines(&Grid { step: 10.0, step_y: Some(2.5), hemisphere: false, ..Grid::default() }, ext, false, &mut lines);
    let up = lines.iter().find(|l| l.2 && l.1.contains("10")).expect("a longitude");
    let across = lines.iter().find(|l| !l.2 && l.1.contains("2.5")).expect("a latitude at 2.5");
    assert!(!up.1.contains('.'), "{}", up.1);
    assert!(across.1.contains('.'), "{}", across.1);
}
