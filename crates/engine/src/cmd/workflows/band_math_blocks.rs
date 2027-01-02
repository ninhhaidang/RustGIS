use super::{BandMathPlan, BlockRemaps, Input, Made, Read, Remaps, ResampledSource, Work, also, apply_function, made_then};
use crate::cmd::{gp, in_blocks};
use crate::{Session, notice_text::NoticeText};
use rustgis_analysis::{control, rasterops, warp};
use rustgis_data::raster::{ColorHint, GeoTransform, Raster, cogwrite, filled};
use rustgis_data::{DataError, error::ErrorCode, memory, progress, threads};
use serde_json::Value;
use std::path::{Path, PathBuf};

type Area = [u32; 4];

fn size(input: &Input) -> (u32, u32) {
    let r = input.held();
    r.overview.unwrap_or((r.width, r.height))
}

pub(in crate::cmd) fn may_write(context: &impl crate::cmd::InputSource, input: &Input, p: &Value) -> bool {
    // Every multi-raster block job can need a linked result, regardless of the memory available now.
    let primary_at_overview = input.held().overview.is_some();
    p.get("expression").and_then(Value::as_str).and_then(|expr| rasterops::band_math_refs(expr).ok()).is_some_and(|refs| {
        refs.iter().filter(|r| !r.layer.eq_ignore_ascii_case(input.layer_name())).any(|r| {
            super::unique_quoted_raster(context.input_context().map(), &r.layer)
                .ok()
                .flatten()
                .and_then(|layer| layer.raster.as_ref())
                .and_then(|r| r.preview_ok("band math"))
                .is_some_and(|r| primary_at_overview || r.overview.is_some())
        })
    })
}

pub(super) fn work(s: &Session, primary: Input, plan: BandMathPlan, params: Value, name: String) -> Result<Work, String> {
    let primary_file = candidate(s, &primary)?;
    let files = plan.extras.iter().map(|extra| candidate(s, &extra.input)).collect::<Result<Vec<_>, _>>()?;
    let folder = s.admitted_file_effect("raster.function").then(|| in_blocks::results_folder(s));
    Ok(Box::new(move || {
        let primary = Source::open(&primary, primary_file)?;
        let sources = plan.extras.iter().zip(files).map(|(extra, file)| Source::open(&extra.input, file)).collect::<Result<Vec<_>, _>>()?;
        run(&primary, &sources, &plan, &params, name, folder)
    }))
}

fn refusal(layer: &str) -> String {
    super::full_resolution_error(layer, super::BAND_MATH_FULL_RES_REASON)
}

