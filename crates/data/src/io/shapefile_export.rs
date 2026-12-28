//! A Shapefile written to its staged parts as its rows are encoded, for a layer read a chunk at a
//! time ([`write_chunks`]) and for one in memory ([`write_dataset`]), or straight into a zip
//! archive ([`write_zipped`]). Rows are read twice, the first time for the widths and decimals of
//! the `.dbf`'s columns; into an archive, once more to measure the parts, and then for each part.
//!
//! A line or polygon layer in memory written to a `.shp` in another system is converted a row at
//! a time as it is written, so no converted copy of it is made: its columns are sized from the
//! rows as held, and it is written again in the rare case a row the conversion leaves out changes
//! them. A point layer is written from a converted copy, which is small, as a point row left out
//! can change the shape type; so is an archive, as converting again for its passes costs more
//! than the copy saves.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::Path;
use std::sync::{Mutex, PoisonError};

use super::shapefile_encode::{
    DBF_COUNT_AT, DBF_EOF, DbfLayout, HasZm, RowLosses, ShpBox, dbf_count, dbf_header, encode_dbf_record, encode_shape, number_record,
    shape_type_code, shp_header, words,
};
use super::{
    PathWritten, Placing, SHAPEFILE_HEADER, SHX_RECORD, Spec, TextLosses, check_shapes_written, column_spec, dbf_decimals, dbf_loss_notes,
    dbf_names, heightless_note, open_staged_with, save_shapefile, shape_loss_notes, shapefile_keeps, shapefile_prj, stage_at, sync_staged,
    too_low_note,
};
use crate::raster::Crs;
use crate::raster::crs::grid_generation;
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
    /// Whether any row written has heights, or measures.
    has: HasZm,
}

impl Sizing {
    fn new(fields: &[Field]) -> Self {
        Self { rows: 0, widths: vec![0; fields.len()], maxima: vec![0.; fields.len()], multipoints: false, has: HasZm::default() }
    }

    /// Counts `row`, whose geometry as written is `geometry`.
    fn count(&mut self, row: RowRef<'_>, geometry: Option<&Geometry>, measured: &Measured, written: bool) {
        self.rows += 1;
        self.multipoints |= matches!(geometry, Some(Geometry::MultiPoint(_)));
        if written {
            self.has = self.has.and(row.zm().as_deref());
        }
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
        self.has = HasZm { z: self.has.z || other.has.z, m: self.has.m || other.has.m };
        self.widths.iter_mut().zip(&other.widths).for_each(|(to, from)| *to = (*to).max(*from));
        self.maxima.iter_mut().zip(&other.maxima).for_each(|(to, from)| *to = to.max(*from));
    }

    /// Counts rows `0..n`, their geometry as held, on at most `threads` threads.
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
                let geometry = row.geometry();
                let geometry = geometry.as_deref();
                // Only a double's size and whether there are heights or measures depend on whether the
                // row is written.
                let matters = !measured.doubles.is_empty() || row.zm().is_some();
                sizing.count(row, geometry, &measured, matters && shapefile_keeps(geometry, gt));
            }
            Ok(sizing)
        })? {
            self.add(&part);
        }
        Ok(())
    }

    /// Whether `other` gives the `.dbf` the same columns and the `.shp` the same shape type, which
    /// heights and measures change, and multipoints only in a point layer.
    fn same_layout(&self, other: &Self, (fields, gt): (&[Field], GeometryType)) -> bool {
        self.columns(fields) == other.columns(fields)
            && self.has == other.has
            && (gt != GeometryType::Point || self.multipoints == other.multipoints)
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
    /// Of those left out, the features whose geometry has a place the file's system can't hold
    /// ([`Placing::place`]), and the box of the places converted.
    unplaced: usize,
    placed: crate::Extent,
    vertices: usize,
    parts: usize,
    /// Features written with a vertex that has no height, in a file with heights.
    heightless: usize,
    /// Features written without a height or measure too low for the format.
    too_low: usize,
    losses: RowLosses,
    sized: Sizing,
}

/// How a layer's rows are written.
struct Plan<'a> {
    fields: &'a [Field],
    gt: GeometryType,
    multi_points: bool,
    has: HasZm,
    /// Measures the rows again, for a source that could have changed since they were measured.
    measured: Option<Measured>,
    layout: DbfLayout,
    /// How each row's geometry is converted to the file's system as it is encoded.
    placing: &'a Placing<'a>,
}

