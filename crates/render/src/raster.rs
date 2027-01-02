//! Drawing raster layers.
//!
//! Each screen pixel is traced back to the raster's grid: Web Mercator → the raster's own
//! coordinate system → pixel position. The full transformation runs on a coarse grid of screen
//! points and is interpolated in between, which is exact for Web Mercator and lon/lat rasters
//! and well under a pixel off for projected ones. Values are then sampled (nearest or bilinear),
//! optionally re-stretched from the pixels in view (DRA), and coloured.

use rustgis_data::raster::{BandStats, ColorHint, Raster, Reprojection};
use rustgis_geom::{Coord, Extent, extent_to_merc, lonlat_to_merc};
use rustgis_map::Globe;
use rustgis_map::generalize::{block_step, box_passes, box_radii, generalise_sigma};
use rustgis_map::projection::Flat;
use rustgis_map::raster::{
    Colorizer, Flats, GENERALIZE_MAX, RasterMask, RasterRenderer, RasterStyle, Resampling, Rock, hillshade, relief_hillshade, slope,
};
use tiny_skia::{FilterQuality, Pixmap, PixmapPaint, Transform};

use crate::View;
use crate::terrain::Water;

mod hachures;
pub(crate) use hachures::{MAX_SEEDS, hachures};

thread_local! {
    /// Only the map's screen render entry points give their tiles eviction priority.
    static SCREEN_TILES: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The whole frame's flat view while one band of a tilted view (or patch of a globe drape) is
    /// drawn, so every band shares one scale for adjusted Z scaling (#4000).
    static SCALE_VIEW: std::cell::Cell<Option<View>> = const { std::cell::Cell::new(None) };
}

/// While held, [`SCALE_VIEW`] holds `view` (flat, `pitch = 0.0`) so bands of a tilted view or
/// patches of a globe drape compute one adjusted Z factor across the whole frame (#4000).
pub(crate) struct ScaleView(Option<View>);

impl ScaleView {
    /// How many of `view`'s points a point of the whole frame spans on the ground: 1 for a frame
    /// drawn whole.
    pub(crate) fn stretch(view: &View) -> f64 {
        let whole = SCALE_VIEW.with(std::cell::Cell::get).unwrap_or(*view);
        if view.camera.res > 0.0 { whole.camera.res / view.camera.res } else { 1.0 }
    }

    pub(crate) fn set(view: &View) -> Self {
        let flat = View { camera: rustgis_map::Camera { pitch: 0.0, ..view.camera }, ..*view };
        Self(SCALE_VIEW.with(|s| s.replace(Some(flat))))
    }
}

impl Drop for ScaleView {
    fn drop(&mut self) {
        let _ = SCALE_VIEW.try_with(|s| s.set(self.0));
    }
}

pub(crate) fn with_screen_tiles<T>(screen: bool, draw: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            let _ = SCREEN_TILES.try_with(|flag| flag.set(self.0));
        }
    }
    let _restore = Restore(SCREEN_TILES.replace(screen));
    draw()
}

/// Screen pixels between exactly transformed points.
const STEP: usize = 8;

/// The raster pixel position under a work pixel (`k` device pixels), or `None` off the
/// projection.
/// Where a raster is drawn: on the globe, or on the flat map in a projection (with its code).
#[derive(Clone, Copy)]
pub(crate) enum Place<'a> {
    Globe(&'a Globe),
    Flat(&'a Flat, &'a str),
}

fn source(r: &Raster, view: &View, place: Place, direct: Option<&Reprojection>, k: f64, dx: f64, dy: f64) -> Option<(f64, f64)> {
    let ppp = view.pixels_per_point / k;
    let (sx, sy) = (dx / ppp, dy / ppp);
    let n = match place {
        Place::Globe(g) => r.transformer().from_lonlat(g.inverse(sx, sy)?)?,
        Place::Flat(Flat::Mercator, _) => r.transformer().from_merc(view.camera.to_map(sx, sy, view.width, view.height))?,
        Place::Flat(flat, key) => {
            let m = view.camera.to_map(sx, sy, view.width, view.height);
            let map = flat.direct_system();
            // A raster already in the map's coordinate system needs no reprojection.
            if map == Some(r.crs) || key.strip_prefix("EPSG:").and_then(|c| c.parse::<u16>().ok()) == Some(r.crs.epsg()) {
                m
            } else {
                // Through longitude/latitude, where the map shows the place; on a map in a
                // coordinate system, then by the direct operation between the two (the datum
                // transformation PROJ picks for the pair), as a held layer's features are drawn.
                let via = r.transformer().from_lonlat(flat.inverse(m)?)?;
                direct.map_or(via, |to| to.point_near(m, via))
            }
        }
    };
    let (c, row) = r.transform.to_pixel(n);
    (c.is_finite() && row.is_finite()).then_some((c, row))
}

/// The direct operation from the map's system to the raster's, on a flat map in a coordinate
/// system ([`Flat::direct_system`]) other than the raster's: each map place is looked up in the
/// raster by it where it lands near the place through WGS 84 ([`Reprojection::point_near`]), as a
/// held layer's features are drawn. Built once a draw, on the drawing's own thread (which says the
/// grids it uses, and fetches the operation again for grids that arrive), and shared by the
/// threads that sample it; `None` elsewhere, or for a pair with no operation between them, which
/// is sampled through WGS 84 as before.
fn direct_of(r: &Raster, place: Place) -> Option<Reprojection> {
    let Place::Flat(flat, _) = place else { return None };
    let map = flat.direct_system().filter(|m| *m != r.crs)?;
    map.to(r.crs).ok()
}

/// A whole geographic turn has exactly this many columns ([`Raster::full_turn_width`], which the
/// profiles' bilinear reads share).
pub(crate) fn full_turn_width(r: &Raster) -> Option<i64> {
    r.full_turn_width()
}

/// The value of `band` at a pixel, unless it is no data, masked or outside the grid.
fn value(r: &Raster, mask: &RasterMask, band: usize, col: i64, row: i64, wrap_width: Option<i64>) -> Option<f32> {
    let col = wrap_width.map_or(col, |w| if col < 0 || col >= w { col.rem_euclid(w) } else { col });
    r.value(band, col, row).filter(|v| !mask.hides(*v))
}

fn sample(r: &Raster, mask: &RasterMask, band: usize, c: f64, row: f64, resampling: Resampling, wrap_width: Option<i64>) -> f32 {
    let nearest = || value(r, mask, band, c.floor() as i64, row.floor() as i64, wrap_width).unwrap_or(f32::NAN);
    if resampling == Resampling::Nearest {
        return nearest();
    }
    // Bilinear between the four pixel centres around the point.
    let (x, y) = (c - 0.5, row - 0.5);
    let (i, j) = (x.floor(), y.floor());
    let (fx, fy) = ((x - i) as f32, (y - j) as f32);
    let (i, j) = (i as i64, j as i64);
    let v = |i, j| value(r, mask, band, i, j, wrap_width);
    match (v(i, j), v(i + 1, j), v(i, j + 1), v(i + 1, j + 1)) {
        (Some(a), Some(b), Some(cc), Some(d)) => {
            let top = a + (b - a) * fx;
            let bottom = cc + (d - cc) * fx;
            top + (bottom - top) * fy
        }
        _ => nearest(),
    }
}

fn place_is_flat(p: &Place) -> bool {
    matches!(p, Place::Flat(..))
}

/// The grids a Shaded Relief layer is lit with, worked out off the frame, one value per cell: the
/// light its cast shadows leave (see [`rustgis_map::raster::RasterLayer::cast_shadows`]) and the
/// share of the sky it sees ([`rustgis_map::raster::RasterLayer::sky_view`]); and the terrain's
/// water (#1915), whose cells are drawn at their level with the even light of flat ground.
#[derive(Clone, Copy, Default)]
pub(crate) struct Lights<'a> {
    pub shadow: Option<&'a [u8]>,
    pub sky: Option<&'a [u8]>,
    /// Its texture shading, as a light grid ([`rustgis_map::raster::RasterLayer::texture_light`]).
    pub texture: Option<&'a [u8]>,
    pub water: Option<&'a Water>,
    /// How the light turns on each cell toward the major landforms (#3149, see
    /// [`rustgis_map::adapt::byte_turn`]).
    pub turns: Option<&'a [u8]>,
    /// Precomputed ground size (metres) of one logical pixel for the parent raster and view,
    /// shared across read windows, export bands and preview tiles (#4000).
    pub z_pixel_m: Option<f64>,
}

/// Draws a raster layer onto `pm` at `opacity`. `stats` are the renderer bands' statistics
/// without the masked pixels, when the style has a mask. `light` is what it is lit with, for
/// Shaded Relief with shadows or sky.
pub(crate) fn draw(
    pm: &mut Pixmap,
    r: &Raster,
    style: &RasterStyle,
    stats: Option<&[BandStats]>,
    view: &View,
    opacity: f32,
    full_res: bool,
    place: Place,
    light: Lights,
) {
    let threads = threads_for(pm.width() as usize * pm.height() as usize);
    draw_with(pm, r, style, stats, view, opacity, full_res, place, threads, light);
}

/// One output band, in the whole output's coordinates. Statistics passes retain only
/// their accumulators; the sampled values belong to this band alone.
struct OutputBand<'a> {
    rows: (usize, usize),
    origin: Option<(usize, usize)>,
    samples: Option<&'a std::cell::RefCell<ViewStats>>,
}

/// Two bounded passes over the sampled view: range and sums, then histogram. Sums
/// follow screen order, as `BandStats::from_values` does for a whole draw.
#[derive(Default)]
struct ViewStats {
    bands: Vec<BandStats>,
    sums: Vec<(f64, f64)>,
    histogram: bool,
}

impl ViewStats {
    fn add(&mut self, values: &[f32], nb: usize) {
        if self.bands.is_empty() {
            self.bands =
                vec![BandStats { min: f64::INFINITY, max: f64::NEG_INFINITY, categories: Some(Vec::new()), ..BandStats::default() }; nb];
            self.sums = vec![(0.0, 0.0); nb];
        }
        for row in values.chunks_exact(nb) {
            for ((s, sum), &v) in self.bands.iter_mut().zip(&mut self.sums).zip(row) {
                if !v.is_finite() {
                    // Counted once, in the first pass, as `BandStats::from_values` counts it.
                    s.no_value += usize::from(!self.histogram);
                    continue;
                }
                let x = f64::from(v);
                if self.histogram {
                    let span = s.max - s.min;
                    let last = rustgis_data::raster::HISTOGRAM_BINS - 1;
                    let k = last as f64 / if span > 0.0 { span } else { 1.0 };
                    let bin = rustgis_data::raster::round_positive((x - s.min) * k) as usize;
                    if let Some(n) = s.histogram.get_mut(bin.min(last)) {
                        *n += 1;
                    }
                } else {
                    s.count += 1;
                    if x < s.min {
                        s.min = x;
                    }
                    if x > s.max {
                        s.max = x;
                    }
                    sum.0 += x;
                    sum.1 += x * x;
                    if !rustgis_data::raster::is_whole(x) {
                        s.categories = None;
                    }
                    if let Some(c) = &mut s.categories {
                        let category = x as i64 as f64;
                        if let Err(i) = c.binary_search_by(|v| v.total_cmp(&category)) {
                            c.insert(i, category);
                        }
                        if c.len() > 256 {
                            s.categories = None;
                        }
                    }
                }
            }
        }
    }

    #[cfg(any(test, not(target_arch = "wasm32")))]
    fn histogram(&mut self) {
        for (s, sum) in self.bands.iter_mut().zip(&self.sums) {
            if s.count == 0 {
                *s = BandStats { no_value: s.no_value, ..BandStats::default() };
                continue;
            }
            s.mean = sum.0 / s.count as f64;
            s.std_dev = (sum.1 / s.count as f64 - s.mean * s.mean).max(0.0).sqrt();
            s.histogram = vec![0; rustgis_data::raster::HISTOGRAM_BINS];
            if let Some(c) = &mut s.categories {
                c.sort_by(f64::total_cmp);
            }
        }
        self.histogram = true;
    }
}

/// Completes each native export band before asking for the next one's tiles. A
/// clipped band that exceeds the window budget is split, never read from a coarser level.
/// One tile read or one band's sampling can run between cancellation checks.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn export_in_place(
    pm: &mut Pixmap,
    address: &str,
    r: &Raster,
    style: &RasterStyle,
    stats: Option<&[BandStats]>,
    view: &View,
    opacity: f32,
    place: Place,
    light: Lights,
) -> Result<bool, String> {
    let direct = direct_of(r, place);
    let origin = screen_bounds(r, view, place, direct.as_ref()).map(|((ax, ay), (bx, by))| {
        if style.rotation.rem_euclid(360.0).abs() > 1e-6 && place_is_flat(&place) {
            return (0, 0);
        }
        let pixel =
            |v: f64, max: u32| if v.is_finite() { (v * view.pixels_per_point).floor().clamp(0.0, f64::from(max)) as usize } else { 0 };
        (pixel(ax.min(bx), pm.width()), pixel(ay.min(by), pm.height()))
    });
    export_bands(pm, style, stats, rustgis_data::raster::IN_PLACE_WAIT, |pm, style, stats, band| {
        let band = OutputBand { origin, ..*band };
        draw_in_place_region(pm, address, r, style, stats, view, opacity, true, place, light, Some(&band))
    })
}

#[cfg(not(target_arch = "wasm32"))]
fn export_bands(
    pm: &mut Pixmap,
    style: &RasterStyle,
    stats: Option<&[BandStats]>,
    wait_budget: web_time::Duration,
    mut draw: impl FnMut(&mut Pixmap, &RasterStyle, Option<&[BandStats]>, &OutputBand<'_>) -> Result<bool, String>,
) -> Result<bool, String> {
    let samples = std::cell::RefCell::new(ViewStats::default());
    let mut fixed = style.clone();
    fixed.dra = false;
    let passes = if style.dra { 3 } else { 1 };
    let height = pm.height() as usize;
    rustgis_data::progress::begin(height * passes);
    for pass in 0..passes {
        let collect = style.dra && pass < 2;
        let final_stats = (style.dra && !collect).then(|| samples.borrow());
        let stats = final_stats.as_ref().map_or(stats, |s| Some(s.bands.as_slice()));
        let mut first = 0;
        while first < height {
            let mut end = (first + 128).min(height);
            let mut idle = 0;
            let mut wait_left = wait_budget;
            loop {
                rustgis_data::progress::check().map_err(|e| e.to_string())?;
                if crate::cancel::requested() {
                    return Err(rustgis_data::DataError::Cancelled.to_string());
                }
                let band = OutputBand { rows: (first, end), origin: None, samples: collect.then_some(&samples) };
                let generation = rustgis_tiles::cache::generation();
                match draw(pm, &fixed, stats, &band) {
                    Ok(false) => break,
                    Err(e) if (e == TOO_LARGE || e == GENERALISE_CUT) && generalisation(&style.renderer).is_none() && end - first > 1 => {
                        end = first + (end - first).div_ceil(2);
                        continue;
                    }
                    Err(e) => return Err(e),
                    Ok(true) => {}
                }
                if wait_left.is_zero() || idle >= 6 {
                    return Err("its tiles didn't all arrive before the export stopped waiting".into());
                }
                let waiting = web_time::Instant::now();
                rustgis_tiles::cache::wait_for_news_unless(generation, wait_left.min(web_time::Duration::from_secs(30)), || {
                    crate::cancel::requested() || rustgis_data::progress::check().is_err()
                });
                wait_left = wait_left.saturating_sub(waiting.elapsed());
                if generation == rustgis_tiles::cache::generation() {
                    idle += 1;
                } else {
                    idle = 0;
                }
            }
            rustgis_data::progress::step(end - first).map_err(|e| e.to_string())?;
            first = end;
        }
        if collect && pass == 0 {
            samples.borrow_mut().histogram();
        }
    }
    rustgis_data::progress::check().map_err(|e| e.to_string())?;
    if crate::cancel::requested() {
        return Err(rustgis_data::DataError::Cancelled.to_string());
    }
    Ok(false)
}

/// Screen points a side sampled to find the part of a raster read in place that is in view, and
/// how finely.
const WINDOW_GRID: usize = 17;
const LEVEL_TOLERANCE: f64 = 1.25;
/// Why a part in view was drawn from a coarser level than it needs.
const TOO_LARGE: &str = "the view is too large a part of the image to read at the resolution it needs";
/// Why a generalised relief's part in view was read with less of its reach than it smooths.
const GENERALISE_CUT: &str = "its generalisation reaches farther past the view than can be read at the resolution it needs, so \
     near the view's edges it is smoothed from fewer cells: a smaller generalisation or a smaller view draws it whole";
/// Why a turned layer is drawn from its overview.
const TURNED: &str = "turned, it is drawn from its overview, not at the resolution the view needs";

/// Whether `rotation` (degrees) turns the raster: anything but a whole number of turns. A hair
/// either side of none (`-1e-7` as much as `1e-7`) isn't one.
pub(crate) fn turned(rotation: f64) -> bool {
    let r = rotation.rem_euclid(360.0);
    r.min(360.0 - r) > 1e-6
}

/// Why a see-through layer with tiles to come is drawn from its overview alone: no memory for
/// the image that blends the part in view with it.
const UNBLENDED: &str = "no memory to blend the part in view with its overview, so it is drawn from its overview";

/// Draws a raster layer read in place (a cloud-optimised GeoTIFF by its address, see
/// [`rustgis_map::raster::RasterLayer::in_place`]) as [`draw`] draws one held whole: its overview
/// `r` (the layer's pixels), or, zoomed in past it, the part in view read from the level the view
/// needs, drawn over the overview until its tiles arrive. `stats` are the renderer's bands'
/// statistics (the overview's when not given), so the part in view is stretched as the whole is.
/// Returns whether tiles are still to come (the map is drawn again as they land), or why it drew
/// less than the view needs (the overview, or other levels for tiles that couldn't be read): the
/// map shows what it has, an export refuses it. `light` is as [`draw`] takes it.
pub(crate) fn draw_in_place(
    pm: &mut Pixmap,
    address: &str,
    r: &Raster,
    style: &RasterStyle,
    stats: Option<&[BandStats]>,
    view: &View,
    opacity: f32,
    full_res: bool,
    place: Place,
    light: Lights,
) -> Result<bool, String> {
    draw_in_place_region(pm, address, r, style, stats, view, opacity, full_res, place, light, None)
}

/// Draws the part of a linked raster visible before its overview lands. Use the ordinary
/// decoded tile cache and small windows so a zoomed-out frame can draw the tiles it already
/// has. If tiles are all the layer can draw, extend to the full view at a level the cache can hold.
#[expect(clippy::too_many_arguments, reason = "the layer's drawing inputs and whether tiles are its only data")]
pub(crate) fn draw_preview(
    pm: &mut Pixmap,
    address: &str,
    grid: &Raster,
    style: &RasterStyle,
    view: &View,
    opacity: f32,
    place: Place,
    tiles_only: bool,
) -> Result<bool, String> {
    use rustgis_tiles::cog;
    // The full raster's rotation and a view-wide DRA stretch need the whole image's look: a turned
    // layer is left out until its overview lands, and says so rather than drawing nothing. The
    // globe draws no raster turned (`draw`), so nothing is left out there.
    if turned(style.rotation) && place_is_flat(&place) {
        return Err(if tiles_only {
            "its rotation can't be drawn from the file's tiles; use Reload Data to read its overview".into()
        } else {
            "its rotation is drawn once its overview has been read".into()
        });
    }
    let Some(want) = in_view(grid, view, place, pm.width(), pm.height(), false) else { return Ok(false) };
    let Some(info) = cog::info_for_display(address, grid)? else { return Ok(true) };
    let levels = &info.layout.levels;
    let needed = visible_level(levels, grid, want);
    let bands = style.renderer.bands();
    let stats: Vec<_> = bands.iter().map(|&band| grid.bands.get(band).map(|b| b.stats.clone()).unwrap_or_default()).collect();
    let (read, color) = tile_draw_bands(grid, &style.renderer, bands);
    let bilinear = style.resampling == Resampling::Bilinear
        && !matches!(style.renderer, RasterRenderer::UniqueValues { .. } | RasterRenderer::Colormap { .. });
    let stride_at = |l: &rustgis_data::raster::cog::Level| {
        let x_step = want.per_px * f64::from(l.width) / f64::from(grid.width);
        let y_step = want.vertical_per_px.map_or(1.0, |step| step * f64::from(l.height) / f64::from(grid.height));
        ((x_step.min(y_step) / 2.0) as u32).max(1)
    };
    let margin_at = |l: &rustgis_data::raster::cog::Level| {
        if bilinear { stride_at(l).min(l.tile_width.max(1)).min(l.tile_height.max(1)) } else { 0 }
    };
    let extent = |l: &rustgis_data::raster::cog::Level, limit| {
        let cols: Vec<_> = std::iter::once(want.cols)
            .chain(want.cols2)
            .map(|cols| preview_range(cols, grid.width, l.width, l.tile_width.max(1), limit))
            .collect();
        (cols, preview_range(want.rows, grid.height, l.height, l.tile_height.max(1), limit))
    };
    let fitting = tiles_only
        .then(|| {
            levels.iter().enumerate().skip(needed).find(|&(level, l)| {
                let (mut cols, rows) = extent(l, None);
                let margin = margin_at(l);
                cols.iter_mut().for_each(|cols| *cols = preview_halo(*cols, margin, l.width));
                let rows = preview_halo(rows, margin, l.height);
                cog::raster::fits_ranges_with_info(&info, address, level, &cols, rows, &read)
            })
        })
        .flatten();
    let level = fitting.map_or(needed, |(level, _)| level);
    let l = levels.get(level).ok_or("the GeoTIFF has no image")?;
    let (columns, rows) = extent(l, fitting.is_none().then_some(16));
    let stride = stride_at(l);
    let margin = margin_at(l);
    let mut style = style.clone();
    style.renderer = renumbered(&style.renderer);
    style.dra = false;
    // The source may give a range, but never a histogram for this provisional look.
    if !matches!(style.stretch, rustgis_map::raster::Stretch::Custom { .. } | rustgis_map::raster::Stretch::None) {
        style.stretch = rustgis_map::raster::Stretch::MinMax;
    }
    let (tw, th) = (l.tile_width.max(1), l.tile_height.max(1));
    let (mut pending, mut failed) = (false, false);
    let mut halo_cut = false;
    let mut requests = cog::raster::PREVIEW_REQUESTS;
    if SCREEN_TILES.get() {
        let protected: Vec<_> = columns.iter().map(|&cols| preview_halo(cols, margin, l.width)).collect();
        cog::raster::protect_window(&info, address, level, &protected, preview_halo(rows, margin, l.height), &read);
    }
    let z_pixel_m = match style.renderer {
        RasterRenderer::ShadedRelief { z_adjust: Some(_), .. } => {
            let direct = direct_of(grid, place);
            Some(pixel_ground_m(grid, view, place, direct.as_ref()).unwrap_or(0.0))
        }
        _ => None,
    };
    let part_light = Lights { z_pixel_m, ..Lights::default() };
    // Each piece ends on a chunk boundary, so a partially ready screen doesn't redraw
    // empty buffers or request the same chunk for several pieces.
    for cols in columns {
        let x_range = cols.0 / tw..cols.1.div_ceil(tw);
        let y_range = rows.0 / th..rows.1.div_ceil(th);
        let (across, down) = (x_range.end.saturating_sub(x_range.start), y_range.end.saturating_sub(y_range.start));
        let chunks = (across as usize).saturating_mul(down as usize).max(1);
        let threads = threads_for((pm.width() as usize * pm.height() as usize) / chunks);
        // Queue a few tiles at the centre first, so the first repaint can show them without
        // decoding and drawing a screenful of tiles in the same step.
        let x0 = x_range.start + across.saturating_sub(2) / 2;
        let y0 = y_range.start + down.saturating_sub(2) / 2;
        let first = |&(x, y): &(u32, u32)| x >= x0 && x - x0 < 2 && y >= y0 && y - y0 < 2;
        let tiles = || y_range.clone().flat_map(|y| x_range.clone().map(move |x| (x, y)));
        let mut ready = false;
        for (x, y) in tiles().filter(first).chain(tiles().filter(|xy| !first(xy))) {
            if crate::cancel::requested() {
                return Err(rustgis_data::DataError::Cancelled.to_string());
            }
            if !ready && !first(&(x, y)) {
                break;
            }
            let rows = ((y * th).max(rows.0), y.saturating_add(1).saturating_mul(th).min(rows.1));
            let cols = ((x * tw).max(cols.0), x.saturating_add(1).saturating_mul(tw).min(cols.1));
            let mut sampled_cols = preview_halo(cols, margin, l.width);
            let mut sampled_rows = preview_halo(rows, margin, l.height);
            if margin > 0 && fitting.is_none() && !cog::raster::fits_with_info(&info, address, level, sampled_cols, sampled_rows, &read) {
                (sampled_cols, sampled_rows) = (cols, rows);
                halo_cut = true;
            }
            let mut window = cog::raster::preview_window(
                &info,
                address,
                level,
                sampled_cols,
                sampled_rows,
                &read,
                color.clone(),
                stride,
                &mut requests,
            )?;
            pending |= window.pending;
            failed |= window.failed;
            ready |= window.raster.is_some() || window.failed;
            if let Some(part) = window.raster.as_mut() {
                in_overview_units(part, grid, &window.scalings);
                // The halo supplies samples, but only the original tile footprint paints.
                let crop = |(lo, hi): (u32, u32), (first, last): (u32, u32), count: u32| {
                    let scale = f64::from(count) / f64::from(last - first);
                    f64::from(lo - first) * scale..f64::from(hi - first) * scale
                };
                let clip = bilinear
                    .then(|| SampleClip { cols: crop(cols, sampled_cols, part.width), rows: crop(rows, sampled_rows, part.height) });
                draw_region(pm, part, &style, Some(&stats), view, opacity, false, place, threads, part_light, None, clip.as_ref());
            }
        }
    }
    if failed && !pending {
        return Err("some of its tiles couldn't be read".into());
    }
    if !pending && (halo_cut || (tiles_only && (fitting.is_none() || level != needed))) {
        return Err(TOO_LARGE.into());
    }
    Ok(pending)
}

fn preview_halo((lo, hi): (u32, u32), margin: u32, size: u32) -> (u32, u32) {
    (lo.saturating_sub(margin), hi.saturating_add(margin).min(size))
}

fn preview_range(range: (f64, f64), grid: u32, level: u32, chunk: u32, limit: Option<u32>) -> (u32, u32) {
    // Very large views start near their centre while the hold fills in their full extent.
    // Keep one preview strip under 256 tile positions so it can't flood the fetch queue.
    let scale = f64::from(level) / f64::from(grid);
    let lo = (range.0 * scale).floor() as u32;
    let hi = (range.1 * scale).ceil().min(f64::from(level)) as u32;
    let Some(limit) = limit else { return (lo, hi) };
    let first = lo / chunk;
    let count = hi.div_ceil(chunk).saturating_sub(first);
    if count <= limit {
        return (lo, hi);
    }
    let middle = first + (count - limit) / 2;
    (lo.max(middle.saturating_mul(chunk)), hi.min(middle.saturating_add(limit).saturating_mul(chunk)))
}

fn visible_level(levels: &[rustgis_data::raster::cog::Level], grid: &Raster, view: InView) -> usize {
    levels
        .iter()
        .rposition(|level| {
            f64::from(grid.width) / f64::from(level.width.max(1)) <= view.per_px * LEVEL_TOLERANCE
                && view.vertical_per_px.is_none_or(|step| f64::from(grid.height) / f64::from(level.height.max(1)) <= step * LEVEL_TOLERANCE)
        })
        .unwrap_or(0)
}

fn tile_draw_bands(grid: &Raster, renderer: &RasterRenderer, mut bands: Vec<usize>) -> (Vec<usize>, ColorHint) {
    let alpha = renderer_alpha(grid, renderer);
    bands.extend(alpha);
    let color = match (renderer, &grid.color) {
        (_, ColorHint::Palette(p)) => ColorHint::Palette(p.clone()),
        (RasterRenderer::Rgb { .. }, _) => ColorHint::Rgb { alpha: alpha.is_some() },
        _ if alpha.is_some() => ColorHint::GrayAlpha,
        _ => ColorHint::Gray,
    };
    (bands, color)
}

/// `part` of a file read in place (a window of its bands, from the stored tiles) in the units of
/// its overview `r`: when the overview was put in physical units
/// ([`Raster::applied_scales`](rustgis_data::raster::Raster::applied_scales)), each band scaled
/// by `scalings`, the scale and offset the header the window was read with gives it (so a file
/// rewritten since is drawn as it now says), and typed as the overview is, so a stretch, classes
/// and identify see the values in the same units, and the tile cache keeps one stored copy.
/// Nothing for an overview left as stored. It runs where the map is drawn, on the UI thread in
/// the desktop app, as the window is assembled: its work grows with the window, which is the
/// view's size, not with the file. Values scaled onto the no-data value aren't counted: drawing
/// isn't a data path, and they are drawn as no-data, as they are read whole.
fn in_overview_units(part: &mut Raster, r: &Raster, scalings: &[Option<rustgis_data::raster::pam::Scaling>]) {
    if r.applied_scales.is_empty() {
        return;
    }
    let nd = part.nodata.map(|v| v as f32);
    let whole = !part.data_type.starts_with("Float");
    for (band, s) in part.bands.iter_mut().zip(scalings) {
        if let Some(s) = s {
            rustgis_data::raster::scale_part(&mut band.data, *s, whole, nd);
        }
    }
    part.data_type.clone_from(&r.data_type);
    part.sample_bits = r.sample_bits;
}

fn draw_in_place_region(
    pm: &mut Pixmap,
    address: &str,
    r: &Raster,
    style: &RasterStyle,
    stats: Option<&[BandStats]>,
    view: &View,
    opacity: f32,
    full_res: bool,
    place: Place,
    light: Lights,
    band: Option<&OutputBand<'_>>,
) -> Result<bool, String> {
    let bands = style.renderer.bands();
    let own: Vec<BandStats> = match stats {
        Some(_) => Vec::new(),
        None => bands.iter().map(|b| r.bands.get(*b).map(|b| b.stats.clone()).unwrap_or_default()).collect(),
    };
    let stats = stats.unwrap_or(&own);
    let z_pixel_m = match style.renderer {
        RasterRenderer::ShadedRelief { z_adjust: Some(_), .. } => {
            let direct = direct_of(r, place);
            Some(pixel_ground_m(r, view, place, direct.as_ref()).unwrap_or(0.0))
        }
        _ => None,
    };
    let light = Lights { z_pixel_m: light.z_pixel_m.or(z_pixel_m), ..light };
    let part_light = Lights { z_pixel_m: light.z_pixel_m, ..Lights::default() };
    // Its cast shadows are only worked out when the overview is the whole image (see
    // `RasterLayer::cast_shadows`), so only it is drawn with them.
    let whole = |pm: &mut Pixmap| {
        draw_region(
            pm,
            r,
            style,
            Some(stats),
            view,
            opacity,
            full_res,
            place,
            threads_for(pm.width() as usize * pm.height() as usize),
            light,
            band,
            None,
        )
    };
    let full = r.overview.unwrap_or((r.width, r.height));
    if full.0 <= r.width && full.1 <= r.height {
        whole(pm);
        return Ok(false);
    }
    // A rotated raster turns about the whole image's centre, not the part in view's: the
    // overview is drawn, and zoomed in past it (a screen pixel under 0.8 of its pixels) that is
    // less than the view needs: said, and refused by exports.
    if turned(style.rotation) {
        whole(pm);
        let zoomed_in = in_view(r, view, place, pm.width(), pm.height(), full_res).is_some_and(|w| !w.held_resolves_view());
        return if zoomed_in { Err(TURNED.into()) } else { Ok(false) };
    }
    let info = match rustgis_tiles::cog::info_for_display(address, r) {
        Ok(Some(info)) => info,
        Ok(None) => {
            if band.is_none() {
                whole(pm);
            }
            return Ok(true);
        }
        Err(e) => {
            if band.is_none() {
                whole(pm);
            }
            return Err(e);
        }
    };
    let Some(mut want) = in_view(r, view, place, pm.width(), pm.height(), full_res) else {
        whole(pm);
        return Ok(false);
    };
    // This is measured in the held grid's own pixels. It can match the view even when
    // the hold budget made the grid smaller than every stored level.
    if want.held_resolves_view() {
        whole(pm);
        return Ok(false);
    }
    let whole_view = want;
    // Generalised relief retains the whole read window: its smoothing lattice,
    // block size and read stride depend on that window and the whole sampling grid.
    // Until those can be shared across clipped windows, refuse an oversized window
    // rather than changing the relief at band boundaries.
    if let Some(band) = band.filter(|_| generalisation(&style.renderer).is_none()) {
        // A sparse grid can miss a narrow visible part of a curved projection.
        // Keep the whole read selection when clipping is uncertain; draw_region
        // still clips the output rows, and an oversized read is refused normally.
        let clipped = if let Some(clipped) = in_view_rows(r, view, place, pm.width(), pm.height(), full_res, band.rows) {
            clipped
        } else {
            // Only the projected bounds used by drawing can prove these rows empty.
            let direct = direct_of(r, place);
            let Some(((_, ay), (_, by))) = screen_bounds(r, view, place, direct.as_ref()) else { return Ok(false) };
            let top = (ay.min(by) * view.pixels_per_point).floor();
            let bottom = (ay.max(by) * view.pixels_per_point).ceil();
            if top >= band.rows.1 as f64 || bottom <= band.rows.0 as f64 {
                return Ok(false);
            }
            whole_view
        };
        want = clipped;
    }
    // Use the whole view to pick the coarsest level within the resolution tolerance.
    // Zoomed in past the full image, use the full image.
    let levels = &info.layout.levels;
    let mut level = visible_level(levels, r, whole_view);
    let needed = level;
    // The renderer's bands, then the image's alpha band (again, when a colour draws it too), read
    // as the window's own bands, as `draw` reads a raster held whole.
    let (read, color) = tile_draw_bands(r, &style.renderer, bands);
    // The strips in view: one, or two across a 0–360° grid's seam.
    let strips: Vec<(f64, f64)> = std::iter::once(want.cols).chain(want.cols2).collect();
    // A pixel past each side for bilinear sampling, or the cells flat ground's detail averages
    // (#3143), or a generalised relief smooths (#3145), so the part's edge is drawn as the whole
    // image's.
    let (least, band_halo) = match style.renderer {
        RasterRenderer::ShadedRelief { flats: Some(f), .. } if f.amount > 0.0 && f.size > 0 => (f.size.min(Flats::MAX_SIZE) + 1, false),
        RasterRenderer::ShadedRelief { .. } if band.is_some() && generalisation(&style.renderer).is_none() => (2, true),
        _ => (1, false),
    };
    let pad = |l: &rustgis_data::raster::cog::Level| {
        let Some(generalize) = generalisation(&style.renderer) else { return least };
        let scale = (f64::from(r.width) / f64::from(l.width.max(1)), f64::from(r.height) / f64::from(l.height.max(1)));
        let sy = generalise_sigma(generalize, r, scale, 0.0).1;
        // Along the rows, at the rows nearest a pole the part reaches, as the smoothing reads them.
        let sx = |row: f64| generalise_sigma(generalize, r, scale, row.clamp(0.0, f64::from(r.height))).0;
        let past = generalised_reach(sx(want.rows.0).max(sx(want.rows.1)), sy).1 as f64 * scale.1;
        let (reach_x, reach_y) = generalised_reach(sx(want.rows.0 - past).max(sx(want.rows.1 + past)), sy);
        least.max(u32::try_from(reach_x.max(reach_y)).unwrap_or(u32::MAX))
    };
    let (mut window, mut cut) = (None, false);
    while let Some(l) = levels.get(level) {
        // Pixels at this resolution already live in the layer. The tile window's
        // cache budget only applies to finer levels we would have to read.
        if l.width <= r.width && l.height <= r.height {
            whole(pm);
            return Err(TOO_LARGE.into());
        }
        // The part in view, in the level's pixels, `pad` past each side, when it fits.
        let (sx, sy) = (f64::from(l.width) / f64::from(r.width.max(1)), f64::from(l.height) / f64::from(r.height.max(1)));
        let edge = |v: f64, k: f64, max: u32| ((v * k).floor() as i64).clamp(0, i64::from(max)) as u32;
        let part = |pad: u32| {
            let mut cols: Vec<(u32, u32)> =
                strips.iter().map(|c| padded((edge(c.0, sx, l.width), edge(c.1, sx, l.width)), pad, l.width)).collect();
            let mut rows = padded((edge(want.rows.0, sy, l.height), edge(want.rows.1, sy, l.height)), pad, l.height);
            if band_halo {
                // Extra neighbours belong at internal band edges. At the whole view's
                // boundary, retain its original one-cell window and lighting fallback.
                let whole_rows = padded((edge(whole_view.rows.0, sy, l.height), edge(whole_view.rows.1, sy, l.height)), 1, l.height);
                rows = (rows.0.max(whole_rows.0), rows.1.min(whole_rows.1));
                for cols in &mut cols {
                    let whole_cols = std::iter::once(whole_view.cols)
                        .chain(whole_view.cols2)
                        .map(|c| padded((edge(c.0, sx, l.width), edge(c.1, sx, l.width)), 1, l.width))
                        .find(|c| cols.0 < c.1 && cols.1 > c.0)
                        .unwrap_or((cols.0, cols.0));
                    *cols = (cols.0.max(whole_cols.0), cols.1.min(whole_cols.1));
                }
            }
            rustgis_tiles::cog::raster::fits_ranges_with_info(&info, address, level, &cols, rows, &read).then_some((cols, rows))
        };
        let full = pad(l);
        if let Some((cols, rows)) = part(full) {
            window = Some((level, cols, rows));
            break;
        }
        // An export splits again before giving up any of the required padding.
        if band.is_some() {
            return Err(if full > least && part(least).is_some() { GENERALISE_CUT } else { TOO_LARGE }.into());
        }
        // A generalisation reaching farther past the view than the tiles kept hold at the level
        // the view needs (#3145) is read there with as much of its reach as fits, the most that
        // does, rather than the view from a coarser level: said.
        if level == needed && full > least && part(least).is_some() {
            let (mut fits, mut over) = (least, full);
            while over - fits > 1 {
                let mid = fits + (over - fits) / 2;
                if part(mid).is_some() { fits = mid } else { over = mid }
            }
            if let Some((cols, rows)) = part(fits) {
                (window, cut) = (Some((level, cols, rows)), true);
                break;
            }
        }
        // Too large a part for the tiles kept (a view far wider than the screen, a file of many
        // bands stored together): a coarser level.
        level += 1;
    }
    let Some((level, cols, rows)) = window else {
        if band.is_none() {
            whole(pm);
        }
        return Err(TOO_LARGE.into());
    };
    if !full_res && SCREEN_TILES.get() {
        rustgis_tiles::cog::raster::protect_window(&info, address, level, &cols, rows, &read);
    }
    // Each strip read from the tiles kept, the missing ones asked for.
    let (mut strips, mut pending, mut failed) = (Vec::new(), false, false);
    for cols in cols {
        match rustgis_tiles::cog::raster::window_with_info(&info, address, level, cols, rows, &read, color.clone()) {
            Ok(mut w) => {
                pending |= w.pending;
                failed |= w.failed;
                if let Some(part) = w.raster.as_mut() {
                    in_overview_units(part, r, &w.scalings);
                }
                strips.push(w.raster);
            }
            Err(e) => {
                if band.is_none() {
                    whole(pm);
                }
                return Err(e);
            }
        }
    }
    if band.is_some() {
        if pending {
            return Ok(true);
        }
        if failed {
            return Err("some of its tiles couldn't be read".into());
        }
    }
    // Across a whole turn's seam, the strip from its first column (east of the seam) and the one to
    // its last (west of it) drawn as one part, so a cell at the seam sees the cells across it, as
    // the image read whole does (#3345).
    let mut strips = strips.into_iter();
    let parts: Vec<Raster> = match (strips.next(), strips.next()) {
        (Some(Some(east)), Some(Some(west))) => match joined_at_seam(&west, &east) {
            Some(joined) => vec![joined],
            None => vec![east, west],
        },
        (a, b) => a.into_iter().chain(b).flatten().collect(),
    };
    if parts.is_empty() {
        if band.is_none() {
            whole(pm);
        }
        return Ok(pending);
    }
    let mut own_style = style.clone();
    own_style.renderer = renumbered(&style.renderer);
    // While it has gaps (tiles to come, or that couldn't be read and no level kept stands in for),
    // the part in view goes over the overview: both drawn opaque, then blended once, so a
    // see-through layer isn't darker where they overlap.
    if pending || failed {
        if opacity >= 1.0 {
            whole(pm);
            for part in &parts {
                draw(pm, part, &own_style, Some(stats), view, 1.0, full_res, place, part_light);
            }
        } else if let Some(mut both) = Pixmap::new(pm.width(), pm.height()) {
            draw(&mut both, r, style, Some(stats), view, 1.0, full_res, place, part_light);
            for part in &parts {
                draw(&mut both, part, &own_style, Some(stats), view, 1.0, full_res, place, part_light);
            }
            pm.draw_pixmap(0, 0, both.as_ref(), &PixmapPaint { opacity, ..PixmapPaint::default() }, Transform::identity(), None);
        } else {
            // No image to blend in: the overview alone, and said (the map shows it, an export
            // refuses it), rather than nothing.
            whole(pm);
            return Err(UNBLENDED.into());
        }
    } else {
        for part in &parts {
            draw_region(
                pm,
                part,
                &own_style,
                Some(stats),
                view,
                opacity,
                full_res,
                place,
                threads_for(pm.width() as usize * pm.height() as usize),
                part_light,
                band,
                None,
            );
        }
    }
    match (pending, failed) {
        (true, _) => Ok(true),
        (false, true) => Err("some of its tiles couldn't be read".into()),
        // Read coarser than the view needs (too large a part for the tiles kept): the map shows
        // it, an export refuses it.
        (false, false) if level > needed => Err(TOO_LARGE.into()),
        (false, false) if cut => Err(GENERALISE_CUT.into()),
        (false, false) => Ok(false),
    }
}

/// The two strips a geographic grid of one whole turn is read in across its seam (#3345), as one
/// part: `west`, which ends at the grid's last column, then `east`, which starts at its first, so
/// the part runs on past 360° and each cell at the seam has the cells across it as neighbours
/// ([`Raster::wrap_col`] places its columns past the turn). `None` when they don't meet at the
/// seam, a turn apart (a grid not exactly one turn wide), or don't hold the same rows and bands
/// (they are read from the same rows and bands, so only a grid that isn't one turn gets here), or
/// the copy can't be allocated: the strips are then drawn apart, as before, which loses nothing
/// but the neighbours across the seam, so nothing is said.
///
/// Holds a copy of both strips while it joins them, so twice the part read for the view (each strip
/// is at most what [`rustgis_tiles::cog::raster::fits`] allows), until the strips are dropped; not
/// a multiple of the layer.
fn joined_at_seam(west: &Raster, east: &Raster) -> Option<Raster> {
    let (gw, ge) = (&west.transform, &east.transform);
    // How far the east strip's west edge, a turn on, lies from the west strip's east edge.
    let gap = ge.origin_x + 360.0 - (gw.origin_x + f64::from(west.width) * gw.pixel_width);
    let same = west.height == east.height
        && west.bands.len() == east.bands.len()
        && west.transformer().is_geographic()
        && gw.pixel_width > 0.0
        && gw.pixel_width == ge.pixel_width
        && gw.pixel_height == ge.pixel_height
        && gw.origin_y == ge.origin_y;
    // They meet to within a hundredth of a pixel (not when the gap isn't a number).
    let meet = gap.abs() <= gw.pixel_width / 100.0;
    if !same || !meet {
        return None;
    }
    let (ww, we, h) = (west.width as usize, east.width as usize, west.height as usize);
    let mut bands = Vec::with_capacity(west.bands.len());
    for (a, b) in west.bands.iter().zip(&east.bands) {
        if ww == 0 || we == 0 || a.data.len() != ww.checked_mul(h)? || b.data.len() != we.checked_mul(h)? {
            return None;
        }
        let mut joined: Vec<f32> = Vec::new();
        joined.try_reserve_exact(a.data.len().checked_add(b.data.len())?).ok()?;
        for (l, r) in a.data.chunks_exact(ww).zip(b.data.chunks_exact(we)) {
            joined.extend_from_slice(l);
            joined.extend_from_slice(r);
        }
        bands.push(joined);
    }
    // Built anew, as a window is read, so its extent is the joined part's.
    let mut joined = Raster::unmeasured(
        west.name.clone(),
        west.width.checked_add(east.width)?,
        west.height,
        bands,
        west.transform,
        west.crs,
        west.nodata,
        west.color.clone(),
        west.data_type.clone(),
    )
    .ok()?;
    joined.white_is_zero = west.white_is_zero;
    joined.sample_bits = west.sample_bits;
    Some(joined)
}

/// A renderer drawing the same bands of a raster holding only those, in its order (see
/// [`RasterRenderer::bands`]).
fn renumbered(renderer: &RasterRenderer) -> RasterRenderer {
    let mut out = renderer.clone();
    match &mut out {
        RasterRenderer::Stretch { band, .. }
        | RasterRenderer::Classify { band, .. }
        | RasterRenderer::UniqueValues { band, .. }
        | RasterRenderer::ShadedRelief { band, .. } => *band = 0,
        RasterRenderer::Rgb { red, green, blue } => (*red, *green, *blue) = (0, 1, 2),
        RasterRenderer::Colormap { .. } => {}
    }
    out
}

/// The part of a raster in view: its columns and rows (half-open, in its own pixels, possibly
/// fractional), and how many of its pixels a pixel drawn spans.
#[derive(Clone, Copy, Debug, PartialEq)]
struct InView {
    cols: (f64, f64),
    /// A second run of columns: a geographic grid stored from 0 to 360° seen across its seam has
    /// the places west of 0° at its far columns, so the part in view is two strips, not the width.
    cols2: Option<(f64, f64)>,
    rows: (f64, f64),
    per_px: f64,
    vertical_per_px: Option<f64>,
}

impl InView {
    fn held_resolves_view(self) -> bool {
        self.per_px >= 1.0 / LEVEL_TOLERANCE && self.vertical_per_px.is_some_and(|step| step >= 1.0 / LEVEL_TOLERANCE)
    }
}

/// [`InView`] of a raster drawn into a `width × height` pixmap, from a grid of screen points;
/// `None` when it isn't in view.
fn in_view(r: &Raster, view: &View, place: Place, width: u32, height: u32, full_res: bool) -> Option<InView> {
    in_view_rows(r, view, place, width, height, full_res, (0, height as usize))
}

fn in_view_rows(r: &Raster, view: &View, place: Place, width: u32, height: u32, full_res: bool, rows: (usize, usize)) -> Option<InView> {
    let k = if view.pixels_per_point >= 1.5 && !full_res { view.pixels_per_point } else { 1.0 };
    let (vw, vh) = (f64::from(width) / k, rows.1.min(height as usize).saturating_sub(rows.0) as f64 / k);
    let n = WINDOW_GRID;
    let direct = direct_of(r, place);
    let at = |i: usize, j: usize| {
        source(r, view, place, direct.as_ref(), k, vw * i as f64 / (n - 1) as f64, rows.0 as f64 / k + vh * j as f64 / (n - 1) as f64)
    };
    let grid: Vec<Option<(f64, f64)>> = (0..n * n).map(|p| at(p % n, p / n)).collect();
    let (mut c0, mut c1, mut r0, mut r1) = (f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY);
    let (rw, rh) = (f64::from(r.width), f64::from(r.height));
    // A geographic grid stored from 0 to 360° has the places west of 0° at its far columns (see
    // `Raster::wrap_col`): seen across that seam, the part in view is two strips, one at each end.
    let (mut w0, mut w1) = (f64::INFINITY, f64::NEG_INFINITY);
    for (c, row) in grid.iter().flatten() {
        let col = r.wrap_col(*c);
        if col != *c {
            w0 = w0.min(col.clamp(0.0, rw));
            w1 = w1.max(col.clamp(0.0, rw));
        } else {
            c0 = c0.min(col.clamp(0.0, rw));
            c1 = c1.max(col.clamp(0.0, rw));
        }
        r0 = r0.min(row.clamp(0.0, rh));
        r1 = r1.max(row.clamp(0.0, rh));
    }
    let mut cols2 = None;
    if w0 < w1 {
        if c0 < c1 {
            // Both sides: the seam is in view, so each strip runs to it (the sample points stop
            // short of it by up to a grid step).
            cols2 = Some((w0, rw));
            c0 = 0.0;
        } else {
            (c0, c1) = (w0, w1);
        }
    }
    if !(c0 < c1 && r0 < r1) {
        return None;
    }
    // The smallest step between neighbouring screen samples, where the view is finest.
    // A work pixel is `k` device pixels.
    let pixels_per_step = |line_stride: usize, sample_stride: usize, pixels: f64| -> Option<f64> {
        let step = (pixels / (n - 1) as f64).max(1.0);
        let mut per_px = f64::INFINITY;
        for line in 0..n {
            for sample in 0..n - 1 {
                let idx = line * line_stride + sample * sample_stride;
                if let (Some(Some(a)), Some(Some(b))) = (grid.get(idx), grid.get(idx + sample_stride)) {
                    let d = ((b.0 - a.0).powi(2) + (b.1 - a.1).powi(2)).sqrt() / step;
                    if d > 0.0 {
                        per_px = per_px.min(d);
                    }
                }
            }
        }
        per_px.is_finite().then_some(per_px)
    };
    let per_px = pixels_per_step(n, 1, vw)?;
    let vertical_per_px = pixels_per_step(1, n, vh);
    Some(InView { cols: (c0, c1), cols2, rows: (r0, r1), per_px, vertical_per_px })
}

/// [`draw`], its rows spread over `threads` threads.
fn draw_with(
    pm: &mut Pixmap,
    r: &Raster,
    style: &RasterStyle,
    stats: Option<&[BandStats]>,
    view: &View,
    opacity: f32,
    full_res: bool,
    place: Place,
    threads: usize,
    light: Lights,
) {
    draw_region(pm, r, style, stats, view, opacity, full_res, place, threads, light, None, None);
}

fn screen_bounds(r: &Raster, view: &View, place: Place, direct: Option<&Reprojection>) -> Option<((f64, f64), (f64, f64))> {
    Some(match place {
        // On the globe: the box around the visible part of a grid of points over the extent.
        Place::Globe(g) => {
            let e = r.extent();
            let mut b = Extent::EMPTY;
            for i in 0..=24 {
                for j in 0..=24 {
                    let c = Coord::new(e.min_x + e.width() * i as f64 / 24.0, e.min_y + e.height() * j as f64 / 24.0);
                    if let Some((x, y)) = g.forward(c) {
                        b.expand(Coord::new(x, y));
                    }
                }
            }
            // A raster under the centre of view may reach past every sample point: take the disc.
            if e.contains(view.camera.center_lonlat()) {
                let (cx, cy) = g.center();
                let (rx, ry) = (g.disc_radius(), g.disc_height());
                ((cx - rx, cy - ry), (cx + rx, cy + ry))
            } else if b.is_empty() {
                return None;
            } else {
                // A margin for the parts between the sample points.
                let m = (b.width().max(b.height()) / 24.0).max(2.0);
                ((b.min_x - m, b.min_y - m), (b.max_x + m, b.max_y + m))
            }
        }
        Place::Flat(Flat::Mercator, _) => {
            let e = extent_to_merc(&r.extent());
            (view.to_screen(Coord::new(e.min_x, e.max_y)), view.to_screen(Coord::new(e.max_x, e.min_y)))
        }
        Place::Flat(flat, _) => {
            // Its place through WGS 84, and by the direct operation where it is drawn by one: a
            // pixel on the edge is drawn wherever either puts it.
            let mut e = flat.extent(&r.extent());
            if let Some(to) = direct.and_then(|_| r.crs.to(flat.direct_system()?).ok()) {
                let t = r.transform;
                let own = Extent::from_points(t.to_world(0.0, 0.0), t.to_world(f64::from(r.width), f64::from(r.height)));
                e = e.union(&to.extent(&own));
            }
            if e.is_empty() {
                return None;
            }
            (view.to_screen(Coord::new(e.min_x, e.max_y)), view.to_screen(Coord::new(e.max_x, e.min_y)))
        }
    })
}

/// Whether any of `r`'s bounds falls in `view`: false off its sides, and on a globe's far side.
pub(crate) fn reaches_view(r: &Raster, view: &View, place: Place) -> bool {
    screen_bounds(r, view, place, direct_of(r, place).as_ref())
        .is_some_and(|((ax, ay), (bx, by))| ax.min(bx) < view.width && ax.max(bx) > 0.0 && ay.min(by) < view.height && ay.max(by) > 0.0)
}

/// Fractional bounds in the sampled grid, with the right and bottom edges excluded.
struct SampleClip {
    cols: std::ops::Range<f64>,
    rows: std::ops::Range<f64>,
}

/// Longitude/latitude under logical screen coordinates `(sx, sy)`, or `None` off the
/// projection or globe.
fn screen_to_lonlat(view: &View, place: Place, sx: f64, sy: f64) -> Option<Coord> {
    let c = match place {
        Place::Globe(g) => g.inverse(sx, sy)?,
        Place::Flat(Flat::Mercator, _) => rustgis_geom::merc_to_lonlat(view.camera.to_map(sx, sy, view.width, view.height)),
        Place::Flat(flat, _) => flat.inverse(view.camera.to_map(sx, sy, view.width, view.height))?,
    };
    c.is_finite().then_some(c)
}

/// Ground size in metres of one cell of `r` (at its full resolution when `r` is an overview) at
/// the point on `r` closest to `lonlat`, or at `r`'s centre if `lonlat` cannot map into `r`.
/// Measured on the WGS 84 ellipsoid at that point's own location, falling back to
/// `r.cell_size_ground_m()` when `r` has no longitude/latitude transform.
fn cell_ground_m_at(r: &Raster, lonlat: Option<Coord>) -> f64 {
    let (dc, dr) = match r.overview {
        Some((fw, fh)) if fw > 0 && fh > 0 => (f64::from(r.width) / f64::from(fw), f64::from(r.height) / f64::from(fh)),
        _ => (1.0, 1.0),
    };
    let (col, row) = lonlat
        .and_then(|ll| r.transformer().from_lonlat(ll))
        .map(|w| r.transform.to_pixel(w))
        .filter(|(c, row)| c.is_finite() && row.is_finite())
        .map_or((f64::from(r.width) * 0.5, f64::from(r.height) * 0.5), |(c, row)| {
            (c.clamp(0.0, f64::from(r.width)), row.clamp(0.0, f64::from(r.height)))
        });
    let step_m = |c0: Coord, col_to: f64, row_to: f64| -> Option<f64> {
        let c1 = r.transformer().to_lonlat(r.transform.to_world(col_to, row_to))?;
        let d = rustgis_geom::wgs84_distance_m(c0, c1);
        (d.is_finite() && d > 0.0).then_some(d)
    };
    if let Some(c0) = r.transformer().to_lonlat(r.transform.to_world(col, row)) {
        let cx = step_m(c0, col + dc, row).or_else(|| step_m(c0, col - dc, row));
        let cy = step_m(c0, col, row + dr).or_else(|| step_m(c0, col, row - dr));
        if let Some(m) = match (cx, cy) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        } {
            return m;
        }
    }
    let (cx, cy) = r.cell_size_ground_m();
    let m = (cx * dc).max(cy * dr);
    if m.is_finite() && m > 0.0 { m } else { 0.0 }
}