fn candidate(s: &Session, input: &Input) -> Result<Option<in_blocks::Reading>, String> {
    if input.held().overview.is_none() {
        return Ok(None);
    }
    let reading = in_blocks::project_candidate(input).ok_or_else(|| refusal(input.layer_name()))?;
    reading.refused_in_script(s)?;
    Ok(Some(reading))
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Coverage {
    Disjoint,
    Overlapping,
    Counted,
}

struct Source {
    raster: Read,
    transform: GeoTransform,
    size: (u32, u32),
    file: Option<(in_blocks::Reading, (u32, u32))>,
    note: std::cell::RefCell<gp::ReadNote>,
}

impl Source {
    fn open(input: &Input, reading: Option<in_blocks::Reading>) -> Result<Self, String> {
        progress::check().map_err(|e| e.to_string())?;
        let size = size(input);
        let note = std::cell::RefCell::new(gp::ReadNote::rounded(input.layer_name(), 0));
        if let Some(reading) = reading {
            reading.check_original()?;
            let chunk = in_blocks::project_read(&reading)?.ok_or_else(|| refusal(input.layer_name()))?;
            let peak = decoded([0, 0, 1, 1], chunk, reading.held().band_count());
            if peak > memory::thread_scratch() as u64 || !reading.part_fits(1, 1) || !in_blocks::affordable(peak) {
                return Err(budget_error());
            }
            let (part, held, _) = control::uncounted(|| reading.window([0, 0, 1, 1]))?;
            let raster = Read { raster: part.raster.into(), _count: Some(held), place: None };
            Ok(Self { raster, transform: part.grid.0, size, file: Some((reading, chunk)), note })
        } else {
            // A resident full grid can supply every window without keeping another copy.
            if let Some((layer, path)) = input.file() {
                let path = Path::new(path);
                input.open_guard().check(path).map_err(|e| format!("{layer}: {e}"))?;
                input.held().check_original_file(path).map_err(|e| format!("{layer}: {e}"))?;
            }
            let raster = Read { raster: input.held.clone(), _count: None, place: None };
            let transform = raster.transform;
            Ok(Self { raster, transform, size, file: None, note })
        }
    }

    fn same_grid(&self, other: &Self) -> bool {
        self.size == other.size && self.transform == other.transform && self.raster.crs == other.raster.crs
    }

    fn fits(&self, area: Area, room: u64) -> bool {
        self.file.as_ref().is_none_or(|(reading, chunk)| {
            let [x, y, w, h] = area;
            decoded(area, *chunk, self.raster.band_count()) <= room.min(memory::thread_scratch() as u64)
                && reading.part_fits(w.min(self.size.0 - x), h.min(self.size.1 - y))
        })
    }

    fn part(&self, [x, y, w, h]: Area, coverage: Coverage) -> Result<Option<gp::TiledPart>, String> {
        let Some((reading, _)) = &self.file else { return Ok(None) };
        let (part, held, losses) = reading.window([x, y, x + w, y + h])?;
        if part.grid != (self.transform, self.size.0, self.size.1) {
            return Err("the input grid changed while reading band math (Reload Data)".into());
        }
        if coverage != Coverage::Counted {
            let at_most = coverage == Coverage::Overlapping || part.at != (x, y) || (part.raster.width, part.raster.height) != (w, h);
            self.note.borrow_mut().add_part(&part.raster, losses, at_most);
        }
        Ok(Some((part, held, losses)))
    }

    fn ranges(&self, budget: u64) -> Result<Option<Vec<(f64, f64)>>, String> {
        let Some((reading, chunk)) = &self.file else { return Ok(None) };
        let (w, h) = self.size;
        let blocks = in_blocks::WindowBlocks::new(reading, *chunk, 0..w, 0..h, chunk.1, 0)?;
        let mut ranges = vec![(f64::INFINITY, f64::NEG_INFINITY); self.raster.band_count()];
        progress::begin(blocks.count());
        for rows in blocks.strips() {
            for cols in blocks.columns() {
                progress::check().map_err(|e| e.to_string())?;
                let area = [cols.start, rows.start, cols.end - cols.start, rows.end - rows.start];
                if !self.fits(area, budget) {
                    return Err(budget_error());
                }
                let (part, _held, _) = control::uncounted(|| self.part(area, Coverage::Disjoint))?.ok_or("missing cubic input window")?;
                for (range, band) in ranges.iter_mut().zip(&part.raster.bands) {
                    if band.stats.count > 0 {
                        range.0 = range.0.min(band.stats.min);
                        range.1 = range.1.max(band.stats.max);
                    }
                }
                progress::step(1).map_err(|e| e.to_string())?;
            }
        }
        ranges.iter_mut().filter(|(min, max)| min > max).for_each(|r| *r = (0.0, 0.0));
        Ok(Some(ranges))
    }

    fn template(&self, name: &str) -> Result<Raster, String> {
        self.raster.require_coordinates_coded()?;
        Raster::new_window(
            name,
            1,
            1,
            vec![vec![rasterops::NODATA]],
            self.transform,
            self.raster.crs,
            Some(f64::from(rasterops::NODATA)),
            ColorHint::Gray,
            "Float32",
            (self.transform, self.size.0, self.size.1),
        )
        .map_err(|e| e.to_string())
    }
}

fn bytes(w: u32, h: u32, bands: usize, sample: u64) -> u64 {
    (u64::from(w) * u64::from(h)).saturating_mul(bands as u64).saturating_mul(sample)
}

fn decoded([x, y, w, h]: Area, (cw, ch): (u32, u32), bands: usize) -> u64 {
    let covered = |start: u32, len: u32, chunk: u32| u64::from((start + len).div_ceil(chunk) - start / chunk) * u64::from(chunk);
    // The TIFF decoder can read an entire interleaved tile, including unreferenced bands.
    covered(x, w, cw).saturating_mul(covered(y, h, ch)).saturating_mul(bands as u64).saturating_mul(16)
}

fn budget_error() -> String {
    ErrorCode::MemoryBudgetExceeded.message(
        NoticeText::format(
            "A band math block and its source windows exceed the memory budget. Clip the inputs to smaller extents first.",
            [],
        )
        .english(),
    )
}

struct Extra<'a> {
    source: &'a Source,
    layer: &'a str,
    bands: &'a [usize],
    projection: Option<warp::BlockProjection<'a>>,
    ranges: Option<Vec<(f64, f64)>>,
}

