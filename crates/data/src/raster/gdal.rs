//! GDAL, optionally, for rasters: formats the built-in readers don't know (JPEG 2000, ERDAS
//! Imagine, NetCDF, HDF, ENVI, SAGA…) read through GDAL's `gdal_translate` when it
//! is installed.
//!
//! A file (or one of its subdatasets, such as a NetCDF variable) is converted once into a
//! cloud-optimised GeoTIFF with overviews in the cache folder, then read as a GeoTIFF, so large
//! rasters open from their overviews. Nothing links to GDAL: without the program these formats
//! say how to get it.

use std::path::{Path, PathBuf};

use crate::source::external::{self, TempFile, fnv1a, output_with_budget, stamp, touch};
use crate::source::gdal::command;
use crate::{DataError, Result};

/// Raster file types read through GDAL. (Not `.vrt`, which can point GDAL at any file on the
/// machine, nor `.xyz`, more often a point cloud than a grid.)
pub const EXTENSIONS: &[&str] = &[
    "jp2", "j2k", "img", "dem", "nc", "nc4", "hdf", "hdf5", "h5", "he5", "bil", "bsq", "bip", "envi", "grd", "rst", "sdat", "kea", "ers",
    "ntf", "nitf", "ecw", "sid", "gsb", "bt", "rsw",
];

/// Most subdatasets listed from one file.
const MAX_SUBDATASETS: usize = 256;

/// Whether a file name is a raster read through GDAL.
pub fn is_gdal_raster_name(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    EXTENSIONS.contains(&ext.as_str())
}

fn extension(src: &Path) -> String {
    let s = src.to_string_lossy();
    let n = s.trim_end_matches(['/', '\\']);
    Path::new(n).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase()
}

/// The GDAL drivers that may open a raster, by its type (`-if`). GDAL picks a driver from a file's
/// contents, so without them a VRT renamed `.img` would read whatever files or addresses it names.
/// A driver GDAL wasn't built with is only warned about; other types are refused. A subdataset
/// opens through its file's drivers (HDF's through its `Image` driver).
fn drivers(src: &Path) -> Result<&'static [&'static str]> {
    Ok(match extension(src).as_str() {
        "jp2" | "j2k" => &["JP2OpenJPEG", "JP2KAK", "JP2ECW", "JP2MrSID"],
        // ERDAS Imagine, or raw cells with an ENVI or EHdr `.hdr` header beside them.
        "img" => &["HFA", "ENVI", "EHdr"],
        // A USGS DEM, or a GTOPO30 tile.
        "dem" => &["USGSDEM", "EHdr"],
        // NetCDF-4 is HDF5, and either driver may be the one built.
        "nc" | "nc4" | "hdf5" | "h5" | "he5" => &["netCDF", "HDF5", "HDF5Image"],
        "hdf" => &["HDF4", "HDF4Image", "HDF5", "HDF5Image"],
        "bil" | "bsq" | "bip" => &["EHdr", "ENVI", "GenBin"],
        "envi" => &["ENVI"],
        // Surfer grids, Northwood grids, and GMT's (NetCDF).
        "grd" => &["GSAG", "GSBG", "GS7BG", "NWT_GRD", "NWT_GRC", "netCDF"],
        "rst" => &["RST"],
        "sdat" => &["SAGA"],
        "kea" => &["KEA"],
        "ers" => &["ERS"],
        "ntf" | "nitf" => &["NITF"],
        "ecw" => &["ECW"],
        "sid" => &["MrSID"],
        "gsb" => &["NTv2"],
        "bt" => &["BT"],
        "rsw" => &["RMF"],
        // Esri File Geodatabase raster datasets (GDAL 3.7+).
        // GDAL would open the geodatabase's files, and wait on a named pipe among them (#4585).
        "gdb" => match crate::filegdb::special_file(src) {
            Some(why) => return Err(DataError::Format(why)),
            None => &["OpenFileGDB"],
        },
        _ => return Err(DataError::Unsupported(format!("{}: not a raster type read through GDAL", src.display()))),
    })
}

fn program(name: &str) -> Option<PathBuf> {
    external::program("RUSTGIS_GDAL_BIN", name)
}

/// Whether GDAL's raster programs are installed.
pub fn available() -> bool {
    program("gdal_translate").is_some() && program("gdalinfo").is_some()
}

/// Minimum GDAL version that reads File Geodatabase raster datasets (`OpenFileGDB` raster driver).
pub const FILEGDB_MIN_VERSION: (u32, u32) = (3, 7);

/// Whether GDAL's raster programs can read File Geodatabase raster datasets (GDAL 3.7+).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FileGdbStatus {
    /// `gdal_translate` and `gdalinfo` are installed and `gdalinfo --version` is 3.7 or later.
    Ready,
    /// This build cannot run external programs (such as a phone or the browser).
    NoPrograms(&'static str),
    /// `gdal_translate` or `gdalinfo` is not installed.
    Missing,
    /// `gdalinfo` is installed, but older than 3.7 (or its version couldn't be read).
    TooOld(String),
}

/// Checks whether `gdalinfo --version` output satisfies [`FILEGDB_MIN_VERSION`] (3.7 or later).
/// Returns `Ok(())` when the parsed version is at least 3.7, else the trimmed first non-empty line
/// (or `"no version"` when empty).
pub(crate) fn check_filegdb_version_text(text: &str) -> std::result::Result<(), String> {
    match crate::source::gdal::version(text) {
        Some(v) if v >= FILEGDB_MIN_VERSION => Ok(()),
        _ => {
            let found = text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("no version");
            Err(found.to_string())
        }
    }
}

/// Checks `gdalinfo --version`'s exit status and output against [`FILEGDB_MIN_VERSION`] (3.7+).
/// A non-zero exit is an error (`gdalinfo --version failed: <stderr first line>`) rather than
/// [`FileGdbStatus::TooOld`], even when a version line was printed.
pub(crate) fn check_filegdb_version_output(success: bool, stdout: &str, stderr: &str) -> Result<FileGdbStatus> {
    fn first(s: &str) -> Option<&str> {
        s.lines().map(str::trim).find(|l| !l.is_empty())
    }
    if !success {
        let detail = first(stderr).or_else(|| first(stdout)).unwrap_or("non-zero exit");
        return Err(DataError::Format(format!("gdalinfo --version failed: {detail}")));
    }
    let text = if stdout.trim().is_empty() { stderr } else { stdout };
    match check_filegdb_version_text(text) {
        Ok(()) => Ok(FileGdbStatus::Ready),
        Err(found) => Ok(FileGdbStatus::TooOld(found)),
    }
}

/// Checks whether GDAL 3.7+ (`gdal_translate` and `gdalinfo`) is available to read File
/// Geodatabase raster datasets.
pub fn filegdb_status() -> Result<FileGdbStatus> {
    filegdb_status_with_budget(None)
}

fn filegdb_status_with_budget(workspace: Option<(&Path, u64)>) -> Result<FileGdbStatus> {
    if !crate::RUNS_PROGRAMS {
        return Ok(FileGdbStatus::NoPrograms(crate::no_programs_here()));
    }
    let Some(gdalinfo) = program("gdalinfo").filter(|_| program("gdal_translate").is_some()) else {
        return Ok(FileGdbStatus::Missing);
    };
    let mut c = std::process::Command::new(gdalinfo);
    c.arg("--version");
    let out = output_with_budget(c, LIST_TIMEOUT, "GDAL", workspace)?;
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    check_filegdb_version_output(out.status.success(), &stdout, &stderr)
}

/// Why File Geodatabase rasters cannot be read under `status`, or `None` when
/// [`FileGdbStatus::Ready`].
pub fn filegdb_unavailable_reason(status: &FileGdbStatus, plural: bool) -> Option<String> {
    match status {
        FileGdbStatus::Ready => None,
        FileGdbStatus::Missing => {
            Some("reading rasters in a File Geodatabase needs GDAL 3.7 or later (gdal_translate and gdalinfo)".into())
        }
        FileGdbStatus::TooOld(found) => {
            Some(format!("reading rasters in a File Geodatabase needs GDAL 3.7 or later (gdal_translate and gdalinfo) (found: {found})"))
        }
        FileGdbStatus::NoPrograms(here) => {
            let it = if plural { "them" } else { "it" };
            Some(format!(
                "reading rasters in a File Geodatabase needs GDAL 3.7 or later, a program {here} can't run (export {it} to GeoTIFF on a computer and add that)"
            ))
        }
    }
}

/// Error message for a single File Geodatabase raster dataset `name` when GDAL cannot read it, or
/// `None` when [`FileGdbStatus::Ready`].
pub fn filegdb_unavailable_message(name: &str, status: &FileGdbStatus) -> Option<String> {
    let reason = filegdb_unavailable_reason(status, false)?;
    Some(format!("{name} is a raster dataset; {reason}"))
}

/// Whether a test that needs GDAL's raster programs runs: skipped without them, unless
/// `RUSTGIS_REQUIRE_GDAL` is set, when it fails on the `Err` instead.
pub fn test_runs() -> std::result::Result<bool, String> {
    external::test_runs("RUSTGIS_REQUIRE_GDAL", "GDAL's raster programs (gdal_translate and gdalinfo)", available())
}

/// What converting a file's contents made: the GeoTIFF's bytes, and whether the raster was taken
/// as WGS 84 (see [`Converted::assumed_lonlat`]).
pub struct ConvertedBytes {
    pub tif: Vec<u8>,
    pub assumed_lonlat: bool,
}

