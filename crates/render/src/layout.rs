//! Draws a page layout: the page, its map frames (each a map rendered at the frame's scale and
//! clipped to its shape, with grids and extent indicators), and the surrounds.

use std::collections::BTreeMap;

use crate::Canvas;
use rustgis_data::GeometryType;
use rustgis_data::query::{Env, SeriesPage};
use rustgis_geom::{Coord, Extent};
use rustgis_map::layout::{
    ArrowStyle, COLORBAR_TEXT_PT, ChartForm, ChartLook, ColorScale, ElementKind, FrameShape, GRID_LABEL_INK, GRID_LABEL_PT, Grid, GridKind,
    INK, LAYOUT_TEXT_SIZE, LEGEND_TEXT_PT, Layout, LegendFit, LineHead, MAX_LEGEND_COLUMNS, MAX_SECTION_TICKS, Orientation, PT_PER_MM,
    SCALE_BAR_TEXT_PT, ScaleBarFit, ScaleBarStyle, ScaleLabelPosition, ScaleUnits, Section, SectionLine, TableRows, TextAlign, TextCase,
    TextFill, TextHalo, TextOutline, TextVAlign, TickSide, UnitLabelPosition, frame_camera, layout_text_in_range, layout_text_scale,
    legend_columns_in_range, path_metres, path_points,
};
use rustgis_map::symbology::LegendEntry;
use rustgis_map::{Map, Rgba};
use tiny_skia::{FillRule, Mask, PathBuilder, Pixmap, PixmapPaint, Rect, Stroke, Transform};

use crate::{View, paint, point_marks, text};

mod anchor;
mod bivariate;
mod chart;
mod colorbar;
mod coverage;
mod credit;
mod dynamic_text;
mod frame;
mod grid;
mod legend;
mod losses;
mod marked;
mod north;
mod picture;
pub mod polygon_flow;
mod profile;
mod profile_fills;
mod scale_bar;
mod section;
mod swatch;
mod table;
mod textbox;

pub use anchor::{Anchored, anchored_at, anchored_hidden, anchored_hidden_notice};
pub use anchor::{anchor_at_page, anchored_page, with_anchors};
use bivariate::*;
pub use chart::*;
pub use colorbar::*;
pub use coverage::*;
pub use credit::*;
pub use dynamic_text::*;
pub use frame::*;
pub use grid::*;
pub use legend::*;
pub use losses::*;
pub use marked::filled_parts;
pub(crate) use marked::*;
use north::*;
pub use picture::*;
pub use profile::*;
pub use profile_fills::{Band, Split};
pub use scale_bar::*;
pub use section::*;
use swatch::*;
use table::*;
pub use table::{TableCut, table_cut, table_notices, tables_cut};
pub use textbox::*;

/// Page values for dynamic text.
#[derive(Clone, Debug, Default)]
pub struct PageInfo {
    /// 1-based page number and count (a map series has many).
    pub page: usize,
    pub pages: usize,
    /// The map series page's name.
    pub page_name: String,
}

/// Takes the series page's expression values before any frame changes a streamed layer's
/// drawing window. An ordinary layout or a missing index row has no page variables, and a
/// partial index cannot supply them.
pub fn series_env(layout: &Layout, maps: &[Map]) -> Result<Env, String> {
    let index = layout.series_index(maps)?;
    let page = || {
        let row = layout.series.as_ref()?.page;
        let (layer, field) = index?;
        Some(std::sync::Arc::new(SeriesPage {
            feature_id: layer.dataset.features.row(row)?.id(),
            name: rustgis_map::layout::series_page_name(layer, field, row),
            number: row + 1,
        }))
    };
    Ok(Env { page: page(), ..Env::default() })
}

/// Carries a refused series index through the drawing's existing source-error path.
pub(crate) fn drawing_series_env(layout: &Layout, maps: &[Map], source_error: &mut Option<String>) -> Option<Env> {
    series_env(layout, maps).map_err(|error| *source_error = Some(error)).ok()
}

/// The environment a map frame's features are styled in on the page: `env` (the series page) at
/// the scale the frame draws at, its map's ground resolution in screen pixels.
pub fn frame_style_env(map: &Map, camera: &rustgis_map::Camera, env: &Env) -> Env {
    env.at_scale(Some(map.ground_res_at(camera) / rustgis_geom::PIXEL_M))
}

/// Map frame `frame`'s map and the environment its features are styled in on `layout`'s current
/// page ([`series_env`] at [`frame_style_env`]'s scale): what a chart coloured by classes reads its
/// bars' colours in, so what is said of them matches what is drawn.
pub fn frame_page_env<'a>(layout: &Layout, maps: &'a [Map], frame: u32) -> Result<Option<(&'a Map, Env)>, String> {
    let Some(ElementKind::MapFrame { map, center, scale, bearing, pitch, .. }) = layout.element(frame).map(|e| &e.kind) else {
        return Ok(None);
    };
    let Some(m) = map_index(maps, map).and_then(|i| maps.get(i)) else { return Ok(None) };
    let camera = frame_camera(m, *center, *scale, *bearing, *pitch);
    Ok(Some((m, frame_style_env(m, &camera, &series_env(layout, maps)?))))
}

/// Largest page drawn, in pixels per side and in all (less in the browser, where memory is
/// tighter): a larger page is drawn at a lower resolution.
pub const MAX_SIDE: f64 = 12_000.0;
pub(crate) const MAX_PIXELS: f64 = if cfg!(target_arch = "wasm32") { 25_000_000.0 } else { 100_000_000.0 };

/// Whether skipping a failed frame would omit required complete-source content.
pub(crate) fn frame_requires_complete(map: &Map, view: &View) -> bool {
    let scales = crate::drawn_scales(map, view);
    let complete = |source: &rustgis_map::source::SourceLayer| {
        source.chunk_source().is_some() || (!source.is_open() && crate::is_local_shapefile(source))
    };
    // Their mask layers too, and those of the drawn tile layers (#2530).
    let masks =
        |name: &str| map.mask_polygon_layer(name).and_then(|i| map.layers.get(i)).and_then(|m| m.source.as_ref()).is_some_and(complete);
    map.layers
        .iter()
        .filter(|l| scales.iter().any(|scale| map.draws_at(l, *scale)))
        .any(|layer| layer.source.as_ref().is_some_and(complete) || layer.mask_names().any(masks))
        || map.tiles.iter().filter(|t| t.draws() && t.opacity > 0.0).any(|t| t.mask_names().any(masks))
}

/// Only maps placed in visible frames participate in this page's archive revision.
pub fn archive_revisions(layout: &Layout, maps: &[Map]) -> crate::ArchiveRevision {
    crate::archive_revisions(layout.elements.iter().filter_map(|e| {
        if !e.visible {
            return None;
        }
        let ElementKind::MapFrame { map, .. } = &e.kind else { return None };
        map_index(maps, map).and_then(|i| maps.get(i))
    }))
}

/// Renders a layout at `dpi` (dots per inch). `maps` are the project's maps, found by name.
/// Refuses a linked archive changed while composing the page, including its different map frames.
pub fn render(layout: &Layout, maps: &mut [Map], dpi: f64, info: &PageInfo) -> Result<Pixmap, String> {
    render_page(layout, maps, dpi, info, true, None).map(|(pm, _)| pm)
}

/// [`render`] of the part of the page in `region` (`[x, y, w, h]` in millimetres from its top
/// left, cut to the page), drawn at `dpi` rather than cut out of a whole page drawn smaller: a
/// closer look at small text. Its scale is the region's own, lowered only when the region's
/// picture passes the page budget ([`MAX_SIDE`], `MAX_PIXELS`), not the whole page's. A frame the
/// region meets is drawn whole and placed, as on the page, at a lower scale when its own map would pass
/// [`crate::MAX_SIDE`] ([`region_scale_notice`] says so); one it doesn't meet isn't drawn (its
/// view still serves legends and extent indicators), unless a table or chart reads it. The caller checks the region meets the page.
pub fn render_region(layout: &Layout, maps: &mut [Map], dpi: f64, info: &PageInfo, region: [f64; 4]) -> Result<Pixmap, String> {
    // Tables and charts read their frame's features as its drawing reads them (a streamed
    // layer holds the view drawn last), so the frames they show stay drawn.
    let read: Vec<u32> = layout
        .elements
        .iter()
        .filter(|e| e.visible)
        .filter_map(|e| match &e.kind {
            ElementKind::Table { frame, .. } | ElementKind::Chart { frame, .. } => Some(*frame),
            _ => None,
        })
        .collect();
    let mut part = layout.clone();
    for e in &mut part.elements {
        // With room for its border and grid labels.
        if matches!(e.kind, ElementKind::MapFrame { .. }) && !read.contains(&e.id) && !meets(e, region, frame_reach(e)) {
            e.visible = false;
        }
    }
    render_page(&part, maps, dpi, info, true, Some(region)).map(|(pm, _)| pm)
}

/// The grids a map frame draws: the first [`rustgis_map::layout::MAX_GRIDS`] of its list.
fn drawn_grids(e: &rustgis_map::layout::Element) -> impl Iterator<Item = &Grid> {
    e.kind.grid_list().take(rustgis_map::layout::MAX_GRIDS)
}

/// Whether element `e` is a map frame whose grid writes its labels outside it (#3847).
fn has_outside_labels(e: &rustgis_map::layout::Element) -> bool {
    drawn_grids(e).any(Grid::labels_outside)
}

/// How far past a map frame's box, in millimetres, its border and grid labels may reach.
fn frame_reach(e: &rustgis_map::layout::Element) -> f64 {
    match &e.kind {
        // Outside, as far as 16 ems of its labels' size, wider than any label a real coordinate
        // system gives (#3847).
        ElementKind::MapFrame { border_width, .. } if has_outside_labels(e) => {
            let outside = drawn_grids(e).filter(|g| g.labels_outside());
            let size = outside.map(|g| g.label_size).fold(0.0, f64::max);
            10.0 + (size * 16.0 + border_width.max(0.0)) / PT_PER_MM
        }
        _ => 10.0,
    }
}

/// Whether element `e`'s box, as it is turned, grown by `margin` millimetres, meets `region`
/// (`[x, y, w, h]` mm).
pub fn meets(e: &rustgis_map::layout::Element, [x, y, w, h]: [f64; 4], margin: f64) -> bool {
    let (ex, ey, ew, eh) = e.bounds();
    ex - margin < x + w && x < ex + ew + margin && ey - margin < y + h && y < ey + eh + margin
}

/// How far element `e` is turned when it is drawn upright and placed turned: `None` for one that
/// isn't turned, and for a text, whose own drawing turns it.
pub(crate) fn turn_of(e: &rustgis_map::layout::Element) -> Option<f64> {
    Some(e.rotation()).filter(|d| *d != 0.0 && !matches!(e.kind, ElementKind::Text { .. }))
}

/// What a page actually drew without, kept separately so legend-only waits redraw only on completion.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PagePending {
    /// A frame drew without tiles, streamed data or cast shadows still on their way.
    pub frames: bool,
    /// A legend drew while one of its own pictures was still on its way.
    pub legends: bool,
    /// What its profiles said of what they read as they were drawn ([`profiles_not_drawn`]), so
    /// the Layout view needn't read them again to say it.
    pub profiles: Vec<ProfileNote>,
}

/// [`render`], and whether a frame or legend was drawn while content was still on its way.
/// It never waits for legend pictures or cast shadows still being worked out, but natively its
/// frames wait for their tiles ([`render_preview`] doesn't).
/// It refuses no cancelled drawing: a table or chart stops reading at a Cancel, so it is not for
/// a run that installs one.
pub fn render_pending(layout: &Layout, maps: &mut [Map], dpi: f64, info: &PageInfo) -> Result<(Pixmap, PagePending), String> {
    render_page(layout, maps, dpi, info, false, None)
}

/// [`render_pending`], its frames drawn with the tiles that have come rather than waiting for the
/// others, which `frames` says: the Layout view's page and a publication preview.
pub fn render_preview(layout: &Layout, maps: &mut [Map], dpi: f64, info: &PageInfo) -> Result<(Pixmap, PagePending), String> {
    crate::without_tile_wait(|| render_pending(layout, maps, dpi, info))
}

/// [`render_pending`], its frames waiting for cast shadows when `wait_shadows` (an export), of
/// the part of the page in `region` alone when one is given ([`render_region`]).
fn render_page(
    layout: &Layout,
    maps: &mut [Map],
    dpi: f64,
    info: &PageInfo,
    wait_shadows: bool,
    region: Option<[f64; 4]>,
) -> Result<(Pixmap, PagePending), String> {
    let _budget = legend_budget();
    let placed = with_anchors(layout, maps);
    let layout = placed.as_ref().unwrap_or(layout);
    let revisions = archive_revisions(layout, maps);
    let mut source_error = None;
    let result = if wait_shadows {
        render_pending_inner(layout, maps, dpi, info, &mut source_error, true, region)
    } else {
        crate::without_shadow_wait(|| render_pending_inner(layout, maps, dpi, info, &mut source_error, false, region))
    };
    if wait_shadows {
        finish_legends()?;
    }
    revisions.finish_revision(archive_revisions(layout, maps), result, source_error.as_deref().unwrap_or("the page is too large to draw"))
}

fn render_pending_inner(
    layout: &Layout,
    maps: &mut [Map],
    dpi: f64,
    info: &PageInfo,
    source_error: &mut Option<String>,
    wait_legends: bool,
    region: Option<[f64; 4]>,
) -> Option<(Pixmap, PagePending)> {
    let (w, h, k) = page_geometry(layout, dpi);
    let (bounds, k) = match region {
        None => (tiny_skia::IntRect::from_xywh(0, 0, w, h)?, k),
        // In whole pixels, cut to the page, as an element's own bounds are, at the region's own
        // scale within the budget a page has.
        Some([x, y, rw, rh]) => {
            let k = region_scale(dpi, rw, rh);
            let (pw, ph) = (layout.width * k, layout.height * k);
            let (x0, y0) = ((x * k).floor().clamp(0.0, pw), (y * k).floor().clamp(0.0, ph));
            let (x1, y1) = (((x + rw) * k).ceil().clamp(0.0, pw), ((y + rh) * k).ceil().clamp(0.0, ph));
            (tiny_skia::IntRect::from_xywh(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32)?, k)
        }
    };
    let mut pending = PagePending::default();
    let env = drawing_series_env(layout, maps, source_error)?;
    let pm =
        draw_page(layout, maps, (info, &env), k, bounds, (None, None), None, (&mut pending, wait_legends), source_error)?.into_pixmap();
    Some((pm, pending))
}

/// [`render`] kept as vectors (for a vector PDF): text, shapes, surrounds and flat, north-up map
/// frames as paths and glyphs, what is pixels by nature (rasters, tiles, pictures, a tilted or
/// globe frame) as pictures drawn at `dpi`, in the drawing's pixels at that resolution. With it,
/// the frames (id and name) drawn as pictures because their vectors passed
/// [`crate::vector::MAX_COST`]. A drawing that overflowed all the same (its surrounds) is
/// incomplete: [`crate::vector::Drawing::overflowed`] says so.
pub fn render_drawing(
    layout: &Layout,
    maps: &mut [Map],
    dpi: f64,
    info: &PageInfo,
) -> Result<(crate::vector::Drawing, Vec<(u32, String)>), String> {
    let _budget = legend_budget();
    let placed = with_anchors(layout, maps);
    let layout = placed.as_ref().unwrap_or(layout);
    let revisions = archive_revisions(layout, maps);
    let mut source_error = None;
    let result = render_drawing_inner(layout, maps, dpi, info, &mut source_error);
    finish_legends()?;
    revisions.finish_revision(archive_revisions(layout, maps), result, source_error.as_deref().unwrap_or("the page is too large to draw"))
}

