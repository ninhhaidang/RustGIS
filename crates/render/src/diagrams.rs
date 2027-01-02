//! Diagrams drawn on each feature ([`Layer::diagram`]): a pie or bar chart of several fields'
//! values at the feature's anchor, over the renderer's own symbol, as ArcGIS Pro's Chart
//! symbology and QGIS's Diagrams draw them. Sizes are in points, scaled by `Ctx::ppp` as a
//! marker's are; arcs are cubic Béziers, at most a quarter turn each, as tiny-skia has no arc.

use std::sync::{Mutex, Weak};

use rustgis_data::Geometry;
use rustgis_geom::Coord;
#[cfg(doc)]
use rustgis_map::Layer;
use rustgis_map::{DiagramLabel, DiagramSettings, Rgba};
use tiny_skia::{FillRule, LineJoin, PathBuilder, Stroke, Transform};

use crate::Canvas;
use crate::chart_pixels;

use crate::paint;

/// Cached per-feature diagram anchors for a layer in one map projection and simplification level,
/// invalidated automatically when the layer's table, geometry revision, projection key, CRS,
/// datum grids or thinning tolerance change (#2640).
struct AnchorEntry {
    table: Weak<rustgis_data::Table>,
    globe: bool,
    proj_key: String,
    crs: rustgis_data::raster::Crs,
    geometry_rev: u64,
    grid_gen: u64,
    cache_gen: u64,
    lod_bits: u64,
    /// Sparse map of cached row anchors, bounded to `MAX_ANCHORS_PER_LAYER` so large layers never
    /// allocate a slot per feature.
    anchors: std::collections::HashMap<usize, Option<Coord>>,
}

static ANCHOR_CACHE: Mutex<Vec<AnchorEntry>> = Mutex::new(Vec::new());
const MAX_ANCHOR_CACHES: usize = 8;
const MAX_ANCHORS_PER_LAYER: usize = 16_384;

/// Per-layer handle that checks out a layer's cached anchor map once per frame (avoiding per-row
/// `Mutex` locks, `allocation_key`, and `coord_crs` work) and returns it to [`ANCHOR_CACHE`] on drop.
/// Uses bounded two-generation admission (`fresh` capped at [`MAX_ANCHORS_PER_LAYER`], topped up
/// from the previous frame's anchors on drop when room remains) so scans with more than
/// `MAX_ANCHORS_PER_LAYER` visible rows keep reusing the first `MAX_ANCHORS_PER_LAYER` anchors
/// instead of thrashing, while panning still replaces stale anchors with the newly visible rows.
pub(crate) struct LayerAnchors {
    entry: std::cell::RefCell<Option<AnchorEntry>>,
    fresh: std::cell::RefCell<std::collections::HashMap<usize, Option<Coord>>>,
    len: usize,
}

impl LayerAnchors {
    pub(crate) fn open(
        ds: &rustgis_data::Dataset,
        geometry_rev: u64,
        grid_gen: u64,
        cache_gen: u64,
        globe: bool,
        proj_key: &str,
        lod_bits: u64,
    ) -> Self {
        let table = ds.features.allocation_key();
        let crs = ds.coord_crs();
        let len = ds.features.len();
        let existing = ANCHOR_CACHE.lock().ok().and_then(|mut cache| {
            cache.retain(|e| e.table.strong_count() > 0);
            cache
                .iter()
                .position(|e| {
                    e.table.ptr_eq(&table)
                        && e.globe == globe
                        && e.crs == crs
                        && e.geometry_rev == geometry_rev
                        && e.grid_gen == grid_gen
                        && e.cache_gen == cache_gen
                        && e.lod_bits == lod_bits
                        && e.proj_key == proj_key
                })
                .map(|i| cache.remove(i))
        });
        let entry = existing.unwrap_or_else(|| AnchorEntry {
            table,
            globe,
            proj_key: proj_key.to_string(),
            crs,
            geometry_rev,
            grid_gen,
            cache_gen,
            lod_bits,
            anchors: std::collections::HashMap::new(),
        });
        Self { entry: std::cell::RefCell::new(Some(entry)), fresh: std::cell::RefCell::new(std::collections::HashMap::new()), len }
    }

    pub(crate) fn get_or_compute(&self, row: usize, g: &Geometry) -> Option<Coord> {
        if row >= self.len {
            return anchor(g);
        }
        let mut fresh = self.fresh.borrow_mut();
        if let Some(&cached) = fresh.get(&row) {
            return cached;
        }
        let slot = self.entry.borrow();
        let value = match slot.as_ref().and_then(|entry| entry.anchors.get(&row).copied()) {
            Some(cached) => cached,
            None => anchor(g),
        };
        if fresh.len() < MAX_ANCHORS_PER_LAYER {
            fresh.insert(row, value);
        }
        value
    }
}

impl Drop for LayerAnchors {
    fn drop(&mut self) {
        let Some(mut entry) = self.entry.get_mut().take() else { return };
        let mut fresh = std::mem::take(self.fresh.get_mut());
        if !fresh.is_empty() {
            if fresh.len() < MAX_ANCHORS_PER_LAYER {
                for (row, coord) in entry.anchors {
                    if fresh.len() >= MAX_ANCHORS_PER_LAYER {
                        break;
                    }
                    fresh.entry(row).or_insert(coord);
                }
            }
            entry.anchors = fresh;
        }
        if entry.anchors.is_empty() {
            return;
        }
        if let Ok(mut cache) = ANCHOR_CACHE.lock() {
            cache.retain(|e| {
                e.table.strong_count() > 0
                    && !(e.table.ptr_eq(&entry.table)
                        && e.globe == entry.globe
                        && e.crs == entry.crs
                        && e.geometry_rev == entry.geometry_rev
                        && e.grid_gen == entry.grid_gen
                        && e.cache_gen == entry.cache_gen
                        && e.lod_bits == entry.lod_bits
                        && e.proj_key == entry.proj_key)
            });
            if cache.len() >= MAX_ANCHOR_CACHES {
                cache.remove(0);
            }
            cache.push(entry);
        }
    }
}

/// Draws the diagram `d` for one feature at device pixel (`x`, `y`), whose category values
/// `values` sum to `total` ([`DiagramSettings::values`]): a pie's slices clockwise from its
/// start angle, or bars rising from a baseline, each category's share of the total. With
/// `opacity`, the layer's transparency; `ppp`, pixels per point; `paused`, that the label
/// display is paused, which draws no value labels; `skip`, the bars of a bar chart left out
/// (bit `k` for its `k`th bar).
pub(crate) fn draw(
    pm: &mut Canvas,
    x: f32,
    y: f32,
    d: &DiagramSettings,
    values: &[(f64, Rgba)],
    total: f64,
    opacity: f32,
    ppp: f32,
    paused: bool,
    skip: u16,
) {
    if !(x.is_finite() && y.is_finite()) || values.is_empty() || total <= 0.0 {
        return;
    }
    let size = d.size_for(total) * ppp;
    if size < 0.5 {
        return;
    }
    if let Some(chart) = on_pixels(pm, x, y, d, values, total, size, opacity, ppp, paused, skip) {
        pm.pixel_op(crate::bands::PixelOp::Chart(chart));
        return;
    }
    match d.kind {
        rustgis_map::DiagramKind::Pie => pie(pm, x, y, d, values, total, size, opacity, ppp, paused),
        rustgis_map::DiagramKind::Bar => bars(pm, x, y, d, values, total, size, opacity, ppp, paused, skip),
    }
}

/// The chart [`draw`] draws, to be drawn straight on the pixels ([`crate::chart_pixels`]): one up to
/// [`chart_pixels::MAX_SIZE_PX`] on an antialiased canvas that draws pixels, without value labels,
/// its outline no wider than [`chart_pixels::MAX_WIDTH_PX`] and half of it less than the radius (the
/// height, for bars).
/// `None` for any other, drawn with paths.
fn on_pixels(
    pm: &Canvas,
    x: f32,
    y: f32,
    d: &DiagramSettings,
    values: &[(f64, Rgba)],
    total: f64,
    size: f32,
    opacity: f32,
    ppp: f32,
    paused: bool,
    skip: u16,
) -> Option<chart_pixels::Chart> {
    if size > chart_pixels::MAX_SIZE_PX || pm.is_recording() || !crate::antialiased() || !(paused || d.labels == DiagramLabel::None) {
        return None;
    }
    // The colours as `paint` gives them.
    let faded = |c: Rgba| Rgba::new(c.r(), c.g(), c.b(), (f32::from(c.a()) * opacity).round().clamp(0.0, 255.0) as u8);
    let mut parts = [(0.0, Rgba::new(0, 0, 0, 0)); rustgis_map::diagram::MAX_CATEGORIES];
    let n = u8::try_from(values.len()).ok().filter(|n| usize::from(*n) <= parts.len())?;
    let kind = match d.kind {
        rustgis_map::DiagramKind::Pie => chart_pixels::Kind::Pie { start: d.start_angle },
        rustgis_map::DiagramKind::Bar => chart_pixels::Kind::Bars,
    };
    for (part, (v, colour)) in parts.iter_mut().zip(values) {
        // A slice's sweep in degrees or a bar's height in pixels, as `pie` and `bars` work them out.
        let share = match kind {
            chart_pixels::Kind::Pie { .. } => (v / total * 360.0) as f32,
            chart_pixels::Kind::Bars => (v / total) as f32 * size,
        };
        *part = (share, faded(*colour));
    }
    let outlined = d.stroke.a() != 0 && d.stroke_width > 0.0;
    // An outline past what the pixels draw, or past the chart's middle (its inner edge would cross
    // the centre: the paths draw that, as tiny-skia strokes it).
    let width = (d.stroke_width * ppp).max(0.5);
    if outlined && (width > chart_pixels::MAX_WIDTH_PX || width / 2.0 >= size) {
        return None;
    }
    let back = d.background.filter(|c| c.a() > 0);
    Some(chart_pixels::Chart {
        kind,
        x,
        y,
        size,
        width: if outlined { width } else { 0.0 },
        stroke: faded(d.stroke),
        back: back.map(faded),
        skip,
        n,
        parts,
    })
}

