//! A Shapefile written to its staged parts as its rows are encoded, for a layer read a chunk at a
//! time ([`write_chunks`]) and for one in memory ([`write_dataset`]). Rows are read twice: the
//! first time for the widths and decimals of the `.dbf`'s columns.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use super::shapefile_encode::{
    DBF_COUNT_AT, DBF_EOF, DbfLayout, RowLosses, ShpBox, dbf_count, dbf_header, encode_dbf_record, encode_shape, number_record,
    shape_type_code, shp_header, words,
};
use super::{
    PathWritten, SHAPEFILE_HEADER, SHX_RECORD, Spec, StagedWrite, TextLosses, check_shapes_written, column_spec, dbf_decimals,
    dbf_loss_notes, dbf_names, open_staged_with, save_shapefile, shape_loss_notes, shapefile_keeps, shapefile_prj, stage_at, sync_staged,
};
use crate::raster::Crs;
use crate::source::chunk_memory::geometry_bytes;
use crate::source::parquet::on_threads;
use crate::{DataError, Dataset, Feature, Field, FieldType, Geometry, GeometryType, Result, RowRef};

/// Records encoded before they are written, on every thread together (a larger row alone): far
/// within [`crate::memory::thread_scratch`], whatever the threads.
const BATCH_BYTES: usize = 8 << 20;

/// Fewest bytes of records to encode on several threads.
const PARALLEL_BYTES: usize = 1 << 20;

/// Fewest values to measure on several threads, and fewest rows to read ahead of the writer.
const PARALLEL_VALUES: usize = 1 << 16;
const AHEAD_ROWS: usize = 1 << 10;

/// The rows to write, by their position.
type Rows<'a> = &'a (dyn Fn(usize) -> Option<RowRef<'a>> + Sync);

/// The fields whose values size their columns.
struct Measured {
    text: Vec<usize>,
    doubles: Vec<usize>,
    /// The length a null counts for: its text's, though its cell is left blank.
    null: usize,
}

impl Measured {
    fn new(fields: &[Field]) -> Self {
        let of = |wanted: &[FieldType]| fields.iter().enumerate().filter(|(_, f)| wanted.contains(&f.ty)).map(|(k, _)| k).collect();
        Self {
            text: of(&[FieldType::Text, FieldType::DateTime]),
            doubles: of(&[FieldType::Double]),
            null: crate::ValueRef::Null.shown_text().len(),
        }
    }
}

struct Sizing {
    rows: usize,
    widths: Vec<usize>,
    maxima: Vec<f64>,
    multipoints: bool,
}

impl Sizing {
    fn new(fields: &[Field]) -> Self {
        Self { rows: 0, widths: vec![0; fields.len()], maxima: vec![0.; fields.len()], multipoints: false }
    }

    fn count(&mut self, row: RowRef<'_>, measured: &Measured, written: bool) {
        self.rows += 1;
        self.multipoints |= matches!(row.geometry(), Some(Geometry::MultiPoint(_)));
        // Match the resident writer: text widths see every row, decimal places only written ones.
        for &k in &measured.text {
            let length = match row.value(k) {
                crate::ValueRef::Null => measured.null,
                value => value.shown_text().len(),
            };
            if let Some(width) = self.widths.get_mut(k) {
                *width = length.max(*width);
            }
        }
        for &k in measured.doubles.iter().filter(|_| written) {
            if let Some(value) = row.value(k).as_f64().filter(|v| v.is_finite())
                && let Some(max) = self.maxima.get_mut(k)
            {
                *max = max.max(value.abs());
            }
        }
    }

    fn add(&mut self, other: &Self) {
        self.rows += other.rows;
        self.multipoints |= other.multipoints;
        self.widths.iter_mut().zip(&other.widths).for_each(|(to, from)| *to = (*to).max(*from));
        self.maxima.iter_mut().zip(&other.maxima).for_each(|(to, from)| *to = to.max(*from));
    }

    /// Counts rows `0..n`, on at most `threads` threads.
    fn count_all(&mut self, n: usize, rows: Rows<'_>, (fields, gt): (&[Field], GeometryType), threads: usize) -> Result<()> {
        let measured = Measured::new(fields);
        let values = n.saturating_mul(1 + measured.text.len() + measured.doubles.len());
        let threads = if values < PARALLEL_VALUES { 1 } else { threads };
        for part in on_threads(threads, threads, &|k| {
            let mut sizing = Self::new(fields);
            for (i, row) in part_of(0..n, k, threads).filter_map(rows).enumerate() {
                if i % 64 == 0 {
                    crate::progress::check()?;
                }
                sizing.count(row, &measured, !measured.doubles.is_empty() && shapefile_keeps(row.geometry(), gt));
            }
            Ok(sizing)
        })? {
            self.add(&part);
        }
        Ok(())
    }

    fn columns(&self, fields: &[Field]) -> Vec<Spec> {
        fields.iter().zip(&self.widths).zip(&self.maxima).map(|((f, width), max)| column_spec(f.ty, *width, dbf_decimals(*max))).collect()
    }
}

/// Part `k` of `parts` of `rows`.
fn part_of(rows: std::ops::Range<usize>, k: usize, parts: usize) -> std::ops::Range<usize> {
    let step = rows.len().div_ceil(parts.max(1));
    let start = rows.start.saturating_add(k.saturating_mul(step)).min(rows.end);
    start..start.saturating_add(step).min(rows.end)
}

/// One thread's records of a batch, and what it counted over all of them.
struct Piece {
    shp: Vec<u8>,
    dbf: Vec<u8>,
    /// Where each record starts in `shp`, and its content's length in words.
    records: Vec<(usize, i32)>,
    bounds: ShpBox,
    left_out: usize,
    vertices: usize,
    parts: usize,
    losses: RowLosses,
    sized: Sizing,
}

/// How a layer's rows are written.
struct Plan<'a> {
    fields: &'a [Field],
    gt: GeometryType,
    multi_points: bool,
    /// Measures the rows again, for a source that could have changed since they were measured.
    measured: Option<Measured>,
    layout: DbfLayout,
}

