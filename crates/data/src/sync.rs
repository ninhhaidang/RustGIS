//! The files a layer was read from, as they were when it was read ([`FileSync`]): what a layer
//! kept in the project compares with its source before its edits are written back to it, so
//! that writing them never overwrites a change made to the file since (#1385).

use serde::{Deserialize, Serialize};

/// The files of a source as they were at a moment: each one's name, size and SHA-256 hash, and
/// the files that weren't there. A Shapefile is its `.shp`, `.shx`, `.dbf`, `.prj` and `.cpg`
/// (the ones its reader opens); a GeoJSON file is itself. Only the contents count: a file
/// copied, touched or moved to another disk with the same bytes is the same file.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(from = "StoredFileSync", into = "StoredFileSync")]
pub struct FileSync {
    /// Each file by its name beside the source (`parcels.dbf`), with its stamp, or `None` for
    /// one that wasn't there, so a `.prj` added since counts as a change too.
    pub files: Vec<(String, Option<FileStamp>)>,
    /// Whether the record of a Shapefile was made looking for each part in every spelling
    /// (#1958); set on a Shapefile's record only, so another's is saved as before. A record
    /// without it, from an older RustGIS, looked for a `.shx` and `.prj` in lower case alone, so
    /// one it recorded missing may have been there in another case: that alone isn't a change.
    /// It is saved as one more entry of `files`, [`EVERY_SPELLING`] recorded missing, which an
    /// older RustGIS keeps as it is and skips: no part has that name, and a part recorded missing
    /// that isn't there is no change. So a project an older RustGIS saves again keeps it.
    pub every_spelling: bool,
}

/// The name of the entry that marks a record made looking for every spelling
/// ([`FileSync::every_spelling`]): with a `/`, no file beside the source has it.
const EVERY_SPELLING: &str = "./every spelling";

/// A [`FileSync`] as it is saved: its mark kept among its files ([`EVERY_SPELLING`]).
#[derive(Clone, Serialize, Deserialize)]
struct StoredFileSync {
    files: Vec<(String, Option<FileStamp>)>,
}

impl From<StoredFileSync> for FileSync {
    fn from(stored: StoredFileSync) -> Self {
        let every_spelling = stored.files.iter().any(|(n, _)| n == EVERY_SPELLING);
        let files = stored.files.into_iter().filter(|(n, _)| n != EVERY_SPELLING).collect();
        FileSync { files, every_spelling }
    }
}

impl From<FileSync> for StoredFileSync {
    fn from(sync: FileSync) -> Self {
        let mut files = sync.files;
        if sync.every_spelling {
            files.push((EVERY_SPELLING.to_string(), None));
        }
        StoredFileSync { files }
    }
}

/// One file as it was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct FileStamp {
    pub len: u64,
    /// The SHA-256 of its bytes, in hexadecimal.
    pub sha256: String,
}

/// A layer kept in the project that was read whole from a file it can be written back to (a
/// Shapefile, GeoJSON file or GeoParquet), as it and the file were at their last sync, when it was read: so
/// it can tell whether it has edits the file lacks and whether the file changed since.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Synced {
    /// The files, as they were.
    pub files: FileSync,
    /// The layer's [`rows_digest`] then: the file's as it read then too.
    pub rows: u64,
    /// For a layer held in a system of its own, its [`native_digest`] then, which is compared
    /// instead of [`Synced::rows`] when there is one: it hashes the coordinates as held, so it
    /// takes no conversion of the whole layer, and it still matches once the conversion to
    /// longitude/latitude changes (a datum grid downloaded). `rows` is kept beside it for the
    /// releases before it, which compare that. Such a release saves the project again without
    /// it, which loses nothing it needs: the record is then compared by `rows`, as before.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<u64>,
}

impl Synced {
    /// The record of `ds` as read from `files`: its [`rows_digest`], and its [`native_digest`]
    /// when it is held in a system other than longitude/latitude (else the two are the same).
    pub fn record(files: FileSync, ds: &crate::Dataset) -> crate::Result<Self> {
        let (rows, native) = digests(ds)?;
        Ok(Self { files, rows, native })
    }

    /// The digest recorded, to compare with [`Synced::digest_of`] a layer.
    pub fn digest(&self) -> u64 {
        self.native.unwrap_or(self.rows)
    }

    /// The digest of `ds` of the kind recorded: [`native_digest`] when the record has one, else
    /// [`rows_digest`] (a record saved by an older release, or of a layer in longitude/latitude).
    pub fn digest_of(&self, ds: &crate::Dataset) -> crate::Result<u64> {
        if self.native.is_some() { native_digest(ds) } else { rows_digest(ds) }
    }

    /// [`Synced::digest_of`] `ds` with each row's geometry as `rewrite` gives it when it gives one
    /// (a GeoParquet's rings wound as its metadata says), without a copy of the layer.
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn digest_of_rewritten(&self, ds: &crate::Dataset, rewrite: Rewrite<'_>) -> crate::Result<u64> {
        let native = self.native.is_some() && ds.coord_crs() != crate::raster::Crs::LonLat;
        let (rows, held) = hashes(ds, !native, native, None, Some(rewrite))?;
        Ok(if native { held } else { rows }.unwrap_or_default())
    }

    /// [`Synced::digest_of`] `ds` with its fields, and each row's values, in `order` (indices of
    /// its fields), read through that order rather than copied: a GeoJSON file as a reader before
    /// #4196 gave its fields, which a record saved then holds.
    pub fn digest_of_in(&self, ds: &crate::Dataset, order: &[usize]) -> crate::Result<u64> {
        let native = self.native.is_some() && ds.coord_crs() != crate::raster::Crs::LonLat;
        let (rows, held) = hashes(ds, !native, native, Some(order), None)?;
        Ok(if native { held } else { rows }.unwrap_or_default())
    }
}

