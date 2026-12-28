//! GeoParquet publishing: the file written again in the form it was read from, the layer's rows in
//! place of its own.

use super::{Published, refuse_link, refused, source_lock};
use crate::source::FeatureSource;
use crate::source::parquet::{MAX_FOOTER, ParquetSource, footer_length};
use crate::sync::{FileSync, Synced};
use crate::{DataError, Dataset, Result};
use std::path::Path;

/// Publishes a layer read whole from the GeoParquet at `path` when it and the file were as `synced`
/// records. Like a Shapefile, a Parquet file can't change one row in place, so the whole file is
/// written again, and only when nothing but the edits changes:
///
/// 1. The file is as it was when the layer was read, and reads now as the layer was read, with
///    nothing said: a read that drops or rounds anything can't be written back.
/// 2. Every column of the file is one RustGIS reads and writes back with the type it has
///    ([`ParquetSource::form`]): a list, map or struct, a binary column, another geometry column, a
///    decimal, an unsigned integer, an INT96 or time-of-day value would be lost or changed, so the
///    file is refused, naming them, as is one with geometry collections. Carrying such columns
///    through needs Arrow, which RustGIS doesn't build in. A geometry column of Parquet's `GEOGRAPHY` type is refused too. A
///    GeoParquet 2.0 file (Parquet's own `GEOMETRY` type) is written as 2.0: the type, with its
///    coordinate system inline, and each row group's box and geometry types in its statistics.
/// 3. The layer has the file's fields, with their types, in the file's coordinate system.
/// 4. The layer, written, reads back as the layer: every value its column couldn't hold (a whole
///    number past an INT32, a decimal single precision rounds, a time between a column's
///    milliseconds) is named, and anything else that reads back otherwise refuses the write.
/// 5. When the `geo` metadata says rings wind counterclockwise, a ring wound the other way (an
///    exterior counterclockwise, a hole clockwise, at its lowest, then leftmost, vertex, so a ring
///    that crosses itself turns as its outline does), the file's own rings too, is turned, and how
///    many were, in how many rows, is said: the shape is the same, its vertices in the other order.
///    A ring with no way round (its points in a line, too few, or touching itself at that
///    vertex) is written as it is, and counted in the same notice. In longitude and latitude (in
///    whatever angular unit), a ring that loops around a pole is written as it is, without a
///    notice, as its winding says which side is inside. (A file with spherical edges, whose
///    winding says the same of every ring, doesn't read losslessly and is refused under 1.)
///
/// A shape of one part is written in the type the file has such shapes in, for one part (`Polygon`)
/// or for several (`MultiPolygon`). A file with both has them all in the type most are in, and how
/// many of its shapes had the other is said.
///
/// The file keeps its columns, their order and types, each column's codec (at that codec's
/// default level: a file doesn't record the level it was written at), its largest row group's
/// size, its writer version and its key-value metadata, the `geo` metadata's `bbox` and
/// `geometry_types` and a pandas range index's length set for the rows written. A bbox covering is
/// kept only where the file had one. Its rows are the layer's, in the layer's order, never sorted
/// in space as an export sorts them. A bloom filter is built again for each column that had one,
/// and page indexes for every column. The row groups' sort order isn't written again, as edits may
/// have changed it, and is said (`dropped.sort-order`). A file with key-value metadata on a column
/// chunk is refused: `parquet` 60.2 skips field 8 of the footer's `ColumnMetaData`, so RustGIS
/// inspects that compact-Thrift field directly rather than silently leaving the metadata out.
///
/// It holds the file's read (as large as the layer) until it is compared, then the file written
/// (its size) and that file read back (as large as the layer), which becomes the layer's rows: at
/// most two of the layer's size beside the layer, for a file of several row groups. Each read
/// decodes a whole row group at once, so a file written as one large group peaks at about four
/// times the layer: before reading, the largest group's size, twice, is planned against what
/// [`crate::memory::planned`] leaves, and past it the publish is refused, pointing to Export
/// Features or a file of smaller row groups ([`fits_in_memory`]). The file written, held whole
/// until it is read back, takes what is left of that plan beside one decoded group, and the
/// write is refused once it holds more. The new file is placed beside the old one,
/// checked against the bytes meant, and renamed over it while the source lock is held. Looks at
/// Cancel throughout.
pub fn geoparquet(ds: &Dataset, path: &Path, synced: &Synced) -> Result<Published> {
    geoparquet_with(ds, path, synced, None)
}

/// Whether `rewind` turns none of `ds`'s rings, looking at Cancel as it goes ([`crate::sync::Pace`]).
fn none_turned(ds: &Dataset, rewind: crate::sync::Rewrite<'_>) -> Result<bool> {
    let mut pace = crate::sync::Pace::default();
    for f in ds.features.rows() {
        pace.row(f)?;
        if rewind(f).is_some() {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Refuses a layer with measures for a GeoParquet 1.x file, which has no place for them.
fn refuse_measures(ds: &Dataset, path: &Path) -> Result<()> {
    let (mut n, mut pace) = (0usize, crate::sync::Pace::default());
    for row in ds.features.rows() {
        pace.row(row)?;
        n += usize::from(row.zm().is_some_and(|zm| zm.m().is_some()));
    }
    if n == 0 {
        return Ok(());
    }
    Err(refused(
        path,
        format!(
            "{n} feature(s) of the layer have measures (M), which GeoParquet 1 has no place for; export the layer as GeoParquet 2.0 instead"
        ),
    ))
}

/// [`geoparquet`], of the layer `known` holds, given its digests made before
/// ([`crate::sync::Known`]): when the file reads back as the layer is, to the bit, with no ring to
/// turn, they are the rows read back's too, and neither those nor the layer are hashed again to
/// compare them.
pub fn geoparquet_known(known: &crate::sync::Known<'_>, path: &Path, synced: &Synced) -> Result<Published> {
    geoparquet_with(known.layer(), path, synced, Some(known))
}

/// [`geoparquet`], with any digests of `ds` made before: `known`, of `ds` itself.
fn geoparquet_with(ds: &Dataset, path: &Path, synced: &Synced, known: Option<&crate::sync::Known<'_>>) -> Result<Published> {
    let _lock = source_lock(path)?;
    let unchanged = || -> Result<()> {
        refuse_link(path, path)?;
        let changed = synced.files.changed(path)?;
        if changed.is_empty() { Ok(()) } else { Err(refused(path, format!("{} changed since the layer was read", changed.join(", ")))) }
    };
    unchanged()?;
    if column_chunks_have_metadata(path)? {
        return Err(refused(
            path,
            "a column chunk has key-value metadata, which this version of RustGIS can't keep; export a copy instead",
        ));
    }
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let src = ParquetSource::open_path(path, &name)?;
    let mut form = src.form().map_err(|why| refused(path, why))?;
    let budget = memory_budget();
    fits_in_memory(path, form.group_bytes, budget)?;
    let (mut as_read, report) = crate::source::split::materialize(&src)?;
    // What the read said (dates rounded, a coordinate system assumed) can't be
    // written back as the file had it.
    let said: Vec<&str> = src.info().notes.texts().chain(report.messages.texts()).collect();
    if !said.is_empty() || !report.split.is_empty() || report.skipped > 0 {
        let why = if said.is_empty() { "it reads as layers of several geometry types".to_string() } else { said.join("; ") };
        return Err(refused(path, format!("reading it isn't lossless ({why}), so a rewrite wouldn't keep the file")));
    }
    src.keep_types(&mut form).map_err(|why| refused(path, why))?;
    drop(src);
    let declared = as_read.coord_crs();
    if ds.coord_crs() != declared {
        return Err(refused(
            path,
            format!(
                "the file's coordinates are in {}, and the layer holds them in {}; add the file again to publish to it, or export a copy",
                declared.label(),
                ds.coord_crs().label()
            ),
        ));
    }
    if ds.crs.unwrap_or(declared) != as_read.crs.unwrap_or(declared) {
        return Err(refused(
            path,
            format!(
                "the file's coordinates are in {}, and the layer's coordinate system was defined as {} since; export a copy instead",
                declared.label(),
                ds.crs.unwrap_or(declared).label()
            ),
        ));
    }
    as_read.crs = ds.crs;
    if synced.digest_of(&as_read)? != synced.digest() {
        return Err(refused(path, "it reads otherwise now than when the layer was read; add the file again to compare it"));
    }
    drop(as_read);
    let same_fields =
        ds.fields.len() == form.fields.len() && ds.fields.iter().zip(&form.fields).all(|(a, b)| a.name == b.name && a.ty == b.ty);
    if !same_fields {
        return Err(refused(
            path,
            "the layer's fields aren't the file's (a field was added, removed, renamed or changed type), and a rewrite keeps the file's columns; export a copy instead",
        ));
    }
    if !form.native {
        refuse_measures(ds, path)?;
    }
    // The file written is held until it is read back, a group decoded beside it.
    let written = form.write(ds, budget.saturating_sub(form.group_bytes)).map_err(|e| map_publish_err(path, e))?;
    if !written.unfit.is_empty() {
        let named: Vec<String> = written.unfit.iter().map(|(column, n)| format!("{column} ({n})")).collect();
        return Err(refused(path, format!("its columns' types can't hold some of the layer's values: {}", named.join(", "))));
    }
    let shared = std::sync::Arc::new(written.bytes);
    let back = ParquetSource::open_shared(crate::source::Shared(shared.clone()), &name)?;
    let (mut read, report) = crate::source::split::materialize(&back).map_err(|e| map_publish_err(path, e))?;
    // The file written must read as cleanly as the file did.
    let said: Vec<&str> = back.info().notes.texts().chain(report.messages.texts()).collect();
    if !said.is_empty() || !report.split.is_empty() || report.skipped > 0 {
        return Err(refused(path, format!("the file written doesn't read back as it was meant ({})", said.join("; "))));
    }
    drop(back);
    read.crs = ds.crs;
    read.source.clone_from(&ds.source);
    // Compared with the layer's rows as they were meant to be written: rings wound as the file
    // says. Rows that are the layer's to the bit, none of its rings turned, are those, and then
    // the layer's digests are theirs.
    let rewind = |row: crate::RowRef<'_>| form.rewind(&*row.geometry()?, row.zm().as_deref());
    let same = match known {
        Some(known) if none_turned(ds, &rewind)? => known.of_same(&read),
        _ => None,
    };
    if same.is_none() && synced.digest_of(&read)? != synced.digest_of_rewritten(ds, &rewind)? {
        return Err(refused(path, "the file couldn't hold the edited layer's geometry and values"));
    }
    let bytes = std::sync::Arc::unwrap_or_clone(shared);
    let targets = vec![(path.to_path_buf(), bytes)];
    // The file as it will be, hashed while the rows read back are, unless they are the layer's.
    let ((rows, native), files) = crate::sync::digests_and_record(&read, same, || FileSync::of_written(path, &targets))?;
    // Named for the Shapefile's parts, it stages any files beside their targets.
    let staged = crate::io::stage_shapefile(&targets)?;
    let placed = (|| -> Result<()> {
        let (temporary, _) = staged.first().ok_or_else(|| refused(path, "no file was staged"))?;
        let (_, meant) = targets.first().ok_or_else(|| refused(path, "no file was written to stage"))?;
        if !same_bytes(temporary, meant)? {
            return Err(refused(path, "the staged file didn't read back as written"));
        }
        unchanged()?;
        crate::progress::check()?;
        crate::io::rename_file(temporary, path)?;
        crate::io::sync_folder(path);
        Ok(())
    })();
    crate::io::unstage(&staged);
    placed?;
    // Its rows are the layer's, in the layer's order: the file's claim that they are sorted isn't
    // written again, and is said.
    let mut notes = crate::loss::Notes::default();
    // Not a loss: the same shapes, their vertices in the other order.
    let (rings, in_rows) = written.rewound;
    let plural = |n: usize| if n == 1 { "" } else { "s" };
    let mut wound = Vec::new();
    if rings > 0 {
        let (s, r) = (plural(rings), plural(in_rows));
        wound.push(format!("{rings} ring{s} in {in_rows} row{r} rewound to match the file's declared orientation"));
    }
    if written.flat > 0 {
        let (k, s) = (written.flat, plural(written.flat));
        wound.push(format!("{k} ring{s} with no way round left as {}", if k == 1 { "it was" } else { "they were" }));
    }
    if !wound.is_empty() {
        notes.push(crate::loss::Note::plain(format!("{}: {}", path.display(), wound.join("; "))));
    }
    // Not a loss either: the same shapes, in the type the file has more of.
    if form.retyped > 0 {
        let n = form.retyped;
        notes.push(crate::loss::Note::plain(format!(
            "{}: {n} of the file's shapes of one part {} stored in another type than the rest (Polygon and MultiPolygon, for example), and any still in the layer now {} the type of the rest",
            path.display(),
            if n == 1 { "was" } else { "were" },
            if n == 1 { "has" } else { "have" }
        )));
    }
    if form.sorted_by > 0 {
        let s = if form.sorted_by == 1 { "" } else { "s" };
        notes.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedSortOrder,
            format!(
                "{}: the file no longer says its rows are sorted by {} column{s}, as they are written in the layer's order",
                path.display(),
                form.sorted_by
            ),
        ));
    }
    Ok(Published { files, read, rows, native, features: ds.features.len(), notes })
}

/// Whether any column chunk in the Parquet file at `path` has a non-empty
/// `ColumnMetaData.key_value_metadata` (field 8). `parquet` 60.2 deliberately skips that field on
/// read and cannot write it, so Publish to Source uses this small compact-Thrift inspection before
/// it rewrites a file. The file is unverified when this runs (before [`ParquetSource::open_path`]),
/// so the magic, footer length, nesting and every byte read are treated as hostile.
fn column_chunks_have_metadata(path: &Path) -> Result<bool> {
    use std::io::{Read, Seek, SeekFrom};

    let mut file = crate::provenance::open(path)?;
    let len = file.metadata()?.len();
    if len < 12 {
        return Err(refused(path, "it isn't a Parquet file"));
    }
    file.seek(SeekFrom::End(-12))?;
    let mut tail = [0u8; 12];
    file.read_exact(&mut tail)?;
    let footer_len = footer_length(&tail).map_err(|_| refused(path, "it isn't a Parquet file"))?;
    if footer_len > MAX_FOOTER {
        return Err(refused(
            path,
            format!(
                "its footer is {footer_len} bytes, past the {} MiB limit to inspect safely for column-chunk metadata; export a copy instead",
                MAX_FOOTER >> 20
            ),
        ));
    }
    if footer_len.saturating_add(12) > len {
        return Err(refused(path, format!("its footer length ({footer_len} bytes) exceeds the file size")));
    }
    let size = usize::try_from(footer_len)
        .map_err(|_| refused(path, "its footer is too long to inspect on this computer; export a copy instead"))?;
    crate::progress::check()?;
    let mut footer = Vec::new();
    footer.try_reserve_exact(size).map_err(|e| std::io::Error::new(std::io::ErrorKind::OutOfMemory, e))?;
    footer.resize(size, 0);
    let back = i64::try_from(footer_len.saturating_add(8))
        .map_err(|_| refused(path, "its footer is too long to inspect; export a copy instead"))?;
    file.seek(SeekFrom::End(-back))?;
    file.read_exact(&mut footer)?;
    Compact::new(&footer)
        .file_has_column_metadata()
        .map_err(|why| refused(path, format!("couldn't inspect its footer for column-chunk metadata ({why})")))
}

/// The compact-Thrift types used in a Parquet footer.
const T_STOP: u8 = 0;
const T_BOOL_TRUE: u8 = 1;
const T_BOOL_FALSE: u8 = 2;
const T_BYTE: u8 = 3;
const T_I16: u8 = 4;
const T_I32: u8 = 5;
const T_I64: u8 = 6;
const T_DOUBLE: u8 = 7;
const T_BINARY: u8 = 8;
const T_LIST: u8 = 9;
const T_SET: u8 = 10;
const T_MAP: u8 = 11;
const T_STRUCT: u8 = 12;
const T_UUID: u8 = 13;

/// A bounded compact-Thrift cursor. It decodes only enough structure to reach field 8 of every
/// column's metadata; everything else is skipped by type.
struct Compact<'a> {
    bytes: &'a [u8],
    at: usize,
}

