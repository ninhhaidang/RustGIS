//! Reading and changing a layer's rows through [`Features`] (#2431). The rows are kept as columns
//! in parts ([`crate::columns`]), so a [`Feature`] is built only when a caller asks for one
//! ([`RowRef::to_feature`], [`Features::to_rows`]); reads go to the values where they are kept, and
//! a change copies only the parts it changes.
//!
//! Row positions stay dense: removing a row moves the rows after it up.

use crate::columns::{Part, Rows};
use crate::{CopyStop, Feature, Features, Geometry, LayerZm, Shape, Table, Value, ValueRef, Zm, ZmDrops};
use std::borrow::Cow;
use std::sync::Arc;

/// About how much geometry, as stored, [`Features::try_geometry_runs`] builds at a time: enough
/// rows of a usual layer to convert on several threads, a small share of a large layer.
pub(crate) const GEOMETRY_RUN_BYTES: usize = 32 << 20;

/// One row of a layer, read where it is stored: its id, geometry and values.
#[derive(Clone, Copy, Debug)]
pub struct RowRef<'a> {
    at: At<'a>,
}

#[derive(Clone, Copy, Debug)]
enum At<'a> {
    /// A standalone feature.
    Row(&'a Feature),
    /// Row `i` of a part of a layer.
    Part(&'a Part, usize),
}

/// Whether two geometries have the same vertices in the same order and parts, each within the
/// rounding of a conversion into another system and back (under a centimetre).
pub(crate) fn same_places(a: &Geometry, b: &Geometry) -> bool {
    if a == b {
        return true;
    }
    let parts = |g: &Geometry| -> Vec<Vec<usize>> {
        match g {
            Geometry::Point(_) => vec![vec![1]],
            Geometry::MultiPoint(points) => vec![vec![points.len()]],
            Geometry::Line(lines) => vec![lines.iter().map(Vec::len).collect()],
            Geometry::Polygon(polygons) => polygons.iter().map(|rings| rings.iter().map(Vec::len).collect()).collect(),
        }
    };
    if a.kind() != b.kind() || parts(a) != parts(b) {
        return false;
    }
    let near = |a: f64, b: f64| (a - b).abs() <= 5e-8 + 1e-9 * a.abs();
    let mut at = Vec::new();
    a.for_each_coord(|c| at.push(c));
    let (mut at, mut same) = (at.into_iter(), true);
    b.for_each_coord(|b| same &= at.next().is_some_and(|a| near(a.x, b.x) && near(a.y, b.y)));
    same && at.next().is_none()
}

/// What became of a layer row's heights and measures in a save ([`Feature::take_left_out_zm`]).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LeftOutZm {
    /// Some are gone from the row, or others are in their place.
    pub lost: bool,
    /// Some the table wasn't given stay in the layer's row.
    pub stays: bool,
}

impl Feature {
    /// A standalone row of id `id`, `geometry` and the values `attrs` in field order: a row a
    /// tool builds for its output, before [`Features::push_row`] stores it.
    pub fn new(id: u64, geometry: Option<Geometry>, attrs: Vec<Value>) -> Feature {
        Feature { id, geometry, attrs, zm: None }
    }

    /// [`Feature::new`] of a geometry with the heights and measures of its vertices, when
    /// `shape` has them.
    pub fn with_shape(id: u64, shape: Option<Shape>, attrs: Vec<Value>) -> Feature {
        let (geometry, zm) = Shape::into_feature(shape);
        Feature { id, geometry, attrs, zm }
    }

    /// The heights and measures of the geometry's vertices, when the row has them.
    pub fn zm(&self) -> Option<&Zm> {
        Shape::kept(self.geometry.as_ref(), self.zm.as_deref())
    }

    /// Gives the feature another geometry with the heights and measures of its vertices, or
    /// none. A standalone feature is no layer's row: nothing is counted here, and the write
    /// that stores it in a row counts what that row loses ([`Features::set_shape`]).
    pub fn set_shape(&mut self, shape: Option<Shape>) {
        (self.geometry, self.zm) = Shape::into_feature(shape);
    }

    /// For a row read back from a table after a save of the layer's `row`: gives it the heights of
    /// `row` where the first of `left_out` says the table was given none, and the measures where the
    /// second does, as the table's lack of them doesn't change the layer's. Only when `as_saved`,
    /// its stored geometry being the one the save wrote or left: any other is taken as the table has
    /// it. Each vertex must still be where `row` has it, to the rounding of a conversion into the
    /// table's system and back, as another program can have changed a row the save didn't write.
    /// Returns what became of `row`'s values, found by comparing the two, whatever did it.
    #[must_use]
    pub fn take_left_out_zm(&mut self, row: RowRef<'_>, left_out: (bool, bool), as_saved: bool) -> LeftOutZm {
        fn valued(list: &&[f64]) -> bool {
            list.iter().any(|v| !v.is_nan())
        }
        let Some(had) = row.zm() else { return LeftOutZm::default() };
        let same = as_saved && matches!((&self.geometry, row.geometry().as_deref()), (Some(own), Some(before)) if same_places(own, before));
        let own = self.zm();
        let (own_z, own_m) = (own.and_then(Zm::z), own.and_then(Zm::m));
        let z = had.z().filter(|z| same && left_out.0 && own_z.is_none() && valued(z));
        let m = had.m().filter(|m| same && left_out.1 && own_m.is_none() && valued(m));
        let mut stays = false;
        if z.is_some() || m.is_some() {
            let list = |own: Option<&[f64]>, taken: Option<&[f64]>| own.or(taken).map(<[f64]>::to_vec);
            let zm = Zm::new(list(own_z, z), list(own_m, m)).ok();
            let shape = self.geometry.clone().zip(zm).and_then(|(g, zm)| Shape::with_zm(g, zm).ok());
            stays = shape.is_some();
            if stays {
                self.set_shape(shape);
            }
        }
        LeftOutZm { lost: had.lost_in(self.zm()), stays }
    }

    /// Borrows a standalone feature as a row, for callers reading a source batch.
    pub fn as_row(&self) -> RowRef<'_> {
        RowRef { at: At::Row(self) }
    }

    /// Gives this standalone row exactly `width` values, padding with Null or cutting the last.
    pub fn fit_values(&mut self, width: usize) {
        self.attrs.resize(width, Value::Null);
    }

    /// The row's id, geometry and values, moved out rather than cloned: for code that hands a
    /// batch's geometry or values on (a paste, an import, a streamed draw). The geometry is in x
    /// and y alone: [`Feature::into_shape_parts`] gives its heights and measures with it.
    pub fn into_parts(self) -> (u64, Option<Geometry>, Vec<Value>) {
        (self.id, self.geometry, self.attrs)
    }

    /// [`Feature::into_parts`], the geometry with the heights and measures of its vertices when
    /// the row has them.
    pub fn into_shape_parts(self) -> (u64, Option<Shape>, Vec<Value>) {
        (self.id, Shape::of_feature(self.geometry, self.zm), self.attrs)
    }
}

impl<'a> RowRef<'a> {
    /// The row's id.
    #[inline]
    pub fn id(self) -> u64 {
        match self.at {
            At::Row(f) => f.id,
            At::Part(p, i) => p.ids.get(i).copied().unwrap_or(0),
        }
    }

    /// The row's geometry, if it has one: its places in x and y.
    #[inline]
    pub fn geometry(self) -> Option<Cow<'a, Geometry>> {
        match self.at {
            At::Row(f) => f.geometry.as_ref().map(Cow::Borrowed),
            At::Part(p, i) => p.geoms.geometry(i),
        }
    }

    /// The row's geometry, as [`RowRef::geometry`] gives it, built into `out`, whose buffers are
    /// kept and refilled: for a walk of every row that keeps none of them.
    #[inline]
    pub fn geometry_into<'s>(self, out: &'s mut Option<Geometry>) -> Option<&'s Geometry>
    where
        'a: 's,
    {
        match self.at {
            At::Row(f) => f.geometry.as_ref(),
            At::Part(p, i) => p.geoms.geometry_into(i, out),
        }
    }

    /// The row's parts, when its geometry is a line: each a run of its vertices, read where they
    /// are kept, with no copy. `None` without a geometry or for another kind.
    #[inline]
    pub fn line_parts(self) -> Option<crate::LineParts<'a>> {
        match self.at {
            At::Row(f) => match &f.geometry {
                Some(Geometry::Line(parts)) => Some(crate::LineParts::of(parts)),
                _ => None,
            },
            At::Part(p, i) => p.geoms.line_parts(i),
        }
    }

    /// Calls `f` with each part of the row's geometry, a run of its vertices read where they are
    /// kept, with no copy: a line's parts, a polygon's rings one polygon after another, and a point
    /// or points as one. Stops at the first error.
    #[inline]
    pub fn try_for_each_part<E>(self, f: impl FnMut(&'a [crate::Coord]) -> Result<(), E>) -> Result<(), E> {
        match self.at {
            At::Row(row) => row.geometry.as_ref().map_or(Ok(()), |g| crate::shapes::each_part(g, f)),
            At::Part(p, i) => p.geoms.try_for_each_part(i, f),
        }
    }

    /// What tells this row from every other while it is borrowed: where it is kept. For what a
    /// run keeps of a row it reads again, as the row's geometry may be built anew at each read.
    #[inline]
    pub fn place(self) -> (usize, usize) {
        match self.at {
            At::Row(f) => (std::ptr::from_ref(f).addr(), 0),
            At::Part(p, i) => (std::ptr::from_ref(p).addr(), i),
        }
    }

    /// The heights and measures of the geometry's vertices, when the row has them.
    #[inline]
    pub fn zm(self) -> Option<Cow<'a, Zm>> {
        match self.at {
            At::Row(f) => f.zm().map(Cow::Borrowed),
            At::Part(p, i) => p.geoms.zm(i),
        }
    }

    /// The heights and the measures of the geometry's vertices, each when the row has it, as
    /// [`RowRef::zm`] has them, read where they are kept with no copy. Each call looks through
    /// both lists for a value [`Zm`] refuses: a pass over a row's parts or vertices reads them
    /// once for the row, not at each.
    #[inline]
    pub fn zm_lists(self) -> (Option<&'a [f64]>, Option<&'a [f64]>) {
        match self.at {
            At::Row(f) => f.zm().map_or((None, None), |zm| (zm.z(), zm.m())),
            At::Part(p, i) => p.geoms.saved_lists(i),
        }
    }

    // What a whole-layer pass reads of a row's geometry without needing the geometry itself: a
    // layer's chunk keeps its geometry flat (#3903), and these read it there, where
    // [`RowRef::geometry`] builds one.

    /// Whether the row has a geometry.
    #[inline]
    pub fn has_geometry(self) -> bool {
        match self.at {
            At::Row(f) => f.geometry.is_some(),
            At::Part(p, i) => p.geoms.is_some(i),
        }
    }

    /// Whether the row's geometry has heights or measures.
    #[inline]
    pub fn has_zm(self) -> bool {
        match self.at {
            At::Row(f) => f.zm().is_some(),
            At::Part(p, i) => p.geoms.has_zm(i),
        }
    }

    /// The kind of the row's geometry, `None` without one ([`Geometry::kind`]).
    #[inline]
    pub fn kind(self) -> Option<crate::GeometryType> {
        match self.at {
            At::Row(f) => f.geometry.as_ref().map(Geometry::kind),
            At::Part(p, i) => p.geoms.geometry_kind(i),
        }
    }

    /// Whether the row's geometry is a multipoint, which a point layer's writers store apart.
    #[inline]
    pub fn is_multi_point(self) -> bool {
        match self.at {
            At::Row(f) => matches!(f.geometry, Some(Geometry::MultiPoint(_))),
            At::Part(p, i) => p.geoms.is_multi_point(i),
        }
    }

    /// The box around the row's vertices, empty without a geometry ([`Geometry::extent`]).
    #[inline]
    pub fn extent(self) -> rustgis_geom::Extent {
        let mut e = rustgis_geom::Extent::EMPTY;
        self.for_each_coord(|c| e.expand(c));
        e
    }

    /// How many vertices the row's geometry has, 0 without one.
    #[inline]
    pub fn coord_count(self) -> usize {
        match self.at {
            At::Row(f) => f.geometry.as_ref().map_or(0, Geometry::coord_count),
            At::Part(p, i) => match p.geoms.vertices(i) {
                Ok(v) => v.len(),
                Err(whole) => whole.map_or(0, |s| s.geometry().coord_count()),
            },
        }
    }

    /// How many polygons, rings and vertices the row's geometry has, all 0 without one. A point,
    /// points or a line is one polygon; a point or points one ring, and a line's parts its rings.
    #[inline]
    pub fn counts(self) -> (usize, usize, usize) {
        match self.at {
            At::Row(f) => f.geometry.as_ref().map_or((0, 0, 0), crate::shapes::counts),
            At::Part(p, i) => p.geoms.counts(i),
        }
    }

    /// The row's geometry with `f` of each vertex ([`Geometry::map_coords`]): one copy, where
    /// `geometry()` and then `map_coords` would make two.
    #[inline]
    pub fn map_coords(self, f: &impl Fn(crate::Coord) -> crate::Coord) -> Option<Geometry> {
        match self.at {
            At::Row(feature) => feature.geometry.as_ref().map(|g| g.map_coords(f)),
            At::Part(p, i) => p.geoms.map_coords(i, f),
        }
    }

    /// Calls `f` with each vertex of the row's geometry, in [`Geometry::for_each_coord`]'s order.
    #[inline]
    pub fn for_each_coord(self, f: impl FnMut(crate::Coord)) {
        match self.at {
            At::Row(row) => {
                if let Some(g) = &row.geometry {
                    g.for_each_coord(f);
                }
            }
            At::Part(p, i) => match p.geoms.vertices(i) {
                Ok(v) => v.iter().copied().for_each(f),
                Err(whole) => {
                    if let Some(s) = whole {
                        s.geometry().for_each_coord(f);
                    }
                }
            },
        }
    }

    /// A copy of the row's geometry with the heights and measures of its vertices when it has
    /// them.
    pub fn shape(self) -> Option<Shape> {
        match self.at {
            At::Row(f) => Shape::of_feature(f.geometry.clone(), f.zm.clone()),
            At::Part(p, i) => p.geoms.shape(i),
        }
    }

    /// [`RowRef::shape`], its buffers reserved fallibly as [`Geometry::try_clone`] reserves a
    /// geometry's: for a row copied with its heights and measures.
    pub fn try_shape(self) -> Result<Option<Shape>, std::collections::TryReserveError> {
        match self.at {
            At::Row(f) => {
                let Some(geometry) = &f.geometry else { return Ok(None) };
                Shape::try_of(geometry.try_clone()?, f.zm().map(Zm::try_clone).transpose()?).map(Some)
            }
            At::Part(p, i) => p.geoms.try_shape(i),
        }
    }

    /// The value of field `field`, or Null where the row has none.
    #[inline]
    pub fn value(self, field: usize) -> ValueRef<'a> {
        self.get(field).unwrap_or(ValueRef::Null)
    }

    /// The value of field `field`, or `None` past the row's last field.
    #[inline]
    pub fn get(self, field: usize) -> Option<ValueRef<'a>> {
        match self.at {
            At::Row(f) => f.attrs.get(field).map(Value::view),
            At::Part(p, i) => p.cols.get(field).and_then(|c| c.value(i)),
        }
    }

    /// Field `field` as a [`Value`], or `None` past the row's last field: borrowed where it is
    /// kept as one, made for a number kept typed (nothing is allocated) and for packed text (a
    /// copy). For the expression evaluator, which hands field values on as `Cow<Value>`.
    /// Everything else reads [`RowRef::value`].
    #[inline]
    pub(crate) fn stored_value(self, field: usize) -> Option<std::borrow::Cow<'a, Value>> {
        match self.at {
            At::Row(f) => f.attrs.get(field).map(std::borrow::Cow::Borrowed),
            At::Part(p, i) => p.cols.get(field).and_then(|c| c.stored(i)),
        }
    }

    /// What a copy of field `field`'s value allocates for its text (0 past the row's last field),
    /// measured without making one.
    pub(crate) fn heap_bytes(self, field: usize, block: &impl Fn(usize) -> usize) -> usize {
        match self.at {
            At::Row(f) => f.attrs.get(field).map_or(0, |v| crate::columns::CellBytes::heap_bytes(v, block)),
            At::Part(p, i) => p.cols.get(field).map_or(0, |c| c.heap_bytes_at(i, block)),
        }
    }

    /// What field `field` keeps in this row: a value kept typed takes its share of the typed chunk
    /// (8 bytes for a number), a [`Value`] 24 and its text; 0 past the row's last field. For the estimate of what a layer read whole keeps.
    pub(crate) fn kept_bytes(self, field: usize) -> usize {
        match self.at {
            At::Row(f) => f.attrs.get(field).map_or(0, |v| {
                size_of::<Value>().saturating_add(match v {
                    Value::Text(s) => s.capacity(),
                    _ => 0,
                })
            }),
            At::Part(p, i) => p.cols.get(field).map_or(0, |c| c.kept_bytes(i)),
        }
    }

    /// The row's values in field order.
    pub fn values(self) -> Values<'a> {
        match self.at {
            At::Row(f) => Values::Row(f.attrs.iter()),
            At::Part(p, i) => Values::Part(p.cols.iter(), i),
        }
    }

    /// A copy of the row, for code that keeps or hands on whole rows (a clipboard, a writer, an
    /// output layer).
    pub fn to_feature(self) -> Feature {
        match self.at {
            At::Row(f) => f.clone(),
            At::Part(p, i) => p.feature(i).unwrap_or(Feature { id: 0, geometry: None, attrs: Vec::new(), zm: None }),
        }
    }
}

