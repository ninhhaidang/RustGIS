//! `raster.moveScan` (#5876): a scan with no coordinates, laid over the view, is laid over another box and stays a scan.

use super::*;
use base64::Engine as _;

fn jpeg(tag: u8) -> Vec<u8> {
    use image::ImageEncoder as _;
    let mut bytes = Vec::new();
    let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
    let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
    exif.extend([tag, 0, 0, 0, 0, 0, 0, 0]);
    encoder.set_exif_metadata(exif).unwrap();
    encoder.encode_image(&image::RgbImage::from_fn(40, 20, |x, y| image::Rgb([x as u8 * 6, y as u8 * 10, 0]))).unwrap();
    bytes
}

/// A session with one scan, "portrait", of the JPEG orientation `tag` (1 is none).
fn scan(tag: u8) -> Session {
    let mut s = Session::new(Project::default());
    add_scan(&mut s, tag);
    s
}

/// Adds the scan "portrait" to `s`.
pub(super) fn add_scan(s: &mut Session, tag: u8) {
    let data = base64::engine::general_purpose::STANDARD.encode(jpeg(tag));
    s.run("layer.addDataBytes", &json!({"fileName": "portrait.jpg", "data": data, "as": "scan"})).unwrap();
}

fn layer(s: &Session) -> &rustgis_map::RasterLayer {
    s.map().layer_by_name("portrait").and_then(|l| l.raster.as_ref()).unwrap()
}

fn extent_of(s: &Session) -> [f64; 4] {
    let e = layer(s).preview_ok("test fixture").unwrap().extent();
    [e.min_x, e.min_y, e.max_x, e.max_y]
}

#[test]
fn a_scan_is_laid_over_the_box_and_stays_a_scan() {
    for tag in [1, 6] {
        let mut s = scan(tag);
        let box_ = [10.0, 20.0, 14.0, 22.0];
        s.run("raster.moveScan", &json!({"layer": "portrait", "extent": box_})).unwrap();
        assert_eq!(layer(&s).placement, Some(box_), "EXIF {tag}: the box it reopens in");
        let e = extent_of(&s);
        assert!(e.iter().zip(box_).all(|(a, b)| (a - b).abs() < 1e-9), "EXIF {tag}: drawn there, {e:?}");
        let r = layer(&s).preview_ok("test fixture").unwrap();
        assert!(!r.georeferenced, "EXIF {tag}: still a scan, with no coordinates of its own");
        assert!(layer(&s).is_keepable_scan(), "EXIF {tag}: still one a fit can start again from");
    }
}

#[test]
fn a_moved_scan_can_still_be_fitted_from_its_file() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0]})).unwrap();
    let points = json!([[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]);
    s.run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "keepSource": true})).unwrap();
    assert!(layer(&s).georef.is_some(), "fitted");
}

#[test]
fn undo_puts_the_scan_back_where_it_was() {
    let mut s = scan(1);
    let (before, box_before) = (extent_of(&s), layer(&s).placement);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0]})).unwrap();
    assert!(s.undo());
    assert_eq!(layer(&s).placement, box_before);
    assert_eq!(extent_of(&s), before);
    assert!(s.redo());
    assert_eq!(layer(&s).placement, Some([10.0, 20.0, 14.0, 22.0]));
}

#[test]
fn a_box_that_is_not_one_is_refused_and_the_scan_stays() {
    let mut s = scan(1);
    let (before, box_before) = (extent_of(&s), layer(&s).placement);
    for bad in [
        json!([1, 2, 3]),
        json!([1, 2, 3, 4, 5]),
        json!([5, 2, 5, 4]),
        json!([6, 2, 5, 4]),
        json!([1, 4, 3, 2]),
        json!([1, 2, 3, 95]),
        json!([1, -95, 3, 4]),
        json!([1, 2, "x", 4]),
        json!([1, 2, null, 4]),
        json!([-721, 2, 3, 4]),
        json!([1, 2, 721, 4]),
        json!("view"),
        json!(null),
    ] {
        assert!(s.run("raster.moveScan", &json!({"layer": "portrait", "extent": bad})).is_err(), "{bad}");
    }
    assert!(s.run("raster.moveScan", &json!({"layer": "portrait"})).is_err(), "no box");
    assert!(s.run("raster.moveScan", &json!({"extent": [1, 2, 3, 4]})).is_err(), "no layer");
    assert!(s.run("raster.moveScan", &json!({"layer": "nope", "extent": [1, 2, 3, 4]})).is_err(), "no such layer");
    assert_eq!(layer(&s).placement, box_before);
    assert_eq!(extent_of(&s), before);
    // The refusals are the command's own: a box that is one is taken.
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [1, 2, 3, 4]})).unwrap();
    assert_eq!(layer(&s).placement, Some([1.0, 2.0, 3.0, 4.0]));
}

