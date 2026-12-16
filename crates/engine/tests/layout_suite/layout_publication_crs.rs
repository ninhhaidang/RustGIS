//! `layout.publication`'s `extent` in the map's coordinate system (`crs`, #3322): the rectangle
//! itself is framed, not the longitude/latitude box around it.

use super::*;
use rustgis_geom::Coord;
use rustgis_map::layout::{ElementKind, Layout};

const NO_SYSTEM: &str = "the map has no flat system of its own here";
const BAD_EXTENT: &str = "extent is [west, south, east, north] in the map's coordinates with crs";
const UTM33: [f64; 4] = [500_000.0, 5_000_000.0, 600_000.0, 5_100_000.0];

fn on(projection: &str) -> Session {
    let mut s = world();
    s.run("map.projection", &json!({"type": projection})).unwrap();
    s
}

/// The result and the layout of a publication of `extent`, `extra`'s parameters over these.
fn publish(s: &mut Session, extent: [f64; 4], extra: Value) -> Result<(Value, Layout), String> {
    let mut p = json!({"profile": "a4-portrait", "extent": extent});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let r = s.run("layout.publication", &p)?;
    Ok((r, s.project.layouts.last().unwrap().clone()))
}

fn in_map(s: &mut Session, extent: [f64; 4], crs: &str) -> Result<(Value, Layout), String> {
    publish(s, extent, json!({"crs": crs}))
}

fn frame(l: &Layout) -> (Coord, f64) {
    l.elements
        .iter()
        .find_map(|e| match &e.kind {
            ElementKind::MapFrame { center, scale, .. } if e.name == "Map Frame" => Some((*center, *scale)),
            _ => None,
        })
        .expect("the map frame")
}

fn has_arrow(l: &Layout) -> bool {
    l.elements.iter().any(|e| matches!(e.kind, ElementKind::NorthArrow { .. }))
}

/// The longitude/latitude box around the corners and edges of a rectangle in the map's system.
fn box_around(s: &Session, [w, so, e, n]: [f64; 4]) -> [f64; 4] {
    let mut ll = rustgis_geom::Extent::EMPTY;
    for i in 0..=8 {
        let t = f64::from(i) / 8.0;
        let (x, y) = (w + (e - w) * t, so + (n - so) * t);
        for c in [Coord::new(x, so), Coord::new(x, n), Coord::new(w, y), Coord::new(e, y)] {
            ll.expand(s.map().to_lonlat(c).unwrap());
        }
    }
    [ll.min_x, ll.min_y, ll.max_x, ll.max_y]
}

fn centred_on(s: &Session, l: &Layout, [w, so, e, n]: [f64; 4]) {
    let want = s.map().to_lonlat(Coord::new((w + e) / 2.0, (so + n) / 2.0)).unwrap();
    let got = frame(l).0;
    assert!((got.x - want.x).abs() < 1e-7 && (got.y - want.y).abs() < 1e-7, "{got:?} is not {want:?}");
}

#[test]
fn a_rectangle_in_the_maps_system_is_framed_itself() {
    let mut s = on("EPSG:32633");
    let (_, l) = in_map(&mut s, UTM33, "EPSG:32633").unwrap();
    centred_on(&s, &l, UTM33);
}

/// Far from the central meridian the longitude/latitude box around a rectangle projects larger.
#[test]
fn the_box_in_degrees_around_a_rectangle_frames_more() {
    let rect = [900_000.0, 7_000_000.0, 1_500_000.0, 7_600_000.0];
    let mut s = on("EPSG:32633");
    let around = box_around(&s, rect);
    let (_, exact) = in_map(&mut s, rect, "EPSG:32633").unwrap();
    let (_, boxed) = publish(&mut s, around, json!({})).unwrap();
    assert!(frame(&boxed).1 > frame(&exact).1, "{} is not larger than {}", frame(&boxed).1, frame(&exact).1);
}

/// On Web Mercator the box in degrees is the rectangle, so the two ways give the same sheet.
#[test]
fn on_web_mercator_metres_and_degrees_lay_out_the_same_sheet() {
    let degrees = [-46.8, -30.0, -38.5, -2.2];
    let a = rustgis_geom::lonlat_to_merc(Coord::new(degrees[0], degrees[1]));
    let b = rustgis_geom::lonlat_to_merc(Coord::new(degrees[2], degrees[3]));
    let metres = [a.x, a.y, b.x, b.y];
    for extra in [json!({}), json!({"profile": "a4"}), json!({"profile": "figure-1col"}), json!({"style": "panel"})] {
        let mut s = world();
        let (_, l) = publish(&mut s, degrees, extra.clone()).unwrap();
        let mut with = extra.clone();
        with["crs"] = json!("EPSG:3857");
        let (_, m) = publish(&mut s, metres, with).unwrap();
        let boxes = |l: &Layout| l.elements.iter().map(|e| (e.name.clone(), e.x, e.y, e.w, e.h)).collect::<Vec<_>>();
        assert_eq!(boxes(&l), boxes(&m), "{extra}");
        let ((c, sc), (d, sd)) = (frame(&l), frame(&m));
        assert!((c.x - d.x).abs() < 1e-7 && (c.y - d.y).abs() < 1e-7 && sc == sd, "{extra}: {c:?} {sc} {d:?} {sd}");
    }
}

