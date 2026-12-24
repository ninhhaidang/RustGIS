use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};
use serde_json::json;

use super::*;
use crate::arcgis_auth::Grant;
use crate::ee_auth::SignIn;

fn asset(id: &str) -> Image {
    Image::Asset(id.to_string())
}

fn sign_in(token: &str) {
    let now = web_time::SystemTime::now().duration_since(web_time::UNIX_EPOCH).unwrap().as_secs() as i64;
    let grant = Grant { access_token: token.into(), refresh_token: Some("1//r".into()), expires_at: now + 3600, username: String::new() };
    crate::ee_auth::sign_in("my-ee-project", "42-x.apps.googleusercontent.com", None, grant);
}

/// A GeoTIFF of `columns` × `rows` cells from (`x`, `y`) in degrees, the cell at column `c` and
/// row `r` of the box holding `c * 10 + r`, `first` being the first cell's column and row.
fn tif(x: f64, y: f64, cell: f64, (columns, rows): (u32, u32), first: (u32, u32)) -> Vec<u8> {
    let data = (0..rows).flat_map(|r| (0..columns).map(move |c| ((first.0 + c) * 10 + first.1 + r) as f32)).collect();
    let transform = GeoTransform { origin_x: x, origin_y: y, pixel_width: cell, pixel_height: -cell };
    let wgs84 = Crs::from_epsg(4326).unwrap();
    geotiff::write_all(&Raster::new("t", columns, rows, vec![data], transform, wgs84, None, ColorHint::Gray, "Float32").unwrap()).unwrap()
}

/// What Earth Engine answers for a request's body: the cells it asks for, where it asks.
fn answer_for(body: &str, grid: &BoxGrid) -> Vec<u8> {
    let v: serde_json::Value = serde_json::from_str(body).unwrap();
    let (g, t) = (&v["grid"], &v["grid"]["affineTransform"]);
    let (x, y) = (t["translateX"].as_f64().unwrap(), t["translateY"].as_f64().unwrap());
    let size = (g["dimensions"]["width"].as_u64().unwrap() as u32, g["dimensions"]["height"].as_u64().unwrap() as u32);
    let first = (((x - grid.west) / grid.cell).round() as u32, ((grid.north - y) / grid.cell).round() as u32);
    tif(x, y, grid.cell, size, first)
}

/// The request names the bands, the grid's size, transform and system, and the GeoTIFF format;
/// the asset by its REST name.
#[test]
fn the_pixels_request_names_the_grid_and_the_asset() {
    let grid = plan([10.0, 20.0, 10.3, 20.2], 0.1, vec!["elevation".into()]).unwrap();
    assert_eq!((grid.columns, grid.rows, grid.tiles.len()), (3, 2, 1));
    let expected = json!({"fileFormat": "GEO_TIFF", "bandIds": ["elevation"], "grid": {"dimensions": {"width": 3, "height": 2},
        "affineTransform": {"scaleX": 0.1, "shearX": 0.0, "translateX": 10.0, "shearY": 0.0, "scaleY": -0.1, "translateY": 20.2},
        "crsCode": "EPSG:4326"}});
    assert_eq!(serde_json::from_str::<serde_json::Value>(&pixels_request(&asset("A/b"), &grid, &grid.tiles[0])).unwrap(), expected);
    assert_eq!(asset_name("USGS/SRTMGL1_003"), "projects/earthengine-public/assets/USGS/SRTMGL1_003");
    let own = "projects/mapbiomas-public/assets/colombia/collection1/integration";
    assert_eq!(asset_name(own), own);
    assert_eq!(asset_name("users/me/dem"), "projects/earthengine-legacy/assets/users/me/dem");
    assert_eq!(asset_name("projects/p/dem"), "projects/earthengine-legacy/assets/projects/p/dem");
}