impl Plan<'_> {
    /// Encodes `rows` into `piece`: their `.shp` records, and with `dbf` their `.dbf` records too.
    fn encode<'a>(&self, rows: impl Iterator<Item = RowRef<'a>>, dbf: bool, piece: &mut Piece) -> Result<()> {
        piece.shp.clear();
        piece.dbf.clear();
        piece.records.clear();
        piece.bounds = ShpBox::EMPTY;
        for (i, row) in rows.enumerate() {
            if i % 64 == 0 {
                crate::progress::check()?;
            }
            let start = piece.shp.len();
            let held_zm = row.zm();
            let (geometry, unplaced, moved) = self.placing.place(row.id(), row.geometry(), held_zm.as_deref(), &mut piece.placed)?;
            piece.unplaced += usize::from(unplaced);
            let shape = encode_shape(
                &mut piece.shp,
                (geometry.as_deref(), moved.as_ref().or(held_zm.as_deref())),
                self.gt,
                self.multi_points,
                self.has,
            )?;
            if let Some(measured) = &self.measured {
                piece.sized.count(row, geometry.as_deref(), measured, shape.is_some());
            }
            let Some(shape) = shape else {
                piece.left_out += 1;
                continue;
            };
            piece.records.push((start, shape.words));
            piece.bounds.add_box(shape.bounds);
            piece.vertices += shape.vertices;
            piece.parts += shape.parts;
            piece.heightless += usize::from(shape.unheld.height);
            piece.too_low += usize::from(shape.unheld.too_low);
            if dbf {
                encode_dbf_record(&mut piece.dbf, row, &self.layout, None, Some(&mut piece.losses))?;
            }
        }
        Ok(())
    }

    /// What a row's records take, about.
    fn bytes(&self, row: RowRef<'_>) -> usize {
        // A height and a measure take the room x and y do.
        let times = if self.has == HasZm::default() { 1 } else { 2 };
        row.geometry().map_or(0, |g| geometry_bytes(&g)).saturating_mul(times).saturating_add(self.layout.record).saturating_add(64)
    }
}

/// The parts being written, each to its writer when it has one: their records only, as their
/// headers are written apart.
struct Parts<'a, 'w, W: Write + ?Sized> {
    plan: &'a Plan<'a>,
    shp: Option<&'w mut W>,
    shx: Option<&'w mut W>,
    dbf: Option<&'w mut W>,
    shp_bytes: u64,
    written: usize,
    bounds: ShpBox,
    /// One for each thread.
    pieces: Vec<Mutex<Piece>>,
}