impl<'a> Compact<'a> {
    const MAX_DEPTH: usize = 64;

    fn new(bytes: &'a [u8]) -> Self {
        Self { bytes, at: 0 }
    }

    fn byte(&mut self) -> std::result::Result<u8, &'static str> {
        let byte = self.bytes.get(self.at).copied().ok_or("the footer ends inside a value")?;
        self.at = self.at.saturating_add(1);
        Ok(byte)
    }

    fn varint(&mut self) -> std::result::Result<u64, &'static str> {
        let mut value = 0u64;
        for shift in (0..70).step_by(7) {
            let byte = self.byte()?;
            let part = u64::from(byte & 0x7f);
            if shift == 63 && part > 1 {
                return Err("a footer integer is too large");
            }
            value |= part << shift;
            if byte & 0x80 == 0 {
                return Ok(value);
            }
        }
        Err("a footer integer is too long")
    }

    fn count(&mut self) -> std::result::Result<usize, &'static str> {
        let n = self.varint()?;
        let n = usize::try_from(n).map_err(|_| "a footer collection is too large")?;
        if n > self.bytes.len() {
            return Err("a footer collection is too large");
        }
        Ok(n)
    }

    fn field(&mut self, last: i16) -> std::result::Result<Option<(i16, u8)>, &'static str> {
        let header = self.byte()?;
        let ty = header & 0x0f;
        if ty == T_STOP {
            return Ok(None);
        }
        let delta = i16::from(header >> 4);
        let id = if delta == 0 {
            let encoded = self.varint()?;
            let signed = i64::try_from(encoded >> 1).map_err(|_| "a footer field id is too large")?;
            let signed = if encoded & 1 == 0 { signed } else { -signed - 1 };
            i16::try_from(signed).map_err(|_| "a footer field id is too large")?
        } else {
            last.checked_add(delta).ok_or("a footer field id is too large")?
        };
        Ok(Some((id, ty)))
    }

    fn list(&mut self) -> std::result::Result<(u8, usize), &'static str> {
        let header = self.byte()?;
        let short = usize::from(header >> 4);
        let count = if short == 15 { self.count()? } else { short };
        self.collection_budget(count, 1)?;
        Ok((header & 0x0f, count))
    }

    /// Every collection value consumes at least one byte (and every map entry two). Besides
    /// bounding the count, this makes each loop iteration spend footer bytes, so nested hostile
    /// collections cannot make the decoder work without advancing its cursor.
    fn collection_budget(&self, count: usize, bytes_each: usize) -> std::result::Result<(), &'static str> {
        let needed = count.checked_mul(bytes_each).ok_or("a footer collection is too large")?;
        if needed > self.bytes.len().saturating_sub(self.at) {
            return Err("a footer collection is too large");
        }
        Ok(())
    }

    fn skip_bytes(&mut self, len: usize) -> std::result::Result<(), &'static str> {
        self.at = self.at.checked_add(len).filter(|end| *end <= self.bytes.len()).ok_or("the footer ends inside a value")?;
        Ok(())
    }

    fn skip(&mut self, ty: u8, depth: usize) -> std::result::Result<(), &'static str> {
        if depth > Self::MAX_DEPTH {
            return Err("the footer is nested too deeply");
        }
        match ty {
            T_BOOL_TRUE | T_BOOL_FALSE => Ok(()),
            T_BYTE => self.skip_bytes(1),
            T_I16 | T_I32 | T_I64 => self.varint().map(|_| ()),
            T_DOUBLE => self.skip_bytes(8),
            T_BINARY => {
                let len = self.count()?;
                self.skip_bytes(len)
            }
            T_LIST | T_SET => {
                let (element, count) = self.list()?;
                for _ in 0..count {
                    self.skip_collection_value(element, depth.saturating_add(1))?;
                }
                Ok(())
            }
            T_MAP => {
                let count = self.count()?;
                if count == 0 {
                    return Ok(());
                }
                let types = self.byte()?;
                self.collection_budget(count, 2)?;
                for _ in 0..count {
                    self.skip_collection_value(types >> 4, depth.saturating_add(1))?;
                    self.skip_collection_value(types & 0x0f, depth.saturating_add(1))?;
                }
                Ok(())
            }
            T_STRUCT => self.skip_struct(depth.saturating_add(1)),
            T_UUID => self.skip_bytes(16),
            _ => Err("the footer uses an unknown compact-Thrift type"),
        }
    }

    /// A boolean struct field stores its value in the field's type nibble, so [`Self::skip`]
    /// consumes no value byte. Collection booleans instead carry one compact boolean byte each
    /// (`0` or `2` for false, `1` for true, matching `parquet` 60.2).
    fn skip_collection_value(&mut self, ty: u8, depth: usize) -> std::result::Result<(), &'static str> {
        if matches!(ty, T_BOOL_TRUE | T_BOOL_FALSE) {
            return match self.byte()? {
                0 | T_BOOL_TRUE | T_BOOL_FALSE => Ok(()),
                _ => Err("a footer collection has an invalid boolean"),
            };
        }
        self.skip(ty, depth)
    }

    fn skip_struct(&mut self, depth: usize) -> std::result::Result<(), &'static str> {
        let mut last = 0;
        while let Some((id, ty)) = self.field(last)? {
            self.skip(ty, depth)?;
            last = id;
        }
        Ok(())
    }

    fn file_has_column_metadata(&mut self) -> std::result::Result<bool, &'static str> {
        let mut last = 0;
        while let Some((id, ty)) = self.field(last)? {
            if id == 4 {
                if ty != T_LIST {
                    return Err("the row groups aren't a list");
                }
                let (element, count) = self.list()?;
                if count > 0 && element != T_STRUCT {
                    return Err("a row group isn't a struct");
                }
                for _ in 0..count {
                    if self.row_group_has_column_metadata()? {
                        return Ok(true);
                    }
                }
            } else {
                self.skip(ty, 1)?;
            }
            last = id;
        }
        Ok(false)
    }

    fn row_group_has_column_metadata(&mut self) -> std::result::Result<bool, &'static str> {
        let mut last = 0;
        while let Some((id, ty)) = self.field(last)? {
            if id == 1 {
                if ty != T_LIST {
                    return Err("a row group's columns aren't a list");
                }
                let (element, count) = self.list()?;
                if count > 0 && element != T_STRUCT {
                    return Err("a column chunk isn't a struct");
                }
                for _ in 0..count {
                    if self.column_chunk_has_metadata()? {
                        return Ok(true);
                    }
                }
            } else {
                self.skip(ty, 2)?;
            }
            last = id;
        }
        Ok(false)
    }

    fn column_chunk_has_metadata(&mut self) -> std::result::Result<bool, &'static str> {
        let mut last = 0;
        while let Some((id, ty)) = self.field(last)? {
            if id == 3 {
                if ty != T_STRUCT {
                    return Err("a column chunk's metadata isn't a struct");
                }
                if self.column_metadata_has_entries()? {
                    return Ok(true);
                }
            } else {
                self.skip(ty, 3)?;
            }
            last = id;
        }
        Ok(false)
    }

    fn column_metadata_has_entries(&mut self) -> std::result::Result<bool, &'static str> {
        let mut last = 0;
        while let Some((id, ty)) = self.field(last)? {
            if id == 8 {
                if ty != T_LIST {
                    return Err("a column chunk's key-value metadata isn't a list");
                }
                let (element, count) = self.list()?;
                if count > 0 {
                    if element != T_STRUCT {
                        return Err("a column chunk's key-value metadata entry isn't a struct");
                    }
                    return Ok(true);
                }
            } else {
                self.skip(ty, 4)?;
            }
            last = id;
        }
        Ok(false)
    }

    /// The byte before field 9 in the first column's metadata, for inserting field 8 in a test
    /// fixture. This deliberately locates the field structurally instead of searching for a byte
    /// pattern that may also occur in column data or another footer value.
    #[cfg(test)]
    fn first_column_metadata_insert(&mut self) -> std::result::Result<usize, &'static str> {
        let mut last = 0;
        while let Some((id, ty)) = self.field(last)? {
            if id == 4 && ty == T_LIST {
                let (element, count) = self.list()?;
                if element != T_STRUCT || count == 0 {
                    return Err("the fixture has no row group");
                }
                return self.first_column_in_row_group();
            }
            self.skip(ty, 1)?;
            last = id;
        }
        Err("the fixture has no row groups")
    }

    #[cfg(test)]
    fn first_column_in_row_group(&mut self) -> std::result::Result<usize, &'static str> {
        let mut last = 0;
        while let Some((id, ty)) = self.field(last)? {
            if id == 1 && ty == T_LIST {
                let (element, count) = self.list()?;
                if element != T_STRUCT || count == 0 {
                    return Err("the fixture has no column chunk");
                }
                return self.first_column_chunk_metadata();
            }
            self.skip(ty, 2)?;
            last = id;
        }
        Err("the fixture has no columns")
    }

    #[cfg(test)]
    fn first_column_chunk_metadata(&mut self) -> std::result::Result<usize, &'static str> {
        let mut last = 0;
        while let Some((id, ty)) = self.field(last)? {
            if id == 3 && ty == T_STRUCT {
                return self.before_column_metadata_field_nine();
            }
            self.skip(ty, 3)?;
            last = id;
        }
        Err("the fixture has no column metadata")
    }

    #[cfg(test)]
    fn before_column_metadata_field_nine(&mut self) -> std::result::Result<usize, &'static str> {
        let mut last = 0;
        loop {
            let before = self.at;
            let Some((id, ty)) = self.field(last)? else {
                return Err("the fixture's column metadata has no data-page offset");
            };
            if id == 9 {
                return Ok(before);
            }
            self.skip(ty, 4)?;
            last = id;
        }
    }
}

