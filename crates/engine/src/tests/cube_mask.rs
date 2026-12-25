//! Cloud-free summaries of a STAC collection: each date's cells masked by the same item's quality
//! band, then the median or the first clear date (`cube.reduce`'s `mask`, `median`, `first` and
//! `order`), over a small collection served here.
use super::*;

/// `size` × `size` cells over [10, 11] × [45, 46], in degrees, as `values` (row by row) say.
fn cog(values: Vec<f32>, size: u32, nodata: Option<f64>) -> Vec<u8> {
    cog_of(values, size, size, 1.0 / f64::from(size), nodata)
}

/// `width` × `height` cells of `px` degrees from (10, 46), as `values` (row by row) say.
fn cog_of(values: Vec<f32>, width: u32, height: u32, px: f64, nodata: Option<f64>) -> Vec<u8> {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster};
    let t = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: px, pixel_height: -px };
    let r = Raster::new("r", width, height, vec![values], t, Crs::LonLat, nodata, ColorHint::Gray, "Float32").unwrap();
    rustgis_data::raster::cogwrite::write(&r, 0).unwrap()
}

/// Date k's red value at cell (col, row): 100 (k + 1) plus the cell's place, so each date's
/// value tells which it is.
fn red(k: usize, col: usize, row: usize) -> f32 {
    (100 * (k + 1) + row * 8 + col) as f32
}

/// Three dates of a red band and its SCL-like mask (4 clear, 9 cloud, 0 no-data): the first
/// clear in the west half (a share of 0.5), the second everywhere but the two north rows, on a
/// mask of twice the band's cells (4 × 4, read onto it by nearest neighbour: 0.75), the third
/// only in the two east columns, no-data elsewhere (0.25). A fourth item, the earliest, has no
/// mask and is left out. The cells no date has clear (two north rows, columns 4 and 5) are empty.
pub(super) fn collection() -> (String, String) {
    let band = |k: usize| cog((0..64).map(|c| red(k, c % 8, c / 8)).collect(), 8, None);
    let masks = [
        cog((0..64).map(|c| if c % 8 < 4 { 4.0 } else { 9.0 }).collect(), 8, Some(0.0)),
        cog((0..16).map(|c| if c / 4 == 0 { 9.0 } else { 4.0 }).collect(), 4, Some(0.0)),
        cog((0..64).map(|c| if c % 8 >= 6 { 4.0 } else { 0.0 }).collect(), 8, Some(0.0)),
    ];
    let mut files: Vec<(String, Vec<u8>)> = (0..4).map(|k| (format!("/b{k}.tif"), band(k))).collect();
    files.extend(masks.into_iter().enumerate().map(|(k, m)| (format!("/m{k}.tif"), m)));
    let (files, _) = serve_ranged_files(files);
    let dates = ["2024-01-01", "2024-01-17", "2024-02-02", "2023-12-16"];
    let features: Vec<String> = dates
        .iter()
        .enumerate()
        .map(|(k, d)| {
            let scl = if k < 3 { format!(r#", "SCL": {{"href": "{files}/m{k}.tif"}}"#) } else { String::new() };
            format!(
                r#"{{"type": "Feature", "id": "s{k}", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
                   "properties": {{"datetime": "{d}T00:00:00Z", "bdc:tiles": ["t1"]}},
                   "assets": {{"B04": {{"href": "{files}/b{k}.tif"}}{scl}}}}}"#
            )
        })
        .collect();
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    (format!("{}/v1", serve_routes(vec![("/v1/search", search)], 64)), files)
}

/// Which dates are clear at cell (col, row), in date order.
fn clear(col: usize, row: usize) -> Vec<usize> {
    [col < 4, row >= 2, col >= 6].iter().enumerate().filter(|(_, c)| **c).map(|(k, _)| k).collect()
}

