//! Mosaic Rasters' `operator`: which value a cell takes where the inputs overlap (#2595).
use super::*;
use rustgis_data::loss::LossCode;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};

/// `bands` on 10 m cells, `cols` wide, the first column being the grid's `at`-th.
fn tile(name: &str, at: usize, cols: usize, bands: &[&[f32]], nodata: Option<f64>, data_type: &str) -> Raster {
    let gt = GeoTransform { origin_x: 400_000.0 + 10.0 * at as f64, origin_y: 5_200_040.0, pixel_width: 10.0, pixel_height: -10.0 };
    let rows = bands[0].len() / cols;
    let bands = bands.iter().map(|b| b.to_vec()).collect();
    Raster::new(name, cols as u32, rows as u32, bands, gt, Crs::Epsg(32633), nodata, ColorHint::Gray, data_type).unwrap()
}

fn session(rasters: impl IntoIterator<Item = Raster>) -> Session {
    let mut s = new_session(Project::default());
    for r in rasters {
        let (name, bytes) = (r.name.clone(), rustgis_data::raster::geotiff::write_all(&r).unwrap());
        let layer = rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes);
        rustgis_engine::cmd::raster::add_raster(&mut s, &name, layer).unwrap();
    }
    s
}

/// The mosaic of `inputs` by `operator`.
fn mosaic(s: &mut Session, inputs: &[&str], operator: &str) -> Raster {
    let v = s.run("raster.mosaic", &json!({"inputs": inputs, "operator": operator, "name": operator})).unwrap();
    raster(s, &v)
}

fn raster(s: &Session, v: &Value) -> Raster {
    let l = s.map().layer(v["layer"].as_u64().unwrap() as u32).unwrap();
    (**l.raster.as_ref().unwrap().preview_ok("test fixture").unwrap()).clone()
}

/// A band's values, no-data as `None`.
fn values(r: &Raster, band: usize) -> Vec<Option<f32>> {
    r.bands[band].data.iter().map(|v| r.is_valid(*v).then_some(*v)).collect()
}

const OPERATORS: [&str; 5] = ["first", "last", "mean", "min", "max"];

/// The two DEMs of #2595: they overlap by three columns and differ there by 1 to 2.5 m.
#[test]
fn each_operator_settles_the_overlap_and_first_is_the_default() {
    let cells = |f: &dyn Fn(usize, usize) -> f32| (0..24).map(|i| f(i % 6, i / 6)).collect::<Vec<f32>>();
    let west = cells(&|c, _| 100.0 + c as f32);
    let east = cells(&|c, r| 104.0 + c as f32 + 0.5 * r as f32);
    let mut s = session([tile("west", 0, 6, &[&west], Some(-9999.0), "Float32"), tile("east", 3, 6, &[&east], Some(-9999.0), "Float32")]);
    let inputs = ["west", "east"];
    for (operator, overlap) in [
        ("first", [103.0, 104.0, 105.0]),
        ("last", [105.5, 106.5, 107.5]),
        ("mean", [104.25, 105.25, 106.25]),
        ("min", [103.0, 104.0, 105.0]),
        ("max", [105.5, 106.5, 107.5]),
    ] {
        let m = mosaic(&mut s, &inputs, operator);
        assert_eq!((m.width, m.height, m.data_type.as_str(), m.nodata), (9, 4, "Float32", Some(-9999.0)));
        assert_eq!(&m.bands[0].data[27..30], &[100.0, 101.0, 102.0], "{operator}: west alone");
        assert_eq!(&m.bands[0].data[30..33], &overlap, "{operator}: the overlap");
        assert_eq!(&m.bands[0].data[33..36], &[108.5, 109.5, 110.5], "{operator}: east alone");
    }
    // Last is first with the inputs the other way round.
    let (last, turned) = (mosaic(&mut s, &inputs, "last"), mosaic(&mut s, &["east", "west"], "first"));
    assert_eq!(last.bands[0].data, turned.bands[0].data);
    // No operator, or null, is first.
    let first = mosaic(&mut s, &inputs, "first");
    for p in [json!({"inputs": inputs}), json!({"inputs": inputs, "operator": null})] {
        let v = s.run("raster.mosaic", &p).unwrap();
        assert_eq!(raster(&s, &v).bands[0].data, first.bands[0].data, "{p}");
    }
    // The file written holds the same cells.
    let path = std::env::temp_dir().join(format!("rustgis-mosaic-operator-{}.tif", std::process::id()));
    s.run("raster.mosaic", &json!({"inputs": inputs, "operator": "mean", "path": path.display().to_string()})).unwrap();
    let written = rustgis_data::raster::read_path(&path).unwrap();
    assert_eq!(&written.bands[0].data[30..33], &[104.25, 105.25, 106.25]);
    // An input read from a file takes part as a layer does.
    let from_file = mosaic(&mut s, &[&path.display().to_string(), "east"], "max");
    std::fs::remove_file(&path).unwrap();
    assert_eq!(&from_file.bands[0].data[27..36], &[100.0, 101.0, 102.0, 105.5, 106.5, 107.5, 108.5, 109.5, 110.5]);
}

