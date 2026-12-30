//! A column chunk's geometry, kept flat (#3903): the vertices of all its rows in one buffer, where
//! each ring, polygon and row ends in offsets beside it, and a kind byte a row. A row's heights and
//! measures (#726), when it has them, are arrays beside the vertices; a chunk without any keeps none.
//!
//! A row's [`Shape`] is built from these when asked for ([`Shapes::shape`]) and written back whole
//! ([`Shapes::replace`]), so the write rules of [`Shape`] stay the only way in.

use crate::shape::{Shape, Zm};
use crate::{Coord, Geometry};
use std::collections::TryReserveError;
use std::convert::Infallible;
use std::ops::Range;

/// A row's kind, in the low bits of its byte.
const NONE: u8 = 0;
const POINT: u8 = 1;
const POINTS: u8 = 2;
const LINE: u8 = 3;
const POLYGON: u8 = 4;
/// A row kept whole in [`Shapes::spilled`]: one of [`WHOLE_VERTICES`] or more, or one whose
/// offsets would pass what a `u32` holds.
const SPILLED: u8 = 5;
const KIND: u8 = 7;
/// The row has heights, or measures: one per vertex in `z` or `m`.
const HAS_Z: u8 = 8;
const HAS_M: u8 = 16;

/// A row of this many vertices or more (a MiB of them) is kept whole, as it was given: reading it
/// borrows it, so no reader copies more than a MiB of a row it only looks at.
const WHOLE_VERTICES: usize = 1 << 16;

/// The most vertices, rings or polygons one chunk's offsets reach.
#[cfg(not(test))]
fn limit() -> usize {
    u32::MAX as usize
}

#[cfg(test)]
thread_local! {
    static LIMIT: std::cell::Cell<usize> = const { std::cell::Cell::new(u32::MAX as usize) };
}

#[cfg(test)]
fn limit() -> usize {
    LIMIT.with(std::cell::Cell::get)
}

/// One chunk's rows' geometry, heights and measures.
#[derive(Clone, Debug, Default)]
pub(crate) struct Shapes {
    kinds: Vec<u8>,
    /// Where each row's polygons end in `polys`. A point, points or a line is one polygon.
    rows: Vec<u32>,
    /// Where each polygon's rings end in `rings`. A point or points is one ring; a line's parts are
    /// its rings.
    polys: Vec<u32>,
    /// Where each ring's vertices end in `coords`.
    rings: Vec<u32>,
    coords: Vec<Coord>,
    /// Empty, or a height for every vertex: NaN for those of a row without heights.
    z: Vec<f64>,
    /// Empty, or a measure for every vertex, as `z`.
    m: Vec<f64>,
    /// The rows whose offsets wouldn't fit in a `u32`, whole, in row order.
    spilled: Vec<Shape>,
}

/// How a buffer grows: as a vector does, ending the program when memory runs out ([`Grows`]), or
/// giving the allocation error back ([`Tries`]).
trait Room {
    type Err;
    /// Reserves room for exactly `additional` more.
    fn reserve<T>(v: &mut Vec<T>, additional: usize) -> Result<(), Self::Err>;
    fn copy(shape: &Shape) -> Result<Shape, Self::Err>;
    fn tall(geometry: Geometry, zm: Zm) -> Result<Shape, Self::Err>;
}

enum Grows {}
enum Tries {}

impl Room for Grows {
    type Err = Infallible;
    fn reserve<T>(v: &mut Vec<T>, additional: usize) -> Result<(), Infallible> {
        v.reserve_exact(additional);
        Ok(())
    }
    fn copy(shape: &Shape) -> Result<Shape, Infallible> {
        Ok(shape.clone())
    }
    fn tall(geometry: Geometry, zm: Zm) -> Result<Shape, Infallible> {
        Ok(Shape::stored(geometry, zm))
    }
}

#[cfg(test)]
thread_local! {
    /// How many more allocations [`Tries`] makes before it refuses one, in tests.
    pub(crate) static TRIES_LEFT: std::cell::Cell<usize> = const { std::cell::Cell::new(usize::MAX) };
}

#[cfg(test)]
thread_local! {
    /// How many times [`Shapes::rebuilt`] has built a part, in tests.
    pub(crate) static REBUILDS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// In tests, a refusal once [`TRIES_LEFT`] runs out.
#[cfg(test)]
fn refused() -> Result<(), TryReserveError> {
    if TRIES_LEFT.with(|left| left.replace(left.get().saturating_sub(1))) == 0 {
        return Vec::<u8>::new().try_reserve(usize::MAX);
    }
    Ok(())
}

impl Room for Tries {
    type Err = TryReserveError;
    fn reserve<T>(v: &mut Vec<T>, additional: usize) -> Result<(), TryReserveError> {
        #[cfg(test)]
        refused()?;
        v.try_reserve_exact(additional)
    }
    fn copy(shape: &Shape) -> Result<Shape, TryReserveError> {
        #[cfg(test)]
        refused()?;
        shape.try_clone()
    }
    fn tall(geometry: Geometry, zm: Zm) -> Result<Shape, TryReserveError> {
        Shape::try_stored(geometry, zm)
    }
}

/// A line's parts, in order, each a run of its vertices read where they are kept, with no copy
/// ([`crate::RowRef::line_parts`]).
#[derive(Clone, Debug)]
pub struct LineParts<'a>(PartsAt<'a>);

#[derive(Clone, Debug)]
enum PartsAt<'a> {
    /// Rings `.1` of a part's buffers.
    Flat(&'a Shapes, Range<usize>),
    /// A line kept as a value.
    Whole(std::slice::Iter<'a, Vec<Coord>>),
}

impl<'a> LineParts<'a> {
    /// The parts of a line kept as a value.
    pub fn of(parts: &'a [Vec<Coord>]) -> Self {
        LineParts(PartsAt::Whole(parts.iter()))
    }
}

impl<'a> Iterator for LineParts<'a> {
    type Item = &'a [Coord];

    fn next(&mut self) -> Option<&'a [Coord]> {
        match &mut self.0 {
            PartsAt::Flat(shapes, rings) => rings.next().map(|r| shapes.ring(r)),
            PartsAt::Whole(parts) => parts.next().map(Vec::as_slice),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            PartsAt::Flat(_, rings) => rings.size_hint(),
            PartsAt::Whole(parts) => parts.size_hint(),
        }
    }
}

impl ExactSizeIterator for LineParts<'_> {}

/// Calls `f` with each run of a geometry's vertices: a line's parts, a polygon's rings, and a point
/// or points as one.
pub(crate) fn each_part<'a, E>(geometry: &'a Geometry, mut f: impl FnMut(&'a [Coord]) -> Result<(), E>) -> Result<(), E> {
    match geometry {
        Geometry::Point(c) => f(std::slice::from_ref(c)),
        Geometry::MultiPoint(points) => f(points),
        Geometry::Line(parts) => parts.iter().try_for_each(|part| f(part)),
        Geometry::Polygon(polygons) => polygons.iter().flatten().try_for_each(|ring| f(ring)),
    }
}

/// Room in `v` for `n` more, doubling when it grows as a vector does.
fn room<T, R: Room>(v: &mut Vec<T>, n: usize) -> Result<(), R::Err> {
    let need = v.len().saturating_add(n);
    if need <= v.capacity() {
        return Ok(());
    }
    R::reserve(v, need.max(v.capacity().saturating_mul(2)).max(4) - v.len())
}

/// [`room`] for an edit of a row in place: a full buffer grows by an eighth (or to what is
/// needed, if more), not by doubling. One command that lengthens rows across a layer then leaves
/// each part it touches at most an eighth over its geometry, not twice it, and a run of edits
/// still grows the buffer geometrically.
fn edit_room<T, R: Room>(v: &mut Vec<T>, n: usize) -> Result<(), R::Err> {
    let need = v.len().saturating_add(n);
    if need <= v.capacity() {
        return Ok(());
    }
    R::reserve(v, need.max(v.capacity().saturating_add(v.capacity() / 8)) - v.len())
}

/// Whether `n` more polygons, rings and vertices after `len` keep every offset within a `u32`.
fn fits_in(len: (usize, usize, usize), n: (usize, usize, usize)) -> bool {
    let fits = |len: usize, n: usize| len.checked_add(n).is_some_and(|total| total <= limit());
    fits(len.0, n.0) && fits(len.1, n.1) && fits(len.2, n.2)
}

/// Takes back the heights [`put_values`] gave a row before its measures were refused: the list
/// as long as it was, or none where there was none (it padded the rows before with NaN).
fn unput_heights(z: &mut Vec<f64>, before: usize, no_heights: bool) {
    if no_heights {
        *z = Vec::new();
    } else {
        z.truncate(before);
    }
}

fn copied<T: Copy, R: Room>(from: &[T]) -> Result<Vec<T>, R::Err> {
    let mut v = Vec::new();
    R::reserve(&mut v, from.len())?;
    v.extend_from_slice(from);
    Ok(v)
}

/// Where element `i` begins: where the one before it ends.
fn start(ends: &[u32], i: usize) -> usize {
    i.checked_sub(1).and_then(|j| ends.get(j)).map_or(0, |&e| e as usize)
}

/// Each of `ends` moved by a row of `old` elements becoming one of `new`: they all lie past it.
fn shift(ends: &mut [u32], old: usize, new: usize) {
    if old != new {
        ends.iter_mut().for_each(|e| *e = offset((*e as usize).saturating_add(new).saturating_sub(old)));
    }
}

/// `r` within a buffer of `len`.
fn clamped(r: Range<usize>, len: usize) -> Range<usize> {
    let end = r.end.min(len);
    r.start.min(end)..end
}

/// An offset [`Shapes::fits`] checked.
fn offset(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

/// A geometry's polygons, rings and vertices, as a chunk counts them.
pub(crate) fn counts(geometry: &Geometry) -> (usize, usize, usize) {
    match geometry {
        Geometry::Point(_) => (1, 1, 1),
        Geometry::MultiPoint(p) => (1, 1, p.len()),
        Geometry::Line(parts) => (1, parts.len(), parts.iter().map(Vec::len).sum()),
        Geometry::Polygon(polys) => (polys.len(), polys.iter().map(Vec::len).sum(), polys.iter().flatten().map(Vec::len).sum()),
    }
}

/// Whether `values`, when given, hold one value for each of `n` vertices.
fn values_fit(values: Option<&[f64]>, n: usize) -> bool {
    values.is_none_or(|values| values.len() == n)
}

/// Heights or measures for a row's `n` vertices after `before` others: `values` when it has
/// them, NaN for each otherwise once any row of the chunk has some.
fn put_values<R: Room>(list: &mut Vec<f64>, before: usize, n: usize, values: Option<&[f64]>) -> Result<(), R::Err> {
    if values.is_none() && list.is_empty() {
        return Ok(());
    }
    room::<f64, R>(list, before.saturating_sub(list.len()).saturating_add(n))?;
    list.resize(before, f64::NAN);
    match values {
        Some(values) => list.extend_from_slice(values),
        None => list.resize(before.saturating_add(n), f64::NAN),
    }
    Ok(())
}

/// How long each of a chunk's buffers is once rows are added, as [`Shapes::push`] lays them out:
/// for reserving them exactly before the rows are added ([`Shapes::try_reserve_laid`]), and for
/// an estimate of what rows hold once stored that can't disagree with it.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Laid {
    rows: usize,
    polys: usize,
    rings: usize,
    coords: usize,
    z: usize,
    m: usize,
    whole: usize,
}

impl Laid {
    /// Takes in one more row of `geometry` with `zm`, as [`Shapes::push`] lays it out, and says
    /// whether it is kept whole.
    pub(crate) fn add(&mut self, geometry: Option<&Geometry>, zm: Option<&Zm>) -> bool {
        self.rows = self.rows.saturating_add(1);
        let Some(geometry) = geometry else { return false };
        let n = counts(geometry);
        let (z, m) = (zm.and_then(Zm::z), zm.and_then(Zm::m));
        self.add_counted(n, values_fit(z, n.2) && values_fit(m, n.2), (z.is_some(), m.is_some()))
    }

    /// Takes in a row of `n` polygons, rings and vertices, its row counted already, `given` heights
    /// and measures, and says whether it is kept whole: always when its values don't fit it.
    fn add_counted(&mut self, n: (usize, usize, usize), values_fit: bool, given: (bool, bool)) -> bool {
        if n.2 >= WHOLE_VERTICES || !fits_in((self.polys, self.rings, self.coords), n) || !values_fit {
            self.whole = self.whole.saturating_add(1);
            return true;
        }
        let before = self.coords;
        self.polys = self.polys.saturating_add(n.0);
        self.rings = self.rings.saturating_add(n.1);
        self.coords = self.coords.saturating_add(n.2);
        // As `put_values` makes a list: at the first row given values, padding the rows before;
        // once made, every row's vertices are in it.
        for (list, given) in [(&mut self.z, given.0), (&mut self.m, given.1)] {
            if given || *list > 0 {
                *list = before.saturating_add(n.2);
            }
        }
        false
    }

