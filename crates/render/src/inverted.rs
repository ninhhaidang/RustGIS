//! Polygons filled outside ([`rustgis_map::Layer::inverted`], #882 piece 8d): each class's polygons
//! cut out of a frame reaching past the view, the rest drawn with the class's symbol.
//!
//! A class is drawn as one polygon: the frame, then every ring of the class's polygons that reach
//! into it. Polygons fill by the even-odd rule ([`crate::Ctx::polygon_path`]), so what lies inside
//! the frame and outside every polygon is filled, as is a polygon's hole and where two polygons of
//! the class overlap, as QGIS 4.4 draws it without merging; merged first
//! ([`rustgis_map::Layer::merged`]), the rings are the merge's, which don't overlap. The rings are
//! each stroked with the class's outline, so the outlines follow every feature, or the merged
//! edges. The frame's own outline lies past the view.

use rustgis_data::{Coord, Extent, Geometry};

/// What a class's outside fill copies a vertex for: its place.
pub(crate) const BYTES_PER_VERTEX: u64 = 16;

/// What it copies a ring for besides its vertices, counted as vertices: the ring's own list and
/// its allocation's bookkeeping, about 48 bytes.
const VERTICES_PER_RING: usize = 3;

/// Each class's fill outside its polygons, in the order the classes are drawn.
pub(crate) struct Inverted {
    /// A class's polygon: the frame and the class's rings.
    pub(crate) shapes: Vec<Geometry>,
    /// The row each shape is drawn as (one of its class's, for its style), in the classes' order.
    pub(crate) hosts: Vec<usize>,
}

/// The features a class is seen in view by: the layer's own, where `drawn` are the shapes merged
/// from them, whose boxes can span a view none of them is in.
#[derive(Clone, Copy)]
pub(crate) struct Seen<'a> {
    pub(crate) drawn: rustgis_map::Shapes<'a>,
    pub(crate) extents: &'a [Extent],
}

/// How many rows the scans go through between two looks at whether the frame was stopped.
const CANCEL_EVERY: usize = 4096;