struct Job<'a> {
    primary: &'a Source,
    extras: Vec<Extra<'a>>,
    plan: &'a BandMathPlan,
    params: &'a Value,
    room: u64,
    notices: BlockRemaps,
    outside: usize,
}

fn run(
    primary: &Source,
    sources: &[Source],
    plan: &BandMathPlan,
    params: &Value,
    name: String,
    folder: Option<Result<PathBuf, String>>,
) -> Result<Made, String> {
    let (w, h) = primary.size;
    let strip = bytes(w, h.min(cogwrite::TILE), 1, 4);
    // Result pixels and the embedded TIFF made from them.
    let embedded = bytes(w, h, 1, 16).saturating_add(strip);
    // Plan before allocating the writer/whole output; every block is bounded by the remainder.
    let budget = in_blocks::available().min(memory::planned(rustgis_data::raster::samples_floor().saturating_mul(4), usize::MAX, 1) as u64);
    let grid = warp::Grid::of_transform(primary.raster.crs, primary.transform, primary.size);
    let mut remaps = Remaps::default();
    let extras = sources
        .iter()
        .zip(&plan.extras)
        .map(|(source, extra)| {
            let layer = extra.input.layer_name();
            let (projection, ranges) = if source.same_grid(primary) {
                (None, None)
            } else {
                let used = super::band_math_method(plan.resampling, &source.raster);
                remaps.record_resampled(
                    ResampledSource::Layer(extra.input.layer),
                    layer.to_string(),
                    plan.primary_layer_id,
                    &plan.primary_name,
                    used.id(),
                );
                let projection = warp::BlockProjection::values(&source.raster, source.transform, source.size, &grid, used)?;
                // Cubic clipping uses the full band's range even when only a window is sampled.
                let ranges = if used == warp::Method::Sample(warp::Resampling::Cubic) { source.ranges(budget)? } else { None };
                (Some(projection), ranges)
            };
            Ok::<_, String>(Extra { source, layer, bands: &extra.bands, projection, ranges })
        })
        .collect::<Result<Vec<_>, _>>()?;
    let min_workspace = {
        let (tw, th) = (cogwrite::TILE.min(w), cogwrite::TILE.min(h));
        let tile_area = [0, 0, tw, th];
        let bands = primary.raster.band_count().saturating_add(1).saturating_add(extras.iter().map(|e| e.bands.len()).sum::<usize>());
        let primary_decode = primary.file.as_ref().map_or(0, |(_, chunk)| decoded(tile_area, *chunk, primary.raster.band_count()));
        let extras_need = extras.iter().fold(0u64, |acc, extra| {
            let need = if extra.projection.is_some() {
                let edges = (u64::from(tw) + 1).saturating_mul(56);
                let projected_bytes = bytes(tw, th, extra.source.raster.band_count(), 4);
                let decode = extra.source.file.as_ref().map_or(0, |(_, chunk)| {
                    decoded(
                        [0, 0, chunk.0.min(extra.source.size.0), chunk.1.min(extra.source.size.1)],
                        *chunk,
                        extra.source.raster.band_count(),
                    )
                });
                edges.saturating_add(projected_bytes).saturating_add(decode)
            } else {
                extra.source.file.as_ref().map_or(0, |(_, chunk)| decoded(tile_area, *chunk, extra.source.raster.band_count()))
            };
            acc.saturating_add(need)
        });
        bytes(tw, th, bands, 4).saturating_add(primary_decode).saturating_add(extras_need)
    };
    let embedded_fits =
        in_blocks::holds(u64::from(w) * u64::from(h)) && embedded.checked_add(min_workspace).is_some_and(|need| need <= budget);
    let mut job = Job { primary, extras, plan, params, room: 0, notices: BlockRemaps::default(), outside: 0 };
    let template = primary.template(&name)?;
    let notes = || {
        let reads: Vec<_> = std::iter::once(primary).chain(sources).filter(|s| s.file.is_some()).map(|s| s.note.borrow().clone()).collect();
        use rustgis_data::loss::Note;
        let (plain, losses) = gp::tiled_read_said(&reads, "its");
        plain.into_iter().map(Note::plain).chain(losses.into_iter().map(|loss| Note::loss(loss.code, loss.text))).collect::<Vec<_>>()
    };
    let embedded_made = if embedded_fits {
        let before: Vec<_> = std::iter::once(primary).chain(sources).map(|s| s.note.borrow().clone()).collect();
        let attempt = (|| -> Result<Made, DataError> {
            let room = budget.checked_sub(embedded).ok_or_else(|| DataError::of_conversion(budget_error()))?;
            let _held = memory::Holding::of(embedded);
            job.room = room;
            let mut output = filled(w as usize, h as usize, rasterops::NODATA)?;
            job.strips(|y, strip| {
                let start = y as usize * w as usize;
                let dest = output.get_mut(start..start + strip.len()).ok_or_else(invalid_window)?;
                dest.copy_from_slice(strip);
                Ok(())
            })?;
            let output = Raster::new(
                &name,
                w,
                h,
                vec![output],
                primary.transform,
                primary.raster.crs,
                template.nodata,
                template.color.clone(),
                "Float32",
            )?;
            let notes = notes();
            made_then(
                output,
                None,
                Some(Box::new(move |s, _| {
                    for note in notes {
                        s.say(note);
                    }
                })),
            )
            .map_err(DataError::of_conversion)
        })();
        match attempt {
            Ok(made) => Some(made),
            Err(e) if ErrorCode::from_message(&e.to_string()) == Some(ErrorCode::MemoryBudgetExceeded) && folder.is_some() => {
                // Any block whose actual source window exceeds the remaining embedded room falls
                // back cleanly to linked output when file output is admitted.
                for (source, note) in std::iter::once(primary).chain(sources).zip(before) {
                    *source.note.borrow_mut() = note;
                }
                job.notices = BlockRemaps::default();
                job.outside = 0;
                None
            }
            Err(e) => return Err(e.to_string()),
        }
    } else {
        None
    };
    let made = if let Some(made) = embedded_made {
        made
    } else {
        let folder = folder.ok_or_else(budget_error)??;
        let base = in_blocks::stream_peak(w, h, 1).saturating_add(strip);
        let room = budget.checked_sub(base).ok_or_else(budget_error)?;
        let _held = memory::Holding::of(base);
        job.room = room;
        let (dest, staged, (_, overview)) = in_blocks::write_new(&folder, &name, |sink| {
            let mut writer = in_blocks::stream(&template, w, h, cogwrite::Samples::Floats, sink)?;
            job.strips(|_, strip| control::uncounted(|| writer.put_bands(&[strip])))?;
            writer.finish()
        })?;
        in_blocks::file_layer(name, &dest, staged, overview, "calculated in blocks at full resolution", notes())?
    };
    if job.outside > 0 {
        let layers = job.extras.iter().filter(|e| e.projection.is_some()).map(|e| e.layer).collect::<Vec<_>>().join(" or ");
        remaps.outside.push((plan.primary_name.clone(), layers, job.outside));
    }
    remaps.past_f32 = job.notices.met().past_f32;
    Ok(also(made, remaps.then()))
}

