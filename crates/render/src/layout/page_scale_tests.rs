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