impl PartialEq for RowRef<'_> {
    fn eq(&self, other: &RowRef<'_>) -> bool {
        self.id() == other.id() && self.geometry() == other.geometry() && self.zm() == other.zm() && self.values().eq(other.values())
    }
}

/// Saved exactly as the [`Feature`] it is: its id, geometry and values, and when the geometry's
/// vertices have heights or measures, `z` and `m`, a number for each vertex in vertex order and
/// `null` for a vertex without one. A feature in x and y alone is saved without either, as
/// before there were any (#726).
impl<'a> serde::Serialize for RowRef<'a> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeStruct;
        // A layer's row is written from where its chunk keeps it, never built: the same bytes as
        // the built geometry and heights would write, without their copies.
        let (z, m) = match self.at {
            At::Row(f) => PerVertex::lists(f.zm()),
            At::Part(p, i) => {
                let (z, m) = p.geoms.saved_lists(i);
                let list = |values: &'a [f64]| PerVertex(Cow::Borrowed(values));
                (z.map(list), m.map(list))
            }
        };
        let mut st = s.serialize_struct("Feature", 3 + usize::from(z.is_some()) + usize::from(m.is_some()))?;
        st.serialize_field("id", &self.id())?;
        match self.at {
            At::Row(f) => st.serialize_field("geometry", &f.geometry)?,
            At::Part(p, i) => st.serialize_field("geometry", &p.geoms.saved(i))?,
        }
        st.serialize_field("attrs", &self.saved_values())?;
        if let Some(z) = z {
            st.serialize_field("z", &z)?;
        }
        if let Some(m) = m {
            st.serialize_field("m", &m)?;
        }
        st.end()
    }
}

impl serde::Serialize for Feature {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        self.as_row().serialize(s)
    }
}

/// One row: an optional geometry and one value per field.
// A `Feature` as it is saved: the schema's description is the line above.
#[derive(serde::Deserialize)]
#[cfg_attr(feature = "schema", derive(schemars::JsonSchema))]
#[serde(rename = "Feature")]
struct Saved {
    id: u64,
    geometry: Option<Geometry>,
    attrs: Vec<Value>,
    /// The height (Z) of each vertex of the geometry, in the order the geometry lists them;
    /// `null` for a vertex without one. Absent when the feature has no heights. A project that
    /// has one requires `feature-heights`.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Vec<Option<f64>>>"))]
    z: Option<PerVertex<'static>>,
    /// The measure (M) of each vertex, as `z` gives the heights.
    #[serde(default)]
    #[cfg_attr(feature = "schema", schemars(with = "Option<Vec<Option<f64>>>"))]
    m: Option<PerVertex<'static>>,
}

/// The heights (`z`) or the measures (`m`) of a geometry's vertices as they are saved beside it: a
/// number for each vertex in vertex order, `null` for one without. Counted with the document's
/// geometry.
#[derive(Clone, Debug)]
pub struct PerVertex<'a>(std::borrow::Cow<'a, [f64]>);

impl<'a> PerVertex<'a> {
    /// The two lists `zm` is saved as, each only when it has it.
    pub fn lists(zm: Option<&'a Zm>) -> (Option<Self>, Option<Self>) {
        let list = |values: &'a [f64]| PerVertex(values.into());
        zm.map_or((None, None), |zm| (zm.z().map(list), zm.m().map(list)))
    }

    /// The list on its own, for a saved item that outlives the row.
    pub fn into_owned(self) -> PerVertex<'static> {
        PerVertex(self.0.into_owned().into())
    }

    /// The shape saved as `geometry` with `z` and `m`. Lists that aren't one value for each
    /// vertex of the geometry are refused, never fitted: there is no telling which vertices they
    /// are of.
    pub fn shape(geometry: Option<Geometry>, z: Option<Self>, m: Option<Self>) -> Result<Option<Shape>, String> {
        if z.is_none() && m.is_none() {
            return Ok(geometry.map(Shape::flat));
        }
        let refused = |why: &dyn std::fmt::Display| format!("its z or m values can't be read: {why}");
        let geometry = geometry.ok_or_else(|| refused(&"it has no geometry"))?;
        let (mut z, m) = (z.map(|z| z.0.into_owned()), m.map(|m| m.0));
        // `Zm` keeps both in one list, the measures after the heights: room for them is asked
        // for here, where running out is an error of the read and not the end of the program.
        if let (Some(z), Some(m)) = (&mut z, &m) {
            z.try_reserve_exact(m.len()).map_err(|_| "not enough memory to store the geometry")?;
        }
        let zm = Zm::new(z, m.map(std::borrow::Cow::into_owned)).map_err(|e| refused(&e))?;
        Shape::with_zm(geometry, zm).map(Some).map_err(|e| refused(&e))
    }
}

/// Equal when every value has the same bits, as two [`Zm`] are.
impl PartialEq for PerVertex<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.0.len() == other.0.len() && self.0.iter().zip(&*other.0).all(|(a, b)| a.to_bits() == b.to_bits())
    }
}

impl serde::Serialize for PerVertex<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        crate::geometry_limit::write_values(&self.0, s)
    }
}

impl<'de> serde::Deserialize<'de> for PerVertex<'static> {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        crate::geometry_limit::values(d).map(|values| PerVertex(values.into()))
    }
}

/// Read as saved. Heights or measures that aren't one for each vertex of the geometry are
/// refused, never fitted: there is no telling which vertices they are of.
impl<'de> serde::Deserialize<'de> for Feature {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Feature, D::Error> {
        use serde::de::Error as _;
        let Saved { id, geometry, attrs, z, m } = Saved::deserialize(d)?;
        let shape = PerVertex::shape(geometry, z, m).map_err(|e| D::Error::custom(format!("feature {id}: {e}")))?;
        Ok(Feature::with_shape(id, shape, attrs))
    }
}

/// The schema of a feature as it is saved.
#[cfg(feature = "schema")]
impl schemars::JsonSchema for Feature {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Feature".into()
    }
    fn json_schema(generator: &mut schemars::SchemaGenerator) -> schemars::Schema {
        Saved::json_schema(generator)
    }
}

impl<'a> RowRef<'a> {
    /// The row's values, serialized exactly as a [`Feature`]'s `attrs` (a list of values): for a
    /// digest or a writer that records them as saved.
    pub fn saved_values(self) -> SavedValues<'a> {
        SavedValues(self)
    }
}

/// A row's values serialized as a list ([`RowRef::saved_values`]).
#[derive(Clone, Copy, Debug)]
pub struct SavedValues<'a>(RowRef<'a>);

impl serde::Serialize for SavedValues<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        use serde::ser::SerializeSeq;
        let values = self.0.values();
        let mut seq = s.serialize_seq(Some(values.len()))?;
        for v in values {
            seq.serialize_element(&v)?;
        }
        seq.end()
    }
}

/// A row's values in field order ([`RowRef::values`]).
#[derive(Clone, Debug)]
pub enum Values<'a> {
    #[doc(hidden)]
    Row(std::slice::Iter<'a, Value>),
    #[doc(hidden)]
    Part(std::slice::Iter<'a, Arc<crate::columns::Col>>, usize),
}

impl<'a> Iterator for Values<'a> {
    type Item = ValueRef<'a>;

    #[inline]
    fn next(&mut self) -> Option<ValueRef<'a>> {
        match self {
            Values::Row(it) => it.next().map(Value::view),
            Values::Part(it, i) => it.next().map(|c| c.value(*i).unwrap_or(ValueRef::Null)),
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = match self {
            Values::Row(it) => it.len(),
            Values::Part(it, _) => it.len(),
        };
        (n, Some(n))
    }

    fn nth(&mut self, n: usize) -> Option<ValueRef<'a>> {
        match self {
            Values::Row(it) => it.nth(n).map(Value::view),
            Values::Part(it, i) => it.nth(n).map(|c| c.value(*i).unwrap_or(ValueRef::Null)),
        }
    }
}

impl DoubleEndedIterator for Values<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        match self {
            Values::Row(it) => it.next_back().map(Value::view),
            Values::Part(it, i) => it.next_back().map(|c| c.value(*i).unwrap_or(ValueRef::Null)),
        }
    }
}

impl ExactSizeIterator for Values<'_> {}

/// A layer's rows in order ([`Features::rows`]).
#[derive(Clone)]
pub struct RowsIter<'a>(Rows<'a>);

impl<'a> Iterator for RowsIter<'a> {
    type Item = RowRef<'a>;

