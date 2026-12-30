//! A row's geometry as a layer stores it: its places in x and y ([`Geometry`]), and beside them,
//! when it has them, a height (Z) and a measure (M) for each vertex ([`Zm`]) (#726).
//!
//! Code that reads only x and y borrows the [`Geometry`] and never sees the rest. The heights and
//! measures stay with their geometry in one entry of the layer's rows ([`Shape`]), so whatever
//! copies, filters, splits or restores rows moves them together.

use crate::Geometry;
use crate::columns::CellBytes;
use std::collections::TryReserveError;

/// Why heights and measures can't be kept ([`Zm::new`], [`Shape::with_zm`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ZmError {
    /// Neither heights nor measures were given.
    Neither,
    /// The heights and the measures aren't one of each per vertex: how many of each.
    Lengths { z: usize, m: usize },
    /// This many values are infinite. An infinite height or measure says nothing, and a saved
    /// project can't hold one; a reader passes NaN (no value) in its place and says so.
    Infinite(usize),
    /// The geometry has `vertices` vertices and there are values for `values`.
    Vertices { vertices: usize, values: usize },
}

impl std::fmt::Display for ZmError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ZmError::Neither => f.write_str("neither heights nor measures were given"),
            ZmError::Lengths { z, m } => write!(f, "{z} heights and {m} measures aren't one of each per vertex"),
            ZmError::Infinite(n) => write!(f, "{n} heights or measures are infinite"),
            ZmError::Vertices { vertices, values } => {
                write!(f, "heights or measures for {values} vertices can't be kept with a geometry of {vertices}")
            }
        }
    }
}

impl std::error::Error for ZmError {}

/// Which of the two a [`Zm`] holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Has {
    Z,
    M,
    /// Both: the heights first, then the measures.
    Both,
}

/// The heights (Z), the measures (M), or both, of one geometry: one value per vertex, in the
/// order [`Geometry::for_each_coord`] visits them. A geometry has heights for every vertex or for
/// none, and likewise measures; a vertex its source gave no value is NaN, never 0. Every value is
/// finite or NaN.
///
/// Two are equal when every value has the same bits, so a NaN equals itself and a row that has
/// one equals its copy; -0 and 0 differ.
#[derive(Clone)]
pub struct Zm {
    /// A value per vertex, or with both the heights then the measures.
    values: Values,
    has: Has,
    /// The [`layout`] of the geometry they were given with, by [`Shape::with_zm`]; 0 before.
    /// Not part of what they are: two with the same values are equal.
    of: u64,
}

/// A number for a geometry's kind and how many vertices each of its parts and rings has, which a
/// geometry keeps while its vertices only move: what tells a row's heights and measures that a
/// geometry is still theirs. Geometries laid out differently could share one, though hardly.
fn layout(geometry: &Geometry) -> u64 {
    let ring = |seen: u64, r: &Vec<crate::Coord>| layout_mix(seen, r.len());
    let parts = |seen: u64, p: &Vec<Vec<crate::Coord>>| p.iter().fold(layout_mix(seen, p.len()), ring);
    let seen = LAYOUT_SEED;
    match geometry {
        Geometry::Point(_) => layout_mix(seen, 1),
        Geometry::MultiPoint(p) => ring(layout_mix(seen, 2), p),
        Geometry::Line(p) => parts(layout_mix(seen, 3), p),
        Geometry::Polygon(p) => p.iter().fold(layout_mix(layout_mix(seen, 4), p.len()), parts),
    }
}

/// Where [`layout`] starts, and how it takes in each count: for a chunk that finds a row's
/// layout from its offsets ([`crate::shapes::Shapes`]).
pub(crate) const LAYOUT_SEED: u64 = 0xcbf2_9ce4_8422_2325;

pub(crate) fn layout_mix(seen: u64, n: usize) -> u64 {
    (seen ^ n as u64).wrapping_mul(0x0000_0100_0000_01b3).rotate_left(23)
}

/// A [`Zm`]'s values: one allocation, or none for the one or two a point has, so a point with a
/// height takes no allocation of its own for it.
#[derive(Clone)]
enum Values {
    One(f64),
    Two([f64; 2]),
    Many(Box<[f64]>),
}

impl Values {
    fn of(values: Vec<f64>) -> Values {
        match *values.as_slice() {
            [one] => Values::One(one),
            [one, two] => Values::Two([one, two]),
            _ => Values::Many(values.into_boxed_slice()),
        }
    }

    fn as_slice(&self) -> &[f64] {
        match self {
            Values::One(one) => std::slice::from_ref(one),
            Values::Two(two) => two,
            Values::Many(many) => many,
        }
    }
}

impl Zm {
    /// Whether `now`, what the same row has instead, lacks a height or measure this has, or has
    /// another number for that vertex.
    pub(crate) fn lost_in(&self, now: Option<&Zm>) -> bool {
        let lost = |had: Option<&[f64]>, now: Option<&[f64]>| {
            let now = now.unwrap_or_default();
            had.is_some_and(|had| had.iter().enumerate().any(|(i, v)| !v.is_nan() && now.get(i) != Some(v)))
        };
        lost(self.z(), now.and_then(Zm::z)) || lost(self.m(), now.and_then(Zm::m))
    }

