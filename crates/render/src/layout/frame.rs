//! Map frames: their picture, outline and georeferenced viewports.

use std::sync::{Arc, Mutex, Weak};

use super::*;
use crate::terrain::Picks;

/// A map frame's map, `w` × `h` points at `ppp` pixels a point, labels and attribution included:
/// what a frame shows before its grid, indicator and outline. It waits for the map's tiles, as a
/// page needs them all. Refuses a linked archive changed during the complete frame.
pub fn frame_map(map: &mut Map, camera: rustgis_map::Camera, w: f64, h: f64, ppp: f64) -> Result<Pixmap, String> {
    let revisions = crate::archive_revisions([&*map]);
    let mut failed_source = None;
    let mut allocation_failed = false;
    let view = View { width: w, height: h, pixels_per_point: ppp, camera, sky: false };
    let over = FrameOver::default();
    let result =
        frame_canvas(map, &view, false, (&mut false, &mut false), over, &mut failed_source, &mut allocation_failed, &Env::default());
    match result {
        Ok(canvas) => {
            let why = if allocation_failed { "the map frame is too large to draw" } else { "could not draw the map frame" };
            revisions.finish(map, failed_source, canvas.map(Canvas::into_pixmap), why)
        }
        Err(why) => revisions.finish(map, failed_source, None, &why),
    }
}

/// What the map frame `e` of `layout` does with the names of `map`'s layers (#4883), drawn as its page
/// draws it (its centre, scale, turn and size, its grids' labels taking out the names they cover),
/// but alone and at a point a pixel: which it placed, which it left out and which it moved, with the
/// camera and size in points it was drawn at. `map` is the map `e` shows. A frame drawn as its page cannot is an error, as for an export.
pub fn frame_labels(
    layout: &Layout,
    e: &rustgis_map::layout::Element,
    map: &mut Map,
) -> Result<(crate::LabelCensus, rustgis_map::Camera, (f64, f64)), String> {
    let ElementKind::MapFrame { center, scale, bearing, pitch, shape, .. } = &e.kind else {
        return Err(format!("element {} isn't a map frame", e.id));
    };
    let (w, h) = (e.w * PT_PER_MM, e.h * PT_PER_MM);
    if !(w.is_finite() && h.is_finite() && w >= 1.0 && h >= 1.0) {
        return Err("the frame is too small to draw".into());
    }
    let camera = frame_camera(map, *center, *scale, *bearing, *pitch);
    let view = View { width: w, height: h, pixels_per_point: 1.0, camera, sky: false };
    let grids: Vec<Grid> = drawn_grids(e).cloned().collect();
    let over = FrameOver {
        grids: &grids,
        comma: layout.decimal_comma,
        hide_graticule: e.kind.hides_graticule(),
        shaped_by_selection: shaped_by_selection(shape),
        ..FrameOver::default()
    };
    let mut allocation_failed = false;
    let (drawn, census) = crate::label_census(|| {
        frame_canvas(map, &view, false, (&mut false, &mut false), over, &mut None, &mut allocation_failed, &Env::default())
    });
    match drawn? {
        Some(_) => Ok((census, camera, (w, h))),
        None if allocation_failed => Err("the map frame is too large to draw".into()),
        None => Err("the frame could not be drawn".into()),
    }
}

/// An extent indicator's fill on a frame (#4019): its ring, whether that was read on a globe, and
/// the colour.
pub(super) type ExtentFill<'a> = (&'a [Option<Coord>], bool, Rgba);

/// What a page draws over a map frame's map, under its attribution.
#[derive(Clone, Copy, Default)]
pub(super) struct FrameOver<'a> {
    /// The grids, in drawing order, and whether the layout writes a decimal comma.
    pub(super) grids: &'a [Grid],
    pub(super) comma: bool,
    /// The section lines drawn, each with its points ([`section_trace`]).
    pub(super) sections: &'a [(&'a Section, Vec<(f64, f64)>)],
    /// Its extent indicators' fills, over the grid and sections.
    pub(super) fills: &'a [ExtentFill<'a>],
    /// The frame's shape, which the attribution stays inside; none for its whole box.
    pub(super) shape: Option<Drawn<'a>>,
    /// Its map's own graticule is left out (#3261).
    pub(super) hide_graticule: bool,
    /// The layer whose selection shapes it, not highlighted in it ([`without_shape_selection`]).
    pub(super) shaped_by_selection: Option<&'a str>,
}

/// The layer whose selected features alone give `shape`, if they do (#5083).
pub(super) fn shaped_by_selection(shape: &FrameShape) -> Option<&str> {
    match shape {
        FrameShape::Layer { layer, selected_only: true, .. } => Some(layer),
        _ => None,
    }
}

/// `draw` on `map` with nothing selected in the layer whose selected features shape a frame, when
/// `shape` is so (#5083): the selection is the frame's shape there, and its highlight would tint
/// all the frame shows and run along its edge. Put back after, a panic in the drawing included.
pub fn without_shape_selection<T>(map: &mut Map, shape: &FrameShape, draw: impl FnOnce(&mut Map) -> T) -> T {
    without_selection(map, shaped_by_selection(shape), draw)
}

/// [`without_shape_selection`] for the layer named.
fn without_selection<T>(map: &mut Map, layer: Option<&str>, draw: impl FnOnce(&mut Map) -> T) -> T {
    struct Aside<'a>(&'a mut Map, Option<(u32, Vec<usize>)>);
    impl Drop for Aside<'_> {
        fn drop(&mut self) {
            if let Some((id, rows)) = self.1.take()
                && let Some(l) = self.0.layer_mut(id)
            {
                l.selection = rows;
            }
        }
    }
    let id = layer.and_then(|name| crate::terrain::walls_layer(map, name)).map(|l| l.id);
    let was = id.and_then(|id| map.layer_mut(id).map(|l| (id, std::mem::take(&mut l.selection))));
    let aside = Aside(map, was);
    draw(aside.0)
}

/// `draw` on `map` with its graticule off when `hide`, for a frame that leaves it out (#3261); put
/// back after, a panic in the drawing included.
pub fn without_graticule<T>(map: &mut Map, hide: bool, draw: impl FnOnce(&mut Map) -> T) -> T {
    struct Aside<'a>(&'a mut Map, bool);
    impl Drop for Aside<'_> {
        fn drop(&mut self) {
            self.0.graticule = self.1;
        }
    }
    let was = map.graticule;
    map.graticule &= !hide;
    let aside = Aside(map, was);
    draw(aside.0)
}

/// A frame's shape as it is drawn: its own, or the rings of the polygons it takes its shape from,
/// in its unit square (0..1 from its top left; [`layer_rings`], #3457).
#[derive(Clone, Copy, Debug)]
pub(super) enum Drawn<'a> {
    Shape(&'a FrameShape),
    Rings(&'a [Vec<(f64, f64)>]),
}

impl<'a> From<&'a FrameShape> for Drawn<'a> {
    fn from(shape: &'a FrameShape) -> Self {
        Drawn::Shape(shape)
    }
}

impl Drawn<'_> {
    /// Whether it is the frame's whole box.
    pub(super) fn is_box(self) -> bool {
        matches!(self, Drawn::Shape(FrameShape::Rectangle))
    }
}

/// The layer a frame's `shape` takes its polygons from, which of them, and the buffer round them (mm);
/// `None` for any other shape.
fn polygons_of(shape: &FrameShape) -> Option<(&str, Picks<'_>, f64)> {
    let FrameShape::Layer { layer, filter, buffer, selected_only } = shape else { return None };
    Some((layer, Picks { filter: filter.as_deref(), selected_only: *selected_only }, *buffer))
}

/// The rings of the polygons a frame `shape`d by a layer of `map` takes (#3457), as the frame drawn
/// for `view` shows them, in its unit square: [`crate::terrain::Outline::of`]'s, a block diagram's
/// cut, or ones thinned for the frame where those are too coarse for it ([`fine_enough`]); outer
/// rings one way round and holes the other, so a hole is cut and polygons that overlap are drawn as
/// one; grown or shrunk by the shape's buffer, millimetres on a frame `size` mm wide and high on the
/// page; each cut to the box. `None` for any other shape; an error says why the frame is drawn as
/// its rectangle instead.
///
/// What the shape leaves of the polygons is said, for the frame being drawn.
// shortcut: the outline is in Web Mercator, so it stops at 85.05° north and south; a globe's
// frame isn't shaped yet. A buffer is worked out again at each draw.
pub(super) fn layer_rings(map: &Map, view: &View, shape: &FrameShape, size: (f64, f64)) -> Option<Result<Vec<Vec<(f64, f64)>>, String>> {
    let (layer, picks, buffer) = polygons_of(shape)?;
    Some(placed_rings(map, view, layer, picks, buffer, size).map(|(rings, lost)| {
        // Said at each draw and export.
        if let Some(lost) = lost {
            crate::approximations::frame_shape_thinned(&lost);
        }
        rings
    }))
}

/// How far apart on the page (mm) two corners in a row of the block's outline may be taken for a
/// frame. Neighbours' shared border, thinned from each side on its own, strays from the line by no
/// more than that on either side, so the gaps it leaves stay under what a buffer closes
/// ([`BUFFER_CLOSES_MM`]), with room for a tilted frame's nearer ground.
const OUTLINE_SPACING_MM: f64 = 0.1;

/// How far apart they are taken when the outline is made for the frame ([`on_frame`]).
const FRAME_SPACING_MM: f64 = 0.05;

/// The edge of a world projection's map, which draws a polygon across it in pieces at its two
/// sides; placed whole, the ring would join them across the map, so it can't shape a frame.
fn map_edge(map: &Map) -> Option<rustgis_map::projection::Edge> {
    match &map.flat() {
        rustgis_map::projection::Flat::Custom(p) => p.edge().copied(),
        rustgis_map::projection::Flat::Mercator => None,
    }
}

/// Whether a ring in Web Mercator crosses the `edge` of its map ([`map_edge`]).
fn cut_by_edge(ring: &[Coord], edge: Option<&rustgis_map::projection::Edge>) -> bool {
    edge.is_some_and(|edge| crosses_edge(&ring.iter().map(|c| rustgis_geom::merc_to_lonlat(*c)).collect::<Vec<_>>(), edge))
}

/// Where `map` seen by `view` shows a place in Web Mercator, in the frame's unit square.
fn placed(map: &Map, view: &View, c: Coord) -> Option<(f64, f64)> {
    let (w, h) = (view.width.max(1e-9), view.height.max(1e-9));
    let at = map.to_map(rustgis_geom::merc_to_lonlat(c)).and_then(|c| view.camera.try_to_screen(c, w, h))?;
    Some((at.0 / w, at.1 / h))
}

/// Whether the block's `outline` will do for a frame `w` × `h` mm: it holds every ring (it leaves
/// the smallest out past 65 535 sides, which may be the frame's own), and its [`page_spacing`] is at
/// most [`OUTLINE_SPACING_MM`]. So it is for polygons that fit an ordinary page; for ones reaching
/// far past the frame, or a large page, not.
fn fine_enough(map: &Map, view: &View, outline: &crate::terrain::Outline, size: (f64, f64)) -> bool {
    outline.dropped() == 0 && page_spacing(map, view, outline, size) <= OUTLINE_SPACING_MM
}

/// How far apart (mm) two corners in a row of the block's `outline` may lie on a frame `w` × `h` mm:
/// the widest its spacing is where the frame shows its middle and corners, infinite where that isn't
/// known: next to a place the map can't give, or with none of them on it.
fn page_spacing(map: &Map, view: &View, outline: &crate::terrain::Outline, (w, h): (f64, f64)) -> f64 {
    let spacing = outline.spacing().0;
    let on_page = |(u, v): (f64, f64)| {
        let at = view.camera.to_map(u * view.width, v * view.height, view.width, view.height);
        let here = rustgis_geom::lonlat_to_merc(map.to_lonlat(at)?);
        let from = placed(map, view, here)?;
        let far = [(spacing, 0.0), (0.0, spacing)].map(|(x, y)| {
            placed(map, view, Coord::new(here.x + x, here.y + y))
                .map_or(f64::INFINITY, |to| ((to.0 - from.0) * w).hypot((to.1 - from.1) * h))
        });
        Some(far[0].max(far[1]))
    };
    [(0.5, 0.5), (0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0)]
        .into_iter()
        .filter_map(on_page)
        .max_by(f64::total_cmp)
        .unwrap_or(f64::INFINITY)
}

/// What an outline made for a frame depends on, besides the layer's rows: its name, queries and
/// selection when only that is taken, the system its coordinates are held in (Define Projection
/// gives another to the same rows) and the map's projection, the view's camera, and its size, the
/// frame's and the buffer.
type FramedBy = (
    (String, [Option<String>; 2], Option<(usize, u64)>),
    (rustgis_data::raster::Crs, rustgis_map::Projection),
    rustgis_map::Camera,
    [f64; 5],
);