fn render_drawing_inner(
    layout: &Layout,
    maps: &mut [Map],
    dpi: f64,
    info: &PageInfo,
    source_error: &mut Option<String>,
) -> Option<(crate::vector::Drawing, Vec<(u32, String)>)> {
    let (w, h, k) = page_geometry(layout, dpi);
    let bounds = tiny_skia::IntRect::from_xywh(0, 0, w, h)?;
    let mut pictured = Vec::new();
    let env = drawing_series_env(layout, maps, source_error)?;
    let drawing = draw_page(
        layout,
        maps,
        (info, &env),
        k,
        bounds,
        (None, None),
        Some(&mut pictured),
        (&mut PagePending::default(), true),
        source_error,
    )?
    .into_drawing()?;
    Some((drawing, pictured))
}

/// Page pixel dimensions and the shared millimetre scale, capped to the renderer's budget.
pub(crate) fn page_geometry(layout: &Layout, dpi: f64) -> (u32, u32, f64) {
    let k = asked_scale(dpi);
    // Both limits cut the scale, so a page past the side limit is drawn as tall as its scale says,
    // not at the taller one the pixel budget alone leaves (#3672).
    let k = k.min((MAX_PIXELS / (layout.width * layout.height).max(1.0)).sqrt()).min(MAX_SIDE / layout.width.max(layout.height).max(1e-6));
    let (w, h) = ((layout.width * k).clamp(1.0, MAX_SIDE), (layout.height * k).clamp(1.0, MAX_SIDE));
    (w as u32, h as u32, k.min(w / layout.width).min(h / layout.height))
}

/// The pixels a millimetre a region of `w` × `h` millimetres is drawn at: those `dpi` asks for,
/// lowered when the region's picture would pass the page budget.
fn region_scale(dpi: f64, w: f64, h: f64) -> f64 {
    asked_scale(dpi).min((MAX_PIXELS / (w * h).max(1e-6)).sqrt()).min(MAX_SIDE / w.max(h).max(1e-6))
}

/// The pixels a millimetre `dpi` asks for, as a page is drawn at it before its budget cuts it.
fn asked_scale(dpi: f64) -> f64 {
    PT_PER_MM * (if dpi.is_finite() { dpi } else { 96.0 } / 96.0).clamp(0.25, 8.0)
}

/// What a page's budget ([`MAX_SIDE`], `MAX_PIXELS`) does to an export of `format` ("PNG", "PDF" or
/// "SVG") at `dpi` (#3463): `None` when the page is drawn at the resolution asked, else the
/// notice that it is drawn at a lower one, with that dpi. A page that can't be drawn at all is an
/// error where it is drawn, so it has none.
pub fn page_scale_notice(layout: &Layout, dpi: f64, format: &str) -> Option<String> {
    let asked = asked_scale(dpi);
    let (w, h, k) = page_geometry(layout, dpi);
    // Not `k < asked`: the side limits give `k` back an ulp short on every ordinary page.
    let elements = element_scale_notice(layout, k, [0.0, 0.0, layout.width, layout.height], format);
    if !(k.is_finite() && k > 0.0 && k < asked * (1.0 - 1e-6)) {
        return elements;
    }
    let dpi_of = |k: f64| k * 96.0 / PT_PER_MM;
    // The dpi drawn at is floored, as Capture To Clipboard says it; the one asked is rounded.
    let (drawn, wanted) = (dpi_of(k).floor(), dpi_of(asked).round());
    let limits = format!("a page holds at most {MAX_SIDE:.0} pixels a side and {:.0} million pixels in all", MAX_PIXELS / 1e6);
    let page = if format == "PNG" {
        format!("The PNG is drawn at {drawn} dpi, not the {wanted} dpi asked: {limits}, so it is {w} × {h} pixels")
    } else {
        format!("The {format}'s pictures and the detail of its vectors are drawn at {drawn} dpi, not the {wanted} dpi asked: {limits}")
    };
    // A turned element or a map frame can be drawn lower still.
    Some(match elements {
        Some(elements) => format!("{page}. {elements}"),
        None => page,
    })
}

/// Whether turned element `e` inks any of `layout`'s page: its turned box meets it, or what it
/// draws past that box does (an outline, a background). A scale bar's labels reach past its box by
/// what only drawing it tells, so one within its picture's first margin of the page counts.
pub(crate) fn inks_page(layout: &Layout, e: &rustgis_map::layout::Element) -> bool {
    // An anchored element's box isn't where it is drawn (#3925): on a page placed by `with_anchors`
    // its box is, and carries no anchor; on another it is taken to ink the page, as its frame decides.
    if e.anchor.is_some() {
        return true;
    }
    let (w, h) = (layout.width, layout.height);
    let reach = match e.kind {
        ElementKind::ScaleBar { .. } => f64::from(picture_margin(e, 1.0)),
        _ if has_outside_labels(e) => frame_reach(e),
        _ => 0.0,
    };
    meets(e, [0.0, 0.0, w, h], reach) || losses::drawn_box(e).is_some_and(|(x0, y0, x1, y1)| x0 < w && x1 > 0.0 && y0 < h && y1 > 0.0)
}

/// Whether turned element `e` may ink `area` of `layout`'s page, in millimetres: it inks the page,
/// and the first drawing of its picture reaches the area. That drawing reaches [`picture_margin`]
/// past the upright box, so past the turned box by at most √2 times as much.
fn near_area(layout: &Layout, e: &rustgis_map::layout::Element, area: [f64; 4]) -> bool {
    let reach = f64::from(picture_margin(e, 1.0)) * std::f64::consts::SQRT_2;
    inks_page(layout, e) && meets(e, area, reach)
}

/// What drawing `area` of a page, in millimetres, at `k` pixels a millimetre does to the turned
/// elements it draws whose upright picture would pass the page's budget ([`upright_scale`]):
/// `None` when none does. An SVG and a PDF write a rectangle and an ellipse as shapes, which have
/// no picture.
fn turned_scale_notice(layout: &Layout, k: f64, area: [f64; 4], format: &str) -> Option<String> {
    let shape = |e: &rustgis_map::layout::Element| matches!(e.kind, ElementKind::Rectangle { .. } | ElementKind::Ellipse { .. });
    let lowered: Vec<String> = layout
        .elements
        .iter()
        .filter(|e| e.visible && turn_of(e).is_some() && near_area(layout, e, area) && !(format != "PNG" && shape(e)))
        .filter(|e| upright_scale(e, k) < 1.0 - 1e-6)
        .map(|e| format!("\"{}\" ({})", e.name, e.id))
        .collect();
    (!lowered.is_empty()).then(|| {
        format!(
            "In the {format}, {} turned element(s) are drawn at a lower resolution than the page, as the upright picture each is turned from would pass what a page holds: {}",
            lowered.len(),
            lowered.join(", ")
        )
    })
}

/// The physical pixels a point a map frame of `w` × `h` points is drawn at on a page of `ppp`: the
/// page's own, lowered for a frame whose picture would pass the page's pixel budget or the longest
/// side a map is drawn at ([`crate::MAX_SIDE`]), which would cut its map short (#6212). The picture
/// is then scaled up to the frame.
fn frame_scale(ppp: f64, w: f64, h: f64) -> f64 {
    ppp.min((MAX_PIXELS / (w * h).max(1.0)).sqrt()).min(f64::from(crate::MAX_SIDE) / w.max(h).max(1.0)).max(0.01)
}

/// What drawing `area` of a page, in millimetres, at `k` pixels a millimetre does to its map frames
/// too large to be drawn at the page's resolution ([`frame_scale`]): each with the dpi it is drawn
/// at, or `None` when there is none. A map frame doesn't turn ([`rustgis_map::layout::Element::rotation`]),
/// so [`turned_scale_notice`] never names one. This reads the layout alone, so it can name a frame
/// whose map is missing from the project, which is drawn as a placeholder.
fn frame_scale_notice(layout: &Layout, k: f64, area: [f64; 4], format: &str) -> Option<String> {
    let lowered: Vec<String> = layout
        .elements
        .iter()
        .filter(|e| e.visible && matches!(e.kind, ElementKind::MapFrame { .. }) && meets(e, area, 0.0))
        .filter_map(|e| {
            let ppp = k / PT_PER_MM;
            let drawn = frame_scale(ppp, e.w * PT_PER_MM, e.h * PT_PER_MM);
            (drawn < ppp * (1.0 - 1e-6)).then(|| format!("\"{}\" ({}) at {:.0} dpi", e.name, e.id, (drawn * 96.0).floor()))
        })
        .collect();
    (!lowered.is_empty()).then(|| {
        let (n, side) = (lowered.len(), crate::MAX_SIDE);
        let what = if format == "PNG" { "" } else { "the pictures and the detail of the vectors of " };
        // On the desktop a map as large as its sides allow is still within the pixel budget.
        let in_all = if MAX_PIXELS < f64::from(side) * f64::from(side) {
            format!(" and {:.0} million pixels in all", MAX_PIXELS / 1e6)
        } else {
            String::new()
        };
        format!(
            "In the {format}, {what}{n} map frame(s) are drawn at a lower resolution than the page, as a frame's map holds at most {side} pixels a side{in_all}: {}",
            lowered.join(", ")
        )
    })
}

/// What [`turned_scale_notice`] and [`frame_scale_notice`] say of `area`, in one text.
fn element_scale_notice(layout: &Layout, k: f64, area: [f64; 4], format: &str) -> Option<String> {
    let said: Vec<String> =
        [turned_scale_notice(layout, k, area, format), frame_scale_notice(layout, k, area, format)].into_iter().flatten().collect();
    (!said.is_empty()).then(|| said.join(". "))
}

/// [`page_scale_notice`] for the `region` of a page drawn at `dpi` ([`render_region`]), which has a
/// budget of its own: only the turned elements and the map frames in it that are drawn below its
/// resolution. Its part off the page isn't drawn, so what is only there isn't named.
pub fn region_scale_notice(layout: &Layout, dpi: f64, region: [f64; 4], format: &str) -> Option<String> {
    let [x, y, w, h] = region;
    let (x0, y0) = (x.max(0.0), y.max(0.0));
    let (w_on, h_on) = ((x + w).min(layout.width) - x0, (y + h).min(layout.height) - y0);
    if w_on <= 0.0 || h_on <= 0.0 {
        return None;
    }
    // The scale is the whole region's, as it is drawn.
    element_scale_notice(layout, region_scale(dpi, w, h), [x0, y0, w_on, h_on], format)
}

/// How far beyond its box, in millimetres, an element is first drawn for a picture
/// ([`render_element`]), besides half its longer side: past where labels and halos reach, so one
/// drawing is enough for most.
const PICTURE_MARGIN_MM: f64 = 50.0;

/// One element on transparency, cut to the on-page pixel bounds of its box and of whatever it
/// draws past it (a turned north arrow, a halo, labels wider than their box), so the picture can be
/// larger than the box (#3673). It is drawn with a margin round its box, and again with more while
/// it draws far into that margin ([`with_room`]). The first margin is [`PICTURE_MARGIN_MM`] plus
/// half the box's longer side, which holds whatever is turned about the box's middle, joined to the
/// rest or not (a compass's `N` over a tall box stands clear of its rose).
/// Outer `None` means rendering failed; inner `None` means the element's box is off the page, or,
/// turned, that it inks none of it ([`inks_page`]).
/// A fatal source error is retained for the composed SVG's revision check and error report.
pub(crate) fn render_element(
    layout: &Layout,
    id: u32,
    maps: &mut [Map],
    dpi: f64,
    page: (&PageInfo, &Env),
    source_error: &mut Option<String>,
) -> Option<Option<(Pixmap, [f64; 4])>> {
    let Some((own, k, _)) = element_bounds(layout, id, dpi)? else { return Some(None) };
    let e = layout.element(id)?;
    // A turned element is drawn upright here (the SVG group that places it turns it): whole, even
    // where its upright box is off the page.
    let limits = turn_of(e).is_none().then(|| {
        let (w, h, _) = page_geometry(layout, dpi);
        (w as i32, h as i32)
    });
    let kept = (&mut PagePending::default(), true);
    let (cut, ink, k) = element_picture(layout, e, maps, page, (k, MAX_PIXELS), (own, 0), limits, (kept, None), source_error)?;
    let mm = [f64::from(ink.x()) / k, f64::from(ink.y()) / k, f64::from(ink.width()) / k, f64::from(ink.height()) / k];
    Some(Some((cut, mm)))
}

/// The margin, in pixels at `k` a millimetre, element `e` is first drawn with round its box
/// ([`PICTURE_MARGIN_MM`] plus half its longer side).
fn picture_margin(e: &rustgis_map::layout::Element, k: f64) -> i32 {
    ((PICTURE_MARGIN_MM + e.w.max(e.h) / 2.0) * k).ceil() as i32
}

/// Element `e` alone and upright, its box at `own` pixels (`k` a millimetre), cut to its box and
/// whatever it draws past it, where that lies in the page's pixels, and the pixels a millimetre it
/// was drawn at; within a page of `limits` pixels, when given. Without a page to stay in, no
/// drawing passes `budget` pixels: it is drawn at a lower resolution instead.
#[expect(clippy::too_many_arguments, reason = "the page's drawing state, as `draw_page` takes it")]
fn element_picture(
    layout: &Layout,
    e: &rustgis_map::layout::Element,
    maps: &mut [Map],
    page: (&PageInfo, &Env),
    (mut k, budget): (f64, f64),
    (mut own, clear): (tiny_skia::IntRect, i32),
    limits: Option<(i32, i32)>,
    ((pending, wait_legends), within): ((&mut PagePending, bool), Option<&LegendReads>),
    source_error: &mut Option<String>,
) -> Option<(Pixmap, tiny_skia::IntRect, f64)> {
    // Without a page to stay in, the page's pixels are counted from far up and left of it, so
    // none is cut off.
    const FAR: i32 = 1 << 24;
    let (far, size) = limits.map_or((FAR, (2 * FAR, 2 * FAR)), |size| (0, size));
    let moved = |r: tiny_skia::IntRect, by: i32| tiny_skia::IntRect::from_xywh(r.x() + by, r.y() + by, r.width(), r.height());
    loop {
        // How much lower the next try is drawn, when a drawing would pass the budget.
        let mut over = None;
        let drawn = with_room(moved(own, far)?, size, picture_margin(e, k), |area| {
            let pixels = f64::from(area.width()) * f64::from(area.height());
            if limits.is_none() && pixels > budget {
                over = Some((budget / pixels).sqrt() * 0.98);
                return None;
            }
            let at = moved(area, -far)?;
            let pm = draw_page(layout, maps, page, k, at, (Some(e.id), within), None, (&mut *pending, wait_legends), source_error)?
                .into_pixmap();
            let box_on_area = tiny_skia::IntRect::from_xywh(own.x() - at.x(), own.y() - at.y(), own.width(), own.height())?;
            let found = with_ink(&pm, box_on_area)?;
            let on_page = tiny_skia::IntRect::from_xywh(found.x() + area.x(), found.y() + area.y(), found.width(), found.height())?;
            Some((pm, on_page))
        });
        let Some((pm, area, ink)) = drawn else {
            k *= over?;
            own = pixel_box(e, k)?;
            continue;
        };
        // With `clear` pixels round it, which the margin drawn round the ink holds.
        let (x, y) = (ink.x() - clear, ink.y() - clear);
        let ink = tiny_skia::IntRect::from_xywh(x, y, ink.width() + 2 * clear as u32, ink.height() + 2 * clear as u32)?;
        let cut = pm.as_ref().clone_rect(tiny_skia::IntRect::from_xywh(x - area.x(), y - area.y(), ink.width(), ink.height())?)?;
        return Some((cut, moved(ink, -far)?, k));
    }
}

