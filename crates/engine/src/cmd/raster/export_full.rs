//! Export Raster of a layer that holds only an overview of its GeoTIFF on this computer: the file
//! is read again at its full size. One small enough to hold is read whole and written as any
//! raster is; a larger one is read a block at a time and written a row of tiles at a time
//! ([`cogwrite::TileStream`]), in its own pixel type.

use std::path::Path;
use std::sync::Arc;

use rustgis_data::loss::{LossCode, Note};
use rustgis_data::raster::{self, ColorHint, Raster, cogwrite};
use rustgis_map::raster::RasterLayer;
use serde_json::Value;

use super::{bands_note, export_band, export_pixels, hint_for, wrote_with_note};
use crate::cmd::exports::Wrote;
use crate::cmd::in_blocks::{self, BlockError, Reading};
use crate::cmd::workflows::{Input, noting_reads};

/// A layer's GeoTIFF, to export in place of the overview the layer holds.
pub(super) struct Full {
    input: Input,
    layer: String,
    path: String,
    size: (u32, u32),
}

/// `rl`'s file, when it is one read again at full size where the layer holds only an overview of
/// it: a GeoTIFF on this computer that was given no system, place, turn or fit of its own.
pub(in crate::cmd) fn file_of(rl: &RasterLayer) -> Option<&str> {
    let path = rl.path.as_deref().filter(|p| !p.contains("://"))?;
    let tiff = Path::new(path).extension().is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"));
    let as_filed = rl.subdataset.is_none() && rl.crs.is_none() && rl.placement.is_none() && rl.turn.is_none() && rl.georef.is_none();
    (tiff && as_filed && !rl.in_place && rl.embedded.is_none() && rl.time_zarr.is_none()).then_some(path)
}

/// The full raster of the file `rl` (called `name`) holds an overview of ([`file_of`]).
pub(super) fn of(id: u32, name: &str, rl: &RasterLayer, held: &Arc<Raster>) -> Option<Full> {
    let size = held.overview?;
    let path = file_of(rl)?;
    Some(Full {
        input: Input::of_file(id, name, held.clone(), path, rl.open_guard.clone()),
        layer: name.to_string(),
        path: path.to_string(),
        size,
    })
}

impl Full {
    /// Writes the file's full raster to `out` as `share.exportRaster`'s parameters `p` ask.
    pub(super) fn write(&self, p: &Value, cog: bool, options: Option<raster::ExportOptions>, out: &str) -> Result<Wrote, String> {
        let held = self.input.held().clone();
        let (bi, every) = export_band(p, &held, cog)?;
        if in_blocks::too_large(&self.input).is_none() {
            let (read, notes) = noting_reads(|| self.input.read());
            let read = read?;
            if read.raster.overview.is_none() {
                let mut wrote = export_pixels(&read.raster, bi, every, cog, options, out, None)?;
                for note in notes {
                    wrote.notes.push(note);
                }
                return Ok(wrote);
            }
        }
        self.stream(&held, bi, every, cog, options, out)
    }