    #[inline]
    fn next(&mut self) -> Option<RowRef<'a>> {
        self.0.next().map(|(p, i)| RowRef { at: At::Part(p, i) })
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        self.0.size_hint()
    }
}

impl DoubleEndedIterator for RowsIter<'_> {
    fn next_back(&mut self) -> Option<Self::Item> {
        self.0.next_back().map(|(p, i)| RowRef { at: At::Part(p, i) })
    }
}

impl ExactSizeIterator for RowsIter<'_> {}

impl Features {
    /// How many rows there are.
    #[inline]
    pub fn len(&self) -> usize {
        self.table.len()
    }

    /// Whether there are no rows.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// The memory the rows hold, their geometry, attribute text and spare capacity included.
    pub fn held_bytes(&self) -> usize {
        self.table.bytes()
    }

    /// [`Features::held_bytes`] for rows a reader adds at the end, measuring each full part of
    /// them once in `counted` rather than every part each time.
    pub(crate) fn held_bytes_counted(&self, counted: &mut crate::columns::Counted) -> usize {
        self.table.bytes_counted(counted)
    }

    /// Heap storage these rows will hold after conversion to columns.
    pub fn held_bytes_for_rows(rows: &[Feature]) -> usize {
        crate::Table::held_bytes_for_rows(rows)
    }

