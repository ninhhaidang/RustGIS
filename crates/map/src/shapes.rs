//! A layer's geometry as a map draws it ([`crate::Layer::projected_in`]), row for row: the
//! layer's own rows, read in place, on a map in the system it holds them in (no copy is made,
//! #2032 C2f), or the copies made for another projection, or thinned for display.

use rustgis_data::{Features, Geometry};
use std::borrow::Cow;

/// A layer's geometry as drawn, row for row ([`crate::Layer::projected_in`]): each row's
/// geometry, `None` for a row without one.
#[derive(Clone, Copy)]
pub enum Shapes<'a> {
    /// The layer's own rows, as they are: on a map in the system the layer holds them in.
    Rows(&'a Features),
    /// Copies made for the map (projected, or thinned for display).
    Copies(&'a [Option<Geometry>]),
    /// Rows taken from several of these, row for row (a frame's merged polygons beside the
    /// layer's own points).
    Refs(&'a [Option<&'a Geometry>]),
}

impl<'a> Shapes<'a> {
    /// No rows.
    pub const EMPTY: Shapes<'static> = Shapes::Copies(&[]);

    /// How many rows.
    pub fn len(self) -> usize {
        match self {
            Shapes::Rows(f) => f.len(),
            Shapes::Copies(c) => c.len(),
            Shapes::Refs(r) => r.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Row `row`'s geometry: `None` past the last row, or for a row without one.
    pub fn get(self, row: usize) -> Option<Cow<'a, Geometry>> {
        match self {
            Shapes::Rows(f) => f.geometry(row),
            Shapes::Copies(c) => c.get(row)?.as_ref().map(Cow::Borrowed),
            Shapes::Refs(r) => r.get(row).copied().flatten().map(Cow::Borrowed),
        }
    }

    /// Each row's geometry, in row order.
    pub fn iter(self) -> Iter<'a> {
        match self {
            Shapes::Rows(f) => Iter::Rows(f, 0..f.len()),
            Shapes::Copies(c) => Iter::Copies(c.iter()),
            Shapes::Refs(r) => Iter::Refs(r.iter()),
        }
    }

    /// The box around row `row`'s vertices, empty past the last row or without a geometry.
    pub fn extent(self, row: usize) -> rustgis_geom::Extent {
        match self {
            Shapes::Rows(f) => f.row(row).map_or(rustgis_geom::Extent::EMPTY, rustgis_data::RowRef::extent),
            Shapes::Copies(c) => c.get(row).and_then(Option::as_ref).map_or(rustgis_geom::Extent::EMPTY, Geometry::extent),
            Shapes::Refs(r) => r.get(row).copied().flatten().map_or(rustgis_geom::Extent::EMPTY, Geometry::extent),
        }
    }

    /// Row `row`'s kind, without building its geometry: `None` past the last row, or for a row
    /// without one.
    pub fn kind(self, row: usize) -> Option<rustgis_data::GeometryType> {
        match self {
            Shapes::Rows(f) => f.row(row)?.kind(),
            Shapes::Copies(c) => c.get(row)?.as_ref().map(Geometry::kind),
            Shapes::Refs(r) => r.get(row).copied().flatten().map(Geometry::kind),
        }
    }

