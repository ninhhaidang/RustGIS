//! Features merged before they're drawn ([`crate::Layer::merged`], #882 piece 8d): the polygons
//! of one class as one shape, without the outlines between neighbours, and its lines joined end to
//! end where two of them meet, so dashes and markers run on along the joined line.
//!
//! A merge is made on the projected shapes at full detail and kept with the layer ([`Kept`]) until
//! the rows drawn, their geometry, the map or the renderer change: panning draws it again without
//! merging, and zooming thins the merge kept ([`Kept::thinned`]) rather than merging again.
//! Selection, identify, labels and editing keep the features themselves.

use std::borrow::Cow;
use std::collections::HashMap;
use std::sync::{Arc, Weak};

use rustgis_data::Geometry;
use rustgis_geom::{Coord, Extent};

use crate::Renderer;

/// The features of one class merged: drawn in place of its first row's feature (`row`), with
/// that row's style, the class's other polygons or lines drawing nothing. A polygon with a place
/// the map can't draw (a vertex beyond a bounded projection's edge) is its own shape at its own
/// row, as it is drawn unmerged: the part of it the map can draw is drawn.
#[derive(Clone, Debug)]
pub struct Shape {
    pub row: usize,
    pub geometry: Geometry,
    pub extent: Extent,
}

/// A merge kept with its layer, and what it was made from: `None` for a merge refused as larger
/// than memory allows ([`merge`]).
#[derive(Debug, Default)]
pub struct Kept {
    key: Option<Key>,
    /// The renderer that classed the rows merged, and a digest of their classes under it.
    renderer: Option<Renderer>,
    classes: Option<u64>,
    shapes: Option<Arc<Vec<Shape>>>,
    /// The merge thinned for the levels of detail drawn last ([`Kept::thinned`]), at most
    /// [`crate::lod::LEVELS_KEPT`] (a tilted view's bands draw at several in one frame).
    at_level: Vec<(i32, Arc<Vec<Shape>>)>,
    /// The layer's vertices at a geometry revision of a geometry allocation
    /// ([`crate::Layer::merge_fits_projected`]): a revision alone can come back (undo, rows read
    /// in in place of others).
    vertices: Option<(u64, Weak<()>, usize)>,
}

/// What a merge was made from: the projected shapes (their allocation), the rows drawn, and what
/// classes them, all checked without classing a row again.
#[derive(Clone, Debug)]
pub struct Key {
    /// The shapes merged: where the projected geometry lives (a new allocation when it is made
    /// again) and how many.
    pub shapes: usize,
    pub count: usize,
    /// The map drawn on (its projection).
    pub view: String,
    /// A digest of the rows drawn ([`digest`]).
    pub rows: u64,
    /// The layer's geometry and projection revisions: an edit or a projection made again makes the
    /// merge again even where a new copy reuses the old one's place in memory.
    pub revs: (u64, u64),
    /// Its features' geometry ([`rustgis_data::Features::geometry_key`]): a row's geometry
    /// replaced in place, untouched, is new geometry.
    pub geometry: Weak<()>,
    /// Its features' values ([`rustgis_data::Features::allocation_key`]), which any edit changes:
    /// a value a class is read from.
    pub values: Weak<rustgis_data::Table>,
    /// The drawing scale (its bits) and series page (feature, number and name) a class expression
    /// reads, when the renderer classes by one.
    pub class_env: Option<(Option<u64>, Option<(u64, usize, String)>)>,
    /// Lines keep their direction ([`lines`]): the layer draws arrows or markers along them.
    pub directed: bool,
}

impl PartialEq for Key {
    fn eq(&self, o: &Key) -> bool {
        self.shapes == o.shapes
            && self.count == o.count
            && self.view == o.view
            && self.rows == o.rows
            && self.revs == o.revs
            && self.geometry.ptr_eq(&o.geometry)
            && self.values.ptr_eq(&o.values)
            && self.class_env == o.class_env
            && self.directed == o.directed
    }
}

impl Kept {
    /// The merge made from `key` with `renderer`, made by `make` when the one kept was made from
    /// anything else (`None`: refused as too large). A renderer changed in its symbols alone (a
    /// colour, a width) keeps the merge: its rows are classed again (`classes`, a digest of each
    /// row's class) and merged again only when a class differs, so a symbol edit costs one pass
    /// over the rows, not a merge.
    pub fn get_or_make(
        &mut self,
        key: Key,
        renderer: &Renderer,
        classes: impl Fn() -> u64,
        make: impl FnOnce() -> Option<Vec<Shape>>,
    ) -> Option<Arc<Vec<Shape>>> {
        let same_key = self.key.as_ref() == Some(&key);
        if same_key && self.renderer.as_ref() == Some(renderer) {
            return self.shapes.clone();
        }
        let now = classes();
        if !(same_key && self.classes == Some(now)) {
            // The old merge goes before the new one is made: the two are never held together.
            self.shapes = None;
            self.at_level.clear();
            self.shapes = make().map(Arc::new);
            self.key = Some(key);
        }
        self.renderer = Some(renderer.clone());
        self.classes = Some(now);
        self.shapes.clone()
    }

    /// The merge kept, thinned within `level`'s tolerance ([`crate::lod::tolerance`]): made once
    /// a level from the merge at full detail, so the edges neighbours shared, gone before
    /// thinning, leave no slivers. The levels drawn last are kept ([`crate::lod::LEVELS_KEPT`]).
    /// A line's thinned extent can be up to the tolerance smaller than its own.
    pub fn thinned(&mut self, level: i32) -> Option<Arc<Vec<Shape>>> {
        let shapes = self.shapes.as_ref()?;
        if let Some(at) = self.at_level.iter().position(|(l, _)| *l == level) {
            let kept = self.at_level.remove(at);
            let thin = Arc::clone(&kept.1);
            self.at_level.push(kept);
            return Some(thin);
        }
        // A thinned copy holds at most the merge's vertices: room for it is planned before it is
        // made, the older levels let go first, and none made when there isn't (drawn apart).
        while self.at_level.len() >= crate::lod::LEVELS_KEPT.max(1) {
            self.at_level.remove(0);
        }
        let need = shapes.iter().map(|s| vertex_count(&s.geometry)).fold(0usize, usize::saturating_add);
        if need > room(BYTES_PER_THIN_VERTEX) {
            // The older levels are let go, which a later frame's limit sees; this one draws apart.
            self.at_level.clear();
            return None;
        }
        let tolerance = crate::lod::tolerance(level);
        let thin: Vec<Shape> = shapes
            .iter()
            .map(|s| {
                let geometry = crate::lod::thin(&s.geometry, tolerance);
                Shape { row: s.row, extent: geometry.extent(), geometry }
            })
            .collect();
        let thin = Arc::new(thin);
        self.at_level.push((level, Arc::clone(&thin)));
        Some(thin)
    }