/// Converts a JPEG 2000 file's contents (an upload or download) to a cloud-optimised GeoTIFF's
/// bytes, of at most `max` bytes; `crs` as for [`convert`]. Only JPEG 2000 is taken, by its
/// signature: other contents could be a format that opens files on this computer (a VRT).
/// Source, output and scratch files stay in a private temporary folder. Its monitored budget
/// allows the source plus three `max`-sized working copies; writes may overshoot between checks.
/// Takes ownership so the input buffer is released after staging, before conversion/readback.
pub fn convert_jpeg2000(bytes: Vec<u8>, crs: Option<&str>, max: u64) -> Result<ConvertedBytes> {
    let Some(ext) = super::jpeg2000_extension(&bytes) else {
        return Err(DataError::Format("not a JPEG 2000 file (its contents don't start as one)".into()));
    };
    let mut workspace = tempfile::Builder::new();
    workspace.prefix("rustgis-gdal-");
    #[cfg(unix)]
    workspace.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o700));
    let dir = workspace.tempdir()?;
    let src = dir.path().join(format!("download.{ext}"));
    {
        use std::io::Write;
        let mut o = std::fs::OpenOptions::new();
        o.write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut o, 0o600);
        let mut f = o.open(&src)?;
        f.write_all(&bytes)?;
    }
    // COG generation can hold an intermediate image and overviews alongside the final output.
    // Keep that working-space budget separate from the final GeoTIFF's size limit.
    let budget = (bytes.len() as u64).saturating_add(max.saturating_mul(3));
    drop(bytes);
    let c = crate::provenance::without(|| convert_in(dir.path(), &src, None, crs, Some(budget)))?;
    // A GeoTIFF is larger than the JPEG 2000 it came from (Sentinel-2's about twice).
    if std::fs::metadata(&c.path)?.len() > max {
        return Err(DataError::Format(format!(
            "converted to a GeoTIFF larger than {} MB, too large to open: save the file and add it with Add Data",
            max >> 20
        )));
    }
    Ok(ConvertedBytes { tif: std::fs::read(&c.path)?, assumed_lonlat: c.assumed_lonlat })
}

fn missing() -> DataError {
    DataError::Unsupported(missing_text(crate::no_programs_here()))
}

/// Why a raster format read through GDAL can't be read: GDAL isn't installed, or (`here` names
/// it) this build runs no programs, where installing it wouldn't help.
fn missing_text(here: &str) -> String {
    if here.is_empty() {
        "this raster format needs GDAL: install it (gdal_translate and gdalinfo on the PATH, or RUSTGIS_GDAL_BIN naming their folder) and add the file again"
            .into()
    } else {
        format!(
            "this raster format is read through GDAL, a program {here} can't run: convert the file to a GeoTIFF on a computer and add that"
        )
    }
}

/// What an ER Mapper header says it opens: every `DataSetType` and `DataFile` line's value, read
/// once ([`ers_header`]) for both the check ([`check_ers`]) and the inputs ([`observe_ers`]).
#[derive(Debug)]
struct ErsHeader {
    types: Vec<String>,
    data_files: Vec<String>,
}

/// A header is a few kilobytes of text.
const MAX_ERS_HEADER: u64 = 1 << 20;

/// Reads an ER Mapper header once, its bytes recorded as an input; `None` for a file that isn't
/// one (not `.ers`). Refused when it isn't a file (a pipe would never finish being read) or is
/// larger than [`MAX_ERS_HEADER`].
fn ers_header(src: &Path) -> Option<Result<ErsHeader>> {
    use std::io::Read;
    if !src.extension().is_some_and(|e| e.eq_ignore_ascii_case("ers")) {
        return None;
    }
    let read = || -> Result<ErsHeader> {
        let meta = std::fs::metadata(src)?;
        if !meta.is_file() {
            return Err(DataError::Format("not a file: an ER Mapper header is one".into()));
        }
        if meta.len() > MAX_ERS_HEADER {
            return Err(DataError::Format("too large for an ER Mapper header".into()));
        }
        let file = std::fs::File::open(src)?;
        let mut bytes = Vec::new();
        (&file).take(MAX_ERS_HEADER + 1).read_to_end(&mut bytes)?;
        // Grown since it was measured.
        if bytes.len() as u64 > MAX_ERS_HEADER {
            return Err(DataError::Format("too large for an ER Mapper header".into()));
        }
        crate::provenance::buffer(src, &file, &bytes);
        let text = String::from_utf8_lossy(&bytes);
        // Every line naming a key, so a second one can't hide behind the first.
        let values = |key: &str| {
            // GDAL ends a line at a carriage return too.
            text.split(['\r', '\n'])
                .filter_map(|l| l.split_once('='))
                .filter(|(k, _)| k.trim().eq_ignore_ascii_case(key))
                .map(|(_, v)| v.trim().trim_matches('"').to_string())
                .collect::<Vec<_>>()
        };
        Ok(ErsHeader { types: values("DataSetType"), data_files: values("DataFile") })
    };
    Some(read())
}

impl ErsHeader {
    /// Only raw data of its own: each type's first word, so trailing text can't change it. No
    /// type at all is raw data to GDAL (only `Translated` links).
    fn own_data(&self) -> bool {
        self.types.iter().all(|t| t.split_whitespace().next().is_some_and(|w| w.trim_matches('"').eq_ignore_ascii_case("ERStorage")))
    }
}

/// Whether an ER Mapper `DataFile` names a file beside its header (GDAL before 3.12 follows `../`).
fn beside(name: &str) -> bool {
    !name.is_empty() && !matches!(name, "." | "..") && !name.contains(['/', '\\', ':'])
}

/// Refuses an ER Mapper header that would open more than its own data: any but an `ERStorage` one
/// (a `Translated` one's data file GDAL opens as any format, so a VRT beside it would read whatever
/// it names), or one whose data file isn't a file beside it (GDAL before 3.12 follows `../`).
/// Other files (`None`) pass.
fn check_ers(header: Option<Result<ErsHeader>>) -> Result<()> {
    let Some(header) = header else { return Ok(()) };
    let header = header?;
    if !header.own_data() {
        return Err(DataError::Unsupported(
            "an ER Mapper header that isn't raw data of its own (DataSetType = ERStorage), such as one linking to another file, isn't read"
                .into(),
        ));
    }
    if header.data_files.iter().any(|f| f.contains(['/', '\\', ':']) || f == "..") {
        return Err(DataError::Unsupported("an ER Mapper header whose data file isn't beside it isn't read".into()));
    }
    Ok(())
}

/// Records the data file an ER Mapper header opens: each `DataFile` beside it, or, when it names
/// none, GDAL's default, the header's name without `.ers`, when that file is there. Observing never
/// adds a requirement to reading: what can't be listed (a header that couldn't be read, a data
/// file elsewhere, a linked dataset's own inputs) leaves an incomplete mark on the header instead.
fn observe_ers(src: &Path, header: Option<&Result<ErsHeader>>) {
    if !crate::provenance::active() {
        return;
    }
    let header = match header {
        None => return,
        Some(Ok(header)) => header,
        Some(Err(e)) => {
            crate::provenance::incomplete(src, &format!("the ER Mapper header couldn't be read ({e}): its data file isn't named"));
            return;
        }
    };
    if !header.own_data() {
        crate::provenance::incomplete(src, "a linked ER Mapper dataset: the files its data file opens aren't named");
    }
    for name in &header.data_files {
        if beside(name) {
            let data = src.with_file_name(name);
            if data.is_file() {
                crate::provenance::path(&data);
            } else {
                crate::provenance::incomplete(src, "the data file the ER Mapper header names isn't there");
            }
        } else {
            crate::provenance::incomplete(src, "the ER Mapper header names a data file not beside it, which isn't named");
        }
    }
    if header.data_files.is_empty() {
        let cells = src.with_extension("");
        if cells.is_file() {
            crate::provenance::path(&cells);
        }
    }
}

/// [`check_ers`] of a header read here, recording its data file ([`observe_ers`]).
#[cfg(test)]
fn plain_ers(src: &Path) -> Result<()> {
    let header = ers_header(src);
    observe_ers(src, header.as_ref());
    check_ers(header)
}

fn is_vsi(s: &str) -> bool {
    s.trim_start().get(..4).is_some_and(|p| p.eq_ignore_ascii_case("/vsi"))
}

/// Checks that `src` is an existing regular file on disk (or a `.gdb` folder when `allow_gdb_dir`
/// is true), never a GDAL `/vsi…` handler or pipe.
fn local_source(src: &Path, allow_gdb_dir: bool) -> Result<PathBuf> {
    if is_vsi(&src.to_string_lossy()) {
        return Err(DataError::Format(format!("{}: not a local file", src.display())));
    }
    let full = std::path::absolute(src).unwrap_or_else(|_| src.to_path_buf());
    if is_vsi(&full.to_string_lossy()) {
        return Err(DataError::Format(format!("{}: not a local file", src.display())));
    }
    let meta = std::fs::metadata(&full)?;
    if allow_gdb_dir {
        if !meta.is_dir() {
            return Err(DataError::Format(format!("{}: not a File Geodatabase folder", src.display())));
        }
        return Ok(full.components().collect());
    }
    if !meta.is_file() {
        return Err(DataError::Format(format!("{}: not a file", src.display())));
    }
    Ok(full)
}

/// Checks that `src` is an existing regular file on disk, never a GDAL `/vsi…` handler, folder
/// or pipe.
fn local_regular_file(src: &Path) -> Result<PathBuf> {
    local_source(src, false)
}

