//! Rasters: bands of numbers on a georeferenced grid (elevation, imagery, classified land cover).
//!
//! Pixels are held as `f32` per band: whole numbers are exact up to ±16,777,216 and decimals to
//! about 7 significant digits. Readers count the values that change on the way in
//! ([`Raster::rounded`]). Readers never panic on malformed input and refuse rasters
//! larger than [`max_samples`]; cloud-optimised GeoTIFFs fall back to their largest overview that
//! fits.

pub mod aig;
pub mod ascii;
pub mod cog;
pub mod cogwrite;
pub mod crs;
pub mod crs_search;
mod decoded;
mod deflate;
pub mod dted;
#[cfg(not(target_arch = "wasm32"))]
mod file_revision;
#[cfg(not(target_arch = "wasm32"))]
pub use file_revision::FileRevision;
#[cfg(not(target_arch = "wasm32"))]
pub mod gdal;
pub mod geotiff;
#[cfg(not(target_arch = "wasm32"))]
pub mod gpkg;
pub mod grads;
pub mod grib;
pub mod hdf4;
pub mod heights;
pub mod hgt;
mod image_grid;
mod lerc;
mod lzw;
mod mask;
#[cfg(not(target_arch = "wasm32"))]
pub mod mosaic;
pub mod pam;
#[cfg(feature = "pdf")]
pub mod pdf;
pub mod planetary;
#[cfg(test)]
#[cfg(not(target_arch = "wasm32"))]
mod read_by_gdal;
pub mod reproject;
pub mod texture;
mod turn;
pub mod wkt;
pub mod world;
pub mod zarr;

use std::path::Path;
use std::sync::Arc;

pub use cogwrite::{ExportOptions, ExportSummary, PixelType};
pub use crs::{Crs, Transformer};
use image::metadata::Orientation;
pub use image_grid::ImageGrid;
pub use reproject::Reprojection;
use rustgis_geom::{Coord, Extent};
use serde::{Deserialize, Serialize};

use crate::{DataError, Result};

/// Room for a band of `w × h` samples of `T`, empty: a band the machine can't hold is an error
/// saying so, instead of ending the program (#1291). (In the browser and on Windows the check is
/// reliable; Linux may promise memory it can't give later.)
pub fn grid<T>(w: usize, h: usize) -> Result<Vec<T>> {
    room(w.checked_mul(h).ok_or_else(|| no_memory(w, h))?, w, h)
}

/// A `w × h` band filled with `fill` ([`grid`]).
pub fn filled<T: Clone>(w: usize, h: usize, fill: T) -> Result<Vec<T>> {
    let mut v = grid(w, h)?;
    v.resize(w * h, fill);
    Ok(v)
}

/// A `w × h` band of `values`, its memory reserved first ([`grid`]). More than `w × h` values are
/// an error, not cut off.
pub fn collected<T>(w: usize, h: usize, values: impl IntoIterator<Item = T>) -> Result<Vec<T>> {
    let mut v = grid(w, h)?;
    let mut values = values.into_iter();
    v.extend(values.by_ref().take(w * h));
    if values.next().is_some() {
        return Err(DataError::Format(format!("more values than a {w} × {h} raster holds")));
    }
    Ok(v)
}

/// Room for `n` samples of a `w × h` band (fewer than all of them, when fewer can come).
pub fn room<T>(n: usize, w: usize, h: usize) -> Result<Vec<T>> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| no_memory(w, h))?;
    Ok(v)
}

fn no_memory(w: usize, h: usize) -> DataError {
    DataError::Format(format!("not enough memory for a {w} × {h} raster"))
}

/// Most samples (pixels × bands) held in memory in the browser, whose memory is much tighter: 32
/// million. The parts of a GeoTIFF the web app saves are read with it anywhere, so that the same
/// overview is chosen.
pub const BROWSER_SAMPLES: usize = 32_000_000;

/// The most points a profile reads along its path: a raster profile in `rustgis-analysis` and a
/// layout's section profile in `rustgis-map` (the `profile.*` commands) both take this one.
pub const MAX_PROFILE_SAMPLES: usize = 10_000;
/// The fewest samples [`max_samples`] allows: 120 million (480 MB) on the desktop, and
/// [`BROWSER_SAMPLES`] (its limit) in the browser. A phone takes the browser's ([`samples_floor`]).
#[cfg(not(target_arch = "wasm32"))]
pub const SAMPLES_FLOOR: usize = 120_000_000;
#[cfg(target_arch = "wasm32")]
pub const SAMPLES_FLOOR: usize = BROWSER_SAMPLES;
/// The most [`max_samples`] allows, however much memory the computer has: a billion (4 GB).
pub const SAMPLES_CEILING: usize = 1_000_000_000;

/// The fewest samples [`max_samples`] allows here: [`SAMPLES_FLOOR`], or on a phone
/// ([`crate::memory::on_phone`]) the browser's [`BROWSER_SAMPLES`].
pub fn samples_floor() -> usize {
    if crate::memory::on_phone() { BROWSER_SAMPLES } else { SAMPLES_FLOOR }
}

/// Most samples (pixels × bands) held in memory: on the desktop, as many as a quarter of the
/// computer's memory holds at 8 bytes each (a sample takes 4, and reading briefly needs about
/// twice that), from [`samples_floor`] up to [`SAMPLES_CEILING`] (#1291 step 2, #1318).
/// Less once RustGIS holds more than half the memory, never below the floor ([`crate::memory::planned`], #2431).
pub fn max_samples() -> usize {
    crate::memory::planned(samples_floor(), SAMPLES_CEILING, 8)
}

// Shared by the elevation readers ([`hgt`], [`dted`]) and pictures read at a step.

/// The transform of a grid of posts (samples on grid lines) whose south-west post is at
/// (`west`, `south`), `cols` × `rows` of them `dx` and `dy` degrees apart, read every `step`-th
/// post from the north-west one: each post kept becomes a cell centered on it, `step` posts wide,
/// so the grid's edges lie half a cell beyond the outer posts kept. (At `step` 1, half a post's
/// spacing beyond the outer posts.)
fn post_transform(west: f64, south: f64, rows: usize, dx: f64, dy: f64, step: usize) -> GeoTransform {
    let north = south + (rows.saturating_sub(1)) as f64 * dy;
    let k = step.max(1) as f64;
    let (cell_x, cell_y) = (dx * k, dy * k);
    GeoTransform { origin_x: west - cell_x / 2.0, origin_y: north + cell_y / 2.0, pixel_width: cell_x, pixel_height: -cell_y }
}

/// The step at which a `w` × `h` grid fits in `max` samples: 1, or the smallest power of two
/// whose every-`step`-th sample does ([`read_scan`] reduces pictures with it too). `None`
/// when none does, up to a step of 2^20.
fn step_within(w: usize, h: usize, max: usize) -> Option<usize> {
    let mut k = 1usize;
    while w.div_ceil(k).saturating_mul(h.div_ceil(k)) > max {
        k = k.checked_mul(2)?;
        if k > 1 << 20 {
            return None;
        }
    }
    Some(k)
}

/// What a tile says of its heights' vertical reference, once a layer (a raster's `lost`): the
/// layer's coordinate system is horizontal only, so this is where it is said.
fn vertical_note(surface: &str) -> String {
    format!(
        "heights are meters above {surface}, not the WGS 84 ellipsoid; the layer's coordinate system doesn't carry a vertical datum, so compare it with ellipsoidal heights (GPS, many lidar files) only after a geoid correction"
    )
}

/// What reading a grid's no-data posts says: `None` when there are none.
fn void_note(voids: u64, total: u64, value: i16) -> Option<String> {
    match voids {
        0 => None,
        1 => Some(format!("1 of its {total} heights is a void ({value}), read as no data")),
        n => Some(format!("{n} of its {total} heights are voids ({value}), read as no data")),
    }
}

/// Largest ASCII grid file read (1 GiB).
pub const MAX_ASCII_BYTES: u64 = 1 << 30;
/// File extensions read as rasters. SRTM height tiles (`.hgt`) and DTED (`.dt0`–`.dt2`) are
/// read natively ([`hgt`], [`dted`]), on the desktop and in the browser: the last four are
/// [`ELEVATION_EXTENSIONS`] (a test holds them to it). A GrADS descriptor (`.ctl`, [`grads`]) is
/// read by its path only, as it names a data file beside it.
pub const READ_EXTENSIONS: &[&str] =
    &["tif", "tiff", "asc", "png", "jpg", "jpeg", "grb", "grib", "grb2", "grib2", "ctl", "hgt", "dt0", "dt1", "dt2"];
/// The extensions of the elevation files read natively: SRTM height tiles and DTED levels 0–2.
pub const ELEVATION_EXTENSIONS: [&str; 4] = ["hgt", "dt0", "dt1", "dt2"];

/// Whether a file name is an SRTM height tile's or a DTED file's ([`ELEVATION_EXTENSIONS`]).
pub fn is_elevation_name(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    ELEVATION_EXTENSIONS.contains(&ext.as_str())
}

/// Whether a file name is a raster this module reads: a PDF's page too (refused with
/// [`PDF_ELSEWHERE`] where [`PDF_PAGES`] is false).
pub fn is_raster_name(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    READ_EXTENSIONS.contains(&ext.as_str()) || ext == "pdf"
}

/// Raster file types read through GDAL on the desktop. Kept target-independent so both desktop
/// and browser builds recognize these extensions (for example, refusing GrADS `"ctl"` on `.nc`
/// or `.hdf` files). (Not `.vrt`, which can point GDAL at any file on the machine, nor `.xyz`,
/// more often a point cloud than a grid.)
pub const GDAL_RASTER_EXTENSIONS: &[&str] = &[
    "jp2", "j2k", "img", "dem", "nc", "nc4", "hdf", "hdf5", "h5", "he5", "bil", "bsq", "bip", "envi", "grd", "rst", "sdat", "kea", "ers",
    "ntf", "nitf", "ecw", "sid", "gsb", "bt", "rsw",
];

/// Whether a file name is a raster read through GDAL ([`GDAL_RASTER_EXTENSIONS`]).
pub fn is_gdal_raster_name(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    GDAL_RASTER_EXTENSIONS.contains(&ext.as_str())
}

/// Why GeoPackage raster tables aren't read in the browser build.
pub const GPKG_RASTER_DESKTOP_ONLY: &str = "raster tables in a GeoPackage are read on the desktop";

/// Whether a file name is a GeoPackage's (`.gpkg`).
pub fn is_gpkg_name(name: &str) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("gpkg"))
}

/// Whether a file name is a PDF's (`.pdf`): its pages are read as rasters ([`PDF_PAGES`]).
pub fn is_pdf_name(name: &str) -> bool {
    Path::new(name).extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("pdf"))
}

/// Whether this build reads PDF pages (the `pdf` feature, #2336).
pub const PDF_PAGES: bool = cfg!(feature = "pdf");

/// What a PDF layer's subdataset puts between its page and its PDF layer's name ("1#Mapa / Rios");
/// nothing follows it for the content in no layer (#3442).
pub const PDF_LAYER_MARK: char = '#';
/// The name of the layer holding what a PDF page draws whatever its PDF layers.
pub const PDF_OUTSIDE: &str = "Not in a PDF layer";

/// One of a PDF page's layers (optional content groups, #3442), drawn alone.
pub struct PdfLayer {
    /// Its group's name, after the names of those it is nested in ("Mapa / Rios").
    pub name: String,
    /// Whether the PDF shows it when opened.
    pub visible: bool,
    /// The page and layer that read it again, as a PDF's subdataset ("1#Mapa / Rios").
    pub subdataset: String,
    /// Its drawing: red, green, blue and alpha, transparent where it has nothing.
    pub raster: Raster,
}

/// A PDF page's layers, the top first, and what is said of them all.
#[derive(Default)]
pub struct PdfLayers {
    pub layers: Vec<PdfLayer>,
    pub lost: crate::loss::Notes,
    /// The page as one picture, drawn from the same read of the file, when it has no layers or
    /// none could be drawn.
    pub picture: Option<Raster>,
}

/// Page `page` of the PDF at `path` as its PDF layers, placed by its coordinates: none when it
/// has none, and in a build without the `pdf` feature, where it isn't read as a picture either.
pub fn read_pdf_layers(path: &Path, page: Option<&str>) -> Result<PdfLayers> {
    #[cfg(feature = "pdf")]
    return pdf::read_layers_file(path, page);
    #[cfg(not(feature = "pdf"))]
    {
        let _ = (path, page);
        Ok(PdfLayers::default())
    }
}

/// [`read_pdf_layers`] for a PDF's contents (an upload, a download) named `file_name`, shared
/// with the layers read from them.
pub fn read_shared_pdf_layers(file_name: &str, bytes: std::sync::Arc<Vec<u8>>, page: Option<&str>) -> Result<PdfLayers> {
    #[cfg(feature = "pdf")]
    {
        let name = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
        pdf::read_layers(name, bytes, page, true)
    }
    #[cfg(not(feature = "pdf"))]
    {
        let _ = (file_name, bytes, page);
        Ok(PdfLayers::default())
    }
}

/// Why a PDF isn't read in a build without the `pdf` feature (the browser, phones).
pub const PDF_ELSEWHERE: &str = "PDFs are read in the desktop app, the command line and Python, not here: open it there";

/// Reads page `page` of a PDF file (its number; the first when `None`), placed by its coordinates
/// when `place` (a scan otherwise), or says it isn't read here.
fn read_pdf_page(path: &Path, page: Option<&str>, place: bool) -> Result<Raster> {
    #[cfg(feature = "pdf")]
    return pdf::read_file(path, page, place);
    #[cfg(not(feature = "pdf"))]
    {
        let _ = (path, page, place);
        Err(DataError::Unsupported(PDF_ELSEWHERE.into()))
    }
}

/// Whether a file name is JPEG 2000's (`.jp2`, `.j2k`): read through GDAL on the desktop, from a
/// download too (`gdal::convert_jpeg2000`).
pub fn is_jpeg2000_name(name: &str) -> bool {
    let ext = Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    matches!(ext.as_str(), "jp2" | "j2k")
}

/// The extension of JPEG 2000 contents, from their first bytes: `jp2` for a JP2 file's signature
/// box, `j2k` for a bare codestream's first markers (SOC, SIZ). `None` for anything else. The
/// bytes alone decide, so a download without a file name can be told apart on every platform.
pub fn jpeg2000_extension(bytes: &[u8]) -> Option<&'static str> {
    if bytes.starts_with(b"\0\0\0\x0cjP  \r\n\x87\n") {
        Some("jp2")
    } else if bytes.starts_with(&[0xff, 0x4f, 0xff, 0x51]) {
        Some("j2k")
    } else {
        None
    }
}

/// Maps pixel (column, row) corners to coordinates: north-up grids only.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct GeoTransform {
    /// Top-left corner of the top-left pixel.
    pub origin_x: f64,
    pub origin_y: f64,
    /// Pixel size; `pixel_height` is negative for north-up rasters.
    pub pixel_width: f64,
    pub pixel_height: f64,
}

impl GeoTransform {
    /// Coordinates of a pixel position (corners at whole numbers, centres at +0.5).
    pub fn to_world(&self, col: f64, row: f64) -> Coord {
        Coord::new(self.origin_x + col * self.pixel_width, self.origin_y + row * self.pixel_height)
    }
    /// Pixel position of coordinates.
    pub fn to_pixel(&self, c: Coord) -> (f64, f64) {
        ((c.x - self.origin_x) / self.pixel_width, (c.y - self.origin_y) / self.pixel_height)
    }
    pub fn is_valid(&self) -> bool {
        [self.origin_x, self.origin_y, self.pixel_width, self.pixel_height].iter().all(|v| v.is_finite())
            && self.pixel_width != 0.0
            && self.pixel_height != 0.0
    }
}

/// Bins in [`BandStats::histogram`].
pub const HISTOGRAM_BINS: usize = 256;

/// Summary statistics of one band's valid pixels.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct BandStats {
    pub count: usize,
    pub min: f64,
    pub max: f64,
    pub mean: f64,
    pub std_dev: f64,
    /// Pixel counts in [`HISTOGRAM_BINS`] equal bins from `min` to `max`.
    pub histogram: Vec<u64>,
    /// The distinct values, when the band holds whole numbers and has at most 256 of them.
    pub categories: Option<Vec<f64>>,
    /// The cells that hold no value (no data, or not a finite number), see-through or not: what an
    /// elevation model's holes are to its texture (#3146), which takes no notice of an alpha band.
    /// A see-through cell that holds a value isn't one. Worked out with the rest, not saved.
    pub no_value: usize,
}

impl BandStats {
    /// Statistics of the finite values in `data`.
    pub fn from_values(data: &[f32]) -> BandStats {
        BandStats::compute_with(data, |_, v| v.is_finite(), |_| false, None)
    }

    /// Statistics of a raster's band `data`: the values `valid` takes, less, for a colour band of
    /// a raster with alpha, the cells its alpha band (`alpha`) draws see-through ([`see_through`],
    /// an alpha of `opaque` being opaque). `stored` is the band's whole statistics, for a reduced
    /// overview ([`BandStats::compute_with`]); GDAL counts see-through cells in all but 8-bit
    /// images, so a band with `alpha` doesn't take them.
    fn of_band(
        data: &[f32],
        valid: impl Fn(f32) -> bool + Sync,
        alpha: Option<&[f32]>,
        opaque: f32,
        stored: Option<pam::Stats>,
    ) -> BandStats {
        match alpha {
            Some(alpha) => {
                let see = |i: usize| alpha.get(i).is_none_or(|&a| see_through(a, valid(a), opaque));
                // A see-through cell is left out of the rest; it is a hole only when it holds no value.
                let hidden = |i: usize| see(i) && data.get(i).is_some_and(|v| valid(*v));
                BandStats::compute_with(data, |i, v| valid(v) && !see(i), hidden, None)
            }
            None => BandStats::compute_with(data, |_, v| valid(v), |_| false, stored),
        }
    }

    /// Statistics of the values of `data` that `valid` takes (given each one's place in `data` and
    /// its value), taking the range, mean and spread from `stored` (statistics of the whole band,
    /// when `data` is a reduced overview of it).
    fn compute_with(
        data: &[f32],
        valid: impl Fn(usize, f32) -> bool + Sync,
        hidden: impl Fn(usize) -> bool + Sync,
        stored: Option<pam::Stats>,
    ) -> BandStats {
        BandStats::compute_on(data, valid, hidden, stored, threads_for(data.len()))
    }

    /// [`BandStats::compute_with`] on `threads` threads. On one, one pass makes the count, range,
    /// sums and whether every value is whole, and a second the histogram and distinct values. On
    /// several, the sums are made on this thread, in the band's order, so the mean and spread are
    /// the same to the bit; what doesn't depend on the order is counted on the others
    /// ([`on_runs`]), the range while this thread sums. The range keeps the first of equal values
    /// (−0 or 0) in the band's order either way.
    fn compute_on(
        data: &[f32],
        valid: impl Fn(usize, f32) -> bool + Sync,
        hidden: impl Fn(usize) -> bool + Sync,
        stored: Option<pam::Stats>,
        threads: usize,
    ) -> BandStats {
        // A run of `data` from `start`, and its cells with no value that `hidden` doesn't hide.
        let ranged = |start: usize, run: &[f32], sum: bool| {
            let (mut n, mut min, mut max, mut whole, mut sums) = (0usize, f64::INFINITY, f64::NEG_INFINITY, true, (0.0f64, 0.0f64));
            let mut holes = 0usize;
            for (j, &v) in run.iter().enumerate() {
                if !valid(start + j, v) {
                    holes += usize::from(!hidden(start + j));
                    continue;
                }
                let x = v as f64;
                n += 1;
                (min, max) = (lower(min, x), higher(max, x));
                whole &= is_whole(x);
                if sum {
                    sums = (sums.0 + x, sums.1 + x * x);
                }
            }
            ((n, min, max, whole, sums), holes)
        };
        let ((n, mut min, mut max, whole, (sum, sum2)), no_value) = if threads <= 1 {
            ranged(0, data, true)
        } else {
            let sums = || {
                let (mut s, mut s2) = (0.0f64, 0.0f64);
                for (j, &v) in data.iter().enumerate() {
                    if valid(j, v) {
                        let x = v as f64;
                        s += x;
                        s2 += x * x;
                    }
                }
                (s, s2)
            };
            let (runs, sums) = on_runs_beside(data, threads, sums, |start, run| ranged(start, run, false));
            let (mut all, mut holes) = ((0usize, f64::INFINITY, f64::NEG_INFINITY, true, sums), 0usize);
            for ((rn, rmin, rmax, rwhole, _), rholes) in runs {
                all = (all.0 + rn, lower(all.1, rmin), higher(all.2, rmax), all.3 && rwhole, all.4);
                holes += rholes;
            }
            (all, holes)
        };
        if n == 0 {
            return BandStats { no_value, ..BandStats::default() };
        }
        let (own_min, own_max) = (min, max);
        let raw_mean = sum / n as f64;
        let mut mean = raw_mean;
        let mut std_dev = (sum2 / n as f64 - mean * mean).max(0.0).sqrt();
        if let Some(s) = stored {
            (min, max) = (min.min(s.min), max.max(s.max));
            mean = s.mean.unwrap_or(mean);
            std_dev = s.std_dev.unwrap_or(std_dev);
        }
        let span = max - min;
        // Whole numbers within 16 bits are tracked in a bit set (fast for byte imagery); others in
        // a small set that gives up past 256 values.
        let small_ints = whole && min >= 0.0 && max <= 65_535.0;
        let k = (HISTOGRAM_BINS as f64 - 1.0) / if span > 0.0 { span } else { 1.0 };
        // A uniform band needs no pass over its values: every one falls in the same bin, and is
        // its only category. Its own mean (not a stored one) says whether the values summed.
        if own_min == own_max && raw_mean.is_finite() {
            let mut histogram = vec![0u64; HISTOGRAM_BINS];
            let bin = round_positive((own_min - min) * k) as usize;
            if let Some(h) = histogram.get_mut(bin.min(HISTOGRAM_BINS - 1)) {
                *h = n as u64;
            }
            let categories = whole.then(|| vec![(own_min as i64) as f64]);
            return BandStats { count: n, min, max, mean, std_dev, histogram, categories, no_value };
        }
        let b = Binning { min, k, small_ints, whole };
        let mut runs = on_runs(data, threads, |start, run| Tally::run(start, run, &valid, b)).into_iter();
        let mut tally = runs.next().unwrap_or_else(|| Tally::run(0, &[], &valid, b));
        for t in runs {
            tally.histogram.iter_mut().zip(&t.histogram).for_each(|(a, b)| *a += b);
            tally.bits.iter_mut().zip(&t.bits).for_each(|(a, b)| *a |= b);
            tally.track &= t.track;
            if tally.track {
                tally.distinct.extend(t.distinct);
                tally.track = tally.distinct.len() <= 256;
            }
        }
        let Tally { histogram, bits, distinct, track } = tally;
        let categories = if small_ints {
            let n: u32 = bits.iter().map(|w| w.count_ones()).sum();
            (n <= 256).then(|| {
                bits.iter()
                    .enumerate()
                    .flat_map(|(wi, w)| (0..64).filter(move |b| w & (1 << b) != 0).map(move |b| (wi * 64 + b) as f64))
                    .collect()
            })
        } else {
            track.then(|| distinct.into_iter().map(|v| v as f64).collect())
        };
        BandStats { count: n, min, max, mean, std_dev, histogram, categories, no_value }
    }

    /// Statistics of a band of whole numbers from 0 to 255, from how many of its cells hold each
    /// (`counts`, by value), leaving out `nodata`: the same, to the bit, as [`Raster::new`] makes
    /// by reading the cells, for a caller that counted them as it made them. The sums of whole
    /// numbers are exact in `f64` as long as they stay below 2⁵³, so a pass over the cells in any
    /// order makes the same mean and spread; `None` past that (some 1.4 × 10¹¹ cells), or past
    /// what a count of cells holds here (`usize`, 32 bits in the browser).
    pub fn of_byte_counts(counts: &[u64; 256], nodata: Option<u8>) -> Option<BandStats> {
        let kept = || counts.iter().enumerate().filter(|&(v, &c)| c > 0 && nodata != Some(v as u8)).map(|(v, &c)| (v as u64, c));
        let n: u64 = kept().map(|(_, c)| c).sum();
        let no_value = usize::try_from(nodata.and_then(|d| counts.get(usize::from(d))).copied().unwrap_or(0)).ok()?;
        if n == 0 {
            return Some(BandStats { no_value, ..BandStats::default() });
        }
        if n > (1u64 << 53) / (255 * 255) {
            return None;
        }
        let (sum, sum2) = kept().fold((0u64, 0u64), |(s, s2), (v, c)| (s + v * c, s2 + v * v * c));
        let count = usize::try_from(n).ok()?;
        let (min, max) = (kept().next()?.0 as f64, kept().next_back()?.0 as f64);
        let mean = sum as f64 / n as f64;
        let std_dev = (sum2 as f64 / n as f64 - mean * mean).max(0.0).sqrt();
        // The bins as [`Tally::run`] makes them, for whole numbers within 16 bits.
        let span = max - min;
        let k = (HISTOGRAM_BINS as f64 - 1.0) / if span > 0.0 { span } else { 1.0 };
        let mut histogram = vec![0u64; HISTOGRAM_BINS];
        for (v, c) in kept() {
            let bin = round_positive((v as f64 - min) * k) as usize;
            if let Some(h) = histogram.get_mut(bin.min(HISTOGRAM_BINS - 1)) {
                *h += c;
            }
        }
        let categories = Some(kept().map(|(v, _)| v as f64).collect());
        Some(BandStats { count, min, max, mean, std_dev, histogram, categories, no_value })
    }

    /// The value below which `p` (0–100) percent of pixels fall, from the histogram.
    pub fn percentile(&self, p: f64) -> f64 {
        let total: u64 = self.histogram.iter().sum();
        if total == 0 || !p.is_finite() {
            return self.min;
        }
        let target = (p.clamp(0.0, 100.0) / 100.0 * total as f64).max(0.0);
        let mut acc = 0u64;
        let step = (self.max - self.min) / (HISTOGRAM_BINS as f64 - 1.0);
        for (i, c) in self.histogram.iter().enumerate() {
            acc += c;
            if acc as f64 >= target {
                return self.min + i as f64 * step;
            }
        }
        self.max
    }
}

/// How [`Tally::run`] counts a band's values: its histogram's bins from `min`, `k` bins to a unit,
/// and how its distinct values are kept (`small_ints`: in a bit set; else, when `whole`, in a
/// set that gives up past 256 values).
#[derive(Clone, Copy)]
struct Binning {
    min: f64,
    k: f64,
    small_ints: bool,
    whole: bool,
}

/// A band's values counted: its histogram, and its distinct values (the bit set of whole
/// numbers within 16 bits, or the set and whether it still keeps them).
struct Tally {
    histogram: Vec<u64>,
    bits: Vec<u64>,
    distinct: std::collections::BTreeSet<i64>,
    track: bool,
}

/// Values below which a band is counted on one thread (#1252): threads pay off past about a
/// million.
const PARALLEL_VALUES: usize = 1 << 20;

/// Whether `x` is a whole number an `i64` holds, as a band's distinct values are kept: `x.fract()
/// == 0.0`, without the call to the C library that `fract` makes where the processor has no
/// instruction for it (x86-64's baseline). From 2⁵² up every `f64` is whole; past `i64`'s range
/// (a GrADS `UNDEF` of −1e30 kept as a value) one is taken as not, as a fraction is, so it never
/// turns into another number as a class.
pub fn is_whole(x: f64) -> bool {
    (-9_223_372_036_854_775_808.0..9_223_372_036_854_775_808.0).contains(&x) && (x.abs() >= 4_503_599_627_370_496.0 || x == x as i64 as f64)
}

/// `x.round()` for `x` from 0 to 2⁵², halves away from zero, without the call to the C library
/// that `round` makes where the processor has no instruction for it (x86-64's baseline): for a
/// histogram's bins here, and a hillshade's cells.
pub fn round_positive(x: f64) -> f64 {
    let whole = x as u64 as f64;
    if x - whole >= 0.5 { whole + 1.0 } else { whole }
}

/// `x` when it is below `min`, else `min`: equal values (−0 and 0) keep the first.
fn lower(min: f64, x: f64) -> f64 {
    if x < min { x } else { min }
}

/// `x` when it is above `max`, else `max`: equal values (−0 and 0) keep the first.
fn higher(max: f64, x: f64) -> f64 {
    if x > max { x } else { max }
}

/// What scaling a band changed beyond its values ([`scale_values`], [`scale_part`]).
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ScaleCounts {
    /// Values `f32` didn't hold once scaled ([`pam::Scaling::apply`]).
    pub rounded: u64,
    /// Values that landed on the no-data value, which they then hold, as no-data.
    pub landed: u64,
    /// Finite values scaled past `f32`'s range, which then hold no value (NaN).
    pub overflowed: u64,
    /// Nonzero values scaled below `f32`'s smallest, which then hold 0 (not counted in `rounded`).
    pub underflowed: u64,
}

impl ScaleCounts {
    /// Values that hold no value once scaled.
    pub fn removed(&self) -> u64 {
        self.landed + self.overflowed
    }

    /// What scaling took away, one note of each kind, as [`Raster::to_physical`] says it:
    /// values that landed on the no-data value or past `f32`'s range, and nonzero values scaled
    /// to 0. Values rounded aren't among them: a reader says those with its own count.
    pub fn notes(&self) -> Vec<crate::loss::Note> {
        use crate::loss::{LossCode, Note};
        let mut notes = Vec::new();
        if self.landed > 0 {
            notes.push(Note::loss(
                LossCode::DroppedValue,
                format!("{} value(s) scaled onto the no-data value: those cells have no value", self.landed),
            ));
        }
        if self.overflowed > 0 {
            notes.push(Note::loss(
                LossCode::DroppedValue,
                format!("{} value(s) scaled past the range of 32-bit floats: those cells have no value", self.overflowed),
            ));
        }
        if self.underflowed > 0 {
            notes.push(Note::loss(
                LossCode::ChangedRounded,
                format!("{} nonzero value(s) scaled to 0, below the smallest 32-bit float", self.underflowed),
            ));
        }
        notes
    }
}

impl std::ops::Add for ScaleCounts {
    type Output = ScaleCounts;

    fn add(self, o: ScaleCounts) -> ScaleCounts {
        ScaleCounts {
            rounded: self.rounded + o.rounded,
            landed: self.landed + o.landed,
            overflowed: self.overflowed + o.overflowed,
            underflowed: self.underflowed + o.underflowed,
        }
    }
}

/// Scales `data` in place by `s` ([`Raster::to_physical`]), leaving NaN, infinities and cells
/// holding the no-data value `nd` as they are, on as many threads as its size calls for.
fn scale_values(data: &mut [f32], s: pam::Scaling, whole: bool, nd: Option<f32>) -> ScaleCounts {
    let run = |part: &mut [f32]| {
        let mut c = ScaleCounts::default();
        for v in part.iter_mut().filter(|v| v.is_finite() && nd.is_none_or(|d| **v != d)) {
            let (f, held) = s.apply(*v, whole);
            if f.is_infinite() {
                // Past f32's range: no value, rather than an infinity no file declared.
                c.overflowed += 1;
                *v = f32::NAN;
                continue;
            }
            if f == 0.0 && f64::from(*v) * s.scale + s.offset != 0.0 {
                c.underflowed += 1;
            } else {
                c.rounded += u64::from(!held);
            }
            c.landed += u64::from(nd == Some(f));
            *v = f;
        }
        c
    };
    let threads = threads_for(data.len());
    if threads <= 1 {
        return run(data);
    }
    // Each part behind its own lock, so a part whose thread the OS refuses is made on this one.
    let parts: Vec<std::sync::Mutex<&mut [f32]>> = data.chunks_mut(data.len().div_ceil(threads)).map(std::sync::Mutex::new).collect();
    let made = |part: &std::sync::Mutex<&mut [f32]>| run(&mut part.lock().unwrap_or_else(std::sync::PoisonError::into_inner));
    let made = &made;
    std::thread::scope(|scope| {
        let started: Vec<_> = parts.iter().skip(1).map(|p| (p, std::thread::Builder::new().spawn_scoped(scope, move || made(p)))).collect();
        let mut total = parts.first().map_or_else(ScaleCounts::default, made);
        for (part, h) in started {
            total = total
                + match h {
                    Ok(h) => h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)),
                    Err(_) => made(part),
                };
        }
        total
    })
}

/// Scales the values of a part of a band read in place (a window drawn, a pixel identified) by
/// `s`, as [`Raster::to_physical`] scales the band read whole ([`Raster::applied_scales`]): NaN,
/// infinities and the no-data value `nd` stay, a value past `f32`'s range has none (NaN), and
/// one landing on `nd` becomes it. The values are the same whether the file stores whole numbers
/// (`whole` only decides what is counted as rounded, which a part read in place doesn't count).
/// Its work grows with `data`, which a reader keeps to the part it needs (a view, a point). What
/// scaling changed beyond the values is counted, for the reader to say ([`ScaleCounts::notes`]).
pub fn scale_part(data: &mut [f32], s: pam::Scaling, whole: bool, nd: Option<f32>) -> ScaleCounts {
    scale_values(data, s, whole, nd)
}

/// Why a band's scale and offset aren't applied, if they aren't: its values are indexes (of a
/// colour table, or classes that are named), the raster has an alpha band (whose range follows the
/// stored type), or the scale can't be ([`pam::Scaling::refused`]).
pub(crate) fn unscaled_because(palette: bool, classes: bool, alpha: bool, s: &pam::Scaling) -> Option<&'static str> {
    if palette {
        Some("its values are indexes of a colour table")
    } else if classes {
        Some("its values are classes, which are named")
    } else if alpha {
        Some("the raster has an alpha band, whose range follows the stored type")
    } else {
        s.refused()
    }
}

/// What says band `i` (from 0) is left as stored, `from` giving it scale `s`, and why.
pub(crate) fn scale_refused(from: &str, i: usize, s: pam::Scaling, why: &str) -> crate::loss::Note {
    crate::loss::Note::loss(
        crate::loss::LossCode::DroppedScale,
        format!("{from}: band {} isn't scaled ({}), as {why}: its values are as stored", i + 1, s.describe()),
    )
}

/// The part of the applied note that says band `i` (from 0) is scaled by `s`, as `from` gives it.
pub(crate) fn scale_applied(from: &str, i: usize, s: pam::Scaling) -> String {
    format!("band {} {} ({})", i + 1, s.describe(), from.trim_start_matches("its "))
}

/// `stats` of a band scaled by `s`, as whole-band statistics for [`BandStats::of_band`] (a
/// reduced overview's stand-ins): `None` when it counted no value, or when scaling can take a
/// value in its range off the band (past `f32`'s range, or onto the no-data value `nd`), as the
/// whole band's population is then no longer the one they describe.
fn scaled_stats(stats: &BandStats, s: pam::Scaling, nd: Option<f32>) -> Option<pam::Stats> {
    if stats.count == 0 {
        return None;
    }
    let (a, b) = (stats.min * s.scale + s.offset, stats.max * s.scale + s.offset);
    let (lo, hi) = (a.min(b), a.max(b));
    let past = |x: f64| (x as f32).is_infinite();
    if past(lo) || past(hi) || nd.is_some_and(|d| (lo..=hi).contains(&f64::from(d))) {
        return None;
    }
    Some(pam::Stats {
        min: a.min(b),
        max: a.max(b),
        mean: Some(stats.mean * s.scale + s.offset),
        std_dev: Some(stats.std_dev * s.scale.abs()),
    })
}

/// The threads to count a band of `len` values on: at most [`crate::threads::max`], one per
/// 256 Ki values, and one below [`PARALLEL_VALUES`], in the browser, or in a fuzzing build (whose
/// coverage counters are shared across threads).
fn threads_for(len: usize) -> usize {
    if cfg!(any(target_arch = "wasm32", fuzzing)) || len < PARALLEL_VALUES {
        1
    } else {
        crate::threads::max().min(len / (PARALLEL_VALUES / 4))
    }
}

/// `f` over `threads` runs of `data` that cover it in order, each given with where it starts in
/// `data`, its results in that order, the calling thread taking the first. A worker's panic is
/// raised again here; a run whose thread can't start is made on this one.
fn on_runs<T: Send>(data: &[f32], threads: usize, f: impl Fn(usize, &[f32]) -> T + Sync) -> Vec<T> {
    if threads <= 1 || data.is_empty() {
        return vec![f(0, data)];
    }
    let size = data.len().div_ceil(threads);
    let mut runs = data.chunks(size).enumerate().map(|(k, run)| (k * size, run));
    let (start, first) = runs.next().unwrap_or_default();
    let f = &f;
    std::thread::scope(|scope| {
        let started: Vec<_> = runs
            .map(|(start, run)| std::thread::Builder::new().spawn_scoped(scope, move || f(start, run)).map_err(|_| (start, run)))
            .collect();
        let mut out = vec![f(start, first)];
        for run in started {
            out.push(match run {
                Ok(h) => h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)),
                // The OS refused a thread: made here.
                Err((start, run)) => f(start, run),
            });
        }
        out
    })
}

/// `f` over `threads - 1` worker runs of `data` in order while the calling thread runs `beside`,
/// keeping the total thread count within `threads`.
fn on_runs_beside<T: Send, U>(
    data: &[f32],
    threads: usize,
    beside: impl FnOnce() -> U,
    f: impl Fn(usize, &[f32]) -> T + Sync,
) -> (Vec<T>, U) {
    if threads <= 1 || data.is_empty() {
        let beside = beside();
        return (vec![f(0, data)], beside);
    }
    let size = data.len().div_ceil(threads - 1);
    let f = &f;
    std::thread::scope(|scope| {
        let started: Vec<_> = data
            .chunks(size)
            .enumerate()
            .map(|(k, run)| {
                let start = k * size;
                std::thread::Builder::new().spawn_scoped(scope, move || f(start, run)).map_err(|_| (start, run))
            })
            .collect();
        let beside = beside();
        let out = started
            .into_iter()
            .map(|run| match run {
                Ok(h) => h.join().unwrap_or_else(|p| std::panic::resume_unwind(p)),
                // The OS refused a thread: made here.
                Err((start, run)) => f(start, run),
            })
            .collect();
        (out, beside)
    })
}

impl Tally {
    /// `data`'s valid values counted on this thread: a run of a band from `start`.
    fn run(start: usize, data: &[f32], valid: &impl Fn(usize, f32) -> bool, b: Binning) -> Tally {
        let mut histogram = vec![0u64; HISTOGRAM_BINS];
        let mut bits = if b.small_ints { vec![0u64; 1024] } else { Vec::new() };
        let mut distinct = std::collections::BTreeSet::new();
        let mut track = b.whole;
        if !b.small_ints && !track {
            // Only the bins: a run's are worked out together, without a branch, then counted. A
            // cell left out goes in one bin more than there are.
            let mut counts = [0u64; HISTOGRAM_BINS + 1];
            let mut bins = [0u16; 512];
            for (r, run) in data.chunks(bins.len()).enumerate() {
                let first = start + r * bins.len();
                for (j, (bin, &v)) in bins.iter_mut().zip(run).enumerate() {
                    // [`round_positive`] of a place within the bins, which `i32` holds.
                    let at = ((v as f64 - b.min) * b.k).clamp(0.0, HISTOGRAM_BINS as f64 - 1.0);
                    let whole = at as i32;
                    let at = whole + i32::from(at - f64::from(whole) >= 0.5);
                    *bin = if valid(first + j, v) { at as u16 } else { HISTOGRAM_BINS as u16 };
                }
                for bin in bins.iter().take(run.len()) {
                    if let Some(c) = counts.get_mut(usize::from(*bin)) {
                        *c += 1;
                    }
                }
            }
            counts.iter().zip(&mut histogram).for_each(|(c, h)| *h = *c);
            return Tally { histogram, bits, distinct, track };
        }
        for (j, &v) in data.iter().enumerate() {
            if !valid(start + j, v) {
                continue;
            }
            let x = v as f64;
            let bin = round_positive((x - b.min) * b.k) as usize;
            if let Some(h) = histogram.get_mut(bin.min(HISTOGRAM_BINS - 1)) {
                *h += 1;
            }
            if b.small_ints {
                let i = x as usize;
                if let Some(w) = bits.get_mut(i / 64) {
                    *w |= 1 << (i % 64);
                }
            } else if track {
                distinct.insert(x as i64);
                track = distinct.len() <= 256;
            }
        }
        Tally { histogram, bits, distinct, track }
    }
}

/// The no-data value the readers leave out of [`Raster::rounded`], by one rule for every reader:
///
/// - The value is the file's when it is finite, else the sidecar's (`.aux.xml`) when that is
///   finite, else none: the value [`Raster::new`] and [`Raster::apply_pam`] go on to mask with.
/// - A sample whose value in the file is exactly that value isn't counted, even when its `f32`
///   overflows (a Float64 no-data of −1.8e308).
/// - Any other sample `is_valid` masks is counted, as it went from a value to no-data: one that
///   rounds onto the no-data value (an Int32 ID 16777217 with no-data 16777216), or one `f32`
///   holds exactly that the no-data value rounds onto (−2^63 with no-data −2^63 + 1).
/// - Any other sample is counted when it changed, an overflow to infinity included.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Uncounted {
    exact: Option<Exact>,
    masked: Option<f32>,
}

/// A value exactly as a file states it: a whole number as one (an `f64` rounds those past 2^53),
/// anything else as an `f64`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Exact {
    Whole(i128),
    Float(f64),
}

impl Exact {
    /// A number as text: whole when it is written as one.
    pub(crate) fn parse(text: &str) -> Option<Exact> {
        let text = text.trim();
        text.parse::<i128>().map(Exact::Whole).ok().or_else(|| text.parse::<f64>().ok().map(Exact::Float))
    }

    /// The value as an `f64` (rounded, for a whole number past 2^53).
    pub(crate) fn wide(self) -> f64 {
        match self {
            Exact::Whole(w) => w as f64,
            Exact::Float(x) => x,
        }
    }

    /// Whether two values are the same number.
    pub(crate) fn same(self, other: Exact) -> bool {
        match (self, other) {
            (Exact::Whole(a), Exact::Whole(b)) => a == b,
            (Exact::Float(a), Exact::Float(b)) => a == b,
            // Only an integral float within i128's range (the cast saturates past it) can be one.
            (Exact::Whole(w), Exact::Float(x)) | (Exact::Float(x), Exact::Whole(w)) => {
                x.fract() == 0.0 && x.abs() < 2f64.powi(127) && x as i128 == w
            }
        }
    }
}

impl Uncounted {
    /// The value from the file's own no-data value and the sidecar's.
    pub(crate) fn new(file: Option<Exact>, sidecar: Option<f64>) -> Uncounted {
        let exact = file.filter(|v| v.wide().is_finite()).or(sidecar.filter(|v| v.is_finite()).map(Exact::Float));
        Uncounted { exact, masked: exact.map(|d| d.wide() as f32).filter(|d| d.is_finite()) }
    }

    /// Whether a sample read as `f` is held, when the no-data value decides it: `Some(true)` for
    /// the no-data value itself; `Some(false)` for any other sample [`Raster::is_valid`] masks as
    /// no-data, exact in `f32` or not, as it went from a value to no-data; `None` otherwise (the
    /// reader's own test decides). `value` gives the sample's value in the file; it is asked for
    /// only when `f` matches the value's `f32` (or both are infinite, for a value past `f32`'s
    /// range).
    pub(crate) fn decides(self, f: f32, value: impl FnOnce() -> Option<Exact>) -> Option<bool> {
        let is = |v: Option<Exact>| self.exact.zip(v).is_some_and(|(a, b)| a.same(b));
        match self.masked {
            Some(m) if f == m => Some(is(value())),
            None if self.exact.is_some() && f.is_infinite() && is(value()) => Some(true),
            _ => None,
        }
    }
}

/// Cases of [`Uncounted`]'s rule that every reader's tests read (a no-data value that isn't finite,
/// one past `f32`'s range, a sidecar's, a sample rounding onto it), so the readers agree.
#[cfg(test)]
pub(crate) struct NodataCase {
    /// The file's own no-data value, as it writes it (a GeoTIFF tag, an ASCII grid header, a
    /// Zarr `_FillValue`).
    pub file: Option<&'static str>,
    /// The sidecar's (`.aux.xml`; Zarr stores have none).
    pub sidecar: Option<f64>,
    /// The samples of a 2 × 2 Float64 band.
    pub samples: [f64; 4],
    /// How many a GeoTIFF or ASCII grid counts as rounded.
    pub counted: u64,
    /// How many a Zarr store counts: it has no sidecar.
    pub zarr: u64,
}

#[cfg(test)]
pub(crate) const NODATA_CASES: &[NodataCase] = &[
    // No no-data value: too many digits and an overflow to infinity are both counted.
    NodataCase { file: None, sidecar: None, samples: [0.123_456_789_012_345, 1.0, -1e39, 2.0], counted: 2, zarr: 2 },
    // A NaN or infinite file value is ignored and the sidecar's is used: 0.1 isn't counted, but
    // 0.1000000001, a value that rounds onto it and so becomes no-data, is. Zarr, with no
    // sidecar, counts all three.
    NodataCase { file: Some("nan"), sidecar: Some(0.1), samples: [0.1, 0.100_000_000_1, 0.123_456_789_012_345, 2.0], counted: 2, zarr: 3 },
    NodataCase { file: Some("inf"), sidecar: Some(0.1), samples: [0.1, 0.100_000_000_1, 0.123_456_789_012_345, 2.0], counted: 2, zarr: 3 },
    // Past f32's range: the no-data value itself isn't counted, another overflow is.
    NodataCase { file: Some("-1.7976931348623157e308"), sidecar: None, samples: [f64::MIN, -1e39, 0.5, 2.0], counted: 1, zarr: 1 },
    NodataCase { file: Some("-1e39"), sidecar: None, samples: [-1e39, -2e39, 0.5, 2.0], counted: 1, zarr: 1 },
    // A finite file value wins over the sidecar's; 1.00000001 and the ID 16777217 round onto it
    // and become no-data, so they are counted, while the no-data value itself isn't.
    NodataCase { file: Some("1"), sidecar: Some(0.1), samples: [1.000_000_01, 0.123_456_789_012_345, 0.5, 2.0], counted: 2, zarr: 2 },
    NodataCase { file: Some("16777216"), sidecar: None, samples: [16_777_217.0, 16_777_216.0, 0.5, 2.0], counted: 1, zarr: 1 },
];

/// Cases of [`Uncounted`]'s rule for 64-bit whole numbers past 2^53, which an `f64` rounds: the
/// file's no-data value as it writes it, four Int64 samples, how many a GeoTIFF or ASCII grid
/// counts, and how many a Zarr store (which masks exact matches only) counts.
#[cfg(test)]
pub(crate) const NODATA_WHOLE_CASES: &[(&str, [i64; 4], u64, u64)] = &[
    // −2^63 + 1 is the no-data value, written and stored exactly, so it isn't counted. −2^63, which
    // f32 holds, shares its f32: a GeoTIFF or grid masks it as no-data and counts it; Zarr keeps it.
    ("-9223372036854775807", [i64::MIN + 1, i64::MIN + 1, i64::MIN, 1], 1, 0),
    // −2^63 is the no-data value; −2^63 + 1 rounds onto it and is counted everywhere.
    ("-9223372036854775808", [i64::MIN, i64::MIN + 1, 0, 1], 1, 1),
];

/// One band of pixels, row by row.
#[derive(Clone)]
pub struct Band {
    pub name: String,
    /// An explicit RGB channel from GDAL band metadata, separate from its description.
    pub rgb_channel: Option<RgbChannel>,
    pub data: Vec<f32>,
    pub stats: BandStats,
    /// The names of the band's classes, by value, from GDAL's `.aux.xml` sidecar (see
    /// [`Band::class_name`]). Empty when the band names no class.
    pub classes: Vec<String>,
    /// The band's central wavelength in nanometres, from GDAL's metadata (the file's tag or its
    /// sidecar, [`pam::wavelength_nm`]); `None` when the file gives none.
    pub wavelength: Option<f64>,
}

/// A colour interpretation or literal band name identifying one visible channel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RgbChannel {
    Red,
    Green,
    Blue,
}

impl RgbChannel {
    /// Recognizes whole colour names, independent of case.
    pub fn from_name(name: &str) -> Option<Self> {
        let name = name.trim();
        if name.eq_ignore_ascii_case("red") {
            Some(Self::Red)
        } else if name.eq_ignore_ascii_case("green") {
            Some(Self::Green)
        } else if name.eq_ignore_ascii_case("blue") {
            Some(Self::Blue)
        } else {
            None
        }
    }
}

impl Band {
    /// Copies the band's description, colour interpretation and wavelength to its counterpart.
    /// The result has its own pixels and statistics. Callers keep class names separately
    /// when their operation preserves the classes.
    pub fn copy_identity_from(&mut self, source: &Self) {
        let Self { name, rgb_channel, wavelength, data: _, stats: _, classes: _ } = source;
        self.name.clone_from(name);
        self.rgb_channel = *rgb_channel;
        self.wavelength = *wavelength;
    }

    /// The name of the class of value `v`: `None` when `v` isn't a whole number or has no name.
    pub fn class_name(&self, v: f64) -> Option<&str> {
        if v < 0.0 || v.fract() != 0.0 {
            return None;
        }
        self.classes.get(v as usize).map(String::as_str).filter(|s| !s.is_empty())
    }
}

/// The longest a raster read in place is waited for natively: its overview as a layer opens, its
/// tiles as it is exported.
pub const IN_PLACE_WAIT: std::time::Duration = std::time::Duration::from_secs(120);

/// An alpha band's opaque value for a pixel type (`UInt16`: 65535): the type's largest, 1 for
/// floating point (as TIFF keeps it), 255 for bytes and anything else.
pub fn alpha_max(data_type: &str) -> f32 {
    match data_type {
        "Int8" => 127.0,
        "Int16" => 32767.0,
        "UInt16" => 65535.0,
        "Int32" => 2_147_483_647.0,
        "UInt32" => 4_294_967_295.0,
        "Int64" => 9.223_372e18,
        "UInt64" => 1.844_674_4e19,
        "Float16" | "Float32" | "Float64" => 1.0,
        _ => 255.0,
    }
}

/// Whether a pixel type ([`Raster::data_type`]) holds whole numbers only.
pub fn whole_number_type(data_type: &str) -> bool {
    matches!(data_type, "Int8" | "UInt8" | "Int16" | "UInt16" | "Int32" | "UInt32" | "Int64" | "UInt64")
}

/// Whether an alpha value draws its cell fully see-through, as the map draws it: an alpha of no
/// value (`valid` false: NaN, or the raster's no-data), or one under half a 256th of `opaque` (the
/// pixel type's [`alpha_max`]), which is nothing in 8 bits.
pub fn see_through(a: f32, valid: bool, opaque: f32) -> bool {
    !valid || ((a / opaque).clamp(0.0, 1.0) * 255.0).round() == 0.0
}

/// How a raster's bands were meant to be shown, from the file.
#[derive(Clone, Debug, Default, PartialEq)]
pub enum ColorHint {
    #[default]
    Gray,
    /// Band 1 is grey and band 2 its transparency.
    GrayAlpha,
    /// Bands 1–3 are red, green, blue (and 4 is alpha, if present).
    Rgb { alpha: bool },
    /// Band 1 indexes this colour table (RGBA).
    Palette(Vec<[u8; 4]>),
}

impl ColorHint {
    /// For a raster of `bands` bands shown this way with alpha, its alpha band and the colour
    /// bands that band makes see-through: an RGBA image's fourth band over its first three, grey
    /// and alpha's second over its first.
    pub fn alpha(&self, bands: usize) -> Option<(usize, std::ops::Range<usize>)> {
        match self {
            ColorHint::Rgb { alpha: true } if bands >= 4 => Some((3, 0..3)),
            ColorHint::GrayAlpha if bands >= 2 => Some((1, 0..1)),
            _ => None,
        }
    }
}

/// The cells a layer holds, at either source resolution or a reduced resolution.
/// Cloning shares the original allocation in both cases.
#[derive(Clone, Debug)]
pub struct LayerPixels(PixelResolution);

#[derive(Clone, Debug)]
enum PixelResolution {
    Whole(Arc<Raster>),
    Preview(RasterPreview),
}

/// Reduced-resolution pixels held in place of the original raster.
#[derive(Clone, Debug)]
struct RasterPreview(Arc<Raster>);

impl LayerPixels {
    /// Stores the reader's raster at its reported resolution without copying cells.
    pub fn new(raster: Arc<Raster>) -> Self {
        if raster.overview.is_some() { Self(PixelResolution::Preview(RasterPreview(raster))) } else { Self(PixelResolution::Whole(raster)) }
    }

    /// Returns the pixels only if they were read at source resolution.
    pub fn whole(&self) -> Option<&Arc<Raster>> {
        match &self.0 {
            PixelResolution::Whole(raster) => Some(raster),
            PixelResolution::Preview(_) => None,
        }
    }

    /// Returns the resident pixels when the caller can use a reduced-resolution preview.
    pub fn preview_ok(&self, _reason: &'static str) -> &Arc<Raster> {
        match &self.0 {
            PixelResolution::Whole(raster) | PixelResolution::Preview(RasterPreview(raster)) => raster,
        }
    }

    /// Updates metadata and gives the raster an allocation of its own, so what is keyed by its address (tiles, textures) is
    /// made again. The bands are shared, not copied ([`Bands`]): they move when nothing else holds the raster, and the new
    /// raster shares them with the one something else (an Undo step) holds until one of them writes a cell.
    pub fn updated_anew<T>(self, _reason: &'static str, update: impl FnOnce(&mut Raster) -> T) -> (Self, T) {
        let Self(PixelResolution::Whole(held) | PixelResolution::Preview(RasterPreview(held))) = self;
        // A weak handle keeps the old allocation (and so its address) until the new one exists, when nothing else held it.
        let old_allocation = Arc::downgrade(&held);
        let mut raster = Arc::try_unwrap(held).unwrap_or_else(|shared| (*shared).clone());
        let result = update(&mut raster);
        let anew = Self::new(Arc::new(raster));
        drop(old_allocation);
        (anew, result)
    }

    /// Updates metadata on either resolution, preserving sharing until the edit needs a copy.
    pub fn update<T>(&mut self, _reason: &'static str, update: impl FnOnce(&mut Raster) -> T) -> T {
        let raster = match &mut self.0 {
            PixelResolution::Whole(raster) | PixelResolution::Preview(RasterPreview(raster)) => raster,
        };
        let was_preview = raster.overview.is_some();
        let result = update(Arc::make_mut(raster));
        if raster.overview.is_some() != was_preview {
            *self = Self::new(raster.clone());
        }
        result
    }
}

/// A raster's bands, shared between copies of the raster until one is written (copy on write): a copy that changes only
/// what describes the pixels (where the scan lies, its name) costs no pixels. Reads see a `Vec<Band>`; the first write
/// through `DerefMut` copies the bands when another copy still holds them.
#[derive(Clone, Default)]
pub struct Bands(Arc<Vec<Band>>);

impl Bands {
    /// The identity of the allocation the cells live in, equal for copies that share them: what memory accounting counts once.
    pub fn allocation(&self) -> usize {
        Arc::as_ptr(&self.0) as usize
    }
}

impl std::ops::Deref for Bands {
    type Target = Vec<Band>;
    fn deref(&self) -> &Vec<Band> {
        &self.0
    }
}

impl std::ops::DerefMut for Bands {
    fn deref_mut(&mut self) -> &mut Vec<Band> {
        Arc::make_mut(&mut self.0)
    }
}

impl From<Vec<Band>> for Bands {
    fn from(bands: Vec<Band>) -> Self {
        Self(Arc::new(bands))
    }
}

impl FromIterator<Band> for Bands {
    fn from_iter<I: IntoIterator<Item = Band>>(iter: I) -> Self {
        Self(Arc::new(iter.into_iter().collect()))
    }
}

impl<'a> IntoIterator for &'a Bands {
    type Item = &'a Band;
    type IntoIter = std::slice::Iter<'a, Band>;
    fn into_iter(self) -> Self::IntoIter {
        self.0.iter()
    }
}

impl<'a> IntoIterator for &'a mut Bands {
    type Item = &'a mut Band;
    type IntoIter = std::slice::IterMut<'a, Band>;
    fn into_iter(self) -> Self::IntoIter {
        Arc::make_mut(&mut self.0).iter_mut()
    }
}

impl IntoIterator for Bands {
    type Item = Band;
    type IntoIter = std::vec::IntoIter<Band>;
    fn into_iter(self) -> Self::IntoIter {
        Arc::try_unwrap(self.0).unwrap_or_else(|shared| (*shared).clone()).into_iter()
    }
}

/// A raster on a grid: georeferenced, unless `georeferenced` is false (a scan, whose transform
/// is only a stand-in).
#[derive(Clone)]
pub struct Raster {
    pub name: String,
    pub width: u32,
    pub height: u32,
    pub bands: Bands,
    pub transform: GeoTransform,
    pub crs: Crs,
    pub nodata: Option<f64>,
    pub color: ColorHint,
    /// Pixel type in the file (`UInt8`, `Float32`…).
    pub data_type: String,
    /// Where it was read from, if anywhere.
    pub source: Option<String>,
    /// The original local GeoTIFF's revision or capture failure, retained with these pixels and never serialized.
    #[cfg(not(target_arch = "wasm32"))]
    source_file: Option<std::result::Result<file_revision::FileRevision, String>>,
    /// The adjacent PAM revision and selection retained for paired reads.
    #[cfg(not(target_arch = "wasm32"))]
    source_pam: Option<pam::Snapshot>,
    /// Whether the pixels come from a reduced-resolution overview: the size, in the file's pixels,
    /// of what was read (the file's, or a part's, [`read_path_part`]).
    pub overview: Option<(u32, u32)>,
    /// A JPEG scan's display transform. Even an unturned JPEG can retain
    /// a sampling step after its pixels are embedded as a GeoTIFF.
    scan_orientation: Option<Orientation>,
    /// Made by `turn_scan` from a scan of this many pixels (#5932).
    turned_from: Option<(u32, u32)>,
    /// With `overview`, whether the pixels are every `step`-th of the file's, from its top-left
    /// corner (a picture too large to read whole): each then spans exactly `step` of its pixels,
    /// where an overview's span its size over the file's. 1 otherwise.
    pub(crate) step: u32,
    /// With `step`, whether each pixel read is centered on the file pixel it was read from (a
    /// grid of posts, SRTM and DTED: [`post_transform`]) rather than starting at it, as a
    /// picture's does.
    pub(crate) posts: bool,
    /// `false` for a scan (a TIFF with no GeoTIFF tags, a PNG, a JPEG): `transform` is then only
    /// a stand-in until the picture is placed or georeferenced, and says nothing about the ground.
    pub georeferenced: bool,
    /// Whether `crs` is WGS 84 assumed for a file that doesn't say its system, its coordinates
    /// looking like degrees (an ASCII grid without a `.prj`, a GeoTIFF without one), or says only
    /// that it is in degrees (a GeoTIFF's geographic model with no EPSG code, its datum unread):
    /// it names no system to give (a project taking its system from the first layer added).
    pub crs_assumed: bool,
    /// Whether `crs` is the `"crs"` given with it, which placed a file whose own system doesn't
    /// (a GeoTIFF with none, or a `LOCAL_CS`, #4500): what a layer keeps to read it so again. A
    /// system given that the file's own set aside isn't.
    pub crs_given: bool,
    /// What reading it left out or cut (a colour table, names), one line a kind with a count,
    /// for whoever adds it to the map to say (AGENTS.md, Never silent). Empty when nothing was
    /// left out.
    pub lost: crate::loss::Notes,
    /// How many values of each band changed when read as `f32` (Int32 IDs past 16,777,216, Float64
    /// values with more digits than `f32` holds), by band; empty when none did. NaN values and
    /// samples that are the no-data value aren't counted (one that rounds onto it is). The two are
    /// compared once read as `f32`: a long decimal whose `f32` reading differs from the no-data
    /// value's (rounded through `f64`) is counted, as it isn't masked as no-data either.
    pub rounded: Vec<u64>,
    /// By band, whether the band holds some values rounded when its source was read, how many
    /// not known: a raster made from part of one with `rounded` values (a clip, a pixel edit)
    /// keeps an unknown share of them, so it carries this mark instead of a count. Empty when
    /// none does.
    pub rounded_some: Vec<bool>,
    /// Who holds the rights to the picture (the TIFF Copyright tag): the credits a map's tile
    /// layers ask for, on a GeoTIFF of the view. Read from a GeoTIFF that has it, and written
    /// when this raster is exported; a raster made from it (clipped, reprojected) starts
    /// without.
    pub copyright: Option<String>,
    /// The credits `copyright` joins, each as it was given, when it was made from several. Not in the
    /// file: a layer keeps them (`Layer::credit_sources`).
    pub credits: Vec<String>,
    /// The file says 0 is white (a TIFF's MinIsWhite): the values are as stored, and a stretch of
    /// them is drawn the other way round. A raster with other values made from it starts without.
    pub white_is_zero: bool,
    /// The bits a sample holds in the file, when fewer than 8 (a TIFF's 1, 2 or 4). One-bit grey
    /// defaults to black and white; 2- and 4-bit grey can still default to classes. Reprojecting,
    /// clipping and imagery commands that keep its grey keep this too. Exporting to GeoTIFF
    /// writes byte or float samples, not sub-byte samples, so that copy reopens without this mark.
    pub sample_bits: Option<u8>,
    /// Whether [`Raster::to_physical`] applied a band's scale or offset: its values are in the units
    /// the file says they mean, not as stored.
    pub in_physical_units: bool,
    /// By band, the scale and offset [`Raster::to_physical`] applied (`None` for a band left as
    /// stored): what a reader of the same file's values in place applies to them to agree with
    /// this raster (its tiles drawn, a pixel identified). Empty when none was applied.
    pub applied_scales: Vec<Option<pam::Scaling>>,
    /// By band, the scale and offset the file gives it ([`Raster::apply_pam`]) and where from,
    /// not yet applied: [`Raster::to_physical`] applies them. Empty when none is given.
    scales: Vec<Option<(pam::Scaling, String)>>,
    /// Whether [`grads::keep_undef`] took this grid's no-data value away to keep cells equal to
    /// `UNDEF` as values: what a reload or relink checks to keep or drop the layer's choice.
    pub(crate) undef_kept: bool,
    /// The notices [`Raster::apply_pam`] left in `lost` that they aren't applied, which
    /// [`Raster::to_physical`] takes back.
    unscaled_said: Vec<String>,
    transformer: Transformer,
    extent: Extent,
}

impl std::fmt::Debug for Raster {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Raster")
            .field("name", &self.name)
            .field("size", &(self.width, self.height, self.bands.len()))
            .field("crs", &self.crs)
            .field("transform", &self.transform)
            .finish_non_exhaustive()
    }
}

/// A band's own name, for a file's metadata: `None` while it keeps its number (`Band 3`).
pub(crate) fn band_name_of(r: &Raster, band: usize) -> Option<&str> {
    r.bands.get(band).map(|b| b.name.as_str()).filter(|n| !n.trim().is_empty() && *n != format!("Band {}", band + 1))
}

/// GDAL's metadata tag (42112) for the bands `bands` of `r`, written as samples in that order:
/// their names, RGB interpretations and wavelengths, and the first band's class names.
/// Both GeoTIFF writers take it from here.
pub(crate) fn gdal_metadata_of(r: &Raster, bands: &[usize]) -> Option<String> {
    let names: Vec<Option<&str>> = bands.iter().map(|b| band_name_of(r, *b)).collect();
    let wavelengths: Vec<Option<f64>> = bands.iter().map(|b| r.bands.get(*b).and_then(|b| b.wavelength)).collect();
    let first = bands.first().and_then(|b| r.bands.get(*b)).map_or(&[][..], |b| &b.classes[..]);
    let colours: Vec<_> = bands.iter().map(|b| r.bands.get(*b).and_then(|b| b.rgb_channel)).collect();
    pam::gdal_metadata(&names, first, &wavelengths, &colours)
}

/// Text for a TIFF ASCII tag, which holds 7-bit ASCII only: control characters (a NUL would end
/// it early) as spaces, `©` and `®` as `(c)` and `(R)`, any other character outside ASCII as `?`
/// ([`tag_text_changes`] counts them), trimmed.
pub fn tag_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '©' => out.push_str("(c)"),
            '®' => out.push_str("(R)"),
            c if c.is_control() => out.push(' '),
            c if c.is_ascii() => out.push(c),
            _ => out.push('?'),
        }
    }
    out.trim().to_string()
}

/// What [`tag_text`] changes in `s` (the trimmed ends not counted): how many `©` and `®` it
/// writes as `(c)` and `(R)`, how many characters as `?`, and how many control characters as
/// spaces, line breaks and tabs among them.
pub fn tag_text_changes(s: &str) -> (usize, usize, usize) {
    let inner = s.trim_matches(|c: char| c.is_control() || c.is_ascii_whitespace());
    let symbols = inner.chars().filter(|c| matches!(c, '©' | '®')).count();
    let questioned = inner.chars().filter(|c| !c.is_ascii() && !c.is_control() && !matches!(c, '©' | '®')).count();
    (symbols, questioned, inner.chars().filter(|c| c.is_control()).count())
}

/// What writing `s` to a TIFF ASCII tag ([`tag_text`]) changes, for an export to say: `None`
/// when it is written as it is (or is empty); that no tag is written when nothing of it is left.
pub fn tag_text_note(s: &str) -> Option<String> {
    // Nothing a tag can hold (control characters only): the writers write no tag.
    if tag_text(s).is_empty() {
        return (!s.is_empty()).then(|| "the credits hold nothing a Copyright tag can, so the file has none".to_string());
    }
    let (symbols, questioned, spaced) = tag_text_changes(s);
    let count = |n: usize, one: &str, many: &str| if n == 1 { format!("1 {one}") } else { format!("{n} {many}") };
    let parts: Vec<String> = [
        (symbols, count(symbols, "© or ® as (c) or (R)", "©s or ®s as (c) or (R)")),
        (questioned, count(questioned, "character as ?", "characters as ?")),
        (spaced, count(spaced, "control character as a space", "control characters as spaces")),
    ]
    .into_iter()
    .filter(|(n, _)| *n > 0)
    .map(|(_, part)| part)
    .collect();
    (!parts.is_empty()).then(|| format!("the Copyright tag holds ASCII only, so it is written with {}", parts.join(", ")))
}

/// The export's copyright notice with its loss code: an omitted tag differs from text
/// represented with substitutions in ASCII. The text-only API remains [`tag_text_note`].
pub fn tag_text_loss(s: &str) -> Option<crate::loss::Note> {
    let text = tag_text_note(s)?;
    let code = if tag_text(s).is_empty() { crate::loss::LossCode::DroppedCopyright } else { crate::loss::LossCode::ChangedEncoding };
    Some(crate::loss::Note::loss(code, text))
}

/// How many of the names [`gdal_metadata_of`] writes for `bands` hold a character XML can't (a
/// control character), which is written as a space: for a writer to say.
pub fn gdal_metadata_changed(r: &Raster, bands: &[usize]) -> usize {
    let names = bands.iter().filter_map(|b| band_name_of(r, *b));
    let first = bands.first().and_then(|b| r.bands.get(*b)).map_or(&[][..], |b| &b.classes[..]);
    names.chain(first.iter().map(String::as_str)).filter(|n| n.chars().any(pam::xml_cannot_hold)).count()
}

impl Raster {
    /// Builds a raster from bands of `width × height` pixels and computes statistics.
    pub fn new(
        name: impl Into<String>,
        width: u32,
        height: u32,
        bands: Vec<Vec<f32>>,
        transform: GeoTransform,
        crs: Crs,
        nodata: Option<f64>,
        color: ColorHint,
        data_type: impl Into<String>,
    ) -> Result<Raster> {
        Raster::build(name, width, height, bands, transform, crs, nodata, color, data_type, true, None)
    }

    /// [`Raster::new`] without statistics (each band's are empty): a part of a larger raster,
    /// drawn with the whole's (a cloud-optimised GeoTIFF's view, read in place).
    pub fn unmeasured(
        name: impl Into<String>,
        width: u32,
        height: u32,
        bands: Vec<Vec<f32>>,
        transform: GeoTransform,
        crs: Crs,
        nodata: Option<f64>,
        color: ColorHint,
        data_type: impl Into<String>,
    ) -> Result<Raster> {
        Raster::build(name, width, height, bands, transform, crs, nodata, color, data_type, false, None)
    }

    /// Builds a window on a larger grid. The window can have an empty geographic extent
    /// (for example, outside an orthographic disk) if the containing grid can be placed.
    pub fn new_window(
        name: impl Into<String>,
        width: u32,
        height: u32,
        bands: Vec<Vec<f32>>,
        transform: GeoTransform,
        crs: Crs,
        nodata: Option<f64>,
        color: ColorHint,
        data_type: impl Into<String>,
        grid: (GeoTransform, u32, u32),
    ) -> Result<Raster> {
        Raster::build(name, width, height, bands, transform, crs, nodata, color, data_type, true, Some(grid))
    }

    fn build(
        name: impl Into<String>,
        width: u32,
        height: u32,
        bands: Vec<Vec<f32>>,
        transform: GeoTransform,
        crs: Crs,
        nodata: Option<f64>,
        color: ColorHint,
        data_type: impl Into<String>,
        measure: bool,
        grid: Option<(GeoTransform, u32, u32)>,
    ) -> Result<Raster> {
        let n = (width as usize).checked_mul(height as usize).ok_or_else(|| DataError::Format("raster too large".into()))?;
        if n == 0 || bands.is_empty() {
            return Err(DataError::Format("the raster has no pixels".into()));
        }
        if bands.iter().any(|b| b.len() != n) {
            return Err(DataError::Format("band sizes don't match the raster size".into()));
        }
        if !transform.is_valid() {
            return Err(DataError::Format("the raster has no usable georeferencing".into()));
        }
        let transformer = crs.transformer().map_err(DataError::Format)?;
        let nd = nodata.filter(|v| v.is_finite()).map(|v| v as f32);
        let valid = move |v: f32| v.is_finite() && nd.is_none_or(|d| v != d);
        let data_type = data_type.into();
        let (alpha, opaque) = (color.alpha(bands.len()), alpha_max(&data_type));
        let stats: Vec<BandStats> = bands
            .iter()
            .enumerate()
            .map(|(i, data)| {
                let alpha = alpha.as_ref().filter(|(_, colour)| colour.contains(&i)).and_then(|(a, _)| bands.get(*a));
                if measure { BandStats::of_band(data, valid, alpha.map(Vec::as_slice), opaque, None) } else { BandStats::default() }
            })
            .collect();
        let bands = bands
            .into_iter()
            .zip(stats)
            .enumerate()
            .map(|(i, (data, stats))| Band {
                name: format!("Band {}", i + 1),
                stats,
                data,
                classes: Vec::new(),
                wavelength: None,
                rgb_channel: None,
            })
            .collect();
        let mut r = Raster {
            name: name.into(),
            width,
            height,
            bands,
            transform,
            crs,
            nodata: nodata.filter(|v| v.is_finite()),
            color,
            data_type,
            source: None,
            #[cfg(not(target_arch = "wasm32"))]
            source_file: None,
            #[cfg(not(target_arch = "wasm32"))]
            source_pam: None,
            overview: None,
            scan_orientation: None,
            turned_from: None,
            step: 1,
            posts: false,
            georeferenced: true,
            crs_assumed: false,
            crs_given: false,
            lost: Default::default(),
            rounded: Vec::new(),
            rounded_some: Vec::new(),
            copyright: None,
            credits: Vec::new(),
            white_is_zero: false,
            sample_bits: None,
            in_physical_units: false,
            applied_scales: Vec::new(),
            scales: Vec::new(),
            undef_kept: false,
            unscaled_said: Vec::new(),
            transformer,
            extent: Extent::EMPTY,
        };
        r.extent = r.compute_extent();
        if r.extent.is_empty()
            && grid.is_none_or(|(transform, width, height)| extent_of(&transform, r.transformer(), width, height).is_empty())
        {
            return Err(DataError::Format("the raster's location couldn't be worked out".into()));
        }
        Ok(r)
    }

    /// Applies what GDAL's `.aux.xml` sidecar says about the bands: their descriptions name them,
    /// their category names name their classes, its no-data value applies when the file has none
    /// (the file's own is kept, as GDAL keeps it, and one it gives otherwise said), and its statistics stand in for those of a reduced overview (the whole band's, where the
    /// overview's only approximate them). What it left out is said as `from`'s ("its GDAL
    /// metadata", "its .aux.xml sidecar").
    pub fn apply_pam(&mut self, pam: &pam::Pam, from: &str) {
        self.apply_pam_bands(pam, from, false);
    }

    fn apply_tiff_pam(&mut self, pam: &pam::Pam) {
        self.apply_pam_bands(pam, pam::SIDECAR, true);
    }

    fn apply_pam_bands(&mut self, pam: &pam::Pam, from: &str, tiff: bool) {
        use crate::loss::{LossCode, Note};
        // Each with its code, named by where it came from.
        self.lost.extend(pam.lost.iter().map(|l| l.clone().prefixed(from)));
        self.lost.extend(pam.unapplied_colours(&self.color, matches!(self.color, ColorHint::Palette(_)), self.bands.len(), from));
        // Band metadata for bands the raster doesn't have has nowhere to go.
        let outside_bands = || pam.bands.iter().filter(|b| b.band == 0 || b.band > self.bands.len());
        let beyond = outside_bands()
            .filter(|b| b.description.is_some() || b.rgb_channel().is_some() || !b.categories.is_empty() || b.wavelength.is_some())
            .count();
        if beyond > 0 {
            self.lost.push(Note::loss(
                LossCode::DroppedValue,
                format!(
                    "{from}: names, RGB channels or wavelengths for {beyond} band(s) it doesn't have (it has {}) left out",
                    self.bands.len()
                ),
            ));
        }
        let scales_beyond = outside_bands().filter(|b| b.scaling().is_some()).count();
        if scales_beyond > 0 {
            self.lost.push(Note::loss(
                LossCode::DroppedScale,
                format!("{from}: a scale or offset for {scales_beyond} band(s) it doesn't have (it has {}) left out", self.bands.len()),
            ));
        }
        // So is a no-data value: it isn't the raster's.
        let outside = pam.bands.iter().filter(|b| (b.band == 0 || b.band > self.bands.len()) && b.nodata.is_some()).count();
        if outside > 0 {
            self.lost.push(Note::loss(
                LossCode::DroppedValue,
                format!("{from}: a no-data value for {outside} band(s) it doesn't have (it has {}) left out", self.bands.len()),
            ));
        }
        let mut recompute = false;
        let given_bands = pam.nodata_bands_within(self.bands.len());
        if tiff && given_bands > 0 && given_bands < self.bands.len() && !self.nodata.is_some_and(f64::is_finite) {
            self.lost.push(Note::loss(
                LossCode::DroppedValue,
                format!(
                    "{from}: only {given_bands} of its {} bands give a no-data value: none is applied, so those pixels are read as values",
                    self.bands.len(),
                ),
            ));
        } else if self.nodata.is_none() {
            self.nodata = pam.nodata_within(self.bands.len());
            recompute = self.nodata.is_some();
            // Bands that disagree give none: their no-data pixels are read as values, and said.
            let mut given: Vec<f64> =
                pam.bands.iter().filter(|b| (1..=self.bands.len()).contains(&b.band)).filter_map(|b| b.nodata).collect();
            given.sort_by(f64::total_cmp);
            given.dedup();
            if self.nodata.is_none() && !given.is_empty() {
                let description = if let [rounded] = given.as_slice() {
                    format!(" that round to {rounded} as 64-bit floats")
                } else {
                    let values: Vec<String> = given.iter().take(4).map(|v| v.to_string()).collect();
                    let more = if given.len() > 4 { ", …" } else { "" };
                    format!(" ({}{more})", values.join(", "))
                };
                self.lost.push(Note::loss(
                    LossCode::DroppedValue,
                    format!(
                        "{from}: its bands give different no-data values{description}: none is applied, so those pixels are read as values"
                    ),
                ));
            }
        } else if let Some(own) = self.nodata {
            // The file's own no-data value is kept; a sidecar's other one for its bands is said.
            let mut other: Vec<f64> = pam
                .bands
                .iter()
                .filter(|b| (1..=self.bands.len()).contains(&b.band))
                .filter_map(|b| b.nodata)
                .filter(|v| !(v == &own || (v.is_nan() && own.is_nan())))
                .collect();
            other.sort_by(f64::total_cmp);
            other.dedup();
            if !other.is_empty() {
                let values: Vec<String> = other.iter().take(4).map(|v| v.to_string()).collect();
                let more = if other.len() > 4 { ", …" } else { "" };
                self.lost.push(Note::loss(
                    LossCode::DroppedValue,
                    format!("{from}: its no-data value ({}{more}) isn't the file's own ({own}), which is kept", values.join(", ")),
                ));
            }
        }
        let nd = self.nodata.map(|v| v as f32);
        let valid = move |v: f32| v.is_finite() && nd.is_none_or(|d| v != d);
        let overview = self.overview.is_some();
        // Bands whose attribute table's class names aren't used: the file names their classes.
        let mut unused_tables = 0usize;
        // Worked out before the bands change, as a colour band's take its alpha band's values.
        let (alpha, opaque) = (self.color.alpha(self.bands.len()), alpha_max(&self.data_type));
        let alpha_band = alpha.as_ref().map(|(index, _)| index + 1);
        let palette = matches!(self.color, ColorHint::Palette(_));
        let mut measured: Vec<Option<BandStats>> = (0..self.bands.len())
            .map(|i| {
                let stored = pam.band(i + 1).and_then(|p| p.stats).filter(|_| overview);
                let data = self.bands.get(i).filter(|_| recompute || stored.is_some())?;
                let alpha = alpha.as_ref().filter(|(_, colour)| colour.contains(&i)).and_then(|(a, _)| self.bands.get(*a));
                Some(BandStats::of_band(&data.data, valid, alpha.map(|a| a.data.as_slice()), opaque, stored))
            })
            .collect();
        for (i, band) in self.bands.iter_mut().enumerate() {
            let p = pam.band(i + 1);
            if let Some(d) = p.and_then(|p| p.description.as_ref()) {
                band.name = d.clone();
            }
            if let Some(p) = p.filter(|p| p.accepts_colour(&self.color, palette, alpha_band)) {
                band.rgb_channel = p.rgb_channel();
            }
            // A table's names don't replace those the file's own metadata gave.
            if let Some(p) = p.filter(|p| !p.categories.is_empty()) {
                if p.from_table && !band.classes.is_empty() {
                    unused_tables += 1;
                } else {
                    band.classes = p.categories.clone();
                }
            }
            if let Some(w) = p.and_then(|p| p.wavelength) {
                band.wavelength = Some(w);
            }
            if let Some(stats) = measured.get_mut(i).and_then(Option::take) {
                band.stats = stats;
            }
        }
        if unused_tables > 0 {
            self.lost.push(format!(
                "{from}: {unused_tables} attribute table(s) of class names not read: the file's own metadata names those bands' classes"
            ));
        }
        // The bands' scales and offsets, kept for [`Raster::to_physical`]: a later document's (a
        // sidecar after the file's own tag) replaces an earlier one's for its band, as GDAL's
        // sidecar overrides the file, a scale of 1 with an offset of 0 included (the values are
        // then as stored).
        let given: Vec<(usize, Option<pam::Scaling>)> =
            (0..self.bands.len()).filter_map(|i| pam.band(i + 1).filter(|b| b.gives_scale()).map(|b| (i, b.scaling()))).collect();
        if !given.is_empty() {
            self.scales.resize(self.bands.len(), None);
            for (i, s) in given {
                if let Some(slot) = self.scales.get_mut(i) {
                    *slot = s.map(|s| (s, from.to_string()));
                }
            }
            if self.scales.iter().all(Option::is_none) {
                self.scales.clear();
            }
        }
        self.say_unscaled();
    }

    /// Says, in `lost`, the scales and offsets kept and not applied, each document's with its
    /// count (a scale and an offset that change the values are one each), in place of what was
    /// said before.
    fn say_unscaled(&mut self) {
        let said = std::mem::take(&mut self.unscaled_said);
        self.lost.retain(|l| !said.contains(&l.text));
        let mut counts: Vec<(String, usize)> = Vec::new();
        for (s, from) in self.scales.iter().flatten() {
            let items = usize::from(s.scale != 1.0) + usize::from(s.offset != 0.0);
            match counts.iter_mut().find(|(f, _)| f == from) {
                Some((_, n)) => *n += items,
                None => counts.push((from.clone(), items)),
            }
        }
        for (from, items) in counts {
            let note = pam::not_applied_note(&from, items);
            self.unscaled_said.push(note.text.clone());
            self.lost.push(note);
        }
    }

    /// The bands' scales and offsets [`Raster::apply_pam`] found and [`Raster::to_physical`]
    /// hasn't applied, by band, with where each came from; empty when none is given.
    pub fn pending_scales(&self) -> &[Option<(pam::Scaling, String)>] {
        &self.scales
    }

    /// What [`Raster::to_physical`] would apply now, by band, without applying it: none for a
    /// band it would leave as stored.
    pub fn applicable_scales(&self) -> Vec<Option<pam::Scaling>> {
        let palette = matches!(self.color, ColorHint::Palette(_));
        let alpha = self.color.alpha(self.bands.len()).is_some();
        let taken = |band: &Band, s: &pam::Scaling| unscaled_because(palette, !band.classes.is_empty(), alpha, s).is_none();
        self.bands.iter().zip(&self.scales).map(|(band, given)| given.as_ref().map(|(s, _)| *s).filter(|s| taken(band, s))).collect()
    }

    /// Whether [`Raster::to_physical`] would change a value: some band has a pending scale that is not left as
    /// stored (a colour table, named classes, an alpha band or a scale that can't be applied).
    pub fn has_applicable_scale(&self) -> bool {
        let palette = matches!(self.color, ColorHint::Palette(_));
        let alpha = self.color.alpha(self.bands.len()).is_some();
        self.scales.iter().enumerate().any(|(i, given)| {
            let classes = self.bands.get(i).is_some_and(|b| !b.classes.is_empty());
            given.as_ref().is_some_and(|(scaling, _)| unscaled_because(palette, classes, alpha, scaling).is_none())
        })
    }

    /// Applies the scales and offsets [`Raster::apply_pam`] found, in place: each valid value `v`
    /// of such a band becomes `v × scale + offset`, so the values are in the units the file says
    /// they mean, and the raster is `Float32`. No-data is compared before scaling, as GDAL defines
    /// it: those cells keep the no-data value. Returns one line saying what was applied, for the
    /// caller to say as a plain notice (it isn't a loss); empty when nothing was. A second call
    /// changes nothing.
    ///
    /// Left as stored, and said in `lost` with the band, why, and
    /// [`crate::loss::LossCode::DroppedScale`]: a band whose values are indexes (a colour
    /// table's, or one whose classes are named), every band of a raster with an alpha band (whose
    /// range follows the stored type), and a scale of 0 or a scale or offset that isn't finite.
    /// A value `f32` doesn't hold once scaled is counted in `rounded` (the Zarr reader's rule,
    /// [`pam::Scaling::apply`]); a band that already had values rounded as it was read is marked
    /// in `rounded_some` instead, as the two can be the same cells. A value that lands on the
    /// no-data value becomes no-data, counted and said with
    /// [`crate::loss::LossCode::DroppedValue`].
    ///
    /// The bands are changed where they are, with no second copy; a large band is split across
    /// [`crate::threads`], each value worked out alone, so the result is the same on any count.
    /// Its statistics are worked out again (a reduced overview's from its whole band's, scaled,
    /// unless scaling left some of its values without one). Its work grows with the bands' size
    /// and it doesn't look at Cancel: a caller on the desktop runs it off the UI thread, with the
    /// read it follows.
    pub fn to_physical(&mut self) -> Vec<String> {
        self.to_physical_counted().0
    }

    /// [`Raster::to_physical`], with what scaling took away counted: values that landed on the
    /// no-data value or past `f32`'s range, and nonzero values scaled to 0 (values rounded are
    /// in [`Raster::rounded`]), for a reader that says them itself ([`ScaleCounts::notes`]).
    pub fn to_physical_counted(&mut self) -> (Vec<String>, ScaleCounts) {
        let pending = std::mem::take(&mut self.scales);
        let said = std::mem::take(&mut self.unscaled_said);
        self.lost.retain(|l| !said.contains(&l.text));
        if pending.iter().all(Option::is_none) {
            return (Vec::new(), ScaleCounts::default());
        }
        let n = self.bands.len();
        let alpha = self.color.alpha(n);
        let palette = matches!(self.color, ColorHint::Palette(_));
        let whole = !self.data_type.starts_with("Float");
        let nd = self.nodata.map(|v| v as f32);
        let (mut applied, mut refused) = (Vec::new(), Vec::new());
        let mut applied_scales = vec![None; n];
        let (mut landed, mut overflowed, mut underflowed) = (0u64, 0u64, 0u64);
        let opaque = alpha_max(&self.data_type);
        for (i, given) in pending.into_iter().enumerate().take(n) {
            let Some((scaling, from)) = given else { continue };
            let Some(band) = self.bands.get_mut(i) else { continue };
            if let Some(why) = unscaled_because(palette, !band.classes.is_empty(), alpha.is_some(), &scaling) {
                refused.push(scale_refused(&from, i, scaling, why));
                continue;
            }
            let counts = scale_values(&mut band.data, scaling, whole, nd);
            if let Some(slot) = applied_scales.get_mut(i) {
                *slot = Some(scaling);
            }
            if counts.rounded > 0 {
                let before = self.rounded.get(i).copied().unwrap_or(0);
                self.rounded.resize(n, 0);
                if before > 0 {
                    // The cells rounded as they were read may be among those scaling rounds: the
                    // band holds some, how many isn't known.
                    self.rounded_some.resize(n, false);
                    if let Some(mark) = self.rounded_some.get_mut(i) {
                        *mark = true;
                    }
                }
                if let Some(c) = self.rounded.get_mut(i) {
                    *c = if before > 0 { 0 } else { counts.rounded };
                }
                if self.rounded.iter().all(|c| *c == 0) {
                    self.rounded.clear();
                }
            }
            landed += counts.landed;
            overflowed += counts.overflowed;
            underflowed += counts.underflowed;
            applied.push(scale_applied(&from, i, scaling));
            // Its statistics, again: an overview's range, mean and spread from its whole band's,
            // unless scaling took some of its values away.
            let stored = (self.overview.is_some() && counts.removed() == 0).then(|| scaled_stats(&band.stats, scaling, nd)).flatten();
            let valid = move |v: f32| v.is_finite() && nd.is_none_or(|d| v != d);
            let stats = self.bands.get(i).map(|b| BandStats::of_band(&b.data, valid, None, opaque, stored));
            if let (Some(stats), Some(band)) = (stats, self.bands.get_mut(i)) {
                band.stats = stats;
            }
        }
        self.lost.extend(refused);
        let counts = ScaleCounts { rounded: 0, landed, overflowed, underflowed };
        self.lost.extend(counts.notes());
        if applied.is_empty() {
            return (Vec::new(), counts);
        }
        self.data_type = "Float32".to_string();
        self.in_physical_units = true;
        self.applied_scales = applied_scales;
        // Its values are no longer a few bits a sample (a 1-bit band isn't black and white now).
        self.sample_bits = None;
        applied.push("values in physical units, Float32".to_string());
        (vec![applied.join(", ")], counts)
    }

    /// Longitude/latitude bounds, from points along the grid's edges.
    fn compute_extent(&self) -> Extent {
        extent_of(&self.transform, &self.transformer, self.width, self.height)
    }

    /// Refuses a raster with no coordinates, for the tools that would give their result a place
    /// on the ground (the result of georeferencing it first is another matter).
    pub fn require_coordinates(&self) -> std::result::Result<(), String> {
        if self.georeferenced {
            Ok(())
        } else {
            Err(format!("{} has no coordinates: georeference it first (raster.georeference, with the Imagery extension on)", self.name))
        }
    }

    /// The same coordinate requirement with a readable coded diagnostic for command callers.
    pub fn require_coordinates_coded(&self) -> std::result::Result<(), String> {
        self.require_coordinates().map_err(|detail| {
            crate::error::ErrorCode::MissingGeoreferencing.message(format!(
                "The raster '{}' has no map location. Georeference it before using it in this operation.\n\n{detail}",
                self.name
            ))
        })
    }

    /// This raster as a scan: its pixels with no coordinates, as `"as": "scan"` opens a picture.
    pub fn into_scan(mut self) -> Result<Raster> {
        if self.georeferenced {
            // Its pixels no longer follow the file's own grid, so no grid read may pair with them.
            #[cfg(not(target_arch = "wasm32"))]
            {
                self.source_file = None;
            }
            self.crs = Crs::LonLat;
            self.transformer = self.crs.transformer().map_err(DataError::Format)?;
            self.transform = unreferenced(self.width, self.height);
            self.georeferenced = false;
            self.extent = self.compute_extent();
            if self.extent.is_empty() {
                return Err(DataError::Format("the picture's location couldn't be worked out".into()));
            }
        }
        Ok(self)
    }

    /// The size of the whole file in its own pixels: what an `overview` read stands for (or the pixels held), with the
    /// sides swapped for a scan turned by its EXIF orientation, which is drawn the other way round.
    pub fn file_size(&self) -> (u32, u32) {
        let (w, h) = self.overview.unwrap_or((self.width, self.height));
        oriented_size(self.scan_orientation.unwrap_or(Orientation::NoTransforms), w, h)
    }

    /// Maps control points in file order to the samples held in display order.
    pub fn file_grid(&self) -> SampleGrid {
        SampleGrid { width: self.width, height: self.height, orientation: self.scan_orientation.unwrap_or(Orientation::NoTransforms) }
    }

    /// The same grid as drawn, for operations on its map coordinates.
    pub fn display_grid(&self) -> SampleGrid {
        SampleGrid { orientation: Orientation::NoTransforms, ..self.file_grid() }
    }

    /// A click on the displayed image in the original file's pixel coordinates.
    /// The upper-left corner is (0, 0) and pixel centres are at half integers.
    pub fn file_position(&self, col: f64, row: f64) -> (f64, f64) {
        // Sampling precedes the turn. Undo it on the same grid, including the
        // last partial cell, before scaling back to the file as the fit does.
        let (x, y) = to_stored(self.file_grid().orientation, f64::from(self.width), f64::from(self.height), col, row);
        let (sx, sy) = self.file_pixels();
        let (ox, oy) = self.file_origin();
        (x * sx + ox, y * sy + oy)
    }

    /// The displayed column and row of a point given in the original file's pixels: the way back of
    /// [`Raster::file_position`], for drawing a control point on the image.
    pub fn display_position(&self, file_col: f64, file_row: f64) -> (f64, f64) {
        let (sx, sy) = self.file_pixels();
        let (ox, oy) = self.file_origin();
        let (x, y) = ((file_col - ox) / sx, (file_row - oy) / sy);
        from_stored(self.file_grid().orientation, f64::from(self.width), f64::from(self.height), x, y)
    }

    /// Whether this scan's box is for the EXIF-oriented pixels (#5100).
    pub fn scan_exif(&self) -> bool {
        self.file_grid().orientation != Orientation::NoTransforms
    }

    /// The original file grid for a turned, mirrored or reduced JPEG.
    pub fn scan_mapping(&self) -> Option<ScanExif> {
        let orientation = self.scan_orientation?;
        let reduction = self.overview.map(|(w, h)| (w, h, self.step));
        (orientation != Orientation::NoTransforms || reduction.is_some())
            .then_some(ScanExif { orientation: orientation.to_exif(), reduction })
    }

    /// The embedded GeoTIFF already holds the displayed pixels. Only their
    /// correspondence to control points in the JPEG needs restoring.
    pub fn with_scan_mapping(mut self, mapping: ScanExif) -> Result<Raster> {
        self.scan_orientation =
            Some(Orientation::from_exif(mapping.orientation).ok_or_else(|| DataError::Format("invalid saved JPEG orientation".into()))?);
        if let Some((w, h, step)) = mapping.reduction {
            let size = self.overview.unwrap_or((self.width, self.height));
            if step == 0 || (w.div_ceil(step), h.div_ceil(step)) != size {
                return Err(DataError::Format("the saved scan size does not match the embedded raster".into()));
            }
            self.step = self.step.checked_mul(step).ok_or_else(|| DataError::Format("invalid saved scan step".into()))?;
            self.overview = Some((w, h));
        }
        Ok(self)
    }

    /// Reopen in the pixel order the saved box was chosen for. Even the aspect ratio
    /// of a scan cannot tell us about a mirror or a half turn.
    pub fn into_saved_scan(self, bbox: [f64; 4], exif: Option<ScanExif>) -> Result<Raster> {
        let mut scan = self.into_scan()?;
        if let Some(saved) = exif {
            // A linked JPEG can change its tag without changing dimensions.
            // Its step, unlike its orientation, follows the current memory budget.
            if scan.scan_orientation.map(|o| o.to_exif()) != Some(saved.orientation) {
                return Err(DataError::Format(
                    "the JPEG orientation changed since placement: restore the original file or add it again".into(),
                ));
            }
        } else {
            scan.restore_stored_pixels()?;
        }
        scan.place(bbox)?;
        Ok(scan)
    }

    /// A north-up world file and an older scan placement both address the stored pixels.
    /// Follow each permutation cycle once in all bands together, using one bit per pixel
    /// in place of a second raster. A cancelled placement returns the original scan.
    fn restore_stored_pixels(&mut self) -> Result<()> {
        if !self.scan_exif() {
            return Ok(());
        }
        let (w, h) = (self.width as usize, self.height as usize);
        let len = w.checked_mul(h).ok_or_else(|| no_memory(w, h))?;
        if self.bands.iter().any(|b| b.data.len() != len) {
            return Err(DataError::Format("the scan's bands don't match its size".into()));
        }
        let orientation = self.file_grid().orientation;
        let (sw, sh) = oriented_size(orientation, self.width, self.height);
        // Each index in the cycle maps to a pixel of the same checked grid, so
        // both its bit and its sample are in bounds even for rectangular turns.
        crate::progress::check()?;
        let mut seen = filled(len.div_ceil(8), 1, 0u8)?;
        let next = |i: usize| {
            let (x, y) = to_stored(orientation, w - 1, h - 1, i % w, i / w);
            y * sw as usize + x
        };
        let outside = || DataError::Format("the scan's orientation maps a pixel outside the image".into());
        // Visit each pixel once on the way out and, if cancelled, once on the way back.
        let mut mark = |i: usize, visited: bool| -> Result<bool> {
            let byte = seen.get_mut(i / 8).ok_or_else(outside)?;
            let mask = 1 << (i % 8);
            if (*byte & mask != 0) == visited {
                return Ok(false);
            }
            *byte ^= mask;
            Ok(true)
        };
        let mut swap = |a, b| -> Result<()> {
            if a >= len || b >= len {
                return Err(outside());
            }
            for band in &mut self.bands {
                band.data.swap(a, b);
            }
            Ok(())
        };
        // A rectangular turn can have a single very long cycle. Check both
        // inside a cycle and across already visited positions.
        const BATCH: usize = 8192;
        // The enclosing read owns the progress count. Only check for cancellation here.
        let mut pending = 0;
        let mut started = 0;
        let moved = (|| {
            for start in 0..len {
                if start != 0 && start % BATCH == 0 {
                    crate::progress::check()?;
                }
                started = start + 1;
                let mut i = start;
                while mark(i, true)? {
                    i = next(i);
                    if i != start {
                        swap(start, i)?;
                    }
                    pending += 1;
                    if pending == BATCH {
                        crate::progress::check()?;
                        pending = 0;
                    }
                }
            }
            crate::progress::check()
        })();
        if let Err(e) = moved {
            // Each visited position sent its sample to next(i). Pull it back
            // along the same edges, including a partially completed cycle.
            for start in 0..started {
                let mut i = start;
                while mark(i, false)? {
                    let dest = next(i);
                    if dest != start {
                        swap(i, dest)?;
                    }
                    i = dest;
                }
            }
            return Err(e);
        }
        (self.width, self.height) = (sw, sh);
        self.overview = self.overview.map(|(w, h)| oriented_size(orientation, w, h));
        self.scan_orientation = Some(Orientation::NoTransforms);
        Ok(())
    }

    /// Stretches a scan over a longitude/latitude box (west, south, east, north), as the
    /// `raster.georeference` extent does. It stays marked as not georeferenced.
    pub fn place(&mut self, bbox: [f64; 4]) -> Result<()> {
        let [w, s, e, n] = bbox;
        if self.georeferenced {
            return Err(DataError::Format("only a raster with no coordinates can be placed".into()));
        }
        if !(bbox.iter().all(|v| v.is_finite()) && w < e && s < n) {
            return Err(DataError::Format("the box is [west, south, east, north]".into()));
        }
        let old = self.transform;
        self.transform = GeoTransform {
            origin_x: w,
            origin_y: n,
            pixel_width: (e - w) / f64::from(self.width),
            pixel_height: -(n - s) / f64::from(self.height),
        };
        let extent = self.compute_extent();
        if !self.transform.is_valid() || extent.is_empty() {
            self.transform = old;
            return Err(DataError::Format("the scan's location couldn't be worked out".into()));
        }
        self.extent = extent;
        Ok(())
    }

    /// How many of the file's pixels one pixel read spans, across and down: exactly `step` for
    /// every `step`-th pixel, an overview's size over the file's, else 1. (`overview` stays the
    /// size of what was read in the file's pixels, the file's or a part's, which `step` needn't
    /// divide, so a reader at a step goes by `step`.)
    pub fn file_pixels(&self) -> (f64, f64) {
        if self.step > 1 {
            return (f64::from(self.step), f64::from(self.step));
        }
        let (full_w, full_h) = self.overview.unwrap_or((self.width, self.height));
        (f64::from(full_w) / f64::from(self.width.max(1)), f64::from(full_h) / f64::from(self.height.max(1)))
    }

    /// Where this raster's top-left corner lies in the file's pixels: the origin of
    /// [`Raster::file_pixels`]. A grid of posts read at a step centers each cell on its post, so
    /// the corner is `(step - 1) / 2` file pixels before the first post's own; otherwise 0.
    pub fn file_origin(&self) -> (f64, f64) {
        if self.posts && self.step > 1 {
            let o = -(f64::from(self.step) - 1.0) / 2.0;
            return (o, o);
        }
        (0.0, 0.0)
    }

    /// For other crates' tests: [`Raster::read_at_step`] of a grid of posts, as the SRTM and
    /// DTED readers mark one.
    #[doc(hidden)]
    pub fn posts_read_at_step(self, step: u32, full: (u32, u32)) -> Raster {
        let mut r = self.read_at_step(step, full);
        r.posts = true;
        r
    }

    /// This raster, made of the same pixels as `from` on another grid, as the file's pixels see them:
    /// read at the same step, of the same file, so a pixel of either is the same place in the file.
    /// `from` must have this raster's width and height: nothing checks it, and the file grid would
    /// describe pixels these don't match.
    pub fn with_file_grid_of(mut self, from: &Raster) -> Raster {
        (self.step, self.overview, self.posts) = (from.step, from.overview, from.posts);
        self.scan_orientation = from.scan_orientation;
        self
    }

    /// As [`Self::with_file_grid_of`] when copied in file order for a north-up fit.
    pub fn with_stored_grid_of(mut self, from: &Raster) -> Raster {
        self.step = from.step;
        self.posts = from.posts;
        self.overview = from.overview.map(|(w, h)| oriented_size(from.file_grid().orientation, w, h));
        self.scan_orientation = from.scan_orientation.map(|_| Orientation::NoTransforms);
        self
    }

    /// For other crates' tests: this raster as if read at every `step`-th pixel of a file of
    /// `full` pixels, as the readers mark one read within the memory budget.
    #[doc(hidden)]
    pub fn read_at_step(mut self, step: u32, full: (u32, u32)) -> Raster {
        self.step = step.max(1);
        self.overview = Some(full);
        self
    }

    /// A scan placed by its world file, in `crs`: georeferenced. The world file speaks of the
    /// file's pixels, so a scan read at a reduced size keeps its place with pixels as much
    /// larger. A rotated, skewed or mirrored one is resampled north up, as a rotated GeoTIFF is,
    /// keeping its bands' names, classes and wavelengths. When it can't be placed (it would lie
    /// nowhere it can be drawn, or be too large turned), the scan comes back unchanged with why.
    pub fn placed_by_world_file(self, wf: &world::WorldFile, crs: Crs) -> std::result::Result<Raster, (Box<Raster>, String)> {
        self.placed_by_world_file_within(wf, crs, max_samples())
    }

    /// [`Raster::placed_by_world_file`], turned within `max` samples: a share of them, for one of
    /// several rasters read together (a PDF's layers).
    pub fn placed_by_world_file_within(
        mut self,
        wf: &world::WorldFile,
        crs: Crs,
        max: usize,
    ) -> std::result::Result<Raster, (Box<Raster>, String)> {
        if self.georeferenced {
            return Err((Box::new(self), "only a raster with no coordinates can be placed".into()));
        }
        let (sx, sy) = self.file_pixels();
        // The world file always refers to the original grid, even when applied
        // separately to a JPEG already opened as a scan.
        let (w, h) = self.file_grid().size();
        let (affine, transformer) = match world_placement(wf, crs, w, h, (sx, sy)) {
            Ok(placed) => placed,
            Err(why) => return Err((Box::new(self), why)),
        };
        let mut r = if wf.is_north_up() {
            if let Err(e) = self.restore_stored_pixels() {
                return Err((Box::new(self), e.to_string()));
            }
            self.transform = GeoTransform { origin_x: affine[0], origin_y: affine[3], pixel_width: affine[1], pixel_height: affine[5] };
            self.crs = crs;
            self.transformer = transformer;
            self.extent = self.compute_extent();
            self
        } else {
            // The bands are only read, so a picture that can't be turned comes back as it was.
            let data: Vec<&[f32]> = self.bands.iter().map(|b| b.data.as_slice()).collect();
            let (data, ow, oh, t) = match north_up_from(&data, self.file_grid(), affine, max) {
                Ok(turned) => turned,
                Err(e) => return Err((Box::new(self), e.to_string())),
            };
            let mut r = match Raster::new(self.name.clone(), ow, oh, data, t, crs, self.nodata, self.color.clone(), self.data_type.clone())
            {
                Ok(r) => r,
                Err(e) => return Err((Box::new(self), e.to_string())),
            };
            // Each band keeps all it was but its pixels and their statistics.
            for (new, mut old) in r.bands.iter_mut().zip(std::mem::take(&mut self.bands)) {
                old.data = std::mem::take(&mut new.data);
                old.stats = new.stats.clone();
                *new = old;
            }
            // A picture read at a reduced size still says so, as a turned GeoTIFF does, with the
            // size the whole file has turned at its own resolution (its corners turned, over a
            // cell of its pixels' area, as `north_up` sizes a grid).
            let [_, xc, xr, _, yc, yr] = wf.affine();
            let file_cell = (xc * yr - xr * yc).abs().sqrt();
            r.overview = self.overview.map(|(fw, fh)| {
                let (fw, fh) = oriented_size(self.file_grid().orientation, fw, fh);
                turned_size([xc, xr, yc, yr], fw, fh)
            });
            // Each turned cell is exactly `step` of the file's pixels across, unless the turned
            // grid had to be made coarser to fit; then the sizes' ratio is the scale.
            let exact = (r.transform.pixel_width.abs() / (f64::from(self.step) * file_cell) - 1.0).abs() < 1e-9;
            r.step = if exact { self.step } else { 1 };
            (r.source, r.lost, r.copyright) = (self.source, self.lost, self.copyright);
            r.white_is_zero = self.white_is_zero;
            (r.sample_bits, r.in_physical_units) = (self.sample_bits, self.in_physical_units);
            r.applied_scales = self.applied_scales;
            (r.rounded, r.rounded_some) = (self.rounded, self.rounded_some);
            // Its bands are the file's, turned: the scales they keep, and that they aren't applied.
            (r.scales, r.unscaled_said) = (self.scales, self.unscaled_said);
            r
        };
        r.georeferenced = true;
        // Placement after decoding has the same notice policy as opening with the sidecar.
        r.lost.retain(|n| n.loss != Some(crate::loss::LossCode::DroppedPhotoPosition));
        Ok(r)
    }

    /// Longitude/latitude bounds.
    pub fn extent(&self) -> Extent {
        self.extent
    }

    pub fn transformer(&self) -> &Transformer {
        &self.transformer
    }

    pub fn band_count(&self) -> usize {
        self.bands.len()
    }

    /// Whether band `b` holds values rounded when its source was read: counted in `rounded`, or
    /// marked in `rounded_some` with no count.
    pub fn band_rounded(&self, b: usize) -> bool {
        self.rounded.get(b).is_some_and(|n| *n > 0) || self.rounded_some.get(b).copied().unwrap_or(false)
    }

    /// Marks this raster, made from part of `src` band for band (a clip, a pixel edit, a
    /// resample), as holding some of `src`'s rounded values, how many unknown: the bands of `src`
    /// that held any are marked, and the count, which was `src`'s whole, isn't kept.
    pub fn keep_rounded_mark(&mut self, src: &Raster) {
        self.keep_rounded_marks(std::iter::once(src));
    }

    /// As [`Raster::keep_rounded_mark`], for a raster made from parts of several (a mosaic): a
    /// band is marked when any source's band of that number held rounded values.
    pub fn keep_rounded_marks<'a>(&mut self, srcs: impl IntoIterator<Item = &'a Raster>) {
        let mut marks = vec![false; self.band_count()];
        for src in srcs {
            marks.iter_mut().enumerate().for_each(|(b, m)| *m |= src.band_rounded(b));
        }
        self.rounded = Vec::new();
        self.rounded_some = if marks.contains(&true) { marks } else { Vec::new() };
    }

    /// The cells of `band` drawn see-through, by their place (row by row): `band` is a colour
    /// band of a raster with alpha ([`ColorHint::alpha`]) and the cell's alpha draws it so
    /// ([`see_through`]). Its statistics leave them out. `None` when the band has no such cells
    /// to have: no alpha, or the alpha band or a band of data beside the colours.
    pub fn see_through_cells(&self, band: usize) -> Option<impl Fn(usize) -> bool + Sync + '_> {
        let (a, colour) = self.color.alpha(self.bands.len())?;
        let alpha = &self.bands.get(a).filter(|_| colour.contains(&band))?.data;
        let opaque = alpha_max(&self.data_type);
        Some(move |i: usize| alpha.get(i).is_none_or(|&v| see_through(v, self.is_valid(v), opaque)))
    }

    /// Whether a value is a real measurement (not no-data or NaN).
    pub fn is_valid(&self, v: f32) -> bool {
        // Compared in f32, as the pixels (and the statistics) are: a no-data value such as
        // -3.4e38 or -9999.1 isn't exactly representable in f32.
        v.is_finite() && self.nodata.is_none_or(|d| v != d as f32)
    }

    /// The value of `band` at pixel (`col`, `row`), unless it is no-data or outside the grid.
    pub fn value(&self, band: usize, col: i64, row: i64) -> Option<f32> {
        if col < 0 || row < 0 || col >= self.width as i64 || row >= self.height as i64 {
            return None;
        }
        let v = *self.bands.get(band)?.data.get(row as usize * self.width as usize + col as usize)?;
        self.is_valid(v).then_some(v)
    }

    /// The pixel under a longitude/latitude point.
    pub fn pixel_at(&self, lonlat: Coord) -> Option<(i64, i64)> {
        self.pixel_at_world(self.transformer.from_lonlat(lonlat)?)
    }

    /// The fractional column and row under a longitude/latitude point, on or off the raster.
    pub fn pixel_position(&self, lonlat: Coord) -> Option<(f64, f64)> {
        let (col, row) = self.transform.to_pixel(self.transformer.from_lonlat(lonlat)?);
        Some((self.wrap_col(col), row))
    }

    /// The pixel under a place in the raster's own system.
    pub fn pixel_at_world(&self, w: Coord) -> Option<(i64, i64)> {
        self.pixel_at_world_on(w, self.transform, (self.width, self.height))
    }

    /// Pixel lookup on the original grid of a raster held at an overview.
    pub fn pixel_at_world_on(&self, w: Coord, transform: GeoTransform, (width, height): (u32, u32)) -> Option<(i64, i64)> {
        let (c, r) = transform.to_pixel(w);
        let c = self.wrap_col_on(c, transform, width).floor();
        let r = r.floor();
        (c >= 0.0 && r >= 0.0 && c < f64::from(width) && r < f64::from(height)).then_some((c as i64, r as i64))
    }

    /// A column off a geographic grid moved round by whole turns of 360° onto it, when that
    /// lands on it: a grid stored from 0 to 360° has the place at -100° at its 260° column.
    /// Any other column is returned as it is.
    pub fn wrap_col(&self, c: f64) -> f64 {
        self.wrap_col_on(c, self.transform, self.width)
    }

    fn wrap_col_on(&self, c: f64, transform: GeoTransform, width: u32) -> f64 {
        let w = f64::from(width);
        if (0.0..w).contains(&c) || !self.transformer.is_geographic() {
            return c;
        }
        let turn = 360.0 / transform.pixel_width.abs();
        let wrapped = c.rem_euclid(turn);
        if wrapped < w { wrapped } else { c }
    }

    /// The columns a whole turn of 360° spans, on a grid whose system puts a longitude past 180° a
    /// turn away from the same place's within -180..180°: a geographic one, and Web Mercator.
    /// `None` for any other, whose projection gives one place for both.
    pub fn turn_cols(&self) -> Option<f64> {
        let turn = match self.crs {
            Crs::WebMercator => std::f64::consts::TAU * rustgis_geom::MERCATOR_R,
            _ if self.transformer.is_geographic() => 360.0,
            _ => return None,
        };
        Some(turn / self.transform.pixel_width.abs())
    }

    /// Whether the last column repeats the first, the same ground a whole turn round: a world grid
    /// in degrees or in Web Mercator whose cells are centred on -180° and on 180° (edge centres one
    /// turn apart within coordinate-rounding tolerance, matching [`Raster::edge_cols`]). Counted in
    /// the file's columns, not those of an overview of it.
    pub fn repeats_column(&self) -> bool {
        let file_w = f64::from(self.overview.map_or(self.width, |o| o.0));
        if file_w < 2.0 {
            return false;
        }
        let sx = self.file_pixels().0;
        self.turn_cols().is_some_and(|turn| {
            let file_turn = turn * sx;
            let tol = (file_turn * 1e-9).min(0.01);
            ((file_w - file_turn) - 1.0).abs() <= tol
        })
    }

    /// The other of the two columns that hold the same ground ([`Raster::repeats_column`]), for
    /// `col` one of them. `None` on an overview, whose edge columns hold other ground too.
    pub fn repeated_col(&self, col: i64) -> Option<i64> {
        let last = i64::from(self.width) - 1;
        let other = match col {
            0 => last,
            c if c == last => 0,
            _ => return None,
        };
        (self.overview.is_none() && self.repeats_column()).then_some(other)
    }

    /// How far past the grid's west or east edge, in columns, a point is still taken as on it, a
    /// rounding away: in a system in degrees or metres about 4 cm at the equator, and in any no more
    /// than a hundredth of a column. A world grid's edges are often given to the centimetre
    /// (20037508.34 m, 3 mm short of 180° in Web Mercator).
    pub fn edge_cols(&self) -> f64 {
        let round = if self.transformer.is_geographic() { 360.0 } else { std::f64::consts::TAU * rustgis_geom::MERCATOR_R };
        (round * 1e-9 / self.transform.pixel_width.abs()).min(0.01)
    }

    /// The width in columns of a geographic grid spanning exactly one turn of 360°, whose columns
    /// go round (its last is next to its first); `None` for any other grid. Its span is compared,
    /// rather than truncating `360 / pixel_width`: a regional grid can end partway through that
    /// column. The map's relief and [`Raster::bilinear`] both read across the seam by it.
    pub fn full_turn_width(&self) -> Option<i64> {
        let span = f64::from(self.width) * self.transform.pixel_width.abs();
        (self.transformer.is_geographic() && (span - 360.0).abs() <= 360.0 * 16.0 * f64::EPSILON).then_some(i64::from(self.width))
    }

    /// The value of `band` at a longitude/latitude point, read bilinearly between the four cell
    /// centres around it, in the raster's own system: the nearest cell's where one of the four is
    /// no-data or off the grid, and `None` where that one is too. A grid stored from 0 to 360° is
    /// read at a western longitude in its columns past 180° ([`Raster::wrap_col`]), and a Web
    /// Mercator one at a longitude a turn round where it has that place and not the one given
    /// (#4593); a geographic grid spanning exactly one turn is read across its seam, between its
    /// last column and its first, as the map draws it. A point on the grid's west or east edge
    /// ([`Raster::edge_cols`]), as 180° is on a world grid, is on it. On a grid whose last column
    /// repeats its first ([`Raster::repeats_column`]), a cell of one of them with no data takes the
    /// other's value (#4853). The elevation profiles read this (`profile.*`, and a layout's profiles
    /// beside a map frame, #2863).
    pub fn bilinear(&self, band: usize, lonlat: Coord) -> Option<f64> {
        let w = self.transformer.from_lonlat(lonlat)?;
        let (x, y) = self.transform.to_pixel(w);
        // Off the grid, the same place whole turns round, where the grid has it. One on its west or
        // east edge, or a rounding past it, is on it. (Not so its top and bottom: Web Mercator puts
        // every place past 85.05° on those of a world grid.)
        let edge = self.edge_cols();
        let on_grid = |x: &f64| (-edge..=f64::from(self.width) + edge).contains(x);
        let turned = |turn: f64| [x.rem_euclid(turn), x.rem_euclid(turn) - turn].into_iter().find(on_grid);
        // One turn wide: its columns go round, so its two edges are one place.
        let full = self.full_turn_width();
        let x = match full {
            Some(w) => x.rem_euclid(w as f64),
            None if on_grid(&x) => x,
            None => self.turn_cols().and_then(turned).unwrap_or(x),
        };
        let read = |x: f64| {
            // The nearest column, read where the four cells don't all have a value: the edge's is
            // the one inside it.
            let near = (x - 0.5).round() as i64;
            let near = if full.is_none() && on_grid(&x) { near.clamp(0, (i64::from(self.width) - 1).max(0)) } else { near };
            let (x, y) = (x - 0.5, y - 0.5);
            let (c0, r0) = (x.floor() as i64, y.floor() as i64);
            let (fx, fy) = (x - c0 as f64, y - r0 as f64);
            let v = |c: i64, r: i64| {
                let c = full.map_or(c, |w| if c < 0 || c >= w { c.rem_euclid(w) } else { c });
                let value = self.value(band, c, r);
                value.or_else(|| self.value(band, self.repeated_col(c)?, r)).map(f64::from)
            };
            match (v(c0, r0), v(c0 + 1, r0), v(c0, r0 + 1), v(c0 + 1, r0 + 1)) {
                (Some(a), Some(b), Some(c), Some(d)) => {
                    Some(a * (1.0 - fx) * (1.0 - fy) + b * fx * (1.0 - fy) + c * (1.0 - fx) * fy + d * fx * fy)
                }
                _ => v(near, y.round() as i64),
            }
        };
        // An overview of a grid that repeats a column has both in cells wider than they are: no data
        // in one, and the same place is read a turn round, where the overview has it.
        read(x).or_else(|| {
            let turn = self.turn_cols().filter(|_| self.overview.is_some() && self.repeats_column())?;
            [x - turn, x + turn].into_iter().find(on_grid).and_then(read)
        })
    }

    /// Cell size in the raster's units (x, y).
    pub fn cell_size(&self) -> (f64, f64) {
        (self.transform.pixel_width.abs(), self.transform.pixel_height.abs())
    }

    /// Ground size of a pixel in metres (approximate for geographic rasters).
    pub fn cell_size_m(&self) -> (f64, f64) {
        self.cell_size_m_on(&self.extent)
    }

    /// Ground size of a pixel in metres whatever the system's unit: [`Raster::cell_size_m`] with
    /// a projected system's unit (a foot, a US survey foot) turned into metres, for lengths and
    /// areas given in metres (#3346). `cell_size_m` keeps that unit: slope, aspect and hillshade
    /// take heights in the coordinates' unit.
    pub fn cell_size_ground_m(&self) -> (f64, f64) {
        let (x, y) = self.cell_size_m();
        let unit = if self.crs.is_geographic() { 1.0 } else { self.crs.metres_per_unit() };
        (x * unit, y * unit)
    }

    /// [`Raster::cell_size_m`] as on `ground` (longitude/latitude): a cell of a geographic raster
    /// measured at its middle's latitude, as a raster covering that ground measures its cells. A
    /// part of a raster measures its cells so as the whole of it does.
    pub fn cell_size_m_on(&self, ground: &Extent) -> (f64, f64) {
        let (x, y) = self.cell_size();
        if self.crs.is_geographic() {
            let lat = ground.center().y.to_radians().cos().abs().max(0.01);
            (x * 111_320.0 * lat, y * 110_574.0)
        } else {
            (x, y)
        }
    }

    /// Whether the raster's native first axis is north/south (for example `+axis=neu`), so
    /// latitude varies across columns rather than rows.
    pub fn mercator_north_first(&self) -> bool {
        self.transformer.axis_directions()[0].1 != 0.0
    }

    /// Ground cell size `(dx, dy)` at `row`'s centre for a Mercator raster: the stored cell size
    /// multiplied by [`Crs::mercator_ground_scale`] at that row's centre latitude. `None` for any
    /// non-Mercator coordinate system or a row whose latitude cannot be found.
    pub fn mercator_row_cell_size(&self, row: usize) -> Option<(f64, f64)> {
        let (x, y) = self.cell_size();
        let at = self.transform.to_world(f64::from(self.width) * 0.5, row as f64 + 0.5);
        let lat = self.transformer.to_lonlat_unnoted(at)?.y;
        let scale = self.crs.mercator_ground_scale(lat)?;
        Some((x * scale, y * scale))
    }

    /// Ground cell size `(dx, dy)` at `col`'s centre for a north-first Mercator raster (such as
    /// `+axis=neu`), where latitude varies across columns. `None` for any non-Mercator coordinate
    /// system or a column whose latitude cannot be found.
    pub fn mercator_col_cell_size(&self, col: usize) -> Option<(f64, f64)> {
        let (x, y) = self.cell_size();
        let at = self.transform.to_world(col as f64 + 0.5, f64::from(self.height) * 0.5);
        let lat = self.transformer.to_lonlat_unnoted(at)?.y;
        let scale = self.crs.mercator_ground_scale(lat)?;
        Some((x * scale, y * scale))
    }
}

/// Reads a raster file by path: a picture with a world file beside it placed by it (#2075).
pub fn read_path(path: &Path) -> Result<Raster> {
    read_path_placing(path, true, None)
}

/// [`read_path_with`] without the world file beside a picture, or a PDF page's own coordinates:
/// the picture as the file holds it,
/// for one opened as a scan (`"as": "scan"`, or a layer laid over a placement reopened), so a
/// world file that is there, or turns up later, doesn't place or resample it. A GDAL file's
/// `subdataset` and `crs`, a Zarr store's variable, are read as [`read_path_with`] reads them.
pub fn read_path_unplaced(path: &Path, subdataset: Option<&str>, crs: Option<&str>) -> Result<Raster> {
    read_path_with_placing(path, subdataset, crs, false)
}

/// A GeoTIFF's `bytes` (named `file_name`) read as [`read_path`] reads a file with its `.aux.xml`
/// sidecar `pam` beside it: the sidecar's no-data keeps those pixels out of the rounded count, and
/// its band names and statistics are applied. For a GeoTIFF taken out of an archive.
pub fn read_tiff_with_sidecar(file_name: &str, bytes: &[u8], pam: Option<&pam::Pam>) -> Result<Raster> {
    let name = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
    // Neither `"crs"` nor `"as": "scan"` reaches a member: what does is said (#4500).
    let mut r =
        geotiff::read_with_pam(std::io::Cursor::new(bytes), name, pam).map_err(|e| geotiff::ways_out_instead(e, geotiff::IN_A_ZIP))?;
    if let Some(p) = pam {
        r.apply_tiff_pam(p);
    }
    Ok(r)
}

/// [`read_path`], applying a picture's world file when `world` is true.
fn read_path_placing(path: &Path, world: bool, crs: Option<&str>) -> Result<Raster> {
    read_path_placing_in(path, world, crs, true, &grads::Pick::default())
}

/// [`read_path_placing`], with or without the Arc/Info grid route (`grids`): a caller that can't check a grid's files
/// before they are opened asks for none, so a folder is then what it was before that route, whatever it holds.
/// `pick` is the grid read of a GrADS descriptor, and nothing to any other file.
fn read_path_placing_in(path: &Path, world: bool, crs: Option<&str>, grids: bool, pick: &grads::Pick) -> Result<Raster> {
    // An Arc/Info binary grid: its folder, or its `hdr.adf` (#4633). Before any reader chosen by a name's
    // suffix: a folder called `rain.json`, `x.gpkg` or `elevation.parquet` is still a folder holding a grid.
    #[cfg(not(target_arch = "wasm32"))]
    if grids && let Some(read) = aig::read_path(path) {
        return read;
    }
    #[cfg(target_arch = "wasm32")]
    let _ = grids;
    // A GeoPackage: its first raster table, as `read_path_with` reads one by name.
    if is_gpkg_name(&path.to_string_lossy()) {
        #[cfg(not(target_arch = "wasm32"))]
        return gpkg::read_path(path, None);
        #[cfg(target_arch = "wasm32")]
        return Err(DataError::Unsupported(GPKG_RASTER_DESKTOP_ONLY.into()));
    }
    // A Zarr store is a folder: its first variable.
    #[cfg(not(target_arch = "wasm32"))]
    if zarr::is_store(path) {
        return zarr::read_dir(path, "", None);
    }
    // A File Geodatabase raster dataset (stored in a `.gdb` folder): read through GDAL 3.7+.
    if crate::source::is_gdb_name(&path.to_string_lossy()) {
        #[cfg(not(target_arch = "wasm32"))]
        return read_converted(path, &gdal::convert(path, None, crs)?);
        #[cfg(target_arch = "wasm32")]
        return Err(DataError::Format(format!(
            "reading rasters in a File Geodatabase needs GDAL 3.7 or later, a program {} can't run (export it to GeoTIFF on a computer and add that)",
            crate::no_programs_here()
        )));
    }
    // Only regular files (not FIFOs or devices), and ASCII grids within a size limit, as they
    // are read whole.
    let meta = std::fs::metadata(path)?;
    if !meta.is_file() {
        return Err(DataError::Format(format!("{} is not a regular file", path.display())));
    }
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("raster").to_string();
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    // A PDF's first page, placed by its own coordinates when it has them (never a world file),
    // unless it is read as a scan.
    if is_pdf_name(&path.to_string_lossy()) {
        return read_pdf_page(path, None, world);
    }
    // The `.aux.xml` sidecar, read first: a no-data value it gives (for a file that has none) keeps
    // those pixels out of the rounded count as they are read.
    #[cfg(not(target_arch = "wasm32"))]
    let snapshot = matches!(ext.as_str(), "tif" | "tiff").then(|| pam::Snapshot::capture(path)).transpose().map_err(DataError::Format)?;
    #[cfg(not(target_arch = "wasm32"))]
    let other_pam = snapshot.is_none().then(|| pam::read(path)).transpose().map_err(DataError::Format)?.flatten();
    #[cfg(not(target_arch = "wasm32"))]
    let pam = snapshot.as_ref().and_then(pam::Snapshot::metadata).or(other_pam.as_ref());
    #[cfg(target_arch = "wasm32")]
    let sidecar = pam::read(path).map_err(DataError::Format)?;
    #[cfg(target_arch = "wasm32")]
    let pam = sidecar.as_ref();
    let sidecar_nodata = pam.and_then(pam::Pam::nodata);
    // Whether the grid read of a GrADS file isn't its first, the one a sidecar's band 1 describes.
    let mut another_grid = false;
    let mut r = match ext.as_str() {
        "tif" | "tiff" => {
            // A scan is its pixels whatever its tags say; otherwise a `"crs"` given places a file
            // whose own system doesn't (#4500).
            let given = match crs.map(str::trim).filter(|c| !c.is_empty()) {
                Some(text) if world => Some(ascii_crs(text)?),
                _ => None,
            };
            let asked = if world { given.as_ref().map(|(c, _)| geotiff::Asked::Given(*c)) } else { Some(geotiff::Asked::Scan) };
            #[cfg(not(target_arch = "wasm32"))]
            let mut r = geotiff::read_file_with_pam(path, &name, pam, None, asked)?;
            #[cfg(target_arch = "wasm32")]
            let mut r = geotiff::read_asked_with_pam(std::io::BufReader::new(crate::provenance::open(path)?), &name, pam, asked)?;
            r.lost.extend(given.as_ref().and_then(|_| untagged_ignores_crs(&r, UNTAGGED_FILE)));
            // The system given places it: a `.prj` beside it naming another is set aside, and said,
            // as for an ASCII grid (the world file beside it isn't read for a file with tags).
            if r.crs_given {
                r.lost.extend(prj_set_aside(path, r.crs)?);
            }
            // What reading the system given approximated, when it is the one used.
            if let Some((c, note)) = given
                && r.crs == c
            {
                r.lost.extend(note);
            }
            r
        }
        "png" | "jpg" | "jpeg" => read_scan(&name, std::io::BufReader::new(crate::provenance::open(path)?))?,
        "asc" => {
            if meta.len() > MAX_ASCII_BYTES {
                return Err(DataError::Format("the ASCII grid is too large to open".into()));
            }
            let text = crate::provenance::read_to_string(path)?;
            read_ascii(path, &text, &name, sidecar_nodata, crs)?
        }
        // Read message by message, never whole.
        "grb" | "grib" | "grb2" | "grib2" => {
            grib::read_with_nodata(std::io::BufReader::new(crate::provenance::open(path)?), &name, sidecar_nodata)?
        }
        // Elevation, streamed a row or record at a time once its name and size are checked, so the
        // file's bytes are never held whole: an SRTM tile's size says its grid, and a DTED file is
        // no larger than its largest cell when checked (bytes past its last column are counted).
        e if ELEVATION_EXTENSIONS.contains(&e) => {
            let file_name = path.file_name().and_then(|n| n.to_str()).unwrap_or_default();
            let source = std::io::BufReader::new(crate::provenance::open(path)?);
            if ext == "hgt" {
                let checked = hgt::check(file_name, meta.len())?;
                hgt::read_checked_from(file_name, checked, source)?
            } else {
                dted::read_file(file_name, meta.len(), source)?
            }
        }
        // A GrADS descriptor and the data file it names beside it, read a row at a time.
        "ctl" => {
            let (r, first) = grads::read_file(path, pick)?;
            another_grid = !first;
            r
        }
        #[cfg(not(target_arch = "wasm32"))]
        "hdf" if hdf4::is_hdf4_file(path) => return read_hdf4(path, None, crs).map(|(r, _)| r),
        #[cfg(not(target_arch = "wasm32"))]
        _ if gdal::is_gdal_raster_name(&path.to_string_lossy()) => {
            // Converted once to a GeoTIFF in the cache; the layer still names this file.
            return read_converted(path, &gdal::convert(path, None, None)?);
        }
        other => return Err(DataError::NoReader(format!(".{other}"))),
    };
    // `apply_pam` takes the no-data of the bands the raster has, which the decoder may not have
    // left out of the rounded count: it left out the sidecar's no-data for all bands. When the two
    // differ (a record for a band the raster lacks, or one only some bands give), the file is read
    // again with the one applied (none, when the bands it has give none), so the rounded count
    // leaves out just its pixels, and a sparse GeoTIFF's missing chunks hold it (#2761). Only an
    // ASCII grid or a GRIB file is read again. GeoTIFF resolves the value once its band count is known.
    let applied = pam.map(|p| p.nodata_within(r.bands.len()));
    if let Some(nd) = applied
        && nd != sidecar_nodata
        && r.nodata.is_none()
        && (ext == "asc" || grib::EXTENSIONS.contains(&ext.as_str()))
    {
        // The second read gives all the first did: the first goes before it, so two aren't held.
        drop(r);
        r = if ext == "asc" {
            read_ascii(path, &crate::provenance::read_to_string(path)?, &name, nd, crs)?
        } else {
            grib::read_with_nodata(std::io::BufReader::new(crate::provenance::open(path)?), &name, nd)?
        };
    }
    if let Some(p) = pam {
        if another_grid {
            r.lost.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedScale,
                format!("{} wasn't applied: it describes the file's first grid", pam::SIDECAR),
            ));
        } else if matches!(ext.as_str(), "tif" | "tiff") {
            r.apply_tiff_pam(p);
        } else {
            r.apply_pam(p, pam::SIDECAR);
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if let Some(snapshot) = snapshot {
        match snapshot.revision() {
            Ok(_) => snapshot.check(path).map_err(DataError::Format)?,
            // The pixels can still be displayed. The PAM reader reports any metadata loss separately.
            Err(error) => r.lost.push(format!("{error}. Use Reload Data before reading parts of the TIFF")),
        }
        r.set_pam_snapshot(snapshot);
    }
    if world && matches!(ext.as_str(), "tif" | "tiff" | "png" | "jpg" | "jpeg") {
        r = apply_world_file(path, r)?;
    }
    // A picture its world file placed lost nothing by leaving its GPS position unused.
    if r.georeferenced {
        r.lost.retain(|n| n.loss != Some(crate::loss::LossCode::DroppedPhotoPosition));
    }
    r.source = Some(path.display().to_string());
    Ok(r)
}

/// Reads a displayed local TIFF at the finest level that fits, using its admitted metadata.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_displayed_tiff(path: &Path, displayed: &Raster) -> Result<Raster> {
    displayed.check_original_file(path).map_err(DataError::Format)?;
    let snapshot = displayed.original_pam_snapshot().map_err(DataError::Format)?;
    snapshot.record_inputs(path);
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
    let mut raster = geotiff::read_file_with_pam(path, name, snapshot.metadata(), Some(displayed), geotiff::Asked::kept(displayed))?;
    snapshot.check(path).map_err(DataError::Format)?;
    if let Some(pam) = snapshot.metadata() {
        raster.apply_tiff_pam(pam);
    }
    raster.set_pam_snapshot(snapshot.clone());
    raster.source = Some(path.display().to_string());
    apply_world_file(path, raster)
}

/// Part of a raster file's image: its left, top, right and bottom edges as fractions of the
/// image's width and height from its top-left corner, 0 to 1. Every level of a file (its full
/// image and its overviews) covers the same ground, so a part is the same ground at each.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Part {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
    /// For a part given in whole pixels of the full image ([`Part::pixels`]): its columns and
    /// rows (half-open), and the full image's size they are of.
    pixels: Option<((u32, u32), (u32, u32), (u32, u32))>,
    measure: bool,
}

impl Part {
    /// The part between these edges, each cut to the image; `None` when they aren't numbers or
    /// leave nothing of it.
    pub fn new(left: f64, top: f64, right: f64, bottom: f64) -> Option<Part> {
        let [left, top, right, bottom] = [left, top, right, bottom].map(|v| v.clamp(0.0, 1.0));
        ([left, top, right, bottom].iter().all(|v| v.is_finite()) && left < right && top < bottom).then_some(Part {
            left,
            top,
            right,
            bottom,
            pixels: None,
            measure: true,
        })
    }

    /// The part of columns `cols` and rows `rows` (half-open) of a full image `full` in size: at
    /// the full size, exactly those pixels, which fractions can't always say (`53248 / 83517` of
    /// the width multiplies back to `53247.99999999999`), so parts next to each other share none;
    /// at a coarser level, the pixels covering them, as [`Part::new`]'s. `None` when they leave
    /// nothing of the image.
    pub fn pixels(cols: (u32, u32), rows: (u32, u32), full: (u32, u32)) -> Option<Part> {
        let cols = (cols.0.min(full.0), cols.1.min(full.0));
        let rows = (rows.0.min(full.1), rows.1.min(full.1));
        let f = |v: u32, n: u32| f64::from(v) / f64::from(n.max(1));
        let mut part = Part::new(f(cols.0, full.0), f(rows.0, full.1), f(cols.1, full.0), f(rows.1, full.1))?;
        part.pixels = Some((cols, rows, full));
        Some(part)
    }

    /// Reads a temporary window without calculating its band statistics.
    pub fn without_statistics(mut self) -> Self {
        self.measure = false;
        self
    }

    /// The columns and rows of a grid `w` × `h` the part covers, out to whole pixels: one at
    /// least, of a grid that has any. The image spans `extent` of the grid's pixels each way:
    /// its size, or for every k-th pixel of it its size over k, which the grid's last pixel
    /// passes when k doesn't divide it.
    fn span(self, (w, h): (u32, u32), extent: (f64, f64)) -> geotiff::Span {
        // Whole pixels of the full image, read at the full size: those pixels.
        if let Some((cols, rows, full)) = self.pixels
            && full == (w, h)
            && extent == (f64::from(w), f64::from(h))
        {
            return geotiff::Span { cols, rows };
        }
        let edges = |a: f64, b: f64, n: u32, units: f64| {
            let start = ((a * units).floor() as u32).min(n.saturating_sub(1));
            (start, ((b * units).ceil() as u32).min(n).max(start.saturating_add(1).min(n)))
        };
        geotiff::Span { cols: edges(self.left, self.right, w, extent.0), rows: edges(self.top, self.bottom, h, extent.1) }
    }
}

/// A part of a raster file read ([`read_path_part`]): its pixels, and where they lie in the grid
/// they were read from, so a window found on that grid ([`GeoTransform::to_pixel`]) is placed on
/// the part in whole pixels, without rounding again.
pub struct PartRead {
    pub raster: Raster,
    /// The part's first column and row in the grid read.
    pub at: (u32, u32),
    /// The grid read (the full image, an overview, or every k-th pixel of it), whole: its
    /// transform, columns and rows, as a read of all of it places them.
    pub grid: (GeoTransform, u32, u32),
    /// That grid's longitude/latitude bounds, as [`Raster::extent`] finds a raster's: every k-th
    /// pixel's grid can pass the image's edge.
    pub bounds: Extent,
    /// The file's full image, its columns and rows (the raster's `overview` is the part's).
    pub full: (u32, u32),
}

/// The columns and rows of a tile of the GeoTIFF at `path` (a strip's: the image's width), which a
/// part read decodes whole ([`read_path_part`]); `None` when they can't be read.
#[cfg(not(target_arch = "wasm32"))]
pub fn chunk_size(path: &Path) -> Option<(u32, u32)> {
    geotiff::chunk_layout(path).map(|(size, _)| size)
}

/// The full image's tile size, or `Some(None)` for strips. Returns `None` if the
/// TIFF header cannot be read.
#[cfg(not(target_arch = "wasm32"))]
pub fn tiled_chunk_size(path: &Path) -> Option<Option<(u32, u32)>> {
    geotiff::chunk_layout(path).map(|(size, tiled)| tiled.then_some(size))
}

/// Bits per sample the GeoTIFF at `path` stores (the most of any sample), which a part of it is
/// decoded at before it is held as floats, whatever type a raster read from it says once its
/// values are put in physical units ([`Raster::to_physical`]); `None` when it can't be read.
pub fn stored_sample_bits(path: &Path) -> Option<u16> {
    geotiff::sample_bits(path)
}

/// `part` of the GeoTIFF at `path`, as [`read_path`] reads the file but holding only that part,
/// at the finest level whose part fits `max` samples: the full image when it does, read from the
/// strips or tiles that hold it alone. The `.aux.xml` beside it is applied as it is to the whole
/// file. `Ok(None)` when the file isn't read so: not a GeoTIFF, one with a world file beside it,
/// one [`geotiff`] can't read by part (rotated, skewed or without coordinates), or, with
/// `same_as`, no longer the revision of the file that raster was read from, which the part was
/// found on. A whole-file fallback must still verify the displayed snapshot. A part read at a
/// coarser level says it with `overview`, the part's size in the file's pixels. Failure to
/// capture the sidecar revision is an error.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_path_part(path: &Path, part: Part, max: usize, same_as: Option<&Raster>) -> Result<Option<PartRead>> {
    // Not a GeoTIFF: nothing to read by part, and no world file looked for.
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "tif" | "tiff") {
        return Ok(None);
    }
    if !std::fs::metadata(path)?.is_file() {
        return Err(DataError::Format(format!("{} is not a regular file", path.display())));
    }
    // A world file is compared with the file's whole grid as it is read: read whole.
    if world::beside(path).is_some() {
        return Ok(None);
    }
    read_path_part_by_tags(path, part, max, same_as)
}

/// [`read_path_part`] of a mosaic's tile (#4763): one with a world file beside it is read by part
/// too, placed by its own tags, with the world file compared as a whole read compares it
/// ([`apply_world_file`]): a notice when it places the tile differently. A tile placed only by its
/// world file is refused, as a mosaic places its tiles by their tags.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn read_tile_part(path: &Path, list: &Path, part: Part, max: usize) -> Result<Option<PartRead>> {
    // What is read beside the tile (its world file, its `.prj`, its sidecars) is checked as the list
    // is, as the guard binds the list and not the files beside its tiles.
    crate::open_guard::with_named_by(list, || {
        let Some(mut read) = read_path_part_by_tags(path, part, max, None)? else { return Ok(None) };
        if let Some((found, wf)) = world::beside(path) {
            // One the guard refuses stops the read, saying why, as a whole read does.
            if wf.is_err() {
                crate::open_guard::check(&found)?;
            }
            if !read.raster.georeferenced {
                return Err(DataError::Format(
                    "it is placed only by the world file beside it, which a mosaic doesn't read: give it coordinates of its own".into(),
                ));
            }
            // Named by its place, not its file name, so the tiles it is true of are said once with the names they have.
            read.raster = place_by_world_file(
                "beside it",
                wf,
                read.raster,
                || sidecar_crs(path),
                "put a .prj next to it",
                crate::loss::LossCode::DroppedPlacement,
            )?;
        }
        Ok(Some(read))
    })
}

/// [`read_path_part`] without its look for a world file.
#[cfg(not(target_arch = "wasm32"))]
fn read_path_part_by_tags(path: &Path, part: Part, max: usize, same_as: Option<&Raster>) -> Result<Option<PartRead>> {
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    if !matches!(ext.as_str(), "tif" | "tiff") {
        return Ok(None);
    }
    if !std::fs::metadata(path)?.is_file() {
        return Err(DataError::Format(format!("{} is not a regular file", path.display())));
    }
    let name = path.file_stem().and_then(|s| s.to_str()).unwrap_or("raster").to_string();
    let snapshot = if let Some(original) = same_as {
        let revision = pam::Revision::of(path).map_err(|error| {
            DataError::Format(format!(
                "the .aux.xml sidecar revision could not be verified ({error}). Check sidecar access, then use Reload Data and retry"
            ))
        })?;
        let Ok(snapshot) = original.original_pam_snapshot() else { return Ok(None) };
        if snapshot.revision() != Ok(&revision) {
            return Ok(None);
        }
        snapshot.clone()
    } else {
        let snapshot = pam::Snapshot::capture(path).map_err(DataError::Format)?;
        snapshot.revision().map_err(|error| DataError::Format(error.into()))?;
        snapshot
    };
    snapshot.record_inputs(path);
    let Some(mut read) = geotiff::read_file_part(path, &name, snapshot.metadata(), part, max, same_as)? else { return Ok(None) };
    snapshot.check(path).map_err(DataError::Format)?;
    if let Some(p) = snapshot.metadata() {
        read.raster.apply_tiff_pam(p);
    }
    read.raster.source = Some(path.display().to_string());
    Ok(Some(read))
}

/// A picture at `path` with the world file beside it applied (#2075). A scan is placed by it, in
/// the coordinate system of the `.prj` beside it. Whatever goes wrong (no `.prj`, one that can't
/// be used, a world file that can't be read, or one that places it nowhere it can be drawn), the
/// picture still opens as the scan it was, and a notice says why. A GeoTIFF keeps its own tags,
/// and says so when the world file places it differently. A world file the run's guard refuses,
/// or a `.prj` it refuses that placing the picture consults, is the error instead: the read
/// stops, saying why ([`crate::open_guard::check`]).
pub fn apply_world_file(path: &Path, r: Raster) -> Result<Raster> {
    let Some((found, read)) = world::beside(path) else { return Ok(r) };
    // One the run's guard refuses stops the read, saying why (#4005).
    if read.is_err() {
        crate::open_guard::check(&found)?;
    }
    let name = found.file_name().map_or_else(|| found.display().to_string(), |n| n.to_string_lossy().into_owned());
    place_by_world_file(&name, read, r, || sidecar_crs(path), "put a .prj next to it", crate::loss::LossCode::DroppedPlacement)
}

/// `r` with the world file `name`, read as `read`, applied as [`apply_world_file`] applies one:
/// in the coordinate system `crs` gives (the `.prj` beside it, and what it notes), or not, saying
/// why with `loss`; `put_prj` says where a `.prj` goes when there is none. A `.prj` the run's
/// guard refuses is the error.
pub(crate) fn place_by_world_file(
    name: &str,
    read: std::result::Result<world::WorldFile, String>,
    mut r: Raster,
    crs: impl FnOnce() -> Result<(Option<Crs>, Vec<crate::loss::Note>)>,
    put_prj: &str,
    loss: crate::loss::LossCode,
) -> Result<Raster> {
    let unplaced = "it opens without coordinates";
    let wf = match read {
        Ok(wf) => wf,
        Err(e) => {
            let then = if r.georeferenced { "the GeoTIFF's own coordinates are used" } else { unplaced };
            r.lost.push(crate::loss::Note::loss(loss, format!("the world file {name} can't be read ({e}): {then}")));
            return Ok(r);
        }
    };
    if r.georeferenced {
        if !world_file_agrees(&r, &wf) {
            r.lost.push(crate::loss::Note::loss(
                loss,
                format!("the world file {name} places it differently from the GeoTIFF's own tags, which are used"),
            ));
        }
        return Ok(r);
    }
    let (crs, note) = match crs() {
        Ok(found) => found,
        // A `.prj` the run's guard refuses stops the read too.
        Err(DataError::Io(e)) if crate::open_guard::refusal(&e) => return Err(DataError::Io(e)),
        Err(e) => {
            r.lost.push(crate::loss::Note::loss(loss, format!("the world file {name} isn't used ({e}): {unplaced}")));
            return Ok(r);
        }
    };
    let Some(crs) = crs else {
        let why = note.first().map_or_else(String::new, |n| format!(" (the .prj file: {})", n.as_str()));
        r.lost.push(crate::loss::Note::loss(
            loss,
            format!(
                "the world file {name} places it, but no .prj beside it says the coordinate system{why}: {unplaced}; {put_prj} and add it again"
            ),
        ));
        return Ok(r);
    };
    match r.placed_by_world_file(&wf, crs) {
        Ok(mut r) => {
            r.lost.extend(note.into_iter().map(|n| n.prefixed("the .prj file")));
            Ok(r)
        }
        Err((r, why)) => {
            crate::progress::check()?;
            let mut r = *r;
            r.lost.push(crate::loss::Note::loss(loss, format!("the world file {name} isn't used ({why}): {unplaced}")));
            Ok(r)
        }
    }
}

/// Whether a world file places a GeoTIFF where its tags do: the same corner and pixel size, to a
/// thousandth of a pixel (at the file's resolution). A turned world file isn't compared: a turned
/// GeoTIFF is resampled north up as it is read, so its tags can't be compared with one, and
/// nothing is claimed.
fn world_file_agrees(r: &Raster, wf: &world::WorldFile) -> bool {
    if !wf.is_north_up() {
        return true;
    }
    let (sx, sy) = r.file_pixels();
    let t = r.transform;
    let (pw, ph) = (t.pixel_width / sx, t.pixel_height / sy);
    let [x0, xc, _, y0, _, yr] = wf.affine();
    let close = |a: f64, b: f64, unit: f64| (a - b).abs() <= unit.abs() * 1e-3;
    close(xc, pw, pw) && close(yr, ph, ph) && close(x0, t.origin_x, pw) && close(y0, t.origin_y, ph)
}

/// Reads a raster file, with the GDAL choices a raster GDAL reads may have been added with: its
/// subdataset (a NetCDF variable) and the coordinate system it doesn't say. For an ASCII grid,
/// `crs` takes precedence over its `.prj`. Other files ignore these choices.
pub fn read_path_with(path: &Path, subdataset: Option<&str>, crs: Option<&str>) -> Result<Raster> {
    read_path_with_placing(path, subdataset, crs, true)
}

/// [`read_path`] for a caller that can't check an Arc/Info grid's files before they are opened (Mosaic Rasters): the
/// grid route is not taken, in this very dispatch, so a folder is "not a regular file" whatever it holds or gains meanwhile.
pub fn read_file_path(path: &Path) -> Result<Raster> {
    read_path_placing_in(path, true, None, false, &grads::Pick::default())
}

/// [`read_path_with`] without the Arc/Info grid route, as [`read_file_path`] (a STAC mosaic's list).
pub fn read_file_path_with(path: &Path, subdataset: Option<&str>, crs: Option<&str>) -> Result<Raster> {
    read_path_with_placing_in(path, subdataset, crs, true, false)
}

/// [`read_path_with`], placing a picture by its world file, and a PDF page by its own coordinates,
/// when `world` (a scan's reads pass `false`): a Zarr store's variable, a PDF's page or a GDAL
/// file's subdataset by `subdataset`, else the file as [`read_path_placing`] reads it.
fn read_path_with_placing(path: &Path, subdataset: Option<&str>, crs: Option<&str>, world: bool) -> Result<Raster> {
    read_path_with_placing_in(path, subdataset, crs, world, true)
}

/// [`read_path_with_placing`], with or without the Arc/Info grid route (`grids`, see [`read_path_placing_in`]).
fn read_path_with_placing_in(path: &Path, subdataset: Option<&str>, crs: Option<&str>, world: bool, grids: bool) -> Result<Raster> {
    // An Arc/Info binary grid's folder or `hdr.adf` is read as one before any name's suffix sends it to another reader
    // (#4633); the layer and coordinate system given are said to be ignored.
    #[cfg(not(target_arch = "wasm32"))]
    if grids && aig::is_grid_path(&path.to_string_lossy()) {
        let ignored = elevation_ignores_path(&path.to_string_lossy(), subdataset, crs);
        let mut r = read_path_placing_in(path, world, crs, grids, &grads::Pick::default())?;
        r.lost.extend(ignored);
        return Ok(r);
    }
    // A GeoPackage raster table (tiles or 2D gridded coverage), reopened by its table name.
    // A coordinate system given is said to be ignored: the GeoPackage gives the table's.
    if is_gpkg_name(&path.to_string_lossy()) {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut r = gpkg::read_path(path, subdataset)?;
            if crs.is_some_and(|c| !c.trim().is_empty()) {
                r.lost.push(crate::loss::Note::plain("crs was ignored: a GeoPackage gives its raster tables' coordinate system"));
            }
            return Ok(r);
        }
        #[cfg(target_arch = "wasm32")]
        return Err(DataError::Unsupported(GPKG_RASTER_DESKTOP_ONLY.into()));
    }
    // A STAC ItemCollection of GeoTIFF tiles on this computer, read as one raster (#4543): the
    // asset taken from each item is the layer's `subdataset`.
    if is_mosaic_list(path) {
        // The asset's key as given: ` red ` isn't the `red` asset (#4766).
        #[cfg(not(target_arch = "wasm32"))]
        {
            let mut r = mosaic::read(path, subdataset.filter(|s| !s.trim().is_empty()))?;
            if crs.is_some_and(|c| !c.trim().is_empty()) {
                r.lost.push(crate::loss::Note::plain("crs was ignored: a mosaic's tiles give their coordinate system"));
            }
            return Ok(r);
        }
        #[cfg(target_arch = "wasm32")]
        return Err(DataError::Unsupported(MOSAIC_DESKTOP_ONLY.into()));
    }
    // A Zarr store's variable and slice (`t2m[time=3]`).
    #[cfg(not(target_arch = "wasm32"))]
    if zarr::is_store(path) {
        return zarr::read_dir(path, subdataset.unwrap_or(""), crs);
    }
    // A PDF's page, by its number.
    if subdataset.is_some() && is_pdf_name(&path.to_string_lossy()) {
        return read_pdf_page(path, subdataset, world);
    }
    // A File Geodatabase raster dataset (stored in a `.gdb` folder): read through GDAL 3.7+.
    if crate::source::is_gdb_name(&path.to_string_lossy()) {
        #[cfg(not(target_arch = "wasm32"))]
        return read_converted(path, &gdal::convert(path, subdataset, crs)?);
        #[cfg(target_arch = "wasm32")]
        {
            let what = match subdataset.map(str::trim).filter(|s| !s.is_empty()) {
                Some(name) => format!("{name} is a raster dataset; "),
                None => String::new(),
            };
            return Err(DataError::Format(format!(
                "{what}reading rasters in a File Geodatabase needs GDAL 3.7 or later, a program {} can't run (export it to GeoTIFF on a computer and add that)",
                crate::no_programs_here()
            )));
        }
    }
    #[cfg(not(target_arch = "wasm32"))]
    if hdf4::is_hdf4_file(path) {
        return read_hdf4(path, subdataset, crs).map(|(r, _)| r);
    }
    #[cfg(not(target_arch = "wasm32"))]
    if (subdataset.is_some() || crs.is_some()) && gdal::is_gdal_raster_name(&path.to_string_lossy()) {
        return read_converted(path, &gdal::convert(path, subdataset, crs)?);
    }
    // A GrADS descriptor's variable, level and time (`grads:rr[level=2,time=3]`).
    let picked = subdataset
        .map(str::trim)
        .filter(|s| grads::is_kept_pick(s) && grads::is_descriptor_name(&path.to_string_lossy()) && !path.is_dir());
    let pick = picked.map(grads::Pick::of_text).transpose()?.unwrap_or_default();
    let ignored = elevation_ignores_path(&path.to_string_lossy(), subdataset.filter(|_| picked.is_none()), crs);
    let mut r = read_path_placing_in(path, world, crs, grids, &pick)?;
    r.lost.extend(ignored);
    Ok(r)
}

/// What a picture read without coordinates says of the GPS position its EXIF block holds: it is
/// placed over the view or by hand, not there.
fn unused_gps(exif: &[u8]) -> Option<crate::loss::Note> {
    let (lon, lat) = crate::photo::read_exif_block(exif)?.position?;
    Some(crate::loss::Note::loss(
        crate::loss::LossCode::DroppedPhotoPosition,
        format!(
            "its GPS position ({lon:.6}, {lat:.6}) wasn't used to place it: a picture read without coordinates takes none from its EXIF"
        ),
    ))
}

/// What a picture read without coordinates says of a GPS position it holds but that can't be read.
fn unreadable_gps() -> crate::loss::Note {
    crate::loss::Note::loss(
        crate::loss::LossCode::DroppedPhotoPosition,
        "its GPS position, if it has one, could not be read, so it wasn't used to place it: a picture read without coordinates takes none from its EXIF"
            .to_string(),
    )
}

/// Whether `path` names a raster mosaic list (`.json` or `.geojson`). The raster reader reads only
/// paths it is told are rasters (`stac.addMosaic`, or a layer saved from it), so an ordinary JSON or
/// GeoJSON file added as data stays a vector and cannot otherwise become a raster layer's path. A
/// folder of such a name (a Zarr store) is not a list.
pub fn is_mosaic_list(path: &Path) -> bool {
    let name = path.to_string_lossy().to_ascii_lowercase();
    (name.ends_with(".json") || name.ends_with(".geojson")) && !path.is_dir()
}

/// Why a raster mosaic cannot be passed to a tool by its layer's source path.
pub const MOSAIC_TOOL_INPUT_REFUSAL: &str = "a raster mosaic's path is its tile list, not a raster file: join its downloaded tile GeoTIFFs with Analyze › Workflows › Mosaic Rasters (raster.mosaic), or run the tool on one tile; Export Raster writes the held overview when the layer is one";

#[cfg(target_arch = "wasm32")]
const MOSAIC_DESKTOP_ONLY: &str = "a raster mosaic names tile files on this computer, which the web app can't read: use the desktop app";

/// What reading an SRTM tile or DTED file (`name`) with a subdataset (`"layer"`) or a coordinate
/// system (`"crs"`) says: they hold one band and give their own coordinates, so neither applies,
/// and the file is read without them. A command may give them, and so may a project saved when
/// these files went through GDAL. `None` for other files, or when neither is given.
///
/// A GrADS descriptor says the same of them: its grid is chosen by other parameters, and is read as
/// WGS 84.
/// Name-only (never inspects the local filesystem, so uploads and byte imports stay independent of
/// folders in the working directory); local path readers use [`elevation_ignores_path`].
pub fn elevation_ignores(name: &str, subdataset: Option<&str>, crs: Option<&str>) -> Option<String> {
    let given = |v: Option<&str>| v.is_some_and(|v| !v.trim().is_empty());
    if grads::is_descriptor_name(name) {
        return grads_ignores(subdataset, crs);
    }
    if !is_elevation_name(name) {
        return None;
    }
    // A DTED file naming a datum other than WGS 84 says so as it is read (`dted::read`).
    const PLACE: &str = "give their own coordinates, read as WGS 84 longitude/latitude (a DTED file naming another datum says so)";
    const BAND: &str = "hold one band of heights, with no layers to choose from";
    Some(match (given(subdataset), given(crs)) {
        (true, true) => format!("the \"layer\" and \"crs\" given are ignored: SRTM and DTED files {BAND}, and {PLACE}"),
        (true, false) => format!("the \"layer\" given is ignored: SRTM and DTED files {BAND}"),
        (false, true) => format!("the \"crs\" given is ignored: SRTM and DTED files {PLACE}"),
        (false, false) => return None,
    })
}

/// What a GrADS grid's read says of a `"layer"` (`subdataset`) or `"crs"` given, which it ignores:
/// a `.ctl` (by [`elevation_ignores`]) or a data file read with a descriptor given as text alike.
pub fn grads_ignores(subdataset: Option<&str>, crs: Option<&str>) -> Option<String> {
    let given = |v: Option<&str>| v.is_some_and(|v| !v.trim().is_empty());
    const FIRST: &str = "a GrADS descriptor's grid is chosen with \"variable\" and \"index\"";
    const PLACE: &str = "a GrADS grid is read as WGS 84 longitude/latitude";
    match (given(subdataset), given(crs)) {
        (true, true) => Some(format!("the \"layer\" and \"crs\" given are ignored: {FIRST}, and {PLACE}")),
        (true, false) => Some(format!("the \"layer\" given is ignored: {FIRST}")),
        (false, true) => Some(format!("the \"crs\" given is ignored: {PLACE}")),
        (false, false) => None,
    }
}

/// [`elevation_ignores`] for a file or folder on this computer (`path`): an Arc/Info grid folder
/// (whose name may end in a descriptor's or elevation file's suffix) is checked first.
pub fn elevation_ignores_path(path: &str, subdataset: Option<&str>, crs: Option<&str>) -> Option<String> {
    let given = |v: Option<&str>| v.is_some_and(|v| !v.trim().is_empty());
    if (given(subdataset) || given(crs)) && aig::is_grid_path(path) {
        const GRID: &str =
            "an Arc/Info grid holds one band, and its coordinates are read as WGS 84 longitude/latitude (its prj.adf isn't read yet)";
        return match (given(subdataset), given(crs)) {
            (true, true) => Some(format!("the \"layer\" and \"crs\" given are ignored: {GRID}")),
            (true, false) => Some(format!("the \"layer\" given is ignored: {GRID}")),
            (false, true) => Some(format!("the \"crs\" given is ignored: {GRID}")),
            (false, false) => None,
        };
    }
    elevation_ignores(path, subdataset, crs)
}

/// Reads an HDF4 file and the short name of the raster read ([`hdf4::read_path`]). One that reader
/// refuses goes through GDAL, as every `.hdf` file did: one GDAL converted before opens from that
/// copy, even where GDAL isn't installed any more.
#[cfg(not(target_arch = "wasm32"))]
pub fn read_hdf4(path: &Path, subdataset: Option<&str>, crs: Option<&str>) -> Result<(Raster, Option<String>)> {
    match hdf4::read_path(path, subdataset, crs) {
        Ok(read) => Ok((read.raster, read.subdataset)),
        Err(DataError::Cancelled) => Err(DataError::Cancelled),
        // A file the run's guard refuses isn't read through GDAL either.
        Err(DataError::Io(e)) if crate::open_guard::refusal(&e) => Err(DataError::Io(e)),
        // GDAL's own refusal says less of the file than the first.
        Err(e) => match gdal::convert(path, subdataset, crs) {
            Ok(c) => read_converted(path, &c).map(|r| (r, c.subdataset)),
            Err(DataError::Cancelled) => Err(DataError::Cancelled),
            Err(_) => Err(e),
        },
    }
}

/// Reads the GeoTIFF GDAL converted `path` to, named and sourced as `path` (and its subdataset).
#[cfg(not(target_arch = "wasm32"))]
pub fn read_converted(path: &Path, c: &gdal::Converted) -> Result<Raster> {
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
    crate::provenance::path(path);
    // A converted file can't be opened as a scan: that way out isn't named.
    let mut r = crate::provenance::without(|| geotiff::read_file(&c.path, stem)).map_err(|e| match e {
        DataError::Format(m) => DataError::Format(m.replace(geotiff::OR_SCAN, "")),
        e => e,
    })?;
    // This revision belongs to GDAL's cache copy, not the original source named below.
    r.source_file = None;
    if let Some(s) = &c.subdataset {
        let short = gdal::short_name(s);
        r.name = if crate::source::is_gdb_name(&path.to_string_lossy()) { short.to_string() } else { format!("{stem} {short}") };
    }
    r.source = Some(path.display().to_string());
    // What converting found that the GeoTIFF it made doesn't say (that file names the system GDAL
    // assumed as if it had been the file's own): said with the raster's other losses, whichever way
    // it is read, as a reload says them again.
    if c.assumed_lonlat {
        r.crs_assumed = true;
        r.lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::AssumedCrs,
            format!("{} (give \"crs\" if not)", assumed_wgs84_note("it doesn't say its coordinate system")),
        ));
    }
    if !c.others.is_empty() {
        let shown: Vec<&str> = c.others.iter().take(20).map(String::as_str).collect();
        let more = c.others.len().saturating_sub(shown.len());
        let tail = if more > 0 { format!(", and {more} more") } else { String::new() };
        r.lost.push(format!("it has {} more variables ({}{tail}): add one with \"layer\"", c.others.len(), shown.join(", ")));
    }
    Ok(r)
}

/// What a reader says when a grid whose file gives no usable coordinate system is read as WGS 84
/// longitude/latitude, because its coordinates fit in degrees (AGENTS.md, Never silent): `why` is
/// what the file lacks or gets wrong. One line a raster, whatever its size.
pub(crate) fn assumed_wgs84_note(why: &str) -> String {
    format!("{why}; its coordinates look like longitude/latitude, so it's read as WGS 84")
}

/// Whether a longitude/latitude grid runs from 0 to 360 round the world, so it is moved to
/// -180–180 (or half wouldn't draw). Its west edge is half a cell before 0 when its cell centres
/// start there (a 2.5° grid's at -1.25). A regional grid past 180° isn't: it would become a
/// mostly empty global raster at its own cell size.
pub(crate) fn wraps(extent: [f64; 4], cell: Option<f64>) -> bool {
    let slack = cell.unwrap_or(0.0).clamp(1.0, 10.0);
    extent[2] > 180.5 && extent[0] >= -slack && extent[2] - extent[0] >= 300.0
}

/// Whether corner coordinates look like longitude/latitude (0–360 longitudes included), with half
/// a cell of slack at the poles.
pub(crate) fn looks_geographic(e: [f64; 4]) -> bool {
    let [w, s, east, n] = e;
    w >= -181.0 && east <= 361.0 && s >= -92.0 && n <= 92.0 && w < east && s < n
}

/// The stand-in transform of a scan of `w` × `h` pixels: square pixels, the longer side one degree,
/// centred on 0°, 0°. Only [`Raster::place`] or georeferencing gives it a place.
pub(crate) fn unreferenced(w: u32, h: u32) -> GeoTransform {
    let side = f64::from(w.max(h).max(1));
    GeoTransform {
        origin_x: -0.5 * f64::from(w) / side,
        origin_y: 0.5 * f64::from(h) / side,
        pixel_width: 1.0 / side,
        pixel_height: -1.0 / side,
    }
}

/// The size `w` × `h` pixels are once turned as `orientation` says (applying or undoing a quarter
/// turn swaps the two axes).
pub fn oriented_size(orientation: Orientation, w: u32, h: u32) -> (u32, u32) {
    match orientation {
        Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH => (h, w),
        _ => (w, h),
    }
}

/// Coordinates on the stored grid. For integer sample indices the last position
/// is size - 1. Control points count from a corner, so the far edge is size.
fn to_stored<T: Copy + std::ops::Sub<Output = T>>(orientation: Orientation, right: T, bottom: T, x: T, y: T) -> (T, T) {
    match orientation {
        Orientation::NoTransforms => (x, y),
        Orientation::FlipHorizontal => (right - x, y),
        Orientation::Rotate180 => (right - x, bottom - y),
        Orientation::FlipVertical => (x, bottom - y),
        Orientation::Rotate90FlipH => (y, x),
        Orientation::Rotate90 => (y, right - x),
        Orientation::Rotate270FlipH => (bottom - y, right - x),
        Orientation::Rotate270 => (bottom - y, x),
    }
}

/// The displayed coordinates of a point on the stored grid: [`to_stored`] undone.
fn from_stored(orientation: Orientation, right: f64, bottom: f64, x: f64, y: f64) -> (f64, f64) {
    match orientation {
        Orientation::NoTransforms => (x, y),
        Orientation::FlipHorizontal => (right - x, y),
        Orientation::Rotate180 => (right - x, bottom - y),
        Orientation::FlipVertical => (x, bottom - y),
        Orientation::Rotate90FlipH => (y, x),
        Orientation::Rotate90 => (right - y, x),
        Orientation::Rotate270FlipH => (right - y, bottom - x),
        Orientation::Rotate270 => (y, bottom - x),
    }
}

/// The mapping back to a scan's file pixels when an extent placement embeds
/// a GeoTIFF of the displayed pixels. The TIFF itself has no JPEG orientation.
#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
pub struct ScanExif {
    orientation: u8,
    /// Full display width, height and sampling step of a reduced scan.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reduction: Option<(u32, u32, u32)>,
}

impl ScanExif {
    /// The file-order dimensions for a scan whose displayed pixels are `width` × `height`.
    pub fn file_size(self, width: u64, height: u64) -> (u64, u64) {
        match Orientation::from_exif(self.orientation) {
            Some(Orientation::Rotate90 | Orientation::Rotate270 | Orientation::Rotate90FlipH | Orientation::Rotate270FlipH) => {
                (height, width)
            }
            _ => (width, height),
        }
    }
}

/// A grid of samples seen in file order (control points), or in display order
/// (ordinary reprojection). The bands themselves always stay in display order.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct SampleGrid {
    width: u32,
    height: u32,
    orientation: Orientation,
}

impl SampleGrid {
    /// The number of columns and rows, possibly reduced from the original file.
    pub fn size(self) -> (u32, u32) {
        oriented_size(self.orientation, self.width, self.height)
    }

    /// Whether its rows are the band's, left to right and top to bottom: [`SampleGrid::index`] is
    /// then `row * width + col`.
    pub fn is_upright(self) -> bool {
        self.orientation == Orientation::NoTransforms
    }

    /// The band index of a sample within this grid. Filter neighbours in file
    /// order as well, including the choice of a pixel exactly on a boundary.
    pub fn index(self, col: usize, row: usize) -> Option<usize> {
        let inverse = match self.orientation {
            Orientation::Rotate90 => Orientation::Rotate270,
            Orientation::Rotate270 => Orientation::Rotate90,
            other => other,
        };
        let (w, h) = self.size();
        if col >= w as usize || row >= h as usize {
            return None;
        }
        let (x, y) = to_stored(inverse, w as usize - 1, h as usize - 1, col, row);
        y.checked_mul(self.width as usize)?.checked_add(x)
    }
}

/// Sample every `k`-th stored pixel from the file's top left (the world file's
/// origin), building the bands in display order without a second picture.
fn deinterleave<T: Copy + Into<f32>>(raw: &[T], w: u32, h: u32, ch: usize, k: u32, orientation: Orientation) -> Result<Vec<Vec<f32>>> {
    let (ow, oh) = oriented_size(orientation, w.div_ceil(k), h.div_ceil(k));
    let (ow, oh) = (ow as usize, oh as usize);
    let mut bands: Vec<Vec<f32>> = (0..ch).map(|_| grid(ow, oh)).collect::<Result<_>>()?;
    for row in 0..oh {
        crate::progress::check()?;
        for col in 0..ow {
            let (x, y) = to_stored(orientation, ow - 1, oh - 1, col, row);
            let at = (y * w as usize + x) * k as usize * ch;
            for (c, band) in bands.iter_mut().enumerate() {
                band.push(raw.get(at + c).map_or(f32::NAN, |v| (*v).into()));
            }
        }
    }
    Ok(bands)
}

/// What [`picture_decoder`] read of a picture's headers, and the decoder to read its pixels with.
pub struct Picture<D> {
    pub decoder: D,
    /// A JPEG's EXIF orientation ([`oriented_size`] gives its upright size); `None` for another format.
    pub jpeg_orientation: Option<Orientation>,
    exif: Option<Vec<u8>>,
}

/// Scans, ground overlays and drawn pictures all orient a JPEG.
/// Read the headers from the bounded decoder, regardless of the file name.
pub fn picture_decoder<'a, R: std::io::BufRead + std::io::Seek + 'a>(
    reader: image::ImageReader<R>,
    limits: image::Limits,
) -> image::ImageResult<Picture<impl image::ImageDecoder + 'a>> {
    picture_decoder_sharing(reader, limits, None)
}

/// [`picture_decoder`], a PNG decoder's own allocations (its chunks and its inflated colour
/// profile, which it keeps while the pixels are read) held to `decoder` bytes taken out of
/// `limits`, rather than counted apart from the pixels against all of it. (The PNG decoder skips a
/// profile past its allowance and decodes the pixels all the same.)
fn picture_decoder_sharing<'a, R: std::io::BufRead + std::io::Seek + 'a>(
    mut reader: image::ImageReader<R>,
    mut limits: image::Limits,
    decoder: Option<u64>,
) -> image::ImageResult<Picture<impl image::ImageDecoder + 'a>> {
    use image::ImageDecoder as _;
    let jpeg = reader.format() == Some(image::ImageFormat::Jpeg);
    let mut own = limits.clone();
    if let Some(bytes) = decoder.filter(|_| reader.format() == Some(image::ImageFormat::Png)) {
        own.max_alloc = Some(bytes);
        limits.max_alloc = limits.max_alloc.map(|max| max.saturating_sub(bytes));
    }
    reader.limits(own);
    let mut decoder = reader.into_decoder()?;
    // Charge the picture's own buffer as ImageReader::decode does.
    limits.reserve(decoder.total_bytes())?;
    decoder.set_limits(limits)?;
    let exif = if jpeg { decoder.exif_metadata()? } else { None };
    let jpeg_orientation = if jpeg { Some(decoder.orientation()?) } else { None };
    Ok(Picture { decoder, jpeg_orientation, exif })
}

/// Reads a PNG or JPEG as a raster with no coordinates (`georeferenced` is false): its bands as
/// they are (grey, grey and alpha, RGB, RGBA; 8 or 16 bits). A picture is decoded whole, so one
/// whose decoded size passes four times [`max_samples`] bytes is refused (save it as a TIFF); one
/// with more than [`max_samples`] samples is read at every second pixel, with its `overview` set.
/// A JPEG follows its EXIF orientation and says when its GPS position wasn't used (`DroppedPhotoPosition`).
pub fn read_scan<R: std::io::BufRead + std::io::Seek>(name: &str, source: R) -> Result<Raster> {
    read_scan_limited(name, source, max_samples())
}

/// [`read_scan`], holding at most `max` samples (the tests' small limit exercises the reduction).
fn read_scan_limited<R: std::io::BufRead + std::io::Seek>(name: &str, mut source: R, max: usize) -> Result<Raster> {
    use image::DynamicImage as D;
    use std::io::SeekFrom;
    let fail = |e: &dyn std::fmt::Display| DataError::Format(format!("{name}: {e}"));
    let too_large = || fail(&"the picture is too large to open: save it as a TIFF, which is read at a reduced size");
    // The decoded picture, before its samples become `f32`: as the GeoTIFF reader allows.
    let allowance = (max as u64).saturating_mul(4);
    // The decoders read a file whole before any limit applies, and a picture's file is smaller
    // than its pixels: a larger file is refused unread. (Whatever the extension says, the
    // content is what is decoded.)
    let len = source.seek(SeekFrom::End(0)).map_err(|e| fail(&e))?;
    source.seek(SeekFrom::Start(0)).map_err(|e| fail(&e))?;
    if len > allowance {
        return Err(too_large());
    }
    // A JPEG's GPS position that can't be read is said, as one that wasn't used is: walked on its own, which stops at the EXIF.
    let unreadable = crate::photo::position_unreadable(&mut source);
    source.seek(SeekFrom::Start(0)).map_err(|e| fail(&e))?;
    let reader = image::ImageReader::new(source).with_guessed_format().map_err(|e| fail(&e))?;
    let mut limits = image::Limits::default();
    limits.max_alloc = Some(allowance);
    let refused = |e: image::ImageError| match e {
        image::ImageError::Limits(_) => too_large(),
        e => fail(&e),
    };
    let Picture { decoder, jpeg_orientation, exif } = picture_decoder(reader, limits).map_err(refused)?;
    let img = D::from_decoder(decoder).map_err(refused)?;
    let orientation = jpeg_orientation.unwrap_or(Orientation::NoTransforms);
    let img = if matches!(
        img,
        D::ImageLuma8(_)
            | D::ImageLumaA8(_)
            | D::ImageRgb8(_)
            | D::ImageRgba8(_)
            | D::ImageLuma16(_)
            | D::ImageLumaA16(_)
            | D::ImageRgb16(_)
            | D::ImageRgba16(_)
    ) {
        img
    } else {
        D::ImageRgba8(img.into_rgba8())
    };
    let (w, h) = (img.width(), img.height());
    let ch = usize::from(img.color().channel_count());
    // The step a picture is read at to fit the budget, shared by its channels: a × ch > max
    // exactly when a > ⌊max / ch⌋.
    let k = step_within(w as usize, h as usize, max / ch.max(1)).and_then(|k| u32::try_from(k).ok()).ok_or_else(too_large)?;
    let (bands, color, data_type) = match &img {
        D::ImageLuma8(i) => (deinterleave(i.as_raw(), w, h, ch, k, orientation)?, ColorHint::Gray, "UInt8"),
        D::ImageLumaA8(i) => (deinterleave(i.as_raw(), w, h, ch, k, orientation)?, ColorHint::GrayAlpha, "UInt8"),
        D::ImageRgb8(i) => (deinterleave(i.as_raw(), w, h, ch, k, orientation)?, ColorHint::Rgb { alpha: false }, "UInt8"),
        D::ImageRgba8(i) => (deinterleave(i.as_raw(), w, h, ch, k, orientation)?, ColorHint::Rgb { alpha: true }, "UInt8"),
        D::ImageLuma16(i) => (deinterleave(i.as_raw(), w, h, ch, k, orientation)?, ColorHint::Gray, "UInt16"),
        D::ImageLumaA16(i) => (deinterleave(i.as_raw(), w, h, ch, k, orientation)?, ColorHint::GrayAlpha, "UInt16"),
        D::ImageRgb16(i) => (deinterleave(i.as_raw(), w, h, ch, k, orientation)?, ColorHint::Rgb { alpha: false }, "UInt16"),
        D::ImageRgba16(i) => (deinterleave(i.as_raw(), w, h, ch, k, orientation)?, ColorHint::Rgb { alpha: true }, "UInt16"),
        _ => return Err(fail(&"this pixel format isn't supported")),
    };
    drop(img);
    let (w, h) = oriented_size(orientation, w, h);
    let (ow, oh) = (w.div_ceil(k), h.div_ceil(k));
    let mut r = Raster::new(name, ow, oh, bands, unreferenced(ow, oh), Crs::LonLat, None, color, data_type)?;
    r.georeferenced = false;
    r.overview = (k > 1).then_some((w, h));
    r.step = k;
    r.lost.extend(exif.as_deref().and_then(unused_gps).or_else(|| unreadable.then(unreadable_gps)));
    r.scan_orientation = jpeg_orientation;
    Ok(r)
}

/// A picture (PNG or JPEG) oriented by JPEG EXIF, laid over a longitude/latitude box (west, south, east, north) and
/// turned `rotation` degrees counter-clockwise about its centre: an RGBA raster, as a KML ground
/// overlay is. Pictures are at most 4096 pixels a side. After rotation the limits
/// are 16,384 pixels a side and 32 million pixels in all.
pub fn from_image(name: &str, bytes: &[u8], bbox: [f64; 4], rotation: f64) -> Result<Raster> {
    match from_image_within(name, bytes, bbox, rotation, None)? {
        Some(raster) => Ok(raster),
        None => Err(DataError::Format(format!("{name}: the picture is too large to decode"))),
    }
}

/// [`from_image`], bounded by `max_bytes` when given: decoder header/profile allocations and the
/// peak decoded RGBA pixels plus output float bands (using the actual rotated grid dimensions)
/// must fit within `max_bytes`, returning `Ok(None)` before decoding when they do not.
pub fn from_image_within(name: &str, bytes: &[u8], bbox: [f64; 4], rotation: f64, max_bytes: Option<usize>) -> Result<Option<Raster>> {
    use image::ImageDecoder as _;
    let [w, s, e, n] = bbox;
    if !(w < e && s < n) {
        return Err(DataError::Format(format!("{name}: an empty box")));
    }
    let reader = image::ImageReader::new(std::io::Cursor::new(bytes))
        .with_guessed_format()
        .map_err(|e| DataError::Format(format!("{name}: {e}")))?;
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(4096);
    limits.max_image_height = Some(4096);
    let max = max_bytes.map_or(128 << 20, |m| (128 << 20).min(m as u64));
    limits.max_alloc = Some(max);
    // Within a budget, an eighth of it for a PNG decoder's own allocations, the rest for the pixels.
    // Other formats (such as JPEG) keep the full allowance.
    let share = max_bytes.filter(|_| reader.format() == Some(image::ImageFormat::Png)).map(|_| max / 8);
    let max_bytes = max_bytes.map(|m| m.saturating_sub(usize::try_from(share.unwrap_or(0)).unwrap_or(usize::MAX)));
    let fail = |e: image::ImageError| DataError::Format(format!("{name}: {e}"));
    let over_budget = |e: &image::ImageError| {
        max_bytes.is_some() && matches!(e, image::ImageError::Limits(l) if l.kind() == image::error::LimitErrorKind::InsufficientMemory)
    };
    let Picture { decoder, jpeg_orientation, .. } = match picture_decoder_sharing(reader, limits, share) {
        Ok(picture) => picture,
        Err(e) if over_budget(&e) => return Ok(None),
        Err(e) => return Err(fail(e)),
    };
    let orientation = jpeg_orientation.unwrap_or(Orientation::NoTransforms);
    let (w0, h0) = decoder.dimensions();
    let (width, height) = oriented_size(orientation, w0, h0);
    let transform =
        GeoTransform { origin_x: w, origin_y: n, pixel_width: (e - w) / f64::from(width), pixel_height: -(n - s) / f64::from(height) };
    let decode = || match image::DynamicImage::from_decoder(decoder) {
        Ok(img) => Ok(Some(img.into_rgba8())),
        Err(e) if over_budget(&e) => Ok(None),
        Err(e) => Err(fail(e)),
    };
    let color = ColorHint::Rgb { alpha: true };
    let rgba_bytes = u64::from(w0).saturating_mul(u64::from(h0)).saturating_mul(4);
    if !rotation.is_finite() || rotation.abs() < 1e-9 {
        let out_bytes = u64::from(width).saturating_mul(u64::from(height)).saturating_mul(16);
        if max_bytes.is_some_and(|max| rgba_bytes.saturating_add(out_bytes) > max as u64) {
            return Ok(None);
        }
        let Some(img) = decode()? else { return Ok(None) };
        let bands = deinterleave(img.as_raw(), w0, h0, 4, 1, orientation)?;
        drop(img);
        return Raster::new(name, width, height, bands, transform, Crs::LonLat, None, color, "UInt8").map(Some);
    }
    // Check the turned box before decoding. Sample the original RGBA pixels
    // directly so a rotated overlay never holds two sets of float bands.
    let (w, h) = (f64::from(width), f64::from(height));
    let (sin, cos) = rotation.to_radians().sin_cos();
    // The pixel grid is square in the picture; a turn in coordinates is a turn of the pixels
    // scaled by the cell's aspect.
    let (px, py) = (transform.pixel_width, -transform.pixel_height);
    let (cx, cy) = (transform.origin_x + w * px / 2.0, transform.origin_y - h * py / 2.0);
    let corners =
        [(-w / 2.0 * px, -h / 2.0 * py), (w / 2.0 * px, -h / 2.0 * py), (w / 2.0 * px, h / 2.0 * py), (-w / 2.0 * px, h / 2.0 * py)];
    let turned: Vec<(f64, f64)> = corners.iter().map(|(x, y)| (x * cos - y * sin, x * sin + y * cos)).collect();
    let (min_x, max_x) = turned.iter().fold((f64::MAX, f64::MIN), |(a, b), (x, _)| (a.min(*x), b.max(*x)));
    let (min_y, max_y) = turned.iter().fold((f64::MAX, f64::MIN), |(a, b), (_, y)| (a.min(*y), b.max(*y)));
    let ow = ((max_x - min_x) / px).ceil().max(1.0) as u32;
    let oh = ((max_y - min_y) / py).ceil().max(1.0) as u32;
    // Capping a side at the original pixel size would cut off the rest of the overlay.
    if ow > 16384 || oh > 16384 || u64::from(ow) * u64::from(oh) > 32 << 20 {
        return Err(DataError::Format(format!("{name}: the turned picture is too large ({ow} × {oh} pixels)")));
    }
    let out_bytes = u64::from(ow).saturating_mul(u64::from(oh)).saturating_mul(16);
    if max_bytes.is_some_and(|max| rgba_bytes.saturating_add(out_bytes) > max as u64) {
        return Ok(None);
    }
    let Some(img) = decode()? else { return Ok(None) };
    let mut bands = (0..4).map(|_| filled(ow as usize, oh as usize, 0.0f32)).collect::<Result<Vec<_>>>()?;
    for row in 0..oh {
        crate::progress::check()?;
        for col in 0..ow {
            // The output pixel's centre, turned back into the picture.
            let x = min_x + (f64::from(col) + 0.5) * px;
            let y = max_y - (f64::from(row) + 0.5) * py;
            let (sx, sy) = (x * cos + y * sin, -x * sin + y * cos);
            let (c, rr) = ((sx / px + w / 2.0).floor(), (h / 2.0 - sy / py).floor());
            if c < 0.0 || rr < 0.0 || c >= w || rr >= h {
                continue;
            }
            let (x, y) = to_stored(orientation, width - 1, height - 1, c as u32, rr as u32);
            let pixel = img.get_pixel_checked(x, y).ok_or_else(|| DataError::Format(format!("{name}: pixel outside the picture")))?;
            let dst = row as usize * ow as usize + col as usize;
            for (out, v) in bands.iter_mut().zip(pixel.0) {
                if let Some(o) = out.get_mut(dst) {
                    *o = f32::from(v);
                }
            }
        }
    }
    drop(img);
    let transform = GeoTransform { origin_x: cx + min_x, origin_y: cy + max_y, pixel_width: px, pixel_height: -py };
    Raster::new(name, ow, oh, bands, transform, Crs::LonLat, None, color, "UInt8").map(Some)
}

/// The size, in cells of a pixel's area, of the north-up box around `w`×`h` pixels placed by
/// `[x per column, x per row, y per column, y per row]`, as [`north_up`] sizes its grid.
fn turned_size([xc, xr, yc, yr]: [f64; 4], w: u32, h: u32) -> (u32, u32) {
    let cell = (xc * yr - xr * yc).abs().sqrt();
    let (fw, fh) = (f64::from(w), f64::from(h));
    let span = |a: f64, b: f64| (0.0f64).max(a).max(b).max(a + b) - (0.0f64).min(a).min(b).min(a + b);
    // A thousandth of a cell of slack, so a size that is whole on paper isn't rounded up by noise.
    let n = |len: f64| ((len / cell) - 1e-3).ceil().clamp(1.0, f64::from(u32::MAX)) as u32;
    if !cell.is_normal() {
        return (w.max(1), h.max(1));
    }
    (n(span(fw * xc, fh * xr)), n(span(fw * yc, fh * yr)))
}

/// A `w`×`h` image placed by a rotated or skewed `affine` (GDAL's order: x, x per column, x per
/// row, y, y per column, y per row), resampled (nearest pixel) to the north-up grid of square
/// pixels over its bounding box: pixels of the same area, coarser if that would hold more than
/// `max` samples. Outside the image is NaN (transparent). Returns the bands, their size and grid.
fn north_up<B: AsRef<[f32]>>(bands: &[B], w: u32, h: u32, affine: [f64; 6], max: usize) -> Result<(Vec<Vec<f32>>, u32, u32, GeoTransform)> {
    north_up_from(bands, SampleGrid { width: w, height: h, orientation: Orientation::NoTransforms }, affine, max)
}

/// Dimensions and grid origin for resampling a `w × h` raster with `nbands` bands and an affine
/// transform into a north-up grid within `max` samples: returns `(ow, oh, cell, min_x, max_y)`.
pub(crate) fn north_up_size(w: u32, h: u32, nbands: usize, affine: [f64; 6], max: usize) -> Result<(u32, u32, f64, f64, f64)> {
    let [x0, xc, xr, y0, yc, yr] = affine;
    let det = xc * yr - xr * yc;
    if !affine.iter().all(|v| v.is_finite()) || !det.is_normal() {
        return Err(DataError::Format("the raster has no usable georeferencing".into()));
    }
    let (fw, fh) = (f64::from(w), f64::from(h));
    let corners = [(0.0, 0.0), (fw, 0.0), (0.0, fh), (fw, fh)].map(|(c, r)| (x0 + c * xc + r * xr, y0 + c * yc + r * yr));
    let (min_x, max_x) = corners.iter().fold((f64::MAX, f64::MIN), |(a, b), (x, _)| (a.min(*x), b.max(*x)));
    let (min_y, max_y) = corners.iter().fold((f64::MAX, f64::MIN), |(a, b), (_, y)| (a.min(*y), b.max(*y)));
    let nbands = nbands.max(1);
    let mut cell = det.abs().sqrt();
    let size = |cell: f64| (((max_x - min_x) / cell).ceil().max(1.0), ((max_y - min_y) / cell).ceil().max(1.0));
    let (mut ow, mut oh) = size(cell);
    // A strong skew spreads the image over a much larger box: coarser pixels keep it in bounds,
    // each step at least 1% coarser so a box rounded up past the limit still shrinks.
    for _ in 0..64 {
        let n = ow * oh * nbands as f64;
        if n <= max as f64 && ow <= f64::from(u32::MAX) && oh <= f64::from(u32::MAX) {
            break;
        }
        cell *= (n / max.max(1) as f64).sqrt().max(1.01);
        (ow, oh) = size(cell);
    }
    if ow * oh * nbands as f64 > max as f64 {
        return Err(DataError::Format(format!("{w} × {h} pixels turned is too large to open")));
    }
    Ok((ow as u32, oh as u32, cell, min_x, max_y))
}

/// A rotated world file already resamples its input. Look up each stored pixel
/// in the oriented bands so failure still hands back the original scan.
fn north_up_from<B: AsRef<[f32]>>(
    bands: &[B],
    grid: SampleGrid,
    affine: [f64; 6],
    max: usize,
) -> Result<(Vec<Vec<f32>>, u32, u32, GeoTransform)> {
    let (w, h) = grid.size();
    let [x0, xc, xr, y0, yc, yr] = affine;
    let det = xc * yr - xr * yc;
    let (fw, fh) = (f64::from(w), f64::from(h));
    let (ow, oh, cell, min_x, max_y) = north_up_size(w, h, bands.len(), affine, max)?;
    let mut out = (0..bands.len()).map(|_| filled(ow as usize, oh as usize, f32::NAN)).collect::<Result<Vec<_>>>()?;
    for row in 0..oh {
        let y = max_y - (f64::from(row) + 0.5) * cell - y0;
        for col in 0..ow {
            let x = min_x + (f64::from(col) + 0.5) * cell - x0;
            // The output pixel's centre, back in the image's columns and rows.
            let (c, r) = (((yr * x - xr * y) / det).floor(), ((xc * y - yc * x) / det).floor());
            if !(0.0..fw).contains(&c) || !(0.0..fh).contains(&r) {
                continue;
            }
            let Some(src) = grid.index(c as usize, r as usize) else { continue };
            let dst = row as usize * ow as usize + col as usize;
            for (o, b) in out.iter_mut().zip(bands) {
                if let (Some(o), Some(v)) = (o.get_mut(dst), b.as_ref().get(src)) {
                    *o = *v;
                }
            }
        }
    }
    Ok((out, ow, oh, GeoTransform { origin_x: min_x, origin_y: max_y, pixel_width: cell, pixel_height: -cell }))
}

/// [`read_bytes`], and for a PDF its page `page` (its number; the first when `None`), placed by
/// its coordinates when `place` (a scan otherwise): an upload or download of a PDF, and a
/// project's copy of one reopened at the page it was added at.
pub fn read_bytes_page(file_name: &str, bytes: &[u8], page: Option<&str>, place: bool) -> Result<Raster> {
    if is_gpkg_name(file_name) {
        #[cfg(not(target_arch = "wasm32"))]
        return gpkg::read_bytes(bytes, page);
        #[cfg(target_arch = "wasm32")]
        {
            let _ = (page, place);
            return Err(DataError::Unsupported(GPKG_RASTER_DESKTOP_ONLY.into()));
        }
    }
    if hdf4::is_hdf_name(file_name) {
        return hdf4::read_bytes(file_name, bytes, page, None).map(|read| read.raster);
    }
    if !is_pdf_name(file_name) {
        return read_bytes(file_name, bytes);
    }
    #[cfg(feature = "pdf")]
    {
        // Refused before the contents are copied.
        if bytes.len() as u64 > pdf::MAX_BYTES {
            return Err(DataError::Format(format!("the PDF is larger than {} MB, too large to open", pdf::MAX_BYTES >> 20)));
        }
        let name = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
        pdf::read_bytes(name, bytes.to_vec(), page, place)
    }
    #[cfg(not(feature = "pdf"))]
    {
        let _ = (page, place);
        Err(DataError::Unsupported(PDF_ELSEWHERE.into()))
    }
}

/// Reads an owned upload or embedded raster without copying PDF bytes for the decoder.
/// Other formats borrow the same buffer, as [`read_bytes_page`] does.
pub fn read_shared_page(file_name: &str, bytes: std::sync::Arc<Vec<u8>>, page: Option<&str>, place: bool) -> Result<Raster> {
    #[cfg(feature = "pdf")]
    if is_pdf_name(file_name) {
        let name = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
        return pdf::read_shared(name, bytes, page, place);
    }
    read_bytes_page(file_name, &bytes, page, place)
}

/// An ASCII grid's file name, without opening it; accepted by both file and byte readers.
pub fn is_ascii_name(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("asc"))
}

/// Whether `name` is a TIFF's (`.tif`, `.tiff`), which a `"crs"` given can place (#4500).
pub fn is_tiff_name(name: &str) -> bool {
    Path::new(name).extension().is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"))
}

/// What a `"crs"` given (`text`) for a GeoTIFF whose own system, `own`, places it says when the
/// file is read where its system is taken from its header (read in place): the system given is set
/// aside, unless it is the file's. An error when `text` isn't a coordinate system.
pub fn given_crs_set_aside(text: &str, own: Crs) -> Result<Option<String>> {
    let text = text.trim();
    if text.is_empty() {
        return Ok(None);
    }
    let (given, _) = ascii_crs(text)?;
    Ok((given != own).then(|| crs_set_aside(given, own)))
}

/// What a `.prj` beside a file placed by the `"crs"` given (`given`) says, as for an ASCII grid
/// ([`read_ascii`]): one naming another system is set aside, one that can't be read (or names a
/// system RustGIS doesn't know) isn't read, and one naming the same, or none there, says nothing.
/// One that is read also says the vertical system it gives after its own, which the system given
/// doesn't keep either. A refusal of the run's guard stops the read.
fn prj_set_aside(path: &Path, given: Crs) -> Result<Vec<crate::loss::Note>> {
    let unread =
        || vec![crate::loss::Note::plain(format!("the .prj file isn't read: the coordinate system given ({}) is used", given.label()))];
    Ok(match sidecar_crs(path) {
        Err(DataError::Io(e)) if crate::open_guard::refusal(&e) => return Err(DataError::Io(e)),
        Ok((Some(prj), notes)) => {
            let other = (prj != given).then(|| {
                crate::loss::Note::plain(format!(
                    "the .prj file's coordinate system ({}) is set aside for the one given ({})",
                    prj.label(),
                    given.label()
                ))
            });
            let vertical = notes.into_iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs));
            other.into_iter().chain(vertical.map(|n| n.prefixed("the .prj file"))).collect()
        }
        // A `.prj` there that can't be read, or names a system RustGIS doesn't know.
        Ok((None, notes)) if !notes.is_empty() => unread(),
        Err(_) => unread(),
        Ok((None, _)) => Vec::new(),
    })
}

/// What a TIFF with no GeoTIFF tags (read without coordinates) says of a `"crs"` given: there is
/// nothing for it to place (#4500). `None` for one that has coordinates.
fn untagged_ignores_crs(read: &Raster, why: &str) -> Option<crate::loss::Note> {
    (!read.georeferenced).then(|| crate::loss::Note::plain(format!("the \"crs\" given is ignored: {why}")))
}

/// Why a file on disk with no GeoTIFF tags takes no `"crs"`.
const UNTAGGED_FILE: &str =
    "the TIFF has no GeoTIFF tags (no coordinates for it to place), so it opens as a scan, unless a world file and .prj beside it place it";
/// Why an upload with no GeoTIFF tags takes no `"crs"`.
const UNTAGGED_UPLOAD: &str = "the TIFF has no GeoTIFF tags (no coordinates for it to place), so it opens as a scan";

/// What a file naming its own usable coordinate system, `own`, says of a `"crs"` given that differs.
pub(crate) fn crs_set_aside(given: Crs, own: Crs) -> String {
    format!("the \"crs\" given ({}) is set aside: the file names its own coordinate system, {}, which is used", given.label(), own.label())
}

/// [`read_shared_page`], using the caller's coordinate system for an ASCII grid, or for a TIFF whose
/// own system doesn't place it (#4500); a TIFF read as a scan when `place` is false. The original
/// bytes stay shared, including when an embedded grid is reopened with its saved CRS.
pub fn read_shared_page_with_crs(
    file_name: &str,
    bytes: std::sync::Arc<Vec<u8>>,
    page: Option<&str>,
    place: bool,
    crs: Option<&str>,
) -> Result<Raster> {
    if is_ascii_name(file_name) {
        return read_ascii_bytes(file_name, &bytes, crs);
    }
    if hdf4::is_hdf_name(file_name) {
        return hdf4::read_bytes(file_name, &bytes, page, crs).map(|read| read.raster);
    }
    // A TIFF opened as a scan, or given a system (#4500), as a file on disk is.
    let given = crs.map(str::trim).filter(|c| !c.is_empty() && place);
    let sparse = cog::Sparse::is_container(&bytes);
    if is_tiff_name(file_name) && (!place || given.is_some()) && !sparse {
        let name = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
        return read_tiff_asked(name, &bytes, given);
    }
    // Nor do they open as a scan: a refusal for want of a system says what does (#4500).
    let mut r = read_shared_page(file_name, bytes, page, place).map_err(|e| match e {
        DataError::Format(m) if sparse && !place && m.ends_with(geotiff::IN_PARTS) => {
            DataError::Format(format!("{}{}", m.trim_end_matches(geotiff::IN_PARTS), geotiff::IN_PARTS_NO_SCAN))
        }
        e => e,
    })?;
    // The parts of a large upload take no system: one that names its own says the one given is set
    // aside, as a whole read does (one that names none is refused, saying what opens it).
    // A system assumed for it (WGS 84 for degrees, said as such) isn't one it names: the system
    // given is said not to be applied.
    if let Some(text) = given.filter(|_| sparse && is_tiff_name(file_name)) {
        if r.georeferenced && !r.crs_assumed {
            r.lost.extend(given_crs_set_aside(text, r.crs)?.map(crate::loss::Note::plain));
        } else {
            r.lost.push(crate::loss::Note::plain(
                "the \"crs\" given isn't applied: a GeoTIFF this large is read in the browser in parts, which take none",
            ));
        }
    }
    Ok(r)
}

/// A TIFF's `bytes` read as a scan (`given` `None`), or with the system `given` placing one whose
/// own doesn't (#4500), and what reading that system approximated when it is the one used.
fn read_tiff_asked(name: &str, bytes: &[u8], given: Option<&str>) -> Result<Raster> {
    let given = given.map(ascii_crs).transpose()?;
    let asked = match &given {
        Some((c, _)) => geotiff::Asked::Given(*c),
        None => geotiff::Asked::Scan,
    };
    let mut r = geotiff::read_asked_with_pam(std::io::Cursor::new(bytes), name, None, Some(asked))?;
    r.lost.extend(given.as_ref().and_then(|_| untagged_ignores_crs(&r, UNTAGGED_UPLOAD)));
    if let Some((c, note)) = given
        && r.crs == c
    {
        r.lost.extend(note);
    }
    Ok(r)
}

/// Reads ASCII-grid bytes without a sidecar, using the caller's CRS when supplied.
pub fn read_ascii_bytes(file_name: &str, bytes: &[u8], crs: Option<&str>) -> Result<Raster> {
    if bytes.len() as u64 > MAX_ASCII_BYTES {
        return Err(DataError::Format("the ASCII grid is too large to open".into()));
    }
    let text = std::str::from_utf8(bytes).map_err(|_| DataError::Format("not a text file".into()))?;
    let name = Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("raster");
    let given = crs.map(str::trim).filter(|c| !c.is_empty()).map(ascii_crs).transpose()?;
    let mut r = ascii::read(text, name, given.as_ref().map(|(crs, _)| *crs))?;
    if let Some((_, note)) = given {
        r.lost.extend(note);
    }
    Ok(r)
}

/// An ASCII grid's or GeoTIFF's explicit coordinate system (EPSG code, PROJ text or WKT) and what
/// reading it approximated, said as the `crs` parameter's.
fn ascii_crs(text: &str) -> Result<(Crs, Vec<crate::loss::Note>)> {
    let (crs, note) = if text.contains('[') {
        let (crs, notes) = wkt::read_wkt_noted(text).map_err(DataError::Format)?;
        // On another body the body's own notice says the system once; its heights' vertical system,
        // which isn't kept, is still said (#4859).
        let notes =
            if crs.is_planetary() { wkt::file_crs_note(text, crs).into_iter().chain(wkt::vertical_note(text)).collect() } else { notes };
        (crs, notes)
    } else {
        let crs = Crs::parse(text).map_err(DataError::Format)?;
        // A PROJ definition naming an ellipsoid and no shift to WGS 84 is said, as a WKT's datum is.
        let note = wkt::typed_crs_note(text, crs).or_else(|| {
            crs.lacks_datum_shift().then(|| crate::loss::Note::loss(crate::loss::LossCode::ApproximatedDatum, zarr::NO_DATUM_SHIFT))
        });
        (crs, note.into_iter().collect())
    };
    Ok((crs, note.into_iter().map(|n| n.prefixed("crs")).collect()))
}

/// Reads a raster from a file's name and bytes (a browser upload); a PDF's first page.
pub fn read_bytes(file_name: &str, bytes: &[u8]) -> Result<Raster> {
    // A GeoPackage's first raster table; `read_bytes_page` reads it without coming back here.
    if is_pdf_name(file_name) || is_gpkg_name(file_name) || hdf4::is_hdf_name(file_name) {
        return read_bytes_page(file_name, bytes, None, true);
    }
    let p = Path::new(file_name);
    let name = p.file_stem().and_then(|s| s.to_str()).unwrap_or("raster").to_string();
    let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        // The parts of a large GeoTIFF the web app read (see `geotiff::read_sparse`).
        "tif" | "tiff" if cog::Sparse::is_container(bytes) => {
            let parts = cog::Sparse::from_container(bytes).ok_or_else(|| DataError::Format("a damaged GeoTIFF part file".into()))?;
            match geotiff::read_saved_parts(&parts, &name)? {
                geotiff::Partial::Done(r) => Ok(*r),
                geotiff::Partial::Need(..) => Err(DataError::Format("the parts of the GeoTIFF kept don't hold the whole overview".into())),
            }
        }
        "tif" | "tiff" => geotiff::read(std::io::Cursor::new(bytes), &name),
        "png" | "jpg" | "jpeg" => read_scan(&name, std::io::Cursor::new(bytes)),
        "asc" => read_ascii_bytes(file_name, bytes, None),
        "grb" | "grib" | "grb2" | "grib2" => grib::read_bytes(bytes, &name),
        // An upload keeps its file name, which places an SRTM tile.
        "hgt" => hgt::read(file_name, bytes),
        e if ELEVATION_EXTENSIONS.contains(&e) => dted::read(file_name, bytes),
        "ctl" => Err(DataError::Format(grads::NEEDS_ITS_DATA.into())),
        other => Err(DataError::NoReader(format!(".{other}"))),
    }
}

/// An ASCII grid at `path`, with an explicit CRS in preference to the `.prj` next to it.
pub(crate) fn read_ascii(path: &Path, text: &str, name: &str, nodata: Option<f64>, given: Option<&str>) -> Result<Raster> {
    let mut set_aside = Vec::new();
    let (crs, note) = match given.map(str::trim).filter(|c| !c.is_empty()) {
        Some(system) => {
            let (crs, note) = ascii_crs(system)?;
            // One the run's guard refuses stops the read, a system given or not (#4005).
            set_aside = prj_set_aside(path, crs)?;
            (Some(crs), note)
        }
        None => {
            let (crs, note) = sidecar_crs(path)?;
            (crs, note.into_iter().map(|n| n.prefixed("the .prj file")).collect())
        }
    };
    // An unreadable definition explains the assumption itself; a missing definition says it is
    // missing. A readable system keeps its other notes, without repeating the planetary body.
    let mut r = ascii::read_with_nodata(text, name, crs, nodata, note.first().map(crate::loss::Note::as_str).filter(|_| crs.is_none()))?;
    if crs.is_some() {
        r.lost.extend(note);
    }
    r.lost.extend(set_aside);
    Ok(r)
}

/// The coordinate system and WKT notice in the `.prj` next to an ASCII grid. An unreadable
/// definition returns no system and explains why, so the grid says it assumes longitude/latitude. Another body's system RustGIS
/// doesn't understand is an error instead, because the grid would land in the wrong place as
/// longitude/latitude.
fn sidecar_crs(path: &Path) -> Result<(Option<Crs>, Vec<crate::loss::Note>)> {
    let found = prj_path(path);
    let prj = found.as_deref().map(read_prj_file).transpose()?.flatten();
    prj_crs(prj.as_deref(), found.is_some())
}

/// The coordinate system a `.prj`'s text `prj` gives, with what it notes, as [`sidecar_crs`] reads
/// one; `there`: a `.prj` is there, whose text is `None` when it can't be read as text.
pub(crate) fn prj_crs(prj: Option<&str>, there: bool) -> Result<(Option<Crs>, Vec<crate::loss::Note>)> {
    let Some(prj) = prj else {
        // One that is there but can't be read as text (not UTF-8, too large to be one) is said too.
        return Ok((None, there.then(|| crate::loss::Note::plain("it can't be read as text")).into_iter().collect()));
    };
    match wkt::read_wkt_noted(prj) {
        Ok((crs, notes)) => {
            // The raster's body channel reports planetary interpretation once; datum and
            // projection notices from this sidecar must otherwise be preserved, and so must a
            // shift the file gives that isn't applied, and a vertical system for heights that isn't kept
            // (#4859).
            let notes =
                if crs.is_planetary() { wkt::file_crs_note(prj, crs).into_iter().chain(wkt::vertical_note(prj)).collect() } else { notes };
            Ok((Some(crs), notes))
        }
        Err(e) => match planetary::refused_wkt(prj, &e) {
            Some(refused) => Err(DataError::Format(format!("the .prj file: {refused}"))),
            None => Ok((None, vec![crate::loss::Note::plain(e)])),
        },
    }
}

/// Whether a world file lays a `w` × `h` picture somewhere on Earth in `crs`: its corners convert,
/// and in a geographic system lie within the poles and at longitudes wrapping explains (the
/// check [`Raster::placed_by_world_file`] makes, on the corners alone, without the pixels).
pub(crate) fn lands_on_earth(wf: &world::WorldFile, crs: Crs, w: u32, h: u32) -> bool {
    world_placement(wf, crs, w, h, (1.0, 1.0)).is_ok()
}

/// Where a world file lays a `w` × `h` picture whose pixels each span `(sx, sy)` of the file's, in
/// `crs`: the affine of those pixels' corners (GDAL's order) and the system's transformer, or why
/// it lays the picture nowhere it can be drawn. Checked on the box of its corners, before any
/// pixel moves: the grid over it must be valid with an extent, and in a geographic system its
/// corners within the poles and at longitudes wrapping explains, since the extent clamps
/// latitudes and wraps longitudes and can't show numbers in another system (UTM meters with a
/// longitude/latitude .prj).
fn world_placement(
    wf: &world::WorldFile,
    crs: Crs,
    w: u32,
    h: u32,
    (sx, sy): (f64, f64),
) -> std::result::Result<([f64; 6], Transformer), String> {
    let transformer = crs.transformer()?;
    let [x0, xc, xr, y0, yc, yr] = wf.affine();
    let affine = [x0, xc * sx, xr * sy, y0, yc * sx, yr * sy];
    let (fw, fh) = (f64::from(w), f64::from(h));
    let corners = [(0.0, 0.0), (fw, 0.0), (0.0, fh), (fw, fh)]
        .map(|(c, r)| (affine[0] + c * affine[1] + r * affine[2], affine[3] + c * affine[4] + r * affine[5]));
    let (min_x, max_x) = corners.iter().fold((f64::MAX, f64::MIN), |(a, b), (x, _)| (a.min(*x), b.max(*x)));
    let (min_y, max_y) = corners.iter().fold((f64::MAX, f64::MIN), |(a, b), (_, y)| (a.min(*y), b.max(*y)));
    let boxed = GeoTransform {
        origin_x: min_x,
        origin_y: max_y,
        pixel_width: (max_x - min_x) / fw.max(1.0),
        pixel_height: -(max_y - min_y) / fh.max(1.0),
    };
    let on_earth = !transformer.is_geographic() || (min_y >= -90.5 && max_y <= 90.5 && min_x >= -540.0 && max_x <= 540.0);
    if !boxed.is_valid() || !on_earth || extent_of(&boxed, &transformer, w, h).is_empty() {
        return Err(format!("it places the picture nowhere it can be drawn in {}", crs.label()));
    }
    Ok((affine, transformer))
}

/// The `.prj` next to a file, in whichever case it is spelled (`.PRJ`, beside an `IMAGE.TFW`),
/// for file systems that tell them apart.
fn prj_path(path: &Path) -> Option<std::path::PathBuf> {
    crate::sidecar::find_one(path, "prj")
}

/// Whether a `.prj` sidecar file exists next to `path` (case-insensitively on the extension).
pub fn has_prj(path: &Path) -> bool {
    prj_path(path).is_some()
}

/// The text of the `.prj` next to a file (`None` when there's none, or it's too large to be one).
/// One the run's guard refuses is the error ([`crate::open_guard::check`]), whatever its size.
pub fn read_prj(path: &Path) -> Result<Option<String>> {
    prj_path(path).map_or(Ok(None), |prj| Ok(read_prj_file(&prj)?))
}

/// The text of the `.prj` at `prj` (`None` when it isn't a file, or it's too large to be one).
/// One the run's guard refuses is that error ([`crate::open_guard::check`]), not none, whatever its
/// size.
pub(crate) fn read_prj_file(prj: &Path) -> std::io::Result<Option<String>> {
    let Ok(meta) = std::fs::metadata(prj) else { return Ok(None) };
    if !meta.is_file() {
        return Ok(None);
    }
    crate::open_guard::check(prj)?;
    if meta.len() > 1 << 20 {
        return Ok(None);
    }
    match crate::provenance::read_to_string(prj) {
        Ok(text) => Ok(Some(text)),
        Err(e) if crate::open_guard::refusal(&e) => Err(e),
        Err(_) => Ok(None),
    }
}

/// Longitude/latitude bounds of a `width` × `height` grid placed by `transform` in `transformer`'s
/// system, from points along its edges and inside it ([`Raster::compute_extent`]): also for a
/// placement checked before any pixel is moved.
/// The extent is empty when none of the sampled points can be placed.
pub fn extent_of(transform: &GeoTransform, transformer: &Transformer, width: u32, height: u32) -> Extent {
    let mut e = Extent::EMPTY;
    let (w, h) = (width as f64, height as f64);
    let steps = 32;
    let mut add = |col: f64, row: f64| {
        if let Some(c) = transformer.to_lonlat_for_extent(transform.to_world(col, row)) {
            e.expand(Coord::new(c.x, c.y.clamp(-90.0, 90.0)));
        }
    };
    for i in 0..=steps {
        let t = i as f64 / steps as f64;
        for (col, row) in [(t * w, 0.0), (t * w, h), (0.0, t * h), (w, t * h)] {
            add(col, row);
        }
    }
    // Interior points too: in polar and other projections the grid can reach further than its
    // edges do. (A raster crossing the antimeridian still gets a world-wide extent.)
    let n = 16;
    for i in 1..n {
        for j in 1..n {
            add(w * i as f64 / n as f64, h * j as f64 / n as f64);
        }
    }
    // Normalize the transformed range as a whole, retaining its winding: a range crossing
    // the antimeridian needs world-wide bounds to include both strips in a single Extent.
    // A native full turn remains world-wide even if a datum shift contracts its samples.
    if !e.is_empty() && transformer.is_geographic() && w * transform.pixel_width.abs() >= 360.0 {
        (e.min_x, e.max_x) = (-180.0, 180.0);
    } else if !e.is_empty() && (e.min_x < -180.0 || e.max_x > 180.0) {
        let shift = 360.0 * ((e.min_x + 180.0) / 360.0).floor();
        let (lo, hi) = (e.min_x - shift, e.max_x - shift);
        (e.min_x, e.max_x) = if lo >= -180.0 && hi <= 180.0 { (lo, hi) } else { (-180.0, 180.0) };
    }
    // A whole world in Natural Earth, Winkel Tripel or Eckert IV reaches the antimeridian and the
    // poles at its outline's edge, which samples miss when the grid's edges are a little past
    // it (its corners are off the outline): whatever of them is in the grid is in its extent
    // (#1701).
    if let Some(centre) = transformer.world_central_meridian().filter(|_| !e.is_empty()) {
        // Probes that measure, not noted as conversions (#4565): `from_lonlat` takes its result back.
        let probe = transformer.clone().unnoted();
        let inside = |lon: f64, lat: f64| {
            probe.from_lonlat(Coord::new(lon, lat)).is_some_and(|m| {
                let (col, row) = transform.to_pixel(m);
                (-1e-6..=w + 1e-6).contains(&col) && (-1e-6..=h + 1e-6).contains(&row)
            })
        };
        let along = |i: usize| -180.0 + 360.0 * i as f64 / steps as f64;
        if (0..=steps).any(|i| inside(180.0, along(i) / 2.0)) {
            e.max_x = 180.0;
        }
        if (0..=steps).any(|i| inside(-180.0, along(i) / 2.0)) {
            e.min_x = -180.0;
        }
        if (0..=steps).any(|i| inside(along(i), 90.0)) {
            e.max_y = 90.0;
        }
        if (0..=steps).any(|i| inside(along(i), -90.0)) {
            e.min_y = -90.0;
        }
        // Centred elsewhere than on 0°, the outline's edges are another meridian than the
        // antimeridian: the one opposite its centre, on either side of it.
        let edge = (centre + 360.0).rem_euclid(360.0) - 180.0;
        if edge.abs() < 180.0 - 1e-6 && (0..=steps).any(|i| [-1e-9, 1e-9].iter().any(|d| inside(edge + d, along(i) / 2.0))) {
            (e.min_x, e.max_x) = (e.min_x.min(edge), e.max_x.max(edge));
        }
    }
    e
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// #5876: `updated_anew` gives the pixels an allocation of their own, whether something else holds them or not, and
    /// leaves what held them as it was.
    #[test]
    fn updated_anew_makes_a_new_allocation_and_leaves_the_old_pixels() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let raster = Raster::new("t", 2, 2, vec![vec![1.0, 2.0, 3.0, 4.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        for held_elsewhere in [false, true] {
            let pixels = LayerPixels::new(Arc::new(raster.clone()));
            let other = held_elsewhere.then(|| pixels.clone());
            let before = Arc::as_ptr(pixels.preview_ok("test"));
            let cells = pixels.preview_ok("test").bands[0].data.as_ptr();
            let (anew, answer) = pixels.updated_anew("test", |r| {
                r.transform.origin_x = 5.0;
                7
            });
            let now = anew.preview_ok("test");
            assert_eq!(answer, 7);
            assert_ne!(Arc::as_ptr(now), before, "held elsewhere: {held_elsewhere}");
            assert_eq!(now.transform.origin_x, 5.0);
            assert_eq!(now.bands[0].data, [1.0, 2.0, 3.0, 4.0]);
            assert_eq!(now.bands[0].data.as_ptr(), cells, "no cell was copied (held elsewhere: {held_elsewhere})");
            if let Some(other) = other {
                assert_eq!(other.preview_ok("test").transform.origin_x, 0.0, "what held the old pixels still sees them");
            }
        }
    }

    /// #5876: a copy of a raster shares its bands until one of them is written, and the write leaves the other as it was.
    #[test]
    fn a_copy_of_a_raster_shares_its_bands_until_one_is_written() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let one = Raster::new("t", 2, 2, vec![vec![1.0, 2.0, 3.0, 4.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut two = one.clone();
        assert_eq!(one.bands[0].data.as_ptr(), two.bands[0].data.as_ptr(), "shared");
        two.bands[0].data[0] = 9.0;
        assert_eq!(one.bands[0].data[0], 1.0, "the other copy is as it was");
        assert_eq!(two.bands[0].data[0], 9.0);
        assert_ne!(one.bands[0].data.as_ptr(), two.bands[0].data.as_ptr(), "the write copied");
        let mut three = one.clone();
        three.bands.push(one.bands[0].clone());
        assert_eq!((one.bands.len(), three.bands.len()), (1, 2));
    }

    /// A PNG overlay drawn within a budget gives its decoder only a share of it: a large colour
    /// profile (small compressed) past that share isn't kept beside the pixels, which still decode.
    #[test]
    fn a_png_profile_shares_the_overlay_budget() {
        use image::{ImageDecoder as _, ImageEncoder as _};
        let mut png = Vec::new();
        let mut encoder = image::codecs::png::PngEncoder::new(&mut png);
        encoder.set_icc_profile(vec![0; 4 << 20]).unwrap();
        encoder.write_image(&[255; 64 * 64 * 4], 64, 64, image::ExtendedColorType::Rgba8).unwrap();
        assert!(png.len() < 64 << 10, "{}", png.len());
        let profile = |share: Option<u64>| {
            let reader = image::ImageReader::new(std::io::Cursor::new(&png)).with_guessed_format().unwrap();
            let mut picture = picture_decoder_sharing(reader, image::Limits::default(), share).unwrap();
            picture.decoder.icc_profile().unwrap().map(|p| p.len())
        };
        assert_eq!(profile(None), Some(4 << 20), "kept with the whole allowance");
        assert_eq!(profile(Some(1 << 20)), None, "past the decoder's share: not kept");
        let drawn = from_image_within("o", &png, [0.0, 0.0, 1.0, 1.0], 0.0, Some(2 << 20)).unwrap();
        assert!(drawn.is_some_and(|r| (r.width, r.height) == (64, 64)));
        // A JPEG keeps the full budget rather than losing the PNG decoder's share.
        let mut jpeg = Vec::new();
        image::codecs::jpeg::JpegEncoder::new(&mut jpeg).write_image(&[255; 64 * 64 * 3], 64, 64, image::ExtendedColorType::Rgb8).unwrap();
        let exact = 64 * 64 * 20;
        let drawn = from_image_within("o.jpg", &jpeg, [0.0, 0.0, 1.0, 1.0], 0.0, Some(exact)).unwrap();
        assert!(drawn.is_some_and(|r| (r.width, r.height) == (64, 64)));
    }

    /// A scan names its file's own size: the overview's for a reduced read, with the sides swapped when the file is
    /// stored turned (what is drawn is the other way round), the pixels held otherwise.
    #[test]
    fn a_scans_file_size_is_in_the_files_own_pixels() {
        let mut r = Raster::new("s", 5, 3, vec![vec![0.0; 15]], unreferenced(5, 3), Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        assert_eq!(r.file_size(), (5, 3));
        r.overview = Some((10, 6));
        assert_eq!(r.file_size(), (10, 6));
        r.scan_orientation = Some(Orientation::Rotate90);
        assert_eq!(r.file_size(), (6, 10));
        r.scan_orientation = Some(Orientation::Rotate180);
        assert_eq!(r.file_size(), (10, 6));
    }

    /// A part given in whole pixels of the full image is those pixels at the full size, whatever
    /// its fractions round to: blocks of a file next to each other share no pixel (#2865). A part
    /// given in fractions takes every pixel it touches, however little of one, and a part in
    /// pixels read at a coarser level the pixels covering them.
    #[test]
    fn a_part_of_whole_pixels_is_those_pixels() {
        let (w, h) = (83_517u32, 78_739u32);
        let full = (f64::from(w), f64::from(h));
        for (c0, c1, r0, r1) in [(53_248u32, 57_344u32, 512u32, 1024u32), (0, 4096, 78_336, 78_739), (81_920, 83_517, 0, 512)] {
            let span = Part::pixels((c0, c1), (r0, r1), (w, h)).unwrap().span((w, h), full);
            assert_eq!((span.cols, span.rows), ((c0, c1), (r0, r1)));
        }
        let half =
            Part::pixels((53_248, 57_344), (512, 1024), (w, h)).unwrap().span((w.div_ceil(2), h.div_ceil(2)), (full.0 / 2.0, full.1 / 2.0));
        assert!(half.cols.0 <= 26_624 && half.cols.1 >= 28_672 && half.rows == (256, 512), "the pixels covering it: {half:?}");
        let tiny = 2f64.powi(-32);
        let between = Part::new(0.5 - tiny, 0.25, 0.5 + tiny, 0.5).unwrap().span((1024, 1024), (1024.0, 1024.0));
        assert_eq!((between.cols, between.rows), ((511, 513), (256, 512)), "both pixels it touches");
    }

    #[test]
    fn elevation_files_are_raster_names() {
        for ext in ELEVATION_EXTENSIONS {
            assert!(READ_EXTENSIONS.contains(&ext), "{ext}");
            assert!(is_raster_name(&format!("/d/N37W122.{}", ext.to_uppercase())), "{ext}");
            assert!(is_elevation_name(&format!("x.{ext}")), "{ext}");
        }
        assert!(!is_elevation_name("x.tif") && !is_elevation_name("hgt") && !is_elevation_name(""));
    }

    /// The histogram worked out in runs puts each value in the bin it falls in alone, halves up.
    #[test]
    fn a_run_of_bins_is_each_values_bin() {
        let mut data: Vec<f32> = (0..5000).map(|i| (i as f32 * 0.37).sin() * 1e4).collect();
        // On the halves between bins, and past both ends, as a stored range narrower than f32's is.
        data.extend((0..=510).map(|i| i as f32 * 0.5));
        data.extend([f32::NAN, f32::INFINITY, f32::NEG_INFINITY, f32::MAX, f32::MIN, -0.0, -9999.0, f32::MIN_POSITIVE]);
        let valid = |i: usize, v: f32| v.is_finite() && v != -9999.0 && i % 97 != 5;
        for (min, k) in [
            (0.0, 1.0),
            (-1e4, 255.0 / 2e4),
            (f64::from(f32::MIN), 255.0 / (2.0 * f64::from(f32::MAX))),
            (0.0, 0.0),
            (0.0, f64::INFINITY),
            (100.0, 1.0),
        ] {
            let mut want = vec![0u64; HISTOGRAM_BINS];
            for (_, &v) in data.iter().enumerate().filter(|(i, v)| valid(i + 3, **v)) {
                want[(round_positive((f64::from(v) - min) * k) as usize).min(HISTOGRAM_BINS - 1)] += 1;
            }
            let b = Binning { min, k, small_ints: false, whole: false };
            assert_eq!(Tally::run(3, &data, &valid, b).histogram, want, "from {min} by {k}");
        }
    }

    /// A large band's statistics, counted on any number of threads, are those of one pass on
    /// one thread (#1252) to the bit: the sums in the band's order, the counts, range, histogram
    /// and distinct values whatever the runs. No-data, NaN, −0 and 0 (the first kept), byte-like
    /// values, 257 small whole values, more than 256 whole values, runs that each have at most
    /// 256 but more together, and fractions. The thread count is forced, so the merge is tested on
    /// a machine with one core too.
    #[test]
    fn band_stats_on_several_threads_are_one_threads() {
        // The statistics as one pass on one thread made them before #1252 (the first of equal
        // values kept in the range).
        fn one_pass(data: &[f32], valid: impl Fn(f32) -> bool) -> BandStats {
            let (mut n, mut min, mut max, mut sum, mut sum2) = (0usize, f64::INFINITY, f64::NEG_INFINITY, 0.0f64, 0.0f64);
            let mut whole = true;
            for &v in data.iter().filter(|&&v| valid(v)) {
                let x = v as f64;
                n += 1;
                if x < min {
                    min = x;
                }
                if x > max {
                    max = x;
                }
                sum += x;
                sum2 += x * x;
                whole &= x.fract() == 0.0;
            }
            let no_value = data.len() - n;
            if n == 0 {
                return BandStats { no_value, ..BandStats::default() };
            }
            let mean = sum / n as f64;
            let std_dev = (sum2 / n as f64 - mean * mean).max(0.0).sqrt();
            let span = max - min;
            let k = (HISTOGRAM_BINS as f64 - 1.0) / if span > 0.0 { span } else { 1.0 };
            let mut histogram = vec![0u64; HISTOGRAM_BINS];
            let mut distinct = std::collections::BTreeSet::new();
            for &v in data.iter().filter(|&&v| valid(v)) {
                let x = v as f64;
                histogram[(((x - min) * k).round() as usize).min(HISTOGRAM_BINS - 1)] += 1;
                if whole {
                    distinct.insert(x as i64);
                }
            }
            let categories = (whole && distinct.len() <= 256).then(|| distinct.into_iter().map(|v| v as f64).collect());
            BandStats { count: n, min, max, mean, std_dev, histogram, categories, no_value }
        }
        let n = 2_000_003usize;
        let at = |i: usize| ((i as u64 * 7919 + i as u64 / 1013 * 31) % 100_003) as usize;
        let bands: [(&str, Vec<f32>); 7] = [
            ("bytes", (0..n).map(|i| (at(i) % 256) as f32).collect()),
            ("257 small whole", (0..n).map(|i| (at(i) % 257) as f32).collect()),
            ("few whole", (0..n).map(|i| (at(i) % 200) as f32 * 3.0 - 250.0).collect()),
            // Each half has 200 values, together 400: two runs keep theirs, the merge gives up.
            ("halves", (0..n).map(|i| -((at(i) % 200) as f32) - if i < n / 2 { 1.0 } else { 201.0 }).collect()),
            ("wide whole", (0..n).map(|i| at(i) as f32 - 7.0).collect()),
            ("fractions", (0..n).map(|i| at(i) as f32 * 0.013 - 400.0).collect()),
            ("gaps", (0..n).map(|i| [f32::NAN, -0.0, 0.0, -9999.0, 17.5][at(i) % 5]).collect()),
        ];
        let bits = |s: &BandStats| (s.count, s.min.to_bits(), s.max.to_bits(), s.mean.to_bits(), s.std_dev.to_bits());
        let value = |v: f32| v.is_finite() && v != -9999.0;
        let valid = |_: usize, v: f32| value(v);
        for (name, data) in &bands {
            let want = one_pass(data, value);
            for threads in [1, 2, 7, 16] {
                let got = BandStats::compute_on(data, valid, |_| false, None, threads);
                assert_eq!(bits(&got), bits(&want), "{name} on {threads}");
                assert_eq!(got.no_value, want.no_value, "{name} on {threads}");
                assert_eq!(got.histogram, want.histogram, "{name} on {threads}");
                assert_eq!(got.categories, want.categories, "{name} on {threads}");
            }
        }
        // A validity that depends on the cell's place, as a see-through cell's does (#1810): each
        // run is given where it starts, so several threads leave out the same cells as one. A
        // cell's place is checked against its band too: every third one is left out, and so is
        // the band's last cell, which a run off by one would miss or count twice.
        for (name, data) in &bands {
            let by_place = |i: usize, v: f32| value(v) && !i.is_multiple_of(3) && i + 1 != data.len();
            let kept: Vec<f32> = data.iter().enumerate().map(|(i, &v)| if by_place(i, v) { v } else { f32::NAN }).collect();
            let want = one_pass(&kept, value);
            for threads in [1, 2, 7, 16] {
                let got = BandStats::compute_on(data, by_place, |_| false, None, threads);
                assert_eq!(bits(&got), bits(&want), "{name} by place on {threads}");
                assert_eq!(got.histogram, want.histogram, "{name} by place on {threads}");
                assert_eq!(got.categories, want.categories, "{name} by place on {threads}");
            }
        }
        assert!(BandStats::compute_on(&bands[1].1, valid, |_| false, None, 2).categories.is_none(), "257 small whole values");
        assert!(BandStats::compute_on(&bands[3].1, valid, |_| false, None, 2).categories.is_none(), "400 in two runs of 200");
        // Uniform bands (such as a sparse file's zero fill) skip the second pass and keep the
        // exact range, histogram bin and category, with or without stored whole-band statistics.
        let stored = Some(pam::Stats { min: -10.0, max: 30.0, mean: Some(5.0), std_dev: Some(2.0) });
        for uniform in [vec![0.0; 1024], vec![-0.0; 1024], vec![-42.0; 1024], vec![3.25; 1024], vec![-0.0, 0.0, f32::NAN, 0.0]] {
            let want = one_pass(&uniform, value);
            for threads in [1, 2, 7] {
                let got = BandStats::compute_on(&uniform, valid, |_| false, None, threads);
                assert_eq!((bits(&got), &got.histogram, &got.categories), (bits(&want), &want.histogram, &want.categories));
            }
            let with_stored = BandStats::compute_on(&uniform, valid, |_| false, stored, 2);
            let (smin, smax) = (want.min.min(-10.0), want.max.max(30.0));
            let mut ref_hist = vec![0u64; HISTOGRAM_BINS];
            for &v in uniform.iter().filter(|&&v| value(v)) {
                let bin = round_positive((v as f64 - smin) * (HISTOGRAM_BINS as f64 - 1.0) / (smax - smin)) as usize;
                ref_hist[bin.min(HISTOGRAM_BINS - 1)] += 1;
            }
            assert_eq!((with_stored.min, with_stored.max, with_stored.mean, with_stored.std_dev), (smin, smax, 5.0, 2.0));
            assert_eq!((with_stored.histogram, with_stored.categories), (ref_hist, want.categories));
        }
        // A band too small for threads, and one with no valid value.
        let small: Vec<f32> = (0..1000).map(|i| (i % 37) as f32).collect();
        assert_eq!(BandStats::from_values(&small), one_pass(&small, f32::is_finite));
        assert_eq!(BandStats::compute_on(&vec![f32::NAN; n], valid, |_| false, None, 4), BandStats { no_value: n, ..BandStats::default() });
    }

    /// A band's cells with no value (no data, or not finite) are counted with its statistics, on
    /// any number of threads; a cell its alpha band makes see-through isn't one, whatever it holds.
    #[test]
    fn band_stats_count_the_cells_with_no_value() {
        let valid = |v: f32| v.is_finite() && v != -9999.0;
        let data: Vec<f32> = (0..300_000).map(|i| [f32::NAN, -9999.0, 3.0, 4.0, 5.0][i % 5]).collect();
        for threads in [1, 3] {
            let got = BandStats::compute_on(&data, |_, v| valid(v), |_| false, None, threads);
            assert_eq!((got.count, got.no_value), (180_000, 120_000), "{threads}");
        }
        // A NaN and a 3 of every five cells see-through: the 3 is left out of the rest and isn't a
        // hole; the NaN is a hole all the same, as the texture takes it at the mean.
        let alpha: Vec<f32> = (0..data.len()).map(|i| if i % 5 == 0 || i % 5 == 2 { 0.0 } else { 255.0 }).collect();
        let got = BandStats::of_band(&data, valid, Some(&alpha), 255.0, None);
        assert_eq!((got.count, got.no_value), (120_000, 120_000));
        assert_eq!(BandStats::of_band(&data, valid, None, 255.0, None).no_value, 120_000);
    }

    /// A value past `i64`'s range (a GrADS `UNDEF` of −1e30 kept as a value, #3888) isn't a class:
    /// the band isn't one of classes, as one with a fraction isn't, rather than one whose −1e30 is
    /// taken for −2⁶³. Whole values `i64` holds, 2⁶² among them, stay classes.
    #[test]
    fn a_value_past_i64_is_not_taken_for_a_class() {
        assert_eq!(BandStats::from_values(&[-1e30, 1.0, 2.0]).categories, None);
        assert_eq!(BandStats::from_values(&[1.5, 1.0, 2.0]).categories, None);
        let big = 4_611_686_018_427_387_904.0f32;
        assert_eq!(BandStats::from_values(&[big, 1.0, 2.0]).categories, Some(vec![1.0, 2.0, f64::from(big)]));
    }

    /// A band of whole numbers to 255 has the same statistics, to the bit, from how many cells
    /// hold each value as from the cells: on one thread and on several (past a million cells), with
    /// no-data among them, one value, three, and nothing but no-data.
    #[test]
    fn byte_counts_make_the_statistics_of_the_cells() {
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_800_000.0, pixel_width: 1.0, pixel_height: -1.0 };
        let utm = Crs::from_epsg(32611).unwrap();
        let spread = |n: u32| (0..n).map(|i| (i.wrapping_mul(2_654_435_761) >> 24) as f32).collect::<Vec<f32>>();
        let three = (0..1000).map(|i| [0.0, 1.0, 255.0][i % 3]).collect::<Vec<f32>>();
        for (w, h, cells) in [
            (1000, 100, spread(100_000)),
            (1500, 1000, spread(1_500_000)),
            (10, 10, vec![7.0; 100]),
            (100, 10, three),
            (5, 2, vec![0.0; 10]),
        ] {
            let mut counts = [0u64; 256];
            for v in &cells {
                counts[*v as usize] += 1;
            }
            let r = Raster::new("bytes", w, h, vec![cells], gt, utm, Some(0.0), ColorHint::Gray, "UInt8").unwrap();
            assert_eq!(BandStats::of_byte_counts(&counts, Some(0)), Some(r.bands[0].stats.clone()), "{w} × {h}");
        }
    }

    /// Cells a raster's alpha draws see-through are left out of its colour bands' statistics,
    /// whatever their values (#1810): −3.4e38 in a Float32 image, a stray byte in an 8-bit one. An
    /// opaque black cell counts, the alpha band counts every cell, and a raster without alpha (or
    /// with a fourth band of data) counts every valid cell, as before.
    #[test]
    fn see_through_cells_are_left_out_of_colour_statistics() {
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_800_000.0, pixel_width: 1.0, pixel_height: -1.0 };
        let utm = Crs::from_epsg(32611).unwrap();
        // 4 × 4: the bottom row see-through (holding `see`), the first cell opaque black, the rest 100.
        let colour = |see: f32| {
            (0..16)
                .map(|i| {
                    if i >= 12 {
                        see
                    } else if i == 0 {
                        0.0
                    } else {
                        100.0
                    }
                })
                .collect::<Vec<f32>>()
        };
        let alpha = |opaque: f32| (0..16).map(|i| if i >= 12 { 0.0 } else { opaque }).collect::<Vec<f32>>();
        let stats = |b: &Band| (b.stats.count, b.stats.min, b.stats.max);
        for (data_type, see, opaque) in [("Float32", -3.4e38_f32, 1.0), ("UInt8", 7.0, 255.0), ("UInt16", 7.0, 65535.0)] {
            let bands = vec![colour(see), colour(see), colour(see), alpha(opaque)];
            let r = Raster::new("rgba", 4, 4, bands, gt, utm, None, ColorHint::Rgb { alpha: true }, data_type).unwrap();
            for b in &r.bands[..3] {
                assert_eq!(stats(b), (12, 0.0, 100.0), "{data_type}");
                // Eleven cells of 100 and one of 0: the mean GDAL 3.9.3 gives an 8-bit RGBA band.
                assert!((b.stats.mean - 1100.0 / 12.0).abs() < 1e-9, "{data_type}: {}", b.stats.mean);
                assert_eq!(b.stats.histogram.iter().sum::<u64>(), 12, "{data_type}");
            }
            assert_eq!(stats(&r.bands[3]), (16, 0.0, f64::from(opaque)), "{data_type}");
            // Read back from its GeoTIFF, the same.
            let back = geotiff::read(std::io::Cursor::new(geotiff::write(&r, 0).unwrap()), "back").unwrap();
            assert_eq!(back.color, ColorHint::Rgb { alpha: true }, "{data_type}");
            // Written in the type it was before: a Float32 image whose see-through cells hold
            // −3.4e38 isn't taken for bytes, as a GeoTIFF or a cloud-optimised one.
            if data_type == "Float32" {
                let cog = geotiff::read(std::io::Cursor::new(cogwrite::write(&r, 0).unwrap()), "cog").unwrap();
                assert_eq!((back.data_type.as_str(), cog.data_type.as_str()), ("Float32", "Float32"));
            }
            // The alpha band's top is its type's opaque value: a 16-bit one, written as floats, is
            // opaque at 1 (its pixels are divided by 65535).
            let mut same: Vec<_> = r.bands.iter().map(stats).collect();
            if let Some(a) = same.get_mut(3).filter(|_| data_type == "UInt16") {
                a.2 = 1.0;
            }
            assert_eq!(back.bands.iter().map(stats).collect::<Vec<_>>(), same, "{data_type}");
        }
        // As the map draws it: an alpha under half a 256th of opaque is see-through (16 bits: 100
        // of 65535), one above it isn't (200).
        let faint: Vec<f32> = (0..16)
            .map(|i| {
                if i >= 12 {
                    100.0
                } else if i >= 8 {
                    200.0
                } else {
                    65535.0
                }
            })
            .collect();
        let r = Raster::new(
            "faint",
            4,
            4,
            vec![colour(7.0), colour(7.0), colour(7.0), faint],
            gt,
            utm,
            None,
            ColorHint::Rgb { alpha: true },
            "UInt16",
        )
        .unwrap();
        assert_eq!(r.bands[0].stats.count, 12);
        // Grey and alpha: the grey band.
        let r = Raster::new("grey", 4, 4, vec![colour(7.0), alpha(255.0)], gt, utm, None, ColorHint::GrayAlpha, "UInt8").unwrap();
        assert_eq!((stats(&r.bands[0]), r.bands[1].stats.count), ((12, 0.0, 100.0), 16));
        // No-data 0: an alpha of no value is see-through, as the map draws it, and the black cell
        // is no-data, as before.
        let bands = vec![colour(-3.4e38), colour(-3.4e38), colour(-3.4e38), alpha(1.0)];
        let r = Raster::new("nodata", 4, 4, bands, gt, utm, Some(0.0), ColorHint::Rgb { alpha: true }, "Float32").unwrap();
        assert_eq!(stats(&r.bands[0]), (11, 100.0, 100.0));
        // Without alpha every valid cell counts: RGB, and RGB with a fourth band of data.
        for nb in [3, 4] {
            let bands = (0..nb).map(|_| colour(7.0)).collect();
            let r = Raster::new("rgb", 4, 4, bands, gt, utm, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
            assert!(r.bands.iter().all(|b| stats(b) == (16, 0.0, 100.0)), "{nb} bands");
        }
    }

    /// A band the machine can't hold is an error naming its size, not the end of the program
    /// (#1291), on 64-bit (the reservation fails) and wasm32 (the size overflows) alike; one it can
    /// is the size asked for.
    #[test]
    fn a_band_too_large_to_hold_is_an_error() {
        let huge = 1usize << 31;
        let err = grid::<f32>(huge, huge).unwrap_err().to_string();
        assert_eq!(err, format!("not enough memory for a {huge} × {huge} raster"));
        assert!(filled(usize::MAX, 2, 0u8).is_err());
        assert!(room::<f64>(usize::MAX / 2, 1, 1).is_err(), "too many bytes to ask for");
        assert_eq!(filled(3, 2, f32::NAN).map(|v| v.len()).ok(), Some(6));
        assert!(grid::<u16>(4, 5).is_ok_and(|g| g.is_empty() && g.capacity() >= 20));
        assert!(collected(huge, huge, std::iter::repeat(0.0f32)).is_err());
        assert!(collected(3, 2, 0..7).is_err(), "more than w × h values");
        assert_eq!(collected(3, 2, 0..6).ok(), Some(vec![0, 1, 2, 3, 4, 5]));
        assert_eq!(collected(3, 2, 0..4).ok(), Some(vec![0, 1, 2, 3]));
    }

    /// A PNG of `w`×`h` pixels, red in its top half and blue below.
    pub(crate) fn png(w: u32, h: u32) -> Vec<u8> {
        let img =
            image::RgbaImage::from_fn(w, h, |_, y| if y < h / 2 { image::Rgba([255, 0, 0, 255]) } else { image::Rgba([0, 0, 255, 255]) });
        let mut out = std::io::Cursor::new(Vec::new());
        img.write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    #[test]
    fn pictures_over_boxes() {
        let r = from_image("o", &png(20, 10), [10.0, 40.0, 12.0, 41.0], 0.0).unwrap();
        assert_eq!((r.width, r.height, r.bands.len()), (20, 10, 4));
        let e = r.extent();
        assert_eq!((e.min_x, e.min_y, e.max_x, e.max_y), (10.0, 40.0, 12.0, 41.0));
        assert_eq!((r.bands[0].data[0], r.bands[2].data[199]), (255.0, 255.0), "red on top, blue below");
        // A quarter turn: the box's centre stays, it is as tall as it was wide, and its corners
        // (outside the picture) are see-through.
        let t = from_image("o", &png(20, 10), [10.0, 40.0, 12.0, 41.0], 90.0).unwrap();
        let e = t.extent();
        assert!(((e.min_x + e.max_x) / 2.0 - 11.0).abs() < 0.11 && ((e.min_y + e.max_y) / 2.0 - 40.5).abs() < 0.11, "{e:?}");
        assert!(((e.max_y - e.min_y) - 2.0).abs() < 0.11 && ((e.max_x - e.min_x) - 1.0).abs() < 0.11, "{e:?}");
        let small = from_image("o", &png(20, 10), [10.0, 40.0, 12.0, 41.0], 30.0).unwrap();
        assert_eq!(small.bands[3].data[0], 0.0, "a turned picture's corner is transparent");
        assert!(from_image("o", b"not a picture", [0.0, 0.0, 1.0, 1.0], 0.0).is_err());
        assert!(from_image("o", &png(2, 2), [1.0, 0.0, 0.0, 1.0], 0.0).is_err(), "an empty box");
    }

    /// A 4×3 north-up lon/lat raster with one no-data pixel.
    pub(crate) fn small() -> Raster {
        let gt = GeoTransform { origin_x: 10.0, origin_y: 50.0, pixel_width: 0.5, pixel_height: -0.5 };
        let data = vec![1.0, 2.0, 3.0, 4.0, 5.0, -9999.0, 7.0, 8.0, 9.0, 10.0, 11.0, 12.0];
        Raster::new("small", 4, 3, vec![data], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap()
    }

    #[test]
    fn gdal_sidecars_name_bands_and_set_nodata() {
        let dir = std::env::temp_dir().join(format!("rustgis-pam-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gt = GeoTransform { origin_x: 10.0, origin_y: 50.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("dem", 2, 2, vec![vec![0.0, 5.0, 7.0, 9.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let tif = dir.join("dem.tif");
        std::fs::write(&tif, geotiff::write(&r, 0).unwrap()).unwrap();
        let xml = r#"<PAMDataset><PAMRasterBand band="1"><Description>Elevation</Description><NoDataValue>0</NoDataValue></PAMRasterBand></PAMDataset>"#;
        std::fs::write(dir.join("dem.tif.aux.xml"), xml).unwrap();
        let back = read_path(&tif).unwrap();
        assert_eq!((back.bands[0].name.as_str(), back.nodata), ("Elevation", Some(0.0)));
        assert_eq!((back.value(0, 0, 0), back.bands[0].stats.count, back.bands[0].stats.min), (None, 3, 5.0));
        // An ASCII grid's `x.aux.xml`; the file's own no-data value wins.
        let asc = dir.join("grid.asc");
        std::fs::write(&asc, "ncols 2\nnrows 1\nxllcorner 0\nyllcorner 0\ncellsize 1\nNODATA_value -1\n-1 0\n").unwrap();
        std::fs::write(dir.join("grid.aux.xml"), xml).unwrap();
        let g = read_path(&asc).unwrap();
        assert_eq!((g.bands[0].name.as_str(), g.nodata, g.value(0, 1, 0)), ("Elevation", Some(-1.0), Some(0.0)));
        // A sparse file's missing strip holds the no-data value of the bands it has, though the
        // sidecar gives another for a band it lacks (#2761).
        let mut sparse = std::io::Cursor::new(Vec::new());
        {
            use tiff::encoder::{TiffEncoder, colortype};
            let mut enc = TiffEncoder::new(&mut sparse).unwrap();
            let mut img = enc.new_image::<colortype::Gray8>(4, 4).unwrap();
            img.rows_per_strip(2).unwrap();
            img.write_data(&[1u8; 16]).unwrap();
        }
        let mut b = sparse.into_inner();
        let at32 = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]) as usize;
        let ifd = at32(&b, 4);
        for e in (0..u16::from_le_bytes([b[ifd], b[ifd + 1]]) as usize).map(|i| ifd + 2 + 12 * i) {
            if [273u16, 279].contains(&u16::from_le_bytes([b[e], b[e + 1]])) {
                let table = at32(&b, e + 8);
                b[table + 4..table + 8].fill(0);
            }
        }
        let holes = dir.join("holes.tif");
        std::fs::write(&holes, b).unwrap();
        let two = r#"<PAMDataset><PAMRasterBand band="1"><NoDataValue>7</NoDataValue></PAMRasterBand><PAMRasterBand band="2"><NoDataValue>9</NoDataValue></PAMRasterBand></PAMDataset>"#;
        std::fs::write(dir.join("holes.tif.aux.xml"), two).unwrap();
        let back = read_path(&holes).unwrap();
        assert_eq!((back.nodata, back.value(0, 0, 0), back.value(0, 0, 3)), (Some(7.0), Some(1.0), None));
        // A broken sidecar is ignored.
        std::fs::write(dir.join("dem.tif.aux.xml"), "<PAMDataset><PAMRasterBand").unwrap();
        assert_eq!(read_path(&tif).unwrap().bands[0].name, "Band 1");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pam_nodata_for_a_subset_of_tiff_bands_is_never_applied_to_every_band() {
        use crate::loss::LossCode;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("rgb.tif");
        let xml = dir.path().join("rgb.tif.aux.xml");
        let bytes = cog::example_with(&cog::Example { size: 32, tile: 16, bands: 3, photometric: 2, ..cog::Example::default() });
        std::fs::write(&path, &bytes).unwrap();
        let sparse = cog::Sparse::default().with(0, bytes.clone());
        let partial = r#"<PAMDataset><PAMRasterBand band="1"><NoDataValue>0</NoDataValue></PAMRasterBand></PAMDataset>"#;
        std::fs::write(&xml, partial).unwrap();
        let pam = pam::read(&path).unwrap().unwrap();
        let error = cog::layout_with_pam(&sparse, Some(&pam)).err().unwrap().to_string();
        assert!(error.contains("different no-data settings across bands"), "{error}");
        let held = read_path(&path).unwrap();
        assert_eq!(held.band_count(), 3);
        assert_eq!(held.nodata, None);
        assert_eq!(held.value(0, 0, 0), Some(0.));
        assert!(held.lost.iter().any(|note| note.loss == Some(LossCode::DroppedValue) && note.text.contains("1 of its 3 bands")));

        let both = r#"<PAMDataset><GeoTransform>10, 0.1, 0, 45, 0, -0.1</GeoTransform>
                       <PAMRasterBand band="1"><NoDataValue>0</NoDataValue></PAMRasterBand>
                       <PAMRasterBand band="2"><NoDataValue>0</NoDataValue></PAMRasterBand>
                       <PAMRasterBand band="3"><NoDataValue>0</NoDataValue></PAMRasterBand></PAMDataset>"#;
        std::fs::write(&xml, both).unwrap();
        let pam = pam::read(&path).unwrap().unwrap();
        let Ok(cog::Parse::Done(layout)) = cog::layout_with_pam(&sparse, Some(&pam)) else { panic!("shared no-data must be admitted") };
        let held = read_path(&path).unwrap();
        assert_eq!(held.nodata, Some(0.));
        assert_eq!(layout.nodata, held.nodata);
        assert_eq!(held.value(0, 0, 0), None);
        assert_eq!(held.transform, layout.transform);
        assert_eq!(
            held.lost,
            [crate::loss::Note::loss(
                LossCode::DroppedGeoreference,
                "its .aux.xml sidecar's transform overrides the GeoTIFF's embedded transform"
            )]
        );
        let reader = geotiff::reader(std::io::Cursor::new(bytes)).unwrap();
        let overview = geotiff::read_limited_with_pam(reader, "rgb", 16 * 16 * 3, None, Some(&pam), None).unwrap();
        assert_eq!(overview.width, 16);
        assert_eq!(overview.transform, layout.transform_of(&layout.levels[1]));
        assert_eq!((overview.transform.pixel_width, overview.transform.pixel_height), (0.2, -0.2));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn an_unverified_pam_snapshot_cannot_be_paired_with_a_partial_read() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.tif");
        std::fs::write(&path, cog::example(32, 16)).unwrap();
        let part = Part::pixels((0, 8), (0, 8), (32, 32)).unwrap();
        let verified = read_path(&path).unwrap();
        assert!(read_path_part(&path, part, 1024, Some(&verified)).unwrap().is_some());
        let mut unverified = verified.clone();
        unverified.source_pam = None;
        std::fs::write(path.with_extension("tif.aux.xml"), "<PAMDataset><GeoTransform>10,0.1,0,45,0,-0.1</GeoTransform></PAMDataset>")
            .unwrap();
        assert!(read_path_part(&path, part, 1024, Some(&unverified)).unwrap().is_none());
        let revised = read_path(&path).unwrap();
        assert!(read_path_part(&path, part, 1024, Some(&revised)).unwrap().is_some());
    }

    #[cfg(unix)]
    #[test]
    fn pam_revision_errors_are_not_an_invitation_to_read_the_whole_tiff() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.tif");
        std::fs::write(&path, cog::example(32, 16)).unwrap();
        let part = Part::pixels((0, 8), (0, 8), (32, 32)).unwrap();
        let original = read_path(&path).unwrap();
        assert!(read_path_part(&path, part, 1024, Some(&original)).unwrap().is_some());

        let sidecar = path.with_extension("tif.aux.xml");
        std::os::unix::fs::symlink(&sidecar, &sidecar).unwrap();
        let error = read_path_part(&path, part, 1024, Some(&original)).err().expect("an I/O failure must stop the partial read");
        assert!(error.to_string().contains(".aux.xml") && error.to_string().contains("Reload Data"), "{error}");

        let whole = read_path(&path).unwrap();
        assert!(whole.lost.iter().any(|note| note.loss.is_none() && note.text.contains("revision could not be verified")));
        assert!(whole.lost.iter().any(|note| note.loss == Some(crate::loss::LossCode::DroppedValue) && note.text.contains("are left out")));
    }

    #[test]
    fn gdal_sidecars_name_classes_from_an_attribute_table() {
        let dir = std::env::temp_dir().join(format!("rustgis-pam-rat-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gt = GeoTransform { origin_x: 10.0, origin_y: 50.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("lc", 2, 2, vec![vec![1.0, 3.0, 3.0, 1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let tif = dir.join("lc.tif");
        std::fs::write(&tif, geotiff::write(&r, 0).unwrap()).unwrap();
        let xml = r#"<PAMDataset><PAMRasterBand band="1"><GDALRasterAttributeTable Row0Min="0" BinSize="1">
<FieldDefn index="0"><Name>Value</Name><Type>0</Type><Usage>5</Usage></FieldDefn>
<FieldDefn index="1"><Name>Class_Name</Name><Type>2</Type><Usage>2</Usage></FieldDefn>
<Row index="0"><F>1</F><F>Water</F></Row><Row index="1"><F>3</F><F>Forest</F></Row>
</GDALRasterAttributeTable></PAMRasterBand></PAMDataset>"#;
        std::fs::write(dir.join("lc.tif.aux.xml"), xml).unwrap();
        let back = read_path(&tif).unwrap();
        let b = &back.bands[0];
        assert_eq!(b.classes, ["", "Water", "", "Forest"]);
        assert_eq!((b.class_name(1.0), b.class_name(3.0), b.class_name(2.0)), (Some("Water"), Some("Forest"), None));
        assert!(back.lost.is_empty(), "{:?}", back.lost);
        // Class names the GeoTIFF gives itself are kept over the table's, and that is said.
        let mut named = r.clone();
        named.bands[0].classes = vec![String::new(), "Lake".into()];
        std::fs::write(&tif, geotiff::write(&named, 0).unwrap()).unwrap();
        let own = read_path(&tif).unwrap();
        assert_eq!(own.bands[0].classes, ["", "Lake"]);
        assert_eq!(
            own.lost,
            ["its .aux.xml sidecar: 1 attribute table(s) of class names not read: the file's own metadata names those bands' classes"]
        );
        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn gdal_sidecars_name_classes() {
        let dir = std::env::temp_dir().join(format!("rustgis-pam-classes-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gt = GeoTransform { origin_x: 10.0, origin_y: 50.0, pixel_width: 0.5, pixel_height: -0.5 };
        let r = Raster::new("slope", 2, 2, vec![vec![1.0, 2.0, 3.0, 1.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let tif = dir.join("slope.tif");
        std::fs::write(&tif, geotiff::write(&r, 0).unwrap()).unwrap();
        let xml = r#"<PAMDataset><PAMRasterBand band="1"><CategoryNames>
<Category>no data</Category><Category>0-5 % flat</Category><Category></Category><Category>over 100 %</Category>
</CategoryNames></PAMRasterBand></PAMDataset>"#;
        std::fs::write(dir.join("slope.tif.aux.xml"), xml).unwrap();
        let back = read_path(&tif).unwrap();
        let b = &back.bands[0];
        assert_eq!(b.classes, ["no data", "0-5 % flat", "", "over 100 %"]);
        assert_eq!((b.class_name(1.0), b.class_name(3.0)), (Some("0-5 % flat"), Some("over 100 %")));
        for v in [2.0, 4.0, 1.5, -1.0, f64::NAN] {
            assert_eq!(b.class_name(v), None, "{v}");
        }
        assert!(small().bands[0].classes.is_empty(), "no sidecar, no names");
        // Names for a band the raster doesn't have are said, not dropped.
        let mut one = small();
        one.apply_pam(
            &pam::Pam {
                bands: vec![pam::PamBand { band: 2, description: Some("NIR".into()), ..Default::default() }],
                lost: vec!["1 band record(s) for no band from 1 to 65536 left out"].into(),
                ..Default::default()
            },
            pam::SIDECAR,
        );
        assert!(
            one.lost.iter().any(|note| {
                note.loss == Some(crate::loss::LossCode::DroppedValue)
                    && note.text
                        == "its .aux.xml sidecar: names, RGB channels or wavelengths for 1 band(s) it doesn't have (it has 1) left out"
            }),
            "{:?}",
            one.lost
        );
        // A no-data value for a band it doesn't have isn't its own, and is said.
        let mut zero = small();
        zero.nodata = None;
        zero.apply_pam(
            &pam::Pam { bands: vec![pam::PamBand { band: 2, nodata: Some(0.0), ..Default::default() }], ..Default::default() },
            pam::SIDECAR,
        );
        assert_eq!(zero.nodata, None);
        // Bands that disagree give none, and say so; bands that agree give theirs.
        let mut two = small();
        two.nodata = None;
        let both = |a: f64, b: f64| pam::Pam {
            bands: vec![
                pam::PamBand { band: 1, nodata: Some(a), ..Default::default() },
                pam::PamBand { band: 1, nodata: Some(b), ..Default::default() },
            ],
            ..Default::default()
        };
        two.apply_pam(&both(0.0, 255.0), pam::SIDECAR);
        assert_eq!(two.nodata, None);
        assert_eq!(
            two.lost.texts().collect::<Vec<_>>(),
            ["its .aux.xml sidecar: its bands give different no-data values (0, 255): none is applied, so those pixels are read as values"]
        );
        assert_eq!(two.lost[0].loss, Some(crate::loss::LossCode::DroppedValue));
        let mut same = small();
        same.nodata = None;
        same.apply_pam(&both(0.0, 0.0), pam::SIDECAR);
        assert!(same.nodata == Some(0.0) && same.lost.is_empty(), "{:?}", same.lost);
        // A file with its own no-data value keeps it; a sidecar giving another says so, one giving
        // the same says nothing.
        let mut own = small();
        own.nodata = Some(-9999.0);
        own.apply_pam(&both(0.0, -9999.0), pam::SIDECAR);
        assert_eq!(own.nodata, Some(-9999.0));
        assert_eq!(
            own.lost.texts().collect::<Vec<_>>(),
            ["its .aux.xml sidecar: its no-data value (0) isn't the file's own (-9999), which is kept"]
        );
        assert_eq!(own.lost[0].loss, Some(crate::loss::LossCode::DroppedValue));
        let mut agreed = small();
        agreed.nodata = Some(-9999.0);
        agreed.apply_pam(&both(-9999.0, -9999.0), pam::SIDECAR);
        assert!(agreed.lost.is_empty(), "{:?}", agreed.lost);
        assert_eq!(
            zero.lost.texts().collect::<Vec<_>>(),
            ["its .aux.xml sidecar: a no-data value for 1 band(s) it doesn't have (it has 1) left out"]
        );
        assert_eq!(zero.lost[0].loss, Some(crate::loss::LossCode::DroppedValue));
        // What the document left out is said as the sidecar's, not the GDAL tag's.
        assert!(
            one.lost.iter().any(|l| l == "its .aux.xml sidecar: 1 band record(s) for no band from 1 to 65536 left out"),
            "{:?}",
            one.lost
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn sidecar_statistics_stand_in_for_an_overview() {
        let pam = pam::Pam {
            bands: vec![pam::PamBand {
                band: 1,
                stats: Some(pam::Stats { min: -50.0, max: 900.0, mean: Some(300.0), std_dev: Some(40.0) }),
                ..Default::default()
            }],
            ..Default::default()
        };
        let mut full = small();
        full.apply_pam(&pam, pam::SIDECAR);
        assert_eq!((full.bands[0].stats.min, full.bands[0].stats.max), (1.0, 12.0), "the whole band's own statistics are exact");
        let mut ov = small();
        ov.overview = Some((400, 300));
        ov.apply_pam(&pam, pam::SIDECAR);
        let s = &ov.bands[0].stats;
        assert_eq!((s.min, s.max, s.mean, s.std_dev, s.count), (-50.0, 900.0, 300.0, 40.0, 11));
        assert_eq!(s.histogram.iter().sum::<u64>(), 11);
    }

    #[test]
    fn stats_extent_and_lookup() {
        let r = small();
        let s = &r.bands[0].stats;
        assert_eq!(s.count, 11);
        assert_eq!((s.min, s.max), (1.0, 12.0));
        assert_eq!(s.categories.as_ref().map(Vec::len), Some(11));
        assert!(s.percentile(50.0) >= 5.0 && s.percentile(50.0) <= 7.0);
        let e = r.extent();
        assert!((e.min_x - 10.0).abs() < 1e-9 && (e.max_x - 12.0).abs() < 1e-9);
        assert!((e.min_y - 48.5).abs() < 1e-9 && (e.max_y - 50.0).abs() < 1e-9);
        assert_eq!(r.value(0, 1, 1), None, "no-data");
        assert_eq!(r.value(0, 2, 1), Some(7.0));
        assert_eq!(r.value(0, -1, 0), None);
        assert_eq!(r.value(9, 0, 0), None);
        assert_eq!(r.pixel_at(Coord::new(10.6, 49.9)), Some((1, 0)));
        assert_eq!(r.pixel_at(Coord::new(0.0, 0.0)), None);
    }

    /// #1109: a lon/lat grid stored past 180° (0 to 360°) covers the places it holds within
    /// ±180°, and the place at a western longitude is found in its columns past 180°.
    #[test]
    fn longitudes_past_180_go_round() {
        let grid = |x0: f64, w: u32, px: f64, crs: Crs| {
            let gt = GeoTransform { origin_x: x0, origin_y: 77.25, pixel_width: px, pixel_height: -0.5 };
            Raster::new("g", w, 309, vec![vec![1.0; w as usize * 309]], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
        };
        let lon = |r: &Raster| (r.extent().min_x, r.extent().max_x);
        // The issue's grid: 720 × 0.5° from -0.25°, in EPSG:4326 and in another geographic system.
        for crs in [Crs::LonLat, Crs::from_epsg(4269).unwrap()] {
            let r = grid(-0.25, 720, 0.5, crs);
            assert_eq!(lon(&r), (-180.0, 180.0), "{crs:?}");
            assert!((r.extent().min_y + 77.25).abs() < 1e-6 && (r.extent().max_y - 77.25).abs() < 1e-6, "{crs:?}");
            assert_eq!(r.pixel_at(Coord::new(-100.0, 0.0)), Some((520, 154)), "{crs:?}: 260°");
            assert_eq!(r.pixel_at(Coord::new(100.0, 0.0)), Some((200, 154)), "{crs:?}");
            assert_eq!(r.pixel_at(Coord::new(-0.1, 0.0)), Some((0, 154)), "{crs:?}");
            assert_eq!(r.pixel_at(Coord::new(-0.3, 0.0)), Some((719, 154)), "{crs:?}: 359.7°");
            // Do not clamp away the eastern strip of a regional grid straddling -180°.
            let west = grid(-180.25, 41, 0.25, crs);
            assert_eq!(lon(&west), (-180.0, 180.0), "{crs:?}");
            assert!(west.extent().contains(Coord::new(179.9, 0.0)), "{crs:?}");
        }
        // A grid a turn east of its place is there; one across the antimeridian goes all round.
        assert_eq!(lon(&grid(190.0, 20, 0.5, Crs::LonLat)), (-170.0, -160.0));
        assert_eq!(lon(&grid(170.0, 40, 0.5, Crs::LonLat)), (-180.0, 180.0));
        // Columns off a grid that doesn't reach round stay off it, and projected grids never wrap.
        let part = grid(190.0, 20, 0.5, Crs::LonLat);
        assert_eq!(part.pixel_at(Coord::new(0.0, 0.0)), None);
        assert_eq!(part.pixel_at(Coord::new(-165.0, 0.0)), Some((10, 154)));
        assert_eq!(grid(-0.25, 720, 0.5, Crs::WebMercator).wrap_col(-1.5), -1.5);
        assert!(grid(-0.25, 720, 0.5, Crs::LonLat).wrap_col(f64::NAN).is_nan());
    }

    /// A grid stored from 0 to 360° is read bilinearly at a western longitude in its columns past
    /// 180°, as `pixel_at` finds it (#1109), not as off the grid (#2863).
    #[test]
    fn a_western_place_on_a_grid_past_180_is_read_bilinearly() {
        let gt = GeoTransform { origin_x: -0.25, origin_y: 77.25, pixel_width: 0.5, pixel_height: -0.5 };
        let data = (0..720 * 309).map(|i| (i % 720) as f32).collect();
        let r = Raster::new("g", 720, 309, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let at = |lon: f64| r.bilinear(0, Coord::new(lon, 0.0));
        assert!(at(100.0).is_some_and(|v| (v - 200.0).abs() < 1e-6), "{:?}", at(100.0));
        assert!(at(-100.0).is_some_and(|v| (v - 520.0).abs() < 1e-6), "260°: {:?}", at(-100.0));
        assert!(at(-100.1).is_some_and(|v| (v - 519.8).abs() < 1e-6), "259.9°: {:?}", at(-100.1));
    }

    /// A grid one turn wide is read across its seam: between its last column's centre and 360°
    /// (or its first column's centre and 0°), the blend of its last and first columns, not the
    /// nearest cell's value.
    #[test]
    fn a_grid_one_turn_wide_is_read_bilinearly_across_its_seam() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 90.0, pixel_height: -90.0 };
        let row = [10.0, 20.0, 30.0, 40.0];
        let data = row.iter().chain(&row).copied().collect();
        let r = Raster::new("g", 4, 2, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let at = |lon: f64| r.bilinear(0, Coord::new(lon, 0.0));
        // A quarter of a cell past the last column's centre (315°), and a quarter short of the
        // first's (45°).
        for (lon, blend) in [(-22.5, 32.5), (337.5, 32.5), (22.5, 17.5)] {
            assert!(at(lon).is_some_and(|v| (v - blend).abs() < 1e-9), "{lon}: {:?}", at(lon));
        }
        // Inside, as before.
        assert!(at(90.0).is_some_and(|v| (v - 15.0).abs() < 1e-9), "{:?}", at(90.0));
        // A grid short of a turn keeps the nearest cell there.
        let gt = GeoTransform { pixel_width: 80.0, ..gt };
        let short =
            Raster::new("s", 4, 2, vec![row.iter().chain(&row).copied().collect()], gt, Crs::LonLat, None, ColorHint::Gray, "Float32")
                .unwrap();
        assert_eq!(short.bilinear(0, Coord::new(5.0, 0.0)), Some(10.0));
    }

    /// A world grid whose last column repeats its first (cells centred on -180° and on 180°) with
    /// no data down one of the two, as `gdalwarp` can leave it, is read as the grid with both, on
    /// the cells' centres and between them, in degrees and in Web Mercator (#4853). A cell with no
    /// data anywhere else stays without any, as does the column where neither has any.
    #[test]
    fn a_repeated_column_with_no_data_is_read_in_the_other() {
        // 37 columns of 10° centred on -180° to 180°, each with its number for a height, the last
        // with the first's.
        let grid = |crs: Crs, empty: &[u32]| {
            let cell = if crs == Crs::LonLat { 10.0 } else { std::f64::consts::PI * rustgis_geom::MERCATOR_R / 18.0 };
            let gt = GeoTransform { origin_x: -18.5 * cell, origin_y: cell, pixel_width: cell, pixel_height: -cell };
            let data = (0..74).map(|i| if empty.contains(&(i % 37)) { -9999.0 } else { (i % 37 % 36) as f32 + 100.0 }).collect();
            Raster::new("node", 37, 2, vec![data], gt, crs, Some(-9999.0), ColorHint::Gray, "Float32").unwrap()
        };
        let at = |r: &Raster, lon: f64| r.bilinear(0, Coord::new(lon, 0.0)).map(|v| (v * 1e6).round() / 1e6);
        for crs in [Crs::LonLat, Crs::WebMercator] {
            for empty in [0, 36] {
                let r = grid(crs, &[empty]);
                assert_eq!((at(&r, 180.0), at(&r, -180.0)), (Some(100.0), Some(100.0)), "{crs:?}, column {empty} empty");
                let both = grid(crs, &[]);
                for lon in [-185.0, -184.0, -182.0, -178.0, -176.0, -175.0, -172.0, 172.0, 175.0, 176.0, 178.0, 182.0, 184.0, 185.0] {
                    assert!(at(&r, lon).is_some(), "{crs:?}, column {empty} empty: {lon}°");
                    assert_eq!(at(&r, lon), at(&both, lon), "{crs:?}, column {empty} empty: {lon}°");
                }
                assert_eq!(at(&r, 175.0), Some(117.5), "between column 35, at 135, and the one at 180°, at 100");
            }
            // No data in both: none at 180°. None in a column away from the edge, or beside it: none there.
            let r = grid(crs, &[0, 36]);
            assert_eq!((at(&r, 180.0), at(&r, -180.0), at(&r, -170.0)), (None, None, Some(101.0)), "{crs:?}");
            let r = grid(crs, &[1, 18, 35]);
            for lon in [0.0, -170.0, 190.0, 170.0, -175.0] {
                assert_eq!(at(&r, lon), None, "{crs:?}: {lon}°");
            }
        }
        // One column short of it, the last is not the first's ground.
        let r = grid(Crs::LonLat, &[35]);
        let short = Raster::new(
            "short",
            36,
            1,
            vec![r.bands[0].data[..36].to_vec()],
            GeoTransform { origin_y: 5.0, ..r.transform },
            Crs::LonLat,
            Some(-9999.0),
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        assert_eq!((at(&short, 170.0), at(&short, -180.0)), (None, Some(100.0)));
        // Edge centres not one turn apart (36.4 columns per turn on a 37-column grid): last column
        // is different ground (~176°), so no-data there does not read the first column.
        let cell = 360.0 / 36.4;
        let mut skew_data: Vec<f32> = (0..37).map(|i| i as f32 + 100.0).collect();
        skew_data[36] = -9999.0;
        let skew = Raster::new(
            "skew",
            37,
            1,
            vec![skew_data],
            GeoTransform { origin_x: -180.0 - 0.5 * cell, origin_y: 5.0, pixel_width: cell, pixel_height: -10.0 },
            Crs::LonLat,
            Some(-9999.0),
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        assert!(!skew.repeats_column());
        let last_lon = -180.0 + 36.0 * cell;
        assert_eq!((at(&skew, last_lon), at(&skew, -180.0)), (None, Some(100.0)));
        // Web Mercator edges rounded to the centimetre (20037508.34 m) still repeat their edge column.
        let cm_cell = (2.0 * 20_037_508.34) / 36.0;
        let cm = Raster::new(
            "cm",
            37,
            1,
            vec![vec![10.0; 37]],
            GeoTransform { origin_x: -20_037_508.34 - 0.5 * cm_cell, origin_y: cm_cell, pixel_width: cm_cell, pixel_height: -cm_cell },
            Crs::WebMercator,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        assert!(cm.repeats_column());
    }

    /// A world Web Mercator grid is read at a longitude past 180° as at the same place within
    /// -180..180° (#4593), and 180° itself at its edge; a grid that goes on past the world's edge is
    /// read there at the longitude given, and at the same place's other one, but only where it has
    /// that place. A system that gives one place for both longitudes needs no turn.
    #[test]
    fn a_web_mercator_grid_is_read_past_180() {
        let half = std::f64::consts::PI * rustgis_geom::MERCATOR_R;
        // 36 columns of 10°, each with its own number for a height, the first at `west`.
        let grid = |west: f64, columns: u32| {
            let cell = half / 18.0;
            let gt = GeoTransform { origin_x: half * west / 180.0, origin_y: cell, pixel_width: cell, pixel_height: -cell };
            let data = (0..columns * 2).map(|i| (i % columns) as f32).collect();
            Raster::new("m", columns, 2, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap()
        };
        let at = |r: &Raster, lon: f64| r.bilinear(0, Coord::new(lon, 0.0)).map(|v| (v * 1e6).round() / 1e6);
        let world = grid(-180.0, 36);
        // -165° is the centre of column 1, -170° the edge of columns 0 and 1.
        for (lon, value) in [(-165.0, 1.0), (195.0, 1.0), (-525.0, 1.0), (-170.0, 0.5), (190.0, 0.5), (165.0, 34.0), (-195.0, 34.0)] {
            assert_eq!(at(&world, lon), Some(value), "{lon}");
        }
        // On the grid's two edges, its cell there, and half a cell either side of them too.
        for (lon, value) in [(180.0, 35.0), (-180.0, 0.0), (179.99, 35.0), (180.01, 0.0), (-179.99, 0.0), (-180.01, 35.0)] {
            assert_eq!(at(&world, lon), Some(value), "{lon}");
        }
        assert_eq!(at(&world, f64::NAN), None);
        // Not so its top edge, where Web Mercator puts every place past 85.05° N: 89° N is off it.
        let top = rustgis_geom::lonlat_to_merc(Coord::new(0.0, 89.0)).y;
        let north = Raster { transform: GeoTransform { origin_y: top, ..world.transform }, ..world.clone() };
        assert_eq!((north.bilinear(0, Coord::new(5.0, 84.0)), north.bilinear(0, Coord::new(5.0, 89.0))), (Some(18.0), None));
        // From 150° to 210°: 195° at its own column, as before, and -165° at the same one.
        let pacific = grid(150.0, 6);
        for (lon, value) in [(155.0, Some(0.0)), (195.0, Some(4.0)), (-165.0, Some(4.0)), (145.0, None), (-145.0, None), (0.0, None)] {
            assert_eq!(at(&pacific, lon), value, "{lon}");
        }
        // From -180° to 220°, with no data at 190° to 200°: the cell at 195° is there and has none, so
        // the one at -165° isn't read for it.
        let mut wide = grid(-180.0, 40);
        wide.nodata = Some(37.0);
        assert_eq!((at(&wide, 195.0), at(&wide, -165.0), at(&wide, 205.0), at(&wide, 225.0)), (None, Some(1.0), Some(38.0), Some(4.0)));
        // A grid that ends at 180° has -180° on its edge too, and the ground past it is still off it;
        // so on one that starts at -180°, and on either in longitude/latitude.
        let lonlat = |west: f64| {
            let gt = GeoTransform { origin_x: west, origin_y: 10.0, pixel_width: 10.0, pixel_height: -10.0 };
            let data = [0.0, 1.0, 2.0].repeat(2);
            Raster::new("g", 3, 2, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
        };
        for r in [grid(150.0, 3), lonlat(150.0)] {
            let read = [180.0, -180.0, -540.0, 180.2, -179.8, -170.0].map(|lon| at(&r, lon));
            assert_eq!(read, [Some(2.0), Some(2.0), Some(2.0), None, None, None], "{:?}", r.crs);
        }
        for r in [grid(-180.0, 3), lonlat(-180.0)] {
            let read = [180.0, -180.0, 180.0 - 1e-12, 179.8, -180.2, 170.0].map(|lon| at(&r, lon));
            assert_eq!(read, [Some(0.0), Some(0.0), Some(0.0), None, None, None], "{:?}", r.crs);
        }
        // On one going all the way round in longitude/latitude, 180° and -180° read one cell where
        // the four round them don't all have a value.
        let gt = GeoTransform { origin_x: -180.0, origin_y: 10.0, pixel_width: 10.0, pixel_height: -10.0 };
        let mut data: Vec<f32> = (0..72).map(|i| (i % 36) as f32).collect();
        (data[0], data[36]) = (-9.0, -9.0);
        let round = Raster::new("w", 36, 2, vec![data], gt, Crs::LonLat, Some(-9.0), ColorHint::Gray, "Float32").unwrap();
        assert_eq!([180.0, -180.0, 540.0, -179.0].map(|lon| at(&round, lon)), [Some(35.0), Some(35.0), Some(35.0), None]);
        // A world grid of 1 km cells whose edges are given to the centimetre, 3 mm short of 180°.
        let cell = 2.0 * 20_037_508.34 / 40_000.0;
        let gt = GeoTransform { origin_x: -20_037_508.34, origin_y: cell, pixel_width: cell, pixel_height: -cell };
        let data = (0..80_000).map(|i| (i % 40_000) as f32).collect();
        let rounded = Raster::new("r", 40_000, 2, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        assert_eq!([180.0, -180.0, 540.0].map(|lon| at(&rounded, lon)), [Some(39_999.0), Some(0.0), Some(39_999.0)]);
        for epsg in [3395, 3832, 4087, 32601] {
            let crs = Crs::from_epsg(epsg).unwrap();
            let t = crs.transformer().unwrap();
            let (past, within) = (t.from_lonlat(Coord::new(183.0, 10.0)).unwrap(), t.from_lonlat(Coord::new(-177.0, 10.0)).unwrap());
            assert!((past.x - within.x).abs() < 1e-3 && (past.y - within.y).abs() < 1e-3, "EPSG:{epsg}: {past:?} {within:?}");
        }
    }

    /// A geographic grid takes a place a turn away onto itself; a projected one gives the column
    /// as it falls, off the grid too.
    #[test]
    fn pixel_position_wraps_only_a_geographic_grid() {
        let grid = |x0: f64, width: f64, crs: Crs| {
            let gt = GeoTransform { origin_x: x0, origin_y: 1.0, pixel_width: width, pixel_height: -1.0 };
            Raster::new("g", 4, 2, vec![vec![1.0; 8]], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
        };
        let world = grid(0.0, 90.0, Crs::LonLat);
        let col = |r: &Raster, lon: f64| r.pixel_position(Coord::new(lon, 0.0)).map(|p| p.0);
        assert_eq!(col(&world, -22.5), Some(3.75));
        assert_eq!(col(&world, 382.5), Some(0.25));
        let utm = Crs::parse("EPSG:32618").unwrap();
        let here = utm.transformer().unwrap().from_lonlat(Coord::new(-75.0, 0.0)).unwrap();
        let projected = grid(here.x + 22.5, 90.0, utm);
        assert!(col(&projected, -75.0).is_some_and(|c| (c + 0.25).abs() < 1e-6));
    }

    #[test]
    fn geographic_extent_uses_greenwich_not_the_native_prime_meridian() {
        let crs = Crs::parse("+proj=longlat +datum=WGS84 +pm=paris +no_defs").unwrap();
        let grid = |x0: f64, width: u32| {
            let gt = GeoTransform { origin_x: x0, origin_y: 1.0, pixel_width: 0.5, pixel_height: -1.0 };
            Raster::new("Paris", width, 2, vec![vec![1.0; width as usize * 2]], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
        };
        let e = grid(190.0, 20).extent();
        let (west, east) = (-167.662_770_833_333, -157.662_770_833_333);
        assert!((e.min_x - west).abs() < 1e-9 && (e.max_x - east).abs() < 1e-9, "{e:?}");
        for x in [west + 1e-8, east - 1e-8] {
            assert!(e.contains(Coord::new(x, 0.0)), "{x}: {e:?}");
        }
        for x in [west - 1e-8, east + 1e-8] {
            assert!(!e.contains(Coord::new(x, 0.0)), "{x}: {e:?}");
        }
        // 177°..178° Paris is 179.337°..180.337° Greenwich, across the real antimeridian.
        let e = grid(177.0, 2).extent();
        assert_eq!((e.min_x, e.max_x), (-180.0, 180.0));
        assert!(e.contains(Coord::new(179.9, 0.0)) && e.contains(Coord::new(-179.9, 0.0)));
    }

    /// A whole world in Natural Earth, Winkel Tripel or Eckert IV reaches both sides of the
    /// antimeridian and both poles, with its edges on the outline or a little past it, as a warp
    /// leaves them; its east half reaches 180° and not -180°, and Europe stays Europe (#1701).
    #[test]
    fn a_whole_world_in_a_world_projection_has_a_world_wide_extent() {
        for def in [
            "+proj=natearth +lon_0=0 +datum=WGS84 +units=m +no_defs",
            "+proj=wintri +lon_0=0 +lat_1=50.459776252189805 +datum=WGS84 +units=m +no_defs",
            "+proj=eck4 +lon_0=0 +datum=WGS84 +units=m +no_defs",
        ] {
            let crs = Crs::parse(def).unwrap();
            let t = crs.transformer().unwrap();
            let at = |lon: f64, lat: f64| t.from_lonlat(Coord::new(lon, lat)).unwrap();
            let (east, north) = (at(180.0, 0.0).x, at(0.0, 90.0).y);
            let raster = |(west, south, east, north): (f64, f64, f64, f64)| {
                let (w, h) = (64, 32);
                let gt = GeoTransform {
                    origin_x: west,
                    origin_y: north,
                    pixel_width: (east - west) / w as f64,
                    pixel_height: (south - north) / h as f64,
                };
                Raster::new("w", w, h, vec![vec![1.0; (w * h) as usize]], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
            };
            for past in [1.0, 1.001, 1.01] {
                let e = raster((-east * past, -north * past, east * past, north * past)).extent();
                assert_eq!((e.min_x, e.max_x, e.min_y, e.max_y), (-180.0, 180.0, -90.0, 90.0), "{def} {past}: {e:?}");
                // The east half: 0° to 180°.
                let e = raster((0.0, -north * past, east * past, north * past)).extent();
                assert!(e.min_x.abs() < 1e-6 && e.max_x == 180.0, "{def} {past}: {e:?}");
            }
            let (sw, ne) = (at(-10.0, 35.0), at(30.0, 70.0));
            let e = raster((sw.x, sw.y, ne.x, ne.y)).extent();
            assert!(e.min_x > -40.0 && e.max_x < 60.0 && e.min_y > 30.0 && e.max_y < 75.0, "{def}: {e:?}");
            // Centred on 150°E, the outline's edges are 30°W: the west half is 30°W to 150°E, a
            // whole world all of it, and the east half, across the antimeridian, all of it too.
            let crs = Crs::parse(&def.replace("+lon_0=0", "+lon_0=150")).unwrap();
            let raster = |(west, south, east, north): (f64, f64, f64, f64)| {
                let (w, h) = (64, 32);
                let gt = GeoTransform {
                    origin_x: west,
                    origin_y: north,
                    pixel_width: (east - west) / w as f64,
                    pixel_height: (south - north) / h as f64,
                };
                Raster::new("w", w, h, vec![vec![1.0; (w * h) as usize]], gt, crs, None, ColorHint::Gray, "Float32").unwrap()
            };
            for past in [1.0, 1.001, 1.01] {
                let e = raster((-east * past, -north * past, 0.0, north * past)).extent();
                assert!((e.min_x + 30.0).abs() < 1e-6 && (e.max_x - 150.0).abs() < 1e-6, "{def} at 150°E, west half, {past}: {e:?}");
                assert_eq!((e.min_y, e.max_y), (-90.0, 90.0), "{def} at 150°E, west half, {past}: {e:?}");
                for west in [-east * past, 0.0] {
                    let e = raster((west, -north * past, east * past, north * past)).extent();
                    assert_eq!((e.min_x, e.max_x), (-180.0, 180.0), "{def} at 150°E from {west}, {past}: {e:?}");
                }
            }
        }
    }

    #[test]
    fn rejects_bad_shapes() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: -1.0 };
        assert!(Raster::new("x", 2, 2, vec![vec![0.0; 3]], gt, Crs::LonLat, None, ColorHint::Gray, "").is_err());
        assert!(Raster::new("x", 0, 2, vec![vec![]], gt, Crs::LonLat, None, ColorHint::Gray, "").is_err());
        let bad = GeoTransform { pixel_width: 0.0, ..gt };
        assert!(Raster::new("x", 1, 1, vec![vec![0.0]], bad, Crs::LonLat, None, ColorHint::Gray, "").is_err());
        assert!(read_bytes("x.tif", b"not a tiff").is_err());
        assert!(read_bytes("x.asc", &[0xff, 0xfe]).is_err());
        assert!(read_bytes("x.png", b"").is_err());
    }

    /// #1486: the placement cases, as an ASCII grid's `.prj`: its lower left corner, at the case's
    /// point, is where the case says.
    #[test]
    fn placement_cases_are_placed_from_a_grids_prj() {
        let dir = std::env::temp_dir().join(format!("rustgis-placement-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for wkt::tests::PlacementCase { what, wkt, xy, lonlat } in wkt::tests::placement_cases() {
            let asc = dir.join("grid.asc");
            std::fs::write(&asc, format!("ncols 1\nnrows 1\nxllcorner {}\nyllcorner {}\ncellsize 1\n7\n", xy.x, xy.y)).unwrap();
            std::fs::write(dir.join("grid.prj"), &wkt).unwrap();
            let r = read_path(&asc).unwrap();
            assert!(r.lost.is_empty(), "{what}: {:?}", r.lost);
            // The origin is the upper left corner; `pixel_height` is negative, so this is the lower
            // left.
            let corner = Coord::new(r.transform.origin_x, r.transform.origin_y + r.transform.pixel_height);
            let ll = r.crs.transformer().unwrap().to_lonlat(corner).unwrap();
            let off = wkt::tests::metres_apart(ll, lonlat);
            assert!(off < 0.01, "{what}: {off} m off");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A `"crs"` given in place of a `.prj` with a vertical system after its own still says the
    /// vertical system isn't kept, whether the two name one system or not (#4785).
    #[test]
    fn a_crs_given_beside_a_prj_with_heights_says_they_are_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("g.asc");
        std::fs::write(&path, "ncols 2\nnrows 2\nxllcorner 500000\nyllcorner 3900000\ncellsize 10\n1 2\n3 4\n").unwrap();
        let wkt = wkt::to_wkt(Crs::Epsg(32615)).unwrap();
        let heights = r#",VERTCS["NAVD_1988",VDATUM["North_American_Vertical_Datum_1988"],UNIT["Meter",1.0]]"#;
        for (given, aside) in [("EPSG:32615", 0), ("EPSG:32616", 1)] {
            for (prj, vertical) in [(wkt.clone(), 0), (format!("{wkt}{heights}"), 1)] {
                std::fs::write(path.with_extension("prj"), prj).unwrap();
                let r = read_path_with(&path, None, Some(given)).unwrap();
                let said = |code| r.lost.iter().filter(|n| n.loss == Some(code)).count();
                assert_eq!(said(crate::loss::LossCode::DroppedVerticalCrs), vertical, "{given}: {:?}", r.lost);
                assert_eq!(r.lost.iter().filter(|n| n.contains("is set aside for the one given")).count(), aside, "{given}: {:?}", r.lost);
                assert_eq!(r.lost.len(), vertical + aside, "{given}: {:?}", r.lost);
            }
        }
    }

    /// A `.prj` with a compound system (horizontal and heights) says its heights aren't kept, once
    /// (#4859); the same system without heights says nothing.
    #[test]
    fn a_prj_with_a_compound_system_says_its_heights_are_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("g.asc");
        std::fs::write(&path, "ncols 2\nnrows 2\nxllcorner 500000\nyllcorner 3900000\ncellsize 10\n1 2\n3 4\n").unwrap();
        let wkt = wkt::to_wkt(Crs::Epsg(32615)).unwrap();
        let heights = r#"VERT_CS["NAVD88 height",VERT_DATUM["North American Vertical Datum 1988",2005],UNIT["metre",1],AXIS["Up",UP]]"#;
        for (prj, vertical) in [(wkt.clone(), 0), (format!(r#"COMPD_CS["UTM 15N + NAVD88 height",{wkt},{heights}]"#), 1)] {
            std::fs::write(path.with_extension("prj"), prj).unwrap();
            let r = read_path(&path).unwrap();
            assert_eq!(r.crs, Crs::Epsg(32615));
            let dropped: Vec<_> = r.lost.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).collect();
            assert_eq!(dropped.len(), vertical, "{:?}", r.lost);
            assert!(dropped.iter().all(|n| n.contains("'NAVD88 height'")), "{dropped:?}");
            assert_eq!(r.lost.len(), vertical, "{:?}", r.lost);
        }
    }

    /// On another body, a raster's `.prj` and a WKT given as its system say their heights aren't kept
    /// too (#4859), beside the body's own notice; the same system without heights says nothing.
    #[test]
    fn a_compound_system_on_another_body_says_its_heights_are_not_kept() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("mars.asc");
        std::fs::write(&path, "ncols 2\nnrows 2\nxllcorner 10\nyllcorner 10\ncellsize 1\n1 2\n3 4\n").unwrap();
        let mars = r#"GEOGCS["Mars_2015_Ocentric",DATUM["D_Mars_2015",SPHEROID["Mars_2015",3396190.0,0]],PRIMEM["Reference_Meridian",0.0],UNIT["Degree",0.0174532925199433]]"#;
        let heights = r#"VERT_CS["Mars areoid height",VERT_DATUM["Mars areoid",2005],UNIT["metre",1],AXIS["Up",UP]]"#;
        let compound = format!(r#"COMPD_CS["Mars + areoid height",{mars},{heights}]"#);
        for (system, vertical) in [(mars.to_string(), 0), (compound, 1)] {
            let count = |r: &Raster| r.lost.iter().filter(|n| n.loss == Some(crate::loss::LossCode::DroppedVerticalCrs)).count();
            // Beside the grid, as its `.prj`.
            std::fs::write(path.with_extension("prj"), &system).unwrap();
            let r = read_path(&path).unwrap();
            assert!(r.crs.is_planetary(), "{:?}", r.crs);
            assert_eq!(count(&r), vertical, "{system}: {:?}", r.lost);
            // Given as its system, with no `.prj`.
            std::fs::remove_file(path.with_extension("prj")).unwrap();
            let r = read_path_with(&path, None, Some(&system)).unwrap();
            assert!(r.crs.is_planetary(), "{:?}", r.crs);
            assert_eq!(count(&r), vertical, "{system}: {:?}", r.lost);
        }
    }

    /// An ASCII grid on disk says it is read as WGS 84 when no `.prj` gives its system, and says
    /// nothing when one does; a `.prj` that can't be read adds why, and the assumption is said once.
    #[test]
    fn an_ascii_grid_on_disk_says_what_its_prj_leaves_out() {
        let dir = std::env::temp_dir().join(format!("rustgis-ascii-assumed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let asc = dir.join("g.asc");
        std::fs::write(&asc, "ncols 2\nnrows 1\nxllcorner 10\nyllcorner 40\ncellsize 1\n1 2\n").unwrap();
        let r = read_path(&asc).unwrap();
        assert_eq!(r.crs, Crs::LonLat);
        assert_eq!(r.lost.len(), 1, "{:?}", r.lost);
        assert!(r.lost[0].contains("doesn't say its coordinate system") && r.lost[0].contains("WGS 84"), "{:?}", r.lost);
        std::fs::write(dir.join("g.prj"), wkt::to_wkt(Crs::LonLat).unwrap()).unwrap();
        let r = read_path(&asc).unwrap();
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        // A datum with no shift to WGS 84 is read as it, and said with its code.
        let unshifted = r#"GEOGCS["g",DATUM["Somewhere",SPHEROID["Clarke 1880",6378249.145,293.465]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#;
        std::fs::write(dir.join("g.prj"), unshifted).unwrap();
        let r = read_path(&asc).unwrap();
        let datum: Vec<_> = r.lost.iter().filter(|n| n.loss == Some(crate::loss::LossCode::ApproximatedDatum)).collect();
        assert!(datum.len() == 1 && datum[0].contains("has no conversion to WGS 84"), "{:?}", r.lost);
        std::fs::write(dir.join("g.prj"), "not a coordinate system").unwrap();
        let r = read_path(&asc).unwrap();
        assert_eq!(r.lost.len(), 1, "{:?}", r.lost);
        let note = &r.lost[0].text;
        assert!(note.starts_with("the .prj file: ") && note.contains("so it's read as WGS 84"), "{note}");
        assert!(!note.contains("it doesn't say its coordinate system"), "{note}");
        std::fs::write(&asc, "ncols 2\nnrows 1\nxllcorner 1000\nyllcorner 4000\ncellsize 1\n1 2\n").unwrap();
        let error = read_path(&asc).unwrap_err().to_string();
        assert!(error.contains("the .prj file:") && error.contains("unknown coordinate system"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What GDAL's conversion found (a coordinate system it assumed, variables it didn't add) stays
    /// with the raster read from the converted file, whichever way it is read; a conversion that found
    /// nothing says nothing.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_converted_raster_keeps_what_converting_found() {
        let dir = std::env::temp_dir().join(format!("rustgis-converted-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let gt = GeoTransform { origin_x: 10.0, origin_y: 41.0, pixel_width: 1.0, pixel_height: -1.0 };
        let made = Raster::new("g", 2, 1, vec![vec![1.0, 2.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let tif = dir.join("converted.tif");
        std::fs::write(&tif, geotiff::write(&made, 0).unwrap()).unwrap();
        let lossy = gdal::Converted {
            path: tif.clone(),
            subdataset: Some("temperature".into()),
            others: vec!["pressure".into(), "wind".into()],
            assumed_lonlat: true,
        };
        let r = read_converted(Path::new("/data/climate.nc"), &lossy).unwrap();
        assert_eq!(r.lost.len(), 2, "{:?}", r.lost);
        assert!(
            r.lost.iter().any(|n| n.contains("doesn't say its coordinate system") && n.contains("WGS 84") && n.contains("\"crs\"")),
            "{:?}",
            r.lost
        );
        assert!(r.lost.iter().any(|n| n.contains("pressure") && n.contains("wind") && n.contains("\"layer\"")), "{:?}", r.lost);
        // Past the 20 names shown, the count of the rest is said too.
        let many = gdal::Converted {
            path: tif.clone(),
            subdataset: None,
            others: (1..=35).map(|i| format!("band{i}")).collect(),
            assumed_lonlat: false,
        };
        let r = read_converted(Path::new("/data/climate.nc"), &many).unwrap();
        assert!(
            r.lost
                .iter()
                .any(|n| n.contains("35 more variables") && n.contains("band20") && !n.contains("band21") && n.contains("and 15 more")),
            "{:?}",
            r.lost
        );
        let clean = gdal::Converted { path: tif, subdataset: None, others: Vec::new(), assumed_lonlat: false };
        let r = read_converted(Path::new("/data/climate.nc"), &clean).unwrap();
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn annotation_grid_converted_pixels_do_not_claim_the_cache_revision() {
        let dir = tempfile::tempdir().unwrap();
        let cache = dir.path().join("converted.tif");
        std::fs::write(&cache, geotiff::write(&small(), 0).unwrap()).unwrap();
        geotiff::read_file(&cache, "cache").unwrap().check_original_file(&cache).unwrap();
        let converted = gdal::Converted { path: cache.clone(), subdataset: None, others: Vec::new(), assumed_lonlat: false };
        let source = dir.path().join("original.nc");
        let pixels = read_converted(&source, &converted).unwrap();
        assert_eq!(pixels.source.as_deref(), source.to_str());
        let error = pixels.check_original_file(&cache).unwrap_err();
        assert!(error.contains("no verified original file revision"), "{error}");
        assert!(!error.contains("file changed"), "{error}");
    }

    #[test]
    fn sidecar_colour_overrides_an_embedded_rgb_role() {
        let transform = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let embedded =
            pam::parse_gdal_metadata(r#"<GDALMetadata><Item name="COLORINTERP" sample="0" role="colorinterp">Red</Item></GDALMetadata>"#)
                .unwrap();
        for (record, expected, loss) in [
            ("<ColorInterp>Gray</ColorInterp>", None, false),
            ("<Description>NIR</Description>", Some(RgbChannel::Red), false),
            ("<ColorInterp>Alpha</ColorInterp>", Some(RgbChannel::Red), true),
        ] {
            let mut raster =
                Raster::new("sidecar", 2, 2, vec![vec![40.0; 4]; 3], transform, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
            raster.apply_pam(&embedded, pam::GDAL_METADATA);
            let sidecar = pam::parse(&format!(r#"<PAMDataset><PAMRasterBand band="1">{record}</PAMRasterBand></PAMDataset>"#)).unwrap();
            raster.apply_tiff_pam(&sidecar);
            assert_eq!(raster.bands[0].rgb_channel, expected, "the accepted sidecar Gray clears an embedded RGB interpretation");
            assert_eq!(raster.lost.iter().any(|n| n.loss == Some(crate::loss::LossCode::DroppedValue)), loss);
        }
    }
}

#[cfg(test)]
mod scan_tests {
    use super::*;
    use std::io::Cursor;

    /// A test's temporary folder, removed when it ends.
    struct Gone(std::path::PathBuf);
    impl Drop for Gone {
        fn drop(&mut self) {
            std::fs::remove_dir_all(&self.0).ok();
        }
    }

    #[test]
    fn a_turned_size_is_the_grid_north_up_makes() {
        let (w, h) = (40u32, 17u32);
        let band = vec![1.0f32; (w * h) as usize];
        for degrees in [0.0f64, 30.0, 90.0, 135.0, 200.0, 271.0] {
            let (sin, cos) = degrees.to_radians().sin_cos();
            let (xc, xr, yc, yr) = (2.5 * cos, 2.5 * sin, 2.5 * sin, -2.5 * cos);
            let (_, ow, oh, _) = north_up(&[band.as_slice()], w, h, [100.0, xc, xr, 50.0, yc, yr], usize::MAX).unwrap();
            assert_eq!(turned_size([xc, xr, yc, yr], w, h), (ow, oh), "{degrees}°");
        }
    }

    fn tiff(tags: &[(u16, &[f64])]) -> Vec<u8> {
        use tiff::encoder::{TiffEncoder, colortype};
        let mut out = Cursor::new(Vec::new());
        let mut enc = TiffEncoder::new(&mut out).unwrap();
        let mut img = enc.new_image::<colortype::RGB8>(5, 3).unwrap();
        for (tag, v) in tags {
            img.encoder().write_tag(tiff::tags::Tag::Unknown(*tag), *v).unwrap();
        }
        img.write_data(&(0..45).collect::<Vec<u8>>()).unwrap();
        out.into_inner()
    }

    fn encode(img: image::DynamicImage, format: image::ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    fn picture(w: u32, h: u32, alpha: bool) -> image::DynamicImage {
        if alpha {
            image::DynamicImage::ImageRgba8(image::RgbaImage::from_fn(w, h, |x, y| image::Rgba([x as u8, y as u8, 7, 200])))
        } else {
            image::DynamicImage::ImageRgb8(image::RgbImage::from_fn(w, h, |x, y| image::Rgb([x as u8, y as u8, 7])))
        }
    }

    fn assert_scan(r: &Raster, size: (u32, u32), bands: usize, color: ColorHint) {
        assert_eq!((r.width, r.height, r.bands.len()), (size.0, size.1, bands));
        assert_eq!(r.color, color);
        assert!(!r.georeferenced);
        assert!(!r.extent().is_empty());
        assert!(r.transform.is_valid());
    }

    #[test]
    fn a_tiff_without_tags_opens_as_a_scan() {
        let r = read_bytes("scan.tif", &tiff(&[])).unwrap();
        assert_scan(&r, (5, 3), 3, ColorHint::Rgb { alpha: false });
        assert_eq!(r.bands[1].data.get(1).copied(), Some(4.0));
        // Part of the GeoTIFF tags is a damaged GeoTIFF, not a scan.
        assert!(read_bytes("x.tif", &tiff(&[(33550, &[1.0, 1.0, 0.0])])).is_err());
        // A real GeoTIFF is read as before.
        let g = read_bytes("g.tif", &geotiff::tests_support::strip_tiff()).unwrap();
        assert!(g.georeferenced);
    }

    #[test]
    fn png_and_jpeg_open_as_scans() {
        let png = read_bytes("a.png", &encode(picture(7, 4, true), image::ImageFormat::Png)).unwrap();
        assert_scan(&png, (7, 4), 4, ColorHint::Rgb { alpha: true });
        assert_eq!((png.data_type.as_str(), png.bands[0].data.get(3).copied()), ("UInt8", Some(3.0)));
        let jpeg = read_bytes("b.JPG", &encode(picture(16, 9, false), image::ImageFormat::Jpeg)).unwrap();
        assert_scan(&jpeg, (16, 9), 3, ColorHint::Rgb { alpha: false });
        let grey =
            encode(image::DynamicImage::ImageLuma16(image::ImageBuffer::from_pixel(3, 2, image::Luma([40_000]))), image::ImageFormat::Png);
        let grey = read_bytes("c.png", &grey).unwrap();
        assert_scan(&grey, (3, 2), 1, ColorHint::Gray);
        assert_eq!((grey.data_type.as_str(), grey.bands[0].data.first().copied()), ("UInt16", Some(40_000.0)));
    }

    fn oriented_jpeg(tag: u8) -> Vec<u8> {
        use image::ImageEncoder as _;
        let mut bytes = Vec::new();
        let mut encoder = image::codecs::jpeg::JpegEncoder::new_with_quality(&mut bytes, 95);
        // Little-endian TIFF with one SHORT entry, Orientation (0x0112).
        let mut exif = b"II*\0\x08\0\0\0\x01\0\x12\x01\x03\0\x01\0\0\0".to_vec();
        exif.extend([tag, 0, 0, 0, 0, 0, 0, 0]);
        encoder.set_exif_metadata(exif).unwrap();
        encoder.encode_image(&picture(41, 30, false)).unwrap();
        bytes
    }

    #[test]
    fn jpeg_overlay_follows_exif_before_the_kml_rotation() {
        let bbox = [10., 0., 12., 1.];
        for tag in 1..=8 {
            let bytes = oriented_jpeg(tag);
            let mut upright = image::load_from_memory(&bytes).unwrap();
            upright.apply_orientation(Orientation::from_exif(tag).unwrap());
            let png = encode(upright, image::ImageFormat::Png);
            for rotation in [0., 30.] {
                let expected = from_image("upright", &png, bbox, rotation).unwrap();
                let actual = from_image("overlay", &bytes, bbox, rotation).unwrap();
                assert_eq!((actual.width, actual.height), (expected.width, expected.height));
                assert_eq!(actual.transform, expected.transform);
                assert_eq!(actual.bands.len(), 4);
                for (a, b) in actual.bands.iter().zip(expected.bands) {
                    assert!(a.data == b.data, "EXIF {tag}, KML rotation {rotation}");
                }
            }
        }
        let wide = encode(picture(4097, 1, false), image::ImageFormat::Jpeg);
        assert!(from_image("wide", &wide, bbox, 0.).is_err());
    }

    #[test]
    fn jpeg_overlay_refuses_a_turn_that_would_clip_the_picture() {
        // EXIF 6 makes this 41 by 30 picture 41 rows high. A quarter turn
        // needs 20,500 rows at the box's pixel height, past the side limit.
        let bytes = oriented_jpeg(6);
        assert!(from_image("overlay", &bytes, [0., 0., 5., 0.01], 90.).is_err());
    }

    #[test]
    fn scan_box_uses_the_step_of_the_jpeg_read_on_reopen() {
        let bytes = oriented_jpeg(1);
        for (limit, step) in [(1000, 2.), (4000, 1.)] {
            let scan = read_scan_limited("scan", Cursor::new(&bytes), limit).unwrap();
            let placed = scan.into_saved_scan([10., 0., 12., 1.], None).unwrap();
            assert_eq!(placed.file_position(8. / step, 6. / step), (8., 6.));
        }
    }

    #[test]
    fn scan_file_order_preserves_outer_read_progress() {
        use crate::progress::{self, tests::Counted};
        use std::sync::{Arc, atomic::Ordering};
        let original = read_bytes("portrait.jpg", &oriented_jpeg(6)).unwrap();
        let probe = Arc::new(Counted::default());
        let _guard = progress::install(Some(probe.clone()));
        progress::begin(4);
        progress::step(1).unwrap();
        original.into_saved_scan([10., 0., 12., 1.], None).unwrap();
        assert_eq!(probe.total.load(Ordering::Relaxed), 4);
        assert_eq!(probe.done.load(Ordering::Relaxed), 1);
    }

    /// #5100: compare every band with the decoded JPEG turned after taking the
    /// same samples as the file grid, including its partial last row or column.
    #[test]
    fn jpeg_scans_follow_exif_orientation() {
        let dir = Gone(std::env::temp_dir().join(format!("rustgis-5100-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        for tag in 1..=8 {
            let bytes = oriented_jpeg(tag);
            let path = dir.0.join(format!("scan-{tag}.jpg"));
            std::fs::write(&path, &bytes).unwrap();
            let stored = image::load_from_memory(&bytes).unwrap().into_rgb8();
            let orientation = Orientation::from_exif(tag).unwrap();
            let mut full = image::DynamicImage::ImageRgb8(stored.clone());
            full.apply_orientation(orientation);
            let (w, h) = (full.width(), full.height());
            for (scan, step) in [
                (read_bytes("scan.jpg", &bytes).unwrap(), 1u32),
                (read_path(&path).unwrap(), 1),
                (read_scan_limited("scan", Cursor::new(&bytes), 1000).unwrap(), 2),
            ] {
                let sampled = image::RgbImage::from_fn(stored.width().div_ceil(step), stored.height().div_ceil(step), |x, y| {
                    *stored.get_pixel(x * step, y * step)
                });
                let mut expected = image::DynamicImage::ImageRgb8(sampled);
                expected.apply_orientation(orientation);
                let rgb = expected.into_rgb8();
                let size = rgb.dimensions();
                assert_scan(&scan, size, 3, ColorHint::Rgb { alpha: false });
                assert_eq!(scan.overview, (step > 1).then_some((w, h)));
                for (c, band) in scan.bands.iter().enumerate() {
                    for (i, &sample) in band.data.iter().enumerate() {
                        let (x, y) = (i as u32 % size.0, i as u32 / size.0);
                        assert_eq!(sample, f32::from(rgb.get_pixel(x, y)[c]), "EXIF {tag}, step {step}, ({x}, {y}), band {c}");
                    }
                }
            }
        }
    }

    #[test]
    fn a_world_file_places_the_stored_pixels_but_an_explicit_scan_follows_exif() {
        let dir = Gone(std::env::temp_dir().join(format!("rustgis-5100-world-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("map.jpg");
        std::fs::write(&path, oriented_jpeg(6)).unwrap();
        std::fs::write(path.with_extension("jgw"), "0.001\n0\n0\n-0.001\n11.8\n43.5\n").unwrap();
        // Without a CRS it stays a scan, in the same orientation as on reopening.
        let unplaced = read_path(&path).unwrap();
        assert!(unplaced.lost.iter().any(|note| note.text.contains("no .prj")));
        assert_scan(&unplaced, (30, 41), 3, ColorHint::Rgb { alpha: false });
        std::fs::write(path.with_extension("prj"), wkt::to_wkt(Crs::LonLat).unwrap()).unwrap();
        let placed = read_path(&path).unwrap();
        assert!(placed.georeferenced);
        assert_eq!((placed.width, placed.height), (41, 30));
        let scan = read_path_unplaced(&path, None, None).unwrap();
        assert_scan(&scan, (30, 41), 3, ColorHint::Rgb { alpha: false });
    }

    #[test]
    fn jpeg_placement_in_two_steps_matches_opening_with_a_world_file() {
        let dir = Gone(std::env::temp_dir().join(format!("rustgis-5100-steps-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = dir.0.join("map.jpg");
        std::fs::write(path.with_extension("prj"), wkt::to_wkt(Crs::LonLat).unwrap()).unwrap();
        for tag in [6, 2, 3, 4, 5, 7, 8, 1] {
            let bytes = oriented_jpeg(tag);
            std::fs::write(&path, &bytes).unwrap();
            for world in ["0.001\n0\n0\n-0.002\n11.8\n43.5\n", "0\n0.001\n0.001\n0\n11.8\n43.5\n"] {
                std::fs::write(path.with_extension("jgw"), world).unwrap();
                // Orientation 1 has exactly the same stored pixels and no display transform.
                let original = oriented_jpeg(1);
                let direct = read_path(&path).unwrap();
                let unplaced = read_path_unplaced(&path, None, None).unwrap();
                let reduced = read_scan_limited("map", Cursor::new(&bytes), 1000).unwrap();
                for (placed, limit) in [
                    (direct, max_samples()),
                    (apply_world_file(&path, unplaced).unwrap(), max_samples()),
                    (apply_world_file(&path, read_bytes("map.jpg", &bytes).unwrap()).unwrap(), max_samples()),
                    (apply_world_file(&path, reduced).unwrap(), 1000),
                ] {
                    let reference = apply_world_file(&path, read_scan_limited("map", Cursor::new(&original), limit).unwrap()).unwrap();
                    assert!(placed.georeferenced);
                    assert_eq!((placed.width, placed.height), (reference.width, reference.height), "EXIF {tag}");
                    assert_eq!(placed.overview, reference.overview);
                    assert_eq!(placed.transform, reference.transform);
                    assert_eq!(placed.extent(), reference.extent());
                    for (a, b) in placed.bands.iter().zip(&reference.bands) {
                        assert!(a.data.iter().zip(&b.data).all(|(a, b)| a.to_bits() == b.to_bits()), "EXIF {tag}");
                    }
                }
            }
        }
    }

    /// Clicks are continuous corner coordinates, so a mirror uses width - x,
    /// even when that pixel is in a reduced grid.
    #[test]
    fn scan_file_positions_follow_turns_mirrors_and_reduction() {
        for (tag, pos) in [
            (1, (1.25, 2.5)),
            (2, (39.75, 2.5)),
            (3, (39.75, 27.5)),
            (4, (1.25, 27.5)),
            (5, (2.5, 1.25)),
            (6, (2.5, 28.75)),
            (7, (38.5, 28.75)),
            (8, (38.5, 1.25)),
        ] {
            let scan = read_bytes("portrait.jpg", &oriented_jpeg(tag)).unwrap();
            assert_eq!(scan.file_position(1.25, 2.5), pos, "EXIF {tag}");
        }
        let scan = read_scan_limited("portrait", Cursor::new(oriented_jpeg(6)), 1000).unwrap();
        assert_eq!(scan.file_position(1.25, 2.5), (5., 27.5));

        // At step 2 the 41st column occupies the last of 21 cells. Its centre
        // must give the same control point with or without a mirror or turn.
        // Reflecting about the full width would put it on a cell boundary.
        for (tag, col, row) in [(1, 20, 2), (2, 0, 2), (8, 2, 0)] {
            let r = read_scan_limited("scan", Cursor::new(oriented_jpeg(tag)), 1000).unwrap();
            assert_eq!(r.file_grid().index(20, 2), Some(row * r.width as usize + col));
            assert_eq!(r.file_position(col as f64 + 0.5, row as f64 + 0.5), (41., 5.), "EXIF {tag}");
        }
    }

    /// The way back from a control point's file pixels to the displayed image, for drawing it (#5324).
    #[test]
    fn scan_display_positions_undo_file_positions() {
        let sizes = [None, Some(1000)];
        for limit in sizes {
            for tag in 1..=8 {
                let scan = match limit {
                    None => read_bytes("portrait.jpg", &oriented_jpeg(tag)).unwrap(),
                    Some(l) => read_scan_limited("scan", Cursor::new(oriented_jpeg(tag)), l).unwrap(),
                };
                for (col, row) in [(1.25, 2.5), (0.5, 0.5), (3.0, 7.75)] {
                    let (fc, fr) = scan.file_position(col, row);
                    let (c, r) = scan.display_position(fc, fr);
                    assert!((c - col).abs() < 1e-9 && (r - row).abs() < 1e-9, "EXIF {tag} limit {limit:?}: ({col}, {row}) -> ({c}, {r})");
                }
            }
        }
    }

    #[test]
    fn scan_file_order_can_be_cancelled_without_returning_a_partial_permutation() {
        use crate::progress::{self, tests::Counted};
        // Allow the initial check, then stop at the first batch of 8192 pixels.
        let stop = || std::sync::Arc::new(Counted { after_checks: Some(1), ..Default::default() });
        let wf = world::WorldFile::parse("0.001\n0\n0\n-0.001\n11.8\n43.5\n").unwrap();
        let mut original = read_bytes("portrait.jpg", &oriented_jpeg(6)).unwrap();
        // Long rectangular cycles and many short ones must both observe cancellation.
        original.width = 421;
        original.height = 257;
        for band in &mut original.bands {
            band.data = (0..original.width * original.height).map(|x| x as f32).collect();
        }
        for orientation in [Orientation::Rotate90, Orientation::FlipHorizontal] {
            original.scan_orientation = Some(orientation);
            let probe = stop();
            let guard = progress::install(Some(probe.clone()));
            let (returned, _) = original.clone().placed_by_world_file(&wf, Crs::LonLat).unwrap_err();
            assert_eq!((returned.width, returned.height), (original.width, original.height));
            for (a, b) in returned.bands.iter().zip(&original.bands) {
                assert!(a.data == b.data);
            }
            assert_eq!(probe.checks.load(std::sync::atomic::Ordering::Relaxed), 2);
            drop(guard);
            let count = std::sync::Arc::new(Counted::default());
            let guard = progress::install(Some(count.clone()));
            assert!(returned.placed_by_world_file(&wf, Crs::LonLat).is_ok());
            // Check each batch both within cycles and while scanning visited positions.
            let batches = u64::from(original.width * original.height) / 8192;
            assert!(count.checks.load(std::sync::atomic::Ordering::Relaxed) >= 2 * batches);
            drop(guard);
            let _guard = progress::install(Some(stop()));
            assert!(matches!(original.clone().into_saved_scan([10., 0., 12., 1.], None), Err(DataError::Cancelled)));
        }
    }

    /// What `r` says of a GPS position it didn't use.
    fn gps_notes(r: &Raster) -> Vec<String> {
        r.lost.iter().filter(|n| n.loss.is_some_and(|l| l.spec().id == "dropped.photo-position")).map(|n| n.text.clone()).collect()
    }

    /// #3689: a geotagged JPEG read without coordinates says its GPS position wasn't used, from
    /// a path or from bytes; one a world file places, or with no position, says nothing.
    #[test]
    fn a_geotagged_jpeg_read_without_coordinates_says_its_gps_position_was_not_used() {
        let tagged = crate::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
        let said = gps_notes(&read_bytes("g.jpg", &tagged).unwrap());
        assert_eq!(said.len(), 1, "{said:?}");
        assert!(said[0].contains("(11.885126, 43.467157)"), "{said:?}");
        assert_eq!(gps_notes(&read_bytes_page("G.JPEG", &tagged, None, false).unwrap()).len(), 1);
        for (name, clean) in [
            ("none.jpg", encode(picture(16, 9, false), image::ImageFormat::Jpeg)),
            ("nofix.jpg", crate::photo::example(true, (0.0, "N"), (0.0, "E"))),
            ("none.png", encode(picture(7, 4, false), image::ImageFormat::Png)),
        ] {
            assert_eq!(gps_notes(&read_bytes(name, &clean).unwrap()), Vec::<String>::new(), "{name}");
        }

        let gone = Gone(std::env::temp_dir().join(format!("rustgis-3689-{}", std::process::id())));
        let dir = &gone.0;
        std::fs::create_dir_all(dir).unwrap();
        // The same photo with 192 KiB of other segments before its EXIF, read both ways.
        let mut late = tagged[..2].to_vec();
        for _ in 0..3 {
            late.extend([0xFF, 0xE2, 0xFF, 0xFF]);
            late.resize(late.len() + 0xFFFF - 2, 0);
        }
        late.extend(&tagged[2..]);
        std::fs::write(dir.join("late.jpg"), &late).unwrap();
        assert_eq!(gps_notes(&read_bytes("late.jpg", &late).unwrap()).len(), 1);
        assert_eq!(gps_notes(&read_path(&dir.join("late.jpg")).unwrap()).len(), 1);
        let path = dir.join("g.jpg");
        std::fs::write(&path, &tagged).unwrap();
        let alone = gps_notes(&read_path(&path).unwrap());
        std::fs::write(dir.join("g.jgw"), "0.001\n0\n0\n-0.001\n11.8\n43.5\n").unwrap();
        std::fs::write(dir.join("g.prj"), wkt::to_wkt(Crs::LonLat).unwrap()).unwrap();
        let placed = read_path(&path).unwrap();
        let scan = read_path_unplaced(&path, None, None).unwrap();
        assert_eq!(alone.len(), 1, "{alone:?}");
        assert!(placed.georeferenced);
        assert_eq!(gps_notes(&placed), Vec::<String>::new());
        assert_eq!(gps_notes(&scan).len(), 1);
        let later = apply_world_file(&path, scan).unwrap();
        assert!(later.georeferenced);
        assert_eq!(gps_notes(&later), gps_notes(&placed));
    }

    /// A JPEG's GPS notice comes from the EXIF its decoder found, however far into the headers it
    /// is, from a path or from bytes.
    #[test]
    fn a_jpeg_with_a_far_exif_still_says_its_gps_position_was_not_used() {
        let gone = Gone(std::env::temp_dir().join(format!("rustgis-far-exif-{}", std::process::id())));
        std::fs::create_dir_all(&gone.0).unwrap();
        let tagged = crate::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
        let after = |lead: Vec<u8>| [&tagged[..2], &lead, &tagged[2..]].concat();
        let said: Vec<_> = [
            // Fill bytes before the EXIF marker, past 16 MiB.
            ("fill.jpg", after(vec![0xFF; 17 << 20])),
            // More small segments before the EXIF than a header walk looks at.
            ("segments.jpg", after([0xFF, 0xE2, 0x00, 0x04, 0, 0].repeat(300))),
            // A JPEG whatever its name says.
            ("named.png", tagged.clone()),
        ]
        .into_iter()
        .map(|(name, bytes)| {
            let path = gone.0.join(name);
            std::fs::write(&path, &bytes).unwrap();
            let from_bytes = gps_notes(&read_bytes(name, &bytes).unwrap()).len();
            (name, from_bytes, gps_notes(&read_path(&path).unwrap()).len())
        })
        .collect();
        assert_eq!(said, [("fill.jpg", 1, 1), ("segments.jpg", 1, 1), ("named.png", 1, 1)]);
    }

    /// #4857: a JPEG read without coordinates says when its GPS position can't be read (out of range), from a path or
    /// from bytes, and says nothing of one with no GPS, a no-fix 0, 0, or no EXIF.
    #[test]
    fn a_jpeg_whose_gps_position_cannot_be_read_says_so() {
        let gone = Gone(std::env::temp_dir().join(format!("rustgis-unreadable-gps-{}", std::process::id())));
        std::fs::create_dir_all(&gone.0).unwrap();
        let tagged = crate::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
        let notes = |name: &str, bytes: &[u8]| {
            let path = gone.0.join(name);
            std::fs::write(&path, bytes).unwrap();
            let (a, b) = (gps_notes(&read_bytes(name, bytes).unwrap()), gps_notes(&read_path(&path).unwrap()));
            assert_eq!(a, b, "{name}");
            a
        };
        for (name, bytes) in [
            ("latitude.jpg", crate::photo::example(true, (95.0, "N"), (11.885_126, "E"))),
            ("longitude.jpg", crate::photo::example(false, (43.467_157, "N"), (200.0, "W"))),
        ] {
            let said = notes(name, &bytes);
            assert_eq!(said.len(), 1, "{name}: {said:?}");
            assert!(said[0].contains("could not be read"), "{name}: {said:?}");
        }
        for (name, bytes) in [
            ("nofix.jpg", crate::photo::example(true, (0.0, "N"), (0.0, "E"))),
            ("none.jpg", encode(picture(16, 9, false), image::ImageFormat::Jpeg)),
        ] {
            assert_eq!(notes(name, &bytes), Vec::<String>::new(), "{name}");
        }
        // A readable one is said as before, not as unreadable.
        let said = notes("tagged.jpg", &tagged);
        assert!(
            said.len() == 1 && said[0].contains("wasn't used to place it: a picture") && !said[0].contains("could not be read"),
            "{said:?}"
        );
    }

    /// A JPEG whose EXIF block is damaged still opens: the decoder hands the block over unread. One that
    /// isn't a TIFF at all, or points at a GPS block it can't follow, says its position could not be
    /// read (#4857); one whose directories lie past the block says it too.
    #[test]
    fn a_jpeg_with_a_damaged_exif_still_opens() {
        let clean = encode(picture(16, 9, false), image::ImageFormat::Jpeg);
        let tagged = crate::photo::example(true, (43.467_157, "N"), (11.885_126, "E"));
        let at = tagged.windows(6).position(|w| w == b"Exif\0\0").unwrap() + 6;
        // A GPS pointer (tag 0x8825) of a type that isn't an offset.
        let bad_pointer = b"II*\0\x08\0\0\0\x01\0\x25\x88\x03\0\x01\0\0\0\0\0\0\0";
        for (name, block, said) in [
            ("junk", &b"not a TIFF at all"[..], 1),
            ("far-directory", &b"II*\0\xFF\xFF\xFF\x7F"[..], 1),
            ("cut", &tagged[at..at + 12], 1),
            ("pointer", &bad_pointer[..], 1),
        ] {
            let len = u16::try_from(block.len() + 8).unwrap().to_be_bytes();
            let jpeg = [&clean[..2], &[0xFF, 0xE1], &len, b"Exif\0\0", block, &clean[2..]].concat();
            let r = read_bytes("d.jpg", &jpeg).unwrap();
            assert_eq!((r.width, r.height), (16, 9), "{name}");
            assert_eq!(gps_notes(&r).len(), said, "{name}");
        }
    }

    #[test]
    fn a_scan_is_placed_over_a_box_and_stays_a_scan() {
        let mut r = read_bytes("a.png", &encode(picture(20, 10, false), image::ImageFormat::Png)).unwrap();
        r.place([10.0, 40.0, 12.0, 41.0]).unwrap();
        assert!(!r.georeferenced);
        let e = r.extent();
        assert!((e.min_x - 10.0).abs() < 1e-9 && (e.max_y - 41.0).abs() < 1e-9);
        assert!(r.place([1.0, 1.0, 0.0, 2.0]).is_err() && r.place([0.0, f64::NAN, 1.0, 2.0]).is_err());
        let placed = from_image("o", &encode(picture(4, 4, true), image::ImageFormat::Png), [0.0, 0.0, 1.0, 1.0], 0.0).unwrap();
        assert!(placed.georeferenced);
        assert_eq!(placed.color, ColorHint::Rgb { alpha: true });
        for (band, expected) in placed.bands.iter().zip([3.0, 2.0, 7.0, 200.0]) {
            assert_eq!(band.data.len(), 16);
            assert_eq!(band.data.get(11).copied(), Some(expected));
        }
    }

    #[test]
    fn a_scan_has_no_coordinates_to_write() {
        let mut r = read_bytes("a.png", &encode(picture(8, 4, false), image::ImageFormat::Png)).unwrap();
        let e = geotiff::write(&r, 0).unwrap_err().to_string();
        assert!(e.contains("georeference it first"), "{e}");
        r.place([10.0, 40.0, 12.0, 41.0]).unwrap();
        assert!(geotiff::write(&r, 0).is_err());
        // A GeoTIFF forced to be a scan loses its coordinates; one that has them still writes.
        let g = read_bytes("g.tif", &geotiff::tests_support::strip_tiff()).unwrap();
        assert!(geotiff::write(&g, 0).is_ok());
        let s = g.into_scan().unwrap();
        assert!(!s.georeferenced && s.require_coordinates().is_err() && geotiff::write(&s, 0).is_err());
    }

    #[test]
    fn a_large_scan_is_read_at_every_other_pixel() {
        let png = encode(picture(40, 30, false), image::ImageFormat::Png);
        let r = read_scan_limited("big", Cursor::new(&png), 900).unwrap();
        assert_scan(&r, (20, 15), 3, ColorHint::Rgb { alpha: false });
        assert_eq!(r.overview, Some((40, 30)));
        // Past the decoded-size allowance it is refused rather than allocated, in RustGIS's words.
        let e = read_scan_limited("big", Cursor::new(&png), 100).unwrap_err().to_string();
        assert!(e.contains("save it as a TIFF"), "{e}");
        // A file larger than the allowance is refused before it is read (whatever its extension).
        let jpeg = encode(picture(40, 30, false), image::ImageFormat::Jpeg);
        let e = read_scan_limited("x.png", Cursor::new(&jpeg), jpeg.len() / 8).unwrap_err().to_string();
        assert!(e.contains("save it as a TIFF"), "{e}");
        assert!(read_scan_limited("x.png", Cursor::new(&jpeg), 900).is_ok());
    }

    #[test]
    fn damaged_scans_are_errors() {
        let files = [
            ("a.tif", tiff(&[])),
            ("a.png", encode(picture(30, 20, true), image::ImageFormat::Png)),
            ("a.jpg", encode(picture(30, 20, false), image::ImageFormat::Jpeg)),
        ];
        for (name, bytes) in files {
            for cut in [0, 1, 8, bytes.len() / 2, bytes.len() - 1] {
                // Whatever a cut leaves is read or refused, never a panic.
                let _ = read_bytes(name, bytes.get(..cut).unwrap_or_default());
            }
            assert!(read_bytes(name, bytes.get(..bytes.len() / 3).unwrap_or_default()).is_err(), "{name}");
            assert!(read_bytes(name, &[0xAB; 64]).is_err(), "{name}");
            assert!(read_bytes(name, b"").is_err(), "{name}");
        }
        // A header claiming a huge picture, with no pixels behind it (and a CRC that checks out,
        // so only the size limit refuses it).
        let mut png = encode(picture(2, 2, true), image::ImageFormat::Png);
        if let Some(ihdr) = png.get_mut(16..24) {
            ihdr.copy_from_slice(&[0, 0, 0xEA, 0x60, 0, 0, 0xEA, 0x60]);
        }
        let crc = png.get(12..29).unwrap_or_default().iter().fold(!0u32, |mut c, b| {
            c ^= u32::from(*b);
            for _ in 0..8 {
                c = if c & 1 == 1 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            c
        });
        if let Some(at) = png.get_mut(29..33) {
            at.copy_from_slice(&(!crc).to_be_bytes());
        }
        let message = read_bytes("huge.png", &png).unwrap_err().to_string();
        assert!(message.contains("save it as a TIFF"), "{message}");
    }

    /// A band large enough to scale on several threads comes out as on one, to the bit, with the
    /// same counts.
    #[test]
    fn scaling_on_threads_is_scaling_on_one() {
        let s = pam::Scaling { scale: 0.01, offset: -273.15 };
        let data: Vec<f32> = (0..PARALLEL_VALUES * 3).map(|i| (i % 70_000) as f32 - 35_000.0).collect();
        let mut threaded = data.clone();
        let counts = scale_values(&mut threaded, s, true, Some(-35_000.0));
        let (mut rounded, mut one) = (0u64, data.clone());
        for v in one.iter_mut().filter(|v| **v != -35_000.0) {
            let (f, held) = s.apply(*v, true);
            rounded += u64::from(!held);
            *v = f;
        }
        assert_eq!(counts, ScaleCounts { rounded, ..ScaleCounts::default() });
        assert!(threaded.iter().zip(&one).all(|(a, b)| a.to_bits() == b.to_bits()));
    }
    #[test]
    fn scan_exif_file_size_swaps_axes_for_quarter_turns() {
        for tag in 1..=4 {
            assert_eq!(ScanExif { orientation: tag, reduction: None }.file_size(20, 40), (20, 40), "EXIF {tag}");
        }
        for tag in 5..=8 {
            assert_eq!(ScanExif { orientation: tag, reduction: None }.file_size(20, 40), (40, 20), "EXIF {tag}");
        }
    }
}

/// Reads every raster in `$RUSTGIS_SAMPLE_RASTERS` (sample files from
/// <https://source.coop/giswqs/opengeos>): `cargo test -p rustgis-data -- --ignored samples`.
#[cfg(test)]
#[test]
#[ignore = "needs external raster samples in RUSTGIS_SAMPLE_RASTERS"]
fn samples() {
    let Ok(dir) = std::env::var("RUSTGIS_SAMPLE_RASTERS") else { return };
    let mut paths: Vec<_> =
        std::fs::read_dir(dir).unwrap().filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| is_raster_name(&p.to_string_lossy())).collect();
    paths.sort();
    assert!(!paths.is_empty());
    for p in paths {
        let t = std::time::Instant::now();
        let r = match read_path(&p) {
            Ok(r) => r,
            Err(e) => {
                println!("FAILED {}: {e}", p.display());
                continue;
            }
        };
        let s = &r.bands[0].stats;
        println!(
            "{}: {}×{}×{} {} {} {:?} nodata={:?} band1 [{}, {}] categories={:?} extent={:?} in {:?}",
            r.name,
            r.width,
            r.height,
            r.band_count(),
            r.data_type,
            r.crs.label(),
            r.color,
            r.nodata,
            s.min,
            s.max,
            s.categories.as_ref().map(Vec::len),
            r.extent(),
            t.elapsed()
        );
    }
}
