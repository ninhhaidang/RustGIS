//! Decoded tiles retained by the COG cache. Local reads keep the decoder's sample buffer.

use super::{DecodingResult, Layout, Sparse, Tile, chunk_decoder, err};
use crate::Result;
use crate::memory::{Holding, allocation_block};
use crate::raster::{Exact, Uncounted, geotiff, lerc};

#[derive(Debug)]
pub struct CachedTile {
    pixels: Pixels,
    memory: Holding,
}

#[derive(Debug)]
enum Pixels {
    Stored(Stored),
    Float(Tile),
    Absent { bands: usize, cells: usize, value: f32 },
}

#[derive(Debug)]
struct Stored {
    samples: DecodingResult,
    gaps: Option<Vec<bool>>,
    bands: usize,
    width: usize,
    height: usize,
    rows: usize,
    stride: usize,
    nodata: Option<f32>,
    exact: Option<Exact>,
    ycbcr: bool,
}

// The TIFF decoder chooses the sample type. Keep its allocation, including any spare capacity.
macro_rules! samples {
    ($buffer:expr, $values:ident, $float:ident => $body:expr) => {
        match $buffer {
            DecodingResult::U8($values) => {
                let $float = sample_float($values);
                $body
            }
            DecodingResult::I8($values) => {
                let $float = sample_float($values);
                $body
            }
            DecodingResult::U16($values) => {
                let $float = sample_float($values);
                $body
            }
            DecodingResult::I16($values) => {
                let $float = sample_float($values);
                $body
            }
            DecodingResult::U32($values) => {
                let $float = |v: u32| v as f32;
                $body
            }
            DecodingResult::I32($values) => {
                let $float = |v: i32| v as f32;
                $body
            }
            DecodingResult::U64($values) => {
                let $float = |v: u64| v as f32;
                $body
            }
            DecodingResult::I64($values) => {
                let $float = |v: i64| v as f32;
                $body
            }
            DecodingResult::F16($values) => {
                let $float = sample_float($values);
                $body
            }
            DecodingResult::F32($values) => {
                let $float = |v: f32| v;
                $body
            }
            DecodingResult::F64($values) => {
                let $float = |v: f64| v as f32;
                $body
            }
        }
    };
}

fn sample_float<T: Copy + Into<f32>>(_: &[T]) -> impl Fn(T) -> f32 {
    Into::into
}

fn allocation_bytes<T>(capacity: usize) -> usize {
    allocation_block(capacity.saturating_mul(size_of::<T>()))
}

fn vector_bytes<T>(values: &Vec<T>) -> usize {
    allocation_bytes::<T>(values.capacity())
}

impl CachedTile {
    pub fn stored(header: &Sparse, layout: &Layout, level: usize, index: u32, bytes: Vec<u8>) -> Result<Self> {
        let l = layout.levels.get(level).ok_or_else(|| err("no such level"))?;
        let mut dec = chunk_decoder(header, l, index, bytes)?;
        let (samples, gaps) = geotiff::read_chunk(&mut dec, index, &mut lerc::Table::default())?;
        let bands = layout.chunk_bands();
        let tile = if layout.planar { index % l.tiles().max(1) } else { index };
        let (col, row) = (tile % l.across().max(1), tile / l.across().max(1));
        let width = l.tile_width.max(1) as usize;
        let rows = l.height.saturating_sub(row.saturating_mul(l.tile_height)).min(l.tile_height) as usize;
        let cropped = l.width.saturating_sub(col.saturating_mul(l.tile_width)).min(l.tile_width) as usize;
        let full = width.saturating_mul(l.tile_height as usize).saturating_mul(bands);
        let stride = if geotiff::sample_count(&samples) >= full { width } else { cropped.max(1) };
        let bytes = samples!(&samples, v, _float => vector_bytes(v));
        let bytes = bytes.saturating_add(gaps.as_ref().map_or(0, |g| allocation_block(g.capacity())));
        let stored = Stored {
            samples,
            gaps,
            bands,
            width,
            height: l.tile_height as usize,
            rows,
            stride,
            nodata: layout.nodata.map(|v| v as f32),
            exact: layout.nodata_exact,
            ycbcr: bands == 3 && geotiff::is_ycbcr_jpeg(&mut dec),
        };
        Ok(Self::new(Pixels::Stored(stored), bytes))
    }

    pub fn absent(bands: usize, cells: usize, value: f32) -> Self {
        Self::new(Pixels::Absent { bands, cells, value }, 0)
    }

    fn new(pixels: Pixels, bytes: usize) -> Self {
        let memory = Holding::of(bytes.saturating_add(Self::allocation()) as u64);
        Self { pixels, memory }
    }

