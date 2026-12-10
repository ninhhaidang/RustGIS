//! Cloud-optimised GeoTIFFs read in place: the layout of a tiled GeoTIFF (its images, their tile
//! grids and where each tile is) from the bytes read so far, and one tile at a time decoded from
//! its own bytes. A GeoTIFF in strips is laid out the same way, each strip a tile as wide as the
//! image ([`Layout::strips`]). Nothing here fetches: [`Sparse`] holds the byte ranges the caller
//! has read, and a read past them says which range is needed next (the tile cache fetches it, by
//! HTTP range).
//!
//! Files are hostile input: image counts, tile counts and sizes are bounded, and a tile is decoded
//! with the same limits as a whole GeoTIFF.

use std::collections::BTreeMap;
use std::io::{Read, Seek, SeekFrom};
use std::sync::{Arc, Mutex};

use tiff::ColorType;
use tiff::decoder::{Decoder, DecodingResult, Limits};
use tiff::tags::Tag;

use super::{ColorHint, Crs, GeoTransform};
use crate::{DataError, Result};

mod cached;
pub use cached::CachedTile;

#[cfg(not(target_arch = "wasm32"))]
mod hold;
#[cfg(not(target_arch = "wasm32"))]
pub use hold::{HeldLevel, hold_local_level};

/// The most images (the full one and its overviews) looked at.
const MAX_LEVELS: usize = 32;
/// Most images passed over while looking for overviews.
const MAX_SKIPPED: usize = 64;
/// The most tiles an image may have.
const MAX_TILES: usize = 4 << 20;
/// How many tiles all the levels hold together (their offsets and lengths are kept, 16 bytes a
/// tile): about 128 MB at most.
const MAX_TOTAL_TILES: usize = 8 << 20;
/// The largest tile, in bytes once read: each value as the `f32` it is kept as, a 64-bit one as
/// the 8 bytes it is decoded to before that.
pub(crate) const MAX_TILE_BYTES: usize = 32 << 20;
/// The most bytes held from a file's header (its IFDs and their tag arrays).
pub const MAX_HEADER: u64 = 32 << 20;

/// Byte ranges read from a file, as a reader: a read outside them fails and says what to read.
#[derive(Clone, Default)]
pub struct Sparse {
    chunks: Arc<BTreeMap<u64, Arc<Vec<u8>>>>,
    pos: u64,
    /// The first range a read needed and didn't have.
    missing: Arc<Mutex<Option<(u64, u64)>>>,
    /// The file's length, when known: reads past it find its end, not a gap.
    len: Option<u64>,
}

/// What a container of a file's parts ([`Sparse::container`]) starts with.
const CONTAINER_MAGIC: &[u8; 16] = b"RustGIS parts 1\n";
/// The most parts a container may hold.
const MAX_PARTS: u64 = 1 << 20;

impl Sparse {
    /// The bytes read so far, starting at `at`.
    pub fn with(mut self, at: u64, bytes: Vec<u8>) -> Sparse {
        Arc::make_mut(&mut self.chunks).insert(at, Arc::new(bytes));
        self
    }

    /// The same bytes, of a file `len` bytes long.
    pub fn with_len(mut self, len: u64) -> Sparse {
        self.len = Some(len);
        self
    }

    /// Whether the file's length is known ([`Sparse::with_len`]).
    pub fn len_known(&self) -> bool {
        self.len.is_some()
    }

    /// Where the next part held after `at` starts, if any.
    pub fn next_start(&self, at: u64) -> Option<u64> {
        self.chunks.range(at.saturating_add(1)..).next().map(|(a, _)| *a)
    }

    /// The parts held, as one file: the file's length, then each part's start, length and bytes
    /// (read by [`Sparse::from_container`]). A browser keeps the parts of a large GeoTIFF it read
    /// so, as a raster layer's file and in a saved project, rather than the whole file.
    pub fn container(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(32 + self.chunks.values().map(|c| c.len() + 16).sum::<usize>());
        out.extend_from_slice(CONTAINER_MAGIC);
        out.extend_from_slice(&self.len.unwrap_or(u64::MAX).to_le_bytes());
        out.extend_from_slice(&(self.chunks.len() as u64).to_le_bytes());
        for (at, c) in self.chunks.iter() {
            out.extend_from_slice(&at.to_le_bytes());
            out.extend_from_slice(&(c.len() as u64).to_le_bytes());
            out.extend_from_slice(c);
        }
        out
    }

    /// Whether `bytes` are a container of a file's parts.
    pub fn is_container(bytes: &[u8]) -> bool {
        bytes.starts_with(CONTAINER_MAGIC)
    }

    /// The parts a container holds; `None` for anything else or a damaged one.
    pub fn from_container(bytes: &[u8]) -> Option<Sparse> {
        fn u64_(rest: &mut &[u8]) -> Option<u64> {
            let (head, tail) = rest.split_first_chunk::<8>()?;
            *rest = tail;
            Some(u64::from_le_bytes(*head))
        }
        let mut rest = bytes.strip_prefix(CONTAINER_MAGIC.as_slice())?;
        let len = u64_(&mut rest)?;
        let n = u64_(&mut rest)?;
        if n > MAX_PARTS {
            return None;
        }
        let mut s = Sparse::default();
        if len != u64::MAX {
            s.len = Some(len);
        }
        for _ in 0..n {
            let (at, size) = (u64_(&mut rest)?, u64_(&mut rest)?);
            // A part past the file's end (or the largest offset) is a damaged container.
            let end = at.checked_add(size)?;
            if s.len.is_some_and(|len| end > len) {
                return None;
            }
            let size = usize::try_from(size).ok()?;
            if size > rest.len() {
                return None;
            }
            let (part, tail) = rest.split_at(size);
            rest = tail;
            s = s.with(at, part.to_vec());
        }
        rest.is_empty().then_some(s)
    }

    /// How many bytes it holds.
    pub fn held(&self) -> u64 {
        self.chunks.values().map(|c| c.len() as u64).sum()
    }

    /// A reader of the same bytes from the start, with its own record of what was missing.
    pub(crate) fn reader(&self) -> Sparse {
        Sparse { chunks: self.chunks.clone(), pos: 0, missing: Arc::new(Mutex::new(None)), len: self.len }
    }

    pub(crate) fn missing(&self) -> Option<(u64, u64)> {
        *self.missing.lock().unwrap_or_else(|e| e.into_inner())
    }
}

impl Read for Sparse {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() || self.len.is_some_and(|len| self.pos >= len) {
            return Ok(0);
        }
        // The part holding `pos`: the last one starting at or before it, or an earlier one reaching
        // past it (a small file's header read whole holds an IFD written after the chunk read).
        let hit = self.chunks.range(..=self.pos).rev().find_map(|(at, c)| {
            let off = usize::try_from(self.pos - at).ok()?;
            c.get(off..).filter(|s| !s.is_empty())
        });
        match hit {
            Some(src) => {
                // Never past the file's end, whatever a part holds.
                let left = self.len.map_or(usize::MAX, |len| usize::try_from(len - self.pos).unwrap_or(usize::MAX));
                let n = src.len().min(buf.len()).min(left);
                buf[..n].copy_from_slice(&src[..n]);
                self.pos = self.pos.saturating_add(n as u64);
                Ok(n)
            }
            None => {
                let mut m = self.missing.lock().unwrap_or_else(|e| e.into_inner());
                if m.is_none() {
                    let end = self.pos.saturating_add(buf.len() as u64);
                    *m = Some((self.pos, self.len.map_or(end, |len| end.min(len))));
                }
                Err(std::io::Error::other("rustgis: bytes not read yet"))
            }
        }
    }
}

impl Seek for Sparse {
    fn seek(&mut self, to: SeekFrom) -> std::io::Result<u64> {
        self.pos = match to {
            SeekFrom::Start(p) => p,
            SeekFrom::Current(d) => self.pos.checked_add_signed(d).ok_or_else(|| std::io::Error::other("seek before the start"))?,
            // The file's length isn't known: the end of what was read stands for it.
            SeekFrom::End(d) => {
                let end = self
                    .len
                    .unwrap_or_else(|| self.chunks.iter().next_back().map(|(at, c)| at.saturating_add(c.len() as u64)).unwrap_or(0));
                end.checked_add_signed(d).ok_or_else(|| std::io::Error::other("seek before the start"))?
            }
        };
        Ok(self.pos)
    }
}

/// One image of the file: the full one or an overview.
#[derive(Clone, Debug, PartialEq)]
pub struct Level {
    /// Its place in the file's chain of images.
    pub ifd: usize,
    pub width: u32,
    pub height: u32,
    pub tile_width: u32,
    pub tile_height: u32,
    /// Bytes per decoded stored sample, including a possible validity flag.
    pub native_sample_bytes: usize,
    /// Where each tile is, and how many bytes it has (row by row).
    pub offsets: Vec<u64>,
    pub counts: Vec<u64>,
}

impl Level {
    pub fn across(&self) -> u32 {
        self.width.div_ceil(self.tile_width.max(1))
    }
    pub fn down(&self) -> u32 {
        self.height.div_ceil(self.tile_height.max(1))
    }
    /// How many tiles one band plane (or the whole image, bands together) has.
    pub fn tiles(&self) -> u32 {
        self.across().saturating_mul(self.down())
    }
}

/// What a tiled GeoTIFF holds and where.
#[derive(Clone, Debug)]
pub struct Layout {
    /// The full image first, then its overviews from finest to coarsest.
    pub levels: Vec<Level>,
    /// The scan reached the end of the IFD chain. The retained levels alone cannot show this:
    /// a scan cut short can leave later images or transparency masks unseen.
    pub scan_complete: bool,
    /// The scan saw overview candidates it could not keep, with incompatible samples or a
    /// duplicate size. Unrelated metadata notices do not say whether any overviews exist.
    pub discarded_overviews: bool,
    pub crs: Crs,
    /// The full image's georeferencing.
    pub transform: GeoTransform,
    pub nodata: Option<f64>,
    /// The no-data value as the file writes it, whose samples aren't counted as rounded.
    pub(crate) nodata_exact: Option<super::Exact>,
    sidecar: Option<Arc<super::pam::Pam>>,
    // A metadata precedence notice, independent of the header losses that can block admission.
    /// Overrides are reported on the resulting raster, including when it can be read in place.
    pam_override: Option<crate::loss::Note>,
    /// A sidecar role disagrees with the TIFF layout. Its pixels can still be read as stored.
    pub pam_colour_loss: Option<crate::loss::Note>,
    pub bands: usize,
    pub color: ColorHint,
    pub data_type: &'static str,
    /// The bands are stored apart (planar configuration 2): each tile's bands are chunks of their
    /// own, band `b` of tile `i` at chunk `b × tiles + i`, so a band is read without the others.
    pub planar: bool,
    /// The colour table of a palette image (its pixels are indexes): kept apart from `color`,
    /// which says how its tiles are drawn (grey), for a window read as a raster (#1204).
    pub palette: Option<Vec<[u8; 4]>>,
    /// What GDAL's metadata tag (`GDAL_METADATA`, 42112) says about the bands: their names, and
    /// the class names of a categorical file.
    pub described: Option<super::pam::Pam>,
    /// What the header holds but isn't read: a colour table or GDAL metadata that doesn't decode,
    /// a colour table too short for its pixels. One line each, for a window to say (AGENTS.md,
    /// Never silent); drawing in place shows the file grey without them, as before.
    pub lost: crate::loss::Notes,
    /// The file says 0 is white, as [`super::Raster::white_is_zero`].
    pub white_is_zero: bool,
    /// The bits a sample holds, when fewer than 8, as [`super::Raster::sample_bits`].
    pub sample_bits: Option<u8>,
    /// Who holds the rights to the picture (its Copyright tag), as [`super::Raster::copyright`].
    pub copyright: Option<String>,
    /// The file is in strips, not tiles (#2592): each level's tiles are its strips, as wide as the
    /// image and `RowsPerStrip` rows tall. A window is read from them in place; the map draws such
    /// a file from it read whole, as before.
    pub strips: bool,
}

impl Layout {
    /// Applies band metadata from the captured header and sidecar, with the same precedence
    /// as a whole-file read. The caller has already built the raster in the layout's pixel grid.
    pub fn apply_band_metadata(&self, raster: &mut super::Raster) {
        if let Some(described) = &self.described {
            raster.apply_pam(described, super::pam::GDAL_METADATA);
        }
        if let Some(sidecar) = &self.sidecar {
            raster.apply_tiff_pam(sidecar);
        }
    }

    /// Whether opening a window can expose band metadata omitted by the tile layer.
    pub fn has_tile_band_metadata(&self) -> bool {
        let alpha = self.color.alpha(self.bands).map(|(index, _)| index + 1);
        let palette = matches!(self.color, ColorHint::Palette(_));
        self.described.iter().chain(self.sidecar.as_deref()).any(|pam| {
            pam.bands.iter().any(|b| {
                (1..=self.bands).contains(&b.band)
                    && (b.description.is_some()
                        || !b.categories.is_empty()
                        || b.wavelength.is_some()
                        || (b.rgb_channel().is_some() && b.accepts_colour(&self.color, palette, alpha)))
            })
        })
    }

    /// The header notice explaining an incomplete directory scan.
    pub fn scan_stop_reason(&self) -> Option<&str> {
        self.lost.texts().find(|text| text.starts_with("the scan for overviews stopped"))
    }