#[test]
fn a_fitted_scan_and_a_raster_with_coordinates_are_not_moved() {
    let mut s = scan(1);
    let points = json!([[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]);
    s.run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "keepSource": true})).unwrap();
    let err = s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [1, 2, 3, 4]})).unwrap_err();
    assert!(err.contains("fitted"), "{err}");

    // A scan placed by `raster.georeference` with an extent is a raster with coordinates of its own.
    let mut s = scan(1);
    s.run("raster.georeference", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0]})).unwrap();
    let err = s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [1, 2, 3, 4]})).unwrap_err();
    assert!(err.contains("scan"), "{err}");
}

#[test]
fn a_moved_scan_reopens_in_its_new_box() {
    let dir = super::credit_fixture::Dir::new("move-scan-reopen");
    let project = dir.0.join("moved.rgis").display().to_string();
    let mut s = scan(6);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0]})).unwrap();
    s.run("project.save", &json!({"path": project})).unwrap();
    let mut again = Session::new(Project::default());
    again.run("project.open", &json!({"path": project})).unwrap();
    assert_eq!(layer(&again).placement, Some([10.0, 20.0, 14.0, 22.0]));
    let e = extent_of(&again);
    assert!(e.iter().zip([10.0, 20.0, 14.0, 22.0]).all(|(a, b)| (a - b).abs() < 1e-9), "laid there again: {e:?}");
    assert!(!layer(&again).preview_ok("test fixture").unwrap().georeferenced);
}

// ---- Turn (#5932): the scan turned about the centre of its box, from the file's pixels ----

fn merc_size(e: [f64; 4]) -> (f64, f64) {
    let (a, b) = (
        rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(e[0], e[1])),
        rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(e[2], e[3])),
    );
    ((b.x - a.x).abs(), (b.y - a.y).abs())
}

fn cells(s: &Session) -> Vec<Vec<u32>> {
    layer(s).preview_ok("test fixture").unwrap().bands.iter().map(|b| b.data.iter().map(|v| v.to_bits()).collect()).collect()
}

const BOX: [f64; 4] = [10.0, 20.0, 14.0, 22.0];

#[test]
fn a_turned_scan_is_drawn_turned_and_keeps_its_box_and_angle() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 90})).unwrap();
    assert_eq!(layer(&s).placement, Some(BOX), "the box it was laid over, unturned");
    assert_eq!(layer(&s).turn, Some(90.0));
    let (bw, bh) = merc_size(BOX);
    let (w, h) = merc_size(extent_of(&s));
    assert!((w - bh).abs() < 1e-6 * bh && (h - bw).abs() < 1e-6 * bw, "a quarter turn swaps the sides: {w} x {h} from {bw} x {bh}");
    assert!(!layer(&s).preview_ok("test fixture").unwrap().georeferenced, "still a scan");
    assert!(layer(&s).is_keepable_scan());
}

#[test]
fn no_turn_is_the_cheap_move_and_shares_its_cells() {
    for turn in [json!(null), json!(0), json!(360), json!(-720.0)] {
        let mut s = scan(1);
        let before = layer(&s).preview_ok("test fixture").unwrap().bands[0].data.as_ptr();
        s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": turn})).unwrap();
        assert_eq!(layer(&s).turn, None, "{turn}");
        assert_eq!(layer(&s).preview_ok("test fixture").unwrap().bands[0].data.as_ptr(), before, "{turn}: no pixel copied");
    }
}

#[test]
fn turning_again_starts_from_the_file_and_never_compounds() {
    let mut plain = scan(1);
    plain.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX})).unwrap();
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 30})).unwrap();
    let turned = cells(&s);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 30})).unwrap();
    assert_eq!(cells(&s), turned, "30 again is 30, not 60");
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 390})).unwrap();
    assert_eq!(layer(&s).turn, Some(30.0), "390 is 30");
    assert_eq!(cells(&s), turned);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 0})).unwrap();
    assert_eq!(layer(&s).turn, None);
    assert_eq!(cells(&s), cells(&plain), "turned and turned back is never turned");
    assert_eq!(extent_of(&s), extent_of(&plain));
}