#[test]
fn a_cloud_free_summary_of_a_stac_collection() {
    use crate::cmd::stac::PIECE_VALUES;
    let (api, _) = collection();
    let mut s = Session::new(Project::default());
    let scl = json!({"asset": "SCL", "keep": [4, 5, 6]});
    let base = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01", "end": "2024-02-29", "mask": scl});
    let with = |extra: Value| {
        let mut p = base.clone();
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        p
    };
    let reduce = |s: &mut Session, p: &Value| -> Vec<f32> {
        let r = s.run("cube.reduce", p).unwrap_or_else(|e| panic!("{p}: {e}"));
        let l = s.map().layer(r["layers"][0].as_u64().unwrap() as u32).unwrap();
        let raster = l.raster.as_ref().unwrap().preview_ok("test fixture").cloned().unwrap();
        assert_eq!((raster.width, raster.height), (8, 8));
        raster.bands[0].data.clone()
    };
    let check = |got: &[f32], want: &dyn Fn(usize, usize) -> Option<f32>, what: &str| {
        for (c, v) in got.iter().enumerate() {
            let (col, row) = (c % 8, c / 8);
            match want(col, row) {
                Some(w) => assert!((v - w).abs() < 1e-3, "{what} ({col}, {row}): {v} vs {w}"),
                None => assert!(v.is_nan(), "{what} ({col}, {row}): {v}, not empty"),
            }
        }
    };
    // The best pixel, the clearest date first (the default with a mask): the second date, then the
    // first, then the third; the item without a mask left out, and said.
    let mark = s.notice_mark();
    let first = reduce(&mut s, &with(json!({"stat": "first"})));
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert!(said.iter().any(|t| t.contains("1 item(s) left out") && t.contains("SCL")), "{said:?}");
    assert!(!said.iter().any(|t| t.contains("ignores") || t.contains("outside")), "{said:?}");
    let by = |order: &'static [usize]| {
        move |col: usize, row: usize| order.iter().find(|k| clear(col, row).contains(k)).map(|k| red(*k, col, row))
    };
    check(&first, &by(&[1, 0, 2]), "first, clearest");
    // In date order and latest first.
    check(&reduce(&mut s, &with(json!({"stat": "first", "order": "date"}))), &by(&[0, 1, 2]), "first, by date");
    check(&reduce(&mut s, &with(json!({"stat": "first", "order": "-date"}))), &by(&[2, 1, 0]), "first, latest");
    // The clear dates' median (the mean of two), and their mean.
    let middle = |col: usize, row: usize| {
        let v: Vec<f32> = clear(col, row).iter().map(|k| red(*k, col, row)).collect();
        (!v.is_empty()).then(|| v.iter().sum::<f32>() / v.len() as f32)
    };
    check(&reduce(&mut s, &with(json!({"stat": "median"}))), &middle, "median");
    check(&reduce(&mut s, &with(json!({"stat": "mean"}))), &middle, "mean");
    // Dropping the cloud class instead: the third date's no-data never lets a cell through.
    let drop = json!({"stat": "first", "order": "date", "mask": {"asset": "scl", "drop": [8, 9, 10]}});
    check(&reduce(&mut s, &with(drop)), &by(&[0, 1, 2]), "first, dropping clouds");
    // Read in two pieces of four rows: the same, the clear shares being the whole area's.
    PIECE_VALUES.with(|v| v.set(Some(8 * 4 * 3)));
    let in_pieces = reduce(&mut s, &with(json!({"stat": "first"})));
    let median_in_pieces = reduce(&mut s, &with(json!({"stat": "median"})));
    PIECE_VALUES.with(|v| v.set(None));
    check(&in_pieces, &by(&[1, 0, 2]), "first in pieces");
    check(&median_in_pieces, &middle, "median in pieces");
    // Unmasked, every item counts: first takes the earliest date, the fourth item's, and the
    // median of four.
    let mut plain = with(json!({"stat": "first"}));
    plain.as_object_mut().unwrap().remove("mask");
    check(&reduce(&mut s, &plain), &|col, row| Some(red(3, col, row)), "unmasked first");
    plain["stat"] = json!("median");
    check(&reduce(&mut s, &plain), &|col, row| Some((red(1, col, row) + red(2, col, row)) / 2.0), "unmasked median");
    // What can't be asked: first by clear share without a mask, once the cube is found unmasked;
    // the others before anything is read but the search.
    plain["stat"] = json!("first");
    plain["order"] = json!("clear");
    let e = s.run("cube.reduce", &plain).unwrap_err();
    assert!(e.contains("give \"mask\""), "{e}");
    for (bad, said) in [
        (json!({"stat": "mean", "order": "date"}), "order is first's"),
        (json!({"stat": "first", "order": "cloud"}), "order is clear, date or -date"),
        (json!({"stat": "first", "mask": {"asset": "SCL", "keep": []}}), "keep is a list"),
        (json!({"stat": "first", "mask": {"asset": "QA", "keep": [1]}}), "no item of s2 has both"),
    ] {
        let e = s.run("cube.reduce", &with(bad.clone())).unwrap_err();
        assert!(e.contains(said), "{bad}: {e}");
    }
}