fn invalid_window() -> DataError {
    DataError::Format("band math window falls outside its grid".into())
}

impl Job<'_> {
    fn strips(&mut self, mut strip: impl FnMut(u32, &[f32]) -> Result<(), DataError>) -> Result<(), DataError> {
        let (w, h) = self.primary.size;
        let tile = cogwrite::TILE;
        let across = w.div_ceil(tile) as usize;
        progress::begin(across.saturating_mul(h.div_ceil(tile) as usize));
        for y in (0..h).step_by(tile as usize) {
            let rows = tile.min(h - y);
            progress::check()?;
            if let Some(pixels) = self.block([0, y, w, rows]).map_err(DataError::of_conversion)? {
                strip(y, &pixels)?;
                progress::step(across)?;
                continue;
            }
            let mut pixels = filled(w as usize, rows as usize, rasterops::NODATA)?;
            for x in (0..w).step_by(tile as usize) {
                progress::check()?;
                let cols = tile.min(w - x);
                let part = self.block([x, y, cols, rows]).and_then(|p| p.ok_or_else(budget_error)).map_err(DataError::of_conversion)?;
                for (dest, src) in pixels.chunks_exact_mut(w as usize).zip(part.chunks_exact(cols as usize)) {
                    dest.get_mut(x as usize..(x + cols) as usize).ok_or_else(invalid_window)?.copy_from_slice(src);
                }
                progress::step(1)?;
            }
            strip(y, &pixels)?;
        }
        Ok(())
    }

    fn block(&mut self, area: Area) -> Result<Option<Vec<f32>>, String> {
        control::uncounted(|| self.evaluate(area))
    }

    fn evaluate(&mut self, area: Area) -> Result<Option<Vec<f32>>, String> {
        let [x, y, w, h] = area;
        let flip_x = self.primary.transform.pixel_width < 0.0;
        let flip_y = self.primary.transform.pixel_height > 0.0;
        let projected = [if flip_x { self.primary.size.0 - x - w } else { x }, if flip_y { self.primary.size.1 - y - h } else { y }, w, h];
        let bands =
            self.primary.raster.band_count().saturating_add(1).saturating_add(self.extras.iter().map(|e| e.bands.len()).sum::<usize>());
        let primary_decode = self.primary.file.as_ref().map_or(0, |(_, chunk)| decoded(area, *chunk, self.primary.raster.band_count()));
        let Some(room) = self.room.checked_sub(bytes(w, h, bands, 4)).and_then(|r| r.checked_sub(primary_decode)) else { return Ok(None) };
        if !self.primary.fits(area, primary_decode) {
            return Ok(None);
        }

        // Plan every window before reading any of them. A wide strip may need to split into tiles.
        let mut windows = Vec::with_capacity(self.extras.len());
        for extra in &self.extras {
            let (mut scratch, mut mode_cell) = (0, 0);
            let window = if let Some(projection) = &extra.projection {
                let edges = (w as usize + 1).saturating_mul(56);
                let limit = (room.min(memory::thread_scratch() as u64)) as usize;
                if edges > limit {
                    return Ok(None);
                }
                let (window, mode) = projection.window(projected)?;
                mode_cell = mode;
                let mode = mode.saturating_mul(warp::mode_samples_per_pixel(extra.source.raster.band_count())).saturating_mul(4);
                scratch = edges.saturating_add(mode);
                let projected_bytes = bytes(w, h, extra.source.raster.band_count(), 4);
                let Some(read_room) = room.checked_sub(projected_bytes).and_then(|r| r.checked_sub(scratch as u64)) else {
                    return Ok(None);
                };
                if scratch > limit {
                    return Ok(None);
                }
                let window = window.map(|[x0, y0, x1, y1]| [x0, y0, x1 - x0, y1 - y0]);
                if window.is_some_and(|window| !extra.source.fits(window, read_room)) {
                    return Ok(None);
                }
                window
            } else {
                if !extra.source.fits(area, room) {
                    return Ok(None);
                }
                Some(area)
            };
            windows.push((window, scratch, mode_cell));
        }

        let part = self.primary.part(area, Coverage::Disjoint)?;
        let (raster, at) = part.as_ref().map_or((&*self.primary.raster, (0, 0)), |(part, _, _)| (&part.raster, part.at));
        let cropped = if at == (x, y) && (raster.width, raster.height) == (w, h) {
            None
        } else {
            let bands = (0..raster.band_count()).map(|b| slice_band(raster, at, area, b)).collect::<Result<Vec<_>, _>>()?;
            let origin = self.primary.transform.to_world(f64::from(x), f64::from(y));
            let transform = GeoTransform { origin_x: origin.x, origin_y: origin.y, ..self.primary.transform };
            let mut crop = Raster::new_window(
                &raster.name,
                w,
                h,
                bands,
                transform,
                raster.crs,
                raster.nodata,
                raster.color.clone(),
                &raster.data_type,
                (self.primary.transform, self.primary.size.0, self.primary.size.1),
            )
            .map_err(|e| e.to_string())?;
            crop.georeferenced = raster.georeferenced;
            Some(crop)
        };
        let raster = cropped.as_ref().unwrap_or(raster);
        let storage = self
            .extras
            .iter()
            .zip(windows)
            .map(|(extra, (window, scratch, mode_cell))| extra.read(area, projected, window, (scratch, mode_cell), (flip_x, flip_y)))
            .collect::<Result<Vec<_>, _>>()?;
        let mut bands = super::collect_extra_bands(raster, Some(self.plan), &[]);
        for (extra, data) in self.extras.iter().zip(&storage) {
            let nodata = if extra.projection.is_some() { None } else { extra.source.raster.nodata };
            for (&band, data) in extra.bands.iter().zip(data) {
                bands.push(rasterops::ExtraBand { layer: extra.layer, band, data, nodata });
            }
        }
        let mut notes = Remaps::default();
        let pixels = apply_function(raster, self.params, None, &bands, &mut notes, None, None)?;
        self.notices.add(notes);
        let footprints: Vec<_> = self
            .extras
            .iter()
            .filter(|extra| extra.projection.is_some())
            .map(|extra| {
                let source = extra.source;
                (&*source.raster, source.transform, source.size)
            })
            .collect();
        if !footprints.is_empty() {
            let primary_transform = self.primary.transform;
            let primary_crs = self.primary.raster.transformer();
            let expr = self.params.get("expression").and_then(Value::as_str).ok_or("expression is required")?;
            let n = rasterops::count_outside_where(raster, expr, &bands, &pixels, |col, row| {
                let world = primary_transform.to_world(f64::from(x) + col as f64 + 0.5, f64::from(y) + row as f64 + 0.5);
                let lonlat = primary_crs.to_lonlat(world);
                footprints.iter().any(|(source, transform, size)| {
                    lonlat
                        .and_then(|ll| source.transformer().from_lonlat(ll))
                        .and_then(|world| source.pixel_at_world_on(world, *transform, *size))
                        .is_none()
                })
            })?;
            self.outside = self.outside.saturating_add(n);
        }
        Ok(Some(pixels))
    }
}

