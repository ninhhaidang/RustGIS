//! Warping a raster onto a north-up grid through a control-point fit ([`crate::georef::Fit`]), and
//! projecting one onto a grid of another coordinate system, cell size and extent ([`project`]).
//!
//! `GeoTransform` has no rotation terms, so an image that a fit turns, shears or bends can only be
//! placed by resampling it. Every cell of the output grid is taken back through the fit (after
//! reprojection, when the output's coordinate system isn't the one the control points are in) to a
//! position in the image and sampled there; cells whose position falls outside the image are
//! no data.
//!
//! The way back to the image is computed exactly at five places of a stretch of a row, up to
//! [`LONG`] cells: its ends, middle and quarters. The cells between are placed on the curve of the
//! fourth degree through the five. Where the parabola through the ends and the middle is off by more
//! than [`TOLERANCE`] image pixels at a quarter, the stretch is halved, and one of [`STEP`] cells
//! computed exactly. Only the quarters are compared with the parabola, so this bounds the cells
//! between no further than the way back is smooth: on the maps the tests compare cell by cell, none
//! lies more than [`TOLERANCE`] off its exact position.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, Ordering};

use rustgis_data::loss::{LossCode, Note};
use rustgis_data::memory::Holding;
use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, SampleGrid, Transformer, max_samples};
use rustgis_geom::Coord;

use crate::georef::Fit;

/// The cells of a stretch of the way back to the image that isn't halved further.
const STEP: usize = 8;
/// The most cells between two exact transforms, where the way back bends little.
const LONG: usize = 256;
/// The most, in image pixels, a stretch's parabola may be off the exact position at its quarters. Straight lines within
/// 0.125, as GDAL's default, gave 2.7 % of the cells of a UTM map the pixel beside theirs.
const TOLERANCE: f64 = 0.0005;
/// Points along each side of the image when its footprint is measured.
const EDGE_POINTS: usize = 64;
/// Divisions of the image each way for the lattice of points inside it.
const INTERIOR_POINTS: usize = 32;
/// What one output column costs in working buffers, in `f32` samples: its image position (24
/// bytes), and 4 bytes of room.
const COLUMN_COST: f64 = 7.0;

/// The way from an output coordinate back to an image position, shared by the threads that make
/// the rows.
type Source<'a> = dyn Fn(f64, f64) -> Option<(f64, f64)> + Sync + 'a;

/// How cells are sampled from the image.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resampling {
    /// The pixel the position falls in: values are kept, which is right for classes.
    Nearest,
    /// The four nearest pixel centres, by distance.
    Bilinear,
    /// Catmull-Rom over the sixteen nearest, kept within the band's range; where one of them has
    /// no value, bilinear.
    Cubic,
}

impl Resampling {
    pub fn parse(s: &str) -> Option<Resampling> {
        match s.trim().to_ascii_lowercase().as_str() {
            "nearest" => Some(Resampling::Nearest),
            "bilinear" => Some(Resampling::Bilinear),
            "cubic" => Some(Resampling::Cubic),
            _ => None,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Resampling::Nearest => "nearest",
            Resampling::Bilinear => "bilinear",
            Resampling::Cubic => "cubic",
        }
    }
}

/// What to warp onto.
#[derive(Clone, Debug)]
pub struct Options {
    /// The output grid's coordinate system.
    pub crs: Crs,
    /// The coordinate system of the fit's map coordinates.
    pub points_crs: Crs,
    pub resampling: Resampling,
    /// Cell size in the output's units; about the image pixel's size on the ground when `None`.
    pub cell: Option<f64>,
    pub name: String,
}

/// Map coordinates of the fit, to and from the output's coordinate system.
struct Reproject {
    from: Transformer,
    to: Transformer,
    same: bool,
}

impl Reproject {
    fn new(points: Crs, out: Crs) -> Result<Reproject, String> {
        // A local engineering drawing has no place on the globe to warp it to, nor another grid in it (#1971).
        if let Some(e) = points.engineering_mismatch(out) {
            return Err(e);
        }
        Ok(Reproject { from: points.transformer()?, to: out.transformer()?, same: points == out })
    }

    /// Fit coordinates to output coordinates.
    fn forward(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if self.same {
            return (x.is_finite() && y.is_finite()).then_some((x, y));
        }
        let c = self.to.from_lonlat(self.from.to_lonlat(Coord::new(x, y))?)?;
        Some((c.x, c.y))
    }

    /// Output coordinates to fit coordinates.
    fn back(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        if self.same {
            return (x.is_finite() && y.is_finite()).then_some((x, y));
        }
        let c = self.from.from_lonlat(self.to.to_lonlat(Coord::new(x, y))?)?;
        Some((c.x, c.y))
    }
}

/// Where a fit puts the file's pixels, and the way back, in longitude and latitude: what [`warp`] places the image by,
/// made once for many positions (the systems are set up here, not for each one).
pub struct Placement {
    fit: Fit,
    re: Reproject,
    out: Transformer,
}

impl Placement {
    /// The placement of `fit`, whose map coordinates are in `points_crs`, on a grid in `crs`.
    pub fn new(fit: Fit, points_crs: Crs, crs: Crs) -> Result<Placement, String> {
        Ok(Placement { re: Reproject::new(points_crs, crs)?, out: crs.transformer()?, fit })
    }

    /// The longitude and latitude the fit puts the file's pixel position (`col`, `row`) at. The warp samples through the
    /// fit's way back, which for a fit that is not exact (more points than the transform needs, or a polynomial) is its own
    /// least-squares fit: the two differ by about the fit's residual.
    pub fn lonlat_of(&self, col: f64, row: f64) -> Option<Coord> {
        let (x, y) = self.fit.to_map(col, row).and_then(|(x, y)| self.re.forward(x, y))?;
        self.out.to_lonlat_unnoted(Coord::new(x, y)).filter(|c| c.x.is_finite() && c.y.is_finite())
    }

    /// The file's pixel position (column, row) under a place in longitude and latitude on the warped image: the way back
    /// of the placement the warp samples through, so a feature seen on the image is found where the file has it.
    pub fn file_of(&self, lon: f64, lat: f64) -> Option<(f64, f64)> {
        let out = self.out.from_lonlat(Coord::new(lon, lat))?;
        self.re.back(out.x, out.y).and_then(|(x, y)| self.fit.to_pixel(x, y)).filter(|(c, r)| c.is_finite() && r.is_finite())
    }
}

/// Reads pixels at fractional image positions.
struct Sampler<'a> {
    grid: SampleGrid,
    window: Option<Window>,
    r: &'a Raster,
    method: Resampling,
    /// The band whose value weighs the others (alpha), if the image has one.
    alpha: Option<usize>,
    /// Whole-number pixel types are rounded.
    round: bool,
}

/// Placement of a source part in the full image's pixel coordinates.
#[derive(Clone, Copy)]
struct Window {
    size: (u32, u32),
    at: (u32, u32),
    transform: GeoTransform,
}

impl Sampler<'_> {
    fn size(&self) -> (u32, u32) {
        self.window.map_or_else(|| self.grid.size(), |w| w.size)
    }

    fn index(&self, col: usize, row: usize) -> Option<usize> {
        let (col, row) = match self.window {
            Some(w) => (col.checked_sub(w.at.0 as usize)?, row.checked_sub(w.at.1 as usize)?),
            None => (col, row),
        };
        self.grid.index(col, row)
    }

    /// The value of band `b` at index `idx`, if it is a real measurement.
    fn at(&self, b: usize, idx: Option<usize>) -> Option<f32> {
        let v = *self.r.bands.get(b)?.data.get(idx?)?;
        self.r.is_valid(v).then_some(v)
    }

    /// Every band at image position (`c`, `row`), in pixels from the top left corner; NaN where
    /// there's no value. The position must be inside the image. Returns whether the window
    /// was missing a pixel needed by this sample.
    fn sample(&self, c: f64, row: f64, out: &mut [f32]) -> bool {
        let (w, h) = self.size();
        let missing = std::cell::Cell::new(false);
        let index = |i: i64, j: i64| {
            let idx = self.index(i.clamp(0, i64::from(w) - 1) as usize, j.clamp(0, i64::from(h) - 1) as usize);
            if idx.is_none() && self.window.is_some() {
                missing.set(true);
            }
            idx
        };
        // The pixel under the position. The 1e-10 (as in GDAL) keeps a position a rounding error
        // below a pixel's edge in the pixel after it.
        let centre = index((c + 1e-10).floor() as i64, (row + 1e-10).floor() as i64);
        if self.method == Resampling::Nearest {
            for (b, o) in out.iter_mut().enumerate() {
                *o = self.at(b, centre).unwrap_or(f32::NAN);
            }
            return missing.get();
        }
        // Pixel centres are at half integers.
        let (u, v) = (c - 0.5, row - 0.5);
        let (i0, j0) = (u.floor() as i64, v.floor() as i64);
        let (fu, fv) = (u - i0 as f64, v - j0 as f64);
        // A position on a pixel with no value has none either, as in GDAL, rather than the mean of
        // the neighbours that have one (#973). That includes NaN in a raster without a no-data
        // value (gdalwarp with `-srcnodata nan`). The pixel has no value only where every band
        // but alpha is no-data, as gdalwarp's default (`UNIFIED_SRC_NODATA=PARTIAL`) has it: a
        // colour pixel with one channel at the no-data value keeps its value, and that channel
        // blends from the neighbours. At the pixel's exact centre only that pixel weighs, so the
        // channel has no value there, as in gdalwarp.
        if (0..out.len()).all(|b| Some(b) == self.alpha || self.at(b, centre).is_none()) {
            out.fill(f32::NAN);
            return missing.get();
        }
        for (b, o) in out.iter_mut().enumerate() {
            let cubic = (self.method == Resampling::Cubic).then(|| self.cubic(b, &index, i0, j0, fu, fv)).flatten();
            *o = cubic.unwrap_or_else(|| self.bilinear(b, &index, i0, j0, fu, fv));
            if self.round && o.is_finite() {
                *o = o.round();
            }
        }
        missing.get()
    }

    /// The one band sampled where its rows are the image's own and nothing weighs or adds to it,
    /// with the image's size: [`Sampler::plain`] then gives what [`Sampler::sample`] does.
    fn plain_band(&self) -> Option<(&[f32], usize, usize)> {
        let [band] = self.r.bands.as_slice() else { return None };
        let (w, h) = self.grid.size();
        let (w, h) = (w as usize, h as usize);
        let plain =
            self.window.is_none() && self.alpha.is_none() && self.grid.is_upright() && self.method != Resampling::Cubic && w > 0 && h > 0;
        (plain && band.data.len() == w.checked_mul(h)?).then_some((band.data.as_slice(), w, h))
    }

    /// [`Sampler::sample`] of the band [`Sampler::plain_band`] gives.
    #[inline]
    fn plain(&self, (data, w, h): (&[f32], usize, usize), c: f64, row: f64) -> f32 {
        // The position is inside the image, so it is never below 0 and casting it takes its floor.
        let at = |i: usize, j: usize| data.get(j.min(h - 1) * w + i.min(w - 1)).copied().filter(|v| self.r.is_valid(*v));
        let Some(centre) = at((c + 1e-10) as usize, (row + 1e-10) as usize) else { return f32::NAN };
        if self.method == Resampling::Nearest {
            return centre;
        }
        let (u, v) = (c - 0.5, row - 0.5);
        let (i0, j0) = (u.floor(), v.floor());
        let (fu, fv) = (u - i0, v - j0);
        // The first pixel's far neighbour is itself.
        let (i, j) = (i0.max(0.0) as usize, j0.max(0.0) as usize);
        let (i1, j1) = ((i0 + 1.0) as usize, (j0 + 1.0) as usize);
        let (mut sum, mut weight) = (0.0f64, 0.0f64);
        for (i, j, w) in [(i, j, (1.0 - fu) * (1.0 - fv)), (i1, j, fu * (1.0 - fv)), (i, j1, (1.0 - fu) * fv), (i1, j1, fu * fv)] {
            if let Some(v) = at(i, j) {
                sum += f64::from(v) * w;
                weight += w;
            }
        }
        let out = if weight > 1e-12 { (sum / weight) as f32 } else { f32::NAN };
        if self.round && out.is_finite() { out.round() } else { out }
    }

    fn bilinear(&self, b: usize, index: &dyn Fn(i64, i64) -> Option<usize>, i0: i64, j0: i64, fu: f64, fv: f64) -> f32 {
        let weighted = self.alpha.filter(|a| *a != b);
        let (mut sum, mut weight) = (0.0f64, 0.0f64);
        for (di, dj, w) in [(0, 0, (1.0 - fu) * (1.0 - fv)), (1, 0, fu * (1.0 - fv)), (0, 1, (1.0 - fu) * fv), (1, 1, fu * fv)] {
            let idx = index(i0 + di, j0 + dj);
            let Some(v) = self.at(b, idx) else { continue };
            // Colours count as much as their pixel is opaque.
            let k = weighted.map_or(1.0, |a| self.at(a, idx).map_or(0.0, f64::from));
            sum += f64::from(v) * w * k;
            weight += w * k;
        }
        if weight > 1e-12 { (sum / weight) as f32 } else { f32::NAN }
    }

    /// Catmull-Rom over the sixteen pixels around the position; `None` where one has no value,
    /// and for a colour band unless all sixteen have the same alpha above 0 (bilinear, which
    /// weighs colours by alpha, takes the rest).
    fn cubic(&self, b: usize, index: &dyn Fn(i64, i64) -> Option<usize>, i0: i64, j0: i64, fu: f64, fv: f64) -> Option<f32> {
        let kernel = |t: f64| {
            [
                (-t * t * t + 2.0 * t * t - t) / 2.0,
                (3.0 * t * t * t - 5.0 * t * t + 2.0) / 2.0,
                (-3.0 * t * t * t + 4.0 * t * t + t) / 2.0,
                (t * t * t - t * t) / 2.0,
            ]
        };
        let (wx, wy) = (kernel(fu), kernel(fv));
        let weighted = self.alpha.filter(|a| *a != b);
        let mut alpha = None;
        let mut sum = 0.0f64;
        for (dj, wj) in wy.iter().enumerate() {
            for (di, wi) in wx.iter().enumerate() {
                let idx = index(i0 + di as i64 - 1, j0 + dj as i64 - 1);
                if let Some(a) = weighted {
                    // A see-through pixel's colour mustn't count.
                    let k = self.at(a, idx)?;
                    if k <= 0.0 || *alpha.get_or_insert(k) != k {
                        return None;
                    }
                }
                let v = self.at(b, idx)?;
                sum += f64::from(v) * wi * wj;
            }
        }
        // Kept within the band's range (a range that is missing or reversed leaves it be).
        let s = &self.r.bands.get(b)?.stats;
        Some(if s.min <= s.max { sum.clamp(s.min, s.max) } else { sum } as f32)
    }
}

/// Warps `r` onto a north-up grid in `o.crs` through `fit`, whose pixel positions are those of
/// `r` (in the full image's pixels, when `r` is an overview of it) and whose map coordinates are
/// in `o.points_crs`. The grid covers the warped image's footprint. A colour or grey byte raster
/// with neither alpha nor no-data gets an alpha band (opaque at the largest value of a whole-number
/// pixel type, at 1 in a floating-point one), so the cells outside the image are see-through.
/// Geographic output cells are square in degrees. Without `o.cell`, a grid past the limit for one
/// raster is made with wider cells, and the output's `lost` says so.
pub fn warp(r: &Raster, fit: &Fit, o: &Options) -> Result<Raster, String> {
    warp_holding(r, fit, o).map(|(out, _)| out)
}

/// [`warp`], with the output counted in [`rustgis_data::memory::held`] from before it is made until
/// the caller drops the [`Holding`], so a job that plans meanwhile plans around it (#6156).
pub fn warp_holding(r: &Raster, fit: &Fit, o: &Options) -> Result<(Raster, Holding), String> {
    warp_within(r, fit, o, max_samples())
}

/// [`warp_holding`] within `max` samples.
fn warp_within(r: &Raster, fit: &Fit, o: &Options, max: usize) -> Result<(Raster, Holding), String> {
    let re = Reproject::new(o.points_crs, o.crs)?;
    // A fit addresses file pixels. Keep its footprint and interpolation in
    // that grid, mapping each neighbour to the oriented bands only at lookup.
    let (w, h) = r.file_grid().size();
    let (w, h) = (f64::from(w), f64::from(h));
    // An overview's pixels are bigger than the full image's, which the fit is in; a grid of
    // posts read at a step also starts before the file's corner (each cell centered on its post).
    let (sx, sy) = r.file_pixels();
    let (ox, oy) = r.file_origin();
    let place = |c: f64, row: f64| fit.to_map(c * sx + ox, row * sy + oy).and_then(|(x, y)| re.forward(x, y));

    let [min_x, min_y, max_x, max_y] = footprint(w, h, &place).ok_or("the image's edge can't be placed in the output coordinate system")?;
    if o.crs.is_geographic() && max_x - min_x > 180.0 {
        return Err("the warped image spans more than 180° of longitude (it crosses the antimeridian, or the fit sends part of it far away): give a projected crs".into());
    }
    if max_x <= min_x || max_y <= min_y {
        return Err("the fit puts the image on a line, with no area".into());
    }
    let canvas = Canvas::of(r, true);
    let out_bands = canvas.out_bands;

    // The cell: asked for, or the image pixel's size on the ground (the root of its area, where
    // the fit turns or skews it), coarser if the grid would hold too many samples.
    let bounds = [min_x, min_y, max_x, max_y];
    let cells = |cell: f64| -> (f64, f64) { cells_for(bounds, cell) };
    // The samples held, and the buffers a row needs (they add up on a long thin grid).
    let load = |(ow, oh): (f64, f64)| ow * (oh * out_bands as f64 + COLUMN_COST);
    let too_many = |n: (f64, f64)| load(n) > max as f64;
    // With the image pixel's own cell, where the limit made a wider one.
    let (cell, widened_from) = match o.cell {
        Some(c) if !(c.is_finite() && c > 0.0) => return Err("cellSize must be a positive number".into()),
        Some(c) => {
            if too_many(cells(c)) {
                return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                    "The output grid exceeds this operation's memory limit. Use a larger cell size.\n\nRequested cell size: {c}\nMemory limit: {max} samples"
                )));
            }
            (c, None)
        }
        None => {
            let natural = pixel_size(w, h, &place).ok_or("the source pixel's size can't be worked out: give a cellSize")?;
            let mut cell = natural;
            // Each step at least 1% coarser, so a grid rounded up past the limit still shrinks.
            for _ in 0..64 {
                let n = cells(cell);
                if !too_many(n) {
                    break;
                }
                cell *= (load(n) / max as f64).sqrt().max(1.01);
            }
            if too_many(cells(cell)) {
                return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(
                    "The warped image exceeds this operation's memory limit. Set cellSize to a larger value, or clip the source first.",
                ));
            }
            (cell, (cell > natural).then_some(natural))
        }
    };
    let (ow, oh) = cells(cell);
    let g = Grid { crs: o.crs, min_x, max_y, cell_x: cell, cell_y: cell, width: ow as usize, height: oh as usize };
    // The image position of an output coordinate.
    let source = |x: f64, y: f64| -> Option<(f64, f64)> {
        let (px, py) = re.back(x, y)?;
        let (c, row) = fit.to_pixel(px, py)?;
        let (c, row) = ((c - ox) / sx, (row - oy) / sy);
        (c.is_finite() && row.is_finite()).then_some((c, row))
    };
    let held = Holding::of((g.width as u64).saturating_mul(g.height as u64).saturating_mul(out_bands as u64).saturating_mul(4));
    let method = Method::Sample(o.resampling).used_on(r);
    let bands = project_bands(None, r, &g, &canvas, method, &source, Area::whole(&g), None)?;
    let mut out = canvas.finish(r, &g, bands, method, o.name.clone())?;
    if let Some(natural) = widened_from {
        out.lost.push(Note::loss(
            LossCode::ApproximatedWarpGrid,
            format!(
                "warped as {} × {} cells, each {:.0}% wider than the image's pixels on the ground, to stay within this computer's limit for one raster",
                g.width,
                g.height,
                (cell / natural - 1.0) * 100.0
            ),
        ));
    }
    Ok((out, held))
}

/// Output grid dimensions `(width, height)` for `bounds` (`[min x, min y, max x, max y]`) at `cell`.
fn cells_for(bounds: [f64; 4], cell: f64) -> (f64, f64) {
    let [min_x, min_y, max_x, max_y] = bounds;
    (((max_x - min_x) / cell).ceil().max(1.0), ((max_y - min_y) / cell).ceil().max(1.0))
}

/// The number of bands [`warp`] allocates for a picture/scan, including an added alpha band on opaque
/// RGB or grey `UInt8` images.
pub fn output_band_count(r: &Raster) -> usize {
    Canvas::of(r, true).out_bands
}

/// The output grid dimensions `(width, height)` requested by `o.cell` for a `width × height` scan
/// placed through `fit`, saturating at `u64::MAX`. Returns `None` when no valid explicit `cellSize`
/// is given or when the footprint would be rejected by [`warp`] for a non-memory reason.
pub fn requested_output_size(width: u64, height: u64, fit: &Fit, o: &Options) -> Option<(u64, u64)> {
    let cell = o.cell.filter(|c| c.is_finite() && *c > 0.0)?;
    if width == 0 || height == 0 {
        return None;
    }
    let re = Reproject::new(o.points_crs, o.crs).ok()?;
    let place = |c: f64, row: f64| fit.to_map(c, row).and_then(|(x, y)| re.forward(x, y));
    let bounds = footprint(width as f64, height as f64, &place)?;
    if (o.crs.is_geographic() && bounds[2] - bounds[0] > 180.0) || bounds[2] <= bounds[0] || bounds[3] <= bounds[1] {
        return None;
    }
    let (ow, oh) = cells_for(bounds, cell);
    let to_u64 = |n: f64| if !n.is_finite() || n >= u64::MAX as f64 { u64::MAX } else { n as u64 };
    Some((to_u64(ow), to_u64(oh)))
}