/// The outlines made last for frames ([`on_frame`]), with the rows each was made of, so a page drawn
/// again reads the layer again only after an edit, or with the frame's map moved or the frame resized
/// (or at each draw, with more than [`FRAMED_MOST`] such frames drawn in turn). `None` for one that
/// can't be made, so it isn't tried again.
static FRAMED: Mutex<Vec<(Weak<rustgis_data::Table>, FramedBy, Option<Arc<crate::terrain::Outline>>)>> = Mutex::new(Vec::new());

/// How many of them are kept, of at most 65 535 sides each.
const FRAMED_MOST: usize = 4;

/// The outline of `layer`'s polygons made for a frame `w` × `h` mm ([`crate::terrain::Outline::on_page`]):
/// in its millimetres, y up from its top, for polygons whose block's outline isn't
/// [`fine_enough`], cut round the frame and the reach of `buffer`. `None` when it can't be made (a
/// polygon anywhere in the layer can't be placed, or crosses the map's edge; none lies on the frame),
/// or the draw is no longer wanted: the block's outline is then used, if there is one.
///
/// One pass over the layer's rows and the picked polygons' corners.
fn on_frame(
    map: &Map,
    view: &View,
    layer: &str,
    picks: Picks<'_>,
    buffer: f64,
    (w, h): (f64, f64),
) -> Option<Arc<crate::terrain::Outline>> {
    let l = crate::terrain::walls_layer(map, layer)?;
    let rows = l.dataset.features.allocation_key();
    let sizes = [view.width, view.height, w, h, buffer];
    let queries = (l.name.clone(), [l.definition_query.clone(), picks.filter.map(str::to_string)], picks.selection_key(l));
    let by = (queries, (l.dataset.coord_crs(), map.projection.clone()), view.camera, sizes);
    if let Some(o) = FRAMED.lock().ok().and_then(|kept| kept.iter().find(|k| k.0.ptr_eq(&rows) && k.1 == by).map(|k| k.2.clone())) {
        return o;
    }
    let shown = Extent::new(0.0, -h, w, 0.0).padded(0.0, buffer.abs());
    // Past what [`buffered`] cuts to.
    let around = crate::terrain::Around { shown, cut: shown.padded(0.0, 2.0) };
    let edge = map_edge(map);
    let place = |ring: Vec<Coord>| {
        if cut_by_edge(&ring, edge.as_ref()) {
            return None;
        }
        ring.into_iter().map(|c| placed(map, view, c).map(|(x, y)| Coord::new(x * w, -y * h))).collect()
    };
    let o = crate::terrain::Outline::on_page(map, (layer, picks), around, FRAME_SPACING_MM, place, stopped).map(Arc::new);
    // Stopped, it may lack the rows after.
    if stopped() {
        return None;
    }
    if let Ok(mut kept) = FRAMED.lock() {
        kept.retain(|k| k.0.strong_count() > 0);
        if kept.len() >= FRAMED_MOST {
            kept.remove(0);
        }
        kept.push((rows, by, o.clone()));
    }
    o
}

/// Whether the draw on this thread is no longer wanted, or the export it is for was cancelled.
fn stopped() -> bool {
    crate::cancel::requested() || rustgis_data::progress::check().is_err()
}

/// What thinning leaves out of the shape of the map frame `e`, or why its polygons can't shape it,
/// as far as their outline says before the frame is drawn: what only its drawing can tell (polygons
/// outside it, or thinned at its own scale) is said then. Nothing for any other shape.
pub fn frame_shape_lost(map: &Map, e: &rustgis_map::layout::Element) -> Option<Result<String, String>> {
    let ElementKind::MapFrame { center, scale, bearing, pitch, shape, .. } = &e.kind else { return None };
    let (layer, picks, buffer) = polygons_of(shape)?;
    if map.projection.is_globe() {
        return Some(Err(GLOBE_UNSHAPED.into()));
    }
    let view = shape_view(e, rustgis_map::layout::frame_camera(map, *center, *scale, *bearing, *pitch));
    let Some(outline) = crate::terrain::Outline::of(map, layer, picks) else {
        // Polygons all too narrow for that one can still shape the frame, as its drawing finds.
        let own = on_frame(map, &view, layer, picks, buffer, (e.w, e.h));
        return own.is_none().then(|| Err(unshaped_reason(map, layer, picks)));
    };
    fine_enough(map, &view, &outline, (e.w, e.h)).then(|| outline.simplified(layer, "map frame"))?.map(Ok)
}

/// The view the map frame `e` draws with `camera`, as far as its shape goes.
fn shape_view(e: &rustgis_map::layout::Element, camera: rustgis_map::Camera) -> View {
    View { width: e.w * PT_PER_MM, height: e.h * PT_PER_MM, pixels_per_point: 1.0, camera, sky: false }
}

/// The rings a layer's polygons shape the map frame `e` by, seen by `camera`, as [`layer_rings`] but
/// saying nothing; `None` for any other shape, and where it is drawn as its rectangle.
pub(super) fn shape_rings(map: &Map, e: &rustgis_map::layout::Element, camera: rustgis_map::Camera) -> Option<Vec<Vec<(f64, f64)>>> {
    let ElementKind::MapFrame { shape, .. } = &e.kind else { return None };
    let (layer, picks, buffer) = polygons_of(shape)?;
    placed_rings(map, &shape_view(e, camera), layer, picks, buffer, (e.w, e.h)).ok().map(|(rings, _)| rings)
}

/// Why a frame on a globe is drawn as its rectangle.
const GLOBE_UNSHAPED: &str = "a frame on a globe isn't shaped by polygons yet";

/// The rings of a frame shaped by `layer` ([`layer_rings`]), with what they leave out of it.
fn placed_rings(
    map: &Map,
    view: &View,
    layer: &str,
    picks: Picks<'_>,
    buffer: f64,
    size: (f64, f64),
) -> Result<(Vec<Vec<(f64, f64)>>, Option<String>), String> {
    if map.projection.is_globe() {
        return Err(GLOBE_UNSHAPED.into());
    }
    let block = crate::terrain::Outline::of(map, layer, picks);
    let mut rings = Vec::new();
    let edge = map_edge(map);
    for ring in block.iter().flat_map(|outline| outline.rings()) {
        let ring: Vec<Coord> = ring.collect();
        if cut_by_edge(&ring, edge.as_ref()) {
            return Err(format!("a polygon of '{layer}' crosses the edge of the frame's map, which draws it in two pieces"));
        }
        let ring = ring
            .iter()
            .map(|c| placed(map, view, *c))
            .collect::<Option<Vec<_>>>()
            .ok_or_else(|| format!("the frame's map can't place all of '{layer}''s polygons"))?;
        rings.push(ring);
    }
    // Polygons reaching far past the frame, or all too narrow for the block's outline, are read
    // again for it, as it shows them.
    let mut lost = Vec::new();
    let fine = block.as_ref().is_some_and(|outline| fine_enough(map, view, outline, size));
    let own = (!fine).then(|| on_frame(map, view, layer, picks, buffer, size)).flatten();
    let outline = match (&own, &block) {
        (Some(own), _) => {
            let (w, h) = (size.0.max(1e-9), size.1.max(1e-9));
            rings = own.rings().map(|r| r.map(|c| (c.x / w, -c.y / h)).collect()).collect();
            lost.extend(own.simplified_by(layer, "map frame", &format!("{:.2} mm on the page", own.spacing().0)));
            own
        }
        (None, Some(block)) => {
            lost.extend(block.simplified(layer, "map frame"));
            // Asked for and not made: what is drawn is coarser than a frame should be. (A draw no
            // longer wanted isn't shown.)
            let apart = page_spacing(map, view, block, size);
            if !fine && apart > OUTLINE_SPACING_MM && !stopped() {
                let apart = if apart.is_finite() {
                    format!("{apart:.2} mm apart on the page")
                } else {
                    format!("{:.0} m apart", block.spacing().0)
                };
                lost.push(format!(
                    "the map frame is cut to a coarse outline of '{layer}', its corners up to {apart}: no finer one could be made, as a polygon of it can't be placed on the frame's map or crosses that map's edge, or none lies on the frame"
                ));
            }
            block
        }
        (None, None) => return Err(unshaped_reason(map, layer, picks)),
    };
    // Only an inward buffer takes off the frame polygons that were on it.
    let shrunk_off = buffer < 0.0 && in_box(&rings).1.abs() > 1e-9;
    if buffer != 0.0 {
        let whole = buffered(&rings, buffer, size).map_err(|corners| {
            format!(
                "a buffer of {buffer} mm round the {corners} corners of the polygons of '{layer}' is too much to work out: use a smaller buffer, or a filter that takes fewer polygons"
            )
        })?;
        // Once the buffer is worked out, so one refused costs no more.
        let closed = if buffer < 0.0 && !stopped() { closed_holes(outline, &rings, buffer, size) } else { 0 };
        rings = whole;
        if closed > 0 {
            lost.push(format!(
                "{closed} hole(s) of '{layer}' no wider than {} mm on the page were closed, where the inward buffer of {} mm would have widened them",
                2.0 * BUFFER_CLOSES_MM,
                -buffer
            ));
        }
    }
    let (rings, held) = in_box(&rings);
    if held.abs() <= 1e-9 {
        // Wholly outside the frame, or round it with the frame in a hole, they would leave it blank.
        return Err(if shrunk_off {
            format!("an inward buffer of {} mm leaves nothing of the polygons of '{layer}' in the frame", -buffer)
        } else {
            format!("the polygons of '{layer}' it takes lie wholly outside the frame")
        });
    }
    Ok((rings, (!lost.is_empty()).then(|| lost.join("; "))))
}

/// How many of `outline`'s holes, its rings placed as `rings` in a frame `w` × `h` mm, an inward
/// `buffer` closes ([`BUFFER_CLOSES_MM`]) where an exact one would have widened them into it. A hole
/// is a ring of its own, so it is told apart from the gaps thinning leaves between neighbours; one
/// other polygons fill ([`left_open`]) is no hole of the shape. None once the draw is no longer
/// wanted, looked for at each hole: it is thrown away, and a count of some of them would be wrong.
fn closed_holes(outline: &crate::terrain::Outline, rings: &[Vec<(f64, f64)>], buffer: f64, (w, h): (f64, f64)) -> usize {
    let reach = Extent::new(0.0, 0.0, w, h).padded(0.0, buffer.abs());
    let rings: Vec<Vec<(f64, f64)>> = rings.iter().map(|r| r.iter().map(|&(x, y)| (x * w, y * h)).collect()).collect();
    let boxes: Vec<Extent> = rings
        .iter()
        .map(|ring| {
            let mut around = Extent::EMPTY;
            ring.iter().for_each(|&(x, y)| around.expand(Coord::new(x, y)));
            around
        })
        .collect();
    let closes = |hole: &Vec<(f64, f64)>, around: &Extent| {
        if !around.intersects(&reach) {
            return false;
        }
        if around.width().min(around.height()) < 2.0 * BUFFER_CLOSES_MM {
            return true;
        }
        // A wider one can still be a thin ring askew. Its area over its length is no more than how
        // deep it is, so most are known to stay open by that alone.
        let next = hole.iter().cycle().skip(1);
        let length: f64 = hole.iter().zip(next).map(|(a, b)| (b.0 - a.0).hypot(b.1 - a.1)).sum();
        if ring_area(hole).abs() >= BUFFER_CLOSES_MM * length {
            return false;
        }
        // One so folded over itself that it is too much to work out is taken as closing.
        let hole = std::slice::from_ref(hole);
        crowded(hole, BUFFER_CLOSES_MM, BUFFER_MEETING)
            || rustgis_data::overlay::offset_rings(hole, -BUFFER_CLOSES_MM, BUFFER_ARC_MM).is_empty()
    };
    // The hole's middle is ground of no polygon: known without joining any.
    let middle_open = |ground: Vec<Coord>| {
        rustgis_data::Geometry::Polygon(vec![vec![ground]]).label_point().is_some_and(|inside| !outline.contains(inside))
    };
    let mut closed = 0;
    for (r, ground) in outline.rings().enumerate().filter(|(r, _)| outline.kind(*r as u32).1) {
        if stopped() {
            return 0;
        }
        if rings.get(r).zip(boxes.get(r)).is_some_and(|(hole, around)| closes(hole, around)) {
            closed += usize::from(middle_open(ground.collect()) || left_open(&rings, &boxes, r));
        }
    }
    closed
}

