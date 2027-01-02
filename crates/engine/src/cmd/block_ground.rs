//! A block model's ground at a spacing in metres (`map.exportBlock`'s `"cell"`, #3895): a grid
//! whose every vertex stands at the mean of the elevation over the cell around it. A DEM whose
//! layer holds only an overview of its file is read from the file at its full size, a part at a
//! time; elevation tiles at the zoom whose pixels are no larger than the spacing.

use std::ops::Range;

use rustgis_data::loss::Note;
use rustgis_data::raster::{GeoTransform, Raster};
use rustgis_geom::Coord;
use rustgis_render::terrain::{self, Ground};

#[cfg(not(target_arch = "wasm32"))]
use super::workflows::Input;

/// The most vertices of a ground: 2000 a side of a square block.
pub(crate) const MAX_VERTICES: usize = if cfg!(test) { 40_000 } else { 4_000_000 };

/// The bytes the whole export takes for each vertex at the most, as a `.gltf` measured.
const VERTEX_BYTES: u64 = 500;

/// The most vertices of a ground now: [`MAX_VERTICES`], or what the memory plans for.
fn most_vertices() -> usize {
    rustgis_data::memory::planned(MAX_VERTICES / 16, MAX_VERTICES, VERTEX_BYTES)
}

/// The samples along each side of the part of a ground made at once.
const PART: usize = if cfg!(test) { 96 } else { 1024 };

/// The ground's cells across and down a block, and their spacing.
#[derive(Clone, Copy, Debug)]
pub(super) struct Grid {
    pub(super) nx: usize,
    pub(super) ny: usize,
    /// Metres between vertices, along the side where they are further apart.
    pub(super) cell: f64,
    /// The most vertices it could have, where the spacing asked would have passed them.
    pub(super) capped: Option<usize>,
}

impl Grid {
    /// Block `b`'s grid for vertices `cell` metres apart, a map unit being `k` metres: as near as
    /// whole cells along each side come to it, or coarser where it would pass [`most_vertices`].
    pub(super) fn of(b: &terrain::Block, k: f64, cell: f64) -> Grid {
        let (w, h) = ((b.x1 - b.x0) * k, (b.y1 - b.y0) * k);
        let cells = |cell: f64| ((w / cell).round().max(1.0), (h / cell).round().max(1.0));
        let most = most_vertices();
        let passes = |(nx, ny): (f64, f64)| (nx + 1.0) * (ny + 1.0) > most as f64;
        let capped = passes(cells(cell)).then_some(most);
        let mut fitted = cell;
        if capped.is_some() {
            fitted = fitted.max((w * h / most as f64).sqrt());
            while passes(cells(fitted)) {
                fitted *= 1.001;
            }
        }
        let (nx, ny) = cells(fitted);
        Grid { nx: nx as usize, ny: ny as usize, cell: (w / nx).max(h / ny), capped }
    }
}

/// The points a ground's heights are read at: `across` × `down` of them over the cell around each
/// vertex of `grid` on block `b`, evenly spaced, so a vertex's cell has one for each of the
/// elevation's own cells in it. Numbered over the whole ground, from its north-west corner.
struct Samples<'a> {
    b: &'a terrain::Block,
    grid: Grid,
    across: usize,
    down: usize,
}