/// Each input's no-data value is its own, NaN is none, and a cell counts band by band.
#[test]
fn cells_without_a_value_never_count_and_bands_stand_alone() {
    let nan = f32::NAN;
    let mut s = session([
        tile("a", 0, 5, &[&[-1.0, 10.0, nan, -1.0, 7.0], &[5.0, 5.0, 5.0, 5.0, -1.0]], Some(-1.0), "Float32"),
        tile("b", 0, 5, &[&[-1.0, 40.0, 3.0, -9.0, -9.0], &[-9.0, 8.0, nan, 1.0, -9.0]], Some(-9.0), "Float32"),
        tile("c", 0, 5, &[&[2.0, 25.0, nan, nan, 9.0], &[8.0, 2.0, nan, 3.0, nan]], None, "Float32"),
    ]);
    // b's -1 is a value, though it is a's no-data value: it counts, here towards a mean and below 2.
    let some = |v: [f32; 5]| v.map(|v| (!v.is_nan()).then_some(v)).to_vec();
    for (operator, one, two) in [
        ("last", [2.0, 25.0, 3.0, nan, 9.0], [8.0, 2.0, 5.0, 3.0, nan]),
        ("mean", [0.5, 25.0, 3.0, nan, 8.0], [6.5, 5.0, 5.0, 3.0, nan]),
        ("max", [2.0, 40.0, 3.0, nan, 9.0], [8.0, 8.0, 5.0, 5.0, nan]),
    ] {
        let m = mosaic(&mut s, &["a", "b", "c"], operator);
        assert_eq!((values(&m, 0), values(&m, 1)), (some(one), some(two)), "{operator}");
    }
    let m = mosaic(&mut s, &["b", "a", "c"], "min");
    assert_eq!((values(&m, 0), values(&m, 1)), (some([-1.0, 10.0, 3.0, nan, 7.0]), some([5.0, 2.0, 5.0, 1.0, nan])));
}

/// The losses `run` says of `code`.
fn losses(s: &mut Session, code: LossCode, run: impl FnOnce(&mut Session)) -> Vec<String> {
    let mark = s.notice_mark();
    run(s);
    s.notices_since(mark).iter().filter(|n| n.loss() == Some(code)).map(|n| n.text.clone()).collect()
}

/// A mosaic of whole numbers stays one: what comes out with decimals is rounded, and said with a
/// count. Sums don't run out of range.
#[test]
fn whole_number_types_are_kept_and_rounding_is_said() {
    let big = f32::MAX;
    let mut s = session([
        tile("i1", 0, 4, &[&[1.0, -1.0, 32767.0, 5.0]], Some(-32768.0), "Int16"),
        tile("i2", 0, 4, &[&[2.0, -2.0, 32767.0, 5.0]], Some(-32768.0), "Int16"),
        tile("i3", 0, 4, &[&[2.0, -2.0, 32767.0, 7.0]], Some(-32768.0), "Int16"),
        // Labelled whole, as a resampled raster is, but holding a decimal.
        tile("half", 0, 4, &[&[1.5, -1.0, 32767.0, 5.0]], Some(-32768.0), "Int16"),
        tile("m1", 0, 2, &[&[big, -big]], None, "Float32"),
        tile("m2", 0, 2, &[&[big, -big]], None, "Float64"),
        tile("u1", 0, 2, &[&[65535.0, 0.0]], None, "UInt16"),
        tile("u2", 0, 2, &[&[65535.0, 1.0]], None, "UInt16"),
        // 2^60 and its opposite cancel out, leaving what the ones beside them add.
        tile("up", 0, 2, &[&[2f32.powi(60), 0.0]], None, "Int64"),
        tile("down", 0, 2, &[&[-2f32.powi(60), 0.0]], None, "Int64"),
        tile("one", 0, 2, &[&[1.0, 0.0]], None, "Int64"),
    ]);
    for (inputs, operator, want, rounded) in [
        (&["i1", "i2"][..], "mean", [2.0, -2.0, 32767.0, 5.0], 2),
        (&["i1", "i2", "i3"], "mean", [2.0, -2.0, 32767.0, 6.0], 3),
        (&["i2", "i3"], "mean", [2.0, -2.0, 32767.0, 6.0], 0),
        (&["i2", "half"], "last", [2.0, -1.0, 32767.0, 5.0], 1),
        (&["half", "i2"], "last", [2.0, -2.0, 32767.0, 5.0], 0),
    ] {
        let mut made = None;
        let said = losses(&mut s, LossCode::ChangedRounded, |s| made = Some(mosaic(s, inputs, operator)));
        let m = made.unwrap();
        assert_eq!((m.data_type.as_str(), m.bands[0].data.as_slice()), ("Int16", &want[..]), "{inputs:?} {operator}");
        let text = format!("{operator}: {rounded} value(s) rounded to whole numbers, which is what Int16 holds");
        assert_eq!(said, if rounded > 0 { vec![text] } else { vec![] }, "{inputs:?} {operator}");
    }
    let m = mosaic(&mut s, &["m1", "m2"], "mean");
    assert_eq!(m.bands[0].data, [big, -big]);
    let m = mosaic(&mut s, &["u1", "u2"], "mean");
    assert_eq!((m.data_type.as_str(), m.bands[0].data.as_slice()), ("UInt16", &[65535.0, 1.0][..]));
    for order in [["up", "one", "down", "one"], ["up", "down", "one", "one"]] {
        assert_eq!(mosaic(&mut s, &order, "mean").bands[0].data, [1.0, 0.0], "{order:?}");
    }
}

