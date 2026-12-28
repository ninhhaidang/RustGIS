//! The attribute table element.

use super::*;
use rustgis_data::Geometry;
use rustgis_data::geometry::{polygon_contains, ring_contains};
use rustgis_data::query::Env;
use rustgis_map::layout::{FrameShape, TABLE_COLUMN_PT, TABLE_TEXT_PT, TableRows, table_listing};

/// How a table is laid out: the rows and fields it shows, its text and whether it is headed.
#[derive(Clone, Copy)]
pub(super) struct TableLook<'a> {
    pub rows: usize,
    /// Its columns' fields, in order; empty, the layer's own.
    pub fields: &'a [String],
    pub text_size: f64,
    pub header: bool,
    /// Which features its rows are, in what order.
    pub listed: TableRows<'a>,
}

/// How much of a table its box holds: the size it draws at and the columns and rows shown.
pub(super) struct TableFit {
    pt: f32,
    px: f32,
    row_h: f32,
    col_w: f32,
    /// Columns drawn; one even in a layer without fields.
    pub cols: usize,
    /// Rows drawn under the header.
    pub rows: usize,
}

/// What a table of a layer with `fields` fields and `features` features to list shows in `r`: what
/// [`table`] draws and [`tables_cut`] counts.
pub(super) fn table_fit(r: Rect, look: TableLook, fields: usize, features: usize, ppp: f32) -> TableFit {
    let pt = rustgis_map::layout::layout_text_in_range(look.text_size, TABLE_TEXT_PT) as f32;
    let px = pt * 1.33 * ppp;
    let row_h = px * 1.6;
    // 90 points wide at the default size, and in proportion at another.
    let col_w = (TABLE_COLUMN_PT as f32 * (pt / TABLE_TEXT_PT as f32) * ppp).min(r.width());
    let cols = ((r.width() / col_w).floor() as usize).clamp(1, asked_columns(look, fields).max(1));
    let head = usize::from(look.header);
    let rows = look.rows.min(features).min(((r.height() / row_h) as usize).saturating_sub(head));
    TableFit { pt, px, row_h, col_w, cols, rows }
}

/// The columns a table is asked to show: its fields, or without any the layer's own.
fn asked_columns(look: TableLook, fields: usize) -> usize {
    if look.fields.is_empty() { fields } else { look.fields.len() }
}

/// A table that draws other than it is asked to: its box leaves out rows or columns, each as shown
/// and asked, or its layer no longer has the field it sorts by.
#[derive(Debug, Clone, PartialEq)]
pub struct TableCut {
    pub id: u32,
    pub name: String,
    /// Its layout's name, said with it: set by a report, whose pages draw several.
    pub layout: Option<String>,
    pub rows: (usize, usize),
    pub cols: (usize, usize),
    /// The field it sorts by that its layer no longer has: its rows come in the layer's order.
    pub lost_sort: Option<String>,
    /// The layer it lists when that is read in place and holds only part of its source's
    /// features (#3449): the rows its map frame read for its view.
    pub in_place: Option<String>,
}

impl TableCut {
    /// Whether its box leaves any of them out.
    pub fn is_cut(&self) -> bool {
        self.rows.0 < self.rows.1 || self.cols.0 < self.cols.1
    }

    /// Counts this table again on a later page of a map series, which draws it from the rows its
    /// frame reads there: the box and sort fields stay those of the first page that cuts it (the
    /// later page's when it hasn't been cut yet), and a layer read in place on any page keeps its
    /// reason (#3449).
    pub fn merge(&mut self, later: TableCut) {
        let in_place = self.in_place.take().or_else(|| later.in_place.clone());
        if !self.is_cut() {
            *self = later;
        }
        self.in_place = in_place;
    }
}

/// The tables of `layout` drawn at `dpi` whose boxes don't hold the rows and columns they are
/// asked to show (#3416), whose sort field is gone (#3409), or whose layer is read in place and
/// holds only part of its rows (#3449). A hidden table, one with none of its box on the page and
/// one drawn as a placeholder (no frame, map or layer) show nothing to count, and no table is
/// counted while the series index can't be read, as the page isn't drawn then. Each table's layer has its definition query read over it, once a call, besides the read
/// that draws it: what an export or a report pays to say them (#3478).
pub fn tables_cut(layout: &Layout, maps: &[Map], dpi: f64) -> Vec<TableCut> {
    // Where the page draws each table (#3925).
    let layout = &*super::anchored_page(layout, maps);
    layout.elements.iter().filter_map(|e| cut_of(layout, e, maps, dpi, true)).collect()
}