    /// Row `row`, if there is one.
    #[inline]
    pub fn row(&self, row: usize) -> Option<RowRef<'_>> {
        self.table.part_of(row).map(|(p, i)| RowRef { at: At::Part(p, i) })
    }

    /// Every row, in order.
    pub fn rows(&self) -> RowsIter<'_> {
        RowsIter(Rows::new(&self.table))
    }

    /// The rows in the parts whose ids and shapes aren't shared with `other`, a copy of these rows made before
    /// a change or the other way round: each row whose id or shape differs, among those beside it.
    pub fn rows_apart_from<'a>(&'a self, other: &Features) -> impl Iterator<Item = RowRef<'a>> + use<'a> {
        let held = |p: &crate::columns::Part| (std::sync::Arc::as_ptr(&p.ids), std::sync::Arc::as_ptr(&p.geoms));
        let shared: std::collections::HashSet<_> = other.table.parts().iter().map(held).collect();
        let apart = self.table.parts().iter().filter(move |p| !shared.contains(&held(p)));
        apart.flat_map(|p| (0..p.len()).map(move |i| RowRef { at: At::Part(p, i) }))
    }

    /// The value of field `field` in row `row`, or Null where there is none: a cell read without
    /// going through the row.
    #[inline]
    pub fn value(&self, row: usize, field: usize) -> ValueRef<'_> {
        self.row(row).map_or(ValueRef::Null, |r| r.value(field))
    }

    /// The geometry of row `row`, if the row exists and has one.
    #[inline]
    pub fn geometry(&self, row: usize) -> Option<Cow<'_, Geometry>> {
        self.row(row).and_then(RowRef::geometry)
    }

    /// Whether row `row` exists and has a geometry, without reading the geometry.
    #[inline]
    pub fn has_geometry(&self, row: usize) -> bool {
        self.row(row).is_some_and(RowRef::has_geometry)
    }

    /// Field `field`'s value in every row, in order (Null where a row has none): what a whole-column
    /// read (a statistic, a renderer's classes) gets without visiting other fields.
    pub fn column(&self, field: usize) -> impl ExactSizeIterator<Item = ValueRef<'_>> + DoubleEndedIterator + Clone + '_ {
        self.rows().map(move |r| r.value(field))
    }

    /// An Arc-shared snapshot of field `field`'s chunks alone, without holding a strong reference
    /// to the whole `Table`, geometries, ids, or other fields (#2643).
    pub fn column_snapshot(&self, field: usize) -> crate::columns::ColumnSnapshot {
        self.table.column_snapshot(field)
    }

    /// Sets field `field` of row `row` to `value`, returning the value it replaced; `None`, and
    /// nothing changes, when the row or the field doesn't exist. Copies at most one part of the
    /// column, when an Undo snapshot shares it.
    pub fn set_value(&mut self, row: usize, field: usize, value: Value) -> Option<Value> {
        if row >= self.len() || field >= self.table.ncols() {
            return None;
        }
        let (t, mut copy) = self.table_mut(false);
        t.set_value(row, field, value, &mut copy)
    }

    /// The heights and measures of the vertices of row `row`'s geometry, when it has them.
    #[inline]
    pub fn zm(&self, row: usize) -> Option<Cow<'_, Zm>> {
        self.row(row).and_then(RowRef::zm)
    }

    /// Whether any row's geometry has heights or measures.
    pub fn any_zm(&self) -> bool {
        self.rows().any(RowRef::has_zm)
    }

    /// How many of the features have heights, and how many measures (#726). Looked for once for
    /// their geometry and kept until it changes, so an interface can ask on every frame.
    pub fn layer_zm(&self) -> LayerZm {
        *self.whole.zm.get_or_init(|| LayerZm::of(self.rows()))
    }

    /// Sets row `row`'s geometry in x and y, returning the one it replaced; `None`, and nothing
    /// changes, when there is no row `row`. The row is left without heights or measures: when it
    /// had some they are dropped, and `drops` counts the row, for the caller to say
    /// ([`ZmDrops::note`]). A write that only moved the row's vertices keeps them instead
    /// ([`Features::move_geometry`]), and an edit of its vertices gives the row a [`Shape`]
    /// ([`Features::set_shape`]).
    pub fn set_geometry(&mut self, row: usize, geometry: Option<Geometry>, drops: &mut ZmDrops) -> Option<Option<Geometry>> {
        let old = self.set_shape(row, geometry.map(Shape::flat), drops)?;
        Some(old.map(|shape| shape.into_parts().0))
    }

    /// Sets row `row`'s geometry to its own vertices moved to the places of `geometry`: the row
    /// keeps the heights and measures it has ([`Shape::moved`]). When `geometry` isn't laid out
    /// as the row's is, or the row has no geometry, it is set as [`Features::set_geometry`] sets
    /// it. `None`, and nothing changes, when there is no row `row`.
    pub fn move_geometry(&mut self, row: usize, geometry: Geometry, drops: &mut ZmDrops) -> Option<()> {
        // The values are copied, not the geometry replaced; the write below counts a drop.
        let shape = Shape::carrying(geometry, self.row(row)?.zm().as_deref());
        self.set_shape(row, Some(shape), drops).map(|_| ())
    }

    /// Sets row `row`'s geometry to `shape`, with the heights and measures of its vertices when
    /// it has them, returning the one it replaced; `None`, and nothing changes, when there is no
    /// row `row`. A shape without heights given to a row that has them, or without its measures,
    /// drops them, and `drops` counts the row; taking a row's geometry away (`None`) counts nothing,
    /// as they go with it.
    pub fn set_shape(&mut self, row: usize, shape: Option<Shape>, drops: &mut ZmDrops) -> Option<Option<Shape>> {
        if row >= self.len() {
            return None;
        }
        let given = shape.as_ref().map(|s| (s.zm().is_some_and(|zm| zm.z().is_some()), s.zm().is_some_and(|zm| zm.m().is_some())));
        let (t, mut copy) = self.table_mut(true);
        let old = t.set_shape(row, shape, &mut copy)?;
        if let (Some((z, m)), Some(had)) = (given, old.as_ref().and_then(Shape::zm))
            && had.lost_kinds(z, m)
        {
            drops.add_row();
        }
        Some(old)
    }

    /// [`Features::set_shape`] of each of `shapes` (a row and its shape) in turn, as it would
    /// leave the rows and count `drops`, rows past the end skipped; a row given twice ends with
    /// its last shape. The rows a piece of storage holds ([`Features::rows_stored_with`]) are
    /// written together where they come one after another, the piece built again at most once,
    /// so a command that gives many rows a geometry of another size takes time in proportion to
    /// the layer, not to its rows times their pieces' size. One piece's shapes are held at a time,
    /// as `shapes` gives them, and the piece built beside the one it replaces. The rows' old shapes
    /// aren't built: a caller that keeps them takes them first, as [`RowRef::to_feature`] does.
    ///
    /// When the room to build a piece again is refused, its rows are written one at a time, as
    /// [`Features::set_shape`] writes them.
    ///
    /// It takes no Cancel check. A command that edits the session's layer with it runs on the UI
    /// thread, the only one that changes that layer, and stopping partway would leave some rows
    /// written with no Undo step. A tool, off that thread, checks Cancel as it makes the shapes and
    /// gives them a piece at a time.
    pub fn set_shapes(&mut self, shapes: impl IntoIterator<Item = (usize, Option<Shape>)>, drops: &mut ZmDrops) {
        let len = self.len();
        let mut shapes = shapes.into_iter().filter(|(row, _)| *row < len).peekable();
        if shapes.peek().is_none() {
            return;
        }
        let (t, mut copy) = self.table_mut(true);
        t.set_shapes(&mut shapes, &mut copy, &mut || drops.add_row());
    }

    /// The rows kept in one piece of storage with row `row` (empty past the end): a caller that
    /// works its rows out from the layer as it writes them gives [`Features::set_shapes`] these at
    /// once, holding no more than a piece's shapes.
    pub fn rows_stored_with(&self, row: usize) -> std::ops::Range<usize> {
        self.table.part_rows(row).unwrap_or(row..row)
    }

    /// Sets row `row`'s id, returning the one it replaced; `None`, and nothing changes, when there
    /// is no row `row`.
    pub fn set_id(&mut self, row: usize, id: u64) -> Option<u64> {
        if row >= self.len() {
            return None;
        }
        self.max_id = None;
        let (t, mut copy) = self.table_mut(false);
        t.set_id(row, id, &mut copy)
    }

    /// Replaces row `row` (its id, geometry and values) with `feature`, returning the row it
    /// replaced; gives `feature` back, and nothing changes, when there is no row `row`. The row
    /// has the heights and measures `feature` carries, and none when it carries none; the row
    /// returned carries those it had, and nothing is counted: the caller has the row replaced,
    /// and answers for what it had. Copies at most the part of each column the row is in.
    pub fn replace_row(&mut self, row: usize, feature: Feature) -> Result<Feature, Feature> {
        let Some(old) = self.row(row).map(RowRef::to_feature) else { return Err(feature) };
        let width = self.width();
        if feature.attrs.len() > width {
            self.add_columns(feature.attrs.len() - width, Value::Null);
        }
        let Feature { id, geometry, attrs, zm } = feature;
        self.set_id(row, id);
        // The whole row is another's now: what it had is in the row returned.
        self.set_shape(row, Shape::of_feature(geometry, zm), &mut ZmDrops::default());
        let mut values = attrs.into_iter();
        for k in 0..self.width() {
            self.set_value(row, k, values.next().unwrap_or(Value::Null));
        }
        Ok(old)
    }

    /// Reserves the table's id, geometry and column buffers for at least `n` more rows at its
    /// current width. Consecutive appends use those buffers without growing them. A wider row
    /// can allocate, as can appending after another edit or after sharing the table with a clone.
    /// Reserve again before appending in those cases. Memory owned by the values being appended,
    /// such as text or the vertices of a line, is the caller's responsibility.
    pub fn try_reserve_rows(&mut self, n: usize) -> Result<(), std::collections::TryReserveError> {
        Table::try_reserve_rows(&mut self.table, n)
    }

    /// Gives every row exactly `width` values, padding with Null or cutting the last, and returns
    /// how many rows changed: a layer whose rows came from elsewhere fitted to its fields. Every
    /// row has the same width, so this adds or drops whole columns; with none to change, nothing
    /// is copied.
    pub fn fit_values(&mut self, width: usize) -> usize {
        let have = self.width();
        if have == width || self.is_empty() {
            if have < width {
                self.add_columns(width - have, Value::Null);
            }
            while self.width() > width {
                self.remove_column(self.width() - 1);
            }
            return 0;
        }
        if have < width {
            self.add_columns(width - have, Value::Null);
        } else {
            while self.width() > width {
                self.remove_column(self.width() - 1);
            }
        }
        self.len()
    }

    /// Pads row `row` with Null up to `width` values. Every row has the same width, so this adds
    /// columns of Null when the rows have fewer than `width`.
    pub fn pad_row_values(&mut self, row: usize, width: usize) {
        if row < self.len() && self.width() < width {
            self.add_columns(width - self.width(), Value::Null);
        }
    }

    /// [`Features::remove_column`], calling `step` once first (for Cancel); its error leaves the
    /// rows as they were. With no column `field`, nothing changes and `step` isn't called.
    pub fn try_remove_column<E>(&mut self, field: usize, mut step: impl FnMut() -> Result<(), E>) -> Result<(), E> {
        if field >= self.width() {
            return Ok(());
        }
        step()?;
        self.remove_column(field);
        Ok(())
    }

    /// Additional memory for adding one null column, or for removing a column. Existing
    /// chunks are shared with the old table. Adding also holds the new chunks before install.
    pub fn column_edit_bytes(&self, add_null_column: bool) -> usize {
        if add_null_column { self.table.add_null_column_bytes() } else { self.table.column_edit_metadata_bytes(0) }
    }

    /// An upper bound on a field write: the shared table's index and every chunk of one column.
    /// The measurement callback can reuse cached sizes of chunks, including their heap values.
    pub fn column_write_bytes(&self, field: usize, measure: impl FnMut(crate::Piece) -> usize) -> usize {
        self.table.column_write_bytes(field, measure)
    }

    /// Adds a column after the last, holding `value` in every row (Add Field): one new column,
    /// nothing else changed or copied.
    pub fn add_column(&mut self, value: Value) {
        self.add_columns(1, value);
    }

    /// Adds `n` columns after the last, each holding `value` in every row.
    pub fn add_columns(&mut self, n: usize, value: Value) {
        let done: Result<(), std::convert::Infallible> = self.try_add_columns(n, value, || Ok(()));
        let Ok(()) = done;
    }

    /// [`Features::add_columns`], calling `step` before each row (for progress and Cancel); its
    /// error leaves the rows as they were, as the columns are added only once made. The new
    /// columns are the only memory it takes: every other column stays shared with copies of the
    /// rows (an Undo snapshot).
    pub fn try_add_columns<E>(&mut self, n: usize, value: Value, mut step: impl FnMut() -> Result<(), E>) -> Result<(), E> {
        if n == 0 {
            return Ok(());
        }
        if self.is_empty() {
            crate::rows_copy::allocate(self.table.column_edit_metadata_bytes(n));
            let (t, _) = self.table_mut(false);
            t.add_columns(n, &value);
            return Ok(());
        }
        let built = self.table.build_columns(n, &value, &mut step)?;
        crate::rows_copy::allocate(self.table.column_edit_metadata_bytes(n));
        let (t, _) = self.table_mut(false);
        t.install_columns(built);
        Ok(())
    }

    /// New rows holding these rows' values, their columns shared rather than copied, with
    /// `geometry` (one per row, in order) and ids numbered from 1: for a tool whose output keeps
    /// every input row's values with a new shape (Feature To Point). The new rows are in x and y
    /// alone. Gives `geometry` back when there isn't one per row.
    pub fn with_geometry(&self, geometry: Vec<Option<Geometry>>) -> Result<Features, Vec<Option<Geometry>>> {
        let n = geometry.len();
        let table = self.table.with_geometry(geometry)?;
        Ok(Features {
            table: Arc::new(table),
            shapes: Default::default(),
            whole: Default::default(),
            codes: Default::default(),
            max_id: Some(n as u64),
            id_floor: 0,
            numbers: Default::default(),
        })
    }

    /// New rows holding the rows `rows` lists, in that order, with ids numbered from 1: a tool's
    /// output that keeps some of a layer's rows as they are (Export Features). When `rows` is in
    /// ascending order, each part whose rows are all listed is shared with these rows rather than
    /// copied; any other listed row is copied, as compactly as a reader holds it. A row past the
    /// last is left out. `step` is told, a part at a time, how many listed rows were handled, and
    /// stops the copy with its error (Cancel); memory the computer refuses for the copy stops it
    /// with [`CopyStop::Memory`].
    pub fn subset<E>(&self, rows: &[usize], step: impl FnMut(usize) -> Result<(), E>) -> Result<Features, CopyStop<E>> {
        self.subset_with(rows, false, step)
    }

    /// [`Features::subset`], each row keeping its id: a selection a tool works on as a layer of its
    /// own (Join Field's selected rows, a selection sent to a plugin or GeoLibre).
    pub fn subset_keeping_ids<E>(&self, rows: &[usize], step: impl FnMut(usize) -> Result<(), E>) -> Result<Features, CopyStop<E>> {
        self.subset_with(rows, true, step)
    }

    /// Every row as new rows with ids numbered from 1, as [`Features::subset`] gives them when all
    /// are listed, without a list of them: each part's geometry and columns are shared.
    pub fn renumbered<E>(&self, mut step: impl FnMut(usize) -> Result<(), E>) -> Result<Features, CopyStop<E>> {
        let table = self.table.renumbered(&mut step)?;
        let n = table.len() as u64;
        Ok(Features {
            table: Arc::new(table),
            shapes: Default::default(),
            whole: Default::default(),
            codes: Default::default(),
            max_id: Some(n),
            id_floor: 0,
            numbers: Default::default(),
        })
    }

    fn subset_with<E>(
        &self,
        rows: &[usize],
        keep_ids: bool,
        mut step: impl FnMut(usize) -> Result<(), E>,
    ) -> Result<Features, CopyStop<E>> {
        if let Some(table) = self.table.subset(rows, keep_ids, &mut step) {
            let table = table?;
            let n = table.len() as u64;
            return Ok(Features {
                table: Arc::new(table),
                shapes: Default::default(),
                whole: Default::default(),
                codes: Default::default(),
                max_id: (!keep_ids).then_some(n),
                id_floor: 0,
                numbers: Default::default(),
            });
        }
        // Row by row, each part packed as it fills ([`Features::try_push_row`]), so no more than a
        // part's rows are held as values; every buffer grows fallibly.
        let mut out = Features::default();
        let mut id = 0u64;
        for chunk in rows.chunks(crate::columns::PART) {
            step(chunk.len()).map_err(CopyStop::Step)?;
            for row in chunk.iter().filter_map(|&r| self.row(r)) {
                id = id.saturating_add(1);
                let mut values = Vec::new();
                values.try_reserve_exact(self.width())?;
                for v in row.values() {
                    values.push(v.try_to_value()?);
                }
                out.try_push_shape(if keep_ids { row.id() } else { id }, row.try_shape()?, values)?;
            }
        }
        out.max_id = (!keep_ids).then_some(id);
        Ok(out)
    }

    /// Adds a column after the last holding `values`, one per row in order; gives `values` back,
    /// and nothing changes, when there isn't one per row (Join Field's new columns).
    pub fn push_column(&mut self, values: Vec<Value>) -> Result<(), Vec<Value>> {
        if values.len() != self.len() {
            return Err(values);
        }
        let (t, _) = self.table_mut(false);
        t.push_column(values)
    }

    /// How many values each row has: the number of columns.
    pub fn width(&self) -> usize {
        self.table.ncols()
    }

    /// Removes column `field` (Delete Field); nothing else is copied.
    pub fn remove_column(&mut self, field: usize) {
        if field >= self.table.ncols() {
            return;
        }
        crate::rows_copy::allocate(self.table.column_edit_metadata_bytes(0));
        let (t, _) = self.table_mut(false);
        t.remove_column(field);
    }

    /// Stores field `field` again as a read column is stored (numbers, packed text or a
    /// dictionary, #3902) where writes left it as values: call it after writing most of a column
    /// cell by cell (Calculate Field, Convert Field), which leaves a new field's chunks, and packed
    /// text written with other text, as values for good. Chunks an Undo step or another copy of the
    /// rows shares are left as they are, so nothing is copied; the values read the same. One pass
    /// over the column's chunks, without a look at Cancel (about as long as reading it once).
    pub fn pack_column(&mut self, field: usize) {
        if let Some(t) = std::sync::Arc::get_mut(&mut self.table) {
            t.changing();
            t.pack_column(field);
        }
    }

    /// Replaces column `field` with `values`, one per row in order, returning the old column
    /// (Calculate Field): the change a column-shaped edit records. Gives `values` back, and
    /// nothing changes, when there isn't one per row or there is no field `field`.
    pub fn replace_column(&mut self, field: usize, values: Vec<Value>) -> Result<Vec<Value>, Vec<Value>> {
        if values.len() != self.len() || field >= self.table.ncols() {
            return Err(values);
        }
        let (t, mut copy) = self.table_mut(false);
        t.replace_column(field, values, true, &mut copy)
    }

    /// Sets column `field` to `values`, one per row in order, dropping the old ones (Calculate
    /// Geometry's fields): only the new column is new memory. Gives `values` back, and nothing
    /// changes, when there isn't one per row or there is no field `field`.
    pub fn set_column(&mut self, field: usize, values: Vec<Value>) -> Result<(), Vec<Value>> {
        if values.len() != self.len() || field >= self.table.ncols() {
            return Err(values);
        }
        let (t, mut copy) = self.table_mut(false);
        t.replace_column(field, values, false, &mut copy).map(drop)
    }

    /// From now on, new rows ([`crate::Dataset::push`]) are given ids above `id`, even once the rows
    /// holding the highest ids are removed: for a layer whose ids up to `id` belong to rows given to
    /// it from elsewhere (a field package's), which a new row must never be taken for.
    pub fn keep_ids_above(&mut self, id: u64) {
        self.id_floor = self.id_floor.max(id);
    }

    /// Numbers the rows for `@row_number` as `numbers` says: for a window of a layer read in place.
    /// Rows put in their place start again at [`crate::RowNumbers::Rows`].
    pub fn number_rows(&mut self, numbers: crate::RowNumbers) {
        self.numbers = numbers;
    }

    /// How the rows are numbered for `@row_number` ([`Features::number_rows`]).
    pub fn row_numbers(&self) -> crate::RowNumbers {
        self.numbers
    }

    /// The id new rows are kept above ([`Features::keep_ids_above`]), 0 for none.
    pub fn id_floor(&self) -> u64 {
        self.id_floor
    }

    /// The highest id a row has, or that new rows are kept above ([`Features::keep_ids_above`]):
    /// the next new row's id is one more.
    pub fn highest_id(&self) -> u64 {
        self.highest_row_id().max(self.id_floor)
    }

    /// The id the first of `n` new rows takes, one above [`Features::highest_id`], when all `n`
    /// have one free above it below `i64::MAX`, the largest id a GeoPackage or PostGIS feature can
    /// have (so the last still leaves room for the next); `None` when they haven't, for a caller to
    /// refuse rather than give an id a table can't hold, or two rows one id. No rows always fit.
    pub fn free_ids(&self, n: usize) -> Option<u64> {
        if n == 0 {
            return Some(self.highest_id().saturating_add(1));
        }
        let first = self.highest_id().checked_add(1)?;
        let last = first.checked_add(u64::try_from(n).ok()?.saturating_sub(1))?;
        (last < i64::MAX.unsigned_abs()).then_some(first)
    }

    /// Appends `feature` as the last row, keeping its id.
    pub fn push_row(&mut self, feature: Feature) {
        let id = feature.id;
        let (t, mut copy) = self.table_for_change(false);
        t.push(feature, &mut copy);
        self.appended(id);
    }

    /// Appends `feature` as the last row, keeping its id, propagating allocation failures when
    /// growing the table's part or column buffers. On error the rows are unchanged.
    pub fn try_push_row(&mut self, feature: Feature) -> Result<(), std::collections::TryReserveError> {
        let id = feature.id;
        let mut copy = crate::rows_copy::fire;
        Table::try_push_row(&mut self.table, feature, &mut copy)?;
        self.appended(id);
        Ok(())
    }

    /// [`Features::try_push_row`] of a row given as its id, its geometry as stored and its values:
    /// no allocation is made for the row but those it reserves.
    pub fn try_push_shape(&mut self, id: u64, shape: Option<Shape>, attrs: Vec<Value>) -> Result<(), std::collections::TryReserveError> {
        let mut copy = crate::rows_copy::fire;
        Table::try_push_entry(&mut self.table, id, shape, attrs, &mut copy)?;
        self.appended(id);
        Ok(())
    }

    /// Appends a row of id `id`, `geometry` and the values `attrs`, in field order: a row made from
    /// its parts, such as one copied in from another layer's fields.
    pub fn push_parts(&mut self, id: u64, geometry: Option<Geometry>, attrs: Vec<Value>) {
        self.push_row(Feature::new(id, geometry, attrs));
    }

    /// Appends a row of id `id`, `geometry` and the values `attrs`, in field order, propagating
    /// allocation failures when growing the table's part or column buffers.
    pub fn try_push_parts(
        &mut self,
        id: u64,
        geometry: Option<Geometry>,
        attrs: Vec<Value>,
    ) -> Result<(), std::collections::TryReserveError> {
        self.try_push_row(Feature::new(id, geometry, attrs))
    }

    /// Unused row-slot bytes currently held by the unfinished last part of the table.
    pub fn tail_spare_bytes(&self) -> usize {
        self.table.tail_spare_bytes()
    }

    /// Unused bytes the unfinished last part would hold after [`Features::try_push_row`] appends
    /// one row of `width` values and `geometry` with `zm` (its row slots, and room its geometry's
    /// buffers grew by), computed before any growth allocation occurs; for the row that fills the
    /// part, the most fitting its vertices holds beside it during the push.
    pub fn next_push_spare_bytes(&self, width: usize, geometry: Option<&Geometry>, zm: Option<&Zm>) -> usize {
        Table::next_push_spare_bytes(&self.table, width, geometry, zm)
    }

    /// Appends every row of `rows`, keeping their ids: whole parts at a time, so a reader's
    /// chunks are kept as columns as they come rather than as rows first.
    pub fn extend_rows(&mut self, rows: impl IntoIterator<Item = Feature>) {
        let rows: Vec<Feature> = rows.into_iter().collect();
        if rows.is_empty() {
            return;
        }
        self.max_id = None;
        let (t, mut copy) = self.table_for_append();
        t.extend(rows, &mut copy);
    }

    /// What appending a read batch allocates decoding the encoded columns of an unfinished last
    /// part, while they are still held.
    pub(crate) fn decoded_tail_bytes(&self) -> usize {
        self.table.decoded_tail_bytes()
    }

    /// The most appending a read batch of `rows` allocates for their geometry
    /// ([`crate::columns::Table::read_geometry_bytes`]).
    pub(crate) fn read_geometry_bytes(&self, rows: &[Feature]) -> usize {
        self.table.read_geometry_bytes(rows)
    }

    /// Appends rows to a fresh reader-owned table, propagating allocation failures, typing numbers
    /// within `scratch` bytes (if given). A reader discards the table if allocation fails.
    pub(crate) fn try_extend_read(
        &mut self,
        rows: Vec<Feature>,
        width: usize,
        scratch: Option<usize>,
    ) -> Result<(), std::collections::TryReserveError> {
        self.max_id = None;
        let (table, _) = self.table_mut(true);
        table.try_extend_read(rows, width, scratch)
    }

    /// Removes row `row`, moving the rows after it up one, and returns it; `None`, and nothing
    /// changes, when there is no row `row`.
    pub fn remove_row(&mut self, row: usize) -> Option<Feature> {
        if row >= self.len() {
            return None;
        }
        self.max_id = None;
        let (t, mut copy) = self.table_mut(true);
        t.remove_row(row, &mut copy)
    }

    /// Removes the rows at `rows` and returns them, in the order given; a row given twice or
    /// past the end is skipped, as [`Features::remove_row`] skips it. The rows go in one pass,
    /// rebuilding only the parts that lose rows: a scattered selection doesn't move the rows
    /// after each of its rows once for every one. Rows given in descending
    /// order come back as removing them one at a time with `remove_row` gives them.
    ///
    /// The commands that remove rows (Delete, Cut, Merge) call this on the UI thread without a
    /// Cancel check: they edit the session's layer, which only that thread changes, and the Undo
    /// step takes every row removed, so stopping partway would leave an edit with no step.
    pub fn remove_rows(&mut self, rows: &[usize]) -> Vec<Feature> {
        let mut keep = vec![true; self.len()];
        let mut removed = Vec::new();
        for &row in rows {
            if let Some(kept) = keep.get_mut(row).filter(|kept| **kept) {
                *kept = false;
                removed.extend(self.row(row).map(RowRef::to_feature));
            }
        }
        if removed.is_empty() {
            return removed;
        }
        self.max_id = None;
        let (t, mut copy) = self.table_mut(true);
        t.remove_unkept(&keep, &mut copy);
        removed
    }

    /// Keeps the rows `keep` says yes to, in order, asking it once per row. When it keeps them
    /// all, nothing changes and the rows stay shared; otherwise only the parts that lose rows are
    /// copied.
    pub fn retain_rows(&mut self, mut keep: impl FnMut(RowRef<'_>) -> bool) {
        let kept: Vec<bool> = self.rows().map(&mut keep).collect();
        if kept.iter().all(|k| *k) {
            return;
        }
        self.max_id = None;
        let (t, mut copy) = self.table_mut(true);
        t.retain(&kept, &mut copy);
    }

    /// Keeps the first `len` rows.
    pub fn truncate_rows(&mut self, len: usize) {
        if len < self.len() {
            self.max_id = None;
            let (t, mut copy) = self.table_mut(true);
            t.truncate(len, &mut copy);
        }
    }

    /// Copies each row's id from the matching row of `other`, truncating to `other.len()` if
    /// `self` has more rows. Updates in place when these rows aren't shared.
    pub fn copy_ids_from(&mut self, other: &Features) {
        self.truncate_rows(other.len());
        self.max_id = None;
        let ids: Vec<u64> = other.rows().map(RowRef::id).collect();
        if self.rows().map(RowRef::id).eq(ids.iter().copied()) {
            return;
        }
        let (t, mut copy) = self.table_mut(false);
        for (row, id) in ids.into_iter().enumerate() {
            t.set_id(row, id, &mut copy);
        }
    }

    /// Runs `f` on every row's id and geometry, as features without values, for work that rewrites
    /// geometry in place (a change of coordinate system), a run of parts at a time within about
    /// [`GEOMETRY_RUN_BYTES`] of geometry as stored, with the position of the run's first row: a
    /// conversion of the whole layer builds one run of rows at a time, not every row at once. The
    /// geometry and ids are put back by position afterwards, the values untouched. A row's heights
    /// and measures go out and back with its feature: `f` moves a geometry's vertices where they
    /// are, keeping their number and order, takes a row's geometry away, or gives it another with
    /// `Feature::set_shape`. A geometry put back with another number of vertices is left without
    /// heights or measures, which is a last check and not a way to replace one. The slice keeps
    /// row positions and count. All or nothing: an error from `f` (a refusal or a Cancel) leaves
    /// every row as it was.
    pub(crate) fn try_geometry_runs<E>(&mut self, f: impl FnMut(&mut [Feature], usize) -> Result<(), E>) -> Result<(), E> {
        self.try_geometry_runs_within(GEOMETRY_RUN_BYTES, f)
    }

    /// [`Features::try_geometry_runs`] with runs of about `budget` bytes.
    pub(crate) fn try_geometry_runs_within<E>(
        &mut self,
        budget: usize,
        f: impl FnMut(&mut [Feature], usize) -> Result<(), E>,
    ) -> Result<(), E> {
        let (t, mut copy) = self.table_mut(true);
        let r = t.try_geometry_runs(&mut copy, budget, f);
        self.max_id = None;
        r
    }

    /// Calls `f` with each row's position and its value of field `field`, to change it in place:
    /// a column rewritten without building rows (parsing text to numbers, trimming). Copies only
    /// the parts of the column a copy of the layer (an Undo snapshot) holds. An error from `f`
    /// stops it there, the rows before changed.
    pub fn try_each_value_mut<E>(&mut self, field: usize, f: impl FnMut(usize, &mut Value) -> Result<(), E>) -> Result<(), E> {
        self.try_each_value_mut_within(field, None, f)
    }

    /// [`Features::try_each_value_mut`] for a reader, typing or encoding the column's parts again
    /// only within the `scratch` bytes (if given) its read has left.
    pub(crate) fn try_each_value_mut_within<E>(
        &mut self,
        field: usize,
        scratch: Option<usize>,
        f: impl FnMut(usize, &mut Value) -> Result<(), E>,
    ) -> Result<(), E> {
        if field >= self.table.ncols() || self.is_empty() {
            return Ok(());
        }
        let (t, mut copy) = self.table_mut(false);
        t.each_value_mut(field, &mut copy, scratch, f)
    }

    /// Calls `visit` with the rows as features, a part (up to a few thousand rows) at a time, in
    /// order: for a writer that takes a slice of rows, building no more than one part's worth.
    pub fn visit_row_chunks<E>(&self, mut visit: impl FnMut(&[Feature]) -> Result<(), E>) -> Result<(), E> {
        for p in self.table.parts() {
            let rows: Vec<Feature> = (0..p.len()).filter_map(|i| p.feature(i)).collect();
            visit(&rows)?;
        }
        Ok(())
    }

    /// Calls `visit` with the rows as features, `n` at a time (the last run can be shorter), in
    /// order: for a writer whose output follows the runs it is given (a GeoParquet row group), at
    /// the cost of building `n` rows at once.
    pub fn visit_rows_by<E>(&self, n: usize, mut visit: impl FnMut(&[Feature]) -> Result<(), E>) -> Result<(), E> {
        let n = n.max(1);
        let mut run = Vec::with_capacity(n.min(self.len()));
        for row in self.rows() {
            run.push(row.to_feature());
            if run.len() == n {
                visit(&run)?;
                run.clear();
            }
        }
        if !run.is_empty() {
            visit(&run)?;
        }
        Ok(())
    }

    /// A copy of every row as a [`Feature`]: for tests and for code that needs the rows as a list,
    /// at the cost of building it.
    pub fn to_rows(&self) -> Vec<Feature> {
        self.rows().map(RowRef::to_feature).collect()
    }
}