/// The bounds `[min x, min y, max x, max y]` of a `w` × `h` image whose pixel positions `place`
/// puts in output coordinates: its edge and a lattice inside it (a pole inside the image is no
/// extreme of its edge). Refuses an unplaceable edge instead of returning partial bounds;
/// interior samples that cannot be placed are skipped.
fn footprint(w: f64, h: f64, place: &dyn Fn(f64, f64) -> Option<(f64, f64)>) -> Option<[f64; 4]> {
    let (mut min_x, mut min_y, mut max_x, mut max_y) = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    let mut placed = 0;
    let mut add = |c: f64, row: f64| {
        let (x, y) = place(c, row)?;
        (min_x, min_y, max_x, max_y) = (min_x.min(x), min_y.min(y), max_x.max(x), max_y.max(y));
        placed += 1;
        Some(())
    };
    for i in 0..=EDGE_POINTS {
        let t = i as f64 / EDGE_POINTS as f64;
        for (c, row) in [(t * w, 0.0), (t * w, h), (0.0, t * h), (w, t * h)] {
            add(c, row)?;
        }
    }
    for i in 0..=INTERIOR_POINTS {
        for j in 0..=INTERIOR_POINTS {
            let _ = add(i as f64 / INTERIOR_POINTS as f64 * w, j as f64 / INTERIOR_POINTS as f64 * h);
        }
    }
    (placed >= 4 && [min_x, min_y, max_x, max_y].iter().all(|v| v.is_finite())).then_some([min_x, min_y, max_x, max_y])
}

/// About the size of a pixel of a `w` × `h` image in output coordinates, at its centre: the root
/// of its area, where `place` turns or skews it.
fn pixel_size(w: f64, h: f64, place: &dyn Fn(f64, f64) -> Option<(f64, f64)>) -> Option<f64> {
    let (cx, cy) = (w / 2.0, h / 2.0);
    let (a, b, d) = (place(cx, cy)?, place(cx + 1.0, cy)?, place(cx, cy + 1.0)?);
    let cell = ((b.0 - a.0) * (d.1 - a.1) - (d.0 - a.0) * (b.1 - a.1)).abs().sqrt();
    (cell.is_finite() && cell > 0.0).then_some(cell)
}

/// A north-up grid: its coordinate system, the top left corner of its top left cell, its cell
/// size each way and how many cells it has.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Grid {
    pub crs: Crs,
    pub min_x: f64,
    pub max_y: f64,
    pub cell_x: f64,
    pub cell_y: f64,
    pub width: usize,
    pub height: usize,
}

impl Grid {
    /// The grid `r` is on.
    pub fn of(r: &Raster) -> Grid {
        Self::of_transform(r.crs, r.transform, (r.width, r.height))
    }

    /// The north-up, eastward grid of a full raster, including one read in windows.
    pub fn of_transform(crs: Crs, t: GeoTransform, (width, height): (u32, u32)) -> Grid {
        let (w, h) = (f64::from(width), f64::from(height));
        Grid {
            crs,
            min_x: t.origin_x.min(t.origin_x + w * t.pixel_width),
            max_y: t.origin_y.max(t.origin_y + h * t.pixel_height),
            cell_x: t.pixel_width.abs(),
            cell_y: t.pixel_height.abs(),
            width: width as usize,
            height: height as usize,
        }
    }

    /// Cells of `cell` (x, y) in `crs` covering `bounds` (`[min x, min y, max x, max y]`), their
    /// corners on `origin` plus whole cells, so grids with the same origin and cell line up.
    pub fn snapped(crs: Crs, bounds: [f64; 4], cell: (f64, f64), origin: (f64, f64)) -> Result<Grid, String> {
        Self::snap(crs, bounds, cell, origin, Some(max_samples()))
    }

    /// Snap a grid whose samples will be written in blocks. TIFF dimensions still fit in u32.
    pub fn snapped_for_stream(crs: Crs, bounds: [f64; 4], cell: (f64, f64), origin: (f64, f64)) -> Result<Grid, String> {
        Self::snap(crs, bounds, cell, origin, None)
    }

    fn snap(crs: Crs, bounds: [f64; 4], cell: (f64, f64), origin: (f64, f64), max: Option<usize>) -> Result<Grid, String> {
        let [x0, y0, x1, y1] = bounds;
        let (cx, cy) = cell;
        if !(cx.is_finite() && cy.is_finite() && cx > 0.0 && cy > 0.0) {
            return Err("cellSize must be a positive number".into());
        }
        if !(origin.0.is_finite() && origin.1.is_finite()) {
            return Err("origin is [x, y] in the output's units".into());
        }
        if !(bounds.iter().all(|v| v.is_finite()) && x0 < x1 && y0 < y1) {
            return Err("the area has no extent in the output coordinate system".into());
        }
        let min_x = origin.0 + ((x0 - origin.0) / cx).floor() * cx;
        let max_x = origin.0 + ((x1 - origin.0) / cx).ceil() * cx;
        let min_y = origin.1 + ((y0 - origin.1) / cy).floor() * cy;
        let max_y = origin.1 + ((y1 - origin.1) / cy).ceil() * cy;
        // An origin or a cell so far from the area that the snapped corners overflow.
        if !([min_x, max_x, min_y, max_y].iter().all(|v| v.is_finite()) && min_x < max_x && min_y < max_y) {
            return Err("the origin and cellSize can't make a grid over this area".into());
        }
        let (w, h) = (((max_x - min_x) / cx).round().max(1.0), ((max_y - min_y) / cy).round().max(1.0));
        if let Some(max) = max.filter(|max| w * h > *max as f64) {
            return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
                "The output grid exceeds this operation's memory limit. Use a larger cell size or a smaller extent.\n\nRequested grid: {} × {} cells\nCell size: {cx}\nMemory limit: {max} cells",
                w as u64, h as u64
            )));
        }
        if w > f64::from(u32::MAX) || h > f64::from(u32::MAX) {
            return Err("the output dimensions exceed the TIFF limit: use a larger cell size or a smaller extent".into());
        }
        Ok(Grid { crs, min_x, max_y, cell_x: cx, cell_y: cy, width: w as usize, height: h as usize })
    }

    /// The top left corner's transform.
    pub fn transform(&self) -> GeoTransform {
        GeoTransform { origin_x: self.min_x, origin_y: self.max_y, pixel_width: self.cell_x, pixel_height: -self.cell_y }
    }
}

/// The bounds in `crs` of `r`'s footprint, and about the size of its pixel there.
pub fn footprint_in(r: &Raster, crs: Crs) -> Result<([f64; 4], f64), String> {
    footprint_on(r, crs, r.transform, (r.width, r.height))
}

/// A raster file's full footprint and pixel size, using the grid from its header.
pub fn footprint_on(r: &Raster, crs: Crs, t: GeoTransform, size: (u32, u32)) -> Result<([f64; 4], f64), String> {
    r.require_coordinates_coded()?;
    let re = Reproject::new(r.crs, crs)?;
    let place = |c: f64, row: f64| {
        let p = t.to_world(c, row);
        re.forward(p.x, p.y)
    };
    let (w, h) = (f64::from(size.0), f64::from(size.1));
    let bounds = footprint(w, h, &place).ok_or_else(|| format!("{} can't be placed in {}", r.name, crs.label()))?;
    let cell = pixel_size(w, h, &place).ok_or_else(|| format!("the size of {}'s pixel can't be worked out: give a cellSize", r.name))?;
    Ok((bounds, cell))
}

/// The bounds in `crs` of a longitude/latitude box `[west, south, east, north]`, its edges
/// followed (a projection bends them).
pub fn bounds_in(lonlat: [f64; 4], crs: Crs) -> Result<[f64; 4], String> {
    bounds_from(lonlat, Crs::LonLat, crs)
}

/// The bounds in `to` of a box `[xmin, ymin, xmax, ymax]` in `from`, its edges and inside
/// followed (a projection bends them): as it is when the two are one system.
pub fn bounds_from(b: [f64; 4], from: Crs, to: Crs) -> Result<[f64; 4], String> {
    let [west, south, east, north] = b;
    let re = Reproject::new(from, to)?;
    let place = |u: f64, v: f64| re.forward(west + u * (east - west), north - v * (north - south));
    footprint(1.0, 1.0, &place).ok_or_else(|| format!("the area can't be placed in {}", to.label()))
}

/// How [`project`] fills a cell: sampled at its centre, or from every source pixel whose centre
/// falls in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Method {
    /// Sampled at the cell's centre.
    Sample(Resampling),
    /// The mean of the source pixels in the cell.
    Average,
    /// The most frequent value of the source pixels in the cell; of those tied, the one that
    /// reaches the top count first, the pixels taken row by row (as GDAL's `mode`).
    Mode,
}

impl Method {
    pub fn parse(s: &str) -> Option<Method> {
        match s.trim().to_ascii_lowercase().as_str() {
            "average" | "mean" => Some(Method::Average),
            "mode" | "majority" => Some(Method::Mode),
            other => Resampling::parse(other).map(Method::Sample),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Method::Sample(r) => r.id(),
            Method::Average => "average",
            Method::Mode => "mode",
        }
    }

    /// The method `r` is projected with: a palette image's classes are never mixed, so it is
    /// sampled at the nearest pixel, or takes the mode, whatever was asked.
    pub fn used_on(self, r: &Raster) -> Method {
        match (self, &r.color) {
            (Method::Average | Method::Mode, ColorHint::Palette(_)) => Method::Mode,
            (Method::Sample(_), ColorHint::Palette(_)) => Method::Sample(Resampling::Nearest),
            (m, _) => m,
        }
    }
}

/// Projects `r` onto the grid `g`, through longitude/latitude when their coordinate systems
/// differ: each cell sampled at its centre, or (average, mode) taken from every pixel of `r`
/// whose centre falls in it. A cell no pixel centre falls in (a grid finer than the raster) takes
/// the pixel under its centre. Outside cells use 0 in every band when alpha is present or
/// added; otherwise they use explicit no-data. Without either, they use NaN for floating-point
/// data, palettes, RGB data with more than three bands, or when any band has class names, else 0.
/// A three-band RGB image with neither alpha nor
/// no-data gains an alpha band for see-through cells.
pub fn project(r: &Raster, g: &Grid, method: Method, name: String) -> Result<Raster, String> {
    project_on(None, r, g, method, name)
}

/// Maximum corner count (`(width + 1) * (height + 1)`) for an exact cell-by-cell corner scan in
/// [`mode_max_covered_pixels`]; larger cross-CRS target grids use a conservative macro-cell bound.
const MODE_EXACT_CORNERS: usize = 16_384;
/// Macro-cell divisions per axis for cross-CRS target grids larger than [`MODE_EXACT_CORNERS`].
const MODE_MACRO_DIVS: usize = 64;

/// [`project`] for values read cell by cell (band math): the source's bands only, no alpha band
/// added, and every cell without a value (outside the source, or no value in that band) NaN,
/// whatever the pixel type, so a cell outside can't be taken for a zero.
pub fn project_values(r: &Raster, g: &Grid, method: Method, name: String) -> Result<Raster, String> {
    project_values_on(None, r, g, method, name)
}

/// [`project_values`] on `threads` worker threads (`None`: the default for the grid's work).
pub fn project_values_on(threads: Option<usize>, r: &Raster, g: &Grid, method: Method, name: String) -> Result<Raster, String> {
    project_with(threads, r, g, method, name, Canvas::values(r))
}

/// Worker thread count [`aggregated`] uses by default for projecting a `src_w` × `src_h` raster of
/// `bands` bands onto a `dst_w` × `dst_h` grid.
pub fn aggregated_threads(src_w: usize, src_h: usize, dst_w: usize, dst_h: usize, bands: usize) -> usize {
    let work = dst_w.saturating_mul(dst_h).saturating_add(src_w.saturating_mul(src_h)).saturating_mul(bands.saturating_add(1));
    crate::parallel::threads_for_rows(dst_h, work, dst_w.saturating_add(1).saturating_mul(56))
}

/// Samples (of 4 bytes) that `mode` keeps for each pixel of a cell of `bands` bands: values and
/// weights by band and one band's opaque ones, in lists that grow by doubling, and the table that
/// counts them.
pub fn mode_samples_per_pixel(bands: usize) -> usize {
    bands.saturating_mul(4).saturating_add(2 + MODE_TABLE_SAMPLES_PER_VALUE)
}

/// Per-distinct-value sample equivalent (in 4-byte `f32` samples) for [`mode_of`]'s
/// `HashMap<u32, usize>` frequency table during growth: `(u32, usize)` is 16 bytes plus 1 control
/// byte per bucket, and while doubling at 7/8 load both the old and new tables exist (~3.43×
/// buckets/entry, ~58.3 bytes/entry <= 15 `f32` samples).
const MODE_TABLE_SAMPLES_PER_VALUE: usize = 15;

/// The most threads whose scratch for `mode` — `ow` output columns of corner edges plus `cell`
/// pixels in the largest cell — fits the budget.
fn mode_threads(cell: usize, bands: usize, ow: usize) -> usize {
    let edges = ow.saturating_add(1).saturating_mul(56);
    let mode = cell.saturating_mul(mode_samples_per_pixel(bands)).saturating_mul(4);
    crate::parallel::threads_for_scratch(usize::MAX, 1, edges.saturating_add(mode))
}

/// Source pixels inside the bounding box of one output cell's corners `quad` (matching
/// [`Aggregate::row`]'s wrap and `first`/`past` box), expanded by `pad` pixels on each side.
fn quad_covered_pixels(mut quad: [(f64, f64); 4], w: usize, h: usize, wrap: Option<f64>, eastward: bool, pad: f64) -> usize {
    let [tl, tr, br, bl] = quad;
    let mut span = quad.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p.0), hi.max(p.0)));
    let mut wrapped = false;
    let drop = |from: &(f64, f64), to: &(f64, f64)| from.0 - to.0;
    if let Some(turn) = wrap.filter(|turn| {
        let whole = !eastward && span.0 <= 0.0 && span.1 >= w as f64;
        !whole && (drop(&tl, &tr) >= turn / 2.0 || drop(&bl, &br) >= turn / 2.0)
    }) {
        let half = turn / 2.0;
        let ends = [false, drop(&tl, &tr) >= half, drop(&bl, &br) >= half, false];
        let mut shifted = quad;
        for (p, end) in shifted.iter_mut().zip(ends) {
            if p.0 < half || end {
                p.0 += turn;
            }
        }
        let moved = shifted.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p.0), hi.max(p.0)));
        let (shifted_width, width) = (moved.1 - moved.0, span.1 - span.0);
        if shifted_width < width || (shifted_width == width && eastward) {
            (quad, span, wrapped) = (shifted, moved, true);
        }
    }
    let (c0, c1) = (span.0 - pad, span.1 + pad);
    let (r0, r1) = quad.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p.1), hi.max(p.1)));
    let (r0, r1) = (r0 - pad, r1 + pad);
    let turn = if wrapped { wrap.unwrap_or(0.0) } else { 0.0 };
    if c1 <= 0.0 || r1 <= 0.0 || c0 >= w as f64 + turn || r0 >= h as f64 {
        return 0;
    }
    let first = |lo: f64| (lo - 0.5).ceil().max(0.0) as usize;
    let past = |hi: f64, n: usize| ((hi - 0.5).floor() + 1.0).clamp(0.0, n as f64) as usize;
    let rows = past(r1, h).saturating_sub(first(r0));
    let cols = if wrapped {
        past(c1, w).saturating_sub(first(c0)).saturating_add(past(c1 - turn, w).saturating_sub(first(c0 - turn))).min(w)
    } else {
        past(c1, w).saturating_sub(first(c0))
    };
    cols.saturating_mul(rows).min(w.saturating_mul(h))
}

/// Conservative upper bound on the source pixels one cell of `dst` can cover during `mode`
/// resampling of a `src_w` × `src_h` raster (`src_t`, `src_crs`) in [`aggregated`]. Same-CRS
/// non-wrapping grids check overlap first (returning `Some(0)` when disjoint); cross-CRS grids
/// transform cell corners into source pixel coordinates the way [`project_with`] and
/// [`Aggregate::row`] do. Returns `None` when no conservative bound can be computed (invalid
/// transforms or unsupported CRS).
pub fn mode_max_covered_pixels(src_w: u32, src_h: u32, src_t: GeoTransform, src_crs: Crs, dst: &Grid) -> Option<usize> {
    if src_w == 0 || src_h == 0 || dst.width == 0 || dst.height == 0 {
        return Some(0);
    }
    if !(src_t.origin_x.is_finite()
        && src_t.origin_y.is_finite()
        && src_t.pixel_width.is_finite()
        && src_t.pixel_height.is_finite()
        && src_t.pixel_width != 0.0
        && src_t.pixel_height != 0.0
        && dst.min_x.is_finite()
        && dst.max_y.is_finite()
        && dst.cell_x.is_finite()
        && dst.cell_y.is_finite()
        && dst.cell_x > 0.0
        && dst.cell_y > 0.0)
    {
        return None;
    }
    let (w, h) = (src_w as usize, src_h as usize);
    let src_pixels = w.checked_mul(h)?;
    let pixel = src_t.pixel_width.abs();
    let (west, east) = (src_t.origin_x, src_t.origin_x + w as f64 * src_t.pixel_width);
    let wrap =
        (src_crs.is_geographic() && pixel > 0.0 && (west + 180.0).abs() <= pixel && (east - 180.0).abs() <= pixel).then_some(360.0 / pixel);
    let first = |lo: f64| (lo - 0.5).ceil().max(0.0) as usize;
    let past = |hi: f64, n: usize| ((hi - 0.5).floor() + 1.0).clamp(0.0, n as f64) as usize;
    if src_crs == dst.crs {
        let dst_max_x = dst.min_x + dst.width as f64 * dst.cell_x;
        let dst_min_y = dst.max_y - dst.height as f64 * dst.cell_y;
        if !(dst_max_x.is_finite() && dst_min_y.is_finite()) {
            return None;
        }
        let (a_c, a_r) = src_t.to_pixel(Coord::new(dst.min_x, dst.max_y));
        let (b_c, b_r) = src_t.to_pixel(Coord::new(dst_max_x, dst_min_y));
        if !(a_c.is_finite() && a_r.is_finite() && b_c.is_finite() && b_r.is_finite()) {
            return None;
        }
        let (gc0, gc1) = (a_c.min(b_c), a_c.max(b_c));
        let (gr0, gr1) = (a_r.min(b_r), a_r.max(b_r));
        if gr1 <= 0.0 || gr0 >= h as f64 {
            return Some(0);
        }
        let ov_rows = past(gr1, h).saturating_sub(first(gr0));
        if ov_rows == 0 {
            return Some(0);
        }
        let ov_cols = if wrap.is_none() {
            if gc1 <= 0.0 || gc0 >= w as f64 {
                return Some(0);
            }
            let ov = past(gc1, w).saturating_sub(first(gc0));
            if ov == 0 {
                return Some(0);
            }
            ov
        } else {
            w
        };
        let span = |d: f64, s: f64, limit: usize| -> Option<usize> {
            let ratio = d / s;
            if !ratio.is_finite() {
                return None;
            }
            // A cell of width `ratio` source pixels can include `floor(ratio) + 1` pixel centres
            // when its edges fall on half-integers, and `ceil(ratio) + 1` when `d / s` rounds down
            // on decimal grids (for example `0.3 / 0.1 = 2.9999999999999996`).
            let n = ratio.ceil() + 1.0;
            Some(if n >= limit as f64 { limit } else { (n as usize).clamp(1, limit) })
        };
        let cols = span(dst.cell_x, src_t.pixel_width.abs(), w)?.min(ov_cols);
        let rows = span(dst.cell_y, src_t.pixel_height.abs(), h)?.min(ov_rows);
        return Some(cols.saturating_mul(rows).min(src_pixels));
    }
    let re = Reproject::new(src_crs, dst.crs).ok()?;
    let source = |x: f64, y: f64| -> Option<(f64, f64)> {
        let (px, py) = re.back(x, y)?;
        let (c, row) = src_t.to_pixel(Coord::new(px, py));
        (c.is_finite() && row.is_finite()).then_some((c, row))
    };
    let (ow, oh) = (dst.width, dst.height);
    if ow.checked_add(1).and_then(|cw| oh.checked_add(1).and_then(|ch| cw.checked_mul(ch))).is_some_and(|n| n <= MODE_EXACT_CORNERS) {
        let x_at = |i: usize| dst.min_x + i as f64 * dst.cell_x;
        let mut top = vec![None; ow + 1];
        let mut bottom = vec![None; ow + 1];
        row_positions(&x_at, dst.max_y, &source, &mut top);
        let mut max_covered = 0usize;
        for oy in 0..oh {
            row_positions(&x_at, dst.max_y - (oy + 1) as f64 * dst.cell_y, &source, &mut bottom);
            for ox in 0..ow {
                let corners = (top.get(ox), top.get(ox + 1), bottom.get(ox + 1), bottom.get(ox));
                let (Some(Some(tl)), Some(Some(tr)), Some(Some(br)), Some(Some(bl))) = corners else { continue };
                let cov = quad_covered_pixels([*tl, *tr, *br, *bl], w, h, wrap, dst.cell_x > 0.0, 0.0);
                max_covered = max_covered.max(cov);
                if max_covered == src_pixels {
                    return Some(src_pixels);
                }
            }
            std::mem::swap(&mut top, &mut bottom);
        }
        return Some(max_covered);
    }
    // Large cross-CRS target grid: partition into macro-cells and bound each by its 9-point box.
    // Any macro-cell with an unprojectable sample, near-polar latitude, wide longitude span or
    // wrap hazard falls back to `src_pixels` (never underestimates).
    let nx = ow.min(MODE_MACRO_DIVS);
    let ny = oh.min(MODE_MACRO_DIVS);
    let mut max_covered = 0usize;
    let wide_lon_cols = if src_crs.is_geographic() { Some(90.0 / pixel) } else { None };
    for my in 0..ny {
        let oy0 = my * oh / ny;
        let oy1 = (my + 1) * oh / ny;
        let y0 = dst.max_y - oy0 as f64 * dst.cell_y;
        let y1 = dst.max_y - oy1 as f64 * dst.cell_y;
        let ym = 0.5 * (y0 + y1);
        for mx in 0..nx {
            let ox0 = mx * ow / nx;
            let ox1 = (mx + 1) * ow / nx;
            let x0 = dst.min_x + ox0 as f64 * dst.cell_x;
            let x1 = dst.min_x + ox1 as f64 * dst.cell_x;
            let xm = 0.5 * (x0 + x1);
            let pts = [
                source(x0, y0),
                source(xm, y0),
                source(x1, y0),
                source(x0, ym),
                source(xm, ym),
                source(x1, ym),
                source(x0, y1),
                source(xm, y1),
                source(x1, y1),
            ];
            let mut valid = [(0.0f64, 0.0f64); 9];
            for (slot, pt) in valid.iter_mut().zip(pts) {
                let Some(p) = pt else {
                    return Some(src_pixels);
                };
                *slot = p;
            }
            let (mut c0, mut c1, mut r0, mut r1) = (f64::MAX, f64::MIN, f64::MAX, f64::MIN);
            for (c, r) in valid {
                c0 = c0.min(c);
                c1 = c1.max(c);
                r0 = r0.min(r);
                r1 = r1.max(r);
            }
            let hazardous = wide_lon_cols
                .is_some_and(|lim| c1 - c0 >= lim || valid.iter().any(|&(c, r)| src_t.to_world(c, r).y.abs() >= 85.0))
                || wrap.is_some_and(|turn| c1 - c0 >= turn / 4.0);
            if hazardous {
                return Some(src_pixels);
            }
            let (c0, c1, r0, r1) = (c0 - TOLERANCE, c1 + TOLERANCE, r0 - TOLERANCE, r1 + TOLERANCE);
            if c1 <= 0.0 || r1 <= 0.0 || c0 >= w as f64 || r0 >= h as f64 {
                continue;
            }
            let rows = past(r1, h).saturating_sub(first(r0));
            let cols = past(c1, w).saturating_sub(first(c0));
            max_covered = max_covered.max(cols.saturating_mul(rows).min(src_pixels));
            if max_covered == src_pixels {
                return Some(src_pixels);
            }
        }
    }
    Some(max_covered)
}