    /// Takes in rows `rows` of `from`, none of them kept whole, copied as [`Shapes::extend_from`]
    /// copies them: with `from`'s list of heights (or measures) where it has one, or a row at a
    /// time where they pass the offsets' reach together.
    fn add_copied(&mut self, from: &Shapes, rows: Range<usize>) {
        let polys = start(&from.rows, rows.start)..start(&from.rows, rows.end);
        let rings = start(&from.polys, polys.start)..start(&from.polys, polys.end);
        let coords = start(&from.rings, rings.start)..start(&from.rings, rings.end);
        let before = self.coords;
        self.rows = self.rows.saturating_add(rows.len());
        if !fits_in((self.polys, self.rings, self.coords), (polys.len(), rings.len(), coords.len())) {
            for i in rows.filter(|&i| from.is_some(i)) {
                let flags = from.kinds.get(i).copied().unwrap_or(NONE);
                self.add_counted(from.counts(i), true, (flags & HAS_Z != 0, flags & HAS_M != 0));
            }
            return;
        }
        self.polys = self.polys.saturating_add(polys.len());
        self.rings = self.rings.saturating_add(rings.len());
        self.coords = self.coords.saturating_add(coords.len());
        for (list, given) in [(&mut self.z, !from.z.is_empty()), (&mut self.m, !from.m.is_empty())] {
            if given || *list > 0 {
                *list = before.saturating_add(coords.len());
            }
        }
    }

    /// The bytes its buffers hold at exactly these lengths, rows and offsets included; not what
    /// the rows kept whole hold outside their slots.
    pub(crate) fn bytes(&self) -> usize {
        [
            self.rows.saturating_mul(Shapes::ROW_BYTES),
            self.polys.saturating_add(self.rings).saturating_mul(size_of::<u32>()),
            self.coords.saturating_mul(size_of::<Coord>()),
            self.z.saturating_add(self.m).saturating_mul(size_of::<f64>()),
            self.whole.saturating_mul(size_of::<Shape>()),
        ]
        .into_iter()
        .fold(0, usize::saturating_add)
    }
}