impl Plan<'_> {
    fn encode<'a>(&self, rows: impl Iterator<Item = RowRef<'a>>, piece: &mut Piece) -> Result<()> {
        piece.shp.clear();
        piece.dbf.clear();
        piece.records.clear();
        piece.bounds = ShpBox::EMPTY;
        for (i, row) in rows.enumerate() {
            if i % 64 == 0 {
                crate::progress::check()?;
            }
            let start = piece.shp.len();
            let shape = encode_shape(&mut piece.shp, row.geometry(), self.gt, self.multi_points)?;
            if let Some(measured) = &self.measured {
                piece.sized.count(row, measured, shape.is_some());
            }
            let Some(shape) = shape else {
                piece.left_out += 1;
                continue;
            };
            piece.records.push((start, shape.words));
            piece.bounds.add_box(shape.bounds);
            piece.vertices += shape.vertices;
            piece.parts += shape.parts;
            encode_dbf_record(&mut piece.dbf, row, &self.layout, None, Some(&mut piece.losses))?;
        }
        Ok(())
    }

    /// What a row's records take, about.
    fn bytes(&self, row: RowRef<'_>) -> usize {
        row.geometry().map_or(0, geometry_bytes).saturating_add(self.layout.record).saturating_add(64)
    }
}

/// The parts being written, their headers filled in at the end.
struct Parts<'a> {
    plan: &'a Plan<'a>,
    shp: BufWriter<File>,
    shx: BufWriter<File>,
    dbf: BufWriter<File>,
    shp_bytes: u64,
    written: usize,
    bounds: ShpBox,
    /// One for each thread.
    pieces: Vec<Mutex<Piece>>,
}

