//! Shapefiles read in place: a large `.shp` with its `.shx`, `.dbf`, `.prj` and `.cpg`, a view at a time.
//!
//! Opening builds or reuses a disk-backed R-tree and record directory. Queries use a bounded
//! SQLite page cache, then read matching shapes and `.dbf` rows by their offsets.
//! Smaller Shapefiles are still read whole by `io::read_path`,
//! so they can be edited.
//!
//! The files are hostile input: record lengths, part and point counts are checked against the
//! bytes there, and a record that doesn't parse is skipped and counted.

use std::fs::File;
use std::io::{BufReader, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicU8;
use std::sync::atomic::Ordering::Relaxed;

mod cache;
mod index;
pub(crate) mod unpack;

pub use cache::{Emptied, empty_index_cache};
#[doc(hidden)]
pub use cache::{use_temporary_index_dir, with_index_dir};
pub use unpack::{UNPACK_ABOVE, cleanup_abandoned};

#[cfg(test)]
use super::shp_decode::with_values_from;
use super::shp_decode::{
    MAX_PARTS, Table, bad, le_f64, le_i32, parse_shape, parse_shape_checked, read_table, record_infinite_zm, values_workspace, with_values,
};
use super::{Batch, FeatureSource, Reproject, Request, SourceInfo, clamp_limit};
#[cfg(test)]
use crate::{Coord, Field, FieldType, Geometry, Shape};
use crate::{DataError, Feature, GeometryType, Result, Value};
use rustgis_geom::Extent;

/// The number of records a Shapefile holds, from the size of its `.shx` (without reading it).
pub fn record_count(path: &Path) -> Option<u64> {
    let len = std::fs::metadata(crate::sidecar::Sidecars::shapefile(path).existing("shx")?).ok()?.len();
    Some(len.checked_sub(100)? / 8)
}

/// Where a record's content is in the `.shp`, and how long it is.
#[derive(Clone, Copy)]
struct Place {
    offset: u32,
    len: u32,
}

/// The archive a Shapefile read in place was unpacked from ([`ShpSource::open_unpacked`]), and the
/// private folder it was unpacked into.
struct ZipOrigin {
    path: PathBuf,
    stamp: Option<Stamp>,
    /// The archive as it was read, recorded as each read's input in place of the unpacked files.
    fingerprints: std::sync::Arc<Vec<crate::provenance::Fingerprint>>,
    /// Kept for as long as the source is, then removed with what it holds.
    _workspace: std::sync::Arc<unpack::UnpackWorkspace>,
}

/// Where a Shapefile unpacked from an archive keeps its index, and whether the archive held a
/// `.cst` beside it ([`ShpSource::open_at`]).
struct Unpacked {
    index: PathBuf,
    has_cst: bool,
}

/// A Shapefile read in place.
pub struct ShpSource {
    info: SourceInfo,
    shp: PathBuf,
    dbf: PathBuf,
    index: index::Index,
    table: Table,
    encoding: crate::dbf::DbfEncoding,
    reproject: Reproject,
    /// Whether every record's stored box holds its shape, as reads by area take the boxes on
    /// trust: [`BOXES_UNKNOWN`] until a whole read has looked, then [`BOXES_HOLD`] or
    /// [`BOXES_DONT`].
    boxes: AtomicU8,
    /// The `.shx` read with it, which orders the records, when there is one.
    shx: Option<PathBuf>,
    /// Every spelling of the `.shx`, in the order a reader takes them
    /// ([`crate::sidecar::Sidecars::spellings_in_order`]).
    shx_spellings: Vec<PathBuf>,
    /// The `.shp`'s, the `.dbf`'s and the `.shx`'s versions as opened
    /// ([`FeatureSource::same_as_opened`]).
    stamps: [Option<Stamp>; 3],
    /// The guard it was opened under, checked again at each read ([`crate::open_guard::Kept`]).
    guard: crate::open_guard::Kept,
    /// The archive it was unpacked from, if it was. After `index`, so the index's connection
    /// closes before the folder holding it is removed.
    zip_origin: Option<ZipOrigin>,
}

/// What a file's metadata says of its version ([`FeatureSource::same_as_opened`]): its size and
/// modification time and, on Unix, its identity and change time, which a write of the same size
/// within the clock's step still moves. `None` without a modification time: then no copy of what
/// was read is trusted.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct Stamp {
    len: u64,
    modified: std::time::SystemTime,
    #[cfg(unix)]
    identity_and_change: (u64, u64, i64, i64),
}

/// The refusal of a whole read of the Shapefile at `shp` whose files changed while it was read.
pub(crate) fn changed_while_read(shp: &Path) -> DataError {
    DataError::Format(format!(
        "{}: the Shapefile changed on disk while it was read, so it wasn't read whole; try again once nothing is writing to it",
        shp.display()
    ))
}

/// Refuses a whole read of the Shapefile at `shp` (its layer named `name`) before it is opened,
/// when its `.shx` lists more shapes than the whole-read budget holds rows for: opening builds its
/// spatial index, on disk and as large as the shapes are many, which the read would then refuse
/// anyway ([`super::materialize`]). One without a `.shx` that can be followed gives no count to go
/// by, and is left to the read.
pub fn refuse_whole_read_before_open(shp: &Path, name: &str) -> Result<()> {
    use std::io::Read as _;
    let crate::sidecar::ShxFound::File(at) = crate::sidecar::shx_at(shp)? else { return Ok(()) };
    let Ok(mut file) = crate::sidecar::open_shx(&at)? else { return Ok(()) };
    let Ok(size) = file.metadata().map(|m| m.len()) else { return Ok(()) };
    let mut header = [0u8; 100];
    if file.read_exact(&mut header).is_err() {
        return Ok(());
    }
    match crate::sidecar::shx_records(&header, size) {
        Ok(shapes) => super::refuse_rows_before_open(name, u64::from(shapes)),
        Err(_) => Ok(()),
    }
}

impl Stamp {
    pub(crate) fn of(path: &Path) -> Option<Stamp> {
        Self::of_metadata(&std::fs::metadata(path).ok()?)
    }

    /// The version of the file a handle has open, whatever its path names now.
    pub(crate) fn of_metadata(m: &std::fs::Metadata) -> Option<Stamp> {
        #[cfg(unix)]
        use std::os::unix::fs::MetadataExt;
        Some(Stamp {
            len: m.len(),
            modified: m.modified().ok()?,
            #[cfg(unix)]
            identity_and_change: (m.dev(), m.ino(), m.ctime(), m.ctime_nsec()),
        })
    }
}

/// Not yet looked at ([`ShpSource::boxes`]).
const BOXES_UNKNOWN: u8 = 0;
/// Every stored box holds its shape.
const BOXES_HOLD: u8 = 1;
/// Some stored box misses part of its shape: reads by area leave that shape out.
const BOXES_DONT: u8 = 2;

/// Whether `b`, a stored box as [`record_box`] gives it (rounded outward to f32, as the index
/// keeps it), holds `e`: a box that held the shape still does once rounded outward.
fn holds(b: [f32; 4], e: &Extent) -> bool {
    let [x0, y0, x1, y1] = b.map(f64::from);
    x0 <= e.min_x && y0 <= e.min_y && x1 >= e.max_x && y1 >= e.max_y
}