    /// The vertices `count` gives at geometry revision `rev` of allocation `geometry`, counted
    /// once for the two.
    pub fn vertices_at(&mut self, rev: u64, geometry: Weak<()>, count: impl FnOnce() -> usize) -> usize {
        match &self.vertices {
            Some((at, of, n)) if *at == rev && of.ptr_eq(&geometry) => *n,
            _ => {
                let n = count();
                self.vertices = Some((rev, geometry, n));
                n
            }
        }
    }

    /// Whether a merge is kept.
    pub fn holds(&self) -> bool {
        self.shapes.is_some()
    }

    /// Lets the merge go (memory being released): the next drawing makes it again.
    pub fn clear(&mut self) {
        *self = Kept::default();
    }
}

/// A digest of `rows`: two drawings of the same rows, in the same classes ([`Key`]), merge alike.
pub fn digest(rows: &[usize]) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    rows.hash(&mut h);
    h.finish()
}

/// A digest of `rows` and the class each is in (`class`): a renderer whose symbols alone changed
/// gives the same ([`Kept::get_or_make`]).
pub fn class_digest(rows: &[usize], class: impl Fn(usize) -> Option<usize>) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    for &row in rows {
        (row, class(row)).hash(&mut h);
    }
    h.finish()
}

/// What merging takes beyond the shapes drawn, per vertex merged: the polygons' copy for the
/// union (16 B), the union's own work and result (some 64 B) and the merged shape (16 B).
pub const BYTES_PER_VERTEX: u64 = 96;

/// What a thinned copy of a merge takes per vertex ([`Kept::thinned`]): its coordinate and its
/// share of the parts holding it.
pub const BYTES_PER_THIN_VERTEX: u64 = 24;

/// The vertices a copy for a merge, costing `bytes` each, may hold: planned
/// ([`rustgis_data::memory::planned`]), never fewer than [`MIN_VERTICES`] (as a merge has)
/// ([`ROOM_AT_MOST`] in tests).
pub fn room(bytes: u64) -> usize {
    ROOM_AT_MOST.with(std::cell::Cell::get).unwrap_or_else(|| rustgis_data::memory::planned(MIN_VERTICES, usize::MAX, bytes))
}

/// The vertices merged at least, where the memory isn't known ([`rustgis_data::memory::planned`]).
pub const MIN_VERTICES: usize = 1 << 20;

thread_local! {
    /// The most vertices this thread merges, in place of what memory allows: for tests of a merge
    /// refused, which memory alone would refuse only for a layer of millions of vertices.
    #[doc(hidden)]
    pub static AT_MOST: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
    /// The vertices a copy for a merge may hold, in place of the planned limit ([`room`]).
    #[doc(hidden)]
    pub static ROOM_AT_MOST: std::cell::Cell<Option<usize>> = const { std::cell::Cell::new(None) };
}

/// The features of `rows` (`geometry` gives each row's projected shape) merged class by class
/// (`class`; `None` is a class too, the renderer's only symbol or its other values): one [`Shape`]
/// per class with a polygon or a line among its rows, in the order of each class's first row, and
/// one for each polygon with a place the map can't draw or part with no area. Points aren't merged:
/// a class of points alone gives none; lines keep their direction when `directed` ([`lines`]).
/// `None` when its polygons and lines, or the merge made of them, have more vertices than memory
/// allows merging ([`BYTES_PER_VERTEX`] each, [`rustgis_data::memory::planned`]).
///
/// Classes are merged on as many threads as there are classes, as RustGIS's thread setting allows
/// and the scratch memory holds for the biggest class, from [`crate::lod::THREADS_FROM_VERTICES`]
/// vertices; each class's polygons are one union, with no Cancel check inside it: SMV25's 76,487
/// buildings of one class take some 0.46 s in a release build, once for a merge kept with its layer
/// ([`Kept`]).
pub fn merge(rows: &[usize], drawn: crate::Shapes<'_>, class: impl Fn(usize) -> Option<usize>, directed: bool) -> Option<Vec<Shape>> {
    let mut at: HashMap<Option<usize>, usize> = HashMap::new();
    let mut classes: Vec<Vec<usize>> = Vec::new();
    for &row in rows {
        let i = *at.entry(class(row)).or_insert_with(|| {
            classes.push(Vec::new());
            classes.len() - 1
        });
        if let Some(list) = classes.get_mut(i) {
            list.push(row);
        }
    }
    let class_vertices: Vec<usize> =
        classes.iter().map(|rows| rows.iter().map(|&r| drawn_vertices(drawn, r)).fold(0usize, usize::saturating_add)).collect();
    let vertices = class_vertices.iter().copied().fold(0usize, usize::saturating_add);
    let limit =
        AT_MOST.with(std::cell::Cell::get).unwrap_or_else(|| rustgis_data::memory::planned(MIN_VERTICES, usize::MAX, BYTES_PER_VERTEX));
    if vertices > limit {
        return None;
    }
    // As many threads as the scratch memory holds, each merging a class as big as the biggest
    // (one from [`crate::lod::THREADS_FROM_VERTICES`] vertices).
    let biggest = class_vertices.iter().copied().max().unwrap_or(0).saturating_mul(usize::try_from(BYTES_PER_VERTEX).unwrap_or(usize::MAX));
    let threads =
        crate::lod::threads_for(vertices, biggest, rustgis_data::threads::for_items(classes.len()), rustgis_data::memory::thread_scratch());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let done = std::sync::Mutex::new(Vec::<(usize, Vec<Shape>)>::new());
    let work = || {
        loop {
            let i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            let Some(rows) = classes.get(i) else { break };
            let shapes = merge_class(rows, drawn, directed);
            done.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push((i, shapes));
        }
    };
    std::thread::scope(|scope| {
        // A thread the system refuses costs speed: the others, and this one, take its classes.
        for _ in 1..threads {
            let _ = std::thread::Builder::new().spawn_scoped(scope, work);
        }
        work();
    });
    let mut done = done.into_inner().unwrap_or_else(std::sync::PoisonError::into_inner);
    done.sort_by_key(|(i, _)| *i);
    let shapes: Vec<Shape> = done.into_iter().flat_map(|(_, shapes)| shapes).collect();
    // A union can make more than it was given (a grid of crossing strips: a hole per cell); what
    // comes out is held, so it is checked against the same limit and let go past it.
    let made = shapes.iter().map(|s| vertex_count(&s.geometry)).fold(0usize, usize::saturating_add);
    (made <= limit).then_some(shapes)
}