/// [`tables_cut`] of the element `id` alone, reading no other table's layer: what a change to one
/// table says. It places no feature: the rows of a table listing only what its frame shows are
/// counted by [`tables_cut`], where the page is drawn, so a command never waits on them (#3409).
pub fn table_cut(layout: &Layout, id: u32, maps: &[Map], dpi: f64) -> Option<TableCut> {
    let layout = &*super::anchored_page(layout, maps);
    cut_of(layout, layout.element(id)?, maps, dpi, false)
}

/// What [`tables_cut`] says of the element `e` of `layout`; none when it isn't a table or has
/// nothing to say. Unless `place`, the rows of one listing what its frame shows go uncounted.
fn cut_of(layout: &Layout, e: &rustgis_map::layout::Element, maps: &[Map], dpi: f64, place: bool) -> Option<TableCut> {
    if !e.visible || !on_page(layout, e) {
        return None;
    }
    let ElementKind::Table { frame, layer, rows, fields, text_size, header, sort, descending, selected_only, in_frame_only, .. } = &e.kind
    else {
        return None;
    };
    let k = page_geometry(layout, dpi).2;
    let ppp = (k / PT_PER_MM) as f32;
    let (map, env) = frame_page_env(layout, maps, *frame).ok()??;
    let shown = map.layer_by_name(layer)?;
    let ds = &shown.dataset;
    // At least a pixel each way, as the page draws it.
    let r = Rect::from_xywh((e.x * k) as f32, (e.y * k) as f32, ((e.w * k) as f32).max(1.0), ((e.h * k) as f32).max(1.0))?;
    let unplaced = *in_frame_only && !place;
    let in_frame = if *in_frame_only && place {
        let f = layout.element(*frame)?;
        let ElementKind::MapFrame { center, scale, bearing, pitch, shape, .. } = &f.kind else { return None };
        let camera = frame_camera(map, *center, *scale, *bearing, *pitch);
        Some(rows_in_frame(map, shown, &camera, (f.w * PT_PER_MM, f.h * PT_PER_MM), shape, &env))
    } else {
        None
    };
    let listed = TableRows { sort: sort.as_deref(), descending: *descending, selected_only: *selected_only, shown: in_frame.as_deref() };
    let look = TableLook { rows: *rows, fields, text_size: *text_size, header: *header, listed };
    let listable = if unplaced { 0 } else { table_listing(shown, listed, &env).count() };
    let fit = table_fit(r, look, ds.fields.len(), listable, ppp);
    let asked = asked_columns(look, ds.fields.len());
    let shown_rows = (fit.rows, (*rows).min(listable));
    let shown_cols = (fit.cols.min(asked), asked);
    // Spelled as stored, as the rows are ordered.
    let lost_sort = sort.as_ref().filter(|name| ds.fields.iter().all(|f| f.name != **name)).cloned();
    // A layer read in place lists the features its frame read, unless it already holds them all.
    let in_place = (shown.is_streamed() && shown.feature_count().is_none_or(|n| n > ds.features.len() as u64)).then(|| shown.name.clone());
    let table = TableCut { id: e.id, name: e.name.clone(), layout: None, rows: shown_rows, cols: shown_cols, lost_sort, in_place };
    (table.is_cut() || table.lost_sort.is_some() || table.in_place.is_some()).then_some(table)
}

/// A table as a notice names it: by name and id, and in a report by its layout.
fn named(t: &TableCut) -> String {
    let layout = t.layout.as_ref().map(|l| format!(" in \"{}\"", notice_cut(l))).unwrap_or_default();
    format!("\"{}\" ({}){layout}", notice_cut(&t.name), t.id)
}

