//! The notice for a page drawn at a lower dpi than asked (#3463).

use super::*;

/// Pixels a millimetre at `dpi`, as the page is asked for.
fn asked(dpi: f64) -> f64 {
    PT_PER_MM * (dpi / 96.0)
}

fn notice(width: f64, height: f64, dpi: f64, format: &str) -> Option<String> {
    page_scale_notice(&Layout::new("Page", width, height), dpi, format)
}

#[test]
fn a_page_inside_the_budget_gives_no_notice() {
    for (w, h) in [(210.0, 297.0), (297.0, 420.0), (5000.0, 20.0)] {
        for dpi in [72.0, 96.0, 150.0, 300.0] {
            // 5000 mm at 150 dpi is past the side limit.
            if w * asked(dpi) > MAX_SIDE {
                continue;
            }
            for format in ["PNG", "PDF", "SVG"] {
                assert_eq!(notice(w, h, dpi, format), None, "{w} x {h} at {dpi} dpi, {format}");
            }
        }
    }
    // A dpi that is not finite is drawn at the default, an extreme one clamped: not what this says.
    for dpi in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY, -5.0, 1e300] {
        assert_eq!(notice(20.0, 20.0, dpi, "PNG"), None, "{dpi}");
    }
}

/// The larger desktop budget keeps the useful large-paper resolutions from #5431 without an
/// `approximated.resolution` notice.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn large_paper_keeps_the_requested_resolution_within_the_desktop_budget() {
    for (name, width, height, dpi, pixels) in [("A1", 594.0, 841.0, 300.0, (7_015, 9_933)), ("A0", 841.0, 1189.0, 250.0, (8_277, 11_702))] {
        let layout = Layout::new(name, width, height);
        let (pixel_width, pixel_height, _) = page_geometry(&layout, dpi);
        assert_eq!((pixel_width, pixel_height), pixels, "{name} at {dpi} dpi");
        assert_eq!(page_scale_notice(&layout, dpi, "PNG"), None, "{name} at {dpi} dpi");
    }
}

#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a0_at_300_dpi_is_still_lowered_to_the_desktop_budget() {
    let layout = Layout::new("A0", 841.0, 1189.0);
    let requested_pixels = 841.0 * asked(300.0) * 1189.0 * asked(300.0);
    assert!((139_000_000.0..141_000_000.0).contains(&requested_pixels), "{requested_pixels}");

    let (width, height, _) = page_geometry(&layout, 300.0);
    assert!(f64::from(width) * f64::from(height) <= MAX_PIXELS, "{width} × {height}");
    let notice = page_scale_notice(&layout, 300.0, "PNG").unwrap();
    assert!(notice.contains("not the 300 dpi asked") && notice.contains("100 million pixels in all"), "{notice}");
}

#[test]
fn a_page_allocation_failure_is_an_error() {
    let layout = Layout::new("Page", 20.0, 20.0);
    let (width, height, _) = page_geometry(&layout, 96.0);
    crate::canvas::FAIL_SIDE.set(Some((width, height)));
    let raster = render(&layout, &mut [], 96.0, &PageInfo::default());
    let vector = render_drawing(&layout, &mut [], 96.0, &PageInfo::default());
    crate::canvas::FAIL_SIDE.set(None);
    assert_eq!(raster.err().as_deref(), Some("the page is too large to draw"));
    assert_eq!(vector.err().as_deref(), Some("the page is too large to draw"));
}

#[test]
fn a_map_frame_allocation_failure_is_a_page_error() {
    let mut map = Map::new("Map");
    let mut layout = Layout::new("Page", 40.0, 40.0);
    let frame = serde_json::from_value(serde_json::json!({"MapFrame": {
        "map": "Map", "center": {"x": 0, "y": 0}, "scale": 1_000_000
    }}))
    .unwrap();
    layout.add("Frame", (10.0, 10.0, 20.0, 20.0), frame);
    let side = (20.0 * PT_PER_MM).round() as u32;
    crate::canvas::FAIL_SIDE.set(Some((side, side)));
    let raster = render(&layout, std::slice::from_mut(&mut map), 96.0, &PageInfo::default());
    let vector = render_drawing(&layout, std::slice::from_mut(&mut map), 96.0, &PageInfo::default());
    crate::canvas::FAIL_SIDE.set(None);
    assert_eq!(raster.err().as_deref(), Some("the page is too large to draw"));
    assert_eq!(vector.err().as_deref(), Some("the page is too large to draw"));
}

