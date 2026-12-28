//! A geometry as an edit works on it: each vertex with its height (Z) and measure (M) in it
//! ([`GeometryZ`]), so an edit that reorders, adds or removes vertices takes them along (#726).
//!
//! A layer doesn't store this form: a row keeps its places in x and y and its heights and
//! measures beside them ([`Shape`]). An edit takes a row's shape as a [`GeometryZ`], changes
//! it, and gives the row the [`Shape`] it makes.

use crate::geometry::{Vertex, delete_on, move_on, open_len};
use crate::{Coord, Geometry, GeometryType, Shape, VertexId, Zm, ZmError};

/// A vertex with its height and measure. Either is NaN when the vertex, or its whole geometry,
/// has none.
#[derive(Clone, Copy, Debug)]
pub struct CoordZ {
    pub x: f64,
    pub y: f64,
    pub z: f64,
    pub m: f64,
}

impl Vertex for CoordZ {
    fn place(&self) -> Coord {
        Coord::new(self.x, self.y)
    }

    fn put(&mut self, at: Coord) {
        (self.x, self.y) = (at.x, at.y);
    }
}

/// The vertices of a [`GeometryZ`], nested as a [`Geometry`]'s are.
#[derive(Clone, Debug)]
enum Paths {
    Point(CoordZ),
    MultiPoint(Vec<CoordZ>),
    Line(Vec<Vec<CoordZ>>),
    Polygon(Vec<Vec<Vec<CoordZ>>>),
}

/// A [`Shape`] with each vertex's height and measure in the vertex, for an edit of its
/// vertices: one that reverses, moves, inserts or deletes them here can't leave a height with
/// another vertex. One made of a shape in x and y alone has neither, and makes such a shape
/// again, so an edit is written once for rows with heights and rows without.
#[derive(Clone, Debug)]
pub struct GeometryZ {
    paths: Paths,
    has_z: bool,
    has_m: bool,
}

/// What [`GeometryZ::insert_vertex`] gave the vertex it inserted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Inserted {
    /// A height or a measure was worked out along the edge, between different values at its
    /// ends: no source gave it.
    pub interpolated: bool,
    /// The geometry has heights or measures and the vertex was left without one (NaN): an end
    /// of its edge has none, or it lies past the end of a line.
    pub missing: bool,
}

impl GeometryZ {
    /// `shape`, each vertex with the height and measure the shape has for it.
    pub fn of(shape: &Shape) -> GeometryZ {
        let zm = shape.zm();
        let (z, m) = (zm.and_then(Zm::z), zm.and_then(Zm::m));
        let mut at = 0usize;
        let mut next = |c: &Coord| {
            let value = |values: Option<&[f64]>| values.and_then(|v| v.get(at)).copied().unwrap_or(f64::NAN);
            let vertex = CoordZ { x: c.x, y: c.y, z: value(z), m: value(m) };
            at += 1;
            vertex
        };
        let paths = match shape.geometry() {
            Geometry::Point(c) => Paths::Point(next(c)),
            Geometry::MultiPoint(points) => Paths::MultiPoint(points.iter().map(&mut next).collect()),
            Geometry::Line(parts) => Paths::Line(parts.iter().map(|p| p.iter().map(&mut next).collect()).collect()),
            Geometry::Polygon(polys) => {
                Paths::Polygon(polys.iter().map(|rings| rings.iter().map(|r| r.iter().map(&mut next).collect()).collect()).collect())
            }
        };
        GeometryZ { paths, has_z: z.is_some(), has_m: m.is_some() }
    }

    /// Whether its vertices have heights.
    pub fn has_z(&self) -> bool {
        self.has_z
    }

    /// Whether its vertices have measures.
    pub fn has_m(&self) -> bool {
        self.has_m
    }

    /// Calls `f` with every vertex, in the order [`Geometry::for_each_coord`] visits them.
    pub fn for_each_coord(&self, mut f: impl FnMut(CoordZ)) {
        match &self.paths {
            Paths::Point(c) => f(*c),
            Paths::MultiPoint(points) => points.iter().copied().for_each(f),
            Paths::Line(parts) => parts.iter().flatten().copied().for_each(f),
            Paths::Polygon(polys) => polys.iter().flatten().flatten().copied().for_each(f),
        }
    }