#[test]
fn an_extent_in_another_system_is_refused() {
    let mismatch = "extent is in EPSG:32634, but the map is in EPSG:32633: give it in the map's system, or in degrees without crs";
    let mut s = on("EPSG:32633");
    assert_eq!(in_map(&mut s, UTM33, "EPSG:32634").unwrap_err(), mismatch);
    for projection in ["globe", "robinson"] {
        let mut s = on(projection);
        let err = in_map(&mut s, UTM33, "EPSG:32633").unwrap_err();
        assert!(err.starts_with(NO_SYSTEM), "{projection}: {err}");
        assert!(s.project.layouts.is_empty(), "{projection}");
    }
}

#[test]
fn a_crs_that_is_no_system_or_has_no_extent_is_refused() {
    let mut s = on("EPSG:32633");
    let parsed = |text: &str| rustgis_data::error::ErrorCode::InvalidCrs.message(rustgis_data::raster::Crs::parse(text).unwrap_err());
    for (crs, said) in [
        (json!(""), parsed("")),
        (json!("not a system"), parsed("not a system")),
        (json!(true), "[error.invalid-parameter] crs is an EPSG code such as 32613 or \"EPSG:32613\"".to_string()),
        (json!(999_999), "unknown coordinate system EPSG:999999".to_string()),
    ] {
        assert_eq!(publish(&mut s, UTM33, json!({"crs": crs})).unwrap_err(), said, "{crs}");
    }
    assert_eq!(s.run("layout.publication", &json!({"crs": "EPSG:32633"})).unwrap_err(), "crs goes with extent");
    for extent in [
        json!([600_000, 0, 500_000, 1]),
        json!([0, 1, 1, 1]),
        json!([0, 0, 1]),
        json!([0, 0, 1, "1"]),
        json!("view"),
        json!([-1e308, 0, 1e308, 1]),
    ] {
        let err = s.run("layout.publication", &json!({"crs": "EPSG:32633", "extent": extent})).unwrap_err();
        assert_eq!(err, BAD_EXTENT, "{extent}");
    }
    assert!(s.project.layouts.is_empty());
}

#[test]
fn a_rectangle_off_the_earth_is_refused() {
    let mut s = on("EPSG:3035");
    let nowhere = in_map(&mut s, [1e9, 1e9, 2e9, 2e9], "EPSG:3035").unwrap_err();
    assert_eq!(nowhere, "the extent names no place on the map");
    let off_centre = in_map(&mut s, [3_300_000.0, 2_200_000.0, 1e9, 4_200_000.0], "EPSG:3035").unwrap_err();
    assert_eq!(off_centre, "the extent's centre has no place on the map");
    assert!(s.project.layouts.is_empty());
}

/// Its edges are all off the Earth: the places inside still say what it covers.
#[test]
fn a_rectangle_around_the_whole_projection_is_framed() {
    let all = [-15_679_000.0, -16_790_000.0, 24_321_000.0, 23_210_000.0];
    let mut s = on("EPSG:3035");
    let (_, l) = in_map(&mut s, all, "EPSG:3035").unwrap();
    centred_on(&s, &l, all);
}

#[test]
fn the_graticule_and_the_north_arrow_follow_the_rectangles_size() {
    let mut s = on("EPSG:32633");
    let around = box_around(&s, UTM33);
    let (exact, l) = in_map(&mut s, UTM33, "EPSG:32633").unwrap();
    let (boxed, _) = publish(&mut s, around, json!({})).unwrap();
    assert_eq!(exact["grid"], boxed["grid"]);
    assert!(has_arrow(&l));
    // 100 km is about 1.3°, ten times that about 13°: the step is each one's own.
    let (wide, _) = in_map(&mut s, [0.0, 4_500_000.0, 1_000_000.0, 5_500_000.0], "EPSG:32633").unwrap();
    assert_eq!((exact["grid"].as_f64(), wide["grid"].as_f64()), (Some(0.5), Some(5.0)));
}

/// A rectangle over ±180° is as wide as it looks, not the whole world round.
#[test]
fn a_rectangle_over_the_antimeridian_keeps_its_size() {
    let rect = [100_000.0, 0.0, 300_000.0, 200_000.0];
    let mut s = on("EPSG:32601");
    let west = s.map().to_lonlat(Coord::new(rect[0], rect[1])).unwrap().x;
    let east = s.map().to_lonlat(Coord::new(rect[2], rect[1])).unwrap().x;
    assert!(west > 0.0 && east < 0.0, "it crosses: {west} {east}");
    let (r, l) = in_map(&mut s, rect, "EPSG:32601").unwrap();
    assert!(r["grid"].as_f64().unwrap() <= 0.5, "{}", r["grid"]);
    assert!(has_arrow(&l));
    centred_on(&s, &l, rect);
}