    fn allocation() -> usize {
        allocation_block(size_of::<Self>() + 2 * size_of::<usize>())
    }

    /// Full stored tile as planned from the IFD, including up to two buffer allocations.
    pub fn estimated_bytes(sample_bytes: usize) -> usize {
        Self::allocation().saturating_add(sample_bytes).saturating_add(2 * allocation_block(1))
    }

    /// Full padded float planes and, for a wide type, the precision flags they may carry.
    pub fn estimated_float_bytes(cells: usize, bands: usize, may_round: bool) -> usize {
        let values = uniform_planes_bytes::<f32>(bands, cells);
        let flags = if may_round { uniform_planes_bytes::<u64>(bands, cells.div_ceil(64)) } else { 0 };
        Self::allocation().saturating_add(values).saturating_add(flags)
    }

    pub fn bytes(&self) -> usize {
        self.memory.bytes() as usize
    }

    /// Samples in a band on the padded tile grid used by the painters.
    pub fn cells(&self, band: usize) -> Option<usize> {
        match &self.pixels {
            Pixels::Stored(s) => (band < s.bands).then_some(s.width * s.height),
            Pixels::Float(t) => t.bands.get(band).map(Vec::len),
            Pixels::Absent { bands, cells, .. } => (band < *bands).then_some(*cells),
        }
    }

    pub fn value(&self, band: usize, at: usize) -> Option<f32> {
        match &self.pixels {
            Pixels::Float(t) => t.bands.get(band)?.get(at).copied(),
            Pixels::Absent { bands, cells, value } => (band < *bands && at < *cells).then_some(*value),
            Pixels::Stored(s) => {
                if band >= s.bands || at >= s.width * s.height {
                    return None;
                }
                let value = match s.index(band, at) {
                    Some(i) if s.ycbcr => {
                        let i = i - band;
                        geotiff::rgb_from_ycbcr(s.sample(i), s.sample(i + 1), s.sample(i + 2)).get(band).copied().unwrap_or(f32::NAN)
                    }
                    Some(i) => s.sample(i),
                    None => f32::NAN,
                };
                Some(s.mask(value))
            }
        }
    }

    pub fn copy_values(&self, band: usize, start: usize, out: &mut [f32]) {
        match &self.pixels {
            Pixels::Float(t) => {
                if let Some(values) = t.bands.get(band).and_then(|p| p.get(start..start.saturating_add(out.len()))) {
                    out.copy_from_slice(values);
                }
            }
            Pixels::Stored(s)
                if !s.ycbcr
                    && s.gaps.is_none()
                    && out.len() <= s.stride.saturating_sub(start % s.width)
                    && let Some(i) = s.index(band, start) =>
            {
                // The normal paint path copies one run within a row. Dispatch on the
                // stored type once per run and walk only the requested band.
                samples!(&s.samples, v, float => {
                    let source = v.get(i..).unwrap_or_default().iter().step_by(s.bands);
                    let copied = source.len().min(out.len());
                    for (dest, &raw) in out.iter_mut().zip(source) {
                        *dest = s.mask(float(raw));
                    }
                    out[copied..].fill(f32::NAN);
                });
            }
            _ => {
                for (i, dest) in out.iter_mut().enumerate() {
                    *dest = self.value(band, start.saturating_add(i)).unwrap_or(f32::NAN);
                }
            }
        }
    }

    pub fn may_round(&self, band: usize) -> bool {
        match &self.pixels {
            Pixels::Float(t) => t.rounded.get(band).is_some(),
            Pixels::Stored(s) => geotiff::can_round(&s.samples),
            Pixels::Absent { .. } => false,
        }
    }

    pub fn rounded_at(&self, band: usize, at: usize) -> bool {
        match &self.pixels {
            Pixels::Float(t) => t.rounded_at(band, at),
            Pixels::Stored(s) => s.index(band, at).is_some_and(|i| !geotiff::held_exactly(&s.samples, i, Uncounted::new(s.exact, None))),
            Pixels::Absent { .. } => false,
        }
    }
}

impl Stored {
    fn mask(&self, value: f32) -> f32 {
        if self.nodata == Some(value) { f32::NAN } else { value }
    }

    fn index(&self, band: usize, at: usize) -> Option<usize> {
        let (x, y) = (at % self.width, at / self.width);
        (band < self.bands && x < self.stride && y < self.rows).then(|| (y * self.stride + x) * self.bands + band)
    }

