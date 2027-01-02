//! A block diagram cut to polygons (#2318): the outline of the polygons a layer's `where` picks,
//! in Web Mercator, that the ground is cut to and the walls stand along.

use std::ops::ControlFlow;
use std::sync::{Arc, Mutex, Weak};

use rustgis_data::Geometry;
use rustgis_geom::{Coord, Extent, lonlat_to_merc};
use rustgis_map::Map;

/// The most sides an outline keeps: a wall's side is numbered in 16 bits (`block::Edge`).
const MAX_SIDES: usize = u16::MAX as usize;

/// How near two corners in a row may lie, as a share of the outline's longer side: nearer, the
/// second is left out. A third of the finest settled mesh's cell (640 a side), so the outline
/// keeps every bend the ground's mesh can show.
const SPACING: f64 = 1.0 / 2000.0;

/// The most entries the sides' row index holds (each side once in every row it spans): 16 MB.
const ROW_BUDGET: usize = 4_000_000;

/// One side of an outline: its ends (its polygon's ground on their left: anticlockwise round an
/// outer ring, clockwise round a hole), its ring, and how far along the ring it begins (Web
/// Mercator metres).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Side {
    pub a: Coord,
    pub z: Coord,
    pub ring: u32,
    pub along: f64,
}

/// The rings of a block's polygons (Web Mercator; outer rings anticlockwise, holes clockwise,
/// each polygon's rings in a row), their sides in order, and the sides by row of the outline's
/// box, for [`Outline::contains`] and [`Outline::near`]. A hole is a well: its ground isn't
/// drawn, its walls face into it, and its floor is drawn at the base.
#[derive(Debug, PartialEq)]
pub struct Outline {
    sides: Vec<Side>,
    /// Each ring's first side, its count of sides and its length round.
    rings: Vec<(usize, usize, f64)>,
    /// Each ring's polygon (a number its outer ring and its holes share) and whether it is a hole.
    kinds: Vec<(u32, bool)>,
    extent: [f64; 4],
    rows: Vec<Vec<u32>>,
    /// How near two corners in a row were let lie (Web Mercator metres; [`SPACING`] of the longer
    /// side, or more when the sides would have passed [`MAX_SIDES`]), and the rings left out
    /// (the smallest) when even that wasn't enough.
    spacing: f64,
    coarsened: bool,
    dropped: usize,
    /// How many holes the outline keeps, each cut as a well.
    holes: usize,
    /// How many holes lay outside their own polygon's outer ring: left out, as they cut nothing.
    stray: usize,
    /// How many rings with an area had none left once thinned (narrower than the spacing).
    narrow: usize,
}

/// Which of a layer's polygons an outline is made of, among the rows its definition query keeps.
#[derive(Clone, Copy, Debug, Default)]
pub struct Picks<'a> {
    /// Those a `where` keeps; all of them without one.
    pub filter: Option<&'a str>,
    /// Only the selected ones (#5083).
    pub selected_only: bool,
}

impl<'a> From<Option<&'a str>> for Picks<'a> {
    fn from(filter: Option<&'a str>) -> Self {
        Picks { filter, selected_only: false }
    }
}

impl Picks<'_> {
    /// The selected rows of `l`, in order, when only those are taken.
    fn selected(&self, l: &rustgis_map::Layer) -> Option<Vec<usize>> {
        self.selected_only.then(|| {
            let mut rows = l.selection.clone();
            rows.sort_unstable();
            rows.dedup();
            rows
        })
    }

    /// How many rows of `l` are selected and a hash of them, when only those are taken: what an
    /// outline kept for the layer was made of, besides its rows and queries. The rows themselves,
    /// as many as the layer's, aren't kept with it.
    pub(crate) fn selection_key(&self, l: &rustgis_map::Layer) -> Option<(usize, u64)> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        self.selected_only.then(|| {
            let mut h = DefaultHasher::new();
            l.selection.hash(&mut h);
            (l.selection.len(), h.finish())
        })
    }
}