/// Element `e`'s box in whole pixels at `k` a millimetre, wherever it lies.
fn pixel_box(e: &rustgis_map::layout::Element, k: f64) -> Option<tiny_skia::IntRect> {
    let (x0, y0) = ((e.x * k).floor(), (e.y * k).floor());
    let (x1, y1) = (((e.x + e.w) * k).ceil(), ((e.y + e.h) * k).ceil());
    tiny_skia::IntRect::from_xywh(x0 as i32, y0 as i32, (x1 - x0).max(1.0) as u32, (y1 - y0).max(1.0) as u32)
}

/// How much lower than `k` pixels a millimetre element `e` is drawn upright and alone, so that its
/// box with the margin round it keeps within a page's budget: 1 for one that fits.
fn upright_scale(e: &rustgis_map::layout::Element, k: f64) -> f64 {
    // Its box in whole pixels, as the drawing is checked against the budget.
    let margin = 2.0 * f64::from(picture_margin(e, k));
    let side = |at: f64, mm: f64| (((at + mm) * k).ceil() - (at * k).floor()).max(1.0) + margin;
    (MAX_PIXELS / (side(e.x, e.w) * side(e.y, e.h))).sqrt().min(1.0)
}

/// Draws element `e` turned `degrees` clockwise about the centre of its box on the page `pm`
/// (its pixels from `bounds`, `k` a millimetre): drawn upright and alone, then placed turned, as
/// vectors on a recording canvas. One whose upright drawing passes the page's budget is drawn at
/// a lower resolution and scaled up. A quarter turn at full resolution is placed on whole pixels
/// and not filtered.
#[expect(clippy::too_many_arguments, reason = "the page's drawing state, as `draw_page` takes it")]
fn draw_turned(
    pm: &mut Canvas,
    layout: &Layout,
    e: &rustgis_map::layout::Element,
    degrees: f64,
    maps: &mut [Map],
    page: (&PageInfo, &Env),
    k: f64,
    bounds: tiny_skia::IntRect,
    record: Option<&mut Vec<(u32, String)>>,
    ((pending, wait_legends), reads): ((&mut PagePending, bool), &LegendReads),
    source_error: &mut Option<String>,
) -> Option<()> {
    let lower = upright_scale(e, k);
    let own_k = k * lower;
    let own = pixel_box(e, own_k)?;
    let (cx, cy) = (((e.x + e.w / 2.0) * k) as f32 - bounds.x() as f32, ((e.y + e.h / 2.0) * k) as f32 - bounds.y() as f32);
    // From the upright drawing's pixels, `lower` of the page's own, whose first is at `(x, y)`.
    let place = |lower: f64, x: i32, y: i32| {
        let up = (1.0 / lower) as f32;
        tiny_skia::Transform::from_scale(up, up)
            .post_translate(x as f32 * up - bounds.x() as f32, y as f32 * up - bounds.y() as f32)
            .post_rotate_at(degrees as f32, cx, cy)
    };
    if pm.is_recording() {
        let margin = picture_margin(e, own_k);
        let area = tiny_skia::IntRect::from_xywh(
            own.x() - margin,
            own.y() - margin,
            own.width() + 2 * margin as u32,
            own.height() + 2 * margin as u32,
        )?;
        let child = draw_page(layout, maps, page, own_k, area, (Some(e.id), Some(reads)), record, (pending, wait_legends), source_error)?;
        pm.place(child, place(lower, area.x(), area.y()), 1.0, rustgis_map::effects::Blend::Normal, None);
        return Some(());
    }
    // A clear pixel round it, so the turned picture's own edges are smoothed as its content is.
    let kept = ((pending, wait_legends), Some(reads));
    let (picture, ink, drawn_k) = element_picture(layout, e, maps, page, (own_k, MAX_PIXELS), (own, 1), None, kept, source_error)?;
    let lower = drawn_k / k;
    let mut at = place(lower, ink.x(), ink.y());
    let quarter = lower == 1.0 && degrees.rem_euclid(90.0) == 0.0;
    if quarter {
        let [sx, ky, kx, sy, tx, ty] = [at.sx, at.ky, at.kx, at.sy, at.tx, at.ty].map(f32::round);
        at = tiny_skia::Transform::from_row(sx, ky, kx, sy, tx, ty);
    }
    let quality = if quarter { tiny_skia::FilterQuality::Nearest } else { tiny_skia::FilterQuality::Bilinear };
    pm.draw_pixmap(0, 0, picture.as_ref(), &PixmapPaint { quality, ..PixmapPaint::default() }, at, None);
    Some(())
}

/// Draws the box `own` of a `w` × `h` page with `margin` pixels round it, as far as the page goes:
/// `draw` is given that area and gives back what it drew and where on the page the box and its ink
/// are. While the ink reaches into the outer half of a side of the margin the page goes on past,
/// where more of it could lie beyond, it is drawn again with twice the margin, one drawing held at
/// a time. Gives the last drawing, its area and the ink's place.
pub(crate) fn with_room<T>(
    own: tiny_skia::IntRect,
    (w, h): (i32, i32),
    mut margin: i32,
    mut draw: impl FnMut(tiny_skia::IntRect) -> Option<(T, tiny_skia::IntRect)>,
) -> Option<(T, tiny_skia::IntRect, tiny_skia::IntRect)> {
    loop {
        let area = tiny_skia::IntRect::from_ltrb(
            own.left().saturating_sub(margin).max(0),
            own.top().saturating_sub(margin).max(0),
            own.right().saturating_add(margin).min(w),
            own.bottom().saturating_add(margin).min(h),
        )?;
        let (drawn, ink) = draw(area)?;
        let outer_half = margin / 2;
        let beyond = (area.left() > 0 && ink.left() < area.left() + outer_half)
            || (area.top() > 0 && ink.top() < area.top() + outer_half)
            || (area.right() < w && ink.right() > area.right() - outer_half)
            || (area.bottom() < h && ink.bottom() > area.bottom() - outer_half);
        if !beyond {
            return Some((drawn, area, ink));
        }
        margin = margin.saturating_mul(2).max(2);
    }
}

/// `own` widened to every pixel of `pm` that isn't clear.
fn with_ink(pm: &Pixmap, own: tiny_skia::IntRect) -> Option<tiny_skia::IntRect> {
    let (mut left, mut top, mut right, mut bottom) = (own.left(), own.top(), own.right(), own.bottom());
    let inked = |p: &tiny_skia::PremultipliedColorU8| p.alpha() > 0;
    for (y, row) in (0..).zip(pm.pixels().chunks_exact(pm.width() as usize)) {
        if let Some(first) = row.iter().position(inked) {
            let last = row.iter().rposition(inked).unwrap_or(first);
            (left, right) = (left.min(first as i32), right.max(last as i32 + 1));
            (top, bottom) = (top.min(y), bottom.max(y + 1));
        }
    }
    tiny_skia::IntRect::from_ltrb(left, top, right, bottom)
}

/// [`render_element`] kept as vectors (see [`render_drawing`]): the element alone, recorded in
/// the pixels of its on-page bounds at `dpi`, those bounds in millimetres, and the pixels a
/// millimetre. The frames drawn as pictures (past the budget) go to `pictured`.
pub(crate) fn record_element(
    layout: &Layout,
    id: u32,
    maps: &mut [Map],
    dpi: f64,
    page: (&PageInfo, &Env),
    pictured: &mut Vec<(u32, String)>,
    source_error: &mut Option<String>,
) -> Option<Option<(crate::vector::Drawing, [f64; 4], f64)>> {
    let Some((bounds, k, mm)) = element_bounds(layout, id, dpi)? else { return Some(None) };
    let drawing =
        draw_page(layout, maps, page, k, bounds, (Some(id), None), Some(pictured), (&mut PagePending::default(), true), source_error)?
            .into_drawing()?;
    Some(Some((drawing, mm, k)))
}

/// Element `id`'s on-page bounds in whole pixels at `dpi`, the pixels a millimetre, and the bounds
/// in millimetres; inner `None` for an element off the page.
fn element_bounds(layout: &Layout, id: u32, dpi: f64) -> Option<Option<(tiny_skia::IntRect, f64, [f64; 4])>> {
    let e = layout.element(id)?;
    let (w, h, k) = page_geometry(layout, dpi);
    if turn_of(e).is_some() {
        // Its upright box, whole, when turned it inks the page.
        if !inks_page(layout, e) {
            return Some(None);
        }
        // Whole, so held to the page's budget, at a lower resolution when it would pass it.
        let k = k * upright_scale(e, k);
        let b = pixel_box(e, k)?;
        let mm = [f64::from(b.x()) / k, f64::from(b.y()) / k, f64::from(b.width()) / k, f64::from(b.height()) / k];
        return Some(Some((b, k, mm)));
    }
    // A frame's outside labels may reach onto the page past its box, whether the frame is on it or
    // off it, so its picture holds them (#3847).
    let grow = if has_outside_labels(e) { frame_reach(e) } else { 0.0 };
    let x0 = ((e.x - grow) * k).floor().clamp(0.0, f64::from(w));
    let y0 = ((e.y - grow) * k).floor().clamp(0.0, f64::from(h));
    let x1 = ((e.x + e.w + grow) * k).ceil().clamp(0.0, f64::from(w));
    let y1 = ((e.y + e.h + grow) * k).ceil().clamp(0.0, f64::from(h));
    let bounds = tiny_skia::IntRect::from_xywh(x0 as i32, y0 as i32, (x1 - x0) as u32, (y1 - y0) as u32);
    Some(bounds.map(|b| (b, k, [x0 / k, y0 / k, (x1 - x0) / k, (y1 - y0) / k])))
}

/// Whether `at` is on a frame's drawing of `size` pixels, inside its shape's `mask` if it has one.
fn on_frame(mask: Option<&Mask>, (w, h): (u32, u32), (x, y): (f32, f32)) -> bool {
    let in_box = (0.0..w as f32).contains(&x) && (0.0..h as f32).contains(&y);
    // The box first: only a place in it has an index in the mask.
    in_box && mask.is_none_or(|m| m.data().get(y as usize * w as usize + x as usize).is_some_and(|&a| a >= 128))
}

/// The size of an extent indicator's number, in points (#3394).
const EXTENT_NUMBER_SIZE: f32 = 10.0;

/// What the page's legends read of their frames' maps before any element is drawn: each frame's
/// shown classes (with or without their no-data rows), the features each counting legend counted,
/// and those of each class of the layer each bivariate key with shares shows (#5197).
#[derive(Default)]
struct LegendReads {
    shown: Vec<(u32, bool, Vec<(u32, Vec<LegendEntry>)>)>,
    counted: Vec<(u32, Vec<StreamedCount>)>,
    classes: Vec<(u32, Vec<u64>)>,
}