#[test]
fn a_turn_is_one_undo_step_that_brings_back_box_angle_and_pixels() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX})).unwrap();
    let (before, e0) = (cells(&s), extent_of(&s));
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [11.0, 20.0, 15.0, 22.0], "turn": 45})).unwrap();
    let (turned, e1) = (cells(&s), extent_of(&s));
    assert_ne!(turned, before);
    assert!(s.undo());
    assert_eq!((layer(&s).placement, layer(&s).turn, cells(&s), extent_of(&s)), (Some(BOX), None, before, e0));
    assert!(s.redo());
    assert_eq!((layer(&s).placement, layer(&s).turn, cells(&s), extent_of(&s)), (Some([11.0, 20.0, 15.0, 22.0]), Some(45.0), turned, e1));
}

#[test]
fn a_turned_scan_reopens_turned_in_its_box() {
    let dir = super::credit_fixture::Dir::new("move-scan-turn-reopen");
    let project = dir.0.join("turned.rgis").display().to_string();
    let mut s = scan(6);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 30})).unwrap();
    s.run("project.save", &json!({"path": project})).unwrap();
    let mut again = Session::new(Project::default());
    again.run("project.open", &json!({"path": project})).unwrap();
    assert_eq!((layer(&again).placement, layer(&again).turn), (Some(BOX), Some(30.0)));
    assert_eq!(extent_of(&again), extent_of(&s));
    assert_eq!(cells(&again), cells(&s));
}

#[test]
fn a_turned_scan_is_fitted_from_its_file_and_is_no_longer_turned() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 30})).unwrap();
    let points = json!([[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]);
    s.run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "keepSource": true})).unwrap();
    assert!(layer(&s).georef.is_some());
    assert_eq!(layer(&s).turn, None, "a fitted scan is not turned");
    // The fit is made from the file's pixels, not the turned ones: the same as the fit of a scan never turned.
    let mut plain = scan(1);
    plain.run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "keepSource": true})).unwrap();
    assert_eq!((cells(&s), extent_of(&s)), (cells(&plain), extent_of(&plain)));
    let err = s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 10})).unwrap_err();
    assert!(err.contains("fitted"), "{err}");
}

#[test]
fn a_turn_that_is_not_one_is_refused_and_the_scan_stays() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 20})).unwrap();
    let (cells0, e0) = (cells(&s), extent_of(&s));
    for bad in [json!("x"), json!("30"), json!([30]), json!({"a": 1}), json!(true)] {
        assert!(s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": bad})).is_err(), "{bad}");
    }
    assert_eq!((layer(&s).turn, cells(&s), extent_of(&s)), (Some(20.0), cells0, e0));
    // Huge angles are taken mod 360, not refused.
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 1e300})).unwrap();
    let want = 1e300_f64.rem_euclid(360.0);
    assert_eq!(layer(&s).turn, Some(want).filter(|t| *t != 0.0), "taken mod 360, not refused");
}

#[test]
fn a_turned_scan_is_fitted_into_a_new_layer_from_its_file_and_not_shifted_by_points() {
    let points = json!([[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]);
    let copy = |s: &mut Session| {
        s.run("raster.georeference", &json!({"layer": "portrait", "transform": "affine", "points": points, "name": "fitted"})).unwrap();
        let r = s.map().layer_by_name("fitted").and_then(|l| l.raster.as_ref()).unwrap().preview_ok("test fixture").unwrap().clone();
        (r.bands.iter().map(|b| b.data.iter().map(|v| v.to_bits()).collect::<Vec<_>>()).collect::<Vec<_>>(), r.extent())
    };
    let mut plain = scan(1);
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 30})).unwrap();
    let (turned_cells, turned_extent) = copy(&mut s);
    let (plain_cells, plain_extent) = copy(&mut plain);
    assert!(turned_cells == plain_cells && turned_extent == plain_extent, "made from the file, not from the turned pixels");
    assert_eq!(layer(&s).turn, Some(30.0), "the scan stays as it is");
    // Points with no transform would shift and scale the turned picture by points in the file's pixels.
    let err = s.run("raster.georeference", &json!({"layer": "portrait", "points": points})).unwrap_err();
    assert!(err.contains("turned"), "{err}");
}