/// One mosaic can't hold what an operator picks of unlike pixel types (a decimal or -5 among
/// bytes, alpha opaque at 1 and at 255), so they are refused; `first` joins them as it did.
#[test]
fn unlike_pixel_types_are_refused_with_an_operator() {
    let tiles = [("bytes", "UInt8"), ("shorts", "Int16"), ("floats", "Float32")];
    let mut s = session(tiles.map(|(name, data_type)| tile(name, 0, 2, &[&[1.0, 2.0]], None, data_type)));
    for inputs in [["bytes", "shorts"], ["bytes", "floats"], ["floats", "shorts"]] {
        for operator in &OPERATORS[1..] {
            let layers = s.map().layers.len();
            let e = s.run("raster.mosaic", &json!({"inputs": inputs, "operator": operator})).unwrap_err();
            assert!(e.contains("one pixel type") && e.contains("Band Math"), "{operator}: {e}");
            assert_eq!(s.map().layers.len(), layers);
        }
        mosaic(&mut s, &inputs, "first");
    }
    // The way out the refusal gives.
    let p = json!({"layer": "bytes", "function": "bandMath", "expression": "b1", "name": "decimal"});
    s.run("raster.function", &p).unwrap();
    assert_eq!(mosaic(&mut s, &["decimal", "floats"], "mean").data_type, "Float32");
}

/// A mean of class numbers is no class, so it is refused, by a colour table or by names; the
/// others keep one of the classes there.
#[test]
fn a_mean_of_classes_is_refused() {
    let mut table = tile("table", 0, 2, &[&[1.0, 3.0]], None, "UInt8");
    table.color = ColorHint::Palette(vec![[0, 0, 0, 255], [9, 9, 9, 255], [50, 50, 50, 255], [90, 90, 90, 255]]);
    let mut named = tile("named", 0, 2, &[&[3.0, 1.0]], None, "UInt8");
    named.bands[0].classes = ["", "Forest", "Water", "Town"].map(String::from).to_vec();
    let mut s = session([table, named, tile("plain", 0, 2, &[&[2.0, 2.0]], None, "UInt8")]);
    for inputs in [["table", "plain"], ["plain", "named"]] {
        let layers = s.map().layers.len();
        let e = s.run("raster.mosaic", &json!({"inputs": inputs, "operator": "mean"})).unwrap_err();
        assert!(e.contains("classes") && e.contains("first, last, min or max"), "{e}");
        assert_eq!(s.map().layers.len(), layers);
    }
    assert_eq!(mosaic(&mut s, &["table", "named"], "last").bands[0].data, [3.0, 1.0]);
    assert_eq!(mosaic(&mut s, &["table", "named"], "max").bands[0].data, [3.0, 3.0]);
}

/// The see-through cells of an image with alpha, a clip's collar of zeros say, are none: they
/// don't win `last` or `min`, nor darken a mean. A band beside the colours keeps its own cells.
#[test]
fn see_through_cells_never_count() {
    let image = |name: &str, red: &[f32], alpha: &[f32]| {
        let mut r = tile(name, 0, 4, &[red, red, red, alpha, red], None, "UInt8");
        r.color = ColorHint::Rgb { alpha: true };
        r
    };
    let mut s = session([
        image("under", &[100.0, 50.0, 0.0, 9.0], &[255.0, 255.0, 0.0, 255.0]),
        image("over", &[0.0, 60.0, 0.0, 10.0], &[0.0, 255.0, 0.0, 200.0]),
    ]);
    for (operator, red, alpha, beside) in [
        ("first", [100.0, 50.0, 9.0], [255.0, 255.0, 255.0], 100.0),
        ("last", [100.0, 60.0, 10.0], [255.0, 255.0, 200.0], 0.0),
        ("mean", [100.0, 55.0, 10.0], [255.0, 255.0, 228.0], 50.0),
        ("min", [100.0, 50.0, 9.0], [255.0, 255.0, 200.0], 0.0),
        ("max", [100.0, 60.0, 10.0], [255.0, 255.0, 255.0], 100.0),
    ] {
        let m = mosaic(&mut s, &["under", "over"], operator);
        let at = |b: usize| [0, 1, 3].map(|i| m.bands[b].data[i]);
        assert_eq!((at(0), at(3), m.bands[4].data[0]), (red, alpha, beside), "{operator}");
        let hidden = m.see_through_cells(0).unwrap();
        assert_eq!([0, 1, 2, 3].map(hidden), [false, false, true, false], "{operator}: see-through in both");
        // Said by the alpha, so an 8-bit image needs no no-data value and stays 8-bit.
        assert_eq!((m.nodata, m.bands[0].data[2], m.bands[3].data[2]), (None, 0.0, 0.0), "{operator}");
    }
    // The collar of the first image doesn't cover the one below it (#6402).
    let m = mosaic(&mut s, &["over", "under"], "first");
    assert_eq!((&m.bands[0].data[..], &m.bands[3].data[..]), (&[100.0, 60.0, 0.0, 10.0][..], &[255.0, 255.0, 0.0, 200.0][..]));
}