impl<'a, 'w, W: Write + ?Sized> Parts<'a, 'w, W> {
    fn new(plan: &'a Plan<'a>, threads: usize, [shp, shx, dbf]: [Option<&'w mut W>; 3]) -> Self {
        Self {
            plan,
            shp,
            shx,
            dbf,
            shp_bytes: SHAPEFILE_HEADER as u64,
            written: 0,
            bounds: ShpBox::EMPTY,
            pieces: (0..threads.max(1)).map(|_| Mutex::new(new_piece(plan.fields))).collect(),
        }
    }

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
            let dbf = self.dbf.is_some();
            let (plan, pieces) = (self.plan, &self.pieces);
            on_threads(threads, threads, &|k| {
                let Some(piece) = pieces.get(k) else { return Ok(()) };
                let mut piece = piece.lock().unwrap_or_else(PoisonError::into_inner);
                plan.encode(part_of(start..end, k, threads).filter_map(rows), dbf, &mut piece)
            })?;
            for piece in self.pieces.iter_mut().take(threads) {
                let piece = piece.get_mut().unwrap_or_else(PoisonError::into_inner);
                for &(at, length) in &piece.records {
                    self.written += 1;
                    number_record(&mut piece.shp, at, self.written)?;
                    if let Some(shx) = self.shx.as_mut() {
                        shx.write_all(&words(self.shp_bytes)?.to_be_bytes())?;
                        shx.write_all(&length.to_be_bytes())?;
                    }
                    self.shp_bytes = self.shp_bytes.saturating_add(8 + 2 * u64::from(length.unsigned_abs()));
                    // The format stores lengths and offsets as signed counts of 16-bit words.
                    words(self.shp_bytes)?;
                }
                self.bounds.add_box(piece.bounds);
                if let Some(shp) = self.shp.as_mut() {
                    shp.write_all(&piece.shp)?;
                }
                if let Some(dbf) = self.dbf.as_mut() {
                    dbf.write_all(&piece.dbf)?;
                }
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

    /// What the rows came to, once all are written: the parts' sizes and box, and what was counted
    /// over the rows, as one piece. Refuses a Shapefile of no shapes.
    fn finish(self) -> Result<(Measure, Piece)> {
        check_shapes_written(self.written, self.plan.gt)?;
        let measure = Measure::new(self.plan, self.shp_bytes, self.written, self.bounds)?;
        let mut all = new_piece(self.plan.fields);
        for piece in self.pieces {
            let piece = piece.into_inner().unwrap_or_else(PoisonError::into_inner);
            all.left_out += piece.left_out;
            all.unplaced += piece.unplaced;
            all.placed = all.placed.union(&piece.placed);
            all.vertices += piece.vertices;
            all.parts += piece.parts;
            all.heightless += piece.heightless;
            all.too_low += piece.too_low;
            all.losses.add(&piece.losses);
            all.sized.add(&piece.sized);
        }
        Ok((measure, all))
    }
}

/// What a Shapefile's parts come to, which their headers say.
#[derive(Clone, Copy)]
struct Measure {
    shape_type: i32,
    shp_bytes: u64,
    shx_bytes: u64,
    records: usize,
    bounds: ShpBox,
}

impl Measure {
    /// Refuses parts larger than the format's lengths and counts can say.
    fn new(plan: &Plan<'_>, shp_bytes: u64, records: usize, bounds: ShpBox) -> Result<Self> {
        let shx_bytes = SHAPEFILE_HEADER.saturating_add(records.saturating_mul(SHX_RECORD)) as u64;
        words(shp_bytes)?;
        words(shx_bytes)?;
        dbf_count(records)?;
        Ok(Self { shape_type: shape_type_code(plan.gt, plan.multi_points, plan.has), shp_bytes, shx_bytes, records, bounds })
    }

    fn shp_header(&self) -> Result<[u8; SHAPEFILE_HEADER]> {
        shp_header(self.shape_type, self.shp_bytes, self.bounds)
    }

    fn shx_header(&self) -> Result<[u8; SHAPEFILE_HEADER]> {
        shp_header(self.shape_type, self.shx_bytes, self.bounds)
    }

    /// The `.dbf`'s length, after `header`.
    fn dbf_bytes(&self, header: usize, record: usize) -> u64 {
        (header as u64).saturating_add((self.records as u64).saturating_mul(record as u64)).saturating_add(1)
    }
}

fn new_piece(fields: &[Field]) -> Piece {
    Piece {
        shp: Vec::new(),
        dbf: Vec::new(),
        records: Vec::new(),
        bounds: ShpBox::EMPTY,
        left_out: 0,
        unplaced: 0,
        placed: crate::Extent::EMPTY,
        vertices: 0,
        parts: 0,
        heightless: 0,
        too_low: 0,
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
    /// Whether the rows are converted as they are written, after the columns were sized from
    /// them as held: a row left out can change the columns, and the parts are then written again
    /// ([`Wrote::Resized`]).
    resized: bool,
    /// The datum grids' generation ([`grid_generation`]) the write's conversion began with: one
    /// that changes before the parts are put in place fails the write, as a grid that arrived
    /// converts the rows after it otherwise than those before.
    generation: Option<u64>,
}

/// What writing the parts came to.
enum Wrote {
    Done(Box<(PathWritten, Piece)>),
    /// Nothing was put in place: the rows as converted size the columns otherwise than as held,
    /// as these do.
    Resized(Sizing),
}

/// A write is refused when datum grids arrived since its conversion began: the parts would
/// describe some rows by one conversion and others by another.
fn check_grids(generation: Option<u64>) -> Result<()> {
    match generation {
        Some(generation) if grid_generation() != generation => {
            Err(DataError::Format("datum grids became available while the Shapefile was written; export it again".into()))
        }
        _ => Ok(()),
    }
}

/// Writes the rows `fill` gives to the parts staged for `target`, encoding them on at most
/// `threads` threads, and puts them in place.
fn write_parts(
    (fields, gt): (&[Field], GeometryType),
    target: &Target<'_>,
    (sized, placing): (&Sizing, &Placing<'_>),
    threads: usize,
    fill: impl FnOnce(&mut Parts<'_, '_, BufWriter<File>>) -> Result<()>,
) -> Result<Wrote> {
    let columns = sized.columns(fields);
    let header = dbf_header(&dbf_names(fields), &columns, None)?;
    let layout = DbfLayout::new(fields, &columns);
    let measured = (target.changing || target.resized).then(|| Measured::new(fields));
    let plan = Plan { fields, gt, multi_points: sized.multipoints, has: sized.has, measured, layout, placing };
    let mut counted = new_piece(fields);
    let mut resized = None;
    let written = save_shapefile(target.path, target.crs, fields, target.leaving_out, target.compare, |files| {
        // Owner-only while written, as encoding the rows takes a while.
        let (shp, shp_out) = open_staged_with(files.path("shp"), 64 << 10, true)?;
        let (shx, shx_out) = open_staged_with(files.path("shx"), 64 << 10, true)?;
        let (dbf, mut dbf_out) = open_staged_with(files.path("dbf"), 64 << 10, true)?;
        let mut outs = [shp_out, shx_out];
        // Their headers are filled in once the records are written.
        for out in &mut outs {
            out.write_all(&[0; SHAPEFILE_HEADER])?;
        }
        dbf_out.write_all(&header)?;
        let [shp_out, shx_out] = &mut outs;
        let mut parts = Parts::new(&plan, threads, [Some(shp_out), Some(shx_out), Some(&mut dbf_out)]);
        fill(&mut parts)?;
        let measure;
        (measure, counted) = parts.finish()?;
        let [mut shp_out, mut shx_out] = outs;
        for (out, header) in [(&mut shp_out, measure.shp_header()?), (&mut shx_out, measure.shx_header()?)] {
            out.seek(SeekFrom::Start(0))?;
            out.write_all(&header)?;
        }
        dbf_out.write_all(&[DBF_EOF])?;
        dbf_out.seek(SeekFrom::Start(DBF_COUNT_AT as u64))?;
        dbf_out.write_all(&dbf_count(measure.records)?)?;
        // A pass that is refused stays owner-only: checked before the parts take the
        // destination's mode. No row is converted after this.
        if plan.measured.is_some() && !counted.sized.same_layout(sized, (fields, gt)) {
            if target.resized {
                resized = Some(std::mem::replace(&mut counted.sized, Sizing::new(fields)));
                return Err(DataError::Format("the Shapefile's columns are sized again".into()));
            }
            return Err(DataError::Format("Shapefile source changed while measuring its fields and geometry; try the export again".into()));
        }
        check_grids(target.generation)?;
        for (out, part) in [shp_out, shx_out, dbf_out].into_iter().zip([&shp, &shx, &dbf]) {
            part.take_destination_mode(out.get_ref())?;
            sync_staged(out)?;
        }
        let mut staged = vec![("shp", shp), ("shx", shx), ("dbf", dbf)];
        if let Some(prj) = shapefile_prj(target.crs) {
            let (part, ()) = stage_at(files.path("prj"), 8 << 10, |out| out.write_all(prj.as_bytes()))?;
            staged.push(("prj", part));
        }
        let (cpg, ()) = stage_at(files.path("cpg"), 8 << 10, |out| out.write_all(b"UTF-8"))?;
        staged.push(("cpg", cpg));
        Ok((staged, counted.left_out))
    });
    match (written, resized) {
        (_, Some(sized)) => Ok(Wrote::Resized(sized)),
        (written, None) => Ok(Wrote::Done(Box::new((written?, counted)))),
    }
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
    // The chunks come converted to `crs` already.
    each_chunk(feed, false, ahead, &mut |chunk| sized.count_all(chunk.len(), &|i| chunk.get(i).map(Feature::as_row), layer, 1))?;
    let ahead = may_read_ahead && sized.rows >= AHEAD_ROWS;
    let target = Target { path, crs, leaving_out: true, compare: true, changing: true, resized: false, generation: None };
    let encoders = if ahead { threads - 1 } else { threads };
    let held = Placing::held();
    let wrote = write_parts(layer, &target, (&sized, &held), encoders, |parts| {
        each_chunk(feed, true, ahead, &mut |chunk| parts.write(chunk.len(), &|i| chunk.get(i).map(Feature::as_row), &|_| Ok(())))
    })?;
    // Only a target with `resized` is written again, which this one isn't.
    let Wrote::Done(done) = wrote else {
        return Err(DataError::Format("the Shapefile's columns were to be sized again, which a write from a source never asks".into()));
    };
    let (mut written, counted) = *done;
    let target = path.to_string_lossy();
    written.notes.extend(dbf_loss_notes(&ds.fields, &counted.losses.dbf, &target));
    written.notes.extend(shape_loss_notes(gt, counted.vertices, counted.parts, &target));
    written.notes.extend(heightless_note(counted.heightless, &target));
    written.notes.extend(too_low_note(counted.too_low, &target));
    let text = TextLosses { layers: vec![counted.losses.text], ends_only: true, unread: 0, vertices: 0 };
    written.notes.extend(text.notes(&ds.fields, &target));
    Ok(written)
}

/// Writes a layer in memory, each row's geometry converted to `crs` as `placing` says as it is
/// encoded, so no converted copy of the layer is made; `placing` counts what it left out. With
/// `leaving_out` (a caller that takes the notes), they begin with the values its `.dbf` can't hold.
pub(crate) fn write_dataset(
    ds: &Dataset,
    path: &Path,
    crs: Crs,
    leaving_out: bool,
    compare: bool,
    placing: &mut Placing<'_>,
) -> Result<PathWritten> {
    let (mut written, counted) = write_dataset_counted(ds, path, crs, leaving_out, compare, placing)?;
    placing.counted(counted.unplaced, counted.placed);
    if leaving_out {
        let target = path.to_string_lossy();
        let mut notes = dbf_loss_notes(&ds.fields, &counted.losses.dbf, &target);
        notes.extend(heightless_note(counted.heightless, &target));
        notes.extend(too_low_note(counted.too_low, &target));
        written.notes.splice(..0, notes);
    }
    Ok(written)
}

/// [`write_dataset`], giving what the rows came to rather than notes of it.
fn write_dataset_counted(
    ds: &Dataset,
    path: &Path,
    crs: Crs,
    leaving_out: bool,
    compare: bool,
    placing: &Placing<'_>,
) -> Result<(PathWritten, Piece)> {
    let layer = (ds.fields.as_slice(), ds.geometry_type);
    let (n, threads) = (ds.features.len(), crate::threads::max());
    let rows: Rows<'_> = &|i| ds.features.row(i);
    let generation = placing.converts().then(grid_generation);
    // Before anything converts on several threads.
    placing.meet_first_place(ds)?;
    // Sized from the rows as held, which converting changes only for a row it leaves out: of a
    // line or polygon layer (a point layer is converted first), only its columns' decimals.
    let mut sized = Sizing::new(&ds.fields);
    sized.count_all(n, rows, layer, threads)?;
    let mut resized = placing.converts();
    loop {
        crate::progress::begin(n);
        let target = Target { path, crs, leaving_out, compare, changing: false, resized, generation };
        match write_parts(layer, &target, (&sized, placing), threads, |parts| parts.write(n, rows, &crate::progress::step))? {
            Wrote::Done(done) => return Ok(*done),
            // Written again with the columns the rows as converted give, the bar from the start.
            Wrote::Resized(again) => (sized, resized) = (again, false),
        }
    }
}

/// Writes a layer in memory as a zipped Shapefile at `path`, its parts named `base` inside. Each
/// part is encoded as [`write_dataset`] encodes it, straight into its entry of the archive's staged
/// file, so neither the parts nor the archive is held in memory, and nothing else is written
/// beside it. Gives how many features it left out and, with `loss_target`, the notes of the values
/// its `.dbf` couldn't hold, naming `loss_target`.
pub(crate) fn write_zipped(
    ds: &Dataset,
    path: &Path,
    crs: Crs,
    base: &str,
    loss_target: Option<&str>,
) -> Result<(usize, Vec<crate::loss::Note>)> {
    // Refused before the layer is measured; the archive's own write checks it again as it is made.
    crate::open_guard::check(path)?;
    let (left_out, counted) = zipped_parts(ds, crs, base, &mut |entries| {
        // Owner-only while written, as encoding the parts takes a while.
        super::write_atomic_private_while_written_with(path, |out| crate::zip::write_streamed(entries, out))
    })?;
    let notes = loss_target
        .map(|target| {
            let mut notes = dbf_loss_notes(&ds.fields, &counted.losses.dbf, target);
            notes.extend(heightless_note(counted.heightless, target));
            notes.extend(too_low_note(counted.too_low, target));
            notes
        })
        .unwrap_or_default();
    Ok((left_out, notes))
}

/// The progress each part of a zipped Shapefile has counted, so a part counts its `n` rows once.
/// A part whose deflated form is no smaller is made a second time, to be stored. That pass counts
/// only the rows the first didn't reach before it stopped, so a finished export counts each row
/// once in each pass, and never more than the total it began with.
struct Credit {
    counted: std::cell::Cell<[usize; 3]>,
}

impl Credit {
    /// A step for one pass of part `k`: it hears how many rows that pass has done at a time.
    fn pass(&self, k: usize) -> impl Fn(usize) -> Result<()> + '_ {
        let done_in_pass = std::cell::Cell::new(0usize);
        move |done: usize| {
            let total = done_in_pass.get().saturating_add(done);
            done_in_pass.set(total);
            let mut counted = self.counted.get();
            let more = total.saturating_sub(counted.get(k).copied().unwrap_or(0));
            if more == 0 {
                return crate::progress::check();
            }
            if let Some(slot) = counted.get_mut(k) {
                *slot = total;
            }
            self.counted.set(counted);
            crate::progress::step(more)
        }
    }
}

/// The entries a zipped Shapefile of a layer in memory holds, each made as `zip` writes it.
type Entries<'e> = Vec<(&'e str, u64, Make<'e>)>;

/// What makes an entry: writes its bytes to the writer it is given.
type Make<'e> = crate::zip::Make<'e, DataError>;

/// Measures the rows of `ds`, as its parts' headers need their lengths and box before any record,
/// then gives `zip` the parts as entries named `base`, each written from the rows as the archive
/// takes it: the `.shp`, `.shx` and `.dbf`, then the `.prj` and `.cpg`, as they have always come.
/// The values the `.dbf` can't hold are counted only as it is written, and what is left out only as
/// the rows are measured, so each is counted once. Gives how many features were left out, and what
/// the `.dbf` counted.
fn zipped_parts(ds: &Dataset, crs: Crs, base: &str, zip: &mut dyn FnMut(Entries<'_>) -> Result<()>) -> Result<(usize, Piece)> {
    let fields = ds.fields.as_slice();
    let (n, threads) = (ds.features.len(), crate::threads::max());
    let rows: Rows<'_> = &|i| ds.features.row(i);
    // Counted four times: measured, then as each of the three parts is made from them.
    crate::progress::begin(n.saturating_mul(4));
    // A layer in another system comes converted already.
    let held = Placing::held();
    let mut sized = Sizing::new(fields);
    sized.count_all(n, rows, (fields, ds.geometry_type), threads)?;
    let columns = sized.columns(fields);
    let mut header = dbf_header(&dbf_names(fields), &columns, None)?;
    let layout = DbfLayout::new(fields, &columns);
    let plan =
        Plan { fields, gt: ds.geometry_type, multi_points: sized.multipoints, has: sized.has, measured: None, layout, placing: &held };
    // A Shapefile too large for the format, or of nothing to draw, is refused before it is written.
    let mut measuring = Parts::<dyn Write>::new(&plan, threads, [None, None, None]);
    measuring.write(n, rows, &crate::progress::step)?;
    let (measure, counted) = measuring.finish()?;
    let count = header
        .get_mut(DBF_COUNT_AT..DBF_COUNT_AT + 4)
        .ok_or_else(|| DataError::Format("the Shapefile's .dbf header was too short".into()))?;
    count.copy_from_slice(&dbf_count(measure.records)?);
    let dbf_bytes = measure.dbf_bytes(header.len(), plan.layout.record);
    u32::try_from(dbf_bytes).map_err(|_| DataError::Format("the Shapefile's .dbf is too large for a zip file".into()))?;
    // What the `.dbf` loses is counted by the pass that writes it (the last, when a part that
    // isn't made smaller by deflating is made again to be stored).
    let losses = std::cell::Cell::new(None);
    let credit = Credit { counted: std::cell::Cell::new([0; 3]) };
    let part = |k: usize, sinks: fn(&mut dyn Write) -> [Option<&mut dyn Write>; 3]| {
        let (plan, losses, credit, header) = (&plan, &losses, &credit, &header);
        move |sink: &mut dyn Write| -> Result<()> {
            match k {
                0 => sink.write_all(&measure.shp_header()?)?,
                1 => sink.write_all(&measure.shx_header()?)?,
                _ => sink.write_all(header)?,
            }
            let mut parts = Parts::new(plan, threads, sinks(sink));
            parts.write(n, rows, &credit.pass(k))?;
            if k == 2 {
                parts.dbf.as_mut().map_or(Ok(()), |dbf| dbf.write_all(&[DBF_EOF]))?;
            }
            let (made, piece) = parts.finish()?;
            if made.shp_bytes != measure.shp_bytes || made.records != measure.records {
                return Err(DataError::Format("a zipped Shapefile's part came to another length than it was measured at".into()));
            }
            if k == 2 {
                losses.set(Some(piece.losses));
            }
            Ok(())
        }
    };
    let names = ["shp", "shx", "dbf", "prj", "cpg"].map(|ext| format!("{base}.{ext}"));
    let [shp, shx, dbf, prj, cpg] = &names;
    let (shp_part, shx_part, dbf_part): (Make<'_>, Make<'_>, Make<'_>) = (
        Box::new(part(0, |sink| [Some(sink), None, None])),
        Box::new(part(1, |sink| [None, Some(sink), None])),
        Box::new(part(2, |sink| [None, None, Some(sink)])),
    );
    let mut entries: Entries<'_> =
        vec![(shp.as_str(), measure.shp_bytes, shp_part), (shx.as_str(), measure.shx_bytes, shx_part), (dbf.as_str(), dbf_bytes, dbf_part)];
    let small = |bytes: Vec<u8>| -> Make<'static> { Box::new(move |sink| Ok(sink.write_all(&bytes)?)) };
    if let Some(text) = shapefile_prj(crs) {
        entries.push((prj.as_str(), text.len() as u64, small(text.into_bytes())));
    }
    entries.push((cpg.as_str(), 5, small(b"UTF-8".to_vec())));
    zip(entries)?;
    let mut counted = counted;
    if let Some(dbf) = losses.into_inner() {
        counted.losses = dbf;
    }
    Ok((counted.left_out, counted))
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
        let multi_points = ds.features.rows().any(|f| matches!(f.geometry().as_deref(), Some(Geometry::MultiPoint(_))));
        let [mut shp, mut shx, mut dbf] = [(); 3].map(|()| std::io::Cursor::new(Vec::new()));
        let mut shapes = shapefile::ShapeWriter::with_shx(&mut shp, &mut shx);
        let mut table = super::super::shapefile_table(&names, columns, None).unwrap().build_with_dest(&mut dbf);
        for row in ds.features.rows().filter(|row| shapefile_keeps(row.geometry().as_deref(), ds.geometry_type)) {
            match &*row.geometry().unwrap() {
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
        let mut parts = [shp, shx, dbf].map(std::io::Cursor::into_inner);
        // The crate leaves a Boolean without a value blank, which GDAL reads as no: `?` is neither.
        let (mut yes, mut record) = (Vec::new(), 1);
        for column in columns {
            if column.ty == b'L' {
                yes.push(record);
            }
            record += usize::from(column.len);
        }
        for row in parts[2][33 + 32 * columns.len()..].chunks_exact_mut(record) {
            for &at in &yes {
                if row[at] == b' ' {
                    row[at] = b'?';
                }
            }
        }
        parts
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
                let target = Target {
                    path: &path,
                    crs: Crs::LonLat,
                    leaving_out: true,
                    compare: false,
                    changing: true,
                    resized: false,
                    generation: None,
                };
                let wrote = write_parts(layer, &target, (&sized, &Placing::held()), threads, |parts| {
                    parts.write(ds.features.len(), rows, &|_| Ok(()))
                });
                let Ok(Wrote::Done(done)) = wrote else { panic!("not written") };
                let (written, counted) = *done;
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
            let written = write_dataset(&ds, &path, Crs::LonLat, true, false, &mut Placing::held()).unwrap();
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
    /// named after it only inside the archive, as the archive made in memory names them, and
    /// nothing but the archive is left beside it.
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

    /// Layers of each kind of `rows` rows, a null and an undrawable shape among them.
    fn layers(rows: i32) -> Vec<Dataset> {
        let c = Coord::new;
        let square = |x: f64, s: f64| vec![c(x, 0.0), c(x, s), c(x + s, s), c(x + s, 0.0), c(x, 0.0)];
        let fields = vec![Field::new("N", FieldType::Integer), Field::new("NAME", FieldType::Text), Field::new("V", FieldType::Double)];
        let kinds: [(GeometryType, &dyn Fn(f64) -> Geometry); 4] = [
            (GeometryType::Point, &|x| Geometry::Point(c(x, x / 3.0))),
            (GeometryType::Point, &|x| Geometry::MultiPoint(vec![c(x, 1.0), c(x + 0.5, 2.0)])),
            (GeometryType::Polyline, &|x| Geometry::Line(vec![vec![c(x, 0.0), c(x + 1.0, 2.0), c(x + 3.0, 1.0)]])),
            // With a hole, and a second polygon.
            (GeometryType::Polygon, &|x| {
                let mut hole = square(x + 2.0, 4.0);
                hole.reverse();
                Geometry::Polygon(vec![vec![square(x, 8.0), hole], vec![square(x + 10.0, 1.0)]])
            }),
        ];
        kinds
            .into_iter()
            .map(|(gt, shape)| {
                let mut ds = Dataset::new("layer", gt, fields.clone());
                for i in 0..rows {
                    let geometry = match i % 97 {
                        5 => None,
                        9 => Some(Geometry::Point(c(f64::NAN, 1.0))),
                        _ => Some(shape(f64::from(i))),
                    };
                    let name = if i % 13 == 0 { Value::Null } else { Value::Text(format!("feature {i}")) };
                    ds.push(geometry, vec![Value::Int(i64::from(i)), name, Value::Float(f64::from(i) / 7.0)]);
                }
                ds
            })
            .collect()
    }

    /// A zipped Shapefile holds, in their order, the parts a Shapefile export writes, byte for
    /// byte, and is the archive made in memory, for each kind of layer; one of nothing to draw is
    /// refused as a Shapefile is, leaving nothing.
    #[test]
    fn a_zipped_shapefile_holds_the_parts_a_shapefile_export_writes() {
        let dir = tempfile::tempdir().unwrap();
        for ds in layers(3_000) {
            let (plain, zipped) = (dir.path().join("layer.shp"), dir.path().join("layer.zip"));
            let left_out = crate::io::write_path(&ds, &plain).unwrap();
            assert_eq!(crate::io::write_path(&ds, &zipped).unwrap(), left_out);
            let archive = std::fs::read(&zipped).unwrap();
            let entries = crate::zip::read(&archive).unwrap();
            let names: Vec<_> = entries.iter().map(|(name, _)| name.as_str()).collect();
            let exts = ["shp", "shx", "dbf", "prj", "cpg"].into_iter().filter(|ext| plain.with_extension(ext).exists());
            assert_eq!(names, exts.clone().map(|ext| format!("layer.{ext}")).collect::<Vec<_>>(), "{:?}", ds.geometry_type);
            for ((_, bytes), ext) in entries.iter().zip(exts) {
                assert!(*bytes == std::fs::read(plain.with_extension(ext)).unwrap(), "{:?} .{ext}", ds.geometry_type);
            }
            let (made, _) = super::super::vector_write::zipped_shapefile(&ds, Crs::LonLat, &super::super::Limit::none()).unwrap();
            assert!(archive == made, "{:?}: the archive differs from the one made in memory", ds.geometry_type);
            for ext in ["zip", "shp", "shx", "dbf", "prj", "cpg"] {
                let _ = std::fs::remove_file(dir.path().join(format!("layer.{ext}")));
            }
        }
        let empty = Dataset::new("layer", GeometryType::Point, vec![Field::new("N", FieldType::Integer)]);
        let e = crate::io::write_path(&empty, &dir.path().join("empty.zip")).unwrap_err().to_string();
        assert!(e.contains("no features to draw"), "{e}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// Looks in a folder at each check for Cancel, cancelling from the `after`th.
    struct Watch {
        folder: std::path::PathBuf,
        after: u64,
        checks: std::sync::atomic::AtomicU64,
        /// Whether a folder was ever seen in it, and the most entries seen at once.
        folders: std::sync::atomic::AtomicBool,
        most: std::sync::atomic::AtomicUsize,
        /// Whether a staged archive (a file not named `out.zip` or `plain.txt`) was seen, and
        /// whether one was open to others.
        #[cfg(unix)]
        staged: std::sync::atomic::AtomicBool,
        #[cfg(unix)]
        shared: std::sync::atomic::AtomicBool,
    }

    impl Watch {
        fn new(folder: &Path, after: u64) -> Self {
            Self {
                folder: folder.to_path_buf(),
                after,
                checks: Default::default(),
                folders: Default::default(),
                most: Default::default(),
                #[cfg(unix)]
                staged: Default::default(),
                #[cfg(unix)]
                shared: Default::default(),
            }
        }
    }

    impl crate::progress::Probe for Watch {
        fn cancelled(&self) -> bool {
            use std::sync::atomic::Ordering::Relaxed;
            let entries: Vec<_> = std::fs::read_dir(&self.folder).unwrap().flatten().collect();
            if entries.iter().any(|e| e.file_type().is_ok_and(|t| t.is_dir())) {
                self.folders.store(true, Relaxed);
            }
            self.most.fetch_max(entries.len(), Relaxed);
            #[cfg(unix)]
            for entry in entries.iter().filter(|e| e.file_name() != "out.zip" && e.file_name() != "plain.txt") {
                self.staged.store(true, Relaxed);
                if entry.metadata().is_ok_and(|m| std::os::unix::fs::PermissionsExt::mode(&m.permissions()) & 0o077 != 0) {
                    self.shared.store(true, Relaxed);
                }
            }
            self.checks.fetch_add(1, Relaxed) >= self.after
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }

    /// A zipped export writes nothing beside its archive but the archive's own staged file, never
    /// a folder, so a destination that takes files but not folders takes it. Cancelled at each
    /// check in turn, or failing as it is put in place, it leaves the destination as it was and
    /// nothing else.
    #[test]
    fn a_zipped_export_cancelled_or_failing_leaves_the_destination_as_it_was() {
        use std::sync::atomic::Ordering::Relaxed;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("out.zip");
        let ds = layers(300).swap_remove(3);
        let (made, _) = super::super::vector_write::zipped_shapefile(&ds, Crs::LonLat, &super::super::Limit::none()).unwrap();
        let mut after = 0;
        loop {
            std::fs::write(&path, b"before").unwrap();
            let watch = std::sync::Arc::new(Watch::new(dir.path(), after));
            let written = {
                let _probe = crate::progress::install(Some(watch.clone()));
                crate::io::write_path(&ds, &path)
            };
            assert!(!watch.folders.load(Relaxed), "a folder was made beside the archive");
            assert!(watch.most.load(Relaxed) <= 2, "more than the archive's staged file beside it");
            let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert_eq!(left, ["out.zip"], "after {after} checks");
            match written {
                Ok(_) => {
                    assert!(std::fs::read(&path).unwrap() == made);
                    break;
                }
                Err(e) => {
                    assert!(matches!(e, DataError::Cancelled), "after {after} checks: {e}");
                    assert_eq!(std::fs::read(&path).unwrap(), b"before", "after {after} checks");
                }
            }
            after += 1;
            assert!(after < 5_000, "the export never finished");
        }
        assert!(after > 10, "only {after} checks");
        // A destination that can't be replaced (a folder of that name) fails the write, after the
        // archive is made, and is left as it was, with nothing beside it.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        std::fs::write(path.join("kept"), b"x").unwrap();
        assert!(crate::io::write_path(&ds, &path).is_err());
        let left: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name()).collect();
        assert_eq!(left, ["out.zip"]);
        assert_eq!(std::fs::read(path.join("kept")).unwrap(), b"x");
    }

    /// The archive is owner-only while it is written, a new one or a replacement, and once in
    /// place has the mode a plain write gives it: the umask's for a new file, the replaced file's
    /// otherwise.
    #[cfg(unix)]
    #[test]
    fn a_zipped_export_is_owner_only_while_written_and_keeps_its_mode() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::Ordering::Relaxed;
        let dir = tempfile::tempdir().unwrap();
        let ds = layers(300).swap_remove(0);
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let plain = dir.path().join("plain.txt");
        crate::io::write_atomic(&plain, b"x").unwrap();
        let path = dir.path().join("out.zip");
        for replaced in [None, Some(0o640)] {
            if let Some(m) = replaced {
                std::fs::set_permissions(&path, std::fs::Permissions::from_mode(m)).unwrap();
            }
            let watch = std::sync::Arc::new(Watch::new(dir.path(), u64::MAX));
            {
                let _probe = crate::progress::install(Some(watch.clone()));
                crate::io::write_path(&ds, &path).unwrap();
            }
            assert!(watch.staged.load(Relaxed), "the staged archive was never seen");
            assert!(!watch.shared.load(Relaxed), "the staged archive was open to others");
            assert_eq!(mode(&path), replaced.unwrap_or_else(|| mode(&plain)), "{replaced:?}");
        }
    }

    /// A zipped export whose destination was swapped for a link into a protected folder after the
    /// export began is refused before anything is written there: the protected folder is
    /// read-only here, so writing in it would fail with another error.
    #[cfg(unix)]
    #[test]
    fn a_zipped_export_swapped_into_a_protected_folder_writes_nothing_there() {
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

    /// Even when a part aborts mid-deflate and is made a second time to be stored, progress
    /// advances to the declared total without double-counting.
    #[test]
    fn a_zipped_export_with_a_stored_part_advances_progress_to_its_total() {
        use std::sync::atomic::{AtomicU64, Ordering::Relaxed};
        struct Tally {
            total: AtomicU64,
            advanced: AtomicU64,
        }
        impl crate::progress::Probe for Tally {
            fn cancelled(&self) -> bool {
                false
            }
            fn begin(&self, total: u64) {
                self.total.store(total, Relaxed);
            }
            fn advance(&self, done: u64) {
                self.advanced.fetch_add(done, Relaxed);
            }
        }
        struct FailAfter(usize);
        impl Write for FailAfter {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                if self.0 == 0 {
                    return Err(std::io::Error::other("simulated deflate overflow"));
                }
                let take = buf.len().min(self.0);
                self.0 -= take;
                Ok(take)
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        // Lines long enough that the rows span two batches: eight in the first, four in the next.
        const ROWS: usize = 12;
        const VERTICES: usize = 60_000;
        let record = 8 + 44 + 4 + 16 * VERTICES;
        let mut ds = Dataset::new("layer", GeometryType::Polyline, vec![Field::new("N", FieldType::Integer)]);
        for i in 0..ROWS {
            let line = (0..VERTICES).map(|v| Coord::new(v as f64, i as f64)).collect();
            ds.push(Some(Geometry::Line(vec![line])), vec![Value::Int(i as i64)]);
        }
        let tally = std::sync::Arc::new(Tally { total: AtomicU64::new(0), advanced: AtomicU64::new(0) });
        let _probe = crate::progress::install(Some(tally.clone()));
        zipped_parts(&ds, Crs::LonLat, "layer", &mut |entries| {
            for (i, (_, _, mut make)) in entries.into_iter().enumerate() {
                if i == 0 {
                    // The first pass stops in the second batch (as Deflating::larger does), after
                    // the first batch's rows are counted.
                    let mut short = FailAfter(SHAPEFILE_HEADER + 9 * record);
                    assert!(make(&mut short).is_err());
                    assert_eq!(tally.advanced.load(Relaxed), (ROWS + 8) as u64);
                }
                // The pass that stores it (as Storing does) runs to the end, counting only the rest.
                make(&mut std::io::sink())?;
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(tally.total.load(Relaxed), 4 * ROWS as u64);
        assert_eq!(tally.advanced.load(Relaxed), 4 * ROWS as u64);
    }
}