/// Draws a layer's diagrams on `on`, row 0 first, those of rows `0..rows` that `chart_at` gives
/// (the anchor in device pixels and the total, the category values put in the buffer it is
/// handed), as [`draw`] draws each,
/// leaving out a chart that those drawn after it paint over in full.
///
/// At a county's scale a layer's charts lie many deep: half a million pies on a screen's worth of
/// pixels. A first pass, last row first, keeps which pixels the charts drawn later than each one
/// cover with an opaque fill of full coverage ([`Cover`]); a chart all of whose pixels are
/// covered so is left out, since every one of them is painted over without a trace of what was
/// there. What is drawn is the same, byte for byte. A canvas that records (a vector PDF), and
/// charts with value labels, are drawn whole. Cancel is looked at every [`crate::cancel::EVERY`]
/// rows of both passes.
pub(crate) fn draw_all(
    on: &mut Canvas,
    rows: usize,
    d: &DiagramSettings,
    opacity: f32,
    ppp: f32,
    paused: bool,
    chart_at: &impl Fn(usize, &mut Vec<(f64, Rgba)>) -> Option<(f32, f32, f64)>,
) {
    let labelled = !paused && d.labels != DiagramLabel::None;
    // Below full opacity no fill is opaque, so nothing can be covered.
    let opaque = (255.0 * opacity).round() >= 255.0;
    let mut cover = if labelled || on.is_recording() || !opaque { None } else { Cover::new(on) };
    // The rows with a chart to draw, a bit each: those with a chart in view that the charts after
    // it don't paint over (none without the first pass: every row is asked then). And the bar
    // charts painted over in part, row by row (last first while the pass runs), with their bars
    // that are. A bar chart whose entry can't be had is drawn whole, which draws the same.
    let mut drawn: Vec<u64> = Vec::new();
    let mut parts: Vec<(u32, u16)> = Vec::new();
    let mut values = Vec::new();
    let mut passed = false;
    if let Some(cover) = &mut cover
        && drawn.try_reserve_exact(rows.div_ceil(64)).is_ok()
    {
        passed = true;
        drawn.resize(rows.div_ceil(64), 0);
        for row in (0..rows).rev() {
            if row % crate::cancel::EVERY == 0 && crate::cancel::requested() {
                return;
            }
            let Some((x, y, total)) = chart_at(row, &mut values) else { continue };
            let mark = |drawn: &mut Vec<u64>| {
                if let Some(w) = drawn.get_mut(row / 64) {
                    *w |= 1 << (row % 64);
                }
            };
            let Some(chart) = Chart::of(x, y, d, &values, total, opacity, ppp) else {
                mark(&mut drawn);
                continue;
            };
            let (all, part) = cover.covered(&chart, &values, total);
            if !all {
                mark(&mut drawn);
                // (A row past `u32` is drawn whole.)
                if let Ok(key) = u32::try_from(row)
                    && part != 0
                    && parts.try_reserve(1).is_ok()
                {
                    parts.push((key, part));
                }
                cover.add(&chart, d, &values, total, opacity);
            }
        }
    }
    parts.reverse();
    #[cfg(test)]
    BARS_LEFT_OUT.set(parts.iter().map(|p| p.1.count_ones() as usize).sum());
    draw_each(on, rows, d, opacity, ppp, paused, chart_at, passed.then_some(&drawn[..]), &parts);
}