#[test]
fn a_map_frame_allocation_failure_says_it_is_too_large() {
    let mut map = Map::new("Map");
    let camera = rustgis_map::Camera {
        center: rustgis_geom::lonlat_to_merc(rustgis_geom::Coord::new(0.0, 0.0)),
        res: 100.0,
        bearing: 0.0,
        pitch: 0.0,
    };
    crate::canvas::FAIL_SIDE.set(Some((64, 64)));
    let failed = frame_map(&mut map, camera, 64.0, 64.0, 1.0);
    crate::canvas::FAIL_SIDE.set(None);
    assert_eq!(failed.err().as_deref(), Some("the map frame is too large to draw"));
    assert!(frame_map(&mut map, camera, 64.0, 64.0, 1.0).is_ok());
}

#[test]
fn a_page_past_the_side_limit_says_the_dpi_it_is_drawn_at() {
    let layout = Layout::new("Strip", 5000.0, 20.0);
    let (w, h, _) = page_geometry(&layout, 150.0);
    let limits = format!("a page holds at most {MAX_SIDE:.0} pixels a side and {:.0} million pixels in all", MAX_PIXELS / 1e6);
    assert_eq!(
        page_scale_notice(&layout, 150.0, "PNG").unwrap(),
        format!("The PNG is drawn at 60 dpi, not the 150 dpi asked: {limits}, so it is {w} × {h} pixels")
    );
    for format in ["PDF", "SVG"] {
        assert_eq!(
            page_scale_notice(&layout, 150.0, format).unwrap(),
            format!("The {format}'s pictures and the detail of its vectors are drawn at 60 dpi, not the 150 dpi asked: {limits}")
        );
    }
}

/// A page cut by the side limit is as tall as the scale it is drawn at: its picture isn't left at
/// the taller height of the scale the pixel budget alone gives.
#[test]
fn a_page_past_the_side_limit_is_drawn_at_one_scale_both_ways() {
    for (width, height) in [(5000.0, 20.0), (20.0, 5000.0)] {
        let (w, h, k) = page_geometry(&Layout::new("Strip", width, height), 150.0);
        assert!(
            (f64::from(w) - width * k).abs() <= 1.0 && (f64::from(h) - height * k).abs() <= 1.0,
            "{width} x {height}: {w} x {h} at {k}"
        );
        assert!(f64::from(w.max(h)) <= MAX_SIDE, "{w} x {h}");
    }
}

#[test]
fn a_page_past_the_pixel_budget_says_so() {
    // 5000 mm square at 600 dpi: the whole-page budget decides, not a side.
    let say = notice(5000.0, 5000.0, 600.0, "PNG").unwrap();
    let drawn = ((MAX_PIXELS / (5000.0 * 5000.0)).sqrt() * 96.0 / PT_PER_MM).floor();
    assert!(say.starts_with(&format!("The PNG is drawn at {drawn} dpi, not the 600 dpi asked: ")), "{say}");
    assert!(say.contains(&format!("{:.0} million pixels in all", MAX_PIXELS / 1e6)), "{say}");
}

/// The notice comes exactly when the page is cut, whatever the size and dpi: floating-point noise
/// in the drawn scale is not a cut.
#[test]
fn the_notice_is_given_exactly_when_the_page_is_cut() {
    let sizes = [
        (148.0, 210.0),
        (210.0, 297.0),
        (297.0, 420.0),
        (594.0, 841.0),
        (841.0, 1189.0),
        (5000.0, 20.0),
        (20.0, 5000.0),
        (20.0, 20.0),
        (5000.0, 5000.0),
    ];
    for (w, h) in sizes {
        for dpi in [24.0, 36.0, 96.0, 150.0, 300.0, 600.0, 768.0] {
            let k = asked(dpi);
            let (pw, ph) = (w * k, h * k);
            let cut = pw > MAX_SIDE || ph > MAX_SIDE || pw * ph > MAX_PIXELS;
            // Skip the knife edge, where either answer is right.
            let near = |x: f64, limit: f64| (x / limit - 1.0).abs() < 1e-3;
            if near(pw, MAX_SIDE) || near(ph, MAX_SIDE) || near(pw * ph, MAX_PIXELS) {
                continue;
            }
            assert_eq!(notice(w, h, dpi, "PNG").is_some(), cut, "{w} x {h} at {dpi} dpi");
        }
    }
}