/// #5932: a move of a turned scan makes its pixels again (back from the turn with `turn: 0`, or at the same angle), so the desktop runs it off the window.
#[test]
fn a_move_back_from_a_turn_is_one_that_makes_pixels() {
    let mut s = scan(1);
    let plain = json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0]});
    let turned = json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0], "turn": 30});
    assert!(!crate::cmd::imagery::move_scan_makes_pixels(&s, &plain), "a plain move on a plain scan copies no pixel");
    assert!(crate::cmd::imagery::move_scan_makes_pixels(&s, &turned));
    assert!(!crate::cmd::imagery::move_scan_makes_pixels(
        &s,
        &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0], "turn": 360})
    ));
    s.run("raster.moveScan", &turned).unwrap();
    assert!(crate::cmd::imagery::move_scan_makes_pixels(&s, &plain), "back from a turn it reads the file");
    assert!(!crate::cmd::imagery::move_scan_makes_pixels(&s, &json!({"layer": "nowhere", "extent": [0.0, 0.0, 1.0, 1.0]})));
}

/// #5932: a move with no `turn` keeps the angle the scan has (no command reports it, so a caller could not give it back); `turn: 0`
/// turns it back. The pixels are those of turning it by that angle in the new box.
#[test]
fn a_move_with_no_turn_keeps_the_angle() {
    let moved = [11.0, 20.0, 15.0, 22.0];
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": BOX, "turn": 30})).unwrap();
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": moved})).unwrap();
    assert_eq!(layer(&s).turn, Some(30.0), "the angle stays");
    assert_eq!(layer(&s).placement, Some(moved));
    let mut direct = scan(1);
    direct.run("raster.moveScan", &json!({"layer": "portrait", "extent": moved, "turn": 30})).unwrap();
    let cells = |s: &Session| layer(s).data.as_ref().unwrap().preview_ok("test").clone();
    assert!(cells(&s).extent() == cells(&direct).extent(), "the same picture as turning it there");
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": moved, "turn": 0})).unwrap();
    assert_eq!(layer(&s).turn, None, "turn 0 turns it back");
}

/// #5932: a layer holding a turn that is not a scan a fit can start again from (a hand-edited project: a web address for its file)
/// is not fitted from that file, with or without `keepSource`.
#[test]
fn a_turned_layer_that_is_not_a_scan_of_a_file_here_is_not_fitted_from_it() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0]})).unwrap();
    let id = s.map().layer_by_name("portrait").unwrap().id;
    {
        let rl = s.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).unwrap();
        rl.embedded = None;
        rl.path = Some("https://example.com/portrait.jpg".into());
        rl.turn = Some(30.0);
    }
    let points = json!([[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20], [40, 20, 14, 20]]);
    for keep in [false, true] {
        let mut p = json!({"layer": "portrait", "transform": "affine", "points": points});
        if keep {
            p["keepSource"] = json!(true);
        }
        let error = s.run("raster.georeference", &p).expect_err("not fitted from a web address");
        assert!(error.contains("a file on this computer"), "keepSource {keep}: {error}");
    }
}

/// #5932: points with no transform on a turned scan are refused before any work is started for them, as the command refuses them.
#[test]
fn points_without_a_transform_on_a_turned_scan_start_no_work() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0], "turn": 30})).unwrap();
    let p = json!({"layer": "portrait", "points": [[0, 0, 10, 22], [40, 0, 14, 22], [0, 20, 10, 20]]});
    let error = crate::cmd::imagery::georeference_ahead(&mut s, &p).err().expect("refused before reading");
    assert!(error.contains("is turned: its points are in the file's pixels"), "{error}");
    assert!(s.run("raster.georeference", &p).expect_err("and by the command").contains("is turned"));
}

/// #5932: a scan whose pixels aren't loaded is not turned: the command refuses it, and no read is started for it (the plan of the
/// file's read comes from the pixels it holds).
#[test]
fn a_scan_with_no_pixels_loaded_is_not_turned() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0]})).unwrap();
    let id = s.map().layer_by_name("portrait").unwrap().id;
    s.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).unwrap().data = None;
    let turn = json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0], "turn": 30});
    assert!(crate::cmd::imagery::move_scan_ahead(&s, &turn).unwrap().is_none(), "no read is made ahead");
    let error = s.run("raster.moveScan", &turn).expect_err("no pixels, no turn");
    assert!(error.contains("pixels aren't loaded"), "{error}");
}

