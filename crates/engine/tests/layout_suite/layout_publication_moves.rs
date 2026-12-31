//! A move of the publication's map for the legend's room keeps the extent's drawn size (#3514).

use super::*;
use rustgis_geom::Coord;
use rustgis_map::layout::ElementKind;

/// The centre of the layout's last map frame.
fn frame_centre(s: &Session) -> Coord {
    let l = s.project.layouts.last().unwrap();
    let ElementKind::MapFrame { center, .. } = &l.elements.iter().find(|e| e.name == "Map Frame").unwrap().kind else {
        panic!("no Map Frame")
    };
    *center
}

/// A world extent with a one-column legend asks for the room the map leaves free; on Web Mercator
/// a move toward a pole there drew the extent several times smaller, and said nothing (#3514).
#[test]
fn a_move_for_the_legends_room_does_not_shrink_the_extent_toward_a_pole() {
    for profile in ["a4-portrait", "a5-portrait", "thesis-full"] {
        // Where the extent sits centred (no legend, nothing to move aside), and with the legend.
        let extent = json!([-111.5, -16.6, 146.5, 62.6]);
        let mut centred = world();
        let centred_answer = centred.run("layout.publication", &json!({"profile": profile, "extent": extent, "legend": "none"})).unwrap();
        let mut s = world();
        let answer = s.run("layout.publication", &json!({"profile": profile, "extent": extent, "legend": {"columns": 1}})).unwrap();
        let flat = s.map().flat();
        let at = |lonlat: Coord| flat.ground_per_unit(flat.forward_checked(lonlat).unwrap());
        let stretch = at(frame_centre(&s)) / at(frame_centre(&centred));
        // The legend asked for in one column is laid out in one column, with no move or veil.
        assert_eq!(
            (answer["legendColumns"].as_u64(), answer["veiled"].as_bool(), answer["mapShift"][0].as_f64()),
            (Some(1), Some(false), Some(0.0)),
            "{profile}: {answer}"
        );
        // Not drawn at a smaller scale instead: the same scale as centred.
        assert_eq!(answer["scale"], centred_answer["scale"], "{profile}: {answer}");
        // 0.20 is `MOVE_SIZE_CHANGE` in `cmd/layout/publication/mod.rs`; keep them equal.
        assert!(
            (stretch - 1.0).abs() <= 0.20,
            "{profile}: the frame's centre draws the extent {stretch} times its size, more than 20 % (the search's own zoom-out step, 1.25, as a fraction)"
        );
    }
}