#[cfg(test)]
thread_local! {
    /// Test hook: the bars [`draw_all`] last left out of bar charts it drew in part.
    static BARS_LEFT_OUT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Draws the charts of rows `0..rows`, or with `drawn` only those it marks (a bit a row), each
/// without the bars `parts` (by row, first row first) marks for its row. A word of `drawn` with
/// no row marked is passed over whole: a view showing a few of a layer's charts asks for no other.
fn draw_each(
    on: &mut Canvas,
    rows: usize,
    d: &DiagramSettings,
    opacity: f32,
    ppp: f32,
    paused: bool,
    chart_at: &impl Fn(usize, &mut Vec<(f64, Rgba)>) -> Option<(f32, f32, f64)>,
    drawn: Option<&[u64]>,
    parts: &[(u32, u16)],
) {
    let mut values = Vec::new();
    let mut one = |on: &mut Canvas, row: usize| {
        if let Some((x, y, total)) = chart_at(row, &mut values) {
            let skip = u32::try_from(row)
                .ok()
                .and_then(|key| parts.binary_search_by_key(&key, |p| p.0).ok())
                .and_then(|i| parts.get(i))
                .map_or(0, |p| p.1);
            draw(on, x, y, d, &values, total, opacity, ppp, paused, skip);
        }
    };
    let Some(drawn) = drawn else {
        for row in 0..rows {
            if row % crate::cancel::EVERY == 0 && row > 0 && crate::cancel::requested() {
                return;
            }
            one(on, row);
        }
        return;
    };
    for (i, &word) in drawn.iter().enumerate() {
        if i > 0 && (i * 64) % crate::cancel::EVERY == 0 && crate::cancel::requested() {
            return;
        }
        let mut bits = word;
        while bits != 0 {
            let row = i * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if row < rows {
                one(on, row);
            }
        }
    }
}

/// Where one chart lies on the canvas, in device pixels: its anchor, its size ([`draw`]), and how
/// far its outline and the anti-aliasing of its edges reach past that.
struct Chart {
    x: f32,
    y: f32,
    size: f32,
    /// Past the chart's shape: half its outline, and a pixel of anti-aliasing.
    fringe: f32,
    shape: Shape,
}

impl Chart {
    /// The chart [`draw`] draws, or `None` when it draws nothing.
    fn of(x: f32, y: f32, d: &DiagramSettings, values: &[(f64, Rgba)], total: f64, opacity: f32, ppp: f32) -> Option<Chart> {
        if !(x.is_finite() && y.is_finite()) || values.is_empty() || total <= 0.0 {
            return None;
        }
        let size = d.size_for(total) * ppp;
        if size.is_nan() || size < 0.5 {
            return None;
        }
        let outline = if d.stroke.a() == 0 || d.stroke_width <= 0.0 || opacity <= 0.0 { 0.0 } else { (d.stroke_width * ppp).max(0.5) };
        let shape = match d.kind {
            rustgis_map::DiagramKind::Pie => Shape::Disc,
            // Without a background a bar chart draws its bars alone.
            rustgis_map::DiagramKind::Bar if d.background.is_some_and(|c| c.a() > 0) => Shape::Box(bar_box(x, y, size, values.len())),
            rustgis_map::DiagramKind::Bar => Shape::Bars,
        };
        Some(Chart { x, y, size, fringe: outline / 2.0 + 1.0, shape })
    }
}

/// A bar chart's box at (`x`, `y`), `size` pixels high with `n` bars, as [`bars`] lays it out
/// (its background's, which holds its bars): left, top, right, bottom.
pub(crate) fn bar_box(x: f32, y: f32, size: f32, n: usize) -> [f32; 4] {
    let (_, gap, w) = bar_layout(size, n);
    let (left, baseline) = (x - w / 2.0, y + size / 2.0);
    [left - gap, baseline - size - gap, left + w + gap, baseline + gap]
}

/// A bar chart of `n` bars at `size` (see [`bars`]): each bar's width, the gap between two, and the
/// width of the bars together. The cover ([`Cover`]) reads the chart's bars from it as they are
/// drawn.
pub(crate) fn bar_layout(size: f32, n: usize) -> (f32, f32, f32) {
    let n = n.max(1) as f32;
    let (bar, gap) = (size / n, size / 16.0);
    (bar, gap, bar * n + gap * (n - 1.0))
}

/// The pixels a canvas's diagrams drawn so far cover in full (see [`draw_all`]): a bit a pixel,
/// set where an opaque fill covers the whole pixel, well inside its edges, so that it is painted
/// over without a trace of what was there. Pixels off the canvas count as covered: nothing drawn
/// there shows.
struct Cover {
    /// The canvas's pixels, the pad round a padded one's map included ([`Canvas::padded`]).
    width: usize,
    height: usize,
    /// Where the map's pixel (0, 0) lies on them.
    left: f32,
    top: f32,
    /// `width.div_ceil(64)` words a row.
    words: usize,
    bits: Vec<u64>,
    /// Scratch for [`Cover::add`] and [`Cover::add_disc`], kept from chart to chart.
    spokes: Vec<(f32, f32)>,
    cut: Vec<(f32, f32)>,
}

/// Whether a pie's slices cover its disc, opaque all of them and making the whole turn, with the
/// edges between them put in `spokes` as unit directions (none for one slice: a disc).
fn seams(d: &DiagramSettings, values: &[(f64, Rgba)], total: f64, opaque: impl Fn(Rgba) -> bool, spokes: &mut Vec<(f32, f32)>) -> bool {
    let mut from = d.start_angle;
    let mut slices = 0;
    for (v, colour) in values {
        let sweep = (v / total * 360.0) as f32;
        if sweep <= 0.0 {
            continue;
        }
        if !opaque(*colour) {
            return false;
        }
        slices += 1;
        let a = (from - 90.0).to_radians();
        spokes.push((a.cos(), a.sin()));
        from += sweep;
    }
    // Short of the whole turn, a wedge is left empty.
    if slices == 0 || from - d.start_angle < 360.0 - 1e-3 {
        return false;
    }
    // One slice is a disc, with no edge across it.
    if slices == 1 {
        spokes.clear();
    }
    true
}

/// How far inside a fill's edge a pixel's nearest point must be for the pixel to count as covered:
/// enough for tiny-skia's anti-aliasing (a quarter-pixel grid) and for an arc's Bézier curves
/// (within a thousandth of the radius of a circle at any size drawn) to leave it in full.
const COVER_MARGIN: f32 = 0.75;
/// How far from an edge between two slices of a pie a pixel's centre lies for both their fills
/// to cover it in full: half a pixel's diagonal, and a quarter pixel more for tiny-skia's
/// sub-pixel steps.
const SEAM_CLEAR: f32 = 1.0;
/// How far, as a share of its radius, what a pie's fill covers may lie from its circle: its arc's
/// cubics (a quarter turn each) bulge out by up to 0.027%, and tiny-skia fills each as at most 64
/// chords, falling in by up to 0.008%. Past a radius of a few thousand pixels (a print at a high
/// resolution) that is more than the pixel each side the cover allows.
const ARC_SLACK: f32 = 1e-3;

impl Cover {
    /// For `on`'s pixels; `None` when the bits can't be had.
    fn new(on: &Canvas) -> Option<Cover> {
        let pad = on.pad();
        let (width, height) = (on.pixmap().width() as usize, on.pixmap().height() as usize);
        let words = width.div_ceil(64);
        let n = words.checked_mul(height)?;
        let mut bits = Vec::new();
        bits.try_reserve_exact(n).ok()?;
        bits.resize(n, 0);
        Some(Cover { width, height, left: pad.left as f32, top: pad.top as f32, words, bits, spokes: Vec::new(), cut: Vec::new() })
    }

    /// Whether every pixel `chart` can touch is covered; and, for a bar chart without a
    /// background, which of its bars are (bit `k` for its `k`th bar).
    fn covered(&self, c: &Chart, values: &[(f64, Rgba)], total: f64) -> (bool, u16) {
        let (x, y) = (c.x + self.left, c.y + self.top);
        match c.shape {
            Shape::Disc => {
                // The arc's cubics run a little outside the circle (below 0.03% of the radius).
                let r = c.size * (1.0 + ARC_SLACK) + c.fringe;
                for row in self.rows(y - r, y + r) {
                    // The row's nearest point to the centre, and the run of the disc across it.
                    let row = row as f32;
                    let dy = (row + 0.5 - y).abs() - 0.5;
                    let half = (r * r - dy.max(0.0).powi(2)).max(0.0).sqrt();
                    if !self.all(row, (x - half).floor(), (x + half).ceil()) {
                        return (false, 0);
                    }
                }
                (true, 0)
            }
            Shape::Box([l, t, r, b]) => (self.all_box(l + self.left, t + self.top, r + self.left, b + self.top, c.fringe), 0),
            Shape::Bars => {
                let (bar, gap, w) = bar_layout(c.size, values.len());
                let (mut at, baseline) = (x - w / 2.0, y + c.size / 2.0);
                let (mut all, mut part) = (true, 0u16);
                for (k, (v, _)) in values.iter().enumerate() {
                    let h = (v / total) as f32 * c.size;
                    if h > 0.0 {
                        if self.all_box(at, baseline - h, at + bar, baseline, c.fringe) {
                            if k < 16 {
                                part |= 1 << k;
                            }
                        } else {
                            all = false;
                        }
                    }
                    at += bar + gap;
                }
                (all, part)
            }
        }
    }

    /// Whether every pixel within `fringe` of the box from (`l`, `t`) to (`r`, `b`) is covered.
    fn all_box(&self, l: f32, t: f32, r: f32, b: f32, fringe: f32) -> bool {
        let (l, t, r, b) = (l - fringe, t - fringe, r + fringe, b + fringe);
        self.rows(t, b).all(|row| self.all(row as f32, l.floor(), r.ceil()))
    }

    /// Marks the pixels `chart`'s opaque fills cover in full: its background, or else its slices
    /// or bars when they are all opaque (a pie whose slices fall short of the whole turn covers
    /// nothing so; its slices' edges are left out).
    fn add(&mut self, c: &Chart, d: &DiagramSettings, values: &[(f64, Rgba)], total: f64, opacity: f32) {
        let opaque = |colour: Rgba| (f32::from(colour.a()) * opacity).round() >= 255.0;
        let background = d.background.is_some_and(opaque);
        let (x, y) = (c.x + self.left, c.y + self.top);
        match d.kind {
            rustgis_map::DiagramKind::Pie => {
                // The edges between slices, as unit directions, in a buffer kept from chart to chart.
                let mut spokes = std::mem::take(&mut self.spokes);
                spokes.clear();
                // Without room for them nothing is marked: the charts under it are drawn.
                let room = spokes.try_reserve(values.len()).is_ok();
                if room && (background || seams(d, values, total, opaque, &mut spokes)) {
                    self.add_disc(x, y, c.size, &spokes);
                }
                self.spokes = spokes;
            }
            rustgis_map::DiagramKind::Bar => {
                if background {
                    let [l, t, r, b] = bar_box(c.x, c.y, c.size, values.len());
                    self.add_box(l + self.left, t + self.top, r + self.left, b + self.top);
                    return;
                }
                let (bar, gap, w) = bar_layout(c.size, values.len());
                let (mut at, baseline) = (x - w / 2.0, y + c.size / 2.0);
                for (v, colour) in values {
                    let h = (v / total) as f32 * c.size;
                    if h > 0.0 && opaque(*colour) {
                        self.add_box(at, baseline - h, at + bar, baseline);
                    }
                    at += bar + gap;
                }
            }
        }
    }

    /// Marks the pixels wholly inside the disc at (`x`, `y`) of radius `r` (on the bits' pixels),
    /// by [`COVER_MARGIN`], and farther than [`SEAM_CLEAR`] from each edge between slices: a ray from
    /// its centre along one of `spokes`, where two slices' anti-aliased edges meet.
    fn add_disc(&mut self, x: f32, y: f32, r: f32, spokes: &[(f32, f32)]) {
        // A pixel's corner lies within half a diagonal of its centre. tiny-skia fills the arc's
        // cubics as chords, which fall inside the circle by up to 0.008% of the radius.
        let inner = r * (1.0 - ARC_SLACK) - COVER_MARGIN;
        let clear = SEAM_CLEAR;
        if inner <= 1.0 {
            return;
        }
        let mut cut = std::mem::take(&mut self.cut);
        // Without room for the cuts nothing is marked: the chart under it is drawn.
        if cut.try_reserve(spokes.len()).is_err() {
            self.cut = cut;
            return;
        }
        for row in self.rows(y - inner, y + inner) {
            let row = row as f32;
            let dy = row + 0.5 - y;
            let far = dy.abs() + 0.5;
            if far >= inner {
                continue;
            }
            let half = (inner * inner - far * far).sqrt();
            // Pixel centres from x - half + 0.5 to x + half - 0.5.
            let (from, to) = (x - half + 0.5, x + half - 0.5);
            cut.clear();
            for &(cx, cy) in spokes {
                // A centre (u, dy) from the disc's lies `|u·cy - dy·cx|` from the ray's line, and
                // `u·cx + dy·cy` along it: within `clear` of the ray, it is within `clear` of
                // the line and no more than `clear` behind the centre.
                let (mut lo, mut hi) = if cy.abs() < 1e-6 {
                    if (dy * cx).abs() > clear {
                        continue;
                    }
                    (f32::NEG_INFINITY, f32::INFINITY)
                } else {
                    let (a, b) = ((dy * cx - clear) / cy, (dy * cx + clear) / cy);
                    (a.min(b), a.max(b))
                };
                let behind = -clear - dy * cy;
                if cx > 1e-6 {
                    lo = lo.max(behind / cx);
                } else if cx < -1e-6 {
                    hi = hi.min(behind / cx);
                } else if behind > 0.0 {
                    continue;
                }
                if lo <= hi {
                    cut.push((x + lo, x + hi));
                }
            }
            cut.sort_by(|a, b| a.0.total_cmp(&b.0));
            // The centres in `from..=to` outside every cut.
            let mut start = from;
            for &(a, b) in &cut {
                if a > start {
                    self.set_centres(row, start, a.min(to), true);
                }
                start = start.max(b);
            }
            self.set_centres(row, start, to, false);
        }
        self.cut = cut;
    }

    /// Marks the pixels wholly inside the box from (`l`, `t`) to (`r`, `b`) by [`COVER_MARGIN`].
    fn add_box(&mut self, l: f32, t: f32, r: f32, b: f32) {
        let (t, b) = ((t + COVER_MARGIN).ceil(), (b - COVER_MARGIN).floor());
        let (l, r) = ((l + COVER_MARGIN).ceil(), (r - COVER_MARGIN).floor());
        for row in self.rows(t, b) {
            self.set(row as f32, l, r);
        }
    }

    /// The canvas rows from the one holding `top` to the one holding `bottom`; none off the canvas
    /// (a chart's anchor may lie far past it, where `f32` rows no longer count one by one).
    fn rows(&self, top: f32, bottom: f32) -> std::ops::Range<usize> {
        let h = self.height as f32;
        let (top, bottom) = (top.floor().clamp(0.0, h), (bottom.ceil()).clamp(0.0, h));
        if top.is_nan() || bottom.is_nan() {
            return 0..0;
        }
        top as usize..bottom as usize
    }

    /// Marks the pixels of `row` whose centres lie from `from` to `to` (with `open`, short of `to`).
    fn set_centres(&mut self, row: f32, from: f32, to: f32, open: bool) {
        let first = (from - 0.5).ceil();
        let last = if open { (to - 0.5).ceil() } else { (to - 0.5).floor() + 1.0 };
        self.set(row, first, last);
    }

    /// Marks pixels `from..to` of `row`.
    fn set(&mut self, row: f32, from: f32, to: f32) {
        let Some((row, from, to)) = self.span(row, from, to) else { return };
        let Some(words) = self.bits.get_mut(row * self.words..(row + 1) * self.words) else { return };
        for_words(from, to, |i, mask| {
            if let Some(w) = words.get_mut(i) {
                *w |= mask;
            }
        });
    }

    /// Whether pixels `from..to` of `row` are all covered, those off the canvas counting so.
    fn all(&self, row: f32, from: f32, to: f32) -> bool {
        let Some((row, from, to)) = self.span(row, from, to) else { return true };
        let Some(words) = self.bits.get(row * self.words..(row + 1) * self.words) else { return true };
        let mut all = true;
        for_words(from, to, |i, mask| all &= words.get(i).is_some_and(|w| w & mask == mask));
        all
    }

    /// `row` and the columns `from..to` on the canvas, or `None` when none are.
    fn span(&self, row: f32, from: f32, to: f32) -> Option<(usize, usize, usize)> {
        if row.is_nan() || row < 0.0 || row >= self.height as f32 {
            return None;
        }
        let (from, to) = (from.max(0.0), to.min(self.width as f32));
        if from.is_nan() || to.is_nan() || from >= to {
            return None;
        }
        Some((row as usize, from as usize, to as usize))
    }
}

/// A chart's footprint: a pie's disc, a bar chart's box (its background), or its bars alone.
enum Shape {
    Disc,
    Box([f32; 4]),
    Bars,
}

/// Calls `f` with each word index and bit mask covering bits `from..to`.
fn for_words(from: usize, to: usize, mut f: impl FnMut(usize, u64)) {
    let mut i = from;
    while i < to {
        let word = i / 64;
        let end = ((word + 1) * 64).min(to);
        let (lo, n) = (i % 64, end - i);
        let mask = if n == 64 { u64::MAX } else { ((1u64 << n) - 1) << lo };
        f(word, mask);
        i = end;
    }
}

/// How far from its anchor any feature's diagram reaches, in points (for culling): the largest
/// size its settings draw (a bar chart's half width, its background's margin included, for many
/// bars), half its outline, plus what a value label takes when labels are on. A label is centred 7
/// points past the crust; one beside a pie runs outward from there, about 54 points for a long one
/// (`1,234K (12.3%)` at 7 points), so 60 reaches its last letter.
pub(crate) fn reach(d: &DiagramSettings) -> f32 {
    let size = d.max_size();
    let chart = match d.kind {
        rustgis_map::DiagramKind::Pie => size,
        rustgis_map::DiagramKind::Bar => {
            // `bars`: n bars of size/n with n - 1 gaps of size/16, and a gap of margin each side.
            let n = d.categories.len().max(1) as f32;
            (size / 2.0 * (1.0 + (n - 1.0) / 16.0) + size / 16.0).max(size)
        }
    };
    chart + d.stroke_width / 2.0 + if d.labels.is_none() { 0.0 } else { 60.0 }
}

/// Where a feature's diagram sits: the point itself, a line's middle, or a polygon's interior
/// point ([`interior`]).
pub(crate) fn anchor(g: &Geometry) -> Option<Coord> {
    match g {
        Geometry::Point(c) => Some(*c),
        Geometry::MultiPoint(v) => v.iter().copied().find(|c| c.is_finite()),
        Geometry::Line(parts) => {
            let part = parts.iter().max_by_key(|p| p.len())?;
            let n = part.len();
            if n == 0 {
                return None;
            }
            // An odd count takes the middle vertex; an even one, the middle of the middle edge.
            Some(if n % 2 == 1 {
                part[n / 2]
            } else {
                let (a, b) = (part[n / 2 - 1], part[n / 2]);
                Coord::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)
            })
        }
        Geometry::Polygon(polys) => {
            // The polygon with the largest exterior ring, and the ring that makes it.
            let rings = polys
                .iter()
                .filter_map(|rings| rings.first().map(|ring| (rings, ring)))
                .max_by(|a, b| area(a.1).abs().total_cmp(&area(b.1).abs()))
                .map(|(rings, _)| rings)?;
            interior(rings)
        }
    }
}