/// The vertices of a polygon or line `g` (0 for others): what a merge of it holds.
fn vertex_count(g: &Geometry) -> usize {
    match g {
        Geometry::Polygon(p) => p.iter().flatten().map(Vec::len).sum(),
        Geometry::Line(p) => p.iter().map(Vec::len).sum(),
        _ => 0,
    }
}

/// [`vertex_count`] of row `r` as drawn, without building it.
fn drawn_vertices(drawn: crate::Shapes<'_>, r: usize) -> usize {
    match drawn.kind(r) {
        Some(rustgis_data::GeometryType::Polygon | rustgis_data::GeometryType::Polyline) => drawn.coord_count(r),
        _ => 0,
    }
}

/// The shapes of one class's `rows` ([`merge`]), one a row: its polygons, and its lines, each
/// merged in place of its own first row (a layer can hold both); a polygon with a place the map
/// can't draw, or a part with no area, as it is at its row (a part joining the union's shape where
/// that is placed at its row); the polygons as they are when their union comes out empty. Its
/// points aren't merged.
fn merge_class(rows: &[usize], drawn: crate::Shapes<'_>, directed: bool) -> Vec<Shape> {
    // A polygon the union would leave out is drawn as unmerged instead: one with a place that
    // isn't finite whole, and any part with no area (rings collapsed to a line, still outlined
    // unmerged) on its own, while the row's other parts merge.
    let flat_ring = |r: &Vec<Coord>| has_no_area(r);
    let finite = |p: &Vec<Vec<Vec<Coord>>>| p.iter().flatten().flatten().all(|c| c.x.is_finite() && c.y.is_finite());
    let mut shapes = Vec::new();
    // The polygons for the union, row by row: `None`, the row's own, read again for the union
    // rather than held all at once.
    let mut whole: Vec<(usize, Option<Geometry>)> = Vec::new();
    let own = |r: usize, g: Geometry| Shape { row: r, extent: g.extent(), geometry: g };
    for &r in rows {
        if drawn.kind(r) != Some(rustgis_data::GeometryType::Polygon) {
            continue;
        }
        let Some(g) = drawn.get(r) else { continue };
        let Geometry::Polygon(p) = &*g else { continue };
        if !finite(p) {
            shapes.push(own(r, g.into_owned()));
            continue;
        }
        let (flat, area): (Vec<_>, Vec<_>) = p.iter().partition(|rings| rings.first().is_none_or(flat_ring));
        if flat.is_empty() {
            whole.push((r, None));
            continue;
        }
        shapes.push(own(r, Geometry::Polygon(flat.into_iter().cloned().collect())));
        if !area.is_empty() {
            whole.push((r, Some(Geometry::Polygon(area.into_iter().cloned().collect()))));
        }
    }
    // A line with a place that isn't finite (beyond a bounded projection's edge) is drawn as
    // unmerged too: its ends there would meet those of unrelated lines.
    // (Its parts are read where they are kept, not built.)
    let mut line_rows = Vec::new();
    for &r in rows {
        let Some(mut parts) = drawn.line_parts(r) else { continue };
        if parts.all(|p| p.iter().all(|c| c.x.is_finite() && c.y.is_finite())) {
            line_rows.push(r);
        } else if let Some(g) = drawn.get(r) {
            shapes.push(own(r, g.into_owned()));
        }
    }
    let first_line = line_rows.first().copied();
    let first_polygon = whole.first().map(|(r, _)| *r);
    /// The polygons `w` stands for, read again from `drawn` where they are the row's own.
    fn read<'w>(drawn: crate::Shapes<'w>, w: &'w (usize, Option<Geometry>)) -> Option<Cow<'w, Geometry>> {
        match &w.1 {
            Some(g) => Some(Cow::Borrowed(g)),
            None => drawn.get(w.0),
        }
    }
    let union = polygons(whole.iter().filter_map(|w| read(drawn, w)));
    if union.is_none() {
        // Nothing came of the union (all snapped away on its grid): each stays as it is.
        shapes.extend(whole.iter().filter_map(|w| read(drawn, w).map(|g| own(w.0, g.into_owned()))));
    }
    let joined = join_parts(line_rows.iter().filter_map(|&r| drawn.line_parts(r)).flatten(), directed);
    let merged = [(first_polygon, union), (first_line, joined)];
    for (row, merged) in merged {
        if let (Some(row), Some(geometry)) = (row, merged) {
            let extent = geometry.extent();
            shapes.push(Shape { row, geometry, extent });
        }
    }
    shapes.sort_by_key(|s| s.row);
    // One shape a row, as a row draws one: a row's part with no area, beside the union placed at
    // the same row, becomes a part of it rather than being drawn over.
    let mut one: Vec<Shape> = Vec::with_capacity(shapes.len());
    for s in shapes {
        match (one.last_mut(), s.geometry) {
            (Some(last), Geometry::Polygon(more)) if last.row == s.row && matches!(last.geometry, Geometry::Polygon(_)) => {
                if let Geometry::Polygon(parts) = &mut last.geometry {
                    parts.extend(more);
                }
                last.extent = last.geometry.extent();
            }
            (_, geometry) => one.push(Shape { geometry, ..s }),
        }
    }
    one
}

