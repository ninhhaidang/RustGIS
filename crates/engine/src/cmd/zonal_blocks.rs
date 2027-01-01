//! Bounded full-resolution windows for Zonal Statistics.
use std::{cell::RefCell, ops::Range};

use rustgis_analysis::{
    control,
    rasterops::{ZoneBlock, ZoneRaster},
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
        // The probe and subsequent blocks use the same bounded reader.
        in_blocks::WindowBlocks::new(&reading, chunk, 0..1, 0..1, 1, 0)?;
        let grid = control::uncounted(|| reading.window([0, 0, 1, 1]))?.0.grid.0;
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

    fn visit(&self, (cols, rows): (Range<u32>, Range<u32>), block: &mut ZoneBlock<'_>) -> Result<(), String> {
        let windows = in_blocks::WindowBlocks::new(&self.reading, self.chunk, cols, rows, self.chunk.1, 0)?;
        progress::begin(windows.count());
        for rows in windows.strips() {
            for cols in windows.columns() {
                progress::check().map_err(|e| e.to_string())?;
                control::uncounted(|| {
                    let (part, _held, losses) = self.reading.window([cols.start, rows.start, cols.end, rows.end])?;
                    // Two zones can read the same samples. The total bounds the distinct samples rounded.
                    self.note.borrow_mut().add_part(&part.raster, losses, true);
                    block(&part.raster, part.at, cols, rows.clone())
                })?;
                progress::step(1).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }
}