/// The features of `layer` a map frame `w` by `h` points, shaped `shape`, looking at `map` through
/// `camera` shows, a flag per row: those its filters draw at the frame's scale (`env`) whose shape
/// reaches into the frame's, whether or not the layer is turned on. A frame shaped by a layer's
/// polygons counts its box. It looks at Cancel between blocks of rows and counts no progress: it
/// is part of drawing a page, and an export counts its pages.
// shortcut: every drawn row is projected on each call, as drawing the map frame projects it; a box
// test in the layer's own coordinates first, if tables of very large layers prove slow.
pub(super) fn rows_in_frame(
    map: &Map,
    layer: &rustgis_map::Layer,
    camera: &rustgis_map::Camera,
    (w, h): (f64, f64),
    shape: &FrameShape,
    env: &Env,
) -> Vec<bool> {
    let rows = layer.drawn_rows_with(map.ground_res_at(camera) / rustgis_geom::PIXEL_M, env);
    let ds = &layer.dataset;
    let flat = map.flat();
    let globe = map.projection.is_globe().then(|| rustgis_map::globe::Globe::new(camera, w, h));
    // Each places the layer its own way, as drawing does: a globe by longitude and latitude, a flat
    // map by its own system.
    let to_lonlat = globe.as_ref().and_then(|_| ds.lonlat_conversion().ok());
    let held = if globe.is_none() { flat.held(ds.coord_crs()).ok() } else { None };
    // A tilted frame draws nothing over its horizon.
    let sky = if globe.is_some() { 0.0 } else { camera.sky_y(h).unwrap_or(0.0) };
    // A circle is the round one in the middle of its box, as it is drawn.
    let (bw, bh) = if matches!(shape, FrameShape::Circle) { (w.min(h), w.min(h)) } else { (w, h) };
    let boxed: Vec<Coord> =
        shape.outline().into_iter().map(|(x, y)| Coord::new((w - bw) / 2.0 + x * bw, (h - bh) / 2.0 + y * bh)).collect();
    let outline = below(&boxed, sky);
    // The frame's middle in the layer's own coordinates: a polygon holding it is shown, even with
    // corners the map can't place (behind the globe, past a projection's area of use).
    let middle = map
        .to_lonlat(camera.center)
        .filter(|_| ring_contains(&outline, Coord::new(w / 2.0, h / 2.0)))
        .and_then(|c| rustgis_data::raster::Crs::LonLat.to(ds.coord_crs()).ok()?.point(c));
    // A flat map's features are met on its ground, the frame's outline taken there: a tilted view
    // has no screen place for a vertex behind its camera.
    let ground: Vec<Coord> = match &globe {
        Some(_) => Vec::new(),
        None => outline.iter().map(|p| camera.to_map(p.x, p.y, w, h)).collect(),
    };
    // A stopped draw is thrown away and a cancelled export refuses its page. Both are asked of
    // this thread, so what they watch is handed to the others.
    let (flag, probe) = (crate::cancel::current(), rustgis_data::progress::current());
    let stopped =
        || flag.as_ref().is_some_and(|f| f.load(std::sync::atomic::Ordering::Relaxed)) || probe.as_ref().is_some_and(|p| p.cancelled());
    let shows = |row: usize| {
        ds.features.geometry(row).is_some_and(|g| {
            let g: &Geometry = &g;
            let holds_middle = |p| matches!(g, Geometry::Polygon(polys) if polys.iter().any(|r| polygon_contains(r, p)));
            middle.is_some_and(holds_middle)
                || match &globe {
                    Some(globe) => to_lonlat.as_ref().is_some_and(|to| reaches(&on_globe(globe, &to.geometry(g)), &outline)),
                    None => held.as_ref().is_some_and(|held| reaches(&held.geometry(g).0, &ground)),
                }
        })
    };
    let blocks: Vec<&[bool]> = rows.chunks(ROW_BLOCK).collect();
    let numbered: Vec<usize> = (0..blocks.len()).collect();
    let block = |n: usize| -> Vec<bool> {
        let drawn = blocks.get(n).copied().unwrap_or_default();
        if stopped() {
            return vec![false; drawn.len()];
        }
        drawn.iter().enumerate().map(|(i, &keep)| keep && shows(n * ROW_BLOCK + i)).collect()
    };
    let drawn = rows.iter().enumerate().filter(|(_, keep)| **keep).filter_map(|(row, _)| ds.features.geometry(row));
    let (total, biggest) = drawn
        .fold((0usize, 0usize), |(t, b), g| (t.saturating_add(rustgis_map::lod::vertices(&g)), b.max(rustgis_map::lod::row_scratch(&g))));
    let seen = crate::tile_mesh::parallel_on(&numbered, threads_for(total, biggest, blocks.len(), globe.is_some()), |&n| block(n));
    // A block whose thread caught a panic is read again here, where it is not swallowed: its rows
    // never leave the table without a word.
    seen.into_iter().enumerate().flat_map(|(n, shown)| shown.unwrap_or_else(|| block(n))).collect()
}