    /// Row `row`'s parts, when it is a line, each a run of its vertices read where they are kept
    /// ([`rustgis_data::RowRef::line_parts`]): `None` past the last row, or for another kind.
    pub fn line_parts(self, row: usize) -> Option<rustgis_data::LineParts<'a>> {
        let parts = |g: &'a Geometry| match g {
            Geometry::Line(parts) => Some(rustgis_data::LineParts::of(parts)),
            _ => None,
        };
        match self {
            Shapes::Rows(f) => f.row(row)?.line_parts(),
            Shapes::Copies(c) => c.get(row)?.as_ref().and_then(parts),
            Shapes::Refs(r) => r.get(row).copied().flatten().and_then(parts),
        }
    }

    /// How many vertices row `row` has ([`crate::lod::vertices`]), without building its
    /// geometry: 0 past the last row, or without a geometry.
    pub fn coord_count(self, row: usize) -> usize {
        match self {
            Shapes::Rows(f) => f.row(row).map_or(0, rustgis_data::RowRef::coord_count),
            Shapes::Copies(c) => c.get(row).and_then(Option::as_ref).map_or(0, crate::lod::vertices),
            Shapes::Refs(r) => r.get(row).copied().flatten().map_or(0, crate::lod::vertices),
        }
    }

    /// How many vertices the rows have ([`crate::lod::vertices`]).
    pub fn vertices(self) -> usize {
        match self {
            Shapes::Rows(f) => f.rows().map(rustgis_data::RowRef::coord_count).sum(),
            Shapes::Copies(c) => c.iter().flatten().map(crate::lod::vertices).sum(),
            Shapes::Refs(r) => r.iter().flatten().map(|g| crate::lod::vertices(g)).sum(),
        }
    }

    /// How many vertices thinning can drop from the rows ([`crate::lod::thinnable`]).
    pub fn thinnable(self) -> usize {
        match self {
            Shapes::Rows(f) => {
                f.rows().filter(|r| r.kind() != Some(rustgis_data::GeometryType::Point)).map(rustgis_data::RowRef::coord_count).sum()
            }
            Shapes::Copies(c) => c.iter().flatten().map(crate::lod::thinnable).sum(),
            Shapes::Refs(r) => r.iter().flatten().map(|g| crate::lod::thinnable(g)).sum(),
        }
    }

    /// Each row's geometry, copied.
    pub fn to_vec(self) -> Vec<Option<Geometry>> {
        self.iter().map(|g| g.map(Cow::into_owned)).collect()
    }

    /// An identity of the geometry these read, for a cache made from it: the layer's geometry
    /// ([`Features::geometry_key`]) or the copies.
    pub fn key(self) -> usize {
        match self {
            Shapes::Rows(f) => f.geometry_key().as_ptr() as usize,
            Shapes::Copies(c) => c.as_ptr() as usize,
            Shapes::Refs(r) => r.as_ptr() as usize,
        }
    }

    /// Whether both are the same geometry, not a copy of it: the same rows or the same copies.
    pub fn same(self, other: Shapes<'_>) -> bool {
        match (self, other) {
            (Shapes::Rows(a), Shapes::Rows(b)) => a.shares_geometry(b),
            (Shapes::Copies(a), Shapes::Copies(b)) => std::ptr::eq(a, b),
            (Shapes::Refs(a), Shapes::Refs(b)) => std::ptr::eq(a, b),
            _ => false,
        }
    }

    /// The copies, when these are copies: `None` for the layer's own rows, or rows taken from
    /// several places.
    pub fn copies(self) -> Option<&'a [Option<Geometry>]> {
        match self {
            Shapes::Rows(_) | Shapes::Refs(_) => None,
            Shapes::Copies(c) => Some(c),
        }
    }
}

impl std::fmt::Debug for Shapes<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

impl PartialEq for Shapes<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl PartialEq<[Option<Geometry>]> for Shapes<'_> {
    fn eq(&self, other: &[Option<Geometry>]) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter().map(|g| g.as_ref().map(Cow::Borrowed)))
    }
}

impl<const N: usize> PartialEq<[Option<Geometry>; N]> for Shapes<'_> {
    fn eq(&self, other: &[Option<Geometry>; N]) -> bool {
        *self == other[..]
    }
}

impl<'a> IntoIterator for Shapes<'a> {
    type Item = Option<Cow<'a, Geometry>>;
    type IntoIter = Iter<'a>;

    fn into_iter(self) -> Iter<'a> {
        self.iter()
    }
}

