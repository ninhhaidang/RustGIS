//! Bounded full-resolution windows for Zonal Statistics.
use std::{cell::RefCell, ops::Range};

use rustgis_analysis::{
    control,
    rasterops::{ZoneBlock, ZoneRaster, ZoneWindow},
};
use rustgis_data::{progress, raster::GeoTransform};

use super::super::{gp, in_blocks, workflows};

/// Resolves a local TIFF before the ordinary tool raster read. A striped TIFF uses the held
/// pixels, whether it was linked as an in-place layer or opened directly from an overview.
pub(super) fn prepare(
    layer: Option<&rustgis_map::Layer>,
    messages: &mut Vec<String>,
    losses: &mut Vec<rustgis_data::loss::LossMessage>,
) -> Result<(Option<Source>, bool), String> {
    let Some(layer) = layer.filter(|l| l.is_raster()) else { return Ok((None, false)) };
    let input = workflows::Input::of_layer(layer)?;
    if let Some(reading) = in_blocks::project_candidate(&input) {
        reading.check_original()?;
        if let Some(chunk) = in_blocks::project_read(&reading)? {
            return Ok((Some(Source::open(reading, chunk)?), true));
        }
    } else if !input.holds_local_tiff_overview() {
        return Ok((None, false));
    }
    let (plain, lost) = gp::tiled_read_said(&[gp::ReadNote::of(input.layer_name(), input.held())], "the tool's");
    messages.extend(plain);
    losses.extend(lost);
    Ok((None, true))
}

pub(super) struct Source {
    reading: in_blocks::Reading,
    chunk: (u32, u32),
    grid: GeoTransform,
    note: RefCell<gp::ReadNote>,
}

impl Source {
    pub(super) fn open(reading: in_blocks::Reading, chunk: (u32, u32)) -> Result<Self, String> {
        // Verify a tile fits before projecting any zones or decoding pixels.
        in_blocks::WindowBlocks::new(&reading, chunk, 0..1, 0..1, 1, 0)?;
        let grid = reading.window_grid()?;
        let note = RefCell::new(gp::ReadNote::rounded(reading.layer(), 0));
        Ok(Self { reading, chunk, grid, note })
    }

    pub(super) fn note(&self) -> gp::ReadNote {
        self.note.borrow().clone()
    }

    pub(super) fn layer(&self) -> &str {
        self.reading.layer()
    }
}

impl ZoneRaster for Source {
    fn grid(&self) -> (GeoTransform, (u32, u32)) {
        (self.grid, self.reading.full())
    }

    fn visit(&self, window: ZoneWindow, block: &mut ZoneBlock<'_>) -> Result<(), String> {
        self.visit_union(&[window], block)
    }

    fn visit_union(&self, windows: &[ZoneWindow], block: &mut ZoneBlock<'_>) -> Result<(), String> {
        let (cw, ch) = self.chunk;
        let (width, height) = self.reading.full();
        let tiles = |range: &Range<u32>, size| range.start / size..range.end.div_ceil(size);
        let mut strips: Vec<_> = windows.iter().map(|(_, rows)| tiles(rows, ch)).collect();
        merge_ranges(&mut strips);
        progress::begin(strips.iter().map(Range::len).fold(0_usize, usize::saturating_add));
        let mut columns = Vec::new();
        for y in strips.into_iter().flatten() {
            progress::check().map_err(|e| e.to_string())?;
            let rows = y * ch..y.saturating_add(1).saturating_mul(ch).min(height);
            columns.clear();
            columns.extend(windows.iter().filter(|(_, r)| r.start < rows.end && rows.start < r.end).map(|(c, _)| tiles(c, cw)));
            merge_ranges(&mut columns);
            for run in &columns {
                // Read adjacent tiles together so the TIFF decoder can share the work.
                const TILES_PER_WINDOW: u32 = 16;
                for x in run.clone().step_by(TILES_PER_WINDOW as usize) {
                    let cols = x * cw..x.saturating_add(TILES_PER_WINDOW).min(run.end).saturating_mul(cw).min(width);
                    let windows = in_blocks::WindowBlocks::new(&self.reading, self.chunk, cols, rows.clone(), ch, 0)?;
                    if windows.strips().any(|r| r != rows)
                        || windows.columns().any(|c| c.start % cw != 0 || (c.end != width && c.end % cw != 0))
                    {
                        return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded
                            .message("A whole TIFF tile does not fit in the Zonal Statistics window. Retile it with smaller tiles."));
                    }
                    for cols in windows.columns() {
                        progress::check().map_err(|e| e.to_string())?;
                        control::uncounted(|| {
                            let (part, _held, losses) = self.reading.unmeasured_window([cols.start, rows.start, cols.end, rows.end])?;
                            self.note.borrow_mut().add_part(&part.raster, losses, false);
                            block(&part.raster, part.at, cols, rows.clone())
                        })?;
                    }
                }
            }
            progress::step(1).map_err(|e| e.to_string())?;
        }
        Ok(())
    }
}

/// Sort and coalesce half-open tile intervals in place.
fn merge_ranges(ranges: &mut Vec<Range<u32>>) {
    ranges.sort_unstable_by_key(|r| r.start);
    let mut merged = 0_usize;
    for i in 0..ranges.len() {
        let Some(range) = ranges.get(i).cloned() else { break };
        if let Some(last) = merged.checked_sub(1_usize).and_then(|j| ranges.get_mut(j))
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else if let Some(slot) = ranges.get_mut(merged) {
            *slot = range;
            merged += 1;
        }
    }
    ranges.truncate(merged);
}