    /// A level's georeferencing: the full image's, with pixels as much larger as the level is
    /// smaller.
    pub fn transform_of(&self, level: &Level) -> GeoTransform {
        let full = self.levels.first();
        let (fw, fh) = full.map(|l| (l.width, l.height)).unwrap_or((level.width, level.height));
        GeoTransform {
            pixel_width: self.transform.pixel_width * f64::from(fw) / f64::from(level.width.max(1)),
            pixel_height: self.transform.pixel_height * f64::from(fh) / f64::from(level.height.max(1)),
            ..self.transform
        }
    }

    /// What a tile or strip the file leaves out holds (a sparse file's: no offset, no bytes): its
    /// no-data value, as decoded (NaN), or 0 where it gives none. GDAL writes a sparse file without
    /// the blocks whose cells are all that value, and reads them back as it.
    pub fn absent_value(&self) -> f32 {
        if self.nodata.is_some() { f32::NAN } else { 0.0 }
    }

    /// How many bands one chunk (a tile's bytes) holds: one when they are stored apart.
    pub fn chunk_bands(&self) -> usize {
        if self.planar { 1 } else { self.bands.max(1) }
    }

    /// The chunk holding band `band` (0-based) of tile `tile` of a level, and that band's place in
    /// it; `None` past the bands or tiles.
    pub fn chunk(&self, level: &Level, tile: u32, band: usize) -> Option<(u32, usize)> {
        if band >= self.bands.max(1) || tile >= level.tiles() {
            return None;
        }
        if self.planar {
            let b = u32::try_from(band).ok()?;
            Some((b.checked_mul(level.tiles())?.checked_add(tile)?, 0))
        } else {
            Some((tile, band))
        }
    }
}

/// Applies the layout's overview metadata without changing the held pixels or their statistics.
pub fn describe_overview(raster: &mut super::Raster, source: &str, layout: &Layout, level: usize, rounded: Vec<u64>) {
    if rounded.iter().any(|n| *n > 0) {
        raster.rounded = rounded;
    }
    if let Some(full) = layout.levels.first().filter(|_| level > 0) {
        raster.overview = Some((full.width, full.height));
    }
    if let Some(table) = &layout.palette {
        raster.color = ColorHint::Palette(table.clone());
    }
    raster.lost = layout.lost.clone();
    raster.lost.extend(layout.pam_override.clone());
    raster.white_is_zero = layout.white_is_zero;
    raster.sample_bits = layout.sample_bits;
    raster.copyright.clone_from(&layout.copyright);
    layout.apply_band_metadata(raster);
    raster.source = Some(source.to_string());
}

/// What reading the layout came to.
#[derive(Debug)]
pub enum Parse {
    Done(Box<Layout>),
    /// These bytes (first, end) must be read first.
    Need(u64, u64),
    /// Not a GeoTIFF RustGIS can read a tile at a time (a rotated image, strips too large…): read
    /// it whole instead.
    NotTiled(String),
}

fn err(e: impl std::fmt::Display) -> DataError {
    DataError::Format(format!("GeoTIFF: {e}"))
}

fn limits() -> Limits {
    let mut l = Limits::default();
    l.decoding_buffer_size = MAX_TILE_BYTES;
    l.intermediate_buffer_size = 64 << 20;
    l.ifd_value_size = 16 << 20;
    l
}

/// Whether `bytes` start a TIFF (classic or BigTIFF).
pub fn is_tiff(bytes: &[u8]) -> bool {
    matches!(bytes.get(..4), Some([b'I', b'I', 42 | 43, 0] | [b'M', b'M', 0, 42 | 43]))
}

/// The bytes a tile of `tw × th` pixels and `per_chunk` bands takes once read (see
/// [`MAX_TILE_BYTES`]).
fn tile_bytes(tw: u32, th: u32, per_chunk: usize, bits: u16) -> u64 {
    let width = if bits > 32 { 8 } else { 4 };
    u64::from(tw).saturating_mul(u64::from(th)).saturating_mul(per_chunk as u64).saturating_mul(width)
}

/// Takes a level's `n` tiles from what all the levels may hold together.
fn take_tiles(allowance: &mut usize, n: usize) -> Result<()> {
    if n > MAX_TILES || n > *allowance {
        return Err(err(format!("{n} tiles is too many")));
    }
    *allowance -= n;
    Ok(())
}

/// The layout of a tiled GeoTIFF, or of one in strips, from the bytes read so far.
pub fn layout(bytes: &Sparse) -> Result<Parse> {
    layout_with_pam(bytes, None)
}

/// Parse using the adjacent metadata captured before the layout reader starts.
pub fn layout_with_pam(bytes: &Sparse, pam: Option<&super::pam::Pam>) -> Result<Parse> {
    layout_with_shared_pam(bytes, pam.cloned().map(Arc::new).as_ref())
}

/// Parse while sharing the adjacent metadata with the local TIFF's retained snapshot.
pub fn layout_with_shared_pam(bytes: &Sparse, pam: Option<&Arc<super::pam::Pam>>) -> Result<Parse> {
    let r = bytes.reader();
    let watch = r.clone();
    match read_layout(r, pam) {
        Ok(p) => Ok(p),
        Err(e) => match watch.missing() {
            Some((a, b)) => Ok(Parse::Need(a, b)),
            None => Err(e),
        },
    }
}