/// What of the ring `outline` lies at `top` or under it: cut there, its edges keep their slope.
fn below(outline: &[Coord], top: f64) -> Vec<Coord> {
    let mut kept = Vec::with_capacity(outline.len() + 2);
    for (a, b) in outline.iter().zip(outline.iter().cycle().skip(1)) {
        if a.y >= top {
            kept.push(*a);
        }
        if (a.y >= top) != (b.y >= top) {
            kept.push(Coord::new(a.x + (b.x - a.x) * (top - a.y) / (b.y - a.y), top));
        }
    }
    kept
}

/// The rows [`rows_in_frame`] hands a thread at a time, and between which it looks at Cancel.
const ROW_BLOCK: usize = 4096;

/// The threads to place rows of `total` vertices on, the biggest row taking `biggest` bytes
/// ([`rustgis_map::lod::row_scratch`]), by [`rustgis_map::lod::threads_for`]: one for little work,
/// else no more than there are `blocks` and than [`rustgis_data::memory::thread_scratch`] holds,
/// each thread placing the biggest row. One on a globe, which cuts a long edge into many, so a
/// row's vertices don't say what placing it takes.
pub(super) fn threads_for(total: usize, biggest: usize, blocks: usize, globe: bool) -> usize {
    if globe {
        return 1;
    }
    let most = rustgis_data::threads::for_items(blocks);
    rustgis_map::lod::threads_for(total, biggest, most, rustgis_data::memory::thread_scratch())
}

/// `g`, in longitude/latitude, as `globe` draws it, in its points: what is behind the horizon
/// cut from a line and laid along the limb of a ring.
fn on_globe(globe: &rustgis_map::globe::Globe, g: &Geometry) -> Geometry {
    let on_screen = |run: Vec<[f64; 3]>| run.into_iter().map(|v| globe.project(v)).map(|(x, y)| Coord::new(x, y)).collect();
    match g {
        Geometry::Line(parts) => Geometry::Line(parts.iter().flat_map(|part| crate::globe_line_runs(globe, part)).map(on_screen).collect()),
        Geometry::Polygon(polys) => Geometry::Polygon(
            polys.iter().map(|rings| rings.iter().map(|ring| on_screen(crate::globe_ring_vectors(globe, ring))).collect()).collect(),
        ),
        points => points.map_coords(&|c| globe.forward(c).map_or(Coord::new(f64::NAN, f64::NAN), |(x, y)| Coord::new(x, y))),
    }
}

/// Whether `g` reaches into the ring `outline`, both in a frame's points or both on its map. A vertex that is no
/// number isn't drawn: a line breaks there and a ring closes over it.
pub(super) fn reaches(g: &Geometry, outline: &[Coord]) -> bool {
    let inside = |p: &Coord| p.is_finite() && ring_contains(outline, *p);
    let side = |a: Coord, b: Coord, p: Coord| (b.x - a.x) * (p.y - a.y) - (b.y - a.y) * (p.x - a.x);
    // Each edge's ends on both sides of the other's line, or on it: a crossing, a corner passed
    // through or a run along an edge. The boxes tell apart two pieces of one line.
    let span = |a: f64, b: f64, c: f64, d: f64| a.min(b) <= c.max(d) && c.min(d) <= a.max(b);
    let crosses = |a: Coord, b: Coord| {
        outline.iter().zip(outline.iter().cycle().skip(1)).any(|(&c, &d)| {
            side(a, b, c) * side(a, b, d) <= 0.0
                && side(c, d, a) * side(c, d, b) <= 0.0
                && span(a.x, b.x, c.x, d.x)
                && span(a.y, b.y, c.y, d.y)
        })
    };
    let path = |run: &[Coord]| run.iter().any(inside) || run.iter().zip(run.iter().skip(1)).any(|(&a, &b)| crosses(a, b));
    match g {
        Geometry::Point(p) => inside(p),
        Geometry::MultiPoint(points) => points.iter().any(inside),
        Geometry::Line(parts) => parts.iter().any(|part| part.split(|p| !p.is_finite()).any(path)),
        Geometry::Polygon(polys) => polys.iter().any(|rings| {
            let rings: Vec<Vec<Coord>> = rings
                .iter()
                .map(|ring| {
                    let mut ring: Vec<Coord> = ring.iter().copied().filter(|p| p.is_finite()).collect();
                    ring.extend(ring.first().copied());
                    ring
                })
                .collect();
            // Its outline reaches in, or it holds the whole frame.
            rings.iter().any(|ring| path(ring)) || outline.first().is_some_and(|p| polygon_contains(&rings, *p))
        }),
    }
}

