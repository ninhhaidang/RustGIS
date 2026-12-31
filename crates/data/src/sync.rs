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
        let (rows, held) = hashes(ds, !native, native, None, Some(rewrite), crate::threads::max())?;
        Ok(if native { held } else { rows }.unwrap_or_default())
    }

    /// [`Synced::digest_of`] `ds` with its fields, and each row's values, in `order` (indices of
    /// its fields), read through that order rather than copied: a GeoJSON file as a reader before
    /// #4196 gave its fields, which a record saved then holds.
    pub fn digest_of_in(&self, ds: &crate::Dataset, order: &[usize]) -> crate::Result<u64> {
        let native = self.native.is_some() && ds.coord_crs() != crate::raster::Crs::LonLat;
        let (rows, held) = hashes(ds, !native, native, Some(order), None, crate::threads::max())?;
        Ok(if native { held } else { rows }.unwrap_or_default())
    }
}

/// A row's shape rewritten for a digest, `None` to keep it as it is.
pub(crate) type Rewrite<'a> = &'a (dyn Fn(crate::RowRef<'_>) -> Option<crate::Shape> + Sync);

/// A hash of what a dataset holds: its fields, coordinate system, and each row's geometry and
/// attributes in order (FNV-1a over their JSON, written to the hash as it is made). Not its name
/// or where it came from, or display aliases, which are no edit to the file. A number that isn't
/// finite, which JSON writes as null, is told from an empty cell by its position and bits, as the GeoPackage edit
/// rows are: clearing one is an edit. A project saves one as null (and says so), so a layer that
/// held one reads as edited once its project is opened again: it no longer holds what its file
/// does. Its work grows with the rows: each is counted as progress ([`crate::progress`]), and it
/// stops once the run is cancelled; the desktop app runs it off the UI thread.
pub fn rows_digest(ds: &crate::Dataset) -> crate::Result<u64> {
    Ok(hashes(ds, true, false, None, None, crate::threads::max())?.0.unwrap_or_default())
}

/// The digests [`Synced::record`] keeps of `ds`: its [`rows_digest`], and its [`native_digest`]
/// when it is held in a system other than longitude/latitude.
pub fn digests(ds: &crate::Dataset) -> crate::Result<(u64, Option<u64>)> {
    digests_on(ds, crate::threads::max())
}

/// [`digests`] on `threads` threads.
fn digests_on(ds: &crate::Dataset, threads: usize) -> crate::Result<(u64, Option<u64>)> {
    let lonlat = ds.coord_crs() == crate::raster::Crs::LonLat;
    let (rows, native) = hashes(ds, true, !lonlat, None, None, threads)?;
    Ok((rows.unwrap_or_default(), native))
}

/// [`rows_digest`] on `threads` threads.
#[cfg(not(target_arch = "wasm32"))]
fn rows_digest_on(ds: &crate::Dataset, threads: usize) -> crate::Result<u64> {
    Ok(hashes(ds, true, false, None, None, threads)?.0.unwrap_or_default())
}

/// The digests of a layer that a publish's record needs before anything is written, the layer
/// they were made of, and the grid generation they were made in: a publish that reads the layer
/// back exactly as it is ([`Known::of_same`]) takes them for the rows read back rather than
/// hashing those again. Only the ones asked for are made, as a publish without them would: the
/// [`native_digest`] of a layer held in a system other than longitude/latitude, and its
/// [`rows_digest`] when asked, or when it is held in longitude/latitude. A publish that reads back
/// something else then costs no more than one that never kept them. It borrows the layer, so the
/// layer can't change while they are kept, and the publish writes the layer it holds, so they
/// can't be given to the publish of another. Desktop only: the browser doesn't publish.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy)]
pub struct Known<'a> {
    layer: &'a crate::Dataset,
    rows: Option<u64>,
    native: Option<u64>,
    generation: u64,
}

#[cfg(not(target_arch = "wasm32"))]
impl<'a> Known<'a> {
    /// The digests of `ds`, as made now: its [`native_digest`] when it is held in a system other
    /// than longitude/latitude, and its [`rows_digest`] too when `lonlat` (both in one pass), or
    /// alone when it is held in longitude/latitude.
    pub fn of(ds: &'a crate::Dataset, lonlat: bool) -> crate::Result<Self> {
        // Taken before: a grid that comes while they are made counts as come after.
        let generation = crate::raster::crs::grid_generation();
        let (rows, native) = if lonlat || ds.coord_crs() == crate::raster::Crs::LonLat {
            let (rows, native) = digests(ds)?;
            (Some(rows), native)
        } else {
            (None, Some(native_digest(ds)?))
        };
        Ok(Known { layer: ds, rows, native, generation })
    }

    /// The layer they were made of.
    pub fn layer(&self) -> &'a crate::Dataset {
        self.layer
    }

    /// Its [`rows_digest`], when made.
    pub fn rows(&self) -> Option<u64> {
        self.rows
    }

    /// Its [`native_digest`], when the layer is held in a system other than longitude/latitude.
    pub fn native(&self) -> Option<u64> {
        self.native
    }

    /// Its digests as made, for `back`, when they are `back`'s: when `back` holds what the layer
    /// they were made of holds, to the bit ([`same_to_the_bit`]), and no grid came or went since
    /// they were made, which could convert the same places otherwise. `None` otherwise, and once
    /// the run is cancelled.
    pub(crate) fn of_same(&self, back: &crate::Dataset) -> Option<Same> {
        let now = crate::raster::crs::grid_generation();
        (now == self.generation && same_to_the_bit(self.layer, back).unwrap_or(false) && now == crate::raster::crs::grid_generation())
            .then_some(Same { rows: self.rows, native: self.native })
    }
}

/// The digests [`Known::of_same`] found to be those of the rows read back: the [`rows_digest`],
/// when it was made, and the [`native_digest`] of a layer held in a system other than
/// longitude/latitude.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Same {
    rows: Option<u64>,
    native: Option<u64>,
}