/// Whether the polygons of `rings`, whose `boxes` are round them, leave open more than a quarter of
/// the one that is the hole `r`. Less isn't told from one they fill: a ring is thinned to as much
/// as an eighth of its size, so the hole's side and the side of the polygon in it can part by that
/// much on either side. Joins the rings round the hole, cut to its box; too many to join are taken
/// as leaving it open.
fn left_open(rings: &[Vec<(f64, f64)>], boxes: &[Extent], r: usize) -> bool {
    let Some((hole, around)) = rings.get(r).zip(boxes.get(r)) else { return false };
    let near = rings.iter().zip(boxes).filter(|(_, b)| b.intersects(around)).map(|(ring, _)| crate::clip_ring(ring, around));
    let mut near: Vec<_> = near.filter(|ring| ring.len() > 2).collect();
    if crowded(&near, 0.0, BUFFER_MEETING) {
        return true;
    }
    let ground = |rings: &[Vec<(f64, f64)>]| -> f64 {
        rustgis_data::overlay::offset_rings(rings, 0.0, BUFFER_ARC_MM).iter().map(|r| ring_area(r)).sum()
    };
    let held = ground(&near);
    // Turned round, the hole is ground too: what that adds is what they leave of it.
    near.push(hole.iter().rev().copied().collect());
    ground(&near) - held > ring_area(hole).abs() / 4.0
}

/// The area of a closed ring, positive one way round and negative the other.
fn ring_area(ring: &[(f64, f64)]) -> f64 {
    ring.iter().zip(ring.iter().cycle().skip(1)).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>() / 2.0
}

/// `rings` in a frame's unit square cut to its box, so neither its border nor a recorded map
/// reaches past it: what is left keeps its way round, and a ring wholly outside the box is dropped.
/// With twice the area they hold of the box, outer rings one way round and holes the other.
pub(super) fn in_box(rings: &[Vec<(f64, f64)>]) -> (Vec<Vec<(f64, f64)>>, f64) {
    let mut held = 0.0;
    let mut cut_rings = Vec::new();
    for ring in rings {
        let cut = crate::clip_ring(ring, &rustgis_geom::Extent::new(0.0, 0.0, 1.0, 1.0));
        held += cut.iter().zip(cut.iter().cycle().skip(1)).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>();
        if !cut.is_empty() {
            cut_rings.push(cut);
        }
    }
    (cut_rings, held)
}

/// How far the sides of a buffer's round corners stray from the arc, in millimetres on the page.
const BUFFER_ARC_MM: f64 = 0.02;

/// With a buffer, gaps between polygons, and holes, up to twice this wide (mm on the page; twice an
/// outward buffer narrower than this) are closed: neighbours' shared border, thinned from each side
/// on its own, leaves hairline gaps that an inward buffer would open into a strip of page (no wider
/// than this closes: [`OUTLINE_SPACING_MM`]). A hole of the layer's own it closes under an inward
/// buffer is said ([`closed_holes`]).
const BUFFER_CLOSES_MM: f64 = 0.15;

/// With a buffer, corners that stray less than this (mm on the page) from the line the others draw
/// are left out, and polygons smaller than this are taken as one square this wide for each place
/// they lie: they don't show past the buffer, and cost most of its work.
const BUFFER_DETAIL_MM: f64 = 0.1;

/// The most corners × millimetres a buffer is worked out for. At this much, measured with i_overlay
/// 9.2.1 on a desktop, one took a second or two and under 200 MB; a hundred times more passed 3 GB,
/// and running out of memory ends the program. An inward buffer, which folds the outline over
/// itself, counts twice; an outward one past [`BUFFER_JOINS_MM`] costs no more, as the polygons have
/// met.
pub(super) const BUFFER_MOST: f64 = 100_000.0;
pub(super) const BUFFER_JOINS_MM: f64 = 30.0;

/// The most pairs of sides near enough to meet ([`crowded`]) that the polygons are joined for: at
/// this many, joining them took about a second and a half and 70 MB; 35 times more passed 3 GB.
const BUFFER_MEETING: usize = 40_000_000;

/// The `rings` of a frame `size` millimetres wide and high, in its unit square, grown by `buffer`
/// millimetres on the page, or shrunk when it is negative (#3457). They are offset on the page, as
/// the box needn't be square, and cut first to the box with room past the buffer, so the work stays
/// near the frame and the cut's own sides stay outside the box whichever way they move.
///
/// Grown first by [`BUFFER_CLOSES_MM`], which joins neighbours, and thinned as one; the rest of the
/// buffer follows. An error is how many corners they have when that is too much work: for the first
/// pass, kept small by [`no_specks`] and a light thinning, by how many of their sides are near one
/// another ([`BUFFER_MEETING`]); for the second, by the corners left ([`BUFFER_MOST`]). Runs with
/// the page's draw: off the interface's thread on the desktop and mobile where it has one of its
/// own, on it in the browser and to print. A draw no longer wanted, or an export cancelled, is
/// looked for between the two passes, not inside one, and gives `rings` back as they are: the first
/// is thrown away, and the second refuses its page.
pub(super) fn buffered(rings: &[Vec<(f64, f64)>], buffer: f64, (w, h): (f64, f64)) -> Result<Vec<Vec<(f64, f64)>>, usize> {
    let (w, h) = (w.max(1e-9), h.max(1e-9));
    let room = buffer.abs() + 1.0;
    let around = rustgis_geom::Extent::new(-room, -room, w + room, h + room);
    let on_page: Vec<_> = rings
        .iter()
        .map(|r| crate::clip_ring(&r.iter().map(|&(x, y)| (x * w, y * h)).collect::<Vec<_>>(), &around))
        .filter(|r| !r.is_empty())
        .collect();
    // Far less than the first pass closes, so it opens no gap between neighbours.
    let light = rustgis_data::overlay::thinned_rings(no_specks(on_page), BUFFER_ARC_MM);
    let first = if buffer > 0.0 { buffer.min(BUFFER_CLOSES_MM) } else { BUFFER_CLOSES_MM };
    if crowded(&light, first, BUFFER_MEETING) {
        return Err(light.iter().map(Vec::len).sum());
    }
    let mut grown = rustgis_data::overlay::offset_rings(&light, first, BUFFER_ARC_MM);
    let rest = buffer - first;
    if rest != 0.0 {
        grown = rustgis_data::overlay::thinned_rings(grown, BUFFER_DETAIL_MM);
        let corners = grown.iter().map(Vec::len).sum::<usize>();
        let reach = if buffer < 0.0 { -2.0 * buffer } else { buffer.min(BUFFER_JOINS_MM) };
        if corners as f64 * reach > BUFFER_MOST {
            return Err(corners);
        }
        if stopped() {
            return Ok(rings.to_vec());
        }
        grown = rustgis_data::overlay::offset_rings(&grown, rest, BUFFER_ARC_MM);
    }
    Ok(grown.into_iter().map(|r| r.into_iter().map(|(x, y)| (x / w, y / h)).collect()).collect())
}

/// `rings` (mm on the page) with the polygons smaller than [`BUFFER_DETAIL_MM`] each way as squares
/// of a grid that wide, one for all that lie in it, and without holes as small. On a map zoomed
/// far out, thousands of polygons can lie within a buffer of one another, and each pair of them
/// costs memory.
pub(super) fn no_specks(rings: Vec<Vec<(f64, f64)>>) -> Vec<Vec<(f64, f64)>> {
    const D: f64 = BUFFER_DETAIL_MM;
    let mut specks = std::collections::BTreeSet::new();
    let mut kept: Vec<Vec<(f64, f64)>> = Vec::new();
    for ring in rings {
        let mut around = Extent::EMPTY;
        ring.iter().for_each(|&(x, y)| around.expand(Coord::new(x, y)));
        if around.width() >= D || around.height() >= D {
            kept.push(ring);
        } else if !is_hole(&ring) {
            let c = around.center();
            specks.insert(((c.x / D).floor() as i64, (c.y / D).floor() as i64));
        }
    }
    // Outer rings, the way round the others run ([`is_hole`]).
    kept.extend(specks.into_iter().map(|(i, j)| {
        let (x, y) = (i as f64 * D, j as f64 * D);
        vec![(x, y), (x, y + D), (x + D, y + D), (x + D, y)]
    }));
    kept
}

/// Whether `ring`, as [`placed_rings`] places it, is a hole: an outline's outer rings run
/// anticlockwise on the ground, so anticlockwise on a page, whose y runs down, and its holes the
/// other way.
fn is_hole(ring: &[(f64, f64)]) -> bool {
    ring.iter().zip(ring.iter().cycle().skip(1)).map(|(a, b)| a.0 * b.1 - b.0 * a.1).sum::<f64>() > 0.0
}

/// Whether more than `most` pairs of the sides of `rings` may meet once each is moved by `by`: the
/// work of joining them, and the memory, grow with those pairs, which many corners alone don't make
/// (a long coast) and polygons lying over one another do. Sides are taken in runs of up to 16, and
/// two runs' sides as pairs when their boxes, grown by `by`, meet.
fn crowded(rings: &[Vec<(f64, f64)>], by: f64, most: usize) -> bool {
    const RUN: usize = 16;
    let mut runs: Vec<(Extent, usize)> = Vec::new();
    for ring in rings {
        for start in (0..ring.len()).step_by(RUN) {
            let sides = RUN.min(ring.len() - start);
            // The run's corners and the one its last side ends at.
            let mut around = Extent::EMPTY;
            ring.iter().cycle().skip(start).take(sides + 1).for_each(|&(x, y)| around.expand(Coord::new(x, y)));
            runs.push((Extent::new(around.min_x - by, around.min_y - by, around.max_x + by, around.max_y + by), sides));
        }
    }
    runs.sort_by(|a, b| a.0.min_x.total_cmp(&b.0.min_x));
    let mut pairs = 0;
    for (i, (a, sides)) in runs.iter().enumerate() {
        for (b, others) in runs[i + 1..].iter().take_while(|(b, _)| b.min_x <= a.max_x) {
            if a.intersects(b) {
                pairs += sides * others;
                if pairs > most {
                    return true;
                }
            }
        }
    }
    false
}

/// Whether the closed ring `lonlat` crosses the `edge` where a world projection's map is cut, each
/// side taken the short way round. A corner on the edge (within how far it strays there), as
/// polygons split along the antimeridian have, doesn't cross it.
pub(super) fn crosses_edge(lonlat: &[Coord], edge: &rustgis_map::projection::Edge) -> bool {
    // Longitude east of the edge, 0 to 360: a side crossing the edge jumps across 0 / 360.
    let east = |c: &Coord| (c.x - edge.lon).rem_euclid(360.0);
    let on = |c: &Coord| {
        let tolerance = edge.stray_at(c.y) + 1e-9;
        east(c) <= tolerance || east(c) >= 360.0 - tolerance
    };
    lonlat.iter().zip(lonlat.iter().cycle().skip(1)).any(|(a, b)| {
        let step = (b.x - a.x + 180.0).rem_euclid(360.0) - 180.0;
        !on(a) && !on(b) && !(0.0..360.0).contains(&(east(a) + step))
    })
}

/// Why `map` gives no polygons of `layer` that `filter` picks to shape a frame (#3457): as
/// [`crate::terrain::walls_layer`] and [`crate::terrain::Outline::of`] take them.
pub fn unshaped_reason<'a>(map: &Map, layer: &str, picks: impl Into<Picks<'a>>) -> String {
    let picks = picks.into();
    let named: Vec<_> = map.layers.iter().filter(|l| l.name.eq_ignore_ascii_case(layer)).collect();
    match named.as_slice() {
        [] => format!("the frame's map has no layer named '{layer}'"),
        [l] if l.geometry_type() != rustgis_data::GeometryType::Polygon => format!("'{layer}' isn't a polygon layer"),
        [l] if l.is_streamed() => format!("'{layer}' is read in place, so not all its polygons are loaded"),
        [l] if l.dataset.shown_conversion().is_err() => format!("'{layer}''s coordinates can't be given in longitude/latitude"),
        [l] => match picks.filter.map(|f| rustgis_data::rows::Query::compile(Some(f), &l.dataset)) {
            Some(Err(e)) => format!("the filter on '{layer}' doesn't read: {e}"),
            _ if picks.selected_only && l.selection.is_empty() => format!("no feature of '{layer}' is selected"),
            // Either the filter or the layer's definition query may leave them out.
            Some(Ok(_)) if picks.selected_only => {
                format!("none of the selected features of '{layer}' is a polygon with an area that the map draws and the filter picks")
            }
            None if picks.selected_only => {
                format!("none of the selected features of '{layer}' is a polygon with an area that the map draws")
            }
            Some(Ok(_)) => format!("the filter picks no polygon of '{layer}' with an area"),
            None => format!("'{layer}' has no polygon with an area"),
        },
        more => format!("the frame's map has {} layers named '{layer}'", more.len()),
    }
}