/// Bytes read ahead from the files: shapes and rows near each other in a read share a fill.
const BUFFER: usize = 1 << 20;

/// The largest record read: one past it is skipped rather than given a buffer that size, since a
/// record's length is only checked against the file's, which can be gigabytes (#1055).
const MAX_RECORD: u64 = crate::io::BYTES_FLOOR;

impl ShpSource {
    /// Opens `path` (the `.shp`) with the `.dbf` and optional `.prj` and `.cpg` beside it.
    pub fn open_path(path: &Path, name: &str) -> Result<ShpSource> {
        Self::open_path_in(path, name, None)
    }

    /// Opens a Shapefile with an optional source CRS replacing its `.prj`. The spatial index
    /// stays in native coordinates; requests and results use the chosen CRS for conversion.
    pub fn open_path_in(path: &Path, name: &str, crs: Option<crate::raster::Crs>) -> Result<ShpSource> {
        Self::open_path_with_encoding(path, name, crs, None)
    }

    /// Opens a linked Shapefile with optional CRS and dBASE encoding overrides.
    pub fn open_path_with_encoding(
        path: &Path,
        name: &str,
        crs: Option<crate::raster::Crs>,
        override_name: Option<&str>,
    ) -> Result<ShpSource> {
        Self::open_at(path, name, crs, override_name, None)
    }

    /// Opens the Shapefile `member` of the archive at `zip_path` in place,
    /// unpacking it once into a private folder ([`crate::io::open_zip_shapefile_member_in_place`]),
    /// with optional CRS and dBASE encoding overrides.
    pub fn open_zip_member(
        zip_path: &Path,
        member: &str,
        crs: Option<crate::raster::Crs>,
        override_name: Option<&str>,
    ) -> Result<ShpSource> {
        crate::io::open_zip_shapefile_member_in_place(zip_path, member, crs, override_name)
    }

    /// Opens a Shapefile unpacked into `workspace` from the archive at `zip_path`: the archive is
    /// what the open guard checks, what each read records as its input, and what a change is looked
    /// for in. The unpacked files' reads aren't recorded ([`crate::provenance::without`]).
    #[expect(clippy::too_many_arguments, reason = "the archive's origin and the Shapefile's overrides")]
    pub(crate) fn open_unpacked(
        workspace: std::sync::Arc<unpack::UnpackWorkspace>,
        zip_path: &Path,
        zip_stamp: Option<Stamp>,
        zip_fingerprints: Vec<crate::provenance::Fingerprint>,
        has_cst: bool,
        name: &str,
        crs: Option<crate::raster::Crs>,
        override_name: Option<&str>,
    ) -> Result<ShpSource> {
        crate::open_guard::check(zip_path)?;
        crate::provenance::record(zip_fingerprints.iter().cloned());
        let unpacked = Unpacked { index: workspace.path().join("index.sqlite"), has_cst };
        let shp = workspace.path().join("layer.shp");
        let mut source = crate::provenance::without(|| Self::open_at(&shp, name, crs, override_name, Some(&unpacked)))?;
        source.zip_origin = Some(ZipOrigin {
            path: zip_path.to_path_buf(),
            stamp: zip_stamp,
            fingerprints: std::sync::Arc::new(zip_fingerprints),
            _workspace: workspace,
        });
        Ok(source)
    }

