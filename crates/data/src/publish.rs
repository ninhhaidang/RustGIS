//! Writing a layer kept in the project back over the source it was read from (#1385), so that
//! the file shows its edits and keeps everything else it held.
//!
//! A Shapefile can't change one row in place: the whole file is written again. That is only
//! safe when nothing but the edits changes, so [`shapefile`] proves it before it touches the
//! file, and refuses, saying why, when it can't:
//!
//! 1. The file is as it was when the layer was read ([`FileSync::changed`]): a change made since
//!    would be overwritten. And it reads now as the layer was read: rows that weren't edited are
//!    written as the file holds them, not as an older read held them.
//! 2. The file as it was read, written again the same way, holds what the file holds: the same
//!    shapes (with their heights and measures, none left out), the same columns and the same values,
//!    compared as the `.dbf` holds them, not as read: the column descriptors byte for byte, and
//!    text cells too but for the padding after them (text a read trims, a code page's
//!    characters); numbers by value (`003.50` is `3.5`, `-0` is `0`), logicals by meaning (`Y`,
//!    `1` and `T` are one true, `N`, `0` and `F` one false) and a zero date as a blank one.
//!    Whatever a read and write of the file loses shows here, before the edits.
//! 3. The layer, written, reads back as the layer: every value and shape the edits made fits.
//!
//! A shape that wasn't edited is written with the coordinates the file holds, not converted to
//! longitude/latitude and back, so a projected file's shapes stay as they were to the bit.
//!
//! Only then are the new parts written beside the old ones, checked again against the bytes
//! meant, and renamed into place, the `.shp` last; any failure puts the old parts back
//! ([`crate::io::place_shapefile`]). The file keeps its code page, column widths, decimals,
//! `.prj` and `.cpg` where the edits allow; sidecars RustGIS doesn't write (`.shp.xml`) are left.

use crate::dbf::{Column, RawTable};
use crate::io::DbfStyle;
use crate::raster::Crs;
use crate::sidecar::Sidecars;
use crate::sync::{FileSync, Synced};
use crate::{DataError, Dataset, FieldType, Geometry, GeometryType, Result, Value, ValueRef};
use std::path::{Path, PathBuf};

mod geoparquet;
mod json;
#[cfg(test)]
mod other_programs;
#[cfg(test)]
mod zm_tests;
pub use geoparquet::{geoparquet, geoparquet_known};
pub use json::{geojson, geojson_known};

/// How far an edited shape may read back from where the layer has it, relative to the size of its
/// coordinates, in a file in another system than longitude/latitude: the layer's shape is
/// projected to the file's system and read back through the inverse, which isn't exact to the
/// last bit (a few parts in 10¹³ measured, in a state plane system in feet). One part in 10¹¹ is
/// a tenth of a millimetre at ten thousand kilometres; anything more is refused.
const PROJECTED_TOLERANCE: f64 = 1e-11;

/// A layer written back to its source: the files and rows as written, to record as the new sync
/// point. `read` holds the rows in file order, with any format normalization (such as Shapefile
/// empty text reading as null or date-times as text); the engine preserves layer feature ids.
/// `notes` describes field changes, projection round-off and other format-specific effects.
pub struct Published {
    pub files: FileSync,
    pub read: Dataset,
    /// Digest of `read`, computed before placement so cancellation cannot interrupt completion.
    pub rows: u64,
    /// Its [`crate::sync::native_digest`] when it is held in a system of its own
    /// ([`crate::sync::Synced::native`]).
    pub native: Option<u64>,
    pub features: usize,
    pub notes: crate::loss::Notes,
}

/// A refusal: nothing was written.
fn refused(path: &Path, why: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("{}: {why}; nothing was written", path.display()))
}

/// Placement replaces a directory entry, so following a linked part while reading is unsafe.
fn refuse_link(source: &Path, part: &Path) -> Result<()> {
    match std::fs::symlink_metadata(part) {
        Ok(m) if m.file_type().is_symlink() => Err(refused(
            source,
            format!(
                "{} is a symbolic link; add the actual source files instead so publishing keeps the link and its target unchanged",
                part.display()
            ),
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e.into()),
    }
}

/// A publisher's lock, released before its descriptor closes so duplicates inherited during
/// process creation cannot extend its lifetime.
struct SourceLock(std::fs::File);

impl Drop for SourceLock {
    /// Unlock the shared file description, including any duplicate descriptors.
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// Holds an exclusive OS lock on a persistent sidecar through publication. The sidecar is
/// never unlinked: deleting it could let a third process lock a different inode while another
/// still holds the old one. Dropping the guard explicitly unlocks before closing its handle;
/// contention refuses immediately. This coordinates RustGIS publishers, not other programs.
fn source_lock(path: &Path) -> Result<SourceLock> {
    refuse_link(path, path)?;
    let target = path.canonicalize()?;
    let mut name = std::ffi::OsString::from(".");
    name.push(target.file_name().ok_or_else(|| refused(path, "it has no file name"))?);
    name.push(".rustgis-lock");
    let lock_path = target.with_file_name(name);
    if std::fs::symlink_metadata(&lock_path).is_ok_and(|m| !m.file_type().is_file()) {
        return Err(refused(path, format!("{} isn't a regular lock file", lock_path.display())));
    }
    // The empty sidecar contains no source data. Accounts sharing the directory need read/write
    // access regardless of source groups, ACLs or a private umask: NFS exclusive locks require a
    // writable handle, so a new one is made 0o666.
    let file = crate::io::open_lock_file(&lock_path, true, 0o666)
        .map_err(|e| refused(path, format!("couldn't open {}: {e}", lock_path.display())))?;
    file.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => refused(path, "another RustGIS publisher holds this source; try again after it finishes"),
        std::fs::TryLockError::Error(e) => refused(path, format!("couldn't lock {}: {e}", lock_path.display())),
    })?;
    Ok(SourceLock(file))
}

/// A Shapefile's parts as they are, read into memory, with its `.cpg`'s path. Where each part
/// is written back is where it was found ([`Sidecars::path`]).
struct Original {
    shp: Vec<u8>,
    shx: Option<Vec<u8>>,
    dbf: Vec<u8>,
    prj: Option<Vec<u8>>,
    cpg: Option<(PathBuf, Vec<u8>)>,
}

/// Reads an original file at `p`, `None` when absent. The caller supplies format-specific size advice.
/// Anything there but a regular file (a folder, a named pipe) is an error, never opened for
/// reading ([`crate::dbf::open_regular_file`]).
fn read_part(p: &Path, size_error: fn(&str, u64) -> String) -> Result<Option<Vec<u8>>> {
    use std::io::Read;
    let file = match crate::dbf::open_regular_file(p) {
        Ok(Some(file)) => file,
        Ok(None) => return Err(refused(p, "not a regular file")),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    let max = crate::io::max_bytes();
    let too_large = || DataError::Format(size_error(&p.to_string_lossy(), max));
    let len = file.metadata()?.len();
    if len > max {
        return Err(too_large());
    }
    let mut bytes = Vec::new();
    let capacity = usize::try_from(len).map_err(|_| too_large())?;
    bytes.try_reserve_exact(capacity).map_err(|e| std::io::Error::new(std::io::ErrorKind::OutOfMemory, e))?;
    file.take(max.saturating_add(1)).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max {
        return Err(too_large());
    }
    Ok(Some(bytes))
}

/// Whether the file at `path` holds exactly `bytes`: a staged part checked against what was meant
/// to be written, read a block at a time rather than whole, Cancel looked at between blocks.
fn holds(path: &Path, bytes: &[u8]) -> Result<bool> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut block = vec![0; 1 << 20];
    let mut rest = bytes;
    loop {
        crate::progress::check()?;
        let n = loop {
            match file.read(&mut block) {
                Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
                read => break read?,
            }
        };
        let Some(read) = block.get(..n) else { return Ok(false) };
        if n == 0 {
            return Ok(rest.is_empty());
        }
        let Some((expected, after)) = rest.split_at_checked(n) else { return Ok(false) };
        if read != expected {
            return Ok(false);
        }
        rest = after;
    }
}

impl Original {
    /// Reads the parts of the Shapefile `files` found: its `.shp` and `.dbf` must be there; its
    /// `.shx`, `.prj` and `.cpg` may be.
    fn read(files: &Sidecars) -> Result<Original> {
        let path = files.file();
        let read = |part: &Path| read_part(part, crate::io::shapefile_size_error);
        let missing = |ext: &str| refused(path, format!("its .{ext} isn't there"));
        let shp = read(path)?.ok_or_else(|| missing("shp"))?;
        let dbf = read(&files.path("dbf"))?.ok_or_else(|| missing("dbf"))?;
        // Its `.shx` as every reader takes it. A reader reads past one it can't follow, pairing
        // shapes and rows in file order, but publishing would write a new `.shx` over it: refused,
        // before anything is written. A folder or a link there is refused before this is read.
        let found = crate::sidecar::shx_kind(crate::sidecar::shx_entry(files))?;
        if let crate::sidecar::ShxFound::File(at) = &found {
            crate::io::check_size_with(at, crate::io::shapefile_too_large)?;
        }
        let shx = crate::io::shx_whole(found)?.map_err(|why| {
            refused(path, format!("its .shx {why}, and publishing would write a new one over it; export the layer to a new Shapefile instead, or repair or delete the .shx"))
        })?;
        let prj = read(&files.path("prj"))?;
        let cpg_path = files.path("cpg");
        let cpg = read(&cpg_path)?.map(|bytes| (cpg_path, bytes));
        Ok(Original { shp, shx, dbf, prj, cpg })
    }

    /// Reads the original parts directly from borrowed slices without cloning `.shp`/`.shx`/`.dbf`.
    fn read_as(&self, name: &str, crs: Option<Crs>, override_name: Option<&str>) -> Result<(Dataset, crate::ReadReport)> {
        crate::io::read_shapefile_slices_with_encoding(
            &self.shp,
            self.shx.as_deref(),
            &self.dbf,
            self.prj_text(),
            self.cpg.as_ref().map(|(_, b)| b.as_slice()),
            name,
            crs,
            override_name,
            // Compared, never kept: what it can't place isn't said, and its box isn't needed.
            false,
        )
    }

    fn prj_text(&self) -> Option<&str> {
        std::str::from_utf8(self.prj.as_deref()?).ok()
    }

    /// The coordinate system its `.prj` names, as the reader takes it (`None` for none, one it
    /// can't read).
    fn crs(&self) -> Option<Crs> {
        crate::raster::wkt::read_wkt_noted(self.prj_text()?).ok().map(|(c, _)| c)
    }
}

/// Writes `ds`, read whole from the Shapefile at `path` when it and its files were as `synced`
/// records, back over that Shapefile: see the module's documentation for what it checks first
/// and what it keeps. What the layer and the file's parts alone show will be refused (field
/// names, shapes a read leaves out or a write changes in kind, a system a `.prj` can't describe)
/// is refused before the file is written in memory. Its work grows with the file: it is hashed
/// twice, read once, written in memory twice and read back, the hashing and writing counting
/// progress, and it stops once the run is cancelled (before the last part is placed, which puts
/// the old file back). Reading the file into memory and back, and comparing the rows (one pass,
/// without a check), are steps that run to their end before Cancel is seen; comparing the shapes
/// and the table, and the staged parts with the bytes meant, look at Cancel between shapes,
/// records and blocks. Hashing the prepared bytes and writing/syncing each staged part run as
/// single steps. Retaining numeric cells adds three streaming geometry-serialization traversals
/// (the source once, and the output of both proofs), checking Cancel between features;
/// serializing one geometry runs to its end. It holds the file's parts, the file as read and one
/// of its two writes at a time; each is let go once its check passes.
pub fn shapefile(ds: &Dataset, path: &Path, synced: &Synced) -> Result<Published> {
    shapefile_with(ds, path, synced, None)
}

/// [`shapefile`], of the layer `known` holds, given its digests made before
/// ([`crate::sync::Known`]): when the file reads back as the layer is, to the bit, they are the
/// rows read back's too, which aren't hashed again.
pub fn shapefile_known(known: &crate::sync::Known<'_>, path: &Path, synced: &Synced) -> Result<Published> {
    shapefile_with(known.layer(), path, synced, Some(known))
}

/// Whether any feature of `ds` has a height, looking at Cancel as it goes ([`crate::sync::Pace`]).
fn any_height(ds: &Dataset) -> Result<bool> {
    let mut pace = crate::sync::Pace::default();
    for row in ds.features.rows() {
        pace.row(row)?;
        if crate::has_height(row) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// [`shapefile`], with any digests of `ds` made before: `known`, of `ds` itself.
fn shapefile_with(ds: &Dataset, path: &Path, synced: &Synced, known: Option<&crate::sync::Known<'_>>) -> Result<Published> {
    let _lock = source_lock(path)?;
    // Its parts, found once: each is read from and written back to the name it has.
    let files = Sidecars::shapefile(path);
    if let Some(other) = files.other_shp() {
        return Err(refused(
            path,
            format!(
                "{} is there too, a Shapefile of the same name in another case whose parts can't be told from this one's",
                other.display()
            ),
        ));
    }
    let now = FileSync::parts_of(&files);
    // The files as `found`, each as the record has it, none a link, and none there but a regular
    // file (a named pipe at `roads.cpg` beside the `roads.CPG` read): another program may read it.
    let unchanged = |found: &Sidecars, when: &str| -> Result<()> {
        // The file, every spelling there of each part, and the name a part not there yet takes.
        refuse_link(path, found.file())?;
        for ext in crate::sidecar::SHAPEFILE_COMPANIONS {
            for part in found.spellings(ext).into_iter().map(Path::to_path_buf).chain([found.path(ext)]) {
                refuse_link(path, &part)?;
                if std::fs::metadata(&part).is_ok_and(|m| !m.is_file()) {
                    return Err(refused(path, format!("{} is there but isn't a regular file", part.display())));
                }
            }
        }
        let changed = synced.files.changed_among(&FileSync::parts_of(found))?;
        if changed.is_empty() {
            return Ok(());
        }
        Err(refused(path, format!("{} changed {when}, and writing the layer would overwrite that", changed.join(", "))))
    };
    unchanged(&files, "since the layer was read")?;
    // What the layer alone says will be refused, said before the file is read.
    if let Some(note) = crate::io::shapefile_names_note(&ds.fields, &name_of(path)) {
        return Err(refused(path, note.text));
    }
    // A `.prj` a record from an older RustGIS couldn't speak for.
    let unverified_prj: Vec<String> =
        synced.files.unverified_among(&now).into_iter().filter(|n| n.to_ascii_lowercase().ends_with(".prj")).collect();
    let mut original = Original::read(&files)?;
    let crs = ds.crs.filter(|c| *c != Crs::LonLat);
    let written_crs = crs.unwrap_or(Crs::LonLat);
    let mut notes = crate::loss::Notes::default();
    let name = name_of(path);

    let Some(table) = crate::dbf::raw_table(&original.dbf) else {
        return Err(refused(path, "its .dbf's header doesn't describe its records"));
    };
    // A record marked deleted still has its shape in the `.shp`; a rewrite would drop both.
    if table.deleted > 0 {
        return Err(refused(
            path,
            format!("{} of its records are marked deleted, and writing it again would remove them from the file", table.deleted),
        ));
    }
    let ldid = original.dbf.get(29).copied().unwrap_or(0);
    let mut encoding_notes = crate::loss::Notes::new();
    let encoding = match ds.dbf_encoding.as_deref() {
        Some(label) => crate::dbf::DbfEncoding::parse(label)?,
        None => crate::dbf::encoding(original.cpg.as_ref().map(|(_, b)| b.as_slice()), ldid, &mut encoding_notes),
    };
    // A code page RustGIS can't write (one it reads as UTF-8 for want of a decoder): edited text
    // would be written in UTF-8 under the file's language driver.
    if let Some(note) = encoding_notes.first() {
        return Err(refused(path, format!("{}, so its text can't be written in its own code page", note.as_str())));
    }
    // The layer in another system than the file's needs a `.prj` of its own.
    let new_prj = if Some(written_crs) == original.crs() || (ds.crs.is_none() && original.crs().is_none()) {
        None
    } else {
        match crs {
            None => Some(crate::io::WGS84_PRJ.to_string()),
            Some(c) => match crate::raster::wkt::to_wkt(c) {
                Some(prj) => Some(prj),
                None => return Err(refused(path, format!("the layer is in {}, which a .prj can't describe", written_crs.label()))),
            },
        }
    };
    // The heights would stay and the file no longer say what they are in, nor anything else.
    let names_vertical = |prj: &str| crate::raster::wkt::vertical_note(prj).is_some();
    if new_prj.as_deref().is_some_and(|prj| !names_vertical(prj)) && original.prj_text().is_some_and(names_vertical) && any_height(ds)? {
        return Err(refused(
            path,
            format!(
                "its .prj names the vertical system of its heights, and the one written for the layer, in {}, wouldn't; export a copy instead",
                written_crs.label()
            ),
        ));
    }
    // The shapes a read leaves out, which the file's `.shp` alone shows.
    let kinds = match shape_kinds(&original.shp)? {
        Ok(kinds) => kinds,
        Err(e) => return Err(refused(path, format!("written again, its shapes wouldn't be the same: its shapes couldn't be read ({e})"))),
    };
    if let Some(why) = unkept_shapes(&kinds) {
        return Err(refused(path, format!("written again, its shapes wouldn't be the same: {why}")));
    }
    if let Some(why) = left_out_refusal(ds) {
        return Err(refused(path, why));
    }
    let style = DbfStyle { encoding, ldid, columns: table.columns.clone() };

    // 1. It reads as the layer was read: in the layer's system, and in the file's own
    // coordinates (the system taken for longitude/latitude, which converts nothing).
    let (as_read, _) = original.read_as(&name, ds.crs, ds.dbf_encoding.as_deref())?;
    let reads_as_recorded = synced.digest_of(&as_read)? == synced.digest();
    if !reads_as_recorded || !unverified_prj.is_empty() {
        // The reader preserves native coordinates even with an override. Interpret the same
        // shared rows in the file's declared CRS to check an older record or a changed override.
        let text = original.prj.as_deref().and_then(|bytes| std::str::from_utf8(bytes).ok());
        let declared = crate::io::shapefile_crs(text, &mut crate::ReadReport::default())?.map(|(crs, _)| crs);
        let mut baseline = as_read.clone();
        baseline.crs = declared;
        baseline.held_in = declared.unwrap_or(Crs::LonLat);
        if synced.digest_of(&baseline)? != synced.digest() {
            let why = if unverified_prj.is_empty() {
                "it reads otherwise now than at the saved sync point, even in the file's own coordinate system; the import CRS may differ or RustGIS may read it more fully now: restore the original import CRS or add the file again with the intended CRS".to_string()
            } else {
                format!(
                    "{} is there, but the layer's record, from an older RustGIS, doesn't say what it held, and the file read in the system it says isn't the layer as it was read; add the file again",
                    unverified_prj.join(", ")
                )
            };
            return Err(refused(path, why));
        }
    }
    // The reader keeps each shape as the file holds it, in the file's own coordinates, whatever
    // system it's read in: the file as read is the file as held too, and one read serves both.
    let as_held = crs.map(|_| &as_read);
    // What a written shape of the file as read would be, seen without writing it.
    if let Some(why) = kinds_refusal(&kinds, &as_read)? {
        return Err(refused(path, format!("written again, its shapes wouldn't be the same: {why}")));
    }
    let kind_was = kinds.first().copied();
    drop(kinds);
    // Each source shape's key, found once for both writes.
    let source_shapes = SourceShapes::of(&as_read, &table)?;
    fn part_slice<'a>(parts: &'a [(&str, Vec<u8>)], ext: &str) -> &'a [u8] {
        parts.iter().find(|(e, _)| *e == ext).map(|(_, b)| b.as_slice()).unwrap_or(&[])
    }

    // 2. The file as read, written again, is the file.
    {
        crate::progress::begin(as_read.features.len());
        let file_read = in_file(&as_read, crs, as_held)?;
        let mut again = written_in_memory(&file_read, written_crs, &style, path)?.parts;
        retain_source_numbers(&mut again, &table, &source_shapes, &file_read)?;
        drop(file_read);
        if let Some(why) = same_shapes(&original.shp, part_slice(&again, "shp"), 0.0)? {
            return Err(refused(path, format!("written again, its shapes wouldn't be the same: {why}")));
        }
        if let Some(why) = same_table(&table, part_slice(&again, "dbf"))? {
            return Err(refused(path, format!("written again, its table wouldn't be the same: {why}")));
        }
    }
    // `.shp` and `.shx` are no longer needed once step 2 proves the original shapes round-trip.
    original.shp = Vec::new();
    original.shx = None;

    // 3. The layer, written, reads back as the layer. (Its names were checked first of all.)
    let (mut parts, widened, zm_notes) = {
        crate::progress::begin(ds.features.len());
        let file_layer = in_file(ds, crs, as_held)?;
        let crate::io::StyledParts { mut parts, left_out, widened, zm_notes } = written_in_memory(&file_layer, written_crs, &style, path)?;
        if left_out > 0 {
            return Err(refused(path, left_out_text(left_out)));
        }
        retain_source_numbers(&mut parts, &table, &source_shapes, &file_layer)?;
        (parts, widened, zm_notes)
    };
    // Release the original `.dbf`, the file as read and its keys before reading back.
    drop(source_shapes);
    original.dbf = Vec::new();
    drop(as_read);
    // The `.cpg` as the file had it, unless the layer was read with an encoding given for it: the
    // `.dbf` is written in that one, so the `.cpg` names it (one is added if the file had none),
    // and the file reads back as it was written without the encoding given again.
    let cpg_text = |bytes: &[u8]| std::str::from_utf8(bytes).ok().map(|t| t.trim().trim_start_matches('\u{feff}').trim().to_string());
    let cpg: Option<(PathBuf, Vec<u8>)> = match ds.dbf_encoding.as_deref().map(str::trim) {
        Some(label) if original.cpg.as_ref().and_then(|(_, b)| cpg_text(b)).as_deref() != Some(label) => {
            let at = original.cpg.as_ref().map_or_else(|| files.path("cpg"), |(p, _)| p.clone());
            notes.push(format!("{}: its .cpg now says {label}, the encoding its text is written in", path.display()));
            Some((at, label.as_bytes().to_vec()))
        }
        _ => original.cpg.clone(),
    };
    let (read_back, _) = crate::io::read_shapefile_slices_with_encoding(
        part_slice(&parts, "shp"),
        Some(part_slice(&parts, "shx")),
        part_slice(&parts, "dbf"),
        None,
        cpg.as_ref().map(|(_, b)| b.as_slice()),
        &name,
        crs,
        ds.dbf_encoding.as_deref(),
        // Its report is thrown away, and should the layer take these rows, it finds their box
        // in longitude/latitude when first asked, as for rows without one kept.
        false,
    )?;
    // Compared as they are when the layer holds its coordinates in the system the file is read
    // back in (its own): written unconverted, they read back exactly. Otherwise both in
    // longitude/latitude, so compared alike whatever systems the two hold them in.
    fn lonlat<'d>(d: &'d Dataset, path: &Path) -> Result<std::borrow::Cow<'d, Dataset>> {
        d.in_lonlat().map_err(|e| match DataError::of_conversion(e) {
            DataError::Format(e) => refused(path, e),
            cancelled => cancelled,
        })
    }
    let systems_differ = ds.coord_crs() != read_back.coord_crs();
    let (layer, back) = if systems_differ {
        (lonlat(ds, path)?, lonlat(&read_back, path)?)
    } else {
        (std::borrow::Cow::Borrowed(ds), std::borrow::Cow::Borrowed(&read_back))
    };
    let projected = crs.is_some() && systems_differ;
    if let Some(why) = same_rows(&layer, &back, if projected { PROJECTED_TOLERANCE } else { 0.0 }) {
        return Err(refused(path, format!("the file couldn't hold the layer as it is: {why}")));
    }

    if projected && let Some(note) = projection_note(&layer, &back)? {
        notes.push(format!("{}: {note}", path.display()));
    }
    notes.extend(zm_notes);
    // The file's one kind of shape follows the layer's heights and measures.
    let kind_now = written_kind(ds)?;
    if let Some(was) = kind_was.filter(|was| *was != kind_now) {
        notes.push(format!("{}: its shapes are now {kind_now}, as the layer's are, and were {was}", path.display()));
    }

    // The file's columns no field of the layer has now (deleted or renamed): left out, and said.
    let kept_names = crate::io::shapefile_column_names(&ds.fields);
    let gone: Vec<String> =
        style.columns.iter().filter(|c| !kept_names.iter().any(|n| n.as_bytes() == c.name.as_slice())).map(column).collect();
    if !gone.is_empty() {
        let shown: Vec<&str> = gone.iter().take(5).map(String::as_str).collect();
        let more = if gone.len() > 5 { format!(" and {} more", gone.len() - 5) } else { String::new() };
        notes.push(format!(
            "{}: {} left out, as no field of the layer has its name now: {}{more}",
            path.display(),
            if gone.len() == 1 { "1 column of the file was".to_string() } else { format!("{} columns of the file were", gone.len()) },
            shown.join(", ")
        ));
    }
    if let Some(note) = crate::io::dates_as_text_note(&ds.fields, &path.display().to_string()) {
        notes.push(note);
    }
    // The reader infers integers from whole numeric values when no decimals are declared in the DBF header.
    let integral: Vec<String> = ds
        .fields
        .iter()
        .zip(&read_back.fields)
        .filter(|(a, b)| a.ty == FieldType::Double && b.ty == FieldType::Integer)
        .map(|(field, _)| field.name.clone())
        .collect();
    if !integral.is_empty() {
        notes.push(format!(
            "{}: {} double field{} read back as integer because all non-null values are whole numbers: {}",
            path.display(),
            integral.len(),
            if integral.len() == 1 { "" } else { "s" },
            names_list(&integral)
        ));
    }
    if !widened.is_empty() {
        let shown: Vec<&str> = widened.iter().take(5).map(String::as_str).collect();
        let more = if widened.len() > 5 { format!(" and {} more", widened.len() - 5) } else { String::new() };
        notes.push(format!(
            "{}: {} columns other than the file's, to hold their values: {}{more}",
            path.display(),
            if widened.len() == 1 { "1 field was given".to_string() } else { format!("{} fields were given", widened.len()) },
            shown.join(", ")
        ));
    }

    // The `.prj` and `.cpg` as the file had them, unless the layer is in another system.
    parts.retain(|(e, _)| !matches!(*e, "prj" | "cpg"));
    match new_prj {
        None => {
            if let Some(prj) = &original.prj {
                parts.push(("prj", prj.clone()));
            }
        }
        Some(prj) => {
            notes.push(format!("{}: its .prj now says {}, the system the layer is in", path.display(), written_crs.label()));
            // The old one's vertical system goes with it.
            let vertical = original.prj_text().and_then(crate::raster::wkt::vertical_note);
            notes.extend(vertical.map(|n| n.prefixed(&format!("{}: its old .prj is replaced", path.display()))));
            parts.push(("prj", prj.into_bytes()));
        }
    }
    let mut targets: Vec<(PathBuf, Vec<u8>)> = parts.into_iter().map(|(e, bytes)| (files.path(e), bytes)).collect();
    if let Some((at, bytes)) = &cpg {
        targets.push((at.clone(), bytes.clone()));
    }
    // The record of the files as they will be, made before any is placed: once they are, the
    // publish has happened, whatever comes after. Hashed while the rows read back are, unless
    // they are the layer's, to the bit.
    let same = known.and_then(|k| k.of_same(&read_back));
    let ((rows, native), record) = crate::sync::digests_and_record(&read_back, same, || FileSync::of_written_among(&now, &targets))?;

    // Written beside the old parts, checked, and placed.
    let staged = crate::io::stage_shapefile(&targets)?;
    let checked = (|| -> Result<Sidecars> {
        for ((tmp, _), (_, bytes)) in staged.iter().zip(&targets) {
            if !holds(tmp, bytes)? {
                return Err(refused(path, format!("{} didn't read back as written", tmp.display())));
            }
        }
        // Found again: a part or link put there under another spelling meanwhile is seen, and so
        // is one the reader would now take instead of the one written.
        let again = Sidecars::shapefile(path);
        if let Some(other) = again.other_shp() {
            return Err(refused(
                path,
                format!(
                    "{} appeared while the layer was written, a Shapefile of the same name in another case whose parts can't be told from this one's",
                    other.display()
                ),
            ));
        }
        unchanged(&again, "while the layer was written")?;
        for ext in std::iter::once("shp").chain(crate::sidecar::SHAPEFILE_COMPANIONS) {
            let (was, now) = (files.path(ext), again.path(ext));
            if was != now {
                return Err(refused(
                    path,
                    format!("{} is there now and would be read instead of {}, which this would write", now.display(), was.display()),
                ));
            }
        }
        // A `.prj` the record couldn't speak for, then or now (one put there meanwhile, beside a
        // file that had none), isn't counted as changed: its bytes are compared with those read,
        // so one edited or added while the layer was written isn't written over or kept beside it.
        let unverified_now = synced.files.unverified_among(&FileSync::parts_of(&again));
        let prj_unverified = unverified_prj.iter().chain(&unverified_now).any(|n| n.to_ascii_lowercase().ends_with(".prj"));
        let now_prj = if prj_unverified { read_part(&again.path("prj"), crate::io::shapefile_size_error)? } else { original.prj.clone() };
        if now_prj != original.prj {
            let prj = again.path("prj");
            // The layer in another system writes a `.prj` of its own over whatever is there.
            let written = targets.iter().any(|(t, _)| t.extension().is_some_and(|e| e.eq_ignore_ascii_case("prj")));
            return Err(refused(
                path,
                match (&original.prj, &now_prj) {
                    (None, _) if written => {
                        format!("{} appeared while the layer was written, and writing the layer would overwrite it", prj.display())
                    }
                    (None, _) => format!(
                        "{} appeared while the layer was written, and would be kept beside a file it doesn't describe",
                        prj.display()
                    ),
                    (Some(_), None) => {
                        format!("{} was removed while the layer was written, and writing the layer would undo that", prj.display())
                    }
                    (Some(_), Some(_)) => {
                        format!("{} changed while the layer was written, and writing the layer would overwrite that", prj.display())
                    }
                },
            ));
        }
        Ok(again)
    })();
    let again = match checked {
        Ok(again) => again,
        Err(e) => {
            crate::io::unstage(&staged);
            return Err(e);
        }
    };
    // Its spatial indexes would no longer match; its other spellings of a part stay, as said.
    let stale: Vec<PathBuf> = crate::sidecar::SHAPEFILE_INDEXES.iter().flat_map(|e| again.spellings(e)).map(Path::to_path_buf).collect();
    let (kept, stale_left) = crate::io::place_shapefile(files.file(), &staged, &stale)?;
    notes.extend(again.duplicates_note().map(|text| crate::loss::Note::loss(crate::loss::LossCode::ChangedStaleSidecar, text)));
    notes.extend(crate::io::kept_backups_note(path, &kept));
    notes.extend(crate::io::kept_indexes_note(path, &stale_left));
    Ok(Published { files: record, read: read_back, rows, native, features: ds.features.len(), notes })
}