/// GDAL's `OpenFileGDB` subdataset name for raster `raster_name` in geodatabase folder `full`:
/// `OpenFileGDB:"<path>":<name>`. Always includes the name, because GDAL lists no subdatasets for
/// a single-raster `.gdb`.
fn gdb_subdataset(full: &Path, raster_name: &str) -> Result<String> {
    let path_str = full.to_str().ok_or_else(|| DataError::Format(format!("{}: path is not valid UTF-8", full.display())))?;
    let path_str = path_str.trim_end_matches(['/', '\\']);
    if path_str.is_empty() || path_str.contains('"') || path_str.chars().any(char::is_control) {
        return Err(DataError::Format(format!("{}: File Geodatabase path cannot be quoted for GDAL", full.display())));
    }
    if raster_name.is_empty() || raster_name.contains(['"', ':']) || raster_name.chars().any(char::is_control) {
        return Err(DataError::Format(format!("raster dataset '{raster_name}' cannot be passed to GDAL")));
    }
    Ok(format!("OpenFileGDB:\"{path_str}\":{raster_name}"))
}

/// Formats a file's modification time for a cache stamp, returning an error if the OS cannot
/// supply it (never collapsing unreadable mtimes to a shared sentinel).
fn format_mtime(res: std::io::Result<std::time::SystemTime>) -> Result<String> {
    let t = res?;
    Ok(match t.duration_since(std::time::UNIX_EPOCH) {
        Ok(d) => d.as_nanos().to_string(),
        Err(e) => format!("-{}", e.duration().as_nanos()),
    })
}