/// A workspace's mosaic leaves them out too, in the first image's place and in a mean.
#[test]
fn see_through_cells_dont_cover_a_workspaces_images() {
    let image = |name: &str, red: &[f32], alpha: &[f32]| {
        let mut r = tile(name, 0, 4, &[red, red, red, alpha], None, "UInt8");
        r.color = ColorHint::Rgb { alpha: true };
        r
    };
    let mut s = session([
        image("under", &[100.0, 50.0, 0.0, 9.0], &[255.0, 255.0, 0.0, 255.0]),
        image("over", &[0.0, 60.0, 0.0, 11.0], &[0.0, 255.0, 0.0, 255.0]),
    ]);
    s.run("imagery.workspace", &json!({"kind": "ortho", "name": "Site", "images": ["over", "under"]})).unwrap();
    for (method, red) in [("first", [100.0, 60.0, 11.0]), ("mean", [100.0, 55.0, 10.0])] {
        s.run("imagery.workspaceOptions", &json!({"name": "Site", "crs": "EPSG:32633", "cellSize": 10, "method": method})).unwrap();
        let v = s.run("imagery.mosaic", &json!({"name": "Site"})).unwrap();
        let m = raster(&s, &v);
        assert_eq!([0, 1, 3].map(|i| m.bands[0].data[i]), red, "{method}");
        let hidden = m.see_through_cells(0).unwrap();
        assert_eq!([0, 1, 2, 3].map(hidden), [false, false, true, false], "{method}");
    }
}

/// The mosaic of `inputs` as its GeoTIFF gives it back, and its layer's raster.
fn written(s: &mut Session, inputs: &[&str], operator: &str) -> (Raster, Raster) {
    // A file of its own: tests run at the same time name their tiles alike.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = std::env::temp_dir().join(format!("rustgis-mosaic-bytes-{}-{n}.tif", std::process::id()));
    let v = s.run("raster.mosaic", &json!({"inputs": inputs, "operator": operator, "path": path.display().to_string()})).unwrap();
    let file = rustgis_data::raster::read_path(&path).unwrap();
    std::fs::remove_file(&path).unwrap();
    (file, raster(s, &v))
}

/// 8-bit tiles with no no-data value make an 8-bit mosaic: without one when they leave no gap, with
/// a value none of them holds when they do (#6402).
#[test]
fn byte_tiles_without_no_data_stay_bytes() {
    let all: Vec<f32> = (0..256).map(|v| v as f32).collect();
    let mut s = session([
        tile("a", 0, 2, &[&[0.0, 255.0]], None, "UInt8"),
        tile("beside", 2, 2, &[&[7.0, 8.0]], None, "UInt8"),
        tile("apart", 3, 2, &[&[254.0, 9.0]], None, "UInt8"),
        tile("all", 0, 256, &[&all], None, "UInt8"),
        tile("far", 257, 1, &[&[1.0]], None, "UInt8"),
    ]);
    let v = |v: &[f32]| v.iter().map(|v| Some(*v)).collect::<Vec<_>>();
    for operator in OPERATORS {
        let (file, layer) = written(&mut s, &["a", "beside"], operator);
        for m in [&file, &layer] {
            assert_eq!((m.data_type.as_str(), m.nodata, values(m, 0)), ("UInt8", None, v(&[0.0, 255.0, 7.0, 8.0])), "{operator}");
        }
        let (file, layer) = written(&mut s, &["a", "apart"], operator);
        let want = vec![Some(0.0), Some(255.0), None, Some(254.0), Some(9.0)];
        for m in [&file, &layer] {
            assert_eq!((m.data_type.as_str(), m.nodata, values(m, 0)), ("UInt8", Some(253.0), want.clone()), "{operator}");
        }
        // Every number is a value: the gap needs one outside them, and that is said.
        let mark = s.notice_mark();
        let (file, layer) = written(&mut s, &["all", "far"], operator);
        assert_eq!((file.data_type.as_str(), values(&file, 0)[256], values(&layer, 0)[256]), ("Float32", None, None), "{operator}");
        assert_eq!(values(&file, 0)[..256], v(&all));
        assert_eq!(
            s.notices_since(mark)
                .iter()
                .filter(|n| n.text.contains(": 1 value(s) are missing") && n.text.contains("a GeoTIFF of it is Float32"))
                .count(),
            1,
            "{operator}"
        );
    }
}