/// The reads of the file a publish holds at once, each decoding a whole row group: the file's
/// read, kept until it is compared, and the file written read back.
const READS: u64 = 2;

/// The least memory [`memory_budget`] plans for, however much RustGIS holds already.
const BUDGET_FLOOR: usize = 512 << 20;

/// The memory a publish's reads may take now: what [`crate::memory::planned`] leaves, from
/// [`BUDGET_FLOOR`] up.
fn memory_budget() -> u64 {
    u64::try_from(crate::memory::planned(BUDGET_FLOOR, usize::MAX, 1)).unwrap_or(u64::MAX)
}

/// Refuses the publish of the file at `path` when its largest row group, `group_bytes`
/// uncompressed, decoded by each of the [`READS`] it holds, is more than `budget`.
fn fits_in_memory(path: &Path, group_bytes: u64, budget: u64) -> Result<()> {
    let need = group_bytes.saturating_mul(READS);
    if need <= budget {
        return Ok(());
    }
    let mib = |b: u64| b.div_ceil(1 << 20);
    Err(refused(
        path,
        format!(
            "publishing it would decode its largest row group ({} MiB) {READS} times at once, {} MiB, more than the {} MiB RustGIS can take for it now; write the layer to a new file with Export Features, or write the file again in smaller row groups and add it again",
            mib(group_bytes),
            mib(need),
            mib(budget)
        ),
    ))
}

