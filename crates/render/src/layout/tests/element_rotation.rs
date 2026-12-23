//! Drawing a turned layout element.

use super::*;

/// A 100 × 100 mm page with a black rectangle in (10, 40, 80, 20) mm turned `turn` degrees.
fn page(turn: f64) -> Layout {
    let mut l = Layout::new("L", 100.0, 100.0);
    let black = Rgba::rgb(0, 0, 0);
    let kind = ElementKind::Rectangle { fill: black, outline: black, width: 0.0, radius: 0.0, dash: None };
    let id = l.add("Box", (10.0, 40.0, 80.0, 20.0), kind);
    l.element_mut(id).unwrap().set_rotation(turn);
    l
}

/// 254 dpi: ten pixels a millimetre.
fn png(l: &Layout) -> Pixmap {
    render(l, &mut [], 254.0, &PageInfo::default()).unwrap()
}

#[test]
fn a_quarter_turn_stands_the_box_up_with_no_filtered_pixel() {
    let pm = png(&page(90.0));
    assert_eq!(ink_bounds(&pm), (400, 100, 599, 899));
    assert!(pm.pixels().iter().all(|p| p.red() == 0 || p.red() == 255), "a pixel was filtered");
}

#[test]
fn another_turn_inks_the_turned_box() {
    let pm = png(&page(30.0));
    assert!(rgb(&pm, 500, 500).0 < 10);
    // Past the upright box's top, under the turned one; and inside the upright box, off it.
    assert!(rgb(&pm, 760, 660).0 < 128 && rgb(&pm, 880, 420).0 > 128);
}

#[test]
fn the_edges_of_a_turned_box_are_smoothed() {
    let pm = png(&page(30.0));
    let smoothed = pm.pixels().iter().filter(|p| (40..216).contains(&p.red())).count();
    assert!(smoothed > 500, "{smoothed} pixels between black and white");
}