/// #5932: a turned scan is made again from its file for every move, so one whose file is gone fails a plain move and says what to do.
#[test]
fn a_turned_scan_whose_file_is_gone_says_how_out() {
    let mut s = scan(1);
    s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [10.0, 20.0, 14.0, 22.0], "turn": 30})).unwrap();
    let id = s.map().layer_by_name("portrait").unwrap().id;
    {
        let rl = s.map_mut().layer_mut(id).and_then(|l| l.raster.as_mut()).unwrap();
        rl.embedded = None;
        rl.path = Some(std::env::temp_dir().join("rustgis-no-such-scan-5932.jpg").to_string_lossy().into_owned());
    }
    let error =
        s.run("raster.moveScan", &json!({"layer": "portrait", "extent": [11.0, 20.0, 15.0, 22.0], "turn": 30})).expect_err("no file");
    assert!(error.contains("put the file back, or Undo"), "{error}");
}

/// The command, the policy and the queue read a move through `ScanMove`, so each says the same of one that
/// isn't one: the box, then the angle.
#[test]
fn a_move_is_read_once_for_everyone() {
    use crate::cmd::imagery::ScanMove;
    let at = |turn: Value| ScanMove::parse(&json!({"extent": [1, 2, 3, 4], "turn": turn}));
    let moves = ScanMove::parse(&json!({"extent": [1, 2, 3, 4]})).unwrap();
    assert_eq!(moves.bbox, [1.0, 2.0, 3.0, 4.0]);
    assert_eq!(moves.turn_after(Some(30.0)), Some(30.0), "no turn given keeps the angle the scan has");
    assert_eq!(moves.turn_after(None), None);
    assert_eq!(at(Value::Null).unwrap(), moves, "null is none given");
    assert_eq!(at(json!(0)).unwrap().turn_after(Some(30.0)), None, "0 turns it back");
    assert_eq!(at(json!(720)).unwrap().turn_after(Some(30.0)), None, "so does a whole number of turns");
    assert_eq!(at(json!(-90)).unwrap().turn_after(None), Some(270.0));
    assert_eq!(at(json!(-0.0)).unwrap().turn_after(Some(30.0)), None, "-0.0 is no turn, not an angle of -0");
    for bad in [json!("30"), json!(true), json!([30])] {
        assert!(at(bad.clone()).is_err(), "{bad} is not an angle");
    }
    assert!(ScanMove::parse(&json!({"extent": [3, 2, 1, 4]})).is_err(), "west below east");
    assert!(ScanMove::parse(&json!({"turn": 30})).is_err(), "no box");
}

#[test]
fn a_turn_of_negative_zero_is_zero() {
    for turn in [-0.0, -360.0] {
        let kept = rustgis_map::raster::turn_degrees(turn);
        assert_eq!(kept, 0.0, "{turn} is no turn");
        assert!(kept.is_sign_positive(), "and is not a negative zero");
    }
}

/// The pane's Undo leaves a waiting Move Scan unless a step was pushed above the Undo stack's height it was asked at
/// (`has_step_above`): a step counts while it is kept, not once undone, again once redone; a step merged into the one before it,
/// the bottom of the history dropped for its budget, and the history cleared don't move the height wrongly.
#[test]
fn a_step_above_the_height_asked_is_found_while_it_is_kept() {
    let mut s = scan(1);
    let id = s.map().layer_by_name("portrait").unwrap().id;
    let rename = |s: &mut Session, name: &str| s.run("layer.rename", &json!({"layer": id, "name": name})).unwrap();
    let asked = s.undo_height();
    assert!(!s.has_step_above(asked), "nothing was made since");
    rename(&mut s, "A");
    assert!(s.has_step_above(asked));
    assert!(!s.has_step_above(s.undo_height()), "no step above the height it is at");
    s.undo();
    assert!(!s.has_step_above(asked), "undone");
    s.redo();
    assert!(s.has_step_above(asked), "redone");
    // A step merged into the one before it pushes nothing.
    let height = s.undo_height();
    s.merge_undo("nudge");
    rename(&mut s, "B");
    let merged = s.undo_height();
    s.merge_undo("nudge");
    rename(&mut s, "C");
    assert_eq!(s.undo_height(), merged, "a merged step adds no height");
    assert_eq!(merged, height + 1);
    // The bottom of the history goes for its budget while the steps above the height asked stay above it.
    let asked = s.undo_height();
    for i in 0..300 {
        rename(&mut s, &format!("n{i}"));
    }
    assert_eq!(s.undo_height(), asked + 300, "the height counts every step pushed");
    assert!(s.undo_depth() < 300 + 3, "some of the bottom was dropped");
    assert!(s.has_step_above(asked));
    s.clear_history();
    assert!(!s.has_step_above(asked), "cleared");
    assert_eq!(s.undo_height(), 0);
}