/// Read the full image header without fetching its pixels, retaining the file metadata that
/// whole-file and windowed reads need to choose the same default appearance.
fn read_layout(r: Sparse, sidecar: Option<&Arc<super::pam::Pam>>) -> Result<Parse> {
    let pam = sidecar.map(Arc::as_ref);
    // The same bytes, to tell a tag not read yet from one that is broken.
    let seen = r.clone();
    let rd = super::geotiff::reader(r).map_err(err)?;
    // A palette image says so (PhotometricInterpretation 3, shown to the decoder as grey): only
    // then is a colour table read, as the whole-file read does; a grey image's stray one isn't.
    // The full image's word, which the window and the drawing read.
    let palette_image = rd.first_is_palette();
    // An RGB image with more bands (shown to the decoder as grey, see `Unpaletted`): every band,
    // the first three red, green and blue.
    let wide_rgb = rd.first_is_wide_rgb();
    let white_is_zero = rd.first_white_is_zero();
    let mut dec = Decoder::new(rd).map_err(err)?.with_limits(limits());
    if let Some(detail) = pam.and_then(|pam| pam.lost.texts().next()) {
        return Err(err(format!("its .aux.xml sidecar: {detail}")));
    }
    let Some(geo) = super::geotiff::cog_geo(&mut dec, pam)? else {
        return Ok(Parse::NotTiled("a rotated image, or one without coordinates, is read whole".into()));
    };
    let ct = dec.colortype().map_err(err)?;
    let (bands, color) = match ct {
        ColorType::Gray(_) => (1, ColorHint::Gray),
        ColorType::GrayA(_) => (2, ColorHint::GrayAlpha),
        ColorType::RGB(_) => (3, ColorHint::Rgb { alpha: false }),
        // A chunk's three bands are turned into colours together, so they are read together.
        ColorType::YCbCr(_)
            if super::geotiff::is_ycbcr_jpeg(&mut dec)
                && dec.find_tag_unsigned::<u16>(Tag::PlanarConfiguration).ok().flatten() != Some(2) =>
        {
            (3, ColorHint::Rgb { alpha: false })
        }
        ColorType::RGBA(_) => (4, ColorHint::Rgb { alpha: true }),
        ColorType::Multiband { num_samples, .. } if wide_rgb && num_samples >= 3 => {
            (num_samples as usize, ColorHint::Rgb { alpha: super::geotiff::extra_alpha(&mut dec) })
        }
        ColorType::Multiband { num_samples, .. } => {
            let color = super::geotiff::multiband_color(&mut dec, num_samples);
            (num_samples.max(1) as usize, color)
        }
        other => return Ok(Parse::NotTiled(format!("{other:?} images are read whole"))),
    };
    // Bands stored apart: each band of a tile is a chunk of its own.
    let planar = dec.find_tag_unsigned::<u16>(Tag::PlanarConfiguration).ok().flatten() == Some(2) && bands > 1;
    let (planes, per_chunk) = if planar { (bands, 1) } else { (1, bands) };
    // A missing BitsPerSample is 1, the TIFF default, as the decoder reads it.
    let bits = dec.find_tag_unsigned_vec::<u16>(Tag::BitsPerSample).ok().flatten().and_then(|v| v.first().copied()).unwrap_or(1);
    // One value a band (the first stands for all).
    let format = dec.find_tag_unsigned_vec::<u16>(Tag::SampleFormat).ok().flatten().and_then(|v| v.first().copied()).unwrap_or(1);
    let data_type = match (format, bits) {
        (3, 64) => "Float64",
        (3, _) => "Float32",
        (2, ..=8) => "Int8",
        (2, ..=16) => "Int16",
        (2, _) => "Int32",
        (_, ..=8) => "UInt8",
        (_, ..=16) => "UInt16",
        _ => "UInt32",
    };
    // The full image's colour table and GDAL metadata. A tag whose bytes aren't read yet asks
    // for them (the error goes up as a `Need`); one that doesn't decode is left out, and said.
    let tag = |dec: &mut Decoder<_>, t: Tag| match dec.find_tag(t) {
        Ok(v) => Ok(Ok(v)),
        Err(_) if seen.missing().is_some() => Err(err("the header isn't read yet")),
        Err(e) => Ok(Err(e.to_string())),
    };
    // Another body's system is said, as when the file is read whole.
    let mut lost: crate::loss::Notes = super::planetary::note_of(geo.crs).into_iter().collect();
    // A datum assumed, and the file's copyright, as when it is read whole.
    if geo.assumed {
        lost.push(crate::loss::Note::loss(crate::loss::LossCode::AssumedCrs, super::geotiff::NO_EPSG_GEOGRAPHIC));
    }
    // Its bytes asked for when not read yet, as the other tags' are.
    let copyright = match super::geotiff::copyright_of(tag(&mut dec, Tag::Copyright)?) {
        Ok(c) => c,
        Err(said) => {
            lost.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedCopyright, said));
            None
        }
    };
    let palette = match color {
        ColorHint::Gray if palette_image => match tag(&mut dec, Tag::ColorMap)? {
            Ok(None) => {
                lost.push("it is a palette image with no colour table: drawn grey".to_string());
                None
            }
            Ok(Some(v)) => match v.into_u16_vec() {
                Ok(map) => {
                    let table = colour_table(&map, bits);
                    if table.is_none() {
                        lost.push(format!(
                            "its colour table has {} entries, short of the {} a palette of {bits}-bit pixels needs: it is left out",
                            map.len(),
                            3usize << bits.min(16)
                        ));
                    }
                    table
                }
                Err(e) => {
                    lost.push(format!("its colour table doesn't decode ({e}): it is left out"));
                    None
                }
            },
            Err(e) => {
                lost.push(format!("its colour table doesn't decode ({e}): it is left out"));
                None
            }
        },
        _ => None,
    };
    let pam_colour_loss = pam.and_then(|p| p.unapplied_colours(&color, palette.is_some(), bands, super::pam::SIDECAR));
    let described = match tag(&mut dec, Tag::Unknown(42112))? {
        Ok(None) => None,
        Ok(Some(v)) => match v.into_string() {
            Ok(t) => super::pam::parse_gdal_metadata(&t),
            Err(e) => {
                lost.push(format!("its GDAL metadata isn't text ({e}): band and class names and wavelengths are left out"));
                None
            }
        },
        Err(e) => {
            lost.push(format!("its GDAL metadata doesn't decode ({e}): band and class names and wavelengths are left out"));
            None
        }
    };
    let mut levels: Vec<Level> = Vec::new();
    let mut index = 0usize;
    let mut allowance = MAX_TOTAL_TILES;
    // Overviews left out for a sample count other than the full image's (its tag's, which a
    // JPEG YCbCr image's decoded bands may differ from), or another alpha role for the sample past
    // the colour ones (an RGBA overview of an RGBI image would show its NIR as alpha), and how many.
    let full_samples = dec.find_tag_unsigned::<u16>(Tag::SamplesPerPixel).ok().flatten().unwrap_or(1);
    let full_alpha = super::geotiff::extra_alpha(&mut dec);
    let mut mismatched: Vec<String> = Vec::new();
    let mut mismatched_count = 0usize;
    // Images no smaller than the full image in both width and height (not overviews), and how many.
    let mut other: Vec<String> = Vec::new();
    let mut other_count = 0usize;
    // Overviews as wide as one already kept (each size is one level), and how many.
    let mut same: Vec<String> = Vec::new();
    let mut same_count = 0usize;
    // Images passed over (not overviews, with another sample count, or at a size already kept).
    let mut skipped = 0usize;
    // Transparency masks passed over.
    let mut masks = 0usize;
    // The full image is in strips: so are the levels read after it.
    let mut strips = false;
    // A malformed optional tag can still leave a usable grid. Ask for missing
    // bytes before treating an unreadable tag as absent.
    let scan_tag = |read: tiff::TiffResult<Option<u32>>, unread: &mut usize| match read {
        Ok(value) => Ok(value),
        Err(e) if seen.missing().is_some() => Err(err(e)),
        Err(_) => {
            *unread += 1;
            Ok(None)
        }
    };
    let mut unread_subfile = 0;
    let mut unread_width = 0;
    let scan_complete = loop {
        let subfile = scan_tag(dec.find_tag_unsigned(Tag::NewSubfileType), &mut unread_subfile)?.unwrap_or(0);
        // Transparency masks are skipped (a tile is read without its mask's), said, and count
        // toward the scan's bound.
        if subfile & 4 != 0 {
            masks += 1;
            skipped += 1;
            if skipped >= MAX_SKIPPED && dec.more_images() {
                lost.push(crate::loss::Note::loss(
                    crate::loss::LossCode::DroppedOverLimit,
                    format!("the scan for overviews stopped after {skipped} skipped images: later images aren't read"),
                ));
                break false;
            }
        } else {
            let (w, h) = dec.dimensions().map_err(err)?;
            let tiled = scan_tag(dec.find_tag_unsigned(Tag::TileWidth), &mut unread_width)?;
            // A strip is a tile as wide as the image and `RowsPerStrip` rows tall (the whole image
            // without the tag). A file in strips has its overviews in strips; a tiled file's image in
            // strips ends the scan, as before.
            if levels.is_empty() {
                strips = tiled.is_none();
            }
            // Heights define the decoder's grid. Use the whole-image default for an absent
            // RowsPerStrip, and propagate a malformed height rather than guessing a grid.
            let (tw, th) = match tiled {
                Some(tw) if !strips => (tw, dec.get_tag_unsigned::<u32>(Tag::TileLength).map_err(err)?),
                None if strips => (w, dec.find_tag_unsigned::<u32>(Tag::RowsPerStrip).map_err(err)?.unwrap_or(h).min(h)),
                _ => {
                    lost.push(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedValue,
                        format!("the scan for overviews stopped at image {index}, which changes between tiles and strips: later images aren't read"),
                    ));
                    break false;
                }
            };
            // An overview is smaller than the full image in both width and height, whatever the file's
            // order: TIFF doesn't require the cloud-optimised largest-first order, and some
            // writers store the smallest first (#1908). A level decodes as the full image does,
            // with as many samples: an overview with another count (three of an RGBI image's four)
            // is left out, and said. Each size is one level, so an image as wide as one kept is
            // passed over too. All are said, and skipped before a tile size is checked or their
            // tiles count against the budget.
            let samples = dec.find_tag_unsigned::<u16>(Tag::SamplesPerPixel).ok().flatten().unwrap_or(1);
            let alpha = super::geotiff::extra_alpha(&mut dec);
            let passed = match levels.first().map(|l| (l.width, l.height)) {
                // The full image itself.
                None => false,
                Some((full_width, full_height)) if w >= full_width || h >= full_height => {
                    other_count += 1;
                    if other.len() < 5 {
                        other.push(format!("image {index} ({w} × {h})"));
                    }
                    true
                }
                Some(_) if samples != full_samples || alpha != full_alpha => {
                    mismatched_count += 1;
                    if mismatched.len() < 5 {
                        let role = if alpha == full_alpha {
                            ""
                        } else if alpha {
                            ", with alpha"
                        } else {
                            ", without alpha"
                        };
                        mismatched.push(format!("image {index} ({samples}{role})"));
                    }
                    true
                }
                Some(_) if levels.iter().skip(1).any(|l| l.width == w) => {
                    same_count += 1;
                    if same.len() < 5 {
                        same.push(format!("image {index} ({w} × {h})"));
                    }
                    true
                }
                Some(_) => false,
            };
            if passed {
                skipped += 1;
                if !dec.more_images() {
                    break true;
                }
                // The scan is bounded: past so many skipped images, the rest aren't read, and said.
                if skipped >= MAX_SKIPPED {
                    lost.push(crate::loss::Note::loss(
                        crate::loss::LossCode::DroppedOverLimit,
                        format!("the scan for overviews stopped after {skipped} skipped images: later images aren't read"),
                    ));
                    break false;
                }
                dec.next_image().map_err(err)?;
                index += 1;
                continue;
            }
            if tw == 0 || th == 0 {
                return Err(err(format!("tiles of {tw} × {th} pixels")));
            }
            let level_bits =
                dec.find_tag_unsigned_vec::<u16>(Tag::BitsPerSample).ok().flatten().and_then(|v| v.into_iter().max()).unwrap_or(bits);
            let bytes = tile_bytes(tw, th, per_chunk, level_bits);
            if bytes > MAX_TILE_BYTES as u64 {
                let (mib, max) = (bytes.div_ceil(1 << 20), MAX_TILE_BYTES >> 20);
                if strips {
                    return Ok(Parse::NotTiled(format!(
                        "strips of {th} rows take {mib} MiB each once read, more than the {max} MiB one may take: too large to read in place, so it is read whole"
                    )));
                }
                // Bands stored apart help only when one band's tile then fits.
                let apart = per_chunk > 1 && tile_bytes(tw, th, 1, level_bits) <= MAX_TILE_BYTES as u64;
                let of_bands = if per_chunk > 1 { format!(" of {per_chunk} interleaved bands") } else { String::new() };
                let fix = if apart {
                    "smaller tiles or its bands stored apart (GDAL's BLOCKSIZE or INTERLEAVE=BAND creation options)"
                } else {
                    "smaller tiles (GDAL's BLOCKSIZE creation option)"
                };
                return Err(err(format!(
                    "tiles of {tw} × {th} pixels{of_bands} take {mib} MiB each once read, more than the {max} MiB one tile may take: write the file with {fix}"
                )));
            }
            // Every band plane's tiles, when the bands are stored apart.
            let n = (w.div_ceil(tw) as usize).saturating_mul(h.div_ceil(th) as usize).saturating_mul(planes);
            take_tiles(&mut allowance, n)?;
            let (at, len) = if strips { (Tag::StripOffsets, Tag::StripByteCounts) } else { (Tag::TileOffsets, Tag::TileByteCounts) };
            let mut offsets = dec.find_tag_unsigned_vec::<u64>(at).map_err(err)?.unwrap_or_default();
            let mut counts = dec.find_tag_unsigned_vec::<u64>(len).map_err(err)?.unwrap_or_default();
            if offsets.len() < n || counts.len() < n {
                return Err(err("the tile index is shorter than the image"));
            }
            // Entries past the image's tiles aren't kept.
            offsets.truncate(n);
            counts.truncate(n);
            // LERC can retain a Boolean gap flag for each decoded sample.
            let mask_bytes = usize::from(super::lerc::is_lerc(&mut dec));
            let native_sample_bytes = usize::from(level_bits).div_ceil(8).next_power_of_two().clamp(1, 8) + mask_bytes;
            levels.push(Level { ifd: index, width: w, height: h, tile_width: tw, tile_height: th, native_sample_bytes, offsets, counts });
        }
        if !dec.more_images() {
            break true;
        }
        // Sorted below, so a file storing its overviews smallest first loses its finest: said.
        if levels.len() >= MAX_LEVELS {
            lost.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedOverLimit,
                format!("the scan for overviews stopped at {MAX_LEVELS} levels: later images aren't read"),
            ));
            break false;
        }
        dec.next_image().map_err(err)?;
        index += 1;
    };
    // The full image first, then the overviews finest to coarsest, whatever order the file stores
    // them in: the window and the tile layer read them so.
    if levels.len() > 1 {
        levels[1..].sort_by(|a, b| b.width.cmp(&a.width).then(b.height.cmp(&a.height)));
    }
    if other_count > 0 {
        let more = if other_count > other.len() { ", …" } else { "" };
        lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!(
                "{other_count} image(s) not smaller than the full image in both width and height are left out: {}{more}",
                other.join(", ")
            ),
        ));
    }
    if mismatched_count > 0 {
        let more = if mismatched_count > mismatched.len() { ", …" } else { "" };
        lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!(
                "{mismatched_count} overview(s) with samples per pixel or an alpha sample other than the full image's ({full_samples}{}) are left out: {}{more}",
                if full_alpha { ", with alpha" } else { "" },
                mismatched.join(", ")
            ),
        ));
    }
    if same_count > 0 {
        let more = if same_count > same.len() { ", …" } else { "" };
        lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!(
                "{same_count} overview(s) as wide as one already kept are left out, so each size is one level: {}{more}",
                same.join(", ")
            ),
        ));
    }
    if masks > 0 {
        lost.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedTransparencyMask,
            format!("{masks} transparency mask(s) aren't applied when tiles are read in place: masked pixels draw as stored"),
        ));
    }
    for (tag, count) in [("NewSubfileType", unread_subfile), ("TileWidth", unread_width)] {
        if count != 0 {
            lost.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!("the {tag} tag is unreadable in {count} of the TIFF image directories. Those values are treated as absent"),
            ));
        }
    }
    if levels.is_empty() {
        return Ok(Parse::NotTiled("no image".into()));
    }
    if let Some(pam) = pam
        && !geo.nodata.is_some_and(|value| value.wide().is_finite())
    {
        let given = pam.nodata_bands_within(bands);
        if given > 0 && (given != bands || pam.exact_nodata_within(bands).is_none()) {
            return Err(err("its .aux.xml sidecar gives different no-data settings across bands. Use a GeoTIFF with one no-data value"));
        }
    }
    let nodata_exact = super::pam::Pam::tiff_nodata(pam, geo.nodata, bands);
    Ok(Parse::Done(Box::new(Layout {
        levels,
        scan_complete,
        discarded_overviews: mismatched_count != 0 || same_count != 0,
        crs: geo.crs,
        transform: geo.transform,
        nodata: nodata_exact.map(super::Exact::wide),
        nodata_exact,
        sidecar: sidecar.cloned(),
        pam_override: geo.pam_override,
        pam_colour_loss,
        bands,
        color,
        data_type,
        planar,
        palette,
        described,
        lost,
        white_is_zero,
        sample_bits: u8::try_from(bits).ok().filter(|b| matches!(b, 1 | 2 | 4)),
        copyright,
        strips,
    })))
}

/// A TIFF colour map (`ColorMap`: every red, then every green, then every blue, 16 bits each) as
/// RGBA bytes: `None` when it is shorter than the `bits` it indexes.
pub(super) fn colour_table(map: &[u16], bits: u16) -> Option<Vec<[u8; 4]>> {
    let n = 1usize << bits.min(16);
    let c = |i: usize| (map.get(i).copied().unwrap_or(0) / 257) as u8;
    (map.len() >= 3 * n).then(|| (0..n).map(|i| [c(i), c(n + i), c(2 * n + i), 255]).collect())
}

/// A decoded chunk: its bands' values, and which of them `f32` rounded.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tile {
    /// Each band's `tile_width × tile_height` samples, row by row (NaN past the image's edge and
    /// for no-data).
    pub bands: Vec<Vec<f32>>,
    /// For each band, a bit a sample (as `bands` lays them out) that `f32` doesn't hold exactly
    /// (32- and 64-bit whole numbers and 64-bit floats, by the rule the whole-file reader counts
    /// with): empty when none is.
    pub rounded: Vec<Vec<u64>>,
    /// How many valid samples scaling ([`decode_tile_as`]) put on the no-data value, which are
    /// then no data (NaN), for the caller to say as [`crate::loss::LossCode::DroppedValue`].
    pub landed: u64,
}

impl Tile {
    /// Whether sample `i` of band `b` was rounded.
    pub fn rounded_at(&self, b: usize, i: usize) -> bool {
        self.rounded.get(b).and_then(|bits| bits.get(i / 64)).is_some_and(|w| w >> (i % 64) & 1 == 1)
    }
}

impl From<Vec<Vec<f32>>> for Tile {
    fn from(bands: Vec<Vec<f32>>) -> Tile {
        Tile { bands, rounded: Vec::new(), landed: 0 }
    }
}

impl std::ops::Deref for Tile {
    type Target = Vec<Vec<f32>>;
    fn deref(&self) -> &Vec<Vec<f32>> {
        &self.bands
    }
}

/// Decodes one chunk (a tile, or one band of a tile when the bands are stored apart, see
/// [`Layout::chunk`]): its bands, each `tile_width × tile_height` samples (row by row; NaN past
/// the image's edge). `header` holds the file's IFDs, `bytes` the chunk's own bytes.
pub fn decode_tile(header: &Sparse, layout: &Layout, level: usize, index: u32, bytes: Vec<u8>) -> Result<Vec<Vec<f32>>> {
    decode_tile_counted(header, layout, level, index, bytes).map(|t| t.bands)
}

/// [`decode_tile`], with the samples `f32` rounded marked ([`Tile::rounded`]).
pub fn decode_tile_counted(header: &Sparse, layout: &Layout, level: usize, index: u32, bytes: Vec<u8>) -> Result<Tile> {
    decode_tile_as(header, layout, level, index, bytes, &[])
}

/// The scale and offset each band of the file is read with when its values are put in physical
/// units, by band from 0, as [`super::Raster::to_physical`] decides for a raster read from it:
/// the file's own (its GDAL metadata tag), or a `sidecar`'s (`.aux.xml`) for a band it gives one,
/// which replaces the file's (a scale of 1 with an offset of 0 included). `None` for a band
/// without one, or whose values are indexes (a palette image's, a band whose classes are named),
/// every band of a file with an alpha band, and one whose scale is 0 or not finite.
pub fn tile_scalings(layout: &Layout, sidecar: Option<&super::pam::Pam>) -> Vec<Option<super::pam::Scaling>> {
    given_scalings(layout, sidecar).into_iter().map(|g| g.filter(|g| g.why.is_none()).map(|g| g.scaling)).collect()
}

/// A scale and offset a file gives a band: where from ([`super::pam::GDAL_METADATA`] or
/// [`super::pam::SIDECAR`]), and why it isn't applied, if it isn't ([`super::unscaled_because`]).
#[derive(Clone, Copy)]
struct Given {
    scaling: super::pam::Scaling,
    from: &'static str,
    why: Option<&'static str>,
}