    fn stream(
        &self,
        held: &Raster,
        bi: usize,
        every: bool,
        cog: bool,
        options: Option<raster::ExportOptions>,
        out: &str,
    ) -> Result<Wrote, String> {
        let (name, (fw, fh)) = (&self.layer, self.size);
        let too_many = format!("{name}: its full {fw} × {fh} pixels are too many to hold at once");
        if cog {
            return Err(format!(
                "{too_many} for a cloud-optimised GeoTIFF: leave out cog (the file is still tiled, with overviews), or clip it to a smaller area first"
            ));
        }
        // The type a block at a time writes, unless a pixel with no value can't be marked in it.
        let written = match held.data_type.as_str() {
            kept @ ("UInt8" | "UInt16" | "Int16") => kept,
            _ => "Float32",
        };
        let asked = options.and_then(|o| o.data_type);
        if options.is_some_and(|o| o.nodata.is_some()) || asked.is_some_and(|t| t.name() != written) {
            return Err(format!(
                "{too_many} to change their type or NoData (they are written as {written}): leave out dataType and noData, or clip it to a smaller area first"
            ));
        }
        if raster::world::beside(Path::new(&self.path)).is_some() {
            return Err(format!(
                "{too_many}, and a file with a world file beside it isn't read in pieces: remove the world file if the GeoTIFF places itself, then Reload Data"
            ));
        }
        let wanted: Vec<usize> = if every { (0..held.band_count()).collect() } else { raster::geotiff::written_bands(held, bi) };
        let tile = cogwrite::TILE;
        let row = u64::from(fw).saturating_mul(u64::from(tile)).saturating_mul(4).saturating_mul(wanted.len() as u64);
        let need = in_blocks::stream_peak(fw, fh, wanted.len()).saturating_add(row);
        if need > (raster::max_samples() as u64).saturating_mul(8) {
            return Err(format!(
                "{name}: writing its full {fw} × {fh} needs {} MB at once, more than this computer can give now: export one band (give \"band\") or clip it to a smaller area first",
                need >> 20
            ));
        }
        let _held = rustgis_data::memory::Holding::of(need);
        let mut samples = cogwrite::Samples::Source;
        loop {
            let mut needs_floats = false;
            let (made, notes) = noting_reads(|| self.stage(&wanted, samples, out, &mut needs_floats));
            if needs_floats && samples == cogwrite::Samples::Source {
                if asked.is_some() {
                    return Err(format!(
                        "{name}: {written} can't mark its pixels with no value: leave out dataType to write Float32, or clip it to a smaller area first"
                    ));
                }
                samples = cogwrite::Samples::Floats;
                continue;
            }
            let (staged, first, rounded) = made?;
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            staged.commit().map_err(|e| crate::cmd::exports::io_error(&e, out))?;
            let which = if wanted == [bi] { hint_for(false) } else { "its colour bands" };
            let mut said = bands_note(&first, &wanted, every, which, None);
            said.push_str(&format!("; all {fw} × {fh} pixels, read from its file a block at a time, in a tiled GeoTIFF with overviews"));
            if samples == cogwrite::Samples::Floats && matches!(held.data_type.as_str(), "UInt8" | "UInt16" | "Int16") {
                said.push_str(&format!("; {} written as Float32, to mark the pixels with no value", held.data_type));
            }
            let mut wrote = wrote_with_note(&first, out, None, &said, None);
            let why = if wanted.len() > 1 {
                Some("it holds several bands")
            } else if wanted != [0] {
                Some("the table is kept only for band 1")
            } else if held.data_type != "UInt8" {
                Some("RustGIS writes one only for 8-bit rasters")
            } else if samples == cogwrite::Samples::Floats {
                Some("it is written as Float32")
            } else {
                None
            };
            if let Some(why) = why
                && matches!(held.color, ColorHint::Palette(_))
            {
                wrote.notes.push(Note::loss(LossCode::DroppedColorTable, format!("{name}: the file has no colour table, as {why}")));
            }
            if rounded > 0 {
                wrote.notes.push(Note::loss(
                    LossCode::ChangedRounded,
                    format!("{name}: {rounded} value(s) rounded to 32-bit floats as the file was read"),
                ));
            }
            for note in notes {
                wrote.notes.push(note);
            }
            return Ok(wrote);
        }
    }