impl Parts<'_> {
    /// Writes rows `0..n` after those written before; `done` hears how many at a time.
    fn write(&mut self, n: usize, rows: Rows<'_>, done: &dyn Fn(usize) -> Result<()>) -> Result<()> {
        let mut start = 0;
        while start < n {
            let (mut end, mut bytes) = (start, 0usize);
            while end < n {
                let more = bytes.saturating_add(rows(end).map_or(0, |row| self.plan.bytes(row)));
                if end > start && more > BATCH_BYTES {
                    break;
                }
                (end, bytes) = (end + 1, more);
            }
            let threads = if bytes < PARALLEL_BYTES { 1 } else { self.pieces.len() };
            on_threads(threads, threads, &|k| {
                let Some(piece) = self.pieces.get(k) else { return Ok(()) };
                let mut piece = piece.lock().unwrap_or_else(PoisonError::into_inner);
                self.plan.encode(part_of(start..end, k, threads).filter_map(rows), &mut piece)
            })?;
            for piece in self.pieces.iter_mut().take(threads) {
                let piece = piece.get_mut().unwrap_or_else(PoisonError::into_inner);
                for &(at, length) in &piece.records {
                    self.written += 1;
                    number_record(&mut piece.shp, at, self.written)?;
                    self.shx.write_all(&words(self.shp_bytes)?.to_be_bytes())?;
                    self.shx.write_all(&length.to_be_bytes())?;
                    self.shp_bytes = self.shp_bytes.saturating_add(8 + 2 * u64::from(length.unsigned_abs()));
                    // The format stores lengths and offsets as signed counts of 16-bit words.
                    words(self.shp_bytes)?;
                }
                self.bounds.add_box(piece.bounds);
                self.shp.write_all(&piece.shp)?;
                self.dbf.write_all(&piece.dbf)?;
                // About its share of a batch is kept for the next, not the room a larger row took.
                for buffer in [&mut piece.shp, &mut piece.dbf] {
                    buffer.clear();
                    buffer.shrink_to(2 * BATCH_BYTES / threads.max(1));
                }
            }
            done(end - start)?;
            start = end;
        }
        Ok(())
    }

    /// Fills in the headers and syncs the files, giving each the mode of the one its `staged` part
    /// replaces; what the rows came to, as one piece.
    fn finish(mut self, staged: [&StagedWrite; 3]) -> Result<Piece> {
        check_shapes_written(self.written, self.plan.gt)?;
        let shape_type = shape_type_code(self.plan.gt, self.plan.multi_points);
        let shx_bytes = SHAPEFILE_HEADER.saturating_add(self.written.saturating_mul(SHX_RECORD)) as u64;
        for (file, bytes) in [(&mut self.shp, self.shp_bytes), (&mut self.shx, shx_bytes)] {
            file.seek(SeekFrom::Start(0))?;
            file.write_all(&shp_header(shape_type, bytes, self.bounds)?)?;
        }
        self.dbf.write_all(&[DBF_EOF])?;
        self.dbf.seek(SeekFrom::Start(DBF_COUNT_AT as u64))?;
        self.dbf.write_all(&dbf_count(self.written)?)?;
        for (file, part) in [self.shp, self.shx, self.dbf].into_iter().zip(staged) {
            part.take_destination_mode(file.get_ref())?;
            sync_staged(file)?;
        }
        let mut all = new_piece(self.plan.fields);
        for piece in self.pieces {
            let piece = piece.into_inner().unwrap_or_else(PoisonError::into_inner);
            all.left_out += piece.left_out;
            all.vertices += piece.vertices;
            all.parts += piece.parts;
            all.losses.add(&piece.losses);
            all.sized.add(&piece.sized);
        }
        Ok(all)
    }
}

fn new_piece(fields: &[Field]) -> Piece {
    Piece {
        shp: Vec::new(),
        dbf: Vec::new(),
        records: Vec::new(),
        bounds: ShpBox::EMPTY,
        left_out: 0,
        vertices: 0,
        parts: 0,
        losses: RowLosses::new(fields),
        sized: Sizing::new(fields),
    }
}

/// Where a layer goes, and what its write says ([`save_shapefile`]).
struct Target<'a> {
    path: &'a Path,
    crs: Crs,
    leaving_out: bool,
    compare: bool,
    /// Whether the rows are read from a source, which could change between the two reads.
    changing: bool,
}