    /// The values of this that writing `write` over them replaces, or `None` where it replaces
    /// none. NaN, which [`Zm::lost_in`] skips, is at every vertex the write leaves as it was; one
    /// this had no value for stays NaN too.
    // Only the GeoPackage save asks, which the browser has none of.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn replaced_by(&self, write: Option<&Zm>) -> Option<Zm> {
        let replaced = |had: Option<&[f64]>, write: Option<&[f64]>| {
            let write = write.unwrap_or_default();
            had.map(|had| had.iter().enumerate().map(|(i, v)| if write.get(i) == Some(v) { f64::NAN } else { *v }).collect::<Vec<_>>())
        };
        let z = replaced(self.z(), write.and_then(Zm::z));
        let m = replaced(self.m(), write.and_then(Zm::m));
        let any = z.iter().chain(&m).flatten().any(|v| !v.is_nan());
        // `new` can't refuse these: a `Zm`'s own values are finite and as many of each kind, and
        // `any` leaves a list.
        any.then(|| Zm::new(z, m).ok()).flatten()
    }

    /// The heights `z`, the measures `m`, or both, each holding one value per vertex in vertex
    /// order.
    pub fn new(z: Option<Vec<f64>>, m: Option<Vec<f64>>) -> Result<Zm, ZmError> {
        let (values, has) = match (z, m) {
            (None, None) => return Err(ZmError::Neither),
            (Some(z), None) => (z, Has::Z),
            (None, Some(m)) => (m, Has::M),
            (Some(mut z), Some(m)) => {
                if z.len() != m.len() {
                    return Err(ZmError::Lengths { z: z.len(), m: m.len() });
                }
                z.extend(m);
                (z, Has::Both)
            }
        };
        match values.iter().filter(|v| v.is_infinite()).count() {
            0 => Ok(Zm { values: Values::of(values), has, of: 0 }),
            n => Err(ZmError::Infinite(n)),
        }
    }

    /// [`Zm::new`] of one list, which takes no more memory: the heights when `z`, then the measures
    /// when `m`. `None` for neither, an infinite value, or both in a list of an odd length.
    pub(crate) fn of_list(values: Vec<f64>, z: bool, m: bool) -> Option<Zm> {
        let has = match (z, m) {
            (true, false) => Has::Z,
            (false, true) => Has::M,
            (true, true) if values.len().is_multiple_of(2) => Has::Both,
            _ => return None,
        };
        (!values.iter().any(|v| v.is_infinite())).then(|| Zm { values: Values::of(values), has, of: 0 })
    }

    /// Concatenates the heights (where every item has heights) and measures (where every item has
    /// measures) of `all`, in order, into one [`Zm`] reserved fallibly. `Ok(None)` when `all` is
    /// empty or neither heights nor measures are present on every item (with no allocation).
    /// Each item is read once in each pass: values built for a row are built again, not kept.
    pub fn try_join<Z: std::borrow::Borrow<Zm>>(all: impl IntoIterator<Item = Option<Z>> + Clone) -> Result<Option<Zm>, TryReserveError> {
        let (mut any, mut all_z, mut all_m, mut vertices) = (false, true, true, 0usize);
        for zm in all.clone() {
            any = true;
            let Some(zm) = zm else {
                return Ok(None);
            };
            let zm = zm.borrow();
            all_z &= zm.z().is_some();
            all_m &= zm.m().is_some();
            if !all_z && !all_m {
                return Ok(None);
            }
            vertices = vertices.saturating_add(zm.vertices());
        }
        if !any {
            return Ok(None);
        }
        let dims = usize::from(all_z) + usize::from(all_m);
        let total = vertices.saturating_mul(dims);
        let mut values = Vec::new();
        values.try_reserve_exact(total)?;
        if all_z {
            for zm in all.clone().into_iter().flatten() {
                values.extend_from_slice(zm.borrow().z().unwrap_or_default());
            }
        }
        if all_m {
            for zm in all.into_iter().flatten() {
                values.extend_from_slice(zm.borrow().m().unwrap_or_default());
            }
        }
        Ok(Zm::of_list(values, all_z, all_m))
    }

    /// Whether a replacement with `has_z` heights and `has_m` measures drops either kind this has.
    pub fn lost_kinds(&self, has_z: bool, has_m: bool) -> bool {
        (self.z().is_some() && !has_z) || (self.m().is_some() && !has_m)
    }

    /// These, told the [`layout`] of the geometry they are kept with.
    pub(crate) fn laid_out(mut self, of: u64) -> Zm {
        self.of = of;
        self
    }

    /// How many vertices it has values for.
    pub fn vertices(&self) -> usize {
        let values = self.values.as_slice().len();
        match self.has {
            Has::Z | Has::M => values,
            Has::Both => values / 2,
        }
    }

    /// The height of each vertex, when it has heights.
    pub fn z(&self) -> Option<&[f64]> {
        match self.has {
            Has::Z => Some(self.values.as_slice()),
            Has::M => None,
            Has::Both => self.values.as_slice().get(..self.vertices()),
        }
    }

    /// The measure of each vertex, when it has measures.
    pub fn m(&self) -> Option<&[f64]> {
        match self.has {
            Has::Z => None,
            Has::M => Some(self.values.as_slice()),
            Has::Both => self.values.as_slice().get(self.vertices()..),
        }
    }

    /// These with the heights `z` in place of their own, for the same geometry; `None` when they
    /// have none, `z` is of another length, or a height is infinite.
    pub(crate) fn with_heights(&self, z: Vec<f64>) -> Option<Zm> {
        if z.len() != self.z()?.len() {
            return None;
        }
        let zm = Zm::new(Some(z), self.m().map(<[f64]>::to_vec)).ok()?;
        Some(Zm { of: self.of, ..zm })
    }

    /// These without a list whose every value is missing (NaN), which reads back as none; `None`
    /// when neither has any.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn valued(&self) -> Result<Option<std::borrow::Cow<'_, Zm>>, TryReserveError> {
        let any = |list: Option<&[f64]>| list.is_some_and(|v| v.iter().any(|v| !v.is_nan()));
        self.only(any(self.z()), any(self.m()))
    }

    /// The heights of these where `z` says so and the measures where `m` does; `None` when that
    /// leaves neither. Copied only when one of the two is left out, fallibly as in
    /// [`Zm::try_clone`].
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn only(&self, z: bool, m: bool) -> Result<Option<std::borrow::Cow<'_, Zm>>, TryReserveError> {
        use std::borrow::Cow;
        let (list, has) = match (self.has, z, m) {
            (Has::Z, true, _) | (Has::M, _, true) | (Has::Both, true, true) => return Ok(Some(Cow::Borrowed(self))),
            (Has::Both, true, false) => (self.z(), Has::Z),
            (Has::Both, false, true) => (self.m(), Has::M),
            _ => return Ok(None),
        };
        let list = list.unwrap_or_default();
        let mut copy = Vec::new();
        copy.try_reserve_exact(list.len())?;
        copy.extend_from_slice(list);
        Ok(Some(Cow::Owned(Zm { values: Values::of(copy), has, of: self.of })))
    }

    /// A copy, its values reserved fallibly, so a large copy can give an allocation error where
    /// `clone` would end the program.
    pub(crate) fn try_clone(&self) -> Result<Zm, TryReserveError> {
        let values = match &self.values {
            Values::One(one) => Values::One(*one),
            Values::Two(two) => Values::Two(*two),
            Values::Many(many) => {
                let mut copy = Vec::new();
                copy.try_reserve_exact(many.len())?;
                copy.extend_from_slice(many);
                Values::Many(copy.into_boxed_slice())
            }
        };
        Ok(Zm { values, has: self.has, of: self.of })
    }

    /// The memory its values take outside it, as `block` rounds an allocation: none for the one
    /// or two of a point.
    pub(crate) fn heap_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        match &self.values {
            Values::One(_) | Values::Two(_) => 0,
            Values::Many(many) => block(size_of_val::<[f64]>(many)),
        }
    }

    /// What a row's entry holds for these beyond its geometry's vectors, once the row is stored
    /// ([`Shape::held_bytes`]).
    pub(crate) fn stored_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        block(size_of::<Tall>()).saturating_add(self.heap_bytes(block))
    }
}

impl PartialEq for Zm {
    fn eq(&self, other: &Zm) -> bool {
        let (a, b) = (self.values.as_slice(), other.values.as_slice());
        self.has == other.has && a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.to_bits() == b.to_bits())
    }
}

impl std::fmt::Debug for Zm {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Zm").field("z", &self.z()).field("m", &self.m()).finish()
    }
}

/// A row's geometry as its layer stores it: a [`Geometry`], and the heights and measures of its
/// vertices when it has them.
///
/// A geometry of x and y alone takes no more room than it did without this: one with heights or
/// measures is kept behind a pointer, with them.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape(Entry);

#[derive(Clone, Debug, PartialEq)]
enum Entry {
    Flat(Geometry),
    Tall(Held),
}

#[derive(Clone, Debug, PartialEq)]
struct Tall {
    geometry: Geometry,
    zm: Zm,
}

/// A [`Tall`] in an allocation of its own: an array of one, which a vector can reserve and hand
/// over where a `Box` of one could only be allocated outright, so a copy of many rows can give
/// an allocation error where that would end the program.
#[derive(Clone, Debug, PartialEq)]
struct Held(Box<[Tall; 1]>);

impl Held {
    fn new(tall: Tall) -> Held {
        Held(Box::new([tall]))
    }

    fn try_new(tall: Tall) -> Result<Held, TryReserveError> {
        let mut one = Vec::new();
        one.try_reserve_exact(1)?;
        one.push(tall);
        Held::of_one(one)
    }

    fn of_one(one: Vec<Tall>) -> Result<Held, TryReserveError> {
        match <Box<[Tall; 1]>>::try_from(one) {
            Ok(held) => Ok(Held(held)),
            // Not reached, as it holds one: an allocation error, as no reservation is this large.
            Err(other) => {
                Vec::<u8>::new().try_reserve_exact(usize::MAX)?;
                Held::of_one(other)
            }
        }
    }