#[cfg(test)]
thread_local! {
    /// How often a legend's map was synced and read before a page's elements were drawn.
    static LEGEND_SYNCS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Draws the selected region with the full layout's frame and dynamic-text context, recorded
/// when `record` holds a list (see [`render_drawing`]), which gets the names of the frames
/// drawn as pictures. `pending` records the frames and legends drawn without content still on
/// its way (see [`render_pending`]); its flag says whether legend pictures are waited for: the
/// interactive page never waits for them, exports and other pages wait, as they always did.
/// A source read that stops the page supplies its named error; the caller checks the page's
/// archive revision before reporting it.
fn draw_page(
    layout: &Layout,
    maps: &mut [Map],
    (info, env): (&PageInfo, &Env),
    k: f64,
    bounds: tiny_skia::IntRect,
    (element, within): (Option<u32>, Option<&LegendReads>),
    mut record: Option<&mut Vec<(u32, String)>>,
    (pending, wait_legends): (&mut PagePending, bool),
    source_error: &mut Option<String>,
) -> Option<Canvas> {
    // Map frames show their own extents, not the map's view: what their tiles do says nothing of
    // the layer's status in `map.tiles` (#4201).
    let _off_view = rustgis_tiles::status::off_view();
    let ppp = k / PT_PER_MM;
    let mut pm = if record.is_some() {
        Canvas::try_recording(bounds.width(), bounds.height())?
    } else {
        Canvas::try_new(bounds.width(), bounds.height())?
    };
    if element.is_none() {
        // The page's colour (#2855), white unless given.
        let paper = layout.paper.unwrap_or(Rgba::rgb(0xFF, 0xFF, 0xFF));
        pm.fill(tiny_skia::Color::from_rgba8(paper.r(), paper.g(), paper.b(), 255));
    }
    let visible = |e: &&rustgis_map::layout::Element| e.visible && element.is_none_or(|id| e.id == id);
    // Frame cameras first: surrounds and extent indicators read them.
    let frames: Vec<(u32, usize, rustgis_map::Camera, f64, f64)> = layout
        .elements
        .iter()
        .filter_map(|e| match &e.kind {
            ElementKind::MapFrame { map, center, scale, bearing, pitch, .. } => {
                let mi = map_index(maps, map)?;
                let m = maps.get(mi)?;
                Some((e.id, mi, frame_camera(m, *center, *scale, *bearing, *pitch), e.w * PT_PER_MM, e.h * PT_PER_MM))
            }
            _ => None,
        })
        .collect();
    let frame = |id: u32| frames.iter().find(|f| f.0 == id);
    // What each legend's frame draws, worked out before any element is drawn: its map is synced
    // to that frame's view first, so a streamed layer holds that frame's features whichever order
    // the frames and legends come in, and whichever other frame showed the map last.
    // A legend that counts features reads its streamed layers whole here too (#3238).
    // An element drawn within the page's own drawing (`within`) has had its read.
    let mut own = LegendReads::default();
    for e in layout.elements.iter().filter(|e| within.is_none() && visible(e)) {
        if let ElementKind::Legend { frame: f, all_classes, show_no_data, show_counts, exclude, .. } = &e.kind
            && let classes = (!*all_classes && !own.shown.iter().any(|(id, no_data, _)| id == f && no_data == show_no_data))
            && (classes || show_counts.shown())
            && let Some(&(_, mi, cam, fw, fh)) = frame(*f)
            && let Some(map) = maps.get_mut(mi)
        {
            let view = View { width: fw, height: fh, pixels_per_point: 1.0, camera: cam, sky: false };
            let lonlat = crate::view_lonlat(map, &view);
            let view_own = crate::view_own(map, &view);
            let scale = map.ground_res_at(&cam) / rustgis_geom::PIXEL_M;
            // The distance the frame's draw reads label classes' `closest`/`farthest` against (#5507).
            let distance = Some(crate::viewing_distance(map.ground_res_at(&cam), view.height));
            map.sync_sources_in(&lonlat, view_own.as_ref(), scale, distance, true, env);
            #[cfg(test)]
            LEGEND_SYNCS.with(|n| n.set(n.get() + 1));
            let mut failed_source = None;
            if classes {
                // Only what lies on the ground the frame shows (#4495): its box at its centre,
                // scale, size and rotation, so each page of a series lists its own classes.
                let shape =
                    layout.element(*f).and_then(|fe| if let ElementKind::MapFrame { shape, .. } = &fe.kind { Some(shape) } else { None });
                let ground = shape.and_then(|shape| ground_at(map, &cam, (fw, fh), shape));
                // Every layer, those a legend leaves out too: the frame draws them, and the legends
                // of a frame share this read, each leaving out its own as it lists its rows.
                let read = (env, ground.as_ref());
                let Some(entries) = complete_shown_legends(map, scale, *show_no_data, &[], &mut failed_source, read) else {
                    *source_error = failed_source_error(map, failed_source);
                    return None;
                };
                own.shown.push((*f, *show_no_data, entries));
            }
            if show_counts.shown() {
                let asked = (*all_classes, *show_no_data);
                let Some(counts) = complete_counted_legends(map, scale, asked, exclude, &mut failed_source, env) else {
                    *source_error = failed_source_error(map, failed_source);
                    return None;
                };
                own.counted.push((e.id, counts));
            }
        }
        if let ElementKind::Bivariate(key) = &e.kind
            && key.shares
            && let Some(&(_, mi, cam, _, _)) = frame(key.frame)
            && let Some(map) = maps.get_mut(mi)
        {
            let scale = map.ground_res_at(&cam) / rustgis_geom::PIXEL_M;
            let mut failed_source = None;
            let Some(counts) = counted_classes(map, key, scale, &mut failed_source, env) else {
                *source_error = failed_source_error(map, failed_source);
                return None;
            };
            own.classes.extend(counts.map(|counts| (e.id, counts)));
        }
    }
    let reads = within.unwrap_or(&own);
    let (shown, counted) = (&reads.shown, &reads.counted);
    for e in layout.elements.iter().filter(visible) {
        let _glyph_element = crate::approximations::GlyphElement::new(layout, e);
        // Each element is a layer of the recording, named after it (#1815) and identified by its
        // id: the same layer on every page of a series, whatever other elements draw there.
        // One drawn within the page's drawing is in its layer already.
        if within.is_none() {
            pm.layer_with_id(if e.name.trim().is_empty() { e.kind.code() } else { &e.name }, u64::from(e.id));
        }
        // Its soft shadow (#3458) just under it and its background, over what is lower, on the
        // whole page only: an element drawn alone is an SVG's picture of it, whose shadow the SVG
        // writes as a picture of its own.
        // A shape strokes its outline for its shadow and again for itself: one line, said once.
        let _one_line = (element.is_none() && e.shadow.is_some() && e.casts_shadow()).then(crate::approximations::OneLine::start);
        if element.is_none() {
            draw_shadow(&mut pm, (layout, &*maps), e, k, bounds);
        }
        // Its background under its content (#2257), on the whole page only: an element drawn
        // alone is an SVG's picture of it, whose background the SVG writes as a shape of its own.
        if element.is_none() {
            draw_background_part(&mut pm, (layout, &*maps), e, k, (f64::from(bounds.x()), f64::from(bounds.y())), Part::Under);
        }
        let (x, y, ew, eh) =
            ((e.x * k - f64::from(bounds.x())) as f32, (e.y * k - f64::from(bounds.y())) as f32, (e.w * k) as f32, (e.h * k) as f32);
        let Some(r) = Rect::from_xywh(x, y, ew.max(1.0), eh.max(1.0)) else { continue };
        // Alone, it is drawn upright: whoever asked for it turns it.
        if element.is_none()
            && let Some(degrees) = turn_of(e)
        {
            // Wholly off the page as it is turned, it draws nothing, and no legend picture is
            // waited for. In a region it is drawn wherever it is on the page, as an upright one:
            // how far its labels reach is only known by drawing it.
            if inks_page(layout, e) {
                let page = (info, env);
                let kept = (&mut *pending, wait_legends);
                draw_turned(&mut pm, layout, e, degrees, maps, page, k, bounds, record.as_deref_mut(), (kept, reads), source_error)?;
                draw_background_part(&mut pm, (layout, &*maps), e, k, (f64::from(bounds.x()), f64::from(bounds.y())), Part::Over);
            }
            continue;
        }
        match &e.kind {
            ElementKind::MapFrame { shape, sections, border_color, border_width, .. } => {
                let Some(&(_, mi, cam, fw, fh)) = frame(e.id) else {
                    placeholder(&mut pm, r, "Missing map", ppp);
                    continue;
                };
                // Each indicator with its place in the list, the middle of what its frame shows and
                // its outline, built once for the fill and the outline (#4019).
                // A frame of a local engineering drawing and one with a place on the globe show
                // nothing of each other (#1971).
                let engineering = |m: &rustgis_map::Map| m.projection == rustgis_map::Projection::Engineering;
                let here = maps.get(mi).is_some_and(engineering);
                let outlines: Vec<_> = (e.kind.extent_indicators().into_iter().enumerate())
                    .filter_map(|(n, i)| {
                        let other = frame(i.of)?;
                        let om = maps.get(other.1).filter(|om| engineering(om) == here)?;
                        let ring = frame_outline_lonlat(om, &other.2, other.3, other.4);
                        Some((n, i, om.to_lonlat(other.2.center), om.projection.is_globe(), ring))
                    })
                    .collect();
                // This frame's fills go under all its outlines, so none hides another's.
                let fills: Vec<_> = outlines.iter().filter_map(|(_, i, _, globe, ring)| Some((ring.as_slice(), *globe, i.fill?))).collect();
                let Some(map) = maps.get_mut(mi) else { continue };
                let fppp = frame_scale(ppp, fw, fh);
                let view = View { width: fw, height: fh, pixels_per_point: fppp, camera: cam, sky: false };
                // A frame shaped by a layer's polygons is cut to them as they lie on it (#3457);
                // when they can't shape it, it is drawn as its rectangle, and that is said.
                let rings = layer_rings(map, &view, shape, (e.w, e.h))
                    .and_then(|placed| placed.map_err(|why| crate::approximations::frame_shape_unmet(&why)).ok());
                let outline = match (&rings, shape) {
                    (Some(rings), _) => Drawn::Rings(rings),
                    (None, FrameShape::Layer { .. }) => Drawn::Shape(&FrameShape::Rectangle),
                    (None, shape) => Drawn::Shape(shape),
                };
                // The grid is drawn with the frame's map, before its attribution, which keeps
                // clear of the grid's labels.
                let grids: Vec<Grid> = drawn_grids(e).cloned().collect();
                let traces = section_traces(map, &cam, (fw, fh), outline, sections.iter().map(|s| &s.line), &Default::default());
                let sections: Vec<_> = sections.iter().zip(traces).filter_map(|(s, trace)| Some((s, trace.ok()?))).collect();
                let over = FrameOver {
                    grids: &grids,
                    comma: layout.decimal_comma,
                    sections: &sections,
                    fills: &fills,
                    shape: Some(outline),
                    hide_graticule: e.kind.hides_graticule(),
                    shaped_by_selection: frame::shaped_by_selection(shape),
                };
                let mut failed_source = None;
                let mut allocation_failed = false;
                let mut cut_here = false;
                let drawn = match frame_canvas(
                    map,
                    &view,
                    pm.is_recording(),
                    (&mut pending.frames, &mut cut_here),
                    over,
                    &mut failed_source,
                    &mut allocation_failed,
                    env,
                ) {
                    Ok(drawn) => drawn,
                    Err(why) => {
                        *source_error = Some(why);
                        return None;
                    }
                };
                let Some(mut frame_pm) = drawn else {
                    if allocation_failed {
                        return None;
                    }
                    if frame_requires_complete(map, &view) {
                        *source_error = failed_source_error(map, failed_source);
                        return None;
                    }
                    // Preserve upstream's best-effort page export for ordinary maps.
                    continue;
                };
                // A frame whose vectors grew past the budget, or would take the page past it, is
                // drawn as a picture instead.
                let too_large =
                    frame_pm.overflowed() || pm.recorded_cost().saturating_add(frame_pm.recorded_cost()) > crate::vector::max_cost();
                if frame_pm.is_recording() && too_large {
                    match frame_canvas(
                        map,
                        &view,
                        false,
                        (&mut pending.frames, &mut cut_here),
                        over,
                        &mut None,
                        &mut allocation_failed,
                        env,
                    ) {
                        Ok(Some(pixels)) => {
                            frame_pm = pixels;
                            if let Some(list) = record.as_deref_mut() {
                                list.push((e.id, e.name.clone()));
                            }
                        }
                        Ok(None) if allocation_failed => return None,
                        Ok(None) => {}
                        Err(why) => {
                            *source_error = Some(why);
                            return None;
                        }
                    }
                }
                // Its credits' ends cut off, for an export to say ([`cut_credits`]).
                if cut_here {
                    credit_cut(e.id, &e.name, &layout.name);
                }
                // The extent indicators, in order, a later one over an earlier one.
                let mut numbers = Vec::new();
                for (n, i, middle, from_globe, ring) in &outlines {
                    if let Some(map) = maps.get(mi) {
                        outline_lonlat(&mut frame_pm, map, &view, ring, *from_globe, i.color, i.width as f32);
                        // Its number's place, for an outline there is (a frame showing the
                        // whole globe has none): the middle of what that frame shows.
                        let middle = middle.filter(|_| ring.iter().any(Option::is_some));
                        if e.kind.numbers_extents()
                            && let Some(at) = middle.and_then(|c| place_lonlat(map, &view, c, ring, *from_globe))
                        {
                            numbers.push((n + 1, i.color, at));
                        }
                    }
                }
                // Whole pixels, so the clipped image and its outline line up.
                let (x0, y0) = (x.round(), y.round());
                let r = Rect::from_xywh(x0, y0, ew.max(1.0), eh.max(1.0)).unwrap_or(r);
                let path = shape_path(outline, r);
                let up = (ppp / fppp) as f32;
                // A shaped frame's mask, of the frame's own size: it cuts a frame drawn as pixels,
                // and says which numbers are on the frame.
                let mask = if !outline.is_box()
                    && (!frame_pm.is_recording() || !numbers.is_empty())
                    && let Some(p) =
                        path.as_ref().and_then(|p| p.clone().transform(Transform::from_translate(-x0, -y0).post_scale(1.0 / up, 1.0 / up)))
                    && let Some(mut m) = Mask::new(frame_pm.width(), frame_pm.height())
                {
                    m.fill_path(&p, FillRule::Winding, true, Transform::identity());
                    Some(m)
                } else {
                    None
                };
                // Their numbers (#3394), over every outline so none crosses one: each in its
                // outline's colour, where its middle is on this frame, inside its shape. A clear
                // colour draws none, as it draws no outline, rather than a halo alone.
                let (cw, ch) = (frame_pm.width(), frame_pm.height());
                let size = EXTENT_NUMBER_SIZE * 1.33 * fppp as f32;
                // Numbers that would fall on one another (outlines with one centre) are set apart
                // in a row there, so each outline keeps one that can be told apart (#3528); a row
                // the frame can't hold whole isn't used. A clear outline, or one whose middle is
                // off the frame (inside its shape), has no number and no place in a row.
                let on = |at| on_frame(mask.as_ref(), (cw, ch), at);
                let drawn: Vec<_> = numbers.into_iter().filter(|&(_, color, was)| color.a() > 0 && on(was)).collect();
                // A row place fits where the number's whole width is on the frame, not only its centre.
                let fits = |(x, y): (f32, f32)| on((x, y)) && on((x - 0.6 * size, y)) && on((x + 0.6 * size, y));
                let apart = set_apart(&drawn.iter().map(|n| n.2).collect::<Vec<_>>(), size, fits);
                for ((n, color, _), (nx, ny)) in drawn.into_iter().zip(apart) {
                    text::text_at(&mut frame_pm, &n.to_string(), nx, ny, size, color, true, text::Align::Center, true);
                }
                if !frame_pm.is_recording()
                    && let Some(m) = &mask
                {
                    frame_pm.pixels().apply_mask(m);
                }
                // Grid labels outside the frame go on the page, past its border (#3847). Their halos
                // are painted here, under the frame's picture, so every grid's halo goes before any
                // grid's letters, inside the frame or outside it (#4359).
                let mut taken = Taken::default();
                let push = if border_color.0[3] > 0 { (border_width.max(0.0) * ppp / 2.0) as f32 } else { 0.0 };
                let mut outside_plans = Vec::new();
                for g in grids.iter().filter(|g| g.labels_outside()) {
                    if let Some(map) = maps.get(mi)
                        && let size = ((fw * ppp) as f32, (fh * ppp) as f32)
                        && let Some(plan) =
                            plan_grid(size, map, &View { pixels_per_point: ppp, ..view }, g, layout.decimal_comma, &mut taken)
                    {
                        // The frame's top left on the page's pixels (`x0` and `y0` are on this canvas,
                        // which holds a part of the page that starts at `bounds`).
                        let at = (x0 + bounds.x() as f32, y0 + bounds.y() as f32);
                        let page = ((layout.width * k) as f32, (layout.height * k) as f32);
                        if plan
                            .outside_reach(at, push)
                            .is_some_and(|[l, t, r, b]| l < -0.5 || t < -0.5 || r > page.0 + 0.5 || b > page.1 + 0.5)
                        {
                            crate::approximations::grid_labels_cut(format!(
                                "\"{}\" ({}) in \"{}\"",
                                notice_cut(&e.name),
                                e.id,
                                notice_cut(&layout.name)
                            ));
                        }
                        // A wide halo reaches back over the frame's edge: under its picture, it
                        // covers no letter of a grid inside it.
                        plan.paint_outside(&mut pm, (x0, y0), push, true);
                        outside_plans.push(plan);
                    }
                }
                let place = Transform::from_row(up, 0.0, 0.0, up, x0, y0);
                if frame_pm.is_recording() {
                    // Kept as vectors, cut to the frame (its paths reach past it).
                    let clip =
                        path.clone().map(|p| crate::vector::Clip { path: p, rule: FillRule::Winding, transform: Transform::identity() });
                    pm.place(frame_pm, place, 1.0, rustgis_map::effects::Blend::Normal, clip);
                } else {
                    pm.draw_pixmap(
                        0,
                        0,
                        frame_pm.pixmap().as_ref(),
                        &PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() },
                        place,
                        None,
                    );
                }
                // Its border along its shape (#2557); a width of 0 or a clear colour draws none.
                // Polygons' rings have none along the box, where they go on past it (#3457).
                let border = match outline {
                    Drawn::Rings(rings) => rings_border(rings, r),
                    _ => path,
                };
                if let Some(p) = &border
                    && *border_width > 0.0
                    && border_color.0[3] > 0
                {
                    pm.stroke_path(
                        p,
                        &paint(*border_color, 1.0),
                        &Stroke { width: *border_width as f32 * ppp as f32, ..Stroke::default() },
                        Transform::identity(),
                        None,
                    );
                }
                // Their letters, over the frame and their halos.
                outside_plans.iter().for_each(|p| p.paint_outside(&mut pm, (x0, y0), push, false));
            }
            ElementKind::NorthArrow { frame: f, style, fill, outline, font, font_name, halo, svg } => {
                // Turned with its frame's map.
                let bearing = frame(*f).map_or(0.0, |fr| fr.2.bearing);
                // The user's own SVG replaces the whole box, the `N` too; one that can't be drawn
                // (the command refuses it, a saved file may hold it) leaves the arrow.
                if let Some(img) = svg.as_ref().and_then(|t| crate::picture::north_svg(t, *fill, *outline).ok()) {
                    // Drawn from a picture, not vectors: a PDF or SVG records it as one, and a page
                    // that enlarges it draws it soft. Said in one notice of each kind, naming the arrows.
                    let enlarged = !pm.is_recording() && north::north_svg_scale(r, &img) > 1.0;
                    // Said only of an arrow that can reach the page: one wholly off it draws nothing.
                    if (pm.is_recording() || enlarged) && north::may_show((e.x, e.y, e.w, e.h), (layout.width, layout.height)) {
                        crate::approximations::north_svg_picture(
                            format!("\"{}\" ({}) in layout '{}'", notice_cut(&e.name), e.id, notice_cut(&layout.name)),
                            enlarged,
                        );
                    }
                    draw_north_svg(&mut pm, r, &img, bearing);
                } else {
                    let face = text_style(true, false, *font, font_name.as_deref(), TextAlign::Center, 0.0).face;
                    north_arrow(&mut pm, r, *style, *fill, *outline, face, *halo, ppp, bearing)
                }
            }
            ElementKind::ScaleBar { frame: f, color, fill, .. } => {
                if let Some(&(_, mi, cam, _, _)) = frame(*f)
                    && let Some(map) = maps.get(mi)
                    && let Some(bar) = BarOptions::of(&e.kind)
                {
                    scale_bar(&mut pm, r, map.ground_res_at(&cam), &bar, (*color, *fill), ppp, layout.decimal_comma);
                }
            }
            ElementKind::Legend {
                frame: f,
                title,
                all_classes,
                hide_other,
                show_no_data,
                exclude,
                layer_order,
                column_breaks,
                one_row,
                columns,
                labels,
                color,
                text_size,
                fit,
                show_layer_names,
                class_labels,
                hidden_classes,
                headings,
                class_details,
                patches,
                show_counts,
                subtitle,
                sizes,
                patch_width,
                patch_height,
                patch_shape,
                line_patch,
                scaling,
                wrap_width,
                font,
                font_name,
                styles,
                halo,
            } => {
                if let Some(&(_, mi, cam, ..)) = frame(*f)
                    && let Some(map) = maps.get(mi)
                {
                    let drawn = (!*all_classes).then(|| {
                        shown
                            .iter()
                            .find(|(id, no_data, _)| id == f && no_data == show_no_data)
                            .map(|(_, _, v)| v.as_slice())
                            .unwrap_or(&[])
                    });
                    let scale = map.ground_res_at(&cam) / rustgis_geom::PIXEL_M;
                    // A legend wholly off the canvas (off the page, or outside the element asked
                    // for) shows none of its pictures: nothing to wait for or to be missing. A turned
                    // one drawn alone to be placed shows them only when its box is on the page,
                    // whatever else of it reaches there.
                    let on_canvas = (element.is_some() && turn_of(e).is_none()) || on_page(layout, e);
                    // The export's legend clock starts at the first picture actually on its way,
                    // not at the first legend drawn: a ready legend leaves the budget untouched.
                    if wait_legends && on_canvas && tile_legends_pending(map, scale, exclude) {
                        wait_for_tile_legends(map, scale, exclude, legend_deadline())?;
                    }
                    let size = legend_size(*text_size);
                    let names = show_layer_names.shown();
                    let opts = LegendOptions {
                        show_no_data: *show_no_data,
                        hide_other: *hide_other,
                        names,
                        exclude,
                        layer_order,
                        column_breaks,
                        one_row: *one_row,
                        labels,
                        class_labels,
                        hidden_classes,
                        patches,
                        counts: show_counts.shown().then(|| Counts {
                            env,
                            streamed: counted.iter().find(|(id, _)| *id == e.id).map_or(&[][..], |(_, c)| c.as_slice()),
                            framed: true,
                        }),
                        scale,
                        size,
                        text_size: *text_size,
                        sizes: *sizes,
                        patch: Patch {
                            shape: patch_shape.kept(),
                            line: line_patch.kept(),
                            scaling: scaling.kept(),
                            paper: paper_under(layout, e),
                            ..Patch::new(*patch_width, *patch_height)
                        },
                        wrap: *wrap_width,
                        face: legend_face(*font, font_name.as_deref()),
                        styles: *styles,
                        halo: *halo,
                    };
                    // Whether a picture was still on its way when the rows were made: the very lookup
                    // that drew the legend, not an earlier one a retry or an eviction could outdate.
                    let ink = color.unwrap_or(INK);
                    let rows = (&headings.list[..], Some(class_details));
                    let (missing, fitted) = legend_headed(
                        &mut pm,
                        r,
                        map,
                        ((title, subtitle), *columns, *fit, rows),
                        drawn,
                        opts,
                        ink,
                        ppp,
                        layout.decimal_comma,
                    );
                    let missing = missing && on_canvas;
                    pending.legends |= missing;
                    // One leaving rows out, for an export to say ([`unfitted_legends`]).
                    if let Some(f) = fitted.filter(|f| on_canvas && !f.fits()) {
                        unfitted((e.id, &e.name), *fit, &f);
                    }
                    // An export's page drawn without a picture stays incomplete, whenever the
                    // picture lands after (see `finish_legends`).
                    if missing && wait_legends && LEGEND_BUDGET.get().is_some() {
                        LEGEND_MISSING.set(true);
                    }
                }
            }
            ElementKind::Colorbar { frame: f, layer, title, orientation, ticks, tick_side, reverse, color, text_size, decimals } => {
                let scale = frame(*f)
                    .and_then(|fr| maps.get(fr.1))
                    .and_then(|m| rustgis_map::layout::colorbar_layer(m, layer.as_deref()))
                    .and_then(rustgis_map::layout::colorbar_scale);
                match scale {
                    Some(sc) => colorbar(
                        &mut pm,
                        r,
                        &sc,
                        &Bar {
                            title,
                            orientation: *orientation,
                            ticks: *ticks,
                            side: *tick_side,
                            reverse: *reverse,
                            comma: layout.decimal_comma,
                            ink: color.unwrap_or(INK),
                            text_pt: *text_size,
                            decimals: *decimals,
                        },
                        ppp,
                    ),
                    None => placeholder(&mut pm, r, "Colorbar", ppp),
                }
            }
            ElementKind::Text {
                text: t,
                size,
                color,
                bold,
                italic,
                align,
                justify,
                letter_spacing,
                font,
                font_name,
                rotation,
                wrap,
                valign,
                line_spacing,
                case,
                halo,
                outline,
                fill,
                markup,
                literal,
                flow_polygon,
            } => {
                let first = layout.first_frame().and_then(frame);
                let style = text_style(*bold, *italic, *font, font_name.as_deref(), *align, *letter_spacing)
                    .with_block(*valign, *line_spacing)
                    .justified(*justify);
                // Its marks read (#5198), its tokens filled in, then its case, then its wrap, and
                // the lines it spreads ([`drawn_text`]).
                let filled = |t: &str| {
                    if *literal { t.to_string() } else { expand(t, layout, info, first.and_then(|f| maps.get(f.1).map(|m| (m, f.2)))) }
                };
                let drawn = drawn_text(t, *markup, filled, *case, *wrap && flow_polygon.is_none(), e.w, *size, style);
                let words = drawn.words();
                let look = TextLook { halo: *halo, outline: *outline, fill: *fill };
                if flow_polygon.is_some() {
                    let plan = polygon_flow::compose(drawn, e, *size, style);
                    let paint = |c: &mut Canvas, r: Rect, scale: f64| {
                        let mm = |d: f64| (d * k * scale) as f32;
                        let blocks = plan.pieces.iter().filter_map(|piece| {
                            let (x, y, w, h) = piece.rect;
                            let at = Rect::from_xywh(r.x() + mm(x), r.y() + mm(y), mm(w), mm(h))?;
                            Some((at, piece.drawn.words()))
                        });
                        text_blocks(c, blocks, *size as f32, *color, look, plan.style, ppp * scale);
                    };
                    if *rotation == 0. {
                        paint(&mut pm, r, 1.)
                    } else if let Some(area) = Rect::from_xywh(0., 0., r.width(), r.height()) {
                        draw_turned_box(&mut pm, r, *rotation as f32, area, paint);
                    }
                } else if *rotation == 0.0 {
                    text_block(&mut pm, r, words, *size as f32, *color, look, style, ppp);
                } else if let Some(area) = text_area(r, words, *size as f32, style, ppp) {
                    // Room for its halo and its outline, which may reach farther than the margin
                    // round its letters.
                    let ink = marked::halo_ink(*color, drawn.looks.iter().flatten().map(|(_, look)| look.color));
                    let halo_reach = halo.drawn(ink).map_or(0.0, |(_, w)| text::halo_reach(w as f32));
                    let reach = halo_reach.max(look.outline_width() / 2.0) * 1.33 * ppp as f32;
                    let area = area.outset(reach, reach).unwrap_or(area);
                    draw_turned_box(&mut pm, r, *rotation as f32, area, |c, r, k| {
                        text_block(c, r, words, *size as f32, *color, look, style, ppp * k)
                    });
                }
            }
            ElementKind::Picture { image, source, clip, radius } => {
                let cut = (*clip, (*radius * k) as f32);
                let drawn = match crate::picture::decoded(image) {
                    // In its box as it is given, not as it is drawn at least a pixel across.
                    Some(img) => draw_picture(&mut pm, (x, y, ew, eh), &img, cut),
                    None => draw_cut_picture_box(&mut pm, r, source.as_deref(), ppp, cut),
                };
                if !drawn {
                    let name = if e.name.trim().is_empty() { e.kind.code() } else { &e.name };
                    crate::approximations::cut_picture_left_out(&format!("layout {:?}, {name} ({})", layout.name, e.id));
                }
                // A cut picture's outline goes along its shape over its image (#5200), on the
                // whole page only, as its background does.
                if element.is_none() {
                    draw_background_part(&mut pm, (layout, &*maps), e, k, (f64::from(bounds.x()), f64::from(bounds.y())), Part::Over);
                }
            }
            ElementKind::Table {
                frame: f,
                layer,
                rows,
                color,
                fields,
                text_size,
                header,
                sort,
                descending,
                selected_only,
                in_frame_only,
            } => {
                // Its rows are read at the frame's scale and on this page, as the frame draws them.
                let shown = frame(*f).and_then(|&(_, mi, cam, fw, fh)| {
                    let m = maps.get(mi)?;
                    let shown = m.layer_by_name(layer)?;
                    let on_frame = frame_style_env(m, &cam, env);
                    let in_frame = match layout.element(*f).map(|e| &e.kind) {
                        Some(ElementKind::MapFrame { shape, .. }) if *in_frame_only => {
                            Some(rows_in_frame(m, shown, &cam, (fw, fh), shape, &on_frame))
                        }
                        _ => None,
                    };
                    Some((shown, on_frame, in_frame))
                });
                match shown {
                    Some((shown, on_frame, in_frame)) => {
                        let listed = TableRows {
                            sort: sort.as_deref(),
                            descending: *descending,
                            selected_only: *selected_only,
                            shown: in_frame.as_deref(),
                        };
                        let look = TableLook { rows: *rows, fields, text_size: *text_size, header: *header, listed };
                        table(&mut pm, r, (shown, &on_frame), look, *color, ppp)
                    }
                    None => placeholder(&mut pm, r, "Table", ppp),
                }
            }
            ElementKind::Chart { frame: f, layer, color, .. } => {
                // Coloured by classes, its bars read their features' colours at the frame's scale
                // and on this page, as the frame draws them.
                let data = frame(*f).and_then(|&(_, mi, cam, _, _)| {
                    let m = maps.get(mi)?;
                    e.kind.chart_data_of(m.layer_by_name(layer)?, &frame_style_env(m, &cam, env))
                });
                match data {
                    Some(data) => {
                        drawn_chart(e.id, &data);
                        let look = ChartLook { paper: paper_under(layout, e), ..e.kind.chart_drawn_look(&data).unwrap_or_default() };
                        chart(&mut pm, r, &data, &look, color.unwrap_or(INK), ppp, layout.decimal_comma)
                    }
                    None => placeholder(&mut pm, r, "Chart", ppp),
                }
            }
            ElementKind::Profile(p) => {
                let read = profile_samples(layout, maps, p);
                pending.profiles.extend(profile_note(e, &read));
                match read {
                    Ok((samples, section)) => {
                        draw_profile(&mut pm, r, p, (&samples, &section), layout.decimal_comma, paper_under(layout, e), ppp)
                    }
                    Err(_) => placeholder(&mut pm, r, "Profile", ppp),
                }
            }
            ElementKind::Bivariate(key) => match frame(key.frame).and_then(|fr| maps.get(fr.1)).and_then(|m| bivariate_shown(m, key)) {
                Some(grid) => {
                    let counts = reads.classes.iter().find(|(id, _)| *id == e.id);
                    let shares = counts.map(|(_, counts)| grid.shares(counts)).unwrap_or_default();
                    bivariate(&mut pm, r, (key, &grid), (&shares, layout.decimal_comma), paper_under(layout, e), ppp as f32);
                }
                None => placeholder(&mut pm, r, "Bivariate Key", ppp),
            },
            ElementKind::Rectangle { fill, outline, width, radius, dash } => {
                draw_rectangle(&mut pm, r, (*fill, *outline, *width, *radius, dash.as_ref()), ppp, Transform::identity());
            }
            ElementKind::Ellipse { fill, outline, width, dash } => {
                draw_ellipse(&mut pm, r, (*fill, *outline, *width, dash.as_ref()), ppp, Transform::identity());
            }
            ElementKind::Line { color, width, head, dash, points, .. } if !points.is_empty() => {
                let at = (r.x().into(), r.y().into(), r.width().into(), r.height().into());
                let c = rustgis_map::layout::curve_drawn(points, at, ppp * PT_PER_MM, *width, *head);
                let px = |(x, y): (f64, f64)| (x as f32, y as f32);
                let stroke_w = ((*width as f32) * ppp as f32).max(0.5);
                let mut pb = PathBuilder::new();
                for (i, p) in c.shaft.iter().enumerate() {
                    let (x, y) = px(*p);
                    if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
                }
                if let Some(p) = pb.finish() {
                    let stroke = Stroke { width: stroke_w, line_join: tiny_skia::LineJoin::Round, ..Stroke::default() };
                    let stroke = dashed(stroke, dash.as_ref(), ppp, &p);
                    pm.stroke_path(&p, &paint(*color, 1.0), &stroke, Transform::identity(), None);
                }
                let head_len = c.head_len as f32;
                for (tip, way) in c.heads {
                    arrow_head(&mut pm, px(tip), px(way), (head_len, (head_len * 0.45).max(stroke_w)), *color);
                }
            }
            ElementKind::Line { color, width, dir, head, dash, .. } => {
                let [(x0, y0), (x1, y1)] = dir.ends((r.x().into(), r.y().into(), r.width().into(), r.height().into()));
                let (a, b) = ((x0 as f32, y0 as f32), (x1 as f32, y1 as f32));
                let stroke_w = ((*width as f32) * ppp as f32).max(0.5);
                let (at_start, at_end) = (matches!(head, LineHead::Start | LineHead::Both), matches!(head, LineHead::End | LineHead::Both));
                let len = (b.0 - a.0).hypot(b.1 - a.1);
                // A head grows with the line's width, but never past 40% of the line.
                let heads = u8::from(at_start) + u8::from(at_end);
                let head_len = if heads == 0 || len <= 0.0 {
                    0.0
                } else {
                    ((6.0 + 2.5 * *width as f32) * ppp as f32).min(len * 0.4 / f32::from(heads))
                };
                let (ux, uy) = if len > 0.0 { ((b.0 - a.0) / len, (b.1 - a.1) / len) } else { (1.0, 0.0) };
                // The shaft stops inside each head, so its square end doesn't poke through the tip.
                let inset = head_len * 0.8;
                let (s0, s1) = (
                    if at_start { (a.0 + ux * inset, a.1 + uy * inset) } else { a },
                    if at_end { (b.0 - ux * inset, b.1 - uy * inset) } else { b },
                );
                let mut pb = PathBuilder::new();
                pb.move_to(s0.0, s0.1);
                pb.line_to(s1.0, s1.1);
                if let Some(p) = pb.finish() {
                    // Only the shaft is dashed: the heads below are filled.
                    let stroke = dashed(Stroke { width: stroke_w, ..Stroke::default() }, dash.as_ref(), ppp, &p);
                    pm.stroke_path(&p, &paint(*color, 1.0), &stroke, Transform::identity(), None);
                }
                // Each head: a filled triangle, its tip on the line's end.
                let half = (head_len * 0.45).max(stroke_w);
                for (tip, (dx, dy)) in [(at_start, a, (-ux, -uy)), (at_end, b, (ux, uy))].into_iter().filter(|h| h.0).map(|h| (h.1, h.2)) {
                    arrow_head(&mut pm, tip, (dx, dy), (head_len, half), *color);
                }
            }
        }
    }
    pm.layer(None);
    (!pm.allocation_failed()).then_some(pm)
}