    /// [`ShpSource::open_path_with_encoding`], of one `unpacked` from an archive when given.
    fn open_at(
        path: &Path,
        name: &str,
        crs: Option<crate::raster::Crs>,
        override_name: Option<&str>,
        unpacked: Option<&Unpacked>,
    ) -> Result<ShpSource> {
        if let Some(c) = crs {
            c.transformer().map_err(DataError::Format)?;
        }
        let files = crate::sidecar::Sidecars::shapefile(path);
        let dbf = files.path("dbf");
        if !dbf.is_file() {
            return Err(bad(format!("{} is missing", dbf.display())));
        }
        // Taken before anything is read, so a file written while it opens is seen as changed.
        let shx = crate::sidecar::shx_entry(&files);
        let shx_spellings = files.spellings_in_order("shx");
        let stamps = [Stamp::of(path), Stamp::of(&dbf), shx.as_deref().and_then(Stamp::of)];
        let mut notes = crate::loss::Notes::new();
        let file = crate::provenance::open(&dbf)?;
        let len = file.metadata()?.len();
        let table = read_table(BufReader::new(file), len)?;
        // An encoding given for the `.dbf` replaces its `.cpg`, which is then not read.
        let cpg = if override_name.is_none() {
            let cpg = crate::dbf::read_cpg_at(files.existing("cpg").or(files.unreadable("cpg")), table.ldid, &mut notes)?;
            let has_cst = || unpacked.map_or_else(|| crate::dbf::has_cst(path), |u| u.has_cst);
            crate::dbf::unused_cst(cpg.as_deref(), table.ldid, has_cst, &mut notes);
            cpg
        } else {
            None
        };
        notes.extend(files.other_shp_note());
        notes.extend(files.duplicates_read_note(|ext| match ext {
            "cpg" => override_name.is_none(),
            "prj" => crs.is_none(),
            "shx" => true,
            _ => true,
        }));
        let encoding = match override_name {
            Some(label) => crate::dbf::DbfEncoding::parse(label)?,
            None => crate::dbf::encoding(cpg.as_deref(), table.ldid, &mut notes),
        };
        let shp_len = std::fs::metadata(path)?.len();
        if shp_len > u64::from(u32::MAX) {
            return Err(bad("the .shp is larger than the format's 4 GB"));
        }
        let mut f = BufReader::with_capacity(BUFFER, crate::provenance::open(path)?);
        let mut header = [0u8; 100];
        f.read_exact(&mut header).map_err(|_| bad("the .shp header is cut short"))?;
        if be_i32(&header, 0) != Some(9994) {
            return Err(bad("not a .shp file"));
        }
        if let Some(note) = crate::io::shp_header_length_note(&header, shp_len, false) {
            notes.push(note);
        }
        let shape_type = le_i32(&header, 32).unwrap_or(0);
        let geometry_type = match shape_type {
            1 | 11 | 21 | 8 | 18 | 28 => GeometryType::Point,
            3 | 13 | 23 => GeometryType::Polyline,
            5 | 15 | 25 => GeometryType::Polygon,
            _ => GeometryType::None,
        };
        let native = Extent::new(
            le_f64(&header, 36).unwrap_or(0.0),
            le_f64(&header, 44).unwrap_or(0.0),
            le_f64(&header, 52).unwrap_or(0.0),
            le_f64(&header, 60).unwrap_or(0.0),
        );
        drop(f);
        let index = match unpacked {
            Some(u) => index::Index::open_in_workspace(path, shp_len, &u.index, &mut notes)?,
            None => index::Index::open(path, shp_len, &mut notes)?,
        };
        if table.rows != index.count {
            let matched = if index.by_shx {
                format!("the .shx lists {} shapes and the .dbf {} rows; rows are matched by the .shx's order", index.count, table.rows)
            } else {
                format!("the .shp holds {} shapes and the .dbf {} rows; rows are matched by position", index.count, table.rows)
            };
            // Rows past the last shape aren't read; shapes past the last row are kept without
            // attributes.
            notes.push(if table.rows > index.count {
                let left = table.rows - index.count;
                crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedFeature,
                    format!("{matched}: the {left} row(s) past the last shape are left out"),
                )
            } else {
                let bare = index.count - table.rows;
                crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedValue,
                    format!("{matched}: the {bare} shape(s) past the last row have no attributes"),
                )
            });
        }
        let prj = if crs.is_none() { files.existing("prj").map(crate::raster::read_prj_file).transpose()?.flatten() } else { None };
        // A system given or in a `.prj` (even one that can't be used, said on its own) isn't one
        // RustGIS assumed, as for a Shapefile read whole.
        let declared = crs.is_some() || prj.is_some();
        let reproject = match crs {
            Some(c) => Reproject::from_crs(c, &mut notes),
            None => shp_reproject(prj.as_deref(), &mut notes)?,
        };
        // The records' own boxes frame the layer, as the index holds them (rounded outward to f32);
        // with none (no records, or every shape null, empty or not a number) it has no extent,
        // never the 0, 0, 0, 0 a header often holds then (Null Island). The header's box, exact,
        // stands for them when it is their box (the specification's minimum bounding rectangle);
        // one that isn't is set aside: said when it misses a shape or isn't a box (a corner that
        // isn't a number, #1985, or stale after records were added), not when it only holds more
        // (editors that only grow it, or junk) or is 0, 0, 0, 0 (no box kept).
        let header = native;
        // A box at all: its corners numbers, in order.
        let a_box = [header.min_x, header.min_y, header.max_x, header.max_y].iter().all(|v| v.is_finite()) && !header.is_empty();
        // 0, 0, 0, 0: what writers put when they keep no box, not a box that's wrong; set aside
        // without a word.
        let zero = [header.min_x, header.min_y, header.max_x, header.max_y].iter().all(|v| *v == 0.0);
        let native = index.bounds.map(|[x0, y0, x1, y1]| {
            // Rounded outward as the records' boxes are, the header is theirs on every side: so a
            // header written exactly always passes, whatever its size, as does one off by less
            // than one f32 step (a meter or two at UTM and Web Mercator northings).
            let [h0, h1, h2, h3] = [f32_down(header.min_x), f32_down(header.min_y), f32_up(header.max_x), f32_up(header.max_y)];
            if a_box && h0 == x0 && h1 == y0 && h2 == x1 && h3 == y1 {
                return header;
            }
            // Larger than the shapes but holding them (left so by editors that only grow it, or
            // junk): the shapes' box, with nothing to say. One that misses a shape, or isn't a box,
            // is said.
            if !zero && !(a_box && h0 <= x0 && h1 <= y0 && h2 >= x1 && h3 >= y1) {
                notes.push(
                    "the .shp header's bounding box doesn't hold its shapes, or isn't a box: the layer's extent is taken from the shapes",
                );
            }
            Extent::new(f64::from(x0), f64::from(y0), f64::from(x1), f64::from(y1))
        });
        // Records, every shape null or empty, under a header that says otherwise (a box, or one
        // that isn't, such as a corner that isn't a number; not the 0, 0, 0, 0 such a file usually
        // holds): said, as the layer has no extent. A file of no records loses nothing by it;
        // shapes there but without a usable box are said below instead.
        if native.is_none() && index.count > 0 && index.unboxed == 0 && !zero {
            notes.push("the .shp has no shapes to frame: its header's box isn't used, and the layer has no extent");
        }
        // Records with no usable box, neither stored nor from their own points (a coordinate that
        // isn't a number or past f32's range, or a record that can't be read; a backwards stored
        // box over good points is framed by the points instead) are left out of the extent and of
        // every read by area (the R-tree and the scan alike): said, with how many, and when
        // nothing else frames the layer, so.
        if index.unboxed > 0 {
            let none = if native.is_none() { ", so the layer has no extent" } else { "" };
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedFeature,
                format!(
                    "{} shape(s) have no usable bounding box (a coordinate that isn't a number or is out of range, a record that can't be read, or a shape RustGIS doesn't read, such as a multipatch): they're left out of the layer's extent and of reads by area{none}",
                    index.unboxed
                ),
            ));
        }
        let extent = native.map_or(Extent::EMPTY, |n| reproject.extent_to_lonlat(&n));
        if reproject.is_lonlat() && extent.beyond_lonlat() {
            let text = "coordinates are not longitude/latitude; RustGIS reads them as WGS 84 and they may draw out of place";
            notes.push(if declared {
                crate::loss::Note::plain(text)
            } else {
                crate::loss::Note::loss(crate::loss::LossCode::AssumedCrs, text)
            });
        }
        let fields = table.fields(&encoding, &mut notes);
        let info = SourceInfo {
            name: name.to_string(),
            format: "Shapefile",
            geometry_type,
            fields,
            extent,
            count: Some(index.count),
            // A system the .prj defines, as one given, by its PROJ definition, so the layer keeps it
            // (`SourceInfo::coordinate_system`) as a whole read does.
            crs: reproject.crs.definition_text(),
            indexed: index.indexed(),
            notes,
            zm_dropped: false,
            crs_block: reproject.vertical(),
        };
        // Points too: each record's own type is read, whatever the header says.
        let boxes = AtomicU8::new(BOXES_UNKNOWN);
        let guard = crate::open_guard::Kept::now();
        Ok(ShpSource {
            info,
            shp: path.to_path_buf(),
            dbf,
            shx,
            shx_spellings,
            index,
            table,
            encoding,
            reproject,
            boxes,
            stamps,
            guard,
            zip_origin: None,
        })
    }

    /// The private folder it was unpacked into, if it was.
    #[cfg(test)]
    pub(crate) fn workspace_dir(&self) -> Option<&Path> {
        self.zip_origin.as_ref().map(|z| z._workspace.path())
    }

    /// The `.shp` and `.dbf` opened for a read, after the open guard checks them; for one unpacked
    /// from an archive, the archive checked and recorded as the read's input instead.
    fn open_cursors(&self) -> Result<(Cursor, Cursor)> {
        let Some(zip) = &self.zip_origin else {
            self.guard.check(&self.shp)?;
            self.guard.check(&self.dbf)?;
            return Ok((Cursor::open(&self.shp)?, Cursor::open(&self.dbf)?));
        };
        self.guard.check(&zip.path)?;
        crate::provenance::record(zip.fingerprints.iter().cloned());
        crate::provenance::without(|| Ok((Cursor::open(&self.shp)?, Cursor::open(&self.dbf)?)))
    }
}

/// How a request narrows a read of the file ([`ShpSource::narrowing`]), the same for a sampled
/// read and a visit in chunks.
struct Narrowing {
    /// The request's box in the file's own system, when it is one (a box in another system is
    /// read as if absent).
    own: Option<Extent>,
    /// A box over the whole plane in its own system with no extent beside it, which narrows
    /// nothing: every record, those without a box too, as a whole read.
    everywhere: bool,
    /// A read of an area, in longitude/latitude or in the file's own system, which holds no
    /// shape without geometry.
    by_area: bool,
}

impl ShpSource {
    fn narrowing(&self, req: &Request) -> Narrowing {
        let own = self.reproject.own_box(req);
        let everywhere = req.extent.is_none() && own == Some(super::whole_plane());
        Narrowing { own, everywhere, by_area: req.extent.is_some() || (own.is_some() && !everywhere) }
    }