impl<'a> Samples<'a> {
    /// The points for elevation whose grid `pixel` gives a map point's place on, in its cells, and
    /// of which `known` is a place.
    fn of(b: &'a terrain::Block, grid: Grid, known: Option<Coord>, pixel: impl Fn(Coord) -> Option<(f64, f64)>) -> Samples<'a> {
        let (cx, cy) = ((b.x1 - b.x0) / grid.nx as f64, (b.y1 - b.y0) / grid.ny as f64);
        let (mx, my) = ((b.x0 + b.x1) / 2.0, (b.y0 + b.y1) / 2.0);
        let (mut across, mut down) = (0.0f64, 0.0f64);
        let corners = [(mx, my), (b.x0, b.y0), (b.x0, b.y1), (b.x1, b.y0), (b.x1, b.y1)].map(|(x, y)| Coord::new(x, y));
        for Coord { x, y } in corners.into_iter().chain(known) {
            let Some(p) = pixel(Coord::new(x, y)) else { continue };
            // The elevation's cells in a step to either side, the fewer of the two: a step over
            // 180° can land a whole turn away. One that leaves the elevation's grid both ways, a
            // step much wider than the DEM, is counted from the first of its halves that doesn't.
            let step = |dx: f64, dy: f64| {
                let cells = |s: f64| pixel(Coord::new(x + s * dx, y + s * dy)).map(|q| (q.0 - p.0).hypot(q.1 - p.1) / s.abs());
                let either = |s: f64| [cells(s), cells(-s)].into_iter().flatten().filter(|n| n.is_finite()).reduce(f64::min);
                (0..32).find_map(|halved| either(0.5f64.powi(halved))).unwrap_or(0.0)
            };
            (across, down) = (across.max(step(cx, 0.0)), down.max(step(0.0, cy)));
        }
        // A tenth of a cell over isn't another one: a 30 m spacing on a 30 m DEM reads each height
        // once, though projections make their metres differ a little.
        let points = |cells: f64| (cells - 0.1).ceil().clamp(1.0, 65_536.0) as usize;
        Samples { b, grid, across: points(across), down: points(down) }
    }

    /// How many there are across and down the ground.
    fn size(&self) -> (usize, usize) {
        ((self.grid.nx + 1) * self.across, (self.grid.ny + 1) * self.down)
    }

    /// Where the sample in column `s` and row `t` lies (Web Mercator). Where a vertex has one, it
    /// is the vertex, those on the box's edges kept inside it by a billionth of the box, which
    /// rounding could put off a DEM the box is the whole of.
    fn at(&self, s: usize, t: usize) -> Coord {
        let along = |i: usize, each: usize, cells: usize| {
            let u = ((i as f64 + 0.5) / each as f64 - 0.5) / cells as f64;
            if each == 1 { u.clamp(1e-9, 1.0 - 1e-9) } else { u }
        };
        let (u, v) = (along(s, self.across, self.grid.nx), along(t, self.down, self.grid.ny));
        Coord::new(self.b.x0 + (self.b.x1 - self.b.x0) * u, self.b.y1 - (self.b.y1 - self.b.y0) * v)
    }
}

/// The mean height at each vertex, as its samples come in.
struct Means {
    sum: Vec<f64>,
    read: Vec<u32>,
}

impl Means {
    fn of(grid: Grid) -> Means {
        let n = (grid.nx + 1) * (grid.ny + 1);
        Means { sum: vec![0.0; n], read: vec![0; n] }
    }

    /// Adds the heights of the samples in columns `s` and rows `t`, row by row; NaN for none.
    fn add(&mut self, samples: &Samples, s: &Range<usize>, t: &Range<usize>, heights: &[f32]) {
        for (row, line) in t.clone().zip(heights.chunks(s.len().max(1))) {
            let first = row / samples.down * (samples.grid.nx + 1);
            for (col, h) in s.clone().zip(line).filter(|(_, h)| h.is_finite()) {
                let i = first + col / samples.across;
                self.sum[i] += f64::from(*h);
                self.read[i] += 1;
            }
        }
    }