/// An arrow's head: a filled triangle, its tip at `tip` and pointing along `(dx, dy)` (a unit
/// vector), `length` long and `half` wide on either side.
fn arrow_head(pm: &mut Canvas, tip: (f32, f32), (dx, dy): (f32, f32), (length, half): (f32, f32), color: Rgba) {
    let base = (tip.0 - dx * length, tip.1 - dy * length);
    let mut pb = PathBuilder::new();
    pb.move_to(tip.0, tip.1);
    pb.line_to(base.0 - dy * half, base.1 + dx * half);
    pb.line_to(base.0 + dy * half, base.1 - dx * half);
    pb.close();
    if let Some(p) = pb.finish() {
        pm.fill_path(&p, &paint(color, 1.0), FillRule::Winding, Transform::identity(), None);
    }
}

/// `stroke` dashed along `path` by an element's pattern (points, at `ppp` pixels a point), as a
/// line layer's stroke is ([`crate::dash_steps`]): solid when it has none, or when the pattern is
/// under a pixel a round or would cut the path into too many dashes, which is counted as a line
/// layer's is ([`crate::approximations::dashes_drawn_solid`]) and said with the page.
fn dashed(stroke: Stroke, dash: Option<&rustgis_map::symbology::Dash>, ppp: f64, path: &tiny_skia::Path) -> Stroke {
    let asked = dash.is_some();
    let dash = dash.and_then(|d| crate::dash_steps(d, ppp as f32, path)).and_then(|steps| tiny_skia::StrokeDash::new(steps, 0.0));
    if asked && dash.is_none() {
        crate::approximations::dashes_drawn_solid();
    }
    Stroke { dash, ..stroke }
}