#[test]
fn a_page_that_cannot_be_drawn_says_nothing_of_its_dpi() {
    for (w, h) in [(0.0, 0.0), (f64::NAN, 100.0), (100.0, f64::NAN), (f64::MAX, f64::MAX), (1e-300, 1e-300), (f64::INFINITY, 5.0)] {
        // No panic; an unusable page is an error where it is drawn, not a lower dpi.
        let said = notice(w, h, 150.0, "PNG");
        let (_, _, k) = page_geometry(&Layout::new("Page", w, h), 150.0);
        if !k.is_finite() || k <= 0.0 {
            assert_eq!(said, None, "{w} x {h}");
        }
    }
}

/// A page of `(w, h)` mm with the frame "Map" of map "m" 5 mm in from its edges.
fn framed(w: f64, h: f64) -> Layout {
    let mut layout = Layout::new("Page", w, h);
    let frame = serde_json::from_value(serde_json::json!({"MapFrame": {
        "map": "m", "center": {"x": 0, "y": 0}, "scale": 5_500_000, "border_width": 0
    }}))
    .unwrap();
    layout.add("Map", (5.0, 5.0, w - 10.0, h - 10.0), frame);
    layout
}

/// A map whose only layer is two green squares, 20 degrees to each side of 0, 0 along `across` (the
/// equator) or along the meridian.
fn two_squares(across: bool) -> Map {
    use rustgis_data::{Dataset, Geometry};
    let green = Rgba::rgb(0x20, 0x90, 0x30);
    let mut ds = Dataset::new("Squares", rustgis_data::GeometryType::Polygon, Vec::new());
    for at in [-20.0, 20.0] {
        let (x, y) = if across { (at, 0.0) } else { (0.0, at) };
        let ring = [(-1.0, -1.0), (1.0, -1.0), (1.0, 1.0), (-1.0, 1.0), (-1.0, -1.0)];
        let ring = ring.map(|(dx, dy)| rustgis_geom::Coord::new(x + dx, y + dy)).to_vec();
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
    }
    let mut layer = rustgis_map::Layer::new(1, ds);
    layer.renderer = rustgis_map::Renderer::Single(rustgis_map::Symbol {
        fill: green,
        stroke: green,
        ..rustgis_map::Symbol::default_for(rustgis_data::GeometryType::Polygon, 1)
    });
    let mut map = Map::new("m");
    map.add_layer(layer);
    map
}

/// A frame past the longest side a map is drawn at shows all of its map, each place where a small
/// picture of the same page has it, and isn't cut at that side (#6212).
#[test]
fn a_frame_past_the_side_limit_is_drawn_whole() {
    for across in [true, false] {
        let layout = if across { framed(1000.0, 15.0) } else { framed(15.0, 1000.0) };
        // Where the first square starts and the last one ends along the page, in mm.
        let ends = |dpi: f64| {
            let pm = render(&layout, &mut [two_squares(across)], dpi, &PageInfo::default()).unwrap();
            let long = if across { pm.width() } else { pm.height() };
            let green = |i: u32| {
                let p = if across { pm.pixel(i, pm.height() / 2) } else { pm.pixel(pm.width() / 2, i) }.unwrap();
                p.green() > 100 && p.red() < 100
            };
            let mm = 1000.0 / f64::from(long);
            let first = (0..long).find(|&i| green(i)).expect("a square");
            let last = (0..long).rev().find(|&i| green(i)).expect("a square");
            (long, f64::from(first) * mm, f64::from(last) * mm)
        };
        let (long, first, last) = ends(300.0);
        assert!(long > crate::MAX_SIDE, "{long}");
        let (_, small_first, small_last) = ends(72.0);
        assert!(small_last > 800.0, "{small_last}");
        assert!((first - small_first).abs() < 0.8 && (last - small_last).abs() < 0.8, "{first} {last}, not {small_first} {small_last}");
    }
}

