//! A graticule step too fine for its frame is widened, not cut off (#4068).

use super::*;
use rustgis_map::layout::Grid;

/// The lines of a graticule over 0-40° each way: the longitudes of those up and the latitudes of
/// those across.
fn drawn(g: &Grid) -> (Vec<f64>, Vec<f64>) {
    let ext = Extent { min_x: 0.0, min_y: 0.0, max_x: 40.0, max_y: 40.0 };
    let mut lines = Vec::new();
    graticule_lines(g, ext, false, &mut lines);
    let at = |up: bool, f: fn(&Coord) -> f64| lines.iter().filter(|l| l.2 == up).filter_map(|l| l.0.first().map(f)).collect();
    (at(true, |c| c.x), at(false, |c| c.y))
}

#[test]
fn a_graticule_finer_than_its_frame_is_widened_not_cut_off() {
    // 0.01° over 40° is 4,000 lines each way; the first 200 reached only 2°.
    let (up, across) = drawn(&Grid { step: 0.01, ..Grid::default() });
    for (name, lines) in [("up", &up), ("across", &across)] {
        let top = lines.iter().copied().fold(f64::MIN, f64::max);
        assert!(top >= 39.0, "the lines {name} reach {top}° of 40°");
        assert!(lines.len() <= 200, "{} lines {name}", lines.len());
        assert!(lines.windows(2).all(|w| w[1] - w[0] > 0.01), "the lines {name} are widened");
    }
    // A step across of its own is widened on its own: the lines up keep theirs.
    let (up, across) = drawn(&Grid { step: 10.0, step_y: Some(0.005), ..Grid::default() });
    assert_eq!(up.len(), 5);
    assert!(across.iter().copied().fold(f64::MIN, f64::max) >= 39.0 && across.len() <= 400, "{}", across.len());
}

#[test]
fn a_widened_step_is_said_once_and_a_step_that_fits_is_not() {
    use rustgis_data::loss::LossCode;
    crate::approximations::take();
    drawn(&Grid { step: 0.25, step_y: Some(0.125), ..Grid::default() });
    assert!(crate::approximations::take().is_empty(), "steps that fit say nothing");
    // The lines up and across both widened, in two frames: one notice, naming the first step.
    drawn(&Grid { step: 0.01, ..Grid::default() });
    drawn(&Grid { step: 0.02, ..Grid::default() });
    let said = crate::approximations::take();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].loss, Some(LossCode::ChangedGridStep));
    assert!(said[0].text.contains("step of 0.01° is too fine") && said[0].text.contains("drawn at 1°"), "{}", said[0].text);
}

/// A frame whose step up and step across are both widened says each: the second widening isn't
/// lost behind the first's notice.
#[test]
fn both_ways_widened_on_one_frame_are_each_said() {
    crate::approximations::take();
    drawn(&Grid { step: 0.01, step_y: Some(0.005), ..Grid::default() });
    let said = crate::approximations::take();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().any(|n| n.text.contains("step of 0.01° is too fine")), "{said:?}");
    assert!(said.iter().any(|n| n.text.contains("step across of 0.005° is too fine")), "{said:?}");
}

#[test]
fn hostile_graticule_steps_are_widened_within_the_caps() {
    // The finest step over the whole world, and a frame with no extent to speak of.
    let world = Extent { min_x: -180.0, min_y: -90.0, max_x: 180.0, max_y: 90.0 };
    for ext in [
        world,
        Extent { min_x: 0.0, min_y: 0.0, max_x: f64::INFINITY, max_y: 1.0 },
        Extent { min_x: 0.0, min_y: 0.0, max_x: 1e300, max_y: 1e300 },
    ] {
        let mut lines = Vec::new();
        graticule_lines(&Grid { step: 1e-300, step_y: Some(f64::MIN_POSITIVE), ..Grid::default() }, ext, false, &mut lines);
        assert!(lines.iter().filter(|l| l.2).count() <= 200 && lines.iter().filter(|l| !l.2).count() <= 400);
    }
    crate::approximations::take();
}

/// A graticule over a 1° wide, 40° tall frame: how many lines run up and across.
fn narrow(g: &Grid) -> (usize, usize) {
    let ext = Extent { min_x: 0.0, min_y: 0.0, max_x: 1.0, max_y: 40.0 };
    let mut lines = Vec::new();
    graticule_lines(g, ext, false, &mut lines);
    (lines.iter().filter(|l| l.2).count(), lines.iter().filter(|l| !l.2).count())
}

#[test]
fn each_way_of_a_graticule_with_a_step_across_is_widened_over_its_own_length() {
    use rustgis_data::loss::LossCode;
    crate::approximations::take();
    // 0.01° over the frame's 1° width is 101 lines, which fit; the 40° it is tall don't matter to them.
    assert_eq!(narrow(&Grid { step: 0.01, step_y: Some(1.0), ..Grid::default() }), (101, 41));
    assert!(crate::approximations::take().is_empty(), "nothing widened, nothing said");
    // Without a step across the lines keep one step both ways, widened over the longer side.
    let (up, across) = narrow(&Grid { step: 0.01, ..Grid::default() });
    assert!(up <= 41 && across <= 41, "{up} lines up, {across} across");
    let said = crate::approximations::take();
    assert_eq!(said.len(), 1, "{said:?}");
    assert_eq!(said[0].loss, Some(LossCode::ChangedGridStep));
}