/// The polygons among `geoms` as one, their shared edges gone (`None`: none, or all empty). One
/// union on the calling thread with no Cancel check inside it ([`merge`]). Given at full detail:
/// shapes thinned each on its own would no longer share their edges, and the union would leave
/// slivers between them ([`Kept::thinned`] thins the merge instead).
pub fn polygons<G: std::borrow::Borrow<Geometry>>(geoms: impl Iterator<Item = G>) -> Option<Geometry> {
    let ring = |r: &Vec<Coord>| geo::LineString::from(r.iter().map(|c| geo::Coord { x: c.x, y: c.y }).collect::<Vec<_>>());
    // Each geometry converted as it comes, and let go.
    let mut polys: Vec<geo::Polygon<f64>> = Vec::new();
    for g in geoms {
        let Geometry::Polygon(p) = g.borrow() else { continue };
        polys.extend(p.iter().filter_map(|rings| {
            let (outer, holes) = rings.split_first()?;
            Some(geo::Polygon::new(ring(outer), holes.iter().map(ring).collect()))
        }));
    }
    if polys.is_empty() {
        return None;
    }
    // On the fine grid: the coarse one's rounding across a large layer can leave pinholes where
    // neighbours meet, each drawn as a ring with its outline.
    let union = rustgis_data::overlay::union_all_fine(polys.iter());
    let back = |l: &geo::LineString<f64>| l.0.iter().map(|c| Coord::new(c.x, c.y)).collect::<Vec<_>>();
    let parts: Vec<Vec<Vec<Coord>>> =
        union.0.iter().map(|p| std::iter::once(back(p.exterior())).chain(p.interiors().iter().map(back)).collect()).collect();
    (!parts.is_empty()).then_some(Geometry::Polygon(parts))
}

/// The lines among `geoms` joined end to end where exactly two of them meet (`None`: none). A
/// line is turned round to join one it meets end to end, never cut, unless `directed` (arrows or
/// markers follow each line's direction): then only a line's end joins the next one's start, and
/// never a line to its own reverse. Where three or more meet they stay apart, as do a ring's ends.
pub fn lines<'a>(geoms: impl Iterator<Item = &'a Geometry>, directed: bool) -> Option<Geometry> {
    let parts = geoms
        .filter_map(|g| match g {
            Geometry::Line(p) => Some(p),
            _ => None,
        })
        .flatten()
        .map(Vec::as_slice);
    join_parts(parts, directed)
}

/// [`lines`] of the parts of lines, each a run of its vertices, borrowed where they are kept.
fn join_parts<'a>(parts: impl Iterator<Item = &'a [Coord]>, directed: bool) -> Option<Geometry> {
    let parts: Vec<&[Coord]> = parts.filter(|p| p.len() >= 2).collect();
    // A part drawn twice (the same places, either way round) is one line: joined to its double it
    // would run back over itself.
    let mut seen = std::collections::HashSet::new();
    let parts: Vec<&[Coord]> = parts
        .into_iter()
        .filter(|p| {
            let bits = |c: &Coord| (if c.x == 0.0 { 0 } else { c.x.to_bits() }, if c.y == 0.0 { 0 } else { c.y.to_bits() });
            let forward: Vec<(u64, u64)> = p.iter().map(bits).collect();
            let backward: Vec<(u64, u64)> = forward.iter().rev().copied().collect();
            // Kept in its direction, a part drawn the other way round is another line.
            let key = if directed { forward } else { forward.clone().min(backward) };
            seen.insert(key)
        })
        .collect();
    if parts.is_empty() {
        return None;
    }
    // Exactly equal places meet: 0.0 and -0.0 too.
    let bits = |v: f64| if v == 0.0 { 0 } else { v.to_bits() };
    let key = |c: &Coord| (bits(c.x), bits(c.y));
    // The parts' ends at each place: (part, its last end).
    let mut at: HashMap<(u64, u64), Vec<(usize, bool)>> = HashMap::new();
    for (i, p) in parts.iter().enumerate() {
        at.entry(key(&p[0])).or_default().push((i, false));
        at.entry(key(&p[p.len() - 1])).or_default().push((i, true));
    }
    // The other part ending at the place `c`, when exactly two ends meet there and the other
    // isn't `part`'s own (a ring's ends).
    let other = |c: &Coord, part: usize| -> Option<(usize, bool)> {
        match at.get(&key(c))?.as_slice() {
            [a, b] if a.0 != b.0 => Some(if a.0 == part { *b } else { *a }),
            _ => None,
        }
    };
    // Kept in its direction, a part isn't joined to its own reverse: the line drawn each way is
    // two lines, each with its arrow, not one running there and back.
    let back_again = |a: usize, b: usize| directed && parts[a].len() == parts[b].len() && parts[a].iter().eq(parts[b].iter().rev());
    let mut used = vec![false; parts.len()];
    let mut joined = Vec::new();
    for start in 0..parts.len() {
        if used[start] {
            continue;
        }
        // Back from `start` to the first part of its run (or round a ring of parts back to it).
        let (mut first, mut reversed) = (start, false);
        let mut steps = 0;
        loop {
            let p = parts[first];
            let head = if reversed { &p[p.len() - 1] } else { &p[0] };
            match other(head, first) {
                Some((q, q_last)) if !used[q] && q != start && steps < parts.len() && (q_last || !directed) && !back_again(first, q) => {
                    // `q` comes before: run forwards when its last end meets this head.
                    first = q;
                    reversed = !q_last;
                    steps += 1;
                }
                _ => break,
            }
        }
        // Forwards from there, joining each next part.
        let mut line: Vec<Coord> = Vec::new();
        let (mut part, mut rev) = (first, reversed);
        loop {
            used[part] = true;
            let p = parts[part];
            let mut pts: Vec<Coord> = if rev { p.iter().rev().copied().collect() } else { p.to_vec() };
            if !line.is_empty() {
                pts.remove(0);
            }
            line.extend(pts);
            let tail = *line.last().unwrap_or(&p[0]);
            match other(&tail, part) {
                Some((q, q_last)) if !used[q] && (!q_last || !directed) && !back_again(part, q) => {
                    part = q;
                    rev = q_last;
                }
                _ => break,
            }
        }
        joined.push(line);
    }
    Some(Geometry::Line(joined))
}

