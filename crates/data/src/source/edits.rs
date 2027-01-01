//! Changes and outcomes shared by editable source tables.

use crate::Feature;

/// Edits to save to a table, by its key.
#[derive(Debug, Default)]
pub struct Edits {
    /// Rows changed: each as it is now, with the version it was read at.
    pub updates: Vec<(Feature, i64)>,
    /// Rows deleted: their keys and the versions they were read at.
    pub deletes: Vec<(u64, i64)>,
    /// New rows. The source assigns their keys according to its insertion policy.
    pub inserts: Vec<Feature>,
}

impl Edits {
    pub fn is_empty(&self) -> bool {
        self.updates.is_empty() && self.deletes.is_empty() && self.inserts.is_empty()
    }
}

/// What the rows of a layer being saved are held in: their system, and what their heights are in
/// ([`crate::Dataset::crs_block`]), `None` when the layer doesn't say.
#[derive(Clone, Copy, Debug)]
pub struct HeldIn<'a> {
    pub crs: crate::raster::Crs,
    pub heights: Option<&'a crate::crs_block::CrsBlock>,
}

impl HeldIn<'_> {
    pub fn of(ds: &crate::Dataset) -> HeldIn<'_> {
        HeldIn { crs: ds.coord_crs(), heights: ds.crs_block.as_ref() }
    }
}

/// Rows whose heights are in no system said.
impl From<crate::raster::Crs> for HeldIn<'_> {
    fn from(crs: crate::raster::Crs) -> Self {
        HeldIn { crs, heights: None }
    }
}

/// Why edits weren't saved: a row in the database isn't as it was read.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Conflict {
    /// A row changed in the database since it was read.
    Changed(u64),
    /// A row deleted from the database since it was read.
    Deleted(u64),
    /// A new row's key is already taken.
    Exists(u64),
}

impl std::fmt::Display for Conflict {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Conflict::Changed(k) => write!(f, "row {} was changed in the database since it was read", k.cast_signed()),
            Conflict::Deleted(k) => write!(f, "row {} was deleted from the database since it was read", k.cast_signed()),
            Conflict::Exists(k) => write!(f, "a row with key {} is already in the database", k.cast_signed()),
        }
    }
}

/// Why a save refuses to write `what`'s edited shape: the stored one has parts RustGIS didn't read
/// ([`crate::wkb::drops_members`]), which the edited one would replace.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn parts_refused(what: &str) -> String {
    format!(
        "{what} has an edited shape, but its stored one has parts RustGIS didn't keep (of another type, or unreadable), \
         so saving it would lose them. Nothing was saved. Undo the shape edits to save the other changes, \
         or export the layer to a new table or file"
    )
}

/// Why a save refuses to write the edited shapes of `rows`: the stored ones have curves, which the
/// edited ones, read as segments ([`crate::wkb::straight`]), would replace.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn curves_refused(rows: &[u64]) -> String {
    let n = rows.len();
    let mut named = rows.iter().take(20).map(|k| k.cast_signed().to_string()).collect::<Vec<_>>().join(", ");
    if n > 20 {
        named.push_str(&format!(" and {} more", n - 20));
    }
    let (shapes, them, of) = if n == 1 { ("shape is", "it", "row") } else { ("shapes are", "them", "rows") };
    format!(
        "{n} edited {shapes} stored with curves, which RustGIS reads as straight segments, so saving {them} \
         would lose the curves. Nothing was saved. Undo the shape edits of {of} {named} to save the other changes, \
         or export the layer to a new table or file"
    )
}

/// A row a save wrote.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SavedRow {
    /// The first with this feature id, one that was loaded.
    Updated(u64),
    /// By its place among [`Edits::inserts`]: a copy of a loaded row still has that row's id.
    Inserted(usize),
}

