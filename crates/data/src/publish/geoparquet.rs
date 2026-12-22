//! GeoParquet publishing: the file written again in the form it was read from, the layer's rows in
//! place of its own.

use super::{Published, refuse_link, refused, source_lock};
use crate::source::FeatureSource;
use crate::source::parquet::ParquetSource;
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
///    file is refused, naming them. Carrying such columns through needs Arrow, which RustGIS
///    doesn't build in. A GeoParquet 2.0 file (Parquet's own `GEOMETRY` type) is refused too, as
///    RustGIS writes 1.x only.
/// 3. The layer has the file's fields, with their types, in the file's coordinate system.
/// 4. The layer, written, reads back as the layer: every value its column couldn't hold (a whole
///    number past an INT32, a decimal single precision rounds, a time between a column's
///    milliseconds) is named, and anything else that reads back otherwise refuses the write.
/// 5. When the `geo` metadata says rings wind counterclockwise, no ring written winds against it:
///    a file whose own rings already do contradicts its metadata, and is refused too.
///
/// The file keeps its columns, their order and types, each column's codec (at that codec's
/// default level: a file doesn't record the level it was written at), its largest row group's
/// size, its writer version and its key-value metadata, the `geo` metadata's `bbox` and
/// `geometry_types` and a pandas range index's length set for the rows written. Its rows are the
/// layer's, in the layer's order. A bloom filter is built again for each column that had one, and
/// page indexes for every column. The row groups' sort order isn't written again, as edits may
/// have changed it, and is said (`dropped.sort-order`). Key-value metadata a column chunk keeps
/// of its own is skipped by the `parquet` crate as it reads a file, so RustGIS neither sees nor
/// writes it.
///
/// It holds the file's read (as large as the layer) until it is compared, then the file written
/// (its size) and that file read back (as large as the layer), which becomes the layer's rows: at
/// most two of the layer's size beside the layer, for a file of several row groups. Each read
/// decodes a whole row group at once, so a file written as one large group peaks at about four
/// times the layer: before reading, the largest group's size, twice, is planned against what
/// [`crate::memory::planned`] leaves, and past it the publish is refused, pointing to Export
/// Features or a file of smaller row groups ([`fits_in_memory`]). The new file is placed beside the old one,
/// checked against the bytes meant, and renamed over it while the source lock is held. Looks at
/// Cancel throughout.
pub fn geoparquet(ds: &Dataset, path: &Path, synced: &Synced) -> Result<Published> {
    let _lock = source_lock(path)?;
    let unchanged = || -> Result<()> {
        refuse_link(path, path)?;
        let changed = synced.files.changed(path)?;
        if changed.is_empty() { Ok(()) } else { Err(refused(path, format!("{} changed since the layer was read", changed.join(", ")))) }
    };
    unchanged()?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let src = ParquetSource::open_path(path, &name)?;
    let form = src.form().map_err(|why| refused(path, why))?;
    fits_in_memory(path, form.group_bytes, memory_budget())?;
    let (mut as_read, report) = crate::source::split::materialize(&src)?;
    // What the read said (Z values dropped, dates rounded, a coordinate system assumed) can't be
    // written back as the file had it.
    let said: Vec<&str> = src.info().notes.texts().chain(report.messages.texts()).collect();
    if !said.is_empty() || !report.split.is_empty() || report.skipped > 0 {
        let why = if said.is_empty() { "it reads as layers of several geometry types".to_string() } else { said.join("; ") };
        return Err(refused(path, format!("reading it isn't lossless ({why}), so a rewrite wouldn't keep the file")));
    }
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
    let written = form.write(ds).map_err(|e| map_publish_err(path, e))?;
    if !written.unfit.is_empty() {
        let named: Vec<String> = written.unfit.iter().map(|(column, n)| format!("{column} ({n})")).collect();
        return Err(refused(path, format!("its columns' types can't hold some of the layer's values: {}", named.join(", "))));
    }
    if written.wound > 0 {
        return Err(refused(
            path,
            format!(
                "its `geo` metadata says polygon rings wind counterclockwise, and {} of the layer's rings wind the other way, which the file would contradict (as it already does, if they were in the file); write the layer to a new file with Export Features",
                written.wound
            ),
        ));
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
    if synced.digest_of(&read)? != synced.digest_of(ds)? {
        return Err(refused(path, "the file couldn't hold the edited layer's geometry and values"));
    }
    let bytes = std::sync::Arc::unwrap_or_clone(shared);
    let (rows, native) = crate::sync::digests(&read)?;
    let targets = vec![(path.to_path_buf(), bytes)];
    let files = FileSync::of_written(path, &targets)?;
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
            // A bounding-box corner: each point's own coordinate.
            if let parquet::column::writer::ColumnWriter::FloatColumnWriter(w) = c.untyped() {
                w.write_batch(&[0.0, 1.0, 2.0], Some(&all), None).unwrap();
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

    /// A file whose `geo` metadata says rings wind counterclockwise refuses a layer with a ring
    /// that winds the other way, and takes one that winds as it says.
    #[test]
    fn rings_against_the_files_orientation_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = written_fixture(dir.path(), None, false, r#","orientation":"counterclockwise""#);
        let (mut ds, sync) = read(&path);
        let square =
            |ring: [(f64, f64); 5]| crate::Geometry::Polygon(vec![vec![ring.iter().map(|&(x, y)| crate::Coord::new(x, y)).collect()]]);
        ds.features.edit_rows(|rows| rows[1].geometry = Some(square([(0., 0.), (0., 1.), (1., 1.), (1., 0.), (0., 0.)])));
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("wind counterclockwise") && e.contains("1 of the layer's rings"), "{e}");
        // A layer of one geometry type, as one of points and polygons reads back as two layers.
        ds.features.edit_rows(|rows| {
            for (k, row) in rows.iter_mut().enumerate() {
                let x = k as f64 * 2.0;
                row.geometry = Some(square([(x, 0.), (x + 1., 0.), (x + 1., 1.), (x, 1.), (x, 0.)]));
            }
        });
        geoparquet(&ds, &path, &sync).unwrap();
        // Rings are counted, not features: a second clockwise polygon in a feature that has one
        // is one more against the file.
        let (mut ds, sync) = read(&path);
        let clockwise =
            |x: f64| vec![[(x, 0.), (x, 1.), (x + 1., 1.), (x + 1., 0.), (x, 0.)].iter().map(|&(x, y)| crate::Coord::new(x, y)).collect()];
        ds.features.edit_rows(|rows| rows[0].geometry = Some(crate::Geometry::Polygon(vec![clockwise(0.0), clockwise(10.0)])));
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("2 of the layer's rings"), "{e}");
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

    /// A file that already holds a ring against its orientation contradicts its own metadata: a
    /// publish is refused, even of an edit that doesn't touch it, and so is one that moves the
    /// ring to another row (a swap keeps the count, not the rule).
    #[test]
    fn a_ring_against_the_orientation_is_refused_wherever_it_is() {
        let dir = tempfile::tempdir().unwrap();
        let ccw = |x: f64| polygon(&[(x, 0.), (x + 1., 0.), (x + 1., 1.), (x, 1.), (x, 0.)]);
        let cw = polygon(&[(0., 0.), (0., 1.), (1., 1.), (1., 0.), (0., 0.)]);
        let shapes = [cw, ccw(2.0), ccw(4.0)];
        let path = written_fixture_of(dir.path(), None, false, r#","orientation":"counterclockwise""#, shapes, "Polygon", |b| b);
        let before = std::fs::read(&path).unwrap();
        let (mut ds, sync) = read(&path);
        let n = ds.field_index("n").unwrap();
        ds.features.set_value(1, n, Value::Int(9));
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("1 of the layer's rings wind the other way") && e.contains("Export Features"), "{e}");
        // Row 0 put right and row 2 turned: still one ring against it, refused.
        let ring = |pts: [(f64, f64); 5]| crate::Geometry::Polygon(vec![vec![pts.iter().map(|&(x, y)| crate::Coord::new(x, y)).collect()]]);
        ds.features.edit_rows(|rows| {
            rows[0].geometry = Some(ring([(0., 0.), (1., 0.), (1., 1.), (0., 1.), (0., 0.)]));
            rows[2].geometry = Some(ring([(4., 0.), (4., 1.), (5., 1.), (5., 0.), (4., 0.)]));
        });
        let e = geoparquet(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("1 of the layer's rings wind the other way"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), before);
        // Every ring as the metadata says: published.
        ds.features.edit_rows(|rows| rows[2].geometry = Some(ring([(4., 0.), (5., 0.), (5., 1.), (4., 1.), (4., 0.)])));
        geoparquet(&ds, &path, &sync).unwrap();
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
}