/// The rows, layer, queries, selection when only that is taken ([`Picks::selection_key`]), the
/// system the rows are in and the outline read last ([`Outline::of`]), kept while the layer's rows
/// stay the same: the outline is read again only after an edit, a new query or selection, or Define
/// Projection (which keeps the rows). One that can't be read is kept too, so a block whose `where`
/// picks nothing isn't looked for again every frame.
type Kept = (Weak<rustgis_data::Table>, String, [Option<String>; 2], Option<(usize, u64)>, rustgis_data::raster::Crs, Option<Arc<Outline>>);
static LAST: Mutex<Vec<Kept>> = Mutex::new(Vec::new());
/// How many outlines [`LAST`] keeps (maps drawn side by side, a layout's frames).
const KEPT: usize = 4;

/// Gives `each` polygon of `l` that `filter` picks among the rows its definition query keeps (all
/// of them without one), and among the `selected` rows (in order) when given, in row order, as its
/// rings in Web Mercator, until it breaks or `stopped`, looked at every
/// [`crate::cancel::EVERY_VERTICES`] rows and corners, says so. `None` when the filter doesn't
/// read, before the rows are looked at.
fn picked_polygons(
    l: &rustgis_map::Layer,
    filter: Option<&str>,
    selected: Option<&[usize]>,
    stopped: impl Fn() -> bool,
    mut each: impl FnMut(Vec<Vec<Coord>>) -> ControlFlow<()>,
) -> Option<()> {
    let pick = rustgis_data::rows::Query::compile(filter, &l.dataset).ok()?;
    let keep = l.query_rows(&l.dataset);
    let env = rustgis_data::query::Env::default();
    // In longitude/latitude whatever system the layer holds its coordinates in, as the walls
    // read it (`block::units`); a polygon that can't be given there isn't drawn by the map either.
    let to = l.dataset.shown_conversion().ok();
    let mut looked = 0;
    for (row, ft) in l.dataset.features.rows().enumerate() {
        looked += 1;
        if looked >= crate::cancel::EVERY_VERTICES {
            looked = 0;
            if stopped() {
                break;
            }
        }
        if keep.as_ref().is_some_and(|k| !k.get(row).copied().unwrap_or(false))
            || selected.is_some_and(|s| s.binary_search(&row).is_err())
            || !pick.matches(&l.dataset, row, &env)
        {
            continue;
        }
        let geometry = ft.geometry();
        let Some(lonlat) = geometry.as_deref().zip(to.as_ref()).and_then(|(g, to)| rustgis_data::Dataset::converted_to_lonlat(to, g))
        else {
            continue;
        };
        let Geometry::Polygon(parts) = &*lonlat else { continue };
        for p in parts {
            looked += p.iter().map(Vec::len).sum::<usize>();
            if each(p.iter().map(|r| r.iter().map(|c| lonlat_to_merc(*c)).collect()).collect()).is_break() {
                return Some(());
            }
        }
    }
    Some(())
}

/// The part of a page an outline is made for ([`Outline::on_page`]), in its coordinates.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Around {
    /// Where a ring left out as too narrow is missed, so it is counted.
    pub shown: Extent,
    /// What the rings are cut to: more than `shown`, so the cut's own sides lie outside it.
    pub cut: Extent,
}

/// The rings of polygons, given one at a time, that an outline is made of.
#[derive(Default)]
struct Rings {
    rings: Vec<Vec<Coord>>,
    /// Each ring's polygon and whether it is a hole.
    kinds: Vec<(u32, bool)>,
    /// Whether each ring is counted when it is left out ([`Around::shown`]).
    missed: Vec<bool>,
    polygons: u32,
    stray: usize,
}