    /// A complete visit of a request's records, or of those numbered `numbered` (from 0, given
    /// in any order and each visited once, in record order), parsed and given a chunk at a time
    /// ([`FeatureSource::visit_request_chunks`], [`FeatureSource::visit_ids_chunks`]). Only a
    /// whole read looks at the stored boxes.
    fn visit_with(
        &self,
        req: &Request,
        numbered: Option<&[u32]>,
        fields: Option<&[usize]>,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>,
    ) -> Result<Batch> {
        let mut chunks = super::chunk_memory::Chunker::new(bytes, visit)?;
        let result = self.visit_rows(req, numbered, fields, None, &mut |feature, _| chunks.push(feature))?;
        chunks.flush()?;
        Ok(self.finish_visit(result))
    }

    fn visit_rows(
        &self,
        req: &Request,
        numbered: Option<&[u32]>,
        fields: Option<&[usize]>,
        check_workspace: Option<&dyn Fn(usize) -> Result<()>>,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Result<(Batch, Option<u8>)> {
        let encoding = self.encoding.decoder();
        let req = *req;
        let capped = req.limit != usize::MAX;
        let Narrowing { own, everywhere, by_area } = self.narrowing(&req);
        let extent = self.reproject.request_box(&req).filter(|_| !everywhere);
        if extent.is_some_and(|e| e.is_empty()) {
            return Ok((Batch { complete: true, ..Batch::default() }, None));
        }
        // Rounded outward, as the index keeps the records' boxes, so a box reaching the extent by
        // less than an f32 step is still found.
        let bounds = extent.map(|e| [f32_down(e.min_x), f32_down(e.min_y), f32_up(e.max_x), f32_up(e.max_y)]);
        // As in `read`, an extent the file's system couldn't bound (#1925) visits every record.
        let late = req.extent.is_some() && bounds.is_none();
        // A whole read looks at whether the stored boxes hold their shapes, once.
        let checking =
            numbered.is_none() && req.extent.is_none() && (own.is_none() || everywhere) && self.boxes.load(Relaxed) == BOXES_UNKNOWN;
        let mut missed = false;
        // A record a whole read couldn't read this time had its box left unchecked: the check
        // waits for a read that reads them all.
        let mut unchecked = false;
        let block = crate::memory::allocation_block;
        let index_bytes = check_workspace.map_or(0, |_| self.index.whole_read_workspace());
        let fixed = |shp, dbf| block(shp).saturating_add(block(dbf)).saturating_add(block(self.table.row_len)).saturating_add(index_bytes);
        if let Some(check) = check_workspace {
            check(fixed(BUFFER, BUFFER))?;
        }
        let _guard = self.guard.enter();
        let (mut shp, mut dbf) = self.open_cursors()?;
        let buffered = fixed(shp.f.capacity(), dbf.f.capacity());
        let mut buf = Vec::new();
        let mut row = vec![0u8; self.table.row_len];
        let counter_bytes = |n: usize| block(n.saturating_mul(size_of::<usize>()));
        let (mut skipped, mut unread_dates, mut null_text, mut boxed_off, mut not_utf8) = (0, Vec::new(), Vec::new(), 0u64, Vec::new());
        let mut infinite_zm = 0u64;
        let mut nonfinite = Vec::new();
        let mut rounded_dates = Vec::new();
        let mut deleted = 0usize;
        // Shapes whose coordinates aren't numbers given without geometry, and of them those under
        // a box the index takes.
        let (mut kept_no_number, mut kept_boxed) = (0usize, 0usize);
        // The same directory, ordering, extent rules and read-only scan fallback as sampled
        // reads, with no interaction row cap. The index visits records without materializing
        // their directory or the complete feature collection in memory.
        // Every record number fits u32 (a Shapefile's index holds fewer).
        crate::progress::begin(self.info.count.and_then(|n| usize::try_from(n).ok()).unwrap_or(0));
        let mut each = |i: u32, place: Place| -> Result<()> {
            crate::progress::step(1)?;
            // A shape whose coordinates aren't numbers: whether its stored box is one the index takes.
            let mut no_number: Option<bool> = None;
            if u64::from(place.len) > MAX_RECORD {
                skipped += 1;
                return Ok(());
            }
            let len = place.len as usize;
            if let Some(check) = check_workspace
                && len > buf.capacity()
            {
                let counters =
                    [unread_dates.capacity(), null_text.capacity(), not_utf8.capacity(), nonfinite.capacity(), rounded_dates.capacity()];
                let before =
                    counters.iter().fold(buffered.saturating_add(block(buf.capacity())), |n, &cap| n.saturating_add(counter_bytes(cap)));
                check(before.saturating_add(block(len)))?;
                buf.try_reserve_exact(len - buf.len()).map_err(|_| bad("not enough memory for a shape record"))?;
            }
            buf.resize(len, 0);
            if shp.read_at(u64::from(place.offset), &mut buf).is_err() {
                skipped += 1;
                unchecked = true;
                return Ok(());
            }
            let shape = |bytes: usize| {
                if let Some(check) = check_workspace {
                    let counters = [
                        unread_dates.capacity(),
                        null_text.capacity(),
                        not_utf8.capacity(),
                        nonfinite.capacity(),
                        rounded_dates.capacity(),
                    ];
                    let held = counters
                        .iter()
                        .fold(buffered.saturating_add(block(buf.capacity())), |n, &cap| n.saturating_add(counter_bytes(cap)));
                    check(held.saturating_add(bytes))?;
                }
                Ok(())
            };
            let mut has_infinite_zm = false;
            let geometry = match parse_shape_checked(&buf, MAX_PARTS, check_workspace.is_some().then_some(&shape))? {
                // A coordinate that isn't a number (NaN or infinite) has no place: the record keeps
                // its attributes without its geometry, as a whole read keeps it (#1985, #2032
                // C2f), and is counted as the read gives it, or leaves it out of an area. One under
                // a stored box the index takes ([`index::usable`]) is said with it, as the index
                // framed it by that box; a backwards one it can't frame, and counts as unboxed.
                Ok(Some(g)) if !g.is_finite() => {
                    let Ok(inf) = record_infinite_zm(&buf) else {
                        skipped += 1;
                        return Ok(());
                    };
                    has_infinite_zm = inf;
                    no_number = Some(index::usable(record_box(&buf, u64::from(place.len))));
                    None
                }
                Ok(Some(g)) => {
                    // A box the index took as stored (one in order) that misses part of the shape.
                    if checking && !missed {
                        let stored = record_box(&buf, u64::from(place.len));
                        missed = index::usable(stored) && !holds(stored, &g.extent());
                    }
                    match self.reproject.place(g, &req) {
                        Some(placed) => Some(placed),
                        None => {
                            skipped += 1;
                            return Ok(());
                        }
                    }
                }
                Ok(None) => None,
                Err(()) => {
                    skipped += 1;
                    return Ok(());
                }
            };
            // As in `read`, the shape itself is checked: a read by area, its box in the file's own
            // system included, gives no rows without a shape.
            if geometry.as_ref().map_or(by_area, |g| !g.inside) {
                boxed_off += u64::from(no_number == Some(true));
                return Ok(());
            }
            // Its places are kept in the file's order, so each vertex keeps its height and measure.
            if check_workspace.is_some()
                && let Some(p) = &geometry
            {
                shape(
                    crate::columns::CellBytes::heap_bytes(&p.geometry, &crate::memory::allocation_block)
                        .saturating_add(values_workspace(&buf)),
                )?;
            }
            let geometry = match geometry {
                Some(p) => match with_values(p.geometry, &buf)? {
                    Ok((shape, inf)) => {
                        has_infinite_zm = inf;
                        Some(shape)
                    }
                    Err(()) => {
                        skipped += 1;
                        return Ok(());
                    }
                },
                None => None,
            };
            let attrs = if u64::from(i) < self.table.rows {
                let at = self.table.header_len + u64::from(i) * self.table.row_len as u64;
                if dbf.read_at(at, &mut row).is_err() {
                    skipped += 1;
                    return Ok(());
                }
                // A deleted row: its shape is left out too, and counted.
                if row.first() == Some(&b'*') {
                    deleted += 1;
                    return Ok(());
                }
                self.table.values(
                    &row,
                    fields,
                    &encoding,
                    &self.encoding,
                    &mut unread_dates,
                    &mut null_text,
                    &mut not_utf8,
                    &mut nonfinite,
                    &mut rounded_dates,
                )
            } else {
                vec![Value::Null; self.table.values_width(fields)]
            };
            infinite_zm += u64::from(has_infinite_zm);
            kept_no_number += usize::from(no_number.is_some());
            kept_boxed += usize::from(no_number == Some(true));
            // For a whole materialization these buffers are live during column growth.
            let reader_bytes = if check_workspace.is_some() {
                buffered
                    .saturating_add(block(buf.capacity()))
                    .saturating_add(counter_bytes(unread_dates.capacity()))
                    .saturating_add(counter_bytes(null_text.capacity()))
                    .saturating_add(counter_bytes(not_utf8.capacity()))
                    .saturating_add(counter_bytes(nonfinite.capacity()))
                    .saturating_add(counter_bytes(rounded_dates.capacity()))
            } else {
                0
            };
            visit(Feature::with_shape(u64::from(i) + 1, geometry, attrs), reader_bytes)
        };
        let (matched, complete) = match numbered {
            Some(numbers) => self.index.visit_numbered(numbers, &mut each)?,
            None if capped && !late => self.index.visit_sampled(bounds, req.limit, &mut each)?,
            None => self.index.visit_complete(bounds, &mut each)?,
        };
        let boxes = (checking && complete && (missed || !unchecked)).then_some(if missed { BOXES_DONT } else { BOXES_HOLD });
        Ok((
            Batch {
                features: Vec::new(),
                matched,
                complete,
                skipped,
                unread_dates,
                rounded_dates,
                null_text,
                notes: infinite_zm_note(infinite_zm)
                    .into_iter()
                    .chain(boxed_off_note(boxed_off, !complete, late))
                    .chain(kept_no_number_note(kept_no_number, kept_boxed, !complete))
                    .chain(deleted_note(deleted, !complete).map(crate::loss::Note::from))
                    .chain(nonfinite_note(&self.info.fields, &nonfinite, !complete))
                    .collect(),
                not_utf8,
                every_row: None,
            },
            boxes,
        ))
    }

    fn finish_visit(&self, (batch, boxes): (Batch, Option<u8>)) -> Batch {
        if let Some(boxes) = boxes {
            self.boxes.store(boxes, Relaxed);
        }
        batch
    }
}

impl FeatureSource for ShpSource {
    fn info(&self) -> &SourceInfo {
        &self.info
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

    /// The code page its text is read in.
    fn text_encoding(&self) -> &'static str {
        self.encoding.name()
    }

