//! Raster operations: terrain (slope, aspect, hillshade), band arithmetic, remapping, resampling
//! onto another grid, weighted overlay, viewsheds, lines of sight, profiles, IDW interpolation,
//! k-means classification and change detection. Outputs are new pixel arrays on a raster's grid.

use std::ops::Range;

use rustgis_data::raster::{BandStats, ColorHint, Crs, GeoTransform, Raster, Transformer};
use rustgis_geom::{Coord, Extent};

/// Grid refusal shared by interpolation, density, rasterization and workspace mosaics.
pub fn grid_budget_error(width: usize, height: usize, allowed: usize) -> String {
    fn grouped(value: usize) -> String {
        let digits = value.to_string();
        let mut text = String::with_capacity(digits.len() + digits.len() / 3);
        for (i, digit) in digits.chars().enumerate() {
            if i > 0 && (digits.len() - i).is_multiple_of(3) {
                text.push(',');
            }
            text.push(digit);
        }
        text
    }
    rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
        "The requested grid exceeds the memory budget.\nRequested grid: {} × {} cells\nAllowed cell count: {} cells\nUse a larger cell size or a smaller extent.",
        grouped(width), grouped(height), grouped(allowed),
    ))
}

/// The no-data value written by these operations.
pub const NODATA: f32 = -3.4e38;
/// The fewest pixels [`max_pixels`] allows, and its limit in the browser.
pub const PIXELS_FLOOR: usize = 64_000_000;
/// The most [`max_pixels`] allows, however much memory the computer has (2 GB a band).
pub const PIXELS_CEILING: usize = 512_000_000;

/// Largest output raster built (pixels): on the desktop, as many as a quarter of the computer's
/// memory holds at 16 bytes each (a tool holds its input, its output and a working grid or two),
/// from [`PIXELS_FLOOR`] up to [`PIXELS_CEILING`] (#1291 step 2).
/// Less once RustGIS holds more than half the memory, never below the floor ([`rustgis_data::memory::planned`], #2431).
pub fn max_pixels() -> usize {
    rustgis_data::memory::planned(PIXELS_FLOOR, PIXELS_CEILING, 16)
}

/// Room for a grid of `w × h` cells of `T` (an output band, or a working grid of one), empty: a
/// grid the machine can't hold is an error saying so, instead of ending the program
/// ([`rustgis_data::raster::grid`]).
pub fn grid<T>(w: usize, h: usize) -> Result<Vec<T>, String> {
    rustgis_data::raster::grid(w, h).map_err(|e| e.to_string())
}

/// A `w × h` band filled with `fill` ([`grid`]).
pub fn new_band<T: Clone>(w: usize, h: usize, fill: T) -> Result<Vec<T>, String> {
    rustgis_data::raster::filled(w, h, fill).map_err(|e| e.to_string())
}

/// A new single- or multi-band raster on `r`'s grid.
pub fn derive(r: &Raster, name: &str, bands: Vec<Vec<f32>>) -> Result<Raster, String> {
    r.require_coordinates_coded()?;
    Raster::new(name, r.width, r.height, bands, r.transform, r.crs, Some(NODATA as f64), ColorHint::Gray, "Float32")
        .map_err(|e| e.to_string())
}

/// [`derive`] for a [`hillshade`]'s pixels: one band of whole numbers 1–255 stored as bytes
/// (`UInt8`), with 0 as no-data, so it is written as 8-bit samples, not 32-bit floats.
///
/// Its statistics come from how many cells hold each value, counted on several threads
/// ([`BandStats::of_byte_counts`]), the same as [`Raster::new`] makes by reading the cells twice,
/// one of the passes on one thread; cells that aren't whole numbers to 255 take that way instead.
pub fn derive_hillshade(r: &Raster, name: &str, mut shade: Vec<f32>) -> Result<Raster, String> {
    r.require_coordinates_coded()?;
    for v in &mut shade {
        if !v.is_finite() || *v < 1.0 {
            *v = 0.0;
        }
    }
    let Some(stats) = byte_stats(&shade)? else {
        return Raster::new(name, r.width, r.height, vec![shade], r.transform, r.crs, Some(0.0), ColorHint::Gray, "UInt8")
            .map_err(|e| e.to_string());
    };
    let mut out = Raster::unmeasured(name, r.width, r.height, vec![shade], r.transform, r.crs, Some(0.0), ColorHint::Gray, "UInt8")
        .map_err(|e| e.to_string())?;
    if let Some(band) = out.bands.first_mut() {
        band.stats = stats;
    }
    Ok(out)
}

/// The cells [`byte_stats`] counts at a time: its 2 KB of counts for each are 0.05% of their cells.
const BYTE_COUNT_CHUNK: usize = 1 << 20;

/// The statistics of `cells` with 0 as no-data, from how many hold each value, when every one is
/// a whole number from 0 to 255; `None` when one isn't.
fn byte_stats(cells: &[f32]) -> Result<Option<BandStats>, String> {
    let chunks: Vec<&[f32]> = cells.chunks(BYTE_COUNT_CHUNK).collect();
    crate::control::begin(chunks.len());
    // Two chunks (more than a million cells) before threads pay off; each thread takes one at a
    // time, as there are few of them.
    let threads = crate::parallel::threads_for_each(chunks.len(), 2, 0);
    let counted = crate::parallel::try_map_each_on(
        &chunks,
        threads,
        || (),
        |_, _, chunk: &&[f32]| {
            let mut counts = [0u64; 256];
            for &v in *chunk {
                let byte = v as u8;
                if f32::from(byte) != v {
                    return Ok::<_, String>(None);
                }
                if let Some(c) = counts.get_mut(usize::from(byte)) {
                    *c += 1;
                }
            }
            Ok(Some(counts))
        },
    )?;
    let mut counts = [0u64; 256];
    for chunk in counted {
        let Some(chunk) = chunk else { return Ok(None) };
        counts.iter_mut().zip(chunk).for_each(|(a, b)| *a += b);
    }
    Ok(BandStats::of_byte_counts(&counts, Some(0)))
}

fn band(r: &Raster, b: usize) -> Result<&[f32], String> {
    r.bands.get(b).map(|b| b.data.as_slice()).ok_or_else(|| format!("{} has no band {}", r.name, b + 1))
}

/// Elevation at (col, row), clamped to the grid edge; `None` for no-data.
fn z(r: &Raster, data: &[f32], col: i64, row: i64) -> Option<f32> {
    let c = col.clamp(0, r.width as i64 - 1) as usize;
    let rr = row.clamp(0, r.height as i64 - 1) as usize;
    data.get(rr * r.width as usize + c).copied().filter(|v| r.is_valid(*v))
}

/// Elevation at (col, row) inside the grid only; `None` outside it or for no-data.
fn z_in(r: &Raster, data: &[f32], col: i64, row: i64) -> Option<f32> {
    if col < 0 || row < 0 || col >= i64::from(r.width) || row >= i64::from(r.height) {
        return None;
    }
    data.get(row as usize * r.width as usize + col as usize).copied().filter(|v| r.is_valid(*v))
}

/// The surface gradient (dz/dx east, dz/dy north) at a cell (Horn's method), in metres per metre.
/// Outside-grid neighbours use the nearest edge cell; an invalid sampled neighbour uses the
/// centre elevation. With `compute_edges` false a neighbour outside the grid or no-data gives
/// no gradient, so the cell is left empty. A missing centre is rejected by the terrain
/// traversal before this call.
fn gradient(r: &Raster, data: &[f32], col: i64, row: i64, zf: f64, (cx, cy): (f64, f64), compute_edges: bool) -> Option<(f64, f64)> {
    let g = |dc: i64, dr: i64| {
        let at = if compute_edges { z(r, data, col + dc, row + dr) } else { z_in(r, data, col + dc, row + dr) };
        at.or_else(|| if compute_edges { z(r, data, col, row) } else { None }).map(|v| v as f64 * zf)
    };
    let (a, b, c) = (g(-1, -1)?, g(0, -1)?, g(1, -1)?);
    let (d, f) = (g(-1, 0)?, g(1, 0)?);
    let (gg, h, i) = (g(-1, 1)?, g(0, 1)?, g(1, 1)?);
    let dzdx = ((c + 2.0 * f + i) - (a + 2.0 * d + gg)) / (8.0 * cx);
    // In a north-up grid rows run south, so the difference is top minus bottom.
    let dzdy = ((a + 2.0 * b + c) - (gg + 2.0 * h + i)) / (8.0 * cy);
    // A grid stored bottom up (a positive pixel height) or right to left runs the other way.
    Some((dzdx * r.transform.pixel_width.signum(), dzdy * -r.transform.pixel_height.signum()))
}

/// `f` of each of `r`'s cells, no-data where it gives none. `cost` is a cell's work in
/// [`crate::parallel::MIN_ROW_WORK`]'s units (some 30 ns each).
fn per_cell(r: &Raster, cost: usize, f: impl Fn(i64, i64) -> Option<f64> + Sync) -> Result<Vec<f32>, String> {
    per_cell_on(None, r, cost, f)
}

/// [`per_cell`] on `threads` threads (none: as many as pay off). Each cell writes only itself, so
/// rows go on several threads (#1252).
fn per_cell_on(threads: Option<usize>, r: &Raster, cost: usize, f: impl Fn(i64, i64) -> Option<f64> + Sync) -> Result<Vec<f32>, String> {
    let (w, h) = (r.width as usize, r.height as usize);
    let mut out = new_band(w, h, NODATA)?;
    if w == 0 {
        return Ok(out);
    }
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(h, w.saturating_mul(h).saturating_mul(cost), 0));
    crate::control::begin(h);
    crate::parallel::for_each_row(
        out.chunks_mut(w),
        threads,
        || (),
        |_, row, line: &mut [f32]| {
            for (col, slot) in line.iter_mut().enumerate() {
                *slot = f(col as i64, row as i64).filter(|v| v.is_finite()).map(|v| v as f32).unwrap_or(NODATA);
            }
        },
    )?;
    Ok(out)
}

/// `f` of each of `n` cells by index, `chunk` cells at a time on as many threads as pay off, each
/// with its own `scratch()`: a cell writes only itself. `cost` is a cell's work as in
/// [`per_cell`]; the chunks count toward the run's progress, and a cancelled run stops (#1291).
pub fn per_index<S>(
    n: usize,
    chunk: usize,
    cost: usize,
    scratch: impl Fn() -> S + Sync,
    f: impl Fn(&mut S, usize) -> f32 + Sync,
) -> Result<Vec<f32>, String> {
    let mut out = new_band(n, 1, NODATA)?;
    let chunk = chunk.max(1);
    let lines = n.div_ceil(chunk);
    let threads = crate::parallel::threads_for_rows(lines, n.saturating_mul(cost), 0);
    crate::control::begin(lines);
    crate::parallel::for_each_row(out.chunks_mut(chunk), threads, scratch, |s, line, cells: &mut [f32]| {
        for (k, slot) in cells.iter_mut().enumerate() {
            *slot = f(s, line * chunk + k);
        }
    })?;
    Ok(out)
}

/// The cells [`weighted_overlay`] makes at a time: its criteria carry no grid, so no rows.
const OVERLAY_CHUNK: usize = 1 << 14;

/// Output cells that needed a boundary clamp or a centre-filled invalid neighbour. One cell
/// may be in both counts; missing centres are excluded. The counts describe a caller's kept
/// rectangle, so tiled runs do not count their disposable margins again.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TerrainEdges {
    pub clamped: usize,
    pub filled: usize,
    /// Repeated intermediate tile-margin evaluations make these counts upper bounds.
    pub at_most: bool,
}

/// A counted traversal's accumulators. Only scalar fallback cells can need either treatment;
/// the fast path already proved that all eight neighbours are valid and in bounds.
struct TerrainCounter {
    core: Option<[usize; 4]>,
    clamped: std::sync::atomic::AtomicUsize,
    filled: std::sync::atomic::AtomicUsize,
}

impl TerrainCounter {
    fn new(core: Option<[usize; 4]>) -> Self {
        Self { core, clamped: Default::default(), filled: Default::default() }
    }

    /// Observes a valid scalar output in the same pass that made it. Eight bounded lookups
    /// distinguish actual NoData substitution from a clamped but valid edge neighbour.
    fn observe(&self, r: &Raster, data: &[f32], col: i64, row: i64) {
        use std::sync::atomic::Ordering;
        let Some([x0, y0, x1, y1]) = self.core else { return };
        if col < x0 as i64 || row < y0 as i64 || col >= x1 as i64 || row >= y1 as i64 {
            return;
        }
        if col == 0 || row == 0 || col + 1 == i64::from(r.width) || row + 1 == i64::from(r.height) {
            self.clamped.fetch_add(1, Ordering::Relaxed);
        }
        if [(-1, -1), (0, -1), (1, -1), (-1, 0), (1, 0), (-1, 1), (0, 1), (1, 1)]
            .iter()
            .any(|(dc, dr)| z(r, data, col + dc, row + dr).is_none())
        {
            self.filled.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn finish(&self) -> TerrainEdges {
        use std::sync::atomic::Ordering;
        TerrainEdges { clamped: self.clamped.load(Ordering::Relaxed), filled: self.filled.load(Ordering::Relaxed), at_most: false }
    }
}

/// How terrain functions (`slope`, `aspect`, `hillshade`) measure cell sizes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TerrainMethod {
    /// Stored cell sizes (geographic rasters converted at their centre latitude): the default.
    #[default]
    Planar,
    /// On a Mercator elevation model, each row's x and y cell sizes are scaled by
    /// [`Crs::mercator_ground_scale`] at that row's centre latitude. Other coordinate systems
    /// keep their planar cell sizes.
    Ground,
}

impl TerrainMethod {
    /// The method named `name` (`"planar"` or `"ground"`, ignoring ASCII case); `None` for any other.
    pub fn named(name: &str) -> Option<TerrainMethod> {
        if name.eq_ignore_ascii_case("planar") {
            Some(TerrainMethod::Planar)
        } else if name.eq_ignore_ascii_case("ground") {
            Some(TerrainMethod::Ground)
        } else {
            None
        }
    }
}

/// Precomputed cell sizes for a terrain traversal: one pair for the whole raster, one per row
/// for east-first Mercator rasters, or one per column for north-first (`+axis=neu`) Mercator rasters.
enum GroundCells {
    Fixed((f64, f64)),
    ByRow(Vec<(f64, f64)>),
    ByCol(Vec<(f64, f64)>),
}

/// Draw the interior from three borrowed rows; edges and no-data keep the scalar path. On
/// `threads` threads (none: as many as pay off). Each output row is made from the
/// three input rows around it and written where it lies, so rows go on several threads (#1252).
/// Its cells measured on `ground` when given ([`Raster::cell_size_m_on`]), as the whole raster of
/// which `r` is a part measures them, else on `r`'s own. With [`TerrainMethod::Ground`] on a
/// Mercator raster, each row's (or column's, for north-first `+axis=neu` definitions) cell size is
/// scaled by [`Crs::mercator_ground_scale`] at its centre latitude; any row or column whose scale
/// cannot be computed refuses the run rather than silently falling back to planar.
#[expect(clippy::too_many_arguments, reason = "internal traversal shared by terrain_reported and its parallel-equivalence tests")]
fn terrain_counted_on(
    threads: Option<usize>,
    r: &Raster,
    data: &[f32],
    zf: f64,
    ground: Option<&Extent>,
    core: Option<[usize; 4]>,
    method: TerrainMethod,
    compute_edges: bool,
    f: impl Fn(f64, f64) -> f64 + Sync,
) -> Result<(Vec<f32>, TerrainEdges), String> {
    let (w, h) = (r.width as usize, r.height as usize);
    let cell = ground.map_or_else(|| r.cell_size_m(), |g| r.cell_size_m_on(g));
    let use_ground = method == TerrainMethod::Ground && r.crs.is_mercator();
    let ground_cells = if use_ground {
        if r.mercator_north_first() {
            let mut cols = Vec::new();
            cols.try_reserve_exact(w).map_err(|_| format!("raster is too wide ({w} columns)"))?;
            for col in 0..w {
                if col & 1023 == 0 {
                    crate::control::check()?;
                }
                let Some(c) = r.mercator_col_cell_size(col) else {
                    return Err(format!(
                        "cannot compute Mercator ground scale for column {col} (latitude out of range); use method \"planar\" or clip the DEM away from the poles"
                    ));
                };
                cols.push(c);
            }
            GroundCells::ByCol(cols)
        } else {
            let mut rows = Vec::new();
            rows.try_reserve_exact(h).map_err(|_| format!("raster is too tall ({h} rows)"))?;
            for row in 0..h {
                if row & 1023 == 0 {
                    crate::control::check()?;
                }
                let Some(c) = r.mercator_row_cell_size(row) else {
                    return Err(format!(
                        "cannot compute Mercator ground scale for row {row} (latitude out of range); use method \"planar\" or clip the DEM away from the poles"
                    ));
                };
                rows.push(c);
            }
            GroundCells::ByRow(rows)
        }
    } else {
        GroundCells::Fixed(cell)
    };
    let cell_at = |col: usize, row: usize| -> Option<(f64, f64)> {
        match &ground_cells {
            GroundCells::Fixed(c) => Some(*c),
            GroundCells::ByRow(rows) => rows.get(row).copied(),
            GroundCells::ByCol(cols) => cols.get(col).copied(),
        }
    };
    let counts = TerrainCounter::new(core);
    let scalar_with = |c: i64, row: i64, cell: (f64, f64)| {
        z(r, data, c, row)?;
        let (x, y) = gradient(r, data, c, row, zf, cell, compute_edges)?;
        let value = f(x, y);
        if value.is_finite() {
            counts.observe(r, data, c, row);
        }
        Some(value)
    };
    let scalar = |c: i64, row: i64| {
        let cell = cell_at(c.max(0) as usize, row.max(0) as usize)?;
        scalar_with(c, row, cell)
    };
    let Some(len) = w.checked_mul(h) else { return per_cell(r, 1, scalar).map(|pixels| (pixels, counts.finish())) };
    if w < 3 || h < 3 || data.len() != len {
        return per_cell(r, 1, scalar).map(|pixels| (pixels, counts.finish()));
    }
    let value = |v: Option<f64>| v.filter(|v| v.is_finite()).map(|v| v as f32).unwrap_or(NODATA);
    let mut out = new_band(w, h, NODATA)?;
    // A cell's gradient and its function cost about one unit of the threshold's (some 30 ns).
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(h, len, 0));
    crate::control::begin(h);
    crate::parallel::for_each_row(
        out.chunks_mut(w),
        threads,
        || (),
        |_, row, line: &mut [f32]| {
            let row_cell = match &ground_cells {
                GroundCells::Fixed(c) => Some(*c),
                GroundCells::ByRow(rows) => rows.get(row).copied(),
                GroundCells::ByCol(_) => None,
            };
            let cell_for = |col: usize| -> Option<(f64, f64)> { row_cell.or_else(|| cell_at(col, row)) };
            // The first and last rows, and each row's first and last cells, take the edge path.
            let edge = |col: usize| value(cell_for(col).and_then(|c| scalar_with(col as i64, row as i64, c)));
            let (Some(top), Some(mid), Some(bottom)) = (
                row.checked_sub(1).and_then(|t| data.get(t * w..(t + 1) * w)),
                data.get(row * w..(row + 1) * w),
                data.get((row + 1) * w..(row + 2) * w),
            ) else {
                for (col, o) in line.iter_mut().enumerate() {
                    *o = edge(col);
                }
                return;
            };
            // Three rows without a no-data or non-finite cell, over a known cell size: no cell
            // needs its neighbours checked, so the interior is a straight pass over the rows. The
            // rows are looked at here, on the thread that makes the row, so Cancel is looked at
            // between rows as for any other. The arithmetic is the general path's below, cell for
            // cell.
            if let Some(cell) = row_cell
                && [top, mid, bottom].iter().all(|s| s.iter().all(|v| r.is_valid(*v)))
                && w >= 3
            {
                let (sx, sy) = (r.transform.pixel_width.signum(), -r.transform.pixel_height.signum());
                let (dx, dy) = (8.0 * cell.0, 8.0 * cell.1);
                if let Some(first) = line.first_mut() {
                    *first = edge(0);
                }
                if let Some(last) = line.last_mut() {
                    *last = edge(w - 1);
                }
                let inner = line.get_mut(1..w - 1).unwrap_or_default();
                for (o, ((t, m), bw)) in inner.iter_mut().zip(top.windows(3).zip(mid.windows(3)).zip(bottom.windows(3))) {
                    let ([a, b0, c], [d, _, f0], [g, hh, i]) = (t, m, bw) else { continue };
                    let [a, b0, c, d, f0, g, hh, i] = [a, b0, c, d, f0, g, hh, i].map(|v| f64::from(*v) * zf);
                    let x = ((c + 2.0 * f0 + i) - (a + 2.0 * d + g)) / dx * sx;
                    let y = ((a + 2.0 * b0 + c) - (g + 2.0 * hh + i)) / dy * sy;
                    *o = value(Some(f(x, y)));
                }
                return;
            }
            for (col, o) in line.iter_mut().enumerate() {
                *o = if col == 0 || col + 1 == w {
                    edge(col)
                } else {
                    let at = |s: &[f32], dc: usize| s.get(col + dc - 1).copied().unwrap_or(f32::NAN);
                    let ([a, b, c], [d, center, f0], [g, hh, i]) =
                        ([0, 1, 2].map(|k| at(top, k)), [0, 1, 2].map(|k| at(mid, k)), [0, 1, 2].map(|k| at(bottom, k)));
                    if !r.is_valid(center) {
                        NODATA
                    } else if [a, b, c, d, f0, g, hh, i].iter().all(|v| r.is_valid(*v)) {
                        let Some(cell) = cell_for(col) else {
                            *o = NODATA;
                            continue;
                        };
                        let [a, b, c, d, f0, g, hh, i] = [a, b, c, d, f0, g, hh, i].map(|v| f64::from(v) * zf);
                        let x = ((c + 2.0 * f0 + i) - (a + 2.0 * d + g)) / (8.0 * cell.0) * r.transform.pixel_width.signum();
                        let y = ((a + 2.0 * b + c) - (g + 2.0 * hh + i)) / (8.0 * cell.1) * -r.transform.pixel_height.signum();
                        value(Some(f(x, y)))
                    } else {
                        edge(col)
                    }
                };
            }
        },
    )?;
    Ok((out, counts.finish()))
}

/// The terrain operation, with the same defaults and formulas as its standalone entrypoint.
#[derive(Clone, Copy, Debug)]
pub enum TerrainFunction {
    Slope,
    SlopePercent,
    Aspect,
    Hillshade { azimuth: f64, altitude: f64 },
}

/// Terrain pixels with boundary-treatment counts and percent-slope overflow count. `core` is
/// the half-open rectangle [left, top, right, bottom] whose outputs the caller retains; None
/// disables boundary counting. Counts are made while traversing, without another raster pass.
/// With `compute_edges` false a cell beside no-data or the raster's edge is left empty rather
/// than computed from clamped or centre-filled neighbours.
#[expect(clippy::too_many_arguments, reason = "terrain options shared by every terrain function")]
pub fn terrain_reported(
    r: &Raster,
    b: usize,
    zf: f64,
    ground: Option<&Extent>,
    core: Option<[usize; 4]>,
    method: TerrainMethod,
    function: TerrainFunction,
    compute_edges: bool,
) -> Result<(Vec<f32>, TerrainEdges, usize), String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let data = band(r, b)?;
    let overflow = AtomicUsize::new(0);
    let (zen, az) = match function {
        TerrainFunction::Hillshade { azimuth, altitude } => ((90.0 - altitude).to_radians(), azimuth.to_radians()),
        _ => (0.0, 0.0),
    };
    let (cos_zen, sin_zen, cos_az, sin_az) = (zen.cos(), zen.sin(), az.cos(), az.sin());
    let (pixels, edges) = terrain_counted_on(None, r, data, zf, ground, core, method, compute_edges, |gx, gy| match function {
        TerrainFunction::Slope => gx.hypot(gy).atan().to_degrees(),
        TerrainFunction::SlopePercent => {
            let value = 100.0 * gx.hypot(gy);
            if !value.is_finite() || value > f64::from(f32::MAX) {
                overflow.fetch_add(1, Ordering::Relaxed);
                f64::MAX
            } else {
                value
            }
        }
        TerrainFunction::Aspect => {
            if gx.abs() < 1e-12 && gy.abs() < 1e-12 {
                -1.0
            } else {
                (-gx).atan2(-gy).to_degrees().rem_euclid(360.0)
            }
        }
        TerrainFunction::Hillshade { .. } => {
            let q = 1.0 + gx * gx + gy * gy;
            let value = if q.is_finite() {
                (cos_zen - sin_zen * (gy * cos_az + gx * sin_az)) / q.sqrt()
            } else {
                let slope = gx.hypot(gy).atan();
                let aspect = (-gx).atan2(-gy);
                cos_zen * slope.cos() + sin_zen * slope.sin() * (az - aspect).cos()
            };
            rustgis_data::raster::round_positive(value.max(0.0) * 255.0).max(1.0)
        }
    })?;
    Ok((pixels, edges, overflow.load(Ordering::Relaxed)))
}

/// Slope in degrees.
pub fn slope(r: &Raster, b: usize, zf: f64) -> Result<Vec<f32>, String> {
    slope_on(r, b, zf, None)
}

/// [`slope`] of `r`, a part of a raster covering `ground`, its cells measured as the whole's are
/// ([`Raster::cell_size_m_on`]); `None`: `r` is the whole.
pub fn slope_on(r: &Raster, b: usize, zf: f64, ground: Option<&Extent>) -> Result<Vec<f32>, String> {
    terrain_reported(r, b, zf, ground, None, TerrainMethod::Planar, TerrainFunction::Slope, true).map(|(pixels, _, _)| pixels)
}

/// Slope as percent rise: 100 times the gradient magnitude, equivalent to 100 × tan(angle in radians).
/// Uses the same Horn gradient, Z factor and no-data handling as [`slope`], without rounding
/// through degree output first. Refuses output beyond Float32's range with a cell count.
pub fn slope_percent(r: &Raster, b: usize, zf: f64) -> Result<Vec<f32>, String> {
    slope_percent_on(r, b, zf, None)
}

/// [`slope_percent`], as [`slope_on`].
pub fn slope_percent_on(r: &Raster, b: usize, zf: f64, ground: Option<&Extent>) -> Result<Vec<f32>, String> {
    let (pixels, n) = slope_percent_cells_on(r, b, zf, ground)?;
    if n > 0 { Err(format!("{n} {PERCENT_OVERFLOW}")) } else { Ok(pixels) }
}

/// What a percent slope says of its cells past Float32's range, after their count.
pub const PERCENT_OVERFLOW: &str = "percent slope cells exceed the Float32 range";

/// [`slope_percent_on`]'s cells, a cell past Float32's range infinite, and how many are: for a
/// part of a raster read with a margin, whose cells past the range the caller counts only where
/// it keeps them.
pub fn slope_percent_cells_on(r: &Raster, b: usize, zf: f64, ground: Option<&Extent>) -> Result<(Vec<f32>, usize), String> {
    terrain_reported(r, b, zf, ground, None, TerrainMethod::Planar, TerrainFunction::SlopePercent, true)
        .map(|(pixels, _, overflow)| (pixels, overflow))
}

/// Aspect: the compass direction the slope faces, in degrees (flat cells are -1).
pub fn aspect(r: &Raster, b: usize) -> Result<Vec<f32>, String> {
    aspect_on(r, b, None)
}

/// [`aspect`], as [`slope_on`].
pub fn aspect_on(r: &Raster, b: usize, ground: Option<&Extent>) -> Result<Vec<f32>, String> {
    terrain_reported(r, b, 1.0, ground, None, TerrainMethod::Planar, TerrainFunction::Aspect, true).map(|(pixels, _, _)| pixels)
}

/// Hillshade (1–255) lit from `azimuth` and `altitude` degrees: a cell in full shadow is 1, so
/// that 0 is left for the no-data of the bytes [`derive_hillshade`] makes of it.
pub fn hillshade(r: &Raster, b: usize, azimuth: f64, altitude: f64, zf: f64) -> Result<Vec<f32>, String> {
    hillshade_on(r, b, azimuth, altitude, zf, None)
}

/// [`hillshade`], as [`slope_on`].
///
/// A cell's light is the cosine of the angle between the sun and the ground's normal (Burrough
/// and McDonnell, *Principles of Geographical Information Systems*, 1998):
/// cos zenith · cos slope + sin zenith · sin slope · cos(azimuth − aspect), the slope atan p with
/// p² = gx² + gy² and the aspect atan2(−gx, −gy). With cos slope = 1/√(1 + p²),
/// sin slope = p/√(1 + p²), cos aspect = −gy/p and sin aspect = −gx/p, that is
/// (cos zenith − sin zenith · (gy · cos azimuth + gx · sin azimuth)) / √(1 + p²): a square root a
/// cell and no trigonometry. Where 1 + p² overflows, the angles are taken instead.
pub fn hillshade_on(r: &Raster, b: usize, azimuth: f64, altitude: f64, zf: f64, ground: Option<&Extent>) -> Result<Vec<f32>, String> {
    terrain_reported(r, b, zf, ground, None, TerrainMethod::Planar, TerrainFunction::Hillshade { azimuth, altitude }, true)
        .map(|(pixels, _, _)| pixels)
}

/// What a result says of its `n` cells whose value is finite but past the range of 32-bit floats,
/// which are stored as no-data: none when there are none.
pub fn past_f32_note(n: usize) -> Option<String> {
    match n {
        0 => None,
        1 => Some("1 cell past the range of 32-bit floats (±3.4 × 10^38) has no value".into()),
        n => Some(format!("{n} cells past the range of 32-bit floats (±3.4 × 10^38) have no value")),
    }
}

/// `v` as a cell: no-data when it is not finite, and when it is finite but past the range of
/// 32-bit floats, which is counted in `past` for [`past_f32_note`].
pub fn stored_counting(v: f64, past: &std::sync::atomic::AtomicUsize) -> f32 {
    if !v.is_finite() {
        return NODATA;
    }
    let out = v as f32;
    if out.is_finite() {
        out
    } else {
        past.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        NODATA
    }
}

/// A reference to a band of a quoted raster layer (`'cover'` or `'cover'.b2`) found in a band-math
/// expression ([`band_math_refs`]).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BandRef {
    pub layer: String,
    /// 0-based band index (0 for `'cover'` or `'cover'.b1`).
    pub band: usize,
}

/// One band of another raster layer, already aligned to the primary raster's grid, supplied to
/// [`band_math_with_extras`].
pub struct ExtraBand<'a> {
    pub layer: &'a str,
    /// 0-based band index in `layer`.
    pub band: usize,
    pub data: &'a [f32],
    pub nodata: Option<f64>,
}

/// Parses a band-math expression and returns every distinct quoted layer/band reference (`'cover'`,
/// `'cover'.b2`) in order of appearance. Syntax errors, unknown names and wrong function arities
/// are refused here.
pub fn band_math_refs(expr: &str) -> Result<Vec<BandRef>, String> {
    let mut refs = Vec::new();
    let _ = Expr::parse_collecting(expr, &mut refs)?;
    Ok(refs)
}

/// A band arithmetic expression over `b1`, `b2`… with arithmetic, comparisons, logic, functions
/// (`sqrt`, `pow`, `abs`, `exp`, `ln`, `log10`, `round`, `floor`, `ceil`, `int`, `min`, `max`,
/// `con`, `setnull`, `isnull`), `nodata` and quoted layer variables (`'layer'`, `'layer'.b2`).
/// Discards how many cells were stored as no-data past the f32 range: a caller that reports losses
/// uses [`band_math_reported`].
pub fn band_math(r: &Raster, expr: &str) -> Result<Vec<f32>, String> {
    band_math_reported(r, expr).map(|(cells, _)| cells)
}

/// [`band_math`], with how many cells came out finite but past the range of 32-bit floats and
/// were stored as no-data ([`past_f32_note`]).
pub fn band_math_reported(r: &Raster, expr: &str) -> Result<(Vec<f32>, usize), String> {
    band_math_extras_on(None, r, expr, &[], &[]).map(|(cells, past, _)| (cells, past))
}

/// [`band_math_reported`] with extra bands from other raster layers already aligned to `r`'s grid.
pub fn band_math_with_extras(r: &Raster, expr: &str, extras: &[ExtraBand<'_>]) -> Result<(Vec<f32>, usize), String> {
    band_math_extras_on(None, r, expr, &[], extras).map(|(cells, past, _)| (cells, past))
}

/// Where an expression can't be worked out: the cells where it holds are no-data, and are counted
/// so the caller says so. A cell with no value in the band is not counted (it has none anyway).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Undefined {
    /// The band (from 1, as in the expression) is at or below the limit.
    AtMost(usize, f64),
    /// The band (from 1, as in the expression) is at or above the limit.
    AtLeast(usize, f64),
    /// The two bands (from 1, as in the expression) add up to the value, within the rounding of
    /// their stored 32-bit values: 0.1 and -0.6 as stored add to -0.5000000224, not -0.5.
    SumIs(usize, usize, f64),
}

impl Undefined {
    fn holds(self, vals: &[f64]) -> bool {
        let band = |b: usize| b.checked_sub(1).and_then(|i| vals.get(i)).copied();
        match self {
            Undefined::AtMost(b, limit) => band(b).is_some_and(|v| v <= limit),
            Undefined::AtLeast(b, limit) => band(b).is_some_and(|v| v >= limit),
            Undefined::SumIs(a, b, sum) => band(a).zip(band(b)).is_some_and(|(x, y)| {
                // Each stored value is within half an f32 step of the one meant, so their sum is
                // within a step of the larger of them.
                let rounding = f64::from(f32::EPSILON) * x.abs().max(y.abs()).max(sum.abs());
                (x + y - sum).abs() <= rounding
            }),
        }
    }
}

/// [`band_math_reported`] for an expression that is undefined where any of `undefined` holds (an
/// index that divides by a band, say): those cells are no-data, and their number is the third of
/// the answer.
pub fn band_math_guarded(r: &Raster, expr: &str, undefined: &[Undefined]) -> Result<(Vec<f32>, usize, usize), String> {
    band_math_extras_on(None, r, expr, undefined, &[])
}

/// [`band_math_guarded`] with extra aligned bands on `threads` threads (none: as many as pay off):
/// each cell on its own, so rows go on several threads (#1252), each with its own band values.
fn band_math_extras_on(
    threads: Option<usize>,
    r: &Raster,
    expr: &str,
    undefined: &[Undefined],
    extras: &[ExtraBand<'_>],
) -> Result<(Vec<f32>, usize, usize), String> {
    let primary_bands = r.band_count();
    let e = Expr::parse_with_extras(expr, &r.name, primary_bands, extras)?;
    let (w, h) = (r.width as usize, r.height as usize);
    let expected = w.checked_mul(h).ok_or_else(|| format!("not enough memory for a {w} × {h} raster"))?;
    for extra in extras {
        if extra.data.len() != expected {
            return Err(format!("layer '{}' does not match the output grid", extra.layer));
        }
    }
    let mut out = new_band(w, h, NODATA)?;
    if w == 0 {
        return Ok((out, 0, 0));
    }
    let past = std::sync::atomic::AtomicUsize::new(0);
    let skipped = std::sync::atomic::AtomicUsize::new(0);
    let total_slots = primary_bands.saturating_add(extras.len());
    // A cell reads every band and evaluates the expression: about a unit a band.
    let work = w.saturating_mul(h).saturating_mul(total_slots.max(1));
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(h, work, 0));
    crate::control::begin(h);
    crate::parallel::for_each_row(
        out.chunks_mut(w),
        threads,
        || vec![0.0f64; total_slots],
        |vals, row, line: &mut [f32]| {
            for (col, slot) in line.iter_mut().enumerate() {
                let i = row * w + col;
                for (bi, b) in r.bands.iter().enumerate() {
                    let v = b.data.get(i).copied().unwrap_or(NODATA);
                    if let Some(val) = vals.get_mut(bi) {
                        *val = if r.is_valid(v) { f64::from(v) } else { f64::NAN };
                    }
                }
                for (ei, extra) in extras.iter().enumerate() {
                    let v = extra.data.get(i).copied().unwrap_or(NODATA);
                    let valid = v.is_finite() && extra.nodata.is_none_or(|d| v != d as f32);
                    if let Some(val) = vals.get_mut(primary_bands + ei) {
                        *val = if valid { f64::from(v) } else { f64::NAN };
                    }
                }
                if undefined.iter().any(|u| u.holds(vals)) {
                    skipped.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    continue;
                }
                *slot = stored_counting(e.eval(vals), &past);
            }
        },
    )?;
    Ok((out, past.into_inner(), skipped.into_inner()))
}

/// A remap's cells, its ranges whose low end isn't below the high end, which match nothing, and
/// how many cells took a new value past the range of 32-bit floats and were left without a value
/// ([`past_f32_note`]).
pub struct Remap {
    pub cells: Vec<f32>,
    pub empty: Vec<(f64, f64)>,
    pub past_f32: usize,
}

/// Remaps value ranges `[lo, hi)` to new values; other values become no-data unless `keep`.
/// A range whose low end isn't below its high end matches nothing (saved scripts and models
/// rely on what a range matches); it is listed in [`Remap::empty`] for [`empty_ranges_note`].
pub fn remap(r: &Raster, b: usize, ranges: &[(f64, f64, f64)], keep: bool) -> Result<Remap, String> {
    let d = band(r, b)?;
    let n = r.width as usize * r.height as usize;
    let past = std::sync::atomic::AtomicUsize::new(0);
    // A lookup in the ranges: about a unit a cell.
    let cells = per_index(
        n,
        r.width as usize,
        1,
        || (),
        |_, i| {
            let Some(v) = d.get(i).copied().filter(|v| r.is_valid(*v)) else { return NODATA };
            let x = v as f64;
            match ranges.iter().find(|(lo, hi, _)| x >= *lo && x < *hi) {
                Some((_, _, new)) => stored_counting(*new, &past),
                None if keep => v,
                None => NODATA,
            }
        },
    )?;
    let empty = ranges.iter().filter(|(lo, hi, _)| lo >= hi).map(|(lo, hi, _)| (*lo, *hi)).collect();
    Ok(Remap { cells, empty, past_f32: past.into_inner() })
}

/// The one notice for remap ranges that match nothing, each with the raster it was given for,
/// or none when there are none. Where a range has equal whole ends (a class code), it shows the
/// range that picks that value.
pub fn empty_ranges_note(empty: &[(String, f64, f64)]) -> Option<String> {
    let mut by_raster: Vec<(&str, Vec<String>)> = Vec::new();
    for (name, lo, hi) in empty {
        let range = format!("[{lo}, {hi}]");
        match by_raster.iter_mut().find(|(n, _)| n == name) {
            Some((_, ranges)) => ranges.push(range),
            None => by_raster.push((name, vec![range])),
        }
    }
    let listed: Vec<String> = by_raster.iter().map(|(name, ranges)| format!("{} in {name}", ranges.join(", "))).collect();
    let what = match empty.len() {
        0 => return None,
        1 => "1 remap range matches".to_string(),
        n => format!("{n} remap ranges match"),
    };
    // Past 2^53 a Double has no whole number between `lo` and `lo + 1`.
    let pick = empty
        .iter()
        .find(|(_, lo, hi)| lo == hi && lo.fract() == 0.0 && lo.abs() < 9_007_199_254_740_992.0)
        .map(|(_, lo, _)| format!(", so [{lo}, {}] picks {lo}", lo + 1.0))
        .unwrap_or_default();
    Some(format!(
        "{what} nothing ({}): a range takes values from its low end up to, but not including, its high end{pick}",
        listed.join("; ")
    ))
}

/// Whether `cells`, rows of `width`, hold a cell with a value; looks at Cancel row by row, so a
/// large result with none still stops.
pub fn has_values(cells: &[f32], width: usize) -> Result<bool, String> {
    for row in cells.chunks(width.max(1)) {
        crate::control::check()?;
        if row.iter().any(|v| v.is_finite() && *v != NODATA) {
            return Ok(true);
        }
    }
    Ok(false)
}

/// Whether `a` and `b` lay their cells out alike (size, transform and coordinate system), so a
/// cell of one is the cell of the other at the same index and nothing is resampled.
pub fn same_grid(a: &Raster, b: &Raster) -> bool {
    a.width == b.width && a.height == b.height && a.transform == b.transform && a.crs == b.crs
}

/// The cell of `src` under the centre of `target`'s cell (`col`, `row`), through
/// longitude/latitude, as [`resample_to`] takes it: none where the centre falls outside `src` or
/// has no longitude/latitude.
pub fn source_cell(src: &Raster, target: &Raster, col: i64, row: i64) -> Option<(i64, i64)> {
    let w = target.transform.to_world(col as f64 + 0.5, row as f64 + 0.5);
    src.pixel_at(target.transformer().to_lonlat(w)?)
}

/// The cells of `primary`'s grid that `result`, `expr` over it and `extras`, leaves empty though
/// `primary` has a value in every band `expr` reads, and that lie outside one of `others`
/// ([`source_cell`]). Not every one of them need be empty for that reason alone. Its rows aren't
/// counted in the run's progress: they belong to the step that made `result`.
pub fn count_outside(primary: &Raster, expr: &str, extras: &[ExtraBand<'_>], result: &[f32], others: &[&Raster]) -> Result<usize, String> {
    if others.is_empty() {
        return Ok(0);
    }
    count_outside_where(primary, expr, extras, result, |col, row| others.iter().any(|o| source_cell(o, primary, col, row).is_none()))
}

/// The outside count on a window, with coverage determined on the original grids.
pub fn count_outside_where(
    primary: &Raster,
    expr: &str,
    extras: &[ExtraBand<'_>],
    result: &[f32],
    outside: impl Fn(i64, i64) -> bool + Sync,
) -> Result<usize, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let (w, h) = (primary.width as usize, primary.height as usize);
    if w == 0 {
        return Ok(0);
    }
    let bands = primary.band_count();
    let mut read = vec![false; bands.saturating_add(extras.len())];
    Expr::parse_with_extras(expr, &primary.name, bands, extras)?.mark_bands(&mut read);
    // A band of `primary` quoted by its name is read through `extras`.
    for (slot, extra) in extras.iter().enumerate() {
        let quoted = primary.bands.get(extra.band).is_some_and(|b| std::ptr::eq(b.data.as_slice(), extra.data));
        if quoted
            && read.get(bands + slot).copied().unwrap_or(false)
            && let Some(r) = read.get_mut(extra.band)
        {
            *r = true;
        }
    }
    read.truncate(bands);
    let count = AtomicUsize::new(0);
    let threads = crate::parallel::threads_for_rows(h, w.saturating_mul(h).saturating_mul(10), 0);
    crate::control::uncounted(|| {
        crate::parallel::for_each_row(
            result.chunks(w),
            threads,
            || (),
            |_, row, line: &[f32]| {
                let mut found = 0;
                for (col, _) in line.iter().enumerate().filter(|(_, v)| **v == NODATA) {
                    let i = row * w + col;
                    let valued = |(b, _): (&rustgis_data::raster::Band, _)| b.data.get(i).is_some_and(|&v| primary.is_valid(v));
                    if primary.bands.iter().zip(&read).filter(|(_, read)| **read).all(valued) && outside(col as i64, row as i64) {
                        found += 1;
                    }
                }
                count.fetch_add(found, Ordering::Relaxed);
            },
        )
    })?;
    Ok(count.into_inner())
}

/// `band`'s values resampled (nearest neighbour) onto `target`'s grid, through longitude/latitude.
pub fn resample_to(src: &Raster, b: usize, target: &Raster) -> Result<Vec<f32>, String> {
    src.require_coordinates_coded()?;
    target.require_coordinates_coded()?;
    band(src, b)?;
    if same_grid(src, target) {
        let d = band(src, b)?;
        let mut out = grid(src.width as usize, src.height as usize)?;
        for part in d.chunks(1 << 20) {
            crate::control::check()?;
            out.extend(part.iter().map(|v| if src.is_valid(*v) { *v } else { NODATA }));
        }
        return Ok(out);
    }
    // A cell goes to longitude/latitude and back onto the source: some ten units.
    per_cell(target, 10, |c, row| {
        let (sc, sr) = source_cell(src, target, c, row)?;
        src.value(b, sc, sr).map(f64::from)
    })
}

/// A weighted sum of criteria (each already scored, e.g. 1–10) on one grid; no-data anywhere
/// gives no-data. Weights are normalised to sum to 1. Inputs mark no-data with [`NODATA`] (as
/// `resample_to`, `remap` and the other functions here do).
pub fn weighted_overlay(criteria: &[(Vec<f32>, f64)]) -> Result<Vec<f32>, String> {
    let n = criteria.first().map(|c| c.0.len()).ok_or("give at least one criterion")?;
    if criteria.iter().any(|c| c.0.len() != n) {
        return Err("criteria must share a grid".into());
    }
    let total: f64 = criteria.iter().map(|c| c.1.max(0.0)).sum();
    if total <= 0.0 {
        return Err("the weights must add up to more than zero".into());
    }
    per_index(
        n,
        OVERLAY_CHUNK,
        criteria.len(),
        || (),
        |_, i| {
            let mut s = 0.0;
            for (vals, w) in criteria {
                let v = vals.get(i).copied().unwrap_or(NODATA);
                if v == NODATA || !v.is_finite() {
                    return NODATA;
                }
                s += v as f64 * w.max(0.0) / total;
            }
            s as f32
        },
    )
}

/// Metres between two longitude/latitude points.
#[expect(
    clippy::disallowed_methods,
    reason = "the elevation profile's distances stay on the sphere for now: a solve per path vertex costs about 20 times as much on the ellipsoid, and the profile commands run on the command thread"
)]
fn dist_m(a: Coord, b: Coord) -> f64 {
    rustgis_geom::haversine_m(a, b)
}

/// The most points a [`profile`] reads along its path, as a layout's section profile.
pub use rustgis_data::raster::MAX_PROFILE_SAMPLES;

/// How many cells long a straight line from `a` to `b` (longitude/latitude) is on the raster's
/// grid: the larger of its column and row offsets, rounded up, as a viewshed's ray steps a cell at
/// a time along its longer axis. It runs the short way round, as [`profile`] runs it. Off the
/// grid, its cells are counted as if the grid went on. `None` when an end has no place in the
/// raster's system.
pub fn cells_along(r: &Raster, a: Coord, b: Coord) -> Option<u64> {
    whole_cells(cells_between(r, a, b)?)
}

/// How many cells long the path through `pts` (longitude/latitude) is on the raster's grid, each
/// step counted as [`cells_along`] counts a line (the steps summed, then rounded up), and the
/// longest step, in cells: on a projected grid, points spread evenly in longitude/latitude can
/// bend or spread out (a parallel near a pole is an arc there, longer than its ends' offsets).
/// `None` when a point has no place in the raster's system.
pub fn cells_on_path(r: &Raster, pts: &[Coord]) -> Option<(u64, f64)> {
    let (mut total, mut widest) = (0.0, 0.0f64);
    for (p, q) in pts.iter().zip(pts.iter().skip(1)) {
        let step = cells_between(r, *p, *q)?;
        total += step;
        widest = widest.max(step);
    }
    Some((whole_cells(total)?, widest))
}

/// A millionth of a cell is rounding, not a cell: ends on cell centres given through another
/// system (UTM to longitude/latitude and back) count the cells between them.
fn whole_cells(cells: f64) -> Option<u64> {
    let cells = (cells - 1e-6).ceil().max(0.0);
    // (A float past u64's range saturates; the samples are capped well below it.)
    cells.is_finite().then_some(cells as u64)
}

/// The larger of the line's column and row offsets on the grid, in cells, unrounded ([`cells_along`]).
fn cells_between(r: &Raster, a: Coord, b: Coord) -> Option<f64> {
    let t = r.transformer();
    let (pw, ph) = (r.transform.pixel_width.abs(), r.transform.pixel_height.abs());
    // The larger of a stretch's column and row offsets, in cells. A geographic grid's columns
    // are counted the short way round, whichever turn its system gives each end.
    let span = |p: Coord, q: Coord| -> Option<f64> {
        let (p, q) = (t.from_lonlat(p)?, t.from_lonlat(q)?);
        let dx = if t.is_geographic() { rustgis_geom::fold_lon(q.x - p.x) } else { q.x - p.x };
        Some((dx / pw).abs().max(((q.y - p.y) / ph).abs()))
    };
    // Where the short way crosses the antimeridian, a projected grid places the ends near its two
    // edges: the stretches either side of it are counted, as the profile runs them.
    let (ax, d) = (rustgis_geom::fold_lon(a.x), rustgis_geom::fold_lon(b.x - a.x));
    if t.is_geographic() {
        span(a, b)
    } else {
        // Each end within -180..180°, the far one where the short way from the near one ends: one
        // given past 180° (a path in 0..360°) is the same place, and -180° to 180° is no way at all.
        let (a, b) = (Coord::new(ax, a.y), Coord::new(rustgis_geom::fold_lon(ax + d), b.y));
        if (ax + d).abs() <= 180.0 {
            span(a, b)
        } else {
            let edge = 180f64.copysign(d);
            let y = a.y + (b.y - a.y) * (edge - ax) / d;
            Some(span(a, Coord::new(edge, y))? + span(Coord::new(-edge, y), b)?)
        }
    }
}

/// Elevation (bilinear) at a longitude/latitude point ([`Raster::bilinear`]).
pub fn elevation_at(r: &Raster, b: usize, ll: Coord) -> Option<f64> {
    r.bilinear(b, ll)
}

/// An elevation profile along a path: (distance from the start in metres, point, elevation).
/// Each leg runs the short way round the globe, so one crossing the antimeridian stays near it.
/// A leg whose ends are under 180° apart keeps the path's own longitudes (a path given in
/// 0..360 is sampled there); a longer one, which goes round the other way, is given in -180..180.
pub fn profile(r: &Raster, b: usize, path: &[Coord], samples: usize) -> Vec<(f64, Coord, Option<f64>)> {
    let samples = samples.clamp(2, MAX_PROFILE_SAMPLES);
    if path.iter().any(|p| !p.is_finite()) {
        return Vec::new();
    }
    let legs: Vec<f64> = path
        .windows(2)
        .map(|w| match w {
            [a, c] => dist_m(*a, *c),
            _ => 0.0,
        })
        .collect();
    let total: f64 = legs.iter().sum();
    if !(total.is_finite() && total > 0.0) {
        return path.first().map(|p| vec![(0.0, *p, elevation_at(r, b, *p))]).unwrap_or_default();
    }
    // Samples are in order along the path, so the legs are walked once.
    let mut out = Vec::with_capacity(samples);
    let (mut li, mut acc) = (0usize, 0.0);
    for i in 0..samples {
        let d = total * i as f64 / (samples - 1) as f64;
        while li + 1 < legs.len() && d > acc + legs.get(li).copied().unwrap_or(0.0) {
            acc += legs.get(li).copied().unwrap_or(0.0);
            li += 1;
        }
        let len = legs.get(li).copied().unwrap_or(0.0);
        let t = if len > 0.0 { ((d - acc) / len).clamp(0.0, 1.0) } else { 0.0 };
        let at = match (path.get(li), path.get(li + 1)) {
            (Some(a), Some(c)) => {
                // A leg already running the short way keeps the path's own longitudes (a sight
                // line from 190° to 195° stays there); a longer one goes the short way round,
                // however many turns apart its ends are given, in -180..180.
                let x = if (c.x - a.x).abs() <= 180.0 {
                    a.x + (c.x - a.x) * t
                } else {
                    rustgis_geom::fold_lon(a.x + rustgis_geom::fold_lon(c.x - a.x) * t)
                };
                Coord::new(x, a.y + (c.y - a.y) * t)
            }
            _ => path.last().copied().unwrap_or_default(),
        };
        out.push((d, at, elevation_at(r, b, at)));
    }
    out
}

/// Earth's radius as visible light sees it, bent by the standard atmospheric refraction of 1/7:
/// `gdal_viewshed`'s default curvature coefficient of 6/7. The 4/3 Earth is for radio waves.
const SIGHT_RADIUS_M: f64 = 6_371_000.0 * 7.0 / 6.0;

/// Whether `b` is visible from `a` (observer and target heights above the ground, in metres),
/// and each profile sample with whether it can be seen. Earth curvature is included, with the
/// refraction of visible light (see `SIGHT_RADIUS_M`), not the 4/3 Earth of radio links.
///
/// The ground is read at `samples` points, or at one more than the line is cells long
/// ([`cells_along`]) when that is more, so that each cell along its longer axis is read, as a
/// viewshed's ray reads it (#4248; a line clipping a cell's corner can still miss that cell), up
/// to [`MAX_PROFILE_SAMPLES`]: past that, points can be more than a cell apart. The points are
/// spread evenly in longitude/latitude: on a projected grid, where that path can bend or its
/// scale change (a parallel near a pole in a polar system is an arc), more are read until no two
/// are more than a cell apart ([`cells_on_path`]), up to the same cap, which a line shorter than
/// it can reach where the scale changes a lot (Web Mercator toward a pole).
/// Each point keeps the ends' own longitudes when their leg is no more than 180° (as [`profile`]
/// gives them); a longer one is given in -180..180.
pub fn line_of_sight(
    r: &Raster,
    band: usize,
    a: Coord,
    b: Coord,
    ha: f64,
    hb: f64,
    samples: usize,
) -> Option<(bool, Vec<(f64, Coord, Option<f64>, bool)>)> {
    let projected = !r.transformer().is_geographic();
    // With an end that has no place in the raster's system there is no ground to read there
    // either (the observer's makes this `None`; a target's is hidden): `samples` points.
    let cells = cells_along(r, a, b).map_or(0, |n| usize::try_from(n).unwrap_or(usize::MAX));
    let mut prof = profile(r, band, &[a, b], samples.max(cells.saturating_add(1)));
    // On a projected grid, as many more points as the widest step between them is over a cell, a
    // few times over (the scale can change along the path), until none is or the cap is reached.
    if projected {
        for _ in 0..4 {
            let pts: Vec<Coord> = prof.iter().map(|p| p.1).collect();
            let (n, Some((_, widest))) = (prof.len(), cells_on_path(r, &pts)) else { break };
            let want = (n.saturating_sub(1) as f64 * widest - 1e-6).ceil().min(MAX_PROFILE_SAMPLES as f64) as usize + 1;
            if want <= n || n >= MAX_PROFILE_SAMPLES {
                break;
            }
            prof = profile(r, band, &[a, b], want);
        }
    }
    let (_, _, za) = *prof.first()?;
    let eye = za? + ha;
    let drop = |d: f64| d * d / (2.0 * SIGHT_RADIUS_M);
    let mut max_angle = f64::NEG_INFINITY;
    let mut out = Vec::with_capacity(prof.len());
    let mut target_visible = false;
    for (i, (d, p, zz)) in prof.iter().enumerate() {
        let last = i + 1 == prof.len();
        let h = zz.map(|z| z - drop(*d) + if last { hb } else { 0.0 });
        let visible = match h {
            Some(h) if *d > 0.0 => {
                let ang = (h - eye) / d;
                let v = ang >= max_angle;
                if !last || hb == 0.0 {
                    max_angle = max_angle.max(ang);
                }
                v
            }
            Some(_) => true,
            None => false,
        };
        if last {
            target_visible = visible;
        }
        out.push((*d, *p, *zz, visible));
    }
    Some((target_visible, out))
}

/// Most ray steps a nearest-mode viewshed takes, and cell-point pairs an interpolation weighs, on
/// one thread (each about a second or two); a run on several threads may take as many times more,
/// and one that can be cancelled any amount ([`crate::parallel::work_cap`]).
const MAX_VIEWSHED_WORK: usize = 400_000_000;
pub(crate) const MAX_IDW_WORK: usize = 400_000_000;

/// How a viewshed reads the ground between the observer and a cell.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Heights {
    /// Each cell's sightline samples the nearest cell centre at each step, without interpolating
    /// between neighbours.
    Nearest,
    /// Linear reference-plane interpolation between the two predecessor cells along the sightline
    /// (O(R²) reference-plane sweep, Wang, Robinson & White 2000): smoother, and closer on bulging
    /// ground. Where one of those cells has no data, the nearer predecessor is used (counted:
    /// [`Viewshed::read_nearest`]).
    #[default]
    Bilinear,
}

impl Heights {
    /// The one named `name` (`nearest`, `bilinear`, in any case); `None` for any other.
    pub fn named(name: &str) -> Option<Heights> {
        if name.eq_ignore_ascii_case("nearest") {
            Some(Heights::Nearest)
        } else if name.eq_ignore_ascii_case("bilinear") {
            Some(Heights::Bilinear)
        } else {
            None
        }
    }
}

/// A viewshed: each cell visible (1) or not (0), no-data outside the radius, and how many cells'
/// reference-plane predecessors crossed or bordered ground with no data.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Viewshed {
    pub cells: Vec<f32>,
    /// Visible cells seen across ground with no data, taken as hiding nothing there. Under
    /// [`Heights::Nearest`] this counts cells whose sightline crossed no-data; under
    /// [`Heights::Bilinear`] it propagates conservatively across both predecessors' dependency
    /// cone (an upper bound on cells whose own sightline crossed no-data).
    pub through_gaps: usize,
    /// Cells whose reference-plane evaluation, under [`Heights::Bilinear`], may have depended on
    /// a nearest-predecessor fallback where one predecessor had no data (propagated conservatively
    /// across both predecessors' dependency cone as an upper bound). Always 0 under
    /// [`Heights::Nearest`].
    pub read_nearest: usize,
}

/// Per-cell state propagated outward by the reference-plane sweep (Wang, Robinson & White 2000).
///
/// `slope` is the auxiliary elevation relative to the observer divided by the dominant grid offset
/// `max(|dc|, |dr|)`. Dividing the reference-plane height by the dominant offset turns the 3D plane
/// through the observer and the two predecessors `(x-1, y)` and `(x-1, y-1)` into a convex linear
/// combination of their axial slopes with weight `y / x`.
#[derive(Clone, Copy)]
struct SweepCell {
    slope: f64,
    flags: u8,
}

const SWEEP_HAS_GAP: u8 = 1;
const SWEEP_NODATA: u8 = 2;
const SWEEP_READ_NEAREST: u8 = 4;

impl SweepCell {
    const OBSERVER: Self = Self { slope: f64::NEG_INFINITY, flags: 0 };
}

/// Farthest column offset `dc` in `0..=max_dc` whose centre lies within `radius_m` on row offset
/// `dr`, overflow-safe even when `radius_m` or `cx` exceeds `sqrt(f64::MAX)`.
fn viewshed_row_reach(dr: i64, max_dc: i64, cx: f64, cy: f64, radius_m: f64) -> usize {
    let within = |dc: i64| (dc as f64 * cx).hypot(dr as f64 * cy) <= radius_m;
    if max_dc <= 0 || !within(0) {
        return 0;
    }
    let (rc, yc) = (radius_m / cx, dr as f64 * cy / cx);
    let reach = ((rc - yc) * (rc + yc)).max(0.0).sqrt().floor();
    let mut k = reach.clamp(0.0, max_dc as f64) as i64;
    while k < max_dc && within(k + 1) {
        k += 1;
    }
    while k > 0 && !within(k) {
        k -= 1;
    }
    usize::try_from(k).unwrap_or(0)
}

#[derive(Default)]
struct SweepCounts {
    through_gaps: usize,
    read_nearest: usize,
}

/// Reference-plane input propagated from predecessors to the current cell.
struct PlaneInput {
    slope: f64,
    gap_in: bool,
    rn_in: bool,
}

/// Combines two predecessor cells `a` (weight `1 - t`, nearer when `near_a`) and `b` (weight `t`)
/// into the bilinear reference-plane slope and propagated no-data flags at the current cell.
#[inline]
fn combine_predecessors(a: SweepCell, b: SweepCell, t: f64, near_a: bool) -> PlaneInput {
    let a_nd = (a.flags & SWEEP_NODATA) != 0;
    let b_nd = (b.flags & SWEEP_NODATA) != 0;
    if !a_nd && !b_nd && a.slope.is_finite() && b.slope.is_finite() {
        return PlaneInput {
            slope: a.slope + t * (b.slope - a.slope),
            gap_in: ((a.flags | b.flags) & SWEEP_HAS_GAP) != 0,
            rn_in: ((a.flags | b.flags) & SWEEP_READ_NEAREST) != 0,
        };
    }
    if a_nd != b_nd {
        let chosen = if near_a { a } else { b };
        return PlaneInput { slope: chosen.slope, gap_in: ((a.flags | b.flags) & SWEEP_HAS_GAP) != 0, rn_in: true };
    }
    let slope = match (a.slope.is_finite(), b.slope.is_finite()) {
        (true, true) => a.slope + t * (b.slope - a.slope),
        (true, false) => a.slope,
        (false, true) => b.slope,
        (false, false) => f64::NEG_INFINITY,
    };
    PlaneInput { slope, gap_in: ((a.flags | b.flags) & SWEEP_HAS_GAP) != 0, rn_in: ((a.flags | b.flags) & SWEEP_READ_NEAREST) != 0 }
}

/// The ray steps a nearest-mode viewshed from `(oc, or)` takes over the window `cols` × `rows`
/// (inclusive): for each cell no farther than `radius_m`, its ray's steps, the larger of its
/// column and row offsets.
fn viewshed_nearest_ray_steps(observer: (i64, i64), cols: (i64, i64), rows: (i64, i64), cell: (f64, f64), radius_m: f64) -> u128 {
    let ((oc, or), (left, right), (first, last), (cx, cy)) = (observer, cols, rows, cell);
    let up_to = |n: i128, a: i128| -> i128 {
        if n < 0 {
            0
        } else if n <= a {
            (n + 1) * a
        } else {
            (a + 1) * a + (n * (n + 1) - a * (a + 1)) / 2
        }
    };
    let span = (oc - left).max(right - oc);
    let mut total: i128 = 0;
    for row in first..=last {
        let dr = row - or;
        if (dr as f64 * cy).abs() > radius_m {
            continue;
        }
        let k = viewshed_row_reach(dr, span, cx, cy, radius_m) as i64;
        let (west, east) = (i128::from(oc - (oc - k).max(left)), i128::from((oc + k).min(right) - oc));
        let a = i128::from(dr.abs());
        total += up_to(west, a) + up_to(east, a) - a;
    }
    u128::try_from(total).unwrap_or(u128::MAX)
}

/// Per-cell exact sightline viewshed for [`Heights::Nearest`], bounded by [`MAX_VIEWSHED_WORK`]
/// in non-stoppable runs.
fn viewshed_nearest_on(
    threads: Option<usize>,
    r: &Raster,
    b: usize,
    observer: (i64, i64),
    z0: f64,
    cell_radius: (f64, f64, f64),
    window: ((i64, i64), (i64, i64)),
) -> Result<Viewshed, String> {
    let ((oc, or), (cx, cy, radius_m), ((left, right), (first, last))) = (observer, cell_radius, window);
    let ray_work =
        usize::try_from(viewshed_nearest_ray_steps((oc, or), (left, right), (first, last), (cx, cy), radius_m)).unwrap_or(usize::MAX);
    let rows = usize::try_from(last - first + 1).unwrap_or(0);
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(rows, ray_work, 0));
    let cap = crate::parallel::work_cap(MAX_VIEWSHED_WORK, threads);
    if ray_work > cap {
        let corner = ((oc.max(r.width as i64 - 1 - oc)) as f64 * cx).hypot((or.max(r.height as i64 - 1 - or)) as f64 * cy);
        let (what, fix) = if radius_m >= corner {
            ("the whole raster", "give a radius to cover only part of it")
        } else {
            ("the radius", "use a smaller radius")
        };
        return Err(format!(
            "{what} takes up to {ray_work} ray steps in nearest mode, more than the {cap} this computer takes on {threads} thread(s); {fix} or use bilinear heights{}",
            crate::parallel::UNCAPPED_HINT
        ));
    }
    let w = r.width as usize;
    let inv_2r = 1.0 / (2.0 * SIGHT_RADIUS_M);
    let mut out = new_band(w, r.height as usize, NODATA)?;
    let window = out.chunks_mut(w).skip(usize::try_from(first).unwrap_or(0)).take(rows);
    let through_gaps = std::sync::atomic::AtomicUsize::new(0);
    crate::control::begin(rows);
    crate::parallel::for_each_row(window, threads, crate::control::Pace::default, |pace, i, line: &mut [f32]| {
        let row = first + i as i64;
        for col in left..=right {
            let (dx, dy) = ((col - oc) as f64 * cx, (row - or) as f64 * cy);
            let dist = dx.hypot(dy);
            if dist > radius_m {
                continue;
            }
            let Some(zt) = r.value(b, col, row) else { continue };
            if dist == 0.0 {
                if let Some(o) = line.get_mut(col as usize) {
                    *o = 1.0;
                }
                continue;
            }
            let target = (f64::from(zt) - dist * (dist * inv_2r) - z0) / dist;
            let steps = ((col - oc).abs().max((row - or).abs())) as usize;
            if pace.stop(steps) {
                return;
            }
            let mut visible = true;
            let mut gap = false;
            let (dc, dr) = (col - oc, row - or);
            let along = |o: i64, d: i64, s: usize| o as f64 + (d * s as i64) as f64 / steps as f64;
            for s in 1..steps {
                let t = s as f64 / steps as f64;
                let (c, rr) = (along(oc, dc, s), along(or, dr, s));
                let Some(zi) = r.value(b, c.round() as i64, rr.round() as i64).map(f64::from) else {
                    gap = true;
                    continue;
                };
                let di = dist * t;
                if (zi - di * (di * inv_2r) - z0) / di > target {
                    visible = false;
                    break;
                }
            }
            if gap && visible {
                through_gaps.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            }
            if let Some(o) = line.get_mut(col as usize) {
                *o = if visible { 1.0 } else { 0.0 };
            }
        }
    })?;
    Ok(Viewshed { cells: out, through_gaps: through_gaps.into_inner(), read_nearest: 0 })
}

/// Evaluates one cell against its reference-plane input `plane`, updating the output pixel,
/// counters, and returning the new [`SweepCell`] to propagate outward.
#[inline]
fn eval_viewshed_cell(
    r: &Raster,
    raw_z: Option<f32>,
    inv_m: f64,
    z_offset: f64,
    plane: PlaneInput,
    out_cell: Option<&mut f32>,
    counts: &mut SweepCounts,
) -> SweepCell {
    let valid_z = raw_z.filter(|v| r.is_valid(*v));
    let Some(zt) = valid_z else {
        let flags = SWEEP_HAS_GAP | SWEEP_NODATA | if plane.rn_in { SWEEP_READ_NEAREST } else { 0 };
        return SweepCell { slope: plane.slope, flags };
    };
    let s = (f64::from(zt) - z_offset) * inv_m;
    let visible = s >= plane.slope;
    if plane.gap_in && visible {
        counts.through_gaps += 1;
    }
    if plane.rn_in {
        counts.read_nearest += 1;
    }
    if let Some(o) = out_cell {
        *o = if visible { 1.0 } else { 0.0 };
    }
    let flags = if plane.gap_in { SWEEP_HAS_GAP } else { 0 } | if plane.rn_in { SWEEP_READ_NEAREST } else { 0 };
    SweepCell { slope: plane.slope.max(s), flags }
}

/// Cells visible from an observer (1) or not (0) within `radius_m`; outside the radius no-data.
/// Uses the O(R²) reference-plane propagation algorithm of Wang, Robinson & White (2000),
/// "Generating Viewsheds without Using Sightlines", *Photogrammetric Engineering & Remote Sensing*
/// 66(1):87–90. The Earth curves as visible light sees it (`SIGHT_RADIUS_M`). The ground along
/// each sightline is read as `heights` says; ground with no data hides nothing, and the visible
/// cells seen across some are counted ([`Viewshed::through_gaps`]).
pub fn viewshed(r: &Raster, b: usize, observer: Coord, height: f64, radius_m: f64, heights: Heights) -> Result<Viewshed, String> {
    viewshed_on(None, r, b, observer, height, radius_m, heights)
}

/// [`viewshed`] on `threads` threads, or as many as its work calls for.
fn viewshed_on(
    threads: Option<usize>,
    r: &Raster,
    b: usize,
    observer: Coord,
    height: f64,
    radius_m: f64,
    heights: Heights,
) -> Result<Viewshed, String> {
    if !height.is_finite() {
        return Err("the observer height must be a finite number".into());
    }
    let (oc, or) = r.pixel_at(observer).ok_or("the observer is outside the raster")?;
    let z0 = r.value(b, oc, or).ok_or("the observer stands on no-data")? as f64 + height;
    // The radius and the Earth's curvature are metres: so are the cells, in a system in feet too.
    let (cx, cy) = r.cell_size_ground_m();
    if !(cx > 0.0 && cy > 0.0 && radius_m.is_finite() && radius_m > 0.0) {
        return Err("the raster's cells or the radius have no size".into());
    }
    let band_data = r.bands.get(b).ok_or("the requested band does not exist")?.data.as_slice();
    let (w, h) = (r.width as usize, r.height as usize);
    let (oc_u, or_u) = (usize::try_from(oc).unwrap_or(0), usize::try_from(or).unwrap_or(0));

    // In cells (saturating: a radius of more cells than an i64 holds still reaches past the
    // raster). Only the radius's cells within the raster are worked out.
    let rad_c = (radius_m / cx).ceil() as i64;
    let rad_r = (radius_m / cy).ceil() as i64;
    let (first, last) = (or.saturating_sub(rad_r).max(0), or.saturating_add(rad_r).min(r.height as i64 - 1));
    let (left, right) = (oc.saturating_sub(rad_c).max(0), oc.saturating_add(rad_c).min(r.width as i64 - 1));
    if heights == Heights::Nearest {
        return viewshed_nearest_on(threads, r, b, (oc, or), z0, (cx, cy, radius_m), ((left, right), (first, last)));
    }

    let max_e = viewshed_row_reach(0, right - oc, cx, cy, radius_m);
    let max_w = viewshed_row_reach(0, oc - left, cx, cy, radius_m);
    let max_s = viewshed_row_reach(0, last - or, cy, cx, radius_m);
    let max_n = viewshed_row_reach(0, or - first, cy, cx, radius_m);

    let inv_2r = 1.0 / (2.0 * SIGHT_RADIUS_M);
    let use_sq = (max_e.max(max_w) as f64 * cx) < 1e150 && (max_s.max(max_n) as f64 * cy) < 1e150;
    let drop_of = |dx: f64, dy: f64| -> f64 {
        if use_sq {
            (dx * dx + dy * dy) * inv_2r
        } else {
            let d = dx.hypot(dy);
            d * (d * inv_2r)
        }
    };

    let q_specs = [(max_s, max_e), (max_s, max_w), (max_n, max_e), (max_n, max_w)];
    let axis_bytes = max_e
        .saturating_add(max_w)
        .saturating_add(max_s)
        .saturating_add(max_n)
        .saturating_add(4)
        .saturating_mul(std::mem::size_of::<SweepCell>());
    let row_list_bytes = 2usize.saturating_mul(max_n.saturating_add(max_s)).saturating_mul(std::mem::size_of::<&mut [f32]>());
    let quad_buf_bytes: usize = q_specs
        .iter()
        .filter(|&&(rows, cols)| rows > 0 && cols > 0)
        .map(|&(_, cols)| 2usize.saturating_mul(cols.saturating_add(1)).saturating_mul(std::mem::size_of::<SweepCell>()))
        .fold(0usize, usize::saturating_add);
    let total_scratch = axis_bytes.saturating_add(row_list_bytes).saturating_add(quad_buf_bytes);
    let scratch_limit = rustgis_data::memory::planned(64 << 20, usize::MAX, 1);
    if total_scratch > scratch_limit {
        return Err(format!(
            "not enough memory for viewshed scratch buffers ({} MB needed; use a smaller radius or a smaller raster)",
            total_scratch.div_ceil(1 << 20)
        ));
    }

    let mut out = new_band(w, h, NODATA)?;
    if let Some(o) = out.get_mut(or_u * w + oc_u) {
        *o = 1.0;
    }

    let mut axis_counts = SweepCounts::default();
    let mut pace = crate::control::Pace::default();
    crate::control::check()?;

    // Progress counts 1 unit for the observer + cardinal axes, 1 per quadrant row, and 1 per
    // non-empty quadrant for `for_each_row`'s per-item advance (so 1-row/1-col rasters still
    // report progress and work units are not double-counted).
    let q_count_est = usize::from(max_s > 0 && max_e > 0)
        + usize::from(max_s > 0 && max_w > 0)
        + usize::from(max_n > 0 && max_e > 0)
        + usize::from(max_n > 0 && max_w > 0);
    let q_work_units = (if max_e > 0 { max_n + max_s } else { 0 }) + (if max_w > 0 { max_n + max_s } else { 0 });
    crate::control::begin(1 + q_work_units + q_count_est);

    // Sweep the four cardinal axes outward from the observer (O(R) total).
    let oom = || "not enough memory for viewshed scratch buffers; use a smaller radius or a smaller raster".to_string();
    let mut sweep_axis = |len: usize, col_step: i64, row_step: i64, step_m: f64| -> Result<Vec<SweepCell>, String> {
        let mut axis = Vec::new();
        axis.try_reserve_exact(len.saturating_add(1)).map_err(|_| oom())?;
        axis.push(SweepCell::OBSERVER);
        let mut prev = SweepCell::OBSERVER;
        for step in 1..=len {
            if pace.stop(1) {
                return Err(crate::control::CANCELLED.into());
            }
            let col = (oc + col_step * step as i64) as usize;
            let row = (or + row_step * step as i64) as usize;
            let idx = row * w + col;
            let dist = step as f64 * step_m;
            let drop = drop_of(dist, 0.0);
            let inv_m = 1.0 / step as f64;
            let plane = PlaneInput { slope: prev.slope, gap_in: (prev.flags & SWEEP_HAS_GAP) != 0, rn_in: false };
            let cell = eval_viewshed_cell(r, band_data.get(idx).copied(), inv_m, drop + z0, plane, out.get_mut(idx), &mut axis_counts);
            axis.push(cell);
            prev = cell;
        }
        Ok(axis)
    };
    let east_axis = sweep_axis(max_e, 1, 0, cx)?;
    let west_axis = sweep_axis(max_w, -1, 0, cx)?;
    let south_axis = sweep_axis(max_s, 0, 1, cy)?;
    let north_axis = sweep_axis(max_n, 0, -1, cy)?;
    crate::control::advance(1);

    // Split `out` into four disjoint per-row slice lists (NW, NE, SW, SE) with zero extra pixel
    // buffers so all four quadrants can run independently in parallel.
    let (north_buf, rest) = out.split_at_mut(or_u * w);
    let (_, south_buf) = rest.split_at_mut(w);
    let mut nw_rows: Vec<&mut [f32]> = Vec::new();
    let mut ne_rows: Vec<&mut [f32]> = Vec::new();
    nw_rows.try_reserve_exact(max_n).map_err(|_| oom())?;
    ne_rows.try_reserve_exact(max_n).map_err(|_| oom())?;
    for line in north_buf.chunks_exact_mut(w).rev().take(max_n) {
        let (west_part, east_rest) = line.split_at_mut(oc_u);
        nw_rows.push(west_part);
        ne_rows.push(east_rest.get_mut(1..).unwrap_or(&mut []));
    }
    let mut sw_rows: Vec<&mut [f32]> = Vec::new();
    let mut se_rows: Vec<&mut [f32]> = Vec::new();
    sw_rows.try_reserve_exact(max_s).map_err(|_| oom())?;
    se_rows.try_reserve_exact(max_s).map_err(|_| oom())?;
    for line in south_buf.chunks_exact_mut(w).take(max_s) {
        let (west_part, east_rest) = line.split_at_mut(oc_u);
        sw_rows.push(west_part);
        se_rows.push(east_rest.get_mut(1..).unwrap_or(&mut []));
    }

    struct Quadrant<'a> {
        rows: Vec<&'a mut [f32]>,
        prev: Vec<SweepCell>,
        curr: Vec<SweepCell>,
        vert: &'a [SweepCell],
        col_east: bool,
        row_step: i64,
        max_dc: usize,
    }
    let mut quadrants: Vec<Quadrant<'_>> = Vec::with_capacity(4);
    for (rows, horiz, vert, col_east, row_step, max_dc) in [
        (se_rows, east_axis.as_slice(), south_axis.as_slice(), true, 1, max_e),
        (sw_rows, west_axis.as_slice(), south_axis.as_slice(), false, 1, max_w),
        (ne_rows, east_axis.as_slice(), north_axis.as_slice(), true, -1, max_e),
        (nw_rows, west_axis.as_slice(), north_axis.as_slice(), false, -1, max_w),
    ] {
        if rows.is_empty() || max_dc == 0 {
            continue;
        }
        let mut prev = Vec::new();
        prev.try_reserve_exact(horiz.len()).map_err(|_| oom())?;
        prev.extend_from_slice(horiz);
        let mut curr = Vec::new();
        curr.try_reserve_exact(max_dc.saturating_add(1)).map_err(|_| oom())?;
        curr.resize(max_dc.saturating_add(1), SweepCell::OBSERVER);
        quadrants.push(Quadrant { rows, prev, curr, vert, col_east, row_step, max_dc });
    }

    let approx_cells = (max_n + max_s).saturating_mul(max_e + max_w);
    let q_count = quadrants.len();
    let scratch_bytes = 2usize.saturating_mul(max_e.max(max_w).saturating_add(1)).saturating_mul(std::mem::size_of::<SweepCell>());
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(q_count, approx_cells, scratch_bytes)).min(q_count.max(1));
    let (through_gaps, read_nearest) =
        (std::sync::atomic::AtomicUsize::new(axis_counts.through_gaps), std::sync::atomic::AtomicUsize::new(axis_counts.read_nearest));
    crate::parallel::for_each_row(quadrants.into_iter(), threads, crate::control::Pace::default, |pace, _, q| {
        let mut local = SweepCounts::default();
        let (mut prev, mut curr) = (q.prev, q.curr);
        let total_rows = q.rows.len();
        for (idx_r, out_half) in q.rows.into_iter().enumerate() {
            let dr = idx_r + 1;
            let row_max_dc = viewshed_row_reach(dr as i64, q.max_dc as i64, cx, cy, radius_m);
            if row_max_dc == 0 {
                crate::control::advance(total_rows - idx_r);
                break;
            }
            if pace.stop(row_max_dc) {
                return;
            }
            let row_u = (or + q.row_step * dr as i64) as usize;
            let src_row = band_data.get(row_u * w..(row_u + 1) * w).unwrap_or(&[]);
            let dy = dr as f64 * cy;
            let dy_sq = dy * dy;
            curr[0] = q.vert.get(dr).copied().unwrap_or(SweepCell::OBSERVER);

            // Part 1: dc < dr (octant closer to the vertical axis; both predecessors in `prev`).
            let inv_dr = 1.0 / dr as f64;
            let steep_end = row_max_dc.min(dr - 1);
            for dc in 1..=steep_end {
                let (a, b_cell) = (prev[dc], prev[dc - 1]);
                let plane = combine_predecessors(a, b_cell, dc as f64 * inv_dr, 2 * dc <= dr);
                let col_u = if q.col_east { oc_u + dc } else { oc_u - dc };
                let out_idx = if q.col_east { dc - 1 } else { oc_u - dc };
                let dx = dc as f64 * cx;
                let drop = if use_sq { (dx * dx + dy_sq) * inv_2r } else { drop_of(dx, dy) };
                curr[dc] =
                    eval_viewshed_cell(r, src_row.get(col_u).copied(), inv_dr, drop + z0, plane, out_half.get_mut(out_idx), &mut local);
            }

            // Part 2: dc == dr (diagonal; single predecessor `prev[dr - 1]`).
            if dr <= row_max_dc {
                let a = prev[dr - 1];
                let col_u = if q.col_east { oc_u + dr } else { oc_u - dr };
                let out_idx = if q.col_east { dr - 1 } else { oc_u - dr };
                let dx = dr as f64 * cx;
                let drop = if use_sq { (dx * dx + dy_sq) * inv_2r } else { drop_of(dx, dy) };
                let plane =
                    PlaneInput { slope: a.slope, gap_in: (a.flags & SWEEP_HAS_GAP) != 0, rn_in: (a.flags & SWEEP_READ_NEAREST) != 0 };
                curr[dr] =
                    eval_viewshed_cell(r, src_row.get(col_u).copied(), inv_dr, drop + z0, plane, out_half.get_mut(out_idx), &mut local);
            }

            // Part 3: dc > dr (octant closer to the horizontal axis; predecessors `curr[dc - 1]` and `prev[dc - 1]`).
            let dr_f = dr as f64;
            for dc in (dr + 1)..=row_max_dc {
                let (a, b_cell) = (curr[dc - 1], prev[dc - 1]);
                let inv_dc = 1.0 / dc as f64;
                let plane = combine_predecessors(a, b_cell, dr_f * inv_dc, 2 * dr <= dc);
                let col_u = if q.col_east { oc_u + dc } else { oc_u - dc };
                let out_idx = if q.col_east { dc - 1 } else { oc_u - dc };
                let dx = dc as f64 * cx;
                let drop = if use_sq { (dx * dx + dy_sq) * inv_2r } else { drop_of(dx, dy) };
                curr[dc] =
                    eval_viewshed_cell(r, src_row.get(col_u).copied(), inv_dc, drop + z0, plane, out_half.get_mut(out_idx), &mut local);
            }

            std::mem::swap(&mut prev, &mut curr);
            crate::control::advance(1);
        }
        if local.through_gaps > 0 {
            through_gaps.fetch_add(local.through_gaps, std::sync::atomic::Ordering::Relaxed);
        }
        if local.read_nearest > 0 {
            read_nearest.fetch_add(local.read_nearest, std::sync::atomic::Ordering::Relaxed);
        }
    })?;
    Ok(Viewshed { cells: out, through_gaps: through_gaps.into_inner(), read_nearest: read_nearest.into_inner() })
}

/// Refuses a cell size an interpolation's grid can't be made with: one that isn't above zero and,
/// in degrees, one wider than the world, such as one given in metres. Its one cell was centred
/// far past the world's longitudes, and rounding could put it past a pole too (#4592). A geographic
/// `crs` is EPSG:4326, as in [`grid_over`].
pub(crate) fn usable_cell(cell: f64, crs: Crs) -> Result<(), String> {
    if !(cell.is_finite() && cell > 0.0) {
        return Err("the cell size must be positive".into());
    }
    if crs.is_geographic() && cell > 360.0 {
        return Err(format!(
            "a cell of {cell}° is wider than the world (360°); give the cell size in degrees, the units of the system the raster is made in ({})",
            crs.label()
        ));
    }
    Ok(())
}

/// A grid of `cell` over `extent`, laid from its top-left corner: its columns and rows, the
/// northing or latitude of its top edge, and what it leaves out. The rows are rounded up to whole
/// cells. In degrees, a row whose centre would lie past a pole is left out, and the note says
/// where the grid stops instead (#4592): rounding up reached past the south pole, and a raster
/// named as the extent can reach half its cell past the north one. Under a cell so large that no
/// row would be centred within the poles, one row is, on the pole: it covers the extent up to it.
///
/// A geographic `crs` is always EPSG:4326 here, so its units are degrees: the interpolations refuse
/// any other geographic system for their grid ([`crate::projected_crs`]), one in grads included.
pub(crate) fn grid_over(extent: &Extent, cell: f64, crs: Crs) -> (usize, usize, f64, Option<String>) {
    let (w, h) = ((extent.width() / cell).ceil().max(1.0) as usize, (extent.height() / cell).ceil().max(1.0) as usize);
    // A count past what `usize` holds is left for the callers to refuse: the rows past a pole
    // can't be told from the others in it.
    if !crs.is_geographic() || h == usize::MAX {
        return (w, h, extent.max_y, None);
    }
    // The rows at the top centred past the north pole, and the end of those centred within the
    // south one. A row centred on a pole is kept: a global grid registered on its cells' centres
    // has one there, which rounding (90.025 - 90) / 0.05 would put a hair past it. The hair, in
    // rows, is at most 1e-10°: less than a raster named as an extent may reach past the pole.
    let on_the_pole = (1e-10 / cell).min(1e-9);
    let skip = ((extent.max_y - 90.0) / cell - 0.5 - on_the_pole).ceil().max(0.0) as usize;
    let last = ((extent.max_y + 90.0) / cell - 0.5 + on_the_pole).floor();
    // Clamped before the cast: a tiny cell puts `last` past what `usize` holds, and adding one
    // after a saturating cast would overflow; the grid's size is then refused by its callers.
    let end = if last < 0.0 { 0 } else { (last + 1.0).min(h as f64) as usize };
    if end <= skip {
        return (w, 1, extent.max_y.clamp(cell / 2.0 - 90.0, cell / 2.0 + 90.0), None);
    }
    let top = extent.max_y - skip as f64 * cell;
    let bottom = top - (end - skip) as f64 * cell;
    let mut cut = Vec::new();
    if skip > 0 {
        cut.push(format!("starts at {}, below the extent's {}", latitude(top), latitude(extent.max_y)));
    }
    // A row left out only because rounding up added it to an extent the grid already covers says
    // nothing.
    if end < h && bottom > extent.min_y + on_the_pole * cell {
        cut.push(format!("stops at {}, short of the extent's {}", latitude(bottom), latitude(extent.min_y)));
    }
    let note = (!cut.is_empty())
        .then(|| format!("the grid {}, as a further row of {cell}° cells would be centred past the pole", cut.join(" and ")));
    (w, end - skip, top, note)
}

/// A latitude as a notice gives it: degrees north or south, to a millionth.
pub(crate) fn latitude(y: f64) -> String {
    let v = (y.abs() * 1e6).round() / 1e6;
    format!("{v}°{}", if y < 0.0 && v > 0.0 { "S" } else { "N" })
}

/// Inverse distance weighted interpolation of point values onto a grid in `crs`, from each cell's
/// `neighbours` nearest points, or from every point (as QGIS does) when it is 0. The points,
/// extent and cell size are in `crs`: degrees for longitude/latitude, where east-west distances
/// shrink with latitude, or the projected system's units, where they are measured as they are.
pub fn idw(
    points: &[(Coord, f64)],
    extent: &Extent,
    cell: f64,
    power: f64,
    neighbours: usize,
    name: &str,
    crs: Crs,
) -> Result<Raster, String> {
    idw_on(None, points, extent, cell, power, neighbours, name, crs)
}

/// How near a cell must be to a point, as a squared distance, to take its value outright.
const IDW_EXACT_D2: f64 = 1e-24;

/// The least that the sum of the weights of a pass at a power of 2, and that sum times the largest
/// |value|, may be for its result to stand: the terms that underflowed, each below
/// `f64::MIN_POSITIVE`, then move it by less than 10⁻⁹⁹ of the largest value, even from as many
/// points as a run takes.
const IDW_SAFE_SCALE: f64 = 1e-200;

/// The separate sums a cell's pass over every point keeps: a fixed number, so that a cell's sums
/// are added in the same order on any thread, and enough for the compiler to add them in vectors.
const IDW_LANES: usize = 8;

/// The points a run of cells takes at a time at a power of 2: their x, dy² and values stay in
/// the processor's nearest cache while each cell of the run goes over them, so they aren't fetched
/// again for every cell. A multiple of [`IDW_LANES`], so a point's lane is the same whatever the
/// block.
const IDW_BLOCK: usize = 512;
const _: () = assert!(IDW_BLOCK.is_multiple_of(IDW_LANES));

/// The cells of a row weighed together at a power of 2.
const IDW_CELLS: usize = 16;

/// The points of an [`idw`] from every point as separate x, y and value columns, which a cell's
/// pass reads in step, and so in vectors.
struct IdwColumns {
    x: Vec<f64>,
    y: Vec<f64>,
    v: Vec<f64>,
    /// The largest |value|.
    largest: f64,
}

impl IdwColumns {
    fn new(points: &[(Coord, f64)]) -> Self {
        Self {
            x: points.iter().map(|(p, _)| p.x).collect(),
            y: points.iter().map(|(p, _)| p.y).collect(),
            v: points.iter().map(|(_, v)| *v).collect(),
            largest: points.iter().fold(0.0, |m, (_, v)| larger(m, v.abs())),
        }
    }

    /// At a power of 2, the values of a run of cells at `y`, one at each of `xs` (at most
    /// [`IDW_CELLS`]; the rest of the array is not a cell's), east-west distances times `kx`.
    ///
    /// Each is one pass with w = 1/d², at most 1e24 once no point is within [`IDW_EXACT_D2`].
    /// A cell on a point, or one whose sums overflow (from huge values) or whose terms underflow
    /// (from tiny values or distances near f64's limit, below [`IDW_SAFE_SCALE`]), goes
    /// [`Self::by_nearest`].
    fn at_power_two(&self, xs: &[f64], y: f64, kx: f64, dy2: &mut [f64; IDW_BLOCK]) -> [f64; IDW_CELLS] {
        let sums = self.run_sums(xs, y, kx, dy2);
        let mut values = [f64::NAN; IDW_CELLS];
        for ((value, x), (num, den)) in values.iter_mut().zip(xs).zip(sums) {
            let c = Coord::new(*x, y);
            // With every value 0 the sum is exactly 0, whatever underflowed.
            let scaled = den >= IDW_SAFE_SCALE && (self.largest == 0.0 || den * self.largest >= IDW_SAFE_SCALE);
            // A point within `IDW_EXACT_D2` alone weighs 1/`IDW_EXACT_D2` or more: with a smaller
            // sum there is none, and no need to look for the nearest.
            let stands = scaled && num.is_finite() && den.is_finite() && (den < 1.0 / IDW_EXACT_D2 || self.nearest(c, kx) >= IDW_EXACT_D2);
            *value = if stands { num / den } else { self.by_nearest(c, kx, 2.0) };
        }
        values
    }

    /// The value at `c` at any power: that of the first point within [`IDW_EXACT_D2`] of it, else
    /// the mean of every point's value weighted by 1/dᵖ. A first pass finds the nearest point and
    /// a second weighs each by (dₙ²/d²)^(p/2): the same ratios, which keep the nearest point's
    /// weight at 1 and can't overflow for a high power.
    fn by_nearest(&self, c: Coord, kx: f64, power: f64) -> f64 {
        let nearest = self.nearest(c, kx);
        if nearest < IDW_EXACT_D2 {
            let on = self.x.iter().zip(&self.y).zip(&self.v).find(|((x, y), _)| d2(c, kx, **x, **y) < IDW_EXACT_D2);
            return on.map_or(f64::NAN, |(_, v)| *v);
        }
        let half = power / 2.0;
        let (num, den) = self.sums(c, kx, |d2| {
            // Past f64's range the squared ratio would vanish where the ratio of distances, raised
            // to a small power, still weighs something: then the distances are taken.
            let ratio = nearest / d2;
            if ratio >= f64::MIN_POSITIVE { ratio.powf(half) } else { (nearest.sqrt() / d2.sqrt()).powf(power) }
        });
        num / den
    }

    /// The smallest squared distance from `c` to a point.
    fn nearest(&self, c: Coord, kx: f64) -> f64 {
        let mut near = [f64::INFINITY; IDW_LANES];
        let (xs, x_rest) = self.x.as_chunks::<IDW_LANES>();
        let (ys, y_rest) = self.y.as_chunks::<IDW_LANES>();
        for (x, y) in xs.iter().zip(ys) {
            for ((m, x), y) in near.iter_mut().zip(x).zip(y) {
                *m = smaller(*m, d2(c, kx, *x, *y));
            }
        }
        for ((m, x), y) in near.iter_mut().zip(x_rest).zip(y_rest) {
            *m = smaller(*m, d2(c, kx, *x, *y));
        }
        near.into_iter().fold(f64::INFINITY, smaller)
    }

    /// Over every point, the sums of w·v and of w, w the `weight` of its squared distance from
    /// `c`: in [`IDW_LANES`] lanes, each sum in an array of its own so they go in vectors, added up
    /// in a fixed order.
    #[inline(always)]
    fn sums(&self, c: Coord, kx: f64, weight: impl Fn(f64) -> f64) -> (f64, f64) {
        let (mut num, mut den) = ([0.0; IDW_LANES], [0.0; IDW_LANES]);
        let mut add = |x: &[f64], y: &[f64], v: &[f64]| {
            for ((((n, dn), x), y), v) in num.iter_mut().zip(den.iter_mut()).zip(x).zip(y).zip(v) {
                let w = weight(d2(c, kx, *x, *y));
                *n += w * v;
                *dn += w;
            }
        };
        let (xs, x_rest) = self.x.as_chunks::<IDW_LANES>();
        let (ys, y_rest) = self.y.as_chunks::<IDW_LANES>();
        let (vs, v_rest) = self.v.as_chunks::<IDW_LANES>();
        for ((x, y), v) in xs.iter().zip(ys).zip(vs) {
            add(x, y, v);
        }
        add(x_rest, y_rest, v_rest);
        (num.into_iter().sum(), den.into_iter().sum())
    }

    /// [`Self::sums`] with w = 1/d² for each of up to [`IDW_CELLS`] cells at `y`, one at each of
    /// `xs`, bit for bit. The points go a block at a time through all the cells, each point's dy²
    /// (the same along the row) made once into `dy2`.
    fn run_sums(&self, xs: &[f64], y: f64, kx: f64, dy2: &mut [f64; IDW_BLOCK]) -> [(f64, f64); IDW_CELLS] {
        let (mut num, mut den) = ([[0.0; IDW_LANES]; IDW_CELLS], [[0.0; IDW_LANES]; IDW_CELLS]);
        for ((x, py), v) in self.x.chunks(IDW_BLOCK).zip(self.y.chunks(IDW_BLOCK)).zip(self.v.chunks(IDW_BLOCK)) {
            for (d, py) in dy2.iter_mut().zip(py) {
                let dy = py - y;
                *d = dy * dy;
            }
            let (x, x_rest) = x.as_chunks::<IDW_LANES>();
            let (v, v_rest) = v.as_chunks::<IDW_LANES>();
            let (dy, _) = dy2.as_chunks::<IDW_LANES>();
            // The points past the last whole set of lanes, only ever in the last block.
            let dy_rest = dy2.get(x.len() * IDW_LANES..).unwrap_or_default();
            for ((cx, num), den) in xs.iter().zip(&mut num).zip(&mut den) {
                // Copies, which the compiler keeps in registers over the block.
                let (mut n, mut dn) = (*num, *den);
                let mut add = |x: &[f64], dy2: &[f64], v: &[f64]| {
                    for ((((n, dn), x), dy2), v) in n.iter_mut().zip(dn.iter_mut()).zip(x).zip(dy2).zip(v) {
                        let dx = (x - cx) * kx;
                        let w = 1.0 / (dx * dx + dy2);
                        *n += w * v;
                        *dn += w;
                    }
                };
                for ((x, dy2), v) in x.iter().zip(dy).zip(v) {
                    add(x, dy2, v);
                }
                add(x_rest, dy_rest, v_rest);
                (*num, *den) = (n, dn);
            }
        }
        let mut sums = [(0.0, 0.0); IDW_CELLS];
        for ((sum, num), den) in sums.iter_mut().zip(num).zip(den) {
            *sum = (num.into_iter().sum(), den.into_iter().sum());
        }
        sums
    }
}

/// The larger of `a` and `b`, or `a` when `b` is not a number.
#[inline(always)]
fn larger(a: f64, b: f64) -> f64 {
    if b > a { b } else { a }
}

/// The smaller of `a` and `b`, or `a` when `b` is not a number: as `f64::min` for the distances
/// here (`a` is never NaN), in a form that goes in vector instructions.
#[inline(always)]
fn smaller(a: f64, b: f64) -> f64 {
    if b < a { b } else { a }
}

/// The squared distance from `c` to (x, y), east-west distances times `kx`.
#[inline(always)]
fn d2(c: Coord, kx: f64, x: f64, y: f64) -> f64 {
    let dx = (x - c.x) * kx;
    let dy = y - c.y;
    dx * dx + dy * dy
}

/// [`idw`] on `threads` threads, or as many as its work calls for.
fn idw_on(
    threads: Option<usize>,
    points: &[(Coord, f64)],
    extent: &Extent,
    cell: f64,
    power: f64,
    neighbours: usize,
    name: &str,
    crs: Crs,
) -> Result<Raster, String> {
    let finite = crate::knn::filter_finite_points(points, crate::parallel::scratch_budget())?;
    let points: &[(Coord, f64)] = &finite.points;
    if points.len() < 2 {
        return Err(match finite.left_out_summary() {
            Some(why) => format!("interpolation needs at least two points with values ({why})"),
            None => "interpolation needs at least two points with values".into(),
        });
    }
    usable_cell(cell, crs)?;
    if extent.is_empty() {
        return Err("the area to interpolate over is empty".into());
    }
    let (w, h, top, pole_note) = grid_over(extent, cell, crs);
    if w.saturating_mul(h) > max_pixels() / 4 {
        return Err(grid_budget_error(w, h, max_pixels() / 4));
    }
    if !(power.is_finite() && power >= 0.0) {
        return Err("the distance coefficient must be zero or more".into());
    }
    let k = if neighbours == 0 { points.len() } else { neighbours.clamp(1, points.len()) };
    // At a power of 2 (the default) the weights are ratios of squared distances: no square root
    // or power per cell and point, as GDAL's IDW does it. Squaring keeps the distances' order, so
    // the nearest points are the same.
    let squared = power == 2.0;
    let geographic = crs.is_geographic();
    let exact = if squared { IDW_EXACT_D2 } else { 1e-12 };
    // With every point weighed, the cells pass over them as columns, with no buffer of distances.
    let every_point = k == points.len();
    let budget = crate::parallel::scratch_budget();
    let (index_bytes, scratch_bytes, work) = if every_point {
        // Every cell weighs every point: as many times the work as there are threads (#1291).
        (0, 0, w.saturating_mul(h).saturating_mul(points.len()))
    } else {
        // The spatial index is built once and shared read-only across row threads; each thread
        // keeps only its k nearest candidates.
        // The filtered copy of the points, when there is one, stays alive with the index.
        let index_bytes = crate::knn::index_bytes(points.len()).saturating_add(finite.retained_bytes());
        let per_thread = k.saturating_mul(std::mem::size_of::<crate::knn::Candidate>());
        if index_bytes.saturating_add(per_thread) > budget {
            return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                "not enough memory to index {} points (needs about {} MiB, more than this computer's {} MiB scratch budget); filter or clip the points first",
                points.len(),
                index_bytes.saturating_add(per_thread).div_ceil(1 << 20),
                budget / (1 << 20),
            )));
        }
        let work_per_cell = crate::knn::query_work(points.len(), k).saturating_add(k);
        // The cells' work only: the index build is the same at any cell size.
        let work = w.saturating_mul(h).saturating_mul(work_per_cell);
        (index_bytes, per_thread, work)
    };
    let remaining_budget = budget.saturating_sub(index_bytes);
    let threads = threads.unwrap_or_else(|| {
        let t = crate::parallel::threads_for_rows(h, work, scratch_bytes);
        remaining_budget.checked_div(scratch_bytes).map_or(t, |extra| t.min(1 + extra))
    });
    let cap = crate::parallel::work_cap(MAX_IDW_WORK, threads);
    if work > cap {
        return Err(format!(
            "{w} × {h} cells from {} points is too much work, more than the {cap} cell-point pairs this computer takes on {threads} thread(s); use a larger cell size{}",
            points.len(),
            crate::parallel::UNCAPPED_HINT
        ));
    }
    // Every point weighed at each cell, or the nearest `k` found through an index.
    let (every, index) = if every_point {
        (Some(IdwColumns::new(points)), None)
    } else {
        (None, Some(crate::knn::KnnIndex::build_with_budget(points, budget)?))
    };
    let mut data = new_band(w, h, NODATA)?;
    crate::control::begin(h);
    let past = std::sync::atomic::AtomicUsize::new(0);
    // Neighbours the index named that `points` doesn't hold: none, as it was built on them, but
    // one would make the result wrong, so it fails the run rather than weighing a stand-in.
    let unfound = std::sync::atomic::AtomicUsize::new(0);
    let stored = |v: f64| stored_counting(v, &past);
    crate::parallel::for_each_row(
        data.chunks_mut(w),
        threads,
        || {
            (
                Vec::<crate::knn::Candidate>::with_capacity(if every_point { 0 } else { k }),
                crate::control::Pace::default(),
                [0.0; IDW_BLOCK],
            )
        },
        |(near, pace, dy2): &mut (Vec<crate::knn::Candidate>, crate::control::Pace, [f64; IDW_BLOCK]), row, out: &mut [f32]| {
            let y = top - (row as f64 + 0.5) * cell;
            let x = |col: usize| extent.min_x + (col as f64 + 0.5) * cell;
            // East-west degrees shrink with latitude, which only changes by row; a projected
            // system's units don't.
            let kx = if geographic { y.to_radians().cos() } else { 1.0 };
            // Each cell weighs every point, so a wide row of many points takes long without a cap:
            // Cancel is looked at within it, between runs of cells or single cells.
            if let Some(every) = every.as_ref().filter(|_| squared) {
                for (run, out) in out.chunks_mut(IDW_CELLS).enumerate() {
                    if pace.stop(points.len().saturating_mul(out.len())) {
                        return;
                    }
                    let xs: [f64; IDW_CELLS] = std::array::from_fn(|i| x(run * IDW_CELLS + i));
                    let values = every.at_power_two(xs.get(..out.len()).unwrap_or(&xs), y, kx, dy2);
                    out.iter_mut().zip(values).for_each(|(o, v)| *o = stored(v));
                }
                return;
            }
            for (col, o) in out.iter_mut().enumerate() {
                let c = Coord::new(x(col), y);
                let index = match (&every, &index) {
                    (Some(every), _) => {
                        if pace.stop(points.len()) {
                            return;
                        }
                        *o = stored(every.by_nearest(c, kx, power));
                        continue;
                    }
                    (None, Some(index)) => index,
                    (None, None) => {
                        unfound.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        return;
                    }
                };
                let visited = index.nearest(c, kx, k, near);
                if pace.stop(visited.saturating_add(k)) {
                    return;
                }
                // `near` is sorted by `(d2, index)`, so `near[0]` is the nearest point.
                let nearest_d = near.first().map_or(f64::INFINITY, |cand| if squared { cand.d2 } else { cand.d2.sqrt() });
                let value_of = |cand: &crate::knn::Candidate| {
                    points.get(cand.index).map(|(_, v)| *v).unwrap_or_else(|| {
                        unfound.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                        f64::NAN
                    })
                };
                let v = if nearest_d < exact {
                    near.first().map_or(f64::NAN, value_of)
                } else {
                    // Weights relative to the nearest point's: the same ratios as 1/dᵖ, without
                    // overflowing for a high power.
                    let (num, den) = near.iter().fold((0.0, 0.0), |(n, d), cand| {
                        let dist = if squared { cand.d2 } else { cand.d2.sqrt() };
                        let val = value_of(cand);
                        let wgt = if squared { nearest_d / dist } else { (nearest_d / dist).powf(power) };
                        (n + wgt * val, d + wgt)
                    });
                    num / den
                };
                *o = stored(v);
            }
        },
    )?;
    if let n @ 1.. = unfound.into_inner() {
        return Err(format!("IDW: {n} nearest-point lookups found no point; nothing was made"));
    }
    let gt = GeoTransform { origin_x: extent.min_x, origin_y: top, pixel_width: cell, pixel_height: -cell };
    let mut r = Raster::new(name, w as u32, h as u32, vec![data], gt, crs, Some(NODATA as f64), ColorHint::Gray, "Float32")
        .map_err(|e| e.to_string())?;
    finite.push_losses(&mut r);
    r.lost.extend(pole_note.map(|n| rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedCells, n)));
    if let Some(note) = past_f32_note(past.into_inner()) {
        r.lost.push(rustgis_data::loss::Note::loss(rustgis_data::loss::LossCode::DroppedValue, note));
    }
    Ok(r)
}

/// Unsupervised k-means classes (1..=k) of the pixels over the given bands.
pub fn kmeans(r: &Raster, bands: &[usize], k: usize, iterations: usize) -> Result<Vec<f32>, String> {
    kmeans_on(None, r, bands, k, iterations)
}

/// [`kmeans`] on `threads` threads (none: as many as pay off). The centres are found on a sample
/// of the pixels; then each pixel takes its nearest, on its own, so rows go on several threads
/// (#1252).
fn kmeans_on(threads: Option<usize>, r: &Raster, bands: &[usize], k: usize, iterations: usize) -> Result<Vec<f32>, String> {
    let k = k.clamp(2, 50);
    let data: Vec<&[f32]> = bands.iter().map(|b| band(r, *b)).collect::<Result<_, _>>()?;
    if data.is_empty() {
        return Err("give at least one band".into());
    }
    let n = r.width as usize * r.height as usize;
    let pixel =
        |i: usize| -> Option<Vec<f64>> { data.iter().map(|d| d.get(i).copied().filter(|v| r.is_valid(*v)).map(f64::from)).collect() };
    // The same, into a buffer reused across pixels (the full passes touch every pixel).
    let pixel_into = |i: usize, buf: &mut Vec<f64>| -> bool {
        buf.clear();
        for d in &data {
            match d.get(i).copied().filter(|v| r.is_valid(*v)) {
                Some(v) => buf.push(f64::from(v)),
                None => return false,
            }
        }
        true
    };
    // Seeds spread across the value range of the first band.
    let is_valid_pixel = |i: usize| data.iter().all(|d| d.get(i).copied().is_some_and(|v| r.is_valid(v)));
    let valid: Vec<usize> = (0..n).step_by((n / 20_000).max(1)).filter(|i| is_valid_pixel(*i)).collect();
    if valid.len() < k {
        return Err("too few valid pixels to classify".into());
    }
    let band0 = data.first().copied().unwrap_or(&[]);
    let norm = |v: f32| if v == 0.0 { 0.0 } else { v };
    let mut sorted = valid.clone();
    sorted.sort_by(|a, b| {
        let va = norm(band0.get(*a).copied().unwrap_or(0.0));
        let vb = norm(band0.get(*b).copied().unwrap_or(0.0));
        va.total_cmp(&vb)
    });
    let mut centres: Vec<Vec<f64>> =
        (0..k).filter_map(|i| sorted.get((i * 2 + 1) * sorted.len() / (2 * k)).and_then(|j| pixel(*j))).collect();
    let nearest = |p: &[f64], cs: &[Vec<f64>]| -> usize {
        cs.iter()
            .enumerate()
            .map(|(i, c)| (i, c.iter().zip(p).map(|(a, b)| (a - b).powi(2)).sum::<f64>()))
            .min_by(|a, b| a.1.total_cmp(&b.1))
            .map_or(0, |x| x.0)
    };
    let mut sums = vec![vec![0.0; data.len()]; centres.len()];
    let mut counts = vec![0usize; centres.len()];
    let mut p = Vec::with_capacity(data.len());
    for _ in 0..iterations.clamp(1, 50) {
        crate::control::check()?;
        for s in &mut sums {
            s.fill(0.0);
        }
        counts.fill(0);
        for i in &valid {
            if pixel_into(*i, &mut p) {
                let c = nearest(&p, &centres);
                if let (Some(s), Some(n)) = (sums.get_mut(c), counts.get_mut(c)) {
                    s.iter_mut().zip(&p).for_each(|(a, b)| *a += b);
                    *n += 1;
                }
            }
        }
        for ((c, s), n) in centres.iter_mut().zip(&sums).zip(&counts) {
            if *n > 0 {
                let count = *n as f64;
                for (cv, sv) in c.iter_mut().zip(s) {
                    *cv = *sv / count;
                }
            }
        }
    }
    // Classes numbered by the first band's centre, low to high.
    let mut order: Vec<usize> = (0..centres.len()).collect();
    order.sort_by(|a, b| {
        let fa = centres.get(*a).and_then(|c| c.first().copied()).unwrap_or(f64::NAN);
        let fb = centres.get(*b).and_then(|c| c.first().copied()).unwrap_or(f64::NAN);
        fa.total_cmp(&fb)
    });
    let rank: Vec<usize> = (0..centres.len()).map(|c| order.iter().position(|o| *o == c).unwrap_or(0)).collect();
    let (w, h) = (r.width as usize, r.height as usize);
    let mut out = new_band(w, h, NODATA)?;
    if w == 0 {
        return Ok(out);
    }
    // A pixel's distance to every centre over every band, a few nanoseconds per pair: in
    // `MIN_ROW_WORK`'s units (some 30 ns), about one per eight pairs.
    let work = n.saturating_mul(centres.len().saturating_mul(data.len()) / 8 + 1);
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(h, work, 0));
    crate::control::begin(h);
    crate::parallel::for_each_row(
        out.chunks_mut(w),
        threads,
        || Vec::with_capacity(data.len()),
        |p, row, line: &mut [f32]| {
            for (col, o) in line.iter_mut().enumerate() {
                if pixel_into(row * w + col, p) {
                    *o = (rank.get(nearest(p, &centres)).copied().unwrap_or(0) + 1) as f32;
                }
            }
        },
    )?;
    Ok(out)
}

/// Minimum-distance classification: each pixel takes the class whose training mean is closest.
pub fn classify_min_distance(r: &Raster, bands: &[usize], means: &[(f32, Vec<f64>)]) -> Result<Vec<f32>, String> {
    let data: Vec<&[f32]> = bands.iter().map(|b| band(r, *b)).collect::<Result<_, _>>()?;
    if means.is_empty() {
        return Err("no training classes".into());
    }
    let n = r.width as usize * r.height as usize;
    // A distance to each class's mean in each band.
    let cost = means.len().saturating_mul(data.len()).max(1);
    per_index(
        n,
        r.width as usize,
        cost,
        || Vec::with_capacity(data.len()),
        |p: &mut Vec<f64>, i| {
            p.clear();
            for d in &data {
                match d.get(i).copied().filter(|v| r.is_valid(*v)) {
                    Some(v) => p.push(f64::from(v)),
                    None => return NODATA,
                }
            }
            means
                .iter()
                .map(|(c, m)| (*c, m.iter().zip(p.iter()).map(|(a, b)| (a - b).powi(2)).sum::<f64>()))
                .min_by(|a, b| a.1.total_cmp(&b.1))
                .map_or(NODATA, |x| x.0)
        },
    )
}

/// The mean of each band over the pixels whose centres fall in a polygon (lon/lat rings). Its rows
/// count toward the run's progress, and a run cancelled under a control stops between rows
/// (#1562); without one it runs to the end. The rows are summed in order on one thread, so the
/// means are the same on every machine.
pub fn zonal_means(r: &Raster, bands: &[usize], rings: &[Vec<Coord>]) -> Result<Option<(Vec<f64>, usize)>, crate::control::Cancelled> {
    crate::control::begin(r.height as usize);
    means_under(r, &ZoneIn::LonLat, bands, &[rings], |rows| {
        crate::control::check()?;
        crate::control::advance(rows);
        Ok(())
    })
}

/// [`zonal_means`] of a polygon's `parts` (each its rings, a pixel in two parts counted once) in
/// `from`: longitude/latitude, or the system its layer holds its coordinates in. A cell's centre is
/// converted into that system to be tested (none of it when it is the raster's own), by the direct
/// operation between two datums. Each part's rows count toward the progress.
pub fn zonal_means_in(r: &Raster, from: Crs, bands: &[usize], parts: &[Vec<Vec<Coord>>]) -> Result<Option<(Vec<f64>, usize)>, String> {
    let zone = ZoneIn::new(r, from)?;
    crate::control::begin(parts.len().saturating_mul(r.height as usize));
    let parts: Vec<&[Vec<Coord>]> = parts.iter().map(Vec::as_slice).collect();
    Ok(means_under(r, &zone, bands, &parts, |rows| {
        crate::control::check()?;
        crate::control::advance(rows);
        Ok(())
    })?)
}

/// Geometry and CRS setup shared by every tile and row piece of one spectral read.
/// Part extents arrive from the caller's bounded vertex scan; the optional extent grid
/// is built in bounded batches and falls back to exact linear queries past its budget.
pub struct ZonalSetup {
    zone: ZoneIn,
    boxes: Vec<Extent>,
    total: Extent,
    vertices: usize,
    builder: Option<crate::tools::ExtentIndexBuilder>,
    index: Option<crate::tools::ExtentIndex>,
}
impl ZonalSetup {
    /// Constant-size CRS setup. Geometry is added separately during window planning.
    pub fn new(r: &Raster, from: Crs) -> Result<Self, String> {
        Ok(Self { zone: ZoneIn::new(r, from)?, boxes: Vec::new(), total: Extent::EMPTY, vertices: 0, builder: None, index: None })
    }
    /// Starts conservative projection of one part without scanning its edges yet.
    pub fn start(&self, gt: &GeoTransform, size: (u32, u32), extent: &Extent) -> WindowProjection {
        self.zone.window_cursor(gt, size, extent)
    }
    /// Advances at most 32 coordinate operations while planning source windows.
    pub fn project_step(&self, r: &Raster, cursor: &mut WindowProjection) -> Option<(Range<u32>, Range<u32>)> {
        cursor.step(|c| self.zone.grid(r, c))
    }
    /// Adds one already-scanned part, in its original order.
    pub fn push(&mut self, extent: Extent, vertices: usize) {
        self.total = self.total.union(&extent);
        self.boxes.push(extent);
        self.vertices = self.vertices.saturating_add(vertices);
    }
    /// Advances the extent index by at most 128 extents, or, in its last step, sorts and packs
    /// them (as many as its bytes allow, see [`crate::tools::ExtentIndexBuilder`]).
    pub fn prepare_step(&mut self) -> bool {
        if self.index.is_some() {
            return true;
        }
        let builder = self.builder.get_or_insert_with(|| {
            crate::tools::ExtentIndexBuilder::new(self.total, self.boxes.len(), rustgis_data::memory::planned(1 << 20, 16 << 20, 1))
        });
        if !builder.step(&self.boxes) {
            return false;
        }
        self.index = self.builder.take().map(crate::tools::ExtentIndexBuilder::finish);
        true
    }
    /// Reduces fixed 32-row pieces in their original order, with configured native threads.
    /// No geometry or transformer setup is repeated for a tile or a piece.
    pub fn sums_in(
        &self,
        r: &Raster,
        parts: &[Vec<Vec<Coord>>],
        grid: (&GeoTransform, (u32, u32)),
        rounded: &(impl Fn(usize, usize) -> bool + Sync),
    ) -> Result<(Vec<f64>, usize, u64), String> {
        let rows: Vec<_> = (0..r.height).step_by(32).map(|a| a..a.saturating_add(32).min(r.height)).collect();
        let work = (r.width as usize).saturating_mul(r.height as usize).saturating_mul(self.vertices.max(1));
        let scratch = r.band_count().saturating_mul(16).saturating_add(self.boxes.len().saturating_mul(128)).saturating_add(16 << 10);
        let threads = crate::parallel::threads_for_rows(rows.len(), work, scratch);
        self.sums_on(r, parts, grid, (&rows, threads), rounded)
    }
    fn sums_on(
        &self,
        r: &Raster,
        parts: &[Vec<Vec<Coord>>],
        grid: (&GeoTransform, (u32, u32)),
        work: (&[Range<u32>], usize),
        rounded: &(impl Fn(usize, usize) -> bool + Sync),
    ) -> Result<(Vec<f64>, usize, u64), String> {
        let made = crate::control::uncounted(|| {
            crate::parallel::try_map_each_on(
                work.0,
                work.1,
                || (),
                |_, _, rows| {
                    let mut piece = ZonalPiece::new(r, self, rows.clone())?;
                    while !piece.step(r, self, parts, grid, rounded)? {}
                    piece.finish()
                },
            )
        })?;
        let mut sums = vec![0.; r.band_count()];
        let (mut count, mut changed) = (0usize, 0u64);
        for (values, n, rounded) in made {
            for (sum, value) in sums.iter_mut().zip(values) {
                *sum += value;
            }
            count = count.checked_add(n).ok_or("too many zone pixels")?;
            changed = changed.checked_add(rounded).ok_or("too many rounded zone values")?;
        }
        Ok((sums, count, changed))
    }
}

/// A resumable 32-row piece, in the same part/row/cell order as native zonal totals.
/// Each step projects a bounded part of a window or visits a vertex-weighted number of cells.
/// A single coordinate projection or containment test cannot be interrupted.
pub struct ZonalPiece {
    parts: usize,
    earlier: bool,
    slice: Range<u32>,
    part: usize,
    window: Option<(Range<u32>, Range<u32>)>,
    projecting: Option<WindowProjection>,
    at: (u32, u32),
    bands: Vec<usize>,
    sums: Vec<f64>,
    count: usize,
    rounded: u64,
    cells: usize,
}
impl ZonalPiece {
    /// The raster, prepared setup and rings must remain the same through every step of this piece.
    pub fn new(r: &Raster, setup: &ZonalSetup, slice: Range<u32>) -> Result<Self, String> {
        if setup.index.is_none() {
            return Err("the zone setup has not finished".into());
        }
        let bands: Vec<_> = (0..r.band_count()).collect();
        Ok(Self {
            parts: setup.boxes.len(),
            earlier: false,
            slice,
            part: 0,
            window: None,
            projecting: None,
            at: (0, 0),
            sums: vec![0.; bands.len()],
            bands,
            count: 0,
            rounded: 0,
            cells: (32_768 / setup.vertices.max(1)).clamp(1, 128),
        })
    }

    /// Returns true only after the whole piece is reduced. Partial totals stay in this object.
    pub fn step(
        &mut self,
        r: &Raster,
        setup: &ZonalSetup,
        parts: &[Vec<Vec<Coord>>],
        grid: (&GeoTransform, (u32, u32)),
        rounded: &(impl Fn(usize, usize) -> bool + Sync),
    ) -> Result<bool, String> {
        self.step_with(r, setup, parts, grid, rounded, || {})
    }

    fn step_with(
        &mut self,
        r: &Raster,
        setup: &ZonalSetup,
        parts: &[Vec<Vec<Coord>>],
        grid: (&GeoTransform, (u32, u32)),
        rounded: &(impl Fn(usize, usize) -> bool + Sync),
        mut preflight: impl FnMut(),
    ) -> Result<bool, String> {
        crate::control::check().map_err(String::from)?;
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let Some(extent) = setup.boxes.get(self.part) else { return Ok(true) };
        if self.window.is_none() {
            let zone = &setup.zone;
            let cursor = self.projecting.get_or_insert_with(|| zone.window_cursor(&r.transform, (r.width, r.height), extent));
            let Some((cols, rows)) = cursor.step(|c| zone.grid(r, c)) else {
                return Ok(false);
            };
            self.projecting = None;
            let start = rows.start.max(self.slice.start);
            let rows = start..rows.end.min(self.slice.end).max(start);
            self.at = (cols.start, rows.start);
            // Part zero cannot overlap an earlier part. Later parts keep this preflight
            // across cell batches; only their per-cell containment query repeats.
            self.earlier = self.part > 0 && !cols.is_empty() && !rows.is_empty() && {
                preflight();
                setup.index.as_ref().is_some_and(|ix| {
                    ix.any_candidate(extent, |j| j < self.part && setup.boxes.get(j).is_some_and(|b| b.intersects(extent)))
                })
            };
            self.window = Some((cols, rows));
            return Ok(false);
        }
        let Some((cols, rows)) = &self.window else { return Ok(false) };
        let part = self.part;
        let in_part = |index: usize, point: Coord| {
            setup.boxes.get(index).is_some_and(|b| b.contains(point))
                && parts.get(index).is_some_and(|rings| rustgis_data::geometry::polygon_contains(rings, point))
        };
        let earlier = setup.index.as_ref().filter(|_| self.earlier);
        for _ in 0..self.cells {
            if cols.is_empty() || self.at.1 >= rows.end {
                self.part += 1;
                self.window = None;
                self.earlier = false;
                return Ok(false);
            }
            let (col, row) = self.at;
            self.at.0 += 1;
            if self.at.0 >= cols.end {
                self.at = (cols.start, self.at.1 + 1);
            }
            let (transform, (x, y)) = grid;
            let world = transform.to_world(f64::from(x) + f64::from(col) + 0.5, f64::from(y) + f64::from(row) + 0.5);
            let Some(point) = setup.zone.zone(r, world) else { continue };
            if !in_part(part, point)
                || earlier
                    .is_some_and(|ix| ix.any_candidate(&Extent::new(point.x, point.y, point.x, point.y), |j| j < part && in_part(j, point)))
            {
                continue;
            }
            if let Some((values, changed)) = zone_sample(r, &self.bands, rounded, col, row)? {
                for (sum, value) in self.sums.iter_mut().zip(values) {
                    *sum += value;
                }
                self.count += 1;
                self.rounded += changed;
            }
        }
        Ok(false)
    }

    /// Takes completed totals; an interrupted piece cannot be mistaken for an answer.
    pub fn finish(self) -> Result<(Vec<f64>, usize, u64), String> {
        if self.part < self.parts {
            return Err("the zone piece has not finished".into());
        }
        Ok((self.sums, self.count, self.rounded))
    }
}

fn zone_sample(
    r: &Raster,
    bands: &[usize],
    rounded: &(impl Fn(usize, usize) -> bool + Sync),
    col: u32,
    row: u32,
) -> Result<Option<(Vec<f64>, u64)>, String> {
    let index = row as usize * r.width as usize + col as usize;
    let mut values = Vec::with_capacity(bands.len());
    let mut changed = 0u64;
    let mut masked = false;
    for &band in bands {
        let flag = rounded(band, index);
        match r.value(band, i64::from(col), i64::from(row)) {
            Some(value) => values.push(f64::from(value)),
            None if !flag => return Ok(None),
            None => masked = true,
        }
        changed += u64::from(flag);
    }
    if masked {
        return Err("the zone has a sample outside f32 range or masked by rounding onto no-data; its mean cannot be read".into());
    }
    Ok(Some((values, changed)))
}

/// The system a zone's rings are in, and how a raster's cells and the zone meet there: in
/// longitude/latitude through the raster's transformer, or in a layer's own system
/// ([`crate::tools::ToGrid`] both ways). A cell's centre goes into the zone's system as a point
/// ([`crate::tools::ToGrid::place`]): a cell centre the zone's system can't hold is outside the
/// zone, so it isn't counted. The zone's extent goes onto the raster's grid as a polygon's vertices do
/// ([`crate::tools::ToGrid::vertex`]), Web Mercator taking a latitude past 85.05° as 85.05°, as
/// it takes a place in longitude/latitude, so a zone reaching past it is still read within its
/// window.
pub(crate) enum ZoneIn {
    LonLat,
    Own { to_zone: Box<crate::tools::ToGrid>, to_grid: Box<crate::tools::ToGrid> },
}

impl ZoneIn {
    pub(crate) fn new(r: &Raster, from: Crs) -> Result<Self, String> {
        Ok(if from == Crs::LonLat {
            Self::LonLat
        } else {
            Self::Own {
                to_zone: Box::new(crate::tools::ToGrid::new(r.crs, from)?),
                to_grid: Box::new(crate::tools::ToGrid::new(from, r.crs)?),
            }
        })
    }

    /// Whether the zone's box `e` holds a pole its system holds, in a system other than the
    /// raster's: the outline bounds nothing there (on a Web Mercator raster it lands south of the
    /// cells near the pole), so the whole raster is read.
    pub(crate) fn holds_a_pole(&self, e: &Extent) -> bool {
        matches!(self, Self::Own { to_zone, .. } if to_zone.poles().iter().any(|p| e.contains(*p)))
    }

    /// The columns and rows of `r` whose cell centres can fall in the zone's box `e`: the whole
    /// raster when the box holds a pole ([`ZoneIn::holds_a_pole`]), else [`zone_window`], with its
    /// interior samples for a zone in a system of its own.
    pub(crate) fn window(&self, r: &Raster, e: &Extent) -> (Range<u32>, Range<u32>) {
        self.window_on(r, &r.transform, (r.width, r.height), e)
    }

    fn window_cursor(&self, gt: &GeoTransform, size: (u32, u32), e: &Extent) -> WindowProjection {
        WindowProjection::new(*gt, size, *e, matches!(self, Self::Own { .. }), self.holds_a_pole(e))
    }

    /// [`ZoneIn::window`] on a grid of `r`'s system placed by `gt`, `size` columns and rows: the
    /// whole grid of a file `r` is an overview of.
    pub(crate) fn window_on(&self, r: &Raster, gt: &GeoTransform, size: (u32, u32), e: &Extent) -> (Range<u32>, Range<u32>) {
        match self {
            _ if self.holds_a_pole(e) => (0..size.0, 0..size.1),
            Self::Own { .. } => zone_window(gt, size, e, true, |c| self.grid(r, c)),
            Self::LonLat => zone_window(gt, size, e, false, |c| self.grid(r, c)),
        }
    }

    /// A place in the raster's system in the zone's.
    pub(crate) fn zone(&self, r: &Raster, w: Coord) -> Option<Coord> {
        match self {
            Self::LonLat => r.transformer().to_lonlat(w),
            Self::Own { to_zone, .. } => to_zone.place(w),
        }
    }

    /// A place in the zone's system in the raster's.
    pub(crate) fn grid(&self, r: &Raster, c: Coord) -> Option<Coord> {
        match self {
            Self::LonLat => r.transformer().from_lonlat(c),
            Self::Own { to_grid, .. } => to_grid.vertex(c),
        }
    }
}

/// `polygons` in `from` (longitude/latitude, or the system their layer holds its coordinates in,
/// converted into the raster's by the direct operation between two datums; none of it when that is
/// the raster's own) placed on a grid of `r`'s system by `gt`, `size` columns and rows: `r`'s own,
/// or the whole grid of a file `r` is a part of. Their window is known before their mask is made.
/// `None` when none reaches the grid; the indices of the rejected parts go to `failed_parts`.
pub fn place_polygons(
    r: &Raster,
    (gt, size): (&GeoTransform, (u32, u32)),
    from: Crs,
    polygons: &[Vec<Vec<Coord>>],
    failed_parts: &mut Vec<usize>,
) -> Result<Option<Placed>, String> {
    let own = if from == Crs::LonLat { None } else { Some(crate::tools::ToGrid::new(from, r.crs)?) };
    let to = own.as_ref().map_or_else(|| ToWorld::LonLat(r.transformer()), ToWorld::Own);
    Ok(Placed::new(to, gt, size, polygons, failed_parts)?)
}

/// [`zonal_means`] over a zone's `parts` (each its rings), `each_rows(n)` asked as the raster's
/// rows go by, `n` at a time (each row once per part, all of them): an error stops it.
///
/// A cell counts when its centre, in the zone's system (`zone`), lies in a part (inside its outer
/// ring and in none of its holes), once however many parts hold it. Each part's cells are tested in
/// its window ([`zone_window`]), not every cell of the raster, in the same row-major order, so for
/// one part the sums are those of testing them all.
fn means_under(
    r: &Raster,
    zone: &ZoneIn,
    bands: &[usize],
    parts: &[&[Vec<Coord>]],
    each_rows: impl FnMut(usize) -> Result<(), crate::control::Cancelled>,
) -> Result<Option<(Vec<f64>, usize)>, crate::control::Cancelled> {
    let (sums, n) = sums_under(r, zone, bands, parts, each_rows)?;
    Ok((n > 0).then(|| (sums.into_iter().map(|s| s / n as f64).collect(), n)))
}

fn sums_under(
    r: &Raster,
    zone: &ZoneIn,
    bands: &[usize],
    parts: &[&[Vec<Coord>]],
    each_rows: impl FnMut(usize) -> Result<(), crate::control::Cancelled>,
) -> Result<(Vec<f64>, usize), crate::control::Cancelled> {
    let (sums, count, _) = sums_under_rows(
        r,
        zone,
        bands,
        parts,
        (0..r.height, None),
        |col, row| {
            let values: Option<Vec<f64>> = bands.iter().map(|b| r.value(*b, i64::from(col), i64::from(row)).map(f64::from)).collect();
            Ok(values.map(|v| (v, 0)))
        },
        each_rows,
    )?;
    Ok((sums, count))
}

fn sums_under_rows<E: From<crate::control::Cancelled>>(
    r: &Raster,
    zone: &ZoneIn,
    bands: &[usize],
    parts: &[&[Vec<Coord>]],
    slice: (Range<u32>, Option<(&GeoTransform, (u32, u32))>),
    mut sample: impl FnMut(u32, u32) -> Result<Option<(Vec<f64>, u64)>, E>,
    mut each_rows: impl FnMut(usize) -> Result<(), E>,
) -> Result<(Vec<f64>, usize, u64), E> {
    let (slice, grid) = slice;
    let boxes: Vec<Extent> = parts
        .iter()
        .map(|rings| {
            rings.iter().flatten().fold(Extent::EMPTY, |mut e, c| {
                e.expand(*c);
                e
            })
        })
        .collect();
    let in_part = |k: usize, ll: Coord| boxes[k].contains(ll) && rustgis_data::geometry::polygon_contains(parts[k], ll);
    // The earlier parts a cell of a part may also lie in are found by their boxes: a part whose box
    // meets no earlier one's tests none of them.
    let index = (parts.len() > 1).then(|| crate::tools::ExtentIndex::new(boxes.iter().copied()));
    let mut sums = vec![0.0; bands.len()];
    let mut n = 0usize;
    let mut rounded = 0u64;
    for (k, e) in boxes.iter().enumerate() {
        let earlier = index.as_ref().filter(|ix| ix.any_candidate(e, |j| j < k && boxes[j].intersects(e)));
        let (cols, rows) = zone.window(r, e);
        let start = rows.start.max(slice.start);
        let rows = start..rows.end.min(slice.end).max(start);
        each_rows((r.height - (rows.end - rows.start)) as usize)?;
        for row in rows {
            each_rows(1)?;
            for col in cols.clone() {
                let (transform, (x, y)) = grid.unwrap_or((&r.transform, (0, 0)));
                let w = transform.to_world(f64::from(x) + f64::from(col) + 0.5, f64::from(y) + f64::from(row) + 0.5);
                let Some(ll) = zone.zone(r, w) else { continue };
                // Counted for the first part that holds it, so parts that overlap count it once.
                if !in_part(k, ll)
                    || earlier.is_some_and(|ix| ix.any_candidate(&Extent::new(ll.x, ll.y, ll.x, ll.y), |j| j < k && in_part(j, ll)))
                {
                    continue;
                }
                if let Some((v, changed)) = sample(col, row)? {
                    rounded += changed;
                    sums.iter_mut().zip(&v).for_each(|(s, x)| *s += x);
                    n += 1;
                }
            }
        }
    }
    Ok((sums, n, rounded))
}

type WindowStretch = (f64, (f64, f64), f64, (f64, f64), u32);

/// Resumable conservative projection of a zone's extent onto a raster grid.
/// Created and advanced by [`ZonalSetup`]; retains only a depth-bounded subdivision stack.
pub struct WindowProjection {
    transform: GeoTransform,
    size: (u32, u32),
    extent: Extent,
    sides: [(Coord, Coord); 4],
    side: usize,
    sample: u32,
    last: Option<(f64, (f64, f64))>,
    stretches: Vec<WindowStretch>,
    bounds: (f64, f64, f64, f64),
    phase: WindowPhase,
    interior: bool,
    inside: u32,
    result: Option<(Range<u32>, Range<u32>)>,
}
enum WindowPhase {
    Samples,
    Refine,
    Interior,
}
impl WindowProjection {
    fn new(transform: GeoTransform, size: (u32, u32), extent: Extent, interior: bool, whole: bool) -> Self {
        let result = if whole {
            Some((0..size.0, 0..size.1))
        } else if extent.is_empty() {
            Some((0..0, 0..0))
        } else {
            None
        };
        Self {
            transform,
            size,
            extent,
            interior,
            result,
            sides: [
                (Coord::new(extent.min_x, extent.min_y), Coord::new(extent.max_x, extent.min_y)),
                (Coord::new(extent.max_x, extent.min_y), Coord::new(extent.max_x, extent.max_y)),
                (Coord::new(extent.max_x, extent.max_y), Coord::new(extent.min_x, extent.max_y)),
                (Coord::new(extent.min_x, extent.max_y), Coord::new(extent.min_x, extent.min_y)),
            ],
            side: 0,
            sample: 0,
            last: None,
            stretches: Vec::new(),
            bounds: (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY),
            phase: WindowPhase::Samples,
            inside: 0,
        }
    }
    fn at(&self, t: f64) -> Option<Coord> {
        let (a, b) = self.sides.get(self.side)?;
        Some(Coord::new(a.x + t * (b.x - a.x), a.y + t * (b.y - a.y)))
    }
    fn whole(&mut self) {
        self.result = Some((0..self.size.0, 0..self.size.1));
    }
    fn finish(&mut self) {
        let clamp = |v: f64, n: u32| v.clamp(0., f64::from(n)) as u32;
        let (c0, r0, c1, r1) = self.bounds;
        self.result = Some((clamp(c0, self.size.0)..clamp(c1, self.size.0), clamp(r0, self.size.1)..clamp(r1, self.size.1)));
    }
    // At most 32 projection calls, including adaptive subdivisions and interior samples.
    fn step(&mut self, to_grid: impl Fn(Coord) -> Option<Coord>) -> Option<(Range<u32>, Range<u32>)> {
        let transform = self.transform;
        let place = |c: Coord| {
            let (col, row) = transform.to_pixel(to_grid(c)?);
            (col.is_finite() && row.is_finite()).then_some((col, row))
        };
        for _ in 0..32 {
            if self.result.is_some() {
                return self.result.clone();
            }
            match self.phase {
                WindowPhase::Samples => {
                    let t = f64::from(self.sample) / 64.;
                    let Some(p) = self.at(t).and_then(place) else {
                        self.whole();
                        continue;
                    };
                    if let Some((t0, p0)) = self.last {
                        self.stretches.push((t0, p0, t, p, 0));
                    }
                    self.last = Some((t, p));
                    self.sample += 1;
                    if self.sample > 64 {
                        self.phase = WindowPhase::Refine;
                    }
                }
                WindowPhase::Refine => {
                    let Some((t0, p0, t1, p1, depth)) = self.stretches.pop() else {
                        self.side += 1;
                        self.sample = 0;
                        self.last = None;
                        if self.side < 4 {
                            self.phase = WindowPhase::Samples;
                        } else {
                            let (c0, r0, c1, r1) = self.bounds;
                            self.bounds = (c0.floor() - 2., r0.floor() - 2., c1.ceil() + 2., r1.ceil() + 2.);
                            if self.interior {
                                self.phase = WindowPhase::Interior;
                            } else {
                                self.finish();
                            }
                        }
                        continue;
                    };
                    for (col, row) in [p0, p1] {
                        let (c0, r0, c1, r1) = self.bounds;
                        self.bounds = (c0.min(col), r0.min(row), c1.max(col), r1.max(row));
                    }
                    let len = (p1.0 - p0.0).hypot(p1.1 - p0.1);
                    let far = p0.0.max(p1.0) + len < 0.
                        || p0.0.min(p1.0) - len > f64::from(self.size.0)
                        || p0.1.max(p1.1) + len < 0.
                        || p0.1.min(p1.1) - len > f64::from(self.size.1);
                    if len <= 1. || depth >= 40 || far {
                        continue;
                    }
                    let tm = (t0 + t1) / 2.;
                    let Some(pm) = self.at(tm).and_then(place) else {
                        self.whole();
                        continue;
                    };
                    self.stretches.push((t0, p0, tm, pm, depth + 1));
                    self.stretches.push((tm, pm, t1, p1, depth + 1));
                }
                WindowPhase::Interior => {
                    if self.inside >= 225 {
                        self.finish();
                        continue;
                    }
                    let (i, j) = (self.inside / 15 + 1, self.inside % 15 + 1);
                    let (u, v) = (f64::from(i) / 16., f64::from(j) / 16.);
                    let e = &self.extent;
                    let Some((col, row)) = place(Coord::new(e.min_x + u * (e.max_x - e.min_x), e.min_y + v * (e.max_y - e.min_y))) else {
                        self.whole();
                        continue;
                    };
                    let (c0, r0, c1, r1) = self.bounds;
                    if !(c0..=c1).contains(&col) || !(r0..=r1).contains(&row) {
                        self.whole();
                    }
                    self.inside += 1;
                }
            }
        }
        self.result.clone()
    }
}

/// The columns and rows of `r` whose cell centres can fall in the extent `e`, in the zone's system
/// (`to_grid` places it in the raster's): its outline placed on the raster's grid, with two cells
/// to spare. Each side is sampled, and each stretch between samples near the raster is halved until
/// its ends are at most a cell apart, so a side that curves on the grid (a parallel on a polar
/// raster) bows only a fraction of a cell between them, whatever the zone's size. A stretch whose
/// ends are farther from the raster than the distance between them isn't halved: that takes the
/// side not to fold back within one stretch (a sixty-fourth of the side at first), which a
/// projection's smooth image of a parallel or meridian doesn't. The whole raster when a point can't
/// be placed; none when `e` is empty.
///
/// With `interior` (a zone held in a system other than longitude/latitude), places inside `e` are
/// placed too, a sixteenth of it apart: when one can't be, or lands outside the outline's window,
/// the zone's box holds a place the raster's grid can't take in one piece, and the whole raster is
/// read. (A box holding a pole, whose outline lands south of a Web Mercator raster's cells near
/// it, is read whole before this: `means_under`.)
fn zone_window(
    gt: &GeoTransform,
    (width, height): (u32, u32),
    e: &Extent,
    interior: bool,
    to_grid: impl Fn(Coord) -> Option<Coord>,
) -> (Range<u32>, Range<u32>) {
    let mut cursor = WindowProjection::new(*gt, (width, height), *e, interior, false);
    // Synchronous callers finish one extent here; source planning and browser reduction
    // advance the same cursor between cancellation checks and host turns instead.
    loop {
        if let Some(window) = cursor.step(&to_grid) {
            return window;
        }
    }
}

/// Each class's mean of `bands` over the pixels under its training polygons (lon/lat rings, each
/// with its class), and how many pixels: the classes in the order first met, one with no pixel
/// under its polygons left out. Each polygon's rows count toward the run's progress, and a
/// cancelled run stops (#1291).
pub fn class_means(r: &Raster, bands: &[usize], polygons: &[(String, Vec<Vec<Coord>>)]) -> Result<Vec<(String, Vec<f64>, usize)>, String> {
    class_means_in(r, Crs::LonLat, bands, polygons)
}

/// [`class_means`] of training polygons whose rings are in `from`: longitude/latitude, or the
/// system their layer holds its coordinates in, a cell's centre tested there ([`ZoneIn`]: none of
/// it converted when that is the raster's own).
pub fn class_means_in(
    r: &Raster,
    from: Crs,
    bands: &[usize],
    polygons: &[(String, Vec<Vec<Coord>>)],
) -> Result<Vec<(String, Vec<f64>, usize)>, String> {
    let mut means = ClassMeans::new(r, from, bands, polygons)?;
    crate::control::begin(polygons.len().saturating_mul(r.height as usize));
    means.add(r, (0, 0), &r.transform)?;
    Ok(means.means())
}

/// [`class_means_in`] made a part of a raster at a time (#2865): each training polygon's pixels
/// summed as the whole raster's are, row by row over its window then column by column, its cells'
/// centres placed on the whole grid, so its mean, and the class's, are the whole raster's to the
/// last bit, however the raster is cut into rows of parts. Give it the parts in the order of their
/// rows, each holding whole rows of all the columns of [`ClassMeans::window`].
pub struct ClassMeans<'a> {
    zone: ZoneIn,
    bands: &'a [usize],
    polygons: &'a [(String, Vec<Vec<Coord>>)],
    /// Each polygon's box in the zone's system, and the columns and rows of the whole grid its
    /// cells' centres can fall in.
    boxes: Vec<Extent>,
    windows: Vec<(Range<u32>, Range<u32>)>,
    /// Each polygon's sums of `bands` over its pixels so far, and how many.
    sums: Vec<(Vec<f64>, usize)>,
    /// What the sums hold, counted in what RustGIS holds while they live, so the reads they're
    /// made from plan for them.
    _held: rustgis_data::memory::Holding,
}

impl<'a> ClassMeans<'a> {
    /// The means of `polygons` (their rings in `from`) on `r`, the whole raster.
    pub fn new(r: &Raster, from: Crs, bands: &'a [usize], polygons: &'a [(String, Vec<Vec<Coord>>)]) -> Result<ClassMeans<'a>, String> {
        ClassMeans::on_grid(r, &r.transform, (r.width, r.height), from, bands, polygons)
    }

    /// The means of `polygons` on the whole grid of a file placed by `grid`, `size` columns and
    /// rows, of which `r` is an overview (or the whole raster): each polygon's window found on
    /// that grid, as on the whole raster. Cancel is looked at between polygons. The sums of the
    /// polygons whose window holds a cell are planned before they are set aside, and refused
    /// past what the computer can give now, with a way out.
    pub fn on_grid(
        r: &Raster,
        grid: &GeoTransform,
        size: (u32, u32),
        from: Crs,
        bands: &'a [usize],
        polygons: &'a [(String, Vec<Vec<Coord>>)],
    ) -> Result<ClassMeans<'a>, String> {
        let zone = ZoneIn::new(r, from)?;
        let boxes = Self::boxes(polygons)?;
        let windows = boxes
            .iter()
            .map(|e| {
                crate::control::check()?;
                Ok(zone.window_on(r, grid, size, e))
            })
            .collect::<Result<Vec<_>, String>>()?;
        // A polygon with no cell under its box sums nothing: only the others are set aside, each
        // with its sums and, as they are made into the classes' means, its mean.
        let under = windows.iter().filter(|(cols, rows)| !cols.is_empty() && !rows.is_empty()).count();
        let per = (bands.len() as u64).saturating_mul(16).saturating_add(64);
        let floor = ((256u64 << 20) / per.max(1)) as usize;
        if under > rustgis_data::memory::planned(floor, usize::MAX, per) {
            return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                "its {under} training polygons over {} bands need {} MB for their sums and means, more than this computer can give now: use fewer training polygons or bands",
                bands.len(),
                (under as u64).saturating_mul(per) >> 20
            )));
        }
        let sums = windows
            .iter()
            .map(|(cols, rows)| (if cols.is_empty() || rows.is_empty() { Vec::new() } else { vec![0.0; bands.len()] }, 0))
            .collect();
        let _held = rustgis_data::memory::Holding::of((under as u64).saturating_mul(per));
        Ok(ClassMeans { zone, bands, polygons, boxes, windows, sums, _held })
    }

    /// Each polygon's box: the extent of its rings' places.
    fn boxes(polygons: &[(String, Vec<Vec<Coord>>)]) -> Result<Vec<Extent>, String> {
        polygons
            .iter()
            .map(|(_, rings)| {
                crate::control::check()?;
                Ok(rings.iter().flatten().fold(Extent::EMPTY, |mut e, c| {
                    e.expand(*c);
                    e
                }))
            })
            .collect()
    }

    /// The columns and rows of the whole grid every polygon's window covers together.
    pub fn window(&self) -> (Range<u32>, Range<u32>) {
        let cover = |a: Option<Range<u32>>, b: &Range<u32>| match a {
            None => Some(b.clone()),
            Some(a) => Some(a.start.min(b.start)..a.end.max(b.end)),
        };
        // A polygon with no cell under it (beside the raster: its columns or its rows none) adds
        // nothing, not the side it does have.
        let held = self.windows.iter().filter(|(wc, wr)| !wc.is_empty() && !wr.is_empty());
        let (cols, rows) = held.fold((None, None), |(c, r), (wc, wr)| (cover(c, wc), cover(r, wr)));
        (cols.unwrap_or(0..0), rows.unwrap_or(0..0))
    }

    /// Adds the pixels of `part`, a part of the whole grid placed by `grid` whose first column and
    /// row on it are `at`, holding whole rows of the columns of [`ClassMeans::window`]: each
    /// polygon's, over the rows of its window the part holds. Each row counts toward the run's
    /// progress, and a cancelled run stops.
    pub fn add(&mut self, part: &Raster, at: (u32, u32), grid: &GeoTransform) -> Result<(), crate::control::Cancelled> {
        let (r0, r1) = (at.1, at.1.saturating_add(part.height));
        for (k, (rings, e)) in self.polygons.iter().map(|(_, rings)| rings.as_slice()).zip(&self.boxes).enumerate() {
            let (Some((cols, rows)), Some(sums)) = (self.windows.get(k), self.sums.get_mut(k)) else { continue };
            let rows = rows.start.max(r0)..rows.end.min(r1);
            crate::control::check()?;
            crate::control::advance((r1 - r0) as usize - rows.len());
            for row in rows {
                crate::control::check()?;
                crate::control::advance(1);
                for col in cols.clone() {
                    let w = grid.to_world(f64::from(col) + 0.5, f64::from(row) + 0.5);
                    let Some(ll) = self.zone.zone(part, w) else { continue };
                    if !(e.contains(ll) && rustgis_data::geometry::polygon_contains(rings, ll)) {
                        continue;
                    }
                    let (c, rr) = (i64::from(col) - i64::from(at.0), i64::from(row) - i64::from(at.1));
                    let vals: Option<Vec<f64>> = self.bands.iter().map(|b| part.value(*b, c, rr).map(f64::from)).collect();
                    if let Some(v) = vals {
                        sums.0.iter_mut().zip(&v).for_each(|(s, x)| *s += x);
                        sums.1 += 1;
                    }
                }
            }
        }
        Ok(())
    }

    /// Each class's mean and pixels, in the order its first polygon with pixels comes, a class
    /// with none left out, as [`class_means_in`] gives them.
    pub fn means(self) -> Vec<(String, Vec<f64>, usize)> {
        let mut classes: Vec<(String, Vec<f64>, usize)> = Vec::new();
        for ((key, _), (s, n)) in self.polygons.iter().zip(self.sums) {
            if n == 0 {
                continue;
            }
            let m: Vec<f64> = s.into_iter().map(|s| s / n as f64).collect();
            match classes.iter_mut().find(|c| c.0 == *key) {
                Some(c) => {
                    let total = c.2 + n;
                    c.1 = c.1.iter().zip(&m).map(|(a, b)| (a * c.2 as f64 + b * n as f64) / total as f64).collect();
                    c.2 = total;
                }
                None => classes.push((key.clone(), m, n)),
            }
        }
        classes
    }
}

/// `bands` bands of `images` laid onto a north-up grid in `crs` of `cols` × `rows` cells of `cell`
/// (in its units) from `extent`'s north-west corner: a cell takes the first image's value under
/// its centre, or with `mean` the mean of all of theirs; no-data where none has one. A cell an image's
/// alpha draws see-through gives its colour and alpha bands none while another image has one. Rows go on
/// several threads and count toward the run's progress, and a cancelled run stops (#1291).
pub fn mosaic(
    images: &[&Raster],
    extent: &Extent,
    cell: f64,
    (cols, rows): (usize, usize),
    bands: usize,
    mean: bool,
    crs: Crs,
) -> Result<Vec<Vec<f32>>, String> {
    let mut out = (0..bands).map(|_| new_band(cols, rows, NODATA)).collect::<Result<Vec<_>, _>>()?;
    if cols == 0 {
        return Ok(out);
    }
    // A cell of a projected grid is found in an image in the same system by its coordinates, and
    // in any other through longitude/latitude.
    let to = if crs == Crs::LonLat { None } else { Some(crs.transformer()?) };
    let own = |r: &Raster, c: Coord| {
        let (cc, rr) = r.transform.to_pixel(c);
        let (cc, rr) = (r.wrap_col(cc).floor(), rr.floor());
        (cc >= 0.0 && rr >= 0.0 && cc < f64::from(r.width) && rr < f64::from(r.height)).then_some((cc as i64, rr as i64))
    };
    // Each image's alpha and colour bands, and its cells they are see-through in.
    let hidden: Vec<_> = images
        .iter()
        .map(|r| r.color.alpha(r.band_count()).and_then(|(alpha, colour)| Some((r.see_through_cells(colour.start)?, alpha, colour))))
        .collect();
    let shows = |image: usize, band: usize, i: usize| {
        !hidden
            .get(image)
            .and_then(Option::as_ref)
            .is_some_and(|(hides, alpha, colour)| (band == *alpha || colour.contains(&band)) && hides(i))
    };
    // Each row as a slice of every band, for one thread to fill.
    let mut by_band: Vec<_> = out.iter_mut().map(|b| b.chunks_mut(cols)).collect();
    let lines: Vec<Vec<&mut [f32]>> = (0..rows).map(|_| by_band.iter_mut().filter_map(Iterator::next).collect()).collect();
    // A cell is placed in each image (some ten units) and read in each band.
    let work = cols.saturating_mul(rows).saturating_mul(images.len().max(1)).saturating_mul(10 + bands);
    let threads = crate::parallel::threads_for_rows(rows, work, 0);
    crate::control::begin(rows);
    crate::parallel::for_each_row(
        lines.into_iter(),
        threads,
        || Vec::with_capacity(images.len()),
        |at: &mut Vec<Option<(i64, i64)>>, row, mut line: Vec<&mut [f32]>| {
            for col in 0..cols {
                let c = Coord::new(extent.min_x + (col as f64 + 0.5) * cell, extent.max_y - (row as f64 + 0.5) * cell);
                // The cell's longitude/latitude, worked out only for an image in another system.
                let mut lonlat: Option<Option<Coord>> = None;
                // Where the cell falls in each image, once for all bands.
                at.clear();
                for r in images {
                    at.push(match &to {
                        Some(_) if r.crs == crs => own(r, c),
                        Some(t) => (*lonlat.get_or_insert_with(|| t.to_lonlat(c))).and_then(|ll| r.pixel_at(ll)),
                        None => r.pixel_at(c),
                    });
                }
                for (bi, band) in line.iter_mut().enumerate() {
                    let vals = images.iter().zip(at.iter()).enumerate().filter_map(|(k, (r, a))| {
                        let (cc, rr) = (*a)?;
                        r.value(bi, cc, rr).filter(|_| shows(k, bi, rr as usize * r.width as usize + cc as usize))
                    });
                    let v = if mean {
                        let (sum, k) = vals.fold((0.0f64, 0usize), |(s, k), v| (s + v as f64, k + 1));
                        (k > 0).then_some((sum / k as f64) as f32)
                    } else {
                        vals.into_iter().next()
                    };
                    // See-through in every image it lies in: as the first of them has it, alpha and all.
                    let v = v.or_else(|| images.iter().zip(at.iter()).find_map(|(r, a)| a.and_then(|(cc, rr)| r.value(bi, cc, rr))));
                    if let (Some(v), Some(slot)) = (v, band.get_mut(col)) {
                        *slot = v;
                    }
                }
            }
        },
    )?;
    Ok(out)
}

/// Which value [`mosaic_aligned`] gives a cell that several images have a value for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Overlap {
    Last,
    Mean,
    Min,
    Max,
}

/// What [`mosaic_aligned`] has read of the images for a cell.
#[derive(Clone, Copy, Default)]
struct Settling {
    value: f64,
    /// What a sum's rounding left out of `value` (Neumaier's summation).
    rest: f64,
    /// The values taken: none leaves the cell without one.
    taken: u32,
}

impl Settling {
    fn take(&mut self, v: f32, overlap: Overlap) {
        let v = f64::from(v);
        self.value = match overlap {
            _ if self.taken == 0 => v,
            Overlap::Last => v,
            Overlap::Mean => {
                let sum = self.value + v;
                self.rest += if self.value.abs() >= v.abs() { (self.value - sum) + v } else { (v - sum) + self.value };
                sum
            }
            Overlap::Min => self.value.min(v),
            Overlap::Max => self.value.max(v),
        };
        self.taken = self.taken.saturating_add(1);
    }

    /// The cell's value, if any image has one.
    fn settled(self, overlap: Overlap) -> Option<f64> {
        match (self.taken, overlap) {
            (0, _) => None,
            (n, Overlap::Mean) => Some((self.value + self.rest) / f64::from(n)),
            _ => Some(self.value),
        }
    }
}

/// The cells [`mosaic_aligned`] makes at a time, about 1.5 MB of scratch a thread.
const ALIGNED_PIECE: usize = 1 << 16;

/// What [`mosaic_aligned`] makes.
#[derive(Clone, Debug, PartialEq)]
pub struct Aligned {
    pub bands: Vec<Vec<f32>>,
    /// How many values were rounded, for images of a whole-number type.
    pub rounded: usize,
}

/// The cells [`map_pieces`] and [`fill_missing`] take at a time.
const PIECE_CELLS: usize = 1 << 20;

/// How many pieces [`map_pieces`] makes of `cells` cells, for its caller to start the count of.
pub fn pieces(cells: usize) -> usize {
    cells.div_ceil(PIECE_CELLS)
}

/// `f` of each run of up to a million of `cells` cells, in their order, on several threads when there
/// are enough; a cancelled run stops between them. Each counts toward the run's progress, which the
/// caller starts ([`pieces`]), as it may map several bands.
pub fn map_pieces<R: Send>(cells: usize, f: impl Fn(Range<usize>) -> R + Sync) -> Result<Vec<R>, String> {
    let pieces: Vec<usize> = (0..pieces(cells)).collect();
    let threads = crate::parallel::threads_for_rows(pieces.len(), cells, 0);
    crate::parallel::try_map_shared_on(
        &pieces,
        threads,
        || (),
        |_, _, k| {
            let from = k * PIECE_CELLS;
            Ok::<_, String>(f(from..(from + PIECE_CELLS).min(cells)))
        },
    )
}

/// Gives the cells of `bands` without a value (NaN) `fill`. Returns how many others equal it. On
/// several threads, stopping when cancelled.
pub fn fill_missing(bands: &mut [Vec<f32>], fill: f32) -> Result<usize, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let equal = AtomicUsize::new(0);
    crate::control::begin(bands.iter().map(|b| pieces(b.len())).sum());
    for band in bands {
        let threads = crate::parallel::threads_for_rows(pieces(band.len()), band.len(), 0);
        crate::parallel::for_each_row(
            band.chunks_mut(PIECE_CELLS),
            threads,
            || (),
            |_, _, piece| {
                let mut same = 0;
                for v in piece {
                    if v.is_nan() {
                        *v = fill;
                    } else {
                        same += usize::from(*v == fill);
                    }
                }
                equal.fetch_add(same, Ordering::Relaxed);
            },
        )?;
    }
    Ok(equal.into_inner())
}

/// The value an image of three colour bands has for `band` of a mosaic of `bands` when that is the
/// alpha band of other images in it: opaque, wherever one of its colours has a value.
pub fn opaque_beside(r: &Raster, band: usize, bands: usize) -> Option<f32> {
    let lacks = bands == 4 && band == 3 && r.band_count() == 3 && matches!(r.color, ColorHint::Rgb { alpha: false });
    lacks.then(|| rustgis_data::raster::alpha_max(&r.data_type))
}

/// Whether any band of `r` has a value in cell `i` (row by row).
pub fn has_value(r: &Raster, i: usize) -> bool {
    r.bands.iter().any(|b| b.data.get(i).is_some_and(|v| r.is_valid(*v)))
}

/// `bands` bands of `images`, each lying whole cells (columns, rows) from the corner of a grid of
/// `cols` × `rows`: a cell takes the value `overlap` picks of the images with one there, each band
/// by itself, or NaN where none has one. A cell an image's alpha draws see-through has none in
/// its colour and alpha bands, and a three-band colour image among ones with alpha is opaque
/// ([`opaque_beside`]). The images are of one pixel type; a whole-number one gets whole numbers,
/// halves rounded away from zero (a resampled image of such a type may hold decimals).
///
/// Pieces go on several threads and count toward the run's progress, and a cancelled run stops.
pub fn mosaic_aligned(
    images: &[(&Raster, (usize, usize))],
    (cols, rows): (usize, usize),
    bands: usize,
    overlap: Overlap,
) -> Result<Aligned, String> {
    use std::sync::atomic::{AtomicUsize, Ordering};
    let mut out = (0..bands).map(|_| new_band(cols, rows, f32::NAN)).collect::<Result<Vec<_>, _>>()?;
    let whole = images.first().is_some_and(|(r, _)| rustgis_data::raster::whole_number_type(&r.data_type));
    let cells = cols.saturating_mul(rows);
    let pieces = cells.div_ceil(ALIGNED_PIECE);
    let work = images.iter().map(|(r, _)| r.width as usize * r.height as usize).fold(cells, usize::saturating_add);
    let threads = crate::parallel::threads_for_rows(pieces, work, ALIGNED_PIECE * std::mem::size_of::<Settling>());
    let rounded = AtomicUsize::new(0);
    crate::control::begin(pieces.saturating_mul(bands));
    for (b, band) in out.iter_mut().enumerate() {
        crate::parallel::for_each_row(band.chunks_mut(ALIGNED_PIECE), threads, Vec::new, |scratch: &mut Vec<Settling>, piece, out| {
            let from = piece * ALIGNED_PIECE;
            let to = from + out.len();
            scratch.clear();
            scratch.resize(out.len(), Settling::default());
            // A piece may lie under thousands of images.
            let mut pace = crate::control::Pace::default();
            for (r, (x, y)) in images {
                let opaque = opaque_beside(r, b, bands);
                let source = r.bands.get(b);
                if source.is_none() && opaque.is_none() {
                    continue;
                }
                let (w, h) = (r.width as usize, r.height as usize);
                let hidden = r
                    .color
                    .alpha(r.band_count())
                    .filter(|(alpha, colour)| b == *alpha || colour.contains(&b))
                    .and_then(|(_, colour)| r.see_through_cells(colour.start));
                for row in (from / cols).max(*y)..to.div_ceil(cols).min(y + h) {
                    // The image's cells of this row that lie in the piece, counted along the grid.
                    let left = row * cols + x;
                    let (start, end) = (left.max(from), (left + w).min(to));
                    if start >= end {
                        continue;
                    }
                    // The rest of the piece goes unmade: the run ends as cancelled after it.
                    if pace.stop(end - start) {
                        return;
                    }
                    let at = (row - y) * w + (start - left);
                    let Some(cells) = scratch.get_mut(start - from..end - from) else { continue };
                    if let Some(opaque) = opaque {
                        cells.iter_mut().enumerate().filter(|(k, _)| has_value(r, at + k)).for_each(|(_, cell)| cell.take(opaque, overlap));
                        continue;
                    }
                    let Some(values) = source.and_then(|source| source.data.get(at..at + (end - start))) else { continue };
                    for (k, (v, cell)) in values.iter().zip(cells).enumerate() {
                        if r.is_valid(*v) && !hidden.as_ref().is_some_and(|hidden| hidden(at + k)) {
                            cell.take(*v, overlap);
                        }
                    }
                }
            }
            let mut decimals = 0;
            for (slot, cell) in out.iter_mut().zip(scratch.iter()) {
                if let Some(v) = cell.settled(overlap) {
                    let kept = if whole { v.round() } else { v };
                    decimals += usize::from(kept != v);
                    *slot = kept as f32;
                }
            }
            rounded.fetch_add(decimals, Ordering::Relaxed);
        })?;
    }
    Ok(Aligned { bands: out, rounded: rounded.into_inner() })
}

/// An error encountered while validating or transforming a polygon geometry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolygonTransformError {
    EmptyPolygon,
    InvalidExterior(String),
    InvalidHole { index: usize, reason: String },
}

impl std::fmt::Display for PolygonTransformError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::EmptyPolygon => write!(f, "polygon has no rings"),
            Self::InvalidExterior(r) => write!(f, "exterior ring is invalid: {r}"),
            Self::InvalidHole { index, reason } => write!(f, "hole {index} is invalid: {reason}"),
        }
    }
}

impl std::error::Error for PolygonTransformError {}

#[derive(Clone, Copy)]
struct BandEntry {
    min_x: f64,
    prefix_max_x: f64,
    edge: usize,
}

#[derive(Default)]
struct EdgeBand {
    by_min_x: Vec<BandEntry>,
    /// Non-horizontal edges in this band, sorted by `max_x` descending for ray-casting.
    non_horiz_by_max_x: Vec<usize>,
}

/// Returns `(a, b)` for exterior edge `edge_idx`, borrowing `exterior` directly with no edge copy.
#[inline]
fn ring_edge(exterior: &[Coord], edge_idx: usize) -> Option<(Coord, Coord)> {
    let prev_idx = if edge_idx == 0 { exterior.len().checked_sub(1)? } else { edge_idx - 1 };
    Some((*exterior.get(prev_idx)?, *exterior.get(edge_idx)?))
}

impl EdgeBand {
    fn finish(&mut self, exterior: &[Coord]) {
        self.by_min_x.sort_by(|x, y| x.min_x.total_cmp(&y.min_x));
        let mut running_max = f64::NEG_INFINITY;
        for entry in &mut self.by_min_x {
            if let Some((a, b)) = ring_edge(exterior, entry.edge) {
                running_max = running_max.max(a.x.max(b.x));
            }
            entry.prefix_max_x = running_max;
        }
        self.non_horiz_by_max_x.sort_by(|&x, &y| {
            let mx = ring_edge(exterior, x).map_or(f64::NEG_INFINITY, |(a, b)| a.x.max(b.x));
            let my = ring_edge(exterior, y).map_or(f64::NEG_INFINITY, |(a, b)| a.x.max(b.x));
            my.total_cmp(&mx)
        });
    }

    fn for_each_overlapping_x(&self, exterior: &[Coord], min_x: f64, max_x: f64, mut visit: impl FnMut(Coord, Coord) -> bool) -> bool {
        let upper = self.by_min_x.partition_point(|e| e.min_x <= max_x);
        for entry in self.by_min_x.get(..upper).unwrap_or_default().iter().rev() {
            if entry.prefix_max_x < min_x {
                break;
            }
            if let Some((a, b)) = ring_edge(exterior, entry.edge)
                && a.x.max(b.x) >= min_x
                && !visit(a, b)
            {
                return false;
            }
        }
        true
    }
}

/// Spatial index over one exterior ring's edges, borrowing the ring directly (no edge copies) and
/// built once per polygon that has holes (#2643). Small rings (`<= 32` vertices) scan inline with
/// zero heap allocation.
struct ExteriorIndex<'a> {
    exterior: &'a [Coord],
    bands: Vec<EdgeBand>,
    tall: EdgeBand,
    ext_min_x: f64,
    ext_max_x: f64,
    ext_min_y: f64,
    ext_max_y: f64,
    band_span: f64,
    eps: f64,
}

impl<'a> ExteriorIndex<'a> {
    fn new(exterior: &'a [Coord]) -> Option<Self> {
        let n = exterior.len();
        if n < 3 {
            return None;
        }
        let mut ext_min_x = f64::INFINITY;
        let mut ext_max_x = f64::NEG_INFINITY;
        let mut ext_min_y = f64::INFINITY;
        let mut ext_max_y = f64::NEG_INFINITY;
        let mut scale = 1.0_f64;
        for &c in exterior {
            ext_min_x = ext_min_x.min(c.x);
            ext_max_x = ext_max_x.max(c.x);
            ext_min_y = ext_min_y.min(c.y);
            ext_max_y = ext_max_y.max(c.y);
            scale = scale.max(c.x.abs()).max(c.y.abs());
        }
        let eps = (1e-11_f64).max(scale * 1e-11);
        const DIRECT_SCAN_LIMIT: usize = 32;
        if n <= DIRECT_SCAN_LIMIT {
            return Some(Self {
                exterior,
                bands: Vec::new(),
                tall: EdgeBand::default(),
                ext_min_x,
                ext_max_x,
                ext_min_y,
                ext_max_y,
                band_span: 0.0,
                eps,
            });
        }
        let y_range = ext_max_y - ext_min_y;
        let num_bands = if y_range > 0.0 { (n / 8).clamp(1, 512) } else { 1 };
        let band_span = if num_bands > 1 { y_range / num_bands as f64 } else { 0.0 };
        let mut index = Self {
            exterior,
            bands: (0..num_bands).map(|_| EdgeBand::default()).collect(),
            tall: EdgeBand::default(),
            ext_min_x,
            ext_max_x,
            ext_min_y,
            ext_max_y,
            band_span,
            eps,
        };
        const MAX_BANDS_PER_EDGE: usize = 8;
        for edge_idx in 0..n {
            let Some((a, b)) = ring_edge(exterior, edge_idx) else { continue };
            let min_x = a.x.min(b.x);
            let max_x = a.x.max(b.x);
            let min_y = a.y.min(b.y);
            let max_y = a.y.max(b.y);
            let b0 = index.band_index(min_y - eps);
            let b1 = index.band_index(max_y + eps);
            let non_horiz = a.y != b.y;
            let entry = BandEntry { min_x, prefix_max_x: max_x, edge: edge_idx };
            if b1.saturating_sub(b0) + 1 > MAX_BANDS_PER_EDGE {
                index.tall.by_min_x.push(entry);
                if non_horiz {
                    index.tall.non_horiz_by_max_x.push(edge_idx);
                }
            } else {
                for band_i in b0..=b1 {
                    if let Some(band) = index.bands.get_mut(band_i) {
                        band.by_min_x.push(entry);
                        if non_horiz {
                            band.non_horiz_by_max_x.push(edge_idx);
                        }
                    }
                }
            }
        }
        for band in &mut index.bands {
            band.finish(exterior);
        }
        index.tall.finish(exterior);
        Some(index)
    }

    fn band_index(&self, y: f64) -> usize {
        if self.bands.len() <= 1 || self.band_span <= 0.0 {
            return 0;
        }
        let raw = ((y - self.ext_min_y) / self.band_span).floor();
        if !raw.is_finite() || raw <= 0.0 { 0 } else { (raw as usize).min(self.bands.len() - 1) }
    }

    /// Whether point `p` lies inside the exterior ring or on its boundary (within `eps` so holes
    /// touching the exterior at a vertex or edge are still accepted).
    fn contains_or_on(&self, p: Coord) -> bool {
        let eps = self.eps;
        if p.x < self.ext_min_x - eps || p.x > self.ext_max_x + eps || p.y < self.ext_min_y - eps || p.y > self.ext_max_y + eps {
            return false;
        }
        let check_on = |ea: Coord, eb: Coord| -> bool {
            let (min_y, max_y) = (ea.y.min(eb.y), ea.y.max(eb.y));
            if max_y + eps < p.y || min_y - eps > p.y {
                return true;
            }
            let (dx, dy) = (eb.x - ea.x, eb.y - ea.y);
            let len2 = dx * dx + dy * dy;
            let t = if len2 > 0.0 { ((p.x - ea.x) * dx + (p.y - ea.y) * dy) / len2 } else { 0.0 }.clamp(0.0, 1.0);
            let (px, py) = (ea.x + t * dx, ea.y + t * dy);
            (p.x - px).hypot(p.y - py) > eps
        };
        if self.bands.is_empty() {
            let Some(mut prev) = self.exterior.last().copied() else { return false };
            let mut inside = false;
            for &cur in self.exterior {
                if !check_on(prev, cur) {
                    return true;
                }
                if (cur.y > p.y) != (prev.y > p.y) {
                    let x_cross = prev.x + (p.y - prev.y) * (cur.x - prev.x) / (cur.y - prev.y);
                    if p.x < x_cross {
                        inside = !inside;
                    }
                }
                prev = cur;
            }
            return inside;
        }
        let b = self.band_index(p.y);
        if self.bands.get(b).is_some_and(|band| !band.for_each_overlapping_x(self.exterior, p.x - eps, p.x + eps, check_on)) {
            return true;
        }
        if !self.tall.for_each_overlapping_x(self.exterior, p.x - eps, p.x + eps, check_on) {
            return true;
        }
        // Standard ray-casting parity check; every exterior edge appears in at most one of
        // `bands[b]` or `tall`, so no edge can be double-counted.
        let mut inside = false;
        let mut cast = |band: &EdgeBand| {
            for &edge_idx in &band.non_horiz_by_max_x {
                let Some((ea, eb)) = ring_edge(self.exterior, edge_idx) else { continue };
                if ea.x.max(eb.x) < p.x {
                    break;
                }
                if (eb.y > p.y) != (ea.y > p.y) {
                    let x_cross = ea.x + (p.y - ea.y) * (eb.x - ea.x) / (eb.y - ea.y);
                    if p.x < x_cross {
                        inside = !inside;
                    }
                }
            }
        };
        if let Some(band) = self.bands.get(b) {
            cast(band);
        }
        cast(&self.tall);
        inside
    }

    /// Checks whether segment `(a, b)` lies wholly inside or on the exterior ring (allowing shared
    /// vertices and collinear boundary edges, while rejecting edges that cross a concavity).
    fn segment_inside_exterior(&self, a: Coord, b: Coord) -> bool {
        let eps = self.eps;
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let len2 = dx * dx + dy * dy;
        if len2 <= eps * eps {
            return true;
        }
        let seg_len = len2.sqrt();
        let t_tol = eps / seg_len;
        let (smin_x, smax_x) = (a.x.min(b.x) - eps, a.x.max(b.x) + eps);
        let (smin_y, smax_y) = (a.y.min(b.y) - eps, a.y.max(b.y) + eps);
        let mut splits: Vec<f64> = vec![0.0, 1.0];
        let mut covered: Vec<(f64, f64)> = Vec::new();
        let mut inspect_edge = |ea: Coord, eb: Coord| -> bool {
            let (min_y, max_y) = (ea.y.min(eb.y), ea.y.max(eb.y));
            if max_y < smin_y || min_y > smax_y {
                return true;
            }
            let (ex, ey) = (eb.x - ea.x, eb.y - ea.y);
            let edge_len = ex.hypot(ey);
            let denom = dx * ey - dy * ex;
            // `denom` and `seg_len * edge_len` share area units, so comparing their ratio against
            // a dimensionless sine threshold works consistently at any coordinate scale.
            let scale = seg_len * edge_len;
            let non_parallel = edge_len > eps && denom.abs() > 1e-12 * scale;
            if non_parallel {
                let (rx, ry) = (ea.x - a.x, ea.y - a.y);
                let t = (rx * ey - ry * ex) / denom;
                let u = (rx * dy - ry * dx) / denom;
                let u_tol = eps / edge_len;
                // Strictly crossing an exterior edge means the segment leaves the exterior.
                if t > t_tol && t < 1.0 - t_tol && u > u_tol && u < 1.0 - u_tol {
                    return false;
                }
                if t > t_tol && t < 1.0 - t_tol && u >= -u_tol && u <= 1.0 + u_tol {
                    splits.push(t);
                }
            }
            if !non_parallel || denom.abs() <= 2.0 * eps * seg_len.max(edge_len) {
                // Collinear or near-collinear exterior edge: record covered boundary intervals so
                // shared collinear boundaries skip midpoint rescans, and record touching endpoints.
                let da = ((ea.x - a.x) * dy - (ea.y - a.y) * dx).abs() / seg_len;
                let db = ((eb.x - a.x) * dy - (eb.y - a.y) * dx).abs() / seg_len;
                let ta = ((ea.x - a.x) * dx + (ea.y - a.y) * dy) / len2;
                let tb = ((eb.x - a.x) * dx + (eb.y - a.y) * dy) / len2;
                if da <= eps && db <= eps {
                    let lo = ta.min(tb).max(0.0);
                    let hi = ta.max(tb).min(1.0);
                    if hi > lo {
                        covered.push((lo, hi));
                        if lo > t_tol && lo < 1.0 - t_tol {
                            splits.push(lo);
                        }
                        if hi > t_tol && hi < 1.0 - t_tol {
                            splits.push(hi);
                        }
                    }
                } else {
                    for (dist, t) in [(da, ta), (db, tb)] {
                        if dist <= eps && t > t_tol && t < 1.0 - t_tol {
                            splits.push(t);
                        }
                    }
                }
            }
            true
        };
        if self.bands.is_empty() {
            let Some(mut prev) = self.exterior.last().copied() else { return false };
            for &cur in self.exterior {
                let (min_x, max_x) = (prev.x.min(cur.x), prev.x.max(cur.x));
                if max_x >= smin_x && min_x <= smax_x && !inspect_edge(prev, cur) {
                    return false;
                }
                prev = cur;
            }
        } else {
            let b0 = self.band_index(smin_y);
            let b1 = self.band_index(smax_y);
            for b in b0..=b1 {
                if let Some(band) = self.bands.get(b)
                    && !band.for_each_overlapping_x(self.exterior, smin_x, smax_x, &mut inspect_edge)
                {
                    return false;
                }
            }
            if !self.tall.for_each_overlapping_x(self.exterior, smin_x, smax_x, &mut inspect_edge) {
                return false;
            }
        }
        covered.sort_by(|x, y| x.0.total_cmp(&y.0));
        let mut merged: Vec<(f64, f64)> = Vec::new();
        for (lo, hi) in covered {
            if let Some(last) = merged.last_mut()
                && lo <= last.1 + t_tol
            {
                last.1 = last.1.max(hi);
            } else {
                merged.push((lo, hi));
            }
        }
        splits.sort_by(f64::total_cmp);
        splits.dedup_by(|x, y| (*x - *y).abs() <= t_tol);
        for w in splits.windows(2) {
            let (Some(&t0), Some(&t1)) = (w.first(), w.get(1)) else { continue };
            let mid_t = 0.5 * (t0 + t1);
            if mid_t <= 0.0 || mid_t >= 1.0 {
                continue;
            }
            let ci = merged.partition_point(|&(lo, _)| lo <= mid_t);
            if ci > 0 && merged.get(ci - 1).is_some_and(|&(_, hi)| mid_t <= hi) {
                continue;
            }
            let mid = Coord::new(a.x + mid_t * dx, a.y + mid_t * dy);
            if !self.contains_or_on(mid) {
                return false;
            }
        }
        true
    }

    /// Whether `hole` lies wholly inside or on the indexed exterior ring (including every complete
    /// hole edge), preventing even-odd scanline fill from counting a hole outside its exterior
    /// ring or across a concave notch as positive area (#2643). Runs as one uncancelled step per
    /// polygon (callers check Cancel between features).
    fn contains_hole(&self, hole: &[Coord]) -> bool {
        if hole.len() < 3 {
            return false;
        }
        let eps = self.eps;
        for &c in hole {
            if c.x < self.ext_min_x - eps || c.x > self.ext_max_x + eps || c.y < self.ext_min_y - eps || c.y > self.ext_max_y + eps {
                return false;
            }
        }
        let Some(mut prev) = hole.last().copied() else { return false };
        for &cur in hole {
            if !self.contains_or_on(cur) {
                return false;
            }
            if !self.segment_inside_exterior(prev, cur) {
                return false;
            }
            prev = cur;
        }
        true
    }
}

/// Transforms a single polygon's rings (exterior ring + optional holes) to WGS 84 lon/lat coordinates.
///
/// - The exterior ring must have at least 3 points and all points must project successfully.
/// - Every interior ring (hole) must have at least 3 points and all points must project successfully.
/// - If any hole fails or is invalid, the entire polygon is rejected with an error rather than
///   silently discarding the hole or altering the polygon geometry.
pub fn transform_polygon_to_lonlat(rings: &[Vec<Coord>], tr: Option<&Transformer>) -> Result<Vec<Vec<Coord>>, PolygonTransformError> {
    let exterior = rings.first().ok_or(PolygonTransformError::EmptyPolygon)?;
    let mut ext_lonlat = Vec::with_capacity(exterior.len());
    for &c in exterior {
        if !c.is_finite() {
            return Err(PolygonTransformError::InvalidExterior("non-finite coordinate".into()));
        }
        let ll = match tr {
            Some(t) => t.to_lonlat(c).ok_or_else(|| PolygonTransformError::InvalidExterior("coordinate transformation failed".into()))?,
            None => c,
        };
        if !ll.is_finite() {
            return Err(PolygonTransformError::InvalidExterior("transformed coordinate is non-finite".into()));
        }
        ext_lonlat.push(ll);
    }
    if ext_lonlat.len() < 3 {
        return Err(PolygonTransformError::InvalidExterior("fewer than 3 vertices".into()));
    }

    if rings.len() == 1 {
        return Ok(vec![ext_lonlat]);
    }
    let mut hole_rings = Vec::with_capacity(rings.len() - 1);
    {
        let exterior_index = ExteriorIndex::new(&ext_lonlat);
        for (idx, hole) in rings.iter().skip(1).enumerate() {
            let hole_num = idx + 1;
            let mut hole_lonlat = Vec::with_capacity(hole.len());
            for &c in hole {
                if !c.is_finite() {
                    return Err(PolygonTransformError::InvalidHole { index: hole_num, reason: "non-finite coordinate".into() });
                }
                let ll = match tr {
                    Some(t) => t.to_lonlat(c).ok_or_else(|| PolygonTransformError::InvalidHole {
                        index: hole_num,
                        reason: "coordinate transformation failed".into(),
                    })?,
                    None => c,
                };
                if !ll.is_finite() {
                    return Err(PolygonTransformError::InvalidHole {
                        index: hole_num,
                        reason: "transformed coordinate is non-finite".into(),
                    });
                }
                hole_lonlat.push(ll);
            }
            if hole_lonlat.len() < 3 {
                return Err(PolygonTransformError::InvalidHole { index: hole_num, reason: "fewer than 3 vertices".into() });
            }
            if exterior_index.as_ref().is_none_or(|ext| !ext.contains_hole(&hole_lonlat)) {
                return Err(PolygonTransformError::InvalidHole {
                    index: hole_num,
                    reason: "hole extends outside its exterior ring".into(),
                });
            }
            hole_rings.push(hole_lonlat);
        }
    }
    let mut out_rings = Vec::with_capacity(1 + hole_rings.len());
    out_rings.push(ext_lonlat);
    out_rings.extend(hole_rings);

    Ok(out_rings)
}

/// Whether a (multi-)polygon has a part whose exterior ring has three points or more: one without
/// has no area, so nothing is lost when it can't be read.
pub fn has_a_ring(polys: &[Vec<Vec<Coord>>]) -> bool {
    polys.iter().any(|part| part.first().is_some_and(|ring| ring.len() >= 3))
}

/// The polygon parts of a (multi-)polygon feature, checked and taken apart into rings, in the
/// system they are in: [`transform_feature_polygons_to_lonlat`] with no transformer. It doesn't
/// look at Cancel: a caller looping over features does, between them.
pub fn validated_polygon_parts(polys: &[Vec<Vec<Coord>>]) -> Result<Vec<Vec<Vec<Coord>>>, PolygonTransformError> {
    transform_feature_polygons_to_lonlat(polys, None)
}

/// Transforms and validates all polygon parts of a (multi-)polygon feature to WGS 84 lon/lat coordinates.
/// With no transformer (`tr` `None`), it only checks the parts and takes them apart into rings,
/// in whatever system they are in.
pub fn transform_feature_polygons_to_lonlat(
    polys: &[Vec<Vec<Coord>>],
    tr: Option<&Transformer>,
) -> Result<Vec<Vec<Vec<Coord>>>, PolygonTransformError> {
    if polys.is_empty() {
        return Err(PolygonTransformError::EmptyPolygon);
    }
    let mut out = Vec::with_capacity(polys.len());
    for (part_idx, rings) in polys.iter().enumerate() {
        let valid_poly = transform_polygon_to_lonlat(rings, tr).map_err(|e| match e {
            PolygonTransformError::InvalidHole { index, reason } => {
                PolygonTransformError::InvalidHole { index, reason: format!("part {part_idx}: {reason}") }
            }
            PolygonTransformError::InvalidExterior(reason) => PolygonTransformError::InvalidExterior(format!("part {part_idx}: {reason}")),
            other => other,
        })?;
        out.push(valid_poly);
    }
    Ok(out)
}

/// Validates a 1-based band number and returns its 0-based index.
pub(crate) fn band_from_f64(value: f64, total_bands: usize) -> Result<usize, String> {
    if !value.is_finite() {
        return Err("band number must be a finite number".into());
    }
    if value <= 0.0 {
        return Err("band numbers must be positive (1-based)".into());
    }
    if value.fract() != 0.0 {
        return Err("band numbers must be integers, not decimals".into());
    }
    // Check before casting, including on wasm32, where huge values would saturate.
    if value > total_bands as f64 || value >= usize::MAX as f64 {
        return Err(format!("band index {value} is invalid: raster has bands 1 to {total_bands}"));
    }
    Ok(value as usize - 1)
}

/// Parses a band specification string into 0-based band indices.
///
/// Supported inputs:
/// - `""` (empty string): defaults to band 1 (`vec![0]`)
/// - `"all"`: all bands `0..total_bands`
/// - comma, semicolon, or space-separated list of 1-based band numbers: `"1, 2, 3"`, `"[1, 2]"`, etc.
///
/// Validates that:
/// - Every entry is a valid, finite positive integer.
/// - Decimals (e.g. `"1.5"`), negative numbers (e.g. `"-1"`), zero (`"0"`), non-numeric (e.g. `"abc"`),
///   or non-finite values (e.g. `"NaN"`, `"Infinity"`) are strictly rejected.
/// - Every band number is within `1..=total_bands`.
/// - Empty parts (such as `"1,,2"` or `","`) are rejected.
pub fn parse_bands_str(s: &str, total_bands: usize) -> Result<Vec<usize>, String> {
    if total_bands == 0 {
        return Err("raster has no bands".into());
    }
    let txt = s.trim();
    if txt.is_empty() {
        return Ok(vec![0]);
    }
    if txt.eq_ignore_ascii_case("all") {
        return Ok((0..total_bands).collect());
    }
    let clean = txt.trim_matches(|c| c == '[' || c == ']');
    if clean.trim().is_empty() {
        return Err("band selection cannot be empty brackets".into());
    }
    let mut out = Vec::new();
    for part in clean.split([',', ';']) {
        let part = part.trim().trim_matches('"').trim();
        if part.is_empty() {
            return Err("band selection contains an empty band entry".into());
        }
        for subpart in part.split_whitespace() {
            let subpart = subpart.trim();
            if subpart.is_empty() {
                continue;
            }
            if subpart.eq_ignore_ascii_case("all") {
                for b in 0..total_bands {
                    if !out.contains(&b) {
                        out.push(b);
                    }
                }
                continue;
            }
            let f: f64 = subpart.parse().map_err(|_| format!("invalid band number '{subpart}'"))?;
            let b_idx = band_from_f64(f, total_bands)?;
            if !out.contains(&b_idx) {
                out.push(b_idx);
            }
        }
    }
    if out.is_empty() {
        return Err("no valid band numbers found in input".into());
    }
    Ok(out)
}

/// How polygons' places reach a grid's coordinate system: from longitude/latitude through its
/// transformer, or from a run's own system ([`crate::tools::ToGrid`]: as they are when the grid is
/// in it too).
#[derive(Clone, Copy)]
pub(crate) enum ToWorld<'a> {
    LonLat(&'a Transformer),
    Own(&'a crate::tools::ToGrid),
}

impl ToWorld<'_> {
    fn world(&self, c: Coord) -> Option<Coord> {
        match self {
            Self::LonLat(tr) => tr.from_lonlat(c),
            Self::Own(to) => to.vertex(c),
        }
    }

    fn geographic_longitude_turn(&self) -> Option<(bool, f64)> {
        match self {
            Self::LonLat(tr) => tr.geographic_longitude_turn(),
            Self::Own(to) => to.geographic_longitude_turn(),
        }
    }
}

/// Projects a complete ring to world coordinates without dropping failed vertices: `None` when one
/// fails. Cancel is looked at as it starts and every 4096 vertices.
fn world_ring(tr: ToWorld<'_>, ring: &[Coord]) -> Result<Option<Vec<Coord>>, crate::control::Cancelled> {
    if ring.len() < 3 {
        return Ok(None);
    }
    let mut world = Vec::with_capacity(ring.len());
    for (i, &c) in ring.iter().enumerate() {
        if i.is_multiple_of(4096) {
            crate::control::check()?;
        }
        match c.is_finite().then(|| tr.world(c)).flatten().filter(|w| w.is_finite()) {
            Some(w) => world.push(w),
            None => return Ok(None),
        }
    }
    Ok(Some(world))
}

/// Converts a world-space ring to raster pixel coordinates, adding `(shift_x, shift_y)`.
fn pixels_ring(t: &GeoTransform, ring: &[Coord], shift_x: f64, shift_y: f64) -> Option<Vec<(f64, f64)>> {
    ring.iter()
        .map(|&c| {
            let pt = t.to_pixel(Coord::new(c.x + shift_x, c.y + shift_y));
            (pt.0.is_finite() && pt.1.is_finite()).then_some(pt)
        })
        .collect()
}

/// The cells of `r` whose centres fall inside any of `polygons` (each an exterior ring and its
/// holes, in longitude/latitude): the column and row window around the polygons, clamped to the
/// raster, and a row-major mask over it. `None` when no cell centre falls inside; an error when
/// the mask's memory can't be had ("not enough memory for a W × H raster").
///
/// The rings are projected onto the raster's own grid once and filled by scanline, so a large
/// raster costs a pass over the polygon edges per row rather than a point test per cell.
/// A malformed ring or a failed projection rejects the entire polygon part, including its holes.
pub fn polygon_mask(r: &Raster, polygons: &[Vec<Vec<Coord>>]) -> Result<Option<(Range<u32>, Range<u32>, Vec<bool>)>, String> {
    polygon_mask_with_failures(r, polygons, &mut Vec::new())
}

/// Builds a polygon mask and appends the zero-based indices of rejected parts to `failed_parts`.
/// Valid parts are retained even if another part cannot be projected onto the raster grid.
pub fn polygon_mask_with_failures(
    r: &Raster,
    polygons: &[Vec<Vec<Coord>>],
    failed_parts: &mut Vec<usize>,
) -> Result<Option<(Range<u32>, Range<u32>, Vec<bool>)>, String> {
    polygon_mask_on(ToWorld::LonLat(r.transformer()), &r.transform, (r.width, r.height), polygons, failed_parts)
}

/// [`polygon_mask_with_failures`] on a grid of `size` (columns, rows) cells placed by `t` in the
/// coordinate system of `tr`, with no raster on it yet.
pub(crate) fn polygon_mask_on(
    tr: ToWorld<'_>,
    t: &GeoTransform,
    size: (u32, u32),
    polygons: &[Vec<Vec<Coord>>],
    failed_parts: &mut Vec<usize>,
) -> Result<Option<(Range<u32>, Range<u32>, Vec<bool>)>, String> {
    Placed::new(tr, t, size, polygons, failed_parts)?.map_or(Ok(None), |placed| placed.mask())
}

/// Polygons (each an exterior ring and its holes, their places reaching the grid's system by a
/// [`ToWorld`]) projected to a grid's pixels, with the window of the grid around them.
pub struct Placed {
    parts: Vec<PlacedPart>,
    width: u32,
    cols: Range<u32>,
    rows: Range<u32>,
}

struct PlacedPart {
    rings: Vec<Vec<(f64, f64)>>,
    bounds: Extent,
}

/// An edge of a ring, from `a` to `b` in pixels, crossing the centres of rows `first..end`.
#[derive(Clone, Copy)]
struct Edge {
    first: u32,
    end: u32,
    a: (f64, f64),
    b: (f64, f64),
}

/// Geographic longitude period and raster longitude span `(lat_first, turn, lo, hi)` for wrapping
/// polygons onto 0..360 (or 0..400 in grads) geographic rasters (#2643).
pub(crate) fn geographic_longitude_span(
    geo_turn: Option<(bool, f64)>,
    t: &GeoTransform,
    size: (u32, u32),
) -> Option<(bool, f64, f64, f64)> {
    let (width, height) = size;
    geo_turn.map(|(lat_first, turn)| {
        let (lo, hi) = if lat_first {
            let y0 = t.origin_y;
            let y1 = t.origin_y + t.pixel_height * f64::from(height);
            (y0.min(y1), y0.max(y1))
        } else {
            let x0 = t.origin_x;
            let x1 = t.origin_x + t.pixel_width * f64::from(width);
            (x0.min(x1), x0.max(x1))
        };
        (lat_first, turn, lo, hi)
    })
}

/// Full-turn `(shift_x, shift_y)` offsets along the longitude axis whose shifted polygon has
/// positive overlap with the raster's longitude span, or `[(0.0, 0.0)]` when non-geographic or
/// disjoint (#2643).
pub(crate) fn geographic_longitude_shifts(geo_span: Option<(bool, f64, f64, f64)>, world_rings: &[Vec<Coord>]) -> Vec<(f64, f64)> {
    let Some((lat_first, turn, lo, hi)) = geo_span else {
        return vec![(0.0, 0.0)];
    };
    if !turn.is_finite() || turn <= 0.0 || !lo.is_finite() || !hi.is_finite() || hi <= lo {
        return vec![(0.0, 0.0)];
    }
    let (mut min_lon, mut max_lon) = (f64::INFINITY, f64::NEG_INFINITY);
    for c in world_rings.iter().flatten() {
        let lon = if lat_first { c.y } else { c.x };
        min_lon = min_lon.min(lon);
        max_lon = max_lon.max(lon);
    }
    if !min_lon.is_finite() || !max_lon.is_finite() {
        return vec![(0.0, 0.0)];
    }
    let k_lo_f = ((lo - max_lon) / turn).floor();
    let k_hi_f = ((hi - min_lon) / turn).ceil();
    if !k_lo_f.is_finite() || !k_hi_f.is_finite() || k_lo_f.abs() > 1e9 || k_hi_f.abs() > 1e9 || (k_hi_f - k_lo_f) > 16.0 {
        return vec![(0.0, 0.0)];
    }
    let (k_lo, k_hi) = (k_lo_f as i64, k_hi_f as i64);
    let mut chosen = Vec::new();
    for k in k_lo..=k_hi {
        let shift = (k as f64) * turn;
        if max_lon + shift > lo && min_lon + shift < hi {
            chosen.push(if lat_first { (0.0, shift) } else { (shift, 0.0) });
        }
    }
    if chosen.is_empty() { vec![(0.0, 0.0)] } else { chosen }
}

impl Placed {
    /// `None` when no polygon can be placed or none reaches the grid of `size` (columns, rows).
    /// The zero-based indices of the rejected parts are appended to `failed_parts`.
    pub(crate) fn new(
        tr: ToWorld<'_>,
        t: &GeoTransform,
        size: (u32, u32),
        polygons: &[Vec<Vec<Coord>>],
        failed_parts: &mut Vec<usize>,
    ) -> Result<Option<Self>, crate::control::Cancelled> {
        let (width, height) = size;
        let geo_span = geographic_longitude_span(tr.geographic_longitude_turn(), t, size);
        // A copy a turn round that only touches the grid's edge holds no cell's centre, and would
        // stretch the window over the whole grid: 360° in cells of 360 / 131946 degrees ends past
        // 360 by a rounding, where a polygon from 0° has its second copy. The margin is for that
        // rounding alone: on an overview a small part of a cell can hold centres of the file's.
        let only_touches = |part: &[Vec<(f64, f64)>]| {
            let all = |outside: &dyn Fn(&(f64, f64)) -> bool| part.iter().flatten().all(outside);
            const MARGIN: f64 = 1e-6;
            let (right, bottom) = (f64::from(width) - MARGIN, f64::from(height) - MARGIN);
            all(&|p| p.0 < MARGIN) || all(&|p| p.1 < MARGIN) || all(&|p| p.0 > right) || all(&|p| p.1 > bottom)
        };
        let mut parts: Vec<Vec<Vec<(f64, f64)>>> = Vec::new();
        for (index, rings) in polygons.iter().enumerate() {
            // Reject a complete part if any ring fails, so a lost hole cannot enlarge it.
            let world_part = rings.iter().map(|ring| world_ring(tr, ring)).collect::<Result<Option<Vec<_>>, _>>()?;
            let Some(world_part) = world_part.filter(|rings| !rings.is_empty()) else {
                failed_parts.push(index);
                continue;
            };
            // On geographic rasters stored in 0..360 (or 0..400 in grads, or with zones in 0..360
            // over -180..180), emit every full-turn shift along the longitude axis that overlaps
            // the raster's longitude span (#2643).
            let shifts = geographic_longitude_shifts(geo_span, &world_part);
            let several = shifts.len() > 1;
            let mut part_failed = false;
            let mut shifted_parts = Vec::with_capacity(shifts.len());
            for (shift_x, shift_y) in shifts {
                if let Some(px_part) = world_part.iter().map(|ring| pixels_ring(t, ring, shift_x, shift_y)).collect::<Option<Vec<_>>>() {
                    if !(several && only_touches(&px_part)) {
                        shifted_parts.push(px_part);
                    }
                } else {
                    part_failed = true;
                    break;
                }
            }
            if part_failed {
                failed_parts.push(index);
            } else {
                parts.extend(shifted_parts);
            }
        }
        let mut bounds = Extent::EMPTY;
        let parts = parts
            .into_iter()
            .map(|rings| {
                let mut part = Extent::EMPTY;
                for &(x, y) in rings.iter().flatten() {
                    part.expand(Coord::new(x, y));
                }
                bounds = bounds.union(&part);
                PlacedPart { rings, bounds: part }
            })
            .collect();
        if bounds.is_empty() {
            return Ok(None);
        }
        let Extent { min_x: c0, min_y: r0, max_x: c1, max_y: r1 } = bounds;
        let clamp = |v: f64, n: u32| v.clamp(0.0, f64::from(n)) as u32;
        let cols = clamp(c0.floor(), width)..clamp(c1.ceil(), width);
        let rows = clamp(r0.floor(), height)..clamp(r1.ceil(), height);
        Ok((!cols.is_empty() && !rows.is_empty()).then_some(Self { parts, width, cols, rows }))
    }

    /// The columns and rows of the grid around the polygons, before [`Placed::mask`] trims them to
    /// the cells whose centres they hold: a polygon narrower than a cell still has its window.
    pub fn window(&self) -> (Range<u32>, Range<u32>) {
        (self.cols.clone(), self.rows.clone())
    }

    /// Heap storage of the projected rings, including the buffers that describe them.
    pub(crate) fn storage_bytes(&self) -> usize {
        self.parts.iter().fold(self.parts.capacity().saturating_mul(std::mem::size_of::<PlacedPart>()), |total, part| {
            part.rings
                .iter()
                .fold(total.saturating_add(part.rings.capacity().saturating_mul(std::mem::size_of::<Vec<(f64, f64)>>())), |total, ring| {
                    total.saturating_add(ring.capacity().saturating_mul(std::mem::size_of::<(f64, f64)>()))
                })
        })
    }

    /// The cells inside the polygons and their window, as [`polygon_mask`] gives them. It sets
    /// aside a byte for each cell of [`Placed::window`].
    pub fn mask(&self) -> Result<Option<(Range<u32>, Range<u32>, Vec<bool>)>, String> {
        let (cols, rows) = self.window();
        let (w, h) = ((cols.end - cols.start) as usize, (rows.end - rows.start) as usize);
        let mut mask = new_band(w, h, false)?;
        // Trimmed to the cells inside: reprojected vertices on cell edges land a hair either side.
        let (mut tc0, mut tr0, mut tc1, mut tr1) = (usize::MAX, usize::MAX, 0, 0);
        self.spans_in(&cols, &rows, |row, span| {
            let rr = (row - rows.start) as usize;
            let (c0, c1) = ((span.start - cols.start) as usize, (span.end - cols.start) as usize);
            if let Some(cells) = mask.get_mut(rr * w + c0..rr * w + c1) {
                cells.fill(true);
            }
            (tc0, tr0, tc1, tr1) = (tc0.min(c0), tr0.min(rr), tc1.max(c1), tr1.max(rr + 1));
        })?;
        if tc0 >= tc1 || tr0 >= tr1 {
            return Ok(None);
        }
        if (tc0, tr0, tc1, tr1) == (0, 0, w, h) {
            return Ok(Some((cols, rows, mask)));
        }
        let mut trimmed = grid(tc1 - tc0, tr1 - tr0)?;
        for rr in tr0..tr1 {
            trimmed.extend_from_slice(mask.get(rr * w + tc0..rr * w + tc1).unwrap_or_default());
        }
        let cols = cols.start + tc0 as u32..cols.start + tc1 as u32;
        let rows = rows.start + tr0 as u32..rows.start + tr1 as u32;
        Ok(Some((cols, rows, trimmed)))
    }

    /// Calls `span` with each row's runs of cells whose centres lie inside a polygon: even-odd
    /// within each polygon (holes cut out), so polygons that overlap may give a cell twice. Each
    /// edge is visited only on the rows it crosses, so a polygon's edges cost by their length
    /// on the grid, not by the rows times all the edges.
    pub(crate) fn spans(&self, span: impl FnMut(u32, Range<u32>)) {
        // Legacy callers check cancellation around their work.
        let _ = self.scan(&self.cols, &self.rows, || Ok(()), span);
    }

    /// Tight full-grid bounds of the covered cells, without allocating a mask.
    pub fn covered_window(&self) -> Result<Option<(Range<u32>, Range<u32>)>, String> {
        let (mut left, mut top, mut right, mut bottom) = (u32::MAX, u32::MAX, 0, 0);
        self.spans_in(&self.cols, &self.rows, |row, cols| {
            (left, top, right, bottom) = (left.min(cols.start), top.min(row), right.max(cols.end), bottom.max(row + 1));
        })?;
        Ok((left < right && top < bottom).then_some((left..right, top..bottom)))
    }

    /// Mask of a requested full-grid block; every span is evaluated in original grid coordinates.
    pub fn block_mask(&self, cols: &Range<u32>, rows: &Range<u32>) -> Result<Vec<bool>, String> {
        let width = cols.len();
        let mut mask = new_band(width, rows.len(), false)?;
        self.spans_in(cols, rows, |row, span| {
            let offset = (row - rows.start) as usize * width;
            if let Some(cells) = mask.get_mut(offset + (span.start - cols.start) as usize..offset + (span.end - cols.start) as usize) {
                cells.fill(true);
            }
        })?;
        Ok(mask)
    }

    fn spans_in(&self, cols: &Range<u32>, rows: &Range<u32>, span: impl FnMut(u32, Range<u32>)) -> Result<(), crate::control::Cancelled> {
        self.scan(cols, rows, crate::control::check, span)
    }

    fn scan(
        &self,
        cols: &Range<u32>,
        rows: &Range<u32>,
        check: impl Fn() -> Result<(), crate::control::Cancelled>,
        mut span: impl FnMut(u32, Range<u32>),
    ) -> Result<(), crate::control::Cancelled> {
        let clamp = |v: f64| v.clamp(0.0, f64::from(self.width)) as u32;
        let (mut edges, mut active, mut xs) = (Vec::new(), Vec::new(), Vec::new());
        let window = Extent::new(f64::from(cols.start), f64::from(rows.start), f64::from(cols.end), f64::from(rows.end));
        for PlacedPart { rings, bounds } in &self.parts {
            check()?;
            if !window.intersects(bounds) {
                continue;
            }
            edges.clear();
            for ring in rings {
                for (i, &a) in ring.iter().enumerate() {
                    let b = ring.get(i + 1).or(ring.first()).copied().unwrap_or(a);
                    let (first, end) = (first_row_from(a.1.min(b.1), rows), first_row_from(a.1.max(b.1), rows));
                    if first < end {
                        edges.push(Edge { first, end, a, b });
                    }
                }
            }
            edges.sort_unstable_by_key(|e: &Edge| e.first);
            let (Some(start), Some(stop)) = (edges.first().map(|e| e.first), edges.iter().map(|e| e.end).max()) else { continue };
            let mut waiting = edges.iter().copied().peekable();
            active.clear();
            for row in start..stop {
                if row.is_multiple_of(256) {
                    check()?;
                }

                while let Some(e) = waiting.next_if(|e| e.first == row) {
                    active.push(e);
                }
                active.retain(|e: &Edge| e.end > row);
                let y = f64::from(row) + 0.5;
                xs.clear();
                xs.extend(active.iter().map(|e| e.a.0 + (y - e.a.1) * (e.b.0 - e.a.0) / (e.b.1 - e.a.1)));
                xs.sort_by(f64::total_cmp);
                for &[x0, x1] in xs.as_chunks::<2>().0 {
                    // Cells whose centre (col + 0.5) lies in [x0, x1).
                    let a = clamp((x0 - 0.5).ceil()).max(cols.start);
                    let b = clamp((x1 - 0.5).ceil()).min(cols.end);
                    if a < b {
                        span(row, a..b);
                    }
                }
            }
        }
        Ok(())
    }
}

/// The first of `rows` whose centre (row + 0.5) is at or past `v`, or the end of them. An edge
/// crosses a row's centre when its lower end is at or before it and its upper end past it.
fn first_row_from(v: f64, rows: &Range<u32>) -> u32 {
    let centre = |r: u32| f64::from(r) + 0.5;
    let mut r = (v - 0.5).ceil().clamp(f64::from(rows.start), f64::from(rows.end)) as u32;
    // `v - 0.5` can round far from zero.
    while r > rows.start && centre(r - 1) >= v {
        r -= 1;
    }
    while r < rows.end && centre(r) < v {
        r += 1;
    }
    r
}

/// Summary statistics of raster cells within a zone.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ZoneStats {
    /// Number of valid raster cells inside the zone.
    pub count: usize,
    /// Arithmetic sum of valid raster cells inside the zone.
    pub sum: Option<f64>,
    /// Arithmetic mean of valid raster cells inside the zone.
    pub mean: Option<f64>,
    /// Minimum value among valid raster cells inside the zone.
    pub min: Option<f64>,
    /// Maximum value among valid raster cells inside the zone.
    pub max: Option<f64>,
    /// Population standard deviation of valid raster cells inside the zone: sqrt(sum((x - mean)^2) / n).
    pub stddev: Option<f64>,
}

/// Numerically stable online accumulator using Welford's algorithm.
#[derive(Clone, Debug)]
pub struct Accumulator {
    count: usize,
    sum: f64,
    min: f64,
    max: f64,
    mean: f64,
    m2: f64,
}

impl Default for Accumulator {
    /// Constructs an empty accumulator with `min = INFINITY` and `max = NEG_INFINITY`.
    fn default() -> Self {
        Self::new()
    }
}

impl Accumulator {
    /// Constructs a new empty accumulator with `min = INFINITY` and `max = NEG_INFINITY`.
    pub fn new() -> Self {
        Self { count: 0, sum: 0.0, min: f64::INFINITY, max: f64::NEG_INFINITY, mean: 0.0, m2: 0.0 }
    }

    /// Feeds a valid finite measurement into the accumulator, updating count, sum, extrema,
    /// and running mean / variance using Welford's algorithm. Non-finite values are ignored.
    pub fn add(&mut self, val: f64) {
        if !val.is_finite() {
            return;
        }
        self.count += 1;
        self.sum += val;
        if val < self.min {
            self.min = val;
        }
        if val > self.max {
            self.max = val;
        }
        let delta = val - self.mean;
        self.mean += delta / (self.count as f64);
        let delta2 = val - self.mean;
        self.m2 += delta * delta2;
    }

    /// Number of valid finite samples accumulated so far.
    pub fn count(&self) -> usize {
        self.count
    }

    /// Computes and returns the accumulated [`ZoneStats`].
    ///
    /// If no valid values were added (`count == 0`), returns `ZoneStats::default()`
    /// where `count` is 0 and all statistical metrics are `None`.
    pub fn stats(&self) -> ZoneStats {
        if self.count == 0 {
            ZoneStats::default()
        } else {
            let variance = (self.m2 / (self.count as f64)).max(0.0);
            ZoneStats {
                count: self.count,
                sum: Some(self.sum),
                mean: Some(self.mean),
                min: Some(self.min),
                max: Some(self.max),
                stddev: Some(variance.sqrt()),
            }
        }
    }
}

/// Computes summary statistics (count, sum, mean, min, max, stddev) for each requested band
/// over the raster cells whose centres fall inside `polygons` (exterior ring and holes in WGS 84 lon/lat).
///
/// Returns one `ZoneStats` per requested band. Cells with NoData, NaN, or non-finite values are
/// excluded. If no valid cells fall inside the polygon or if the polygon is outside the raster extent,
/// returns `ZoneStats` with `count = 0` and all numeric statistics set to `None`.
pub fn zonal_statistics(r: &Raster, bands: &[usize], polygons: &[Vec<Vec<Coord>>]) -> Result<Vec<ZoneStats>, String> {
    zonal_statistics_with_failures(r, bands, polygons, &mut Vec::new())
}

/// Computes zonal statistics, appending raster-side projection failures as zero-based part indices.
pub(crate) fn zonal_statistics_with_failures(
    r: &Raster,
    bands: &[usize],
    polygons: &[Vec<Vec<Coord>>],
    failed_parts: &mut Vec<usize>,
) -> Result<Vec<ZoneStats>, String> {
    zonal_statistics_from(r, ToWorld::LonLat(r.transformer()), bands, polygons, failed_parts)
}

/// [`zonal_statistics_with_failures`] for polygons whose places reach the raster's system by `to`.
pub(crate) fn zonal_statistics_from(
    r: &Raster,
    to: ToWorld<'_>,
    bands: &[usize],
    polygons: &[Vec<Vec<Coord>>],
    failed_parts: &mut Vec<usize>,
) -> Result<Vec<ZoneStats>, String> {
    r.require_coordinates_coded()?;
    for &b in bands {
        if b >= r.band_count() {
            return Err(format!("band index {} is out of range: {} has {} bands", b + 1, r.name, r.band_count()));
        }
    }
    if bands.is_empty() {
        return Ok(Vec::new());
    }

    let Some((cols, rows, mask)) = polygon_mask_on(to, &r.transform, (r.width, r.height), polygons, failed_parts)? else {
        return Ok(vec![ZoneStats::default(); bands.len()]);
    };

    let mut accs = (0..bands.len()).map(|_| Accumulator::new()).collect::<Vec<_>>();
    accumulate_zone(r, (0, 0), bands, cols, rows, &mask, &mut accs)?;
    Ok(accs.iter().map(Accumulator::stats).collect())
}

/// A window of columns and rows on the full-resolution raster grid.
pub type ZoneWindow = (Range<u32>, Range<u32>);

/// A consumer of a full-resolution block and its placement on the original grid.
pub type ZoneBlock<'a> = dyn FnMut(&Raster, (u32, u32), Range<u32>, Range<u32>) -> Result<(), String> + 'a;

/// Reads zones in bounded blocks, left to right within each strip and top to bottom across strips.
pub trait ZoneRaster {
    /// The transform and dimensions of the full-resolution grid.
    fn grid(&self) -> (GeoTransform, (u32, u32));

    /// Visits each block intersecting the window, with its position on the full grid.
    fn visit(&self, window: ZoneWindow, block: &mut ZoneBlock<'_>) -> Result<(), String>;

    /// Visits disjoint blocks covering the windows. Tile readers can skip gaps in the union.
    fn visit_union(&self, windows: &[ZoneWindow], block: &mut ZoneBlock<'_>) -> Result<(), String> {
        let Some((cols, rows)) = windows.first() else { return Ok(()) };
        let (mut cols, mut rows) = (cols.clone(), rows.clone());
        for (x, y) in windows.iter().skip(1) {
            crate::control::check()?;
            cols = cols.start.min(x.start)..cols.end.max(x.end);
            rows = rows.start.min(y.start)..rows.end.max(y.end);
        }
        self.visit((cols, rows), block)
    }
}

pub(crate) fn zonal_statistics_blocks(
    source: &dyn ZoneRaster,
    bands: &[usize],
    zones: &[Option<Placed>],
    threads: Option<usize>,
) -> Result<Vec<Vec<ZoneStats>>, String> {
    let extent = |(x, y): &ZoneWindow| Extent::new(x.start.into(), y.start.into(), x.end.into(), y.end.into());
    let windows: Vec<_> = zones.iter().map(|z| z.as_ref().map(Placed::window)).collect();
    let index = crate::tools::ExtentIndex::with_checks(
        windows.iter().map(|window| window.as_ref().map_or(Extent::EMPTY, extent)),
        crate::control::check,
    )?;
    let covered: Vec<_> = windows.iter().flatten().cloned().collect();
    let mut totals = vec![vec![Accumulator::new(); bands.len()]; zones.len()];
    let mut hits = Vec::new();
    let mut work = Vec::new();
    source.visit_union(&covered, &mut |r, at, cols, rows| {
        crate::control::check()?;
        index.checked_candidates_into(&Extent::new(cols.start.into(), rows.start.into(), cols.end.into(), rows.end.into()), &mut hits)?;
        work.clear();
        for &i in &hits {
            let Some(Some((x, y))) = windows.get(i) else { continue };
            let cols = cols.start.max(x.start)..cols.end.min(x.end);
            let rows = rows.start.max(y.start)..rows.end.min(y.end);
            if !cols.is_empty() && !rows.is_empty() {
                work.push((i, cols, rows));
            }
        }
        let area = |c: &Range<u32>, r: &Range<u32>| c.len().saturating_mul(r.len());
        // A worker also holds the scanline's edge, active-edge and intersection buffers.
        let scratch = work
            .iter()
            .map(|(i, c, r)| {
                let geometry = zones.get(*i).and_then(Option::as_ref).map_or(0, Placed::storage_bytes);
                area(c, r).saturating_add(geometry.saturating_mul(6))
            })
            .max()
            .unwrap_or(1);
        let cells = work.iter().map(|(_, c, r)| area(c, r)).fold(0_usize, usize::saturating_add);
        let workers = crate::parallel::threads_for_rows(work.len(), cells, scratch).min(threads.unwrap_or(usize::MAX));
        // Each zone sees the same blocks and cells in the same order on any number of threads.
        let updated = crate::parallel::try_map_chunks_on(
            &work,
            workers,
            || (),
            |_, _, (i, cols, rows)| {
                let placed = zones.get(*i).and_then(Option::as_ref).ok_or("zone is missing")?;
                let mut accs = totals.get(*i).cloned().ok_or("zone statistics are missing")?;
                let mask = placed.block_mask(cols, rows)?;
                accumulate_zone(r, at, bands, cols.clone(), rows.clone(), &mask, &mut accs)?;
                Ok::<_, String>(accs)
            },
        )?;
        for ((i, _, _), stats) in work.iter().zip(updated) {
            if let Some(slot) = totals.get_mut(*i) {
                *slot = stats;
            }
        }
        Ok(())
    })?;
    Ok(totals.iter().map(|accs| accs.iter().map(Accumulator::stats).collect()).collect())
}

fn accumulate_zone(
    r: &Raster,
    at: (u32, u32),
    bands: &[usize],
    cols: Range<u32>,
    rows: Range<u32>,
    mask: &[bool],
    accs: &mut [Accumulator],
) -> Result<(), String> {
    let w = cols.len();
    let left = cols.start.checked_sub(at.0).ok_or("zone columns start outside their raster block")? as usize;
    let top = rows.start.checked_sub(at.1).ok_or("zone rows start outside their raster block")? as usize;
    let stride = r.width as usize;
    if left.saturating_add(w) > stride || top.saturating_add(rows.len()) > r.height as usize {
        return Err("zone window extends outside its raster block".into());
    }
    for (&band, acc) in bands.iter().zip(accs) {
        let data = r.bands.get(band).ok_or("a zonal statistics band is missing")?;
        for (i, kept) in mask.chunks_exact(w.max(1)).enumerate() {
            crate::control::check()?;
            let start = (top + i) * stride + left;
            let values = data.data.get(start..start + w).ok_or("zone row is missing from its raster block")?;
            for (&inside, &v) in kept.iter().zip(values) {
                if inside && r.is_valid(v) {
                    acc.add(f64::from(v));
                }
            }
        }
    }

    Ok(())
}

const KNOWN_BAND_MATH_FUNCTIONS: &str = "sqrt, pow, abs, exp, ln, log10, round, floor, ceil, int, min, max, con, setnull, isnull";
const KNOWN_BAND_MATH_VARIABLES: &str = "b1, b2…, 'layer', 'layer'.b2, nodata";

fn unknown_band_math_name(name: &str) -> String {
    format!("unknown '{name}' in the expression; known functions: {KNOWN_BAND_MATH_FUNCTIONS}; variables: {KNOWN_BAND_MATH_VARIABLES}")
}

fn is_known_band_math_fn(lower: &str) -> bool {
    matches!(
        lower,
        "sqrt" | "pow" | "abs" | "exp" | "ln" | "log10" | "round" | "floor" | "ceil" | "int" | "min" | "max" | "con" | "setnull" | "isnull"
    )
}

#[derive(Clone, Debug, PartialEq)]
enum Tok {
    Num(f64),
    Ident(String),
    Layer(String),
    Plus,
    Minus,
    Star,
    Slash,
    Caret,
    LParen,
    RParen,
    Comma,
    Dot,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

impl Tok {
    fn display(&self) -> String {
        match self {
            Tok::Num(n) => n.to_string(),
            Tok::Ident(s) => s.clone(),
            Tok::Layer(s) => format!("'{s}'"),
            Tok::Plus => "+".into(),
            Tok::Minus => "-".into(),
            Tok::Star => "*".into(),
            Tok::Slash => "/".into(),
            Tok::Caret => "^".into(),
            Tok::LParen => "(".into(),
            Tok::RParen => ")".into(),
            Tok::Comma => ",".into(),
            Tok::Dot => ".".into(),
            Tok::Lt => "<".into(),
            Tok::Le => "<=".into(),
            Tok::Gt => ">".into(),
            Tok::Ge => ">=".into(),
            Tok::Eq => "==".into(),
            Tok::Ne => "!=".into(),
        }
    }
}

fn tokenize_expr(s: &str) -> Result<Vec<Tok>, String> {
    if s.len() > 4000 {
        return Err("the expression is too long".into());
    }
    let chars: Vec<char> = s.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while let Some(&c) = chars.get(i) {
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if toks.len() >= 2000 {
            return Err("the expression is too long".into());
        }
        match c {
            '\'' => {
                i += 1;
                let mut name = String::new();
                let mut closed = false;
                while let Some(&ch) = chars.get(i) {
                    if ch == '\'' {
                        if chars.get(i + 1) == Some(&'\'') {
                            name.push('\'');
                            i += 2;
                        } else {
                            i += 1;
                            closed = true;
                            break;
                        }
                    } else {
                        name.push(ch);
                        i += 1;
                    }
                }
                if !closed {
                    return Err("unclosed layer name in the expression".into());
                }
                if name.is_empty() {
                    return Err("empty layer name in the expression".into());
                }
                toks.push(Tok::Layer(name));
            }
            '+' => {
                toks.push(Tok::Plus);
                i += 1;
            }
            '-' => {
                toks.push(Tok::Minus);
                i += 1;
            }
            '*' => {
                toks.push(Tok::Star);
                i += 1;
            }
            '/' => {
                toks.push(Tok::Slash);
                i += 1;
            }
            '^' => {
                toks.push(Tok::Caret);
                i += 1;
            }
            '(' => {
                toks.push(Tok::LParen);
                i += 1;
            }
            ')' => {
                toks.push(Tok::RParen);
                i += 1;
            }
            ',' => {
                toks.push(Tok::Comma);
                i += 1;
            }
            '<' => {
                if chars.get(i + 1) == Some(&'=') {
                    toks.push(Tok::Le);
                    i += 2;
                } else {
                    toks.push(Tok::Lt);
                    i += 1;
                }
            }
            '>' => {
                if chars.get(i + 1) == Some(&'=') {
                    toks.push(Tok::Ge);
                    i += 2;
                } else {
                    toks.push(Tok::Gt);
                    i += 1;
                }
            }
            '=' => {
                if chars.get(i + 1) == Some(&'=') {
                    toks.push(Tok::Eq);
                    i += 2;
                } else {
                    return Err("unexpected '=' in the expression (use '==' to compare)".into());
                }
            }
            '!' => {
                if chars.get(i + 1) == Some(&'=') {
                    toks.push(Tok::Ne);
                    i += 2;
                } else {
                    return Err("unexpected '!' in the expression (use 'not' or '!=')".into());
                }
            }
            '.' if !chars.get(i + 1).is_some_and(char::is_ascii_digit) => {
                toks.push(Tok::Dot);
                i += 1;
            }
            c if c.is_ascii_digit() || c == '.' => {
                let start = i;
                while chars.get(i).is_some_and(|ch| ch.is_ascii_digit() || *ch == '.') {
                    i += 1;
                }
                if chars.get(i).is_some_and(|ch| matches!(ch, 'e' | 'E')) {
                    let after_e = i + 1;
                    let exp_digits = if chars.get(after_e).is_some_and(|ch| matches!(ch, '+' | '-')) { after_e + 1 } else { after_e };
                    if chars.get(exp_digits).is_some_and(char::is_ascii_digit) {
                        i = exp_digits;
                        while chars.get(i).is_some_and(char::is_ascii_digit) {
                            i += 1;
                        }
                    }
                }
                let num: String = chars.get(start..i).unwrap_or(&[]).iter().collect();
                let parsed: f64 = num.parse().map_err(|_| format!("'{num}' isn't a number"))?;
                if !parsed.is_finite() {
                    return Err(format!("'{num}' isn't a number"));
                }
                toks.push(Tok::Num(parsed));
            }
            c if c.is_ascii_alphabetic() || c == '_' => {
                let start = i;
                while chars.get(i).is_some_and(|ch| ch.is_ascii_alphanumeric() || *ch == '_') {
                    i += 1;
                }
                let word: String = chars.get(start..i).unwrap_or(&[]).iter().collect();
                toks.push(Tok::Ident(word));
            }
            other => return Err(format!("unexpected '{other}' in the expression")),
        }
    }
    Ok(toks)
}

#[derive(Clone, Copy)]
enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Pow,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
    And,
    Or,
}

#[derive(Clone, Copy)]
enum UnaryFn {
    Sqrt,
    Abs,
    Exp,
    Ln,
    Log10,
    Round,
    Floor,
    Ceil,
    Int,
}

/// An arithmetic, conditional and multi-raster expression over band values.
enum Expr {
    Num(f64),
    NoData,
    Band(usize),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Bin(Box<Expr>, BinOp, Box<Expr>),
    Unary(UnaryFn, Box<Expr>),
    Min(Vec<Expr>),
    Max(Vec<Expr>),
    IsNull(Box<Expr>),
    Con(Box<Expr>, Box<Expr>, Option<Box<Expr>>),
    SetNull(Box<Expr>, Box<Expr>),
}

enum LayerBind<'a, 'b> {
    Collect(&'b mut Vec<BandRef>),
    Resolve { primary_name: &'a str, primary_bands: usize, extras: &'a [ExtraBand<'a>] },
}

struct Parser<'a, 'b> {
    toks: Vec<Tok>,
    pos: usize,
    primary_bands: usize,
    bind: LayerBind<'a, 'b>,
}

impl<'a, 'b> Parser<'a, 'b> {
    fn peek(&self) -> Option<&Tok> {
        self.toks.get(self.pos)
    }

    fn parse_all(mut self) -> Result<Expr, String> {
        if self.toks.is_empty() {
            return Err("the expression is empty".into());
        }
        let e = self.or_expr(0)?;
        if let Some(tok) = self.peek() {
            return Err(format!("unexpected '{}' in the expression", tok.display()));
        }
        Ok(e)
    }

    fn or_expr(&mut self, depth: usize) -> Result<Expr, String> {
        let mut e = self.and_expr(depth)?;
        while matches!(self.peek(), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case("or")) {
            self.pos += 1;
            let rhs = self.and_expr(depth)?;
            e = Expr::Bin(Box::new(e), BinOp::Or, Box::new(rhs));
        }
        Ok(e)
    }

    fn and_expr(&mut self, depth: usize) -> Result<Expr, String> {
        let mut e = self.not_expr(depth)?;
        while matches!(self.peek(), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case("and")) {
            self.pos += 1;
            let rhs = self.not_expr(depth)?;
            e = Expr::Bin(Box::new(e), BinOp::And, Box::new(rhs));
        }
        Ok(e)
    }

    fn not_expr(&mut self, depth: usize) -> Result<Expr, String> {
        if depth > 50 {
            return Err("the expression nests too deeply".into());
        }
        if matches!(self.peek(), Some(Tok::Ident(s)) if s.eq_ignore_ascii_case("not")) {
            self.pos += 1;
            return Ok(Expr::Not(Box::new(self.not_expr(depth + 1)?)));
        }
        self.cmp_expr(depth)
    }

    fn cmp_expr(&mut self, depth: usize) -> Result<Expr, String> {
        let mut e = self.sum_expr(depth)?;
        while let Some(op) = match self.peek() {
            Some(Tok::Lt) => Some(BinOp::Lt),
            Some(Tok::Le) => Some(BinOp::Le),
            Some(Tok::Gt) => Some(BinOp::Gt),
            Some(Tok::Ge) => Some(BinOp::Ge),
            Some(Tok::Eq) => Some(BinOp::Eq),
            Some(Tok::Ne) => Some(BinOp::Ne),
            _ => None,
        } {
            self.pos += 1;
            let rhs = self.sum_expr(depth)?;
            e = Expr::Bin(Box::new(e), op, Box::new(rhs));
        }
        Ok(e)
    }

    fn sum_expr(&mut self, depth: usize) -> Result<Expr, String> {
        let mut e = self.prod_expr(depth)?;
        while let Some(op) = match self.peek() {
            Some(Tok::Plus) => Some(BinOp::Add),
            Some(Tok::Minus) => Some(BinOp::Sub),
            _ => None,
        } {
            self.pos += 1;
            let rhs = self.prod_expr(depth)?;
            e = Expr::Bin(Box::new(e), op, Box::new(rhs));
        }
        Ok(e)
    }

    fn prod_expr(&mut self, depth: usize) -> Result<Expr, String> {
        let mut e = self.unary_expr(depth)?;
        while let Some(op) = match self.peek() {
            Some(Tok::Star) => Some(BinOp::Mul),
            Some(Tok::Slash) => Some(BinOp::Div),
            _ => None,
        } {
            self.pos += 1;
            let rhs = self.unary_expr(depth)?;
            e = Expr::Bin(Box::new(e), op, Box::new(rhs));
        }
        Ok(e)
    }

    /// Unary minus/plus binds looser than `^` on its left (`-2^2 = -(2^2) = -4`), while `^` allows
    /// unary operators in its exponent (`2^-3 = 2^(-3)`).
    fn unary_expr(&mut self, depth: usize) -> Result<Expr, String> {
        if depth > 50 {
            return Err("the expression nests too deeply".into());
        }
        match self.peek() {
            Some(Tok::Minus) => {
                self.pos += 1;
                Ok(Expr::Neg(Box::new(self.unary_expr(depth + 1)?)))
            }
            Some(Tok::Plus) => {
                self.pos += 1;
                self.unary_expr(depth + 1)
            }
            _ => self.power_expr(depth),
        }
    }

    fn power_expr(&mut self, depth: usize) -> Result<Expr, String> {
        if depth > 50 {
            return Err("the expression nests too deeply".into());
        }
        let base = self.primary(depth)?;
        if matches!(self.peek(), Some(Tok::Caret)) {
            self.pos += 1;
            let exp = self.unary_expr(depth + 1)?;
            return Ok(Expr::Bin(Box::new(base), BinOp::Pow, Box::new(exp)));
        }
        Ok(base)
    }

    fn primary(&mut self, depth: usize) -> Result<Expr, String> {
        if depth > 50 {
            return Err("the expression nests too deeply".into());
        }
        match self.peek().cloned() {
            Some(Tok::LParen) => {
                self.pos += 1;
                let e = self.or_expr(depth + 1)?;
                if !matches!(self.peek(), Some(Tok::RParen)) {
                    return Err("a parenthesis isn't closed".into());
                }
                self.pos += 1;
                Ok(e)
            }
            Some(Tok::Num(n)) => {
                self.pos += 1;
                Ok(Expr::Num(n))
            }
            Some(Tok::Layer(layer_name)) => {
                self.pos += 1;
                let band_idx = if matches!(self.peek(), Some(Tok::Dot)) {
                    self.pos += 1;
                    match self.peek().cloned() {
                        Some(Tok::Ident(word)) => {
                            self.pos += 1;
                            let rest = word.strip_prefix(['b', 'B']).filter(|r| !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()));
                            let Some(digits) = rest else {
                                return Err("bands are written b1, b2… (e.g. 'cover'.b2)".into());
                            };
                            let i: usize = digits.parse().map_err(|_| "bands are written b1, b2… (e.g. 'cover'.b2)".to_string())?;
                            if i == 0 {
                                return Err(format!("layer '{layer_name}' has no band 0"));
                            }
                            i - 1
                        }
                        _ => return Err("bands are written b1, b2… (e.g. 'cover'.b2)".into()),
                    }
                } else {
                    0
                };
                self.bind_layer(&layer_name, band_idx)
            }
            Some(Tok::Ident(name)) => {
                self.pos += 1;
                if matches!(self.peek(), Some(Tok::LParen)) {
                    return self.call(&name, depth + 1);
                }
                let lower = name.to_ascii_lowercase();
                if lower == "nodata" {
                    return Ok(Expr::NoData);
                }
                if matches!(lower.as_str(), "and" | "or" | "not") {
                    return Err(format!("unexpected '{name}' in the expression"));
                }
                if let Some(digits) = name.strip_prefix(['b', 'B']) {
                    if digits.is_empty() {
                        return Err("bands are written b1, b2…".into());
                    }
                    if digits.bytes().all(|b| b.is_ascii_digit()) {
                        let i: usize = digits.parse().map_err(|_| "bands are written b1, b2…".to_string())?;
                        if i == 0 || i > self.primary_bands {
                            return Err(format!("the raster has no band {i}"));
                        }
                        return Ok(Expr::Band(i - 1));
                    }
                }
                if is_known_band_math_fn(&lower) {
                    return Err(format!("{lower} is a function: write {lower}(…)"));
                }
                Err(unknown_band_math_name(&name))
            }
            Some(tok) => Err(format!("unexpected '{}' in the expression", tok.display())),
            None => Err("unexpected end of expression".into()),
        }
    }

    fn bind_layer(&mut self, layer: &str, band: usize) -> Result<Expr, String> {
        match &mut self.bind {
            LayerBind::Collect(refs) => {
                if !refs.iter().any(|r| r.layer.eq_ignore_ascii_case(layer) && r.band == band) {
                    refs.push(BandRef { layer: layer.to_string(), band });
                }
                Ok(Expr::Band(0))
            }
            LayerBind::Resolve { primary_name, primary_bands, extras } => {
                if let Some(idx) = extras.iter().position(|e| e.layer.eq_ignore_ascii_case(layer) && e.band == band) {
                    return Ok(Expr::Band(*primary_bands + idx));
                }
                if extras.iter().any(|e| e.layer.eq_ignore_ascii_case(layer)) {
                    return Err(format!("layer '{layer}' has no band {}", band + 1));
                }
                if primary_name.eq_ignore_ascii_case(layer) {
                    if band < *primary_bands {
                        return Ok(Expr::Band(band));
                    }
                    return Err(format!("layer '{layer}' has no band {}", band + 1));
                }
                Err(format!("no raster layer '{layer}'"))
            }
        }
    }

    fn call(&mut self, name: &str, depth: usize) -> Result<Expr, String> {
        let lower = name.to_ascii_lowercase();
        if lower == "nodata" {
            return Err("nodata takes no arguments".into());
        }
        if !is_known_band_math_fn(&lower) {
            return Err(unknown_band_math_name(name));
        }
        // Consume '('.
        self.pos += 1;
        let mut args = Vec::new();
        if !matches!(self.peek(), Some(Tok::RParen)) {
            loop {
                args.push(self.or_expr(depth)?);
                match self.peek() {
                    Some(Tok::Comma) => {
                        self.pos += 1;
                    }
                    Some(Tok::RParen) => break,
                    Some(tok) => return Err(format!("unexpected '{}' in the expression", tok.display())),
                    None => return Err("a parenthesis isn't closed".into()),
                }
            }
        }
        // Consume ')'.
        self.pos += 1;

        let unary = |f: UnaryFn, mut args: Vec<Expr>| -> Result<Expr, String> {
            if args.len() != 1 {
                return Err(format!("{lower} takes 1 argument, got {}", args.len()));
            }
            let Some(arg) = args.pop() else {
                return Err(format!("{lower} takes 1 argument, got 0"));
            };
            Ok(Expr::Unary(f, Box::new(arg)))
        };

        match lower.as_str() {
            "sqrt" => unary(UnaryFn::Sqrt, args),
            "abs" => unary(UnaryFn::Abs, args),
            "exp" => unary(UnaryFn::Exp, args),
            "ln" => unary(UnaryFn::Ln, args),
            "log10" => unary(UnaryFn::Log10, args),
            "round" => unary(UnaryFn::Round, args),
            "floor" => unary(UnaryFn::Floor, args),
            "ceil" => unary(UnaryFn::Ceil, args),
            "int" => unary(UnaryFn::Int, args),
            "isnull" => {
                if args.len() != 1 {
                    return Err(format!("isnull takes 1 argument, got {}", args.len()));
                }
                let Some(arg) = args.pop() else {
                    return Err("isnull takes 1 argument, got 0".into());
                };
                Ok(Expr::IsNull(Box::new(arg)))
            }
            "pow" => {
                if args.len() != 2 {
                    return Err(format!("pow takes 2 arguments, got {}", args.len()));
                }
                let mut it = args.into_iter();
                match (it.next(), it.next()) {
                    (Some(a), Some(b)) => Ok(Expr::Bin(Box::new(a), BinOp::Pow, Box::new(b))),
                    _ => Err("pow takes 2 arguments".into()),
                }
            }
            "setnull" => {
                if args.len() != 2 {
                    return Err(format!("setnull takes 2 arguments, got {}", args.len()));
                }
                let mut it = args.into_iter();
                match (it.next(), it.next()) {
                    (Some(c), Some(a)) => Ok(Expr::SetNull(Box::new(c), Box::new(a))),
                    _ => Err("setnull takes 2 arguments".into()),
                }
            }
            "con" => {
                if !(args.len() == 2 || args.len() == 3) {
                    return Err(format!("con takes 2 or 3 arguments, got {}", args.len()));
                }
                let mut it = args.into_iter();
                match (it.next(), it.next(), it.next()) {
                    (Some(c), Some(a), b) => Ok(Expr::Con(Box::new(c), Box::new(a), b.map(Box::new))),
                    _ => Err("con takes 2 or 3 arguments".into()),
                }
            }
            "min" => {
                if args.len() < 2 {
                    return Err(format!("min takes at least 2 arguments, got {}", args.len()));
                }
                Ok(Expr::Min(args))
            }
            "max" => {
                if args.len() < 2 {
                    return Err(format!("max takes at least 2 arguments, got {}", args.len()));
                }
                Ok(Expr::Max(args))
            }
            _ => Err(unknown_band_math_name(name)),
        }
    }
}

impl Expr {
    fn parse_collecting(s: &str, refs: &mut Vec<BandRef>) -> Result<Expr, String> {
        let toks = tokenize_expr(s)?;
        Parser { toks, pos: 0, primary_bands: usize::MAX, bind: LayerBind::Collect(refs) }.parse_all()
    }

    fn parse_with_extras<'a>(s: &str, primary_name: &'a str, bands: usize, extras: &'a [ExtraBand<'a>]) -> Result<Expr, String> {
        let toks = tokenize_expr(s)?;
        Parser { toks, pos: 0, primary_bands: bands, bind: LayerBind::Resolve { primary_name, primary_bands: bands, extras } }.parse_all()
    }

    /// Sets `read[i]` for every band `i` within it that the expression names.
    fn mark_bands(&self, read: &mut [bool]) {
        match self {
            Expr::Num(_) | Expr::NoData => {}
            Expr::Band(i) => {
                if let Some(r) = read.get_mut(*i) {
                    *r = true;
                }
            }
            Expr::Neg(e) | Expr::Not(e) | Expr::Unary(_, e) | Expr::IsNull(e) => e.mark_bands(read),
            Expr::Bin(a, _, b) | Expr::SetNull(a, b) => {
                a.mark_bands(read);
                b.mark_bands(read);
            }
            Expr::Min(all) | Expr::Max(all) => all.iter().for_each(|e| e.mark_bands(read)),
            Expr::Con(a, b, c) => {
                a.mark_bands(read);
                b.mark_bands(read);
                if let Some(c) = c {
                    c.mark_bands(read);
                }
            }
        }
    }

    fn eval(&self, v: &[f64]) -> f64 {
        match self {
            Expr::Num(x) => *x,
            Expr::NoData => f64::NAN,
            Expr::Band(i) => v.get(*i).copied().unwrap_or(f64::NAN),
            Expr::Neg(e) => {
                let x = e.eval(v);
                if x.is_finite() { -x } else { f64::NAN }
            }
            Expr::Not(e) => {
                let x = e.eval(v);
                if !x.is_finite() {
                    f64::NAN
                } else if x == 0.0 {
                    1.0
                } else {
                    0.0
                }
            }
            Expr::Bin(a, op, b) => {
                let (a, b) = (a.eval(v), b.eval(v));
                if !a.is_finite() || !b.is_finite() {
                    return f64::NAN;
                }
                match op {
                    BinOp::Add => a + b,
                    BinOp::Sub => a - b,
                    BinOp::Mul => a * b,
                    BinOp::Div => {
                        if b != 0.0 {
                            a / b
                        } else {
                            f64::NAN
                        }
                    }
                    BinOp::Pow => a.powf(b),
                    BinOp::Lt => {
                        if a < b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::Le => {
                        if a <= b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::Gt => {
                        if a > b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::Ge => {
                        if a >= b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::Eq => {
                        if a == b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::Ne => {
                        if a != b {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::And => {
                        if a != 0.0 && b != 0.0 {
                            1.0
                        } else {
                            0.0
                        }
                    }
                    BinOp::Or => {
                        if a != 0.0 || b != 0.0 {
                            1.0
                        } else {
                            0.0
                        }
                    }
                }
            }
            Expr::Unary(f, e) => {
                let x = e.eval(v);
                if !x.is_finite() {
                    return f64::NAN;
                }
                match f {
                    UnaryFn::Sqrt => x.sqrt(),
                    UnaryFn::Abs => x.abs(),
                    UnaryFn::Exp => x.exp(),
                    UnaryFn::Ln => x.ln(),
                    UnaryFn::Log10 => x.log10(),
                    UnaryFn::Round => x.round(),
                    UnaryFn::Floor => x.floor(),
                    UnaryFn::Ceil => x.ceil(),
                    UnaryFn::Int => x.trunc(),
                }
            }
            Expr::Min(args) => {
                let mut best = f64::INFINITY;
                for arg in args {
                    let x = arg.eval(v);
                    if !x.is_finite() {
                        return f64::NAN;
                    }
                    if x < best {
                        best = x;
                    }
                }
                best
            }
            Expr::Max(args) => {
                let mut best = f64::NEG_INFINITY;
                for arg in args {
                    let x = arg.eval(v);
                    if !x.is_finite() {
                        return f64::NAN;
                    }
                    if x > best {
                        best = x;
                    }
                }
                best
            }
            Expr::IsNull(e) => {
                if e.eval(v).is_finite() {
                    0.0
                } else {
                    1.0
                }
            }
            Expr::Con(cond, a, b) => {
                let c = cond.eval(v);
                if !c.is_finite() {
                    f64::NAN
                } else if c != 0.0 {
                    a.eval(v)
                } else {
                    b.as_ref().map_or(f64::NAN, |e| e.eval(v))
                }
            }
            Expr::SetNull(cond, a) => {
                let c = cond.eval(v);
                if !c.is_finite() || c != 0.0 { f64::NAN } else { a.eval(v) }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A mosaic of several pieces, whose rows don't end where the pieces do, on several threads: each
    /// cell is what the images over it give, worked out here one by one.
    #[test]
    fn an_aligned_mosaic_settles_each_cell_across_pieces() {
        let image = |cols: usize, rows: usize, seed: usize| {
            let v =
                (0..cols * rows).map(|i| if (i + seed).is_multiple_of(5) { -1.0 } else { ((i * 7 + seed * 131) % 251) as f32 }).collect();
            let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: -1.0 };
            let alpha = (0..cols * rows).map(|i| if (i / 3 + seed).is_multiple_of(11) { 0.0 } else { 1.0 }).collect();
            Raster::new("i", cols as u32, rows as u32, vec![v, alpha], gt, Crs::Epsg(32633), Some(-1.0), ColorHint::GrayAlpha, "Float32")
                .unwrap()
        };
        let (cols, rows) = (701, 403);
        let (a, b, c) = (image(701, 250, 1), image(300, 403, 2), image(99, 7, 3));
        let images = [(&a, (0, 100)), (&b, (401, 0)), (&c, (380, 200))];
        assert!(cols * rows > 4 * ALIGNED_PIECE && !ALIGNED_PIECE.is_multiple_of(cols));
        for overlap in [Overlap::Last, Overlap::Mean, Overlap::Min, Overlap::Max] {
            let Aligned { bands: out, rounded } = mosaic_aligned(&images, (cols, rows), 2, overlap).unwrap();
            assert_eq!(rounded, 0);
            for (band, i) in (0..2).flat_map(|b| (0..cols * rows).map(move |i| (b, i))) {
                let (col, row) = ((i % cols) as i64, (i / cols) as i64);
                let v: Vec<f32> = images
                    .iter()
                    .map(|(r, (x, y))| (r, col - *x as i64, row - *y as i64))
                    .filter(|(r, c, rr)| r.value(1, *c, *rr) == Some(1.0))
                    .filter_map(|(r, c, rr)| r.value(band, c, rr))
                    .collect();
                let want = match overlap {
                    _ if v.is_empty() => {
                        assert!(out[band][i].is_nan(), "{overlap:?}: band {band} at {col}, {row}");
                        continue;
                    }
                    Overlap::Last => v[v.len() - 1],
                    Overlap::Mean => (v.iter().map(|v| f64::from(*v)).sum::<f64>() / v.len() as f64) as f32,
                    Overlap::Min => v.iter().copied().fold(f32::INFINITY, f32::min),
                    Overlap::Max => v.iter().copied().fold(f32::NEG_INFINITY, f32::max),
                };
                assert_eq!(out[band][i], want, "{overlap:?}: band {band} at {col}, {row}");
            }
        }
        assert_eq!(mosaic_aligned(&[], (0, 5), 1, Overlap::Min).unwrap().bands, [Vec::<f32>::new()]);
    }

    /// Many images on one piece are stopped among them, not once they are all read.
    #[test]
    fn an_aligned_mosaic_looks_at_cancel_between_its_images() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("i", 256, 256, vec![vec![1.0; 1 << 16]], gt, Crs::Epsg(32633), None, ColorHint::Gray, "Float32").unwrap();
        let images = vec![(&r, (0, 0)); 200];
        let run = |control: &std::sync::Arc<crate::control::Control>| {
            crate::run_under("Mosaic", control, || mosaic_aligned(&images, (256, 256), 1, Overlap::Last).map(drop))
        };
        let counting = crate::control::Control::cancelled_at_look(u64::MAX);
        run(&counting).unwrap();
        assert!(counting.looked() > 3, "{}", counting.looked());
        // Its first look is before the piece, its second within: the third is the run's own, after.
        let control = crate::control::Control::cancelled_at_look(2);
        assert!(run(&control).unwrap_err().contains("cancelled"));
        assert_eq!(control.looked(), 3);
    }

    /// A grid in degrees leaves out a row centred past a pole and says where it starts or stops
    /// instead (#4592): at the top, a box reaching half a degree past the north pole; at the bottom,
    /// rows rounded up past the south one. A projected grid and one that fits are as they were, and
    /// a cell too large for any row to be centred within the poles gives one row centred on the pole.
    #[test]
    fn a_grid_in_degrees_leaves_out_rows_centred_past_a_pole() {
        let (w, h, top, note) = grid_over(&Extent::new(0.0, -10.0, 10.0, 90.5), 0.25, Crs::LonLat);
        assert_eq!((w, h, top), (40, 400, 90.0));
        assert_eq!(
            note.as_deref(),
            Some("the grid starts at 90°N, below the extent's 90.5°N, as a further row of 0.25° cells would be centred past the pole")
        );
        let (_, h, top, note) = grid_over(&Extent::new(-180.0, -90.0, 180.0, 90.0), 25.0, Crs::LonLat);
        assert_eq!((h, top), (7, 90.0));
        assert!(note.is_some_and(|n| n.starts_with("the grid stops at 85°S, short of the extent's 90°S")));
        assert_eq!(grid_over(&Extent::new(-180.0, -80.0, 180.0, 80.0), 10.0, Crs::LonLat), (36, 16, 80.0, None));
        assert_eq!(grid_over(&Extent::new(0.0, -1e7, 1e6, 1e7), 3e6, Crs::WebMercator), (1, 7, 1e7, None));
        // A global grid of 0.05° or 0.9° cells registered on their centres, named as the extent,
        // reaches half a cell past each pole: its rows centred on the poles are kept.
        for cell in [0.05, 0.9] {
            let e = Extent::new(-180.0 - cell / 2.0, -90.0 - cell / 2.0, 180.0 + cell / 2.0, 90.0 + cell / 2.0);
            let (_, h, top, note) = grid_over(&e, cell, Crs::LonLat);
            assert_eq!((h, top, note), ((180.0 / cell).round() as usize + 1, e.max_y, None), "{cell}");
        }
        // A cell so small that the rows to the south pole are past what `usize` holds: clamped, not
        // an overflow, and the grid is the extent's own (its size is refused by the callers). On a
        // 32-bit target that is already a cell of 1e-8°, over a grid of only 10 × 11.
        let (_, h, _, note) = grid_over(&Extent::new(0.0, 45.0, 1e-7, 45.000_000_1), 1e-8, Crs::LonLat);
        assert!((10..=11).contains(&h) && note.is_none(), "{h} {note:?}");
        let (w, h, _, note) = grid_over(&Extent::new(0.0, 0.0, 1.0, 1.0), 1e-300, Crs::LonLat);
        assert_eq!((w, h, note), (usize::MAX, usize::MAX, None));
        // Nor is the grid cut at the pole down to one row when every count is past it.
        assert_eq!(grid_over(&Extent::new(0.0, -90.5, 1e-20, 90.5), 1e-20, Crs::LonLat), (1, usize::MAX, 90.5, None));
        // An extent by a pole under a cell larger than it is high, whose one row would be centred
        // past the pole: it is centred on it, and covers the extent as far as the pole. What the
        // second one asks for past 90.5° is no place, and no tool passes such an extent.
        assert_eq!(grid_over(&Extent::new(0.0, -90.0, 10.0, -89.9), 1.0, Crs::LonLat), (10, 1, -89.5, None));
        assert_eq!(grid_over(&Extent::new(0.0, 89.9, 10.0, 90.6), 1.0, Crs::LonLat), (10, 1, 90.5, None));
        // A latitude that rounds to the equator is on neither side of it.
        assert_eq!((latitude(-1e-7), latitude(-1e-6)), ("0°N".to_string(), "0.000001°S".to_string()));
    }

    /// [`band_math_guarded`] on `threads` threads (none: as many as pay off).
    fn band_math_on(threads: Option<usize>, r: &Raster, expr: &str, undefined: &[Undefined]) -> Result<(Vec<f32>, usize, usize), String> {
        band_math_extras_on(threads, r, expr, undefined, &[])
    }

    /// Uncounted traversal used by the scalar/parallel equivalence regressions.
    fn terrain_on(
        threads: Option<usize>,
        r: &Raster,
        data: &[f32],
        zf: f64,
        ground: Option<&Extent>,
        f: impl Fn(f64, f64) -> f64 + Sync,
    ) -> Result<Vec<f32>, String> {
        terrain_counted_on(threads, r, data, zf, ground, None, TerrainMethod::Planar, true, f).map(|(pixels, _)| pixels)
    }

    /// A grid the machine can't hold is an error naming its size, not the end of the program
    /// (#1291); one it can is the size asked for.
    #[test]
    fn a_grid_too_large_to_hold_is_an_error() {
        let huge = 1usize << 31;
        assert_eq!(grid::<f32>(huge, huge).unwrap_err(), format!("not enough memory for a {huge} × {huge} raster"));
        assert!(new_band(usize::MAX, 2, 0.0f32).is_err_and(|e| e.starts_with("not enough memory")));
        assert_eq!(new_band(3, 2, NODATA), Ok(vec![NODATA; 6]));
        assert!(grid::<f64>(4, 5).is_ok_and(|g| g.is_empty() && g.capacity() >= 20));
    }

    /// A radius reaching far past the raster (the whole DEM's diagonal, as the command takes by
    /// default) counts only the raster's cells: a strip 6,000 cells long, seen from one end, is
    /// worked out, though the square the radius spans holds 144 million cells. So is a radius of
    /// more cells than an `i64` holds.
    #[test]
    fn a_viewshed_radius_past_the_raster_counts_only_its_cells() {
        let transform = GeoTransform { origin_x: 0.0, origin_y: 0.001, pixel_width: 0.001, pixel_height: -0.001 };
        let strip = Raster::new("strip", 6_000, 1, vec![vec![100.0; 6_000]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let (cx, _) = strip.cell_size_m();
        let vs = viewshed(&strip, 0, Coord::new(0.0005, 0.0005), 2.0, cx * 6_000.0, Heights::Nearest).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(vs.cells.len(), 6_000);
        // Every cell worked out (none left no-data): seen up to the horizon, hidden past it.
        assert!(vs.cells.iter().all(|v| *v == 1.0 || *v == 0.0), "every cell worked out");
        assert!(vs.cells.contains(&1.0) && vs.cells.contains(&0.0), "seen and hidden");
        // A radius of more cells than an i64 holds, on cells declared a millimetre wide.
        let tiny = GeoTransform { pixel_width: 1e-8, pixel_height: -1e-8, ..transform };
        let strip = Raster::new("strip", 50, 1, vec![vec![100.0; 50]], tiny, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let vs = viewshed(&strip, 0, Coord::new(5e-9, 0.001 - 5e-9), 2.0, 1e300, Heights::Nearest).unwrap_or_else(|e| panic!("{e}"));
        assert!(vs.cells.iter().all(|v| *v == 1.0), "{:?}", vs.cells);
    }

    /// A large-radius viewshed on a 1,000 × 1,000 DEM finishes cleanly on one thread and matches
    /// the analytical horizon on flat ground.
    #[test]
    fn large_radius_viewshed_finishes_on_one_thread() {
        let w = 1_000u32;
        let transform = GeoTransform { origin_x: 0.0, origin_y: 45.0, pixel_width: 0.0003, pixel_height: -0.0003 };
        let dem = Raster::new("dem", w, w, vec![vec![0.0; (w * w) as usize]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let middle = Coord::new(500.5 * 0.0003, 45.0 - 500.5 * 0.0003);
        let (cx, cy) = dem.cell_size_m();
        let vs = viewshed_on(Some(1), &dem, 0, middle, 10.0, 1e9, Heights::Bilinear).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(vs.cells.len(), (w * w) as usize);
        assert_eq!((vs.through_gaps, vs.read_nearest), (0, 0));
        // Flat ground, eye 10 m up: horizon at √(2·R′·10) ≈ 12.192 km.
        let horizon = (2.0 * SIGHT_RADIUS_M * 10.0).sqrt();
        let band = 1.5 * cx.max(cy);
        let (mut visible_in, mut hidden_out) = (0usize, 0usize);
        for row in 0..w as i64 {
            for col in 0..w as i64 {
                let d = ((col - 500) as f64 * cx).hypot((row - 500) as f64 * cy);
                if (d - horizon).abs() <= band {
                    continue;
                }
                let got = vs.cells[row as usize * w as usize + col as usize];
                if d < horizon {
                    assert_eq!(got, 1.0, "expected visible at ({col},{row}), d={d:.1} < {horizon:.1}");
                    visible_in += 1;
                } else {
                    assert_eq!(got, 0.0, "expected hidden at ({col},{row}), d={d:.1} > {horizon:.1}");
                    hidden_out += 1;
                }
            }
        }
        assert!(visible_in > 400_000 && hidden_out > 400_000, "{visible_in} in, {hidden_out} out");
    }

    /// `Heights::Nearest` selects the nearer predecessor without interpolating, while
    /// `Heights::Bilinear` interpolates between both predecessors. Also checks that in nearest
    /// mode an off-axis no-data cell does not taint cells whose nearer-predecessor chain avoids it.
    #[test]
    fn viewshed_nearest_and_bilinear_differ_on_off_axis_obstacle() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut data = vec![0.0f32; 4 * 3];
        data[1] = 100.0; // obstacle at (col=1, row=0)
        let dem =
            Raster::new("dem", 4, 3, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap_or_else(|e| panic!("{e}"));
        let obs = dem.transformer().to_lonlat(gt.to_world(0.5, 0.5)).unwrap_or_else(|| panic!("no obs"));
        let nearest = viewshed(&dem, 0, obs, 2.0, 10.0, Heights::Nearest).unwrap_or_else(|e| panic!("{e}"));
        let bilinear = viewshed(&dem, 0, obs, 2.0, 10.0, Heights::Bilinear).unwrap_or_else(|e| panic!("{e}"));
        // Target (col=3, row=2) at index 2*4 + 3 = 11: visible via nearest predecessors, hidden
        // when the 100 m obstacle at (1,0) is interpolated into the reference plane.
        assert_eq!(nearest.cells[2 * 4 + 3], 1.0, "nearest should see (3,2)");
        assert_eq!(bilinear.cells[2 * 4 + 3], 0.0, "bilinear should hide (3,2)");

        // Flat 10×7 DEM with a single no-data cell at (2,0): in nearest mode, (9,6)'s nearer-
        // predecessor chain avoids (2,0), so only the east-axis cells behind (2,0) count as
        // `through_gaps`, and `read_nearest` is 0.
        let gt_gap = GeoTransform { origin_x: 0.0, origin_y: 7.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut gap_data = vec![0.0f32; 10 * 7];
        gap_data[2] = -9999.0; // no-data at (col=2, row=0)
        let gap_dem = Raster::new("gap", 10, 7, vec![gap_data], gt_gap, Crs::WebMercator, Some(-9999.0), ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let obs_gap = gap_dem.transformer().to_lonlat(gt_gap.to_world(0.5, 0.5)).unwrap_or_else(|| panic!("no obs"));
        let near_gap = viewshed(&gap_dem, 0, obs_gap, 2.0, 20.0, Heights::Nearest).unwrap_or_else(|e| panic!("{e}"));
        let bili_gap = viewshed(&gap_dem, 0, obs_gap, 2.0, 20.0, Heights::Bilinear).unwrap_or_else(|e| panic!("{e}"));
        // In nearest mode, only cells whose nearer-predecessor chain crosses (2,0) count as
        // `through_gaps`, not the wide bilinear dependency cone (and `read_nearest` is always 0).
        assert_eq!(near_gap.read_nearest, 0);
        assert!(
            near_gap.through_gaps >= 7 && near_gap.through_gaps < bili_gap.through_gaps,
            "near={} bili={}",
            near_gap.through_gaps,
            bili_gap.through_gaps
        );
        assert!(bili_gap.read_nearest > 0);
    }

    /// Nearest-mode viewsheds on a narrow window refuse work past `MAX_VIEWSHED_WORK` in
    /// non-stoppable runs (before allocating the output raster), while bilinear mode completes.
    #[test]
    fn nearest_viewshed_refuses_work_past_cap_on_one_thread() {
        let (w, h) = (30_000u32, 2u32);
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let dem = Raster::new("narrow", w, h, vec![vec![0.0; (w * h) as usize]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let obs = dem.transformer().to_lonlat(gt.to_world(0.5, 0.5)).unwrap_or_else(|| panic!("no obs"));
        let err = viewshed_on(Some(1), &dem, 0, obs, 2.0, 1e6, Heights::Nearest).unwrap_err();
        assert!(err.contains("ray steps in nearest mode"), "{err}");
        let bili = viewshed_on(Some(1), &dem, 0, obs, 2.0, 1e6, Heights::Bilinear).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(bili.cells.len(), (w * h) as usize);
    }

    /// Visibility and `through_gaps` of cells within `max_radius` are invariant to increasing
    /// `max_radius` in both `Nearest` and `Bilinear` modes (regression test against perimeter-ray
    /// radius dependence on a 3×6 DEM with a 100 m obstacle at `(0,2)`, observer `(0,0)`, target
    /// `(1,4)` at radius 4.5 m vs 6 m).
    #[test]
    fn viewshed_visibility_is_invariant_to_max_radius() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 6.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut data = vec![0.0f32; 3 * 6];
        data[2 * 3] = 100.0; // obstacle at (col=0, row=2)
        let dem =
            Raster::new("dem", 3, 6, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap_or_else(|e| panic!("{e}"));
        let obs = dem.transformer().to_lonlat(gt.to_world(0.5, 0.5)).unwrap_or_else(|| panic!("no obs"));
        for heights in [Heights::Nearest, Heights::Bilinear] {
            let short = viewshed(&dem, 0, obs, 2.0, 4.5, heights).unwrap_or_else(|e| panic!("{e}"));
            let long = viewshed(&dem, 0, obs, 2.0, 6.0, heights).unwrap_or_else(|e| panic!("{e}"));
            let target = 4 * 3 + 1; // (col=1, row=4), distance sqrt(17) ≈ 4.12 m <= 4.5 m
            assert_ne!(short.cells[target].to_bits(), NODATA.to_bits(), "{heights:?}: target should be within 4.5 m");
            assert_eq!(short.cells[target], long.cells[target], "{heights:?}: target visibility must not depend on max_radius");
            for (idx, (&s, &l)) in short.cells.iter().zip(long.cells.iter()).enumerate() {
                if s.to_bits() != NODATA.to_bits() {
                    assert_eq!(s.to_bits(), l.to_bits(), "{heights:?}: cell {idx} changed with max_radius");
                }
            }
        }

        // Also check `through_gaps` invariance when the obstacle is no-data instead of terrain.
        let mut gap_data = vec![0.0f32; 3 * 6];
        gap_data[2 * 3] = -9999.0; // no-data at (col=0, row=2)
        let gap_dem = Raster::new("gap", 3, 6, vec![gap_data], gt, Crs::WebMercator, Some(-9999.0), ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        for heights in [Heights::Nearest, Heights::Bilinear] {
            let short = viewshed(&gap_dem, 0, obs, 2.0, 4.5, heights).unwrap_or_else(|e| panic!("{e}"));
            let long = viewshed(&gap_dem, 0, obs, 2.0, 6.0, heights).unwrap_or_else(|e| panic!("{e}"));
            assert!(
                long.through_gaps >= short.through_gaps,
                "{heights:?}: longer radius must not lose through_gaps ({} vs {})",
                short.through_gaps,
                long.through_gaps
            );
            for (idx, (&s, &l)) in short.cells.iter().zip(long.cells.iter()).enumerate() {
                if s.to_bits() != NODATA.to_bits() {
                    assert_eq!(s.to_bits(), l.to_bits(), "{heights:?}: gap cell {idx} changed with max_radius");
                }
            }
        }
    }

    /// Progress is reported and reaches completion even on 1-row and 1-column rasters (where there
    /// are no quadrants) as well as multi-row rasters.
    #[test]
    fn viewshed_progress_advances_on_single_row_and_multi_row_rasters() {
        for heights in [Heights::Nearest, Heights::Bilinear] {
            for (w, h, col, row) in [(20u32, 1u32, 0.5, 0.5), (1u32, 20u32, 0.5, 0.5), (15u32, 15u32, 7.5, 7.5)] {
                let gt = GeoTransform { origin_x: 0.0, origin_y: h as f64, pixel_width: 1.0, pixel_height: -1.0 };
                let dem =
                    Raster::new("dem", w, h, vec![vec![0.0; (w * h) as usize]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32")
                        .unwrap_or_else(|e| panic!("{e}"));
                let obs = dem.transformer().to_lonlat(gt.to_world(col, row)).unwrap_or_else(|| panic!("no obs"));
                let ctrl = crate::control::Control::new();
                let _installed = crate::control::install(Some(ctrl.clone()));
                let _vs = viewshed_on(Some(1), &dem, 0, obs, 2.0, 50.0, heights).unwrap_or_else(|e| panic!("{e}"));
                let prog = ctrl.progress();
                assert!(matches!(prog, Some((done, total)) if total > 0 && done == total), "{heights:?} {w}x{h}: {prog:?}");
            }
        }
    }

    /// Covers the `use_sq == false` overflow-guard path and `viewshed_row_reach` when cell sizes
    /// are near 1e150 m and radii are near 1e150–1e155 m (where `dx * dx` would overflow `f64`).
    #[test]
    fn viewshed_overflow_guard_handles_huge_cell_sizes_and_radius() {
        // Centred on latitude 0° with 1e146° cells so cell_size_ground_m() is ~1.11e151 m,
        // putting `max_dc * cx` above 1e150 (`use_sq == false`) without overflowing `d * (d * inv_2r)`.
        let cell_deg = 1e146;
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.5 * cell_deg, pixel_width: cell_deg, pixel_height: -cell_deg };
        let dem = Raster::new("huge", 5, 5, vec![vec![0.0; 25]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let (cx, cy) = dem.cell_size_ground_m();
        assert!(cx >= 1e150 && cy >= 1e150, "expected huge ground cells: ({cx:e}, {cy:e})");
        let obs = Coord::new(2.5 * cell_deg, 0.0); // center cell (2, 2)

        // Radius 1e155 covers the whole 5×5 grid: the observer and its 8 immediate neighbours are
        // visible (no intervening cell), while the 16 outer-ring cells are hidden behind curvature.
        for heights in [Heights::Nearest, Heights::Bilinear] {
            let full = viewshed(&dem, 0, obs, 2.0, 1e155, heights).unwrap_or_else(|e| panic!("{e}"));
            let visible = full.cells.iter().filter(|v| **v == 1.0).count();
            let hidden = full.cells.iter().filter(|v| **v == 0.0).count();
            assert_eq!((visible, hidden), (9, 16), "{heights:?}: expected 9 visible and 16 hidden on 5x5 huge-cell DEM");
        }

        // Radius 1.5 * max(cx, cy) covers only the observer and its 8 immediate neighbours
        // (diagonal ~1.414 * cell <= 1.5 * cell < 2 * cell), leaving the 16 outer cells NODATA.
        let partial = viewshed(&dem, 0, obs, 2.0, 1.5 * cx.max(cy), Heights::Bilinear).unwrap_or_else(|e| panic!("{e}"));
        let vis_p = partial.cells.iter().filter(|v| **v == 1.0).count();
        let nd_p = partial.cells.iter().filter(|v| v.to_bits() == NODATA.to_bits()).count();
        assert_eq!((vis_p, nd_p), (9, 16), "expected 9 visible and 16 nodata at partial huge radius");
    }

    /// Viewshed rows made on several threads see what one thread sees (#1252), with the radius
    /// inside the raster and reaching past its edges, with nearest and bilinear heights.
    #[test]
    fn viewshed_on_several_threads_is_viewshed_on_one() {
        let (w, h) = (90u32, 70u32);
        let data = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                if i % 97 == 5 { -9999.0 } else { 300.0 + 40.0 * (x * 0.21).sin() * (y * 0.17).cos() + 25.0 * ((x + y) * 0.4).sin() }
            })
            .collect();
        let transform = GeoTransform { origin_x: 0.0, origin_y: 45.0, pixel_width: 0.0003, pixel_height: -0.0003 };
        let dem = Raster::new("dem", w, h, vec![data], transform, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        // Visible, hidden and no-data cells, as one thread gives them, pinned to exact counts,
        // plus bit-identical multi-thread parity.
        for (at, radius, expected) in
            [(Coord::new(0.012, 44.990), 500.0, [207, 775, 5318]), (Coord::new(0.003, 44.985), 5_000.0, [185, 6050, 65])]
        {
            let one_run = viewshed_on(Some(1), &dem, 0, at, 2.0, radius, Heights::Nearest).unwrap_or_else(|e| panic!("{e}"));
            // Cells seen across the DEM's no-data cells are counted; nearest heights read no
            // neighbours, so none falls back.
            assert!(one_run.through_gaps > 0 && one_run.read_nearest == 0, "radius {radius}: {}", one_run.through_gaps);
            let one = &one_run.cells;
            let counts = [1.0, 0.0, NODATA].map(|k| one.iter().filter(|v| v.to_bits() == k.to_bits()).count());
            assert_eq!(counts, expected, "radius {radius}: {counts:?}");
            // Bilinear heights read next to the no-data cells, so some cells take a nearest height.
            let bilinear = viewshed_on(Some(1), &dem, 0, at, 2.0, radius, Heights::Bilinear).unwrap_or_else(|e| panic!("{e}"));
            assert!(bilinear.through_gaps > 0 && bilinear.read_nearest > 0, "radius {radius}: {}", bilinear.read_nearest);
            for threads in [2, 7, 16] {
                for (heights, one_run) in [(Heights::Nearest, &one_run), (Heights::Bilinear, &bilinear)] {
                    let many = viewshed_on(Some(threads), &dem, 0, at, 2.0, radius, heights).unwrap_or_else(|e| panic!("{e}"));
                    let what = format!("{heights:?}, {threads} threads, radius {radius}");
                    assert_eq!((many.through_gaps, many.read_nearest), (one_run.through_gaps, one_run.read_nearest), "{what}");
                    let bits = |c: &[f32]| c.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
                    assert_eq!(bits(&one_run.cells), bits(&many.cells), "{what}");
                }
            }
        }
    }

    /// k-means classes made on several threads are those made on one (#1252), no-data pixels
    /// included.
    #[test]
    fn kmeans_on_several_threads_is_kmeans_on_one() {
        let (w, h) = (240u32, 180u32);
        let n = (w * h) as usize;
        let band = |k: usize| (0..n).map(|i| if i % 97 == 0 { -9999.0 } else { ((i * (5 + k) + i / 240 * 11) % 200) as f32 }).collect();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 180.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r =
            Raster::new("k", w, h, vec![band(0), band(1), band(2)], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let bits = |v: Vec<f32>| v.into_iter().map(f32::to_bits).collect::<Vec<_>>();
        let one = bits(kmeans_on(Some(1), &r, &[0, 1, 2], 7, 10).unwrap());
        assert_eq!(one, bits(kmeans_on(Some(4), &r, &[0, 1, 2], 7, 10).unwrap()));
        assert!(one.contains(&NODATA.to_bits()) && one.contains(&7.0f32.to_bits()));
        // A cancelled run gives no classes.
        let run = crate::control::Control::new();
        run.cancel();
        let _installed = crate::control::install(Some(run));
        assert_eq!(kmeans_on(Some(4), &r, &[0, 1, 2], 7, 10).unwrap_err(), crate::control::CANCELLED);
        drop(_installed);
        // Cancellation inside the k-means iteration loop stops before assigning rows.
        let mid = crate::control::Control::cancelled_at_look(3);
        let _installed = crate::control::install(Some(mid.clone()));
        assert_eq!(kmeans_on(Some(1), &r, &[0, 1, 2], 7, 10).unwrap_err(), crate::control::CANCELLED);
        assert_eq!(mid.looked(), 3);
    }

    #[test]
    fn kmeans_seed_sort_treats_negative_and_positive_zero_as_equal() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let band0 = vec![0.0, 0.0, 0.0, 0.0, 0.0, -0.0, -0.0, -0.0];
        let band1 = vec![0.0, 1.0, 2.0, 3.0, 4.0, 5.0, 6.0, 7.0];
        let r = Raster::new("zeros", 8, 1, vec![band0, band1], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let classes = kmeans_on(Some(1), &r, &[0, 1], 2, 1).unwrap();
        assert_eq!(classes, vec![1.0, 1.0, 1.0, 1.0, 1.0, 2.0, 2.0, 2.0]);
    }

    #[test]
    fn resumable_zone_window_bounds_and_projection_budget() {
        use std::cell::Cell;
        let transform = GeoTransform { origin_x: 0., origin_y: 100., pixel_width: 1., pixel_height: -1. };
        let extent = Extent::new(0., 0., 100., 100.);
        for interior in [false, true] {
            let mut cursor = WindowProjection::new(transform, (128, 128), extent, interior, false);
            let calls = Cell::new(0usize);
            let project = |c: Coord| {
                calls.set(calls.get() + 1);
                (!(c.x == 50. && c.y == 50.)).then_some(c)
            };
            let mut turns = 0;
            let result = loop {
                let before = calls.get();
                let result = cursor.step(project);
                assert!(calls.get() - before <= 32);
                turns += 1;
                assert!(turns < 4096);
                if let Some(result) = result {
                    break result;
                }
            };
            assert!(turns > 1);
            assert!(calls.get() > 260, "adaptive edge projection must also be sliced");
            assert_eq!(result, if interior { (0..128, 0..128) } else { (0..102, 0..102) });
        }
    }

    #[test]
    fn zone_overlap_preflight_runs_once_per_later_part_across_cell_batches() {
        let r = Raster::new(
            "zone",
            16,
            16,
            vec![(0..256).map(|i| if i == 17 { f32::NAN } else { (i as f32 / 7.).sin() * 1000. }).collect()],
            GeoTransform { origin_x: 0., origin_y: 16., pixel_width: 1., pixel_height: -1. },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let rect =
            |x0, y0, x1, y1| vec![vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]];
        let parts = vec![rect(0., 4., 12., 16.), rect(1., 4., 13., 16.), rect(15.4, 0.4, 15.6, 0.6)];
        let mut setup = ZonalSetup::new(&r, Crs::LonLat).unwrap();
        for part in &parts {
            let extent = part.iter().flatten().fold(Extent::EMPTY, |mut e, c| {
                e.expand(*c);
                e
            });
            setup.push(extent, part.iter().map(Vec::len).sum());
        }
        while !setup.prepare_step() {}
        let mut piece = ZonalPiece::new(&r, &setup, 0..16).unwrap();
        let mut preflights = 0;
        while !piece.step_with(&r, &setup, &parts, (&r.transform, (0, 0)), &|_, _| false, || preflights += 1).unwrap() {}
        assert_eq!(preflights, 2, "part zero needs no preflight; later parts reuse theirs across batches");
        let made = piece.finish().unwrap();
        let borrowed: Vec<_> = parts.iter().map(Vec::as_slice).collect();
        let zone = ZoneIn::new(&r, Crs::LonLat).unwrap();
        let expected = sums_under_rows(
            &r,
            &zone,
            &[0],
            &borrowed,
            (0..16, Some((&r.transform, (0, 0)))),
            |col, row| zone_sample(&r, &[0], &|_, _| false, col, row),
            |_| Ok::<(), String>(()),
        )
        .unwrap();
        assert_eq!(made.1, 156);
        assert_eq!((made.1, made.2), (expected.1, expected.2));
        assert_eq!(made.0.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), expected.0.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn streamed_zone_totals_are_bitwise_identical_with_one_or_several_threads() {
        let size = 128u32;
        let bands = (0..2)
            .map(|band| {
                (0..size * size)
                    .map(|i| if i == 17 { f32::NAN } else { ((i as f32 / 7. + band as f32).sin() * 1000.) + i as f32 / 11. })
                    .collect()
            })
            .collect();
        let r = Raster::new(
            "zone",
            size,
            size,
            bands,
            GeoTransform { origin_x: 10., origin_y: 45., pixel_width: 0.001, pixel_height: -0.001 },
            Crs::LonLat,
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let parts = vec![vec![vec![
            Coord::new(10., 45.),
            Coord::new(10.128, 45.),
            Coord::new(10.128, 44.872),
            Coord::new(10., 44.872),
            Coord::new(10., 45.),
        ]]];
        let rows = (0..size).step_by(32).map(|start| start..(start + 32).min(size)).collect::<Vec<_>>();
        let mut setup = ZonalSetup::new(&r, Crs::LonLat).unwrap();
        for part in &parts {
            let mut e = Extent::EMPTY;
            for c in part.iter().flatten() {
                e.expand(*c);
            }
            setup.push(e, part.iter().map(Vec::len).sum());
        }
        while !setup.prepare_step() {}
        let (one, n, rounded_one) = setup.sums_on(&r, &parts, (&r.transform, (0, 0)), (&rows, 1), &|_, _| false).unwrap();
        let (many, m, rounded_many) = setup.sums_on(&r, &parts, (&r.transform, (0, 0)), (&rows, 2), &|_, _| false).unwrap();
        // The original whole-row reducer is an independent oracle for chunk boundaries
        // and summation order; the shared setup must preserve its exact floating-point bits.
        let borrowed: Vec<_> = parts.iter().map(Vec::as_slice).collect();
        let zone = ZoneIn::new(&r, Crs::LonLat).unwrap();
        let mut expected = [0.; 2];
        for rows in &rows {
            let (values, _, _) = sums_under_rows(
                &r,
                &zone,
                &[0, 1],
                &borrowed,
                (rows.clone(), Some((&r.transform, (0, 0)))),
                |col, row| zone_sample(&r, &[0, 1], &|_, _| false, col, row),
                |_| Ok::<(), String>(()),
            )
            .unwrap();
            for (sum, value) in expected.iter_mut().zip(values) {
                *sum += value;
            }
        }
        assert_eq!(one.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), expected.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
        assert_eq!(n, 16383);
        assert_eq!(m, n);
        assert_eq!((rounded_one, rounded_many), (0, 0));
        assert_eq!(one.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), many.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    }

    /// Zonal means test only the cells in their zone's window (#1252), and give what testing
    /// every cell gives, to the bit: on a longitude/latitude raster and a projected one, with a
    /// hole cut out (and one reaching past its outer ring, which counts nowhere), slanted edges,
    /// and edges through cell centres.
    #[test]
    fn zonal_means_are_those_of_testing_every_cell() {
        // Every cell tested, its centre in longitude/latitude, as zonal means did.
        let every_cell = |r: &Raster, rings: &[Vec<Coord>]| {
            let (mut sums, mut n) = ([0.0f64; 2], 0usize);
            for row in 0..r.height {
                for col in 0..r.width {
                    let Some(ll) = r.transformer().to_lonlat(r.transform.to_world(f64::from(col) + 0.5, f64::from(row) + 0.5)) else {
                        continue;
                    };
                    if rustgis_data::geometry::polygon_contains(rings, ll) {
                        for (b, s) in sums.iter_mut().enumerate() {
                            *s += f64::from(r.value(b, i64::from(col), i64::from(row)).unwrap());
                        }
                        n += 1;
                    }
                }
            }
            (n > 0).then(|| (sums.iter().map(|s| (s / n as f64).to_bits()).collect::<Vec<_>>(), n))
        };
        let ring = |pts: &[(f64, f64)]| pts.iter().map(|&(x, y)| Coord::new(x, y)).collect::<Vec<_>>();
        let (w, h) = (400u32, 300u32);
        let band = |k: u32| (0..w * h).map(|i| ((i * (3 + k) + i / w * 7) % 251) as f32 + 0.25 * k as f32).collect::<Vec<f32>>();
        let lonlat = GeoTransform { origin_x: 7.0, origin_y: 47.0, pixel_width: 0.0037, pixel_height: -0.0029 };
        let merc = GeoTransform { origin_x: 780_000.0, origin_y: 5_950_000.0, pixel_width: 410.0, pixel_height: -390.0 };
        let rasters = [
            Raster::new("lonlat", w, h, vec![band(0), band(1)], lonlat, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap(),
            Raster::new("merc", w, h, vec![band(0), band(1)], merc, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap(),
        ];
        let zones = [
            vec![
                ring(&[(7.11, 46.31), (7.93, 46.45), (8.21, 46.88), (7.37, 46.97), (7.05, 46.62)]),
                ring(&[(7.51, 46.61), (7.77, 46.63), (7.71, 46.79), (7.49, 46.74)]),
            ],
            // A hole reaching past its outer ring.
            vec![ring(&[(7.2, 46.3), (7.8, 46.3), (7.8, 46.8), (7.2, 46.8)]), ring(&[(7.6, 46.6), (8.0, 46.6), (8.0, 46.9), (7.6, 46.9)])],
            // Edges through rows' and columns' centres (on the longitude/latitude grid).
            vec![ring(&[
                (7.0 + 0.0037 * 20.5, 47.0 - 0.0029 * 30.5),
                (7.0 + 0.0037 * 90.5, 47.0 - 0.0029 * 30.5),
                (7.0 + 0.0037 * 90.5, 47.0 - 0.0029 * 80.5),
                (7.0 + 0.0037 * 20.5, 47.0 - 0.0029 * 80.5),
            ])],
        ];
        for r in &rasters {
            for (z, rings) in zones.iter().enumerate() {
                let got = zonal_means(r, &[0, 1], rings).unwrap().map(|(m, n)| (m.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), n));
                let want = every_cell(r, rings);
                assert!(want.as_ref().is_some_and(|(_, n)| *n > 100), "{} zone {z}: {want:?}", r.name);
                assert_eq!(got, want, "{} zone {z}", r.name);
            }
        }
        // A wide zone on a polar raster (EPSG:3031): its outer side, the parallel at 60° S, is
        // a circle on the grid, and the raster's 100 m cells straddle it where it reaches
        // furthest, between two of the side's first samples.
        let polar = Crs::Epsg(3031);
        let top = polar.transformer().unwrap().from_lonlat(Coord::new(-0.06, -60.0)).unwrap();
        let gt = GeoTransform { origin_x: top.x - 20_000.0, origin_y: top.y + 15_000.0, pixel_width: 100.0, pixel_height: -100.0 };
        let r = Raster::new("polar", w, h, vec![band(0), band(1)], gt, polar, None, ColorHint::Gray, "Float32").unwrap();
        let wide = vec![ring(&[(-61.0, -70.0), (59.0, -70.0), (59.0, -60.0), (-61.0, -60.0)])];
        let got = zonal_means(&r, &[0, 1], &wide).unwrap().map(|(m, n)| (m.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), n));
        let want = every_cell(&r, &wide);
        assert!(want.as_ref().is_some_and(|(_, n)| *n > 1000 && *n < (w * h) as usize), "{want:?}");
        assert_eq!(got, want, "polar");
        // A zone off the raster has none.
        assert!(zonal_means(&rasters[0], &[0, 1], &[ring(&[(20.0, 10.0), (21.0, 10.0), (21.0, 11.0)])]).unwrap().is_none());
        // Under a control cancelled once it starts, a zone stops between rows (#1562).
        let control = crate::control::Control::cancelled_once_started();
        let res = crate::run_under("Zone", &control, || zonal_means(&rasters[0], &[0, 1], &zones[0]).map_err(String::from));
        assert!(res.is_err() && control.looked() > 0, "{res:?}, looked {}", control.looked());
    }

    /// The single passes the Analysis pane runs on a thread stop when their run is cancelled
    /// (#1291 step 3), and count their progress otherwise.
    #[test]
    fn single_passes_stop_when_cancelled() {
        let (w, h) = (300u32, 200u32);
        let data: Vec<f32> = (0..w * h).map(|i| (i % 97) as f32).collect();
        let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.001, pixel_height: -0.001 };
        let r = Raster::new("r", w, h, vec![data.clone(), data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let square = vec![vec![Coord::new(10.01, 45.9), Coord::new(10.05, 45.9), Coord::new(10.05, 45.95), Coord::new(10.01, 45.95)]];
        let polygons = vec![("a".to_string(), square.clone()), ("b".to_string(), square)];
        let means = [(1.0, vec![10.0, 10.0]), (2.0, vec![60.0, 60.0])];
        let ranges = [(0.0, 50.0, 1.0), (50.0, 100.0, 2.0)];
        let passes = |r: &Raster| -> Vec<Result<usize, String>> {
            vec![
                remap(r, 0, &ranges, false).map(|v| v.cells.len()),
                weighted_overlay(&[(r.bands[0].data.clone(), 1.0)]).map(|v| v.len()),
                classify_min_distance(r, &[0, 1], &means).map(|v| v.len()),
                class_means(r, &[0, 1], &polygons).map(|c| c.len()),
                mosaic(&[r], &r.extent(), 0.001, (w as usize, h as usize), 2, true, Crs::LonLat).map(|b| b.len()),
            ]
        };
        let run = crate::control::Control::new();
        {
            let _installed = crate::control::install(Some(run.clone()));
            for (i, done) in passes(&r).into_iter().enumerate() {
                assert!(done.is_ok(), "pass {i}: {done:?}");
                let (n, total) = run.progress().unwrap();
                assert!(total > 0 && n == total, "pass {i}: {n} of {total}");
            }
        }
        run.cancel();
        let _installed = crate::control::install(Some(run));
        for (i, done) in passes(&r).into_iter().enumerate() {
            assert_eq!(done, Err(crate::control::CANCELLED.to_string()), "pass {i}");
        }
        // So is a band copied as it is, its grid being the target's.
        assert_eq!(resample_to(&r, 0, &r).unwrap_err(), crate::control::CANCELLED);
        // The class means equal the zonal means they are made of.
        let _none = crate::control::install(None);
        let c = class_means(&r, &[0, 1], &polygons[..1]).unwrap();
        assert_eq!(Some((c[0].1.clone(), c[0].2)), zonal_means(&r, &[0, 1], &polygons[0].1).unwrap());
    }

    /// Class means summed from rows of a raster cut unevenly, each polygon's window found on its
    /// whole grid from an overview of it, are the whole raster's to the last bit (#2865): values
    /// whose sums depend on their order, a no-data cell, polygons crossing the raster's edges, a
    /// class made of two polygons, one outside the raster, and rings in another system.
    #[test]
    fn class_means_by_rows_are_the_whole_rasters() {
        let (w, h) = (37u32, 29u32);
        let gt = GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.01, pixel_height: -0.01 };
        let band = |k: f32| -> Vec<f32> { (0..w * h).map(|i| ((i as f32 * 0.137 + k).sin() * 1000.3) + (i % 7) as f32 * 1e-3).collect() };
        let (mut b0, mut b1) = (band(0.0), band(0.5));
        // A no-data cell under the first polygon: its pixel isn't counted.
        b1[(5 * w + 3) as usize] = -9999.0;
        // Three cells down a column whose sum is 0 in the rows' order, 1 in any other or with the
        // rows cut between them summed apart: 1 + 2^60 is 2^60 in a double.
        for (row, v) in [(10u32, 1.0f32), (11, 2f32.powi(60)), (12, -(2f32.powi(60)))] {
            b0[(row * w + 20) as usize] = v;
        }
        let r = Raster::new("r", w, h, vec![b0, b1], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        // An overview of it, on the same ground.
        let (ow, oh) = (w.div_ceil(2), h.div_ceil(2));
        let ogt = GeoTransform {
            pixel_width: gt.pixel_width * f64::from(w) / f64::from(ow),
            pixel_height: gt.pixel_height * f64::from(h) / f64::from(oh),
            ..gt
        };
        let coarse =
            Raster::new("o", ow, oh, vec![vec![1.0; (ow * oh) as usize]; 2], ogt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32")
                .unwrap();
        let ring = |pts: &[(f64, f64)]| vec![pts.iter().map(|&(x, y)| Coord::new(x, y)).collect::<Vec<_>>()];
        let lonlat = vec![
            ("a".to_string(), ring(&[(9.95, 45.99), (10.08, 45.97), (10.02, 45.90)])),
            ("b".to_string(), ring(&[(10.15, 45.75), (10.30, 45.75), (10.30, 45.65), (10.15, 45.65)])),
            ("a".to_string(), ring(&[(10.20, 45.95), (10.24, 45.95), (10.24, 45.91), (10.20, 45.91)])),
            ("c".to_string(), ring(&[(20.0, 10.0), (21.0, 10.0), (21.0, 11.0)])),
            ("z".to_string(), ring(&[(10.202, 45.872), (10.208, 45.872), (10.208, 45.898), (10.202, 45.898)])),
        ];
        let mercator = Crs::Epsg(3857);
        let to = mercator.transformer().unwrap();
        let projected: Vec<(String, Vec<Vec<Coord>>)> = lonlat
            .iter()
            .map(|(k, rings)| (k.clone(), rings.iter().map(|ring| ring.iter().map(|c| to.from_lonlat(*c).unwrap()).collect()).collect()))
            .collect();
        let bits = |c: Vec<(String, Vec<f64>, usize)>| {
            c.into_iter().map(|(k, m, n)| (k, m.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), n)).collect::<Vec<_>>()
        };
        // A polygon beside the raster, under its rows but east of its columns, widens no window.
        let beside = vec![lonlat[1].clone(), ("e".to_string(), ring(&[(11.0, 45.8), (11.1, 45.8), (11.1, 45.9), (11.0, 45.9)]))];
        let window = |p: &[(String, Vec<Vec<Coord>>)]| ClassMeans::on_grid(&coarse, &gt, (w, h), Crs::LonLat, &[0, 1], p).unwrap().window();
        assert_eq!(window(&beside), window(&beside[..1]));
        for (from, polygons) in [(Crs::LonLat, &lonlat), (mercator, &projected)] {
            let whole = bits(class_means_in(&r, from, &[0, 1], polygons).unwrap());
            assert_eq!(whole.iter().map(|c| c.0.as_str()).collect::<Vec<_>>(), ["a", "b", "z"], "{from:?}: {whole:?}");
            assert_eq!(whole.get(2).map(|z| (z.1[0], z.2)), Some((0f64.to_bits(), 3)), "{from:?}: the column's sum in its rows' order");
            for cuts in [vec![1u32, 5, 7, 3], vec![2], vec![11], vec![12], vec![h]] {
                let mut means = ClassMeans::on_grid(&coarse, &gt, (w, h), from, &[0, 1], polygons).unwrap();
                let (_, rows) = means.window();
                let (mut r0, mut i) = (rows.start, 0);
                while r0 < rows.end {
                    let r1 = (r0 + cuts.get(i).copied().unwrap_or(4)).min(rows.end);
                    let data = r.bands.iter().map(|b| b.data[(r0 * w) as usize..(r1 * w) as usize].to_vec()).collect();
                    let part_gt = GeoTransform { origin_y: gt.origin_y + f64::from(r0) * gt.pixel_height, ..gt };
                    let part = Raster::new("p", w, r1 - r0, data, part_gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
                    means.add(&part, (0, r0), &gt).unwrap();
                    (r0, i) = (r1, i + 1);
                }
                assert_eq!(bits(means.means()), whole, "{from:?}, cut {cuts:?}");
            }
        }
    }

    /// Band math and per-cell rows made on several threads give the same cells, bit for bit, as
    /// one thread (#1252): no-data, NaN and values that come out non-finite included.
    #[test]
    fn band_math_and_per_cell_on_several_threads_are_on_one() {
        let (w, h) = (173u32, 61u32);
        let band = |k: f32| -> Vec<f32> {
            (0..w * h)
                .map(|i| match i % 97 {
                    0 => NODATA,
                    1 => f32::NAN,
                    _ => ((i % w) as f32 * 0.31 + (i / w) as f32 * 0.7 + k).sin() * 50.0,
                })
                .collect()
        };
        let gt = GeoTransform { origin_x: 7.0, origin_y: 47.0, pixel_width: 0.001, pixel_height: -0.001 };
        let r =
            Raster::new("m", w, h, vec![band(0.0), band(1.5), band(3.0)], gt, Crs::LonLat, Some(NODATA as f64), ColorHint::Gray, "Float32")
                .unwrap();
        let bits = |v: &[f32]| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>();
        for expr in ["(b1 - b2) / (b1 + b2)", "b3 * 2 + 1 / b1"] {
            let one = band_math_on(Some(1), &r, expr, &[]).unwrap().0;
            for threads in [2, 7, 16] {
                assert_eq!(bits(&band_math_on(Some(threads), &r, expr, &[]).unwrap().0), bits(&one), "{expr}, {threads} threads");
            }
        }
        let f = |c: i64, row: i64| (c % 5 != 0).then(|| r.value(1, c, row).map(|v| f64::from(v) / ((c - row) as f64))).flatten();
        let one = per_cell_on(Some(1), &r, 1, f).unwrap();
        assert!(one.contains(&NODATA) && one.iter().any(|v| *v != NODATA));
        for threads in [2, 7, 16] {
            assert_eq!(bits(&per_cell_on(Some(threads), &r, 1, f).unwrap()), bits(&one), "{threads} threads");
        }
    }

    /// Over flat ground the horizon is where visible light puts it: √(2 · 7/6 R · h), 12.2 km
    /// for an eye 10 m up, as `gdal_viewshed` sees it. The radio waves' 4/3 Earth puts it at 13.0 km.
    #[test]
    fn viewshed_and_line_of_sight_see_the_horizon_of_visible_light() {
        // Sea level on the equator: three rows of 140 cells, 111 m wide.
        let (w, h) = (140u32, 3u32);
        let transform = GeoTransform { origin_x: 0.0, origin_y: 0.0015, pixel_width: 0.001, pixel_height: -0.001 };
        let flat = Raster::new("flat", w, h, vec![vec![0.0; (w * h) as usize]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let eye = Coord::new(0.0005, 0.0);
        // √(2 · 7/6 · 6,371 km · 10 m), written out so that the test pins the radius.
        let horizon = 12_192.0;
        let vs = viewshed(&flat, 0, eye, 10.0, 20_000.0, Heights::Nearest).unwrap_or_else(|e| panic!("{e}")).cells;
        let row = &vs[w as usize..2 * w as usize];
        let last = row.iter().rposition(|v| *v == 1.0).unwrap_or(0);
        let (cx, _) = flat.cell_size_m();
        assert!((last as f64 * cx - horizon).abs() < cx, "last visible cell {last}, horizon {horizon} m");
        assert!(row[..=last].iter().all(|v| *v == 1.0) && row[last + 1..].iter().all(|v| *v == 0.0), "{row:?}");
        // The ground 11.5 km away is in view; 12.8 km away it is past the horizon.
        let seen = |lon: f64| line_of_sight(&flat, 0, eye, Coord::new(lon, 0.0), 10.0, 0.0, 200).map(|(v, _)| v);
        assert_eq!(seen(0.1035), Some(true));
        assert_eq!(seen(0.1155), Some(false));
    }

    /// A one-cell wall 50 m high halfway along a line 2,000 cells long hides its far end, as the
    /// viewshed from the same eye says (#4248): the line reads the ground at each cell it crosses,
    /// not at 400 points spread over its length, which fell 2.5 cells either side of the wall.
    /// Without the wall both see the far end.
    #[test]
    fn line_of_sight_reads_each_cell_a_long_line_crosses() {
        // Three rows of 2,001 cells, 11 m wide, on the equator: ground at 100 m.
        let (w, h) = (2001u32, 3u32);
        let transform = GeoTransform { origin_x: 0.0, origin_y: 0.00015, pixel_width: 0.0001, pixel_height: -0.0001 };
        let (eye, far) = (Coord::new(0.00005, 0.0), Coord::new(0.20005, 0.0));
        for wall in [true, false] {
            let z = (0..w * h).map(|i| if wall && i % w == 1005 { 150.0 } else { 100.0 }).collect();
            let r = Raster::new("wall", w, h, vec![z], transform, Crs::LonLat, None, ColorHint::Gray, "Float32")
                .unwrap_or_else(|e| panic!("{e}"));
            let vs = viewshed(&r, 0, eye, 60.0, 30_000.0, Heights::Nearest).unwrap_or_else(|e| panic!("{e}")).cells;
            assert_eq!(vs.get(w as usize + 2000), Some(&if wall { 0.0 } else { 1.0 }), "the viewshed, wall {wall}");
            let (seen, prof) = line_of_sight(&r, 0, eye, far, 60.0, 0.0, 400).unwrap_or_else(|| panic!("no line of sight"));
            assert_eq!(seen, !wall, "the line of sight, wall {wall}");
            // A point at each cell's centre, the wall's among them.
            assert_eq!(prof.len(), 2001);
            let top = prof.get(1005).and_then(|p| p.2).unwrap_or(0.0);
            assert!((top - if wall { 150.0 } else { 100.0 }).abs() < 1e-6, "the ground at the wall: {top}");
        }
    }

    /// On a polar grid (EPSG:3031) of 50 m cells, a line along the parallel at 89.9° S from 0° to
    /// 180° is an arc half round the pole, its ends some 435 cells apart: its points, spread
    /// evenly in longitude, are read no more than a cell apart on the grid, where as many as the
    /// ends are cells apart would be about 1.6 cells apart (#4248).
    #[test]
    fn line_of_sight_reads_each_cell_a_bending_line_crosses() {
        let crs = Crs::from_epsg(3031).unwrap_or_else(|| panic!("3031"));
        let gt = GeoTransform { origin_x: -12_525.0, origin_y: 12_525.0, pixel_width: 50.0, pixel_height: -50.0 };
        let polar = Raster::new("polar", 501, 501, vec![vec![0.0; 501 * 501]], gt, crs, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let (a, b) = (Coord::new(0.0, -89.9), Coord::new(180.0, -89.9));
        let apart = cells_along(&polar, a, b).unwrap_or_else(|| panic!("no cells"));
        assert!((430..440).contains(&apart), "{apart}");
        let (seen, prof) = line_of_sight(&polar, 0, a, b, 1000.0, 0.0, 400).unwrap_or_else(|| panic!("no line of sight"));
        assert!(seen && prof.iter().all(|p| p.2 == Some(0.0)));
        let pts: Vec<Coord> = prof.iter().map(|p| p.1).collect();
        let (cells, widest) = cells_on_path(&polar, &pts).unwrap_or_else(|| panic!("no path"));
        assert!(widest <= 1.0 + 1e-6, "{widest} cells between points, {} points", prof.len());
        // The arc is longer on the grid than its ends' offsets; the ends stay where they were given.
        assert!(cells > apart + 100 && prof.len() > cells as usize, "{cells} cells, {} points", prof.len());
        assert_eq!((pts.first().copied(), pts.last().copied()), (Some(a), Some(b)));
        // The ends alone are one step as long as the line.
        assert_eq!(cells_on_path(&polar, &[a, b]).map(|(n, _)| n), Some(apart));
    }

    /// On flat world grids that stop at 180°, a line from 179.99° to 180.01° reads the ground all the
    /// way and sees its end, as one to -179.99° does (#4593), with a sample on 180° itself too, and
    /// keeps the longitudes it was given. A grid that goes on past 180° (from 0 to 360°, or in a
    /// Mercator about 150° E) is read there at 190° to 195° and at -170° to -165° alike.
    #[test]
    fn a_line_past_180_reads_the_ground_of_a_projected_grid() {
        let half = std::f64::consts::PI * rustgis_geom::MERCATOR_R;
        let flat = |crs: Crs, x: f64, w: u32, cell: f64| {
            let gt = GeoTransform { origin_x: x, origin_y: cell * 1.5, pixel_width: cell, pixel_height: -cell };
            Raster::new("flat", w, 3, vec![vec![0.0; w as usize * 3]], gt, crs, None, ColorHint::Gray, "Float32")
                .unwrap_or_else(|e| panic!("{e}"))
        };
        let epsg = |code: u32| Crs::from_epsg(code).unwrap_or_else(|| panic!("{code}"));
        let no_ground = |prof: &[(f64, Coord, Option<f64>)]| prof.iter().filter(|p| p.2.is_none()).count();
        for code in [3857, 3395] {
            let world = flat(epsg(code), -half, 2000, half / 1000.0);
            let from = Coord::new(179.99, 0.0);
            for lon in [180.01, -179.99] {
                let to = Coord::new(lon, 0.0);
                // With 101 samples one is on 180°.
                for samples in [100, 101] {
                    let prof = profile(&world, 0, &[from, to], samples);
                    assert_eq!((prof.len(), no_ground(&prof)), (samples, 0), "EPSG:{code} to {lon}, {samples} samples");
                }
                let (seen, prof) = line_of_sight(&world, 0, from, to, 1.7, 2.0, 400).unwrap_or_else(|| panic!("no line of sight"));
                assert!(seen && prof.iter().all(|p| p.2 == Some(0.0)), "EPSG:{code} to {lon}");
            }
            let prof = profile(&world, 0, &[from, Coord::new(180.01, 0.0)], 100);
            assert!(prof.iter().all(|p| (179.99..=180.01).contains(&p.1.x)), "EPSG:{code}: the longitudes given");
        }
        let cell = half / 1000.0;
        for (name, grid) in [("0 to 360°", flat(Crs::LonLat, 0.0, 720, 0.5)), ("EPSG:3832", flat(epsg(3832), 0.0, 500, cell))] {
            for (from, to) in [(190.0, 195.0), (-170.0, -165.0)] {
                assert_eq!(no_ground(&profile(&grid, 0, &[Coord::new(from, 0.0), Coord::new(to, 0.0)], 50)), 0, "{name} from {from}");
            }
        }
    }

    /// A line's cells are the larger of its column and row offsets, rounded up, the short way
    /// round as the profile runs: one cell across the antimeridian on a grid one turn wide (not
    /// 359), 9 on a regional grid the far end lies off, 10 on a grid from 0 to 360°, in NAD83 as
    /// in WGS 84, and 3 on a world Web Mercator grid of 1 km cells, not its whole width. An end
    /// with no place gives none.
    #[test]
    fn cells_along_counts_the_way_the_profile_runs() {
        let transform = GeoTransform { origin_x: -180.0, origin_y: 1.5, pixel_width: 1.0, pixel_height: -1.0 };
        let globe = Raster::new("globe", 360, 3, vec![vec![0.0; 1080]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(cells_along(&globe, Coord::new(179.5, 0.0), Coord::new(-179.5, 0.0)), Some(1));
        // On a grid of 10° east of the antimeridian, a line from it across to 175.5° E runs 9°.
        let west = Raster::new("west", 10, 3, vec![vec![0.0; 30]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(cells_along(&west, Coord::new(-175.5, 0.0), Coord::new(175.5, 0.0)), Some(9));
        // From 0 to 360°, and the same in NAD83, whose system gives longitudes from -180 to 180.
        let east = GeoTransform { origin_x: 0.0, ..transform };
        for crs in [Crs::LonLat, Crs::from_epsg(4269).unwrap_or_else(|| panic!("NAD83"))] {
            let grid = Raster::new("east", 360, 3, vec![vec![0.0; 1080]], east, crs, None, ColorHint::Gray, "Float32")
                .unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(cells_along(&grid, Coord::new(175.0, 0.0), Coord::new(185.0, 0.0)), Some(10), "{crs:?}");
            assert_eq!(cells_along(&grid, Coord::new(-175.5, 0.0), Coord::new(175.5, 0.0)), Some(9), "{crs:?}");
        }
        // Web Mercator, 1 km cells round the world: 0.02° across the antimeridian on the equator
        // is 2.2 km, so 3 cells.
        let half = 20_037_508.342789244;
        let merc = GeoTransform { origin_x: -half, origin_y: 1500.0, pixel_width: 1000.0, pixel_height: -1000.0 };
        let world = Raster::new(
            "merc",
            40_076,
            3,
            vec![vec![0.0; 120_228]],
            merc,
            Crs::from_epsg(3857).unwrap_or_else(|| panic!("3857")),
            None,
            ColorHint::Gray,
            "Float32",
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(cells_along(&world, Coord::new(179.99, 0.0), Coord::new(-179.99, 0.0)), Some(3));
        assert_eq!(cells_along(&world, Coord::new(-179.99, 0.0), Coord::new(179.99, 0.0)), Some(3));
        // Ends given past 180° (a path in 0..360°): 20° on the equator is 2,226.4 km, either way.
        assert_eq!(cells_along(&world, Coord::new(170.0, 0.0), Coord::new(190.0, 0.0)), Some(2227));
        assert_eq!(cells_along(&world, Coord::new(190.0, 0.0), Coord::new(170.0, 0.0)), Some(2227));
        assert_eq!(cells_along(&world, Coord::new(190.0, 0.0), Coord::new(195.0, 0.0)), Some(557));
        assert_eq!(cells_along(&world, Coord::new(-180.0, 0.0), Coord::new(180.0, 0.0)), Some(0));
        // Rounding below a millionth of a cell isn't a cell more.
        assert_eq!(cells_along(&globe, Coord::new(0.5, 0.0), Coord::new(10.5 + 1e-9, 0.0)), Some(10));
        assert_eq!(cells_along(&globe, Coord::new(-10.0, 0.0), Coord::new(10.0, 1.0)), Some(20));
        assert_eq!(cells_along(&globe, Coord::new(0.0, 0.0), Coord::new(0.2, 1.3)), Some(2));
        assert_eq!(cells_along(&globe, Coord::new(0.0, 0.0), Coord::new(f64::NAN, 0.0)), None);
    }

    /// Viewsheds on DEMs whose answer is known from their geometry: flat ground (the horizon at
    /// √(2·R′·h)), a bowl (every cell seen), a dome (seen up to where the line from the eye
    /// touches it, at √(h / k′)), and a wall lower than the eye (the cells in its shadow hidden,
    /// those beyond it seen again). The Earth's
    /// curvature for visible light (`SIGHT_RADIUS_M`) is part of each answer. Cells within a cell
    /// and a half of a boundary, where a grid can't say which side a cell is on, aren't counted.
    /// Bilinear heights get every cell counted right on all four; nearest heights hide some of the
    /// dome just inside its horizon, and are right on the other three.
    #[test]
    fn viewsheds_give_the_known_answers_of_flat_ground_a_bowl_a_dome_and_a_wall() {
        // 201 × 201 cells of 0.00027° (about 30 m) on the equator, the observer at the centre.
        let (n, half, step) = (201u32, 100i64, 0.00027);
        let transform = GeoTransform { origin_x: 0.0, origin_y: step * f64::from(n) / 2.0, pixel_width: step, pixel_height: -step };
        let blank = Raster::new("dem", n, n, vec![vec![0.0; (n * n) as usize]], transform, Crs::LonLat, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let (cx, cy) = blank.cell_size_m();
        let at = |col: i64, row: i64| ((col - half) as f64 * cx, (row - half) as f64 * cy);
        let dem = |z: &dyn Fn(f64, f64) -> f64| {
            let mut r = blank.clone();
            if let Some(b) = r.bands.get_mut(0) {
                for (i, v) in b.data.iter_mut().enumerate() {
                    let (x, y) = at(i as i64 % i64::from(n), i as i64 / i64::from(n));
                    *v = z(x, y) as f32;
                }
            }
            r
        };
        let eye = Coord::new(step * (half as f64 + 0.5), step * (f64::from(n) / 2.0 - half as f64 - 0.5));
        let radius = 3_000.0;
        let band = 1.5 * cx.max(cy);
        let drop = |d: f64| d * d / (2.0 * SIGHT_RADIUS_M);
        // Cells seen wrongly, and those counted, for `expected` (None: on a boundary, or outside).
        let wrong = |r: &Raster, h: f64, heights: Heights, expected: &dyn Fn(i64, i64, f64) -> Option<bool>| {
            let vs = viewshed(r, 0, eye, h, radius, heights).unwrap_or_else(|e| panic!("{e}")).cells;
            let (mut bad, mut counted) = (0usize, 0usize);
            for row in 0..i64::from(n) {
                for col in 0..i64::from(n) {
                    let (x, y) = at(col, row);
                    let d = x.hypot(y);
                    let Some(want) = (d > 0.0 && d <= radius).then(|| expected(col, row, d)).flatten() else { continue };
                    let got = vs.get((row * i64::from(n) + col) as usize).copied();
                    counted += 1;
                    bad += usize::from(got != Some(if want { 1.0 } else { 0.0 }));
                }
            }
            (bad, counted)
        };
        let before = |d: f64, edge: f64| if (d - edge).abs() <= band { None } else { Some(d < edge) };

        // Flat ground, an eye 0.5 m up: the horizon at √(2·R′·h), about 2.7 km.
        let flat = dem(&|_, _| 0.0);
        let horizon = (2.0 * SIGHT_RADIUS_M * 0.5).sqrt();
        for heights in [Heights::Nearest, Heights::Bilinear] {
            let (bad, counted) = wrong(&flat, 0.5, heights, &|_, _, d| before(d, horizon));
            assert!(bad == 0 && counted > 20_000, "flat, {heights:?}: {bad} of {counted} wrong");
        }

        // A bowl rising 4 m a kilometre squared (z = k·d², far steeper than the Earth curves
        // away): every cell is seen.
        let bowl = dem(&|x, y| 4e-6 * (x * x + y * y));
        for heights in [Heights::Nearest, Heights::Bilinear] {
            let (bad, counted) = wrong(&bowl, 2.0, heights, &|_, _, _| Some(true));
            assert!(bad == 0 && counted > 20_000, "bowl, {heights:?}: {bad} of {counted} wrong");
        }

        // A dome falling 10 m a kilometre squared from its top, the eye 10 m up there: with the
        // Earth's curve, the ground falls k′ = k + 1/(2R′) a metre squared, and the line from the
        // eye touches it at √(h / k′), about 1 km; beyond, the dome hides the ground.
        let k = 1e-5;
        let dome = dem(&|x, y| 500.0 - k * (x * x + y * y));
        let edge = (10.0 / (k + 1.0 / (2.0 * SIGHT_RADIUS_M))).sqrt();
        let (bad, counted) = wrong(&dome, 10.0, Heights::Bilinear, &|_, _, d| before(d, edge));
        assert!(bad == 0 && counted > 20_000, "dome, bilinear: {bad} of {counted} wrong");
        let (bad_nearest, _) = wrong(&dome, 10.0, Heights::Nearest, &|_, _, d| before(d, edge));
        assert!(bad_nearest > 0, "nearest heights hide some of the dome just inside its horizon");

        // A wall 1 m high, a column of cells 20 cells (about 600 m) east of an eye 2 m up: beyond it,
        // a cell is hidden while the line from the eye over the wall's top passes above it, and
        // seen again once the line has come down below the ground (at about 1.2 km on a flat
        // Earth, a little farther with its curve). Rays mostly east or west,
        // which cross the wall at a cell's centre line, are counted; others cross it between
        // columns, where it stands depends on how the ground is read.
        let wall_col = half + 20;
        let wall = dem(&|x, _| if (x - 20.0 * cx).abs() < cx / 2.0 { 1.0 } else { 0.0 });
        let z0 = 2.0;
        // How far the line over the wall's top passes above the cell (negative: below it).
        let over = |col: i64, d: f64| {
            let dw = d * (20.0 / (col - half) as f64);
            (1.0 - drop(dw) - z0) / dw * d - (-drop(d) - z0)
        };
        let shadow = |col: i64, row: i64, d: f64| -> Option<bool> {
            let (dc, dr) = (col - half, row - half);
            if col == wall_col || dr.abs() > dc.abs() {
                return None;
            }
            if col < wall_col {
                return Some(true);
            }
            let over = over(col, d);
            if over.abs() < 0.05 { None } else { Some(over < 0.0) }
        };
        // Both sides of the shadow's edge are counted, not only the shadow.
        let (mut hidden, mut seen_past) = (0usize, 0usize);
        for row in 0..i64::from(n) {
            for col in wall_col + 1..i64::from(n) {
                let (x, y) = at(col, row);
                let d = x.hypot(y);
                match (d <= radius).then(|| shadow(col, row, d)).flatten() {
                    Some(false) => hidden += 1,
                    Some(true) => seen_past += 1,
                    None => {}
                }
            }
        }
        assert!(hidden > 1_000 && seen_past > 1_000, "{hidden} hidden, {seen_past} seen past the wall");
        for heights in [Heights::Nearest, Heights::Bilinear] {
            let (bad, counted) = wrong(&wall, z0, heights, &shadow);
            assert!(bad == 0 && counted > 10_000, "wall, {heights:?}: {bad} of {counted} wrong");
        }
    }

    /// A run past one thread's work, on one thread, is refused, naming the cap and the threads.
    #[test]
    fn idw_past_one_threads_work_is_refused_on_one_naming_the_cap() {
        // 1000 × 1000 cells from 500 points: 500 million pairs, past one thread's 400 million.
        let pts: Vec<(Coord, f64)> = (0..500).map(|i| (Coord::new((i % 25) as f64 / 2.5, (i / 25) as f64 / 2.0), i as f64)).collect();
        let extent = Extent::new(0.0, 0.0, 10.0, 10.0);
        let e = idw_on(Some(1), &pts, &extent, 0.01, 2.0, 0, "idw", Crs::LonLat).unwrap_err();
        assert!(
            e.contains("too much work") && e.contains(&format!("{MAX_IDW_WORK} cell-point pairs")) && e.contains("on 1 thread(s)"),
            "{e}"
        );
        // A run that can be cancelled takes it on: cancelled before its first row, it says so.
        let run = crate::control::Control::stoppable();
        run.cancel();
        let _installed = crate::control::install(Some(run));
        assert_eq!(idw_on(Some(1), &pts, &extent, 0.01, 2.0, 0, "idw", Crs::LonLat).unwrap_err(), crate::control::CANCELLED);
    }

    /// From every point at a small power, a point so far that its squared distance's ratio to the
    /// nearest's is past f64's range still pulls the cell: its weight, (dₙ/d)ᵖ, isn't lost to the
    /// squares.
    #[test]
    fn idw_from_every_point_keeps_a_far_points_weight_at_a_small_power() {
        let pts = [(Coord::new(1e-10, 0.0), 0.0), (Coord::new(1e154, 0.0), 100.0)];
        let g = idw(&pts, &Extent::new(-0.5, -0.5, 0.5, 0.5), 1.0, 0.01, 0, "idw", Crs::LonLat).unwrap_or_else(|e| panic!("{e}"));
        // The cell at (0, 0): weights 1 and (1e-10 / 1e154)^0.01 = 10^-1.64.
        let far = 10f64.powf(-1.64);
        let want = (100.0 * far / (1.0 + far)) as f32;
        let got = g.bands[0].data[0];
        assert!((got - want).abs() <= want * 1e-5, "{got} vs {want}");
    }

    /// From every point at a power of 2, points so far that each 1/d² · v underflows to nothing
    /// still give their surface: a constant one stays that constant.
    #[test]
    fn idw_from_every_point_keeps_values_whose_weighted_terms_underflow() {
        let pts = [(Coord::new(-1e150, 0.0), 1e-30), (Coord::new(1e150, 0.0), 1e-30)];
        let g = idw(&pts, &Extent::new(-0.5, -0.5, 0.5, 0.5), 1.0, 2.0, 0, "idw", Crs::Epsg(3857)).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(g.bands[0].data[0], 1e-30_f32);
    }

    /// Rows made on several threads give the same surface, bit for bit, as one thread (#1252),
    /// from every point and from the nearest few.
    #[test]
    fn idw_on_several_threads_is_idw_on_one() {
        let pts: Vec<(Coord, f64)> = (0..500)
            .map(|i| {
                let (x, y) = ((i * 37 % 500) as f64 / 50.0, (i * 91 % 500) as f64 / 50.0);
                (Coord::new(x, 40.0 + y), (x * 1.3).sin() * 100.0 + y * 7.0)
            })
            .collect();
        let extent = Extent::new(0.0, 40.0, 10.0, 50.0);
        // At a power of 2 (squared distances) and another (the general path).
        for (power, neighbours) in [(2.0, 0), (2.0, 8), (3.0, 0), (3.0, 8)] {
            let one = idw_on(Some(1), &pts, &extent, 0.1, power, neighbours, "idw", Crs::LonLat).unwrap_or_else(|e| panic!("{e}"));
            for threads in [2, 7, 16] {
                let many =
                    idw_on(Some(threads), &pts, &extent, 0.1, power, neighbours, "idw", Crs::LonLat).unwrap_or_else(|e| panic!("{e}"));
                let bits = |r: &Raster| r.bands[0].data.iter().map(|v| v.to_bits()).collect::<Vec<_>>();
                assert_eq!(bits(&one), bits(&many), "power {power}, {threads} threads, {neighbours} neighbours");
            }
        }
    }

    /// At a power of 2 the weights come from squared distances, with no square root or power
    /// (#1252): the surface is the general path's to within rounding, from every point and from
    /// the nearest few, and a cell on a point still takes its value.
    #[test]
    fn idw_at_power_two_is_the_general_paths_surface() {
        // More than two blocks of points, with some past the last whole set of lanes.
        let pts: Vec<(Coord, f64)> = (0..1100)
            .map(|i| {
                let (x, y) = ((i * 37 % 1100) as f64 / 110.0, (i * 91 % 1100) as f64 / 110.0);
                (Coord::new(x, 40.0 + y), (x * 1.3).sin() * 100.0 + y * 7.0)
            })
            .chain([(Coord::new(0.05, 49.95), 1234.5)])
            .collect();
        let extent = Extent::new(0.0, 40.0, 10.0, 50.0);
        for neighbours in [0, 8] {
            let fast = idw_on(Some(1), &pts, &extent, 0.1, 2.0, neighbours, "idw", Crs::LonLat).unwrap_or_else(|e| panic!("{e}"));
            // The general path can't be asked for at a power of 2, and one near 2 has other
            // weights: the reference is made here, as the general path made it at 2.
            let k = if neighbours == 0 { pts.len() } else { neighbours };
            let (w, h) = (100usize, 100usize);
            for row in 0..h {
                let kx = (extent.max_y - (row as f64 + 0.5) * 0.1).to_radians().cos();
                for col in 0..w {
                    let c = Coord::new(extent.min_x + (col as f64 + 0.5) * 0.1, extent.max_y - (row as f64 + 0.5) * 0.1);
                    let mut near: Vec<(f64, f64)> = pts.iter().map(|(p, v)| (((p.x - c.x) * kx).hypot(p.y - c.y), *v)).collect();
                    near.sort_by(|a, b| a.0.total_cmp(&b.0));
                    // Points tied with the last one kept (as far as rounding goes): either may be
                    // the one picked, so each is a right answer.
                    let last = near[k - 1].0;
                    let tied: Vec<(f64, f64)> = near[k - 1..].iter().copied().filter(|(d, _)| (d - last).abs() <= last * 1e-12).collect();
                    let surface = |chosen: &[(f64, f64)]| {
                        (match chosen.iter().find(|(d, _)| *d < 1e-12) {
                            Some(on) => on.1,
                            None => {
                                let nearest = chosen.iter().map(|(d, _)| *d).fold(f64::INFINITY, f64::min);
                                let (n, d) = chosen.iter().fold((0.0, 0.0), |(n, d), (dist, v)| {
                                    let wgt = (nearest / dist).powf(2.0);
                                    (n + wgt * v, d + wgt)
                                });
                                n / d
                            }
                        }) as f32
                    };
                    let got = fast.bands[0].data[row * w + col];
                    let wants: Vec<f32> = tied
                        .iter()
                        .map(|t| {
                            let mut chosen = near[..k - 1].to_vec();
                            chosen.push(*t);
                            surface(&chosen)
                        })
                        .collect();
                    assert!(
                        wants.iter().any(|want| (got - want).abs() <= want.abs() * 1e-6 + 1e-6),
                        "({col}, {row}), {neighbours} neighbours: {got} vs {wants:?}"
                    );
                }
            }
            // The cell centred on the last point takes its value.
            assert_eq!(fast.bands[0].data[0], 1234.5, "{neighbours} neighbours");
        }
    }

    /// Brute-force k-NN IDW reference with the same `(d2, index)` tie-breaking.
    fn idw_knn_brute_force(points: &[(Coord, f64)], extent: &Extent, cell: f64, power: f64, k: usize, crs: Crs) -> Vec<f32> {
        let (w, h) = ((extent.width() / cell).ceil().max(1.0) as usize, (extent.height() / cell).ceil().max(1.0) as usize);
        let squared = power == 2.0;
        let geographic = crs.is_geographic();
        let exact = if squared { IDW_EXACT_D2 } else { 1e-12 };
        let mut out = vec![NODATA; w * h];
        let mut dists: Vec<(f64, usize)> = Vec::with_capacity(points.len());
        let dummy = std::sync::atomic::AtomicUsize::new(0);
        for row in 0..h {
            let y = extent.max_y - (row as f64 + 0.5) * cell;
            let kx = if geographic { y.to_radians().cos() } else { 1.0 };
            for col in 0..w {
                let c = Coord::new(extent.min_x + (col as f64 + 0.5) * cell, y);
                dists.clear();
                dists.extend(points.iter().enumerate().map(|(i, (p, _))| (d2(c, kx, p.x, p.y), i)));
                if k < dists.len() {
                    dists.select_nth_unstable_by(k - 1, |a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                    dists.truncate(k);
                }
                dists.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
                let nearest_d = if squared { dists[0].0 } else { dists[0].0.sqrt() };
                let v = if nearest_d < exact {
                    points[dists[0].1].1
                } else {
                    let (num, den) = dists.iter().fold((0.0, 0.0), |(n, d), &(d2v, idx)| {
                        let dist = if squared { d2v } else { d2v.sqrt() };
                        let wgt = if squared { nearest_d / dist } else { (nearest_d / dist).powf(power) };
                        (n + wgt * points[idx].1, d + wgt)
                    });
                    num / den
                };
                out[row * w + col] = stored_counting(v, &dummy);
            }
        }
        out
    }

    #[test]
    fn idw_indexed_matches_brute_force_bit_for_bit() {
        let mut seed = 0xFEED_FACE_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let pts: Vec<(Coord, f64)> = (0..400).map(|_| (Coord::new(next() * 10.0, 50.0 + next() * 10.0), next() * 200.0 - 100.0)).collect();
        let extent = Extent::new(0.0, 50.0, 10.0, 60.0);
        for crs in [Crs::LonLat, Crs::Epsg(3857)] {
            for (power, k) in [(2.0, 1), (2.0, 8), (2.0, 12), (3.0, 12)] {
                let got = idw_on(Some(1), &pts, &extent, 0.25, power, k, "idw", crs).unwrap();
                let want = idw_knn_brute_force(&pts, &extent, 0.25, power, k, crs);
                assert!(got.bands[0].data.iter().map(|v| v.to_bits()).eq(want.iter().map(|v| v.to_bits())), "{crs:?} power={power} k={k}");
            }
        }
    }

    #[test]
    fn idw_filters_and_reports_non_finite_points() {
        use rustgis_data::loss::LossCode;

        let clean =
            vec![(Coord::new(0.0, 0.0), 10.0), (Coord::new(2.0, 0.0), 20.0), (Coord::new(0.0, 2.0), 15.0), (Coord::new(2.0, 2.0), 25.0)];
        let mut dirty = clean.clone();
        dirty.push((Coord::new(f64::NAN, 1.0), 12.0));
        dirty.push((Coord::new(1.0, f64::NEG_INFINITY), 14.0));
        dirty.push((Coord::new(1.0, 1.0), f64::NAN));
        dirty.push((Coord::new(1.0, 1.0), f64::INFINITY));

        let extent = Extent::new(0.0, 0.0, 2.0, 2.0);
        for neighbours in [0, 3] {
            let r_clean = idw(&clean, &extent, 0.5, 2.0, neighbours, "clean", Crs::LonLat).unwrap();
            assert!(r_clean.lost.is_empty(), "neighbours={neighbours}: {:?}", r_clean.lost);

            let r_dirty = idw(&dirty, &extent, 0.5, 2.0, neighbours, "dirty", Crs::LonLat).unwrap();
            assert!(
                r_clean.bands[0].data.iter().map(|v| v.to_bits()).eq(r_dirty.bands[0].data.iter().map(|v| v.to_bits())),
                "neighbours={neighbours}"
            );
            assert!(
                r_dirty.lost.iter().any(|n| n.loss == Some(LossCode::DroppedFeature) && n.text.contains("2 of 8")),
                "neighbours={neighbours}: {:?}",
                r_dirty.lost
            );
            assert!(
                r_dirty.lost.iter().any(|n| n.loss == Some(LossCode::DroppedGeometry) && n.text.contains("2 of 8")),
                "neighbours={neighbours}: {:?}",
                r_dirty.lost
            );
        }

        let too_few = vec![(Coord::new(0.0, 0.0), 1.0), (Coord::new(f64::NAN, 0.0), 2.0), (Coord::new(1.0, 1.0), f64::NAN)];
        let err = idw(&too_few, &extent, 0.5, 2.0, 3, "few", Crs::LonLat).unwrap_err();
        assert!(err.contains("at least two points") && err.contains("left out"), "{err}");
    }

    #[test]
    #[ignore = "timing benchmark comparing indexed IDW against brute force"]
    fn bench_idw_20k_points_200x200_k12() {
        let mut seed = 0x1234_5678_9ABC_DEF0_u64;
        let mut next = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            ((seed >> 11) as f64) / ((1u64 << 53) as f64)
        };
        let pts: Vec<(Coord, f64)> = (0..20_000).map(|_| (Coord::new(next() * 10.0, 40.0 + next() * 10.0), next() * 100.0)).collect();
        let extent = Extent::new(0.0, 40.0, 10.0, 50.0);
        let cell = 10.0 / 200.0;

        let t0 = std::time::Instant::now();
        let bf = idw_knn_brute_force(&pts, &extent, cell, 2.0, 12, Crs::LonLat);
        let bf_elapsed = t0.elapsed();

        let t1 = std::time::Instant::now();
        let idx_one = idw_on(Some(1), &pts, &extent, cell, 2.0, 12, "idw", Crs::LonLat).unwrap();
        let idx_one_elapsed = t1.elapsed();

        let t2 = std::time::Instant::now();
        let idx_auto = idw(&pts, &extent, cell, 2.0, 12, "idw", Crs::LonLat).unwrap();
        let idx_auto_elapsed = t2.elapsed();

        assert!(idx_one.bands[0].data.iter().map(|v| v.to_bits()).eq(bf.iter().map(|v| v.to_bits())));
        assert!(idx_auto.bands[0].data.iter().map(|v| v.to_bits()).eq(bf.iter().map(|v| v.to_bits())));
        eprintln!(
            "idw 20,000 pts, 200x200 cells, k=12: brute-force 1T = {:.3}s, indexed 1T = {:.3}s ({:.1}x), indexed multiT = {:.3}s ({:.1}x)",
            bf_elapsed.as_secs_f64(),
            idx_one_elapsed.as_secs_f64(),
            bf_elapsed.as_secs_f64() / idx_one_elapsed.as_secs_f64(),
            idx_auto_elapsed.as_secs_f64(),
            bf_elapsed.as_secs_f64() / idx_auto_elapsed.as_secs_f64(),
        );
    }

    /// Counts belong to valid outputs in the kept rectangle, including at most one of each
    /// treatment per output. The interior clean control never enters either count.
    #[test]
    fn terrain_counts_keep_the_output_basis_and_thread_parity() {
        let mut values = vec![10.0; 25];
        values[12] = -9999.0;
        let gt = GeoTransform { origin_x: 0.0, origin_y: 5.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut r = Raster::new("height", 5, 5, vec![values], gt, Crs::WebMercator, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let f = |x: f64, y: f64| x.hypot(y).atan().to_degrees();
        let data = band(&r, 0).unwrap();
        let (want, full) = terrain_counted_on(Some(1), &r, data, 1.0, None, Some([0, 0, 5, 5]), TerrainMethod::Planar, true, f).unwrap();
        assert_eq!(full, TerrainEdges { clamped: 16, filled: 8, at_most: false });
        assert_eq!(want[12], NODATA);
        for threads in [2, 7] {
            let (got, counts) =
                terrain_counted_on(Some(threads), &r, data, 1.0, None, Some([0, 0, 5, 5]), TerrainMethod::Planar, true, f).unwrap();
            assert_eq!(got, want);
            assert_eq!(counts, full);
        }
        let (got, inner) = terrain_counted_on(Some(1), &r, data, 1.0, None, Some([1, 1, 4, 4]), TerrainMethod::Planar, true, f).unwrap();
        assert_eq!(got, want, "counting a core does not clip the computed raster");
        assert_eq!(inner, TerrainEdges { clamped: 0, filled: 8, at_most: false });
        r.bands[0].data[12] = 10.0;
        let (_, clean) =
            terrain_counted_on(Some(1), &r, band(&r, 0).unwrap(), 1.0, None, Some([1, 1, 4, 4]), TerrainMethod::Planar, true, f).unwrap();
        assert_eq!(clean, TerrainEdges::default());
    }

    /// With `compute_edges` false a cell whose 3 × 3 window leaves the grid or meets no-data is
    /// left empty: the boundary ring and the no-data cell's neighbours, and nothing counted.
    /// Cells with a whole valid window give the computed result bit for bit (#5520).
    #[test]
    fn terrain_without_computed_edges_leaves_edge_cells_empty() {
        let (w, h) = (7u32, 7u32);
        let mut values: Vec<f32> = (0..w * h).map(|i| (i % w) as f32 * 3.0 + (i / w) as f32 * 5.0).collect();
        values[24] = -9999.0; // the centre cell, row 3 col 3
        let gt = GeoTransform { origin_x: 0.0, origin_y: 7.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("height", w, h, vec![values], gt, Crs::WebMercator, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let f = |x: f64, y: f64| x.hypot(y).atan().to_degrees();
        let data = band(&r, 0).unwrap();
        let at = |px: &[f32], col: usize, row: usize| px[row * w as usize + col];

        let (computed, edges) =
            terrain_counted_on(Some(1), &r, data, 1.0, None, Some([0, 0, 7, 7]), TerrainMethod::Planar, true, f).unwrap();
        assert_eq!(edges, TerrainEdges { clamped: 24, filled: 8, at_most: false });
        assert!(at(&computed, 0, 0).is_finite() && at(&computed, 2, 2).is_finite() && at(&computed, 24 % 7, 24 / 7) == NODATA);

        for threads in [1, 4] {
            let (empty, counts) =
                terrain_counted_on(Some(threads), &r, data, 1.0, None, Some([0, 0, 7, 7]), TerrainMethod::Planar, false, f).unwrap();
            assert_eq!(counts, TerrainEdges::default(), "empty edge cells are not counted as substituted");
            // The boundary ring and the centre's 3 × 3 neighbourhood are empty; the rest computes.
            let kept: Vec<usize> = (0..(w * h) as usize)
                .filter(|&i| {
                    let (col, row) = (i % w as usize, i / w as usize);
                    !(col == 0
                        || row == 0
                        || col + 1 == w as usize
                        || row + 1 == h as usize
                        || (2..=4).contains(&col) && (2..=4).contains(&row))
                })
                .collect();
            assert_eq!(kept.len(), 16);
            for &i in &kept {
                assert_eq!(at(&empty, i % w as usize, i / w as usize), at(&computed, i % w as usize, i / w as usize), "cell {i}");
            }
            for i in 0..(w * h) as usize {
                if !kept.contains(&i) {
                    assert_eq!(at(&empty, i % w as usize, i / w as usize), NODATA, "cell {i}");
                }
            }
        }
    }

    #[test]
    fn ground_terrain_matches_across_threads_for_east_and_north_first_mercator() {
        let f = |x: f64, y: f64| x.hypot(y).atan().to_degrees();
        let (w, h) = (15u32, 17u32);
        let values: Vec<f32> = (0..w * h).map(|i| ((i % w) as f32 * 5.0) + ((i / w) as f32 * 3.0)).collect();
        let web_gt = GeoTransform { origin_x: 0.0, origin_y: 8_399_737.0, pixel_width: 30_000.0, pixel_height: -30_000.0 };
        let web = Raster::new("web", w, h, vec![values.clone()], web_gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let neu_crs = Crs::parse("+proj=merc +datum=WGS84 +axis=neu +units=m +no_defs").unwrap();
        let neu_gt = GeoTransform { origin_x: 3_500_000.0, origin_y: 0.0, pixel_width: 300_000.0, pixel_height: -300_000.0 };
        let neu = Raster::new("neu", w, h, vec![values], neu_gt, neu_crs, None, ColorHint::Gray, "Float32").unwrap();
        assert!(!web.mercator_north_first());
        assert!(neu.mercator_north_first());
        for raster in [web, neu] {
            let data = band(&raster, 0).unwrap();
            let (want, want_edges) = terrain_counted_on(Some(1), &raster, data, 1.0, None, None, TerrainMethod::Ground, true, f).unwrap();
            for threads in [2, 7] {
                let (got, edges) =
                    terrain_counted_on(Some(threads), &raster, data, 1.0, None, None, TerrainMethod::Ground, true, f).unwrap();
                assert_eq!(
                    got.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    want.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
                    "{} threads={threads}",
                    raster.name
                );
                assert_eq!(edges, want_edges);
            }
        }
    }

    #[test]
    fn terrain_rows_match_scalar_edges_nodata_and_orientations() {
        for (w, h) in [(1, 1), (1, 5), (2, 3), (3, 2), (3, 3), (9, 7), (60, 41)] {
            for (pixel_width, pixel_height) in [(0.01, -0.01), (0.01, 0.01), (-0.01, -0.01), (-0.01, 0.01)] {
                for with_holes in [false, true] {
                    let values = (0..w * h)
                        .map(|i| {
                            if with_holes && i % 7 == 3 {
                                -9999.0
                            } else if with_holes && i % 11 == 4 {
                                f32::NAN
                            } else {
                                (i * 31 % 53) as f32
                            }
                        })
                        .collect();
                    let transform = GeoTransform { origin_x: 0.0, origin_y: 45.0, pixel_width, pixel_height };
                    let r = Raster::new("terrain", w, h, vec![values], transform, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32")
                        .unwrap_or_else(|e| panic!("{e}"));
                    let data = band(&r, 0).unwrap_or_default();
                    for zf in [0.0, 1.0, 2.5] {
                        let f = |x: f64, y: f64| x.hypot(y).atan().to_degrees();
                        let expected = per_cell(&r, 1, |col, row| {
                            z(&r, data, col, row)?;
                            let (x, y) = gradient(&r, data, col, row, zf, r.cell_size_m(), true)?;
                            Some(f(x, y))
                        });
                        assert_eq!(
                            terrain_on(None, &r, data, zf, None, f),
                            expected,
                            "{w}x{h}, {pixel_width}, {pixel_height}, holes={with_holes}, zf={zf}"
                        );
                        // Rows made on several threads give the same, bit for bit (#1252).
                        let bits = |v: Result<Vec<f32>, String>| v.map(|v| v.iter().map(|x| x.to_bits()).collect::<Vec<_>>());
                        for threads in [1, 2, 7, 16] {
                            assert_eq!(
                                bits(terrain_on(Some(threads), &r, data, zf, None, f)),
                                bits(expected.clone()),
                                "{w}x{h}, {threads} threads"
                            );
                        }
                    }
                }
            }
        }
    }

    /// A 20×20 lon/lat raster: a ramp rising 10 m per cell to the east, and a second band.
    fn ramp() -> Raster {
        let (w, h) = (20u32, 20u32);
        let a: Vec<f32> = (0..w * h).map(|i| (i % w) as f32 * 10.0).collect();
        let b: Vec<f32> = (0..w * h).map(|i| (i / w) as f32).collect();
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.02, pixel_width: 0.001, pixel_height: -0.001 };
        Raster::new("ramp", w, h, vec![a, b], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn terrain_keeps_edge_and_nodata_results() {
        let values = vec![0.0, 4.0, 3.0, 8.0, 2.0, -9999.0, 9.0, 7.0, 8.0, 5.0, 2.0, 1.0];
        let transform = GeoTransform { origin_x: 12.0, origin_y: 45.0, pixel_width: 0.002, pixel_height: -0.001 };
        let r = Raster::new("sample", 4, 3, vec![values], transform, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let expected_slope = [
            0.70946753, 1.3399616, 1.4611784, 0.93366396, 2.4284103, NODATA, 0.82372725, 2.1364474, 1.4713285, 0.75683224, 1.718825,
            2.4512568,
        ];
        let expected_aspect =
            [285.89474, 305.4469, 311.66492, 288.18884, 358.39075, NODATA, 160.65001, 180.0, 7.9960175, 97.375114, 163.86998, 172.00398];
        for (actual, expected) in
            [(slope(&r, 0, 1.5).unwrap_or_default(), expected_slope), (aspect(&r, 0).unwrap_or_default(), expected_aspect)]
        {
            assert_eq!(actual.len(), expected.len());
            assert!(actual.iter().zip(expected).all(|(a, e)| *a == e || (*a - e).abs() < 1e-4));
        }
        assert_eq!(
            hillshade(&r, 0, 315.0, 45.0, 1.5).unwrap_or_default(),
            [182.0, 184.0, 185.0, 183.0, 186.0, NODATA, 178.0, 175.0, 183.0, 178.0, 175.0, 174.0]
        );
    }

    /// A hillshade's bytes take the statistics [`Raster::new`] makes of them, counted instead of
    /// read twice: over a ridged surface lit from several sides, with no-data in it, past a million
    /// cells (on several threads); cells that aren't whole numbers to 255 take [`Raster::new`]'s.
    #[test]
    fn hillshade_bytes_take_the_statistics_of_their_cells() {
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 4_800_000.0, pixel_width: 10.0, pixel_height: -10.0 };
        let utm = Crs::Epsg(32616);
        let (w, h) = (1200usize, 1000usize);
        let cells: Vec<f32> = (0..w * h)
            .map(|i| {
                let (x, y) = ((i % w) as f32, (i / w) as f32);
                if (x - 600.0).hypot(y - 500.0) < 40.0 { -9999.0 } else { (x / 37.0).sin() * 80.0 + (y / 23.0).cos() * 50.0 }
            })
            .collect();
        let dem = Raster::new("dem", w as u32, h as u32, vec![cells], gt, utm, Some(-9999.0), ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        let measured = |cells: Vec<f32>| {
            Raster::new("shade", dem.width, dem.height, vec![cells], gt, utm, Some(0.0), ColorHint::Gray, "UInt8")
                .unwrap_or_else(|e| panic!("{e}"))
                .bands[0]
                .stats
                .clone()
        };
        for azimuth in [0.0, 135.0, 315.0] {
            let shade = hillshade(&dem, 0, azimuth, 45.0, 1.0).unwrap_or_else(|e| panic!("{e}"));
            let mut bytes = shade.clone();
            bytes.iter_mut().filter(|v| !v.is_finite() || **v < 1.0).for_each(|v| *v = 0.0);
            assert!(matches!(byte_stats(&bytes), Ok(Some(_))), "azimuth {azimuth}: not counted as bytes");
            let out = derive_hillshade(&dem, "shade", shade).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(out.bands[0].stats, measured(out.bands[0].data.clone()), "azimuth {azimuth}");
        }
        let mut fractions = vec![3.5_f32; w * h];
        fractions[0] = 300.0;
        assert!(matches!(byte_stats(&fractions), Ok(None)), "fractions counted as bytes");
        let out = derive_hillshade(&dem, "shade", fractions.clone()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(out.bands[0].stats, measured(fractions));
    }

    /// A cell in full shadow is 1, not 0, so that the bytes made of a hillshade keep 0 for its
    /// no-data cells.
    #[test]
    fn hillshade_keeps_zero_for_no_data() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.001, pixel_height: -0.001 };
        let mut cells = vec![10.0; 25];
        cells[12] = -9999.0;
        let r = Raster::new("plane", 5, 5, vec![cells], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        // The sun on the horizon lights no flat ground.
        let shade = hillshade(&r, 0, 315.0, 0.0, 1.0).unwrap_or_default();
        assert_eq!((shade[0], shade[12]), (1.0, NODATA));
        let out = derive_hillshade(&r, "shade", shade).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((out.data_type.as_str(), out.nodata), ("UInt8", Some(0.0)));
        assert_eq!((out.value(0, 0, 0), out.value(0, 2, 2), out.bands[0].data[12]), (Some(1.0), None, 0.0));
        assert_eq!(out.bands[0].stats.count, 24);
    }

    /// Rows without a no-data or NaN cell are made in a straight pass over the three rows around
    /// them; any other row goes cell by cell, checking each neighbour. Both give the same cells:
    /// the same terrain with a no-data cell at the end of every row (so every row goes cell by
    /// cell) and with that cell valid (so every row goes straight) agrees, bit for bit, wherever a
    /// cell's neighbours don't reach that column.
    #[test]
    fn terrain_over_clean_rows_equals_terrain_cell_by_cell() {
        let (w, h) = (37usize, 29usize);
        let height =
            |col: usize, row: usize| 100.0 + 40.0 * (col as f32 / 5.0).sin() + 25.0 * (row as f32 / 3.0).cos() + (col * row % 7) as f32;
        let make = |hole: bool, crs: Crs, gt: GeoTransform| {
            let mut cells: Vec<f32> = (0..w * h).map(|i| height(i % w, i / w)).collect();
            if hole {
                (0..h).for_each(|row| cells[row * w + w - 1] = -9999.0);
            }
            Raster::new("dem", w as u32, h as u32, vec![cells], gt, crs, Some(-9999.0), ColorHint::Gray, "Float32")
                .unwrap_or_else(|e| panic!("{e}"))
        };
        let projected = GeoTransform { origin_x: 500_000.0, origin_y: 5_000_000.0, pixel_width: 30.0, pixel_height: -30.0 };
        let degrees = GeoTransform { origin_x: 8.0, origin_y: 47.0, pixel_width: 0.0003, pixel_height: -0.0002 };
        // A north-up grid, one whose rows run south to north, one whose columns run east to west, and
        // one in degrees.
        let flipped = GeoTransform { pixel_height: 30.0, origin_y: 4_999_000.0, ..projected };
        let mirrored = GeoTransform { pixel_width: -30.0, origin_x: 501_000.0, ..projected };
        // A Mercator grid measured on the ground has a cell size for each row.
        let web = GeoTransform { origin_x: 0.0, origin_y: 8_399_737.0, pixel_width: 30_000.0, pixel_height: -30_000.0 };
        let planar = TerrainMethod::Planar;
        for (label, crs, gt, method) in [
            ("projected", Crs::from_epsg(32632).unwrap(), projected, planar),
            ("flipped", Crs::from_epsg(32632).unwrap(), flipped, planar),
            ("mirrored", Crs::from_epsg(32632).unwrap(), mirrored, planar),
            ("degrees", Crs::LonLat, degrees, planar),
            ("mercator on the ground", Crs::WebMercator, web, TerrainMethod::Ground),
        ] {
            let (straight, by_cell) = (make(false, crs, gt), make(true, crs, gt));
            let functions = [
                ("slope", TerrainFunction::Slope),
                ("slope percent", TerrainFunction::SlopePercent),
                ("aspect", TerrainFunction::Aspect),
                ("hillshade", TerrainFunction::Hillshade { azimuth: 315.0, altitude: 45.0 }),
            ];
            for (name, function) in functions {
                let run = |r: &Raster| {
                    terrain_reported(r, 0, 1.3, None, None, method, function, true).map(|(pixels, _, _)| pixels).unwrap_or_default()
                };
                let (a, b) = (run(&straight), run(&by_cell));
                assert_eq!((a.len(), b.len()), (w * h, w * h), "{label} {name}");
                let mut compared = 0;
                for row in 1..h - 1 {
                    // Columns 1 to w - 3: a cell there has no neighbour in the last column.
                    for col in 1..w - 2 {
                        let i = row * w + col;
                        assert_eq!(a[i].to_bits(), b[i].to_bits(), "{label} {name} at column {col}, row {row}: {} against {}", a[i], b[i]);
                        compared += usize::from(a[i] != NODATA);
                    }
                }
                assert_eq!(compared, (h - 2) * (w - 3), "{label} {name}: every cell compared has a value");
            }
        }
    }

    #[test]
    fn polygon_mask_fills_polygons_and_cuts_holes() {
        let r = ramp();
        let sq = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
        };
        // A square with a hole, and a second polygon in the south-west corner.
        let polys = vec![vec![sq(0.005, 0.005, 0.015, 0.015), sq(0.009, 0.009, 0.011, 0.011)], vec![sq(0.0, 0.0, 0.002, 0.002)]];
        let (cols, rows, mask) = polygon_mask(&r, &polys).unwrap().unwrap_or_else(|| panic!("no mask"));
        assert_eq!((cols.clone(), rows.clone()), (0..15, 5..20));
        assert_eq!(mask.iter().filter(|m| **m).count(), 100 - 4 + 4);
        let at = |col: u32, row: u32| mask[((row - rows.start) * 15 + col - cols.start) as usize];
        // Rows count down from the north edge (0.02): row 5 is the square's northern row.
        assert!(at(5, 5) && at(14, 14) && !at(4, 5) && !at(14, 15));
        assert!(!at(9, 9) && !at(10, 10), "the hole stays out");
        assert!(at(0, 19) && at(1, 18) && !at(2, 18));
        // Outside the raster, or too small to hold a cell centre: nothing.
        assert!(polygon_mask(&r, &[vec![sq(1.0, 1.0, 2.0, 2.0)]]).unwrap().is_none());
        assert!(polygon_mask(&r, &[vec![sq(0.0051, 0.0051, 0.0052, 0.0052)]]).unwrap().is_none());
    }

    /// The mask equals one found the plain way, every edge on every row, for polygons of many
    /// shapes: holes, several parts, edges on cell edges, crossing themselves, past the grid.
    #[test]
    fn polygon_mask_matches_a_scan_of_every_edge_on_every_row() {
        let plain = |parts: &[Vec<Vec<(f64, f64)>>], width: u32, height: u32| {
            let mut mask = vec![false; (width * height) as usize];
            for row in 0..height {
                let y = f64::from(row) + 0.5;
                for rings in parts {
                    let mut xs = Vec::new();
                    for ring in rings {
                        for (i, &(ax, ay)) in ring.iter().enumerate() {
                            let (bx, by) = ring.get(i + 1).or(ring.first()).copied().unwrap_or((ax, ay));
                            if (ay <= y) != (by <= y) {
                                xs.push(ax + (y - ay) * (bx - ax) / (by - ay));
                            }
                        }
                    }
                    xs.sort_by(f64::total_cmp);
                    for &[x0, x1] in xs.as_chunks::<2>().0 {
                        let at = |x: f64| (x - 0.5).ceil().clamp(0.0, f64::from(width)) as u32;
                        for col in at(x0)..at(x1) {
                            mask[(row * width + col) as usize] = true;
                        }
                    }
                }
            }
            mask
        };
        let (width, height) = (60u32, 40u32);
        let g = crate::warp::Grid { crs: Crs::LonLat, min_x: 0.0, max_y: 40.0, cell_x: 1.0, cell_y: 1.0, width: 60, height: 40 };
        let t = g.transform();
        let tr = Crs::LonLat.transformer().unwrap();
        let mut state = 0x2545_F491_4F6C_DD1D_u64;
        let mut next = move |n: f64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 11) as f64 / (1u64 << 53) as f64 * n
        };
        for case in 0..400 {
            let mut polygons = Vec::new();
            for _ in 0..1 + case % 3 {
                let mut rings = Vec::new();
                for _ in 0..1 + case % 2 {
                    let mut ring: Vec<Coord> = (0..3 + case % 9)
                        .map(|_| {
                            // Whole numbers land on cell edges, halves on cell centres; the range
                            // goes past the grid.
                            let (x, y) = (next(80.0) - 10.0, next(60.0) - 10.0);
                            match case % 4 {
                                0 => Coord::new(x.floor(), y.floor()),
                                1 => Coord::new(x.floor() + 0.5, y.floor() + 0.5),
                                _ => Coord::new(x, y),
                            }
                        })
                        .collect();
                    ring.push(ring[0]);
                    rings.push(ring);
                }
                polygons.push(rings);
            }
            let found = polygon_mask_on(ToWorld::LonLat(&tr), &t, (width, height), &polygons, &mut Vec::new()).unwrap();
            let parts: Vec<Vec<Vec<(f64, f64)>>> = polygons
                .iter()
                .map(|rings| {
                    rings
                        .iter()
                        .map(|ring| {
                            let world = world_ring(ToWorld::LonLat(&tr), ring).unwrap().unwrap();
                            pixels_ring(&t, &world, 0.0, 0.0).unwrap()
                        })
                        .collect()
                })
                .collect();
            let want = plain(&parts, width, height);
            let mut got = vec![false; want.len()];
            if let Some((cols, rows, mask)) = found {
                let w = (cols.end - cols.start) as usize;
                assert_eq!(mask.len(), w * (rows.end - rows.start) as usize);
                for (i, inside) in mask.iter().enumerate() {
                    let (c, r) = (cols.start as usize + i % w, rows.start as usize + i / w);
                    got[r * width as usize + c] = *inside;
                }
            }
            assert_eq!(got, want, "case {case}");
        }
    }

    /// A failed hole drops only its containing part and reports that part, even with no mask.
    #[test]
    fn polygon_mask_reports_rejected_parts_and_retains_valid_parts() {
        let r = ramp();
        let valid = vec![vec![Coord::new(0.0, 0.0), Coord::new(0.002, 0.0), Coord::new(0.002, 0.002), Coord::new(0.0, 0.002)]];
        let mut invalid = valid.clone();
        invalid.push(vec![Coord::new(f64::NAN, 0.0); 3]);
        let polys = vec![invalid.clone(), valid.clone()];
        let mut failures = Vec::new();
        let mask = polygon_mask_with_failures(&r, &polys, &mut failures);
        assert_eq!(mask, polygon_mask(&r, &[valid]));
        assert_eq!(failures, vec![0]);
        failures.clear();
        let stats = zonal_statistics_with_failures(&r, &[0], &polys, &mut failures).unwrap();
        assert_eq!(stats[0].count, 4);
        assert_eq!(failures, vec![0]);
        failures.clear();
        assert!(polygon_mask_with_failures(&r, &[invalid], &mut failures).unwrap().is_none());
        assert_eq!(failures, vec![0]);
    }

    #[test]
    fn terrain_faces_the_right_way_on_a_bottom_up_grid() {
        // Band 2 rises one per row. North up, rows run south, so the slope faces north; stored
        // bottom up (a positive pixel height, as some COGs are), rows run north and it faces south.
        let north_up = ramp();
        let mut gt = north_up.transform;
        (gt.origin_y, gt.pixel_height) = (0.0, 0.001);
        let bands = north_up.bands.iter().map(|b| b.data.clone()).collect();
        let bottom_up =
            Raster::new("ramp", 20, 20, bands, gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap_or_else(|e| panic!("{e}"));
        let a = aspect(&north_up, 1).unwrap_or_default();
        assert!(a[210] < 1.0 || a[210] > 359.0, "north up faces north: {}", a[210]);
        let a = aspect(&bottom_up, 1).unwrap_or_default();
        assert!((a[210] - 180.0).abs() < 1.0, "bottom up faces south: {}", a[210]);
        let lit_s = hillshade(&bottom_up, 1, 180.0, 45.0, 1.0).unwrap_or_default();
        let lit_n = hillshade(&bottom_up, 1, 0.0, 45.0, 1.0).unwrap_or_default();
        assert!(lit_s[210] > lit_n[210], "lit from the south the south-facing slope is brighter");
    }

    #[test]
    fn terrain_math_and_classes() {
        let r = ramp();
        let s = slope(&r, 0, 1.0).unwrap_or_default();
        // 10 m rise per ~111 m: about 5.1 degrees.
        let mid = s[10 * 20 + 10];
        assert!((mid - 5.1).abs() < 0.3, "{mid}");
        let a = aspect(&r, 0).unwrap_or_default();
        assert!((a[10 * 20 + 10] - 270.0).abs() < 1.0, "facing west: {}", a[210]);
        let hs = hillshade(&r, 0, 270.0, 45.0, 1.0).unwrap_or_default();
        let hs_e = hillshade(&r, 0, 90.0, 45.0, 1.0).unwrap_or_default();
        assert!(hs[210] > hs_e[210], "lit from the west the west-facing slope is brighter");
        let m = band_math(&r, "(b1 - b2) / (b1 + b2 + 1) * 2").unwrap_or_default();
        assert!((m[20 + 3] - ((30.0 - 1.0) / 32.0 * 2.0)).abs() < 1e-5);
        assert!(band_math(&r, "b3 + 1").is_err() && band_math(&r, "(b1").is_err() && band_math(&r, "b1 $ 2").is_err());
        let rm = remap(&r, 0, &[(0.0, 100.0, 1.0), (100.0, 1000.0, 2.0)], false).unwrap().cells;
        assert_eq!((rm[5], rm[15]), (1.0, 2.0));
        let o = weighted_overlay(&[(rm.clone(), 3.0), (vec![1.0; 400], 1.0)]).unwrap_or_default();
        assert!((o[15] - 1.75).abs() < 1e-6);
        let k = kmeans(&r, &[0], 2, 10).unwrap_or_default();
        assert_eq!((k[0], k[19]), (1.0, 2.0));
        // A point east of the ridge can't see over a wall.
        let mut wall = ramp();
        if let Some(b) = wall.bands.get_mut(0) {
            for (i, v) in b.data.iter_mut().enumerate() {
                *v = if i % 20 == 10 { 500.0 } else { 0.0 };
            }
        }
        let vs = viewshed(&wall, 0, Coord::new(0.0025, 0.0105), 2.0, 5_000.0, Heights::Nearest).unwrap_or_default().cells;
        assert_eq!(vs[10 * 20 + 5], 1.0);
        assert_eq!(vs[10 * 20 + 15], 0.0);
        let (seen, prof) =
            line_of_sight(&wall, 0, Coord::new(0.0025, 0.0105), Coord::new(0.0175, 0.0105), 2.0, 0.0, 50).unwrap_or((true, vec![]));
        assert!(!seen && !prof.is_empty());
        let g = idw(
            &[(Coord::new(0.0, 0.0), 0.0), (Coord::new(1.0, 0.0), 10.0)],
            &Extent::new(0.0, -0.5, 1.0, 0.5),
            0.1,
            2.0,
            8,
            "idw",
            Crs::LonLat,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!((g.width, g.height), (10, 10));
        let row = &g.bands[0].data[50..60];
        assert!(row[0] < row[9] && row[0] > 0.0 && row[9] < 10.0, "{row:?}");
        // Every point (0), and a power high enough to overflow 1/dᵖ, still give finite values.
        let all = idw(
            &[(Coord::new(0.0, 0.0), 0.0), (Coord::new(1.0, 0.0), 10.0)],
            &Extent::new(0.0, -0.5, 1.0, 0.5),
            0.1,
            99.0,
            0,
            "idw",
            Crs::LonLat,
        )
        .unwrap_or_else(|e| panic!("{e}"));
        let row = &all.bands[0].data[50..60];
        assert!(row.iter().all(|v| (0.0..=10.0).contains(v)) && row[0] < 1e-3 && row[9] > 10.0 - 1e-3, "{row:?}");
        // With every point, a far one still pulls each cell off the two near ones' value.
        let pts = [(Coord::new(0.0, 0.0), 0.0), (Coord::new(1.0, 0.0), 0.0), (Coord::new(5.0, 0.0), 100.0)];
        let all = idw(&pts, &Extent::new(0.0, -0.5, 1.0, 0.5), 0.1, 1.0, 0, "idw", Crs::LonLat).unwrap_or_else(|e| panic!("{e}"));
        assert!(all.bands[0].data.iter().all(|v| *v > 0.0 && *v < 100.0), "{:?}", all.bands[0].data);
        let p = profile(&r, 0, &[Coord::new(0.0005, 0.01), Coord::new(0.0195, 0.01)], 20);
        assert_eq!(p.len(), 20);
        assert!(p.last().and_then(|x| x.2).unwrap_or(0.0) > p[0].2.unwrap_or(0.0) + 150.0);
    }

    #[test]
    fn accumulator_exact_math_and_numerical_stability() {
        // 1. Exact math on [10.0, 20.0, 30.0, 40.0]
        let mut acc = Accumulator::new();
        for &x in &[10.0, 20.0, 30.0, 40.0] {
            acc.add(x);
        }
        let st = acc.stats();
        assert_eq!(st.count, 4);
        assert_eq!(st.sum, Some(100.0));
        assert_eq!(st.mean, Some(25.0));
        assert_eq!(st.min, Some(10.0));
        assert_eq!(st.max, Some(40.0));
        let expected_stddev = 125.0f64.sqrt(); // sqrt(500 / 4)
        assert!((st.stddev.unwrap() - expected_stddev).abs() < 1e-12);

        // 2. Empty accumulator
        let empty_st = Accumulator::new().stats();
        assert_eq!(empty_st.count, 0);
        assert_eq!(empty_st.sum, None);
        assert_eq!(empty_st.mean, None);
        assert_eq!(empty_st.min, None);
        assert_eq!(empty_st.max, None);
        assert_eq!(empty_st.stddev, None);

        // 3. Single value
        let mut single_acc = Accumulator::new();
        single_acc.add(42.5);
        let single_st = single_acc.stats();
        assert_eq!(single_st.count, 1);
        assert_eq!(single_st.sum, Some(42.5));
        assert_eq!(single_st.mean, Some(42.5));
        assert_eq!(single_st.min, Some(42.5));
        assert_eq!(single_st.max, Some(42.5));
        assert_eq!(single_st.stddev, Some(0.0));

        // 4. Constant values
        let mut const_acc = Accumulator::new();
        for _ in 0..100 {
            const_acc.add(7.0);
        }
        let const_st = const_acc.stats();
        assert_eq!(const_st.count, 100);
        assert_eq!(const_st.mean, Some(7.0));
        assert_eq!(const_st.stddev, Some(0.0));

        // 5. Large magnitude values (Welford's algorithm avoids catastrophic cancellation)
        let base = 1e12;
        let mut large_acc = Accumulator::new();
        for &x in &[base + 1.0, base + 2.0, base + 3.0, base + 4.0] {
            large_acc.add(x);
        }
        let large_st = large_acc.stats();
        assert_eq!(large_st.count, 4);
        assert_eq!(large_st.mean, Some(base + 2.5));
        let std_large = large_st.stddev.unwrap();
        // Variance of [1, 2, 3, 4] is 1.25, stddev is sqrt(1.25) = 1.118033988749895
        assert!((std_large - 1.25f64.sqrt()).abs() < 1e-10, "large magnitude precision: {std_large}");

        // 6. Non-finite values (NaN and inf) are rejected
        let mut defensive_acc = Accumulator::new();
        defensive_acc.add(10.0);
        defensive_acc.add(f64::NAN);
        defensive_acc.add(f64::INFINITY);
        defensive_acc.add(f64::NEG_INFINITY);
        defensive_acc.add(20.0);
        let def_st = defensive_acc.stats();
        assert_eq!(def_st.count, 2);
        assert_eq!(def_st.sum, Some(30.0));
        assert_eq!(def_st.mean, Some(15.0));
    }

    #[test]
    fn accumulator_default_and_new_consistency_and_extrema() {
        // default() and new() produce identical initial empty state
        let d = Accumulator::default();
        let n = Accumulator::new();
        assert_eq!(d.count(), 0);
        assert_eq!(n.count(), 0);
        assert_eq!(d.stats(), ZoneStats::default());
        assert_eq!(n.stats(), ZoneStats::default());

        // Negative-only values: min must be -30, max must be -10 (not 0.0)
        let mut neg_acc = Accumulator::default();
        neg_acc.add(-30.0);
        neg_acc.add(-20.0);
        neg_acc.add(-10.0);
        let neg_st = neg_acc.stats();
        assert_eq!(neg_st.count, 3);
        assert_eq!(neg_st.min, Some(-30.0));
        assert_eq!(neg_st.max, Some(-10.0));
        assert_eq!(neg_st.sum, Some(-60.0));
        assert_eq!(neg_st.mean, Some(-20.0));

        // Positive-only values: min must be 10 (not 0.0), max must be 30
        let mut pos_acc = Accumulator::default();
        pos_acc.add(10.0);
        pos_acc.add(20.0);
        pos_acc.add(30.0);
        let pos_st = pos_acc.stats();
        assert_eq!(pos_st.count, 3);
        assert_eq!(pos_st.min, Some(10.0));
        assert_eq!(pos_st.max, Some(30.0));

        // Mixed positive and negative values
        let mut mixed_acc = Accumulator::default();
        mixed_acc.add(-5.0);
        mixed_acc.add(5.0);
        let mixed_st = mixed_acc.stats();
        assert_eq!(mixed_st.count, 2);
        assert_eq!(mixed_st.min, Some(-5.0));
        assert_eq!(mixed_st.max, Some(5.0));
        assert_eq!(mixed_st.sum, Some(0.0));
        assert_eq!(mixed_st.mean, Some(0.0));
    }

    #[test]
    fn zonal_statistics_known_cells_nodata_and_holes() {
        let r = ramp(); // 20x20 raster, band 0: (i % 20) * 10, band 1: i / 20.
        let sq = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
        };

        // 1. Single known cell: col 5, row 5.
        // origin_x = 0.0, origin_y = 0.02, pixel_width = 0.001, pixel_height = -0.001
        // col 5 x in [0.005, 0.006], centre at 0.0055.
        // row 5 y in [0.014, 0.015], centre at 0.0145.
        let cell_poly = vec![vec![sq(0.005, 0.014, 0.006, 0.015)]];
        let stats = zonal_statistics(&r, &[0, 1], &cell_poly).unwrap();
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].count, 1);
        assert_eq!(stats[0].sum, Some(50.0)); // col 5 * 10 = 50
        assert_eq!(stats[0].mean, Some(50.0));
        assert_eq!(stats[0].min, Some(50.0));
        assert_eq!(stats[0].max, Some(50.0));
        assert_eq!(stats[0].stddev, Some(0.0));

        assert_eq!(stats[1].count, 1);
        assert_eq!(stats[1].sum, Some(5.0)); // row 5 = 5
        assert_eq!(stats[1].mean, Some(5.0));
        assert_eq!(stats[1].stddev, Some(0.0));

        // 2. Polygon outside raster: empty zone result
        let outside_poly = vec![vec![sq(1.0, 1.0, 2.0, 2.0)]];
        let outside_stats = zonal_statistics(&r, &[0], &outside_poly).unwrap();
        assert_eq!(outside_stats.len(), 1);
        assert_eq!(outside_stats[0], ZoneStats::default());

        // 3. Polygon with holes
        let poly_with_hole = vec![vec![sq(0.005, 0.005, 0.015, 0.015), sq(0.009, 0.009, 0.011, 0.011)]];
        let hole_stats = zonal_statistics(&r, &[0], &poly_with_hole).unwrap();
        // 100 cells - 4 hole cells = 96 cells
        assert_eq!(hole_stats[0].count, 96);
        assert!(hole_stats[0].sum.is_some());
        assert!(hole_stats[0].mean.is_some());

        // 4. MultiPolygon
        let multipoly = vec![
            vec![sq(0.001, 0.018, 0.003, 0.019)], // 2 cells
            vec![sq(0.005, 0.018, 0.007, 0.019)], // 2 cells
        ];
        let multi_stats = zonal_statistics(&r, &[0], &multipoly).unwrap();
        assert_eq!(multi_stats[0].count, 4);

        // 5. NoData handling: create a raster with NoData values
        let (w, h) = (4u32, 4u32);
        // cells:
        // [ 10,   20, -9999,   40 ]
        // [ 50,  NaN,   70,   80 ]
        // [ -9999, -9999, -9999, -9999 ]
        // [ 130, 140, 150, 160 ]
        let data: Vec<f32> =
            vec![10.0, 20.0, -9999.0, 40.0, 50.0, f32::NAN, 70.0, 80.0, -9999.0, -9999.0, -9999.0, -9999.0, 130.0, 140.0, 150.0, 160.0];
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r_nodata = Raster::new("nd", w, h, vec![data], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();

        // Zone covering entire row 0: cells are 10, 20, -9999 (NoData), 40
        // Valid values: 10, 20, 40 (count = 3, sum = 70, mean = 70/3, min = 10, max = 40)
        let row0_poly = vec![vec![sq(0.0, 3.0, 4.0, 4.0)]];
        let r0_stats = zonal_statistics(&r_nodata, &[0], &row0_poly).unwrap();
        assert_eq!(r0_stats[0].count, 3);
        assert_eq!(r0_stats[0].sum, Some(70.0));
        assert_eq!(r0_stats[0].min, Some(10.0));
        assert_eq!(r0_stats[0].max, Some(40.0));
        assert!((r0_stats[0].mean.unwrap() - 70.0 / 3.0).abs() < 1e-10);

        // Zone covering row 2 where ALL cells are NoData (-9999)
        let row2_poly = vec![vec![sq(0.0, 1.0, 4.0, 2.0)]];
        let r2_stats = zonal_statistics(&r_nodata, &[0], &row2_poly).unwrap();
        assert_eq!(r2_stats[0].count, 0);
        assert_eq!(r2_stats[0].sum, None);
        assert_eq!(r2_stats[0].mean, None);
        assert_eq!(r2_stats[0].min, None);
        assert_eq!(r2_stats[0].max, None);
        assert_eq!(r2_stats[0].stddev, None);

        // 6. Invalid band index returns Err
        assert!(zonal_statistics(&r, &[99], &cell_poly).is_err());

        // 7. Invalid exterior ring (< 3 points) with surviving hole does NOT promote hole to exterior
        let bad_ext_with_hole = vec![vec![
            vec![Coord::new(0.005, 0.005), Coord::new(0.015, 0.015)], // only 2 points!
            sq(0.009, 0.009, 0.011, 0.011),                           // 5 points (hole)
        ]];
        let bad_ext_stats = zonal_statistics(&r, &[0], &bad_ext_with_hole).unwrap();
        assert_eq!(bad_ext_stats[0], ZoneStats::default());
        assert!(polygon_mask(&r, &bad_ext_with_hole).unwrap().is_none());

        // 8. Exterior ring with non-finite/unprojectable coordinate is rejected
        let nan_ext_with_hole = vec![vec![
            vec![Coord::new(f64::NAN, 0.005), Coord::new(0.015, 0.005), Coord::new(0.015, 0.015), Coord::new(f64::NAN, 0.005)],
            sq(0.009, 0.009, 0.011, 0.011),
        ]];
        let nan_ext_stats = zonal_statistics(&r, &[0], &nan_ext_with_hole).unwrap();
        assert_eq!(nan_ext_stats[0], ZoneStats::default());
        assert!(polygon_mask(&r, &nan_ext_with_hole).unwrap().is_none());

        // 9. Polygon with defective hole (< 3 vertices or non-finite) is rejected rather than silently discarding the hole
        let bad_hole_poly = vec![vec![
            sq(0.005, 0.005, 0.015, 0.015),                           // valid exterior (5 points)
            vec![Coord::new(0.009, 0.009), Coord::new(0.011, 0.011)], // invalid hole: only 2 points!
        ]];
        assert!(polygon_mask(&r, &bad_hole_poly).unwrap().is_none(), "polygon with defective hole must be rejected");
        let bad_hole_stats = zonal_statistics(&r, &[0], &bad_hole_poly).unwrap();
        assert_eq!(bad_hole_stats[0], ZoneStats::default());

        let nan_hole_poly = vec![vec![
            sq(0.005, 0.005, 0.015, 0.015),
            vec![Coord::new(f64::NAN, 0.009), Coord::new(0.011, 0.009), Coord::new(0.011, 0.011), Coord::new(f64::NAN, 0.009)],
        ]];
        assert!(polygon_mask(&r, &nan_hole_poly).unwrap().is_none(), "polygon with non-finite hole must be rejected");
    }

    #[test]
    fn polygon_transformation_and_hole_validation_semantics() {
        let sq = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
        };
        let ext = sq(0.0, 0.0, 10.0, 10.0);
        let hole1 = sq(2.0, 2.0, 4.0, 4.0);
        let hole2 = sq(6.0, 6.0, 8.0, 8.0);

        // Valid exterior and valid holes
        let valid_poly = vec![ext.clone(), hole1.clone(), hole2.clone()];
        let res = transform_polygon_to_lonlat(&valid_poly, None).unwrap();
        assert_eq!(res.len(), 3);
        assert_eq!(res[0].len(), ext.len());
        assert_eq!(res[1].len(), hole1.len());
        assert_eq!(res[2].len(), hole2.len());

        // Empty polygon
        let empty_poly: Vec<Vec<Coord>> = Vec::new();
        assert_eq!(transform_polygon_to_lonlat(&empty_poly, None), Err(PolygonTransformError::EmptyPolygon));

        // Invalid exterior: fewer than 3 vertices
        let bad_ext = vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]];
        assert!(matches!(transform_polygon_to_lonlat(&bad_ext, None), Err(PolygonTransformError::InvalidExterior(_))));

        // Invalid exterior: non-finite coordinate
        let nan_ext = vec![vec![Coord::new(0.0, 0.0), Coord::new(f64::NAN, 1.0), Coord::new(2.0, 2.0), Coord::new(0.0, 0.0)]];
        assert!(matches!(transform_polygon_to_lonlat(&nan_ext, None), Err(PolygonTransformError::InvalidExterior(_))));

        // Invalid hole 1: fewer than 3 vertices
        let bad_hole = vec![ext.clone(), vec![Coord::new(2.0, 2.0), Coord::new(3.0, 3.0)]];
        assert_eq!(
            transform_polygon_to_lonlat(&bad_hole, None),
            Err(PolygonTransformError::InvalidHole { index: 1, reason: "fewer than 3 vertices".into() })
        );

        // Invalid hole 2: non-finite coordinate
        let nan_hole = vec![ext.clone(), hole1.clone(), vec![Coord::new(6.0, 6.0), Coord::new(f64::INFINITY, 8.0), Coord::new(8.0, 8.0)]];
        assert!(matches!(transform_polygon_to_lonlat(&nan_hole, None), Err(PolygonTransformError::InvalidHole { index: 2, .. })));

        // Multipart features
        let multi_valid = vec![vec![ext.clone(), hole1.clone()], vec![sq(20.0, 20.0, 30.0, 30.0)]];
        let multi_res = validated_polygon_parts(&multi_valid).unwrap();
        assert_eq!(multi_res.len(), 2);
        assert_eq!(multi_res[0].len(), 2);
        assert_eq!(multi_res[1].len(), 1);

        // Multipart with failing part
        let multi_bad = vec![vec![ext.clone()], vec![vec![Coord::new(1.0, 1.0)]]];
        assert!(validated_polygon_parts(&multi_bad).is_err());
    }

    #[test]
    fn parse_bands_str_validation_and_boundaries() {
        let total = 3usize;

        // Valid formats
        assert_eq!(parse_bands_str("", total).unwrap(), vec![0]);
        assert_eq!(parse_bands_str("   ", total).unwrap(), vec![0]);
        assert_eq!(parse_bands_str("all", total).unwrap(), vec![0, 1, 2]);
        assert_eq!(parse_bands_str("ALL", total).unwrap(), vec![0, 1, 2]);
        assert_eq!(parse_bands_str("1", total).unwrap(), vec![0]);
        assert_eq!(parse_bands_str("3", total).unwrap(), vec![2]); // boundary: total_bands
        assert_eq!(parse_bands_str("1, 2", total).unwrap(), vec![0, 1]);
        assert_eq!(parse_bands_str("[1, 2, 3]", total).unwrap(), vec![0, 1, 2]);
        assert_eq!(parse_bands_str("1; 3", total).unwrap(), vec![0, 2]);
        assert_eq!(parse_bands_str(" 1   2 ", total).unwrap(), vec![0, 1]);

        // De-duplication
        assert_eq!(parse_bands_str("1, 1, 2, 2, 3", total).unwrap(), vec![0, 1, 2]);

        // Boundary violations and negative
        assert!(parse_bands_str("0", total).is_err(), "0 is invalid (1-based)");
        assert!(parse_bands_str("-1", total).is_err(), "negative band is invalid");
        assert!(parse_bands_str("4", total).is_err(), "out of range band is invalid");
        assert!(parse_bands_str("999", total).is_err(), "out of range band is invalid");

        // Decimals and non-finite
        assert!(parse_bands_str("1.5", total).is_err(), "decimal band is invalid");
        assert_eq!(parse_bands_str("1.0", total).unwrap(), vec![0]); // 1.0 has fract == 0.0
        assert!(parse_bands_str("NaN", total).is_err(), "NaN is invalid");
        assert!(parse_bands_str("Infinity", total).is_err(), "Infinity is invalid");

        // Malformed strings
        assert!(parse_bands_str("abc", total).is_err(), "non-numeric string is invalid");
        assert!(parse_bands_str("[]", total).is_err(), "empty brackets are invalid");
        assert!(parse_bands_str("[   ]", total).is_err(), "whitespace brackets are invalid");
        assert!(parse_bands_str("1,,2", total).is_err(), "empty item between commas is invalid");
        assert!(parse_bands_str(",", total).is_err(), "standalone comma is invalid");
        assert!(parse_bands_str(";", total).is_err(), "standalone semicolon is invalid");
    }

    /// A polar zone held in its own system on a Web Mercator raster near the pole: the zone's
    /// outline lands south of the raster, its inside on it. Every cell whose centre is in the zone
    /// counts, as a scan of them all finds.
    #[test]
    fn a_polar_zone_counts_the_cells_inside_it_beyond_its_outline() {
        let merc = Crs::WebMercator.transformer().unwrap_or_else(|e| panic!("{e}"));
        let (Some(sw), Some(ne)) = (merc.from_lonlat(Coord::new(-10.0, 84.0)), merc.from_lonlat(Coord::new(10.0, 85.0))) else {
            panic!("the corners are in Web Mercator")
        };
        let cell = 5_000.0;
        let (w, h) = (((ne.x - sw.x) / cell).ceil() as u32, ((ne.y - sw.y) / cell).ceil() as u32);
        let gt = GeoTransform { origin_x: sw.x, origin_y: ne.y, pixel_width: cell, pixel_height: -cell };
        let r = Raster::new("polar", w, h, vec![vec![1.0; (w * h) as usize]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32")
            .unwrap_or_else(|e| panic!("{e}"));
        // NSIDC Sea Ice Polar Stereographic North: squares of 1,000 km each way about the pole,
        // their sides near 77°N to 81°N.
        let polar = Crs::Epsg(3413);
        // Centred on the pole, and off it.
        let to_polar = polar.transformer().unwrap_or_else(|e| panic!("{e}"));
        // The last reaches far north and east: no sample inside it lands near the pole.
        for (x0, x1, y0, y1) in [(-1e6, 1e6, -1e6, 1e6), (-0.9e6, 1.1e6, -1.05e6, 0.95e6), (-1e6, 31e6, -1e6, 31e6)] {
            let ring = vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)];
            let mut inside = 0;
            for row in 0..h {
                for col in 0..w {
                    let c = r.transform.to_world(f64::from(col) + 0.5, f64::from(row) + 0.5);
                    let p = merc.to_lonlat(c).and_then(|ll| to_polar.from_lonlat(ll)).unwrap_or_else(|| panic!("{c:?} is in EPSG:3413"));
                    inside += usize::from(p.x > x0 && p.x < x1 && p.y > y0 && p.y < y1);
                }
            }
            assert!(inside > 1000, "{inside} cells are in the zone");
            let got = zonal_means_in(&r, polar, &[0], &[vec![ring]]).unwrap_or_else(|e| panic!("{e}"));
            assert_eq!(got, Some((vec![1.0], inside)), "{x0} {x1} {y0} {y1}");
        }
    }

    #[test]
    fn band_math_ignores_nodata_in_unreferenced_band() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let b1 = vec![10.0, NODATA, 30.0, 40.0];
        let b2 = vec![NODATA, 2.0, NODATA, 4.0];
        let r = Raster::new("m", 2, 2, vec![b1, b2], gt, Crs::LonLat, Some(NODATA as f64), ColorHint::Gray, "Float32").unwrap();
        let out = band_math(&r, "b1 * 2").unwrap();
        assert_eq!(out, vec![20.0, NODATA, 60.0, 80.0]);
        let both = band_math(&r, "b1 + b2").unwrap();
        assert_eq!(both, vec![NODATA, NODATA, NODATA, 44.0]);
    }

    #[test]
    fn band_math_guarded_leaves_undefined_cells_without_a_value_and_counts_them() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let b1 = vec![1.0, 2.0, 3.0, 4.0];
        let b2 = vec![0.5, 0.0, -1.0, NODATA];
        let r = Raster::new("g", 2, 2, vec![b1, b2], gt, Crs::LonLat, Some(NODATA as f64), ColorHint::Gray, "Float32").unwrap();
        // Band 2 at or below 0 is undefined: two cells; the cell with no value in it isn't counted.
        let (cells, past, skipped) = band_math_guarded(&r, "b1 / b2", &[Undefined::AtMost(2, 0.0)]).unwrap();
        assert_eq!((cells, past, skipped), (vec![2.0, NODATA, NODATA, NODATA], 0, 2));
        let (cells, _, skipped) = band_math_guarded(&r, "b1 + b2", &[Undefined::AtLeast(1, 3.0)]).unwrap();
        assert_eq!((cells, skipped), (vec![1.5, 2.0, NODATA, NODATA], 2));
        // Nothing undefined: nothing counted.
        assert_eq!(band_math_guarded(&r, "b1", &[Undefined::AtMost(2, -5.0)]).unwrap().2, 0);
        // Any of several conditions: 1 + 0.5 is the sum, and band 1 is 3.5 or more in the last cell.
        let either = [Undefined::SumIs(1, 2, 1.5), Undefined::AtLeast(1, 3.5)];
        assert_eq!(band_math_guarded(&r, "b1 + b2", &either).unwrap(), (vec![NODATA, 2.0, 2.0, NODATA], 0, 2));
        // A sum met only within the rounding of the stored values counts too (0.1 and -0.6 add to
        // -0.5000000224 as stored); one a little further off doesn't.
        let near = vec![0.1, 0.1, 0.1];
        let other = vec![-0.6, -0.6001, -0.4];
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("s", 3, 1, vec![near, other], gt, Crs::LonLat, Some(NODATA as f64), ColorHint::Gray, "Float32").unwrap();
        let (cells, _, skipped) = band_math_guarded(&r, "b1", &[Undefined::SumIs(1, 2, -0.5)]).unwrap();
        assert_eq!((cells, skipped), (vec![NODATA, 0.1, 0.1], 1));
    }

    #[test]
    fn raster_ops_turn_f64_to_f32_overflow_into_nodata() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new(
            "big",
            2,
            1,
            vec![vec![1e20f32, 2.0], vec![1e20f32, 3.0]],
            gt,
            Crs::LonLat,
            Some(NODATA as f64),
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        // Each cell past the range is counted, and said; a clean result says nothing.
        assert_eq!(band_math_reported(&r, "b1 * b2").unwrap(), (vec![NODATA, 6.0], 1));
        assert_eq!(band_math_reported(&r, "b1 + b2").unwrap(), (vec![2e20, 5.0], 0));
        assert_eq!(past_f32_note(1).as_deref(), Some("1 cell past the range of 32-bit floats (±3.4 × 10^38) has no value"));
        assert_eq!(past_f32_note(0), None);

        let remapped = remap(&r, 0, &[(0.0, 10.0, 1e40)], true).unwrap();
        assert_eq!((remapped.cells[1], remapped.past_f32), (NODATA, 1));
        assert_eq!(remap(&r, 0, &[(0.0, 10.0, 1e30)], true).unwrap().past_f32, 0);

        let past =
            |r: &Raster| r.lost.texts().filter(|t| t.contains("past the range of 32-bit floats")).map(String::from).collect::<Vec<_>>();
        let pts = vec![(Coord::new(0.0, 0.0), 1e40), (Coord::new(1.0, 1.0), 1e40)];
        let ext = Extent::new(0.0, 0.0, 1.0, 1.0);
        let idw_r = idw(&pts, &ext, 0.5, 2.0, 0, "idw", Crs::LonLat).unwrap();
        assert!(idw_r.bands[0].data.iter().all(|&v| v == NODATA), "{:?}", idw_r.bands[0].data);
        assert_eq!(past(&idw_r), vec!["4 cells past the range of 32-bit floats (±3.4 × 10^38) have no value".to_string()]);

        let vp = crate::kriging::auto_variogram(&pts, &ext, crate::kriging::VariogramModel::Spherical);
        let krig_r = crate::kriging::kriging(&pts, &ext, 0.5, &vp, 2, "krig", Crs::LonLat).unwrap();
        assert!(krig_r.bands[0].data.iter().all(|&v| v == NODATA), "{:?}", krig_r.bands[0].data);
        // Each note names the output that lost the values: here the prediction.
        assert_eq!(past(&krig_r), vec!["krig: 4 cells past the range of 32-bit floats (±3.4 × 10^38) have no value".to_string()]);
        // Values that fit but spread past it: the prediction keeps them, the variance can't.
        let spread = vec![(Coord::new(0.0, 0.0), 0.0), (Coord::new(1.0, 1.0), 1e30)];
        let vp = crate::kriging::auto_variogram(&spread, &ext, crate::kriging::VariogramModel::Spherical);
        let spread_r = crate::kriging::kriging(&spread, &ext, 0.5, &vp, 2, "krig", Crs::LonLat).unwrap();
        let notes = past(&spread_r);
        assert!(!notes.is_empty() && notes.iter().all(|n| n.starts_with("krig_variance: ")), "{notes:?}");

        let clean = vec![(Coord::new(0.0, 0.0), 1.0), (Coord::new(1.0, 1.0), 3.0)];
        assert!(past(&idw(&clean, &ext, 0.5, 2.0, 0, "idw", Crs::LonLat).unwrap()).is_empty());
        let vp = crate::kriging::auto_variogram(&clean, &ext, crate::kriging::VariogramModel::Spherical);
        assert!(past(&crate::kriging::kriging(&clean, &ext, 0.5, &vp, 2, "krig", Crs::LonLat).unwrap()).is_empty());
    }

    #[test]
    fn viewshed_default_heights_is_bilinear() {
        assert_eq!(Heights::default(), Heights::Bilinear);
    }

    #[test]
    fn viewshed_rejects_non_finite_observer_height() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 0.003, pixel_width: 0.001, pixel_height: -0.001 };
        let r = Raster::new("dem", 3, 3, vec![vec![100.0; 9]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let obs = Coord::new(0.0015, 0.0015);
        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            assert!(viewshed(&r, 0, obs, bad, 1_000.0, Heights::Nearest).is_err(), "height={bad}");
        }
    }

    #[test]
    fn profile_guards_nan_and_interpolates_across_antimeridian() {
        // Global 1-degree LonLat raster: elevation 100 near +/-180 deg, 0 elsewhere.
        let (w, h) = (360u32, 10u32);
        let mut data = vec![0.0f32; (w * h) as usize];
        for row in 0..h {
            for col in 0..w {
                let lon = -180.0 + col as f64 + 0.5;
                if lon.abs() >= 178.0 {
                    data[(row * w + col) as usize] = 100.0;
                }
            }
        }
        let gt = GeoTransform { origin_x: -180.0, origin_y: 5.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("dem", w, h, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();

        // A path with a NaN coordinate must not emit NaN samples.
        let nan_prof = profile(&r, 0, &[Coord::new(0.0, 0.0), Coord::new(f64::NAN, 0.0)], 500);
        assert!(nan_prof.is_empty(), "expected empty profile for NaN path, got {} samples", nan_prof.len());

        // Crossing the antimeridian from 179 to -179 must interpolate along the 2-degree arc
        // across +/-180 rather than sweeping across longitude 0.
        let prof = profile(&r, 0, &[Coord::new(179.0, 0.0), Coord::new(-179.0, 0.0)], 20);
        assert_eq!(prof.len(), 20);
        for &(d, c, z) in &prof {
            assert!(d.is_finite() && c.is_finite());
            assert!(c.x.abs() >= 178.999 && c.x.abs() <= 180.0, "sample swept away from antimeridian: {c:?}");
            assert_eq!(z, Some(100.0), "expected antimeridian elevation at {c:?}");
        }
        // Westbound across the antimeridian (-179 to 179) also stays on the short arc.
        let prof_west = profile(&r, 0, &[Coord::new(-179.0, 0.0), Coord::new(179.0, 0.0)], 21);
        assert_eq!(prof_west.len(), 21);
        for &(d, c, _) in &prof_west {
            assert!(d.is_finite() && c.is_finite());
            assert!(c.x.abs() >= 178.999 && c.x.abs() <= 180.0, "westbound sample swept away: {c:?}");
        }

        // Regional raster spanning 179..183 deg: wrapped samples past 180 (e.g. -179.5) must still
        // resolve onto the raster's columns via its longitude wrap.
        let reg_gt = GeoTransform { origin_x: 179.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let reg = Raster::new("regional", 4, 4, vec![vec![250.0; 16]], reg_gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let prof_reg = profile(&reg, 0, &[Coord::new(179.5, 0.0), Coord::new(-177.5, 0.0)], 13);
        assert_eq!(prof_reg.len(), 13);
        for &(d, c, z) in &prof_reg {
            assert!(d.is_finite() && c.is_finite());
            assert_eq!(z, Some(250.0), "regional antimeridian raster missed elevation at {c:?}");
        }

        // Longitudes given more than 540 degrees apart (359 and -359, i.e. -1 and 1) still run
        // the short way, through 0, not round the far side through 180.
        let prof_turns = profile(&r, 0, &[Coord::new(359.0, 0.0), Coord::new(-359.0, 0.0)], 11);
        assert_eq!(prof_turns.len(), 11);
        for &(_, c, z) in &prof_turns {
            assert!(c.x.abs() <= 1.0 + 1e-9, "sample left the short arc: {c:?}");
            assert_eq!(z, Some(0.0), "{c:?}");
        }
        let mid = prof_turns.get(5).map(|s| s.1.x);
        assert!(mid.is_some_and(|x| x.abs() < 1e-9), "{mid:?}");

        // A leg already the short way keeps the path's own longitudes: 190..195 stays there (not
        // -170..-165) and still reads the raster, which runs -180..180, at its wrapped columns.
        let prof_east = profile(&r, 0, &[Coord::new(178.5, 0.0), Coord::new(181.5, 0.0)], 6);
        assert_eq!(prof_east.len(), 6);
        for &(_, c, z) in &prof_east {
            assert!((178.5..=181.5).contains(&c.x), "sample left the path's frame: {c:?}");
            assert_eq!(z, Some(100.0), "{c:?}");
        }
        let prof_frame = profile(&r, 0, &[Coord::new(190.0, 0.0), Coord::new(195.0, 0.0)], 6);
        assert!(prof_frame.iter().all(|s| (190.0..=195.0).contains(&s.1.x) && s.2 == Some(0.0)), "{prof_frame:?}");
    }

    /// A DEM in feet sees as far as the same ground in metres: its radius is metres, not feet
    /// (#3346). 200 × 200 flat cells of 10 US survey feet (3.048 m), seen 1.7 m up from the
    /// middle, 300 m around: π · 98.4² cells, in either system.
    #[test]
    fn a_viewshed_on_a_dem_in_feet_takes_its_radius_in_metres() {
        let seen = |crs: Crs, cell: f64, x0: f64, y0: f64| {
            let transform = GeoTransform { origin_x: x0, origin_y: y0, pixel_width: cell, pixel_height: -cell };
            let flat = Raster::new("flat", 200, 200, vec![vec![0.0; 40_000]], transform, crs, None, ColorHint::Gray, "Float32")
                .unwrap_or_else(|e| panic!("{e}"));
            let eye = flat.transformer().to_lonlat(transform.to_world(100.5, 100.5)).unwrap_or_else(|| panic!("no eye"));
            let vs = viewshed(&flat, 0, eye, 1.7, 300.0, Heights::Nearest).unwrap_or_else(|e| panic!("{e}"));
            vs.cells.iter().filter(|v| **v == 1.0).count()
        };
        let feet = Crs::Epsg(2263);
        let metre = feet.metres_per_unit();
        assert!((metre - 1200.0 / 3937.0).abs() < 1e-12, "{metre}");
        let in_feet = seen(feet, 10.0, 980_000.0, 200_000.0);
        let in_metres = seen(Crs::Epsg(32618), 10.0 * metre, 585_000.0, 4_510_000.0);
        assert_eq!(in_feet, in_metres);
        let circle = std::f64::consts::PI * (300.0 / (10.0 * metre)).powi(2);
        assert!((in_feet as f64 / circle - 1.0).abs() < 0.02, "{in_feet} cells, {circle} in the circle");
    }

    #[test]
    fn band_math_parser_functions_precedence_and_errors() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("dem", 1, 1, vec![vec![4.0]], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let eval1 = |expr: &str| band_math(&r, expr).unwrap()[0];

        // Precedence: ^ right-associative and binds tighter than unary minus on its left.
        assert_eq!(eval1("-2^2"), -4.0);
        assert_eq!(eval1("(-2)^2"), 4.0);
        assert_eq!(eval1("2^3^2"), 512.0);
        assert_eq!(eval1("2^-3"), 0.125);
        assert_eq!(eval1("-2^-3"), -0.125);
        assert_eq!(eval1("1 + 2 < 4 and 0"), 0.0);
        assert_eq!(eval1("1 + 2 < 4 AND 1"), 1.0);
        assert_eq!(eval1("1 or 0 and 0"), 1.0);
        assert_eq!(eval1("NOT 0 and 0"), 0.0);
        assert_eq!(eval1("not 1 + 2 < 3"), 1.0);

        // Every comparison operator.
        assert_eq!(eval1("b1 < 5"), 1.0);
        assert_eq!(eval1("b1 <= 4"), 1.0);
        assert_eq!(eval1("b1 > 4"), 0.0);
        assert_eq!(eval1("b1 >= 4"), 1.0);
        assert_eq!(eval1("b1 == 4"), 1.0);
        assert_eq!(eval1("b1 != 4"), 0.0);

        // Every math function (and case insensitivity).
        assert_eq!(eval1("sqrt(b1)"), 2.0);
        assert_eq!(eval1("SQRT(9)"), 3.0);
        assert_eq!(eval1("pow(2, 5)"), 32.0);
        assert_eq!(eval1("abs(-b1)"), 4.0);
        assert!((eval1("exp(1)") - std::f32::consts::E).abs() < 1e-6);
        assert!((eval1("ln(exp(2))") - 2.0).abs() < 1e-6);
        assert!((eval1("log10(1000)") - 3.0).abs() < 1e-6);
        // round: half away from zero.
        assert_eq!(eval1("round(2.5)"), 3.0);
        assert_eq!(eval1("round(-2.5)"), -3.0);
        assert_eq!(eval1("round(2.4)"), 2.0);
        // floor, ceil, int (toward zero).
        assert_eq!(eval1("floor(2.9)"), 2.0);
        assert_eq!(eval1("floor(-2.1)"), -3.0);
        assert_eq!(eval1("ceil(2.1)"), 3.0);
        assert_eq!(eval1("ceil(-2.9)"), -2.0);
        assert_eq!(eval1("int(2.9)"), 2.0);
        assert_eq!(eval1("int(-2.9)"), -2.0);
        // min and max with 2+ arguments.
        assert_eq!(eval1("min(3, b1, -1, 10)"), -1.0);
        assert_eq!(eval1("max(3, b1, -1, 10)"), 10.0);

        // Unknown names refused at parse time with the list of known functions and variables.
        let err = band_math(&r, "bogus(b1)").unwrap_err();
        assert!(
            err.contains("bogus") && err.contains("sqrt") && err.contains("con") && err.contains("nodata") && err.contains("'layer'"),
            "{err}"
        );
        let err = band_math(&r, "b1 + cover").unwrap_err();
        assert!(err.contains("cover") && err.contains("sqrt") && err.contains("'layer'"), "{err}");

        // Wrong argument counts refused with the function's arity.
        assert!(band_math(&r, "sqrt()").unwrap_err().contains("1 argument"));
        assert!(band_math(&r, "sqrt(1, 2)").unwrap_err().contains("1 argument"));
        assert!(band_math(&r, "pow(2)").unwrap_err().contains("2 arguments"));
        assert!(band_math(&r, "min(1)").unwrap_err().contains("at least 2 arguments"));
        assert!(band_math(&r, "max()").unwrap_err().contains("at least 2 arguments"));
        assert!(band_math(&r, "con(1)").unwrap_err().contains("2 or 3 arguments"));
        assert!(band_math(&r, "con(1, 2, 3, 4)").unwrap_err().contains("2 or 3 arguments"));
        assert!(band_math(&r, "setnull(1)").unwrap_err().contains("2 arguments"));
        assert!(band_math(&r, "isnull(1, 2)").unwrap_err().contains("1 argument"));
        assert!(band_math(&r, "nodata()").unwrap_err().contains("no arguments"));

        // Layer ref extraction and escaping.
        let refs = band_math_refs("'Land Cover' + 'a''b'.b2 + 'land cover'").unwrap();
        assert_eq!(refs, vec![BandRef { layer: "Land Cover".into(), band: 0 }, BandRef { layer: "a'b".into(), band: 1 }]);
    }

    #[test]
    fn band_math_nodata_propagation_and_conditionals() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("r", 4, 1, vec![vec![-5.0, 0.0, 10.0, -9999.0]], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32")
            .unwrap();

        // NoData literal & isnull.
        assert_eq!(band_math(&r, "nodata").unwrap(), vec![NODATA; 4]);
        assert_eq!(band_math(&r, "isnull(b1)").unwrap(), vec![0.0, 0.0, 0.0, 1.0]);
        assert_eq!(band_math(&r, "isnull(nodata)").unwrap(), vec![1.0; 4]);
        assert_eq!(band_math(&r, "isnull(sqrt(b1))").unwrap(), vec![1.0, 0.0, 0.0, 1.0]);
        assert_eq!(band_math(&r, "isnull(ln(b1))").unwrap(), vec![1.0, 1.0, 0.0, 1.0]);

        // Strict NoData propagation through pow, min, max, comparisons, and, or, not.
        assert_eq!(band_math(&r, "pow(nodata, 0)").unwrap(), vec![NODATA; 4]);
        assert_eq!(band_math(&r, "pow(1, nodata)").unwrap(), vec![NODATA; 4]);
        assert_eq!(band_math(&r, "min(1, b1)").unwrap(), vec![-5.0, 0.0, 1.0, NODATA]);
        assert_eq!(band_math(&r, "max(1, b1)").unwrap(), vec![1.0, 1.0, 10.0, NODATA]);
        assert_eq!(band_math(&r, "0 and b1").unwrap(), vec![0.0, 0.0, 0.0, NODATA]);
        assert_eq!(band_math(&r, "1 or b1").unwrap(), vec![1.0, 1.0, 1.0, NODATA]);
        assert_eq!(band_math(&r, "not b1").unwrap(), vec![0.0, 1.0, 0.0, NODATA]);
        assert_eq!(band_math(&r, "b1 == nodata").unwrap(), vec![NODATA; 4]);

        // con: optional b (false -> NoData), lazy branch evaluation, NoData condition -> NoData.
        assert_eq!(band_math(&r, "con(b1 > 0, b1 * 2)").unwrap(), vec![NODATA, NODATA, 20.0, NODATA]);
        assert_eq!(band_math(&r, "con(b1 > 0, b1, nodata)").unwrap(), vec![NODATA, NODATA, 10.0, NODATA]);
        assert_eq!(band_math(&r, "con(b1 >= 0, b1, 99)").unwrap(), vec![99.0, 0.0, 10.0, NODATA]);
        assert_eq!(band_math(&r, "con(isnull(b1), -1, b1)").unwrap(), vec![-5.0, 0.0, 10.0, -1.0]);
        // Unchosen branch holding NoData does not contaminate chosen branch.
        assert_eq!(band_math(&r, "con(b1 < 0, 1, sqrt(b1))").unwrap(), vec![1.0, 0.0, 10.0f32.sqrt(), NODATA]);

        // setnull: true -> NoData, false -> a, NoData cond -> NoData.
        assert_eq!(band_math(&r, "setnull(b1 <= 0, b1)").unwrap(), vec![NODATA, NODATA, 10.0, NODATA]);
        assert_eq!(band_math(&r, "setnull(b1 == 0, 1 / b1)").unwrap(), vec![-0.2, NODATA, 0.1, NODATA]);
    }

    #[test]
    fn band_math_issue_4257_data_and_parallel_equivalence() {
        let gt = GeoTransform { origin_x: 500_000.0, origin_y: 3_000_000.0, pixel_width: 1000.0, pixel_height: -1000.0 };
        let dem = Raster::new(
            "dem",
            4,
            2,
            vec![vec![-4000.0, -1000.0, -250.0, -10.0, -100.0, -1.0, 5.0, 120.0]],
            gt,
            Crs::Epsg(32628),
            Some(-9999.0),
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let cover_vals = vec![1.0, 1.0, 2.0, 2.0, 1.0, 2.0, 2.0, 3.0];

        let wave_int = band_math(&dem, "con('dem' < 0, int(sqrt(9.80665 * -b1)), 0)").unwrap();
        assert_eq!(wave_int, vec![198.0, 99.0, 49.0, 9.0, 31.0, 3.0, 0.0, 0.0]);

        let wave_raw = band_math(&dem, "sqrt(9.80665 * -b1)").unwrap();
        let expected_sea = [198.05707f32, 99.028534, 49.514267, 9.902853, 31.31557, 3.131557];
        for (got, want) in wave_raw.iter().take(6).zip(expected_sea) {
            assert!((got - want).abs() < 1e-3, "got {got}, want {want}");
        }
        assert_eq!(wave_raw[6], NODATA);
        assert_eq!(wave_raw[7], NODATA);

        let extras = [ExtraBand { layer: "cover", band: 0, data: &cover_vals, nodata: Some(0.0) }];
        let (prod, past) = band_math_with_extras(&dem, "b1 * 'cover'", &extras).unwrap();
        assert_eq!(past, 0);
        assert_eq!(prod, vec![-4000.0, -1000.0, -500.0, -20.0, -100.0, -2.0, 10.0, 360.0]);

        // Parallel vs single-thread bit-exactness on new operations.
        let one = band_math_extras_on(Some(1), &dem, "con('dem' < 0, int(sqrt(9.80665 * -b1)), 0)", &[], &[]).unwrap().0;
        let par = band_math_extras_on(Some(4), &dem, "con('dem' < 0, int(sqrt(9.80665 * -b1)), 0)", &[], &[]).unwrap().0;
        assert_eq!(one.iter().map(|v| v.to_bits()).collect::<Vec<_>>(), par.iter().map(|v| v.to_bits()).collect::<Vec<_>>());
    }

    #[test]
    fn zonal_mask_rejects_hole_outside_exterior_and_wraps_0_360_and_detects_custom_web_mercator() {
        // 1. Hole strictly outside exterior is rejected instead of counting as positive area (#2643).
        let ext = vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 10.0), Coord::new(0.0, 10.0)];
        let good_hole = vec![Coord::new(2.0, 2.0), Coord::new(4.0, 2.0), Coord::new(4.0, 4.0), Coord::new(2.0, 4.0)];
        let touching_hole = vec![Coord::new(0.0, 2.0), Coord::new(4.0, 2.0), Coord::new(4.0, 4.0), Coord::new(0.0, 4.0)];
        let bad_hole = vec![Coord::new(20.0, 20.0), Coord::new(22.0, 20.0), Coord::new(22.0, 22.0), Coord::new(20.0, 22.0)];
        assert!(transform_polygon_to_lonlat(&[ext.clone(), good_hole], None).is_ok());
        assert!(transform_polygon_to_lonlat(&[ext.clone(), touching_hole], None).is_ok());
        assert!(matches!(transform_polygon_to_lonlat(&[ext, bad_hole], None), Err(PolygonTransformError::InvalidHole { index: 1, .. })));
        // A hole whose vertices and midpoints are inside a U-shaped exterior but whose edges cross
        // its concave notch must also be rejected.
        let u_ext = vec![
            Coord::new(0.0, 0.0),
            Coord::new(10.0, 0.0),
            Coord::new(10.0, 10.0),
            Coord::new(3.0, 10.0),
            Coord::new(3.0, 4.0),
            Coord::new(2.0, 4.0),
            Coord::new(2.0, 10.0),
            Coord::new(0.0, 10.0),
        ];
        let notch_hole = vec![Coord::new(1.0, 5.0), Coord::new(9.0, 5.0), Coord::new(9.0, 6.0), Coord::new(1.0, 6.0)];
        assert!(matches!(
            transform_polygon_to_lonlat(&[u_ext.clone(), notch_hole.clone()], None),
            Err(PolygonTransformError::InvalidHole { index: 1, .. })
        ));
        // Small geographic U-notch (1e-6 deg at lon=100, lat=45) must also reject crossing holes.
        let scale_coord = |c: Coord| Coord::new(100.0 + 1e-6 * c.x, 45.0 + 1e-6 * c.y);
        let small_u_ext: Vec<Coord> = u_ext.into_iter().map(scale_coord).collect();
        let small_notch_hole: Vec<Coord> = notch_hole.into_iter().map(scale_coord).collect();
        assert!(matches!(
            transform_polygon_to_lonlat(&[small_u_ext, small_notch_hole], None),
            Err(PolygonTransformError::InvalidHole { index: 1, .. })
        ));
        // A hole sharing a finely subdivided collinear exterior boundary must be accepted cleanly.
        let mut dense_ext: Vec<Coord> = (0..=2000).map(|i| Coord::new(i as f64, 0.0)).collect();
        dense_ext.push(Coord::new(2000.0, 10.0));
        dense_ext.push(Coord::new(0.0, 10.0));
        let shared_hole = vec![Coord::new(0.0, 0.0), Coord::new(2000.0, 0.0), Coord::new(1000.0, 5.0)];
        assert!(transform_polygon_to_lonlat(&[dense_ext, shared_hole], None).is_ok());

        // 2. Geographic raster stored in 0..360 matches a zone at -105..-95 -> 255..265 (#2643).
        let gt = GeoTransform { origin_x: 0.0, origin_y: 50.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("g", 360, 100, vec![vec![1.0; 360 * 100]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let zone = vec![vec![vec![Coord::new(-105.0, 35.0), Coord::new(-95.0, 35.0), Coord::new(-95.0, 45.0), Coord::new(-105.0, 45.0)]]];
        let (cols, rows, mask) = polygon_mask(&r, &zone).unwrap().expect("zone must wrap onto 0..360 raster");
        assert_eq!(cols, 255..265);
        assert_eq!(rows, 5..15);
        assert_eq!(mask.iter().filter(|&&b| b).count(), 100);
        // A zone at 0..1 on a 0..360 raster must not emit a redundant edge-touching +360 copy.
        let edge_zone = vec![vec![vec![Coord::new(0.0, 35.0), Coord::new(1.0, 35.0), Coord::new(1.0, 45.0), Coord::new(0.0, 45.0)]]];
        let placed = Placed::new(ToWorld::LonLat(r.transformer()), &gt, (360, 100), &edge_zone, &mut Vec::new()).unwrap().unwrap();
        assert_eq!(placed.cols, 0..1);
        // Nor on a grid that ends past 360° by a rounding, where it would stretch the window over
        // all of it (8.7 billion cells); one that holds a cell's centre there does.
        let cell = 360.0 / 131_946.0;
        let window = |origin_x: f64| {
            let gt = GeoTransform { origin_x, origin_y: 90.0, pixel_width: cell, pixel_height: -cell };
            let strip = vec![vec![Coord::new(0.0, -80.0), Coord::new(0.1, -80.0), Coord::new(0.1, 80.0), Coord::new(0.0, 80.0)]];
            let size = (131_946, 65_973);
            assert!(gt.pixel_width * f64::from(size.0) > 360.0);
            place_polygons(&r, (&gt, size), Crs::LonLat, &[strip], &mut Vec::new()).unwrap().unwrap().window()
        };
        assert_eq!(window(0.0), (0..37, 3665..62_308));
        assert_eq!(window(cell).0, 0..131_946);
        // A polygon a tenth of an overview's pixel either side of 0° keeps its window there: it
        // holds centres of the file's own cells at both edges.
        let narrow = vec![vec![Coord::new(-0.008, 10.0), Coord::new(0.008, 10.0), Coord::new(0.008, 10.1), Coord::new(-0.008, 10.1)]];
        let on = |cell: f64, size| {
            let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: cell, pixel_height: -cell };
            place_polygons(&r, (&gt, size), Crs::LonLat, std::slice::from_ref(&narrow), &mut Vec::new()).unwrap()
        };
        assert_eq!(on(0.08, (4500, 2250)).map(|p| p.window()), Some((0..4500, 998..1000)));
        let (cols, _, mask) = on(0.01, (36_000, 18_000)).unwrap().mask().unwrap().unwrap();
        assert_eq!((cols, mask.iter().filter(|&&b| b).count()), (0..36_000, 20));
        // Cancel stops it within a long ring.
        let ring = (0..10_000).map(|i| Coord::new(f64::from(i) / 1000.0, f64::from(i % 2))).collect();
        let control = crate::control::Control::cancelled_at_look(3);
        let long = || place_polygons(&r, (&gt, (360, 100)), Crs::LonLat, &[vec![ring]], &mut Vec::new()).map(|_| ());
        assert!(crate::run_under("Clip", &control, long).unwrap_err().contains("cancelled"));
        // Arbitrary integer full-turn offsets (e.g. 720..730 raster with 0..10 zone) also wrap.
        let gt720 = GeoTransform { origin_x: 720.0, origin_y: 50.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r720 = Raster::new("g720", 10, 20, vec![vec![1.0; 200]], gt720, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let zone0 = vec![vec![vec![Coord::new(0.0, 35.0), Coord::new(10.0, 35.0), Coord::new(10.0, 45.0), Coord::new(0.0, 45.0)]]];
        let (cols720, rows720, mask720) = polygon_mask(&r720, &zone0).unwrap().expect("zone must wrap onto 720..730 raster");
        assert_eq!(cols720, 0..10);
        assert_eq!(rows720, 5..15);
        assert_eq!(mask720.iter().filter(|&&b| b).count(), 100);

        // 3. Custom PROJ definition equivalent to Web Mercator is recognised (#2643).
        let custom_wm = Crs::parse("+proj=merc +a=6378137 +b=6378137 +lat_ts=0 +lon_0=0 +x_0=0 +y_0=0 +k=1 +units=m +no_defs").unwrap();
        assert!(custom_wm.is_web_mercator());
        assert!(!Crs::Epsg(32617).is_web_mercator());
    }
}