impl Rings {
    /// Adds a polygon, its outer ring and then its holes, or what lies `around`.
    ///
    /// Only rings with an area count: one without gives no ground and sets no spacing. Each keeps
    /// its polygon's number and whether it is a hole; a polygon whose outer ring has no area gives
    /// no holes either. A hole outside its outer ring (an invalid polygon) would close on its own
    /// as ground ([`crate::block`]'s cut follows a polygon's rings): left out and counted.
    fn add(&mut self, polygon: Vec<Vec<Coord>>, around: Option<Around>) {
        let p = self.polygons;
        self.polygons += 1;
        let mut outer: Option<Vec<Coord>> = None;
        let holes = polygon.len() > 1;
        for (i, r) in polygon.into_iter().enumerate() {
            let mut r: Vec<Coord> = r.into_iter().filter(|c| c.x.is_finite() && c.y.is_finite()).collect();
            if r.len() < 3 || area2(&r).abs() <= 0.0 || !area2(&r).is_finite() {
                if i == 0 {
                    return;
                }
                continue;
            }
            let mut missed = true;
            let mut own = Extent::EMPTY;
            if let Some(Around { shown, cut }) = around {
                r.iter().for_each(|c| own.expand(*c));
                if !own.intersects(&cut) {
                    if i == 0 {
                        return;
                    }
                    continue;
                }
                missed = own.intersects(&shown);
            }
            // A walk round the whole outer ring for each hole: only for those near the page.
            if outer.as_ref().is_some_and(|o| !r.first().is_some_and(|c| within(o, *c))) {
                self.stray += usize::from(missed);
                continue;
            }
            if let Some(Around { shown, cut }) = around
                && (own.min_x < cut.min_x || own.max_x > cut.max_x || own.min_y < cut.min_y || own.max_y > cut.max_y)
            {
                let whole: Vec<(f64, f64)> = r.iter().map(|c| (c.x, c.y)).collect();
                let part: Vec<Coord> = crate::clip_ring(&whole, &cut).into_iter().map(|(x, y)| Coord::new(x, y)).collect();
                if i == 0 {
                    outer = Some(std::mem::take(&mut r));
                }
                let mut own = Extent::EMPTY;
                part.iter().for_each(|c| own.expand(*c));
                (r, missed) = (part, own.intersects(&shown));
            }
            if i == 0 && holes && outer.is_none() {
                outer = Some(r.clone());
            }
            if area2(&r).abs() > 0.0 {
                self.rings.push(r);
                self.kinds.push((p, i > 0));
                self.missed.push(missed);
            }
        }
    }