/// Which of a chunk's rows [`Shapes::steps`] goes through, and what takes a row's place.
#[derive(Clone, Copy)]
enum Plan<'a> {
    /// Every row, those given (in row order, each once) written instead.
    Write(&'a [usize]),
    /// The rows this says yes to, and any past its end.
    Keep(&'a [bool]),
    /// So many rows from the first.
    First(usize),
}

/// What a [`Plan`] lays down in turn: a run of rows copied as they are, the `k`th row the chunk
/// keeps whole, or the `k`th row written.
enum Step {
    Run(Range<usize>),
    Whole(usize),
    Write(usize),
}

impl Shapes {
    /// What each row takes beside its vertices: its kind and where its polygons end.
    pub(crate) const ROW_BYTES: usize = 1 + size_of::<u32>();

    /// No rows, with room for `rows` of them.
    pub(crate) fn try_with_capacity(rows: usize) -> Result<Shapes, TryReserveError> {
        let mut s = Shapes::default();
        s.kinds.try_reserve_exact(rows)?;
        s.rows.try_reserve_exact(rows)?;
        Ok(s)
    }

    /// Rows `shapes` in order.
    pub(crate) fn of(shapes: impl IntoIterator<Item = Option<Shape>>) -> Shapes {
        let mut s = Shapes::default();
        for shape in shapes {
            s.push(shape);
        }
        s.fit();
        s
    }

    pub(crate) fn len(&self) -> usize {
        self.kinds.len()
    }

    /// How many rows it has room for.
    pub(crate) fn capacity(&self) -> usize {
        self.kinds.capacity().min(self.rows.capacity())
    }

    /// The room its vertex buffers (offsets, places, heights, measures) hold beyond their rows'.
    /// Each vertex buffer's length and capacity (polygons, rings, vertices, heights, measures,
    /// rows kept whole) once a row of `geometry` with `zm` is added, as
    /// [`Shapes::try_reserve_for`] then [`Shapes::push`] grow them, with its element's size.
    fn after_push(&self, geometry: Option<&Geometry>, zm: Option<&Zm>) -> [(usize, usize, usize); 6] {
        let now = |len: usize, cap: usize, size: usize| (len, cap, size);
        let mut polys = now(self.polys.len(), self.polys.capacity(), size_of::<u32>());
        let mut rings = now(self.rings.len(), self.rings.capacity(), size_of::<u32>());
        let mut coords = now(self.coords.len(), self.coords.capacity(), size_of::<Coord>());
        let mut z_list = now(self.z.len(), self.z.capacity(), size_of::<f64>());
        let mut m_list = now(self.m.len(), self.m.capacity(), size_of::<f64>());
        let mut whole = now(self.spilled.len(), self.spilled.capacity(), size_of::<Shape>());
        // As `room` grows a buffer: to what is needed, twice what it held, or 4, the most.
        let grown = |(len, cap, size): (usize, usize, usize), more: usize| {
            let need = len.saturating_add(more);
            (need, if need <= cap { cap } else { need.max(cap.saturating_mul(2)).max(4) }, size)
        };
        if let Some(geometry) = geometry {
            let n = counts(geometry);
            let (z, m) = (zm.and_then(Zm::z), zm.and_then(Zm::m));
            if self.whole(n) || !values_fit(z, n.2) || !values_fit(m, n.2) {
                whole = grown(whole, 1);
            } else {
                let before = coords.0;
                (polys, rings, coords) = (grown(polys, n.0), grown(rings, n.1), grown(coords, n.2));
                for (list, given) in [(&mut z_list, z.is_some()), (&mut m_list, m.is_some())] {
                    if given || list.0 > 0 {
                        *list = grown(*list, before.saturating_sub(list.0).saturating_add(n.2));
                    }
                }
            }
        }
        [polys, rings, coords, z_list, m_list, whole]
    }

    /// [`Shapes::spare_vertex_bytes`] once a row of `geometry` with `zm` is added, worked out
    /// before.
    pub(crate) fn spare_vertex_bytes_after(&self, geometry: Option<&Geometry>, zm: Option<&Zm>) -> usize {
        let [polys, rings, coords, z, m, _] = self.after_push(geometry, zm);
        [polys, rings, coords, z, m]
            .into_iter()
            .fold(0, |n, (len, cap, size)| n.saturating_add(cap.saturating_sub(len).saturating_mul(size)))
    }

    /// [`Shapes::fit_peak_bytes`] once a row of `geometry` with `zm` is added, worked out before.
    pub(crate) fn fit_peak_bytes_after(&self, geometry: Option<&Geometry>, zm: Option<&Zm>, block: &impl Fn(usize) -> usize) -> usize {
        let rows = [(self.kinds.len(), self.kinds.capacity(), 1), (self.rows.len(), self.rows.capacity(), size_of::<u32>())];
        rows.into_iter()
            .map(|(len, cap, size)| (len.saturating_add(1), cap.max(len.saturating_add(1)), size))
            .chain(self.after_push(geometry, zm))
            .map(|(len, cap, size)| if cap > len { block(len.saturating_mul(size)) } else { 0 })
            .max()
            .unwrap_or(0)
    }

    pub(crate) fn spare_vertex_bytes(&self) -> usize {
        let spare = |len: usize, cap: usize, size: usize| cap.saturating_sub(len).saturating_mul(size);
        [
            spare(self.polys.len(), self.polys.capacity(), size_of::<u32>()),
            spare(self.rings.len(), self.rings.capacity(), size_of::<u32>()),
            spare(self.coords.len(), self.coords.capacity(), size_of::<Coord>()),
            spare(self.z.len(), self.z.capacity(), size_of::<f64>()),
            spare(self.m.len(), self.m.capacity(), size_of::<f64>()),
        ]
        .into_iter()
        .fold(0, usize::saturating_add)
    }

    /// Reserves room for `additional` more rows.
    pub(crate) fn try_reserve_exact(&mut self, additional: usize) -> Result<(), TryReserveError> {
        self.kinds.try_reserve_exact(additional)?;
        self.rows.try_reserve_exact(additional)
    }

    /// Its buffers' lengths, to take in rows to be added ([`Laid::add`]).
    pub(crate) fn laid(&self) -> Laid {
        Laid {
            rows: self.len(),
            polys: self.polys.len(),
            rings: self.rings.len(),
            coords: self.coords.len(),
            z: self.z.len(),
            m: self.m.len(),
            whole: self.spilled.len(),
        }
    }

    /// The most [`Shapes::try_reserve_laid`] of `to` allocates beside what the buffers hold now:
    /// what each grows by, and the largest buffer it moves, held until its rows are in the new one.
    pub(crate) fn reserve_laid_bytes(&self, to: &Laid) -> usize {
        let sizes = [
            (self.kinds.capacity(), to.rows, size_of::<u8>()),
            (self.rows.capacity(), to.rows, size_of::<u32>()),
            (self.polys.capacity(), to.polys, size_of::<u32>()),
            (self.rings.capacity(), to.rings, size_of::<u32>()),
            (self.coords.capacity(), to.coords, size_of::<Coord>()),
            (self.z.capacity(), to.z, size_of::<f64>()),
            (self.m.capacity(), to.m, size_of::<f64>()),
            (self.spilled.capacity(), to.whole, size_of::<Shape>()),
        ];
        let growing = || sizes.into_iter().filter(|&(cap, len, _)| len > cap);
        let moved = growing().map(|(cap, _, size)| cap.saturating_mul(size)).max().unwrap_or(0);
        growing().fold(moved, |n, (cap, len, size)| n.saturating_add((len - cap).saturating_mul(size)))
    }

    /// Reserves, fallibly, room for exactly the lengths `to` gives each buffer, so adding the rows
    /// they were worked out from allocates nothing more and leaves no spare room, beyond what a
    /// buffer already had. On an error the rows are as they were.
    pub(crate) fn try_reserve_laid(&mut self, to: &Laid) -> Result<(), TryReserveError> {
        fn exactly<T>(v: &mut Vec<T>, len: usize) -> Result<(), TryReserveError> {
            #[cfg(test)]
            refused()?;
            v.try_reserve_exact(len.saturating_sub(v.len()))
        }
        exactly(&mut self.kinds, to.rows)?;
        exactly(&mut self.rows, to.rows)?;
        exactly(&mut self.polys, to.polys)?;
        exactly(&mut self.rings, to.rings)?;
        exactly(&mut self.coords, to.coords)?;
        exactly(&mut self.z, to.z)?;
        exactly(&mut self.m, to.m)?;
        exactly(&mut self.spilled, to.whole)
    }

    /// The heap memory it holds, spare capacity included, an allocation of `n` bytes counted as
    /// `block(n)`.
    pub(crate) fn heap_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        let spilled = self.spilled.iter().fold(block(self.spilled.capacity().saturating_mul(size_of::<Shape>())), |n, s| {
            n.saturating_add(crate::columns::CellBytes::heap_bytes(s, block))
        });
        [
            self.kinds.capacity(),
            self.rows.capacity().saturating_mul(4),
            self.polys.capacity().saturating_mul(4),
            self.rings.capacity().saturating_mul(4),
            self.coords.capacity().saturating_mul(size_of::<Coord>()),
            self.z.capacity().saturating_mul(8),
            self.m.capacity().saturating_mul(8),
        ]
        .into_iter()
        .fold(spilled, |n, bytes| n.saturating_add(block(bytes)))
    }

    /// What one more row of `shape` adds to [`Shapes::heap_bytes`] (`block` rounding each
    /// buffer), the most the buffers it outgrows hold while they move, and what the row's own
    /// vectors hold while they are copied into the buffers (none for a row kept whole, whose
    /// vectors move in): for a reader's budget. The row slots, `kinds` and `rows`, are taken as
    /// reserved for `reserved` rows, by a caller that counts their growth itself.
    pub(crate) fn push_bytes(&self, shape: Option<&Shape>, reserved: usize, block: &impl Fn(usize) -> usize) -> (usize, usize, usize) {
        let grown = |len: usize, cap: usize, n: usize, size: usize| {
            let need = len.saturating_add(n);
            if need <= cap {
                return (0, 0);
            }
            let new = need.max(cap.saturating_mul(2)).max(4);
            let old = block(cap.saturating_mul(size));
            (block(new.saturating_mul(size)).saturating_sub(old), old)
        };
        let (np, nr, nc) = shape.map_or((0, 0, 0), |s| counts(s.geometry()));
        if let Some(whole) = shape.filter(|s| self.kept_whole(s, (np, nr, nc))) {
            // Kept whole: the row's own vectors move in as they are, and are held from then on.
            let held = crate::columns::CellBytes::heap_bytes(whole, block);
            let rows = [
                grown(self.kinds.len(), self.kinds.capacity().max(reserved), 1, 1),
                grown(self.rows.len(), self.rows.capacity().max(reserved), 1, 4),
                grown(self.spilled.len(), self.spilled.capacity(), 1, size_of::<Shape>()),
            ];
            let (added, moving) = rows.into_iter().fold((held, 0), |(added, moving), (a, old)| (added.saturating_add(a), moving.max(old)));
            return (added, moving, 0);
        }
        let zm = shape.and_then(Shape::zm);
        let values = |list: &Vec<f64>, has: bool| {
            if has || !list.is_empty() { self.coords.len().saturating_add(nc).saturating_sub(list.len()) } else { 0 }
        };
        let grows = [
            grown(self.kinds.len(), self.kinds.capacity().max(reserved), 1, 1),
            grown(self.rows.len(), self.rows.capacity().max(reserved), 1, 4),
            grown(self.polys.len(), self.polys.capacity(), np, 4),
            grown(self.rings.len(), self.rings.capacity(), nr, 4),
            grown(self.coords.len(), self.coords.capacity(), nc, size_of::<Coord>()),
            grown(self.z.len(), self.z.capacity(), values(&self.z, zm.and_then(Zm::z).is_some()), 8),
            grown(self.m.len(), self.m.capacity(), values(&self.m, zm.and_then(Zm::m).is_some()), 8),
        ];
        let (added, moving) =
            grows.into_iter().fold((0usize, 0usize), |(added, moving), (a, old)| (added.saturating_add(a), moving.max(old)));
        (added, moving, shape.map_or(0, |s| crate::columns::CellBytes::heap_bytes(s, block)))
    }

    fn kind(&self, i: usize) -> u8 {
        self.kinds.get(i).map_or(NONE, |k| k & KIND)
    }

    /// Whether row `i` has a geometry.
    pub(crate) fn is_some(&self, i: usize) -> bool {
        self.kind(i) != NONE
    }

    /// Which of the rows before `i` are spilled: where row `i`'s entry is in `spilled`.
    fn spilled_before(&self, i: usize) -> usize {
        if self.spilled.is_empty() {
            return 0;
        }
        self.kinds.get(..i).unwrap_or(&self.kinds).iter().filter(|&&k| k & KIND == SPILLED).count()
    }

    fn spilled_at(&self, i: usize) -> Option<&Shape> {
        self.spilled.get(self.spilled_before(i))
    }

    /// Row `i`'s polygons, rings and vertices, as positions in `polys`, `rings` and `coords`.
    fn ranges(&self, i: usize) -> (Range<usize>, Range<usize>, Range<usize>) {
        let p = start(&self.rows, i)..start(&self.rows, i.saturating_add(1));
        let r = start(&self.polys, p.start)..start(&self.polys, p.end);
        let c = start(&self.rings, r.start)..start(&self.rings, r.end);
        (p, r, c)
    }

    fn ring(&self, ring: usize) -> &[Coord] {
        self.coords.get(start(&self.rings, ring)..start(&self.rings, ring.saturating_add(1))).unwrap_or(&[])
    }

    fn rings<R: Room>(&self, rings: Range<usize>) -> Result<Vec<Vec<Coord>>, R::Err> {
        let mut out = Vec::new();
        R::reserve(&mut out, rings.len())?;
        for ring in rings {
            out.push(copied::<Coord, R>(self.ring(ring))?);
        }
        Ok(out)
    }

    /// Row `i`'s geometry in x and y, built.
    fn build<R: Room>(&self, i: usize) -> Result<Option<Geometry>, R::Err> {
        let (polys, rings, coords) = self.ranges(i);
        Ok(Some(match self.kind(i) {
            POINT => match self.coords.get(coords.start) {
                Some(&c) => Geometry::Point(c),
                None => return Ok(None),
            },
            POINTS => Geometry::MultiPoint(copied::<Coord, R>(self.coords.get(coords).unwrap_or(&[]))?),
            LINE => Geometry::Line(self.rings::<R>(rings)?),
            POLYGON => {
                let mut out = Vec::new();
                R::reserve(&mut out, polys.len())?;
                for p in polys {
                    out.push(self.rings::<R>(start(&self.polys, p)..start(&self.polys, p.saturating_add(1)))?);
                }
                Geometry::Polygon(out)
            }
            _ => return Ok(None),
        }))
    }

    /// Row `i`'s geometry with `f` of each vertex ([`Geometry::map_coords`]), built from the
    /// buffers in one copy.
    pub(crate) fn map_coords(&self, i: usize, f: &impl Fn(Coord) -> Coord) -> Option<Geometry> {
        let (polys, rings, coords) = self.ranges(i);
        let points = |at: Range<usize>| self.coords.get(at).unwrap_or(&[]).iter().map(|&c| f(c)).collect::<Vec<_>>();
        let ring = |r: usize| points(start(&self.rings, r)..start(&self.rings, r.saturating_add(1)));
        Some(match self.kind(i) {
            SPILLED => return self.spilled_at(i).map(|s| s.geometry().map_coords(f)),
            POINT => Geometry::Point(f(*self.coords.get(coords.start)?)),
            POINTS => Geometry::MultiPoint(points(coords)),
            LINE => Geometry::Line(rings.map(ring).collect()),
            POLYGON => Geometry::Polygon(
                polys.map(|p| (start(&self.polys, p)..start(&self.polys, p.saturating_add(1))).map(ring).collect()).collect(),
            ),
            _ => return None,
        })
    }

    /// Row `i`'s heights and measures, built.
    fn build_zm<R: Room>(&self, i: usize) -> Result<Option<Zm>, R::Err> {
        let flags = self.kinds.get(i).copied().unwrap_or(NONE);
        let (z, m) = (flags & HAS_Z != 0, flags & HAS_M != 0);
        if !z && !m {
            return Ok(None);
        }
        let coords = self.ranges(i).2;
        let z_values = if z { self.z.get(coords.clone()).unwrap_or(&[]) } else { &[] };
        let m_values = if m { self.m.get(coords).unwrap_or(&[]) } else { &[] };
        let mut values = Vec::new();
        R::reserve(&mut values, z_values.len().saturating_add(m_values.len()))?;
        values.extend_from_slice(z_values);
        values.extend_from_slice(m_values);
        Ok(Zm::of_list(values, z, m).map(|zm| zm.laid_out(self.layout(i))))
    }

    /// Row `i`'s geometry's layout, as [`Shape`] finds it from the geometry, from the offsets.
    fn layout(&self, i: usize) -> u64 {
        use crate::shape::{LAYOUT_SEED, layout_mix};
        let (polys, rings, coords) = self.ranges(i);
        let ring_len = |r: usize| start(&self.rings, r.saturating_add(1)).saturating_sub(start(&self.rings, r));
        let rings_of = |seen: u64, rs: Range<usize>| rs.clone().fold(layout_mix(seen, rs.len()), |seen, r| layout_mix(seen, ring_len(r)));
        let poly_rings = |p: usize| start(&self.polys, p)..start(&self.polys, p.saturating_add(1));
        match self.kind(i) {
            POINT => layout_mix(LAYOUT_SEED, 1),
            POINTS => layout_mix(layout_mix(LAYOUT_SEED, 2), coords.len()),
            LINE => rings_of(layout_mix(LAYOUT_SEED, 3), rings),
            _ => polys.clone().fold(layout_mix(layout_mix(LAYOUT_SEED, 4), polys.len()), |seen, p| rings_of(seen, poly_rings(p))),
        }
    }

    fn shape_in<R: Room>(&self, i: usize) -> Result<Option<Shape>, R::Err> {
        if self.kind(i) == SPILLED {
            return self.spilled_at(i).map(R::copy).transpose();
        }
        let Some(geometry) = self.build::<R>(i)? else { return Ok(None) };
        match self.build_zm::<R>(i)? {
            Some(zm) => R::tall(geometry, zm).map(Some),
            None => Ok(Some(Shape::flat(geometry))),
        }
    }

    /// Row `i`'s vertices in [`Geometry::for_each_coord`]'s order, read where they are kept, or
    /// `Err` with the row's entry for a row kept whole.
    pub(crate) fn vertices(&self, i: usize) -> Result<&[Coord], Option<&Shape>> {
        match self.kind(i) {
            SPILLED => Err(self.spilled_at(i)),
            NONE => Ok(&[]),
            _ => Ok(self.coords.get(self.ranges(i).2).unwrap_or(&[])),
        }
    }

    /// Row `i`'s polygons, rings and vertices ([`counts`]), without building it: all 0 without a
    /// geometry.
    pub(crate) fn counts(&self, i: usize) -> (usize, usize, usize) {
        match self.kind(i) {
            SPILLED => self.spilled_at(i).map_or((0, 0, 0), |s| counts(s.geometry())),
            NONE => (0, 0, 0),
            _ => {
                let (polys, rings, coords) = self.ranges(i);
                (polys.len(), rings.len(), coords.len())
            }
        }
    }

    /// Row `i`'s geometry's kind ([`Geometry::kind`]), without building it.
    pub(crate) fn geometry_kind(&self, i: usize) -> Option<crate::GeometryType> {
        use crate::GeometryType as T;
        match self.kind(i) {
            POINT | POINTS => Some(T::Point),
            LINE => Some(T::Polyline),
            POLYGON => Some(T::Polygon),
            SPILLED => self.spilled_at(i).map(|s| s.geometry().kind()),
            _ => None,
        }
    }

    /// Whether row `i`'s geometry is a multipoint, without building it.
    pub(crate) fn is_multi_point(&self, i: usize) -> bool {
        match self.kind(i) {
            POINTS => true,
            SPILLED => self.spilled_at(i).is_some_and(|s| matches!(s.geometry(), Geometry::MultiPoint(_))),
            _ => false,
        }
    }

    /// Row `i`'s geometry in x and y, borrowed where it is kept whole and built otherwise.
    pub(crate) fn geometry(&self, i: usize) -> Option<std::borrow::Cow<'_, Geometry>> {
        if self.kind(i) == SPILLED {
            return self.spilled_at(i).map(|s| std::borrow::Cow::Borrowed(s.geometry()));
        }
        let Ok(geometry) = self.build::<Grows>(i);
        geometry.map(std::borrow::Cow::Owned)
    }

    /// Row `i`'s geometry as [`Shapes::geometry`] gives it, built into `out`, whose buffers are
    /// kept and refilled: for a walk of every row that keeps none of them, so it allocates only
    /// as its largest rows grow them, not a geometry a row. A row kept whole is borrowed.
    pub(crate) fn geometry_into<'s>(&'s self, i: usize, out: &'s mut Option<Geometry>) -> Option<&'s Geometry> {
        /// `to`'s rings refilled with `rings` of `from`.
        fn refill(from: &Shapes, to: &mut Vec<Vec<Coord>>, rings: Range<usize>) {
            to.truncate(rings.len());
            for (k, r) in rings.enumerate() {
                match to.get_mut(k) {
                    Some(ring) => {
                        ring.clear();
                        ring.extend_from_slice(from.ring(r));
                    }
                    None => to.push(from.ring(r).to_vec()),
                }
            }
        }
        let (polys, rings, coords) = self.ranges(i);
        match self.kind(i) {
            SPILLED => return self.spilled_at(i).map(Shape::geometry),
            POINT => *out = Some(Geometry::Point(*self.coords.get(coords.start)?)),
            POINTS => {
                let from = self.coords.get(coords).unwrap_or(&[]);
                match out {
                    Some(Geometry::MultiPoint(v)) => {
                        v.clear();
                        v.extend_from_slice(from);
                    }
                    _ => *out = Some(Geometry::MultiPoint(from.to_vec())),
                }
            }
            LINE => {
                if !matches!(out, Some(Geometry::Line(_))) {
                    *out = Some(Geometry::Line(Vec::new()));
                }
                if let Some(Geometry::Line(parts)) = out {
                    refill(self, parts, rings);
                }
            }
            POLYGON => {
                if !matches!(out, Some(Geometry::Polygon(_))) {
                    *out = Some(Geometry::Polygon(Vec::new()));
                }
                if let Some(Geometry::Polygon(to)) = out {
                    to.truncate(polys.len());
                    for (k, p) in polys.enumerate() {
                        if to.len() == k {
                            to.push(Vec::new());
                        }
                        if let Some(rings) = to.get_mut(k) {
                            refill(self, rings, start(&self.polys, p)..start(&self.polys, p.saturating_add(1)));
                        }
                    }
                }
            }
            _ => return None,
        }
        out.as_ref()
    }

    /// Row `i`'s parts, when it is a line: each a run of its vertices, read in place.
    pub(crate) fn line_parts(&self, i: usize) -> Option<LineParts<'_>> {
        match self.kind(i) {
            LINE => Some(LineParts(PartsAt::Flat(self, self.ranges(i).1))),
            SPILLED => match self.spilled_at(i)?.geometry() {
                Geometry::Line(parts) => Some(LineParts::of(parts)),
                _ => None,
            },
            _ => None,
        }
    }

    /// Calls `f` with each run of row `i`'s vertices, read in place ([`crate::RowRef::try_for_each_part`]).
    pub(crate) fn try_for_each_part<'a, E>(&'a self, i: usize, mut f: impl FnMut(&'a [Coord]) -> Result<(), E>) -> Result<(), E> {
        match self.kind(i) {
            SPILLED => self.spilled_at(i).map_or(Ok(()), |s| each_part(s.geometry(), f)),
            NONE => Ok(()),
            _ => self.ranges(i).1.try_for_each(|r| f(self.ring(r))),
        }
    }

    /// Row `i`'s heights and measures, when it has them.
    pub(crate) fn zm(&self, i: usize) -> Option<std::borrow::Cow<'_, Zm>> {
        if self.kind(i) == SPILLED {
            return self.spilled_at(i).and_then(Shape::zm).map(std::borrow::Cow::Borrowed);
        }
        let Ok(zm) = self.build_zm::<Grows>(i);
        zm.map(std::borrow::Cow::Owned)
    }

    /// Row `i`'s geometry as a document saves it, written from the buffers without being built:
    /// the bytes [`Shapes::geometry`]'s would be, and `None` where that is.
    pub(crate) fn saved(&self, i: usize) -> Option<Saved<'_>> {
        match self.kind(i) {
            SPILLED => self.spilled_at(i).map(|s| Saved::Whole(s.geometry())),
            POINT => self.coords.get(self.ranges(i).2.start).map(Saved::Point),
            POINTS | LINE | POLYGON => Some(Saved::Flat(self, i)),
            _ => None,
        }
    }

    /// Row `i`'s heights and measures, each list where the row has it ([`Shapes::zm`]'s), read
    /// where they are kept.
    pub(crate) fn saved_lists(&self, i: usize) -> (Option<&[f64]>, Option<&[f64]>) {
        if self.kind(i) == SPILLED {
            return self.spilled_at(i).and_then(Shape::zm).map_or((None, None), |zm| (zm.z(), zm.m()));
        }
        let flags = self.kinds.get(i).copied().unwrap_or(NONE);
        let coords = self.ranges(i).2;
        let z = (flags & HAS_Z != 0).then(|| self.z.get(coords.clone()).unwrap_or(&[]));
        let m = (flags & HAS_M != 0).then(|| self.m.get(coords).unwrap_or(&[]));
        // None where `Zm` would refuse them, as [`Shapes::zm`] has none then.
        if z.iter().chain(&m).any(|list| list.iter().any(|v| v.is_infinite())) {
            return (None, None);
        }
        (z, m)
    }

    /// Whether row `i` has heights or measures, without building them.
    pub(crate) fn has_zm(&self, i: usize) -> bool {
        match self.kind(i) {
            SPILLED => self.spilled_at(i).is_some_and(|s| s.zm().is_some()),
            _ => self.kinds.get(i).is_some_and(|k| k & (HAS_Z | HAS_M) != 0),
        }
    }

    /// Row `i` as an entry of its own.
    pub(crate) fn shape(&self, i: usize) -> Option<Shape> {
        let Ok(shape) = self.shape_in::<Grows>(i);
        shape
    }

    /// [`Shapes::shape`], every allocation reserved fallibly.
    pub(crate) fn try_shape(&self, i: usize) -> Result<Option<Shape>, TryReserveError> {
        self.shape_in::<Tries>(i)
    }

    /// Every row's entry, in order.
    pub(crate) fn iter(&self) -> impl Iterator<Item = Option<Shape>> + '_ {
        (0..self.len()).map(|i| self.shape(i))
    }

    /// Whether a row of this many polygons, rings and vertices is kept whole: one of
    /// [`WHOLE_VERTICES`] or more, or one that would take an offset past a `u32`.
    fn whole(&self, n: (usize, usize, usize)) -> bool {
        n.2 >= WHOLE_VERTICES || !self.fits(n)
    }

    /// Whether `shape`, of `n` polygons, rings and vertices, is kept whole: too large (as
    /// [`Shapes::whole`] says), or with heights or measures not one a vertex, which can't be laid
    /// beside its vertices without putting the rows after it out of step.
    fn kept_whole(&self, shape: &Shape, n: (usize, usize, usize)) -> bool {
        let zm = shape.zm();
        self.whole(n) || !values_fit(zm.and_then(Zm::z), n.2) || !values_fit(zm.and_then(Zm::m), n.2)
    }

    /// Whether this many more polygons, rings and vertices keep every offset within a `u32`.
    fn fits(&self, n: (usize, usize, usize)) -> bool {
        fits_in((self.polys.len(), self.rings.len(), self.coords.len()), n)
    }

    fn push_in<R: Room>(&mut self, shape: Option<Shape>) -> Result<(), R::Err> {
        room::<u8, R>(&mut self.kinds, 1)?;
        room::<u32, R>(&mut self.rows, 1)?;
        let Some(shape) = shape else {
            self.kinds.push(NONE);
            self.rows.push(offset(self.polys.len()));
            return Ok(());
        };
        let geometry = shape.geometry();
        let n = counts(geometry);
        let zm = shape.zm();
        let (z, m) = (zm.and_then(Zm::z), zm.and_then(Zm::m));
        if self.kept_whole(&shape, n) {
            room::<Shape, R>(&mut self.spilled, 1)?;
            self.kinds.push(SPILLED);
            self.rows.push(offset(self.polys.len()));
            self.spilled.push(shape);
            return Ok(());
        }
        let (np, nr, nc) = n;
        room::<u32, R>(&mut self.polys, np)?;
        room::<u32, R>(&mut self.rings, nr)?;
        room::<Coord, R>(&mut self.coords, nc)?;
        let before = self.coords.len();
        let no_heights = self.z.is_empty();
        put_values::<R>(&mut self.z, before, nc, z)?;
        if let Err(e) = put_values::<R>(&mut self.m, before, nc, m) {
            unput_heights(&mut self.z, before, no_heights);
            return Err(e);
        }
        let ring = |coords: &mut Vec<Coord>, rings: &mut Vec<u32>, points: &[Coord]| {
            coords.extend_from_slice(points);
            rings.push(offset(coords.len()));
        };
        let kind = match geometry {
            Geometry::Point(c) => {
                ring(&mut self.coords, &mut self.rings, std::slice::from_ref(c));
                self.polys.push(offset(self.rings.len()));
                POINT
            }
            Geometry::MultiPoint(points) => {
                ring(&mut self.coords, &mut self.rings, points);
                self.polys.push(offset(self.rings.len()));
                POINTS
            }
            Geometry::Line(parts) => {
                parts.iter().for_each(|p| ring(&mut self.coords, &mut self.rings, p));
                self.polys.push(offset(self.rings.len()));
                LINE
            }
            Geometry::Polygon(polys) => {
                for p in polys {
                    p.iter().for_each(|r| ring(&mut self.coords, &mut self.rings, r));
                    self.polys.push(offset(self.rings.len()));
                }
                POLYGON
            }
        };
        self.kinds.push(kind | if z.is_some() { HAS_Z } else { 0 } | if m.is_some() { HAS_M } else { 0 });
        self.rows.push(offset(self.polys.len()));
        Ok(())
    }

    /// Reserves, fallibly, every buffer [`Shapes::push`] grows to add `shape`, as it grows them,
    /// so the push that follows allocates nothing; on an error the rows are as they were.
    pub(crate) fn try_reserve_for(&mut self, shape: Option<&Shape>) -> Result<(), TryReserveError> {
        room::<u8, Tries>(&mut self.kinds, 1)?;
        room::<u32, Tries>(&mut self.rows, 1)?;
        let Some(shape) = shape else { return Ok(()) };
        let n = counts(shape.geometry());
        if self.kept_whole(shape, n) {
            return room::<Shape, Tries>(&mut self.spilled, 1);
        }
        let zm = shape.zm();
        let (z, m) = (zm.and_then(Zm::z), zm.and_then(Zm::m));
        let (np, nr, nc) = n;
        room::<u32, Tries>(&mut self.polys, np)?;
        room::<u32, Tries>(&mut self.rings, nr)?;
        room::<Coord, Tries>(&mut self.coords, nc)?;
        let before = self.coords.len();
        for (list, values) in [(&mut self.z, z), (&mut self.m, m)] {
            if values.is_some() || !list.is_empty() {
                room::<f64, Tries>(list, before.saturating_sub(list.len()).saturating_add(nc))?;
            }
        }
        Ok(())
    }

    /// Adds a row at the end.
    pub(crate) fn push(&mut self, shape: Option<Shape>) {
        let Ok(()) = self.push_in::<Grows>(shape);
    }

    /// [`Shapes::push`], giving an allocation error back with nothing added.
    pub(crate) fn try_push(&mut self, shape: Option<Shape>) -> Result<(), TryReserveError> {
        let len = self.len();
        self.push_in::<Tries>(shape).inspect_err(|_| self.truncate(len))
    }

    /// Adds rows `rows` of `from` at the end, their vertices and offsets copied as they are kept.
    fn extend_in<R: Room>(&mut self, from: &Shapes, rows: Range<usize>) -> Result<(), R::Err> {
        let rows = rows.start.min(from.len())..rows.end.min(from.len());
        let polys = start(&from.rows, rows.start)..start(&from.rows, rows.end);
        let rings = start(&from.polys, polys.start)..start(&from.polys, polys.end);
        let coords = start(&from.rings, rings.start)..start(&from.rings, rings.end);
        let spills = from.kinds.get(rows.clone()).unwrap_or(&[]).iter().any(|&k| k & KIND == SPILLED);
        if spills || !self.fits((polys.len(), rings.len(), coords.len())) {
            // Row by row, so those past the offsets' reach are kept whole.
            for i in rows {
                let shape = from.shape_in::<R>(i)?;
                self.push_in::<R>(shape)?;
            }
            return Ok(());
        }
        fn shift(ends: &[u32], at: Range<usize>, by: usize, to: usize) -> impl Iterator<Item = u32> + '_ {
            ends.get(at).unwrap_or(&[]).iter().map(move |&e| offset((e as usize).saturating_sub(by).saturating_add(to)))
        }
        fn values(list: &[f64], coords: Range<usize>) -> Option<&[f64]> {
            (!list.is_empty()).then(|| list.get(coords).unwrap_or(&[]))
        }
        room::<u8, R>(&mut self.kinds, rows.len())?;
        room::<u32, R>(&mut self.rows, rows.len())?;
        room::<u32, R>(&mut self.polys, polys.len())?;
        room::<u32, R>(&mut self.rings, rings.len())?;
        room::<Coord, R>(&mut self.coords, coords.len())?;
        let before = self.coords.len();
        let no_heights = self.z.is_empty();
        put_values::<R>(&mut self.z, before, coords.len(), values(&from.z, coords.clone()))?;
        if let Err(e) = put_values::<R>(&mut self.m, before, coords.len(), values(&from.m, coords.clone())) {
            unput_heights(&mut self.z, before, no_heights);
            return Err(e);
        }
        self.kinds.extend_from_slice(from.kinds.get(rows.clone()).unwrap_or(&[]));
        self.rows.extend(shift(&from.rows, rows, polys.start, self.polys.len()));
        self.polys.extend(shift(&from.polys, polys, rings.start, self.rings.len()));
        self.rings.extend(shift(&from.rings, rings, coords.start, before));
        self.coords.extend_from_slice(from.coords.get(coords).unwrap_or(&[]));
        Ok(())
    }

    /// [`Shapes::extend_in`], giving an allocation error back with nothing added.
    pub(crate) fn try_extend_from(&mut self, from: &Shapes, rows: Range<usize>) -> Result<(), TryReserveError> {
        let (len, z, m) = (self.len(), self.z.is_empty(), self.m.is_empty());
        self.extend_in::<Tries>(from, rows).inspect_err(|_| {
            self.truncate(len);
            // A list of heights or measures the rows added began is let go with them.
            for (list, was_empty) in [(&mut self.z, z), (&mut self.m, m)] {
                if was_empty {
                    *list = Vec::new();
                }
            }
        })
    }

    /// Adds rows `rows` of `from` at the end.
    pub(crate) fn extend_from(&mut self, from: &Shapes, rows: Range<usize>) {
        let Ok(()) = self.extend_in::<Grows>(from, rows);
    }

    /// Keeps the first `len` rows.
    pub(crate) fn truncate(&mut self, len: usize) {
        if len >= self.len() {
            return;
        }
        let cut = self.kinds.get(len..).unwrap_or(&[]).iter().filter(|&&k| k & KIND == SPILLED).count();
        let polys = start(&self.rows, len);
        let rings = start(&self.polys, polys);
        let coords = start(&self.rings, rings);
        self.kinds.truncate(len);
        self.rows.truncate(len);
        self.polys.truncate(polys);
        self.rings.truncate(rings);
        self.coords.truncate(coords);
        self.z.truncate(coords);
        self.m.truncate(coords);
        self.spilled.truncate(self.spilled.len().saturating_sub(cut));
    }

    /// Sets row `i` to `shape`, giving back the one it had; `None`, and nothing changes, when
    /// there is no row `i`. Only this chunk's buffers are rewritten, and in place when the new
    /// geometry is laid out as the old one is.
    pub(crate) fn replace(&mut self, i: usize, shape: Option<Shape>) -> Option<Option<Shape>> {
        if i >= self.len() {
            return None;
        }
        let old = if self.kind(i) == SPILLED {
            // Moved out, not copied. What stands in its place goes with the write, which never
            // lays a shape over a row kept whole.
            let at = self.spilled_before(i);
            self.spilled.get_mut(at).map(|s| std::mem::replace(s, Shape::flat(Geometry::MultiPoint(Vec::new()))))
        } else {
            self.shape(i)
        };
        self.write(i, shape);
        Some(old)
    }

    /// [`Shapes::replace`] without building the row it replaces: over it where `shape` is laid out
    /// as it is, otherwise in its place, the rows after it moved along. `i` is one of its rows.
    pub(crate) fn write(&mut self, i: usize, shape: Option<Shape>) {
        if !self.overwrite(i, shape.as_ref()) {
            let Ok(()) = self.splice_in::<Grows>(i, shape);
        }
    }

    /// These rows with each of `writes` (a row of these and its shape, each row once, in row
    /// order) in its row's place, as [`Shapes::write`] on each would leave them to read: built in
    /// one pass, every buffer reserved first at just its size ([`Laid`]), so the rows after each
    /// written one are moved once, not once for each. For a chunk another owner holds: a row kept
    /// whole that isn't written is copied. `writes` comes back when the room for any of it is
    /// refused.
    pub(crate) fn rebuilt(&self, writes: Vec<(usize, Option<Shape>)>) -> Result<Shapes, Vec<(usize, Option<Shape>)>> {
        let rows: Vec<usize> = writes.iter().map(|(i, _)| *i).collect();
        let plan = Plan::Write(&rows);
        let mut out = Shapes::default();
        if out.try_reserve_laid(&self.laid_by(plan, Laid::default(), &writes)).is_err() {
            return Err(writes);
        }
        let Ok(wholes) = self.copied_wholes(plan) else { return Err(writes) };
        out.lay(self, plan, wholes, writes);
        Ok(out)
    }

    /// [`Shapes::rebuilt`] in place of a chunk nothing else holds: its rows kept whole are moved,
    /// not copied. When the room is refused, `writes` comes back and the rows are as they were.
    pub(crate) fn rebuild(&mut self, writes: Vec<(usize, Option<Shape>)>) -> Result<(), Vec<(usize, Option<Shape>)>> {
        let rows: Vec<usize> = writes.iter().map(|(i, _)| *i).collect();
        let plan = Plan::Write(&rows);
        let mut out = Shapes::default();
        if out.try_reserve_laid(&self.laid_by(plan, Laid::default(), &writes)).is_err() {
            return Err(writes);
        }
        let wholes = std::mem::take(&mut self.spilled).into_iter().map(Some).collect();
        out.lay(self, plan, wholes, writes);
        *self = out;
        Ok(())
    }

    /// Moves the first `take` rows of `from` to the end, those kept whole without a copy. When the
    /// room is refused, both are as they were.
    pub(crate) fn try_move_from(&mut self, from: &mut Shapes, take: usize) -> Result<(), TryReserveError> {
        let plan = Plan::First(take);
        /// Room for `len` in all, growing as a push grows it, so repeated joins don't each move it.
        fn grown<T>(v: &mut Vec<T>, len: usize) -> Result<(), TryReserveError> {
            let more = len.saturating_sub(v.len());
            room::<T, Tries>(v, more)
        }
        let to = from.laid_by(plan, self.laid(), &[]);
        grown(&mut self.kinds, to.rows)?;
        grown(&mut self.rows, to.rows)?;
        grown(&mut self.polys, to.polys)?;
        grown(&mut self.rings, to.rings)?;
        grown(&mut self.coords, to.coords)?;
        grown(&mut self.z, to.z)?;
        grown(&mut self.m, to.m)?;
        grown(&mut self.spilled, to.whole)?;
        let mut wholes = std::mem::take(&mut from.spilled);
        let moved = from.kinds.get(..take).unwrap_or(&from.kinds).iter().filter(|&&k| k & KIND == SPILLED).count();
        let rest = wholes.split_off(moved.min(wholes.len()));
        self.lay(from, plan, wholes.into_iter().map(Some).collect(), Vec::new());
        // Its rows kept whole are out already, so this takes out the rest of each row.
        from.remove_rows(0..take);
        from.spilled = rest;
        Ok(())
    }

    /// `laid` once the rows `plan` gives are added, `writes` in the places it gives them.
    fn laid_by(&self, plan: Plan<'_>, mut laid: Laid, writes: &[(usize, Option<Shape>)]) -> Laid {
        self.steps(plan, &mut |step| match step {
            Step::Run(run) => laid.add_copied(self, run),
            Step::Whole(k) => {
                let shape = self.spilled.get(k);
                laid.add(shape.map(Shape::geometry), shape.and_then(Shape::zm));
            }
            Step::Write(k) => {
                let shape = writes.get(k).and_then(|(_, s)| s.as_ref());
                laid.add(shape.map(Shape::geometry), shape.and_then(Shape::zm));
            }
        });
        laid
    }

    /// Copies of the rows kept whole that `plan` lays down, each at its place among them all.
    fn copied_wholes(&self, plan: Plan<'_>) -> Result<Vec<Option<Shape>>, TryReserveError> {
        let mut wholes = Vec::new();
        room::<Option<Shape>, Tries>(&mut wholes, self.spilled.len())?;
        wholes.resize_with(self.spilled.len(), || None);
        let mut refused = None;
        self.steps(plan, &mut |step| {
            if let Step::Whole(k) = step
                && refused.is_none()
                && let (Some(shape), Some(slot)) = (self.spilled.get(k), wholes.get_mut(k))
            {
                match Tries::copy(shape) {
                    Ok(copy) => *slot = Some(copy),
                    Err(e) => refused = Some(e),
                }
            }
        });
        refused.map_or(Ok(wholes), Err)
    }

    /// Adds the rows `plan` gives of `from`, in the room reserved for them ([`Shapes::laid_by`]):
    /// nothing grows. `wholes` are `from`'s rows kept whole, taken out of it or copied, and
    /// `writes` the rows written.
    fn lay(&mut self, from: &Shapes, plan: Plan<'_>, mut wholes: Vec<Option<Shape>>, mut writes: Vec<(usize, Option<Shape>)>) {
        #[cfg(test)]
        if let Plan::Write(_) = plan {
            REBUILDS.with(|n| n.set(n.get() + 1));
        }
        from.steps(plan, &mut |step| match step {
            Step::Run(run) => self.extend_from(from, run),
            Step::Whole(k) => self.push(wholes.get_mut(k).and_then(Option::take)),
            Step::Write(k) => self.push(writes.get_mut(k).and_then(|(_, s)| s.take())),
        });
    }

    /// The rows `plan` gives in order: runs of rows as they are, broken at each row written or
    /// left out and at each row kept whole.
    fn steps(&self, plan: Plan<'_>, f: &mut dyn FnMut(Step)) {
        let len = if let Plan::First(n) = plan { n.min(self.len()) } else { self.len() };
        let written = if let Plan::Write(rows) = plan { rows } else { &[] };
        let mut next = written.iter().enumerate().peekable();
        let (mut run, mut whole) = (0, 0);
        for i in 0..len {
            let write = next.next_if(|&(_, &r)| r == i).map(|(k, _)| k);
            let gone = matches!(plan, Plan::Keep(keep) if keep.get(i).is_some_and(|kept| !kept));
            let spilled = self.kind(i) == SPILLED;
            if write.is_some() || gone || spilled {
                if run < i {
                    f(Step::Run(run..i));
                }
                run = i.saturating_add(1);
            }
            if let Some(k) = write {
                f(Step::Write(k));
            } else if spilled && !gone {
                f(Step::Whole(whole));
            }
            whole += usize::from(spilled);
        }
        if run < len {
            f(Step::Run(run..len));
        }
    }

    /// Lays `shape` out in row `i`'s place, moving the rows after it along in their buffers: the
    /// growth is reserved first, so an error leaves the rows as they were. Kept whole as a push
    /// would keep it, with every offset within the limit once row `i`'s are gone.
    fn splice_in<R: Room>(&mut self, i: usize, shape: Option<Shape>) -> Result<(), R::Err> {
        let (polys, rings, coords) = self.ranges(i);
        let was = (polys.len(), rings.len(), coords.len());
        let n = shape.as_ref().map_or((0, 0, 0), |s| counts(s.geometry()));
        let fits_here = |len: usize, old: usize, new: usize| len.saturating_sub(old).checked_add(new).is_some_and(|t| t <= limit());
        let whole = shape.as_ref().is_some_and(|s| {
            let zm = s.zm();
            n.2 >= WHOLE_VERTICES
                || !fits_here(self.polys.len(), was.0, n.0)
                || !fits_here(self.rings.len(), was.1, n.1)
                || !fits_here(self.coords.len(), was.2, n.2)
                || !values_fit(zm.and_then(Zm::z), n.2)
                || !values_fit(zm.and_then(Zm::m), n.2)
        });
        // The row on its own, its offsets from 0: what goes in row `i`'s place.
        let mut one = Shapes::default();
        let spilled = match shape {
            Some(s) if whole => Some(s),
            s => {
                one.push_in::<R>(s)?;
                one.spilled.pop()
            }
        };
        let (np, nr, nc) = (one.polys.len(), one.rings.len(), one.coords.len());
        let at = self.spilled_before(i);
        let was_spilled = self.kind(i) == SPILLED;
        let more = |new: usize, old: usize| new.saturating_sub(old);
        edit_room::<u32, R>(&mut self.polys, more(np, was.0))?;
        edit_room::<u32, R>(&mut self.rings, more(nr, was.1))?;
        edit_room::<Coord, R>(&mut self.coords, more(nc, was.2))?;
        let total = self.coords.len().saturating_sub(was.2).saturating_add(nc);
        for (list, given) in [(&mut self.z, &one.z), (&mut self.m, &one.m)] {
            if !list.is_empty() {
                edit_room::<f64, R>(list, more(nc, was.2))?;
            } else if !given.is_empty() {
                edit_room::<f64, R>(list, total)?;
            }
        }
        if spilled.is_some() && !was_spilled {
            room::<Shape, R>(&mut self.spilled, 1)?;
        }
        // Nothing is allocated from here on.
        let kind = if spilled.is_some() { SPILLED } else { one.kinds.first().copied().unwrap_or(NONE) };
        if let Some(k) = self.kinds.get_mut(i) {
            *k = kind;
        }
        if let Some(end) = self.rows.get_mut(i) {
            *end = offset(polys.start.saturating_add(np));
        }
        shift(self.rows.get_mut(i.saturating_add(1)..).unwrap_or(&mut []), was.0, np);
        let after = polys.start.saturating_add(np);
        self.polys
            .splice(clamped(polys.clone(), self.polys.len()), one.polys.iter().map(|&e| offset((e as usize).saturating_add(rings.start))));
        shift(self.polys.get_mut(after..).unwrap_or(&mut []), was.1, nr);
        let after = rings.start.saturating_add(nr);
        self.rings
            .splice(clamped(rings.clone(), self.rings.len()), one.rings.iter().map(|&e| offset((e as usize).saturating_add(coords.start))));
        shift(self.rings.get_mut(after..).unwrap_or(&mut []), was.2, nc);
        self.coords.splice(clamped(coords.clone(), self.coords.len()), one.coords.iter().copied());
        for (list, given) in [(&mut self.z, &one.z), (&mut self.m, &one.m)] {
            if !list.is_empty() {
                let nan = std::iter::repeat_n(f64::NAN, if given.is_empty() { nc } else { 0 });
                list.splice(clamped(coords.clone(), list.len()), given.iter().copied().chain(nan));
            } else if !given.is_empty() {
                list.resize(coords.start, f64::NAN);
                list.extend_from_slice(given);
                list.resize(total, f64::NAN);
            }
        }
        match (was_spilled, spilled) {
            (true, Some(s)) => {
                if let Some(slot) = self.spilled.get_mut(at) {
                    *slot = s;
                }
            }
            (true, None) if at < self.spilled.len() => {
                self.spilled.remove(at);
            }
            (false, Some(s)) if at <= self.spilled.len() => self.spilled.insert(at, s),
            _ => {}
        }
        Ok(())
    }

    /// Writes `shape` over row `i` where it has as many polygons, rings and vertices in each as
    /// the row, of the same kind, with heights and measures where the row has them, a value for
    /// each vertex; false, and nothing changes, otherwise.
    pub(crate) fn overwrite(&mut self, i: usize, shape: Option<&Shape>) -> bool {
        let Some(shape) = shape else { return false };
        let (flags, kind) = (self.kinds.get(i).copied().unwrap_or(NONE), self.kind(i));
        let zm = shape.zm();
        let (z, m) = (zm.and_then(Zm::z), zm.and_then(Zm::m));
        let wanted = |has: bool, flag: u8| has == (flags & flag != 0);
        if !wanted(z.is_some(), HAS_Z) || !wanted(m.is_some(), HAS_M) {
            return false;
        }
        let (polys, rings, coords) = self.ranges(i);
        let mut parts: Vec<&[Coord]> = Vec::new();
        let same = match (kind, shape.geometry()) {
            (POINT, Geometry::Point(c)) => {
                parts.push(std::slice::from_ref(c));
                true
            }
            (POINTS, Geometry::MultiPoint(p)) => {
                parts.push(p);
                true
            }
            (LINE, Geometry::Line(p)) => {
                parts.extend(p.iter().map(Vec::as_slice));
                true
            }
            (POLYGON, Geometry::Polygon(p)) => {
                p.len() == polys.len()
                    && p.iter().enumerate().all(|(k, rings)| {
                        let at = polys.start.saturating_add(k);
                        parts.extend(rings.iter().map(Vec::as_slice));
                        start(&self.polys, at.saturating_add(1)).saturating_sub(start(&self.polys, at)) == rings.len()
                    })
            }
            _ => false,
        };
        let laid_out = same
            && parts.len() == rings.len()
            && parts.iter().zip(rings.clone()).all(|(points, r)| points.len() == self.ring(r).len())
            && values_fit(z, coords.len())
            && values_fit(m, coords.len());
        if !laid_out {
            return false;
        }
        let Some(to) = self.coords.get_mut(coords.clone()) else { return false };
        let mut at = to.iter_mut();
        for c in parts.into_iter().flatten() {
            if let Some(slot) = at.next() {
                *slot = *c;
            }
        }
        for (list, values) in [(&mut self.z, z), (&mut self.m, m)] {
            if let (Some(values), Some(to)) = (values, list.get_mut(coords.clone())) {
                to.iter_mut().zip(values).for_each(|(slot, v)| *slot = *v);
            }
        }
        true
    }

    /// Removes row `i`, moving those after it up in their buffers: nothing is allocated.
    pub(crate) fn remove(&mut self, i: usize) {
        self.remove_rows(i..i.saturating_add(1));
    }

    /// Removes rows `rows` (those past the end are none), moving those after them up in their
    /// buffers: nothing is allocated.
    pub(crate) fn remove_rows(&mut self, rows: Range<usize>) {
        let rows = clamped(rows, self.len());
        if rows.is_empty() {
            return;
        }
        let polys = start(&self.rows, rows.start)..start(&self.rows, rows.end);
        let rings = start(&self.polys, polys.start)..start(&self.polys, polys.end);
        let coords = start(&self.rings, rings.start)..start(&self.rings, rings.end);
        let spilled = self.spilled_before(rows.start)..self.spilled_before(rows.end);
        self.spilled.drain(clamped(spilled, self.spilled.len()));
        self.kinds.drain(rows.clone());
        self.rows.drain(clamped(rows.clone(), self.rows.len()));
        shift(self.rows.get_mut(rows.start..).unwrap_or(&mut []), polys.len(), 0);
        self.polys.drain(clamped(polys.clone(), self.polys.len()));
        shift(self.polys.get_mut(polys.start..).unwrap_or(&mut []), rings.len(), 0);
        self.rings.drain(clamped(rings.clone(), self.rings.len()));
        shift(self.rings.get_mut(rings.start..).unwrap_or(&mut []), coords.len(), 0);
        self.coords.drain(clamped(coords.clone(), self.coords.len()));
        for list in [&mut self.z, &mut self.m] {
            list.drain(clamped(coords.clone(), list.len()));
        }
    }

    /// The rows `keep` selects (a row past its end is kept), `count` of them, in a chunk of their
    /// own built to its size.
    pub(crate) fn kept(&self, keep: &[bool], count: usize) -> Shapes {
        let mut out = Shapes::default();
        out.kinds.reserve_exact(count);
        out.rows.reserve_exact(count);
        let is_kept = |i: usize| keep.get(i).copied().unwrap_or(true);
        let mut i = 0;
        while i < self.len() {
            let from = i;
            while i < self.len() && is_kept(i) {
                i += 1;
            }
            if i > from {
                out.extend_from(self, from..i);
            }
            i += 1;
        }
        out.fit();
        out
    }

    /// [`Shapes::kept`] of a chunk nothing else holds: the rows kept whole are moved, and where
    /// the room for a chunk of its own is refused, the other rows are taken out of its buffers
    /// instead, which allocates nothing.
    pub(crate) fn into_kept(mut self, keep: &[bool]) -> Shapes {
        let plan = Plan::Keep(keep);
        let mut out = Shapes::default();
        if out.try_reserve_laid(&self.laid_by(plan, Laid::default(), &[])).is_ok() {
            let wholes = std::mem::take(&mut self.spilled).into_iter().map(Some).collect();
            out.lay(&self, plan, wholes, Vec::new());
            return out;
        }
        let gone = |i: usize| keep.get(i).is_some_and(|kept| !kept);
        // From the end, so the rows still to be looked at stay where they are.
        let mut end = self.len();
        while end > 0 {
            let mut from = end;
            while from > 0 && gone(from - 1) {
                from -= 1;
            }
            self.remove_rows(from..end);
            end = from.saturating_sub(1);
        }
        self
    }

    /// What [`Shapes::kept`] of the same rows holds ([`Shapes::heap_bytes`]), worked out without
    /// building it: for telling what a copy of them takes before it is made. It follows the
    /// layout `kept` makes, which can differ from this chunk's: a run of kept rows holding one
    /// kept whole is added a row at a time, so such a row is laid flat where it now fits, and a
    /// row's heights or measures make a list only where they are given to a flat row (a run
    /// copied flat brings this chunk's list with it). A row kept whole is counted as it is here;
    /// its copy has no more spare room. A flat row the copy keeps whole is built to be measured.
    pub(crate) fn kept_bytes(&self, keep: &[bool], block: &impl Fn(usize) -> usize) -> usize {
        let is_kept = |i: usize| keep.get(i).copied().unwrap_or(true);
        let add = |a: (usize, usize, usize), n: (usize, usize, usize)| {
            (a.0.saturating_add(n.0), a.1.saturating_add(n.1), a.2.saturating_add(n.2))
        };
        // The copy's polygons, rings and vertices so far, its rows, those kept whole and their
        // bytes, and whether it has made its lists of heights and of measures.
        let mut at = (0usize, 0usize, 0usize);
        let (mut rows, mut spilled, mut whole) = (0usize, 0usize, 0usize);
        let (mut z, mut m) = (false, false);
        let mut i = 0;
        while i < self.len() {
            let from = i;
            while i < self.len() && is_kept(i) {
                i += 1;
            }
            if i > from {
                rows += i - from;
                let polys = start(&self.rows, from)..start(&self.rows, i);
                let rings = start(&self.polys, polys.start)..start(&self.polys, polys.end);
                let coords = start(&self.rings, rings.start)..start(&self.rings, rings.end);
                let n = (polys.len(), rings.len(), coords.len());
                let spills = self.kinds.get(from..i).unwrap_or(&[]).iter().any(|&k| k & KIND == SPILLED);
                if !spills && fits_in(at, n) {
                    at = add(at, n);
                    z |= !self.z.is_empty() && at.2 > 0;
                    m |= !self.m.is_empty() && at.2 > 0;
                } else {
                    for row in from..i {
                        let (n, has_z, has_m, values_fit) = match (self.kind(row), self.spilled_at(row)) {
                            (NONE, _) => continue,
                            (SPILLED, Some(shape)) => {
                                let n = counts(shape.geometry());
                                let zm = shape.zm();
                                let (rz, rm) = (zm.and_then(Zm::z), zm.and_then(Zm::m));
                                (n, rz.is_some(), rm.is_some(), values_fit(rz, n.2) && values_fit(rm, n.2))
                            }
                            (SPILLED, None) => continue,
                            _ => {
                                let flags = self.kinds.get(row).copied().unwrap_or(NONE);
                                (self.counts(row), flags & HAS_Z != 0, flags & HAS_M != 0, true)
                            }
                        };
                        if n.2 < WHOLE_VERTICES && fits_in(at, n) && values_fit {
                            at = add(at, n);
                            z |= has_z && at.2 > 0;
                            m |= has_m && at.2 > 0;
                        } else {
                            spilled += 1;
                            // A row kept whole here is copied as it is. One laid flat here is
                            // kept whole in the copy where rows laid flat only there (kept whole
                            // here) took the room before it, which happens only past the
                            // offsets' reach: it is built, as the copy builds it, to be measured.
                            whole = whole.saturating_add(match self.spilled_at(row).filter(|_| self.kind(row) == SPILLED) {
                                Some(shape) => crate::columns::CellBytes::heap_bytes(shape, block),
                                None => self.shape(row).as_ref().map_or(0, |shape| crate::columns::CellBytes::heap_bytes(shape, block)),
                            });
                        }
                    }
                }
            }
            i += 1;
        }
        let (polys, rings, coords) = at;
        let values = |made: bool| if made { coords } else { 0 };
        [
            rows,
            rows.saturating_mul(4),
            polys.saturating_mul(4),
            rings.saturating_mul(4),
            coords.saturating_mul(size_of::<Coord>()),
            values(z).saturating_mul(8),
            values(m).saturating_mul(8),
            spilled.saturating_mul(size_of::<Shape>()),
        ]
        .into_iter()
        .fold(whole, |n, bytes| n.saturating_add(block(bytes)))
    }

    /// Frees spare room: what a chunk built whole, or left at under half its rows, keeps.
    pub(crate) fn fit(&mut self) {
        self.kinds.shrink_to_fit();
        self.rows.shrink_to_fit();
        self.polys.shrink_to_fit();
        self.rings.shrink_to_fit();
        self.coords.shrink_to_fit();
        self.z.shrink_to_fit();
        self.m.shrink_to_fit();
        self.spilled.shrink_to_fit();
    }

    /// [`Shapes::fit`], giving an allocation error back where moving a buffer into a smaller one
    /// is refused, with the buffers moved so far moved.
    pub(crate) fn try_fit(&mut self) -> Result<(), TryReserveError> {
        fn fit<T>(v: &mut Vec<T>) -> Result<(), TryReserveError> {
            if v.capacity() > v.len() {
                let mut smaller = Vec::new();
                smaller.try_reserve_exact(v.len())?;
                smaller.append(v);
                *v = smaller;
            }
            Ok(())
        }
        fit(&mut self.kinds)?;
        fit(&mut self.rows)?;
        fit(&mut self.polys)?;
        fit(&mut self.rings)?;
        fit(&mut self.coords)?;
        fit(&mut self.z)?;
        fit(&mut self.m)?;
        fit(&mut self.spilled)
    }

    /// The most [`Shapes::try_fit`] holds beside the chunk at once: it moves one buffer at a time
    /// into a smaller one, so the largest of those, as `block` rounds it.
    pub(crate) fn fit_peak_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        fn smaller<T>(v: &Vec<T>, block: &impl Fn(usize) -> usize) -> usize {
            if v.capacity() > v.len() { block(v.len().saturating_mul(size_of::<T>())) } else { 0 }
        }
        [
            smaller(&self.kinds, block),
            smaller(&self.rows, block),
            smaller(&self.polys, block),
            smaller(&self.rings, block),
            smaller(&self.coords, block),
            smaller(&self.z, block),
            smaller(&self.m, block),
            smaller(&self.spilled, block),
        ]
        .into_iter()
        .max()
        .unwrap_or(0)
    }

    /// Every row, in order, the rows kept whole moved out rather than copied.
    pub(crate) fn into_shapes(mut self) -> impl Iterator<Item = Option<Shape>> {
        let mut whole = std::mem::take(&mut self.spilled).into_iter();
        (0..self.len()).map(move |i| if self.kind(i) == SPILLED { whole.next() } else { self.shape(i) })
    }
}

