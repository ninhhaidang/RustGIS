//! Clip windows too large to materialize, using the file's original grid.
use std::ops::Range;
use std::path::PathBuf;

use rustgis_analysis::{control, rasterops};
use rustgis_data::loss::{LossCode, Note};
use rustgis_data::raster::{ColorHint, Crs, PartRead, Raster, cogwrite};
use rustgis_data::{DataError, memory, progress};
use rustgis_geom::{Coord, Extent};
use serde_json::Value;

use super::super::{gp, in_blocks, workflows};
use super::clip_window;

pub(super) struct Clip {
    reading: in_blocks::Reading,
    allowed: Result<(), String>,
    may_write: bool,
    folder: Result<PathBuf, String>,
}

impl Clip {
    pub(super) fn plan(s: &crate::Session, input: &workflows::Input) -> Option<Self> {
        let reading = in_blocks::project_candidate(input)?;
        Some(Self {
            allowed: reading.refused_in_script(s),
            may_write: s.admitted_file_effect("raster.process"),
            folder: in_blocks::results_folder(s),
            reading,
        })
    }

    pub(super) fn open(self) -> Result<Option<Source>, String> {
        self.reading.check_original()?;
        let Some(chunk) = in_blocks::project_read(&self.reading)? else { return Ok(None) };
        in_blocks::WindowBlocks::new(&self.reading, chunk, 0..1, 0..1, 1, 0)?;
        let (first, held, _) = control::uncounted(|| self.reading.window([0, 0, 1, 1]))?;
        Ok(Some(Source { clip: self, chunk, first, _held: held }))
    }
}

pub(super) struct Source {
    clip: Clip,
    chunk: (u32, u32),
    first: PartRead,
    _held: std::sync::Arc<memory::Holding>,
}

impl Source {
    pub(super) fn polygon(
        &self,
        from: Crs,
        polygons: &[Vec<Vec<Coord>>],
        failed: &mut Vec<usize>,
    ) -> Result<Option<rasterops::Placed>, String> {
        let (grid, w, h) = self.first.grid;
        rasterops::place_polygons(&self.first.raster, (&grid, (w, h)), from, polygons, failed)
    }

    pub(super) fn extent(&self, e: &Extent) -> Result<(Range<u32>, Range<u32>), String> {
        let (grid, w, h) = self.first.grid;
        super::grid_window(&self.first.raster, &grid, (w, h), self.first.bounds, e)
    }

    fn needs_blocks(&self, cols: &Range<u32>, rows: &Range<u32>) -> bool {
        let reading = &self.clip.reading;
        let samples = (cols.len() as u64).saturating_mul(rows.len() as u64).saturating_mul(self.first.raster.band_count() as u64);
        !reading.part_fits(cols.len() as u32, rows.len() as u32) || !in_blocks::affordable(samples.saturating_mul(12))
    }

    /// A window-thread script may clip in memory, but may not scan an oversized polygon window.
    pub(super) fn check_scan(&self, (cols, rows): (Range<u32>, Range<u32>)) -> Result<(), String> {
        if self.clip.allowed.is_err() && self.needs_blocks(&cols, &rows) {
            self.clip.allowed.clone()?;
        }
        Ok(())
    }

    /// The ordinary in-memory clip reads the exact part when the planned window fits.
    pub(super) fn read_clip(
        &self,
        input: &workflows::Input,
        (cols, rows): &(Range<u32>, Range<u32>),
        mask: Option<&rasterops::Placed>,
        name: &str,
    ) -> Result<Option<Raster>, String> {
        if self.needs_blocks(cols, rows) {
            return Ok(None);
        }
        let part = rustgis_data::raster::Part::pixels((cols.start, cols.end), (rows.start, rows.end), self.clip.reading.full())
            .ok_or("the clip has no cells")?;
        let read = input.read_part(part, 1)?;
        let Some(place) = read.place().filter(|_| read.overview.is_none()) else { return Ok(None) };
        let Some((local_cols, local_rows, corner)) = super::onto_part(&read, place, cols.clone(), rows.clone()) else { return Ok(None) };
        let mask = mask.map(|mask| mask.block_mask(cols, rows)).transpose()?;
        read.used();
        clip_window(&read, local_cols, local_rows, mask.as_deref(), corner, name.into()).map(Some)
    }