/// [`frame_map`] on a canvas: one that records (see [`crate::canvas`]) when `record` and the
/// frame can be kept as vectors (flat, north up, without view effects), else its pixels; with
/// what goes `over` it drawn on it under the attribution.
/// `pending` is set when some of its tiles, or a read of its streamed layers or rasters, were
/// still on their way (in the browser, which doesn't wait for them); `cut` when its credits
/// don't fit in it ([`finish_frame`]). Exports refuse incomplete in-place rasters;
/// previews retain their drawing notices and pending status. `allocation_failed` marks an
/// `Ok(None)` refused because a canvas could not be allocated.
pub(super) fn frame_canvas(
    map: &mut Map,
    view: &View,
    record: bool,
    (pending, cut): (&mut bool, &mut bool),
    over: FrameOver,
    failed_source: &mut Option<u64>,
    allocation_failed: &mut bool,
    env: &Env,
) -> Result<Option<Canvas>, String> {
    *allocation_failed = false;
    // Why its layers were drawn without their cast shadows is kept for the page's caller (see
    // `crate::shadows_said`).
    let ((img, shadows), failed) = crate::with_fallible_render_canvas(|| {
        without_graticule(map, over.hide_graticule, |map| {
            without_selection(map, over.shaped_by_selection, |map| {
                crate::frame_with_shadows_to_come(|| crate::complete(map, view, record, failed_source, env))
            })
        })
    });
    if failed {
        *allocation_failed = true;
        return Ok(None);
    }
    let Some(img) = img else { return Ok(None) };
    if !crate::NO_SHADOW_WAIT.with(std::cell::Cell::get) {
        crate::refuse_incomplete(map, (&img.partial, &img.pending_in_place), "map frame")?;
    }
    *pending |= img.tiles_pending || img.data_pending || shadows;
    let grids = (!over.grids.is_empty()).then_some((&*map, view, over.grids, over.comma));
    let (canvas, cut_here) = finish_frame(img, map, view.pixels_per_point, grids, over.sections, Some((view, over.fills)), over.shape);
    if canvas.allocation_failed() {
        *allocation_failed = true;
        return Ok(None);
    }
    *cut |= cut_here;
    Ok(Some(canvas))
}

/// [`frame_map`] without waiting for tiles still on their way, for a preview drawn while the
/// interface waits: a pan's preview, whose size is more than the frame's for the overscan slid
/// under the pointer.
pub fn frame_map_preview(map: &mut Map, camera: rustgis_map::Camera, w: f64, h: f64, ppp: f64) -> Option<Pixmap> {
    frame_map_preview_with(map, camera, w, h, ppp, &Env::default())
}

/// Map preview during a layout pan, using the same expression context as its page.
pub fn frame_map_preview_with(map: &mut Map, camera: rustgis_map::Camera, w: f64, h: f64, ppp: f64, env: &Env) -> Option<Pixmap> {
    let view = View { width: w, height: h, pixels_per_point: ppp, camera, sky: false };
    crate::render_offscreen_with(map, &view, env).map(|img| finish_frame(img, map, ppp, None, &[], None, None).0.into_pixmap())
}

/// A rendered frame map with its labels, its `grid` (drawn on `map` in `view`, with a decimal
/// comma or not), its section lines, its extent indicators' `fills` and its attribution drawn on
/// it: on its recording when it was recorded, else on its pixels. The attribution keeps clear of the grid's labels and the sections'
/// names. Also whether the attribution doesn't fit in the frame, so that its ends are cut off.
pub(super) fn finish_frame(
    img: crate::Rendered,
    map: &Map,
    ppp: f64,
    grids: Option<(&Map, &View, &[Grid], bool)>,
    sections: &[(&Section, Vec<(f64, f64)>)],
    fills: Option<(&View, &[ExtentFill])>,
    shape: Option<Drawn>,
) -> (Canvas, bool) {
    let crate::Rendered { pixmap, recorded, mut labels, mut unplaced, mut label_layers, attribution, .. } = img;
    let mut pm = recorded.unwrap_or_else(|| Canvas::from_pixmap(pixmap));
    // The grids' labels are worked out before the map's are drawn: a map label that would fall
    // under one is left out, as any label without room is (#3359).
    let size = (pm.width() as f32, pm.height() as f32);
    let mut taken = Taken::default();
    let plans: Vec<GridPlan> = grids
        .into_iter()
        .flat_map(|(map, view, list, comma)| list.iter().map(move |g| (map, view, g, comma)))
        .filter_map(|(map, view, g, comma)| plan_grid(size, map, view, g, comma, &mut taken))
        .collect();
    let mut kept_clear = Vec::new();
    let mut covered = Vec::new();
    for plan in &plans {
        let boxes = plan.boxes();
        covered.extend(plan.covered(&boxes));
        kept_clear.extend(boxes);
    }
    crate::leave_out_labels_over(&mut labels, &mut unplaced, &mut label_layers, &covered);
    crate::draw_labels(&mut pm, (&unplaced, &labels, &label_layers), map, ppp as f32);
    // The grid is a layer of its own (#1815).
    pm.layer(grids.is_some().then_some("Grid"));
    // Every grid's lines before any one's labels, so a later grid's lines cross none of them.
    plans.iter().for_each(|p| p.paint_lines(&mut pm));
    // (A grid's own halo goes before every grid's letters, not only its own.)
    for halos in [true, false] {
        plans.iter().for_each(|p| p.paint_text(&mut pm, halos));
    }
    // So are the section lines (#2863).
    pm.layer((!sections.is_empty()).then_some("Section lines"));
    if let Some((view, _)) = fills {
        draw_section_ticks(&mut pm, map, view, sections, ppp);
    }
    let points = fills.map_or((f64::from(size.0) / ppp, f64::from(size.1) / ppp), |(view, _)| (view.width, view.height));
    kept_clear.extend(draw_sections(&mut pm, sections, ppp, points, shape.unwrap_or(Drawn::Shape(&FrameShape::Rectangle))));
    pm.layer(None);
    // Before the attribution, so an opaque fill hides no credit.
    if let Some((view, fills)) = fills {
        for &(ring, from_globe, fill) in fills {
            fill_outline(&mut pm, map, view, ring, from_globe, fill);
        }
    }
    let (w, h) = (pm.width() as f32 / ppp as f32, pm.height() as f32 / ppp as f32);
    let credits = crate::attribution_text(&attribution);
    let tw = credits.as_ref().map(|(_, tw, _)| *tw);
    let inset = tw.map_or((0.0, 0.0), |tw| match shape {
        Some(s) if !s.is_box() => attribution_in_shape((w, h), tw, s, &kept_clear),
        _ => attribution_inset((w, h), tw, &kept_clear),
    });
    crate::draw_attribution(&mut pm, &attribution, ppp as f32, inset);
    let cut = tw.is_some_and(|tw| credit_leaves_frame((w, h), tw, inset, shape));
    // A credit left out of the line whole is a loss of its own, said as a map export says it.
    if credits.is_some_and(|(_, _, n)| n > 0) {
        crate::approximations::note_loss(
            "\0credits left out of a frame".to_string(),
            rustgis_data::loss::LossCode::DroppedCopyright,
            crate::credits_left_out_of_a_frame_notice(),
        );
    }
    (pm, cut)
}

/// Samples across the credit's box, per point of it, that [`credit_leaves_frame`] tests against the
/// shape: its width and height are sampled by rows and columns of this many to the point, whatever
/// the pixels the frame is drawn at, so an overhang is seen from a quarter of a point.
const CREDIT_SAMPLES: f32 = 4.0;

/// Whether the credit `tw` points wide that [`crate::draw_attribution`] writes `inset` further in
/// (up, in) on a frame `w` × `h` points reaches outside the frame's `shape`, so that its ends are
/// cut off. Judged on the credit as drawn, not on the search that placed it: its box is sampled
/// ([`CREDIT_SAMPLES`] to the point, the samples spread evenly over the box so the last one is half
/// a sample from its end) and any sample outside the shape cuts it, so an overhang over an eighth of
/// a point goes unsaid at most, at any resolution. A rectangle's credit is cut when it is wider
/// than the frame; `attribution_center` keeps it inside otherwise.
pub(super) fn credit_leaves_frame((w, h): (f32, f32), tw: f32, (bottom, right): (f32, f32), shape: Option<Drawn>) -> bool {
    // A credit with no width (empty texts) can't be cut.
    if tw <= 0.0 {
        return false;
    }
    if crate::credit_cut_off(w, tw) {
        return true;
    }
    let Some(shape) = shape.filter(|s| !s.is_box()) else { return false };
    let size = crate::ATTRIBUTION_SIZE;
    // The box [`attribution_inset`] keeps clear of the labels: the credit's width, its height with
    // its halo.
    let (x0, y0, box_h) = (crate::attribution_center(w, tw, right) - tw / 2.0, h - bottom - size * 0.9 - size * 0.8, size * 1.6);
    let (cols, rows) = ((tw * CREDIT_SAMPLES).ceil().max(1.0) as u32, (box_h * CREDIT_SAMPLES).ceil().max(1.0) as u32);
    let (Some(mut mask), Some(path)) = (Mask::new(cols, rows), Rect::from_xywh(0.0, 0.0, w, h).and_then(|r| shape_path(shape, r))) else {
        return false;
    };
    let to_samples = Transform::from_translate(-x0, -y0).post_scale(cols as f32 / tw, rows as f32 / box_h);
    mask.fill_path(&path, FillRule::Winding, false, to_samples);
    mask.data().contains(&0)
}

/// How far further in (up from the bottom, in from the right, in points) the attribution `tw`
/// points wide goes on a frame `w` × `h` points, so it covers none of the grid's bottom and right
/// `labels` (each one's edge, and its box in points: left, top, right, bottom). It goes above a
/// bottom label under it. Beside a right label, it goes left of it when it still fits in the frame
/// there, else above it; when neither fits, as far left as the frame holds it. Where none is in
/// the way, it stays in the corner.
pub(super) fn attribution_inset((w, h): (f32, f32), tw: f32, labels: &[(Edge, [f32; 4])]) -> (f32, f32) {
    let size = crate::ATTRIBUTION_SIZE;
    // Half the credit's height, its halo included, and the gap it keeps from a label.
    let (half, gap) = (size * 0.8, 2.0);
    let (mut bottom, mut right) = (0.0f32, 0.0f32);
    // The credit's foot set `gap` above a label's top `y`: how far up from the bottom that is.
    let above = |y: f32| h - size * 0.9 + half - y + gap;
    // Each move clears the label for good (the credit only goes up and left), so each label is
    // met once at most; the last resort ends the search.
    for _ in 0..=labels.len() {
        // Its whole width, where it is drawn: a credit wider than the frame runs past both edges.
        let (cx, cy) = (crate::attribution_center(w, tw, right), h - bottom - size * 0.9);
        let (x0, x1, y0, y1) = (cx - tw / 2.0, cx + tw / 2.0, cy - half, cy + half);
        let hit = labels
            .iter()
            .filter(|(e, _)| matches!(e, Edge::Bottom | Edge::Right))
            .find(|(_, b)| x0 < b[2] && b[0] < x1 && y0 < b[3] && b[1] < y1);
        match hit {
            // Left of the label, its right end `gap` short of it, when all of it stays in.
            Some((Edge::Right, b)) if b[0] - gap - tw >= 0.0 => right += x1 - (b[0] - gap),
            // Above the label, when all of it stays in.
            Some((Edge::Right, b)) if b[1] - gap - 2.0 * half >= 0.0 => bottom = above(b[1]),
            // Neither: as far left as the frame holds it (a credit wider than the frame stays put).
            Some((Edge::Right, _)) => {
                right += x0.max(0.0);
                break;
            }
            Some((_, b)) => bottom = above(b[1]),
            None => break,
        }
    }
    (bottom, right)
}

/// The most cells a shape is searched in for the attribution's place: a 5000 mm page's frame has
/// some 200 million points.
pub(super) const ATTRIBUTION_MASK_CELLS: f32 = 4_000_000.0;

/// Cells a point of that search on a `w` × `h` point frame.
pub(super) fn attribution_mask_scale((w, h): (f32, f32)) -> f32 {
    (ATTRIBUTION_MASK_CELLS / (w * h)).sqrt().min(1.0)
}