    /// The file written beside `out`, to be committed: the staged file, what the first block says
    /// of the raster (all its bands, placed on the full grid, without their pixels) and how many
    /// values were rounded as they were read.
    fn stage(
        &self,
        wanted: &[usize],
        samples: cogwrite::Samples,
        out: &str,
        needs_floats: &mut bool,
    ) -> Result<(rustgis_data::io::StagedWrite, Raster, u64), String> {
        let (fw, fh) = self.size;
        let reading = Reading::of(&self.input, &self.layer, &self.path, self.size);
        let tile = cogwrite::TILE;
        // A file in strips is decoded its whole width at a time: read so where that fits.
        let strips = reading.chunk().is_some_and(|(w, _)| w >= fw) && reading.part_fits(fw, tile);
        let size = (if strips { fw } else { in_blocks::BLOCK.0 }, tile);
        let (staged, (first, rounded)) = rustgis_data::io::stage_streamed(Path::new(out), |w| -> rustgis_data::Result<_> {
            let mut sink = Some(w);
            let (mut stream, mut first, mut rows) = (None, None, Vec::<Vec<f32>>::new());
            let rounded = reading
                .each_block::<BlockError>((0, fw), (0, fh), size, |(c0, c1), (r0, r1), read| {
                    let r = &read.raster;
                    if stream.is_none() {
                        // Kept until the export ends, so without the block's pixels: only what
                        // they are is used from here on.
                        let mut t = r.clone();
                        t.bands.iter_mut().for_each(|b| b.data = Vec::new());
                        t.name.clone_from(&self.layer);
                        t.transform = read.grid.0;
                        t.overview = None;
                        let mut shown = t.clone();
                        shown.rounded.iter_mut().for_each(|n| *n = 0);
                        shown.rounded_some.iter_mut().for_each(|n| *n = false);
                        first = Some(shown);
                        t.bands = wanted.iter().filter_map(|b| r.bands.get(*b).cloned()).collect();
                        // A colour table stays with band 1 alone; one band of a colour image is grey.
                        let keeps_colour = match t.color {
                            ColorHint::Palette(_) => wanted == [0],
                            _ => wanted.len() > 1,
                        };
                        if !keeps_colour {
                            t.color = ColorHint::Gray;
                        }
                        let sink = sink.take().ok_or_else(|| "the file was started twice".to_string())?;
                        stream = Some(cogwrite::TileStream::new(&t, fw, fh, samples, sink).map_err(BlockError::Data)?);
                    }
                    let n = (r1 - r0) as usize * fw as usize;
                    if c0 == 0 {
                        rows = wanted.iter().map(|_| vec![f32::NAN; n]).collect();
                    }
                    let (ax, ay) = read.at;
                    let (pw, len) = (r.width as usize, (c1 - c0) as usize);
                    for (into, b) in rows.iter_mut().zip(wanted) {
                        let band = r.bands.get(*b).ok_or_else(|| format!("{}: its file has no band {}", self.layer, b + 1))?;
                        for y in r0..r1 {
                            let src = (y - ay) as usize * pw + (c0 - ax) as usize;
                            let dst = (y - r0) as usize * fw as usize + c0 as usize;
                            let (Some(s), Some(d)) = (band.data.get(src..src + len), into.get_mut(dst..dst + len)) else {
                                return Err(format!("{}: a block of its file doesn't fit its place", self.layer).into());
                            };
                            d.copy_from_slice(s);
                        }
                    }
                    if c1 == fw
                        && let Some(stream) = stream.as_mut()
                    {
                        let bands: Vec<&[f32]> = rows.iter().map(Vec::as_slice).collect();
                        if let Err(e) = stream.put_bands(&bands) {
                            *needs_floats = stream.needs_floats();
                            return Err(BlockError::Data(e));
                        }
                    }
                    Ok(())
                })
                .map_err(BlockError::into_data)?;
            let (Some(stream), Some(first)) = (stream, first) else {
                return Err(rustgis_data::DataError::Format(format!("{}: it has no pixels", self.layer)));
            };
            stream.finish()?;
            Ok((first, rounded))
        })
        .map_err(|e: rustgis_data::DataError| match e {
            rustgis_data::DataError::Cancelled => e.to_string(),
            e => crate::cmd::exports::data_error(&e, out),
        })?;
        Ok((staged, first, rounded))
    }
}