/// Whether `ring` has no area within the rounding of its coordinates: measured from its first
/// vertex, so that places far from the origin (LV95's millions of metres) round only by their own
/// size, with the shoelace sum allowed the error that rounding gives (four units in the last place
/// of the ring's largest coordinate, times the coordinates' sizes). A real polygon, a thin one too, has
/// more area than that.
fn has_no_area(ring: &[Coord]) -> bool {
    let Some(o) = ring.first() else { return true };
    let largest = ring.iter().fold(1.0f64, |m, c| m.max(c.x.abs()).max(c.y.abs()));
    let ulp = 4.0 * f64::EPSILON * largest;
    let (sum, size) = ring.windows(2).fold((0.0f64, 0.0f64), |(sum, size), w| {
        let (ax, ay, bx, by) = (w[0].x - o.x, w[0].y - o.y, w[1].x - o.x, w[1].y - o.y);
        (sum + ax * by - bx * ay, size + ax.abs() + ay.abs() + bx.abs() + by.abs())
    });
    sum.abs() <= ulp * size
}
#[cfg(test)]
mod tests {
    use super::*;

    /// Each of `g`, as a row to merge.
    fn refs(g: &[Geometry]) -> Vec<Option<&Geometry>> {
        g.iter().map(Some).collect()
    }

    fn square(x: f64, y: f64) -> Geometry {
        let c = |a: f64, b: f64| Coord::new(a, b);
        Geometry::Polygon(vec![vec![vec![c(x, y), c(x + 1.0, y), c(x + 1.0, y + 1.0), c(x, y + 1.0), c(x, y)]]])
    }

    fn line(pts: &[(f64, f64)]) -> Geometry {
        Geometry::Line(vec![pts.iter().map(|&(x, y)| Coord::new(x, y)).collect()])
    }

    #[test]
    fn neighbours_merge_into_one_shape_and_apart_ones_stay_apart() {
        let g = [square(0.0, 0.0), square(1.0, 0.0), square(5.0, 0.0)];
        let Some(Geometry::Polygon(parts)) = polygons(g.iter()) else { panic!("no merge") };
        assert_eq!(parts.len(), 2, "{parts:?}");
        let areas: Vec<usize> = parts.iter().map(|p| p[0].len()).collect();
        assert!(areas.iter().any(|&n| n >= 5), "the joined pair is one ring: {parts:?}");
    }

    #[test]
    fn lines_join_end_to_end_turning_a_part_round_but_not_at_a_fork() {
        // a→b, then c←b written backwards, then a fork at d where three meet.
        let g = [
            line(&[(0.0, 0.0), (1.0, 0.0)]),
            line(&[(2.0, 0.0), (1.0, 0.0)]),
            line(&[(2.0, 0.0), (3.0, 0.0)]),
            line(&[(3.0, 0.0), (4.0, 1.0)]),
            line(&[(3.0, 0.0), (4.0, -1.0)]),
        ];
        let Some(Geometry::Line(parts)) = lines(g.iter(), false) else { panic!("no lines") };
        assert_eq!(parts.len(), 3, "{parts:?}");
        let long = parts.iter().find(|p| p.len() == 4).expect("the first three joined");
        let xs: Vec<f64> = long.iter().map(|c| c.x).collect();
        assert!(xs == [0.0, 1.0, 2.0, 3.0] || xs == [3.0, 2.0, 1.0, 0.0], "{xs:?}");
    }

    #[test]
    fn a_ring_of_parts_joins_once_and_ends_where_it_started() {
        let g = [line(&[(0.0, 0.0), (1.0, 0.0)]), line(&[(1.0, 0.0), (1.0, 1.0)]), line(&[(1.0, 1.0), (0.0, 0.0)])];
        let Some(Geometry::Line(parts)) = lines(g.iter(), false) else { panic!("no lines") };
        assert_eq!(parts.len(), 1, "{parts:?}");
        assert_eq!(parts[0].len(), 4);
        assert_eq!(parts[0].first(), parts[0].last());
    }