    /// The means; NaN where no sample had a height.
    fn heights(self) -> Vec<f32> {
        self.sum.into_iter().zip(self.read).map(|(sum, n)| if n > 0 { (sum / f64::from(n)) as f32 } else { f32::NAN }).collect()
    }
}

/// The mean heights (metres, before exaggeration, water left out) at `grid`'s vertices on block `b`
/// over elevation tiles already read, row by row from the north-west corner; NaN for none.
pub(super) fn over_tiles(ground: &Ground, b: &terrain::Block, grid: Grid) -> Result<Vec<f32>, String> {
    let samples = Samples::of(b, grid, None, |m| ground.grid_point(m));
    let (across, down) = samples.size();
    let mut means = Means::of(grid);
    for t in 0..down {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let row: Vec<f32> = (0..across).map(|s| ground.raw_height(samples.at(s, t)).map_or(f32::NAN, |h| h as f32)).collect();
        means.add(&samples, &(0..across), &(t..t + 1), &row);
    }
    Ok(means.heights())
}

/// What [`over_dem`] says when it read the overview a layer holds, not its file.
pub(super) struct Coarser {
    pub(super) layer: String,
    pub(super) held: (u32, u32),
    pub(super) full: (u32, u32),
    pub(super) why: String,
}

/// [`over_tiles`] over the DEM of `map`'s layer `name`: from its file at its full size when the
/// layer holds an overview of it, with what to say of the reading.
pub(super) fn over_dem(
    map: &rustgis_map::Map,
    name: &str,
    b: &terrain::Block,
    grid: Grid,
) -> Result<(Vec<f32>, Vec<Note>, Option<Coarser>), String> {
    let gone = || format!("the terrain's DEM layer '{name}' isn't loaded");
    let layer = map.layer_by_name(name).ok_or_else(gone)?;
    let held =
        layer.raster.as_ref().and_then(|r| r.preview_ok("the block's ground where its file isn't read").cloned()).ok_or_else(gone)?;
    let Some(full) = held.overview else {
        return Ok((of_raster(&held, b, grid)?, Vec::new(), None));
    };
    let coarser = |dem: &Raster, why: String| Coarser { layer: layer.name.clone(), held: (dem.width, dem.height), full, why };
    #[cfg(not(target_arch = "wasm32"))]
    let why = match dem_file(layer) {
        Some(input) => {
            let (read, notes) = super::workflows::noting_reads(|| of_file(&input, full, b, grid));
            match read {
                Ok(heights) => return Ok((heights, notes, None)),
                Err(why) => {
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    // One that isn't read by parts is read at the finest level that fits, all of it.
                    let placed = input.file().is_some_and(|(_, path)| rustgis_data::raster::world::beside(path.as_ref()).is_some());
                    let why = if placed { "a file with a world file beside it isn't read a part at a time".to_string() } else { why };
                    let (read, notes) = super::workflows::noting_reads(|| input.read());
                    if let Ok(read) = read {
                        let coarser = read.raster.overview.is_some().then(|| coarser(&read.raster, why));
                        return Ok((of_raster(&read.raster, b, grid)?, notes, coarser));
                    }
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    why
                }
            }
        }
        None => "only a GeoTIFF on this computer is read again at its full size".to_string(),
    };
    #[cfg(target_arch = "wasm32")]
    let why = "the web app reads no file again".to_string();
    Ok((of_raster(&held, b, grid)?, Vec::new(), Some(coarser(&held, why))))
}

/// The DEM `layer`'s file, when it is one read again at its full size.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn dem_file(layer: &rustgis_map::Layer) -> Option<Input> {
    let input = Input::of_layer(layer).ok()?;
    if input.file().is_some() {
        return Some(input);
    }
    let rl = layer.raster.as_ref()?;
    let held = rl.preview_ok("its file's system, units and revision").cloned()?;
    let path = super::raster::export_full::file_of(rl)?;
    Some(Input::of_file(layer.id, &layer.name, held, path, rl.open_guard.clone()))
}

/// The heights at the samples in columns `s` and rows `t` on `dem`, row by row; NaN for none.
fn read(dem: &Raster, samples: &Samples, s: &Range<usize>, t: &Range<usize>) -> Result<Vec<f32>, String> {
    let width = s.len();
    rustgis_analysis::rasterops::per_index(
        width * t.len(),
        width,
        8,
        || (),
        |(), i| terrain::dem_height(dem, samples.at(s.start + i % width, t.start + i / width)).map_or(f32::NAN, |h| h as f32),
    )
}