/// [`tile_scalings`], each band's scaling given with where it came from and why it isn't applied.
fn given_scalings(layout: &Layout, sidecar: Option<&super::pam::Pam>) -> Vec<Option<Given>> {
    let own = layout.described.as_ref();
    if own.is_none() && sidecar.is_none() {
        return Vec::new();
    }
    let alpha = layout.color.alpha(layout.bands).is_some();
    (0..layout.bands)
        .map(|i| {
            let (mine, theirs) = (own.and_then(|p| p.band(i + 1)), sidecar.and_then(|p| p.band(i + 1)));
            let (given, from) = match theirs.filter(|b| b.gives_scale()) {
                Some(b) => (b, super::pam::SIDECAR),
                None => (mine.filter(|b| b.gives_scale())?, super::pam::GDAL_METADATA),
            };
            // Class names from either document make the values classes, as reading them does.
            let named = [mine, theirs].into_iter().flatten().any(|b| !b.categories.is_empty());
            let scaling = given.scaling()?;
            Some(Given { scaling, from, why: super::unscaled_because(layout.palette.is_some(), named, alpha, &scaling) })
        })
        .collect()
}

/// What a file read in place and drawn in physical units says of its bands' scales and offsets (a
/// tile layer's look with `scaled`): the scales applied, as one plain note, as
/// [`super::Raster::to_physical`] says them; and each it leaves as stored, with why, with
/// [`crate::loss::LossCode::DroppedScale`]. Empty for a file that gives none.
pub fn scales_applied(layout: &Layout) -> Vec<crate::loss::Note> {
    let mut applied = Vec::new();
    let mut said = Vec::new();
    for (i, g) in given_scalings(layout, layout.sidecar.as_deref()).into_iter().enumerate() {
        let Some(g) = g else { continue };
        match g.why {
            Some(why) => said.push(super::scale_refused(g.from, i, g.scaling, why)),
            None => applied.push(super::scale_applied(g.from, i, g.scaling)),
        }
    }
    if !applied.is_empty() {
        applied.push("values in physical units".to_string());
        said.insert(0, crate::loss::Note::plain(applied.join(", ")));
    }
    said
}

/// What says the scales and offsets a file read in place gives its bands aren't applied, for a
/// raster whose tiles are drawn as stored (a tile layer): its own GDAL metadata's
/// ([`super::pam::GDAL_METADATA`]) and its `.aux.xml` sidecar's ([`super::pam::SIDECAR`]), a band
/// the sidecar gives a scale counted once, as the sidecar's, since it replaces the file's.
pub fn scales_not_applied(layout: &Layout) -> Vec<crate::loss::Note> {
    let sidecar = layout.sidecar.as_deref();
    // The file's own, but for the bands the sidecar gives a scale or offset of its own.
    let own = layout.described.as_ref().map(|d| super::pam::Pam {
        bands: d.bands.iter().filter(|b| sidecar.and_then(|p| p.band(b.band)).is_none_or(|s| !s.gives_scale())).cloned().collect(),
        ..super::pam::Pam::default()
    });
    let own = own.and_then(|d| d.not_applied(layout.bands, super::pam::GDAL_METADATA));
    own.into_iter().chain(sidecar.and_then(|p| p.not_applied(layout.bands, super::pam::SIDECAR))).collect()
}

/// [`tile_scalings`] of a file read in place, with the `.aux.xml` sidecar its layout was read
/// with (if any): the scale and offset each band's values are put in physical units with, as a
/// raster read whole from the file is.
pub fn layout_scalings(layout: &Layout) -> Vec<Option<super::pam::Scaling>> {
    tile_scalings(layout, layout.sidecar.as_deref())
}

/// [`decode_tile_counted`], with each band's values scaled by `scalings` (by band of the file,
/// from 0, [`tile_scalings`]; empty for the values as stored), as
/// [`super::Raster::to_physical`] scales a raster read from the file: a value that lands on the
/// no-data value becomes no-data (NaN) and is counted in [`Tile::landed`], and one `f32` doesn't
/// hold once scaled is marked rounded.
pub fn decode_tile_as(
    header: &Sparse,
    layout: &Layout,
    level: usize,
    index: u32,
    bytes: Vec<u8>,
    scalings: &[Option<super::pam::Scaling>],
) -> Result<Tile> {
    let l = layout.levels.get(level).ok_or_else(|| err("no such level"))?;
    let mut dec = chunk_decoder(header, l, index, bytes)?;
    decode_chunk(&mut dec, layout, l, index, &mut super::lerc::Table::default(), scalings)
}

fn chunk_decoder(header: &Sparse, l: &Level, index: u32, bytes: Vec<u8>) -> Result<Decoder<impl Read + Seek>> {
    let at = *l.offsets.get(index as usize).ok_or_else(|| err("no such tile"))?;
    let r = header.clone().with(at, bytes).reader();
    let mut dec = Decoder::new(super::geotiff::reader(r).map_err(err)?).map_err(err)?.with_limits(limits());
    dec.seek_to_image(l.ifd).map_err(err)?;
    Ok(dec)
}