/// [`Shapes::iter`].
#[derive(Clone)]
pub enum Iter<'a> {
    Rows(&'a Features, std::ops::Range<usize>),
    Copies(std::slice::Iter<'a, Option<Geometry>>),
    Refs(std::slice::Iter<'a, Option<&'a Geometry>>),
}

impl<'a> Iterator for Iter<'a> {
    type Item = Option<Cow<'a, Geometry>>;

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            Iter::Rows(f, rows) => rows.next().map(|row| f.geometry(row)),
            Iter::Copies(c) => c.next().map(|g| g.as_ref().map(Cow::Borrowed)),
            Iter::Refs(r) => r.next().map(|g| g.map(Cow::Borrowed)),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match self {
            Iter::Rows(_, rows) => rows.size_hint(),
            Iter::Copies(c) => c.size_hint(),
            Iter::Refs(r) => r.size_hint(),
        }
    }
}

impl ExactSizeIterator for Iter<'_> {}

impl DoubleEndedIterator for Iter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Iter::Rows(f, rows) => rows.next_back().map(|row| f.geometry(row)),
            Iter::Copies(c) => c.next_back().map(|g| g.as_ref().map(Cow::Borrowed)),
            Iter::Refs(r) => r.next_back().map(|g| g.map(Cow::Borrowed)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::{Coord, Dataset, GeometryType};
    use rustgis_geom::Extent;

    #[test]
    fn rows_copies_and_refs_read_alike() {
        let c = Coord::new;
        let shapes = vec![
            Some(Geometry::Point(c(1.0, 2.0))),
            None,
            Some(Geometry::MultiPoint(vec![c(0.0, 0.0), c(-3.0, 5.0)])),
            Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(2.0, 1.0)], vec![c(4.0, -1.0), c(5.0, 0.0), c(6.0, 6.0)]])),
            Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]]])),
            Some(Geometry::Line(Vec::new())),
        ];
        let mut ds = Dataset::new("t", GeometryType::Polyline, Vec::new());
        for g in &shapes {
            ds.push(g.clone(), Vec::new());
        }
        let refs: Vec<Option<&Geometry>> = shapes.iter().map(Option::as_ref).collect();
        for s in [Shapes::Rows(&ds.features), Shapes::Copies(&shapes), Shapes::Refs(&refs)] {
            assert_eq!(s.len(), shapes.len());
            assert_eq!(s, shapes[..]);
            assert_eq!(
                s.iter().rev().map(|g| g.map(Cow::into_owned)).collect::<Vec<_>>(),
                shapes.iter().rev().cloned().collect::<Vec<_>>()
            );
            for (row, g) in shapes.iter().enumerate() {
                assert_eq!(s.get(row).as_deref(), g.as_ref());
                assert_eq!(s.extent(row), g.as_ref().map_or(Extent::EMPTY, Geometry::extent), "row {row}");
                assert_eq!(s.kind(row), g.as_ref().map(Geometry::kind), "row {row}");
                assert_eq!(s.coord_count(row), g.as_ref().map_or(0, crate::lod::vertices), "row {row}");
                let want = match g {
                    Some(Geometry::Line(p)) => Some(p.iter().map(Vec::as_slice).collect::<Vec<_>>()),
                    _ => None,
                };
                assert_eq!(s.line_parts(row).map(Iterator::collect::<Vec<_>>), want, "row {row}");
            }
            assert_eq!((s.get(shapes.len()), s.extent(shapes.len())), (None, Extent::EMPTY), "past the end");
            assert_eq!((s.kind(shapes.len()), s.coord_count(shapes.len())), (None, 0), "past the end");
            assert_eq!(s.vertices(), shapes.iter().flatten().map(crate::lod::vertices).sum::<usize>());
            assert_eq!(s.thinnable(), shapes.iter().flatten().map(crate::lod::thinnable).sum::<usize>());
            assert!(s.same(s));
        }
        assert!(Shapes::Refs(&refs).copies().is_none());
    }
}