/// A row's geometry rewritten for a digest, `None` to keep it as it is.
pub(crate) type Rewrite<'a> = &'a dyn Fn(&crate::Geometry) -> Option<crate::Geometry>;

/// A hash of what a dataset holds: its fields, coordinate system, and each row's geometry and
/// attributes in order (FNV-1a over their JSON, written to the hash as it is made). Not its name
/// or where it came from, or display aliases, which are no edit to the file. A number that isn't
/// finite, which JSON writes as null, is told from an empty cell by its position and bits, as the GeoPackage edit
/// rows are: clearing one is an edit. A project saves one as null (and says so), so a layer that
/// held one reads as edited once its project is opened again: it no longer holds what its file
/// does. Its work grows with the rows: each is counted as progress ([`crate::progress`]), and it
/// stops once the run is cancelled; the desktop app runs it off the UI thread.
pub fn rows_digest(ds: &crate::Dataset) -> crate::Result<u64> {
    Ok(hashes(ds, true, false, None, None)?.0.unwrap_or_default())
}

/// The digests [`Synced::record`] keeps of `ds`: its [`rows_digest`], and its [`native_digest`]
/// when it is held in a system other than longitude/latitude.
pub fn digests(ds: &crate::Dataset) -> crate::Result<(u64, Option<u64>)> {
    if ds.coord_crs() == crate::raster::Crs::LonLat {
        return Ok((rows_digest(ds)?, None));
    }
    let (rows, native) = hashes(ds, true, true, None, None)?;
    Ok((rows.unwrap_or_default(), native))
}

/// [`rows_digest`] over the geometry as the dataset holds it, in its own system, without
/// converting it to longitude/latitude; the same as [`rows_digest`] for a dataset held in
/// longitude/latitude.
pub fn native_digest(ds: &crate::Dataset) -> crate::Result<u64> {
    if ds.coord_crs() == crate::raster::Crs::LonLat {
        return rows_digest(ds);
    }
    Ok(hashes(ds, false, true, None, None)?.1.unwrap_or_default())
}

/// The digests of `ds`: its [`rows_digest`] (its geometry in longitude/latitude) when `lonlat`,
/// and its [`native_digest`] (as held) when `native`, in one pass over the rows; its fields and
/// values in `order` when one is given ([`Synced::digest_of_in`]), and a row's geometry as `rewrite`
/// gives it when it gives one ([`Synced::digest_of_rewritten`]).
fn hashes(
    ds: &crate::Dataset,
    lonlat: bool,
    native: bool,
    order: Option<&[usize]>,
    rewrite: Option<Rewrite<'_>>,
) -> crate::Result<(Option<u64>, Option<u64>)> {
    /// FNV-1a over the bytes written to it.
    struct Fnv(u64);
    impl std::io::Write for Fnv {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0 = buf.iter().fold(self.0, |h, b| (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3));
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    /// Writes `value`'s JSON to the hash (nothing, should it not write), then a byte JSON never
    /// writes, so values can't run into each other.
    fn put(h: &mut Fnv, value: &impl serde::Serialize) {
        let _ = serde_json::to_writer(&mut *h, value);
        h.0 = (h.0 ^ 0xff).wrapping_mul(0x0100_0000_01b3);
    }
    /// The rows' values past their geometry: a number that isn't finite by its bits.
    fn non_finite<'a>(h: &mut Fnv, attrs: impl Iterator<Item = crate::ValueRef<'a>>) {
        for (index, value) in attrs.enumerate() {
            if let crate::ValueRef::Float(number) = value
                && !number.is_finite()
            {
                put(h, &("non-finite", index, number.to_bits()));
            }
        }
    }
    // Whole Shapefile/GeoJSON reads record fields with no aliases. Clear display-only aliases
    // when comparing a layer, keeping the serialized form and existing saved digests unchanged.
    /// A row's values as [`crate::RowRef::saved_values`] writes them, in `order` when one is given.
    struct Saved<'a>(crate::RowRef<'a>, Option<&'a [usize]>);
    impl serde::Serialize for Saved<'_> {
        fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
            match self.1 {
                Some(order) => s.collect_seq(order.iter().map(|&i| self.0.value(i))),
                None => self.0.saved_values().serialize(s),
            }
        }
    }
    /// [`non_finite`] over a row's values, in `order` when one is given, without collecting them.
    fn non_finite_in(h: &mut Fnv, f: crate::RowRef<'_>, order: Option<&[usize]>) {
        match order {
            Some(order) => non_finite(h, order.iter().map(|&i| f.value(i))),
            None => non_finite(h, f.values()),
        }
    }
    let mut fields: Vec<crate::Field> = match order {
        Some(order) => order.iter().filter_map(|&i| ds.fields.get(i).cloned()).collect(),
        None => ds.fields.clone(),
    };
    for field in &mut fields {
        field.alias = None;
    }
    let start = |h: &mut Fnv| put(h, &(&fields, &ds.crs));
    let (mut a, mut b) = (Fnv(0xcbf2_9ce4_8422_2325), Fnv(0xcbf2_9ce4_8422_2325));
    start(&mut a);
    start(&mut b);
    // Its geometry in longitude/latitude, as every release before #2032 C2 held a file's rows
    // (converted by the same transformer the readers converted them with), so a digest saved
    // then still matches the file read now in its own coordinates. Or as held, with the system
    // it is held in (as a project saves it, not its display label), so the same numbers held in
    // another system differ.
    let held = ds.coord_crs();
    if held != crate::raster::Crs::LonLat {
        put(&mut b, &("held in", &held));
    }
    // A digest, not data placed: not a missing grid's loss ([`crate::raster::Reprojection::unnoted`]).
    // A local engineering drawing has no longitude/latitude (#1971), and no release before it
    // held one: its rows as held.
    let to = if lonlat && held != crate::raster::Crs::Engineering {
        Some(ds.lonlat_conversion().map(crate::raster::Reprojection::unnoted).map_err(crate::DataError::Format)?)
    } else {
        None
    };
    let converts = to.as_ref().filter(|t| !t.is_identity());
    crate::progress::begin(ds.features.len());
    for f in ds.features.rows() {
        // Only a row whose geometry is rewritten is copied, and only for its own hash.
        let rewritten = rewrite.and_then(|r| f.geometry().and_then(r));
        let geometry = rewritten.as_ref().or(f.geometry());
        if lonlat {
            match converts {
                Some(to) => put(&mut a, &(&geometry.map(|g| to.geometry(g)), Saved(f, order))),
                None => put(&mut a, &(geometry, Saved(f, order))),
            }
            non_finite_in(&mut a, f, order);
        }
        if native {
            put(&mut b, &(geometry, Saved(f, order)));
            non_finite_in(&mut b, f, order);
        }
        crate::progress::step(1)?;
    }
    Ok((lonlat.then_some(a.0), native.then_some(b.0)))
}