/// A point inside a polygon, given its rings (the exterior first, then any holes): the centroid
/// of the exterior when that lies inside, else the middle of the widest run of the polygon across
/// the centroid's height. The runs are found by an even-odd scan, so a hole splits them.
fn interior(rings: &[Vec<Coord>]) -> Option<Coord> {
    let c = centroid(rings.first()?)?;
    let mut xs: Vec<f64> = Vec::new();
    for ring in rings {
        let n = ring.len();
        for i in 0..n {
            let (p, q) = (ring[i], ring[(i + 1) % n]);
            if (p.y <= c.y) != (q.y <= c.y) {
                xs.push(p.x + (c.y - p.y) * (q.x - p.x) / (q.y - p.y));
            }
        }
    }
    xs.sort_by(f64::total_cmp);
    let runs: Vec<(f64, f64)> = xs.as_chunks::<2>().0.iter().map(|&[a, b]| (a, b)).collect();
    if runs.iter().any(|(a, b)| *a <= c.x && c.x <= *b) {
        return Some(c);
    }
    runs.into_iter().max_by(|a, b| (a.1 - a.0).total_cmp(&(b.1 - b.0))).map(|(a, b)| Coord::new((a + b) / 2.0, c.y)).or(Some(c))
}

/// A pie at (`x`, `y`) of radius `size` pixels: its background disc, then a slice per category,
/// each clockwise from `start_angle` (degrees from north) by its share of `total`, each outlined.
fn pie(
    pm: &mut Canvas,
    x: f32,
    y: f32,
    d: &DiagramSettings,
    values: &[(f64, Rgba)],
    total: f64,
    size: f32,
    opacity: f32,
    ppp: f32,
    paused: bool,
) {
    if let Some(bg) = d.background.filter(|c| c.a() > 0)
        && let Some(p) = disc(x, y, size)
    {
        pm.fill_path(&p, &paint(bg, opacity), FillRule::Winding, Transform::identity(), None);
    }
    let mut from = d.start_angle;
    for (v, colour) in values {
        let sweep = (v / total * 360.0) as f32;
        if sweep <= 0.0 {
            continue;
        }
        let to = from + sweep;
        // A slice taking the whole turn is a disc: a full-turn wedge would stroke a spoke.
        let slice = if sweep >= 360.0 { disc(x, y, size) } else { wedge(x, y, size, from, to) };
        if let Some(p) = slice {
            if colour.a() > 0 {
                pm.fill_path(&p, &paint(*colour, opacity), FillRule::Winding, Transform::identity(), None);
            }
            stroke(pm, &p, d.stroke, d.stroke_width, opacity, ppp);
        }
        // The label sits on the slice's mid-angle, just outside the crust: its near edge is there,
        // so a label beside the pie (at 3 or 9 o'clock) runs away from it rather than onto it.
        if !paused && d.labels != DiagramLabel::None {
            let mid = (from + to) / 2.0 * std::f32::consts::PI / 180.0;
            let (dx, dy) = (mid.sin(), -mid.cos());
            let (lx, ly) = (x + dx * (size + 7.0 * ppp), y + dy * (size + 7.0 * ppp));
            let align = if dx > 0.5 {
                crate::text::Align::Left
            } else if dx < -0.5 {
                crate::text::Align::Right
            } else {
                crate::text::Align::Center
            };
            label_at(pm, lx, ly, d.labels, *v, total, ppp, align);
        }
        from = to;
    }
}

/// Bars at (`x`, `y`), `size` pixels high (a category's full share): a bar per category rising
/// from a baseline under the anchor, the chart as wide as a bar each plus a gap, outlined as one.
fn bars(
    pm: &mut Canvas,
    x: f32,
    y: f32,
    d: &DiagramSettings,
    values: &[(f64, Rgba)],
    total: f64,
    size: f32,
    opacity: f32,
    ppp: f32,
    paused: bool,
    skip: u16,
) {
    let (bar, gap, w) = bar_layout(size, values.len());
    let (left, baseline) = (x - w / 2.0, y + size / 2.0);
    if let Some(bg) = d.background.filter(|c| c.a() > 0) {
        let mut pb = PathBuilder::new();
        rect(&mut pb, left - gap, baseline - size - gap, w + 2.0 * gap, size + 2.0 * gap);
        if let Some(p) = pb.finish() {
            pm.fill_path(&p, &paint(bg, opacity), FillRule::Winding, Transform::identity(), None);
            stroke(pm, &p, d.stroke, d.stroke_width, opacity, ppp);
        }
    }
    let mut at = left;
    for (k, (v, colour)) in values.iter().enumerate() {
        let h = (v / total) as f32 * size;
        if h > 0.0 && !skipped(skip, k) {
            let mut pb = PathBuilder::new();
            rect(&mut pb, at, baseline - h, bar, h);
            if let Some(p) = pb.finish() {
                if colour.a() > 0 {
                    pm.fill_path(&p, &paint(*colour, opacity), FillRule::Winding, Transform::identity(), None);
                }
                stroke(pm, &p, d.stroke, d.stroke_width, opacity, ppp);
            }
        }
        // The label sits above the bar's top, on the bar's centre line.
        if !paused && d.labels != DiagramLabel::None {
            label_at(pm, at + bar / 2.0, baseline - h - 4.0 * ppp, d.labels, *v, total, ppp, crate::text::Align::Center);
        }
        at += bar + gap;
    }
}

/// Whether `skip` marks part `k` (bit `k`; none past the sixteenth).
fn skipped(skip: u16, k: usize) -> bool {
    k < 16 && skip & (1 << k) != 0
}

/// Says a category's value, its percent of the total, or both, at (`x`, `y`) aligned as `align`
/// says, in a small haloed dark text (7 pt, as the map's finest labels are).
fn label_at(pm: &mut Canvas, x: f32, y: f32, mode: DiagramLabel, v: f64, total: f64, ppp: f32, align: crate::text::Align) {
    if !(x.is_finite() && y.is_finite()) {
        return;
    }
    let dark = Rgba::rgb(0x22, 0x22, 0x22);
    let text = match mode {
        DiagramLabel::None => return,
        DiagramLabel::Value => rustgis_map::symbology::fmt_num(v),
        DiagramLabel::Percent => percent(v, total),
        DiagramLabel::Both => format!("{} ({})", rustgis_map::symbology::fmt_num(v), percent(v, total)),
    };
    crate::text::text_at(pm, &text, x, y, 7.0 * 1.33 * ppp, dark, false, align, true);
}

/// A share of `total` in percent: a whole number, or one decimal below ten percent.
fn percent(v: f64, total: f64) -> String {
    let p = v / total * 100.0;
    if p >= 10.0 { format!("{p:.0}%") } else { format!("{p:.1}%") }
}

/// Outlines `p` in `colour`, `width` points wide (at least half a pixel), when it shows.
fn stroke(pm: &mut Canvas, p: &tiny_skia::Path, colour: Rgba, width: f32, opacity: f32, ppp: f32) {
    if colour.a() == 0 || width <= 0.0 {
        return;
    }
    let st = Stroke { width: (width * ppp).max(0.5), line_join: LineJoin::Round, ..Stroke::default() };
    pm.stroke_path(p, &paint(colour, opacity), &st, Transform::identity(), None);
}

/// A full disc at (`x`, `y`) of radius `r`.
fn disc(x: f32, y: f32, r: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    let start = (x + r, y);
    pb.move_to(start.0, start.1);
    arc(&mut pb, x, y, r, 0.0, std::f32::consts::TAU);
    pb.close();
    pb.finish()
}