#[cfg(test)]
mod tests {
    use crate::{Dataset, Feature, Features, Field, FieldType, Geometry, GeometryType, RowRef, Value, ValueRef};

    /// Removing rows in one pass gives what removing them one at a time from the last does: the
    /// rows returned, in the order given, and the rows left, ids and all. Scattered, contiguous,
    /// all or none, given twice or past the end, across parts, with heights and measures and rows
    /// kept whole; an Undo step sharing the rows keeps its own.
    #[test]
    fn rows_removed_in_one_pass_are_those_removed_one_at_a_time() {
        let n = crate::columns::PART * 2 + 300;
        let row = |i: usize| {
            let line = |k: usize| Geometry::Line(vec![(0..k).map(|v| crate::Coord::new((i * 3 + v) as f64, v as f64)).collect()]);
            let shape = match i % 7 {
                // Heights and measures, heights alone, and a row of 65,536 vertices, kept whole.
                0 => {
                    crate::Shape::with_zm(line(3), crate::Zm::new(Some(vec![1.0, 2.0, i as f64]), Some(vec![0.0, 5.0, 9.0])).unwrap()).ok()
                }
                1 => crate::Shape::with_zm(line(2), crate::Zm::new(Some(vec![i as f64, 4.0]), None).unwrap()).ok(),
                2 if i % 1000 == 2 => Some(crate::Shape::flat(line(1 << 16))),
                3 => None,
                _ => Some(crate::Shape::flat(line(2 + i % 4))),
            };
            Feature::with_shape(i as u64 * 10 + 1, shape, vec![Value::Int(i as i64), Value::Text(format!("r{i}"))])
        };
        let layer = Features::from((0..n).map(row).collect::<Vec<_>>());
        let part = crate::columns::PART;
        let selections: Vec<(&str, Vec<usize>)> = vec![
            ("scattered", (0..n).step_by(2).collect()),
            ("contiguous", (part - 50..part + 70).collect()),
            ("all", (0..n).collect()),
            ("none", vec![]),
            ("twice and past the end", vec![3, 3, 9, n, n + 7, part * 2 + 1, 9]),
            ("across parts", vec![0, part - 1, part, part * 2 - 1, n - 1]),
        ];
        for (what, rows) in selections {
            let mut sorted = rows.clone();
            sorted.sort_unstable();
            sorted.dedup();
            let mut one_by_one = layer.clone();
            let singly: Vec<Feature> = sorted.iter().rev().filter_map(|&r| one_by_one.remove_row(r)).collect();
            let mut at_once = layer.clone();
            let undo = at_once.clone();
            let descending: Vec<usize> = sorted.iter().rev().copied().collect();
            let removed = at_once.remove_rows(&descending);
            assert_eq!(removed, singly, "{what}: the rows returned");
            assert!(at_once == one_by_one, "{what}: the rows left");
            // The next row's id, as one past the largest left.
            let next = |f: &mut Features| {
                f.push_with_new_id(None, vec![]);
                f.rows().next_back().map(RowRef::id)
            };
            assert_eq!(next(&mut at_once.clone()), next(&mut one_by_one.clone()), "{what}: the next id");
            assert!(undo == layer, "{what}: the shared step keeps its rows");
            // In the order given, each row once.
            let mut given = layer.clone();
            let firsts: Vec<u64> = given.remove_rows(&rows).iter().map(|f| f.id).collect();
            let mut seen = std::collections::HashSet::new();
            let want: Vec<u64> = rows.iter().filter(|&&r| r < n && seen.insert(r)).map(|&r| r as u64 * 10 + 1).collect();
            assert_eq!(firsts, want, "{what}: in the order given");
            assert!(given == at_once, "{what}");
        }
    }

    impl Features {
        fn subset_all(&self, rows: &[usize]) -> Features {
            self.subset(rows, |_| Ok::<(), ()>(())).unwrap()
        }
    }