/// Web Mercator draws its poles at 85°, so a rectangle there is around none.
#[test]
fn a_web_mercator_rectangle_is_around_no_pole() {
    let mut s = world();
    let (r, _) = in_map(&mut s, [-5_000_000.0, 19_000_000.0, 5_000_000.0, 20_100_000.0], "EPSG:3857").unwrap();
    assert_eq!(r["grid"].as_f64(), Some(30.0));
}

/// A frame centred past 85° on Web Mercator would be drawn at 85°, away from the rectangle.
#[test]
fn a_rectangle_a_frame_cant_be_centred_on_is_refused() {
    let mut s = world();
    let err = in_map(&mut s, [-5_000.0, 21_000_000.0, 5_000.0, 21_010_000.0], "EPSG:3857").unwrap_err();
    assert_eq!(err, "the extent's centre has no place on the map");
    assert!(s.project.layouts.is_empty());
}

/// Past two Earth circumferences the frame's scale would be cut and the rectangle missed.
#[test]
fn a_rectangle_too_large_to_frame_is_refused() {
    let utm = [-1e9, -1e9, 1.0005e9, 1.01e9];
    let cases = [
        ("mercator", "EPSG:3857", [-1e10, -1e6, 1e10, 1e6]),
        ("mercator", "EPSG:3857", [-5e307, 0.0, 5e307, 1.0]),
        ("mercator", "EPSG:3857", [-8.9e307, -1.0, 8.9e307, 1.0]),
        ("EPSG:32633", "EPSG:32633", utm),
    ];
    for (projection, crs, rect) in cases {
        let mut s = on(projection);
        let err = in_map(&mut s, rect, crs).unwrap_err();
        assert_eq!(err, "the extent is too large to frame: more than twice the Earth's circumference across", "{rect:?}");
        assert!(s.project.layouts.is_empty(), "{rect:?}");
    }
}

/// Too small for a height in degrees, still a rectangle: framed at the smallest the page shows.
#[test]
fn a_tiny_rectangle_is_framed() {
    let mut s = world();
    in_map(&mut s, [0.0, 0.0, 1e-12, 1e-12], "EPSG:3857").unwrap();
}

/// Around a pole the width in longitude says nothing: the size is twice the way to the pole.
#[test]
fn a_rectangle_around_the_pole_takes_its_size_from_the_latitude() {
    let mut s = on("EPSG:3031");
    let (small, l) = in_map(&mut s, [-400_000.0, -400_000.0, 400_000.0, 400_000.0], "EPSG:3031").unwrap();
    assert!(small["grid"].as_f64().unwrap() <= 5.0, "{}", small["grid"]);
    assert!(has_arrow(&l));
    let (large, l) = in_map(&mut s, [-1_100_000.0, -1_100_000.0, 1_100_000.0, 1_100_000.0], "EPSG:3031").unwrap();
    assert_eq!(large["grid"].as_f64().unwrap(), 10.0);
    assert!(!has_arrow(&l), "north turns all the way round the frame");
}

#[test]
fn the_sheet_turns_to_the_rectangles_shape() {
    for (rect, tall) in
        [([400_000.0, 5_000_000.0, 500_000.0, 5_300_000.0], true), ([400_000.0, 5_000_000.0, 700_000.0, 5_100_000.0], false)]
    {
        let mut s = on("EPSG:32633");
        let (_, l) = publish(&mut s, rect, json!({"profile": "a4", "crs": "EPSG:32633"})).unwrap();
        assert_eq!(l.height > l.width, tall, "{rect:?}: {}×{}", l.width, l.height);
        let (_, figure) = publish(&mut s, rect, json!({"profile": "figure-1col", "crs": "EPSG:32633"})).unwrap();
        assert_eq!(figure.height > figure.width, tall, "{rect:?}: {}×{}", figure.width, figure.height);
    }
}

#[test]
fn a_saved_publication_with_a_crs_requires_its_capability() {
    let requires = |crs: Value| {
        let mut s = world();
        let step = json!({"tool": "layout.publication", "params": {"extent": [0, 0, 1, 1], "crs": crs}});
        s.project.models.push(serde_json::from_value(json!({"name": "Sheet", "steps": [step]})).unwrap());
        serde_json::to_value(&s.project).unwrap()["requires"].to_string().contains("layout-publication-crs")
    };
    assert!(requires(json!("EPSG:32633")));
    assert!(requires(json!(32633)));
    assert!(!requires(Value::Null));
}

#[test]
fn the_publication_crs_fixture_opens_and_keeps_its_requirement() {
    let fixture = rustgis_engine::Project::from_json(include_str!("../../../../schema/fixtures/layout_publication_crs.rgis")).unwrap();
    assert_eq!(serde_json::to_value(&fixture).unwrap()["requires"], json!(["layout-publication-crs"]));
}