/// The Z factor a Shaded Relief adjusted to the scale (#4000) is lit with in `view`; `None` for
/// any other style.
pub(crate) fn adjusted_z(r: &Raster, style: &RasterStyle, view: &View, place: Place) -> Option<f64> {
    let RasterRenderer::ShadedRelief { z_factor, z_adjust: Some(adjust), .. } = style.renderer else { return None };
    // `pixel_ground_m` uses the direct operation only when the view's centre has no
    // longitude/latitude; skip building it on ordinary views.
    let direct = screen_to_lonlat(view, place, view.width * 0.5, view.height * 0.5).is_none().then(|| direct_of(r, place)).flatten();
    Some(adjust.z_factor(z_factor, pixel_ground_m(r, view, place, direct.as_ref()).unwrap_or(0.0)))
}

/// Returns the larger of the horizontal and vertical ground steps (in metres) covered by one
/// logical pixel at the view's centre, floored at one ground cell of `r` (#4000).
///
/// When the view's centre falls off the projection or globe, tries the centre and four quadrant
/// points of the raster's screen footprint. Steps and cell sizes are measured on the WGS 84
/// ellipsoid at the sample point so projected distortion, latitude-dependent geographic cell
/// widths and ±180° longitude wraps are handled directly; falls back to raster-cell steps only
/// when the projection has no longitude/latitude inverse. Returns `None` if no sample point lands
/// on the projection or raster.
fn pixel_ground_m(r: &Raster, view: &View, place: Place, direct: Option<&Reprojection>) -> Option<f64> {
    // Inside a tilted view or globe drape, measure from the whole frame's flat view so every band
    // or patch shares one adjusted Z factor.
    let view = SCALE_VIEW.with(std::cell::Cell::get).unwrap_or(*view);
    let geodesic_at = |sx: f64, sy: f64| -> Option<f64> {
        let c = screen_to_lonlat(&view, place, sx, sy)?;
        let step_m = |tx: f64, ty: f64| -> Option<f64> {
            let to = screen_to_lonlat(&view, place, tx, ty)?;
            let d = rustgis_geom::wgs84_distance_m(c, to);
            (d.is_finite() && d > 0.0).then_some(d)
        };
        let horiz = step_m(sx + 1.0, sy).or_else(|| step_m(sx - 1.0, sy));
        let vert = step_m(sx, sy + 1.0).or_else(|| step_m(sx, sy - 1.0));
        let px_m = match (horiz, vert) {
            (Some(a), Some(b)) => a.max(b),
            (a, b) => a.or(b)?,
        };
        let m = px_m.max(cell_ground_m_at(r, Some(c)));
        m.is_finite().then_some(m)
    };
    let centre = (view.width * 0.5, view.height * 0.5);
    if let Some(m) = geodesic_at(centre.0, centre.1) {
        return Some(m);
    }
    let footprint = |bounds: ((f64, f64), (f64, f64))| {
        let ((ax, ay), (bx, by)) = bounds;
        let (w, h) = (bx - ax, by - ay);
        [(0.5, 0.5), (0.25, 0.25), (0.75, 0.25), (0.25, 0.75), (0.75, 0.75)].map(|(u, v)| (ax + w * u, ay + h * v))
    };
    let raster_pts = screen_bounds(r, &view, place, direct).map(footprint);
    if let Some(pts) = raster_pts
        && let Some(m) = pts.into_iter().find_map(|(sx, sy)| geodesic_at(sx, sy))
    {
        return Some(m);
    }
    // Fallback for local/unprojected systems without a longitude/latitude inverse.
    let (cell_x, cell_y) = r.cell_size_ground_m();
    let (dc, dr) = match r.overview {
        Some((fw, fh)) if fw > 0 && fh > 0 => (f64::from(r.width) / f64::from(fw), f64::from(r.height) / f64::from(fh)),
        _ => (1.0, 1.0),
    };
    let cell_m = (cell_x * dc).max(cell_y * dr);
    let ppp = view.pixels_per_point;
    let local_at = |sx: f64, sy: f64| -> Option<f64> {
        let at = |dx: f64, dy: f64| source(r, &view, place, direct, 1.0, (sx + dx) * ppp, (sy + dy) * ppp);
        let c = at(0.0, 0.0)?;
        let ground = |to: (f64, f64)| ((to.0 - c.0) * cell_x).hypot((to.1 - c.1) * cell_y);
        let horiz = at(1.0, 0.0).or_else(|| at(-1.0, 0.0)).map(ground).filter(|d| d.is_finite() && *d > 0.0);
        let vert = at(0.0, 1.0).or_else(|| at(0.0, -1.0)).map(ground).filter(|d| d.is_finite() && *d > 0.0);
        let px_m = match (horiz, vert) {
            (Some(a), Some(b)) => a.max(b),
            (a, b) => a.or(b)?,
        };
        let m = px_m.max(cell_m);
        m.is_finite().then_some(m)
    };
    std::iter::once(centre).chain(raster_pts.into_iter().flatten()).find_map(|(sx, sy)| local_at(sx, sy))
}

fn draw_region(
    pm: &mut Pixmap,
    r: &Raster,
    style: &RasterStyle,
    stats: Option<&[BandStats]>,
    view: &View,
    opacity: f32,
    full_res: bool,
    place: Place,
    threads: usize,
    light: Lights,
    band: Option<&OutputBand<'_>>,
    sample_clip: Option<&SampleClip>,
) {
    // On high-density screens, compute at logical-pixel resolution and scale up (unless asked
    // for full resolution, as exports are): a quarter of the work at 2×.
    let k = if view.pixels_per_point >= 1.5 && !full_res { view.pixels_per_point } else { 1.0 };
    let (w, h) = ((pm.width() as f64 / k).ceil(), (pm.height() as f64 / k).ceil());
    let direct = direct_of(r, place);
    let ppp = view.pixels_per_point / k;
    let Some(((ax, ay), (bx, by))) = screen_bounds(r, view, place, direct.as_ref()) else { return };
    let clip = |v: f64, max: f64| if v.is_finite() { v.clamp(0.0, max) } else { 0.0 };
    // A rotated raster turns about its centre: its pixels may land anywhere in view.
    let rot = style.rotation.rem_euclid(360.0);
    let rotated = rot.abs() > 1e-6 && place_is_flat(&place);
    let centre = (((ax + bx) / 2.0) * ppp, ((ay + by) / 2.0) * ppp);
    let (sin, cos) = (-rot.to_radians()).sin_cos();
    let (x0, x1, y0, y1) = if rotated {
        (0, w as usize, 0, h as usize)
    } else {
        (
            clip((ax.min(bx) * ppp).floor(), w) as usize,
            clip((ax.max(bx) * ppp).ceil(), w) as usize,
            clip((ay.min(by) * ppp).floor(), h) as usize,
            clip((ay.max(by) * ppp).ceil(), h) as usize,
        )
    };
    // A clipped extent's projected margin can start before the whole raster's.
    let (x0, y0) = band.and_then(|b| b.origin).map_or((x0, y0), |(ox, oy)| (x0.max(ox), y0.max(oy)));
    let whole_rows = (y0, y1);
    let (y0, y1) = band.map_or(whole_rows, |b| (y0.max(b.rows.0), y1.min(b.rows.1)));
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let (bw, bh) = (x1 - x0, y1 - y0);

    // Exact source positions on a coarse grid, its rows spread over the threads (a projected
    // raster's transformation is most of a frame's work on one, #1792): each position is worked
    // out alone, so the grid is the same on any number.
    // Export parts retain the whole raster's first screen pixel as their grid origin.
    // Smoothing chooses its block size and sampling stride from the whole grid.
    let (grid_y0, grid_y1) = if generalisation(&style.renderer).is_some() { whole_rows } else { (y0, y1) };
    let (ox, oy) = band.and_then(|b| b.origin).unwrap_or((x0, whole_rows.0));
    let (gx0, gy0) = (ox + x0.saturating_sub(ox) / STEP * STEP, oy + grid_y0.saturating_sub(oy) / STEP * STEP);
    let (gw, gh) = ((x1 - gx0) / STEP + 2, (grid_y1 - gy0) / STEP + 2);
    let grid = lattice(threads, (gx0, gy0), (gw, gh), |x, y| source(r, view, place, direct.as_ref(), k, x, y));

    // Pass 1: band values (and hillshade) for each screen pixel.
    let bands = style.renderer.bands();
    let nb = bands.len().max(1);
    // The Z factor the sun's and the fill light use: the set one, or, adjusted to the scale (#4000),
    // with the ground a drawn pixel covers. The cast shadows' and the sky's grids are traced with
    // the set one (see `LightKey`).
    let relief = match style.renderer {
        RasterRenderer::ShadedRelief { azimuth, altitude, z_factor, z_adjust, .. } => {
            let z = match z_adjust {
                Some(adjust) => {
                    let pixel_m = light.z_pixel_m.unwrap_or_else(|| pixel_ground_m(r, view, place, direct.as_ref()).unwrap_or(0.0));
                    adjust.z_factor(z_factor, pixel_m)
                }
                None => z_factor,
            };
            Some((azimuth, altitude, z))
        }
        _ => None,
    };
    // Cast shadows darken the direct light by their strength; the sky a cell sees, the ambient.
    let cells = r.width as usize * r.height as usize;
    let (shadow, sky) = match style.renderer {
        RasterRenderer::ShadedRelief { shadow, sky, .. } => (lit_by(light.shadow, shadow, cells), lit_by(light.sky, sky, cells)),
        _ => (None, None),
    };
    // The texture darkens the direct light by its strength, as the cast shadows do (#3146).
    let texture = match style.renderer {
        RasterRenderer::ShadedRelief { texture, .. } => lit_by(light.texture, texture, cells),
        _ => None,
    };
    // The fill light's strength (0 to 1); 0 has none.
    let fill = match style.renderer {
        RasterRenderer::ShadedRelief { fill, .. } if fill > 0.0 => fill.min(1.0),
        _ => 0.0,
    };
    // Steep slopes tinted toward rock, before the light.
    let rock = match style.renderer {
        RasterRenderer::ShadedRelief { rock, .. } => rock,
        _ => None,
    };
    // The terrain type reshapes the gradient the sun lights (#3142); 0 lights as before.
    let terrain_type = match style.renderer {
        RasterRenderer::ShadedRelief { terrain_type, .. } => terrain_type,
        _ => 0.0,
    };
    // Blending neighbours would invent values that aren't classes or palette entries.
    let resampling = match style.renderer {
        RasterRenderer::UniqueValues { .. } | RasterRenderer::Colormap { .. } => Resampling::Nearest,
        _ => style.resampling,
    };
    // RGBA images carry their transparency in band 4.
    let alpha_band = renderer_alpha(r, &style.renderer);
    // Whether a relief's cells' lights are kept ([`CellLights`]): a page finer than its grid
    // somewhere.
    let lit_once = relief.is_some() && finer_than_cells(&grid, gw);
    let flats = match style.renderer {
        RasterRenderer::ShadedRelief { flats: Some(flats), .. } if flats.amount > 0.0 => Some(flats),
        _ => None,
    };
    let water = light.water.filter(|_| relief.is_some());
    // A turned raster's pixels are found turned back about its centre: a relief's smoothing, its
    // detail on flat ground and its water cover where they fall, not the unturned box. Worked
    // out only for those, on threads as the grid is.
    let turned: Vec<_> = if rotated && relief.is_some() && (flats.is_some() || water.is_some() || generalisation(&style.renderer).is_some())
    {
        lattice(threads, (gx0, gy0), (gw, gh), |x, y| {
            let (dx, dy) = (x - centre.0, y - centre.1);
            source(r, view, place, direct.as_ref(), k, centre.0 + dx * cos - dy * sin, centre.1 + dx * sin + dy * cos)
        })
    } else {
        Vec::new()
    };
    let reach = if rotated && relief.is_some() { &turned } else { &grid };
    let pass1 = Pass1 {
        r,
        clip: sample_clip,
        view,
        place,
        direct: direct.as_ref(),
        k,
        rotated: rotated.then_some((centre, sin, cos)),
        x0,
        y0: gy0,
        gx0,
        bw,
        grid: &grid,
        gw,
        lit_once,
        // Half a turn of a geographic grid's columns.
        seam: if r.transformer().is_geographic() { 180.0 / r.transform.pixel_width.abs() } else { f64::INFINITY },
        wrap_width: full_turn_width(r),
        bands: &bands,
        data: bands.iter().map(|b| r.bands.get(*b).map(|b| b.data.as_slice())).collect(),
        relief,
        shadow,
        sky,
        turns: light.turns.filter(|g| relief.is_some() && g.len() == cells),
        texture,
        fill,
        rock,
        terrain_type,
        water: water.map(|w| WaterCells::new(w, r, reach)),
        flats: flats.and_then(|flats| bands.first().map(|&b| FlatMeans::new(flats, r, &style.mask, b, full_turn_width(r), reach))),
        smoothed: match generalisation(&style.renderer) {
            Some(generalize) => bands.first().map(|&b| Smoothed::new(generalize, r, &style.mask, b, full_turn_width(r), reach, threads)),
            _ => None,
        },
        resampling,
        alpha_band,
        alpha_max: rustgis_data::raster::alpha_max(&r.data_type),
        cell: r.cell_size_m(),
        east_north: (if r.transform.pixel_width < 0.0 { -1 } else { 1 }, if r.transform.pixel_height > 0.0 { -1 } else { 1 }),
        mask: &style.mask,
    };
    let mut vals = vec![f32::NAN; bw * bh * nb];
    let mut shade = if relief.is_some() { vec![0u8; bw * bh] } else { Vec::new() };
    let mut alpha = if alpha_band.is_some() { vec![0u8; bw * bh] } else { Vec::new() };
    let mut ambient = if sky.is_some() { vec![255u8; bw * bh] } else { Vec::new() };
    let mut filled = if relief.is_some() && fill > 0.0 { vec![0u8; bw * bh] } else { Vec::new() };
    let mut rocky = if relief.is_some() && rock.is_some() { vec![0u8; bw * bh] } else { Vec::new() };
    let threads = threads.clamp(1, bh);
    let rows = bh.div_ceil(threads.max(1));
    each_chunk(
        threads,
        vals.chunks_mut(rows * bw * nb)
            .zip(chunks_or_empty(&mut shade, rows * bw))
            .zip(chunks_or_empty(&mut alpha, rows * bw))
            .zip(chunks_or_empty(&mut ambient, rows * bw))
            .zip(chunks_or_empty(&mut filled, rows * bw))
            .zip(chunks_or_empty(&mut rocky, rows * bw))
            .enumerate(),
        |(i, (((((v, sh), al), am), fl), ro))| pass1.rows(y0 + i * rows, v, sh, al, am, fl, ro),
    );

    if let Some(samples) = band.and_then(|b| b.samples) {
        samples.borrow_mut().add(&vals, nb);
        return;
    }

    // Dynamic range adjustment: statistics of the values in view.
    let view_stats: Option<Vec<BandStats>> =
        style.dra.then(|| (0..nb).map(|k| BandStats::from_values(&vals.iter().skip(k).step_by(nb).copied().collect::<Vec<_>>())).collect());
    let colorizer = Colorizer::new(style, r, view_stats.as_deref().or(stats));

    // Pass 2: colours, premultiplied, into a pixmap the size of the raster's screen box.
    let Some(mut lay) = Pixmap::new(bw as u32, bh as u32) else { return };
    let (vals, shade, alpha, ambient, filled, rocky) = (&vals, &shade, &alpha, &ambient, &filled, &rocky);
    each_chunk(threads, lay.data_mut().chunks_mut(rows * bw * 4).enumerate(), |(ci, out)| {
        let first = ci * rows * bw;
        // Neighbouring pixels often share their values (zoomed in, or classes): colour once.
        let mut last: Option<(&[f32], [Option<u8>; 5], Option<[u8; 4]>)> = None;
        for (j, px) in out.as_chunks_mut::<4>().0.iter_mut().enumerate() {
            let i = first + j;
            let Some(v) = vals.get(i * nb..(i + 1) * nb) else { continue };
            let (sh, al, am) = (shade.get(i).copied(), alpha.get(i).copied(), ambient.get(i).copied());
            let (fl, ro) = (filled.get(i).copied(), rocky.get(i).copied());
            let c = match last {
                Some((lv, l, c)) if l == [sh, al, am, fl, ro] && same(lv, v) => c,
                _ => {
                    let c = colorizer.color_lit(v, sh, am, fl, ro).map(|mut c| {
                        if let Some(a) = al {
                            c[3] = ((c[3] as u16 * a as u16 + 127) / 255) as u8;
                        }
                        let a = c[3] as u16;
                        let pm = |x: u8| ((x as u16 * a + 127) / 255) as u8;
                        [pm(c[0]), pm(c[1]), pm(c[2]), c[3]]
                    });
                    last = Some((v, [sh, al, am, fl, ro], c));
                    c
                }
            };
            if let Some(c) = c {
                px.copy_from_slice(&c);
            }
        }
    });
    // Drawn at its own size and fully opaque: a plain copy over, much cheaper than the
    // rasteriser's general image drawing.
    if k == 1.0 && opacity >= 1.0 {
        crate::blend_over(&mut pm.as_mut(), &lay, x0 as i64, y0 as i64);
        return;
    }
    // The preview already interpolated its source values. Upscale clipped pieces without
    // interpolating their transparent edges into adjacent pieces a second time.
    let quality =
        if style.resampling == Resampling::Bilinear && sample_clip.is_none() { FilterQuality::Bilinear } else { FilterQuality::Nearest };
    let at = Transform::from_row(k as f32, 0.0, 0.0, k as f32, (x0 as f64 * k) as f32, (y0 as f64 * k) as f32);
    // The rows it covers on screen.
    let rows = ((y0 as f64 * k).floor().max(0.0) as usize, (((y0 + bh) as f64 * k).ceil() as usize).min(pm.height() as usize));
    draw_scaled(pm, &lay, &PixmapPaint { opacity, quality, ..PixmapPaint::default() }, at, rows, threads);
}