    /// The outline of these rings, corners nearer than `gap` to the last one kept left out, or than
    /// [`SPACING`] of the longer side without one (more spaced still if it would have over
    /// [`MAX_SIDES`] sides). `None` when no outer ring has an area.
    fn outline(self, gap: Option<f64>) -> Option<Outline> {
        let Rings { rings, kinds, missed, stray, .. } = self;
        let (mut x0, mut y0, mut x1, mut y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for c in rings.iter().flatten() {
            (x0, y0, x1, y1) = (x0.min(c.x), y0.min(c.y), x1.max(c.x), y1.max(c.y));
        }
        if !(x0 < x1 && y0 < y1) {
            return None;
        }
        let longer = (x1 - x0).max(y1 - y0);
        let first = gap.unwrap_or(longer * SPACING);
        let mut gap = first;
        // Each ring thinned to an eighth of its own size at most, so a small polygon far from the
        // others keeps a shape.
        let size = |r: &[Coord]| {
            let (xs, ys) = (r.iter().map(|c| c.x), r.iter().map(|c| c.y));
            (xs.clone().fold(f64::NEG_INFINITY, f64::max) - xs.fold(f64::INFINITY, f64::min))
                .max(ys.clone().fold(f64::NEG_INFINITY, f64::max) - ys.fold(f64::INFINITY, f64::min))
        };
        let count = |t: &[(usize, Vec<Coord>)]| t.iter().map(|r| r.1.len()).sum::<usize>();
        let mut thinned = loop {
            let thinned: Vec<(usize, Vec<Coord>)> =
                rings.iter().enumerate().filter_map(|(i, r)| Some((i, thin(r, gap.min(size(r) / 8.0))?))).collect();
            if count(&thinned) <= MAX_SIDES || gap > longer {
                break thinned;
            }
            gap *= 2.0;
        };
        // A hole whose outer ring was left out goes with it: alone it would cut ground no ring
        // holds. Counted with the ring: narrow here, past the sides below.
        let orphans = |t: &mut Vec<(usize, Vec<Coord>)>| {
            let outers: std::collections::HashSet<u32> = t.iter().filter(|(i, _)| !kinds[*i].1).map(|(i, _)| kinds[*i].0).collect();
            t.retain(|(i, _)| !kinds[*i].1 || outers.contains(&kinds[*i].0));
        };
        orphans(&mut thinned);
        let shown = |t: &[(usize, Vec<Coord>)]| t.iter().filter(|r| missed[r.0]).count();
        let all = shown(&thinned);
        let narrow = missed.iter().filter(|missed| **missed).count() - all;
        // Still too many (thousands of small rings): the largest that fit are kept, put back in
        // order so each polygon's rings stay in a row.
        if count(&thinned) > MAX_SIDES {
            thinned.sort_by(|a, b| area2(&b.1).total_cmp(&area2(&a.1)));
            let mut used = 0;
            thinned.retain(|r| {
                let fits = used + r.1.len() <= MAX_SIDES;
                used += if fits { r.1.len() } else { 0 };
                fits
            });
            thinned.sort_by_key(|r| r.0);
            orphans(&mut thinned);
        }
        let dropped = all - shown(&thinned);
        // The widest gap a ring was thinned at: past an eighth of the largest ring, `gap` only
        // doubled on (the rings' own eighths kept their corners), so it isn't said as the spacing.
        let spacing = gap.min(rings.iter().map(|r| size(r)).fold(0.0, f64::max) / 8.0);
        // The box is the kept rings' (a ring without an area, or left out, doesn't widen it).
        (x0, y0, x1, y1) = (f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY);
        for c in thinned.iter().flat_map(|(i, _)| &rings[*i]) {
            (x0, y0, x1, y1) = (x0.min(c.x), y0.min(c.y), x1.max(c.x), y1.max(c.y));
        }
        let (mut sides, mut starts) = (Vec::new(), Vec::new());
        let kept: Vec<(u32, bool)> = thinned.iter().map(|(i, _)| kinds[*i]).collect();
        for (i, (from, r)) in thinned.iter_mut().enumerate() {
            // [`thin`] turns every ring anticlockwise: a hole is turned back, its ground on the left.
            if kinds[*from].1 {
                r.reverse();
            }
            let first = sides.len();
            let mut along = 0.0;
            for (j, &a) in r.iter().enumerate() {
                let z = r[(j + 1) % r.len()];
                sides.push(Side { a, z, ring: i as u32, along });
                along += (z.x - a.x).hypot(z.y - a.y);
            }
            starts.push((first, r.len(), along));
        }
        if sides.is_empty() {
            return None;
        }
        // Rows enough for a few sides each, fewer when tall sides would fill [`ROW_BUDGET`].
        let tall: f64 = sides.iter().map(|s| (s.a.y - s.z.y).abs() / (y1 - y0)).sum();
        let n = (sides.len() / 4).clamp(1, 4096).min((ROW_BUDGET.saturating_sub(sides.len()) as f64 / tall.max(1e-9)) as usize).max(1);
        let mut rows = vec![Vec::new(); n];
        let row = |y: f64| (((y - y0) / (y1 - y0) * n as f64).floor().max(0.0) as usize).min(n - 1);
        for (k, s) in sides.iter().enumerate() {
            let (lo, hi) = (row(s.a.y.min(s.z.y)), row(s.a.y.max(s.z.y)));
            rows.iter_mut().take(hi + 1).skip(lo).for_each(|r| r.push(k as u32));
        }
        Some(Outline {
            sides,
            rings: starts,
            holes: kept.iter().filter(|k| k.1).count(),
            stray,
            kinds: kept,
            extent: [x0, y0, x1, y1],
            rows,
            spacing,
            coarsened: spacing > first,
            dropped,
            narrow,
        })
    }
}

impl Outline {
    /// The outline of the polygons of `layer` on `map` (as [`super::walls_layer`] takes a layer)
    /// that `picks` takes: a filter's, or all of them without one.
    /// `None` when there is no such layer, the filter doesn't read, no polygon is picked, or the
    /// drawing it is for was stopped, whose page and notices nobody wants.
    pub fn of<'a>(map: &Map, layer: &str, picks: impl Into<Picks<'a>>) -> Option<Arc<Outline>> {
        let picks = picks.into();
        let l = super::walls_layer(map, layer)?;
        // Its places that can't be given in longitude/latitude are counted and said, as a walls
        // layer's are.
        crate::note_held_read(l);
        let rows = l.dataset.features.allocation_key();
        let system = l.dataset.coord_crs();
        let queries = [l.definition_query.clone(), picks.filter.map(str::to_string)];
        let selection = picks.selection_key(l);
        let same = |k: &Kept| k.0.ptr_eq(&rows) && k.1 == l.name && k.2 == queries && k.3 == selection && k.4 == system;
        if let Some(o) = LAST.lock().ok().and_then(|last| last.iter().find(|k| same(k)).map(|k| k.5.clone())) {
            return o;
        }
        let mut rings = Rings::default();
        // A drawing's stop alone: a cancelled run says `None` as no polygon, a drawing's is dropped.
        let stopped = crate::cancel::requested;
        picked_polygons(l, picks.filter, picks.selected(l).as_deref(), stopped, |polygon| {
            rings.add(polygon, None);
            ControlFlow::Continue(())
        })?;
        // Stopped, it may lack the rows after: nobody wants it, and it isn't kept.
        if stopped() {
            return None;
        }
        let o = rings.outline(None).map(Arc::new);
        if let Ok(mut last) = LAST.lock() {
            last.retain(|k| k.0.strong_count() > 0 && !same(k));
            if last.len() >= KEPT {
                last.remove(0);
            }
            last.push((rows, l.name.clone(), queries, selection, system, o.clone()));
        }
        o
    }

