//! Full-resolution Project Raster for local TIFFs read in place.
use std::path::{Path, PathBuf};

use rustgis_analysis::{control, warp};
use rustgis_data::loss::{LossCode, Note};
use rustgis_data::raster::{ColorHint, Raster, cogwrite};
use rustgis_data::{DataError, memory, progress};
use serde_json::json;

use super::super::{gp, in_blocks, workflows::Made};
use super::{GridSpec, Notes, alpha_nodata_note, resampled_classes, with_notes};

pub(super) fn run(
    reading: &in_blocks::Reading,
    chunk: (u32, u32),
    spec: GridSpec,
    mut notes: Notes,
    method: warp::Method,
    name: String,
    path: Option<String>,
    folder: Option<PathBuf>,
) -> Result<Made, String> {
    let mut read_note = gp::ReadNote::rounded(reading.layer(), 0);
    let make = || {
        let first_chunk = pixels(chunk.0, chunk.1, reading.held().band_count()).saturating_mul(16);
        if !in_blocks::affordable(first_chunk) {
            return Err(budget_error("one input TIFF tile exceeds the memory budget"));
        }
        // A window keeps native pixels and full-grid placement even where its own
        // geographic extent is empty (for example, an orthographic raster's corner).
        let (first, first_held, _) = control::uncounted(|| reading.window([0, 0, 1, 1]))?;
        let source = &first.raster;
        let transform = first.grid.0;
        let grid = spec.finish_on(
            &mut notes,
            |crs| warp::footprint_on(source, crs, transform, reading.full()).map(|(bounds, pixel)| (bounds, Some(pixel))),
            warp::Grid::snapped_for_stream,
        )?;
        let (w, h) = (grid.width as u32, grid.height as u32);
        let projection = warp::BlockProjection::new(source, transform, reading.full(), &grid, method)?;
        let template = projection.template(source, name.clone())?;
        let bands = template.band_count();
        if !in_blocks::streams(bands) {
            return Err(format!("the result's {bands} bands don't fit in a TIFF tile: project fewer bands at a time"));
        }
        let stream = in_blocks::stream_peak(w, h, bands);
        let row = pixels(w, h.min(cogwrite::TILE), bands).saturating_mul(4);
        let tile = pixels(w.min(cogwrite::TILE), h.min(cogwrite::TILE), bands).saturating_mul(4);
        let base = stream.saturating_add(row).saturating_add(tile);
        let budget = memory::planned(rustgis_data::raster::samples_floor().saturating_mul(4), usize::MAX, 1) as u64;
        if base >= budget || !in_blocks::affordable(base) {
            return Err(budget_error("the output's tile rows exceed the memory budget"));
        }
        let mut blocks = Blocks { reading, projection, template, chunk, room: budget - base };
        let used = method.used_on(source);
        notes.extend(
            resampled_classes(source, &blocks.template, used.id())
                .map(|text| (Note::loss(LossCode::DroppedClassNames, text.english()), false)),
        );
        drop((first, first_held));
        // Cubic clamps overshoot to the whole band's valid range, not the local window's.
        let ranges = if used == warp::Method::Sample(warp::Resampling::Cubic) { Some(blocks.ranges(&mut read_note)?) } else { None };
        let _held = memory::Holding::of(base);
        let palette_nodata = blocks.palette_nodata(w, h)?;
        let old_nodata = blocks.template.nodata;
        let palette = matches!(blocks.template.color, ColorHint::Palette(_));
        if palette {
            blocks.template.data_type = "UInt8".into();
            blocks.template.nodata = palette_nodata;
        }
        let requires_nan = blocks.template.nodata.is_none()
            && (matches!(blocks.template.color, ColorHint::Rgb { alpha: false }) && bands > 3
                || blocks.template.bands.iter().any(|b| !b.classes.is_empty()));
        let mut samples = if !palette && requires_nan { cogwrite::Samples::Floats } else { cogwrite::Samples::Source };
        let (dest, staged, (cog, overview)) = loop {
            let before = read_note.clone();
            let mut needs_floats = false;
            let write = |sink: &mut std::io::BufWriter<std::fs::File>| {
                blocks.write(w, h, ranges.as_deref(), old_nodata, samples, &mut read_note, &mut needs_floats, sink)
            };
            let staged = match &path {
                Some(path) => rustgis_data::io::stage_streamed(Path::new(path), write)
                    .map(|(staged, written)| (PathBuf::from(path), staged, written))
                    .map_err(|e| in_blocks::write_error(&e, path)),
                None => {
                    let folder = folder.as_deref().ok_or("a results folder is required")?;
                    in_blocks::write_new(folder, &name, write)
                }
            };
            // Staging returns the integer row refusal before its final file sync.
            if needs_floats && !palette && samples == cogwrite::Samples::Source {
                progress::check().map_err(|e| e.to_string())?;
                samples = cogwrite::Samples::Floats;
                read_note = before;
                continue;
            }
            break staged?;
        };
        let output = overview.as_ref().ok_or("the result's overview wasn't kept")?;
        let e = output.extent();
        let info = json!({
            "name": name, "crs": grid.crs.label(), "resampling": used.id(), "width": w, "height": h, "bands": bands,
            "cellSize": [grid.cell_x, grid.cell_y], "corner": [grid.min_x, grid.max_y], "extent": [e.min_x, e.min_y, e.max_x, e.max_y],
            "cog": {"overviews": cog.levels.len().saturating_sub(1), "bigTiff": cog.big, "bytes": cog.bytes},
        });
        let mut written = read_notes(&read_note);
        written.extend(alpha_nodata_note(&blocks.template, &name).map(|text| Note::loss(LossCode::ChangedRepaired, text)));
        if let Some(loss) = blocks.template.copyright.as_deref().and_then(rustgis_data::raster::tag_text_loss) {
            written.push(loss.prefixed(&dest.display().to_string()));
        }
        if let Some(alpha) = super::alpha_band(&blocks.template)
            .filter(|_| output.data_type.starts_with("Float") && rustgis_data::raster::alpha_max(&blocks.template.data_type) > 1.0)
        {
            let text = crate::notice_text::NoticeText::format(
                "{path}: {type} pixels written as Float32, with alpha in band {band} divided by {divisor} to keep its opacity",
                [
                    ("path", dest.display().to_string().into()),
                    ("type", blocks.template.data_type.clone().into()),
                    ("band", (alpha + 1).to_string().into()),
                    ("divisor", rustgis_data::raster::alpha_max(&blocks.template.data_type).to_string().into()),
                ],
            )
            .english();
            written.push(Note::loss(LossCode::ChangedAlphaScale, text));
        }
        let mut said = std::mem::take(&mut notes);
        said.extend(written.into_iter().map(|n| (n, false)));
        let then: super::super::workflows::Then = Box::new(|s, v| {
            let id = v.get("layer").and_then(serde_json::Value::as_u64).and_then(|id| u32::try_from(id).ok());
            if let Some(layer) = id.and_then(|id| s.map().layer(id))
                && let Some(o) = v.as_object_mut()
            {
                o.insert("name".into(), json!(layer.name));
            }
        });
        in_blocks::file_layer_with_info(
            name,
            &dest,
            staged,
            overview,
            "projected in blocks at full resolution",
            said,
            Some(info),
            Some(then),
        )
    };
    let made = make();
    made.map_err(|e| {
        notes.extend(read_notes(&read_note).into_iter().map(|n| (n, false)));
        with_notes(e, &notes)
    })
}