/// A rectangle element in `r`, `ppp` pixels to a point, through `t`: its fill, its corners rounded
/// by `radius` millimetres, and its outline `width` points wide, dashed by `dash`.
fn draw_rectangle(
    pm: &mut Canvas,
    r: Rect,
    (fill, outline, width, radius, dash): (Rgba, Rgba, f64, f64, Option<&rustgis_map::symbology::Dash>),
    ppp: f64,
    t: Transform,
) {
    // Square corners filled as before, so an existing layout draws to the same pixels.
    let rounded = rounded_rect(r, (radius * PT_PER_MM * ppp) as f32);
    match &rounded {
        Some(p) => pm.fill_path(p, &paint(fill, 1.0), FillRule::Winding, t, None),
        None => pm.fill_rect(r, &paint(fill, 1.0), t, None),
    }
    let p = rounded.unwrap_or_else(|| PathBuilder::from_rect(r));
    if width > 0.0 {
        let stroke = dashed(Stroke { width: (width as f32) * ppp as f32, ..Stroke::default() }, dash, ppp, &p);
        pm.stroke_path(&p, &paint(outline, 1.0), &stroke, t, None);
    }
}

/// An ellipse element filling `r`, `ppp` pixels to a point, through `t`: its fill, and its outline
/// `width` points wide, dashed by `dash`.
fn draw_ellipse(
    pm: &mut Canvas,
    r: Rect,
    (fill, outline, width, dash): (Rgba, Rgba, f64, Option<&rustgis_map::symbology::Dash>),
    ppp: f64,
    t: Transform,
) {
    let Some(p) = PathBuilder::from_oval(r) else { return };
    pm.fill_path(&p, &paint(fill, 1.0), FillRule::Winding, t, None);
    if width > 0.0 {
        let stroke = dashed(Stroke { width: (width as f32) * ppp as f32, ..Stroke::default() }, dash, ppp, &p);
        pm.stroke_path(&p, &paint(outline, 1.0), &stroke, t, None);
    }
}

/// The most pixels a millimetre a shadow drawn on a recording (a PDF) is worked out at, 300 dpi:
/// it is a picture there, scaled up past that to the page's resolution (#3458).
pub(crate) const SHADOW_RECORDED_K: f64 = 300.0 / 25.4;

/// Draws the soft shadow element `e` casts (#3458), if it has one it draws, onto `pm` before the
/// element ([`element_shadow`]), cut to the page (`bounds`, `k` pixels a millimetre). On a
/// recording it is one picture, worked out at no more than [`SHADOW_RECORDED_K`]. Past what memory
/// allows it is left out, and that is said.
fn draw_shadow(pm: &mut Canvas, page: (&Layout, &[Map]), e: &rustgis_map::layout::Element, k: f64, bounds: tiny_skia::IntRect) {
    if !e.shadow.is_some_and(|_| e.casts_shadow()) {
        return;
    }
    let sk = if pm.is_recording() { k.min(SHADOW_RECORDED_K) } else { k };
    match element_shadow(page, e, sk, (bounds, k)) {
        crate::shadow::Cast::Shadow { pixmap, x, y } => {
            let paint = PixmapPaint { quality: tiny_skia::FilterQuality::Bilinear, ..PixmapPaint::default() };
            let up = (k / sk) as f32;
            let t = if up == 1.0 { Transform::identity() } else { Transform::from_scale(up, up) };
            pm.draw_pixmap(x, y, pixmap.as_ref(), &paint, t, None);
        }
        crate::shadow::Cast::Nothing => {}
        crate::shadow::Cast::NoMemory => {
            let name = if e.name.trim().is_empty() { e.kind.code() } else { &e.name };
            crate::approximations::element_shadow_left_out(format!("layout {:?}, {name} ({})", page.0.name, e.id));
        }
    }
}

/// How far past a stroked path's corner its miter may reach, in half widths: tiny-skia's default
/// miter limit, which [`Stroke::default`] strokes with.
const MITER_LIMIT: f64 = 4.0;

/// How far an outline `width` points wide reaches past a box with square corners, in points: half
/// its width, √2 times as far out at a corner, where its miter's tip is.
fn square_miter(width: f64) -> f64 {
    width.max(0.0) / 2.0 * std::f64::consts::SQRT_2
}

/// What an element casts its shadow from (#3458), as the page draws it.
enum Caster<'a> {
    /// A rectangle (with its corner radius) or an ellipse (none): its fill and outline.
    Shape { fill: Rgba, outline: Rgba, width: f64, dash: Option<&'a rustgis_map::symbology::Dash>, radius: Option<f64> },
    /// A map frame: its shape filled, and its border along it.
    Frame { rings: Option<Vec<Vec<(f64, f64)>>>, shape: &'a FrameShape, border: Option<(Rgba, f64)> },
    /// A picture's decoded image, cut to its shape (#5200) or scaled to fit its box and centred,
    /// as the page places it.
    Picture { img: std::sync::Arc<Pixmap>, clip: rustgis_map::layout::PictureClip, radius: f64 },
    /// A text's background: its box, filled and outlined, its corners rounded.
    Background(rustgis_map::layout::Background),
}

/// What element `e` casts its shadow from, the box (mm) it lies in, how far outside that box its
/// outline reaches (points: half its width, √2 times as far at a square corner's miter, 4 times,
/// tiny-skia's miter limit, along a polygon frame's or a layer-shaped frame's border, whose corners
/// may be sharp) and how far it is turned (degrees clockwise, about the box's centre).
/// `None` when it draws nothing to cast from: a clear fill and no outline that shows, a picture not
/// read, a frame without its map.
fn caster<'a>(
    (layout, maps): (&Layout, &[Map]),
    e: &'a rustgis_map::layout::Element,
    sk: f64,
) -> Option<(Caster<'a>, (f64, f64, f64, f64), f64, f64)> {
    let own = (e.x, e.y, e.w, e.h);
    let turn = turn_of(e).unwrap_or(0.0);
    match &e.kind {
        ElementKind::Rectangle { fill, outline, width, dash, radius } => {
            let shape = Caster::Shape { fill: *fill, outline: *outline, width: *width, dash: dash.as_ref(), radius: Some(*radius) };
            (fill.0[3] > 0 || (*width > 0.0 && outline.0[3] > 0)).then_some((shape, own, square_miter(*width), turn))
        }
        ElementKind::Ellipse { fill, outline, width, dash } => {
            let shape = Caster::Shape { fill: *fill, outline: *outline, width: *width, dash: dash.as_ref(), radius: None };
            (fill.0[3] > 0 || (*width > 0.0 && outline.0[3] > 0)).then_some((shape, own, square_miter(*width), turn))
        }
        ElementKind::MapFrame { map, center, scale, bearing, pitch, shape, border_color, border_width, .. } => {
            // Without its map it draws a placeholder, and casts nothing.
            let m = maps.get(map_index(maps, map)?)?;
            // A frame shaped by a layer's polygons casts along their rings, as it is cut to them;
            // when they can't shape it, it is drawn as its rectangle, and casts as one. The page's
            // drawing of the frame says why.
            let rings = match shape {
                FrameShape::Layer { .. } => {
                    let camera = frame_camera(m, *center, *scale, *bearing, *pitch);
                    let view = View { width: e.w * PT_PER_MM, height: e.h * PT_PER_MM, pixels_per_point: 1.0, camera, sky: false };
                    layer_rings(m, &view, shape, (e.w, e.h)).and_then(Result::ok)
                }
                _ => None,
            };
            let border = (*border_width > 0.0 && border_color.0[3] > 0).then_some((*border_color, *border_width));
            // A polygon's or polygons' corners can be sharp; a box's, a circle's or an ellipse's can't.
            let sharp = matches!(shape, FrameShape::Polygon(_) | FrameShape::Layer { .. });
            let reach = border.map_or(0.0, |b| if sharp { b.1.max(0.0) / 2.0 * MITER_LIMIT } else { square_miter(b.1) });
            Some((Caster::Frame { rings, shape, border }, own, reach, 0.0))
        }
        ElementKind::Picture { image, clip, radius, .. } => {
            Some((Caster::Picture { img: crate::picture::decoded(image)?, clip: *clip, radius: *radius }, own, 0.0, turn))
        }
        ElementKind::Text { .. } => {
            let b = e.background?;
            let shows = b.fill.0[3] > 0 || (b.width > 0.0 && b.outline.0[3] > 0);
            let area = drawn_background_box(layout, maps, e, sk);
            shows.then_some((Caster::Background(b), area, square_miter(b.width), e.rotation()))
        }
        _ => None,
    }
}

/// Draws what `caster` casts from onto `c` in `r` (its box, `sk` pixels a millimetre) through `t`.
fn draw_caster(c: &mut Canvas, caster: &Caster, r: Rect, (sk, ppp): (f64, f64), t: Transform) {
    match caster {
        Caster::Shape { fill, outline, width, dash, radius: Some(radius) } => {
            draw_rectangle(c, r, (*fill, *outline, *width, *radius, *dash), ppp, t)
        }
        Caster::Shape { fill, outline, width, dash, radius: None } => draw_ellipse(c, r, (*fill, *outline, *width, *dash), ppp, t),
        Caster::Frame { rings, shape, border } => {
            let drawn = match (rings, shape) {
                (Some(rings), _) => Drawn::Rings(rings),
                (None, FrameShape::Layer { .. }) => Drawn::Shape(&FrameShape::Rectangle),
                (None, shape) => Drawn::Shape(shape),
            };
            // Its shape only: the page shows round a round or shaped frame.
            let path = shape_path(drawn, r);
            if let Some(p) = &path {
                c.fill_path(p, &paint(Rgba::rgb(0, 0, 0), 1.0), FillRule::Winding, t, None);
            }
            // Its border along its shape; polygons' rings have none along the box.
            let edge = match drawn {
                Drawn::Rings(rings) => rings_border(rings, r),
                _ => path,
            };
            if let (Some(p), Some((color, width))) = (&edge, border) {
                c.stroke_path(p, &paint(*color, 1.0), &Stroke { width: (*width * ppp) as f32, ..Stroke::default() }, t, None);
            }
        }
        Caster::Picture { img, clip, radius } => {
            let (iw, ih) = (img.width() as f32, img.height() as f32);
            let quality = tiny_skia::FilterQuality::Bilinear;
            if let Some((shape, path)) = picture::picture_clip_shape(r, *clip, (*radius * sk) as f32) {
                let s = (shape.width() / iw).max(shape.height() / ih);
                let (dw, dh) = (iw * s, ih * s);
                let at =
                    Transform::from_row(s, 0.0, 0.0, s, shape.x() + (shape.width() - dw) / 2.0, shape.y() + (shape.height() - dh) / 2.0);
                let pattern = tiny_skia::Pattern::new(img.as_ref().as_ref(), tiny_skia::SpreadMode::Pad, quality, 1.0, at);
                let paint = tiny_skia::Paint { shader: pattern, anti_alias: true, ..tiny_skia::Paint::default() };
                c.fill_path(&path, &paint, FillRule::Winding, t, None);
            } else {
                let s = (r.width() / iw).min(r.height() / ih);
                let (dw, dh) = (iw * s, ih * s);
                let place = Transform::from_row(s, 0.0, 0.0, s, r.x() + (r.width() - dw) / 2.0, r.y() + (r.height() - dh) / 2.0);
                let paint = PixmapPaint { quality, ..PixmapPaint::default() };
                c.draw_pixmap(0, 0, img.as_ref().as_ref(), &paint, t.pre_concat(place), None);
            }
        }
        Caster::Background(b) => {
            let path = rounded_rect(r, (b.radius * sk) as f32).unwrap_or_else(|| PathBuilder::from_rect(r));
            c.fill_path(&path, &paint(b.fill, 1.0), FillRule::Winding, t, None);
            if b.width > 0.0 {
                c.stroke_path(&path, &paint(b.outline, 1.0), &Stroke { width: (b.width * ppp) as f32, ..Stroke::default() }, t, None);
            }
        }
    }
}

