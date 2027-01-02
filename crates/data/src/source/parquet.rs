//! GeoParquet: columnar files with WKB geometry, read with the pure-Rust `parquet` crate's column
//! readers (no Arrow, which would make the browser build far larger).
//!
//! Extent queries prune whole row groups by the geometry column's own bounding-box statistics
//! (Parquet's GEOMETRY and GEOGRAPHY types, which GeoParquet 2.0 writes in place of a covering), else
//! by those of the bbox covering column (GeoParquet 1.1, `covering.bbox`). A covering also filters
//! rows by their bounding boxes before any geometry is decoded. Only the columns needed are read.
//! Files with neither still work: their geometry is decoded and tested row by row, as is every row
//! group that its own statistics keep.
//!
//! A file by its web address is read by range: its footer (from the end), then for a read the
//! covering's column chunks of the row groups that meet the extent, then the geometry and field
//! chunks of the rows the read takes, each set fetched in one round. Files with neither a covering
//! nor a box in every row group's statistics are downloaded whole instead.

mod declared;
mod nested;
// Only Publish to Source writes a file again, and the browser can't publish.
#[cfg(not(target_arch = "wasm32"))]
mod rewrite;
mod table;
#[cfg(test)]
mod zm_tests;

pub use table::{OVER_BUDGET, ParquetTable, TABLE_FORMAT};

use super::remote::{self, Remote};
use super::{Batch, FeatureSource, GeometryLost, Lost, READ_AT_ONCE, Reproject, Request, Sampler, SourceInfo, clamp_limit};
use crate::file_crs::FileCrs;
use crate::raster::Crs;
use crate::{DataError, Feature, Field, FieldType, GeometryType, Result, Shape, Value, ValueRef, Zm, wkb};
use bytes::Bytes;
use parquet::basic::{ConvertedType, Encoding, LogicalType, Type as Physical};
use parquet::column::reader::{ColumnReader, ColumnReaderImpl};
use parquet::data_type::{ByteArray, DataType as PqType};
use parquet::file::metadata::ParquetMetaData;
use parquet::file::reader::{FileReader, RowGroupReader, SerializedFileReader};
use parquet::file::statistics::Statistics;
use parquet::schema::types::ColumnDescPtr;
use rustgis_geom::Extent;
use std::borrow::Cow;
use std::collections::HashSet;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::Ordering;

/// Values read per call.
const BATCH: usize = 8192;

/// Most rows read from one row group (fewer in the browser, whose memory is smaller).
const MAX_GROUP_ROWS: usize = if cfg!(target_arch = "wasm32") { 1 << 21 } else { 1 << 24 };

/// Conservative decoded-column budget for one group scanned without native view bounds.
const MAX_SCAN_BYTES: u64 = if cfg!(target_arch = "wasm32") { 64 << 20 } else { 256 << 20 };

/// The largest geometry, encoded, decoded to look at a file's coordinates as it opens.
const PEEK_BYTES: usize = 1 << 20;

/// The most paths [`ParquetSource::with_columns`] takes; it says the ones past them left out.
pub const MAX_COLUMNS: usize = 64;

/// The least [`max_decoded_bytes`] allows, and its limit in the browser.
const DECODED_FLOOR: usize = if cfg!(target_arch = "wasm32") { 128 << 20 } else { 512 << 20 };
/// The most [`max_decoded_bytes`] allows, however much the computer has.
const DECODED_CEILING: usize = 3 << 30;

/// Most bytes of text and geometry one row group's read may decode into owned values, whatever the
/// view: on the desktop a quarter of the computer's memory, from [`DECODED_FLOOR`] up to
/// [`DECODED_CEILING`]; less once RustGIS holds more than half of it ([`crate::memory::planned`], #2431).
/// A file's sizes don't bound it: one long dictionary entry used by every row is copied for each.
fn max_decoded_bytes() -> u64 {
    u64::try_from(crate::memory::planned(DECODED_FLOOR, DECODED_CEILING, 1)).unwrap_or(u64::MAX)
}

/// What one row group's read may still decode into owned values ([`max_decoded_bytes`]), shared
/// by the columns decoded together.
struct Budget<'a> {
    left: std::cell::Cell<u64>,
    limit: u64,
    group: usize,
    check: Option<&'a dyn Fn(usize) -> Result<()>>,
    /// The refusal when the read budget, not the decoder's own, set `limit`: a larger budget lets
    /// the read through, so it says so rather than to rewrite the file.
    over_read_budget: Option<&'a dyn Fn() -> DataError>,
}

impl Budget<'_> {
    fn new(limit: u64, group: usize) -> Self {
        Budget { left: std::cell::Cell::new(limit), limit, group, check: None, over_read_budget: None }
    }

    /// Takes `bytes` of the budget for a value of `column`, or refuses the group.
    fn charge(&self, bytes: usize, column: &str) -> Result<()> {
        let bytes = u64::try_from(bytes).unwrap_or(u64::MAX);
        let left = self.left.get().checked_sub(bytes).ok_or_else(|| self.refusal(column, bytes))?;
        if let Some(check) = self.check {
            check(usize::try_from(self.limit.saturating_sub(left)).unwrap_or(usize::MAX))?;
        }
        self.left.set(left);
        Ok(())
    }

    /// `e`, or the read budget's refusal when the read budget set `limit` and `e` is a refusal by
    /// it from the column's reader ([`CheckedPages`], [`Pace`]), which has its own message.
    fn page_refusal(&self, e: DataError) -> DataError {
        match (self.over_read_budget, &e) {
            (Some(refusal), DataError::Format(text)) if text.contains("decoded-column budget") => refusal(),
            _ => e,
        }
    }

    /// The refusal of a charge of `bytes`. One over the whole limit is not met by smaller row groups
    /// (it is one value), so it says to simplify or split the value instead.
    fn refusal(&self, column: &str, bytes: u64) -> DataError {
        if let Some(refusal) = self.over_read_budget {
            return refusal();
        }
        if bytes > self.limit {
            return DataError::Format(format!(
                "Parquet: decoding one value in column '{column}' of row group {} needs {bytes} bytes, exceeding the {} byte decoded-column budget; simplify or split the value before writing the file",
                self.group, self.limit
            ));
        }
        DataError::Format(format!(
            "Parquet: row group {} exceeds the {} byte decoded-column budget in column '{column}'; smaller row groups help only if each row's values fit the budget together, otherwise reduce or split the values of that row before writing the file",
            self.group, self.limit
        ))
    }
}

/// What a GeoParquet source's reads are attributed to ([`ParquetSource::attribute`]).
#[derive(Clone, Debug)]
enum Attributed {
    /// The file read, observed as it is at each read.
    File(std::path::PathBuf),
    /// A conversion's original, as it was when the conversion was opened. Conversions run only
    /// on the desktop.
    #[cfg_attr(target_arch = "wasm32", allow(dead_code))]
    Original(Arc<Vec<crate::provenance::Fingerprint>>),
}

/// A GeoParquet file.
pub struct ParquetSource {
    /// The local input attributed to reads: the file itself, observed again at each read, or a
    /// conversion's source (never its cache) as it was when the conversion was opened, since a
    /// source changed since isn't what the conversion holds.
    path: Option<Attributed>,
    info: SourceInfo,
    reader: Arc<dyn FileReader>,
    /// Leaf column index of the geometry.
    geom_col: usize,
    /// The non-main geometry column chosen by name, kept so saved projects reopen at it.
    chosen_column: Option<String>,
    /// The geometry column chosen by name, the main one too, read again at it when the source is
    /// given a system ([`FeatureSource::assign_crs`]).
    picked: Option<String>,
    /// Leaf column index of each field, in `info.fields` order: for a field read as JSON text
    /// ([`nested`]), its first leaf column.
    field_cols: Vec<usize>,
    /// The fields read as JSON text, by their index in `info.fields`, with what reads them.
    nested: Vec<(usize, nested::Nested)>,
    /// The nested columns asked for ([`ParquetSource::add_columns`]), read again when it is opened
    /// again in another system ([`FeatureSource::assign_crs`]), each request as it was made, so the
    /// most taken from one ([`MAX_COLUMNS`]) applies to it alone, as it did.
    asked: Vec<Vec<String>>,
    /// The system its coordinates are read in whatever the file declares (`crs` of Add Data).
    given: Option<Crs>,
    /// The top-level columns the left-out notice names, with their kind.
    left_out: Vec<(String, String)>,
    /// Leaf column indices of the bbox covering's xmin, ymin, xmax, ymax.
    covering: Option<[usize; 4]>,
    /// The metadata declares the covering, whose null boxes then mean no geometry or an empty
    /// one, neither of which meets an extent.
    declared_covering: bool,
    /// The geometry column is a GEOGRAPHY, whose statistics' box may cross the antimeridian.
    geography: bool,
    /// The geometry column's own statistics bound every row group ([`native_extent`]): an index.
    native_index: bool,
    reproject: Reproject,
    /// The file, when it is read by its web address.
    remote: Option<Arc<Remote>>,
    /// A conversion's output, whose geometry types its converter already separated.
    converted: bool,
    /// What opening it said of its geometry column: the first of `info.notes`, of which there are
    /// this many.
    declared_notes: usize,
    /// Every row group meeting a read's extent is read (a catalog's index), never a sample of them.
    exact: bool,
    /// The `geo` metadata says the rings wind counterclockwise (`orientation`) and the column uses
    /// spherical edges, so each polygon lies on their left ([`FeatureSource::polygon_on_left`]).
    polygon_on_left: bool,
    /// The most rows read from one row group: `MAX_GROUP_ROWS`, lowered by tests.
    group_rows: usize,
    /// Decoded-column budget for an unbounded spatial scan; lowered by tests.
    scan_bytes: u64,
    /// Decoded bytes one row group's text and geometry values may take in any read, else
    /// [`max_decoded_bytes`] as each read finds it; set by tests.
    decoded_bytes: Option<u64>,
    /// How its last whole read found shapes stored, for writing the file again.
    #[cfg(not(target_arch = "wasm32"))]
    stored: rewrite::Stored,
    /// Declared after `reader`: Windows must close its file before removing the workspace.
    #[cfg(not(target_arch = "wasm32"))]
    _workspace: Option<Arc<super::duckdb::ReloadWorkspace>>,
}

impl ParquetSource {
    pub fn open_path(path: &Path, name: &str) -> Result<Self> {
        Self::open_path_in(path, name, None)
    }

    /// [`ParquetSource::open_path`], its coordinates read in `given` when there is one, whatever the
    /// file declares: a system it declares that RustGIS refuses doesn't stop it opening.
    pub fn open_path_in(path: &Path, name: &str, given: Option<Crs>) -> Result<Self> {
        Self::open_path_chosen(path, name, None, given)
    }

    /// [`ParquetSource::open_path_in`], reading the geometry column `chosen` names
    /// ([`geometry_columns`]).
    fn open_path_chosen(path: &Path, name: &str, chosen: Option<Layer>, given: Option<Crs>) -> Result<Self> {
        let file = crate::provenance::open(path)?;
        let mut source = Self::new_chosen(Arc::new(SerializedFileReader::new(file).map_err(err)?), name, None, chosen, given)?;
        source.path = Some(Attributed::File(path.to_path_buf()));
        Ok(source)
    }

    /// Records the input this reads: the file as it is now, or a conversion's original as it was.
    fn attribute(&self) {
        match &self.path {
            Some(Attributed::File(path)) => crate::provenance::path(path),
            Some(Attributed::Original(seen)) => crate::provenance::record(seen.iter().cloned()),
            None => {}
        }
    }

    /// Opens a conversion while retaining its original local input for later reads and traversals.
    /// Queries without a local database have no known local path; SQL's internal reads aren't inferred.
    #[cfg(not(target_arch = "wasm32"))]
    pub fn open_converted_path(
        path: &Path,
        name: &str,
        original: Option<&Path>,
        workspace: Option<Arc<super::duckdb::ReloadWorkspace>>,
    ) -> Result<Self> {
        let mut source = crate::provenance::without(|| Self::open_path(path, name))?;
        source.path =
            original.map(|original| Attributed::Original(Arc::new(crate::provenance::snapshot(|| crate::provenance::duckdb(original)).1)));
        source.converted = true;
        source.attribute();
        source._workspace = workspace;
        Ok(source)
    }

    pub fn open_bytes(bytes: Vec<u8>, name: &str) -> Result<Self> {
        Self::open_shared(super::Shared(Arc::new(bytes)), name)
    }

    /// From bytes shared with the caller, without a copy.
    pub fn open_shared(bytes: super::Shared, name: &str) -> Result<Self> {
        Self::open_shared_in(bytes, name, None)
    }

    /// [`ParquetSource::open_shared`], its coordinates read in `given` ([`ParquetSource::open_path_in`]).
    pub fn open_shared_in(bytes: super::Shared, name: &str, given: Option<Crs>) -> Result<Self> {
        Self::new_in(Arc::new(SerializedFileReader::new(Bytes::from_owner(bytes)).map_err(err)?), name, None, given)
    }

    /// A file by its web address, read by range. Fails with [`remote::NEED`] until its footer is
    /// fetched (run it with [`remote::drive`]); a file with neither a bbox covering nor a box in
    /// each row group's statistics can't be read in place ([`remote::READ_WHOLE`]).
    pub fn open_remote(file: Arc<Remote>, name: &str) -> Result<Self> {
        Self::open_remote_in(file, name, None)
    }

    /// [`ParquetSource::open_remote`], its coordinates read in `given` ([`ParquetSource::open_path_in`]).
    pub fn open_remote_in(file: Arc<Remote>, name: &str, given: Option<Crs>) -> Result<Self> {
        let reader = remote_reader(&file)?;
        // A table (no geometry column) is read whole: by range only its columns, through
        // [`read_table_now`] (#3539), or downloaded.
        let src = Self::new_in(reader, name, Some(file), given).map_err(|e| match declared::no_geometry(&e) {
            true => DataError::Unsupported(format!("{TABLE_BY_ADDRESS} {}", remote::READ_WHOLE)),
            false => e,
        })?;
        if src.covering.is_none() && !src.native_index {
            return Err(DataError::Unsupported(format!(
                "a GeoParquet without a bbox covering or bounding-box statistics {}",
                remote::READ_WHOLE
            )));
        }
        Ok(src)
    }

    /// Adds nested columns to the fields read, by path: a struct's field (`assets.data.href`) as
    /// top-level columns are read, and a list, map or struct (`address_levels`, `names.common`) as
    /// one Text field of the value's JSON text ([`nested`], #3889). The first [`MAX_COLUMNS`]
    /// paths are taken. A path the file hasn't, one past that count and a column that can't be read
    /// (one inside a list, or holding binary values, decimals or dates) are left out with a notice.
    pub fn with_columns(mut self, paths: &[&str]) -> Self {
        self.add_columns(paths);
        self
    }

    /// [`ParquetSource::with_columns`], on the source as it is.
    pub fn add_columns(&mut self, paths: &[&str]) {
        self.asked.push(paths.iter().map(|p| p.to_string()).collect());
        let reader = self.reader.clone();
        let md = reader.metadata();
        let schema = md.file_metadata().schema_descr();
        let said = rounded_decimals_note(md, &self.info.fields, &self.field_cols);
        let left_said = super::columns_note(&self.left_out, super::NO_FIELD_FOR);
        let (mut missing, mut refused) = (Vec::new(), Vec::new());
        // A path asked for twice is read, or said, once.
        let mut seen = std::collections::HashSet::new();
        for p in paths.iter().take(MAX_COLUMNS) {
            if !seen.insert(*p) || self.info.fields.iter().any(|f| f.name == *p) {
                continue;
            }
            if let Some(i) =
                (0..schema.num_columns()).find(|&i| schema.column(i).path().string() == *p && schema.column(i).max_rep_level() == 0)
            {
                // The geometry is read as the geometry already; its box isn't kept as an attribute.
                if i == self.geom_col {
                    continue;
                }
                if self.covering.is_some_and(|cv| cv.contains(&i)) {
                    refused.push((p.to_string(), "the geometry's bounding box, not an attribute".to_string()));
                    continue;
                }
                if let Some(ty) = field_type(&schema.column(i)) {
                    self.info.fields.push(Field::new(p.to_string(), ty));
                    self.field_cols.push(i);
                    continue;
                }
            }
            match nested::Nested::plan(md, p) {
                None => missing.push(p.to_string()),
                Some(Err(why)) => {
                    // Said once, with why, not also among the columns left out.
                    self.left_out.retain(|(name, _)| name != p);
                    refused.push((p.to_string(), why));
                }
                Some(Ok(n)) if n.leaves.contains(&self.geom_col) => refused.push((p.to_string(), "it holds the geometry".to_string())),
                Some(Ok(n)) => {
                    self.field_cols.push(n.leaves.start);
                    self.nested.push((self.info.fields.len(), n));
                    self.info.fields.push(Field::new(p.to_string(), FieldType::Text));
                    self.left_out.retain(|(name, _)| name != p);
                }
            }
        }
        // Past the first 64, a path read already (the geometry too) or asked for before isn't left out.
        let geometry = schema.column(self.geom_col).path().string();
        let read: std::collections::HashSet<&str> = self.info.fields.iter().map(|f| f.name.as_str()).chain([geometry.as_str()]).collect();
        let past: Vec<(String, String)> = paths
            .iter()
            .skip(MAX_COLUMNS)
            .filter(|p| seen.insert(**p) && !read.contains(**p))
            .map(|p| (p.to_string(), format!("past the first {MAX_COLUMNS}")))
            .collect();
        let past_names: std::collections::HashSet<&str> = past.iter().map(|(p, _)| p.as_str()).collect();
        self.left_out.retain(|(name, _)| !past_names.contains(name.as_str()));
        refused.extend(past);
        if let Some(note) = super::columns_note(&refused, ["asked for was left out", "asked for were left out"]) {
            self.info.notes.push(note);
        }
        if !missing.is_empty() {
            let n = missing.len();
            let more = if n > 12 { format!(" and {} more", n - 12) } else { String::new() };
            let named: Vec<&str> = missing.iter().take(12).map(String::as_str).collect();
            let (s, are) = if n == 1 { ("", "isn't") } else { ("s", "aren't") };
            self.info
                .notes
                .push(crate::loss::Note::plain(format!("{n} column{s} asked for {are} in the file: {}{more}", named.join(", "))));
        }
        // A list, map or struct read whole is no longer left out.
        let left_now = super::columns_note(&self.left_out, super::NO_FIELD_FOR);
        if left_now != left_said {
            self.info.notes.retain(|n| Some(n) != left_said.as_ref());
            self.info.notes.extend(left_now);
        }
        // A nested decimal column added may be rounded too.
        self.info.notes.retain(|n| Some(n) != said.as_ref());
        if let Some(note) = rounded_decimals_note(md, &self.info.fields, &self.field_cols) {
            self.info.notes.push(note);
        }
    }

    /// The nested columns not read that [`ParquetSource::add_columns`] reads as fields: each list,
    /// map and struct left out, by its path with its kind (`list`, `map`, `struct`), each followed
    /// by its own columns when a struct (`names.primary`; a plain one's kind is `value`). One it
    /// would refuse (holding binary values, the geometry or its bounding box) isn't offered.
    pub fn nested_columns(&self) -> Vec<(String, String)> {
        let md = self.reader.metadata();
        let schema = md.file_metadata().schema_descr();
        let roots = schema.root_schema().get_fields();
        // Each leaf column by its path, looked up once for every struct's column.
        let leaves: std::collections::HashMap<String, usize> =
            (0..schema.num_columns()).map(|i| (schema.column(i).path().string(), i)).collect();
        let readable = |path: &str| match nested::Nested::plan(md, path) {
            Some(Ok(n)) => !n.leaves.contains(&self.geom_col),
            _ => false,
        };
        let mut out = Vec::new();
        for (name, kind) in self.left_out.iter().filter(|(_, k)| matches!(k.as_str(), "list" | "map" | "struct")) {
            if readable(name) {
                out.push((name.clone(), kind.clone()));
            }
            let Some(root) = roots.iter().find(|t| t.name() == name).filter(|_| kind == "struct") else { continue };
            for child in root.get_fields() {
                let path = format!("{name}.{}", child.name());
                let leaf = leaves.get(&path).copied();
                if self.info.fields.iter().any(|f| f.name == path) || leaf.is_some_and(|i| self.covering.is_some_and(|c| c.contains(&i))) {
                    continue;
                }
                let plain = leaf.is_some_and(|i| {
                    let c = schema.column(i);
                    c.max_rep_level() == 0 && field_type(&c).is_some()
                });
                if plain {
                    out.push((path, "value".to_string()));
                } else if readable(&path) {
                    out.push((path, column_kind(child).to_string()));
                }
            }
        }
        out
    }

    /// The leaf columns the fields are read from: each field's, and the other leaves of those read
    /// as JSON text.
    fn field_leaves(&self) -> impl Iterator<Item = usize> + '_ {
        self.field_cols.iter().copied().chain(self.nested.iter().flat_map(|(_, n)| n.leaves.clone().skip(1)))
    }

    /// [`ParquetSource::field_leaves`] of the fields at `fields` alone.
    fn field_leaves_of<'a>(&'a self, fields: &'a [usize]) -> impl Iterator<Item = usize> + 'a {
        fields.iter().flat_map(move |&k| match self.nested.iter().find(|(i, _)| *i == k) {
            Some((_, n)) => n.leaves.clone(),
            None => {
                let col = self.field_cols.get(k).copied();
                col.map_or(0..0, |c| c..c + 1)
            }
        })
    }

    /// The values of field `k` in the rows `take` marks.
    fn field_values(&self, rg: &dyn RowGroupReader, k: usize, take: &[bool], budget: &Budget<'_>) -> Result<ColumnValues> {
        if let Some((_, n)) = self.nested.iter().find(|(i, _)| *i == k) {
            return n.read(rg, take, budget);
        }
        let col = *self.field_cols.get(k).ok_or_else(|| DataError::Format(format!("GeoParquet: no column for field {k}")))?;
        read_values(rg, col, take, budget)
    }

    /// The values of every field in the rows `take` marks.
    fn fields_values(&self, rg: &dyn RowGroupReader, take: &[bool], budget: &Budget<'_>) -> Result<Vec<ColumnValues>> {
        (0..self.field_cols.len()).map(|k| self.field_values(rg, k, take, budget)).collect()
    }

    /// Why its rows can't be read by place as longitude/latitude without a word, for a reader that
    /// gives no notices: something its geometry column declares isn't kept or is only assumed, or
    /// its system is another one.
    pub(super) fn refusal(&self) -> Option<String> {
        use crate::loss::LossCode::{ApproximatedCurve, AssumedCrs};
        let lost = self.info.notes.iter().filter(|n| n.loss == Some(AssumedCrs));
        // Curved edges are looked at in the rows an exact read takes.
        let declared = self.info.notes.iter().take(self.declared_notes).filter(|n| n.loss != Some(ApproximatedCurve));
        if let Some(note) = declared.chain(lost).next() {
            return Some(note.as_str().to_string());
        }
        if self.info.extent.beyond_lonlat() {
            return Some("its coordinates are not longitude/latitude".to_string());
        }
        let other = self.reproject.t.is_some();
        other.then(|| format!("its coordinates are in {}, not WGS 84 longitude/latitude", self.reproject.label()))
    }

    /// Reads take every row group an extent meets (a catalog's index, whose matches are all
    /// wanted), not a sample spread over the file; an extent needing more than one read may fetch
    /// is an error.
    pub fn exact(mut self) -> Self {
        self.exact = true;
        self
    }
}

/// How a GeoParquet's geometry column is named.
#[derive(Clone, Copy, Debug)]
pub enum Layer<'a> {
    /// As Add Data's `"layer"` names it: a column, or for a file of one geometry column the file's
    /// own name, which `info.fileLayers` lists.
    Listed(&'a str),
    /// As a saved layer keeps it: a column and nothing else, so a file that lost the column is
    /// refused even when it is named like it (#5341).
    Saved(&'a str),
}

impl<'a> Layer<'a> {
    /// The name as given.
    pub fn name(self) -> &'a str {
        match self {
            Layer::Listed(name) | Layer::Saved(name) => name,
        }
    }
}

/// Opens a Parquet file: a GeoParquet as a layer's source, and one with no geometry column at all
/// as a standalone table's ([`ParquetTable`], #3539).
/// `layer` names a geometry column to read ([`geometry_columns`]); left out, the main one. A
/// GeoParquet's coordinates are read in `given` when there is one ([`ParquetSource::open_path_in`]);
/// a table has none.
pub fn open_any_path(path: &Path, name: &str, layer: Option<Layer>, given: Option<Crs>) -> Result<Box<dyn FeatureSource>> {
    match ParquetSource::open_path_chosen(path, name, layer, given) {
        Err(e) if declared::no_geometry(&e) => {
            let reader = SerializedFileReader::new(crate::provenance::open(path)?).map_err(err)?;
            Ok(Box::new(ParquetTable::new(Arc::new(reader), name, Some(path))))
        }
        opened => Ok(Box::new(opened?)),
    }
}

/// [`open_any_path`], for a file held in memory.
pub fn open_any_shared(bytes: super::Shared, name: &str, layer: Option<Layer>, given: Option<Crs>) -> Result<Box<dyn FeatureSource>> {
    let reader = SerializedFileReader::new(Bytes::from_owner(bytes.clone())).map_err(err);
    match reader.and_then(|reader| ParquetSource::new_chosen(Arc::new(reader), name, None, layer, given)) {
        Err(e) if declared::no_geometry(&e) => {
            let reader = SerializedFileReader::new(Bytes::from_owner(bytes)).map_err(err)?;
            Ok(Box::new(ParquetTable::new(Arc::new(reader), name, None)))
        }
        opened => Ok(Box::new(opened?)),
    }
}

/// The geometry columns of a Parquet file, which open as layers of their own (`"layer"`).
pub struct GeometryColumns {
    /// The main one first when it can be read. Empty for a table with no geometry column.
    pub names: Vec<String>,
    /// The first is the main one, read when none is named. Without it, one has to be named.
    pub main: bool,
    /// Those the metadata declares that can't be read, left out of `names`.
    pub unread: Vec<String>,
}

/// [`GeometryColumns`] of the file at `path`.
pub fn geometry_columns(path: &Path) -> Result<GeometryColumns> {
    let reader = SerializedFileReader::new(crate::provenance::open(path)?).map_err(err)?;
    Ok(declared::geometry_columns(reader.metadata()))
}

/// What opening a Parquet table by its web address as a layer says: it is read whole instead,
/// by range ([`read_table_now`]) or downloaded.
pub const TABLE_BY_ADDRESS: &str = "a Parquet file with no geometry column (a table)";

/// A Parquet file by its web address with no geometry column, read whole as a table by range: its
/// footer, then only the chunks of the columns `fields` names (all without), #3539. `None` for a
/// file with a geometry column, which is a layer. Fails with [`remote::NEED`] until fetched.
pub fn read_table_now(file: &Arc<Remote>, name: &str, fields: Option<&[String]>) -> Result<Option<(crate::Dataset, crate::ReadReport)>> {
    let reader = remote_reader(file)?;
    // A declaration that names no column (or a version not read) says so, as for a layer.
    match declared::Column::find(reader.metadata()) {
        Err(e) if declared::no_geometry(&e) => {}
        Err(e) => return Err(e),
        Ok(_) => return Ok(None),
    }
    let mut table = ParquetTable::by_address(reader, name, file.clone());
    if let Some(names) = fields {
        table.keep_fields(names)?;
    }
    super::materialize(&table).map(Some)
}

/// The metadata of a file by its web address, from its footer: fails with [`remote::NEED`] until
/// the footer is fetched.
fn remote_reader(file: &Arc<Remote>) -> Result<Arc<RemoteFile>> {
    let (mut tail, whole) = file.tail(FOOTER).ok_or_else(remote::need)?;
    let meta_len = footer_length(&tail)?;
    let need = meta_len.saturating_add(8);
    if need > tail.len() as u64 {
        if whole || need > MAX_FOOTER {
            return Err(DataError::Format(format!("GeoParquet: a footer of {need} bytes, longer than the file or too long to read")));
        }
        tail = file.tail(need).ok_or_else(remote::need)?.0;
    }
    let end = tail.len().saturating_sub(8);
    let start = end.saturating_sub(usize::try_from(meta_len).unwrap_or(usize::MAX));
    let md = parquet::file::metadata::ParquetMetaDataReader::decode_metadata(tail.get(start..end).unwrap_or_default()).map_err(err)?;
    validate_chunks(&md)?;
    let props = Arc::new(parquet::file::properties::ReaderProperties::builder().build());
    Ok(Arc::new(RemoteFile { chunks: Arc::new(Chunks(file.clone())), metadata: Arc::new(md), props }))
}

impl ParquetSource {
    /// Opens a GeoParquet from its geometry column's native type and its `geo` metadata (column,
    /// types, bbox and coordinate system), whose heights and measures a read keeps. Its
    /// coordinates are read in `given` when there is one, whatever the file declares
    /// ([`declared::Column::find_chosen`]).
    fn new_in(reader: Arc<dyn FileReader>, name: &str, remote: Option<Arc<Remote>>, given: Option<Crs>) -> Result<Self> {
        Self::new_chosen(reader, name, remote, None, given)
    }

    /// [`ParquetSource::new_in`], reading the geometry column `chosen` names ([`geometry_columns`]),
    /// as a layer named after the file and the column. For a file of one geometry column, its file
    /// name (what `info.fileLayers` lists) or that sole column's name both open it under the file's
    /// own name.
    fn new_chosen(
        reader: Arc<dyn FileReader>,
        name: &str,
        remote: Option<Arc<Remote>>,
        chosen: Option<Layer>,
        given: Option<Crs>,
    ) -> Result<Self> {
        let md = reader.metadata();
        validate_chunks(md)?;
        let schema = md.file_metadata().schema_descr();
        let chosen = match chosen {
            Some(layer) => {
                let (c, alias) = match layer {
                    // (Not the name of a geometry column the file has but that can't be read.)
                    Layer::Listed(c) => (c, c == name && !declared::geometry_columns(md).unread.iter().any(|u| u == c)),
                    Layer::Saved(c) => (c, false),
                };
                let columns = declared::geometry_columns(md);
                match columns.names.as_slice() {
                    [only] if columns.main && (alias || c == only) => None,
                    _ => Some(c),
                }
            }
            None => None,
        };
        let column = declared::Column::find_chosen(md, chosen, given)?;
        let chosen_column = column.is_secondary.then(|| column.name.clone());
        let picked = chosen.map(|_| column.name.clone());
        let name = match chosen {
            Some(_) => format!("{name} ({})", column.name),
            None => name.to_string(),
        };
        let name = name.as_str();
        let (primary, geom_col) = (column.name.clone(), column.leaf);
        // Top-level leaf columns by name (nested ones are left out of the fields).
        let top = |i: usize| -> Option<String> {
            let c = schema.column(i);
            (c.path().parts().len() == 1 && c.max_rep_level() == 0).then(|| c.name().to_string())
        };
        let reproject = column.reproject.clone();
        let col_meta = column.meta();
        let covering = find_covering(md, col_meta, &primary, column.plain_bbox);
        let declared_covering = col_meta.and_then(|c| c.get("covering")).and_then(|c| c.get("bbox")).is_some();
        let geography = matches!(schema.column(geom_col).logical_type_ref(), Some(LogicalType::Geography { .. }));
        let native_extent = native_extent(md, geom_col, geography);

        let mut fields = Vec::new();
        let mut field_cols = Vec::new();
        for i in 0..schema.num_columns() {
            if i == geom_col || covering.is_some_and(|c| c.contains(&i)) {
                continue;
            }
            let Some(name) = top(i) else { continue };
            let c = schema.column(i);
            if let Some(ty) = field_type(&c) {
                fields.push(Field::new(name, ty));
                field_cols.push(i);
            }
        }
        // Top-level columns not read: those holding a leaf that is neither a field, the geometry
        // nor its covering's box (whose struct may also hold zmin and zmax, bounds of the geometry).
        let read: HashSet<usize> = field_cols.iter().chain([&geom_col]).chain(covering.iter().flatten()).copied().collect();
        let box_root = covering.and_then(|[x, ..]| schema.column(x).path().parts().first().cloned());
        let unread: HashSet<String> = (0..schema.num_columns())
            .filter(|i| !read.contains(i))
            .filter_map(|i| match schema.column(i).path().parts() {
                [r, bound] if Some(r) == box_root.as_ref() && matches!(bound.as_str(), "zmin" | "zmax") => None,
                parts => parts.first().cloned(),
            })
            .collect();
        let geometries = column.columns().and_then(|c| c.as_object());
        let left_out: Vec<(String, String)> = schema
            .root_schema()
            .get_fields()
            .iter()
            .filter(|t| unread.contains(t.name()))
            .map(|t| {
                let kind = if geometries.is_some_and(|g| g.contains_key(t.name())) { "geometry" } else { column_kind(t) };
                (t.name().to_string(), kind.to_string())
            })
            .collect();
        let geometry_type = col_meta
            .and_then(|c| c.get("geometry_types"))
            .and_then(|t| t.as_array())
            .and_then(|t| t.iter().filter_map(|v| v.as_str()).find_map(geometry_type_name))
            .unwrap_or(GeometryType::None);
        let bbox = col_meta.and_then(|c| c.get("bbox")).and_then(|b| b.as_array()).and_then(|b| {
            let v: Vec<f64> = b.iter().filter_map(|x| x.as_f64()).collect();
            match v.as_slice() {
                [a, b, c, d] => Some(Extent::new(*a, *b, *c, *d)),
                [a, b, _, c, d, _] => Some(Extent::new(*a, *b, *c, *d)),
                [a, b, _, _, c, d, _, _] => Some(Extent::new(*a, *b, *c, *d)),
                _ => None,
            }
        });
        let extent = match bbox {
            Some(e) => reproject.extent_to_lonlat(&e),
            // The statistics' boxes are exact; a covering's are the rows' own boxes.
            None => native_extent
                .or_else(|| covering.map(|c| groups_extent(md, c)))
                .map(|e| reproject.extent_to_lonlat(&e))
                .unwrap_or(Extent::EMPTY),
        };
        let count = u64::try_from(md.file_metadata().num_rows()).ok();
        let mut info = SourceInfo {
            name: name.to_string(),
            format: "GeoParquet",
            geometry_type,
            fields,
            extent,
            count,
            crs: declared::named(reproject.crs()),
            indexed: covering.is_some() || native_extent.is_some(),
            notes: column.notes.clone(),
            zm_dropped: false,
            crs_block: reproject.vertical(),
        };
        info.note_columns(&left_out, super::NO_FIELD_FOR);
        if let Some(note) = rounded_decimals_note(md, &info.fields, &field_cols) {
            info.notes.push(note);
        }
        let mut src = ParquetSource {
            path: None,
            info,
            reader,
            geom_col,
            chosen_column,
            picked,
            field_cols,
            nested: Vec::new(),
            asked: Vec::new(),
            given,
            left_out,
            covering,
            declared_covering,
            geography,
            native_index: native_extent.is_some(),
            reproject,
            remote,
            declared_notes: column.notes.iter().count(),
            polygon_on_left: column.polygon_on_left(),
            exact: false,
            group_rows: MAX_GROUP_ROWS,
            scan_bytes: MAX_SCAN_BYTES,
            decoded_bytes: None,
            converted: false,
            #[cfg(not(target_arch = "wasm32"))]
            stored: rewrite::Stored::default(),
            #[cfg(not(target_arch = "wasm32"))]
            _workspace: None,
        };
        if src.info.geometry_type == GeometryType::None {
            src.info.geometry_type = super::peek_kind(&src);
        }
        let assumed = |n: &crate::loss::Note| n.loss == Some(crate::loss::LossCode::AssumedCrs);
        let in_assumed = column.notes.iter().any(assumed);
        if src.reproject.t.is_none() {
            // Nothing of a file read by its address is fetched only to word a notice.
            let known = Some(src.info.extent).filter(|e| !e.is_empty() || src.remote.is_some()).or_else(|| src.peek_extent());
            let known = known.unwrap_or(Extent::EMPTY);
            if column.unknown_crs {
                src.info.notes.push(declared::unknown_note(&known));
            } else if known.beyond_lonlat() && !in_assumed {
                src.info.notes.push(column.beyond_note());
            } else if known.beyond_lonlat() {
                let notes = std::mem::take(&mut src.info.notes);
                for note in notes.iter().cloned() {
                    let out_of_place =
                        |text| format!("{text}, though its coordinates aren't: load the layer and give its system with Define Projection");
                    src.info.notes.push(if assumed(&note) { note.map_text(out_of_place) } else { note });
                }
            }
        }
        Ok(src)
    }

    /// The box of the first 16 geometries' coordinates, as the file holds them, without those too
    /// large to decode for it; `None` when they can't be read here.
    fn peek_extent(&self) -> Option<Extent> {
        let mut extent = Extent::EMPTY;
        for g in self.peek()?.iter().filter(|b| b.len() <= PEEK_BYTES).filter_map(|b| wkb::decode(b)) {
            extent = extent.union(&g.extent());
        }
        Some(extent)
    }

    /// The first 16 geometries, encoded; `None` when they can't be read here (a remote file's first
    /// row group not fetched yet).
    fn peek(&self) -> Option<Vec<Vec<u8>>> {
        let md = self.reader.metadata();
        if md.num_row_groups() == 0 {
            return Some(Vec::new());
        }
        if let Some(file) = &self.remote
            && !want_chunks(file, md, &[0], &[self.geom_col]).ok()?
        {
            return None;
        }
        let rows = usize::try_from(md.row_group(0).num_rows()).unwrap_or(0).min(16);
        let rg = self.reader.get_row_group(0).ok()?;
        let geoms = read_bytes(rg.as_ref(), self.geom_col, &vec![true; rows], &Budget::new(self.decoded_limit(), 0)).ok()?;
        Some(geoms.into_iter().flatten().collect())
    }
}

impl ParquetSource {
    /// The decoded bytes a row group may take in the read starting now: asked once a read, when it
    /// first reads a row group (a read that reads none never asks), as the memory the process holds
    /// changes between reads ([`crate::memory::planned`]).
    fn decoded_limit(&self) -> u64 {
        self.decoded_bytes.unwrap_or_else(max_decoded_bytes)
    }

    /// A source that reads at most `rows` of a row group, for tests of the cap.
    #[cfg(test)]
    pub(crate) fn with_group_rows(mut self, rows: usize) -> Self {
        self.group_rows = rows;
        self
    }

    /// A lower decoded-column budget, for tests without large allocations.
    #[cfg(test)]
    pub(crate) fn with_scan_bytes(mut self, bytes: u64) -> Self {
        self.scan_bytes = bytes;
        self
    }

    /// A lower decoded-byte budget for any read, for tests without large allocations.
    #[cfg(test)]
    pub(crate) fn with_decoded_bytes(mut self, bytes: u64) -> Self {
        self.decoded_bytes = Some(bytes);
        self
    }

    /// The rows of row group `g` read. Row counts come from the file: bounded by what the
    /// geometry column chunk holds, and by a cap, so a crafted count can't size a huge allocation.
    fn rows_in(&self, md: &ParquetMetaData, g: usize) -> usize {
        let rg = md.row_group(g);
        let rows = usize::try_from(rg.num_rows()).unwrap_or(0);
        let values = rg.columns().get(self.geom_col).and_then(|c| usize::try_from(c.num_values()).ok()).unwrap_or(0);
        rows.min(values).min(self.group_rows)
    }

    /// Bounds the group's decoded columns with six copies for decoding/UTF-8 conversion and
    /// 128 bytes per row/column (per value for a list's leaf, #3889) for value slots and temporary
    /// vectors. Plain binary is linear in its encoded size. Dictionaries use their longest entry
    /// times the row (or value) count; prefix encoding retains a conservative whole-payload bound.
    /// The initial metadata-only pass runs before remote fetching; `dictionaries` adds expansion
    /// checks once chunks are present.
    fn check_scan_bytes(&self, md: &ParquetMetaData, g: usize, dictionaries: bool) -> Result<()> {
        let group = md.row_group(g);
        let rows = u64::try_from(group.num_rows()).unwrap_or(u64::MAX);
        let over = || {
            DataError::Format(format!(
                "GeoParquet: row group {g} exceeds the {} byte decoded-column budget for an unbounded view; choose a smaller view or rewrite the file with smaller row groups",
                self.scan_bytes
            ))
        };
        let mut bytes = rows.saturating_mul(2);
        for c in [self.geom_col].into_iter().chain(self.field_leaves()) {
            let Some(column) = group.columns().get(c) else {
                return Err(DataError::Format(format!("GeoParquet: row group {g} has a missing column")));
            };
            let encoded = u64::try_from(column.uncompressed_size()).unwrap_or(u64::MAX);
            // A leaf inside a list has a slot a value, not a row: as many as the chunk says.
            let slots = match column.column_descr().max_rep_level() {
                0 => rows,
                _ => u64::try_from(column.num_values()).unwrap_or(u64::MAX).max(rows),
            };
            bytes = bytes.saturating_add(encoded.saturating_mul(6)).saturating_add(slots.saturating_mul(128));
            if bytes > self.scan_bytes {
                return Err(over());
            }
            if column.column_descr().physical_type() == Physical::BYTE_ARRAY {
                let expansion = if column.encodings().any(|e| e == Encoding::DELTA_BYTE_ARRAY) {
                    encoded.saturating_mul(slots)
                } else if dictionaries && column.encodings().any(|e| matches!(e, Encoding::RLE_DICTIONARY | Encoding::PLAIN_DICTIONARY)) {
                    let rg = self.reader.get_row_group(g).map_err(err)?;
                    let mut pages = rg.get_column_page_reader(c).map_err(err)?;
                    match pages.get_next_page().map_err(err)? {
                        Some(parquet::column::page::Page::DictionaryPage { buf, num_values, .. }) => {
                            binary_dictionary_max(&buf, num_values)?.saturating_mul(slots)
                        }
                        _ => return Err(DataError::Format("GeoParquet: missing binary dictionary page".into())),
                    }
                } else {
                    0
                };
                bytes = bytes.saturating_add(expansion.saturating_mul(6));
                if bytes > self.scan_bytes {
                    return Err(over());
                }
            }
        }
        Ok(())
    }

    /// Whether inferred bounds may omit or count rows that only their geometry can test.
    /// Unknown null counts require the same fallback as known nulls; declared coverings promise
    /// that a box is present if and only if a non-empty geometry is present.
    fn needs_geometry_filter(&self, md: &ParquetMetaData, g: usize) -> bool {
        let Some(c) = self.covering else { return true };
        !self.declared_covering && c.into_iter().chain([self.geom_col]).any(|i| column_nulls(md, g, i) != Some(0))
    }

    /// Row group `g`'s box by its geometry column's own statistics ([`native_box`]).
    fn native_box(&self, md: &ParquetMetaData, g: usize) -> Option<GroupBox> {
        native_box(md, g, self.geom_col, self.geography)
    }

    /// Whether row group `g` may hold rows whose geometry meets the native extent `e`: its
    /// geometry column's own box meets it, or without one its covering's box does, or the covering
    /// may leave out rows it holds ([`ParquetSource::needs_geometry_filter`]). A group neither
    /// bounds is read. Rows with no geometry, or an empty one, meet no extent.
    fn group_meets(&self, md: &ParquetMetaData, g: usize, e: &Extent) -> bool {
        if let Some(b) = self.native_box(md, g) {
            return b.meets(e);
        }
        match self.covering {
            Some(c) => self.needs_geometry_filter(md, g) || group_extent(md, g, c).is_none_or(|ge| ge.intersects(e)),
            None => true,
        }
    }

    /// Which rows of row group `g` have a bounding box meeting the native extent `e`, read from
    /// the covering columns `c` alone. A complete extent read also checks rows with no box,
    /// so the caller can account for missing geometry.
    fn covered_rows(&self, md: &ParquetMetaData, g: usize, e: &Extent, c: [usize; 4], complete_extent: bool) -> Result<Vec<bool>> {
        let rg = self.reader.get_row_group(g).map_err(err)?;
        let n = self.rows_in(md, g);
        let cols: Vec<Vec<Option<f64>>> = c.iter().map(|&i| read_f64(rg.as_ref(), i, n)).collect::<Result<_>>()?;
        if cols.iter().any(|col| col.len() != n) {
            return Err(DataError::Format(format!("GeoParquet: row group {g} has covering columns shorter than its rows")));
        }
        let v = |k: usize, r: usize| cols.get(k).and_then(|c| c.get(r).copied().flatten());
        // A catalog's reader has no notice that boxes read as longitude/latitude aren't (the
        // statistics, where there are some, say it as the file opens).
        if self.exact && self.reproject.t.is_none() {
            let beyond = |r: usize| match [v(0, r), v(1, r), v(2, r), v(3, r)] {
                [Some(x0), Some(y0), Some(x1), Some(y1)] => Extent::new(x0, y0, x1, y1).beyond_lonlat(),
                _ => false,
            };
            if (0..n).any(beyond) {
                return Err(DataError::Format(format!("GeoParquet: row group {g} has coordinates that are not longitude/latitude")));
            }
        }
        Ok((0..n)
            .map(|r| {
                let [Some(min_x), Some(min_y), Some(max_x), Some(max_y)] = [v(0, r), v(1, r), v(2, r), v(3, r)] else {
                    return complete_extent || !self.declared_covering;
                };
                let be = Extent::new(min_x, min_y, max_x, max_y);
                be.is_empty() || be.intersects(e)
            })
            .collect())
    }
}

impl FeatureSource for ParquetSource {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    fn geometry_column(&self) -> Option<&str> {
        self.chosen_column.as_deref()
    }

    fn polygon_on_left(&self) -> bool {
        self.polygon_on_left
    }

    fn read_columns(&mut self, paths: &[String]) -> bool {
        self.add_columns(&paths.iter().map(String::as_str).collect::<Vec<_>>());
        true
    }

    fn nested_columns(&self) -> Vec<(String, String)> {
        ParquetSource::nested_columns(self)
    }

    /// Opened again from its footer in `crs`, at the geometry column it read and with the nested
    /// columns it read; as it is when it was opened in `crs` already.
    fn assign_crs(&mut self, crs: Crs) -> Result<bool> {
        if self.given == Some(crs) {
            return Ok(false);
        }
        // The file's own name: a chosen column's layer is named after it and the column.
        let chosen = self.picked.clone();
        let suffix = chosen.as_ref().map(|c| format!(" ({c})"));
        let name = suffix.as_deref().and_then(|x| self.info.name.strip_suffix(x)).unwrap_or(&self.info.name).to_string();
        let mut fresh =
            ParquetSource::new_chosen(self.reader.clone(), &name, self.remote.clone(), chosen.as_deref().map(Layer::Saved), Some(crs))?;
        fresh.path = self.path.take();
        fresh.converted = self.converted;
        fresh.exact = self.exact;
        fresh.group_rows = self.group_rows;
        fresh.scan_bytes = self.scan_bytes;
        fresh.decoded_bytes = self.decoded_bytes;
        #[cfg(not(target_arch = "wasm32"))]
        {
            fresh._workspace = self._workspace.take();
        }
        for paths in std::mem::take(&mut self.asked) {
            fresh.add_columns(&paths.iter().map(String::as_str).collect::<Vec<_>>());
        }
        *self = fresh;
        Ok(true)
    }

    /// From every row group's statistics of the field's column, which the footer holds: no byte of
    /// the data is read. A row group without a statistics object, or whose statistics give no
    /// bounds while it has values, or bounds that aren't finite and in order, leaves the range
    /// unknown (`None`); one whose statistics count only nulls adds nothing. The field is named exactly
    /// as the source lists it.
    fn field_range(&self, field: &str) -> Option<(f64, f64)> {
        let i = self.info.fields.iter().position(|f| f.name == field && f.ty.is_numeric())?;
        let col = *self.field_cols.get(i)?;
        let md = self.reader.metadata();
        let desc = md.file_metadata().schema_descr().column(col);
        // Unsigned integers are ordered as unsigned in the statistics, not as the values are read.
        if matches!(desc.logical_type_ref(), Some(LogicalType::Integer(t)) if !t.is_signed)
            || matches!(
                desc.converted_type(),
                ConvertedType::UINT_8 | ConvertedType::UINT_16 | ConvertedType::UINT_32 | ConvertedType::UINT_64
            )
        {
            return None;
        }
        let scale = decimal_scale(&desc);
        let (lo, hi) = (0..md.num_row_groups()).try_fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), g| {
            let rg = md.row_group(g);
            let s = rg.columns().get(col)?.statistics()?;
            match (number_stat(s, scale, false), number_stat(s, scale, true)) {
                (Some(a), Some(b)) => (a.is_finite() && b.is_finite() && a <= b).then(|| (lo.min(a), hi.max(b))),
                // A row group of nulls only has no bounds.
                _ if s.null_count_opt() == Some(u64::try_from(rg.num_rows()).ok()?) => Some((lo, hi)),
                _ => None,
            }
        })?;
        (lo.is_finite() && hi.is_finite() && lo <= hi).then_some((lo, hi))
    }

    /// A read assigns physical record ids even when records are skipped.
    fn window_row_order(&self, batch: &Batch) -> Option<super::WindowRowOrder> {
        super::dense_one_based_prefix(&batch.features)
    }

    fn reads_own_box(&self) -> bool {
        true
    }

    /// Its own system, in which it gives its features as the file holds them.
    fn coord_crs(&self) -> crate::raster::Crs {
        self.reproject.crs()
    }

    fn complete_extent_bounds(&self) -> Option<Extent> {
        if cfg!(target_arch = "wasm32") && self.remote.is_some() {
            return None;
        }
        let c = self.covering?;
        let md = self.reader.metadata();
        (0..md.num_row_groups()).try_fold(Extent::EMPTY, |bounds, g| {
            if self.needs_geometry_filter(md, g) {
                return None;
            }
            let rows = u64::try_from(md.row_group(g).num_rows()).ok()?;
            if self.declared_covering && c.iter().all(|&i| column_nulls(md, g, i) == Some(rows)) {
                return Some(bounds);
            }
            Some(bounds.union(&group_extent(md, g, c)?))
        })
    }

    fn read_complete_extent(&self, req: &Request) -> Result<Batch> {
        self.read_batch(req, true, true, None, None)
    }

    /// Hands over the features kept, a row group at a time, once they hold `bytes`.
    fn visit_complete_extent(
        &self,
        req: &Request,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>,
    ) -> Option<Result<Batch>> {
        Some(self.read_batch(req, true, true, None, Some((bytes, visit))))
    }

    fn read_url_area(&self, req: &Request, filter: Option<&super::AreaQuery>) -> Result<Batch> {
        self.read_batch(req, true, false, filter, None)
    }

    fn read(&self, req: &Request) -> Result<Batch> {
        self.read_batch(req, false, false, None, None)
    }

    fn remote(&self) -> Option<Arc<Remote>> {
        self.remote.clone()
    }

    /// A file or an upload; a file by its web address is read a view at a time, not in full.
    fn visits_chunks(&self) -> bool {
        self.remote.is_none()
    }

    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        self.visit_file_chunks(extent, bytes, visit)
    }

    fn splits_kinds(&self) -> bool {
        self.remote.is_none() && !self.converted
    }

    fn visit_every_kind(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        _workspace_left: &dyn Fn() -> usize,
        split: &super::split::SplitProgress,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        self.attribute();
        let rows = super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: Some(split) };
        Some(self.visit_rows(None, rows, None))
    }

    fn visit_whole_rows(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        if self.remote.is_some() {
            return None;
        }
        self.attribute();
        Some(self.visit_rows(
            None,
            super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: None },
            None,
        ))
    }

    /// A file or an upload, as [`FeatureSource::visit_whole_rows`] reads it: a column chunk is
    /// read by itself, so the fields left out are never read or decoded.
    fn reads_fields_alone(&self) -> bool {
        self.remote.is_none()
    }

    /// Reads only the geometry column and the columns of the fields at `keep`. The geometry is
    /// decoded only to leave out the rows a whole read can't read, as it does, and isn't kept.
    fn visit_whole_fields_with_workspace(
        &self,
        keep: &[usize],
        check_workspace: &dyn Fn(usize) -> Result<()>,
        _workspace_left: &dyn Fn() -> usize,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        if !self.reads_fields_alone() || keep.iter().any(|&k| k >= self.field_cols.len()) {
            return None;
        }
        self.attribute();
        Some(self.visit_rows(
            None,
            super::chunk_memory::ReadRows::Whole { check_workspace, workspace_left: None, visit, split: None },
            Some(keep),
        ))
    }
}

impl ParquetSource {
    /// Keeps rows with null geometry in whole reads; they have no location to match an extent.
    /// Unbounded spatial scans bound retained row masks and refuse groups over the decoded-column
    /// budget before decoding, count rows and check Cancel between them. They decode every selected group's geometry
    /// and fields before sampling matches; a refused view therefore scans the selected file.
    /// Complete extent reads never thin groups or rows. They use the whole-read budget for
    /// feature storage and check Cancel between groups and rows as in an unbounded scan. With
    /// `pieces`, a complete extent read hands the features it keeps to its visitor before the
    /// next row group once they hold its bytes, and at the end, and returns none: the budget then
    /// bounds what one piece holds ([`FeatureSource::visit_complete_extent`]).
    fn read_batch(
        &self,
        req: &Request,
        complete_extent: bool,
        keep_unlocated: bool,
        filter: Option<&super::AreaQuery>,
        mut pieces: Option<(usize, &mut dyn FnMut(Vec<Feature>) -> Result<()>)>,
    ) -> Result<Batch> {
        self.attribute();
        let decoded = std::cell::LazyCell::new(|| self.decoded_limit());
        let limit = clamp_limit(req.limit);
        let md = self.reader.metadata();
        let native = self.reproject.request_box(req);
        if complete_extent && (req.extent.is_none() || native.is_none() || limit == 0) {
            return Err(DataError::Format("GeoParquet: a complete extent read needs source bounds and a positive feature limit".into()));
        }
        let checked = complete_extent || (req.extent.is_some() && native.is_none());
        // What to make smaller: Clip's area (which keeps rows without a location), or the box drawn.
        let smaller = if keep_unlocated { super::CLIP_AREA } else { "box" };
        let area_too_large = || DataError::Format(format!("GeoParquet: {}; use a smaller {smaller}", super::AREA_OVER_BUDGET));
        let feature_budget = std::cell::LazyCell::new(super::read_budget::bytes);
        // Preserve ordinary candidate counts; a refused view needs a geometry scan to count.
        if limit == 0 && req.extent.is_some() && native.is_none() {
            return Err(super::unbounded_count());
        }
        let rows_in = |g: usize| self.rows_in(md, g);
        let all_boxes = |g, cols: [usize; 4]| cols.iter().all(|&i| column_nulls(md, g, i) == Some(0));
        // A complete read also checks groups that may hold rows without a box. Even a group
        // entirely outside the extent can contain a geometry-less row the tool must count, which
        // a declared covering's null boxes alone tell (the statistics' box leaves out empty
        // geometries without saying whether there are any). Without a covering, a read that keeps
        // those rows (Clip) reads every group; one that leaves them out passes over a group whose
        // statistics' box misses the extent, counting its null geometries from its null count, and
        // says that empty ones there go uncounted. With a covering, a complete read goes by the
        // covering alone: its null boxes say which groups hold rows without a location, which the
        // statistics' box can't.
        let passes_over =
            |g: usize, e: &Extent| self.native_box(md, g).is_some_and(|b| !b.meets(e)) && column_nulls(md, g, self.geom_col).is_some();
        let mut groups: Vec<usize> = (0..md.num_row_groups())
            .filter(|&g| match (native, self.covering) {
                (Some(e), Some(c)) if complete_extent => {
                    self.needs_geometry_filter(md, g) || !all_boxes(g, c) || group_extent(md, g, c).is_none_or(|ge| ge.intersects(&e))
                }
                (Some(e), None) if complete_extent => keep_unlocated || !passes_over(g, &e),
                (Some(e), _) => self.group_meets(md, g, &e),
                (None, _) => true,
            })
            .collect();
        // A catalog's reader takes the rows for all of them, so a group is read whole or refused.
        if self.exact || complete_extent {
            for &g in &groups {
                let rows = whole_group(g, md.row_group(g).num_rows(), self.group_rows)?;
                if rows_in(g) != rows {
                    return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
                }
            }
        }
        // Read by address: no more row groups than a read may fetch (an evenly spread part of them,
        // a sample), and the covering's chunks of those asked for together.
        // A row group wholly inside the extent with no null boxes: every row matches,
        // its covering unread. Unknown null counts must be checked in the covering, and the
        // covering's own group extent must also lie inside the extent (native statistics leave out
        // empty geometries, whose placeholder covering bounds may lie outside). With a native box,
        // require no null geometry and that it lies inside as well.
        let inside = |g: usize| match (native, self.covering) {
            (Some(e), Some(c)) => {
                all_boxes(g, c)
                    && group_extent(md, g, c).is_some_and(|ge| contains(&e, &ge))
                    && self.native_box(md, g).is_none_or(|b| column_nulls(md, g, self.geom_col) == Some(0) && b.within(&e))
            }
            _ => true,
        };
        let mut thinned = 1usize;
        // Without native bounds every group may contain view matches. Scan within the budget,
        // or refuse explicitly: thinning groups first could discard all of a nonempty view.
        let unbounded = req.extent.is_some() && native.is_none();
        if checked {
            // Keep/take headers and row masks stay live across all groups.
            // A per-group decode bound and a compressed-byte budget do not bound their sum.
            let headers = groups.len().saturating_mul(std::mem::size_of::<Option<Vec<bool>>>() + std::mem::size_of::<Vec<bool>>());
            let mask_bytes = groups.iter().try_fold(headers as u64, |n, &g| {
                crate::progress::check()?;
                Ok::<_, DataError>(n.saturating_add(rows_in(g) as u64))
            })?;
            if complete_extent {
                let largest = groups.iter().map(|&g| rows_in(g)).max().unwrap_or(0) as u64;
                let covering = largest.saturating_mul(4 * std::mem::size_of::<Option<f64>>() as u64);
                // The extent can have both a covering mask and a take mask per row.
                if mask_bytes.saturating_mul(2).saturating_add(covering) > *feature_budget / 2 {
                    return Err(area_too_large());
                }
            } else if mask_bytes > self.scan_bytes {
                return Err(DataError::Format(format!(
                    "GeoParquet: the unbounded view exceeds the {} byte row-mask budget; choose a view that can be bounded in the file's coordinate system",
                    self.scan_bytes
                )));
            }
            // Every selected group must be scanned before sampling its view matches.
            for &g in groups.iter().filter(|_| unbounded) {
                crate::progress::check()?;
                self.check_scan_bytes(md, g, false)?;
                let declared = u64::try_from(md.row_group(g).num_rows()).unwrap_or(0);
                if declared > self.group_rows as u64 {
                    return Err(DataError::Format(format!(
                        "GeoParquet: row group {g} has {declared} rows, more than the {} read from one: write it again with smaller row groups",
                        self.group_rows
                    )));
                }
                if declared > rows_in(g) as u64 {
                    return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
                }
            }
        }
        let mut covering_bytes = 0u64;
        let remote_budget = std::cell::LazyCell::new(|| crate::memory::planned(32 << 20, remote::READ_BUDGET as usize, 1) as u64);
        if let Some(file) = &self.remote {
            // Far more rows than the read takes: a sample of row groups evenly spread over them
            // (the read samples their rows), so what is fetched stays near what is shown. No more
            // bytes than a read may fetch.
            let rows: u64 = groups.iter().map(|&g| rows_in(g) as u64).sum();
            if rows > (limit as u64).saturating_mul(8) && !groups.is_empty() && !self.exact && !checked {
                thinned = usize::try_from(rows.div_ceil((limit as u64).saturating_mul(4).max(1))).unwrap_or(usize::MAX).max(2);
            }
            // A read without native bounds never fetches the covering columns.
            let cols: Vec<usize> = if native.is_some() { self.covering.map(|c| c.to_vec()).unwrap_or_default() } else { Vec::new() };
            if !complete_extent {
                // A leaf two fields read (`names` and `names.primary`) is fetched once.
                let mut all: Vec<usize> = cols.iter().copied().chain([self.geom_col]).chain(self.field_leaves()).collect();
                all.sort_unstable();
                all.dedup();
                let cost = groups.iter().step_by(thinned).map(|&g| chunks_size(md, g, &all)).fold(0, u64::saturating_add);
                if cost > remote::READ_BUDGET {
                    if unbounded {
                        return Err(remote::view_budget());
                    }
                    if self.exact {
                        return Err(DataError::Format(format!(
                            "GeoParquet: the extent needs {} MB of the file, more than one read takes",
                            cost >> 20
                        )));
                    }
                    thinned = thinned.saturating_mul(usize::try_from(cost.div_ceil(remote::READ_BUDGET)).unwrap_or(usize::MAX).max(2));
                }
            }
            if thinned > 1 {
                groups = groups.into_iter().step_by(thinned).collect();
            }
            let edge: Vec<usize> = groups.iter().copied().filter(|&g| !inside(g)).collect();
            if complete_extent {
                covering_bytes = edge.iter().map(|&g| chunks_size(md, g, &cols)).fold(0, u64::saturating_add);
                if covering_bytes > *remote_budget {
                    return Err(area_too_large());
                }
            }
            if native.is_some() && !want_chunks(file, md, &edge, &cols)? {
                return Err(remote::need());
            }
        }

        // Which rows of those groups match: with a covering and an extent, exactly the rows whose
        // bounding box meets it (read from the covering alone); otherwise all of them.
        let mut keep: Vec<Option<Vec<bool>>> = Vec::with_capacity(groups.len());
        for &g in &groups {
            if complete_extent {
                crate::progress::check()?;
            }
            keep.push(match (native, self.covering) {
                (Some(_), Some(_)) if inside(g) => None,
                (Some(e), Some(c)) => Some(self.covered_rows(md, g, &e, c, complete_extent)?),
                _ => None,
            });
        }
        let matched: u64 =
            groups.iter().zip(&keep).map(|(&g, k)| k.as_ref().map(|k| k.iter().filter(|&&b| b).count()).unwrap_or(rows_in(g)) as u64).sum();
        // Without a covering, or with nullable inferred bounds, test geometry before sampling
        // for the whole request. Otherwise the match count is known, and every `step`-th is read.
        // An extent the file's system couldn't bound (`native` is `None`) is tested on every row.
        // So is one whose native rectangle differs from the extent (a projected file): it holds
        // places the extent doesn't, so the covering alone doesn't say which rows match, and
        // their attributes aren't read (and charged) before the geometry has.
        // A box the asker gave in the file's own system is the one `place` tests too, so the
        // covering is as exact for it as for any native box.
        let exact = self.reproject.own_box(req).is_some();
        let late = complete_extent
            || req.extent.is_some()
                && (native.is_none() || (native != req.extent && !exact) || groups.iter().any(|&g| self.needs_geometry_filter(md, g)));
        let mut sample = if late { Sampler::new(limit) } else { Sampler::with_total(limit, matched) };
        // The rows of each group the sample takes, decided before anything else is read.
        let takes: Vec<Vec<bool>> = groups
            .iter()
            .zip(&keep)
            .map(|(&g, k)| {
                (0..rows_in(g)).map(|r| k.as_ref().is_none_or(|k| k.get(r).copied().unwrap_or(false)) && (late || sample.wants())).collect()
            })
            .collect();
        // Read by address: the geometry and field chunks of the groups any row is taken from.
        if let Some(file) = &self.remote {
            let mut cols: Vec<usize> = [self.geom_col].into_iter().chain(self.field_leaves()).collect();
            cols.sort_unstable();
            cols.dedup();
            let used: Vec<usize> = groups.iter().zip(&takes).filter(|(_, t)| t.iter().any(|&t| t)).map(|(&g, _)| g).collect();
            if complete_extent && used.iter().map(|&g| chunks_size(md, g, &cols)).fold(covering_bytes, u64::saturating_add) > *remote_budget
            {
                return Err(area_too_large());
            }
            if !want_chunks(file, md, &used, &cols)? {
                return Err(remote::need());
            }
        }
        let mut skipped = 0;
        // The null geometries of the groups a complete read passed over by their statistics.
        let passed_over: Vec<usize> = match native {
            Some(e) if complete_extent && self.covering.is_none() && !keep_unlocated => {
                (0..md.num_row_groups()).filter(|&g| passes_over(g, &e)).collect()
            }
            _ => Vec::new(),
        };
        // A footer's null count is taken at most as the group's rows, which it can't exceed.
        let mut unlocated: usize = passed_over
            .iter()
            .filter_map(|&g| column_nulls(md, g, self.geom_col).map(|n| n.min(u64::try_from(md.row_group(g).num_rows()).unwrap_or(0))))
            .fold(0u64, u64::saturating_add)
            .try_into()
            .unwrap_or(usize::MAX);
        let mut notes = crate::loss::Notes::default();
        // What the features lost: by id for those a late sample holds, as it may leave some out
        // again. Summed otherwise: a complete read keeps every one, and a sample whose matches were
        // counted first (`takes`) has a step that fits them, so it never thins.
        let by_id = late && !complete_extent;
        let mut lost = Lost::default();
        let mut lost_by: Vec<(u64, super::OneLoss)> = Vec::new();
        let lost_held = std::cell::Cell::new(0u64);
        let mut starts = Vec::with_capacity(md.num_row_groups());
        let mut first_row = 0u64;
        // From the declared row counts, not the capped ones, so ids stay put whatever is read.
        for g in 0..md.num_row_groups() {
            starts.push(first_row);
            first_row = first_row.saturating_add(u64::try_from(md.row_group(g).num_rows()).unwrap_or(0));
        }
        let piecewise = pieces.is_some() && complete_extent;
        if checked {
            let total = usize::try_from(matched).unwrap_or(0);
            crate::progress::begin(if piecewise { total.saturating_mul(2) } else { total });
        }
        let mut pending_progress = 0usize;
        // What the features kept hold, across every group: the per-group budget bounds one
        // group's decode, this the rows the sample keeps until the read returns. Charged as rows
        // are kept, and counted again over what the sample still holds when it has thinned (a
        // pass over its rows that thinning has just made anyway). Within twice the budget: a row
        // kept holds its slots and string capacity besides the values the budget counts. What a
        // sample's features lost counts too (`lost_held`).
        let held = std::cell::Cell::new(0u64);
        let held_limit = if complete_extent { (*feature_budget / 2).min(decoded.saturating_mul(2)) } else { decoded.saturating_mul(2) };
        let charge = |items: &Vec<Feature>, added: u64, thinned: bool, g: usize| -> Result<()> {
            let bytes =
                if thinned { items.iter().map(|f| super::memory::feature_bytes(f) as u64).sum() } else { held.get().saturating_add(added) };
            held.set(bytes);
            let bytes = if complete_extent {
                bytes.saturating_add(items.capacity().saturating_mul(std::mem::size_of::<Feature>()) as u64)
            } else {
                bytes.saturating_add(lost_held.get())
            };
            if bytes > held_limit {
                if complete_extent {
                    return Err(area_too_large());
                }
                return Err(DataError::Format(format!(
                    "GeoParquet: the features kept up to row group {g} hold {bytes} bytes, more than the {held_limit} bytes a read keeps (twice the decoded-column budget): choose a smaller view or a lower limit"
                )));
            }
            Ok(())
        };
        // `items` is what the sample holds now, in id order: once it has thinned, the losses of
        // those it left out go with them, so no more are held than features.
        let mut note_lost = |own: Lost, id: u64, items: &[Feature], thinned: bool| {
            if own != Lost::default() {
                if by_id {
                    lost_by.extend(own.each().map(|loss| (id, loss)));
                } else {
                    lost.add(&own);
                }
            }
            if thinned {
                lost_by.retain(|(id, _)| items.binary_search_by_key(id, |f| f.id).is_ok());
            }
            lost_held.set(std::mem::size_of_val(lost_by.as_slice()) as u64);
        };
        for (&g, take) in groups.iter().zip(&takes) {
            if checked {
                crate::progress::check()?;
            }
            // A piece ends between row groups, its features in the order they were read, at its
            // bytes or half what the features read may hold (`held_limit`), whichever is less. Row
            // slots count too, so a Point layer with no attributes still emits pieces.
            let held_bytes = held.get().saturating_add(sample.items.capacity().saturating_mul(std::mem::size_of::<Feature>()) as u64);
            if let Some((bytes, visit)) = pieces.as_mut()
                && complete_extent
                && !sample.items.is_empty()
                && held_bytes >= (*bytes as u64).min(held_limit / 2)
            {
                visit(std::mem::take(&mut sample.items))?;
                held.set(0);
                if checked && pending_progress > 0 {
                    crate::progress::step(std::mem::take(&mut pending_progress))?;
                }
            }
            if !take.iter().any(|&t| t) {
                continue;
            }
            if unbounded {
                self.check_scan_bytes(md, g, true)?;
            }
            let rg = self.reader.get_row_group(g).map_err(err)?;
            let by_read_budget = complete_extent && *feature_budget / 2 < *decoded;
            let mut budget = Budget::new(if by_read_budget { *feature_budget / 2 } else { *decoded }, g);
            if by_read_budget {
                budget.over_read_budget = Some(&area_too_large);
            }
            let geoms = read_bytes(rg.as_ref(), self.geom_col, take, &budget).map_err(|e| budget.page_refusal(e))?;
            if self.exact {
                let curved = self.info.notes.iter().find(|n| n.loss == Some(crate::loss::LossCode::ApproximatedCurve));
                for geometry in geoms.iter().flatten().filter_map(|b| wkb::decode(b)) {
                    if self.reproject.t.is_none() && geometry.extent().beyond_lonlat() {
                        return Err(DataError::Format(format!(
                            "GeoParquet: row group {g} has coordinates that are not longitude/latitude"
                        )));
                    }
                    // Before the extent is tested, which a straight edge may miss and a curved one meet.
                    if let Some(note) = curved
                        && !matches!(geometry, crate::Geometry::Point(_) | crate::Geometry::MultiPoint(_))
                    {
                        return Err(DataError::Format(format!("GeoParquet: {}", note.as_str())));
                    }
                }
            }
            let base = starts.get(g).copied().unwrap_or(0);
            let wanted = take.iter().filter(|&&t| t).count();
            let drops = |k: usize, f: &Feature| {
                f.geometry.as_ref().zip(geoms.get(k).and_then(|b| b.as_deref())).is_some_and(|(g, b)| wkb::drops_members(b, g))
            };
            if late {
                // The geometry test and the sampler choose the rows first; only their attributes
                // are decoded, and so charged.
                if geoms.len() != wanted {
                    return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
                }
                // A query needs the candidates' attributes before the match count, one bounded
                // row group at a time. Only the selected rows keep their values.
                let query_attrs = if filter.is_some() {
                    let slots = wanted
                        .saturating_mul(self.field_cols.len())
                        .saturating_mul(std::mem::size_of::<Value>() + 1)
                        .saturating_add(self.field_cols.len().saturating_mul(std::mem::size_of::<ColumnValues>()));
                    budget.charge(slots, "query attribute storage")?;
                    // Each field as a read without a query decodes it: a nested column whole, as JSON text.
                    let cols = self.fields_values(rg.as_ref(), take, &budget).map_err(|e| budget.page_refusal(e))?;
                    if cols.iter().any(|c| c.values.len() != wanted) {
                        return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
                    }
                    Some(cols)
                } else {
                    None
                };
                let mut thinned = false;
                let mut geometry_bytes = 0u64;
                for (k, (r, _)) in take.iter().enumerate().filter(|(_, t)| **t).enumerate() {
                    if checked {
                        crate::progress::step(1)?;
                        if piecewise {
                            pending_progress = pending_progress.saturating_add(1);
                        }
                    }
                    let area = complete_extent && !keep_unlocated;
                    let stored = geoms.get(k).and_then(|b| b.as_deref());
                    let geometry = match stored {
                        Some(bytes) => {
                            let decoded = if area { wkb::decode_with_empty(bytes) } else { wkb::decode(bytes).map(Some) };
                            match decoded {
                                Some(Some(g)) => {
                                    let Some(geometry) = self.reproject.place(g, req) else {
                                        skipped += 1;
                                        continue;
                                    };
                                    Some(geometry)
                                }
                                Some(None) => None,
                                None => {
                                    skipped += 1;
                                    continue;
                                }
                            }
                        }
                        None => None,
                    };
                    if area && geometry.as_ref().is_none_or(|g| g.geometry.coord_count() == 0) {
                        unlocated = unlocated.saturating_add(1);
                        continue;
                    }
                    let matches = geometry
                        .as_ref()
                        .map_or(keep_unlocated || req.extent.is_none(), |g| g.inside || keep_unlocated && g.geometry.coord_count() == 0);
                    if !matches {
                        continue;
                    }
                    let id = base.saturating_add(r as u64 + 1);
                    let (mut unread, mut rounded) = (Vec::new(), Vec::new());
                    let attrs = query_attrs.as_ref().map_or_else(Vec::new, |attrs| {
                        attrs.iter().enumerate().map(|(field, col)| col.value(k, field, &mut unread, &mut rounded)).collect()
                    });
                    let (geometry, infinite) = shape(geometry.map(|p| p.geometry), stored)?;
                    let feature = Feature::with_shape(id, geometry, attrs);
                    if filter.is_some_and(|query| !query.matches(&feature)) || !sample.wants() {
                        continue;
                    }
                    if complete_extent && sample.items.len() == limit {
                        return Err(DataError::Format(format!(
                            "GeoParquet: the requested area exceeds the {limit} {}; use a smaller {smaller}",
                            super::FEATURE_READ_LIMIT
                        )));
                    }
                    if complete_extent {
                        geometry_bytes = geometry_bytes.saturating_add(super::memory::feature_bytes(&feature) as u64);
                        let slots = (sample.items.len() + 1).saturating_mul(2 * std::mem::size_of::<Feature>()) as u64;
                        if held.get().saturating_add(geometry_bytes).saturating_add(slots) > held_limit {
                            return Err(area_too_large());
                        }
                    }
                    let before = sample.items.len();
                    let mut own = Lost { unread_dates: unread, rounded_dates: rounded, ..Lost::default() };
                    own.geometry(GeometryLost { part: drops(k, &feature), infinite, ..GeometryLost::default() });
                    sample.keep(feature);
                    let thins = sample.items.len() <= before;
                    note_lost(own, id, &sample.items, thins);
                    thinned |= thins;
                }
                if query_attrs.is_some() {
                    charge(&sample.items, geometry_bytes, thinned, g)?;
                    continue;
                }
                // The rows of this group the sample still holds, in order (it may have dropped some).
                let (chosen, mine) = rows_held(&sample.items, |f| f.id, base, take.len());
                if mine.is_empty() {
                    charge(&sample.items, 0, thinned, g)?;
                    continue;
                }
                // A cancel during the last geometry step is heard as a cancel, not as the budget
                // the attribute pass would refuse.
                if checked {
                    crate::progress::check()?;
                }
                if complete_extent {
                    // The columns and the row values coexist during conversion. Allow space
                    // for both sets of values, date flags and the column headers before decoding.
                    let fields = self.field_cols.len();
                    let slots = mine
                        .len()
                        .saturating_mul(fields)
                        .saturating_mul(2 * (std::mem::size_of::<Value>() + 1))
                        .saturating_add(fields.saturating_mul(std::mem::size_of::<ColumnValues>()));
                    let held_rows = sample.items.capacity().saturating_mul(std::mem::size_of::<Feature>()) as u64;
                    let reserved = held.get().saturating_add(geometry_bytes).saturating_add(held_rows).saturating_add(slots as u64);
                    let remaining = held_limit.checked_sub(reserved).ok_or_else(area_too_large)?;
                    budget.charge(slots, "attribute storage").map_err(|e| {
                        if by_read_budget {
                            return e;
                        }
                        DataError::Format(format!(
                            "GeoParquet: attribute storage exceeds the decoded-column budget in row group {g}; use a smaller {smaller}"
                        ))
                    })?;
                    // Decoded text and its row copies are live together. Bound the text as it is
                    // decoded using what earlier groups and fixed storage have left of the cap.
                    budget.left.set(budget.left.get().min(remaining / 2));
                }
                let attrs: Vec<ColumnValues> = self.fields_values(rg.as_ref(), &chosen, &budget).map_err(|e| budget.page_refusal(e))?;
                if attrs.iter().any(|a| a.values.len() != mine.len()) {
                    return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
                }
                let mut added = 0u64;
                for (n, &i) in mine.iter().enumerate() {
                    if let Some(f) = sample.items.get_mut(i) {
                        let mut own = Lost::default();
                        f.attrs = attrs
                            .iter()
                            .enumerate()
                            .map(|(field, col)| col.value(n, field, &mut own.unread_dates, &mut own.rounded_dates))
                            .collect();
                        note_lost(own, f.id, &[], false);
                        added = added.saturating_add(super::memory::feature_bytes(f) as u64);
                    }
                }
                charge(&sample.items, added, thinned, g)?;
                continue;
            }
            let attrs: Vec<ColumnValues> = self.fields_values(rg.as_ref(), take, &budget).map_err(|e| budget.page_refusal(e))?;
            // A column shorter than its row group (a truncated or corrupt file) would pair values
            // with the wrong rows: refuse it.
            if geoms.len() != wanted || attrs.iter().any(|a| a.values.len() != wanted) {
                return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
            }
            // The columns hold the taken rows only, in order: the k-th is row `r`.
            for (k, (r, _)) in take.iter().enumerate().filter(|(_, t)| **t).enumerate() {
                if unbounded {
                    crate::progress::step(1)?;
                }
                // Null geometry is valid; malformed non-null WKB is skipped and counted.
                let stored = geoms.get(k).and_then(|b| b.as_deref());
                let geometry = match stored {
                    Some(bytes) => {
                        let Some(geometry) = wkb::decode(bytes).and_then(|g| self.reproject.place(g, req)) else {
                            skipped += 1;
                            continue;
                        };
                        Some(geometry)
                    }
                    None => None,
                };
                let matches_extent = geometry.as_ref().map_or(req.extent.is_none(), |g| g.inside);
                if !matches_extent {
                    continue;
                }
                let (geometry, infinite) = shape(geometry.map(|p| p.geometry), stored)?;
                let mut own = Lost::default();
                let values = attrs
                    .iter()
                    .enumerate()
                    .map(|(field, col)| col.value(k, field, &mut own.unread_dates, &mut own.rounded_dates))
                    .collect();
                let feature = Feature::with_shape(base.saturating_add(r as u64 + 1), geometry, values);
                let (added, before) = (super::memory::feature_bytes(&feature) as u64, sample.items.len());
                own.geometry(GeometryLost { part: drops(k, &feature), infinite, ..GeometryLost::default() });
                note_lost(own, feature.id, &[], false);
                sample.keep(feature);
                charge(&sample.items, added, sample.items.len() <= before, g)?;
            }
        }
        let matched = (if late { sample.seen() } else { matched }).saturating_mul(thinned as u64);
        notes.extend(super::unlocated_area_note(unlocated));
        if !passed_over.is_empty() {
            let groups = match passed_over.len() {
                1 => "1 row group outside the area was".to_string(),
                n => format!("{n} row groups outside the area were"),
            };
            notes.push(crate::loss::Note::plain(format!(
                "{groups} passed over by their statistics, which don't say whether they hold empty geometries: any there aren't counted among the features left out"
            )));
        }
        // Only the losses of features the sample still holds are left.
        debug_assert!(lost_by.iter().all(|(id, _)| sample.items.binary_search_by_key(id, |f| f.id).is_ok()));
        lost_by.into_iter().for_each(|(_, loss)| lost.add_one(loss));
        let complete = sample.complete() && thinned == 1;
        let features = match pieces {
            Some((_, visit)) if complete_extent => {
                if !sample.items.is_empty() {
                    visit(sample.items)?;
                }
                if checked && pending_progress > 0 {
                    crate::progress::step(std::mem::take(&mut pending_progress))?;
                }
                Vec::new()
            }
            _ => sample.items,
        };
        let mut out = Batch { matched, complete, skipped, features, notes, ..Batch::default() };
        lost.say(&mut out);
        Ok(out)
    }

    /// A row group at a time, in file order: the features, ids and skipped rows of a complete
    /// read of the same extent. The taken rows of one row group are decoded together before
    /// they are chunked, so the peak is a row group's columns plus a chunk. Null geometry is
    /// retained without an extent filter, keeping its row and attributes in whole exports.
    /// Checks Cancel between groups and scanned rows; each group's column decoding finishes
    /// before the next check. An unbounded view also checks the decoded-column budget first.
    fn visit_file_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        self.attribute();
        let chunks = super::chunk_memory::Chunker::new(bytes, visit)?;
        self.visit_rows(extent, super::chunk_memory::ReadRows::Chunks(chunks), None)
    }
}

impl ParquetSource {
    /// With `only`, the rows hold just the fields at those places (in [`SourceInfo::fields`]) and
    /// no geometry, and only their columns and the geometry's are read; the same rows are read and
    /// left out.
    fn visit_rows(&self, extent: Option<Extent>, sink: super::chunk_memory::ReadRows<'_>, only: Option<&[usize]>) -> Result<Batch> {
        self.visit_rows_on(crate::threads::max(), extent, sink, only)
    }

    /// As [`Self::visit_rows`], decoding WKB chunks on at most `threads` threads.
    fn visit_rows_on(
        &self,
        threads: usize,
        extent: Option<Extent>,
        mut sink: super::chunk_memory::ReadRows<'_>,
        only: Option<&[usize]>,
    ) -> Result<Batch> {
        let decoded = std::cell::LazyCell::new(|| self.decoded_limit());
        if self.remote.is_some() {
            return Err(DataError::Unsupported("a whole GeoParquet by its web address read a chunk at a time".into()));
        }
        let req = Request { extent, limit: usize::MAX, own: None };
        let md = self.reader.metadata();
        let native = extent.and_then(|e| self.reproject.extent_from_lonlat(&e));
        let mut out = Batch { complete: true, ..Batch::default() };
        // Features that kept only some of their parts.
        let mut part_kept = 0usize;
        use crate::columns::CellBytes;
        use crate::memory::allocation_block as block;

        let all: Vec<usize>;
        let fields = match only {
            Some(keep) => keep,
            None => {
                all = (0..self.field_cols.len()).collect();
                &all
            }
        };
        let width = fields.len();
        let counts = sink.reserve_counts(width, [&mut out.unread_dates, &mut out.rounded_dates], 0)?;
        let workspace = sink.workspace_check();

        let mut base = 0u64;
        #[cfg(not(target_arch = "wasm32"))]
        self.stored.clear();
        crate::progress::begin(usize::try_from(md.file_metadata().num_rows()).unwrap_or(0));
        for g in 0..md.num_row_groups() {
            crate::progress::check()?;
            // From the declared row counts, as a read numbers them.
            let start = base;
            let declared = u64::try_from(md.row_group(g).num_rows()).unwrap_or(0);
            base = base.saturating_add(declared);
            if let Some(e) = native
                && !self.group_meets(md, g, &e)
            {
                continue;
            }
            let area = match (native, self.covering) {
                (Some(e), Some(c)) => Some((e, c, group_extent(md, g, c))),
                _ => None,
            };
            // A read takes at most `MAX_GROUP_ROWS` of a row group, and no more than its geometry
            // column holds. A traversal promises every row, so a group it can't read whole is an
            // error, not a quietly shorter export; it is refused before this group is read.
            if extent.is_some() && native.is_none() {
                self.check_scan_bytes(md, g, true)?;
            }
            let readable = self.rows_in(md, g);
            if declared > self.group_rows as u64 {
                return Err(DataError::Format(format!(
                    "GeoParquet: row group {g} has {declared} rows, more than the {} read from one: write it again with smaller row groups",
                    self.group_rows
                )));
            }
            if declared > readable as u64 {
                return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
            }
            let group_scratch = if workspace.is_some() {
                let field_slots = block(readable.saturating_mul(size_of::<Value>())).saturating_add(3usize.saturating_mul(block(readable)));
                let columns = block(width.saturating_mul(size_of::<ColumnValues>())).saturating_add(width.saturating_mul(field_slots));
                let geoms = block(readable.saturating_mul(size_of::<Option<Vec<u8>>>()));
                // A column reader may still reference its pages while converting their values.
                // Only one reader is live at a time. Include its encoded and decompressed
                // buffers, one temporary value array, and the read batch's levels and values.
                let pages = [self.geom_col]
                    .into_iter()
                    .chain(self.field_leaves_of(fields))
                    .filter_map(|i| md.row_group(g).columns().get(i))
                    .map(|col| {
                        let size = |bytes| usize::try_from(bytes).unwrap_or(usize::MAX);
                        size(col.compressed_size()).saturating_add(size(col.uncompressed_size())).saturating_mul(2)
                    })
                    .max()
                    .unwrap_or(0);
                let temporary = block(readable.saturating_mul(size_of::<Option<ByteArray>>()))
                    .saturating_add(block(readable.min(BATCH).saturating_mul(4 * size_of::<Option<ByteArray>>())))
                    .saturating_add(block(pages));
                counts.saturating_add(block(readable)).saturating_add(columns).saturating_add(geoms).saturating_add(temporary)
            } else {
                0
            };
            sink.check_workspace(group_scratch)?;
            let take = match area {
                Some((e, c, ge)) if !ge.is_some_and(|ge| contains(&e, &ge)) => self.covered_rows(md, g, &e, c, false)?,
                _ => vec![true; readable],
            };
            if !take.iter().any(|&t| t) {
                continue;
            }
            let rg = self.reader.get_row_group(g).map_err(err)?;
            let check_decode = |bytes: usize| {
                // A value may still occupy its decoder's bytes as its owned text is built,
                // including a resize while replacing invalid UTF-8.
                workspace.map_or(Ok(()), |check| check(group_scratch.saturating_add(bytes.saturating_mul(4))))
            };
            let mut budget = Budget::new(*decoded, g);
            if workspace.is_some() {
                budget.check = Some(&check_decode);
            }
            let mut geoms = read_bytes(rg.as_ref(), self.geom_col, &take, &budget)?;
            let wanted = take.iter().filter(|&&t| t).count();
            if extent.is_some() {
                // The geometry test chooses the rows first; only their attributes are decoded, and
                // so charged.
                if geoms.len() != wanted {
                    return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
                }
                let mut chosen = vec![false; take.len()];
                let mut found = Vec::new();
                for (k, (r, _)) in take.iter().enumerate().filter(|(_, t)| **t).enumerate() {
                    crate::progress::step(1)?;
                    let stored = geoms.get(k).and_then(|b| b.as_deref());
                    let geometry = match stored {
                        Some(bytes) => {
                            let Some(geometry) = wkb::decode(bytes).and_then(|geom| self.reproject.place(geom, &req)) else {
                                out.skipped += 1;
                                continue;
                            };
                            part_kept += usize::from(geometry.inside && wkb::drops_members(bytes, &geometry.geometry));
                            Some(geometry)
                        }
                        None => None,
                    };
                    if !geometry.as_ref().map_or(req.extent.is_none(), |g| g.inside) {
                        continue;
                    }
                    if let Some(c) = chosen.get_mut(r) {
                        *c = true;
                    }
                    let (geometry, infinite) = shape(geometry.map(|p| p.geometry), stored)?;
                    out.notes.count_infinite_zm(infinite.into());
                    found.push((r, geometry));
                }
                if found.is_empty() {
                    continue;
                }
                // The last row's step passed before it was counted as cancelled; Cancel comes before
                // attributes whose decoding might be refused.
                crate::progress::check()?;
                let attrs: Vec<ColumnValues> =
                    fields.iter().map(|&k| self.field_values(rg.as_ref(), k, &chosen, &budget)).collect::<Result<_>>()?;
                if attrs.iter().any(|a| a.values.len() != found.len()) {
                    return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
                }
                // The rows found keep the geometry the first pass placed; none is decoded or placed again.
                for (n, (r, geometry)) in found.into_iter().enumerate() {
                    crate::progress::check()?;
                    let values = attrs
                        .iter()
                        .enumerate()
                        .map(|(field, col)| col.value(n, field, &mut out.unread_dates, &mut out.rounded_dates))
                        .collect();
                    out.matched += 1;
                    sink.push(Feature::with_shape(start.saturating_add(r as u64 + 1), geometry, values), || 0)?;
                }
                continue;
            }
            let mut attrs = Vec::new();
            attrs.try_reserve_exact(width).map_err(|_| DataError::Format("not enough memory for the Parquet columns".into()))?;
            for &k in fields {
                attrs.push(self.field_values(rg.as_ref(), k, &take, &budget)?);
            }
            if geoms.len() != wanted || attrs.iter().any(|a| a.values.len() != wanted) {
                return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
            }
            let mut decoder = workspace.map_or(0, |_| whole_group_bytes(&take, &geoms, &attrs).saturating_add(counts));
            let slots = block(width.saturating_mul(size_of::<Value>()));
            let keep_geom = only.is_none();
            let splitting = sink.split().is_some();
            // Decode WKB geometries in parallel chunks on desktop when there are enough rows,
            // checking both `memory::thread_scratch` and any whole-read workspace budget for each
            // chunk and falling back to sequential decoding if a chunk's upper bound exceeds either.
            #[cfg(not(target_arch = "wasm32"))]
            const WKB_CHUNK: usize = 4096;
            #[cfg(not(target_arch = "wasm32"))]
            let use_parallel = threads > 1 && wanted >= WKB_CHUNK;
            #[cfg(target_arch = "wasm32")]
            let use_parallel = {
                let _ = threads;
                false
            };

            if use_parallel {
                #[cfg(not(target_arch = "wasm32"))]
                {
                    let mut k = 0;
                    while k < wanted {
                        let end = (k + WKB_CHUNK).min(wanted);
                        let chunk_len = end - k;
                        let chunk_geoms = geoms.get_mut(k..end).unwrap_or_default();
                        let chunk_bound: usize =
                            chunk_geoms.iter().flatten().map(|b| wkb::shape_workspace_bound(b)).fold(0usize, usize::saturating_add);
                        let fits_chunk = chunk_bound <= crate::memory::thread_scratch()
                            && workspace.is_none_or(|check| check(decoder.saturating_add(chunk_bound.saturating_mul(2))).is_ok());
                        if fits_chunk {
                            let workers = threads.min(chunk_len.div_ceil(512)).max(1);
                            let slice_len = chunk_len.div_ceil(workers);
                            let n_tasks = chunk_len.div_ceil(slice_len);
                            let decoded_chunks = on_threads(n_tasks, workers, &|t| {
                                let lo = t.saturating_mul(slice_len);
                                let hi = (lo + slice_len).min(chunk_len);
                                let mut results = Vec::with_capacity(hi - lo);
                                for j in lo..hi {
                                    if (j - lo) & 63 == 0 {
                                        crate::progress::check()?;
                                    }
                                    let Some(encoded) = chunk_geoms.get(j).and_then(|o| o.as_deref()) else {
                                        results.push(Ok((None, false, false, false)));
                                        continue;
                                    };
                                    let decoded = wkb::decode(encoded).and_then(|geom| self.reproject.place(geom, &req));
                                    let part = decoded.as_ref().is_some_and(|g| wkb::drops_members(encoded, &g.geometry));
                                    if let Some(g) = &decoded {
                                        self.stored.count(encoded, &g.geometry);
                                    }
                                    let Some(placed) = decoded else {
                                        results.push(Err(true));
                                        continue;
                                    };
                                    if !placed.inside {
                                        results.push(Err(false));
                                        continue;
                                    }
                                    let (kept, infinite) = shape(keep_geom.then_some(placed.geometry), Some(encoded))?;
                                    results.push(Ok((kept, part, infinite, part && splitting)));
                                }
                                Ok(results)
                            })?;
                            let mut pending_shapes: usize = if workspace.is_some() {
                                decoded_chunks
                                    .iter()
                                    .flatten()
                                    .filter_map(|item| item.as_ref().ok())
                                    .map(|(geom, ..)| geom.heap_bytes(&block))
                                    .fold(0usize, usize::saturating_add)
                            } else {
                                0
                            };
                            for (offset, item) in decoded_chunks.into_iter().flatten().enumerate() {
                                let idx = k + offset;
                                crate::progress::step(1)?;
                                let raw = chunk_geoms.get_mut(offset).and_then(Option::take);
                                if workspace.is_some()
                                    && let Some(ref b) = raw
                                {
                                    decoder = decoder.saturating_sub(block(b.capacity()));
                                }
                                let (geometry, part, infinite, keep_lossy) = match item {
                                    Ok(v) => v,
                                    Err(skipped) => {
                                        if skipped {
                                            out.skipped += 1;
                                        }
                                        continue;
                                    }
                                };
                                let geom_bytes = if workspace.is_some() { geometry.heap_bytes(&block) } else { 0 };
                                pending_shapes = pending_shapes.saturating_sub(geom_bytes);
                                out.notes.count_infinite_zm(infinite.into());
                                let lossy = if keep_lossy { raw } else { None };
                                if let Some(check) = workspace {
                                    let encoded_sz = lossy.as_ref().map_or(0, |b| block(b.capacity()));
                                    check(
                                        decoder
                                            .saturating_add(pending_shapes)
                                            .saturating_add(encoded_sz)
                                            .saturating_add(slots)
                                            .saturating_add(geom_bytes),
                                    )?;
                                }
                                let mut values = Vec::new();
                                values
                                    .try_reserve_exact(width)
                                    .map_err(|_| DataError::Format("not enough memory for a Parquet row".into()))?;
                                for (field, col) in attrs.iter_mut().enumerate() {
                                    col.note(idx, field, &mut out.unread_dates, &mut out.rounded_dates);
                                    let cell = col.values.get_mut(idx).map(std::mem::take).unwrap_or_default();
                                    if workspace.is_some() {
                                        decoder = decoder.saturating_sub(cell.heap_bytes(&block));
                                    }
                                    values.push(cell);
                                }
                                let feature = Feature::with_shape(start.saturating_add(idx as u64 + 1), geometry, values);
                                out.matched += 1;
                                let row_decoder = decoder
                                    .saturating_add(pending_shapes)
                                    .saturating_add(lossy.as_ref().map_or(0, |b| block(b.capacity())));
                                part_kept +=
                                    usize::from(super::split::push(&mut sink, feature, part, lossy.as_deref(), row_decoder, true)?);
                            }
                            k = end;
                            continue;
                        }
                        // Fallback: row-by-row for a chunk whose upper bound exceeds workspace or thread scratch.
                        for idx in k..end {
                            crate::progress::step(1)?;
                            let (mut part, mut lossy) = (false, None);
                            let geometry = if let Some(encoded) = geoms.get_mut(idx).and_then(Option::take) {
                                if let Some(check) = workspace {
                                    if check(decoder.saturating_add(wkb::shape_workspace_bound(&encoded))).is_err() {
                                        check(decoder.saturating_add(wkb::shape_workspace(&encoded)))?;
                                    }
                                    decoder = decoder.saturating_sub(block(encoded.capacity()));
                                }
                                let decoded = wkb::decode(&encoded).and_then(|geom| self.reproject.place(geom, &req));
                                part = decoded.as_ref().is_some_and(|g| wkb::drops_members(&encoded, &g.geometry));
                                if let Some(g) = &decoded {
                                    self.stored.count(&encoded, &g.geometry);
                                }
                                let Some(placed) = decoded else {
                                    out.skipped += 1;
                                    continue;
                                };
                                if !placed.inside {
                                    continue;
                                }
                                let (kept, infinite) = shape(keep_geom.then_some(placed.geometry), Some(&encoded))?;
                                out.notes.count_infinite_zm(infinite.into());
                                lossy = (part && splitting).then_some(encoded);
                                kept
                            } else {
                                None
                            };
                            if let Some(check) = workspace {
                                let encoded_sz = lossy.as_ref().map_or(0, |b| block(b.capacity()));
                                check(
                                    decoder.saturating_add(encoded_sz).saturating_add(slots).saturating_add(geometry.heap_bytes(&block)),
                                )?;
                            }
                            let mut values = Vec::new();
                            values.try_reserve_exact(width).map_err(|_| DataError::Format("not enough memory for a Parquet row".into()))?;
                            for (field, col) in attrs.iter_mut().enumerate() {
                                col.note(idx, field, &mut out.unread_dates, &mut out.rounded_dates);
                                let cell = col.values.get_mut(idx).map(std::mem::take).unwrap_or_default();
                                if workspace.is_some() {
                                    decoder = decoder.saturating_sub(cell.heap_bytes(&block));
                                }
                                values.push(cell);
                            }
                            let feature = Feature::with_shape(start.saturating_add(idx as u64 + 1), geometry, values);
                            out.matched += 1;
                            let row_decoder = decoder.saturating_add(lossy.as_ref().map_or(0, |b| block(b.capacity())));
                            part_kept += usize::from(super::split::push(&mut sink, feature, part, lossy.as_deref(), row_decoder, true)?);
                        }
                        k = end;
                    }
                }
            } else {
                for k in 0..wanted {
                    crate::progress::step(1)?;
                    // The stored geometry of a feature that kept only some of its parts.
                    let (mut part, mut lossy) = (false, None);
                    let geometry = if let Some(encoded) = geoms.get_mut(k).and_then(Option::take) {
                        if let Some(check) = workspace {
                            #[cfg(not(target_arch = "wasm32"))]
                            if check(decoder.saturating_add(wkb::shape_workspace_bound(&encoded))).is_err() {
                                check(decoder.saturating_add(wkb::shape_workspace(&encoded)))?;
                            }
                            #[cfg(target_arch = "wasm32")]
                            check(decoder.saturating_add(wkb::shape_workspace(&encoded)))?;
                            decoder = decoder.saturating_sub(block(encoded.capacity()));
                        }
                        let decoded = wkb::decode(&encoded).and_then(|geom| self.reproject.place(geom, &req));
                        part = decoded.as_ref().is_some_and(|g| wkb::drops_members(&encoded, &g.geometry));
                        #[cfg(not(target_arch = "wasm32"))]
                        if let Some(g) = &decoded {
                            self.stored.count(&encoded, &g.geometry);
                        }
                        let Some(placed) = decoded else {
                            out.skipped += 1;
                            continue;
                        };
                        if !placed.inside {
                            continue;
                        }
                        // A read of some fields keeps none.
                        let (kept, infinite) = shape(keep_geom.then_some(placed.geometry), Some(&encoded))?;
                        out.notes.count_infinite_zm(infinite.into());
                        // Kept only for a read that takes the other types too.
                        lossy = (part && splitting).then_some(encoded);
                        kept
                    } else {
                        None
                    };
                    if let Some(check) = workspace {
                        let encoded = lossy.as_ref().map_or(0, |b| block(b.capacity()));
                        check(decoder.saturating_add(encoded).saturating_add(slots).saturating_add(geometry.heap_bytes(&block)))?;
                    }
                    let mut values = Vec::new();
                    values.try_reserve_exact(width).map_err(|_| DataError::Format("not enough memory for a Parquet row".into()))?;
                    for (field, col) in attrs.iter_mut().enumerate() {
                        col.note(k, field, &mut out.unread_dates, &mut out.rounded_dates);
                        let cell = col.values.get_mut(k).map(std::mem::take).unwrap_or_default();
                        if workspace.is_some() {
                            decoder = decoder.saturating_sub(cell.heap_bytes(&block));
                        }
                        values.push(cell);
                    }
                    let feature = Feature::with_shape(start.saturating_add(k as u64 + 1), geometry, values);
                    out.matched += 1;
                    let decoder = decoder.saturating_add(lossy.as_ref().map_or(0, |b| block(b.capacity())));
                    part_kept += usize::from(super::split::push(&mut sink, feature, part, lossy.as_deref(), decoder, true)?);
                }
            }
        }
        sink.finish()?;
        out.notes.extend(super::split::lost_note(&sink, part_kept));
        Ok(out)
    }
}

/// `geometry`, as a read placed it, with the heights and measures `stored`, the WKB it was read
/// from, gives its vertices, and whether it had an infinite one, read as missing.
fn shape(geometry: Option<crate::Geometry>, stored: Option<&[u8]>) -> Result<(Option<Shape>, bool)> {
    let Some(geometry) = geometry else { return Ok((None, false)) };
    let Some(stored) = stored else { return Ok((Some(Shape::flat(geometry)), false)) };
    let (shape, infinite) = wkb::shape(geometry, stored)?;
    Ok((Some(shape), infinite))
}

/// A whole traversal keeps the encoded geometries and decoded fields of one row group
/// while assembling features. The builder separately counts the geometry and text in the
/// feature now being installed, including text copied from these columns.
/// The vectors' capacities include reserved slots that slices would leave out.
fn whole_group_bytes(take: &Vec<bool>, geoms: &Vec<Option<Vec<u8>>>, attrs: &Vec<ColumnValues>) -> usize {
    use crate::columns::CellBytes;

    let block = crate::memory::allocation_block;
    let mut bytes = block(take.capacity())
        .saturating_add(block(geoms.capacity().saturating_mul(size_of::<Option<Vec<u8>>>())))
        .saturating_add(block(attrs.capacity().saturating_mul(size_of::<ColumnValues>())));
    for geom in geoms.iter().flatten() {
        bytes = bytes.saturating_add(block(geom.capacity()));
    }
    for col in attrs {
        bytes = bytes.saturating_add(block(col.flags.capacity()));
        bytes = bytes.saturating_add(block(col.values.capacity().saturating_mul(size_of::<Value>())));
        for value in &col.values {
            bytes = bytes.saturating_add(value.heap_bytes(&block));
        }
    }
    bytes
}

/// The footer read first from a file by its address: enough for most files' metadata.
const FOOTER: u64 = 256 << 10;
/// The longest footer read.
pub(crate) const MAX_FOOTER: u64 = 64 << 20;

/// The metadata's length, from a file's last 8 bytes.
pub(crate) fn footer_length(tail: &[u8]) -> Result<u64> {
    let n = tail.len();
    if n < 12 || tail.get(n - 4..) != Some(b"PAR1".as_slice()) {
        return Err(DataError::Format("not a Parquet file".into()));
    }
    let len = tail.get(n - 8..n - 4).and_then(|b| b.try_into().ok()).map(u32::from_le_bytes).unwrap_or(0);
    Ok(u64::from(len))
}

/// Rejects invalid ranges before any column reader can reach `ColumnChunkMetaData::byte_range`,
/// which asserts on negative offsets and lengths. Also covers geometry probing and vector reads.
fn validate_chunks(md: &ParquetMetaData) -> Result<()> {
    for (g, group) in md.row_groups().iter().enumerate() {
        for (col, chunk) in group.columns().iter().enumerate() {
            let data = chunk.data_page_offset();
            let start = chunk.dictionary_page_offset().unwrap_or(data);
            let size = chunk.compressed_size();
            // A dictionary page precedes the data pages; reading from a later one would skip data.
            if data < 0 || start < 0 || start > data || size < 0 || start.checked_add(size).is_none() {
                return Err(DataError::Format(format!("GeoParquet: row group {g}, column {col} has an invalid column chunk range")));
            }
        }
    }
    Ok(())
}

/// A column chunk's bytes: (start, length), from its offsets (checked, never negative).
fn chunk_range(md: &ParquetMetaData, g: usize, col: usize) -> Option<(u64, u64)> {
    let c = md.row_groups().get(g)?.columns().get(col)?;
    let start = c.dictionary_page_offset().unwrap_or(c.data_page_offset());
    Some((u64::try_from(start).ok()?, u64::try_from(c.compressed_size()).ok()?))
}

/// The bytes of some columns' chunks of a row group.
fn chunks_size(md: &ParquetMetaData, g: usize, cols: &[usize]) -> u64 {
    cols.iter().filter_map(|&c| chunk_range(md, g, c)).map(|(_, n)| n).fold(0, u64::saturating_add)
}

/// Asks for some columns' chunks of some row groups: `true` when all are held.
fn want_chunks(file: &Remote, md: &ParquetMetaData, groups: &[usize], cols: &[usize]) -> Result<bool> {
    let mut held = true;
    for &g in groups {
        for &c in cols {
            let (at, len) =
                chunk_range(md, g, c).ok_or_else(|| DataError::Format(format!("GeoParquet: row group {g} has no column {c}")))?;
            if len > remote::READ_BUDGET {
                return Err(DataError::Format(format!("GeoParquet: a column chunk of {len} bytes is too large to read in place")));
            }
            held &= file.want(at, len);
        }
    }
    Ok(held)
}

/// A file by its address, as the `parquet` crate reads it: from the parts held (a read of one not
/// held notes it missing and fails).
struct Chunks(Arc<Remote>);

impl parquet::file::reader::Length for Chunks {
    fn len(&self) -> u64 {
        // Not known (the footer is read from the end): reads are bounded by the parts held.
        u64::MAX
    }
}

impl parquet::file::reader::ChunkReader for Chunks {
    type T = bytes::buf::Reader<Bytes>;

    fn get_read(&self, start: u64) -> parquet::errors::Result<Self::T> {
        use bytes::Buf;
        self.0.from(start, remote::MIN_FETCH).map(Buf::reader).ok_or_else(|| parquet::errors::ParquetError::General(remote::NEED.into()))
    }

    fn get_bytes(&self, start: u64, length: usize) -> parquet::errors::Result<Bytes> {
        match self.0.bytes(start, length as u64) {
            Some(b) if b.len() == length => Ok(b),
            Some(_) => Err(parquet::errors::ParquetError::EOF("the file ends early".into())),
            None => Err(parquet::errors::ParquetError::General(remote::NEED.into())),
        }
    }
}

/// A file by its address, with its metadata read from the footer.
struct RemoteFile {
    chunks: Arc<Chunks>,
    metadata: Arc<ParquetMetaData>,
    props: parquet::file::properties::ReaderPropertiesPtr,
}

impl FileReader for RemoteFile {
    fn metadata(&self) -> &ParquetMetaData {
        &self.metadata
    }

    fn num_row_groups(&self) -> usize {
        self.metadata.num_row_groups()
    }

    fn get_row_group(&self, i: usize) -> parquet::errors::Result<Box<dyn RowGroupReader + '_>> {
        let rg = self.metadata.row_groups().get(i).ok_or_else(|| parquet::errors::ParquetError::General(format!("no row group {i}")))?;
        Ok(Box::new(parquet::file::serialized_reader::SerializedRowGroupReader::new(
            self.chunks.clone(),
            rg,
            self.metadata.page_index_for_row_group(i),
            self.props.clone(),
        )?))
    }

    fn get_row_iter(
        &self,
        projection: Option<parquet::schema::types::Type>,
    ) -> parquet::errors::Result<parquet::record::reader::RowIter<'_>> {
        parquet::record::reader::RowIter::from_file(projection, self)
    }
}

fn err(e: parquet::errors::ParquetError) -> DataError {
    DataError::Format(format!("GeoParquet: {e}"))
}

/// [`err`] for an error met in `place` (a row group and column), when it is known.
fn err_in(place: Option<&str>, e: parquet::errors::ParquetError) -> DataError {
    match place {
        Some(place) => DataError::Format(format!("GeoParquet: {place}: {e}")),
        None => err(e),
    }
}

/// The reader of a row group's column, its pages checked by [`CheckedPages`] (a page no bigger
/// than the column chunk says).
fn column_reader(rg: &dyn RowGroupReader, col: usize) -> Result<ColumnReader> {
    Ok(column_reader_within(rg, col, u64::MAX)?.0)
}

/// [`column_reader`] refusing any page of more than `limit` bytes too, with what it has seen of
/// the pages ([`PageNote`]).
fn column_reader_within(rg: &dyn RowGroupReader, col: usize, limit: u64) -> Result<(ColumnReader, Arc<PageNote>)> {
    let desc = rg.metadata().column(col).column_descr_ptr();
    let bits = match desc.physical_type() {
        Physical::BOOLEAN => 1,
        Physical::INT32 | Physical::FLOAT | Physical::BYTE_ARRAY => 32,
        Physical::INT64 | Physical::DOUBLE => 64,
        Physical::INT96 => 96,
        Physical::FIXED_LEN_BYTE_ARRAY => u64::try_from(desc.type_length()).unwrap_or(0).max(1) * 8,
    };
    let chunk = rg.metadata().column(col);
    let note = Arc::new(PageNote::default());
    let pages = CheckedPages {
        pages: rg.get_column_page_reader(col).map_err(err)?,
        bits,
        limit,
        // A footer that gives no size, or a negative one, bounds a page by the limit alone.
        chunk_bytes: u64::try_from(chunk.uncompressed_size()).ok().filter(|&n| n > 0),
        delta_listed: [Encoding::DELTA_BYTE_ARRAY, Encoding::DELTA_LENGTH_BYTE_ARRAY].map(|listed| chunk.encodings().any(|e| e == listed)),
        max_def: desc.max_def_level(),
        max_rep: desc.max_rep_level(),
        chunk_values: u64::try_from(chunk.num_values()).ok().filter(|&n| n > 0).unwrap_or(u64::MAX),
        note: note.clone(),
        column: desc.path().string(),
        dictionary: Dictionary::default(),
    };
    Ok((parquet::column::reader::get_column_reader(desc, Box::new(pages)), note))
}

/// What a column's [`CheckedPages`] have seen of its data pages, for [`Pace`].
struct PageNote {
    /// The bytes of the data page being read, decoded.
    page: std::sync::atomic::AtomicU64,
    /// The values of that page not yet read or skipped (`0`: the next read fetches a page).
    in_page: std::sync::atomic::AtomicUsize,
    /// While a `skip_records` call may pass over whole pages undecoded: the values of the run it is
    /// asked for that are still to skip ([`NOT_SKIPPING`] outside such a call).
    skip_left: std::sync::atomic::AtomicUsize,
    /// The values of the whole pages that call has passed over.
    passed: std::sync::atomic::AtomicUsize,
    /// The values of the data page last peeked at in such a call.
    peeked: std::sync::atomic::AtomicUsize,
    /// Such a call was stopped at a page it would only have skipped part of.
    stopped: std::sync::atomic::AtomicBool,
    /// What the read's budget has left, as the column's values are charged (everything until a read
    /// says): the decoder's own arrays for a page are held against it.
    left: std::sync::atomic::AtomicU64,
    /// The bytes the levels of a column inside a list take as its pages are read
    /// ([`NESTED_LEVEL_BYTES`] each), held against `left`.
    levels: std::sync::atomic::AtomicU64,
    /// A `skip_records` call is passing over rows: the levels of a page it fetches aren't kept.
    skipping: std::sync::atomic::AtomicBool,
    /// The levels of the page such a call fetched last, held once a read takes from it.
    pending: std::sync::atomic::AtomicU64,
}

impl PageNote {
    /// Holds `bytes` more of levels against what the budget has left, or says why not.
    fn hold(&self, bytes: u64) -> std::result::Result<(), String> {
        let total = self.levels.load(Ordering::Relaxed).saturating_add(bytes);
        let left = self.left.load(Ordering::Relaxed);
        if total > left {
            return Err(format!("the levels of its pages take {total} bytes, more than the {left} the decoded-column budget has left"));
        }
        self.levels.store(total, Ordering::Relaxed);
        Ok(())
    }
}

/// [`PageNote::skip_left`] when no skip is passing over whole pages.
const NOT_SKIPPING: usize = usize::MAX;

impl Default for PageNote {
    fn default() -> Self {
        Self {
            page: Default::default(),
            in_page: Default::default(),
            skip_left: std::sync::atomic::AtomicUsize::new(NOT_SKIPPING),
            passed: Default::default(),
            peeked: Default::default(),
            stopped: Default::default(),
            left: std::sync::atomic::AtomicU64::new(u64::MAX),
            levels: Default::default(),
            skipping: Default::default(),
            pending: Default::default(),
        }
    }
}

/// How many values of a column one `read_records` or `skip_records` call takes. The `parquet`
/// crate builds the values of a DELTA_BYTE_ARRAY page one by one in the call, each up to the page's
/// size, so a call that reads or skips into a page takes no more than the budget left holds at
/// that size, and none that reach past the page; at a page it hasn't seen it takes one value, which
/// fetches the page. A skip that starts at such a page is asked for its whole run instead, so the
/// crate passes over the pages the run covers undecoded (fetching one sets its decoder up, and the
/// decoder sizes arrays from a count the page holds), and [`CheckedPages`] stops it at a page it
/// would only skip part of, which the one-value pace then takes. A column of another encoding
/// skips its whole runs, and its reads take [`BATCH`] values, as before.
struct Pace<'a> {
    watch: Option<(&'a PageNote, &'a Budget<'a>)>,
}

impl Pace<'_> {
    /// The values of the next call, of the `left` still to read or skip (more than `0`).
    fn take(&self, left: usize) -> usize {
        let most = left.min(BATCH);
        let Some((note, budget)) = self.watch else { return most };
        let in_page = note.in_page.load(Ordering::Relaxed);
        if in_page == 0 {
            return 1;
        }
        let page = note.page.load(Ordering::Relaxed).max(1);
        let fit = usize::try_from(budget.left.get() / page).unwrap_or(BATCH);
        most.min(in_page).min(fit.max(1))
    }

    /// The values of the next `skip_records` call, of the `left` still to skip (more than `0`): the
    /// whole run unless the column is paced and the call is inside a page, or follows a stop at one.
    fn skip(&self, left: usize) -> usize {
        let Some((note, _)) = self.watch else { return left };
        if note.in_page.load(Ordering::Relaxed) > 0 || note.stopped.swap(false, Ordering::Relaxed) {
            return self.take(left);
        }
        note.passed.store(0, Ordering::Relaxed);
        note.skip_left.store(left, Ordering::Relaxed);
        left
    }

    /// Ends a skip call that [`skip`](Self::skip) asked for, which `result` is the outcome of: the
    /// values it skipped, whether it was stopped at a page it would only have skipped part of (the
    /// whole pages before that count).
    fn skipped(&self, place: Option<&str>, result: parquet::errors::Result<usize>) -> Result<(usize, bool)> {
        let Some((note, _)) = self.watch else { return result.map(|n| (n, false)).map_err(|e| err_in(place, e)) };
        note.skip_left.store(NOT_SKIPPING, Ordering::Relaxed);
        match result {
            Ok(n) => Ok((n, false)),
            Err(_) if note.stopped.load(Ordering::Relaxed) => Ok((note.passed.load(Ordering::Relaxed), true)),
            Err(e) => Err(err_in(place, e)),
        }
    }

    /// Notes that a call read or skipped `values` of the page.
    fn used(&self, values: usize) {
        if let Some((note, _)) = self.watch {
            note.in_page.store(note.in_page.load(Ordering::Relaxed).saturating_sub(values), Ordering::Relaxed);
        }
    }
}

/// A column's pages, a dictionary page refused when it says it holds more values than its bytes
/// can: the `parquet` crate makes room for the count it is told before decoding any (a few bytes
/// of header can ask for tens of gigabytes). A page bigger than the column chunk it belongs to or
/// than `limit`, and a data page in the DELTA_BYTE_ARRAY or DELTA_LENGTH_BYTE_ARRAY encoding that the chunk doesn't list (each encoding on its own), are
/// refused too: the pace of [`read_binary`] rests on both. The size is checked once the crate has
/// the page; a header asking for more than the file holds is still allocated by the crate first.
struct CheckedPages {
    pages: Box<dyn parquet::column::page::PageReader>,
    /// The fewest bits one value of the column takes in a dictionary page (plain encoded).
    bits: u64,
    /// The most bytes of one page the read allows.
    limit: u64,
    /// The bytes the column chunk's footer says its pages hold decoded, when it says.
    chunk_bytes: Option<u64>,
    /// Whether the footer lists the DELTA_BYTE_ARRAY, and the DELTA_LENGTH_BYTE_ARRAY, encoding for the chunk.
    delta_listed: [bool; 2],
    /// The most levels the column's values have, for a version 1 page's level streams.
    max_def: i16,
    max_rep: i16,
    /// The values the column chunk's footer says it holds, when it says (levels included).
    chunk_values: u64,
    note: Arc<PageNote>,
    /// The column's name (its path), which a refusal names.
    column: String,
    dictionary: Dictionary,
}

/// What has become of a column's dictionary page.
#[derive(Default)]
struct Dictionary {
    /// It has been handed over.
    given: bool,
    /// The one a skip passed over, held until it is asked for.
    skipped: Option<parquet::column::page::Page>,
}

impl Iterator for CheckedPages {
    type Item = parquet::errors::Result<parquet::column::page::Page>;

    /// The next page, checked as [`PageReader::get_next_page`](parquet::column::page::PageReader::get_next_page) checks it.
    fn next(&mut self) -> Option<Self::Item> {
        use parquet::column::page::PageReader;
        self.get_next_page().transpose()
    }
}

impl CheckedPages {
    /// `e` with the column it is about named first, for a refusal of this reader's own.
    fn named(&self, e: parquet::errors::ParquetError) -> parquet::errors::ParquetError {
        match e {
            parquet::errors::ParquetError::General(m) => parquet::errors::ParquetError::General(format!("column {}: {m}", self.column)),
            other => other,
        }
    }

    /// Refuses a dictionary page whose count its bytes can't hold, and a page of more bytes than
    /// its column chunk says it holds or than the read allows; the page's bytes otherwise.
    fn check_size(&self, page: &parquet::column::page::Page) -> parquet::errors::Result<u64> {
        if let parquet::column::page::Page::DictionaryPage { buf, num_values, .. } = page
            && u64::from(*num_values).saturating_mul(self.bits) > u64::try_from(buf.len()).unwrap_or(u64::MAX).saturating_mul(8)
        {
            return Err(parquet::errors::ParquetError::General(format!(
                "a dictionary page says it holds {num_values} values, more than its {} bytes can",
                buf.len()
            )));
        }
        let len = u64::try_from(page.buffer().len()).unwrap_or(u64::MAX);
        if let Some(chunk) = self.chunk_bytes
            && len > chunk
        {
            return Err(parquet::errors::ParquetError::General(format!(
                "a page holds {len} bytes, more than the {chunk} its column chunk says it holds"
            )));
        }
        if len > self.limit {
            return Err(parquet::errors::ParquetError::General(format!(
                "a page holds {len} bytes, more than the {} byte decoded-column budget",
                self.limit
            )));
        }
        Ok(len)
    }

    /// Refuses a data page of indices into a dictionary the column doesn't have, which the crate's
    /// decoder panics on (`parquet` 60.2.0 `ColumnValueDecoderImpl::set_data`). The crate asks for one a
    /// skip passed over only once it has the page, so it is taken here and held for then.
    fn check_dictionary(&mut self, page: &parquet::column::page::Page) -> parquet::errors::Result<()> {
        use parquet::column::page::{Page, PageReader};
        match page {
            Page::DictionaryPage { .. } => self.dictionary.given = true,
            Page::DataPage { encoding, .. } | Page::DataPageV2 { encoding, .. } => {
                if !matches!(encoding, Encoding::PLAIN_DICTIONARY | Encoding::RLE_DICTIONARY) || self.dictionary.given {
                    return Ok(());
                }
                if self.dictionary.skipped.is_none() {
                    self.dictionary.skipped = self.take_deferred_dictionary()?;
                }
                if self.dictionary.skipped.is_none() {
                    return Err(parquet::errors::ParquetError::General(
                        "a page uses a dictionary, which its column chunk doesn't have".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    /// Refuses a data page of a column inside a list whose levels, with those of the pages before it,
    /// take more than the read has left: the crate decodes a whole list's levels in one call, and a
    /// few bytes of run-length levels can hold billions. A column not repeated has one level a row,
    /// which its reads bound already. A page a skip fetches keeps no levels: it is held only if a
    /// read then takes from it ([`PageNote::pending`]).
    fn check_level_count(&self, page: &parquet::column::page::Page) -> parquet::errors::Result<()> {
        use parquet::column::page::Page;
        let (Page::DataPage { num_values, .. } | Page::DataPageV2 { num_values, .. }) = page else { return Ok(()) };
        if self.max_rep <= 0 {
            return Ok(());
        }
        let bytes = u64::from(*num_values).saturating_mul(NESTED_LEVEL_BYTES as u64);
        if self.note.skipping.load(Ordering::Relaxed) {
            self.note.pending.store(bytes, Ordering::Relaxed);
            return Ok(());
        }
        self.note.pending.store(0, Ordering::Relaxed);
        self.note.hold(bytes).map_err(parquet::errors::ParquetError::General)
    }

    /// Refuses a data page whose levels are longer than it is: the crate slices the page by their
    /// lengths (`parquet` 60.2.0 `read_new_page`, `parse_v1_level`). A version 1 page's RLE levels, whose
    /// length the crate checks, are walked to find where the bit-packed ones start.
    fn check_levels(&self, page: &parquet::column::page::Page) -> parquet::errors::Result<()> {
        use parquet::column::page::Page;
        let (bytes, len) = match page {
            Page::DataPage { buf, num_values, def_level_encoding, rep_level_encoding, .. } => {
                #[expect(deprecated, reason = "BIT_PACKED levels are deprecated but still read")]
                let packed = Encoding::BIT_PACKED;
                // A stream's place is known from those in front of it. One whose length is cut off is an
                // error of the crate's, unless those in front already run past the page.
                let mut at = 0u64;
                for (max, encoding) in [(self.max_rep, rep_level_encoding), (self.max_def, def_level_encoding)] {
                    if max <= 0 {
                        continue;
                    }
                    if *encoding == packed {
                        at = at.saturating_add(packed_levels(max, *num_values));
                    } else {
                        let prefix = usize::try_from(at).ok().and_then(|at| buf.get(at..at.checked_add(4)?));
                        let Some(prefix) = prefix.and_then(|b| <[u8; 4]>::try_from(b).ok()) else { break };
                        at = at.saturating_add(4).saturating_add(u64::from(u32::from_le_bytes(prefix)));
                    }
                }
                (at, buf.len())
            }
            Page::DataPageV2 { buf, def_levels_byte_len, rep_levels_byte_len, .. } => {
                (u64::from(*def_levels_byte_len).saturating_add(u64::from(*rep_levels_byte_len)), buf.len())
            }
            Page::DictionaryPage { .. } => return Ok(()),
        };
        if bytes > u64::try_from(len).unwrap_or(u64::MAX) {
            return Err(parquet::errors::ParquetError::General(format!("a page's levels take {bytes} bytes, more than its {len}")));
        }
        Ok(())
    }

    /// Refuses a DELTA_BYTE_ARRAY or DELTA_LENGTH_BYTE_ARRAY data page whose streams say they hold
    /// more values than the page or the column chunk does, or whose arrays the decoder would make
    /// for them (4 bytes a value for each stream, `parquet` 60.2.0 `set_data`) are more than the
    /// budget has left, or can't be read as a stream: the decoders size those arrays from the count
    /// in the stream before decoding a value, and a few bytes can ask for gigabytes. See
    /// [`delta_stream`] for what is checked of a stream.
    fn check_delta(&self, page: &parquet::column::page::Page) -> parquet::errors::Result<()> {
        use parquet::column::page::Page;
        let (buf, num_values, encoding, levels) = match page {
            Page::DataPage { buf, num_values, encoding, def_level_encoding, rep_level_encoding, .. } => {
                if !matches!(encoding, Encoding::DELTA_BYTE_ARRAY | Encoding::DELTA_LENGTH_BYTE_ARRAY) {
                    return Ok(());
                }
                // Each level stream in front of the values, as the crate's `parse_v1_level` sizes it.
                let mut at = 0usize;
                for (max, level_encoding) in [(self.max_rep, rep_level_encoding), (self.max_def, def_level_encoding)] {
                    if max <= 0 {
                        continue;
                    }
                    #[expect(deprecated, reason = "BIT_PACKED levels are deprecated but still read")]
                    let bit_packed = Encoding::BIT_PACKED;
                    let len = if *level_encoding == Encoding::RLE {
                        let prefix = buf.get(at..at.saturating_add(4)).and_then(|b| <[u8; 4]>::try_from(b).ok());
                        let len = prefix.map(u32::from_le_bytes).and_then(|n| usize::try_from(n).ok());
                        len.and_then(|n| n.checked_add(4)).ok_or_else(|| delta_err("its levels are cut off"))?
                    } else if *level_encoding == bit_packed {
                        usize::try_from(packed_levels(max, *num_values)).map_err(|_| delta_err("its levels are cut off"))?
                    } else {
                        return Err(delta_err(&format!("its levels are in the {level_encoding} encoding, which a page can't have")));
                    };
                    at = at.saturating_add(len);
                }
                (buf, *num_values, *encoding, at)
            }
            Page::DataPageV2 { buf, num_values, encoding, def_levels_byte_len, rep_levels_byte_len, .. } => {
                let at = (*def_levels_byte_len as usize).saturating_add(*rep_levels_byte_len as usize);
                (buf, *num_values, *encoding, at)
            }
            Page::DictionaryPage { .. } => return Ok(()),
        };
        if !matches!(encoding, Encoding::DELTA_BYTE_ARRAY | Encoding::DELTA_LENGTH_BYTE_ARRAY) {
            return Ok(());
        }
        let values = buf.get(levels..).ok_or_else(|| delta_err("its levels are longer than the page"))?;
        let delta = encoding == Encoding::DELTA_BYTE_ARRAY;
        let bounds = DeltaBounds {
            page: u64::from(num_values),
            chunk: self.chunk_values,
            left: self.limit.min(self.note.left.load(Ordering::Relaxed)),
            // A DELTA_BYTE_ARRAY page makes an array for its prefix lengths and one for its suffix lengths.
            per_value: if delta { 8 } else { 4 },
        };
        let (count, end) = delta_stream(values, &bounds)?;
        // The lengths stream of a DELTA_LENGTH_BYTE_ARRAY page, or of a DELTA_BYTE_ARRAY page's
        // suffixes, and the bytes after it. A prefix length past the value before it is refused by
        // the crate itself.
        let lengths = if delta {
            // The prefix lengths are followed by the suffixes, a DELTA_LENGTH_BYTE_ARRAY stream of as many.
            let rest = values.get(end..).ok_or_else(|| delta_err("its prefix lengths run past the page"))?;
            let (suffixes, _) = delta_stream(rest, &bounds)?;
            if suffixes != count {
                return Err(delta_err(&format!("it has {count} prefix lengths and {suffixes} suffixes")));
            }
            rest
        } else {
            values
        };
        // The crate slices each value from the bytes after the lengths as they say, and panics
        // on a slice past their end or a negative length.
        let (total, at) = delta_lengths(lengths)?;
        let left = lengths.len().saturating_sub(at) as u64;
        if total > left {
            return Err(delta_err(&format!("its values are longer than the page: {total} bytes, of {left} left")));
        }
        Ok(())
    }
}

/// The bytes of a version 1 page's BIT_PACKED levels of up to `max`, one for each value.
fn packed_levels(max: i16, values: u32) -> u64 {
    let bits = u64::from(u64::BITS - u64::try_from(max).unwrap_or(0).leading_zeros());
    u64::from(values).saturating_mul(bits).div_ceil(8)
}

fn delta_err(what: &str) -> parquet::errors::ParquetError {
    parquet::errors::ParquetError::General(format!("a delta page is refused: {what}"))
}

/// What a delta stream's count may be.
struct DeltaBounds {
    /// The values of the page (levels included).
    page: u64,
    /// The values of the column chunk.
    chunk: u64,
    /// What the budget has left.
    left: u64,
    /// The bytes the decoders make an array of for each value of a page.
    per_value: u64,
}

/// One ULEB128 number at `at` of `data`, moving `at` past it (`None` when it is cut off or longer
/// than the 10 bytes the crate reads: it panics at an 11th).
fn uleb(data: &[u8], at: &mut usize) -> Option<u64> {
    let mut value = 0u64;
    for shift in (0..70).step_by(7) {
        let byte = *data.get(*at)?;
        *at += 1;
        value |= u64::from(byte & 0x7f) << shift;
        if byte & 0x80 == 0 {
            return Some(value);
        }
    }
    None
}

/// Reads the layout of the DELTA_BINARY_PACKED stream at the start of `data` as the crate's
/// `DeltaBitPackDecoder` does, without decoding a value: the header (block size, miniblocks per
/// block, count of values, first value), then each block's minimum delta and miniblock bit widths.
/// It returns the count and the offset where the stream ends. It refuses a stream whose count is
/// more than `bounds` allow, whose blocks don't fit in `data`, or that is cut off or not the sizes
/// the format needs: the crate's decoders trust all of that when they size their arrays, and panic
/// on some of it.
fn delta_stream(data: &[u8], bounds: &DeltaBounds) -> parquet::errors::Result<(u64, usize)> {
    let mut at = 0usize;
    let cut = || delta_err("a stream header is cut off or malformed");
    let block = uleb(data, &mut at).ok_or_else(cut)?;
    let mini_blocks = uleb(data, &mut at).ok_or_else(cut)?;
    let count = uleb(data, &mut at).ok_or_else(cut)?;
    uleb(data, &mut at).ok_or_else(cut)?;
    if block == 0
        || !block.is_multiple_of(128)
        || mini_blocks == 0
        || !block.is_multiple_of(mini_blocks)
        || !(block / mini_blocks).is_multiple_of(32)
    {
        return Err(delta_err(&format!("its block of {block} values in {mini_blocks} miniblocks is not one the format allows")));
    }
    if count > bounds.page {
        return Err(delta_err(&format!("a stream says it holds {count} values, more than the page's {}", bounds.page)));
    }
    if count > bounds.chunk {
        return Err(delta_err(&format!("a stream says it holds {count} values, more than the column chunk's {}", bounds.chunk)));
    }
    if count.saturating_mul(bounds.per_value) > bounds.left {
        return Err(delta_err(&format!(
            "a stream says it holds {count} values, whose arrays of {} bytes each are more than the {} bytes the decoded-column budget has left",
            bounds.per_value, bounds.left
        )));
    }
    let per_mini = block / mini_blocks;
    let widths = usize::try_from(mini_blocks).map_err(|_| cut())?;
    let mut left = count.saturating_sub(1);
    while left > 0 {
        let short = || delta_err(&format!("its {count} values need more blocks than its {} bytes can hold", data.len()));
        uleb(data, &mut at).ok_or_else(short)?;
        let end = at.checked_add(widths).ok_or_else(cut)?;
        let bits = data.get(at..end).ok_or_else(short)?;
        at = end;
        let mut packed = 0u64;
        for &width in bits {
            // Miniblocks past the last value have their widths taken as 0, as the crate does.
            let width = if left == 0 { 0 } else { u64::from(width) };
            if width > 32 {
                return Err(delta_err(&format!("a miniblock has a bit width of {width}, more than 32")));
            }
            left = left.saturating_sub(per_mini);
            packed = packed.saturating_add(width.saturating_mul(per_mini) / 8);
        }
        at = usize::try_from(packed).ok().and_then(|n| at.checked_add(n)).ok_or_else(cut)?;
        if at > data.len() {
            return Err(delta_err(&format!("its {count} values need more bytes than the page's {} bytes can hold", data.len())));
        }
    }
    Ok((count, at))
}

/// The sum of the lengths a DELTA_BINARY_PACKED stream at the start of `data` holds, and the offset
/// where it ends, decoding each as the crate's `DeltaBitPackDecoder` does for 32-bit values. Its
/// layout has been checked by [`delta_stream`]; a negative length is refused. One pass over the
/// page's lengths, a few byte reads each, bounded by the count [`delta_stream`] held to the budget,
/// so no Cancel check is needed within a page.
fn delta_lengths(data: &[u8]) -> parquet::errors::Result<(u64, usize)> {
    let cut = || delta_err("a stream header is cut off or malformed");
    let zigzag = |v: u64| ((v >> 1) as i64) ^ -((v & 1) as i64);
    let negative = || delta_err("a value has a negative length");
    let mut at = 0usize;
    let block = uleb(data, &mut at).ok_or_else(cut)?;
    let mini_blocks = uleb(data, &mut at).ok_or_else(cut)?;
    let count = uleb(data, &mut at).ok_or_else(cut)?;
    let mut last = zigzag(uleb(data, &mut at).ok_or_else(cut)?) as i32;
    if count == 0 {
        return Ok((0, at));
    }
    let per_mini = usize::try_from(block.checked_div(mini_blocks).ok_or_else(cut)?).map_err(|_| cut())?;
    let widths = usize::try_from(mini_blocks).map_err(|_| cut())?;
    let mut total = u64::try_from(last).map_err(|_| negative())?;
    let mut left = count.saturating_sub(1);
    while left > 0 {
        let min_delta = zigzag(uleb(data, &mut at).ok_or_else(cut)?) as i32;
        let end = at.checked_add(widths).ok_or_else(cut)?;
        let bits = data.get(at..end).ok_or_else(cut)?.to_vec();
        at = end;
        for width in bits {
            if left == 0 {
                break;
            }
            let width = usize::from(width);
            let bytes = width.saturating_mul(per_mini) / 8;
            let packed = data.get(at..at.saturating_add(bytes)).ok_or_else(cut)?;
            for i in 0..per_mini {
                if left == 0 {
                    break;
                }
                // Value `i`'s `width` bits (at most 32), least significant first: read from the
                // five bytes that hold them, a missing byte as 0.
                let bit = i * width;
                let mut window = [0u8; 8];
                for (k, w) in window.iter_mut().take(5).enumerate() {
                    *w = packed.get(bit / 8 + k).copied().unwrap_or(0);
                }
                let v = (u64::from_le_bytes(window) >> (bit % 8)) & ((1u64 << width) - 1);
                last = last.wrapping_add(min_delta).wrapping_add(v as u32 as i32);
                total = total.saturating_add(u64::try_from(last).map_err(|_| negative())?);
                left -= 1;
            }
            at = at.saturating_add(bytes);
        }
    }
    Ok((total, at))
}

impl parquet::column::page::PageReader for CheckedPages {
    /// The next page, or an error for a dictionary page whose count its bytes can't hold.
    fn get_next_page(&mut self) -> parquet::errors::Result<Option<parquet::column::page::Page>> {
        let page = self.pages.get_next_page()?;
        if let Some(page) = &page {
            let len = self.check_size(page).map_err(|e| self.named(e))?;
            if let parquet::column::page::Page::DataPage { encoding, .. } | parquet::column::page::Page::DataPageV2 { encoding, .. } = page
                && let Some(at) = [Encoding::DELTA_BYTE_ARRAY, Encoding::DELTA_LENGTH_BYTE_ARRAY].iter().position(|e| e == encoding)
                && !self.delta_listed.get(at).copied().unwrap_or(false)
            {
                return Err(self.named(parquet::errors::ParquetError::General(format!(
                    "a page uses the {encoding} encoding, which its column chunk doesn't list"
                ))));
            }
            self.check_dictionary(page).map_err(|e| self.named(e))?;
            self.check_delta(page).map_err(|e| self.named(e))?;
            self.check_levels(page).map_err(|e| self.named(e))?;
            self.check_level_count(page).map_err(|e| self.named(e))?;
            if let parquet::column::page::Page::DataPage { num_values, .. } | parquet::column::page::Page::DataPageV2 { num_values, .. } =
                page
            {
                #[cfg(test)]
                if self.delta_listed.contains(&true) {
                    DELTA_PAGES.with(|pages| pages.set(pages.get() + 1));
                }
                self.note.page.store(len, Ordering::Relaxed);
                self.note.in_page.store(usize::try_from(*num_values).unwrap_or(usize::MAX), Ordering::Relaxed);
            }
        }
        Ok(page)
    }

    /// The next page's header, unchecked: a peek decodes no values. While a skip is passing over
    /// whole pages, a data page the skip would only pass over part of is refused (the skip would
    /// set its decoder up first): [`Pace`] takes that page at its own pace.
    fn peek_next_page(&mut self) -> parquet::errors::Result<Option<parquet::column::page::PageMetadata>> {
        let meta = self.pages.peek_next_page()?;
        let left = self.note.skip_left.load(Ordering::Relaxed);
        if left != NOT_SKIPPING
            && let Some(meta) = &meta
        {
            let rows = if meta.is_dict { Some(0) } else { meta.num_rows.or(meta.num_levels) };
            if rows.is_none_or(|rows| rows > left) {
                self.note.stopped.store(true, Ordering::Relaxed);
                return Err(parquet::errors::ParquetError::General("a skip stops at a page it would only partly pass over".into()));
            }
            self.note.peeked.store(rows.unwrap_or(0), Ordering::Relaxed);
        }
        Ok(meta)
    }

    /// Skips the next page unchecked: a skipped page is never decoded.
    fn skip_next_page(&mut self) -> parquet::errors::Result<()> {
        self.pages.skip_next_page()?;
        if self.note.skip_left.load(Ordering::Relaxed) != NOT_SKIPPING {
            let rows = self.note.peeked.swap(0, Ordering::Relaxed);
            self.note.skip_left.store(self.note.skip_left.load(Ordering::Relaxed).saturating_sub(rows), Ordering::Relaxed);
            self.note.passed.store(self.note.passed.load(Ordering::Relaxed).saturating_add(rows), Ordering::Relaxed);
        }
        Ok(())
    }

    /// Whether skipped dictionary pages can be recovered later: as the pages beneath say, so a read
    /// that takes no row of a dictionary-encoded page doesn't load the dictionary.
    fn supports_deferred_dictionary(&self) -> bool {
        self.pages.supports_deferred_dictionary()
    }

    /// The dictionary a skip passed over, checked as a dictionary page read in turn is, now that a
    /// page needs it.
    fn take_deferred_dictionary(&mut self) -> parquet::errors::Result<Option<parquet::column::page::Page>> {
        if let Some(page) = self.dictionary.skipped.take() {
            self.dictionary.given = true;
            return Ok(Some(page));
        }
        let page = self.pages.take_deferred_dictionary()?;
        if let Some(page) = &page {
            self.check_size(page)?;
        }
        Ok(page)
    }

    /// Whether the next page starts a record, as the column's own pages say.
    fn at_record_boundary(&mut self) -> parquet::errors::Result<bool> {
        self.pages.at_record_boundary()
    }
}

fn geometry_type_name(t: &str) -> Option<GeometryType> {
    let t = t.trim_end_matches(" Z").trim_end_matches(" M").trim_end_matches(" ZM");
    match t {
        "Point" | "MultiPoint" => Some(GeometryType::Point),
        "LineString" | "MultiLineString" => Some(GeometryType::Polyline),
        "Polygon" | "MultiPolygon" => Some(GeometryType::Polygon),
        _ => None,
    }
}

/// Whether a PROJJSON `crs` is OGC:CRS84 (or EPSG:4326's longitude/latitude twin).
fn is_crs84(crs: &serde_json::Value) -> bool {
    let id = crs.get("id");
    let authority = id.and_then(|i| i.get("authority")).and_then(|a| a.as_str()).unwrap_or("");
    let code = id.and_then(|i| i.get("code")).map(|c| c.to_string().trim_matches('"').to_string()).unwrap_or_default();
    // A name alone says it only of a system that can be longitude/latitude.
    let kind = crs.get("type").and_then(|t| t.as_str());
    (authority.eq_ignore_ascii_case("OGC") && code.eq_ignore_ascii_case("CRS84"))
        || matches!(kind, None | Some("GeographicCRS" | "GeodeticCRS"))
            && crs.get("name").and_then(|n| n.as_str()).is_some_and(|n| n.contains("CRS84"))
}

/// The top-level EPSG code of a GeoParquet `crs` (PROJJSON), without descending into a compound
/// system's components; absent means OGC:CRS84 (longitude/latitude) or an uncoded definition.
fn crs_id_code(crs: Option<&serde_json::Value>) -> Option<u32> {
    let crs = crs?;
    if crs.is_null() {
        return None;
    }
    let id = crs.get("id")?;
    let authority = id.get("authority").and_then(|a| a.as_str()).unwrap_or("");
    // The longitude/latitude of NAD 83 and NAD 27.
    if let (true, Some(code)) = (authority.eq_ignore_ascii_case("OGC"), id.get("code").and_then(|c| c.as_str())) {
        return match code.to_ascii_uppercase().as_str() {
            "CRS83" => Some(4269),
            "CRS27" => Some(4267),
            _ => None,
        };
    }
    let code = id.get("code").and_then(|c| c.as_u64().or_else(|| c.as_str().and_then(|s| s.parse().ok())))?;
    match authority.to_ascii_uppercase().as_str() {
        "EPSG" => u32::try_from(code).ok().filter(|c| *c != 0),
        // OGC:CRS84 is longitude/latitude.
        _ => None,
    }
}

/// The EPSG code of a GeoParquet `crs` (PROJJSON) for placing coordinates; absent means OGC:CRS84
/// (longitude/latitude). A compound system without a code of its own uses its horizontal part's
/// top-level code (never recursing further).
fn crs_code(crs: Option<&serde_json::Value>) -> Option<u32> {
    let crs = crs?;
    if crs.is_null() {
        return None;
    }
    if crs.get("id").is_some() {
        return crs_id_code(Some(crs));
    }
    // Not a compound system in another, which a file could nest.
    let non_horizontal = |part: &&serde_json::Value| {
        matches!(part.get("type").and_then(|t| t.as_str()), None | Some("VerticalCRS" | "TemporalCRS" | "CompoundCRS"))
    };
    crs_id_code(crs.get("components")?.as_array()?.iter().find(|part| !non_horizontal(part)))
}

/// The bbox covering's leaf columns: the declared `covering.bbox`, else a `<geometry>_bbox` or
/// (when `plain`, so that it is this column's) `bbox` struct.
fn find_covering(md: &ParquetMetaData, col_meta: Option<&serde_json::Value>, primary: &str, plain: bool) -> Option<[usize; 4]> {
    let schema = md.file_metadata().schema_descr();
    let leaf = |path: &[&str]| -> Option<usize> {
        let want = path.join(".");
        (0..schema.num_columns()).find(|&i| schema.column(i).path().string() == want)
    };
    let declared = col_meta.and_then(|c| c.get("covering")).and_then(|c| c.get("bbox"));
    let paths: Vec<Vec<String>> = match declared {
        Some(b) => ["xmin", "ymin", "xmax", "ymax"]
            .iter()
            .map(|k| b.get(*k).and_then(|p| p.as_array()).map(|p| p.iter().filter_map(|s| s.as_str().map(str::to_string)).collect()))
            .collect::<Option<Vec<Vec<String>>>>()?,
        None => {
            let plain = plain.then(|| "bbox".to_string());
            let base = [format!("{primary}_bbox")].into_iter().chain(plain).find(|b| leaf(&[b.as_str(), "xmin"]).is_some())?;
            ["xmin", "ymin", "xmax", "ymax"].iter().map(|k| vec![base.clone(), (*k).to_string()]).collect()
        }
    };
    let mut leaves = [0usize; 4];
    for (i, p) in paths.iter().enumerate() {
        let refs: Vec<&str> = p.iter().map(String::as_str).collect();
        let l = leaf(&refs)?;
        if !matches!(schema.column(l).physical_type(), Physical::FLOAT | Physical::DOUBLE) || schema.column(l).max_rep_level() > 0 {
            return None;
        }
        *leaves.get_mut(i)? = l;
    }
    Some(leaves)
}

fn stat(s: Option<&Statistics>, max: bool) -> Option<f64> {
    match s? {
        Statistics::Float(v) => (if max { v.max_opt() } else { v.min_opt() }).map(|x| f64::from(*x)),
        Statistics::Double(v) => (if max { v.max_opt() } else { v.min_opt() }).copied(),
        _ => None,
    }
}

/// A numeric column's smallest or largest value in a row group's statistics.
fn number_stat(s: &Statistics, scale: Option<i32>, max: bool) -> Option<f64> {
    match s {
        Statistics::Int32(v) => (if max { v.max_opt() } else { v.min_opt() }).and_then(|&x| match scale {
            Some(sc) => scale_i128(i128::from(x), sc),
            None => Some(f64::from(x)),
        }),
        // Past 2^53, the next double out, so the bound still holds every value.
        Statistics::Int64(v) => (if max { v.max_opt() } else { v.min_opt() }).and_then(|&x| match scale {
            Some(sc) => {
                let y = scale_i128(i128::from(x), sc)?;
                Some(if x.unsigned_abs() > (1 << 53) { step_out(y, max) } else { y })
            }
            None => {
                let y = x as f64;
                Some(match (y as i128).cmp(&i128::from(x)) {
                    std::cmp::Ordering::Less if max => y.next_up(),
                    std::cmp::Ordering::Greater if !max => y.next_down(),
                    _ => y,
                })
            }
        }),
        // A number field's bytes are a decimal's.
        Statistics::ByteArray(v) => {
            let sc = scale?;
            (if max { v.max_opt() } else { v.min_opt() }).and_then(|b| decimal_bound(b.data(), sc, max))
        }
        Statistics::FixedLenByteArray(v) => {
            let sc = scale?;
            (if max { v.max_opt() } else { v.min_opt() }).and_then(|b| decimal_bound(b.data(), sc, max))
        }
        _ => stat(Some(s), max),
    }
}

/// A byte-stored decimal's bound, moved out by one step past 2^53 (or past 16 bytes) where
/// rounding could have moved it in.
fn decimal_bound(b: &[u8], scale: i32, max: bool) -> Option<f64> {
    if let Some(v) = decimal_i128(b) {
        let y = scale_i128(v, scale)?;
        return Some(if v.unsigned_abs() <= (1u128 << 53) { y } else { step_out(y, max) });
    }
    // Values over 256 significant bytes with a non-zero scale use approximate pow5 scaling, so
    // leave their range unknown rather than risk a bound inside the true extreme.
    let negative = b.first()? & 0x80 != 0;
    let sign = if negative { 0xff } else { 0x00 };
    let sig_len = b.len().saturating_sub(b.iter().position(|&x| x != sign).unwrap_or(b.len()));
    if sig_len > 256 && scale != 0 {
        return None;
    }
    let y = decimal_bytes_scaled(b, scale)?;
    Some(step_out(y, max))
}

fn step_out(v: f64, max: bool) -> f64 {
    if max {
        if v == f64::MAX { f64::MAX } else { v.next_up() }
    } else if v == f64::MIN {
        f64::MIN
    } else {
        v.next_down()
    }
}

fn column_nulls(md: &ParquetMetaData, group: usize, col: usize) -> Option<u64> {
    md.row_groups().get(group)?.columns().get(col)?.statistics()?.null_count_opt()
}

/// A row group's bounding box from its covering statistics.
fn group_extent(md: &ParquetMetaData, g: usize, c: [usize; 4]) -> Option<Extent> {
    let rg = md.row_groups().get(g)?;
    let s = |i: usize, max: bool| stat(rg.columns().get(*c.get(i)?)?.statistics(), max);
    let e = Extent::new(s(0, false)?, s(1, false)?, s(2, true)?, s(3, true)?);
    (!e.is_empty()).then_some(e)
}

/// A row group's box by its geometry column's own statistics: one range, or for a geography whose
/// box crosses the antimeridian the two either side of it (the second empty otherwise).
#[derive(Clone, Copy, Debug, PartialEq)]
struct GroupBox([Extent; 2]);

impl GroupBox {
    fn meets(&self, e: &Extent) -> bool {
        self.0.iter().any(|b| b.intersects(e))
    }

    fn within(&self, e: &Extent) -> bool {
        self.0.iter().filter(|b| !b.is_empty()).all(|b| contains(e, b))
    }

    fn extent(&self) -> Extent {
        self.0[0].union(&self.0[1])
    }
}

/// Row group `g`'s box by the statistics of its geometry column `col` (Parquet's GEOMETRY and
/// GEOGRAPHY types), which bounds every geometry in it that isn't null or empty. `None` when they
/// give no box, or one with a NaN or infinite bound or a minimum past its maximum: the group is
/// then read. A geography's `xmin` past its `xmax` crosses the antimeridian when both longitudes
/// lie in `[-180, 180]` (outside that range the wrapped box is unknown): a group of points alone
/// is bounded on either side of it, but a line or polygon across it is tested by its box in plane,
/// which spans every longitude, so a group that may hold one takes the whole width.
fn native_box(md: &ParquetMetaData, g: usize, col: usize, geography: bool) -> Option<GroupBox> {
    let stats = md.row_groups().get(g)?.columns().get(col)?.geo_statistics()?;
    let b = stats.bounding_box()?;
    let (x0, x1, y0, y1) = (b.get_xmin(), b.get_xmax(), b.get_ymin(), b.get_ymax());
    if [x0, x1, y0, y1].iter().any(|v| !v.is_finite()) || y0 > y1 {
        return None;
    }
    let ranges = match x0 <= x1 {
        true => [Extent::new(x0, y0, x1, y1), Extent::EMPTY],
        false if !geography || !(-180.0..=180.0).contains(&x0) || !(-180.0..=180.0).contains(&x1) => return None,
        false if points_alone(stats) => [Extent::new(x0, y0, 180.0, y1), Extent::new(-180.0, y0, x1, y1)],
        false => [Extent::new(-180.0, y0, 180.0, y1), Extent::EMPTY],
    };
    ranges.iter().any(|r| !r.is_empty()).then_some(GroupBox(ranges))
}

/// Whether statistics say their column holds points alone (ISO WKB type 1, with or without Z or M).
fn points_alone(stats: &parquet::geospatial::statistics::GeospatialStatistics) -> bool {
    stats.geospatial_types().is_some_and(|t| !t.is_empty() && t.iter().all(|&c| c % 1000 == 1))
}

/// The union of every row group's box by the geometry column's own statistics ([`native_box`]),
/// when each has one or holds only null geometries; `None` otherwise, or without row groups.
fn native_extent(md: &ParquetMetaData, col: usize, geography: bool) -> Option<Extent> {
    if md.num_row_groups() == 0 {
        return None;
    }
    (0..md.num_row_groups()).try_fold(Extent::EMPTY, |e, g| match native_box(md, g, col, geography) {
        Some(b) => Some(e.union(&b.extent())),
        None => {
            let rows = u64::try_from(md.row_group(g).num_rows()).ok()?;
            (column_nulls(md, g, col) == Some(rows)).then_some(e)
        }
    })
}

/// Whether `outer` holds all of `inner`.
fn contains(outer: &Extent, inner: &Extent) -> bool {
    outer.min_x <= inner.min_x && outer.min_y <= inner.min_y && outer.max_x >= inner.max_x && outer.max_y >= inner.max_y
}

fn groups_extent(md: &ParquetMetaData, c: [usize; 4]) -> Extent {
    (0..md.num_row_groups()).filter_map(|g| group_extent(md, g, c)).fold(Extent::EMPTY, |a, e| a.union(&e))
}

fn is_text(c: &ColumnDescPtr) -> bool {
    matches!(c.logical_type_ref(), Some(LogicalType::String | LogicalType::Enum | LogicalType::Json))
        || matches!(c.converted_type(), ConvertedType::UTF8 | ConvertedType::ENUM | ConvertedType::JSON)
}

/// The scale of a decimal column (its values are integers × 10^-scale).
fn decimal_scale(c: &ColumnDescPtr) -> Option<i32> {
    match c.logical_type_ref() {
        Some(LogicalType::Decimal(d)) => Some(d.scale),
        _ if c.converted_type() == ConvertedType::DECIMAL => Some(c.type_scale()),
        _ => None,
    }
}

/// A decimal's unscaled value from its big-endian two's complement bytes, as FIXED_LEN_BYTE_ARRAY
/// and BYTE_ARRAY decimals hold it, when it fits 16 bytes (a precision up to 38): longer bytes
/// whose first ones only extend the sign do.
fn decimal_i128(b: &[u8]) -> Option<i128> {
    let (high, low) = b.split_at(b.len().saturating_sub(16));
    let &first = low.first()?;
    let sign = if first & 0x80 == 0 { 0 } else { 0xff };
    if high.iter().any(|&x| x != sign) {
        return None;
    }
    Some(low.iter().fold(if sign == 0 { 0 } else { -1 }, |v: i128, &x| (v << 8) | i128::from(x)))
}

/// Exact powers of ten held without rounding by an `f64` (10^0 to 10^22).
const POW10: [f64; 23] =
    [1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16, 1e17, 1e18, 1e19, 1e20, 1e21, 1e22];

/// `n × 10^-scale` as the nearest finite `f64`, avoiding intermediate factor rounding or underflow.
fn scale_i128(n: i128, scale: i32) -> Option<f64> {
    if n == 0 {
        return Some(0.0);
    }
    if scale == 0 {
        return Some(n as f64);
    }
    if n.unsigned_abs() <= (1u128 << 53) {
        if let Ok(s) = usize::try_from(scale)
            && let Some(&p) = POW10.get(s)
        {
            return Some(n as f64 / p);
        }
        if scale < 0
            && let Some(&p) = POW10.get(usize::try_from(scale.unsigned_abs()).unwrap_or(usize::MAX))
        {
            let v = n as f64 * p;
            return v.is_finite().then_some(v);
        }
    }
    let exp = -i64::from(scale);
    let v: f64 = format!("{n}e{exp}").parse().ok()?;
    v.is_finite().then_some(if v == 0.0 { 0.0 } else { v })
}

/// Converts an unsigned big-endian integer (`mag`, at most 257 bytes) scaled by `10^-scale`
/// (with sign `negative`) to the exact nearest finite `f64`.
fn exact_bytes_scaled(mag: &[u8], negative: bool, scale: i32) -> Option<f64> {
    use std::fmt::Write;
    const BASE: u64 = 1_000_000_000;
    let mut limbs: Vec<u32> = Vec::with_capacity(mag.len() / 3 + 2);
    for &byte in mag {
        let mut carry = u64::from(byte);
        for limb in &mut limbs {
            let v = (u64::from(*limb) << 8) | carry;
            *limb = (v % BASE) as u32;
            carry = v / BASE;
        }
        if carry > 0 {
            limbs.push(carry as u32);
        }
    }
    let Some((&most, rest)) = limbs.split_last() else {
        return Some(0.0);
    };
    let mut text = String::with_capacity(limbs.len().saturating_mul(9).saturating_add(16));
    if negative {
        text.push('-');
    }
    let _ = write!(text, "{most}");
    for &limb in rest.iter().rev() {
        let _ = write!(text, "{limb:09}");
    }
    let exp = -i64::from(scale);
    let _ = write!(text, "e{exp}");
    let v: f64 = text.parse().ok()?;
    v.is_finite().then_some(if v == 0.0 { 0.0 } else { v })
}

/// Splits a positive normal `f64` into `(m, e)` with `m` in `[1.0, 2.0)` and `x = m * 2^e`.
fn split_f64(x: f64) -> (f64, i64) {
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i64 - 1023;
    let m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | (1023u64 << 52));
    (m, e)
}

/// `5^k` as `(m, e)` with `m` in `[1.0, 2.0)` and `5^k ≈ m * 2^e`, without intermediate overflow.
fn pow5(mut k: u32) -> (f64, i64) {
    let (mut rm, mut re) = (1.0f64, 0i64);
    let (mut bm, mut be) = (1.25f64, 2i64);
    while k > 0 {
        if k & 1 != 0 {
            let (m, e) = split_f64(rm * bm);
            (rm, re) = (m, re.saturating_add(be).saturating_add(e));
        }
        k >>= 1;
        if k > 0 {
            let (m, e) = split_f64(bm * bm);
            (bm, be) = (m, be.saturating_mul(2).saturating_add(e));
        }
    }
    (rm, re)
}

/// `m * 2^e` for `m` in `[0.5, 4.0)`, keeping intermediate steps in normal range.
fn scale_pow2(mut m: f64, mut e: i64) -> Option<f64> {
    if e > 1030 {
        return None;
    }
    if e < -1080 {
        return Some(0.0);
    }
    while e > 500 {
        m *= 2f64.powi(500);
        e -= 500;
    }
    while e < -500 {
        m *= 2f64.powi(-500);
        e += 500;
    }
    let v = m * 2f64.powi(i32::try_from(e).unwrap_or(0));
    v.is_finite().then_some(v)
}

/// A big-endian two's complement decimal scaled by `10^-scale` as a finite double. Values up to
/// 256 significant bytes (over 600 decimal digits, covering Decimal128, Decimal256, and extreme
/// scales near `f64::MAX`) are converted to the exact nearest double. Wider values keep the top
/// 16 significant bytes with a sticky bit (nearest double at scale 0, within a few rounding steps
/// for large scales). `None` for no bytes, or past the largest double.
fn decimal_bytes_scaled(b: &[u8], scale: i32) -> Option<f64> {
    if let Some(v) = decimal_i128(b) {
        return scale_i128(v, scale);
    }
    let negative = b.first()? & 0x80 != 0;
    let sign = if negative { 0xff } else { 0x00 };
    let start = b.iter().position(|&x| x != sign).unwrap_or(b.len());
    let sig = b.get(start..)?;
    if sig.is_empty() {
        return None;
    }
    if sig.len() <= 256 {
        if !negative {
            return exact_bytes_scaled(sig, false, scale);
        }
        let mut mag: Vec<u8> = sig.iter().map(|&x| !x).collect();
        let mut carry = 1u16;
        for byte in mag.iter_mut().rev() {
            let sum = u16::from(*byte) + carry;
            *byte = sum as u8;
            carry = sum >> 8;
            if carry == 0 {
                break;
            }
        }
        if carry > 0 {
            mag.insert(0, 1);
        }
        return exact_bytes_scaled(&mag, true, scale);
    }
    let (head, tail) = sig.split_at(sig.len().min(16));
    let exp2 = i64::try_from(tail.len()).unwrap_or(i64::MAX).saturating_mul(8);
    let (mut m, mut e) = if negative {
        let raw = head.iter().fold(0u128, |v, &x| (v << 8) | u128::from(!x));
        if tail.iter().all(|&x| x == 0) {
            match raw.checked_add(1) {
                Some(top) => {
                    let (m, e) = split_f64(top as f64);
                    (m, e.saturating_add(exp2))
                }
                None => (1.0, exp2.saturating_add(128)),
            }
        } else {
            let (m, e) = split_f64((raw | 1) as f64);
            (m, e.saturating_add(exp2))
        }
    } else {
        let raw = head.iter().fold(0u128, |v, &x| (v << 8) | u128::from(x));
        let top = if tail.iter().any(|&x| x != 0) { raw | 1 } else { raw };
        let (m, e) = split_f64(top as f64);
        (m, e.saturating_add(exp2))
    };
    if scale > 0 {
        let (pm, pe) = pow5(scale.unsigned_abs());
        (m, e) = (m / pm, e.saturating_sub(pe).saturating_sub(i64::from(scale)));
    } else if scale < 0 {
        let (pm, pe) = pow5(scale.unsigned_abs());
        (m, e) = (m * pm, e.saturating_add(pe).saturating_add(i64::from(scale.unsigned_abs())));
    }
    let mag = scale_pow2(m, e)?;
    Some(if negative && mag != 0.0 { -mag } else { mag })
}

/// The note for the decimal fields a Double may round (#3539): those stored as 64-bit integers or
/// as bytes whose values, before the scale, pass 2^53 in a row group's statistics, or may (a row
/// group without them, and a precision of more than 15 digits). `cols` holds each field's leaf column.
/// `None` when no field may be rounded.
pub(super) fn rounded_decimals_note(md: &ParquetMetaData, fields: &[Field], cols: &[usize]) -> Option<crate::loss::Note> {
    const EXACT: u64 = 1 << 53;
    let schema = md.file_metadata().schema_descr();
    let counts: Vec<usize> = fields
        .iter()
        .zip(cols)
        .map(|(field, &col)| {
            // Nested columns are read as exact JSON text, never rounded to a Double.
            if field.ty != FieldType::Double {
                return 0;
            }
            let c = schema.column(col);
            let wide = matches!(c.physical_type(), Physical::INT64 | Physical::FIXED_LEN_BYTE_ARRAY | Physical::BYTE_ARRAY);
            if !wide || decimal_scale(&c).is_none() {
                return 0;
            }
            let precision = match c.logical_type_ref() {
                Some(LogicalType::Decimal(d)) => d.precision,
                _ => c.type_precision(),
            };
            // Bounds of no bytes say nothing; past 16 bytes, one is taken to pass.
            let past_bytes = |lo: &[u8], hi: &[u8]| match lo.is_empty() || hi.is_empty() {
                true => precision > 15,
                false => [lo, hi].iter().any(|b| decimal_i128(b).is_none_or(|v| v.unsigned_abs() > u128::from(EXACT))),
            };
            let past = |rg: &parquet::file::metadata::RowGroupMetaData| match rg.columns().get(col).and_then(|m| m.statistics()) {
                Some(Statistics::Int64(v)) => match (v.min_opt(), v.max_opt()) {
                    (Some(lo), Some(hi)) => lo.unsigned_abs() > EXACT || hi.unsigned_abs() > EXACT,
                    _ => precision > 15,
                },
                Some(Statistics::ByteArray(v)) => match (v.min_opt(), v.max_opt()) {
                    (Some(lo), Some(hi)) => past_bytes(lo.data(), hi.data()),
                    _ => precision > 15,
                },
                Some(Statistics::FixedLenByteArray(v)) => match (v.min_opt(), v.max_opt()) {
                    (Some(lo), Some(hi)) => past_bytes(lo.data(), hi.data()),
                    _ => precision > 15,
                },
                _ => precision > 15,
            };
            usize::from(md.row_groups().iter().any(past))
        })
        .collect();
    let n: usize = counts.iter().sum();
    if n == 0 {
        return None;
    }
    let text = format!(
        "{n} decimal column{} may be read rounded ({}): a number field holds whole numbers exactly only up to 2^53 (9007199254740992), before the decimal point is placed",
        if n == 1 { "" } else { "s" },
        crate::io::named_fields(fields, &counts),
    );
    Some(crate::loss::Note::loss(crate::loss::LossCode::ChangedRounded, text))
}

/// What a top-level column not read as a field holds, for the note saying it was left out: a
/// list, map or struct, or a decimal, geometry, INT96 timestamp or binary value.
fn column_kind(t: &parquet::schema::types::Type) -> &'static str {
    let info = t.get_basic_info();
    let logical = info.logical_type_ref();
    if info.has_repetition() && info.repetition() == parquet::basic::Repetition::REPEATED {
        return "list";
    }
    if t.is_group() {
        return match (logical, info.converted_type()) {
            (Some(LogicalType::List), _) | (_, ConvertedType::LIST) => "list",
            (Some(LogicalType::Map), _) | (_, ConvertedType::MAP | ConvertedType::MAP_KEY_VALUE) => "map",
            _ => "struct",
        };
    }
    match (t.get_physical_type(), logical, info.converted_type()) {
        (_, Some(LogicalType::Decimal(_)), _) | (_, _, ConvertedType::DECIMAL) => "decimal",
        (_, Some(LogicalType::Geometry(_) | LogicalType::Geography(_)), _) => "geometry",
        (Physical::INT96, ..) => "INT96 timestamp",
        _ => "binary",
    }
}

/// The unit and UTC adjustment of a time-only column, retained in its ISO text.
fn clock_kind(c: &ColumnDescPtr) -> Option<(parquet::basic::TimeUnit, bool)> {
    use parquet::basic::TimeUnit;
    match (c.logical_type_ref(), c.converted_type()) {
        (Some(LogicalType::Time(t)), _) => Some((t.unit, t.is_adjusted_to_u_t_c)),
        (None, ConvertedType::TIME_MILLIS) => Some((TimeUnit::MILLIS, true)),
        (None, ConvertedType::TIME_MICROS) => Some((TimeUnit::MICROS, true)),
        _ => None,
    }
}

/// A valid time of day, with the fractional digits kept in its text.
fn clock_parts(n: i64, unit: parquet::basic::TimeUnit, utc: bool) -> Option<(i128, i128, usize)> {
    use parquet::basic::TimeUnit;
    let (scale, mut width): (i128, usize) = match unit {
        TimeUnit::MILLIS => (1_000_000, 3),
        TimeUnit::MICROS => (1000, 6),
        TimeUnit::NANOS => (1, 9),
    };
    let ns = i128::from(n) * scale;
    if !(0..86_400_000_000_000).contains(&ns) {
        return None;
    }
    let mut fraction = (ns % 1_000_000_000) / scale;
    if !utc {
        while width > 0 && fraction % 10 == 0 {
            width -= 1;
            fraction /= 10;
        }
    }
    Some((ns / 1_000_000_000, fraction, width))
}

fn clock_text_len(width: usize, utc: bool) -> usize {
    8 + if width > 0 { 1 + width } else { 0 } + usize::from(utc)
}

/// The bytes [`clock_value`] makes of `n` as text, counted without building it.
fn clock_len(n: i64, (unit, utc): (parquet::basic::TimeUnit, bool)) -> Option<usize> {
    clock_parts(n, unit, utc).map(|(_, _, width)| clock_text_len(width, utc))
}

/// A time without a day is text rather than a date. Its fractional precision is retained.
fn clock_value(n: i64, (unit, utc): (parquet::basic::TimeUnit, bool)) -> Value {
    use std::fmt::Write;

    let Some((seconds, fraction, width)) = clock_parts(n, unit, utc) else { return Value::Null };
    let mut text = String::with_capacity(clock_text_len(width, utc));
    let _ = write!(text, "{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60);
    if width > 0 {
        let _ = write!(text, ".{fraction:0width$}");
    }
    if utc {
        text.push('Z');
    }
    Value::Text(text)
}

/// A field type for a top-level column; `None` for types not read (binary, fixed-length, unless
/// they hold decimals).
fn field_type(c: &ColumnDescPtr) -> Option<FieldType> {
    if clock_kind(c).is_some() {
        return Some(FieldType::Text);
    }
    if c.physical_type() == Physical::INT96 {
        return Some(FieldType::DateTime);
    }
    match (c.logical_type_ref(), c.converted_type(), c.physical_type()) {
        (Some(LogicalType::Date), _, Physical::INT32) | (None, ConvertedType::DATE, Physical::INT32) => return Some(FieldType::Date),
        (Some(LogicalType::Timestamp(_)), _, Physical::INT64)
        | (None, ConvertedType::TIMESTAMP_MILLIS | ConvertedType::TIMESTAMP_MICROS, Physical::INT64) => return Some(FieldType::DateTime),
        _ => {}
    }
    Some(match c.physical_type() {
        Physical::BOOLEAN => FieldType::Boolean,
        Physical::INT32 | Physical::INT64 | Physical::FIXED_LEN_BYTE_ARRAY | Physical::BYTE_ARRAY if decimal_scale(c).is_some() => {
            FieldType::Double
        }
        Physical::INT32 | Physical::INT64 => FieldType::Integer,
        Physical::FLOAT | Physical::DOUBLE => FieldType::Double,
        Physical::BYTE_ARRAY if is_text(c) => FieldType::Text,
        _ => return None,
    })
}

/// Reads the rows `take` marks of a flat column, in order (`None` where a row is null). Runs of
/// rows not taken are skipped without being decoded into values, so a sample of a large row
/// group doesn't hold all of it.
fn read_column<T: PqType>(r: &mut ColumnReaderImpl<T>, take: &[bool], max_def: i16) -> Result<Vec<Option<T::T>>> {
    read_column_with(r, take, max_def, &Pace { watch: None }, None, &mut |_| Ok(()))
}

/// A GeoParquet of one GEOMETRY (or GEOGRAPHY) column with no `geo` metadata, a row group a list of
/// geometries (`None` for a null), each group's statistics giving its own box (xmin, xmax, ymin,
/// ymax) from `boxes` (none for `None`) and the types of its geometries, for tests.
#[cfg(test)]
pub(crate) fn native_test_file(groups: &[Vec<Option<crate::Geometry>>], geography: bool, boxes: &[Option<[f64; 4]>]) -> Vec<u8> {
    use parquet::basic::Repetition;
    use parquet::data_type::ByteArrayType;
    use parquet::file::writer::SerializedFileWriter;
    let ty = if geography { LogicalType::geography(None, None) } else { LogicalType::geometry(None) };
    let column = parquet::schema::types::Type::primitive_type_builder("geometry", Physical::BYTE_ARRAY)
        .with_repetition(Repetition::OPTIONAL)
        .with_logical_type(Some(ty))
        .build()
        .unwrap();
    let schema = Arc::new(parquet::schema::types::Type::group_type_builder("schema").with_fields(vec![Arc::new(column)]).build().unwrap());
    let props = Arc::new(parquet::file::properties::WriterProperties::builder().build());
    let mut writer = SerializedFileWriter::new(Vec::new(), schema, props).unwrap();
    for rows in groups {
        let mut group = writer.next_row_group().unwrap();
        let mut column = group.next_column().unwrap().unwrap();
        let values: Vec<ByteArray> = rows.iter().flatten().map(|g| wkb::encode(g).into()).collect();
        let levels: Vec<i16> = rows.iter().map(|g| i16::from(g.is_some())).collect();
        column.typed::<ByteArrayType>().write_batch(&values, Some(&levels), None).unwrap();
        column.close().unwrap();
        group.close().unwrap();
    }
    let bytes = writer.into_inner().unwrap();
    let code = |g: &crate::Geometry| match g {
        crate::Geometry::Point(_) => 1,
        crate::Geometry::MultiPoint(_) => 4,
        crate::Geometry::Line(_) => 5,
        crate::Geometry::Polygon(_) => 6,
    };
    let types: Vec<Vec<i32>> = groups.iter().map(|rows| rows.iter().flatten().map(code).collect()).collect();
    with_native_stats(&bytes, 0, boxes, &types)
}

/// `bytes`, a Parquet file, with the statistics of its column `col` in row group `g` giving the box
/// `boxes[g]` (xmin, xmax, ymin, ymax; none for `None`) and the types of points, for tests: its
/// footer written again, its data as it was.
#[cfg(test)]
pub(crate) fn with_native_boxes(bytes: &[u8], col: usize, boxes: &[Option<[f64; 4]>]) -> Vec<u8> {
    with_native_stats(bytes, col, boxes, &vec![vec![1]; boxes.len()])
}

/// As [`with_native_boxes`], with the types `types[g]` (ISO WKB codes) for row group `g`.
#[cfg(test)]
fn with_native_stats(bytes: &[u8], col: usize, boxes: &[Option<[f64; 4]>], types: &[Vec<i32>]) -> Vec<u8> {
    use parquet::geospatial::{bounding_box::BoundingBox, statistics::GeospatialStatistics};
    let md = SerializedFileReader::new(Bytes::from(bytes.to_vec())).unwrap().metadata().clone();
    let groups = md
        .row_groups()
        .iter()
        .zip(boxes)
        .zip(types)
        .map(|((group, b), t)| {
            let mut columns = group.columns().to_vec();
            let bbox = b.map(|[x0, x1, y0, y1]| BoundingBox::new(x0, x1, y0, y1));
            let mut t = t.clone();
            t.sort_unstable();
            t.dedup();
            let stats = GeospatialStatistics::new(bbox, (!t.is_empty()).then_some(t));
            columns[col] = columns[col].clone().into_builder().set_geo_statistics(Box::new(stats)).build().unwrap();
            group.clone().into_builder().set_column_metadata(columns).build().unwrap()
        })
        .collect();
    let md = ParquetMetaData::new(md.file_metadata().clone(), groups);
    let footer = footer_length(&bytes[bytes.len() - 12..]).unwrap() as usize + 8;
    let mut out = bytes[..bytes.len() - footer].to_vec();
    parquet::file::metadata::ParquetMetaDataWriter::new(&mut out, &md).finish().unwrap();
    out
}

/// Forgets the longest skip this thread has made, for tests.
#[cfg(test)]
pub(crate) fn reset_largest_skip() {
    LARGEST_SKIP.with(|largest| largest.set(0));
}

/// The most values one `skip_records` call was asked to skip on this thread, for tests.
#[cfg(test)]
pub(crate) fn largest_skip() -> usize {
    LARGEST_SKIP.with(std::cell::Cell::get)
}

#[cfg(test)]
thread_local! {
    /// The most values one `skip_records` call was asked to skip on this thread, for tests.
    static LARGEST_SKIP: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The DELTA_BYTE_ARRAY data pages the crate fetched (and so set a decoder up for) on this
    /// thread, for tests.
    static DELTA_PAGES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Forgets the delta pages this thread has fetched, for tests.
#[cfg(test)]
pub(crate) fn reset_delta_pages() {
    DELTA_PAGES.with(|pages| pages.set(0));
}

/// The DELTA_BYTE_ARRAY data pages the crate fetched on this thread, for tests.
#[cfg(test)]
pub(crate) fn delta_pages() -> usize {
    DELTA_PAGES.with(std::cell::Cell::get)
}

/// [`read_column`] reading as `pace` says (an error naming `place`) and asking `charge` about each value
/// it keeps, before the caller copies any: a read that passes its budget stops there.
fn read_column_with<T: PqType>(
    r: &mut ColumnReaderImpl<T>,
    take: &[bool],
    max_def: i16,
    pace: &Pace,
    place: Option<&str>,
    charge: &mut dyn FnMut(&T::T) -> Result<()>,
) -> Result<Vec<Option<T::T>>> {
    read_column_levels(r, take, max_def, pace, place, charge, None)
}

/// The bytes one level of a column inside a list takes while it is read: its definition and
/// repetition levels, kept and in the crate's buffers, and its value slot.
const NESTED_LEVEL_BYTES: usize = 4 * size_of::<i16>() + size_of::<Option<ByteArray>>();

/// The definition and repetition levels of a column inside a list or struct, one of each per value
/// slot read ([`nested`]).
#[derive(Default)]
struct Levels {
    defs: Vec<i16>,
    reps: Vec<i16>,
    /// The column's pages' note, whose levels are held as a read takes them.
    note: Option<Arc<PageNote>>,
}

/// [`read_column_with`], with `levels` given: one slot per level read (`None` where the value is
/// null at some level), each level kept in `levels`.
fn read_column_levels<T: PqType>(
    r: &mut ColumnReaderImpl<T>,
    take: &[bool],
    max_def: i16,
    pace: &Pace,
    place: Option<&str>,
    charge: &mut dyn FnMut(&T::T) -> Result<()>,
    mut levels: Option<&mut Levels>,
) -> Result<Vec<Option<T::T>>> {
    let wanted = take.iter().filter(|&&t| t).count();
    let mut out: Vec<Option<T::T>> = Vec::with_capacity(wanted.min(1 << 24));
    let mut defs = Vec::new();
    let mut reps = Vec::new();
    let mut values = Vec::new();
    let mut got = 0usize;
    let mut i = 0;
    while i < take.len() && got < wanted {
        // Cancel is looked at between runs and between calls, not only between row groups.
        crate::progress::check()?;
        let on = take.get(i).copied().unwrap_or(false);
        let mut j = i;
        while j < take.len() && take.get(j).copied().unwrap_or(false) == on {
            j += 1;
        }
        let mut left = j - i;
        i = j;
        if !on {
            while left > 0 {
                // One call may pass over a whole run (#2913): Cancel is looked at before each.
                crate::progress::check()?;
                let asked = pace.skip(left);
                #[cfg(test)]
                LARGEST_SKIP.with(|largest| largest.set(largest.get().max(asked)));
                let note = levels.as_deref().and_then(|l| l.note.clone());
                if let Some(note) = &note {
                    note.skipping.store(true, Ordering::Relaxed);
                }
                let result = r.skip_records(asked);
                if let Some(note) = &note {
                    note.skipping.store(false, Ordering::Relaxed);
                }
                let (skipped, stopped) = pace.skipped(place, result)?;
                pace.used(skipped);
                left = left.saturating_sub(skipped);
                if skipped < asked && !stopped {
                    return Ok(out);
                }
            }
            continue;
        }
        while left > 0 {
            crate::progress::check()?;
            defs.clear();
            reps.clear();
            values.clear();
            // A page a skip fetched and this read takes from is held now.
            if let Some(note) = levels.as_deref().and_then(|l| l.note.as_deref()) {
                note.hold(note.pending.swap(0, Ordering::Relaxed)).map_err(|e| err_in(place, parquet::errors::ParquetError::General(e)))?;
            }
            let rep_out = if levels.is_some() { Some(&mut reps) } else { None };
            let (records, _, read) =
                r.read_records(pace.take(left), Some(&mut defs), rep_out, &mut values).map_err(|e| err_in(place, e))?;
            if records == 0 {
                return Ok(out);
            }
            got = got.saturating_add(records);
            pace.used(records);
            left = left.saturating_sub(records);
            if max_def == 0 {
                for v in values.drain(..) {
                    charge(&v)?;
                    out.push(Some(v));
                    if let Some(l) = levels.as_deref_mut() {
                        l.defs.push(0);
                        l.reps.push(0);
                    }
                }
            } else {
                let mut it = values.drain(..);
                for (k, d) in defs.iter().take(read).enumerate() {
                    let v = if *d == max_def { it.next() } else { None };
                    if let Some(v) = &v {
                        charge(v)?;
                    }
                    out.push(v);
                    if let Some(l) = levels.as_deref_mut() {
                        l.defs.push(*d);
                        l.reps.push(reps.get(k).copied().unwrap_or(0));
                    }
                }
            }
        }
    }
    Ok(out)
}

/// Native Parquet dates and timestamps, respecting UTC adjustment. Nanoseconds are rounded to the
/// nearest microsecond (cut where that would leave years 1 to 9999); the flag says they were.
/// Legacy converted timestamps are UTC, INT96 is unzoned.
fn temporal_value(c: &ColumnDescPtr, n: i64) -> (Value, bool) {
    use parquet::basic::TimeUnit;
    if field_type(c) == Some(FieldType::Date) {
        return (crate::Date::from_days(n).map(Value::Date).unwrap_or_default(), false);
    }
    let (unit, utc) = match (c.logical_type_ref(), c.converted_type()) {
        (Some(LogicalType::Timestamp(t)), _) => (t.unit, t.is_adjusted_to_u_t_c),
        (None, ConvertedType::TIMESTAMP_MILLIS) => (TimeUnit::MILLIS, true),
        (None, ConvertedType::TIMESTAMP_MICROS) => (TimeUnit::MICROS, true),
        _ => return (Value::Null, false),
    };
    let (rounded, cut, lossy) = match unit {
        TimeUnit::MILLIS => (n.checked_mul(1000), None, false),
        TimeUnit::MICROS => (Some(n), None, false),
        TimeUnit::NANOS => nanos_to_micros(n),
    };
    let at = |v: i64| if utc { crate::DateTime::with_offset(v, 0) } else { crate::DateTime::local(v) };
    match rounded.and_then(at).or_else(|| cut.and_then(at)) {
        Some(t) => (Value::DateTime(t), lossy),
        None => (Value::Null, false),
    }
}

/// Nanoseconds since 1970 as microseconds: rounded to the nearest (halves up), the same cut down
/// for where rounding up would leave the supported years, and whether any were lost.
fn nanos_to_micros(n: i64) -> (Option<i64>, Option<i64>, bool) {
    let (cut, rest) = (n.div_euclid(1000), n.rem_euclid(1000));
    (Some(cut + i64::from(rest >= 500)), Some(cut), rest != 0)
}

/// One decoded column, with invalid non-null dates distinguished from stored nulls. Flags
/// follow sampled row order so only features accepted by the geometry filter are counted.
struct ColumnValues {
    values: Vec<Value>,
    /// Per row: 0, 1 for an invalid date, [`ROUNDED`] for a date-time rounded to the microsecond.
    flags: Vec<u8>,
}
const INVALID: u8 = 1;
const ROUNDED: u8 = 2;
impl ColumnValues {
    /// Returns an accepted feature's value and counts its invalid or rounded date, excluding filtered
    /// rows.
    fn value(&self, row: usize, field: usize, unread: &mut Vec<usize>, rounded: &mut Vec<usize>) -> Value {
        self.note(row, field, unread, rounded);
        self.values.get(row).cloned().unwrap_or_default()
    }

    fn note(&self, row: usize, field: usize, unread: &mut Vec<usize>, rounded: &mut Vec<usize>) {
        match self.flags.get(row) {
            Some(&INVALID) => super::unread_date(unread, field),
            Some(&ROUNDED) => super::unread_date(rounded, field),
            _ => {}
        }
    }
}

/// Reads a field column for the selected rows, keeping date flags for the final filter.
fn read_values(rg: &dyn RowGroupReader, col: usize, take: &[bool], budget: &Budget<'_>) -> Result<ColumnValues> {
    let desc = rg.metadata().column(col).column_descr_ptr();
    let max_def = desc.max_def_level();
    let scale = decimal_scale(&desc);
    // The column's kind, worked out once rather than for each value.
    let clock = clock_kind(&desc);
    let temporal = matches!(field_type(&desc), Some(FieldType::Date | FieldType::DateTime));
    let mut flags = Vec::new();
    let name = rg.metadata().column(col).column_path().string();
    if let Some(scale) = scale.filter(|_| matches!(desc.physical_type(), Physical::FIXED_LEN_BYTE_ARRAY | Physical::BYTE_ARRAY)) {
        // A decimal stored as bytes. A value its bytes can't give (none, or past the largest
        // double) is read as empty and said as one that isn't a number.
        let mut number = |b: Option<&[u8]>| {
            let v = b.map(|b| decimal_bytes_scaled(b, scale));
            flags.push(if matches!(v, Some(None)) { INVALID } else { 0 });
            v.flatten().map(Value::Float).unwrap_or_default()
        };
        let values = match read_binary(rg, col, take, budget, <[u8]>::len, None)? {
            Some(bytes) => bytes.iter().map(|v| number(v.as_ref().map(ByteArray::data))).collect(),
            None => {
                let (reader, note) = column_reader_within(rg, col, budget.limit)?;
                match reader {
                    ColumnReader::FixedLenByteArrayColumnReader(mut r) => {
                        let place = format!("row group {}, column '{name}'", budget.group);
                        note.left.store(budget.left.get(), Ordering::Relaxed);
                        let mut charge = |b: &parquet::data_type::FixedLenByteArray| {
                            budget.charge(b.data().len(), &name)?;
                            note.left.store(budget.left.get(), Ordering::Relaxed);
                            Ok(())
                        };
                        read_column_with(&mut r, take, max_def, &Pace { watch: None }, Some(&place), &mut charge)?
                            .iter()
                            .map(|v| number(v.as_ref().map(|b| b.data())))
                            .collect()
                    }
                    _ => return Err(DataError::Format(format!("GeoParquet: column '{name}' can't be read as decimal bytes"))),
                }
            }
        };
        return Ok(ColumnValues { values, flags });
    }
    let mut int = |v: Option<i64>| {
        flags.push(0u8);
        if let Some(unit) = clock {
            return v
                .map(|n| {
                    let value = clock_value(n, unit);
                    if value.is_null()
                        && let Some(flag) = flags.last_mut()
                    {
                        *flag = INVALID;
                    }
                    value
                })
                .unwrap_or_default();
        }
        if temporal {
            return v
                .map(|i| {
                    let (value, rounded) = temporal_value(&desc, i);
                    if let Some(flag) = flags.last_mut() {
                        *flag = if value.is_null() {
                            INVALID
                        } else if rounded {
                            ROUNDED
                        } else {
                            0
                        };
                    }
                    value
                })
                .unwrap_or_default();
        }
        match (v, scale) {
            (None, _) => Value::Null,
            (Some(i), Some(s)) => match scale_i128(i128::from(i), s) {
                Some(f) => Value::Float(f),
                None => {
                    if let Some(flag) = flags.last_mut() {
                        *flag = INVALID;
                    }
                    Value::Null
                }
            },
            (Some(i), None) => Value::Int(i),
        }
    };
    let values = if let Some(binary) = read_binary(rg, col, take, budget, |bytes| crate::memory::allocation_block(text_len(bytes)), None)? {
        binary.into_iter().map(|v| v.map(|b| Value::Text(parquet_text(b.data()))).unwrap_or_default()).collect()
    } else {
        match column_reader(rg, col)? {
            ColumnReader::BoolColumnReader(mut r) => {
                read_column(&mut r, take, max_def)?.into_iter().map(|v| v.map(Value::Bool).unwrap_or_default()).collect()
            }
            ColumnReader::Int32ColumnReader(mut r) => {
                // A time is charged by its text's length as it is read, before the text is made; a
                // refusal ends the read there.
                let mut charge = |v: &i32| match clock {
                    Some(unit) => {
                        clock_len(i64::from(*v), unit).map_or(Ok(()), |len| budget.charge(crate::memory::allocation_block(len), &name))
                    }
                    None => Ok(()),
                };
                read_column_with(&mut r, take, max_def, &Pace { watch: None }, None, &mut charge)?
                    .into_iter()
                    .map(|v| int(v.map(i64::from)))
                    .collect()
            }
            ColumnReader::Int64ColumnReader(mut r) => {
                let mut charge = |v: &i64| match clock {
                    Some(unit) => clock_len(*v, unit).map_or(Ok(()), |len| budget.charge(crate::memory::allocation_block(len), &name)),
                    None => Ok(()),
                };
                read_column_with(&mut r, take, max_def, &Pace { watch: None }, None, &mut charge)?.into_iter().map(int).collect()
            }
            ColumnReader::Int96ColumnReader(mut r) => read_column(&mut r, take, max_def)?
                .into_iter()
                .map(|v| {
                    flags.push(0u8);
                    v.map(|v| {
                        let words = v.data();
                        let ns = u64::from(words.first().copied().unwrap_or(0)) | (u64::from(words.get(1).copied().unwrap_or(0)) << 32);
                        let day = i64::from(words.get(2).copied().unwrap_or(0)) - 2_440_588;
                        let (rounded, cut, lossy) = nanos_to_micros(ns as i64);
                        let at = |us: Option<i64>| day.checked_mul(86_400_000_000)?.checked_add(us?).and_then(crate::DateTime::local);
                        let t = if ns < 86_400_000_000_000 { at(rounded).or_else(|| at(cut)) } else { None };
                        if let Some(flag) = flags.last_mut() {
                            *flag = if t.is_none() {
                                INVALID
                            } else if lossy {
                                ROUNDED
                            } else {
                                0
                            };
                        }
                        t.map(Value::DateTime).unwrap_or_default()
                    })
                    .unwrap_or_default()
                })
                .collect(),
            ColumnReader::FloatColumnReader(mut r) => {
                read_column(&mut r, take, max_def)?.into_iter().map(|v| v.map(|f| Value::Float(f64::from(f))).unwrap_or_default()).collect()
            }
            ColumnReader::DoubleColumnReader(mut r) => {
                read_column(&mut r, take, max_def)?.into_iter().map(|v| v.map(Value::Float).unwrap_or_default()).collect()
            }
            _ => Vec::new(),
        }
    };
    Ok(ColumnValues { values, flags })
}

/// Longest plain-encoded binary dictionary entry without copying values. Validate lengths
/// and count against the page bytes before using them to bound expansion into owned rows.
/// Checks Cancel between batches of dictionary entries.
fn binary_dictionary_max(bytes: &[u8], count: u32) -> Result<u64> {
    let invalid = || DataError::Format("GeoParquet: invalid binary dictionary".into());
    if u64::from(count) > bytes.len() as u64 / 4 {
        return Err(invalid());
    }
    let mut at = 0usize;
    let mut longest = 0u64;
    for i in 0..count {
        if (i as usize).is_multiple_of(BATCH) {
            crate::progress::check()?;
        }
        let length =
            bytes.get(at..at.saturating_add(4)).and_then(|b| <[u8; 4]>::try_from(b).ok()).map(u32::from_le_bytes).ok_or_else(invalid)?;
        at = at.checked_add(4).and_then(|n| n.checked_add(length as usize)).filter(|&n| n <= bytes.len()).ok_or_else(invalid)?;
        longest = longest.max(u64::from(length));
    }
    Ok(longest)
}

/// Reads a binary column (the WKB geometry), for the rows `take` marks, in order, within `budget`.
fn read_bytes(rg: &dyn RowGroupReader, col: usize, take: &[bool], budget: &Budget<'_>) -> Result<Vec<Option<Vec<u8>>>> {
    match read_binary(rg, col, take, budget, <[u8]>::len, None)? {
        Some(values) => Ok(values.into_iter().map(|v| v.map(|b| b.data().to_vec())).collect()),
        None => Err(DataError::Format("GeoParquet: the geometry column is not binary".into())),
    }
}

/// The bytes `bytes` takes as a `String` made by [`String::from_utf8_lossy`], counted without
/// building it: valid text keeps its length, and each invalid sequence becomes the 3 bytes of
/// U+FFFD, which can be more than it held.
fn text_len(bytes: &[u8]) -> usize {
    bytes.utf8_chunks().map(|c| c.valid().len() + if c.invalid().is_empty() { 0 } else { 3 }).sum()
}

/// Uses the capacity charged before conversion, including for invalid UTF-8.
fn parquet_text(bytes: &[u8]) -> String {
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    let mut text = String::with_capacity(text_len(bytes));
    for chunk in bytes.utf8_chunks() {
        text.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            text.push('\u{fffd}');
        }
    }
    text
}

/// The rows `take` marks of a BYTE_ARRAY column, charging `budget` for each value as it is read,
/// as `size` counts what the caller makes of its bytes, before any is copied (`None` for a column
/// of another type). Only the rows taken count, not the
/// column chunk's size; a page of more than the budget is refused, as the `parquet` crate makes
/// room for a whole page. A column with DELTA_BYTE_ARRAY pages, whose values the decoder builds
/// one by one, or DELTA_LENGTH_BYTE_ARRAY pages, whose length arrays are made as a page is
/// fetched, is read at the [`Pace`] its page size and the budget left allow.
fn read_binary(
    rg: &dyn RowGroupReader,
    col: usize,
    take: &[bool],
    budget: &Budget<'_>,
    size: fn(&[u8]) -> usize,
    levels: Option<&mut Levels>,
) -> Result<Option<Vec<Option<ByteArray>>>> {
    let chunk = rg.metadata().column(col);
    if chunk.column_descr().physical_type() != Physical::BYTE_ARRAY {
        return Ok(None);
    }
    let name = chunk.column_path().string();
    let (reader, note) = column_reader_within(rg, col, budget.limit)?;
    let ColumnReader::ByteArrayColumnReader(mut r) = reader else { return Ok(None) };
    let mut levels = levels;
    if let Some(l) = levels.as_deref_mut() {
        l.note = Some(note.clone());
    }
    // DELTA_LENGTH_BYTE_ARRAY pages are paced too: the decoder makes an array of a page's count
    // when it is fetched, which must see what the values before it were charged.
    let delta = chunk.encodings().any(|e| matches!(e, Encoding::DELTA_BYTE_ARRAY | Encoding::DELTA_LENGTH_BYTE_ARRAY));
    let pace = Pace { watch: delta.then_some((&*note, budget)) };
    let place = format!("row group {}, column '{name}'", budget.group);
    note.left.store(budget.left.get(), Ordering::Relaxed);
    let mut charge = |b: &ByteArray| {
        budget.charge(size(b.data()), &name)?;
        note.left.store(budget.left.get(), Ordering::Relaxed);
        Ok(())
    };
    read_column_levels(&mut r, take, chunk.column_descr().max_def_level(), &pace, Some(&place), &mut charge, levels).map(Some)
}

/// Reads every one of `n` rows of a float or double column as doubles (the covering).
fn read_f64(rg: &dyn RowGroupReader, col: usize, n: usize) -> Result<Vec<Option<f64>>> {
    let max_def = rg.metadata().column(col).column_descr().max_def_level();
    let all = vec![true; n];
    match column_reader(rg, col)? {
        ColumnReader::FloatColumnReader(mut r) => Ok(read_column(&mut r, &all, max_def)?.into_iter().map(|v| v.map(f64::from)).collect()),
        ColumnReader::DoubleColumnReader(mut r) => read_column(&mut r, &all, max_def),
        _ => Ok(Vec::new()),
    }
}

/// Points with a vector each (patch embeddings, such as Earth Index's), read from a GeoParquet by
/// its web address: the points in an extent, and their vectors.
#[derive(Clone, Debug, Default)]
pub struct Vectors {
    /// Each point's longitude and latitude.
    pub points: Vec<(f64, f64)>,
    /// Values a vector.
    pub dims: usize,
    /// The vectors, one after another (`points.len() × dims` values).
    pub values: Vec<f32>,
}

/// The most values one vector may have.
const MAX_DIMS: usize = 8192;
/// The most vector values one read keeps (in all; 4 bytes each).
const MAX_VECTOR_VALUES: usize = if cfg!(target_arch = "wasm32") { 8 << 20 } else { 32 << 20 };

/// The rows of row group `g`, refused when they are more than the `cap` read from one, for a read
/// that can't say it left some out.
fn whole_group(g: usize, rows: i64, cap: usize) -> Result<usize> {
    usize::try_from(rows).ok().filter(|rows| *rows <= cap).ok_or_else(|| {
        DataError::Format(format!(
            "Parquet: row group {g} has {rows} rows, more than the {cap} read from one: write it again with smaller row groups"
        ))
    })
}

/// Reads the points of a GeoParquet in `extent` (longitude/latitude) with the vectors of a list
/// column (`column`, such as `embedding`), from a file by its web address, in longitude/latitude.
/// A file whose geometry column's declaration gives a notice is refused, and so is one with Z or M
/// values, with points that have no place in longitude/latitude or with other geometries, which
/// would be lost without a word. A file whose geometry column's statistics report Z, M or
/// non-point geometries is refused at once; otherwise the geometry of every row group is read (it
/// has no bbox covering, and native bounding-box statistics do not exclude empty points; its whole
/// geometry column must fit [`remote::READ_BUDGET`]) to check every point's placement, then the
/// vectors of those holding points in the extent: at most `max_groups` of them and `max_points`
/// points, or an error saying how many the extent needs. Fails with [`remote::NEED`] until the
/// bytes it needs are fetched (run it with [`remote::drive`]).
pub fn read_vectors(file: &Arc<Remote>, extent: &Extent, column: &str, max_groups: usize, max_points: usize) -> Result<Vectors> {
    read_vectors_with(file, extent, column, (max_groups, max_points), MAX_GROUP_ROWS)
}

/// [`read_vectors`], reading at most `group_rows` rows of a row group: a group with more is an
/// error, not one whose last rows' points are quietly left out.
fn read_vectors_with(file: &Arc<Remote>, extent: &Extent, column: &str, limits: (usize, usize), group_rows: usize) -> Result<Vectors> {
    let (max_groups, max_points) = limits;
    let reader = remote_reader(file)?;
    let md = reader.metadata();
    let schema = md.file_metadata().schema_descr();
    let leaf = |pred: &dyn Fn(&ColumnDescPtr) -> bool| (0..schema.num_columns()).find(|&i| pred(&schema.column(i)));
    let geometry = declared::Column::find(md)?;
    // A caller gets points alone, so what can't be read without a word is refused. Edges are no
    // matter to points.
    let said = |n: &&crate::loss::Note| n.loss != Some(crate::loss::LossCode::ApproximatedCurve);
    if let Some(note) = geometry.notes.iter().find(said).map(|n| n.as_str()) {
        return Err(DataError::Format(format!("GeoParquet: {note}")));
    }
    if geometry.unknown_crs {
        return Err(DataError::Format("GeoParquet: the file says its coordinate system is unknown".into()));
    }
    let (geom, to_lonlat) = (geometry.leaf, geometry.reproject.t.as_ref());
    let prefix = format!("{column}.");
    let vec_col = leaf(&|c| {
        c.path().string().starts_with(&prefix) && c.max_rep_level() == 1 && matches!(c.physical_type(), Physical::FLOAT | Physical::DOUBLE)
    })
    .ok_or_else(|| DataError::Format(format!("GeoParquet: no list column '{column}' of numbers")))?;
    // Each row group's geometry types by its statistics, where they give them: points alone, without
    // Z or M (ISO WKB type 1), or the file is refused, as a read of its rows would be.
    let types = |g: usize| md.row_group(g).columns().get(geom).and_then(|c| c.geo_statistics()).and_then(|s| s.geospatial_types());
    if let Some(t) = (0..md.num_row_groups()).filter_map(types).flatten().find(|&&t| t != 1) {
        let what = if t % 1000 == 1 {
            "points with Z or M values, which aren't read here"
        } else {
            "geometries that aren't single points, which aren't read here"
        };
        return Err(DataError::Format(format!("GeoParquet: its statistics say it holds {what}")));
    }
    // Native bounding-box statistics leave out empty geometries, and neither null counts nor type
    // lists tell `POINT EMPTY` apart, so every row group's geometry column is decoded to check
    // placement; only row groups holding points in the extent fetch their vector column.
    let groups: Vec<usize> = (0..md.num_row_groups()).collect();
    let geom_bytes = groups.iter().map(|&g| chunks_size(md, g, &[geom])).fold(0u64, u64::saturating_add);
    if geom_bytes > remote::READ_BUDGET {
        return Err(DataError::Format(format!(
            "GeoParquet: its geometry ({} MiB) is too large to read in place (limit {} MiB): use a smaller file",
            geom_bytes.div_ceil(1 << 20),
            remote::READ_BUDGET >> 20
        )));
    }
    if !want_chunks(file, md, &groups, &[geom])? {
        return Err(remote::need());
    }
    // The points in the extent, by row group.
    let decoded = std::cell::LazyCell::new(max_decoded_bytes);
    let mut found: Vec<(usize, Vec<(usize, (f64, f64))>)> = Vec::new();
    let mut total = 0usize;
    let mut hit = 0usize;
    let (mut zm, mut unplaced, mut others) = (0usize, 0usize, 0usize);
    for &g in &groups {
        crate::progress::check()?;
        let rg = reader.get_row_group(g).map_err(err)?;
        let rows = whole_group(g, rg.metadata().num_rows(), group_rows)?;
        let geoms = read_bytes(rg.as_ref(), geom, &vec![true; rows], &Budget::new(*decoded, g))?;
        if geoms.len() != rows {
            return Err(DataError::Format(format!("GeoParquet: row group {g} has columns shorter than its rows")));
        }
        let inside: Vec<(usize, (f64, f64))> = geoms
            .iter()
            .enumerate()
            .filter_map(|(r, b)| match b.as_deref().and_then(wkb::decode) {
                Some(crate::Geometry::Point(c)) => {
                    zm += usize::from(b.as_deref().is_some_and(wkb::has_zm));
                    let Some(c) = to_lonlat
                        .map_or(Some(c), |t| t.to_lonlat(c))
                        .filter(|c| c.is_finite() && !Extent::new(c.x, c.y, c.x, c.y).beyond_lonlat())
                    else {
                        unplaced += 1;
                        return None;
                    };
                    extent.contains(c).then_some((r, (c.x, c.y)))
                }
                // One that can't be read is as lost as one with no place.
                None if b.is_some() => {
                    unplaced += 1;
                    None
                }
                Some(_) => {
                    others += 1;
                    None
                }
                None => None,
            })
            .collect();
        if !inside.is_empty() {
            total = total.saturating_add(inside.len());
            hit += 1;
            // Past the limits the points are only counted, for the error.
            if total <= max_points && hit <= max_groups {
                found.push((g, inside));
            }
        }
    }
    if unplaced > 0 {
        return Err(DataError::Format(format!("GeoParquet: {unplaced} of its rows have no place in longitude/latitude that can be read")));
    }
    if others > 0 {
        return Err(DataError::Format(format!("GeoParquet: {others} of its geometries aren't single points, which aren't read here")));
    }
    if zm > 0 {
        return Err(DataError::Format(format!("GeoParquet: {zm} of its points have Z or M values, which aren't read here")));
    }
    if hit > max_groups || total > max_points {
        return Err(DataError::Format(format!("the area holds {total} points in {hit} row groups, more than are {READ_AT_ONCE}: zoom in")));
    }
    let used: Vec<usize> = found.iter().map(|(g, _)| *g).collect();
    if !want_chunks(file, md, &used, &[vec_col])? {
        return Err(remote::need());
    }
    let mut out = Vectors::default();
    for (g, inside) in &found {
        let rg = reader.get_row_group(*g).map_err(err)?;
        // Every group in `found` passed `whole_group` above.
        let rows = usize::try_from(rg.metadata().num_rows()).unwrap_or(0);
        let mut take = vec![false; rows];
        for (r, _) in inside {
            if let Some(t) = take.get_mut(*r) {
                *t = true;
            }
        }
        let lists = read_lists(rg.as_ref(), vec_col, &take)?;
        for (r, p) in inside {
            let Some(v) = lists.get(*r) else { continue };
            if out.dims == 0 && !v.is_empty() && v.len() <= MAX_DIMS {
                out.dims = v.len();
            }
            if v.len() == out.dims && out.dims > 0 {
                if out.values.len().saturating_add(v.len()) > MAX_VECTOR_VALUES {
                    return Err(DataError::Format(format!(
                        "the area's vectors hold more than {MAX_VECTOR_VALUES} values, more than are {READ_AT_ONCE}: zoom in"
                    )));
                }
                out.points.push(*p);
                out.values.extend_from_slice(v);
            }
        }
    }
    Ok(out)
}

/// Reads a list column of numbers over the rows of a row group (`take.len()` of them): each row's
/// values for the rows `take` marks, empty for the others (whose values are passed over, not
/// kept) and for a null or empty list.
fn read_lists(rg: &dyn RowGroupReader, col: usize, take: &[bool]) -> Result<Vec<Vec<f32>>> {
    let n = take.len();
    let desc = rg.metadata().column(col).column_descr_ptr();
    let max_def = desc.max_def_level();
    let mut out: Vec<Vec<f32>> = Vec::with_capacity(n.min(1 << 20));
    let (mut defs, mut reps) = (Vec::new(), Vec::new());
    // Values kept over the row group: bounded, so a crafted file can't fill memory.
    let mut budget = 1usize << 24;
    macro_rules! lists {
        ($r:expr, $conv:expr) => {{
            let mut values = Vec::new();
            let mut left = n;
            while left > 0 {
                defs.clear();
                reps.clear();
                values.clear();
                let (records, _, levels) = $r.read_records(left.min(BATCH), Some(&mut defs), Some(&mut reps), &mut values).map_err(err)?;
                if records == 0 {
                    break;
                }
                left = left.saturating_sub(records);
                let mut it = values.drain(..);
                let mut kept = false;
                for (d, r) in defs.iter().zip(&reps).take(levels) {
                    if *r == 0 {
                        kept = take.get(out.len()).copied().unwrap_or(false);
                        out.push(Vec::new());
                    }
                    if *d == max_def
                        && let Some(v) = it.next()
                        && kept
                        && let Some(last) = out.last_mut()
                    {
                        budget = budget.checked_sub(1).ok_or_else(|| DataError::Format("GeoParquet: lists too long to read".into()))?;
                        last.push($conv(v));
                    }
                }
            }
        }};
    }
    match column_reader(rg, col)? {
        ColumnReader::FloatColumnReader(mut r) => lists!(r, |v: f32| v),
        ColumnReader::DoubleColumnReader(mut r) => lists!(r, |v: f64| v as f32),
        _ => return Err(DataError::Format("GeoParquet: the list column holds no numbers".into())),
    }
    Ok(out)
}

/// Rows per row group written, at most.
pub(crate) const WRITE_GROUP_ROWS: usize = 65_536;

/// About how many bytes of rows ([`group_row_bytes`]) a row group written holds, at most: a group
/// of huge polygons ends before [`WRITE_GROUP_ROWS`] rows, as the writer holds a group's converted
/// geometry and its encoded columns until it is written. A row larger than this is a group alone.
pub(crate) const WRITE_GROUP_BYTES: usize = 128 << 20;

#[cfg(test)]
std::thread_local! {
    /// A smaller [`WRITE_GROUP_BYTES`] for a test on this thread.
    static GROUP_BYTES: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// [`WRITE_GROUP_BYTES`], or a test's own.
fn write_group_bytes() -> usize {
    #[cfg(test)]
    if let Some(bytes) = GROUP_BYTES.with(std::cell::Cell::get) {
        return bytes;
    }
    WRITE_GROUP_BYTES
}

/// What a row comes to in a row group being written, about: 16 bytes a coordinate of `geometry`
/// (the row's geometry as the file takes it) and 8 for each height and measure, the text of its
/// `text` columns ([`text_columns`]) and 8 bytes for each of its `width` values. From what the row holds, not how, so a layer in
/// memory and its rows as features are cut into the same groups. WKB's headers (9 bytes a
/// geometry or part, 4 a ring) are left out: beside 16 bytes a coordinate they count only for
/// geometries of a few coordinates, which come nowhere near the bound.
pub(crate) fn group_row_bytes(row: crate::RowRef<'_>, geometry: Option<&crate::Geometry>, text: &[usize], width: usize) -> usize {
    let coords = geometry.map_or(0, crate::Geometry::coord_count);
    group_row_bytes_with_coords(row, coords, text, width)
}

/// [`group_row_bytes`] given the row's coordinate count directly, without building its geometry.
pub(crate) fn group_row_bytes_with_coords(row: crate::RowRef<'_>, coords: usize, text: &[usize], width: usize) -> usize {
    let text = text.iter().fold(0usize, |n, &k| match row.value(k) {
        crate::ValueRef::Text(s) => n.saturating_add(s.len()),
        _ => n,
    });
    let (z, m) = row.zm_lists();
    let values = usize::from(z.is_some()) + usize::from(m.is_some());
    coords.saturating_mul(16 + 8 * values).saturating_add(text).saturating_add(width.saturating_mul(8))
}

/// The columns of `fields` holding text, which [`group_row_bytes`] reads.
pub(crate) fn text_columns(fields: &[Field]) -> Vec<usize> {
    fields.iter().enumerate().filter(|(_, f)| f.ty == FieldType::Text).map(|(k, _)| k).collect()
}

/// Where the row group starting at row `start` of `len` ends: after [`WRITE_GROUP_ROWS`] rows, or
/// before the row that would take it past [`WRITE_GROUP_BYTES`], `bytes` giving each row's size.
/// A group has at least one row. It looks at no Cancel: sizing a group is a short step beside
/// encoding it, which looks at Cancel as it goes.
pub(crate) fn group_end(start: usize, len: usize, bytes: impl Fn(usize) -> usize) -> usize {
    let (mut end, mut held, most) = (start, 0usize, write_group_bytes());
    while end < len && end - start < WRITE_GROUP_ROWS {
        let more = held.saturating_add(bytes(end));
        if end > start && more > most {
            break;
        }
        (end, held) = (end + 1, more);
    }
    end
}

/// The GeoParquet version a file is written as.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GeoParquetVersion {
    /// 1.1: the geometry as plain binary WKB, which more readers know, with a bbox covering column.
    #[default]
    V1_1,
    /// 2.0: the geometry column takes Parquet's GEOMETRY type, its coordinate system inline, and
    /// each row group's statistics give its bounding box and geometry types, which readers prune
    /// row groups by in place of a covering.
    V2_0,
}

/// How a GeoParquet is written: its version, and whether it keeps a bbox covering column.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ParquetLayout {
    pub version: GeoParquetVersion,
    /// The bbox covering column, whose rows' boxes let a reader skip rows as well as row groups:
    /// `None` for the version's default, kept in 1.1 and left out in 2.0.
    pub covering: Option<bool>,
    /// Rows written in Hilbert order of their boxes' centres, so each row group covers a small
    /// area and a reader of one area skips more of the file: `None` for the version's default,
    /// in 2.0 and not in 1.1. Only a layer held in memory is reordered.
    pub spatial_order: Option<bool>,
}

impl ParquetLayout {
    /// What the file holds of heights and measures: 1.1 has no place for measures.
    pub fn zm_held(&self) -> crate::ZmHeld {
        match self.version {
            GeoParquetVersion::V1_1 => crate::ZmHeld::HeightsOrNan,
            GeoParquetVersion::V2_0 => crate::ZmHeld::Both,
        }
    }

    /// Whether the file keeps a bbox covering column.
    pub fn covering(&self) -> bool {
        self.covering.unwrap_or(self.version == GeoParquetVersion::V1_1)
    }

    /// Whether the rows are written in Hilbert order.
    pub fn spatial_order(&self) -> bool {
        self.spatial_order.unwrap_or(self.version == GeoParquetVersion::V2_0)
    }
}

/// A column name not taken by a field (`base`, else `base_1`, `base_2`, …).
fn free_name(fields: &[Field], base: &str) -> String {
    let taken = |n: &str| fields.iter().any(|f| f.name.eq_ignore_ascii_case(n));
    if !taken(base) {
        return base.to_string();
    }
    (1..).map(|i| format!("{base}_{i}")).find(|n| !taken(n)).unwrap_or_else(|| base.to_string())
}

/// The ISO WKB code of a geometry's type as written, without Z or M.
fn wkb_type_code(g: &crate::Geometry) -> i32 {
    match g {
        crate::Geometry::Point(_) => 1,
        crate::Geometry::MultiPoint(_) => 4,
        crate::Geometry::Line(_) => 5,
        crate::Geometry::Polygon(_) => 6,
    }
}

/// [`wkb_type_code`] of a geometry written with the heights and measures `zm`: a thousand more with
/// heights, two thousand with measures, three with both.
fn wkb_type_code_with(g: &crate::Geometry, zm: Option<&Zm>) -> i32 {
    let (z, m) = zm.map_or((false, false), |zm| (zm.z().is_some(), zm.m().is_some()));
    wkb_type_code(g) + 1000 * (i32::from(z) + 2 * i32::from(m))
}

/// The GeoParquet name of the ISO WKB type `code`, one [`wkb_type_code_with`] gives.
fn type_name_with(code: i32) -> String {
    let dims = match code / 1000 {
        1 => " Z",
        2 => " M",
        3 => " ZM",
        _ => "",
    };
    format!("{}{dims}", type_name(code % 1000))
}

/// The GeoParquet name of the ISO WKB type `code`, one RustGIS writes.
fn type_name(code: i32) -> &'static str {
    match code {
        1 => "Point",
        2 => "LineString",
        3 => "Polygon",
        4 => "MultiPoint",
        5 => "MultiLineString",
        _ => "MultiPolygon",
    }
}

/// Writes a dataset as GeoParquet 1.1 (WGS 84 longitude/latitude, WKB geometry, Zstd level 3), with a
/// `bbox` covering column so readers can skip rows and row groups by extent. A table without
/// geometry is written as plain Parquet.
pub fn write(ds: &crate::Dataset) -> Result<Vec<u8>> {
    write_in(ds, Crs::LonLat)
}

/// As [`write`], for a dataset whose coordinates are in `crs`, which the geometry column's `crs`
/// says ([`projjson`]); refused for a system it can't say.
pub fn write_in(ds: &crate::Dataset, crs: Crs) -> Result<Vec<u8>> {
    write_features(ds.geometry_type, &ds.fields, FileCrs::of(ds, crs), Vec::new(), &mut |add| {
        ds.features.visit_rows_by(WRITE_GROUP_ROWS, add)
    })
    .map(|(bytes, _, _)| bytes)
}

/// The GeoParquet `crs` (PROJJSON) of a system other than longitude/latitude, which GeoParquet
/// takes when a column has none. Only a system with an EPSG code: its PROJJSON carries the code,
/// which every release of RustGIS reads ([`crs_code`]), where one without would be read as
/// longitude/latitude. `None` for one without a code, or one terrio-crs can't write.
pub(crate) fn projjson(crs: Crs) -> Option<serde_json::Value> {
    let code = u32::from(crs.epsg());
    if code == 0 || crs == Crs::LonLat {
        return None;
    }
    let text = terrio_crs::SpatialRef::from_epsg(code).ok()?.to_projjson().ok()?;
    let value: serde_json::Value = serde_json::from_str(&text).ok()?;
    (crs_id_code(Some(&value)) == Some(code)).then_some(value)
}

/// Why a GeoParquet can't be written in `crs` ([`projjson`] has none for it).
pub(crate) fn projjson_refusal(crs: Crs) -> String {
    match crs.epsg() {
        0 => "it has no EPSG code; give the system as an EPSG code".to_string(),
        code => format!("RustGIS can't write a PROJJSON definition of EPSG:{code}"),
    }
}

/// An Integer column's value, `None` for one it can't hold: a whole float fits; a fraction, a
/// float out of range or text that isn't a whole number would lose its value.
pub(super) fn int_cell(value: ValueRef<'_>) -> Option<i64> {
    match value {
        ValueRef::Int(x) => Some(x),
        ValueRef::Bool(b) => Some(i64::from(b)),
        ValueRef::Float(x) if x.fract() == 0.0 && x.abs() < 9.0e18 => Some(x as i64),
        ValueRef::Text(s) => s.trim().parse().ok(),
        _ => None,
    }
}

/// A Boolean column's value, `None` for one it can't hold (text, a float).
pub(super) fn bool_cell(value: ValueRef<'_>) -> Option<bool> {
    match value {
        ValueRef::Bool(b) => Some(b),
        ValueRef::Int(x) => Some(x != 0),
        _ => None,
    }
}

/// A timestamp column has one zone policy. A mixed zoned/unzoned column is written as ISO
/// text so no assumption is invented; a wholly zoned column is normalized to UTC.
#[derive(Default)]
struct DateLayout {
    modes: Vec<u8>,
    offsets: Vec<usize>,
    counts: Vec<usize>,
}
impl DateLayout {
    /// Accumulates the column's zone policy without keeping any rows; the export feed is replayable.
    fn add<'a>(&mut self, fields: &[Field], rows: impl IntoIterator<Item = crate::RowRef<'a>>) -> Result<()> {
        self.modes.resize(fields.len(), 0);
        self.offsets.resize(fields.len(), 0);
        self.counts.resize(fields.len(), 0);
        for (i, row) in rows.into_iter().enumerate() {
            if i.is_multiple_of(BATCH) {
                crate::progress::check()?;
            }
            for (k, _f) in fields.iter().enumerate().filter(|(_, f)| f.ty == FieldType::DateTime) {
                if let Some(t) = row.get(k).and_then(datetime_cell) {
                    self.modes[k] |= if t.offset().is_some() { 2 } else { 1 };
                    self.offsets[k] += usize::from(t.offset().is_some_and(|o| o != 0));
                    self.counts[k] += 1;
                }
            }
        }
        Ok(())
    }
    /// Counts each representation change and names its fields for the user-facing export notice,
    /// each after `target: ` (nothing before it when `target` is empty: the caller adds the path).
    /// An offset left out is a value lost; ISO text keeps the value.
    fn notes(&self, fields: &[Field], target: &str) -> Vec<crate::loss::Note> {
        let target: String = target.chars().map(crate::io::dbf_notice_char).collect();
        let target = if target.is_empty() { String::new() } else { format!("{target}: ") };
        let mut notes = Vec::new();
        let utc: Vec<usize> = self.offsets.iter().enumerate().map(|(k, &n)| if self.modes.get(k) == Some(&2) { n } else { 0 }).collect();
        let text: Vec<usize> = self.counts.iter().enumerate().map(|(k, &n)| if self.modes.get(k) == Some(&3) { n } else { 0 }).collect();
        for (counts, what, lost) in [
            (&utc, "date-times were written in UTC without their original offsets", true),
            (&text, "date-times were written as ISO text because their column mixes zoned and unzoned values", false),
        ] {
            let n: usize = counts.iter().sum();
            if n > 0 {
                let text = format!("{target}{n} {what}, in {}", crate::io::named_fields(fields, counts));
                notes.push(if lost {
                    crate::loss::Note::loss(crate::loss::LossCode::DroppedValue, text)
                } else {
                    crate::loss::Note::plain(text)
                });
            }
        }
        notes
    }
}

/// Values accepted by a native timestamp column; a Date is its unzoned midnight.
fn datetime_cell(v: ValueRef<'_>) -> Option<crate::DateTime> {
    match v {
        ValueRef::DateTime(t) => Some(t),
        ValueRef::Date(d) => Some(crate::DateTime::from_date(d)),
        ValueRef::Text(s) => crate::DateTime::parse(s),
        _ => None,
    }
}

/// Values accepted by a native date column, without dropping a time or a zone.
fn date_cell(v: ValueRef<'_>) -> Option<crate::Date> {
    match v {
        ValueRef::Date(d) => Some(d),
        ValueRef::DateTime(t) if t.is_date() => Some(t.date()),
        ValueRef::Text(s) => crate::DateTime::parse(s).filter(|t| t.is_date()).map(|t| t.date()),
        _ => None,
    }
}

/// Whether the GeoParquet writer writes `value` as null in a column of type `ty` although it
/// isn't null (in a Double column: text that isn't a number, NaN or an infinity).
fn unfit(ty: FieldType, value: ValueRef<'_>) -> bool {
    !value.is_null()
        && match ty {
            FieldType::Integer => int_cell(value).is_none(),
            FieldType::Double => value.as_f64().is_none(),
            FieldType::Boolean => bool_cell(value).is_none(),
            FieldType::Date => date_cell(value).is_none(),
            FieldType::DateTime => datetime_cell(value).is_none(),
            FieldType::Text => false,
        }
}

/// The notice for values a GeoParquet export wrote as null because their column's type couldn't
/// hold them, given the count per field (as `write_features` returns); `None` when there are
/// none. Names the first five fields.
pub fn unfit_note(fields: &[Field], counts: &[usize], target: &str) -> Option<crate::loss::Note> {
    let total = counts.iter().fold(0usize, |a, n| a.saturating_add(*n));
    if total == 0 {
        return None;
    }
    let named: Vec<&str> = fields.iter().zip(counts).filter(|(_, n)| **n > 0).map(|(f, _)| f.name.as_str()).collect();
    // Names and the target flattened and bounded as the Shapefile notices' are, on one line.
    let list: Vec<String> = named.iter().take(5).map(|n| format!("'{}'", crate::io::dbf_notice_name(n))).collect();
    let more = if named.len() > 5 { format!(" and {} more", named.len() - 5) } else { String::new() };
    let what = if total == 1 {
        "1 value couldn't be written as its column's type and was".to_string()
    } else {
        format!("{total} values couldn't be written as their columns' types and were")
    };
    let target: String = target.chars().map(crate::io::dbf_notice_char).collect();
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedValue,
        format!("{target}: {what} written as null, in {}{more}", list.join(", ")),
    ))
}

/// Export notices for the whole of `ds`: unfit values and timestamp representation changes.
/// Cancellation omits notices; the following writer's check returns the cancellation error.
pub fn values_note(ds: &crate::Dataset, target: &str) -> Option<crate::loss::Note> {
    let mut counts = vec![0usize; ds.fields.len()];
    let mut layout = DateLayout::default();
    layout.add(&ds.fields, ds.features.rows()).ok()?;
    {
        for row in ds.features.rows() {
            crate::progress::check().ok()?;
            for ((field, value), n) in ds.fields.iter().zip(row.values()).zip(counts.iter_mut()) {
                if unfit(field.ty, value) {
                    *n = n.saturating_add(1);
                }
            }
        }
    }
    // One notice: the values written as null, then how date-times are written; coded when either
    // loses a value.
    let said: Vec<crate::loss::Note> =
        unfit_note(&ds.fields, &counts, target).into_iter().chain(layout.notes(&ds.fields, target)).collect();
    let loss = said.iter().find_map(|n| n.loss);
    (!said.is_empty()).then(|| {
        let text = said.iter().map(|n| n.text.as_str()).collect::<Vec<_>>().join("; ");
        match loss {
            Some(code) => crate::loss::Note::loss(code, text),
            None => crate::loss::Note::plain(text),
        }
    })
}

/// Writes GeoParquet to `out`: the features `feed` hands to the function it is given, a run at
/// a time, their attributes named by `fields`. Each run is written as row groups of at most
/// `WRITE_GROUP_ROWS` rows and about [`WRITE_GROUP_BYTES`], so only one run is held (a run's
/// last group can be smaller, and a streamed export's groups end with its chunks); the geometry
/// types and bounding box the `geo` metadata gives are gathered as the rows go and written with
/// the footer.
/// Timestamp columns require replaying the feed before writing, to select one Parquet timezone
/// flag per column without buffering the source. That pass checks Cancel but counts no writes.
/// Returns the writer, the values each field couldn't hold, and the notes on date-times, which
/// name no file: the caller says the path.
///
/// A large row group's columns are encoded on up to [`crate::threads::max`] threads, and the
/// group's encoded columns are then held until it is written; on one thread, one at a time.
/// Cancel is looked at between columns: one column's encoding is a step without a check.
pub(crate) fn write_features<W: std::io::Write + Send>(
    geometry_type: GeometryType,
    fields: &[Field],
    crs: FileCrs,
    out: W,
    feed: &mut dyn FnMut(&mut dyn FnMut(&[Feature]) -> Result<()>) -> Result<()>,
) -> Result<(W, Vec<usize>, Vec<crate::loss::Note>)> {
    write_features_on(crate::threads::max(), ParquetLayout::default(), geometry_type, fields, &crs, out, feed)
}

/// [`write_features`], laid out as `layout` says.
pub(crate) fn write_features_laid<W: std::io::Write + Send>(
    layout: ParquetLayout,
    geometry_type: GeometryType,
    fields: &[Field],
    crs: FileCrs,
    out: W,
    feed: &mut dyn FnMut(&mut dyn FnMut(&[Feature]) -> Result<()>) -> Result<()>,
) -> Result<(W, Vec<usize>, Vec<crate::loss::Note>)> {
    write_features_on(crate::threads::max(), layout, geometry_type, fields, &crs, out, feed)
}

/// [`write_features`] with a large row group's columns encoded on at most `threads` threads.
fn write_features_on<W: std::io::Write + Send>(
    threads: usize,
    layout: ParquetLayout,
    geometry_type: GeometryType,
    fields: &[Field],
    crs: &FileCrs,
    out: W,
    feed: &mut dyn FnMut(&mut dyn FnMut(&[Feature]) -> Result<()>) -> Result<()>,
) -> Result<(W, Vec<usize>, Vec<crate::loss::Note>)> {
    let (text, width) = (text_columns(fields), fields.len());
    write_groups_on(threads, layout, geometry_type, fields, crs, out, &mut |geometry, add| {
        feed(&mut |features| {
            let size = |i: usize| features.get(i).map_or(0, |f| group_row_bytes(f.as_row(), f.geometry.as_ref(), &text, width));
            let mut start = 0;
            while start < features.len() {
                // The pass that lays out the date-time columns doesn't depend on where groups end.
                let end = if geometry { group_end(start, features.len(), size) } else { group_end(start, features.len(), |_| 0) };
                add(&features.get(start..end).unwrap_or_default())?;
                start = end;
            }
            Ok(())
        })
    })
}

/// [`write_features`] of a layer in memory: each row group's rows are read where the layer keeps
/// them, and only their geometry is converted ([`crate::io::Placing`]) when the file is in another
/// system, so neither a group's rows as features nor a converted copy of the layer is made. In
/// spatial order ([`ParquetLayout::spatial_order`]) the rows are taken in Hilbert order of their
/// boxes' centres in the layer's own system ([`crate::hilbert::order`], 8 bytes a row).
pub(crate) fn write_layer<W: std::io::Write + Send>(
    ds: &crate::Dataset,
    crs: Crs,
    layout: ParquetLayout,
    placing: &mut crate::io::Placing<'_>,
    out: W,
) -> Result<(W, Vec<usize>, Vec<crate::loss::Note>)> {
    write_layer_on(crate::threads::max(), ds, crs, layout, placing, out)
}

/// [`write_layer`] using at most `threads` threads.
fn write_layer_on<W: std::io::Write + Send>(
    threads: usize,
    ds: &crate::Dataset,
    crs: Crs,
    layout: ParquetLayout,
    placing: &mut crate::io::Placing<'_>,
    out: W,
) -> Result<(W, Vec<usize>, Vec<crate::loss::Note>)> {
    let order =
        if layout.spatial_order() && ds.geometry_type != GeometryType::None { Some(crate::hilbert::order(&ds.features)?) } else { None };
    if placing.is_unconverted() && threads > 1 && !cfg!(target_arch = "wasm32") {
        return write_unconverted_layer_on(threads, layout, ds, &FileCrs::of(ds, crs), order.as_deref(), out);
    }
    write_groups_on(threads, layout, ds.geometry_type, &ds.fields, &FileCrs::of(ds, crs), out, &mut |geometry, add| {
        placing.visit_groups(ds, order.as_deref(), geometry, add)
    })
}

/// A slice of a layer's rows, optionally indexed through a spatial `order`, read directly from
/// `ds.features` without copying rows or geometries.
struct DatasetSlice<'a> {
    features: &'a crate::Features,
    order: Option<&'a [usize]>,
    range: std::ops::Range<usize>,
}

impl GroupRows for DatasetSlice<'_> {
    fn len(&self) -> usize {
        self.range.len()
    }

    fn row(&self, i: usize) -> Option<crate::RowRef<'_>> {
        let pos = self.range.start.checked_add(i).filter(|&p| p < self.range.end)?;
        let idx = match self.order {
            Some(order) => *order.get(pos)?,
            None => pos,
        };
        self.features.row(idx)
    }
}

/// Writes an unconverted in-memory dataset, encoding batches of row groups in parallel across
/// `threads` threads within [`crate::memory::thread_scratch`] and splicing them in exact group
/// order so the output is bit-identical to one thread.
fn write_unconverted_layer_on<W: std::io::Write + Send>(
    threads: usize,
    laid: ParquetLayout,
    ds: &crate::Dataset,
    crs: &FileCrs,
    order: Option<&[usize]>,
    out: W,
) -> Result<(W, Vec<usize>, Vec<crate::loss::Note>)> {
    let len = order.map_or(ds.features.len(), <[usize]>::len);
    let (text, width) = (text_columns(&ds.fields), ds.fields.len());
    let row_size = |i: usize| {
        let idx = match order {
            Some(order) => match order.get(i) {
                Some(&idx) => idx,
                None => return 0,
            },
            None => i,
        };
        ds.features.row(idx).map_or(0, |r| group_row_bytes_with_coords(r, r.coord_count(), &text, width))
    };
    let mut ranges: Vec<(std::ops::Range<usize>, usize, usize)> = Vec::new();
    let mut start = 0;
    while start < len {
        crate::progress::check()?;
        let end = group_end(start, len, row_size);
        let held = (start..end).map(row_size).fold(0usize, usize::saturating_add);
        let widest = if text.is_empty() {
            0
        } else {
            let mut col_text = vec![0usize; text.len()];
            for i in start..end {
                let idx = match order {
                    Some(order) => match order.get(i) {
                        Some(&idx) => idx,
                        None => continue,
                    },
                    None => i,
                };
                if let Some(row) = ds.features.row(idx) {
                    for (slot, &k) in col_text.iter_mut().zip(text.iter()) {
                        if let crate::ValueRef::Text(s) = row.value(k) {
                            *slot = slot.saturating_add(s.len());
                        }
                    }
                }
            }
            col_text.into_iter().max().unwrap_or(0)
        };
        let encoder_each = (end - start).saturating_mul(COLUMN_ROW_BYTES).saturating_add(widest).max(1);
        ranges.push((start..end, held, encoder_each));
        start = end;
    }
    let scratch_budget = crate::memory::thread_scratch();
    // Fall back to `write_groups_on` when there is at most one group or any single group's encoded
    // columns plus one active column encoder cannot fit in `thread_scratch`: when a group exceeds
    // the scratch budget, run `write_groups_on` on 1 thread so columns stream serially.
    let exceeds_scratch = ranges.iter().any(|(_, held, each)| held.saturating_add(*each) > scratch_budget);
    if ranges.len() <= 1 || exceeds_scratch {
        let fallback_threads = if exceeds_scratch { 1 } else { threads };
        return write_groups_on(fallback_threads, laid, ds.geometry_type, &ds.fields, crs, out, &mut |_, add| {
            for (range, _, _) in &ranges {
                add(&DatasetSlice { features: &ds.features, order, range: range.clone() })?;
            }
            Ok(())
        });
    }

    let mut date_layout = DateLayout::default();
    if ds.fields.iter().any(|f| f.ty == FieldType::DateTime) {
        for (range, _, _) in &ranges {
            let slice = DatasetSlice { features: &ds.features, order, range: range.clone() };
            for s in (0..slice.len()).step_by(BATCH) {
                date_layout.add(&ds.fields, (s..slice.len().min(s.saturating_add(BATCH))).filter_map(|i| slice.row(i)))?;
            }
        }
    }
    let mut state = ParquetWriterState::new(laid, ds.geometry_type, &ds.fields, &date_layout, crs, out)?;
    let parts = state.group.parts();
    let n_parts = parts.len();
    let mut at = 0;
    while at < ranges.len() {
        crate::progress::check()?;
        // Choose how many row groups fit in `thread_scratch` together with the active column
        // encoders' working buffers (at least one group, at most `threads`).
        let mut batch_end = at + 1;
        let (mut batch_held, mut max_each) = ranges.get(at).map_or((0, 1), |(_, h, e)| (*h, *e));
        while batch_end < ranges.len() && batch_end - at < threads {
            let (next_held, next_each) = ranges.get(batch_end).map_or((0, 1), |(_, h, e)| (*h, *e));
            let cand_held = batch_held.saturating_add(next_held);
            let cand_each = max_each.max(next_each);
            let cand_tasks = (batch_end + 1 - at).saturating_mul(n_parts);
            let cand_workers = threads.min(cand_tasks).max(1);
            if cand_held.saturating_add(cand_workers.saturating_mul(cand_each)) > scratch_budget {
                break;
            }
            batch_held = cand_held;
            max_each = cand_each;
            batch_end += 1;
        }
        let batch = ranges.get(at..batch_end).unwrap_or_default();
        let slices: Vec<DatasetSlice<'_>> =
            batch.iter().map(|(r, _, _)| DatasetSlice { features: &ds.features, order, range: r.clone() }).collect();
        let total_rows: usize = slices.iter().map(GroupRows::len).sum();
        crate::progress::step(total_rows)?;
        let total_tasks = slices.len().saturating_mul(n_parts);
        let encoder_budget = scratch_budget.saturating_sub(batch_held);
        let max_workers = (encoder_budget / max_each.max(1)).max(1);
        let worker_count = threads.min(total_tasks).min(max_workers).max(1);
        let encoded = on_threads(total_tasks, worker_count, &|task| {
            let g_idx = task / n_parts;
            let p_idx = task % n_parts;
            match (slices.get(g_idx), parts.get(p_idx)) {
                (Some(slice), Some(&part)) => state.group.encode(part, slice),
                _ => Err(DataError::Format("GeoParquet: a column part out of range".into())),
            }
        })?;
        let mut iter = encoded.into_iter();
        for _ in 0..slices.len() {
            let mut rg = state.writer.next_row_group().map_err(err)?;
            for part in &parts {
                let done = iter.next().ok_or_else(|| DataError::Format("GeoParquet: missing encoded column".into()))?;
                state.accum.append_part(&mut rg, *part, done)?;
            }
            rg.close().map_err(err)?;
        }
        at = batch_end;
    }
    state.finish(&ds.fields)
}

/// The rows of a row group as its columns are encoded from them: features, or a layer's rows
/// read where it keeps them ([`crate::io::LayerRows`]).
pub(crate) trait GroupRows: Sync {
    /// How many rows the group has.
    fn len(&self) -> usize;
    /// Row `i`, its values as the file takes them.
    fn row(&self, i: usize) -> Option<crate::RowRef<'_>>;
    /// Row `i`'s geometry built into `out` to reuse its allocations across rows.
    fn geometry_into<'s>(&'s self, i: usize, out: &'s mut Option<crate::Geometry>) -> Option<&'s crate::Geometry> {
        self.row(i).and_then(|r| r.geometry_into(out))
    }
    /// Row `i`'s bounding box, empty without a geometry.
    fn extent(&self, i: usize) -> Extent {
        self.row(i).map_or(Extent::EMPTY, crate::RowRef::extent)
    }
    /// The heights and measures of the vertices of row `i`'s geometry as the file takes it.
    fn held_zm(&self, i: usize) -> Option<Cow<'_, Zm>> {
        self.row(i)?.zm()
    }
    /// [`GroupRows::held_zm`] as a file whose geometries have measures only when `measures` holds
    /// them. The first pass over a group checks that there is one for each vertex
    /// ([`GroupRows::check_zm`]).
    fn zm(&self, i: usize, measures: bool) -> Option<Cow<'_, Zm>> {
        let zm = self.held_zm(i)?;
        if measures || zm.m().is_none() {
            return Some(zm);
        }
        Zm::new(Some(zm.z()?.to_vec()), None).ok().map(Cow::Owned)
    }

    /// Refuses heights or measures that aren't one for each vertex of `g`, row `i`'s geometry as
    /// written.
    fn check_zm(&self, i: usize, g: &crate::Geometry) -> Result<()> {
        match self.held_zm(i) {
            Some(zm) if zm.vertices() != g.coord_count() => Err(DataError::Format(
                "GeoParquet: a geometry's heights or measures aren't one for each vertex, so nothing was written".into(),
            )),
            _ => Ok(()),
        }
    }
}

impl GroupRows for &[Feature] {
    fn len(&self) -> usize {
        <[Feature]>::len(self)
    }

    fn row(&self, i: usize) -> Option<crate::RowRef<'_>> {
        self.get(i).map(Feature::as_row)
    }
}

/// [`write_features_on`], the rows given a row group at a time, each of at most
/// [`WRITE_GROUP_ROWS`] rows and about [`WRITE_GROUP_BYTES`]. `feed` is told whether the pass
/// reads the rows' geometry: the pass that only lays out the date-time columns doesn't, so a feed
/// that converts it needn't.
fn write_groups_on<W: std::io::Write + Send>(
    threads: usize,
    laid: ParquetLayout,
    geometry_type: GeometryType,
    fields: &[Field],
    crs: &FileCrs,
    out: W,
    feed: &mut dyn FnMut(bool, &mut dyn FnMut(&dyn GroupRows) -> Result<()>) -> Result<()>,
) -> Result<(W, Vec<usize>, Vec<crate::loss::Note>)> {
    let mut layout = DateLayout::default();
    if fields.iter().any(|f| f.ty == FieldType::DateTime) {
        feed(false, &mut |rows| {
            for start in (0..rows.len()).step_by(BATCH) {
                layout.add(fields, (start..rows.len().min(start.saturating_add(BATCH))).filter_map(|i| rows.row(i)))?;
            }
            Ok(())
        })?;
    }
    let mut state = ParquetWriterState::new(laid, geometry_type, fields, &layout, crs, out)?;
    let parts = state.group.parts();
    feed(true, &mut |rows| {
        crate::progress::step(rows.len())?;
        // A large group's columns are encoded apart on several threads and spliced into the file
        // in schema order: the same bytes whichever thread encoded them. On one thread each is
        // written before the next is encoded, so only one is held, and an output with a limit
        // (a browser download) stops at the column that passes it.
        let at_once = encode_threads(rows, parts.len(), threads);
        if at_once <= 1 {
            let mut rg = state.writer.next_row_group().map_err(err)?;
            for &part in &parts {
                crate::progress::check()?;
                let done = state.group.encode(part, rows)?;
                state.accum.append_part(&mut rg, part, done)?;
            }
            rg.close().map_err(err)?;
        } else {
            let encoded = on_threads(parts.len(), at_once, &|k| match parts.get(k) {
                Some(&part) => state.group.encode(part, rows),
                None => Err(DataError::Format("GeoParquet: a column part out of range".into())),
            })?;
            let mut rg = state.writer.next_row_group().map_err(err)?;
            for (&part, done) in parts.iter().zip(encoded) {
                state.accum.append_part(&mut rg, part, done)?;
            }
            rg.close().map_err(err)?;
        }
        Ok(())
    })?;
    state.finish(fields)
}

/// File-level metadata accumulated across row groups as their encoded columns are appended.
struct WriteAccum {
    types: Vec<i32>,
    extent: Extent,
    heights: Range,
    measures: Range,
    unfit_counts: Vec<usize>,
}

impl WriteAccum {
    fn new(fields: usize) -> Self {
        Self {
            types: Vec::new(),
            extent: Extent::EMPTY,
            heights: Range::default(),
            measures: Range::default(),
            unfit_counts: vec![0; fields],
        }
    }

    fn append_part<W: std::io::Write + Send>(
        &mut self,
        rg: &mut parquet::file::writer::SerializedRowGroupWriter<'_, W>,
        part: Part,
        done: Encoded,
    ) -> Result<()> {
        if let Part::Field(i) = part
            && let Some(c) = self.unfit_counts.get_mut(i)
        {
            *c = c.saturating_add(done.unfit);
        }
        if let Some(meta) = done.geom_meta {
            for t in meta.types {
                if !self.types.contains(&t) {
                    self.types.push(t);
                }
            }
            self.extent = self.extent.union(&meta.extent);
            self.heights.merge(meta.heights);
            self.measures.merge(meta.measures);
        }
        for (bytes, close) in done.columns {
            crate::progress::check()?;
            rg.append_column(&bytes, close).map_err(err)?;
        }
        Ok(())
    }
}

/// Shared state for writing a GeoParquet file row group by row group (or in parallel batches).
struct ParquetWriterState<'a, W: std::io::Write + Send> {
    writer: parquet::file::writer::SerializedFileWriter<W>,
    group: GroupWriter<'a>,
    geom_name: String,
    bbox_name: String,
    crs_json: Option<serde_json::Value>,
    accum: WriteAccum,
}

impl<'a, W: std::io::Write + Send> ParquetWriterState<'a, W> {
    fn new(
        laid: ParquetLayout,
        geometry_type: GeometryType,
        fields: &'a [Field],
        layout: &'a DateLayout,
        crs: &FileCrs,
        out: W,
    ) -> Result<Self> {
        use parquet::basic::{Compression, Encoding, Repetition, ZstdLevel};
        use parquet::file::properties::WriterProperties;
        use parquet::file::writer::SerializedFileWriter;
        use parquet::schema::types::{ColumnPath, Type};

        let has_geom = geometry_type != GeometryType::None;
        // Before anything is written: a system the file couldn't say would be read as degrees.
        let crs_json = match (crs.crs(), crs.compound_projjson()) {
            _ if !has_geom => None,
            (_, Some(compound)) => Some(compound.clone()),
            (Crs::LonLat, None) => None,
            (other, None) => Some(
                projjson(other)
                    .ok_or_else(|| DataError::Unsupported(format!(".parquet in {}: {}", other.label(), projjson_refusal(other))))?,
            ),
        };
        let geom_name = free_name(fields, "geometry");
        let bbox_name = free_name(fields, "bbox");
        let (covering, native) = (has_geom && laid.covering(), laid.version == GeoParquetVersion::V2_0);
        let prim = |name: &str, t: Physical, rep: Repetition, logical: Option<LogicalType>| {
            Type::primitive_type_builder(name, t).with_repetition(rep).with_logical_type(logical).build().map(Arc::new).map_err(err)
        };
        let mut cols = Vec::new();
        if has_geom {
            // 2.0: Parquet's GEOMETRY type, with the system inline as PROJJSON (none: OGC:CRS84).
            let ty = native.then(|| LogicalType::geometry(crs_json.as_ref().map(serde_json::Value::to_string)));
            cols.push(prim(&geom_name, Physical::BYTE_ARRAY, Repetition::OPTIONAL, ty)?);
        }
        if covering {
            let corners = ["xmin", "ymin", "xmax", "ymax"]
                .iter()
                .map(|k| prim(k, Physical::DOUBLE, Repetition::REQUIRED, None))
                .collect::<Result<Vec<_>>>()?;
            cols.push(Arc::new(
                Type::group_type_builder(&bbox_name).with_repetition(Repetition::OPTIONAL).with_fields(corners).build().map_err(err)?,
            ));
        }
        for (k, f) in fields.iter().enumerate() {
            cols.push(match f.ty {
                FieldType::Integer => prim(&f.name, Physical::INT64, Repetition::OPTIONAL, None)?,
                FieldType::Double => prim(&f.name, Physical::DOUBLE, Repetition::OPTIONAL, None)?,
                FieldType::Boolean => prim(&f.name, Physical::BOOLEAN, Repetition::OPTIONAL, None)?,
                FieldType::Date => prim(&f.name, Physical::INT32, Repetition::OPTIONAL, Some(LogicalType::Date))?,
                FieldType::DateTime if layout.modes.get(k) != Some(&3) => prim(
                    &f.name,
                    Physical::INT64,
                    Repetition::OPTIONAL,
                    Some(LogicalType::timestamp(layout.modes.get(k) == Some(&2), parquet::basic::TimeUnit::MICROS)),
                )?,
                FieldType::Text | FieldType::DateTime => {
                    prim(&f.name, Physical::BYTE_ARRAY, Repetition::OPTIONAL, Some(LogicalType::String))?
                }
            });
        }
        let schema = Arc::new(Type::group_type_builder("schema").with_fields(cols).build().map_err(err)?);

        let mut props = WriterProperties::builder()
            .set_compression(Compression::ZSTD(ZstdLevel::try_new(3).map_err(err)?))
            .set_created_by("RustGIS".to_string());
        if covering {
            // Keep the covering for range reads; split its doubles into byte streams so Zstd can
            // compress their shared exponent bytes without rounding any coordinate values.
            for corner in ["xmin", "ymin", "xmax", "ymax"] {
                let path = ColumnPath::new(vec![bbox_name.clone(), corner.to_string()]);
                props = props.set_column_dictionary_enabled(path.clone(), false).set_column_encoding(path, Encoding::BYTE_STREAM_SPLIT);
            }
        }
        let props = Arc::new(props.build());
        let leaves = parquet::schema::types::SchemaDescriptor::new(schema.clone());
        let writer = SerializedFileWriter::new(out, schema, props.clone()).map_err(err)?;
        let group = GroupWriter { fields, layout, has_geom, covering, native, leaves, props };
        Ok(Self { writer, group, geom_name, bbox_name, crs_json, accum: WriteAccum::new(fields.len()) })
    }

    fn finish(mut self, fields: &[Field]) -> Result<(W, Vec<usize>, Vec<crate::loss::Note>)> {
        use parquet::file::metadata::KeyValue;
        // A run cancelled during the last row group gets no footer either.
        crate::progress::check()?;
        if self.group.has_geom {
            let mut types: Vec<String> = self.accum.types.into_iter().map(type_name_with).collect();
            types.sort_unstable();
            let e = self.accum.extent;
            let mut col = serde_json::json!({"encoding": "WKB", "geometry_types": types});
            if self.group.covering {
                col["covering"] = serde_json::json!({"bbox": {
                    "xmin": [self.bbox_name, "xmin"], "ymin": [self.bbox_name, "ymin"],
                    "xmax": [self.bbox_name, "xmax"], "ymax": [self.bbox_name, "ymax"],
                }});
            }
            if let Some(bbox) = metadata_bbox(&e, self.accum.heights, self.accum.measures) {
                col["bbox"] = bbox;
            }
            if let Some(c) = self.crs_json {
                col["crs"] = c;
            }
            let version = if self.group.native { "2.0.0" } else { "1.1.0" };
            let geo = serde_json::json!({"version": version, "primary_column": self.geom_name, "columns": {self.geom_name.clone(): col}});
            self.writer.append_key_value_metadata(KeyValue::new("geo".to_string(), geo.to_string()));
        }
        // Without a target: the caller says the path the export is written to.
        Ok((self.writer.into_inner().map_err(err)?, self.accum.unfit_counts, self.group.layout.notes(fields, "")))
    }
}

/// One part of a row group's columns, encoded on its own: the geometry, its four box corners, or
/// a field.
#[derive(Clone, Copy)]
enum Part {
    Geometry,
    Corners,
    Field(usize),
}

/// File-level geometry metadata gathered while encoding a row group's geometry column.
struct GeomMeta {
    types: Vec<i32>,
    extent: Extent,
    heights: Range,
    measures: Range,
}

/// A part encoded: its column chunks in schema order, as Parquet bytes with what closing each
/// column gave, and the values written as null because a field's type couldn't hold them.
struct Encoded {
    columns: Vec<(Bytes, parquet::column::writer::ColumnCloseResult)>,
    unfit: usize,
    geom_meta: Option<GeomMeta>,
}

/// What encoding a row group's columns needs: the schema's leaves and the writer's settings.
struct GroupWriter<'a> {
    fields: &'a [Field],
    layout: &'a DateLayout,
    has_geom: bool,
    /// The geometry's box corners have their columns (a bbox covering).
    covering: bool,
    /// The geometry column is Parquet's GEOMETRY type, whose statistics give each row group's box.
    native: bool,
    leaves: parquet::schema::types::SchemaDescriptor,
    props: parquet::file::properties::WriterPropertiesPtr,
}

/// Cells (rows × columns) in a row group below which its columns are encoded on one thread.
const PARALLEL_CELLS: usize = 1 << 18;
/// Bytes a row takes in a thread's buffers for a column, beside its text: the value, its
/// definition level and the encoder's share.
const COLUMN_ROW_BYTES: usize = 128;

impl GroupWriter<'_> {
    /// The group's parts, in schema order.
    fn parts(&self) -> Vec<Part> {
        let geometry =
            [(self.has_geom, Part::Geometry), (self.covering, Part::Corners)].into_iter().filter_map(|(has, p)| has.then_some(p));
        geometry.chain((0..self.fields.len()).map(Part::Field)).collect()
    }

    /// The leaf column at `k` in the schema.
    fn leaf(&self, k: usize) -> Result<ColumnDescPtr> {
        (k < self.leaves.num_columns())
            .then(|| self.leaves.column(k))
            .ok_or_else(|| DataError::Format("GeoParquet: the schema ended early".into()))
    }

    /// Encodes `part` of the group `rows`.
    fn encode(&self, part: Part, rows: &dyn GroupRows) -> Result<Encoded> {
        use parquet::data_type::{BoolType, ByteArrayType, DoubleType, Int32Type, Int64Type};
        /// The present values of an optional column and its definition levels.
        fn levels<T>(values: impl Iterator<Item = Option<T>>) -> (Vec<T>, Vec<i16>) {
            let (mut vals, mut defs) = (Vec::new(), Vec::new());
            for v in values {
                defs.push(i16::from(v.is_some()));
                vals.extend(v);
            }
            (vals, defs)
        }
        let first_field = usize::from(self.has_geom) + if self.covering { 4 } else { 0 };
        match part {
            Part::Geometry => {
                let n = rows.len();
                let mut wkb_buf = Vec::new();
                let mut spans: Vec<(usize, usize)> = Vec::with_capacity(n);
                let mut defs: Vec<i16> = Vec::with_capacity(n);
                let mut geom_scratch = None;
                let mut types: Vec<i32> = Vec::new();
                let mut extent = Extent::EMPTY;
                let (mut heights, mut measures) = (Range::default(), Range::default());
                for i in 0..n {
                    match rows.geometry_into(i, &mut geom_scratch) {
                        Some(g) => {
                            rows.check_zm(i, g)?;
                            let zm = rows.zm(i, self.native);
                            let t = wkb_type_code_with(g, zm.as_deref());
                            if !types.contains(&t) {
                                types.push(t);
                            }
                            extent = extent.union(&g.extent());
                            heights.add(zm.as_deref().and_then(Zm::z));
                            measures.add(zm.as_deref().and_then(Zm::m));
                            let start = wkb_buf.len();
                            wkb::encode_with_into(g, zm.as_deref(), &mut wkb_buf);
                            spans.push((start, wkb_buf.len()));
                            defs.push(1);
                        }
                        None => defs.push(0),
                    }
                }
                let slab = Bytes::from(wkb_buf);
                let vals: Vec<ByteArray> = spans.into_iter().map(|(s, e)| ByteArray::from(slab.slice(s..e))).collect();
                let (bytes, mut closed) =
                    self.column(0, &mut |c| c.typed::<ByteArrayType>().write_batch(&vals, Some(&defs), None).map(drop))?;
                if self.native {
                    let stats = Box::new(build_geo_statistics(extent, heights, measures, types.clone()));
                    closed.metadata = closed.metadata.into_builder().set_geo_statistics(stats).build().map_err(err)?;
                }
                Ok(Encoded { columns: vec![(bytes, closed)], unfit: 0, geom_meta: Some(GeomMeta { types, extent, heights, measures }) })
            }
            Part::Corners => {
                // A feature's bounding box, `None` without geometry (or with an empty one).
                let boxes: Vec<Option<Extent>> = (0..rows.len())
                    .map(|i| {
                        let e = rows.extent(i);
                        (!e.is_empty()).then_some(e)
                    })
                    .collect();
                let columns = (0..4)
                    .map(|corner| {
                        crate::progress::check()?;
                        let (vals, defs) = levels(boxes.iter().map(|b| {
                            b.map(|e| match corner {
                                0 => e.min_x,
                                1 => e.min_y,
                                2 => e.max_x,
                                _ => e.max_y,
                            })
                        }));
                        self.column(1 + corner, &mut |c| c.typed::<DoubleType>().write_batch(&vals, Some(&defs), None).map(drop))
                    })
                    .collect::<Result<Vec<_>>>()?;
                Ok(Encoded { columns, unfit: 0, geom_meta: None })
            }
            Part::Field(i) => {
                let f = self.fields.get(i).ok_or_else(|| DataError::Format("GeoParquet: a field out of range".into()))?;
                // A value the column's type can't hold is written as null, and counted: the values
                // that aren't null less those written.
                let (mut values, mut written) = (0usize, 0usize);
                let column = self.column(first_field + i, &mut |c| {
                    written = match f.ty {
                        FieldType::Integer => {
                            let (v, d) = levels(cells(rows, i, &mut values).map(int_cell));
                            c.typed::<Int64Type>().write_batch(&v, Some(&d), None)?;
                            v.len()
                        }
                        FieldType::Double => {
                            let (v, d) = levels(cells(rows, i, &mut values).map(ValueRef::as_f64));
                            c.typed::<DoubleType>().write_batch(&v, Some(&d), None)?;
                            v.len()
                        }
                        FieldType::Boolean => {
                            let (v, d) = levels(cells(rows, i, &mut values).map(bool_cell));
                            c.typed::<BoolType>().write_batch(&v, Some(&d), None)?;
                            v.len()
                        }
                        FieldType::Date => {
                            let (v, d) = levels(cells(rows, i, &mut values).map(|v| date_cell(v).map(crate::Date::days)));
                            c.typed::<Int32Type>().write_batch(&v, Some(&d), None)?;
                            v.len()
                        }
                        FieldType::DateTime if self.layout.modes.get(i) != Some(&3) => {
                            let (v, d) = levels(cells(rows, i, &mut values).map(|v| datetime_cell(v).map(crate::DateTime::micros)));
                            c.typed::<Int64Type>().write_batch(&v, Some(&d), None)?;
                            v.len()
                        }
                        FieldType::Text | FieldType::DateTime => {
                            let n = rows.len();
                            let mut buf = Vec::new();
                            let mut spans: Vec<(usize, usize)> = Vec::with_capacity(n);
                            let mut defs: Vec<i16> = Vec::with_capacity(n);
                            for v in cells(rows, i, &mut values) {
                                match v {
                                    ValueRef::Null => defs.push(0),
                                    v if unfit(f.ty, v) => defs.push(0),
                                    ValueRef::Text(s) => {
                                        let start = buf.len();
                                        buf.extend_from_slice(s.as_bytes());
                                        spans.push((start, buf.len()));
                                        defs.push(1);
                                    }
                                    v => {
                                        use std::io::Write;
                                        let start = buf.len();
                                        let _ = write!(&mut buf, "{v}");
                                        spans.push((start, buf.len()));
                                        defs.push(1);
                                    }
                                }
                            }
                            let slab = Bytes::from(buf);
                            let v: Vec<ByteArray> = spans.into_iter().map(|(s, e)| ByteArray::from(slab.slice(s..e))).collect();
                            c.typed::<ByteArrayType>().write_batch(&v, Some(&defs), None)?;
                            v.len()
                        }
                    };
                    Ok(())
                })?;
                Ok(Encoded { columns: vec![column], unfit: values.saturating_sub(written), geom_meta: None })
            }
        }
    }

    /// The leaf column at `k` encoded by `write` into a buffer of its own, which the file
    /// writer splices in as it is.
    fn column(
        &self,
        k: usize,
        write: &mut dyn FnMut(&mut parquet::file::writer::SerializedColumnWriter<'_>) -> parquet::errors::Result<()>,
    ) -> Result<(Bytes, parquet::column::writer::ColumnCloseResult)> {
        encode_column(self.leaf(k)?, &self.props, write)
    }
}

/// The leaf column `descr` encoded by `write` into a buffer of its own, which a file writer
/// splices in as it is (`append_column`), with its metadata to set more on first.
pub(crate) fn encode_column(
    descr: parquet::schema::types::ColumnDescPtr,
    props: &parquet::file::properties::WriterPropertiesPtr,
    write: &mut dyn FnMut(&mut parquet::file::writer::SerializedColumnWriter<'_>) -> parquet::errors::Result<()>,
) -> Result<Chunk> {
    let mut one = encode_columns(vec![descr], props, &mut |writers| match writers.first_mut() {
        Some(c) => write(c),
        None => Ok(()),
    })?;
    one.pop().ok_or_else(|| DataError::Format("GeoParquet: a column wasn't encoded".into()))
}

/// A leaf column's encoded chunk and its metadata ([`encode_column`]).
pub(crate) type Chunk = (Bytes, parquet::column::writer::ColumnCloseResult);

/// [`encode_column`] for several leaf columns `descrs` written together by `write`, each into a
/// buffer of its own, in the order given: so a pass over the rows can fill them all.
pub(crate) fn encode_columns(
    descrs: Vec<parquet::schema::types::ColumnDescPtr>,
    props: &parquet::file::properties::WriterPropertiesPtr,
    write: &mut dyn FnMut(&mut [parquet::file::writer::SerializedColumnWriter<'_>]) -> parquet::errors::Result<()>,
) -> Result<Vec<Chunk>> {
    use parquet::file::writer::{SerializedColumnWriter, SerializedPageWriter, TrackedWrite};
    let mut sinks: Vec<TrackedWrite<Vec<u8>>> = descrs.iter().map(|_| TrackedWrite::new(Vec::new())).collect();
    let mut closed: Vec<Option<parquet::column::writer::ColumnCloseResult>> = descrs.iter().map(|_| None).collect();
    {
        let mut writers = Vec::with_capacity(descrs.len());
        for ((descr, sink), slot) in descrs.into_iter().zip(sinks.iter_mut()).zip(closed.iter_mut()) {
            let pages = Box::new(SerializedPageWriter::new(sink));
            let inner = parquet::column::writer::get_column_writer(descr, props.clone(), pages);
            writers.push(SerializedColumnWriter::new(
                inner,
                Some(Box::new(move |r| {
                    *slot = Some(r);
                    Ok(())
                })),
            ));
        }
        write(&mut writers).map_err(err)?;
        for c in writers {
            c.close().map_err(err)?;
        }
    }
    sinks
        .into_iter()
        .zip(closed)
        .map(|(sink, closed)| {
            let closed = closed.ok_or_else(|| DataError::Format("GeoParquet: a column closed without its metadata".into()))?;
            Ok((Bytes::from(sink.into_inner().map_err(err)?), closed))
        })
        .collect()
}

/// Builds Parquet `GeospatialStatistics` from an accumulated bounding box, Z/M ranges, and WKB
/// type codes.
fn build_geo_statistics(
    extent: Extent,
    heights: Range,
    measures: Range,
    mut types: Vec<i32>,
) -> parquet::geospatial::statistics::GeospatialStatistics {
    use parquet::geospatial::{bounding_box::BoundingBox, statistics::GeospatialStatistics};
    types.sort_unstable();
    let bbox = (!extent.is_empty()).then(|| {
        let xy = BoundingBox::new(extent.min_x, extent.max_x, extent.min_y, extent.max_y);
        let xyz = heights.0.map_or(xy.clone(), |(low, high)| xy.with_zrange(low, high));
        measures.0.map_or(xyz.clone(), |(low, high)| xyz.with_mrange(low, high))
    });
    GeospatialStatistics::new(bbox, (!types.is_empty()).then_some(types))
}

/// A row group's statistics of its geometry column (Parquet's GEOMETRY type): the box of its
/// geometries that aren't empty, and the ISO WKB codes of the types of all of them, as written
/// (each given with its geometry, and the heights and measures written with it). Set on the column
/// as it is closed: the `parquet` crate leaves them to an accumulator built only with its `geospatial`
/// feature or registered once for the whole process, which whatever writes a GEOMETRY column first
/// would fix.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn geo_statistics<'g, G: std::borrow::Borrow<crate::Geometry>>(
    geometries: impl Iterator<Item = (G, Option<Cow<'g, Zm>>, i32)>,
) -> parquet::geospatial::statistics::GeospatialStatistics {
    let mut extent = Extent::EMPTY;
    let mut types: Vec<i32> = Vec::new();
    let (mut heights, mut measures) = (Range::default(), Range::default());
    for (g, zm, code) in geometries {
        extent = extent.union(&g.borrow().extent());
        heights.add(zm.as_deref().and_then(Zm::z));
        measures.add(zm.as_deref().and_then(Zm::m));
        if !types.contains(&code) {
            types.push(code);
        }
    }
    build_geo_statistics(extent, heights, measures, types)
}

/// The least and greatest of the heights, or of the measures, given to it: `None` until one that is
/// a number is.
#[derive(Clone, Copy, Default)]
struct Range(Option<(f64, f64)>);

impl Range {
    fn add(&mut self, values: Option<&[f64]>) {
        for &v in values.unwrap_or_default().iter().filter(|v| !v.is_nan()) {
            self.0 = Some(self.0.map_or((v, v), |(low, high)| (low.min(v), high.max(v))));
        }
    }

    fn merge(&mut self, other: Self) {
        if let Some((ol, oh)) = other.0 {
            self.0 = Some(self.0.map_or((ol, oh), |(low, high)| (low.min(ol), high.max(oh))));
        }
    }
}

/// The `bbox` the `geo` metadata gives of shapes in the box `e` with these heights and measures:
/// `None` for no place.
fn metadata_bbox(e: &Extent, heights: Range, measures: Range) -> Option<serde_json::Value> {
    if e.is_empty() {
        return None;
    }
    // Measures alone have no place in it (GeoParquet 2.0, bbox).
    Some(match (heights.0, measures.0) {
        (Some((z0, z1)), Some((m0, m1))) => serde_json::json!([e.min_x, e.min_y, z0, m0, e.max_x, e.max_y, z1, m1]),
        (Some((z0, z1)), None) => serde_json::json!([e.min_x, e.min_y, z0, e.max_x, e.max_y, z1]),
        (None, _) => serde_json::json!([e.min_x, e.min_y, e.max_x, e.max_y]),
    })
}

/// The value of the field at `i` of each of `rows` (null for a row without one), counting in
/// `values` those that aren't null.
fn cells<'r>(rows: &'r dyn GroupRows, i: usize, values: &'r mut usize) -> impl Iterator<Item = ValueRef<'r>> + 'r {
    (0..rows.len()).map(move |r| {
        let v = rows.row(r).map_or(ValueRef::Null, |row| row.value(i));
        *values += usize::from(!v.is_null());
        v
    })
}

/// The threads to encode the group `rows` in `parts` parts on: one for a small group and in the
/// browser, otherwise at most `threads`, one per part, and as many as
/// [`crate::memory::thread_scratch`] holds a copy of the group's widest text column for.
fn encode_threads(rows: &dyn GroupRows, parts: usize, threads: usize) -> usize {
    if cfg!(target_arch = "wasm32") || threads <= 1 || rows.len().saturating_mul(parts) < PARALLEL_CELLS {
        return 1;
    }
    // Each field's text in the group.
    let mut text = Vec::new();
    for row in (0..rows.len()).filter_map(|i| rows.row(i)) {
        for (k, value) in row.values().enumerate() {
            if k >= text.len() {
                text.resize(k + 1, 0usize);
            }
            if let (ValueRef::Text(s), Some(bytes)) = (value, text.get_mut(k)) {
                *bytes = bytes.saturating_add(s.len());
            }
        }
    }
    let widest = text.into_iter().max().unwrap_or(0);
    let each = rows.len().saturating_mul(COLUMN_ROW_BYTES).saturating_add(widest).max(1);
    threads.min(parts).min(1 + crate::memory::thread_scratch() / each)
}

/// `work` on each of `0..n`, on `threads` threads, this one among them, the results in their
/// order: each takes the next item until none are left, one has failed or the run is cancelled
/// (the run's probe installed on each), looking at Cancel before each, and once more after they
/// all finish. A thread the OS refuses leaves its share to the others; one that panics passes its
/// panic on. The first failure in item order is returned.
pub(crate) fn on_threads<T: Send>(n: usize, threads: usize, work: &(dyn Fn(usize) -> Result<T> + Sync)) -> Result<Vec<T>> {
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};
    let next = AtomicUsize::new(0);
    let stopped = AtomicBool::new(false);
    let probe = crate::progress::current();
    let run = || -> Vec<(usize, Result<T>)> {
        let _probe = crate::progress::install(probe.clone());
        let mut done = Vec::new();
        while !stopped.load(Relaxed) {
            let k = next.fetch_add(1, Relaxed);
            if k >= n {
                break;
            }
            let r = crate::progress::check().and_then(|()| work(k));
            if r.is_err() {
                stopped.store(true, Relaxed);
            }
            done.push((k, r));
        }
        done
    };
    let mut done = std::thread::scope(|scope| {
        let others: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, run).ok()).collect();
        let mut done = run();
        for h in others {
            match h.join() {
                Ok(d) => done.extend(d),
                Err(p) => std::panic::resume_unwind(p),
            }
        }
        done
    });
    // A Cancel that came after the last item was taken, which no thread may have seen.
    crate::progress::check()?;
    done.sort_unstable_by_key(|(k, _)| *k);
    let out: Vec<T> = done.into_iter().map(|(_, r)| r).collect::<Result<_>>()?;
    if out.len() == n { Ok(out) } else { Err(DataError::Format("a part of the file was never encoded".into())) }
}

/// The rows of a group (ids from `base + 1`, `rows` of them) that the sample still holds, and
/// where in the sample each one sits. The sample is in id order (groups are read in order and
/// the sampler keeps order), so the search starts at the group's first possible id and stops at its last.
fn rows_held<T>(items: &[T], id: impl Fn(&T) -> u64, base: u64, rows: usize) -> (Vec<bool>, Vec<usize>) {
    let mut chosen = vec![false; rows];
    let mut mine = Vec::new();
    let first = base.saturating_add(1);
    let from = items.partition_point(|f| id(f) < first);
    for (i, f) in items.iter().enumerate().skip(from) {
        let Some(r) = id(f).checked_sub(first).and_then(|r| usize::try_from(r).ok()) else { continue };
        let Some(c) = chosen.get_mut(r) else { break };
        *c = true;
        mine.push(i);
    }
    (chosen, mine)
}

#[cfg(test)]
mod tests {
    use super::*;
    use parquet::column::page::{Page, PageMetadata, PageReader};

    /// A group large enough to be encoded on several threads gives the file one thread writes,
    /// byte for byte, with the same values counted as written as null, over two groups.
    #[test]
    fn columns_encoded_on_several_threads_give_the_same_file() {
        use crate::{Coord, Geometry};
        let fields = [
            Field::new("n", FieldType::Integer),
            Field::new("x", FieldType::Double),
            Field::new("name", FieldType::Text),
            Field::new("open", FieldType::Boolean),
            Field::new("day", FieldType::Date),
            Field::new("at", FieldType::DateTime),
        ];
        let rows: Vec<Feature> = (0..WRITE_GROUP_ROWS as u64 + 4_000)
            .map(|id| {
                let geometry = (id % 7 != 0).then(|| Geometry::Point(Coord::new(id as f64 / 1e3, (id % 97) as f64)));
                let attrs = vec![
                    if id % 11 == 0 { Value::Text("many".into()) } else { Value::Int(id as i64 % 1000) },
                    if id % 13 == 0 { Value::Null } else { Value::Float(id as f64 * 0.25) },
                    Value::Text(format!("parcel {}", id % 5000)),
                    if id % 17 == 0 { Value::Text("yes".into()) } else { Value::Bool(id % 2 == 0) },
                    crate::Date::from_days(18_000 + (id % 400) as i64).map_or(Value::Null, Value::Date),
                    Value::Text("2024-05-06T07:08:09".into()),
                ];
                Feature::new(id + 1, geometry, attrs)
            })
            .collect();
        let first: &[Feature] = &rows[..WRITE_GROUP_ROWS];
        assert!(encode_threads(&first, 2 + fields.len(), 4) > 1, "the first group is encoded on several threads");
        // GeoParquet 2.0 too, whose geometry column's statistics are set as each group is encoded.
        let v2 = ParquetLayout { version: GeoParquetVersion::V2_0, covering: None, spatial_order: None };
        for layout in [ParquetLayout::default(), v2] {
            let write = |threads| {
                write_features_on(threads, layout, GeometryType::Point, &fields, &Crs::LonLat.into(), Vec::new(), &mut |add| add(&rows))
                    .unwrap()
            };
            let (one, one_unfit, _) = write(1);
            let expected_unfit: Vec<usize> = [6_322, 0, 0, 4_091, 0, 0].into();
            assert_eq!(one_unfit, expected_unfit);
            for threads in [2, 3, 8] {
                let (many, unfit, _) = write(threads);
                assert!(many == one, "{threads} threads wrote another file ({layout:?})");
                assert_eq!(unfit, expected_unfit, "{threads} threads");
            }
            let back = ParquetSource::open_bytes(one, "points").unwrap();
            assert_eq!(back.info().count, Some(rows.len() as u64));
        }
    }

    #[test]
    fn write_layer_parallel_row_groups_match_serial_and_round_trip() {
        use crate::{Coord, Dataset, Geometry, Shape, Zm};
        let fields = vec![Field::new("n", FieldType::Integer), Field::new("label", FieldType::Text)];
        let mut ds = Dataset::new("polys", GeometryType::Polygon, fields);
        let n = WRITE_GROUP_ROWS + 5_000;
        for id in 0..n as u64 {
            let x = (id % 100) as f64;
            let y = (id / 100) as f64;
            let shape = if id % 19 == 0 {
                None
            } else {
                let ring =
                    vec![Coord::new(x, y), Coord::new(x + 1.0, y), Coord::new(x + 1.0, y + 1.0), Coord::new(x, y + 1.0), Coord::new(x, y)];
                let geom = Geometry::Polygon(vec![vec![ring]]);
                if id % 5 == 0 {
                    let zm = Zm::new(Some(vec![10.0, 11.0, 12.0, 13.0, 10.0]), Some(vec![1.0, 2.0, 3.0, 4.0, 1.0])).unwrap();
                    Some(Shape::try_with_zm(geom, zm).unwrap().unwrap())
                } else {
                    Some(Shape::flat(geom))
                }
            };
            ds.features.push_row(Feature::with_shape(
                id + 1,
                shape,
                vec![Value::Int(id as i64), if id % 7 == 0 { Value::Null } else { Value::Text(format!("p-{id}")) }],
            ));
        }
        let v2 = ParquetLayout { version: GeoParquetVersion::V2_0, covering: None, spatial_order: None };
        for layout in [ParquetLayout::default(), v2] {
            let write = |threads| {
                let mut placing = crate::io::Placing::held();
                write_layer_on(threads, &ds, Crs::LonLat, layout, &mut placing, Vec::new()).unwrap()
            };
            let (one, unfit1, _) = write(1);
            for threads in [2, 4, 8] {
                let (many, unfit, _) = write(threads);
                assert!(many == one, "{threads} threads wrote different bytes ({layout:?})");
                assert_eq!(unfit, unfit1);
            }
            // Tight thread_scratch (1 share) forces fallback to `write_groups_on` with bit-identical output.
            crate::threads::within_share(4, 1, || {
                let (fallback, unfit, _) = write(4);
                assert!(fallback == one, "tight-scratch fallback wrote different bytes ({layout:?})");
                assert_eq!(unfit, unfit1);
            });
            // Round-trip through `visit_rows_on` with explicit >1 threads (so parallel WKB decode
            // runs even on a 1-core runner) and compare against 1-thread decode.
            let src = ParquetSource::open_bytes(one, "polys").unwrap();
            let read_with = |threads: usize| -> Vec<Feature> {
                let mut rows = Vec::new();
                let mut visit = |f: Feature, _: usize| {
                    rows.push(f);
                    Ok(())
                };
                let ok_workspace = |_: usize| Ok(());
                let sink = crate::source::chunk_memory::ReadRows::Whole {
                    check_workspace: &ok_workspace,
                    workspace_left: None,
                    visit: &mut visit,
                    split: None,
                };
                src.visit_rows_on(threads, None, sink, None).unwrap();
                rows
            };
            let serial_rows = read_with(1);
            let parallel_rows = read_with(4);
            assert_eq!(parallel_rows.len(), ds.features.len());
            assert_eq!(parallel_rows, serial_rows);
            if !layout.spatial_order() {
                assert_eq!(parallel_rows[0].attrs, ds.features.row(0).unwrap().values().collect::<Vec<_>>());
                assert!(parallel_rows[19].geometry.is_none());
                assert!(parallel_rows[5].zm.is_some());
            } else {
                // V2.0 reorders rows spatially along a Hilbert curve; verify null-geometry and Z/M counts match.
                let null_geoms = parallel_rows.iter().filter(|r| r.geometry.is_none()).count();
                let expected_nulls = ds.features.rows().filter(|r| !r.has_geometry()).count();
                assert_eq!(null_geoms, expected_nulls);
                let with_zm = parallel_rows.iter().filter(|r| r.zm.is_some()).count();
                let expected_zm = ds.features.rows().filter(|r| r.zm().is_some()).count();
                assert_eq!(with_zm, expected_zm);
            }
        }
    }

    #[test]
    fn visit_rows_parallel_wkb_falls_back_under_tight_workspace_and_scratch() {
        use crate::{Coord, Dataset, Geometry, Shape, Zm};
        let fields = vec![Field::new("n", FieldType::Integer)];
        let mut ds = Dataset::new("polys", GeometryType::Polygon, fields);
        // More than one 4096-row WKB chunk with Z values so `chunk_bound` exceeds the serial peak.
        let n = 5_000usize;
        let zs = vec![10.0; 5];
        for id in 0..n as u64 {
            let x = (id % 100) as f64;
            let y = (id / 100) as f64;
            let ring =
                vec![Coord::new(x, y), Coord::new(x + 1.0, y), Coord::new(x + 1.0, y + 1.0), Coord::new(x, y + 1.0), Coord::new(x, y)];
            let shape = Shape::try_with_zm(Geometry::Polygon(vec![vec![ring]]), Zm::new(Some(zs.clone()), None).unwrap()).unwrap().unwrap();
            ds.features.push_row(Feature::with_shape(id + 1, Some(shape), vec![Value::Int(id as i64)]));
        }
        let mut placing = crate::io::Placing::held();
        let (bytes, _, _) = write_layer_on(1, &ds, Crs::LonLat, ParquetLayout::default(), &mut placing, Vec::new()).unwrap();
        let src = ParquetSource::open_bytes(bytes, "polys").unwrap();

        let measure = |threads: usize| -> (Vec<Feature>, usize) {
            let peak = std::cell::Cell::new(0usize);
            let mut rows = Vec::new();
            let check = |bytes: usize| -> Result<()> {
                peak.set(peak.get().max(bytes));
                Ok(())
            };
            let mut visit = |f: Feature, _: usize| {
                rows.push(f);
                Ok(())
            };
            let sink = crate::source::chunk_memory::ReadRows::Whole {
                check_workspace: &check,
                workspace_left: None,
                visit: &mut visit,
                split: None,
            };
            src.visit_rows_on(threads, None, sink, None).unwrap();
            (rows, peak.get())
        };
        let (expected, serial_peak) = measure(1);
        let (parallel_rows, parallel_peak) = measure(4);
        assert_eq!(expected.len(), n);
        assert_eq!(parallel_rows, expected);
        assert!(parallel_peak > serial_peak, "parallel chunk bound ({parallel_peak}) should exceed serial peak ({serial_peak})");

        // 1) Whole-read workspace check capped at `serial_peak`: rejects the 4096-row chunk bound
        //    (forcing the sequential row-by-row fallback) while allowing single-row decoding.
        let rejected = std::cell::Cell::new(false);
        let mut tight_rows = Vec::new();
        {
            let check = |bytes: usize| -> Result<()> {
                if bytes > serial_peak {
                    rejected.set(true);
                    return Err(DataError::Format("tight workspace".into()));
                }
                Ok(())
            };
            let mut visit = |f: Feature, _: usize| {
                tight_rows.push(f);
                Ok(())
            };
            let sink = crate::source::chunk_memory::ReadRows::Whole {
                check_workspace: &check,
                workspace_left: None,
                visit: &mut visit,
                split: None,
            };
            src.visit_rows_on(4, None, sink, None).unwrap();
        }
        assert!(rejected.get(), "tight workspace check must trigger the sequential fallback");
        assert_eq!(tight_rows, expected);

        // 2) Chunked read (`workspace == None`) under a 1-byte thread_scratch share: forces
        //    `chunk_bound <= memory::thread_scratch()` to be false and falls back sequentially.
        let mut chunked_rows = Vec::new();
        crate::threads::within_share(4, 1, || {
            let mut visit = |chunk: Vec<Feature>| {
                chunked_rows.extend(chunk);
                Ok(())
            };
            let chunks = crate::source::chunk_memory::Chunker::new(1 << 20, &mut visit).unwrap();
            src.visit_rows_on(4, None, crate::source::chunk_memory::ReadRows::Chunks(chunks), None).unwrap();
        });
        assert_eq!(chunked_rows, expected);

        // 3) Callback `decoder` byte count includes undelivered decoded shapes in the 4096-row
        //    parallel chunk: compare row 0's count directly against serial decoding (which holds
        //    only the single delivered row, so any excess on row 0 is pending decoded shapes).
        let serial_probe = std::sync::Arc::new(crate::progress::tests::Counted::default());
        let mut serial_counts = Vec::new();
        let mut checks_before_row0 = 0u64;
        {
            let probe: std::sync::Arc<dyn crate::progress::Probe> = serial_probe.clone();
            let _guard = crate::progress::install(Some(probe));
            let check = |_: usize| Ok(());
            let mut visit = |_: Feature, decoder_bytes: usize| {
                if serial_counts.is_empty() {
                    checks_before_row0 = serial_probe.checks.load(std::sync::atomic::Ordering::Relaxed);
                }
                serial_counts.push(decoder_bytes);
                Ok(())
            };
            let sink = crate::source::chunk_memory::ReadRows::Whole {
                check_workspace: &check,
                workspace_left: None,
                visit: &mut visit,
                split: None,
            };
            src.visit_rows_on(1, None, sink, None).unwrap();
        }
        let mut decoder_counts = Vec::new();
        {
            let check = |_: usize| Ok(());
            let mut visit = |_: Feature, decoder_bytes: usize| {
                decoder_counts.push(decoder_bytes);
                Ok(())
            };
            let sink = crate::source::chunk_memory::ReadRows::Whole {
                check_workspace: &check,
                workspace_left: None,
                visit: &mut visit,
                split: None,
            };
            src.visit_rows_on(4, None, sink, None).unwrap();
        }
        assert_eq!(decoder_counts.len(), n);
        assert_eq!(serial_counts.len(), n);
        assert!(
            decoder_counts[0] > serial_counts[0],
            "parallel row 0 ({}) should exceed serial row 0 ({}) by the undelivered chunk shapes",
            decoder_counts[0],
            serial_counts[0],
        );

        // 4) Cancelling inside parallel WKB decode workers stops before row 0 is delivered.
        //    `checks_before_row0 + 5` passes all row-group/column-read checks and triggers inside
        //    the chunk's worker decode loop (which checks every 64 rows, 64 times per 4096-row chunk).
        let cancelled_probe =
            std::sync::Arc::new(crate::progress::tests::Counted { after_checks: Some(checks_before_row0 + 5), ..Default::default() });
        let _guard = crate::progress::install(Some(cancelled_probe));
        let check = |_: usize| Ok(());
        let mut delivered = 0usize;
        let mut visit = |_: Feature, _: usize| {
            delivered += 1;
            Ok(())
        };
        let sink =
            crate::source::chunk_memory::ReadRows::Whole { check_workspace: &check, workspace_left: None, visit: &mut visit, split: None };
        assert!(matches!(src.visit_rows_on(4, None, sink, None), Err(DataError::Cancelled)));
        assert_eq!(delivered, 0, "worker-thread cancellation must stop before delivering row 0");
    }

    /// A row group ends at [`WRITE_GROUP_ROWS`] rows or before the row that would take it past
    /// the byte bound, and a row larger than the bound is a group alone.
    #[test]
    fn a_row_group_ends_at_its_rows_or_its_bytes() {
        GROUP_BYTES.with(|b| b.set(Some(100)));
        assert_eq!(group_end(0, 10, |_| 30), 3);
        assert_eq!(group_end(3, 10, |i| if i == 3 { 500 } else { 1 }), 4);
        assert_eq!(group_end(0, 2, |_| 1), 2);
        assert_eq!(group_end(5, 5, |_| 1), 5);
        GROUP_BYTES.with(|b| b.set(None));
        assert_eq!(group_end(0, WRITE_GROUP_ROWS * 2, |_| 1), WRITE_GROUP_ROWS);
    }

    /// Large polygons are written in row groups of about the byte bound, from a layer in memory
    /// and from features alike (held, in spatial order, and converted leaving one out, which is
    /// sized as the copy holds it: without its geometry), and read back as the rows of one group
    /// are; rows within the bound are one group, as before.
    #[test]
    fn large_polygons_are_written_in_groups_of_about_the_byte_bound() {
        use crate::{Coord, Dataset, Geometry};
        let utm = Crs::from_epsg(32631).unwrap();
        // 201 vertices about a centre in UTM zone 31N, 300 m apart; the fourth 1e9 m east, which
        // has no place in longitude/latitude.
        let ring = |i: usize| {
            let x = if i == 3 { 1e9 } else { 451_000.0 + i as f64 * 300.0 };
            let mut ring: Vec<Coord> = (0..200)
                .map(|k| f64::from(k) * std::f64::consts::TAU / 200.0)
                .map(|a| Coord::new(x + 100.0 * a.cos(), 5_411_000.0 + 100.0 * a.sin()))
                .collect();
            ring.push(ring[0]);
            ring
        };
        let fields = [Field::new("name", FieldType::Text)];
        let mut ds = Dataset::new("big", GeometryType::Polygon, fields.to_vec());
        for i in 0..24 {
            ds.push(Some(Geometry::Polygon(vec![vec![ring(i)]])), vec![Value::Text(format!("polygon {i}"))]);
        }
        (ds.held_in, ds.crs) = (utm, Some(utm));
        let per_row = ds.features.row(0).map_or(0, |r| group_row_bytes(r, r.geometry().as_deref(), &[0], 1));
        let to = utm.to(Crs::LonLat).unwrap();
        let (copy, left_out) = crate::io::project_leaving_out(&ds, Crs::LonLat).unwrap();
        assert_eq!(left_out, 1);
        let spatial = ParquetLayout { spatial_order: Some(true), ..ParquetLayout::default() };
        let rows = |ds: &Dataset, order: Option<Vec<usize>>| -> Vec<Feature> {
            let order = order.unwrap_or_else(|| (0..ds.features.len()).collect());
            order.into_iter().filter_map(|i| ds.features.row(i)).map(crate::RowRef::to_feature).collect()
        };
        let groups = |bytes: &[u8]| {
            let reader = SerializedFileReader::new(Bytes::copy_from_slice(bytes)).unwrap();
            reader.metadata().row_groups().iter().map(|g| g.num_rows()).collect::<Vec<_>>()
        };
        let written = |bounded: bool, case: &str| {
            GROUP_BYTES.with(|b| b.set(bounded.then_some(6 * per_row + per_row / 2)));
            let (layout, crs, features) = match case {
                "held" => (ParquetLayout::default(), utm, rows(&ds, None)),
                "spatial" => (spatial, utm, rows(&ds, Some(crate::hilbert::order(&ds.features).unwrap()))),
                _ => (ParquetLayout::default(), Crs::LonLat, rows(&copy, None)),
            };
            let mut placing = if crs == utm { crate::io::Placing::held() } else { crate::io::Placing::converting(&to, true) };
            let layer = write_layer(&ds, crs, layout, &mut placing, Vec::new()).unwrap().0;
            let geometry_type = GeometryType::Polygon;
            let from_features =
                write_features_laid(layout, geometry_type, &fields, crs.into(), Vec::new(), &mut |add| add(&features)).unwrap().0;
            GROUP_BYTES.with(|b| b.set(None));
            assert!(layer == from_features, "{case}: a layer in memory and its features wrote other files (bounded: {bounded})");
            layer
        };
        for (case, want) in [("held", [6, 6, 6, 6]), ("spatial", [6, 6, 6, 6]), ("converted", [7, 6, 6, 5])] {
            let (bounded, whole) = (written(true, case), written(false, case));
            assert_eq!(groups(&bounded), want, "{case}");
            assert_eq!(groups(&whole), [24], "{case}");
            let read = |bytes: Vec<u8>| crate::io::read_bytes("big.parquet", &bytes).unwrap().0;
            let (bounded, whole) = (read(bounded), read(whole));
            assert_eq!(bounded.features.len(), 24, "{case}");
            assert!(bounded.features.rows().eq(whole.features.rows()), "{case}: the groups read back other rows");
        }
    }

    /// An empty line has no location; a one-vertex line has a place but no shape, so it is
    /// unreadable. Both are said in one notice.
    #[test]
    fn url_area_tells_an_empty_line_from_a_one_vertex_line() {
        use crate::{Coord, Geometry, loss::LossCode};
        let c = Coord::new;
        let rows = [
            Feature::new(1, Some(Geometry::Line(vec![vec![c(1.0, 1.0), c(2.0, 2.0)]])), Vec::new()),
            Feature::new(2, Some(Geometry::Line(vec![vec![]])), Vec::new()),
            Feature::new(3, Some(Geometry::Line(vec![vec![c(1.5, 1.5)]])), Vec::new()),
        ];
        let (bytes, _, _) = write_features(GeometryType::Polyline, &[], Crs::LonLat.into(), Vec::new(), &mut |add| add(&rows)).unwrap();
        let src = ParquetSource::open_bytes(bytes, "lines").unwrap();
        let (dataset, report) = super::super::read_area(&src, Extent::new(0.0, 0.0, 4.0, 4.0), None, false).unwrap();
        assert_eq!(dataset.features.len(), 1);
        let losses: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).map(|n| n.as_str()).collect();
        assert_eq!(losses, ["lines: 1 feature without a location and 1 unreadable row were left out of the area"]);
    }

    #[test]
    fn url_area_reports_features_without_a_location() {
        use crate::{Coord, Geometry, loss::LossCode};
        let point = |id, x| Feature::new(id, Some(Geometry::Point(Coord::new(x, x))), Vec::new());
        for unlocated in [false, true] {
            let (bytes, _, _) = write_features(GeometryType::Point, &[], Crs::LonLat.into(), Vec::new(), &mut |add| {
                add(&[point(1, 1.0)])?;
                if unlocated {
                    add(&[point(2, 20.0), Feature::new(3, None, Vec::new())])?;
                    add(&[Feature::new(4, Some(Geometry::MultiPoint(Vec::new())), Vec::new())])?;
                }
                Ok(())
            })
            .unwrap();
            let src = ParquetSource::open_bytes(bytes, "areas").unwrap();
            let (dataset, report) = super::super::read_area(&src, Extent::new(0.0, 0.0, 2.0, 2.0), None, false).unwrap();
            assert_eq!(dataset.features.len(), 1);
            let losses: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedFeature)).collect();
            if unlocated {
                assert_eq!(losses.len(), 1);
                assert_eq!(losses[0].as_str(), "areas: 2 features without a location were left out of the area");
            } else {
                assert!(losses.is_empty());
            }
        }
    }

    #[test]
    fn url_area_refuses_an_oversized_match_set() {
        let point = |id, x| Feature::new(id, Some(crate::Geometry::Point(crate::Coord::new(x, x))), Vec::new());
        let (bytes, _, _) = write_features(GeometryType::Point, &[], Crs::LonLat.into(), Vec::new(), &mut |add| {
            add(&[point(1, 1.0), Feature::new(2, None, Vec::new())])?;
            add(&[point(3, 10.0)])?;
            add(&[point(4, 20.0)])
        })
        .unwrap();
        let src = ParquetSource::open_bytes(bytes, "areas").unwrap();
        let request = |max| Request { extent: Some(Extent::new(0.0, 0.0, max, max)), limit: 1, own: None };
        let batch = src.read_url_area(&request(2.0), None).unwrap();
        assert!(batch.complete);
        assert_eq!(batch.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1]);
        let error = src.read_url_area(&request(11.0), None).unwrap_err().to_string();
        assert!(error.contains("exceeds the 1 feature read limit; use a smaller box"), "{error}");
    }

    #[test]
    fn clip_extent_read_falls_back_when_a_local_area_exceeds_the_row_cap() {
        use crate::{Coord, Geometry};
        let rows: Vec<_> = [1.0, 2.0, 10.0]
            .into_iter()
            .enumerate()
            .map(|(i, x)| Feature::new(i as u64 + 1, Some(Geometry::Point(Coord::new(x, x))), Vec::new()))
            .collect();
        let (bytes, _, _) = write_features(GeometryType::Point, &[], Crs::LonLat.into(), Vec::new(), &mut |add| add(&rows)).unwrap();
        let source: Arc<dyn FeatureSource> = Arc::new(ParquetSource::open_bytes(bytes, "points").unwrap());
        let req = Request { extent: Some(Extent::new(0.5, 0.5, 2.5, 2.5)), limit: 1, own: None };
        let error = source.read_complete_extent(&req).unwrap_err().to_string();
        assert!(error.contains("exceeds the 1 feature read limit; use a smaller clip area"), "{error}");
        let (dataset, report) = super::super::materialize_extent(&source, &req).unwrap();
        assert_eq!(dataset.features.rows().map(|row| row.id()).collect::<Vec<_>>(), [1, 2, 3]);
        assert_eq!(report.skipped, 0);
    }

    #[test]
    fn clip_extent_read_charges_text_against_remaining_memory() {
        use crate::{Coord, Geometry};
        let fields = [Field::new("text", FieldType::Text)];
        let row = |id, x| Feature::new(id, Some(Geometry::Point(Coord::new(x, x))), vec![Value::Text("x".repeat(56 << 10))]);
        let (bytes, _, _) = write_features(GeometryType::Point, &fields, Crs::LonLat.into(), Vec::new(), &mut |add| {
            add(&[row(1, 1.0)])?;
            add(&[row(2, 2.0)])
        })
        .unwrap();
        let source = ParquetSource::open_bytes(bytes, "text").unwrap().with_decoded_bytes(64 << 10);
        let read = |east| source.read_complete_extent(&Request { extent: Some(Extent::new(0.5, 0.5, east, east)), ..Request::all() });
        assert_eq!(read(1.5).unwrap().features.len(), 1);
        let error = read(2.5).unwrap_err().to_string();
        assert!(error.contains("row group 1") && error.contains("decoded-column budget"), "{error}");
    }

    #[test]
    fn clip_extent_read_keeps_geometry_less_rows_in_disjoint_groups() {
        use crate::{Coord, Geometry};
        let point = |id, x| Feature::new(id, Some(Geometry::Point(Coord::new(x, x))), Vec::new());
        let missing = Feature::new(3, None, Vec::new());
        let empty = Feature::new(5, Some(Geometry::MultiPoint(Vec::new())), Vec::new());
        let (bytes, _, _) = write_features(GeometryType::Point, &[], Crs::LonLat.into(), Vec::new(), &mut |add| {
            add(&[point(1, 1.0)])?;
            add(&[point(2, 10.0), missing.clone()])?;
            add(&[point(4, 20.0), empty.clone()])?;
            add(&[Feature::new(6, None, Vec::new())])
        })
        .unwrap();
        let source = ParquetSource::open_bytes(bytes, "points").unwrap();
        assert_eq!(source.complete_extent_bounds(), Some(Extent::new(1.0, 1.0, 20.0, 20.0)));
        let req = Request { extent: Some(Extent::new(0.5, 0.5, 1.5, 1.5)), ..Request::all() };
        let batch = source.read_complete_extent(&req).unwrap();
        assert!(batch.complete);
        assert_eq!(batch.features.into_iter().map(|row| row.id).collect::<Vec<_>>(), [1, 3, 6]);
        assert_eq!(batch.skipped, 1, "the empty WKB is unreadable in a whole read too");
        let view = source.read(&req).unwrap();
        assert_eq!(view.features.into_iter().map(|row| row.id).collect::<Vec<_>>(), [1]);
        assert_eq!(view.skipped, 0);
    }

    #[test]
    fn clip_extent_read_budgets_numeric_attributes_before_decoding() {
        use crate::{Coord, Geometry};
        let fields: Vec<_> = (0..64).map(|n| Field::new(format!("field_{n}"), FieldType::Integer)).collect();
        let rows: Vec<_> = (1..=64)
            .map(|id| Feature::new(id, Some(Geometry::Point(Coord::new(id as f64 / 64.0, 1.0))), vec![Value::Int(7); fields.len()]))
            .collect();
        let (bytes, _, _) = write_features(GeometryType::Point, &fields, Crs::LonLat.into(), Vec::new(), &mut |add| add(&rows)).unwrap();
        let budget = (rows.len() * fields.len() * std::mem::size_of::<Value>() + (32 << 10)) as u64;
        let source = ParquetSource::open_bytes(bytes, "wide").unwrap().with_decoded_bytes(budget);
        let read = |west| source.read_complete_extent(&Request { extent: Some(Extent::new(west, 0.5, 1.0, 1.5)), ..Request::all() });
        let error = read(0.0).unwrap_err().to_string();
        assert!(error.contains("attribute storage"), "{error}");
        let small = read(0.95).unwrap();
        assert!(small.complete);
        assert_eq!(small.features.len(), 4);
    }

    /// Pages handed out one by one, as a file's would be.
    struct Pages(std::vec::IntoIter<Page>);

    impl Iterator for Pages {
        type Item = parquet::errors::Result<Page>;
        fn next(&mut self) -> Option<Self::Item> {
            self.0.next().map(Ok)
        }
    }

    impl PageReader for Pages {
        fn get_next_page(&mut self) -> parquet::errors::Result<Option<Page>> {
            Ok(self.0.next())
        }
        fn peek_next_page(&mut self) -> parquet::errors::Result<Option<PageMetadata>> {
            Ok(None)
        }
        fn skip_next_page(&mut self) -> parquet::errors::Result<()> {
            Ok(())
        }
        fn at_record_boundary(&mut self) -> parquet::errors::Result<bool> {
            Ok(true)
        }
    }

    fn data_page(bytes: usize, encoding: Encoding) -> Page {
        Page::DataPage {
            buf: Bytes::from(vec![0u8; bytes]),
            num_values: 1,
            encoding,
            def_level_encoding: Encoding::RLE,
            rep_level_encoding: Encoding::RLE,
            statistics: None,
        }
    }

    fn data_page_v2(bytes: usize, encoding: Encoding) -> Page {
        Page::DataPageV2 {
            buf: Bytes::from(vec![0u8; bytes]),
            num_values: 1,
            encoding,
            num_nulls: 0,
            num_rows: 1,
            def_levels_byte_len: 0,
            rep_levels_byte_len: 0,
            is_compressed: false,
            statistics: None,
        }
    }

    /// `page` through [`CheckedPages`] of a column chunk the footer gives `chunk_bytes` for, read with `limit`.
    fn checked(page: Page, chunk_bytes: Option<u64>, limit: u64, delta_declared: bool) -> parquet::errors::Result<Option<Page>> {
        CheckedPages {
            pages: Box::new(Pages(vec![page].into_iter())),
            bits: 32,
            limit,
            chunk_bytes,
            delta_listed: [delta_declared; 2],
            max_def: 0,
            max_rep: 0,
            chunk_values: u64::MAX,
            note: Arc::new(PageNote::default()),
            column: "height".into(),
            dictionary: Dictionary::default(),
        }
        .get_next_page()
    }

    #[test]
    fn a_group_past_the_cap_is_refused_not_cut() {
        assert_eq!(whole_group(0, 40, 40).unwrap(), 40);
        for rows in [41, i64::MAX, -1] {
            assert!(whole_group(3, rows, 40).unwrap_err().to_string().contains("row group 3"), "{rows}");
        }
    }

    /// A page can't hold more than the column chunk it belongs to says it does, nor more than the
    /// read allows; a footer without a size leaves the read's limit.
    #[test]
    fn checked_pages_refuse_a_page_larger_than_its_chunk_or_the_limit() {
        let error = checked(data_page(11, Encoding::PLAIN), Some(10), u64::MAX, false).unwrap_err().to_string();
        assert!(error.contains("a page holds 11 bytes, more than the 10 its column chunk says it holds"), "{error}");
        assert!(checked(data_page(10, Encoding::PLAIN), Some(10), u64::MAX, false).unwrap().is_some());
        for chunk in [None, Some(100)] {
            let error = checked(data_page(11, Encoding::PLAIN), chunk, 10, false).unwrap_err().to_string();
            assert!(error.contains("a page holds 11 bytes, more than the 10 byte decoded-column budget"), "{error}");
            assert!(checked(data_page(10, Encoding::PLAIN), chunk, 10, false).unwrap().is_some());
        }
    }

    /// A page of indices needs a dictionary: the column's own, or one a skip passed over, which is
    /// handed over when it is asked for. (A fuzzed GeoParquet's page said it was one, #3309.)
    #[test]
    fn checked_pages_refuse_a_page_of_indices_without_a_dictionary() {
        /// Pages whose dictionary a skip has passed over.
        struct Skipped(Pages, Option<Page>);
        impl Iterator for Skipped {
            type Item = parquet::errors::Result<Page>;
            fn next(&mut self) -> Option<Self::Item> {
                self.0.next()
            }
        }
        impl PageReader for Skipped {
            fn get_next_page(&mut self) -> parquet::errors::Result<Option<Page>> {
                self.0.get_next_page()
            }
            fn peek_next_page(&mut self) -> parquet::errors::Result<Option<PageMetadata>> {
                Ok(None)
            }
            fn skip_next_page(&mut self) -> parquet::errors::Result<()> {
                Ok(())
            }
            fn take_deferred_dictionary(&mut self) -> parquet::errors::Result<Option<Page>> {
                Ok(self.1.take())
            }
        }
        let dictionary =
            || Page::DictionaryPage { buf: Bytes::from(vec![0u8; 4]), num_values: 1, encoding: Encoding::PLAIN, is_sorted: false };
        let read = |pages: Vec<Page>, skipped: Option<Page>| CheckedPages {
            pages: Box::new(Skipped(Pages(pages.into_iter()), skipped)),
            bits: 32,
            limit: u64::MAX,
            chunk_bytes: None,
            delta_listed: [false; 2],
            max_def: 0,
            max_rep: 0,
            chunk_values: u64::MAX,
            note: Arc::new(PageNote::default()),
            column: "height".into(),
            dictionary: Dictionary::default(),
        };
        for encoding in [Encoding::PLAIN_DICTIONARY, Encoding::RLE_DICTIONARY] {
            for page in [data_page(4, encoding), data_page_v2(4, encoding)] {
                let error = read(vec![page.clone()], None).get_next_page().unwrap_err().to_string();
                assert!(error.contains("column height: a page uses a dictionary, which its column chunk doesn't have"), "{error}");
                let mut pages = read(vec![dictionary(), page.clone(), page.clone()], None);
                assert!((0..3).all(|_| pages.get_next_page().unwrap().is_some()));
                let mut pages = read(vec![page.clone(), page.clone()], Some(dictionary()));
                assert!(pages.get_next_page().unwrap().is_some());
                assert!(matches!(pages.take_deferred_dictionary().unwrap(), Some(Page::DictionaryPage { .. })));
                assert!(pages.take_deferred_dictionary().unwrap().is_none());
                assert!(pages.get_next_page().unwrap().is_some());
            }
        }
    }

    /// The same of a whole file: an error, where the decoder panicked.
    #[test]
    fn a_file_whose_page_needs_a_dictionary_it_lacks_is_an_error() {
        use arrow_array::{ArrayRef, BinaryArray, RecordBatch};
        let column: ArrayRef = Arc::new(BinaryArray::from(vec![&b"aa"[..], b"bb", b"aa"]));
        let batch = RecordBatch::try_from_iter([("g", column)]).unwrap();
        let mut bytes = Vec::new();
        let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut bytes, batch.schema(), None).unwrap();
        writer.write(&batch).unwrap();
        writer.close().unwrap();
        let reader = SerializedFileReader::new(Bytes::from(bytes)).unwrap();
        let chunk = reader.metadata().row_group(0).column(0);
        assert!(chunk.dictionary_page_offset().is_some());
        let rg = reader.get_row_group(0).unwrap();
        let mut pages = rg.get_column_page_reader(0).unwrap();
        // The file's pages without its dictionary.
        assert!(matches!(pages.get_next_page().unwrap(), Some(Page::DictionaryPage { .. })));
        let checked = CheckedPages {
            pages,
            bits: 32,
            limit: u64::MAX,
            chunk_bytes: None,
            delta_listed: [false; 2],
            max_def: 1,
            max_rep: 0,
            chunk_values: 3,
            note: Arc::new(PageNote::default()),
            column: "g".into(),
            dictionary: Dictionary::default(),
        };
        let ColumnReader::ByteArrayColumnReader(mut r) =
            parquet::column::reader::get_column_reader(chunk.column_descr_ptr(), Box::new(checked))
        else {
            panic!("bytes")
        };
        let error = read_column(&mut r, &[true; 3], 1).unwrap_err().to_string();
        assert!(error.contains("a page uses a dictionary"), "{error}");
    }

    /// Levels said to be longer than their page, which the crate slices by what is said.
    #[test]
    fn checked_pages_refuse_levels_longer_than_their_page() {
        #[expect(deprecated, reason = "BIT_PACKED levels are deprecated but still read")]
        let packed = Encoding::BIT_PACKED;
        let v1 = |num_values| Page::DataPage {
            buf: Bytes::from(vec![0u8; 4]),
            num_values,
            encoding: Encoding::PLAIN,
            def_level_encoding: packed,
            rep_level_encoding: Encoding::RLE,
            statistics: None,
        };
        let v2 = |def_levels_byte_len, rep_levels_byte_len| Page::DataPageV2 {
            buf: Bytes::from(vec![0u8; 4]),
            num_values: 1,
            encoding: Encoding::PLAIN,
            num_nulls: 0,
            num_rows: 1,
            def_levels_byte_len,
            rep_levels_byte_len,
            is_compressed: false,
            statistics: None,
        };
        for long in [v1(33), v1(u32::MAX), v2(5, 0), v2(2, 3), v2(u32::MAX, 2)] {
            let error = checked_in(long, 1, u64::MAX, u64::MAX).unwrap_err().to_string();
            assert!(error.contains("a page's levels take"), "{error}");
        }
        for fits in [v1(32), v2(4, 0), v2(2, 2)] {
            assert!(checked_in(fits, 1, u64::MAX, u64::MAX).unwrap().is_some());
        }
        // A column with repetition levels too, in front of the definition levels.
        let both = |buf: Vec<u8>, num_values, rep, def| {
            CheckedPages {
                pages: Box::new(Pages(
                    vec![Page::DataPage {
                        buf: Bytes::from(buf),
                        num_values,
                        encoding: Encoding::PLAIN,
                        def_level_encoding: def,
                        rep_level_encoding: rep,
                        statistics: None,
                    }]
                    .into_iter(),
                )),
                bits: 32,
                limit: u64::MAX,
                chunk_bytes: None,
                delta_listed: [false; 2],
                max_def: 3,
                max_rep: 1,
                chunk_values: u64::MAX,
                note: Arc::new(PageNote::default()),
                column: "c".into(),
                dictionary: Dictionary::default(),
            }
            .get_next_page()
        };
        let rle = Encoding::RLE;
        for (buf, n, rep, def) in [
            // Packed repetition levels past the page, where the length after them would be.
            (vec![0; 4], 33, packed, rle),
            // An RLE length past the page, and packed definition levels that don't fit after one.
            (vec![9, 0, 0, 0], 1, rle, packed),
            (vec![1, 0, 0, 0, 0, 0], 8, rle, packed),
        ] {
            let error = both(buf, n, rep, def).unwrap_err().to_string();
            assert!(error.contains("a page's levels take"), "{error}");
        }
        // One byte of each fits; a length that is cut off is left to the crate, which refuses it.
        assert!(both(vec![1, 0, 0, 0, 0, 0], 4, rle, packed).unwrap().is_some());
        for cut in [vec![0; 2], vec![0; 4]] {
            let descr = std::sync::Arc::new(parquet::schema::types::ColumnDescriptor::new(
                std::sync::Arc::new(parquet::schema::types::Type::primitive_type_builder("c", Physical::INT32).build().unwrap()),
                3,
                1,
                parquet::schema::types::ColumnPath::from("c"),
            ));
            let page = both(cut, 1, rle, rle).unwrap().unwrap();
            let ColumnReader::Int32ColumnReader(mut r) =
                parquet::column::reader::get_column_reader(descr, Box::new(Pages(vec![page].into_iter())))
            else {
                panic!("numbers")
            };
            let (mut defs, mut reps, mut values) = (vec![], vec![], vec![]);
            let error = r.read_records(1, Some(&mut defs), Some(&mut reps), &mut values).unwrap_err().to_string();
            assert!(error.contains("not enough data to read levels"), "{error}");
        }
    }

    /// A footer that gives no usable size (zero or negative) is read as no size, not as a large one.
    #[test]
    fn checked_pages_take_the_limit_for_a_footer_without_a_size() {
        let size = |n: i64| u64::try_from(n).ok().filter(|&n| n > 0);
        for n in [0, -1, i64::MIN] {
            assert_eq!(size(n), None, "{n}");
            assert!(checked(data_page(11, Encoding::PLAIN), size(n), 10, false).is_err(), "{n}");
        }
        assert_eq!(size(7), Some(7));
    }

    /// A page in the one encoding that builds its values one by one must be in the chunk's list,
    /// whichever version of data page it is.
    #[test]
    fn checked_pages_refuse_an_undeclared_delta_page() {
        let mut sound = delta_flat(3, 0);
        sound.extend(delta_flat(3, 4));
        sound.extend_from_slice(b"ababab");
        for (v2, page) in [(false, data_page as fn(usize, Encoding) -> Page), (true, data_page_v2)] {
            let error = checked(page(4, Encoding::DELTA_BYTE_ARRAY), Some(10), u64::MAX, false).unwrap_err().to_string();
            assert!(error.contains("the DELTA_BYTE_ARRAY encoding, which its column chunk doesn't list"), "{error}");
            let declared = delta_page(0, sound.clone(), 3, Encoding::DELTA_BYTE_ARRAY, v2);
            assert!(checked(declared, Some(100), u64::MAX, true).unwrap().is_some());
            assert!(checked(page(4, Encoding::PLAIN), Some(10), u64::MAX, false).unwrap().is_some());
        }
    }

    /// A DELTA_LENGTH_BYTE_ARRAY page, like a DELTA_BYTE_ARRAY one, must be in the chunk's list: the
    /// pace is only on for a column that lists one, so an unlisted page would be checked against a
    /// budget the values before it have not been charged to.
    #[test]
    fn checked_pages_refuse_an_undeclared_delta_length_page() {
        let mut sound = delta_flat(3, 4);
        sound.extend_from_slice(b"ababab");
        for v2 in [false, true] {
            let page = || delta_page(0, sound.clone(), 3, Encoding::DELTA_LENGTH_BYTE_ARRAY, v2);
            let error = checked(page(), Some(100), u64::MAX, false).unwrap_err().to_string();
            assert!(error.contains("the DELTA_LENGTH_BYTE_ARRAY encoding, which its column chunk doesn't list"), "v2 {v2}: {error}");
            assert!(checked(page(), Some(100), u64::MAX, true).unwrap().is_some(), "v2 {v2}");
        }
    }

    /// `page` through [`CheckedPages`] of a chunk whose footer lists exactly `listed` among the encodings.
    fn checked_listing(page: Page, listed: &[Encoding]) -> parquet::errors::Result<Option<Page>> {
        CheckedPages {
            pages: Box::new(Pages(vec![page].into_iter())),
            bits: 32,
            limit: u64::MAX,
            chunk_bytes: Some(100),
            delta_listed: [Encoding::DELTA_BYTE_ARRAY, Encoding::DELTA_LENGTH_BYTE_ARRAY].map(|e| listed.contains(&e)),
            max_def: 0,
            max_rep: 0,
            chunk_values: u64::MAX,
            note: Arc::new(PageNote::default()),
            column: "height".into(),
            dictionary: Dictionary::default(),
        }
        .get_next_page()
    }

    /// A late-filtered read looks only at the sample's rows from the current group on, not at every
    /// row kept from earlier groups: the work stays linear in the groups.
    #[test]
    fn rows_held_inspects_only_the_current_groups_suffix() {
        use std::cell::Cell;
        let groups = 2_000u64;
        let per = 4u64;
        let mut items: Vec<u64> = Vec::new();
        let looked = Cell::new(0u64);
        for g in 0..groups {
            let base = g * per;
            items.extend((1..=per).map(|r| base + r));
            let (chosen, mine) = rows_held(
                &items,
                |&id| {
                    looked.set(looked.get() + 1);
                    id
                },
                base,
                per as usize,
            );
            assert_eq!(chosen, vec![true; per as usize]);
            assert_eq!(mine, (items.len() - per as usize..items.len()).collect::<Vec<_>>());
        }
        // Binary search plus the suffix: far below the quadratic groups * rows / 2 of a full scan.
        assert!(looked.get() < groups * (per + 16), "inspected {} entries", looked.get());
    }

    /// The page's own encoding must be in the chunk's list: a chunk that lists one delta encoding
    /// doesn't make a page in the other one declared.
    #[test]
    fn checked_pages_refuse_a_delta_page_of_the_other_delta_encoding() {
        let mut flat = delta_flat(3, 4);
        flat.extend_from_slice(b"ababab");
        let mut both = delta_flat(3, 0);
        both.extend(delta_flat(3, 4));
        both.extend_from_slice(b"ababab");
        for v2 in [false, true] {
            let length = || delta_page(0, flat.clone(), 3, Encoding::DELTA_LENGTH_BYTE_ARRAY, v2);
            let prefixed = || delta_page(0, both.clone(), 3, Encoding::DELTA_BYTE_ARRAY, v2);
            let error = checked_listing(length(), &[Encoding::DELTA_BYTE_ARRAY]).unwrap_err().to_string();
            assert!(error.contains("the DELTA_LENGTH_BYTE_ARRAY encoding, which its column chunk doesn't list"), "v2 {v2}: {error}");
            let error = checked_listing(prefixed(), &[Encoding::DELTA_LENGTH_BYTE_ARRAY]).unwrap_err().to_string();
            assert!(error.contains("the DELTA_BYTE_ARRAY encoding, which its column chunk doesn't list"), "v2 {v2}: {error}");
            assert!(checked_listing(length(), &[Encoding::DELTA_LENGTH_BYTE_ARRAY]).unwrap().is_some(), "v2 {v2}");
            assert!(checked_listing(prefixed(), &[Encoding::DELTA_BYTE_ARRAY]).unwrap().is_some(), "v2 {v2}");
            assert!(
                checked_listing(length(), &[Encoding::DELTA_BYTE_ARRAY, Encoding::DELTA_LENGTH_BYTE_ARRAY]).unwrap().is_some(),
                "v2 {v2}"
            );
        }
    }

    /// A data page tells the pace its size and its values.
    #[test]
    fn checked_pages_note_the_data_page_they_hand_over() {
        for page in [data_page(40, Encoding::PLAIN), data_page_v2(40, Encoding::PLAIN)] {
            let note = Arc::new(PageNote::default());
            let mut pages = CheckedPages {
                pages: Box::new(Pages(vec![page].into_iter())),
                bits: 32,
                limit: u64::MAX,
                chunk_bytes: None,
                delta_listed: [false; 2],
                max_def: 0,
                max_rep: 0,
                chunk_values: u64::MAX,
                note: note.clone(),
                column: "c".into(),
                dictionary: Dictionary::default(),
            };
            assert!(pages.get_next_page().unwrap().is_some());
            assert_eq!((note.page.load(Ordering::Relaxed), note.in_page.load(Ordering::Relaxed)), (40, 1));
        }
    }

    #[test]
    fn parquet_budget_charges_short_text_allocations() {
        use arrow_array::{ArrayRef, RecordBatch, StringArray};
        let rows = 512;
        let column: ArrayRef = Arc::new(StringArray::from(vec!["x"; rows]));
        let batch = RecordBatch::try_from_iter([("label", column)]).unwrap();
        let mut bytes = Vec::new();
        let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut bytes, batch.schema(), None).unwrap();
        writer.write(&batch).unwrap();
        writer.close().unwrap();
        let reader = SerializedFileReader::new(Bytes::from(bytes)).unwrap();
        let rg = reader.get_row_group(0).unwrap();
        let take = vec![true; rows];
        let read = |bytes| read_values(rg.as_ref(), 0, &take, &Budget::new(bytes, 0));
        let Err(error) = read(4096) else { panic!("short text allocations exceed the budget") };
        assert!(error.to_string().contains("decoded-column budget"));
        let decoded = read((rows * crate::memory::allocation_block(1)) as u64).unwrap();
        assert_eq!(decoded.values.len(), rows);
        assert_eq!(decoded.values.first(), Some(&Value::Text("x".into())));
    }

    /// The length of text as `from_utf8_lossy` makes it, for any bytes.
    #[test]
    fn text_len_is_the_length_of_the_lossy_string() {
        for bytes in
            [&b""[..], b"abc", "h\u{e9}llo \u{4e2d}".as_bytes(), b"\xff", b"a\xffb\xfe\xfec", b"\xe2\x82", b"ok\xe2\x82", b"\xf0\x9f\x98"]
        {
            let decoded = parquet_text(bytes);
            assert_eq!(decoded, String::from_utf8_lossy(bytes), "{bytes:?}");
            assert_eq!(text_len(bytes), decoded.len(), "{bytes:?}");
            assert_eq!(crate::memory::allocation_block(decoded.capacity()), crate::memory::allocation_block(text_len(bytes)), "{bytes:?}");
        }
    }

    /// The length of a time's text as `clock_value` makes it, and none for one it can't.
    #[test]
    fn clock_len_is_the_length_of_the_time_text() {
        use parquet::basic::TimeUnit;
        for unit in [TimeUnit::MILLIS, TimeUnit::MICROS, TimeUnit::NANOS] {
            for utc in [true, false] {
                for n in [-1, 0, 1, 500, 1000, 1_500, 86_399_999, 3_723_004_005_006, 86_399_999_999_999, 86_400_000_000_000, i64::MAX] {
                    let want = match clock_value(n, (unit, utc)) {
                        Value::Text(t) => Some(t.len()),
                        _ => None,
                    };
                    assert_eq!(clock_len(n, (unit, utc)), want, "{n} {utc}");
                }
            }
        }
    }

    #[test]
    fn timestamp_layout_stops_before_scanning_the_whole_layer() {
        let fields = [Field::new("date", FieldType::DateTime)];
        let row = crate::Feature::new(1, None, vec![Value::DateTime(crate::DateTime::with_offset(0, 60).unwrap())]);
        let mut layout = DateLayout::default();
        let probe = Arc::new(crate::progress::tests::Counted { after_checks: Some(1), ..Default::default() });
        let _guard = crate::progress::install(Some(probe));
        let rows = std::iter::repeat_n(row.as_row(), BATCH * 2);
        assert!(matches!(layout.add(&fields, rows), Err(DataError::Cancelled)));
        assert_eq!(layout.counts, vec![BATCH]);
    }

    /// A DELTA_BINARY_PACKED stream of `count` values, written as the format lays it out: blocks of
    /// 128 values in 4 miniblocks of 32, whose bit widths cycle through `widths` (a miniblock past
    /// the last value has width 0 and no bytes), the packed bytes all zero.
    fn delta_bits(count: u32, first: u8, widths: [u8; 4]) -> Vec<u8> {
        let mut out = delta_head(count, first);
        let mut left = count.saturating_sub(1);
        let mut at = 0;
        while left > 0 {
            out.push(0);
            let mut packed = 0usize;
            let mut bits = Vec::new();
            for _ in 0..4 {
                let width = if left == 0 { 0 } else { widths[at % 4] };
                at += 1;
                left = left.saturating_sub(32);
                bits.push(width);
                packed += usize::from(width) * 32 / 8;
            }
            out.extend(bits);
            out.extend(std::iter::repeat_n(0u8, packed));
        }
        out
    }

    /// The header of such a stream: block size 128, 4 miniblocks, the count, the first value.
    fn delta_head(count: u32, first: u8) -> Vec<u8> {
        let mut out = vec![0x80, 0x01, 0x04];
        out.extend(uleb_bytes(u64::from(count)));
        out.push(first);
        out
    }

    /// `delta_bits` of width 0 (a run of equal values).
    fn delta_flat(count: u32, first: u8) -> Vec<u8> {
        delta_bits(count, first, [0; 4])
    }

    fn uleb_bytes(mut n: u64) -> Vec<u8> {
        let mut out = Vec::new();
        loop {
            let low = (n & 0x7f) as u8;
            n >>= 7;
            if n == 0 {
                out.push(low);
                return out;
            }
            out.push(low | 0x80);
        }
    }

    fn delta_page(levels: usize, values: Vec<u8>, num_values: u32, encoding: Encoding, v2: bool) -> Page {
        let mut buf = vec![0xAAu8; levels];
        buf.extend(values);
        let buf = Bytes::from(buf);
        if v2 {
            Page::DataPageV2 {
                buf,
                num_values,
                encoding,
                num_nulls: 0,
                num_rows: num_values,
                def_levels_byte_len: u32::try_from(levels).unwrap_or(0),
                rep_levels_byte_len: 0,
                is_compressed: false,
                statistics: None,
            }
        } else {
            Page::DataPage {
                buf,
                num_values,
                encoding,
                def_level_encoding: Encoding::RLE,
                rep_level_encoding: Encoding::RLE,
                statistics: None,
            }
        }
    }

    /// `page` through [`CheckedPages`] of a column with `max_def` levels, in a chunk of `chunk_values`
    /// values, with `left` bytes of budget.
    fn checked_in(page: Page, max_def: i16, chunk_values: u64, left: u64) -> parquet::errors::Result<Option<Page>> {
        let note = Arc::new(PageNote::default());
        note.left.store(left, Ordering::Relaxed);
        CheckedPages {
            pages: Box::new(Pages(vec![page].into_iter())),
            bits: 32,
            limit: u64::MAX,
            chunk_bytes: None,
            delta_listed: [true; 2],
            max_def,
            max_rep: 0,
            chunk_values,
            note,
            column: "c".into(),
            dictionary: Dictionary::default(),
        }
        .get_next_page()
    }

    /// A version 1 delta page of a column with a definition level, its levels `levels` in front.
    fn delta_page_with_levels(levels: Vec<u8>, values: Vec<u8>, num_values: u32, def_level_encoding: Encoding) -> Page {
        Page::DataPage {
            buf: Bytes::from([levels, values].concat()),
            num_values,
            encoding: Encoding::DELTA_BYTE_ARRAY,
            def_level_encoding,
            rep_level_encoding: Encoding::RLE,
            statistics: None,
        }
    }

    /// The two streams of a DELTA_BYTE_ARRAY page of `count` values, then `tail` bytes.
    fn delta_bytes(count: u32, widths: [u8; 4], tail: &[u8]) -> Vec<u8> {
        [delta_bits(count, 0, widths), delta_bits(count, 4, widths), tail.to_vec()].concat()
    }

    /// A delta page whose count is more than its values, or more than its bytes can hold, or whose
    /// header is cut off or malformed, is refused before the crate's decoder sizes an array from the
    /// count (a few bytes can say two billion values), and a sound one is handed over. Each refusal
    /// says which of these it is.
    #[test]
    fn checked_pages_refuse_a_delta_page_with_a_count_its_bytes_cannot_hold() {
        let huge = delta_head(i32::MAX as u32, 0);
        let delta = Encoding::DELTA_BYTE_ARRAY;
        let lengths = Encoding::DELTA_LENGTH_BYTE_ARRAY;
        let sound = delta_bytes(3, [0; 4], b"ababab");
        // Widths that need bits, over several blocks.
        let wide = delta_bytes(300, [3, 0, 5, 7], &[b'a'; 600]);
        for v2 in [false, true] {
            // Level bytes in front, in version 2 (a version 1 page of a column without levels has none).
            for levels in [0, 2] {
                if !v2 && levels > 0 {
                    continue;
                }
                let at = format!("v2 {v2} levels {levels}");
                let page = |values: Vec<u8>, n: u32, e| delta_page(levels, values, n, e, v2);
                let refused = |values: Vec<u8>, n: u32, e| checked(page(values, n, e), None, 1 << 30, true).unwrap_err().to_string();
                let says = |error: String, what: &str| {
                    assert!(error.contains(&format!("a delta page is refused: {what}")), "{at}: {error} -- wanted {what}")
                };
                says(refused(huge.clone(), 3, delta), "a stream says it holds 2147483647 values, more than the page's 3");
                says(refused(huge.clone(), 3, lengths), "a stream says it holds 2147483647 values, more than the page's 3");
                // A count the page's own value count allows, but its few bytes can't hold.
                says(
                    refused([delta_head(1000, 0), vec![0; 5]].concat(), 1000, delta),
                    "its 1000 values need more blocks than its 11 bytes can hold",
                );
                // The decoder's arrays for that count, more than the budget has.
                let error = checked_in(page(delta_flat(1 << 20, 0), 1 << 20, lengths), 0, u64::MAX, 1 << 10).unwrap_err().to_string();
                says(
                    error,
                    "a stream says it holds 1048576 values, whose arrays of 4 bytes each are more than the 1024 bytes the decoded-column budget has left",
                );
                // Cut off in its header, a block's minimum delta or widths, or not a header at all.
                let flat = delta_flat(3, 0);
                for (cut, what) in [
                    (0, "a stream header is cut off or malformed"),
                    (2, "a stream header is cut off or malformed"),
                    (4, "a stream header is cut off or malformed"),
                    (5, "its 3 values need more blocks than its 5 bytes can hold"),
                    (7, "its 3 values need more blocks than its 7 bytes can hold"),
                    (9, "its 3 values need more blocks than its 9 bytes can hold"),
                ] {
                    says(refused(flat[..cut].to_vec(), 3, delta), what);
                }
                says(refused(vec![0x80; 12], 3, delta), "a stream header is cut off or malformed");
                says(
                    refused(vec![0x81, 0x01, 0x04, 0x03, 0x00], 3, delta),
                    "its block of 129 values in 4 miniblocks is not one the format allows",
                );
                says(
                    refused(vec![0x80, 0x01, 0x00, 0x03, 0x00], 3, delta),
                    "its block of 128 values in 0 miniblocks is not one the format allows",
                );
                says(
                    refused(vec![0x80, 0x01, 0x03, 0x03, 0x00], 3, delta),
                    "its block of 128 values in 3 miniblocks is not one the format allows",
                );
                // A width above 32, and packed bytes the page doesn't have.
                let mut wide_bits = delta_flat(3, 0);
                wide_bits[6] = 33;
                says(refused(wide_bits, 3, delta), "a miniblock has a bit width of 33, more than 32");
                let mut packed = delta_bits(3, 0, [3, 0, 0, 0]);
                packed.truncate(packed.len() - 1);
                says(refused(packed, 3, delta), "its 3 values need more bytes than the page's 21 bytes can hold");
                // The two streams' counts must agree.
                let odd = [delta_flat(3, 0), delta_flat(2, 4)].concat();
                says(refused(odd, 3, delta), "it has 3 prefix lengths and 2 suffixes");
                // Sound pages go through, and so does a column of nothing but nulls.
                for (values, n) in
                    [(sound.clone(), 3), (wide.clone(), 300), (delta_bytes(0, [0; 4], b""), 3), (delta_bytes(1, [0; 4], b"aa"), 1)]
                {
                    assert!(checked(page(values, n, delta), None, 1 << 30, true).unwrap().is_some(), "{at}");
                }
                assert!(
                    checked(page([delta_flat(3, 4), b"ababab".to_vec()].concat(), 3, lengths), None, 1 << 30, true).unwrap().is_some(),
                    "{at}"
                );
                // The lengths run one byte past the page, in either encoding: refused, as the
                // crate would slice past the end.
                says(
                    refused([delta_flat(3, 4), b"ababa".to_vec()].concat(), 3, lengths),
                    "its values are longer than the page: 6 bytes, of 5 left",
                );
                says(refused(delta_bytes(3, [0; 4], b"ababa"), 3, delta), "its values are longer than the page: 6 bytes, of 5 left");
                // A negative length (zigzag 3 is -2).
                says(refused([delta_flat(3, 3), b"ab".to_vec()].concat(), 3, lengths), "a value has a negative length");
            }
        }
    }

    /// Levels in front of a version 1 page's values: an RLE stream with its length, in the order
    /// the crate reads them, and a page with them cut off or in no encoding a page has is refused.
    #[test]
    fn checked_pages_find_the_values_after_a_version_one_pages_levels() {
        let sound = delta_bytes(300, [3, 0, 5, 7], &[b'a'; 600]);
        let rle = |bytes: &[u8]| [u32::try_from(bytes.len()).unwrap().to_le_bytes().to_vec(), bytes.to_vec()].concat();
        let page = |levels: Vec<u8>, values: Vec<u8>, encoding| delta_page_with_levels(levels, values, 300, encoding);
        // A definition level stream of 3 bytes, then the values.
        assert!(checked_in(page(rle(&[1, 2, 3]), sound.clone(), Encoding::RLE), 1, u64::MAX, u64::MAX).unwrap().is_some());
        assert!(checked_in(page(rle(&[]), sound.clone(), Encoding::RLE), 1, u64::MAX, u64::MAX).unwrap().is_some());
        let error = checked_in(page(vec![9, 0], vec![], Encoding::RLE), 1, u64::MAX, u64::MAX).unwrap_err().to_string();
        assert!(error.contains("a delta page is refused: its levels are cut off"), "{error}");
        let error = checked_in(page(rle(&[1]), sound.clone(), Encoding::PLAIN), 1, u64::MAX, u64::MAX).unwrap_err().to_string();
        assert!(error.contains("its levels are in the PLAIN encoding, which a page can't have"), "{error}");
        // A level length that runs past the page.
        let error = checked_in(page(vec![0xff, 0xff, 0xff, 0x7f], sound, Encoding::RLE), 1, u64::MAX, u64::MAX).unwrap_err().to_string();
        assert!(error.contains("its levels are longer than the page"), "{error}");
    }

    /// A stream says it holds more values than the column chunk does: refused, though the page's own
    /// count allows it; and one the budget left can't hold the arrays of, though the whole limit could.
    #[test]
    fn checked_pages_hold_a_delta_count_to_the_chunk_and_the_budget_left() {
        let values = delta_bytes(300, [3, 0, 5, 7], &[b'a'; 600]);
        let page = || delta_page(0, values.clone(), 300, Encoding::DELTA_BYTE_ARRAY, true);
        assert!(checked_in(page(), 0, 300, 2400).unwrap().is_some());
        let error = checked_in(page(), 0, 299, u64::MAX).unwrap_err().to_string();
        assert!(error.contains("more than the column chunk's 299"), "{error}");
        let error = checked_in(page(), 0, 300, 2399).unwrap_err().to_string();
        assert!(error.contains("the 2399 bytes the decoded-column budget has left"), "{error}");
    }

    /// A row group with more rows than a vector read takes is refused, naming the group and both
    /// counts, not read short; one within it gives every point in the extent.
    #[test]
    fn read_vectors_refuses_a_group_it_cant_read_whole() {
        use arrow_array::types::Float32Type;
        use arrow_array::{ArrayRef, BinaryArray, ListArray, RecordBatch};
        use arrow_schema::{DataType, Field as AField, Schema};
        let points: Vec<Vec<u8>> = [(1.0, 1.0), (2.0, 2.0), (3.0, 3.0)]
            .iter()
            .map(|&(x, y)| crate::wkb::encode(&crate::Geometry::Point(rustgis_geom::Coord::new(x, y))))
            .collect();
        let geometry: ArrayRef = Arc::new(BinaryArray::from_iter_values(points.iter()));
        let embedding: ArrayRef =
            Arc::new(ListArray::from_iter_primitive::<Float32Type, _, _>((0..3).map(|i| Some(vec![Some(i as f32), Some(1.0)]))));
        let item = Arc::new(AField::new("item", DataType::Float32, true));
        let schema = Arc::new(Schema::new(vec![
            AField::new("geometry", DataType::Binary, false),
            AField::new("embedding", DataType::List(item), true),
        ]));
        let batch = RecordBatch::try_new(schema.clone(), vec![geometry, embedding]).unwrap();
        let mut bytes = Vec::new();
        let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut bytes, schema, None).unwrap();
        writer.write(&batch).unwrap();
        writer.close().unwrap();
        let url = "https://test.example/vectors-group-cap.parquet";
        remote::testing::serve(url, bytes);
        let everywhere = Extent::new(-180.0, -90.0, 180.0, 90.0);
        let read = |group_rows: usize| {
            remote::drive_blocking(
                remote::file(url),
                Arc::new(move || read_vectors_with(&remote::file(url), &everywhere, "embedding", (10, 10), group_rows)),
            )
        };
        let error = read(2).unwrap_err().to_string();
        assert!(error.contains("row group 0 has 3 rows, more than the 2 read from one"), "{error}");
        let v = read(3).unwrap();
        assert_eq!(v.points, [(1.0, 1.0), (2.0, 2.0), (3.0, 3.0)]);
        assert_eq!((v.dims, v.values.len()), (2, 6));
    }

    /// A vector read refuses a file whose statistics say it holds Z, M or non-point geometries,
    /// and decodes every row group's geometry column to check placement while returning only the
    /// points inside the extent.
    #[test]
    fn read_vectors_checks_every_groups_placement_and_refuses_by_types() {
        use arrow_array::types::Float32Type;
        use arrow_array::{ArrayRef, BinaryArray, ListArray, RecordBatch};
        use arrow_schema::{DataType, Field as AField, Schema};
        use rustgis_geom::Coord;
        // Two points near the origin, then `far` in a row group of its own.
        let file = |far: crate::Geometry| {
            let rows = [crate::Geometry::Point(Coord::new(1.0, 1.0)), crate::Geometry::Point(Coord::new(2.0, 2.0)), far];
            let geometry: ArrayRef = Arc::new(BinaryArray::from_iter_values(rows.iter().map(crate::wkb::encode)));
            let embedding: ArrayRef =
                Arc::new(ListArray::from_iter_primitive::<Float32Type, _, _>((0..3).map(|i| Some(vec![Some(i as f32), Some(1.0)]))));
            let item = Arc::new(AField::new("item", DataType::Float32, true));
            let schema = Arc::new(Schema::new(vec![
                AField::new("geometry", DataType::Binary, false),
                AField::new("embedding", DataType::List(item), true),
            ]));
            let batch = RecordBatch::try_new(schema.clone(), vec![geometry, embedding]).unwrap();
            let props = parquet::file::properties::WriterProperties::builder().set_max_row_group_row_count(Some(2)).build();
            let mut bytes = Vec::new();
            let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut bytes, schema, Some(props)).unwrap();
            writer.write(&batch).unwrap();
            writer.close().unwrap();
            bytes
        };
        let near = Extent::new(0.0, 0.0, 3.0, 3.0);
        let read = |url: &'static str, bytes: Vec<u8>, far: [f64; 4], types: &[Vec<i32>]| {
            remote::testing::serve(url, with_native_stats(&bytes, 0, &[Some([1.0, 2.0, 1.0, 2.0]), Some(far)], types));
            remote::drive_blocking(remote::file(url), Arc::new(move || read_vectors(&remote::file(url), &near, "embedding", 10, 10)))
        };
        let line = || file(crate::Geometry::Line(vec![vec![Coord::new(20.0, 20.0), Coord::new(21.0, 21.0)]]));
        let error = read("https://test.example/vectors-line-typed.parquet", line(), [20.0, 21.0, 20.0, 21.0], &[vec![1], vec![5]]);
        let error = error.unwrap_err().to_string();
        assert!(error.contains("its statistics say it holds geometries that aren't single points"), "{error}");
        // Without types the far group is read, and its line refuses the file.
        let error = read("https://test.example/vectors-untyped.parquet", line(), [20.0, 21.0, 20.0, 21.0], &[vec![1], vec![]]);
        let error = error.unwrap_err().to_string();
        assert!(error.contains("1 of its geometries aren't single points"), "{error}");
        // A point beyond longitude/latitude is read, and refuses the file, though its box misses.
        let beyond = file(crate::Geometry::Point(Coord::new(200.0, 0.0)));
        let error = read("https://test.example/vectors-beyond.parquet", beyond, [200.0, 200.0, 0.0, 0.0], &[vec![1], vec![1]]);
        let error = error.unwrap_err().to_string();
        assert!(error.contains("have no place in longitude/latitude"), "{error}");
        // Honest far points outside the extent are checked for placement and excluded from the
        // result; a point inside the extent is returned even when its native box misses.
        let far = file(crate::Geometry::Point(Coord::new(20.0, 20.0)));
        let v = read("https://test.example/vectors-far.parquet", far, [20.0, 20.0, 20.0, 20.0], &[vec![1], vec![1]]).unwrap();
        assert_eq!(v.points, [(1.0, 1.0), (2.0, 2.0)]);
        let near_disjoint_box = file(crate::Geometry::Point(Coord::new(2.5, 2.5)));
        let v = read(
            "https://test.example/vectors-near-disjoint-box.parquet",
            near_disjoint_box,
            [20.0, 20.0, 20.0, 20.0],
            &[vec![1], vec![1]],
        )
        .unwrap();
        assert_eq!(v.points, [(1.0, 1.0), (2.0, 2.0), (2.5, 2.5)]);
        let near_box = file(crate::Geometry::Point(Coord::new(2.5, 2.5)));
        let v = read("https://test.example/vectors-near.parquet", near_box, [2.5, 2.5, 2.5, 2.5], &[vec![1], vec![1]]).unwrap();
        assert_eq!(v.points, [(1.0, 1.0), (2.0, 2.0), (2.5, 2.5)]);
    }

    /// A row group holding a `POINT EMPTY` beside a point outside the requested extent has honest
    /// type `[1]` and an in-range native box that misses the extent, because native boxes leave
    /// out empty geometries. `read_vectors` must still decode its geometry and refuse the file
    /// with the same error as reading the whole file.
    #[test]
    fn read_vectors_refuses_empty_point_in_disjoint_group() {
        use arrow_array::types::Float32Type;
        use arrow_array::{ArrayRef, BinaryArray, ListArray, RecordBatch};
        use arrow_schema::{DataType, Field as AField, Schema};
        use rustgis_geom::Coord;
        let build = |rows: &[crate::Geometry], group_size: usize| {
            let geometry: ArrayRef = Arc::new(BinaryArray::from_iter_values(rows.iter().map(crate::wkb::encode)));
            let embedding: ArrayRef = Arc::new(ListArray::from_iter_primitive::<Float32Type, _, _>(
                (0..rows.len()).map(|i| Some(vec![Some(i as f32), Some(1.0)])),
            ));
            let item = Arc::new(AField::new("item", DataType::Float32, true));
            let schema = Arc::new(Schema::new(vec![
                AField::new("geometry", DataType::Binary, false),
                AField::new("embedding", DataType::List(item), true),
            ]));
            let batch = RecordBatch::try_new(schema.clone(), vec![geometry, embedding]).unwrap();
            let props = parquet::file::properties::WriterProperties::builder().set_max_row_group_row_count(Some(group_size)).build();
            let mut bytes = Vec::new();
            let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut bytes, schema, Some(props)).unwrap();
            writer.write(&batch).unwrap();
            writer.close().unwrap();
            bytes
        };
        let empty = crate::Geometry::Point(Coord::new(f64::NAN, f64::NAN));
        let single_raw = build(&[crate::Geometry::Point(Coord::new(20.0, 20.0)), empty.clone()], 2);
        let single = with_native_stats(&single_raw, 0, &[Some([20.0, 20.0, 20.0, 20.0])], &[vec![1]]);
        let near = Extent::new(0.0, 0.0, 3.0, 3.0);
        let everywhere = Extent::new(-180.0, -90.0, 180.0, 90.0);
        let read_at = |url: &'static str, bytes: Vec<u8>, e: Extent| {
            remote::testing::serve(url, bytes);
            remote::drive_blocking(remote::file(url), Arc::new(move || read_vectors(&remote::file(url), &e, "embedding", 10, 10)))
        };
        let whole_err = read_at("https://test.example/vectors-empty-whole.parquet", single.clone(), everywhere).unwrap_err().to_string();
        assert!(whole_err.contains("1 of its rows have no place in longitude/latitude"), "{whole_err}");
        let near_err = read_at("https://test.example/vectors-empty-near.parquet", single, near).unwrap_err().to_string();
        assert_eq!(near_err, whole_err);
        // Same refusal when a clean near group precedes the disjoint group holding POINT EMPTY.
        let two_raw = build(
            &[
                crate::Geometry::Point(Coord::new(1.0, 1.0)),
                crate::Geometry::Point(Coord::new(2.0, 2.0)),
                crate::Geometry::Point(Coord::new(20.0, 20.0)),
                empty,
            ],
            2,
        );
        let two = with_native_stats(&two_raw, 0, &[Some([1.0, 2.0, 1.0, 2.0]), Some([20.0, 20.0, 20.0, 20.0])], &[vec![1], vec![1]]);
        let two_err = read_at("https://test.example/vectors-empty-two.parquet", two, near).unwrap_err().to_string();
        assert_eq!(two_err, whole_err);
    }

    /// The layout `delta_stream` reads agrees with a real writer's: the count and the end of the
    /// stream (the page holds nothing else) for many shapes of values, in pages of one stream.
    #[test]
    fn delta_stream_ends_where_the_writer_ended_it() {
        use arrow_array::{ArrayRef, Int32Array, RecordBatch};
        use arrow_schema::{DataType, Field as AField, Schema};
        use parquet::file::reader::{FileReader as _, SerializedFileReader};
        let wide: Vec<i32> = (0..5000).map(|i| (i * 7919) % 100_003 - 50_000).collect();
        let shapes: Vec<Vec<i32>> = vec![
            vec![5],
            vec![5, 5],
            vec![0; 127],
            vec![3; 128],
            vec![3; 129],
            (0..300).collect(),
            (0..1000).map(|i| i * i % 1009).collect(),
            wide,
            (0..4096).map(|i| if i % 2 == 0 { i32::MAX - i } else { i32::MIN + i }).collect(),
        ];
        for values in shapes {
            let schema = Arc::new(Schema::new(vec![AField::new("v", DataType::Int32, false)]));
            let column: ArrayRef = Arc::new(Int32Array::from(values.clone()));
            let batch = RecordBatch::try_new(schema.clone(), vec![column]).unwrap();
            let props = ::parquet::file::properties::WriterProperties::builder()
                .set_dictionary_enabled(false)
                .set_encoding(Encoding::DELTA_BINARY_PACKED)
                .set_data_page_row_count_limit(usize::MAX)
                .set_data_page_size_limit(usize::MAX)
                .build();
            let mut bytes = Vec::new();
            let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut bytes, schema, Some(props)).unwrap();
            writer.write(&batch).unwrap();
            writer.close().unwrap();
            let reader = SerializedFileReader::new(Bytes::from(bytes)).unwrap();
            let mut pages = reader.get_row_group(0).unwrap().get_column_page_reader(0).unwrap();
            let mut seen = 0;
            while let Some(page) = pages.get_next_page().unwrap() {
                if let Page::DataPage { buf, num_values, .. } | Page::DataPageV2 { buf, num_values, .. } = &page {
                    let bounds = DeltaBounds { page: u64::MAX, chunk: u64::MAX, left: u64::MAX, per_value: 4 };
                    let (count, end) = delta_stream(buf, &bounds).unwrap();
                    assert_eq!((count, end), (u64::from(*num_values), buf.len()), "{} values", values.len());
                    // With bytes after it the stream still ends in the same place.
                    let longer = [buf.to_vec(), vec![0xAB; 9]].concat();
                    assert_eq!(delta_stream(&longer, &bounds).unwrap(), (count, end), "{} values", values.len());
                    seen += 1;
                }
            }
            assert!(seen > 0);
        }
    }

    /// The crate's decoders make an array of 4 bytes a value for each of a DELTA_BYTE_ARRAY page's two
    /// streams: a count the page and the chunk allow, but whose two arrays are more than the budget,
    /// is refused.
    #[test]
    fn checked_pages_refuse_a_delta_count_whose_arrays_are_more_than_the_budget() {
        let limit = 1u64 << 20;
        // Under a quarter of the limit: one array fits, the two don't.
        let count = u32::try_from(limit / 4 - 1).unwrap();
        let mut both = delta_flat(count, 0);
        both.extend(delta_flat(count, 4));
        let error = checked(delta_page(0, both, count, Encoding::DELTA_BYTE_ARRAY, true), None, limit, true).unwrap_err().to_string();
        assert!(error.contains("decoded-column budget"), "{error}");
        // The one array of DELTA_LENGTH_BYTE_ARRAY fits (empty values, so the page holds them).
        let page = delta_page(0, delta_flat(count, 0), count, Encoding::DELTA_LENGTH_BYTE_ARRAY, true);
        assert!(checked(page, None, limit, true).unwrap().is_some());
    }

    /// Levels written in the deprecated BIT_PACKED encoding have no length in front: the page's
    /// values start after as many bytes as its values have bits, as the crate reads them.
    #[test]
    fn checked_pages_read_past_bit_packed_levels() {
        let mut sound = delta_flat(3, 0);
        sound.extend(delta_flat(3, 4));
        sound.extend_from_slice(b"ababab");
        let mut buf = vec![0b101u8];
        buf.extend(sound);
        #[expect(deprecated, reason = "BIT_PACKED levels are deprecated but still read")]
        let def_level_encoding = Encoding::BIT_PACKED;
        let page = Page::DataPage {
            buf: Bytes::from(buf),
            num_values: 3,
            encoding: Encoding::DELTA_BYTE_ARRAY,
            def_level_encoding,
            rep_level_encoding: Encoding::RLE,
            statistics: None,
        };
        let mut pages = CheckedPages {
            pages: Box::new(Pages(vec![page].into_iter())),
            bits: 32,
            limit: u64::MAX,
            chunk_bytes: None,
            delta_listed: [true; 2],
            max_def: 1,
            max_rep: 0,
            chunk_values: u64::MAX,
            note: Arc::new(PageNote::default()),
            column: "c".into(),
            dictionary: Dictionary::default(),
        };
        assert!(pages.get_next_page().unwrap().is_some());
    }

    /// Headers handed out one by one, as a file's pages would be peeked at and skipped.
    struct Headers(Vec<PageMetadata>);

    impl Iterator for Headers {
        type Item = parquet::errors::Result<Page>;
        fn next(&mut self) -> Option<Self::Item> {
            None
        }
    }

    impl PageReader for Headers {
        fn get_next_page(&mut self) -> parquet::errors::Result<Option<Page>> {
            Ok(None)
        }
        fn peek_next_page(&mut self) -> parquet::errors::Result<Option<PageMetadata>> {
            Ok(self.0.first().cloned())
        }
        fn skip_next_page(&mut self) -> parquet::errors::Result<()> {
            self.0.remove(0);
            Ok(())
        }
        fn at_record_boundary(&mut self) -> parquet::errors::Result<bool> {
            Ok(true)
        }
    }

    /// A skip passes over the whole pages its run covers, and is stopped (an error, with the values
    /// it passed over noted) at a data page it would only skip part of, whose decoder it would set up.
    #[test]
    fn checked_pages_stop_a_skip_at_a_page_it_would_only_partly_pass_over() {
        let page = |rows| PageMetadata { num_rows: Some(rows), num_levels: Some(rows), is_dict: false };
        let dictionary = PageMetadata { num_rows: None, num_levels: None, is_dict: true };
        let note = Arc::new(PageNote::default());
        let mut pages = CheckedPages {
            pages: Box::new(Headers(vec![dictionary, page(4), page(4), page(4)])),
            bits: 32,
            limit: u64::MAX,
            chunk_bytes: None,
            delta_listed: [true; 2],
            max_def: 0,
            max_rep: 0,
            chunk_values: u64::MAX,
            note: note.clone(),
            column: "c".into(),
            dictionary: Dictionary::default(),
        };
        let budget = Budget::new(1 << 20, 0);
        let pace = Pace { watch: Some((&note, &budget)) };
        // Not skipping: a peek is a peek.
        assert!(pages.peek_next_page().unwrap().is_some_and(|m| m.is_dict));
        assert_eq!(pace.skip(10), 10, "a run from a page's start is asked for whole");
        assert!(pages.peek_next_page().unwrap().is_some_and(|m| m.is_dict), "a dictionary page is left to the crate");
        pages.skip_next_page().unwrap();
        for _ in 0..2 {
            assert_eq!(pages.peek_next_page().unwrap().and_then(|m| m.num_rows), Some(4));
            pages.skip_next_page().unwrap();
        }
        // 2 values of the run are left, the next page holds 4: the skip stops there.
        assert!(pages.peek_next_page().is_err());
        let (skipped, stopped) = pace.skipped(None, Err(parquet::errors::ParquetError::General("stop".into()))).unwrap();
        assert_eq!((skipped, stopped), (8, true));
        assert_eq!(note.skip_left.load(Ordering::Relaxed), NOT_SKIPPING);
        assert_eq!(pages.peek_next_page().unwrap().and_then(|m| m.num_rows), Some(4), "nothing was fetched");
        assert_eq!(pace.skip(2), 1, "the page is then taken a value at a time");
        // Another error is the caller's.
        assert_eq!(pace.skip(3), 3);
        assert!(pace.skipped(None, Err(parquet::errors::ParquetError::General("other".into()))).is_err());
        assert_eq!(pace.skipped(None, Ok(3)).unwrap(), (3, false));
    }

    /// A DELTA_BYTE_ARRAY column takes one value at a page's start, then no more than its page
    /// and what the budget left holds at that page's size; other columns take a batch.
    #[test]
    fn delta_pace_follows_the_page_and_the_budget_left() {
        let note = PageNote::default();
        let budget = Budget::new(8 << 10, 0);
        let pace = Pace { watch: Some((&note, &budget)) };
        assert_eq!(pace.take(5000), 1, "a page not yet seen");
        note.in_page.store(5000, Ordering::Relaxed);
        note.page.store(1024, Ordering::Relaxed);
        assert_eq!(pace.take(5000), 8, "8 KiB left holds eight values of a page of 1 KiB");
        pace.used(3);
        assert_eq!(note.in_page.load(Ordering::Relaxed), 4997);
        note.page.store(1 << 20, Ordering::Relaxed);
        assert_eq!(pace.take(5000), 1, "a page bigger than what is left still moves on");
        note.page.store(1, Ordering::Relaxed);
        note.in_page.store(100, Ordering::Relaxed);
        assert_eq!((pace.take(5000), pace.take(50)), (100, 50), "never past the page or the run");
        note.in_page.store(1 << 20, Ordering::Relaxed);
        assert_eq!(pace.take(1 << 20), BATCH, "small values take a full batch");
        pace.used(usize::MAX);
        assert_eq!(note.in_page.load(Ordering::Relaxed), 0);
        assert_eq!(Pace { watch: None }.take(1 << 20), BATCH);
        assert_eq!(Pace { watch: None }.take(7), 7);
        assert_eq!(Pace { watch: None }.skip(1 << 20), 1 << 20, "a skip of another encoding is one call");
        note.in_page.store(100, Ordering::Relaxed);
        assert_eq!(pace.skip(1 << 20), 100, "a skip inside a page takes no more than the page's rest");
        note.in_page.store(0, Ordering::Relaxed);
        assert_eq!(pace.skip(1 << 20), 1 << 20, "a delta column's skip starts a page with its whole run");
        assert_eq!(note.skip_left.load(Ordering::Relaxed), 1 << 20, "so the pages it covers pass undecoded");
    }

    fn point(x: f64, y: f64) -> Option<crate::Geometry> {
        Some(crate::Geometry::Point(crate::Coord::new(x, y)))
    }

    /// The ids a read of `e` gives.
    fn ids_in(s: &ParquetSource, e: Extent) -> Vec<u64> {
        let batch = s.read(&Request { extent: Some(e), limit: 1000, own: None }).unwrap();
        let mut ids: Vec<u64> = batch.features.iter().map(|f| f.id).collect();
        ids.sort_unstable();
        ids
    }

    /// Row groups are kept or passed over by the geometry column's own statistics, without a
    /// covering; their rows are still tested by geometry, and the statistics give the extent at
    /// open, with nothing said of a clean file. The third group's box leaves out its row at (11,
    /// 11), so that row is read only when the box is unknown: no box, a NaN or infinite bound, one in the wrong
    /// order, or when a group of the second row group's null geometries leaves the extent unknown.
    #[test]
    fn native_statistics_pass_over_row_groups() {
        let groups = vec![
            vec![point(0.0, 0.0), point(1.0, 1.0)],
            vec![point(10.0, 10.0), None, point(12.0, 12.0)],
            vec![point(20.0, 20.0), point(11.0, 11.0)],
        ];
        let around = Extent::new(10.5, 10.5, 11.5, 11.5);
        let lied = Some([20.0, 21.0, 20.0, 21.0]);
        let s = ParquetSource::open_bytes(
            native_test_file(&groups, false, &[Some([0.0, 1.0, 0.0, 1.0]), Some([10.0, 12.0, 10.0, 12.0]), lied]),
            "t",
        )
        .unwrap();
        assert!(s.info().notes.is_empty(), "{:?}", s.info().notes);
        assert!(s.info().indexed);
        assert_eq!(s.info().extent, Extent::new(0.0, 0.0, 21.0, 21.0));
        assert_eq!(ids_in(&s, Extent::new(9.0, 9.0, 13.0, 13.0)), [3, 5]);
        assert_eq!(ids_in(&s, around), Vec::<u64>::new());
        assert_eq!(ids_in(&s, Extent::new(-1.0, -1.0, 30.0, 30.0)), [1, 2, 3, 5, 6, 7]);
        for unknown in [
            None,
            Some([f64::NAN, 21.0, 20.0, 21.0]),
            Some([f64::INFINITY; 4]),
            Some([21.0, 20.0, 20.0, 21.0]),
            Some([20.0, 21.0, 21.0, 20.0]),
        ] {
            let boxes = [Some([0.0, 1.0, 0.0, 1.0]), Some([10.0, 12.0, 10.0, 12.0]), unknown];
            let s = ParquetSource::open_bytes(native_test_file(&groups, false, &boxes), "t").unwrap();
            assert_eq!(ids_in(&s, around), [7], "{unknown:?}");
            assert!(!s.info().indexed, "{unknown:?}");
            assert!(s.info().notes.is_empty(), "{:?}", s.info().notes);
        }
        // A group of null geometries alone has no box, and no row to read.
        let nulls = vec![vec![point(0.0, 0.0)], vec![None, None]];
        let s = ParquetSource::open_bytes(native_test_file(&nulls, false, &[Some([0.0, 0.0, 0.0, 0.0]), None]), "t").unwrap();
        assert!(s.info().indexed);
        assert_eq!(s.info().extent, Extent::new(0.0, 0.0, 0.0, 0.0));
    }

    /// An area read (a box of a file by its address) passes over a row group whose statistics' box
    /// misses the area, counting its null geometries from its null count and saying that empty
    /// ones there go uncounted; Clip's read, which keeps rows without a location, reads them all.
    #[test]
    fn an_area_read_passes_over_row_groups_by_their_statistics() {
        use crate::loss::LossCode;
        let groups = vec![vec![point(0.0, 0.0), point(1.0, 1.0)], vec![point(10.0, 10.0), None], vec![point(20.0, 20.0)]];
        let boxes = [Some([0.0, 1.0, 0.0, 1.0]), Some([10.0, 10.0, 10.0, 10.0]), Some([20.0, 20.0, 20.0, 20.0])];
        let s = ParquetSource::open_bytes(native_test_file(&groups, false, &boxes), "t").unwrap();
        let area = Extent::new(-0.5, -0.5, 1.5, 1.5);
        let (ds, report) = super::super::read_area(&s, area, None, false).unwrap();
        assert_eq!(ds.features.len(), 2);
        let said = |loss: Option<LossCode>, text: &str| report.messages.iter().any(|n| n.loss == loss && n.as_str().contains(text));
        assert!(said(Some(LossCode::DroppedFeature), "1 feature without a location"), "{:?}", report.messages);
        assert!(said(None, "2 row groups outside the area were passed over by their statistics"), "{:?}", report.messages);
        let batch = s.read_complete_extent(&Request { extent: Some(area), ..Request::all() }).unwrap();
        assert_eq!(batch.features.iter().map(|f| f.id).collect::<Vec<_>>(), [1, 2, 4]);
    }

    /// A footer claiming more null geometries in the groups passed over than they have rows is
    /// counted at their rows, and the count goes on without overflowing.
    #[test]
    fn an_area_read_counts_a_footers_null_counts_within_its_rows() {
        let groups = vec![vec![point(10.0, 10.0)], vec![point(20.0, 20.0)], vec![point(30.0, 30.0)], vec![point(0.0, 0.0), None]];
        let boxes = [Some([10.0, 10.0, 10.0, 10.0]), Some([20.0, 20.0, 20.0, 20.0]), Some([30.0, 30.0, 30.0, 30.0]), Some([0.0; 4])];
        let bytes = native_test_file(&groups, false, &boxes);
        let md = SerializedFileReader::new(Bytes::from(bytes.clone())).unwrap().metadata().clone();
        let nulls = |g: usize| if g < 3 { i64::MAX as u64 } else { 1 };
        let row_groups = md
            .row_groups()
            .iter()
            .enumerate()
            .map(|(g, group)| {
                let mut columns = group.columns().to_vec();
                let stats = parquet::file::statistics::Statistics::new::<ByteArray>(None, None, None, Some(nulls(g)), false);
                columns[0] = columns[0].clone().into_builder().set_statistics(stats).build().unwrap();
                group.clone().into_builder().set_column_metadata(columns).build().unwrap()
            })
            .collect();
        let md = ParquetMetaData::new(md.file_metadata().clone(), row_groups);
        let footer = footer_length(&bytes[bytes.len() - 12..]).unwrap() as usize + 8;
        let mut out = bytes[..bytes.len() - footer].to_vec();
        parquet::file::metadata::ParquetMetaDataWriter::new(&mut out, &md).finish().unwrap();
        let s = ParquetSource::open_bytes(out, "t").unwrap();
        let (ds, report) = super::super::read_area(&s, Extent::new(-1.0, -1.0, 1.0, 1.0), None, false).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(report.messages.iter().any(|n| n.as_str().contains("4 features without a location")), "{:?}", report.messages);
    }

    /// A group without a box counts as all null only by a null count equal to a valid row count:
    /// a footer giving neither leaves the file without an extent from statistics.
    #[test]
    fn a_group_without_a_box_or_counts_gives_no_native_extent() {
        let groups = vec![vec![point(1.0, 1.0)], vec![point(2.0, 2.0)]];
        let bytes = native_test_file(&groups, false, &[Some([1.0; 4]), None]);
        let md = SerializedFileReader::new(Bytes::from(bytes)).unwrap().metadata().clone();
        assert_eq!(native_extent(&md, 0, false), None);
        let mut row_groups = md.row_groups().to_vec();
        let mut columns = row_groups[1].columns().to_vec();
        columns[0] = columns[0].clone().into_builder().clear_statistics().build().unwrap();
        row_groups[1] = row_groups[1].clone().into_builder().set_column_metadata(columns).set_num_rows(-1).build().unwrap();
        let md = ParquetMetaData::new(md.file_metadata().clone(), row_groups);
        assert_eq!(native_extent(&md, 0, false), None);
    }

    /// The statistics' box is preferred to a covering's, being the geometries' own; the covering
    /// still filters the rows of the groups read.
    #[test]
    fn native_statistics_are_preferred_to_a_covering() {
        let feature = |id, x| Feature::new(id, point(x, x), Vec::new());
        let (bytes, _, _) = write_features(GeometryType::Point, &[], Crs::LonLat.into(), Vec::new(), &mut |add| {
            add(&[feature(1, 1.0)])?;
            add(&[feature(2, 20.0), feature(3, 2.0)])
        })
        .unwrap();
        let s = ParquetSource::open_bytes(bytes.clone(), "t").unwrap();
        let geometry = s.geom_col;
        assert_eq!(ids_in(&s, Extent::new(1.5, 1.5, 2.5, 2.5)), [3]);
        let bytes = with_native_boxes(&bytes, geometry, &[Some([1.0, 1.0, 1.0, 1.0]), Some([20.0, 20.0, 20.0, 20.0])]);
        let s = ParquetSource::open_bytes(bytes, "t").unwrap();
        assert!(s.covering.is_some() && s.info().notes.is_empty(), "{:?}", s.info().notes);
        assert_eq!(ids_in(&s, Extent::new(1.5, 1.5, 2.5, 2.5)), Vec::<u64>::new());
        assert_eq!(ids_in(&s, Extent::new(0.0, 0.0, 30.0, 30.0)), [1, 2, 3]);
        assert_eq!(ids_in(&s, Extent::new(19.0, 19.0, 21.0, 21.0)), [2]);
    }

    /// When a file has both a native box and a covering whose placeholder bounds for an empty
    /// geometry lie outside the extent, the group must not be treated as wholly inside: sampling
    /// still filters through the covering so it does not spend a slot on the empty row.
    #[test]
    fn native_box_with_covering_placeholder_bounds_does_not_lose_sampling_slot() {
        use arrow_array::{ArrayRef, BinaryArray, Float64Array, RecordBatch, StructArray};
        use arrow_schema::{DataType, Field as AField, Fields, Schema};
        use rustgis_geom::Coord;
        let geoms = [
            crate::Geometry::Point(Coord::new(f64::NAN, f64::NAN)),
            crate::Geometry::Point(Coord::new(1.0, 1.0)),
            crate::Geometry::Point(Coord::new(2.0, 2.0)),
            crate::Geometry::Point(Coord::new(3.0, 3.0)),
        ];
        let boxes = [[-999.0, -999.0, -999.0, -999.0], [1.0, 1.0, 1.0, 1.0], [2.0, 2.0, 2.0, 2.0], [3.0, 3.0, 3.0, 3.0]];
        let bbox_fields: Fields = ["xmin", "ymin", "xmax", "ymax"].into_iter().map(|n| AField::new(n, DataType::Float64, false)).collect();
        let col = |k: usize| -> ArrayRef { Arc::new(Float64Array::from_iter_values(boxes.iter().map(|b| b[k]))) };
        let bbox: ArrayRef = Arc::new(StructArray::new(bbox_fields.clone(), vec![col(0), col(1), col(2), col(3)], None));
        let geometry: ArrayRef = Arc::new(BinaryArray::from_iter_values(geoms.iter().map(crate::wkb::encode)));
        let schema = Arc::new(Schema::new(vec![
            AField::new("geometry", DataType::Binary, false),
            AField::new("geometry_bbox", DataType::Struct(bbox_fields.clone()), false),
        ]));
        let batch = RecordBatch::try_new(schema.clone(), vec![geometry, bbox]).unwrap();
        let mut raw = Vec::new();
        let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut raw, schema, None).unwrap();
        writer.write(&batch).unwrap();
        writer.close().unwrap();
        // Native box excludes the empty point; all geometry and covering columns have 0 nulls.
        let bytes = with_native_stats(&raw, 0, &[Some([1.0, 3.0, 1.0, 3.0])], &[vec![1]]);
        let s = ParquetSource::open_bytes(bytes, "t").unwrap();
        let area = Extent::new(0.0, 0.0, 10.0, 10.0);
        let one = s.read(&Request { extent: Some(area), limit: 1, own: None }).unwrap();
        assert_eq!((one.features.len(), one.skipped), (1, 0));
        let two = s.read(&Request { extent: Some(area), limit: 2, own: None }).unwrap();
        assert_eq!((two.features.len(), two.skipped), (2, 0));
        // Clean case: a second group of ordinary points wholly outside the extent with honest
        // native + covering statistics is still passed over; the inside group's ordinary points
        // still sample cleanly.
        let clean_geoms = [
            crate::Geometry::Point(Coord::new(1.0, 1.0)),
            crate::Geometry::Point(Coord::new(2.0, 2.0)),
            crate::Geometry::Point(Coord::new(20.0, 20.0)),
            crate::Geometry::Point(Coord::new(21.0, 21.0)),
        ];
        let clean_boxes = [[1.0, 1.0, 1.0, 1.0], [2.0, 2.0, 2.0, 2.0], [20.0, 20.0, 20.0, 20.0], [21.0, 21.0, 21.0, 21.0]];
        let col = |k: usize| -> ArrayRef { Arc::new(Float64Array::from_iter_values(clean_boxes.iter().map(|b| b[k]))) };
        let bbox: ArrayRef = Arc::new(StructArray::new(bbox_fields.clone(), vec![col(0), col(1), col(2), col(3)], None));
        let geometry: ArrayRef = Arc::new(BinaryArray::from_iter_values(clean_geoms.iter().map(crate::wkb::encode)));
        let schema = Arc::new(Schema::new(vec![
            AField::new("geometry", DataType::Binary, false),
            AField::new("geometry_bbox", DataType::Struct(bbox_fields), false),
        ]));
        let batch = RecordBatch::try_new(schema.clone(), vec![geometry, bbox]).unwrap();
        let props = parquet::file::properties::WriterProperties::builder().set_max_row_group_row_count(Some(2)).build();
        let mut clean_raw = Vec::new();
        let mut writer = ::parquet::arrow::ArrowWriter::try_new(&mut clean_raw, schema, Some(props)).unwrap();
        writer.write(&batch).unwrap();
        writer.close().unwrap();
        let clean_bytes =
            with_native_stats(&clean_raw, 0, &[Some([1.0, 2.0, 1.0, 2.0]), Some([20.0, 21.0, 20.0, 21.0])], &[vec![1], vec![1]]);
        let clean = ParquetSource::open_bytes(clean_bytes, "clean").unwrap();
        assert_eq!(ids_in(&clean, area), [1, 2]);
        let one = clean.read(&Request { extent: Some(area), limit: 1, own: None }).unwrap();
        assert_eq!((one.features.len(), one.skipped), (1, 0));
    }

    /// A geography's box from 170° to -170° crosses the antimeridian: it meets either side of it,
    /// not the longitudes between, for a group of points; one that may hold a line takes every
    /// longitude. A geometry's box in that order is unknown, and its group read.
    #[test]
    fn a_geographys_box_may_cross_the_antimeridian() {
        let groups = vec![vec![point(175.0, 0.0), point(-175.0, 0.0), point(0.0, 0.0)]];
        let wrapped = [Some([170.0, -170.0, -1.0, 1.0])];
        let s = ParquetSource::open_bytes(native_test_file(&groups, true, &wrapped), "t").unwrap();
        assert!(s.info().notes.is_empty(), "{:?}", s.info().notes);
        assert_eq!(s.info().extent, Extent::new(-180.0, -1.0, 180.0, 1.0));
        assert_eq!(ids_in(&s, Extent::new(174.0, -1.0, 176.0, 1.0)), [1]);
        assert_eq!(ids_in(&s, Extent::new(-176.0, -1.0, -174.0, 1.0)), [2]);
        assert_eq!(ids_in(&s, Extent::new(-1.0, -1.0, 1.0, 1.0)), Vec::<u64>::new());
        let s = ParquetSource::open_bytes(native_test_file(&groups, false, &wrapped), "t").unwrap();
        assert_eq!(ids_in(&s, Extent::new(-1.0, -1.0, 1.0, 1.0)), [3]);
        assert!(!s.info().indexed);
        // A line across it is tested by its box in plane, from -175° to 175°, as without statistics.
        let line = Some(crate::Geometry::Line(vec![vec![crate::Coord::new(175.0, 0.0), crate::Coord::new(-175.0, 0.0)]]));
        let s = ParquetSource::open_bytes(native_test_file(&[vec![line]], true, &[Some([175.0, -175.0, 0.0, 0.0])]), "t").unwrap();
        assert_eq!(ids_in(&s, Extent::new(-1.0, -1.0, 1.0, 1.0)), [1]);
    }

    /// A wrapped geography box whose longitude endpoint lies outside ±180° (such as `[200, -175]`)
    /// is treated as unknown as a whole before splitting, never keeping only the in-range half.
    #[test]
    fn a_wrapped_geography_box_past_180_is_treated_as_unknown() {
        let groups = vec![vec![point(200.0, 0.0), point(-175.0, 0.0)]];
        let plain = ParquetSource::open_bytes(native_test_file(&groups, true, &[None]), "plain").unwrap();
        let wrapped = ParquetSource::open_bytes(native_test_file(&groups, true, &[Some([200.0, -175.0, 0.0, 0.0])]), "wrapped").unwrap();
        assert!(!wrapped.info().indexed);
        let around_200 = Extent::new(199.0, -1.0, 201.0, 1.0);
        assert_eq!(ids_in(&wrapped, around_200), ids_in(&plain, around_200));
        assert_eq!(ids_in(&wrapped, around_200), [1]);
        assert_eq!(ids_in(&wrapped, Extent::new(-176.0, -1.0, -174.0, 1.0)), [2]);
        // Symmetric out-of-range xmax: `[175, -200]` with Point(-200, 0) is unknown too.
        let west = vec![vec![point(175.0, 0.0), point(-200.0, 0.0)]];
        let west_plain = ParquetSource::open_bytes(native_test_file(&west, true, &[None]), "west-plain").unwrap();
        let west_wrapped =
            ParquetSource::open_bytes(native_test_file(&west, true, &[Some([175.0, -200.0, 0.0, 0.0])]), "west-wrapped").unwrap();
        assert!(!west_wrapped.info().indexed);
        let around_neg_200 = Extent::new(-201.0, -1.0, -199.0, 1.0);
        assert_eq!(ids_in(&west_wrapped, around_neg_200), ids_in(&west_plain, around_neg_200));
        assert_eq!(ids_in(&west_wrapped, around_neg_200), [2]);
        // Non-point wrapped geography box with an endpoint past ±180° is unknown too.
        let line = Some(crate::Geometry::Line(vec![vec![crate::Coord::new(200.0, 0.0), crate::Coord::new(-175.0, 0.0)]]));
        let line_wrapped =
            ParquetSource::open_bytes(native_test_file(&[vec![line]], true, &[Some([200.0, -175.0, 0.0, 0.0])]), "line").unwrap();
        assert!(!line_wrapped.info().indexed);
        assert_eq!(ids_in(&line_wrapped, around_200), [1]);
    }

    /// GeoParquet 2.0 takes Parquet's GEOMETRY type, its system inline as PROJJSON (none for
    /// longitude/latitude), `geo` version 2.0.0, and each row group's box and types in its
    /// statistics, computed from its geometries: empty and null ones are in no box. No covering
    /// unless asked for; RustGIS reads it back with nothing to say.
    #[test]
    fn geoparquet_2_writes_the_geometry_type_and_its_statistics() {
        use crate::{Coord, Geometry};
        let utm = Crs::from_epsg(26915).unwrap();
        let point = |id, x: f64| Feature::new(id, Some(Geometry::Point(Coord::new(x, x + 1.0))), Vec::new());
        let line = Feature::new(3, Some(Geometry::Line(vec![vec![Coord::new(5.0, 6.0), Coord::new(7.0, 9.0)]])), Vec::new());
        let empty = Feature::new(4, Some(Geometry::MultiPoint(Vec::new())), Vec::new());
        let ring = vec![Coord::new(5.5, 6.5), Coord::new(6.0, 6.5), Coord::new(6.0, 7.0), Coord::new(5.5, 6.5)];
        let polygon = Feature::new(7, Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let v2 = |covering| ParquetLayout { version: GeoParquetVersion::V2_0, covering, spatial_order: None };
        for (crs, layout) in [(Crs::LonLat, v2(None)), (utm, v2(None)), (Crs::LonLat, v2(Some(true)))] {
            let (bytes, _, _) = write_features_laid(layout, GeometryType::Point, &[], crs.into(), Vec::new(), &mut |add| {
                add(&[point(1, 1.0), point(2, 2.0)])?;
                add(&[line.clone(), empty.clone(), Feature::new(5, None, Vec::new()), polygon.clone()])?;
                add(&[Feature::new(6, None, Vec::new())])
            })
            .unwrap();
            let reader = SerializedFileReader::new(Bytes::from(bytes.clone())).unwrap();
            let md = reader.metadata();
            let schema = md.file_metadata().schema_descr();
            let geometry = (0..schema.num_columns()).find(|&i| schema.column(i).name() == "geometry").unwrap();
            let Some(LogicalType::Geometry(parquet::basic::GeometryType { crs: written })) =
                schema.column(geometry).logical_type_ref().cloned()
            else {
                panic!("not a GEOMETRY column: {:?}", schema.column(geometry).logical_type_ref());
            };
            assert_eq!(written.is_some(), crs != Crs::LonLat, "{crs:?}");
            if let Some(text) = written {
                assert_eq!(crs_code(serde_json::from_str(&text).ok().as_ref()), Some(26915));
            }
            let has_bbox = (0..schema.num_columns()).any(|i| schema.column(i).path().string().starts_with("bbox."));
            assert_eq!(has_bbox, layout.covering == Some(true));
            let geo: serde_json::Value = serde_json::from_str(&declared_key(md, "geo")).unwrap();
            assert_eq!(geo["version"], "2.0.0");
            assert_eq!(geo["columns"]["geometry"].get("covering").is_some(), has_bbox);
            let stats: Vec<_> = (0..3).map(|g| md.row_group(g).column(geometry).geo_statistics().cloned()).collect();
            let boxed = |g: usize| {
                stats[g].as_ref().and_then(|s| s.bounding_box()).map(|b| [b.get_xmin(), b.get_xmax(), b.get_ymin(), b.get_ymax()])
            };
            let types = |g: usize| stats[g].as_ref().and_then(|s| s.geospatial_types()).cloned();
            assert_eq!((boxed(0), types(0)), (Some([1.0, 2.0, 2.0, 3.0]), Some(vec![1])));
            assert_eq!((boxed(1), types(1)), (Some([5.0, 7.0, 6.0, 9.0]), Some(vec![4, 5, 6])));
            assert_eq!((boxed(2), types(2)), (None, None));
            let back = ParquetSource::open_bytes(bytes, "back").unwrap();
            assert!(back.info().notes.is_empty(), "{:?}", back.info().notes);
            assert_eq!(back.coord_crs(), crs);
            let all = back.read(&Request { extent: None, limit: 10, own: None }).unwrap();
            // The empty multipoint is an unreadable row in a whole read, as in 1.1.
            assert_eq!((all.features.len(), all.skipped), (6, 1));
        }
    }

    /// The `geo` metadata of a file, as text.
    fn declared_key(md: &ParquetMetaData, key: &str) -> String {
        let kv = md.file_metadata().key_value_metadata().unwrap();
        kv.iter().find(|k| k.key == key).and_then(|k| k.value.clone()).unwrap()
    }
}