/// A pie slice at (`x`, `y`) of radius `r`, from `from` to `to` degrees clockwise from north.
fn wedge(x: f32, y: f32, r: f32, from: f32, to: f32) -> Option<tiny_skia::Path> {
    let mut pb = PathBuilder::new();
    pb.move_to(x, y);
    // Screen space runs y down, so clockwise from north runs angle `-90°` onwards.
    arc(&mut pb, x, y, r, (from - 90.0).to_radians(), (to - 90.0).to_radians());
    pb.close();
    pb.finish()
}

/// A rectangle, as a path (tiny-skia's `PathBuilder` builds one only from a `Rect`).
fn rect(pb: &mut PathBuilder, x: f32, y: f32, w: f32, h: f32) {
    pb.move_to(x, y);
    pb.line_to(x + w, y);
    pb.line_to(x + w, y + h);
    pb.line_to(x, y + h);
    pb.close();
}

/// Appends the arc of the circle at (`cx`, `cy`) of `r` from angle `a0` to `a1` in radians
/// (screen space, y down), starting with a line to the arc's start, as cubic Béziers a quarter
/// turn at most: past that the control points overshoot too far to pass as a circle.
fn arc(pb: &mut PathBuilder, cx: f32, cy: f32, r: f32, a0: f32, a1: f32) {
    let at = |a: f32| (cx + r * a.cos(), cy + r * a.sin());
    let (mut x, mut y) = at(a0);
    pb.line_to(x, y);
    let turns = (((a1 - a0).abs() / std::f32::consts::FRAC_PI_2).ceil() as usize).max(1);
    let step = (a1 - a0) / turns as f32;
    let mut a = a0;
    for _ in 0..turns {
        // The control points sit k along the tangents at each end of the segment.
        let k = 4.0 / 3.0 * (step / 4.0).tan();
        let (c0x, c0y) = (x - k * r * a.sin(), y + k * r * a.cos());
        let b = a + step;
        let (x1, y1) = at(b);
        let (c1x, c1y) = (x1 + k * r * b.sin(), y1 - k * r * b.cos());
        pb.cubic_to(c0x, c0y, c1x, c1y, x1, y1);
        x = x1;
        y = y1;
        a = b;
    }
}

/// A ring's signed area (the shoelace formula).
fn area(ring: &[Coord]) -> f64 {
    let n = ring.len();
    if n < 3 {
        return 0.0;
    }
    let mut a = 0.0;
    for i in 0..n {
        let (p, q) = (ring[i], ring[(i + 1) % n]);
        a += p.x * q.y - q.x * p.y;
    }
    a / 2.0
}