fn read_notes(note: &gp::ReadNote) -> Vec<Note> {
    let (plain, losses) = gp::tiled_read_said(std::slice::from_ref(note), "its");
    plain.into_iter().map(Note::plain).chain(losses.into_iter().map(|loss| Note::loss(loss.code, loss.text))).collect()
}

fn pixels(w: u32, h: u32, bands: usize) -> u64 {
    u64::from(w).saturating_mul(u64::from(h)).saturating_mul(bands as u64)
}

fn budget_error(reason: &str) -> String {
    rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!("{reason}. Use a larger cell size or a smaller extent."))
}

struct Blocks<'a, 'g> {
    reading: &'a in_blocks::Reading,
    projection: warp::BlockProjection<'g>,
    template: Raster,
    chunk: (u32, u32),
    room: u64,
}

impl Blocks<'_, '_> {
    fn read_room(&self, window: [u32; 4], mode_cell: usize, width: u32) -> Option<usize> {
        let [x0, y0, x1, y1] = window;
        let bands = self.reading.held().band_count();
        let (cw, ch) = self.chunk;
        let covered = |start: u32, end: u32, chunk: u32| u64::from(end.div_ceil(chunk) - start / chunk) * u64::from(chunk);
        let tiles = covered(x0, x1, cw).saturating_mul(covered(y0, y1, ch)).saturating_mul(bands as u64);
        // Decoded samples, their float representation and codec scratch.
        let room = self.room.checked_sub(tiles.saturating_mul(16))?;
        let mode = mode_cell.saturating_mul(warp::mode_samples_per_pixel(bands)).saturating_mul(4);
        let scratch = mode.saturating_add((width as usize + 1).saturating_mul(56));
        let available = usize::try_from(room).unwrap_or(usize::MAX).min(memory::thread_scratch());
        if scratch > available || !self.reading.part_fits(x1 - x0, y1 - y0) {
            return None;
        }
        Some(available.saturating_sub(scratch))
    }