impl Extra<'_> {
    fn read(
        &self,
        area: Area,
        projected: Area,
        window: Option<Area>,
        (scratch, mode_cell): (usize, usize),
        (flip_x, flip_y): (bool, bool),
    ) -> Result<Vec<Vec<f32>>, String> {
        let source = self.source;
        let coverage = if self.ranges.is_some() {
            Coverage::Counted
        } else if self.projection.is_some() {
            Coverage::Overlapping
        } else {
            Coverage::Disjoint
        };
        let mut part = window.map(|window| source.part(window, coverage)).transpose()?.flatten();
        let Some(projection) = &self.projection else {
            let (r, at) = part.as_ref().map_or((&*source.raster, (0, 0)), |(part, _, _)| (&part.raster, part.at));
            return self.bands.iter().map(|&band| slice_band(r, at, area, band)).collect();
        };
        if let (Some((part, _, _)), Some(ranges)) = (&mut part, &self.ranges) {
            for (band, &(min, max)) in part.raster.bands.iter_mut().zip(ranges) {
                (band.stats.min, band.stats.max) = (min, max);
            }
        }
        let data = window.map(|_| part.as_ref().map_or((&*source.raster, (0, 0)), |(part, _, _)| (&part.raster, part.at)));
        // One worker stays within the window's admitted scratch, including for Mode.
        let mut output = threads::within_share(1, scratch, || projection.tile(projected, data, mode_cell))?;
        self.bands
            .iter()
            .map(|&b| {
                let mut data = output.get_mut(b).map(std::mem::take).ok_or("missing resampled band")?;
                super::orient_projected_band(&mut data, area[2] as usize, flip_x, flip_y);
                Ok(data)
            })
            .collect()
    }
}