    fn sample(&self, i: usize) -> f32 {
        if self.gaps.as_ref().and_then(|g| g.get(i)) == Some(&true) {
            return f32::NAN;
        }
        samples!(&self.samples, v, float => v.get(i).copied().map_or(f32::NAN, float))
    }
}

fn uniform_planes_bytes<T>(planes: usize, cells: usize) -> usize {
    allocation_bytes::<Vec<T>>(planes).saturating_add(planes.saturating_mul(allocation_bytes::<T>(cells)))
}

fn planes_bytes<T>(planes: &Vec<Vec<T>>) -> usize {
    planes.iter().fold(allocation_bytes::<Vec<T>>(planes.capacity()), |sum, p| sum.saturating_add(vector_bytes(p)))
}

impl From<Tile> for CachedTile {
    fn from(tile: Tile) -> Self {
        let bytes = planes_bytes(&tile.bands).saturating_add(planes_bytes(&tile.rounded));
        Self::new(Pixels::Float(tile), bytes)
    }
}

impl From<Vec<Vec<f32>>> for CachedTile {
    fn from(bands: Vec<Vec<f32>>) -> Self {
        Self::from(Tile::from(bands))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::cog::{Example, Parse, decode_tile_counted, example_strips, example_with, layout};

    #[test]
    fn estimate_covers_the_gap_mask_of_a_stored_lerc_tile() {
        let file = include_bytes!("../../../tests/data/lerc/lerc_f32_band_masks.tif");
        let header = Sparse::default().with(0, file.to_vec());
        let Parse::Done(layout) = layout(&header).unwrap() else { panic!("no tiled layout") };
        let level = &layout.levels[0];
        let (at, len) = (level.offsets[0], level.counts[0]);
        let stored = CachedTile::stored(&header, &layout, 0, 0, file[at as usize..(at + len) as usize].to_vec()).unwrap();
        assert!(matches!(&stored.pixels, Pixels::Stored(s) if s.gaps.is_some()));
        let samples = level.tile_width as usize * level.tile_height as usize * layout.chunk_bands();
        assert!(stored.bytes() > CachedTile::estimated_bytes(samples * size_of::<f32>()));
        assert!(stored.bytes() <= CachedTile::estimated_bytes(samples * level.native_sample_bytes));
    }

    #[test]
    fn stored_tiles_keep_values_and_precision_flags_with_less_memory_for_narrow_samples() {
        let defaults = Example { size: 48, tile: 32, no_overviews: true, ..Example::default() };
        let files = [
            (example_strips(31, 49, 16), true),
            (example_with(&Example { int8: true, bands: 3, planar: true, photometric: 2, ..defaults }), true),
            (example_with(&Example { wide: true, ..defaults }), false),
            (example_with(&Example { huge: true, ..defaults }), false),
        ];
        for (file, narrow) in files {
            let header = Sparse::default().with(0, file.clone());
            let Parse::Done(layout) = layout(&header).unwrap() else { panic!("no tiled layout") };
            let level = &layout.levels[0];
            let mut smaller = false;
            for (index, (&at, &len)) in level.offsets.iter().zip(&level.counts).enumerate() {
                let compressed = file[at as usize..(at + len) as usize].to_vec();
                let stored = CachedTile::stored(&header, &layout, 0, index as u32, compressed.clone()).unwrap();
                let old = decode_tile_counted(&header, &layout, 0, index as u32, compressed).unwrap();
                let sample_bytes =
                    level.tile_width as usize * level.tile_height as usize * layout.chunk_bands() * level.native_sample_bytes;
                assert!(stored.bytes() <= CachedTile::estimated_bytes(sample_bytes));
                for (band, values) in old.bands.iter().enumerate() {
                    let mut copied = vec![f32::NAN; values.len()];
                    for (start, row) in copied.chunks_mut(level.tile_width as usize).enumerate() {
                        stored.copy_values(band, start * level.tile_width as usize, row);
                    }
                    for (at, (&old_value, got)) in values.iter().zip(copied).enumerate() {
                        assert!(got == old_value || (got.is_nan() && old_value.is_nan()), "band {band}, sample {at}");
                        assert_eq!(stored.rounded_at(band, at), old.rounded_at(band, at), "band {band}, sample {at}");
                    }
                }
                let float = CachedTile::from(old);
                let cells = level.tile_width as usize * level.tile_height as usize;
                assert!(float.bytes() <= CachedTile::estimated_float_bytes(cells, layout.chunk_bands(), !narrow));
                smaller |= stored.bytes() < float.bytes() / 2;
            }
            assert!(!narrow || smaller, "an edge or byte tile should use less than half the decoded float allocation");
        }
    }
}