    /// Its places in x and y.
    pub fn geometry(&self) -> Geometry {
        let xy = |path: &Vec<CoordZ>| path.iter().map(Vertex::place).collect::<Vec<Coord>>();
        match &self.paths {
            Paths::Point(c) => Geometry::Point(c.place()),
            Paths::MultiPoint(points) => Geometry::MultiPoint(xy(points)),
            Paths::Line(parts) => Geometry::Line(parts.iter().map(xy).collect()),
            Paths::Polygon(polys) => Geometry::Polygon(polys.iter().map(|rings| rings.iter().map(xy).collect()).collect()),
        }
    }

    /// The shape a row stores of it: its places in x and y, with the heights and measures of
    /// its vertices when it has them.
    pub fn into_shape(self) -> Result<Shape, ZmError> {
        let geometry = self.geometry();
        if !self.has_z && !self.has_m {
            return Ok(Shape::flat(geometry));
        }
        let (mut z, mut m) = (Vec::new(), Vec::new());
        self.for_each_coord(|c| {
            if self.has_z {
                z.push(c.z);
            }
            if self.has_m {
                m.push(c.m);
            }
        });
        Shape::with_zm(geometry, Zm::new(self.has_z.then_some(z), self.has_m.then_some(m))?)
    }

    /// Its vertices at the places of `geometry`, each keeping its height and measure: for an
    /// edit that works on the places in another coordinate system and writes them back. `None`
    /// when `geometry` is of another kind or has another number of vertices in a part or ring:
    /// its vertices aren't these moved.
    pub fn placed(mut self, geometry: &Geometry) -> Option<GeometryZ> {
        fn path(into: &mut [CoordZ], from: &[Coord]) -> Option<()> {
            if into.len() != from.len() {
                return None;
            }
            into.iter_mut().zip(from).for_each(|(v, c)| v.put(*c));
            Some(())
        }
        fn paths(into: &mut [Vec<CoordZ>], from: &[Vec<Coord>]) -> Option<()> {
            if into.len() != from.len() {
                return None;
            }
            into.iter_mut().zip(from).try_for_each(|(v, c)| path(v, c))
        }
        match (&mut self.paths, geometry) {
            (Paths::Point(v), Geometry::Point(c)) => v.put(*c),
            (Paths::MultiPoint(v), Geometry::MultiPoint(c)) => path(v, c)?,
            (Paths::Line(v), Geometry::Line(c)) => paths(v, c)?,
            (Paths::Polygon(v), Geometry::Polygon(c)) => {
                if v.len() != c.len() {
                    return None;
                }
                v.iter_mut().zip(c).try_for_each(|(v, c)| paths(v, c))?;
            }
            _ => return None,
        }
        Some(self)
    }

    /// A line with its parts and the vertices of each in the opposite order, every vertex
    /// keeping its height and measure; `None` for a geometry that isn't a line.
    pub fn reversed(mut self) -> Option<GeometryZ> {
        let Paths::Line(parts) = &mut self.paths else { return None };
        parts.reverse();
        parts.iter_mut().for_each(|part| part.reverse());
        Some(self)
    }