/// How many lines run up and across a graticule over `ext`, and the first step between those up.
fn over(g: &Grid, ext: Extent) -> (usize, usize, Option<f64>) {
    let mut lines = Vec::new();
    graticule_lines(g, ext, false, &mut lines);
    let up: Vec<f64> = lines.iter().filter(|l| l.2).filter_map(|l| l.0.first().map(|c| c.x)).collect();
    (up.len(), lines.iter().filter(|l| !l.2).count(), up.windows(2).next().map(|w| w[1] - w[0]))
}

/// A step is widened only where the loop would cut it: the lines it draws are counted as it counts
/// them, from the step's multiple at or below the edge to the one at or above the other.
#[test]
fn a_step_that_draws_all_its_lines_is_not_widened() {
    use rustgis_data::loss::LossCode;
    crate::approximations::take();
    // -99° to 100° at 1° is 200 lines up, which the cap of 200 draws whole (and 3 across).
    let fits = Extent { min_x: -99.0, min_y: -1.0, max_x: 100.0, max_y: 1.0 };
    for g in [Grid { step: 1.0, step_y: Some(1.0), ..Grid::default() }, Grid { step: 1.0, ..Grid::default() }] {
        assert_eq!(over(&g, fits), (200, 3, Some(1.0)), "{g:?}");
        assert!(crate::approximations::take().is_empty(), "{g:?}");
    }
    // One more line up is 201: widened, and said.
    let one_more = Extent { min_x: -100.0, ..fits };
    let (up, _, first) = over(&Grid { step: 1.0, step_y: Some(1.0), ..Grid::default() }, one_more);
    assert!(up < 200 && first.is_some_and(|s| s > 1.0), "{up} lines, {first:?}");
    let said = crate::approximations::take();
    assert!(said.len() == 1 && said[0].loss == Some(LossCode::ChangedGridStep), "{said:?}");
    // Lines up and across that share a step share the budget of 400: 200 up and 251 across would be
    // cut, as 200 and 181 are not.
    let wide = Extent { min_x: 0.0, min_y: 0.0, max_x: 199.0, max_y: 180.0 };
    assert_eq!(over(&Grid { step: 1.0, ..Grid::default() }, wide).2, Some(1.0));
    let tall = Extent { max_y: 250.0, ..wide };
    assert!(over(&Grid { step: 1.0, ..Grid::default() }, tall).2.is_some_and(|s| s > 1.0));
    crate::approximations::take();
}

#[test]
fn a_measured_step_too_fine_for_its_frame_is_said_as_widened() {
    use rustgis_data::loss::LossCode;
    use rustgis_map::layout::GridKind;
    // About 3 km across Winterthur in UTM 32N: 1 m would take some 3,000 lines each way.
    let tr = rustgis_data::raster::Crs::parse("EPSG:25832").unwrap().transformer().unwrap();
    let frame: Vec<Coord> = [(8.71, 47.49), (8.75, 47.49), (8.75, 47.51), (8.71, 47.51)].iter().map(|&(x, y)| Coord::new(x, y)).collect();
    let utm = Grid { kind: GridKind::Measured, crs: Some("EPSG:25832".into()), ..Grid::default() };
    let draw = |g: &Grid| measured_lines(g, &tr, &frame, false, &mut Vec::new());
    crate::approximations::take();
    // A step that fits, and one picked for the frame, say nothing.
    draw(&Grid { step: 500.0, ..utm.clone() });
    draw(&Grid { step: 0.0, ..utm.clone() });
    draw(&Grid { step: 500.0, step_y: Some(1000.0), ..utm.clone() });
    assert!(crate::approximations::take().is_empty(), "steps that fit say nothing");
    // A step too fine is widened and said; so is a step across of its own.
    for (g, text) in [
        (Grid { step: 1.0, ..utm.clone() }, "measured grid's step of 1 is too fine"),
        (Grid { step: 500.0, step_y: Some(1.0), ..utm.clone() }, "measured grid's step across of 1 is too fine"),
    ] {
        draw(&g);
        let said = crate::approximations::take();
        assert_eq!(said.len(), 1, "{g:?}: {said:?}");
        assert_eq!(said[0].loss, Some(LossCode::ChangedGridStep));
        assert!(said[0].text.contains(text), "{}", said[0].text);
    }
    // Both ways too fine at once: each is said.
    draw(&Grid { step: 1.0, step_y: Some(2.0), ..utm.clone() });
    let said = crate::approximations::take();
    assert_eq!(said.len(), 2, "{said:?}");
    assert!(said.iter().any(|n| n.text.contains("step of 1 is too fine")), "{said:?}");
    assert!(said.iter().any(|n| n.text.contains("step across of 2 is too fine")), "{said:?}");
    // The map view's grid picks its own step and says nothing.
    measured_lines_saying(&Grid { step: 1.0, ..utm }, &tr, &frame, false, &mut Vec::new(), false);
    assert!(crate::approximations::take().is_empty());
}