/// Whether `path` names a source whose files a [`FileSync`] records: a Shapefile, a `.geojson`
/// file or a GeoParquet. A `.json` file isn't one yet: it may hold a city model or a topology,
/// which can't be written back as they were read.
pub fn is_syncable(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".shp", ".geojson", ".parquet", ".geoparquet"].iter().any(|e| lower.ends_with(e))
}

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use super::{FileStamp, FileSync};
    use crate::sidecar::Sidecars;
    use crate::{DataError, Result};
    use std::path::{Path, PathBuf};

    /// The files of the source at `path`, each as a name beside it and its path: for a
    /// Shapefile the parts [`FileSync::parts_of`] names, otherwise the file alone.
    fn parts(path: &Path) -> Vec<(String, PathBuf)> {
        if path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("shp")) {
            return FileSync::parts_of(&Sidecars::shapefile(path));
        }
        named(vec![path.to_path_buf()])
    }

    /// Each path with its file name.
    fn named(paths: Vec<PathBuf>) -> Vec<(String, PathBuf)> {
        paths.into_iter().map(|p| (p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(), p)).collect()
    }

    /// What a recorded entry is among the parts there now.
    enum Pair {
        /// The part at this index of `now`.
        At(usize),
        /// A `.shx` an older lookup missed ([`missed_by_an_older_lookup`]): no change.
        Missed,
        /// None of them: the file is gone, or was never there.
        Gone,
    }

    /// Records name sibling files, so only a single ordinary path component is usable.
    fn sibling_name(name: &str) -> bool {
        use std::path::Component;
        let mut components = Path::new(name).components();
        matches!(components.next(), Some(Component::Normal(part)) if part == name)
            && components.next().is_none()
            && (!cfg!(windows) || !name.contains(':'))
    }

    #[test]
    fn recorded_companions_are_single_file_names() {
        assert!(sibling_name("Roads.PrJ"));
        assert!(sibling_name("Québec.shx"));
        for name in ["", ".", "..", "a/b", "./roads.shp", "roads.shp/"] {
            assert!(!sibling_name(name), "{name:?}");
        }
    }

    /// Each recorded entry's [`Pair`] among the parts there now (`now`), and which of `now` are
    /// the record's. A recorded name is the part of that name, else one whose name differs from
    /// it only in ASCII case when the two names reach one file: where the file system ignores
    /// case, a record can name `ROADS.shx` for what is `ROADS.SHX` now (made there, or before
    /// parts were found in any case), and it is that file, unchanged only when its size and hash
    /// are those recorded. Where case is told apart, a part under a new spelling (`ROADS.dbf`
    /// beside the recorded `ROADS.DBF`) is a new file.
    fn pair(sync: &FileSync, now: &[(String, PathBuf)]) -> (Vec<Pair>, Vec<bool>) {
        let files = &sync.files;
        let mut theirs = vec![false; now.len()];
        let mut pairs = Vec::with_capacity(files.len());
        for (name, was) in files {
            if !sibling_name(name) {
                pairs.push(Pair::Gone);
                continue;
            }
            let one_file =
                |(n, p): &(String, PathBuf)| n.eq_ignore_ascii_case(name) && crate::sidecar::same_file(&p.with_file_name(name), p);
            let exact = now.iter().position(|(n, _)| n == name);
            let missed = || now.iter().position(|part| missed_by_an_older_lookup(sync, name, was, part));
            let (pair, at) = match exact {
                Some(i) => (Pair::At(i), Some(i)),
                None => match missed() {
                    Some(i) => (Pair::Missed, Some(i)),
                    None => match now.iter().position(one_file) {
                        Some(i) => (Pair::At(i), Some(i)),
                        None => (Pair::Gone, None),
                    },
                },
            };
            if let Some(t) = at.and_then(|i| theirs.get_mut(i)) {
                *t = true;
            }
            pairs.push(pair);
        }
        (pairs, theirs)
    }

    /// Whether the record's `name`, recorded missing, is a name an older RustGIS looked a part up
    /// by alone: before #1958 a Shapefile's `.shx` and `.prj` were looked for in lower case only
    /// (`ROADS.shx`, `ROADS.prj`), so one there in another case (`ROADS.SHX`) was recorded
    /// missing. Such an entry says nothing of the file there now under another spelling. A
    /// record this version made ([`FileSync::every_spelling`]) looked for every spelling, so one
    /// there now that it recorded missing was added since.
    fn older_lookup_name(sync: &FileSync, name: &str, was: &Option<FileStamp>) -> bool {
        if sync.every_spelling {
            return false;
        }
        let Some((stem, _)) = sync.files.first().and_then(|(n, _)| n.rsplit_once('.')) else { return false };
        was.is_none() && [".shx", ".prj"].iter().any(|ext| name.strip_suffix(ext) == Some(stem))
    }

    /// Whether the record's `name`, recorded missing, was [missed by an older
    /// lookup](older_lookup_name) and is there now (`now`) under another spelling: it isn't
    /// counted as a change by itself, as the record can't say what it held. A `.shx` holds only
    /// where each record of the `.shp` is, which a publish writes again from the `.shp`; a
    /// `.prj` is said ([`FileSync::unverified_among`]), and a publish takes it only when the file
    /// read in that system is the layer as it was read.
    fn missed_by_an_older_lookup(sync: &FileSync, name: &str, was: &Option<FileStamp>, now: &(String, PathBuf)) -> bool {
        older_lookup_name(sync, name, was) && now.0 != name && now.0.eq_ignore_ascii_case(name) && now.1.exists()
    }

    /// The name a differing file is reported under: the one it has now when it is there (a part
    /// added as `a.CPG` where `a.cpg` was recorded missing), else the one recorded.
    fn shown(recorded: &str, now: &(String, PathBuf)) -> String {
        if now.1.exists() { now.0.clone() } else { recorded.to_string() }
    }

    /// The file's size, or `None` when it isn't there.
    fn len(path: &Path) -> Result<Option<u64>> {
        match std::fs::metadata(path) {
            Ok(m) if m.is_file() => Ok(Some(m.len())),
            Ok(_) => Err(DataError::Format(format!("{} isn't a file", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    }

    /// The SHA-256 of the file's bytes, read a block at a time, each counted as progress
    /// ([`crate::progress`]) and stopping once the run is cancelled.
    fn sha256(path: &Path) -> Result<String> {
        use sha2::Digest;
        use std::io::Read;
        let mut file = crate::provenance::open(path)?;
        let metadata = file.metadata().ok();
        let mut hasher = sha2::Sha256::new();
        let mut buf = vec![0u8; 1 << 16];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(buf.get(..n).unwrap_or_default());
            crate::progress::step(n)?;
        }
        let hash: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
        crate::provenance::hashed(path, metadata.as_ref(), hash.clone());
        Ok(hash)
    }

    /// Whether a record is of a Shapefile: its first file, the source, is a `.shp`.
    fn shapefile_record(files: &[(String, Option<FileStamp>)]) -> bool {
        files.first().is_some_and(|(n, _)| n.rsplit_once('.').is_some_and(|(_, e)| e.eq_ignore_ascii_case("shp")))
    }

    /// Bytes as a progress count.
    fn count(bytes: u64) -> usize {
        usize::try_from(bytes).unwrap_or(usize::MAX)
    }

    impl FileSync {
        /// The files of the source at `path` as they are now, each read whole to hash it.
        pub fn read(path: &Path) -> Result<FileSync> {
            let parts = parts(path);
            let total = parts.iter().filter_map(|(_, p)| std::fs::metadata(p).ok()).map(|m| m.len()).sum();
            crate::progress::begin(count(total));
            let mut files = Vec::new();
            for (name, p) in parts {
                let stamp = match len(&p)? {
                    None => None,
                    Some(len) => Some(FileStamp { len, sha256: sha256(&p)? }),
                };
                files.push((name, stamp));
            }
            Ok(FileSync { every_spelling: shapefile_record(&files), files })
        }

        /// The files of the source at `path` as just written: each of `written` (a path and
        /// the bytes written to it) by those bytes, so a write made since by someone else isn't
        /// taken for this one; any other part as it is on the disk.
        pub fn of_written(path: &Path, written: &[(PathBuf, Vec<u8>)]) -> Result<FileSync> {
            FileSync::of_written_among(&parts(path), written)
        }

        /// The parts of a Shapefile a record keeps, each as a name and its path, as `files` found
        /// them: the `.shp`, then its `.shx`, `.dbf`, `.prj` and `.cpg` each in whichever case is
        /// there, else as a new one would be named.
        pub(crate) fn parts_of(files: &Sidecars) -> Vec<(String, PathBuf)> {
            let mut paths = vec![files.file().to_path_buf()];
            paths.extend(crate::sidecar::SHAPEFILE_COMPANIONS.map(|ext| files.path(ext)));
            named(paths)
        }

        /// As [`FileSync::of_written`], with the source's parts as [`FileSync::parts_of`] gives them.
        pub(crate) fn of_written_among(now: &[(String, PathBuf)], written: &[(PathBuf, Vec<u8>)]) -> Result<FileSync> {
            use sha2::Digest;
            let mut files = Vec::new();
            for (name, p) in now.iter().cloned() {
                let stamp = match written.iter().find(|(w, _)| *w == p) {
                    Some((_, bytes)) => Some(FileStamp {
                        len: bytes.len() as u64,
                        sha256: sha2::Sha256::digest(bytes).iter().map(|b| format!("{b:02x}")).collect(),
                    }),
                    None => match len(&p)? {
                        None => None,
                        Some(len) => Some(FileStamp { len, sha256: sha256(&p)? }),
                    },
                };
                files.push((name, stamp));
            }
            Ok(FileSync { every_spelling: shapefile_record(&files), files })
        }

        /// Runs `read`, which reads the source at `path`, and returns with its result the files
        /// as they were just before it ran (`None` when a part couldn't be read). Hashed before
        /// the read, the record can only be older than what was read: a write while it ran, or
        /// after, leaves the file unlike the record, so it shows as changed and is never written
        /// over. That costs one more pass over the files than the read, about a second for every
        /// 250 MB of them where SHA-256 runs at 250 MB/s: about 17 for a part of the largest a reader
        /// takes ([`crate::io::max_bytes`], 4 GiB at most). It runs on the thread that reads: off the UI
        /// thread for a file read ahead, on the calling thread for one `layer.addData` reads
        /// whole there (a GeoJSON file that isn't a FeatureCollection). Errs,
        /// without reading, when the run is cancelled while the files are hashed.
        pub fn around<R>(path: &Path, read: impl FnOnce() -> R) -> Result<(R, Option<FileSync>)> {
            let before = match FileSync::read(path) {
                Ok(sync) => Some(sync),
                Err(DataError::Cancelled) => return Err(DataError::Cancelled),
                Err(_) => None,
            };
            Ok((read(), before))
        }

        /// The names of the files that differ now from this record: changed, added, removed or
        /// unreadable. Empty when the source is as it was. A file of the size recorded is read
        /// whole and hashed, so its work grows with the file: a caller on the desktop's UI
        /// thread does it on a thread of its own. Errs only when the run is cancelled.
        pub fn changed(&self, path: &Path) -> Result<Vec<String>> {
            self.changed_among(&parts(path))
        }

        /// Whether every file is as recorded by its size, told by looking at each recorded name
        /// alone, without listing the folder (a source checked often, as the desktop's watch on
        /// it does): for a Shapefile, also that no other spelling of a part's name is there but
        /// one that reaches the same file. `false` whenever something differs or might.
        fn sized_as_recorded(&self, path: &Path) -> bool {
            let shapefile = shapefile_record(&self.files);
            self.files.iter().all(|(name, was)| {
                if !sibling_name(name) {
                    return false;
                }
                let p = path.with_file_name(name);
                let sized = match was {
                    Some(was) => len(&p).is_ok_and(|l| l == Some(was.len)),
                    None => p.symlink_metadata().is_err(),
                };
                let Some((_, ext)) = name.rsplit_once('.').filter(|_| shapefile && sized) else { return sized };
                // Another spelling there is a change only when it would be taken instead: before
                // the one recorded, in the order spellings are taken in, or where the record says
                // the part was missing (but for a name an older lookup missed it by).
                let spellings = crate::sidecar::case_spellings(&ext.to_ascii_lowercase());
                let rank = spellings.iter().position(|e| e == ext).unwrap_or(0);
                let excused = older_lookup_name(self, name, was);
                spellings.iter().enumerate().filter(|(_, e)| *e != ext).all(|(i, e)| {
                    let other = p.with_extension(e);
                    let there = other.symlink_metadata().is_ok();
                    match was {
                        Some(_) => !there || i > rank || crate::sidecar::same_file(&other, &p),
                        None => !there || excused,
                    }
                })
            })
        }

        /// The names of the parts there now that a record from an older RustGIS couldn't speak
        /// for ([`missed_by_an_older_lookup`]), so [`FileSync::changed`] doesn't count them: the
        /// caller about to write over the file checks them otherwise.
        pub(crate) fn unverified_among(&self, now: &[(String, PathBuf)]) -> Vec<String> {
            self.files
                .iter()
                .filter_map(|(name, was)| now.iter().find(|part| missed_by_an_older_lookup(self, name, was, part)))
                .map(|(n, _)| n.clone())
                .collect()
        }

        /// As [`FileSync::changed`], with the source's parts as [`FileSync::parts_of`] gives them.
        pub(crate) fn changed_among(&self, now: &[(String, PathBuf)]) -> Result<Vec<String>> {
            self.changed_among_inner(now, false)
        }

        /// As [`FileSync::changed`], but returns an I/O error instead of counting an unreadable
        /// file as differing: used by the desktop watcher so a temporary content-read failure
        /// reports unreadable and retries on the next scan rather than recording a lasting
        /// mismatch.
        pub fn try_changed(&self, path: &Path) -> Result<Vec<String>> {
            self.changed_among_inner(&parts(path), true)
        }

        fn changed_among_inner(&self, now: &[(String, PathBuf)], err_on_io: bool) -> Result<Vec<String>> {
            let mut changed = Vec::new();
            let (pairs, theirs) = pair(self, now);
            // Files there now that aren't the record's; not a name `parts` gives for a part that
            // isn't there.
            for ((name, p), theirs) in now.iter().zip(&theirs) {
                if !theirs && p.exists() {
                    changed.push(name.clone());
                }
            }
            let total = self.files.iter().filter_map(|(_, s)| s.as_ref()).map(|s| s.len).sum();
            crate::progress::begin(count(total));
            for ((name, was), pair) in self.files.iter().zip(&pairs) {
                if !sibling_name(name) {
                    changed.push(name.clone());
                    continue;
                }
                let part = match pair {
                    Pair::Missed => continue,
                    Pair::At(i) => now.get(*i),
                    Pair::Gone => None,
                };
                let Some(part) = part else {
                    // Out of the set now: changed if it held anything.
                    if was.is_some() {
                        changed.push(name.clone());
                    }
                    continue;
                };
                let p = &part.1;
                let same = match (was, len(p)) {
                    (None, Ok(None)) => true,
                    (Some(was), Ok(Some(len))) if len == was.len => match sha256(p) {
                        Ok(hash) => hash == was.sha256,
                        Err(DataError::Cancelled) => return Err(DataError::Cancelled),
                        Err(e @ DataError::Io(_)) if err_on_io => return Err(e),
                        Err(_) => false,
                    },
                    (_, Err(e @ DataError::Io(_))) if err_on_io => return Err(e),
                    _ => false,
                };
                if !same {
                    changed.push(shown(name, part));
                }
            }
            Ok(changed)
        }

        /// The names of the files that differ from this record by what metadata alone shows:
        /// added, removed, or another length. Reads no file, so a change that keeps every length
        /// isn't seen; [`FileSync::changed`] hashes them. An unreadable file counts as differing.
        pub fn resized(&self, path: &Path) -> Vec<String> {
            if self.sized_as_recorded(path) {
                return Vec::new();
            }
            let now = parts(path);
            let (pairs, theirs) = pair(self, &now);
            let mut differ: Vec<String> =
                now.iter().zip(&theirs).filter(|((_, p), theirs)| !**theirs && p.exists()).map(|((n, _), _)| n.clone()).collect();
            for ((name, was), pair) in self.files.iter().zip(&pairs) {
                if !sibling_name(name) {
                    differ.push(name.clone());
                    continue;
                }
                let part = match pair {
                    Pair::Missed => continue,
                    Pair::At(i) => now.get(*i),
                    Pair::Gone => None,
                };
                let same = match (was, part.map(|(_, p)| len(p))) {
                    (None, None | Some(Ok(None))) => true,
                    (Some(was), Some(Ok(Some(len)))) => len == was.len,
                    _ => false,
                };
                if !same {
                    differ.push(part.map_or_else(|| name.clone(), |part| shown(name, part)));
                }
            }
            differ
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn resized_sees_lengths_and_presence_without_reading() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.geojson");
        std::fs::write(&path, "{}").unwrap();
        let record = FileSync::read(&path).unwrap();
        assert!(record.resized(&path).is_empty());
        std::fs::write(&path, "[]").unwrap();
        assert!(record.resized(&path).is_empty(), "same length: only a hash tells");
        std::fs::write(&path, "{ }").unwrap();
        assert_eq!(record.resized(&path), ["a.geojson"]);
        std::fs::remove_file(&path).unwrap();
        assert_eq!(record.resized(&path), ["a.geojson"]);
    }

    #[test]
    fn a_shapefile_set_records_its_companions_and_the_missing_ones() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for ext in ["shp", "shx", "dbf"] {
            std::fs::write(d.join(format!("a.{ext}")), ext).unwrap();
        }
        std::fs::write(d.join("a.cpg"), "UTF-8").unwrap();
        let path = d.join("a.shp");
        let sync = FileSync::read(&path).unwrap();
        let names: Vec<(&str, bool)> = sync.files.iter().map(|(n, s)| (n.as_str(), s.is_some())).collect();
        assert_eq!(names, [("a.shp", true), ("a.shx", true), ("a.dbf", true), ("a.prj", false), ("a.cpg", true)]);
        assert!(sync.changed(&path).unwrap().is_empty());
    }

    #[test]
    fn changes_are_named_and_a_touch_is_not_one() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        let path = d.join("a.shp");
        for ext in ["shp", "shx", "dbf"] {
            std::fs::write(d.join(format!("a.{ext}")), ext).unwrap();
        }
        let sync = FileSync::read(&path).unwrap();
        // The same bytes written again: not a change.
        std::fs::write(d.join("a.dbf"), "dbf").unwrap();
        assert!(sync.changed(&path).unwrap().is_empty());
        // Other bytes of the same length, a file added and one removed.
        std::fs::write(d.join("a.dbf"), "DBF").unwrap();
        std::fs::write(d.join("a.prj"), "GEOGCS").unwrap();
        std::fs::remove_file(d.join("a.shx")).unwrap();
        assert_eq!(sync.changed(&path).unwrap(), ["a.shx", "a.dbf", "a.prj"]);
    }

    /// A copy that keeps times (`cp -p`, `rsync -t`) can put back the size and time a file had
    /// with other bytes: the hash still tells.
    #[test]
    fn a_rewrite_that_puts_the_time_back_is_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.geojson");
        std::fs::write(&path, "{}").unwrap();
        let sync = FileSync::read(&path).unwrap();
        let time = std::fs::metadata(&path).unwrap().modified().unwrap();
        std::fs::write(&path, "[]").unwrap();
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(time).unwrap();
        assert_eq!(sync.changed(&path).unwrap(), ["a.geojson"]);
    }

    #[test]
    fn a_removed_cpg_is_named_as_it_was_spelled() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for ext in ["shp", "shx", "dbf"] {
            std::fs::write(d.join(format!("a.{ext}")), ext).unwrap();
        }
        // Recorded under a spelling no file has now: as `a.CPG` is once removed on a
        // case-sensitive file system (one that ignores case would find `a.cpg` there).
        let path = d.join("a.shp");
        let mut sync = FileSync::read(&path).unwrap();
        let cpg = sync.files.iter_mut().find(|(n, _)| n == "a.cpg").unwrap();
        *cpg = ("a.CPG".into(), Some(FileStamp { len: 5, sha256: "00".into() }));
        assert_eq!(sync.changed(&path).unwrap(), ["a.CPG"]);
    }

    /// A record naming `a.shx` for what is `a.SHX` now: where the file system ignores case, the
    /// same file, unchanged when its size and hash are those recorded and changed, said under
    /// the name it has now, when they aren't; where case is told apart, a new file, and the
    /// recorded one gone.
    #[test]
    fn a_part_recorded_in_another_case_is_compared_by_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for ext in ["shp", "SHX", "dbf"] {
            std::fs::write(d.join(format!("a.{ext}")), ext.to_ascii_lowercase()).unwrap();
        }
        let path = d.join("a.shp");
        let mut sync = FileSync::read(&path).unwrap();
        let shx = sync.files.iter_mut().find(|(n, _)| n.eq_ignore_ascii_case("a.shx")).unwrap();
        assert_eq!(shx.0, "a.SHX");
        shx.0 = "a.shx".into();
        if !crate::sidecar::tests::ignores_case(d) {
            assert_eq!(sync.changed(&path).unwrap(), ["a.SHX", "a.shx"]);
            assert_eq!(sync.resized(&path), ["a.SHX", "a.shx"]);
            return;
        }
        assert!(sync.changed(&path).unwrap().is_empty());
        assert!(sync.resized(&path).is_empty());
        std::fs::write(d.join("a.SHX"), "SHX").unwrap();
        assert_eq!(sync.changed(&path).unwrap(), ["a.SHX"]);
        std::fs::write(d.join("a.SHX"), "shx!").unwrap();
        assert_eq!(sync.resized(&path), ["a.SHX"]);
    }

    /// A `.cpg` added in another case than the one recorded missing is said under its own name.
    #[test]
    fn a_part_added_in_another_case_is_named_as_it_is_spelled() {
        let dir = tempfile::tempdir().unwrap();
        let d = dir.path();
        for ext in ["shp", "shx", "dbf"] {
            std::fs::write(d.join(format!("a.{ext}")), ext).unwrap();
        }
        let path = d.join("a.shp");
        let sync = FileSync::read(&path).unwrap();
        assert!(sync.files.iter().any(|(n, s)| n == "a.cpg" && s.is_none()));
        std::fs::write(d.join("a.CPG"), "UTF-8").unwrap();
        assert_eq!(sync.changed(&path).unwrap(), ["a.CPG"]);
        assert_eq!(sync.resized(&path), ["a.CPG"]);
    }

    #[test]
    fn a_write_while_reading_shows_as_a_change() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.geojson");
        std::fs::write(&path, "{}").unwrap();
        let ((), sync) = FileSync::around(&path, || std::fs::write(&path, "[]").unwrap()).unwrap();
        assert_eq!(sync.unwrap().changed(&path).unwrap(), ["a.geojson"]);
        let ((), sync) = FileSync::around(&path, || ()).unwrap();
        assert!(sync.unwrap().changed(&path).unwrap().is_empty());
    }

    #[test]
    fn a_rows_digest_tells_a_non_finite_number_from_an_empty_cell() {
        use crate::{Dataset, Feature, Field, FieldType, GeometryType, Value};
        let row = |v: Value| vec![Feature { id: 1, geometry: None, attrs: vec![v] }].into();
        let mut ds = Dataset::new("a".to_string(), GeometryType::None, vec![Field::new("v", FieldType::Double)]);
        ds.features = row(Value::Float(f64::NAN));
        let digest = |v: Value| {
            let mut d = ds.clone();
            d.features = row(v);
            rows_digest(&d).unwrap()
        };
        // Clearing it is an edit, and so is a project's saving it as null.
        let reopened: Dataset = serde_json::from_value(serde_json::to_value(&ds).unwrap()).unwrap();
        assert_ne!(rows_digest(&reopened).unwrap(), rows_digest(&ds).unwrap());
        assert_eq!(rows_digest(&reopened).unwrap(), digest(Value::Null));
        assert_ne!(digest(Value::Float(f64::INFINITY)), digest(Value::Float(f64::NAN)));
        assert_eq!(digest(Value::Float(f64::NAN)), rows_digest(&ds).unwrap());
    }

    /// The digest is saved in projects with no version: a change in how fields, coordinate
    /// systems, geometry or values serialize changes every saved one, and each layer of an older
    /// project would then show as edited. This pins it; a change needs a way to read the old one.
    #[test]
    fn a_rows_digest_is_pinned() {
        use crate::{Coord, Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value};
        let mut ds = Dataset::new(
            "a".to_string(),
            GeometryType::Point,
            vec![Field::new("name", FieldType::Text), Field::new("n", FieldType::Integer)],
        );
        ds.features = vec![Feature {
            id: 1,
            geometry: Some(Geometry::Point(Coord { x: -90.05, y: 35.15 })),
            attrs: vec![Value::Text("Main St".into()), Value::Int(4)],
        }]
        .into();
        assert_eq!(rows_digest(&ds).unwrap(), 1_724_049_670_388_433_092);
        ds.fields[0].alias = Some("Street name".into());
        assert_eq!(rows_digest(&ds).unwrap(), 1_724_049_670_388_433_092, "an alias changes display, not file contents");
    }

    /// A layer held in a system of its own is recorded by its own coordinates too, compared in
    /// their place, while the longitude/latitude digest older releases compare is kept beside
    /// them. A layer in longitude/latitude is recorded as before, with no second digest, and a
    /// record saved without one is compared as before.
    #[test]
    fn a_held_layer_is_recorded_by_its_own_coordinates_too() {
        use crate::{Coord, Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value};
        let mut lonlat = Dataset::new("a".to_string(), GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        lonlat.features =
            vec![Feature { id: 1, geometry: Some(Geometry::Point(Coord { x: 7.4, y: 46.9 })), attrs: vec![Value::Int(4)] }].into();
        let files = FileSync::default();
        let plain = Synced::record(files.clone(), &lonlat).unwrap();
        assert_eq!(plain, Synced { files: files.clone(), rows: rows_digest(&lonlat).unwrap(), native: None });
        assert_eq!(serde_json::to_string(&plain).unwrap(), r#"{"files":{"files":[]},"rows":"#.to_string() + &plain.rows.to_string() + "}");
        assert_eq!(native_digest(&lonlat).unwrap(), rows_digest(&lonlat).unwrap());

        let lv95 = crate::raster::Crs::from_epsg(2056).unwrap();
        let mut held = lonlat.clone();
        held.crs = Some(lv95);
        held.held_in = lv95;
        held.features =
            vec![Feature { id: 1, geometry: Some(Geometry::Point(Coord { x: 2_600_000.0, y: 1_200_000.0 })), attrs: vec![Value::Int(4)] }]
                .into();
        let record = Synced::record(files.clone(), &held).unwrap();
        assert_eq!(record.rows, rows_digest(&held).unwrap());
        assert_eq!(record.native, Some(native_digest(&held).unwrap()));
        assert_ne!(record.native, Some(record.rows));
        assert_eq!(record.digest_of(&held).unwrap(), record.digest());
        // Read back, and as an older release saved it: compared by the longitude/latitude one.
        let text = serde_json::to_string(&record).unwrap();
        assert_eq!(serde_json::from_str::<Synced>(&text).unwrap(), record);
        let older = Synced { native: None, ..record.clone() };
        assert_eq!(serde_json::from_str::<Synced>(&serde_json::to_string(&older).unwrap()).unwrap(), older);
        assert_eq!(older.digest_of(&held).unwrap(), older.digest());
        // An edit shows by either.
        let mut edited = held.clone();
        let mut rows: Vec<_> = edited.features.iter().cloned().collect();
        rows[0].attrs[0] = Value::Int(5);
        edited.features = rows.into();
        assert_ne!(record.digest_of(&edited).unwrap(), record.digest());
        assert_ne!(older.digest_of(&edited).unwrap(), older.digest());
        // The same numbers held in another system are another layer.
        let mut other = held.clone();
        other.held_in = crate::raster::Crs::from_epsg(21781).unwrap();
        assert_ne!(native_digest(&other).unwrap(), native_digest(&held).unwrap());
    }

    /// A held layer recorded with its fields in another order (as releases before #4196 read a
    /// GeoJSON file's, sorted) matches the layer read now through that order: by its own
    /// coordinates when the record has them, else by longitude/latitude as before.
    #[test]
    fn a_held_layer_matches_a_record_in_another_field_order() {
        use crate::{Coord, Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value};
        let lv95 = crate::raster::Crs::from_epsg(2056).unwrap();
        let layer = |names: [&str; 2], attrs: Vec<Value>| {
            let fields = names.into_iter().map(|n| Field::new(n, FieldType::Integer)).collect();
            let mut ds = Dataset::new("a".to_string(), GeometryType::Point, fields);
            ds.crs = Some(lv95);
            ds.held_in = lv95;
            ds.features = vec![Feature { id: 1, geometry: Some(Geometry::Point(Coord { x: 2_600_000.0, y: 1_200_000.0 })), attrs }].into();
            ds
        };
        let before = layer(["b", "a"], vec![Value::Int(2), Value::Int(1)]);
        let now = layer(["a", "b"], vec![Value::Int(1), Value::Int(2)]);
        let record = Synced::record(FileSync::default(), &before).unwrap();
        assert!(record.native.is_some());
        assert_ne!(record.digest_of(&now).unwrap(), record.digest());
        assert_eq!(record.digest_of_in(&now, &[1, 0]).unwrap(), record.digest());
        assert_ne!(record.digest_of_in(&now, &[0, 1]).unwrap(), record.digest());
        let older = Synced { native: None, ..record };
        assert_eq!(older.digest_of_in(&now, &[1, 0]).unwrap(), older.digest());
    }

    #[test]
    fn a_record_round_trips() {
        let sync = FileSync {
            files: vec![("a.shp".into(), Some(FileStamp { len: 2, sha256: "ab".into() })), ("a.prj".into(), None)],
            every_spelling: true,
        };
        let text = serde_json::to_string(&sync).unwrap();
        assert_eq!(text, r#"{"files":[["a.shp",{"len":2,"sha256":"ab"}],["a.prj",null],["./every spelling",null]]}"#);
        assert_eq!(serde_json::from_str::<FileSync>(&text).unwrap(), sync);
        // A record from an older RustGIS has no mark: it reads, and is saved again, without one.
        let old = r#"{"files":[["a.shp",{"len":2,"sha256":"ab"}],["a.prj",null]]}"#;
        let read = serde_json::from_str::<FileSync>(old).unwrap();
        assert!(!read.every_spelling);
        assert_eq!(serde_json::to_string(&read).unwrap(), old);
        // Only a Shapefile's record is marked: a GeoJSON file's is saved as before.
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.geojson"), "{}").unwrap();
        std::fs::write(dir.path().join("b.shp"), "x").unwrap();
        let geojson = FileSync::read(&dir.path().join("a.geojson")).unwrap();
        assert!(!geojson.every_spelling);
        assert!(!serde_json::to_string(&geojson).unwrap().contains("every spelling"));
        assert!(FileSync::read(&dir.path().join("b.shp")).unwrap().every_spelling);
    }

    #[cfg(unix)]
    #[test]
    fn try_changed_reports_io_error_while_changed_keeps_conservative_diff() {
        use std::os::unix::fs::PermissionsExt;
        struct Restore(std::path::PathBuf);
        impl Drop for Restore {
            fn drop(&mut self) {
                let _ = std::fs::set_permissions(&self.0, std::fs::Permissions::from_mode(0o644));
            }
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a.geojson");
        std::fs::write(&path, r#"{"type":"FeatureCollection","features":[]}"#).unwrap();
        let record = FileSync::read(&path).unwrap();
        let _restore = Restore(path.clone());
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o000)).unwrap();
        if std::fs::File::open(&path).is_ok() {
            // Running as root bypasses 0o000 permissions.
            return;
        }
        assert!(matches!(record.try_changed(&path), Err(crate::DataError::Io(_))));
        assert_eq!(record.changed(&path).unwrap(), vec!["a.geojson"]);
    }
}