/// Decodes chunk `index` of level `l`, scaled by `scalings` ([`decode_tile_as`]; empty for the
/// values as stored).
fn decode_chunk<R: Read + Seek>(
    dec: &mut Decoder<R>,
    layout: &Layout,
    l: &Level,
    index: u32,
    table: &mut super::lerc::Table,
    scalings: &[Option<super::pam::Scaling>],
) -> Result<Tile> {
    let (buf, gaps) = super::geotiff::read_chunk(dec, index, table)?;
    let changed = super::geotiff::rounded_bits(&buf, super::Uncounted::new(layout.nodata_exact, None));
    // Whether this level's samples are whole numbers, by its own sample format (an overview's
    // may differ from the full image's).
    let whole = !matches!(buf, DecodingResult::F16(_) | DecodingResult::F32(_) | DecodingResult::F64(_));
    let mut values = match buf {
        DecodingResult::U8(v) => v.into_iter().map(f32::from).collect::<Vec<f32>>(),
        DecodingResult::I8(v) => v.into_iter().map(f32::from).collect(),
        DecodingResult::U16(v) => v.into_iter().map(f32::from).collect(),
        DecodingResult::I16(v) => v.into_iter().map(f32::from).collect(),
        DecodingResult::U32(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::I32(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::U64(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::I64(v) => v.into_iter().map(|x| x as f32).collect(),
        DecodingResult::F16(v) => v.into_iter().map(f32::from).collect(),
        DecodingResult::F32(v) => v,
        DecodingResult::F64(v) => v.into_iter().map(|x| x as f32).collect(),
    };
    super::lerc::blank(&mut values, gaps.as_deref());
    let (tw, th) = (l.tile_width as usize, l.tile_height as usize);
    let nb = layout.chunk_bands();
    // A band's chunk is a tile of its plane.
    let tile = if layout.planar { index % l.tiles().max(1) } else { index };
    // An edge tile may come back cropped to the image: its rows are as wide as it says.
    let (col, row) = (tile % l.across().max(1), tile / l.across().max(1));
    let rows = (l.height - (row * l.tile_height).min(l.height)).min(l.tile_height) as usize;
    let cols_cropped = (l.width - (col * l.tile_width).min(l.width)).min(l.tile_width) as usize;
    let stride = if values.len() >= tw * th * nb { tw } else { cols_cropped.max(1) };
    let mut out = vec![vec![f32::NAN; tw * th]; nb];
    let mut rounded = if changed.is_some() { vec![vec![0u64; (tw * th).div_ceil(64)]; nb] } else { Vec::new() };
    let was_rounded = |j: usize| changed.as_ref().and_then(|c| c.get(j / 64)).is_some_and(|w| w >> (j % 64) & 1 == 1);
    for y in 0..rows.min(th) {
        for x in 0..stride.min(tw) {
            let src = (y * stride + x) * nb;
            for (b, band) in out.iter_mut().enumerate() {
                if let (Some(v), Some(slot)) = (values.get(src + b), band.get_mut(y * tw + x)) {
                    *slot = *v;
                    let i = y * tw + x;
                    if was_rounded(src + b)
                        && let Some(w) = rounded.get_mut(b).and_then(|bits| bits.get_mut(i / 64))
                    {
                        *w |= 1 << (i % 64);
                    }
                }
            }
        }
    }
    // Each level by its own header, as the whole-file reader reads the level it picks (#2761).
    if super::geotiff::is_ycbcr_jpeg(dec) {
        super::geotiff::ycbcr_to_rgb(&mut out);
    }
    if let Some(nd) = layout.nodata {
        let nd = nd as f32;
        for band in &mut out {
            for v in band.iter_mut().filter(|v| **v == nd) {
                *v = f32::NAN;
            }
        }
    }
    let mut landed = 0u64;
    if scalings.iter().any(Option::is_some) {
        let nd = layout.nodata.map(|v| v as f32);
        for (b, band) in out.iter_mut().enumerate() {
            // A band's chunk, stored apart, is a tile of its plane.
            let file_band = if layout.planar { (index / l.tiles().max(1)) as usize } else { b };
            let Some(s) = scalings.get(file_band).copied().flatten() else { continue };
            for (i, v) in band.iter_mut().enumerate().filter(|(_, v)| v.is_finite()) {
                let (f, held) = s.apply(*v, whole);
                landed += u64::from(nd == Some(f));
                *v = if nd == Some(f) { f32::NAN } else { f };
                if !held {
                    if rounded.is_empty() {
                        rounded = vec![vec![0u64; (tw * th).div_ceil(64)]; nb];
                    }
                    if let Some(w) = rounded.get_mut(b).and_then(|bits| bits.get_mut(i / 64)) {
                        *w |= 1 << (i % 64);
                    }
                }
            }
        }
    }
    Ok(Tile { bands: out, rounded, landed })
}

/// A small cloud-optimised GeoTIFF, for tests and examples: tiled, uncompressed, single-band
/// 8-bit, in longitude/latitude from 10° E, 46° N over one degree; `size` pixels a side in tiles
/// of `tile`, with overviews halving down to one tile; pixel (x, y) of the full image is
/// `(x + y) % 256`. Its IFDs come first, as a cloud-optimised file's do.
#[doc(hidden)]
pub fn example(size: u32, tile: u32) -> Vec<u8> {
    example_with(&Example { size, tile, ..Example::default() })
}

/// A small GeoTIFF in strips, as the Brazil Data Cube writes its scenes (#2592): `width × height`
/// signed 16-bit cells, Deflate, `rows` rows a strip, no overviews, in longitude/latitude from
/// 10° E, 46° N in cells of 0.01°; cell (x, y) is `7 x − 3 y`.
#[doc(hidden)]
pub fn example_strips(width: u32, height: u32, rows: u32) -> Vec<u8> {
    example_strips_in(width, height, rows, None)
}

/// [`example_strips`] in UTM zone 23 south (EPSG:32723) from easting 200,000 m, northing
/// 7,750,000 m (about 47.8° W, 20.3° S, 3° west of the zone's meridian), in cells of 30 m: its
/// rows lie at an angle to the map's, as a CBERS scene's do.
#[doc(hidden)]
pub fn example_strips_utm(width: u32, height: u32, rows: u32) -> Vec<u8> {
    example_strips_in(width, height, rows, Some(32723))
}

/// [`example_strips`], in longitude/latitude, or in the UTM zone `utm` names.
fn example_strips_in(width: u32, height: u32, rows: u32, utm: Option<u16>) -> Vec<u8> {
    use tiff::encoder::{Compression, DeflateLevel, TiffEncoder, colortype};
    let values: Vec<i16> = (0..height).flat_map(|y| (0..width).map(move |x| (7 * x as i32 - 3 * y as i32) as i16)).collect();
    let (cell, corner) = if utm.is_some() { (30.0, (200_000.0, 7_750_000.0)) } else { (0.01, (10.0, 46.0)) };
    let keys = match utm {
        Some(code) => vec![1u16, 1, 0, 2, 1024, 0, 1, 1, 3072, 0, 1, code],
        None => vec![1u16, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326],
    };
    let mut out = std::io::Cursor::new(Vec::new());
    let made = TiffEncoder::new(&mut out).map(|e| e.with_compression(Compression::Deflate(DeflateLevel::Balanced))).and_then(|mut enc| {
        let mut img = enc.new_image::<colortype::GrayI16>(width, height)?;
        img.encoder().write_tag(Tag::ModelPixelScaleTag, &[cell, cell, 0.0][..])?;
        img.encoder().write_tag(Tag::ModelTiepointTag, &[0.0f64, 0.0, 0.0, corner.0, corner.1, 0.0][..])?;
        img.encoder().write_tag(Tag::GeoKeyDirectoryTag, &keys[..])?;
        img.rows_per_strip(rows)?;
        img.write_data(&values)
    });
    made.map(|()| out.into_inner()).unwrap_or_default()
}

/// What [`example_with`] writes.
#[doc(hidden)]
#[derive(Clone, Copy, Debug)]
pub struct Example {
    /// Pixels a side (at most 4096).
    pub size: u32,
    /// Pixels a tile side (16 to 4096).
    pub tile: u32,
    /// Bands (1 to 64): band `b` of pixel (x, y) is `(x + y + 10 b) % 256` (`% 100 − 50` in
    /// signed bytes).
    pub bands: u16,
    /// Bands stored apart (planar configuration 2).
    pub planar: bool,
    /// Signed bytes, no-data −128 (pixel (0, 0) of every band is no-data).
    pub int8: bool,
    /// Stored bottom up: a positive Y pixel size, the first row the southernmost (at 45° N).
    pub bottom_up: bool,
    /// Its PhotometricInterpretation: 1 grey, 2 RGB (the bands past the third extra samples);
    /// `classes` makes a palette image (3) whatever this says.
    pub photometric: u16,
    /// The first extra sample (the band past the colour ones) is unassociated alpha.
    pub alpha: bool,
    /// A palette image (one band of bytes) whose index `i` is the colour (i, 255 − i, 0), with
    /// classes named in GDAL's metadata as the MapBiomas files name theirs (`CLASS_3`, `CLASS_15`).
    pub classes: bool,
    /// With `classes`: a colour table of 128 colours (too short for bytes) and a class item past
    /// the values a band holds (`CLASS_70000`), for what a reader leaves out.
    pub lossy: bool,
    /// Signed 32-bit samples of 16,777,216 plus the byte value: the odd ones `f32` rounds.
    pub wide: bool,
    /// 64-bit float samples of the byte value, but 1e39 (past `f32`'s range) for 255.
    pub huge: bool,
    /// The overviews' samples tagged 64-bit floats (their tags only: the tiles stay bytes).
    pub huge_overviews: bool,
    /// With `classes`: the full image grey (PhotometricInterpretation 1) with the colour table
    /// anyway, which isn't a palette; its overviews stay palette images.
    pub stray: bool,
    /// With `classes`: a palette image with no colour table.
    pub no_table: bool,
    /// The full image's first tile left out, as GDAL's sparse files leave out tiles of no-data
    /// (no bytes, no offset).
    pub sparse: bool,
    /// Without overviews: the full image alone (a file saved without them).
    pub no_overviews: bool,
    /// Without `classes`: band `b`'s wavelength, 400 + 100 b nanometres, in GDAL's metadata
    /// (its only item there).
    pub wavelengths: bool,
    /// Overviews half the size before them rounded down (500 of 1001), as terrio 0.8 writes
    /// them; GDAL rounds up (501).
    pub rounded_down: bool,
    /// Geographic without an EPSG code (no GeographicTypeGeoKey): read as WGS 84, said.
    pub no_epsg: bool,
    /// In strips of `tile` rows as wide as the image (#2592), no overviews.
    pub strips: bool,
    /// A whole turn (#3345): from this longitude (0 for a grid stored 0–360°, −180 for one stored
    /// −180–180°) at 90° N, over 360° × 180°. Each pixel holds the value of the column the same
    /// place has in a grid stored from 0°, so grids stored from either longitude show the same
    /// places alike. Byte values repeat every 256 columns, so a `size` that is a multiple of 256
    /// adds no step of its own at the seam (signed bytes repeat every 100 instead).
    pub global: Option<f64>,
    /// Without `classes` or `wavelengths`: band 1's scale, 0.1, in GDAL's metadata (its only
    /// item there), as WaPOR's files give theirs.
    pub scaled: bool,
    /// With `scaled`: band 1's scale in place of 0.1.
    pub scale: Option<f64>,
}

impl Default for Example {
    fn default() -> Self {
        Example {
            size: 1024,
            tile: 256,
            bands: 1,
            planar: false,
            int8: false,
            bottom_up: false,
            photometric: 1,
            alpha: false,
            classes: false,
            lossy: false,
            wide: false,
            huge: false,
            huge_overviews: false,
            stray: false,
            no_table: false,
            sparse: false,
            no_overviews: false,
            wavelengths: false,
            rounded_down: false,
            no_epsg: false,
            strips: false,
            global: None,
            scaled: false,
            scale: None,
        }
    }
}

/// A small cloud-optimised GeoTIFF as [`Example`] says, laid out as [`example`] lays it out.
#[doc(hidden)]
pub fn example_with(e: &Example) -> Vec<u8> {
    let (size, tile) = (e.size.clamp(1, 4096), e.tile.clamp(16, 4096));
    let nb = u32::from(e.bands.clamp(1, 64));
    let planes = if e.planar { nb } else { 1 };
    let per_chunk = nb / planes;
    let mut sizes = vec![size];
    while !e.no_overviews && !e.strips && *sizes.last().unwrap_or(&tile) > tile {
        let last = *sizes.last().unwrap_or(&tile);
        sizes.push(if e.rounded_down { last / 2 } else { last.div_ceil(2) });
    }
    // A whole turn stored from another longitude than 0°: its column `x` is the one from 0° `shift`
    // columns on.
    let shift =
        e.global.filter(|w| w.is_finite()).map_or(0, |w| ((w / 360.0 * f64::from(size)).round() as i64).rem_euclid(i64::from(size)) as u32);
    let value = |x: u32, y: u32, b: u32| -> u8 {
        let x = (x + shift) % size;
        if e.int8 {
            if x == 0 && y == 0 { 0x80 } else { (((x + y + 10 * b) % 100) as i32 - 50) as i8 as u8 }
        } else {
            ((x + y + 10 * b) % 256) as u8
        }
    };
    // Each image's chunks, in the file's order (band planes one after another when stored apart).
    let images: Vec<Vec<Vec<u8>>> = sizes
        .iter()
        .map(|&s| {
            let k = size / s;
            let n = s.div_ceil(tile);
            // A strip is `tile` rows as wide as the image (the last one what is left).
            let (count, cw) = if e.strips { (n, s) } else { (n * n, tile) };
            let mut chunks = Vec::new();
            for plane in 0..planes {
                for i in 0..count {
                    let (tx, ty) = if e.strips { (0, i) } else { (i % n, i / n) };
                    let ch = if e.strips { tile.min(s - i * tile) } else { tile };
                    let mut c = Vec::with_capacity((cw * ch * per_chunk) as usize);
                    for p in 0..cw * ch {
                        let (x, y) = (tx * cw + p % cw, ty * tile + p / cw);
                        for b in 0..per_chunk {
                            let band = if e.planar { plane } else { b };
                            let v = if x < s && y < s { value(x * k, y * k, band) } else { 0 };
                            if e.wide {
                                c.extend_from_slice(&(16_777_216 + i32::from(v)).to_le_bytes());
                            } else if e.huge {
                                c.extend_from_slice(&(if v == 255 { 1e39 } else { f64::from(v) }).to_le_bytes());
                            } else {
                                c.push(v);
                            }
                        }
                    }
                    chunks.push(c);
                }
            }
            if e.sparse
                && k == 1
                && let Some(first) = chunks.first_mut()
            {
                first.clear();
            }
            chunks
        })
        .collect();
    // IFD entries: (tag, type, values); type 2 ascii, 3 short, 4 long, 12 double.
    enum V {
        A(Vec<u8>),
        S(Vec<u16>),
        L(Vec<u32>),
        D(Vec<f64>),
    }
    let header_len = 8u32;
    let chunk_len = tile
        * tile
        * per_chunk
        * if e.huge {
            8
        } else if e.wide {
            4
        } else {
            1
        };
    let mut ifds: Vec<Vec<(u16, V)>> = Vec::new();
    for (i, &s) in sizes.iter().enumerate() {
        let n = (if e.strips { s.div_ceil(tile) } else { s.div_ceil(tile) * s.div_ceil(tile) } * planes) as usize;
        let tagged_huge = e.huge || (e.huge_overviews && i > 0);
        let mut t = vec![
            (254u16, V::L(vec![if i == 0 { 0 } else { 1 }])),
            (256, V::L(vec![s])),
            (257, V::L(vec![s])),
            (
                258,
                V::S(vec![
                    if tagged_huge {
                        64
                    } else if e.wide {
                        32
                    } else {
                        8
                    };
                    nb as usize
                ]),
            ),
            (259, V::S(vec![1])),
            (262, V::S(vec![if e.classes && !(e.stray && i == 0) { 3 } else { e.photometric }])),
            (277, V::S(vec![nb as u16])),
            (284, V::S(vec![if e.planar { 2 } else { 1 }])),
        ];
        let counts = V::L(images.get(i).map_or(vec![chunk_len; n], |c| c.iter().map(|c| c.len() as u32).collect()));
        if e.strips {
            t.extend([(273, V::L(vec![0; n])), (278, V::L(vec![tile])), (279, counts)]);
        } else {
            t.extend([(322, V::L(vec![tile])), (323, V::L(vec![tile])), (324, V::L(vec![0; n])), (325, counts)]);
        }
        // The samples past the colour ones (three of an RGB image, else one): the first alpha
        // when asked, the others undefined.
        let colours = if e.photometric == 2 { 3 } else { 1 };
        if nb as usize > colours {
            let mut extra = vec![0u16; nb as usize - colours];
            if e.alpha {
                extra[0] = 2;
            }
            t.push((338, V::S(extra)));
        }
        if e.int8 || e.wide {
            t.push((339, V::S(vec![2; nb as usize])));
        }
        if tagged_huge {
            t.push((339, V::S(vec![3; nb as usize])));
        }
        if i == 0 {
            let px = 1.0 / f64::from(size);
            if let Some(west) = e.global.filter(|w| w.is_finite()) {
                t.push((33550, V::D(vec![360.0 / f64::from(size), 180.0 / f64::from(size), 0.0])));
                t.push((33922, V::D(vec![0.0, 0.0, 0.0, west, 90.0, 0.0])));
            } else if e.bottom_up {
                t.push((34264, V::D(vec![px, 0.0, 0.0, 10.0, 0.0, px, 0.0, 45.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0])));
            } else {
                t.push((33550, V::D(vec![px, px, 0.0])));
                t.push((33922, V::D(vec![0.0, 0.0, 0.0, 10.0, 46.0, 0.0])));
            }
            if e.no_epsg {
                t.push((34735, V::S(vec![1, 1, 0, 1, 1024, 0, 1, 2])));
            } else {
                t.push((34735, V::S(vec![1, 1, 0, 2, 1024, 0, 1, 2, 2048, 0, 1, 4326])));
            }
            if e.classes {
                let xml = if e.lossy {
                    r#"<GDALMetadata><Item name="CLASS_3">Forest Formation</Item><Item name="CLASS_70000">Far</Item></GDALMetadata>"#
                } else {
                    r#"<GDALMetadata><Item name="CLASS_3">Forest Formation</Item><Item name="CLASS_15">Pasture</Item></GDALMetadata>"#
                };
                t.push((42112, V::A([xml.as_bytes(), b"\0"].concat())));
            } else if e.wavelengths {
                let items: String = (0..nb).map(|b| format!(r#"<Item name="wavelength" sample="{b}">{}</Item>"#, 400 + 100 * b)).collect();
                t.push((42112, V::A([format!("<GDALMetadata>{items}</GDALMetadata>").as_bytes(), b"\0"].concat())));
            } else if e.scaled {
                let scale = e.scale.unwrap_or(0.1);
                let xml = format!(r#"<GDALMetadata><Item name="SCALE" sample="0" role="scale">{scale}</Item></GDALMetadata>"#);
                t.push((42112, V::A([xml.as_bytes(), b"\0"].concat())));
            }
        }
        if e.int8 {
            t.push((42113, V::A(b"-128\0".to_vec())));
        }
        if e.classes && !e.no_table {
            let n = if e.lossy { 128 } else { 256 };
            let red: Vec<u16> = (0..n).map(|i| i * 257).collect();
            let green: Vec<u16> = (0..n).map(|i| (255 - i) * 257).collect();
            t.push((320, V::S([red, green, vec![0; n as usize]].concat())));
        }
        t.sort_by_key(|(tag, _)| *tag);
        ifds.push(t);
    }
    // Sizes: each IFD is 2 + 12·entries + 4, its out-of-line values after it.
    let size_of = |v: &V| match v {
        V::A(x) => x.len(),
        V::S(x) => x.len() * 2,
        V::L(x) => x.len() * 4,
        V::D(x) => x.len() * 8,
    };
    let mut ifd_at = Vec::new();
    let mut at = header_len as usize;
    for t in &ifds {
        ifd_at.push(at);
        at += 2 + 12 * t.len() + 4;
        at += t.iter().map(|(_, v)| size_of(v)).filter(|s| *s > 4).map(|s| s + s % 2).sum::<usize>();
    }
    // Chunk data after every IFD.
    let mut data_at = at;
    let mut out = vec![b'I', b'I', 42, 0];
    out.extend_from_slice(&header_len.to_le_bytes());
    for (lvl, t) in ifds.iter_mut().enumerate() {
        for (tag, v) in t.iter_mut() {
            if (*tag == 324 || *tag == 273)
                && let V::L(offs) = v
            {
                for (j, o) in offs.iter_mut().enumerate() {
                    // A chunk left out has no offset, as GDAL writes a sparse file.
                    let len = images.get(lvl).and_then(|c| c.get(j)).map_or(0, Vec::len);
                    *o = if len == 0 { 0 } else { data_at as u32 };
                    data_at += len;
                }
            }
        }
    }
    for (i, t) in ifds.iter().enumerate() {
        // Written in order, each IFD where `ifd_at` placed it.
        let mut extra = out.len() + 2 + 12 * t.len() + 4;
        let mut body = Vec::new();
        let mut tail = Vec::new();
        body.extend_from_slice(&(t.len() as u16).to_le_bytes());
        for (tag, v) in t {
            let (ty, count, bytes): (u16, usize, Vec<u8>) = match v {
                V::A(x) => (2, x.len(), x.clone()),
                V::S(x) => (3, x.len(), x.iter().flat_map(|a| a.to_le_bytes()).collect()),
                V::L(x) => (4, x.len(), x.iter().flat_map(|a| a.to_le_bytes()).collect()),
                V::D(x) => (12, x.len(), x.iter().flat_map(|a| a.to_le_bytes()).collect()),
            };
            body.extend_from_slice(&tag.to_le_bytes());
            body.extend_from_slice(&ty.to_le_bytes());
            body.extend_from_slice(&(count as u32).to_le_bytes());
            if bytes.len() <= 4 {
                let mut b = bytes.clone();
                b.resize(4, 0);
                body.extend_from_slice(&b);
            } else {
                body.extend_from_slice(&(extra as u32).to_le_bytes());
                let mut b = bytes.clone();
                if b.len() % 2 == 1 {
                    b.push(0);
                }
                extra += b.len();
                tail.extend_from_slice(&b);
            }
        }
        let next = ifd_at.get(i + 1).copied().unwrap_or(0) as u32;
        body.extend_from_slice(&next.to_le_bytes());
        out.extend_from_slice(&body);
        out.extend_from_slice(&tail);
    }
    for image in &images {
        for c in image {
            out.extend_from_slice(c);
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A file drawn as stored says its scales aren't applied whether its GDAL metadata or its
    /// `.aux.xml` sidecar gives them, a band both give counted once, as the sidecar's; one with
    /// none says nothing.
    #[test]
    fn scales_not_applied_include_a_sidecars() {
        let bytes = example_with(&Example { size: 16, tile: 16, no_overviews: true, bands: 2, scaled: true, ..Example::default() });
        let header = Sparse::default().with(0, bytes);
        let layout = |pam: Option<&str>| {
            let pam = pam.and_then(super::super::pam::parse);
            let Parse::Done(l) = layout_with_pam(&header, pam.as_ref()).unwrap() else { panic!("a layout") };
            l
        };
        let texts = |l: &Layout| scales_not_applied(l).into_iter().map(|n| (n.loss, n.text)).collect::<Vec<_>>();
        let drop = Some(crate::loss::LossCode::DroppedScale);
        // Its own metadata alone (band 1's 0.1).
        let own = texts(&layout(None));
        assert!(own.len() == 1 && own[0].0 == drop && own[0].1.starts_with(super::super::pam::GDAL_METADATA), "{own:?}");
        // A sidecar scaling band 2 too: band 1's said as its own, band 2's as the sidecar's.
        let both = texts(&layout(Some(r#"<PAMDataset><PAMRasterBand band="2"><Scale>2</Scale></PAMRasterBand></PAMDataset>"#)));
        assert_eq!(both.len(), 2, "{both:?}");
        assert!(both.iter().any(|(c, t)| *c == drop && t.starts_with(super::super::pam::SIDECAR) && t.contains(": 1 scale")), "{both:?}");
        // A sidecar scaling band 1 replaces the file's: counted once, as the sidecar's.
        let over = texts(&layout(Some(r#"<PAMDataset><PAMRasterBand band="1"><Scale>0.5</Scale></PAMRasterBand></PAMDataset>"#)));
        assert!(over.len() == 1 && over[0].1.starts_with(super::super::pam::SIDECAR), "{over:?}");
        // None anywhere: nothing said.
        let plain = Sparse::default().with(0, example_with(&Example { size: 16, tile: 16, no_overviews: true, ..Example::default() }));
        let Parse::Done(l) = layout_with_pam(&plain, None).unwrap() else { panic!("a layout") };
        assert!(scales_not_applied(&l).is_empty());
    }

    /// A file drawn in physical units (#3955) says the scales applied as a raster read whole says
    /// them, a plain note, a sidecar's in place of the file's own; one it leaves as stored (a
    /// band beside an alpha band) with why and `dropped.scale`; one with none says nothing.
    #[test]
    fn scales_applied_say_what_a_tile_layer_in_physical_units_applies() {
        let layout = |e: &Example, pam: Option<&str>| {
            let header = Sparse::default().with(0, example_with(e));
            let pam = pam.and_then(super::super::pam::parse);
            let Parse::Done(l) = layout_with_pam(&header, pam.as_ref()).unwrap() else { panic!("a layout") };
            l
        };
        let texts = |l: &Layout| scales_applied(l).into_iter().map(|n| (n.loss, n.text)).collect::<Vec<_>>();
        let e = Example { size: 16, tile: 16, no_overviews: true, bands: 2, scaled: true, ..Example::default() };
        assert_eq!(texts(&layout(&e, None)), [(None, "band 1 scaled by 0.1 (GDAL metadata), values in physical units".to_string())]);
        let side = r#"<PAMDataset><PAMRasterBand band="2"><Scale>2</Scale><Offset>1</Offset></PAMRasterBand></PAMDataset>"#;
        assert_eq!(
            texts(&layout(&e, Some(side))),
            [(
                None,
                "band 1 scaled by 0.1 (GDAL metadata), band 2 scaled by 2 plus 1 (.aux.xml sidecar), values in physical units".to_string()
            )]
        );
        let alpha = Example { alpha: true, ..e };
        assert_eq!(
            texts(&layout(&alpha, None)),
            [(
                Some(crate::loss::LossCode::DroppedScale),
                "its GDAL metadata: band 1 isn't scaled (scaled by 0.1), as the raster has an alpha band, whose range follows the stored type: its values are as stored".to_string()
            )]
        );
        assert!(texts(&layout(&Example { scaled: false, ..e }, None)).is_empty());
    }

    #[test]
    fn cog_scan_retains_a_usable_layout_when_an_optional_tag_is_malformed() {
        use crate::loss::LossCode;

        for (strips, tag, name) in [(false, 254u16, "NewSubfileType"), (true, 284, "TileWidth")] {
            let mut bytes = example_with(&Example { size: 16, tile: 16, no_overviews: true, strips, ..Example::default() });
            let entry = first_classic_ifd_entry(&mut bytes, tag);
            if strips {
                // Replace PlanarConfiguration with a stray TileWidth on the stripped image.
                entry[..2].copy_from_slice(&322u16.to_le_bytes());
            }
            // An IFD can carry a signed value, which these unsigned tags cannot use.
            entry[2..4].copy_from_slice(&9u16.to_le_bytes());
            let whole = Sparse::default().with_len(bytes.len() as u64).with(0, bytes);
            let Parse::Done(layout) = layout(&whole).unwrap() else { panic!("the grid was refused") };
            assert_eq!(layout.strips, strips);
            assert!(layout.scan_complete);
            assert_eq!(layout.levels.len(), 1);
            assert!(layout.lost.iter().any(|n| n.loss == Some(LossCode::DroppedValue) && n.contains(name)), "{:?}", layout.lost);
        }
    }

    fn first_classic_ifd_entry(bytes: &mut [u8], tag: u16) -> &mut [u8; 12] {
        let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let count = usize::from(u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()));
        let (entries, _) = bytes[ifd + 2..ifd + 2 + 12 * count].as_chunks_mut::<12>();
        entries.iter_mut().find(|e| e[..2] == tag.to_le_bytes()).unwrap()
    }

    #[test]
    fn cog_scan_refuses_malformed_chunk_heights_before_using_the_index() {
        for (strips, tag, chunks) in [(false, 323, 4), (true, 278, 2)] {
            let mut bytes = example_with(&Example { size: 32, tile: 16, no_overviews: true, strips, ..Example::default() });
            let Parse::Done(good) = layout(&Sparse::default().with(0, bytes.clone())).unwrap() else { panic!("valid grid refused") };
            assert_eq!(good.levels[0].tile_height, 16);
            assert_eq!(good.levels[0].offsets.len(), chunks);
            assert!(good.lost.is_empty(), "{:?}", good.lost);

            // Leave the chunk index intact. A signed height is invalid even if guessing
            // a different height would give an index with enough offsets.
            first_classic_ifd_entry(&mut bytes, tag)[2..4].copy_from_slice(&9u16.to_le_bytes());
            let Err(error) = layout(&Sparse::default().with(0, bytes)) else { panic!("malformed chunk height used") };
            assert!(error.to_string().contains("invalid type"), "{error}");
        }
    }

    /// What a sparse file leaves out is 0, or no data where the file has a no-data value.
    #[test]
    fn a_left_out_tile_is_0_or_no_data() {
        let file = example_with(&Example { size: 256, tile: 64, sparse: true, ..Example::default() });
        let Ok(Parse::Done(mut l)) = layout(&Sparse::default().with(0, file)) else { panic!("not a COG") };
        assert_eq!(l.absent_value(), 0.0);
        l.nodata = Some(7.0);
        assert!(l.absent_value().is_nan());
    }
    /// ESA CCI Biomass's 1 km map (#2496): 18 bands interleaved in 512-pixel tiles, 4.7 million values
    /// a tile, open; a tile past the limit says what it takes, the limit and what to do.
    #[test]
    fn many_interleaved_bands_open_and_too_large_tiles_say_why() {
        let file = example_with(&Example { size: 512, tile: 512, bands: 18, no_overviews: true, ..Example::default() });
        let (s, l) = layout_of(&file);
        assert_eq!((l.bands, l.chunk_bands(), l.planar), (18, 18, false));
        assert!(l.lost.is_empty(), "{:?}", l.lost);
        let lv = &l.levels[0];
        let (at, n) = (lv.offsets[0] as usize, lv.counts[0] as usize);
        let bands = decode_tile(&s, &l, 0, 0, file[at..at + n].to_vec()).unwrap();
        assert_eq!(bands.len(), 18);
        // Band 17 of pixel (2, 3): (2 + 3 + 170) % 256.
        assert_eq!(bands[17][3 * 512 + 2], 175.0);
        let big = example_with(&Example { size: 1024, tile: 1024, bands: 9, no_overviews: true, ..Example::default() });
        let e = layout(&Sparse::default().with(0, big)).unwrap_err().to_string();
        assert_eq!(
            e,
            "GeoTIFF: tiles of 1024 × 1024 pixels of 9 interleaved bands take 36 MiB each once read, more than the 32 MiB one tile may take: write the file with smaller tiles or its bands stored apart (GDAL's BLOCKSIZE or INTERLEAVE=BAND creation options)"
        );
        // One band's tile is too large alone: storing the bands apart wouldn't help.
        let huge = example_with(&Example { size: 4096, tile: 4096, bands: 2, no_overviews: true, ..Example::default() });
        let e = layout(&Sparse::default().with(0, huge)).unwrap_err().to_string();
        assert_eq!(
            e,
            "GeoTIFF: tiles of 4096 × 4096 pixels of 2 interleaved bands take 128 MiB each once read, more than the 32 MiB one tile may take: write the file with smaller tiles (GDAL's BLOCKSIZE creation option)"
        );
    }

    /// Each level's tiles count at its own bit depth: a 64-bit overview of a byte image is refused.
    #[test]
    fn an_overview_counts_its_own_bit_depth() {
        let base = Example { size: 1024, tile: 512, bands: 18, ..Example::default() };
        let (_, l) = layout_of(&example_with(&base));
        assert_eq!(l.levels.len(), 2);
        let e = layout(&Sparse::default().with(0, example_with(&Example { huge_overviews: true, ..base }))).unwrap_err().to_string();
        assert!(e.contains("tiles of 512 × 512 pixels of 18 interleaved bands take 36 MiB each once read"), "{e}");
    }

    /// A tile's bytes once read: values as `f32`, 64-bit ones as 8 bytes; a hostile header saturates.
    #[test]
    fn tile_bytes_count_values_as_read() {
        assert_eq!(tile_bytes(512, 512, 18, 16), 18 << 20);
        assert_eq!(tile_bytes(512, 512, 32, 8), MAX_TILE_BYTES as u64, "at the limit, which passes");
        assert!(tile_bytes(512, 512, 17, 64) > MAX_TILE_BYTES as u64, "64-bit values count 8 bytes");
        assert_eq!(tile_bytes(u32::MAX, u32::MAX, usize::MAX, 64), u64::MAX);
    }

    #[test]
    fn tile_budget_across_levels() {
        let mut allowance = MAX_TOTAL_TILES;
        assert!(take_tiles(&mut allowance, MAX_TILES + 1).is_err());
        assert!(take_tiles(&mut allowance, MAX_TILES).is_ok() && take_tiles(&mut allowance, MAX_TILES).is_ok());
        // All the levels together past the budget: refused.
        assert!(take_tiles(&mut allowance, 1).is_err());
    }

    /// What reading the file whole says of its header, reading it in place says too: a datum
    /// assumed for a geographic file without an EPSG code; a clean file says nothing and has no
    /// copyright, and one written with a copyright keeps it.
    #[test]
    fn a_layout_says_an_assumed_datum_and_keeps_the_copyright() {
        let layout_of = |file: Vec<u8>| match layout(&Sparse::default().with(0, file)) {
            Ok(Parse::Done(l)) => l,
            _ => panic!("not a COG"),
        };
        let clean = layout_of(example(64, 32));
        assert!(clean.lost.is_empty() && clean.copyright.is_none(), "{:?}", clean.lost);
        let assumed = layout_of(example_with(&Example { size: 64, tile: 32, no_epsg: true, ..Example::default() }));
        assert_eq!(
            assumed.lost.iter().map(|n| (n.text.as_str(), n.loss)).collect::<Vec<_>>(),
            [(super::super::geotiff::NO_EPSG_GEOGRAPHIC, Some(crate::loss::LossCode::AssumedCrs))]
        );
        let mut r = crate::raster::Raster::new(
            "credited",
            64,
            64,
            vec![vec![1.0; 64 * 64]],
            crate::raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.01, pixel_height: -0.01 },
            crate::raster::Crs::LonLat,
            None,
            crate::raster::ColorHint::Gray,
            "UInt8",
        )
        .unwrap();
        r.copyright = Some("Example Survey".into());
        let file = super::super::cogwrite::write(&r, 0).unwrap();
        let credited = layout_of(file.clone());
        assert_eq!(credited.copyright.as_deref(), Some("Example Survey"));
        // A supplied tag of the wrong TIFF type is omitted and classified on both read routes.
        let mut bad = file.clone();
        let ifd = u32::from_le_bytes(bad[4..8].try_into().unwrap()) as usize;
        let n = u16::from_le_bytes(bad[ifd..ifd + 2].try_into().unwrap()) as usize;
        let entry = (0..n).map(|i| ifd + 2 + i * 12).find(|&e| bad[e..e + 2] == 33432u16.to_le_bytes()).unwrap();
        bad[entry + 2..entry + 4].copy_from_slice(&1u16.to_le_bytes());
        let omitted = layout_of(bad.clone());
        assert!(omitted.copyright.is_none());
        let full = super::super::geotiff::read(std::io::Cursor::new(bad), "bad").unwrap();
        for notes in [&omitted.lost, &full.lost] {
            let note = notes.iter().find(|n| n.text.starts_with("its Copyright tag:")).unwrap();
            assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedCopyright));
        }
        // Everything but the tag's own bytes held: the layout asks for them rather than say the
        // copyright is lost, and reads it once they are in.
        let at = file.windows(14).position(|w| w == b"Example Survey").unwrap();
        let held = Sparse::default().with(0, file[..at].to_vec()).with((at + 14) as u64, file[at + 14..].to_vec());
        match layout(&held).unwrap() {
            Parse::Need(a, b) => assert!(a <= at as u64 && b > at as u64, "asks for {a}..{b}, the tag at {at}"),
            _ => panic!("the copyright's bytes weren't asked for"),
        }
        match layout(&held.with(at as u64, file[at..at + 14].to_vec())).unwrap() {
            Parse::Done(l) => assert_eq!((l.copyright.as_deref(), l.lost.len()), (Some("Example Survey"), 0)),
            _ => panic!("not read once its bytes are in"),
        }
    }

    #[test]
    fn layout_from_the_header_then_tiles_one_by_one() {
        let file = example(1024, 256);
        // The first 64 bytes aren't enough: it says what to read next, until it has the IFDs.
        let mut s = Sparse::default().with(0, file[..64].to_vec());
        let mut rounds = 0;
        let l = loop {
            match layout(&s).unwrap() {
                Parse::Done(l) => break l,
                Parse::Need(a, b) => {
                    rounds += 1;
                    assert!(rounds < 20);
                    let end = (b.max(a + 256) as usize).min(file.len());
                    s = s.with(a, file[a as usize..end].to_vec());
                }
                Parse::NotTiled(why) => panic!("{why}"),
            }
        };
        assert_eq!(l.levels.iter().map(|l| l.width).collect::<Vec<_>>(), vec![1024, 512, 256]);
        assert_eq!(l.crs, Crs::LonLat);
        assert_eq!((l.transform.origin_x, l.transform.origin_y), (10.0, 46.0));
        let t = l.transform_of(&l.levels[2]);
        assert!((t.pixel_width - 1.0 / 256.0).abs() < 1e-12);
        // Tile 5 of the full image (row 1, column 1): pixel (256 + x) + (256 + y).
        let lv = &l.levels[0];
        let (at, n) = (lv.offsets[5] as usize, lv.counts[5] as usize);
        let bands = decode_tile(&s, &l, 0, 5, file[at..at + n].to_vec()).unwrap();
        assert_eq!(bands.len(), 1);
        assert_eq!(bands[0][0], 0.0); // (256 + 256) % 256
        assert_eq!(bands[0][3 * 256 + 2], 5.0);
        // The coarsest overview: every fourth pixel.
        let lv = &l.levels[2];
        let (at, n) = (lv.offsets[0] as usize, lv.counts[0] as usize);
        let bands = decode_tile(&s, &l, 2, 0, file[at..at + n].to_vec()).unwrap();
        assert_eq!(bands[0][256 + 1], 8.0);
        // A wrong tile index, junk tile bytes: errors, never a panic.
        assert!(decode_tile(&s, &l, 0, 99, Vec::new()).is_err());
        let _ = decode_tile(&s, &l, 0, 0, vec![1, 2, 3]);
    }

    /// The same file with its overviews' IFDs chained smallest first, as some writers store them,
    /// leaving the full image first (#1908). Only the chain changes, not the data.
    fn overviews_smallest_first(mut file: Vec<u8>) -> Vec<u8> {
        let long = |b: &[u8], at: usize| u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]]);
        let next_at = |b: &[u8], at: usize| {
            let n = u16::from_le_bytes([b[at], b[at + 1]]) as usize;
            at + 2 + 12 * n
        };
        let mut at = long(&file, 4) as usize;
        let mut chain = Vec::new();
        while at != 0 {
            chain.push(at);
            at = long(&file, next_at(&file, at)) as usize;
        }
        chain[1..].reverse();
        for pair in chain.windows(2) {
            let (to, next) = (next_at(&file, pair[0]), pair[1] as u32);
            file[to..to + 4].copy_from_slice(&next.to_le_bytes());
        }
        let last = chain.last().copied().unwrap_or(0);
        if last != 0 {
            let to = next_at(&file, last);
            file[to..to + 4].copy_from_slice(&0u32.to_le_bytes());
        }
        file
    }

    #[test]
    fn overviews_stored_smallest_first_are_read_finest_first() {
        let largest = example(1024, 256);
        let smallest = overviews_smallest_first(largest.clone());
        let (_, a) = layout_of(&largest);
        let (_, b) = layout_of(&smallest);
        // The same levels either way: the full image, then the overviews finest to coarsest.
        let widths = |l: &Layout| l.levels.iter().map(|l| l.width).collect::<Vec<_>>();
        assert_eq!(widths(&a), vec![1024, 512, 256]);
        assert_eq!(widths(&b), vec![1024, 512, 256]);
        assert!(b.lost.is_empty(), "{:?}", b.lost);
        for i in 0..a.levels.len() {
            assert_eq!(a.transform_of(&a.levels[i]), b.transform_of(&b.levels[i]));
        }
        // The coarsest overview decodes the same, from its own IFD.
        let read = |l: &Layout, file: &[u8]| {
            let lv = &l.levels[2];
            let (at, n) = (lv.offsets[0] as usize, lv.counts[0] as usize);
            decode_tile(&Sparse::default().with(0, file.to_vec()), l, 2, 0, file[at..at + n].to_vec()).unwrap()
        };
        assert_eq!(read(&a, &largest), read(&b, &smallest));
    }

    /// Reads a file's layout from its bytes, as the tile cache would.
    fn layout_of(file: &[u8]) -> (Sparse, Box<Layout>) {
        let s = Sparse::default().with(0, file.to_vec());
        match layout(&s).unwrap() {
            Parse::Done(l) => (s, l),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn tile_metadata_notice_only_covers_bands_a_window_can_read() {
        let (_, mut layout) = layout_of(&example(64, 16));
        for (band, available) in [(2, false), (1, true)] {
            let sidecar = super::super::pam::parse(&format!(
                r#"<PAMDataset><PAMRasterBand band="{band}"><Description>Elevation</Description></PAMRasterBand></PAMDataset>"#
            ))
            .unwrap();
            layout.sidecar = Some(Arc::new(sidecar));
            assert_eq!(layout.has_tile_band_metadata(), available);
        }
    }

    #[test]
    fn tile_metadata_notice_requires_a_role_the_window_can_apply() {
        let file = example_with(&Example { size: 64, tile: 16, bands: 4, photometric: 2, alpha: true, ..Example::default() });
        let (_, mut layout) = layout_of(&file);
        for (band, extra, recoverable) in [(4, "", false), (3, "", true), (4, "<Description>Mask</Description>", true)] {
            let sidecar = super::super::pam::parse(&format!(
                r#"<PAMDataset><PAMRasterBand band="{band}"><ColorInterp>Red</ColorInterp>{extra}</PAMRasterBand></PAMDataset>"#
            ))
            .unwrap();
            layout.sidecar = Some(Arc::new(sidecar));
            assert_eq!(layout.has_tile_band_metadata(), recoverable, "only metadata the window can apply is recoverable");
        }
    }

    #[test]
    fn bands_stored_apart_signed_bytes_bottom_up() {
        // As AlphaEarth's embeddings are: planar, Int8 with no-data −128, a positive Y pixel size;
        // 600 pixels in tiles of 256, so the right and bottom tiles are cut by the image's edge.
        let e = Example { size: 600, tile: 256, bands: 4, planar: true, int8: true, bottom_up: true, ..Example::default() };
        let file = example_with(&e);
        let (s, l) = layout_of(&file);
        assert!(l.planar && l.bands == 4 && l.data_type == "Int8" && l.chunk_bands() == 1);
        assert_eq!(l.nodata, Some(-128.0));
        assert!(l.transform.pixel_height > 0.0 && (l.transform.origin_y - 45.0).abs() < 1e-12);
        let full = &l.levels[0];
        assert_eq!((full.tiles(), full.offsets.len()), (9, 36));
        // Band 2 of tile 4 (row 1, column 1) is chunk 2 × 9 + 4, a band of its own.
        assert_eq!(l.chunk(full, 4, 2), Some((22, 0)));
        assert_eq!(l.chunk(full, 9, 0), None);
        assert_eq!(l.chunk(full, 0, 4), None);
        let read = |level: usize, chunk: u32| {
            let lv = &l.levels[level];
            let (at, n) = (lv.offsets[chunk as usize] as usize, lv.counts[chunk as usize] as usize);
            decode_tile(&s, &l, level, chunk, file[at..at + n].to_vec()).unwrap()
        };
        let want = |x: u32, y: u32, b: u32| (((x + y + 10 * b) % 100) as i32 - 50) as f32;
        let t = read(0, 22);
        assert_eq!(t.len(), 1);
        assert_eq!(t[0][3 * 256 + 7], want(256 + 7, 256 + 3, 2));
        // The no-data pixel (0, 0) of band 1: NaN.
        let (c, _) = l.chunk(full, 0, 1).unwrap();
        let t = read(0, c);
        assert!(t[0][0].is_nan() && t[0][1] == want(1, 0, 1));
        // An edge tile (row 2, column 2) of the last band: its pixels, and NaN past the image.
        let (c, _) = l.chunk(full, 8, 3).unwrap();
        let t = read(0, c);
        assert_eq!(t[0][5 * 256 + 9], want(512 + 9, 512 + 5, 3));
        assert!(t[0][100 * 256 + 100].is_nan());
        // Junk chunks and indices: errors, never a panic.
        assert!(decode_tile(&s, &l, 0, 36, Vec::new()).is_err());
        let _ = decode_tile(&s, &l, 0, 35, vec![9; 7]);
        // Bands together (chunky) are still read all at once.
        let (_, l2) = layout_of(&example_with(&Example { planar: false, ..e }));
        assert!(!l2.planar && l2.chunk_bands() == 4 && l2.chunk(&l2.levels[0], 4, 2) == Some((4, 2)));
        for n in (0..file.len().min(4000)).step_by(7) {
            let _ = layout(&Sparse::default().with(0, file[..n].to_vec()));
        }
    }

    #[test]
    fn a_palette_and_class_names_come_with_the_layout() {
        let file = example_with(&Example { size: 512, tile: 256, classes: true, ..Example::default() });
        let (_, l) = layout_of(&file);
        // Drawn grey as before; the table is kept apart, for a window read as a raster.
        assert!(matches!(l.color, ColorHint::Gray));
        let table = l.palette.as_ref().unwrap();
        assert_eq!((table.len(), table[3]), (256, [3, 252, 0, 255]));
        let classes = &l.described.as_ref().unwrap().band(1).unwrap().categories;
        assert_eq!((classes[3].as_str(), classes[15].as_str()), ("Forest Formation", "Pasture"));
        assert!(l.lost.is_empty(), "{:?}", l.lost);
        let (_, plain) = layout_of(&example(512, 256));
        assert!(plain.palette.is_none() && plain.described.is_none() && plain.lost.is_empty());
        assert_eq!(colour_table(&[0; 6], 8), None, "shorter than 256 colours");
        // A table too short for its pixels is left out, and said; so are odd class items.
        let (_, lossy) = layout_of(&example_with(&Example { size: 512, tile: 256, classes: true, lossy: true, ..Example::default() }));
        assert!(lossy.palette.is_none());
        assert!(lossy.lost.iter().any(|n| n.contains("384 entries, short of the 768")), "{:?}", lossy.lost);
        let described = lossy.described.as_ref().unwrap();
        assert_eq!(described.band(1).unwrap().categories[3], "Forest Formation");
        assert!(described.lost.iter().any(|n| n.contains("1 CLASS_ item(s)")), "{:?}", described.lost);
        // A grey image's stray colour table isn't a palette (as the whole-file read has it), and a
        // palette image with no table is drawn grey and says so.
        let (_, stray) = layout_of(&example_with(&Example { size: 512, tile: 256, classes: true, stray: true, ..Example::default() }));
        assert!(stray.palette.is_none() && stray.lost.is_empty(), "{:?}", stray.lost);
        // The whole-file read of that file, whose overviews are palette images, has it so too.
        let whole = super::super::read_bytes(
            "stray.tif",
            &example_with(&Example { size: 512, tile: 256, classes: true, stray: true, ..Example::default() }),
        )
        .unwrap();
        assert!(matches!(whole.color, super::super::ColorHint::Gray) && whole.lost.is_empty(), "{:?}", whole.lost);
        // So has a whole-file read that takes one of its (palette) overviews, the full image being
        // too large.
        let bytes = example_with(&Example { size: 512, tile: 256, classes: true, stray: true, ..Example::default() });
        let reader = super::super::geotiff::reader(std::io::Cursor::new(bytes.as_slice())).unwrap();
        let small = super::super::geotiff::read_limited(reader, "stray", 100_000, None).unwrap();
        assert!(small.overview.is_some(), "an overview read");
        assert!(matches!(small.color, super::super::ColorHint::Gray) && small.lost.is_empty(), "{:?}", small.lost);
        let (_, bare) = layout_of(&example_with(&Example { size: 512, tile: 256, classes: true, no_table: true, ..Example::default() }));
        assert!(bare.palette.is_none(), "{:?}", bare.palette);
        assert_eq!(bare.lost, ["it is a palette image with no colour table: drawn grey"]);
        // GDAL's metadata tag pointing past the end of a file of known length: the layout is read,
        // the tag left out and said, as the whole-file read has it.
        let mut bad = example_with(&Example { size: 512, tile: 256, classes: true, ..Example::default() });
        let n = usize::from(u16::from_le_bytes([bad[8], bad[9]]));
        let len = u32::try_from(bad.len()).unwrap();
        let entry = (0..n).map(|k| 10 + k * 12).find(|&e| bad[e..e + 2] == [0x80, 0xA4]).unwrap();
        bad[entry + 8..entry + 12].copy_from_slice(&(len + 1000).to_le_bytes());
        let Parse::Done(l) = layout(&Sparse::default().with_len(u64::from(len)).with(0, bad)).unwrap() else { panic!("not read") };
        let said: Vec<&str> = l.lost.texts().chain(l.described.iter().flat_map(|d| d.lost.texts())).collect();
        assert!(said.iter().any(|x| x.contains("band and class names and wavelengths are left out")), "{said:?}");
    }

    /// A GeoTIFF in strips (#2592) is laid out as tiles as wide as the image and a strip's rows
    /// tall: each decodes to its rows, the last strip's rows past the image NaN.
    #[test]
    fn strips_are_tiles_as_wide_as_the_image() {
        let file = example_strips(37, 11, 4);
        let Parse::Done(l) = layout(&Sparse::default().with(0, file.clone())).unwrap() else { panic!("not read in place") };
        let full = &l.levels[0];
        assert!(l.strips && !l.planar);
        assert_eq!((l.levels.len(), full.width, full.height, full.tile_width, full.tile_height, full.tiles()), (1, 37, 11, 37, 4, 3));
        assert_eq!((l.data_type, l.bands, l.transform.origin_x, l.transform.pixel_width), ("Int16", 1, 10.0, 0.01));
        // The header read whole, as a small file's first read is: its IFD comes after the strips.
        let header = Sparse::default().with(0, file.clone());
        assert!(u32::from_le_bytes(file[4..8].try_into().unwrap()) as u64 > full.offsets[2]);
        for strip in 0..3u32 {
            let (at, n) = (full.offsets[strip as usize] as usize, full.counts[strip as usize] as usize);
            let bands = decode_tile(&header, &l, 0, strip, file[at..at + n].to_vec()).unwrap();
            for (i, v) in bands[0].iter().enumerate() {
                let (x, y) = (i as u32 % 37, strip * 4 + i as u32 / 37);
                if y < 11 {
                    assert_eq!(*v, (7 * x as i32 - 3 * y as i32) as f32, "cell ({x}, {y})");
                } else {
                    assert!(v.is_nan(), "row {y} is past the image");
                }
            }
        }
        // A file RustGIS writes, in strips too, and one strip for the whole image.
        let own = crate::raster::geotiff::tests_support::strip_tiff();
        assert!(matches!(layout(&Sparse::default().with(0, own)).unwrap(), Parse::Done(l) if l.strips));
        let one = example_strips(5, 3, 100);
        assert!(matches!(layout(&Sparse::default().with(0, one)).unwrap(), Parse::Done(l) if l.levels[0].tile_height == 3));
    }

    /// Strips too large to decode one at a time are read whole, as before, and said so.
    #[test]
    fn strips_too_large_to_read_in_place_are_read_whole() {
        let mut file = example_strips(16, 8, 8);
        // The image made 1,048,576 rows tall, in one strip of them all: 64 MiB once read.
        let ifd = u32::from_le_bytes(file[4..8].try_into().unwrap()) as usize;
        let n = u16::from_le_bytes(file[ifd..ifd + 2].try_into().unwrap()) as usize;
        for e in (0..n).map(|i| ifd + 2 + i * 12) {
            let tag = u16::from_le_bytes(file[e..e + 2].try_into().unwrap());
            if tag == 257 || tag == 278 {
                assert_eq!(u16::from_le_bytes(file[e + 2..e + 4].try_into().unwrap()), 4, "tag {tag} is a LONG");
                file[e + 8..e + 12].copy_from_slice(&(1u32 << 20).to_le_bytes());
            }
        }
        let Parse::NotTiled(why) = layout(&Sparse::default().with(0, file)).unwrap() else { panic!("read in place") };
        assert!(why.starts_with("strips of 1048576 rows take 64 MiB each") && why.contains("too large to read in place"), "{why}");
    }

    #[test]
    fn rotated_images_and_junk_are_refused() {
        assert!(is_tiff(b"II*\0") && is_tiff(b"MM\0+") && !is_tiff(b"PK\x03\x04"));
        // A rotated image is read whole, and turned north-up then (issue #251).
        let m = [30.0, 5.0, 0.0, 400_000.0, 3.0, -30.0, 0.0, 5_000_000.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 1.0];
        let rotated = crate::raster::geotiff::tests_support::matrix_tiff(m, false);
        assert!(matches!(layout(&Sparse::default().with(0, rotated)).unwrap(), Parse::NotTiled(_)));
        // Every truncation of a COG: a range asked for, an error, never a panic.
        let file = example(512, 256);
        for n in 0..300 {
            let _ = layout(&Sparse::default().with(0, file[..n].to_vec()));
        }
        let _ = layout(&Sparse::default().with(0, b"II*\0\xff\xff\xff\x7f".to_vec()));
    }

    #[test]
    fn every_band_whatever_the_photometric_interpretation_says() {
        let want = |b: u32| ((300 + 10 * b) % 256) as f32;
        let e = Example { size: 300, tile: 128, ..Example::default() };
        // Grey, as remote sensing images mostly are: eight bands (a WorldView multispectral image),
        // interleaved or stored apart; a panchromatic one; a pan band with alpha.
        for planar in [false, true] {
            let (l, v) = pixel(&example_with(&Example { bands: 8, planar, ..e }), 150, 150);
            assert_eq!((l.bands, &l.color), (8, &ColorHint::Gray));
            assert_eq!(v, (0..8).map(want).collect::<Vec<_>>());
        }
        let (l, v) = pixel(&example_with(&Example { bands: 1, ..e }), 150, 150);
        assert_eq!((l.bands, &l.color, v), (1, &ColorHint::Gray, vec![want(0)]));
        let (l, v) = pixel(&example_with(&Example { bands: 2, alpha: true, ..e }), 150, 150);
        assert_eq!((l.bands, &l.color, v), (2, &ColorHint::GrayAlpha, vec![want(0), want(1)]));
        // RGB: three bands, with alpha, and with bands past the colour ones (RGB and near-infrared,
        // seven bands), which the decoder alone leaves out or refuses: every band, the first three
        // red, green and blue.
        for (bands, alpha) in [(3, false), (4, true), (4, false), (7, false), (5, true)] {
            for planar in [false, true] {
                let file = example_with(&Example { bands, alpha, planar, photometric: 2, ..e });
                let (l, v) = pixel(&file, 150, 150);
                assert_eq!((l.bands, &l.color), (usize::from(bands), &ColorHint::Rgb { alpha }), "{bands} bands, alpha {alpha}");
                assert_eq!(v, (0..u32::from(bands)).map(want).collect::<Vec<_>>(), "{bands} bands, alpha {alpha}, planar {planar}");
            }
        }
        // A palette image: its values, drawn grey, with its colour table apart.
        let (l, v) = pixel(&example_with(&Example { classes: true, ..e }), 150, 150);
        let table = l.palette.as_ref().unwrap();
        assert_eq!((&l.color, table.len(), table[44], v), (&ColorHint::Gray, 256, [44, 211, 0, 255], vec![want(0)]));
    }

    /// A GeoTIFF file is read as the same image read in place is: every band, whatever its
    /// PhotometricInterpretation says, coloured alike.
    #[test]
    fn files_have_every_band_a_cog_has() {
        let e = Example { size: 300, tile: 128, ..Example::default() };
        for (bands, alpha, photometric) in [(8, false, 1), (2, true, 1), (4, true, 2), (4, false, 2), (7, false, 2), (5, true, 2)] {
            for planar in [false, true] {
                let file = example_with(&Example { bands, alpha, planar, photometric, ..e });
                let (l, v) = pixel(&file, 150, 150);
                let r = crate::raster::geotiff::read(std::io::Cursor::new(&file), "f").unwrap();
                let read: Vec<f32> = (0..r.band_count()).map(|b| r.value(b, 150, 150).unwrap()).collect();
                assert_eq!((r.band_count(), &r.color, read), (l.bands, &l.color, v), "{bands} bands, photometric {photometric}");
            }
        }
    }

    /// A file holding an RGB image with more bands and a grey overview: the full image's word
    /// goes, whichever image is read, as a palette file's does.
    #[test]
    fn a_file_mixing_grey_and_rgb_images_goes_by_the_full_image() {
        let e = Example { size: 300, tile: 128, bands: 4, photometric: 2, ..Example::default() };
        let mut file = example_with(&e);
        // The coarsest overview's PhotometricInterpretation (tag 262, one short) from RGB to grey.
        let entry = [0x06, 0x01, 0x03, 0x00, 0x01, 0x00, 0x00, 0x00, 0x02, 0x00];
        let at: Vec<usize> = (0..file.len().saturating_sub(entry.len())).filter(|&i| file[i..i + entry.len()] == entry).collect();
        assert_eq!(at.len(), 3, "the full image and its overviews");
        file[at[2] + 8] = 1;
        let (l, _) = pixel(&file, 150, 150);
        assert_eq!((l.bands, &l.color), (4, &ColorHint::Rgb { alpha: false }));
        let r = crate::raster::geotiff::read(std::io::Cursor::new(&file), "mixed").unwrap();
        assert_eq!((r.band_count(), &r.color), (4, &ColorHint::Rgb { alpha: false }));
        let small = crate::raster::geotiff::read_limited(
            crate::raster::geotiff::reader(std::io::Cursor::new(&file)).unwrap(),
            "mixed",
            30_000,
            None,
        )
        .unwrap();
        assert_eq!((small.width, small.band_count(), &small.color), (75, 4, &ColorHint::Rgb { alpha: false }));
    }
    /// Pixel (x, y)'s value in every band of an example's full image, read a tile at a time.
    fn pixel(file: &[u8], x: u32, y: u32) -> (Box<Layout>, Vec<f32>) {
        let (s, l) = layout_of(file);
        let lv = &l.levels[0];
        let tile = (y / lv.tile_height) * lv.across() + x / lv.tile_width;
        let at = ((y % lv.tile_height) * lv.tile_width + x % lv.tile_width) as usize;
        let values = (0..l.bands)
            .map(|b| {
                let (chunk, i) = l.chunk(lv, tile, b).unwrap();
                let (o, n) = (lv.offsets[chunk as usize] as usize, lv.counts[chunk as usize] as usize);
                decode_tile(&s, &l, 0, chunk, file[o..o + n].to_vec()).unwrap()[i][at]
            })
            .collect();
        (l, values)
    }

    /// A tile decoded in physical units is scaled as a raster read from the file is: by its
    /// band's pair (a sidecar's over the file's own), NaN and counted where it lands on the no-data
    /// value, and not at all for a palette image, a file with alpha, or when not asked.
    #[test]
    fn a_tile_is_scaled_as_the_raster_is() {
        use super::super::pam::{Pam, PamBand, Scaling};
        let file = example_with(&Example { size: 32, tile: 16, no_overviews: true, ..Example::default() });
        let s = Sparse::default().with(0, file.clone());
        let Ok(Parse::Done(mut l)) = layout(&s) else { panic!("not a COG") };
        let (at, n) = (l.levels[0].offsets[0] as usize, l.levels[0].counts[0] as usize);
        let tile = |l: &Layout, scalings: &[Option<Scaling>]| decode_tile_as(&s, l, 0, 0, file[at..at + n].to_vec(), scalings).unwrap();
        let stored = tile(&l, &[]);
        assert!(tile_scalings(&l, None).is_empty());
        let pair = |scale, offset| Pam { bands: vec![PamBand { band: 1, scale, offset, ..PamBand::default() }], ..Pam::default() };
        l.described = Some(pair(Some(0.5), Some(1.0)));
        assert_eq!(decode_tile_counted(&s, &l, 0, 0, file[at..at + n].to_vec()).unwrap(), stored);
        let scalings = tile_scalings(&l, None);
        assert_eq!(scalings, [Some(Scaling { scale: 0.5, offset: 1.0 })]);
        let scaled = tile(&l, &scalings);
        let expected: Vec<f32> = stored.bands[0].iter().map(|v| v * 0.5 + 1.0).collect();
        assert_eq!(scaled.bands[0], expected);
        assert!(scaled.rounded.is_empty() && scaled.landed == 0);
        // A sidecar's pair replaces the file's, a scale of 1 included.
        assert_eq!(tile_scalings(&l, Some(&pair(Some(2.0), None))), [Some(Scaling { scale: 2.0, offset: 0.0 })]);
        assert_eq!(tile_scalings(&l, Some(&pair(Some(1.0), None))), [None]);
        // Its cell (3, 0) holds 3 (as do the 3 others where x + y is 3): with no-data 2.5, 3 × 0.5 + 1
        // lands on it, and is no data, counted.
        l.nodata = Some(2.5);
        let landed = tile(&l, &scalings);
        assert!(landed.bands[0][3].is_nan() && landed.bands[0][4] == 3.0, "{:?}", &landed.bands[0][..5]);
        assert_eq!(landed.landed, 4);
        l.nodata = None;
        l.palette = Some(vec![[0, 0, 0, 255]; 256]);
        assert_eq!(tile_scalings(&l, None), [None]);
    }
}