/// A light `grid` drawn at `strength` (up to 1), unless that is 0 or the grid isn't `cells` long.
fn lit_by(grid: Option<&[u8]>, strength: f64, cells: usize) -> Option<(&[u8], f64)> {
    grid.filter(|g| strength > 0.0 && g.len() == cells).map(|g| (g, strength.min(1.0)))
}

/// Rows of the screen drawn as one band when a raster is scaled up (see [`draw_scaled`]).
const BAND: usize = 64;

/// Draws `src` onto `pm` through `at` as tiny-skia's `draw_pixmap` does, on `threads` threads.
/// The screen rows `rows` (where `src` lands) are drawn in bands of [`BAND`] rows, each on its
/// own as the same rows of `pm` with `at` moved up by the band's top, and the threads take runs
/// of whole bands: the bands are the same on any number of threads, so the pixels are too.
/// (Moving `at` rounds a bilinear sample a unit differently here and there from drawing the
/// whole at once.) Scaling a frame's raster up to a high-density screen on one thread took more
/// than half the frame (#1792).
fn draw_scaled(pm: &mut Pixmap, src: &Pixmap, paint: &PixmapPaint, at: Transform, (top, bottom): (usize, usize), threads: usize) {
    let (w, stride) = (pm.width(), pm.width() as usize * 4);
    let bottom = bottom.min(pm.height() as usize);
    let Some(covered) = pm.data_mut().get_mut(top.min(bottom) * stride..bottom * stride) else { return };
    let bands = (bottom.saturating_sub(top)).div_ceil(BAND);
    if bands == 0 {
        return;
    }
    let threads = threads.clamp(1, bands);
    let run = bands.div_ceil(threads) * BAND;
    each_chunk(threads, covered.chunks_mut(run * stride).enumerate(), |(i, data)| {
        for (j, band) in data.chunks_mut(BAND * stride).enumerate() {
            let h = (band.len() / stride) as u32;
            let first = top + i * run + j * BAND;
            if let Some(mut part) = tiny_skia::PixmapMut::from_bytes(band, w, h) {
                part.draw_pixmap(0, 0, src.as_ref(), paint, at.post_translate(0.0, -(first as f32)), None);
            }
        }
    });
}

/// The most relief cells in view whose water levels a draw keeps (16 MB): past that a cell is
/// smaller than a pixel, so few pixels share one and each is looked up as it comes.
const MAX_WATER_CELLS: usize = 1 << 22;

/// A cell's water level not looked up yet ([`WaterCells`]).
const UNREAD: u32 = u32::MAX;

/// The terrain's water over a Shaded Relief's cells for one draw (#1915): each cell's level is
/// looked up once, at its centre, however many pixels and lights read it (on a projected DEM each
/// lookup projects the centre to Web Mercator).
struct WaterCells<'a> {
    water: &'a Water,
    /// The first column and row of the cells kept, and how many columns a row.
    origin: (i64, i64),
    cols: i64,
    /// Each kept cell's level (`f32` bits), NaN where it is dry, [`UNREAD`] until looked up.
    levels: Vec<std::sync::atomic::AtomicU32>,
}