/// Whether the file at `path` holds `bytes`, read a piece at a time (not a second copy of the
/// file), looking at Cancel between pieces.
fn same_bytes(path: &Path, bytes: &[u8]) -> Result<bool> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    if file.metadata()?.len() != bytes.len() as u64 {
        return Ok(false);
    }
    let mut piece = vec![0u8; 1 << 20];
    for expected in bytes.chunks(piece.len()) {
        crate::progress::check()?;
        let got = piece.get_mut(..expected.len()).unwrap_or_default();
        file.read_exact(got)?;
        if got != expected {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Keeps `DataError::Cancelled` so a Cancel is never taken for a refusal.
fn map_publish_err(path: &Path, e: DataError) -> DataError {
    match e {
        DataError::Cancelled => DataError::Cancelled,
        other => refused(path, other.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Value;
    use parquet::basic::Compression;
    use parquet::file::reader::FileReader;
    use std::path::PathBuf;
    use std::sync::Arc;

    /// A little-endian WKB point.
    fn point(x: f64, y: f64) -> Vec<u8> {
        let mut b = vec![1, 1, 0, 0, 0];
        b.extend(x.to_le_bytes());
        b.extend(y.to_le_bytes());
        b
    }

    /// A GeoParquet of three points, written by hand so each column's type and codec is known:
    /// `name` text in Snappy, `n` an INT32 and `v` a double in Zstandard, `extra` the given
    /// column (`None` for none), and a key-value entry of its own besides `geo`.
    fn fixture(dir: &Path, extra: Option<&str>) -> PathBuf {
        written_fixture(dir, extra, false, "")
    }

    /// [`fixture`], with `n` required when `required`, and `more` added to the geometry column's
    /// `geo` metadata (`,"orientation":…`).
    fn written_fixture(dir: &Path, extra: Option<&str>, required: bool, more: &str) -> PathBuf {
        let points = [(0., 0.), (1., 1.), (2., 2.)].map(|(x, y)| point(x, y));
        written_fixture_of(dir, extra, required, more, points, "Point", |b| b)
    }

    /// A little-endian WKB polygon of one ring.
    fn polygon(ring: &[(f64, f64)]) -> Vec<u8> {
        let mut b = vec![1, 3, 0, 0, 0, 1, 0, 0, 0];
        b.extend(u32::try_from(ring.len()).unwrap().to_le_bytes());
        for &(x, y) in ring {
            b.extend(x.to_le_bytes());
            b.extend(y.to_le_bytes());
        }
        b
    }

    /// [`written_fixture`] with the rows' geometry `shapes` (WKB), all of `kind`, and the writer's
    /// properties as `tune` leaves them.
    fn written_fixture_of(
        dir: &Path,
        extra: Option<&str>,
        required: bool,
        more: &str,
        shapes: [Vec<u8>; 3],
        kind: &str,
        tune: fn(parquet::file::properties::WriterPropertiesBuilder) -> parquet::file::properties::WriterPropertiesBuilder,
    ) -> PathBuf {
        use parquet::data_type::{ByteArray, ByteArrayType, DoubleType, Int32Type};
        let schema = format!(
            "message schema {{ optional binary geometry; optional binary name (STRING); {} int32 n; optional double v; {} }}",
            if required { "required" } else { "optional" },
            extra.unwrap_or("")
        );
        let schema = Arc::new(parquet::schema::parser::parse_message_type(&schema).unwrap());
        let geo = format!(
            r#"{{"version":"1.1.0","primary_column":"geometry","columns":{{"geometry":{{"encoding":"WKB","geometry_types":["{kind}"],"bbox":[0,0,2,2]{more}}}}}}}"#
        );
        let props = parquet::file::properties::WriterProperties::builder()
            .set_compression(Compression::ZSTD(Default::default()))
            .set_column_compression(parquet::schema::types::ColumnPath::from("name"), Compression::SNAPPY);
        let props = tune(props)
            .set_key_value_metadata(Some(vec![
                parquet::file::metadata::KeyValue::new("geo".into(), geo),
                parquet::file::metadata::KeyValue::new("kept".into(), "as it was".to_string()),
            ]))
            .build();
        let path = dir.join("sites.parquet");
        let mut w =
            parquet::file::writer::SerializedFileWriter::new(std::fs::File::create(&path).unwrap(), schema, Arc::new(props)).unwrap();
        let mut g = w.next_row_group().unwrap();
        let all = [1i16; 3];
        let mut c = g.next_column().unwrap().unwrap();
        let points: Vec<ByteArray> = shapes.into_iter().map(ByteArray::from).collect();
        c.typed::<ByteArrayType>().write_batch(&points, Some(&all), None).unwrap();
        c.close().unwrap();
        let mut c = g.next_column().unwrap().unwrap();
        let names: Vec<ByteArray> = ["a", "b", "c"].iter().map(|s| (*s).into()).collect();
        c.typed::<ByteArrayType>().write_batch(&names, Some(&all), None).unwrap();
        c.close().unwrap();
        let mut c = g.next_column().unwrap().unwrap();
        if required {
            c.typed::<Int32Type>().write_batch(&[1, 5, 2], None, None).unwrap();
        } else {
            c.typed::<Int32Type>().write_batch(&[1, 2], Some(&[1, 0, 1]), None).unwrap();
        }
        c.close().unwrap();
        let mut c = g.next_column().unwrap().unwrap();
        c.typed::<DoubleType>().write_batch(&[0.5, 1.5, 2.5], Some(&all), None).unwrap();
        c.close().unwrap();
        while let Some(mut c) = g.next_column().unwrap() {
            // A whole-number column: no values (as one annotated UNKNOWN holds).
            if let parquet::column::writer::ColumnWriter::Int32ColumnWriter(w) = c.untyped() {
                w.write_batch(&[], Some(&[0, 0, 0]), None).unwrap();
                c.close().unwrap();
                continue;
            }
            // A bounding-box corner: each point's own coordinate.
            if let parquet::column::writer::ColumnWriter::FloatColumnWriter(w) = c.untyped() {
                w.write_batch(&[0.0, 1.0, 2.0], Some(&all), None).unwrap();
                c.close().unwrap();
                continue;
            }
            // A JSON column: a JSON value in the first row.
            if c.typed::<ByteArrayType>().get_descriptor().converted_type() == parquet::basic::ConvertedType::JSON {
                c.typed::<ByteArrayType>().write_batch(&[ByteArray::from(&br#"{"a":1}"#[..])], Some(&[1, 0, 0]), None).unwrap();
                c.close().unwrap();
                continue;
            }
            // One value in the first row, none in the others, at the column's own levels.
            let (def, rep) = (c.typed::<ByteArrayType>().get_descriptor().max_def_level(), [0i16; 3]);
            let rep = (c.typed::<ByteArrayType>().get_descriptor().max_rep_level() > 0).then_some(&rep[..]);
            c.typed::<ByteArrayType>().write_batch(&[ByteArray::from(vec![1u8, 2])], Some(&[def, 0, 0]), rep).unwrap();
            c.close().unwrap();
        }
        g.close().unwrap();
        w.close().unwrap();
        path
    }

    /// The layer Add Data reads whole from `path`, and its sync record.
    fn read(path: &Path) -> (Dataset, Synced) {
        let ds = crate::io::read_path(path).unwrap().0;
        let sync = Synced::record(FileSync::read(path).unwrap(), &ds).unwrap();
        (ds, sync)
    }

    fn metadata(path: &Path) -> parquet::file::metadata::ParquetMetaData {
        parquet::file::reader::SerializedFileReader::new(std::fs::File::open(path).unwrap()).unwrap().metadata().clone()
    }

    /// A polygon stays in the type the file has it in, for one part or for several, in every row and
    /// the metadata; a file of both says how many change, and one of collections is refused.
    #[test]
    fn a_shape_of_one_part_keeps_its_type() {
        let square = |x: f64| polygon(&[(x, 0.), (x, 1.), (x + 1., 1.), (x + 1., 0.), (x, 0.)]);
        // A MultiPolygon (6) or a collection (7) of one.
        let holding = |ty: u8, x: f64| [vec![1, ty, 0, 0, 0, 1, 0, 0, 0], square(x)].concat();
        let publish = |shapes: [Vec<u8>; 3], kind: &str| {
            let dir = tempfile::tempdir().unwrap();
            let path = written_fixture_of(dir.path(), None, false, "", shapes, kind, |b| b);
            let was = wkb(&path);
            let (mut ds, sync) = read(&path);
            let n = ds.field_index("n").unwrap();
            ds.features.set_value(1, n, Value::Int(7));
            let notes = geoparquet(&ds, &path, &sync).map_err(|e| e.to_string())?.notes;
            let kv = metadata(&path).file_metadata().key_value_metadata().unwrap().clone();
            let geo = kv.into_iter().find(|e| e.key == "geo").unwrap().value.unwrap();
            assert!(geo.contains(&format!(r#""geometry_types":["{kind}"]"#)), "{geo}");
            let changed = wkb(&path).iter().zip(&was).filter(|(now, was)| now != was).count();
            Ok::<_, String>((changed, notes.texts().map(str::to_string).collect::<Vec<_>>()))
        };
        assert_eq!(publish([0., 1., 2.].map(square), "Polygon").unwrap(), (0, vec![]));
        assert_eq!(publish([0., 1., 2.].map(|x| holding(6, x)), "MultiPolygon").unwrap(), (0, vec![]));
        let (changed, said) = publish([square(0.), holding(6, 1.), square(2.)], "Polygon").unwrap();
        assert_eq!((changed, said.len()), (1, 1));
        assert!(said[0].contains("1 of the file's shapes of one part was stored in another type than the rest"), "{said:?}");
        let refused = publish([square(0.), holding(7, 1.), square(2.)], "Polygon").unwrap_err();
        assert!(refused.contains("1 of its rows hold a geometry collection"), "{refused}");
    }

    /// Booleans in an unknown collection consume their value bytes (including `0` for false as
    /// written by Go Thrift), leaving the following field header aligned so field 8 is still found.
    #[test]
    fn column_metadata_after_an_unknown_boolean_list_is_found() {
        // Field 7: list<bool> [true, false (0x02), false (0x00)]. Field 8: a list containing one struct.
        let footer = [0x79, 0x31, T_BOOL_TRUE, T_BOOL_FALSE, 0x00, 0x19, 0x1c, T_STOP];
        assert!(Compact::new(&footer).column_metadata_has_entries().unwrap());
    }

    /// Unknown `set`, `map` (empty and non-empty), and `uuid` fields are skipped cleanly so field 8
    /// after them is still found.
    #[test]
    fn column_metadata_after_set_map_and_uuid_is_found() {
        let footer = [
            // Field 5: set<byte> [1, 2].
            0x5a,
            0x23,
            0x01,
            0x02,
            // Field 6: empty map.
            0x1b,
            0x00,
            // Field 7: map<bool, binary> {true => "a"} (delta 1, count 1, types bool|binary).
            0x1b,
            0x01,
            (T_BOOL_TRUE << 4) | T_BINARY,
            T_BOOL_TRUE,
            0x01,
            b'a',
            // Field 8 (delta 1): list<struct> of 1 entry.
            0x19,
            0x1c,
            T_STOP,
        ];
        assert!(Compact::new(&footer).column_metadata_has_entries().unwrap());

        // Field 1: unknown UUID (16 bytes), followed by field 8 (delta 7): list<struct> of 1 entry.
        let mut with_uuid = vec![0x1d];
        with_uuid.extend_from_slice(&[0x55; 16]);
        with_uuid.extend_from_slice(&[0x79, 0x1c, T_STOP]);
        assert!(Compact::new(&with_uuid).column_metadata_has_entries().unwrap());
    }

    /// Empty lists encoded as `0x00` (count 0, element type 0) are accepted at row-group, column,
    /// and key-value metadata positions, matching `parquet` 60.2, while non-empty lists still
    /// require struct elements.
    #[test]
    fn empty_lists_encoded_with_zero_header_are_accepted() {
        // FileMetaData field 4 (row_groups): empty list encoded as 0x00.
        assert!(!Compact::new(&[0x49, 0x00, T_STOP]).file_has_column_metadata().unwrap());
        // RowGroup field 1 (columns): empty list encoded as 0x00.
        assert!(!Compact::new(&[0x19, 0x00, T_STOP]).row_group_has_column_metadata().unwrap());
        // ColumnMetaData field 8 (key_value_metadata): empty list encoded as 0x00.
        assert!(!Compact::new(&[0x89, 0x00, T_STOP]).column_metadata_has_entries().unwrap());
        // Non-empty list with non-struct element is still rejected.
        assert_eq!(
            Compact::new(&[0x89, 0x13, 0x00, T_STOP]).column_metadata_has_entries(),
            Err("a column chunk's key-value metadata entry isn't a struct")
        );
    }

    /// Truncated footers and footers nested deeper than `MAX_DEPTH` fail cleanly without panicking.
    #[test]
    fn hostile_compact_footers_are_rejected() {
        // Truncated inside a binary field (length <= total bytes, but exceeds remaining bytes).
        let truncated = [0x18, 0x03, b'a', b'b'];
        assert_eq!(Compact::new(&truncated).column_metadata_has_entries(), Err("the footer ends inside a value"));

        // Nested structs beyond MAX_DEPTH.
        let mut deep = vec![0x1c; Compact::MAX_DEPTH + 2];
        deep.push(T_STOP);
        assert_eq!(Compact::new(&deep).file_has_column_metadata(), Err("the footer is nested too deeply"));
    }

    /// Footers claiming more than `MAX_FOOTER` bytes are refused by the cap before allocating,
    /// distinct from footers whose length merely exceeds the file size.
    #[test]
    fn oversized_footer_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let over_cap = dir.path().join("huge_footer.parquet");
        let mut bytes = Vec::from(*b"PAR1");
        let over = u32::try_from(MAX_FOOTER + 1).unwrap();
        bytes.extend_from_slice(&over.to_le_bytes());
        bytes.extend_from_slice(b"PAR1");
        std::fs::write(&over_cap, bytes).unwrap();
        let error = column_chunks_have_metadata(&over_cap).err().unwrap().to_string();
        assert!(error.contains("past the 64 MiB limit"), "{error}");
        assert!(error.contains("export a copy instead"), "{error}");
        assert!(error.contains("nothing was written"), "{error}");

        let truncated = dir.path().join("short_footer.parquet");
        let mut short = Vec::from(*b"PAR1");
        short.extend_from_slice(&100u32.to_le_bytes());
        short.extend_from_slice(b"PAR1");
        std::fs::write(&truncated, short).unwrap();
        let error = column_chunks_have_metadata(&truncated).err().unwrap().to_string();
        assert!(error.contains("exceeds the file size"), "{error}");
        assert!(error.contains("nothing was written"), "{error}");
    }

    /// Footer inspection goes through the provenance open guard, so a protected path is refused
    /// before reading.
    #[test]
    fn column_chunk_metadata_check_enforces_open_guard() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        let guard = crate::open_guard::Guard::new(vec![dir.path().to_path_buf()], std::slice::from_ref(&path), "custom-guard-reason");
        let error = crate::open_guard::with_guard(Some(guard), || column_chunks_have_metadata(&path)).err().unwrap().to_string();
        assert!(error.contains("RustGIS's own settings, data or plugin folders"), "{error}");
        assert!(error.contains("custom-guard-reason"), "{error}");
    }

    /// A collection count must fit the bytes left even when its element type is boolean.
    #[test]
    fn compact_collection_count_is_bounded_by_remaining_bytes() {
        let mut compact = Compact::new(&[0x41, T_BOOL_TRUE, T_BOOL_FALSE]);
        assert_eq!(compact.skip(T_LIST, 0), Err("a footer collection is too large"));
    }

    /// Adds one key-value entry to field 8 of the first column chunk's `ColumnMetaData`. The
    /// ordinary `parquet` reader still accepts the result but does not expose that field.
    fn with_column_chunk_metadata(path: &Path) {
        let mut bytes = std::fs::read(path).unwrap();
        let end = bytes.len() - 8;
        let old_len = u32::from_le_bytes(bytes[end..end + 4].try_into().unwrap()) as usize;
        let footer = end - old_len;
        let within = Compact::new(&bytes[footer..end]).first_column_metadata_insert().unwrap();
        // Field 8 (delta 1), list, one struct; KeyValue fields 1 and 2 are the strings "key" and
        // "value", followed by the struct stop byte.
        let encoded = [0x19, 0x1c, 0x18, 3, b'k', b'e', b'y', 0x18, 5, b'v', b'a', b'l', b'u', b'e', 0];
        bytes.splice(footer + within..footer + within, encoded);
        // Field 9 used to be two ids after field 7. It is now one id after the inserted field 8.
        let field_nine = footer + within + encoded.len();
        assert_eq!(bytes[field_nine], 0x26);
        bytes[field_nine] = 0x16;
        let new_end = bytes.len() - 8;
        let new_len = u32::try_from(old_len + encoded.len()).unwrap();
        bytes[new_end..new_end + 4].copy_from_slice(&new_len.to_le_bytes());
        std::fs::write(path, bytes).unwrap();
    }

    /// A clean footer has no column-chunk metadata and publishes without a loss notice.
    #[test]
    fn a_clean_footer_has_no_column_chunk_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        assert!(!column_chunks_have_metadata(&path).unwrap());
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(0, n, Value::Int(4));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
    }

    /// Field 8 is visible to the footer inspection even though `parquet` 60.2 skips it. Publishing
    /// refuses before replacing the source, so no unreported metadata loss occurs.
    #[test]
    fn column_chunk_metadata_is_detected_and_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        with_column_chunk_metadata(&path);
        assert!(column_chunks_have_metadata(&path).unwrap());
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(0, n, Value::Int(4));
        let before = std::fs::read(&path).unwrap();
        let error = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(error.contains("column chunk has key-value metadata"), "{error}");
        assert!(error.contains("nothing was written"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// An edit is written back with nothing said: the file reads back as the layer, unchanged rows
    /// as they were, and keeps its columns, their types and codecs, and its own metadata.
    #[test]
    fn an_edit_is_written_back_in_the_files_form() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        let (mut ds, sync) = read(&path);
        let original = ds.clone();
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(7));
        ds.features.edit_rows(|rows| rows[1].geometry = Some(crate::Geometry::Point(crate::Coord::new(5.0, 1.0))));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        let (back, _) = read(&path);
        assert_eq!(back.fields, original.fields);
        for row in [0, 2] {
            let (a, b) = (back.features.row(row).unwrap(), original.features.row(row).unwrap());
            assert_eq!(a.geometry(), b.geometry(), "row {row}");
            for f in 0..original.fields.len() {
                assert_eq!(a.value(f), b.value(f), "row {row}, field {f}");
            }
        }
        assert_eq!(back.value(1, n), crate::ValueRef::Int(7));
        let md = metadata(&path);
        let columns = md.file_metadata().schema_descr();
        let types: Vec<String> =
            columns.columns().iter().map(|c| format!("{} {} {:?}", c.name(), c.physical_type(), c.logical_type_ref())).collect();
        let first = tempfile::tempdir().unwrap();
        let was = metadata(&fixture(first.path(), None));
        let types_were: Vec<String> = was
            .file_metadata()
            .schema_descr()
            .columns()
            .iter()
            .map(|c| format!("{} {} {:?}", c.name(), c.physical_type(), c.logical_type_ref()))
            .collect();
        assert_eq!(types, types_were);
        let codecs: Vec<Compression> = md.row_group(0).columns().iter().map(|c| c.compression()).collect();
        assert!(
            matches!(codecs.as_slice(), [Compression::ZSTD(_), Compression::SNAPPY, Compression::ZSTD(_), Compression::ZSTD(_)]),
            "{codecs:?}"
        );
        let kv = md.file_metadata().key_value_metadata().unwrap();
        assert!(kv.iter().any(|e| e.key == "kept" && e.value.as_deref() == Some("as it was")));
        let geo: serde_json::Value = serde_json::from_str(kv.iter().find(|e| e.key == "geo").unwrap().value.as_deref().unwrap()).unwrap();
        assert_eq!(geo["columns"]["geometry"]["bbox"], serde_json::json!([0.0, 0.0, 5.0, 2.0]));
        assert_eq!(published.files, FileSync::read(&path).unwrap());
    }

    /// The file changed since the layer was read refuses the publish, leaving it as it is.
    #[test]
    fn a_file_changed_since_the_read_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        let (ds, sync) = read(&path);
        std::fs::write(&path, fixture_with_other_rows(dir.path())).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("changed since the layer was read") && e.contains("nothing was written"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    /// Another file's bytes, as another program writing the file would leave.
    fn fixture_with_other_rows(dir: &Path) -> Vec<u8> {
        let other = dir.join("other");
        std::fs::create_dir(&other).unwrap();
        let mut b = std::fs::read(fixture(&other, None)).unwrap();
        b.extend_from_slice(b"\0");
        b
    }

    /// Cancel at each check in turn leaves the file as it was, until the publish runs to its end.
    #[test]
    fn cancelling_at_each_check_leaves_the_file_as_it_was() {
        struct At(std::sync::atomic::AtomicUsize);
        impl crate::progress::Probe for At {
            fn cancelled(&self) -> bool {
                self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst) == 0
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let dir = tempfile::tempdir().unwrap();
        // With an orientation, so the rings are counted as they are written.
        let path = written_fixture(dir.path(), None, false, r#","orientation":"counterclockwise""#);
        let (mut ds, sync) = read(&path);
        let name = ds.field_index("name").unwrap();
        ds.features.set_value(0, name, Value::Text("z".into()));
        let bytes = std::fs::read(&path).unwrap();
        for at in 0.. {
            assert!(at < 256, "the publish never ended");
            let probe = Arc::new(At(std::sync::atomic::AtomicUsize::new(at)));
            let result = {
                let _installed = crate::progress::install(Some(probe));
                geoparquet(&ds, &path, &sync)
            };
            match result {
                Err(DataError::Cancelled) => assert_eq!(std::fs::read(&path).unwrap(), bytes, "cancelled at check {at}"),
                Err(e) => panic!("{e}"),
                Ok(_) => break,
            }
            // The source lock's empty sidecar stays, by design (`source_lock`).
            let mut left: Vec<String> =
                std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
            left.sort();
            assert_eq!(left, [".sites.parquet.rustgis-lock", "sites.parquet"], "cancelled at check {at}");
        }
        assert_eq!(read(&path).0.value(0, name), crate::ValueRef::Text("z"));
    }

    /// A column RustGIS doesn't read is named, and the file left as it is.
    #[test]
    fn a_file_with_columns_rustgis_doesnt_read_is_refused_naming_them() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), Some("optional group tags (LIST) { repeated group list { optional binary element; } }"));
        let ds = crate::io::read_path(&path).unwrap().0;
        let sync = Synced::record(FileSync::read(&path).unwrap(), &ds).unwrap();
        let bytes = std::fs::read(&path).unwrap();
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("tags") && e.contains("a rewrite would lose") && e.contains("nothing was written"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    /// A value its column can't hold (a whole number past an INT32) is named with its count, and
    /// the file left as it is.
    #[test]
    fn a_value_its_column_cant_hold_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(0, n, Value::Int(i64::from(i32::MAX) + 1));
        let bytes = std::fs::read(&path).unwrap();
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("can't hold") && e.contains("n (1)"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
    }

    /// No value, or one past its width, in a column that takes no null is named and counted
    /// once, the file left as it is.
    #[test]
    fn no_value_in_a_required_column_is_named() {
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture(dir.path(), None, true, "");
        let (ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        let bytes = std::fs::read(&path).unwrap();
        for value in [Value::Null, Value::Int(i64::from(i32::MAX) + 1)] {
            let mut ds = ds.clone();
            ds.features.set_value(2, n, value);
            let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
            assert!(e.contains("can't hold") && e.contains("n (1)"), "{e}");
            assert_eq!(std::fs::read(&path).unwrap(), bytes);
        }
    }

    /// A bounding-box covering in single precision, as GDAL writes one, is written so again,
    /// rounded outward so each box holds its geometry.
    #[test]
    fn a_single_precision_covering_is_rounded_outward() {
        let dir = tempfile::tempdir().unwrap();
        let covering =
            r#","covering":{"bbox":{"xmin":["bbox","xmin"],"ymin":["bbox","ymin"],"xmax":["bbox","xmax"],"ymax":["bbox","ymax"]}}"#;
        let path = written_fixture(
            dir.path(),
            Some("optional group bbox { optional float xmin; optional float ymin; optional float xmax; optional float ymax; }"),
            false,
            covering,
        );
        let (mut ds, sync) = read(&path);
        ds.features.edit_rows(|rows| rows[1].geometry = Some(crate::Geometry::Point(crate::Coord::new(0.1, 0.3))));
        geoparquet(&ds, &path, &sync).unwrap();
        let md = metadata(&path);
        let leaves = md.file_metadata().schema_descr();
        assert_eq!(leaves.column(4).path().string(), "bbox.xmin");
        let reader = parquet::file::reader::SerializedFileReader::new(std::fs::File::open(&path).unwrap()).unwrap();
        let group = reader.get_row_group(0).unwrap();
        for (i, (value, low)) in [(0.1, true), (0.3, true), (0.1, false), (0.3, false)].into_iter().enumerate() {
            let parquet::column::reader::ColumnReader::FloatColumnReader(mut r) = group.get_column_reader(4 + i).unwrap() else {
                panic!("{i}")
            };
            let (mut values, mut defs) = (Vec::new(), Vec::new());
            r.read_records(3, Some(&mut defs), None, &mut values).unwrap();
            let corner = f64::from(values[1]);
            assert!(if low { corner <= value } else { corner >= value }, "corner {i}: {corner} for {value}");
            assert!((corner - value).abs() < 1e-6, "corner {i}: {corner}");
        }
    }

    /// Whether every ring of `path`'s polygons winds as GeoParquet's `"counterclockwise"` says:
    /// an exterior counterclockwise, a hole clockwise.
    fn wound_as_declared(path: &Path) -> bool {
        let (ds, _) = read(path);
        (0..ds.features.len()).filter_map(|r| ds.features.geometry(r)).all(|g| match &*g {
            crate::Geometry::Polygon(polygons) => polygons.iter().all(|rings| {
                rings.iter().enumerate().all(|(i, ring)| {
                    let area = crate::geometry::ring_area(ring);
                    if i == 0 { area > 0.0 } else { area < 0.0 }
                })
            }),
            _ => true,
        })
    }

    /// A polygon of `rings`, each given by its corners in order (closed here).
    fn rings(rings: &[&[(f64, f64)]]) -> crate::Geometry {
        let ring =
            |pts: &[(f64, f64)]| -> Vec<crate::Coord> { pts.iter().chain(pts.first()).map(|&(x, y)| crate::Coord::new(x, y)).collect() };
        crate::Geometry::Polygon(vec![rings.iter().map(|r| ring(r)).collect()])
    }

    /// A file that reads back as the layer is, to the bit, with no ring to turn, takes the layer's
    /// digests made before; one with a ring the file winds the other way is rewound, reads back
    /// otherwise, and is hashed as it reads. Either way the record is the file's as it reads.
    #[test]
    fn a_file_read_back_to_the_bit_takes_the_layers_digests() {
        let ccw = |x: f64| polygon(&[(x, 0.), (x + 1., 0.), (x + 1., 1.), (x, 1.), (x, 0.)]);
        let cw = |x: f64| polygon(&[(x, 0.), (x, 1.), (x + 1., 1.), (x + 1., 0.), (x, 0.)]);
        let declared = r#","orientation":"counterclockwise""#;
        for (first, same) in [(ccw(0.0), true), (cw(0.0), false)] {
            let dir = tempfile::tempdir().unwrap();
            let path = written_fixture_of(dir.path(), None, false, declared, [first, ccw(2.0), ccw(4.0)], "Polygon", |b| b);
            let (mut ds, sync) = read(&path);
            let n = ds.field_index("n").unwrap();
            ds.features.set_value(1, n, Value::Int(9));
            let known = crate::sync::Known::of(&ds, true).unwrap();
            let published = geoparquet_known(&known, &path, &sync).unwrap();
            let (again, _) = read(&path);
            assert_eq!((published.rows, published.native), crate::sync::digests(&again).unwrap());
            assert_eq!(Some(published.rows) == known.rows(), same);
        }
    }

    /// A file whose `geo` metadata says rings wind counterclockwise gets each ring written so:
    /// one the file already held the other way, and the layer's own (a ring moved to another row,
    /// a hole, a second polygon), counted in rings and rows, said in a plain notice (the shapes
    /// are the same). The layer then holds them as the file does.
    #[test]
    fn rings_are_rewound_to_the_files_orientation() {
        let ccw = |x: f64| polygon(&[(x, 0.), (x + 1., 0.), (x + 1., 1.), (x, 1.), (x, 0.)]);
        let cw = |x: f64| polygon(&[(x, 0.), (x, 1.), (x + 1., 1.), (x + 1., 0.), (x, 0.)]);
        let declared = r#","orientation":"counterclockwise""#;
        // The file's own ring, under an edit that doesn't touch it.
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture_of(dir.path(), None, false, declared, [cw(0.0), ccw(2.0), ccw(4.0)], "Polygon", |b| b);
        assert!(!wound_as_declared(&path));
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(9));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        let said: Vec<_> = published.notes.iter().map(|note| (note.loss, note.as_str().to_string())).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].0, None);
        assert!(said[0].1.ends_with("1 ring in 1 row rewound to match the file's declared orientation"), "{said:?}");
        assert!(wound_as_declared(&path));
        // A swap: the file's ring put right in row 0, a hole wound the wrong way in row 1, and
        // row 2 turned, with a second polygon also turned.
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture_of(dir.path(), None, false, declared, [cw(0.0), ccw(2.0), ccw(4.0)], "Polygon", |b| b);
        let (mut ds, sync) = read(&path);
        ds.features.edit_rows(|rows| {
            rows[0].geometry = Some(rings(&[&[(0., 0.), (1., 0.), (1., 1.), (0., 1.)]]));
            rows[1].geometry = Some(rings(&[&[(2., 0.), (5., 0.), (5., 3.), (2., 3.)], &[(3., 1.), (4., 1.), (4., 2.), (3., 2.)]]));
            let turned = |x: f64| {
                vec![[(x, 0.), (x, 1.), (x + 1., 1.), (x + 1., 0.), (x, 0.)].iter().map(|&(x, y)| crate::Coord::new(x, y)).collect()]
            };
            rows[2].geometry = Some(crate::Geometry::Polygon(vec![turned(6.0), turned(10.0)]));
        });
        let published = geoparquet(&ds, &path, &sync).unwrap();
        let said: Vec<String> = published.notes.iter().map(|note| note.as_str().to_string()).collect();
        assert!(said.len() == 1 && said[0].ends_with("3 rings in 2 rows rewound to match the file's declared orientation"), "{said:?}");
        assert!(wound_as_declared(&path));
        assert_eq!(published.features, 3);
    }

    /// The vertical system the file gives its heights, in a compound one, is as it was.
    #[test]
    fn a_compound_system_is_kept_with_its_heights() {
        use crate::{Shape, Zm, ZmDrops};
        let site = |x: f64, z: f64| {
            let zm = Zm::new(Some(vec![z]), None).unwrap();
            Shape::with_zm(crate::Geometry::Point(crate::Coord::new(155_000.0 + x, 463_000.0)), zm).unwrap()
        };
        let compound = terrio_crs::SpatialRef::from_epsg(7415).and_then(|s| s.to_projjson()).unwrap();
        let shapes = [0.0, 1.0, 2.0].map(|x| crate::wkb::encode_single_with(site(x, x).geometry(), site(x, x).zm()).unwrap());
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture_of(dir.path(), None, false, &format!(r#","crs":{compound}"#), shapes, "Point Z", |b| b);
        let nap = crate::crs_block::CrsBlock::of_epsg(5709);
        let (mut ds, sync) = read(&path);
        assert!(nap.is_some() && ds.crs_block == nap);
        ds.features.set_shape(1, Some(site(1.0, 40.5)), &mut ZmDrops::default());
        let published = geoparquet(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        let (back, _) = read(&path);
        assert_eq!(back.crs_block, nap);
        assert_eq!(back.features.zm(1).as_deref().and_then(Zm::z), Some([40.5].as_slice()));
        let md = metadata(&path);
        let geo = md.file_metadata().key_value_metadata().unwrap().iter().find(|e| e.key == "geo").unwrap().value.clone().unwrap();
        let geo: serde_json::Value = serde_json::from_str(&geo).unwrap();
        assert_eq!(geo["columns"]["geometry"]["crs"], serde_json::from_str::<serde_json::Value>(&compound).unwrap());
    }

    /// A ring turned to the file's orientation takes its heights with it, each still its vertex's,
    /// in the type the file has shapes in, and the metadata says what heights there are; a layer
    /// with measures, which GeoParquet 1 has no place for, is refused.
    #[test]
    fn heights_are_written_back_with_their_vertices() {
        use crate::{Shape, Zm, ZmDrops};
        let height = |c: &crate::Coord| c.x * 10.0 - c.y;
        let square = |x: f64, corners: [(f64, f64); 4]| {
            let ring: Vec<_> = corners.iter().chain(&corners[..1]).map(|&(dx, dy)| crate::Coord::new(x + dx, dy)).collect();
            let z = Zm::new(Some(ring.iter().map(height).collect()), None).unwrap();
            Shape::with_zm(crate::Geometry::Polygon(vec![vec![ring]]), z).unwrap()
        };
        let cw = |x: f64| square(x, [(0., 0.), (0., 1.), (1., 1.), (1., 0.)]);
        let ccw = |x: f64| square(x, [(0., 0.), (1., 0.), (1., 1.), (0., 1.)]);
        let bytes = |s: Shape| crate::wkb::encode_single_with(s.geometry(), s.zm()).unwrap();
        let declared = r#","orientation":"counterclockwise""#;
        let dir = tempfile::tempdir().unwrap();
        let shapes = [bytes(cw(0.0)), bytes(ccw(2.0)), bytes(ccw(4.0))];
        let path = written_fixture_of(dir.path(), None, false, declared, shapes, "Polygon Z", |b| b);
        let (mut ds, sync) = read(&path);
        let clean = ds.clone();
        ds.features.set_shape(1, Some(cw(6.0)), &mut ZmDrops::default());
        let published = geoparquet(&ds, &path, &sync).unwrap();
        let said: Vec<_> = published.notes.iter().map(|n| n.as_str().to_string()).collect();
        assert!(said.len() == 1 && said[0].ends_with("2 rings in 2 rows rewound to match the file's declared orientation"), "{said:?}");
        assert!(wound_as_declared(&path));
        let (back, sync) = read(&path);
        for row in back.features.rows() {
            let mut expected = Vec::new();
            row.geometry().unwrap().for_each_coord(|c| expected.push(height(&c)));
            assert_eq!(row.zm().as_deref().and_then(Zm::z), Some(expected.as_slice()));
        }
        assert_eq!(back.features.geometry(1).unwrap().extent(), cw(6.0).geometry().extent());
        let md = metadata(&path);
        let geo = md.file_metadata().key_value_metadata().unwrap().iter().find(|e| e.key == "geo").unwrap().value.clone().unwrap();
        let geo: serde_json::Value = serde_json::from_str(&geo).unwrap();
        assert_eq!(geo["columns"]["geometry"]["geometry_types"], serde_json::json!(["Polygon Z"]));
        assert_eq!(geo["columns"]["geometry"]["bbox"], serde_json::json!([0.0, 0.0, -1.0, 7.0, 1.0, 70.0]));

        let mut ds = clean;
        let (g, _) = ccw(2.0).into_parts();
        let m = Zm::new(None, Some(vec![1.0; g.coord_count()])).unwrap();
        ds.features.set_shape(1, Some(Shape::with_zm(g, m).unwrap()), &mut ZmDrops::default());
        let before = std::fs::read(&path).unwrap();
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("1 feature(s) of the layer have measures (M), which GeoParquet 1 has no place for"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    /// A file whose rings all wind as its metadata says is published with nothing said of them.
    #[test]
    fn rings_already_wound_as_declared_say_nothing() {
        let ccw = |x: f64| polygon(&[(x, 0.), (x + 1., 0.), (x + 1., 1.), (x, 1.), (x, 0.)]);
        let dir = tempfile::tempdir().unwrap();
        let declared = r#","orientation":"counterclockwise""#;
        let path = written_fixture_of(dir.path(), None, false, declared, [ccw(0.0), ccw(2.0), ccw(4.0)], "Polygon", |b| b);
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(9));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        assert!(wound_as_declared(&path));
    }

    /// A ring with no way round (its points in a line) is written as it is and counted in the
    /// same notice as the rings turned; a figure-eight turns as its outline does, here
    /// counterclockwise, so it is kept with nothing said of it.
    #[test]
    fn rings_with_no_way_round_are_left_and_counted() {
        let cw = |x: f64| polygon(&[(x, 0.), (x, 1.), (x + 1., 1.), (x + 1., 0.), (x, 0.)]);
        let line = polygon(&[(0., 0.), (1., 1.), (2., 2.), (0., 0.)]);
        let dir = tempfile::tempdir().unwrap();
        let declared = r#","orientation":"counterclockwise""#;
        let path = written_fixture_of(dir.path(), None, false, declared, [line, cw(2.0), cw(4.0)], "Polygon", |b| b);
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(9));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        let said: Vec<String> = published.notes.iter().map(|note| note.as_str().to_string()).collect();
        let meant = "2 rings in 2 rows rewound to match the file's declared orientation; 1 ring with no way round left as it was";
        assert!(said.len() == 1 && said[0].ends_with(meant), "{said:?}");
        assert_eq!(read(&path).0.features.geometry(0).as_deref(), Some(&rings(&[&[(0., 0.), (1., 1.), (2., 2.)]])));

        let eight = [(0., 0.), (1., 1.), (1., 0.), (0., 1.), (0., 0.)];
        let dir = tempfile::tempdir().unwrap();
        let ccw = |x: f64| polygon(&[(x, 0.), (x + 1., 0.), (x + 1., 1.), (x, 1.), (x, 0.)]);
        let path = written_fixture_of(dir.path(), None, false, declared, [polygon(&eight), ccw(2.0), ccw(4.0)], "Polygon", |b| b);
        let (mut ds, sync) = read(&path);
        ds.features.set_value(1, n, Value::Int(9));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        assert_eq!(read(&path).0.features.geometry(0).as_deref(), Some(&rings(&[&[(0., 0.), (1., 1.), (1., 0.), (0., 1.)]])));
    }

    /// A ring that touches itself at its lowest, then leftmost, vertex has two corners there, and
    /// which one is read depends on where it starts: it has no way round, so it is left and
    /// counted, and publishing again leaves the file as it was, not turned back.
    #[test]
    fn a_ring_touching_itself_at_its_lowest_corner_is_left() {
        let touching = [(-1., 2.), (0., 0.), (-2., 1.), (1., 2.), (0., 0.), (2., 1.), (-1., 2.)];
        let ccw = |x: f64| polygon(&[(x, 0.), (x + 1., 0.), (x + 1., 1.), (x, 1.), (x, 0.)]);
        let dir = tempfile::tempdir().unwrap();
        let declared = r#","orientation":"counterclockwise""#;
        let path = written_fixture_of(dir.path(), None, false, declared, [polygon(&touching), ccw(3.0), ccw(5.0)], "Polygon", |b| b);
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(9));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        let said: Vec<String> = published.notes.iter().map(|note| note.as_str().to_string()).collect();
        assert!(said.len() == 1 && said[0].ends_with(": 1 ring with no way round left as it was"), "{said:?}");
        let once = std::fs::read(&path).unwrap();
        let (ds, sync) = read(&path);
        geoparquet(&ds, &path, &sync).unwrap();
        assert!(std::fs::read(&path).unwrap() == once);
        let open: Vec<(f64, f64)> = touching[..6].to_vec();
        assert_eq!(read(&path).0.features.geometry(0).as_deref(), Some(&rings(&[&open])));
    }

    /// A clockwise ring whose lowest corner is written twice in a row, as a doubled corner or a
    /// doubled closing point, has one corner there and is turned like any other.
    #[test]
    fn a_ring_with_a_doubled_lowest_corner_is_turned() {
        let doubled_corner = [(0., 0.), (0., 0.), (0., 1.), (1., 1.), (1., 0.), (0., 0.)];
        let doubled_close = [(0., 0.), (0., 1.), (1., 1.), (1., 0.), (0., 0.), (0., 0.)];
        let dir = tempfile::tempdir().unwrap();
        let declared = r#","orientation":"counterclockwise""#;
        let rows = [polygon(&doubled_corner), polygon(&doubled_close), polygon(&doubled_corner)];
        let path = written_fixture_of(dir.path(), None, false, declared, rows, "Polygon", |b| b);
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(9));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        let said: Vec<String> = published.notes.iter().map(|note| note.as_str().to_string()).collect();
        assert!(said.len() == 1 && said[0].ends_with(": 3 rings in 3 rows rewound to match the file's declared orientation"), "{said:?}");
        assert!(wound_as_declared(&path));
    }

    /// A geographic system in grads (EPSG:4807) has its rings read in degrees for a loop around a
    /// pole: one at 95 to 96 grads (85.5° to 86.4°) is kept as it is, with nothing said.
    #[test]
    fn a_pole_loop_in_grads_is_kept() {
        let ring = [(0., 95.), (-400. / 3., 95.), (400. / 3., 96.), (0., 95.)];
        let dir = tempfile::tempdir().unwrap();
        let declared = r#","orientation":"counterclockwise","crs":{"type":"GeographicCRS","name":"NTF (Paris)","id":{"authority":"EPSG","code":4807}}"#;
        let path =
            written_fixture_of(dir.path(), None, false, declared, [polygon(&ring), polygon(&ring), polygon(&ring)], "Polygon", |b| b);
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(9));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        let open: Vec<(f64, f64)> = ring[..3].to_vec();
        assert_eq!(read(&path).0.features.geometry(0).as_deref(), Some(&rings(&[&open])));
    }

    /// Where a ring's winding says which side is inside, the ring is kept as the layer holds it,
    /// with nothing said of its winding: a ring of longitudes and latitudes that loops around a
    /// pole in a file whose edges are planar is published unturned. The same coordinates in Web
    /// Mercator are metres, loop around nothing, and are turned as any ring. A file whose edges
    /// are spherical isn't read losslessly (its edges are read as straight lines), so it is
    /// refused with nothing written, its clockwise ring untouched.
    #[test]
    fn rings_whose_winding_says_their_inside_are_kept() {
        let cw: &[(f64, f64)] = &[(0., 0.), (0., 1.), (1., 1.), (1., 0.)];
        let around: &[(f64, f64)] = &[(0., 80.), (-120., 80.), (120., 81.)];
        let mercator = r#","orientation":"counterclockwise","crs":{"type":"ProjectedCRS","name":"WGS 84 / Pseudo-Mercator","id":{"authority":"EPSG","code":3857}}"#;
        let metres: &[(f64, f64)] = &[(0., 0.), (150., 80.), (300., 0.)];
        for (declared, ring, spherical) in [
            (r#","orientation":"counterclockwise","edges":"spherical""#, cw, true),
            (r#","orientation":"counterclockwise""#, around, false),
            (mercator, metres, false),
        ] {
            let closed: Vec<(f64, f64)> = ring.iter().chain(ring.first()).copied().collect();
            let dir = tempfile::tempdir().unwrap();
            let rows = [polygon(&closed), polygon(&closed), polygon(&closed)];
            let path = written_fixture_of(dir.path(), None, false, declared, rows, "Polygon", |b| b);
            let before = std::fs::read(&path).unwrap();
            let (mut ds, sync) = read(&path);
            let n = ds.field_index("n").unwrap();
            ds.features.set_value(1, n, Value::Int(9));
            match geoparquet(&ds, &path, &sync) {
                Err(e) if spherical => {
                    assert!(e.to_string().contains("spherical"), "{e}");
                    assert!(std::fs::read(&path).unwrap() == before);
                }
                Ok(published) if ring == around => {
                    assert!(published.notes.is_empty(), "{:?}", published.notes);
                    let back = read(&path).0;
                    assert!((0..3).all(|r| back.features.geometry(r).as_deref() == Some(&rings(&[ring]))));
                }
                Ok(published) if !spherical => {
                    let said: Vec<String> = published.notes.iter().map(|note| note.as_str().to_string()).collect();
                    assert!(
                        said.len() == 1 && said[0].ends_with("3 rings in 3 rows rewound to match the file's declared orientation"),
                        "{said:?}"
                    );
                    let back = read(&path).0;
                    let turned = rings(&[&[(0., 0.), (300., 0.), (150., 80.)]]);
                    assert!((0..3).all(|r| back.features.geometry(r).as_deref() == Some(&turned)));
                }
                other => panic!("{declared}: {:?}", other.map(|p| p.notes)),
            }
        }
    }

    /// A layer whose rows were all deleted is published as a file of no rows, which reads back as
    /// the layer did: its fields, and the geometry type its `geo` metadata declares.
    #[test]
    fn a_layer_with_no_rows_left_is_published() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        let (mut ds, sync) = read(&path);
        let original = ds.clone();
        ds.features.truncate_rows(0);
        let published = geoparquet(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        assert_eq!(metadata(&path).num_row_groups(), 0);
        let (back, _) = read(&path);
        assert_eq!(back.features.len(), 0);
        assert_eq!(back.fields, original.fields);
        assert_eq!(back.geometry_type, original.geometry_type);
        let md = metadata(&path);
        let kv = md.file_metadata().key_value_metadata().unwrap();
        let geo: serde_json::Value = serde_json::from_str(kv.iter().find(|e| e.key == "geo").unwrap().value.as_deref().unwrap()).unwrap();
        assert_eq!(geo["columns"]["geometry"]["geometry_types"], serde_json::json!(["Point"]));
        assert!(geo["columns"]["geometry"].get("bbox").is_none(), "{geo}");
    }

    /// A file whose row groups say they are sorted loses that claim when it is written again, which
    /// is said with its code and how many columns; a bloom filter is built again, nothing said of
    /// it. A file with neither is published with nothing said (`an_edit_is_written_back_in_the_files_form`).
    #[test]
    fn a_files_sort_order_is_said_dropped_and_its_bloom_filters_kept() {
        use parquet::file::metadata::SortingColumn;
        let dir = tempfile::tempdir().unwrap();
        let points = [(0., 0.), (1., 1.), (2., 2.)].map(|(x, y)| point(x, y));
        let path = written_fixture_of(dir.path(), None, false, "", points, "Point", |b| {
            b.set_sorting_columns(Some(vec![SortingColumn { column_idx: 2, descending: false, nulls_first: true }]))
                .set_column_bloom_filter_enabled(parquet::schema::types::ColumnPath::from("name"), true)
        });
        let was = metadata(&path);
        assert_eq!(was.row_group(0).sorting_columns().map(Vec::len), Some(1));
        let name = (0..was.file_metadata().schema_descr().num_columns())
            .find(|&i| was.file_metadata().schema_descr().column(i).name() == "name")
            .unwrap();
        // The name column's filter, read back: the reader skips filters unless asked.
        let filter = |path: &Path| {
            use parquet::file::serialized_reader::{ReadOptionsBuilder, SerializedFileReader};
            let props = parquet::file::properties::ReaderProperties::builder().set_read_bloom_filter(true).build();
            let options = ReadOptionsBuilder::new().with_reader_properties(props).build();
            let reader = SerializedFileReader::new_with_options(std::fs::File::open(path).unwrap(), options).unwrap();
            reader.get_row_group(0).unwrap().get_column_bloom_filter(name).unwrap().clone()
        };
        // A name the file's own filter says it hasn't (its hash is fixed, so this doesn't flake).
        assert!(!filter(&path).check("renamed"));
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(0, n, Value::Int(9));
        let name_field = ds.field_index("name").unwrap();
        ds.features.set_value(1, name_field, Value::Text("renamed".into()));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        let said: Vec<_> = published.notes.iter().map(|note| (note.loss, note.as_str().to_string())).collect();
        assert_eq!(said.len(), 1, "{said:?}");
        assert_eq!(said[0].0, Some(crate::loss::LossCode::DroppedSortOrder));
        assert!(said[0].1.contains("no longer says its rows are sorted by 1 column,"), "{said:?}");
        let md = metadata(&path);
        assert!(md.row_group(0).sorting_columns().is_none());
        assert!(md.row_group(0).column(name).bloom_filter_offset().is_some());
        // The filter is built from the rows written: the new name and the names kept hit it, and
        // one not in the file misses it.
        let built = filter(&path);
        for written in ["a", "renamed", "c"] {
            assert!(built.check(written), "{written}");
        }
        assert!(!built.check("not in the file"));
    }

    /// A file whose largest row group, decoded by both reads a publish holds, is more than the
    /// memory planned for it is refused before anything is read, pointing to Export Features and
    /// smaller row groups; within it, the publish goes on.
    #[test]
    fn a_publish_past_its_memory_plan_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        let src = ParquetSource::open_path(&path, "f.parquet").unwrap();
        let group = src.form().unwrap().group_bytes;
        assert!(group > 0);
        assert!(fits_in_memory(&path, group, group * READS).is_ok());
        let e = fits_in_memory(&path, group, group * READS - 1).unwrap_err().to_string();
        assert!(e.contains("would decode its largest row group"), "{e}");
        assert!(e.contains("Export Features") && e.contains("smaller row groups"), "{e}");
        assert!(fits_in_memory(&path, u64::MAX, u64::MAX - 1).is_err());
    }

    /// An orientation spelled in another case, which the reader takes, still has a ring wound
    /// against it turned.
    #[test]
    fn an_orientation_spelled_otherwise_is_kept_to() {
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture(dir.path(), None, false, r#","orientation":"Counterclockwise""#);
        let (mut ds, sync) = read(&path);
        let ring: Vec<crate::Coord> =
            [(0., 0.), (0., 1.), (1., 1.), (1., 0.), (0., 0.)].iter().map(|&(x, y)| crate::Coord::new(x, y)).collect();
        ds.features.edit_rows(|rows| rows[1].geometry = Some(crate::Geometry::Polygon(vec![vec![ring]])));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        let said: Vec<String> = published.notes.iter().map(|note| note.as_str().to_string()).collect();
        assert!(said.len() == 1 && said[0].ends_with("1 ring in 1 row rewound to match the file's declared orientation"), "{said:?}");
        assert!(wound_as_declared(&path));
    }

    /// A `geo` value that isn't JSON is refused, not written again without it.
    #[test]
    fn geo_metadata_that_isnt_json_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture(dir.path(), None, false, ",not json");
        let e = ParquetSource::open_path(&path, "sites.parquet").unwrap().form().err().unwrap();
        assert!(e.contains("`geo` metadata isn't JSON"), "{e}");
    }

    /// A column annotated JSON takes only JSON: other text is counted and refused, nothing
    /// written; JSON is published.
    #[test]
    fn a_json_column_takes_only_json() {
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture(dir.path(), Some("optional binary doc (JSON);"), false, "");
        let before = std::fs::read(&path).unwrap();
        let (mut ds, sync) = read(&path);
        let doc = ds.field_index("doc").unwrap();
        ds.features.set_value(1, doc, Value::Text("not-json".into()));
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("doc (1)"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        ds.features.set_value(1, doc, Value::Text("[1, 2]".into()));
        geoparquet(&ds, &path, &sync).unwrap();
        let (back, _) = read(&path);
        assert_eq!(back.features.value(1, doc), crate::ValueRef::Text("[1, 2]"));
    }

    /// The file written is refused once it holds more than the bytes it is given.
    #[test]
    fn a_write_past_its_bytes_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        let (ds, _) = read(&path);
        let form = ParquetSource::open_path(&path, "sites.parquet").unwrap().form().unwrap();
        let Err(e) = form.write(&ds, 16) else { panic!("written") };
        assert!(e.to_string().contains("grow past"), "{e}");
        assert!(form.write(&ds, u64::MAX).is_ok());
    }

    /// A column whose chunk would take the file written past its bytes is refused before it is
    /// encoded: here a GEOMETRY column after a text one, planned from the file's own chunk.
    #[test]
    fn a_column_that_would_go_past_the_bytes_is_refused_before_it_is_encoded() {
        use parquet::basic::{LogicalType, Repetition, Type as Physical};
        use parquet::data_type::{ByteArray, ByteArrayType};
        use parquet::schema::types::Type;
        let dir = tempfile::tempdir().unwrap();
        let column = |name: &str, logical: LogicalType| {
            Arc::new(
                Type::primitive_type_builder(name, Physical::BYTE_ARRAY)
                    .with_repetition(Repetition::OPTIONAL)
                    .with_logical_type(Some(logical))
                    .build()
                    .unwrap(),
            )
        };
        let fields = vec![column("name", LogicalType::String), column("geometry", LogicalType::geometry(None))];
        let schema = Arc::new(Type::group_type_builder("schema").with_fields(fields).build().unwrap());
        let geo =
            r#"{"version":"2.0.0","primary_column":"geometry","columns":{"geometry":{"encoding":"WKB","geometry_types":["Polygon"]}}}"#;
        let props = parquet::file::properties::WriterProperties::builder()
            .set_key_value_metadata(Some(vec![parquet::file::metadata::KeyValue::new("geo".into(), geo.to_string())]))
            .build();
        let path = dir.path().join("large.parquet");
        let mut w =
            parquet::file::writer::SerializedFileWriter::new(std::fs::File::create(&path).unwrap(), schema, Arc::new(props)).unwrap();
        let mut g = w.next_row_group().unwrap();
        let mut c = g.next_column().unwrap().unwrap();
        let names: Vec<ByteArray> = ["a", "b", "c"].iter().map(|s| (*s).into()).collect();
        c.typed::<ByteArrayType>().write_batch(&names, Some(&[1, 1, 1]), None).unwrap();
        c.close().unwrap();
        // Rings of 2,000 points: a geometry chunk of about 100 KB.
        let ring = |at: f64| -> Vec<(f64, f64)> {
            let mut ring: Vec<(f64, f64)> =
                (0..2000).map(|i| f64::from(i) * std::f64::consts::TAU / 2000.0).map(|a| (at + a.cos(), a.sin())).collect();
            ring.push(ring[0]);
            ring
        };
        let shapes: Vec<ByteArray> = [0.0, 3.0, 6.0].iter().map(|&at| ByteArray::from(polygon(&ring(at)))).collect();
        let mut c = g.next_column().unwrap().unwrap();
        c.typed::<ByteArrayType>().write_batch(&shapes, Some(&[1, 1, 1]), None).unwrap();
        c.close().unwrap();
        g.close().unwrap();
        w.close().unwrap();
        let (ds, _) = read(&path);
        let form = ParquetSource::open_path(&path, "large.parquet").unwrap().form().unwrap();
        let Err(e) = form.write(&ds, 8 << 10) else { panic!("written") };
        assert!(e.to_string().contains("would grow past") && e.to_string().contains("column geometry"), "{e}");
        assert!(form.write(&ds, u64::MAX).is_ok());
    }

    /// A column annotated UNKNOWN (nulls only) isn't written back: a value in it would contradict
    /// its type.
    #[test]
    fn a_column_annotated_unknown_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture(dir.path(), Some("optional int32 u (UNKNOWN);"), false, "");
        let e = ParquetSource::open_path(&path, "sites.parquet").unwrap().form().err().unwrap();
        assert!(e.contains("its column u has a type RustGIS doesn't write as it was"), "{e}");
    }

    /// A layer whose fields aren't the file's columns is refused.
    #[test]
    fn a_layer_with_other_fields_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = fixture(dir.path(), None);
        let (mut ds, sync) = read(&path);
        ds.fields[0].name = "renamed".into();
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("the layer's fields aren't the file's"), "{e}");
    }

    /// A GeoParquet 2.0 file of six points in UTM zone 15N, in two row groups of three, as RustGIS
    /// writes it: the GEOMETRY type with its coordinate system inline and no covering.
    fn v2_fixture(dir: &Path) -> PathBuf {
        use crate::source::parquet::{GeoParquetVersion, ParquetLayout, write_features_laid};
        use crate::{Coord, Feature, Field, FieldType, Geometry, GeometryType};
        let rows: Vec<Feature> = (0..6)
            .map(|i| {
                let at = Geometry::Point(Coord::new(500_000.0 + 10.0 * i as f64, 4_000_000.0 + 10.0 * i as f64));
                Feature::new(i + 1, Some(at), vec![Value::Text(format!("site {i}")), Value::Int(i as i64)])
            })
            .collect();
        let fields = [Field::new("name", FieldType::Text), Field::new("n", FieldType::Integer)];
        let layout = ParquetLayout { version: GeoParquetVersion::V2_0, covering: None, spatial_order: Some(false) };
        let utm = crate::raster::Crs::from_epsg(26915).unwrap();
        let (bytes, _, _) = write_features_laid(layout, GeometryType::Point, &fields, utm.into(), Vec::new(), &mut |add| {
            add(&rows[..3])?;
            add(&rows[3..])
        })
        .unwrap();
        let path = dir.join("sites.parquet");
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// Each row's geometry as the file holds it, in file order.
    fn wkb(path: &Path) -> Vec<Vec<u8>> {
        use parquet::column::reader::get_typed_column_reader;
        use parquet::data_type::ByteArrayType;
        let reader = parquet::file::reader::SerializedFileReader::new(std::fs::File::open(path).unwrap()).unwrap();
        let schema = reader.metadata().file_metadata().schema_descr_ptr();
        let column = (0..schema.num_columns()).find(|&i| schema.column(i).name() == "geometry").unwrap();
        let mut all = Vec::new();
        for g in 0..reader.num_row_groups() {
            let group = reader.get_row_group(g).unwrap();
            let mut c = get_typed_column_reader::<ByteArrayType>(group.get_column_reader(column).unwrap());
            let (mut values, mut defs) = (Vec::new(), Vec::new());
            c.read_records(usize::MAX, Some(&mut defs), None, &mut values).unwrap();
            all.extend(values.iter().map(|v| v.data().to_vec()));
        }
        all
    }

    /// A 2.0 file is published as 2.0: the GEOMETRY type with the same coordinate system, each row
    /// group's statistics, no covering added and the rows in their order, unchanged rows byte for
    /// byte; and RustGIS reads it back by area, taking only what lies in the box.
    #[test]
    fn a_geoparquet_2_file_stays_2_0() {
        use crate::source::Request;
        let dir = tempfile::tempdir().unwrap();
        let path = v2_fixture(dir.path());
        let was = metadata(&path);
        let wkb_was = wkb(&path);
        let (mut ds, sync) = read(&path);
        let original = ds.clone();
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(70));
        let moved = crate::Geometry::Point(crate::Coord::new(600_000.0, 4_100_000.0));
        ds.features.edit_rows(|rows| rows[4].geometry = Some(moved.clone()));
        let published = geoparquet(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);

        let md = metadata(&path);
        let schema = md.file_metadata().schema_descr();
        let column = |md: &parquet::file::metadata::ParquetMetaData| {
            let s = md.file_metadata().schema_descr();
            (0..s.num_columns()).find(|&i| s.column(i).name() == "geometry").unwrap()
        };
        let geometry = column(&md);
        let logical = schema.column(geometry).logical_type_ref().cloned();
        assert!(matches!(&logical, Some(parquet::basic::LogicalType::Geometry(t)) if t.crs.is_some()), "{logical:?}");
        assert_eq!(logical.as_ref(), was.file_metadata().schema_descr().column(column(&was)).logical_type_ref());
        assert!(!(0..schema.num_columns()).any(|i| schema.column(i).path().string().starts_with("bbox")));
        let kv = md.file_metadata().key_value_metadata().unwrap();
        let geo: serde_json::Value = serde_json::from_str(kv.iter().find(|e| e.key == "geo").unwrap().value.as_deref().unwrap()).unwrap();
        assert_eq!(geo["version"], "2.0.0");
        assert!(geo["columns"]["geometry"].get("covering").is_none(), "{geo}");
        assert_eq!(md.num_row_groups(), 2);
        let boxes: Vec<_> = (0..2)
            .map(|g| {
                let stats = md.row_group(g).column(geometry).geo_statistics().unwrap();
                let b = stats.bounding_box().unwrap();
                ([b.get_xmin(), b.get_ymin(), b.get_xmax(), b.get_ymax()], stats.geospatial_types().cloned())
            })
            .collect();
        assert_eq!(boxes[0], ([500_000.0, 4_000_000.0, 500_020.0, 4_000_020.0], Some(vec![1])));
        assert_eq!(boxes[1], ([500_030.0, 4_000_030.0, 600_000.0, 4_100_000.0], Some(vec![1])));

        // The rows in their order, those not edited as they were, to the byte.
        let wkb_now = wkb(&path);
        assert_eq!(wkb_now.len(), wkb_was.len());
        for (row, (now, was)) in wkb_now.iter().zip(&wkb_was).enumerate() {
            assert_eq!(now == was, row != 4, "row {row}");
        }
        let (back, _) = read(&path);
        assert_eq!(back.fields, original.fields);
        for row in 0..6 {
            let (a, b) = (back.features.row(row).unwrap(), ds.features.row(row).unwrap());
            assert_eq!(a.geometry(), b.geometry(), "row {row}");
            for f in 0..ds.fields.len() {
                assert_eq!(a.value(f), b.value(f), "row {row}, field {f}");
            }
        }

        // Read by area in the file's own system: only the moved point.
        let src = ParquetSource::open_path(&path, "sites").unwrap();
        let utm = crate::raster::Crs::from_epsg(26915).unwrap();
        let near = crate::Extent::new(599_990.0, 4_099_990.0, 600_010.0, 4_100_010.0);
        let world = crate::Extent::new(-180.0, -90.0, 180.0, 90.0);
        let batch = src.read(&Request { extent: Some(world), limit: 100, own: Some((utm, near)) }).unwrap();
        let found: Vec<_> = batch.features.iter().map(|f| f.geometry.clone()).collect();
        assert_eq!(found, [Some(moved)]);
    }
}