/// [`attribution_inset`] on a frame of another `shape` than a rectangle, whose box's corner the
/// shape cuts off: the credit goes on the lowest row of the shape that holds all of it clear of
/// every one of the `labels`, against the right end of its room there. One that no row holds so
/// is centred on the widest room clear of them (of rows with none, on the widest inside the
/// shape), the lowest of those as wide; on a shape lower than the credit everywhere, which has
/// no such row, it lies across the shape's middle (see [`credit_leaves_frame`] for whether that
/// leaves it cut off).
pub(super) fn attribution_in_shape((w, h): (f32, f32), tw: f32, shape: Drawn, labels: &[(Edge, [f32; 4])]) -> (f32, f32) {
    let size = crate::ATTRIBUTION_SIZE;
    // The shape at a cell a point (fewer on a huge frame), cut as the frame's drawing is
    // ([`shape_path`]).
    let scale = attribution_mask_scale((w, h));
    let (cols, rows) = ((w * scale).ceil().max(1.0) as u32, (h * scale).ceil().max(1.0) as u32);
    let Some(mut mask) = Mask::new(cols, rows) else { return (0.0, 0.0) };
    let Some(path) = Rect::from_xywh(0.0, 0.0, w, h).and_then(|r| shape_path(shape, r)) else { return (0.0, 0.0) };
    mask.fill_path(&path, FillRule::Winding, true, Transform::from_scale(scale, scale));
    // The rows the credit takes, its halo included, and the gaps at its right and from a label.
    let band = ((size * 1.6 * scale).ceil() as u32).min(rows);
    let (margin, gap) = (crate::ATTRIBUTION_MARGIN, 2.0);
    // The room it needs across, in cells.
    let room = (tw + margin) * scale;
    // Per column, how many rows up to this one are inside the shape.
    let mut inside = vec![0u32; cols as usize];
    // The credit's right end and its foot on the lowest row holding it; of the widest room, its
    // length clear of the labels (with none, inside the shape), its middle and its foot.
    let middle = path.bounds();
    let across = ((middle.left() + middle.right()) / 2.0 * scale, (middle.top() + middle.bottom()) / 2.0 * scale + band as f32 / 2.0);
    let (mut lowest, mut widest) = (None, ((0u32, 0u32), across.0, across.1));
    for (y, line) in mask.data().chunks_exact(cols as usize).enumerate() {
        for (n, &a) in inside.iter_mut().zip(line) {
            // Wholly inside: a cell half covered would let the credit past the edge by half a cell.
            *n = if a == u8::MAX { *n + 1 } else { 0 };
        }
        let foot = y as u32 + 1;
        if foot < band {
            continue;
        }
        let (top, foot) = ((foot - band) as f32, foot as f32);
        // Each label's box with its gap, in cells.
        let in_row: Vec<[f32; 4]> = labels
            .iter()
            .map(|(_, b)| [b[0] - gap, b[1] - gap, b[2] + gap, b[3] + gap].map(|v| v * scale))
            .filter(|b| b[1] < foot && top < b[3])
            .collect();
        // The columns in a row inside the shape, and those of them clear of the labels.
        let (mut run, mut free) = (0u32, 0u32);
        for (x, &n) in inside.iter().enumerate() {
            let full = n >= band;
            let x = x as f32;
            run = if full { run + 1 } else { 0 };
            free = if full && !in_row.iter().any(|b| x < b[2] && b[0] < x + 1.0) { free + 1 } else { 0 };
            let found = (free, if free == 0 { run } else { 0 });
            if run > 0 && (found > widest.0 || (found == widest.0 && foot > widest.2)) {
                let length = if free > 0 { free } else { run };
                widest = (found, x + 1.0 - length as f32 / 2.0, foot);
            }
            // The rightmost room of the lowest row wins.
            if free as f32 >= room {
                lowest = Some((x + 1.0, foot));
            }
        }
    }
    // Where [`crate::draw_attribution`] centres a credit this far in and up.
    let (cx, foot) = match lowest {
        Some((end, foot)) => (end / scale - margin - tw / 2.0, foot),
        None => (widest.1 / scale, widest.2),
    };
    let cy = (foot - band as f32 / 2.0) / scale;
    (h - size * 0.9 - cy, w - cx - tw.min(w) / 2.0 - margin)
}

/// The border of a frame shaped by `rings` (each cut to the frame's unit square) in `r` (#3457):
/// their sides, less those the cut laid along the box's edges, where the polygons go on past the
/// frame or the cut ran back along it.
pub(super) fn rings_border(rings: &[Vec<(f64, f64)>], r: Rect) -> Option<tiny_skia::Path> {
    let on_box = |a: (f64, f64), b: (f64, f64)| (a.0 == b.0 && (a.0 == 0.0 || a.0 == 1.0)) || (a.1 == b.1 && (a.1 == 0.0 || a.1 == 1.0));
    let at = |(u, v): (f64, f64)| (r.x() + u as f32 * r.width(), r.y() + v as f32 * r.height());
    let mut pb = PathBuilder::new();
    for ring in rings {
        let sides = || ring.iter().copied().zip(ring.iter().copied().cycle().skip(1));
        if !sides().any(|(a, b)| on_box(a, b)) {
            // Wholly inside the box: closed, so its first corner is joined as the others.
            for (i, c) in ring.iter().enumerate() {
                let (x, y) = at(*c);
                if i == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
            }
            pb.close();
            continue;
        }
        // Started after a side along the box, so a run of sides across the ring's first corner
        // is drawn as one line, its corners joined.
        let start = sides().position(|(a, b)| on_box(a, b)).map_or(0, |i| i + 1);
        let mut open = false;
        for (a, b) in sides().cycle().skip(start).take(ring.len()) {
            if on_box(a, b) {
                open = false;
                continue;
            }
            if !open {
                let (x, y) = at(a);
                pb.move_to(x, y);
                open = true;
            }
            let (x, y) = at(b);
            pb.line_to(x, y);
        }
    }
    pb.finish()
}

pub(super) fn shape_path(shape: Drawn, r: Rect) -> Option<tiny_skia::Path> {
    // Rings in the frame's unit square, each closed.
    let rings = |rings: &mut dyn Iterator<Item = Vec<(f64, f64)>>| {
        let mut pb = PathBuilder::new();
        for ring in rings {
            for (i, (u, v)) in ring.into_iter().enumerate() {
                let (px, py) = (r.x() + u as f32 * r.width(), r.y() + v as f32 * r.height());
                if i == 0 { pb.move_to(px, py) } else { pb.line_to(px, py) }
            }
            pb.close();
        }
        pb.finish()
    };
    match shape {
        Drawn::Rings(each) => rings(&mut each.iter().cloned()),
        Drawn::Shape(FrameShape::Rectangle | FrameShape::Layer { .. }) => Some(PathBuilder::from_rect(r)),
        Drawn::Shape(FrameShape::Circle) => {
            let d = r.width().min(r.height());
            PathBuilder::from_oval(Rect::from_xywh(r.x() + (r.width() - d) / 2.0, r.y() + (r.height() - d) / 2.0, d, d)?)
        }
        Drawn::Shape(FrameShape::Ellipse) => PathBuilder::from_oval(r),
        Drawn::Shape(s @ FrameShape::Polygon(_)) => rings(&mut std::iter::once(s.outline())),
    }
}

/// The ground a map frame on `map` shows through camera `cam`, `w` by `h` points, for its legend to
/// list only what lies on it (#4495): the outline of its box ([`frame_outline_lonlat`]). `None`, so
/// its legend counts every feature at its scale as before, for a frame of another `shape` (a
/// circle, an ellipse, a polygon or a layer's shapes), which shows less than its box, and where
/// the outline can't stand for the ground ([`rustgis_map::ground::Ground::from_lonlat`]).
pub(super) fn ground_at(
    map: &Map,
    cam: &rustgis_map::Camera,
    (w, h): (f64, f64),
    shape: &FrameShape,
) -> Option<rustgis_map::ground::Ground> {
    if !matches!(shape, FrameShape::Rectangle) {
        return None;
    }
    rustgis_map::ground::Ground::from_lonlat(&frame_outline_lonlat(map, cam, w, h))
}

/// [`ground_at`] of the map frame element `frame`, on its map `map`, as the page draws it: what its
/// legend lists ([`LegendAsked::ground`]). `None` for an element that isn't a map frame.
pub fn frame_ground(map: &Map, frame: &rustgis_map::layout::Element) -> Option<rustgis_map::ground::Ground> {
    let ElementKind::MapFrame { center, scale, bearing, pitch, shape, .. } = &frame.kind else { return None };
    let cam = frame_camera(map, *center, *scale, *bearing, *pitch);
    ground_at(map, &cam, (frame.w * PT_PER_MM, frame.h * PT_PER_MM), shape)
}

/// The lon/lat outline of what a frame shows, `None` where an edge has no place on the Earth (off
/// the disc of a frame on the globe, or outside a custom projection's domain): the outline breaks
/// there rather than cutting across the map it is drawn on, and reaches the place where the edge
/// leaves it (#2369).
pub(super) fn frame_outline_lonlat(map: &Map, cam: &rustgis_map::Camera, w: f64, h: f64) -> Vec<Option<Coord>> {
    let n = 16;
    let edge = |t: f64, side: usize| match side {
        0 => (t * w, 0.0),
        1 => (w, t * h),
        2 => ((1.0 - t) * w, h),
        _ => (0.0, (1.0 - t) * h),
    };
    // A frame on the globe is read through the globe as it draws it (#2348), with a gap where an
    // edge runs off the disc: one that shows the globe whole has no edge on it, and no outline.
    let globe = map.projection.is_globe().then(|| rustgis_map::globe::Globe::new(cam, w, h));
    let at = |(sx, sy): (f64, f64)| match &globe {
        Some(g) => g.inverse(sx, sy),
        None => map.to_lonlat(cam.to_map(sx, sy, w, h)),
    };
    // A frame on the globe has its longitudes kept continuous, a turn added or taken where they
    // cross ±180°, so on a flat frame the outline doesn't jump across the map there. A flat
    // frame's are drawn where they are.
    let mut last: Option<f64> = None;
    let mut ring = Vec::with_capacity(4 * n + 8);
    let mut push = |c: Option<Coord>| {
        let c = match (globe.is_some(), c, last) {
            (true, Some(c), Some(p)) => Some(Coord::new(c.x + 360.0 * ((p - c.x) / 360.0).round(), c.y)),
            _ => c,
        };
        if let Some(c) = c {
            last = Some(c.x);
        }
        ring.push(c);
    };
    let mut first = None;
    let mut prev: Option<((f64, f64), Option<Coord>)> = None;
    // Every side's samples, and the first again to close the ring.
    for i in 0..=4 * n {
        let p = edge((i % n) as f64 / n as f64, (i / n) % 4);
        let c = match first {
            Some(f) if i == 4 * n => f,
            _ => at(p),
        };
        first.get_or_insert(c);
        // Between a sample with a place and one without, the place where the edge leaves the
        // Earth, found by bisecting (24 halvings take a sixteenth of the edge to well under a
        // millionth of it): without it the outline stops up to a sample short of it.
        if let Some((q, b)) = prev
            && b.is_some() != c.is_some()
        {
            let (mut inside, mut outside, mut found) = if b.is_some() { (q, p, b) } else { (p, q, c) };
            for _ in 0..24 {
                let mid = ((inside.0 + outside.0) / 2.0, (inside.1 + outside.1) / 2.0);
                match at(mid) {
                    Some(m) => (inside, found) = (mid, Some(m)),
                    None => outside = mid,
                }
            }
            push(found);
        }
        push(c);
        prev = Some((p, c));
    }
    ring
}