#[test]
fn a_box_turned_onto_the_page_from_off_it_is_drawn() {
    let mut l = page(90.0);
    // Upright it lies wholly above the page; turned, it reaches down into it.
    l.elements[0].y = -25.0;
    let pm = png(&l);
    assert!(rgb(&pm, 500, 50).0 < 10);
    assert!(meets(&l.elements[0], [0.0, 0.0, 100.0, 100.0], 0.0));
    let svg = crate::svg::layout_svg(&l, &mut [], 96.0, &PageInfo::default()).unwrap().0;
    assert!(svg.contains(r#"transform="rotate(90 50 -15)""#), "{svg}");
}

#[test]
fn the_recording_of_a_turned_box_draws_what_its_picture_shows() {
    let l = page(30.0);
    let shown = png(&l);
    let (drawing, _) = render_drawing(&l, &mut [], 254.0, &PageInfo::default()).unwrap();
    let (_, _, items) = drawing.finish();
    let items = crate::vector::without_layers(items);
    assert!(!items.iter().any(|i| matches!(i, crate::vector::Item::Image { .. })), "kept as vectors");
    let mut replayed = Pixmap::new(shown.width(), shown.height()).unwrap();
    replayed.fill(tiny_skia::Color::WHITE);
    crate::vector::replay(&items, &mut replayed, Transform::identity());
    let differ = shown.pixels().iter().zip(replayed.pixels()).filter(|(a, b)| a.red().abs_diff(b.red()) > 128).count();
    assert!(differ < 500, "{differ} pixels differ");
}

#[test]
fn the_svg_turns_the_background_and_the_content_once_each() {
    let mut l = page(30.0);
    l.elements[0].background = Some(rustgis_map::layout::Background::filled(Rgba::rgb(255, 0, 0)));
    let svg = crate::svg::layout_svg(&l, &mut [], 96.0, &PageInfo::default()).unwrap().0;
    // The background's own turn, and one group round the content.
    assert_eq!(svg.matches(r#"transform="rotate(30 50 50)""#).count(), 2, "{svg}");
    assert!(svg.contains(r#"<g transform="rotate(30 50 50)">"#), "{svg}");
}

#[test]
fn a_turned_box_off_the_page_edge_is_said_by_its_turned_box() {
    let mut l = page(0.0);
    l.elements[0].x = 0.0;
    l.elements[0].w = 100.0;
    l.elements[0].y = 5.0;
    assert!(element_off_page(&l, &l.elements[0]).is_none());
    l.elements[0].set_rotation(90.0);
    assert!(element_off_page(&l, &l.elements[0]).is_some());
}

#[test]
fn a_turned_box_the_size_of_the_page_is_said_to_run_off_it() {
    let mut l = page(0.0);
    (l.elements[0].x, l.elements[0].y, l.elements[0].w, l.elements[0].h) = (0.0, 0.0, 100.0, 100.0);
    assert!(element_off_page(&l, &l.elements[0]).is_none(), "a neatline");
    l.elements[0].set_rotation(30.0);
    assert!(element_off_page(&l, &l.elements[0]).is_some());
}

#[test]
fn a_large_turned_boxs_picture_stays_within_the_pages_budget() {
    let mut l = Layout::new("L", 420.0, 297.0);
    let black = Rgba::rgb(0, 0, 0);
    let kind = ElementKind::Rectangle { fill: black, outline: black, width: 0.0, radius: 0.0, dash: None };
    let id = l.add("Slab", (60.0, 48.0, 300.0, 200.0), kind);
    l.element_mut(id).unwrap().set_rotation(90.0);
    let full = page_geometry(&l, 600.0).2;
    // With the margin round it, its upright box at the page's own resolution is a picture of
    // some 200 million pixels.
    let (pm, [_, _, w, _]) = render_element(&l, id, &mut [], 600.0, (&PageInfo::default(), &Env::default()), &mut None).unwrap().unwrap();
    assert!(f64::from(pm.width()) < 300.0 * full * 0.8, "{} pixels wide", pm.width());
    assert!((w - 300.0).abs() < 1.0, "{w} mm wide");
}

/// Each try of a turned element's picture keeps within its budget, drawn lower until it does.
#[test]
fn a_turned_picture_over_its_budget_is_drawn_lower() {
    let l = page(30.0);
    let e = &l.elements[0];
    let (k, budget) = (20.0, 1_000_000.0);
    let page = (&PageInfo::default(), &Env::default());
    let kept = ((&mut PagePending::default(), true), None);
    let own = pixel_box(e, k).unwrap();
    let (pm, _, drawn) = element_picture(&l, e, &mut [], page, (k, budget), (own, 1), None, kept, &mut None).unwrap();
    assert!(drawn < k && f64::from(pm.width()) * f64::from(pm.height()) < budget, "{drawn} {}x{}", pm.width(), pm.height());
}

/// The box a turned element's vectors are recorded in is held to the page's budget, however far
/// past the page the element reaches.
#[test]
fn a_huge_turned_elements_recording_box_is_within_the_budget() {
    let mut l = page(30.0);
    (l.elements[0].x, l.elements[0].y, l.elements[0].w, l.elements[0].h) = (-2000.0, -2000.0, 5000.0, 5000.0);
    let (b, k, [_, _, w, _]) = element_bounds(&l, l.elements[0].id, 1200.0).unwrap().unwrap();
    assert!(f64::from(b.width()) * f64::from(b.height()) <= MAX_PIXELS, "{}x{}", b.width(), b.height());
    assert!((w - 5000.0).abs() <= 2.0 / k && k > 0.0, "{w} mm at {k}");
}

/// A 210 × 297 mm page with one element of `kind` in `at`, turned `turn`.
fn a4(kind: ElementKind, at: (f64, f64, f64, f64), turn: f64) -> Layout {
    let mut l = Layout::new("L", 210.0, 297.0);
    let id = l.add("Turned", at, kind);
    l.element_mut(id).unwrap().set_rotation(turn);
    l
}

fn black_box() -> ElementKind {
    let black = Rgba::rgb(0, 0, 0);
    ElementKind::Rectangle { fill: black, outline: black, width: 0.0, radius: 0.0, dash: None }
}

#[test]
fn a_picture_turned_onto_the_page_that_doesnt_draw_is_listed() {
    let kind: ElementKind = serde_json::from_str(r#"{"Picture": {"image": ""}}"#).unwrap();
    // Upright it lies left of the page; turned, it reaches onto it.
    let at = (-40.0, 50.0, 20.0, 200.0);
    assert_eq!(pictures_not_drawn(&a4(kind.clone(), at, 0.0), &[]).len(), 0);
    assert_eq!(pictures_not_drawn(&a4(kind, at, 90.0), &[]).len(), 1);
}

#[test]
fn a_turned_circle_inside_the_page_isnt_said_to_run_off_it() {
    let black = Rgba::rgb(0, 0, 0);
    let kind = ElementKind::Ellipse { fill: black, outline: black, width: 0.0, dash: None };
    let l = a4(kind, (155.0, 100.0, 50.0, 50.0), 45.0);
    assert!(element_off_page(&l, &l.elements[0]).is_none());
}

#[test]
fn a_turned_element_drawn_below_the_pages_resolution_is_said() {
    let upright = a4(black_box(), (15.0, 20.0, 180.0, 250.0), 0.0);
    assert_eq!(page_scale_notice(&upright, 600.0, "PNG"), None);
    let turned = a4(black_box(), (15.0, 20.0, 180.0, 250.0), 90.0);
    let said = page_scale_notice(&turned, 600.0, "PNG").unwrap();
    assert!(said.contains("turned") && said.contains("\"Turned\""), "{said}");
    assert_eq!(page_scale_notice(&a4(black_box(), (15.0, 20.0, 30.0, 20.0), 90.0), 150.0, "PNG"), None);
}

#[test]
fn a_turned_element_is_one_layer_of_the_recording() {
    use crate::vector::Item;
    fn layers(items: &[Item]) -> usize {
        items.iter().map(|i| if let Item::Group(g) = i { usize::from(g.layer.is_some()) + layers(&g.items) } else { 0 }).sum()
    }
    let l = page(30.0);
    let (drawing, _) = render_drawing(&l, &mut [], 96.0, &PageInfo::default()).unwrap();
    let (_, _, items) = drawing.finish();
    assert_eq!(layers(&items), 1);
}

#[test]
fn every_kind_that_turns_is_drawn_turned() {
    let kinds = [
        r#"{"Rectangle": {"fill": [0,0,0,255], "outline": [0,0,0,255], "width": 1}}"#,
        r#"{"Ellipse": {"fill": [0,0,0,255], "outline": [0,0,0,255], "width": 1}}"#,
        r#"{"NorthArrow": {"frame": 1}}"#,
        r#"{"Legend": {"frame": 1, "title": "Legend title"}}"#,
        r#"{"ScaleBar": {"frame": 1}}"#,
        r#"{"Colorbar": {"frame": 1}}"#,
        r#"{"Picture": {"image": ""}}"#,
        r#"{"Table": {"frame": 1, "layer": "none"}}"#,
        r#"{"Chart": {"frame": 1, "layer": "none", "field": "f"}}"#,
    ];
    for json in kinds {
        let kind: ElementKind = serde_json::from_str(json).unwrap();
        // A frame of an empty map in a corner, which the element follows.
        let frame: ElementKind =
            serde_json::from_str(r#"{"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 1000000}}"#).unwrap();
        let draw = |turn| {
            let mut l = Layout::new("L", 210.0, 297.0);
            l.add("Frame", (160.0, 250.0, 40.0, 40.0), frame.clone());
            let id = l.add("Turned", (60.0, 130.0, 90.0, 30.0), kind.clone());
            l.element_mut(id).unwrap().set_rotation(turn);
            render(&l, &mut [Map::new("m")], 254.0, &PageInfo::default()).unwrap()
        };
        let (up, turned) = (draw(0.0), draw(90.0));
        let moved = up.pixels().iter().zip(turned.pixels()).filter(|(a, b)| a != b).count();
        assert!(moved > 100, "{json}: {moved} pixels moved");
    }
}

/// A turned legend is drawn from the page's own read of its frame's map, which isn't synced and
/// read again partway down the page.
#[test]
fn a_turned_legend_reads_its_map_once_a_page() {
    let frame: ElementKind = serde_json::from_str(r#"{"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 1000000}}"#).unwrap();
    let legend: ElementKind = serde_json::from_str(r#"{"Legend": {"frame": 1, "title": "Key"}}"#).unwrap();
    let mut l = Layout::new("L", 100.0, 100.0);
    l.add("Frame", (5.0, 5.0, 40.0, 40.0), frame);
    let id = l.add("Key", (50.0, 30.0, 40.0, 30.0), legend);
    l.element_mut(id).unwrap().set_rotation(90.0);
    for draw in [false, true] {
        LEGEND_SYNCS.with(|n| n.set(0));
        if draw {
            render(&l, &mut [Map::new("m")], 96.0, &PageInfo::default()).unwrap();
        } else {
            render_drawing(&l, &mut [Map::new("m")], 96.0, &PageInfo::default()).unwrap();
        }
        assert_eq!(LEGEND_SYNCS.with(std::cell::Cell::get), 1, "pixels: {draw}");
    }
}

#[test]
fn a_region_far_from_a_turned_arrows_box_still_draws_the_part_of_it_that_reaches_there() {
    let frame: ElementKind =
        serde_json::from_str(r#"{"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 1000000, "bearing": 90}}"#).unwrap();
    let mut l = Layout::new("L", 300.0, 300.0);
    let id = l.add("Frame", (0.0, 0.0, 20.0, 20.0), frame);
    l.elements[0].visible = false;
    let arrow: ElementKind = serde_json::from_str(r#"{"NorthArrow": {"frame": 1, "style": "Classic"}}"#).unwrap();
    assert_eq!(id, 1);
    let id = l.add("N", (149.0, 30.0, 2.0, 240.0), arrow);
    // The map turned a quarter, the arrow lies across the page; turned a quarter itself, it
    // stands up again, from y 40 to 260 at x 150, far past what its turned box covers.
    l.element_mut(id).unwrap().set_rotation(90.0);
    let draw = |region: Option<[f64; 4]>| {
        let mut maps = [Map::new("m")];
        match region {
            Some(at) => render_region(&l, &mut maps, 36.0, &PageInfo::default(), at).unwrap(),
            None => render(&l, &mut maps, 36.0, &PageInfo::default()).unwrap(),
        }
    };
    let inked = |pm: &Pixmap| (0..pm.height()).any(|y| (0..pm.width()).any(|x| rgb(pm, x, y).0 < 200));
    assert!(inked(&draw(None)));
    assert!(inked(&draw(Some([140.0, 220.0, 20.0, 30.0]))));
}

#[test]
fn a_lowered_page_still_says_a_turned_element_drawn_lower_still() {
    let mut l = Layout::new("A0", 841.0, 1189.0);
    let id = l.add("Turned", (100.0, 100.0, 600.0, 900.0), black_box());
    l.element_mut(id).unwrap().set_rotation(90.0);
    let said = page_scale_notice(&l, 300.0, "PNG").unwrap();
    assert!(said.contains("million pixels") && said.contains("turned"), "{said}");
}

#[test]
fn an_svg_says_no_lowered_resolution_of_a_box_it_writes_as_a_shape() {
    let l = a4(black_box(), (15.0, 20.0, 180.0, 250.0), 90.0);
    assert_eq!(page_scale_notice(&l, 600.0, "SVG"), None);
}

#[test]
fn a_region_says_a_turned_element_it_draws_lower() {
    let l = a4(black_box(), (15.0, 20.0, 180.0, 250.0), 90.0);
    let said = region_scale_notice(&l, 600.0, [20.0, 30.0, 30.0, 30.0], "PNG").unwrap();
    assert!(said.contains("turned"), "{said}");
    // Past all its upright drawing can reach.
    let mut wide = l.clone();
    (wide.width, wide.height) = (900.0, 900.0);
    assert_eq!(region_scale_notice(&wide, 600.0, [890.0, 890.0, 5.0, 5.0], "PNG"), None);
}

#[test]
fn a_turned_ellipse_with_a_wide_outline_is_measured_with_its_outline_all_round() {
    let black = Rgba::rgb(0, 0, 0);
    let kind = ElementKind::Ellipse { fill: black, outline: black, width: 40.0, dash: None };
    // 200 × 0.5 mm at 45°: its curve reaches 70.7 mm each way from the middle, and the outline
    // half its width, 7.06 mm, further.
    let l = a4(kind, (7.5, 100.0, 200.0, 0.5), 45.0);
    // Its middle 77.3 mm from the left edge: its outline runs half a millimetre off.
    let mut moved = l.clone();
    moved.elements[0].x = 77.3 - 100.0;
    let off = element_off_page(&moved, &moved.elements[0]).expect("off the left edge");
    assert!((off.past[0] - 0.47).abs() < 0.1, "{:?}", off.past);
}

#[test]
fn a_region_says_a_turned_element_it_draws_only_the_reach_of() {
    let arrow: ElementKind = serde_json::from_str(r#"{"NorthArrow": {"frame": 9}}"#).unwrap();
    let mut l = Layout::new("L", 300.0, 300.0);
    let id = l.add("N", (149.0, 30.0, 2.0, 240.0), arrow);
    l.element_mut(id).unwrap().set_rotation(90.0);
    // Away from its turned box (y 149 to 151), within what its upright drawing can reach.
    let said = region_scale_notice(&l, 600.0, [140.0, 220.0, 20.0, 30.0], "PNG").unwrap();
    assert!(said.contains("\"N\""), "{said}");
}

#[test]
fn a_vector_pdf_says_no_lowered_resolution_of_a_turned_shape() {
    let l = a4(black_box(), (15.0, 20.0, 180.0, 250.0), 90.0);
    assert_eq!(page_scale_notice(&l, 600.0, "PDF"), None);
}

#[test]
fn a_turned_box_off_the_page_whose_outline_reaches_onto_it_is_drawn() {
    let black = Rgba::rgb(0, 0, 0);
    let kind = ElementKind::Rectangle { fill: black, outline: black, width: 40.0, radius: 0.0, dash: None };
    // On a 100 mm page, its box starts 1 mm past the right edge; its 14 mm outline reaches back.
    let mut l = Layout::new("L", 100.0, 100.0);
    let id = l.add("Box", (101.0, 40.0, 20.0, 20.0), kind);
    l.element_mut(id).unwrap().set_rotation(90.0);
    let pm = png(&l);
    assert!(rgb(&pm, 970, 500).0 < 10);
    let svg = crate::svg::layout_svg(&l, &mut [], 96.0, &PageInfo::default()).unwrap().0;
    assert!(svg.contains("<rect") && svg.contains(r#"transform="rotate(90 111 50)""#), "{svg}");
}

#[test]
fn a_turned_pictures_budget_is_estimated_as_it_is_checked() {
    let mut l = Layout::new("L", 1000.0, 1000.0);
    let id = l.add("Turned", (10.05, 10.05, 349.99, 300.0), black_box());
    l.element_mut(id).unwrap().set_rotation(90.0);
    let (e, k) = (&l.elements[0], 10.0);
    let lower = upright_scale(e, k);
    let own = pixel_box(e, k).unwrap();
    let margin = 2.0 * f64::from(picture_margin(e, k));
    let checked = (f64::from(own.width()) + margin) * (f64::from(own.height()) + margin);
    assert_eq!(checked > MAX_PIXELS, lower < 1.0, "{checked} {lower}");
}

#[test]
fn a_turned_rounded_box_inside_the_page_isnt_said_to_run_off_it() {
    let black = Rgba::rgb(0, 0, 0);
    let kind = ElementKind::Rectangle { fill: black, outline: black, width: 0.0, radius: 25.0, dash: None };
    // A circle of 25 mm radius, 5 mm inside the edge of A4.
    let l = a4(kind, (155.0, 100.0, 50.0, 50.0), 45.0);
    assert!(element_off_page(&l, &l.elements[0]).is_none());
}

#[test]
fn a_turned_element_off_the_page_takes_none_of_the_svg_pictures_budget() {
    let mut l = page(0.0);
    let (w, h) = (l.width, l.height);
    let on = crate::svg::picture_dpi(&l, 600.0, |_| true);
    let id = l.add("Away", (w + 3000.0, h + 3000.0, 2000.0, 2000.0), black_box());
    l.element_mut(id).unwrap().set_rotation(45.0);
    assert_eq!(crate::svg::picture_dpi(&l, 600.0, |_| true), on);
}

/// A turned legend whose box is off the page, only its background reaching onto it, shows no row:
/// none is waited for or said left out, as the redraw gate waits for none.
#[test]
fn a_turned_legend_off_the_page_says_no_row_left_out() {
    let map = classes_map(30);
    let frame: ElementKind =
        serde_json::from_value(serde_json::json!({"MapFrame": {"map": map.name, "center": {"x": 0, "y": 0}, "scale": 1000000}})).unwrap();
    let legend: ElementKind = serde_json::from_str(r#"{"Legend": {"frame": 1, "title": "Key", "fit": "AdjustColumns"}}"#).unwrap();
    let mut l = Layout::new("L", 100.0, 100.0);
    l.add("Frame", (5.0, 5.0, 40.0, 40.0), frame);
    let id = l.add("Key", (101.0, 40.0, 20.0, 12.0), legend);
    let e = l.element_mut(id).unwrap();
    e.background = Some(rustgis_map::layout::Background { padding: 10.0, ..rustgis_map::layout::Background::filled(Rgba::rgb(255, 0, 0)) });
    e.set_rotation(90.0);
    let (pm, left_out) = legend::unfitted_legends(|| render(&l, &mut [map.clone()], 254.0, &PageInfo::default()).unwrap());
    assert!(rgb(&pm, 960, 460).0 > 200 && rgb(&pm, 960, 460).1 < 60, "its background is drawn");
    assert!(left_out.is_empty(), "{} said", left_out.len());
}

#[test]
fn a_turned_scale_bar_near_the_page_is_drawn_for_the_labels_that_may_reach_it() {
    let bar: ElementKind = serde_json::from_str(r#"{"ScaleBar": {"frame": 9}}"#).unwrap();
    let mut l = Layout::new("L", 100.0, 100.0);
    let id = l.add("Bar", (101.0, 40.0, 4.0, 4.0), bar);
    l.element_mut(id).unwrap().set_rotation(90.0);
    assert!(inks_page(&l, &l.elements[0]), "its labels, past its box, can reach the page");
    l.elements[0].x = 3000.0;
    assert!(!inks_page(&l, &l.elements[0]));
}