/// An 8-bit colour image's gaps are see-through, as a clip's are; where a gap is in some bands only,
/// alpha can't say it, so a no-data value does.
#[test]
fn a_colour_mosaics_gaps_are_see_through() {
    let image = |name: &str, at: usize, bands: &[&[f32]], nodata: Option<f64>| {
        let mut r = tile(name, at, 2, bands, nodata, "UInt8");
        r.color = ColorHint::Rgb { alpha: false };
        r
    };
    let mut s = session([
        image("a", 0, &[&[0.0, 255.0], &[1.0, 2.0], &[3.0, 4.0]], None),
        image("beside", 2, &[&[5.0, 6.0], &[5.0, 6.0], &[5.0, 6.0]], None),
        image("apart", 3, &[&[5.0, 6.0], &[5.0, 6.0], &[5.0, 6.0]], None),
        image("holed", 2, &[&[9.0, 6.0], &[5.0, 9.0], &[5.0, 6.0]], Some(9.0)),
    ]);
    for operator in OPERATORS {
        let (file, layer) = written(&mut s, &["a", "beside"], operator);
        assert_eq!((file.data_type.as_str(), file.band_count(), layer.band_count(), layer.nodata), ("UInt8", 3, 3, None), "{operator}");
        let (file, layer) = written(&mut s, &["a", "apart"], operator);
        for m in [&file, &layer] {
            assert_eq!((m.data_type.as_str(), m.nodata, &m.color), ("UInt8", None, &ColorHint::Rgb { alpha: true }), "{operator}");
            assert_eq!(m.bands[0].data, [0.0, 255.0, 0.0, 5.0, 6.0], "{operator}");
            assert_eq!(m.bands[3].data, [255.0, 255.0, 0.0, 255.0, 255.0], "{operator}");
        }
        let (file, _) = written(&mut s, &["a", "holed"], operator);
        assert_eq!((file.data_type.as_str(), file.band_count(), file.nodata), ("UInt8", 3, Some(254.0)), "{operator}");
        assert_eq!(values(&file, 0), [Some(0.0), Some(255.0), None, Some(6.0)], "{operator}");
        assert_eq!(values(&file, 1), [Some(1.0), Some(2.0), Some(5.0), None], "{operator}");
    }
}

/// A colour mosaic that gained alpha for its gaps, as a clip does, still joins more three-band tiles,
/// in either order: they are opaque where they have a value. Images of unlike types, or whose no-data
/// value is what opaque is, are refused as before.
#[test]
fn a_mosaic_that_gained_alpha_takes_more_three_band_tiles() {
    let image = |name: &str, at: usize, red: [f32; 2], nodata: Option<f64>, data_type: &str| {
        let mut r = tile(name, at, 2, &[&red, &red, &red], nodata, data_type);
        r.color = ColorHint::Rgb { alpha: false };
        r
    };
    let mut s = session([
        image("a", 0, [1.0, 2.0], None, "UInt8"),
        image("apart", 3, [3.0, 4.0], None, "UInt8"),
        image("over", 1, [8.0, 9.0], None, "UInt8"),
        // Its first cell has no value, so it is not opaque there.
        image("holed", 2, [0.0, 7.0], Some(0.0), "UInt8"),
        image("white", 1, [8.0, 9.0], Some(255.0), "UInt8"),
        image("wide", 1, [8.0, 9.0], None, "UInt16"),
    ]);
    let v = s.run("raster.mosaic", &json!({"inputs": ["a", "apart"], "name": "gained"})).unwrap();
    assert_eq!(raster(&s, &v).color, ColorHint::Rgb { alpha: true });
    for (operator, red) in [
        ("first", [1.0, 2.0, 9.0, 3.0, 4.0]),
        ("last", [1.0, 8.0, 9.0, 3.0, 4.0]),
        ("mean", [1.0, 5.0, 9.0, 3.0, 4.0]),
        ("min", [1.0, 2.0, 9.0, 3.0, 4.0]),
        ("max", [1.0, 8.0, 9.0, 3.0, 4.0]),
    ] {
        let (file, layer) = written(&mut s, &["gained", "over"], operator);
        for m in [&file, &layer] {
            assert_eq!((m.data_type.as_str(), m.nodata, &m.color), ("UInt8", None, &ColorHint::Rgb { alpha: true }), "{operator}");
            assert_eq!((&m.bands[0].data[..], &m.bands[3].data[..]), (&red[..], &[255.0; 5][..]), "{operator}");
        }
        let (m, _) = written(&mut s, &["gained", "holed"], operator);
        assert_eq!(m.bands[3].data, [255.0, 255.0, 0.0, 255.0, 255.0], "{operator}: no value in either");
    }
    let m = mosaic(&mut s, &["over", "gained"], "first");
    assert_eq!((&m.bands[0].data[..], m.band_count(), m.bands[3].name.as_str()), (&[1.0, 8.0, 9.0, 3.0, 4.0][..], 4, "Alpha"));
    // A first input's no-data value marks the gap as well as its alpha.
    let m = mosaic(&mut s, &["holed", "gained"], "first");
    assert_eq!((m.nodata, &m.bands[0].data[..]), (Some(0.0), &[1.0, 2.0, 0.0, 7.0, 4.0][..]));
    assert_eq!(m.bands[3].data, [255.0, 255.0, 0.0, 255.0, 255.0]);
    for (inputs, why) in
        [(["gained", "wide"], "has 3 bands"), (["wide", "gained"], "has 4 bands"), (["white", "gained"], "white's no-data value is 255")]
    {
        let e = s.run("raster.mosaic", &json!({"inputs": inputs})).unwrap_err();
        assert!(e.contains(why), "{inputs:?}: {e}");
    }
}