/// The soft shadow element `e` of `layout` casts (#3458), worked out at `sk` pixels a millimetre
/// on the part of the page `bounds` covers (`bounds` at `k` pixels a millimetre): its shape as it
/// draws it, turned with it, moved by the offset, blurred and tinted, cut to that part of the page.
/// A rectangle's or an ellipse's fill and outline cast it, a map frame's shape and border, a
/// picture's opaque pixels and a text's background. Its place is in `sk` pixels from the corner of
/// `bounds`. Nothing when the element has no shadow or casts none.
pub(crate) fn element_shadow(
    page: (&Layout, &[Map]),
    e: &rustgis_map::layout::Element,
    sk: f64,
    (bounds, k): (tiny_skia::IntRect, f64),
) -> crate::shadow::Cast {
    use crate::shadow::{Cast, Pad};
    let Some(shadow) = e.shadow.filter(|_| e.casts_shadow()) else { return Cast::Nothing };
    let ppp = sk / PT_PER_MM;
    let s = shadow.drawn();
    // Unseen, it casts nothing, however large its picture would be.
    if s.opacity <= 0.0 || s.color.0[3] == 0 {
        return Cast::Nothing;
    }
    // What draws nothing to cast from casts nothing, however large.
    let Some((caster, (ax, ay, aw, ah), outline_reach, degrees)) = caster(page, e, sk) else { return Cast::Nothing };
    // The box it is drawn in and the page's part, in `sk` pixels from the page's corner. A map
    // frame's origin is rounded on the page's pixel grid (`k`), as `draw_page` places it, before
    // converting to `sk`, so recorded output above 300 dpi stays aligned with the frame. Every
    // caster but a picture clamps its size to a whole page pixel (`k`) before converting to `sk`,
    // as `draw_page` does; a picture keeps its unclamped box, as `draw_picture` draws it.
    let to_sk = sk / k;
    let (ex, ey) = match &caster {
        Caster::Frame { .. } => ((ax * k).round() * to_sk, (ay * k).round() * to_sk),
        _ => (ax * sk, ay * sk),
    };
    let (ew, eh) = match &caster {
        Caster::Picture { .. } => (aw * sk, ah * sk),
        _ => ((aw * k).max(1.0) * to_sk, (ah * k).max(1.0) * to_sk),
    };
    let (px0, py0) = ((f64::from(bounds.x()) * to_sk).round(), (f64::from(bounds.y()) * to_sk).round());
    let (px1, py1) = (px0 + (f64::from(bounds.width()) * to_sk).round(), py0 + (f64::from(bounds.height()) * to_sk).round());
    // Its box turned about its centre, as the page turns it.
    let (cx, cy) = (ex + ew / 2.0, ey + eh / 2.0);
    let (sin, cos) = degrees.to_radians().sin_cos();
    let corners = [(ex, ey), (ex + ew, ey), (ex + ew, ey + eh), (ex, ey + eh)].map(|(x, y)| {
        let (dx, dy) = (x - cx, y - cy);
        (cx + dx * cos - dy * sin, cy + dx * sin + dy * cos)
    });
    let fold = |f: fn(f64, f64) -> f64, pick: fn(&(f64, f64)) -> f64, start: f64| corners.iter().map(pick).fold(start, f);
    let (bx0, by0) = (fold(f64::min, |c| c.0, f64::INFINITY), fold(f64::min, |c| c.1, f64::INFINITY));
    let (bx1, by1) = (fold(f64::max, |c| c.0, f64::NEG_INFINITY), fold(f64::max, |c| c.1, f64::NEG_INFINITY));
    // Its picture: the box, its outline's reach and a pixel round it, and as far again as the
    // offset moves the shadow and its blur spreads it, so all of it that falls on the page is on it.
    // No further past the page's part than that reach either: what is drawn beyond it casts
    // nothing onto it, so a large element is worked out only round the part of it that shows.
    let reach = outline_reach * ppp + 4.0 + (s.dx.abs().max(s.dy.abs()) + 2.0 * s.blur) * sk;
    let (tx0, ty0) = ((bx0 - reach).max(px0 - reach).floor(), (by0 - reach).max(py0 - reach).floor());
    let (tx1, ty1) = ((bx1 + reach).min(px1 + reach).ceil(), (by1 + reach).min(py1 + reach).ceil());
    // Nothing of it reaches the page's part.
    if tx1 <= px0 || ty1 <= py0 || tx0 >= px1 || ty0 >= py1 {
        return Cast::Nothing;
    }
    let (tw, th) = (tx1 - tx0, ty1 - ty0);
    if !(tw.is_finite() && th.is_finite() && tw <= f64::from(u32::MAX) && th <= f64::from(u32::MAX)) {
        return Cast::NoMemory;
    }
    // The picture, and the grid about as large worked out from it, must fit what memory allows:
    // checked before the picture is made.
    if (tw as usize).saturating_mul(th as usize) > crate::shadow::picture_limit() {
        return Cast::NoMemory;
    }
    let Some(picture) = crate::shadow::try_pixmap(tw as u32, th as u32) else { return Cast::NoMemory };
    let mut c = Canvas::from_pixmap(picture);
    let t = Transform::from_rotate_at(degrees as f32, cx as f32, cy as f32).post_translate(-tx0 as f32, -ty0 as f32);
    let Some(r) = Rect::from_xywh(ex as f32, ey as f32, ew as f32, eh as f32) else { return Cast::Nothing };
    draw_caster(&mut c, &caster, r, (sk, ppp), t);
    // What of the picture is off the page's part: what is drawn there casts onto it, cut to it.
    let off = |v: f64| v.max(0.0).min(f64::from(u32::MAX)) as u32;
    let pad = Pad { left: off(px0 - tx0), top: off(py0 - ty0), right: off(tx1 - px1), bottom: off(ty1 - py1) };
    match crate::shadow::cast(&c.into_pixmap(), &s.in_points(), ppp as f32, pad) {
        Cast::Shadow { pixmap, x, y } => Cast::Shadow { pixmap, x: x + (tx0 - px0) as i32, y: y + (ty0 - py0) as i32 },
        other => other,
    }
}

/// Which part of an element's background is drawn: what goes under its content, or over it.
#[derive(Clone, Copy, PartialEq)]
enum Part {
    /// Its fill, and its outline unless it goes over.
    Under,
    /// The outline of a picture cut to a shape (#5200), which goes along the shape over the image;
    /// nothing for any other element.
    Over,
}

/// The shape a picture cut to a shape (#5200) gives its background: its clip grown by the
/// background's padding (rounded corners by as much), in `r`, its background's box grown
/// by the padding (pixels, `k` a millimetre); none for any other element.
pub(crate) fn picture_background_shape(e: &rustgis_map::layout::Element, r: Rect, k: f64) -> Option<tiny_skia::Path> {
    let (clip, radius) = e.kind.picture_clip()?;
    picture::picture_clip_shape(r, clip, (picture_background_corner(e, radius) * k) as f32).map(|(_, path)| path)
}

/// The radius, in millimetres, of the corners of a picture's background when the picture is cut
/// to a rounded rectangle of `radius` (#5200): the clip's corners grown by the padding, so the
/// ring keeps its width round them, or the background's own radius when that is larger. A clip
/// with square corners keeps the background's own.
pub(crate) fn picture_background_corner(e: &rustgis_map::layout::Element, radius: f64) -> f64 {
    let (own, padding) = e.background.map_or((0.0, 0.0), |b| (b.radius, b.padding));
    let clip = if radius > 0.0 { radius + padding } else { 0.0 };
    own.max(clip)
}

/// An element's background (#2257): its box grown by the padding, at `k` pixels a millimetre from
/// `origin` (pixels), filled, outlined when the outline has a width, its corners rounded, turned
/// about the element's centre as the element is. A picture cut to a shape (#5200) has it along its
/// shape, the fill under the image and the outline over it (`part`).
fn draw_background_part(
    pm: &mut Canvas,
    (layout, maps): (&Layout, &[Map]),
    e: &rustgis_map::layout::Element,
    k: f64,
    origin: (f64, f64),
    part: Part,
) {
    let Some(b) = e.background else { return };
    let (bx, by, bw, bh) = drawn_background_box(layout, maps, e, k);
    let Some(r) =
        Rect::from_xywh((bx * k - origin.0) as f32, (by * k - origin.1) as f32, ((bw * k) as f32).max(1.0), ((bh * k) as f32).max(1.0))
    else {
        return;
    };
    let turn = Transform::from_rotate_at(e.rotation() as f32, r.x() + r.width() / 2.0, r.y() + r.height() / 2.0);
    let shaped = picture_background_shape(e, r, k);
    if part == Part::Over && shaped.is_none() {
        return;
    }
    let over = shaped.is_some();
    let path = shaped.unwrap_or_else(|| rounded_rect(r, (b.radius * k) as f32).unwrap_or_else(|| PathBuilder::from_rect(r)));
    if part == Part::Under {
        pm.fill_path(&path, &paint(b.fill, 1.0), FillRule::Winding, turn, None);
    }
    if b.width > 0.0 && (part == Part::Over) == over {
        let stroke = Stroke { width: (b.width * k / PT_PER_MM) as f32, ..Stroke::default() };
        pm.stroke_path(&path, &paint(b.outline, 1.0), &stroke, turn, None);
    }
}

/// A rectangle with its corners rounded by `rad` pixels (at most half its shorter side), each a
/// quarter circle drawn as a cubic; `None` for square corners, drawn as the plain rectangle.
pub(crate) fn rounded_rect(r: tiny_skia::Rect, rad: f32) -> Option<tiny_skia::Path> {
    let rad = rad.min(r.width() / 2.0).min(r.height() / 2.0);
    if rad.is_nan() || rad <= 0.0 {
        return None;
    }
    // The control points' distance that makes a cubic a quarter circle.
    let c = rad * 0.552_284_8;
    let (l, t, rt, b) = (r.left(), r.top(), r.right(), r.bottom());
    let mut pb = PathBuilder::new();
    pb.move_to(l + rad, t);
    pb.line_to(rt - rad, t);
    pb.cubic_to(rt - rad + c, t, rt, t + rad - c, rt, t + rad);
    pb.line_to(rt, b - rad);
    pb.cubic_to(rt, b - rad + c, rt - rad + c, b, rt - rad, b);
    pb.line_to(l + rad, b);
    pb.cubic_to(l + rad - c, b, l, b - rad + c, l, b - rad);
    pb.line_to(l, t + rad);
    pb.cubic_to(l, t + rad - c, l + rad - c, t, l + rad, t);
    pb.close();
    pb.finish()
}

/// A number as printed with a decimal comma when `comma` (`0.05` to `0,05`, `6,300,000` to
/// `6.300.000`): its points and commas swapped.
fn decimal(s: String, comma: bool) -> String {
    if !comma {
        return s;
    }
    s.chars()
        .map(|c| match c {
            '.' => ',',
            ',' => '.',
            c => c,
        })
        .collect()
}

/// What the page shows under element `e`: its paper, and the element's background over that.
fn paper_under(layout: &Layout, e: &rustgis_map::layout::Element) -> Rgba {
    let paper = layout.paper.unwrap_or(Rgba::rgb(0xFF, 0xFF, 0xFF));
    e.background.as_ref().map_or(paper, |b| paper.lerp(b.fill.with_alpha(255), f64::from(b.fill.a()) / 255.0))
}

/// A grey box with `label` in it, where a frame's map can't be drawn.
fn placeholder(pm: &mut Canvas, r: Rect, label: &str, ppp: f64) {
    pm.fill_rect(r, &paint(Rgba::rgb(0xF0, 0xF1, 0xF3), 1.0), Transform::identity(), None);
    let p = PathBuilder::from_rect(r);
    pm.stroke_path(
        &p,
        &paint(Rgba::rgb(0xA0, 0xA4, 0xAA), 1.0),
        &Stroke { width: ppp as f32, ..Stroke::default() },
        Transform::identity(),
        None,
    );
    text::text_at(
        pm,
        label,
        r.x() + r.width() / 2.0,
        r.y() + r.height() / 2.0,
        10.0 * 1.33 * ppp as f32,
        Rgba::rgb(0x70, 0x74, 0x7A),
        false,
        text::Align::Center,
        false,
    );
}

/// Fills `pts` with `fill` and outlines it with `outline`.
fn shape(pm: &mut Canvas, pts: &[(f32, f32)], fill: Rgba, outline: Rgba, width: f32) {
    let mut pb = PathBuilder::new();
    for (i, (x, y)) in pts.iter().enumerate() {
        if i == 0 { pb.move_to(*x, *y) } else { pb.line_to(*x, *y) }
    }
    pb.close();
    if let Some(p) = pb.finish() {
        pm.fill_path(&p, &paint(fill, 1.0), FillRule::Winding, Transform::identity(), None);
        pm.stroke_path(&p, &paint(outline, 1.0), &Stroke { width, ..Stroke::default() }, Transform::identity(), None);
    }
}

/// A box filled with `colour`; none where it has no size.
fn fill(pm: &mut Canvas, colour: Rgba, x: f32, y: f32, w: f32, h: f32) {
    if let Some(b) = Rect::from_xywh(x, y, w, h) {
        pm.fill_rect(b, &paint(colour, 1.0), Transform::identity(), None);
    }
}

/// The first map a frame calls `name` ([`rustgis_map::Map::is_called`]); a missing reference renders no map.
pub fn map_index(maps: &[rustgis_map::Map], name: &str) -> Option<usize> {
    maps.iter().position(|map| map.is_called(name))
}

/// Pages of one text each with none of the block settings, in the combinations main draws: each
/// alignment, wrapped or not, turned 0, 90, -90 or 33 degrees, spaced 0 or 3 points (bold, and
/// italic when turned 33), in a box that holds its lines and one that cuts them; and two texts
/// across the page's right and bottom edges.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn plain_text_pages() -> Vec<Layout> {
    let text = "Population counts\nfrom the 2020 census; boundaries simplified for print\nPage {page} of {pages}";
    let page = |at: (f64, f64, f64, f64), f: &dyn Fn(&mut ElementKind)| {
        let mut l = Layout::new("Plain", 120.0, 80.0);
        let mut kind = ElementKind::text(text, 11.0, Rgba::rgb(0, 0, 0), false);
        f(&mut kind);
        l.add("Note", at, kind);
        l
    };
    let mut pages = Vec::new();
    for align in TextAlign::ALL {
        for wrap in [false, true] {
            for turn in [0.0, 90.0, -90.0, 33.0] {
                for spacing in [0.0, 3.0] {
                    for h in [40.0, 9.0] {
                        pages.push(page((10.0, 10.0, 60.0, h), &|k| {
                            if let ElementKind::Text { align: a, wrap: w, rotation, letter_spacing, italic, bold, .. } = k {
                                (*a, *w, *rotation, *letter_spacing) = (align, wrap, turn, spacing);
                                (*italic, *bold) = (turn == 33.0, spacing > 0.0);
                            }
                        }));
                    }
                }
            }
        }
    }
    pages.push(page((90.0, 10.0, 60.0, 30.0), &|_| {}));
    pages.push(page((10.0, 74.0, 60.0, 30.0), &|_| {}));
    pages
}

/// The map `"Pins"` the legend pin pages key: polygons `"Parks"` in one symbol, points `"Sites"` in
/// Unique Values (12 classes, `c0` drawn at 30 points, and a feature of another value), lines
/// `"Roads"` in one dashed symbol, polygons `"Zones"` in Unique Values (5 classes, one with a
/// 60-character label) and points `"Counts"` in Graduated Colors with a feature without a number,
/// so a legend that shows no-data rows has one. One feature per class near (0, 0), so a legend of
/// what the frame draws has rows.
#[cfg(all(test, not(target_arch = "wasm32")))]
fn legend_pin_map() -> Map {
    use rustgis_data::{Dataset, Field, FieldType, Geometry, Value};
    use rustgis_map::{Renderer, Symbol};
    let square = |x: f64, y: f64| {
        Some(Geometry::Polygon(vec![vec![
            [(0.0, 0.0), (0.02, 0.0), (0.02, 0.02), (0.0, 0.02), (0.0, 0.0)].map(|(dx, dy)| Coord::new(x + dx, y + dy)).to_vec(),
        ]]))
    };
    let unique = |classes: Vec<(String, Symbol)>, other: Symbol, class_labels: BTreeMap<String, String>| Renderer::Unique {
        field: "kind".into(),
        classes,
        other,
        ramp: rustgis_map::Ramp::Ember,
        class_labels,
        other_label: None,
        class_strokes: Default::default(),
        other_strokes: Vec::new(),
        class_fills: Default::default(),
        other_fills: Vec::new(),
        expression: None,
        keep_order: false,
        off: Default::default(),
        other_off: false,
        heading: None,
    };
    let kind = || vec![Field::new("kind", FieldType::Text)];
    let mut map = Map::new("Pins");
    let mut parks = Dataset::new("Parks", GeometryType::Polygon, Vec::new());
    parks.push(square(-0.1, -0.1), Vec::new());
    map.add_dataset(parks);
    let mut sites = Dataset::new("Sites", GeometryType::Point, kind());
    let mut classes = Vec::new();
    for i in 0..12u8 {
        let mut s = Symbol::default_for(GeometryType::Point, u32::from(i));
        if i == 0 {
            s.size = 30.0;
        }
        classes.push((format!("c{i}"), s));
        sites.push(Some(Geometry::Point(Coord::new(0.01 * f64::from(i), 0.0))), vec![Value::Text(format!("c{i}"))]);
    }
    sites.push(Some(Geometry::Point(Coord::new(0.0, 0.05))), vec![Value::Text("elsewhere".into())]);
    let id = map.add_dataset(sites);
    if let Some(l) = map.layer_mut(id) {
        l.renderer = unique(classes, Symbol::default_for(GeometryType::Point, 7), BTreeMap::new());
    }
    let mut roads = Dataset::new("Roads", GeometryType::Polyline, Vec::new());
    roads.push(Some(Geometry::Line(vec![vec![Coord::new(-0.1, 0.0), Coord::new(0.1, 0.03)]])), Vec::new());
    let id = map.add_dataset(roads);
    if let Some(l) = map.layer_mut(id) {
        l.line_strokes =
            vec![rustgis_map::symbology::LineStroke { dash: rustgis_map::symbology::Dash::new(&[4.0, 2.0]), ..Default::default() }];
    }
    let mut zones = Dataset::new("Zones", GeometryType::Polygon, kind());
    let mut classes = Vec::new();
    for i in 0..5u8 {
        classes.push((format!("z{i}"), Symbol::default_for(GeometryType::Polygon, u32::from(i))));
        zones.push(square(0.03 * f64::from(i), -0.05), vec![Value::Text(format!("z{i}"))]);
    }
    let long = "Zoned for mixed residential and light commercial use (draft)";
    let id = map.add_dataset(zones);
    if let Some(l) = map.layer_mut(id) {
        l.renderer = unique(classes, Symbol::default_for(GeometryType::Polygon, 5), [("z2".to_string(), long.to_string())].into());
    }
    let mut counts = Dataset::new("Counts", GeometryType::Point, vec![Field::new("n", FieldType::Double)]);
    for v in [Value::Float(10.0), Value::Float(50.0), Value::Null] {
        counts.push(Some(Geometry::Point(Coord::new(-0.05, 0.05))), vec![v]);
    }
    let id = map.add_dataset(counts);
    if let Some(l) = map.layer_mut(id) {
        let base = Symbol::default_for(GeometryType::Point, 3);
        let method = rustgis_map::ClassMethod::EqualInterval;
        // Kept in one symbol if it can't be classed, which the pins then fail on.
        if let Ok(r) = Renderer::graduated(&l.dataset, &[], "n", 2, method, rustgis_map::Ramp::Ember, base) {
            l.renderer = r;
        }
    }
    map
}