    fn ranges(&self, note: &mut gp::ReadNote) -> Result<Vec<(f64, f64)>, String> {
        let (w, h) = self.reading.full();
        let mut ranges = vec![(f64::INFINITY, f64::NEG_INFINITY); self.reading.held().band_count()];
        let (cw, ch) = self.chunk;
        progress::begin((w.div_ceil(cw) as usize).saturating_mul(h.div_ceil(ch) as usize));
        for y in (0..h).step_by(ch as usize) {
            for x in (0..w).step_by(cw as usize) {
                progress::check().map_err(|e| e.to_string())?;
                let window = [x, y, x.saturating_add(cw).min(w), y.saturating_add(ch).min(h)];
                self.read_room(window, 0, 0).ok_or_else(window_budget)?;
                let (part, _held, losses) = control::uncounted(|| self.reading.window(window))?;
                note.add_part(&part.raster, losses, true);
                for (range, band) in ranges.iter_mut().zip(&part.raster.bands) {
                    if band.stats.count > 0 {
                        range.0 = range.0.min(band.stats.min);
                        range.1 = range.1.max(band.stats.max);
                    }
                }
                progress::step(1).map_err(|e| e.to_string())?;
            }
        }
        // An empty band's whole-raster statistics have a zero range.
        ranges.iter_mut().filter(|(min, max)| min > max).for_each(|r| *r = (0.0, 0.0));
        Ok(ranges)
    }

    /// Byte palettes with empty output cells need a code unused by the projected pixels.
    /// The whole writer uses this same rule. A bounded prepass finds the code without
    /// retaining the output when the input's type or no-data cannot supply one.
    fn palette_nodata(&self, w: u32, h: u32) -> Result<Option<f64>, String> {
        let nodata = self.template.nodata;
        let byte_nodata = nodata.filter(|v| cogwrite::PixelType::UInt8.holds_nodata(*v));
        let known = self.template.data_type == "UInt8" && byte_nodata.is_some();
        if !matches!(self.template.color, ColorHint::Palette(_)) || known {
            return Ok(nodata);
        }
        let mut used = [false; 256];
        let mut holes = false;
        self.each_strip(w, h, None, &mut gp::ReadNote::rounded(self.reading.layer(), 0), |strip| {
            for row in strip.iter().flat_map(|band| band.chunks(w as usize)) {
                for &v in row {
                    if v.is_nan() || nodata.is_some_and(|d| v == d as f32) {
                        holes = true;
                    } else if (0.0..=255.0).contains(&v) && v.fract() == 0.0 {
                        if let Some(taken) = used.get_mut(v as usize) {
                            *taken = true;
                        }
                    } else {
                        return Err(DataError::Format(
                            "a palette raster's indexes must be whole numbers from 0 to 255 to keep its colour table".into(),
                        ));
                    }
                }
                progress::check()?;
            }
            Ok(())
        })
        .map_err(|e| e.to_string())?;
        if !holes || byte_nodata.is_some() {
            return Ok(byte_nodata);
        }
        let unused = used
            .iter()
            .position(|&taken| !taken)
            .ok_or("the palette's 256 indexes are all used, so none is left for the cells with no value")?;
        Ok(Some(unused as f64))
    }