/// Stamp for a File Geodatabase raster dataset: size and mtime of each `a*.gdbtable` /
/// `a*.gdbtablx` file belonging to that raster (its own table and its `fras_*` storage tables).
fn gdb_cache_stamp(full: &Path, files: &[String]) -> Result<String> {
    let mut out = String::new();
    for file in files {
        let path = full.join(file);
        match std::fs::metadata(&path) {
            Ok(m) if m.is_file() => {
                crate::provenance::path(&path);
                let modified = format_mtime(m.modified())?;
                out.push_str(&format!("{file}:{}:{modified}\n", m.len()));
            }
            Ok(_) => return Err(DataError::Format(format!("{}: not a file", path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                out.push_str(&format!("{file}:missing\n"));
            }
            Err(e) => return Err(e.into()),
        }
    }
    Ok(out)
}

/// Cache key for a File Geodatabase raster dataset, covering its folder path, canonical raster
/// name, optional CRS override, and the size + mtime of its own table and `fras_*` storage files.
fn gdb_cache_key(full: &Path, raster_name: &str, crs: Option<&str>, stamp: &str) -> String {
    format!("raster {CONVERSION}\n{}\n{:?}\n{:?}\n{stamp}", full.display(), Some(raster_name), crs)
}

/// Cloud-optimised GeoTIFF options shared by `gdal_translate` and `gdalwarp`.
const COG_ARGS: &[&str] = &["-q", "-of", "COG", "-co", "COMPRESS=DEFLATE", "-co", "BIGTIFF=IF_SAFER", "-co", "OVERVIEWS=AUTO"];

/// Builds the `gdal_translate` command for `input` -> `out` under `drivers` (`-if`).
fn translate_command(
    translate: PathBuf,
    drivers: &[&str],
    input: &std::ffi::OsStr,
    out: &Path,
    crs: Option<&str>,
) -> std::process::Command {
    let mut c = command(translate, drivers);
    c.args(COG_ARGS);
    if let Some(crs) = crs {
        c.args(["-a_srs", crs]);
    }
    c.arg(input).arg(out);
    c
}

/// The subdatasets of a file (NetCDF variables, HDF datasets): GDAL's name for each, and its
/// description. Empty for a file that is one raster.
pub fn subdatasets(src: &Path) -> Result<Vec<(String, String)>> {
    subdatasets_with_budget(src, None, None)
}

/// Lists subdatasets with the downloaded raster's optional workspace budget. `ers`: its ER Mapper
/// header ([`ers_header`]), when the caller has read it already (and recorded what it names);
/// otherwise read here.
fn subdatasets_with_budget(
    src: &Path,
    workspace: Option<(&Path, u64)>,
    ers: Option<Option<Result<ErsHeader>>>,
) -> Result<Vec<(String, String)>> {
    let full = local_regular_file(src)?;
    crate::provenance::path(&full);
    // Its type and header first, so a file that isn't read says so whether GDAL is installed or not.
    let drivers = drivers(&full)?;
    let header = ers.unwrap_or_else(|| {
        let header = ers_header(&full);
        observe_ers(&full, header.as_ref());
        header
    });
    check_ers(header)?;
    let gdalinfo = program("gdalinfo").ok_or_else(missing)?;
    let mut c = command(gdalinfo, drivers);
    // With the metadata (`-nomd` would drop the SUBDATASETS domain too, `-mdd` or not).
    c.arg("-json").arg("-nogcp").arg("-norat").arg("-noct").arg(&full);
    let out = output_with_budget(c, LIST_TIMEOUT, "GDAL", workspace)?;
    if !out.status.success() {
        return Err(DataError::Format(format!("GDAL: {}", first_error(&out.stderr))));
    }
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| DataError::Format(format!("GDAL: unreadable gdalinfo output ({e})")))?;
    let Some(md) = json.get("metadata").and_then(|m| m.get("SUBDATASETS")).and_then(|m| m.as_object()) else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    for i in 1..=MAX_SUBDATASETS {
        let Some(name) = md.get(&format!("SUBDATASET_{i}_NAME")).and_then(|v| v.as_str()) else { break };
        let desc = md.get(&format!("SUBDATASET_{i}_DESC")).and_then(|v| v.as_str()).unwrap_or(name);
        out.push((name.to_string(), desc.to_string()));
    }
    Ok(out)
}

/// What GDAL says of a raster (a file or a subdataset).
struct Described {
    /// It says its coordinate system.
    has_srs: bool,
    /// That system is geographic (longitude/latitude).
    geographic: bool,
    /// Its corner coordinates (west, south, east, north) in its own units, when it is
    /// georeferenced at all.
    extent: Option<[f64; 4]>,
    /// Its cell width in its own units.
    cell: Option<f64>,
}

/// What GDAL says of a raster (a file or subdataset, as GDAL names it).
fn describe(input: &std::ffi::OsStr, drivers: &[&str], workspace: Option<(&Path, u64)>) -> Result<Described> {
    let gdalinfo = program("gdalinfo").ok_or_else(missing)?;
    let mut c = command(gdalinfo, drivers);
    c.args(["-json", "-nogcp", "-nomd", "-norat", "-noct"]).arg(input);
    let out = output_with_budget(c, LIST_TIMEOUT, "GDAL", workspace)?;
    if !out.status.success() {
        return Err(DataError::Format(format!("GDAL: {}", first_error(&out.stderr))));
    }
    let json: serde_json::Value =
        serde_json::from_slice(&out.stdout).map_err(|e| DataError::Format(format!("GDAL: unreadable gdalinfo output ({e})")))?;
    let wkt = json.get("coordinateSystem").and_then(|c| c.get("wkt")).and_then(|w| w.as_str()).unwrap_or("").trim();
    let has_srs = !wkt.is_empty();
    let geographic = wkt.starts_with("GEOGCRS") || wkt.starts_with("GEOGCS");
    // Without a geotransform GDAL gives pixel corners, not coordinates.
    let georeferenced = json.get("geoTransform").is_some_and(|g| g.is_array());
    let cell = json.get("geoTransform").and_then(|g| g.get(1)).and_then(|w| w.as_f64()).map(f64::abs).filter(|w| w.is_finite());
    let corner = |k: &str| -> Option<(f64, f64)> {
        let v = json.get("cornerCoordinates")?.get(k)?.as_array()?;
        Some((v.first()?.as_f64()?, v.get(1)?.as_f64()?))
    };
    let extent = match (corner("upperLeft"), corner("lowerRight")) {
        (Some((w, n)), Some((e, s))) if georeferenced => Some([w.min(e), s.min(n), w.max(e), s.max(n)]),
        _ => None,
    };
    Ok(Described { has_srs, geographic, extent, cell })
}

/// Whether a longitude/latitude grid runs from 0 to 360 round the world, so it is moved to
/// -180–180 (or half wouldn't draw). Its west edge is half a cell before 0 when its cell centres
/// start there (a 2.5° grid's at -1.25). A regional grid past 180° isn't: it would become a
/// mostly empty global raster at its own cell size.
fn wraps(extent: [f64; 4], cell: Option<f64>) -> bool {
    let slack = cell.unwrap_or(0.0).clamp(1.0, 10.0);
    extent[2] > 180.5 && extent[0] >= -slack && extent[2] - extent[0] >= 300.0
}

/// Whether corner coordinates look like longitude/latitude (0–360 longitudes included), with half
/// a cell of slack at the poles.
fn looks_geographic(e: [f64; 4]) -> bool {
    let [w, s, east, n] = e;
    w >= -181.0 && east <= 361.0 && s >= -92.0 && n <= 92.0 && w < east && s < n
}

/// The short name of a subdataset: the part after its last `:` (a NetCDF variable's name).
pub fn short_name(subdataset: &str) -> &str {
    subdataset.rsplit(':').next().unwrap_or(subdataset).trim_matches('"')
}

/// What a conversion made: the GeoTIFF, the subdataset it came from, and the file's other
/// subdatasets (by short name).
#[derive(Clone, Debug, PartialEq)]
pub struct Converted {
    pub path: PathBuf,
    pub subdataset: Option<String>,
    pub others: Vec<String>,
    /// The file didn't say its coordinate system and its coordinates looked like
    /// longitude/latitude, so it was taken as WGS 84.
    pub assumed_lonlat: bool,
}

/// Converts a raster file, or its subdataset `layer` (by short or full name; the first when
/// none is given), to a GeoTIFF in the cache, reusing an earlier conversion of the same file.
/// `crs` gives the coordinate system of a file that doesn't say.
pub fn convert(src: &Path, layer: Option<&str>, crs: Option<&str>) -> Result<Converted> {
    let dir = external::cache_dir("RUSTGIS_GDAL_CACHE", "gdal")
        .ok_or_else(|| DataError::Format("no cache folder for GDAL conversions".into()))?;
    convert_in(&dir, src, layer, crs, None)
}

/// Whether WKT text embeds a PROJ grid extension, grid file or pipeline directive that GDAL or
/// PROJ would open or execute.
fn wkt_embeds_proj_or_files(c: &str, up: &str) -> bool {
    if up.contains("PROJ4_GRIDS") || up.contains("PARAMETERFILE") || up.contains("/VSI") {
        return true;
    }
    let is_ident = |b: u8| b.is_ascii_alphanumeric() || b == b'_';
    for (i, &b) in c.as_bytes().iter().enumerate() {
        if b == b'+'
            && let Some(rest) = c.get(i + 1..)
        {
            let key_len = rest.bytes().take_while(|&x| is_ident(x)).count();
            if key_len > 0 {
                let key = rest.get(..key_len).unwrap_or("");
                let after_key = rest.get(key_len..).unwrap_or("").trim_start();
                let val = after_key
                    .strip_prefix('=')
                    .map(|v| {
                        let v = v.trim_start();
                        let n = v.bytes().take_while(|&x| is_ident(x)).count();
                        v.get(..n).unwrap_or("")
                    })
                    .unwrap_or("");
                if super::crs::proj_key_refused(key, val) {
                    return true;
                }
            }
        }
        if b == b'=' {
            let before = c.get(..i).unwrap_or("").trim_end();
            let key_len = before.bytes().rev().take_while(|&x| is_ident(x)).count();
            let key = before.get(before.len().saturating_sub(key_len)..).unwrap_or("");
            let after = c.get(i + 1..).unwrap_or("").trim_start();
            let val_len = after.bytes().take_while(|&x| is_ident(x)).count();
            let val = after.get(..val_len).unwrap_or("");
            if !key.is_empty() && super::crs::proj_key_refused(key, val) {
                return true;
            }
        }
    }
    false
}

/// Whether a coordinate system given for GDAL is one: an authority code (`EPSG:32633`), an OGC
/// URN, a PROJ string or WKT — never a file path or address, which GDAL would open.
fn valid_crs(c: &str) -> bool {
    let c = c.trim();
    let up = c.to_ascii_uppercase();
    let code = |s: &str| {
        s.split_once(':').is_some_and(|(auth, id)| {
            matches!(auth, "EPSG" | "ESRI" | "OGC" | "IGNF")
                && !id.is_empty()
                && id.chars().all(|ch| ch.is_ascii_alphanumeric() || ch == '.')
        })
    };
    let wkt = ["PROJCS", "GEOGCS", "PROJCRS", "GEOGCRS", "GEODCRS", "COMPD_CS", "COMPOUNDCRS", "LOCAL_CS", "ENGCRS", "BOUNDCRS"]
        .iter()
        .any(|k| up.starts_with(k))
        && c.contains('[')
        && !wkt_embeds_proj_or_files(c, &up);
    // PROJ parameters that name grid or definition files PROJ would look up, or build a
    // pipeline, are refused (the same check as for typed definitions).
    let proj = c.starts_with("+proj=")
        && c.chars().all(|ch| ch.is_ascii_alphanumeric() || " +=_.,-".contains(ch))
        && c.split_whitespace().all(|token| {
            token.strip_prefix('+').is_some_and(|rest| {
                rest.split('+').all(|kv| {
                    let (k, v) = kv.split_once('=').unwrap_or((kv, ""));
                    !k.is_empty() && !super::crs::proj_key_refused(k, v)
                })
            })
        });
    let urn = up.starts_with("URN:OGC:DEF:CRS:") && c.chars().all(|ch| ch.is_ascii_alphanumeric() || ":._-".contains(ch));
    !c.chars().any(char::is_control) && (code(&up) || wkt || proj || urn)
}

fn is_driver_tag(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// The file a GDAL subdataset name points into: its quoted path (`NETCDF:"/d/x.nc":air`,
/// `HDF4_SDS:UNKNOWN:"/d/x.hdf":0`), else what lies between the driver and the last colon.
fn subdataset_file(name: &str) -> Option<&str> {
    let path = if name.contains('"') {
        let (prefix, rest) = name.split_once('"')?;
        let tags = prefix.strip_suffix(':')?;
        if tags.is_empty() || !tags.split(':').all(is_driver_tag) {
            return None;
        }
        let (path, tail) = rest.split_once('"')?;
        if !tail.is_empty() && !tail.starts_with(':') {
            return None;
        }
        path
    } else {
        let (driver, rest) = name.split_once(':')?;
        if !is_driver_tag(driver) {
            return None;
        }
        let (path, _) = rest.rsplit_once(':')?;
        path
    };
    (!path.is_empty() && !is_vsi(path)).then_some(path)
}

/// Separates a cache key file's key from what the conversion found (JSON).
const FOUND: &str = "\n\u{1}found\n";

/// The conversion's version, in its cache key: raised when what a conversion makes changes (its
/// options, the wrap, the drivers its input may open as), so older results are made again.
const CONVERSION: u32 = 3;

/// Whether two paths name the same file: canonical paths when both resolve, else spellings
/// compared with one separator (and, on Windows, without regard to case).
fn same_file(a: &Path, b: &Path) -> bool {
    if let (Ok(x), Ok(y)) = (std::fs::canonicalize(a), std::fs::canonicalize(b)) {
        return x == y;
    }
    let norm = |p: &Path| {
        let s = p.display().to_string().replace('\\', "/");
        if cfg!(windows) { s.to_lowercase() } else { s }
    };
    norm(a) == norm(b)
}

fn convert_in(dir: &Path, src: &Path, layer: Option<&str>, crs: Option<&str>, budget: Option<u64>) -> Result<Converted> {
    let workspace = budget.map(|max| (dir, max));
    if let Some(c) = crs
        && !valid_crs(c)
    {
        return Err(DataError::Format(format!("crs '{c}': give an EPSG code (EPSG:32633), a PROJ string or WKT")));
    }
    let is_gdb = extension(src) == "gdb";
    let full = local_source(src, is_gdb)?;
    crate::provenance::path(&full);
    let layer = layer.map(str::trim).filter(|l| !l.is_empty());
    // Read once: here when the inputs are being captured (a cached conversion still came from
    // its data file), and for the check before converting.
    let mut ers = (!is_gdb && crate::provenance::active()).then(|| ers_header(&full));
    if let Some(header) = &ers {
        observe_ers(&full, header.as_ref());
    }
    let gdb_raster = if is_gdb { Some(crate::filegdb::raster_files(&full, layer)?) } else { None };
    std::fs::create_dir_all(dir)?;
    external::prune(dir, ours, KEEP);
    // The cache key, from what was asked, spelled out and checked, so a hash collision can't hand
    // back another raster; the key file also keeps what the conversion found. A hit needs no GDAL.
    let key = if let Some(ref rf) = gdb_raster {
        let stamp_text = gdb_cache_stamp(&full, &rf.files)?;
        gdb_cache_key(&full, &rf.name, crs, &stamp_text)
    } else {
        let (len, modified) = stamp(&full)?;
        format!("raster {CONVERSION}\n{}\n{:?}\n{:?}\n{len}\n{modified}", full.display(), layer, crs)
    };
    let tag = format!("{:016x}", fnv1a(key.as_bytes()));
    let out = dir.join(format!("{tag}.tif"));
    let keyfile = dir.join(format!("{tag}.rkey"));
    let stored = std::fs::read_to_string(&keyfile).unwrap_or_default();
    if let Some((k, found)) = stored.split_once(FOUND)
        && k == key
        && out.metadata().is_ok_and(|m| m.len() > 0)
        && let Ok(found) = serde_json::from_str::<serde_json::Value>(found)
    {
        touch(&out);
        touch(&keyfile);
        let others: Vec<String> = if let Some(ref rf) = gdb_raster {
            if layer.is_none() { rf.others.clone() } else { Vec::new() }
        } else {
            found.get("others").and_then(|o| o.as_array()).into_iter().flatten().filter_map(|o| o.as_str().map(str::to_string)).collect()
        };
        return Ok(Converted {
            path: out,
            subdataset: found.get("subdataset").and_then(|s| s.as_str()).map(str::to_string),
            others,
            assumed_lonlat: found.get("assumedLonLat").and_then(|a| a.as_bool()).unwrap_or(false),
        });
    }
    let (drivers, input, subdataset, others) = if let Some(rf) = gdb_raster {
        let status = filegdb_status_with_budget(workspace)?;
        if let Some(msg) = filegdb_unavailable_message(&rf.name, &status) {
            return Err(DataError::Format(msg));
        }
        let drivers = drivers(&full)?;
        let sub = gdb_subdataset(&full, &rf.name)?;
        if !subdataset_file(&sub).is_some_and(|f| same_file(Path::new(f), &full)) {
            return Err(DataError::Format(format!("subdataset '{sub}' isn't in this File Geodatabase")));
        }
        let others = if layer.is_none() { rf.others } else { Vec::new() };
        (drivers, std::ffi::OsString::from(sub), Some(rf.name), others)
    } else {
        let drivers = drivers(&full)?;
        let subs = subdatasets_with_budget(&full, workspace, ers.take())?;
        let (input, picked) = if subs.is_empty() {
            if let Some(l) = layer {
                return Err(DataError::Format(format!("no subdataset '{l}': the file is one raster")));
            }
            (full.as_os_str().to_owned(), None)
        } else {
            let pick = match layer {
                Some(l) => subs.iter().find(|(n, _)| n == l || short_name(n).eq_ignore_ascii_case(l)).ok_or_else(|| {
                    DataError::Format(format!(
                        "no subdataset '{l}' (it has: {})",
                        subs.iter().map(|(n, _)| short_name(n)).collect::<Vec<_>>().join(", ")
                    ))
                })?,
                None => subs.first().ok_or_else(|| DataError::Format("no subdatasets".into()))?,
            };
            // GDAL's own name for a subdataset names this very file: one naming another is refused.
            if !subdataset_file(&pick.0).is_some_and(|f| same_file(Path::new(f), &full)) {
                return Err(DataError::Format(format!("subdataset '{}' isn't in this file", pick.0)));
            }
            (std::ffi::OsString::from(&pick.0), Some(pick.0.clone()))
        };
        let others: Vec<String> = subs.iter().filter(|(n, _)| Some(n) != picked.as_ref()).map(|(n, _)| short_name(n).to_string()).collect();
        // What a project keeps: the short name, which still finds the subdataset if the file moves.
        let subdataset = picked.as_deref().map(|n| short_name(n).to_string());
        (drivers, input, subdataset, others)
    };
    let translate = program("gdal_translate").ok_or_else(missing)?;
    // A raster that doesn't say its coordinate system: WGS 84 when its coordinates look like
    // longitude/latitude (as NetCDF climate grids often are), else the user must say.
    let mut assumed_lonlat = false;
    let d = describe(&input, drivers, workspace)?;
    let Some(extent) = d.extent else {
        return Err(DataError::Format("the raster isn't georeferenced: GDAL finds no coordinates for its cells".into()));
    };
    let crs = match crs {
        Some(c) => Some(c),
        None if d.has_srs => None,
        None if looks_geographic(extent) => {
            assumed_lonlat = true;
            Some("EPSG:4326")
        }
        None => {
            return Err(DataError::Format("the raster doesn't say its coordinate system: give it (\"crs\", such as EPSG:32633)".into()));
        }
    };
    let geographic = d.geographic || assumed_lonlat || crs.is_some_and(|c| c.eq_ignore_ascii_case("EPSG:4326"));
    let wrap = geographic && wraps(extent, d.cell);
    static N: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let tmp = dir.join(format!("{tag}.{}{n:04}.tmp.tif", std::process::id()));
    // A cloud-optimised GeoTIFF: tiled, compressed, with overviews, which the reader opens from.
    let c = if wrap {
        let warp = program("gdalwarp").ok_or_else(missing)?;
        let mut c = command(warp, drivers);
        c.args(COG_ARGS).args(["-t_srs", "EPSG:4326", "-te", "-180", "-90", "180", "90", "--config", "CENTER_LONG", "0"]);
        if let Some(crs) = crs {
            c.args(["-s_srs", crs]);
        }
        c.arg(&input).arg(&tmp);
        c
    } else {
        translate_command(translate, drivers, &input, &tmp, crs)
    };
    let mut tmp_guard = TempFile(Some(tmp.clone()));
    let res = output_with_budget(c, CONVERT_TIMEOUT, "GDAL", workspace)?;
    if !res.status.success() || !tmp.exists() {
        return Err(DataError::Format(format!("GDAL: {}", first_error(&res.stderr))));
    }
    let _ = std::fs::remove_file(&keyfile);
    #[cfg(windows)]
    let _ = std::fs::remove_file(&out);
    std::fs::rename(&tmp, &out)?;
    tmp_guard.0 = None;
    let found = serde_json::json!({"subdataset": subdataset, "others": others, "assumedLonLat": assumed_lonlat});
    std::fs::write(&keyfile, format!("{key}{FOUND}{found}"))?;
    Ok(Converted { path: out, subdataset, others, assumed_lonlat })
}

/// GDAL's ERROR lines (the rest is noise), else its first line.
fn first_error(stderr: &[u8]) -> String {
    let text = String::from_utf8_lossy(stderr);
    let mut msg: Vec<&str> = text.lines().filter(|l| l.contains("ERROR")).take(3).collect();
    if msg.is_empty() {
        msg = text.lines().filter(|l| !l.trim().is_empty()).take(1).collect();
    }
    if msg.is_empty() { "GDAL failed".into() } else { msg.join(" ") }
}

const CONVERT_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30 * 60);
const LIST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(5 * 60);
/// Conversions not used for this long are removed from the cache.
const KEEP: std::time::Duration = std::time::Duration::from_secs(30 * 24 * 3600);

/// Whether a file name is one this module writes: `<16 hex>.tif|.rkey`, or a temporary file.
fn ours(name: &str) -> bool {
    let hex = |s: &str| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit());
    match name.split_once('.') {
        Some((tag, rest)) => hex(tag) && (rest == "tif" || rest == "rkey" || rest.ends_with(".tmp.tif")),
        None => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::Command;

    #[test]
    fn where_programs_cant_run_the_message_says_so_instead_of_asking_for_an_install() {
        assert!(missing_text("").contains("install it"));
        let phone = missing_text("a phone");
        assert!(phone.contains("a phone can't run") && !phone.contains("install"), "{phone}");
    }

    #[test]
    fn names() {
        assert!(is_gdal_raster_name("/d/G.IMG"));
        // SRTM tiles and DTED are read natively (`raster::hgt`, `raster::dted`).
        assert!(!is_gdal_raster_name("/d/N45E006.HGT") && !is_gdal_raster_name("n45.dt1"));
        assert!(is_gdal_raster_name("air.nc"));
        assert!(!is_gdal_raster_name("a.tif") && !is_gdal_raster_name("a.vrt"));
        assert_eq!(short_name("NETCDF:\"/d/air.nc\":air"), "air");
        assert!(looks_geographic([-1.25, -91.25, 358.75, 91.25]));
        assert!(!looks_geographic([500000.0, 4e6, 600000.0, 5e6]));
        // 0–360 grids wrap, their west edge half a cell before 0; regional ones don't.
        assert!(wraps([-1.25, -90.0, 358.75, 90.0], Some(2.5)));
        assert!(wraps([-0.5, -90.0, 359.5, 90.0], Some(1.0)));
        assert!(wraps([0.0, -90.0, 360.0, 90.0], None));
        assert!(!wraps([-1.25, -90.0, 358.75, 90.0], Some(0.25)), "west of half a fine cell");
        assert!(!wraps([170.0, -10.0, 250.0, 10.0], Some(0.5)));
        assert!(!wraps([-180.0, -90.0, 180.0, 90.0], Some(1.0)));
        assert!(ours("0123456789abcdef.tif") && ours("0123456789abcdef.rkey") && ours("0123456789abcdef.12340001.tmp.tif"));
        assert!(!ours("0123456789abcdef.fgb") && !ours("notes.tif"));
        for good in [
            "EPSG:32633",
            "epsg:4326",
            "ESRI:102003",
            "+proj=utm +zone=33 +datum=WGS84",
            "urn:ogc:def:crs:EPSG::2263",
            "PROJCS[\"x\",GEOGCS[\"y\"]]",
            "GEOGCS[\"WGS 84\",DATUM[\"WGS_1984\",SPHEROID[\"WGS 84\",6378137,298.257223563]]]",
            "GEOGCS[\"WGS 84\",EXTENSION[\"PROJ4\",\"+proj=longlat +datum=WGS84 +no_defs\"]]",
            "PROJCRS[\"OSGB 1936 / British National Grid\",BASEGEOGCRS[\"OSGB 1936\"]]",
        ] {
            assert!(valid_crs(good), "{good}");
        }
        for bad in [
            "/etc/passwd",
            "x.prj",
            "https://example.com/crs",
            "-of",
            "EPSG:",
            "+proj=x;rm",
            "WGS84",
            "+proj=longlat +nadgrids=@x.gsb",
            "+proj=longlat +nadgrids=conus",
            "+proj=utm +zone=33 +geoidgrids=egm96_15.gtx",
            "+proj=longlat +init=epsg",
            "+proj=pipeline +step +proj=hgridshift +grids=ntv2.gsb",
            "+proj=utm +zone=33 +vgrids=egm96_15.gtx",
            "+proj=deformation +xy_grids=a.tif",
            "+proj=merc nadgrids=foo.gsb",
            "+proj=merc+nadgrids=foo.gsb",
            "+proj=defmodel +model=foo.json",
            "+proj=tinshift +file=foo.json",
            "+proj=hgridshift",
            "GEOGCS[\"WGS 84\",EXTENSION[\"PROJ4\",\"+proj=defmodel +model=foo.json\"]]",
            "GEOGCS[\"WGS 84\",EXTENSION[\"PROJ4\",\"+proj=merc nadgrids=foo.gsb\"]]",
            "GEOGCS[\"WGS 84\",EXTENSION[\"PROJ4\",\"+proj=longlat +nadgrids=/tmp/grid.gsb\"]]",
            "GEOGCS[\"WGS 84\",extension[\"proj4_grids\",\"ntv2_0.gsb\"]]",
            "PROJCS[\"x\",GEOGCS[\"y\"],\"+geoidgrids=egm96.gtx\"]",
            "PROJCS[\"x\",GEOGCS[\"y\"],\"+init=epsg:4326\"]",
            "PROJCS[\"x\",GEOGCS[\"y\"],\"+proj=pipeline +step\"]",
            "PROJCS[\"x\",GEOGCS[\"y\"],\"nadgrids=/tmp/grid.gsb\"]",
            "PROJCS[\"x\",GEOGCS[\"y\"],\"geoidgrids=egm96.gtx\"]",
            "BOUNDCRS[SOURCECRS[GEOGCRS[\"x\"]],TARGETCRS[GEOGCRS[\"y\"]],ABRIDGEDTRANSFORMATION[\"t\",PARAMETERFILE[\"f\",\"a.gsb\"]]]",
        ] {
            assert!(!valid_crs(bad), "{bad}");
        }
        assert_eq!(subdataset_file("NETCDF:\"/d/air.nc\":air"), Some("/d/air.nc"));
        assert_eq!(subdataset_file("HDF4_SDS:UNKNOWN:\"/d/x.hdf\":0"), Some("/d/x.hdf"));
        assert_eq!(subdataset_file("NETCDF:/d/air.nc:air"), Some("/d/air.nc"));
        assert_eq!(subdataset_file("NETCDF:\"/d/x.nc\""), Some("/d/x.nc"));
        assert_ne!(subdataset_file("NETCDF:\"/d/air.nc.evil\":air"), Some("/d/air.nc"), "a longer name isn't the file");
        for bad_sub in [
            "NETCDF:/other/target:foo=\"/d/x.nc\"",
            "NETCDF:/other/target:\"/d/x.nc\":air",
            "NETCDF:\"/d/x.nc\"extra:air",
            "\"/d/x.nc\":air",
            "/d/x.nc:air",
            "NETCDF::\"/d/x.nc\":air",
            "NETCDF:\"\":air",
            "NETCDF:\"/vsicurl/https://example.com/x.nc\":air",
            "NETCDF:/vsicurl/https://example.com/x.nc:air",
        ] {
            assert_eq!(subdataset_file(bad_sub), None, "{bad_sub}");
        }
        // Virtual filesystems, missing paths and folders are refused before GDAL is looked for.
        let tmp = tempfile::tempdir().unwrap();
        let missing_nc = tmp.path().join("missing.nc");
        let folder_nc = tmp.path().join("folder.nc");
        std::fs::create_dir(&folder_nc).unwrap();
        for p in
            [Path::new("/vsicurl/https://example.com/x.nc"), Path::new("/VSIZIP/x.zip/x.nc"), missing_nc.as_path(), folder_nc.as_path()]
        {
            let err = subdatasets(p).unwrap_err().to_string();
            assert!(!err.contains("needs GDAL"), "{}: {err}", p.display());
            let err = convert_in(&tmp.path().join("cache"), p, None, None, None).unwrap_err().to_string();
            assert!(!err.contains("needs GDAL"), "{}: {err}", p.display());
        }
        // The same file however it is spelled; another isn't.
        let dir = std::env::temp_dir().join(format!("rustgis-same-file-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("sub")).unwrap();
        let f = dir.join("a.nc");
        std::fs::write(&f, b"x").unwrap();
        assert!(same_file(&dir.join("sub").join("..").join("a.nc"), &f));
        assert!(same_file(&dir.join(".").join("a.nc"), &f));
        assert!(!same_file(&dir.join("b.nc"), &f));
        assert!(!same_file(Path::new("/nowhere/x.nc"), Path::new("/nowhere/y.nc")));
        assert!(same_file(Path::new("/nowhere/x.nc"), Path::new("/nowhere/x.nc")));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Every type read through GDAL has its drivers; a reference file has none.
    #[test]
    fn every_type_has_its_drivers() {
        assert!(EXTENSIONS.iter().all(|e| drivers(Path::new(&format!("a.{e}"))).is_ok()));
        assert!(drivers(Path::new("a.vrt")).is_err() && drivers(Path::new("a.tif")).is_err());
        // A geodatabase holding a table file that isn't a regular file isn't given to GDAL, whose
        // open would wait on a named pipe (#4585).
        let dir = tempfile::tempdir().unwrap();
        let gdb = dir.path().join("odd.gdb");
        std::fs::create_dir_all(gdb.join("a00000004.gdbtablx")).unwrap();
        let refused = drivers(&gdb).unwrap_err();
        assert_eq!(refused.to_string(), "its file a00000004.gdbtablx isn't a regular file");
        assert!(crate::filegdb::refuses(&refused));
        std::fs::remove_dir(gdb.join("a00000004.gdbtablx")).unwrap();
        assert!(drivers(&gdb).is_ok());
    }

    /// An ER Mapper header opens only its own data beside it: one linking to another file, or
    /// naming data elsewhere, is refused before GDAL runs (GDAL installed or not).
    #[test]
    fn er_mapper_provenance_includes_only_validated_companions() {
        let dir = tempfile::tempdir().unwrap();
        let header = |name: &str, lines: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, format!("DatasetHeader Begin\n{lines}\tDataType\t= Raster\nDatasetHeader End\n")).unwrap();
            p
        };
        let plain = header("plain.ers", "\tDataSetType\t= ERStorage\n\tDataFile\t= \"plain.dat\"\n");
        let captured = crate::provenance::Capture::start();
        std::fs::write(dir.path().join("plain.dat"), b"cells").unwrap();
        assert!(plain_ers(&plain).is_ok());
        assert!(captured.inputs().iter().any(|i| i.path == dir.path().join("plain.dat").display().to_string() && i.size == Some(5)));
        drop(captured);
        let linked = header("linked.ers", "\tDataSetType\t= ERStorage\n\tdatasettype = Translated\n");
        assert!(plain_ers(&linked).is_err_and(|e| e.to_string().contains("ERStorage")));
        // Only raw data passes, whatever follows the type's word.
        for kind in ["Translated ;", "Translated", "Other", "\"Translated\""] {
            let p = header("kind.ers", &format!("\tDataSetType\t= {kind}\n"));
            assert!(plain_ers(&p).is_err(), "{kind}");
        }
        let trailing = header("trailing.ers", "\tDataSetType\t= \"ERStorage\" ; raw\n");
        assert!(plain_ers(&trailing).is_ok());
        // Lines ended by carriage returns alone are lines to GDAL too.
        let cr = header("cr.ers", "\tVersion\t= \"6.0\"\r\tDataSetType\t= Translated\r");
        assert!(plain_ers(&cr).is_err());
        for far in ["../far.dat", "/tmp/far.dat", "C:\\far.dat", ".."] {
            let p = header("far.ers", &format!("\tDataFile\t= \"{far}\"\n"));
            assert!(plain_ers(&p).is_err_and(|e| e.to_string().contains("isn't beside it")), "{far}");
        }
        assert!(subdatasets(&linked).is_err_and(|e| e.to_string().contains("ERStorage")));
        // No type at all is raw data to GDAL (only `Translated` links), so it opens.
        let untyped = header("untyped.ers", "\tDataFile\t= \"untyped.dat\"\n");
        assert!(plain_ers(&untyped).is_ok());
        // A folder named like one isn't read as a header, nor a pipe (which would never finish).
        let folder = dir.path().join("folder.ers");
        std::fs::create_dir(&folder).unwrap();
        assert!(plain_ers(&folder).is_err());
        #[cfg(unix)]
        {
            let pipe = dir.path().join("pipe.ers");
            assert!(Command::new("mkfifo").arg(&pipe).status().is_ok_and(|s| s.success()));
            assert!(plain_ers(&pipe).is_err_and(|e| e.to_string().contains("not a file")));
        }
        // Not an ER Mapper header: nothing to check.
        assert!(plain_ers(Path::new("/nowhere/a.img")).is_ok());
    }

    /// A reusable conversion must not acquire new ER Mapper validation through logging.
    #[test]
    fn er_mapper_provenance_keeps_conversion_cache_hits_compatible() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        std::fs::write(dir.path().join("plain.dat"), b"cells").unwrap();
        for data in ["plain.dat", "../linked.dat"] {
            let src = dir.path().join("linked.ers");
            std::fs::write(&src, format!("DatasetHeader Begin\nDataSetType = Translated\nDataFile = \"{data}\"\nDatasetHeader End\n"))
                .unwrap();
            let (len, modified) = stamp(&src).unwrap();
            let key = format!("raster {CONVERSION}\n{}\nNone\nNone\n{len}\n{modified}", src.display());
            let tag = format!("{:016x}", fnv1a(key.as_bytes()));
            std::fs::write(cache.join(format!("{tag}.tif")), b"cached conversion").unwrap();
            std::fs::write(cache.join(format!("{tag}.rkey")), format!("{key}{FOUND}{{}}")).unwrap();
            for enabled in [false, true] {
                let capture = enabled.then(crate::provenance::Capture::start);
                assert!(convert_in(&cache, &src, None, None, None).is_ok());
                if let Some(capture) = capture {
                    let inputs = capture.inputs();
                    assert!(inputs.iter().any(|i| i.path == src.display().to_string()));
                    assert_eq!(inputs.iter().any(|i| i.path.ends_with("plain.dat")), data == "plain.dat");
                    assert!(!inputs.iter().any(|i| i.path.ends_with("linked.dat")));
                }
            }
        }
    }

    /// An ER Mapper header read for a cached conversion names its data file: the `DataFile`, or
    /// GDAL's default without one; a header that can't be read, or a data file elsewhere, leaves
    /// an incomplete mark on the header instead of a list that looks whole (#2639).
    #[test]
    fn er_mapper_provenance_names_the_default_cell_file_and_marks_what_it_cannot() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir(&cache).unwrap();
        std::fs::write(dir.path().join("plain"), b"cells").unwrap();
        // A cached conversion of `src`, so the header is read for the inputs alone.
        let cached = |src: &Path| {
            let (len, modified) = stamp(src).unwrap();
            let key = format!("raster {CONVERSION}\n{}\nNone\nNone\n{len}\n{modified}", src.display());
            let tag = format!("{:016x}", fnv1a(key.as_bytes()));
            std::fs::write(cache.join(format!("{tag}.tif")), b"cached conversion").unwrap();
            std::fs::write(cache.join(format!("{tag}.rkey")), format!("{key}{FOUND}{{}}")).unwrap();
            let capture = crate::provenance::Capture::start();
            assert!(convert_in(&cache, src, None, None, None).is_ok());
            capture.inputs()
        };
        let src = dir.path().join("plain.ers");
        let marks = |inputs: &[crate::provenance::Fingerprint]| inputs.iter().filter_map(|i| i.incomplete.clone()).collect::<Vec<_>>();
        // No `DataFile`: the header's name without `.ers`, and no mark.
        std::fs::write(&src, "DatasetHeader Begin\nDataSetType = ERStorage\nDatasetHeader End\n").unwrap();
        let inputs = cached(&src);
        assert!(inputs.iter().any(|i| i.path == dir.path().join("plain").display().to_string() && i.size == Some(5)), "{inputs:?}");
        assert!(marks(&inputs).is_empty(), "{inputs:?}");
        // A header larger than one is, never read: the header, marked.
        std::fs::write(&src, "x".repeat((MAX_ERS_HEADER + 1) as usize)).unwrap();
        let inputs = cached(&src);
        assert!(!inputs.iter().any(|i| i.path.ends_with("plain")), "{inputs:?}");
        let found = marks(&inputs);
        assert!(found.len() == 1 && found[0].contains("too large"), "{found:?}");
        // A data file elsewhere, and a linked dataset, are marked too.
        std::fs::write(&src, "DatasetHeader Begin\nDataSetType = Translated\nDataFile = \"../far.dat\"\nDatasetHeader End\n").unwrap();
        let found = marks(&cached(&src));
        assert!(found.iter().any(|m| m.contains("not beside it")) && found.iter().any(|m| m.contains("linked")), "{found:?}");
        // A data file that isn't there isn't named as read: the header is marked.
        std::fs::write(&src, "DatasetHeader Begin\nDataFile = \"gone.dat\"\nDatasetHeader End\n").unwrap();
        let inputs = cached(&src);
        assert!(!inputs.iter().any(|i| i.path.ends_with("gone.dat")), "{inputs:?}");
        assert!(marks(&inputs).iter().any(|m| m.contains("isn't there")), "{inputs:?}");
        // A header whose type and data file are its own: its data file, no mark.
        std::fs::write(&src, "DatasetHeader Begin\nDataSetType = ERStorage\nDataFile = \"plain\"\nDatasetHeader End\n").unwrap();
        let inputs = cached(&src);
        assert!(inputs.iter().any(|i| i.path.ends_with("plain")) && marks(&inputs).is_empty(), "{inputs:?}");
    }

    /// A VRT renamed `.img` isn't opened as a VRT, so the raster it names isn't read.
    #[test]
    fn a_renamed_vrt_isnt_read_when_gdal_is_installed() {
        if !test_runs().unwrap() {
            return;
        }
        let translate = program("gdal_translate").unwrap();
        let dir = tempfile::tempdir().unwrap();
        let asc = dir.path().join("private.asc");
        std::fs::write(&asc, "ncols 1\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\n7\n").unwrap();
        let tif = dir.path().join("private.tif");
        let made = Command::new(&translate).args(["-q", "-a_srs", "EPSG:4326"]).arg(&asc).arg(&tif).status();
        assert!(made.is_ok_and(|s| s.success()));
        let img = dir.path().join("audit.img");
        let vrt = format!(
            "<VRTDataset rasterXSize=\"1\" rasterYSize=\"1\"><SRS>EPSG:4326</SRS><GeoTransform>0,1,0,1,0,-1</GeoTransform>\
             <VRTRasterBand dataType=\"Byte\" band=\"1\"><SimpleSource><SourceFilename relativeToVRT=\"0\">{}</SourceFilename>\
             <SourceBand>1</SourceBand></SimpleSource></VRTRasterBand></VRTDataset>",
            tif.display()
        );
        std::fs::write(&img, vrt).unwrap();
        // Without its type's drivers, GDAL reads it.
        assert!(Command::new(program("gdalinfo").unwrap()).arg(&img).status().is_ok_and(|s| s.success()));
        // With them, it doesn't take it for an ERDAS Imagine file.
        let e = convert_in(&dir.path().join("cache"), &img, None, None, None).unwrap_err().to_string();
        assert!(e.contains("not recognized"), "{e}");
    }

    /// Runs only where GDAL is installed: a NetCDF file's variables.
    #[test]
    fn raster_conversion_provenance_excludes_cache_files_when_gdal_is_installed() {
        if !test_runs().unwrap() {
            return;
        }
        let translate = program("gdal_translate").unwrap();
        let dir = std::env::temp_dir().join(format!("rustgis-gdal-raster-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // An ERDAS Imagine file made from an ASCII grid.
        let asc = dir.join("g.asc");
        std::fs::write(
            &asc,
            "ncols 4\nnrows 3\nxllcorner 10\nyllcorner 40\ncellsize 0.5\nNODATA_value -9999\n1 2 3 4\n5 6 7 8\n9 10 11 12\n",
        )
        .unwrap();
        let img = dir.join("g.img");
        let ok = Command::new(&translate)
            .args(["-q", "-of", "HFA", "-a_srs", "EPSG:4326"])
            .arg(&asc)
            .arg(&img)
            .status()
            .is_ok_and(|s| s.success());
        assert!(ok, "gdal_translate couldn't make the ERDAS Imagine fixture");
        let cache = dir.join("cache");
        let captured = crate::provenance::Capture::start();
        let c = convert_in(&cache, &img, None, None, None).unwrap();
        assert!(c.subdataset.is_none() && c.others.is_empty());
        let r = crate::raster::read_converted(&img, &c).unwrap();
        assert_eq!((r.width, r.height), (4, 3));
        // The second time comes from the cache.
        let again = convert_in(&cache, &img, None, None, None).unwrap();
        assert_eq!(again.path, c.path);
        crate::raster::read_converted(&img, &again).unwrap();
        assert_eq!(captured.inputs().iter().map(|i| &i.path).collect::<Vec<_>>(), vec![&img.display().to_string()]);
        drop(captured);
        assert!(convert_in(&cache, &img, Some("x"), None, None).is_err(), "no subdatasets");
        assert!(convert_in(&cache, &img, None, Some("-of"), None).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn filegdb_translate_arguments_and_drivers() {
        assert_eq!(drivers(Path::new("/d/int8.gdb")).unwrap(), &["OpenFileGDB"]);
        assert_eq!(drivers(Path::new("/d/int8.gdb/")).unwrap(), &["OpenFileGDB"]);
        assert!(!is_gdal_raster_name("/d/int8.gdb"), ".gdb routes through add_geodatabase, not pure raster");

        let sub = gdb_subdataset(Path::new("/d/int8.gdb"), "int8").unwrap();
        assert_eq!(sub, "OpenFileGDB:\"/d/int8.gdb\":int8");
        assert_eq!(subdataset_file(&sub), Some("/d/int8.gdb"));
        assert_eq!(short_name(&sub), "int8");

        // Trailing separator is stripped before quoting.
        assert_eq!(gdb_subdataset(Path::new("/d/int8.gdb/"), "int8").unwrap(), "OpenFileGDB:\"/d/int8.gdb\":int8");

        // Hostile paths or names containing quotes, colons or control characters are refused.
        assert!(gdb_subdataset(Path::new("/d/bad\"path.gdb"), "int8").is_err());
        assert!(gdb_subdataset(Path::new("/d/int8.gdb"), "bad:name").is_err());
        assert!(gdb_subdataset(Path::new("/d/int8.gdb"), "bad\"name").is_err());
        assert!(gdb_subdataset(Path::new("/d/int8.gdb"), "").is_err());

        let cmd = translate_command(
            PathBuf::from("gdal_translate"),
            drivers(Path::new("/d/int8.gdb")).unwrap(),
            std::ffi::OsStr::new(&sub),
            Path::new("/cache/out.tif"),
            None,
        );
        let args: Vec<&str> = cmd.get_args().map(|a| a.to_str().unwrap()).collect();
        assert_eq!(args[0], "-if");
        assert_eq!(args[1], "OpenFileGDB");
        assert!(args.contains(&"COG"), "{args:?}");
        assert_eq!(args[args.len() - 2], "OpenFileGDB:\"/d/int8.gdb\":int8");
        assert_eq!(args[args.len() - 1], "/cache/out.tif");

        let with_crs = translate_command(
            PathBuf::from("gdal_translate"),
            drivers(Path::new("/d/int8.gdb")).unwrap(),
            std::ffi::OsStr::new(&sub),
            Path::new("/cache/out.tif"),
            Some("EPSG:26711"),
        );
        let args: Vec<&str> = with_crs.get_args().map(|a| a.to_str().unwrap()).collect();
        assert!(args.windows(2).any(|w| w == ["-a_srs", "EPSG:26711"]), "{args:?}");
    }

    #[test]
    fn filegdb_version_gate() {
        // 3.6 and older are refused, naming the version found.
        let found = check_filegdb_version_text("GDAL 3.6.4, released 2023/04/17\n").unwrap_err();
        assert_eq!(found, "GDAL 3.6.4, released 2023/04/17");
        let msg = filegdb_unavailable_message("int8", &FileGdbStatus::TooOld(found)).unwrap();
        assert_eq!(
            msg,
            "int8 is a raster dataset; reading rasters in a File Geodatabase needs GDAL 3.7 or later (gdal_translate and gdalinfo) (found: GDAL 3.6.4, released 2023/04/17)"
        );
        assert!(check_filegdb_version_text("GDAL 3.0.0, released 2019/05/05").is_err());
        assert_eq!(check_filegdb_version_text("").unwrap_err(), "no version");
        assert_eq!(check_filegdb_version_text("not a version").unwrap_err(), "not a version");

        // 3.7 and later are accepted.
        for good in [
            "GDAL 3.7.0, released 2023/05/02",
            "GDAL 3.7.1, released 2023/07/06",
            "GDAL 3.13.3, released 2025/11/01",
            "GDAL 4.0.0, released 2026/01/01",
        ] {
            assert_eq!(check_filegdb_version_text(good), Ok(()), "{good}");
        }
        assert!(filegdb_unavailable_message("int8", &FileGdbStatus::Ready).is_none());

        // Missing GDAL wording and no-programs wording.
        assert_eq!(
            filegdb_unavailable_message("int8", &FileGdbStatus::Missing).unwrap(),
            "int8 is a raster dataset; reading rasters in a File Geodatabase needs GDAL 3.7 or later (gdal_translate and gdalinfo)"
        );
        let phone = filegdb_unavailable_message("int8", &FileGdbStatus::NoPrograms("a phone")).unwrap();
        assert!(phone.contains("a phone can't run") && !phone.contains("gdal_translate") && !phone.contains("gdalinfo"), "{phone}");

        // Non-zero exit is its own error, not TooOld, even when a 3.7+ version was printed.
        let err = check_filegdb_version_output(false, "GDAL 3.8.5, released 2024/04/02\n", "missing libproj.so\nsecond line\n")
            .unwrap_err()
            .to_string();
        assert_eq!(err, "gdalinfo --version failed: missing libproj.so");
        let err_stdout = check_filegdb_version_output(false, "GDAL 3.8.5, released 2024/04/02\n", "").unwrap_err().to_string();
        assert_eq!(err_stdout, "gdalinfo --version failed: GDAL 3.8.5, released 2024/04/02");
        let err_empty = check_filegdb_version_output(false, "", "").unwrap_err().to_string();
        assert_eq!(err_empty, "gdalinfo --version failed: non-zero exit");
        assert_eq!(check_filegdb_version_output(true, "GDAL 3.8.5, released 2024/04/02\n", "").unwrap(), FileGdbStatus::Ready);
        assert_eq!(
            check_filegdb_version_output(true, "GDAL 3.6.4, released 2023/04/17\n", "").unwrap(),
            FileGdbStatus::TooOld("GDAL 3.6.4, released 2023/04/17".into())
        );

        // Unreadable mtime propagates an error instead of collapsing to 0.
        let mtime_err = format_mtime(Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "no mtime")));
        assert!(mtime_err.is_err());
        let after_epoch = format_mtime(Ok(std::time::UNIX_EPOCH + std::time::Duration::from_secs(5))).unwrap();
        let before_epoch = format_mtime(Ok(std::time::UNIX_EPOCH - std::time::Duration::from_secs(5))).unwrap();
        assert_ne!(after_epoch, before_epoch);
        assert_ne!(after_epoch, "0");
        assert_ne!(before_epoch, "0");
    }

    #[test]
    fn filegdb_convert_in_accepts_gdb_folder_and_cache_key_tracks_fras_files() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("cache");
        std::fs::create_dir(&cache).unwrap();

        // Non-.gdb folders are still refused with "not a file".
        let folder_img = dir.path().join("folder.img");
        std::fs::create_dir(&folder_img).unwrap();
        let err = convert_in(&cache, &folder_img, None, None, None).unwrap_err().to_string();
        assert!(err.contains("not a file"), "{err}");

        // A valid .gdb folder is accepted by convert_in (cache hit works without GDAL,
        // and cache miss reaches the GDAL check rather than failing with "not a file").
        let gdb = dir.path().join("mixed.gdb");
        crate::filegdb::tests::write_mixed_raster_fixture(&gdb);
        let full = local_source(&gdb, true).unwrap();
        let rf = crate::filegdb::raster_files(&full, Some("int8")).unwrap();
        assert_eq!(rf.name, "int8");

        let stamp1 = gdb_cache_stamp(&full, &rf.files).unwrap();
        let key1 = gdb_cache_key(&full, &rf.name, None, &stamp1);

        // Changing an unrelated table (`Roads` = row 2, `fras_bnd_dem` = row 9, `fras_notes` = row 10)
        // must NOT change `int8`'s cache key.
        for unrelated in ["a00000002.gdbtable", "a00000009.gdbtable", "a0000000a.gdbtable"] {
            let p = full.join(unrelated);
            let mut bytes = std::fs::read(&p).unwrap();
            bytes.extend_from_slice(b"extra");
            std::fs::write(&p, bytes).unwrap();
        }
        let stamp_after_unrelated = gdb_cache_stamp(&full, &rf.files).unwrap();
        let key_after_unrelated = gdb_cache_key(&full, &rf.name, None, &stamp_after_unrelated);
        assert_eq!(key1, key_after_unrelated, "unrelated table edit changed int8's cache key");

        // Pre-populate a cached GeoTIFF for `int8` to verify convert_in accepts the `.gdb` folder,
        // hits the cache, and `read_converted` names the layer `"int8"` (not `"mixed int8"`).
        let tag = format!("{:016x}", fnv1a(key1.as_bytes()));
        let tif_path = cache.join(format!("{tag}.tif"));
        let key_path = cache.join(format!("{tag}.rkey"));
        let sample = crate::raster::Raster::new(
            "sample",
            2,
            2,
            vec![vec![1.0, 2.0, 3.0, 4.0]],
            crate::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 },
            crate::raster::Crs::LonLat,
            None,
            crate::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let tif_bytes = crate::raster::geotiff::write(&sample, 0).unwrap();
        std::fs::write(&tif_path, &tif_bytes).unwrap();
        std::fs::write(&key_path, format!("{key1}{FOUND}{{\"subdataset\":\"int8\",\"others\":[],\"assumedLonLat\":false}}")).unwrap();

        let converted = convert_in(&cache, &gdb, Some("INT8"), None, None).unwrap();
        assert_eq!(converted.path, tif_path);
        assert_eq!(converted.subdataset.as_deref(), Some("int8"));
        assert!(converted.others.is_empty());
        let read = crate::raster::read_converted(&gdb, &converted).unwrap();
        assert_eq!(read.name, "int8");
        assert_eq!((read.width, read.height), (2, 2));
        assert!(read.lost.texts().all(|t| !t.contains("more variables")), "{:?}", read.lost);

        // Without `"layer"`, convert_in picks the first raster and reports the other rasters in
        // `others` so `read_converted` notes them.
        let unpicked = convert_in(&cache, &gdb, None, None, None).unwrap();
        assert_eq!(unpicked.path, tif_path);
        assert_eq!(unpicked.subdataset.as_deref(), Some("int8"));
        assert_eq!(unpicked.others, vec!["dem"]);
        let read_unpicked = crate::raster::read_converted(&gdb, &unpicked).unwrap();
        assert!(
            read_unpicked.lost.texts().any(|t| t == "it has 1 more variables (dem): add one with \"layer\""),
            "{:?}",
            read_unpicked.lost
        );

        // Changing one of `int8`'s own `fras_*` storage files (`fras_blk_int8` = row 6) MUST change
        // the cache key and miss the cache.
        let fras_blk = full.join("a00000006.gdbtable");
        let mut blk_bytes = std::fs::read(&fras_blk).unwrap();
        blk_bytes.extend_from_slice(b"rewritten-blocks");
        std::fs::write(&fras_blk, blk_bytes).unwrap();
        let stamp_after_fras = gdb_cache_stamp(&full, &rf.files).unwrap();
        let key_after_fras = gdb_cache_key(&full, &rf.name, None, &stamp_after_fras);
        assert_ne!(key1, key_after_fras, "editing fras_blk_int8 must change the cache key");

        // Changing a `fras_*` `.gdbtablx` file (`fras_ras_int8` = row 4) also changes the key.
        let fras_ras_x = full.join("a00000004.gdbtablx");
        let mut ras_x_bytes = std::fs::read(&fras_ras_x).unwrap();
        ras_x_bytes.extend_from_slice(b"idx");
        std::fs::write(&fras_ras_x, ras_x_bytes).unwrap();
        let stamp_after_tablx = gdb_cache_stamp(&full, &rf.files).unwrap();
        let key_after_tablx = gdb_cache_key(&full, &rf.name, None, &stamp_after_tablx);
        assert_ne!(key_after_fras, key_after_tablx, "editing fras_ras_int8.gdbtablx must change the cache key");

        // On cache miss without GDAL 3.7+, convert_in accepts the `.gdb` folder and reports the
        // GDAL 3.7+ message (never "not a file").
        let status = filegdb_status().unwrap();
        if status != FileGdbStatus::Ready {
            let err = convert_in(&cache, &gdb, Some("int8"), None, None).unwrap_err().to_string();
            assert_eq!(err, filegdb_unavailable_message("int8", &status).unwrap());
            assert!(!err.contains("not a file"), "{err}");
        }
    }
}