/// Pages of one legend each with none of the fitting settings, in the combinations main draws, on
/// a 220 x 150 mm page over a hidden frame of [`legend_pin_map`], every class listed and titled
/// "Legend" unless said: 1 to 3, one, two and three columns in a box that holds them; 4 to 6, the
/// same in a short box (rows left out); 7 to 9, the same in a narrow box (columns closing up, long
/// labels running on); 10, text of 14 points in two columns, roomy; 11, text of 5 points in three
/// columns, short; 12, no title, what the frame draws, `<all other values>` left out; 13, a layer
/// labelled, one excluded, in an ink of its own; 14, no-data rows, in two columns; 15, a box across
/// the page's right edge, its title's ink leaving the page; 16, a box shorter than its title; 17,
/// every layer excluded, nothing to list, in two columns; 18, what the frame draws with no-data
/// rows asked for (which only a legend of every class adds), in two columns.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn legend_pin_pages() -> Vec<(Layout, Vec<Map>)> {
    let (roomy, short, narrow) = ((10.0, 10.0, 200.0, 130.0), (10.0, 10.0, 200.0, 25.0), (10.0, 10.0, 30.0, 130.0));
    // No pages without it, which the pins then fail on.
    let frame = serde_json::json!({"MapFrame": {"map": "Pins", "center": {"x": 0, "y": 0}, "scale": 2000000}});
    let Ok(frame) = serde_json::from_value::<ElementKind>(frame) else { return Vec::new() };
    let page = |at: (f64, f64, f64, f64), columns: usize, f: &dyn Fn(&mut ElementKind)| {
        let mut l = Layout::new("Pins", 220.0, 150.0);
        let frame = l.add("Frame", (0.0, 0.0, 220.0, 150.0), frame.clone());
        // Only the legend is painted; its hidden frame still provides the map and scale.
        if let Some(e) = l.elements.first_mut() {
            e.visible = false;
        }
        let mut kind = ElementKind::Legend {
            frame,
            title: "Legend".into(),
            all_classes: true,
            hide_other: false,
            show_no_data: false,
            exclude: Vec::new(),
            layer_order: Default::default(),
            column_breaks: Default::default(),
            one_row: false,
            columns,
            labels: BTreeMap::new(),
            color: None,
            text_size: rustgis_map::layout::LEGEND_TEXT_PT,
            fit: rustgis_map::layout::LegendFit::Manual,
            show_layer_names: rustgis_map::layout::LayerNames::Shown,
            class_labels: Default::default(),
            hidden_classes: Default::default(),
            headings: Default::default(),
            class_details: Default::default(),
            patches: Default::default(),
            show_counts: Default::default(),
            subtitle: Default::default(),
            sizes: Default::default(),
            patch_width: rustgis_map::layout::LEGEND_PATCH_WIDTH_PT,
            patch_height: rustgis_map::layout::LEGEND_PATCH_HEIGHT_PT,
            patch_shape: Default::default(),
            line_patch: Default::default(),
            scaling: Default::default(),
            wrap_width: None,
            font: Default::default(),
            font_name: None,
            styles: Default::default(),
            halo: Default::default(),
        };
        f(&mut kind);
        l.add("Legend", at, kind);
        (l, vec![legend_pin_map()])
    };
    let mut pages = Vec::new();
    for at in [roomy, short, narrow] {
        for columns in 1..=3 {
            pages.push(page(at, columns, &|_| {}));
        }
    }
    let sized = |pt: f64| {
        move |k: &mut ElementKind| {
            if let ElementKind::Legend { text_size, .. } = k {
                *text_size = pt;
            }
        }
    };
    pages.push(page(roomy, 2, &sized(14.0)));
    pages.push(page(short, 3, &sized(5.0)));
    pages.push(page(roomy, 1, &|k| {
        if let ElementKind::Legend { title, all_classes, hide_other, .. } = k {
            (*title, *all_classes, *hide_other) = (String::new(), false, true);
        }
    }));
    pages.push(page(roomy, 1, &|k| {
        if let ElementKind::Legend { labels, exclude, color, .. } = k {
            *labels = [("Sites".to_string(), "Survey sites recorded during the 2019 field season".to_string())].into();
            *exclude = vec!["Roads".into()];
            *color = Some(Rgba::rgb(20, 60, 140));
        }
    }));
    pages.push(page(roomy, 2, &|k| {
        if let ElementKind::Legend { show_no_data, .. } = k {
            *show_no_data = true;
        }
    }));
    pages.push(page((212.0, 10.0, 60.0, 40.0), 1, &|_| {}));
    pages.push(page((10.0, 10.0, 60.0, 3.0), 1, &|_| {}));
    pages.push(page(roomy, 2, &|k| {
        if let ElementKind::Legend { exclude, .. } = k {
            *exclude = ["Parks", "Sites", "Roads", "Zones", "Counts"].map(String::from).to_vec();
        }
    }));
    pages.push(page(roomy, 2, &|k| {
        if let ElementKind::Legend { all_classes, show_no_data, .. } = k {
            (*all_classes, *show_no_data) = (false, true);
        }
    }));
    pages
}

/// A `w` x `h` PNG, each pixel the opaque colour `colours` gives it, as base64: made when the pins
/// run, for a picture whose declared size alone decides what is drawn.
#[cfg(all(test, not(target_arch = "wasm32")))]
fn png_b64(w: u32, h: u32, colours: impl Fn(u32, u32) -> [u8; 3]) -> String {
    use base64::Engine as _;
    let Some(mut pm) = Pixmap::new(w, h) else { return String::new() };
    for (i, px) in pm.pixels_mut().iter_mut().enumerate() {
        let i = i as u32;
        let [r, g, b] = colours(i % w, i / w);
        *px = tiny_skia::ColorU8::from_rgba(r, g, b, 255).premultiply();
    }
    pm.encode_png().map(|png| base64::engine::general_purpose::STANDARD.encode(png)).unwrap_or_default()
}

/// The PNG the picture pins draw, frozen so an encoder's new output can't move a pin: 40 x 20,
/// its left half (columns 0 to 19) `#1F5C84`, its right half `#E8B04A`, row 10 white; written by
/// `tiny_skia::Pixmap::encode_png` (8-bit RGBA, opaque) and base64 (standard) once.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) const PIN_PNG: &str = concat!(
    "iVBORw0KGgoAAAANSUhEUgAAACgAAAAUCAYAAAD/Rn+7AAAAWElEQVR4nO3VMQ2AUBAE0WHzfYAoSnAD1khQdUig",
    "uYQpeAIm2+2Yt6NodK9XZ44gF+SCXJALckEuyAW5IDdVVeuTdBvLfrYG7//qZIJckAtyQS7I5esBbx4rIwruG4R9",
    "JwAAAABJRU5ErkJggg==",
);

/// The JPEG the picture pins draw, frozen as the PNG is: 32 x 32, sixteen 8 x 8 blocks each of one
/// colour, block (bx, by) RGB (40 + 60 bx, 40 + 60 by, 200 - 20 (bx + by)); written once by the
/// `image` crate's `JpegEncoder` at quality 80, which writes it 4:4:4 (every component sampled
/// 1 x 1). Each block is flat, so it holds only its DC coefficient, and every decoder path (wide
/// registers or none) decodes it with the same one-coefficient transform and the same colour
/// conversion: the pinned pixels are the same on every machine, while the page still tests a JPEG
/// decoded, placed and scaled.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) const PIN_JPEG: &str = concat!(
    "/9j/4AAQSkZJRgABAgAAAQABAAD/wAARCAAgACADAREAAhEBAxEB/9sAQwAGBAUGBQQGBgUGBwcGCAoQCgoJCQoU",
    "Dg8MEBcUGBgXFBYWGh0lHxobIxwWFiAsICMmJykqKRkfLTAtKDAlKCko/9sAQwEHBwcKCAoTCgoTKBoWGigoKCgo",
    "KCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgoKCgo/8QAHwAAAQUBAQEBAQEAAAAAAAAA",
    "AAECAwQFBgcICQoL/8QAtRAAAgEDAwIEAwUFBAQAAAF9AQIDAAQRBRIhMUEGE1FhByJxFDKBkaEII0KxwRVS0fAk",
    "M2JyggkKFhcYGRolJicoKSo0NTY3ODk6Q0RFRkdISUpTVFVWV1hZWmNkZWZnaGlqc3R1dnd4eXqDhIWGh4iJipKT",
    "lJWWl5iZmqKjpKWmp6ipqrKztLW2t7i5usLDxMXGx8jJytLT1NXW19jZ2uHi4+Tl5ufo6erx8vP09fb3+Pn6/8QA",
    "HwEAAwEBAQEBAQEBAQAAAAAAAAECAwQFBgcICQoL/8QAtREAAgECBAQDBAcFBAQAAQJ3AAECAxEEBSExBhJBUQdh",
    "cRMiMoEIFEKRobHBCSMzUvAVYnLRChYkNOEl8RcYGRomJygpKjU2Nzg5OkNERUZHSElKU1RVVldYWVpjZGVmZ2hp",
    "anN0dXZ3eHl6goOEhYaHiImKkpOUlZaXmJmaoqOkpaanqKmqsrO0tba3uLm6wsPExcbHyMnK0tPU1dbX2Nna4uPk",
    "5ebn6Onq8vP09fb3+Pn6/9oADAMBAAIRAxEAPwDyKv1s4DVryT6U1a8g+jNSvIPpTNr6I/nc1a8g+kNSvIPpTVry",
    "T6Mza+iP54NWvIPpTUryD6M1a8g+lM2voz+eDVryD6Q1K8g+kNWvIPpD/9k=",
);

/// Pages of 100 x 80 mm, no maps, one picture each (no file to it, as main has none) unless
/// said: 1, [`PIN_PNG`] in (10, 10, 60, 30), a wider box (bars left and right); 2, the PNG in (10,
/// 10, 20, 60), a taller box (bars above and below); 3, [`PIN_JPEG`] in (10, 10, 40, 40); 4, an
/// empty image in (10, 10, 40, 20), a grey box with "Picture"; 5, base64 that isn't an image in
/// (10, 10, 40, 20); 6, a 30000 x 1 PNG (it declares more than 20000 pixels a side) in (10, 10,
/// 40, 20), a grey box; 7, an empty image in a box smaller than its word, (10, 10, 6, 4); 8, the
/// PNG in (10, 10, 60, 30) on a background (fill `#FFF3D6`, outline `#222222` 1 pt wide, padding
/// 2 mm); 9, a hidden picture with an empty image at (10, 10, 40, 20) and the PNG visible at (55,
/// 10, 40, 20); 10, the PNG in a box across the page's right edge, (80, 10, 40, 20); 11, the PNG
/// in a box about two pixels by one at 96 dpi, (10, 10, 0.6, 0.3). Pictures have no turn of their
/// own.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn picture_pin_pages() -> Vec<(Layout, Vec<Map>)> {
    let (png, jpeg) = (PIN_PNG, PIN_JPEG);
    let huge = png_b64(30_000, 1, |_, _| [0x1F, 0x5C, 0x84]);
    let page = |pictures: &[(&str, (f64, f64, f64, f64))]| {
        let mut l = Layout::new("Pictures", 100.0, 80.0);
        for (image, at) in pictures {
            l.add("Picture", *at, ElementKind::picture((*image).to_string(), None));
        }
        l
    };
    let (wide, small) = ((10.0, 10.0, 60.0, 30.0), (10.0, 10.0, 40.0, 20.0));
    let mut backed = page(&[(png, wide)]);
    if let Some(e) = backed.elements.first_mut() {
        e.background = Some(rustgis_map::layout::Background {
            outline: Rgba::rgb(0x22, 0x22, 0x22),
            width: 1.0,
            padding: 2.0,
            ..rustgis_map::layout::Background::filled(Rgba::rgb(0xFF, 0xF3, 0xD6))
        });
    }
    let mut hidden = page(&[("", small), (png, (55.0, 10.0, 40.0, 20.0))]);
    if let Some(e) = hidden.elements.first_mut() {
        e.visible = false;
    }
    // The pins are of two elements named alike, as an older project has them.
    for e in &mut hidden.elements {
        e.name = "Picture".into();
    }
    [
        page(&[(png, wide)]),
        page(&[(png, (10.0, 10.0, 20.0, 60.0))]),
        page(&[(jpeg, (10.0, 10.0, 40.0, 40.0))]),
        page(&[("", small)]),
        page(&[("bm90IGFuIGltYWdl", small)]),
        page(&[(&huge, small)]),
        page(&[("", (10.0, 10.0, 6.0, 4.0))]),
        backed,
        hidden,
        page(&[(png, (80.0, 10.0, 40.0, 20.0))]),
        page(&[(png, (10.0, 10.0, 0.6, 0.3))]),
    ]
    .into_iter()
    .map(|l| (l, Vec::new()))
    .collect()
}

/// Each of `got`'s hashes that isn't its `pinned` one, named for its page (and resolution), with
/// both values, and the whole of `got` to pin when the change is meant; one more line when the
/// counts differ. `what` names the output compared.
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn pin_mismatches(what: &str, got: &[(String, u64)], pinned: &[u64]) -> Vec<String> {
    let mut wrong: Vec<String> = got
        .iter()
        .zip(pinned)
        .filter(|((_, g), p)| g != *p)
        .map(|((name, g), p)| format!("{what} of {name}: got {g:#018x}, pinned {p:#018x}"))
        .collect();
    if got.len() != pinned.len() {
        wrong.push(format!("{what}: {} hashes, {} pinned", got.len(), pinned.len()));
    }
    if !wrong.is_empty() {
        let all: Vec<String> = got.iter().map(|(name, g)| format!("{g:#018x}, // {name}")).collect();
        wrong.push(format!("{what}, all:\n{}", all.join("\n")));
    }
    wrong
}

#[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
#[cfg(test)]
pub(crate) mod tests;

#[cfg(test)]
#[path = "layout/anchor_tests.rs"]
mod anchor_tests;

#[cfg(test)]
#[path = "layout/picture_clip_tests.rs"]
mod picture_clip_tests;

#[cfg(test)]
#[path = "layout/extent_tests.rs"]
mod extent_tests;

#[cfg(test)]
#[path = "layout/page_scale_tests.rs"]
mod page_scale_tests;

#[cfg(test)]
#[path = "layout/off_page_tests.rs"]
mod off_page_tests;