    /// Samples indexed records, falling back to geometry matches when the native view is refused.
    /// The fallback counts records and checks Cancel before reading each one.
    fn read(&self, req: &Request) -> Result<Batch> {
        let encoding = self.encoding.decoder();
        let limit = clamp_limit(req.limit);
        let extent = self.reproject.request_box(req);
        // Keep indexed zero-limit counts; a refused view has no cheap candidate count.
        if limit == 0 && req.extent.is_some() && extent.is_none() {
            return Err(super::unbounded_count());
        }
        if extent.is_some_and(|e| e.is_empty()) {
            return Ok(Batch { complete: super::stride(0, limit) == 1, ..Batch::default() });
        }
        let bounds = extent.map(|e| [e.min_x as f32, e.min_y as f32, e.max_x as f32, e.max_y as f32]);
        let _guard = self.guard.enter();
        let (mut shp, mut dbf) = self.open_cursors()?;
        let mut buf = Vec::new();
        let mut row = vec![0u8; self.table.row_len];
        let mut features = Vec::new();
        let (mut skipped, mut boxed_off) = (0, 0u64);
        // What the features lost: those of a sample once it is final, as it may leave some out again.
        let mut lost = super::Lost::default();
        let mut deleted = 0usize;
        // Shapes whose coordinates aren't numbers given without geometry, and of them those under
        // a box the index takes.
        let (mut kept_no_number, mut kept_boxed) = (0usize, 0usize);
        // An extent the file's system couldn't bound (#1925) has no boxes for the index to sample
        // by: every record is visited, tested, and the matches sampled as they come.
        let late = req.extent.is_some() && bounds.is_none();
        let mut sample = super::Sampler::new(limit);
        let Narrowing { everywhere, by_area, .. } = self.narrowing(req);
        if late {
            crate::progress::begin(self.info.count.and_then(|n| usize::try_from(n).ok()).unwrap_or(0));
        }
        let mut each = |i: u32, place: Place| {
            if late {
                crate::progress::step(1)?;
            }
            // A shape whose coordinates aren't numbers: whether its stored box is one the index takes.
            let mut no_number: Option<bool> = None;
            if u64::from(place.len) > MAX_RECORD {
                skipped += 1;
                return Ok(());
            }
            buf.resize(place.len as usize, 0);
            if shp.read_at(u64::from(place.offset), &mut buf).is_err() {
                skipped += 1;
                return Ok(());
            }
            let mut has_infinite_zm = false;
            let geometry = match parse_shape(&buf) {
                // A coordinate that isn't a number (NaN or infinite) has no place: the record keeps
                // its attributes without its geometry, as a whole read keeps it (#1985, #2032
                // C2f), and is counted as the read gives it, or leaves it out of an area. One under
                // a stored box the index takes ([`index::usable`]) is said with it, as the index
                // framed it by that box; a backwards one it can't frame, and counts as unboxed.
                Ok(Some(g)) if !g.is_finite() => {
                    let Ok(inf) = record_infinite_zm(&buf) else {
                        skipped += 1;
                        return Ok(());
                    };
                    has_infinite_zm = inf;
                    no_number = Some(index::usable(record_box(&buf, u64::from(place.len))));
                    None
                }
                Ok(Some(g)) => match self.reproject.place(g, req) {
                    Some(placed) => Some(placed),
                    None => {
                        skipped += 1;
                        return Ok(());
                    }
                },
                Ok(None) => None,
                Err(()) => {
                    skipped += 1;
                    return Ok(());
                }
            };
            // The index's boxes are rounded outward to f32, so it can match a shape just outside. A
            // shape without geometry doesn't match an extent, bounded natively or not.
            if geometry.as_ref().map_or(by_area, |g| !g.inside) {
                boxed_off += u64::from(no_number == Some(true));
                return Ok(());
            }
            // Its places are kept in the file's order, so each vertex keeps its height and measure.
            let geometry = match geometry {
                Some(p) => match with_values(p.geometry, &buf)? {
                    Ok((shape, inf)) => {
                        has_infinite_zm = inf;
                        Some(shape)
                    }
                    Err(()) => {
                        skipped += 1;
                        return Ok(());
                    }
                },
                None => None,
            };
            let mut own = super::Lost::default();
            let attrs = if u64::from(i) < self.table.rows {
                let at = self.table.header_len + u64::from(i) * self.table.row_len as u64;
                if dbf.read_at(at, &mut row).is_err() {
                    skipped += 1;
                    return Ok(());
                }
                // A deleted row: its shape is left out too, and counted.
                if row.first() == Some(&b'*') {
                    deleted += 1;
                    return Ok(());
                }
                if late && !sample.wants() {
                    return Ok(());
                }
                self.table.values(
                    &row,
                    None,
                    &encoding,
                    &self.encoding,
                    &mut own.unread_dates,
                    &mut own.null_text,
                    &mut own.not_utf8,
                    &mut own.nonfinite,
                    &mut own.rounded_dates,
                )
            } else {
                if late && !sample.wants() {
                    return Ok(());
                }
                vec![Value::Null; self.table.values_width(None)]
            };
            own.geometry(super::GeometryLost { infinite: has_infinite_zm, ..Default::default() });
            let f = Feature::with_shape(u64::from(i) + 1, geometry, attrs);
            // A late read is one by area, which gives no feature without geometry.
            if late {
                sample.keep((f, own.of_feature()))
            } else {
                lost.add(&own);
                kept_no_number += usize::from(no_number.is_some());
                kept_boxed += usize::from(no_number == Some(true));
                features.push(f)
            }
            Ok(())
        };
        let (matched, complete) = if late {
            self.index.visit_complete(None, &mut each)?;
            let counts = (sample.seen(), sample.complete());
            (features, lost) = sample.features();
            counts
        } else {
            // A box over the whole plane narrows nothing: every record, those without a usable
            // box too, as `visit_with` reads them.
            self.index.visit(bounds.filter(|_| !everywhere), limit, &mut each)?
        };
        let mut out = Batch {
            features,
            matched,
            complete,
            skipped,
            // A sampled read visits only some of the matches, so its count is of those; a late one
            // visits the whole layer, so its count is of the layer.
            notes: boxed_off_note(boxed_off, !late && !complete, late)
                .into_iter()
                .chain(kept_no_number_note(kept_no_number, kept_boxed, !late && !complete))
                .chain(deleted_note(deleted, !late && !complete).map(crate::loss::Note::from))
                // The values a late read decodes are of the records its sample keeps (geometry checks
                // aside), so its count is of a sample whenever the sample isn't the whole layer.
                .chain(nonfinite_note(&self.info.fields, &lost.nonfinite, !complete))
                .collect(),
            ..Batch::default()
        };
        lost.say(&mut out);
        Ok(out)
    }
    fn streams_chunks(&self) -> bool {
        true
    }
    /// Once a whole read has found every stored box holding its shape, and the index placed every
    /// record (those without a usable box are left out of reads by area, said when the file is
    /// opened). Until then, and for a file whose boxes miss their shapes, reads by area may leave
    /// shapes out.
    fn finds_all_by_area(&self) -> bool {
        self.index.unboxed == 0 && self.boxes.load(Relaxed) == BOXES_HOLD
    }
    /// Both files opened as a read opens them, so one gone gives a read's error, then their
    /// versions ([`Stamp`]) compared with those at opening, the `.shx`'s too.
    fn same_as_opened(&self) -> Result<bool> {
        let _guard = self.guard.enter();
        // Unpacked from an archive: the archive as it was, and the unpacked files, which nothing
        // else writes, still there as they were.
        if let Some(zip) = &self.zip_origin {
            self.guard.check(&zip.path)?;
            drop(crate::provenance::open(&zip.path)?);
            let now = [Stamp::of(&self.shp), Stamp::of(&self.dbf), self.shx.as_deref().and_then(Stamp::of)];
            let [shp, dbf, _] = &self.stamps;
            return Ok(zip.stamp.is_some() && Stamp::of(&zip.path) == zip.stamp && shp.is_some() && dbf.is_some() && now == self.stamps);
        }
        self.guard.check(&self.shp)?;
        self.guard.check(&self.dbf)?;
        drop(crate::provenance::open(&self.shp)?);
        drop(crate::provenance::open(&self.dbf)?);
        // The `.shx` found at opening, and each spelling a reader would take before it, in the
        // reader's own order, looked at by name (at most eight): this runs for each drawn layer
        // on each frame, where listing the folder would cost a read of all of it. Any a reader
        // would now take instead ([`crate::sidecar::shx_entry`]) is a change.
        let spellings = || self.shx_spellings.iter();
        let shx = match &self.shx {
            Some(shx) => {
                self.guard.check(shx)?;
                let usable = std::fs::metadata(shx).is_ok_and(|m| m.is_file());
                // A file now under a spelling taken first, or under any when this one is no file.
                let taken_first =
                    spellings().take_while(|p| !usable || *p != shx).any(|p| p != shx && p.is_file() && !crate::sidecar::same_file(p, shx));
                !taken_first
                    && match (std::fs::symlink_metadata(shx), &self.stamps[2], Stamp::of(shx)) {
                        (Err(_), _, _) => false,
                        (Ok(_), Some(was), Some(now)) => *was == now,
                        // No usable `.shx` (a link to nothing, say), as at opening: it still isn't.
                        // One there without a version is no more trusted than a `.shp` without one.
                        (Ok(_), None, None) => !usable,
                        (Ok(_), _, _) => false,
                    }
            }
            // None at opening: one come since, under any spelling a reader takes.
            None => !spellings().any(|p| p.symlink_metadata().is_ok()),
        };
        let [shp, dbf, _] = &self.stamps;
        Ok(shp.is_some() && dbf.is_some() && shx && Stamp::of(&self.shp) == *shp && Stamp::of(&self.dbf) == *dbf)
    }
    /// Visits located shapes in a spatial request; geometry-less rows belong only to whole reads.
    /// Counts scanned records and checks Cancel before filtering them.
    fn visit_chunks(&self, extent: Option<Extent>, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        self.visit_request_chunks(&Request { extent, limit: usize::MAX, own: None }, bytes, visit)
    }
    fn visit_whole_rows(
        &self,
        check_workspace: &dyn Fn(usize) -> Result<()>,
        visit: &mut dyn FnMut(Feature, usize) -> Result<()>,
    ) -> Option<Result<Batch>> {
        // A .shp or .dbf replaced while its rows are read would mix two files: refused rather
        // than kept. Compared where the system gives versions; without them it is read as before.
        let now = || [Stamp::of(&self.shp), Stamp::of(&self.dbf)];
        let before = now();
        let read = self
            .visit_rows(&Request { extent: None, limit: usize::MAX, own: None }, None, None, Some(check_workspace), visit)
            .and_then(|batch| {
                if before.iter().all(Option::is_some) && now() != before {
                    return Err(changed_while_read(&self.shp));
                }
                Ok(batch)
            });
        Some(read.map(|result| self.finish_visit(result)))
    }
    /// As [`FeatureSource::visit_chunks`], narrowed by the request's box in the file's own system
    /// when it gives one ([`Request::own`]), and each shape's own box tested against it.
    fn visit_request_chunks(&self, req: &Request, bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        self.visit_with(&Request { limit: usize::MAX, ..*req }, None, None, bytes, visit)
    }
    fn walks_own_box(&self) -> bool {
        true
    }
    fn visits_ids(&self) -> bool {
        true
    }
    /// The records whose features have these ids (record numbers from 1), in record order.
    fn visit_ids_chunks(&self, ids: &[u64], bytes: usize, visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>) -> Result<Batch> {
        self.visit_draw_chunks(super::DrawRows::Ids(ids), None, bytes, visit)
    }