/// Alpha can come with a later tile, so the ones before it are held to it too: one that isn't a colour
/// image, or whose opaque is another number, would be drawn see-through.
#[test]
fn a_tile_that_cant_be_opaque_beside_alpha_is_refused_in_any_order() {
    let three = |name: &str, at: usize, data_type: &str, color: ColorHint| {
        let mut r = tile(name, at, 2, &[&[8.0, 9.0][..]; 3], None, data_type);
        r.color = color;
        r
    };
    let rgb = || ColorHint::Rgb { alpha: false };
    let mut clear = tile("clear", 4, 2, &[&[3.0, 4.0], &[3.0, 4.0], &[3.0, 4.0], &[255.0, 0.0]], None, "UInt8");
    clear.color = ColorHint::Rgb { alpha: true };
    let mut s = session([
        three("a", 0, "UInt8", rgb()),
        three("beside", 2, "UInt8", rgb()),
        three("grey", 2, "UInt8", ColorHint::Gray),
        three("float", 2, "Float32", rgb()),
        clear,
    ]);
    for operator in OPERATORS {
        for odd in ["grey", "float"] {
            for inputs in [["a", odd, "clear"], ["a", "clear", odd]] {
                let run = s.run("raster.mosaic", &json!({"inputs": inputs, "operator": operator}));
                assert!(run.is_err_and(|e| e.contains(odd)), "{operator}: {inputs:?}");
            }
        }
        assert_eq!(
            mosaic(&mut s, &["a", "beside", "clear"], operator).bands[3].data,
            [255.0, 255.0, 255.0, 255.0, 255.0, 0.0],
            "{operator}"
        );
    }
    // Without the one with alpha, they join as before.
    for odd in ["grey", "float"] {
        assert_eq!(mosaic(&mut s, &["a", odd], "first").band_count(), 3, "{odd}");
    }
}

/// A grey image's GeoTIFF holds no alpha, so its gaps are marked with a byte no cell holds: in the
/// file they are none too, not 0.
#[test]
fn a_grey_mosaics_gaps_are_none_in_its_file() {
    let grey = |name: &str, at: usize, v: &[f32]| {
        let mut r = tile(name, at, 2, &[v, &[255.0, 255.0]], None, "UInt8");
        r.color = ColorHint::GrayAlpha;
        r
    };
    let mut s = session([grey("a", 0, &[0.0, 7.0]), grey("beside", 2, &[5.0, 6.0]), grey("apart", 3, &[5.0, 6.0])]);
    for operator in OPERATORS {
        let (file, layer) = written(&mut s, &["a", "apart"], operator);
        for m in [&file, &layer] {
            assert_eq!((m.data_type.as_str(), m.nodata), ("UInt8", Some(254.0)), "{operator}");
            assert_eq!(values(m, 0), [Some(0.0), Some(7.0), None, Some(5.0), Some(6.0)], "{operator}");
        }
        assert_eq!(layer.color, ColorHint::GrayAlpha, "{operator}");
        let (file, _) = written(&mut s, &["a", "beside"], operator);
        assert_eq!((file.data_type.as_str(), file.nodata), ("UInt8", None), "{operator}");
        assert_eq!(values(&file, 0), [Some(0.0), Some(7.0), Some(5.0), Some(6.0)], "{operator}");
    }
}

/// What isn't bytes is kept as it is: decimals a later tile brings under an 8-bit first one, in colour
/// and in grey, with a gap and without; and a gap in a band beside the colours, which their alpha
/// doesn't cover, stays one.
#[test]
fn decimals_and_gaps_beside_the_colours_are_kept() {
    let colour = |mut r: Raster, alpha: bool| {
        r.color = ColorHint::Rgb { alpha };
        r
    };
    let [whole, half, clear] = [[1.0, 2.0], [10.5, 20.0], [255.0, 255.0]];
    let rgb = |v: [f32; 2]| [v; 3];
    let bands = |v: &[[f32; 2]]| v.to_vec();
    let made = |name: &str, at: usize, v: Vec<[f32; 2]>, data_type: &str| {
        tile(name, at, 2, &v.iter().map(|b| &b[..]).collect::<Vec<_>>(), None, data_type)
    };
    let five = |v: [f32; 2]| bands(&[v, v, v, clear, v]);
    let mut s = session([
        colour(made("bytes", 0, bands(&rgb(whole)), "UInt8"), false),
        colour(made("beside", 2, bands(&rgb(half)), "Float32"), false),
        colour(made("apart", 3, bands(&rgb(half)), "Float32"), false),
        made("grey", 0, bands(&[whole]), "UInt8"),
        made("greybeside", 2, bands(&[half]), "Float32"),
        made("greyapart", 3, bands(&[half]), "Float32"),
        colour(made("five", 0, five(whole), "UInt8"), true),
        colour(made("fiveapart", 3, five([3.0, 4.0]), "UInt8"), true),
    ]);
    for inputs in [["bytes", "beside"], ["bytes", "apart"], ["grey", "greybeside"], ["grey", "greyapart"]] {
        let (file, layer) = written(&mut s, &inputs, "first");
        for m in [&file, &layer] {
            assert_eq!(values(m, 0)[m.width as usize - 2..], [Some(10.5), Some(20.0)], "{inputs:?}");
        }
        assert_eq!((file.data_type.as_str(), file.band_count()), ("Float32", if inputs[0] == "bytes" { 3 } else { 1 }), "{inputs:?}");
    }
    for operator in OPERATORS {
        let m = mosaic(&mut s, &["five", "fiveapart"], operator);
        assert_eq!(values(&m, 4), [Some(1.0), Some(2.0), None, Some(3.0), Some(4.0)], "{operator}");
        assert!(m.see_through_cells(0).unwrap()(2), "{operator}");
    }
}