/// The first ten of `tables`, each as `said` says it, and how many more.
fn listed(tables: &[&TableCut], said: impl Fn(&TableCut) -> String) -> String {
    let mut each = tables.iter().take(10).map(|t| said(t)).collect::<Vec<_>>().join("; ");
    if tables.len() > 10 {
        each.push_str(&format!("; and {} more", tables.len() - 10));
    }
    each
}

/// What to say of the tables [`tables_cut`] found: one notice for those whose boxes leave rows or
/// columns out, one for those whose sort field is gone, and one for those whose layer is read in
/// place.
pub fn table_notices(found: &[TableCut]) -> impl Iterator<Item = rustgis_data::loss::Note> {
    use rustgis_data::loss::{LossCode, Note};
    [
        table_cut_notice(found).map(|text| Note::loss(LossCode::ChangedCut, text)),
        table_sort_notice(found).map(|text| Note::loss(LossCode::ChangedRepaired, text)),
        table_in_place_notice(found).map(|text| Note::loss(LossCode::DroppedFeature, text)),
    ]
    .into_iter()
    .flatten()
}

/// One notice for the tables whose layer is read in place, each with that layer. `None` when there
/// are none.
fn table_in_place_notice(found: &[TableCut]) -> Option<String> {
    let partial: Vec<&TableCut> = found.iter().filter(|t| t.in_place.is_some()).collect();
    // Only the tables above, which have a layer.
    let layer = |t: &TableCut| match &t.in_place {
        Some(layer) => notice_cut(layer),
        None => String::new(),
    };
    match partial.as_slice() {
        [] => None,
        [t] => Some(format!(
            "Table {}: its layer \"{}\" is read in place, so it lists only the rows its map frame has read for its view; use Load All Features (layer.loadAll) to list every row",
            named(t),
            layer(t)
        )),
        _ => Some(format!(
            "{} tables list only part of layers read in place, the rows their map frames have read for their views: {}; use Load All Features (layer.loadAll) to list every row",
            partial.len(),
            listed(&partial, |t| format!("{} of \"{}\"", named(t), layer(t)))
        )),
    }
}

/// One notice for the tables whose sort field is gone, each with that field. `None` when there are
/// none.
fn table_sort_notice(found: &[TableCut]) -> Option<String> {
    let lost: Vec<&TableCut> = found.iter().filter(|t| t.lost_sort.is_some()).collect();
    let field = |t: &TableCut| notice_cut(t.lost_sort.as_deref().unwrap_or_default()).to_string();
    match lost.as_slice() {
        [] => None,
        [t] => Some(format!(
            "Table {}: its layer no longer has the field \"{}\" it sorts by, so its rows come in the layer's order; choose another field to sort by, or none",
            named(t),
            field(t)
        )),
        _ => Some(format!(
            "{} tables sort by a field their layer no longer has, so their rows come in the layer's order: {}; choose another field to sort each by, or none",
            lost.len(),
            listed(&lost, |t| format!("{} by \"{}\"", named(t), field(t)))
        )),
    }
}

/// One notice for the tables whose boxes leave some out: each with what it shows of what it is
/// asked to, the first ten by name and id, and how many more. `None` when there are none.
fn table_cut_notice(found: &[TableCut]) -> Option<String> {
    let cut: Vec<&TableCut> = found.iter().filter(|t| t.is_cut()).collect();
    let shown = |t: &TableCut| {
        let part = |(shown, asked): (usize, usize), what: &str| (shown < asked).then(|| format!("{shown} of {asked} {what}"));
        [part(t.rows, "rows"), part(t.cols, "columns")].into_iter().flatten().collect::<Vec<_>>().join(" and ")
    };
    match cut.as_slice() {
        [] => None,
        [t] => Some(format!(
            "Table {}: its box shows {}; make it larger, reduce its text size, or show fewer rows or fields",
            named(t),
            shown(t)
        )),
        _ => Some(format!(
            "{} tables show only part of what they are asked to: {}; make them larger, reduce their text size, or show fewer rows or fields",
            cut.len(),
            listed(&cut, |t| format!("{} {}", named(t), shown(t)))
        )),
    }
}