    fn into_inner(self) -> Tall {
        let [tall] = *self.0;
        tall
    }
}

impl std::ops::Deref for Held {
    type Target = Tall;

    fn deref(&self) -> &Tall {
        let [tall] = &*self.0;
        tall
    }
}

/// How many of a layer's features have something: none, some or all of those with a geometry.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum HowMany {
    #[default]
    None,
    Some,
    All,
}

impl HowMany {
    fn of(with: bool, without: bool) -> HowMany {
        match (with, without) {
            (false, _) => HowMany::None,
            (true, true) => HowMany::Some,
            (true, false) => HowMany::All,
        }
    }

    /// Its name for commands and plugins.
    pub fn code(self) -> &'static str {
        match self {
            HowMany::None => "none",
            HowMany::Some => "some",
            HowMany::All => "all",
        }
    }
}

/// How many of a layer's features have heights (Z), and how many measures (M)
/// ([`crate::Features::layer_zm`]). A feature has heights when any of its vertices has one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayerZm {
    pub z: HowMany,
    pub m: HowMany,
}

impl LayerZm {
    /// A row with no vertices has nothing to give a height, so it counts neither way.
    pub(crate) fn of<'a>(rows: impl Iterator<Item = crate::RowRef<'a>>) -> LayerZm {
        // With and without heights, with and without measures.
        let (mut z, mut no_z, mut m, mut no_m) = (false, false, false, false);
        for row in rows {
            let zm = row.zm();
            let zm = zm.as_deref();
            // A list can hold only missing values (NaN).
            let any = |list: Option<&[f64]>| list.is_some_and(|v| v.iter().any(|v| !v.is_nan()));
            let (has_z, has_m) = (any(zm.and_then(Zm::z)), any(zm.and_then(Zm::m)));
            z |= has_z;
            m |= has_m;
            // The vertices are counted only while the answer could change.
            if (!has_z && !no_z || !has_m && !no_m) && row.coord_count() > 0 {
                no_z |= !has_z;
                no_m |= !has_m;
            }
            if z && no_z && m && no_m {
                break;
            }
        }
        LayerZm { z: HowMany::of(z, no_z), m: HowMany::of(m, no_m) }
    }
}

/// How many rows lost their heights and measures to writes in x and y: what a write that can
/// drop them counts into, so that whoever makes it has one to give and says what it counted
/// ([`ZmDrops::note`]). A write to a row that has none counts nothing.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ZmDrops {
    rows: u64,
}

impl ZmDrops {
    /// How many rows lost their heights and measures.
    pub fn rows(&self) -> u64 {
        self.rows
    }

    /// Counts a row that lost them: for work that drops a row's heights and measures other than
    /// by a write that counts it, as a merge drops those of the rows it removes.
    pub fn add_row(&mut self) {
        self.rows = self.rows.saturating_add(1);
    }

    /// What to say of the rows counted, as a `dropped.zm` loss, or `None` when none were: `what`
    /// names the work that dropped them ("Merge").
    pub fn note(&self, what: &str) -> Option<crate::loss::Note> {
        let n = self.rows;
        (n > 0).then(|| {
            let text = format!("{what}: {n} feature(s) had Z or M values (heights or measures), which were dropped");
            crate::loss::Note::loss(crate::loss::LossCode::DroppedZm, text)
        })
    }
}

impl Shape {
    /// `geometry` in x and y alone. Given to a row that has heights or measures, it leaves the
    /// row without them, which the write counts ([`ZmDrops`]).
    pub fn flat(geometry: Geometry) -> Shape {
        Shape(Entry::Flat(geometry))
    }

    /// This shape's vertices at the places of `to`, each keeping its height and measure: for a
    /// write that moved the vertices where they are (a shift, a rotation, another coordinate
    /// system) and reordered, added or removed none. When `to` is of another kind or has other
    /// numbers of vertices in its parts and rings, its vertices aren't these moved: the heights
    /// and measures are dropped and `drops` counts it. Vertices put in another order within the
    /// same layout can't be told apart: such an edit works on a [`crate::GeometryZ`].
    pub fn moved(self, to: Geometry, drops: &mut ZmDrops) -> Shape {
        let had = self.zm().is_some();
        let moved = Shape::carrying(to, self.zm());
        if had && moved.zm().is_none() {
            drops.add_row();
        }
        moved
    }

    /// [`Shape::moved`] to where `by` puts the geometry, which it takes whole, not copied; `by`'s
    /// error when it has one.
    pub fn moved_by<E>(self, by: impl FnOnce(Geometry) -> Result<Geometry, E>, drops: &mut ZmDrops) -> Result<Shape, E> {
        let (geometry, zm) = self.into_parts();
        let to = by(geometry)?;
        Ok(match zm {
            Some(zm) if Shape::kept(Some(&to), Some(&zm)).is_some() => Shape(Entry::Tall(Held::new(Tall { geometry: to, zm }))),
            Some(_) => {
                drops.add_row();
                Shape::flat(to)
            }
            None => Shape::flat(to),
        })
    }

    /// `to` with a copy of `zm` where its layout is the one they were given with
    /// ([`Shape::kept`]), in x and y alone otherwise.
    pub(crate) fn carrying(to: Geometry, zm: Option<&Zm>) -> Shape {
        match Shape::kept(Some(&to), zm) {
            Some(zm) => Shape(Entry::Tall(Held::new(Tall { geometry: to, zm: zm.clone() }))),
            None => Shape::flat(to),
        }
    }

    /// `geometry` with the heights and measures `zm` of its vertices, which must hold a value
    /// for each of them.
    pub fn with_zm(geometry: Geometry, mut zm: Zm) -> Result<Shape, ZmError> {
        let (vertices, values) = (geometry.coord_count(), zm.vertices());
        if vertices != values {
            return Err(ZmError::Vertices { vertices, values });
        }
        zm.of = layout(&geometry);
        Ok(Shape(Entry::Tall(Held::new(Tall { geometry, zm }))))
    }

    /// [`Shape::with_zm`], the entry's allocation reserved fallibly; `None` when `zm` doesn't hold a
    /// value for each vertex.
    pub fn try_with_zm(geometry: Geometry, mut zm: Zm) -> Result<Option<Shape>, TryReserveError> {
        if geometry.coord_count() != zm.vertices() {
            return Ok(None);
        }
        zm.of = layout(&geometry);
        Ok(Some(Shape(Entry::Tall(Held::try_new(Tall { geometry, zm })?))))
    }

    /// A stored row's entry: `geometry` and the heights and measures a chunk keeps for each of its
    /// vertices ([`crate::shapes::Shapes`]).
    pub(crate) fn stored(geometry: Geometry, mut zm: Zm) -> Shape {
        zm.of = layout(&geometry);
        Shape(Entry::Tall(Held::new(Tall { geometry, zm })))
    }

    /// [`Shape::stored`], the entry's allocation reserved fallibly.
    pub(crate) fn try_stored(geometry: Geometry, mut zm: Zm) -> Result<Shape, TryReserveError> {
        zm.of = layout(&geometry);
        Ok(Shape(Entry::Tall(Held::try_new(Tall { geometry, zm })?)))
    }

    /// A copy of the entry, every allocation of it reserved fallibly ([`Geometry::try_clone`]).
    pub(crate) fn try_clone(&self) -> Result<Shape, TryReserveError> {
        Ok(Shape(match &self.0 {
            Entry::Flat(geometry) => Entry::Flat(geometry.try_clone()?),
            Entry::Tall(tall) => Entry::Tall(Held::try_new(Tall { geometry: tall.geometry.try_clone()?, zm: tall.zm.try_clone()? })?),
        }))
    }