    fn write(
        &self,
        w: u32,
        h: u32,
        ranges: Option<&[(f64, f64)]>,
        old_nodata: Option<f64>,
        samples: cogwrite::Samples,
        note: &mut gp::ReadNote,
        needs_floats: &mut bool,
        sink: &mut std::io::BufWriter<std::fs::File>,
    ) -> Result<(cogwrite::CogInfo, Option<Raster>), DataError> {
        let mut writer = in_blocks::stream(&self.template, w, h, samples, sink)?;
        self.each_strip(w, h, ranges, note, |mut strip| {
            if let Some(old) = old_nodata.filter(|old| Some(*old) != self.template.nodata) {
                for line in strip.iter_mut().flat_map(|band| band.chunks_mut(w as usize)) {
                    for v in line {
                        if *v == old as f32 {
                            *v = f32::NAN;
                        }
                    }
                    progress::check()?;
                }
            }
            let bands: Vec<_> = strip.iter().map(Vec::as_slice).collect();
            control::uncounted(|| writer.put_bands(&bands)).inspect_err(|_| {
                *needs_floats = writer.needs_floats();
            })
        })?;
        writer.finish()
    }

    fn each_strip(
        &self,
        w: u32,
        h: u32,
        ranges: Option<&[(f64, f64)]>,
        note: &mut gp::ReadNote,
        mut each: impl FnMut(Vec<Vec<f32>>) -> Result<(), DataError>,
    ) -> Result<(), DataError> {
        let tile = cogwrite::TILE;
        progress::begin((w.div_ceil(tile) as usize).saturating_mul(h.div_ceil(tile) as usize));
        for y in (0..h).step_by(tile as usize) {
            let height = (h - y).min(tile);
            let across = w.div_ceil(tile);
            // A full strip avoids decoding the same TIFF tile for adjacent output tiles.
            // With a wide, curved footprint, narrower destination tiles give smaller windows.
            let strip = control::uncounted(|| self.tile([0, y, w, height], ranges, note)).map_err(DataError::of_conversion)?;
            let strip = match strip {
                Some(strip) => {
                    progress::step(across as usize)?;
                    strip
                }
                None => self.strip_in_tiles(w, y, height, ranges, note)?,
            };
            each(strip)?;
        }
        Ok(())
    }

    fn strip_in_tiles(
        &self,
        w: u32,
        y: u32,
        height: u32,
        ranges: Option<&[(f64, f64)]>,
        note: &mut gp::ReadNote,
    ) -> Result<Vec<Vec<f32>>, DataError> {
        let mut strip = (0..self.template.band_count())
            .map(|_| rustgis_data::raster::filled(w as usize, height as usize, 0.0))
            .collect::<Result<Vec<_>, _>>()?;
        let tile = cogwrite::TILE;
        for x in (0..w).step_by(tile as usize) {
            progress::check()?;
            let width = (w - x).min(tile);
            let area = [x, y, width, height];
            let data = control::uncounted(|| self.tile(area, ranges, note))
                .and_then(|data| data.ok_or_else(window_budget))
                .map_err(DataError::of_conversion)?;
            for (dest, src) in strip.iter_mut().zip(data) {
                for (line, values) in dest.chunks_exact_mut(w as usize).zip(src.chunks_exact(width as usize)) {
                    let line = line
                        .get_mut(x as usize..(x + width) as usize)
                        .ok_or_else(|| DataError::Format("projected tile outside strip".into()))?;
                    line.copy_from_slice(values);
                }
            }
            progress::step(1)?;
        }
        Ok(strip)
    }

    fn tile(&self, tile: [u32; 4], ranges: Option<&[(f64, f64)]>, note: &mut gp::ReadNote) -> Result<Option<Vec<Vec<f32>>>, String> {
        let (window, mode) = self.projection.window(tile)?;
        let Some(window) = window else { return self.projection.tile(tile, None, 0).map(Some) };
        let [_, _, width, _] = tile;
        let Some(scratch) = self.read_room(window, mode, width) else { return Ok(None) };
        let (mut part, _held, losses) = self.reading.window(window)?;
        if let Some(ranges) = ranges {
            for (band, (min, max)) in part.raster.bands.iter_mut().zip(ranges) {
                (band.stats.min, band.stats.max) = (*min, *max);
            }
        } else {
            note.add_part(&part.raster, losses, true);
        }
        let threads = rustgis_data::threads::max();
        rustgis_data::threads::within_share(threads, scratch, || self.projection.tile(tile, Some((&part.raster, part.at)), mode)).map(Some)
    }
}

fn window_budget() -> String {
    rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(
        "A projected tile needs a source window or Mode workspace larger than the memory budget. Use a finer cell size or clip the source first.",
    )
}