    fn count_draw_candidates(&self, req: &Request) -> Result<Option<u64>> {
        // Preserve the complete traversal's outward rounding, including a shape that
        // reaches the view by less than an f32 step.
        let Some(e) = self.reproject.request_box(req).filter(|_| self.index.indexed()) else { return Ok(None) };
        let bounds = [f32_down(e.min_x), f32_down(e.min_y), f32_up(e.max_x), f32_up(e.max_y)];
        self.index.visit_sampled(Some(bounds), 0, |_, _| Ok(())).map(|(matched, _)| Some(matched))
    }

    fn visit_draw_chunks(
        &self,
        rows: super::DrawRows<'_>,
        fields: Option<&[usize]>,
        bytes: usize,
        visit: &mut dyn FnMut(Vec<Feature>) -> Result<()>,
    ) -> Result<Batch> {
        match rows {
            super::DrawRows::Whole => self.visit_with(&Request { extent: None, limit: usize::MAX, own: None }, None, fields, bytes, visit),
            super::DrawRows::Request(req) => self.visit_with(&Request { limit: usize::MAX, ..*req }, None, fields, bytes, visit),
            super::DrawRows::Sample(req) => self.visit_with(req, None, fields, bytes, visit),
            super::DrawRows::Ids(ids) => {
                let numbers: Vec<u32> = ids.iter().filter_map(|id| id.checked_sub(1).and_then(|n| u32::try_from(n).ok())).collect();
                self.visit_with(&Request { extent: None, limit: usize::MAX, own: None }, Some(&numbers), fields, bytes, visit)
            }
        }
    }
}

/// Says how many shapes with a coordinate that isn't a number a read by area left out (a shape
/// without geometry is in no area) while their stored box is one the index takes (finite and in
/// order, [`index::usable`]): [`record_box`] doesn't read the points, so the layer's extent and
/// its index still take in those boxes, and the area seemed to hold them. A read that gives them
/// says them with [`kept_no_number_note`]. A backwards stored box over such a point isn't counted
/// here: the index can't frame it from the points, so it's left out of the extent and counted with
/// the shapes that have no usable box. A `sampled` read visited only some of the matches, so its
/// count is of the shapes it read, not of the layer. A `late` read (an area the layer's system
/// couldn't bound, #1925) visited every record and can't place a NaN shape's stored box in the
/// area, so its count is of the whole layer, and says so.
fn boxed_off_note(n: u64, sampled: bool, late: bool) -> Vec<crate::loss::Note> {
    if n == 0 {
        return Vec::new();
    }
    let what = if sampled {
        format!("{n} of the shapes read (a sample of the layer, which may hold more)")
    } else if late {
        format!("{n} shape(s) in the layer (a count of the whole layer, as the area couldn't be placed in its coordinates)")
    } else {
        format!("{n} shape(s)")
    };
    vec![crate::loss::Note::loss(
        crate::loss::LossCode::DroppedFeature,
        format!(
            "{what} have a coordinate that isn't a number under a bounding box that is one: they have no geometry, so the read leaves them out, but the layer's extent and its index still take in their stored boxes"
        ),
    )]
}

/// Says that `n` shapes read had an infinite height or measure ([`crate::loss::Notes::count_infinite_zm`]).
fn infinite_zm_note(n: u64) -> crate::loss::Notes {
    let mut notes = crate::loss::Notes::new();
    notes.count_infinite_zm(n);
    notes
}

/// Says how many shapes with a coordinate that isn't a number a read gave without geometry,
/// keeping their attributes, in the words a whole read says it with
/// ([`crate::io`]'s Shapefile reader), and of them how many lie under a stored box the index
/// takes (`boxed`, [`boxed_off_note`]); of those read when the read is `sampled`.
fn kept_no_number_note(n: usize, boxed: usize, sampled: bool) -> Option<crate::loss::Note> {
    let what = match n {
        0 => return None,
        n if sampled => format!("{n} of the shapes read (a sample of the layer, which may hold more)"),
        n => format!("{n} shape(s)"),
    };
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedGeometry,
        format!(
            "{what} have a coordinate that isn't a number (NaN or infinite): their features are kept without geometry{}",
            match boxed {
                0 => String::new(),
                b if b == n => ", but the layer's extent and its index still take in their stored boxes".to_string(),
                b => format!(", but the layer's extent and its index still take in the stored boxes of {b} of them"),
            }
        ),
    ))
}