    /// `geometry` with `zm` where they are its own ([`Shape::kept`]), the entry's allocation
    /// reserved fallibly.
    pub(crate) fn try_of(geometry: Geometry, zm: Option<Zm>) -> Result<Shape, TryReserveError> {
        match zm {
            Some(zm) if Shape::kept(Some(&geometry), Some(&zm)).is_some() => Ok(Shape(Entry::Tall(Held::try_new(Tall { geometry, zm })?))),
            _ => Ok(Shape::flat(geometry)),
        }
    }

    /// [`Shape::of_feature`], the entry's allocation reserved fallibly.
    pub(crate) fn try_of_feature(geometry: Option<Geometry>, zm: Option<Box<Zm>>) -> Result<Option<Shape>, TryReserveError> {
        geometry.map(|geometry| Shape::try_of(geometry, zm.map(|zm| *zm))).transpose()
    }

    /// Its places in x and y.
    #[inline]
    pub fn geometry(&self) -> &Geometry {
        match &self.0 {
            Entry::Flat(geometry) => geometry,
            Entry::Tall(tall) => &tall.geometry,
        }
    }

    /// The heights and measures of its vertices, when it has any.
    #[inline]
    pub fn zm(&self) -> Option<&Zm> {
        match &self.0 {
            Entry::Flat(_) => None,
            Entry::Tall(tall) => Some(&tall.zm),
        }
    }

    /// The geometry, and the heights and measures of its vertices when it has any.
    pub fn into_parts(self) -> (Geometry, Option<Zm>) {
        match self.0 {
            Entry::Flat(geometry) => (geometry, None),
            Entry::Tall(tall) => {
                let Tall { geometry, zm } = tall.into_inner();
                (geometry, Some(zm))
            }
        }
    }

    /// The heights and measures a [`crate::Feature`] carries that are its geometry's: none
    /// without a geometry, or with one of another kind or with other numbers of vertices in its
    /// parts and rings than the one they were given with. That is a last check, and can't tell
    /// vertices put in another order: code that gives a feature another geometry gives it the
    /// values with it (`Feature::set_shape`).
    pub(crate) fn kept<'a>(geometry: Option<&Geometry>, zm: Option<&'a Zm>) -> Option<&'a Zm> {
        zm.filter(|zm| geometry.is_some_and(|g| g.coord_count() == zm.vertices() && layout(g) == zm.of))
    }

    /// A row's entry from a [`crate::Feature`]'s geometry and the heights and measures it
    /// carries, where they are that geometry's ([`Shape::kept`]).
    pub(crate) fn of_feature(geometry: Option<Geometry>, zm: Option<Box<Zm>>) -> Option<Shape> {
        let geometry = geometry?;
        match zm {
            Some(zm) if Shape::kept(Some(&geometry), Some(&zm)).is_some() => {
                Some(Shape(Entry::Tall(Held::new(Tall { geometry, zm: *zm }))))
            }
            _ => Some(Shape::flat(geometry)),
        }
    }

    /// The geometry and the heights and measures a [`crate::Feature`] carries of this entry.
    pub(crate) fn into_feature(shape: Option<Shape>) -> (Option<Geometry>, Option<Box<Zm>>) {
        match shape.map(Shape::into_parts) {
            Some((geometry, zm)) => (Some(geometry), zm.map(Box::new)),
            None => (None, None),
        }
    }

    /// The memory the entry holds outside itself, spare capacity included, an allocation
    /// counted as it is: its geometry's vectors, and for one with heights or measures the
    /// allocation they and the geometry are kept in.
    #[cfg(any(test, not(target_arch = "wasm32")))]
    pub(crate) fn held_bytes(&self) -> usize {
        self.heap_bytes(&|bytes| bytes)
    }

    /// The allocator block taken by the boxed [`Tall`] entry of a shape with heights or measures.
    pub(crate) fn tall_bytes(block: &impl Fn(usize) -> usize) -> usize {
        block(size_of::<Tall>())
    }
}

impl Shape {
    /// What the entry of a row of `geometry` with `zm` holds on the heap ([`CellBytes`]),
    /// without making it: `zm` only where it is the geometry's ([`Shape::kept`]).
    pub(crate) fn heap_bytes_of(geometry: &Geometry, zm: Option<&Zm>, block: &impl Fn(usize) -> usize) -> usize {
        match Shape::kept(Some(geometry), zm) {
            Some(zm) => block(size_of::<Tall>()).saturating_add(geometry.heap_bytes(block)).saturating_add(zm.heap_bytes(block)),
            None => geometry.heap_bytes(block),
        }
    }
}

impl CellBytes for Shape {
    fn heap_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        match &self.0 {
            Entry::Flat(geometry) => geometry.heap_bytes(block),
            Entry::Tall(tall) => {
                block(size_of::<Tall>()).saturating_add(tall.geometry.heap_bytes(block)).saturating_add(tall.zm.heap_bytes(block))
            }
        }
    }
}