/// [`project`] on `threads` threads (none: as many as pay off). Each cell is made from the source
/// alone and written where it lies, so rows go on several threads (#1252).
fn project_on(threads: Option<usize>, r: &Raster, g: &Grid, method: Method, name: String) -> Result<Raster, String> {
    project_with(threads, r, g, method, name, Canvas::of(r, false))
}

/// [`project_on`] onto `canvas`.
fn project_with(threads: Option<usize>, r: &Raster, g: &Grid, method: Method, name: String, canvas: Canvas) -> Result<Raster, String> {
    r.require_coordinates_coded()?;
    let out_bands = canvas.out_bands;
    // The samples held, and the buffers a row needs.
    let max = max_samples();
    if g.width as f64 * (g.height as f64 * out_bands as f64 + COLUMN_COST) > max as f64 {
        return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
            "The output grid exceeds this operation's memory limit. Use a larger cell size or a smaller extent.\n\nRequested grid: {} × {} cells with {} band(s)\nMemory limit: {max} samples",
            g.width, g.height, out_bands
        )));
    }
    let re = Reproject::new(r.crs, g.crs)?;
    let t = r.transform;
    let source = |x: f64, y: f64| -> Option<(f64, f64)> {
        let (px, py) = re.back(x, y)?;
        let (c, row) = t.to_pixel(Coord::new(px, py));
        (c.is_finite() && row.is_finite()).then_some((c, row))
    };
    let method = method.used_on(r);
    let area = Area::whole(g);
    let bands = project_bands(threads, r, g, &canvas, method, &source, area, None)?;
    canvas.finish(r, g, bands, method, name)
}

/// A polygon [`rasterize`] burns: its parts, each an exterior ring and its holes in
/// longitude/latitude, and the value its cells take.
#[derive(Clone, Debug, PartialEq)]
pub struct Shape {
    pub parts: Vec<Vec<Vec<Coord>>>,
    pub value: f32,
}

/// What [`rasterize`] made.
#[derive(Clone, Debug, PartialEq)]
pub struct Burned {
    /// The band, row by row.
    pub data: Vec<f32>,
    /// The cells that took a value.
    pub cells: usize,
    /// The shapes that held a cell centre.
    pub burned: usize,
    /// The shapes with a part that couldn't be placed on the grid (their other parts are burned).
    pub unplaced: Vec<usize>,
    /// How many of [`Burned::unplaced`] held no cell centre, so none of them is in the band.
    pub unplaced_whole: usize,
    /// The shapes, all of them placed, that hold no cell centre: narrower than a cell, or off the grid.
    pub missed: usize,
}

/// Burns `shapes` onto `g` as one band: a cell whose centre falls inside a shape (its holes cut
/// out) takes the shape's value, a later shape over an earlier one, as GDAL burns; a cell under
/// none is `nodata`. Each shape is filled by scanline on the rows it crosses (as
/// [`crate::rasterops::polygon_mask`]), so a polygon narrower than a cell may hold no cell centre
/// and be missed (and counted). The band is held, 4 bytes a cell, and one shape's edges. A shape
/// whose value is `nodata` is refused: its cells couldn't be told from those under none. The time
/// goes by each shape's cells and crossings, with no cap on their total; a run under a
/// [`crate::control::Control`] stops between shapes and counts them.
pub fn rasterize(g: &Grid, shapes: &[Shape], nodata: f32) -> Result<Burned, String> {
    rasterize_in(g, Crs::LonLat, shapes, nodata)
}

/// The bounds `[min x, min y, max x, max y]` in `crs` of `shapes`' vertices held in `from`, each
/// placed as [`rasterize_in`] places it (by the direct operation between two datums), so a grid
/// over them holds what it burns; `None` when none can be placed. Cancel is looked at every few
/// thousand vertices.
pub fn placed_bounds(from: Crs, crs: Crs, shapes: &[Shape]) -> Result<Option<[f64; 4]>, String> {
    let to = crate::tools::ToGrid::new(from, crs)?;
    let mut b = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for (i, c) in shapes.iter().flat_map(|s| s.parts.iter().flatten().flatten()).enumerate() {
        if i % 4096 == 0 {
            crate::control::check()?;
        }
        if let Some(p) = to.vertex(*c) {
            b = [b[0].min(p.x), b[1].min(p.y), b[2].max(p.x), b[3].max(p.y)];
        }
    }
    Ok((b[0] <= b[2]).then_some(b))
}

/// [`rasterize`] of shapes in `from`: longitude/latitude, or the system their layer holds its
/// coordinates in, converted into the grid's (none of it when that is the grid's own), by the
/// direct operation between two datums.
pub fn rasterize_in(g: &Grid, from: Crs, shapes: &[Shape], nodata: f32) -> Result<Burned, String> {
    let max = max_samples();
    let too_big =
        || format!("{} × {} cells are more than this computer's {max}: give a larger cellSize or a smaller extent", g.width, g.height);
    if g.width.checked_mul(g.height).is_none_or(|n| n > max) {
        return Err(crate::rasterops::grid_budget_error(g.width, g.height, max));
    }
    if shapes.iter().any(|s| s.value == nodata || (s.value.is_nan() && nodata.is_nan())) {
        return Err("a shape's value is the no-data value: give another nodata".into());
    }
    let size = (u32::try_from(g.width).map_err(|_| too_big())?, u32::try_from(g.height).map_err(|_| too_big())?);
    let tr = g.crs.transformer()?;
    let own = if from == Crs::LonLat { None } else { Some(crate::tools::ToGrid::new(from, g.crs)?) };
    let to = own.as_ref().map_or(crate::rasterops::ToWorld::LonLat(&tr), crate::rasterops::ToWorld::Own);
    let t = g.transform();
    let mut data = crate::rasterops::new_band(g.width, g.height, nodata)?;
    let mut unplaced = Vec::new();
    let (mut burned, mut missed, mut unplaced_whole) = (0, 0, 0);
    let mut failed = Vec::new();
    crate::control::begin(shapes.len());
    for (i, shape) in shapes.iter().enumerate() {
        crate::control::check()?;
        crate::control::reached(i);
        failed.clear();
        let placed = crate::rasterops::Placed::new(to, &t, size, &shape.parts, &mut failed)?;
        if !failed.is_empty() {
            unplaced.push(i);
        }
        let mut holds_a_cell = false;
        if let Some(placed) = &placed {
            placed.spans(|row, cols| {
                let start = row as usize * g.width;
                if let Some(cells) = data.get_mut(start + cols.start as usize..start + cols.end as usize) {
                    cells.fill(shape.value);
                    holds_a_cell = true;
                }
            });
        }
        if holds_a_cell {
            burned += 1;
        } else {
            missed += usize::from(failed.is_empty());
            unplaced_whole += usize::from(!failed.is_empty());
        }
    }
    let cells = data.iter().filter(|v| !(**v == nodata || (v.is_nan() && nodata.is_nan()))).count();
    Ok(Burned { data, cells, burned, unplaced, unplaced_whole, missed })
}

/// How an output raster holds a source's bands.
struct Canvas {
    grid: SampleGrid,
    /// The source's bands.
    nb: usize,
    /// Its alpha band, if it has one.
    alpha_src: Option<usize>,
    /// Whether an alpha band is added: a colour image (or, for a picture, a grey byte one) with
    /// neither alpha nor no-data, so the cells outside the image are see-through.
    add_alpha: bool,
    /// The added band's opaque value, as the renderer reads alpha of the source's pixel type
    /// ([`rustgis_data::raster::alpha_max`]).
    opaque: f32,
    out_bands: usize,
    /// Whether a cell with no value is see-through (zero) rather than no-data.
    clear: bool,
    /// What a cell with no value holds.
    outside: f32,
    color: ColorHint,
}

impl Canvas {
    /// Its output bands on a `w × h` grid, every cell `outside` ([`crate::rasterops::new_band`]).
    fn bands(&self, w: usize, h: usize) -> Result<Vec<Vec<f32>>, String> {
        (0..self.out_bands).map(|_| crate::rasterops::new_band(w, h, self.outside)).collect()
    }

    /// How `r` is held: as a `picture` (a scan being georeferenced), a grey byte image gains
    /// alpha as a colour one does; as data, it keeps its one band, and a cell with no value is
    /// its no-data, else NaN for floating-point or named-class data and 0 in other whole-number
    /// data. Named class zero must remain distinct from cells outside the coverage.
    fn of(r: &Raster, picture: bool) -> Canvas {
        let nb = r.bands.len();
        let alpha_src = match r.color {
            ColorHint::Rgb { alpha: true } if nb >= 4 => Some(3),
            ColorHint::GrayAlpha if nb >= 2 => Some(1),
            _ => None,
        };
        let rgb = matches!(r.color, ColorHint::Rgb { .. }) && nb >= 3;
        let gray = picture && matches!(r.color, ColorHint::Gray) && nb == 1 && r.data_type == "UInt8";
        // RGBI already uses band 3 for data. An appended alpha would be at band 4, while RGB
        // renderers read alpha at band 3; keep its bands and use NaN outside instead.
        let rgbi = rgb && nb > 3 && alpha_src.is_none();
        let add_alpha = ((rgb && nb == 3) || gray) && alpha_src.is_none() && r.nodata.is_none();
        // Cells with no value: no-data where the raster has some. Colours with alpha are zero there.
        let clear = alpha_src.is_some() || add_alpha;
        let labelled = r.bands.iter().any(|b| !b.classes.is_empty());
        // An unnamed palette can use index zero too.
        let palette = matches!(r.color, ColorHint::Palette(_));
        let none = if picture || rgbi || labelled || palette || r.data_type.starts_with("Float") { f32::NAN } else { 0.0 };
        let outside = if clear { 0.0 } else { r.nodata.map_or(none, |d| d as f32) };
        let color = match (add_alpha, rgb) {
            (true, true) => ColorHint::Rgb { alpha: true },
            (true, false) => ColorHint::GrayAlpha,
            _ => r.color.clone(),
        };
        Canvas {
            grid: if picture { r.file_grid() } else { r.display_grid() },
            nb,
            alpha_src,
            add_alpha,
            opaque: rustgis_data::raster::alpha_max(&r.data_type),
            out_bands: nb + usize::from(add_alpha),
            clear,
            outside,
            color,
        }
    }

    /// How `r` is held for its values ([`project_values`]): its own bands as stored, an alpha band
    /// read as any other (as band math reads a layer on its own grid), no alpha added, and NaN in
    /// every cell without a value.
    fn values(r: &Raster) -> Canvas {
        let nb = r.bands.len();
        Canvas {
            grid: r.display_grid(),
            nb,
            alpha_src: None,
            add_alpha: false,
            opaque: rustgis_data::raster::alpha_max(&r.data_type),
            out_bands: nb,
            clear: false,
            outside: f32::NAN,
            color: r.color.clone(),
        }
    }

    /// Cell `at` of a row (its slice of each band, see [`Rows`]) set to `values` (no value where
    /// NaN), and, when an alpha band was added, opaque unless no band has a value.
    fn set(&self, bands: &mut [&mut [f32]], at: usize, values: &[f32]) {
        for (band, v) in bands.iter_mut().zip(values) {
            if let Some(o) = band.get_mut(at) {
                // A cell with no value is no-data (or see-through) like one outside.
                *o = if v.is_nan() { if self.clear { 0.0 } else { self.outside } } else { *v };
            }
        }
        // A cell with no value in any band (a NaN pixel under its centre in a float image without
        // no-data) is see-through like one outside, not opaque black.
        if self.add_alpha
            && let Some(o) = bands.get_mut(self.nb).and_then(|b| b.get_mut(at))
        {
            *o = if values.iter().take(self.nb).all(|v| v.is_nan()) { 0.0 } else { self.opaque };
        }
    }

    /// The output on `g`, keeping band labels and credits, and class names when values are preserved.
    fn finish(&self, r: &Raster, g: &Grid, bands: Vec<Vec<f32>>, method: Method, name: String) -> Result<Raster, String> {
        let out = Raster::new(
            name,
            g.width as u32,
            g.height as u32,
            bands,
            g.transform(),
            g.crs,
            r.nodata,
            self.color.clone(),
            r.data_type.clone(),
        )
        .map_err(|e| e.to_string())?;
        Ok(Self::with_metadata(out, r, method))
    }

    fn with_metadata(mut out: Raster, r: &Raster, method: Method) -> Raster {
        for (i, band) in out.bands.iter_mut().enumerate() {
            if let Some(source) = r.bands.get(i) {
                band.copy_identity_from(source);
                if matches!(method, Method::Sample(Resampling::Nearest) | Method::Mode) {
                    band.classes.clone_from(&source.classes);
                }
            } else {
                band.name = "Alpha".into();
            }
        }
        out.copyright = r.copyright.clone();
        out.white_is_zero = r.white_is_zero;
        out.sample_bits = r.sample_bits;
        out.keep_rounded_mark(r);
        out
    }
}

/// The rows of a grid's bands, `w` cells each: a row is its slice of every band, so threads can
/// write rows where they lie ([`crate::parallel::for_each_row`]).
struct Rows<'a>(Vec<std::slice::ChunksMut<'a, f32>>);

impl<'a> Rows<'a> {
    /// No rows when `w` is 0 (a row of no cells).
    fn of(bands: &'a mut [Vec<f32>], w: usize) -> Rows<'a> {
        Rows(if w == 0 { Vec::new() } else { bands.iter_mut().map(|b| b.chunks_mut(w)).collect() })
    }
}

impl<'a> Iterator for Rows<'a> {
    type Item = Vec<&'a mut [f32]>;

    fn next(&mut self) -> Option<Self::Item> {
        // No bands, no rows (an empty row of every band would never end).
        if self.0.is_empty() {
            return None;
        }
        self.0.iter_mut().map(Iterator::next).collect()
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        let n = self.0.iter().map(ExactSizeIterator::len).min().unwrap_or(0);
        (n, Some(n))
    }
}

impl ExactSizeIterator for Rows<'_> {}

/// The image positions of the `out.len()` points `x_at(i)` along the row `y` of output
/// coordinates: exact at the ends, the middle and the quarters of stretches of up to [`LONG`]
/// points, and on the [`Curve`] through those five between. A stretch is taken when the parabola
/// through its ends and middle is within [`TOLERANCE`] at the quarters. Otherwise it is halved, down
/// to [`STEP`] points, which are then exact throughout. The next stretch is up to twice as long as
/// one that was taken.
fn row_positions(x_at: &dyn Fn(usize) -> f64, y: f64, source: &Source, out: &mut [Option<(f64, f64)>]) {
    row_positions_in(x_at, y, source, 0, out.len(), out);
}

fn row_positions_in(x_at: &dyn Fn(usize) -> f64, y: f64, source: &Source, first: usize, width: usize, out: &mut [Option<(f64, f64)>]) {
    let Some(last) = width.checked_sub(1) else { return };
    let past = first.saturating_add(out.len());
    let exact = |i: usize| source(x_at(i), y);
    let mut set = |i: usize, p: Option<(f64, f64)>| {
        if let Some(slot) = i.checked_sub(first).and_then(|i| out.get_mut(i)) {
            *slot = p;
        }
    };
    let (mut a, mut pa) = (0, exact(0));
    set(0, pa);
    let mut long = LONG;
    while a < last && a < past {
        let mut b = (a + long).min(last);
        let mut pb = exact(b);
        let curve = loop {
            let n = b - a;
            if n < STEP {
                break None;
            }
            let mid = a + n / 2;
            let middle = exact(mid);
            if let (Some(p), Some(m), Some(q)) = (pa, middle, pb) {
                let t = |at: usize| (at - a) as f64 / n as f64;
                let curve = Curve::through(p, (t(mid), m), q);
                // How far a quarter's exact position is from the parabola, where it is near.
                let off = |at: usize| {
                    let (e, c) = (exact(at)?, curve.at(t(at)));
                    let off = (e.0 - c.0, e.1 - c.1);
                    (off.0.abs().max(off.1.abs()) <= TOLERANCE).then_some((t(at), off))
                };
                if let Some(first) = off(a + n / 4)
                    && let Some(third) = off(b - n / 4)
                {
                    break Some(curve.bent_to(first, third));
                }
            }
            if n == STEP {
                break None;
            }
            (b, pb) = if n / 2 >= STEP { (mid, middle) } else { (a + STEP, exact(a + STEP)) };
        };
        let n = b - a;
        for k in (a + 1).max(first)..b.min(past) {
            set(k, curve.as_ref().map_or_else(|| exact(k), |c| Some(c.at((k - a) as f64 / n as f64))));
        }
        set(b, pb);
        (a, pa) = (b, pb);
        long = if curve.is_some() { (n * 2).clamp(STEP, LONG) } else { STEP };
    }
}

/// The way between two positions, `t` from 0 to 1: a parabola through a third position, or with
/// [`Curve::bent_to`] the polynomial of the fourth degree through five.
struct Curve {
    x: Bend,
    y: Bend,
}

/// One coordinate of a [`Curve`]: `start + t (along + (t - 1) (bend + (t - middle) (skew + twist t)))`.
struct Bend {
    start: f64,
    along: f64,
    middle: f64,
    bend: f64,
    skew: f64,
    twist: f64,
}

impl Curve {
    /// Through `p` at 0, `m` at its own place strictly between, and `q` at 1.
    fn through(p: (f64, f64), (middle, m): (f64, (f64, f64)), q: (f64, f64)) -> Self {
        let one = |p: f64, m: f64, q: f64| {
            let along = q - p;
            Bend { start: p, along, middle, bend: (m - p - middle * along) / (middle * (middle - 1.0)), skew: 0.0, twist: 0.0 }
        };
        Self { x: one(p.0, m.0, q.0), y: one(p.1, m.1, q.1) }
    }

    /// The parabola moved at two more places, each on its own side of the middle, by what is given.
    fn bent_to(self, (a, off_a): (f64, (f64, f64)), (b, off_b): (f64, (f64, f64))) -> Self {
        let one = |c: Bend, off_a: f64, off_b: f64| {
            let (u, v) = (off_a / (a * (a - 1.0) * (a - c.middle)), off_b / (b * (b - 1.0) * (b - c.middle)));
            let twist = (v - u) / (b - a);
            Bend { skew: u - twist * a, twist, ..c }
        };
        Self { x: one(self.x, off_a.0, off_b.0), y: one(self.y, off_a.1, off_b.1) }
    }