/// The median and the first value of each cell over a stack of layers (no mask: a stack's layers
/// have no quality band), and a mask asked of one refused.
#[test]
fn median_and_first_of_a_stack() {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
    let mut s = Session::new(Project::default());
    let mut names = Vec::new();
    // Three layers of 2 × 1 cells; the second's first cell has no value.
    let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
    for (date, a, b) in [("2020-01-01", 3.0, 10.0), ("2020-02-01", f32::NAN, 20.0), ("2020-03-01", 1.0, 40.0)] {
        let name = format!("ndvi_{date}");
        let r = Raster::new(&name, 2, 1, vec![vec![a, b]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let bytes = geotiff::write(&r, 0).unwrap();
        crate::cmd::raster::add_raster(&mut s, &name, rustgis_map::RasterLayer::from_bytes(r, format!("{name}.tif"), bytes)).unwrap();
        names.push(json!(name));
    }
    let get = |s: &mut Session, p: Value| -> Vec<f32> {
        let r = s.run("cube.reduce", &p).unwrap_or_else(|e| panic!("{p}: {e}"));
        s.map().layer(r["layers"][0].as_u64().unwrap() as u32).unwrap().raster.as_ref().unwrap().preview_ok("test fixture").unwrap().bands
            [0]
        .data
        .clone()
    };
    assert_eq!(get(&mut s, json!({"layers": names, "stat": "median"})), [2.0, 20.0]);
    assert_eq!(get(&mut s, json!({"layers": names, "stat": "first"})), [3.0, 10.0]);
    assert_eq!(get(&mut s, json!({"layers": names, "stat": "first", "order": "-date"})), [1.0, 40.0]);
    let e = s.run("cube.reduce", &json!({"layers": names, "stat": "first", "mask": {"asset": "SCL", "keep": [4]}})).unwrap_err();
    assert!(e.contains("STAC collection"), "{e}");
    let e = s.run("cube.reduce", &json!({"layers": names, "stat": "first", "order": "clear"})).unwrap_err();
    assert!(e.contains("give \"mask\""), "{e}");
    let e = s.run("zarr.reduce", &json!({"layer": names[0], "stat": "median"})).unwrap_err();
    assert!(e.contains("cube.reduce's"), "{e}");
}

/// A band pixel its item's mask file doesn't cover (masks of the west half only) is left out as
/// not clear, and said with the count and the mask.
#[test]
fn band_pixels_outside_their_mask_are_said() {
    let band = |k: usize| cog((0..64).map(|c| red(k, c % 8, c / 8)).collect(), 8, None);
    let west = || cog_of(vec![4.0; 32], 4, 8, 0.125, Some(0.0));
    let (files, _) = serve_ranged_files(vec![
        ("/b0.tif".into(), band(0)),
        ("/b1.tif".into(), band(1)),
        ("/m0.tif".into(), west()),
        ("/m1.tif".into(), west()),
    ]);
    let features: Vec<String> = ["2024-01-01", "2024-01-17"]
        .iter()
        .enumerate()
        .map(|(k, d)| {
            format!(
                r#"{{"type": "Feature", "id": "s{k}", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
                   "properties": {{"datetime": "{d}T00:00:00Z", "bdc:tiles": ["t1"]}},
                   "assets": {{"B04": {{"href": "{files}/b{k}.tif"}}, "SCL": {{"href": "{files}/m{k}.tif"}}}}}}"#
            )
        })
        .collect();
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    let api = format!("{}/v1", serve_routes(vec![("/v1/search", search)], 8));
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2024-01-01", "end": "2024-01-31",
        "mask": {"asset": "SCL", "keep": [4]}, "stat": "first", "order": "date"});
    let r = s.run("cube.reduce", &p).unwrap();
    let data = s
        .map()
        .layer(r["layers"][0].as_u64().unwrap() as u32)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .preview_ok("test fixture")
        .cloned()
        .unwrap();
    for (c, v) in data.bands[0].data.iter().enumerate() {
        let (col, row) = (c % 8, c / 8);
        if col < 4 {
            assert_eq!(*v, red(0, col, row), "({col}, {row})");
        } else {
            assert!(v.is_nan(), "({col}, {row}): {v}");
        }
    }
    // 32 pixels a date, two dates, said once; every item has its mask, so none is said left out.
    let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
    assert_eq!(said.iter().filter(|t| t.contains("64 band pixel(s) with a value lie outside") && t.contains("/m")).count(), 1, "{said:?}");
    assert!(!said.iter().any(|t| t.contains("item(s) left out")), "{said:?}");
}

/// A mask of 32-bit whole numbers past 2^24, which `f32` rounds, is refused rather than tested on
/// rounded bits.
#[test]
fn a_mask_past_2_to_the_24_is_refused() {
    let band = |k: usize| cog((0..64).map(|c| red(k, c % 8, c / 8)).collect(), 8, None);
    let wide = || {
        rustgis_data::raster::cog::example_with(&rustgis_data::raster::cog::Example { size: 8, tile: 16, wide: true, ..Default::default() })
    };
    let (files, _) = serve_ranged_files(vec![
        ("/b0.tif".into(), band(0)),
        ("/b1.tif".into(), band(1)),
        ("/m0.tif".into(), wide()),
        ("/m1.tif".into(), wide()),
    ]);
    let features: Vec<String> = ["2024-01-01", "2024-01-17"]
        .iter()
        .enumerate()
        .map(|(k, d)| {
            format!(
                r#"{{"type": "Feature", "id": "s{k}", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
                   "properties": {{"datetime": "{d}T00:00:00Z", "bdc:tiles": ["t1"]}},
                   "assets": {{"B04": {{"href": "{files}/b{k}.tif"}}, "QA": {{"href": "{files}/m{k}.tif"}}}}}}"#
            )
        })
        .collect();
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    let api = format!("{}/v1", serve_routes(vec![("/v1/search", search)], 8));
    let mut s = Session::new(Project::default());
    for order in ["date", "clear"] {
        let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2024-01-01", "end": "2024-01-31",
            "mask": {"asset": "QA", "bits": {"unset": [0]}}, "stat": "first", "order": order});
        let e = s.run("cube.reduce", &p).unwrap_err();
        assert!(e.contains("past 2^24") && e.contains("/m"), "{order}: {e}");
    }
}