/// The map frames of a page georeferenced for a PDF ([`frame_viewports`], #1191).
#[derive(Debug, Default)]
pub struct Georeferenced {
    /// The georeferenced frames, in drawing order, each in the rectangles no frame drawn over it
    /// covers (`uncovered`): no two overlap, so a reader never has two to choose from.
    pub viewports: Vec<crate::pdf::Viewport>,
    /// The frames that couldn't be, by id and name, with why.
    pub left_out: Vec<(u32, String, &'static str)>,
    /// The frames whose coordinate system can't be written as WKT (a grid shift, or a projection
    /// WKT1 has no name for), by id and name:
    /// georeferenced by their corners in longitude/latitude, which put the places of a 9 × 9 grid
    /// over the frame within [`MAX_CORNER_FIT_MM`] of where they are drawn (`corner_fit_mm`).
    pub by_corners: Vec<(u32, String)>,
}

/// How far, on paper, a frame georeferenced by its corners in longitude/latitude may put a place
/// from where the frame draws it: past it, the frame is left out (#1191).
pub const MAX_CORNER_FIT_MM: f64 = 0.5;

/// Each visible map frame of `layout` as a PDF viewport ([`crate::pdf::Viewport`]): its place on
/// the page as a page drawn at `dpi` places it, its corners' latitude and longitude, and its
/// map's coordinate system as WKT. A frame on the globe or tilted shows no flat map to measure
/// on, so it is left out, as is one on another body than the Earth, one whose map is missing,
/// one with a corner off the Earth, one across its projection's edge (the 180° meridian) and one
/// whose system has no WKT and whose corners alone would misplace it. A frame drawn over another,
/// left out or not, is cut out of the other's viewport, so that the other's coordinates don't show
/// through it: a viewport without coordinates would do it by the standard (the last viewport
/// holding a point is taken, ISO 32000-1, 12.9.2), but Acrobat Reader doesn't take one.
pub fn frame_viewports(layout: &Layout, maps: &[Map], dpi: f64) -> Georeferenced {
    let mut out = Georeferenced::default();
    // A frame is drawn from a whole pixel of the page ([`draw_page`]), whose pixels are stretched
    // over its paper: the viewport is that box, in millimetres.
    let (wpx, hpx, k) = page_geometry(layout, dpi);
    let (sx, sy) = (layout.width / f64::from(wpx.max(1)), layout.height / f64::from(hpx.max(1)));
    let frames: Vec<_> = layout
        .elements
        .iter()
        .filter(|e| e.visible && matches!(e.kind, ElementKind::MapFrame { .. }))
        // Rounded as `draw_page` rounds them, in single precision, so the box is the drawn one.
        .map(|e| (e, [f64::from(((e.x * k) as f32).round()) * sx, f64::from(((e.y * k) as f32).round()) * sy, e.w * k * sx, e.h * k * sy]))
        .collect();
    for (i, (e, placed)) in frames.iter().enumerate() {
        let ElementKind::MapFrame { map, center, scale, bearing, pitch, shape, .. } = &e.kind else { continue };
        // A viewport is a rectangle: one for a shaped frame over another would give its places
        // where the page shows the other's map, around the shape. (It still cuts the other.) One
        // its layer's polygons can't shape is drawn as its rectangle (#3457).
        let shaped = || match shape {
            FrameShape::Rectangle => false,
            FrameShape::Layer { .. } => map_index(maps, map)
                .and_then(|i| maps.get(i))
                .is_some_and(|m| shape_rings(m, e, rustgis_map::layout::frame_camera(m, *center, *scale, *bearing, *pitch)).is_some()),
            _ => true,
        };
        let over =
            |[x, y, w, h]: [f64; 4]| x < placed[0] + placed[2] && placed[0] < x + w && y < placed[1] + placed[3] && placed[1] < y + h;
        if frames[..i].iter().any(|(_, r)| over(*r)) && shaped() {
            out.left_out.push((
                e.id,
                e.name.clone(),
                "it isn't a rectangle and is drawn over another frame, whose map shows around its shape",
            ));
            continue;
        }
        let Some(m) = map_index(maps, map).and_then(|i| maps.get(i)) else {
            out.left_out.push((e.id, e.name.clone(), "its map is missing"));
            continue;
        };
        if !placed.iter().all(|v| v.is_finite()) {
            out.left_out.push((e.id, e.name.clone(), "its place on the page isn't a number"));
            continue;
        }
        // What the frames drawn over it leave of it.
        let mut shown = vec![*placed];
        for (_, over) in &frames[i + 1..] {
            shown = shown.into_iter().flat_map(|r| uncovered(r, *over)).collect();
            // Past the most, it is left out: cutting on would only make more.
            if shown.len() > MAX_VIEWPORTS_A_FRAME {
                break;
            }
        }
        if shown.is_empty() {
            out.left_out.push((e.id, e.name.clone(), "the frames drawn over it cover all of it"));
            continue;
        }
        if shown.len() > MAX_VIEWPORTS_A_FRAME {
            out.left_out.push((e.id, e.name.clone(), "too many frames are drawn over it"));
            continue;
        }
        match frame_viewport(e, *placed, &shown, m, rustgis_map::layout::frame_camera(m, *center, *scale, *bearing, *pitch)) {
            Ok((v, exact)) => {
                if !exact {
                    out.by_corners.push((e.id, e.name.clone()));
                }
                out.viewports.extend(v);
            }
            Err(why) => out.left_out.push((e.id, e.name.clone(), why)),
        }
    }
    out
}

/// The most rectangles a frame's viewport is cut into by the frames drawn over it; past it, the
/// frame is left out.
pub(super) const MAX_VIEWPORTS_A_FRAME: usize = 64;

/// A strip narrower than this, in millimetres, left of a frame beside one drawn over it, is
/// dropped: no one points into it.
pub(super) const MIN_STRIP_MM: f64 = 0.01;

/// Rectangle `r` (x, y, width, height) without `cut`: up to four rectangles, the bands above and
/// below the cut, and beside it between them.
pub(super) fn uncovered(r: [f64; 4], cut: [f64; 4]) -> Vec<[f64; 4]> {
    let (x0, y0, x1, y1) = (r[0], r[1], r[0] + r[2], r[1] + r[3]);
    let (cx0, cy0, cx1, cy1) = (cut[0].max(x0), cut[1].max(y0), (cut[0] + cut[2]).min(x1), (cut[1] + cut[3]).min(y1));
    if cx0 >= cx1 || cy0 >= cy1 {
        return vec![r];
    }
    [(x0, y0, x1, cy0), (x0, cy1, x1, y1), (x0, cy0, cx0, cy1), (cx1, cy0, x1, cy1)]
        .into_iter()
        .filter(|(a, b, c, d)| c - a >= MIN_STRIP_MM && d - b >= MIN_STRIP_MM)
        .map(|(a, b, c, d)| [a, b, c - a, d - b])
        .collect()
}

/// How far, in millimetres on paper, a reader that fits a frame's corners in longitude/latitude
/// (`corners`, latitude then longitude, clockwise from the top-left) puts the places on a 9 × 9
/// grid over it, its edges included, from where the frame, `w` × `h` points seen by `cam`, draws
/// them: the worst of them, the fit being exact at the corners. `None` when one of them isn't on
/// the map.
pub(super) fn corner_fit_mm(corners: &[(f64, f64); 4], map: &Map, cam: &rustgis_map::Camera, w: f64, h: f64) -> Option<f64> {
    let [tl, tr, br, bl] = *corners;
    let mut worst: f64 = 0.0;
    // A 9 × 9 grid over the frame, its edges included (the corners are exact).
    let grid = (0..=8).flat_map(|i| (0..=8).map(move |j| (f64::from(i) / 8.0, f64::from(j) / 8.0)));
    for (u, t) in grid {
        // Between the corners, as the unit square's (`/LPTS`) is filled: bilinearly.
        let mix = |a: f64, b: f64, c: f64, d: f64| (1.0 - u) * (1.0 - t) * a + u * (1.0 - t) * b + u * t * c + (1.0 - u) * t * d;
        let (lat, lon) = (mix(tl.0, tr.0, br.0, bl.0), mix(tl.1, tr.1, br.1, bl.1));
        let at = map.to_map(Coord::new((lon + 540.0).rem_euclid(360.0) - 180.0, lat))?;
        let (x, y) = cam.try_to_screen(at, w, h)?;
        // `f64::max` ignores NaN: a sample that isn't a number is no fit.
        let off = (x - u * w).hypot(y - t * h);
        if !off.is_finite() {
            return None;
        }
        worst = worst.max(off);
    }
    (worst.is_finite()).then_some(worst / PT_PER_MM)
}

/// Frame `e` of `map`, placed at `placed` (millimetres: x, y, width, height) and seen by `cam`, as
/// a viewport for each rectangle of it in `shown`, and whether it is in the map's own coordinate
/// system (else in longitude/latitude, by its corners).
pub(super) fn frame_viewport(
    e: &rustgis_map::layout::Element,
    placed: [f64; 4],
    shown: &[[f64; 4]],
    map: &Map,
    cam: rustgis_map::Camera,
) -> Result<(Vec<crate::pdf::Viewport>, bool), &'static str> {
    use rustgis_data::raster::{crs, wkt};
    if map.projection.is_globe() {
        return Err("it shows the globe");
    }
    if map.projection == rustgis_map::Projection::Engineering {
        return Err("it is a local engineering drawing, with no place on the globe");
    }
    // Its coordinates are another body's, which an Earth system would misplace.
    if !map.body().is_earth() {
        return Err("it is on another body than the Earth");
    }
    if cam.pitch.abs() > 1e-9 {
        return Err("it is tilted");
    }
    // The map's coordinate system: its WKT and EPSG code, and its PROJ definition (whose datum
    // the corners are given on).
    let (system, def) = match &map.projection {
        rustgis_map::Projection::Custom(code) => {
            let (def, label) = rustgis_map::projection::lookup(code).map_err(|_| "its projection can't be read")?;
            let lower = code.trim().to_ascii_lowercase();
            let digits = lower.strip_prefix("epsg").map_or(lower.as_str(), |r| r.trim_start_matches([':', ' ']));
            let epsg = digits.parse::<u16>().ok().filter(|_| digits.bytes().all(|b| b.is_ascii_digit()));
            let text = match epsg {
                Some(c) => wkt::to_wkt(crs::Crs::Epsg(c)),
                None => wkt::proj4_to_wkt(&def, &label),
            };
            (text.map(|t| (t, epsg)), Some(def))
        }
        _ => (wkt::to_wkt(crs::Crs::WebMercator).map(|t| (t, Some(3857))), None),
    };
    let (w, h) = (e.w * PT_PER_MM, e.h * PT_PER_MM);
    // The latitude and longitude of the frame's point `(sx, sy)` (points from its top-left).
    let place = |sx: f64, sy: f64| -> Result<(f64, f64), &'static str> {
        let m = cam.try_to_map(sx, sy, w, h).ok_or("a corner is off the Earth")?;
        let c = map.to_lonlat(m).ok_or("a corner is off the Earth")?;
        // A corner past the projection's edge (Web Mercator's world repeated across 180°) is at a
        // longitude past ±180°, or comes back elsewhere: a reader, which takes longitudes within
        // ±180°, would put it on the other side of the world. (In longitude/latitude, below, the
        // corners are kept within half a turn of each other instead.)
        let back = map.to_map(c).ok_or("a corner is off the Earth")?;
        let elsewhere = (back.x - m.x).abs() > 1e-6 * m.x.abs().max(1.0) || (back.y - m.y).abs() > 1e-6 * m.y.abs().max(1.0);
        if elsewhere || (system.is_some() && c.x.abs() > 180.0) {
            return Err("it crosses its projection's edge (the 180° meridian)");
        }
        // On the system's own datum, as a reader that takes its WKT reads them.
        let c = match (&system, &def) {
            (Some(_), Some(def)) => crs::lonlat_on_datum_of(def, c).ok_or("its corners can't be moved onto its datum")?,
            _ => c,
        };
        // A value no PDF number can be (from a hostile project) is no place.
        if !(c.x.is_finite() && c.y.is_finite()) {
            return Err("a corner is off the Earth");
        }
        Ok((c.y, c.x))
    };
    // Clockwise from the top-left, as `/LPTS` takes them.
    let corners_of = |[x0, y0, x1, y1]: [f64; 4]| -> Result<[(f64, f64); 4], &'static str> {
        Ok([place(x0, y0)?, place(x1, y0)?, place(x1, y1)?, place(x0, y1)?])
    };
    let mut corners = corners_of([0.0, 0.0, w, h])?;
    let exact = system.is_some();
    let (wkt, epsg) = match &system {
        Some((text, code)) => (text.clone(), *code),
        None => {
            // In longitude/latitude the corners are fitted as they are: across 180° they are kept
            // within half a turn of the first, so that the frame isn't taken to span the world.
            let first = corners[0].1;
            for c in &mut corners {
                c.1 = first + ((c.1 - first + 540.0).rem_euclid(360.0) - 180.0);
            }
            // A reader is right at the corners only: the frame is written if, between them, it
            // puts no place more than half a millimetre on paper from where the frame draws it.
            match corner_fit_mm(&corners, map, &cam, w, h) {
                Some(off) if off <= MAX_CORNER_FIT_MM => {}
                Some(_) => {
                    return Err(
                        "its coordinate system can't be written as WKT, and its corners alone would put places more than 0.5 mm off",
                    );
                }
                None => return Err("its coordinate system can't be written as WKT, and a place between its corners is off the map"),
            }
            (wkt::to_wkt(crs::Crs::LonLat).ok_or("its projection can't be read")?, Some(4326))
        }
    };
    let first = corners[0].1;
    let mut viewports = Vec::with_capacity(shown.len());
    for r in shown {
        // The rectangle's corners in the frame's points, the frame being `placed` on the page.
        let to = |mm: f64, from: f64, size: f64, pts: f64| (mm - from) / size * pts;
        let (x0, y0) = (to(r[0], placed[0], placed[2], w), to(r[1], placed[1], placed[3], h));
        let (x1, y1) = (to(r[0] + r[2], placed[0], placed[2], w), to(r[1] + r[3], placed[1], placed[3], h));
        let mut corners = if *r == placed { corners } else { corners_of([x0, y0, x1, y1])? };
        if !exact {
            for c in &mut corners {
                c.1 = first + ((c.1 - first + 540.0).rem_euclid(360.0) - 180.0);
            }
        }
        let measure = crate::pdf::GeoMeasure { corners, wkt: wkt.clone(), projected: exact, epsg };
        viewports.push(crate::pdf::Viewport { name: e.name.clone(), rect_mm: *r, measure });
    }
    Ok((viewports, exact))
}