#[cfg(test)]
thread_local! {
    /// How many times this thread's publishes wrote a layer in memory, for a test to see a
    /// refusal come before that work.
    static WRITTEN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// `ds` written as the parts of the Shapefile `path` in memory, in the file's `style`
/// ([`crate::io::shapefile_parts_styled`]).
fn written_in_memory(ds: &Dataset, crs: Crs, style: &DbfStyle, path: &Path) -> Result<crate::io::StyledParts> {
    #[cfg(test)]
    WRITTEN.with(|n| n.set(n.get() + 1));
    crate::io::shapefile_parts_styled(ds, crs, style, &path.display().to_string())
}

/// `ds` in the file's coordinate system `crs` (`None`: longitude/latitude), from the system it
/// holds its coordinates in ([`Dataset::coord_crs`]). Given the file as read (`as_held`, which
/// holds each shape in the file's own coordinates), a feature of a layer held in
/// longitude/latitude whose shape is the one read takes the file's coordinates as they are; any
/// other is projected.
fn in_file<'a>(ds: &'a Dataset, crs: Option<Crs>, as_held: Option<&Dataset>) -> Result<std::borrow::Cow<'a, Dataset>> {
    // From the system the layer holds its coordinates in: as they are when that is the file's.
    let (c, from) = (crs.unwrap_or(Crs::LonLat), ds.coord_crs());
    if c == from {
        return Ok(std::borrow::Cow::Borrowed(ds));
    }
    let t = ds.conversion_to(c).map_err(DataError::Format)?;
    let heights = ds.heights_to(c);
    // The file as read is matched by its longitude/latitude: only a layer held in them is.
    let as_held = as_held.filter(|_| from == Crs::LonLat);
    // The file as read, in longitude/latitude as the layer reads it (converted from the file's
    // own system by the conversion that gave the layer its copy).
    let read_in_lonlat = match as_held {
        Some(read) => Some(read.in_lonlat().map_err(DataError::of_conversion)?),
        None => None,
    };
    let (read, raw): (Vec<crate::RowRef<'_>>, Vec<crate::RowRef<'_>>) = match (&read_in_lonlat, as_held) {
        (Some(read), Some(raw)) => (read.features.rows().collect(), raw.features.rows().collect()),
        _ => (Vec::new(), Vec::new()),
    };
    // File reads number rows anew; persistent layer ids can have gaps after a deletion.
    // Hash-keyed buckets with exact geometry verification retain correspondence without storing a
    // full serialized copy of every geometry. The single-entry variant stays inline so distinct
    // geometries need no per-row heap allocation.
    enum RowBucket {
        One {
            first: usize,
            ambiguous: bool,
        },
        #[expect(clippy::box_collection, reason = "keeps RowBucket at 16 bytes so non-colliding entries stay inline")]
        Many(Box<Vec<(usize, bool)>>),
    }
    let mut at: std::collections::HashMap<u64, RowBucket> = std::collections::HashMap::with_capacity(read.len());
    for (i, f) in read.iter().enumerate() {
        crate::progress::check()?;
        let hash = number_geometry_key(f.geometry().as_deref());
        match at.entry(hash) {
            std::collections::hash_map::Entry::Vacant(slot) => {
                slot.insert(RowBucket::One { first: i, ambiguous: false });
            }
            std::collections::hash_map::Entry::Occupied(mut slot) => match slot.get_mut() {
                RowBucket::One { first, ambiguous } => {
                    if read.get(*first).is_some_and(|r| r.geometry() == f.geometry()) {
                        *ambiguous |= raw.get(*first).zip(raw.get(i)).is_some_and(|(a, b)| a.geometry() != b.geometry());
                    } else {
                        let existing = (*first, *ambiguous);
                        *slot.get_mut() = RowBucket::Many(Box::new(vec![existing, (i, false)]));
                    }
                }
                RowBucket::Many(bucket) => {
                    if let Some((first, ambiguous)) =
                        bucket.iter_mut().find(|(first, _)| read.get(*first).is_some_and(|r| r.geometry() == f.geometry()))
                    {
                        *ambiguous |= raw.get(*first).zip(raw.get(i)).is_some_and(|(a, b)| a.geometry() != b.geometry());
                    } else {
                        bucket.push((i, false));
                    }
                }
            },
        }
    }
    let mut rows = Vec::with_capacity(ds.features.len());
    for f in ds.features.rows() {
        // A shape taken as the file holds it is quick, but a layer of many is not.
        crate::progress::check()?;
        let hash = number_geometry_key(f.geometry().as_deref());
        let matched = at.get(&hash).and_then(|bucket| match bucket {
            RowBucket::One { first, ambiguous } => {
                read.get(*first).is_some_and(|r| r.geometry() == f.geometry()).then_some((*first, *ambiguous))
            }
            RowBucket::Many(items) => {
                items.iter().copied().find(|(first, _)| read.get(*first).is_some_and(|r| r.geometry() == f.geometry()))
            }
        });
        if matched.is_some_and(|(_, ambiguous)| ambiguous) {
            return Err(DataError::Format("several source shapes read as the same geometry but have different native coordinates; their correspondence is ambiguous, so nothing was written".into()));
        }
        let held = matched.and_then(|(i, _)| raw.get(i));
        let mut row = f.to_feature();
        match held {
            Some(h) => {
                // Its heights are the layer's, given above the ellipsoid of the file's datum where they
                // are above one.
                if let Some(g) = f.geometry() {
                    let refused = |e| DataError::Format(format!("feature {}: {e}", f.id()));
                    if let Some(zm) = heights.of(&g, f.zm().as_deref()).map_err(refused)? {
                        row.zm = Some(Box::new(zm));
                    }
                }
                row.geometry = h.geometry().map(std::borrow::Cow::into_owned);
            }
            // Looks at Cancel without counting: the write that follows counts the features.
            None => crate::io::project_each(std::slice::from_mut(&mut row), &t, false)?,
        }
        rows.push(row);
    }
    let mut out = ds.clone();
    out.features = rows.into();
    out.held_in = c;
    Ok(std::borrow::Cow::Owned(out))
}

/// A bounded geometry key without retaining a second copy of source coordinates: its kind, how
/// its parts nest and each coordinate's bits, hashed as they are. Two equal shapes (`==`, for
/// which 0 and -0 are the same number) share a key unless a coordinate is 0 in one and -0 in the
/// other, which then isn't taken for a match. Hash collisions and duplicate geometry keys are
/// treated as ambiguous, never as a match.
fn number_geometry_key(geometry: Option<&Geometry>) -> u64 {
    use std::hash::Hasher;
    fn coords(h: &mut impl Hasher, cs: &[crate::Coord]) {
        h.write_usize(cs.len());
        for c in cs {
            h.write_u64(c.x.to_bits());
            h.write_u64(c.y.to_bits());
        }
    }
    let mut h = std::collections::hash_map::DefaultHasher::new();
    match geometry {
        None => h.write_u8(0),
        Some(Geometry::Point(c)) => {
            h.write_u8(1);
            coords(&mut h, std::slice::from_ref(c));
        }
        Some(Geometry::MultiPoint(cs)) => {
            h.write_u8(2);
            coords(&mut h, cs);
        }
        Some(Geometry::Line(parts)) => {
            h.write_u8(3);
            h.write_usize(parts.len());
            parts.iter().for_each(|p| coords(&mut h, p));
        }
        Some(Geometry::Polygon(polygons)) => {
            h.write_u8(4);
            h.write_usize(polygons.len());
            for rings in polygons {
                h.write_usize(rings.len());
                rings.iter().for_each(|r| coords(&mut h, r));
            }
        }
    }
    h.finish()
}

/// Each source shape's key ([`number_geometry_key`]) and the record holding it: `None` when
/// several records hold the shape. Found once for both writes that keep the file's numbers.
/// Empty, keeping nothing, when the file as read has another count of rows than its table.
struct SourceShapes<'d> {
    source: &'d Dataset,
    by_shape: std::collections::HashMap<u64, Option<usize>>,
}

impl<'d> SourceShapes<'d> {
    /// The keys of `source`'s shapes, the file as read from `table`. Looks at Cancel between rows.
    fn of(source: &'d Dataset, table: &RawTable<'_>) -> Result<Self> {
        let mut by_shape = std::collections::HashMap::new();
        if source.features.len() == table.len() {
            by_shape.reserve(source.features.len());
            for (i, row) in source.features.rows().enumerate() {
                crate::progress::check()?;
                by_shape.entry(number_geometry_key(row.geometry().as_deref())).and_modify(|entry| *entry = None).or_insert(Some(i));
            }
        }
        Ok(SourceShapes { source, by_shape })
    }
}

/// Restores a source number's bytes only for an unchanged, exactly representable decimal in
/// an unambiguously matched source shape and an unchanged physical column, and an unchanged
/// empty number written as asterisks ([`starred`]), so it isn't written blank. Edited cells use
/// the ordinary writer. Other unreadable cells and numbers a read rounded remain subject to
/// the existing loss refusal. Matching by geometry survives reordered, deleted and renumbered
/// rows, and a shape several records share falls back to the record at the same place; it
/// retains one small key per source row, not another geometry or attribute copy.
fn retain_source_numbers(
    parts: &mut [(&str, Vec<u8>)],
    original: &RawTable<'_>,
    shapes: &SourceShapes<'_>,
    written: &Dataset,
) -> Result<()> {
    let SourceShapes { source, by_shape } = shapes;
    if source.features.len() != original.len() {
        return Ok(());
    }
    let Some((_, bytes)) = parts.iter_mut().find(|(ext, _)| *ext == "dbf") else { return Ok(()) };
    let columns = {
        let Some(table) = crate::dbf::raw_table(bytes) else { return Ok(()) };
        if table.len() != written.features.len() {
            return Ok(());
        }
        table.columns
    };
    let le16 = |at| bytes.get(at..at + 2).and_then(|v| <[u8; 2]>::try_from(v).ok()).map(u16::from_le_bytes).map(usize::from);
    let (Some(header), Some(stride)) = (le16(8), le16(10)) else { return Ok(()) };
    // Each numeric column's place in the original table, found once rather than for every row.
    let source_of: Vec<Option<usize>> =
        columns.iter().map(|c| if matches!(c.ty, b'N' | b'F') { original.columns.iter().position(|old| old == c) } else { None }).collect();
    for (row_index, row) in written.features.rows().enumerate() {
        crate::progress::check()?;
        // A shape several records hold (stacked parcels) is matched to the record at the same place.
        let index = match by_shape.get(&number_geometry_key(row.geometry().as_deref())) {
            Some(Some(index)) => *index,
            Some(None) => row_index,
            None => continue,
        };
        let Some(before) = source.features.row(index).filter(|before| before.geometry() == row.geometry()) else { continue };
        let Some(record) = original.record(index) else { continue };
        let mut offset = 1usize;
        for (column_index, column) in columns.iter().enumerate() {
            let start = header.checked_add(row_index.saturating_mul(stride)).and_then(|v| v.checked_add(offset));
            offset = offset.saturating_add(usize::from(column.len));
            let Some(Some(source_column)) = source_of.get(column_index).copied() else { continue };
            let Some(old) = before.get(source_column) else { continue };
            let Some(current) = row.get(column_index) else { continue };
            if old != current {
                continue;
            }
            let Some(cell_bytes) = record.get(source_column) else { continue };
            // Do not hide an earlier read loss: only canonical decimal digits that this value
            // represents are eligible. Padding and redundant trailing zeroes are harmless.
            let text = match old {
                ValueRef::Float(value) => value.to_string(),
                ValueRef::Int(value) => value.to_string(),
                ValueRef::Null if starred(cell_bytes) => String::new(),
                _ => continue,
            };
            let stored = cell(column.ty, cell_bytes);
            if !text.is_empty() && (!matches!(stored, Cell::Number(..)) || stored != cell(column.ty, text.as_bytes())) {
                continue;
            }
            if let Some(destination) = start.and_then(|at| bytes.get_mut(at..at.saturating_add(cell_bytes.len()))) {
                destination.copy_from_slice(cell_bytes);
            }
        }
    }
    Ok(())
}

/// Whether a number's cell is all asterisks (`*****`), how GDAL and shapelib write an empty
/// number, and how some writers mark a number too wide for its field. Either way it reads as no
/// value, and kept as it is, it says what it said.
fn starred(bytes: &[u8]) -> bool {
    let text = bytes.trim_ascii();
    !text.is_empty() && text.iter().all(|b| *b == b'*')
}

/// The first few names, quoted, and how many more.
fn names_list(names: &[String]) -> String {
    let shown: Vec<String> = names.iter().take(5).map(|n| format!("'{}'", crate::io::dbf_notice_name(n))).collect();
    let more = if names.len() > 5 { format!(" and {} more", names.len() - 5) } else { String::new() };
    format!("{}{more}", shown.join(", "))
}

/// A value's bytes for a notice: decoded loosely, quoted, cut after 40 bytes, control characters as
/// spaces.
fn shown(bytes: &[u8]) -> String {
    format!("'{}'", crate::io::dbf_notice_name(&String::from_utf8_lossy(bytes)))
}

/// A shape's kind as a notice names it.
fn shape_kind(shape: &shapefile::Shape) -> &'static str {
    use shapefile::Shape;
    match shape {
        Shape::NullShape => "no shape",
        Shape::Point(_) => "Point",
        Shape::PointM(_) => "PointM",
        Shape::PointZ(_) => "PointZ",
        Shape::Multipoint(_) => "Multipoint",
        Shape::MultipointM(_) => "MultipointM",
        Shape::MultipointZ(_) => "MultipointZ",
        Shape::Polyline(_) => "Polyline",
        Shape::PolylineM(_) => "PolylineM",
        Shape::PolylineZ(_) => "PolylineZ",
        Shape::Polygon(_) => "Polygon",
        Shape::PolygonM(_) => "PolygonM",
        Shape::PolygonZ(_) => "PolygonZ",
        Shape::Multipatch(_) => "Multipatch",
    }
}

/// A vertex to compare: its place, its height and its measure, NaN for one it doesn't have.
#[derive(Clone, Copy, Debug)]
struct Vertex {
    x: f64,
    y: f64,
    z: f64,
    m: f64,
}

impl Vertex {
    /// One a Shapefile holds: any number below -1e38 is no value there.
    fn held(x: f64, y: f64, z: f64, m: f64) -> Self {
        let known = |v: f64| if v < -1e38 { f64::NAN } else { v };
        Self { x, y, z: known(z), m: known(m) }
    }
}