/// A cell size that isn't a size, or larger than the box, and a box past the value cap are refused
/// with what to change.
#[test]
fn a_box_past_the_cap_or_a_bad_cell_is_refused() {
    let one = || vec!["b".to_string()];
    for bad in [0.0, -1.0, f64::NAN, f64::INFINITY] {
        assert_eq!(plan([0.0, 0.0, 1.0, 1.0], bad, one()).unwrap_err(), "cellSize is a size in degrees above 0", "{bad}");
    }
    assert_eq!(
        plan([0.0, 0.0, 1.0, 0.5], 1e20, one()).unwrap_err(),
        "cellSize (100000000000000000000°) is larger than the box (1° × 0.5°): give a smaller one"
    );
    // A cell the size of a side whose subtraction leaves a last digit off (10.1 − 10 is
    // 0.09999999999999964) fits; one genuinely larger doesn't.
    let fits = plan([10.0, 0.0, 10.1, 1.0], 0.1, one()).unwrap();
    assert_eq!((fits.columns, fits.rows), (1, 10));
    assert_eq!(
        plan([0.0, 0.0, 0.1, 1.0], 0.1000001, one()).unwrap_err(),
        "cellSize (0.1000001°) is larger than the box (0.1° × 1°): give a smaller one"
    );
    for tiny in [1e-300, 1e-12] {
        assert_eq!(
            plan([0.0, 0.0, 1.0, 1.0], tiny, one()).unwrap_err(),
            "cellSize is too small to count the box's cells: take a larger cellSize",
            "{tiny}"
        );
    }
    assert_eq!(
        plan([0.0, 0.0, 10.0, 10.0], 0.0001, one()).unwrap_err(),
        "the box is 100000 × 100000 cells of 1 band(s), 10000000000 values: more than the 64000000 one read takes; take a smaller box or a larger cellSize"
    );
}

/// The grid covers the box: what subtracting its coordinates leaves adds no cell, and a genuine
/// remainder, however small, takes one more.
#[test]
fn the_grid_covers_the_box_in_whole_cells() {
    let one = || vec!["b".to_string()];
    let digits = plan([10.0, 20.0, 10.3, 20.2], 0.1, one()).unwrap();
    assert_eq!((digits.columns, digits.rows), (3, 2));
    let wider = plan([0.0, 0.0, 1.0000000005, 1.0], 1.0, one()).unwrap();
    assert_eq!((wider.columns, wider.rows), (2, 1));
    assert!(wider.west + f64::from(wider.columns) * wider.cell >= 1.0000000005);
}

/// Each request stays within Earth Engine's 32,768 pixels a side and 48 MiB, and the requests
/// cover the box once.
#[test]
fn requests_stay_within_earth_engine_s_limits_and_cover_the_box() {
    let grid = plan([0.0, 0.0, 40.0, 1.0], 0.001, vec!["b".into()]).unwrap();
    assert_eq!((grid.columns, grid.rows, grid.tiles.len()), (40_000, 1_000, 12));
    assert!(grid.tiles.iter().all(|t| u64::from(t.columns) <= MAX_SIDE && u64::from(t.columns) * u64::from(t.rows) * 8 <= MAX_BYTES));
    let cells: u64 = grid.tiles.iter().map(|t| u64::from(t.columns) * u64::from(t.rows)).sum();
    assert_eq!(cells, 40_000 * 1_000);
}

/// A box of eight requests is put together cell for cell, across the joins of its requests.
#[test]
fn a_box_split_into_requests_is_put_together() {
    let _turn = crate::ee_auth::turn();
    sign_in("t");
    let grid = plan_within([0.0, 0.0, 0.5, 0.4], 0.1, vec!["b".into()], 1000, 24).unwrap();
    assert_eq!(grid.tiles.len(), 8);
    let mut sent = Vec::new();
    let read = read_box_using(
        &SignIn::now().unwrap(),
        &asset("A/b"),
        &grid,
        &mut |url, project, auth, body| {
            sent.push((url.to_string(), format!("{project} {auth}")));
            Ok((200, answer_for(body, &grid)))
        },
        &mut |_, _| panic!("no renewal"),
    );
    let _ = crate::ee_auth::sign_out();
    let (r, requests) = read.unwrap();
    assert_eq!((sent.len(), requests), (8, 8));
    assert!(
        sent.iter().all(|(url, auth)| url == &pixels_url(&asset("A/b"), "my-ee-project") && auth == "my-ee-project Bearer t"),
        "{sent:?}"
    );
    assert_eq!((r.width, r.height, r.bands.len(), r.bands[0].name.as_str()), (5, 4, 1, "b"));
    assert_eq!((r.transform.origin_x, r.transform.origin_y, r.transform.pixel_width, r.transform.pixel_height), (0.0, 0.4, 0.1, -0.1));
    let at = |c: usize, row: usize| r.bands[0].data[row * 5 + c];
    // Either side of the join between columns 2 and 3, and between rows 0 and 1.
    assert_eq!((at(2, 0), at(3, 0), at(0, 0), at(0, 1), at(4, 3)), (20.0, 30.0, 0.0, 1.0, 43.0));
    for row in 0..4 {
        for c in 0..5 {
            assert_eq!(at(c, row), (c * 10 + row) as f32, "{c}, {row}");
        }
    }
}