/// Runs `part` over `samples` split in parts of `size` samples a side at most, counted as the
/// run's progress.
fn in_parts(
    samples: &Samples,
    size: (usize, usize),
    mut part: impl FnMut(Range<usize>, Range<usize>) -> Result<(), String>,
) -> Result<(), String> {
    let (across, down) = samples.size();
    let (pw, ph) = (size.0.max(1), size.1.max(1));
    rustgis_data::progress::begin(across.div_ceil(pw) * down.div_ceil(ph));
    for t in (0..down).step_by(ph) {
        for s in (0..across).step_by(pw) {
            rustgis_analysis::control::uncounted(|| part(s..(s + pw).min(across), t..(t + ph).min(down)))?;
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// The mean heights over `dem`, held whole.
fn of_raster(dem: &Raster, b: &terrain::Block, grid: Grid) -> Result<Vec<f32>, String> {
    let place = Place { dem, transform: dem.transform, size: (dem.width, dem.height) };
    let samples = Samples::of(b, grid, place.middle(), |m| place.on(m));
    let mut means = Means::of(grid);
    in_parts(&samples, (PART, PART), |s, t| {
        if place.under(&samples, &s, &t).is_some() {
            means.add(&samples, &s, &t, &read(dem, &samples, &s, &t)?);
        }
        Ok(())
    })?;
    Ok(means.heights())
}

/// The mean heights over the DEM in `input`'s file, `full` columns and rows, each part read from
/// the file as it is needed.
#[cfg(not(target_arch = "wasm32"))]
fn of_file(input: &Input, full: (u32, u32), b: &terrain::Block, grid: Grid) -> Result<Vec<f32>, String> {
    let (layer, path) = input.file().ok_or("the DEM has no file")?;
    let reading = super::in_blocks::Reading::of(input, layer, path, full);
    let place = Place { dem: input.held(), transform: reading.grid()?, size: full };
    let said = super::gp::ReadNote::rounded(reading.layer(), 0);
    let file = File { place, reading: &reading, said: std::cell::RefCell::new(said) };
    let samples = Samples::of(b, grid, file.place.middle(), |m| file.place.on(m));
    let mut means = Means::of(grid);
    // A file in strips is decoded its whole width at a time: parts as wide as the ground, where
    // that much of the file fits, decode each strip once or twice.
    let strips = file.reading.chunk().is_some_and(|(w, _)| w >= full.0) && file.reading.part_fits(full.0, PART as u32);
    let size = if strips { (samples.size().0, PART / 4) } else { (PART, PART) };
    in_parts(&samples, size, |s, t| file.add(&samples, s, t, &mut means))?;
    super::workflows::note_in_run(file.said.into_inner());
    Ok(means.heights())
}

/// [`over_dem`] from the file of `map`'s layer `name` a part at a time and no other way, for the
/// `cells` across and down block `b`: an export whose parts fail reads the file whole instead.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn by_parts(map: &rustgis_map::Map, name: &str, b: &terrain::Block, (nx, ny): (usize, usize)) -> Result<Vec<f32>, String> {
    let layer = map.layer_by_name(name).ok_or("no such layer")?;
    let full = layer.raster.as_ref().and_then(|r| r.preview_ok("its file's size")?.overview).ok_or("held whole")?;
    of_file(&dem_file(layer).ok_or("no file")?, full, b, Grid { nx, ny, cell: 0.0, capped: None })
}

/// Where a DEM's grid lies.
struct Place<'a> {
    /// The DEM, or an overview of it: its system, and whether it goes once round the Earth.
    dem: &'a Raster,
    /// Its full grid, and that grid's columns and rows.
    transform: GeoTransform,
    size: (u32, u32),
}

impl Place<'_> {
    /// The map point at the grid's middle.
    fn middle(&self) -> Option<Coord> {
        let (w, h) = (f64::from(self.size.0), f64::from(self.size.1));
        let t = &self.transform;
        let at = Coord::new(t.origin_x + t.pixel_width * w / 2.0, t.origin_y + t.pixel_height * h / 2.0);
        self.dem.transformer().to_lonlat(at).map(rustgis_geom::lonlat_to_merc)
    }

    /// Where a map point falls on the grid, in its cells, as [`Raster::wrap_col`] brings a
    /// longitude a turn away onto it, but by the file's own columns, which the overview held has
    /// fewer of; `None` where its system has no such place.
    fn pixel(&self, m: Coord) -> Option<(f64, f64)> {
        let to = self.dem.transformer();
        let (x, y) = self.transform.to_pixel(to.from_merc(m)?);
        let w = f64::from(self.size.0);
        let round = x.rem_euclid(360.0 / self.transform.pixel_width.abs());
        Some((if to.is_geographic() && !(0.0..w).contains(&x) && round < w { round } else { x }, y))
    }

    /// [`Place::pixel`] on the grid or within its size of it: further off, a projection's metres
    /// say nothing of its cells.
    fn on(&self, m: Coord) -> Option<(f64, f64)> {
        let (w, h) = (f64::from(self.size.0), f64::from(self.size.1));
        self.pixel(m).filter(|(x, y)| (-w..=2.0 * w).contains(x) && (-h..=2.0 * h).contains(y))
    }

    /// The columns and rows under the samples in columns `s` and rows `t`, with the cells
    /// beside them a height between cells is read from; `None` when they lie off it.
    fn under(&self, samples: &Samples, s: &Range<usize>, t: &Range<usize>) -> Option<((u32, u32), (u32, u32))> {
        /// Points along each side of the part its place on the file is found from.
        const ALONG: usize = 64;
        let on = |r: &Range<usize>, i: usize| r.start + (r.len() - 1) * i / ALONG;
        let (w, h) = self.size;
        let sides = (0..=ALONG).flat_map(|i| [(on(s, i), t.start), (on(s, i), t.end - 1), (s.start, on(t, i)), (s.end - 1, on(t, i))]);
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        let mut all = true;
        for at in sides.map(|(s, t)| self.pixel(samples.at(s, t)).filter(|(x, y)| x.is_finite() && y.is_finite())) {
            let Some((x, y)) = at else {
                all = false;
                continue;
            };
            (lo, hi) = ([lo[0].min(x), lo[1].min(y)], [hi[0].max(x), hi[1].max(y)]);
        }
        // Partly where the DEM's system has no places: how far it reaches isn't known.
        if !all && lo[0] <= hi[0] {
            return Some(((0, w), (0, h)));
        }
        let span = |lo: f64, hi: f64, n: u32| {
            let (a, b) = ((lo - 2.0).floor().max(0.0), (hi + 2.0).ceil().min(f64::from(n)));
            (a < b).then_some((a as u32, b as u32))
        };
        // Beside the seam of a DEM round the Earth, its heights are between cells of both ends.
        let seam = self.dem.full_turn_width().is_some() && (lo[0] < 1.0 || hi[0] > f64::from(w) - 1.0);
        // A part over the seam has its columns at both ends of the grid, those nearest them perhaps
        // between two of the points looked at.
        let over = self.dem.transformer().is_geographic() && hi[0] - lo[0] > f64::from(w) / 2.0;
        Some((if seam || over { (0, w) } else { span(lo[0], hi[0], w)? }, span(lo[1], hi[1], h)?))
    }
}