    #[test]
    fn a_class_with_polygons_and_lines_merges_them_apart_and_its_points_not_at_all() {
        let g = [square(0.0, 0.0), line(&[(0.0, 5.0), (1.0, 5.0)]), Geometry::Point(Coord::new(9.0, 9.0)), square(1.0, 0.0)];
        let shapes = merge(&[0, 1, 2, 3], crate::Shapes::Refs(&refs(&g)), |_| None, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), [0, 1], "{shapes:?}");
        assert!(matches!(&shapes[0].geometry, Geometry::Polygon(p) if p.len() == 1));
        assert!(matches!(&shapes[1].geometry, Geometry::Line(p) if p.len() == 1));
    }

    #[test]
    fn classes_merge_apart_in_the_order_of_their_first_rows() {
        let g = [square(0.0, 0.0), square(1.0, 0.0), square(0.0, 1.0), square(1.0, 1.0)];
        let class = |r: usize| Some(usize::from(r.is_multiple_of(2)));
        let shapes = merge(&[3, 0, 1, 2], crate::Shapes::Refs(&refs(&g)), class, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), [3, 0]);
        assert!(shapes.iter().all(|s| matches!(&s.geometry, Geometry::Polygon(p) if p.len() == 1)));
    }

    /// A polygon reaching past a bounded projection's edge (a NaN place) draws what it can, on its
    /// own, as unmerged; its neighbours still merge, in place of their first row.
    #[test]
    fn a_polygon_with_a_place_the_map_cant_draw_stays_its_own() {
        let c = |a: f64, b: f64| Coord::new(a, b);
        let beyond = Geometry::Polygon(vec![vec![vec![c(5.0, 0.0), c(6.0, 0.0), c(f64::NAN, f64::NAN), c(5.0, 1.0), c(5.0, 0.0)]]]);
        let g = [beyond, square(0.0, 0.0), square(1.0, 0.0)];
        let shapes = merge(&[0, 1, 2], crate::Shapes::Refs(&refs(&g)), |_| None, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), [0, 1], "{shapes:?}");
        assert!(matches!(&shapes[0].geometry, Geometry::Polygon(p) if p[0][0].len() == 5), "kept as it is");
        assert!(matches!(&shapes[1].geometry, Geometry::Polygon(p) if p.len() == 1), "the two squares as one");
    }

    #[test]
    fn lines_meeting_at_zero_and_minus_zero_join() {
        let g = [line(&[(-1.0, 0.0), (0.0, 0.0)]), line(&[(-0.0, -0.0), (1.0, 0.0)])];
        let Some(Geometry::Line(parts)) = lines(g.iter(), false) else { panic!("no join") };
        assert_eq!(parts.len(), 1, "{parts:?}");
    }

    /// Many classes, past the vertices merged on one thread: the same shapes, in the same order,
    /// as each class merged alone.
    #[test]
    fn classes_merged_on_threads_come_out_in_order() {
        let g: Vec<Geometry> = (0..30_000).map(|i| square(f64::from(i % 300), f64::from(i / 300))).collect();
        let rows: Vec<usize> = (0..g.len()).collect();
        let class = |r: usize| Some(r % 7);
        let shapes = merge(&rows, crate::Shapes::Refs(&refs(&g)), class, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), (0..7).collect::<Vec<_>>());
        for s in &shapes {
            let alone: Vec<usize> = rows.iter().copied().filter(|&r| r % 7 == s.row).collect();
            let want = merge_class(&alone, crate::Shapes::Refs(&refs(&g)), false);
            assert_eq!(format!("{:?}", want[0].geometry), format!("{:?}", s.geometry));
        }
    }

    #[test]
    fn a_kept_merge_is_made_again_only_when_its_key_or_classes_change() {
        let (shapes, values) = (Arc::new(()), Arc::new(rustgis_data::Table::default()));
        let key = |rows: u64| Key {
            shapes: 1,
            count: 2,
            view: "v".into(),
            rows,
            revs: (0, 0),
            geometry: Arc::downgrade(&shapes),
            values: Arc::downgrade(&values),
            class_env: None,
            directed: false,
        };
        let mut kept = Kept::default();
        let (made, classed) = (std::cell::Cell::new(0), std::cell::Cell::new(0));
        let make = || {
            made.set(made.get() + 1);
            Some(Vec::new())
        };
        let counter = &classed;
        let classes = |d: u64| {
            move || {
                counter.set(counter.get() + 1);
                d
            }
        };
        let renderer = Renderer::Single(crate::Symbol::default_for(rustgis_data::GeometryType::Polygon, 0));
        kept.get_or_make(key(1), &renderer, classes(7), make);
        kept.get_or_make(key(1), &renderer, classes(7), make);
        assert_eq!((made.get(), classed.get()), (1, 1), "kept: classed no row again");
        kept.get_or_make(key(2), &renderer, classes(7), make);
        assert_eq!(made.get(), 2, "other rows");
        // Another colour: classed again, the same classes, the merge kept.
        let recoloured = Renderer::Single(crate::Symbol::default_for(rustgis_data::GeometryType::Polygon, 1));
        kept.get_or_make(key(2), &recoloured, classes(7), make);
        assert_eq!((made.get(), classed.get()), (2, 3));
        // Other classes: merged again.
        let renderer = Renderer::Single(crate::Symbol::default_for(rustgis_data::GeometryType::Polygon, 2));
        kept.get_or_make(key(2), &renderer, classes(8), make);
        assert_eq!(made.get(), 3, "other classes");
        kept.clear();
        kept.get_or_make(key(2), &renderer, classes(8), make);
        assert_eq!(made.get(), 4, "let go");
    }

    /// Neighbours sharing a wiggly edge, merged at full detail and then thinned, leave no sliver
    /// along it at any tolerance, while a feature's courtyards and a gap closed in by features,
    /// small or long, keep their holes. (Thinned first, each on its own, they would not.)
    #[test]
    fn a_merge_thinned_leaves_no_slivers_and_keeps_courtyards_and_gaps() {
        let edge: Vec<Coord> =
            (0..=200).map(|i| Coord::new((f64::from(i) * 0.37).sin() * 0.8 + f64::from(i % 7) * 0.05, f64::from(i))).collect();
        let mut west = vec![Coord::new(-50.0, 200.0), Coord::new(-50.0, 0.0)];
        west.extend(edge.iter().copied());
        west.push(Coord::new(-50.0, 200.0));
        let square = |x: f64, y: f64, w: f64, h: f64| {
            vec![Coord::new(x, y), Coord::new(x + w, y), Coord::new(x + w, y + h), Coord::new(x, y + h), Coord::new(x, y)]
        };
        let mut east = vec![Coord::new(50.0, 0.0), Coord::new(50.0, 200.0)];
        east.extend(edge.iter().rev().copied());
        east.push(Coord::new(50.0, 0.0));
        let rect = |x0: f64, y0: f64, x1: f64, y1: f64| Geometry::Polygon(vec![vec![square(x0, y0, x1 - x0, y1 - y0)]]);
        let mut g = vec![
            // A courtyard and a small yard, holes of the west feature.
            Geometry::Polygon(vec![vec![west, square(-30.0, 90.0, 10.0, 10.0), square(-40.0, 50.0, 4.0, 4.0)]]),
            Geometry::Polygon(vec![vec![east]]),
        ];
        // Two sets of four houses, one around a 4 × 4 square and one around a 2 × 9 yard, away from the rest.
        for (x, w, h) in [(100.0, 4.0, 4.0), (120.0, 2.0, 9.0)] {
            g.extend([
                rect(x, 0.0, x + 10.0, 3.0),
                rect(x, 3.0 + h, x + 10.0, 6.0 + h),
                rect(x, 3.0, x + 3.0, 3.0 + h),
                rect(x + 3.0 + w, 3.0, x + 10.0, 3.0 + h),
            ]);
        }
        let rows: Vec<usize> = (0..g.len()).collect();
        let key = |shapes: &Arc<()>, values: &Arc<rustgis_data::Table>| Key {
            shapes: 1,
            count: g.len(),
            view: "v".into(),
            rows: digest(&rows),
            revs: (0, 0),
            geometry: Arc::downgrade(shapes),
            values: Arc::downgrade(values),
            class_env: None,
            directed: false,
        };
        let (shapes, values) = (Arc::new(()), Arc::new(rustgis_data::Table::default()));
        let renderer = Renderer::Single(crate::Symbol::default_for(rustgis_data::GeometryType::Polygon, 0));
        let mut kept = Kept::default();
        kept.get_or_make(key(&shapes, &values), &renderer, || 0, || merge(&rows, crate::Shapes::Refs(&refs(&g)), |_| None, false));
        for level in [-4, -2, 0, 1] {
            let tol = crate::lod::tolerance(level);
            let thin = kept.thinned(level).expect("merged");
            let holes: Vec<usize> = thin
                .iter()
                .filter_map(|s| match &s.geometry {
                    Geometry::Polygon(p) => Some(p.iter().map(|rings| rings.len() - 1).sum::<usize>()),
                    _ => None,
                })
                .collect();
            assert_eq!(holes.iter().sum::<usize>(), 4, "tolerance {tol}: two courtyards and two gaps, no sliver ({holes:?})");
            // Thinned each on its own first, the shared edge leaves slivers: what merging first avoids.
            let each: Vec<Geometry> = g.iter().take(2).map(|g| crate::lod::thin(g, tol)).collect();
            let Some(Geometry::Polygon(raw)) = polygons(each.iter()) else { panic!("no merge") };
            assert!(!(0.2..=1.0).contains(&tol) || raw.iter().map(|rings| rings.len() - 1).sum::<usize>() > 2, "tolerance {tol}");
        }
        assert!(Arc::ptr_eq(&kept.thinned(1).unwrap(), &kept.thinned(1).unwrap()), "a level kept");
    }

    #[test]
    fn a_line_drawn_twice_is_one_line_not_one_running_back() {
        let g = [line(&[(0.0, 0.0), (1.0, 0.0)]), line(&[(0.0, 0.0), (1.0, 0.0)]), line(&[(1.0, 0.0), (0.0, 0.0)])];
        let Some(Geometry::Line(parts)) = lines(g.iter(), false) else { panic!("no join") };
        assert_eq!(parts, vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0)]]);
        // Two different halves of a ring, meeting at both ends, still join into the ring.
        let g = [line(&[(0.0, 0.0), (1.0, 1.0), (2.0, 0.0)]), line(&[(2.0, 0.0), (1.0, -1.0), (0.0, 0.0)])];
        let Some(Geometry::Line(parts)) = lines(g.iter(), false) else { panic!("no join") };
        assert_eq!(parts.len(), 1);
        assert_eq!(parts[0].len(), 5, "{parts:?}");
    }

    #[test]
    fn a_polygon_with_no_area_stays_its_own() {
        let c = |a: f64, b: f64| Coord::new(a, b);
        let flat = Geometry::Polygon(vec![vec![vec![c(5.0, 0.0), c(6.0, 0.0), c(7.0, 0.0), c(5.0, 0.0)]]]);
        let g = [square(0.0, 0.0), flat, square(1.0, 0.0)];
        let shapes = merge(&[0, 1, 2], crate::Shapes::Refs(&refs(&g)), |_| None, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), [0, 1], "{shapes:?}");
    }

    #[test]
    fn a_part_with_no_area_stays_its_own_and_the_rest_of_its_row_merges() {
        let c = |a: f64, b: f64| Coord::new(a, b);
        let Geometry::Polygon(mut both) = square(1.0, 0.0) else { panic!("a square is a polygon") };
        both.push(vec![vec![c(5.0, 0.0), c(6.0, 0.0), c(7.0, 0.0), c(5.0, 0.0)]]);
        let g = [square(0.0, 0.0), Geometry::Polygon(both.clone())];
        // First among its class, its part with no area joins the union at its row: one shape a row.
        let first = [Geometry::Polygon(both.clone()), square(0.0, 0.0)];
        let shapes = merge(&[0, 1], crate::Shapes::Refs(&refs(&first)), |_| None, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), [0], "{shapes:?}");
        let Some(Geometry::Polygon(parts)) = shapes.first().map(|s| &s.geometry) else { panic!() };
        assert_eq!(parts.len(), 2, "the union and the flat part");
        let shapes = merge(&[0, 1], crate::Shapes::Refs(&refs(&g)), |_| None, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), [0, 1], "{shapes:?}");
        let Some(Geometry::Polygon(flat)) = shapes.get(1).map(|s| &s.geometry) else { panic!() };
        assert_eq!(flat.len(), 1, "only the flat part on its own");
        let Some(Geometry::Polygon(merged)) = shapes.first().map(|s| &s.geometry) else { panic!() };
        assert_eq!(merged.len(), 1, "the two squares as one");
    }

    #[test]
    fn a_merge_that_comes_out_larger_than_memory_allows_is_let_go() {
        // Six strips each way: a hole in every cell they cross around, more than they were.
        let strip = |x0: f64, y0: f64, x1: f64, y1: f64| {
            let c = Coord::new;
            Geometry::Polygon(vec![vec![vec![c(x0, y0), c(x1, y0), c(x1, y1), c(x0, y1), c(x0, y0)]]])
        };
        let g: Vec<Geometry> = (0..6)
            .flat_map(|i| {
                let a = f64::from(i) * 3.0;
                [strip(a, -1.0, a + 1.0, 17.0), strip(-1.0, a, 17.0, a + 1.0)]
            })
            .collect();
        let rows: Vec<usize> = (0..g.len()).collect();
        AT_MOST.with(|a| a.set(Some(100)));
        let refused = merge(&rows, crate::Shapes::Refs(&refs(&g)), |_| None, false);
        AT_MOST.with(|a| a.set(Some(1000)));
        let made = merge(&rows, crate::Shapes::Refs(&refs(&g)), |_| None, false);
        AT_MOST.with(|a| a.set(None));
        assert!(refused.is_none(), "60 vertices in, more out");
        let Some(Geometry::Polygon(p)) = made.as_ref().and_then(|s| s.first()).map(|s| &s.geometry) else { panic!("{made:?}") };
        assert_eq!(p.first().map(Vec::len), Some(26), "outline and 25 holes");
    }

    #[test]
    fn lines_drawn_with_arrows_join_only_in_their_own_direction() {
        // a→b→c joins head to tail; d→c, written against it, would join only turned round.
        let g = [line(&[(0.0, 0.0), (1.0, 0.0)]), line(&[(1.0, 0.0), (2.0, 0.0)]), line(&[(3.0, 0.0), (2.0, 0.0)])];
        let Some(Geometry::Line(parts)) = lines(g.iter(), true) else { panic!("no lines") };
        assert_eq!(parts.len(), 2, "{parts:?}");
        assert!(parts.contains(&vec![Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(2.0, 0.0)]), "{parts:?}");
        assert!(parts.contains(&vec![Coord::new(3.0, 0.0), Coord::new(2.0, 0.0)]), "turned round it would point the other way");
        // A line drawn both ways is two arrows, not one.
        let g = [line(&[(0.0, 0.0), (1.0, 0.0)]), line(&[(1.0, 0.0), (0.0, 0.0)])];
        let Some(Geometry::Line(parts)) = lines(g.iter(), true) else { panic!("no lines") };
        assert_eq!(parts.len(), 2);
    }

    #[test]
    fn a_line_with_a_place_the_map_cant_draw_stays_its_own() {
        let g = [line(&[(f64::NAN, f64::NAN), (0.0, 0.0)]), line(&[(0.0, 0.0), (1.0, 0.0)]), line(&[(1.0, 0.0), (f64::NAN, f64::NAN)])];
        let shapes = merge(&[0, 1, 2], crate::Shapes::Refs(&refs(&g)), |_| None, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), [0, 1, 2], "{shapes:?}");
        assert_eq!(shapes[1].geometry, g[1], "the finite line alone, not joined through NaN ends");
    }

    #[test]
    fn a_thinned_copy_with_no_room_is_not_made_and_the_older_levels_go_first() {
        let g = [square(0.0, 0.0), square(1.0, 0.0)];
        let (shapes, values) = (Arc::new(()), Arc::new(rustgis_data::Table::default()));
        let key = Key {
            shapes: 1,
            count: 2,
            view: "v".into(),
            rows: digest(&[0, 1]),
            revs: (0, 0),
            geometry: Arc::downgrade(&shapes),
            values: Arc::downgrade(&values),
            class_env: None,
            directed: false,
        };
        let renderer = Renderer::Single(crate::Symbol::default_for(rustgis_data::GeometryType::Polygon, 0));
        let mut kept = Kept::default();
        kept.get_or_make(key, &renderer, || 0, || merge(&[0, 1], crate::Shapes::Refs(&refs(&g)), |_| None, false));
        assert!(kept.thinned(0).is_some());
        ROOM_AT_MOST.with(|a| a.set(Some(1)));
        let none = kept.thinned(1);
        ROOM_AT_MOST.with(|a| a.set(None));
        assert!(none.is_none(), "no room: drawn apart");
        assert!(kept.at_level.is_empty(), "the older level let go to make room first");
    }

    #[test]
    fn a_ring_collapsed_to_a_line_far_from_the_origin_has_no_area() {
        // LV95-like places with decimals: the shoelace sum isn't exactly zero.
        let c = |a: f64, b: f64| Coord::new(2_600_000.0 + a, 1_200_000.0 + b);
        // On one line through (0.123, 0.457) along (1.3, 3.7); its plain shoelace sum is -0.00049.
        let p = |t: f64| Coord::new(2_600_000.123 + 1.3 * t, 1_200_000.457 + 3.7 * t);
        let flat = Geometry::Polygon(vec![vec![vec![p(0.0), p(0.37), p(8.3), p(0.0)]]]);
        let square = Geometry::Polygon(vec![vec![vec![c(10.0, 0.0), c(11.0, 0.0), c(11.0, 1.0), c(10.0, 1.0), c(10.0, 0.0)]]]);
        let g = [square, flat];
        let shapes = merge(&[0, 1], crate::Shapes::Refs(&refs(&g)), |_| None, false).unwrap();
        assert_eq!(shapes.iter().map(|s| s.row).collect::<Vec<_>>(), [0, 1], "the flat ring on its own: {shapes:?}");
    }

    #[test]
    fn a_thin_polygon_far_from_the_origin_has_area() {
        // Half a metre by twenty, fifty vertices, at LV95 places with decimals: 10 m².
        let (x, y) = (2_600_000.123, 1_200_000.457);
        let mut ring: Vec<Coord> = (0..25).map(|i| Coord::new(x + 20.0 * f64::from(i) / 24.0, y)).collect();
        ring.extend((0..25).map(|i| Coord::new(x + 20.0 - 20.0 * f64::from(i) / 24.0, y + 0.5)));
        ring.push(ring[0]);
        assert!(!has_no_area(&ring));
        // A millimetre wide still has area; a line drawn there and back hasn't.
        let mm = [Coord::new(x, y), Coord::new(x + 20.0, y), Coord::new(x + 20.0, y + 0.001), Coord::new(x, y + 0.001), Coord::new(x, y)];
        assert!(!has_no_area(&mm));
        let line = [Coord::new(x, y), Coord::new(x + 20.0, y + 7.3), Coord::new(x, y)];
        assert!(has_no_area(&line));
        // A line from near the origin out ten kilometres and back, rounded on the way.
        let near = [
            Coord::new(0.0, 0.0),
            Coord::new(-8951.756526075305, -3312.149914647863),
            Coord::new(9050.439244802288, 3348.6625205768464),
            Coord::new(9514.82982166301, 3520.487034015314),
            Coord::new(-7777.494590371765, -2877.672998437553),
            Coord::new(0.0, 0.0),
        ];
        assert!(has_no_area(&near));
    }
}