/// A shape as the file holds it: its kind, and its vertices part by part.
fn shape_parts(shape: &shapefile::Shape) -> (&'static str, Vec<Vec<Vertex>>) {
    use shapefile::Shape;
    let of = |p: &shapefile::Point| Vertex::held(p.x, p.y, f64::NAN, f64::NAN);
    let of_m = |p: &shapefile::PointM| Vertex::held(p.x, p.y, f64::NAN, p.m);
    let of_z = |p: &shapefile::PointZ| Vertex::held(p.x, p.y, p.z, p.m);
    let xy = |ps: &[shapefile::Point]| ps.iter().map(of).collect::<Vec<_>>();
    let xym = |ps: &[shapefile::PointM]| ps.iter().map(of_m).collect::<Vec<_>>();
    let xyz = |ps: &[shapefile::PointZ]| ps.iter().map(of_z).collect::<Vec<_>>();
    let parts = match shape {
        Shape::NullShape | Shape::Multipatch(_) => Vec::new(),
        Shape::Point(p) => vec![vec![of(p)]],
        Shape::PointM(p) => vec![vec![of_m(p)]],
        Shape::PointZ(p) => vec![vec![of_z(p)]],
        Shape::Multipoint(m) => vec![xy(m.points())],
        Shape::MultipointM(m) => vec![xym(m.points())],
        Shape::MultipointZ(m) => vec![xyz(m.points())],
        Shape::Polyline(l) => l.parts().iter().map(|p| xy(p)).collect(),
        Shape::PolylineM(l) => l.parts().iter().map(|p| xym(p)).collect(),
        Shape::PolylineZ(l) => l.parts().iter().map(|p| xyz(p)).collect(),
        Shape::Polygon(p) => p.rings().iter().map(|r| xy(r.points())).collect(),
        Shape::PolygonM(p) => p.rings().iter().map(|r| xym(r.points())).collect(),
        Shape::PolygonZ(p) => p.rings().iter().map(|r| xyz(r.points())).collect(),
    };
    (shape_kind(shape), parts)
}

/// Whether `a` and `b` are within `tolerance` of each other, relative to their size.
fn near(a: f64, b: f64, tolerance: f64) -> bool {
    a == b || (a - b).abs() <= tolerance * a.abs().max(b.abs()).max(1.0)
}

/// Whether two lists of parts hold the same coordinates within `tolerance`, and the same heights
/// and measures, which no projection changes, exactly.
fn same_coords(a: &[Vec<Vertex>], b: &[Vec<Vertex>], tolerance: f64) -> bool {
    let same = |a: f64, b: f64| a == b || a.is_nan() && b.is_nan();
    let vertex = |(s, t): (&Vertex, &Vertex)| near(s.x, t.x, tolerance) && near(s.y, t.y, tolerance) && same(s.z, t.z) && same(s.m, t.m);
    a.len() == b.len() && a.iter().zip(b).all(|(p, q)| p.len() == q.len() && p.iter().zip(q).all(vertex))
}

/// A `.shp` file's bytes to read its shapes from in order, as [`same_shapes`] does: with its
/// header's length made the file's when it's stale, without copying the rest of the file.
enum ShpBytes<'a> {
    Patched { header: [u8; 100], tail: &'a [u8], pos: usize },
    Plain(std::io::Cursor<&'a [u8]>),
}

impl<'a> ShpBytes<'a> {
    fn of(bytes: &'a [u8]) -> Self {
        if let (Some(mut header), Some(tail)) = (bytes.get(..100).and_then(|h| <[u8; 100]>::try_from(h).ok()), bytes.get(100..))
            && crate::io::patch_shp_header_length(&mut header, bytes.len())
        {
            return ShpBytes::Patched { header, tail, pos: 0 };
        }
        ShpBytes::Plain(std::io::Cursor::new(bytes))
    }

    /// Its shapes, read in order.
    fn reader(bytes: &'a [u8]) -> std::result::Result<shapefile::ShapeReader<Self>, String> {
        shapefile::ShapeReader::new(Self::of(bytes)).map_err(|e| e.to_string())
    }
}

impl std::io::Read for ShpBytes<'_> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        let (header, tail, pos) = match self {
            ShpBytes::Plain(cursor) => return cursor.read(buf),
            ShpBytes::Patched { header, tail, pos } => (header, tail, pos),
        };
        let src = if let Some(rest) = header.get(*pos..)
            && !rest.is_empty()
        {
            rest
        } else {
            let tail_pos = pos.saturating_sub(header.len());
            tail.get(tail_pos..).unwrap_or(&[])
        };
        let n = src.len().min(buf.len());
        if let (Some(dst), Some(slice)) = (buf.get_mut(..n), src.get(..n)) {
            dst.copy_from_slice(slice);
        }
        *pos = pos.saturating_add(n);
        Ok(n)
    }
}

impl std::io::Seek for ShpBytes<'_> {
    fn seek(&mut self, from: std::io::SeekFrom) -> std::io::Result<u64> {
        let (header, tail, pos) = match self {
            ShpBytes::Plain(cursor) => return cursor.seek(from),
            ShpBytes::Patched { header, tail, pos } => (header, tail, pos),
        };
        let len = header.len().saturating_add(tail.len());
        let target: i128 = match from {
            std::io::SeekFrom::Start(n) => i128::from(n),
            std::io::SeekFrom::Current(d) => i128::try_from(*pos).unwrap_or(i128::MAX) + i128::from(d),
            std::io::SeekFrom::End(d) => i128::try_from(len).unwrap_or(i128::MAX) + i128::from(d),
        };
        if target < 0 {
            return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid seek to a negative position"));
        }
        *pos = usize::try_from(target).unwrap_or(usize::MAX);
        Ok(u64::try_from(target).unwrap_or(u64::MAX))
    }
}

/// The kind of each shape of `.shp` file `shp`, read in order as [`same_shapes`] reads them, or
/// why they couldn't be read. Looks at Cancel between shapes.
fn shape_kinds(shp: &[u8]) -> Result<std::result::Result<Vec<&'static str>, String>> {
    let mut reader = match ShpBytes::reader(shp) {
        Ok(reader) => reader,
        Err(e) => return Ok(Err(e)),
    };
    let mut kinds = Vec::new();
    for shape in reader.iter_shapes() {
        crate::progress::check()?;
        match shape {
            Ok(shape) => kinds.push(shape_kind(&shape)),
            Err(e) => return Ok(Err(e.to_string())),
        }
    }
    Ok(Ok(kinds))
}

/// The shapes a read leaves out, by the `kinds` of a file's shapes ([`shape_kinds`]): each kind
/// counted, with the first record holding one. `None` when there are none.
fn unkept_shapes(kinds: &[&str]) -> Option<String> {
    let mut out = Vec::new();
    for kind in ["no shape", "Multipatch"] {
        let mut held = kinds.iter().enumerate().filter(|(_, k)| **k == kind).map(|(i, _)| i + 1);
        if let Some(first) = held.next() {
            let what = if kind == "no shape" { "have no shape" } else { "are multipatches" };
            out.push(format!("{} records {what}, which RustGIS leaves out (the first, record {first})", 1 + held.count()));
        }
    }
    (!out.is_empty()).then(|| out.join("; "))
}

/// The kind of shape `ds` is written as ([`shape_kind`]): one with heights, or with measures, when
/// any of its features has them. Looks at Cancel as it goes.
fn written_kind(ds: &Dataset) -> Result<&'static str> {
    let (mut multi_points, mut pace) = (false, crate::sync::Pace::default());
    for row in ds.features.rows() {
        pace.row(row)?;
        if row.is_multi_point() {
            multi_points = true;
            break;
        }
    }
    let [flat, z, m] = match ds.geometry_type {
        GeometryType::Point if multi_points => ["Multipoint", "MultipointZ", "MultipointM"],
        GeometryType::Point => ["Point", "PointZ", "PointM"],
        GeometryType::Polyline => ["Polyline", "PolylineZ", "PolylineM"],
        GeometryType::Polygon => ["Polygon", "PolygonZ", "PolygonM"],
        GeometryType::None => return Ok("no shape"),
    };
    Ok(match crate::io::shapefile_holds(ds)? {
        (true, _) => z,
        (false, true) => m,
        (false, false) => flat,
    })
}

/// Why shapes of kind `was` would be of another, for a file whose shapes have a place for heights
/// or measures and no value in it: the layer has none to write.
fn no_values(was: &str) -> &'static str {
    if was.ends_with('Z') || was.ends_with('M') { ", as the file gives no height or measure for that kind" } else { "" }
}

/// What [`same_shapes`] would say of the file as read (`as_read`) written again, by the `kinds`
/// of the file's shapes ([`shape_kinds`]) and the shapes the writer keeps, seen without writing
/// them: another count of shapes, or shapes of another kind. `None` when neither shows (the
/// shapes are compared once written) or when the layer can't be written as a Shapefile at all,
/// which writing it says.
fn kinds_refusal(kinds: &[&str], as_read: &Dataset) -> Result<Option<String>> {
    let gt = as_read.geometry_type;
    let written = written_kind(as_read)?;
    let count = as_read.features.rows().filter(|f| crate::io::shapefile_keeps(f.geometry().as_deref(), gt)).count();
    if count == 0 {
        return Ok(None);
    }
    if kinds.len() != count {
        return Ok(Some(format!("{} shapes would be {count}", kinds.len())));
    }
    let mut changed = kinds.iter().enumerate().filter(|(_, k)| **k != written);
    let Some((first, was)) = changed.next() else { return Ok(None) };
    let zm = no_values(was);
    Ok(Some(format!("{} shapes would change kind{zm} (the first, record {}: {was} to {written})", 1 + changed.count(), first + 1)))
}

/// The refusal of a layer with features a Shapefile of its kind can't hold (none, or one of
/// another kind), `None` when it has none or has nothing a Shapefile holds, which writing it says.
fn left_out_refusal(ds: &Dataset) -> Option<String> {
    let left_out = ds.features.rows().filter(|f| !crate::io::shapefile_keeps(f.geometry().as_deref(), ds.geometry_type)).count();
    (left_out > 0 && left_out < ds.features.len()).then(|| left_out_text(left_out))
}

fn left_out_text(left_out: usize) -> String {
    format!("{left_out} of the layer's features have no shape a Shapefile of its kind holds (none, or one of another kind)")
}

/// A Shapefile's file name, as its notices name the file.
fn name_of(path: &Path) -> String {
    path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default()
}

/// Why the shapes of `.shp` file `b` aren't those of `a`, or `None` when they are: one shape for
/// each, of the same kind, with the same coordinates within `tolerance`. Counts each kind of
/// difference and names the first shape of it. Reads both a shape at a time, looking at Cancel
/// between shapes.
fn same_shapes(a: &[u8], b: &[u8], tolerance: f64) -> Result<Option<String>> {
    let unreadable = |e: String| Ok(Some(format!("its shapes couldn't be read ({e})")));
    let (mut a, mut b) = match (ShpBytes::reader(a), ShpBytes::reader(b)) {
        (Ok(a), Ok(b)) => (a, b),
        (Err(e), _) | (_, Err(e)) => return unreadable(e),
    };
    let (mut a, mut b) = (a.iter_shapes(), b.iter_shapes());
    // Read side by side to the end of each; the first that can't be read ends its side, and one
    // of `a` is said before one of `b`.
    let (mut a_ended, mut b_ended, mut b_error) = (false, false, None);
    let (mut count_a, mut count_b) = (0usize, 0usize);
    let mut kinds_a = Vec::new();
    let (mut kinds, mut first_kind) = (0usize, None);
    let (mut moved, mut first_moved) = (0usize, None);
    while !(a_ended && b_ended) {
        crate::progress::check()?;
        let s = if a_ended { None } else { a.next() };
        let t = if b_ended { None } else { b.next() };
        let s = match s {
            Some(Ok(s)) => Some(shape_parts(&s)),
            Some(Err(e)) => return unreadable(e.to_string()),
            None => {
                a_ended = true;
                None
            }
        };
        let t = match t {
            Some(Ok(t)) => Some(shape_parts(&t)),
            Some(Err(e)) => {
                b_error.get_or_insert(e.to_string());
                b_ended = true;
                None
            }
            None => {
                b_ended = true;
                None
            }
        };
        if let Some((kind, _)) = &s {
            count_a += 1;
            kinds_a.push(*kind);
        }
        count_b += usize::from(t.is_some());
        if let (Some((was, p)), Some((now, q))) = (&s, &t) {
            let at = count_a - 1;
            if was != now {
                kinds += 1;
                first_kind.get_or_insert((at, *was, *now));
            }
            if !same_coords(p, q, tolerance) {
                moved += 1;
                first_moved.get_or_insert(at);
            }
        }
    }
    if let Some(e) = b_error {
        return unreadable(e);
    }
    // Each kind of shape a read leaves out, with the first record holding one.
    if let Some(why) = unkept_shapes(&kinds_a) {
        return Ok(Some(why));
    }
    if count_a != count_b {
        return Ok(Some(format!("{count_a} shapes would be {count_b}")));
    }
    if let Some((first, was, now)) = first_kind {
        let zm = no_values(was);
        return Ok(Some(format!("{kinds} shapes would change kind{zm} (the first, record {}: {was} to {now})", first + 1)));
    }
    Ok(first_moved.map(|first| format!("{moved} shapes would change (the first, record {})", first + 1)))
}

/// A `.dbf` value as a value, for comparing what two files hold: text without the spaces or NULs
/// that pad it, a number as the decimal it says exactly (no `f64`, which can't tell
/// 9007199254740993 from 9007199254740992), a date or yes/no without the forms of empty.
#[derive(PartialEq)]
enum Cell<'a> {
    Bytes(&'a [u8]),
    Number(Decimal<'a>),
    Empty,
}

/// A number as the decimal its text says ([`decimal`]): its sign, its significant digits (`head`
/// then `tail`, from the first that isn't 0 to the last that isn't) and how many digits come
/// before the point, counted from the first of them (negative when zeros come first).
#[derive(Clone, Copy)]
struct Decimal<'a> {
    negative: bool,
    head: &'a [u8],
    tail: &'a [u8],
    point: i64,
}

impl PartialEq for Decimal<'_> {
    /// The same number however its text puts it: `1500`, `1.5E+03` and `0001500.000`.
    fn eq(&self, other: &Self) -> bool {
        self.negative == other.negative
            && self.point == other.point
            && self.head.iter().chain(self.tail).eq(other.head.iter().chain(other.tail))
    }
}

/// A text's sign and the rest: `-` is negative, `+` or none isn't.
fn signed(text: &[u8]) -> (bool, &[u8]) {
    match text.split_first() {
        Some((b'-', rest)) => (true, rest),
        Some((b'+', rest)) => (false, rest),
        _ => (false, text),
    }
}

/// A number's text as the decimal it says ([`Decimal`]): `-003.50` is `-`, `35`, 1, and so is
/// `-3.5E+00`; `1.00000000000e+06`, as ArcGIS writes a float column, is `1`, 7, as `1000000` is;
/// `-0` is zero, not negative. `None` when it isn't decimal digits with at most one point and
/// an exponent of up to four digits (more than any finite `f64` takes).
fn decimal(text: &[u8]) -> Option<Decimal<'_>> {
    let (negative, digits) = signed(text);
    let (digits, exponent) = match digits.iter().position(|b| b.eq_ignore_ascii_case(&b'e')) {
        Some(at) => {
            let (minus, exponent) = signed(digits.get(at + 1..)?);
            if exponent.is_empty() || exponent.len() > 4 || !exponent.iter().all(u8::is_ascii_digit) {
                return None;
            }
            let exponent: i64 = std::str::from_utf8(exponent).ok()?.parse().ok()?;
            (digits.get(..at)?, if minus { -exponent } else { exponent })
        }
        None => (digits, 0),
    };
    let (whole, decimals) = match digits.iter().position(|b| *b == b'.') {
        Some(at) => (digits.get(..at)?, digits.get(at + 1..)?),
        None => (digits, &b""[..]),
    };
    if whole.is_empty() && decimals.is_empty() || !whole.iter().chain(decimals).all(u8::is_ascii_digit) {
        return None;
    }
    let whole = whole.get(whole.iter().position(|b| *b != b'0').unwrap_or(whole.len())..)?;
    let decimals = decimals.get(..decimals.iter().rposition(|b| *b != b'0').map_or(0, |i| i + 1))?;
    let point = i64::try_from(whole.len()).ok()?.checked_add(exponent)?;
    let (head, tail, point) = if whole.is_empty() {
        // `0.0035`: the zeros after the point come before the first digit that counts.
        let zeros = decimals.iter().position(|b| *b != b'0').unwrap_or(decimals.len());
        (&b""[..], decimals.get(zeros..)?, point.checked_sub(i64::try_from(zeros).ok()?)?)
    } else if decimals.is_empty() {
        // `1500`: its trailing zeros are said by where the point is.
        (whole.get(..whole.iter().rposition(|b| *b != b'0').map_or(0, |i| i + 1))?, &b""[..], point)
    } else {
        (whole, decimals, point)
    };
    if head.is_empty() && tail.is_empty() {
        return Some(Decimal { negative: false, head, tail, point: 0 });
    }
    Some(Decimal { negative, head, tail, point })
}

/// What value `bytes` of a column of type `ty` holds ([`Cell`]).
fn cell(ty: u8, bytes: &[u8]) -> Cell<'_> {
    let padding = |b: &u8| *b == b' ' || *b == 0;
    let end = bytes.iter().rposition(|b| !padding(b)).map_or(0, |i| i + 1);
    let right = bytes.get(..end).unwrap_or_default();
    let trimmed = right.get(right.iter().position(|b| !padding(b)).unwrap_or(right.len())..).unwrap_or_default();
    match ty.to_ascii_uppercase() {
        b'C' => {
            if right.is_empty() {
                Cell::Empty
            } else {
                Cell::Bytes(right)
            }
        }
        b'N' | b'F' => {
            if trimmed.is_empty() {
                return Cell::Empty;
            }
            match decimal(trimmed) {
                Some(number) => Cell::Number(number),
                None => Cell::Bytes(trimmed),
            }
        }
        b'L' => match trimmed.first().map(u8::to_ascii_uppercase) {
            Some(b'T' | b'Y' | b'1') => Cell::Bytes(b"T"),
            Some(b'F' | b'N' | b'0') => Cell::Bytes(b"F"),
            _ => Cell::Empty,
        },
        b'D' if trimmed.is_empty() || trimmed == b"00000000" => Cell::Empty,
        _ => Cell::Bytes(trimmed),
    }
}

/// A column described for a notice: its name, type, width and decimals (`N(10,2)`).
fn column(c: &Column) -> String {
    let name = String::from_utf8_lossy(&c.name);
    let ty = char::from(c.ty);
    if matches!(c.ty.to_ascii_uppercase(), b'N' | b'F') {
        format!("'{}' {ty}({},{})", crate::io::dbf_notice_name(&name), c.len, c.decimals)
    } else {
        format!("'{}' {ty}({})", crate::io::dbf_notice_name(&name), c.len)
    }
}

/// Why the `.dbf` `b` doesn't hold what `a` holds, or `None` when it does: the same columns
/// (names, types, widths, decimals) and, record by record, the same values ([`cell`]). Counts the
/// values that differ and names the first. Looks at Cancel between records.
fn same_table(a: &RawTable, b: &[u8]) -> Result<Option<String>> {
    let Some(b) = crate::dbf::raw_table(b) else { return Ok(Some("its .dbf couldn't be written".into())) };
    if a.columns.len() != b.columns.len() {
        return Ok(Some(format!("it has {} columns and would have {}", a.columns.len(), b.columns.len())));
    }
    let changed: Vec<String> = a
        .columns
        .iter()
        .zip(&b.columns)
        .filter(|(s, t)| s.name != t.name || !s.ty.eq_ignore_ascii_case(&t.ty) || s.len != t.len || s.decimals != t.decimals)
        .map(|(s, t)| format!("{} would be {}", column(s), column(t)))
        .collect();
    if !changed.is_empty() {
        return Ok(Some(format!("its columns would change: {}", changed.join(", "))));
    }
    if a.len() != b.len() {
        return Ok(Some(format!("{} records would be {}", a.len(), b.len())));
    }
    let mut first = None;
    let mut count = 0usize;
    for (row, (r, s)) in a.records().zip(b.records()).enumerate() {
        crate::progress::check()?;
        for (c, (x, y)) in a.columns.iter().zip(r.cells().zip(s.cells())) {
            if cell(c.ty, x) != cell(c.ty, y) {
                count += 1;
                first.get_or_insert((row, c, x, y));
            }
        }
    }
    Ok(first.map(|(row, c, x, y)| {
        format!(
            "{count} values would change (the first, record {} of '{}': {} would be {})",
            row + 1,
            crate::io::dbf_notice_name(&String::from_utf8_lossy(&c.name)),
            shown(x),
            shown(y)
        )
    }))
}

/// Whether two values of a field of type `ty` are the same once written to a `.dbf` and read:
/// numbers by their value (a whole number reads back as an integer), empty text and no value
/// alike (a `.dbf` can't tell them apart), a date-time by its text.
fn same_value(ty: FieldType, a: ValueRef<'_>, b: ValueRef<'_>) -> bool {
    let text = |v: ValueRef<'_>| match v {
        ValueRef::Null => String::new(),
        v => v.to_string(),
    };
    match (a, b) {
        _ if a == b => true,
        (ValueRef::Int(_) | ValueRef::Float(_), ValueRef::Int(_) | ValueRef::Float(_)) => a.as_f64() == b.as_f64(),
        _ if matches!(ty, FieldType::Text | FieldType::DateTime) => text(a) == text(b),
        _ => false,
    }
}

/// A geometry as its parts of coordinates: a point is a part of one, each polygon ring closed
/// and turned to run the same way whichever way it was drawn (a Shapefile orders a ring's
/// vertices by whether it is a hole). Each vertex with its height and measure.
fn geometry_parts(row: crate::RowRef<'_>) -> Vec<Vec<Vertex>> {
    let zm = row.zm();
    let (z, m) = zm.as_deref().map_or((None, None), |zm| (zm.z(), zm.m()));
    let mut at = 0usize;
    let mut vertex = |c: &crate::Coord| {
        let of = |values: Option<&[f64]>| values.and_then(|v| v.get(at)).copied().unwrap_or(f64::NAN);
        let v = Vertex { x: c.x, y: c.y, z: of(z), m: of(m) };
        at += 1;
        v
    };
    let mut xy = |cs: &[crate::Coord]| cs.iter().map(&mut vertex).collect::<Vec<_>>();
    match row.geometry().as_deref() {
        None => Vec::new(),
        Some(Geometry::Point(c)) => vec![xy(std::slice::from_ref(c))],
        Some(Geometry::MultiPoint(cs)) => cs.iter().map(|c| xy(std::slice::from_ref(c))).collect(),
        Some(Geometry::Line(parts)) => parts.iter().map(|p| xy(p)).collect(),
        Some(Geometry::Polygon(polys)) => polys
            .iter()
            .flatten()
            .map(|r| {
                let mut ring = xy(r);
                if ring.first().map(|v| (v.x, v.y)) != ring.last().map(|v| (v.x, v.y)) {
                    ring.extend(ring.first().copied());
                }
                // Twice the signed area: positive runs anticlockwise.
                let area: f64 = ring.windows(2).map(|w| w.first().zip(w.get(1)).map_or(0.0, |(p, q)| p.x * q.y - q.x * p.y)).sum();
                if area < 0.0 {
                    ring.reverse();
                }
                ring
            })
            .collect(),
    }
}