    /// The outline of the polygons [`Outline::of`] takes as they lie on a page: `place` gives a
    /// ring in Web Mercator its corners there, x to the right and y up, and those nearer than `gap`
    /// there are left out, so it is thinned for what that page shows of them rather than for all
    /// they cover. Only what lies `around` is kept, and only rings shown there are counted as left
    /// out. `None` when `place` has none for a ring, or no ring lies there.
    ///
    /// One pass over the layer's rows and the picked rings' corners, a polygon held whole at a time,
    /// stopped once `stopped` says so (what it gives is then of the rows before). Kept nowhere.
    pub(crate) fn on_page(
        map: &Map,
        (layer, picks): (&str, Picks<'_>),
        around: Around,
        gap: f64,
        place: impl Fn(Vec<Coord>) -> Option<Vec<Coord>>,
        stopped: impl Fn() -> bool,
    ) -> Option<Outline> {
        let l = super::walls_layer(map, layer)?;
        let (mut rings, mut unplaced) = (Rings::default(), false);
        picked_polygons(l, picks.filter, picks.selected(l).as_deref(), stopped, |polygon| {
            match polygon.into_iter().map(&place).collect::<Option<Vec<_>>>() {
                Some(polygon) => rings.add(polygon, Some(around)),
                None => unplaced = true,
            }
            if unplaced { ControlFlow::Break(()) } else { ControlFlow::Continue(()) }
        })?;
        if unplaced { None } else { rings.outline(Some(gap)) }
    }

    /// The outline of `rings`, each a polygon without holes ([`Outline::from_polygons`]).
    #[cfg(test)]
    pub(crate) fn from_rings(rings: Vec<Vec<Coord>>) -> Option<Outline> {
        Outline::from_polygons(rings.into_iter().map(|r| vec![r]).collect())
    }

    /// The outline of `polygons` (each its outer ring, then its holes; Web Mercator, either way
    /// round, closed or not), thinned to [`SPACING`]. `None` when no outer ring has an area.
    #[cfg(test)]
    pub(crate) fn from_polygons(polygons: Vec<Vec<Vec<Coord>>>) -> Option<Outline> {
        let mut rings = Rings::default();
        polygons.into_iter().for_each(|p| rings.add(p, None));
        rings.outline(None)
    }

    /// How many sides the outline keeps.
    pub fn side_count(&self) -> usize {
        self.sides.len()
    }

    /// How near two corners in a row were let lie (Web Mercator metres), and whether that is more
    /// than the usual third of the finest mesh cell because the polygons had too many corners.
    pub fn spacing(&self) -> (f64, bool) {
        (self.spacing, self.coarsened)
    }

    /// How many of the polygons' rings were left out (the smallest) to keep the outline under
    /// 65 535 sides.
    pub fn dropped(&self) -> usize {
        self.dropped
    }

    /// How many holes the outline keeps, each cut as a well with its own walls.
    pub fn holes(&self) -> usize {
        self.holes
    }

    /// How many holes lay outside their own polygon's outer ring (an invalid polygon): left out.
    pub fn stray(&self) -> usize {
        self.stray
    }

    /// Ring `r`'s polygon and whether it is a hole.
    pub(crate) fn kind(&self, r: u32) -> (u32, bool) {
        self.kinds.get(r as usize).copied().unwrap_or((r, false))
    }

    /// Each hole's sides (their numbers), in a row round it.
    pub(crate) fn hole_sides(&self) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
        self.rings.iter().zip(&self.kinds).filter(|(_, k)| k.1).map(|(r, _)| r.0..r.0 + r.1)
    }