/// In the browser the page itself is lowered at these resolutions.
#[cfg(not(target_arch = "wasm32"))]
#[test]
fn a_frame_drawn_below_the_pages_dpi_says_so() {
    let a3 = framed(420.0, 297.0);
    // 410 mm at 8192 pixels is 507.5 dpi.
    let why = "drawn at a lower resolution than the page, as a frame's map holds at most 8192 pixels a side: \"Map\" (1) at 507 dpi";
    for (format, what) in
        [("PNG", ""), ("PDF", "the pictures and the detail of the vectors of "), ("SVG", "the pictures and the detail of the vectors of ")]
    {
        assert_eq!(page_scale_notice(&a3, 400.0, format), None, "{format}");
        assert_eq!(page_scale_notice(&a3, 600.0, format).unwrap(), format!("In the {format}, {what}1 map frame(s) are {why}"));
    }
    // A hidden frame isn't drawn.
    let mut hidden = a3.clone();
    hidden.elements[0].visible = false;
    assert_eq!(page_scale_notice(&hidden, 600.0, "PNG"), None);
}

/// A region past the page's edge is drawn cut to the page, so a frame it meets out there isn't named.
#[test]
fn a_region_says_nothing_of_a_frame_off_the_page() {
    let mut layout = framed(1010.0, 30.0);
    (layout.width, layout.height) = (100.0, 100.0);
    let mut said = |x: f64, region: [f64; 4]| {
        layout.elements[0].x = x;
        region_scale_notice(&layout, 300.0, region, "PNG")
    };
    let across = [90.0, 0.0, 50.0, 20.0];
    assert_eq!(said(110.0, across), None);
    let on_it = said(95.0, across).unwrap();
    assert!(on_it.ends_with("\"Map\" (1) at 208 dpi"), "{on_it}");
    // None of this region is on the page.
    assert_eq!(said(95.0, [100.0, 0.0, 50.0, 20.0]), None);
}

/// A map frame doesn't turn, so one with a rotation set all the same is named once, at the dpi of
/// one without.
#[test]
fn a_frame_with_a_rotation_set_is_named_once() {
    let mut layout = framed(1000.0, 15.0);
    let upright = page_scale_notice(&layout, 300.0, "PNG").unwrap();
    layout.elements[0].rotation = 30.0;
    assert_eq!(turn_of(&layout.elements[0]), None);
    assert_eq!(page_scale_notice(&layout, 300.0, "PNG").unwrap(), upright);
    assert_eq!(upright.matches("\"Map\" (1)").count(), 1, "{upright}");
}

/// A page lowered itself says its own dpi, and then the frame's, lower still.
#[test]
fn a_lowered_page_says_a_frame_drawn_lower_still() {
    let said = page_scale_notice(&framed(5000.0, 20.0), 150.0, "PNG").unwrap();
    assert!(said.starts_with("The PNG is drawn at 60 dpi, not the 150 dpi asked: "), "{said}");
    assert!(said.ends_with(": \"Map\" (1) at 41 dpi"), "{said}");
}

/// A region has a resolution of its own, and says only the frames in it.
#[test]
fn a_region_says_a_frame_it_draws_below_its_dpi() {
    let mut layout = framed(1000.0, 15.0);
    layout.height = 200.0;
    let said = region_scale_notice(&layout, 300.0, [900.0, 0.0, 50.0, 15.0], "PNG").unwrap();
    assert!(said.ends_with("\"Map\" (1) at 210 dpi"), "{said}");
    assert_eq!(region_scale_notice(&layout, 300.0, [900.0, 100.0, 50.0, 15.0], "PNG"), None);
    assert_eq!(region_scale_notice(&layout, 200.0, [900.0, 0.0, 50.0, 15.0], "PNG"), None);
}