/// Whether `a` and `b` hold the same, to the bit, for every digest: the same fields (their names
/// and types; aliases aren't hashed), system and system held in, and rows in the same order with
/// the same values (numbers by their bits: 0 isn't -0, and each NaN is itself) and the same
/// geometry (each coordinate by its bits, parts and rings nested alike) with the same heights and
/// measures (each present on both or neither, every number by its bits). Their digests are then
/// the same, without hashing either. Much cheaper than a digest: nothing converted or written.
/// Stops at the first difference, and once the run is cancelled.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn same_to_the_bit(a: &crate::Dataset, b: &crate::Dataset) -> crate::Result<bool> {
    use crate::{Geometry, ValueRef};
    let fields = |x: &crate::Field, y: &crate::Field| x.name == y.name && x.ty == y.ty;
    if a.fields.len() != b.fields.len()
        || !a.fields.iter().zip(&b.fields).all(|(x, y)| fields(x, y))
        || a.crs != b.crs
        || a.coord_crs() != b.coord_crs()
        || a.features.len() != b.features.len()
    {
        return Ok(false);
    }
    let coords = |p: &[crate::Coord], q: &[crate::Coord]| {
        p.len() == q.len() && p.iter().zip(q).all(|(c, d)| c.x.to_bits() == d.x.to_bits() && c.y.to_bits() == d.y.to_bits())
    };
    let parts = |p: &[Vec<crate::Coord>], q: &[Vec<crate::Coord>]| p.len() == q.len() && p.iter().zip(q).all(|(c, d)| coords(c, d));
    let geometry = |g: Option<&Geometry>, h: Option<&Geometry>| match (g, h) {
        (None, None) => true,
        (Some(Geometry::Point(c)), Some(Geometry::Point(d))) => coords(std::slice::from_ref(c), std::slice::from_ref(d)),
        (Some(Geometry::MultiPoint(p)), Some(Geometry::MultiPoint(q))) => coords(p, q),
        (Some(Geometry::Line(p)), Some(Geometry::Line(q))) => parts(p, q),
        (Some(Geometry::Polygon(p)), Some(Geometry::Polygon(q))) => p.len() == q.len() && p.iter().zip(q).all(|(c, d)| parts(c, d)),
        _ => false,
    };
    // Heights and measures, each present on both or neither, every number by its bits.
    let numbers = |p: Option<&[f64]>, q: Option<&[f64]>| match (p, q) {
        (None, None) => true,
        (Some(p), Some(q)) => p.len() == q.len() && p.iter().zip(q).all(|(x, y)| x.to_bits() == y.to_bits()),
        _ => false,
    };
    let zm = |p: Option<&crate::Zm>, q: Option<&crate::Zm>| match (p, q) {
        (None, None) => true,
        (Some(p), Some(q)) => numbers(p.z(), q.z()) && numbers(p.m(), q.m()),
        _ => false,
    };
    let value = |v: ValueRef<'_>, w: ValueRef<'_>| match (v, w) {
        (ValueRef::Float(x), ValueRef::Float(y)) => x.to_bits() == y.to_bits(),
        (v, w) => v == w,
    };
    let mut pace = Pace::default();
    for (f, g) in a.features.rows().zip(b.features.rows()) {
        pace.row(f)?;
        if !geometry(f.geometry().as_deref(), g.geometry().as_deref())
            || !zm(f.zm().as_deref(), g.zm().as_deref())
            || f.values().len() != g.values().len()
            || !f.values().zip(g.values()).all(|(v, w)| value(v, w))
        {
            return Ok(false);
        }
    }
    Ok(true)
}

/// Looks at Cancel once rows of about [`Pace::WORK`] places, heights and measures, and values have
/// gone by, so a step between looks takes about as long whatever the rows hold.
#[cfg(not(target_arch = "wasm32"))]
#[derive(Default)]
pub(crate) struct Pace(usize);

#[cfg(not(target_arch = "wasm32"))]
impl Pace {
    /// The places and values between looks at Cancel: some milliseconds of comparing.
    const WORK: usize = 1 << 16;

    /// Counts row `f`, looking at Cancel first when it is time.
    pub(crate) fn row(&mut self, f: crate::RowRef<'_>) -> crate::Result<()> {
        if self.0 == 0 {
            crate::progress::check()?;
        }
        let places = f.coord_count();
        let zm = f.zm().map_or(0, |zm| zm.vertices());
        let work = places.saturating_add(zm).saturating_add(f.values().len()).saturating_add(1);
        self.0 = self.0.saturating_add(work);
        if self.0 >= Self::WORK {
            self.0 = 0;
        }
        Ok(())
    }
}

/// [`digests`] of `ds`, made on a thread of its own (on this one, should the OS refuse a thread)
/// while this one runs `beside`: a publish hashes the files it is about to place while it hashes
/// the rows it read back from them. One after the other with one thread ([`crate::threads::max`])
/// and for a layer of one piece of rows, which takes about as long as starting a thread.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn digests_beside<T>(ds: &crate::Dataset, beside: impl FnOnce() -> T) -> (crate::Result<(u64, Option<u64>)>, T) {
    made_beside(ds, 2, digests_on, beside)
}

/// What `make` makes of `ds` on the threads given it, `digests` digests of each row, made as
/// [`digests_beside`] makes them.
#[cfg(not(target_arch = "wasm32"))]
fn made_beside<D: Send, T>(
    ds: &crate::Dataset,
    digests: usize,
    make: impl Fn(&crate::Dataset, usize) -> crate::Result<D> + Send + Copy,
    beside: impl FnOnce() -> T,
) -> (crate::Result<D>, T) {
    let threads = crate::threads::max();
    if threads <= 1 || !over_one_piece(&ds.features, |f| row_bytes(f, None).saturating_mul(digests)) {
        let made = make(ds, threads);
        return (made, beside());
    }
    std::thread::scope(|scope| {
        let probe = crate::progress::current();
        // One thread fewer for the digests while this one runs `beside`, so the two together
        // take no more than the threads allowed.
        let made = std::thread::Builder::new().spawn_scoped(scope, move || {
            let _probe = crate::progress::install(probe);
            make(ds, threads - 1)
        });
        let given = beside();
        let made = match made.map(std::thread::ScopedJoinHandle::join) {
            Ok(Ok(made)) => made,
            Ok(Err(panic)) => std::panic::resume_unwind(panic),
            Err(_) => make(ds, threads),
        };
        (made, given)
    })
}

/// The digests of `back`, rows read back from files a publish is about to place, and the record
/// `files` makes of those files: `same` when they are already known to be `back`'s
/// ([`Known::of_same`]), with its [`rows_digest`] made while `files` runs when it wasn't made
/// before; else both hashed while `files` runs ([`digests_beside`]).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn digests_and_record<T>(
    back: &crate::Dataset,
    same: Option<Same>,
    files: impl FnOnce() -> crate::Result<T>,
) -> crate::Result<((u64, Option<u64>), T)> {
    match same {
        Some(Same { rows: Some(rows), native }) => Ok(((rows, native), files()?)),
        Some(Same { rows: None, native }) => {
            let (rows, record) = made_beside(back, 1, rows_digest_on, files);
            Ok(((rows?, native), record?))
        }
        None => {
            let (digests, record) = digests_beside(back, files);
            Ok((digests?, record?))
        }
    }
}

/// [`rows_digest`] over the geometry as the dataset holds it, in its own system, without
/// converting it to longitude/latitude; the same as [`rows_digest`] for a dataset held in
/// longitude/latitude.
pub fn native_digest(ds: &crate::Dataset) -> crate::Result<u64> {
    if ds.coord_crs() == crate::raster::Crs::LonLat {
        return rows_digest(ds);
    }
    Ok(hashes(ds, false, true, None, None, crate::threads::max())?.1.unwrap_or_default())
}

/// A hash of `rows` as they are in memory, to compare with another of this run and never saved:
/// each row's id, geometry, heights, measures and values in order, numbers by their bits. Rows
/// that hash the same are taken for the same ones, without keeping either beside the other. Made
/// in pieces on several threads, the same however many there are; it looks at Cancel
/// between rows, by the vertices and values hashed.
#[cfg(not(target_arch = "wasm32"))]
pub fn rows_hash(rows: &crate::Features) -> crate::Result<u64> {
    rows_hash_on(rows, crate::threads::max())
}

/// Rows per piece of [`rows_hash`]. Fewer than two pieces are hashed on the calling thread alone.
#[cfg(not(target_arch = "wasm32"))]
const HASH_ROWS: usize = 4096;

#[cfg(not(target_arch = "wasm32"))]
fn rows_hash_on(rows: &crate::Features, threads: usize) -> crate::Result<u64> {
    use std::hash::{DefaultHasher, Hash, Hasher};
    let pieces = rows.len().div_ceil(HASH_ROWS);
    let piece = |k: usize| {
        let mut h = DefaultHasher::new();
        let mut pace = Pace::default();
        let start = k.saturating_mul(HASH_ROWS);
        for row in (start..start.saturating_add(HASH_ROWS).min(rows.len())).filter_map(|i| rows.row(i)) {
            pace.row(row)?;
            hash_row(&mut h, row);
        }
        Ok(h.finish())
    };
    let mut whole = DefaultHasher::new();
    rows.len().hash(&mut whole);
    crate::source::parquet::on_threads(pieces, threads.min(pieces).max(1), &piece)?.hash(&mut whole);
    Ok(whole.finish())
}