    fn at(&self, t: f64) -> (f64, f64) {
        let one = |c: &Bend| c.start + t * (c.along + (t - 1.0) * (c.bend + (t - c.middle) * (c.skew + c.twist * t)));
        (one(&self.x), one(&self.y))
    }
}

#[derive(Clone, Copy)]
struct Area {
    x: usize,
    y: usize,
    width: usize,
    height: usize,
}

impl Area {
    fn whole(g: &Grid) -> Self {
        Self { x: 0, y: 0, width: g.width, height: g.height }
    }
}

fn project_bands(
    threads: Option<usize>,
    r: &Raster,
    g: &Grid,
    canvas: &Canvas,
    method: Method,
    source: &Source,
    area: Area,
    window: Option<Window>,
) -> Result<Vec<Vec<f32>>, String> {
    match method {
        Method::Sample(m) => sampled(threads, r, g, canvas, m, source, area, window),
        Method::Average | Method::Mode => aggregated(threads, r, g, canvas, method == Method::Mode, source, area, window),
    }
}

/// `r` on the grid `g`, each cell sampled at its centre's image position (`source`), on
/// `threads` threads (none: as many as pay off).
fn sampled(
    threads: Option<usize>,
    r: &Raster,
    g: &Grid,
    canvas: &Canvas,
    method: Resampling,
    source: &Source,
    area: Area,
    window: Option<Window>,
) -> Result<Vec<Vec<f32>>, String> {
    let (ow, oh) = (area.width, area.height);
    let grid = if window.is_some() { r.display_grid() } else { canvas.grid };
    let sampler = Sampler { grid, window, r, method, alpha: canvas.alpha_src, round: !r.data_type.starts_with("Float") };
    let (w, h) = sampler.size();
    let (w, h) = (f64::from(w), f64::from(h));
    // One band as stored, with no alpha made for it: what [`Canvas::set`] writes, cell by cell.
    let plain = sampler.plain_band().filter(|_| canvas.out_bands == 1);
    let empty = if canvas.clear { 0.0 } else { canvas.outside };
    let mut bands = canvas.bands(ow, oh)?;
    if ow == 0 {
        return Ok(bands);
    }
    let x_at = |ox: usize| g.min_x + (ox as f64 + 0.5) * g.cell_x;
    // A cell's work in `MIN_ROW_WORK`'s units (some 30 ns): its pixels read per band, and its
    // share of the way back to the image.
    let reads = match method {
        Resampling::Nearest => 1,
        Resampling::Bilinear => 4,
        Resampling::Cubic => 16,
    };
    let work = ow.saturating_mul(oh).saturating_mul(canvas.nb.saturating_mul(reads).saturating_add(2));
    // A thread's scratch: the row's image positions.
    let threads = threads.unwrap_or_else(|| crate::parallel::threads_for_rows(oh, work, ow.saturating_mul(28)));
    let missing = AtomicBool::new(false);
    crate::control::begin(oh);
    crate::parallel::for_each_row(
        Rows::of(&mut bands, ow),
        threads,
        || (vec![None; ow], vec![f32::NAN; canvas.nb]),
        |(coords, px), oy, mut line| {
            if window.is_some() && missing.load(Ordering::Relaxed) {
                return;
            }
            let y = g.max_y - ((area.y + oy) as f64 + 0.5) * g.cell_y;
            row_positions_in(&x_at, y, source, area.x, g.width, coords);
            if let (Some(plain), [cells]) = (plain, line.as_mut_slice()) {
                for (cell, at) in cells.iter_mut().zip(coords.iter()) {
                    if let Some((c, row)) = *at
                        && c >= 0.0
                        && row >= 0.0
                        && c < w
                        && row < h
                    {
                        let v = sampler.plain(plain, c, row);
                        *cell = if v.is_nan() { empty } else { v };
                    }
                }
                return;
            }
            for (ox, c) in coords.iter().enumerate() {
                let Some((c, row)) = *c else { continue };
                if !(c >= 0.0 && row >= 0.0 && c < w && row < h) {
                    continue;
                }
                if sampler.sample(c, row, px) {
                    missing.store(true, Ordering::Relaxed);
                    return;
                }
                canvas.set(&mut line, ox, px);
            }
        },
    )?;
    if missing.into_inner() {
        return Err("the source window does not cover all pixels needed for sampling".into());
    }
    Ok(bands)
}

/// `r` on the grid `g`, each cell the mean (or, with `mode`, the most frequent value, with GDAL's
/// tie rule: see [`mode_of`]) of the pixels whose centres fall in it. A cell's corners are placed
/// on the image (`source`) and the pixel centres inside the quadrilateral they make are taken; one
/// with none takes the pixel under its centre. A palette image takes the mode. On `threads`
/// threads (none: as many as pay off).
fn aggregated(
    threads: Option<usize>,
    r: &Raster,
    g: &Grid,
    canvas: &Canvas,
    mode: bool,
    source: &Source,
    area: Area,
    window: Option<Window>,
) -> Result<Vec<Vec<f32>>, String> {
    let (ow, oh) = (area.width, area.height);
    let round = !r.data_type.starts_with("Float");
    let grid = if window.is_some() { r.display_grid() } else { canvas.grid };
    let nearest = Sampler { grid, window, r, method: Resampling::Nearest, alpha: None, round };
    let mut bands = canvas.bands(ow, oh)?;
    if ow == 0 {
        return Ok(bands);
    }
    let x_at = |i: usize| g.min_x + i as f64 * g.cell_x;
    let (w, h) = nearest.size();
    let (w, h) = (w as usize, h as usize);
    let wrap = longitude_wrap(window.map_or(r.transform, |w| w.transform), r.crs, w);
    let each = Aggregate { r, canvas, nearest, mode, round, wrap, eastward: g.cell_x > 0.0 };
    // A cell's work in `MIN_ROW_WORK`'s units (some 30 ns): its corners, and the pixels it takes
    // per band (the source's pixels, shared among the cells that cover them).
    // A thread's scratch: two edges of corners and, for Mode, the pixels of its largest cell.
    let threads = threads.unwrap_or_else(|| {
        let threads = aggregated_threads(w, h, ow, oh, canvas.nb);
        if !mode || threads <= 1 {
            return threads;
        }
        let cell = mode_max_covered_pixels(r.width, r.height, r.transform, r.crs, g).unwrap_or(w.saturating_mul(h));
        threads.min(mode_threads(cell, canvas.nb, ow))
    });
    let missing = AtomicBool::new(false);
    crate::control::begin(oh);
    crate::parallel::for_each_row(
        Rows::of(&mut bands, ow),
        threads,
        || Corners {
            last: None,
            missing: false,
            top: vec![None; ow + 1],
            bottom: vec![None; ow + 1],
            values: vec![Vec::new(); canvas.nb],
            weights: vec![Vec::new(); canvas.nb],
            sums: vec![(0.0, 0.0); canvas.nb],
            cell: vec![f32::NAN; canvas.nb],
            pace: crate::control::Pace::default(),
        },
        |s, oy, mut line| {
            if missing.load(Ordering::Relaxed) {
                return;
            }
            let Corners { last, top, bottom, .. } = &mut *s;
            // The row's top edge is the bottom of the one before, when this thread made it.
            if last.is_some_and(|l| l + 1 == oy) {
                std::mem::swap(top, bottom);
            } else {
                row_positions_in(&x_at, g.max_y - (area.y + oy) as f64 * g.cell_y, source, area.x, g.width + 1, top);
            }
            row_positions_in(&x_at, g.max_y - (area.y + oy + 1) as f64 * g.cell_y, source, area.x, g.width + 1, bottom);
            *last = Some(oy);
            each.row(s, &mut line);
            if s.missing {
                missing.store(true, Ordering::Relaxed);
            }
        },
    )?;
    if missing.into_inner() {
        return Err("the source window does not cover all pixels needed for the aggregate".into());
    }
    Ok(bands)
}

/// The pixel width of a turn for a source that spans -180° to 180°.
fn longitude_wrap(t: GeoTransform, crs: Crs, width: usize) -> Option<f64> {
    let pixel = t.pixel_width.abs();
    let (west, east) = (t.origin_x, t.origin_x + width as f64 * t.pixel_width);
    (crs.is_geographic() && pixel > 0.0 && (west + 180.0).abs() <= pixel && (east - 180.0).abs() <= pixel).then_some(360.0 / pixel)
}

/// Full-image placement shared by every tile of a projection.
pub struct BlockProjection<'a> {
    grid: &'a Grid,
    size: (u32, u32),
    transform: GeoTransform,
    re: Reproject,
    canvas: Canvas,
    method: Method,
    wrap: Option<f64>,
}

impl<'a> BlockProjection<'a> {
    pub fn new(r: &Raster, transform: GeoTransform, size: (u32, u32), grid: &'a Grid, method: Method) -> Result<Self, String> {
        Self::with_canvas(r, transform, size, grid, method, Canvas::of(r, false))
    }

    /// Windowed projection for band math, with per-band NaN and no alpha blending.
    pub fn values(r: &Raster, transform: GeoTransform, size: (u32, u32), grid: &'a Grid, method: Method) -> Result<Self, String> {
        Self::with_canvas(r, transform, size, grid, method, Canvas::values(r))
    }

    fn with_canvas(
        r: &Raster,
        transform: GeoTransform,
        size: (u32, u32),
        grid: &'a Grid,
        method: Method,
        canvas: Canvas,
    ) -> Result<Self, String> {
        r.require_coordinates_coded()?;
        Ok(Self {
            grid,
            size,
            transform,
            re: Reproject::new(r.crs, grid.crs)?,
            canvas,
            method: method.used_on(r),
            wrap: longitude_wrap(transform, r.crs, size.0 as usize),
        })
    }

    pub fn template(&self, r: &Raster, name: String) -> Result<Raster, String> {
        let g = self.grid;
        let transform = g.transform();
        // The writer takes the true pixel placement from this template. Test its location
        // against the full grid when the template pixel itself is outside the CRS domain.
        let out = Raster::new_window(
            name,
            1,
            1,
            self.canvas.bands(1, 1)?,
            transform,
            g.crs,
            r.nodata,
            self.canvas.color.clone(),
            r.data_type.clone(),
            (transform, g.width as u32, g.height as u32),
        )
        .map_err(|e| e.to_string())?;
        Ok(Canvas::with_metadata(out, r, self.method))
    }

    fn source(&self, x: f64, y: f64) -> Option<(f64, f64)> {
        let (x, y) = self.re.back(x, y)?;
        let (c, row) = self.transform.to_pixel(Coord::new(x, y));
        (c.is_finite() && row.is_finite()).then_some((c, row))
    }

    /// Source bounds (half-open), and the largest input footprint of one Mode cell.
    /// Scan the actual sample centres or corners, with the same row interpolation as the
    /// sampler. Projections need not be monotone even inside one tile.
    pub fn window(&self, tile: [u32; 4]) -> Result<(Option<[u32; 4]>, usize), String> {
        let [x, y, width, height] = tile.map(|n| n as usize);
        let corners = !matches!(self.method, Method::Sample(_));
        let offset = if corners { 0.0 } else { 0.5 };
        let extra = usize::from(corners);
        let g = self.grid;
        let mut points = vec![None; width + extra];
        let mut previous = if self.method == Method::Mode { points.clone() } else { Vec::new() };
        let mut lo = (f64::INFINITY, f64::INFINITY);
        let mut hi = (f64::NEG_INFINITY, f64::NEG_INFINITY);
        let mut cell = 0;
        let (sw, sh) = self.size;
        let x_at = |i: usize| g.min_x + (i as f64 + offset) * g.cell_x;
        for row in y..y + height + extra {
            crate::control::check()?;
            row_positions_in(&x_at, g.max_y - (row as f64 + offset) * g.cell_y, &|x, y| self.source(x, y), x, g.width + extra, &mut points);
            for (c, r) in points.iter().flatten().copied() {
                if corners || (c >= 0.0 && c < f64::from(sw) && r >= 0.0 && r < f64::from(sh)) {
                    lo = (lo.0.min(c), lo.1.min(r));
                    hi = (hi.0.max(c), hi.1.max(r));
                }
            }
            if self.method == Method::Mode {
                for (top, bottom) in previous.windows(2).zip(points.windows(2)) {
                    if let ([Some(tl), Some(tr)], [Some(bl), Some(br)]) = (top, bottom) {
                        cell =
                            cell.max(quad_covered_pixels([*tl, *tr, *br, *bl], sw as usize, sh as usize, self.wrap, g.cell_x > 0.0, 1.0));
                    }
                }
                std::mem::swap(&mut points, &mut previous);
            }
        }
        // A seam-crossing aggregate may read either end even when a source edge is
        // slightly short of, or past, ±180°. Include both ends in that case.
        if corners && self.wrap.is_some_and(|turn| hi.0 - lo.0 >= turn / 2.0) {
            lo.0 = 0.0;
            hi.0 = f64::from(sw);
        }
        let halo = match self.method {
            Method::Sample(Resampling::Cubic) => 3.0,
            Method::Sample(Resampling::Bilinear) => 2.0,
            _ => 1.0,
        };
        let bound = |v: f64, n: u32| v.clamp(0.0, f64::from(n)) as u32;
        let (x0, y0) = (bound(lo.0.floor() - halo, sw), bound(lo.1.floor() - halo, sh));
        let (x1, y1) = (bound(hi.0.ceil() + halo, sw), bound(hi.1.ceil() + halo, sh));
        Ok(((x0 < x1 && y0 < y1).then_some([x0, y0, x1, y1]), cell))
    }

    /// Evaluate a tile with a window from [`Self::window`], or fill a tile outside the source.
    pub fn tile(&self, tile: [u32; 4], part: Option<(&Raster, (u32, u32))>, mode_cell: usize) -> Result<Vec<Vec<f32>>, String> {
        let [x, y, width, height] = tile.map(|n| n as usize);
        let Some((r, at)) = part else { return self.canvas.bands(width, height) };
        let area = Area { x, y, width, height };
        let window = Window { size: self.size, at, transform: self.transform };
        let threads = (self.method == Method::Mode).then(|| {
            aggregated_threads(r.width as usize, r.height as usize, width, height, self.canvas.nb).min(mode_threads(
                mode_cell,
                self.canvas.nb,
                width,
            ))
        });
        project_bands(threads, r, self.grid, &self.canvas, self.method, &|x, y| self.source(x, y), area, Some(window))
    }
}

/// A thread's scratch in [`aggregated`].
struct Corners {
    /// The row it made last, whose bottom edge `bottom` holds.
    last: Option<usize>,
    missing: bool,
    /// A row's cell corners: its top edge, then its bottom edge (the next row's top).
    top: Vec<Option<(f64, f64)>>,
    bottom: Vec<Option<(f64, f64)>>,
    values: Vec<Vec<f32>>,
    /// Each value's weight: a colour counts as much as its pixel is opaque, as bilinear weighs it.
    weights: Vec<Vec<f32>>,
    sums: Vec<(f64, f64)>,
    cell: Vec<f32>,
    /// Looks at Cancel within a row of cells that take many pixels.
    pace: crate::control::Pace,
}

/// What each row of [`aggregated`] takes from the source.
struct Aggregate<'a> {
    r: &'a Raster,
    canvas: &'a Canvas,
    /// For a cell no pixel centre falls in.
    nearest: Sampler<'a>,
    mode: bool,
    round: bool,
    /// One turn of longitude in columns, for a source that spans the globe, where a cell across ±180° wraps.
    wrap: Option<f64>,
    /// Whether the output's columns run east (its cell width is positive): at a half-turn tie only an
    /// eastward cell is read as across the seam.
    eastward: bool,
}

impl Aggregate<'_> {
    /// One row, between the corners in `s`, into `line` (its slice of each band).
    fn row(&self, s: &mut Corners, line: &mut [&mut [f32]]) {
        let (r, canvas, nearest, mode, round) = (self.r, self.canvas, &self.nearest, self.mode, self.round);
        let (w, h) = nearest.size();
        let (w, h) = (w as usize, h as usize);
        let alpha = canvas.alpha_src;
        let Corners { top, bottom, values, weights, sums, cell, pace, .. } = s;
        let ow = top.len().saturating_sub(1);
        for ox in 0..ow {
            let corners = (top.get(ox), top.get(ox + 1), bottom.get(ox + 1), bottom.get(ox));
            let (Some(Some(tl)), Some(Some(tr)), Some(Some(br)), Some(Some(bl))) = corners else { continue };
            let mut quad = [*tl, *tr, *br, *bl];
            let mut span = quad.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p.0), hi.max(p.0)));
            // A cell across ±180° has its west corners at columns near the east end of the image
            // and its east corners near the west end: going east along an edge, the column drops by
            // half the image or more. The pixels between are the far side of the globe. Its
            // corners in the west go on past the east edge instead (by one turn of longitude, not
            // always the image's width), and the pixels past it are the west's again. A westward
            // cell that takes in the whole image (its span reaches from column 0 to the image's
            // width, not a turn) is not across the seam, nor is a cell whose columns grow eastward
            // as they do in an ordinary one. (An output that runs east to west, or a cell over half
            // the globe wide in one, cannot be told from one across it and is read as before.)
            let mut wrapped = false;
            let drop = |from: &(f64, f64), to: &(f64, f64)| from.0 - to.0;
            if let Some(turn) = self.wrap.filter(|turn| {
                let whole = !self.eastward && span.0 <= 0.0 && span.1 >= w as f64;
                !whole && (drop(tl, tr) >= turn / 2.0 || drop(bl, br) >= turn / 2.0)
            }) {
                // A corner that ends a drop of half the image or more moves too, wherever the seam falls
                // (the east end of a cell from the seam at column 8 to column 4, or 8.25 to 4.25 when the
                // source's origin is not at -180°); one that starts the drop stays.
                let half = turn / 2.0;
                let ends = [false, drop(tl, tr) >= half, drop(bl, br) >= half, false];
                let mut shifted = quad;
                for (p, end) in shifted.iter_mut().zip(ends) {
                    if p.0 < half || end {
                        p.0 += turn;
                    }
                }
                let moved = shifted.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p.0), hi.max(p.0)));
                // (A cell of exactly half the image is as wide either way: an eastward one is read as
                // across the seam, a westward one, whose corners are the same, as the pixels it starts west over.)
                let (shifted_width, width) = (moved.1 - moved.0, span.1 - span.0);
                if shifted_width < width || (shifted_width == width && self.eastward) {
                    (quad, span, wrapped) = (shifted, moved, true);
                }
            }
            let (c0, c1) = span;
            let (r0, r1) = quad.iter().fold((f64::MAX, f64::MIN), |(lo, hi), p| (lo.min(p.1), hi.max(p.1)));
            let turn = if wrapped { self.wrap.unwrap_or(0.0) } else { 0.0 };
            if c1 <= 0.0 || r1 <= 0.0 || c0 >= w as f64 + turn || r0 >= h as f64 {
                continue;
            }
            // The pixels whose centres (at half integers) may be inside.
            let first = |lo: f64| (lo - 0.5).ceil().max(0.0) as usize;
            let past = |hi: f64, n: usize| ((hi - 0.5).floor() + 1.0).clamp(0.0, n as f64) as usize;
            let (j0, j1) = (first(r0), past(r1, h));
            // The columns of the image the cell takes: its own, and for a wrapped one the west's
            // again, `turn` columns on.
            let columns = [(first(c0), past(c1, w), 0.0), (first(c0 - turn), past(c1 - turn, w), turn)];
            let columns = columns.get(..if wrapped { 2 } else { 1 }).unwrap_or_default();
            values.iter_mut().for_each(Vec::clear);
            weights.iter_mut().for_each(Vec::clear);
            // The mean is summed as the pixels come (no copy of the cell's values); mode keeps them.
            sums.iter_mut().for_each(|s| *s = (0.0, 0.0));
            let mut inside = false;
            for j in j0..j1 {
                // The pixels of a wide cell take long on their own: Cancel is looked at by the row.
                if pace.stop(columns.iter().map(|(a, b, _)| b.saturating_sub(*a)).sum()) {
                    return;
                }
                for &(i0, i1, off) in columns {
                    for i in i0..i1 {
                        if !holds(&quad, (i as f64 + 0.5 + off, j as f64 + 0.5)) {
                            continue;
                        }
                        inside = true;
                        let idx = if nearest.window.is_some() {
                            let Some(idx) = nearest.index(i, j) else {
                                s.missing = true;
                                return;
                            };
                            idx
                        } else {
                            j * w + i
                        };
                        // An alpha with no value (the raster's no-data) or below 0 weighs nothing.
                        let opacity = alpha
                            .and_then(|a| r.bands.get(a))
                            .and_then(|band| band.data.get(idx))
                            .copied()
                            .filter(|a| r.is_valid(*a) && *a > 0.0)
                            .unwrap_or(0.0);
                        for (b, ((v, k), sum)) in values.iter_mut().zip(weights.iter_mut()).zip(sums.iter_mut()).enumerate() {
                            if let Some(x) = r.bands.get(b).and_then(|band| band.data.get(idx)).filter(|x| r.is_valid(**x)) {
                                let weight = if alpha.is_some_and(|a| a != b) { opacity } else { 1.0 };
                                if mode {
                                    v.push(*x);
                                    k.push(weight);
                                } else {
                                    *sum = (sum.0 + f64::from(*x) * f64::from(weight), sum.1 + f64::from(weight));
                                }
                            }
                        }
                    }
                }
            }
            if inside {
                for (b, (((o, v), k), sum)) in cell.iter_mut().zip(values.iter_mut()).zip(weights.iter()).zip(sums.iter()).enumerate() {
                    *o = if mode {
                        // The most frequent colour, and alpha, among the pixels that show:
                        // see-through ones count for nothing, as in the mean. A cell where none
                        // shows takes the mode of all (see-through, alpha 0).
                        let shows = |(x, k): (&f32, &f32)| if alpha == Some(b) { *x > 0.0 } else { *k > 0.0 };
                        // The scans below can take long on a big cell: Cancel is looked at as they go,
                        // and a cell stopped is left unwritten.
                        let mut shown: Vec<f32> = Vec::new();
                        for p in v.iter().zip(k) {
                            if pace.stop(1) {
                                return;
                            }
                            if shows(p) {
                                shown.push(*p.0);
                            }
                        }
                        let found = match (shown.is_empty(), alpha) {
                            (false, _) => mode_of(&shown, pace),
                            // No pixel that shows has a colour here: none is taken from one that
                            // doesn't.
                            (true, Some(a)) if a != b => Some(f32::NAN),
                            (true, _) => mode_of(v, pace),
                        };
                        let Some(found) = found else { return };
                        found
                    } else {
                        mean_of(*sum, round)
                    };
                }
            } else {
                // A grid finer than the raster: the pixel under the cell's centre.
                let (cx, cy) = (quad.iter().map(|p| p.0).sum::<f64>() / 4.0, quad.iter().map(|p| p.1).sum::<f64>() / 4.0);
                let cx = if wrapped && cx >= turn { cx - turn } else { cx };
                if !(cx >= 0.0 && cy >= 0.0 && cx < w as f64 && cy < h as f64) {
                    continue;
                }
                if nearest.sample(cx, cy, cell) {
                    s.missing = true;
                    return;
                }
            }
            canvas.set(line, ox, cell);
        }
    }
}