/// The classes' fills outside the polygons `drawn` (those of `rows`, with their `extents`), each
/// row in the class `class` gives it: a layer without classes (`classes` false) is filled even
/// where none of its polygons is in `view`, as QGIS fills it; a class of a layer with classes only
/// where one of its polygons is in `view`, asked of the features `seen`. The fill reaches `frame`,
/// past the view; only the polygons reaching into `reach` (between the view and the frame) are cut
/// out of it, the rest lie under the fill out of sight. `Err` with the vertices it would copy for
/// the classes drawn (each ring counted as [`VERTICES_PER_RING`] more) when they are more than
/// `room`. Goes through every row twice, once for the classes in view and once for their
/// polygons, then copies the polygons kept, looking every [`CANCEL_EVERY`] rows in each whether
/// the frame was stopped ([`crate::cancel`]): then it draws nothing.
pub(crate) fn invert(
    drawn: rustgis_map::Shapes<'_>,
    extents: &[Extent],
    seen: Seen<'_>,
    rows: &[bool],
    class: impl Fn(usize) -> Option<usize>,
    classes: bool,
    frame: Extent,
    reach: Extent,
    view: Extent,
    room: usize,
) -> Result<Inverted, usize> {
    struct Class {
        host: usize,
        rows: Vec<usize>,
    }
    let stopped = |r: usize| r.is_multiple_of(CANCEL_EVERY) && crate::cancel::requested();
    let none = || Ok(Inverted { shapes: Vec::new(), hosts: Vec::new() });
    // The classes with one of their features in view, before any is counted: a class out of view
    // takes none of the room.
    let mut shown = std::collections::BTreeSet::<Option<usize>>::new();
    if classes {
        for r in 0..seen.drawn.len() {
            if stopped(r) {
                return none();
            }
            let Some(g) = seen.drawn.get(r).filter(|g| matches!(**g, Geometry::Polygon(_))) else { continue };
            let e = seen.extents.get(r).copied().unwrap_or_else(|| g.extent());
            if rows.get(r) == Some(&true) && e.intersects(&view) {
                shown.insert(class(r));
            }
        }
    }
    // A row's polygons, borrowed where they are kept and built otherwise.
    let polygons = |r: usize| drawn.get(r).filter(|g| matches!(**g, Geometry::Polygon(_)) && rows.get(r) == Some(&true));
    let extent = |r: usize| extents.get(r).copied().unwrap_or_else(|| drawn.extent(r));
    // Classes in their order (a row of no class first, `<all other values>` last).
    let mut by_class = std::collections::BTreeMap::<Option<usize>, Class>::new();
    let mut vertices = 0usize;
    for r in 0..drawn.len() {
        if stopped(r) {
            return none();
        }
        let Some(g) = polygons(r) else { continue };
        let Geometry::Polygon(parts) = &*g else { continue };
        let key = class(r);
        if classes && !shown.contains(&key) {
            continue;
        }
        let c = by_class.entry(key).or_insert(Class { host: r, rows: Vec::new() });
        // A polygon all outside `reach` changes nothing seen.
        if extent(r).intersects(&reach) {
            c.rows.push(r);
            vertices = parts.iter().flatten().fold(vertices, |n, ring| n.saturating_add(ring.len() + VERTICES_PER_RING));
        }
    }
    if vertices > room {
        return Err(vertices);
    }
    let ring = vec![
        Coord::new(frame.min_x, frame.min_y),
        Coord::new(frame.max_x, frame.min_y),
        Coord::new(frame.max_x, frame.max_y),
        Coord::new(frame.min_x, frame.max_y),
        Coord::new(frame.min_x, frame.min_y),
    ];
    let (mut shapes, mut hosts) = (Vec::new(), Vec::new());
    let mut copied = 0usize;
    for c in by_class.into_values() {
        let mut rings = vec![ring.clone()];
        for &r in &c.rows {
            copied += 1;
            if stopped(copied) {
                return none();
            }
            if let Some(Geometry::Polygon(parts)) = polygons(r).as_deref() {
                rings.extend(parts.iter().flatten().cloned());
            }
        }
        shapes.push(Geometry::Polygon(vec![rings]));
        hosts.push(c.host);
    }
    Ok(Inverted { shapes, hosts })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn square(x: f64, y: f64, s: f64) -> Geometry {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x, y),
            Coord::new(x + s, y),
            Coord::new(x + s, y + s),
            Coord::new(x, y + s),
            Coord::new(x, y),
        ]]])
    }

    /// Seen by the polygons drawn themselves, as where the layer doesn't merge.
    fn seen<'a>(drawn: &'a [Option<&'a Geometry>]) -> Seen<'a> {
        Seen { drawn: rustgis_map::Shapes::Refs(drawn), extents: &[] }
    }

    fn rings(g: &Geometry) -> usize {
        match g {
            Geometry::Polygon(p) => p.iter().map(Vec::len).sum(),
            _ => 0,
        }
    }

    #[test]
    fn each_class_in_view_is_one_polygon_drawn_in_the_classes_order() {
        // Rows 0 and 2 of class 1, row 1 of class 0, row 3 of class 2 far from the view.
        let g = [square(0.0, 0.0, 1.0), square(2.0, 0.0, 1.0), square(4.0, 0.0, 1.0), square(100.0, 100.0, 1.0)];
        let drawn: Vec<Option<&Geometry>> = g.iter().map(Some).collect();
        let class = |r: usize| Some([1, 0, 1, 2][r]);
        let (view, frame) = (Extent::new(-1.0, -1.0, 6.0, 2.0), Extent::new(-2.0, -2.0, 7.0, 3.0));
        let inv =
            invert(rustgis_map::Shapes::Refs(&drawn), &[], seen(&drawn), &[true; 4], class, true, frame, frame, view, usize::MAX).unwrap();
        assert_eq!(inv.hosts, [1, 0], "class 0 first, then class 1; class 2 isn't in view");
        assert_eq!(rings(&inv.shapes[0]), 2, "the frame and one ring");
        assert_eq!(rings(&inv.shapes[1]), 3, "the frame and two rings");
    }

    #[test]
    fn a_layer_without_classes_is_filled_with_none_of_its_polygons_in_view() {
        let g = [square(100.0, 100.0, 1.0)];
        let (view, frame) = (Extent::new(0.0, 0.0, 1.0, 1.0), Extent::new(-1.0, -1.0, 2.0, 2.0));
        let inv = invert(
            rustgis_map::Shapes::Refs(&[Some(&g[0])]),
            &[],
            seen(&[Some(&g[0])]),
            &[true],
            |_| None,
            false,
            frame,
            frame,
            view,
            usize::MAX,
        )
        .unwrap();
        assert_eq!((inv.hosts.as_slice(), rings(&inv.shapes[0])), ([0].as_slice(), 1), "the frame alone");
        let inv = invert(
            rustgis_map::Shapes::Refs(&[Some(&g[0])]),
            &[],
            seen(&[Some(&g[0])]),
            &[true],
            |_| Some(0),
            true,
            frame,
            frame,
            view,
            usize::MAX,
        )
        .unwrap();
        assert!(inv.shapes.is_empty(), "a class with none in view isn't drawn");
    }

    #[test]
    fn rings_past_the_room_are_not_copied() {
        let g = [square(0.0, 0.0, 1.0), square(2.0, 0.0, 1.0)];
        let drawn: Vec<Option<&Geometry>> = g.iter().map(Some).collect();
        let e = Extent::new(-1.0, -1.0, 4.0, 2.0);
        // Two rings of five vertices, each counted three more.
        assert_eq!(invert(rustgis_map::Shapes::Refs(&drawn), &[], seen(&drawn), &[true; 2], |_| None, false, e, e, e, 15).err(), Some(16));
        assert!(invert(rustgis_map::Shapes::Refs(&drawn), &[], seen(&drawn), &[true; 2], |_| None, false, e, e, e, 16).is_ok());
        // A row not drawn (filtered out, say) is left out.
        let inv = invert(rustgis_map::Shapes::Refs(&drawn), &[], seen(&drawn), &[true, false], |_| None, false, e, e, e, 8).unwrap();
        assert_eq!(rings(&inv.shapes[0]), 2);
    }

    #[test]
    fn a_class_merged_across_the_view_is_in_view_only_by_one_of_its_features() {
        // Two polygons of one class either side of the view, merged into one shape whose box
        // spans it: not in view. One of them moved into the view: in view.
        let apart = [square(-10.0, 0.0, 1.0), square(10.0, 0.0, 1.0)];
        let merged = Geometry::Polygon(vec![rings_of(&apart[0]), rings_of(&apart[1])]);
        let drawn = [Some(&merged), None];
        let (view, frame) = (Extent::new(0.0, 0.0, 2.0, 2.0), Extent::new(-20.0, -20.0, 22.0, 22.0));
        let features = [Some(&apart[0]), Some(&apart[1])];
        let inv = invert(
            rustgis_map::Shapes::Refs(&drawn),
            &[],
            Seen { drawn: rustgis_map::Shapes::Refs(&features), extents: &[] },
            &[true; 2],
            |_| Some(0),
            true,
            frame,
            frame,
            view,
            usize::MAX,
        )
        .unwrap();
        assert!(inv.shapes.is_empty(), "neither feature is in view");
        let near = [square(0.5, 0.5, 1.0), square(10.0, 0.0, 1.0)];
        let features = [Some(&near[0]), Some(&near[1])];
        let inv = invert(
            rustgis_map::Shapes::Refs(&drawn),
            &[],
            Seen { drawn: rustgis_map::Shapes::Refs(&features), extents: &[] },
            &[true; 2],
            |_| Some(0),
            true,
            frame,
            frame,
            view,
            usize::MAX,
        )
        .unwrap();
        assert_eq!(inv.hosts, [0], "one of them is");
    }

    fn rings_of(g: &Geometry) -> Vec<Vec<Coord>> {
        match g {
            Geometry::Polygon(p) => p.iter().flatten().cloned().collect(),
            _ => Vec::new(),
        }
    }

    #[test]
    fn only_polygons_near_the_view_are_cut_out_and_a_filtered_one_isnt_seen() {
        let g = [square(0.0, 0.0, 1.0), square(5.0, 0.0, 1.0)];
        let drawn: Vec<Option<&Geometry>> = g.iter().map(Some).collect();
        let (view, reach, frame) =
            (Extent::new(0.0, 0.0, 2.0, 2.0), Extent::new(-1.0, -1.0, 3.0, 3.0), Extent::new(-9.0, -9.0, 11.0, 11.0));
        let inv = invert(rustgis_map::Shapes::Refs(&drawn), &[], seen(&drawn), &[true; 2], |_| None, false, frame, reach, view, usize::MAX)
            .unwrap();
        assert_eq!(rings(&inv.shapes[0]), 2, "the frame and the near square; the far one lies under the fill");
        // In view by its extent, but filtered out: its class isn't seen.
        let extents = [g[0].extent(), g[1].extent()];
        let seen = Seen { drawn: rustgis_map::Shapes::Refs(&drawn), extents: &extents };
        let inv =
            invert(rustgis_map::Shapes::Refs(&drawn), &extents, seen, &[false, true], Some, true, frame, reach, view, usize::MAX).unwrap();
        assert!(inv.shapes.is_empty(), "{:?}", inv.hosts);
    }

    #[test]
    fn a_class_out_of_view_takes_none_of_the_room() {
        // Class 0 in view (one ring), class 1 near it but not in view (two rings).
        let g = [square(0.0, 0.0, 1.0), square(3.0, 0.0, 1.0), square(3.0, 2.0, 1.0)];
        let drawn: Vec<Option<&Geometry>> = g.iter().map(Some).collect();
        let class = |r: usize| Some(usize::from(r > 0));
        let (view, reach) = (Extent::new(-0.5, -0.5, 2.0, 2.0), Extent::new(-5.0, -5.0, 9.0, 9.0));
        let inv = invert(rustgis_map::Shapes::Refs(&drawn), &[], seen(&drawn), &[true; 3], class, true, reach, reach, view, 8).unwrap();
        assert_eq!(inv.hosts, [0], "class 1 isn't drawn, nor counted");
    }
}
