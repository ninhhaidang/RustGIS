//! A map frame that leaves out its map's own graticule (#3261).

use super::*;

/// A page with one world frame of a blank map, its graticule `on` (over the layers when `top`),
/// the frame hiding it or not: as drawn, or (`vectors`) as recorded for a PDF and replayed.
fn page(on: bool, hide: bool, (top, vectors): (bool, bool)) -> Pixmap {
    let mut map = Map::new("m");
    (map.basemap, map.graticule, map.graticule_on_top) = (rustgis_map::Basemap::Blank, on, top);
    // The blank basemap's own graticule colour is clear.
    map.graticule_color = Some(Rgba::rgb(255, 0, 0));
    let frame = serde_json::json!({"MapFrame": {"map": "m", "center": {"x": 0, "y": 0}, "scale": 200000000, "hide_graticule": hide}});
    let mut layout = Layout::new("l", 100.0, 100.0);
    layout.add("Map Frame", (5.0, 5.0, 90.0, 90.0), serde_json::from_value(frame).unwrap());
    let mut maps = [map];
    let mut drawn = render(&layout, &mut maps, 96.0, &PageInfo::default()).unwrap();
    if vectors {
        let (drawing, _) = render_drawing(&layout, &mut maps, 96.0, &PageInfo::default()).unwrap();
        let (_, _, items) = drawing.finish();
        drawn.fill(tiny_skia::Color::TRANSPARENT);
        crate::vector::replay(&items, &mut drawn, Transform::identity());
    }
    assert_eq!(maps[0].graticule, on, "the map is left as it was");
    drawn
}

#[test]
fn a_frame_that_hides_the_graticule_draws_as_a_map_without_one() {
    for how in [(false, false), (true, false), (false, true), (true, true)] {
        let without = page(false, false, how);
        assert!(page(true, false, how).data() != without.data(), "the graticule shows: {how:?}");
        assert!(page(true, true, how).data() == without.data(), "and is left out: {how:?}");
    }
}