#[cfg(not(target_arch = "wasm32"))]
fn hash_row(h: &mut impl std::hash::Hasher, row: crate::RowRef<'_>) {
    use crate::{Coord, Geometry, ValueRef};
    use std::hash::Hash;
    fn places(h: &mut impl std::hash::Hasher, coords: &[Coord]) {
        h.write_usize(coords.len());
        for c in coords {
            h.write_u64(c.x.to_bits());
            h.write_u64(c.y.to_bits());
        }
    }
    fn parts(h: &mut impl std::hash::Hasher, parts: &[Vec<Coord>]) {
        h.write_usize(parts.len());
        parts.iter().for_each(|p| places(h, p));
    }
    row.id().hash(h);
    match row.geometry().as_deref() {
        None => h.write_u8(0),
        Some(Geometry::Point(c)) => {
            h.write_u8(1);
            places(h, std::slice::from_ref(c));
        }
        Some(Geometry::MultiPoint(p)) => {
            h.write_u8(2);
            places(h, p);
        }
        Some(Geometry::Line(p)) => {
            h.write_u8(3);
            parts(h, p);
        }
        Some(Geometry::Polygon(p)) => {
            h.write_u8(4);
            h.write_usize(p.len());
            p.iter().for_each(|rings| parts(h, rings));
        }
    }
    let zm = row.zm();
    for numbers in [zm.as_ref().and_then(|zm| zm.z()), zm.as_ref().and_then(|zm| zm.m())] {
        numbers.map(<[f64]>::len).hash(h);
        numbers.into_iter().flatten().for_each(|n| h.write_u64(n.to_bits()));
    }
    let values = row.values();
    h.write_usize(values.len());
    for value in values {
        match value {
            ValueRef::Null => h.write_u8(0),
            ValueRef::Int(n) => (1u8, n).hash(h),
            ValueRef::Float(n) => (2u8, n.to_bits()).hash(h),
            ValueRef::Text(t) => (3u8, t).hash(h),
            ValueRef::Bool(b) => (4u8, b).hash(h),
            ValueRef::Date(d) => (5u8, d).hash(h),
            ValueRef::DateTime(t) => (6u8, t).hash(h),
        }
    }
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
    threads: usize,
) -> crate::Result<(Option<u64>, Option<u64>)> {
    // Whole Shapefile/GeoJSON reads record fields with no aliases. Clear display-only aliases
    // and time zones, which only the project holds,
    // when comparing a layer, keeping the serialized form and existing saved digests unchanged.
    let mut fields: Vec<crate::Field> = match order {
        Some(order) => order.iter().filter_map(|&i| ds.fields.get(i).cloned()).collect(),
        None => ds.fields.clone(),
    };
    for field in &mut fields {
        field.alias = None;
        field.zone = None;
    }
    let (mut a, mut b) = (Fnv(0xcbf2_9ce4_8422_2325), Fnv(0xcbf2_9ce4_8422_2325));
    put(&mut a, &(&fields, &ds.crs));
    put(&mut b, &(&fields, &ds.crs));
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
    let pass = Pass { lonlat, native, converts: to.as_ref().filter(|t| !t.is_identity()), order, rewrite };
    crate::progress::begin(ds.features.len());
    pass.rows(&ds.features, threads, &mut a, &mut b)?;
    Ok((lonlat.then_some(a.0), native.then_some(b.0)))
}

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

/// Writes `value`'s JSON (nothing, should it not write), then a byte JSON never writes, so values
/// can't run into each other.
fn put(w: &mut impl std::io::Write, value: &impl serde::Serialize) {
    let _ = serde_json::to_writer(&mut *w, value);
    let _ = w.write_all(&[0xff]);
}

/// The heights and measures of a row's vertices after the row, by their bits, so that a height
/// its file gave no value (NaN) is told from one it did; nothing for a row without them, so a
/// digest saved of rows in x and y alone still matches.
fn heights(w: &mut impl std::io::Write, zm: Option<&crate::Zm>) {
    if let Some(zm) = zm {
        put(w, &("heights and measures", zm.z().map(Bits), zm.m().map(Bits)));
    }
}

/// Numbers written by their bits, one at a time: a row of many vertices isn't copied to be hashed.
struct Bits<'a>(&'a [f64]);

impl serde::Serialize for Bits<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        s.collect_seq(self.0.iter().map(|n| n.to_bits()))
    }
}

/// The rows' values past their geometry: a number that isn't finite by its bits.
fn non_finite<'a>(w: &mut impl std::io::Write, attrs: impl Iterator<Item = crate::ValueRef<'a>>) {
    for (index, value) in attrs.enumerate() {
        if let crate::ValueRef::Float(number) = value
            && !number.is_finite()
        {
            put(w, &("non-finite", index, number.to_bits()));
        }
    }
}

/// A row's values as [`crate::RowRef::saved_values`] writes them, in `order` when one is given.
#[cfg(test)]
struct Saved<'a>(crate::RowRef<'a>, Option<&'a [usize]>);

#[cfg(test)]
impl serde::Serialize for Saved<'_> {
    fn serialize<S: serde::Serializer>(&self, s: S) -> std::result::Result<S::Ok, S::Error> {
        match self.1 {
            Some(order) => s.collect_seq(order.iter().map(|&i| self.0.value(i))),
            None => self.0.saved_values().serialize(s),
        }
    }
}

/// The bytes after which a thread of [`Pass::rows`] ends a piece of rows, for both digests, and
/// the rows it takes at most: the pieces held at once stay a megabyte or two, so they add little
/// to the publish's peak (each thread's allocator keeps what its pieces held: four times this
/// added 10 MiB to a small publish's peak on four threads), while a piece is still many rows
/// against the lock it is taken under.
const PIECE_BYTES: usize = 1 << 17;
const PIECE_ROWS: usize = 4096;
/// The most a row [`row_bytes`] says it may write and still go in a piece: a row that may write
/// more goes straight to the digests, by the thread folding them, so a piece holds at most
/// [`PIECE_BYTES`] and one row of this: the pieces held stay within [`PIECES_AHEAD`] per thread of
/// both, and most pieces are [`PIECE_BYTES`]. Larger than a piece, so a layer of large shapes
/// (zoning, whose shapes past a quarter of this hold two thirds of its places) still goes to the
/// threads rather than to the one folding.
const STRAIGHT_BYTES: usize = 1 << 20;

/// About the most bytes row `f` writes to one digest, its values in `order` when one is given:
/// each place as JSON writes it (at most 64 bytes) and each part and ring, each text as if all
/// its bytes were escaped, each other value at most 64 bytes (a number not finite is written
/// twice). Cheap enough to take before a row is written out: no text is read.
fn row_bytes(f: crate::RowRef<'_>, order: Option<&[usize]>) -> usize {
    let value = |v: crate::ValueRef<'_>| match v {
        // As if each byte were escaped (`\u0000`), so its bytes needn't be read.
        crate::ValueRef::Text(s) => s.len().saturating_mul(6).saturating_add(16),
        _ => 64,
    };
    let values = match order {
        Some(order) => order.iter().map(|&i| value(f.value(i))).fold(0usize, usize::saturating_add),
        None => f.values().map(value).fold(0usize, usize::saturating_add),
    };
    // A height or a measure is written as its bits, at most 21 bytes each.
    // The lists and the counts are read where the row keeps them: no geometry is built.
    let (z, m) = f.zm_lists();
    let zm = z.or(m).map_or(0, |values| values.len().saturating_mul(48).saturating_add(32));
    // Each part and ring opens and closes a list (at most 8 bytes with its comma).
    let (polygons, rings, coords) = f.counts();
    let nests = match f.kind() {
        Some(crate::GeometryType::Polyline) => rings,
        Some(crate::GeometryType::Polygon) => rings.saturating_add(polygons),
        _ => 1,
    };
    let geometry = if f.has_geometry() { coords.saturating_mul(64).saturating_add(nests.saturating_mul(8)) } else { 0 };
    geometry.saturating_add(zm).saturating_add(values).saturating_add(64)
}