/// The numbers in the `.dbf` that aren't finite, read as empty ([`crate::io::nonfinite_note`]); a
/// `sampled` read counts only the records it read, and says so, as [`deleted_note`] does.
fn nonfinite_note(fields: &[crate::Field], counts: &[usize], sampled: bool) -> Option<crate::loss::Note> {
    let note = crate::io::nonfinite_note(fields, counts)?;
    Some(if sampled { note.map_text(|t| format!("in the records read (a sample of the layer, which may hold more), {t}")) } else { note })
}

/// The note for `n` records marked deleted in the `.dbf`, left out with their shapes; of those
/// read when the read is `sampled`.
fn deleted_note(n: usize, sampled: bool) -> Option<String> {
    if sampled && n > 0 {
        return Some(format!(
            "{n} of the records read (a sample of the layer, which may hold more) are marked deleted in the .dbf: they're left out, with their shapes"
        ));
    }
    crate::io::deleted_records_text(n, true)
}

/// A file read at offsets, through a buffer that a nearby offset reuses.
struct Cursor {
    f: BufReader<File>,
    pos: u64,
}

impl Cursor {
    fn open(path: &Path) -> Result<Cursor> {
        Ok(Cursor { f: BufReader::with_capacity(BUFFER, crate::provenance::open(path)?), pos: 0 })
    }

    fn read_at(&mut self, at: u64, buf: &mut [u8]) -> std::io::Result<()> {
        if at != self.pos {
            // Ahead and near: within the buffer, or worth reading through.
            match i64::try_from(at.wrapping_sub(self.pos)) {
                Ok(d) if at > self.pos && d < BUFFER as i64 => self.f.seek_relative(d)?,
                _ => {
                    self.f.seek(SeekFrom::Start(at))?;
                }
            }
        }
        let r = self.f.read_exact(buf);
        // After a failure, where the file is is unknown: seek next time.
        self.pos = if r.is_ok() { at + buf.len() as u64 } else { u64::MAX };
        r
    }
}