/// The clearest date is the one whose masks let through the most of the area, counting once
/// what two overlapping tiles both let through: date 0's two tiles are both clear in the west
/// half only (a share of 0.5, not 1), date 1's one tile in the west three quarters (0.75), so
/// date 1 comes first. Date 1's mask stores 0 in the east, a no-data its STAC metadata names but
/// its header doesn't: never let through, even by a mask that drops only the clouds.
#[test]
fn the_clear_share_counts_overlapping_tiles_once_and_skips_declared_no_data() {
    let band = |k: usize| cog((0..64).map(|c| red(k, c % 8, c / 8)).collect(), 8, None);
    let west = || cog((0..64).map(|c| if c % 8 < 4 { 4.0 } else { 9.0 }).collect(), 8, None);
    let three = cog((0..64).map(|c| if c % 8 < 6 { 4.0 } else { 0.0 }).collect(), 8, None);
    let (files, _) = serve_ranged_files(vec![
        ("/a1.tif".into(), band(0)),
        ("/a2.tif".into(), band(0)),
        ("/b.tif".into(), band(1)),
        ("/ma1.tif".into(), west()),
        ("/ma2.tif".into(), west()),
        ("/mb.tif".into(), three),
    ]);
    let item = |id: &str, d: &str, tile: &str, b: &str, m: &str, extra: &str| {
        format!(
            r#"{{"type": "Feature", "id": "{id}", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
               "properties": {{"datetime": "{d}T00:00:00Z", "bdc:tiles": ["{tile}"]}},
               "assets": {{"B04": {{"href": "{files}/{b}"}}, "SCL": {{"href": "{files}/{m}"{extra}}}}}}}"#
        )
    };
    let features = [
        item("a1", "2024-01-01", "t1", "a1.tif", "ma1.tif", ""),
        item("a2", "2024-01-01", "t2", "a2.tif", "ma2.tif", ""),
        item("b", "2024-01-17", "t1", "b.tif", "mb.tif", r#", "raster:bands": [{"nodata": 0}]"#),
    ];
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    let api = format!("{}/v1", serve_routes(vec![("/v1/search", search)], 8));
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2024-01-01", "end": "2024-01-31",
        "mask": {"asset": "SCL", "drop": [9]}, "stat": "first"});
    let r = s.run("cube.reduce", &p).unwrap_or_else(|e| panic!("{e}"));
    let data = s
        .map()
        .layer(r["layers"][0].as_u64().unwrap() as u32)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .preview_ok("test fixture")
        .cloned()
        .unwrap();
    for (c, v) in data.bands[0].data.iter().enumerate() {
        let (col, row) = (c % 8, c / 8);
        if col < 6 {
            assert_eq!(*v, red(1, col, row), "({col}, {row}): date 1 first");
        } else {
            assert!(v.is_nan(), "({col}, {row}): {v}, not empty");
        }
    }
}

/// Two items of one day on two tiles that share one data file each keep their own mask: the
/// first tile's clear in the west half, the second's in the east, so every cell has that day's
/// value once; the other day is all cloud.
#[test]
fn items_sharing_a_data_file_keep_their_own_masks() {
    let band = cog((0..64).map(|c| red(0, c % 8, c / 8)).collect(), 8, None);
    let half = |west: bool| cog((0..64).map(|c| if (c % 8 < 4) == west { 4.0 } else { 9.0 }).collect(), 8, None);
    let (files, _) = serve_ranged_files(vec![
        ("/b.tif".into(), band),
        ("/mw.tif".into(), half(true)),
        ("/me.tif".into(), half(false)),
        ("/mc.tif".into(), cog(vec![9.0; 64], 8, None)),
    ]);
    let item = |id: &str, d: &str, tile: &str, m: &str| {
        format!(
            r#"{{"type": "Feature", "id": "{id}", "collection": "s2", "bbox": [10, 45, 11, 46], "geometry": null,
               "properties": {{"datetime": "{d}T00:00:00Z", "bdc:tiles": ["{tile}"]}},
               "assets": {{"B04": {{"href": "{files}/b.tif"}}, "SCL": {{"href": "{files}/{m}"}}}}}}"#
        )
    };
    let features =
        [item("w", "2024-01-01", "t1", "mw.tif"), item("e", "2024-01-01", "t2", "me.tif"), item("c", "2024-01-17", "t1", "mc.tif")];
    let search = format!(r#"{{"type": "FeatureCollection", "features": [{}]}}"#, features.join(","));
    let api = format!("{}/v1", serve_routes(vec![("/v1/search", search)], 8));
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2024-01-01", "end": "2024-01-31",
        "mask": {"asset": "SCL", "keep": [4]}, "stat": "count"});
    let r = s.run("cube.reduce", &p).unwrap_or_else(|e| panic!("{e}"));
    let data = s
        .map()
        .layer(r["layers"][0].as_u64().unwrap() as u32)
        .unwrap()
        .raster
        .as_ref()
        .unwrap()
        .preview_ok("test fixture")
        .cloned()
        .unwrap();
    assert!(data.bands[0].data.iter().all(|v| *v == 1.0), "{:?}", data.bands[0].data);
}

/// What a read with callbacks gives, its reads answered on their own threads.
pub(super) fn with_callbacks<T: Send + 'static>(start: impl FnOnce(Box<dyn FnOnce(Result<T, String>) + Send>)) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    start(Box::new(move |r| tx.send(r).unwrap_or_default()));
    // test-wait: the files are served on threads of their own
    rx.recv_timeout(std::time::Duration::from_secs(60)).expect("the read ended")
}

/// Whether two slices hold the same cells (NaN for none), on one grid.
pub(super) fn same_slice(
    a: &Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>,
    b: &Option<(std::sync::Arc<rustgis_data::raster::Raster>, usize)>,
) {
    let ((a, ab), (b, bb)) = (a.as_ref().unwrap(), b.as_ref().unwrap());
    assert_eq!((a.width, a.height, ab, a.bands.len()), (b.width, b.height, bb, b.bands.len()));
    assert_eq!(a.transform, b.transform);
    for (x, y) in a.bands.iter().zip(&b.bands) {
        for (c, (u, v)) in x.data.iter().zip(&y.data).enumerate() {
            assert!(u == v || (u.is_nan() && v.is_nan()), "cell {c}: {u} vs {v}");
        }
    }
}