    /// How many of the polygons' rings were left out as narrower than the spacing: thinned, no
    /// area was left.
    pub fn narrow(&self) -> usize {
        self.narrow
    }

    /// The box round the outline, `[xmin, ymin, xmax, ymax]` (Web Mercator).
    pub fn extent(&self) -> [f64; 4] {
        self.extent
    }

    pub(crate) fn sides(&self) -> &[Side] {
        &self.sides
    }

    /// What thinning this outline lost, as said of `layer`'s polygons and the `cut` they shape (a
    /// block, or a map frame, #3457): rings narrower than the spacing, corners merged or the
    /// smallest rings left out to stay under 65 535 sides, and holes outside their own polygon.
    /// `None` when it lost nothing.
    pub fn simplified(&self, layer: &str, cut: &str) -> Option<String> {
        self.simplified_by(layer, cut, &format!("{:.0} m", self.spacing))
    }

    /// [`Outline::simplified`] with its spacing written as `spacing`, for one made
    /// [`Outline::on_page`].
    pub(crate) fn simplified_by(&self, layer: &str, cut: &str, spacing: &str) -> Option<String> {
        let o = self;
        let coarsened = o.coarsened;
        // Rings narrower than the spacing, with no area left once thinned (#2318), and the holes of
        // those outer rings, which go with them: counted together.
        let narrow = (o.narrow() > 0).then(|| {
            format!(
                "{} ring(s) of '{layer}' were left out of the {cut}: those narrower than {spacing} and the holes of outer rings left out",
                o.narrow()
            )
        });
        let stray = (o.stray() > 0)
            .then(|| format!("{} hole(s) of '{layer}' lying outside their own polygon's outer ring were left out (not cut)", o.stray()));
        let merged = match o.dropped() {
            0 if !coarsened => None,
            n => {
                let left = if n == 0 { String::new() } else { format!(", and its {n} smallest ring(s) were left out") };
                Some(format!(
                    "the outline of '{layer}' the {cut} is cut to has too many corners: corners up to {spacing} apart were merged (less in smaller rings){left}, to stay under 65535 sides"
                ))
            }
        };
        let said: Vec<String> = [merged, narrow, stray].into_iter().flatten().collect();
        (!said.is_empty()).then(|| said.join("; "))
    }

    /// Each ring's corners in order (Web Mercator; outer rings anticlockwise, holes clockwise), as
    /// a map frame shaped by the polygons draws them (#3457).
    pub(crate) fn rings(&self) -> impl Iterator<Item = impl Iterator<Item = Coord> + '_> + '_ {
        self.rings.iter().map(|&(first, count, _)| self.sides[first..first + count].iter().map(|s| s.a))
    }

    /// The sides before and after side `k` round its ring.
    pub(crate) fn neighbours(&self, k: usize) -> (usize, usize) {
        let Some(s) = self.sides.get(k) else { return (k, k) };
        let (first, len, _) = self.rings.get(s.ring as usize).copied().unwrap_or((k, 1, 0.0));
        let (i, len) = (k - first, len.max(1));
        (first + (i + len - 1) % len, first + (i + 1) % len)
    }

    /// The length round side `k`'s ring (Web Mercator metres).
    pub(crate) fn around(&self, k: usize) -> f64 {
        self.sides.get(k).and_then(|s| self.rings.get(s.ring as usize)).map_or(0.0, |r| r.2)
    }

    fn rows_of(&self, y0: f64, y1: f64) -> std::ops::RangeInclusive<usize> {
        let [_, by0, _, by1] = self.extent;
        let n = self.rows.len();
        let row = |y: f64| ((((y - by0) / (by1 - by0)) * n as f64).floor().max(0.0) as usize).min(n - 1);
        row(y0)..=row(y1)
    }