/// A colour table takes the colours of the values only a later tile holds. A value two tiles hold in
/// different colours keeps the first one's, and is said, as is a table the first tile has no place for.
#[test]
fn colour_tables_are_joined_and_a_clash_is_said() {
    let [black, red, blue, green] = [[0, 0, 0, 255], [255, 0, 0, 255], [0, 0, 255, 255], [0, 255, 0, 255]];
    let classes = |name: &str, at: usize, v: &[f32], table: &[[u8; 4]]| {
        let mut r = tile(name, at, 2, &[v], None, "UInt8");
        r.color = ColorHint::Palette(table.to_vec());
        r
    };
    let mut s = session([
        classes("a", 0, &[0.0, 1.0], &[black, red]),
        // 1 is blue here, but no cell holds it.
        classes("more", 2, &[0.0, 2.0], &[black, blue, green]),
        classes("other", 2, &[0.0, 1.0], &[black, blue]),
        tile("grey", 2, 2, &[&[0.0, 1.0]], None, "UInt8"),
        {
            let mut r = classes("empty", 2, &[7.0, 7.0], &[black, blue]);
            r.nodata = Some(7.0);
            r
        },
        tile("bareempty", 2, 2, &[&[7.0, 7.0]], Some(7.0), "UInt8"),
        // 1 is red here, but no cell holds it.
        classes("zeros", 0, &[0.0, 0.0], &[black, red]),
    ]);
    let made = |s: &mut Session, inputs: &[&str]| {
        let mut colour = None;
        let said = losses(s, LossCode::DroppedColorTable, |s| colour = Some(mosaic(s, inputs, "first").color));
        (colour.unwrap(), said)
    };
    assert_eq!(made(&mut s, &["a", "more"]), (ColorHint::Palette(vec![black, red, green]), vec![]));
    assert_eq!(made(&mut s, &["a", "a"]), (ColorHint::Palette(vec![black, red]), vec![]));
    // A tile without a table is drawn in the first one's colours: no value is lost, but it is said.
    let bare = "first: some inputs have no colour table, so their values are drawn in the mosaic's colours: grey";
    for (inputs, times) in [(["a", "grey"], 1), (["a", "more"], 0)] {
        let mark = s.notice_mark();
        assert_eq!(made(&mut s, &inputs).1, Vec::<String>::new());
        assert_eq!(s.notices_since(mark).iter().filter(|n| n.loss().is_none() && n.text == bare).count(), times, "{inputs:?}");
    }
    let clash = "first: 1 class value(s) have different colours in different inputs, and the mosaic keeps the earlier input's; other colours are in: other";
    assert_eq!(made(&mut s, &["a", "other"]), (ColorHint::Palette(vec![black, red]), vec![clash.to_string()]));
    // Said of the mosaic's colours, as a value may take its colour from a later table.
    let mark = s.notice_mark();
    assert_eq!(made(&mut s, &["zeros", "grey", "other"]), (ColorHint::Palette(vec![black, blue]), vec![]));
    assert_eq!(s.notices_since(mark).iter().filter(|n| n.loss().is_none() && n.text == bare).count(), 1);
    let gone = "first: the colour table(s) of a are not kept, as grey has none";
    assert_eq!(made(&mut s, &["grey", "a"]), (ColorHint::Gray, vec![gone.to_string()]));
    // An input with no value has no colour to lose, nor is it drawn in another's.
    let mark = s.notice_mark();
    assert_eq!(made(&mut s, &["grey", "empty"]), (ColorHint::Gray, vec![]));
    assert_eq!(made(&mut s, &["a", "empty"]), (ColorHint::Palette(vec![black, red]), vec![]));
    assert_eq!(made(&mut s, &["a", "bareempty"]).1, Vec::<String>::new());
    assert!(!s.notices_since(mark).iter().any(|n| n.text.contains("no colour table")));
    // Its GeoTIFF holds the table.
    let (file, _) = written(&mut s, &["a", "more"], "first");
    assert!(matches!(&file.color, ColorHint::Palette(t) if t[..3] == [black, red, green]), "{:?}", file.color);
}