impl CellBytes for Option<Shape> {
    fn heap_bytes(&self, block: &impl Fn(usize) -> usize) -> usize {
        self.as_ref().map_or(0, |shape| shape.heap_bytes(block))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::columns::PART;
    use crate::{Coord, Feature, Features, RowRef, Value, ValueRef};

    fn line(n: usize) -> Geometry {
        Geometry::Line(vec![(0..n).map(|i| Coord::new(i as f64, 0.0)).collect()])
    }

    #[test]
    fn an_entry_of_x_and_y_takes_what_a_geometry_took() {
        assert_eq!(size_of::<Option<Shape>>(), size_of::<Option<Geometry>>());
        assert_eq!(size_of::<Option<Shape>>(), 32);
    }

    /// Kept with the geometry: a change to one copy is looked at again there, and only there.
    #[test]
    fn a_layer_says_how_many_of_its_features_have_heights_and_measures() {
        let tall = |z: bool, m: bool| {
            let list = |has: bool| has.then(|| vec![1.0, f64::NAN]);
            Shape::with_zm(line(2), Zm::new(list(z), list(m)).unwrap()).unwrap()
        };
        let of = |shapes: Vec<Option<Shape>>| {
            let mut rows = Features::from((0..shapes.len()).map(|i| Feature::new(i as u64, None, Vec::new())).collect::<Vec<_>>());
            for (i, shape) in shapes.into_iter().enumerate() {
                rows.set_shape(i, shape, &mut ZmDrops::default());
            }
            rows
        };
        let zm = |z, m| LayerZm { z, m };
        use HowMany::{All, None as No, Some as Few};
        assert_eq!(of(Vec::new()).layer_zm(), zm(No, No));
        assert_eq!(of(vec![Some(Shape::flat(line(2))), None]).layer_zm(), zm(No, No));
        // A row without a geometry, or with one of no vertices, has nothing to give a height.
        assert_eq!(of(vec![None, Some(tall(true, false)), Some(Shape::flat(line(0)))]).layer_zm(), zm(All, No));
        assert_eq!(of(vec![Some(tall(true, true)), Some(tall(false, true))]).layer_zm(), zm(Few, All));
        assert_eq!(of(vec![Some(tall(true, true)), Some(Shape::flat(line(2))), Some(tall(true, true))]).layer_zm(), zm(Few, Few));

        // Values that are all missing are none; 0 is one.
        let points = |z: f64| Some(Shape::with_zm(line(2), Zm::new(Some(vec![z, f64::NAN]), Some(vec![f64::NAN; 2])).unwrap()).unwrap());
        assert_eq!(of(vec![points(f64::NAN)]).layer_zm(), zm(No, No));
        assert_eq!(of(vec![points(0.0)]).layer_zm(), zm(All, No));
        assert_eq!(of(vec![points(0.0), points(f64::NAN)]).layer_zm(), zm(Few, No));

        let before = of(vec![Some(tall(true, false)), Some(tall(true, false))]);
        assert_eq!(before.layer_zm(), zm(All, No));
        let mut after = before.clone();
        after.set_shape(0, Some(Shape::flat(line(2))), &mut ZmDrops::default());
        assert_eq!((after.layer_zm(), before.layer_zm()), (zm(Few, No), zm(All, No)));
        after.truncate_rows(1);
        assert_eq!(after.layer_zm(), zm(No, No));
    }

    #[test]
    fn heights_and_measures_are_read_back_in_vertex_order() {
        let z = Zm::new(Some(vec![1.0, 2.0, 3.0]), None).unwrap();
        assert_eq!((z.z(), z.m(), z.vertices()), (Some(&[1.0, 2.0, 3.0][..]), None, 3));
        let m = Zm::new(None, Some(vec![10.0, 20.0])).unwrap();
        assert_eq!((m.z(), m.m(), m.vertices()), (None, Some(&[10.0, 20.0][..]), 2));
        let both = Zm::new(Some(vec![1.0, 2.0]), Some(vec![10.0, 20.0])).unwrap();
        assert_eq!((both.z(), both.m(), both.vertices()), (Some(&[1.0, 2.0][..]), Some(&[10.0, 20.0][..]), 2));
        let none = Zm::new(Some(Vec::new()), Some(Vec::new())).unwrap();
        assert_eq!((none.z(), none.m(), none.vertices()), (Some(&[][..]), Some(&[][..]), 0));
        // A point's one or two values, and the two heights of a line of two vertices.
        let point = Zm::new(None, Some(vec![4.0])).unwrap();
        assert_eq!((point.z(), point.m(), point.vertices()), (None, Some(&[4.0][..]), 1));
        let point = Zm::new(Some(vec![3.0]), Some(vec![4.0])).unwrap();
        assert_eq!((point.z(), point.m(), point.vertices()), (Some(&[3.0][..]), Some(&[4.0][..]), 1));
        let two = Zm::new(Some(vec![3.0, 4.0]), None).unwrap();
        assert_eq!((two.z(), two.m(), two.vertices()), (Some(&[3.0, 4.0][..]), None, 2));
    }

    #[test]
    fn values_that_cannot_be_kept_are_refused() {
        assert_eq!(Zm::new(None, None), Err(ZmError::Neither));
        assert_eq!(Zm::new(Some(vec![1.0]), Some(vec![1.0, 2.0])), Err(ZmError::Lengths { z: 1, m: 2 }));
        // One list of both is the same values.
        assert_eq!(Zm::of_list(vec![1.0, 2.0, 3.0, 4.0], true, true), Zm::new(Some(vec![1.0, 2.0]), Some(vec![3.0, 4.0])).ok());
        assert_eq!(Zm::of_list(vec![1.0], false, true), Zm::new(None, Some(vec![1.0])).ok());
        assert_eq!([Zm::of_list(vec![1.0], true, true), Zm::of_list(vec![f64::INFINITY], true, false)], [None, None]);
        assert_eq!(Zm::new(Some(vec![f64::INFINITY, 0.0]), Some(vec![0.0, f64::NEG_INFINITY])), Err(ZmError::Infinite(2)));
        let z = Zm::new(Some(vec![1.0, 2.0]), None).unwrap();
        assert_eq!(Shape::with_zm(line(3), z), Err(ZmError::Vertices { vertices: 3, values: 2 }));
    }

    #[test]
    fn a_missing_value_equals_itself_and_zero_is_not_minus_zero() {
        let missing = || Zm::new(Some(vec![f64::NAN, 0.0]), None).unwrap();
        let (one, other) = (missing(), missing().clone());
        assert_eq!(one, other);
        assert!(one.z().unwrap()[0].is_nan());
        assert_ne!(missing(), Zm::new(Some(vec![f64::NAN, -0.0]), None).unwrap());
        // Heights aren't measures, though the numbers are the same.
        assert_ne!(Zm::new(Some(vec![1.0]), None).unwrap(), Zm::new(None, Some(vec![1.0])).unwrap());
        assert_ne!(Zm::new(Some(vec![1.0, 2.0]), None).unwrap(), Zm::new(Some(vec![1.0]), Some(vec![2.0])).unwrap());
    }

    #[test]
    fn a_shape_gives_back_what_it_was_given() {
        let flat = Shape::flat(line(2));
        assert_eq!((flat.geometry(), flat.zm()), (&line(2), None));
        assert_eq!(flat.into_parts(), (line(2), None));
        let zm = Zm::new(Some(vec![5.0, 0.0, f64::NAN]), Some(vec![0.0, 50.0, 100.0])).unwrap();
        let tall = Shape::with_zm(line(3), zm.clone()).unwrap();
        assert_eq!((tall.geometry(), tall.zm()), (&line(3), Some(&zm)));
        assert_ne!(tall, Shape::flat(line(3)));
        // A copy that reserves its memory is the same entry.
        assert_eq!(tall.try_clone().ok().as_ref(), Some(&tall));
        let (xy, values) = tall.clone().into_parts();
        assert_eq!(Shape::try_of(xy, values).ok().as_ref(), Some(&tall));
        assert_eq!(tall.into_parts(), (line(3), Some(zm)));
    }

    #[test]
    fn a_feature_s_values_stay_only_with_the_geometry_they_were_given_with() {
        // As a feature carries them: taken off a line of two vertices.
        let zm = || Shape::into_feature(Shape::with_zm(line(2), Zm::new(Some(vec![1.0, 2.0]), None).unwrap()).ok()).1;
        let kept = Shape::of_feature(Some(line(2)), zm()).unwrap();
        assert_eq!(kept.zm().and_then(Zm::z), Some(&[1.0, 2.0][..]));
        assert_eq!(Shape::into_feature(Some(kept)), (Some(line(2)), zm()));
        // Its vertices moved, they are still its own.
        let moved = line(2).map_coords(&|c| Coord::new(c.x + 5.0, c.y));
        assert_eq!(Shape::of_feature(Some(moved.clone()), zm()).unwrap().zm().and_then(Zm::z), Some(&[1.0, 2.0][..]));
        // Not with more vertices, as many of another kind, or none.
        assert_eq!(Shape::of_feature(Some(line(3)), zm()), Some(Shape::flat(line(3))));
        let points = Geometry::MultiPoint(vec![Coord::new(0.0, 0.0); 2]);
        assert_eq!(Shape::of_feature(Some(points.clone()), zm()), Some(Shape::flat(points)));
        assert_eq!(Shape::of_feature(None, zm()), None);
        assert_eq!(Shape::into_feature(None), (None, None));
        // Nor values never given with a geometry.
        let loose = Some(Box::new(Zm::new(Some(vec![1.0, 2.0]), None).unwrap()));
        assert_eq!(Shape::of_feature(Some(line(2)), loose), Some(Shape::flat(line(2))));
    }

    /// Row `key`'s geometry: a line whose heights and measures say which row and which vertex
    /// they belong to. Every seventh row has no geometry, every third of the others is in x and y
    /// alone, and of the rest every other has measures too; the middle vertex has no height.
    fn shape_of(key: usize) -> Option<Shape> {
        if key.is_multiple_of(7) {
            return None;
        }
        let k = key as f64;
        let geometry = Geometry::Line(vec![vec![Coord::new(k, 0.0), Coord::new(k, 1.0), Coord::new(k, 2.0)]]);
        if key.is_multiple_of(3) {
            return Some(Shape::flat(geometry));
        }
        let z = vec![k + 0.25, f64::NAN, k + 0.75];
        let m = key.is_multiple_of(2).then(|| vec![k * 10.0, k * 10.0 + 1.0, k * 10.0 + 2.0]);
        Some(Shape::with_zm(geometry, Zm::new(Some(z), m).unwrap()).unwrap())
    }

    /// Row `key`, which says so in its id and its one value.
    fn row(key: usize) -> Feature {
        Feature::with_shape(key as u64, shape_of(key), vec![Value::Int(key as i64)])
    }

    fn layer(keys: impl IntoIterator<Item = usize>) -> Features {
        keys.into_iter().map(row).collect()
    }

    /// The first row at or after `from` with heights, with heights and measures when `m`.
    fn tall(from: usize, m: bool) -> usize {
        (from..).find(|&key| shape_of(key).is_some_and(|s| s.zm().is_some_and(|zm| zm.m().is_some() == m))).unwrap()
    }

    /// Fails unless `features` holds the rows `keys`, in order, each with its own geometry,
    /// heights and measures, however it is read.
    #[track_caller]
    fn assert_own(features: &Features, keys: impl IntoIterator<Item = usize>) {
        let keys: Vec<usize> = keys.into_iter().collect();
        assert_eq!(features.len(), keys.len());
        for (i, (r, &key)) in features.rows().zip(&keys).enumerate() {
            assert_eq!(r.value(0), ValueRef::Int(key as i64), "row {i}");
            let want = shape_of(key);
            assert_eq!(r.shape(), want, "row {i} (key {key})");
            assert_eq!(r.geometry().as_deref(), want.as_ref().map(Shape::geometry));
            assert_eq!(r.zm().as_deref(), want.as_ref().and_then(Shape::zm));
            assert_eq!(features.zm(i), r.zm());
            assert_eq!(features.geometry(i), r.geometry());
        }
        let rows = features.to_rows();
        assert_eq!(rows.len(), keys.len());
        for (f, &key) in rows.iter().zip(&keys) {
            assert_eq!(f.zm(), shape_of(key).as_ref().and_then(Shape::zm));
            assert_eq!(f.as_row().shape(), shape_of(key));
            assert_eq!(f.clone().into_shape_parts().1, shape_of(key));
        }
    }

    #[test]
    fn rows_removed_kept_or_cut_leave_the_others_their_heights() {
        let n = 2 * PART + 100;
        let mut features = layer(0..n);
        assert_own(&features, 0..n);
        // An Undo step's copy: every change below copies what it changes and leaves this one.
        let before = features.clone();

        let gone = tall(PART - 20, true);
        let removed = features.remove_row(gone).unwrap();
        assert_eq!(removed, row(gone));
        assert_eq!(removed.zm(), shape_of(gone).as_ref().and_then(Shape::zm));
        let mut keys: Vec<usize> = (0..n).filter(|&k| k != gone).collect();
        assert_own(&features, keys.iter().copied());

        // Rows kept from every part, so parts are rebuilt and their rows moved into the one before.
        features.retain_rows(|r| r.id() % 5 != 0);
        keys.retain(|k| k % 5 != 0);
        assert_own(&features, keys.iter().copied());

        features.truncate_rows(PART + 17);
        keys.truncate(PART + 17);
        assert_own(&features, keys.iter().copied());

        assert_own(&before, 0..n);
    }

    #[test]
    fn a_subset_copies_or_shares_each_row_with_its_heights() {
        let n = 2 * PART + 100;
        let features = layer(0..n);
        let step = |_: usize| Ok::<(), ()>(());
        // The first part whole (shared), every other row of the second (copied), a few of the last.
        let listed: Vec<usize> = (0..PART).chain((PART..2 * PART).step_by(2)).chain(2 * PART + 3..2 * PART + 40).collect();
        let subset = features.subset(&listed, step).unwrap();
        assert_own(&subset, listed.iter().copied());
        // Out of order, which copies a row at a time.
        let listed: Vec<usize> = (0..n).rev().step_by(3).collect();
        let subset = features.subset(&listed, step).unwrap();
        assert_own(&subset, listed.iter().copied());
        assert_own(&features, 0..n);
    }

    #[test]
    fn appended_rows_keep_their_heights() {
        let mut features = layer(0..10);
        features.push_row(row(10));
        features.try_push_row(row(11)).unwrap();
        features.extend_rows((12..PART + 50).map(row));
        features.extend_rows((PART + 50..2 * PART + 50).map(row));
        assert_own(&features, 0..2 * PART + 50);
        // Built whole, and taken apart again.
        let rows: Vec<Feature> = features.clone().into_iter().collect();
        assert_eq!(rows, (0..2 * PART + 50).map(row).collect::<Vec<_>>());
        assert_own(&Features::from(rows), 0..2 * PART + 50);
        // A row given in x and y alone has none.
        let a = tall(1, true);
        let geometry = shape_of(a).map(|s| s.into_parts().0);
        features.push_parts(0, geometry.clone(), vec![Value::Int(a as i64)]);
        let last = features.row(features.len() - 1).unwrap();
        assert_eq!((last.geometry().as_deref(), last.zm().as_deref()), (geometry.as_ref(), None));
        // Rows differ when only a height or a measure does.
        let same = |z: f64| {
            let shape = Shape::with_zm(Geometry::Point(Coord::new(1.0, 2.0)), Zm::new(Some(vec![z]), None).unwrap()).unwrap();
            Features::from(vec![Feature::with_shape(1, Some(shape), vec![Value::Int(1)])])
        };
        assert_ne!(same(5.0), same(6.0));
        assert_eq!(same(5.0), same(5.0).clone());
    }

    /// The write rule of #726: a write in x and y to a row that has heights drops them and
    /// counts the row; a row's own vertices moved keep them; nothing is counted for a row
    /// without any, or for one whose geometry is taken away.
    #[test]
    fn a_write_in_x_and_y_counts_the_rows_whose_heights_it_drops() {
        let (a, b) = (tall(1, true), tall(1, false));
        let mut features = layer([a, b, a, a]);
        let mut drops = ZmDrops::default();
        let flat = |shape: Option<Shape>| shape.map(|s| s.into_parts().0);
        // Lossy: the row had heights.
        features.set_geometry(0, flat(shape_of(b)), &mut drops);
        assert_eq!((features.zm(0), drops.rows()), (None, 1));
        features.set_shape(2, flat(shape_of(b)).map(Shape::flat), &mut drops);
        assert_eq!((features.zm(2), drops.rows()), (None, 2));
        // Clean: it has none now; it gets some; its geometry goes, and they with it.
        features.set_geometry(0, flat(shape_of(a)), &mut drops);
        features.set_shape(0, shape_of(b), &mut drops);
        features.set_shape(0, shape_of(a), &mut drops);
        assert_eq!(drops.rows(), 2);
        // Heights alone, given to a row with measures too: those are dropped.
        let mut measures = ZmDrops::default();
        features.set_shape(0, shape_of(b), &mut measures);
        assert_eq!(measures.rows(), 1);
        features.set_geometry(0, None, &mut drops);
        assert_eq!(drops.rows(), 2);
        // The row's own vertices, moved: the values stay, whatever the places.
        let stored = features.row(3).unwrap().shape().unwrap();
        let mut elsewhere = stored.geometry().clone();
        elsewhere.for_each_coord_mut(|c| *c = Coord::new(c.x + 1000.0, c.y - 3.0));
        assert_eq!(features.move_geometry(3, elsewhere.clone(), &mut drops), Some(()));
        assert_eq!(features.row(3).unwrap().geometry().as_deref(), Some(&elsewhere));
        assert_eq!((features.zm(3).as_deref(), drops.rows()), (stored.zm(), 2));
        // A geometry laid out otherwise isn't those vertices: dropped, counted once.
        features.move_geometry(3, Geometry::Point(Coord::new(0.0, 0.0)), &mut drops);
        assert_eq!((features.zm(3), drops.rows()), (None, 3));
        features.move_geometry(3, Geometry::Point(Coord::new(5.0, 5.0)), &mut drops);
        assert_eq!((features.geometry(3).as_deref(), drops.rows()), (Some(&Geometry::Point(Coord::new(5.0, 5.0))), 3));
        assert_eq!(features.move_geometry(99, elsewhere.clone(), &mut drops), None);

        // A shape moved on its own counts the same way, once.
        let mut drops = ZmDrops::default();
        let moved = stored.clone().moved(elsewhere.clone(), &mut drops);
        assert_eq!((moved.geometry(), moved.zm(), drops.rows()), (&elsewhere, stored.zm(), 0));
        let by = stored.clone().moved_by(|_| Ok::<_, ()>(elsewhere.clone()), &mut drops).unwrap();
        assert_eq!((by, drops.rows()), (moved, 0));
        assert_eq!(stored.clone().moved_by(|_| Err::<Geometry, _>("no place"), &mut drops), Err("no place"));
        assert!(stored.clone().moved(Geometry::Point(Coord::new(0.0, 0.0)), &mut drops).zm().is_none());
        assert!(stored.moved_by(|_| Ok::<_, ()>(Geometry::Point(Coord::new(0.0, 0.0))), &mut drops).unwrap().zm().is_none());
        assert_eq!(drops.rows(), 2);
        Shape::flat(elsewhere).moved(Geometry::Point(Coord::new(0.0, 0.0)), &mut drops);
        assert_eq!(drops.rows(), 2);

        // Said once, with the count and the code; nothing to say of none.
        assert!(ZmDrops::default().note("Merge").is_none());
        let note = drops.note("Merge").unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedZm));
        assert_eq!(note.text, "Merge: 2 feature(s) had Z or M values (heights or measures), which were dropped");
    }

    #[test]
    fn a_row_s_heights_change_only_with_its_shape() {
        let (a, b) = (tall(1, true), tall(1, false));
        let mut features = layer([a, b, a]);
        let before = features.clone();

        // Another row's shape, heights and all.
        assert_eq!(features.set_shape(0, shape_of(b), &mut crate::ZmDrops::default()), Some(shape_of(a)));
        assert_eq!(features.row(0).unwrap().shape(), shape_of(b));
        // A geometry in x and y alone leaves the row without them, and gives back what was there
        // in x and y.
        let geometry = shape_of(a).map(|s| s.into_parts().0);
        assert_eq!(features.set_geometry(1, geometry.clone(), &mut crate::ZmDrops::default()), Some(shape_of(b).map(|s| s.into_parts().0)));
        let flat = features.row(1).unwrap();
        assert_eq!((flat.geometry().as_deref(), flat.zm().as_deref()), (geometry.as_ref(), None));
        assert_eq!(features.set_shape(2, None, &mut crate::ZmDrops::default()), Some(shape_of(a)));
        assert_eq!(features.row(2).unwrap().shape(), None);
        assert_eq!(features.set_shape(3, shape_of(a), &mut crate::ZmDrops::default()), None);
        // A value or an id set leaves them.
        features.set_value(0, 0, Value::Null);
        features.set_id(0, 99);
        assert_eq!(features.row(0).unwrap().shape(), shape_of(b));

        // A whole row replaced takes the new row's, and gives back the old row with its own.
        let mut features = before.clone();
        assert_eq!(features.replace_row(0, row(b)), Ok(row(a)));
        assert_eq!(features.replace_row(1, Feature::new(5, geometry.clone(), vec![Value::Null])), Ok(row(b)));
        assert_eq!(features.row(0).unwrap().shape(), shape_of(b));
        assert_eq!(features.row(1).unwrap().shape(), geometry.clone().map(Shape::flat));
        assert_own(&before, [a, b, a]);
    }

    /// Rows of three parts, with and without geometry, heights and measures, and a row with
    /// heights too big to keep flat in the second part.
    fn runs_layer() -> Features {
        let mut rows: Vec<Feature> = (0..2 * PART + 5).map(row).collect();
        let n = 70_000;
        let big = Geometry::Line(vec![(0..n).map(|i| Coord::new(i as f64, 1.0)).collect()]);
        let zm = Zm::new(Some((0..n).map(|i| i as f64).collect()), None).unwrap();
        rows.insert(PART + 3, Feature::with_shape(1_000_000, Some(Shape::with_zm(big, zm).unwrap()), vec![Value::Int(-1)]));
        rows.into_iter().collect()
    }

    /// Each place moved a kilometre east, as a change of system moves it.
    fn moved_east(rows: &mut [Feature]) {
        for f in rows {
            if let Some(g) = &mut f.geometry {
                g.for_each_coord_mut(|c| c.x += 1000.0);
            }
        }
    }

    fn shapes(features: &Features) -> Vec<Option<Shape>> {
        features.rows().map(RowRef::shape).collect()
    }

    #[test]
    fn geometry_changed_in_runs_is_the_same_whatever_their_size() {
        // Every row moved, one at a time.
        let whole: Features = runs_layer()
            .rows()
            .map(|r| {
                let mut f = r.to_feature();
                moved_east(std::slice::from_mut(&mut f));
                f
            })
            .collect();
        let ids: Vec<u64> = whole.rows().map(|r| r.id()).collect();
        // A byte a run takes a part at a time (three); a mebibyte takes the first two parts
        // together (the second holds the big row) and then the last; no bound takes all three.
        for (budget, least, most) in [(1, 3, 3), (1 << 20, 2, 3), (usize::MAX, 1, 1)] {
            let mut features = runs_layer();
            let before = features.clone();
            let (mut next, mut runs) = (0, 0);
            features
                .try_geometry_runs_within(budget, |rows, start| {
                    assert_eq!(start, next, "each run starts where the last ended");
                    (next, runs) = (next + rows.len(), runs + 1);
                    moved_east(rows);
                    Ok::<(), ()>(())
                })
                .unwrap();
            assert_eq!(next, features.len());
            assert!((least..=most).contains(&runs), "{runs} runs of {budget} bytes");
            assert_eq!(shapes(&features), shapes(&whole), "runs of {budget} bytes");
            assert_eq!(features.rows().map(|r| r.id()).collect::<Vec<_>>(), ids);
            // The copy it was made from keeps its own rows.
            assert_eq!(shapes(&before), shapes(&runs_layer()));
        }
    }

    #[test]
    fn rows_an_undo_step_shares_are_counted_before_the_first_run_is_built() {
        let mut features = runs_layer();
        let shared = features.clone();
        let (fired, seen) = (std::rc::Rc::new(std::cell::Cell::new(false)), std::rc::Rc::new(std::cell::Cell::new(false)));
        let hook = {
            let fired = fired.clone();
            Box::new(move || fired.set(true))
        };
        let ((), called) = crate::before_rows_copy(hook, || {
            features
                .try_geometry_runs_within(1, |rows, _| {
                    // As a copy of the shared rows would: before any run is built or changed.
                    seen.set(seen.get() || !fired.get());
                    moved_east(rows);
                    Ok::<(), ()>(())
                })
                .unwrap()
        });
        assert!(called && !seen.get(), "the hook ran before the first run");
        assert_eq!(shapes(&shared), shapes(&runs_layer()), "the step keeps its own rows");
    }

    #[test]
    fn an_error_in_a_later_run_leaves_every_row_as_it_was() {
        let mut features = runs_layer();
        let want = shapes(&features);
        let mut runs = 0;
        let refused = features.try_geometry_runs_within(1, |rows, _| {
            runs += 1;
            moved_east(rows);
            if runs == 2 {
                rows[0].geometry = None;
                return Err("refused");
            }
            Ok(())
        });
        assert_eq!((refused, runs), (Err("refused"), 2));
        assert_eq!(shapes(&features), want, "not one row converted");
    }

    #[test]
    fn geometry_rewritten_in_place_keeps_the_heights_of_its_vertices() {
        let (a, b) = (tall(1, true), tall(1, false));
        let mut features = layer([a, b, a, b, a, b]);
        let before = features.clone();
        let Ok(()) = features.try_geometry_runs(|rows, _| {
            // A change of coordinate system moves each place where it lies.
            rows[0].geometry.as_mut().unwrap().for_each_coord_mut(|c| c.x += 1000.0);
            // A place the new system can't hold leaves the row without geometry.
            rows[1].geometry = None;
            // Another geometry altogether isn't these heights' geometry.
            rows[2].geometry = Some(Geometry::Point(Coord::new(0.0, 0.0)));
            // Another geometry given with its own heights has those.
            rows[3].set_shape(shape_of(a)); // As many vertices of another kind, or in other parts, aren't these heights' either.
            rows[4].geometry = Some(Geometry::MultiPoint(vec![Coord::new(0.0, 0.0); 3]));
            rows[5].geometry = Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0); 2], vec![Coord::new(1.0, 1.0)]]));
            Ok::<(), std::convert::Infallible>(())
        });
        let moved = shape_of(a).unwrap().geometry().map_coords(&|c| Coord::new(c.x + 1000.0, c.y));
        let rows: Vec<Option<Shape>> = features.rows().map(RowRef::shape).collect();
        assert_eq!(rows[0], Some(Shape::with_zm(moved, shape_of(a).unwrap().zm().unwrap().clone()).unwrap()));
        assert_eq!(rows[1], None);
        assert_eq!(rows[2], Some(Shape::flat(Geometry::Point(Coord::new(0.0, 0.0)))));
        assert_eq!(rows[3], shape_of(a));
        assert_eq!(rows[4], Some(Shape::flat(Geometry::MultiPoint(vec![Coord::new(0.0, 0.0); 3]))));
        assert_eq!(rows[5], Some(Shape::flat(Geometry::Line(vec![vec![Coord::new(0.0, 0.0); 2], vec![Coord::new(1.0, 1.0)]]))));
        assert_own(&before, [a, b, a, b, a, b]);
    }

    #[test]
    fn rows_handed_out_in_runs_carry_their_heights() {
        let n = PART + 30;
        let features = layer(0..n);
        let mut seen = Vec::new();
        features
            .visit_row_chunks(|rows| {
                seen.extend(rows.iter().cloned());
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(seen, (0..n).map(row).collect::<Vec<_>>());
        seen.clear();
        features
            .visit_rows_by(1000, |rows| {
                seen.extend(rows.iter().cloned());
                Ok::<(), ()>(())
            })
            .unwrap();
        assert_eq!(seen, (0..n).map(row).collect::<Vec<_>>());
        // A tool's new shapes for the same values are in x and y alone.
        let points = vec![Some(Geometry::Point(Coord::new(1.0, 2.0))); n];
        let pointed = features.with_geometry(points).unwrap();
        assert!(pointed.rows().all(|r| r.zm().is_none() && r.geometry().as_deref() == Some(&Geometry::Point(Coord::new(1.0, 2.0)))));
    }

    #[test]
    fn a_layer_counts_the_heights_it_holds() {
        let keys = [tall(1, true), tall(1, false), tall(20, true)];
        let features = layer(keys);
        let flat: Features =
            keys.iter().map(|&k| Feature::new(k as u64, shape_of(k).map(|s| s.into_parts().0), vec![Value::Int(k as i64)])).collect();
        // A height and a measure for each of the nine vertices: the row without measures has
        // NaN for them, as its chunk keeps a measure for every vertex once one row has some.
        let held = 2 * 9 * size_of::<f64>();
        assert_eq!(features.held_bytes(), flat.held_bytes() + held);
        assert_eq!(Features::held_bytes_for_rows(&features.to_rows()), Features::held_bytes_for_rows(&flat.to_rows()) + held);
        // A feature counts the values it owns, though its geometry is no longer theirs.
        let mut loose = features.to_rows().swap_remove(0);
        let owned = crate::source::chunk_memory::shape_bytes(&loose);
        loose.geometry = None;
        assert_eq!(crate::source::chunk_memory::shape_bytes(&loose), size_of::<Zm>() + 6 * size_of::<f64>());
        assert!(owned > size_of::<Zm>() + 6 * size_of::<f64>());
        // And in the pieces an edit's memory is read from.
        let pieces = |features: &Features| features.pieces().map(|p| p.measure(|bytes| bytes)).sum::<usize>();
        assert_eq!(pieces(&features), pieces(&flat) + held);
    }

    #[test]
    fn heights_are_counted_in_what_an_entry_holds() {
        let flat = Shape::flat(line(4));
        let tall = Shape::with_zm(line(4), Zm::new(Some(vec![0.0; 4]), Some(vec![0.0; 4])).unwrap()).unwrap();
        assert_eq!(tall.held_bytes(), flat.held_bytes() + size_of::<Tall>() + 8 * size_of::<f64>());
        // A point's height, or its height and measure, are in the entry's own allocation.
        let point = |z: Option<Vec<f64>>, m: Option<Vec<f64>>| {
            Shape::with_zm(Geometry::Point(Coord::new(0.0, 0.0)), Zm::new(z, m).unwrap()).unwrap()
        };
        assert_eq!(point(Some(vec![7.0]), None).held_bytes(), size_of::<Tall>());
        assert_eq!(point(Some(vec![7.0]), Some(vec![8.0])).held_bytes(), size_of::<Tall>());
        assert_eq!(size_of::<Tall>(), 72);
    }

    #[test]
    fn try_join_keeps_common_dimensions_and_skips_flat() {
        let a = Zm::new(Some(vec![1.0, 2.0]), Some(vec![10.0, 20.0])).unwrap();
        let b = Zm::new(Some(vec![3.0, 4.0, 5.0]), Some(vec![30.0, 40.0, 50.0])).unwrap();
        let z_only = Zm::new(Some(vec![6.0]), None).unwrap();
        let m_only = Zm::new(None, Some(vec![60.0])).unwrap();

        let both = Zm::try_join([Some(&a), Some(&b)]).unwrap().unwrap();
        assert_eq!(both.z(), Some(&[1.0, 2.0, 3.0, 4.0, 5.0][..]));
        assert_eq!(both.m(), Some(&[10.0, 20.0, 30.0, 40.0, 50.0][..]));

        let only_z = Zm::try_join([Some(&a), Some(&z_only)]).unwrap().unwrap();
        assert_eq!(only_z.z(), Some(&[1.0, 2.0, 6.0][..]));
        assert_eq!(only_z.m(), None);

        let only_m = Zm::try_join([Some(&a), Some(&m_only)]).unwrap().unwrap();
        assert_eq!(only_m.z(), None);
        assert_eq!(only_m.m(), Some(&[10.0, 20.0, 60.0][..]));

        assert!(Zm::try_join([Some(&z_only), Some(&m_only)]).unwrap().is_none());
        assert!(Zm::try_join([Some(&a), None]).unwrap().is_none());
        assert!(Zm::try_join(std::iter::empty::<Option<&Zm>>()).unwrap().is_none());

        assert!(a.lost_kinds(true, false));
        assert!(a.lost_kinds(false, true));
        assert!(!a.lost_kinds(true, true));
        assert!(!z_only.lost_kinds(true, false));
    }
}