/// A ring (longitude, latitude), broken at each `None`, placed on a flat map for drawing: where its
/// points go on the map's world, whose middle (its camera's centre) is at `mid`. `from_globe`: the
/// ring is a frame on the globe's, its longitudes run on across ±180° rather than kept in a world.
///
/// A frame on the globe has its whole ring shifted a turn east or west if that brings the middle
/// of its longitudes nearer the map's middle, as they run on from its first point (#2348), which
/// can be on the other side of ±180° from it: one shift for all keeps it in one piece on a map
/// that doesn't wrap. A flat frame's ring is placed where it is. Then a ring that a map can't show in one piece
/// is cut at the map's edge as the map cuts features (#209), each piece brought into the map's
/// world and running to the edge (#2369): any ring on a world projection, which wraps at its edge
/// (on Robinson centred on 150°E at -30°, with its datum's margin), and on Web Mercator, which
/// doesn't, a globe frame's around a pole, which runs a whole turn, at ±180°.
pub(super) fn ring_on_flat(map: &Map, mid: Option<Coord>, ring: &[Option<Coord>], from_globe: bool) -> Vec<Option<Coord>> {
    use rustgis_data::Geometry;
    let RingTurn { shift, around_pole, .. } = ring_turn(mid, ring, from_globe);
    let shifted = ring.iter().map(|c| c.map(|c| Coord::new(c.x + shift, c.y)));
    let Some(cut) = edge_cut(map, around_pole) else { return shifted.collect() };
    let shifted: Vec<Option<Coord>> = shifted.collect();
    let runs = shifted.split(Option::is_none).map(|r| r.iter().flatten().copied().collect()).collect();
    // A line cut is a line: the `else` is never taken.
    let Geometry::Line(pieces) = cut(&Geometry::Line(runs)) else {
        return shifted;
    };
    pieces.into_iter().flat_map(|p| p.into_iter().map(Some).chain([None])).collect()
}

/// How a flat map cuts a ring's shape at its edge, as it cuts features (#209): `None` where it
/// takes it whole, on Web Mercator unless the ring runs round a pole.
fn edge_cut(map: &Map, around_pole: bool) -> Option<impl Fn(&rustgis_data::Geometry) -> rustgis_data::Geometry> {
    let edge = match &map.flat() {
        rustgis_map::projection::Flat::Custom(p) => p.edge().copied(),
        rustgis_map::projection::Flat::Mercator => None,
    };
    (edge.is_some() || around_pole).then_some(move |g: &rustgis_data::Geometry| {
        let (lon0, margin) = edge.map_or((0.0, None), |e| (e.lon - 180.0, Some(e)));
        rustgis_map::antimeridian::cut_with_margin(g, lon0, &|lat| margin.map_or(0.0, |e| e.stray_at(lat)))
    })
}

/// How [`ring_on_flat`] takes a ring: the turn of longitude it moves it by to sit by the map's
/// middle, whether it runs round a pole (which is not moved), and the middle of its longitudes,
/// unless it does.
struct RingTurn {
    shift: f64,
    around_pole: bool,
    middle: Option<f64>,
}

fn ring_turn(mid: Option<Coord>, ring: &[Option<Coord>], from_globe: bool) -> RingTurn {
    let (west, east) = ring.iter().flatten().fold((f64::INFINITY, f64::NEG_INFINITY), |(w, e), c| (w.min(c.x), e.max(c.x)));
    let around_pole = from_globe && east - west >= 360.0 - 1e-6;
    let middle = (!around_pole && west <= east).then_some((west + east) / 2.0);
    let shift = match (middle.filter(|_| from_globe), mid) {
        (Some(middle), Some(mid)) => 360.0 * ((mid.x - middle) / 360.0).round(),
        _ => 0.0,
    };
    RingTurn { shift, around_pole, middle }
}

/// Moves a complete extent ring onto the turn containing `mid`, and closes a ring round a pole
/// over that pole. Extent rings read from globe frames are clockwise and keep their longitudes
/// continuous, so their direction selects the pole unambiguously.
fn close_extent_ring(mut closed: Vec<Coord>, mid: Option<Coord>, ring: &[Option<Coord>], from_globe: bool) -> (Vec<Coord>, bool) {
    let RingTurn { shift, around_pole, .. } = ring_turn(mid, ring, from_globe);
    closed.iter_mut().for_each(|c| c.x += shift);
    if around_pole && let (Some(&a), Some(&z)) = (closed.first(), closed.last()) {
        let pole = if z.x < a.x { 90.0 } else { -90.0 };
        closed.extend([Coord::new(z.x, pole), Coord::new(a.x, pole), a]);
    }
    (closed, around_pole)
}

/// Whether `ring` contains `centre` on any longitude turn that lies within the ring's span.
fn extent_ring_contains_centre(ring: &[Coord], centre: Coord) -> bool {
    let (west, east) = ring.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(west, east), c| (west.min(c.x), east.max(c.x)));
    if !west.is_finite() || !east.is_finite() || !centre.x.is_finite() || !centre.y.is_finite() {
        return false;
    }
    // A frame's ring spans at most a few turns; a wider span is no frame and gets no fill.
    let (first, last) = (((west - centre.x) / 360.0).ceil(), ((east - centre.x) / 360.0).floor());
    if !first.is_finite() || !last.is_finite() || last < first || last - first > 4.0 {
        return false;
    }
    (0..=(last - first) as u8).any(|k| {
        let shifted = Coord::new(centre.x + (first + f64::from(k)) * 360.0, centre.y);
        west <= shifted.x && shifted.x <= east && rustgis_data::geometry::ring_contains(ring, shifted)
    })
}

/// Upper bound on `|cos(lat)|` over the linear latitude interval between `a_lat` and `b_lat`
/// (in degrees); returns `1.0` when the interval crosses the equator or leaves `[-90, 90]`.
fn chord_cos_max(a_lat: f64, b_lat: f64) -> f64 {
    if (-90.0..=90.0).contains(&a_lat) && (-90.0..=90.0).contains(&b_lat) {
        if a_lat * b_lat <= 0.0 { 1.0 } else { a_lat.abs().min(b_lat.abs()).to_radians().cos() }
    } else {
        1.0
    }
}

/// Sub-interval of `[0, 1]` queued by [`find_visible_chord_t`] with its view-frame `z` values and
/// upper bound.
struct ChordInterval {
    lo: f64,
    z_lo: f64,
    hi: f64,
    z_hi: f64,
    bound: f64,
}

/// Searches `t` in `(0, 1)` for a point on `(a.x + d_lon * t, a.y + d_lat * t)` visible on `g`,
/// using best-first branch-and-bound on the view-frame `z` component.
///
/// Along a linear longitude/latitude path `p(t)`, both the first derivative (`|z'| <= L`) and
/// second derivative (`|z''| <= M2`) are bounded analytically on the unit sphere, so on `[lo, hi]`
/// of width `w = hi - lo`, `max z(t)` cannot exceed either `0.5 * (z_lo + z_hi + L * w)` or the
/// quadratic interpolation bound `max(z_lo, z_hi) + 0.125 * M2 * w^2`. Sub-intervals whose tighter
/// bound stays at or below `g.horizon()` cannot cross the visible disc and are pruned immediately.
fn find_visible_chord_t(g: &rustgis_map::globe::Globe, a: Coord, d_lon: f64, d_lat: f64) -> Option<f64> {
    if !a.is_finite() || !d_lon.is_finite() || !d_lat.is_finite() {
        return None;
    }
    let lon_rad = d_lon.to_radians();
    let lat_rad = d_lat.to_radians();
    let cos_max = chord_cos_max(a.y, a.y + d_lat);
    let lip = (lon_rad * cos_max).hypot(lat_rad);
    if lip <= 0.0 || !lip.is_finite() {
        return None;
    }
    // Exact bound on ||e''(t)||^2 = (a^2 + b^2)^2 cos^2(lat) + (4 a^2 b^2 + b^4) sin^2(lat).
    let (a2, b2) = (lon_rad * lon_rad, lat_rad * lat_rad);
    let m2 = (a2 + b2).max(lat_rad.abs() * (4.0 * a2 + b2).sqrt());
    let upper_bound = |z_lo: f64, z_hi: f64, w: f64| {
        let c1 = 0.5 * (z_lo + z_hi + lip * w);
        let c2 = z_lo.max(z_hi) + 0.125 * m2 * w * w;
        c1.min(c2)
    };
    let h = g.horizon();
    let sample_z = |t: f64| {
        let p = Coord::new(a.x + d_lon * t, a.y + d_lat * t);
        if !p.is_finite() {
            return None;
        }
        let z = g.to_view(p)[2];
        z.is_finite().then_some(z)
    };
    let (z0, z1) = (sample_z(0.0)?, sample_z(1.0)?);
    let ub0 = upper_bound(z0, z1, 1.0);
    if !ub0.is_finite() || ub0 <= h {
        return None;
    }
    // The quadratic bound prunes non-peak sub-intervals in O(log(1/eps)) splits even for
    // sub-pixel grazing arcs; cap total expansions to guard hostile inputs.
    const MAX_STEPS: usize = 256;
    let mut stack = Vec::with_capacity(32);
    stack.push(ChordInterval { lo: 0.0, z_lo: z0, hi: 1.0, z_hi: z1, bound: ub0 });
    for _ in 0..MAX_STEPS {
        let Some((best_idx, _)) = stack.iter().enumerate().max_by(|(_, p), (_, q)| p.bound.total_cmp(&q.bound)) else {
            break;
        };
        let cur = stack.swap_remove(best_idx);
        if cur.bound <= h {
            break;
        }
        let mid = 0.5 * (cur.lo + cur.hi);
        let Some(z_mid) = sample_z(mid) else { continue };
        if z_mid > h {
            return Some(mid);
        }
        let half = mid - cur.lo;
        let left_ub = upper_bound(cur.z_lo, z_mid, half);
        if left_ub > h {
            stack.push(ChordInterval { lo: cur.lo, z_lo: cur.z_lo, hi: mid, z_hi: z_mid, bound: left_ub });
        }
        let right_ub = upper_bound(z_mid, cur.z_hi, half);
        if right_ub > h {
            stack.push(ChordInterval { lo: mid, z_lo: z_mid, hi: cur.hi, z_hi: cur.z_hi, bound: right_ub });
        }
    }
    None
}

/// Strokes the ring `ring` (longitude, latitude) on a frame's map `width` points wide: another
/// frame's extent, as an extent indicator shows it, broken at each `None`. `from_globe`: the ring
/// is a frame on the globe's, its longitudes run on across ±180° rather than kept in a world.
pub(super) fn outline_lonlat(pm: &mut Canvas, map: &Map, view: &View, ring: &[Option<Coord>], from_globe: bool, color: Rgba, width: f32) {
    let ppp = view.pixels_per_point as f32;
    // On a globe, through the globe as the frame draws it, breaking behind its horizon (#2348):
    // through the flat camera the outline lands off the area once it is away from the centre.
    let globe = map.projection.is_globe().then(|| rustgis_map::globe::Globe::new(&view.camera, view.width, view.height));
    let placed;
    let ring = match globe {
        Some(_) => ring,
        None => {
            placed = ring_on_flat(map, map.to_lonlat(view.camera.center), ring, from_globe);
            &placed[..]
        }
    };
    let project = |c: Coord| match &globe {
        Some(g) => g.forward(c),
        // A tilted frame's outline breaks where it passes behind the eye, and any frame's where
        // its projection can't show the place (#2369).
        None => map.to_map(c).and_then(|m| view.camera.try_to_screen(m, view.width, view.height)),
    };
    let mut pb = PathBuilder::new();
    let mut first = true;
    let mut push = |at: Option<(f64, f64)>| {
        let Some((x, y)) = at else {
            first = true;
            return;
        };
        let (x, y) = (x as f32 * ppp, y as f32 * ppp);
        if first {
            pb.move_to(x, y);
            first = false;
        } else {
            pb.line_to(x, y);
        }
    };
    let mut previous: Option<(Coord, Option<(f64, f64)>)> = None;
    for &c in ring {
        let at = c.and_then(project);
        if let (Some((last, last_at)), Some(c)) = (previous, c) {
            // Samples can straddle ±180° on a regional projection without a wrapping edge:
            // follow their short arc rather than bisect across the other side of the map.
            let d_lon = (c.x - last.x + 540.0).rem_euclid(360.0) - 180.0;
            let d_lat = c.y - last.y;
            let at_t = |t: f64| Coord::new(last.x + d_lon * t, last.y + d_lat * t);
            let bisect_t = |mut inside: f64, mut outside: f64, mut found: Option<(f64, f64)>| {
                for _ in 0..24 {
                    let mid = 0.5 * (inside + outside);
                    match project(at_t(mid)) {
                        Some(point) => (inside, found) = (mid, Some(point)),
                        None => outside = mid,
                    }
                }
                (inside, found)
            };
            if last_at.is_some() != at.is_some() {
                // Reach the overview's projection boundary or globe rim, rather than stop at the
                // last sample inside it (#2433, #2643). Keep the valid side of 24 halvings.
                let (inside, outside, found) = if last_at.is_some() { (0.0, 1.0, last_at) } else { (1.0, 0.0, at) };
                push(bisect_t(inside, outside, found).1);
            } else if let Some(g) = &globe
                && last_at.is_none()
                && at.is_none()
            {
                // Chord case (#2643): two consecutive samples behind a globe's horizon can still
                // span a visible arc across the disc; search adaptively for a visible interior
                // point, bisect both rim crossings, and step along the visible arc.
                if let Some(t_mid) = find_visible_chord_t(g, last, d_lon, d_lat) {
                    let mid_pt = project(at_t(t_mid));
                    let (t_enter, enter_pt) = bisect_t(t_mid, 0.0, mid_pt);
                    let (t_exit, exit_pt) = bisect_t(t_mid, 1.0, mid_pt);
                    // Approximate visible arc length in radians for step sizing.
                    let cos_max = chord_cos_max(last.y, last.y + d_lat);
                    let span_rad = (d_lon.to_radians() * cos_max).hypot(d_lat.to_radians()) * (t_exit - t_enter);
                    let steps = ((span_rad / 0.035).ceil() as usize).clamp(1, 64);
                    push(enter_pt);
                    for k in 1..steps {
                        let t = t_enter + (t_exit - t_enter) * (k as f64 / steps as f64);
                        push(project(at_t(t)));
                    }
                    push(exit_pt);
                    push(None);
                }
            }
        }
        push(at);
        previous = c.map(|c| (c, at));
    }
    if let Some(p) = pb.finish() {
        pm.stroke_path(&p, &paint(color, 1.0), &Stroke { width: width * ppp, ..Stroke::default() }, Transform::identity(), None);
    }
}