/// Projection round-off actually present in the checked read-back: a count, the first feature
/// and the largest coordinate difference in degrees. Exact round-trips need no notice.
fn projection_note(ds: &Dataset, back: &Dataset) -> Result<Option<String>> {
    let (mut count, mut first, mut largest) = (0usize, 0usize, 0.0_f64);
    for (k, (f, g)) in ds.features.rows().zip(back.features.rows()).enumerate() {
        crate::progress::check()?;
        let (p, q) = (geometry_parts(f), geometry_parts(g));
        if same_coords(&p, &q, 0.0) {
            continue;
        }
        if count == 0 {
            first = k + 1;
        }
        count += 1;
        for (a, b) in p.iter().flatten().zip(q.iter().flatten()) {
            largest = largest.max((a.x - b.x).abs()).max((a.y - b.y).abs());
        }
    }
    Ok((count > 0).then(|| {
        format!(
            "shapes with projection round-off: {count} (the first, feature {first}); the largest coordinate difference is {largest:e} degrees"
        )
    }))
}

/// Why `back`, the layer `ds` written to a Shapefile and read again, isn't `ds`, or `None` when
/// it is: the same fields, features, values ([`same_value`]) and shapes within `tolerance`.
/// Counts the values and shapes that differ and names the first of each.
fn same_rows(ds: &Dataset, back: &Dataset, tolerance: f64) -> Option<String> {
    let names = |d: &Dataset| d.fields.iter().map(|f| f.name.clone()).collect::<Vec<_>>();
    if names(ds) != names(back) {
        return Some(format!("its fields would read back as {}", names_list(&names(back))));
    }
    if ds.features.len() != back.features.len() {
        return Some(format!("its {} features would read back as {}", ds.features.len(), back.features.len()));
    }
    let (mut values, mut first_value, mut shapes, mut first_shape) = (0usize, None, 0usize, None);
    for (k, (f, g)) in ds.features.rows().zip(back.features.rows()).enumerate() {
        for (field, (a, b)) in ds.fields.iter().zip(f.values().zip(g.values())) {
            if !same_value(field.ty, a, b) {
                values += 1;
                first_value.get_or_insert((k, field.name.clone(), a.to_value(), b.to_value()));
            }
        }
        // Points are compared as parts of one point each, so a point and a multipoint of one agree.
        let (p, q) = (geometry_parts(f), geometry_parts(g));
        let grouping = |g: Option<&Geometry>| match g {
            Some(Geometry::Polygon(polys)) => Some(polys.iter().map(Vec::len).collect::<Vec<_>>()),
            _ => None,
        };
        if grouping(f.geometry().as_deref()) != grouping(g.geometry().as_deref()) || !same_coords(&p, &q, tolerance) {
            shapes += 1;
            first_shape.get_or_insert(k);
        }
    }
    let mut out = Vec::new();
    if let Some((k, name, a, b)) = first_value {
        let show = |v: &Value| if v.is_null() { "empty".to_string() } else { shown(v.to_string().as_bytes()) };
        out.push(format!(
            "{values} values would read back otherwise (the first, feature {} of '{}': {} as {})",
            k + 1,
            crate::io::dbf_notice_name(&name),
            show(&a),
            show(&b)
        ));
    }
    if let Some(k) = first_shape {
        out.push(format!("{shapes} shapes would read back otherwise (the first, feature {})", k + 1));
    }
    (!out.is_empty()).then(|| out.join("; "))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Coord, Field, GeometryType};

    /// A part just above a growth boundary needs one part's storage, rather than double capacity.
    #[test]
    fn original_part_buffer_follows_the_file_length() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("part.dbf");
        let len = 1024 * 1024 + 1;
        std::fs::File::create(&path).unwrap().set_len(len as u64).unwrap();
        let bytes = read_part(&path, crate::io::shapefile_size_error).unwrap().unwrap();
        assert_eq!(bytes.len(), len);
        assert!(bytes.capacity() <= len + 4096, "{} bytes reserved for a {len}-byte part", bytes.capacity());
    }

    /// A layer held in the file's own system (#2032 C2) is written as it is held; one held in
    /// another is converted from it, without matching the file as read in longitude/latitude.
    #[test]
    fn a_layer_held_in_the_files_system_is_written_as_it_is() {
        let (utm, etrs) = (Crs::Epsg(32632), Crs::Epsg(25832));
        let at = Coord::new(500_000.0, 5_400_000.0);
        let mut ds = Dataset::new("held", GeometryType::Point, vec![]);
        ds.push(Some(Geometry::Point(at)), vec![]);
        ds.held_in = utm;
        let same = in_file(&ds, Some(utm), None).unwrap();
        assert!(matches!(same, std::borrow::Cow::Borrowed(_)));
        let other = in_file(&ds, Some(etrs), Some(&ds)).unwrap();
        assert_eq!(other.features[0].geometry, Some(Geometry::Point(utm.to(etrs).unwrap().point(at).unwrap())));
        assert_eq!(other.coord_crs(), etrs);
    }

    /// A small polygon layer of parcels with an owner, an area with decimals and a count.
    fn parcels() -> Dataset {
        let mut ds = Dataset::new(
            "parcels",
            GeometryType::Polygon,
            vec![Field::new("OWNER", FieldType::Text), Field::new("ACRES", FieldType::Double), Field::new("UNITS", FieldType::Integer)],
        );
        let square = |x: f64| {
            Geometry::Polygon(vec![vec![vec![
                Coord::new(x, 35.0),
                Coord::new(x, 35.1),
                Coord::new(x + 0.1, 35.1),
                Coord::new(x + 0.1, 35.0),
                Coord::new(x, 35.0),
            ]]])
        };
        ds.push(Some(square(-90.0)), vec![Value::Text("Smith".into()), Value::Float(1.25), Value::Int(2)]);
        ds.push(Some(square(-89.8)), vec![Value::Text("Jones".into()), Value::Float(0.5), Value::Int(1)]);
        ds
    }

    /// Writes `ds` as a Shapefile at `path` and reads it back with its sync record.
    fn written(ds: &Dataset, path: &Path) -> (Dataset, Synced) {
        crate::io::write_path(ds, path).unwrap();
        read(path)
    }

    /// Reads the Shapefile at `path` with its sync record, as Add Data does.
    fn read(path: &Path) -> (Dataset, Synced) {
        let (read, files) = FileSync::around(path, || crate::io::read_path(path).unwrap()).unwrap();
        let rows = crate::sync::rows_digest(&read.0).unwrap();
        (read.0, Synced { files: files.unwrap(), rows, native: None })
    }

    /// Publishing must refuse a skipped FIFO spelling without waiting for a pipe writer.
    #[cfg(unix)]
    #[test]
    fn publish_cpg_fifo_does_not_block() {
        use std::process::Command;
        if std::env::var_os("RUSTGIS_PUBLISH_CPG_CHILD").is_some() {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("parcels.shp");
            written(&parcels(), &path);
            std::fs::remove_file(path.with_extension("cpg")).unwrap();
            assert!(Command::new("mkfifo").arg(path.with_extension("cpg")).status().unwrap().success());
            // The two spellings are distinct only on a case-sensitive filesystem.
            if path.with_extension("CPG").exists() {
                return;
            }
            std::fs::write(path.with_extension("CPG"), b"UTF-8").unwrap();
            let (mut ds, sync) = read(&path);
            assert!(sync.files.changed(&path).unwrap().is_empty());
            ds.features.set_value(0, 0, Value::Text("Smyth".into()));
            let before = std::fs::read(path.with_extension("dbf")).unwrap();
            let error = shapefile(&ds, &path, &sync).err().unwrap().to_string();
            assert!(error.contains("regular file"), "{error}");
            assert_eq!(std::fs::read(path.with_extension("dbf")).unwrap(), before);
            return;
        }
        let mut child = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "publish::tests::publish_cpg_fifo_does_not_block", "--nocapture"])
            .env("RUSTGIS_PUBLISH_CPG_CHILD", "1")
            .spawn()
            .unwrap();
        let until = std::time::Instant::now() + std::time::Duration::from_secs(3);
        loop {
            if let Some(status) = child.try_wait().unwrap() {
                assert!(status.success());
                break;
            }
            if std::time::Instant::now() >= until {
                child.kill().unwrap();
                child.wait().unwrap();
                panic!("Publish blocked on a CPG FIFO");
            }
            std::thread::sleep(std::time::Duration::from_millis(10)); // test-wait: bound the child when a FIFO blocks Publish; no completion signal on failure.
        }
    }

    /// A layer read with an encoding given for it is written in that encoding, and the `.cpg`
    /// that said another now names it, so the file reads back right without the encoding given
    /// again; the change is said.
    #[test]
    fn a_layer_read_with_a_given_encoding_is_saved_with_a_cpg_naming_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        written(&parcels(), &path);
        std::fs::write(path.with_extension("cpg"), b"UTF-8").unwrap();
        let (mut ds, sync) = read(&path);
        // Its ASCII text reads the same in Shift_JIS, as the file the encoding was given for.
        ds.dbf_encoding = Some("932".into());
        ds.features.set_value(0, 0, Value::Text("東京".into()));
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(std::fs::read(path.with_extension("cpg")).unwrap(), b"932");
        assert!(published.notes.iter().any(|n| n.contains("its .cpg now says 932")), "{:?}", published.notes);
        let (again, _) = crate::io::read_path(&path).unwrap();
        assert_eq!(again.value(0, 0), &Value::Text("東京".into()));
    }

    /// A file that reads back as the layer is, to the bit, takes the layer's digests made before;
    /// one that reads back otherwise (an empty text, which a Shapefile can't tell from no value,
    /// reads back as none) is hashed as it reads. Either way the record is the file's as it reads.
    #[test]
    fn a_file_read_back_to_the_bit_takes_the_layers_digests() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        for (value, same) in [(Value::Text("Jones".into()), true), (Value::Text(String::new()), false)] {
            let (mut ds, sync) = written(&parcels(), &path);
            ds.features.set_value(0, 0, value);
            let known = crate::sync::Known::of(&ds, true).unwrap();
            let published = shapefile_known(&known, &path, &sync).unwrap();
            let (again, _) = crate::io::read_path(&path).unwrap();
            assert_eq!((published.rows, published.native), crate::sync::digests(&again).unwrap());
            assert_eq!(Some(published.rows) == known.rows(), same);
        }
    }

    /// An edit is written back: the file reads as the layer, keeps its columns and `.prj`, and
    /// its new record matches the files as they are.
    #[test]
    fn an_edit_is_written_back_and_the_file_keeps_its_columns() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        let prj = std::fs::read(path.with_extension("prj")).unwrap();
        let columns = crate::dbf::raw_table(&std::fs::read(path.with_extension("dbf")).unwrap()).unwrap().columns;
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        let (back, _) = crate::io::read_path(&path).unwrap();
        assert_eq!(back.features.iter().next().unwrap().attrs[0], Value::Text("Smyth".into()));
        assert_eq!(std::fs::read(path.with_extension("prj")).unwrap(), prj);
        assert_eq!(crate::dbf::raw_table(&std::fs::read(path.with_extension("dbf")).unwrap()).unwrap().columns, columns);
        assert!(published.files.changed(&path).unwrap().is_empty());
        // Only the reusable lock sidecar remains; no staged or backup parts.
        let names: Vec<_> = std::fs::read_dir(dir.path()).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        assert!(names.iter().all(|n| !n.starts_with('.') || n == ".parcels.shp.rustgis-lock"), "{names:?}");
    }

    /// A `.prj` with a vertical system after its own (#4785), or a compound system (#4859), names
    /// the layer's system, so an edit keeps the file's `.prj` as it is. One replaced by another
    /// system's says what it loses.
    #[test]
    fn an_edit_keeps_a_prj_with_a_vertical_system_after_its_own() {
        for compound in [false, true] {
            an_edit_keeps_a_prj_with_heights(compound);
        }
    }

    fn an_edit_keeps_a_prj_with_heights(compound: bool) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path_in(&parcels(), &path, Crs::Epsg(32615)).unwrap();
        let mut prj = std::fs::read(path.with_extension("prj")).unwrap();
        if compound {
            let mut whole = br#"COMPD_CS["UTM 15N + NAVD_1988","#.to_vec();
            whole.extend_from_slice(&prj);
            whole.extend_from_slice(br#",VERT_CS["NAVD_1988",VERT_DATUM["North_American_Vertical_Datum_1988",2005],UNIT["Meter",1.0]]]"#);
            prj = whole;
        } else {
            prj.extend_from_slice(br#",VERTCS["NAVD_1988",VDATUM["North_American_Vertical_Datum_1988"],UNIT["Meter",1.0]]"#);
        }
        std::fs::write(path.with_extension("prj"), &prj).unwrap();
        let (mut ds, sync) = read(&path);
        assert_eq!(ds.crs, Some(Crs::Epsg(32615)));
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        assert_eq!(std::fs::read(path.with_extension("prj")).unwrap(), prj);

        let (ds, sync) = read(&path);
        assert_eq!(ds.value(0, 0), &Value::Text("Smyth".into()));
        let defined = crate::io::define_projection(&ds, Crs::WebMercator).unwrap();
        let published = shapefile(&defined, &path, &sync).unwrap();
        let lost: Vec<_> = published.notes.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).collect();
        assert!(matches!(lost[..], [n] if n.contains("'NAVD_1988'")), "{:?}", published.notes);
    }

    /// A shortest decimal padded with zeros must not acquire binary floating-point digits
    /// when another attribute changes; source record identity survives deletion and reordering.
    #[test]
    fn publish_keeps_untouched_decimal_cells_after_edits_and_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        let mut dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        let table = crate::dbf::raw_table(&dbf).unwrap();
        let (width, owner) = (usize::from(table.columns[1].len), usize::from(table.columns[0].len));
        let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
        let stride = usize::from(u16::from_le_bytes([dbf[10], dbf[11]]));
        let literals = ["4643007.423513590000000", "1.250000000000000"].map(|s| format!("{s:>width$}").into_bytes());
        assert!(literals.iter().all(|literal| literal.len() == width));
        for (row, literal) in literals.iter().enumerate() {
            let at = header + row * stride + 1 + owner;
            dbf[at..at + width].copy_from_slice(literal);
        }
        std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
        let (mut ds, sync) = read(&path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows.reverse();
        rows[0].attrs[0] = Value::Text("Jonas".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        let after = std::fs::read(path.with_extension("dbf")).unwrap();
        let raw = crate::dbf::raw_table(&after).unwrap();
        assert_eq!(raw.rows()[0][1], literals[1]);
        assert_eq!(raw.rows()[1][1], literals[0]);
        assert_eq!(published.read.features.value(0, 0), &Value::Text("Jonas".into()));
        let (mut ds, sync) = read(&path);
        ds.features = ds.features.iter().skip(1).cloned().collect::<Vec<_>>().into();
        shapefile(&ds, &path, &sync).unwrap();
        let after = std::fs::read(path.with_extension("dbf")).unwrap();
        let raw = crate::dbf::raw_table(&after).unwrap();
        assert_eq!(raw.len(), 1);
        assert_eq!(raw.rows()[0][1], literals[0]);
    }

    /// Numbers a `.dbf` holds in exponent notation, as ArcGIS writes its float columns
    /// (`F(19,11)`, `  1.00000000000e+06`), are the numbers they say (#4163): an edit elsewhere
    /// publishes, each column keeps its type, width and decimals, untouched cells keep their bytes,
    /// and an edited number too long for the column in fixed-point text is written in exponent
    /// notation. A number that isn't finite is still refused, not written empty.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn numbers_in_exponent_notation_publish_as_the_numbers_they_are() {
        use shapefile::dbase::{FieldValue, Record, TableWriterBuilder};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("zones.shp");
        // `area` is `F(19,11)`; `size` an `N(19,11)` in the same notation, whose numbers also fit
        // it in fixed-point text. `2.5e+08` doesn't: it takes 21 characters with 11 decimals.
        let cells = [["1.00000000000e+06", "1.5E+03"], ["2.50000000000e+08", "-2.0e-05"], ["-2.00000000000e-05", "1.59901749900e+05"]];
        let values = [[1.0e6, 1.5e3], [2.5e8, -2.0e-5], [-2.0e-5, 159_901.749_9]];
        {
            let table = TableWriterBuilder::new()
                .add_character_field("name".try_into().unwrap(), 10)
                .add_numeric_field("area".try_into().unwrap(), 19, 11)
                .add_numeric_field("size".try_into().unwrap(), 19, 11);
            let mut w = shapefile::Writer::from_path(&path, table).unwrap();
            for x in 0..3u8 {
                let mut r = Record::default();
                r.insert("name".into(), FieldValue::Character(Some(format!("z{x}"))));
                r.insert("area".into(), FieldValue::Numeric(Some(0.0)));
                r.insert("size".into(), FieldValue::Numeric(Some(0.0)));
                w.write_shape_and_record(&shapefile::Point::new(f64::from(x), 1.0), &r).unwrap();
            }
        }
        let dbf_path = path.with_extension("dbf");
        let mut dbf = std::fs::read(&dbf_path).unwrap();
        dbf[32 + 32 + 11] = b'F';
        let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
        let stride = usize::from(u16::from_le_bytes([dbf[10], dbf[11]]));
        let padded = |s: &str| format!("{s:>19}").into_bytes();
        let at = |row: usize, column: usize| header + row * stride + 1 + 10 + column * 19;
        for (row, pair) in cells.iter().enumerate() {
            for (column, text) in pair.iter().enumerate() {
                dbf[at(row, column)..at(row, column) + 19].copy_from_slice(&padded(text));
            }
        }
        std::fs::write(&dbf_path, &dbf).unwrap();
        let columns = crate::dbf::raw_table(&dbf).unwrap().columns;

        let (mut ds, sync) = read(&path);
        for (row, pair) in values.iter().enumerate() {
            for (column, value) in pair.iter().enumerate() {
                assert_eq!(ds.value(row, column + 1).as_f64(), Some(*value), "record {}, {}", row + 1, cells[row][column]);
            }
        }
        // Streamed, as a large file is read, they are the same numbers.
        let streamed = crate::source::materialize(&crate::source::shp::ShpSource::open_path(&path, "zones").unwrap()).unwrap().0;
        assert!((0..3).all(|row| (1..3).all(|column| streamed.value(row, column) == ds.value(row, column))));
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Z0".into());
        rows[2].attrs[1] = Value::Float(3.5e8);
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        let after = std::fs::read(&dbf_path).unwrap();
        let raw = crate::dbf::raw_table(&after).unwrap();
        assert_eq!(raw.columns, columns);
        for (row, pair) in cells.iter().enumerate() {
            for (column, text) in pair.iter().enumerate().filter(|&(column, _)| (row, column) != (2, 0)) {
                assert_eq!(raw.rows()[row][column + 1], padded(text));
            }
        }
        assert_eq!(raw.rows()[2][1], padded("3.50000000000e+08"));
        let (back, _) = crate::io::read_path(&path).unwrap();
        assert_eq!(back.value(2, 1).as_f64(), Some(3.5e8));
        assert_eq!(back.value(1, 1).as_f64(), Some(2.5e8));

        // Exported to a new file, its numbers come through, in new columns' fixed-point text.
        let exported = dir.path().join("exported.shp");
        crate::io::write_path(&back, &exported).unwrap();
        let (again, _) = crate::io::read_path(&exported).unwrap();
        for row in 0..3 {
            for column in 1..3 {
                assert_eq!(again.value(row, column).as_f64(), back.value(row, column).as_f64(), "record {}, column {column}", row + 1);
            }
        }

        // A whole number past 2^53 would be held only rounded in either notation: it's refused.
        let (mut ds, sync) = read(&path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[1].attrs[1] = Value::Int(1_000_000_000_000_000_001);
        ds.features = rows.into();
        assert!(shapefile(&ds, &path, &sync).is_err(), "1000000000000000001 was published as 1.00000000000e+18");
        assert_eq!(std::fs::read(&dbf_path).unwrap(), after);

        // A number that isn't finite reads as empty, which publishing would write: it's refused.
        let mut dbf = after;
        dbf[at(0, 1)..at(0, 1) + 19].copy_from_slice(&padded("1.0e+999"));
        std::fs::write(&dbf_path, &dbf).unwrap();
        let (ds, sync) = read(&path);
        assert_eq!(ds.value(0, 2), &Value::Null);
        let Err(refused) = shapefile(&ds, &path, &sync).map(|_| ()) else { panic!("a number read as empty was published") };
        let refused = refused.to_string();
        assert!(refused.contains("1 values would change") && refused.contains("1.0e+999"), "{refused}");
    }

    /// A number's text is the decimal it says whatever its notation; text that isn't a number,
    /// or an exponent longer than a finite number has, is left as its bytes.
    #[test]
    fn a_number_is_the_same_in_fixed_point_and_exponent_notation() {
        let same = |a: &str, b: &str| cell(b'F', a.as_bytes()) == cell(b'F', b.as_bytes());
        for (a, b) in [
            ("1000000.00000000000", "  1.00000000000e+06"),
            ("1500", "1.5E+03"),
            ("-0.00002000000", "-2.0e-05"),
            ("0.0035", "35e-4"),
            ("-003.50", "-3.5E+00"),
            ("159901.7499", "1.59901749900e+05"),
            ("0", "-0.0e+05"),
            ("12", "0.12e2"),
        ] {
            assert!(same(a, b), "{a} and {b}");
        }
        for (a, b) in [("1500", "1.5e+02"), ("-2.0e-05", "2.0e-05"), ("15", "1.5"), ("10", "1")] {
            assert!(!same(a, b), "{a} and {b}");
        }
        for text in ["1e", "1e+", "e5", "1.5e+0x", "1e+12345", "1.5e3.0"] {
            assert!(matches!(cell(b'F', text.as_bytes()), Cell::Bytes(_)), "{text}");
        }
    }

    /// A table named in upper case (`parcels.DBF`) is written back under that name, and an edit
    /// made to it afterwards outside RustGIS is seen.
    #[test]
    fn an_upper_case_table_is_published_under_its_own_name() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        let upper = path.with_extension("DBF");
        std::fs::rename(path.with_extension("dbf"), &upper).unwrap();
        // On a case-insensitive file system the two names are one file; nothing to check there.
        if path.with_extension("dbf").exists() {
            return;
        }
        let (mut ds, sync) = read(&path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(!path.with_extension("dbf").exists());
        let (back, _) = crate::io::read_path(&path).unwrap();
        assert_eq!(back.features.iter().next().unwrap().attrs[0], Value::Text("Smyth".into()));
        assert!(published.files.changed(&path).unwrap().is_empty());
        let mut bytes = std::fs::read(&upper).unwrap();
        let last = bytes.len() - 2;
        bytes[last] ^= 1;
        std::fs::write(&upper, bytes).unwrap();
        assert_eq!(published.files.changed(&path).unwrap(), ["parcels.DBF"]);
    }

    /// A Shapefile spelled all in upper case (`ROADS.SHP`, `.SHX`, `.DBF`, `.PRJ`) gets each
    /// part written back under its own name: no lower-case `.shx` or `.prj` beside the old
    /// ones, an index that matches the records, and no note of a new system when the system is
    /// the same. One spelled in lower case keeps its names too. Meaningful where the file system
    /// tells cases apart; elsewhere it checks the names the parts keep.
    #[test]
    fn an_upper_case_shapefile_is_published_under_its_own_names() {
        for (stem, ext) in [("ROADS", "SHP"), ("roads", "shp")] {
            for code in [None, Some("EPSG:32616")] {
                let dir = tempfile::tempdir().unwrap();
                let lower = dir.path().join(format!("{stem}.shp"));
                let mut ds = parcels();
                ds.crs = code.map(|c| Crs::parse(c).unwrap());
                crate::io::write_path_in(&ds, &lower, ds.crs.unwrap_or(Crs::LonLat)).unwrap();
                let path = dir.path().join(format!("{stem}.{ext}"));
                for name in file_names(dir.path()) {
                    let (base, part) = name.rsplit_once('.').unwrap();
                    let spelled = if ext == "SHP" { part.to_ascii_uppercase() } else { part.to_ascii_lowercase() };
                    std::fs::rename(dir.path().join(&name), dir.path().join(format!("{base}.{spelled}"))).unwrap();
                }
                let before = file_names(dir.path());
                assert!(
                    ["SHX", "DBF", "PRJ"]
                        .iter()
                        .all(|e| before.contains(&format!("{stem}.{}", if ext == "SHP" { e.to_string() } else { e.to_ascii_lowercase() }))),
                    "{before:?}"
                );
                let (mut ds, sync) = read(&path);
                // One record fewer: the index must be written again to match.
                let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
                ds.features = rows.into();
                let published = shapefile(&ds, &path, &sync).unwrap();
                assert!(published.notes.iter().all(|n| !n.contains("now says")), "{stem} {code:?}: {:?}", published.notes);
                assert_eq!(file_names(dir.path()), before, "{stem} {code:?}");
                let shx = dir.path().join(format!("{stem}.{}", if ext == "SHP" { "SHX" } else { "shx" }));
                assert_eq!(std::fs::read(&shx).unwrap().len(), 100 + 8, "{stem} {code:?}");
                let (back, _) = crate::io::read_path(&path).unwrap();
                assert_eq!(back.features.len(), 1, "{stem} {code:?}");
                assert_eq!(back.crs, ds.crs, "{stem} {code:?}");
                assert!(published.files.changed(&path).unwrap().is_empty(), "{stem} {code:?}");
            }
        }
    }

    /// The names of the files in `dir`, but for hidden ones (the publisher's lock).
    fn file_names(dir: &Path) -> std::collections::BTreeSet<String> {
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).filter(|n| !n.starts_with('.')).collect()
    }

    /// Writes `parcels()` as `ROADS.SHP` in `dir` with its other parts' extensions spelled by
    /// `spell`, and returns the `.shp`'s path.
    fn roads(dir: &Path, crs: Option<Crs>, spell: fn(&str) -> String) -> PathBuf {
        let lower = dir.join("ROADS.shp");
        let mut ds = parcels();
        ds.crs = crs;
        crate::io::write_path_in(&ds, &lower, crs.unwrap_or(Crs::LonLat)).unwrap();
        for name in file_names(dir) {
            let (base, ext) = name.rsplit_once('.').unwrap();
            let ext = if ext.eq_ignore_ascii_case("shp") { "SHP".to_string() } else { spell(ext) };
            std::fs::rename(dir.join(&name), dir.join(format!("{base}.{ext}"))).unwrap();
        }
        dir.join("ROADS.SHP")
    }

    /// A record made where the file system ignores case can name `ROADS.shx` for `ROADS.SHX`:
    /// there the same file by its size and hash, so the layer still publishes, under the names
    /// the files have. Where case is told apart, those names are other files, so it is refused.
    #[test]
    fn a_record_naming_its_parts_in_another_case_still_publishes() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), Some(Crs::parse("EPSG:32616").unwrap()), |e| e.to_ascii_uppercase());
        let before = file_names(dir.path());
        let (mut ds, mut sync) = read(&path);
        for (name, _) in &mut sync.files.files {
            if let Some((base, ext)) = name.rsplit_once('.')
                && ext != "SHP"
            {
                *name = format!("{base}.{}", ext.to_ascii_lowercase());
            }
        }
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        if !crate::sidecar::tests::ignores_case(dir.path()) {
            assert!(!sync.files.changed(&path).unwrap().is_empty());
            assert!(shapefile(&ds, &path, &sync).is_err());
            assert_eq!(file_names(dir.path()), before);
            return;
        }
        assert!(sync.files.changed(&path).unwrap().is_empty());
        assert!(sync.files.resized(&path).is_empty());
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        assert_eq!(file_names(dir.path()), before);
    }

    /// Where case is told apart, a part that appears under a new spelling beside the one
    /// recorded (`ROADS.dbf` beside `ROADS.DBF`, even with the same bytes) is a new file the
    /// reader would take: refused when there before the publish, and when it appears while the
    /// layer is written.
    #[test]
    fn a_new_spelling_of_a_part_is_refused_where_case_is_told_apart() {
        struct Plant(PathBuf, std::sync::atomic::AtomicBool);
        impl crate::progress::Probe for Plant {
            fn cancelled(&self) -> bool {
                use std::sync::atomic::Ordering;
                let staged = std::fs::read_dir(&self.0).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp"));
                if staged && !self.1.swap(true, Ordering::SeqCst) {
                    std::fs::copy(self.0.join("ROADS.DBF"), self.0.join("ROADS.dbf")).unwrap();
                }
                false
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let dir = tempfile::tempdir().unwrap();
        if crate::sidecar::tests::ignores_case(dir.path()) {
            return;
        }
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        let (mut ds, sync) = read(&path);
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        std::fs::copy(dir.path().join("ROADS.DBF"), dir.path().join("ROADS.dbf")).unwrap();
        let e = shapefile(&ds, &path, &sync).err().expect("a new spelling is a change").to_string();
        assert!(e.contains("ROADS.dbf") && e.contains("changed since the layer was read"), "{e}");
        std::fs::remove_file(dir.path().join("ROADS.dbf")).unwrap();
        let shp = std::fs::read(&path).unwrap();
        let planted = std::sync::Arc::new(Plant(dir.path().to_path_buf(), std::sync::atomic::AtomicBool::new(false)));
        let e = {
            let _probe = crate::progress::install(Some(planted.clone()));
            shapefile(&ds, &path, &sync).err().expect("a new spelling while writing is refused").to_string()
        };
        assert!(planted.1.load(std::sync::atomic::Ordering::SeqCst));
        assert!(e.contains("while the layer was written") || e.contains("would be read instead"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), shp);
    }

    /// Where case is told apart, another `.shp` of the name in another case (`ROADS.shp`) put
    /// there while the layer is written refuses the publish, with the file as it was.
    #[test]
    fn a_shp_in_another_case_that_appears_while_writing_is_refused() {
        struct Plant(PathBuf, std::sync::atomic::AtomicBool);
        impl crate::progress::Probe for Plant {
            fn cancelled(&self) -> bool {
                use std::sync::atomic::Ordering;
                let staged = std::fs::read_dir(&self.0).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp"));
                if staged && !self.1.swap(true, Ordering::SeqCst) {
                    std::fs::copy(self.0.join("ROADS.SHP"), self.0.join("ROADS.shp")).unwrap();
                }
                false
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let dir = tempfile::tempdir().unwrap();
        if crate::sidecar::tests::ignores_case(dir.path()) {
            return;
        }
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        let (mut ds, sync) = read(&path);
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        let shp = std::fs::read(&path).unwrap();
        let planted = std::sync::Arc::new(Plant(dir.path().to_path_buf(), std::sync::atomic::AtomicBool::new(false)));
        let e = {
            let _probe = crate::progress::install(Some(planted.clone()));
            shapefile(&ds, &path, &sync).err().expect("another .shp while writing is refused").to_string()
        };
        assert!(planted.1.load(std::sync::atomic::Ordering::SeqCst));
        assert!(e.contains("ROADS.shp appeared while the layer was written"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), shp);
    }

    /// Where case is told apart, reading `ROADS.SHP` beside another Shapefile `ROADS.shp` takes
    /// the parts spelled in its own case (`ROADS.DBF`, not `ROADS.dbf`) and says the other is
    /// there.
    #[test]
    fn reading_beside_a_shp_of_the_name_in_another_case_says_so() {
        let dir = tempfile::tempdir().unwrap();
        if crate::sidecar::tests::ignores_case(dir.path()) {
            return;
        }
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        let other = tempfile::tempdir().unwrap();
        let mut one = parcels();
        let rows: Vec<_> = one.features.iter().skip(1).cloned().collect();
        one.features = rows.into();
        crate::io::write_path(&one, &other.path().join("x.shp")).unwrap();
        for ext in ["shp", "shx", "dbf"] {
            std::fs::copy(other.path().join(format!("x.{ext}")), dir.path().join(format!("ROADS.{ext}"))).unwrap();
        }
        let (ds, report) = crate::io::read_path(&path).unwrap();
        let owners: Vec<_> = ds.features.iter().map(|f| f.attrs[0].clone()).collect();
        assert_eq!(owners, [Value::Text("Smith".into()), Value::Text("Jones".into())]);
        assert!(report.messages.iter().any(|m| m.contains("ROADS.shp is there too") && m.contains("ROADS.DBF")), "{:?}", report.messages);
        let source = crate::source::shp::ShpSource::open_path(&path, "roads").unwrap();
        let notes = &crate::source::FeatureSource::info(&source).notes;
        assert!(notes.iter().any(|m| m.contains("ROADS.shp is there too")), "{notes:?}");
    }

    /// Beside `ROADS.SHP`, parts spelled in lower case keep their names when published, also
    /// where the file system ignores case (where `ROADS.SHX` would find `ROADS.shx` too).
    #[test]
    fn lower_case_parts_beside_an_upper_case_shp_keep_their_names() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_lowercase());
        let before = file_names(dir.path());
        assert!(before.contains("ROADS.shx") && before.contains("ROADS.cpg"), "{before:?}");
        let (mut ds, sync) = read(&path);
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(file_names(dir.path()), before);
        assert_eq!(std::fs::read(dir.path().join("ROADS.shx")).unwrap().len(), 100 + 8);
    }

    /// Saving over an upper-case Shapefile writes each part under its own name, with no
    /// lower-case copy beside it, and removes its spatial index, which would no longer match.
    #[test]
    fn saving_over_an_upper_case_shapefile_leaves_no_lower_case_parts() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        let before = file_names(dir.path());
        std::fs::write(dir.path().join("ROADS.QIX"), b"old index").unwrap();
        let mut ds = parcels();
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        let (_, _, notes) = crate::io::write_path_to(&ds, &path, Crs::LonLat, &Default::default()).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert_eq!(file_names(dir.path()), before);
        assert_eq!(std::fs::read(dir.path().join("ROADS.SHX")).unwrap().len(), 100 + 8);
        assert_eq!(crate::io::read_path(&path).unwrap().0.features.len(), 1);
    }

    /// A probe that runs `plant` on the folder once the parts are staged (a `.tmp` beside them),
    /// as another program writing there meanwhile would.
    struct OnStaged(PathBuf, fn(&Path), std::sync::atomic::AtomicBool);

    impl crate::progress::Probe for OnStaged {
        fn cancelled(&self) -> bool {
            use std::sync::atomic::Ordering;
            let staged = std::fs::read_dir(&self.0).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp"));
            if staged && !self.2.swap(true, Ordering::SeqCst) {
                (self.1)(&self.0);
            }
            false
        }
        fn begin(&self, _: u64) {}
        fn advance(&self, _: u64) {}
    }

    /// Runs `f` with an [`OnStaged`] probe planting `plant` in `dir`, and says whether it planted.
    fn planting<T>(dir: &Path, plant: fn(&Path), f: impl FnOnce() -> T) -> (T, bool) {
        let probe = std::sync::Arc::new(OnStaged(dir.to_path_buf(), plant, std::sync::atomic::AtomicBool::new(false)));
        let out = {
            let _probe = crate::progress::install(Some(probe.clone()));
            f()
        };
        (out, probe.2.load(std::sync::atomic::Ordering::SeqCst))
    }

    /// A spatial index that can't be removed once a Shapefile is saved over or published is
    /// said, as it no longer matches the file; one removed says nothing.
    #[test]
    fn a_spatial_index_that_cannot_be_removed_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        let qix = dir.path().join("ROADS.QIX");
        let mut ds = parcels();
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        std::fs::write(&qix, b"old index").unwrap();
        crate::io::KEEP_STALE.set(true);
        let saved = crate::io::write_path_to(&ds, &path, Crs::LonLat, &Default::default());
        crate::io::KEEP_STALE.set(false);
        let (_, _, notes) = saved.unwrap();
        assert!(qix.exists());
        assert_eq!(notes.first().and_then(|n| n.loss), Some(crate::loss::LossCode::ChangedStaleSidecar));
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert!(
            notes[0].contains("1 old spatial index could not be removed and no longer matches the file written (ROADS.QIX)"),
            "{notes:?}"
        );
        let (_, _, notes) = crate::io::write_path_to(&ds, &path, Crs::LonLat, &Default::default()).unwrap();
        assert!(notes.is_empty() && !qix.exists(), "{notes:?}");
        // Publishing.
        std::fs::write(&qix, b"old index").unwrap();
        let (mut ds, sync) = read(&path);
        ds.features.set_value(0, 0, Value::Text("Smyth".into()));
        crate::io::KEEP_STALE.set(true);
        let published = shapefile(&ds, &path, &sync);
        crate::io::KEEP_STALE.set(false);
        let published = published.unwrap();
        assert!(
            published
                .notes
                .iter()
                .any(|n| n.loss == Some(crate::loss::LossCode::ChangedStaleSidecar)
                    && n.contains("1 old spatial index could not be removed")),
            "{:?}",
            published.notes
        );
        let (mut ds, sync) = read(&path);
        ds.features.set_value(0, 0, Value::Text("Smith".into()));
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.iter().all(|n| !n.contains("spatial index")) && !qix.exists(), "{:?}", published.notes);
    }

    /// In a system no `.prj` can describe, a `.prj` another program puts there while the file is
    /// saved refuses the save, with nothing written; without one the save goes through.
    #[test]
    fn a_prj_that_appears_while_saving_without_one_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        std::fs::remove_file(dir.path().join("ROADS.PRJ")).unwrap();
        let gnomonic = Crs::parse("+proj=gnom +lat_0=35 +lon_0=-90 +datum=WGS84 +units=m +no_defs").unwrap();
        let shp = std::fs::read(&path).unwrap();
        let (saved, planted) = planting(
            dir.path(),
            |d| std::fs::write(d.join("ROADS.PRJ"), crate::io::WGS84_PRJ).unwrap(),
            || crate::io::write_path_to(&parcels(), &path, gnomonic, &Default::default()),
        );
        assert!(planted);
        let e = saved.expect_err("a .prj that appeared is refused").to_string();
        assert!(e.contains("ROADS.PRJ appeared while it was written, and would go on saying another system"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), shp);
        std::fs::remove_file(dir.path().join("ROADS.PRJ")).unwrap();
        let (_, _, notes) = crate::io::write_path_to(&parcels(), &path, gnomonic, &Default::default()).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
    }

    /// Beside a file with no `.prj`, a record from before #1958 names one missing in lower case;
    /// a `.PRJ` another program puts there while the layer is published refuses the publish
    /// rather than being kept beside a file it doesn't describe. Without one, the publish goes
    /// through.
    #[test]
    fn a_prj_added_while_publishing_with_an_older_record_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        std::fs::remove_file(dir.path().join("ROADS.PRJ")).unwrap();
        let older = |sync: &mut Synced| {
            sync.files.every_spelling = false;
            let entry = sync.files.files.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case("ROADS.PRJ")).unwrap();
            *entry = ("ROADS.prj".into(), None);
        };
        let (mut ds, mut sync) = read(&path);
        older(&mut sync);
        ds.features.set_value(0, 0, Value::Text("Smyth".into()));
        let shp = std::fs::read(&path).unwrap();
        let (published, planted) =
            planting(dir.path(), |d| std::fs::write(d.join("ROADS.PRJ"), crate::io::WGS84_PRJ).unwrap(), || shapefile(&ds, &path, &sync));
        assert!(planted);
        let e = published.err().expect("a .PRJ added meanwhile is refused").to_string();
        assert!(e.contains("ROADS.PRJ appeared while the layer was written, and would be kept beside a file it doesn't describe"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), shp);
        std::fs::remove_file(dir.path().join("ROADS.PRJ")).unwrap();
        let (mut ds, mut sync) = read(&path);
        older(&mut sync);
        ds.features.set_value(0, 0, Value::Text("Smyth".into()));
        shapefile(&ds, &path, &sync).unwrap();
        assert!(!dir.path().join("ROADS.PRJ").exists());
    }

    /// An index another program writes while a Shapefile is saved over is found again and
    /// removed, as it wouldn't match; a folder named like one is left, and nothing is said.
    #[test]
    fn an_index_written_while_saving_is_removed_and_a_folder_is_left() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        let (saved, planted) = planting(
            dir.path(),
            |d| std::fs::write(d.join("ROADS.QIX"), b"new index").unwrap(),
            || crate::io::write_path_to(&parcels(), &path, Crs::LonLat, &Default::default()),
        );
        assert!(planted);
        let (_, _, notes) = saved.unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert!(!dir.path().join("ROADS.QIX").exists());
        std::fs::create_dir(dir.path().join("ROADS.SBN")).unwrap();
        let (_, _, notes) = crate::io::write_path_to(&parcels(), &path, Crs::LonLat, &Default::default()).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
        assert!(dir.path().join("ROADS.SBN").is_dir());
        // A link at an index's name, dangling too, is removed as before.
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(dir.path().join("gone"), dir.path().join("ROADS.QIX")).unwrap();
            let (_, _, notes) = crate::io::write_path_to(&parcels(), &path, Crs::LonLat, &Default::default()).unwrap();
            assert!(notes.is_empty(), "{notes:?}");
            assert!(dir.path().join("ROADS.QIX").symlink_metadata().is_err());
            // A link to a folder is no index: left as it is, and nothing said.
            std::fs::remove_dir(dir.path().join("ROADS.SBN")).unwrap();
            std::fs::create_dir(dir.path().join("elsewhere")).unwrap();
            std::os::unix::fs::symlink(dir.path().join("elsewhere"), dir.path().join("ROADS.SBN")).unwrap();
            let (_, _, notes) = crate::io::write_path_to(&parcels(), &path, Crs::LonLat, &Default::default()).unwrap();
            assert!(notes.is_empty(), "{notes:?}");
            assert!(dir.path().join("ROADS.SBN").symlink_metadata().is_ok_and(|m| m.file_type().is_symlink()));
        }
    }

    /// A `.prj` a record from before #1958 couldn't speak for, edited while the layer is
    /// published, refuses the publish rather than being written over; left alone, the publish
    /// goes through.
    #[test]
    fn a_legacy_prj_edited_while_publishing_is_refused() {
        let older = |sync: &mut Synced| {
            sync.files.every_spelling = false;
            let entry = sync.files.files.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case("ROADS.PRJ")).unwrap();
            *entry = ("ROADS.prj".into(), None);
        };
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), Some(Crs::parse("EPSG:32616").unwrap()), |e| e.to_ascii_uppercase());
        let prj = std::fs::read(dir.path().join("ROADS.PRJ")).unwrap();
        let (mut ds, mut sync) = read(&path);
        older(&mut sync);
        ds.features.set_value(0, 0, Value::Text("Smyth".into()));
        let (published, planted) = planting(
            dir.path(),
            |d| {
                let mut bytes = std::fs::read(d.join("ROADS.PRJ")).unwrap();
                bytes.push(b' ');
                std::fs::write(d.join("ROADS.PRJ"), bytes).unwrap();
            },
            || shapefile(&ds, &path, &sync),
        );
        assert!(planted);
        let e = published.err().expect("an edited .prj is refused").to_string();
        assert!(e.contains("ROADS.PRJ changed while the layer was written"), "{e}");
        std::fs::write(dir.path().join("ROADS.PRJ"), &prj).unwrap();
        // Removed meanwhile, it is said to have been removed.
        let (mut ds, mut sync) = read(&path);
        older(&mut sync);
        ds.features.set_value(0, 0, Value::Text("Smyth".into()));
        let (published, planted) =
            planting(dir.path(), |d| std::fs::remove_file(d.join("ROADS.PRJ")).unwrap(), || shapefile(&ds, &path, &sync));
        assert!(planted);
        let e = published.err().expect("a removed .prj is refused").to_string();
        assert!(e.contains("ROADS.PRJ was removed while the layer was written"), "{e}");
        std::fs::write(dir.path().join("ROADS.PRJ"), &prj).unwrap();
        let (mut ds, mut sync) = read(&path);
        older(&mut sync);
        ds.features.set_value(0, 0, Value::Text("Smyth".into()));
        shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(std::fs::read(dir.path().join("ROADS.PRJ")).unwrap(), prj);
    }

    /// Where case is told apart, a part there under two spellings (`ROADS.dbf` beside
    /// `ROADS.DBF`) is saved over as the reader reads it, lower case first, and the other is
    /// kept, as the save says, in the words the reader uses.
    #[test]
    fn saving_over_a_part_spelled_twice_keeps_the_other_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        if crate::sidecar::tests::ignores_case(dir.path()) {
            return;
        }
        let upper = std::fs::read(dir.path().join("ROADS.DBF")).unwrap();
        std::fs::copy(dir.path().join("ROADS.DBF"), dir.path().join("ROADS.dbf")).unwrap();
        let before = file_names(dir.path());
        let mut ds = parcels();
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        let (_, _, notes) = crate::io::write_path_to(&ds, &path, Crs::LonLat, &Default::default()).unwrap();
        assert_eq!(file_names(dir.path()), before);
        assert_eq!(std::fs::read(dir.path().join("ROADS.DBF")).unwrap(), upper);
        let (back, report) = crate::io::read_path(&path).unwrap();
        assert_eq!(back.features.len(), 1);
        assert_eq!(notes.len(), 1, "{notes:?}");
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::ChangedStaleSidecar));
        let note = notes[0].as_str();
        assert!(note.contains("ROADS.dbf (not ROADS.DBF)") && note.contains("leaves the others as they are"), "{note}");
        assert!(report.messages.iter().any(|m| m.as_str() == note), "{:?}", report.messages);
    }

    /// Where case is told apart, saving to `roads.shp` beside another Shapefile `roads.SHP` (whose
    /// parts are `roads.SHX`, `roads.DBF`, `roads.PRJ`) is refused before anything is written,
    /// naming the other file.
    #[test]
    fn saving_beside_a_shp_of_the_name_in_another_case_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        if crate::sidecar::tests::ignores_case(dir.path()) {
            return;
        }
        roads(dir.path(), None, |e| e.to_ascii_uppercase());
        for ext in ["SHP", "SHX", "DBF", "PRJ"] {
            std::fs::rename(dir.path().join(format!("ROADS.{ext}")), dir.path().join(format!("roads.{ext}"))).unwrap();
        }
        std::fs::remove_file(dir.path().join("ROADS.CPG")).unwrap();
        let bytes = |names: &std::collections::BTreeSet<String>| -> Vec<Vec<u8>> {
            names.iter().map(|n| std::fs::read(dir.path().join(n)).unwrap()).collect()
        };
        let before = file_names(dir.path());
        assert_eq!(before.len(), 4, "{before:?}");
        let was = bytes(&before);
        let e = crate::io::write_path(&parcels(), &dir.path().join("roads.shp")).unwrap_err().to_string();
        assert!(e.contains("roads.SHP is there too") && e.contains("nothing was written"), "{e}");
        assert_eq!(file_names(dir.path()), before);
        assert_eq!(bytes(&before), was);
    }

    #[test]
    fn saving_a_new_shapefile_preserves_a_stray_prj() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roads.shp");
        let prj = path.with_extension("PRJ");
        let gnomonic = Crs::parse("+proj=gnom +lat_0=35 +lon_0=-90 +datum=WGS84 +units=m +no_defs").unwrap();
        std::fs::write(&prj, crate::io::WGS84_PRJ).unwrap();
        let error = crate::io::write_path_to(&parcels(), &path, gnomonic, &Default::default()).unwrap_err().to_string();
        assert!(error.contains("already there") && error.contains("nothing was written"), "{error}");
        assert!(!path.exists());
        assert_eq!(std::fs::read_to_string(prj).unwrap(), crate::io::WGS84_PRJ);
    }

    /// Saving over a Shapefile in a system no `.prj` can describe writes none and removes the
    /// old file's `.prj`, which would say another system, and says which, by the name it had.
    /// A save that can't say so ([`crate::io::write_path_in`]) refuses instead.
    #[test]
    fn saving_in_a_system_without_a_prj_removes_the_old_prj_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        let gnomonic = Crs::parse("+proj=gnom +lat_0=35 +lon_0=-90 +datum=WGS84 +units=m +no_defs").unwrap();
        assert!(crate::raster::wkt::to_wkt(gnomonic).is_none());
        let before = file_names(dir.path());
        let shp = std::fs::read(&path).unwrap();
        let e = crate::io::write_path_in(&parcels(), &path, gnomonic).unwrap_err().to_string();
        assert!(e.contains("has no .prj form") && e.contains("ROADS.PRJ") && e.contains("nothing was written"), "{e}");
        assert_eq!((file_names(dir.path()), std::fs::read(&path).unwrap()), (before, shp));
        let (_, _, notes) = crate::io::write_path_to(&parcels(), &path, gnomonic, &Default::default()).unwrap();
        assert!(notes.len() == 1 && notes[0].contains("ROADS.PRJ removed"), "{notes:?}");
        assert!(!file_names(dir.path()).iter().any(|n| n.to_ascii_lowercase().ends_with(".prj")), "{:?}", file_names(dir.path()));
        assert_eq!(crate::io::read_path(&path).unwrap().0.features.len(), 2);
        // A `.prj` that can't be removed still says the old system, and the save says so.
        std::fs::write(dir.path().join("ROADS.PRJ"), crate::io::WGS84_PRJ).unwrap();
        crate::io::KEEP_STALE.set(true);
        let saved = crate::io::write_path_to(&parcels(), &path, gnomonic, &Default::default());
        crate::io::KEEP_STALE.set(false);
        let (_, _, notes) = saved.unwrap();
        assert!(dir.path().join("ROADS.PRJ").is_file());
        assert!(
            notes.len() == 1
                && notes[0].contains("1 old .prj could not be removed and still says the old file's system")
                && notes[0].contains("(ROADS.PRJ)"),
            "{notes:?}"
        );
        // Two spellings kept, where case is told apart: one note counts them.
        if !crate::sidecar::tests::ignores_case(dir.path()) {
            std::fs::write(dir.path().join("ROADS.prj"), crate::io::WGS84_PRJ).unwrap();
            crate::io::KEEP_STALE.set(true);
            let saved = crate::io::write_path_to(&parcels(), &path, gnomonic, &Default::default());
            crate::io::KEEP_STALE.set(false);
            let (_, _, notes) = saved.unwrap();
            let kept: Vec<_> = notes.iter().filter(|n| n.contains("could not be removed")).collect();
            assert!(kept.len() == 1 && kept[0].contains("2 old .prj files could not be removed and still say"), "{notes:?}");
            std::fs::remove_file(dir.path().join("ROADS.prj")).unwrap();
        }
        // A folder at the name says no system: nothing to refuse or remove, and nothing said.
        std::fs::remove_file(dir.path().join("ROADS.PRJ")).unwrap();
        std::fs::create_dir(dir.path().join("ROADS.PRJ")).unwrap();
        crate::io::write_path_in(&parcels(), &path, gnomonic).unwrap();
        let (_, _, notes) = crate::io::write_path_to(&parcels(), &path, gnomonic, &Default::default()).unwrap();
        assert!(notes.is_empty(), "{notes:?}");
    }

    /// A part put there under another spelling while a Shapefile is saved (`ROADS.prj`, where
    /// the save would write `ROADS.PRJ`), which a reader would take instead, refuses the save
    /// before any part is placed.
    #[test]
    fn a_part_spelled_otherwise_that_appears_while_saving_is_refused() {
        struct Plant(PathBuf, std::sync::atomic::AtomicBool);
        impl crate::progress::Probe for Plant {
            fn cancelled(&self) -> bool {
                use std::sync::atomic::Ordering;
                let staged = std::fs::read_dir(&self.0).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp"));
                if staged && !self.1.swap(true, Ordering::SeqCst) {
                    std::fs::write(self.0.join("ROADS.prj"), "GEOGCS").unwrap();
                }
                false
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        std::fs::remove_file(dir.path().join("ROADS.PRJ")).unwrap();
        let shp = std::fs::read(&path).unwrap();
        let planted = std::sync::Arc::new(Plant(dir.path().to_path_buf(), std::sync::atomic::AtomicBool::new(false)));
        let e = {
            let _probe = crate::progress::install(Some(planted.clone()));
            crate::io::write_path(&parcels(), &path).unwrap_err().to_string()
        };
        assert!(planted.1.load(std::sync::atomic::Ordering::SeqCst));
        assert!(e.contains("ROADS.prj appeared while it was written") && e.contains("nothing was written"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), shp);
        assert!(!file_names(dir.path()).iter().any(|n| n.ends_with(".tmp")));
    }

    /// A record from before #1958 names a Shapefile's `.shx` and `.prj` missing in lower case
    /// (`ROADS.shx`, `ROADS.prj`), as its lookup missed `ROADS.SHX` and `ROADS.PRJ`; also beside
    /// a lower-case `ROADS.shp`. Neither is a change, so the desktop's watch is quiet and the
    /// layer publishes. A `.PRJ` changed since, so the file read in its own system isn't the
    /// layer as read, is still refused; a `.dbf` recorded missing that is there is a change.
    #[test]
    fn a_record_from_an_older_lookup_still_publishes_and_still_guards() {
        // Made by an older RustGIS: without the mark of a lookup of every spelling.
        let older = |sync: &mut Synced, part: &str| {
            sync.files.every_spelling = false;
            let entry = sync.files.files.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case(&format!("ROADS.{part}"))).unwrap();
            *entry = (format!("ROADS.{}", part.to_ascii_lowercase()), None);
        };
        for shp in ["SHP", "shp"] {
            let dir = tempfile::tempdir().unwrap();
            let upper = roads(dir.path(), Some(Crs::parse("EPSG:32616").unwrap()), |e| e.to_ascii_uppercase());
            let path = dir.path().join(format!("ROADS.{shp}"));
            std::fs::rename(&upper, &path).unwrap();
            let (mut ds, mut sync) = read(&path);
            older(&mut sync, "SHX");
            older(&mut sync, "PRJ");
            assert!(sync.files.changed(&path).unwrap().is_empty(), "{shp}");
            assert!(sync.files.resized(&path).is_empty(), "{shp}");
            let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
            ds.features = rows.into();
            shapefile(&ds, &path, &sync).unwrap();
            assert_eq!(std::fs::read(dir.path().join("ROADS.SHX")).unwrap().len(), 100 + 8, "{shp}");

            let (ds, mut sync) = read(&path);
            older(&mut sync, "SHX");
            older(&mut sync, "PRJ");
            let prj = dir.path().join("ROADS.PRJ");
            let was = std::fs::read(&prj).unwrap();
            std::fs::write(&prj, crate::raster::wkt::to_wkt(Crs::parse("EPSG:32617").unwrap()).unwrap()).unwrap();
            assert!(sync.files.changed(&path).unwrap().is_empty(), "{shp}");
            let e = shapefile(&ds, &path, &sync).err().expect("a .PRJ changed since is refused").to_string();
            assert!(e.contains("ROADS.PRJ is there, but the layer's record, from an older RustGIS"), "{shp}: {e}");
            std::fs::write(&prj, was).unwrap();

            let (_, mut sync) = read(&path);
            older(&mut sync, "SHX");
            let dbf = sync.files.files.iter_mut().find(|(n, _)| n == "ROADS.DBF").unwrap();
            *dbf = ("ROADS.dbf".into(), None);
            assert_eq!(sync.files.changed(&path).unwrap(), ["ROADS.DBF"], "{shp}");
        }
    }

    /// A Shapefile whose names the disk stores in other bytes than the path it is opened by
    /// (macOS keeps `Que\u{301}bec.shp` decomposed and opens it as `Québec.shp`) is read with its
    /// `.prj` and `.cpg`, as before the parts were found from a listing. Skipped where the disk
    /// tells the two names apart.
    #[test]
    fn a_name_the_disk_stores_otherwise_is_read_with_its_parts() {
        let dir = tempfile::tempdir().unwrap();
        let made = tempfile::tempdir().unwrap();
        let mut ds = parcels();
        ds.crs = Some(Crs::parse("EPSG:32616").unwrap());
        crate::io::write_path_in(&ds, &made.path().join("x.shp"), ds.crs.unwrap()).unwrap();
        std::fs::write(made.path().join("x.cpg"), "UTF-8").unwrap();
        for ext in ["shp", "shx", "dbf", "prj", "cpg"] {
            std::fs::copy(made.path().join(format!("x.{ext}")), dir.path().join(format!("Que\u{301}bec.{ext}"))).unwrap();
        }
        let composed = dir.path().join("Qu\u{e9}bec.shp");
        if !composed.exists() {
            return;
        }
        let files = Sidecars::shapefile(&composed);
        for ext in ["shx", "dbf", "prj", "cpg"] {
            assert!(files.existing(ext).is_some(), "{ext}");
        }
        assert!(files.duplicates_note().is_none() && files.other_shp().is_none());
        let (back, report) = crate::io::read_path(&composed).unwrap();
        assert_eq!(back.crs, ds.crs, "{report:?}");
        assert_eq!(back.features.len(), 2);
        let source = crate::source::shp::ShpSource::open_path(&composed, "q").unwrap();
        assert_eq!(crate::source::FeatureSource::info(&source).crs, "EPSG:32616");
    }

    /// A `.shp` the folder lists under the name it is opened by, beside parts the disk stores in
    /// other bytes (`Qu\u{e9}bec.shp` beside `Que\u{301}bec.prj` and `.cpg` on macOS), is read with
    /// them: a part with no listed entry is looked for by its spellings before it is taken as
    /// missing. Without them nothing is found, and the reader says nothing of a `.prj`. It runs
    /// only on a disk that doesn't tell the two forms apart (macOS) and skips elsewhere; the
    /// Windows path, a part in another non-ASCII case (`école.dbf` beside `ÉCOLE.SHP`), has no
    /// test.
    #[test]
    fn parts_the_disk_stores_otherwise_beside_a_listed_shp_are_read() {
        let dir = tempfile::tempdir().unwrap();
        let made = tempfile::tempdir().unwrap();
        let mut ds = parcels();
        ds.crs = Some(Crs::parse("EPSG:32616").unwrap());
        crate::io::write_path_in(&ds, &made.path().join("x.shp"), ds.crs.unwrap()).unwrap();
        std::fs::write(made.path().join("x.cpg"), "UTF-8").unwrap();
        for (ext, stem) in
            [("shp", "Qu\u{e9}bec"), ("shx", "Qu\u{e9}bec"), ("dbf", "Qu\u{e9}bec"), ("prj", "Que\u{301}bec"), ("cpg", "Que\u{301}bec")]
        {
            std::fs::copy(made.path().join(format!("x.{ext}")), dir.path().join(format!("{stem}.{ext}"))).unwrap();
        }
        let composed = dir.path().join("Qu\u{e9}bec.shp");
        if !dir.path().join("Qu\u{e9}bec.prj").exists() {
            return;
        }
        let files = Sidecars::shapefile(&composed);
        assert!(files.existing("prj").is_some() && files.existing("cpg").is_some());
        assert!(files.duplicates_note().is_none());
        let (back, report) = crate::io::read_path(&composed).unwrap();
        assert_eq!(back.crs, ds.crs, "{report:?}");
        let source = crate::source::shp::ShpSource::open_path(&composed, "q").unwrap();
        assert_eq!(crate::source::FeatureSource::info(&source).crs, "EPSG:32616");
        // With them gone, there are none.
        std::fs::remove_file(dir.path().join("Que\u{301}bec.prj")).unwrap();
        std::fs::remove_file(dir.path().join("Que\u{301}bec.cpg")).unwrap();
        let files = Sidecars::shapefile(&composed);
        assert!(files.existing("prj").is_none() && files.existing("cpg").is_none());
    }

    /// A record this version made looked for every spelling of each part: a `.PRJ` added after
    /// it recorded none (`roads.prj` missing) is a change, which the desktop's watch and publish
    /// see, though a record from before #1958 would have been excused it.
    #[test]
    fn a_prj_added_after_a_record_of_this_version_is_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("roads.shp");
        crate::io::write_path_in(&parcels(), &path, Crs::LonLat).unwrap();
        std::fs::remove_file(path.with_extension("prj")).unwrap();
        let (ds, sync) = read(&path);
        assert!(sync.files.every_spelling);
        assert!(sync.files.changed(&path).unwrap().is_empty());
        assert!(sync.files.resized(&path).is_empty());
        std::fs::write(path.with_extension("PRJ"), crate::raster::wkt::to_wkt(Crs::parse("EPSG:32616").unwrap()).unwrap()).unwrap();
        assert_eq!(sync.files.changed(&path).unwrap(), ["roads.PRJ"]);
        assert_eq!(sync.files.resized(&path), ["roads.PRJ"]);
        let e = shapefile(&ds, &path, &sync).err().expect("a .PRJ added since is a change").to_string();
        assert!(e.contains("roads.PRJ changed since the layer was read"), "{e}");
    }

    /// Reading a part to publish never opens what isn't a regular file: a named pipe (whose
    /// open would wait for a writer) or a folder is an error at once, and a missing part none.
    #[cfg(unix)]
    #[test]
    fn a_part_that_isnt_a_file_is_an_error_without_waiting_on_it() {
        let dir = tempfile::tempdir().unwrap();
        let fifo = dir.path().join("roads.cpg");
        assert!(std::process::Command::new("mkfifo").arg(&fifo).status().unwrap().success());
        std::fs::create_dir(dir.path().join("roads.prj")).unwrap();
        let (paths, missing) = ([fifo, dir.path().join("roads.prj")], dir.path().join("roads.shx"));
        let (done, finished) = std::sync::mpsc::channel();
        std::thread::Builder::new()
            .spawn(move || {
                let read = |p: &Path| read_part(p, crate::io::shapefile_size_error).map_err(|e| e.to_string());
                let _ = done.send((paths.iter().map(|p| read(p)).collect::<Vec<_>>(), read(&missing)));
            })
            .unwrap();
        // A read that opened the pipe would never finish: the deadline makes that a failure, not a hang.
        let (read, missing) = finished.recv_timeout(std::time::Duration::from_secs(60)).expect("reading a named pipe must not wait on it");
        for r in read {
            assert!(r.as_ref().is_err_and(|e| e.contains("not a regular file")), "{r:?}");
        }
        assert_eq!(missing, Ok(None));
    }

    /// A part put there under another spelling while the layer is written (`ROADS.cpg`, between
    /// staging the parts and placing them) is seen by the check before they are placed.
    #[test]
    fn a_part_spelled_otherwise_that_appears_while_writing_is_refused() {
        struct Plant(PathBuf, std::sync::atomic::AtomicBool);
        impl crate::progress::Probe for Plant {
            fn cancelled(&self) -> bool {
                use std::sync::atomic::Ordering;
                let staged = std::fs::read_dir(&self.0).unwrap().any(|e| e.unwrap().file_name().to_string_lossy().ends_with(".tmp"));
                if staged && !self.1.swap(true, Ordering::SeqCst) {
                    std::fs::write(self.0.join("ROADS.cpg"), "UTF-8").unwrap();
                }
                false
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        std::fs::remove_file(dir.path().join("ROADS.CPG")).unwrap();
        let shp = std::fs::read(&path).unwrap();
        let (mut ds, sync) = read(&path);
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        let planted = std::sync::Arc::new(Plant(dir.path().to_path_buf(), std::sync::atomic::AtomicBool::new(false)));
        let e = {
            let _probe = crate::progress::install(Some(planted.clone()));
            shapefile(&ds, &path, &sync).err().expect("a part planted while writing is refused").to_string()
        };
        assert!(planted.1.load(std::sync::atomic::Ordering::SeqCst));
        assert!(e.contains("changed while the layer was written"), "{e}");
        assert_eq!(std::fs::read(&path).unwrap(), shp);
        assert!(!file_names(dir.path()).iter().any(|n| n.ends_with(".tmp")));
    }

    /// Where the file system ignores case, a project naming `roads.shp` for `ROADS.SHP` and its
    /// parts publishes to them under the names they have.
    #[test]
    fn a_path_in_another_case_publishes_under_the_names_on_disk() {
        let dir = tempfile::tempdir().unwrap();
        roads(dir.path(), Some(Crs::parse("EPSG:32616").unwrap()), |e| e.to_ascii_uppercase());
        let path = dir.path().join("roads.shp");
        if !path.exists() {
            return; // The folder tells cases apart: `roads.shp` is another file.
        }
        let before = file_names(dir.path());
        let (mut ds, sync) = read(&path);
        let rows: Vec<_> = ds.features.iter().skip(1).cloned().collect();
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        assert_eq!(file_names(dir.path()), before);
        assert!(published.files.changed(&path).unwrap().is_empty());
    }

    /// A part written for the first time (the `.prj` a defined projection gives) takes the case
    /// of the `.shp`'s extension: `ROADS.PRJ`.
    #[test]
    fn a_new_part_beside_an_upper_case_shp_is_upper_case() {
        let dir = tempfile::tempdir().unwrap();
        let path = roads(dir.path(), None, |e| e.to_ascii_uppercase());
        std::fs::remove_file(dir.path().join("ROADS.PRJ")).unwrap();
        let (ds, sync) = read(&path);
        let defined = crate::io::define_projection(&ds, Crs::WebMercator).unwrap();
        let published = shapefile(&defined, &path, &sync).unwrap();
        assert!(published.notes.iter().any(|n| n.contains(".prj now says")), "{:?}", published.notes);
        let names = file_names(dir.path());
        assert!(names.contains("ROADS.PRJ") && !names.contains("ROADS.prj"), "{names:?}");
        assert!(published.files.changed(&path).unwrap().is_empty());
    }

    /// Two `.cpg` files spelled differently, where the file system tells them apart: the reader
    /// and the publisher take the same one (lower case first), say that the other is there, and
    /// leave both as they were.
    #[test]
    fn the_reader_and_the_publisher_take_the_same_cpg() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let mut ds = parcels();
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Café".into());
        ds.features = rows.into();
        crate::io::write_path(&ds, &path).unwrap();
        let other = path.with_extension("CPG");
        std::fs::write(&other, "1252").unwrap();
        if std::fs::read(path.with_extension("cpg")).unwrap() == b"1252" {
            return; // One file under both names: a file system that ignores case.
        }
        let (read_ds, report) = crate::io::read_path(&path).unwrap();
        assert_eq!(read_ds.features.iter().next().unwrap().attrs[0], Value::Text("Café".into()));
        assert!(report.messages.iter().any(|m| m.contains("parcels.cpg (not parcels.CPG)")), "{:?}", report.messages);
        let (mut ds, sync) = read(&path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[1].attrs[0] = Value::Text("Jonés".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.iter().any(|n| n.contains("parcels.cpg (not parcels.CPG)")), "{:?}", published.notes);
        let (back, _) = crate::io::read_path(&path).unwrap();
        let texts: Vec<_> = back.features.iter().map(|f| f.attrs[0].clone()).collect();
        assert_eq!(texts, [Value::Text("Café".into()), Value::Text("Jonés".into())]);
        assert_eq!(std::fs::read(path.with_extension("cpg")).unwrap(), b"UTF-8");
        assert_eq!(std::fs::read(&other).unwrap(), b"1252");
    }

    /// Reads follow symlinks, but replacement would sever them and leave the target stale.
    #[cfg(unix)]
    #[test]
    fn linked_shapefile_parts_are_refused_without_replacing_the_link_or_target() {
        for ext in ["shp", "shx", "dbf", "prj", "CPG"] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("parcels.shp");
            written(&parcels(), &path);
            if ext == "CPG" {
                std::fs::write(path.with_extension(ext), b"UTF-8").unwrap();
            }
            let part = path.with_extension(ext);
            let target = dir.path().join(format!("original.{ext}"));
            std::fs::rename(&part, &target).unwrap();
            std::os::unix::fs::symlink(&target, &part).unwrap();
            let before = std::fs::read(&target).unwrap();
            let (mut ds, sync) = read(&path);
            let mut rows: Vec<_> = ds.features.iter().cloned().collect();
            rows[0].attrs[0] = Value::Text("Smyth".into());
            ds.features = rows.into();
            let e = shapefile(&ds, &path, &sync).err().expect("linked part must be refused").to_string();
            assert!(e.contains("symbolic link") && e.contains("nothing was written"), "{ext}: {e}");
            assert_eq!(std::fs::read_link(&part).unwrap(), target);
            assert_eq!(std::fs::read(&target).unwrap(), before);
            assert!(sync.files.changed(&path).unwrap().is_empty());
        }
    }

    /// An independent handle represents a concurrent publisher. Its lock refuses a publish
    /// without touching the source, and is reusable after closing, with no stale-lock cleanup.
    #[test]
    fn a_concurrent_publisher_is_refused_until_the_lock_is_released() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let held = source_lock(&path).unwrap();
        let e = shapefile(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("another RustGIS publisher") && e.contains("nothing was written"), "{e}");
        assert!(sync.files.changed(&path).unwrap().is_empty());
        drop(held);
        shapefile(&ds, &path, &sync).unwrap();
        // A second publisher that loaded the old baseline now sees the committed change.
        assert!(shapefile(&ds, &path, &sync).err().unwrap().to_string().contains("changed since the layer was read"));
    }

    /// The publisher's original-file read stops before loading an oversized attribute sidecar.
    #[test]
    fn oversized_shapefile_dbf_read_for_publish_gives_dataset_advice() {
        use crate::io::{FileSizeAdvice, file_size_error_args, max_bytes};

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let dbf = path.with_extension("dbf");
        written(&parcels(), &path);
        std::fs::OpenOptions::new().write(true).open(&dbf).unwrap().set_len(max_bytes() + 1).unwrap();

        let error = Original::read(&Sidecars::shapefile(&path)).err().unwrap().to_string();
        let limit = (max_bytes() >> 20).to_string();
        assert_eq!(file_size_error_args(&error), Some((dbf.to_str().unwrap(), limit.as_str(), FileSizeAdvice::Shapefile)));
        assert_eq!(std::fs::metadata(&dbf).unwrap().len(), max_bytes() + 1);
    }

    /// A reader reads past a `.shx` it can't follow, in file order, but publishing would write a
    /// new one over it: refused before anything is written, saying what is wrong with it and the
    /// way out. (A folder or a link there is refused before the file is read.) One it can follow,
    /// listing the shapes out of file order, is read with each shape on the row it lists, and
    /// refused as on main: written again, the `.shp` would hold them in another order.
    #[test]
    fn a_shx_that_cant_be_followed_or_lists_shapes_out_of_order_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let edited = |ds: &mut Dataset| {
            let mut rows: Vec<_> = ds.features.iter().cloned().collect();
            rows[0].attrs[0] = Value::Text("Smyth".into());
            ds.features = rows.into();
        };
        type Make = fn(&mut Vec<u8>);
        let cases: [(&str, Make, &str); 3] = [
            ("not one", |b| b[..4].fill(0), "isn't one"),
            ("cut short", |b| b.truncate(b.len() - 8), "gives a length"),
            ("a length past its end", |b| b[24..28].copy_from_slice(&1000i32.to_be_bytes()), "gives a length"),
        ];
        for (case, make, says) in cases {
            let path = dir.path().join(format!("{}.shp", case.replace(' ', "_")));
            crate::io::write_path(&parcels(), &path).unwrap();
            let shx = path.with_extension("shx");
            let mut bytes = std::fs::read(&shx).unwrap();
            make(&mut bytes);
            std::fs::write(&shx, &bytes).unwrap();
            let parts = |p: &Path| ["shp", "shx", "dbf"].map(|e| std::fs::read(p.with_extension(e)).unwrap());
            let before = parts(&path);
            let (mut ds, sync) = read(&path);
            edited(&mut ds);
            let e = shapefile(&ds, &path, &sync).err().expect("refused").to_string();
            assert!(e.contains(&format!("its .shx {says}")) && e.contains("export the layer to a new Shapefile"), "{case}: {e}");
            assert!(e.contains("nothing was written"), "{case}: {e}");
            assert_eq!(parts(&path), before, "{case}: the files as they were");
        }

        // Without the right to read it, where rights hold (not for root): the record of the files
        // can't be made then either, so this is the original read alone.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let path = dir.path().join("locked.shp");
            crate::io::write_path(&parcels(), &path).unwrap();
            let shx = path.with_extension("shx");
            std::fs::set_permissions(&shx, std::fs::Permissions::from_mode(0o000)).unwrap();
            if std::fs::File::open(&shx).is_err() {
                let e = Original::read(&Sidecars::shapefile(&path)).err().expect("refused").to_string();
                assert!(e.contains("its .shx can't be read") && e.contains("repair or delete the .shx"), "{e}");
            }
            std::fs::set_permissions(&shx, std::fs::Permissions::from_mode(0o644)).unwrap();
        }

        // Listed backwards: the first row's shape is the file's second.
        let path = dir.path().join("backwards.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        let shx = path.with_extension("shx");
        let bytes = std::fs::read(&shx).unwrap();
        let entries: Vec<&[u8]> = bytes[100..].chunks(8).rev().collect();
        std::fs::write(&shx, [&bytes[..100], &entries.concat()].concat()).unwrap();
        let before = ["shp", "shx", "dbf"].map(|e| std::fs::read(path.with_extension(e)).unwrap());
        let (mut ds, sync) = read(&path);
        let shapes = |ds: &Dataset| ds.features.rows().map(|f| f.geometry().map(std::borrow::Cow::into_owned)).collect::<Vec<_>>();
        assert_eq!(shapes(&ds).first(), shapes(&parcels()).get(1), "read as the .shx lists them");
        edited(&mut ds);
        let e = shapefile(&ds, &path, &sync).err().expect("refused").to_string();
        assert!(e.contains("written again, its shapes wouldn't be the same") && e.contains("nothing was written"), "{e}");
        assert_eq!(["shp", "shx", "dbf"].map(|e| std::fs::read(path.with_extension(e)).unwrap()), before);
    }

    /// A duplicated descriptor must not keep a finished publisher's lock alive.
    #[test]
    fn a_source_lock_releases_while_a_duplicate_descriptor_stays_open() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        written(&parcels(), &path);
        let held = source_lock(&path).unwrap();
        let duplicate = held.0.try_clone().unwrap();
        drop(held);
        let next = source_lock(&path).expect("a finished publisher must release its lock despite a duplicated descriptor");
        drop(duplicate);
        assert!(source_lock(&path).err().unwrap().to_string().contains("another RustGIS publisher"));
        drop(next);
    }

    /// A shared source's empty lock is writable across accounts, even under a private umask.
    /// Reopening it keeps a writable handle (required by NFS) and excludes a second publisher.
    #[cfg(unix)]
    #[test]
    fn shared_source_locks_are_writable_and_reusable() {
        use std::io::Write;
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        written(&parcels(), &path);
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o660)).unwrap();
        let held = source_lock(&path).unwrap();
        let lock_path = dir.path().join(".parcels.shp.rustgis-lock");
        assert_eq!(std::fs::metadata(&lock_path).unwrap().permissions().mode() & 0o777, 0o666);
        drop(held);
        let mut held = source_lock(&path).unwrap();
        // A zero-byte write checks the descriptor's access mode without storing source data.
        assert_eq!(held.0.write(&[]).unwrap(), 0);
        assert!(source_lock(&path).err().unwrap().to_string().contains("another RustGIS publisher"));
        drop(held);
        source_lock(&path).unwrap();
    }

    /// A collapsed hole is inferred as an outer ring on read: identical flat coordinates
    /// must not let that topology change overwrite the source.
    #[test]
    fn a_polygon_hole_that_reads_as_an_outer_ring_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        if let Some(Geometry::Polygon(polys)) = &mut rows[0].geometry {
            polys[0].push(vec![Coord::new(-89.98, 35.02), Coord::new(-89.96, 35.02), Coord::new(-89.98, 35.02)]);
        }
        ds.features = rows.into();
        let e = shapefile(&ds, &path, &sync).err().expect("changed ring grouping must be refused").to_string();
        assert!(e.contains("shapes would read back otherwise") && e.contains("nothing was written"), "{e}");
        assert!(sync.files.changed(&path).unwrap().is_empty());
    }

    /// Geometry edits remove obsolete indexes regardless of their extension's letter case.
    #[test]
    fn publishing_removes_case_variant_indexes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        let indexes = ["qix", "QIX", "qIx", "sbn", "SBN", "SBX"];
        for extension in indexes {
            std::fs::write(path.with_extension(extension), b"old index").unwrap();
        }
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        if let Some(Geometry::Polygon(polys)) = &mut rows[0].geometry {
            polys[0][0][1].x += 0.005;
        }
        ds.features = rows.into();
        shapefile(&ds, &path, &sync).unwrap();
        for extension in indexes {
            assert!(!path.with_extension(extension).exists(), "stale index {extension} survived");
        }
    }

    /// A DBF record beyond its declared count must not disappear during an unrelated edit.
    #[test]
    fn publishing_refuses_unaccounted_dbf_records() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        let mut dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
        let width = usize::from(u16::from_le_bytes([dbf[10], dbf[11]]));
        let count = u32::from_le_bytes(dbf[4..8].try_into().unwrap()) as usize;
        let extra = dbf[header..header + width].to_vec();
        dbf.truncate(header + count * width);
        dbf.extend(extra);
        dbf.push(0x1a);
        std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
        let (mut ds, sync) = read(&path);
        assert_eq!(ds.features.len(), 2);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let error = shapefile(&ds, &path, &sync).err().expect("uncounted DBF records must be refused").to_string();
        assert!(error.contains("header") && error.contains("records") && error.contains("nothing was written"), "{error}");
        assert!(sync.files.changed(&path).unwrap().is_empty());
    }

    /// A layer read otherwise than the file reads now (by an older RustGIS, or saved in a
    /// project that couldn't hold a value) is refused: its unedited rows aren't the file's.
    #[test]
    fn a_layer_read_otherwise_than_the_file_reads_now_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (ds, mut sync) = written(&parcels(), &path);
        // As an older read had it: one value otherwise.
        let mut older = ds.clone();
        let mut rows: Vec<_> = older.features.iter().cloned().collect();
        rows[0].attrs[1] = Value::Float(1.2);
        older.features = rows.into();
        sync.rows = crate::sync::rows_digest(&older).unwrap();
        let e = shapefile(&older, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("reads otherwise now") && e.contains("nothing was written"), "{e}");
    }

    /// Defining a missing or incorrect source CRS publishes the definition without moving
    /// its native coordinates, and records a sync point that permits the next publish.
    #[test]
    fn a_defined_projection_publishes_without_moving_native_coordinates() {
        for (source, crs) in [(None, Crs::WebMercator), (None, Crs::LonLat), (Some(Crs::WebMercator), Crs::LonLat)] {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("parcels.shp");
            crate::io::write_path(&parcels(), &path).unwrap();
            match source {
                Some(c) => std::fs::write(path.with_extension("prj"), crate::raster::wkt::to_wkt(c).unwrap()).unwrap(),
                None => std::fs::remove_file(path.with_extension("prj")).unwrap(),
            }
            let before = std::fs::read(&path).unwrap();
            let (ds, sync) = read(&path);
            let defined = crate::io::define_projection(&ds, crs).unwrap();
            let published = shapefile(&defined, &path, &sync).unwrap();
            if source.is_none() {
                assert!(same_shapes(&before, &std::fs::read(&path).unwrap(), 0.0).unwrap().is_none());
            }
            assert!(published.notes.iter().any(|n| n.contains(".prj now says")), "{:?}", published.notes);
            let (back, next) = read(&path);
            assert_eq!(Original::read(&Sidecars::shapefile(&path)).unwrap().crs(), Some(crs));
            assert_eq!(back.crs, (crs != Crs::LonLat).then_some(crs));
            assert!(same_rows(&defined, &back, PROJECTED_TOLERANCE).is_none());
            assert_eq!(next.rows, published.rows);
            shapefile(&back, &path, &next).unwrap();
        }
    }

    /// A number written as asterisks (`*****`, how GDAL writes an empty one) reads as no value,
    /// and an edit elsewhere keeps it as it was rather than writing it blank or refusing, in a
    /// record whose shape another holds too; an edit of it writes the new number.
    #[test]
    fn a_starred_number_is_kept_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        // Stacked parcels: both records hold one shape.
        let mut stacked = parcels();
        let mut rows: Vec<_> = stacked.features.iter().cloned().collect();
        rows[1].geometry = rows[0].geometry.clone();
        stacked.features = rows.into();
        crate::io::write_path(&stacked, &path).unwrap();
        let dbf_path = path.with_extension("dbf");
        let mut dbf = std::fs::read(&dbf_path).unwrap();
        let table = crate::dbf::raw_table(&dbf).unwrap();
        let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
        let stride = usize::from(u16::from_le_bytes([dbf[10], dbf[11]]));
        // UNITS, an N(18,0) column, in the first record.
        let at = |row: usize| header + row * stride + 1 + usize::from(table.columns[0].len) + usize::from(table.columns[1].len);
        dbf[at(0)..at(0) + 18].fill(b'*');
        std::fs::write(&dbf_path, &dbf).unwrap();
        let (mut ds, sync) = read(&path);
        assert_eq!(ds.value(0, 2), &Value::Null);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[1].attrs[0] = Value::Text("Jonas".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        assert_eq!(&std::fs::read(&dbf_path).unwrap()[at(0)..at(0) + 18], &[b'*'; 18]);

        let (mut ds, sync) = read(&path);
        assert_eq!(ds.value(0, 2), &Value::Null);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[2] = Value::Int(7);
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        assert_eq!(&std::fs::read(&dbf_path).unwrap()[at(0)..at(0) + 18], format!("{:>18}", 7).as_bytes());
        assert_eq!(crate::io::read_path(&path).unwrap().0.value(0, 2).as_f64(), Some(7.0));
    }

    /// Publishing an edit elsewhere keeps an exact integer's source bytes.
    /// A decimal the reader rounded still prevents publication.
    #[test]
    fn publishing_keeps_an_exact_integer_but_refuses_a_rounded_decimal() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        // UNITS, an N(18,0) column, holding 2⁵³ + 1 in the first record.
        let mut dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        let table = crate::dbf::raw_table(&dbf).unwrap();
        let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
        let at = header + 1 + usize::from(table.columns[0].len) + usize::from(table.columns[1].len);
        for digits in [b"  9007199254740993", b"9007199254740993.0"] {
            dbf[at..at + 18].copy_from_slice(digits);
            std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
            let (mut ds, sync) = read(&path);
            let mut rows: Vec<_> = ds.features.iter().cloned().collect();
            rows[1].attrs[0] = Value::Text("Jonas".into());
            ds.features = rows.into();
            if digits.contains(&b'.') {
                assert_eq!(ds.value(0, 2), &Value::Float(9_007_199_254_740_992.0));
                let e = shapefile(&ds, &path, &sync).err().unwrap().to_string();
                assert!(e.contains("table wouldn't be the same") && e.contains("9007199254740993"), "{e}");
            } else {
                assert_eq!(ds.value(0, 2), &Value::Int(9_007_199_254_740_993));
                shapefile(&ds, &path, &sync).unwrap();
                let (back, _) = read(&path);
                assert_eq!(back.value(0, 2), ds.value(0, 2));
                assert_eq!(back.value(1, 0), &Value::Text("Jonas".into()));
            }
            assert_eq!(&std::fs::read(path.with_extension("dbf")).unwrap()[at..at + 18], digits);
        }
        // Written the same in other forms, a number is the same.
        assert!(cell(b'N', b"  003.50") == cell(b'N', b"3.5"));
        assert!(cell(b'N', b"-0.00") == cell(b'N', b"0"));
        assert!(cell(b'N', b"9007199254740993") != cell(b'N', b"9007199254740992"));
    }

    /// A code page RustGIS reads as UTF-8 for want of a decoder (DOS French Canadian, by its
    /// language driver) is refused: edited text would be written in another code page.
    #[test]
    fn a_code_page_rustgis_cant_write_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        std::fs::remove_file(path.with_extension("cpg")).unwrap();
        let mut dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        dbf[29] = 0x6C;
        std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
        let (ds, sync) = read(&path);
        let e = shapefile(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("code page 863") && e.contains("nothing was written"), "{e}");
    }

    /// Once published, the layer as the file reads it (an empty text as no value) is its record:
    /// it publishes again.
    #[test]
    fn a_layer_the_file_reads_otherwise_publishes_again() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text(String::new());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(published.read.features.iter().next().unwrap().attrs[0], Value::Null);
        let synced = Synced { files: published.files, rows: crate::sync::rows_digest(&published.read).unwrap(), native: None };
        let mut ds = published.read;
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[1].attrs[0] = Value::Text("Jonas".into());
        ds.features = rows.into();
        shapefile(&ds, &path, &synced).unwrap();
    }

    /// A field deleted from the layer leaves the file's column out, and says so.
    #[test]
    fn a_deleted_field_leaves_its_column_out_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        ds.fields.remove(2);
        let rows: Vec<_> = ds
            .features
            .iter()
            .cloned()
            .map(|mut f| {
                f.attrs.remove(2);
                f
            })
            .collect();
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(
            published.notes.iter().any(|n| n.contains("1 column of the file was left out") && n.contains("'UNITS' N(18,0)")),
            "{:?}",
            published.notes
        );
        let columns = crate::dbf::raw_table(&std::fs::read(path.with_extension("dbf")).unwrap()).unwrap().columns;
        assert_eq!(columns.len(), 2);
    }

    /// A file with records marked deleted is refused: writing it again would drop them, shapes and
    /// all.
    #[test]
    fn a_file_with_deleted_records_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        let mut dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        let header = usize::from(u16::from_le_bytes([dbf[8], dbf[9]]));
        dbf[header] = b'*';
        std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
        let (ds, sync) = read(&path);
        let e = shapefile(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("1 of its records are marked deleted") && e.contains("nothing was written"), "{e}");
        assert_eq!(std::fs::read(path.with_extension("dbf")).unwrap(), dbf);
    }

    /// A file changed since it was read is never written over.
    #[test]
    fn a_changed_file_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (ds, sync) = written(&parcels(), &path);
        let other = Dataset { features: ds.features.iter().take(1).cloned().collect::<Vec<_>>().into(), ..ds.clone() };
        crate::io::write_path(&other, &path).unwrap();
        let before = std::fs::read(path.with_extension("dbf")).unwrap();
        let e = shapefile(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("changed since the layer was read") && e.contains("nothing was written"), "{e}");
        assert_eq!(std::fs::read(path.with_extension("dbf")).unwrap(), before);
    }

    /// Text in a code page is written back in it, with the file's language driver; a character
    /// the code page can't hold is refused rather than written as something else.
    #[test]
    fn a_code_page_is_kept_and_what_it_cant_hold_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        // The same file in Windows-1252: its `.cpg` says so.
        std::fs::write(path.with_extension("cpg"), "1252").unwrap();
        let (mut ds, sync) = read(&path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Muñoz".into());
        ds.features = rows.clone().into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        // The record of what was published, as the layer takes it.
        let synced = Synced { files: published.files, rows: crate::sync::rows_digest(&published.read).unwrap(), native: None };
        let dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        assert!(dbf.windows(5).any(|w| w == b"Mu\xf1oz"), "written in Windows-1252");
        assert_eq!(std::fs::read(path.with_extension("cpg")).unwrap(), b"1252");
        assert_eq!(crate::io::read_path(&path).unwrap().0.features.iter().next().unwrap().attrs[0], Value::Text("Muñoz".into()));
        // A character Windows-1252 doesn't have.
        rows[1].attrs[0] = Value::Text("Łukasz".into());
        ds.features = rows.into();
        let e = shapefile(&ds, &path, &synced).err().unwrap().to_string();
        assert!(e.contains("couldn't hold the layer") && e.contains("Łukasz"), "{e}");
        assert_eq!(std::fs::read(path.with_extension("dbf")).unwrap(), dbf);
    }

    /// What a read loses is refused before the edits are: text a read trims, a feature without a
    /// shape, a number too precise for the column.
    #[test]
    fn what_a_read_loses_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let mut ds = parcels();
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smiths".into());
        ds.features = rows.into();
        crate::io::write_path(&ds, &path).unwrap();
        // The first owner `<Null>`, as another program may have written a missing value: it reads
        // as empty, and would be written back blank.
        let mut dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        let at = dbf.windows(6).position(|w| w == b"Smiths").unwrap();
        dbf.splice(at..at + 6, *b"<Null>");
        std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
        let (ds, sync) = read(&path);
        let e = shapefile(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("table wouldn't be the same") && e.contains("'<Null>'"), "{e}");
    }

    /// Text with a space before it reads as the file has it, so it is written back unchanged (#2059).
    #[test]
    fn a_leading_space_is_written_back() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        crate::io::write_path(&parcels(), &path).unwrap();
        let mut dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        let at = dbf.windows(5).position(|w| w == b"Smith").unwrap();
        dbf.splice(at..at + 5, *b" Smit");
        std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
        let (ds, sync) = read(&path);
        shapefile(&ds, &path, &sync).unwrap();
        let (back, _) = read(&path);
        assert!(back.features.iter().any(|f| f.attrs.contains(&Value::Text(" Smit".into()))), "{:?}", back.features);
    }

    /// A float (`F`) column reads every digit its text holds, not the seven of an `f32`, and is
    /// written back as an `F` column with its width and decimals.
    #[test]
    fn a_float_column_keeps_its_digits_and_its_type() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let mut ds = parcels();
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[1] = Value::Float(123456.12345678);
        ds.features = rows.into();
        crate::io::write_path(&ds, &path).unwrap();
        // ACRES, the second column, made a float column as other programs write one.
        let mut dbf = std::fs::read(path.with_extension("dbf")).unwrap();
        dbf[32 + 32 + 11] = b'F';
        std::fs::write(path.with_extension("dbf"), &dbf).unwrap();
        let (mut ds, sync) = read(&path);
        assert_eq!(ds.features.iter().next().unwrap().attrs[1], Value::Float(123456.12345678));
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[1].attrs[0] = Value::Text("Jonas".into());
        ds.features = rows.into();
        shapefile(&ds, &path, &sync).unwrap();
        let columns = crate::dbf::raw_table(&std::fs::read(path.with_extension("dbf")).unwrap()).unwrap().columns;
        assert_eq!(columns[1].ty, b'F');
        assert_eq!(crate::io::read_path(&path).unwrap().0.features.iter().next().unwrap().attrs[1], Value::Float(123456.12345678));
    }

    /// Converting a text field to a date changes its physical column, which publishing says.
    #[test]
    fn a_converted_field_names_its_old_and_new_column_types() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let mut source = parcels();
        let mut rows: Vec<_> = source.features.iter().cloned().collect();
        for row in &mut rows {
            row.attrs[0] = Value::Text("2025-01-02".into());
        }
        source.features = rows.into();
        let (mut ds, sync) = written(&source, &path);
        ds.fields[0].ty = FieldType::Date;
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        for row in &mut rows {
            row.attrs[0] = Value::Date(crate::Date::parse("2025-01-02").unwrap());
        }
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(published.notes.len(), 1, "{:?}", published.notes);
        assert!(published.notes[0].contains("'OWNER' C(10) to D(8)"), "{:?}", published.notes);
        let bytes = std::fs::read(path.with_extension("dbf")).unwrap();
        let table = crate::dbf::raw_table(&bytes).unwrap();
        assert_eq!(table.columns[0].ty, b'D');
    }

    /// A date-time still fits its text column, but losing the field type must be said once.
    #[test]
    fn a_date_time_field_written_as_text_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let stamp = "2025-01-02T12:30:00Z";
        let mut source = parcels();
        let mut rows: Vec<_> = source.features.iter().cloned().collect();
        for row in &mut rows {
            row.attrs[0] = Value::Text(stamp.into());
        }
        source.features = rows.into();
        let (mut ds, sync) = written(&source, &path);
        ds.fields[0].ty = FieldType::DateTime;
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        for row in &mut rows {
            row.attrs[0] = Value::DateTime(crate::DateTime::parse(stamp).unwrap());
        }
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(published.notes.len(), 1, "{:?}", published.notes);
        let note = published.notes[0].as_str();
        assert!(note.contains("1 date-time field was written as text (ISO 8601)") && note.contains("'OWNER'"), "{note}");
        assert!(note.contains(&path.display().to_string()), "{note}");
        assert_eq!(published.read.fields[0].ty, FieldType::Text);
        assert_eq!(published.read.features.first().unwrap().attrs[0], Value::Text(stamp.into()));
    }

    /// Editing values to whole numbers keeps the read-back field kind as Double when decimals are declared.
    #[test]
    fn a_double_field_with_declared_decimals_reads_back_as_double() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[1] = Value::Float(100.0);
        rows[1].attrs[1] = Value::Float(200.0);
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(published.read.fields[1].ty, FieldType::Double);
        assert_eq!(published.read.features.first().unwrap().attrs[1], Value::Float(100.0));
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        let again = shapefile(&published.read, &path, &Synced { files: published.files, rows: published.rows, native: None }).unwrap();
        assert!(again.notes.is_empty(), "{:?}", again.notes);
    }

    /// When an existing file column has no declared decimals (N(x,0)), whole-valued Double data
    /// reuses the column and reads back as Integer, producing an explanatory note.
    #[test]
    fn a_double_field_reused_from_an_integer_column_reads_back_as_integer_and_notes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("counts.shp");
        let mut ds = Dataset::new("counts", GeometryType::Point, vec![Field::new("ID", FieldType::Integer)]);
        ds.push(Some(Geometry::Point(Coord::new(10.0, 20.0))), vec![Value::Int(100)]);
        let (mut ds, sync) = written(&ds, &path);
        assert_eq!(ds.fields[0].ty, FieldType::Integer);

        ds.fields[0].ty = FieldType::Double;
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Float(100.0);
        ds.features = rows.into();

        let published = shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(published.read.fields[0].ty, FieldType::Integer);
        assert_eq!(published.read.features.first().unwrap().attrs[0], Value::Int(100));
        assert_eq!(published.notes.len(), 1, "{:?}", published.notes);
        let note = published.notes[0].as_str();
        assert!(note.contains("1 double field read back as integer") && note.contains("'ID'"), "{note}");
        assert!(note.contains(&path.display().to_string()), "{note}");
    }

    /// When an existing file column has declared decimals (e.g. N(10,2)), an Integer field does not
    /// keep the decimal column; it remakes the column without decimals and stays Integer.
    #[test]
    fn an_integer_field_does_not_reuse_a_decimal_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        assert_eq!(ds.fields[1].ty, FieldType::Double);

        ds.fields[1].ty = FieldType::Integer;
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[1] = Value::Int(100);
        rows[1].attrs[1] = Value::Int(200);
        ds.features = rows.into();

        let published = shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(published.read.fields[1].ty, FieldType::Integer);
        assert_eq!(published.read.features.first().unwrap().attrs[1], Value::Int(100));
        assert_eq!(published.notes.len(), 1, "{:?}", published.notes);
        let note = published.notes[0].as_str();
        assert!(note.contains("'ACRES' N(24,15) to N(24,0)"), "{note}");
        assert!(note.contains(&path.display().to_string()), "{note}");
    }

    /// A whole-valued double reads as Double when decimals are declared, and its existing wide decimal column still fits.
    #[test]
    fn an_integral_double_keeps_its_wide_decimal_column() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let mut ds = parcels();
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[1] = Value::Float(100.0);
        rows[1].attrs[1] = Value::Float(200.0);
        ds.features = rows.into();
        let (mut ds, sync) = written(&ds, &path);
        assert_eq!(ds.fields[1].ty, FieldType::Double);
        let before = std::fs::read(path.with_extension("dbf")).unwrap();
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        let after = std::fs::read(path.with_extension("dbf")).unwrap();
        let (a, b) = (crate::dbf::raw_table(&before).unwrap(), crate::dbf::raw_table(&after).unwrap());
        assert_eq!(a.columns, b.columns);
        for (a, b) in a.records().zip(b.records()) {
            assert_eq!(a.get(1), b.get(1));
        }
    }

    /// A source shape with no place in longitude/latitude is read as the file holds it (#2032
    /// C2f-4b), so a publish of an attribute edit writes it back unchanged, to the bit.
    #[test]
    fn a_shape_with_no_longitude_latitude_place_is_written_back_unchanged() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let mut native = Dataset::new("parcels", GeometryType::Point, vec![Field::new("OWNER", FieldType::Text)]);
        native.push(Some(Geometry::Point(Coord::new(1e30, 1e30))), vec![Value::Text("old".into())]);
        native.push(Some(Geometry::Point(Coord::new(500_000.0, 0.0))), vec![Value::Text("kept".into())]);
        crate::io::write_path(&native, &path).unwrap();
        let crs = Crs::parse("EPSG:32616").unwrap();
        std::fs::write(path.with_extension("prj"), crate::raster::wkt::to_wkt(crs).unwrap()).unwrap();
        let (mut ds, sync) = read(&path);
        assert_eq!(ds.features.iter().filter(|f| f.geometry.is_none()).count(), 0);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[1].attrs[0] = Value::Text("edited".into());
        ds.features = rows.into();
        shapefile(&ds, &path, &sync).unwrap();
        let (back, _) = read(&path);
        let shapes: Vec<Option<Geometry>> = back.features.iter().map(|f| f.geometry.clone()).collect();
        assert_eq!(shapes, [Some(Geometry::Point(Coord::new(1e30, 1e30))), Some(Geometry::Point(Coord::new(500_000.0, 0.0)))]);
        assert_eq!(back.features.row(1).unwrap().value(0), &Value::Text("edited".into()));
    }

    /// After deletion, persistent layer ids differ from file row numbers. An attribute-only
    /// second publish must still copy the untouched projected coordinates to the bit.
    #[test]
    fn repeated_publication_keeps_native_shapes_after_deleting_a_feature() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let crs = Crs::parse("EPSG:2274").unwrap();
        crate::io::write_path_in(&parcels(), &path, crs).unwrap();
        let (mut ds, sync) = read(&path);
        let survivor = ds.features.get(1).unwrap().clone();
        let id = survivor.id;
        ds.features = vec![survivor].into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        ds = published.read;
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].id = id;
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let sync = Synced { files: published.files, rows: published.rows, native: None };
        let before = std::fs::read(&path).unwrap();
        shapefile(&ds, &path, &sync).unwrap();
        assert!(same_shapes(&before, &std::fs::read(&path).unwrap(), 0.0).unwrap().is_none());
    }

    /// The writer uses UTF-8 name bytes even with a legacy code page: a rewrite is refused
    /// before the differing name or width can reach the source.
    #[test]
    fn a_legacy_non_ascii_column_name_refuses_the_rewrite_without_changing_the_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        written(&parcels(), &path);
        std::fs::write(path.with_extension("cpg"), "1252").unwrap();
        let mut bytes = std::fs::read(path.with_extension("dbf")).unwrap();
        bytes[32..43].fill(0);
        bytes[32..37].copy_from_slice(b"Se\xf1or");
        std::fs::write(path.with_extension("dbf"), &bytes).unwrap();
        let (mut ds, sync) = read(&path);
        assert_eq!(ds.fields[0].name, "Señor");
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let e = shapefile(&ds, &path, &sync).err().unwrap().to_string();
        assert!(e.contains("its columns would change") && e.contains("nothing was written"), "{e}");
        assert_eq!(std::fs::read(path.with_extension("dbf")).unwrap(), bytes);
        assert!(sync.files.changed(&path).unwrap().is_empty());
    }

    /// A widened column is said; a layer in another system gets a `.prj` for it, said too.
    #[test]
    fn a_wider_value_widens_its_column_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut ds, sync) = written(&parcels(), &path);
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smith and Jones Holdings".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert_eq!(published.notes.len(), 1, "{:?}", published.notes);
        assert!(published.notes[0].contains("1 field was given columns other than the file's"), "{:?}", published.notes);
        assert!(published.notes[0].contains("'OWNER' C(5) to C(24)"), "{:?}", published.notes);
        let (back, _) = crate::io::read_path(&path).unwrap();
        assert_eq!(back.features.iter().next().unwrap().attrs[0], Value::Text("Smith and Jones Holdings".into()));
    }

    /// A layer held in the file's system (#2032 C2) is compared with what the file reads back as
    /// in longitude/latitude, not its metres with degrees: an edit of its table is written.
    #[test]
    fn a_layer_held_in_the_files_system_publishes_an_edit() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let crs = Crs::parse("EPSG:32616").unwrap();
        crate::io::write_path_in(&parcels(), &path, crs).unwrap();
        let (mut ds, sync) = read(&path);
        ds.hold_in(crs).unwrap();
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Smyth".into());
        ds.features = rows.into();
        let published = shapefile(&ds, &path, &sync).unwrap();
        assert!(published.notes.is_empty(), "{:?}", published.notes);
        let (back, _) = crate::io::read_path(&path).unwrap();
        assert_eq!(back.features.iter().next().unwrap().attrs[0], Value::Text("Smyth".into()));
    }

    /// A projected file's unedited shapes stay where they were, to the tolerance.
    #[test]
    fn a_projected_file_keeps_its_unedited_shapes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        // UTM in metres, and a state plane system in US feet.
        for code in ["EPSG:32616", "EPSG:2274"] {
            let crs = Crs::parse(code).unwrap();
            let mut ds = parcels();
            ds.crs = Some(crs);
            crate::io::write_path_in(&ds, &path, crs).unwrap();
            let before = std::fs::read(&path).unwrap();
            let (mut ds, sync) = read(&path);
            let mut rows: Vec<_> = ds.features.iter().cloned().collect();
            rows[1].attrs[2] = Value::Int(3);
            ds.features = rows.into();
            let published = shapefile(&ds, &path, &sync).unwrap();
            assert!(published.notes.is_empty(), "{code}: {:?}", published.notes);
            // Every shape as it was, to the bit: none was edited.
            assert!(same_shapes(&before, &std::fs::read(&path).unwrap(), 0.0).unwrap().is_none(), "{code}");
            // A shape moved is projected; the others stay as they were.
            let (mut ds, sync) = read(&path);
            let mut rows: Vec<_> = ds.features.iter().cloned().collect();
            if let Some(Geometry::Polygon(polys)) = &mut rows[1].geometry {
                polys[0][0][1].y += 0.01;
            }
            ds.features = rows.into();
            let published = shapefile(&ds, &path, &sync).unwrap();
            // Whether the moved shape's round trip through the projection is exact depends on
            // the platform's libm, so the note is checked against what the file reads back as.
            let (back, _) = read(&path);
            let off = differing(&ds, &back);
            // Only the moved shape may differ; whether it does is up to the libm (the test that
            // requires a publish giving the note on any platform:
            // `a_publish_with_projection_round_off_says_so`).
            assert!(off.is_empty() || off == [2], "{code}: unedited shapes changed: {off:?}");
            if !off.is_empty() {
                assert_eq!(published.notes.len(), 1, "{code}: {:?}", published.notes);
                let note = published.notes[0].as_str();
                assert!(
                    note.contains("shapes with projection round-off: 1 (the first, feature 2)") && note.ends_with(" degrees"),
                    "{code}: {note}"
                );
            } else {
                assert!(published.notes.is_empty(), "{code}: {:?}", published.notes);
            }
            let shapes = |b: &[u8]| -> Vec<_> {
                let mut r = shapefile::ShapeReader::new(std::io::Cursor::new(b.to_vec())).unwrap();
                r.iter_shapes().map(|s| shape_parts(&s.unwrap()).1).collect()
            };
            let (was, now) = (shapes(&before), shapes(&std::fs::read(&path).unwrap()));
            assert!(same_coords(&was[0], &now[0], 0.0), "{code}");
            assert!(!same_coords(&was[1], &now[1], 0.0), "{code}");
        }
    }

    /// The features of `back` whose shapes aren't those of `ds` to the bit, counted from 1. The
    /// read-back must have every feature.
    fn differing(ds: &Dataset, back: &Dataset) -> Vec<usize> {
        assert_eq!(back.features.len(), ds.features.len());
        ds.features
            .iter()
            .zip(back.features.iter())
            .enumerate()
            .filter(|(_, (f, g))| !same_coords(&geometry_parts(f.as_row()), &geometry_parts(g.as_row()), 0.0))
            .map(|(k, _)| k + 1)
            .collect()
    }

    /// Round-off in the read-back is counted, the first feature named and the largest difference
    /// given; an exact read-back gives no note. Independent of any platform's libm.
    #[test]
    fn projection_round_off_is_counted_and_named() {
        let mut ds = parcels();
        // The two again after them, so exact and off features alternate.
        let again: Vec<_> = ds.features.iter().cloned().collect();
        for f in again {
            ds.push(f.geometry, f.attrs);
        }
        assert_eq!(ds.features.len(), 4);
        assert!(projection_note(&ds, &ds).unwrap().is_none());
        // Features 1 and 3 exact, a y off in feature 2 and an x off in feature 4, each the larger
        // once, so the count skips the exact ones and both axes count.
        for (dy, dx) in [(3e-12, 1e-12), (1e-12, 3e-12)] {
            let mut rows: Vec<_> = ds.features.iter().cloned().collect();
            let (mut moved_y, mut moved_x) = (0.0, 0.0);
            if let Some(Geometry::Polygon(polys)) = &mut rows[1].geometry {
                let y = polys[0][0][1].y;
                polys[0][0][1].y = y + dy;
                // The steps as stored, which aren't exactly dy and dx.
                moved_y = polys[0][0][1].y - y;
            }
            if let Some(Geometry::Polygon(polys)) = &mut rows[3].geometry {
                let x = polys[0][0][2].x;
                polys[0][0][2].x = x + dx;
                moved_x = polys[0][0][2].x - x;
            }
            assert!(moved_y > 0.0 && moved_x > 0.0 && moved_y != moved_x);
            let largest = f64::max(moved_y, moved_x);
            let mut back = ds.clone();
            back.features = rows.into();
            let note = projection_note(&ds, &back).unwrap().unwrap();
            assert_eq!(
                note,
                format!(
                    "shapes with projection round-off: 2 (the first, feature 2); the largest coordinate difference is {largest:e} degrees"
                )
            );
        }
    }

    /// A publish whose read-back has projection round-off says so through `shapefile()`, on any
    /// platform: a layer held in longitude/latitude (as a project saved by an older release keeps
    /// its copy), whose moves are converted into the file's system. Whether a given move's round
    /// trip is exact is up to the libm, so several are tried in each system: each gives the note
    /// exactly when its read-back differs, and at least one must, or the noted publish went
    /// untested. A layer held in the file's system, as one read now is, writes its coordinates as
    /// they are.
    #[test]
    fn a_publish_with_projection_round_off_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (mut noted, mut exact) = (Vec::new(), Vec::new());
        for code in ["EPSG:32616", "EPSG:2274"] {
            let crs = Crs::parse(code).unwrap();
            for dy in [0.01, 0.013, 0.017, 0.019, 0.023, 0.029, 0.031, 0.037, 0.041, 0.043, 0.047, 0.053] {
                let mut ds = parcels();
                ds.crs = Some(crs);
                crate::io::write_path_in(&ds, &path, crs).unwrap();
                let (native, sync) = read(&path);
                assert_eq!(native.held_in, crs, "{code}: read in the file's own system");
                let mut ds = native.in_lonlat().unwrap().into_owned();
                let mut rows: Vec<_> = ds.features.iter().cloned().collect();
                if let Some(Geometry::Polygon(polys)) = &mut rows[1].geometry {
                    polys[0][0][1].y += dy;
                }
                ds.features = rows.into();
                let published = shapefile(&ds, &path, &sync).unwrap();
                let (back, _) = read(&path);
                let off = differing(&ds, &back.in_lonlat().unwrap());
                assert!(off.is_empty() || off == [2], "{code} {dy}: unedited shapes changed: {off:?}");
                assert_eq!(published.notes.len(), usize::from(!off.is_empty()), "{code} {dy}: {:?}", published.notes);
                if let Some(note) = published.notes.first().map(crate::loss::Note::as_str) {
                    assert!(
                        note.contains("shapes with projection round-off: 1 (the first, feature 2)")
                            && note.ends_with(" degrees")
                            && !note.contains("difference is 0e0 "),
                        "{code} {dy}: {note}"
                    );
                    noted.push((code, dy));
                } else {
                    exact.push((code, dy));
                }
            }
        }
        assert!(
            !noted.is_empty(),
            "no move left projection round-off in either system ({} exact), so the noted publish went \
             untested; a more exact projection can do this: try other moves",
            exact.len()
        );
    }

    /// A shape's key tells kinds and the nesting of parts apart, and 0 from -0, which a match
    /// then doesn't take for the same shape; equal shapes share it.
    #[test]
    fn a_shapes_key_tells_kinds_and_parts_apart() {
        let c = |x: f64| Coord::new(x, 1.0);
        let key = |g: Geometry| number_geometry_key(Some(&g));
        let line = |parts: Vec<Vec<Coord>>| Geometry::Line(parts);
        let shape = line(vec![vec![c(1.0), c(2.0)]]);
        assert_eq!(key(shape.clone()), key(shape));
        assert_ne!(key(line(vec![vec![c(1.0), c(2.0)], vec![c(3.0)]])), key(line(vec![vec![c(1.0)], vec![c(2.0), c(3.0)]])));
        assert_ne!(key(Geometry::MultiPoint(vec![c(1.0), c(2.0)])), key(line(vec![vec![c(1.0), c(2.0)]])));
        assert_ne!(key(Geometry::Polygon(vec![vec![vec![c(1.0)]]])), key(line(vec![vec![c(1.0)]])));
        assert_ne!(
            key(Geometry::Polygon(vec![vec![vec![c(1.0)], vec![c(2.0)]]])),
            key(Geometry::Polygon(vec![vec![vec![c(1.0)]], vec![vec![c(2.0)]]]))
        );
        assert_ne!(key(Geometry::Point(c(0.0))), key(Geometry::Point(c(-0.0))));
        assert_ne!(number_geometry_key(None), key(Geometry::MultiPoint(Vec::new())));
    }

    /// `same_shapes` compares a stale-header `.shp` against a clean rewrite without copying the
    /// whole `.shp`, matching identical shapes and still catching a moved coordinate.
    #[test]
    fn same_shapes_handles_stale_shp_header() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("pts.shp");
        let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("id", FieldType::Integer)]);
        for i in 1..=5i32 {
            ds.push(Some(Geometry::Point(Coord::new(f64::from(i), f64::from(i) * 2.0))), vec![Value::Int(i64::from(i))]);
        }
        crate::io::write_path(&ds, &path).unwrap();
        let clean = std::fs::read(&path).unwrap();
        let mut stale = clean.clone();
        stale[24..28].copy_from_slice(&50i32.to_be_bytes());
        assert!(same_shapes(&stale, &clean, 0.0).unwrap().is_none());
        let mut moved = clean.clone();
        // First point's X coordinate (after 100-byte header + 8-byte record header + 4-byte shape type).
        moved[112..120].copy_from_slice(&99.0f64.to_le_bytes());
        assert!(same_shapes(&stale, &moved, 0.0).unwrap().is_some());
    }
    #[test]
    fn holds_needs_the_same_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("stage");
        std::fs::write(&path, b"abc").unwrap();
        assert!(holds(&path, b"abc").unwrap());
        for other in [&b"abd"[..], b"ab", b"abcd", b""] {
            assert!(!holds(&path, other).unwrap(), "{other:?}");
        }
        // Past a block, a difference in the last byte is seen.
        let long = vec![7u8; (1 << 20) + 3];
        std::fs::write(&path, &long).unwrap();
        assert!(holds(&path, &long).unwrap());
        let mut other = long.clone();
        *other.last_mut().unwrap() = 8;
        assert!(!holds(&path, &other).unwrap());
    }

    /// A refusal that the layer or the file's parts show is said before the layer is written in
    /// memory, with what writing it would have shown: field names a Shapefile can't hold, a
    /// feature without a shape of the layer's kind.
    #[test]
    fn a_refusal_the_layer_or_file_shows_comes_before_writing() {
        let refusal = |ds: &Dataset, path: &Path, sync: &Synced| {
            WRITTEN.with(|n| n.set(0));
            let e = shapefile(ds, path, sync).err().expect("refused").to_string();
            assert_eq!(WRITTEN.with(std::cell::Cell::get), 0, "written before refusing: {e}");
            e
        };
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (layer, sync) = written(&parcels(), &path);
        let before = file_bytes(&path);
        // A field whose name a Shapefile can't hold.
        let mut ds = layer.clone();
        ds.fields.push(Field::new("OWNER_NAME_LONGER", FieldType::Text));
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows.iter_mut().for_each(|r| r.attrs.push(Value::Null));
        ds.features = rows.into();
        let note = crate::io::shapefile_names_note(&ds.fields, "parcels.shp").unwrap();
        assert!(refusal(&ds, &path, &sync).contains(&note.text));
        // A feature whose shape was taken away.
        let mut ds = layer.clone();
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].geometry = None;
        ds.features = rows.into();
        assert!(refusal(&ds, &path, &sync).contains(&left_out_text(1)));
        assert_eq!(file_bytes(&path), before);
    }

    /// The bytes of each part of the Shapefile at `path` there is.
    fn file_bytes(path: &Path) -> Vec<Option<Vec<u8>>> {
        ["shp", "shx", "dbf", "prj", "cpg"].iter().map(|e| std::fs::read(path.with_extension(e)).ok()).collect()
    }

    /// A Cancel at any of a publish's checks stops it as a cancellation, not a refusal, and leaves
    /// the file as it was, with nothing staged beside it; with no Cancel, it publishes the edit.
    #[test]
    fn a_cancel_at_any_check_leaves_the_file_as_it_was() {
        use crate::progress::tests::Counted;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("parcels.shp");
        let (layer, _) = written(&parcels(), &path);
        let before = file_bytes(&path);
        // Every file there, hidden ones too (a part staged beside the file), but the lock a
        // publisher keeps.
        let entries = |dir: &Path| -> std::collections::BTreeSet<String> {
            std::fs::read_dir(dir)
                .unwrap()
                .map(|e| e.unwrap().file_name().into_string().unwrap())
                .filter(|n| !n.ends_with(".rustgis-lock"))
                .collect()
        };
        let names = entries(dir.path());
        let mut ds = layer.clone();
        let mut rows: Vec<_> = ds.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Text("Jones".into());
        ds.features = rows.into();
        let finished = (0..10_000).find(|&at| {
            let (_, sync) = read(&path);
            let probe = std::sync::Arc::new(Counted { after_checks: Some(at), ..Default::default() });
            let result = {
                let _installed = crate::progress::install(Some(probe));
                shapefile(&ds, &path, &sync)
            };
            match &result {
                Err(e) => {
                    assert!(matches!(e, DataError::Cancelled), "cancelled at check {at}: {e}");
                    assert_eq!(file_bytes(&path), before, "cancelled at check {at}");
                    assert_eq!(entries(dir.path()), names, "cancelled at check {at}");
                }
                Ok(_) => assert_ne!(file_bytes(&path), before),
            }
            result.is_ok()
        });
        assert!(finished.is_some_and(|at| at > 0), "{finished:?}");
    }
}