/// A value that comes out as the mosaic's no-data value (the first input's) can't be told from
/// none: said, counted and coded, and only then.
#[test]
fn a_value_that_comes_out_as_no_data_is_said() {
    let mut s =
        session([tile("a", 0, 3, &[&[-1.0, 5.0, 6.0]], Some(0.0), "Float32"), tile("b", 0, 3, &[&[1.0, 0.0, 7.0]], None, "Float32")]);
    for (operator, lost) in [("mean", 1), ("last", 1), ("min", 1), ("max", 0)] {
        let said = losses(&mut s, LossCode::DroppedValue, |s| {
            let m = mosaic(s, &["a", "b"], operator);
            assert_eq!(values(&m, 0).iter().filter(|v| v.is_none()).count(), lost, "{operator}");
        });
        let want = format!("{operator}: {lost} value(s) equal 0, the mosaic's no-data value (a's), and read as no-data");
        assert_eq!(said, if lost > 0 { vec![want] } else { vec![] }, "{operator}");
    }
}

/// With first too: a later input's value equal to the first's no-data value keeps its cell, so no
/// input after it fills it, and is said once with a count (#6402).
#[test]
fn first_says_a_value_that_comes_out_as_no_data_and_keeps_its_cell() {
    let mut s = session([
        tile("a", 0, 3, &[&[0.0, 0.0, 6.0]], Some(0.0), "Float32"),
        tile("b", 0, 3, &[&[0.0, 5.0, 0.0]], None, "Float32"),
        tile("c", 0, 3, &[&[9.0, 9.0, 9.0]], None, "Float32"),
    ]);
    let said = losses(&mut s, LossCode::DroppedValue, |s| {
        let m = mosaic(s, &["a", "b", "c"], "first");
        assert_eq!(values(&m, 0), [None, Some(5.0), Some(6.0)]);
    });
    assert_eq!(said, ["first: 1 value(s) equal 0, the mosaic's no-data value (a's), and read as no-data"]);
    // None of the values is the no-data value, so nothing is said.
    let mut s =
        session([tile("a", 0, 3, &[&[0.0, 0.0, 6.0]], Some(0.0), "Float32"), tile("b", 0, 3, &[&[4.0, 5.0, 0.5]], None, "Float32")]);
    let said = losses(&mut s, LossCode::DroppedValue, |s| {
        assert_eq!(values(&mosaic(s, &["a", "b"], "first"), 0), [Some(4.0), Some(5.0), Some(6.0)]);
    });
    assert!(said.is_empty(), "{said:?}");
}

/// So is one equal to the no-data value the mosaic takes when the first input has none.
#[test]
fn a_value_equal_to_the_no_data_a_mosaic_takes_is_said() {
    let least = -3.4e38_f32;
    let mut s = session([
        tile("least", 0, 2, &[&[least, 0.5]], None, "Float32"),
        tile("plain", 0, 2, &[&[1.5, 0.5]], None, "Float32"),
        tile("beside", 2, 1, &[&[2.5]], None, "Float32"),
        tile("apart", 3, 1, &[&[2.5]], None, "Float32"),
    ]);
    for operator in OPERATORS {
        for (inputs, want, lost) in [
            (["least", "apart"], vec![None, Some(0.5), None, Some(2.5)], 1),
            (["plain", "apart"], vec![Some(1.5), Some(0.5), None, Some(2.5)], 0),
            (["least", "beside"], vec![None, Some(0.5), Some(2.5)], 1),
            (["plain", "beside"], vec![Some(1.5), Some(0.5), Some(2.5)], 0),
        ] {
            let said = losses(&mut s, LossCode::DroppedValue, |s| {
                assert_eq!(values(&mosaic(s, &inputs, operator), 0), want, "{operator} {inputs:?}");
            });
            let text = format!("{operator}: 1 value(s) equal {least}, the mosaic's no-data value, and read as no-data");
            assert_eq!(said, if lost > 0 { vec![text] } else { vec![] }, "{operator} {inputs:?}");
        }
    }
}

/// An operator that isn't one is refused before any input is read, and none lifts the grid's rules.
#[test]
fn an_unknown_operator_is_refused_and_the_grid_still_has_to_match() {
    let mut coarse = tile("coarse", 0, 2, &[&[1.0, 2.0]], None, "Float32");
    coarse.transform.pixel_width = 20.0;
    let mut other = tile("other", 0, 2, &[&[1.0, 2.0]], None, "Float32");
    other.crs = Crs::Epsg(32632);
    let mut s = session([tile("a", 0, 2, &[&[1.0, 2.0]], None, "Float32"), coarse, other]);
    for operator in [json!("blend"), json!(""), json!("Mean"), json!(1), json!(["min"])] {
        let e = s.run("raster.mosaic", &json!({"inputs": ["a", "gone.tif"], "operator": operator})).unwrap_err();
        assert!(e.contains("operator is first, last, mean, min or max"), "{operator}: {e}");
    }
    for operator in OPERATORS {
        for (other, why) in [("coarse", "resample them"), ("other", "reproject them")] {
            let e = s.run("raster.mosaic", &json!({"inputs": ["a", other], "operator": operator})).unwrap_err();
            assert!(e.contains(why), "{operator}: {e}");
        }
    }
}