/// Whether `features` take more than one piece of rows ([`PIECE_BYTES`], [`PIECE_ROWS`]), each
/// row of the bytes `bytes` gives: what makes it worth writing them out on threads.
fn over_one_piece(features: &crate::Features, bytes: impl Fn(crate::RowRef<'_>) -> usize) -> bool {
    let mut held = 0usize;
    for (i, f) in features.rows().enumerate() {
        held = held.saturating_add(bytes(f));
        if i >= PIECE_ROWS || held > PIECE_BYTES {
            return true;
        }
    }
    false
}

/// What [`hashes`] writes of each row: its geometry and values to the longitude/latitude digest
/// (`lonlat`, the geometry converted by `converts` when it converts), to the digest as held
/// (`native`), or both.
struct Pass<'a> {
    lonlat: bool,
    native: bool,
    converts: Option<&'a crate::raster::Reprojection>,
    order: Option<&'a [usize]>,
    rewrite: Option<Rewrite<'a>>,
}

/// Writes `&(geometry, Saved(f, order))` as JSON followed by `0xff`, byte-for-byte identical to
/// `put(w, &(geometry, Saved(f, order)))`, without serde map/struct/key-escaping overhead.
fn put_row_json(w: &mut impl std::io::Write, geometry: Option<&crate::Geometry>, f: crate::RowRef<'_>, order: Option<&[usize]>) {
    fn write_coord(w: &mut impl std::io::Write, c: &crate::Coord) {
        let _ = w.write_all(b"{\"x\":");
        let _ = serde_json::to_writer(&mut *w, &c.x);
        let _ = w.write_all(b",\"y\":");
        let _ = serde_json::to_writer(&mut *w, &c.y);
        let _ = w.write_all(b"}");
    }
    fn write_coords(w: &mut impl std::io::Write, coords: &[crate::Coord]) {
        let _ = w.write_all(b"[");
        for (i, c) in coords.iter().enumerate() {
            if i > 0 {
                let _ = w.write_all(b",");
            }
            write_coord(w, c);
        }
        let _ = w.write_all(b"]");
    }
    fn write_parts(w: &mut impl std::io::Write, parts: &[Vec<crate::Coord>]) {
        let _ = w.write_all(b"[");
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                let _ = w.write_all(b",");
            }
            write_coords(w, part);
        }
        let _ = w.write_all(b"]");
    }
    fn write_value(w: &mut impl std::io::Write, v: crate::ValueRef<'_>) {
        match v {
            crate::ValueRef::Float(x) if !x.is_finite() => {
                let _ = w.write_all(b"\"Null\"");
            }
            crate::ValueRef::Null => {
                let _ = w.write_all(b"\"Null\"");
            }
            crate::ValueRef::Int(n) => {
                let _ = w.write_all(b"{\"Int\":");
                let _ = serde_json::to_writer(&mut *w, &n);
                let _ = w.write_all(b"}");
            }
            crate::ValueRef::Float(x) => {
                let _ = w.write_all(b"{\"Float\":");
                let _ = serde_json::to_writer(&mut *w, &x);
                let _ = w.write_all(b"}");
            }
            crate::ValueRef::Text(t) => {
                let _ = w.write_all(b"{\"Text\":");
                let _ = serde_json::to_writer(&mut *w, t);
                let _ = w.write_all(b"}");
            }
            crate::ValueRef::Bool(true) => {
                let _ = w.write_all(b"{\"Bool\":true}");
            }
            crate::ValueRef::Bool(false) => {
                let _ = w.write_all(b"{\"Bool\":false}");
            }
            crate::ValueRef::Date(d) => {
                let _ = w.write_all(b"{\"Date\":");
                let _ = serde_json::to_writer(&mut *w, &d);
                let _ = w.write_all(b"}");
            }
            crate::ValueRef::DateTime(dt) => {
                let _ = w.write_all(b"{\"DateTime\":");
                let _ = serde_json::to_writer(&mut *w, &dt);
                let _ = w.write_all(b"}");
            }
        }
    }
    let _ = w.write_all(b"[");
    match geometry {
        None => {
            let _ = w.write_all(b"null");
        }
        Some(crate::Geometry::Point(c)) => {
            let _ = w.write_all(b"{\"Point\":");
            write_coord(w, c);
            let _ = w.write_all(b"}");
        }
        Some(crate::Geometry::MultiPoint(pts)) => {
            let _ = w.write_all(b"{\"MultiPoint\":");
            write_coords(w, pts);
            let _ = w.write_all(b"}");
        }
        Some(crate::Geometry::Line(parts)) => {
            let _ = w.write_all(b"{\"Line\":");
            write_parts(w, parts);
            let _ = w.write_all(b"}");
        }
        Some(crate::Geometry::Polygon(polys)) => {
            let _ = w.write_all(b"{\"Polygon\":[");
            for (i, poly) in polys.iter().enumerate() {
                if i > 0 {
                    let _ = w.write_all(b",");
                }
                write_parts(w, poly);
            }
            let _ = w.write_all(b"]}");
        }
    }
    let _ = w.write_all(b",[");
    match order {
        Some(order) => {
            for (i, &col) in order.iter().enumerate() {
                if i > 0 {
                    let _ = w.write_all(b",");
                }
                write_value(w, f.value(col));
            }
        }
        None => {
            for (i, v) in f.values().enumerate() {
                if i > 0 {
                    let _ = w.write_all(b",");
                }
                write_value(w, v);
            }
        }
    }
    let _ = w.write_all(b"]]\xff");
}