    /// Whether `m` lies inside the outline: inside one of its polygons and none of its holes.
    pub fn contains(&self, m: Coord) -> bool {
        self.inside_ring(m, |_| true)
    }

    /// Whether `m` lies inside one of the polygons, of their rings `counted` keeps.
    pub(crate) fn inside_ring(&self, m: Coord, counted: impl Fn(u32) -> bool) -> bool {
        let [x0, y0, x1, y1] = self.extent;
        if !(m.x >= x0 && m.x <= x1 && m.y >= y0 && m.y <= y1) {
            return false;
        }
        // An outer ring runs anticlockwise and a hole clockwise: a polygon round `m` winds it once,
        // and once back when `m` is in one of its holes. A row lists its sides in order, and a
        // polygon's sides follow one another, so each polygon's winding is summed in turn.
        let (mut polygon_of, mut winding) = (u32::MAX, 0);
        for &k in self.rows.get(*self.rows_of(m.y, m.y).start()).into_iter().flatten() {
            let Some(Side { a, z, ring, .. }) = self.sides.get(k as usize).copied() else { continue };
            let polygon = self.kind(ring).0;
            if polygon != polygon_of {
                if winding > 0 {
                    return true;
                }
                (polygon_of, winding) = (polygon, 0);
            }
            if counted(ring) && (a.y > m.y) != (z.y > m.y) && m.x < a.x + (m.y - a.y) / (z.y - a.y) * (z.x - a.x) {
                winding += if z.y > a.y { 1 } else { -1 };
            }
        }
        winding > 0
    }

    /// The sides whose box meets the box from `lo` to `hi`, each once, into `out` (emptied first).
    pub(crate) fn near(&self, lo: Coord, hi: Coord, out: &mut Vec<u32>) {
        out.clear();
        let [x0, y0, x1, y1] = self.extent;
        if hi.x < x0 || lo.x > x1 || hi.y < y0 || lo.y > y1 {
            return;
        }
        for r in self.rows_of(lo.y, hi.y) {
            for &k in self.rows.get(r).into_iter().flatten() {
                let Some(s) = self.sides.get(k as usize) else { continue };
                if s.a.x.max(s.z.x) >= lo.x && s.a.x.min(s.z.x) <= hi.x && s.a.y.max(s.z.y) >= lo.y && s.a.y.min(s.z.y) <= hi.y {
                    out.push(k);
                }
            }
        }
        out.sort_unstable();
        out.dedup();
    }
}

/// `ring` without a closing corner, corners nearer than `gap` to the last kept left out, turned
/// anticlockwise. `None` when under 3 corners or no area is left.
fn thin(ring: &[Coord], gap: f64) -> Option<Vec<Coord>> {
    let mut out: Vec<Coord> = Vec::with_capacity(ring.len());
    for &c in ring {
        if out.last().is_none_or(|p| (c.x - p.x).hypot(c.y - p.y) >= gap) {
            out.push(c);
        }
    }
    while out.len() > 1 && out.last().zip(out.first()).is_some_and(|(l, f)| (l.x - f.x).hypot(l.y - f.y) < gap) {
        out.pop();
    }
    let area2 = area2(&out);
    if out.len() < 3 || area2.abs() <= 0.0 || !area2.is_finite() {
        return None;
    }
    if area2 < 0.0 {
        out.reverse();
    }
    Some(out)
}

/// Whether `p` lies inside `ring`, even-odd.
fn within(ring: &[Coord], p: Coord) -> bool {
    let mut inside = false;
    for (a, z) in ring.iter().zip(ring.iter().cycle().skip(1)) {
        if (a.y > p.y) != (z.y > p.y) && p.x < a.x + (p.y - a.y) / (z.y - a.y) * (z.x - a.x) {
            inside = !inside;
        }
    }
    inside
}

/// Twice the signed area of `ring` (positive anticlockwise).
fn area2(ring: &[Coord]) -> f64 {
    ring.iter().zip(ring.iter().cycle().skip(1)).map(|(a, b)| a.x * b.y - b.x * a.y).sum()
}