    /// A line cut in two at `at`, on the edge after `after`: the parts up to there, and those from
    /// there on, each vertex keeping its height and measure. Both pieces have the vertex at `at`,
    /// interpolated along the edge at `along` (0 at `after`, 1 at the next vertex), or where `at`
    /// lies along it in x and y when `along` is `None`. With `vertex`, the cut is at that vertex of
    /// the part instead, and nothing is worked out. `None` for a geometry that isn't a line, that has
    /// no such edge or vertex, or at a part's first or last vertex, which leaves nothing to cut.
    pub fn cut_line(
        self,
        after: VertexId,
        at: Coord,
        along: Option<f64>,
        vertex: Option<usize>,
    ) -> Option<(GeometryZ, GeometryZ, Inserted)> {
        let Paths::Line(parts) = &self.paths else { return None };
        let part = parts.get(after.part).filter(|_| after.ring == 0)?;
        let (whole, cut, given) = match vertex {
            Some(vertex) => {
                if vertex == 0 || vertex.saturating_add(1) >= part.len() {
                    return None;
                }
                (self, vertex, Inserted { interpolated: false, missing: false })
            }
            None => {
                if after.index.saturating_add(1) >= part.len() {
                    return None;
                }
                let (whole, given) = self.insert_at(after, at, along)?;
                (whole, after.index + 1, given)
            }
        };
        let (has_z, has_m) = (whole.has_z, whole.has_m);
        let Paths::Line(mut first) = whole.paths else { return None };
        let mut second = first.split_off(after.part);
        let part = second.first_mut()?;
        let at = *part.get(cut)?;
        // The vertex isn't repeated: one at its place with its own height and measure is the same.
        let bits = |c: &CoordZ| [c.z.to_bits(), c.m.to_bits()];
        let same = |c: &CoordZ| c.place() == at.place() && bits(c) == bits(&at);
        let mut rest = vec![at];
        rest.extend(part.iter().skip(cut + 1).copied().skip_while(same));
        part.truncate(cut + 1);
        first.push(std::mem::replace(part, rest));
        let line = |parts| GeometryZ { paths: Paths::Line(parts), has_z, has_m };
        Some((line(first), line(second), given))
    }

    /// Its parts as geometries of their own, in order, each vertex keeping its height and measure.
    pub fn into_parts(self) -> Vec<GeometryZ> {
        let GeometryZ { paths, has_z, has_m } = self;
        let own = |paths| GeometryZ { paths, has_z, has_m };
        match paths {
            Paths::Point(_) => vec![own(paths)],
            Paths::MultiPoint(points) => points.into_iter().map(|c| own(Paths::Point(c))).collect(),
            Paths::Line(parts) => parts.into_iter().map(|p| own(Paths::Line(vec![p]))).collect(),
            Paths::Polygon(polys) => polys.into_iter().map(|p| own(Paths::Polygon(vec![p]))).collect(),
        }
    }

    fn kind(&self) -> GeometryType {
        match self.paths {
            Paths::Point(_) | Paths::MultiPoint(_) => GeometryType::Point,
            Paths::Line(_) => GeometryType::Polyline,
            Paths::Polygon(_) => GeometryType::Polygon,
        }
    }

    /// The path a vertex lies on, mutably, and whether it is a polygon ring: the paths
    /// [`Geometry`] numbers the same way.
    fn path_mut(&mut self, part: usize, ring: usize) -> Option<(&mut Vec<CoordZ>, bool)> {
        match &mut self.paths {
            Paths::Point(_) => None,
            Paths::MultiPoint(v) => (part == 0 && ring == 0).then_some((v, false)),
            Paths::Line(parts) => parts.get_mut(part).filter(|_| ring == 0).map(|p| (p, false)),
            Paths::Polygon(polys) => polys.get_mut(part).and_then(|rings| rings.get_mut(ring)).map(|r| (r, true)),
        }
    }

    /// A copy with a vertex moved to `c`, keeping its height and measure (a ring's closing point
    /// goes with its first vertex), as [`Geometry::move_vertex`] moves it.
    pub fn move_vertex(&self, v: VertexId, c: Coord) -> Option<GeometryZ> {
        let mut g = self.clone();
        if let Paths::Point(p) = &mut g.paths {
            if v != VertexId::new(0, 0, 0) {
                return None;
            }
            p.put(c);
            return Some(g);
        }
        let (path, ring) = g.path_mut(v.part, v.ring)?;
        move_on(path, ring, v.index, c)?;
        Some(g)
    }

    /// A copy with a vertex at `c` inserted after `after`, on the edge it starts (lines and
    /// polygons only), as [`Geometry::insert_vertex`] inserts it, and what the vertex was given.
    /// Its height, and its measure, is the one both ends of the edge have, or between two that
    /// differ the value as far along as `c` lies along the edge in x and y; it has none (NaN)
    /// when an end has none or the vertex follows a line's last. (At an end of the edge it has
    /// that end's value, whatever the other's.)
    pub fn insert_vertex(&self, after: VertexId, c: Coord) -> Option<(GeometryZ, Inserted)> {
        self.clone().insert_at(after, c, None)
    }