/// A DEM's file read a part at a time.
#[cfg(not(target_arch = "wasm32"))]
struct File<'a> {
    place: Place<'a>,
    reading: &'a super::in_blocks::Reading,
    /// What reading the parts took from their values, those in two parts counted twice.
    said: std::cell::RefCell<super::gp::ReadNote>,
}

#[cfg(not(target_arch = "wasm32"))]
impl File<'_> {
    /// Adds to `means` the samples in columns `s` and rows `t`, in halves while the part of the
    /// file under them is too large to read at once.
    fn add(&self, samples: &Samples, s: Range<usize>, t: Range<usize>, means: &mut Means) -> Result<(), String> {
        let Some((cols, rows)) = self.place.under(samples, &s, &t) else { return Ok(()) };
        if self.reading.part_fits(cols.1 - cols.0, rows.1 - rows.0) {
            let (part, _count, lost) = self.reading.window([cols.0, rows.0, cols.1, rows.1])?;
            self.said.borrow_mut().add_part(&part.raster, lost, true);
            means.add(samples, &s, &t, &read(&part.raster, samples, &s, &t)?);
            return Ok(());
        }
        let (i, j) = (s.start + s.len() / 2, t.start + t.len() / 2);
        if t.len() > 1 {
            self.add(samples, s.clone(), t.start..j, means)?;
            self.add(samples, s, j..t.end, means)
        } else if s.len() > 1 {
            self.add(samples, s.start..i, t.clone(), means)?;
            self.add(samples, i..s.end, t, means)
        } else {
            Err(format!("{}: a part of its file doesn't fit in memory", self.reading.layer()))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, Crs};

    /// A part as long as the app reads, over the seam of a DEM stored from 0 to 360°, and of one
    /// that stops short of it: every sample on the DEM is in the columns read, though the points
    /// looked at pass over those beside the seam.
    #[test]
    fn a_part_over_the_seam_reads_every_column_its_samples_are_in() {
        let walls = rustgis_map::Rgba([0; 4]);
        for w in [2880, 2800] {
            let degrees = 0.125;
            let transform = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: degrees, pixel_height: -degrees };
            let values = vec![vec![1.0; w as usize * 16]];
            let dem = Raster::new("dem", w, 16, values, transform, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            let place = Place { dem: &dem, transform, size: (w, 16) };
            for before in [98.5, 103.5, 108.5] {
                let at = |cell: f64, lat: f64| rustgis_geom::lonlat_to_merc(Coord::new(cell * degrees, lat));
                let (a, b) = (at(-before, -0.9), at(1023.0 - before, 0.9));
                let b = terrain::Block {
                    x0: a.x,
                    y0: a.y,
                    x1: b.x,
                    y1: b.y,
                    base: 0.0,
                    settled: true,
                    walls,
                    circle: None,
                    outline: None,
                    without_height: 0.0,
                };
                let samples = Samples { b: &b, grid: Grid { nx: 1023, ny: 7, cell: 0.0, capped: None }, across: 1, down: 1 };
                let ((from, to), _) = place.under(&samples, &(0..1024), &(0..8)).unwrap();
                for s in 0..1024 {
                    let (x, _) = place.pixel(samples.at(s, 3)).unwrap();
                    let on = (0.0..f64::from(w)).contains(&x);
                    assert!(!on || (f64::from(from)..f64::from(to)).contains(&x), "{w} columns, sample {s} at {x}: {from} to {to} read");
                }
            }
        }
    }
}