/// A GeoTIFF of one cell of 64-bit value `value` at (`x`, `y`), in EPSG:4326 cells of `cell`.
fn float64_tif(x: f64, y: f64, cell: f64, value: f64) -> Vec<u8> {
    use tiff::encoder::{TiffEncoder, colortype::Gray64Float};
    use tiff::tags::Tag;
    let mut out = std::io::Cursor::new(Vec::new());
    let mut tif = TiffEncoder::new(&mut out).unwrap();
    let mut image = tif.new_image::<Gray64Float>(1, 1).unwrap();
    image.encoder().write_tag(Tag::Unknown(33550), &[cell, cell, 0.0][..]).unwrap();
    image.encoder().write_tag(Tag::Unknown(33922), &[0.0, 0.0, 0.0, x, y, 0.0][..]).unwrap();
    // Geographic, cells as areas, EPSG:4326.
    let keys: [u16; 16] = [1, 1, 0, 3, 1024, 0, 1, 2, 1025, 0, 1, 1, 2048, 0, 1, 4326];
    image.encoder().write_tag(Tag::Unknown(34735), &keys[..]).unwrap();
    image.write_data(&[value]).unwrap();
    out.into_inner()
}

/// The values a box's answers had rounded to `f32` are counted on the whole, all its parts
/// together, as they are on a box of one request.
#[test]
fn values_rounded_in_each_part_are_counted_on_the_whole() {
    let _turn = crate::ee_auth::turn();
    sign_in("t");
    let grid = plan_within([0.0, 0.0, 0.2, 0.1], 0.1, vec!["b".into()], 1000, 8).unwrap();
    assert_eq!(grid.tiles.len(), 2);
    let mut answers = vec![float64_tif(0.1, 0.1, 0.1, 0.1), float64_tif(0.0, 0.1, 0.1, 0.1)];
    let read =
        read_box_using(&SignIn::now().unwrap(), &asset("A/b"), &grid, &mut |_, _, _, _| Ok((200, answers.pop().unwrap())), &mut |_, _| {
            panic!("no renewal")
        });
    let _ = crate::ee_auth::sign_out();
    let (r, _) = read.unwrap();
    assert_eq!(r.rounded, [2]);
    assert_eq!(r.bands[0].data, [0.1f32, 0.1]);
}

/// An answer of another size or place than asked, or no GeoTIFF, is refused: nothing is put
/// together from it.
#[test]
fn an_answer_not_as_asked_is_refused() {
    let _turn = crate::ee_auth::turn();
    sign_in("t");
    let grid = plan([10.0, 20.0, 10.3, 20.2], 0.1, vec!["b".into()]).unwrap();
    let refused = |answer: Vec<u8>| {
        read_box_using(&SignIn::now().unwrap(), &asset("A/b"), &grid, &mut |_, _, _, _| Ok((200, answer.clone())), &mut |_, _| {
            panic!("no renewal")
        })
        .unwrap_err()
    };
    let moved = refused(tif(10.1, 20.2, 0.1, (3, 2), (0, 0)));
    let smaller = refused(tif(10.0, 20.2, 0.1, (2, 2), (0, 0)));
    let junk = refused(b"not a tiff".to_vec());
    let _ = crate::ee_auth::sign_out();
    assert_eq!(
        moved,
        "Earth Engine answered 3 × 2 cells of 1 band(s) from (10.1, 20.2) in EPSG:4326, for 3 × 2 cells of 1 band(s) from (10, 20.2) in EPSG:4326: the box isn't added"
    );
    assert_eq!(
        smaller,
        "Earth Engine answered 2 × 2 cells of 1 band(s) from (10, 20.2) in EPSG:4326, for 3 × 2 cells of 1 band(s) from (10, 20.2) in EPSG:4326: the box isn't added"
    );
    assert!(
        junk.starts_with("Earth Engine's answer isn't a GeoTIFF that can be read (") && junk.ends_with("): the box isn't added"),
        "{junk}"
    );
}