/// Fills what the ring `ring` encloses on a frame's map (#4019), as an extent indicator's fill
/// under its outline ([`outline_lonlat`]): a clear fill draws nothing. Cut as the map cuts a
/// polygon: along the limb on a globe, and on a world projection at its edge, each side filled to
/// it. On a globe, a complete ring wholly behind the limb that encloses the overview's centre
/// fills the whole visible backdrop disc.
// shortcut: a ring with a gap (a source edge with no place on the Earth) is outlined, not filled,
// and one past a projection's domain or behind a tilted view's eye is closed straight across. A
// wholly hidden ring's containment uses its longitude/latitude samples and planar edges, not great
// circles: a frame ring has 16 samples a side, so a long edge between samples is treated as
// straight in longitude/latitude.
pub(super) fn fill_outline(pm: &mut Canvas, map: &Map, view: &View, ring: &[Option<Coord>], from_globe: bool, fill: Rgba) {
    use rustgis_data::Geometry;
    if fill.a() == 0 {
        return;
    }
    let globe = map.projection.is_globe().then(|| rustgis_map::globe::Globe::new(&view.camera, view.width, view.height));
    let Some(closed) = ring.iter().copied().collect::<Option<Vec<Coord>>>() else { return };
    let ppp = view.pixels_per_point;
    let mut pb = PathBuilder::new();
    let mut add = |points: &mut dyn Iterator<Item = (f64, f64)>| {
        for (n, (x, y)) in points.enumerate() {
            let (x, y) = ((x * ppp) as f32, (y * ppp) as f32);
            if n == 0 { pb.move_to(x, y) } else { pb.line_to(x, y) }
        }
        pb.close();
    };
    if let Some(g) = globe {
        let vectors = crate::globe_ring_vectors(&g, &closed);
        if !vectors.is_empty() {
            add(&mut vectors.into_iter().map(|v| g.project(v)));
        } else {
            // `globe_ring_vectors` also returns nothing for a short ring. Only replace a complete
            // frame boundary whose same densified great-circle vectors are all behind the limb.
            let densified = crate::Ctx::globe_vectors(&g, &closed);
            if densified.len() < 3 || !densified.iter().all(|v| v[2] <= g.horizon()) {
                return;
            }
            // The camera target is the overview's geographic centre. Unlike inverting a screen
            // point, it remains defined when a tilted globe moves the disc centre away from the
            // target or makes that screen point miss the Earth.
            let centre = map.to_lonlat(view.camera.center);
            let (contained, _) = close_extent_ring(closed, centre, ring, from_globe);
            if !centre.is_some_and(|c| extent_ring_contains_centre(&contained, c)) {
                return;
            }
            // Match the globe backdrop's disc primitive and tilt stretch exactly. This avoids a
            // second polygonal approximation whose chords could leave clear pixels at a large
            // limb.
            let (cx, cy) = g.center();
            let (cx, cy, radius) = ((cx * ppp) as f32, (cy * ppp) as f32, (g.disc_radius() * ppp) as f32);
            if let Some(path) = PathBuilder::from_circle(cx, cy, radius) {
                pm.fill_path(&path, &paint(fill, 1.0), FillRule::Winding, crate::stretch_about(cy, crate::disc_stretch(&g)), None);
            }
            return;
        }
    } else {
        let (closed, around_pole) = close_extent_ring(closed, map.to_lonlat(view.camera.center), ring, from_globe);
        let mut polygon = Geometry::Polygon(vec![vec![closed]]);
        if let Some(cut) = edge_cut(map, around_pole) {
            polygon = cut(&polygon);
        }
        let Geometry::Polygon(pieces) = polygon else { return };
        for piece in pieces.iter().filter_map(|p| p.first()) {
            // In steps of a degree, as the side cut along the map's edge is two points on a curve.
            let dense = piece.windows(2).flat_map(|w| {
                let (a, z) = (w[0], w[1]);
                let n = (a.x - z.x).abs().max((a.y - z.y).abs()).ceil().clamp(1.0, 360.0) as u32;
                (0..n).map(move |i| {
                    let t = f64::from(i) / f64::from(n);
                    Coord::new(a.x + (z.x - a.x) * t, a.y + (z.y - a.y) * t)
                })
            });
            let on_map = dense.filter_map(|c| map.to_map(c));
            add(&mut on_map.filter_map(|m| view.camera.try_to_screen(m, view.width, view.height)));
        }
    }
    if let Some(p) = pb.finish() {
        pm.fill_path(&p, &paint(fill, 1.0), FillRule::Winding, Transform::identity(), None);
    }
}

/// Where a map frame of `map` at `center` and `scale`, `size` mm large and facing north, draws the
/// number of its outline of another such frame of the same map, `of` its centre, scale and size
/// (#3394): in mm from the frame's top left. `None` where it draws none.
pub fn extent_number_mm(
    map: &Map,
    center: Coord,
    scale: f64,
    (w, h): (f64, f64),
    (of_center, of_scale, (of_w, of_h)): (Coord, f64, (f64, f64)),
) -> Option<(f64, f64)> {
    let pt = rustgis_map::layout::PT_PER_MM;
    let camera = |center, scale| rustgis_map::layout::frame_camera(map, center, scale, 0.0, 0.0);
    let view = View { width: w * pt, height: h * pt, pixels_per_point: 1.0, camera: camera(center, scale), sky: false };
    let of = camera(of_center, of_scale);
    let ring = frame_outline_lonlat(map, &of, of_w * pt, of_h * pt);
    let middle = map.to_lonlat(of.center).filter(|_| ring.iter().any(Option::is_some))?;
    let (x, y) = place_lonlat(map, &view, middle, &ring, map.projection.is_globe())?;
    let (x, y) = (f64::from(x) / pt, f64::from(y) / pt);
    ((0.0..w).contains(&x) && (0.0..h).contains(&y)).then_some((x, y))
}

/// The places of numbers of `size` pixels (their font size), with the ones that fall on one
/// another (outlines with one centre, or close ones: within `size` each way, linked to the first
/// by a chain of such pairs) spread in a row across their middle, in list order, 1.3 × `size`
/// apart (room for two-digit numbers), each keeping its own height. A number the row would land
/// on joins it. A row is used only where `fits` says every place of it is usable and it is near
/// no number laid before; else the group keeps its places, as without a row. Numbers nowhere near
/// another keep theirs (#3528).
pub(super) fn set_apart(places: &[(f32, f32)], size: f32, fits: impl Fn((f32, f32)) -> bool) -> Vec<(f32, f32)> {
    let near = |a: (f32, f32), b: (f32, f32)| (a.0 - b.0).abs() < size && (a.1 - b.1).abs() < size;
    let mut out = places.to_vec();
    let mut placed = vec![false; places.len()];
    for first in 0..places.len() {
        if placed[first] {
            continue;
        }
        placed[first] = true;
        let mut group = vec![first];
        let mut at = 0;
        while at < group.len() {
            for other in 0..places.len() {
                if !placed[other] && near(places[group[at]], places[other]) {
                    placed[other] = true;
                    group.push(other);
                }
            }
            at += 1;
        }
        if group.len() < 2 {
            continue;
        }
        loop {
            group.sort_unstable();
            let middle = group.iter().map(|&i| places[i].0).sum::<f32>() / group.len() as f32;
            let row: Vec<(f32, f32)> = group
                .iter()
                .enumerate()
                .map(|(k, &i)| (middle + (k as f32 - (group.len() - 1) as f32 / 2.0) * size * 1.3, places[i].1))
                .collect();
            // A number not yet placed that the row would land on joins it, and the row is laid again.
            let joining: Vec<usize> = (0..places.len()).filter(|&i| !placed[i] && row.iter().any(|&p| near(p, places[i]))).collect();
            if joining.is_empty() {
                // A row on a number outside the group (one already laid) would only move the overlap there.
                let clear = out.iter().enumerate().all(|(i, &p)| group.contains(&i) || row.iter().all(|&at| !near(at, p)));
                if clear && row.iter().all(|&at| fits(at)) {
                    for (&i, at) in group.iter().zip(row) {
                        out[i] = at;
                    }
                }
                break;
            }
            for i in joining {
                placed[i] = true;
                group.push(i);
            }
        }
    }
    out
}

/// Where a frame's map shows `c` (longitude, latitude), the middle of the frame outlined by
/// `ring`, in pixels of its drawing: moved and cut as [`outline_lonlat`] moves and cuts that ring,
/// so it falls with the outline, on the piece holding it. `None` where the map can't show it.
pub(super) fn place_lonlat(map: &Map, view: &View, c: Coord, ring: &[Option<Coord>], from_globe: bool) -> Option<(f32, f32)> {
    let (x, y) = if map.projection.is_globe() {
        rustgis_map::globe::Globe::new(&view.camera, view.width, view.height).forward(c)
    } else {
        let mid = map.to_lonlat(view.camera.center);
        let RingTurn { shift, middle, .. } = ring_turn(mid, ring, from_globe);
        // A globe frame's ring runs on from its first point, which can leave it a turn from its
        // middle's longitude: the middle is brought to the ring's turn, then moved with it.
        let own = middle.filter(|_| from_globe).map_or(0.0, |m| 360.0 * ((m - c.x) / 360.0).round());
        let c = Coord::new(c.x + own + shift, c.y);
        // Moved already, so only cut at the map's edge; as a ring of no length, since the cut
        // takes lines.
        let placed = ring_on_flat(map, mid, &[Some(c), Some(c)], false);
        let c = placed.into_iter().flatten().next()?;
        map.to_map(c).and_then(|m| view.camera.try_to_screen(m, view.width, view.height))
    }?;
    let ppp = view.pixels_per_point as f32;
    Some((x as f32 * ppp, y as f32 * ppp))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Hostile longitudes far from the centre end the turn search at once, without a fill.
    #[test]
    fn a_ring_at_hostile_longitudes_encloses_no_centre() {
        let square = |x: f64| {
            vec![Coord::new(x, -1.0), Coord::new(x + 1.0, -1.0), Coord::new(x + 1.0, 1.0), Coord::new(x, 1.0), Coord::new(x, -1.0)]
        };
        assert!(!extent_ring_contains_centre(&square(1e300), Coord::new(0.0, 0.0)));
        assert!(!extent_ring_contains_centre(&square(-1e308), Coord::new(0.0, 0.0)));
        assert!(!extent_ring_contains_centre(
            &[Coord::new(-1e308, 0.0), Coord::new(1e308, 0.0), Coord::new(0.0, 1.0)],
            Coord::new(0.0, 0.5)
        ));
        assert!(extent_ring_contains_centre(&square(359.5), Coord::new(0.0, 0.0)));
    }
}