/// A STAC cube's slice read with callbacks, as the browser will read it (#3883), is the slice
/// waited for: each date's mean, its first with the cells already decided left out, its mask
/// applied, and its clear share.
#[test]
fn a_slice_read_with_callbacks_is_the_one_waited_for() {
    use crate::cmd::cube::TimeCube;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let (api, _) = collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "mask": {"asset": "SCL", "keep": [4, 5, 6]}});
    let cube = Arc::new(crate::cmd::stac::stac_cube(&mut s, &p).unwrap());
    let decided = |c: usize| c % 8 < 2;
    assert_eq!(cube.dates().len(), 3);
    for i in 0..cube.dates().len() {
        let waited = cube.slice_of(i, 0).unwrap();
        let called = with_callbacks(|done| cube.read_slice_with_callbacks(i, 0, None, Arc::default(), done)).unwrap();
        same_slice(&waited, &called);
        let waited = cube.first_slice_of(i, 0, &decided).unwrap();
        let called = with_callbacks(|done| cube.read_slice_with_callbacks(i, 0, Some(Box::new(decided)), Arc::default(), done)).unwrap();
        same_slice(&waited, &called);
        let waited = cube.clear_share(i, &AtomicBool::new(false)).unwrap();
        let called = with_callbacks(|done| cube.clear_share_with_callbacks(i, Arc::default(), done)).unwrap();
        assert_eq!(waited, called, "date {i}'s clear share");
        assert!(waited.is_some());
    }
}

/// The requests reads with callbacks made for the files under `files`, as they were made.
fn dispatched(files: &str) -> Vec<String> {
    let files = format!("{files}/");
    crate::cmd::stac::DISPATCHED.lock().unwrap().iter().filter(|r| r.contains(&files)).cloned().collect()
}

/// A read with callbacks cancelled makes no request after the Cancel, counted where the requests
/// are made (#3883): cancelled before it starts, none at all; cancelled between its reads (as
/// first looks at the cells decided, once the band's header is in), neither its mask nor its
/// bands. It ends as cancelled.
#[test]
fn a_cancelled_slice_read_asks_for_nothing_more() {
    use crate::cmd::stac::Stop;
    use std::sync::Arc;
    let (api, files) = collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "mask": {"asset": "SCL", "keep": [4, 5, 6]}});
    let cube = Arc::new(crate::cmd::stac::stac_cube(&mut s, &p).unwrap());
    let stop = Arc::new(Stop::default());
    stop.cancel();
    let before = dispatched(&files).len();
    let e = with_callbacks(|done| cube.read_slice_with_callbacks(0, 0, None, stop, done)).unwrap_err();
    assert_eq!(e, "cancelled");
    assert_eq!(dispatched(&files).len(), before, "nothing asked for");
    // Cancelled as first looks at the cells decided: the requests made by then, and none after.
    let stop = Arc::new(Stop::default());
    let (cancel, at) = (stop.clone(), Arc::new(std::sync::Mutex::new(None)));
    let (seen, under) = (at.clone(), files.clone());
    let decided = move |_: usize| {
        if !cancel.is_stopped() {
            cancel.cancel();
            *seen.lock().unwrap() = Some(dispatched(&under).len());
        }
        false
    };
    let e = with_callbacks(|done| cube.read_slice_with_callbacks(1, 0, Some(Box::new(decided)), stop, done)).unwrap_err();
    assert_eq!(e, "cancelled");
    let at = at.lock().unwrap().expect("cancelled between its reads");
    let made = dispatched(&files);
    assert!(made.len() == at, "nothing asked for after the cancel: {:?}", made.get(at..));
    // Cancelled before it had its reads, the read says nothing met the area.
    use crate::cmd::cube::TimeCube;
    assert!(cube.nothing_read().is_some(), "nothing read, so nothing met");
}

/// A clear share read in several bands of rows, a band's read needed before it is had (as a read
/// with callbacks finds them), looks at each band's window once and lets it go: the share is the
/// one waited for (#3883).
#[test]
fn a_clear_share_taken_again_reads_each_band_once() {
    use crate::cmd::cube::TimeCube;
    use std::sync::Arc;
    use std::sync::atomic::AtomicBool;
    let (api, _) = collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "mask": {"asset": "SCL", "keep": [4, 5, 6]}});
    let cube = Arc::new(crate::cmd::stac::stac_cube(&mut s, &p).unwrap());
    // A few points, so each mask is read in several bands of rows.
    crate::cmd::stac::SHARE_POINTS.with(|n| n.set(Some(16.0)));
    let mut most_bands = 0;
    for i in 0..cube.dates().len() {
        let waited = cube.clear_share(i, &AtomicBool::new(false)).unwrap();
        let (stepped, looks, bands) = cube.clear_share_needing_each_read(i).unwrap();
        assert_eq!(stepped, waited, "date {i}");
        assert_eq!(looks, 1, "date {i}: each band's window looked at once");
        most_bands = most_bands.max(bands);
    }
    // At least one mask is read in more than one band of rows, so a step is taken again past its
    // first band.
    assert!(most_bands > 1, "a mask read in {most_bands} band(s) of rows");
    crate::cmd::stac::SHARE_POINTS.with(|n| n.set(None));
}