/// Refused with HTTP 401, the token is renewed once and the request sent again; another refusal
/// says Earth Engine's message without the token.
#[test]
fn a_refusal_renews_once_and_google_s_message_is_said_without_the_token() {
    let _turn = crate::ee_auth::turn();
    let grid = plan([10.0, 20.0, 10.3, 20.2], 0.1, vec!["b".into()]).unwrap();
    sign_in("old");
    let mut auths = Vec::new();
    let read = read_box_using(
        &SignIn::now().unwrap(),
        &asset("A/b"),
        &grid,
        &mut |_, _, auth, body| {
            auths.push(auth.to_string());
            Ok(if auths.len() == 1 { (401, Vec::new()) } else { (200, answer_for(body, &grid)) })
        },
        &mut |_, _| Ok(br#"{"access_token":"new","expires_in":3599}"#.to_vec()),
    );
    // The request renewed is counted twice: both count against the project's quota.
    assert_eq!(read.map(|(_, requests)| requests), Ok(2));
    assert_eq!(auths, ["Bearer old", "Bearer new"]);

    sign_in("ya29.secret");
    let said = br#"{"error":{"code":400,"message":"User memory limit exceeded for ya29.secret.","status":"INVALID_ARGUMENT"}}"#;
    let refused = read_box_using(&SignIn::now().unwrap(), &asset("A/b"), &grid, &mut |_, _, _, _| Ok((400, said.to_vec())), &mut |_, _| {
        panic!("no renewal")
    });
    let busy = br#"{"error":{"code":429,"message":"Too many concurrent aggregations."}}"#;
    let throttled =
        read_box_using(&SignIn::now().unwrap(), &asset("A/b"), &grid, &mut |_, _, _, _| Ok((429, busy.to_vec())), &mut |_, _| {
            panic!("no renewal")
        });
    let _ = crate::ee_auth::sign_out();
    assert_eq!(refused.unwrap_err(), "Earth Engine answered HTTP 400: User memory limit exceeded for ….");
    // A token across the 300th character is taken out whole before the message is cut.
    let long = json!({"error": {"message": format!("{}ya29.secret tail", "x".repeat(295))}}).to_string().into_bytes();
    assert_eq!(
        crate::ee_maps::refusal_without(400, &long, &["ya29.secret"]),
        format!("Earth Engine answered HTTP 400: {}… tai", "x".repeat(295))
    );
    assert_eq!(throttled.unwrap_err(), "Earth Engine answered HTTP 429: Too many concurrent aggregations.");
}

/// Cancel between requests stops the read: no request more is sent and no raster comes back.
#[test]
fn cancel_between_requests_stops_the_read() {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};
    let _turn = crate::ee_auth::turn();
    sign_in("t");
    let grid = plan_within([0.0, 0.0, 0.5, 0.4], 0.1, vec!["b".into()], 1000, 24).unwrap();
    // Written before Cancel is watched, which the GeoTIFF writer looks at too.
    let first = answer_for(&pixels_request(&asset("A/b"), &grid, &grid.tiles[0]), &grid);
    let cancel = Arc::new(AtomicBool::new(false));
    let _probe = rustgis_data::progress::also_stop_when(cancel.clone());
    let mut posts = 0;
    let read = read_box_using(
        &SignIn::now().unwrap(),
        &asset("A/b"),
        &grid,
        &mut |_, _, _, _| {
            posts += 1;
            cancel.store(true, Ordering::Relaxed);
            Ok((200, first.clone()))
        },
        &mut |_, _| panic!("no renewal"),
    );
    let _ = crate::ee_auth::sign_out();
    assert!(read.is_err(), "{:?}", read.map(|(r, _)| r.width));
    assert_eq!(posts, 1);
}