#[cfg(test)]
impl Shapes {
    /// Where its kinds are kept, to tell whether a buffer moved.
    pub(crate) fn kinds_ptr(&self) -> *const u8 {
        self.kinds.as_ptr()
    }
}

/// A row's geometry as a document saves it ([`Shapes::saved`]): a [`Geometry`]'s own
/// serialization, to the byte, written from a chunk's buffers.
pub(crate) enum Saved<'a> {
    Point(&'a Coord),
    /// Row `.1` of these: points, a line or polygons.
    Flat(&'a Shapes, usize),
    /// A row kept whole.
    Whole(&'a Geometry),
}

impl serde::Serialize for Saved<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use crate::geometry_limit::{write_points, write_polygon_runs, write_runs};
        let (shapes, i) = match self {
            Saved::Point(c) => return s.serialize_newtype_variant("Geometry", 0, "Point", c),
            Saved::Whole(g) => return serde::Serialize::serialize(g, s),
            Saved::Flat(shapes, i) => (*shapes, *i),
        };
        let (polys, rings, coords) = shapes.ranges(i);
        let ring = move |r: usize| shapes.ring(r);
        match shapes.kind(i) {
            POINTS => {
                struct Points<'a>(&'a [Coord]);
                impl serde::Serialize for Points<'_> {
                    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                        write_points(self.0, s)
                    }
                }
                s.serialize_newtype_variant("Geometry", 1, "MultiPoint", &Points(shapes.coords.get(coords).unwrap_or(&[])))
            }
            LINE => {
                struct Parts<R>(R);
                impl<'a, R: ExactSizeIterator<Item = &'a [Coord]> + Clone> serde::Serialize for Parts<R> {
                    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                        write_runs(self.0.clone(), s)
                    }
                }
                s.serialize_newtype_variant("Geometry", 2, "Line", &Parts(rings.map(ring)))
            }
            _ => {
                struct Polygons<P>(P);
                impl<'a, P, R> serde::Serialize for Polygons<P>
                where
                    P: ExactSizeIterator<Item = R> + Clone,
                    R: ExactSizeIterator<Item = &'a [Coord]> + Clone,
                {
                    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                        write_polygon_runs(self.0.clone(), s)
                    }
                }
                let rings_of = move |p: usize| (start(&shapes.polys, p)..start(&shapes.polys, p.saturating_add(1))).map(ring);
                s.serialize_newtype_variant("Geometry", 3, "Polygon", &Polygons(polys.map(rings_of)))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn c(x: f64, y: f64) -> Coord {
        Coord::new(x, y)
    }

    /// Every kind, empty parts and rings, NaN and -0.0, rows without geometry, and heights.
    fn rows() -> Vec<Option<Shape>> {
        let square = vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)];
        let tall = |g: Geometry, z: Vec<f64>, m: Option<Vec<f64>>| Shape::with_zm(g, Zm::new(Some(z), m).unwrap()).unwrap();
        vec![
            Some(Shape::flat(Geometry::Point(c(f64::NAN, -0.0)))),
            None,
            Some(Shape::flat(Geometry::MultiPoint(vec![]))),
            Some(Shape::flat(Geometry::MultiPoint(vec![c(1.0, 2.0), c(3.0, 4.0)]))),
            Some(Shape::flat(Geometry::Line(vec![]))),
            Some(Shape::flat(Geometry::Line(vec![vec![], vec![c(0.0, 0.0), c(5.0, 5.0)]]))),
            Some(tall(Geometry::Line(vec![vec![c(0.0, 0.0), c(5.0, 5.0)]]), vec![1.0, f64::NAN], Some(vec![-0.0, 2.0]))),
            Some(Shape::flat(Geometry::Polygon(vec![]))),
            Some(Shape::flat(Geometry::Polygon(vec![vec![], vec![square.clone()]]))),
            // An unclosed ring.
            Some(tall(Geometry::Polygon(vec![vec![square[..3].to_vec()]]), vec![7.0, 8.0, 9.0], None)),
            Some(tall(Geometry::Point(c(1.0, 1.0)), vec![3.0], None)),
            None,
        ]
    }

    /// Two shapes the same, bit for bit (NaN equal to itself, -0 not 0).
    fn same(a: &Option<Shape>, b: &Option<Shape>) -> bool {
        format!("{a:?}") == format!("{b:?}") && a.as_ref().map(|s| s.zm()) == b.as_ref().map(|s| s.zm())
    }

    fn all_same(a: &[Option<Shape>], s: &Shapes) {
        assert_eq!(a.len(), s.len());
        for (i, want) in a.iter().enumerate() {
            assert!(same(want, &s.shape(i)), "row {i}: {want:?} != {:?}", s.shape(i));
            let geometry = s.geometry(i);
            assert_eq!(format!("{:?}", want.as_ref().map(Shape::geometry)), format!("{:?}", geometry.as_deref()), "row {i}");
            assert_eq!(want.as_ref().and_then(Shape::zm), s.zm(i).as_deref(), "row {i}");
            assert_eq!(want.as_ref().is_some_and(|w| w.zm().is_some()), s.has_zm(i), "row {i}");
        }
    }

    #[test]
    fn heights_or_measures_short_of_the_vertices_are_never_written_past_them() {
        let line = |at: f64| Geometry::Line(vec![vec![c(at, at), c(at + 1.0, at + 1.0), c(at + 2.0, at + 2.0)]]);
        let values = |z: bool, v: Vec<f64>| if z { Zm::new(Some(v), None) } else { Zm::new(None, Some(v)) }.unwrap();
        for z in [true, false] {
            let full = Shape::with_zm(line(0.0), values(z, vec![1.0, 2.0, 3.0])).unwrap();
            let rows = vec![Some(full.clone()), Some(Shape::flat(Geometry::Point(c(9.0, 9.0)))), Some(full)];
            let mut s = Shapes::of(rows.clone());
            // Two values for three vertices: no constructor a caller has makes one, a stored
            // entry could.
            let short = Shape::stored(line(5.0), values(z, vec![7.0, 8.0]));
            assert!(!s.overwrite(0, Some(&short)), "not written over the row");
            all_same(&rows, &s);
            // Put in its place, it is kept whole, as it was given, and the rows after it keep
            // their own heights.
            s.replace(0, Some(short.clone()));
            let mut want = rows.clone();
            want[0] = Some(short);
            all_same(&want, &s);
            assert_eq!(s.spilled.len(), 1);
        }
    }

    /// The buffers hang together: a height and a measure list empty or one a vertex, offsets
    /// within the limit and in order, and an entry kept whole for each row marked so.
    fn consistent(s: &Shapes) {
        for list in [&s.z, &s.m] {
            assert!(list.is_empty() || list.len() == s.coords.len(), "{} values for {} vertices", list.len(), s.coords.len());
        }
        assert_eq!(s.rows.len(), s.kinds.len());
        for (ends, of) in [(&s.rows, s.polys.len()), (&s.polys, s.rings.len()), (&s.rings, s.coords.len())] {
            assert!(ends.windows(2).all(|w| w[0] <= w[1]) && ends.last().is_none_or(|&e| e as usize == of), "{ends:?} of {of}");
        }
        assert!(s.coords.len() <= limit() && s.rings.len() <= limit() && s.polys.len() <= limit());
        assert_eq!(s.kinds.iter().filter(|&&k| k & KIND == SPILLED).count(), s.spilled.len());
    }

    /// Replacing, removing and adding rows at random, over every kind, with and without heights
    /// and measures, rows kept whole and a tiny offset limit, keeps the rows a plain list of them
    /// would.
    #[test]
    fn edits_in_place_keep_the_rows_a_list_would() {
        let mut seed = 0x9E37_79B9_7F4A_7C15u64;
        let mut next = move |n: usize| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % n.max(1) as u64) as usize
        };
        let mut pool = rows();
        // Lines and polygons of a few parts, with heights, measures, both or neither; and a row
        // whose heights are short of its vertices, which is kept whole.
        for k in 0..12 {
            let ring = |n: usize, at: f64| (0..n).map(|i| c(at + i as f64, at * 2.0 - i as f64)).collect::<Vec<_>>();
            let g = if k % 2 == 0 {
                Geometry::Line((0..1 + k % 3).map(|p| ring(2 + p + k, k as f64)).collect())
            } else {
                Geometry::Polygon((0..1 + k % 2).map(|p| (0..1 + k % 3).map(|r| ring(4 + r + p, -(k as f64))).collect()).collect())
            };
            let n = g.coord_count();
            let values = |on: bool, base: f64| on.then(|| (0..n).map(|i| base + i as f64).collect::<Vec<_>>());
            let (z, m) = (values(k % 4 < 2, 100.0), values(k % 4 == 1 || k % 4 == 3, -50.0));
            pool.push(Some(if z.is_none() && m.is_none() { Shape::flat(g) } else { Shape::with_zm(g, Zm::new(z, m).unwrap()).unwrap() }));
        }
        pool.push(Some(Shape::stored(
            Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 1.0), c(2.0, 2.0)]]),
            Zm::new(Some(vec![1.0]), None).unwrap(),
        )));
        for limit in [u32::MAX as usize, 6, 20] {
            LIMIT.with(|l| l.set(limit));
            for start in [0, 5, pool.len()] {
                let mut want: Vec<Option<Shape>> = pool.iter().take(start).cloned().collect();
                let mut s = Shapes::of(want.clone());
                for step in 0..400 {
                    let row = pool[next(pool.len())].clone();
                    match next(4) {
                        0 | 1 if !want.is_empty() => {
                            let i = next(want.len());
                            let row = if next(8) == 0 { None } else { row };
                            assert!(same(&s.replace(i, row.clone()).unwrap(), &want[i]), "limit {limit}, step {step}: replaced");
                            want[i] = row;
                        }
                        2 if !want.is_empty() => {
                            let i = next(want.len());
                            s.remove(i);
                            want.remove(i);
                        }
                        _ if want.len() < 40 => {
                            s.push(row.clone());
                            want.push(row);
                        }
                        _ => {}
                    }
                    consistent(&s);
                    all_same(&want, &s);
                }
            }
        }
        LIMIT.with(|l| l.set(u32::MAX as usize));
    }

    /// A row is removed in its buffers: none of them is allocated again or moved.
    #[test]
    fn removing_rows_allocates_nothing() {
        for limit in [u32::MAX as usize, 6] {
            LIMIT.with(|l| l.set(limit));
            let mut want = rows();
            let mut s = Shapes::of(want.clone());
            let buffers = |s: &Shapes| {
                [
                    (s.kinds.as_ptr() as usize, s.kinds.capacity()),
                    (s.rows.as_ptr() as usize, s.rows.capacity()),
                    (s.polys.as_ptr() as usize, s.polys.capacity()),
                    (s.rings.as_ptr() as usize, s.rings.capacity()),
                    (s.coords.as_ptr() as usize, s.coords.capacity()),
                    (s.z.as_ptr() as usize, s.z.capacity()),
                    (s.m.as_ptr() as usize, s.m.capacity()),
                    (s.spilled.as_ptr() as usize, s.spilled.capacity()),
                ]
            };
            let before = buffers(&s);
            for i in [3, 0, 7, 2, 2, 0] {
                s.remove(i);
                want.remove(i);
                assert_eq!(buffers(&s), before, "limit {limit}: after removing row {i}");
                consistent(&s);
                all_same(&want, &s);
            }
        }
        LIMIT.with(|l| l.set(u32::MAX as usize));
    }

    /// A row lengthened in a fitted chunk grows each full buffer by an eighth, or to what it
    /// needs if more, never by doubling.
    #[test]
    fn a_longer_row_grows_its_buffers_by_an_eighth() {
        let tall = |n: usize, at: f64| {
            let line = Geometry::Line(vec![(0..n).map(|i| Coord::new(i as f64, at)).collect()]);
            let zm = Zm::new(Some(vec![1.0; n]), Some(vec![2.0; n])).unwrap();
            Some(Shape::with_zm(line, zm).unwrap())
        };
        // One vertex more than a row had, then far more than an eighth of the chunk.
        for longer in [11, 2_000] {
            let mut want: Vec<Option<Shape>> = (0..100).map(|i| tall(10, f64::from(i))).collect();
            let mut s = Shapes::of(want.clone());
            s.fit();
            let caps = |s: &Shapes| [s.polys.capacity(), s.rings.capacity(), s.coords.capacity(), s.z.capacity(), s.m.capacity()];
            let lens = |s: &Shapes| [s.polys.len(), s.rings.len(), s.coords.len(), s.z.len(), s.m.len()];
            let before = caps(&s);
            assert_eq!(before, lens(&s), "fitted");
            s.replace(50, tall(longer, 50.0));
            want[50] = tall(longer, 50.0);
            consistent(&s);
            all_same(&want, &s);
            for ((cap, len), was) in caps(&s).into_iter().zip(lens(&s)).zip(before) {
                assert!(cap <= len + was / 8, "{longer} vertices: capacity {cap} for {len}, was {was}");
            }
            assert!(s.coords.capacity() > before[2], "the vertices grew");
        }
    }

    /// A chunk is built again in the room worked out for it, rows kept whole and rows past the
    /// offsets' reach included, and a refusal of any of it gives the writes back.
    #[test]
    fn a_rebuild_is_laid_out_as_it_is_reserved() {
        let line = |n: usize, at: f64| Some(Shape::flat(Geometry::Line(vec![(0..n).map(|i| c(i as f64, at)).collect()])));
        for limit in [u32::MAX as usize, 9] {
            LIMIT.with(|l| l.set(limit));
            let mut all = rows();
            all.insert(3, line(WHOLE_VERTICES, 1.0));
            all.extend(rows());
            let s = Shapes::of(all.clone());
            // The first written row is short, so rows this chunk keeps whole may fit in the next.
            let writes = || vec![(1, line(2, 2.0)), (6, None), (all.len() - 2, line(4, 3.0))];
            let mut want = all.clone();
            writes().into_iter().for_each(|(i, shape)| want[i] = shape);
            let mut refused = 0;
            for left in 0.. {
                assert!(left < 200, "never built");
                TRIES_LEFT.with(|n| n.set(left));
                let built = s.rebuilt(writes());
                let mut owned = s.clone();
                TRIES_LEFT.with(|n| n.set(left));
                let rebuilt = owned.rebuild(writes());
                TRIES_LEFT.with(|n| n.set(usize::MAX));
                consistent(&owned);
                match rebuilt {
                    Ok(()) => {
                        all_same(&want, &owned);
                        assert_eq!(owned.fit_peak_bytes(&|n| n + 1), 0, "limit {limit}: no buffer grew past its room");
                    }
                    Err(back) => {
                        assert_eq!(format!("{back:?}"), format!("{:?}", writes()));
                        all_same(&all, &owned);
                    }
                }
                match built {
                    Ok(built) => {
                        consistent(&built);
                        all_same(&want, &built);
                        assert_eq!(built.fit_peak_bytes(&|n| n + 1), 0, "limit {limit}: no buffer grew past its room");
                        break;
                    }
                    Err(back) => {
                        refused += 1;
                        assert_eq!(format!("{back:?}"), format!("{:?}", writes()));
                    }
                }
            }
            assert!(refused > 1);
        }
        LIMIT.with(|l| l.set(u32::MAX as usize));
    }

    /// Rewriting, removing and joining rows of chunks nothing else holds moves the rows kept whole
    /// that stay: their vertices are where they were, not in a copy.
    #[test]
    fn rows_kept_whole_are_moved_when_the_chunk_is_owned() {
        let line = |n: usize, at: f64| Some(Shape::flat(Geometry::Line(vec![(0..n).map(|i| c(i as f64, at)).collect()])));
        let at = |s: &Shapes| -> Vec<*const Coord> {
            let first = |shape: &Shape| match shape.geometry() {
                Geometry::Line(parts) => parts[0].as_ptr(),
                _ => std::ptr::null(),
            };
            s.spilled.iter().map(first).collect()
        };
        let rows =
            || vec![line(3, 0.0), line(WHOLE_VERTICES, 1.0), line(4, 2.0), line(WHOLE_VERTICES + 1, 3.0), line(5, 4.0), line(6, 5.0)];

        let mut s = Shapes::of(rows());
        let before = at(&s);
        s.rebuild(vec![(0, line(2, 9.0)), (2, line(9, 9.0)), (4, None)]).unwrap();
        assert_eq!(at(&s), before, "written");
        all_same(&[line(2, 9.0), line(WHOLE_VERTICES, 1.0), line(9, 9.0), line(WHOLE_VERTICES + 1, 3.0), None, line(6, 5.0)], &s);
        // One of them written: the other is moved.
        s.rebuild(vec![(0, line(3, 9.0)), (1, line(2, 1.0)), (2, None)]).unwrap();
        assert_eq!(at(&s), before[1..], "one written");

        // Replaced one at a time, by a flat row, by one kept whole and by none: given back as it was.
        for new in [line(2, 9.0), line(WHOLE_VERTICES, 9.0), None] {
            let mut s = Shapes::of(rows());
            let before = at(&s);
            let old = s.replace(3, new.clone()).unwrap();
            let Some(Geometry::Line(parts)) = old.as_ref().map(Shape::geometry) else { panic!("a line") };
            assert_eq!(parts[0].as_ptr(), before[1], "replaced");
            assert_eq!(at(&s)[0], before[0], "the other");
            all_same(&[line(3, 0.0), line(WHOLE_VERTICES, 1.0), line(4, 2.0), new, line(5, 4.0), line(6, 5.0)], &s);
            consistent(&s);
        }

        let s = Shapes::of(rows());
        let before = at(&s);
        let kept = s.into_kept(&[true, false, true, true, false, true]);
        assert_eq!(at(&kept), before[1..], "removed");
        all_same(&[line(3, 0.0), line(4, 2.0), line(WHOLE_VERTICES + 1, 3.0), line(6, 5.0)], &kept);

        let (mut left, mut right) = (Shapes::of(rows()), Shapes::of(rows()));
        let (l, r) = (at(&left), at(&right));
        left.try_move_from(&mut right, 3).unwrap();
        assert_eq!(at(&left), [l[0], l[1], r[0]], "joined");
        assert_eq!(at(&right), r[1..], "left behind");
        all_same(&rows().into_iter().chain(rows().into_iter().take(3)).collect::<Vec<_>>(), &left);
        all_same(&rows()[3..], &right);
        consistent(&left);
        consistent(&right);
    }

    /// The rows kept out of a chunk nothing else holds are those [`Shapes::kept`] copies, for
    /// every choice of rows, whichever allocation is refused.
    #[test]
    fn rows_are_kept_in_place_when_a_copy_is_refused() {
        for limit in [u32::MAX as usize, 6] {
            LIMIT.with(|l| l.set(limit));
            let all = rows();
            let s = Shapes::of(all.clone());
            for mask in 0u32..1 << s.len() {
                let keep: Vec<bool> = (0..s.len()).map(|i| mask & (1 << i) != 0).collect();
                let want: Vec<_> = all.iter().zip(&keep).filter(|(_, k)| **k).map(|(r, _)| r.clone()).collect();
                for left in [0, 1 + mask as usize % 9] {
                    let owned = s.clone();
                    TRIES_LEFT.with(|n| n.set(left));
                    let kept = owned.into_kept(&keep);
                    TRIES_LEFT.with(|n| n.set(usize::MAX));
                    consistent(&kept);
                    all_same(&want, &kept);
                    if left > 8 {
                        assert_eq!(kept.fit_peak_bytes(&|n| n + 1), 0, "in the room reserved");
                    }
                }
            }
        }
        LIMIT.with(|l| l.set(u32::MAX as usize));
    }

    /// [`Shapes::kept_bytes`] is what [`Shapes::kept`] holds, for every choice of rows, with
    /// the offsets' reach as large as a `u32` and so small that rows are kept whole.
    #[test]
    fn kept_bytes_is_what_kept_holds() {
        let block = |n: usize| n.next_multiple_of(16);
        for limit in [u32::MAX as usize, 6] {
            LIMIT.with(|l| l.set(limit));
            let s = Shapes::of(rows());
            for mask in 0u32..1 << s.len() {
                let keep: Vec<bool> = (0..s.len()).map(|i| mask & (1 << i) != 0).collect();
                let count = keep.iter().filter(|k| **k).count();
                assert_eq!(s.kept_bytes(&keep, &block), s.kept(&keep, count).heap_bytes(&block), "limit {limit}, rows {mask:b}");
            }
        }
        LIMIT.with(|l| l.set(u32::MAX as usize));
    }

    /// A chunk with heights where no kept row has any: added a row at a time (a run holding a row
    /// kept whole), the copy makes no list of heights, and none is counted.
    #[test]
    fn heights_no_kept_row_has_are_not_counted() {
        LIMIT.with(|l| l.set(3));
        let tall = Shape::with_zm(Geometry::Point(c(1.0, 1.0)), Zm::new(Some(vec![3.0]), None).unwrap()).unwrap();
        let long = Shape::flat(Geometry::MultiPoint(vec![c(0.0, 0.0), c(1.0, 1.0), c(2.0, 2.0), c(3.0, 3.0)]));
        let s = Shapes::of(vec![Some(tall), Some(Shape::flat(Geometry::Point(c(2.0, 2.0)))), Some(long)]);
        assert!(!s.z.is_empty() && !s.spilled.is_empty());
        let keep = [false, true, true];
        let kept = s.kept(&keep, 2);
        assert!(kept.z.is_empty());
        let block = |n: usize| n.next_multiple_of(16);
        assert_eq!(s.kept_bytes(&keep, &block), kept.heap_bytes(&block));
        LIMIT.with(|l| l.set(u32::MAX as usize));
    }

    /// A push refused at any allocation leaves the chunk as it was: heights it began for the rows
    /// before (a list there was none of) go with it when its measures are refused.
    #[test]
    fn a_refused_push_leaves_no_heights_behind() {
        let tall = || {
            let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 1.0)]]);
            Some(Shape::with_zm(line, Zm::new(Some(vec![1.0, 2.0]), Some(vec![3.0, 4.0])).unwrap()).unwrap())
        };
        let mut refused = 0;
        for left in 0.. {
            assert!(left < 50, "the push never went through");
            let mut s = Shapes::of(vec![Some(Shape::flat(Geometry::Line(vec![vec![c(0.0, 0.0), c(5.0, 5.0)]])))]);
            s.fit();
            let before = format!("{s:?}");
            TRIES_LEFT.with(|n| n.set(left));
            let pushed = s.try_push(tall());
            TRIES_LEFT.with(|n| n.set(usize::MAX));
            if pushed.is_err() {
                refused += 1;
                assert_eq!(format!("{s:?}"), before, "refused after {left}");
                assert!(s.z.is_empty() && s.m.is_empty());
                continue;
            }
            consistent(&s);
            break;
        }
        assert!(refused > 0);
    }

    #[test]
    fn every_row_comes_back_as_it_was_given() {
        let rows = rows();
        let s = Shapes::of(rows.clone());
        all_same(&rows, &s);
        assert!(s.spilled.is_empty());
        // Edits, removals, cuts and copies.
        let mut edited = s.clone();
        let mut want = rows.clone();
        for (i, to) in [(5, 9), (0, 3), (9, 1), (6, 6), (8, 2)] {
            let shape = rows[to].clone();
            assert!(same(&edited.replace(i, shape.clone()).unwrap(), &want[i]));
            want[i] = shape;
            all_same(&want, &edited);
        }
        edited.remove(4);
        want.remove(4);
        all_same(&want, &edited);
        let mut front = Shapes::default();
        front.try_extend_from(&edited, 0..3).unwrap();
        edited.remove_rows(0..3);
        all_same(&want[..3], &front);
        all_same(&want[3..], &edited);
        consistent(&edited);
        let keep: Vec<bool> = (0..rows.len()).map(|i| i % 3 != 1).collect();
        let kept: Vec<_> = rows.iter().zip(&keep).filter(|(_, k)| **k).map(|(r, _)| r.clone()).collect();
        all_same(&kept, &s.kept(&keep, kept.len()));
        // What the copy holds, told before it is made.
        let block = |n: usize| n;
        assert_eq!(s.kept_bytes(&keep, &block), s.kept(&keep, kept.len()).heap_bytes(&block));
        let mut joined = s.clone();
        joined.extend_from(&s, 2..7);
        let mut both = rows.clone();
        both.extend(rows[2..7].iter().cloned());
        all_same(&both, &joined);
        joined.truncate(4);
        all_same(&rows[..4], &joined);
        assert_eq!(s.replace_out_of_range(), None);
    }

    impl Shapes {
        fn replace_out_of_range(&self) -> Option<Option<Shape>> {
            self.clone().replace(self.len(), None)
        }
    }

    #[test]
    fn a_chunk_without_heights_keeps_none() {
        let s = Shapes::of(rows().into_iter().map(|r| r.map(|s| Shape::flat(s.into_parts().0))));
        assert!(s.z.is_empty() && s.m.is_empty());
        assert!((0..s.len()).all(|i| !s.has_zm(i)));
    }

    #[test]
    fn rows_past_the_offsets_reach_are_kept_whole() {
        LIMIT.with(|l| l.set(6));
        let rows = rows();
        let mut s = Shapes::of(rows.clone());
        assert!(!s.spilled.is_empty());
        assert!(s.coords.len() <= 6 && s.rings.len() <= 6 && s.polys.len() <= 6);
        all_same(&rows, &s);
        let mut want = rows.clone();
        s.replace(0, rows[8].clone());
        want[0] = rows[8].clone();
        all_same(&want, &s);
        s.remove(1);
        want.remove(1);
        all_same(&want, &s);
        let keep: Vec<bool> = (0..want.len()).map(|i| i % 2 == 0).collect();
        let kept: Vec<_> = want.iter().zip(&keep).filter(|(_, k)| **k).map(|(r, _)| r.clone()).collect();
        all_same(&kept, &s.kept(&keep, kept.len()));
        let block = |n: usize| n.next_multiple_of(16);
        assert_eq!(s.kept_bytes(&keep, &block), s.kept(&keep, kept.len()).heap_bytes(&block), "rows kept whole too");
        LIMIT.with(|l| l.set(u32::MAX as usize));
    }

    #[test]
    fn readers_in_place_match_the_built_geometry() {
        for limit in [u32::MAX as usize, 6] {
            LIMIT.with(|l| l.set(limit));
            let rows = rows();
            let s = Shapes::of(rows.clone());
            for (i, want) in rows.iter().enumerate() {
                let g = want.as_ref().map(Shape::geometry);
                let mut walked = Vec::new();
                match s.vertices(i) {
                    Ok(v) => walked.extend_from_slice(v),
                    Err(whole) => whole.into_iter().for_each(|w| w.geometry().for_each_coord(|c| walked.push(c))),
                }
                let mut built = Vec::new();
                if let Some(g) = g {
                    g.for_each_coord(|c| built.push(c));
                }
                assert_eq!(format!("{walked:?}"), format!("{built:?}"), "row {i}, limit {limit}");
                assert_eq!(s.geometry_kind(i), g.map(Geometry::kind), "row {i}, limit {limit}");
                assert_eq!(s.is_multi_point(i), matches!(g, Some(Geometry::MultiPoint(_))), "row {i}, limit {limit}");
            }
        }
        LIMIT.with(|l| l.set(u32::MAX as usize));
    }

    /// What a document saves for row `i`: its geometry, heights and measures as JSON, and whether
    /// each limit `within` is given lets it be written.
    fn saved_as(geometry: &impl serde::Serialize, lists: (Option<&[f64]>, Option<&[f64]>)) -> (String, Vec<bool>) {
        let json = serde_json::to_string(&(geometry, lists)).unwrap();
        let fits = (0..400)
            .step_by(8)
            .map(|limit| crate::geometry_limit::within(limit, || serde_json::to_string(geometry).is_ok()).is_ok())
            .collect();
        (json, fits)
    }

    fn saves_as_built(want: &[Option<Shape>], s: &Shapes) {
        for (i, want) in want.iter().enumerate() {
            let zm = want.as_ref().and_then(Shape::zm);
            let built = saved_as(&want.as_ref().map(Shape::geometry), (zm.and_then(Zm::z), zm.and_then(Zm::m)));
            assert_eq!(built, saved_as(&s.saved(i), s.saved_lists(i)), "row {i}");
        }
    }

    #[test]
    fn rows_save_from_the_buffers_as_their_geometry_would() {
        let rows = rows();
        saves_as_built(&rows, &Shapes::of(rows.clone()));
        // Kept whole.
        LIMIT.with(|l| l.set(6));
        let spilled = Shapes::of(rows.clone());
        LIMIT.with(|l| l.set(u32::MAX as usize));
        assert!(!spilled.spilled.is_empty());
        saves_as_built(&rows, &spilled);
        // Rows without heights beside rows with them, which keep NaN for theirs.
        let mixed = [rows[3].clone(), rows[10].clone(), rows[5].clone(), rows[6].clone(), None];
        saves_as_built(&mixed, &Shapes::of(mixed.clone()));
    }

    #[test]
    fn a_large_row_is_kept_whole_and_read_without_a_copy() {
        let line = |n: usize| Some(Shape::flat(Geometry::Line(vec![(0..n).map(|i| c(i as f64, 0.0)).collect()])));
        let rows = vec![line(WHOLE_VERTICES - 1), line(WHOLE_VERTICES), line(2)];
        let s = Shapes::of(rows.clone());
        all_same(&rows, &s);
        saves_as_built(&rows, &s);
        assert_eq!(s.spilled.len(), 1);
        assert!(matches!(s.geometry(1), Some(std::borrow::Cow::Borrowed(_))));
        assert!(matches!(s.geometry(0), Some(std::borrow::Cow::Owned(_))));
        // Counted for a reader's budget as the row's own vectors, held from then on.
        let block = |n: usize| n;
        let mut grown = Shapes::default();
        let (added, _, transient) = grown.push_bytes(rows[1].as_ref(), 0, &block);
        assert_eq!(transient, 0, "its vectors move in");
        let before = grown.heap_bytes(&block);
        grown.push(rows[1].clone());
        assert_eq!(grown.heap_bytes(&block) - before, added);
    }

    #[test]
    fn rows_map_their_vertices_as_their_geometry_would() {
        let f = |c: Coord| Coord::new(c.x * 2.0 + 1.0, -c.y);
        let rows = rows();
        for s in [Shapes::of(rows.clone()), {
            LIMIT.with(|l| l.set(6));
            let spilled = Shapes::of(rows.clone());
            LIMIT.with(|l| l.set(u32::MAX as usize));
            spilled
        }] {
            for (i, want) in rows.iter().enumerate() {
                let want = want.as_ref().map(|w| w.geometry().map_coords(&f));
                assert_eq!(format!("{want:?}"), format!("{:?}", s.map_coords(i, &f)), "row {i}");
            }
        }
    }

    /// One geometry refilled row after row, through every change of kind and size, in both
    /// directions, holds each row's geometry exactly; a row kept whole is borrowed.
    #[test]
    fn rows_build_into_one_geometry_as_each_would_alone() {
        let rows = rows();
        for s in [Shapes::of(rows.clone()), {
            LIMIT.with(|l| l.set(6));
            let spilled = Shapes::of(rows.clone());
            LIMIT.with(|l| l.set(u32::MAX as usize));
            spilled
        }] {
            let mut out = None;
            for i in (0..rows.len()).chain((0..rows.len()).rev()) {
                let want = s.geometry(i);
                let kept_whole = matches!(want, Some(std::borrow::Cow::Borrowed(_)));
                let got = s.geometry_into(i, &mut out);
                assert_eq!(format!("{:?}", want.as_deref()), format!("{got:?}"), "row {i}");
                if kept_whole {
                    assert!(std::ptr::eq(got.unwrap(), &*want.unwrap()), "row {i} borrowed");
                }
            }
        }
    }
}