/// A ring's centroid (its area-weighted centre; the vertices' average when it has none).
fn centroid(ring: &[Coord]) -> Option<Coord> {
    let n = ring.len();
    if n == 0 {
        return None;
    }
    if n < 3 {
        return ring.first().copied();
    }
    let a = area(ring);
    if a.abs() < 1e-12 {
        let (mut x, mut y) = (0.0, 0.0);
        for c in ring {
            x += c.x;
            y += c.y;
        }
        return Some(Coord::new(x / n as f64, y / n as f64));
    }
    let (mut cx, mut cy) = (0.0, 0.0);
    for i in 0..n {
        let (p, q) = (ring[i], ring[(i + 1) % n]);
        let cross = p.x * q.y - q.x * p.y;
        cx += (p.x + q.x) * cross;
        cy += (p.y + q.y) * cross;
    }
    Some(Coord::new(cx / (6.0 * a), cy / (6.0 * a)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_map::{DiagramCategory, DiagramKind, DiagramSize, diagram::CATEGORY_COLORS};

    fn settings(kind: DiagramKind) -> DiagramSettings {
        DiagramSettings {
            kind,
            categories: vec![
                DiagramCategory { field: "male".into(), colour: CATEGORY_COLORS[0] },
                DiagramCategory { field: "female".into(), colour: CATEGORY_COLORS[1] },
            ],
            size: DiagramSize::Fixed(20.0),
            start_angle: 0.0,
            background: None,
            stroke: DiagramSettings::default_stroke(),
            stroke_width: DiagramSettings::default_stroke_width(),
            labels: DiagramLabel::None,
        }
    }

    fn painted(pm: &Canvas, x: u32, y: u32) -> bool {
        pm.pixmap().pixel(x, y).is_some_and(|p| p.alpha() > 0)
    }

    #[test]
    fn a_pie_paints_its_centre_and_leaves_the_corners() {
        let mut pm = Canvas::new(64, 64).unwrap();
        let d = settings(DiagramKind::Pie);
        draw(&mut pm, 32.0, 32.0, &d, &[(52_000.0, CATEGORY_COLORS[0]), (48_000.0, CATEGORY_COLORS[1])], 100_000.0, 1.0, 1.0, false, 0);
        assert!(painted(&pm, 32, 32));
        assert!(!painted(&pm, 0, 0));
    }

    #[test]
    fn a_bar_rises_from_the_anchor_baseline() {
        let mut pm = Canvas::new(64, 64).unwrap();
        let d = settings(DiagramKind::Bar);
        // The baseline sits half a size below the anchor; the first bar covers x 21..31 of it.
        draw(&mut pm, 32.0, 32.0, &d, &[(52_000.0, CATEGORY_COLORS[0]), (48_000.0, CATEGORY_COLORS[1])], 100_000.0, 1.0, 1.0, false, 0);
        assert!(painted(&pm, 28, 40));
        assert!(!painted(&pm, 28, 20));
        assert!(!painted(&pm, 0, 0));
    }

    #[test]
    fn nothing_is_drawn_without_a_positive_total() {
        let mut pm = Canvas::new(64, 64).unwrap();
        let d = settings(DiagramKind::Pie);
        draw(&mut pm, 32.0, 32.0, &d, &[(0.0, CATEGORY_COLORS[0])], 0.0, 1.0, 1.0, false, 0);
        assert!(pm.pixmap().pixels().iter().all(|p| p.alpha() == 0));
    }

    #[test]
    fn a_percent_label_draws_just_outside_the_pie() {
        let mut pm = Canvas::new(96, 96).unwrap();
        let d = DiagramSettings { labels: DiagramLabel::Percent, ..settings(DiagramKind::Pie) };
        draw(&mut pm, 48.0, 48.0, &d, &[(52_000.0, CATEGORY_COLORS[0]), (48_000.0, CATEGORY_COLORS[1])], 100_000.0, 1.0, 1.0, false, 0);
        // The pie reaches 20 px; each label sits just past its crust, so pixels outside that
        // radius are painted where without labels nothing is.
        let outside = pm.pixmap().pixels().iter().enumerate().filter(|(_, p)| p.alpha() > 0).any(|(i, _)| {
            let (dx, dy) = ((i % 96) as f32 - 47.5, (i / 96) as f32 - 47.5);
            (dx * dx + dy * dy) > 21.0 * 21.0
        });
        assert!(outside, "a label should draw just past the crust");
    }

    #[test]
    fn a_label_beside_the_pie_clears_its_side() {
        // The slices' mid-angles sit at 3 and 9 o'clock: their labels start past the right side and
        // end before the left, so the band 1 to 4 points past the crust, level with the centre,
        // is clear of text.
        let mut pm = Canvas::new(96, 96).unwrap();
        let d = DiagramSettings { labels: DiagramLabel::Percent, ..settings(DiagramKind::Pie) };
        draw(&mut pm, 48.0, 48.0, &d, &[(52_000.0, CATEGORY_COLORS[0]), (48_000.0, CATEGORY_COLORS[1])], 100_000.0, 1.0, 1.0, false, 0);
        let on_the_band = pm.pixmap().pixels().iter().enumerate().filter(|(_, p)| p.alpha() > 0).any(|(i, _)| {
            let (dx, dy) = ((i % 96) as f32 + 0.5 - 48.0, (i / 96) as f32 + 0.5 - 48.0);
            dy.abs() < 4.0 && (21.0..24.0).contains(&dx.abs())
        });
        assert!(!on_the_band, "a label beside the pie runs away from its crust, not onto it");
    }

    #[test]
    fn a_paused_label_display_draws_no_value_labels() {
        let values = [(52_000.0, CATEGORY_COLORS[0]), (48_000.0, CATEGORY_COLORS[1])];
        let labelled = DiagramSettings { labels: DiagramLabel::Percent, ..settings(DiagramKind::Pie) };
        let mut paused = Canvas::new(96, 96).unwrap();
        draw(&mut paused, 48.0, 48.0, &labelled, &values, 100_000.0, 1.0, 1.0, true, 0);
        let mut bare = Canvas::new(96, 96).unwrap();
        draw(&mut bare, 48.0, 48.0, &settings(DiagramKind::Pie), &values, 100_000.0, 1.0, 1.0, false, 0);
        assert!(paused.pixmap().data() == bare.pixmap().data(), "the chart draws as it would with no labels");
    }

    #[test]
    fn a_pie_of_one_slice_is_a_disc_with_no_spoke() {
        // A clear slice shows only its outline: a full-turn wedge would stroke a spoke from the
        // centre north to the crust, through (32, 22).
        let mut pm = Canvas::new(64, 64).unwrap();
        let d = settings(DiagramKind::Pie);
        draw(&mut pm, 32.0, 32.0, &d, &[(10.0, rustgis_map::Rgba::new(0, 0, 0, 0))], 10.0, 1.0, 1.0, false, 0);
        assert!(painted(&pm, 32, 12) || painted(&pm, 32, 13), "the crust is outlined");
        assert!(!painted(&pm, 32, 22), "no spoke runs from the centre");
    }

    /// Charts many deep at random places and sizes, with the values `values` gives row `i`.
    fn crowd(
        w: f32,
        h: f32,
        values: impl Fn(usize) -> Vec<(f64, Rgba)>,
    ) -> impl Fn(usize, &mut Vec<(f64, Rgba)>) -> Option<(f32, f32, f64)> {
        // A fixed sequence: the same charts every run.
        let at = move |i: usize, k: u64| ((i as u64 * 2_654_435_761 + k * 40_503) % 10_007) as f32 / 10_007.0;
        move |i, out| {
            *out = values(i);
            let total = out.iter().map(|(x, _)| *x).sum::<f64>();
            Some((at(i, 1) * w + at(i, 5) * 0.37, at(i, 2) * h + at(i, 6) * 0.53, total))
        }
    }

    /// The charts `chart_at` gives drawn with and without leaving out those painted over, on a
    /// canvas `w` × `h` (banded when large enough), as pixels.
    fn both_ways(
        w: u32,
        h: u32,
        d: &DiagramSettings,
        opacity: f32,
        rows: usize,
        chart_at: &impl Fn(usize, &mut Vec<(f64, Rgba)>) -> Option<(f32, f32, f64)>,
    ) -> (Vec<u8>, Vec<u8>, usize, usize) {
        let mut culled = Canvas::new(w, h).unwrap();
        culled.fill_rect(
            tiny_skia::Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap(),
            &paint(Rgba::rgb(200, 220, 240), 1.0),
            Transform::identity(),
            None,
        );
        let mut whole = Canvas::new(w, h).unwrap();
        whole.fill_rect(
            tiny_skia::Rect::from_xywh(0.0, 0.0, w as f32, h as f32).unwrap(),
            &paint(Rgba::rgb(200, 220, 240), 1.0),
            Transform::identity(),
            None,
        );
        culled.begin_bands();
        BARS_LEFT_OUT.set(0);
        // Each call, and the row first asked for: the last row when a first pass runs.
        let (asked, first) = (std::cell::Cell::new(0), std::cell::Cell::new(None));
        draw_all(&mut culled, rows, d, opacity, 1.25, false, &|i, out: &mut Vec<_>| {
            asked.set(asked.get() + 1);
            first.set(first.get().or(Some(i)));
            chart_at(i, out)
        });
        culled.end_bands();
        whole.begin_bands();
        draw_each(&mut whole, rows, d, opacity, 1.25, false, chart_at, None, &[]);
        whole.end_bands();
        // The charts left out: those the drawing pass didn't ask for after the first pass asked for
        // every row (each row has a chart here). And the bars left out of charts drawn in part.
        let passed = rows > 1 && first.get() == Some(rows - 1);
        let charts = if passed { 2 * rows - asked.get() } else { 0 };
        (culled.pixmap().data().to_vec(), whole.pixmap().data().to_vec(), charts, BARS_LEFT_OUT.get())
    }

    #[test]
    fn charts_painted_over_are_left_out_without_a_trace() {
        let colours = [CATEGORY_COLORS[0], CATEGORY_COLORS[1], CATEGORY_COLORS[2], CATEGORY_COLORS[3]];
        // Two to four slices of uneven shares, one of them now and then alone, at any start angle.
        let values = move |i: usize| -> Vec<(f64, Rgba)> {
            let n = 1 + i % 4;
            (0..n).map(|k| (if i.is_multiple_of(7) && k > 0 { 0.0 } else { 1.0 + ((i * 31 + k * 17) % 97) as f64 }, colours[k])).collect()
        };
        for (w, h) in [(1024, 1024), (300, 200)] {
            let rows = (w * h / 40) as usize;
            let chart_at = crowd(w as f32, h as f32, values);
            for kind in [DiagramKind::Pie, DiagramKind::Bar] {
                for (background, start_angle) in [(None, 0.0), (Some(Rgba::rgb(255, 255, 255)), 37.5), (None, 211.0)] {
                    let d = DiagramSettings {
                        size: DiagramSize::Scaled { min_size: 3.0, max_size: 14.0, min: 1.0, max: 300.0 },
                        start_angle,
                        background,
                        ..settings(kind)
                    };
                    let (culled, whole, charts, bars) = both_ways(w, h, &d, 1.0, rows, &chart_at);
                    assert!(culled == whole, "{kind:?} on {w}×{h} with {background:?} drew differently");
                    // Without a background, a bar chart's bars are mostly left out one by one.
                    let (least_charts, least_bars) =
                        if kind == DiagramKind::Bar && background.is_none() { (0, rows / 8) } else { (rows / 8, 0) };
                    assert!(charts > least_charts, "{kind:?} on {w}×{h} with {background:?}: only {charts} charts of {rows} were left out");
                    assert!(bars >= least_bars, "{kind:?} on {w}×{h}: only {bars} bars were left out of charts drawn in part");
                }
            }
        }
    }

    #[test]
    fn a_chart_anchored_far_off_the_canvas_is_passed_over() {
        // Past 2^24 an f32 row plus one is the same row: the first pass must not count rows there.
        // A part of a feature in view, its anchor far off, then a pie over the canvas.
        let far = |i: usize, out: &mut Vec<(f64, Rgba)>| -> Option<(f32, f32, f64)> {
            *out = vec![(2.0, CATEGORY_COLORS[0]), (3.0, CATEGORY_COLORS[1])];
            Some(if i == 0 { (10.0, 33_554_432.0, 5.0) } else { (40.0, -33_554_432.0 * i as f32, 5.0) })
        };
        let near = |i: usize, out: &mut Vec<(f64, Rgba)>| {
            if i == 3 {
                *out = vec![(2.0, CATEGORY_COLORS[0])];
                Some((50.0, 50.0, 2.0))
            } else {
                far(i, out)
            }
        };
        // At an ordinary size, and at the largest a chart can be.
        for size in [20.0, rustgis_map::diagram::MAX_SIZE] {
            for kind in [DiagramKind::Pie, DiagramKind::Bar] {
                let d = DiagramSettings { size: DiagramSize::Fixed(size), ..settings(kind) };
                let (culled, whole, ..) = both_ways(100, 100, &d, 1.0, 4, &near);
                assert!(culled == whole, "{kind:?} of size {size} drew differently");
            }
        }
    }

    #[test]
    fn a_pie_thousands_of_pixels_across_leaves_out_only_what_it_covers() {
        // A print's pie of radius 5,000 px whose edge crosses the canvas, over small pies along
        // that edge, inside it and out: its arc's cubics stray past what a fixed margin allows.
        let rows = 600;
        let big = |i: usize, out: &mut Vec<(f64, Rgba)>| {
            let total = if i == rows - 1 { 1_000.0 } else { 1.0 };
            *out = vec![(total * 0.4, CATEGORY_COLORS[0]), (total * 0.6, CATEGORY_COLORS[1])];
            if i == rows - 1 {
                // 4,000 × 1.25 px: its edge at x = 150 on the middle row.
                return Some((-4_850.0, 150.0, total));
            }
            // From 15 px inside the edge to 4 px past it.
            let (along, across) = ((i % 30) as f32 * 10.0, (i / 30) as f32 - 15.0);
            Some((150.0 + across - (along - 150.0).powi(2) / 10_000.0, along, total))
        };
        let d = DiagramSettings {
            size: DiagramSize::Scaled { min_size: 3.0, max_size: 4_000.0, min: 1.0, max: 1_000.0 },
            ..settings(DiagramKind::Pie)
        };
        let (culled, whole, charts, _) = both_ways(300, 300, &d, 1.0, rows, &big);
        assert!(culled == whole, "drew differently");
        assert!(charts > 0, "none of the small pies inside the big one was left out");
    }

    #[test]
    fn charts_under_the_last_are_all_left_out() {
        // Two small pies, and a large one over both (away from its centre, where its slices'
        // edges meet): the two under it are left out.
        let same = |i: usize, out: &mut Vec<(f64, Rgba)>| {
            let total = if i == 2 { 100.0 } else { 2.0 };
            *out = vec![(total * 0.4, CATEGORY_COLORS[0]), (total * 0.6, CATEGORY_COLORS[1])];
            Some(if i == 2 { (50.0, 50.0, total) } else { (25.0 + i as f32, 50.0, total) })
        };
        let d = DiagramSettings {
            size: DiagramSize::Scaled { min_size: 5.0, max_size: 40.0, min: 1.0, max: 100.0 },
            ..settings(DiagramKind::Pie)
        };
        let (culled, whole, charts, bars) = both_ways(100, 100, &d, 1.0, 3, &same);
        assert!(culled == whole, "drew differently");
        assert_eq!((charts, bars), (2, 0));
    }

    #[test]
    fn a_sparse_layer_asks_again_only_for_its_charts() {
        // A view showing 50 of a layer's 100,000 rows: the drawing pass asks for those 50 alone.
        let rows = 100_000;
        let crowd = crowd(300.0, 200.0, |_| vec![(2.0, CATEGORY_COLORS[0]), (3.0, CATEGORY_COLORS[1])]);
        let asked = std::cell::Cell::new(0);
        let sparse = |i: usize, out: &mut Vec<(f64, Rgba)>| {
            asked.set(asked.get() + 1);
            if i % 2000 == 7 { crowd(i, out) } else { None }
        };
        let mut on = Canvas::new(300, 200).unwrap();
        draw_all(&mut on, rows, &settings(DiagramKind::Pie), 1.0, 1.25, false, &sparse);
        assert_eq!(asked.get(), rows + 50, "rows asked for");
    }

    #[test]
    fn see_through_charts_and_labels_hide_none() {
        let chart_at = crowd(300.0, 200.0, |_| vec![(2.0, CATEGORY_COLORS[0]), (3.0, CATEGORY_COLORS[1])]);
        // A layer's transparency, a clear slice, and labels: every chart is drawn.
        let d = settings(DiagramKind::Pie);
        let (culled, whole, hidden, _) = both_ways(300, 200, &d, 0.5, 4000, &chart_at);
        assert!(culled == whole && hidden == 0, "{hidden} see-through charts were left out");
        let clear_slice = crowd(300.0, 200.0, |_| vec![(2.0, CATEGORY_COLORS[0]), (3.0, Rgba::new(0, 0, 0, 0))]);
        let (culled, whole, hidden, _) = both_ways(300, 200, &d, 1.0, 4000, &clear_slice);
        assert!(culled == whole && hidden == 0, "{hidden} charts with a clear slice were left out");
        let labelled = DiagramSettings { labels: DiagramLabel::Percent, ..settings(DiagramKind::Pie) };
        let (culled, whole, hidden, _) = both_ways(300, 200, &labelled, 1.0, 4000, &chart_at);
        assert!(culled == whole && hidden == 0, "{hidden} labelled charts were left out");
    }

    #[test]
    fn reach_covers_a_wide_bar_chart_with_its_background() {
        let categories = (0..16).map(|i| DiagramCategory { field: format!("f{i}"), colour: CATEGORY_COLORS[0] }).collect();
        let d = DiagramSettings { categories, background: Some(rustgis_map::Rgba::new(255, 255, 255, 255)), ..settings(DiagramKind::Bar) };
        // `bars` at size 20: 16 bars of 1.25 and 15 gaps of 1.25, so 38.75 wide, and a 1.25 margin
        // each side: the box's edge is 20.625 from the anchor, past the size.
        assert!(reach(&d) >= 20.625 + d.stroke_width / 2.0, "reach {} misses the box's edge", reach(&d));
        assert!(reach(&settings(DiagramKind::Pie)) >= 20.0 + DiagramSettings::default_stroke_width() / 2.0);
    }

    #[test]
    fn a_multipoint_anchors_at_its_first_finite_point() {
        let m = Geometry::MultiPoint(vec![Coord::new(f64::NAN, 0.0), Coord::new(3.0, 4.0)]);
        assert!(anchor(&m).is_some_and(|c| c.x == 3.0 && c.y == 4.0), "a point that projected to nothing is passed over");
        assert!(anchor(&Geometry::MultiPoint(vec![Coord::new(f64::NAN, f64::NAN)])).is_none());
    }

    #[test]
    fn a_polygon_anchors_at_its_centroid() {
        let square = Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, 0.0),
            Coord::new(1.0, 0.0),
            Coord::new(1.0, 1.0),
            Coord::new(0.0, 1.0),
            Coord::new(0.0, 0.0),
        ]]]);
        assert!(anchor(&square).is_some_and(|c| (c.x - 0.5).abs() < 1e-9 && (c.y - 0.5).abs() < 1e-9));
        assert!(anchor(&Geometry::Point(Coord::new(3.0, 4.0))).is_some_and(|c| (c.x - 3.0).abs() < 1e-9));
        assert!(
            anchor(&Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(2.0, 0.0), Coord::new(4.0, 0.0)]]))
                .is_some_and(|c| (c.x - 2.0).abs() < 1e-9)
        );
    }

    #[test]
    fn a_concave_polygon_anchors_inside_itself() {
        // A U: its centroid (1.5, 1.36) lies in the gap between the arms, outside the shape.
        let u = Geometry::Polygon(vec![vec![vec![
            Coord::new(0.0, 0.0),
            Coord::new(3.0, 0.0),
            Coord::new(3.0, 3.0),
            Coord::new(2.0, 3.0),
            Coord::new(2.0, 1.0),
            Coord::new(1.0, 1.0),
            Coord::new(1.0, 3.0),
            Coord::new(0.0, 3.0),
            Coord::new(0.0, 0.0),
        ]]]);
        assert!(anchor(&u).is_some_and(|c| c.y > 1.0 && (c.x < 1.0 || c.x > 2.0)), "the point sits in one of the arms, not the gap");
    }

    #[test]
    fn cached_diagram_anchor_matches_and_invalidates_on_edit() {
        let mut ds = rustgis_data::Dataset::new("polys", rustgis_data::GeometryType::Polygon, vec![]);
        let sq = |x0: f64| {
            Geometry::Polygon(vec![vec![vec![
                Coord::new(x0, 0.0),
                Coord::new(x0 + 2.0, 0.0),
                Coord::new(x0 + 2.0, 2.0),
                Coord::new(x0, 2.0),
                Coord::new(x0, 0.0),
            ]]])
        };
        ds.push(Some(sq(0.0)), vec![]);
        let g0 = ds.features.geometry(0).unwrap().into_owned();
        let a1 = LayerAnchors::open(&ds, 1, 0, 0, false, "merc", 0).get_or_compute(0, &g0).unwrap();
        let a2 = LayerAnchors::open(&ds, 1, 0, 0, false, "merc", 0).get_or_compute(0, &g0).unwrap();
        assert_eq!(a1, a2);
        assert!((a1.x - 1.0).abs() < 1e-9 && (a1.y - 1.0).abs() < 1e-9);
        // Changing thinning tolerance (LOD) invalidates the cache entry.
        let a_lod = LayerAnchors::open(&ds, 1, 0, 0, false, "merc", 4.0_f64.to_bits()).get_or_compute(0, &sq(2.0)).unwrap();
        assert!((a_lod.x - 3.0).abs() < 1e-9 && (a_lod.y - 1.0).abs() < 1e-9);
        // Bumping cache_gen (e.g. Layer::clear_cache) invalidates the cache entry.
        let a_clear = LayerAnchors::open(&ds, 1, 0, 1, false, "merc", 0).get_or_compute(0, &sq(6.0)).unwrap();
        assert!((a_clear.x - 7.0).abs() < 1e-9 && (a_clear.y - 1.0).abs() < 1e-9);
        // Bumping geometry_rev invalidates even before table allocation changes.
        let a_rev = LayerAnchors::open(&ds, 2, 0, 0, false, "merc", 0).get_or_compute(0, &sq(4.0)).unwrap();
        assert!((a_rev.x - 5.0).abs() < 1e-9 && (a_rev.y - 1.0).abs() < 1e-9);
        // Editing the table replaces its allocation key, so the next lookup computes the new anchor.
        ds.features.edit_rows(|rows| rows[0].geometry = Some(sq(10.0)));
        let g1 = ds.features.geometry(0).unwrap().into_owned();
        let a3 = LayerAnchors::open(&ds, 2, 0, 0, false, "merc", 0).get_or_compute(0, &g1).unwrap();
        assert!((a3.x - 11.0).abs() < 1e-9 && (a3.y - 1.0).abs() < 1e-9);
    }

    const GROUND: [u8; 4] = [0x9a, 0xa4, 0xb0, 255];

    /// A chart drawn with paths and on the pixels ([`chart_pixels`]), over the same grey ground.
    fn paths_and_pixels(
        d: &DiagramSettings,
        values: &[(f64, Rgba)],
        total: f64,
        size: f32,
        x: f32,
        y: f32,
        opacity: f32,
    ) -> (Canvas, Canvas) {
        let ground = tiny_skia::Color::from_rgba8(GROUND[0], GROUND[1], GROUND[2], GROUND[3]);
        let mut paths = Canvas::new(48, 48).unwrap();
        paths.fill(ground);
        match d.kind {
            DiagramKind::Pie => pie(&mut paths, x, y, d, values, total, size, opacity, 1.0, false),
            DiagramKind::Bar => bars(&mut paths, x, y, d, values, total, size, opacity, 1.0, false, 0),
        }
        let mut pixels = Canvas::new(48, 48).unwrap();
        pixels.fill(ground);
        let chart = on_pixels(&pixels, x, y, d, values, total, size, opacity, 1.0, false, 0).unwrap();
        pixels.pixel_op(crate::bands::PixelOp::Chart(chart));
        (paths, pixels)
    }

    /// The largest difference of a channel between `a` and `b`, and the sum of the differences and
    /// the number of channels, over the pixels where either differs from the ground.
    fn difference(a: &Canvas, b: &Canvas) -> (u8, u64, usize) {
        let (mut most, mut sum, mut n) = (0u8, 0u64, 0usize);
        for (p, q) in a.pixmap().data().chunks(4).zip(b.pixmap().data().chunks(4)) {
            if p == GROUND && q == GROUND {
                continue;
            }
            for (u, v) in p.iter().zip(q) {
                most = most.max(u.abs_diff(*v));
                sum += u64::from(u.abs_diff(*v));
                n += 1;
            }
        }
        (most, sum, n)
    }

    /// The categories `values` takes, in the palette's colours.
    fn categories(values: &[f64]) -> Vec<(f64, Rgba)> {
        values.iter().enumerate().map(|(k, v)| (*v, CATEGORY_COLORS[k % CATEGORY_COLORS.len()])).collect()
    }

    const SLICES: [&[f64]; 6] = [&[1.0], &[52.0, 48.0], &[50.0, 30.0, 20.0], &[1.0, 99.0], &[10.0, 25.0, 5.0, 40.0, 20.0], &[70.0, 30.0]];

    #[test]
    fn a_small_chart_on_the_pixels_differs_from_its_paths_only_at_its_edges() {
        // Every radius up to the largest drawn on the pixels, anchors between pixels, slices of
        // every kind, outlines from none to wide, with and without a background.
        for kind in [DiagramKind::Pie, DiagramKind::Bar] {
            let (mut most, mut sum, mut count) = (0u8, 0u64, 0usize);
            let mut worst = String::new();
            let mut by_size = [0u8; 11];
            // At the largest size drawn on the pixels, where the paths take over: how far apart the
            // two look there is the step a growing chart shows.
            let (mut top_sum, mut top_count) = (0u64, 0usize);
            for width in [0.0, 0.5, 0.75, 1.0, 1.5, 2.5, 4.0] {
                for back in [None, Some(Rgba::rgb(255, 255, 255))] {
                    for (at, size) in
                        [0.6f32, 1.0, 1.5, 2.0, 3.0, 4.0, 5.5, 7.0, 9.0, 12.0, chart_pixels::MAX_SIZE_PX].into_iter().enumerate()
                    {
                        for (fx, fy) in [(0.0, 0.0), (0.25, 0.5), (0.5, 0.5), (0.5, 0.73), (0.81, 0.1)] {
                            for values in SLICES {
                                for start in [0.0, 37.0] {
                                    let mut d = settings(kind);
                                    d.start_angle = start;
                                    d.background = back;
                                    d.stroke_width = width;
                                    if width == 0.0 {
                                        d.stroke = Rgba::new(0, 0, 0, 0);
                                    }
                                    if width / 2.0 >= size {
                                        continue;
                                    }
                                    let total = values.iter().sum();
                                    let (a, b) = paths_and_pixels(&d, &categories(values), total, size, 24.0 + fx, 24.0 + fy, 1.0);
                                    let (m, s, n) = difference(&a, &b);
                                    if m > most {
                                        worst = format!("width {width} back {back:?} size {size} at +({fx}, {fy}) {values:?} from {start}");
                                    }
                                    most = most.max(m);
                                    if let Some(b) = by_size.get_mut(at) {
                                        *b = (*b).max(m);
                                    }
                                    sum += s;
                                    count += n;
                                    if size == chart_pixels::MAX_SIZE_PX {
                                        top_sum += s;
                                        top_count += n;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            let mean = sum as f64 / count.max(1) as f64;
            eprintln!("{kind:?}: largest {most}, mean {mean:.2}; worst {worst}; largest by size {by_size:?}");
            let top_mean = top_sum as f64 / top_count.max(1) as f64;
            eprintln!("{kind:?} at {}: largest {:?}, mean {top_mean:.2}", chart_pixels::MAX_SIZE_PX, by_size.last());
            assert!(top_mean <= TOP_MEAN, "{kind:?} at the largest size: mean {top_mean:.2}");
            let largest = if kind == DiagramKind::Pie { PIE_LARGEST } else { BAR_LARGEST };
            assert!(most <= largest && mean <= MEAN, "{kind:?}: largest {most}, mean {mean:.2}");
        }
    }

    /// The most a channel of a chart on the pixels differs from its paths ([`chart_pixels`]), an edge
    /// pixel's blend (a pie's most at its centre, where the paths let the ground show between two
    /// slices' blended edges; a bar chart's on a bar far lower than its pixel-wide outline, whose
    /// top and bottom the paths stroke over each other), the most it differs on average over the
    /// pixels the chart touches, and that at the largest size drawn on the pixels.
    const PIE_LARGEST: u8 = 92;
    const BAR_LARGEST: u8 = 80;
    const MEAN: f64 = 2.2;
    const TOP_MEAN: f64 = 1.5;
    /// The most a channel of the pixel at a pie's centre differs from its paths, the centre on the
    /// pixel's middle.
    const CENTRE_LARGEST: u8 = 12;

    #[test]
    fn a_pie_centred_on_a_pixel_fills_that_pixel_as_its_paths_do() {
        // Every slice's edges cross the middle of the pixel at the centre: the pixel still takes
        // the slices, not the ground through them (including when a wide slice is drawn last).
        let cases: &[&[f64]] = &[&[1.0, 1.0], &[1.0; 3], &[1.0; 4], &[1.0; 5], &[1.0; 6], &[1.0, 100.0, 259.0]];
        for slices in cases {
            let d = DiagramSettings { stroke: Rgba::new(0, 0, 0, 0), stroke_width: 0.0, ..settings(DiagramKind::Pie) };
            let values = categories(slices);
            let total: f64 = slices.iter().sum();
            let (paths, pixels) = paths_and_pixels(&d, &values, total, 8.0, 24.5, 24.5, 1.0);
            let at = (24 * 48 + 24) * 4;
            let (p, q) = (&paths.pixmap().data()[at..at + 4], &pixels.pixmap().data()[at..at + 4]);
            let most = p.iter().zip(q).map(|(u, v)| u.abs_diff(*v)).max().unwrap();
            let from_ground = q.iter().zip(GROUND).map(|(u, v)| u.abs_diff(v)).max().unwrap();
            eprintln!("{slices:?} at the centre: paths {p:?}, pixels {q:?}");
            assert!(from_ground > 20 && most <= CENTRE_LARGEST, "{slices:?}: paths {p:?}, pixels {q:?}");
        }
    }

    #[test]
    fn a_pie_slice_does_not_spill_across_the_centre_into_a_neighbouring_pixel() {
        // With the centre on a pixel corner or edge, neighbouring pixels that lie wholly inside
        // one slice must match the paths exactly (no centre-floor spill from the opposite slice),
        // and pixels split along the straight cut stay within rounding of the paths.
        let values = categories(&[1.0, 1.0]);
        for start in [0.0, 90.0, 180.0, 270.0] {
            let d = DiagramSettings { start_angle: start, stroke: Rgba::new(0, 0, 0, 0), stroke_width: 0.0, ..settings(DiagramKind::Pie) };
            let vertical = start == 0.0 || start == 180.0;
            for (x, y, check, exact) in [
                (24.0, 24.0, &[(23u32, 23u32), (24, 23), (23, 24), (24, 24)][..], true),
                (24.0, 24.5, &[(23, 24), (24, 24)][..], vertical),
                (24.5, 24.0, &[(24, 23), (24, 24)][..], !vertical),
            ] {
                let (paths, pixels) = paths_and_pixels(&d, &values, 2.0, 8.0, x, y, 1.0);
                for &(col, row) in check {
                    let at = (row as usize * 48 + col as usize) * 4;
                    let (p, q) = (&paths.pixmap().data()[at..at + 4], &pixels.pixmap().data()[at..at + 4]);
                    let most = p.iter().zip(q).map(|(u, v)| u.abs_diff(*v)).max().unwrap();
                    let limit = if exact { 0 } else { 2 };
                    assert!(
                        most <= limit,
                        "start {start} at ({x}, {y}), pixel ({col}, {row}): paths {p:?}, pixels {q:?} (diff {most} > {limit})"
                    );
                }
            }
        }
    }

    #[test]
    fn a_pixel_the_cover_holds_keeps_no_trace_of_what_was_under_the_chart() {
        // Drawn over black and over white, a chart on the pixels leaves every pixel its cover
        // marks the same: its own opaque fill, nothing of the ground through it.
        let (mut held, mut seen) = (0usize, 0usize);
        for size in [1.6f32, 2.4, 3.3, 5.0, 7.7, 10.1, 12.0, chart_pixels::MAX_SIZE_PX] {
            for k in 0..25 {
                let (x, y) = (24.0 + (k % 5) as f32 * 0.2 + 0.03, 24.0 + (k / 5) as f32 * 0.2 + 0.07);
                for values in SLICES {
                    for start in [0.0, 13.0, 90.0, 211.0] {
                        for width in [0.0, 0.75, 2.0] {
                            for kind in [DiagramKind::Pie, DiagramKind::Bar] {
                                let mut d = settings(kind);
                                d.start_angle = start;
                                d.stroke_width = width;
                                if kind == DiagramKind::Bar && values.len() > 2 {
                                    d.background = Some(Rgba::rgb(250, 250, 240));
                                }
                                d.size = DiagramSize::Fixed(size);
                                let (vals, total) = (categories(values), values.iter().sum());
                                let drawn = |ground: u8| {
                                    let mut c = Canvas::new(48, 48).unwrap();
                                    c.fill(tiny_skia::Color::from_rgba8(ground, ground, ground, 255));
                                    let chart = on_pixels(&c, x, y, &d, &vals, total, size, 1.0, 1.0, false, 0).unwrap();
                                    c.pixel_op(crate::bands::PixelOp::Chart(chart));
                                    c
                                };
                                let (black, white) = (drawn(0), drawn(255));
                                let mut cover = Cover::new(&black).unwrap();
                                let c = Chart::of(x, y, &d, &vals, total, 1.0, 1.0).unwrap();
                                cover.add(&c, &d, &vals, total, 1.0);
                                for row in 0..48u32 {
                                    for col in 0..48u32 {
                                        seen += 1;
                                        if cover.all(row as f32, col as f32, col as f32 + 1.0) {
                                            held += 1;
                                            assert_eq!(
                                                black.pixmap().pixel(col, row),
                                                white.pixmap().pixel(col, row),
                                                "{kind:?} size {size} at ({x}, {y}), {values:?} from {start}, outline {width}: pixel ({col}, {row})"
                                            );
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
        assert!(held > seen / 50, "the cover holds {held} of {seen} pixels");
    }

    #[test]
    fn charts_on_the_pixels_come_out_the_same_in_bands_and_over_the_whole_frame() {
        let d = settings(DiagramKind::Pie);
        let mut bars = settings(DiagramKind::Bar);
        bars.background = Some(Rgba::rgb(255, 255, 240));
        let draw_on = |c: &mut Canvas| {
            for k in 0..3000usize {
                let (x, y) = ((k * 37 % 1000) as f32 + (k % 7) as f32 * 0.13, (k * 101 % 1000) as f32 + (k % 5) as f32 * 0.21);
                let values = categories(SLICES[k % SLICES.len()]);
                let total = values.iter().map(|v| v.0).sum();
                let d = if k % 3 == 0 { &bars } else { &d };
                let size = 1.0 + (k % 16) as f32;
                let chart = on_pixels(c, x, y, d, &values, total, size, 1.0, 1.0, false, 0).unwrap();
                c.pixel_op(crate::bands::PixelOp::Chart(chart));
            }
        };
        let mut whole = Canvas::new(1024, 1024).unwrap();
        draw_on(&mut whole);
        let mut banded = Canvas::new(1024, 1024).unwrap();
        banded.begin_bands();
        draw_on(&mut banded);
        banded.end_bands();
        assert!(whole.pixmap().data().iter().any(|v| *v > 0));
        assert!(whole.pixmap().data() == banded.pixmap().data(), "bands differ from the whole frame");
    }

    #[test]
    fn what_the_pixels_cannot_draw_is_drawn_with_paths() {
        let d = settings(DiagramKind::Pie);
        let vals = [(52.0, CATEGORY_COLORS[0]), (48.0, CATEGORY_COLORS[1])];
        let c = Canvas::new(64, 64).unwrap();
        let at = |c: &Canvas, d: &DiagramSettings, size: f32, ppp: f32, paused: bool| {
            on_pixels(c, 32.0, 32.0, d, &vals, 100.0, size, 1.0, ppp, paused, 0)
        };
        assert!(at(&c, &d, 7.0, 1.0, false).is_some());
        // Too big, or outlined too wide.
        assert!(at(&c, &d, chart_pixels::MAX_SIZE_PX + 0.5, 1.0, false).is_none());
        let mut wide = d.clone();
        wide.stroke_width = 5.0;
        assert!(at(&c, &wide, 7.0, 1.0, false).is_none());
        wide.stroke_width = 2.0;
        assert!(at(&c, &wide, 1.0, 1.0, false).is_none());
        assert!(at(&c, &wide, 1.5, 1.0, false).is_some());
        // Value labels, unless paused.
        let mut labelled = d.clone();
        labelled.labels = DiagramLabel::Value;
        assert!(at(&c, &labelled, 7.0, 1.0, false).is_none());
        assert!(at(&c, &labelled, 7.0, 1.0, true).is_some());
        // A recording (a vector export).
        let rec = Canvas::recording(64, 64).unwrap();
        assert!(at(&rec, &d, 7.0, 1.0, false).is_none());
        // Without antialiasing.
        let _off = crate::Antialias::set(false);
        assert!(at(&c, &d, 7.0, 1.0, false).is_none());
    }
}