impl Pass<'_> {
    /// Writes row `f` to `a` and `b`, the two digests' bytes, reusing `geom_buf` across rows.
    fn row(&self, f: crate::RowRef<'_>, geom_buf: &mut Option<crate::Geometry>, a: &mut impl std::io::Write, b: &mut impl std::io::Write) {
        // Only a row whose geometry is rewritten is copied, and only for its own hash.
        let rewritten = self.rewrite.and_then(|r| r(f));
        let (geometry, zm) = match &rewritten {
            Some(shape) => (Some(shape.geometry()), shape.zm().map(std::borrow::Cow::Borrowed)),
            None => (f.geometry_into(geom_buf), f.zm()),
        };
        let zm = zm.as_deref();
        if self.lonlat {
            match self.converts {
                Some(to) => {
                    let converted = geometry.map(|g| to.geometry(g));
                    put_row_json(a, converted.as_ref(), f, self.order);
                }
                None => put_row_json(a, geometry, f, self.order),
            }
            heights(a, zm);
            self.non_finite_in(a, f);
        }
        if self.native {
            put_row_json(b, geometry, f, self.order);
            heights(b, zm);
            self.non_finite_in(b, f);
        }
    }

    /// Converts places of `features`, in order on this thread, up to the first that converts, so
    /// that [`Pass::rows`]'s threads meet first the place one thread meets first: the conversion's
    /// advisory missing-grid check looks only at the first place it converts, as
    /// `io::Placing::meet_first_place` says, and the notice would otherwise depend on which
    /// thread got there first. Usually the first row's first place; nothing when nothing converts.
    fn meet_first_place(&self, features: &crate::Features) -> crate::Result<()> {
        let Some(to) = self.converts.filter(|_| self.lonlat) else { return Ok(()) };
        for (i, f) in features.rows().enumerate() {
            if i % 64 == 0 {
                crate::progress::check()?;
            }
            let rewritten = self.rewrite.and_then(|r| r(f));
            let Some(g) = rewritten.as_ref().map(|s| std::borrow::Cow::Borrowed(s.geometry())).or_else(|| f.geometry()) else { continue };
            let mut met = false;
            g.for_each_coord(|c| met = met || to.point(c).is_some());
            if met {
                break;
            }
        }
        Ok(())
    }

    /// [`non_finite`] over row `f`'s values, in its order when it has one, without collecting them.
    fn non_finite_in(&self, w: &mut impl std::io::Write, f: crate::RowRef<'_>) {
        match self.order {
            Some(order) => non_finite(w, order.iter().map(|&i| f.value(i))),
            None => non_finite(w, f.values()),
        }
    }

    /// About the bytes row `f`'s shape, its heights and measures, and the number of its values
    /// write to the digests, read from neither its places nor its values: what a piece is planned
    /// by.
    fn shape_bytes(&self, f: crate::RowRef<'_>) -> usize {
        let shape = f.coord_count().saturating_mul(48);
        let zm = f.zm().map_or(0, |zm| zm.vertices().saturating_mul(32));
        shape
            .saturating_add(zm)
            .saturating_add(f.values().len().saturating_mul(16))
            .saturating_add(64)
            .saturating_mul(usize::from(self.lonlat) + usize::from(self.native))
    }

    /// About the most bytes row `f` writes to the digests ([`row_bytes`]); a rewritten geometry is
    /// taken to be about the size it was.
    fn bytes(&self, f: crate::RowRef<'_>) -> usize {
        row_bytes(f, self.order).saturating_mul(usize::from(self.lonlat) + usize::from(self.native))
    }

    /// Writes every row of `features`, in order, to the digests `a` and `b`, counting each as
    /// progress and stopping once the run is cancelled. A layer of more than one piece of rows
    /// ([`PIECE_BYTES`], [`PIECE_ROWS`]) is written out in pieces on `threads` threads, this one
    /// among them, and the pieces' bytes go to the digests in their order, by this thread: the
    /// same bytes as one thread's. A thread takes rows planned by their shapes alone
    /// ([`Pass::shape_bytes`]), writes them out until it has written [`PIECE_BYTES`], and gives
    /// back the rest, which is taken first; so no value is read while the threads wait.
    ///
    /// No thread takes a piece more than [`PIECES_AHEAD`] per thread past the last one in the
    /// digests, so the pieces held stay within that many: a few megabytes a thread. This thread
    /// writes out pieces itself while the next one in order isn't ready, within the same bound,
    /// and past it only the rows given back from that next one: those it waits for. Anything
    /// else it waits for is being written by another thread, so it never waits on itself.
    ///
    /// One thread, and the browser, write every row in order. A row that may write more than
    /// [`STRAIGHT_BYTES`] is written straight to the digests. A thread the OS refuses leaves its
    /// share to the others; one that panics passes its panic on.
    fn rows(&self, features: &crate::Features, threads: usize, a: &mut Fnv, b: &mut Fnv) -> crate::Result<()> {
        use std::io::Write;
        if threads <= 1 || cfg!(target_arch = "wasm32") || !over_one_piece(features, |f| self.bytes(f)) {
            let mut geom_buf = None;
            for f in features.rows() {
                self.row(f, &mut geom_buf, a, b);
                crate::progress::step(1)?;
            }
            return Ok(());
        }
        self.meet_first_place(features)?;
        let n = features.len();
        let ahead = threads.saturating_mul(PIECES_AHEAD);
        let shared = std::sync::Mutex::new(Pieces::default());
        let changed = std::sync::Condvar::new();
        let lock = || shared.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
        // Rows to write out, if any, and buffers a folded piece gave back to write them into: the
        // first of those given back, else the next rows not yet taken, within `ahead` pieces of
        // the digests. Past that, this thread, waiting for the piece from row `at`
        // (`waiting`), takes only the rows given back from there.
        let take = |p: &mut Pieces, waiting: Option<usize>| {
            if p.stop {
                return None;
            }
            let first = p.back.iter().enumerate().min_by_key(|(_, r)| r.start).map(|(i, _)| i);
            if p.out >= ahead {
                let i = first.filter(|&i| waiting.is_some() && p.back.get(i).map(|r| r.start) == waiting)?;
                p.out += 1;
                return Some((p.back.swap_remove(i), p.spare.pop().unwrap_or_default()));
            }
            let rows = match first {
                Some(i) => p.back.swap_remove(i),
                None if p.next < n => {
                    // Planned by their shapes and how many values they have, not what the values
                    // hold, which a thread reads only as it writes them: rows that write more are
                    // cut where they have, and the rest given back.
                    let (start, mut end, mut held) = (p.next, p.next, 0usize);
                    while end < n && end - start < PIECE_ROWS && (end == start || held < PIECE_BYTES) {
                        held = held.saturating_add(features.row(end).map_or(0, |f| self.shape_bytes(f)));
                        end += 1;
                    }
                    p.next = end;
                    start..end
                }
                None => return None,
            };
            p.out += 1;
            Some((rows, p.spare.pop().unwrap_or_default()))
        };
        // `rows` written out from the first until [`PIECE_BYTES`] are, or up to a row that may
        // write more than [`STRAIGHT_BYTES`], which is a piece of its own written straight to the
        // digests (`None`) when it comes first: the piece, the rows left, and the buffers unused.
        let write = |rows: std::ops::Range<usize>, (mut x, mut y): (Vec<u8>, Vec<u8>), geom_buf: &mut Option<crate::Geometry>| -> Written {
            let start = rows.start;
            for i in rows.clone() {
                let Some(f) = features.row(i) else { continue };
                if self.bytes(f) > STRAIGHT_BYTES {
                    if i == start {
                        return (start..i + 1, None, i + 1..rows.end, Some((x, y)));
                    }
                    return (start..i, Some((x, y)), i..rows.end, None);
                }
                self.row(f, geom_buf, &mut x, &mut y);
                if x.len().saturating_add(y.len()) >= PIECE_BYTES {
                    return (start..i + 1, Some((x, y)), i + 1..rows.end, None);
                }
            }
            (start..rows.end, Some((x, y)), rows.end..rows.end, None)
        };
        let place = |p: &mut Pieces, (rows, bytes, rest, unused): Written| {
            p.ready.insert(rows.start, (rows.end, bytes));
            if !rest.is_empty() {
                p.back.push(rest);
            }
            p.spare.extend(unused);
        };
        // A panic on any thread stops the others, which may be waiting for it.
        struct Stop<'a>(&'a std::sync::Mutex<Pieces>, &'a std::sync::Condvar);
        impl Drop for Stop<'_> {
            fn drop(&mut self) {
                if std::thread::panicking() {
                    self.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).stop = true;
                    self.1.notify_all();
                }
            }
        }
        let probe = crate::progress::current();
        let work = || {
            let _probe = crate::progress::install(probe.clone());
            let _stop = Stop(&shared, &changed);
            let mut geom_buf = None;
            let mut p = lock();
            while !p.stop && (p.next < n || !p.back.is_empty()) {
                match take(&mut p, None) {
                    Some((rows, spare)) => {
                        drop(p);
                        let written = write(rows, spare, &mut geom_buf);
                        p = lock();
                        place(&mut p, written);
                        changed.notify_all();
                    }
                    None => p = changed.wait(p).unwrap_or_else(std::sync::PoisonError::into_inner),
                }
            }
        };
        std::thread::scope(|scope| {
            let others: Vec<_> = (1..threads).filter_map(|_| std::thread::Builder::new().spawn_scoped(scope, work).ok()).collect();
            let _stop = Stop(&shared, &changed);
            let done = (|| -> crate::Result<()> {
                let mut geom_buf = None;
                let mut p = lock();
                let mut at = 0;
                while at < n {
                    // The piece from row `at`, once some thread has written it out; meanwhile
                    // this thread writes out the next rows it may take.
                    let (end, piece) = loop {
                        if let Some(piece) = p.ready.remove(&at) {
                            break piece;
                        }
                        // A thread panicked, its panic passed on once all are joined.
                        if p.stop {
                            return Ok(());
                        }
                        match take(&mut p, Some(at)) {
                            Some((rows, spare)) => {
                                drop(p);
                                let written = write(rows, spare, &mut geom_buf);
                                p = lock();
                                place(&mut p, written);
                                changed.notify_all();
                            }
                            None => p = changed.wait(p).unwrap_or_else(std::sync::PoisonError::into_inner),
                        }
                    };
                    p.out = p.out.saturating_sub(1);
                    changed.notify_all();
                    drop(p);
                    let mut spare = None;
                    match piece {
                        Some((mut x, mut y)) => {
                            let _ = a.write_all(&x);
                            let _ = b.write_all(&y);
                            x.clear();
                            y.clear();
                            spare = Some((x, y));
                        }
                        None => {
                            for f in (at..end).filter_map(|i| features.row(i)) {
                                self.row(f, &mut geom_buf, a, b);
                            }
                        }
                    }
                    crate::progress::step(end.saturating_sub(at))?;
                    at = end.max(at + 1);
                    p = lock();
                    p.spare.extend(spare);
                }
                Ok(())
            })();
            lock().stop = true;
            changed.notify_all();
            for h in others {
                if let Err(panic) = h.join() {
                    std::panic::resume_unwind(panic);
                }
            }
            done
        })
    }
}