/// Whether `p` is inside the quadrilateral `q`: an output cell's top left, top right, bottom
/// right and bottom left corners as image positions. Its top and left edges count and its right
/// and bottom ones don't, so a pixel centre on the edge between two cells is in one of them.
fn holds(q: &[(f64, f64); 4], p: (f64, f64)) -> bool {
    let [a, b, c, d] = *q;
    // Twice the signed area: which side of each edge is inside.
    let turn = (a.0 * b.1 - b.0 * a.1) + (b.0 * c.1 - c.0 * b.1) + (c.0 * d.1 - d.0 * c.1) + (d.0 * a.1 - a.0 * d.1);
    if turn == 0.0 || !turn.is_finite() {
        return false;
    }
    let s = turn.signum();
    let side = |from: (f64, f64), to: (f64, f64)| s * ((to.0 - from.0) * (p.1 - from.1) - (to.1 - from.1) * (p.0 - from.0));
    side(a, b) >= 0.0 && side(b, c) > 0.0 && side(c, d) > 0.0 && side(d, a) >= 0.0
}

/// The mean of a cell's values from their weighed sum and total weight (a colour weighs as its
/// pixel's alpha), rounded for a whole-number pixel type; NaN when nothing weighs (no value, or
/// all see-through).
fn mean_of((sum, weight): (f64, f64), round: bool) -> f32 {
    if weight <= 1e-12 {
        return f32::NAN;
    }
    let m = (sum / weight) as f32;
    if round { m.round() } else { m }
}