/// What saving edits did.
#[derive(Debug, Default)]
pub struct Saved {
    /// Each new row's feature id and the key it was saved with.
    pub inserted: Vec<(u64, u64)>,
    pub updated: usize,
    /// Rows edited only in what the table doesn't hold, left as they are.
    pub unchanged: usize,
    pub deleted: usize,
    /// The version of each row inserted or updated, as saved.
    pub versions: Vec<(u64, i64)>,
    /// The keys of the rows read back from a GeoPackage, and whether each one's stored geometry holds
    /// more than the feature does: parts that weren't read, or a curve.
    pub not_whole: Vec<(u64, bool)>,
    /// Differences read back after the writes, by the written row.
    pub read_back: std::collections::HashMap<SavedRow, StoredChange>,
    pub read_notes: crate::loss::Notes,
    /// Rows the database changed or deleted as the save committed that couldn't be read again. The
    /// next save of one is a conflict.
    pub changed_unread: usize,
    /// The rows written, when they couldn't be checked for such changes after the commit. The next
    /// save of one is a conflict.
    pub unchecked: usize,
    /// The layer's fields the table has no column for, which weren't saved.
    pub skipped_fields: Vec<String>,
    /// For each of the layer's fields, the date-times at an offset other than UTC's written to a
    /// column that holds instants in UTC: the moment is kept, the offset isn't.
    pub utc_dates: Vec<usize>,
    /// For each of the layer's fields, the date-times with an offset written to a column without
    /// a time zone: the clock time is kept, the offset isn't.
    pub zoneless_dates: Vec<usize>,
    /// For each of the layer's fields, the date-times without a zone written to a column that
    /// holds instants: taken as UTC.
    pub assumed_utc: Vec<usize>,
    /// For each of the layer's fields, the date-times without a zone written to such a column in
    /// the field's own ([`crate::Field::zone`]), and those of them that aren't one moment there.
    pub in_zone: Vec<usize>,
    pub unclear: Vec<crate::zone::Unclear>,
    /// For each of the layer's fields, the date-times without a zone of a field that has one set,
    /// written to a column without a time zone: the clock time is kept, the field's zone isn't.
    pub zone_left_out: Vec<usize>,
    /// The date-times without a zone that became moments, as the column now holds them: the row,
    /// the field and the moment, in UTC. The layer holds them from then on, as a reload would, so
    /// that a zone set later doesn't move what is saved.
    pub moments: Vec<(SavedRow, usize, crate::date::DateTime)>,
    /// Features saved without some of their heights or measures, which the table has no place for.
    pub zm_left_out: usize,
    /// Features without heights or measures whose stored shape has some, which it keeps.
    pub zm_kept: usize,
    /// Whether the table has a place for heights, and for measures. Both when it takes either, but
    /// not the two in one row.
    pub zm_held: (bool, bool),
}

/// What the database stored differently for one feature, in the layer's coordinates and field order.
#[derive(Debug)]
pub struct StoredChange {
    /// `Some(shape)` when the database stored a different geometry (including `Some(None)` when cleared to NULL).
    pub shape: Option<Option<crate::Shape>>,
    pub values: Vec<(usize, crate::Value)>,
}

/// Whether two attribute values are equal, treating two NaNs as equal so an unchanged NaN is not
/// mistaken for a database edit.
pub fn same_value(a: crate::ValueRef<'_>, b: crate::ValueRef<'_>) -> bool {
    match (a, b) {
        (crate::ValueRef::Float(x), crate::ValueRef::Float(y)) if x.is_nan() && y.is_nan() => true,
        _ => a == b,
    }
}

/// Whether `kept` lacks the heights `given`, and the measures, a missing one (NaN) not counted.
/// `None` when it lacks neither.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn left_out(given: Option<&crate::Zm>, kept: Option<&crate::Zm>) -> Option<(bool, bool)> {
    use crate::Zm;
    let lost = |given: Option<&[f64]>, kept: Option<&[f64]>| kept.is_none() && given.is_some_and(|v| v.iter().any(|v| !v.is_nan()));
    let kinds = (lost(given.and_then(Zm::z), kept.and_then(Zm::z)), lost(given.and_then(Zm::m), kept.and_then(Zm::m)));
    (kinds != (false, false)).then_some(kinds)
}