    /// [`GeometryZ::insert_vertex`] in place, `along` of the way along the edge where that is known.
    fn insert_at(mut self, after: VertexId, c: Coord, along: Option<f64>) -> Option<(GeometryZ, Inserted)> {
        if self.kind() == GeometryType::Point {
            return None;
        }
        let (has_z, has_m) = (self.has_z, self.has_m);
        let (path, ring) = self.path_mut(after.part, after.ring)?;
        if after.index >= open_len(path, ring) {
            return None;
        }
        let from = *path.get(after.index)?;
        // The edge's other end: the next vertex, or for the last vertex of a ring that doesn't
        // repeat its first, that first, where the ring's last edge comes back to.
        let to = path.get(after.index + 1).or_else(|| path.first().filter(|_| ring)).copied();
        let mut given = Inserted { interpolated: false, missing: false };
        let mut interp = |has: bool, a: f64, b: Option<f64>| {
            if !has {
                return f64::NAN;
            }
            let value = match b {
                Some(b) if a.to_bits() == b.to_bits() => a,
                Some(b) => {
                    let t = along
                        .filter(|t| t.is_finite())
                        .map_or_else(|| fraction(from.place(), to.map_or(from.place(), |to| to.place()), c), |t| t.clamp(0.0, 1.0));
                    // Each end weighted, so two ends far apart never overflow between them; an
                    // end's own value at that end. NaN when an end has none.
                    let value = if t <= 0.0 {
                        a
                    } else if t >= 1.0 {
                        b
                    } else {
                        a * (1.0 - t) + b * t
                    };
                    given.interpolated |= value.is_finite();
                    value
                }
                None => f64::NAN,
            };
            given.missing |= value.is_nan();
            value
        };
        let vertex = CoordZ { x: c.x, y: c.y, z: interp(has_z, from.z, to.map(|to| to.z)), m: interp(has_m, from.m, to.map(|to| to.m)) };
        path.insert(after.index + 1, vertex);
        Some((self, given))
    }

    /// A copy without a vertex, refused as [`Geometry::delete_vertex`] refuses. The other
    /// vertices keep their heights and measures.
    pub fn delete_vertex(&self, v: VertexId) -> Result<GeometryZ, &'static str> {
        let mut g = self.clone();
        let kind = g.kind();
        let multi = matches!(g.paths, Paths::MultiPoint(_));
        let Some((path, ring)) = g.path_mut(v.part, v.ring) else {
            return Err(if matches!(g.paths, Paths::Point(_)) && v == VertexId::new(0, 0, 0) {
                "a point has only one vertex"
            } else {
                "no such vertex"
            });
        };
        delete_on(path, ring, v.index, kind, multi)?;
        Ok(g)
    }
}

