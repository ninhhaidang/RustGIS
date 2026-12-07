//! Elements anchored to a place on a map frame (#3925).

use rustgis_map::layout::Anchor;
use serde_json::json;

use super::*;

/// A 120 × 80 mm frame at (10, 10) showing the map "m" centred on (0, 0) at 1:100 000 000, and a
/// 10 mm ellipse (id 2) anchored to `at` (longitude, latitude) of it.
fn page(at: Option<(f64, f64)>) -> Layout {
    let mut l = Layout::new("Layout", 200.0, 100.0);
    let kind = json!({"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 100_000_000.0}});
    let frame = l.add("Frame", (10.0, 10.0, 120.0, 80.0), serde_json::from_value(kind).unwrap());
    let kind = json!({"Ellipse": {"fill": [255, 0, 0, 255], "outline": [0, 0, 0, 255], "width": 0}});
    let id = l.add("Marker", (150.0, 20.0, 10.0, 10.0), serde_json::from_value(kind).unwrap());
    l.element_mut(id).unwrap().anchor = at.map(|(lon, lat)| Anchor { frame, lon, lat });
    l
}

fn maps() -> [Map; 1] {
    [Map::new("m")]
}

fn marker(l: &Layout) -> &rustgis_map::layout::Element {
    l.element(2).unwrap()
}

#[test]
fn the_middle_of_the_frame_puts_the_boxs_centre_there() {
    let l = page(Some((0.0, 0.0)));
    let at = anchored_at(&l, &maps(), marker(&l)).unwrap();
    let Anchored::At(x, y) = at else { panic!("{at:?}") };
    // The frame's middle is (70, 50): the box's top left is half its size from it.
    assert!((x - 65.0).abs() < 0.01 && (y - 45.0).abs() < 0.01, "{x}, {y}");
}

#[test]
fn a_place_east_and_north_of_the_middle_is_right_of_and_above_it() {
    let l = page(Some((10.0, 10.0)));
    let Some(Anchored::At(x, y)) = anchored_at(&l, &maps(), marker(&l)) else { panic!("not placed") };
    // A degree is about 1.11 mm at this scale, along the equator.
    assert!((x - (65.0 + 11.13)).abs() < 0.3, "{x}");
    assert!(y < 45.0 && y > 30.0, "{y}");
}

#[test]
fn the_box_follows_the_frame_when_it_moves_or_changes_scale() {
    let mut l = page(Some((10.0, 0.0)));
    let before = anchored_at(&l, &maps(), marker(&l)).unwrap();
    // Centred on the anchor, the box sits on the frame's middle.
    if let ElementKind::MapFrame { center, .. } = &mut l.element_mut(1).unwrap().kind {
        *center = Coord::new(10.0, 0.0);
    }
    let Some(Anchored::At(x, y)) = anchored_at(&l, &maps(), marker(&l)) else { panic!("not placed") };
    assert!((x - 65.0).abs() < 0.01 && (y - 45.0).abs() < 0.01, "{x}, {y}");
    assert_ne!(before, Anchored::At(x, y));
    // Twice the scale denominator: half the distance from the middle.
    if let ElementKind::MapFrame { center, scale, .. } = &mut l.element_mut(1).unwrap().kind {
        *center = Coord::new(0.0, 0.0);
        *scale *= 2.0;
    }
    let Some(Anchored::At(x, _)) = anchored_at(&l, &maps(), marker(&l)) else { panic!("not placed") };
    assert!((x - (65.0 + 11.13 / 2.0)).abs() < 0.3, "{x}");
}

#[test]
fn a_place_the_frame_doesnt_show_hides_the_element() {
    // Past the frame's right edge: about 54 degrees from its middle.
    let l = page(Some((120.0, 0.0)));
    assert_eq!(anchored_at(&l, &maps(), marker(&l)), Some(Anchored::Hidden));
    let placed = with_anchors(&l, &maps()).unwrap();
    assert!(!marker(&placed).visible);
    assert!(marker(&l).visible, "the layout itself keeps it");
}

#[test]
fn an_element_without_an_anchor_stays_where_it_is() {
    let l = page(None);
    assert_eq!(anchored_at(&l, &maps(), marker(&l)), None);
    assert!(with_anchors(&l, &maps()).is_none(), "a page with none is drawn as it is");
}

#[test]
fn an_anchor_to_a_frame_that_isnt_there_leaves_the_box_as_it_was_set() {
    let mut l = page(Some((0.0, 0.0)));
    l.element_mut(2).unwrap().anchor = Some(Anchor { frame: 99, lon: 0.0, lat: 0.0 });
    assert_eq!(anchored_at(&l, &maps(), marker(&l)), None);
    let l = page(Some((0.0, 0.0)));
    assert_eq!(anchored_at(&l, &[], marker(&l)), Some(Anchored::Hidden), "a frame whose map isn't there shows no place");
}

#[test]
fn the_page_draws_the_element_at_its_anchor() {
    let info = PageInfo::default();
    let red_at = |l: &Layout, (x, y): (f64, f64)| {
        let pm = render(l, &mut maps(), 25.4, &info).unwrap();
        let c = pm.pixel(x as u32, y as u32).unwrap();
        (c.red(), c.green(), c.blue())
    };
    // At 25.4 dpi a millimetre is a pixel. The middle of the frame, (70, 50), is red with the
    // anchor on it, and not with the box left at (150, 20).
    let anchored = page(Some((0.0, 0.0)));
    assert_eq!(red_at(&anchored, (70.0, 50.0)), (255, 0, 0));
    assert_ne!(red_at(&page(None), (70.0, 50.0)), (255, 0, 0));
    assert_eq!(red_at(&page(None), (155.0, 25.0)), (255, 0, 0));
    assert_ne!(red_at(&anchored, (155.0, 25.0)), (255, 0, 0));
}

#[test]
fn an_anchored_element_is_not_told_off_the_page_by_the_box_it_was_set_at() {
    let mut l = page(None);
    l.element_mut(2).unwrap().x = 400.0;
    assert!(element_off_page(&l, marker(&l)).is_some(), "unanchored, its box is off the page");
    l.element_mut(2).unwrap().anchor = Some(Anchor { frame: 1, lon: 0.0, lat: 0.0 });
    assert_eq!(element_off_page(&l, marker(&l)), None);
}

#[test]
fn a_text_is_measured_where_its_anchor_puts_it() {
    let text = json!({"Text": {"text": "A long line of text that cannot fit its box", "size": 12.0, "color": [0, 0, 0, 255]}});
    let mut l = page(None);
    l.element_mut(2).unwrap().kind = serde_json::from_value(text).unwrap();
    // Set past the page's right edge: its ink runs off the page.
    l.element_mut(2).unwrap().x = 195.0;
    let info = PageInfo::default();
    let cut = |l: &Layout| text_losses(l, &maps(), 96.0, &info).iter().any(|t| t.id == 2);
    assert!(cut(&l));
    // Anchored to the frame's middle, it is drawn there, inside the page.
    l.element_mut(2).unwrap().anchor = Some(Anchor { frame: 1, lon: 0.0, lat: 0.0 });
    assert!(!cut(&l));
}

#[test]
fn the_svg_places_the_element_where_the_page_does() {
    let at = |l: &Layout| {
        let (svg, _) = crate::svg::layout_svg(l, &mut maps(), 72.0, &PageInfo::default()).unwrap();
        // The marker is the only ellipse: its centre is the `cx`/`cy` it is written at, in points.
        let num = |key: &str| -> f64 {
            let from = svg.find(&format!("{key}=\"")).unwrap_or_else(|| panic!("no {key} in {svg}")) + key.len() + 2;
            svg[from..].split('"').next().unwrap().parse().unwrap()
        };
        (num("cx"), num("cy"))
    };
    // The middle of the frame, (70, 50) mm, with the anchor on it, and the box's own centre, (155, 25), without.
    let (x, y) = at(&page(Some((0.0, 0.0))));
    assert!((x - 70.0).abs() < 0.1 && (y - 50.0).abs() < 0.1, "{x}, {y}");
    let (x, y) = at(&page(None));
    assert!((x - 155.0).abs() < 0.1 && (y - 25.0).abs() < 0.1, "{x}, {y}");
    // And left out where the frame doesn't show the place.
    let (svg, _) = crate::svg::layout_svg(&page(Some((120.0, 0.0))), &mut maps(), 72.0, &PageInfo::default()).unwrap();
    assert!(!svg.contains("<ellipse"), "{svg}");
}

#[test]
fn an_export_measures_an_anchored_element_where_it_is_drawn() {
    // Its stored box is inside the page; anchored near the frame's left edge, 40 mm wide, it is drawn
    // past the page's left edge.
    let mut l = page(Some((-53.0, 0.0)));
    l.element_mut(2).unwrap().w = 40.0;
    assert_eq!(elements_off_page(&l), Vec::new(), "the box it was set at is inside the page");
    let off = elements_off_page_placed(&l, &maps());
    assert_eq!(off.len(), 1, "{off:?}");
    assert!(off[0].past[0] > 8.0 && off[0].past[0] < 10.0, "{:?}", off[0].past);
    // Where it is drawn inside the page, nothing, whatever its stored box.
    let mut l = page(Some((0.0, 0.0)));
    l.element_mut(2).unwrap().x = 400.0;
    assert_eq!(elements_off_page_placed(&l, &maps()), Vec::new());
}

#[test]
fn a_place_across_the_antimeridian_is_shown_on_a_flat_frame() {
    let centred = |lon: f64| {
        let mut l = page(Some((-179.0, 0.0)));
        if let ElementKind::MapFrame { center, .. } = &mut l.element_mut(1).unwrap().kind {
            *center = Coord::new(lon, 0.0);
        }
        l
    };
    // A frame centred at 179 shows -179, two degrees east of its middle: 2.2 mm right of it.
    let l = centred(179.0);
    let Some(Anchored::At(x, _)) = anchored_at(&l, &maps(), marker(&l)) else { panic!("hidden") };
    assert!((x - (65.0 + 2.0 * 1.113)).abs() < 0.3, "{x}");
    // A centre past a turn (frames keep centres within 540) and an anchor a turn the other way.
    let l = centred(200.0);
    let Some(Anchored::At(x, _)) = anchored_at(&l, &maps(), marker(&l)) else { panic!("hidden") };
    assert!((x - (65.0 - 19.0 * 1.113)).abs() < 0.3, "{x}");
    let mut l = page(Some((360.0, 0.0)));
    l.element_mut(2).unwrap().anchor = Some(Anchor { frame: 1, lon: 360.0, lat: 0.0 });
    let Some(Anchored::At(x, _)) = anchored_at(&l, &maps(), marker(&l)) else { panic!("hidden") };
    assert!((x - 65.0).abs() < 0.01, "360 is the same place as 0: {x}");
}

#[test]
fn a_frames_edit_time_notice_measures_the_placed_element() {
    let mut l = page(Some((-53.0, 0.0)));
    l.element_mut(2).unwrap().w = 40.0;
    assert!(element_off_page_placed(&l, &maps(), 2).is_some_and(|o| o.past[0] > 8.0));
    assert_eq!(element_off_page_placed(&l, &maps(), 1), None, "an element that isn't anchored is measured as it is");
    let l = page(None);
    assert_eq!(element_off_page_placed(&l, &maps(), 2), None, "a layout without anchors too");
}

#[test]
fn what_reads_a_boxs_place_takes_an_anchored_element_to_be_on_the_page_and_a_placed_one_by_its_box() {
    let mut l = page(Some((0.0, 0.0)));
    l.element_mut(2).unwrap().x = 400.0;
    assert!(inks_page(&l, marker(&l)), "anchored, its frame decides, not its stored box");
    l.element_mut(2).unwrap().anchor = None;
    assert!(!inks_page(&l, marker(&l)), "the same box, unanchored, is off the page");
    // On the page placed, it is where it is drawn, with no anchor.
    let mut l = page(Some((0.0, 0.0)));
    l.element_mut(2).unwrap().x = 400.0;
    let placed = with_anchors(&l, &maps()).unwrap();
    assert!(marker(&placed).anchor.is_none() && inks_page(&placed, marker(&placed)));
    assert!((marker(&placed).x - 65.0).abs() < 0.01);
}

#[test]
fn the_notice_gives_both_reasons_an_element_is_left_out() {
    let said = anchored_hidden_notice(&["\"Pin\" (2)".to_string()]).unwrap();
    assert!(said.contains("outside the frame") && said.contains("its map isn't in the project"), "{said}");
    assert!(said.starts_with("An anchored element is left out of the export, because its frame doesn't show"), "{said}");
    let many = anchored_hidden_notice(&["\"A\" (2)".to_string(), "\"B\" (3)".to_string()]).unwrap();
    assert!(
        many.starts_with("2 anchored elements are left out") && many.contains("because their frame doesn't show the place their anchor"),
        "{many}"
    );
}

#[test]
fn what_reads_a_picture_or_a_table_judges_an_anchored_one_where_it_is_drawn() {
    let picture = json!({"Picture": {"image": "not an image", "source": null}});
    let mut l = page(Some((0.0, 0.0)));
    l.element_mut(2).unwrap().kind = serde_json::from_value(picture).unwrap();
    // Stored off the page, drawn on it: the grey box it draws is said.
    l.element_mut(2).unwrap().x = 400.0;
    assert_eq!(pictures_not_drawn(&l, &maps()).len(), 1, "an anchored picture drawn on the page");
    l.element_mut(2).unwrap().anchor = None;
    assert!(pictures_not_drawn(&l, &maps()).is_empty(), "the same box, unanchored, is off the page");
    // Stored on the page, left out where the frame doesn't show its place: nothing is drawn to say.
    let mut l = page(Some((120.0, 0.0)));
    l.element_mut(2).unwrap().kind = serde_json::from_value(json!({"Picture": {"image": "not an image", "source": null}})).unwrap();
    assert!(pictures_not_drawn(&l, &maps()).is_empty(), "left out, not drawn grey");
}

#[test]
fn a_frame_centred_past_the_views_reach_picks_the_copy_its_camera_shows() {
    // A centre of 300 is the meridian -60 a turn nearer (`frame_camera` folds it past 270).
    let mut l = page(Some((-60.0, 0.0)));
    if let ElementKind::MapFrame { center, .. } = &mut l.element_mut(1).unwrap().kind {
        *center = Coord::new(300.0, 0.0);
    }
    let Some(Anchored::At(x, y)) = anchored_at(&l, &maps(), marker(&l)) else { panic!("hidden") };
    assert!((x - 65.0).abs() < 0.01 && (y - 45.0).abs() < 0.01, "{x}, {y}");
}

#[test]
fn a_latitude_web_mercator_cannot_place_is_left_out() {
    // The frame is centred on the north (frames keep 85 degrees there); a pole is no place on the map.
    for lat in [90.0, 89.5, -90.0] {
        let mut l = page(Some((0.0, lat)));
        if let ElementKind::MapFrame { center, .. } = &mut l.element_mut(1).unwrap().kind {
            *center = Coord::new(0.0, lat.signum() * 85.0);
        }
        let at = anchored_at(&l, &maps(), marker(&l));
        assert_eq!(at, Some(Anchored::Hidden), "latitude {lat}: {at:?}");
    }
}

#[test]
fn an_anchor_a_thousandth_of_a_degree_from_the_pole_stays_on_a_projection_that_shows_it() {
    let mut eckert = Map::new("m");
    eckert.set_projection(rustgis_map::Projection::Custom("eckertIV".into()));
    let mut l = page(Some((0.0, 89.999)));
    if let ElementKind::MapFrame { center, .. } = &mut l.element_mut(1).unwrap().kind {
        *center = Coord::new(0.0, 89.9);
    }
    let at = anchored_at(&l, &[eckert], marker(&l));
    assert!(matches!(at, Some(Anchored::At(..))), "{at:?}");
}

#[test]
fn the_ink_of_several_elements_is_measured_from_one_placement() {
    let text = json!({"Text": {"text": "A long line of text that cannot fit its box", "size": 12.0, "color": [0, 0, 0, 255]}});
    let mut l = page(Some((0.0, 0.0)));
    let frame = 1;
    let ids: Vec<u32> = (0..3)
        .map(|i| {
            let id = l.add("Label", (150.0, 20.0 + 10.0 * f64::from(i), 10.0, 5.0), serde_json::from_value(text.clone()).unwrap());
            l.element_mut(id).unwrap().anchor = Some(Anchor { frame, lon: 0.0, lat: 0.0 });
            id
        })
        .collect();
    let info = PageInfo::default();
    let before = anchor::PLACEMENTS.with(std::cell::Cell::get);
    let together = text_losses_of(&l, &maps(), 96.0, &info, &ids);
    let once = anchor::PLACEMENTS.with(std::cell::Cell::get) - before;
    assert_eq!(once, 1, "one placement for all of them");
    let apart: Vec<_> = ids.iter().filter_map(|&id| text_loss(&l, &maps(), 96.0, &info, id)).collect();
    assert_eq!(anchor::PLACEMENTS.with(std::cell::Cell::get) - before, 1 + ids.len(), "one each when asked one by one");
    assert_eq!(together.iter().map(|t| t.id).collect::<Vec<_>>(), apart.iter().map(|t| t.id).collect::<Vec<_>>(), "the same answer");
}

#[test]
fn a_place_on_the_page_comes_back_as_the_anchor_that_puts_it_there() {
    // The inverse of `anchored_at`: the page point of the box's centre gives the place.
    for (lon, lat) in [(0.0, 0.0), (10.0, 10.0), (-20.5, -15.25), (30.0, 25.0)] {
        let l = page(Some((lon, lat)));
        let Some(Anchored::At(x, y)) = anchored_at(&l, &maps(), marker(&l)) else { panic!("hidden") };
        let back = anchor_at_page(&l, &maps(), 1, (x + 5.0, y + 5.0)).expect("on the frame");
        assert!((back.x - lon).abs() < 1e-4 && (back.y - lat).abs() < 1e-4, "{lon},{lat} -> {back:?}");
    }
    let l = page(None);
    assert!(anchor_at_page(&l, &maps(), 1, (200.0, 50.0)).is_none(), "off the frame's box shows no place");
    assert!(anchor_at_page(&l, &maps(), 99, (50.0, 50.0)).is_none(), "no such frame");
    assert!(anchor_at_page(&l, &[], 1, (50.0, 50.0)).is_none(), "its map isn't there");
    // A place across the antimeridian is reported within a turn.
    let mut l = page(None);
    if let ElementKind::MapFrame { center, .. } = &mut l.element_mut(1).unwrap().kind {
        *center = Coord::new(179.0, 0.0);
    }
    let back = anchor_at_page(&l, &maps(), 1, (10.0 + 70.0 + 5.0, 50.0)).unwrap();
    assert!((-180.0..=180.0).contains(&back.x), "{back:?}");
}

/// A tilted frame's sky shows no place: a point there is none, not the far point the camera falls
/// back to.
#[test]
fn a_point_in_a_tilted_frames_sky_has_no_place() {
    let mut l = page(None);
    let kind = json!({"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 100_000_000.0, "pitch": 85.0}});
    l.element_mut(1).unwrap().kind = serde_json::from_value(kind).unwrap();
    assert!(anchor_at_page(&l, &maps(), 1, (70.0, 10.5)).is_none(), "the top of the frame is sky");
    assert!(anchor_at_page(&l, &maps(), 1, (70.0, 85.0)).is_some(), "the bottom shows ground");
}

/// A point whose place the projection can't hold (past Web Mercator's 85 degrees) is no place to
/// anchor to: the page would hide the element at once.
#[test]
fn a_point_past_what_the_projection_holds_has_no_place() {
    let mut l = page(None);
    let kind = json!({"MapFrame": {"map": "m", "center": {"x": 0, "y": 80}, "scale": 100_000_000.0}});
    l.element_mut(1).unwrap().kind = serde_json::from_value(kind).unwrap();
    let top = anchor_at_page(&l, &maps(), 1, (70.0, 10.5));
    assert!(top.is_none(), "{top:?}: past 85 degrees north");
    let middle = anchor_at_page(&l, &maps(), 1, (70.0, 50.0)).expect("the middle is held");
    assert!((middle.y - 80.0).abs() < 1.0, "{middle:?}");
}

/// Web Mercator holds no latitude past its own edge, whatever the tolerance a projection's inverse
/// is given: the page clamps such an anchor to the edge, away from where it was dropped.
#[test]
fn web_mercators_own_edge_is_the_end_of_its_latitudes() {
    let m = Map::new("m");
    assert!(super::anchor::place_held(&m, Coord::new(0.0, 85.0)));
    assert!(!super::anchor::place_held(&m, Coord::new(0.0, 85.055)), "past 85.0511 there is no Mercator");
    assert!(!super::anchor::place_held(&m, Coord::new(0.0, -85.055)));
}

/// A frame that shows more than one world draws a place once, on the copy nearest its middle: a
/// point on an outer copy would anchor the element to a place the page then shows elsewhere.
#[test]
fn a_point_on_an_outer_world_copy_has_no_place() {
    let mut l = page(None);
    let kind = json!({"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 400_000_000.0}});
    l.element_mut(1).unwrap().kind = serde_json::from_value(kind).unwrap();
    let at = anchor_at_page(&l, &maps(), 1, (70.0, 50.0)).expect("the middle is the nearest copy");
    assert!(at.x.abs() < 1.0, "{at:?}");
    assert!(anchor_at_page(&l, &maps(), 1, (10.5, 50.0)).is_none(), "the left edge shows the world's other copy");
    // And what is held comes back where it was dropped.
    let near = anchor_at_page(&l, &maps(), 1, (50.0, 50.0)).expect("a place near the middle");
    let mut marker = page(Some((near.x, near.y)));
    marker.element_mut(1).unwrap().kind = l.element(1).unwrap().kind.clone();
    let Some(Anchored::At(x, y)) = anchored_at(&marker, &maps(), marker.element(2).unwrap()) else { panic!("not placed") };
    assert!((x + 5.0 - 50.0).abs() < 0.2 && (y + 5.0 - 50.0).abs() < 0.2, "{x}, {y}");
}