    pub(super) fn write(
        self,
        name: String,
        (cols, rows): (Range<u32>, Range<u32>),
        mask: Option<&rasterops::Placed>,
        info: Option<Value>,
        after: Option<workflows::Then>,
    ) -> Result<workflows::Made, String> {
        self.clip.allowed.clone()?;
        if !self.clip.may_write {
            return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(
                "The clip needs a results file because its window no longer fits in memory. Use a smaller extent or run the clip again.",
            ));
        }
        let folder = self.clip.folder.as_deref().map_err(Clone::clone)?;
        let grid = self.first.grid.0;
        let corner = grid.to_world(f64::from(cols.start), f64::from(rows.start));
        let mut template = clip_window(&self.first.raster, 0..1, 0..1, mask.map(|_| &[true][..]), Some(corner), name.clone())?;
        template.transform.pixel_width = grid.pixel_width;
        template.transform.pixel_height = grid.pixel_height;
        let (w, h, bands) = (cols.len() as u32, rows.len() as u32, template.band_count());
        if !in_blocks::streams(bands) {
            return Err(format!("the result's {bands} bands don't fit in a TIFF tile: clip fewer bands at a time"));
        }
        let writer_bytes = in_blocks::stream_peak(w, h, bands);
        // Include an output strip, a writer's pending full-resolution tile row, and the clipped block.
        let strip_bytes = u64::from(w).saturating_mul(u64::from(h.min(cogwrite::TILE))).saturating_mul(bands as u64).saturating_mul(12);
        if !in_blocks::affordable(writer_bytes.saturating_add(strip_bytes)) {
            return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded
                .message("The clip's output tile rows exceed the memory budget. Use a narrower clip."));
        }
        let reserved = writer_bytes.saturating_add(strip_bytes);
        let blocks = in_blocks::WindowBlocks::new(&self.clip.reading, self.chunk, cols, rows, cogwrite::TILE, reserved)?;
        let _writer = memory::Holding::of(reserved);
        let nodata = template.nodata;
        let mut discarded = None;
        let palette = matches!(template.color, ColorHint::Palette(_));
        if palette && !nodata.is_some_and(|value| cogwrite::PixelType::UInt8.holds_nodata(value)) {
            let mut used = [false; 256];
            let mut holes = false;
            self.strips(&blocks, mask, &mut gp::ReadNote::rounded(self.clip.reading.layer(), 0), |strip| {
                for &value in strip.iter().flatten() {
                    if value.is_nan() || nodata.is_some_and(|n| value == n as f32) {
                        holes = true;
                    } else if (0.0..=255.0).contains(&value) && value.fract() == 0.0 {
                        if let Some(slot) = used.get_mut(value as usize) {
                            *slot = true;
                        }
                    } else {
                        return Err(DataError::Format("palette indexes must be whole numbers from 0 to 255".into()));
                    }
                }
                Ok(())
            })
            .map_err(|e| e.to_string())?;
            template.nodata = if holes {
                let free = used
                    .iter()
                    .enumerate()
                    .position(|(i, taken)| !taken && template.bands.first().is_none_or(|b| b.classes.get(i).is_none_or(String::is_empty)))
                    .ok_or("the palette has no unused byte index for NoData")?;
                discarded = nodata.map(|v| v as f32);
                Some(free as f64)
            } else {
                None
            };
            template.data_type = "UInt8".into();
        }
        let layer = self.clip.reading.layer();
        let mut samples = cogwrite::Samples::Source;
        let mut note = gp::ReadNote::rounded(layer, 0);
        let (dest, staged, (_, overview)) = loop {
            let mut retry = false;
            let result = in_blocks::write_new(folder, &name, |sink| {
                let mut stream = in_blocks::stream(&template, w, h, samples, sink)?;
                self.strips(&blocks, mask, &mut note, |mut values| {
                    if let Some(old) = discarded {
                        for value in values.iter_mut().flatten() {
                            if *value == old {
                                *value = f32::NAN;
                            }
                        }
                    }
                    let bands = values.iter().map(Vec::as_slice).collect::<Vec<_>>();
                    control::uncounted(|| stream.put_bands(&bands)).inspect_err(|_| retry = stream.needs_floats())
                })?;
                stream.finish()
            });
            if retry && !palette && samples == cogwrite::Samples::Source {
                progress::check().map_err(|e| e.to_string())?;
                samples = if bands == 1 && template.bands.first().is_some_and(|b| !b.classes.is_empty()) {
                    cogwrite::Samples::Classes
                } else {
                    cogwrite::Samples::Floats
                };
                note = gp::ReadNote::rounded(layer, 0);
            } else {
                break result?;
            }
        };
        let (plain, losses) = gp::tiled_read_said(&[note], "its");
        let mut said: Vec<_> = plain
            .into_iter()
            .map(Note::plain)
            .chain(losses.into_iter().map(|l| Note::loss(l.code, l.text)))
            .map(|note| (note, false))
            .collect();
        if let Some(text) = super::alpha_nodata_note(&template, &name) {
            said.push((Note::loss(LossCode::ChangedRepaired, text), false));
        }
        if let Some(alpha) = super::alpha_band(&template).filter(|_| {
            overview.as_ref().is_some_and(|r| r.data_type.starts_with("Float"))
                && rustgis_data::raster::alpha_max(&template.data_type) > 1.0
        }) {
            let text = crate::notice_text::NoticeText::format(
                "{path}: {type} pixels written as Float32, with alpha in band {band} divided by {divisor} to keep its opacity",
                [
                    ("path", dest.display().to_string().into()),
                    ("type", template.data_type.clone().into()),
                    ("band", (alpha + 1).to_string().into()),
                    ("divisor", rustgis_data::raster::alpha_max(&template.data_type).to_string().into()),
                ],
            )
            .english();
            said.push((Note::loss(LossCode::ChangedAlphaScale, text), false));
        }
        let byte_rgb_as_float = template.data_type == "UInt8"
            && matches!(template.color, ColorHint::Rgb { .. })
            && bands >= 3
            && overview.as_ref().is_some_and(|r| r.data_type == "Float32");
        let mut made =
            in_blocks::file_layer_with_info(name, &dest, staged, overview, "clipped in blocks at full resolution", said, info, after)?;
        if byte_rgb_as_float {
            made.layer_mut().style.stretch = rustgis_map::Stretch::Custom { min: 0.0, max: 255.0, bands: None };
        }
        Ok(made)
    }

    fn strips(
        &self,
        blocks: &in_blocks::WindowBlocks,
        mask: Option<&rasterops::Placed>,
        note: &mut gp::ReadNote,
        mut each: impl FnMut(Vec<Vec<f32>>) -> Result<(), DataError>,
    ) -> Result<(), DataError> {
        progress::begin(blocks.count());
        let w = blocks.cols.len();
        for rows in blocks.strips() {
            let mut strip: Vec<Vec<f32>> = Vec::new();
            for cols in blocks.columns() {
                progress::check()?;
                let part = control::uncounted(|| -> Result<_, String> {
                    let (part, _held, losses) = self.clip.reading.window([cols.start, rows.start, cols.end, rows.end])?;
                    let (x, y) = part.at;
                    let local_cols = cols.start - x..cols.end - x;
                    let local_rows = rows.start - y..rows.end - y;
                    let mask = mask.map(|mask| mask.block_mask(&cols, &rows)).transpose()?;
                    note.add_part(
                        &part.raster,
                        losses,
                        part.raster.width as usize != cols.len() || part.raster.height as usize != rows.len(),
                    );
                    clip_window(&part.raster, local_cols, local_rows, mask.as_deref(), None, String::new())
                })
                .map_err(DataError::of_conversion)?;
                let offset = (cols.start - blocks.cols.start) as usize;
                if cols.len() == w {
                    strip = part.bands.into_iter().map(|band| band.data).collect();
                } else {
                    if strip.is_empty() {
                        strip =
                            (0..part.band_count()).map(|_| rustgis_data::raster::filled(w, rows.len(), 0.0)).collect::<Result<_, _>>()?;
                    }
                    for (dst, band) in strip.iter_mut().zip(part.bands) {
                        for (row, src) in dst.chunks_exact_mut(w).zip(band.data.chunks_exact(cols.len())) {
                            let dst = row
                                .get_mut(offset..offset + cols.len())
                                .ok_or_else(|| DataError::Format("clip block outside strip".into()))?;
                            dst.copy_from_slice(src);
                        }
                    }
                }
                progress::step(1)?;
            }
            each(strip)?;
        }
        Ok(())
    }
}