/// How far along the edge from `a` to `b` the place nearest `c` on it lies, from 0 at `a` to 1 at
/// `b`; 0 for an edge without length or a place that isn't a number.
fn fraction(a: Coord, b: Coord, c: Coord) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = ((c.x - a.x) * dx + (c.y - a.y) * dy) / len2;
    if len2 > 0.0 && t.is_finite() { t.clamp(0.0, 1.0) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(x: f64, y: f64) -> Coord {
        Coord::new(x, y)
    }

    fn tall(geometry: Geometry, z: &[f64], m: Option<&[f64]>) -> Shape {
        Shape::with_zm(geometry, Zm::new(Some(z.to_vec()), m.map(<[f64]>::to_vec)).unwrap()).unwrap()
    }

    fn z_of(shape: &Shape) -> Vec<f64> {
        shape.zm().and_then(Zm::z).unwrap().to_vec()
    }

    fn square() -> Geometry {
        Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(4.0, 0.0), c(4.0, 4.0), c(0.0, 4.0), c(0.0, 0.0)]]])
    }

    #[test]
    fn a_shape_comes_back_as_it_went_in() {
        let line = tall(
            Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)], vec![c(5.0, 5.0), c(6.0, 5.0), c(7.0, 5.0)]]),
            &[1.0, f64::NAN, 3.0, 0.0, -0.0],
            Some(&[10.0, 11.0, 12.0, 13.0, 14.0]),
        );
        assert_eq!(GeometryZ::of(&line).into_shape().unwrap(), line);
        let point = Shape::with_zm(Geometry::Point(c(2.0, 3.0)), Zm::new(None, Some(vec![7.5])).unwrap()).unwrap();
        let back = GeometryZ::of(&point).into_shape().unwrap();
        assert_eq!(back, point);
        assert!(back.zm().unwrap().z().is_none(), "a measure isn't read back as a height");
        // In x and y alone it has neither, and stays so.
        let flat = Shape::flat(square());
        let z = GeometryZ::of(&flat);
        assert!(!z.has_z() && !z.has_m());
        assert_eq!(z.into_shape().unwrap(), flat);
    }

    /// The borehole of #726: two vertices at one place in x and y, told apart only by height.
    #[test]
    fn a_reversed_line_takes_each_height_with_its_vertex() {
        let hole = tall(Geometry::Line(vec![vec![c(1.0, 1.0), c(1.0, 1.0), c(2.0, 1.0)]]), &[100.0, 40.0, 35.0], Some(&[0.0, 60.0, 61.0]));
        let reversed = GeometryZ::of(&hole).reversed().unwrap().into_shape().unwrap();
        assert_eq!(reversed.geometry(), &Geometry::Line(vec![vec![c(2.0, 1.0), c(1.0, 1.0), c(1.0, 1.0)]]));
        assert_eq!(z_of(&reversed), [35.0, 40.0, 100.0]);
        assert_eq!(reversed.zm().unwrap().m().unwrap(), [61.0, 60.0, 0.0]);
        // Parts change places too, as Flip Line turns a line of several.
        let two = tall(
            Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)], vec![c(5.0, 5.0), c(6.0, 5.0), c(7.0, 5.0)]]),
            &[1.0, 2.0, 3.0, 4.0, 5.0],
            None,
        );
        let reversed = GeometryZ::of(&two).reversed().unwrap().into_shape().unwrap();
        assert_eq!(reversed.geometry(), &Geometry::Line(vec![vec![c(7.0, 5.0), c(6.0, 5.0), c(5.0, 5.0)], vec![c(1.0, 0.0), c(0.0, 0.0)]]));
        assert_eq!(z_of(&reversed), [5.0, 4.0, 3.0, 2.0, 1.0]);
        assert!(GeometryZ::of(&Shape::flat(square())).reversed().is_none(), "only a line is reversed");
    }

    #[test]
    fn a_cut_line_keeps_each_height_and_both_pieces_have_the_cuts() {
        let parts = vec![vec![c(9.0, 9.0), c(8.0, 9.0)], vec![c(0.0, 0.0), c(10.0, 0.0), c(10.0, 10.0)], vec![c(5.0, 5.0), c(6.0, 5.0)]];
        let line = tall(
            Geometry::Line(parts.clone()),
            &[1.0, 2.0, 100.0, 200.0, 300.0, 7.0, 8.0],
            Some(&[0.0, 1.0, 2.0, 12.0, f64::NAN, 30.0, 31.0]),
        );
        let z = GeometryZ::of(&line);
        let shapes = |(a, b, given): (GeometryZ, GeometryZ, Inserted)| (a.into_shape().unwrap(), b.into_shape().unwrap(), given);
        let m_of = |shape: &Shape| shape.zm().and_then(Zm::m).unwrap().to_vec();
        let (a, b, given) = shapes(z.clone().cut_line(VertexId::new(1, 0, 0), c(2.5, 0.0), None, None).unwrap());
        assert_eq!(a.geometry(), &Geometry::Line(vec![parts[0].clone(), vec![c(0.0, 0.0), c(2.5, 0.0)]]));
        assert_eq!(b.geometry(), &Geometry::Line(vec![vec![c(2.5, 0.0), c(10.0, 0.0), c(10.0, 10.0)], parts[2].clone()]));
        assert_eq!((z_of(&a), z_of(&b)), (vec![1.0, 2.0, 100.0, 125.0], vec![125.0, 200.0, 300.0, 7.0, 8.0]));
        assert_eq!(m_of(&a), [0.0, 1.0, 2.0, 4.5]);
        assert_eq!(m_of(&b)[..2], [4.5, 12.0]);
        assert_eq!(given, Inserted { interpolated: true, missing: false });
        // Explicit edge fraction overrides Euclidean xy ratio (e.g. Web Mercator midpoint).
        let (a, b, given) = shapes(z.clone().cut_line(VertexId::new(1, 0, 0), c(2.5, 0.0), Some(0.5), None).unwrap());
        assert_eq!((z_of(&a), z_of(&b)), (vec![1.0, 2.0, 100.0, 150.0], vec![150.0, 200.0, 300.0, 7.0, 8.0]));
        assert_eq!(given, Inserted { interpolated: true, missing: false });
        // At a vertex both have its own.
        let (a, b, given) = shapes(z.clone().cut_line(VertexId::new(1, 0, 0), c(10.0, 0.0), None, Some(1)).unwrap());
        assert_eq!((z_of(&a), z_of(&b)), (vec![1.0, 2.0, 100.0, 200.0], vec![200.0, 300.0, 7.0, 8.0]));
        assert_eq!(given, Inserted { interpolated: false, missing: false });
        // Beside a vertex without a measure the cut has none.
        let (a, _, given) = shapes(z.clone().cut_line(VertexId::new(1, 0, 1), c(10.0, 5.0), None, None).unwrap());
        assert!(z_of(&a)[4] == 250.0 && m_of(&a)[4].is_nan());
        assert_eq!(given, Inserted { interpolated: true, missing: true });
        // A vertex straight above another isn't the same one; one repeated outright is.
        let well = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 0.0), c(1.0, 0.0), c(2.0, 0.0)]]);
        let (_, b, _) = shapes(
            GeometryZ::of(&tall(well, &[0.0, 5.0, 5.0, 40.0, 41.0], None))
                .cut_line(VertexId::new(0, 0, 0), c(1.0, 0.0), None, Some(1))
                .unwrap(),
        );
        assert_eq!(z_of(&b), [5.0, 40.0, 41.0]);
        assert!(z.clone().cut_line(VertexId::new(3, 0, 0), c(0.0, 0.0), None, None).is_none());
        assert!(z.clone().cut_line(VertexId::new(3, 0, 0), c(0.0, 0.0), None, Some(0)).is_none());
        assert!(z.clone().cut_line(VertexId::new(1, 0, 0), c(0.0, 0.0), None, Some(9)).is_none());
        assert!(z.clone().cut_line(VertexId::new(1, 0, 2), c(10.0, 12.0), None, None).is_none(), "no edge after the last vertex");
        for end in [0, 2, usize::MAX] {
            assert!(z.clone().cut_line(VertexId::new(1, 0, 0), c(0.0, 0.0), None, Some(end)).is_none(), "nothing to cut at {end}");
        }
        assert!(z.clone().cut_line(VertexId::new(1, 1, 0), c(10.0, 0.0), None, Some(1)).is_none(), "lines have only ring 0");
        assert!(GeometryZ::of(&Shape::flat(square())).cut_line(VertexId::new(0, 0, 0), c(1.0, 0.0), None, None).is_none(), "only a line");
    }

    #[test]
    fn exploded_parts_keep_their_heights() {
        let (a, b) = (vec![c(0.0, 0.0), c(1.0, 0.0)], vec![c(5.0, 5.0), c(6.0, 5.0), c(7.0, 5.0)]);
        let line = |path: &[Coord], z: &[f64], m: Option<&[f64]>| tall(Geometry::Line(vec![path.to_vec()]), z, m);
        let both = tall(Geometry::Line(vec![a.clone(), b.clone()]), &[1.0, 2.0, 3.0, 4.0, 5.0], None);
        let parts: Vec<Shape> = GeometryZ::of(&both).into_parts().into_iter().map(|g| g.into_shape().unwrap()).collect();
        assert_eq!(parts, [line(&a, &[1.0, 2.0], None), line(&b, &[3.0, 4.0, 5.0], None)]);
    }

    #[test]
    fn a_moved_vertex_keeps_its_height_and_a_rings_first_takes_its_closing_point() {
        let ring = tall(square(), &[1.0, 2.0, 3.0, 4.0, 1.0], None);
        let z = GeometryZ::of(&ring);
        let moved = z.move_vertex(VertexId::new(0, 0, 0), c(-1.0, -1.0)).unwrap().into_shape().unwrap();
        assert_eq!(moved.geometry(), &square().move_vertex(VertexId::new(0, 0, 0), c(-1.0, -1.0)).unwrap());
        assert_eq!(z_of(&moved), [1.0, 2.0, 3.0, 4.0, 1.0]);
        // The closing point is no vertex of its own, here as in x and y.
        assert!(z.move_vertex(VertexId::new(0, 0, 4), c(9.0, 9.0)).is_none());
        assert!(z.move_vertex(VertexId::new(0, 1, 0), c(9.0, 9.0)).is_none());
        let point = GeometryZ::of(&tall(Geometry::Point(c(0.0, 0.0)), &[8.0], None));
        assert_eq!(z_of(&point.move_vertex(VertexId::new(0, 0, 0), c(3.0, 3.0)).unwrap().into_shape().unwrap()), [8.0]);
        assert!(point.move_vertex(VertexId::new(0, 0, 1), c(3.0, 3.0)).is_none());
    }

    #[test]
    fn an_inserted_vertex_gets_the_height_along_its_edge_and_says_so() {
        let line = tall(
            Geometry::Line(vec![vec![c(0.0, 0.0), c(10.0, 0.0), c(10.0, 10.0)]]),
            &[100.0, 200.0, 200.0],
            Some(&[0.0, 10.0, f64::NAN]),
        );
        let z = GeometryZ::of(&line);
        // A quarter of the way along the first edge, a little off it.
        let (g, given) = z.insert_vertex(VertexId::new(0, 0, 0), c(2.5, 1.0)).unwrap();
        let shape = g.into_shape().unwrap();
        assert_eq!(shape.geometry(), &line.geometry().insert_vertex(VertexId::new(0, 0, 0), c(2.5, 1.0)).unwrap());
        assert_eq!(z_of(&shape), [100.0, 125.0, 200.0, 200.0]);
        assert_eq!(&shape.zm().unwrap().m().unwrap()[..3], [0.0, 2.5, 10.0]);
        assert_eq!(given, Inserted { interpolated: true, missing: false });
        // Between two ends of one height nothing is worked out; an end without a measure gives none.
        let (g, given) = z.insert_vertex(VertexId::new(0, 0, 1), c(10.0, 5.0)).unwrap();
        let shape = g.into_shape().unwrap();
        assert_eq!(z_of(&shape), [100.0, 200.0, 200.0, 200.0]);
        assert!(shape.zm().unwrap().m().unwrap()[2].is_nan());
        assert_eq!(given, Inserted { interpolated: false, missing: true });
        // Past the line's last vertex there is no edge to lie on: no height is made up.
        let (g, given) = z.insert_vertex(VertexId::new(0, 0, 2), c(10.0, 20.0)).unwrap();
        assert!(z_of(&g.into_shape().unwrap())[3].is_nan());
        assert_eq!(given, Inserted { interpolated: false, missing: true });
        assert!(z.insert_vertex(VertexId::new(0, 0, 3), c(0.0, 0.0)).is_none());
        // A ring's last edge comes back to its first vertex, whose height its closing point has.
        let ring = GeometryZ::of(&tall(square(), &[0.0, 2.0, 3.0, 8.0, 0.0], None));
        let (g, given) = ring.insert_vertex(VertexId::new(0, 0, 3), c(0.0, 1.0)).unwrap();
        assert_eq!(z_of(&g.into_shape().unwrap()), [0.0, 2.0, 3.0, 8.0, 2.0, 0.0]);
        assert!(given.interpolated && !given.missing);
        // In x and y alone nothing is given and nothing is missing.
        let (g, given) = GeometryZ::of(&Shape::flat(square())).insert_vertex(VertexId::new(0, 0, 0), c(2.0, 0.0)).unwrap();
        assert_eq!(given, Inserted { interpolated: false, missing: false });
        assert!(g.into_shape().unwrap().zm().is_none());
        // Two ends as far apart as numbers go still have a value between them, and their own at
        // each end.
        let far = GeometryZ::of(&tall(Geometry::Line(vec![vec![c(0.0, 0.0), c(2.0, 0.0)]]), &[-f64::MAX, f64::MAX], None));
        for (x, z) in [(0.0, -f64::MAX), (1.0, 0.0), (2.0, f64::MAX)] {
            let (g, given) = far.insert_vertex(VertexId::new(0, 0, 0), c(x, 0.0)).unwrap();
            assert_eq!(z_of(&g.into_shape().unwrap())[1], z, "at {x}");
            assert_eq!(given, Inserted { interpolated: true, missing: false });
        }
        // A ring that doesn't repeat its first vertex still has its last edge, back to the first.
        let open = Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(4.0, 0.0), c(4.0, 4.0), c(0.0, 4.0)]]]);
        let (g, given) =
            GeometryZ::of(&tall(open, &[0.0, 2.0, 3.0, 8.0], None)).insert_vertex(VertexId::new(0, 0, 3), c(0.0, 1.0)).unwrap();
        assert_eq!(z_of(&g.into_shape().unwrap()), [0.0, 2.0, 3.0, 8.0, 2.0]);
        assert_eq!(given, Inserted { interpolated: true, missing: false });
    }

    #[test]
    fn a_deleted_vertex_takes_its_height_and_a_ring_closes_on_its_new_first() {
        let ring = tall(square(), &[1.0, 2.0, 3.0, 4.0, 1.0], None);
        let z = GeometryZ::of(&ring);
        let cut = z.delete_vertex(VertexId::new(0, 0, 0)).unwrap().into_shape().unwrap();
        assert_eq!(cut.geometry(), &square().delete_vertex(VertexId::new(0, 0, 0)).unwrap());
        assert_eq!(z_of(&cut), [2.0, 3.0, 4.0, 2.0]);
        let cut = z.delete_vertex(VertexId::new(0, 0, 2)).unwrap().into_shape().unwrap();
        assert_eq!(z_of(&cut), [1.0, 2.0, 4.0, 1.0]);
        // Refused as in x and y.
        let triangle = Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(4.0, 0.0), c(4.0, 4.0), c(0.0, 0.0)]]]);
        let refused = GeometryZ::of(&tall(triangle.clone(), &[1.0, 2.0, 3.0, 1.0], None)).delete_vertex(VertexId::new(0, 0, 1));
        assert_eq!(refused.err(), triangle.delete_vertex(VertexId::new(0, 0, 1)).err());
        let point = Geometry::Point(c(0.0, 0.0));
        let refused = GeometryZ::of(&tall(point.clone(), &[1.0], None)).delete_vertex(VertexId::new(0, 0, 0));
        assert_eq!(refused.err(), point.delete_vertex(VertexId::new(0, 0, 0)).err());
        assert_eq!(z.delete_vertex(VertexId::new(0, 0, 4)).err(), square().delete_vertex(VertexId::new(0, 0, 4)).err());
    }

    #[test]
    fn places_from_another_system_go_back_on_the_same_vertices_only() {
        let line = tall(Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)], vec![c(5.0, 5.0), c(6.0, 5.0)]]), &[1.0, 2.0, 3.0, 4.0], None);
        let there = Geometry::Line(vec![vec![c(100.0, 0.0), c(101.0, 0.0)], vec![c(105.0, 5.0), c(106.0, 5.0)]]);
        let placed = GeometryZ::of(&line).placed(&there).unwrap().into_shape().unwrap();
        assert_eq!(placed.geometry(), &there);
        assert_eq!(z_of(&placed), [1.0, 2.0, 3.0, 4.0]);
        // The same four vertices laid out otherwise, or as another kind, aren't these moved.
        let other = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(5.0, 5.0)], vec![c(6.0, 5.0)]]);
        assert!(GeometryZ::of(&line).placed(&other).is_none());
        assert!(GeometryZ::of(&line).placed(&Geometry::MultiPoint(vec![c(0.0, 0.0); 4])).is_none());
        assert!(GeometryZ::of(&line).placed(&Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0)]])).is_none());
    }
}