/// First with every cell of a date's piece already decided, its mask covering the window, reads
/// neither the item's mask window nor its band (#3883): only headers are asked for, with
/// callbacks as when waited for, and the slice has nothing from it.
#[test]
fn a_date_whose_cells_are_all_decided_reads_no_values() {
    use crate::cmd::stac::Stop;
    use std::sync::Arc;
    let (api, files) = collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "mask": {"asset": "SCL", "keep": [4, 5, 6]}});
    let cube = Arc::new(crate::cmd::stac::stac_cube(&mut s, &p).unwrap());
    let before = dispatched(&files).len();
    let slice =
        with_callbacks(|done| cube.read_slice_with_callbacks(1, 0, Some(Box::new(|_| true)), Arc::new(Stop::default()), done)).unwrap();
    let made = dispatched(&files);
    let values: Vec<&String> = made.get(before..).unwrap_or_default().iter().filter(|r| r.starts_with("values:")).collect();
    assert!(values.is_empty(), "no window read: {values:?}");
    let (r, _) = slice.unwrap();
    assert!(r.bands[0].data.iter().all(|v| v.is_nan()), "nothing placed");
}

/// What a cube's build said, from the session: each notice's text and whether it is a warning.
pub(super) fn said_since(s: &Session, mark: u64) -> Vec<(String, bool)> {
    use rustgis_data::diagnostics::Severity;
    s.notices_since(mark).iter().map(|n| (n.text.clone(), n.severity == Severity::Warning)).collect()
}

/// A STAC cube built with callbacks, as the browser will build it (#3883), is the one waited for:
/// the same dates, grid and slices, and the same notices (an item without a mask left out, a
/// warning; the cell size read, a note).
#[test]
fn a_cube_built_with_callbacks_is_the_one_waited_for() {
    use crate::cmd::cube::TimeCube;
    use std::sync::Arc;
    let (api, _) = collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "mask": {"asset": "SCL", "keep": [4, 5, 6]}, "cellSize": 0.2});
    let mark = s.notice_mark();
    let waited = Arc::new(crate::cmd::stac::stac_cube(&mut s, &p).unwrap());
    let said = said_since(&s, mark);
    let mark = s.notice_mark();
    let (called, notices) = with_callbacks(|done| crate::cmd::stac::stac_cube_with_callbacks(&mut s, &p, Arc::default(), done)).unwrap();
    assert!(s.notices_since(mark).is_empty(), "the build with callbacks says nothing itself");
    assert_eq!(notices, said);
    assert!(notices.iter().any(|(t, warn)| *warn && t.contains("1 item(s) left out") && t.contains("SCL")), "{notices:?}");
    assert!(notices.iter().any(|(t, warn)| !*warn && t.contains("cellSize 0.2 is read as 0.125")), "{notices:?}");
    let called = Arc::new(called);
    assert_eq!(called.dates(), waited.dates());
    assert_eq!(called.dates().len(), 3);
    for i in 0..waited.dates().len() {
        same_slice(&waited.slice_of(i, 0).unwrap(), &called.slice_of(i, 0).unwrap());
    }
    // Cancelled before its headers are asked for: no cube, and "cancelled".
    let stop = Arc::new(crate::cmd::stac::Stop::default());
    stop.cancel();
    let e = with_callbacks(|done| crate::cmd::stac::stac_cube_with_callbacks(&mut s, &p, stop, done)).err();
    assert_eq!(e.as_deref(), Some("cancelled"));
    // What can't be built fails the same way both ways.
    // An area no file covers: the cover's headers read with callbacks too.
    let mut away = p.clone();
    away["bbox"] = json!([20, 45, 21, 46]);
    let waited = crate::cmd::stac::stac_cube(&mut s, &away).err();
    let called = with_callbacks(|done| crate::cmd::stac::stac_cube_with_callbacks(&mut s, &away, Arc::default(), done)).err();
    assert!(waited.as_deref().is_some_and(|e| e.contains("covers the area")), "{waited:?}");
    assert_eq!(called, waited);
}