/// Writes the rows `fill` gives to the parts staged for `target`, encoding them on at most
/// `threads` threads, and puts them in place.
fn write_parts(
    (fields, gt): (&[Field], GeometryType),
    target: &Target<'_>,
    sized: &Sizing,
    threads: usize,
    fill: impl FnOnce(&mut Parts<'_>) -> Result<()>,
) -> Result<(PathWritten, Piece)> {
    let columns = sized.columns(fields);
    let header = dbf_header(&dbf_names(fields), &columns, None)?;
    let layout = DbfLayout::new(fields, &columns);
    let plan = Plan { fields, gt, multi_points: sized.multipoints, measured: target.changing.then(|| Measured::new(fields)), layout };
    let mut counted = new_piece(fields);
    let written = save_shapefile(target.path, target.crs, fields, target.leaving_out, target.compare, |files| {
        // Owner-only while written, as encoding the rows takes a while.
        let (shp, shp_out) = open_staged_with(files.path("shp"), 64 << 10, true)?;
        let (shx, shx_out) = open_staged_with(files.path("shx"), 64 << 10, true)?;
        let (dbf, dbf_out) = open_staged_with(files.path("dbf"), 64 << 10, true)?;
        let mut parts = Parts {
            plan: &plan,
            shp: shp_out,
            shx: shx_out,
            dbf: dbf_out,
            shp_bytes: SHAPEFILE_HEADER as u64,
            written: 0,
            bounds: ShpBox::EMPTY,
            pieces: (0..threads.max(1)).map(|_| Mutex::new(new_piece(fields))).collect(),
        };
        parts.shp.write_all(&[0; SHAPEFILE_HEADER])?;
        parts.shx.write_all(&[0; SHAPEFILE_HEADER])?;
        parts.dbf.write_all(&header)?;
        fill(&mut parts)?;
        counted = parts.finish([&shp, &shx, &dbf])?;
        if target.changing && (counted.sized.columns(fields) != columns || counted.sized.multipoints != sized.multipoints) {
            return Err(DataError::Format("Shapefile source changed while measuring its fields and geometry; try the export again".into()));
        }
        let mut staged = vec![("shp", shp), ("shx", shx), ("dbf", dbf)];
        if let Some(prj) = shapefile_prj(target.crs) {
            let (part, ()) = stage_at(files.path("prj"), 8 << 10, |out| out.write_all(prj.as_bytes()))?;
            staged.push(("prj", part));
        }
        let (cpg, ()) = stage_at(files.path("cpg"), 8 << 10, |out| out.write_all(b"UTF-8"))?;
        staged.push(("cpg", cpg));
        Ok((staged, counted.left_out))
    })?;
    Ok((written, counted))
}

/// Gives a writer every chunk of a source, its own to keep; whether the pass is the one whose
/// rows are written, which counts what the read loses.
pub(crate) type FeedOwned<'a> = dyn FnMut(bool, &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<()> + 'a;

/// One pass of `feed`, each chunk given to `work`: with `ahead`, on another thread while the next
/// one is read here, so two chunks are held at once.
fn each_chunk(feed: &mut FeedOwned<'_>, writing: bool, ahead: bool, work: &mut (dyn FnMut(&[Feature]) -> Result<()> + Send)) -> Result<()> {
    if ahead {
        let probe = crate::progress::current();
        let (give, take) = std::sync::mpsc::sync_channel::<Vec<Feature>>(0);
        let hand = &mut *work;
        let done = std::thread::scope(|scope| {
            let worker = std::thread::Builder::new().spawn_scoped(scope, move || {
                let _probe = crate::progress::install(probe);
                take.into_iter().try_for_each(|chunk| hand(&chunk))
            });
            // A thread the OS refuses: the pass is made on this one.
            let worker = worker.ok()?;
            // A worker that stopped gives its own error below.
            let read = feed(writing, &mut |chunk| give.send(chunk).map_err(|_| DataError::Cancelled));
            drop(give);
            match worker.join() {
                Ok(worked) => Some(worked.and(read)),
                Err(p) => std::panic::resume_unwind(p),
            }
        });
        if let Some(done) = done {
            return done;
        }
    }
    feed(writing, &mut |chunk| work(&chunk))
}

/// Measure the dBase columns and point kind, then write records directly to staged sidecars.
/// `rows` is how many the source says it has. With `reprojects`, `feed` places the rows on every
/// thread itself, so they aren't also encoded meanwhile.
pub(crate) fn write_chunks(
    ds: &Dataset,
    gt: GeometryType,
    path: &Path,
    crs: Crs,
    rows: Option<u64>,
    reprojects: bool,
    feed: &mut FeedOwned<'_>,
) -> Result<PathWritten> {
    let layer = (ds.fields.as_slice(), gt);
    let threads = crate::threads::max();
    let may_read_ahead = threads > 1 && !reprojects;
    let ahead = may_read_ahead && rows.is_none_or(|n| n >= AHEAD_ROWS as u64);
    let mut sized = Sizing::new(&ds.fields);
    // Measuring keeps up with the read on one thread.
    each_chunk(feed, false, ahead, &mut |chunk| sized.count_all(chunk.len(), &|i| chunk.get(i).map(Feature::as_row), layer, 1))?;
    let ahead = may_read_ahead && sized.rows >= AHEAD_ROWS;
    let target = Target { path, crs, leaving_out: true, compare: true, changing: true };
    let encoders = if ahead { threads - 1 } else { threads };
    let (mut written, counted) = write_parts(layer, &target, &sized, encoders, |parts| {
        each_chunk(feed, true, ahead, &mut |chunk| parts.write(chunk.len(), &|i| chunk.get(i).map(Feature::as_row), &|_| Ok(())))
    })?;
    let target = path.to_string_lossy();
    written.notes.extend(dbf_loss_notes(&ds.fields, &counted.losses.dbf, &target));
    written.notes.extend(shape_loss_notes(gt, counted.vertices, counted.parts, &target));
    let text = TextLosses { layers: vec![counted.losses.text], ends_only: true, unread: 0, vertices: 0 };
    written.notes.extend(text.notes(&ds.fields, &target));
    Ok(written)
}

/// Writes a layer in memory. With `leaving_out` (a caller that takes the notes), they begin with
/// the values its `.dbf` can't hold.
pub(crate) fn write_dataset(ds: &Dataset, path: &Path, crs: Crs, leaving_out: bool, compare: bool) -> Result<PathWritten> {
    let (mut written, counted) = write_dataset_counted(ds, path, crs, leaving_out, compare)?;
    if leaving_out {
        written.notes.splice(..0, dbf_loss_notes(&ds.fields, &counted.losses.dbf, &path.to_string_lossy()));
    }
    Ok(written)
}

/// [`write_dataset`], giving what the rows came to rather than notes of it.
fn write_dataset_counted(ds: &Dataset, path: &Path, crs: Crs, leaving_out: bool, compare: bool) -> Result<(PathWritten, Piece)> {
    let layer = (ds.fields.as_slice(), ds.geometry_type);
    let (n, threads) = (ds.features.len(), crate::threads::max());
    let rows: Rows<'_> = &|i| ds.features.row(i);
    // The bar starts again before the columns are measured, rather than staying at the end of a
    // reprojection's.
    crate::progress::begin(n);
    let mut sized = Sizing::new(&ds.fields);
    sized.count_all(n, rows, layer, threads)?;
    let target = Target { path, crs, leaving_out, compare, changing: false };
    write_parts(layer, &target, &sized, threads, |parts| parts.write(n, rows, &crate::progress::step))
}

/// Writes a layer in memory as a zipped Shapefile at `path`, its parts named `base` inside: they
/// are encoded as [`write_dataset`] encodes them, into a private folder beside the archive
/// ([`staging_folder`]), then deflated into it one at a time, so neither the parts nor the archive
/// is held in memory. Gives how many features it left out and, with `loss_target`, the notes of
/// the values its `.dbf` couldn't hold, naming `loss_target`.
pub(crate) fn write_zipped(
    ds: &Dataset,
    path: &Path,
    crs: Crs,
    base: &str,
    loss_target: Option<&str>,
) -> Result<(usize, Vec<crate::loss::Note>)> {
    // Checked again just before the folder is made, as the archive's own write checks it, so a
    // destination swapped into a protected folder since the export began gets none of the layer.
    crate::open_guard::check(path)?;
    let at = super::link_target(path)?;
    let folder = at.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let parts = staging_folder(folder)?;
    // The parts take a short name of their own on the disk, whatever the layer's name: inside the
    // archive they are named after it.
    let (written, counted) = write_dataset_counted(ds, &parts.path().join(format!("{STAGED_STEM}.shp")), crs, false, false)?;
    // In the order the archive has always held them.
    let exts = ["shp", "shx", "dbf"].into_iter().chain(shapefile_prj(crs).map(|_| "prj")).chain(["cpg"]);
    let entries = exts
        .map(|ext| File::open(parts.path().join(format!("{STAGED_STEM}.{ext}"))).map(|file| (format!("{base}.{ext}"), file)))
        .collect::<std::io::Result<Vec<_>>>()?;
    super::write_atomic_with(path, |out| crate::zip::write_files(&entries, out))?;
    let notes = loss_target.map(|target| dbf_loss_notes(&ds.fields, &counted.losses.dbf, target)).unwrap_or_default();
    Ok((written.left_out, notes))
}

/// What a zipped Shapefile's parts are named while they are staged.
const STAGED_STEM: &str = "part";

/// What the folder a zipped Shapefile's parts are staged in begins with.
const STAGING_PREFIX: &str = ".rustgis-zip-";

/// How old a staging folder found beside a new one is when it is taken for one an export that was
/// stopped (the program closed or killed) left behind.
const STAGING_ABANDONED: std::time::Duration = std::time::Duration::from_secs(24 * 60 * 60);

/// A new folder in `folder` to stage a zipped Shapefile's parts in, removed when it is dropped.
/// On Unix only its owner can open it (`0700`), as the parts are a copy of the layer; on Windows it
/// takes the access rules of `folder`, as a file [`super::write_atomic_private_with`] writes does.
/// Staging folders in `folder` more than [`STAGING_ABANDONED`] old, which an export that was
/// stopped before it could remove its own left behind, are removed first.
fn staging_folder(folder: &Path) -> std::io::Result<tempfile::TempDir> {
    remove_abandoned_staging(folder);
    let mut builder = tempfile::Builder::new();
    builder.prefix(STAGING_PREFIX);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(folder)
}

/// Removes the staging folders in `folder` more than [`STAGING_ABANDONED`] old. One that can't be
/// read or removed is left: it is only a leftover, and the export goes on.
fn remove_abandoned_staging(folder: &Path) {
    let Ok(entries) = std::fs::read_dir(folder) else { return };
    for entry in entries.flatten() {
        if !entry.file_name().to_string_lossy().starts_with(STAGING_PREFIX) {
            continue;
        }
        // Never a link: only a folder of its own is removed.
        let Ok(meta) = std::fs::symlink_metadata(entry.path()) else { continue };
        let old = meta.modified().ok().and_then(|at| at.elapsed().ok()).is_some_and(|age| age > STAGING_ABANDONED);
        if meta.is_dir() && old {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Coord, Value};

    /// A layer's `.shp`, `.shx` and `.dbf` as the `shapefile` and `dbase` crates write them, from
    /// the shapes and values a Shapefile keeps.
    fn by_the_crates(ds: &Dataset, columns: &[Spec]) -> [Vec<u8>; 3] {
        use shapefile::dbase::{FieldValue, Record};
        use shapefile::{Multipoint, Point, Polygon, PolygonRing, Polyline};
        let points = |part: &[Coord]| part.iter().filter(|c| c.is_finite()).map(|c| Point::new(c.x, c.y)).collect::<Vec<_>>();
        let names = dbf_names(&ds.fields);
        let multi_points = ds.features.rows().any(|f| matches!(f.geometry(), Some(Geometry::MultiPoint(_))));
        let [mut shp, mut shx, mut dbf] = [(); 3].map(|()| std::io::Cursor::new(Vec::new()));
        let mut shapes = shapefile::ShapeWriter::with_shx(&mut shp, &mut shx);
        let mut table = super::super::shapefile_table(&names, columns, None).unwrap().build_with_dest(&mut dbf);
        for row in ds.features.rows().filter(|row| shapefile_keeps(row.geometry(), ds.geometry_type)) {
            match row.geometry().unwrap() {
                Geometry::Point(c) if !multi_points => shapes.write_shape(&Point::new(c.x, c.y)),
                Geometry::Point(c) => shapes.write_shape(&Multipoint::new(vec![Point::new(c.x, c.y)])),
                Geometry::MultiPoint(all) => shapes.write_shape(&Multipoint::new(points(all))),
                Geometry::Line(parts) => {
                    shapes.write_shape(&Polyline::with_parts(parts.iter().map(|p| points(p)).filter(|p| p.len() >= 2).collect()))
                }
                Geometry::Polygon(polygons) => {
                    let mut rings = Vec::new();
                    for polygon in polygons.iter().filter(|p| p.first().is_some_and(|outer| points(outer).len() >= 3)) {
                        let kept = polygon.iter().map(|r| points(r)).filter(|r| r.len() >= 3);
                        rings.extend(kept.enumerate().map(|(k, r)| if k == 0 { PolygonRing::Outer(r) } else { PolygonRing::Inner(r) }));
                    }
                    shapes.write_shape(&Polygon::with_rings(rings))
                }
            }
            .unwrap();
            let mut record = Record::default();
            for ((name, field), (value, spec)) in names.iter().zip(&ds.fields).zip(row.values().zip(columns)) {
                let (d, width) = (usize::from(spec.decimals), usize::from(spec.len));
                let text = (!value.is_null()).then(|| super::super::cut(&value.shown_text(), 254).to_string());
                let date = super::super::dbf_date(value).map(|d| d.ymd());
                let date = date.map(|(y, m, d)| shapefile::dbase::Date::new(d as u32, m as u32, y as u32).unwrap());
                let value = match field.ty {
                    FieldType::Integer | FieldType::Double => FieldValue::Numeric(super::super::dbf_number(value, field.ty, d, width)),
                    FieldType::Boolean => FieldValue::Logical(super::super::dbf_boolean(value)),
                    FieldType::Date => FieldValue::Date(date),
                    FieldType::Text | FieldType::DateTime => FieldValue::Character(text),
                };
                record.insert(name.clone(), value);
            }
            table.write_record(&record).unwrap();
        }
        shapes.finalize().unwrap();
        table.finalize().unwrap();
        drop((shapes, table));
        [shp, shx, dbf].map(std::io::Cursor::into_inner)
    }

    /// The records are byte for byte the `shapefile` and `dbase` crates', however many threads
    /// encode them: rings open, reversed, without area or with vertices that aren't finite, parts
    /// too short to draw, and values cut, rounded, blank or too large. A null counts as its text
    /// for its column's width.
    #[test]
    fn records_are_those_the_crates_write_on_any_number_of_threads() {
        let dir = tempfile::tempdir().unwrap();
        let c = Coord::new;
        let (bad, far) = (c(f64::NAN, 1.0), 1e300);
        let open = vec![c(0.0, 0.0), bad, c(0.0, 4.0), c(4.0, 4.0), bad];
        let closed = vec![c(-0.0, 0.0), c(4.0, 0.0), c(4.0, 4.0), c(0.0, -0.0)];
        let flat = vec![c(0.0, 1.0), c(1.0, 1.0), c(2.0, 1.0)];
        let infinite = vec![c(far, far), c(-far, -far), c(far, -far)];
        let short = vec![c(1.0, 1.0), bad, c(2.0, 2.0)];
        let polygons = vec![
            Geometry::Polygon(vec![vec![open.clone(), closed.clone(), short.clone()], vec![closed.clone(), flat.clone()]]),
            Geometry::Polygon(vec![vec![short.clone(), closed.clone()], vec![], vec![infinite.clone(), infinite, open.clone()]]),
            Geometry::Polygon(vec![vec![short.clone()]]),
            Geometry::Line(vec![closed.clone()]),
        ];
        let lines = vec![Geometry::Line(vec![short, vec![bad, c(1.0, 1.0)], open.clone()]), Geometry::Line(vec![vec![]])];
        let points = vec![Geometry::Point(c(-0.0, 2.0)), Geometry::Point(bad), Geometry::Point(c(3.0, 56.0))];
        let multi = vec![Geometry::MultiPoint(open), Geometry::Point(c(1.0, 2.0)), Geometry::MultiPoint(vec![bad])];
        let of = |name: &str, ty| Field::new(name, ty);
        let fields = vec![
            of("text", FieldType::Text),
            of("none", FieldType::Text),
            of("whole", FieldType::Integer),
            of("number", FieldType::Double),
            of("small", FieldType::Double),
            of("yes", FieldType::Boolean),
            of("day", FieldType::Date),
            of("time", FieldType::DateTime),
        ];
        let text = |s: &str| Value::Text(s.into());
        let floats = [0.0, -0.0, 2.5, 1.0 / 3.0, -1e15, 1e22, 1e30, 4e-16, f64::NAN, 9_007_199_254_740_992.0];
        let texts = ["é".repeat(128), "a".repeat(255), "cut\0off".into(), String::new(), "ends ".into()];
        let values = |i: usize| {
            vec![
                Value::Text(texts[i % texts.len()].clone()),
                Value::Null,
                [Value::Int(i as i64 * 37 - 900), Value::Int((1 << 53) + 1), Value::Float(2.5), text("12.4"), Value::Null][i % 5].clone(),
                [Value::Float(floats[i % floats.len()]), Value::Int(i64::MIN), Value::Float(i as f64 / 7.0)][i % 3].clone(),
                Value::Float([0.1, -3.25, 1e-9, 5e-324][i % 4]),
                [Value::Bool(true), Value::Int(0), text("no"), Value::Null][i % 4].clone(),
                [text("2026-12-17"), text("0001-01-01"), text("soon"), text(" ")][i % 4].clone(),
                [text("2026-12-17T10:11:12Z"), Value::Null][i % 2].clone(),
            ]
        };
        for (gt, shapes) in [
            (GeometryType::Polygon, polygons),
            (GeometryType::Polyline, lines),
            (GeometryType::Point, points),
            (GeometryType::Point, multi),
        ] {
            let mut ds = Dataset::new("a", gt, fields.clone());
            for i in 0..5000 {
                ds.push_next(shapes.get(i % (shapes.len() + 1)).cloned(), values(i));
            }
            let rows: Rows<'_> = &|i| ds.features.row(i);
            let layer = (ds.fields.as_slice(), gt);
            let mut sized = Sizing::new(&ds.fields);
            sized.count_all(ds.features.len(), rows, layer, 3).unwrap();
            let columns = sized.columns(&ds.fields);
            assert_eq!(columns.iter().map(|spec| spec.len).collect::<Vec<_>>(), [254, 6, 18, 24, 24, 1, 8, 20]);
            let expected = by_the_crates(&ds, &columns);
            let mut losses = Vec::new();
            for threads in [1, 2, 4, 8] {
                let path = dir.path().join("a.shp");
                let target = Target { path: &path, crs: Crs::LonLat, leaving_out: true, compare: false, changing: true };
                let (written, counted) =
                    write_parts(layer, &target, &sized, threads, |parts| parts.write(ds.features.len(), rows, &|_| Ok(()))).unwrap();
                for (ext, expected) in ["shp", "shx", "dbf"].iter().zip(&expected) {
                    assert!(std::fs::read(path.with_extension(ext)).unwrap() == *expected, "{gt:?} .{ext} on {threads} threads");
                }
                let text = TextLosses { layers: vec![counted.losses.text], ends_only: true, unread: 0, vertices: 0 };
                losses.push((
                    dbf_loss_notes(&ds.fields, &counted.losses.dbf, "a"),
                    text,
                    written.left_out,
                    counted.vertices,
                    counted.parts,
                ));
            }
            let whole = TextLosses::of(ds.features.rows(), &ds.fields, gt, "shp", None);
            assert_eq!((&losses[0].0, &losses[0].1), (&super::super::shapefile_values_notes(&ds, "a"), &whole));
            assert!(losses.iter().all(|l| *l == losses[0]), "{gt:?}");

            // The same by the two ways an export comes here: a chunk at a time, read ahead or not
            // (rows being placed), and from memory.
            let path = dir.path().join("a.shp");
            let written_as_expected = |how: &str| {
                for (ext, expected) in ["shp", "shx", "dbf"].iter().zip(&expected) {
                    assert!(std::fs::read(path.with_extension(ext)).unwrap() == *expected, "{gt:?} .{ext} {how}");
                }
            };
            let all: Vec<_> = ds.features.clone().into_vec();
            let target = path.to_string_lossy();
            for reprojects in [false, true] {
                let written = write_chunks(&ds, gt, &path, Crs::LonLat, Some(5000), reprojects, &mut |_, add| {
                    all.chunks(700).try_for_each(|chunk| add(chunk.to_vec()))
                })
                .unwrap();
                written_as_expected("a chunk at a time");
                let mut notes = super::super::shapefile_values_notes(&ds, &target);
                notes.extend(super::super::shapefile_geometry_notes(&ds, &target, Crs::LonLat));
                notes.extend(whole.notes(&ds.fields, &target));
                assert_eq!((written.notes, written.left_out), (notes, losses[0].2), "{gt:?}");
            }
            let written = write_dataset(&ds, &path, Crs::LonLat, true, false).unwrap();
            written_as_expected("from memory");
            assert_eq!(written.left_out, losses[0].2);

            // A read that fails while the rows before it are written gives its own error.
            let failed = write_chunks(&ds, gt, &path, Crs::LonLat, Some(5000), false, &mut |writing, add| {
                all.chunks(700).take(if writing { 2 } else { 8 }).try_for_each(|chunk| add(chunk.to_vec()))?;
                if writing { Err(DataError::Format("the source failed".into())) } else { Ok(()) }
            });
            assert!(failed.is_err_and(|e| e.to_string().contains("the source failed")), "{gt:?}");
        }
    }

    /// A layer whose name is as long as a file name can be is zipped all the same: its parts are
    /// staged under a short name of their own, and are named after the layer inside the archive,
    /// as the archive made in memory names them.
    #[test]
    fn a_layer_with_a_name_as_long_as_a_file_name_is_zipped() {
        let mut ds = Dataset::new("a".repeat(252), GeometryType::Point, vec![Field::new("N", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.zip");
        crate::io::write_path(&ds, &path).unwrap();
        let (made, _) = super::super::vector_write::zipped_shapefile(&ds, Crs::LonLat, &super::super::Limit::none()).unwrap();
        assert!(std::fs::read(&path).unwrap() == made, "the archive differs");
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["out.zip"]);
    }

    /// A zipped export whose destination was swapped for a link into a protected folder after the
    /// export began is refused before any of its parts are staged there: the protected folder is
    /// read-only here, so staging in it would fail with another error.
    #[cfg(unix)]
    #[test]
    fn a_zipped_export_swapped_into_a_protected_folder_stages_nothing_there() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (protected, ordinary) = (dir.path().join("app"), dir.path().join("data"));
        std::fs::create_dir_all(&protected).unwrap();
        std::fs::create_dir_all(&ordinary).unwrap();
        let protected = protected.canonicalize().unwrap();
        let folder = ordinary.join("out");
        std::os::unix::fs::symlink(&protected, &folder).unwrap();
        std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o500)).unwrap();
        let mut ds = Dataset::new("roads", GeometryType::Point, Vec::new());
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), Vec::new());
        let path = folder.join("roads.zip");
        let guard = crate::open_guard::Guard::new(vec![protected.clone()], std::slice::from_ref(&path), "run it yourself in RustGIS");
        let written = crate::open_guard::with_guard(Some(guard), || write_zipped(&ds, &path, Crs::LonLat, "roads", None));
        std::fs::set_permissions(&protected, std::fs::Permissions::from_mode(0o700)).unwrap();
        let error = written.err().map(|e| e.to_string()).unwrap_or_default();
        assert!(error.contains("links into, RustGIS's own settings, data or plugin folders"), "{error}");
        assert_eq!(std::fs::read_dir(&protected).unwrap().count(), 0);
    }

    /// The folder a zipped Shapefile's parts are staged in is its owner's alone, and one an export
    /// stopped a day or more before left behind is removed as the next is made beside it; a newer
    /// one, which may be another export's under way, and other files are left.
    #[cfg(unix)]
    #[test]
    fn a_staging_folder_is_private_and_removes_one_left_behind() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let (old, recent, other) = (dir.path().join(".rustgis-zip-old"), dir.path().join(".rustgis-zip-recent"), dir.path().join("keep"));
        for folder in [&old, &recent, &other] {
            std::fs::create_dir_all(folder).unwrap();
            std::fs::write(folder.join("part.shp"), b"x").unwrap();
        }
        let two_days_ago = std::time::SystemTime::now() - 2 * STAGING_ABANDONED;
        for folder in [&old, &other] {
            File::open(folder).unwrap().set_modified(two_days_ago).unwrap();
        }
        let staged = staging_folder(dir.path()).unwrap();
        assert_eq!(std::fs::metadata(staged.path()).unwrap().permissions().mode() & 0o777, 0o700);
        assert!(!old.exists(), "the folder left behind is removed");
        assert!(recent.exists() && other.exists());
        let path = staged.path().to_path_buf();
        drop(staged);
        assert!(!path.exists());
    }
}