    fn layer() -> Dataset {
        let fields = vec![Field::new("name", FieldType::Text), Field::new("n", FieldType::Integer)];
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), vec![Value::Text("a".into()), Value::Int(1)]);
        ds.push(None, vec![Value::Text("b".into()), Value::Int(2)]);
        ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(3.0, 4.0))), vec![Value::Text("c".into())]);
        ds
    }

    #[test]
    fn a_subset_keeps_the_order_it_is_given_and_numbers_its_rows() {
        let ds = layer();
        let names = |f: &Features| f.rows().map(|r| (r.id(), r.value(0).to_value())).collect::<Vec<_>>();
        let t = |s: &str| Value::Text(s.into());
        assert_eq!(names(&ds.features.subset_all(&[0, 2])), [(1, t("a")), (2, t("c"))]);
        // Out of order, as a selection made by clicking can be, and with a row past the last.
        assert_eq!(names(&ds.features.subset_all(&[2, 0, 9])), [(1, t("c")), (2, t("a"))]);
        // Out of order across more than one part: built a part at a time, each row where it was listed.
        let n = crate::columns::PART + 3;
        let class = |i: usize| Value::Text(format!("class {}", i % 3));
        let many =
            Features::from((0..n).map(|i| Feature::new(i as u64 + 1, None, vec![Value::Int(i as i64), class(i)])).collect::<Vec<_>>());
        // A row past the last first, which mustn't leave a short part for the rest to be added to row by row.
        let reversed: Vec<usize> = std::iter::once(n).chain((0..n).rev()).collect();
        let back = many.subset_all(&reversed);
        assert_eq!(back.len(), n);
        // A step's error stops either way of copying.
        assert!(many.subset(&reversed, |_| Err(())).is_err());
        assert!(many.subset(&[0, 1], |_| Err(())).is_err());
        assert!(back.rows().enumerate().all(|(i, r)| r.id() == i as u64 + 1 && r.value(0) == Value::Int((n - 1 - i) as i64)));
        // The full part keeps its few distinct values encoded.
        assert!(back.table.parts().first().and_then(|p| p.cols.get(1)).is_some_and(|c| c.is_encoded()));
        // A row added afterwards takes the next id.
        let mut out = Dataset::new("out", GeometryType::Point, ds.fields.clone());
        out.features = ds.features.subset_all(&[2, 0]);
        out.push(None, vec![]);
        assert_eq!(out.features.row(2).map(RowRef::id), Some(3));

        // Kept ids: a whole part listed in order shares the part, ids too; the rest are copied
        // with theirs, in either order.
        let ids = |f: &Features| f.rows().map(RowRef::id).collect::<Vec<_>>();
        let fail = |_| Err::<(), ()>(());
        let ok = |_| Ok::<(), ()>(());
        let sparse: Vec<usize> = (0..n).filter(|i| *i == 0 || *i >= crate::columns::PART).collect();
        let kept = many.subset_keeping_ids(&sparse, ok).unwrap();
        assert_eq!(ids(&kept), sparse.iter().map(|&i| i as u64 + 1).collect::<Vec<_>>());
        assert_eq!(
            kept.rows().map(|r| r.to_feature()).collect::<Vec<_>>(),
            sparse.iter().filter_map(|&i| many.row(i).map(|r| r.to_feature())).collect::<Vec<_>>()
        );
        let whole: Vec<usize> = (0..crate::columns::PART + 1).collect();
        let shared = many.subset_keeping_ids(&whole, ok).unwrap();
        assert!(std::sync::Arc::ptr_eq(&shared.table.parts()[0].ids, &many.table.parts()[0].ids));
        assert_eq!(ids(&shared), whole.iter().map(|&i| i as u64 + 1).collect::<Vec<_>>());
        let back = many.subset_keeping_ids(&[5, 2, 9, n], ok).unwrap();
        assert_eq!(ids(&back), [6, 3, 10]);
        assert!(many.subset_keeping_ids(&whole, fail).is_err());
        // A row added afterwards takes an id past the largest kept.
        let mut out = Dataset::new("out", GeometryType::Point, ds.fields.clone());
        out.features = ds.features.subset_keeping_ids(&[2, 0], ok).unwrap();
        out.push(None, vec![]);
        assert_eq!(out.features.row(2).map(RowRef::id), Some(4));
    }

    #[test]
    fn typed_numbers_round_trip_through_a_saved_project_and_undo() {
        let n = crate::columns::PART * 2 + 70;
        let row = |i: usize| {
            let maybe = if i.is_multiple_of(5) { Value::Null } else { Value::Int(-(i as i64)) };
            Feature::new(i as u64 + 1, None, vec![Value::Int(i as i64), Value::Float(i as f64 / 4.0), maybe])
        };
        let features = Features::from((0..n).map(row).collect::<Vec<_>>());
        let typed = |f: &Features| f.table.parts().iter().all(|p| p.cols.iter().all(|c| c.is_typed()));
        assert!(typed(&features));
        let back: Features = serde_json::from_str(&serde_json::to_string(&features).unwrap()).unwrap();
        assert_eq!(back, features);
        assert!(typed(&back), "an opened project keeps its numbers typed");
        assert_eq!(back.value(10, 2), ValueRef::Null);
        assert_eq!(back.value(11, 2), ValueRef::Int(-11));

        // What an Undo step holds is the layer before the edit, unchanged by it.
        let before = features.clone();
        let mut edited = features;
        assert_eq!(edited.set_value(3, 0, Value::Text("three".into())), Some(Value::Int(3)));
        assert_eq!(edited.set_value(n - 1, 2, Value::Null), Some(Value::Int(-(n as i64 - 1))));
        assert_eq!(edited.value(3, 0), ValueRef::Text("three"));
        assert_eq!(edited.value(n - 1, 2), ValueRef::Null);
        assert!(typed(&before));
        assert_eq!(before.rows().map(RowRef::to_feature).collect::<Vec<_>>(), (0..n).map(row).collect::<Vec<_>>());
    }

    #[test]
    fn packed_text_round_trips_through_a_saved_project_and_undo() {
        let n = crate::columns::PART * 2 + 70;
        let text = |i: usize| match i % 6 {
            0 => Value::Null,
            1 => Value::Text(String::new()),
            _ => Value::Text(format!("{i} rue de l’Église, 札幌")),
        };
        let row = |i: usize| Feature::new(i as u64 + 1, None, vec![text(i)]);
        let features = Features::from((0..n).map(row).collect::<Vec<_>>());
        let packed = |f: &Features| f.table.parts().iter().all(|p| p.cols.iter().all(|c| c.is_typed()));
        assert!(packed(&features));
        let back: Features = serde_json::from_str(&serde_json::to_string(&features).unwrap()).unwrap();
        assert_eq!(back, features);
        assert!(packed(&back), "an opened project keeps its text packed");
        assert_eq!((back.value(6, 0), back.value(7, 0)), (ValueRef::Null, ValueRef::Text("")));
        assert_eq!(back.value(8, 0), ValueRef::Text("8 rue de l’Église, 札幌"));

        // What an Undo step holds is the layer before the edit, unchanged by it.
        let before = features.clone();
        let mut edited = features;
        assert_eq!(edited.set_value(3, 0, Value::Int(3)), Some(text(3)));
        assert_eq!(edited.set_value(n - 1, 0, Value::Null), Some(text(n - 1)));
        assert_eq!(edited.set_value(n - 2, 0, Value::Text("new".into())), Some(text(n - 2)));
        assert_eq!(
            (edited.value(3, 0), edited.value(n - 1, 0), edited.value(n - 2, 0)),
            (ValueRef::Int(3), ValueRef::Null, ValueRef::Text("new"))
        );
        assert!(packed(&before));
        assert_eq!(before.rows().map(RowRef::to_feature).collect::<Vec<_>>(), (0..n).map(row).collect::<Vec<_>>());
    }

    #[test]
    fn yes_no_and_dates_round_trip_through_a_saved_project_and_undo() {
        let n = crate::columns::PART * 2 + 70;
        let day = |i: usize| crate::Date::from_days(i as i64 * 5 - 3_000).unwrap();
        let at = |i: usize| {
            let micros = 1_600_000_000_000_000 + i as i64 * 1_000_001;
            match i % 3 {
                0 => crate::DateTime::local(micros),
                1 => crate::DateTime::with_offset(micros, 0),
                _ => crate::DateTime::with_offset(micros, -570),
            }
            .unwrap()
        };
        let row = |i: usize| {
            let null = i.is_multiple_of(9);
            let or_null = |v: Value| if null { Value::Null } else { v };
            Feature::new(
                i as u64 + 1,
                None,
                vec![or_null(Value::Bool(i.is_multiple_of(2))), or_null(Value::Date(day(i))), or_null(Value::DateTime(at(i)))],
            )
        };
        let features = Features::from((0..n).map(row).collect::<Vec<_>>());
        let typed = |f: &Features| f.table.parts().iter().all(|p| p.cols.iter().all(|c| c.is_typed()));
        assert!(typed(&features));
        let back: Features = serde_json::from_str(&serde_json::to_string(&features).unwrap()).unwrap();
        assert_eq!(back, features);
        assert!(typed(&back), "an opened project keeps them typed");
        assert_eq!((back.value(9, 0), back.value(10, 0)), (ValueRef::Null, ValueRef::Bool(true)));
        assert_eq!((back.value(10, 1), back.value(11, 2)), (ValueRef::Date(day(10)), ValueRef::DateTime(at(11))));

        // What an Undo step holds is the layer before the edit, unchanged by it.
        let before = features.clone();
        let mut edited = features;
        assert_eq!(edited.set_value(1, 0, Value::Null), Some(Value::Bool(false)));
        assert_eq!(edited.set_value(2, 1, Value::Date(day(0))), Some(Value::Date(day(2))));
        assert_eq!(edited.set_value(n - 1, 2, Value::Text("later".into())), Some(Value::DateTime(at(n - 1))));
        assert_eq!(
            (edited.value(1, 0), edited.value(2, 1), edited.value(n - 1, 2)),
            (ValueRef::Null, ValueRef::Date(day(0)), ValueRef::Text("later"))
        );
        assert!(typed(&before));
        assert_eq!(before.rows().map(RowRef::to_feature).collect::<Vec<_>>(), (0..n).map(row).collect::<Vec<_>>());
    }

    #[test]
    fn a_subset_and_its_source_change_apart() {
        let point = |x: f64| Some(Geometry::Point(rustgis_geom::Coord::new(x, 0.0)));
        let n = crate::columns::PART + 10;
        let mut source =
            Features::from((0..n).map(|i| Feature::new(i as u64 + 1, point(i as f64), vec![Value::Int(i as i64)])).collect::<Vec<_>>());
        // The first part whole, so it is shared, and two rows of the second.
        let listed: Vec<usize> = (0..crate::columns::PART).chain([n - 5, n - 1]).collect();
        let mut subset = source.subset_all(&listed);
        let other = source.subset_all(&listed);
        assert_eq!(subset.geometry(listed.len() - 1).as_deref(), point((n - 1) as f64).as_ref());
        // A change to either copies the shared part first, telling the hook, and leaves the others as they were.
        let ((), fired) = crate::before_rows_copy(Box::new(|| {}), || {
            subset.set_value(2, 0, Value::Int(-2));
        });
        assert!(fired);
        assert_eq!((source.value(2, 0), other.value(2, 0)), (crate::ValueRef::Int(2), crate::ValueRef::Int(2)));
        let ((), fired) = crate::before_rows_copy(Box::new(|| {}), || {
            source.set_value(0, 0, Value::Int(-1));
            source.set_geometry(1, None, &mut crate::ZmDrops::default());
        });
        assert!(fired);
        assert_eq!((other.value(0, 0), other.geometry(1).as_deref()), (crate::ValueRef::Int(0), point(1.0).as_ref()));
    }

    #[test]
    fn a_feature_is_built_and_taken_apart_by_value() {
        let g = Some(Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0)));
        let f = Feature::new(7, g.clone(), vec![Value::Int(1)]);
        assert_eq!((f.as_row().id(), f.as_row().geometry().as_deref()), (7, g.as_ref()));
        assert_eq!(f.into_parts(), (7, g, vec![Value::Int(1)]));
    }

    #[test]
    fn ids_and_whole_rows_change_only_where_there_is_a_row() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert_eq!(copy.set_id(3, 50), None);
        let spare = Feature::new(9, None, vec![]);
        assert_eq!(copy.replace_row(3, spare.clone()), Err(spare.clone()));
        assert!(copy.shares(&ds.features));

        assert_eq!(copy.set_id(1, 50), Some(2));
        assert_eq!(copy.row(1).map(|r| r.id()), Some(50));
        assert_eq!(ds.features.row(1).map(|r| r.id()), Some(2));
        // The next new row's id comes after the one just set.
        assert_eq!(copy.highest_id(), 50);

        let old = copy.replace_row(0, spare.clone());
        assert_eq!(old.map(|f| f.into_parts().0), Ok(1));
        // Every row has a value per column: the replacement's missing ones read Null.
        assert_eq!(copy.row(0).map(RowRef::to_feature), Some(Feature::new(9, None, vec![Value::Null, Value::Null])));
        assert_eq!(copy.len(), 3);
    }

    #[test]
    fn reserved_push_keeps_tail_buffers() {
        let mut ds = layer();
        ds.features.try_reserve_rows(10).unwrap();
        let buffers = |features: &Features| {
            let p = &features.table.parts()[0];
            (p.ids.capacity(), p.geoms.capacity(), p.cols.iter().map(|c| c.capacity()).collect::<Vec<_>>())
        };
        let before = buffers(&ds.features);
        for _ in 0..10 {
            ds.push_next(None, vec![Value::Null, Value::Null]);
        }
        assert_eq!(buffers(&ds.features), before);
        assert_eq!(ds.features.len(), 13);
    }

    #[test]
    fn reserving_rows_keeps_a_shared_tail() {
        let ds = layer();
        let parts: Vec<_> = ds.features.pieces().map(|p| p.id()).collect();
        let mut copy = ds.features.clone();
        copy.try_reserve_rows(2).unwrap();
        assert_eq!(copy.pieces().map(|p| p.id()).collect::<Vec<_>>(), parts);
        assert_eq!(copy, ds.features);
        let (_, copied) = crate::before_rows_copy(Box::new(|| {}), || {
            copy.push_row(Feature::new(4, None, vec![Value::Int(7)]));
            copy.extend_rows([Feature::new(5, None, vec![])]);
        });
        assert!(!copied);
        assert_eq!(copy.pieces().take(parts.len()).map(|p| p.id()).collect::<Vec<_>>(), parts);
        assert_eq!(ds.features.len(), 3);
        assert_eq!(copy.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 2, 3, 4, 5]);
        assert_eq!(copy.value(3, 0), &Value::Int(7));
        assert_eq!(copy.value(4, 0), &Value::Null);
    }

    #[test]
    fn impossible_row_reservation_changes_none() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert!(copy.try_reserve_rows(usize::MAX / 2).is_err());
        assert!(copy.shares(&ds.features));
        assert_eq!(copy, ds.features);
    }

    #[test]
    fn rows_fit_to_a_width_pad_or_cut_and_copy_only_when_one_changes() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert_eq!(copy.fit_values(2), 0);
        assert!(copy.shares(&ds.features));
        // Rows are stored with a value per column, a short one padded with Null already.
        let mut short = Features::from(vec![Feature::new(1, None, vec![Value::Int(1)]), Feature::new(2, None, vec![])]);
        assert_eq!(short.fit_values(1), 0);
        assert_eq!(short.column(0).map(|v| v.to_value()).collect::<Vec<_>>(), [Value::Int(1), Value::Null]);
        assert_eq!(short.fit_values(2), 2);
        assert_eq!(short.column(1).map(|v| v.to_value()).collect::<Vec<_>>(), [Value::Null, Value::Null]);
        assert_eq!(copy.fit_values(1), 3);
        assert_eq!(copy.row(0).map(|r| r.values().len()), Some(1));
        assert_eq!(copy.value(0, 0), &Value::Text("a".into()));
    }

    #[test]
    fn removing_a_column_checks_once_and_stops_where_told() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert_eq!(copy.try_remove_column(5, || Err::<(), _>(())), Ok(()));
        assert!(copy.shares(&ds.features));
        // Stopped at its check, before anything changed.
        assert_eq!(copy.try_remove_column(0, || Err("stop")), Err("stop"));
        assert!(copy.shares(&ds.features));
        assert_eq!(copy.value(1, 0), &Value::Text("b".into()));
        let mut whole = ds.features.clone();
        assert_eq!(whole.try_remove_column(0, || Ok::<(), ()>(())), Ok(()));
        assert_eq!(whole.column(0).map(|v| v.to_value()).collect::<Vec<_>>(), [Value::Int(1), Value::Int(2), Value::Null]);
    }

    #[test]
    fn no_new_rows_always_fit_below_the_largest_id() {
        let mut ds = layer();
        ds.features.keep_ids_above(i64::MAX.unsigned_abs() - 1);
        assert_eq!(ds.features.free_ids(1), None);
        assert!(ds.features.free_ids(0).is_some());
        ds.features.keep_ids_above(u64::MAX);
        assert!(ds.features.free_ids(0).is_some());
    }

    #[test]
    fn reads_match_the_rows() {
        let ds = layer();
        let f = &ds.features;
        assert_eq!((f.len(), f.is_empty()), (3, false));
        for (r, row) in f.rows().enumerate() {
            assert_eq!(row.to_feature(), ds.features[r]);
            assert_eq!(row.id(), ds.features[r].id);
            assert_eq!(row.geometry(), f.geometry(r));
            assert_eq!(row.values().map(|v| v.to_value()).collect::<Vec<_>>(), ds.features[r].attrs);
        }
        assert_eq!(f.value(1, 1), &Value::Int(2));
        // Padded by `push`, so the short row reads Null; past the end is Null too.
        assert_eq!(f.value(2, 1), &Value::Null);
        assert_eq!((f.value(9, 0), f.value(0, 9)), (crate::ValueRef::Null, crate::ValueRef::Null));
        assert!(f.row(3).is_none() && f.geometry(1).is_none());
        assert_eq!(f.column(0).map(|v| v.to_string()).collect::<Vec<_>>(), ["a", "b", "c"]);
        assert_eq!(f.rows().rev().map(|r| r.id()).collect::<Vec<_>>(), [3, 2, 1]);
        assert_eq!(f.to_rows(), ds.features.to_vec());
    }

    #[test]
    fn shape_readers_match_the_geometry_in_both_kinds_of_row() {
        let c = rustgis_geom::Coord::new;
        let shapes = [
            None,
            Some(Geometry::Point(c(1.0, 2.0))),
            Some(Geometry::MultiPoint(vec![c(0.0, 0.0), c(-3.0, 5.0)])),
            Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(2.0, 1.0)], vec![c(4.0, -1.0), c(5.0, 0.0), c(6.0, 6.0)]])),
            Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(1.0, 1.0), c(0.0, 0.0)]]])),
            Some(Geometry::Line(Vec::new())),
        ];
        let mut ds = Dataset::new("t", GeometryType::Polyline, Vec::new());
        for g in &shapes {
            ds.push(g.clone(), Vec::new());
        }
        // The polygon has heights, a row beside it hasn't: each reads as its own.
        let tall = crate::Zm::new(Some(vec![1.0, 2.0, 3.0, 1.0]), None).unwrap();
        let polygon = crate::Shape::with_zm(shapes[4].clone().unwrap(), tall).unwrap();
        ds.features.set_shape(4, Some(polygon), &mut crate::ZmDrops::default()).unwrap();
        let rows = ds.features.to_rows();
        for (r, g) in shapes.iter().enumerate() {
            let in_part = ds.features.row(r).unwrap();
            let own = rows[r].as_row();
            for row in [in_part, own] {
                assert_eq!(row.has_geometry(), g.is_some(), "row {r}");
                assert_eq!(ds.features.has_geometry(r), g.is_some(), "row {r}");
                assert_eq!(row.kind(), g.as_ref().map(Geometry::kind), "row {r}");
                assert_eq!(row.is_multi_point(), matches!(g, Some(Geometry::MultiPoint(_))), "row {r}");
                assert_eq!(row.extent(), g.as_ref().map_or(rustgis_geom::Extent::EMPTY, Geometry::extent), "row {r}");
                assert_eq!(row.coord_count(), g.as_ref().map_or(0, Geometry::coord_count), "row {r}");
                let (mut walked, mut want) = (Vec::new(), Vec::new());
                row.for_each_coord(|p| walked.push(p));
                if let Some(g) = g {
                    g.for_each_coord(|p| want.push(p));
                }
                assert_eq!(walked, want, "row {r}");
                assert_eq!((row.has_zm(), row.zm().is_some()), (r == 4, r == 4), "row {r}");
            }
        }
        assert!(!ds.features.has_geometry(shapes.len()), "past the end");
    }

    /// Writing many rows' shapes together gives what writing them one at a time does: the rows,
    /// the heights and measures counted as dropped, and no more memory. Over a layer of four
    /// parts: a part with most of its rows given other sizes, a part with two rows written (given
    /// last first), rows of another part given before and after the first's, a row given twice,
    /// rows past the end, rows taken away, rows kept whole made flat and the reverse, rows written
    /// as they are laid out, and heights or measures on some rows only. Shared with an Undo step,
    /// the step keeps its rows; owned, a part is built again once, and one not written keeps its
    /// storage. With the room to build a part again refused, the rows are still written.
    #[test]
    fn shapes_written_together_are_those_written_one_at_a_time() {
        use crate::Shape;
        let part = crate::columns::PART;
        let n = part * 3 + 100;
        let line = |i: usize, k: usize| Geometry::Line(vec![(0..k).map(|v| crate::Coord::new((i * 3 + v) as f64, v as f64)).collect()]);
        let tall = |i: usize, k: usize, z: bool, m: bool| {
            let values = |on: bool| on.then(|| (0..k).map(|v| (i + v) as f64).collect());
            Shape::with_zm(line(i, k), crate::Zm::new(values(z), values(m)).unwrap()).ok()
        };
        let row = |i: usize| {
            let shape = match i % 7 {
                0 => tall(i, 3, true, true),
                1 => tall(i, 2, true, false),
                2 if i % 1000 == 2 => Some(Shape::flat(line(i, 1 << 16))),
                3 => None,
                _ => Some(Shape::flat(line(i, 2 + i % 4))),
            };
            Feature::with_shape(i as u64 + 1, shape, vec![Value::Int(i as i64)])
        };
        let layer = Features::from((0..n).map(row).collect::<Vec<_>>());
        // What row `i` becomes: by turns another size, heights alone, none, kept whole, and its
        // own layout moved along (written in place where it can be).
        let shape = |i: usize| match i % 5 {
            0 => Some(Shape::flat(line(i + 1, 5))),
            1 => tall(i + 1, 3, true, false),
            2 => None,
            3 => Some(Shape::flat(line(i + 1, 1 << 16))),
            _ => layer.row(i).and_then(|r| r.shape()).and_then(|s| {
                let along = |g: Geometry| match g {
                    Geometry::Line(parts) => Ok::<_, ()>(Geometry::Line(
                        parts.into_iter().map(|p| p.into_iter().map(|c| crate::Coord::new(c.x + 1.0, c.y)).collect()).collect(),
                    )),
                    g => Ok(g),
                };
                s.moved_by(along, &mut crate::ZmDrops::default()).ok()
            }),
        };
        let mut writes: Vec<(usize, Option<Shape>)> = Vec::new();
        writes.extend((2 * part..2 * part + 40).step_by(3).map(|i| (i, shape(i))));
        writes.extend((0..part).filter(|i| i % 3 != 1).map(|i| (i, shape(i))));
        writes.extend([(part + 900, shape(part + 900)), (part + 7, shape(part + 7))]);
        writes.extend((2 * part + 1..2 * part + 60).step_by(4).map(|i| (i, shape(i))));
        writes.extend([(5, tall(5, 4, false, true)), (5, Some(Shape::flat(line(5, 2)))), (n + 3, shape(1)), (n, None)]);
        let one_at_a_time = |mut f: Features| {
            let mut drops = crate::ZmDrops::default();
            for (r, s) in writes.clone() {
                f.set_shape(r, s, &mut drops);
            }
            (f, drops.rows())
        };
        let together = |mut f: Features| {
            let mut drops = crate::ZmDrops::default();
            f.set_shapes(writes.clone(), &mut drops);
            (f, drops.rows())
        };
        let before = layer.to_rows();
        // Shared with the layer, as an Undo step shares it.
        let (want, want_drops) = one_at_a_time(layer.clone());
        let (got, got_drops) = together(layer.clone());
        assert!(want_drops > 0);
        assert_eq!(got_drops, want_drops);
        assert_eq!(got.to_rows(), want.to_rows());
        assert_eq!(layer.to_rows(), before, "the step keeps its rows");
        // Owned.
        let owned = || Features::from(before.clone());
        let (want, _) = one_at_a_time(owned());
        let mut f = owned();
        let untouched = std::sync::Arc::as_ptr(&f.table.parts()[3].geoms);
        crate::shapes::REBUILDS.with(|r| r.set(0));
        let mut drops = crate::ZmDrops::default();
        f.set_shapes(writes.clone(), &mut drops);
        // The first part once, the third twice (its rows come in two runs); the second spliced.
        assert_eq!(crate::shapes::REBUILDS.with(std::cell::Cell::get), 3);
        assert_eq!(drops.rows(), want_drops);
        assert_eq!(f.to_rows(), want.to_rows());
        assert_eq!(std::sync::Arc::as_ptr(&f.table.parts()[3].geoms), untouched);
        assert!(f.held_bytes() <= want.held_bytes(), "{} over {}", f.held_bytes(), want.held_bytes());
        // Refused the room to build a part again: written one at a time all the same.
        let mut f = owned();
        crate::shapes::TRIES_LEFT.with(|t| t.set(0));
        f.set_shapes(writes.clone(), &mut crate::ZmDrops::default());
        crate::shapes::TRIES_LEFT.with(|t| t.set(usize::MAX));
        assert_eq!(f.to_rows(), want.to_rows());
    }

    #[test]
    fn rows_without_heights_beside_rows_with_them_read_back_without() {
        let c = rustgis_geom::Coord::new;
        let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 1.0)]]);
        let mut ds = Dataset::new("t", GeometryType::Polyline, Vec::new());
        for _ in 0..5 {
            ds.push(Some(line.clone()), Vec::new());
        }
        ds.push(None, Vec::new());
        let z = crate::Zm::new(Some(vec![1.0, 2.0]), None).unwrap();
        let m = crate::Zm::new(None, Some(vec![3.0, 4.0])).unwrap();
        let mut drops = crate::ZmDrops::default();
        ds.features.set_shape(1, Some(crate::Shape::with_zm(line.clone(), z.clone()).unwrap()), &mut drops).unwrap();
        ds.features.set_shape(3, Some(crate::Shape::with_zm(line.clone(), m.clone()).unwrap()), &mut drops).unwrap();
        let want = [None, Some(&z), None, Some(&m), None, None];
        let check = |f: &Features, what: &str| {
            for (r, want) in want.iter().enumerate() {
                let row = f.row(r).unwrap();
                assert_eq!(row.zm().as_deref(), *want, "{what}: row {r}");
                assert_eq!(row.has_zm(), want.is_some(), "{what}: row {r}");
                assert_eq!(row.shape().and_then(|s| s.zm().cloned()).as_ref(), *want, "{what}: row {r}");
                assert_eq!(row.to_feature().zm(), *want, "{what}: row {r}");
                // Saved from where the chunk keeps it, as the row on its own would be.
                assert_eq!(serde_json::to_string(&row).unwrap(), serde_json::to_string(&row.to_feature()).unwrap(), "{what}: row {r}");
            }
        };
        check(&ds.features, "stored");
        check(&ds.features.subset_all(&[0, 1, 2, 3, 4, 5]), "a copy");
        // A row given heights and one losing them leave their neighbours as they were.
        ds.features.set_shape(1, Some(crate::Shape::flat(line.clone())), &mut drops).unwrap();
        ds.features.set_shape(2, Some(crate::Shape::with_zm(line, z.clone()).unwrap()), &mut drops).unwrap();
        let after = [None, None, Some(&z), Some(&m), None, None];
        for (r, want) in after.iter().enumerate() {
            assert_eq!(ds.features.row(r).unwrap().zm().as_deref(), *want, "edited: row {r}");
        }
    }

    #[test]
    fn the_rows_apart_from_a_copy_are_those_beside_a_change() {
        let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..10_000 {
            ds.push(Some(Geometry::Point(rustgis_geom::Coord::new(f64::from(i), 0.0))), vec![Value::Int(1)]);
        }
        let ids = |a: &Features, b: &Features| a.rows_apart_from(b).map(|r| r.id()).collect::<Vec<_>>();
        let mut copy = ds.features.clone();
        copy.set_value(5000, 0, Value::Int(2));
        assert!(ids(&copy, &ds.features).is_empty() && ids(&ds.features, &copy).is_empty());
        copy.set_geometry(5000, None, &mut crate::ZmDrops::default());
        let part: Vec<u64> = (4097..=8192).collect();
        assert_eq!((ids(&copy, &ds.features), ids(&ds.features, &copy)), (part.clone(), part));
        // Every row one has and the other hasn't.
        copy.remove_row(0);
        copy.push_row(Feature::new(20_000, None, vec![Value::Null]));
        assert!(ids(&ds.features, &copy).contains(&1) && ids(&copy, &ds.features).contains(&20_000));
    }

    #[test]
    fn a_change_copies_the_rows_only_when_it_changes_something() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert_eq!(copy.set_value(0, 5, Value::Null), None);
        assert_eq!(copy.set_value(7, 0, Value::Null), None);
        assert_eq!(copy.set_geometry(7, None, &mut crate::ZmDrops::default()), None);
        assert_eq!(copy.replace_column(0, vec![Value::Null]), Err(vec![Value::Null]));
        copy.remove_column(5);
        copy.truncate_rows(3);
        assert_eq!(copy.remove_row(3), None);
        copy.retain_rows(|_| true);
        assert!(copy.shares(&ds.features));

        assert_eq!(copy.set_value(0, 1, Value::Int(10)), Some(Value::Int(1)));
        assert!(!copy.shares(&ds.features));
        assert_eq!((ds.features.value(0, 1), copy.value(0, 1)), (crate::ValueRef::Int(1), crate::ValueRef::Int(10)));
        assert_eq!(
            copy.set_geometry(1, ds.features.geometry(0).map(std::borrow::Cow::into_owned), &mut crate::ZmDrops::default()),
            Some(None)
        );
        assert_eq!(copy.geometry(1), ds.features.geometry(0));
    }

    #[test]
    fn a_change_that_copies_shared_rows_calls_the_copy_hook_first() {
        let ds = layer();
        let mut copy = ds.features.clone();
        let fired = |copy: &mut Features, change: &dyn Fn(&mut Features)| crate::before_rows_copy(Box::new(|| {}), || change(copy)).1;
        assert!(!fired(&mut copy, &|f| {
            f.set_value(9, 0, Value::Null);
        }));
        // A new column copies nothing shared.
        assert!(!fired(&mut copy, &|f| f.add_column(Value::Null)));
        assert!(fired(&mut copy, &|f| {
            f.set_value(0, 0, Value::Null);
        }));
        // That part of that column is its own now: nothing more to copy there.
        assert!(!fired(&mut copy, &|f| {
            f.set_value(1, 0, Value::Null);
        }));
        let mut other = ds.features.clone();
        assert!(fired(&mut other, &|f| f.truncate_rows(1)));
        // With room for the copies, the hook isn't called.
        let mut roomy = ds.features.clone();
        assert!(!crate::before_rows_copy_past(1 << 20, Box::new(|| {}), || roomy.set_value(0, 0, Value::Null)).1);
        assert!(crate::before_rows_copy_past(1, Box::new(|| {}), || ds.features.clone().set_value(0, 0, Value::Null)).1);
    }

    #[test]
    fn columns_change_in_every_row() {
        let mut ds = layer();
        assert_eq!(ds.ensure_field("flag", FieldType::Boolean), 2);
        assert_eq!(ds.features.column(2).map(|v| v.to_value()).collect::<Vec<_>>(), [Value::Null, Value::Null, Value::Null]);
        let old = ds.features.replace_column(1, vec![Value::Int(7), Value::Int(8), Value::Int(9)]);
        assert_eq!(old, Ok(vec![Value::Int(1), Value::Int(2), Value::Null]));
        ds.features.remove_column(0);
        assert_eq!(
            ds.features.row(2).map(|r| r.values().map(|v| v.to_value()).collect::<Vec<_>>()),
            Some(vec![Value::Int(9), Value::Null])
        );
    }

    /// Adding or removing a column copies nothing shared, so it never frees older Undo steps; a
    /// cancel at its check leaves the rows as they were.
    #[test]
    fn columns_added_or_removed_keep_older_undo_steps() {
        let ds = layer();
        let mut copy = ds.features.clone();
        let (done, fired) = crate::before_rows_copy(Box::new(|| {}), || copy.try_add_columns(1, Value::Int(0), || Err("cancelled")));
        assert_eq!((done, fired), (Err("cancelled"), false));
        assert!(copy.shares(&ds.features));
        let (done, fired) = crate::before_rows_copy(Box::new(|| {}), || copy.try_remove_column(0, || Err("cancelled")));
        assert_eq!((done, fired), (Err("cancelled"), false));
        assert!(copy.shares(&ds.features));
        let (done, fired) = crate::before_rows_copy(Box::new(|| {}), || copy.try_add_columns(1, Value::Int(0), || Ok::<(), ()>(())));
        assert_eq!((done, fired), (Ok(()), false));
        let (done, fired) = crate::before_rows_copy(Box::new(|| {}), || copy.try_remove_column(0, || Ok::<(), ()>(())));
        assert_eq!((done, fired), (Ok(()), false));
    }

    #[test]
    fn a_column_cancelled_or_added_leaves_shared_rows_as_they_were() {
        let ds = layer();
        let mut copy = ds.features.clone();
        assert_eq!(copy.try_add_columns(1, Value::Int(0), || Err("cancelled")), Err("cancelled"));
        assert!(copy.shares(&ds.features));
        // Rows of its own take the column in place.
        let mut own: Features = ds.features.to_rows().into();
        own.add_column(Value::Int(0));
        assert!(own.rows().all(|r| r.value(2) == Value::Int(0)));
        // Shared rows take the new column beside their columns, which stay shared.
        copy.add_column(Value::Int(0));
        assert!(!copy.shares(&ds.features));
        assert!(ds.features.pieces().all(|p| copy.pieces().any(|q| q.id() == p.id())));
        assert_eq!(copy.to_rows(), own.to_rows());
        assert!(ds.features.rows().all(|r| r.values().len() == 2));
    }

    #[test]
    fn a_column_added_to_rows_of_its_own_under_a_cache_key_copies_nothing() {
        let mut ds = layer();
        let pieces: Vec<usize> = ds.features.pieces().map(|p| p.id()).collect();
        let key = ds.features.allocation_key();
        ds.features.add_column(Value::Null);
        // The same columns, kept rather than copied, and the key no longer matches them.
        assert!(pieces.iter().all(|p| ds.features.pieces().any(|q| q.id() == *p)));
        assert!(!std::sync::Weak::ptr_eq(&key, &ds.features.allocation_key()));
        assert!(ds.features.rows().all(|r| r.values().len() == 3));
    }

    #[test]
    fn fields_added_together_change_each_row_once() {
        let mut ds = layer();
        let shared = ds.features.clone();
        // A name already there keeps its index; one given twice is added once.
        assert_eq!(
            ds.ensure_fields([("a", FieldType::Double), ("n", FieldType::Text), ("b", FieldType::Double), ("a", FieldType::Text)]),
            [2, 1, 3, 2]
        );
        assert_eq!(ds.fields.len(), 4);
        assert!(ds.features.rows().all(|r| r.values().len() == 4 && r.value(2).is_null() && r.value(3).is_null()));
        assert!(ds.features.iter().all(|f| f.attrs.len() == f.attrs.capacity()));
        assert!(shared.rows().all(|r| r.values().len() == 2));
        // Nothing missing: nothing changes, and the rows stay shared.
        let shared = ds.features.clone();
        assert_eq!(ds.ensure_fields([("b", FieldType::Double)]), [3]);
        assert!(ds.features.shares(&shared));
    }

    #[test]
    fn removing_rows_keeps_them_dense_and_ids_fresh() {
        let mut ds = layer();
        assert_eq!(ds.features.remove_row(1).map(|f| f.id), Some(2));
        assert_eq!(ds.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 3]);
        // As through the vector: the largest id is searched for again, so it can be reused.
        ds.features.retain_rows(|r| r.id() != 3);
        ds.push(None, vec![]);
        assert_eq!(ds.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 2]);
        ds.features.truncate_rows(1);
        ds.features.push_row(Feature::new(40, None, vec![Value::Null, Value::Null]));
        ds.push(None, vec![]);
        assert_eq!(ds.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 40, 41]);
    }

    #[test]
    fn copy_ids_from_updates_in_place_when_unshared_and_truncates_to_source() {
        let mut src = layer();
        src.features.truncate_rows(2);
        src.features.push_row(Feature::new(99, None, vec![Value::Text("z".into()), Value::Int(9)]));
        // `dst` is exclusively owned, so copying ids updates in place without firing the copy hook.
        let mut dst = layer();
        let (_, fired) = crate::before_rows_copy(Box::new(|| {}), || dst.features.copy_ids_from(&src.features));
        assert!(!fired);
        assert_eq!(dst.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 2, 99]);
        // `max_id` was cleared, so a new push takes an id above 99.
        dst.push(None, vec![Value::Text("d".into()), Value::Int(4)]);
        assert_eq!(dst.features.rows().map(|r| r.id()).collect::<Vec<_>>(), [1, 2, 99, 100]);
        // Shared `dst` copies on write and truncates when `src` has fewer rows.
        let shared = dst.features.clone();
        let (_, fired) = crate::before_rows_copy(Box::new(|| {}), || dst.features.copy_ids_from(&src.features));
        assert!(fired);
        assert_eq!(dst.features.len(), 3);
        assert_eq!(shared.len(), 4);
    }

    #[test]
    fn packing_a_written_column_types_it_again_and_copies_no_shared_chunk() {
        let n = crate::columns::PART * 2;
        let text = |c: char, i: usize| Value::Text(format!("{c}{i:06}"));
        let mut f = Features::from((0..n).map(|i| Feature::new(i as u64 + 1, None, vec![text('a', i)])).collect::<Vec<_>>());
        f.try_add_columns(1, Value::Null, || Ok::<(), ()>(())).unwrap();
        let snapshot = f.clone();
        // Other text over the first part's packed text, and numbers into the new field's first part.
        for r in 0..crate::columns::PART {
            f.set_value(r, 0, text('b', r));
            f.set_value(r, 1, Value::Float(r as f64 / 2.0));
        }
        let col = |f: &Features, part: usize, field: usize| f.table.parts()[part].cols[field].clone();
        assert!(!col(&f, 0, 0).is_encoded() && !col(&f, 0, 1).is_encoded());
        let held = f.held_bytes();
        f.pack_column(0);
        f.pack_column(1);
        assert!(col(&f, 0, 0).is_typed() && col(&f, 0, 1).is_typed());
        assert!(f.held_bytes() < held);
        // The second part, which the snapshot shares, is left as it is: shared, not copied.
        for field in 0..2 {
            assert!(std::sync::Arc::ptr_eq(&col(&f, 1, field), &col(&snapshot, 1, field)));
        }
        assert!(col(&f, 1, 0).is_typed() && !col(&f, 1, 1).is_encoded());
        for r in [0, crate::columns::PART - 1, crate::columns::PART, n - 1] {
            let (want, number) =
                if r < crate::columns::PART { (text('b', r), Value::Float(r as f64 / 2.0)) } else { (text('a', r), Value::Null) };
            assert_eq!(f.value(r, 0).to_value(), want);
            assert_eq!(f.value(r, 1).to_value(), number);
            assert_eq!(snapshot.value(r, 0).to_value(), text('a', r));
        }
    }
}