/// A cube built with callbacks and cancelled while its search is under way ends as cancelled, and
/// asks for no more of the search's pages (#3883): its first page, held at the server until the
/// Cancel, has an item and a next page on the same host, which a build not cancelled asks for.
#[test]
fn a_cube_build_cancelled_during_its_search_ends_as_cancelled() {
    use std::io::{Read, Write};
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    // A STAC API whose search's first page has an item and a next page; each request said as it
    // comes, and the first page held while `hold` is set, until the test lets it go.
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let host = format!("http://{}", listener.local_addr().unwrap());
    let api = format!("{host}/v1");
    let (asked_tx, asked) = std::sync::mpsc::channel::<String>();
    let (go_tx, go) = std::sync::mpsc::channel::<()>();
    let hold = Arc::new(AtomicBool::new(false));
    let (held, here) = (hold.clone(), host.clone());
    std::thread::Builder::new()
        .spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut c) = stream else { continue };
                let mut head = Vec::new();
                let mut buf = [0u8; 4096];
                while !head.windows(4).any(|w| w == b"\r\n\r\n") {
                    match c.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => head.extend_from_slice(&buf[..n]),
                    }
                }
                let path = String::from_utf8_lossy(&head).split_whitespace().nth(1).unwrap_or_default().to_string();
                asked_tx.send(path.clone()).unwrap_or_default();
                let body = if path.starts_with("/v1/search") {
                    if held.load(Ordering::SeqCst) {
                        // test-wait: the first page held until the test has cancelled
                        go.recv_timeout(std::time::Duration::from_secs(60)).unwrap_or_default();
                    }
                    format!(
                        r#"{{"type": "FeatureCollection", "features": [{{"type": "Feature", "id": "a", "collection": "s2", "bbox": [10, 45, 11, 46],
                           "geometry": null, "properties": {{"datetime": "2024-01-05T00:00:00Z"}},
                           "assets": {{"B04": {{"href": "{here}/files/a.tif"}}}}}}],
                           "links": [{{"rel": "next", "href": "{here}/v1/next"}}]}}"#
                    )
                } else {
                    r#"{"type": "FeatureCollection", "features": []}"#.to_string()
                };
                let _ = write!(c, "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
            }
        })
        .unwrap();
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2024-01-01", "end": "2024-01-31"});
    let build = |s: &mut Session, stop: Arc<crate::cmd::stac::Stop>| {
        let (tx, rx) = std::sync::mpsc::channel();
        crate::cmd::stac::stac_cube_with_callbacks(s, &p, stop, Box::new(move |r| tx.send(r.err()).unwrap_or_default()));
        rx
    };
    let mut s = Session::new(Project::default());
    // Not cancelled: the next page is asked for after the first.
    // test-wait: the pages answered on the download's threads
    build(&mut s, Arc::default()).recv_timeout(std::time::Duration::from_secs(60)).expect("the build ended");
    let paths: Vec<String> = asked.try_iter().collect();
    assert!(paths.iter().any(|p| p.starts_with("/v1/search")) && paths.iter().any(|p| p == "/v1/next"), "{paths:?}");
    // Cancelled while the first page is held: that page let go, and no other asked for.
    hold.store(true, Ordering::SeqCst);
    let stop = Arc::new(crate::cmd::stac::Stop::default());
    let ended = build(&mut s, stop.clone());
    // test-wait: the search's request reaching the server
    let first = asked.recv_timeout(std::time::Duration::from_secs(30)).expect("the search asked for its first page");
    assert!(first.starts_with("/v1/search"), "{first}");
    stop.cancel();
    go_tx.send(()).unwrap();
    // test-wait: the held page answered on the download's thread
    let e = ended.recv_timeout(std::time::Duration::from_secs(60)).expect("the build ended");
    assert_eq!(e.as_deref(), Some("cancelled"));
    let after: Vec<String> = asked.try_iter().collect();
    assert!(after.is_empty(), "nothing asked for after the Cancel: {after:?}");
}

/// A run's outputs as the browser will have them (#3883): its cube built with callbacks
/// (`start`), then its slices read and folded one after another with callbacks; with the
/// progress counted and the run's total.
fn run_with_callbacks<R: Send + 'static>(
    s: &mut Session,
    p: &Value,
    start: fn(&mut Session, &Value, std::sync::Arc<crate::cmd::cube::Stop>, crate::cmd::cube::Then<(R, Vec<(String, bool)>)>),
    run: fn(
        std::sync::Arc<R>,
        std::sync::Arc<crate::cmd::cube::Stop>,
        std::sync::Arc<std::sync::atomic::AtomicUsize>,
        crate::cmd::cube::Then<Vec<rustgis_data::raster::Raster>>,
    ),
) -> Result<(Vec<rustgis_data::raster::Raster>, usize), String> {
    use std::sync::Arc;
    let (made, _) = with_callbacks(|done| start(s, p, Arc::default(), done))?;
    let made = Arc::new(made);
    let progress = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let out = with_callbacks(|done| run(made, Arc::default(), progress.clone(), done))?;
    Ok((out, progress.load(std::sync::atomic::Ordering::SeqCst)))
}

/// Whether two runs' outputs are the same, bit for bit (NaN for no value).
pub(super) fn same_outputs(a: &[rustgis_data::raster::Raster], b: &[rustgis_data::raster::Raster], what: &str) {
    assert_eq!(a.len(), b.len(), "{what}: outputs");
    for (x, y) in a.iter().zip(b) {
        assert_eq!((&x.name, x.width, x.height, x.bands.len()), (&y.name, y.width, y.height, y.bands.len()), "{what}");
        assert_eq!(x.transform, y.transform, "{what}: {}", x.name);
        for (u, v) in x.bands.iter().zip(&y.bands) {
            assert_eq!(u.name, v.name, "{what}: {}", x.name);
            for (c, (p, q)) in u.data.iter().zip(&v.data).enumerate() {
                assert!(p.to_bits() == q.to_bits() || (p.is_nan() && q.is_nan()), "{what}: {} cell {c}: {p} vs {q}", x.name);
            }
        }
    }
}