/// The most frequent value of `v`; NaN when it is empty. Of the values tied, the one that reaches
/// the top count first, `v` taken in its order (the cell's pixels, row by row), as GDAL's `mode`
/// does: a cell of 3, 5, 5, 3 takes 5, one of 5, 3, 3, 5 takes 3.
///
/// `None` when `pace` says to stop (Cancel was asked for) before it is found.
fn mode_of(v: &[f32], pace: &mut crate::control::Pace) -> Option<f32> {
    // Capped: a cell can take many pixels, and a few distinct values are the common case.
    let mut counts: HashMap<u32, usize> = HashMap::with_capacity(v.len().min(256));
    let (mut best, mut best_n) = (f32::NAN, 0usize);
    for &x in v {
        if pace.stop(1) {
            return None;
        }
        // `+ 0.0` counts -0.0 and 0.0 as one value, as `==` does.
        let n = counts.entry((x + 0.0).to_bits()).or_insert(0);
        *n += 1;
        if *n > best_n {
            (best, best_n) = (x, *n);
        }
    }
    Some(best)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::georef::{self, Gcp, Kind};

    fn scan(w: u32, h: u32, bands: Vec<Vec<f32>>, color: ColorHint, data_type: &str) -> Raster {
        let gt = GeoTransform { origin_x: 0.0, origin_y: f64::from(h), pixel_width: 1.0, pixel_height: -1.0 };
        Raster::new("scan", w, h, bands, gt, Crs::LonLat, None, color, data_type).unwrap()
    }

    #[test]
    fn block_projection_rejects_a_grid_outside_the_projection_domain() {
        let source = scan(2, 2, vec![vec![1.0; 4]], ColorHint::Gray, "Float32");
        let crs = Crs::parse("+proj=ortho +lat_0=0 +lon_0=0 +datum=WGS84 +units=m").unwrap();
        let grid = Grid::snapped_for_stream(crs, [8_000_000.0, 0.0, 9_000_000.0, 1_000_000.0], (1000.0, 1000.0), (0.0, 0.0)).unwrap();
        let projection = BlockProjection::new(&source, source.transform, (2, 2), &grid, Method::Sample(Resampling::Nearest)).unwrap();
        assert!(projection.template(&source, "out".into()).unwrap_err().contains("location couldn't be worked out"));
    }

    fn opts(cell: Option<f64>, resampling: Resampling) -> Options {
        Options { crs: Crs::from_epsg(32613).unwrap(), points_crs: Crs::from_epsg(32613).unwrap(), resampling, cell, name: "w".into() }
    }

    fn gcps(w: f64, h: f64, f: impl Fn(f64, f64) -> (f64, f64)) -> Vec<Gcp> {
        let mut v = Vec::new();
        for i in 0..4 {
            for j in 0..4 {
                let (col, row) = (w * f64::from(i) / 3.0, h * f64::from(j) / 3.0);
                let (x, y) = f(col, row);
                v.push(Gcp { col, row, x, y, on: true });
            }
        }
        v
    }

    /// A grid made wider than the image's pixels to fit the limit says so (#6156); one within it, or
    /// with a cell asked for, doesn't. The output is counted as held either way.
    #[test]
    fn a_warp_made_coarser_for_memory_says_so() {
        let r = scan(40, 30, vec![vec![1.0; 1200]], ColorHint::Gray, "Float32");
        let map = |c: f64, rw: f64| (500_000.0 + 10.0 * c, 4_000_000.0 - 10.0 * rw);
        let fit = georef::fit(Kind::Affine, &gcps(40.0, 30.0, map)).unwrap();
        let said = |out: &Raster| -> Vec<String> {
            out.lost.iter().filter(|n| n.loss == Some(LossCode::ApproximatedWarpGrid)).map(|n| n.text.clone()).collect()
        };
        let (out, held) = warp_within(&r, &fit, &opts(None, Resampling::Nearest), 600).unwrap();
        assert!(out.width < 40, "{}", out.width);
        let notes = said(&out);
        assert_eq!(notes.len(), 1, "{notes:?}");
        let grid = format!("warped as {} × {} cells, each ", out.width, out.height);
        assert!(notes[0].starts_with(&grid) && notes[0].contains("% wider than the image's pixels"), "{notes:?}");
        assert_eq!(held.bytes(), u64::from(out.width) * u64::from(out.height) * 4);
        for (cell, max) in [(None, 1_000_000), (Some(20.0), 600)] {
            let (out, held) = warp_within(&r, &fit, &opts(cell, Resampling::Nearest), max).unwrap();
            assert!(said(&out).is_empty(), "{cell:?} {max}");
            assert_eq!(held.bytes(), u64::from(out.width) * u64::from(out.height) * 4);
        }
    }

    #[test]
    fn a_bent_fit_is_followed_between_exact_steps() {
        // x runs ahead of the column by 0.1 col²: bent enough that the linear steps between
        // exact computations are too far off in places, and the exact way back is used there.
        let (w, h) = (60u32, 40u32);
        let data: Vec<f32> = (0..w * h).map(|i| (i % w) as f32 + 0.5).collect();
        let r = scan(w, h, vec![data], ColorHint::Gray, "Float32");
        let map = |c: f64, rw: f64| (500_000.0 + 10.0 * c + 0.1 * c * c, 4_000_000.0 - 10.0 * rw);
        let fit = georef::fit(Kind::Polynomial2, &gcps(60.0, 40.0, map)).unwrap();
        let out = warp(&r, &fit, &opts(Some(5.0), Resampling::Bilinear)).unwrap();
        let mut checked = 0;
        for row in (0..i64::from(out.height)).step_by(11) {
            for col in 0..i64::from(out.width) {
                let p = out.transform.to_world(col as f64 + 0.5, row as f64 + 0.5);
                // The fit's own way back, computed for this cell alone (polynomial fits are
                // fitted in each direction, so it isn't quite the inverse of the way forward).
                let Some((c, _)) = fit.to_pixel(p.x, p.y) else { continue };
                if (1.0..59.0).contains(&c) {
                    let v = out.value(0, col, row).unwrap();
                    assert!((f64::from(v) - c).abs() <= TOLERANCE + 1e-3, "cell {col},{row}: {v} against {c}");
                    checked += 1;
                }
            }
        }
        assert!(checked > 100);
    }

    #[test]
    fn a_colour_image_gets_an_alpha_band_and_the_outside_is_see_through() {
        let (w, h) = (40u32, 40u32);
        let n = (w * h) as usize;
        let r = scan(w, h, vec![vec![200.0; n], vec![100.0; n], vec![50.0; n]], ColorHint::Rgb { alpha: false }, "UInt8");
        let (sin, cos) = 40f64.to_radians().sin_cos();
        let map = |c: f64, rw: f64| (500_000.0 + c * cos + rw * sin, 4_000_000.0 + c * sin - rw * cos);
        let fit = georef::fit(Kind::Similarity, &gcps(40.0, 40.0, map)).unwrap();
        let out = warp(&r, &fit, &opts(None, Resampling::Bilinear)).unwrap();
        assert_eq!((out.band_count(), out.color.clone()), (4, ColorHint::Rgb { alpha: true }));
        assert_eq!(out.value(3, 0, 0), Some(0.0), "the box's corner is outside the image");
        let (mid_c, mid_r) = (i64::from(out.width) / 2, i64::from(out.height) / 2);
        assert_eq!([0, 1, 2, 3].map(|b| out.value(b, mid_c, mid_r)), [Some(200.0), Some(100.0), Some(50.0), Some(255.0)]);
        // The image's cells keep whole-number values.
        assert!(out.bands.iter().all(|b| b.data.iter().all(|v| v.fract() == 0.0)));
    }

    #[test]
    fn a_reprojected_scan_keeps_its_sample_bits() {
        let mut r = scan(2, 2, vec![vec![0.0, 1.0, 1.0, 0.0]], ColorHint::Gray, "UInt8");
        r.sample_bits = Some(1);
        let grid = Grid::snapped(Crs::LonLat, [0.0, 0.0, 2.0, 2.0], (1.0, 1.0), (0.0, 0.0)).unwrap();
        let out = project(&r, &grid, Method::Sample(Resampling::Nearest), "warped".into()).unwrap();
        assert_eq!(out.sample_bits, Some(1));
    }

    #[test]
    fn rgbi_reprojection_keeps_nir_as_data_and_uses_nan_outside() {
        let r = scan(2, 2, vec![vec![200.0; 4], vec![100.0; 4], vec![50.0; 4], vec![0.0; 4]], ColorHint::Rgb { alpha: false }, "UInt16");
        let grid = Grid::snapped(Crs::LonLat, [-1.0, -1.0, 3.0, 3.0], (1.0, 1.0), (0.0, 0.0)).unwrap();
        let out = project(&r, &grid, Method::Sample(Resampling::Nearest), "warped".into()).unwrap();
        assert_eq!(out.band_count(), 4);
        assert_eq!(out.color, ColorHint::Rgb { alpha: false });
        assert_eq!([0, 1, 2, 3].map(|b| out.value(b, 1, 1)), [Some(200.0), Some(100.0), Some(50.0), Some(0.0)]);
        assert!((0..4).all(|b| out.value(b, 0, 0).is_none()));
        let bytes = rustgis_data::raster::geotiff::write(&out, 0).unwrap();
        let back = rustgis_data::raster::geotiff::read(std::io::Cursor::new(bytes), "saved").unwrap();
        assert_eq!(back.color, ColorHint::Rgb { alpha: false });
        assert_eq!(back.value(3, 1, 1), Some(0.0));
        assert!((0..4).all(|b| back.value(b, 0, 0).is_none()));
    }

    #[test]
    fn cubic_stays_within_the_bands_range_at_an_edge() {
        let (w, h) = (30u32, 30u32);
        let data: Vec<f32> = (0..w * h).map(|i| if i % w < 15 { 0.0 } else { 100.0 }).collect();
        let r = scan(w, h, vec![data], ColorHint::Gray, "Float32");
        let map = |c: f64, rw: f64| (500_000.0 + 7.0 * c, 4_000_000.0 - 7.0 * rw);
        let fit = georef::fit(Kind::Affine, &gcps(30.0, 30.0, map)).unwrap();
        let out = warp(&r, &fit, &opts(Some(2.0), Resampling::Cubic)).unwrap();
        let (lo, hi) = out.bands[0].data.iter().filter(|v| v.is_finite()).fold((f32::MAX, f32::MIN), |(a, b), v| (a.min(*v), b.max(*v)));
        assert!(lo >= 0.0 && hi <= 100.0, "{lo}..{hi}");
        // Nearest keeps only the two values.
        let out = warp(&r, &fit, &opts(Some(2.0), Resampling::Nearest)).unwrap();
        assert!(out.bands[0].data.iter().filter(|v| v.is_finite()).all(|v| *v == 0.0 || *v == 100.0));
    }

    #[test]
    fn cubic_takes_no_colour_from_see_through_pixels() {
        // Opaque red on the left, see-through green on the right.
        let (w, h) = (30u32, 30u32);
        let half = |a: f32, b: f32| (0..w * h).map(|i| if i % w < 15 { a } else { b }).collect::<Vec<f32>>();
        let bands = vec![half(255.0, 0.0), half(0.0, 255.0), half(0.0, 0.0), half(255.0, 0.0)];
        let r = scan(w, h, bands, ColorHint::Rgb { alpha: true }, "UInt8");
        let map = |c: f64, rw: f64| (500_000.0 + 7.0 * c, 4_000_000.0 - 7.0 * rw);
        let fit = georef::fit(Kind::Affine, &gcps(30.0, 30.0, map)).unwrap();
        let out = warp(&r, &fit, &opts(Some(2.0), Resampling::Cubic)).unwrap();
        let mut edge = 0;
        for at in 0..out.bands[3].data.len() {
            let a = out.bands[3].data[at];
            if a > 0.0 {
                let rgb = [0, 1, 2].map(|b| out.bands[b].data[at]);
                assert_eq!(rgb, [255.0, 0.0, 0.0], "cell {at}, alpha {a}");
                edge += usize::from(a < 255.0);
            }
        }
        assert!(edge > 0, "some cells are partly see-through");
    }

    #[test]
    fn cubic_leaves_unequal_alphas_to_bilinear() {
        // Alpha rises across every column, so no sixteen pixels share one, and the colours bend.
        let (w, h) = (30u32, 30u32);
        let band = |f: &dyn Fn(u32, u32) -> f32| (0..w * h).map(|i| f(i % w, i / w)).collect::<Vec<f32>>();
        let bands = vec![
            band(&|x, _| (x * x / 4) as f32),
            band(&|_, y| (255 - 8 * y) as f32),
            band(&|x, y| ((x * 37 + y * 91) % 256) as f32),
            band(&|x, _| (40 + 7 * x) as f32),
        ];
        let r = scan(w, h, bands, ColorHint::Rgb { alpha: true }, "UInt8");
        let map = |c: f64, rw: f64| (500_000.0 + 7.0 * c, 4_000_000.0 - 7.0 * rw);
        let fit = georef::fit(Kind::Affine, &gcps(30.0, 30.0, map)).unwrap();
        let cubic = warp(&r, &fit, &opts(Some(2.0), Resampling::Cubic)).unwrap();
        let bilinear = warp(&r, &fit, &opts(Some(2.0), Resampling::Bilinear)).unwrap();
        for b in 0..3 {
            let (c, l) = (&cubic.bands[b].data, &bilinear.bands[b].data);
            assert_eq!(c.len(), l.len());
            assert!(c.iter().filter(|v| v.is_finite()).count() > 100, "band {b} has cells to compare");
            for (at, (x, y)) in c.iter().zip(l).enumerate() {
                assert!(x == y || (x.is_nan() && y.is_nan()), "band {b}, cell {at}: cubic {x}, bilinear {y}");
            }
        }
    }

    #[test]
    fn no_data_is_kept_outside_and_skipped_inside() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut data = vec![10.0f32; 16];
        data[5] = -9999.0;
        let r = Raster::new("nd", 4, 4, vec![data], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let (sin, cos) = 25f64.to_radians().sin_cos();
        let map = |c: f64, rw: f64| (500_000.0 + (c * cos + rw * sin) * 10.0, 4_000_000.0 + (c * sin - rw * cos) * 10.0);
        let fit = georef::fit(Kind::Similarity, &gcps(4.0, 4.0, map)).unwrap();
        let out = warp(&r, &fit, &opts(Some(2.0), Resampling::Bilinear)).unwrap();
        assert_eq!(out.nodata, Some(-9999.0));
        assert_eq!(out.bands[0].data[0], -9999.0, "outside the image: the raster's no-data value");
        // Bilinear skips the no-data pixel: nothing but 10 and no-data comes out.
        assert!(out.bands[0].data.iter().all(|v| *v == 10.0 || *v == -9999.0));
    }

    /// The control-point warp shares the no-data rule of #973: a cell whose centre falls on a
    /// no-data pixel has no value, even with valid pixels around it.
    #[test]
    fn warp_leaves_a_cell_over_no_data_without_a_value() {
        // 6 × 6 pixels of 10 with a 2 × 2 no-data hole at columns and rows 2–3, 1 m square and
        // unrotated; half-metre cells, centred a quarter pixel from the pixel edges.
        let gt = GeoTransform { origin_x: 0.0, origin_y: 6.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut data = vec![10.0f32; 36];
        for idx in [14, 15, 20, 21] {
            data[idx] = -9999.0;
        }
        let r = Raster::new("nd", 6, 6, vec![data], gt, Crs::LonLat, Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let fit = georef::fit(Kind::Similarity, &gcps(6.0, 6.0, |c, rw| (500_000.0 + c, 4_000_000.0 - rw))).unwrap();
        let out = warp(&r, &fit, &opts(Some(0.5), Resampling::Bilinear)).unwrap();
        // 12 × 12 cells over the image (one more column or row if the fit rounds the footprint up).
        assert!(out.width >= 12 && out.height >= 12);
        // The 4 × 4 cells over the hole have no value; before, the outer ring of them took the mean
        // of the valid neighbours and only the middle 2 × 2 were no-data.
        let empty: Vec<(i64, i64)> =
            (0..12).flat_map(|row| (0..12).map(move |c| (c, row))).filter(|&(c, row)| out.value(0, c, row).is_none()).collect();
        let hole: Vec<(i64, i64)> = (4..8).flat_map(|row| (4..8).map(move |c| (c, row))).collect();
        assert_eq!(empty, hole);
        assert!(out.bands[0].data.iter().all(|v| *v == 10.0 || *v == -9999.0));
    }

    #[test]
    fn a_picture_read_at_a_step_is_warped_by_the_step_exactly() {
        // A 61-pixel-wide file read at every second pixel: 31 cells, each exactly two of the
        // file's pixels from the corner (61 isn't a multiple of 2, so 61/31 ≈ 1.968 would put
        // the far cells about one cell off). The fit is in the file's pixels; each cell holds
        // the file column it was read from.
        let (w, h) = (31u32, 4u32);
        let data: Vec<f32> = (0..w * h).map(|i| 2.0 * (i % w) as f32).collect();
        let r = scan(w, h, vec![data], ColorHint::Gray, "Float32").read_at_step(2, (61, 7));
        assert_eq!(r.file_pixels(), (2.0, 2.0));
        let map = |c: f64, rw: f64| (500_000.0 + 10.0 * c, 4_000_000.0 - 10.0 * rw);
        let fit = georef::fit(Kind::Affine, &gcps(61.0, 7.0, map)).unwrap();
        let out = warp(&r, &fit, &opts(Some(5.0), Resampling::Nearest)).unwrap();
        let mut checked = 0;
        for col in 0..i64::from(out.width) {
            let p = out.transform.to_world(col as f64 + 0.5, 1.5);
            let Some((c, _)) = fit.to_pixel(p.x, p.y) else { continue };
            // Away from the cells' edges, where nearest could go either way.
            if !(0.2..61.8).contains(&c) || (c % 2.0 - 1.0).abs() < 0.2 || c % 2.0 < 0.2 {
                continue;
            }
            let v = out.value(0, col, 1).unwrap();
            assert_eq!(f64::from(v), 2.0 * (c / 2.0).floor(), "file column {c}");
            checked += 1;
        }
        assert!(checked > 40, "{checked}");
    }

    #[test]
    fn an_elevation_grid_read_at_a_step_is_warped_with_each_cell_on_its_post() {
        // A 61-post-wide SRTM or DTED grid read at every fourth post: 16 cells, each centered on
        // the post it was read from (file position 4k + 0.5), not starting at it, which put every
        // height 1.5 file pixels off. Each cell holds the file column it was read from.
        let (w, h) = (16u32, 4u32);
        let data: Vec<f32> = (0..w * h).map(|i| 4.0 * (i % w) as f32).collect();
        let r = scan(w, h, vec![data], ColorHint::Gray, "Float32").posts_read_at_step(4, (61, 13));
        assert_eq!(r.file_origin(), (-1.5, -1.5));
        let map = |c: f64, rw: f64| (500_000.0 + 10.0 * c, 4_000_000.0 - 10.0 * rw);
        let fit = georef::fit(Kind::Affine, &gcps(61.0, 13.0, map)).unwrap();
        let out = warp(&r, &fit, &opts(Some(5.0), Resampling::Nearest)).unwrap();
        let mut checked = 0;
        for col in 0..i64::from(out.width) {
            let p = out.transform.to_world(col as f64 + 0.5, 5.5);
            let Some((c, _)) = fit.to_pixel(p.x, p.y) else { continue };
            // The nearest post kept, away from the cells' edges (halfway between two of them).
            let k = (c - 0.5) / 4.0;
            if !(0.0..60.5).contains(&c) || (k - k.floor() - 0.5).abs() < 0.05 {
                continue;
            }
            let v = out.value(0, col, 5).unwrap();
            assert_eq!(f64::from(v), 4.0 * k.round(), "file column {c}");
            checked += 1;
        }
        assert!(checked > 100, "{checked}");
    }

    #[test]
    fn hostile_fits_and_options_are_refused() {
        let r = scan(4, 4, vec![vec![1.0; 16]], ColorHint::Gray, "Float32");
        let map = |c: f64, rw: f64| (500_000.0 + c, 4_000_000.0 - rw);
        let fit = georef::fit(Kind::Affine, &gcps(4.0, 4.0, map)).unwrap();
        for cell in [0.0, -1.0, f64::NAN, f64::INFINITY, 1e-12, 1e-300] {
            assert!(warp(&r, &fit, &opts(Some(cell), Resampling::Nearest)).is_err(), "{cell}");
        }
        // Enormous coordinates: no panic, whatever the answer.
        let huge = |c: f64, rw: f64| (c * 1e300, rw * 1e300);
        if let Ok(fit) = georef::fit(Kind::Affine, &gcps(4.0, 4.0, huge)) {
            let _ = warp(&r, &fit, &opts(None, Resampling::Cubic));
            let _ = warp(&r, &fit, &opts(Some(1.0), Resampling::Cubic));
        }
    }

    #[test]
    fn a_grey_byte_image_becomes_grey_with_alpha_and_every_type_is_opaque_at_its_largest_value() {
        let (sin, cos) = 30f64.to_radians().sin_cos();
        let map = |c: f64, rw: f64| (500_000.0 + (c * cos + rw * sin) * 10.0, 4_000_000.0 + (c * sin - rw * cos) * 10.0);
        let fit = georef::fit(Kind::Similarity, &gcps(20.0, 20.0, map)).unwrap();
        let r = scan(20, 20, vec![vec![90.0; 400]], ColorHint::Gray, "UInt8");
        let out = warp(&r, &fit, &opts(None, Resampling::Bilinear)).unwrap();
        assert_eq!((out.band_count(), out.color.clone()), (2, ColorHint::GrayAlpha));
        let (c, rw) = (i64::from(out.width) / 2, i64::from(out.height) / 2);
        assert_eq!((out.value(0, c, rw), out.value(1, c, rw), out.value(1, 0, 0)), (Some(90.0), Some(255.0), Some(0.0)));
        // Other colour images: alpha is opaque where the renderer reads it so (255 of 65535 is
        // all but see-through).
        let n = 400;
        for (kind, opaque) in [("UInt8", 255.0), ("UInt16", 65535.0), ("Int16", 32767.0), ("Float32", 1.0)] {
            let r = scan(20, 20, vec![vec![200.0; n], vec![100.0; n], vec![7.0; n]], ColorHint::Rgb { alpha: false }, kind);
            let out = warp(&r, &fit, &opts(None, Resampling::Bilinear)).unwrap();
            assert_eq!((out.value(3, c, rw), out.value(3, 0, 0)), (Some(opaque), Some(0.0)), "{kind}");
        }
    }

    /// A `w` × `h` raster in UTM 13N with 1 m pixels, its top left corner at (0, `h`), no-data -1.
    fn utm(w: u32, h: u32, values: Vec<f32>, data_type: &str) -> Raster {
        let gt = GeoTransform { origin_x: 0.0, origin_y: f64::from(h), pixel_width: 1.0, pixel_height: -1.0 };
        let crs = Crs::from_epsg(32613).unwrap();
        Raster::new("r", w, h, vec![values], gt, crs, Some(-1.0), ColorHint::Gray, data_type).unwrap()
    }

    fn values(r: &Raster) -> Vec<Option<f32>> {
        (0..i64::from(r.height)).flat_map(|row| (0..i64::from(r.width)).map(move |c| (c, row))).map(|(c, row)| r.value(0, c, row)).collect()
    }

    /// Bilinear and cubic leave a cell no-data where the pixel under its centre is no-data, and
    /// otherwise average the valid neighbours, as gdalwarp does (#973).
    #[test]
    fn bilinear_and_cubic_leave_a_cell_over_no_data_without_a_value() {
        // 6 × 6 pixels, value = column + 10 · row, with a 2 × 2 no-data hole at columns and rows
        // 2–3; cells shifted a quarter pixel, so cell (k, r) is centred in pixel (k, r + 1).
        let mut v: Vec<f32> = (0..36).map(|i| (i % 6 + 10 * (i / 6)) as f32).collect();
        for idx in [14, 15, 20, 21] {
            v[idx] = -1.0;
        }
        // The hole as the no-data value, and as NaN in a raster without one.
        let nan: Vec<f32> = v.iter().map(|&x| if x < 0.0 { f32::NAN } else { x }).collect();
        let r = utm(6, 6, v, "Float32");
        let mut no_nodata = utm(6, 6, nan, "Float32");
        no_nodata.nodata = None;
        let g = Grid::snapped(r.crs, [0.25, 0.25, 5.25, 5.25], (1.0, 1.0), (0.25, 0.25)).unwrap();
        assert_eq!((g.width, g.height), (5, 5));
        // gdalwarp -r bilinear and -r cubic (GDAL 3.12.2 and 3.13.1) on the same grid; the NaN
        // raster with `-srcnodata nan` gives the same values.
        let n = None;
        let gdal = [
            [Some(7.75), Some(8.75), Some(9.75), Some(10.75), Some(11.75)],
            [Some(17.75), Some(18.0), n, n, Some(21.75)],
            [Some(27.75), Some(28.5), n, n, Some(31.75)],
            [Some(37.75), Some(39.2), Some(42.25), Some(42.538_46), Some(41.75)],
            [Some(47.75), Some(48.75), Some(49.75), Some(50.75), Some(51.75)],
        ];
        for src in [&r, &no_nodata] {
            let out = values(&project(src, &g, Method::Sample(Resampling::Bilinear), "b".into()).unwrap());
            for (got, want) in out.iter().zip(gdal.iter().flatten()) {
                assert_eq!(got.is_some(), want.is_some(), "{out:?}");
                if let (Some(a), Some(b)) = (got, want) {
                    assert!((a - b).abs() < 1e-4, "{out:?}");
                }
            }
            // Cubic: the cells over the hole have no value either. The others in columns 1–4 of
            // rows 1–3 have a hole pixel among their sixteen, so they fall back to bilinear, as in
            // GDAL; this test doesn't reach the cubic kernel itself.
            let out = values(&project(src, &g, Method::Sample(Resampling::Cubic), "c".into()).unwrap());
            for (i, (got, want)) in out.iter().zip(gdal.iter().flatten()).enumerate() {
                assert_eq!(got.is_some(), want.is_some(), "{out:?}");
                let (row, col) = (i / 5, i % 5);
                if (1..=3).contains(&row)
                    && (1..=4).contains(&col)
                    && let (Some(a), Some(b)) = (got, want)
                {
                    assert!((a - b).abs() < 1e-4, "cell ({col}, {row}): {out:?}");
                }
            }
        }
    }

    /// A colour pixel has no value only where every channel is no-data: one channel at the
    /// no-data value blends from the neighbours, as in gdalwarp (`UNIFIED_SRC_NODATA=PARTIAL`).
    #[test]
    fn a_colour_cell_needs_every_channel_no_data_to_have_no_value() {
        // 6 × 6 pixels of (100, 150, 200), no-data 0: pixel (2, 2) has red 0, pixel (4, 4) is 0 in
        // every channel. Cells shifted a quarter pixel, so cell (k, r) is centred in pixel (k, r + 1).
        let mut bands = vec![vec![100.0f32; 36], vec![150.0; 36], vec![200.0; 36]];
        bands[0][14] = 0.0;
        for band in &mut bands {
            band[28] = 0.0;
        }
        let gt = GeoTransform { origin_x: 0.0, origin_y: 6.0, pixel_width: 1.0, pixel_height: -1.0 };
        let crs = Crs::from_epsg(32613).unwrap();
        let r = Raster::new("rgb", 6, 6, bands, gt, crs, Some(0.0), ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
        let g = Grid::snapped(r.crs, [0.25, 0.25, 5.25, 5.25], (1.0, 1.0), (0.25, 0.25)).unwrap();
        // gdalwarp -r bilinear and -r cubic (GDAL 3.12.2 and 3.13.1): (100, 150, 200) over the
        // pixel with red 0, and no value over the one that is 0 in every channel.
        for method in [Resampling::Bilinear, Resampling::Cubic] {
            let out = project(&r, &g, Method::Sample(method), "o".into()).unwrap();
            let cell = |c, row| (0..3).map(|b| out.value(b, c, row)).collect::<Vec<_>>();
            assert_eq!(cell(2, 1), [Some(100.0), Some(150.0), Some(200.0)], "{method:?}");
            assert_eq!(cell(4, 3), [None, None, None], "{method:?}");
        }
    }

    /// A colour image without no-data gains an alpha band; a cell over a pixel with no value in
    /// any band (NaN in a float image) is see-through there, not opaque black.
    #[test]
    fn an_added_alpha_is_clear_over_a_pixel_with_no_value() {
        // 6 × 6 pixels of (100, 150, 200), Float32 without no-data, pixel (2, 2) NaN in every
        // band. Cells shifted a quarter pixel, so cell (k, r) is centred in pixel (k, r + 1).
        let mut bands = vec![vec![100.0f32; 36], vec![150.0; 36], vec![200.0; 36]];
        for band in &mut bands {
            band[14] = f32::NAN;
        }
        let gt = GeoTransform { origin_x: 0.0, origin_y: 6.0, pixel_width: 1.0, pixel_height: -1.0 };
        let crs = Crs::from_epsg(32613).unwrap();
        let r = Raster::new("rgb", 6, 6, bands, gt, crs, None, ColorHint::Rgb { alpha: false }, "Float32").unwrap();
        let g = Grid::snapped(r.crs, [0.25, 0.25, 5.25, 5.25], (1.0, 1.0), (0.25, 0.25)).unwrap();
        for method in [Resampling::Nearest, Resampling::Bilinear, Resampling::Cubic] {
            let out = project(&r, &g, Method::Sample(method), "o".into()).unwrap();
            assert_eq!(out.bands.len(), 4, "{method:?}: an alpha band is added");
            let alpha = |c: usize, row: usize| out.bands[3].data[row * 5 + c];
            assert_eq!(alpha(2, 1), 0.0, "{method:?}: over the NaN pixel");
            assert_eq!(alpha(1, 1), 1.0, "{method:?}: next to it, opaque as a float image's alpha is");
        }
    }

    /// Average and mode take every pixel whose centre falls in a cell, no-data skipped; mode's
    /// ties go to the value that reaches the top count first, row by row, as in GDAL.
    #[test]
    fn average_and_mode_take_every_pixel_in_a_cell() {
        // 4 × 4 pixels, value = column + 10 · row; pixel (1, 0) is no-data.
        let mut v: Vec<f32> = (0..16).map(|i| (i % 4 + 10 * (i / 4)) as f32).collect();
        v[1] = -1.0;
        let r = utm(4, 4, v, "Float32");
        let g = Grid::snapped(r.crs, [0.0, 0.0, 4.0, 4.0], (2.0, 2.0), (0.0, 0.0)).unwrap();
        assert_eq!((g.width, g.height), (2, 2));
        let avg = project(&r, &g, Method::Average, "a".into()).unwrap();
        // Top left: 0, 10 and 11 (1 is no-data); top right: 2, 3, 12, 13.
        assert_eq!(values(&avg), vec![Some(7.0), Some(7.5), Some(25.5), Some(27.5)]);
        // Classes: a cell of 3, 5, 5, 3 ties and takes 5, which reaches two first; one of 7, 7, 7, 2
        // takes 7. GDAL 3.12.2 and 3.13.1 (`gdalwarp -r mode -tr 2 2`) give 5, 7, 1, 4.
        let mut classes = vec![3.0, 5.0, 7.0, 7.0, 5.0, 3.0, 7.0, 2.0, 1.0, 1.0, 4.0, 4.0, 1.0, 9.0, 4.0, 4.0];
        let r = utm(4, 4, classes.clone(), "UInt8");
        let mode = project(&r, &g, Method::Mode, "m".into()).unwrap();
        assert_eq!(values(&mode), vec![Some(5.0), Some(7.0), Some(1.0), Some(4.0)]);
        // The order decides, not the value: 5, 3, 3, 5 takes 3 (GDAL too).
        classes[..2].copy_from_slice(&[5.0, 3.0]);
        classes[4..6].copy_from_slice(&[3.0, 5.0]);
        let mirrored = project(&utm(4, 4, classes, "UInt8"), &g, Method::Mode, "m".into()).unwrap();
        assert_eq!(values(&mirrored)[0], Some(3.0));
        // -0.0 and 0.0 are one value: the zero reaches two first, the 1 before it doesn't.
        assert_eq!(mode_of(&[1.0, -0.0, 0.0], &mut crate::control::Pace::default()), Some(0.0));
        // A whole-number type's mean is rounded: (3 + 5 + 5 + 3) / 4 = 4, (7 + 7 + 7 + 2) / 4 = 5.75.
        let avg = project(&r, &g, Method::Average, "a".into()).unwrap();
        assert_eq!(values(&avg)[..2], [Some(4.0), Some(6.0)]);
    }

    /// Average weighs a colour image's colours by alpha, as bilinear does: a see-through pixel
    /// takes no colour into its cell; the alpha itself is the plain mean.
    #[test]
    fn average_weighs_colours_by_alpha() {
        // 2 × 2 pixels into one cell: opaque red on the left, see-through black on the right.
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let half = |a: f32, b: f32| vec![a, b, a, b];
        let bands = vec![half(255.0, 0.0), half(0.0, 0.0), half(0.0, 0.0), half(255.0, 0.0)];
        let crs = Crs::from_epsg(32613).unwrap();
        let r = Raster::new("rgba", 2, 2, bands, gt, crs, None, ColorHint::Rgb { alpha: true }, "UInt8").unwrap();
        let g = Grid::snapped(r.crs, [0.0, 0.0, 2.0, 2.0], (2.0, 2.0), (0.0, 0.0)).unwrap();
        let out = project(&r, &g, Method::Average, "a".into()).unwrap();
        assert_eq!([0, 1, 2, 3].map(|b| out.value(b, 0, 0)), [Some(255.0), Some(0.0), Some(0.0), Some(128.0)]);
        // Mode counts the pixels that show: three see-through black ones lose to one opaque red.
        let wide = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let px = |a: f32, b: f32| vec![a, b, b, b];
        let bands = vec![px(255.0, 0.0), px(0.0, 0.0), px(0.0, 0.0), px(255.0, 0.0)];
        let r = Raster::new("rgba", 4, 1, bands, wide, crs, None, ColorHint::Rgb { alpha: true }, "UInt8").unwrap();
        let g = Grid::snapped(r.crs, [0.0, 0.0, 4.0, 1.0], (4.0, 1.0), (0.0, 0.0)).unwrap();
        let out = project(&r, &g, Method::Mode, "m".into()).unwrap();
        assert_eq!([0, 1, 2, 3].map(|b| out.value(b, 0, 0)), [Some(255.0), Some(0.0), Some(0.0), Some(255.0)], "red, and showing");
        // The opaque pixel has no red: the see-through pixels' red isn't taken instead.
        let bands = vec![px(-1.0, 90.0), px(0.0, 0.0), px(0.0, 0.0), px(255.0, 0.0)];
        let r = Raster::new("rgba", 4, 1, bands, wide, crs, Some(-1.0), ColorHint::Rgb { alpha: true }, "Int16").unwrap();
        let out = project(&r, &g, Method::Mode, "m".into()).unwrap();
        // (A cell without a value is cleared to 0 in an image with alpha, as outside the raster.)
        assert_eq!([0, 3].map(|b| out.value(b, 0, 0)), [Some(0.0), Some(255.0)], "not the see-through 90");
    }

    /// A pixel centre on the edge between cells is in exactly one of them, and a grid finer than
    /// the raster takes the pixel under each cell's centre.
    #[test]
    fn each_pixel_is_in_one_cell_and_a_finer_grid_takes_the_nearest() {
        // Value = column + 10 · row.
        let r = utm(4, 4, (0..16).map(|i| (i % 4 + 10 * (i / 4)) as f32).collect(), "Float32");
        // Cells of 2 whose edges run through pixel centres: a centre on a cell's top or left edge
        // is in it, one on its right or bottom edge in the next, so each is taken once.
        let g = Grid::snapped(r.crs, [0.0, 0.0, 4.0, 4.0], (2.0, 2.0), (0.5, 0.5)).unwrap();
        assert_eq!((g.width, g.height, g.min_x, g.max_y), (3, 3, -1.5, 4.5));
        let out = project(&r, &g, Method::Average, "a".into()).unwrap();
        let expected = [None, Some(0.5), Some(2.5), None, Some(15.5), Some(17.5), None, Some(30.5), Some(32.5)];
        assert_eq!(values(&out), expected);
        // Cells of 0.5: each takes the pixel it is in.
        let g = Grid::snapped(r.crs, [0.0, 0.0, 4.0, 4.0], (0.5, 0.5), (0.0, 0.0)).unwrap();
        let out = project(&r, &g, Method::Average, "a".into()).unwrap();
        assert_eq!((out.width, out.height), (8, 8));
        assert_eq!((out.value(0, 0, 0), out.value(0, 3, 1), out.value(0, 7, 7)), (Some(0.0), Some(1.0), Some(33.0)));
    }

    /// Projected data keeps its bands: a grey byte raster with no no-data value gains no alpha
    /// band (a scan being georeferenced does), and its cells off the raster are 0, as GDAL leaves
    /// them; a floating-point one's are NaN, which is no value.
    #[test]
    fn projected_data_keeps_its_bands() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        let crs = Crs::from_epsg(32613).unwrap();
        let g = Grid::snapped(crs, [-2.0, 0.0, 4.0, 4.0], (1.0, 1.0), (0.0, 0.0)).unwrap();
        let classes = Raster::new("c", 4, 4, vec![vec![3.0; 16]], gt, crs, None, ColorHint::Gray, "UInt8").unwrap();
        let out = project(&classes, &g, Method::Mode, "m".into()).unwrap();
        assert_eq!((out.band_count(), out.color.clone(), out.nodata), (1, ColorHint::Gray, None));
        assert_eq!((out.value(0, 0, 0), out.value(0, 2, 0)), (Some(0.0), Some(3.0)));
        let floats = Raster::new("f", 4, 4, vec![vec![3.5; 16]], gt, crs, None, ColorHint::Gray, "Float32").unwrap();
        let out = project(&floats, &g, Method::Sample(Resampling::Bilinear), "b".into()).unwrap();
        assert_eq!((out.band_count(), out.value(0, 0, 0), out.value(0, 3, 1)), (1, None, Some(3.5)));
    }

    /// Projected for its values, a whole-number raster without no-data and a colour image keep
    /// their own bands, with NaN outside and where one band alone has no value, never a zero.
    #[test]
    fn projected_values_are_nan_outside_and_per_band() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4.0, pixel_width: 1.0, pixel_height: -1.0 };
        let crs = Crs::from_epsg(32613).unwrap();
        let g = Grid::snapped(crs, [-2.0, 0.0, 4.0, 4.0], (1.0, 1.0), (0.0, 0.0)).unwrap();
        let ints = Raster::new("i", 4, 4, vec![vec![3.0; 16]], gt, crs, None, ColorHint::Gray, "UInt16").unwrap();
        let out = project_values(&ints, &g, Method::Sample(Resampling::Nearest), "v".into()).unwrap();
        assert_eq!(out.band_count(), 1);
        assert!(out.bands[0].data[0].is_nan(), "outside is no value, not 0");
        assert_eq!(out.bands[0].data[2], 3.0);
        let mut red = vec![200.0; 16];
        red[0] = f32::NAN;
        let rgb =
            Raster::new("rgb", 4, 4, vec![red, vec![20.0; 16], vec![30.0; 16]], gt, crs, None, ColorHint::Rgb { alpha: false }, "Float32")
                .unwrap();
        let out = project_values(&rgb, &g, Method::Sample(Resampling::Nearest), "v".into()).unwrap();
        assert_eq!(out.band_count(), 3, "no alpha band is added");
        // Row 0, column 2 is the image's first pixel: no red there, green and blue kept.
        let at = 2;
        assert!(out.bands[0].data[at].is_nan());
        assert_eq!((out.bands[1].data[at], out.bands[2].data[at]), (20.0, 30.0));
        assert!((0..3).all(|b| out.bands[b].data[0].is_nan()));
    }

    #[test]
    fn projected_classes_keep_zero_distinct_from_outside_cells() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let mut r = Raster::new("c", 2, 2, vec![vec![0.0, 1.0, 1.0, 0.0]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        r.bands[0].classes = vec!["water".into(), "land".into()];
        let g = Grid::snapped(r.crs, [-1.0, 0.0, 2.0, 2.0], (1.0, 1.0), (0.0, 0.0)).unwrap();
        for method in [Method::Sample(Resampling::Nearest), Method::Mode] {
            let out = project(&r, &g, method, "p".into()).unwrap();
            assert_eq!(out.value(0, 0, 0), None, "outside must not become class zero");
            assert_eq!(out.value(0, 1, 0), Some(0.0));
            assert_eq!(out.bands[0].class_name(0.0), Some("water"));
            assert_eq!(out.bands[0].classes, r.bands[0].classes);
            for bytes in [rustgis_data::raster::geotiff::write(&out, 0).unwrap(), rustgis_data::raster::cogwrite::write(&out, 0).unwrap()] {
                let written = rustgis_data::raster::read_bytes("p.tif", &bytes).unwrap();
                assert_eq!(written.value(0, 0, 0), None);
                assert_eq!(written.value(0, 1, 0), Some(0.0));
                assert_eq!(written.bands[0].classes, r.bands[0].classes);
            }
        }
    }

    /// Grids with the same cell and origin line up wherever their areas are; a grid too large to
    /// hold is refused before anything is made.
    #[test]
    fn snapped_grids_line_up_and_are_bounded() {
        let crs = Crs::from_epsg(31983).unwrap();
        let a = Grid::snapped(crs, [5_123_456.7, 9_000_001.0, 5_200_000.0, 9_100_000.0], (100.0, 100.0), (0.0, 0.0)).unwrap();
        let b = Grid::snapped(crs, [5_150_050.0, 9_050_049.0, 5_300_000.0, 9_200_000.0], (100.0, 100.0), (0.0, 0.0)).unwrap();
        for g in [a, b] {
            assert_eq!((g.min_x % 100.0, g.max_y % 100.0), (0.0, 0.0));
        }
        assert!(a.min_x <= 5_123_456.7 && a.min_x + a.width as f64 * 100.0 >= 5_200_000.0);
        let e = Grid::snapped(crs, [0.0, 0.0, 1e6, 1e6], (0.01, 0.01), (0.0, 0.0)).unwrap_err();
        assert!(e.contains("larger cell size"), "{e}");
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&e), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
        for bad in [(0.0, 1.0), (-1.0, 1.0), (f64::NAN, 1.0), (1.0, f64::INFINITY)] {
            assert!(Grid::snapped(crs, [0.0, 0.0, 10.0, 10.0], bad, (0.0, 0.0)).is_err(), "{bad:?}");
        }
        assert!(Grid::snapped(crs, [10.0, 0.0, 0.0, 10.0], (1.0, 1.0), (0.0, 0.0)).is_err());
        // An origin so far away that the snapped corners overflow is refused, not a 1 × 1 grid.
        let far = Grid::snapped(crs, [-1e308, 0.0, 0.0, 10.0], (1e300, 1.0), (1e308, 0.0)).unwrap_err();
        assert!(far.contains("can't make a grid"), "{far}");
        assert!(Grid::snapped(crs, [0.0, 0.0, 10.0, 10.0], (1.0, 1.0), (f64::NAN, 0.0)).is_err());
    }

    /// Refusing either far edge must not narrow the requested area or the raster's output grid.
    #[test]
    fn a_refused_footprint_edge_is_not_a_partial_grid() {
        let crs = Crs::from_epsg(32617).unwrap();
        for (bounds, valid) in [([-180.0, -30.0, 18.0, 30.0], false), ([-84.0, 0.0, -78.0, 25.0], true)] {
            let [west, south, east, north] = bounds;
            // Small pixels at the centre are placeable, so the edge determines the refusal.
            let gt =
                GeoTransform { origin_x: west, origin_y: north, pixel_width: (east - west) / 32.0, pixel_height: (south - north) / 2.0 };
            let r = Raster::new("area", 32, 2, vec![vec![1.0; 64]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            let area = bounds_in(bounds, crs);
            let image = footprint_in(&r, crs);
            assert_eq!((area.is_ok(), image.is_ok()), (valid, valid), "bounds: {area:?}; footprint: {image:?}");
        }
    }

    /// The plain way to sample one band gives what the general one does, to the bit: at the image's
    /// edges, on the edges between pixels and beside empty cells, whole numbers and not.
    #[test]
    fn a_plain_band_samples_as_any() {
        let (w, h) = (9u32, 7u32);
        let values: Vec<f32> = (0..w * h).map(|i| if i % 7 == 3 { f32::NAN } else { (i * i) as f32 * 0.37 - 40.0 }).collect();
        for data_type in ["Float32", "Int16"] {
            let r = utm(w, h, values.clone(), data_type);
            for method in [Resampling::Nearest, Resampling::Bilinear] {
                let sampler = Sampler { grid: r.file_grid(), window: None, r: &r, method, alpha: None, round: data_type == "Int16" };
                let band = sampler.plain_band().unwrap();
                let places = |n: u32| {
                    let n = f64::from(n);
                    (0..=(n * 8.0) as u32)
                        .map(|i| f64::from(i) / 8.0)
                        .chain((0..=n as u32).map(|i| f64::from(i) - 1e-11))
                        .filter(move |p| (0.0..n).contains(p))
                };
                for (c, row) in places(w).flat_map(|c| places(h).map(move |row| (c, row))) {
                    let mut out = [0.0f32];
                    assert!(!sampler.sample(c, row, &mut out));
                    assert_eq!(sampler.plain(band, c, row).to_bits(), out[0].to_bits(), "{data_type} {method:?} at {c}, {row}");
                }
            }
            assert!(
                Sampler { grid: r.file_grid(), window: None, r: &r, method: Resampling::Cubic, alpha: None, round: false }
                    .plain_band()
                    .is_none()
            );
        }
    }

    /// Each placed cell is within the tolerance of exact, on maps that hold a pole, cross the
    /// antimeridian or run past a projection's edge, and a cell has a place exactly where the
    /// projection gives one.
    #[test]
    fn row_positions_stay_within_the_tolerance() {
        let sinusoidal = Crs::parse("+proj=sinu +lon_0=0 +R=6371007.181 +units=m +no_defs").unwrap();
        let epsg = |c| Crs::from_epsg(c).unwrap();
        // A source's pixel in its units, and a map: its system, west, north, cell, columns and rows.
        let maps = [
            (Crs::LonLat, 0.25, epsg(3031), -9e6, 9e6, 20_011.3, 900, 900),
            (Crs::LonLat, 0.01, epsg(3413), -1.2e5, 1.1e5, 517.7, 450, 430),
            (Crs::LonLat, 0.1, epsg(3413), -9e6, 9e6, 40_003.0, 450, 450),
            (Crs::LonLat, 0.1, epsg(3035), -2e6, 8e6, 15_000.0, 900, 700),
            (Crs::LonLat, 0.1, sinusoidal, -2.2e7, 1.1e7, 50_000.0, 880, 440),
            (sinusoidal, 463.3, Crs::LonLat, -10.0, 90.0, 0.05, 900, 1800),
            (sinusoidal, 5000.0, epsg(3857), -2.1e7, 2.1e7, 50_000.0, 840, 840),
            (epsg(3857), 1000.0, epsg(3031), -4e6, 4e6, 9_000.0, 900, 900),
            (epsg(32632), 60.0, Crs::LonLat, 3.0, 60.0, 0.013, 900, 900),
            (epsg(3413), 1000.0, Crs::LonLat, -200.0, 95.0, 0.4, 1000, 200),
            (epsg(2154), 100.0, epsg(3857), -2e6, 8e6, 3_000.0, 900, 900),
        ];
        for (from, pixel, to, west, north, cell, columns, rows) in maps {
            let re = Reproject::new(from, to).unwrap();
            let source = |x: f64, y: f64| {
                let (px, py) = re.back(x, y)?;
                (px.is_finite() && py.is_finite()).then_some((px / pixel, -py / pixel))
            };
            let calls = std::sync::atomic::AtomicUsize::new(0);
            let counted = |x: f64, y: f64| {
                calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                source(x, y)
            };
            let x_at = |i: usize| west + (i as f64 + 0.5) * cell;
            let (mut out, mut worst, mut placed) = (vec![None; columns], 0.0f64, 0);
            for row in 0..rows {
                let y = north - (row as f64 + 0.5) * cell;
                out.fill(None);
                row_positions(&x_at, y, &counted, &mut out);
                for (i, got) in out.iter().enumerate() {
                    let want = source(x_at(i), y);
                    assert_eq!(got.is_some(), want.is_some(), "{} to {}: cell {i}, {row}", from.label(), to.label());
                    if let (Some(got), Some(want)) = (got, want) {
                        placed += 1;
                        worst = worst.max((got.0 - want.0).abs()).max((got.1 - want.1).abs());
                    }
                }
            }
            let share = calls.into_inner() as f64 / (columns * rows) as f64;
            println!("{} to {}: worst {worst:.7} pixels over {placed} cells, {share:.3} exact transforms a cell", from.label(), to.label());
            assert!(placed > 0 && worst <= TOLERANCE, "{} to {}: {worst} pixels", from.label(), to.label());
        }
    }

    /// A MODIS tile on a UTM grid: the cells take the pixels they do by the exact transformation, from
    /// few exact transforms. Straight stretches within an eighth of a pixel gave 2.7 % of them the
    /// pixel beside.
    #[test]
    fn a_utm_grid_takes_the_exact_pixels() {
        let sinusoidal = Crs::parse("+proj=sinu +lon_0=0 +R=6371007.181 +units=m +no_defs").unwrap();
        let re = Reproject::new(sinusoidal, Crs::from_epsg(32721).unwrap()).unwrap();
        // Tile h12v09, from the equator to 10° S: 4800 × 4800 pixels.
        let (west, pixel) = (-6_671_703.118, 231.656_358_264);
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let source = |x: f64, y: f64| {
            calls.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let (px, py) = re.back(x, y)?;
            Some(((px - west) / pixel, -py / pixel))
        };
        let x_at = |i: usize| 65_000.0 + (i as f64 + 0.5) * 231.0;
        let (mut out, mut asked, mut cells) = (vec![None; 4_800], 0, 0usize);
        let (mut beside, mut worst) = (0usize, 0.0f64);
        for row in 0..60 {
            let y = 10_000_000.0 - (f64::from(row) * 79.0 + 0.5) * 231.0;
            let before = calls.load(std::sync::atomic::Ordering::Relaxed);
            row_positions(&x_at, y, &source, &mut out);
            asked += calls.load(std::sync::atomic::Ordering::Relaxed) - before;
            for (i, got) in out.iter().enumerate() {
                let (got, want) = (got.unwrap(), source(x_at(i), y).unwrap());
                cells += 1;
                worst = worst.max((got.0 - want.0).abs()).max((got.1 - want.1).abs());
                beside += usize::from(got.0.floor() != want.0.floor() || got.1.floor() != want.1.floor());
            }
        }
        // Numbers of their own, so that a larger `TOLERANCE` doesn't carry the test along.
        assert!(worst <= 0.0005, "{worst} pixels");
        assert!(beside * 10_000 <= cells, "{beside} of {cells} cells take the pixel beside theirs");
        assert!(asked * 20 <= cells, "{asked} exact transforms for {cells} cells");
    }

    /// Rows made on several threads are those made on one, bit for bit, for every method: each
    /// cell is made from the source alone, and an aggregating thread that skips rows places the
    /// top corners it didn't keep (#1252).
    #[test]
    fn project_on_several_threads_is_project_on_one() {
        // 300 × 200 pixels of 0.001° near Teresina, colour with alpha, some see-through.
        let (w, h) = (300u32, 200u32);
        let n = (w * h) as usize;
        let band = |k: usize| (0..n).map(|i| ((i * (7 + k) + i / 300 * 13) % 256) as f32).collect::<Vec<f32>>();
        let alpha = (0..n).map(|i| if i % 17 == 0 { 0.0 } else { 255.0 }).collect();
        let gt = GeoTransform { origin_x: -42.82, origin_y: -5.08, pixel_width: 0.001, pixel_height: -0.001 };
        let colour =
            Raster::new("t", w, h, vec![band(0), band(1), band(2), alpha], gt, Crs::LonLat, None, ColorHint::Rgb { alpha: true }, "UInt8")
                .unwrap();
        let data = Raster::new("d", w, h, vec![band(3)], gt, Crs::LonLat, Some(0.0), ColorHint::Gray, "Float32").unwrap();
        let utm23s = Crs::from_epsg(31983).unwrap();
        let bits = |r: &Raster| r.bands.iter().map(|b| b.data.iter().map(|v| v.to_bits()).collect::<Vec<_>>()).collect::<Vec<_>>();
        for r in [&colour, &data] {
            let (bounds, cell) = footprint_in(r, utm23s).unwrap();
            // Finer and coarser than the source, so aggregating cells take one pixel or many.
            for scale in [0.7, 2.5] {
                let g = Grid::snapped(utm23s, bounds, (cell * scale, cell * scale), (0.0, 0.0)).unwrap();
                for method in [
                    Method::Sample(Resampling::Nearest),
                    Method::Sample(Resampling::Bilinear),
                    Method::Sample(Resampling::Cubic),
                    Method::Average,
                    Method::Mode,
                ] {
                    let one = project_on(Some(1), r, &g, method, "p".into()).unwrap();
                    let many = project_on(Some(4), r, &g, method, "p".into()).unwrap();
                    assert_eq!(bits(&one), bits(&many), "{} {method:?} at {scale}", r.name);
                }
            }
        }
    }

    /// A raster projected to another system and back keeps its values in place, within a cell.
    #[test]
    fn a_projection_and_back_keeps_values_in_place() {
        // 40 × 40 pixels of 0.001° near Teresina, value = column + 100 · row.
        let gt = GeoTransform { origin_x: -42.82, origin_y: -5.08, pixel_width: 0.001, pixel_height: -0.001 };
        let v: Vec<f32> = (0..1600).map(|i| (i % 40 + 100 * (i / 40)) as f32).collect();
        let r = Raster::new("t", 40, 40, vec![v], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let utm23s = Crs::from_epsg(31983).unwrap();
        let (bounds, cell) = footprint_in(&r, utm23s).unwrap();
        assert!((cell - 110.0).abs() < 2.0, "{cell}");
        let g = Grid::snapped(utm23s, bounds, (cell, cell), (0.0, 0.0)).unwrap();
        let there = project(&r, &g, Method::Sample(Resampling::Nearest), "p".into()).unwrap();
        let back = project(&there, &Grid::of(&r), Method::Sample(Resampling::Nearest), "b".into()).unwrap();
        let (mut same, mut near) = (0, 0);
        for (a, b) in values(&r).iter().zip(values(&back)) {
            let (Some(a), Some(b)) = (a, b) else { continue };
            // Within a pixel each way: a column of 1, a row of 100.
            let (dc, dr) = ((a % 100.0 - b % 100.0).abs(), ((a / 100.0).floor() - (b / 100.0).floor()).abs());
            same += usize::from(a == &b);
            near += usize::from(dc <= 1.0 && dr <= 1.0);
        }
        assert_eq!(near, 1600, "every pixel within a pixel of its place");
        assert!(same > 1000, "{same} of 1600 in the very same pixel");
        // A longitude/latitude box placed in the projection covers its corners.
        let b = bounds_in([-42.82, -5.12, -42.78, -5.08], utm23s).unwrap();
        assert!((b[0] - bounds[0]).abs() < 1.0 && (b[3] - bounds[3]).abs() < 1.0, "{b:?} {bounds:?}");
    }

    /// Burned by cell centre: holes cut out, a later shape over an earlier one, a sliver between
    /// centres missed, a part that can't be placed reported, and a grid too large refused.
    #[test]
    fn rasterize_burns_by_cell_centre_with_holes_and_overlaps() {
        let ring = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
        };
        let g = Grid { crs: Crs::LonLat, min_x: 0.0, max_y: 10.0, cell_x: 1.0, cell_y: 1.0, width: 10, height: 10 };
        let shapes = [
            Shape { parts: vec![vec![ring(0.0, 0.0, 8.0, 8.0), ring(3.0, 3.0, 5.0, 5.0)]], value: 1.0 },
            Shape { parts: vec![vec![ring(5.0, 5.0, 7.0, 7.0)]], value: 2.0 },
            // Narrower than a cell, between two columns of centres.
            Shape { parts: vec![vec![ring(8.6, 0.0, 8.9, 10.0)]], value: 3.0 },
            // One part placed, one not.
            Shape { parts: vec![vec![ring(9.0, 9.0, 10.0, 10.0)], vec![vec![Coord::new(f64::NAN, 0.0); 4]]], value: 4.0 },
        ];
        let b = rasterize(&g, &shapes, -1.0).unwrap();
        let at = |x: f64, y: f64| b.data[(10.0 - y).floor() as usize * 10 + x.floor() as usize];
        assert_eq!((at(0.5, 0.5), at(7.5, 7.5), at(8.5, 8.5)), (1.0, 1.0, -1.0));
        assert_eq!((at(3.5, 3.5), at(4.5, 4.5)), (-1.0, -1.0), "the hole stays out");
        assert_eq!((at(5.5, 5.5), at(6.5, 6.5), at(4.5, 5.5)), (2.0, 2.0, 1.0), "the later shape wins where they overlap");
        assert!(!b.data.contains(&3.0) && (b.burned, b.missed) == (3, 1), "a sliver between cell centres is missed, and counted");
        assert_eq!((at(9.5, 9.5), b.unplaced.clone()), (4.0, vec![3]));
        // 64 cells less the hole's 4, and the corner.
        assert_eq!(b.cells, 64 - 4 + 1);
        let huge = Grid { width: max_samples(), height: 2, ..g };
        let error = rasterize(&huge, &shapes, -1.0).unwrap_err();
        assert!(error.contains("larger cell size"));
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&error), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
    }

    /// Two 1° squares on a 10 × 10 grid of 1° cells, valued `a` and `b`.
    fn two_squares(a: f32, b: f32) -> (Grid, [Shape; 2]) {
        let ring = |x0: f64, y0: f64, x1: f64, y1: f64| {
            vec![Coord::new(x0, y0), Coord::new(x1, y0), Coord::new(x1, y1), Coord::new(x0, y1), Coord::new(x0, y0)]
        };
        let g = Grid { crs: Crs::LonLat, min_x: 0.0, max_y: 10.0, cell_x: 1.0, cell_y: 1.0, width: 10, height: 10 };
        (
            g,
            [
                Shape { parts: vec![vec![ring(0.0, 0.0, 1.0, 1.0)]], value: a },
                Shape { parts: vec![vec![ring(5.0, 5.0, 6.0, 6.0)]], value: b },
            ],
        )
    }

    /// A shape valued as the no-data value is refused, a NaN one as NaN too: its cells couldn't be
    /// told from those under none, and `cells` would leave them out.
    #[test]
    fn rasterize_refuses_a_shape_valued_as_no_data() {
        let (g, shapes) = two_squares(1.0, -1.0);
        assert!(rasterize(&g, &shapes, -1.0).unwrap_err().contains("no-data value"));
        let (g, shapes) = two_squares(1.0, f32::NAN);
        assert!(rasterize(&g, &shapes, f32::NAN).unwrap_err().contains("no-data value"));
        // Any other value is burned and counted, under a NaN no-data value too.
        let (g, shapes) = two_squares(1.0, 2.0);
        assert_eq!((rasterize(&g, &shapes, -1.0).unwrap().cells, rasterize(&g, &shapes, f32::NAN).unwrap().cells), (2, 2));
    }

    /// A run under a control counts its shapes, and one cancelled stops with no band.
    #[test]
    fn rasterize_stops_when_cancelled_and_counts_its_shapes() {
        let (g, shapes) = two_squares(1.0, 2.0);
        let run = crate::control::Control::new();
        crate::run_under("Polygons to Raster", &run, || rasterize(&g, &shapes, -1.0)).unwrap();
        assert_eq!(run.progress(), Some((2, 2)));
        let run = crate::control::Control::new();
        run.cancel();
        let _installed = crate::control::install(Some(run));
        assert_eq!(rasterize(&g, &shapes, -1.0).unwrap_err(), crate::control::CANCELLED);
    }

    /// A global source of 8 × 2 pixels (45° across): column 7 holds 3, column 0 holds 1, the rest 100.
    fn globe(width_deg: f64) -> Raster {
        let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: width_deg / 8.0, pixel_height: -90.0 };
        let column = |c: usize| match c {
            0 => 1.0,
            7 => 3.0,
            _ => 100.0,
        };
        let v: Vec<f32> = (0..16).map(|i| column(i % 8)).collect();
        Raster::new("globe", 8, 2, vec![v], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
    }

    /// One output cell from `x0` to `x1` whose corners the `source` places on the 8 × 2 image.
    fn one_cell(r: &Raster, x0: f64, x1: f64, mode: bool, source: &Source) -> Option<f32> {
        let g = Grid { crs: Crs::LonLat, min_x: x0, max_y: 90.0, cell_x: x1 - x0, cell_y: 180.0, width: 1, height: 1 };
        let canvas = Canvas::of(r, false);
        let method = if mode { Method::Mode } else { Method::Average };
        let bands = aggregated(Some(1), r, &g, &canvas, mode, source, Area::whole(&g), None).unwrap();
        canvas.finish(r, &g, bands, method, "seam".into()).unwrap().value(0, 0, 0)
    }

    /// An output cell across ±180° of a source that spans the globe takes the pixels either side of
    /// the seam, not the far side of the globe its corners' columns (7 and 1) span.
    #[test]
    fn average_and_mode_across_the_antimeridian_take_the_pixels_on_both_sides() {
        let r = globe(360.0);
        // Output longitudes (0..360 east of Greenwich) folded into the source's -180..180, as an
        // output system centred on 180° gives them back.
        let folded = |x: f64, y: f64| Some((((x + 180.0).rem_euclid(360.0)) / 360.0 * 8.0, (90.0 - y) / 90.0));
        // 135°..225°: the centres of column 7 (3) and column 0 (1).
        assert_eq!(one_cell(&r, 135.0, 225.0, false, &folded), Some(2.0));
        // Of the two tied values, the one that reaches the top count first, the pixels taken in order.
        assert_eq!(one_cell(&r, 135.0, 225.0, true, &folded), Some(3.0));
        // A corner placed at column 8 (exactly 180°) rather than column 0 wraps the same way.
        let at_eight = |x: f64, y: f64| if x == 180.0 { Some((8.0, (90.0 - y) / 90.0)) } else { folded(x, y) };
        assert_eq!(one_cell(&r, 180.0, 270.0, false, &at_eight), Some(50.5));
        assert_eq!(one_cell(&r, 180.0, 270.0, false, &folded), Some(50.5));
        // No seam: columns 6 and 7 (180° is column 8, both corners in the image).
        assert_eq!(one_cell(&r, 90.0, 180.0, false, &at_eight), Some(51.5));
        // A source that doesn't span the globe has no seam to wrap: the quad keeps its columns.
        let part = globe(180.0);
        let none = |x: f64, y: f64| Some((if x < 180.0 { 7.0 } else { 1.0 }, (90.0 - y) / 90.0));
        assert_eq!(one_cell(&part, 135.0, 225.0, false, &none), Some(100.0));
    }

    /// A cell that is wide but not across the seam keeps the pixels between its corners: the whole
    /// globe in one cell (corners at columns 0 and 8), or three fifths of it.
    #[test]
    fn a_wide_cell_that_is_not_across_the_antimeridian_keeps_its_pixels() {
        let r = globe(360.0);
        let plain = |x: f64, y: f64| Some((((x + 180.0) / 360.0) * 8.0, (90.0 - y) / 90.0));
        // Every column: (1 + 6 × 100 + 3) / 8.
        assert_eq!(one_cell(&r, -180.0, 180.0, false, &plain), Some(75.5));
        // Columns 2.8 to 7.6: the centres of 3 to 7 are 100, 100, 100, 100 and 3.
        let wide = one_cell(&r, -54.0, 162.0, false, &plain).unwrap();
        assert!((wide - 80.6).abs() < 1e-4, "{wide}");
    }

    /// The same through `project`: a global image into UTM zone 60, whose grid runs on past 180°.
    #[test]
    fn project_averages_and_takes_the_mode_across_the_antimeridian() {
        // 720 × 360 pixels of 0.5°: 10 in the 60° either side of ±180°, 1000 elsewhere.
        let gt = GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 0.5, pixel_height: -0.5 };
        let v: Vec<f32> = (0..720 * 360).map(|i| if !(120..600).contains(&(i % 720)) { 10.0 } else { 1000.0 }).collect();
        let r = Raster::new("globe", 720, 360, vec![v], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        // Fiji, at 10°N: eastings of 700 to 900 km are 178.8°E to 180.7°E.
        let crs = Crs::from_epsg(32660).unwrap();
        let g = Grid::snapped(crs, [700_000.0, 1_050_000.0, 900_000.0, 1_150_000.0], (50_000.0, 50_000.0), (0.0, 0.0)).unwrap();
        for method in [Method::Average, Method::Mode] {
            let out = project(&r, &g, method, "fiji".into()).unwrap();
            assert!(values(&out).iter().all(|v| *v == Some(10.0)), "{method:?}: {:?}", values(&out));
        }
    }

    /// A source whose columns stop a pixel or less short of a whole turn (8 of 44° end at 172°)
    /// still wraps, one turn of longitude being a little more than the image's width. A cell
    /// across ±180° centred in the part of the globe the source doesn't cover (172°..180°) holds
    /// no pixel's centre (column 7's is at 150°, column 0's at -158°), so it is empty.
    #[test]
    fn a_cell_centred_where_the_source_has_no_columns_is_empty() {
        let r = globe(352.0);
        // Longitudes folded into -180..180, as the output system centred on 180° gives them.
        let folded = |x: f64, y: f64| Some((((x + 180.0).rem_euclid(360.0)) / 44.0, (90.0 - y) / 90.0));
        // 160°..190° has its centre (175°) in the uncovered 172°..180°: no data, not column 7 or 0.
        assert_eq!(one_cell(&r, 160.0, 190.0, false, &folded), None);
    }

    /// A cell that takes millions of pixels looks at Cancel as it goes: one cancelled at its second
    /// look (the row's was the first) comes back Cancelled, not computed. The check after the last row is the third.
    #[test]
    fn a_cell_of_millions_of_pixels_looks_at_cancel() {
        let n = 2100;
        let gt = GeoTransform { origin_x: 0.0, origin_y: f64::from(n), pixel_width: 1.0, pixel_height: -1.0 };
        let r =
            Raster::new("big", n, n, vec![vec![100.0; (n * n) as usize]], gt, Crs::Epsg(32613), None, ColorHint::Gray, "Float32").unwrap();
        let g = Grid { crs: r.crs, min_x: 0.0, max_y: f64::from(n), cell_x: f64::from(n), cell_y: f64::from(n), width: 1, height: 1 };
        let source = |x: f64, y: f64| Some((x, f64::from(n) - y));
        let run = crate::control::Control::cancelled_at_look(2);
        let _installed = crate::control::install(Some(run.clone()));
        let out = aggregated(Some(1), &r, &g, &Canvas::of(&r, false), false, &source, Area::whole(&g), None);
        assert_eq!(out.unwrap_err(), crate::control::CANCELLED);
        assert_eq!(run.looked(), 3);
    }

    /// A cell of several times the pixels between two looks looks within its rows: cancelled at the
    /// third look (the row's was the first), it comes back Cancelled rather than finished.
    #[test]
    fn a_cell_looks_at_cancel_again_after_its_traversal_starts() {
        let n = 3000;
        let gt = GeoTransform { origin_x: 0.0, origin_y: f64::from(n), pixel_width: 1.0, pixel_height: -1.0 };
        let r =
            Raster::new("big", n, n, vec![vec![100.0; (n * n) as usize]], gt, Crs::Epsg(32613), None, ColorHint::Gray, "Float32").unwrap();
        let g = Grid { crs: r.crs, min_x: 0.0, max_y: f64::from(n), cell_x: f64::from(n), cell_y: f64::from(n), width: 1, height: 1 };
        let source = |x: f64, y: f64| Some((x, f64::from(n) - y));
        let run = crate::control::Control::cancelled_at_look(3);
        let _installed = crate::control::install(Some(run.clone()));
        let out = aggregated(Some(1), &r, &g, &Canvas::of(&r, false), false, &source, Area::whole(&g), None);
        assert_eq!(out.unwrap_err(), crate::control::CANCELLED);
        assert_eq!(run.looked(), 4);
    }

    /// A cell of millions of pixels looks at Cancel while its mode is found too (the values are
    /// scanned to drop the see-through ones, then counted): cancelled at the fourth look (the row's
    /// was the first, the traversal's the second and third), it comes back Cancelled, not finished.
    #[test]
    fn a_cell_looks_at_cancel_while_its_mode_is_found() {
        let n = 3000;
        let gt = GeoTransform { origin_x: 0.0, origin_y: f64::from(n), pixel_width: 1.0, pixel_height: -1.0 };
        let r =
            Raster::new("big", n, n, vec![vec![100.0; (n * n) as usize]], gt, Crs::Epsg(32613), None, ColorHint::Gray, "Float32").unwrap();
        let g = Grid { crs: r.crs, min_x: 0.0, max_y: f64::from(n), cell_x: f64::from(n), cell_y: f64::from(n), width: 1, height: 1 };
        let source = |x: f64, y: f64| Some((x, f64::from(n) - y));
        let run = crate::control::Control::cancelled_at_look(4);
        let _installed = crate::control::install(Some(run.clone()));
        let out = aggregated(Some(1), &r, &g, &Canvas::of(&r, false), true, &source, Area::whole(&g), None);
        assert_eq!(out.unwrap_err(), crate::control::CANCELLED);
        assert_eq!(run.looked(), 5);
    }

    /// An eastward cell exactly half the globe wide across ±180° (corners at columns 7 and 3 of 8)
    /// takes the pixels either side of the seam (columns 7, 0, 1, 2), not the ones west of its start.
    #[test]
    fn a_cell_exactly_half_the_globe_wide_across_the_antimeridian_wraps() {
        let r = globe(360.0);
        let folded = |x: f64, y: f64| Some((((x + 180.0).rem_euclid(360.0)) / 360.0 * 8.0, (90.0 - y) / 90.0));
        // Columns 7, 0, 1, 2: (3 + 1 + 100 + 100) / 4.
        assert_eq!(one_cell(&r, 135.0, 315.0, false, &folded), Some(51.0));
    }

    /// A source short of a whole turn (8 columns of 40° end at 140°, one pixel short of 180°, so a turn is
    /// 9 columns) still takes the whole image for a westward cell from its east edge to -180° (corners at
    /// columns 8 and 0): the span is compared with the image's width, not the turn.
    #[test]
    fn a_westward_cell_over_the_whole_of_a_short_source_takes_every_pixel() {
        let r = globe(320.0);
        let plain = |x: f64, y: f64| Some(((x + 180.0) / 40.0, (90.0 - y) / 90.0));
        // Every column: (1 + 6 × 100 + 3) / 8.
        assert_eq!(one_cell(&r, 140.0, -180.0, false, &plain), Some(75.5));
        // An eastward cell from 140° to 180° has the same corner columns (8 and 0) but is across the seam, in
        // the part of the globe the source doesn't cover: no value, not every pixel.
        let folded = |x: f64, y: f64| Some((((x + 180.0).rem_euclid(360.0)) / 40.0, (90.0 - y) / 90.0));
        assert_eq!(one_cell(&r, 140.0, 180.0, false, &folded), None);
    }

    /// A westward cell exactly half the globe wide (min_x 135, cell_x -180) has the same corners as the
    /// eastward one, but takes the pixels west of its start (columns 3, 4, 5, 6), not the ones across the seam.
    #[test]
    fn a_westward_cell_exactly_half_the_globe_wide_keeps_its_own_pixels() {
        let r = globe(360.0);
        let folded = |x: f64, y: f64| Some((((x + 180.0).rem_euclid(360.0)) / 360.0 * 8.0, (90.0 - y) / 90.0));
        assert_eq!(one_cell(&r, 135.0, -45.0, false, &folded), Some(100.0));
    }

    /// An eastward cell from 180° to 360° (corners at columns 8 and 4: a drop of exactly half the image)
    /// takes columns 0 to 3, the same pixels as the folded cell from -180° to 0°; the corner at column 4
    /// ends the drop, so it moves a turn east. A cell whose column-4 corner starts the drop (to column 0)
    /// keeps it, and reads columns 4 to 7.
    #[test]
    fn a_half_turn_cell_starting_at_180_takes_the_columns_east_of_the_seam() {
        let r = globe(360.0);
        let folded = |x: f64, y: f64| Some((((x + 180.0).rem_euclid(360.0)) / 360.0 * 8.0, (90.0 - y) / 90.0));
        let at_eight = |x: f64, y: f64| if x == 180.0 { Some((8.0, (90.0 - y) / 90.0)) } else { folded(x, y) };
        // Columns 0 to 3: (1 + 100 + 100 + 100) / 4.
        assert_eq!(one_cell(&r, 180.0, 360.0, false, &at_eight), Some(75.25));
        assert_eq!(one_cell(&r, -180.0, 0.0, false, &folded), Some(75.25));
        // Columns 4 to 7, from 0° east to 180° (corners at 4 and 0, the seam crossed at the east end).
        assert_eq!(one_cell(&r, 0.0, 180.0, false, &folded), Some(75.75));
    }

    /// The same half-turn cell over a source whose first column starts at -191.25° (a quarter pixel
    /// short of the seam each side): the seam is at column 0.25, so the cell from 180° to 360° has corners
    /// at columns 8.25 and 4.25, and still takes columns 0 to 3, not 4 to 7.
    #[test]
    fn a_half_turn_cell_over_a_shifted_origin_takes_the_columns_east_of_the_seam() {
        let mut r = globe(360.0);
        r.transform.origin_x = -191.25;
        let folded = |x: f64, y: f64| Some((((x + 191.25).rem_euclid(360.0)) / 45.0, (90.0 - y) / 90.0));
        // 180° is kept at the east end of the image (column 8.25); 360° folds to 0° (column 4.25).
        let at_eight = |x: f64, y: f64| if x == 180.0 { Some((8.25, (90.0 - y) / 90.0)) } else { folded(x, y) };
        // Columns 0 to 3: (1 + 100 + 100 + 100) / 4.
        assert_eq!(one_cell(&r, 180.0, 360.0, false, &at_eight), Some(75.25));
    }

    /// Each thread of a Mode run holds its largest cell's pixels: more of them, fewer threads (#2008).
    #[test]
    fn mode_threads_follow_the_largest_cell() {
        let all = rustgis_data::threads::max();
        assert_eq!(mode_threads(4, 1, 0), all, "small cells keep every thread");
        let cell = rustgis_data::memory::thread_scratch() / (4 * mode_samples_per_pixel(3));
        assert_eq!(mode_threads(cell / 2 + 9, 3, 0), 2.min(all), "one beside the first");
        assert_eq!(mode_threads(cell * 4, 3, 0), 1, "one thread always runs");
        assert_eq!(mode_threads(usize::MAX, usize::MAX, usize::MAX), 1);
    }

    #[test]
    fn mode_max_covered_pixels_does_not_undercount_decimal_grids_or_half_integer_edges() {
        let src_t = GeoTransform { origin_x: 0.0, origin_y: 0.0, pixel_width: 0.1, pixel_height: -0.1 };
        let utm = Crs::Epsg(32628);
        // Decimal grid where right edge rounds past a pixel centre (21.5): spans 3 columns × 2 rows = 6 pixels.
        let dst_two = Grid { crs: utm, min_x: 1.950_000_000_000_000_2, max_y: 0.0, cell_x: 0.2, cell_y: 0.2, width: 1, height: 1 };
        assert!(mode_max_covered_pixels(100, 100, src_t, utm, &dst_two).unwrap() >= 6);
        // `0.3 / 0.1 == 2.9999999999999996` in f64: a cell aligned to half-integers spans 4 × 4 = 16 centres
        // (`1.05 / 0.1 == 10.5`, `(1.05 + 0.3) / 0.1 == 13.5`).
        let dst_three = Grid { crs: utm, min_x: 1.05, max_y: -1.05, cell_x: 0.3, cell_y: 0.3, width: 1, height: 1 };
        assert!(mode_max_covered_pixels(100, 100, src_t, utm, &dst_three).unwrap() >= 16);
    }

    #[test]
    fn requested_output_size_matches_warped_grid() {
        use crate::georef::{Gcp, Kind, fit};
        let gt = GeoTransform { origin_x: 0.0, origin_y: 20.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r =
            Raster::new("scan", 40, 20, vec![vec![0.0; 800]; 3], gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
        let (sin, cos) = 0.3_f64.sin_cos();
        let pts: Vec<Gcp> = [(0.0, 0.0), (40.0, 0.0), (0.0, 20.0), (40.0, 20.0)]
            .into_iter()
            .map(|(c, row)| Gcp {
                col: c,
                row,
                x: 500_000.0 + 10.0 * (c * cos - row * sin),
                y: 4_000_000.0 - 10.0 * (c * sin + row * cos),
                on: true,
            })
            .collect();
        let affine = fit(Kind::Affine, &pts).unwrap();
        let utm13 = Crs::from_epsg(32613).unwrap();
        let same_crs = Options { crs: utm13, points_crs: utm13, resampling: Resampling::Nearest, cell: Some(5.0), name: "o".into() };
        let out = warp(&r, &affine, &same_crs).unwrap();
        assert_eq!(requested_output_size(40, 20, &affine, &same_crs), Some((u64::from(out.width), u64::from(out.height))));

        let reprojected =
            Options { crs: Crs::LonLat, points_crs: utm13, resampling: Resampling::Nearest, cell: Some(0.0005), name: "o".into() };
        let out_ll = warp(&r, &affine, &reprojected).unwrap();
        assert_eq!(requested_output_size(40, 20, &affine, &reprojected), Some((u64::from(out_ll.width), u64::from(out_ll.height))));
    }

    #[test]
    fn requested_output_size_handles_none_invalid_and_huge_grids() {
        use crate::georef::{Gcp, Kind, fit};
        let pts = vec![
            Gcp { col: 0.0, row: 0.0, x: 500_000.0, y: 4_000_000.0, on: true },
            Gcp { col: 40.0, row: 0.0, x: 500_400.0, y: 4_000_000.0, on: true },
            Gcp { col: 0.0, row: 20.0, x: 500_000.0, y: 3_999_800.0, on: true },
            Gcp { col: 40.0, row: 20.0, x: 500_400.0, y: 3_999_800.0, on: true },
        ];
        let affine = fit(Kind::Affine, &pts).unwrap();
        let utm13 = Crs::from_epsg(32613).unwrap();
        let opts = |cell| Options { crs: utm13, points_crs: utm13, resampling: Resampling::Nearest, cell, name: "o".into() };
        assert_eq!(requested_output_size(40, 20, &affine, &opts(None)), None);
        assert_eq!(requested_output_size(40, 20, &affine, &opts(Some(0.0))), None);
        assert_eq!(requested_output_size(40, 20, &affine, &opts(Some(-1.0))), None);
        assert_eq!(requested_output_size(0, 20, &affine, &opts(Some(1.0))), None);
        assert_eq!(requested_output_size(40, 20, &affine, &opts(Some(1e-300))), Some((u64::MAX, u64::MAX)));
    }

    #[test]
    fn output_band_count_accounts_for_added_alpha() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let rgb = Raster::new("rgb", 2, 2, vec![vec![0.0; 4]; 3], gt, Crs::LonLat, None, ColorHint::Rgb { alpha: false }, "UInt8").unwrap();
        let rgba =
            Raster::new("rgba", 2, 2, vec![vec![0.0; 4]; 4], gt, Crs::LonLat, None, ColorHint::Rgb { alpha: true }, "UInt8").unwrap();
        let gray = Raster::new("g", 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        let flt = Raster::new("f", 2, 2, vec![vec![0.0; 4]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        assert_eq!(output_band_count(&rgb), 4);
        assert_eq!(output_band_count(&rgba), 4);
        assert_eq!(output_band_count(&gray), 2);
        assert_eq!(output_band_count(&flt), 1);
    }

    #[test]
    fn block_aggregates_refuse_a_source_window_missing_a_pixel() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let part = Raster::new("part", 1, 1, vec![vec![20.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let grid = Grid::snapped(Crs::LonLat, [0.0, -1.0, 2.0, 1.0], (2.0, 2.0), (0.0, 1.0)).unwrap();
        for method in [Method::Average, Method::Mode] {
            let job = BlockProjection::new(&part, gt, (2, 1), &grid, method).unwrap();
            let err = job.tile([0, 0, 1, 1], Some((&part, (0, 0))), 2).unwrap_err();
            assert!(err.contains("source window"), "{err}");
        }
    }

    #[test]
    fn block_samples_refuse_a_source_window_missing_a_pixel() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 1.0, pixel_height: -1.0 };
        let part = Raster::new("part", 1, 1, vec![vec![20.0]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let grid = Grid::snapped(Crs::LonLat, [0.25, 0.0, 2.25, 1.0], (1.0, 1.0), (0.25, 1.0)).unwrap();
        for method in [Resampling::Nearest, Resampling::Bilinear, Resampling::Cubic] {
            // Nearest misses the centre pixel. The interpolators have the centre but miss a neighbour.
            let x = u32::from(method == Resampling::Nearest);
            let job = BlockProjection::new(&part, gt, (2, 1), &grid, Method::Sample(method)).unwrap();
            let err = job.tile([x, 0, 1, 1], Some((&part, (0, 0))), 2).unwrap_err();
            assert!(err.contains("source window"), "{method:?}: {err}");
        }
    }

    #[test]
    fn project_raster_blocks_plan_a_billion_cells() {
        let bounds = [0.0, 0.0, 29_001.0, 35_841.0];
        let spec = (Crs::LonLat, bounds, (1.0, 1.0), (0.0, 0.0));
        let refused = Grid::snapped(spec.0, spec.1, spec.2, spec.3).err().unwrap();
        assert!(refused.contains("memory-budget-exceeded"), "{refused}");
        let streamed = Grid::snapped_for_stream(spec.0, spec.1, spec.2, spec.3).unwrap();
        assert_eq!((streamed.width, streamed.height), (29_001, 35_841));
    }
}
