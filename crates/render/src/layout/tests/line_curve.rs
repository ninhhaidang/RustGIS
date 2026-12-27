//! Lines and arrows curved through points (#5199).

use super::*;
use rustgis_map::layout::{LineDir, curve_box};

const BLUE: Rgba = Rgba::rgb(0, 0, 255);

/// A 100 × 80 mm page with a line through `points` (mm).
fn page(points: &[(f64, f64)], head: LineHead, dash: Option<rustgis_map::symbology::Dash>) -> Layout {
    let (rect, points) = curve_box(points);
    let mut l = Layout::new("Layout", 100.0, 80.0);
    l.add("Arrow", rect, ElementKind::Line { color: BLUE, width: 1.0, dir: LineDir::Horizontal, head, dash, points });
    l
}

/// The page at ten pixels a millimetre, asked where it has the line's ink (mm).
fn inked(l: &Layout) -> impl Fn(f64, f64) -> bool + use<> {
    let pm = render(l, &mut [], 254.0, &PageInfo::default()).unwrap();
    move |x, y| pm.pixel((x * 10.0) as u32, (y * 10.0) as u32).is_some_and(|p| p.red() < 128 && p.blue() > 128)
}

#[test]
fn an_arrow_curves_through_its_points_with_its_head_along_it() {
    // Up from the left, over the top and down to the right: it ends pointing down.
    let l = page(&[(20.0, 60.0), (50.0, 20.0), (80.0, 60.0)], LineHead::End, None);
    let ink = inked(&l);
    assert!(ink(50.0, 20.0) && ink(20.1, 59.9), "through its points");
    assert!(!ink(35.0, 40.0) && !ink(50.0, 60.0), "not straight between them, nor across its box");
    // The head: 2 mm back up from the tip along the last tangent, 0.6 mm to either side of it.
    let Some(ElementKind::Line { points, .. }) = l.elements.first().map(|e| &e.kind) else { panic!("a line") };
    let e = &l.elements[0];
    let c = rustgis_map::layout::curve_drawn(points, (e.x, e.y, e.w, e.h), 1.0, 1.0, LineHead::End);
    let ((tx, ty), (dx, dy)) = c.heads[0];
    assert!((tx - 80.0).abs() < 1e-6 && (ty - 60.0).abs() < 1e-6 && dy > 0.5, "{:?}", c.heads);
    for side in [-0.6, 0.6] {
        assert!(ink(tx - 2.0 * dx - side * dy, ty - 2.0 * dy + side * dx), "the head, {side} mm off the curve");
    }
    assert!(!ink(tx + 0.4 * dx, ty + 0.4 * dy), "nothing past the tip");

    let plain = inked(&page(&[(20.0, 60.0), (50.0, 20.0), (80.0, 60.0)], LineHead::None, None));
    assert!(!plain(tx - 2.0 * dx - 0.6 * dy, ty - 2.0 * dy + 0.6 * dx), "no head on a line");
}

#[test]
fn a_curve_is_dashed_and_an_svg_writes_it_as_a_path() {
    let points = [(20.0, 60.0), (50.0, 20.0), (80.0, 60.0)];
    let dash = rustgis_map::symbology::Dash::new(&[4.0, 4.0]);
    assert!(dash.is_some());
    let count = |dash| {
        let pm = render(&page(&points, LineHead::None, dash), &mut [], 254.0, &PageInfo::default()).unwrap();
        pm.pixels().iter().filter(|p| p.red() < 128 && p.blue() > 128).count() as f64
    };
    let share = count(dash) / count(None);
    assert!((0.4..0.65).contains(&share), "half of it is drawn: {share}");

    let mut l = page(&points, LineHead::Both, None);
    let svg = crate::svg::layout_svg(&l, &mut [], 96.0, &PageInfo::default()).unwrap().0;
    assert_eq!(svg.matches("<path d=\"M").count(), 3, "the curve and its two heads: {svg}");
    assert!(svg.contains("stroke-linejoin=\"round\"") && !svg.contains("<image"), "{svg}");
    // The box moved takes the curve with it.
    l.elements[0].x += 10.0;
    assert!(inked(&l)(60.0, 20.0));
}

#[test]
fn a_curve_off_the_page_is_said_by_its_own_ink() {
    let past = |points: &[(f64, f64)], head| elements_off_page(&page(points, head, None)).first().map(|o| o.past);
    // Level into the page's right edge: its stroke's width is across it, so it isn't past it.
    assert_eq!(past(&[(50.0, 40.0), (75.0, 40.0), (100.0, 40.0)], LineHead::End), None);
    let [left, top, right, bottom] = past(&[(20.0, 10.0), (50.0, -3.0), (80.0, 10.0)], LineHead::None).expect("over the top");
    assert!(left == 0.0 && right == 0.0 && bottom == 0.0);
    // Its top, and half its 1 pt stroke.
    assert!((top - 3.0 - 0.5 * 25.4 / 96.0).abs() < 0.02, "{top}");
    // Turned back on itself, its round join goes past the point it turns at.
    let mut back = page(&[(50.0, 40.0), (100.0, 40.0), (50.0, 40.0)], LineHead::None, None);
    let ElementKind::Line { width, .. } = &mut back.elements[0].kind else { panic!("a line") };
    *width = 10.0;
    let right = elements_off_page(&back).first().expect("over the right").past[2];
    assert!((right - 5.0 * 25.4 / 96.0).abs() < 0.02, "{right}");
}