/// What a thread of [`Pass::rows`] wrote out of the rows it took: the piece's rows, its bytes for
/// the two digests (`None` for a row written straight to them), the rows left, and the buffers it
/// didn't use.
type Written = (std::ops::Range<usize>, Option<(Vec<u8>, Vec<u8>)>, std::ops::Range<usize>, Option<(Vec<u8>, Vec<u8>)>);

/// What the threads of [`Pass::rows`] share: the first row not yet taken, the pieces taken but
/// not yet in the digests, the rows given back, the pieces written out (by their first row: their
/// end and bytes), the emptied buffers of those in the digests, and whether to stop (cancelled,
/// failed or done).
#[derive(Default)]
struct Pieces {
    next: usize,
    out: usize,
    back: Vec<std::ops::Range<usize>>,
    ready: std::collections::BTreeMap<usize, (usize, Option<(Vec<u8>, Vec<u8>)>)>,
    spare: Vec<(Vec<u8>, Vec<u8>)>,
    stop: bool,
}

/// The pieces each thread of [`Pass::rows`] may take past the last one in the digests.
const PIECES_AHEAD: usize = 2;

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

        /// The record of a single-file source (such as a GeoParquet) from the exact bytes already
        /// read from `path`, checking Cancel every 1 MiB. Does not touch thread-local provenance;
        /// callers computing on a worker thread should record the digest on the calling thread via
        /// [`FileSync::record_provenance`].
        pub fn of_bytes(path: &Path, bytes: &[u8]) -> Result<FileSync> {
            use sha2::Digest;
            let name = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mut hasher = sha2::Sha256::new();
            for chunk in bytes.chunks(1 << 20) {
                crate::progress::check()?;
                hasher.update(chunk);
            }
            crate::progress::check()?;
            let sha256: String = hasher.finalize().iter().map(|b| format!("{b:02x}")).collect();
            Ok(FileSync { every_spelling: false, files: vec![(name, Some(FileStamp { len: bytes.len() as u64, sha256 }))] })
        }

        /// Records the primary file's digest in the calling thread's provenance capture, using the
        /// metadata captured when its bytes were read.
        pub fn record_provenance(&self, path: &Path, metadata: Option<&std::fs::Metadata>) {
            if let Some(stamp) = self.files.first().and_then(|(_, stamp)| stamp.as_ref()) {
                crate::provenance::hashed(path, metadata, stamp.sha256.clone());
            }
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

    /// Two layers made apart hash the same, on any number of threads, and any one difference in a
    /// row, its id included, is told.
    #[test]
    fn a_rows_hash_is_the_rows_to_the_bit_on_any_number_of_threads() {
        use crate::{Coord, Feature, Features, Geometry, Shape, Value, Zm};
        let n = HASH_ROWS * 2 + 7;
        let made = |change: Option<(usize, Feature)>| -> Features {
            let mut rows: Vec<_> = (0..n)
                .map(|i| {
                    Feature::new(
                        i as u64,
                        Some(Geometry::Point(Coord::new(i as f64, 1.0))),
                        vec![Value::Int(i as i64), Value::Text("a".into())],
                    )
                })
                .collect();
            if let Some((i, row)) = change {
                rows[i] = row;
            }
            rows.into()
        };
        let whole = rows_hash_on(&made(None), 1).unwrap();
        for threads in [2, 5] {
            assert_eq!(rows_hash_on(&made(None), threads).unwrap(), whole);
        }
        let at = Coord::new(5000.0, 1.0);
        let point = || Some(Geometry::Point(at));
        let values = || vec![Value::Int(5000), Value::Text("a".into())];
        assert_eq!(rows_hash(&made(Some((5000, Feature::new(5000, point(), values()))))).unwrap(), whole);
        let high = Shape::with_zm(Geometry::Point(at), Zm::new(Some(vec![2.0]), None).unwrap()).unwrap();
        for other in [
            Feature::new(5001, point(), values()),
            Feature::new(5000, None, values()),
            Feature::new(5000, Some(Geometry::MultiPoint(vec![at])), values()),
            Feature::new(5000, Some(Geometry::Point(Coord::new(5000.0, 1.0 + f64::EPSILON))), values()),
            Feature::with_shape(5000, Some(high), values()),
            Feature::new(5000, point(), vec![Value::Float(5000.0), Value::Text("a".into())]),
            Feature::new(5000, point(), vec![Value::Int(5000), Value::Text("b".into())]),
            Feature::new(5000, point(), vec![Value::Int(5000), Value::Null]),
        ] {
            assert_ne!(rows_hash(&made(Some((5000, other.clone())))).unwrap(), whole, "{other:?}");
        }
        let mut short = made(None).into_iter().collect::<Vec<_>>();
        short.pop();
        assert_ne!(rows_hash(&short.into()).unwrap(), whole);
        assert!(rows_hash(&Features::default()).is_ok());
    }

    #[test]
    fn a_rows_digest_tells_a_non_finite_number_from_an_empty_cell() {
        use crate::{Dataset, Feature, Field, FieldType, GeometryType, Value};
        let row = |v: Value| vec![Feature::new(1, None, vec![v])].into();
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

    /// A height or a measure changed in the file is a change to it, as a place is, and a height
    /// the file gave no value isn't one of 0; rows without either hash as they did.
    #[test]
    fn a_rows_digest_tells_heights_and_measures_apart() {
        use crate::{Coord, Dataset, Feature, GeometryType, Shape, Zm};
        let line = || crate::Geometry::Line(vec![vec![Coord::new(2_600_000.0, 1_200_000.0), Coord::new(2_600_100.0, 1_200_100.0)]]);
        let digest = |shape: Shape| {
            let mut ds = Dataset::new("a".to_string(), GeometryType::Polyline, Vec::new());
            ds.features = vec![Feature::with_shape(1, Some(shape), Vec::new())].into();
            // Held in another system than longitude/latitude, so the two digests are two passes.
            let lv95 = crate::raster::Crs::from_epsg(2056).unwrap();
            (ds.crs, ds.held_in) = (Some(lv95), lv95);
            (rows_digest(&ds).unwrap(), native_digest(&ds).unwrap())
        };
        let with = |z: Option<[f64; 2]>, m: Option<[f64; 2]>| {
            digest(Shape::with_zm(line(), Zm::new(z.map(Vec::from), m.map(Vec::from)).unwrap()).unwrap())
        };
        let flat = digest(Shape::flat(line()));
        let all = [
            flat,
            with(Some([1.0, 2.0]), None),
            with(Some([1.0, 2.5]), None),
            with(Some([1.0, f64::NAN]), None),
            with(Some([1.0, 0.0]), None),
            with(None, Some([1.0, 2.0])),
            with(Some([1.0, 2.0]), Some([1.0, 2.0])),
            with(Some([1.0, 2.0]), Some([1.0, 3.0])),
        ];
        for (i, a) in all.iter().enumerate() {
            for b in all.iter().skip(i + 1) {
                assert_ne!(a.0, b.0);
                assert_ne!(a.1, b.1);
            }
        }
        assert_ne!(flat.0, flat.1);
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
        ds.features =
            vec![Feature::new(1, Some(Geometry::Point(Coord { x: -90.05, y: 35.15 })), vec![Value::Text("Main St".into()), Value::Int(4)])]
                .into();
        assert_eq!(rows_digest(&ds).unwrap(), 1_724_049_670_388_433_092);
        ds.fields[0].alias = Some("Street name".into());
        assert_eq!(rows_digest(&ds).unwrap(), 1_724_049_670_388_433_092, "an alias changes display, not file contents");
    }

    /// Two layers are the same to the bit only with the same fields (aliases aside), systems and
    /// rows, numbers by their bits; then their digests are too, and a layer's known digests are
    /// the other's.
    #[test]
    fn layers_the_same_to_the_bit_have_the_same_digests() {
        use crate::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
        let layer = |x: f64, value: Value| {
            let mut ds = Dataset::new("a".to_string(), GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
            ds.push(Some(Geometry::Point(Coord::new(x, 1.0))), vec![value]);
            ds.push(Some(Geometry::Point(Coord::new(2.0, 1.0))), vec![Value::Float(f64::NAN)]);
            ds
        };
        let a = layer(0.0, Value::Float(1.0));
        let mut aliased = layer(0.0, Value::Float(1.0));
        aliased.fields[0].alias = Some("N".into());
        assert!(same_to_the_bit(&a, &aliased).unwrap());
        let known = Known::of(&a, false).unwrap();
        let (rows, native) = digests(&aliased).unwrap();
        assert_eq!(known.of_same(&aliased), Some(Same { rows: Some(rows), native }));
        let mut held = layer(0.0, Value::Float(1.0));
        held.held_in = crate::raster::Crs::WebMercator;
        // Held in another system, only its native digest is made unless asked; a publish makes
        // the other of the rows read back once they are found the same, as their own.
        let known_held = Known::of(&held, false).unwrap();
        let back = held.clone();
        let same = known_held.of_same(&back);
        assert_eq!(same, Some(Same { rows: None, native: Some(native_digest(&held).unwrap()) }));
        assert_eq!(digests_and_record(&back, same, || Ok(())).unwrap().0, digests(&back).unwrap());
        let (rows, native) = digests(&held).unwrap();
        assert_eq!(Known::of(&held, true).unwrap().of_same(&back), Some(Same { rows: Some(rows), native }));
        let mut typed = layer(0.0, Value::Float(1.0));
        typed.fields[0].ty = FieldType::Integer;
        let mut multi = layer(0.0, Value::Float(1.0));
        multi.features.set_geometry(0, Some(Geometry::MultiPoint(vec![Coord::new(0.0, 1.0)])), &mut crate::ZmDrops::default());
        for (other, why) in [
            (layer(-0.0, Value::Float(1.0)), "-0 for 0"),
            (layer(0.0, Value::Int(1)), "an integer for a number"),
            (held, "held in another system"),
            (typed, "a field of another type"),
            (multi, "a multipoint for a point"),
        ] {
            assert!(!same_to_the_bit(&a, &other).unwrap(), "{why}");
            assert_eq!(known.of_same(&other), None, "{why}");
        }
        // Heights and measures: the first point's, if any, each present or not.
        let heights = |z: Option<f64>, m: Option<f64>| {
            let mut ds = Dataset::new("a".to_string(), GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
            let point = Geometry::Point(Coord::new(0.0, 1.0));
            let shape = match crate::Zm::new(z.map(|z| vec![z]), m.map(|m| vec![m])) {
                Ok(zm) => crate::Shape::with_zm(point, zm).unwrap(),
                Err(_) => crate::Shape::flat(point),
            };
            let flat = crate::Feature::new(2, Some(Geometry::Point(Coord::new(2.0, 1.0))), vec![Value::Float(f64::NAN)]);
            ds.features = vec![crate::Feature::with_shape(1, Some(shape), vec![Value::Float(1.0)]), flat].into();
            ds
        };
        let tall = heights(Some(5.0), Some(1.0));
        assert!(same_to_the_bit(&tall, &heights(Some(5.0), Some(1.0))).unwrap());
        assert!(same_to_the_bit(&heights(Some(f64::NAN), None), &heights(Some(f64::NAN), None)).unwrap());
        let known = Known::of(&tall, true).unwrap();
        for (other, why) in [
            (heights(Some(6.0), Some(1.0)), "another height"),
            (heights(Some(5.0), Some(2.0)), "another measure"),
            (heights(Some(5.0), None), "no measures"),
            (heights(None, Some(1.0)), "no heights"),
            (heights(None, None), "neither"),
        ] {
            assert!(!same_to_the_bit(&tall, &other).unwrap(), "{why}");
            assert_eq!(known.of_same(&other), None, "{why}");
        }
        assert!(!same_to_the_bit(&heights(Some(f64::NAN), None), &heights(Some(0.0), None)).unwrap(), "NaN for 0");
        assert!(!same_to_the_bit(&heights(Some(-0.0), None), &heights(Some(0.0), None)).unwrap(), "-0 for 0");
    }

    /// A large layer's digests, written out in pieces on several threads, are those of its rows
    /// written one by one: pieces of many rows, some with heights and measures, rows past a piece,
    /// and a shape and a text too large for one (written straight to the digests).
    #[test]
    fn a_large_layers_digests_are_its_rows_one_by_one() {
        use crate::{Coord, Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value};
        let ring = |n: usize, x: f64| {
            let mut r: Vec<Coord> = (0..n)
                .map(|i| {
                    let a = i as f64 * std::f64::consts::TAU / n as f64;
                    Coord::new(2_600_000.0 + x + a.cos() * 50.0, 1_200_000.0 + a.sin() * 50.0)
                })
                .collect();
            r.extend(r.first().copied());
            r
        };
        let lv95 = crate::raster::Crs::from_epsg(2056).unwrap();
        let mut ds = Dataset::new(
            "a".to_string(),
            GeometryType::Polygon,
            vec![Field::new("n", FieldType::Double), Field::new("t", FieldType::Text)],
        );
        ds.features = (0..3_000u32)
            .map(|i| {
                // A shape and a text each written straight to the digests, and texts each past a
                // piece but within what one may hold.
                let places = if i == 1_500 { STRAIGHT_BYTES / 64 } else { 40 };
                let value = if i % 7 == 0 { Value::Float(f64::NAN) } else { Value::Float(f64::from(i)) };
                let text = match i {
                    700 => "\"\\\n".repeat(STRAIGHT_BYTES / 12),
                    2_000..2_010 => "x\"".repeat(PIECE_BYTES / 16),
                    _ => format!("row {i}"),
                };
                let shape = Geometry::Polygon(vec![vec![ring(places, f64::from(i))]]);
                // Every third row has heights, and every ninth measures too, a NaN among them.
                let vertices = shape.coord_count();
                let z = (i % 3 == 0).then(|| (0..vertices).map(|k| if k == 1 { f64::NAN } else { f64::from(i) + k as f64 }).collect());
                let m = (i % 9 == 0).then(|| vec![f64::from(i); vertices]);
                match crate::Zm::new(z, m) {
                    Ok(zm) => Feature::with_shape(
                        u64::from(i) + 1,
                        Some(crate::Shape::with_zm(shape, zm).unwrap()),
                        vec![value, Value::Text(text)],
                    ),
                    Err(_) => Feature::new(u64::from(i) + 1, Some(shape), vec![value, Value::Text(text)]),
                }
            })
            .collect::<Vec<_>>()
            .into();
        (ds.crs, ds.held_in) = (Some(lv95), lv95);
        let to = ds.lonlat_conversion().map(crate::raster::Reprojection::unnoted).unwrap();
        let pass = Pass { lonlat: true, native: true, converts: Some(&to), order: None, rewrite: None };
        let (mut a, mut b) = (Fnv(1), Fnv(2));
        // Four threads, whatever the machine has, so the pieces are written out on several.
        pass.rows(&ds.features, 4, &mut a, &mut b).unwrap();
        let (mut x, mut y) = (Fnv(1), Fnv(2));
        let mut geom_buf = None;
        for f in ds.features.rows() {
            pass.row(f, &mut geom_buf, &mut x, &mut y);
            // What bounds the pieces is no less than what a row writes.
            let (mut p, mut q) = (Vec::new(), Vec::new());
            pass.row(f, &mut geom_buf, &mut p, &mut q);
            assert!(p.len() + q.len() <= pass.bytes(f), "row {} writes more than estimated", f.id());
        }
        assert_eq!((a.0, b.0), (x.0, y.0));
    }

    /// A layer held in a system of its own is recorded by its own coordinates too, compared in
    /// their place, while the longitude/latitude digest older releases compare is kept beside
    /// them. A layer in longitude/latitude is recorded as before, with no second digest, and a
    /// record saved without one is compared as before.
    #[test]
    fn a_held_layer_is_recorded_by_its_own_coordinates_too() {
        use crate::{Coord, Dataset, Feature, Field, FieldType, Geometry, GeometryType, Value};
        let mut lonlat = Dataset::new("a".to_string(), GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
        lonlat.features = vec![Feature::new(1, Some(Geometry::Point(Coord { x: 7.4, y: 46.9 })), vec![Value::Int(4)])].into();
        let files = FileSync::default();
        let plain = Synced::record(files.clone(), &lonlat).unwrap();
        assert_eq!(plain, Synced { files: files.clone(), rows: rows_digest(&lonlat).unwrap(), native: None });
        assert_eq!(serde_json::to_string(&plain).unwrap(), r#"{"files":{"files":[]},"rows":"#.to_string() + &plain.rows.to_string() + "}");
        assert_eq!(native_digest(&lonlat).unwrap(), rows_digest(&lonlat).unwrap());

        let lv95 = crate::raster::Crs::from_epsg(2056).unwrap();
        let mut held = lonlat.clone();
        held.crs = Some(lv95);
        held.held_in = lv95;
        held.features = vec![Feature::new(1, Some(Geometry::Point(Coord { x: 2_600_000.0, y: 1_200_000.0 })), vec![Value::Int(4)])].into();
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
            ds.features = vec![Feature::new(1, Some(Geometry::Point(Coord { x: 2_600_000.0, y: 1_200_000.0 })), attrs)].into();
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

    #[test]
    fn put_row_json_matches_serde_json() {
        use crate::{Coord, Dataset, Date, DateTime, Feature, Field, FieldType, Geometry, GeometryType, Value};
        let fields = vec![
            Field::new("i", FieldType::Integer),
            Field::new("f", FieldType::Double),
            Field::new("t", FieldType::Text),
            Field::new("b", FieldType::Boolean),
            Field::new("d", FieldType::Date),
            Field::new("dt", FieldType::DateTime),
        ];
        let mut ds = Dataset::new("test", GeometryType::Polygon, fields);
        let geoms = [
            None,
            Some(Geometry::Point(Coord::new(-0.0, 36.125))),
            Some(Geometry::MultiPoint(vec![Coord::new(1.0, 2.0), Coord::new(-86.5, 36.25)])),
            Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.5, 2.5)]])),
            Some(Geometry::Polygon(vec![vec![
                vec![Coord::new(0.0, 0.0), Coord::new(4.0, 0.0), Coord::new(4.0, 4.0), Coord::new(0.0, 0.0)],
                vec![Coord::new(1.0, 1.0), Coord::new(2.0, 1.0), Coord::new(2.0, 2.0), Coord::new(1.0, 1.0)],
            ]])),
        ];
        for (idx, g) in geoms.into_iter().enumerate() {
            let vals = vec![
                if idx == 0 { Value::Null } else { Value::Int(-(idx as i64) * 17) },
                match idx {
                    0 => Value::Float(f64::NAN),
                    1 => Value::Float(f64::INFINITY),
                    _ => Value::Float(idx as f64 * 0.125),
                },
                Value::Text(format!("row \"{idx}\"\n\\tab\t")),
                Value::Bool(idx % 2 == 0),
                Date::from_days(19_000 + idx as i64).map_or(Value::Null, Value::Date),
                DateTime::with_offset(1_700_000_000_000_000 + idx as i64, 0).map_or(Value::Null, Value::DateTime),
            ];
            ds.features.push_row(Feature::new(idx as u64 + 1, g, vals));
        }
        let orders: [Option<&[usize]>; 2] = [None, Some(&[5, 2, 0, 1, 3, 4])];
        for order in orders {
            for row in ds.features.rows() {
                let geom = row.geometry();
                let mut fast = Vec::new();
                put_row_json(&mut fast, geom.as_deref(), row, order);
                let mut expected = Vec::new();
                put(&mut expected, &(geom.as_deref(), Saved(row, order)));
                assert_eq!(fast, expected, "mismatch for row {} order {order:?}", row.id());
            }
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn file_sync_of_bytes_honors_cancel() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.parquet");
        let payload = vec![0xABu8; (1 << 20) + 17];
        std::fs::write(&path, &payload).unwrap();
        let from_file = FileSync::read(&path).unwrap();
        let from_bytes = FileSync::of_bytes(&path, &payload).unwrap();
        assert_eq!(from_bytes, from_file);

        let _guard = crate::progress::install(Some(crate::progress::tests::Counted::cancelling_after(0)));
        assert!(matches!(FileSync::of_bytes(&path, &payload), Err(crate::DataError::Cancelled)));
    }
}