fn be_i32(b: &[u8], at: usize) -> Option<i32> {
    Some(i32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// A record's box from the start of its content (shape type, then a point or a box), rounded
/// outward to `f32`. NaN for a null or empty shape, which has nothing to frame, so no extent meets
/// it; infinite for a record whose box isn't one (a coordinate that isn't a number or past `f32`'s
/// range, an unknown shape type, or a record too short for what it says), so it is counted where
/// it's left out ([`index::Index::unboxed`]). A backwards box is given as stored, finite but out of
/// order, for the index to put right from its points where they read ([`index::scan_boxed`]).
/// `len` is the record's content length as its header gives it: one too short for the points its
/// counts say, or a line or polygon whose parts' starts don't fit its points ([`parse_shape`]'s
/// rules, so a record it won't read frames nothing), isn't a box. `c` holds a line's or polygon's
/// whole array of parts' starts where the record has room for it.
///
/// The points themselves aren't read: a line, polygon or multipoint with a stored box in order over
/// a point that isn't a number keeps that box here, though a read leaves the shape out, counts it
/// and says so ([`boxed_off_note`]). A backwards one stays backwards, as the index can't frame it
/// from points that don't read, so it's counted as having no usable box instead. Telling it apart here would mean reading every record's points to
/// build the index, for files (#1985's) with such shapes by the thousand.
fn record_box(c: &[u8], len: u64) -> [f32; 4] {
    const NONE: [f32; 4] = [f32::NAN; 4];
    const NOT_A_BOX: [f32; 4] = [f32::INFINITY, f32::INFINITY, f32::NEG_INFINITY, f32::NEG_INFINITY];
    let b = match le_i32(c, 0) {
        Some(0) => return NONE,
        Some(1 | 11 | 21) => match (le_f64(c, 4), le_f64(c, 12)) {
            (Some(x), Some(y)) if len >= 20 => [x, y, x, y],
            _ => return NOT_A_BOX,
        },
        // A multipatch, which the reader doesn't read, frames nothing it draws: counted.
        Some(t @ (3 | 5 | 8 | 13 | 15 | 18 | 23 | 25 | 28)) => {
            // The counts follow the box: a multipoint's points at 36, else the parts at 36 and
            // the points at 40. A record too short to hold them, or the parts' starts and points
            // they count (as a read needs), or a count below 0, can't be read; one that reads but
            // has no points, or no parts (an empty geometry some writers give a 0, 0, 0, 0 box),
            // has nothing to frame.
            let (parts, points) = if matches!(t, 8 | 18 | 28) { (Some(1), le_i32(c, 36)) } else { (le_i32(c, 36), le_i32(c, 40)) };
            let (Some(parts), Some(points)) = (parts, points) else { return NOT_A_BOX };
            if parts < 0 || points < 0 {
                return NOT_A_BOX;
            }
            let (parts, points) = (parts.unsigned_abs(), points.unsigned_abs());
            let need =
                if matches!(t, 8 | 18 | 28) { 40 + 16 * u64::from(points) } else { 44 + 4 * u64::from(parts) + 16 * u64::from(points) };
            if parts as usize > MAX_PARTS || points as usize > MAX_PARTS || len < need {
                return NOT_A_BOX;
            }
            // Each part runs from its start to the next one's (the last to the end of the points):
            // a start below 0, past the next, or past the points can't be read.
            if !matches!(t, 8 | 18 | 28) {
                let start = |p: u32| le_i32(c, 44 + 4 * p as usize).and_then(|s| u32::try_from(s).ok());
                for p in 0..parts {
                    let end = if p + 1 < parts { start(p + 1) } else { Some(points) };
                    match (start(p), end) {
                        (Some(s), Some(e)) if s <= e && e <= points => {}
                        _ => return NOT_A_BOX,
                    }
                }
                // Starts in order, the last part running to the end of the points: every part is
                // empty when the first starts there, and the shape reads as empty, framing nothing
                // whatever its stored box.
                if parts > 0 && start(0) == Some(points) {
                    return NONE;
                }
            }
            if parts == 0 || points == 0 {
                return NONE;
            }
            match (le_f64(c, 4), le_f64(c, 12), le_f64(c, 20), le_f64(c, 28)) {
                (Some(x0), Some(y0), Some(x1), Some(y1)) => [x0, y0, x1, y1],
                _ => return NOT_A_BOX,
            }
        }
        _ => return NOT_A_BOX,
    };
    if b.iter().any(|v| !v.is_finite()) {
        return NOT_A_BOX;
    }
    // Past f32's range, a corner rounds to an infinity: not a box either, and counted so.
    // A backwards side is rounded the other way (its min up, its max down), so it stays backwards
    // even when the two are less than an f32 step apart, for the index to frame from the points;
    // rounded outward, it could come out in order and be taken as a box.
    let side = |lo: f64, hi: f64| if lo > hi { (f32_up(lo), f32_down(hi)) } else { (f32_down(lo), f32_up(hi)) };
    let ((x0, x1), (y0, y1)) = (side(b[0], b[2]), side(b[1], b[3]));
    [x0, y0, x1, y1]
}

/// The nearest f32 at or below `v`, as the index rounds a box's low corner.
fn f32_down(v: f64) -> f32 {
    let f = v as f32;
    if f64::from(f) > v { f.next_down() } else { f }
}

/// The nearest f32 at or above `v`, as the index rounds a box's high corner.
fn f32_up(v: f64) -> f32 {
    let f = v as f32;
    if f64::from(f) < v { f.next_up() } else { f }
}

/// The coordinate system in a `.prj`, with what couldn't be understood said in the notes. Another
/// body's system that can't be read is an error, as when the file is read whole.
fn shp_reproject(prj: Option<&str>, notes: &mut crate::loss::Notes) -> Result<Reproject> {
    use crate::raster::planetary;
    let mut vertical = None;
    let crs = match prj.map(|p| (p, crate::raster::wkt::read_wkt_noted(p))) {
        None => crate::raster::Crs::LonLat,
        Some((p, Ok((c, said)))) => {
            let mut said = crate::loss::Notes::from(said);
            vertical = crate::raster::wkt::vertical_recorded(p, Some(c), &mut said);
            for n in said {
                notes.push(n.prefixed("the .prj file"));
            }
            c
        }
        Some((p, Err(e))) => {
            if let Some(refused) = planetary::refused_wkt(p, &e) {
                return Err(DataError::Format(format!("the .prj file: {refused}")));
            }
            notes.push(crate::loss::Note::loss(
                crate::loss::LossCode::AssumedCrs,
                format!("the .prj file: {e}; coordinates are read as longitude/latitude"),
            ));
            // Its vertical system may still be read.
            let mut said: crate::loss::Notes = crate::raster::wkt::vertical_note(p).into_iter().collect();
            vertical = crate::raster::wkt::vertical_recorded(p, None, &mut said);
            vertical = crate::raster::heights::recordable(vertical, None, &mut said);
            for n in said {
                notes.push(n.prefixed("the .prj file"));
            }
            crate::raster::Crs::LonLat
        }
    };
    Ok(Reproject::from_crs(crs, notes).with_vertical(vertical, notes))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod zm_tests;

#[cfg(test)]
pub(super) fn with_test_cache<T>(root: PathBuf, run: impl FnOnce() -> T) -> T {
    cache::with_index_dir(root.clone(), || {
        let result = run();
        if root.exists() {
            assert_eq!(cache::maintain(&root, 0).unwrap().remaining_bytes, 0);
        }
        result
    })
}