fn slice_band(r: &Raster, at: (u32, u32), [x, y, w, h]: Area, band: usize) -> Result<Vec<f32>, String> {
    let data = &r.bands.get(band).ok_or("missing band math input band")?.data;
    let x = x.checked_sub(at.0).ok_or_else(|| invalid_window().to_string())? as usize;
    let y = y.checked_sub(at.1).ok_or_else(|| invalid_window().to_string())? as usize;
    let mut out = filled(w as usize, h as usize, 0.0).map_err(|e| e.to_string())?;
    for (row, dest) in out.chunks_exact_mut(w as usize).enumerate() {
        progress::check().map_err(|e| e.to_string())?;
        let start = (y + row) * r.width as usize + x;
        let from = data.get(start..start + w as usize).ok_or_else(|| invalid_window().to_string())?;
        dest.copy_from_slice(from);
    }
    Ok(out)
}

#[cfg(test)]
#[test]
fn band_math_blocks_fall_back_to_linked_only_when_admitted() {
    use rustgis_data::raster::Crs;
    use serde_json::json;

    let dir = crate::tests::temp_dir::Dir::new("band-math-budget");
    let path = dir.0.join("primary.tif");
    let side = 2048;
    let grid = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.0001, pixel_height: -0.0001 };
    let raster =
        Raster::new("primary", side, side, vec![vec![7.0; (side * side) as usize]], grid, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap();
    cogwrite::write_file(&raster, 0, &path).unwrap();
    let mut s = Session::new(crate::Project::default());
    s.path = Some(dir.0.join("Survey.rgis"));
    let held = crate::cmd::raster::HELD_WHOLE.with(|limit| limit.replace(Some(1_100_000)));
    let added = s.run("layer.addData", &json!({"path":path}));
    crate::cmd::raster::HELD_WHOLE.with(|limit| limit.set(held));
    added.unwrap();
    assert_eq!(super::raster_of(&s, "primary").unwrap().held().overview, Some((side, side)));
    s.map_mut().add_raster("extra", rustgis_map::RasterLayer::from_bytes(raster, "extra.tif", std::fs::read(&path).unwrap()));
    let params = json!({"layer":"primary","function":"bandMath","expression":"b1 + 'extra'","name":"result"});
    assert!(in_blocks::writes_file(&s, "raster.function", &params));

    // Both 56 MiB (below the 68 MiB embedded reservation) and 68 MiB (equal to the embedded
    // reservation, leaving no block workspace) must select linked output when admitted and refuse
    // without file effects.
    for limit_bytes in [56u64 << 20, 68u64 << 20] {
        let budget = in_blocks::AFFORDS.with(|limit| limit.replace(Some(limit_bytes)));
        // Prepare the same worker outside command admission to exercise the missing file effect.
        let work = super::function_work(&s, &params).unwrap();
        let refused = super::reading_files("raster.function", work);
        assert_eq!(ErrorCode::from_message(&refused.err().unwrap()), Some(ErrorCode::MemoryBudgetExceeded));
        let made = s.run("raster.function", &params);
        in_blocks::AFFORDS.with(|limit| limit.set(budget));
        let made = made.unwrap();
        let output = rustgis_data::raster::read_path(Path::new(made["path"].as_str().unwrap())).unwrap();
        assert_eq!((output.width, output.height), (side, side));
        assert!(output.bands[0].data.iter().all(|&value| value == 14.0));
    }

    // With two overview-backed TIFFs offset by a quarter pixel and bilinear resampling, an 85 MiB
    // budget passes the upfront embedded check (~12 MiB estimate + 68 MiB embedded) while the
    // actual halo spans four source tiles (~24 MiB). Falling back to linked output succeeds.
    let offset_path = dir.0.join("offset.tif");
    let offset_grid = GeoTransform { origin_x: 10.0 - 0.000025, origin_y: 46.0 + 0.000025, pixel_width: 0.0001, pixel_height: -0.0001 };
    let offset_raster = Raster::new(
        "offset",
        side,
        side,
        vec![vec![5.0; (side * side) as usize]],
        offset_grid,
        Crs::LonLat,
        None,
        ColorHint::Gray,
        "Float32",
    )
    .unwrap();
    cogwrite::write_file(&offset_raster, 0, &offset_path).unwrap();
    let held = crate::cmd::raster::HELD_WHOLE.with(|limit| limit.replace(Some(1_100_000)));
    let added = s.run("layer.addData", &json!({"path":offset_path,"name":"offset"}));
    crate::cmd::raster::HELD_WHOLE.with(|limit| limit.set(held));
    added.unwrap();
    let params =
        json!({"layer":"primary","function":"bandMath","expression":"b1 + 'offset'","resampling":"bilinear","name":"result_offset"});
    let budget = in_blocks::AFFORDS.with(|limit| limit.replace(Some(85u64 << 20)));
    let made = s.run("raster.function", &params);
    in_blocks::AFFORDS.with(|limit| limit.set(budget));
    let made = made.unwrap();
    let output = rustgis_data::raster::read_path(Path::new(made["path"].as_str().unwrap())).unwrap();
    assert_eq!((output.width, output.height), (side, side));
    assert_eq!(output.value(0, 10, 10), Some(12.0));
}