/// `cube.reduce` over a STAC collection run with callbacks, as the browser will run it (#3883), is
/// the summary waited for, bit for bit: the mean, the median, first by clear share (its dates'
/// masks read with callbacks first), by date and latest first, firstDate, by month, unmasked, and
/// read in pieces; its progress reaches the run's total.
#[test]
fn a_summary_run_with_callbacks_is_the_one_waited_for() {
    use crate::cmd::cube::{ReduceRun, reduce_start, reduce_start_with_callbacks};
    use crate::cmd::stac::PIECE_VALUES;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    let (api, files) = collection();
    let mut s = Session::new(Project::default());
    let base = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "mask": {"asset": "SCL", "keep": [4, 5, 6]}});
    let with = |extra: Value| {
        let mut p = base.clone();
        for (k, v) in extra.as_object().unwrap() {
            if v.is_null() {
                p.as_object_mut().unwrap().remove(k);
            } else {
                p[k] = v.clone();
            }
        }
        p
    };
    // Each run is to succeed both ways; `check_refused` takes one that is to fail.
    let check = |s: &mut Session, p: &Value, what: &str| {
        let waited = reduce_start(s, p).and_then(|run| run.run(&AtomicBool::new(false), &AtomicUsize::new(0)));
        let total = reduce_start(s, p).map(|run| run.total());
        let asked = dispatched(&files).len();
        let called = run_with_callbacks(s, p, reduce_start_with_callbacks, ReduceRun::run_with_callbacks);
        assert!(dispatched(&files).len() > asked, "{what}: read with callbacks");
        let waited = waited.unwrap_or_else(|e| panic!("{what}, waited for: {e}"));
        let (called, progress) = called.unwrap_or_else(|e| panic!("{what}, with callbacks: {e}"));
        same_outputs(&waited, &called, what);
        assert_eq!(Ok(progress), total, "{what}: the progress counted");
    };
    let check_refused = |s: &mut Session, p: &Value, said: &str| {
        let waited = reduce_start(s, p).and_then(|run| run.run(&AtomicBool::new(false), &AtomicUsize::new(0))).err();
        let called = run_with_callbacks(s, p, reduce_start_with_callbacks, ReduceRun::run_with_callbacks).err();
        assert!(waited.as_deref().is_some_and(|e| e.contains(said)), "{waited:?}");
        assert_eq!(called, waited);
    };
    for (extra, what) in [
        (json!({"stat": "mean"}), "mean"),
        (json!({"stat": "median"}), "median"),
        (json!({"stat": "first"}), "first, clearest"),
        (json!({"stat": "first", "order": "date"}), "first, by date"),
        (json!({"stat": "first", "order": "-date"}), "first, latest"),
        (json!({"stat": "firstDate"}), "firstDate"),
        (json!({"stat": "mean", "by": "month"}), "mean by month"),
        (json!({"stat": "median", "mask": null}), "unmasked median"),
        (json!({"stat": "first", "mask": null}), "unmasked first"),
        (json!({"stat": "count"}), "count"),
    ] {
        check(&mut s, &with(extra), what);
    }
    // Read in two pieces of four rows.
    PIECE_VALUES.with(|v| v.set(Some(8 * 4 * 3)));
    check(&mut s, &with(json!({"stat": "first"})), "first in pieces");
    check(&mut s, &with(json!({"stat": "median"})), "median in pieces");
    PIECE_VALUES.with(|v| v.set(None));
    // What can't be run fails the same way: first by clear share without a mask.
    check_refused(
        &mut s,
        &with(json!({"stat": "first", "order": "clear", "mask": null})),
        "order clear ranks the dates by the share of the area their mask lets through: give \"mask\"",
    );
}

/// `cube.trend` over a STAC collection run with callbacks is the trend waited for, bit for bit,
/// whole and in pieces (#3883).
#[test]
fn a_trend_run_with_callbacks_is_the_one_waited_for() {
    use crate::cmd::cube::{TrendRun, trend_start, trend_start_with_callbacks};
    use crate::cmd::stac::PIECE_VALUES;
    use std::sync::atomic::{AtomicBool, AtomicUsize};
    let (api, _) = collection();
    let mut s = Session::new(Project::default());
    // Unmasked, the four items are four dates.
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "test": "original"});
    for pieces in [None, Some(8 * 4 * 4)] {
        PIECE_VALUES.with(|v| v.set(pieces));
        let run = trend_start(&mut s, &p).unwrap();
        let waited = run.run(&AtomicBool::new(false), &AtomicUsize::new(0)).unwrap();
        let (called, progress) = run_with_callbacks(&mut s, &p, trend_start_with_callbacks, TrendRun::run_with_callbacks).unwrap();
        same_outputs(&waited, &called, &format!("trend, pieces {pieces:?}"));
        assert_eq!(progress, run.total(), "the progress counted");
        assert!(called[0].bands[0].data.iter().any(|v| v.is_finite()), "a slope worked out");
    }
    PIECE_VALUES.with(|v| v.set(None));
}

/// A summary run with callbacks and cancelled asks for no more slices and ends as cancelled
/// (#3883): before it starts, nothing is asked for at all.
#[test]
fn a_summary_run_with_callbacks_cancelled_asks_for_nothing_more() {
    use crate::cmd::cube::{Stop, reduce_start_with_callbacks};
    use std::sync::Arc;
    let (api, files) = collection();
    let mut s = Session::new(Project::default());
    let p = json!({"url": api, "collection": "s2", "asset": "B04", "bbox": [10, 45, 11, 46], "start": "2023-12-01",
        "end": "2024-02-29", "mask": {"asset": "SCL", "keep": [4, 5, 6]}, "stat": "first"});
    let (run, _) = with_callbacks(|done| reduce_start_with_callbacks(&mut s, &p, Arc::default(), done)).unwrap();
    let run = Arc::new(run);
    let stop = Arc::new(Stop::default());
    stop.cancel();
    let before = dispatched(&files).len();
    let e = with_callbacks(|done| run.clone().run_with_callbacks(stop, Arc::default(), done)).err();
    assert_eq!(e.as_deref(), Some("cancelled"));
    assert_eq!(dispatched(&files).len(), before, "nothing asked for");
}