/// The rows of a table, those its layer's definition query keeps in `env`, with as many columns as fit:
/// on white cells in dark grey, or with an `ink` (#2257) in it on no paper of its own, its header and
/// stripes a tint of the ink, so it reads on whatever is behind it (a dark page, or the element's
/// background). A column whose field the layer hasn't (removed or renamed since) keeps its name, its
/// cells a dash.
pub(super) fn table(pm: &mut Canvas, r: Rect, (layer, env): (&rustgis_map::Layer, &Env), look: TableLook, ink: Option<Rgba>, ppp: f64) {
    let ppp = ppp as f32;
    let ds = &layer.dataset;
    let listing = table_listing(layer, look.listed, env);
    let TableFit { pt, px, row_h, col_w, cols, rows: n } = table_fit(r, look, ds.fields.len(), listing.count(), ppp);
    // Each column shown: its field's place in the layer, and its heading.
    let columns: Vec<(Option<usize>, &str)> = if look.fields.is_empty() {
        ds.fields.iter().enumerate().take(cols).map(|(i, f)| (Some(i), f.display())).collect()
    } else {
        look.fields
            .iter()
            .take(cols)
            .map(|name| {
                // Spelled as stored: a field added since under another case is not the one chosen.
                let at = ds.fields.iter().position(|f| f.name == *name);
                (at, at.and_then(|i| ds.fields.get(i)).map_or(name.as_str(), |f| f.display()))
            })
            .collect()
    };
    let head = usize::from(look.header);
    let dark = ink.unwrap_or(INK);
    // Without an ink, the white paper, header and stripes it always had, so a table drawn before
    // draws to the same pixels. With one, white cells could hide a light ink.
    let ((header, header_alpha), (stripe, stripe_alpha)) = match ink {
        None => ((Rgba::rgb(0xE4, 0xE8, 0xEE), 1.0), (Rgba::rgb(0xF5, 0xF6, 0xF8), 1.0)),
        Some(c) => ((c, 0.18), (c, 0.08)),
    };
    if ink.is_none()
        && let Some(bg) = Rect::from_xywh(r.x(), r.y(), col_w * cols as f32, row_h * (n + head) as f32)
    {
        pm.fill_rect(bg, &paint(Rgba::rgb(0xFF, 0xFF, 0xFF), 1.0), Transform::identity(), None);
    }
    if look.header
        && let Some(hdr) = Rect::from_xywh(r.x(), r.y(), col_w * cols as f32, row_h)
    {
        pm.fill_rect(hdr, &paint(header, header_alpha), Transform::identity(), None);
    }
    let fit = |s: &str| -> String {
        let mut t: String = s.chars().take(40).collect();
        while !t.is_empty() && text::measure(&t, pt, false) * ppp > col_w - 6.0 * ppp {
            t.pop();
        }
        t
    };
    if look.header {
        for (c, (_, heading)) in columns.iter().enumerate() {
            text::text_at(
                pm,
                &fit(heading),
                r.x() + c as f32 * col_w + 3.0 * ppp,
                r.y() + row_h / 2.0,
                px,
                dark,
                true,
                text::Align::Left,
                false,
            );
        }
    }
    for (line, row) in listing.first(n).into_iter().enumerate() {
        let y = r.y() + row_h * (line + head) as f32;
        if line % 2 == 1
            && let Some(b) = Rect::from_xywh(r.x(), y, col_w * cols as f32, row_h)
        {
            pm.fill_rect(b, &paint(stripe, stripe_alpha), Transform::identity(), None);
        }
        for (c, (field, _)) in columns.iter().enumerate() {
            let value = field.map_or_else(|| "—".to_string(), |i| ds.value(row, i).to_string());
            text::text_at(
                pm,
                &fit(&value),
                r.x() + c as f32 * col_w + 3.0 * ppp,
                y + row_h / 2.0,
                px,
                dark,
                false,
                text::Align::Left,
                false,
            );
        }
    }
}