impl<'a> WaterCells<'a> {
    /// The water over the cells of `r` that the source positions in `grid` reach, with a margin of
    /// two cells (a light's neighbours); none kept when they are more than [`MAX_WATER_CELLS`].
    fn new(water: &'a Water, r: &Raster, grid: &[Option<(f64, f64)>]) -> WaterCells<'a> {
        let (mut c0, mut r0, mut c1, mut r1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for (c, row) in grid.iter().flatten() {
            // In the raster's columns, a part of a whole turn's a turn on (#3345), as each pixel is
            // read.
            let c = if r.full_turn_width().is_none() { r.wrap_col(*c) } else { *c };
            (c0, r0, c1, r1) = (c0.min(c), r0.min(*row), c1.max(c), r1.max(*row));
        }
        let clamp = |v: f64, n: u32| if v.is_finite() { (v.floor() as i64).clamp(0, i64::from(n)) } else { 0 };
        let (c0, c1) = (clamp(c0 - 2.0, r.width), clamp(c1 + 3.0, r.width));
        let (r0, r1) = (clamp(r0 - 2.0, r.height), clamp(r1 + 3.0, r.height));
        let (cols, rows) = ((c1 - c0).max(0), (r1 - r0).max(0));
        let n = usize::try_from(cols.saturating_mul(rows)).unwrap_or(usize::MAX);
        let levels = if n <= MAX_WATER_CELLS { (0..n).map(|_| std::sync::atomic::AtomicU32::new(UNREAD)).collect() } else { Vec::new() };
        WaterCells { water, origin: (c0, r0), cols: if levels.is_empty() { 0 } else { cols }, levels }
    }

    /// The level (metres) of the water at the centre of the cell `(ci, ri)` of `r`, when a lake
    /// holds it; as an `f32`, kept or not.
    fn level(&self, r: &Raster, (ci, ri): (i64, i64)) -> Option<f64> {
        let (dc, dr) = (ci - self.origin.0, ri - self.origin.1);
        let slot = (dc >= 0 && dr >= 0 && dc < self.cols)
            .then(|| usize::try_from(dr * self.cols + dc).ok())
            .flatten()
            .and_then(|i| self.levels.get(i));
        let read = |slot: Option<&std::sync::atomic::AtomicU32>| {
            let lonlat = r.transformer().to_lonlat(r.transform.to_world(ci as f64 + 0.5, ri as f64 + 0.5));
            let level = lonlat.and_then(|ll| self.water.level(lonlat_to_merc(ll))).map_or(f32::NAN, |l| l as f32);
            if let Some(slot) = slot {
                slot.store(level.to_bits(), std::sync::atomic::Ordering::Relaxed);
            }
            level
        };
        let level = match slot.map(|s| s.load(std::sync::atomic::Ordering::Relaxed)) {
            Some(bits) if bits != UNREAD => f32::from_bits(bits),
            _ => read(slot),
        };
        (!level.is_nan()).then_some(f64::from(level))
    }
}

/// The most cells a Shaded Relief's table of sums for its detail on flat ground covers (48 MiB
/// with their counts), about 2000 × 2000 cells in view: past that each mean is summed as it comes,
/// which is slower.
const MAX_FLAT_CELLS: usize = 1 << 22;

/// The mean heights a Shaded Relief's detail on flat ground (#3143) reads, for one draw: a table
/// of sums over the cells the view reaches, each corner holding the sum and count of the valid
/// heights above and left of it, so a cell's mean takes four reads of each, whatever its size.
struct FlatMeans {
    flats: Flats,
    /// The first column and row of the table's cells, and how many columns and rows.
    origin: (i64, i64),
    cols: i64,
    rows: i64,
    /// `(cols + 1) × (rows + 1)` corners, row by row.
    sums: Vec<f64>,
    counts: Vec<u32>,
}

impl FlatMeans {
    /// The table over the cells of `band` of `r` that the source positions in `grid` reach, with
    /// a margin of the neighbourhood and a light's neighbours; empty past [`MAX_FLAT_CELLS`]. A
    /// whole turn's columns (`wrap_width`) run on past its edges, as its neighbours do. A size
    /// past [`Flats::MAX_SIZE`] (a project written by hand) counts as that.
    fn new(flats: Flats, r: &Raster, mask: &RasterMask, band: usize, wrap_width: Option<i64>, grid: &[Option<(f64, f64)>]) -> FlatMeans {
        let flats = Flats { size: flats.size.min(Flats::MAX_SIZE), ..flats };
        let margin = i64::from(flats.size) + 2;
        let ((c0, c1), (r0, r1)) = cells_reached(r, grid, wrap_width, (margin, margin));
        let (cols, rows) = ((c1 - c0).max(0), (r1 - r0).max(0));
        let corners = usize::try_from((cols + 1).saturating_mul(rows + 1)).unwrap_or(usize::MAX);
        let mut means = FlatMeans { flats, origin: (c0, r0), cols: 0, rows: 0, sums: Vec::new(), counts: Vec::new() };
        if corners > MAX_FLAT_CELLS || cols == 0 || rows == 0 {
            return means;
        }
        let stride = cols as usize + 1;
        let (mut sums, mut counts) = (vec![0.0; corners], vec![0u32; corners]);
        for j in 0..rows as usize {
            let (mut sum, mut count) = (0.0, 0);
            for i in 0..cols as usize {
                if let Some(v) = value(r, mask, band, c0 + i as i64, r0 + j as i64, wrap_width) {
                    sum += f64::from(v);
                    count += 1;
                }
                let (above, at) = (j * stride + i + 1, (j + 1) * stride + i + 1);
                sums[at] = sums[above] + sum;
                counts[at] = counts[above] + count;
            }
        }
        (means.cols, means.rows, means.sums, means.counts) = (cols, rows, sums, counts);
        means
    }

    /// The mean of the valid heights of `band` within the neighbourhood of the cell `(ci, ri)`:
    /// from the table when it covers it (a whole turn's column a turn either way), or else summed
    /// cell by cell. `None` when none is valid.
    fn mean(&self, r: &Raster, mask: &RasterMask, band: usize, wrap_width: Option<i64>, (ci, ri): (i64, i64)) -> Option<f64> {
        let s = i64::from(self.flats.size);
        let (w, h) = (i64::from(r.width), i64::from(r.height));
        let (y0, y1) = ((ri - s).max(0), (ri + s + 1).min(h));
        let (x0, x1) = if wrap_width.is_some() { (ci - s, ci + s + 1) } else { ((ci - s).max(0), (ci + s + 1).min(w)) };
        let turns: &[i64] = if wrap_width.is_some() { &[0, -w, w] } else { &[0] };
        let (ox, oy) = self.origin;
        for turn in turns {
            let (x0, x1) = (x0 + turn, x1 + turn);
            if x0 >= ox && x1 <= ox + self.cols && y0 >= oy && y1 <= oy + self.rows {
                let stride = self.cols + 1;
                let at = |x: i64, y: i64| ((y - oy) * stride + (x - ox)) as usize;
                let (a, b, c, d) = (at(x0, y0), at(x1, y0), at(x0, y1), at(x1, y1));
                let sum = self.sums[d] - self.sums[b] - self.sums[c] + self.sums[a];
                let n = self.counts[d] + self.counts[a] - self.counts[b] - self.counts[c];
                return (n > 0).then(|| sum / f64::from(n));
            }
        }
        mean_by_cells(r, mask, band, wrap_width, (x0, x1), (y0, y1))
    }
}

/// The columns and rows (half-open) of `r` that the source positions in `grid` reach, `margin`
/// cells (columns, rows) past them, within the grid; a whole turn's columns (`wrap_width`) run on
/// past either edge, round the turn as often as the margin reaches.
fn cells_reached(r: &Raster, grid: &[Option<(f64, f64)>], wrap_width: Option<i64>, margin: (i64, i64)) -> ((i64, i64), (i64, i64)) {
    let (mut c0, mut r0, mut c1, mut r1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
    for (c, row) in grid.iter().flatten() {
        // A part of a whole turn (#3345) has its columns a turn on ([`Raster::wrap_col`]), as each
        // pixel is read; a whole turn reaches past its edges below.
        let c = if wrap_width.is_none() { r.wrap_col(*c) } else { *c };
        (c0, r0, c1, r1) = (c0.min(c), r0.min(*row), c1.max(c), r1.max(*row));
    }
    let (w, h) = (i64::from(r.width), i64::from(r.height));
    let edge = |v: f64, lo: i64, hi: i64| if v.is_finite() { (v.floor() as i64).clamp(lo, hi) } else { 0 };
    let (lo, hi) = if wrap_width.is_some() { (-w - margin.0, 2 * w + margin.0) } else { (0, w) };
    let (mx, my) = (margin.0 as f64, margin.1 as f64);
    ((edge(c0 - mx, lo, hi), edge(c1 + mx + 1.0, lo, hi)), (edge(r0 - my, 0, h), edge(r1 + my + 1.0, 0, h)))
}

/// The most cells a generalised Shaded Relief (#3145) smooths for one draw, about 2000 × 2000 in
/// view with the filter's reach (64 MiB while it works, its work space included, and 32 MiB kept
/// for the draw): past that it smooths square blocks of cells, as few to a block as fit.
const MAX_SMOOTH_CELLS: usize = 1 << 22;

/// The most cells a generalised Shaded Relief reads for one draw's blocks (16 Mi cells, on the
/// draw's threads): past that, a block is the mean of a regular sample of its cells, one every so
/// many each way, rather than of them all.
const MAX_SMOOTH_READS: usize = 1 << 24;

/// How many cells a generalised relief's smoothing keeps and reads, at most (see
/// [`MAX_SMOOTH_CELLS`] and [`MAX_SMOOTH_READS`]).
#[derive(Clone, Copy)]
struct SmoothLimits {
    cells: usize,
    reads: usize,
}

/// How many cells past those it lights a smoothing of `sigma` cells, in blocks of `step`, reads:
/// its boxes' reach, and a light's neighbours.
fn smoothing_reach(sigma: f64, step: i64) -> i64 {
    (box_radii(sigma / step as f64).iter().sum::<usize>() as i64 + 1).saturating_mul(step).saturating_add(2)
}

/// A Shaded Relief's generalisation, in metres, as drawn: none when it isn't one or is 0 or less
/// (NaN too), and past [`GENERALIZE_MAX`] (a file written by hand) the widest.
fn generalisation(renderer: &RasterRenderer) -> Option<f64> {
    match renderer {
        RasterRenderer::ShadedRelief { generalize, .. } if *generalize > 0.0 => Some(generalize.min(GENERALIZE_MAX)),
        _ => None,
    }
}

/// The pixels `from` to `to` (half-open) of a level `len` pixels long, `pad` past each side and
/// one more past the end, kept on the level whatever the pad.
fn padded((from, to): (u32, u32), pad: u32, len: u32) -> (u32, u32) {
    (from.saturating_sub(pad), to.saturating_add(pad).saturating_add(1).min(len))
}

/// [`smoothing_reach`] along the rows and down the columns, for a Gaussian of `sx` and `sy` cells,
/// in the blocks it is smoothed in ([`block_step`]).
fn generalised_reach(sx: f64, sy: f64) -> (i64, i64) {
    let step = block_step(sx.max(sy));
    (smoothing_reach(sx, step), smoothing_reach(sy, step))
}

/// How sparse the sample of a block of `step` cells a side is: every `every`-th cell each way, from
/// `every / 2`, as dense as keeps `blocks` such blocks within `reads` cells read, the cells counted
/// as the sample reads them; every cell when they fit, one a block at the sparsest.
fn sample_every(step: i64, blocks: usize, reads: usize) -> i64 {
    let read = |every: i64| {
        let per_side = (step - every / 2 + every - 1) / every;
        i64::try_from(blocks).unwrap_or(i64::MAX).saturating_mul(per_side.saturating_mul(per_side))
    };
    let reads = i64::try_from(reads).unwrap_or(i64::MAX);
    let per_block = (reads / i64::try_from(blocks.max(1)).unwrap_or(i64::MAX)).max(1) as f64;
    // From just under the estimate, as few steps as reach it.
    let mut every = (((step as f64 / per_block.sqrt()).ceil() as i64) - 1).clamp(1, step.max(1));
    while every < step && read(every) > reads {
        every += 1;
    }
    every
}

/// The heights a generalised Shaded Relief (#3145) lights, for one draw: over the cells the view
/// reaches, and the filter's reach past them, the valid heights smoothed with a Gaussian of a
/// size in metres (three box passes each way), no data left out (each height is the filter's
/// weighted mean of the valid ones). With more cells than [`MAX_SMOOTH_CELLS`] (its work space
/// counted), or a Gaussian wider than [`rustgis_map::generalize::MAX_SIGMA_CELLS`] cells, it smooths square blocks of cells
/// and reads between the blocks' centres. A block is the mean height of its cells, or, past
/// [`MAX_SMOOTH_READS`] cells, of a regular sample of them. Blocks sit on the grid, at multiples of
/// their size, so where the view is doesn't move them.
struct Smoothed {
    /// The first column and row of the cells it covers, and how many columns and rows of them.
    origin: (i64, i64),
    span: (i64, i64),
    /// Cells to a block's side: 1 unless the view holds too many or the Gaussian is too wide.
    step: i64,
    /// How many blocks a row.
    cols: i64,
    /// Each block's smoothed height, row by row, NaN where no valid height is near.
    heights: Vec<f64>,
}

impl Smoothed {
    fn new(
        metres: f64,
        r: &Raster,
        mask: &RasterMask,
        band: usize,
        wrap_width: Option<i64>,
        grid: &[Option<(f64, f64)>],
        threads: usize,
    ) -> Smoothed {
        let limits = SmoothLimits { cells: MAX_SMOOTH_CELLS, reads: MAX_SMOOTH_READS };
        Smoothed::within(metres, r, mask, band, wrap_width, grid, limits, threads)
    }

    /// [`Smoothed::new`] in at most `limits.cells` blocks, or their worth of work space, reading at
    /// most about `limits.reads` cells, the rows read and filtered on `threads` threads.
    #[expect(clippy::too_many_arguments, reason = "new's settings, and the limits and threads tests choose")]
    fn within(
        metres: f64,
        r: &Raster,
        mask: &RasterMask,
        band: usize,
        wrap_width: Option<i64>,
        grid: &[Option<(f64, f64)>],
        limits: SmoothLimits,
        threads: usize,
    ) -> Smoothed {
        let (sy, max_cells, threads) = (generalise_sigma(metres, r, (1.0, 1.0), 0.0).1, limits.cells.max(1), threads.max(1));
        let mut step = 1i64;
        loop {
            // The filter's reach: along the rows, as far as it is widest, at the rows nearest a pole.
            let reach_y = smoothing_reach(sy, step);
            let (_, (r0, r1)) = cells_reached(r, grid, wrap_width, (0, reach_y));
            let sx = |row: f64| generalise_sigma(metres, r, (1.0, 1.0), row).0;
            let widest = sx(r0 as f64).max(sx(r1 as f64));
            // Blocks wide enough that the Gaussian fits the widest kernel.
            let fits = block_step(widest.max(sy));
            if fits > step {
                step = fits;
                continue;
            }
            let reach_x = smoothing_reach(widest, step);
            let ((c0, c1), (r0, r1)) = cells_reached(r, grid, wrap_width, (reach_x, reach_y));
            // On the grid's multiples of the block's size.
            let (c0, r0) = (c0.div_euclid(step) * step, r0.div_euclid(step) * step);
            let span = ((c1 - c0).max(0), (r1 - r0).max(0));
            let (cols, rows) = ((span.0 + step - 1) / step, (span.1 + step - 1) / step);
            // In `f64`s: the blocks' sums and counts, the passes down the columns (a line and its
            // two copies), and a worker's two copies of a row, each line as long as the longest row
            // or column with the boxes' reach either side. The block size is chosen for one worker,
            // so it is the same on any number of threads; more work only where their lines fit.
            // Past the grid's size a block can't grow any use, whatever the budget.
            let line = cols.max(rows).saturating_add(2 * (reach_x.max(reach_y) / step + 1));
            let base = cols.saturating_mul(rows).saturating_mul(2).saturating_add(line.saturating_mul(3));
            let budget = 2 * max_cells as i64;
            let words = base.saturating_add(line.saturating_mul(2));
            if words > budget && step <= i64::from(r.width.max(r.height)) {
                step = ((step as f64 * (words as f64 / budget as f64).sqrt()).ceil() as i64).max(step + 1);
                continue;
            }
            let workers = (budget.saturating_sub(base) / line.saturating_mul(2).max(1)).clamp(1, threads as i64) as usize;
            let blocks = (cols * rows) as usize;
            // Every `every`-th cell of a block each way, so as to read at most the cap.
            let cells = span.0.saturating_mul(span.1);
            let every = if cells <= limits.reads as i64 { 1 } else { sample_every(step, blocks, limits.reads.max(1)) };
            // Each block's sum of the valid heights read and their count, then both smoothed alike.
            let (mut sums, mut counts) = (vec![0.0; blocks], vec![0.0; blocks]);
            let width = cols.max(1) as usize;
            let band_rows = (rows.max(1) as usize).div_ceil(workers);
            each_chunk(
                workers,
                sums.chunks_mut(band_rows * width).zip(counts.chunks_mut(band_rows * width)).enumerate(),
                |(k, (sums, counts))| {
                    let (mut buf, mut tmp) = (Vec::new(), Vec::new());
                    for (n, (sums, counts)) in sums.chunks_mut(width).zip(counts.chunks_mut(width)).enumerate() {
                        let j = (k * band_rows + n) as i64;
                        for (i, (sum, count)) in sums.iter_mut().zip(counts.iter_mut()).enumerate() {
                            let (bc, br) = (c0 + i as i64 * step, r0 + j * step);
                            let (ce, re) = ((bc + step).min(c1), (br + step).min(r1));
                            // From `every / 2` in, or a block's last cell where it is narrower.
                            let (fc, fr) = ((every / 2).min(ce - bc - 1).max(0), (every / 2).min(re - br - 1).max(0));
                            for row in (br + fr..re).step_by(every as usize) {
                                for col in (bc + fc..ce).step_by(every as usize) {
                                    if let Some(v) = value(r, mask, band, col, row, wrap_width) {
                                        (*sum, *count) = (*sum + f64::from(v), *count + 1.0);
                                    }
                                }
                            }
                        }
                        let radii = box_radii(sx((r0 + j * step) as f64 + step as f64 / 2.0) / step as f64);
                        box_passes(sums, radii, &mut buf, &mut tmp);
                        box_passes(counts, radii, &mut buf, &mut tmp);
                    }
                },
            );
            let (mut line, mut buf, mut tmp) = (Vec::new(), Vec::new(), Vec::new());
            for grid in [&mut sums, &mut counts] {
                for c in 0..width {
                    line.clear();
                    line.extend(grid.iter().skip(c).step_by(width).copied());
                    box_passes(&mut line, box_radii(sy / step as f64), &mut buf, &mut tmp);
                    for (k, v) in line.iter().enumerate() {
                        grid[k * width + c] = *v;
                    }
                }
            }
            // Each height in its sum's place. A weight this small is what the passes leave of none.
            for (s, n) in sums.iter_mut().zip(&counts) {
                *s = if *n > 1e-9 { *s / n } else { f64::NAN };
            }
            return Smoothed { origin: (c0, r0), span, step, cols, heights: sums };
        }
    }

    /// The smoothed height at the cell `(ci, ri)`'s centre (a whole turn's column a turn either
    /// way), read between the blocks' centres when they are larger than a cell; `None` outside the
    /// cells covered or where no valid height is near.
    fn height(&self, (ci, ri): (i64, i64), wrap_width: Option<i64>) -> Option<f64> {
        let turns: &[i64] = match wrap_width {
            Some(w) => &[0, -w, w],
            None => &[0],
        };
        let inside = |&(dc, dr): &(i64, i64)| (0..self.span.0).contains(&dc) && (0..self.span.1).contains(&dr);
        let (dc, dr) = turns.iter().map(|t| (ci + t - self.origin.0, ri - self.origin.1)).find(inside)?;
        let rows = (self.span.1 + self.step - 1) / self.step;
        let at = |i: i64, j: i64| self.heights.get((j.clamp(0, rows - 1) * self.cols + i.clamp(0, self.cols - 1)) as usize).copied();
        if self.step == 1 {
            return at(dc, dr).filter(|h| h.is_finite());
        }
        // Between the centres of the four blocks around it, those with a height.
        let step = self.step as f64;
        let (x, y) = ((dc as f64 + 0.5) / step - 0.5, (dr as f64 + 0.5) / step - 0.5);
        let (i, j, fx, fy) = (x.floor() as i64, y.floor() as i64, x - x.floor(), y - y.floor());
        let (mut sum, mut weight) = (0.0, 0.0);
        for (di, dj, w) in [(0, 0, (1.0 - fx) * (1.0 - fy)), (1, 0, fx * (1.0 - fy)), (0, 1, (1.0 - fx) * fy), (1, 1, fx * fy)] {
            if let Some(h) = at(i + di, j + dj).filter(|h| h.is_finite()) {
                (sum, weight) = (sum + h * w, weight + w);
            }
        }
        (weight > 0.0).then_some(sum / weight)
    }
}

/// The mean of the valid heights of `band` of `r` over the columns `x` and rows `y` (half-open),
/// read one by one; `None` when none is valid.
fn mean_by_cells(r: &Raster, mask: &RasterMask, band: usize, wrap_width: Option<i64>, x: (i64, i64), y: (i64, i64)) -> Option<f64> {
    let (mut sum, mut n) = (0.0, 0u32);
    for row in y.0..y.1 {
        for col in x.0..x.1 {
            if let Some(v) = value(r, mask, band, col, row, wrap_width) {
                sum += f64::from(v);
                n += 1;
            }
        }
    }
    (n > 0).then(|| sum / f64::from(n))
}

/// What pass 1 of [`draw`] reads: where each screen pixel falls in the raster, and how to
/// sample it there.
struct Pass1<'a> {
    r: &'a Raster,
    clip: Option<&'a SampleClip>,
    view: &'a View,
    place: Place<'a>,
    /// The direct operation from the map's system to the raster's ([`direct_of`]).
    direct: Option<&'a Reprojection>,
    k: f64,
    /// A rotated raster's centre on screen and the sine and cosine of its back-rotation.
    rotated: Option<((f64, f64), f64, f64)>,
    x0: usize,
    gx0: usize,
    y0: usize,
    bw: usize,
    /// Exact source positions every `STEP` pixels, `gw` to a row.
    grid: &'a [Option<(f64, f64)>],
    gw: usize,
    /// Where the pixels of each grid point's place fall in the raster: `grid`, or for a turned
    /// raster its points turned back about its centre.
    /// Whether a relief's cells' lights are kept ([`CellLights`]): the page is finer than the
    /// grid somewhere.
    lit_once: bool,
    /// Columns between neighbouring grid points further apart than this straddle a geographic
    /// grid's jump at the antimeridian (or the map's edge): not interpolated across.
    seam: f64,
    /// Cyclic neighbours only for a geographic grid spanning exactly one turn.
    wrap_width: Option<i64>,
    bands: &'a [usize],
    /// The renderer's bands' values.
    data: Vec<Option<&'a [f32]>>,
    relief: Option<(f64, f64, f64)>,
    /// The light cast shadows leave on each cell, and how dark they are drawn (0 to 1).
    shadow: Option<(&'a [u8], f64)>,
    /// The share of the sky each cell sees, and how much it scales the ambient light (0 to 1).
    sky: Option<(&'a [u8], f64)>,
    /// The texture's light on each cell (#3146), and how much it darkens the direct light (0 to 1).
    texture: Option<(&'a [u8], f64)>,
    /// How the light turns on each cell toward the major landforms (#3149): its sun and fill light
    /// come from the azimuth turned.
    turns: Option<&'a [u8]>,
    /// The fill light's strength (0 to 1; 0, none), see [`FILL_ALTITUDE`].
    fill: f64,
    /// Shaded Relief's rock on steep slopes, when it has one.
    rock: Option<Rock>,
    /// Shaded Relief's terrain type (see [`relief_hillshade`]): the sun's light only.
    terrain_type: f64,
    /// The terrain's water, for Shaded Relief: its cells take its level and flat ground's light.
    water: Option<WaterCells<'a>>,
    /// Shaded Relief's detail on flat ground, when it has some.
    flats: Option<FlatMeans>,
    /// A generalised Shaded Relief's smoothed heights, which its slopes' lights read.
    smoothed: Option<Smoothed>,
    resampling: Resampling,
    alpha_band: Option<usize>,
    /// The alpha band's opaque value (its pixel type's: 65535 for 16 bits).
    alpha_max: f32,
    cell: (f64, f64),
    /// The grid steps (columns, rows) that lead east and north: -1 for a grid stored right to left
    /// or bottom up, which the hillshade's north-up window must undo.
    east_north: (i64, i64),
    /// Values drawn as no data.
    mask: &'a RasterMask,
}

impl Pass1<'_> {
    /// Fills the band values (and hillshade, alpha, ambient and fill light and share of rock, when
    /// kept) of the screen rows from `py0` on, as many as `vals` holds.
    fn rows(
        &self,
        py0: usize,
        vals: &mut [f32],
        shade: &mut [u8],
        alpha: &mut [u8],
        ambient: &mut [u8],
        filled: &mut [u8],
        rocky: &mut [u8],
    ) {
        let (r, bw, nb) = (self.r, self.bw, self.bands.len().max(1));
        let lerp = |p: f64, q: f64, t: f64| p + (q - p) * t;
        // Each grid column's source position at this row, interpolated down the grid.
        let mut cols: Vec<Option<(f64, f64)>> = vec![None; self.gw];
        // A relief's cells' lights, each worked out once (see [`CellLights`]).
        let slots = if self.relief.is_some() && self.lit_once { light_slots(bw) } else { 0 };
        let mut table = CellLights::new(slots, self.wrap_width, r);
        for (dy, row_vals) in vals.chunks_mut(bw * nb).enumerate() {
            let py = py0 + dy;
            self.cols_at(py, &mut cols);
            // Nearest sampling: the last cell read, and the pixel it was read for.
            let mut last: Option<((i64, i64), usize)> = None;
            // Bilinear relief: the last four cells' lights, by the first's column and row; and the
            // last pixel that fell in the grid, with its source position.
            let mut quad: Option<((i64, i64), [Option<Lit>; 4])> = None;
            let mut prev: Option<(usize, f64, f64)> = None;
            // The source position of the pixel in column `dx` of this row, its column wrapped here,
            // not in `source`: the grid's columns run on across a 0..360° seam.
            let pos_at = |dx: usize| {
                let px = self.x0 + dx;
                let pos = match self.rotated {
                    // Back-rotate the screen pixel about the centre, then find its source exactly.
                    Some((centre, sin, cos)) => {
                        let (ddx, ddy) = (px as f64 + 0.5 - centre.0, py as f64 + 0.5 - centre.1);
                        source(
                            r,
                            self.view,
                            self.place,
                            self.direct,
                            self.k,
                            centre.0 + ddx * cos - ddy * sin,
                            centre.1 + ddx * sin + ddy * cos,
                        )
                    }
                    None => {
                        let u = (px - self.gx0) as f64 + 0.5;
                        let gx = (u / STEP as f64) as usize;
                        let fx = u / STEP as f64 - gx as f64;
                        match (cols.get(gx).copied().flatten(), cols.get(gx + 1).copied().flatten()) {
                            (Some(a), Some(b)) if (a.0 - b.0).abs() <= self.seam => Some((lerp(a.0, b.0, fx), lerp(a.1, b.1, fx))),
                            // Near the edge of the projection's valid area, or across a seam:
                            // transform this pixel exactly.
                            _ => source(r, self.view, self.place, self.direct, self.k, px as f64 + 0.5, py as f64 + 0.5),
                        }
                    }
                };
                pos.map(|(c, row)| (r.wrap_col(c), row))
            };
            if dy == 0 && self.rotated.is_some() && slots > 0 {
                table.follow(pos_at(0), pos_at(bw.saturating_sub(1)));
            }
            for dx in 0..bw {
                let Some((c, row)) = pos_at(dx) else { continue };
                if c < 0.0
                    || row < 0.0
                    || c >= r.width as f64
                    || row >= r.height as f64
                    || self.clip.is_some_and(|clip| !clip.cols.contains(&c) || !clip.rows.contains(&row))
                {
                    continue;
                }
                let i = dy * bw + dx;
                // How many cells one screen pixel spans here, along the row: from the last pixel in
                // the grid, or the next one on the row's first. Across a whole turn's seam the columns
                // are counted the short way round: 35.95 to 0.05 is a tenth of a cell, not 35.9.
                let last_drawn = prev.replace((dx, c, row));
                let cols_apart = |other: f64| {
                    let d = (c - other).abs();
                    self.wrap_width.map_or(d, |w| d.min(w as f64 - d))
                };
                let span = || match last_drawn {
                    Some((pdx, pc, pr)) => cols_apart(pc).hypot(row - pr) / (dx - pdx) as f64,
                    None => pos_at(dx + 1).map_or(0.0, |(nc, nr)| cols_apart(nc).hypot(nr - row)),
                };
                // Truncating is flooring here (both are at least 0), and much cheaper.
                let cell = (c as i64, row as i64);
                // The same cell as the last pixel, sampled nearest: the same values.
                if self.resampling == Resampling::Nearest && self.relief.is_none() {
                    if let Some((lc, ldx)) = last
                        && lc == cell
                    {
                        if let Some(&la) = alpha.get(dy * bw + ldx)
                            && let Some(a) = alpha.get_mut(i)
                        {
                            *a = la;
                        }
                        row_vals.copy_within(ldx * nb..(ldx + 1) * nb, dx * nb);
                        continue;
                    }
                    last = Some((cell, dx));
                }
                if let (Some(ab), Some(a)) = (self.alpha_band, alpha.get_mut(i)) {
                    *a = r.value(ab, cell.0, cell.1).map(|v| ((v / self.alpha_max).clamp(0.0, 1.0) * 255.0).round() as u8).unwrap_or(0);
                    if *a == 0 {
                        continue;
                    }
                }
                if self.resampling == Resampling::Nearest {
                    // The cell is in the grid (checked above): read each band at one index.
                    let at = cell.1 as usize * r.width as usize + cell.0 as usize;
                    for (bi, data) in self.data.iter().enumerate() {
                        if let (Some(slot), Some(v)) = (row_vals.get_mut(dx * nb + bi), data.and_then(|d| d.get(at))) {
                            *slot = if r.is_valid(*v) && !self.mask.hides(*v) { *v } else { f32::NAN };
                        }
                    }
                } else {
                    for (bi, b) in self.bands.iter().enumerate() {
                        if let Some(slot) = row_vals.get_mut(dx * nb + bi) {
                            *slot = sample(r, self.mask, *b, c, row, self.resampling, self.wrap_width);
                        }
                    }
                }
                // On the water the relief's colour is the lake's level's, as even as its light: a
                // cell whose centre is in a lake, as `light` has it.
                if let Some(level) = self.water_level(cell)
                    && let Some(slot) = row_vals.get_mut(dx * nb)
                    && !slot.is_nan()
                {
                    *slot = level as f32;
                }
                if let (Some(relief), Some(&b)) = (self.relief, self.bands.first()) {
                    // Bilinear: the light blended between the four cells around the point, as the
                    // band values are (#1880). Nearest, or no cell around it lit: its own cell's.
                    // So too where a cell is a pixel across or less: the blend can't be seen there,
                    // and each pixel would work out four new lights.
                    let blended = (self.resampling == Resampling::Bilinear && span() < 1.0).then(|| {
                        let (x, y) = (c - 0.5, row - 0.5);
                        let at = (x.floor() as i64, y.floor() as i64);
                        let mut cell_light = |i, j| table.light(self, b, relief, (i, j));
                        let lights = match quad {
                            Some((q, lights)) if q == at => lights,
                            // One cell east or west: two of the lights are the last four's.
                            Some(((qi, qj), [_, ne, _, se])) if qj == at.1 && qi + 1 == at.0 => {
                                [ne, cell_light(at.0 + 1, at.1), se, cell_light(at.0 + 1, at.1 + 1)]
                            }
                            Some(((qi, qj), [nw, _, sw, _])) if qj == at.1 && qi - 1 == at.0 => {
                                [cell_light(at.0, at.1), nw, cell_light(at.0, at.1 + 1), sw]
                            }
                            _ => [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(di, dj)| cell_light(at.0 + di, at.1 + dj)),
                        };
                        quad = Some((at, lights));
                        blend(lights, x - x.floor(), y - y.floor())
                    });
                    let light = match blended.flatten() {
                        Some(light) => light,
                        None => table.own(self, b, relief, cell),
                    };
                    if let Some(s) = shade.get_mut(i) {
                        *s = light.direct.round().clamp(0.0, 255.0) as u8;
                    }
                    if self.sky.is_some()
                        && let Some(a) = ambient.get_mut(i)
                    {
                        *a = light.ambient.round().clamp(0.0, 255.0) as u8;
                    }
                    if let Some(f) = filled.get_mut(i) {
                        *f = light.fill.round().clamp(0.0, 255.0) as u8;
                    }
                    if let Some(ro) = rocky.get_mut(i) {
                        *ro = light.rock.round().clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    }

    /// The level (metres) of the terrain's water at the centre of the cell `(ci, ri)`, when a
    /// lake holds it.
    fn water_level(&self, cell: (i64, i64)) -> Option<f64> {
        self.water.as_ref()?.level(self.r, cell)
    }

    /// The lights on the relief's cell `(ci, ri)`, from 0 to 255 and not rounded: the direct
    /// light, the hillshade of its 3 × 3 window (its gradient reshaped by the terrain type, see
    /// [`relief_hillshade`]) times what the cast shadows leave on it; and the
    /// ambient light, scaled by the sky the cell sees; the fill light (see [`FILL_ALTITUDE`]), which
    /// nothing shadows; and its share of rock (see [`Rock::share`]), from the ground's own slope in
    /// the same window. Generalised (#3145), the window holds the smoothed heights (see
    /// [`Smoothed`]). `centre` is the cell's height, and stands in for a neighbour that is no data,
    /// masked or outside the grid. Every light a cell gets is worked out here, so that
    /// [`blend`] smooths each of them.
    fn light(&self, band: usize, (az, alt, zf): (f64, f64, f64), (ci, ri): (i64, i64), centre: f64) -> Lit {
        #[cfg(test)]
        LIGHTS_WORKED.with(|n| n.set(n.get() + 1));
        let r = self.r;
        // A water cell (#1915): flat ground's own light, with no cast shadow, the whole sky and no
        // fill or rock (both are nothing on flat ground).
        if self.water_level((ci, ri)).is_some() {
            let direct = f64::from(hillshade(&[0.0; 9], self.cell.0, self.cell.1, az, alt, zf));
            return Lit { direct, ambient: 255.0, fill: 0.0, rock: 0.0 };
        }
        // Generalised (#3145), the window's heights are the smoothed ones, where the ground has one.
        let height = |c: i64, row: i64| {
            let own = value(r, self.mask, band, c, row, self.wrap_width).map(f64::from);
            match &self.smoothed {
                Some(smoothed) => own.and_then(|_| smoothed.height((c, row), self.wrap_width)),
                None => own,
            }
        };
        let mid = if self.smoothed.is_some() { height(ci, ri).unwrap_or(centre) } else { centre };
        let mut z = [mid; 9];
        for (k, (dx, dy)) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (0, 0), (1, 0), (-1, 1), (0, 1), (1, 1)].into_iter().enumerate() {
            let (dx, dy) = (dx * self.east_north.0, dy * self.east_north.1);
            z[k] = height(ci + dx, ri + dy).unwrap_or(mid);
        }
        let at = ri as usize * r.width as usize + ci as usize;
        // Adapted to the landforms (#3149), the sun (and the fill light opposite it) turns here.
        let az = self.turns.and_then(|t| t.get(at)).map_or(az, |b| (az + rustgis_map::adapt::byte_turn(*b)).rem_euclid(360.0));
        // What a grid of 0 (none) to 255 (all) leaves of a light, at `strength`.
        let left = |grid: Option<(&[u8], f64)>| {
            grid.and_then(|(grid, strength)| grid.get(at).map(|v| 1.0 - strength * (1.0 - f64::from(*v) / 255.0)))
        };
        // The terrain type reshapes the gradient for the sun's light alone (#3142): the fill light
        // and rock below, like the cast shadows and the sky, keep the ground's own slope.
        let mut direct = f64::from(relief_hillshade(&z, self.cell.0, self.cell.1, az, alt, zf, self.terrain_type));
        // Flat ground's detail (#3143): its height above its neighbourhood moves its light. Ground
        // as steep as `Flats::SLOPE` or more is left as it was.
        if let Some(flats) = &self.flats {
            let degrees = slope(&z, self.cell.0, self.cell.1);
            if degrees < Flats::SLOPE
                && let Some(mean) = flats.mean(r, self.mask, band, self.wrap_width, (ci, ri))
            {
                direct = (direct + flats.flats.shift(degrees, centre - mean)).clamp(0.0, 255.0);
            }
        }
        if let Some(left) = left(self.shadow) {
            direct *= left;
        }
        // The texture (#3146) darkens the valleys and leaves the ridges, as a shadow would.
        if let Some(left) = left(self.texture) {
            direct *= left;
        }
        // The fill light lights only what turns to it more than flat ground does, so it opens the
        // slopes away from the sun without lifting the whole map.
        let fill = if self.fill > 0.0 {
            let toward = f64::from(hillshade(&z, self.cell.0, self.cell.1, (az + 180.0) % 360.0, FILL_ALTITUDE, zf));
            self.fill * (toward - FILL_FLAT).max(0.0)
        } else {
            0.0
        };
        let rock = self.rock.map_or(0.0, |rock| rock.share(slope(&z, self.cell.0, self.cell.1)) * 255.0);
        Lit { direct, ambient: left(self.sky).map_or(255.0, |left| left * 255.0), fill, rock }
    }

    /// The lights of the cell `(i, j)`, or none when it is no data, masked or outside the grid; a
    /// column past a whole turn's edge wraps.
    fn cell_light(&self, band: usize, relief: (f64, f64, f64), (i, j): (i64, i64)) -> Option<Lit> {
        let ci = self.wrap_width.map_or(i, |w| i.rem_euclid(w));
        if ci < 0 || j < 0 || ci >= i64::from(self.r.width) || j >= i64::from(self.r.height) {
            return None;
        }
        let centre = value(self.r, self.mask, band, ci, j, self.wrap_width)?;
        Some(self.light(band, relief, (ci, j), f64::from(centre)))
    }

    /// Each grid column's source position at the screen row `py`, interpolated down the grid
    /// (`None` where a neighbour has none, or across a seam), into `cols`.
    fn cols_at(&self, py: usize, cols: &mut [Option<(f64, f64)>]) {
        let lerp = |p: f64, q: f64, t: f64| p + (q - p) * t;
        let v = (py - self.y0) as f64 + 0.5;
        let gy = (v / STEP as f64) as usize;
        let fy = v / STEP as f64 - gy as f64;
        let g = |x: usize, y: usize| self.grid.get(y * self.gw + x).copied().flatten();
        for (gx, c) in cols.iter_mut().enumerate() {
            *c = match (g(gx, gy), g(gx, gy + 1)) {
                (Some(a), Some(b)) if (a.0 - b.0).abs() <= self.seam => Some((lerp(a.0, b.0, fy), lerp(a.1, b.1, fy))),
                _ => None,
            };
        }
    }
}

/// How high a Shaded Relief's fill light is, in degrees: it comes from the side opposite the sun,
/// high enough not to draw long gradients of its own.
const FILL_ALTITUDE: f64 = 55.0;

/// The fill light's hillshade (0–255) on flat ground, rounded as [`hillshade`] rounds it: the
/// share of it nothing gains.
const FILL_FLAT: f64 = 209.0;

/// A relief cell's lights, from 0 to 255 and not rounded (see [`Pass1::light`]).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Lit {
    direct: f64,
    ambient: f64,
    fill: f64,
    /// Its share of rock, 0 to 255: not a light, but blended as the lights are.
    rock: f64,
}

#[cfg(test)]
thread_local! {
    /// The cells' lights worked out on this thread ([`Pass1::light`]).
    static LIGHTS_WORKED: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// The slots this thread's caches of lights take in place of [`light_slots`]' (none: no
    /// cache, each light worked out as it comes).
    static LIGHT_SLOTS: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The most slots in a thread's cache of a relief's cells' lights ([`CellLights`]): 2.6 MiB.
const MAX_LIGHT_SLOTS: usize = 1 << 16;

// The cache is a thread's scratch memory: well within the least a thread is given anywhere,
// the browser and a phone included.
const _: () = assert!(MAX_LIGHT_SLOTS * (std::mem::size_of::<Lit>() + 9) <= rustgis_data::memory::SCRATCH_FLOOR / 16);

/// The slots of a cache of the lights of rows `bw` pixels wide: eight a pixel, so that the cells
/// a row and the next share (fewer than its pixels, on a page finer than the grid) seldom take
/// each other's slots.
fn light_slots(bw: usize) -> usize {
    bw.saturating_mul(8).next_power_of_two().clamp(1 << 10, MAX_LIGHT_SLOTS)
}

/// No cell in a [`CellLights`] slot.
const EMPTY: u64 = u64::MAX;
/// A cell with lights, kept.
const LIT: u8 = 1;
/// A cell with none: no data or masked.
const DARK: u8 = 2;
/// A cell with none, its own lights for a pixel drawn nearest ([`CellLights::own`]) kept.
const DARK_OWN: u8 = 3;

/// The lights of a relief's cells, each worked out the first time a pixel asks for them and
/// kept in a slot its column and row choose ([`Pass1::rows`]): a page finer than the grid draws
/// several pixels from each cell, and lit each pixel's cells anew. A slot keeps the last of the
/// cells that share it; another is worked out again when asked for, so the lights are the same
/// whatever the slots keep. One a thread for the rows it draws, its size set by their width,
/// whatever the grid's, the page's shape or a turn.
struct CellLights {
    /// A whole turn's columns: a column past its edge is kept as the one it wraps to.
    wrap: Option<i64>,
    /// The grid's columns and rows: a cell off it isn't kept.
    size: (i64, i64),
    /// How many bits of a cell's hash choose its slot: the slots are `1 << bits`.
    bits: u32,
    /// A turned page's rows' slope across the grid, and whether it runs along the columns
    /// (`true`: rows per column) or down the rows (columns per row) ([`Self::follow`]).
    slope: Option<(bool, f64)>,
    /// Each slot's cell (its index in the grid, row by row), or [`EMPTY`].
    cells: Vec<u64>,
    /// What is known of each slot's cell ([`LIT`], [`DARK`], [`DARK_OWN`]).
    known: Vec<u8>,
    /// Each slot's cell's lights, where `known` has them.
    lights: Vec<Lit>,
}

impl CellLights {
    /// A cache of about `slots` slots, at most [`MAX_LIGHT_SLOTS`]; none keeps nothing.
    fn new(slots: usize, wrap: Option<i64>, r: &Raster) -> CellLights {
        #[cfg(test)]
        let slots = LIGHT_SLOTS.with(std::cell::Cell::get).unwrap_or(slots);
        let slots = if slots == 0 { 0 } else { slots.next_power_of_two().min(MAX_LIGHT_SLOTS) };
        let empty = Lit { direct: 0.0, ambient: 0.0, fill: 0.0, rock: 0.0 };
        CellLights {
            wrap,
            size: (i64::from(r.width), i64::from(r.height)),
            bits: slots.trailing_zeros(),
            slope: None,
            cells: vec![EMPTY; slots],
            known: vec![0; slots],
            lights: vec![empty; slots],
        }
    }

    /// Hash the cells along a turned page's rows, which run from the cell at `from` to the one
    /// at `to` (source positions), as an unturned page's run along the grid's rows: hashing
    /// cells by their index alone, the cells of a turned row fall on the same slots again and
    /// again at some angles, and are worked out several times each.
    fn follow(&mut self, from: Option<(f64, f64)>, to: Option<(f64, f64)>) {
        let (Some(a), Some(b)) = (from, to) else { return };
        let (di, dj) = (b.0 - a.0, b.1 - a.1);
        let wide = dj.abs() <= di.abs();
        let slope = if wide { dj / di } else { di / dj };
        self.slope = slope.is_finite().then_some((wide, slope));
    }

    /// The slot of the cell `(i, j)` and the cell as kept, when it is kept: on the grid, a whole
    /// turn's column wrapped.
    fn slot(&self, (i, j): (i64, i64)) -> Option<(usize, u64)> {
        if self.cells.is_empty() {
            return None;
        }
        let i = self.wrap.map_or(i, |w| i.rem_euclid(w));
        if i >= self.size.0 || j >= self.size.1 {
            return None;
        }
        // Its index in the grid, row by row, hashed so that Fibonacci hashing (the top bits of
        // the product) spreads the cells of neighbouring rows evenly over the slots; on a turned
        // page, its index on a grid sheared to run along the page's rows.
        let cell = u64::try_from(j).ok()?.checked_mul(u64::try_from(self.size.0).ok()?)?.checked_add(u64::try_from(i).ok()?)?;
        let key = match self.slope {
            None => cell,
            // Any key does for a slot: these wrap, and saturate from a float.
            Some((true, s)) => (j - (i as f64 * s).round() as i64).wrapping_mul(self.size.0).wrapping_add(i) as u64,
            Some((false, s)) => (i - (j as f64 * s).round() as i64).wrapping_mul(self.size.1).wrapping_add(j) as u64,
        };
        let at = key.wrapping_mul(0x9E37_79B9_7F4A_7C15).checked_shr(64 - self.bits).unwrap_or(0);
        Some((usize::try_from(at).ok()?, cell))
    }

    /// The cell `(i, j)`'s lights as [`Pass1::cell_light`] gives them, from its slot when it
    /// holds them.
    fn light(&mut self, pass: &Pass1, band: usize, relief: (f64, f64, f64), at: (i64, i64)) -> Option<Lit> {
        let Some((k, cell)) = self.slot(at) else { return pass.cell_light(band, relief, at) };
        if self.cells.get(k) == Some(&cell) {
            match self.known.get(k) {
                Some(&LIT) => return self.lights.get(k).copied(),
                Some(&(DARK | DARK_OWN)) => return None,
                _ => {}
            }
        }
        let lit = pass.cell_light(band, relief, at);
        if let (Some(kept), Some(known), Some(slot)) = (self.cells.get_mut(k), self.known.get_mut(k), self.lights.get_mut(k)) {
            (*kept, *known) = (cell, if lit.is_some() { LIT } else { DARK });
            *slot = lit.unwrap_or(*slot);
        }
        lit
    }

    /// The lights a pixel drawn nearest from the cell `cell` (on the grid) takes: its
    /// [`Self::light`], or with none (no data or masked), its lights with a height of 0 standing
    /// for its own, kept as those are.
    fn own(&mut self, pass: &Pass1, band: usize, relief: (f64, f64, f64), cell: (i64, i64)) -> Lit {
        if let Some(lit) = self.light(pass, band, relief, cell) {
            return lit;
        }
        let worked = || {
            let centre = value(pass.r, pass.mask, band, cell.0, cell.1, pass.wrap_width).unwrap_or(0.0);
            pass.light(band, relief, cell, f64::from(centre))
        };
        // [`Self::light`] has just left the cell in its slot, as one with none.
        let Some((k, _)) = self.slot(cell) else { return worked() };
        if self.known.get(k) == Some(&DARK_OWN)
            && let Some(lit) = self.lights.get(k)
        {
            return *lit;
        }
        let lit = worked();
        if let (Some(known), Some(slot)) = (self.known.get_mut(k), self.lights.get_mut(k)) {
            (*known, *slot) = (DARK_OWN, lit);
        }
        lit
    }
}

/// Whether a pixel of the lattice `grid` (`gw` points a row, [`STEP`] pixels apart, as
/// [`lattice`] makes it) covers less than a cell somewhere: a page finer than the grid there. A
/// turn keeps areas, so the unturned lattice answers for a turned raster too, but for a part
/// finer than the grid that only the turned view reaches: its lights then aren't kept, a
/// speed-up missed, never a pixel changed.
fn finer_than_cells(grid: &[Option<(f64, f64)>], gw: usize) -> bool {
    let square = (STEP * STEP) as f64;
    grid.iter().enumerate().any(|(i, p)| {
        let east = grid.get(i + 1).filter(|_| (i + 1) % gw.max(1) != 0);
        let (Some(p), Some(Some(e)), Some(Some(s))) = (p, east, grid.get(i + gw)) else { return false };
        let ((ex, ey), (sx, sy)) = ((e.0 - p.0, e.1 - p.1), (s.0 - p.0, s.1 - p.1));
        (ex * sy - ey * sx).abs() < square
    })
}

/// The source positions `at` gives the points of a lattice of `gw × gh` points [`STEP`] screen
/// pixels apart from `(gx0, gy0)`, its rows spread over the threads (a projected raster's
/// transformation is most of a frame's work on one, #1792): each point is worked out alone, so
/// the lattice is the same on any number.
fn lattice(
    threads: usize,
    (gx0, gy0): (usize, usize),
    (gw, gh): (usize, usize),
    at: impl Fn(f64, f64) -> Option<(f64, f64)> + Sync,
) -> Vec<Option<(f64, f64)>> {
    let mut grid = vec![None; gw * gh];
    // (A few points aren't worth a thread.)
    let threads = if gw * gh < 1024 { 1 } else { threads.clamp(1, gh.max(1)) };
    let rows = gh.div_ceil(threads).max(1);
    each_chunk(threads, grid.chunks_mut((rows * gw).max(1)).enumerate(), |(i, chunk)| {
        for (j, cell) in chunk.iter_mut().enumerate() {
            let (gx, gy) = (j % gw.max(1), i * rows + j / gw.max(1));
            *cell = at((gx0 + gx * STEP) as f64, (gy0 + gy * STEP) as f64);
        }
    });
    grid
}

/// The four cells' lights around a point (see [`Pass1::cell_light`]) blended bilinearly at `(fx, fy)` (0 to 1)
/// from the first, each light on its own. A cell without lights is left out and the others'
/// weights scaled up: the light is clamped at the grid's edge, and a clipped or masked edge isn't
/// darkened. At a cell's centre this is that cell's lights exactly. `None` when none of the four
/// with a weight has lights.
fn blend(lights: [Option<Lit>; 4], fx: f64, fy: f64) -> Option<Lit> {
    let weights = [(1.0 - fx) * (1.0 - fy), fx * (1.0 - fy), (1.0 - fx) * fy, fx * fy];
    let (mut direct, mut ambient, mut fill, mut rock, mut total) = (0.0, 0.0, 0.0, 0.0, 0.0);
    for (light, w) in lights.into_iter().zip(weights) {
        if let Some(light) = light {
            direct += w * light.direct;
            ambient += w * light.ambient;
            fill += w * light.fill;
            rock += w * light.rock;
            total += w;
        }
    }
    (total > 0.0).then_some(Lit { direct: direct / total, ambient: ambient / total, fill: fill / total, rock: rock / total })
}

/// Whether two pixels' band values are the same (NaN, no data, equal to itself).
fn same(a: &[f32], b: &[f32]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(x, y)| x.to_bits() == y.to_bits())
}

/// `v` in chunks of `n`, or endless empty chunks when it is empty (a plane not kept).
fn chunks_or_empty(v: &mut [u8], n: usize) -> Box<dyn Iterator<Item = &mut [u8]> + Send + '_> {
    if v.is_empty() { Box::new(std::iter::repeat_with(|| &mut [][..])) } else { Box::new(v.chunks_mut(n.max(1))) }
}

/// The most threads a raster is drawn on. A frame's raster takes milliseconds, and #331 measured
/// its speed-up up to 8 threads; whether more pays off past the cost of starting them is
/// untested, so this keeps the cap it was tuned at, below the shared count.
const MAX_DRAW_THREADS: usize = 8;

/// How many threads to draw `pixels` with: one for a small image, and always one in the browser;
/// the shared count ([`rustgis_data::threads::max`]) up to [`MAX_DRAW_THREADS`] for a large one.
pub(crate) fn threads_for(pixels: usize) -> usize {
    if cfg!(target_arch = "wasm32") || pixels < 64 * 1024 {
        return 1;
    }
    rustgis_data::threads::max().min(MAX_DRAW_THREADS)
}

/// Runs `f` on each item, spread over `threads` threads (in turn on this one when it is one). An
/// item whose thread the system refuses is run on this one: it costs speed, not the drawing.
pub(crate) fn each_chunk<T: Send>(threads: usize, items: impl Iterator<Item = T>, f: impl Fn(T) + Sync) {
    if threads <= 1 {
        items.for_each(f);
        return;
    }
    let f = &f;
    // Each item in a slot of its own, so one whose thread wasn't started is still at hand.
    let slots: Vec<std::sync::Mutex<Option<T>>> = items.map(|item| std::sync::Mutex::new(Some(item))).collect();
    let take = |slot: &std::sync::Mutex<Option<T>>| slot.lock().ok().and_then(|mut s| s.take());
    std::thread::scope(|scope| {
        for slot in &slots {
            let started = std::thread::Builder::new().spawn_scoped(scope, move || {
                if let Some(item) = take(slot) {
                    f(item);
                }
            });
            if started.is_err()
                && let Some(item) = take(slot)
            {
                f(item);
            }
        }
    });
}

/// Which source band supplies transparency to the selected renderer.
fn renderer_alpha(r: &Raster, renderer: &RasterRenderer) -> Option<usize> {
    match (renderer, &r.color) {
        (RasterRenderer::Rgb { .. }, ColorHint::Rgb { alpha: true }) if r.band_count() >= 4 => Some(3),
        (
            RasterRenderer::Rgb { .. } | RasterRenderer::Stretch { band: 0, .. } | RasterRenderer::ShadedRelief { band: 0, .. },
            ColorHint::GrayAlpha,
        ) => Some(1),
        _ => None,
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform};
    use rustgis_geom::lonlat_to_merc;
    use rustgis_map::Camera;
    use rustgis_map::generalize::MAX_SIGMA_CELLS;
    use rustgis_map::raster::RasterStyle;

    use super::*;

    #[cfg(not(target_arch = "wasm32"))]
    fn preview_pixels(path: &std::path::Path, grid: &Raster, style: &RasterStyle, view: &View, opacity: f32) -> Pixmap {
        preview_pixels_at(path, grid, style, view, opacity, Place::Flat(&Flat::Mercator, "EPSG:3857"))
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn preview_pixels_at(path: &std::path::Path, grid: &Raster, style: &RasterStyle, view: &View, opacity: f32, place: Place) -> Pixmap {
        let (w, h) = view.pixel_size();
        let deadline = web_time::Instant::now() + web_time::Duration::from_secs(8);
        loop {
            let generation = rustgis_tiles::cache::generation();
            let mut preview = Pixmap::new(w, h).unwrap();
            if !draw_preview(&mut preview, path.to_str().unwrap(), grid, style, view, opacity, place, true).unwrap() {
                return preview;
            }
            assert!(web_time::Instant::now() < deadline, "preview tiles did not arrive");
            // test-wait: the cache generation wakes when a tile arrives; bound the retry if nothing arrives.
            rustgis_tiles::cache::wait_for_news(generation, web_time::Duration::from_millis(100));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn desktop_preview_bilinear_blends_across_tiles_once() {
        use rustgis_data::raster::cogwrite::{self, TILE};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("step.tif");
        let raster = crate::testing::grid(Crs::WebMercator, (0.0, 16.0), 1.0, (TILE as usize * 2, 16), |x, _| {
            if x < f64::from(TILE) { 0.0 } else { 100.0 }
        })
        .unwrap();
        cogwrite::write_file(&raster, 0, &path).unwrap();
        let address = path.to_str().unwrap();
        let info = rustgis_tiles::cog::info_blocking(address).unwrap();
        let mut grid = rustgis_tiles::cog::raster::display_grid(address, &info, false).unwrap();
        let view = View {
            width: 16.0,
            height: 16.0,
            pixels_per_point: 1.0,
            camera: Camera::new(Coord::new(f64::from(TILE), 8.0), 0.5),
            sky: false,
        };
        let style =
            RasterStyle { resampling: Resampling::Bilinear, stretch: rustgis_map::Stretch::MinMax, ..RasterStyle::default_for(&raster) };
        // Use the same range for the reference and the preview so this checks sampling and opacity.
        grid.bands[0].stats = raster.bands[0].stats.clone();
        let got = preview_pixels(&path, &grid, &style, &view, 0.5);
        let mut whole = Pixmap::new(16, 16).unwrap();
        draw(&mut whole, &raster, &style, None, &view, 0.5, false, Place::Flat(&Flat::Mercator, "EPSG:3857"), Lights::default());
        for x in [7, 8] {
            let reference = whole.pixel(x, 8).unwrap();
            assert!((1..255).contains(&reference.alpha()), "the reference is translucent");
            assert!((1..127).contains(&reference.red()), "the reference blends across the boundary");
            assert_eq!(got.pixel(x, 8).unwrap(), reference, "pixel {x} at the tile boundary");
        }
        let high_dpi = View { pixels_per_point: 2.0, ..view };
        let scaled = preview_pixels(&path, &grid, &style, &high_dpi, 0.5);
        // Turned, it isn't drawn from tiles, and says why.
        let turned = RasterStyle { rotation: 30.0, ..style.clone() };
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        for tiles_only in [false, true] {
            let mut pm = Pixmap::new(16, 16).unwrap();
            let why = draw_preview(&mut pm, address, &grid, &turned, &view, 1.0, place, tiles_only).unwrap_err();
            assert!(why.contains("rotation"), "{why}");
        }
        let alpha = whole.pixel(7, 8).unwrap().alpha();
        for x in 14..18 {
            assert_eq!(scaled.pixel(x, 16).unwrap().alpha(), alpha, "opacity at the 2× tile boundary");
        }
    }

    /// The globe draws a raster without its rotation, so a turned one is drawn there from its
    /// tiles as one that isn't turned, not left out until its overview lands.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn desktop_preview_on_the_globe_draws_a_turned_raster_as_the_globe_does() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("turned.tif");
        let raster = crate::testing::grid(Crs::LonLat, (-20.0, 20.0), 40.0 / 512.0, (512, 512), |x, y| x + y).unwrap();
        rustgis_data::raster::cogwrite::write_file(&raster, 0, &path).unwrap();
        let address = path.to_str().unwrap();
        let info = rustgis_tiles::cog::info_blocking(address).unwrap();
        let mut grid = rustgis_tiles::cog::raster::display_grid(address, &info, false).unwrap();
        grid.bands[0].stats = raster.bands[0].stats.clone();
        let camera = Camera::new(Coord::new(0.0, 0.0), 80_000.0);
        let view = View { width: 64.0, height: 64.0, pixels_per_point: 1.0, camera, sky: false };
        let globe = Globe::new(&view.camera, view.width, view.height);
        let plain = RasterStyle::default_for(&raster);
        let turned = RasterStyle { rotation: 30.0, ..plain.clone() };
        let drawn = |style: &RasterStyle| preview_pixels_at(&path, &grid, style, &view, 1.0, Place::Globe(&globe));
        let reference = drawn(&plain);
        assert!(reference.pixel(32, 32).unwrap().alpha() > 0, "the reference draws the raster");
        assert!(drawn(&turned).data() == reference.data(), "the rotation changed the globe's preview");
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn desktop_preview_low_bit_grey_reaches_black_and_white() {
        use rustgis_data::raster::cog::{self, Example};
        let dir = tempfile::tempdir().unwrap();
        for bits in [1u16, 2, 4] {
            // The example has one uncompressed 16 × 16 tile and a little-endian TIFF directory.
            // Pack eight black followed by eight white samples in every row and fix its tags.
            let mut bytes = cog::example_with(&Example { size: 16, tile: 16, no_overviews: true, ..Example::default() });
            let count = u16::from_le_bytes(bytes[8..10].try_into().unwrap()) as usize;
            let mut tile = None;
            for entry in bytes[10..10 + count * 12].as_chunks_mut::<12>().0 {
                match u16::from_le_bytes(entry[0..2].try_into().unwrap()) {
                    258 => entry[8..10].copy_from_slice(&bits.to_le_bytes()),
                    324 => tile = Some(u32::from_le_bytes(entry[8..12].try_into().unwrap()) as usize),
                    325 => entry[8..12].copy_from_slice(&(32 * u32::from(bits)).to_le_bytes()),
                    _ => {}
                }
            }
            bytes.truncate(tile.unwrap());
            let row = [vec![0; bits as usize], vec![255; bits as usize]].concat();
            bytes.extend(row.repeat(16));
            let path = dir.path().join(format!("grey-{bits}.tif"));
            std::fs::write(&path, bytes).unwrap();
            let address = path.to_str().unwrap();
            let info = rustgis_tiles::cog::info_blocking(address).unwrap();
            assert_eq!(info.layout.sample_bits, Some(bits as u8));
            let grid = rustgis_tiles::cog::raster::display_grid(address, &info, false).unwrap();
            let style =
                RasterStyle { resampling: Resampling::Nearest, stretch: rustgis_map::Stretch::MinMax, ..RasterStyle::default_for(&grid) };
            let extent = extent_to_merc(&grid.extent());
            let view = View {
                width: 16.0,
                height: 16.0,
                pixels_per_point: 1.0,
                camera: Camera::new(extent.center(), extent.width() / 16.0),
                sky: false,
            };
            let got = preview_pixels(&path, &grid, &style, &view, 1.0);
            assert_eq!(got.pixel(3, 8).unwrap().red(), 0, "{bits}-bit black");
            assert_eq!(got.pixel(12, 8).unwrap().red(), 255, "{bits}-bit white");
        }
    }

    #[test]
    fn multiband_rasters_keep_grey_alpha_in_rgb() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 10.0, pixel_width: 10.0, pixel_height: -10.0 };
        let raster = Raster::new(
            "grey and alpha",
            2,
            1,
            vec![vec![50.0; 2], vec![0.0, 255.0], vec![125.0; 2], vec![200.0; 2]],
            gt,
            Crs::WebMercator,
            None,
            ColorHint::GrayAlpha,
            "UInt8",
        )
        .unwrap();
        let style = RasterStyle {
            renderer: RasterRenderer::Rgb { red: 0, green: 2, blue: 3 },
            stretch: rustgis_map::Stretch::None,
            ..RasterStyle::default_for(&raster)
        };
        let view = View { width: 20.0, height: 10.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(10.0, 5.0), 1.0), sky: false };
        let mut pixmap = Pixmap::new(20, 10).unwrap();
        draw(&mut pixmap, &raster, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
        assert_eq!(pixmap.pixel(15, 5).unwrap().alpha(), 255, "the opaque RGB pixel draws");
        assert_eq!(pixmap.pixel(5, 5).unwrap().alpha(), 0, "RGB must preserve grey alpha");
    }

    #[test]
    fn output_bands_statistics_match_whole_view_statistics() {
        let values: Vec<f32> =
            (0..1517).flat_map(|i| [if i % 17 == 0 { f32::NAN } else { (i % 311) as f32 * 0.17 }, (i % 23) as f32]).collect();
        let mut got = ViewStats::default();
        for band in values.chunks(182) {
            got.add(band, 2);
        }
        got.histogram();
        for band in values.chunks(182) {
            got.add(band, 2);
        }
        for (b, s) in got.bands.iter().enumerate() {
            let whole = BandStats::from_values(&values.iter().skip(b).step_by(2).copied().collect::<Vec<_>>());
            assert_eq!(*s, whole);
        }
    }

    #[test]
    fn view_stats_matches_band_stats_past_i64_range() {
        let big = 4_611_686_018_427_387_904.0f32;
        for (sample, expected) in [([-1e30f32, 1.0, 2.0], None), ([big, 1.0, 2.0], Some(vec![1.0, 2.0, f64::from(big)]))] {
            let mut got = ViewStats::default();
            got.add(&sample, 1);
            got.histogram();
            got.add(&sample, 1);
            assert_eq!(got.bands[0].categories, expected);
            assert_eq!(got.bands[0], BandStats::from_values(&sample));
        }
    }

    /// Both DRA passes use all screen rows, including the last, short band. The
    /// changing range makes a stretch computed separately in each band fail.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_match_a_whole_draw_with_and_without_dra() {
        use rustgis_map::raster::Stretch;
        let r =
            crate::testing::grid(Crs::WebMercator, (-700.0, 500.0), 2.0, (700, 500), |x, y| (x * 0.13 + y * 0.7).sin() * 50.0 + y).unwrap();
        let view =
            View { width: 617.0, height: 389.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(17.3, 23.7), 2.3), sky: false };
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        for dra in [false, true] {
            for stretch in [Stretch::MinMax, Stretch::HistogramEqualize, Stretch::StandardDeviation { n: 2.0 }] {
                let style = RasterStyle { dra, stretch, resampling: Resampling::Bilinear, ..RasterStyle::default_for(&r) };
                let mut whole = Pixmap::new(617, 389).unwrap();
                let mut bands = whole.clone();
                draw(&mut whole, &r, &style, None, &view, 0.7, true, place, Lights::default());
                assert!(!export_in_place(&mut bands, "unused", &r, &style, None, &view, 0.7, place, Lights::default()).unwrap());
                let max = whole.data().iter().zip(bands.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
                assert_eq!(max, 0, "DRA {dra}, {stretch:?}");
                assert!(bands.pixels().iter().any(|p| p.alpha() > 0));
            }
        }
    }

    /// Near a globe's horizon only one grid column can hit the disc, while pixels still draw.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_keep_the_globes_narrow_cap() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("globe.tif");
        let mut r = crate::testing::grid(Crs::LonLat, (-180.0, 90.0), 360.0 / 2048.0, (2048, 2048), |_, _| 128.0).unwrap();
        r.transform.pixel_height = -180.0 / 2048.0;
        rustgis_data::raster::cogwrite::write_file(&r, 0, &path).unwrap();
        let address = path.to_str().unwrap();
        let r = rustgis_tiles::cog::raster::overview_blocking(address).unwrap();
        assert_eq!(r.width, 1024);
        let view = View {
            width: 1024.0,
            height: 512.0,
            pixels_per_point: 1.0,
            camera: Camera::new(Coord::new(0.0, 0.0), rustgis_geom::MERCATOR_R * 5.0 / (35.0_f64.sqrt() * 140.0)),
            sky: false,
        };
        let globe = Globe::new(&view.camera, view.width, view.height);
        let place = Place::Globe(&globe);
        assert!((globe.disc_radius() - 140.0).abs() < 1e-6);
        assert!(in_view(&r, &view, place, 1024, 512, true).is_some());
        assert!(in_view_rows(&r, &view, place, 1024, 512, true, (0, 128)).is_none());
        let style = RasterStyle { dra: false, ..RasterStyle::default_for(&r) };
        let mut bands = Pixmap::new(1024, 512).unwrap();
        export_in_place(&mut bands, address, &r, &style, None, &view, 1.0, place, Lights::default()).unwrap();
        let mut whole = Pixmap::new(1024, 512).unwrap();
        assert!(!draw_in_place(&mut whole, address, &r, &style, None, &view, 1.0, true, place, Lights::default()).unwrap());
        assert!(whole.pixel(512, 124).unwrap().alpha() > 0, "the reference must draw the cap");
        assert!(bands.pixel(512, 124).unwrap().alpha() > 0, "output bands lost the globe cap");
        assert!(bands.data() == whole.data(), "output bands changed the globe");
    }

    /// Before output bands, exports used the same grid as a 1× interactive draw.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_keep_the_pre_band_grid_at_an_unaligned_raster_edge() {
        use rustgis_data::raster::cog::{self, Example};
        let r = crate::testing::grid(Crs::LonLat, (-12.0, 62.0), 0.1, (180, 140), |x, y| (x * 1.7 + y * 2.3).sin() * 80.0 + y).unwrap();
        let view = View {
            width: 617.0,
            height: 389.0,
            pixels_per_point: 1.0,
            camera: Camera::new(lonlat_to_merc(Coord::new(-2.0, 55.0)), 12000.0),
            sky: false,
        };
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        let ((ax, ay), (bx, by)) = screen_bounds(&r, &view, place, None).unwrap();
        let origin = (ax.min(bx).floor().max(0.0) as usize, ay.min(by).floor().max(0.0) as usize);
        assert_ne!(origin.0 % STEP, 0);
        assert_ne!(origin.1 % STEP, 0);
        let style = RasterStyle { dra: false, resampling: Resampling::Bilinear, ..RasterStyle::default_for(&r) };
        let mut legacy = Pixmap::new(617, 389).unwrap();
        draw(&mut legacy, &r, &style, None, &view, 1.0, false, place, Lights::default());
        let mut whole = Pixmap::new(617, 389).unwrap();
        draw(&mut whole, &r, &style, None, &view, 1.0, true, place, Lights::default());
        assert!(whole.data() == legacy.data(), "whole export changed the pre-band grid");
        let mut bands = Pixmap::new(617, 389).unwrap();
        export_in_place(&mut bands, "unused", &r, &style, None, &view, 1.0, place, Lights::default()).unwrap();
        assert!(bands.data() == legacy.data(), "bands changed the pre-band grid");
        assert!(legacy.pixels().iter().any(|p| p.alpha() > 0));

        // Real clipped COG reads keep that grid too.
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unaligned.tif");
        std::fs::write(&path, cog::example_with(&Example { size: 1024, bands: 3, photometric: 2, ..Example::default() })).unwrap();
        let address = path.to_str().unwrap();
        let r = rustgis_tiles::cog::raster::overview_blocking(address).unwrap();
        assert!(r.width < 1024);
        let nw = lonlat_to_merc(Coord::new(10.0, 46.0));
        let view = View {
            width: 617.0,
            height: 389.0,
            pixels_per_point: 1.0,
            camera: Camera::new(Coord::new(nw.x + (617.0 / 2.0 - 17.3) * 25.0, nw.y - (389.0 / 2.0 - 23.7) * 25.0), 25.0),
            sky: false,
        };
        let ((ax, ay), _) = screen_bounds(&r, &view, place, None).unwrap();
        assert_ne!(ax.floor() as usize % STEP, 0);
        assert_ne!(ay.floor() as usize % STEP, 0);
        let style = RasterStyle { dra: false, resampling: Resampling::Bilinear, ..RasterStyle::default_for(&r) };
        let mut bands = Pixmap::new(617, 389).unwrap();
        export_in_place(&mut bands, address, &r, &style, None, &view, 1.0, place, Lights::default()).unwrap();
        let mut legacy = Pixmap::new(617, 389).unwrap();
        assert!(!draw_in_place(&mut legacy, address, &r, &style, None, &view, 1.0, false, place, Lights::default()).unwrap());
        let mut whole = Pixmap::new(617, 389).unwrap();
        assert!(!draw_in_place(&mut whole, address, &r, &style, None, &view, 1.0, true, place, Lights::default()).unwrap());
        assert!(whole.data() == legacy.data(), "whole in-place export changed the pre-band grid");
        assert!(bands.data() == legacy.data(), "in-place bands changed the pre-band grid");
        assert!(legacy.pixels().iter().any(|p| p.alpha() > 0));
        rustgis_tiles::cog::forget_local_file(address);
    }

    /// Run with a 96 MiB cache in a fresh process. A 48 MiB window holds twelve
    /// of the tests' 60-band byte tiles, while a sixteen-tile read exceeds it.
    #[cfg(not(target_arch = "wasm32"))]
    fn test_with_small_tile_cache(name: &str) -> bool {
        const CHILD: &str = "RUSTGIS_TEST_SMALL_TILE_CACHE";
        if std::env::var_os(CHILD).is_some() {
            return true;
        }
        let output = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--exact", name])
            .env(CHILD, "1")
            .env(rustgis_data::memory::OVERRIDE, (384 << 20).to_string())
            .output()
            .unwrap();
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(output.status.success(), "{stdout}{}", String::from_utf8_lossy(&output.stderr));
        assert!(stdout.contains("1 passed"), "{stdout}");
        false
    }

    /// One halo cell fits twelve tiles; a second crosses into sixteen and forces a coarser level.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_do_not_enlarge_the_interactive_relief_window() {
        use rustgis_data::raster::cog::{self, Example};
        if !test_with_small_tile_cache("raster::tests::output_bands_do_not_enlarge_the_interactive_relief_window") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("relief-window.tif");
        std::fs::write(&path, cog::example_with(&Example { size: 1024, tile: 256, bands: 60, ..Example::default() })).unwrap();
        let address = path.to_str().unwrap();
        let r = rustgis_tiles::cog::raster::overview_blocking(address).unwrap();
        assert!(rustgis_tiles::cog::raster::fits(address, 0, (256, 1024), (0, 1024), &[0]));
        assert!(!rustgis_tiles::cog::raster::fits(address, 0, (255, 1024), (0, 1024), &[0]));
        let nw = lonlat_to_merc(Coord::new(10.0 + 257.2 / 1024.0, 46.0 - 1.2 / 1024.0));
        let se = lonlat_to_merc(Coord::new(10.0 + 1022.2 / 1024.0, 46.0 - 1022.2 / 1024.0));
        let resolution = (se.x - nw.x) / 765.0;
        let view = View {
            width: 765.0,
            height: (nw.y - se.y) / resolution,
            pixels_per_point: 1.0,
            camera: Camera::new(Coord::new((nw.x + se.x) / 2.0, (nw.y + se.y) / 2.0), resolution),
            sky: false,
        };
        let style = RasterStyle { renderer: grey_relief(315.0, 45.0, 100.0, 0.0, 0.0), ..RasterStyle::default_for(&r) };
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        let mut pm = Pixmap::new(765, view.height.ceil() as u32).unwrap();
        let mut complete = false;
        for _ in 0..20 {
            let generation = rustgis_tiles::cache::generation();
            match draw_in_place(&mut pm, address, &r, &style, None, &view, 1.0, false, place, Lights::default()) {
                Ok(false) => {
                    complete = true;
                    break;
                }
                Ok(true) => {
                    // test-wait: completion of the interactive draw's local tiles.
                    rustgis_tiles::cache::wait_for_news_unless(generation, web_time::Duration::from_secs(5), || false);
                }
                Err(e) => panic!("interactive relief fell back from its fitting level: {e}"),
            }
        }
        assert!(complete);
        assert!(pm.pixels().iter().any(|p| p.alpha() > 0));
        rustgis_tiles::cog::forget_local_file(address);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn already_held_overview_does_not_need_a_tile_window() {
        use rustgis_data::raster::cog::{self, Example};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("held.tif");
        let address = path.to_str().unwrap();
        // Keep a very small header fixture. Its first two IFDs have the same chunk counts
        // as 4097 and 2049 square levels in 1024 tiles. No test reads their payloads.
        let mut tiff = cog::example_with(&Example { size: 65, tile: 16, bands: 4, ..Example::default() });
        let u32_at = |bytes: &[u8], at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let mut ifd = u32_at(&tiff, 4) as usize;
        for (level, size) in [(0, 4097u32), (1, 2049)] {
            let count = u16::from_le_bytes(tiff[ifd..ifd + 2].try_into().unwrap()) as usize;
            let end = ifd + 2 + 12 * count;
            let mut scale = None;
            let mut bits = None;
            for tag in tiff[ifd + 2..end].as_chunks_mut::<12>().0 {
                match u16::from_le_bytes(tag[..2].try_into().unwrap()) {
                    256 | 257 => tag[8..12].copy_from_slice(&size.to_le_bytes()),
                    258 => bits = Some(u32_at(tag, 8) as usize),
                    322 | 323 => tag[8..12].copy_from_slice(&1024u32.to_le_bytes()),
                    33550 => scale = Some(u32_at(tag, 8) as usize),
                    _ => {}
                }
            }
            // 32 MiB per 1024-square tile in the stored format forces the same
            // window refusal on every host. These synthetic tiles must never be read.
            if let Some(at) = bits {
                tiff[at..at + 8].copy_from_slice(&[64, 0, 64, 0, 64, 0, 64, 0]);
            }
            if let Some(at) = scale {
                let pixel = (1.0 / f64::from(size)).to_le_bytes();
                tiff[at..at + 8].copy_from_slice(&pixel);
                tiff[at + 8..at + 16].copy_from_slice(&pixel);
            }
            if level == 1 {
                tiff[end..end + 4].fill(0);
            }
            ifd = u32_at(&tiff, end) as usize;
        }
        std::fs::write(&path, tiff).unwrap();
        let info = rustgis_tiles::cog::area::info_blocking(address).unwrap();
        let layout = &info.layout;
        // The exact stored overview and a held grid decimated below it.
        for width in [2049, 1025] {
            let held = &layout.levels[1];
            let mut transform = layout.transform_of(held);
            let scale = f64::from(held.width) / f64::from(width);
            transform.pixel_width *= scale;
            transform.pixel_height *= scale;
            let mut raster = Raster::new(
                "held",
                width,
                width,
                vec![vec![23.; width as usize * width as usize]],
                transform,
                layout.crs,
                None,
                ColorHint::Gray,
                "UInt8",
            )
            .unwrap();
            raster.overview = Some((4097, 4097));
            raster.set_embedded_source_revision(rustgis_data::raster::FileRevision::of(&path).unwrap());
            assert!(!rustgis_tiles::cog::raster::fits(address, 1, (0, 2049), (0, 2049), &[0]));

            let nw = lonlat_to_merc(Coord::new(10., 46.));
            let se = lonlat_to_merc(Coord::new(11., 45.));
            let res = ((se.x - nw.x) / 2480.).max((nw.y - se.y) / 3508.) * scale * 1.5;
            let camera = Camera::new(Coord::new((nw.x + se.x) / 2., (nw.y + se.y) / 2.), res);
            let view = View { width: 2480., height: 3508., pixels_per_point: 1., camera, sky: false };
            let style = RasterStyle::default_for(&raster);
            let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
            let mut pm = Pixmap::new(2480, 3508).unwrap();
            let draw =
                |pm: &mut Pixmap, view: &View| draw_in_place(pm, address, &raster, &style, None, view, 1., true, place, Lights::default());
            assert!(!draw(&mut pm, &view).unwrap(), "held {width} pixels");
            assert!(pm.pixel(1240, 1754).is_some_and(|px| px.alpha() == 255));
            let held_pixel = pm.pixel(1240, 1754);
            pm.fill(tiny_skia::Color::TRANSPARENT);
            let band = OutputBand { rows: (1750, 1760), origin: None, samples: None };
            assert!(
                !draw_in_place_region(&mut pm, address, &raster, &style, None, &view, 1., true, place, Lights::default(), Some(&band))
                    .unwrap()
            );
            assert_eq!(pm.pixel(1240, 1754), held_pixel);
            for y in [1749, 1760] {
                assert!(pm.pixel(1240, y).is_some_and(|px| px.alpha() == 0));
            }
            pm.fill(tiny_skia::Color::TRANSPARENT);
            assert!(!export_in_place(&mut pm, address, &raster, &style, None, &view, 1., place, Lights::default()).unwrap());
            for y in [1749, 1754, 1760] {
                assert_eq!(pm.pixel(1240, y), held_pixel);
            }
            let fine = View { camera: Camera::new(camera.center, res * 0.85), ..view };
            assert_eq!(draw(&mut pm, &fine).unwrap_err(), TOO_LARGE);
        }
        assert_eq!(rustgis_tiles::cog::raster::asked(address, 0) + rustgis_tiles::cog::raster::asked(address, 1), 0);
        rustgis_tiles::cog::forget_local_file(address);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_height_only_decimated_hold_reads_finer_tiles() {
        use rustgis_data::raster::cog::{self, Example};

        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("held-rows.tif");
        let address = path.to_str().unwrap();
        let mut bytes = cog::example_with(&Example { size: 64, tile: 16, no_overviews: true, ..Example::default() });
        let ifd = u32::from_le_bytes(bytes[4..8].try_into().unwrap()) as usize;
        let count = usize::from(u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()));
        let entries = bytes[ifd + 2..ifd + 2 + 12 * count].as_chunks_mut::<12>().0;
        for entry in entries.iter_mut() {
            match u16::from_le_bytes(entry[..2].try_into().unwrap()) {
                256 => entry[8..12].copy_from_slice(&1u32.to_le_bytes()),
                // The narrower full image covers one tile across and four down.
                324 | 325 => entry[4..8].copy_from_slice(&4u32.to_le_bytes()),
                _ => {}
            }
        }
        std::fs::write(&path, bytes).unwrap();

        let info = rustgis_tiles::cog::area::info_blocking(address).unwrap();
        let full = &info.layout.levels[0];
        assert_eq!((full.width, full.height), (1, 64));
        let mut transform = info.layout.transform_of(full);
        let west = lonlat_to_merc(transform.to_world(0.0, 32.0));
        let east = lonlat_to_merc(transform.to_world(1.0, 32.0));
        let center = lonlat_to_merc(transform.to_world(0.5, 32.0));
        let res = east.x - west.x;
        transform.pixel_height *= 16.0;
        let mut raster =
            Raster::new("held", 1, 4, vec![vec![23.0; 4]], transform, info.layout.crs, None, ColorHint::Gray, "UInt8").unwrap();
        raster.overview = Some((1, 64));
        raster.set_embedded_source_revision(rustgis_data::raster::FileRevision::of(&path).unwrap());
        let style = RasterStyle::default_for(&raster);
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        let view = View { width: 33.0, height: 65.0, pixels_per_point: 1.0, camera: Camera::new(center, res), sky: false };
        let coarse = View { camera: Camera::new(center, res * 32.0), ..view };
        let mut pm = Pixmap::new(33, 65).unwrap();
        let mut draw = |view| draw_in_place(&mut pm, address, &raster, &style, None, view, 1.0, true, place, Lights::default());

        assert_eq!(draw(&coarse), Ok(false));
        assert_eq!(rustgis_tiles::cog::raster::asked(address, 0), 0);
        assert!(draw(&view).is_ok());
        assert!(rustgis_tiles::cog::raster::asked(address, 0) > 0);
        rustgis_tiles::cog::forget_local_file(address);
    }

    /// More decoded tile bytes than one window allows, even though the output is
    /// small. Interleaved unused bands count against the same tile budget.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_complete_an_image_too_large_for_one_window() {
        use rustgis_data::raster::cog::{self, Example};
        if !test_with_small_tile_cache("raster::tests::output_bands_complete_an_image_too_large_for_one_window") {
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("many.tif");
        std::fs::write(&path, cog::example_with(&Example { size: 1024, tile: 256, bands: 60, ..Example::default() })).unwrap();
        let address = path.to_str().unwrap();
        let r = rustgis_tiles::cog::raster::overview_blocking(address).unwrap();
        assert!(r.width < 1024);
        let center = lonlat_to_merc(Coord::new(10.5, 45.5));
        let west = lonlat_to_merc(Coord::new(10.0, 45.5));
        let view = View {
            width: 1024.0,
            height: 1024.0,
            pixels_per_point: 1.0,
            camera: Camera::new(center, (center.x - west.x) * 2.0 / 1024.0),
            sky: false,
        };
        let style = RasterStyle::default_for(&r);
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        let mut whole = Pixmap::new(1024, 1024).unwrap();
        let mut refused = false;
        for _ in 0..20 {
            let generation = rustgis_tiles::cache::generation();
            match draw_in_place(&mut whole, address, &r, &style, None, &view, 1.0, true, place, Lights::default()) {
                Err(e) => {
                    assert_eq!(e, TOO_LARGE);
                    refused = true;
                    break;
                }
                Ok(false) => panic!("the whole window should exceed the budget"),
                Ok(true) => {
                    // test-wait: completion of the legacy draw's requested local tiles.
                    rustgis_tiles::cache::wait_for_news_unless(generation, web_time::Duration::from_secs(5), || false);
                }
            }
        }
        assert!(refused);
        let mut bands = Pixmap::new(1024, 1024).unwrap();
        assert!(!export_in_place(&mut bands, address, &r, &style, None, &view, 1.0, place, Lights::default()).unwrap());
        assert!(bands.pixels().iter().any(|p| p.alpha() > 0));
        // Empty output bands must not ask for the oversized whole read window.
        let mut margin = View { width: 1024.0, height: 2048.0, pixels_per_point: 1.0, camera: view.camera, sky: false };
        let ((_, top), _) = screen_bounds(&r, &margin, place, None).unwrap();
        margin.camera.center.y += (300.0 - top) * margin.camera.res;
        let mut offset = Pixmap::new(1024, 2048).unwrap();
        export_in_place(&mut offset, address, &r, &style, None, &margin, 1.0, place, Lights::default())
            .expect("off-raster bands must not require the oversized whole window");
        assert!(offset.pixels().iter().take(128 * 1024).all(|p| p.alpha() == 0));
        assert!(offset.pixels().iter().skip(256 * 1024).any(|p| p.alpha() > 0));
        // The same in-place file at a size whose whole read fits, with a
        // nonlinear stretch so separately adjusted bands would differ.
        let fit = View { width: 512.0, height: 512.0, pixels_per_point: 1.0, camera: view.camera, sky: false };
        for dra in [false, true] {
            let mut style = style.clone();
            style.dra = dra;
            style.stretch = rustgis_map::raster::Stretch::HistogramEqualize;
            let mut bands = Pixmap::new(512, 512).unwrap();
            export_in_place(&mut bands, address, &r, &style, None, &fit, 1.0, place, Lights::default()).unwrap();
            let mut whole = Pixmap::new(512, 512).unwrap();
            assert!(!draw_in_place(&mut whole, address, &r, &style, None, &fit, 1.0, true, place, Lights::default()).unwrap());
            let max = whole.data().iter().zip(bands.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert_eq!(max, 0, "in-place DRA {dra}");
        }
        rustgis_tiles::cog::forget_local_file(address);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_stop_when_the_export_is_cancelled() {
        use std::sync::{
            Arc,
            atomic::{AtomicU64, Ordering},
        };
        struct AfterBand(AtomicU64);
        impl rustgis_data::progress::Probe for AfterBand {
            fn cancelled(&self) -> bool {
                self.0.load(Ordering::Relaxed) >= 128
            }
            fn begin(&self, _: u64) {
                self.0.store(0, Ordering::Relaxed);
            }
            fn advance(&self, n: u64) {
                self.0.fetch_add(n, Ordering::Relaxed);
            }
        }
        let probe = Arc::new(AfterBand(AtomicU64::new(0)));
        let _installed = rustgis_data::progress::install(Some(probe.clone()));
        let r = crate::testing::grid(Crs::WebMercator, (-150.0, 150.0), 10.0, (30, 30), |_, _| 50.0).unwrap();
        let style = RasterStyle::default_for(&r);
        let view = View { width: 300.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 1.0), sky: false };
        let mut image = Pixmap::new(300, 300).unwrap();
        let result = export_in_place(
            &mut image,
            "unused",
            &r,
            &style,
            None,
            &view,
            1.0,
            Place::Flat(&Flat::Mercator, "EPSG:3857"),
            Lights::default(),
        );
        assert_eq!(result, Err(rustgis_data::DataError::Cancelled.to_string()));
        assert_eq!(probe.0.load(Ordering::Relaxed), 128);
        assert!(image.pixels().iter().take(128 * 300).any(|p| p.alpha() > 0));
        assert!(image.pixels().iter().skip(128 * 300).all(|p| p.alpha() == 0));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_keep_the_whole_generalised_relief() {
        let r =
            crate::testing::grid(Crs::WebMercator, (-2300.0, 2100.0), 2.0, (2300, 2100), |x, y| (x * 0.03 + y * 0.07).sin() * 500.0 + y)
                .unwrap();
        let view =
            View { width: 317.0, height: 389.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(17.3, 23.7), 16.3), sky: false };
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        for metres in [8.0, 600.0] {
            let mut renderer = grey_relief(315.0, 45.0, 1.0, 0.0, 0.0);
            if let RasterRenderer::ShadedRelief { generalize, .. } = &mut renderer {
                *generalize = metres;
            }
            let style = RasterStyle { renderer, ..RasterStyle::default_for(&r) };
            let mut whole = Pixmap::new(317, 389).unwrap();
            let mut bands = whole.clone();
            draw(&mut whole, &r, &style, None, &view, 1.0, true, place, Lights::default());
            export_in_place(&mut bands, "unused", &r, &style, None, &view, 1.0, place, Lights::default()).unwrap();
            let max = whole.data().iter().zip(bands.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert_eq!(max, 0, "generalisation {metres}");
            assert!(bands.pixels().iter().any(|p| p.alpha() > 0));
        }
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_keep_in_place_generalised_relief() {
        use rustgis_data::raster::cog::{self, Example};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("relief.tif");
        std::fs::write(&path, cog::example_with(&Example { size: 4096, tile: 128, ..Example::default() })).unwrap();
        let address = path.to_str().unwrap();
        let r = rustgis_tiles::cog::raster::overview_blocking(address).unwrap();
        let view = View {
            width: 317.0,
            height: 389.0,
            pixels_per_point: 1.0,
            camera: Camera::new(lonlat_to_merc(Coord::new(10.47, 45.4)), 60.0),
            sky: false,
        };
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        // Make a shifted lattice visible even after smoothing the byte-valued fixture.
        let mut renderer = grey_relief(315.0, 45.0, 100_000.0, 0.0, 0.0);
        if let RasterRenderer::ShadedRelief { generalize, .. } = &mut renderer {
            *generalize = 8_000.0;
        }
        let style = RasterStyle { renderer, ..RasterStyle::default_for(&r) };
        let mut bands = Pixmap::new(317, 389).unwrap();
        export_in_place(&mut bands, address, &r, &style, None, &view, 1.0, place, Lights::default()).unwrap();
        let mut whole = Pixmap::new(317, 389).unwrap();
        assert!(!draw_in_place(&mut whole, address, &r, &style, None, &view, 1.0, true, place, Lights::default()).unwrap());
        let max = whole.data().iter().zip(bands.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
        assert_eq!(max, 0);
        assert!(bands.pixels().iter().any(|p| p.alpha() > 0));
        rustgis_tiles::cog::forget_local_file(address);
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_give_later_tiles_their_own_wait_budget() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        struct SlowDraw(AtomicBool);
        impl rustgis_data::progress::Probe for SlowDraw {
            fn cancelled(&self) -> bool {
                false
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {
                if !self.0.swap(true, Ordering::Relaxed) {
                    std::thread::sleep(web_time::Duration::from_millis(40)); // test-wait: simulate a slow draw
                }
            }
        }
        let r = crate::testing::grid(Crs::WebMercator, (-150.0, 150.0), 10.0, (30, 30), |_, _| 50.0).unwrap();
        let view = View { width: 300.0, height: 300.0, pixels_per_point: 1.0, camera: Camera::new(Coord::new(0.0, 0.0), 1.0), sky: false };
        let probe = Arc::new(SlowDraw(AtomicBool::new(false)));
        let _installed = rustgis_data::progress::install(Some(probe.clone()));
        let mut image = Pixmap::new(300, 300).unwrap();
        let mut pending = false;
        export_bands(&mut image, &RasterStyle::default_for(&r), None, web_time::Duration::from_millis(20), |pm, style, stats, band| {
            // A later band's first read is pending; its retry completes. The real
            // export loop must allow it to wait even though the first band was slow.
            if band.rows.0 == 128 && !pending {
                pending = true;
                return Ok(true);
            }
            draw_in_place_region(
                pm,
                "unused",
                &r,
                style,
                stats,
                &view,
                1.0,
                true,
                Place::Flat(&Flat::Mercator, "EPSG:3857"),
                Lights::default(),
                Some(band),
            )
        })
        .unwrap();
        assert!(pending);
        assert!(probe.0.load(Ordering::Relaxed));
        assert!(image.pixels().iter().skip(256 * 300).any(|p| p.alpha() > 0));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_check_cancellation_after_the_final_band() {
        use std::sync::{
            Arc,
            atomic::{AtomicBool, Ordering},
        };
        struct LastBand(AtomicBool);
        impl rustgis_data::progress::Probe for LastBand {
            fn cancelled(&self) -> bool {
                self.0.load(Ordering::Relaxed)
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {
                self.0.store(true, Ordering::Relaxed);
            }
        }
        let probe = Arc::new(LastBand(AtomicBool::new(false)));
        let _installed = rustgis_data::progress::install(Some(probe.clone()));
        let mut pm = Pixmap::new(32, 128).unwrap();
        let result = export_bands(
            &mut pm,
            &RasterStyle::default_for(&crate::testing::grid(Crs::WebMercator, (0.0, 1.0), 1.0, (1, 1), |_, _| 0.0).unwrap()),
            None,
            web_time::Duration::ZERO,
            |_, _, _, band| {
                assert_eq!(band.rows, (0, 128));
                Ok(false)
            },
        );
        assert_eq!(result, Err(rustgis_data::DataError::Cancelled.to_string()));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn output_bands_keep_in_place_plain_relief() {
        use rustgis_data::raster::cog::{self, Example};
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("plain-relief.tif");
        std::fs::write(&path, cog::example_with(&Example { size: 4096, tile: 128, ..Example::default() })).unwrap();
        let address = path.to_str().unwrap();
        let r = rustgis_tiles::cog::raster::overview_blocking(address).unwrap();
        let view = View {
            width: 317.0,
            height: 389.0,
            pixels_per_point: 1.0,
            camera: Camera::new(lonlat_to_merc(Coord::new(10.47, 45.4)), 10.3),
            sky: false,
        };
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        for flats in [None, Some(Flats { amount: 1.0, size: 0 })] {
            let mut renderer = grey_relief(315.0, 45.0, 100.0, 0.0, 0.0);
            if let RasterRenderer::ShadedRelief { flats: detail, .. } = &mut renderer {
                *detail = flats;
            }
            let style = RasterStyle { renderer, resampling: Resampling::Bilinear, ..RasterStyle::default_for(&r) };
            let mut bands = Pixmap::new(317, 389).unwrap();
            export_in_place(&mut bands, address, &r, &style, None, &view, 1.0, place, Lights::default()).unwrap();
            let mut whole = Pixmap::new(317, 389).unwrap();
            assert!(!draw_in_place(&mut whole, address, &r, &style, None, &view, 1.0, true, place, Lights::default()).unwrap());
            let max = whole.data().iter().zip(bands.data()).map(|(a, b)| a.abs_diff(*b)).max().unwrap();
            assert_eq!(max, 0, "flat-ground detail {flats:?}");
            assert!(bands.pixels().iter().any(|p| p.alpha() > 0));
        }
        rustgis_tiles::cog::forget_local_file(address);
    }

    /// A Shaded Relief without a ramp or rock, lit from `azimuth` and `altitude`.
    pub(crate) fn grey_relief(azimuth: f64, altitude: f64, z_factor: f64, shadow: f64, sky: f64) -> RasterRenderer {
        RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth,
            altitude,
            z_factor,
            shadow,
            sky,
            texture: 0.0,
            fill: 0.0,
            rock: None,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        }
    }

    /// A page finer than the elevation grid works each cell's lights out once (#4678 E7), with
    /// the same pixels as working them out for each pixel, at any resampling and turn, with every
    /// light a relief has, water and cells with no data, on one thread or several; a page as
    /// coarse as the grid or coarser works out what it did.
    #[test]
    fn a_relief_finer_than_its_grid_lights_each_cell_once() {
        let r = crate::testing::grid(Crs::WebMercator, (0.0, 6000.0), 100.0, (60, 60), |x, y| {
            if (x - 3600.0).abs() < 300.0 && (y - 2400.0).abs() < 300.0 {
                return f64::NAN;
            }
            200.0 * ((x / 700.0).sin() + (y / 900.0).cos()) + if (x - 3000.0).abs() < 400.0 { 300.0 } else { 0.0 }
        })
        .unwrap();
        let cells = 60 * 60;
        let grid = |k: usize| (0..cells).map(|i| ((i * k) % 256) as u8).collect::<Vec<u8>>();
        let (shadow, sky, texture, turns) = (grid(7), grid(13), grid(29), grid(3));
        let lake = [(1800.0, 3000.0), (2700.0, 3000.0), (2700.0, 3700.0), (1800.0, 3700.0)].map(|(x, y)| Coord::new(x, y)).to_vec();
        let water = Water::levelled(r.clone(), vec![(vec![lake], 120.0)]);
        let lights = Lights {
            shadow: Some(&shadow),
            sky: Some(&sky),
            texture: Some(&texture),
            turns: Some(&turns),
            water: Some(&water),
            ..Lights::default()
        };
        let place = Place::Flat(&Flat::Mercator, "mercator");
        // `slots`: the caches' slots in place of their own (0: none).
        let worked = |pm: &mut Pixmap, style: &RasterStyle, view: &View, threads: usize, slots: Option<usize>| {
            LIGHT_SLOTS.with(|t| t.set(slots));
            LIGHTS_WORKED.with(|n| n.set(0));
            draw_with(pm, &r, style, None, view, 1.0, true, place, threads, lights);
            LIGHT_SLOTS.with(|t| t.set(None));
            LIGHTS_WORKED.with(std::cell::Cell::get)
        };
        let full = |mut renderer: RasterRenderer| {
            if let RasterRenderer::ShadedRelief { fill, rock, flats, terrain_type, texture, .. } = &mut renderer {
                (*fill, *rock, *flats, *terrain_type, *texture) =
                    (0.6, Some(Rock { from: 5.0, to: 30.0, color: rustgis_map::Rgba::rgb(200, 100, 50) }), Some(Flats::DEFAULT), 0.5, 0.65);
            }
            renderer
        };
        let generalised = |mut renderer: RasterRenderer| {
            if let RasterRenderer::ShadedRelief { generalize, .. } = &mut renderer {
                *generalize = 300.0;
            }
            renderer
        };
        let plain = grey_relief(315.0, 45.0, 2.0, 0.7, 0.5);
        for (name, renderer) in [("plain", plain.clone()), ("every light", full(plain.clone())), ("generalised", generalised(plain))] {
            for resampling in [Resampling::Nearest, Resampling::Bilinear] {
                for rotation in [0.0, 30.0] {
                    let style = RasterStyle { renderer: renderer.clone(), resampling, rotation, ..RasterStyle::default_for(&r) };
                    let case = format!("{name}, {resampling:?}, turned {rotation}");
                    // About four pixels a cell each way, and a cell over two pixels.
                    for (res, finer) in [(25.0, true), (200.0, false)] {
                        let view = View {
                            width: 300.0,
                            height: 260.0,
                            pixels_per_point: 1.0,
                            camera: Camera::new(Coord::new(3000.0, 3000.0), res),
                            sky: false,
                        };
                        let mut pixmaps = [(); 4].map(|_| Pixmap::new(300, 260).unwrap());
                        let [each, once, spread, crowded] = &mut pixmaps;
                        let by_pixel = worked(each, &style, &view, 1, Some(0));
                        let by_cell = worked(once, &style, &view, 1, None);
                        worked(spread, &style, &view, 7, None);
                        // One slot: every cell asked for takes the last one's.
                        worked(crowded, &style, &view, 1, Some(1));
                        assert!(each.pixels().iter().any(|p| p.alpha() == 255), "{case} at {res}: drawn");
                        assert!(once.data() == each.data(), "{case} at {res}: the same pixels");
                        assert!(spread.data() == each.data(), "{case} at {res}: on threads as on one");
                        assert!(crowded.data() == each.data(), "{case} at {res}: whatever the slots keep");
                        if finer {
                            assert!(by_cell * 4 < by_pixel, "{case}: {by_cell} lights, against {by_pixel}");
                        } else {
                            assert_eq!(by_cell, by_pixel, "{case} coarser: as before");
                        }
                    }
                }
            }
        }
    }

    /// A whole geographic turn's relief drawn across its seam keeps a column past the edge as the
    /// one it wraps to: each cell is lit once there too, with the same pixels.
    #[test]
    fn a_relief_across_a_whole_turns_seam_lights_each_cell_once() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 0.25, pixel_height: -0.25 };
        let heights =
            (0..1440 * 720).map(|i| (1000.0 * (((i % 1440) as f64 / 9.0).sin() + ((i / 1440) as f64 / 7.0).cos())) as f32).collect();
        let r = Raster::new("turn", 1440, 720, vec![heights], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        // About four pixels a cell each way, the view across 0°: the grid's first and last columns.
        let view = View {
            width: 300.0,
            height: 260.0,
            pixels_per_point: 1.0,
            camera: Camera::new(lonlat_to_merc(Coord::new(0.0, 0.0)), 6950.0),
            sky: false,
        };
        for resampling in [Resampling::Nearest, Resampling::Bilinear] {
            let style = RasterStyle { renderer: grey_relief(315.0, 45.0, 2.0, 0.7, 0.5), resampling, ..RasterStyle::default_for(&r) };
            let worked = |slots: Option<usize>| {
                let mut pm = Pixmap::new(300, 260).unwrap();
                LIGHT_SLOTS.with(|t| t.set(slots));
                LIGHTS_WORKED.with(|n| n.set(0));
                draw_with(&mut pm, &r, &style, None, &view, 1.0, true, Place::Flat(&Flat::Mercator, "mercator"), 1, Lights::default());
                LIGHT_SLOTS.with(|t| t.set(None));
                (LIGHTS_WORKED.with(std::cell::Cell::get), pm)
            };
            let ((by_pixel, each), (by_cell, once)) = (worked(Some(0)), worked(None));
            assert!(each.pixels().iter().any(|p| p.alpha() == 255), "{resampling:?}: drawn");
            assert!(once.data() == each.data(), "{resampling:?}: the same pixels");
            assert!(by_cell * 4 < by_pixel, "{resampling:?}: {by_cell} lights, against {by_pixel}");
        }
    }

    /// A turned relief on a page much wider than tall keeps its cells' lights as an unturned one
    /// does (a box round a stripe of rows, slanted across such a page, held too many cells to
    /// keep), with the same pixels on one thread or several.
    #[test]
    fn a_turned_relief_on_a_wide_page_lights_each_cell_once() {
        let r = crate::testing::grid(Crs::WebMercator, (0.0, 60_000.0), 100.0, (1200, 600), |x, y| {
            200.0 * ((x / 700.0).sin() + (y / 900.0).cos())
        })
        .unwrap();
        // Two pixels a cell each way, the view as wide as most of the grid.
        let view = View {
            width: 2000.0,
            height: 120.0,
            pixels_per_point: 1.0,
            camera: Camera::new(Coord::new(60_000.0, 30_000.0), 50.0),
            sky: false,
        };
        for resampling in [Resampling::Nearest, Resampling::Bilinear] {
            let style = RasterStyle {
                renderer: grey_relief(315.0, 45.0, 2.0, 0.7, 0.5),
                resampling,
                rotation: 30.0,
                ..RasterStyle::default_for(&r)
            };
            let worked = |slots: Option<usize>, threads: usize| {
                let mut pm = Pixmap::new(2000, 120).unwrap();
                LIGHT_SLOTS.with(|t| t.set(slots));
                LIGHTS_WORKED.with(|n| n.set(0));
                draw_with(
                    &mut pm,
                    &r,
                    &style,
                    None,
                    &view,
                    1.0,
                    true,
                    Place::Flat(&Flat::Mercator, "mercator"),
                    threads,
                    Lights::default(),
                );
                LIGHT_SLOTS.with(|t| t.set(None));
                (LIGHTS_WORKED.with(std::cell::Cell::get), pm)
            };
            let ((by_pixel, each), (by_cell, once), (_, spread)) = (worked(Some(0), 1), worked(None, 1), worked(None, 7));
            assert!(each.pixels().iter().any(|p| p.alpha() == 255), "{resampling:?}: drawn");
            assert!(once.data() == each.data(), "{resampling:?}: the same pixels");
            assert!(spread.data() == each.data(), "{resampling:?}: on threads as on one");
            assert!(by_cell * 3 < by_pixel, "{resampling:?}: {by_cell} lights, against {by_pixel}");
        }
    }

    /// A cache of lights keeps only cells on the grid, a whole turn's column past its edge as
    /// the one it wraps to; and its buffers, allocated once at their size, hold no more than
    /// [`MAX_LIGHT_SLOTS`] slots, however wide the rows.
    #[test]
    fn a_light_cache_keeps_cells_on_the_grid_in_bounded_buffers() {
        let turn = sampling_grid(90.0, Crs::LonLat, None);
        let cache = CellLights::new(1 << 20, full_turn_width(&turn), &turn);
        assert_eq!(cache.cells.len(), MAX_LIGHT_SLOTS);
        assert!(cache.slot((-1, 1)).is_some() && cache.slot((-1, 1)) == cache.slot((3, 1)));
        assert!(cache.slot((0, -1)).is_none() && cache.slot((0, 3)).is_none());
        let flat = CellLights::new(1000, None, &turn);
        assert!(flat.cells.len() == 1024 && flat.slot((-1, 1)).is_none() && flat.slot((4, 1)).is_none());
        assert!(CellLights::new(0, None, &turn).slot((0, 0)).is_none());
        let most = MAX_LIGHT_SLOTS * (std::mem::size_of::<u64>() + 1 + std::mem::size_of::<Lit>());
        for bw in [1, 100, 1000, 3000, 8191, 8193, 50_000, 1 << 20] {
            let cache = CellLights::new(light_slots(bw), None, &turn);
            let held = cache.cells.capacity() * std::mem::size_of::<u64>()
                + cache.known.capacity()
                + cache.lights.capacity() * std::mem::size_of::<Lit>();
            assert!(held <= most && cache.cells.capacity() == cache.cells.len(), "{bw} pixels: {held} bytes");
        }
    }

    /// A raster turned by a hair either side of none isn't turned: it is drawn at the view's
    /// resolution, not from its overview.
    #[test]
    fn a_hair_of_rotation_either_way_isnt_a_turn() {
        for r in [0.0, 1e-7, -1e-7, 360.0, -360.0, 720.0 + 1e-7, f64::NAN] {
            assert!(!turned(r), "{r}");
        }
        for r in [1.0, -1.0, 359.0, 180.0, 1e-5, -1e-5] {
            assert!(turned(r), "{r}");
        }
    }

    fn sampling_grid(pixel_width: f64, crs: Crs, nodata: Option<f64>) -> Raster {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width, pixel_height: -60.0 };
        let data = [0.0, 10.0, 20.0, 30.0].repeat(3);
        Raster::new("sampling", 4, 3, vec![data], gt, crs, nodata, ColorHint::Gray, "Float32").unwrap()
    }

    #[test]
    fn bilinear_samples_blend_across_both_ends_of_a_full_turn() {
        for crs in [Crs::LonLat, Crs::from_epsg(4269).unwrap()] {
            for pixel_width in [90.0, -90.0] {
                let r = sampling_grid(pixel_width, crs, None);
                let mask = RasterMask::default();
                let wrap_width = full_turn_width(&r);
                for (col, expected) in [(0.0, 15.0), (0.25, 7.5), (3.75, 22.5)] {
                    assert_eq!(sample(&r, &mask, 0, col, 1.5, Resampling::Bilinear, wrap_width), expected);
                }
                assert_eq!(sample(&r, &mask, 0, 0.25, 1.5, Resampling::Nearest, wrap_width), 0.0);
                // Rows do not wrap: the original nearest fallback still applies.
                assert_eq!(sample(&r, &mask, 0, 0.25, 0.25, Resampling::Bilinear, wrap_width), 0.0);
                assert!(sample(&r, &mask, 0, 0.25, -0.25, Resampling::Bilinear, wrap_width).is_nan());
            }
        }
    }

    #[test]
    fn bilinear_neighbours_keep_regional_projected_and_nodata_edges() {
        let mask = RasterMask::default();
        // Neither a partial column short of a turn nor an overlapping grid is cyclic.
        for (pixel_width, crs) in [(10.0, Crs::LonLat), (89.9, Crs::LonLat), (90.1, Crs::LonLat), (90.0, Crs::WebMercator)] {
            let r = sampling_grid(pixel_width, crs, None);
            let wrap_width = full_turn_width(&r);
            for (col, expected) in [(0.25, 0.0), (3.75, 30.0)] {
                assert_eq!(sample(&r, &mask, 0, col, 1.5, Resampling::Bilinear, wrap_width), expected);
            }
        }
        let r = sampling_grid(90.0, Crs::LonLat, None);
        let masked = RasterMask { values: vec![30.0], ..RasterMask::default() };
        assert_eq!(sample(&r, &masked, 0, 0.25, 1.5, Resampling::Bilinear, full_turn_width(&r)), 0.0);
        assert!(sample(&r, &masked, 0, 3.75, 1.5, Resampling::Bilinear, full_turn_width(&r)).is_nan());
        let nodata = sampling_grid(90.0, Crs::LonLat, Some(30.0));
        assert_eq!(sample(&nodata, &mask, 0, 0.25, 1.5, Resampling::Bilinear, full_turn_width(&nodata)), 0.0);
        assert!(sample(&nodata, &mask, 0, 3.75, 1.5, Resampling::Bilinear, full_turn_width(&nodata)).is_nan());
    }

    /// A grid's stored direction doesn't change where the light comes from: bottom up and right to
    /// left rasters shade like the north-up one.
    #[test]
    fn shaded_relief_follows_the_grids_orientation() {
        let view = View {
            width: 1.0,
            height: 1.0,
            pixels_per_point: 1.0,
            camera: Camera { center: lonlat_to_merc(Coord::new(0.05, 0.05)), res: 1000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        // Terrain `height(east, north)` on a 10 x 10 grid of 0.01 degree cells, stored in each direction.
        let shade = |right_to_left: bool, bottom_up: bool, azimuth: f64, height: &dyn Fn(usize, usize) -> f32| {
            let gt = GeoTransform {
                origin_x: if right_to_left { 0.1 } else { 0.0 },
                origin_y: if bottom_up { 0.0 } else { 0.1 },
                pixel_width: if right_to_left { -0.01 } else { 0.01 },
                pixel_height: if bottom_up { 0.01 } else { -0.01 },
            };
            let data = (0..10usize)
                .flat_map(|row| (0..10usize).map(move |col| (col, row)))
                .map(|(col, row)| height(if right_to_left { 9 - col } else { col }, if bottom_up { row } else { 9 - row }))
                .collect();
            let r = Raster::new("relief", 10, 10, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            let mut style = RasterStyle::default_for(&r);
            style.renderer = RasterRenderer::ShadedRelief {
                band: 0,
                ramp: None,
                azimuth,
                altitude: 45.0,
                z_factor: 1.0,
                shadow: 0.0,
                sky: 0.0,
                texture: 0.0,
                fill: 0.0,
                rock: None,
                ambient: None,
                balanced: false,
                shadow_softness: None,
                aerial: 0.0,
                terrain_type: 0.0,
                flats: None,
                generalize: 0.0,
                sun_color: None,
                shadow_color: None,
                adapt: 0.0,
                z_adjust: None,
                tones: None,
                rock_hachures: None,
                stops: None,
            };
            style.resampling = Resampling::Nearest;
            let mut pm = Pixmap::new(1, 1).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            let p = pm.pixel(0, 0).unwrap();
            [p.red(), p.green(), p.blue(), p.alpha()]
        };
        let north = |_: usize, n: usize| n as f32 * 300.0;
        let flat = |_: usize, _: usize| 0.0;
        let diagonal = |e: usize, n: usize| (e + 2 * n) as f32 * 300.0;
        // Terrain rising to the north, lit from the north: darker than flat ground, in every direction.
        let lit = shade(false, false, 0.0, &north);
        assert_eq!(lit[0], 159);
        assert!(lit[0] < shade(false, false, 0.0, &flat)[0]);
        for (right_to_left, bottom_up) in [(false, true), (true, false), (true, true)] {
            assert_eq!(shade(right_to_left, bottom_up, 0.0, &north), lit, "north, rtl {right_to_left}, bottom up {bottom_up}");
            for azimuth in [45.0, 135.0, 225.0, 315.0] {
                let want = shade(false, false, azimuth, &diagonal);
                assert_eq!(
                    shade(right_to_left, bottom_up, azimuth, &diagonal),
                    want,
                    "{azimuth} deg, rtl {right_to_left}, bottom up {bottom_up}"
                );
            }
        }
    }

    /// The strips a whole turn is read in across its seam (#3345) join into one part, west then
    /// east, row by row, that runs on past 360° and covers the view across 0°; strips that don't
    /// meet a turn apart, or differ in their rows or bands, stay apart.
    #[test]
    fn strips_across_a_whole_turns_seam_join_into_one_part() {
        let strip = |x0: f64, w: u32, rows: u32, first: f32| {
            let gt = GeoTransform { origin_x: x0, origin_y: 10.0, pixel_width: 1.0, pixel_height: -1.0 };
            let data = (0..w * rows).map(|i| first + i as f32).collect();
            Raster::new("strip", w, rows, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap()
        };
        // Columns 357 to 360 and 0 to 2 of a grid of one-degree cells.
        let (west, east) = (strip(357.0, 3, 2, 0.0), strip(0.0, 2, 2, 100.0));
        let j = joined_at_seam(&west, &east).unwrap();
        assert_eq!((j.width, j.height, j.transform.origin_x), (5, 2, 357.0));
        assert_eq!(j.bands[0].data, [0.0, 1.0, 2.0, 100.0, 101.0, 3.0, 4.0, 5.0, 102.0, 103.0]);
        // Its extent is the part's, across 0°, not the west strip's.
        let e = j.extent();
        assert!((e.min_x + 3.0).abs() < 1e-9 && (e.max_x - 2.0).abs() < 1e-9, "{e:?}");
        // At 0.5° E it holds the east strip's first cell.
        assert_eq!(j.wrap_col(j.transform.to_pixel(rustgis_geom::Coord::new(0.5, 9.5)).0).floor(), 3.0);
        // A gap at the seam (a grid not one turn wide), other rows or other bands: apart.
        assert!(joined_at_seam(&strip(356.0, 3, 2, 0.0), &east).is_none());
        assert!(joined_at_seam(&west, &strip(0.0, 2, 3, 100.0)).is_none());
        let mut two = east.clone();
        let first = two.bands[0].clone();
        two.bands.push(first);
        assert!(joined_at_seam(&west, &two).is_none());
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_remote_cog_window_checks_both_sides_of_the_seam_before_fetching() {
        use rustgis_data::raster::cog::{Example, example_with};
        use rustgis_tiles::cache;
        use rustgis_tiles::cog::{area, raster};

        if !test_with_small_tile_cache("raster::tests::a_remote_cog_window_checks_both_sides_of_the_seam_before_fetching") {
            return;
        }
        // Inflate the first IFD's four sparse tiles without inflating the fixture. Each
        // longitude piece needs two decoded 16-band float tiles, or 32 MiB. Together
        // they need 64 MiB, over the 48 MiB window budget.
        let mut bytes = example_with(&Example { size: 64, tile: 32, bands: 16, global: Some(0.0), ..Example::default() });
        let u32_at = |data: &[u8], at: usize| u32::from_le_bytes(data[at..at + 4].try_into().unwrap());
        let ifd = u32_at(&bytes, 4) as usize;
        let tags = u16::from_le_bytes(bytes[ifd..ifd + 2].try_into().unwrap()) as usize;
        for tag in (ifd + 2..ifd + 2 + tags * 12).step_by(12) {
            match u16::from_le_bytes(bytes[tag..tag + 2].try_into().unwrap()) {
                256 | 257 => bytes[tag + 8..tag + 12].copy_from_slice(&1024u32.to_le_bytes()),
                322 | 323 => bytes[tag + 8..tag + 12].copy_from_slice(&512u32.to_le_bytes()),
                325 => {
                    let at = u32_at(&bytes, tag + 8) as usize;
                    bytes[at..at + 16].fill(0);
                }
                33550 => {
                    let at = u32_at(&bytes, tag + 8) as usize;
                    bytes[at..at + 8].copy_from_slice(&(360f64 / 1024.).to_le_bytes());
                    bytes[at + 8..at + 16].copy_from_slice(&(180f64 / 1024.).to_le_bytes());
                }
                _ => {}
            }
        }
        cache::set_fetcher(move |url, done| {
            let (start, end) = cache::split_range(&url).1.unwrap();
            done(Ok(bytes[start as usize..((end + 1) as usize).min(bytes.len())].to_vec()));
        });
        let url = "https://seam-window.invalid/world.tif";
        let info = area::info_blocking(url).unwrap();
        assert!(raster::fits_with_info(&info, url, 0, (0, 32), (480, 544), &[0]));
        assert!(raster::fits_with_info(&info, url, 0, (992, 1024), (480, 544), &[0]));
        let mut held = crate::testing::grid(Crs::LonLat, (0.0, 90.0), 360.0 / 512., (512, 512), |_, _| 1.).unwrap();
        held.transform.pixel_height = -180.0 / 512.;
        held.overview = Some((1024, 1024));
        let view = View { width: 96., height: 96., pixels_per_point: 1., camera: Camera::new(Coord::new(0., 0.), 20_000.), sky: false };
        let mut pm = Pixmap::new(96, 96).unwrap();
        let style = RasterStyle::default_for(&held);
        let place = Place::Flat(&Flat::Mercator, "EPSG:3857");
        let answer = draw_in_place(&mut pm, url, &held, &style, None, &view, 1., false, place, Lights::default());
        assert!(answer.is_err_and(|e| e == TOO_LARGE), "the combined seam window must be refused");
        assert_eq!(raster::asked(url, 0), 0, "the oversized level must not fetch any tiles");
    }

    #[test]
    fn regional_relief_keeps_the_centre_fallback_at_its_edge() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
        let data = [0.0, 1_000_000.0, 2_000_000.0, 3_000_000.0].repeat(18);
        let r = Raster::new("regional relief", 4, 18, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let mut style = RasterStyle::default_for(&r);
        style.renderer = grey_relief(270.0, 45.0, 1.0, 0.0, 0.0);
        style.resampling = Resampling::Nearest;
        let view = View {
            width: 1.0,
            height: 1.0,
            pixels_per_point: 1.0,
            camera: Camera { center: lonlat_to_merc(Coord::new(5.0, 0.0)), res: 1000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let mut pm = Pixmap::new(1, 1).unwrap();
        draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
        let z = [0.0, 0.0, 1_000_000.0, 0.0, 0.0, 1_000_000.0, 0.0, 0.0, 1_000_000.0];
        let (cell_x, cell_y) = r.cell_size_m();
        let shade = hillshade(&z, cell_x, cell_y, 270.0, 45.0, 1.0);
        let expected = Colorizer::new(&style, &r, None).color(&[0.0], Some(shade)).unwrap();
        let actual = pm.pixel(0, 0).unwrap();
        assert_eq!([actual.red(), actual.green(), actual.blue(), actual.alpha()], expected);
    }

    /// Cast shadows darken the hillshade by their strength, the ambient light left; a shadow of 0
    /// draws today's pixels, with a light grid or without.
    #[test]
    fn cast_shadows_darken_the_direct_light_by_their_strength() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
        let data = [0.0, 1_000_000.0, 2_000_000.0, 3_000_000.0].repeat(18);
        let r = Raster::new("relief", 4, 18, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let view = View {
            width: 1.0,
            height: 1.0,
            pixels_per_point: 1.0,
            camera: Camera { center: lonlat_to_merc(Coord::new(5.0, 0.0)), res: 1000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let z = [0.0, 0.0, 1_000_000.0, 0.0, 0.0, 1_000_000.0, 0.0, 0.0, 1_000_000.0];
        let (cell_x, cell_y) = r.cell_size_m();
        let lit = hillshade(&z, cell_x, cell_y, 270.0, 45.0, 1.0);
        let dark = vec![0u8; 4 * 18];
        let drawn = |shadow: f64, light: Option<&[u8]>| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(270.0, 45.0, 1.0, shadow, 0.0);
            style.resampling = Resampling::Nearest;
            let mut pm = Pixmap::new(1, 1).unwrap();
            draw(
                &mut pm,
                &r,
                &style,
                None,
                &view,
                1.0,
                false,
                Place::Flat(&Flat::Mercator, "mercator"),
                Lights { shadow: light, sky: None, texture: None, water: None, turns: None, z_pixel_m: None },
            );
            let p = pm.pixel(0, 0).unwrap();
            let want = |shade: u8| Colorizer::new(&style, &r, None).color(&[0.0], Some(shade)).unwrap();
            ([p.red(), p.green(), p.blue(), p.alpha()], want(lit), want(0), want((f64::from(lit) * 0.5).round() as u8))
        };
        let none = Some(dark.as_slice());
        // Without shadows, today's pixels, a grid or not; with them, the direct light by their strength.
        for (shadow, light, which) in [(0.0, None, 0), (0.0, none, 0), (1.0, None, 0), (1.0, none, 1), (0.5, none, 2)] {
            let (pixel, lit, unlit, half) = drawn(shadow, light);
            assert_eq!(pixel, [lit, unlit, half][which], "shadow {shadow}, grid {}", light.is_some());
        }
        // In full shadow the relief keeps its ambient light (a quarter of its colour), not black.
        let (pixel, _, _, _) = drawn(1.0, none);
        assert_eq!(pixel, [64, 64, 64, 255]);
        // A grid of another size isn't read.
        let (pixel, lit, _, _) = drawn(1.0, Some(&dark[..10]));
        assert_eq!(pixel, lit);
    }

    /// The texture (#3146) darkens the direct light by its strength, as cast shadows do: a texture
    /// of 0 draws today's pixels, with a grid or without; at 0.65 a valley cell (0) keeps 0.35 of the
    /// light, the prototype's `0.35 + 0.65 × texture`; a ridge (255) keeps it all; and it multiplies
    /// with the cast shadows.
    #[test]
    fn the_texture_darkens_the_direct_light_by_its_strength() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
        let data = [0.0, 1_000_000.0, 2_000_000.0, 3_000_000.0].repeat(18);
        let r = Raster::new("relief", 4, 18, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let view = View {
            width: 1.0,
            height: 1.0,
            pixels_per_point: 1.0,
            camera: Camera { center: lonlat_to_merc(Coord::new(5.0, 0.0)), res: 1000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let z = [0.0, 0.0, 1_000_000.0, 0.0, 0.0, 1_000_000.0, 0.0, 0.0, 1_000_000.0];
        let (cell_x, cell_y) = r.cell_size_m();
        let lit = f64::from(hillshade(&z, cell_x, cell_y, 270.0, 45.0, 1.0));
        let (valley, ridge, half) = (vec![0u8; 4 * 18], vec![255u8; 4 * 18], vec![128u8; 4 * 18]);
        // The pixel drawn, and the colour of the direct light times `kept`.
        let drawn = |strength: f64, shadow: Option<&[u8]>, texture: Option<&[u8]>, kept: f64| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(270.0, 45.0, 1.0, if shadow.is_some() { 1.0 } else { 0.0 }, 0.0);
            if let RasterRenderer::ShadedRelief { texture: t, .. } = &mut style.renderer {
                *t = strength;
            }
            style.resampling = Resampling::Nearest;
            let mut pm = Pixmap::new(1, 1).unwrap();
            let light = Lights { shadow, sky: None, texture, water: None, turns: None, z_pixel_m: None };
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), light);
            let p = pm.pixel(0, 0).unwrap();
            let want = Colorizer::new(&style, &r, None).color(&[0.0], Some((lit * kept).round() as u8)).unwrap();
            ([p.red(), p.green(), p.blue(), p.alpha()], want)
        };
        for (strength, grid, kept) in [
            (0.0, None, 1.0),
            (0.0, Some(valley.as_slice()), 1.0),
            (0.65, None, 1.0),
            (0.65, Some(valley.as_slice()), 0.35),
            (0.65, Some(ridge.as_slice()), 1.0),
            (1.0, Some(half.as_slice()), 128.0 / 255.0),
        ] {
            let (pixel, want) = drawn(strength, None, grid, kept);
            assert_eq!(pixel, want, "texture {strength}, grid {:?}", grid.map(|g| g[0]));
        }
        // With half the light its shadows leave, a texture of 1 on half-lit ground keeps a quarter.
        let shade = vec![128u8; 4 * 18];
        let (pixel, want) = drawn(1.0, Some(&shade), Some(&half), (128.0 / 255.0) * (128.0 / 255.0));
        assert_eq!(pixel, want);
        // A grid of another size isn't read.
        let (pixel, want) = drawn(1.0, None, Some(&valley[..10]), 1.0);
        assert_eq!(pixel, want);
    }

    /// The sky a cell sees scales its ambient light by the sky's strength, the direct light left
    /// as it is; a sky of 0 draws today's pixels, with a sky grid or without.
    #[test]
    fn the_sky_scales_the_ambient_light_by_its_strength() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
        let data = [0.0, 1_000_000.0, 2_000_000.0, 3_000_000.0].repeat(18);
        let r = Raster::new("relief", 4, 18, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let view = View {
            width: 1.0,
            height: 1.0,
            pixels_per_point: 1.0,
            camera: Camera { center: lonlat_to_merc(Coord::new(5.0, 0.0)), res: 1000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let z = [0.0, 0.0, 1_000_000.0, 0.0, 0.0, 1_000_000.0, 0.0, 0.0, 1_000_000.0];
        let (cell_x, cell_y) = r.cell_size_m();
        let lit = hillshade(&z, cell_x, cell_y, 270.0, 45.0, 1.0);
        let (none, dark) = (vec![0u8; 4 * 18], vec![0u8; 4 * 18]);
        let drawn = |shadow: f64, sky: f64, light: Lights| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(270.0, 45.0, 1.0, shadow, sky);
            style.resampling = Resampling::Nearest;
            let mut pm = Pixmap::new(1, 1).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), light);
            let p = pm.pixel(0, 0).unwrap();
            [p.red(), p.green(), p.blue(), p.alpha()]
        };
        let today = drawn(0.0, 0.0, Lights::default());
        let hidden = Lights { shadow: None, sky: Some(&none), texture: None, water: None, turns: None, z_pixel_m: None };
        assert_eq!(drawn(0.0, 0.0, hidden), today, "a sky of 0");
        assert_eq!(drawn(0.0, 1.0, Lights::default()), today, "no grid");
        // No sky at all: the direct light alone.
        let mut style = RasterStyle::default_for(&r);
        style.renderer = grey_relief(270.0, 45.0, 1.0, 0.0, 1.0);
        let want = Colorizer::new(&style, &r, None).color_lit(&[0.0], Some(lit), Some(0), None, None).unwrap();
        assert_eq!(drawn(0.0, 1.0, hidden), want);
        assert!(want[0] < today[0]);
        // In full shadow only the ambient light is left: a quarter of the colour, scaled by the
        // sky by its strength.
        let half_seen = vec![128u8; 4 * 18];
        for (sky, grid, want) in [(1.0, &dark, 0), (0.5, &dark, 32), (1.0, &half_seen, 32), (0.0, &dark, 64)] {
            let light =
                Lights { shadow: Some(&dark), sky: Some(grid.as_slice()), texture: None, water: None, turns: None, z_pixel_m: None };
            assert_eq!(drawn(1.0, sky, light), [want, want, want, 255], "sky {sky}, seen {}", grid[0]);
        }
    }

    /// The fill light (#1912), from the side opposite a western sun, 55° up: a fill of 0 draws
    /// today's pixels; flat ground gains nothing; a slope turned east, toward the fill, gains
    /// `fill × (L − sin 55°)` of its colour, L its Lambert term toward the fill light.
    #[test]
    fn the_fill_light_opens_only_the_slopes_turned_toward_it() {
        assert_eq!(f64::from(hillshade(&[0.0; 9], 100.0, 100.0, 90.0, FILL_ALTITUDE, 1.0)), FILL_FLAT);
        // Three columns of 100 m cells, their heights `east` from west to east: the middle cell's red.
        let drawn = |east: [f64; 3], fill: f64| {
            let gt = GeoTransform { origin_x: 0.0, origin_y: 300.0, pixel_width: 100.0, pixel_height: -100.0 };
            let data = east.map(|h| h as f32).repeat(3);
            let r = Raster::new("relief", 3, 3, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
            let mut style = RasterStyle::default_for(&r);
            let (azimuth, altitude) = (270.0, 45.0);
            style.renderer = RasterRenderer::ShadedRelief {
                band: 0,
                ramp: None,
                azimuth,
                altitude,
                z_factor: 1.0,
                shadow: 0.0,
                sky: 0.0,
                texture: 0.0,
                fill,
                rock: None,
                ambient: None,
                balanced: false,
                shadow_softness: None,
                aerial: 0.0,
                terrain_type: 0.0,
                flats: None,
                generalize: 0.0,
                sun_color: None,
                shadow_color: None,
                adapt: 0.0,
                z_adjust: None,
                tones: None,
                rock_hachures: None,
                stops: None,
            };
            style.resampling = Resampling::Nearest;
            let view = View {
                width: 1.0,
                height: 1.0,
                pixels_per_point: 1.0,
                camera: Camera { center: Coord::new(150.0, 150.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let mut pm = Pixmap::new(1, 1).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            pm.pixel(0, 0).unwrap().red()
        };
        // Today's colour (a quarter ambient, three quarters the sun's hillshade), plus the fill.
        let want = |east: [f64; 3], fill: f64| {
            let z: [f64; 9] = std::array::from_fn(|k| east[k % 3]);
            let shade = f64::from(hillshade(&z, 100.0, 100.0, 270.0, 45.0, 1.0));
            let toward = f64::from(hillshade(&z, 100.0, 100.0, 90.0, FILL_ALTITUDE, 1.0));
            (255.0 * 0.25 + 0.75 * shade + (fill * (toward - FILL_FLAT).max(0.0)).round()).round() as u8
        };
        let (flat, to_sun, to_fill) = ([0.0; 3], [100.0, 200.0, 300.0], [300.0, 200.0, 100.0]);
        for terrain in [flat, to_sun, to_fill] {
            assert_eq!(drawn(terrain, 0.0), want(terrain, 0.0), "a fill of 0 draws today's pixels, {terrain:?}");
            assert_eq!(drawn(terrain, 0.3), want(terrain, 0.3), "{terrain:?}");
        }
        assert_eq!(drawn(flat, 1.0), drawn(flat, 0.0), "flat ground gains nothing");
        assert_eq!(drawn(to_sun, 1.0), drawn(to_sun, 0.0), "nor a slope turned to the sun");
        assert!(drawn(to_fill, 0.3) > drawn(to_fill, 0.0) && drawn(to_fill, 1.0) > drawn(to_fill, 0.3), "a slope turned to the fill");
    }

    /// The terrain type (#3142) reshapes only the sun's light: on a gentle slope turned from a western
    /// sun toward the fill light, the hillshade is [`relief_hillshade`]'s, while the fill light and
    /// rock keep the ground's own slope; 0 draws today's pixels.
    #[test]
    fn the_terrain_type_reshapes_only_the_suns_light() {
        let rock = Rock { from: 2.0, to: 20.0, color: rustgis_map::Rgba::rgb(0xB2, 0xAC, 0xA4) };
        // Three columns of 100 m cells falling 10 m a cell to the east (5.7°): the middle cell.
        let east = [120.0, 110.0, 100.0];
        let gt = GeoTransform { origin_x: 0.0, origin_y: 300.0, pixel_width: 100.0, pixel_height: -100.0 };
        let r = Raster::new("relief", 3, 3, vec![east.map(|h| h as f32).repeat(3)], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32")
            .unwrap();
        let z: [f64; 9] = std::array::from_fn(|k| east[k % 3]);
        let painted = |terrain_type: f64| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = RasterRenderer::ShadedRelief {
                band: 0,
                ramp: None,
                azimuth: 270.0,
                altitude: 45.0,
                z_factor: 2.0,
                shadow: 0.0,
                sky: 0.0,
                texture: 0.0,
                fill: 0.5,
                rock: Some(rock),
                ambient: None,
                balanced: false,
                shadow_softness: None,
                aerial: 0.0,
                terrain_type,
                flats: None,
                generalize: 0.0,
                sun_color: None,
                shadow_color: None,
                adapt: 0.0,
                z_adjust: None,
                tones: None,
                rock_hachures: None,
                stops: None,
            };
            style.resampling = Resampling::Nearest;
            let view = View {
                width: 1.0,
                height: 1.0,
                pixels_per_point: 1.0,
                camera: Camera { center: Coord::new(150.0, 150.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let mut pm = Pixmap::new(1, 1).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            let p = pm.pixel(0, 0).unwrap();
            // The sun's light reshaped; the fill light and rock from the ground's own slope.
            let sun = relief_hillshade(&z, 100.0, 100.0, 270.0, 45.0, 2.0, terrain_type);
            let toward = f64::from(hillshade(&z, 100.0, 100.0, 90.0, FILL_ALTITUDE, 2.0));
            let fill = (0.5 * (toward - FILL_FLAT).max(0.0)).round() as u8;
            let rocky = (rock.share(slope(&z, 100.0, 100.0)) * 255.0).round() as u8;
            let want = Colorizer::new(&style, &r, None).color_lit(&[110.0], Some(sun), None, Some(fill), Some(rocky)).unwrap();
            ([p.red(), p.green(), p.blue(), p.alpha()], want, sun)
        };
        let (today, want, sun) = painted(0.0);
        assert_eq!(today, want, "0 draws today's pixels");
        assert_eq!(sun, hillshade(&z, 100.0, 100.0, 270.0, 45.0, 2.0));
        for terrain_type in [0.6, -0.6, 1.0] {
            let (drawn, want, sun) = painted(terrain_type);
            assert_eq!(drawn, want, "{terrain_type}");
            assert_ne!(drawn, today, "{terrain_type}: {sun}");
        }
    }

    /// A Z factor adjusted to the scale (#4000) lights with the Z the ground a drawn pixel covers
    /// gives, as the same relief with that Z set by hand does; unadjusted, the set Z at every scale.
    #[test]
    fn an_adjusted_z_factor_lights_as_the_z_for_the_ground_a_pixel_covers() {
        use rustgis_map::raster::ZAdjust;
        let east = [120.0, 110.0, 100.0];
        let gt = GeoTransform { origin_x: 0.0, origin_y: 300.0, pixel_width: 100.0, pixel_height: -100.0 };
        let r = Raster::new("relief", 3, 3, vec![east.map(|h| h as f32).repeat(3)], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32")
            .unwrap();
        // A pixel 1000 m across (the cells are 100 m): ten cells.
        let painted = |z_factor: f64, z_adjust: Option<ZAdjust>, res: f64| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(270.0, 45.0, z_factor, 0.0, 0.0);
            if let RasterRenderer::ShadedRelief { z_adjust: set, .. } = &mut style.renderer {
                *set = z_adjust;
            }
            style.resampling = Resampling::Nearest;
            let view = View {
                width: 1.0,
                height: 1.0,
                pixels_per_point: 1.0,
                camera: Camera { center: Coord::new(150.0, 150.0), res, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let mut pm = Pixmap::new(1, 1).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            let p = pm.pixel(0, 0).unwrap();
            [p.red(), p.green(), p.blue(), p.alpha()]
        };
        let adjust = ZAdjust::DEFAULT;
        // About +2.36 at 1000 m, as the issue works it out.
        let z = adjust.z_factor(1.0, 1000.0);
        assert!((z - (1.0 + 1000f64.powf(0.664) * 0.024)).abs() < 1e-12 && (z - 3.36).abs() < 0.01, "{z}");
        assert_eq!(painted(1.0, Some(adjust), 1000.0), painted(z, None, 1000.0), "lit with the Z of its scale");
        assert_ne!(painted(1.0, Some(adjust), 1000.0), painted(1.0, None, 1000.0), "not with the set one");
        // Not adjusted: the set Z at any scale.
        assert_eq!(painted(1.0, None, 1000.0), painted(1.0, None, 1.0));
        // Zoomed in past a cell, the pixel is a cell: the Z of 100 m, whatever the zoom.
        assert_eq!(painted(1.0, Some(adjust), 1.0), painted(adjust.z_factor(1.0, 100.0), None, 1.0));
        assert_eq!(painted(1.0, Some(adjust), 50.0), painted(adjust.z_factor(1.0, 100.0), None, 50.0));
    }

    /// A grid whose cells aren't square (a geographic raster's never are) is measured along each way
    /// in its own cell size, not by their mean (#4000): a pixel 1000 m across is 1000 m whatever the
    /// cells' shape, so the Z is the one 1000 m gives.
    #[test]
    fn an_adjusted_z_factor_measures_a_pixel_in_each_ways_own_cell_size() {
        use rustgis_map::raster::ZAdjust;
        let east = [120.0, 110.0, 100.0];
        // Cells 100 m wide and 200 m tall.
        let gt = GeoTransform { origin_x: 0.0, origin_y: 600.0, pixel_width: 100.0, pixel_height: -200.0 };
        let r = Raster::new("relief", 3, 3, vec![east.map(|h| h as f32).repeat(3)], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32")
            .unwrap();
        let painted = |z_factor: f64, z_adjust: Option<ZAdjust>| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(270.0, 45.0, z_factor, 0.0, 0.0);
            if let RasterRenderer::ShadedRelief { z_adjust: set, .. } = &mut style.renderer {
                *set = z_adjust;
            }
            style.resampling = Resampling::Nearest;
            let view = View {
                width: 1.0,
                height: 1.0,
                pixels_per_point: 1.0,
                camera: Camera { center: Coord::new(150.0, 300.0), res: 1000.0, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let mut pm = Pixmap::new(1, 1).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            let p = pm.pixel(0, 0).unwrap();
            [p.red(), p.green(), p.blue(), p.alpha()]
        };
        let adjust = ZAdjust::DEFAULT;
        assert_eq!(painted(1.0, Some(adjust)), painted(adjust.z_factor(1.0, 1000.0), None), "the Z of 1000 m, not of the mean cell");
        // (The mean cell, 150 m, over the 10 cells a pixel spans east, is 1500 m: another Z.)
        assert_ne!(painted(adjust.z_factor(1.0, 1500.0), None), painted(adjust.z_factor(1.0, 1000.0), None));
    }

    /// At high latitudes in Web Mercator, `pixel_ground_m` measures ground metres rather than
    /// stretched projected metres, for both the logical pixel step and the cell-size floor (#4000).
    #[test]
    fn an_adjusted_z_factor_measures_ground_metres_at_high_latitude() {
        let at60 = lonlat_to_merc(Coord::new(0.0, 60.0));
        let gt = GeoTransform { origin_x: at60.x - 150.0, origin_y: at60.y + 150.0, pixel_width: 100.0, pixel_height: -100.0 };
        let r = Raster::new("n60", 3, 3, vec![vec![0.0; 9]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let view = |res: f64| View {
            width: 10.0,
            height: 10.0,
            pixels_per_point: 1.0,
            camera: Camera { center: at60, res, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let place = Place::Flat(&Flat::Mercator, "mercator");
        // At 60°N, 1000 Mercator metres is about 501 ground metres (not 1000).
        let px = pixel_ground_m(&r, &view(1000.0), place, None).unwrap();
        assert!((px - 501.3).abs() < 5.0, "expected ~501 ground metres at 60°N, got {px}");
        // Zoomed in past one cell, floored at ~50 ground metres (not 100 Mercator metres).
        let floor = pixel_ground_m(&r, &view(10.0), place, None).unwrap();
        assert!((floor - 50.1).abs() < 2.0, "expected ~50 ground metres cell floor at 60°N, got {floor}");
    }

    /// On a geographic raster spanning a wide latitude range, the pixel ground size and cell floor
    /// are measured at the view's latitude, not the raster's whole-extent midpoint (#4000).
    #[test]
    fn an_adjusted_z_factor_measures_geographic_cells_at_the_view_latitude() {
        // 10°N to 60°N (midpoint 35°N), 0.01° cells (~1111 m N-S, ~558 m E-W at 60°N, ~912 m E-W at 35°N).
        let gt = GeoTransform { origin_x: 0.0, origin_y: 60.0, pixel_width: 0.01, pixel_height: -0.01 };
        let r = Raster::new("wide", 10, 5000, vec![vec![0.0; 10 * 5000]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        // Viewing at 60°N with 4000 Mercator m/px (~2005 ground m/px).
        let at60 = lonlat_to_merc(Coord::new(0.05, 59.95));
        let view = View {
            width: 100.0,
            height: 100.0,
            pixels_per_point: 1.0,
            camera: Camera { center: at60, res: 4000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let px = pixel_ground_m(&r, &view, Place::Flat(&Flat::Mercator, "mercator"), None).unwrap();
        assert!((px - 2005.0).abs() < 20.0, "expected ~2005 ground metres at 60°N, got {px}");
        // An overview holding a 10x coarser grid keeps the full DEM's cell size floor, matching a read window.
        let mut overview = r.clone();
        overview.overview = Some((100, 50_000));
        let full_floor = cell_ground_m_at(&overview, Some(Coord::new(0.05, 59.95)));
        let coarse_floor = cell_ground_m_at(&r, Some(Coord::new(0.05, 59.95)));
        assert!((full_floor * 10.0 - coarse_floor).abs() < 1.0, "overview {full_floor} vs coarse {coarse_floor}");
    }

    /// On a globe crossing ±180°, the step across the antimeridian measures the short geodesic
    /// rather than nearly a full circumference, and `ScaleView` shares one scale across tilted
    /// bands (#4000).
    #[test]
    fn an_adjusted_z_factor_wraps_across_antimeridian_and_shares_tilted_scale() {
        let gt = GeoTransform { origin_x: -180.0, origin_y: 10.0, pixel_width: 0.1, pixel_height: -0.1 };
        let r = Raster::new("world", 3600, 200, vec![vec![0.0; 3600 * 200]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let cam_prime = Camera { center: lonlat_to_merc(Coord::new(0.0, 0.0)), res: 20_000.0, bearing: 0.0, pitch: 0.0 };
        let cam_seam = Camera { center: lonlat_to_merc(Coord::new(179.99, 0.0)), res: 20_000.0, bearing: 0.0, pitch: 0.0 };
        let (v_prime, v_seam) = (
            View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: cam_prime, sky: false },
            View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: cam_seam, sky: false },
        );
        let (g_prime, g_seam) = (Globe::new(&cam_prime, 200.0, 200.0), Globe::new(&cam_seam, 200.0, 200.0));
        let m_prime = pixel_ground_m(&r, &v_prime, Place::Globe(&g_prime), None).unwrap();
        let m_seam = pixel_ground_m(&r, &v_seam, Place::Globe(&g_seam), None).unwrap();
        assert!((m_seam - m_prime).abs() / m_prime < 0.05, "seam {m_seam} vs prime meridian {m_prime}");

        // Tilted bands share the original view's flat scale via `ScaleView`.
        let tilted = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera: Camera { pitch: 45.0, ..cam_prime }, sky: false };
        let band_near = View { camera: Camera { res: 10_000.0, ..cam_prime }, ..v_prime };
        let band_far = View { camera: Camera { res: 60_000.0, ..cam_prime }, ..v_prime };
        let place = Place::Flat(&Flat::Mercator, "mercator");
        let _guard = ScaleView::set(&tilted);
        let z_near = pixel_ground_m(&r, &band_near, place, None).unwrap();
        let z_far = pixel_ground_m(&r, &band_far, place, None).unwrap();
        assert_eq!(z_near, z_far, "every tilted band shares one adjusted Z scale");
        assert!((z_near - 20_000.0).abs() < 50.0, "expected ~20 km from the tilted view, got {z_near}");
    }

    /// A 0–360° grid seen across its seam: the part in view is two strips, one at each end of
    /// the grid, not the whole width.
    #[test]
    fn a_view_across_the_seam_of_a_full_turn_grid_is_two_strips() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
        let r = Raster::new("turn", 36, 18, vec![vec![1.0; 36 * 18]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        // About 90° to each side of 0°: the east strip from column 0, the west one to column 36.
        let view = View {
            width: 400.0,
            height: 200.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 50_000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let w = in_view(&r, &view, Place::Flat(&Flat::Mercator, "mercator"), 400, 200, true).unwrap();
        assert!(w.cols.0 == 0.0 && w.cols.1 > 5.0 && w.cols.1 < 18.0, "{:?}", w.cols);
        let (a, b) = w.cols2.unwrap();
        assert!(a > 18.0 && a < 31.0 && b == 36.0, "{:?}", (a, b));
        // East of 0° only: one strip.
        let east =
            View { camera: Camera { center: lonlat_to_merc(Coord::new(100.0, 0.0)), res: 50_000.0, bearing: 0.0, pitch: 0.0 }, ..view };
        let w = in_view(&r, &east, Place::Flat(&Flat::Mercator, "mercator"), 400, 200, true).unwrap();
        assert!(w.cols2.is_none() && w.cols.0 > 0.0, "{:?}", (w.cols, w.cols2));
    }

    #[test]
    fn shaded_relief_is_unchanged_when_the_geographic_seam_moves() {
        let elevations: Vec<f32> = (0..36).map(|c| (((c as f64 + 0.5) * 10.0).to_radians().sin() * 1_000_000.0) as f32).collect();
        let view = View {
            width: 80.0,
            height: 40.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(0.0, 0.0), res: 50_000.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let render = |origin_x, shift: usize| {
            let gt = GeoTransform { origin_x, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
            let data: Vec<f32> = (0..36 * 18).map(|i| elevations[(i % 36 + shift) % 36]).collect();
            let r = Raster::new("relief", 36, 18, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(270.0, 45.0, 1.0, 0.0, 0.0);
            style.resampling = Resampling::Nearest;
            let mut pm = Pixmap::new(80, 40).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            pm
        };
        let seam = render(0.0, 0);
        let interior = render(-180.0, 18);
        assert!(seam.pixels().iter().all(|p| p.alpha() == 255));
        assert_eq!(seam.data(), interior.data(), "the first and last columns have the same slopes as interior columns");
    }

    /// #348: masked values draw as no data, are never blended into their neighbours, and leave
    /// the stretch to the values shown.
    #[test]
    fn masked_values_draw_as_no_data() {
        // 100 × 100 cells of 1 km in UTM 17N around 81°W, 42°N: a -9999 background the file
        // doesn't flag in the west half, 49 down to 0 by column in the east.
        let gt = GeoTransform { origin_x: 450_000.0, origin_y: 4_700_000.0, pixel_width: 1000.0, pixel_height: -1000.0 };
        let data: Vec<f32> = (0..10_000).map(|i| if i % 100 < 50 { -9999.0 } else { (99 - i % 100) as f32 }).collect();
        let r = Raster::new("utm", 100, 100, vec![data], gt, Crs::from_epsg(32617).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
        let camera = Camera { center: lonlat_to_merc(Coord::new(-81.0, 42.0)), res: 250.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let flat = Place::Flat(&Flat::Mercator, "mercator");
        let mut style = RasterStyle::default_for(&r);
        style.resampling = Resampling::Bilinear;
        let draw_it = |style: &RasterStyle, stats: Option<&[BandStats]>| {
            let mut pm = Pixmap::new(200, 200).unwrap();
            draw(&mut pm, &r, style, stats, &view, 1.0, false, flat, Lights::default());
            pm
        };
        let px = |pm: &Pixmap, x: u32| pm.pixel(x, 100).map(|p| (p.alpha(), p.red())).unwrap_or((0, 0));
        let plain = draw_it(&style, None);
        assert_eq!(px(&plain, 70).0, 255, "unmasked, the background is drawn");

        style.mask = RasterMask { values: vec![-9999.0], ..RasterMask::default() };
        let stats = [style.mask.stats(&r, 0)];
        assert!(stats[0].min == 0.0 && stats[0].max == 49.0, "{:?}", stats[0]);
        let masked = draw_it(&style, Some(&stats));
        assert_eq!(px(&masked, 70).0, 0, "the background is hidden");
        // Across the edge: drawn or hidden, never a blend of -9999 and the 49 beside it, which the
        // stretch (0–49, light to dark) would show black.
        let first = (100..200).find(|x| px(&masked, *x).0 > 0).unwrap();
        assert!(px(&masked, first).1 > 200, "the edge is the light high end: {:?}", px(&masked, first));
        // Stretched over the values shown, 0–49, not with the file's statistics (-9999–49).
        let spread = |pm: &Pixmap| px(pm, first).1.abs_diff(px(pm, 199).1);
        let file_stats = draw_it(&style, None);
        assert!(spread(&masked) > spread(&file_stats) + 40, "{} vs {}", spread(&masked), spread(&file_stats));

        // A range: values outside 35–45 are hidden; with `inside`, those within.
        style.mask = RasterMask { min: Some(35.0), max: Some(45.0), ..RasterMask::default() };
        let outside = draw_it(&style, None);
        style.mask.inside = true;
        let inside = draw_it(&style, None);
        let shown = |pm: &Pixmap| (0..200).filter(|x| px(pm, *x).0 > 0).count();
        assert!(shown(&outside) > 0 && shown(&inside) > 0);
        assert!(shown(&outside) < shown(&plain) && shown(&inside) < shown(&plain));
        for x in 0..200 {
            assert!(!(px(&outside, x).0 > 0 && px(&inside, x).0 > 0), "column {x} is in and out");
        }
    }

    #[test]
    fn draws_a_utm_raster_where_it_belongs() {
        // 100 × 100 cells of 1 km in UTM 17N around 81°W, 42°N, valued by column.
        let gt = GeoTransform { origin_x: 450_000.0, origin_y: 4_700_000.0, pixel_width: 1000.0, pixel_height: -1000.0 };
        let data: Vec<f32> = (0..10_000).map(|i| (i % 100) as f32).collect();
        let r = Raster::new("utm", 100, 100, vec![data], gt, Crs::from_epsg(32617).unwrap(), None, ColorHint::Gray, "Float32").unwrap();
        let style = RasterStyle::default_for(&r);
        let camera = Camera { center: lonlat_to_merc(Coord::new(-81.0, 42.0)), res: 2000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 200.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let mut pm = Pixmap::new(200, 200).unwrap();
        draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
        let alpha = |x: u32, y: u32| pm.pixel(x, y).map(|p| p.alpha()).unwrap_or(0);
        assert_eq!(alpha(100, 100), 255, "the centre is covered");
        assert_eq!(alpha(2, 2), 0, "the corner of the view is outside the raster");
        // West is low (dark), east high (light).
        let lum = |x: u32| pm.pixel(x, 100).map(|p| p.red()).unwrap_or(0);
        assert!(lum(70) < lum(130), "{} vs {}", lum(70), lum(130));
        // Every renderer draws without panicking, at odd view sizes too.
        for kind in ["rgb", "classify", "unique", "shadedRelief"] {
            let mut s = style.clone();
            s.renderer = match kind {
                "rgb" => RasterRenderer::Rgb { red: 0, green: 0, blue: 0 },
                "classify" => rustgis_map::raster::classify(&r, 0, 5, Default::default(), Default::default()),
                "unique" => rustgis_map::raster::unique_values(&r, 0, Default::default()),
                _ => grey_relief(315.0, 45.0, 1.0, 0.0, 0.0),
            };
            s.dra = true;
            s.resampling = Resampling::Bilinear;
            draw(&mut pm, &r, &s, None, &view, 0.5, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
        }
        // High-density screens draw at logical resolution, scaled up.
        let hi = View { pixels_per_point: 2.0, ..view };
        let mut pm2 = Pixmap::new(400, 400).unwrap();
        draw(&mut pm2, &r, &style, None, &hi, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
        assert_eq!(pm2.pixel(200, 200).map(|p| p.alpha()), Some(255));
        assert_eq!(pm2.pixel(4, 4).map(|p| p.alpha()), Some(0));
        // Spread over threads, every pixel comes out as drawn on one, for each renderer.
        let wide = View { width: 420.0, height: 300.0, pixels_per_point: 1.0, camera, sky: false };
        for kind in ["stretch", "rgb", "shadedRelief"] {
            let mut s = style.clone();
            s.renderer = match kind {
                "rgb" => RasterRenderer::Rgb { red: 0, green: 0, blue: 0 },
                "shadedRelief" => grey_relief(315.0, 45.0, 1.0, 0.0, 0.0),
                _ => s.renderer,
            };
            let mut one = Pixmap::new(420, 300).unwrap();
            let mut many = Pixmap::new(420, 300).unwrap();
            draw_with(&mut one, &r, &s, None, &wide, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), 1, Lights::default());
            draw_with(&mut many, &r, &s, None, &wide, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), 7, Lights::default());
            assert!(one.data() == many.data(), "{kind}");
            assert!(one.pixels().iter().any(|p| p.alpha() == 255), "{kind} draws");
        }
        let far = View { width: 3.0, height: 1.0, pixels_per_point: 2.0, camera: Camera::world(), sky: false };
        let mut tiny = Pixmap::new(6, 2).unwrap();
        draw(&mut tiny, &r, &style, None, &far, 1.0, true, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
    }

    /// #1792: a projected raster scaled up to a high-density screen, its reprojection grid and
    /// its scaling spread over threads, comes out as drawn on one, pixel for pixel, at any
    /// scale, opacity and resampling, partly in view or filling it.
    #[test]
    fn scaled_up_on_threads_as_on_one() {
        // 200 × 200 cells of 5 m in Swiss LV95, valued in a ramp with a few holes.
        let gt = GeoTransform { origin_x: 2_696_000.0, origin_y: 1_262_000.0, pixel_width: 5.0, pixel_height: -5.0 };
        let data: Vec<f32> = (0..200 * 200).map(|i| if i % 97 == 0 { -9999.0 } else { ((i % 200) + (i / 200)) as f32 }).collect();
        let r =
            Raster::new("dem", 200, 200, vec![data], gt, Crs::from_epsg(2056).unwrap(), Some(-9999.0), ColorHint::Gray, "Float32").unwrap();
        let centre = lonlat_to_merc(Coord::new(8.7205, 47.4985));
        for (res, ppp) in [(2.0, 1.5), (2.0, 2.0), (0.7, 1.5), (0.7, 1.75), (6.0, 2.0)] {
            for (opacity, resampling) in [(1.0, Resampling::Bilinear), (0.6, Resampling::Nearest), (1.0, Resampling::Nearest)] {
                let mut style = RasterStyle::default_for(&r);
                style.resampling = resampling;
                let camera = Camera { center: centre, res, bearing: 0.0, pitch: 0.0 };
                let view = View { width: 300.0, height: 200.0, pixels_per_point: ppp, camera, sky: false };
                let size = ((300.0 * ppp).ceil() as u32, (200.0 * ppp).ceil() as u32);
                let mut one = Pixmap::new(size.0, size.1).unwrap();
                one.fill(tiny_skia::Color::from_rgba8(20, 120, 40, 255));
                let mut many = one.clone();
                draw_with(
                    &mut one,
                    &r,
                    &style,
                    None,
                    &view,
                    opacity,
                    false,
                    Place::Flat(&Flat::Mercator, "mercator"),
                    1,
                    Lights::default(),
                );
                draw_with(
                    &mut many,
                    &r,
                    &style,
                    None,
                    &view,
                    opacity,
                    false,
                    Place::Flat(&Flat::Mercator, "mercator"),
                    7,
                    Lights::default(),
                );
                assert!(one.data() == many.data(), "res {res} ppp {ppp} opacity {opacity} {resampling:?}");
                assert!(one.pixels().iter().any(|p| p.green() != 120), "res {res} ppp {ppp}: the raster is drawn");
            }
        }
    }

    /// #1109: a lon/lat grid stored from 0 to 360° draws west of Greenwich too, from its columns
    /// past 180°, with no smear where the grid's last column meets its first.
    #[test]
    fn draws_a_0_to_360_grid_on_both_sides_of_greenwich() {
        // 36 × 18 cells of 10°, valued by column: 0 at 0–10°E, 35 at 350–360° (10–0°W).
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
        let data: Vec<f32> = (0..36 * 18).map(|i| (i % 36) as f32).collect();
        let r = Raster::new("world", 36, 18, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let style = RasterStyle::default_for(&r);
        let camera = Camera { center: Coord::new(0.0, 0.0), res: 100_000.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
        let mut pm = Pixmap::new(400, 200).unwrap();
        draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
        let at = |lon: f64| {
            let (x, y) = view.to_screen(lonlat_to_merc(Coord::new(lon, 10.0)));
            pm.pixel(x as u32, y as u32).map(|p| (p.alpha(), p.red())).unwrap_or((0, 0))
        };
        for lon in [-175.0, -100.0, -5.0, 5.0, 80.0, 175.0] {
            assert_eq!(at(lon).0, 255, "{lon}° is drawn");
        }
        // 100°W is column 26 (260°), lighter than column 8 (80°E); 5°W is the last column, 5°E the first.
        assert!(at(-100.0).1 > at(80.0).1, "{:?} vs {:?}", at(-100.0), at(80.0));
        assert!(at(-5.0).1 > at(-100.0).1 && at(5.0).1 < at(80.0).1, "{:?} {:?}", at(-5.0), at(5.0));
    }

    /// A raster in Gauss-Krüger zone 3 on DHDN (EPSG:31467) on a map in ETRS89 UTM 32N
    /// (EPSG:25832): each map place is looked up in the raster by the direct operation between the
    /// two, as a held layer's features are drawn, not through WGS 84 (0.37 m off there). PROJ 9.9.0:
    ///   echo "513223.740371 5403015.206314" | cs2cs -f %.6f EPSG:25832 EPSG:31467
    ///     ->  5404737.597295 3513304.512454   ("DHDN to ETRS89 (2)", northing first)
    #[test]
    fn a_raster_on_a_datum_pair_is_drawn_by_the_direct_operation() {
        let gt = GeoTransform { origin_x: 3_513_000.0, origin_y: 5_405_000.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("gk", 1000, 1000, vec![vec![1.0; 1_000_000]], gt, Crs::Epsg(31467), None, ColorHint::Gray, "Float32").unwrap();
        let flat = Flat::of(&rustgis_map::Projection::Custom("EPSG:25832".into()));
        let camera = Camera { center: Coord::new(513_223.740371, 5_403_015.206314), res: 1.0, bearing: 0.0, pitch: 0.0 };
        let view = View { width: 2.0, height: 2.0, pixels_per_point: 1.0, camera, sky: false };
        let place = Place::Flat(&flat, "EPSG:25832");
        let (c, row) = source(&r, &view, place, direct_of(&r, place).as_ref(), 1.0, 1.0, 1.0).unwrap();
        let (x, y) = (3_513_000.0 + c, 5_405_000.0 - row);
        assert!((x - 3_513_304.512454).abs() < 1e-3 && (y - 5_404_737.597295).abs() < 1e-3, "{x} {y}");
        // The way through WGS 84 lands elsewhere.
        let via = r.transformer().from_lonlat(flat.inverse(camera.center).unwrap()).unwrap();
        assert!((via.x - x).hypot(via.y - y) > 0.1, "{via:?}");
    }

    /// A lon/lat grid on a map centred on the Pacific: across 180°, where the source longitude
    /// jumps from one end of the grid to the other, no strip of values from elsewhere shows.
    #[test]
    fn no_smear_where_the_longitudes_jump() {
        for x0 in [0.0, -180.0] {
            let gt = GeoTransform { origin_x: x0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
            // Valued by longitude: 17 at 170–180°, 18 at 180–190° (-180 to -170°).
            let data: Vec<f32> = (0..36 * 18).map(|i| ((x0 / 10.0) as i32 + i % 36).rem_euclid(36) as f32).collect();
            let r = Raster::new("world", 36, 18, vec![data], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
            let style = RasterStyle::default_for(&r);
            let flat = Flat::Custom(std::sync::Arc::new(rustgis_map::projection::Projector::new("robinson +lon_0=150").unwrap()));
            let camera = Camera { center: Coord::new(0.0, 0.0), res: 100_000.0, bearing: 0.0, pitch: 0.0 };
            let view = View { width: 400.0, height: 200.0, pixels_per_point: 1.0, camera, sky: false };
            let mut pm = Pixmap::new(400, 200).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&flat, "robinson +lon_0=150"), Lights::default());
            let screen = |lon: f64| view.to_screen(flat.forward(Coord::new(lon, 10.0)).unwrap());
            let red = |x: f64, y: f64| pm.pixel(x as u32, y as u32).map(|p| (p.alpha(), p.red())).unwrap_or((0, 0));
            let ((xa, y), (xb, _)) = (screen(170.5), screen(-170.5));
            let (lo, hi) = (red(xa, y).1.min(red(xb, y).1), red(xa, y).1.max(red(xb, y).1));
            assert!(xa < xb && hi > lo, "{x0}: {xa} {xb} {lo} {hi}");
            for x in xa as u32..=xb as u32 {
                let (a, v) = red(f64::from(x), y);
                assert!(a == 255 && (lo..=hi).contains(&v), "{x0}: {v} at x {x}, outside {lo}–{hi}");
            }
        }
    }

    /// A row of 600 screen pixels across a relief of 6 × 3 cells of 100 m whose slope grows
    /// eastward, lit from the west, its middle row drawn: cell `k` covers pixels `100 k - 1` to
    /// `100 k + 98`, its centre on `100 k + 49`, and the last pixel is past the raster. The red
    /// channel of each pixel, or `None` where it isn't drawn. The cast shadows and sky of `light`,
    /// when given, are drawn at full strength; a `mirrored` grid is stored right to left.
    fn relief_row(resampling: Resampling, nodata: Option<f64>, mask: &[f64], light: Lights, mirrored: bool) -> Vec<Option<u8>> {
        let (origin_x, pixel_width) = if mirrored { (600.0, -100.0) } else { (0.0, 100.0) };
        let gt = GeoTransform { origin_x, origin_y: 300.0, pixel_width, pixel_height: -100.0 };
        let mut heights = [0.0, 0.0, 20.0, 60.0, 120.0, 200.0];
        if mirrored {
            heights.reverse();
        }
        let data = heights.repeat(3);
        let r = Raster::new("relief", 6, 3, vec![data], gt, Crs::WebMercator, nodata, ColorHint::Gray, "Float32").unwrap();
        let mut style = RasterStyle::default_for(&r);
        let full = |grid: Option<&[u8]>| if grid.is_some() { 1.0 } else { 0.0 };
        let (shadow, sky) = (full(light.shadow), full(light.sky));
        style.renderer = grey_relief(270.0, 45.0, 1.0, shadow, sky);
        style.resampling = resampling;
        style.mask = RasterMask { values: mask.to_vec(), ..RasterMask::default() };
        let view = View {
            width: 600.0,
            height: 1.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(300.5, 150.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let mut pm = Pixmap::new(600, 1).unwrap();
        draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), light);
        (0..600).map(|x| pm.pixel(x, 0).filter(|p| p.alpha() > 0).map(|p| p.red())).collect()
    }

    /// The middle row of a white relief rising eastward (cells 100 m, slopes of 0, 5.7, 16.7, 26.6,
    /// 35 and 21.8 degrees), lit from `azimuth` with `rock`, `z_factor` and `fill`, as each pixel's
    /// colour.
    fn rock_row(resampling: Resampling, rock: Option<Rock>, z_factor: f64, (azimuth, fill): (f64, f64)) -> Vec<[u8; 3]> {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 300.0, pixel_width: 100.0, pixel_height: -100.0 };
        let data = [0.0, 0.0, 20.0, 60.0, 120.0, 200.0].repeat(3);
        let r = Raster::new("relief", 6, 3, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let mut style = RasterStyle::default_for(&r);
        style.renderer = RasterRenderer::ShadedRelief {
            band: 0,
            ramp: None,
            azimuth,
            altitude: 45.0,
            z_factor,
            shadow: 0.0,
            sky: 0.0,
            texture: 0.0,
            fill,
            rock,
            ambient: None,
            balanced: false,
            shadow_softness: None,
            aerial: 0.0,
            terrain_type: 0.0,
            flats: None,
            generalize: 0.0,
            sun_color: None,
            shadow_color: None,
            adapt: 0.0,
            z_adjust: None,
            tones: None,
            rock_hachures: None,
            stops: None,
        };
        style.resampling = resampling;
        let view = View {
            width: 600.0,
            height: 1.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(300.5, 150.0), res: 1.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let mut pm = Pixmap::new(600, 1).unwrap();
        draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
        (0..600).map(|x| pm.pixel(x, 0).map_or([0; 3], |p| [p.red(), p.green(), p.blue()])).collect()
    }

    /// A plain at 100 m, 48 × 40 cells of 30 m (one pixel each), with low bumps, a levee half a
    /// metre high, a channel a metre deep, a hill whose sides are steeper than 4° and no data in a
    /// corner.
    fn plain_with_landforms() -> Raster {
        let (cols, rows) = (48usize, 40usize);
        let data = (0..rows * cols)
            .map(|i| {
                let (c, r) = ((i % cols) as f32, (i / cols) as f32);
                let bumps = 0.3 * ((c * 0.9).sin() * (r * 0.7).cos());
                let hill = (40.0 - 6.0 * (c - 36.0).hypot(r - 28.0)).max(0.0);
                match (i % cols, i / cols) {
                    (0..3, 0..3) => -9999.0,
                    (_, 10) => 100.6 + bumps,
                    (20, _) => 99.0 + bumps,
                    _ => 100.0 + bumps + hill,
                }
            })
            .collect();
        let gt = GeoTransform { origin_x: 0.0, origin_y: rows as f64 * 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        Raster::new("plain", cols as u32, rows as u32, vec![data], gt, Crs::WebMercator, Some(-9999.0), ColorHint::Gray, "Float32").unwrap()
    }

    /// Flat ground's detail (#3143) moves each cell's direct light by its height above the mean of
    /// its neighbourhood, by the formula: every pixel against main's light worked out here, the
    /// mean summed cell by cell. None, and an amount of 0, draw exactly today's pixels; ground as
    /// steep as 4° or more keeps them; a levee brightens, a channel darkens.
    #[test]
    fn flat_ground_detail_moves_the_light_of_flat_ground_by_its_height() {
        let r = plain_with_landforms();
        let (cols, rows) = (r.width as usize, r.height as usize);
        let view = View {
            width: cols as f64,
            height: rows as f64,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(cols as f64 * 15.0, rows as f64 * 15.0), res: 30.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let height = |c: i64, row: i64| r.value(0, c, row);
        let paint = |flats: Option<Flats>| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(315.0, 45.0, 1.0, 0.0, 0.0);
            if let RasterRenderer::ShadedRelief { flats: f, ramp, .. } = &mut style.renderer {
                (*f, *ramp) = (flats, Some(rustgis_map::Ramp::Terrain));
            }
            style.resampling = Resampling::Nearest;
            let mut pm = Pixmap::new(cols as u32, rows as u32).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            let px = |i: usize| pm.pixel((i % cols) as u32, (i / cols) as u32).filter(|p| p.alpha() > 0);
            let drawn: Vec<Option<[u8; 4]>> = (0..rows * cols).map(|i| px(i).map(|p| [p.red(), p.green(), p.blue(), p.alpha()])).collect();
            (style, drawn)
        };
        // Main's light, the detail added as the issue has it.
        let (cell_x, cell_y) = r.cell_size_m();
        let want = |style: &RasterStyle, flats: Option<Flats>, c: i64, row: i64| {
            let centre = f64::from(height(c, row)?);
            let mut z = [centre; 9];
            for (k, (dx, dy)) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (0, 0), (1, 0), (-1, 1), (0, 1), (1, 1)].into_iter().enumerate() {
                z[k] = height(c + dx, row + dy).map_or(centre, f64::from);
            }
            let mut direct = f64::from(hillshade(&z, cell_x, cell_y, 315.0, 45.0, 1.0));
            let degrees = slope(&z, cell_x, cell_y);
            if let Some(flats) = flats.filter(|f| f.amount > 0.0 && degrees < 4.0) {
                let s = i64::from(flats.size);
                let near: Vec<f64> =
                    (row - s..=row + s).flat_map(|y| (c - s..=c + s).filter_map(move |x| height(x, y))).map(f64::from).collect();
                let mean = near.iter().sum::<f64>() / near.len() as f64;
                direct = (direct + flats.shift(degrees, centre - mean)).clamp(0.0, 255.0);
            }
            Colorizer::new(style, &r, None).color(&[centre as f32], Some(direct.round() as u8))
        };
        let (_, today) = paint(None);
        let some = |amount, size| Some(Flats { amount, size });
        let red = |px: Option<[u8; 4]>| px.map_or(0, |p| i32::from(p[0]));
        for flats in [None, some(0.0, 6), some(1.0, 3), Some(Flats::DEFAULT), some(0.5, 9)] {
            let (style, drawn) = paint(flats);
            let mut moved = 0;
            for (i, px) in drawn.iter().enumerate() {
                let (c, row) = ((i % cols) as i64, (i / cols) as i64);
                assert_eq!(*px, want(&style, flats, c, row), "{flats:?} at {c}, {row}");
                moved += usize::from(*px != today[i]);
            }
            // The hill's sides keep today's light.
            for (c, row) in [(36, 23), (31, 28), (40, 31)] {
                assert_eq!(drawn[row * cols + c], today[row * cols + c], "{flats:?}: steep at {c}, {row}");
            }
            if flats.is_none_or(|f| f.amount == 0.0) {
                assert_eq!(moved, 0, "{flats:?}: today's pixels");
            } else {
                assert!(moved > cols * rows / 2, "{flats:?}: {moved}");
                assert!(red(drawn[10 * cols + 10]) > red(today[10 * cols + 10]), "{flats:?}: the levee brightens");
                assert!(red(drawn[30 * cols + 20]) < red(today[30 * cols + 20]), "{flats:?}: the channel darkens");
            }
        }
    }

    /// A cell's mean from the table of sums is the one summed cell by cell, on a grid with no data
    /// and masked heights, at its edges, across a whole turn's seam, and for the cells the table
    /// doesn't cover (summed as they come). A size written past the widest is the widest.
    #[test]
    fn flat_means_from_the_table_are_the_cells_own() {
        let (cols, rows) = (24i64, 10i64);
        let data: Vec<f32> = (0..cols * rows).map(|i| if i % 17 == 5 { -9999.0 } else { ((i * 37) % 23) as f32 * 1.5 }).collect();
        let mask = RasterMask { values: vec![9.0], ..RasterMask::default() };
        for (crs, gt) in [
            (Crs::WebMercator, GeoTransform { origin_x: 0.0, origin_y: 300.0, pixel_width: 30.0, pixel_height: -30.0 }),
            (Crs::LonLat, GeoTransform { origin_x: -180.0, origin_y: 90.0, pixel_width: 15.0, pixel_height: -18.0 }),
        ] {
            let r = Raster::new("dem", cols as u32, rows as u32, vec![data.clone()], gt, crs, Some(-9999.0), ColorHint::Gray, "Float32")
                .unwrap();
            let wrap = full_turn_width(&r);
            assert_eq!(wrap.is_some(), crs == Crs::LonLat);
            let all: Vec<_> = (0..cols * rows).map(|i| Some(((i % cols) as f64 + 0.5, (i / cols) as f64 + 0.5))).collect();
            let west: Vec<_> = (0..rows).map(|j| Some((0.5, j as f64 + 0.5))).collect();
            assert_eq!(FlatMeans::new(Flats { amount: 1.0, size: 10_000 }, &r, &mask, 0, wrap, &all).flats.size, Flats::MAX_SIZE);
            for size in [1, 3, 6] {
                for (grid, covered) in [(&all, true), (&west, false)] {
                    let means = FlatMeans::new(Flats { amount: 1.0, size }, &r, &mask, 0, wrap, grid);
                    assert_eq!(means.cols >= cols, covered, "{crs:?} {size}");
                    for (c, row) in (0..cols * rows).map(|i| (i % cols, i / cols)) {
                        let s = i64::from(size);
                        let x = if wrap.is_some() { (c - s, c + s + 1) } else { ((c - s).max(0), (c + s + 1).min(cols)) };
                        let cells = mean_by_cells(&r, &mask, 0, wrap, x, ((row - s).max(0), (row + s + 1).min(rows)));
                        let mean = means.mean(&r, &mask, 0, wrap, (c, row));
                        assert!(
                            mean.zip(cells).is_some_and(|(a, b)| (a - b).abs() < 1e-9),
                            "{crs:?} {size} {c}, {row}: {mean:?} {cells:?}"
                        );
                    }
                }
            }
        }
    }

    /// A valley of 30 m cells, 18° at its sides, cut by gullies 3 cells apart and up to 4 m deep,
    /// with no data in a corner.
    fn gullied_valley(crs: Crs, gt: GeoTransform) -> Raster {
        let (cols, rows) = (64usize, 48usize);
        let data = (0..rows * cols)
            .map(|i| {
                let (c, r) = ((i % cols) as f32, (i / cols) as f32);
                match (i % cols, i / cols) {
                    (0..4, 0..4) => -9999.0,
                    _ => 500.0 + 0.15 * (c - 32.0).powi(2) + 4.0 * (c * 1.9).sin() * (r * 1.3).cos(),
                }
            })
            .collect();
        Raster::new("valley", cols as u32, rows as u32, vec![data], gt, crs, Some(-9999.0), ColorHint::Gray, "Float32").unwrap()
    }

    fn valley_in_metres() -> Raster {
        gullied_valley(Crs::WebMercator, GeoTransform { origin_x: 0.0, origin_y: 48.0 * 30.0, pixel_width: 30.0, pixel_height: -30.0 })
    }

    /// The heights of `r` smoothed as a generalised relief's are (#3145), worked out the slow way:
    /// each the mean of the valid heights around it weighted by the three boxes' kernel.
    fn smoothed_by_kernel(r: &Raster, sigma: f64) -> impl Fn(i64, i64) -> Option<f64> + '_ {
        let mut kernel = vec![1.0];
        for rad in box_radii(sigma) {
            let width = 2 * rad + 1;
            let mut next = vec![0.0; kernel.len() + width - 1];
            for (i, k) in kernel.iter().enumerate() {
                for slot in next.iter_mut().skip(i).take(width) {
                    *slot += k / width as f64;
                }
            }
            kernel = next;
        }
        let reach = (kernel.len() / 2) as i64;
        move |c, row| {
            r.value(0, c, row)?;
            let (mut sum, mut weight) = (0.0, 0.0);
            for dy in -reach..=reach {
                for dx in -reach..=reach {
                    if let Some(v) = r.value(0, c + dx, row + dy) {
                        let w = kernel[(dx + reach) as usize] * kernel[(dy + reach) as usize];
                        (sum, weight) = (sum + w * f64::from(v), weight + w);
                    }
                }
            }
            Some(sum / weight)
        }
    }

    /// A generalised Shaded Relief (#3145) lights each cell from the heights smoothed with a
    /// Gaussian of its size in metres and colours it by its own: every pixel against the light
    /// worked out here from heights smoothed the slow way. 0 draws as before; 90 m on 30 m cells
    /// smooths away the gullies and keeps the valley.
    #[test]
    fn a_generalised_relief_lights_its_smoothed_heights_and_colours_its_own() {
        let r = valley_in_metres();
        let (cols, rows) = (r.width as usize, r.height as usize);
        let view = View {
            width: cols as f64,
            height: rows as f64,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(cols as f64 * 15.0, rows as f64 * 15.0), res: 30.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let paint = |generalize: f64, ramp: Option<rustgis_map::Ramp>| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(315.0, 45.0, 1.0, 0.0, 0.0);
            if let RasterRenderer::ShadedRelief { generalize: g, ramp: tint, .. } = &mut style.renderer {
                (*g, *tint) = (generalize, ramp.clone());
            }
            style.resampling = Resampling::Nearest;
            let mut pm = Pixmap::new(cols as u32, rows as u32).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            let px = |i: usize| pm.pixel((i % cols) as u32, (i / cols) as u32).filter(|p| p.alpha() > 0);
            let drawn: Vec<Option<[u8; 4]>> = (0..rows * cols).map(|i| px(i).map(|p| [p.red(), p.green(), p.blue(), p.alpha()])).collect();
            (style, drawn)
        };
        let own = |c: i64, row: i64| r.value(0, c, row).map(f64::from);
        let smooth = smoothed_by_kernel(&r, 3.0);
        let want = |style: &RasterStyle, height: &dyn Fn(i64, i64) -> Option<f64>, c: i64, row: i64| {
            let centre = own(c, row)?;
            let mid = height(c, row)?;
            let mut z = [mid; 9];
            for (k, (dx, dy)) in [(-1, -1), (0, -1), (1, -1), (-1, 0), (0, 0), (1, 0), (-1, 1), (0, 1), (1, 1)].into_iter().enumerate() {
                z[k] = height(c + dx, row + dy).unwrap_or(mid);
            }
            let direct = hillshade(&z, 30.0, 30.0, 315.0, 45.0, 1.0);
            Colorizer::new(style, &r, None).color(&[centre as f32], Some(direct))
        };
        let red = |px: Option<[u8; 4]>| px.map_or(0.0, |p| f64::from(p[0]));
        // How much the light changes from one pixel to the next along the rows: the gullies.
        let rough = |drawn: &[Option<[u8; 4]>]| {
            let steps: Vec<f64> = (0..rows)
                .flat_map(|j| (4..cols - 1).map(move |i| (j, i)))
                .map(|(j, i)| (red(drawn[j * cols + i + 1]) - red(drawn[j * cols + i])).abs())
                .collect();
            steps.iter().sum::<f64>() / steps.len() as f64
        };
        let terrain = Some(rustgis_map::Ramp::Terrain);
        let (style, today) = paint(0.0, terrain.clone());
        for (i, px) in today.iter().enumerate() {
            let (c, row) = ((i % cols) as i64, (i / cols) as i64);
            assert_eq!(*px, want(&style, &own, c, row), "0 at {c}, {row}");
        }
        let (style, drawn) = paint(90.0, terrain);
        for (i, px) in drawn.iter().enumerate() {
            let (c, row) = ((i % cols) as i64, (i / cols) as i64);
            assert_eq!(*px, want(&style, &smooth, c, row), "90 m at {c}, {row}");
        }
        // In grey, the light alone.
        let ((_, today), (_, drawn)) = (paint(0.0, None), paint(90.0, None));
        assert!(rough(&drawn) < rough(&today) / 3.0, "gullies: {} against {}", rough(&drawn), rough(&today));
        // The valley stays: its east side, facing the sun in the north-west, lit more than its west.
        let side = |drawn: &[Option<[u8; 4]>], from: usize| {
            (0..rows).map(|j| (from..from + 12).map(|i| red(drawn[j * cols + i])).sum::<f64>()).sum::<f64>()
        };
        assert!(side(&drawn, 44) > side(&drawn, 8) * 1.1, "{} {}", side(&drawn, 44), side(&drawn, 8));
    }

    /// The smoothed heights over a part of the view are the whole grid's (the filter's reach past
    /// it is read), across a whole turn's seam too; in blocks, when too many cells are in view,
    /// they stay within a metre and a half of them (blocks of 3 cells, a Gaussian of 6, gullies 4 m
    /// deep); outside the cells covered there are none.
    #[test]
    fn smoothed_heights_in_part_of_the_view_are_the_whole_grids() {
        let mask = RasterMask::default();
        for r in [
            valley_in_metres(),
            gullied_valley(Crs::LonLat, GeoTransform { origin_x: -180.0, origin_y: 12.0, pixel_width: 5.625, pixel_height: -0.5 }),
        ] {
            let (cols, rows, wrap) = (i64::from(r.width), i64::from(r.height), full_turn_width(&r));
            let at = |c: i64, row: i64| Some((c as f64 + 0.5, row as f64 + 0.5));
            let all: Vec<_> = (0..cols * rows).map(|i| at(i % cols, i / cols)).collect();
            let west: Vec<_> = (0..rows).flat_map(|row| [at(0, row), at(1, row)]).collect();
            let metres = 3.0 * r.cell_size_ground_m().0;
            let whole = Smoothed::new(metres, &r, &mask, 0, wrap, &all, 1);
            let part = Smoothed::new(metres, &r, &mask, 0, wrap, &west, 1);
            assert!(part.span.0 < cols + 2 * wrap.unwrap_or(0), "{:?}: a part", r.crs);
            for (c, row) in (0..rows).flat_map(|row| (0..2).map(move |c| (c, row))) {
                let (a, b) = (whole.height((c, row), wrap), part.height((c, row), wrap));
                assert!(a.zip(b).is_some_and(|(a, b)| (a - b).abs() < 1e-9) || (a.is_none() && b.is_none()), "{c}, {row}: {a:?} {b:?}");
                assert!(a.is_some() || r.value(0, c, row).is_none(), "{c}, {row}: a valid cell has one");
            }
            assert_eq!(part.height((cols / 2, rows / 2), wrap), None, "outside the part");
            if wrap.is_some() {
                let (a, b) = (part.height((cols - 1, 5), wrap), whole.height((cols - 1, 5), wrap));
                assert!(a.zip(b).is_some_and(|(a, b)| (a - b).abs() < 1e-9), "the seam's other side: {a:?} {b:?}");
            }
            // In blocks of two cells or more, with the size of the Gaussian twice as wide.
            let blocks = Smoothed::within(
                2.0 * metres,
                &r,
                &mask,
                0,
                wrap,
                &all,
                SmoothLimits { cells: (cols * rows / 3) as usize, reads: MAX_SMOOTH_READS },
                1,
            );
            let fine = Smoothed::new(2.0 * metres, &r, &mask, 0, wrap, &all, 1);
            assert!(blocks.step >= 2 && blocks.heights.len() <= (cols * rows / 3) as usize, "{}", blocks.step);
            for (c, row) in (8..rows - 8).flat_map(|row| (8..cols - 8).map(move |c| (c, row))) {
                let (a, b) = (fine.height((c, row), wrap).unwrap(), blocks.height((c, row), wrap).unwrap());
                assert!((a - b).abs() < 1.5, "{c}, {row}: {a} {b}");
            }
        }
    }

    /// A turned raster is lit from smoothed heights wherever its pixels fall, not only where the
    /// view's unturned box does: a tilted plane, which smoothing leaves as it is, drawn turned a
    /// quarter in a long, low view is lit as it is without the generalisation.
    #[test]
    fn a_turned_generalised_relief_is_smoothed_wherever_its_pixels_fall() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 400.0 * 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        let plane = (0..400 * 400).map(|i| 100.0 + 9.0 * (i % 400) as f32 + 4.0 * (i / 400) as f32).collect();
        let r = Raster::new("plane", 400, 400, vec![plane], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let view = View {
            width: 200.0,
            height: 20.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(6000.0, 6000.0), res: 30.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let paint = |generalize: f64| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(315.0, 45.0, 1.0, 0.0, 0.0);
            if let RasterRenderer::ShadedRelief { generalize: g, .. } = &mut style.renderer {
                *g = generalize;
            }
            (style.resampling, style.rotation) = (Resampling::Nearest, 90.0);
            let mut pm = Pixmap::new(200, 20).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            pm.data().to_vec()
        };
        let (today, generalised) = (paint(0.0), paint(60.0));
        let differ = today.chunks(4).zip(generalised.chunks(4)).filter(|(a, b)| a != b).count();
        assert_eq!(differ, 0, "pixels lit otherwise");
    }

    /// A generalisation wider than [`MAX_SIGMA_CELLS`] cells is smoothed in blocks wide enough to
    /// hold it, not cut to the widest: 30 km on 30 m cells isn't 7.68 km.
    #[test]
    fn a_generalisation_past_the_widest_kernel_is_smoothed_in_blocks() {
        let r = valley_in_metres();
        let all: Vec<_> = (0..64 * 48).map(|i| Some(((i % 64) as f64 + 0.5, (i / 64) as f64 + 0.5))).collect();
        let at = |metres| Smoothed::new(metres, &r, &RasterMask::default(), 0, None, &all, 1);
        let (widest, past) = (at(MAX_SIGMA_CELLS * 30.0), at(30_000.0));
        assert_eq!(widest.step, 1);
        assert!(past.step >= 4, "{}", past.step);
        assert_ne!(past.height((32, 24), None), widest.height((32, 24), None));
    }

    /// On a whole turn narrower than the filter's reach, a height takes in every column the
    /// filter reaches, round the turn as often as it does: as filtering the turn periodically.
    #[test]
    fn a_whole_turn_narrower_than_the_filter_is_smoothed_round_it() {
        let gt = GeoTransform { origin_x: -180.0, origin_y: 1.35, pixel_width: 90.0, pixel_height: -0.9 };
        let r =
            Raster::new("turn", 4, 3, vec![[0.0, 0.0, 0.0, 100.0].repeat(3)], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let wrap = full_turn_width(&r);
        assert_eq!(wrap, Some(4));
        let metres = 2.5 * generalise_sigma(1.0, &r, (1.0, 1.0), 1.5).0.recip();
        let all: Vec<_> = (0..12).map(|i| Some(((i % 4) as f64 + 0.5, (i / 4) as f64 + 0.5))).collect();
        let smoothed = Smoothed::new(metres, &r, &RasterMask::default(), 0, wrap, &all, 1);
        // The three boxes' kernel, wrapped round the four columns.
        let mut kernel = vec![1.0];
        for rad in box_radii(2.5) {
            let mut next = vec![0.0; kernel.len() + 2 * rad];
            for (i, k) in kernel.iter().enumerate() {
                for slot in next.iter_mut().skip(i).take(2 * rad + 1) {
                    *slot += k / (2 * rad + 1) as f64;
                }
            }
            kernel = next;
        }
        let reach = (kernel.len() / 2) as i64;
        for c in 0..4 {
            let want: f64 =
                kernel.iter().enumerate().map(|(k, w)| w * if (c + k as i64 - reach).rem_euclid(4) == 3 { 100.0 } else { 0.0 }).sum();
            let got = smoothed.height((c, 1), wrap).unwrap();
            assert!((got - want).abs() < 1e-9, "{c}: {got} {want}");
        }
    }

    /// The cells a generalisation reads past those it lights reach about three times its Gaussian,
    /// past the widest kernel too, in the blocks it is smoothed in: a part read in place is padded
    /// by them (#3145).
    #[test]
    fn a_generalisations_reach_covers_three_times_its_gaussian() {
        for sigma in [1.0, 4.0, 40.0, 255.0, 333.0, 1000.0] {
            let reach = generalised_reach(sigma, sigma / 2.0);
            assert!(reach.0 as f64 >= 2.95 * sigma && reach.1 as f64 >= 1.45 * sigma, "{sigma}: {reach:?}");
            assert!((reach.0 as f64) < 3.0 * sigma + 2.0 * block_step(sigma) as f64 + 4.0, "{sigma}: {reach:?}");
        }
    }

    /// A generalisation written by hand past the widest, or not a size, draws without a panic (a
    /// file is hostile): past the widest, as the widest; NaN or below 0, as none (#3434 review).
    #[test]
    fn a_generalisation_out_of_range_in_a_file_draws_within_it() {
        let r = valley_in_metres();
        let view = View {
            width: 64.0,
            height: 48.0,
            pixels_per_point: 1.0,
            camera: Camera { center: Coord::new(960.0, 720.0), res: 30.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let paint = |generalize: f64| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(315.0, 45.0, 1.0, 0.0, 0.0);
            if let RasterRenderer::ShadedRelief { generalize: g, .. } = &mut style.renderer {
                *g = generalize;
            }
            let mut pm = Pixmap::new(64, 48).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            pm.data().to_vec()
        };
        let (widest, none) = (paint(rustgis_map::raster::GENERALIZE_MAX), paint(0.0));
        assert_ne!(widest, none);
        for past in [1e20, f64::INFINITY, f64::MAX, rustgis_map::raster::GENERALIZE_MAX + 1.0] {
            assert!(paint(past) == widest, "{past}");
        }
        for odd in [f64::NAN, -5.0, f64::NEG_INFINITY] {
            assert!(paint(odd) == none, "{odd}");
        }
        // However small the cells, the smoothing's sums stay in range.
        assert!(smoothing_reach(f64::MAX, block_step(f64::MAX)) > 0);
        assert!(generalised_reach(1e300, 1e300).0 > 0);
    }

    /// A part's pixels `pad` past each side of a level `len` pixels long stay on the level, however
    /// large the pad: a generalisation's reach on a hostile file's tiny cells is `u32::MAX`
    /// (#3434 review).
    #[test]
    fn a_part_padded_past_its_level_stays_on_it() {
        assert_eq!(padded((10, 20), 3, 100), (7, 24));
        assert_eq!(padded((10, 20), 50, 100), (0, 71));
        assert_eq!(padded((10, 20), u32::MAX, 100), (0, 100));
        assert_eq!(padded((u32::MAX - 1, u32::MAX), u32::MAX, u32::MAX), (0, u32::MAX));
    }

    /// Past the cap on reads, a block is the mean of a regular sample of its cells: with a read a
    /// block, its middle cell. Here the cells between the middles stand a kilometre up, and no
    /// height comes near them; with reads to spare, every cell counts.
    #[test]
    fn past_the_cap_a_view_reads_one_cell_a_block() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 60.0 * 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        let data = (0..60 * 60).map(|i| if i % 60 % 3 == 1 && i / 60 % 3 == 1 { 500.0 + (i % 60) as f32 } else { 1500.0 }).collect();
        let r = Raster::new("middles", 60, 60, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let all: Vec<_> = (0..60 * 60).map(|i| Some(((i % 60) as f64 + 0.5, (i / 60) as f64 + 0.5))).collect();
        let at = |reads| Smoothed::within(30.0, &r, &RasterMask::default(), 0, None, &all, SmoothLimits { cells: 500, reads }, 1);
        let (sampled, every) = (at(400), at(3600));
        assert_eq!((sampled.step, every.step), (3, 3));
        for (c, row) in (0..60 * 60).map(|i| (i % 60, i / 60)) {
            let h = sampled.height((c, row), None).unwrap();
            assert!((500.0..=560.0).contains(&h), "{c}, {row}: {h}");
            assert!(every.height((c, row), None).unwrap() > 1300.0, "{c}, {row}: every cell");
        }
    }

    /// The filter's work space counts toward the cap too: a view one block wide and many tall
    /// (each pass's line as long as the view) is smoothed in larger blocks.
    #[test]
    fn the_filters_lines_count_toward_the_cap() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 4000.0 * 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        let r = Raster::new("tall", 2, 4000, vec![vec![100.0; 8000]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let all: Vec<_> = (0..8000).map(|i| Some(((i % 2) as f64 + 0.5, (i / 2) as f64 + 0.5))).collect();
        let limits = SmoothLimits { cells: 8000, reads: MAX_SMOOTH_READS };
        let smoothed = Smoothed::within(30.0, &r, &RasterMask::default(), 0, None, &all, limits, 1);
        assert!(smoothed.step >= 2, "{}", smoothed.step);
        assert!(smoothed.height((1, 2000), None).is_some_and(|h| (h - 100.0).abs() < 1e-9));
    }

    /// Blocks sit on the grid, not on the view: a part of the view far from the grid's edges is
    /// smoothed in the same blocks as the whole, so its heights are the whole's. On any number of
    /// threads, the same heights.
    #[test]
    fn blocks_are_the_grids_wherever_the_view_is() {
        let (cols, rows) = (2400i64, 8i64);
        let gt = GeoTransform { origin_x: 0.0, origin_y: rows as f64 * 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        let data = (0..cols * rows).map(|i| 500.0 + 40.0 * ((i % cols) as f32 * 0.05).sin() + (i / cols) as f32).collect();
        let r = Raster::new("long", cols as u32, rows as u32, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let at = |c: i64, row: i64| Some((c as f64 + 0.5, row as f64 + 0.5));
        let all: Vec<_> = (0..cols * rows).map(|i| at(i % cols, i / cols)).collect();
        let part: Vec<_> = (0..rows).flat_map(|row| (1199..1203).map(move |c| at(c, row))).collect();
        let mask = RasterMask::default();
        let whole = Smoothed::new(9000.0, &r, &mask, 0, None, &all, 1);
        let small = Smoothed::new(9000.0, &r, &mask, 0, None, &part, 1);
        assert!(whole.step >= 2 && small.step == whole.step && small.origin.0 > 0, "{} {} {:?}", whole.step, small.step, small.origin);
        let threads = Smoothed::new(9000.0, &r, &mask, 0, None, &all, 4);
        for (c, row) in (0..rows).flat_map(|row| (1199..1203).map(move |c| (c, row))) {
            let (a, b) = (whole.height((c, row), None).unwrap(), small.height((c, row), None).unwrap());
            assert!((a - b).abs() < 1e-9, "{c}, {row}: {a} {b}");
            assert_eq!(threads.height((c, row), None), Some(a), "{c}, {row}: threads");
        }
    }

    /// A view smoothed within a tight budget keeps its blocks on any number of threads: what the
    /// threads' lines need comes out of the workers, not the block size (#3435 review). With a
    /// budget below what any block size needs, it still ends, in blocks the grid's size.
    #[test]
    fn the_budget_sets_the_blocks_whatever_the_threads() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 40.0 * 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        let data = (0..40 * 40).map(|i| if i == 20 * 40 + 20 { 100.0 } else { 0.0 }).collect();
        let r = Raster::new("spike", 40, 40, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let all: Vec<_> = (0..40 * 40).map(|i| Some(((i % 40) as f64 + 0.5, (i / 40) as f64 + 0.5))).collect();
        let at = |cells, threads| {
            Smoothed::within(30.0, &r, &RasterMask::default(), 0, None, &all, SmoothLimits { cells, reads: MAX_SMOOTH_READS }, threads)
        };
        let (one, eight) = (at(1800, 1), at(1800, 8));
        assert_eq!((one.step, eight.step), (1, 1));
        assert_eq!(one.heights, eight.heights);
        for threads in [1, 8] {
            let least = at(1, threads);
            assert!(least.step >= 1 && least.step <= 64, "{threads}: {}", least.step);
            assert!(least.height((20, 20), None).is_some_and(f64::is_finite), "{threads}");
        }
    }

    /// A view narrower than a block (a raster one cell wide) reads its cells: every one when they
    /// fit the cap, and a sample that reaches into each block that has cells when they don't
    /// (#3435 review: a column one cell wide was sampled past its edge and drawn flat).
    #[test]
    fn a_view_narrower_than_a_block_samples_its_cells() {
        let gt = GeoTransform { origin_x: 0.0, origin_y: 3000.0 * 30.0, pixel_width: 30.0, pixel_height: -30.0 };
        let r = Raster::new("column", 1, 3000, vec![vec![100.0; 3000]], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
        let all: Vec<_> = (0..3000).map(|row| Some((0.5, row as f64 + 0.5))).collect();
        for reads in [3000, 700] {
            let smoothed = Smoothed::within(30.0, &r, &RasterMask::default(), 0, None, &all, SmoothLimits { cells: 400, reads }, 1);
            assert!(smoothed.step >= 2, "{reads}: {}", smoothed.step);
            for row in (0..3000).step_by(7) {
                let h = smoothed.height((0, row), None);
                assert!(h.is_some_and(|h| (h - 100.0).abs() < 1e-9), "{reads}: {row}: {h:?}");
            }
        }
    }

    /// The cells read a block, counted as the sample reads them, keep the reads within the cap;
    /// a sample no sparser than it needs, and every cell when they fit (#3435 review).
    #[test]
    fn a_blocks_sample_keeps_the_reads_within_the_cap() {
        let read = |step: i64, every: i64| {
            let per_side = (step - every / 2 + every - 1) / every;
            per_side * per_side
        };
        for (step, blocks, reads) in
            [(8, 1_960_000, MAX_SMOOTH_READS), (3, 400, 3600), (3, 400, 400), (7, 1000, 9000), (16, 70_000, MAX_SMOOTH_READS)]
        {
            let every = sample_every(step, blocks, reads);
            assert!(blocks as i64 * read(step, every) <= reads as i64 || every == step, "{step} {blocks} {reads}: {every}");
            if every > 1 {
                assert!(blocks as i64 * read(step, every - 1) > reads as i64, "{step} {blocks} {reads}: {every} could be less");
            }
        }
        assert_eq!(sample_every(3, 400, 3600), 1);
    }

    /// Three box passes add up to about the Gaussian's spread (within a fifth of a cell from one
    /// cell up to the widest), none under half a cell or for a size that isn't one.
    #[test]
    fn box_radii_spread_as_far_as_the_gaussian() {
        for sigma in (0..=2600).map(|i| 1.0 + f64::from(i) * 0.098) {
            let variance: f64 = box_radii(sigma).iter().map(|r| ((2 * r + 1).pow(2) - 1) as f64 / 12.0).sum();
            assert!((variance.sqrt() - sigma.min(MAX_SIGMA_CELLS)).abs() < 0.2, "{sigma}: {}", variance.sqrt());
        }
        for sigma in [0.0, 0.3, 0.45, -2.0, f64::NAN, f64::INFINITY] {
            assert_eq!(box_radii(sigma), [0, 0, 0], "{sigma}");
        }
    }

    /// Rock on steep slopes (#1913) tints by the ground's own slope before the light: the cells
    /// below `from` keep today's pixels, those past `to` are the rock colour lit, those between
    /// lean toward it; a Z factor changes the light, not the tint; and Bilinear blends the tint
    /// between cell centres as it blends the light.
    #[test]
    fn rock_tints_steep_slopes_before_the_light() {
        const WEST: (f64, f64) = (270.0, 0.0);
        let rock = Rock { from: 10.0, to: 30.0, color: rustgis_map::Rgba::rgb(200, 100, 50) };
        let plain = rock_row(Resampling::Nearest, None, 1.0, WEST);
        let rocky = rock_row(Resampling::Nearest, Some(rock), 1.0, WEST);
        let centre = |row: &[[u8; 3]], k: usize| row[100 * k + 49];
        // Green over red: 1 on the white relief, 0.5 on the rock, whatever the light.
        let tint = |c: [u8; 3]| f64::from(c[1]) / f64::from(c[0]);
        for k in [0, 1] {
            assert_eq!(centre(&rocky, k), centre(&plain, k), "cell {k} is below from");
        }
        assert!((tint(centre(&rocky, 4)) - 0.5).abs() < 0.02, "cell 4 is past to: {:?}", centre(&rocky, 4));
        for k in [2, 3, 5] {
            let t = tint(centre(&rocky, k));
            assert!(0.52 < t && t < 0.98, "cell {k} leans toward rock: {t}");
        }
        assert!(tint(centre(&rocky, 2)) > tint(centre(&rocky, 3)), "steeper, more rock");
        // Three times the Z factor: other lights, the same tints.
        let steeper = rock_row(Resampling::Nearest, Some(rock), 3.0, WEST);
        for k in 1..6 {
            assert_ne!(centre(&steeper, k), centre(&rocky, k), "cell {k}: the light changes");
            assert!((tint(centre(&steeper, k)) - tint(centre(&rocky, k))).abs() < 0.02, "cell {k}: the tint doesn't");
        }
        // Bilinear: the tint runs from cell 2's centre to cell 3's, not in a step.
        let bilinear = rock_row(Resampling::Bilinear, Some(rock), 1.0, WEST);
        let tints = |row: &[[u8; 3]]| row[249..=349].iter().map(|c| (tint(*c) * 1000.0).round() as i64).collect::<Vec<_>>();
        let mut seen = tints(&bilinear);
        // (Each colour channel is rounded to a byte: a tint can step back by a hundredth.)
        assert!(seen.windows(2).all(|w| w[1] <= w[0] + 10), "toward more rock all the way: {seen:?}");
        seen.dedup();
        let mut stepped = tints(&rocky);
        stepped.dedup();
        assert!(seen.len() > 20 && stepped.len() == 2, "{} tints blended, {} nearest", seen.len(), stepped.len());
    }

    /// Rock and the fill light (#1912) together: the slopes turned from the sun take the rock
    /// colour, and the fill lightens it as it lightens the ramp, keeping its tint; flat ground
    /// gets neither.
    #[test]
    fn the_fill_light_lightens_the_rock_too() {
        let rock = Rock { from: 10.0, to: 30.0, color: rustgis_map::Rgba::rgb(200, 100, 50) };
        // The sun from the east: the slopes rising eastward face away from it, toward the fill.
        let unfilled = rock_row(Resampling::Nearest, Some(rock), 1.0, (90.0, 0.0));
        let filled = rock_row(Resampling::Nearest, Some(rock), 1.0, (90.0, 1.0));
        let plain = rock_row(Resampling::Nearest, None, 1.0, (90.0, 1.0));
        let centre = |row: &[[u8; 3]], k: usize| row[100 * k + 49];
        let tint = |c: [u8; 3]| f64::from(c[1]) / f64::from(c[0]);
        let (dim, lit) = (centre(&unfilled, 4), centre(&filled, 4));
        assert!(lit.iter().zip(dim).all(|(l, d)| *l > d), "cell 4 (35 degrees) lightened: {dim:?} to {lit:?}");
        assert!((tint(lit) - 0.5).abs() < 0.02 && (tint(dim) - 0.5).abs() < 0.02, "the rock's tint kept: {dim:?} {lit:?}");
        assert!(tint(centre(&plain, 4)) > 0.98, "no rock: the white relief, filled");
        assert_eq!(centre(&filled, 0), centre(&unfilled, 0), "flat: no fill");
        assert_eq!(centre(&filled, 0), centre(&plain, 0), "flat: no rock");
    }

    /// Bilinear relief blends the four cells' light (#1880): the same as Nearest at each cell's
    /// centre and in the outer half of the edge cells, and in between from one centre's light to
    /// the next, not in steps. Nearest keeps one light per cell.
    #[test]
    fn bilinear_relief_blends_the_light_between_cell_centres() {
        let nearest = relief_row(Resampling::Nearest, None, &[], Lights::default(), false);
        let bilinear = relief_row(Resampling::Bilinear, None, &[], Lights::default(), false);
        // Stored right to left, the cells are read westward: the same pixels (the last one, on
        // the raster's edge, falls on the other side of it).
        assert_eq!(relief_row(Resampling::Bilinear, None, &[], Lights::default(), true)[..599], bilinear[..599]);
        let centre = |k: usize| nearest[100 * k + 49].unwrap();
        for k in 0..6 {
            assert!(nearest[100 * k..100 * k + 98].iter().all(|v| *v == Some(centre(k))), "nearest, cell {k}");
            assert_eq!(bilinear[100 * k + 49], Some(centre(k)), "bilinear at the centre of cell {k}");
        }
        assert!(bilinear[..49].iter().all(|v| *v == Some(centre(0))) && bilinear[550..599].iter().all(|v| *v == Some(centre(5))));
        for k in 1..4 {
            let (a, b) = (centre(k), centre(k + 1));
            assert!(b > a + 5, "the slope grows toward the sun: {a} to {b}");
            let between: Vec<u8> = bilinear[100 * k + 49..=100 * k + 149].iter().map(|v| v.unwrap()).collect();
            assert!(between.windows(2).all(|w| w[0] <= w[1] && w[1] - w[0] <= 2), "cells {k} to {}: {between:?}", k + 1);
            let middle = between[50];
            assert!(a < middle && middle < b, "cells {k} to {}: {middle} between {a} and {b}", k + 1);
        }
    }

    /// A no-data or masked cell is left out of the blend, the others' weights scaled up: next to
    /// it the relief keeps its own cell's light, rather than darkening toward the hole.
    #[test]
    fn bilinear_relief_leaves_a_hidden_cell_out_of_the_blend() {
        for (nodata, mask) in [(Some(120.0), &[][..]), (None, &[120.0][..])] {
            let nearest = relief_row(Resampling::Nearest, nodata, mask, Lights::default(), false);
            let bilinear = relief_row(Resampling::Bilinear, nodata, mask, Lights::default(), false);
            // Cell 4 is hidden; cell 3's light runs on to its edge, and cell 5's from its own.
            assert!(bilinear[399..499].iter().all(Option::is_none), "{nodata:?} {mask:?}");
            assert!(bilinear[349..399].iter().all(|v| v.is_some() && *v == nearest[349]), "{nodata:?} {mask:?}");
            assert!(bilinear[499..599].iter().all(|v| v.is_some() && *v == nearest[549]), "{nodata:?} {mask:?}");
        }
    }

    /// A relief adapting its light to the landforms (#3149) lights each cell from the sun's azimuth
    /// turned by its grid: no turn draws as one light, a turn away from a slope's face darkens it.
    #[test]
    fn a_reliefs_light_turns_by_its_grid() {
        let one = relief_row(Resampling::Nearest, None, &[], Lights::default(), false);
        let none = vec![rustgis_map::adapt::NO_TURN; 18];
        let still = relief_row(Resampling::Nearest, None, &[], Lights { turns: Some(&none), ..Lights::default() }, false);
        assert_eq!(still, one, "no turn: one light");
        // Lit from the west, the slopes rising east face it; turned 45° they are lit at an angle.
        let turned = vec![rustgis_map::adapt::turn_byte(45.0); 18];
        let at_angle = relief_row(Resampling::Nearest, None, &[], Lights { turns: Some(&turned), ..Lights::default() }, false);
        for x in [249, 349, 449] {
            assert!(at_angle[x] < one[x], "{x}: {:?} {:?}", at_angle[x], one[x]);
        }
        assert_eq!(at_angle[49], one[49], "flat ground is lit the same from any azimuth");
        // A grid of another size than the raster's is not read.
        let short = vec![rustgis_map::adapt::turn_byte(45.0); 3];
        assert_eq!(relief_row(Resampling::Nearest, None, &[], Lights { turns: Some(&short), ..Lights::default() }, false), one);
    }

    /// The light cast shadows leave is blended with the hillshade: from a lit cell to a shadowed
    /// one, Bilinear dims gradually where Nearest steps.
    #[test]
    fn bilinear_relief_blends_the_cast_shadows_too() {
        // Cell 2 in full shadow in every row, the others lit.
        let light: Vec<u8> = [255, 255, 0, 255, 255, 255].repeat(3);
        let nearest = relief_row(
            Resampling::Nearest,
            None,
            &[],
            Lights { shadow: Some(&light), sky: None, texture: None, water: None, turns: None, z_pixel_m: None },
            false,
        );
        let bilinear = relief_row(
            Resampling::Bilinear,
            None,
            &[],
            Lights { shadow: Some(&light), sky: None, texture: None, water: None, turns: None, z_pixel_m: None },
            false,
        );
        let (lit, dark) = (nearest[149].unwrap(), nearest[249].unwrap());
        assert!(dark < lit && nearest[198] == Some(lit) && nearest[199] == Some(dark), "{lit} {dark}");
        assert_eq!((bilinear[149], bilinear[249]), (Some(lit), Some(dark)));
        let middle = bilinear[199].unwrap();
        assert!(dark < middle && middle < lit, "{middle} between {dark} and {lit}");
    }

    /// The ambient light the sky leaves is blended too: from a cell that sees the whole sky to one
    /// that sees none of it, Bilinear dims gradually where Nearest steps.
    #[test]
    fn bilinear_relief_blends_the_sky_too() {
        // Cell 2 sees no sky in every row, the others all of it.
        let sky: Vec<u8> = [255, 255, 0, 255, 255, 255].repeat(3);
        let light = Lights { shadow: None, sky: Some(&sky), texture: None, water: None, turns: None, z_pixel_m: None };
        let nearest = relief_row(Resampling::Nearest, None, &[], light, false);
        let bilinear = relief_row(Resampling::Bilinear, None, &[], light, false);
        let (open, hidden) = (nearest[149].unwrap(), nearest[249].unwrap());
        assert!(hidden < open && nearest[198] == Some(open) && nearest[199] == Some(hidden), "{open} {hidden}");
        assert_eq!((bilinear[149], bilinear[249]), (Some(open), Some(hidden)));
        let middle = bilinear[199].unwrap();
        assert!(hidden < middle && middle < open, "{middle} between {hidden} and {open}");
    }

    /// Where a cell is a pixel across or less, Bilinear relief draws each cell's own light, as
    /// before #1880: the blend couldn't be seen, and would work out four lights for each pixel.
    #[test]
    fn bilinear_relief_keeps_the_cells_light_when_a_cell_is_a_pixel_or_less() {
        // 40 x 3 cells of 100 m with uneven heights, seen 24 pixels wide at `res` m a pixel.
        let row = |resampling: Resampling, res: f64| {
            let gt = GeoTransform { origin_x: 0.0, origin_y: 300.0, pixel_width: 100.0, pixel_height: -100.0 };
            let data = (0..120).map(|k| (k * 37 % 11) as f32 * 10.0).collect();
            let r = Raster::new("relief", 40, 3, vec![data], gt, Crs::WebMercator, None, ColorHint::Gray, "Float32").unwrap();
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(270.0, 45.0, 1.0, 0.0, 0.0);
            style.resampling = resampling;
            let view = View {
                width: 24.0,
                height: 1.0,
                pixels_per_point: 1.0,
                camera: Camera { center: Coord::new(2000.0, 150.0), res, bearing: 0.0, pitch: 0.0 },
                sky: false,
            };
            let mut pm = Pixmap::new(24, 1).unwrap();
            draw(&mut pm, &r, &style, None, &view, 1.0, false, Place::Flat(&Flat::Mercator, "mercator"), Lights::default());
            (0..24).map(|x| pm.pixel(x, 0).map(|p| p.red())).collect::<Vec<_>>()
        };
        for res in [100.0, 150.0] {
            assert_eq!(row(Resampling::Bilinear, res), row(Resampling::Nearest, res), "{res} m a pixel");
        }
        // Two pixels to a cell: blended.
        assert_ne!(row(Resampling::Bilinear, 50.0), row(Resampling::Nearest, 50.0));
    }

    /// A grid spanning one whole turn blends its light across the 0°/360° seam as anywhere else:
    /// the cells on either side of it are neighbours, and a pixel just across it is a fraction of
    /// a cell from the last one, not a whole turn.
    #[test]
    fn bilinear_relief_blends_across_a_whole_turns_seam() {
        // 36 x 18 cells of 10 degrees, flat; the cast shadows leave no light on column 0 (0 to
        // 10 degrees east) and all of it on the others.
        let gt = GeoTransform { origin_x: 0.0, origin_y: 90.0, pixel_width: 10.0, pixel_height: -10.0 };
        let r = Raster::new("turn", 36, 18, vec![vec![0.0; 36 * 18]], gt, Crs::LonLat, None, ColorHint::Gray, "Float32").unwrap();
        let light: Vec<u8> = (0..36 * 18).map(|k| if k % 36 == 0 { 0 } else { 255 }).collect();
        // 80 pixels of half a degree across the seam, on row 8's centre (5 degrees north).
        let view = View {
            width: 80.0,
            height: 1.0,
            pixels_per_point: 1.0,
            camera: Camera { center: lonlat_to_merc(Coord::new(0.0, 5.0)), res: 1_113_194.9 / 20.0, bearing: 0.0, pitch: 0.0 },
            sky: false,
        };
        let row = |resampling: Resampling| {
            let mut style = RasterStyle::default_for(&r);
            style.renderer = grey_relief(315.0, 45.0, 1.0, 1.0, 0.0);
            style.resampling = resampling;
            let mut pm = Pixmap::new(80, 1).unwrap();
            draw(
                &mut pm,
                &r,
                &style,
                None,
                &view,
                1.0,
                false,
                Place::Flat(&Flat::Mercator, "mercator"),
                Lights { shadow: Some(&light), sky: None, texture: None, water: None, turns: None, z_pixel_m: None },
            );
            (0..80).map(|x| pm.pixel(x, 0).unwrap().red()).collect::<Vec<_>>()
        };
        let (nearest, bilinear) = (row(Resampling::Nearest), row(Resampling::Bilinear));
        // Column 35's centre (5 degrees west) is on pixel 29.5, column 0's on 49.5; the seam lies
        // between pixels 39 and 40.
        let (lit, dark) = (nearest[29], nearest[50]);
        assert!(dark + 20 < lit && nearest[39] == lit && nearest[40] == dark, "{nearest:?}");
        let across = &bilinear[30..=49];
        assert!(across.windows(2).all(|w| w[0] >= w[1]), "darkens steadily across the seam: {across:?}");
        for x in [39, 40] {
            assert!(dark + 10 < bilinear[x] && bilinear[x] + 10 < lit, "pixel {x} blends: {across:?}");
        }
    }
}
