//! Editing geometry: merging features, and topology checks (overlaps, gaps, self-intersections,
//! dangles, coverage). Computed in the plane of the run ([`crate::convert::plane`]): the analysis
//! plane ([`rustgis_geom::lonlat_to_plane`]) for longitude/latitude, with the poles where they are
//! in it; a projected system's own coordinates as they are, with no poles, the tolerance and the
//! least area taken in its unit (#2032 C2e-5).

use geo::{Area, BoundingRect, Contains, Intersects, Orient, orient::Direction};
use rustgis_data::{Dataset, Geometry};
use rustgis_geom::{Coord, Extent, MAX_LAT, WGS84_POLAR_RADIUS_M, lonlat_to_plane, plane_to_lonlat};

use crate::convert::{Plane, from_multipolygon, from_plane, own_length, own_unit_m, plane, polygon_not_finite, to_multipolygon, to_plane};

/// A topology problem: the rows involved and where it is, in the coordinates the layer was given
/// in (longitude/latitude, or a projected system's own in a run there).
#[derive(Clone, Debug, PartialEq)]
pub struct TopologyError {
    pub rows: Vec<usize>,
    pub at: Coord,
}

/// A check's errors, whether it finished (a check stops at an error or work limit) with every part
/// measured as closely as it's meant to be, and how many polygons it had to leave out (see the
/// check for why).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Checked {
    pub errors: Vec<TopologyError>,
    pub complete: bool,
    pub skipped: usize,
    /// The check stopped because its layer's long edges needed more than
    /// [`MAX_LAYER_DENSIFY_SPLITS`] splits to keep to their longitude/latitude lines ([`gaps`]): it
    /// found nothing, but the layer isn't known to be clean (#4701).
    pub split_limited: bool,
}

impl Checked {
    fn done(errors: Vec<TopologyError>) -> Checked {
        Checked { errors, complete: true, skipped: 0, split_limited: false }
    }
    fn partial(errors: Vec<TopologyError>) -> Checked {
        Checked { errors, complete: false, skipped: 0, split_limited: false }
    }
}

/// Most errors reported per check.
const MAX_ERRORS: usize = 10_000;
/// Most pair tests one check spends, so a huge layer can't stall the app: a run that can't be
/// cancelled. The checks run on one thread, so the limit is the same on every machine; a run that
/// can be cancelled while it goes (the Error Inspector's, #1291) takes none ([`past_limit`]).
const MAX_WORK: usize = 50_000_000;

/// Whether `work` passed the check's limit: [`MAX_WORK`], or none in a run that can be cancelled
/// while it goes ([`crate::control::uncapped`]), whose progress shows and whose Cancel stops it.
/// The run's control is read only once the limit is passed. Past it, such a run looks at Cancel
/// every [`LOOK_EVERY`] units, so the loops within one feature (one path's crossings, one end's
/// polar scan) that the limit bounded stop when it is cancelled, with what was found.
fn past_limit(work: usize) -> bool {
    if work <= MAX_WORK {
        return false;
    }
    if !crate::control::uncapped() {
        return true;
    }
    // The units, not the calls: one charge can add many (a polar edge's pieces).
    LOOKED_AT.with(|at| {
        let last = at.get();
        let due = work < last || work - last >= LOOK_EVERY;
        if due {
            at.set(work);
        }
        due
    }) && crate::control::cancelled()
}

/// How many units of work past [`MAX_WORK`] go by between looks at Cancel ([`past_limit`]).
const LOOK_EVERY: usize = 4096;

thread_local! {
    /// The work a check on this thread had done when [`past_limit`] last looked at Cancel (a
    /// smaller total is a new check's).
    static LOOKED_AT: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The stretch of `line` within `reach` of `edge`, as fractions of its length: one, as what lies within
/// a distance of a segment is convex.
fn stretch_near(line: geo::Line<f64>, edge: geo::Line<f64>, reach: f64) -> Option<(f64, f64)> {
    // In units of the reach from the line's start, so that the squares of large or small coordinates
    // stay numbers.
    let from = line.start;
    let [line, edge] = [line, edge].map(|l| geo::Line::new((l.start - from) / reach, (l.end - from) / reach));
    let reach = 1.0;
    let (d, e) = (line.delta(), edge.delta());
    let dot = |a: geo::Coord<f64>, b: geo::Coord<f64>| a.x * b.x + a.y * b.y;
    let mut near: Option<(f64, f64)> = None;
    let mut take = |from: f64, to: f64| {
        let (from, to) = (from.max(0.0), to.min(1.0));
        if from <= to {
            near = Some(near.map_or((from, to), |(a, b)| (a.min(from), b.max(to))));
        }
    };
    // Around each end of the edge.
    let len2 = dot(d, d);
    for end in [edge.start, edge.end] {
        let off = line.start - end;
        if len2 == 0.0 {
            if dot(off, off) <= reach * reach {
                take(0.0, 1.0);
            }
            continue;
        }
        let middle = -dot(off, d) / len2;
        let nearest = off + d * middle;
        let half2 = (reach * reach - dot(nearest, nearest)) / len2;
        if half2 >= 0.0 {
            take(middle - half2.sqrt(), middle + half2.sqrt());
        }
    }
    // Between them: along the edge from 0 to its length, and to either side of it by `reach`.
    let length = dot(e, e).sqrt();
    if length > 0.0 {
        let (u, off) = (e / length, line.start - edge.start);
        let side = geo::Coord { x: -u.y, y: u.x };
        let (mut from, mut to) = (0.0_f64, 1.0_f64);
        for (at, by, low, high) in [(dot(off, u), dot(d, u), 0.0, length), (dot(off, side), dot(d, side), -reach, reach)] {
            if by == 0.0 {
                if at < low || at > high {
                    (from, to) = (1.0, 0.0);
                }
            } else {
                let (a, b) = ((low - at) / by, (high - at) / by);
                (from, to) = (from.max(a.min(b)), to.min(a.max(b)));
            }
        }
        take(from, to);
    }
    near
}

/// How many parts of `features` (each one's, `None` for a feature without any) the union's grid left
/// out, wholly or in stretches: those of so little area beside their length that rounding could take it,
/// with a corner or some of an edge more than two steps from the union (rounding moves an edge by less
/// than a step, and a sliver along its neighbour is thinner). `Err` names a
/// feature all of whose parts with any area have a corner that far, so it is gone.
fn thinned(features: &[Option<geo::MultiPolygon<f64>>], union: &geo::MultiPolygon<f64>, step: f64) -> Result<usize, usize> {
    use geo::{Contains, CoordsIter, Distance, Euclidean, Length};
    // The union's edges and parts by their boxes, made for the first polygon that needs them: a part can
    // have a million edges.
    let edges = || union.0.iter().flat_map(|p| std::iter::once(p.exterior()).chain(p.interiors())).flat_map(|r| r.lines());
    let indexed = std::cell::OnceCell::new();
    let by_box = || {
        let edges: Vec<geo::Line<f64>> = edges().collect();
        let of = |b: geo::Rect<f64>| Extent::new(b.min().x, b.min().y, b.max().x, b.max().y);
        let index = crate::tools::ExtentIndex::new(edges.iter().map(|e| of(e.bounding_rect())));
        let parts = crate::tools::ExtentIndex::new(union.0.iter().map(|p| p.bounding_rect().map_or(Extent::EMPTY, of)));
        (edges, index, parts)
    };
    let reach = 2.0 * step;
    let mut lost = 0;
    for (i, feature) in features.iter().enumerate() {
        let (mut kept, mut gone) = (false, false);
        for p in feature.iter().flat_map(|m| &m.0) {
            let length: f64 = std::iter::once(p.exterior()).chain(p.interiors()).map(|r| Euclidean.length(r)).sum();
            if p.unsigned_area() > (2.0 * length + p.coords_count() as f64 * step) * step {
                kept = true;
                continue;
            }
            if p.unsigned_area() == 0.0 && rustgis_data::overlay::union_all([p]).0.is_empty() {
                continue;
            }
            let (edges, index, parts) = indexed.get_or_init(by_box);
            let near = |c: geo::Coord<f64>| {
                let around = Extent::new(c.x - reach, c.y - reach, c.x + reach, c.y + reach);
                index.any_candidate(&around, |i| edges.get(i).is_some_and(|e| Euclidean.distance(&geo::Point(c), e) <= reach))
                    || parts.any_candidate(&around, |i| union.0.get(i).is_some_and(|part| part.contains(&c)))
            };
            if !p.exterior().0.iter().all(|&c| near(c)) {
                (gone, lost) = (true, lost + 1);
                continue;
            }
            kept = true;
            let whole = |line: geo::Line<f64>| {
                let b = line.bounding_rect();
                let around = Extent::new(b.min().x - reach, b.min().y - reach, b.max().x + reach, b.max().y + reach);
                let mut close = Vec::new();
                index.any_candidate(&around, |i| {
                    close.extend(edges.get(i).and_then(|e| stretch_near(line, *e, reach)));
                    false
                });
                close.sort_by(|a: &(f64, f64), b| a.0.total_cmp(&b.0));
                // What is left between them meets no edge of the union, so all of it is inside or outside,
                // and after the last it is as the corner there, which was found near.
                let mut reached = 0.0;
                close.into_iter().all(|(from, to)| {
                    let covered = from <= reached || near(line.start + line.delta() * ((reached + from) / 2.0));
                    reached = f64::max(reached, to);
                    covered
                })
            };
            if !p.exterior().lines().all(whole) {
                lost += 1;
            }
        }
        if gone && !kept {
            return Err(i);
        }
    }
    Ok(lost)
}

/// One geometry from several: polygons are unioned, lines and points gathered. Refused, saying why and
/// which of them is at fault when one is, when there would be none, or the union would lose a whole
/// polygon feature, as the features merged are deleted: one with a coordinate that isn't finite, or too
/// small or thin beside their extent for the union's grid and apart from the rest. With it, how many
/// polygons of the features merged, too thin for that grid, aren't in it or aren't whole.
pub fn merge(geoms: &[Geometry]) -> Result<(Geometry, usize), (&'static str, Option<usize>)> {
    let nothing = ("nothing of them is left", None);
    match geoms.first().ok_or(nothing)? {
        Geometry::Polygon(_) => {
            use geo::CoordsIter;
            if let Some(i) = geoms.iter().position(polygon_not_finite) {
                return Err(("it has a coordinate that isn't a number", Some(i)));
            }
            let features: Vec<Option<geo::MultiPolygon<f64>>> = geoms.iter().map(to_multipolygon).collect();
            let all = || features.iter().flatten().flat_map(|m| &m.0);
            let union = rustgis_data::overlay::union_all(all());
            let merged = from_multipolygon(&union).ok_or(nothing)?;
            let step = rustgis_data::overlay::grid_step(all().flat_map(|p| p.coords_iter()).map(|c| (c.x, c.y)));
            let step = step.ok_or(("they are too small to merge", None))?;
            let lost = thinned(&features, &union, step);
            Ok((merged, lost.map_err(|i| ("it is too small or thin beside the distance between them", Some(i)))?))
        }
        Geometry::Line(_) => {
            let parts: Vec<Vec<Coord>> =
                geoms.iter().filter_map(|g| if let Geometry::Line(p) = g { Some(p.clone()) } else { None }).flatten().collect();
            (!parts.is_empty()).then_some((Geometry::Line(parts), 0)).ok_or(nothing)
        }
        Geometry::Point(_) | Geometry::MultiPoint(_) => {
            let pts: Vec<Coord> = geoms
                .iter()
                .flat_map(|g| match g {
                    Geometry::Point(c) => vec![*c],
                    Geometry::MultiPoint(v) => v.clone(),
                    _ => Vec::new(),
                })
                .collect();
            (!pts.is_empty()).then_some((Geometry::MultiPoint(pts), 0)).ok_or(nothing)
        }
    }
}

/// Restores a polygon union's Z and M from the shapes passed to [`merge`], in row order.
pub fn merged_polygon_values<'a>(
    union: &Geometry,
    inputs: impl Iterator<Item = (&'a Geometry, Option<std::borrow::Cow<'a, rustgis_data::Zm>>)> + Clone,
) -> Result<(Option<rustgis_data::Zm>, Vec<rustgis_data::loss::LossMessage>), String> {
    let mut domain = rustgis_geom::Extent::EMPTY;
    for (g, _) in inputs.clone() {
        g.for_each_coord(|c| domain.expand(crate::convert::to_plane(c)));
    }
    let sources = inputs.filter_map(|(g, zm)| zm.map(|zm| (std::borrow::Cow::Borrowed(g), zm)));
    let mut notices = crate::source_values::Notices::default();
    let zm = notices.restore_shapes(union, sources, domain, crate::convert::to_plane, "Merge")?;
    Ok((zm, notices.losses("Merge").collect()))
}

/// Concatenates vertices for a point or line edit that gathers the input parts.
pub fn joined_part_values<'a>(rows: impl Iterator<Item = rustgis_data::RowRef<'a>> + Clone) -> Result<Option<rustgis_data::Zm>, String> {
    let (z, m) =
        rows.clone().map(|row| row.zm_lists()).fold((false, false), |(z, m), lists| (z || lists.0.is_some(), m || lists.1.is_some()));
    if !z && !m {
        return Ok(None);
    }
    let mut taken = crate::heights::Taken::new(z, m);
    for row in rows {
        let n = row.coord_count();
        let values: [_; 2] = row.zm_lists().into();
        for i in 0..n {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            let values = values.map(|v| v.and_then(|v| v.get(i)).copied().unwrap_or(f64::NAN));
            taken.take_values(values, "Merge")?;
        }
    }
    taken.zm("Merge").map(Some)
}

/// Gives an explicit replacement geometry the previous shape's values where the edit keeps a
/// vertex or follows an edge. Values supplied by the edit take precedence.
pub fn replacement_values(
    shape: rustgis_data::Shape,
    previous: rustgis_data::RowRef<'_>,
) -> Result<(rustgis_data::Shape, Vec<rustgis_data::loss::LossMessage>), String> {
    use rustgis_data::Shape;

    let complete = |values: Option<&[f64]>| -> Result<Option<bool>, String> {
        let Some(values) = values else { return Ok(None) };
        for group in values.chunks(4096) {
            crate::control::check()?;
            if group.iter().any(|v| !v.is_finite()) {
                return Ok(Some(false));
            }
        }
        Ok(Some(true))
    };
    let supplied = if let Some(zm) = shape.zm() { [complete(zm.z())?, complete(zm.m())?] } else { [None; 2] };
    if supplied == [Some(true); 2] {
        return Ok((shape, Vec::new()));
    }
    let Some(prior) = previous.zm() else { return Ok((shape, Vec::new())) };
    let prior_dimensions = [prior.z().is_some(), prior.m().is_some()];
    if supplied.into_iter().zip(prior_dimensions).all(|(sent, had)| sent == Some(true) || (sent.is_none() && !had)) {
        return Ok((shape, Vec::new()));
    }
    let Some(source) = previous.geometry() else { return Ok((shape, Vec::new())) };
    let previous = (source, prior);
    let (geometry, explicit) = shape.into_parts();
    let mut notices = crate::source_values::Notices::default();
    let zm = notices.restore_replacement(&geometry, previous, explicit.as_ref(), "Edit")?.or(explicit);
    let any = |values: Option<&[f64]>| values.is_some_and(|values| values.iter().any(|v| v.is_finite()));
    match zm.filter(|zm| any(zm.z()) || any(zm.m())) {
        Some(zm) => {
            let shape = Shape::try_with_zm(geometry, zm)
                .map_err(|e| crate::heights::no_memory("Edit", &e))?
                .ok_or_else(|| crate::heights::misplaced("Edit"))?;
            Ok((shape, notices.losses("Edit").collect()))
        }
        // The command's normal write reports the whole row when all its values were lost.
        None if notices.scratch_was_refused() => Ok((Shape::flat(geometry), notices.losses("Edit").collect())),
        None => Ok((Shape::flat(geometry), Vec::new())),
    }
}

/// Maximum Web Mercator bow (metres) tolerated on a longitude/latitude polygon edge before
/// [`overlaps`] and [`gaps`] split it: well under [`SLIVER_WIDTH_M`] so long or steep sloping edges
/// with differing vertex densities stay within a sliver's width of one another (#4503).
const BOW_TOLERANCE_M: f64 = 0.0002;
const MAX_BOW_SPLITS: u8 = 20;
const MAX_DENSIFY_SPLITS: usize = 1_000_000;
/// Most edge splits [`gaps`] makes for one layer checked in longitude/latitude (#4701).
pub const MAX_LAYER_DENSIFY_SPLITS: usize = 8_000_000;

/// Projects lon/lat for analysis-only edge tests independently of the installed run plane.
fn to_plane_gc(c: Coord) -> geo::Coord<f64> {
    let m = lonlat_to_plane(c);
    geo::Coord { x: m.x, y: m.y }
}

/// If the lon/lat segment `(a, b)` bows in Web Mercator past [`BOW_TOLERANCE_M`] or crosses the
/// Equator (inflection point) or `±MAX_LAT` (where the plane turns linear), returns a split point
/// in lon/lat and in the plane — splitting right on the crossing boundary so neither half still
/// straddles it.
fn edge_split(a: Coord, b: Coord, pa: geo::Coord<f64>, pb: geo::Coord<f64>) -> Option<(Coord, geo::Coord<f64>)> {
    // Horizontal and vertical lon/lat segments stay straight in Web Mercator, and within either
    // polar cap (`>= MAX_LAT` or `<= -MAX_LAT`) the plane is linear in latitude.
    let linear = a.x == b.x || a.y == b.y || (a.y >= MAX_LAT && b.y >= MAX_LAT) || (a.y <= -MAX_LAT && b.y <= -MAX_LAT);
    if linear {
        return None;
    }
    let crosses_equator = a.y * b.y < 0.0;
    let crosses_north_cap = (a.y > MAX_LAT && b.y < MAX_LAT) || (a.y < MAX_LAT && b.y > MAX_LAT);
    let crosses_south_cap = (a.y > -MAX_LAT && b.y < -MAX_LAT) || (a.y < -MAX_LAT && b.y > -MAX_LAT);
    let crosses_band = crosses_equator || crosses_north_cap || crosses_south_cap;
    let mid = if crosses_equator {
        let t = a.y / (a.y - b.y);
        Coord::new(a.x + (b.x - a.x) * t, 0.0)
    } else if crosses_north_cap || crosses_south_cap {
        let lat = if crosses_north_cap { MAX_LAT } else { -MAX_LAT };
        let t = (lat - a.y) / (b.y - a.y);
        Coord::new(a.x + (b.x - a.x) * t, lat)
    } else {
        Coord::new((a.x + b.x) * 0.5, (a.y + b.y) * 0.5)
    };
    let pm = to_plane_gc(mid);
    let (dx, dy) = (pb.x - pa.x, pb.y - pa.y);
    let len = dx.hypot(dy);
    let bow = if len > 0.0 { ((dx * (pm.y - pa.y) - dy * (pm.x - pa.x)) / len).abs() } else { 0.0 };
    (bow > BOW_TOLERANCE_M || crosses_band).then_some((mid, pm))
}

struct SplitBudget {
    left: usize,
    complete: bool,
    /// The splits ran out ([`MAX_LAYER_DENSIFY_SPLITS`] for [`gaps`]); an edge stopped at its
    /// [`MAX_BOW_SPLITS`] halvings leaves `complete` false but doesn't set this (#4701).
    exhausted: bool,
}

fn push_lonlat_edge(
    out: &mut Vec<geo::Coord<f64>>,
    a: Coord,
    b: Coord,
    pa: geo::Coord<f64>,
    pb: geo::Coord<f64>,
    depth: u8,
    budget: &mut SplitBudget,
) {
    if let Some((mid, pm)) = edge_split(a, b, pa, pb) {
        if depth < MAX_BOW_SPLITS && budget.left > 0 {
            budget.left -= 1;
            push_lonlat_edge(out, a, mid, pa, pm, depth + 1, budget);
            push_lonlat_edge(out, mid, b, pm, pb, depth + 1, budget);
            return;
        }
        budget.complete = false;
        // Below the halving cap, only the spent budget stops the split.
        if depth < MAX_BOW_SPLITS {
            budget.exhausted = true;
        }
    }
    out.push(pb);
}

fn ring_needs_densify(r: &[Coord]) -> bool {
    let Some((&first, rest)) = r.split_first() else { return false };
    let mut prev = first;
    let mut p_prev = to_plane_gc(first);
    for &c in rest {
        let pc = to_plane_gc(c);
        if edge_split(prev, c, p_prev, pc).is_some() {
            return true;
        }
        prev = c;
        p_prev = pc;
    }
    r.len() >= 3 && prev != first && edge_split(prev, first, p_prev, to_plane_gc(first)).is_some()
}

fn needs_densify(ds: &Dataset, row: usize) -> bool {
    let Some(shape) = ds.features.geometry(row) else { return false };
    let Geometry::Polygon(polys) = &*shape else { return false };
    polys.iter().flatten().any(|r| ring_needs_densify(r))
}

fn densified_ring(r: &[Coord], budget: &mut SplitBudget) -> geo::LineString<f64> {
    let Some((&first, rest)) = r.split_first() else { return geo::LineString::new(Vec::new()) };
    let mut pts = Vec::with_capacity(r.len());
    let mut prev = first;
    let mut p_prev = to_plane_gc(first);
    pts.push(p_prev);
    for &c in rest {
        let pc = to_plane_gc(c);
        push_lonlat_edge(&mut pts, prev, c, p_prev, pc, 0, budget);
        prev = c;
        p_prev = pc;
    }
    if r.len() >= 3 && prev != first {
        push_lonlat_edge(&mut pts, prev, first, p_prev, to_plane_gc(first), 0, budget);
    }
    geo::LineString::new(pts)
}

fn densified_multipolygon_budget(ds: &Dataset, row: usize, budget: &mut SplitBudget) -> Option<geo::MultiPolygon<f64>> {
    let g = ds.features.geometry(row)?;
    let Geometry::Polygon(polys) = &*g else { return None };
    let mp = geo::MultiPolygon::new(
        polys
            .iter()
            .filter_map(|rings| {
                let mut it = rings.iter();
                let outer = densified_ring(it.next()?, budget);
                Some(geo::Polygon::new(outer, it.map(|ring| densified_ring(ring, budget)).collect()))
            })
            .collect(),
    )
    .orient(Direction::Default);
    Some(mp)
}

fn polygons(ds: &Dataset, rows: &[usize]) -> Vec<(usize, geo::MultiPolygon<f64>, geo::Rect<f64>)> {
    rows.iter()
        .filter_map(|r| {
            let mp = ds.features.geometry(*r).and_then(|g| to_multipolygon(&g))?.orient(Direction::Default);
            let bb = mp.bounding_rect()?;
            Some((*r, mp, bb))
        })
        .collect()
}

/// The rows whose coordinates are all finite, which the overlay can take, and how many aren't.
fn usable(ds: &Dataset, rows: &[usize]) -> (Vec<usize>, usize) {
    let whole = |r: &usize| !ds.features.geometry(*r).is_some_and(|g| polygon_not_finite(&g));
    let usable: Vec<usize> = rows.iter().copied().filter(whole).collect();
    let skipped = rows.len().saturating_sub(usable.len());
    (usable, skipped)
}

fn centre(mp: &geo::MultiPolygon<f64>) -> Coord {
    use geo::InteriorPoint;
    mp.interior_point().map(|p| from_plane(Coord::new(p.x(), p.y()))).unwrap_or_default()
}

/// The least area an overlap or gap has to be one, in the plane's units: a square metre (shared
/// edges leave slivers of floating-point area), in a projected system's own unit there.
fn least_area() -> f64 {
    own_unit_m().map_or(1.0, |u| 1.0 / (u * u))
}

/// The least width an overlap or gap part must clear in the plane's units (1 mm, in a projected
/// system's own unit there): shared edges that curve slightly in Web Mercator leave slivers thinner
/// than this whose area still reaches a square metre (#4503).
const SLIVER_WIDTH_M: f64 = 0.001;

fn sliver_width() -> f64 {
    own_length(SLIVER_WIDTH_M).unwrap_or(SLIVER_WIDTH_M)
}

fn rects_touch(a: &geo::Rect<f64>, b: &geo::Rect<f64>) -> bool {
    a.min().x <= b.max().x && b.min().x <= a.max().x && a.min().y <= b.max().y && b.min().y <= a.max().y
}

/// Pairs of polygons that overlap (share area, not just an edge). Preparing polygon boxes and
/// bowing flags (`needs_densify`) looks at no Cancel; candidate pairs look at Cancel in both loops.
/// Hairline bands narrower than [`sliver_width`] (1 mm) are stripped with
/// [`rustgis_data::overlay::open`] before checking [`least_area`]; on extreme extents where `open`
/// falls back to the unopened input, a sliver above 1 m² is kept conservatively.
pub fn overlaps(ds: &Dataset, rows: &[usize]) -> Checked {
    overlaps_with_budget(ds, rows, MAX_DENSIFY_SPLITS)
}

fn overlaps_with_budget(ds: &Dataset, rows: &[usize], split_budget: usize) -> Checked {
    let (rows, skipped) = usable(ds, rows);
    let analysis = plane() == Plane::Analysis;
    let mut p: Vec<(usize, geo::MultiPolygon<f64>, geo::Rect<f64>, bool)> =
        polygons(ds, &rows).into_iter().map(|(r, mp, bb)| (r, mp, bb, analysis && needs_densify(ds, r))).collect();
    // Sweep from west to east: only polygons whose boxes overlap in x are compared.
    p.sort_by(|a, b| a.2.min().x.total_cmp(&b.2.min().x));
    let mut out = Vec::new();
    let mut work = 0usize;
    let mut complete = true;
    let half_w = sliver_width() * 0.5;
    crate::control::begin(p.len());
    for (i, (ra, a, ba, dense_a_needed)) in p.iter().enumerate() {
        if crate::control::cancelled() {
            return Checked { skipped, ..Checked::partial(out) };
        }
        crate::control::reached(i);
        let mut dense_a: Option<Option<(geo::MultiPolygon<f64>, bool)>> = None;
        for (rb, b, bb, dense_b_needed) in p.iter().skip(i + 1) {
            if crate::control::cancelled() {
                return Checked { skipped, ..Checked::partial(out) };
            }
            if bb.min().x > ba.max().x {
                break;
            }
            work += 1;
            if past_limit(work) {
                return Checked { skipped, ..Checked::partial(out) };
            }
            if !rects_touch(ba, bb) {
                continue;
            }
            let inter = if *dense_a_needed || *dense_b_needed {
                // Densify only rows whose edges bow (borrowing already-projected geometry for
                // rectilinear neighbours) before intersecting so overlaps hidden under a sparse
                // chord are not rejected while rectilinear neighbours avoid redundant copies.
                let da_ref = if *dense_a_needed {
                    let da = dense_a.get_or_insert_with(|| {
                        let mut budget = SplitBudget { left: split_budget, complete: true, exhausted: false };
                        let mp = densified_multipolygon_budget(ds, *ra, &mut budget).map(|m| (m, budget.complete));
                        work += split_budget - budget.left;
                        mp
                    });
                    let Some((da, true)) = da.as_ref() else {
                        complete = false;
                        continue;
                    };
                    da
                } else {
                    a
                };
                let db_owned;
                let db_ref = if *dense_b_needed {
                    let mut budget_b = SplitBudget { left: split_budget, complete: true, exhausted: false };
                    let db = densified_multipolygon_budget(ds, *rb, &mut budget_b).map(|m| (m, budget_b.complete));
                    work += split_budget - budget_b.left;
                    match db {
                        Some((db, true)) => {
                            db_owned = db;
                            &db_owned
                        }
                        _ => {
                            complete = false;
                            continue;
                        }
                    }
                } else {
                    b
                };
                if past_limit(work) {
                    return Checked { skipped, ..Checked::partial(out) };
                }
                if !da_ref.intersects(db_ref) {
                    continue;
                }
                rustgis_data::overlay::intersection_fine(da_ref, db_ref)
            } else {
                if !a.intersects(b) {
                    continue;
                }
                // Always intersect on the `i64` grid so `i32` endpoint rounding cannot shift a
                // near-1 mm band (e.g. 0.999 mm or 1.001 mm) across `sliver_width`.
                rustgis_data::overlay::intersection_fine(a, b)
            };
            if inter.unsigned_area() > least_area() {
                // Shared edges leave slivers of floating-point area, and sloping
                // longitude/latitude edges curve in the analysis plane: strip bands thinner
                // than a sliver before checking against 1 m² and placing the error marker.
                let real = rustgis_data::overlay::open(&inter, half_w);
                if real.unsigned_area() > least_area() {
                    out.push(TopologyError { rows: vec![*ra, *rb], at: centre(&real) });
                    if out.len() >= MAX_ERRORS {
                        return Checked { skipped, ..Checked::partial(out) };
                    }
                }
            }
        }
    }
    Checked { errors: out, complete, skipped, split_limited: false }
}

/// Holes in the union of a layer's polygons that no polygon covers (the outer boundary isn't a
/// gap). Preparing polygons looks at Cancel per feature (densifying bowing lon/lat edges under a
/// fixed layer-wide [`MAX_LAYER_DENSIFY_SPLITS`] split budget, identical on every machine, so edges
/// cannot hide gaps under un-densified chords and held coordinates stay capped); the union itself
/// (run on the `i64` grid so real `>= 1 mm` gaps never round shut and `< 1 mm` bands do not widen
/// past `sliver_width`) is one step without an internal Cancel check; each hole after it is
/// checked with [`crate::control::cancelled`] and [`crate::control::reached`]. On extreme extents
/// where [`rustgis_data::overlay::open`] falls back, a sliver above 1 m² is kept conservatively.
pub fn gaps(ds: &Dataset, rows: &[usize]) -> Checked {
    gaps_with_budget(ds, rows, MAX_LAYER_DENSIFY_SPLITS)
}

fn gaps_with_budget(ds: &Dataset, rows: &[usize], split_budget: usize) -> Checked {
    let (rows, skipped) = usable(ds, rows);
    let analysis = plane() == Plane::Analysis;
    let mut budget = SplitBudget { left: split_budget, complete: true, exhausted: false };
    let mut prepared = Vec::with_capacity(rows.len());
    crate::control::begin(rows.len());
    for (idx, &r) in rows.iter().enumerate() {
        if crate::control::cancelled() {
            return Checked { skipped, ..Checked::partial(Vec::new()) };
        }
        crate::control::reached(idx);
        let mp = if analysis && needs_densify(ds, r) {
            densified_multipolygon_budget(ds, r, &mut budget)
        } else {
            ds.features.geometry(r).and_then(|g| to_multipolygon(&g)).map(|m| m.orient(Direction::Default))
        };
        if !budget.complete {
            // Stop without running the union on partially densified polygons so un-split chords
            // cannot fabricate holes.
            return Checked { errors: Vec::new(), complete: false, skipped, split_limited: budget.exhausted };
        }
        if let Some(mp) = mp {
            prepared.extend(mp.0);
        }
    }
    let half_w = sliver_width() * 0.5;
    let u = rustgis_data::overlay::union_all_fine(prepared.iter());
    drop(prepared);
    let total_holes: usize = u.0.iter().map(|poly| poly.interiors().len()).sum();
    crate::control::begin(total_holes);
    let mut checked_holes = 0usize;
    let mut out = Vec::new();
    for poly in &u.0 {
        for hole in poly.interiors() {
            if crate::control::cancelled() {
                return Checked { skipped, ..Checked::partial(out) };
            }
            crate::control::reached(checked_holes);
            checked_holes += 1;
            let hole_poly = geo::Polygon::new(hole.clone(), vec![]);
            if hole_poly.unsigned_area() <= least_area() {
                continue;
            }
            let real = rustgis_data::overlay::open(&geo::MultiPolygon::new(vec![hole_poly]), half_w);
            if real.unsigned_area() > least_area() {
                out.push(TopologyError { rows: Vec::new(), at: centre(&real) });
                if out.len() >= MAX_ERRORS {
                    return Checked { skipped, ..Checked::partial(out) };
                }
            }
        }
    }
    Checked { skipped, ..Checked::done(out) }
}

fn segments_cross(a: (Coord, Coord), b: (Coord, Coord)) -> Option<Coord> {
    let d = (a.1.x - a.0.x) * (b.1.y - b.0.y) - (a.1.y - a.0.y) * (b.1.x - b.0.x);
    if d.abs() < 1e-12 {
        return None;
    }
    let t = ((b.0.x - a.0.x) * (b.1.y - b.0.y) - (b.0.y - a.0.y) * (b.1.x - b.0.x)) / d;
    let u = ((b.0.x - a.0.x) * (a.1.y - a.0.y) - (b.0.y - a.0.y) * (a.1.x - a.0.x)) / d;
    // Strictly inside both segments: touching at shared vertices isn't crossing.
    let e = 1e-9;
    (t > e && t < 1.0 - e && u > e && u < 1.0 - e).then(|| Coord::new(a.0.x + t * (a.1.x - a.0.x), a.0.y + t * (a.1.y - a.0.y)))
}

/// Where a path crosses itself (rings and lines; ring closures are allowed), together with
/// whether any non-finite segment had to be omitted. Segments are swept west to east, so only
/// those overlapping in x are compared. A path too complex to finish within the work budget is
/// reported at its start, to be looked at, rather than passed, and says so (`Err`), so the check
/// is said to be incomplete. A run cancelled past the limit stops with `Err` too, which the caller
/// tells apart by looking at Cancel.
fn self_crossing(path: &[Coord], closed: bool) -> Result<(Option<Coord>, bool), Coord> {
    let segs: Vec<(Coord, Coord)> = path.windows(2).filter_map(|w| Some((*w.first()?, *w.get(1)?))).collect();
    let n = segs.len();
    let minx = |s: &(Coord, Coord)| s.0.x.min(s.1.x);
    let maxx = |s: &(Coord, Coord)| s.0.x.max(s.1.x);
    let mut order: Vec<usize> = (0..n).filter(|&i| segs.get(i).is_some_and(|s| s.0.is_finite() && s.1.is_finite())).collect();
    let omitted = order.len() < n;
    order.sort_by(|a, b| {
        let (sa, sb) = (segs.get(*a).map_or(0.0, minx), segs.get(*b).map_or(0.0, minx));
        sa.total_cmp(&sb)
    });
    let mut work = 0usize;
    for (k, &i) in order.iter().enumerate() {
        let Some(a) = segs.get(i) else { continue };
        for &j in order.iter().skip(k + 1) {
            let Some(b) = segs.get(j) else { continue };
            if minx(b) > maxx(a) {
                break;
            }
            work += 1;
            if past_limit(work) {
                return Err(path.iter().copied().find(|c| c.is_finite()).unwrap_or(a.0));
            }
            let (lo, hi) = (i.min(j), i.max(j));
            // Neighbouring segments share a vertex, as do a ring's first and last.
            if hi == lo + 1 || (closed && lo == 0 && hi == n - 1) {
                continue;
            }
            if let Some(c) = segments_cross(*a, *b) {
                return Ok((Some(c), omitted));
            }
        }
    }
    Ok((None, omitted))
}

/// Lines and polygon rings that cross themselves.
pub fn self_intersections(ds: &Dataset, rows: &[usize]) -> Checked {
    let mut out = Vec::new();
    // A path too complex to finish: reported at its start, and the check said incomplete.
    let mut limited = false;
    let mut skipped = 0usize;
    crate::control::begin(rows.len());
    for (i, r) in rows.iter().enumerate() {
        if crate::control::cancelled() {
            return Checked { errors: out, complete: false, skipped, split_limited: false };
        }
        crate::control::reached(i);
        let Some(g) = ds.features.geometry(*r) else { continue };
        let paths: Vec<(Vec<Coord>, bool)> = match &*g {
            Geometry::Line(parts) => parts.iter().map(|p| (p.clone(), false)).collect(),
            Geometry::Polygon(polys) => polys.iter().flatten().map(|r| (r.clone(), true)).collect(),
            _ => Vec::new(),
        };
        let mut row_omitted = false;
        for (p, closed) in paths {
            // Keep non-finite input vertices non-finite before projection: `lonlat_to_plane`
            // clamps latitudes to +/-90 and would otherwise turn +/-inf into a finite point.
            let m: Vec<Coord> = p.iter().map(|c| if c.is_finite() { to_plane(*c) } else { Coord::new(f64::NAN, f64::NAN) }).collect();
            let found = match self_crossing(&m, closed) {
                Ok((c, omitted)) => {
                    row_omitted |= omitted;
                    c
                }
                // Stopped by Cancel, not by the limit: nothing to list (the run is dropped).
                Err(_) if crate::control::cancelled() => {
                    return Checked { errors: out, complete: false, skipped, split_limited: false };
                }
                Err(start) => {
                    limited = true;
                    Some(start)
                }
            };
            if let Some(c) = found {
                out.push(TopologyError { rows: vec![*r], at: from_plane(c) });
                break;
            }
        }
        if row_omitted {
            skipped += 1;
        }
        if out.len() >= MAX_ERRORS {
            return Checked { errors: out, complete: false, skipped, split_limited: false };
        }
    }
    Checked { errors: out, complete: !limited && skipped == 0, skipped, split_limited: false }
}

/// Line ends that touch no other line (within `tol_m` metres). Line parts are indexed on a grid,
/// so each end is measured only against parts near it; an end beyond 85.05° in a frame about its
/// pole (`PolarEnds`). In a projected system's own plane, the tolerance is measured flat there, in
/// its unit ([`own_length`]), as the run's other distances are.
pub fn dangles(ds: &Dataset, rows: &[usize], tol_m: f64) -> Checked {
    let lines: Vec<(usize, Vec<Vec<Coord>>)> = rows
        .iter()
        .filter_map(|r| match &*ds.features.geometry(*r)? {
            Geometry::Line(parts) => Some((*r, parts.iter().map(|p| p.iter().map(|c| to_plane(*c)).collect()).collect())),
            _ => None,
        })
        .collect();
    let own_tol = own_length(tol_m);
    // Within ±85.05°, tolerance in the plane's meters grows with latitude; index with the largest
    // it can be there.
    let max_tol = own_tol.unwrap_or(tol_m / MAX_LAT.to_radians().cos());
    let mut ext = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
    for c in lines.iter().flat_map(|(_, ps)| ps.iter().flatten()) {
        ext = (ext.0.min(c.x), ext.1.min(c.y), ext.2.max(c.x), ext.3.max(c.y));
    }
    let span = (ext.2 - ext.0).max(ext.3 - ext.1).max(1.0);
    let cells = Cells::new((ext.0, ext.1), (span / 512.0).max(max_tol.min(span)).max(1e-6), (ext.2, ext.3));
    // Each part's segments go into the cells their (widened) boxes cover, within the lines' extent:
    // only those are ever looked in, as every end lies in it.
    let mut grid: std::collections::HashMap<(i64, i64), Vec<(usize, usize)>> = std::collections::HashMap::new();
    let mut work = 0usize;
    crate::control::begin(lines.len());
    for (li, (_, parts)) in lines.iter().enumerate() {
        if crate::control::cancelled() {
            return Checked::partial(Vec::new());
        }
        crate::control::reached(li);
        for (pi, part) in parts.iter().enumerate() {
            for w in part.windows(2) {
                let (Some(a), Some(b)) = (w.first(), w.get(1)) else { continue };
                let (x0, y0) = cells.key(a.x.min(b.x) - max_tol, a.y.min(b.y) - max_tol);
                let (x1, y1) = cells.key(a.x.max(b.x) + max_tol, a.y.max(b.y) + max_tol);
                for gx in x0.max(0)..=x1.min(cells.last.0) {
                    for gy in y0.max(0)..=y1.min(cells.last.1) {
                        work += 1;
                        if past_limit(work) {
                            return Checked::partial(Vec::new());
                        }
                        let v = grid.entry((gx, gy)).or_default();
                        if v.last() != Some(&(li, pi)) {
                            v.push((li, pi));
                        }
                    }
                }
            }
        }
    }
    let mut out = Vec::new();
    crate::control::begin(lines.len());
    // Made at the first end beyond 85.05°.
    let mut polar: Option<PolarEnds> = None;
    for (li, (r, parts)) in lines.iter().enumerate() {
        if crate::control::cancelled() {
            return Checked::partial(out);
        }
        crate::control::reached(li);
        for (pi, part) in parts.iter().enumerate() {
            // A closed part has no ends.
            if part.len() < 2 || part.first() == part.last() {
                continue;
            }
            for (end, at_start) in [(part.first(), true), (part.last(), false)] {
                let Some(end) = end else { continue };
                let at = from_plane(*end);
                let touches = if plane() == Plane::Analysis && at.y.abs() > MAX_LAT {
                    let polar = polar.get_or_insert_with(|| PolarEnds::new(&lines, &grid, cells));
                    match polar.meets((li, pi, at_start), (*end, at), tol_m, &mut work) {
                        Ok(touches) => touches,
                        Err(WorkLimit) => return Checked::partial(out),
                    }
                } else {
                    let tol = own_tol.unwrap_or_else(|| tol_m / at.y.to_radians().cos().max(0.01));
                    let near = grid.get(&cells.key(end.x, end.y)).map(Vec::as_slice).unwrap_or(&[]);
                    // The end's own part counts too, past the stretch next to the end (a line
                    // curling back onto itself, like a 6, doesn't dangle there).
                    let own_rest = rest_of_part(part, at_start, 2.0 * tol);
                    !own_rest.is_empty() && rustgis_data::geometry::seg_dist2(&own_rest, *end) <= tol * tol
                        || near.iter().any(|&(oli, opi)| {
                            work += 1;
                            (oli != li || opi != pi)
                                && lines
                                    .get(oli)
                                    .and_then(|(_, ps)| ps.get(opi))
                                    .is_some_and(|op| op.len() >= 2 && rustgis_data::geometry::seg_dist2(op, *end) <= tol * tol)
                        })
                };
                if past_limit(work) {
                    return Checked::partial(out);
                }
                if !touches {
                    out.push(TopologyError { rows: vec![*r], at });
                }
            }
        }
        if out.len() >= MAX_ERRORS {
            return Checked::partial(out);
        }
    }
    // Every end was checked, but one measured coarsely may have been found wrongly.
    if polar.is_some_and(|p| p.coarse) { Checked::partial(out) } else { Checked::done(out) }
}

/// The most a piece of an edge may stray from the curve it stands for in [`edge_from`], as a share
/// of the tolerance; at least [`POLAR_STRAY_MIN_M`].
const POLAR_STRAY_SHARE: f64 = 1e-3;
/// The least that allowance, in meters.
const POLAR_STRAY_MIN_M: f64 = 1e-3;
/// The most pieces [`edge_from`] cuts one stretch into, and [`walk_edge`] an edge. Only one winding
/// round a pole many times needs more (a hostile edge thousands of degrees long): it's measured in
/// this many, which stray farther, and the check says it's incomplete.
const POLAR_PIECES_MAX: f64 = 65_536.0;
/// The longest piece, in radians of longitude, that [`walk_edge`] measures an edge in: its chords
/// fall short of the edge by under 0.006%.
const POLAR_LENGTH_STEP: f64 = 0.0175;
/// The most times [`walk_edge`] halves the piece it passes its distance in, to place it there (a
/// 2⁻⁶⁰th of the piece, below an f64's precision); it stops sooner, once the place is within
/// [`POLAR_STRAY_MIN_M`] past it, about 25 halvings for a piece of 1° at 2° from the pole.
const PLACE_HALVINGS: usize = 60;
/// How many cheap reads count as one unit of work: an edge's box found out of an end's reach, which
/// at worst costs about a quarter of a piece measured in [`edge_from`]. Reads add up across ends.
const READS_A_WORK: usize = 4;

/// The dangle check passed its limit ([`past_limit`]): nothing more is compared.
struct WorkLimit;

/// Adds `n` to `work`, or says it passed the limit ([`past_limit`]).
fn charge(work: &mut usize, n: usize) -> Result<(), WorkLimit> {
    *work = work.saturating_add(n);
    if past_limit(*work) { Err(WorkLimit) } else { Ok(()) }
}

/// Counts a cheap read ([`READS_A_WORK`] to a unit of work).
fn read(reads: &mut usize, work: &mut usize) -> Result<(), WorkLimit> {
    *reads = reads.wrapping_add(1);
    if reads.is_multiple_of(READS_A_WORK) { charge(work, 1) } else { Ok(()) }
}

/// The dangle check's grid: which cell a point of the analysis plane falls in.
#[derive(Clone, Copy)]
struct Cells {
    /// The lowest corner of the lines' extent, a cell's width and height, and the last cell.
    origin: (f64, f64),
    size: f64,
    last: (i64, i64),
}

impl Cells {
    /// Cells of `size` from `origin` (the lowest corner) to `far` (the highest).
    fn new(origin: (f64, f64), size: f64, far: (f64, f64)) -> Self {
        let mut cells = Self { origin, size, last: (0, 0) };
        cells.last = cells.key(far.0, far.1);
        cells
    }

    fn key(&self, x: f64, y: f64) -> (i64, i64) {
        (((x - self.origin.0) / self.size).floor() as i64, ((y - self.origin.1) / self.size).floor() as i64)
    }
}

/// Where `c` (longitude/latitude) lies in the azimuthal equidistant projection centered on a pole
/// (the North Pole when `north`): its distance from the pole, at WGS 84's curvature there, in the
/// direction of its longitude. Near the pole that's the ground, within 0.01% along meridians and
/// 0.13% across them out to 85°, right up to the pole and across ±180°. (Not geom's exact `Aeqd`,
/// which solves a geodesic for each point: an edge can be measured in thousands of pieces.)
fn about_pole(c: Coord, north: bool) -> Coord {
    let rho = WGS84_POLAR_RADIUS_M * (90.0 - if north { c.y } else { -c.y }).to_radians();
    let (sin, cos) = c.x.to_radians().sin_cos();
    Coord::new(rho * sin, rho * cos)
}

/// What an end beyond 85.05° can reach in the analysis plane: every point within the tolerance of
/// it in the frame about its pole lies within `wy` of it north–south and, unless the tolerance
/// reaches the pole, within `wx` east–west, also across ±180° and any whole turns in stored longitudes.
struct Reach {
    end: Coord,
    wx: f64,
    wy: f64,
}

impl Reach {
    /// The reach of `end`, at latitude `lat`, for a tolerance of `tol_m`: within `tol_m` of the end
    /// in the frame, a point's distance from the pole is within `tol_m` of the end's, which the
    /// plane stretches by at most sec(85.05°) north–south, and its longitude within asin(tol/ρ).
    fn new(end: Coord, lat: f64, tol_m: f64) -> Self {
        let rho = WGS84_POLAR_RADIUS_M * (90.0 - lat.abs()).to_radians();
        let wy = tol_m / MAX_LAT.to_radians().cos() * 1.001;
        let wx = if tol_m < rho { rustgis_geom::MERCATOR_R * (tol_m / rho).asin() * 1.001 } else { f64::INFINITY };
        Self { end, wx, wy }
    }

    /// The window's copies nearest `center`, and a turn either way while it is narrower than
    /// the world. Stored parts can be any number of whole turns from the end.
    fn shifts(&self, center: f64) -> impl Iterator<Item = f64> {
        let round = std::f64::consts::TAU * rustgis_geom::MERCATOR_R;
        let shift = round * ((center - self.end.x) / round).round();
        [shift, shift + round, shift - round].into_iter().take(if self.wx.is_finite() { 3 } else { 1 })
    }

    /// Whether the box of the edge `a`–`b` meets the window or one of its copies: a cheap test
    /// before [`Reach::spans`].
    fn boxed(&self, a: &Coord, b: &Coord) -> bool {
        a.y.min(b.y) <= self.end.y + self.wy
            && a.y.max(b.y) >= self.end.y - self.wy
            && (self.wx.is_infinite()
                || (b.x - a.x).abs() >= std::f64::consts::TAU * rustgis_geom::MERCATOR_R
                || self
                    .shifts(a.x / 2.0 + b.x / 2.0)
                    .any(|s| a.x.min(b.x) <= self.end.x + s + self.wx && a.x.max(b.x) >= self.end.x + s - self.wx))
    }

    /// The stretches of the edge `a`–`b` (straight in the plane) within reach, one for the window
    /// and each of its copies, as ranges of the edge's parameter (0 at `a`, 1 at `b`); none when a
    /// coordinate is missing or infinite.
    fn spans(&self, a: &Coord, b: &Coord) -> [Option<(f64, f64)>; 3] {
        // Where p + (q − p)·t lies within [lo, hi], for t from 0 to 1.
        let clip = |lo: f64, hi: f64, p: f64, q: f64| {
            if !(p.is_finite() && q.is_finite()) {
                return None;
            }
            let d = q - p;
            if d.abs() > 0.0 {
                let (t0, t1) = ((lo - p) / d, (hi - p) / d);
                let (t0, t1) = (t0.min(t1).max(0.0), t0.max(t1).min(1.0));
                (t0 <= t1).then_some((t0, t1))
            } else {
                (lo <= p && p <= hi).then_some((0.0, 1.0))
            }
        };
        let mut spans = [None; 3];
        let Some((y0, y1)) = clip(self.end.y - self.wy, self.end.y + self.wy, a.y, b.y) else { return spans };
        // More than two turns can meet more than three copies. Measure the whole latitude
        // stretch instead; edge_from's piece and work limits still bound it and report coarseness.
        if self.wx.is_infinite() || (b.x - a.x).abs() > 2.0 * std::f64::consts::TAU * rustgis_geom::MERCATOR_R {
            spans[0] = (a.x.is_finite() && b.x.is_finite()).then_some((y0, y1));
            return spans;
        }
        for (span, s) in spans.iter_mut().zip(self.shifts(a.x / 2.0 + b.x / 2.0)) {
            *span = clip(self.end.x + s - self.wx, self.end.x + s + self.wx, a.x, b.x).and_then(|(x0, x1)| {
                let (t0, t1) = (x0.max(y0), x1.min(y1));
                (t0 <= t1).then_some((t0, t1))
            });
        }
        spans
    }
}

/// How far `e` (placed by [`about_pole`], about the North Pole when `north`) is, squared, from the
/// stretch `t` of the edge `a`–`b` (in the analysis plane). Beyond 85.05° the edge, straight in
/// the plane, is a spiral in the frame: it's measured in pieces short enough that none strays from
/// it by more than a thousandth of `tol_m`, at least a millimeter. Where the stretch reaches into
/// the band it isn't a spiral there, so that bound doesn't hold as such: the pieces are cut to
/// half the allowance, far finer than the edge bends there. The pieces count against `work`; a
/// stretch needing more than [`POLAR_PIECES_MAX`] is measured in that many and sets `coarse`. At
/// t = 0 and 1 the stretch ends at the edge's vertices `la` and `lb` (longitude/latitude),
/// converted as an end is (not at a + (b − a)·1), so an end on a vertex is placed on it.
fn edge_from(
    e: Coord,
    (a, b): (Coord, Coord),
    (la, lb): (Coord, Coord),
    (t0, t1): (f64, f64),
    north: bool,
    tol_m: f64,
    work: &mut usize,
    coarse: &mut bool,
) -> Result<f64, WorkLimit> {
    let at = |t: f64| {
        if t <= 0.0 {
            la
        } else if t >= 1.0 {
            lb
        } else {
            plane_to_lonlat(Coord::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t))
        }
    };
    let (p, q) = (at(t0), at(t1));
    // Pieces short enough that none strays from the spiral by more than `stray`.
    let colat = |c: Coord| (90.0 - if north { c.y } else { -c.y }).to_radians();
    let rho = WGS84_POLAR_RADIUS_M * colat(p).max(colat(q));
    let drho = WGS84_POLAR_RADIUS_M * (colat(p) - colat(q)).abs();
    let dl = ((b.x - a.x) * (t1 - t0) / rustgis_geom::MERCATOR_R).abs();
    let reaches_band = p.y.abs() <= MAX_LAT || q.y.abs() <= MAX_LAT;
    let stray = (tol_m * POLAR_STRAY_SHARE).max(POLAR_STRAY_MIN_M) / if reaches_band { 2.0 } else { 1.0 };
    let n = (crate::geodesic::spiral_stray(rho, drho, dl) / stray).sqrt();
    // Past the cap, the cap; a count that overflows or isn't a number (a coordinate far out of
    // range, or missing), one piece. Either is coarse. Along a meridian, one piece, exactly.
    let pieces = if !n.is_finite() {
        *coarse = true;
        1.0
    } else if n > POLAR_PIECES_MAX {
        *coarse = true;
        POLAR_PIECES_MAX
    } else if n > 1.0 {
        n.ceil()
    } else {
        1.0
    };
    charge(work, pieces as usize)?;
    let (mut last, mut d2, mut k) = (about_pole(p, north), f64::INFINITY, 0.0);
    while k < pieces {
        k += 1.0;
        let t = if k >= pieces { t1 } else { t0 + (t1 - t0) * k / pieces };
        let next = about_pole(at(t), north);
        d2 = d2.min(rustgis_data::geometry::seg_dist2(&[last, next], e));
        last = next;
    }
    Ok(d2)
}

/// How far a walk along an edge from its start got: [`walk_edge`].
#[derive(Debug, PartialEq)]
enum Walked {
    /// It passed the distance asked for here, the edge's parameter (0 at its start, 1 at its end).
    Past(f64),
    /// It didn't: the edge is this long (meters).
    Short(f64),
}

/// Where the walk from `a` along the edge `a`–`b` (in the analysis plane), in the frame about a
/// pole (the North Pole when `north`), passes `skip` meters: in pieces of at most
/// [`POLAR_LENGTH_STEP`] of longitude, each counting against `work`, up to the one that passes it,
/// within which the place is found by halving the piece, to a millimeter, each halving counting
/// against `work` too. An edge whose length overflows or isn't a number (a coordinate far out of
/// range, or missing) is one piece, and sets `coarse`, as does one needing more than
/// [`POLAR_PIECES_MAX`], walked in that many, longer (their chords fall shorter, so the walk passes
/// later, never early).
fn walk_edge((a, b): (Coord, Coord), north: bool, skip: f64, work: &mut usize, coarse: &mut bool) -> Result<Walked, WorkLimit> {
    let n = ((b.x - a.x) / rustgis_geom::MERCATOR_R).abs() / POLAR_LENGTH_STEP;
    let pieces = if !n.is_finite() {
        *coarse = true;
        1.0
    } else if n > POLAR_PIECES_MAX {
        *coarse = true;
        POLAR_PIECES_MAX
    } else {
        n.ceil().max(1.0)
    };
    // At its ends, the edge's own vertices (a + (b − a)·t doesn't come back to them when b − a
    // overflows).
    let at = |t: f64| {
        let c = if t <= 0.0 {
            a
        } else if t >= 1.0 {
            b
        } else {
            Coord::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
        };
        about_pole(plane_to_lonlat(c), north)
    };
    let (mut last, mut length, mut k) = (at(0.0), 0.0, 0.0);
    while k < pieces {
        charge(work, 1)?;
        k += 1.0;
        let next = at(k / pieces);
        let piece = (next.x - last.x).hypot(next.y - last.y);
        if length + piece > skip {
            // Where in the piece it's `skip - length` from the piece's start, found by halving: its
            // parameter isn't in proportion to its length (a piece reaching from beyond 85.05° far
            // into the band stretches in the plane about 11.6 times more per meter beyond it). At
            // the piece's end when nothing is to be skipped, so a zero tolerance never measures
            // the end itself; at or just past the place, never before it.
            let (mut lo, mut hi) = ((k - 1.0) / pieces, k / pieces);
            if skip > 0.0 {
                let rest = skip - length;
                // How far past the place `hi` is; halved until it's within a millimeter, each
                // halving a unit of work.
                let (mut over, mut halvings) = (piece - rest, 0);
                while over > POLAR_STRAY_MIN_M && halvings < PLACE_HALVINGS {
                    let mid = 0.5 * (lo + hi);
                    if mid <= lo || mid >= hi {
                        break;
                    }
                    halvings += 1;
                    charge(work, 1)?;
                    let p = at(mid);
                    let d = (p.x - last.x).hypot(p.y - last.y);
                    if d < rest {
                        lo = mid;
                    } else {
                        hi = mid;
                        over = d - rest;
                    }
                }
            }
            return Ok(Walked::Past(hi));
        }
        length += piece;
        last = next;
    }
    Ok(Walked::Short(length))
}

/// The dangle check's ends beyond 85.05° (#1033). There the analysis plane stretches east–west by
/// sec(latitude) but north–south by a constant sec(85.05°), and a pole is a line, so an end is
/// measured in a frame about its pole ([`about_pole`]) instead, right up to the pole, where every
/// longitude meets, and across ±180°. The parts come from the grid's cells within the end's reach,
/// only those holding any (an end near a pole reaches every longitude, a whole row of cells).
struct PolarEnds<'a> {
    lines: &'a [(usize, Vec<Vec<Coord>>)],
    cells: Cells,
    /// Each row's cells that hold parts, by column, in order, with their parts.
    occupied: Vec<Vec<(i64, &'a [(usize, usize)])>>,
    /// Each line's first part's place among all the parts, and the end each part was last opened
    /// for (so a part in many cells is measured once an end).
    first: Vec<usize>,
    seen: Vec<usize>,
    end: usize,
    /// Cheap reads so far ([`READS_A_WORK`]).
    reads: usize,
    /// Whether a stretch was measured in [`POLAR_PIECES_MAX`] pieces, coarser than it needed: the
    /// check then says it's incomplete.
    coarse: bool,
}

impl<'a> PolarEnds<'a> {
    fn new(
        lines: &'a [(usize, Vec<Vec<Coord>>)],
        grid: &'a std::collections::HashMap<(i64, i64), Vec<(usize, usize)>>,
        cells: Cells,
    ) -> Self {
        let mut first = Vec::with_capacity(lines.len());
        let mut parts = 0usize;
        for (_, ps) in lines {
            first.push(parts);
            parts = parts.saturating_add(ps.len());
        }
        // The grid spans at most 513 rows and columns; a cell beyond them is never looked in. (The
        // cap on rows, well past 513, only guards against a grid built otherwise.)
        let rows = usize::try_from(cells.last.1.saturating_add(1)).unwrap_or(0).min(1024);
        let mut occupied: Vec<Vec<(i64, &'a [(usize, usize)])>> = vec![Vec::new(); rows];
        for (&(gx, gy), entries) in grid {
            if (0..=cells.last.0).contains(&gx)
                && let Some(row) = usize::try_from(gy).ok().and_then(|gy| occupied.get_mut(gy))
            {
                row.push((gx, entries.as_slice()));
            }
        }
        occupied.iter_mut().for_each(|row| row.sort_unstable_by_key(|(gx, _)| *gx));
        Self { lines, cells, occupied, first, seen: vec![0; parts], end: 0, reads: 0, coarse: false }
    }

    /// Whether `end` (in the analysis plane; `at` in longitude/latitude), an end of part `pi` of
    /// line `li` (its first point when `at_start`), comes within `tol_m` of a line: another part,
    /// or its own past the stretch within twice the tolerance of the end, as within the band. Only
    /// the stretches of edges within the end's reach ([`Reach`]) are measured. Each cell holding
    /// parts, entry, part opened, edge whose box meets the reach and piece measured counts against
    /// `work`, and edges out of reach count [`READS_A_WORK`] to a unit. The end's own part is read
    /// once an end, as within the band: its edges are measured for length (in pieces) until the
    /// walk passes twice the tolerance, and the rest, from that point on, as others' are.
    fn meets(
        &mut self,
        (li, pi, at_start): (usize, usize, bool),
        (end, at): (Coord, Coord),
        tol_m: f64,
        work: &mut usize,
    ) -> Result<bool, WorkLimit> {
        let north = at.y > 0.0;
        let e = about_pole(at, north);
        let lines = self.lines;
        let reach = Reach::new(end, at.y, tol_m);
        // Whether the edge `a`–`b`, from its parameter `from` on, comes within the tolerance.
        let mut near = |a: &Coord, b: &Coord, from: f64, work: &mut usize, coarse: &mut bool| -> Result<bool, WorkLimit> {
            if !reach.boxed(a, b) {
                return read(&mut self.reads, work).map(|()| false);
            }
            charge(work, 1)?;
            let mut lonlat = None;
            for (t0, t1) in reach.spans(a, b).into_iter().flatten() {
                let t0 = t0.max(from);
                if t0 > t1 {
                    continue;
                }
                let ends = *lonlat.get_or_insert_with(|| (plane_to_lonlat(*a), plane_to_lonlat(*b)));
                if edge_from(e, (*a, *b), ends, (t0, t1), north, tol_m, work, coarse)? <= tol_m * tol_m {
                    return Ok(true);
                }
            }
            Ok(false)
        };
        // Its own part, from the end on: the rest, past twice the tolerance along it, counts too (a
        // line curling back onto itself, like a 6, doesn't dangle there). The rest starts where the
        // walk passes that, inside an edge too: beyond 85.05° an edge is a spiral in the frame, and
        // one winding round the pole comes back past the end.
        let part = lines.get(li).and_then(|(_, ps)| ps.get(pi)).map(Vec::as_slice).unwrap_or(&[]);
        let n = part.len();
        let (mut walked, mut past) = (0.0, false);
        for i in 0..n.saturating_sub(1) {
            let ends = if at_start { (part.get(i), part.get(i + 1)) } else { (part.get(n - 1 - i), part.get(n - 2 - i)) };
            let (Some(a), Some(b)) = ends else { break };
            let skip = 2.0 * tol_m - walked;
            let from = if past {
                0.0
            } else if skip <= 0.0 && tol_m > 0.0 {
                // The edges before came to exactly twice the tolerance: the rest is all of this one.
                past = true;
                0.0
            } else {
                match walk_edge((*a, *b), north, skip, work, &mut self.coarse)? {
                    Walked::Short(length) => {
                        walked += length;
                        continue;
                    }
                    Walked::Past(from) => {
                        past = true;
                        from
                    }
                }
            };
            if near(a, b, from, work, &mut self.coarse)? {
                return Ok(true);
            }
        }
        let cells = self.cells;
        let rows = cells.key(end.x, end.y - reach.wy).1.max(0)..=cells.key(end.x, end.y + reach.wy).1.min(cells.last.1);
        // The window's columns and its copies', in order, each column once where they overlap.
        let mut columns = [(0, -1); 3];
        for (span, shift) in columns.iter_mut().zip(reach.shifts(cells.origin.0 + cells.size * cells.last.0 as f64 / 2.0)) {
            let left = cells.key(end.x + shift - reach.wx, end.y).0.max(0);
            *span = (left, cells.key(end.x + shift + reach.wx, end.y).0.min(cells.last.0));
        }
        // A grid wider than two turns can contain many copies. Scan its occupied cells once;
        // the edge tests use the nearest turn, and the work limit bounds the scan (or, where there is
        // none, Cancel stops it: see `past_limit`).
        if cells.size * (cells.last.0 as f64 + 1.0) > 2.0 * std::f64::consts::TAU * rustgis_geom::MERCATOR_R {
            columns = [(0, cells.last.0), (0, -1), (0, -1)];
        }
        columns.sort_unstable();
        let mut done = -1i64;
        for span in &mut columns {
            span.0 = span.0.max(done.saturating_add(1));
            done = done.max(span.1);
        }
        self.end = self.end.wrapping_add(1);
        for gy in rows {
            let Some(row) = usize::try_from(gy).ok().and_then(|gy| self.occupied.get(gy)) else { continue };
            for &(from, to) in &columns {
                let start = row.partition_point(|(gx, _)| *gx < from);
                for &(_, entries) in row.iter().skip(start).take_while(|(gx, _)| *gx <= to) {
                    charge(work, 1)?;
                    for &(oli, opi) in entries {
                        charge(work, 1)?;
                        let Some(seen) = self.first.get(oli).and_then(|f| self.seen.get_mut(f + opi)) else { continue };
                        if *seen == self.end || (oli, opi) == (li, pi) {
                            continue;
                        }
                        *seen = self.end;
                        charge(work, 1)?;
                        let other = lines.get(oli).and_then(|(_, ps)| ps.get(opi)).map(Vec::as_slice).unwrap_or(&[]);
                        for w in other.windows(2) {
                            let [a, b] = w else { continue };
                            if near(a, b, 0.0, work, &mut self.coarse)? {
                                return Ok(true);
                            }
                        }
                    }
                }
            }
        }
        Ok(false)
    }
}

/// A part without the stretch within `skip` metres (along the line) of one end: from the first
/// vertex further than that, to the other end.
fn rest_of_part(part: &[Coord], from_start: bool, skip: f64) -> Vec<Coord> {
    let pts: Vec<Coord> = if from_start { part.to_vec() } else { part.iter().rev().copied().collect() };
    let mut walked = 0.0;
    for (i, w) in pts.windows(2).enumerate() {
        let (Some(a), Some(b)) = (w.first(), w.get(1)) else { break };
        walked += ((b.x - a.x).powi(2) + (b.y - a.y).powi(2)).sqrt();
        if walked > skip {
            return pts.get(i + 1..).map(<[Coord]>::to_vec).unwrap_or_default();
        }
    }
    Vec::new()
}

/// Whether polygons (in the analysis plane, of one feature or several) hold the North Pole (the
/// South Pole when not `north`) inside them together, as the check counts the inside: on the
/// ground they surround it, so in the plane they run along that edge of the world a whole turn,
/// however their longitudes are written (from −180° to 180°, from 0° to 360°, or in parts
/// meeting or overlapping along meridians, written either way). They do if lines 0.13 m, 1 m,
/// 10 m, … 100 km off it in the plane (1.1 cm to 8.7 km on the ground; the nearest just past
/// [`rustgis_geom::POLE_TOLERANCE`], within which the overlays take a polygon to reach the pole)
/// lie inside them all the way around but for gaps of under a meter (9e-6° of longitude), as the
/// overlays' rounding leaves seams centimeters wide in the plane (nothing on the ground beside the
/// pole), from the nearest out to the first wholly outside them, where they end (#1033). A gap
/// reaching the pole (between polygons, in one's outline, or a hole no other polygon fills),
/// however narrow beside it, widens away from it, so it counts once it's wider than a meter on one
/// of the lines; one narrower all the way out to 100 km is taken for a seam. A gap near the pole
/// that doesn't reach it, crossing a line, counts too: the check leans to reporting. A polygon
/// whose crossings with a line can't be worked out (a coordinate missing or infinite there, or so
/// far around, a million turns, that a meter is lost in rounding) doesn't count. When the rest
/// don't surround the pole, or might not have with them (the lines end at one wholly outside the
/// rest that a polygon left out reaches), the rows (`polygons` come with their features' rows) of
/// those left out are returned with the answer, each once, for the check to say; otherwise those
/// left out changed nothing.
fn surrounds_pole<'a>(polygons: impl IntoIterator<Item = (usize, &'a geo::Polygon<f64>)>, north: bool) -> (bool, Vec<usize>) {
    /// The widest gap, in the plane's meters, taken for a seam.
    const SEAM_M: f64 = 1.0;
    let (rows, polygons): (Vec<usize>, Vec<&geo::Polygon<f64>>) = polygons.into_iter().unzip();
    let mut skipped = vec![false; polygons.len()];
    let round = std::f64::consts::TAU * rustgis_geom::MERCATOR_R;
    let inside = |gaps: &[(f64, f64)]| gaps.iter().all(|(a, b)| b - a <= SEAM_M);
    let ended = |gaps: &[(f64, f64)]| gaps.iter().any(|(a, b)| b - a >= round);
    let mut lines = [0.13, 1.0, 10.0, 100.0, 1e3, 1e4, 1e5].into_iter();
    let (mut surrounds, mut uncertain) = (false, false);
    if let Some(near) = lines.next() {
        surrounds = inside(&outside_line(&polygons, north, near, &mut skipped).0);
        for off in lines {
            if !surrounds {
                break;
            }
            let (gaps, left) = outside_line(&polygons, north, off, &mut skipped);
            if ended(&gaps) {
                // Where the polygons end, unless one left out reaches the line.
                uncertain = left;
                break;
            }
            surrounds = inside(&gaps);
        }
    }
    if surrounds && !uncertain {
        return (true, Vec::new());
    }
    let mut left_out: Vec<usize> = rows.iter().zip(&skipped).filter(|(_, s)| **s).map(|(r, _)| *r).collect();
    left_out.sort_unstable();
    left_out.dedup();
    (surrounds, left_out)
}

/// The stretches of the line `off` meters off the North Pole (the South Pole when not `north`) in
/// the analysis plane that lie outside `polygons`, within one turn from 0, a stretch across its end
/// taken whole (so it may run past a turn), for [`surrounds_pole`], and whether it left out a
/// polygon. A polygon that may reach the line but that it can't use is marked in `skipped`; one
/// whose latitudes miss the line plays no part, however its longitudes are written.
fn outside_line(polygons: &[&geo::Polygon<f64>], north: bool, off: f64, skipped: &mut [bool]) -> (Vec<(f64, f64)>, bool) {
    /// The farthest a polygon may lie east or west in the plane (meters, about a million turns),
    /// where it still rounds to about a centimeter, well under a seam.
    const FAR_M: f64 = 4.0e13;
    let round = std::f64::consts::TAU * rustgis_geom::MERCATOR_R;
    let pole = lonlat_to_plane(Coord::new(0.0, if north { 90.0 } else { -90.0 })).y;
    let y = if north { pole - off } else { pole + off };
    // Each polygon's stretches of the line inside it: inside its outline, less those inside its
    // holes (so a hole outside the outline takes nothing), between the places each ring crosses
    // the line (worked out exactly, where an overlay would round them to a grid); each brought
    // within one turn (split where it wraps).
    let mut inside: Vec<(f64, f64)> = Vec::new();
    let (mut outline, mut holes) = (Vec::new(), Vec::new());
    let mut left = false;
    for (i, polygon) in polygons.iter().enumerate() {
        let Some(r) = polygon.bounding_rect() else { continue };
        let mut skip = || {
            left = true;
            if let Some(s) = skipped.get_mut(i) {
                *s = true;
            }
        };
        let (y0, y1) = (r.min().y, r.max().y);
        if y0.is_finite() && y1.is_finite() && !(y0 <= y && y <= y1) {
            continue;
        }
        let usable = [r.min().x, y0, r.max().x, y1].iter().all(|v| v.is_finite()) && r.min().x >= -FAR_M && r.max().x <= FAR_M;
        if !usable {
            skip();
            continue;
        }
        outline.clear();
        holes.clear();
        // A coordinate missing would pair the crossings wrongly.
        if !ring_stretches(polygon.exterior(), y, &mut outline)
            || !polygon.interiors().iter().all(|hole| ring_stretches(hole, y, &mut holes))
        {
            skip();
            continue;
        }
        holes.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (lo, hi) in less(&outline, &holes) {
            if hi - lo >= round {
                return (Vec::new(), left);
            }
            let from = lo.rem_euclid(round);
            let to = from + (hi - lo);
            inside.push((from, to.min(round)));
            if to > round {
                inside.push((0.0, to - round));
            }
        }
    }
    // What lies between them, west to east, from the turn's start.
    inside.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut outside = Vec::new();
    let mut reached = 0.0;
    for (from, to) in inside {
        if from > reached {
            outside.push((reached, from));
        }
        reached = f64::max(reached, to);
    }
    if reached < round {
        outside.push((reached, round));
    }
    // A stretch running across the turn's end and on from its start is one.
    if let [first, .., last] = outside.as_mut_slice()
        && first.0 <= 0.0
        && last.1 >= round
    {
        last.1 = round + first.1;
        outside.remove(0);
    }
    (outside, left)
}

/// Adds to `out` the stretches of the line at `y` inside `ring`, between the places it crosses
/// the line, paired west to east; false when a crossing can't be worked out (a coordinate missing
/// or infinite).
fn ring_stretches(ring: &geo::LineString<f64>, y: f64, out: &mut Vec<(f64, f64)>) -> bool {
    let mut crossings: Vec<f64> = ring
        .lines()
        .filter(|e| (e.start.y > y) != (e.end.y > y))
        .map(|e| e.start.x + (y - e.start.y) * (e.end.x - e.start.x) / (e.end.y - e.start.y))
        .collect();
    if crossings.iter().any(|x| !x.is_finite()) {
        return false;
    }
    crossings.sort_by(f64::total_cmp);
    out.extend(crossings.as_chunks::<2>().0.iter().filter(|[lo, hi]| lo < hi).map(|&[lo, hi]| (lo, hi)));
    true
}

/// The parts of the stretches `of` (apart, west to east, as [`ring_stretches`] gives them) outside
/// every one of `holes` (sorted by where they start), in one pass along both: a ring crossing the
/// line a million times costs no more than its crossings.
fn less(of: &[(f64, f64)], holes: &[(f64, f64)]) -> Vec<(f64, f64)> {
    // The holes' stretches joined where they overlap, so they too lie apart, west to east.
    let mut apart: Vec<(f64, f64)> = Vec::with_capacity(holes.len());
    for &(lo, hi) in holes {
        match apart.last_mut() {
            Some(last) if lo <= last.1 => last.1 = last.1.max(hi),
            _ => apart.push((lo, hi)),
        }
    }
    let mut out = Vec::new();
    let mut next = 0;
    for &(mut lo, hi) in of {
        // Holes ending before this stretch end before every later one too.
        while apart.get(next).is_some_and(|h| h.1 <= lo) {
            next += 1;
        }
        // Those overlapping it: the last of them may overlap the next stretch, so it's kept.
        for &(hole_lo, hole_hi) in apart.get(next..).unwrap_or_default() {
            if hole_lo >= hi {
                break;
            }
            if hole_lo > lo {
                out.push((lo, hole_lo));
            }
            lo = lo.max(hole_hi);
            if lo >= hi {
                break;
            }
        }
        if lo < hi {
            out.push((lo, hi));
        }
    }
    out
}

/// Points of `ds` that fall in no polygon of `by`. A point at a pole (to within
/// [`rustgis_geom::POLE_TOLERANCE`]) also falls in the polygons of `by` when together they surround
/// the pole (`surrounds_pole`); ones that only touch it, at a corner, hold it on their boundary,
/// as everywhere else (#1033). Features of `by` the test at a pole had to leave out (a coordinate
/// missing or infinite, or a million turns around) when the rest don't surround it, or might not
/// have with them, are counted in `skipped`, each once at either pole, for the check to say its
/// result there may be wrong; so are those with a coordinate that isn't a number (no point is tested
/// against one with a coordinate missing). Each point is tested only against the polygons whose boxes may hold
/// it, through an index of them (#1252).
pub fn not_covered(ds: &Dataset, rows: &[usize], by: &Dataset) -> Checked {
    let all: Vec<usize> = (0..by.features.len()).collect();
    // Geo can't orient a ring with a coordinate missing, so one with it can't be tested.
    let missing = |r: &usize| {
        let no_number = |c: &Coord| c.x.is_nan() || c.y.is_nan();
        matches!(by.features.geometry(*r).as_deref(), Some(Geometry::Polygon(parts)) if parts.iter().flatten().flatten().any(no_number))
    };
    let whole: Vec<usize> = all.iter().copied().filter(|r| !missing(r)).collect();
    let polys = polygons(by, &whole);
    let index = crate::tools::ExtentIndex::new(polys.iter().map(|(_, _, bb)| Extent::new(bb.min().x, bb.min().y, bb.max().x, bb.max().y)));
    // Whether the polygons together surround each pole, found at the first point there, with the
    // features left out.
    type Holds = Option<(bool, Vec<usize>)>;
    let (mut holds_north, mut holds_south): (Holds, Holds) = (None, None);
    let with_skipped = |c: Checked, north: &Holds, south: &Holds| {
        let mut left_out: Vec<usize> = north.iter().chain(south).flat_map(|(_, rows)| rows.iter().copied()).collect();
        let bad = |r: &usize| by.features.geometry(*r).is_some_and(|g| polygon_not_finite(&g));
        left_out.extend(all.iter().copied().filter(bad));
        left_out.sort_unstable();
        left_out.dedup();
        Checked { skipped: left_out.len(), ..c }
    };
    let parts = || polys.iter().flat_map(|(r, mp, _)| mp.0.iter().map(move |p| (*r, p)));
    let mut out = Vec::new();
    crate::control::begin(rows.len());
    for (i, r) in rows.iter().enumerate() {
        if crate::control::cancelled() {
            return with_skipped(Checked::partial(out), &holds_north, &holds_south);
        }
        crate::control::reached(i);
        let pts: Vec<Coord> = match ds.features.geometry(*r).as_deref() {
            Some(Geometry::Point(c)) => vec![*c],
            Some(Geometry::MultiPoint(v)) => v.clone(),
            _ => continue,
        };
        for c in pts {
            let m = to_plane(c);
            let p = geo::Point::new(m.x, m.y);
            let surrounded = match crate::convert::reaches_poles(c.y, c.y) {
                (true, _) => holds_north.get_or_insert_with(|| surrounds_pole(parts(), true)).0,
                (_, true) => holds_south.get_or_insert_with(|| surrounds_pole(parts(), false)).0,
                _ => false,
            };
            let covered = surrounded
                || index.any_candidate(&Extent::new(m.x, m.y, m.x, m.y), |i| {
                    polys.get(i).is_some_and(|(_, mp, bb)| rects_touch(bb, &geo::Rect::new(p.0, p.0)) && mp.contains(&p))
                });
            if !covered {
                out.push(TopologyError { rows: vec![*r], at: c });
            }
        }
        if out.len() >= MAX_ERRORS {
            return with_skipped(Checked::partial(out), &holds_north, &holds_south);
        }
    }
    with_skipped(Checked::done(out), &holds_north, &holds_south)
}

#[cfg(test)]
mod tests {
    #[test]
    fn replacement_keeps_distinct_supplied_values_at_coincident_vertices() {
        use super::replacement_values;
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm};

        let c = Coord::new(0.0, 0.0);
        let mut input = Dataset::new("points", GeometryType::Point, vec![]);
        let old =
            Shape::with_zm(Geometry::MultiPoint(vec![c, Coord::new(1.0, 0.0)]), Zm::new(Some(vec![4.0, 6.0]), None).unwrap()).unwrap();
        input.push_next_shape(Some(old), vec![]);
        let values = Zm::new(Some(vec![10.0, 20.0]), Some(vec![7.0, 9.0])).unwrap();
        let edit = Shape::with_zm(Geometry::MultiPoint(vec![c, c]), values.clone()).unwrap();
        let (out, losses) = replacement_values(edit, input.features.row(0).unwrap()).unwrap();
        assert_eq!(out.zm(), Some(&values));
        assert!(losses.is_empty(), "{losses:?}");
    }

    #[test]
    fn replacement_keeps_reversed_line_ordinates_in_vertex_order() {
        use super::replacement_values;
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm};

        let (a, b, c, d, e) =
            (Coord::new(0.0, 0.0), Coord::new(1.0, 0.0), Coord::new(0.0, 1.0), Coord::new(2.0, 0.0), Coord::new(3.0, 0.0));
        let mut input = Dataset::new("line", GeometryType::Polyline, vec![]);
        let old = Geometry::Line(vec![vec![a, b, a, c], vec![d, e]]);
        let values = Zm::new(Some(vec![10.0, 20.0, 30.0, 40.0, 50.0, 60.0]), Some(vec![8.0, 7.0, 6.0, 5.0, 4.0, 3.0])).unwrap();
        input.push_next_shape(Some(Shape::with_zm(old, values).unwrap()), vec![]);
        let replacement = Geometry::Line(vec![vec![c, a, b, a], vec![d, e]]);
        let edit = Shape::flat(replacement);
        let (out, losses) = replacement_values(edit, input.features.row(0).unwrap()).unwrap();
        let values = out.zm().unwrap();
        assert_eq!(values.z().unwrap(), [40.0, 30.0, 20.0, 10.0, 50.0, 60.0]);
        assert_eq!(values.m().unwrap(), [5.0, 6.0, 7.0, 8.0, 4.0, 3.0]);
        assert!(losses.is_empty(), "{losses:?}");
    }

    #[test]
    fn replacement_fills_missing_supplied_slots_from_the_old_edge() {
        use super::replacement_values;
        use rustgis_data::loss::LossCode;
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm};

        let c = Coord::new;
        let mut input = Dataset::new("line", GeometryType::Polyline, vec![]);
        let original = Geometry::Line(vec![vec![c(0.0, 0.0), c(2.0, 0.0)]]);
        let prior = Zm::new(Some(vec![-4.0, 8.0]), Some(vec![30.0, 10.0])).unwrap();
        input.push_next_shape(Some(Shape::with_zm(original, prior).unwrap()), vec![]);
        let edited = Geometry::Line(vec![vec![c(0.0, 0.0), c(1.0, 0.0), c(2.0, 0.0)]]);
        let supplied = Zm::new(Some(vec![-3.0, f64::NAN, 9.0]), Some(vec![35.0, f64::NAN, 9.0])).unwrap();
        let edit = Shape::with_zm(edited, supplied).unwrap();
        let (out, losses) = replacement_values(edit, input.features.row(0).unwrap()).unwrap();
        let values = Zm::new(Some(vec![-3.0, 2.0, 9.0]), Some(vec![35.0, 20.0, 9.0])).unwrap();
        assert_eq!(out.zm(), Some(&values));
        assert!(matches!(&losses[..], [loss] if loss.code == LossCode::ApproximatedZm && loss.text.contains("1 point(s)")), "{losses:?}");
    }

    #[test]
    fn replacement_keeps_explicit_values_when_the_prior_lookup_does_not_fit() {
        use super::replacement_values;
        use rustgis_data::loss::LossCode;
        use rustgis_data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm};

        let c = |x| Coord::new(x, 0.0);
        let mut input = Dataset::new("line", GeometryType::Polyline, vec![]);
        let original = Geometry::Line(vec![vec![c(0.0), c(2.0), c(4.0)]]);
        let prior = Zm::new(Some(vec![0.0, 2.0, 4.0]), Some(vec![10.0, 12.0, 14.0])).unwrap();
        input.push_next_shape(Some(Shape::with_zm(original, prior).unwrap()), vec![]);
        let edited = Geometry::Line(vec![vec![c(0.0), c(1.0), c(3.0)]]);
        let supplied = Zm::new(Some(vec![42.0, f64::NAN, f64::NAN]), None).unwrap();
        let edit = Shape::with_zm(edited.clone(), supplied.clone()).unwrap();
        let (out, losses) =
            rustgis_data::threads::within_share(1, 600, || replacement_values(edit, input.features.row(0).unwrap()).unwrap());
        assert_eq!(out.geometry(), &edited);
        assert_eq!(out.zm(), Some(&supplied));
        assert!(
            matches!(&losses[..], [loss] if loss.code == LossCode::DroppedZm && loss.text.contains("1 feature(s)") && loss.text.contains("memory planned")),
            "{losses:?}"
        );
    }

    /// The stretch of a line near an edge is what a walk along it finds.
    #[test]
    fn the_stretch_of_a_line_near_an_edge_is_what_a_walk_finds() {
        use geo::{Distance, Euclidean};
        let mut seed = 5_u64;
        let mut at = || {
            let mut next = || {
                seed ^= seed << 13;
                seed ^= seed >> 7;
                seed ^= seed << 17;
                (seed % 11) as f64 - 5.0
            };
            geo::Coord { x: next(), y: next() }
        };
        for _ in 0..3000 {
            let (line, edge) = (geo::Line::new(at(), at()), geo::Line::new(at(), at()));
            let near = stretch_near(line, edge, 1.5);
            // The same at any size.
            for by in [f64::exp2(600.0), f64::exp2(-600.0)] {
                let [line, edge] = [line, edge].map(|l| geo::Line::new(l.start * by, l.end * by));
                assert_eq!(stretch_near(line, edge, 1.5 * by), near, "{line:?} {edge:?}");
            }
            for i in 0..=50 {
                let t = f64::from(i) / 50.0;
                let d = Euclidean.distance(&geo::Point(line.start + line.delta() * t), &edge);
                // A walk's step on the limit itself may go either way.
                if (d - 1.5).abs() > 1e-9 {
                    assert_eq!(near.is_some_and(|(a, b)| a <= t && t <= b), d < 1.5, "{line:?} {edge:?} {t}");
                }
            }
        }
    }

    /// Merge deletes the features it merges, so it refuses polygons its grid can't hold together, and
    /// takes the same ones near each other, or one with no area to lose.
    #[test]
    fn merge_refuses_polygons_its_grid_would_lose() {
        let _plane = crate::convert::install(crate::convert::run_plane_for(rustgis_data::raster::Crs::WebMercator));
        let square = |x: f64, w: f64| {
            let ring = [(x, 0.0), (x + w, 0.0), (x + w, w), (x, w), (x, 0.0)];
            Geometry::Polygon(vec![vec![ring.iter().map(|&(x, y)| Coord::new(x, y)).collect()]])
        };
        let poly = |r: &[(f64, f64)]| Geometry::Polygon(vec![vec![r.iter().map(|&(x, y)| Coord::new(x, y)).collect()]]);
        // 2^30 across, so a step is a unit: a thin diagonal triangle out of reach of the rest is lost.
        let wide = poly(&[(0.0, 0.0), (1073741824.0, 0.0), (1073741824.0, 1e8), (0.0, 1e8), (0.0, 0.0)]);
        let thin = |y: f64| poly(&[(0.0, y), (2.0, y + 2.0), (4.0, y + 4.125), (0.0, y)]);
        assert_eq!(merge(&[square(0.0, 100.0), square(1e16, 128.0)]), Err(("nothing of them is left", None)));
        // Three steps off an edge is apart from it. The shape reaches twice as high elsewhere, so the
        // sliver's corners round alike.
        let w = 1073741824.0;
        let step_shape = poly(&[(0.0, 0.0), (w, 0.0), (w, 2e8), (w - 1e8, 2e8), (w - 1e8, 1e8), (0.0, 1e8), (0.0, 0.0)]);
        let off = poly(&[(5.0, 1e8 + 3.0), (6.0, 1e8 + 3.1), (7.0, 1e8 + 3.0), (5.0, 1e8 + 3.0)]);
        // So thin it has no area on a grid of its own either, but some all the same.
        let thread = poly(&[(5.0, 0.0), (6.0, 0.0), (6.0, 1e-12), (5.0, 1e-12), (5.0, 0.0)]);
        for lost in [[square(0.0, 1e10), square(1e16, 128.0)], [wide.clone(), thin(5e8)], [step_shape, off], [square(0.0, 1.0), thread]] {
            assert_eq!(merge(&lost), Err(("it is too small or thin beside the distance between them", Some(1))));
        }
        assert_eq!(merge(&[square(0.0, 1.0), square(1.0, f64::NAN)]), Err(("it has a coordinate that isn't a number", Some(1))));
        // Slivers along a neighbour, or in it, are in the result; one with no area has none to lose.
        // A part lost from a feature that keeps another is counted, and not a feature lost.
        let parts = |of: &[&Geometry]| {
            Geometry::Polygon(
                of.iter()
                    .flat_map(|g| match g {
                        Geometry::Polygon(p) => p.clone(),
                        _ => vec![],
                    })
                    .collect(),
            )
        };
        for (some, lost) in
            [([wide.clone(), parts(&[&thin(5e8), &thin(1e7)])], 1), ([parts(&[&wide, &thin(5e8), &thin(6e8)]), thin(1e7)], 2)]
        {
            assert_eq!(merge(&some).map(|(_, lost)| lost), Ok(lost), "{some:?}");
        }
        assert_eq!(
            merge(&[wide.clone(), parts(&[&thin(5e8), &thin(6e8)])]).map(|_| ()),
            Err(("it is too small or thin beside the distance between them", Some(1)))
        );
        let sliver = poly(&[(100.0, 0.0), (100.0 + 1e-9, 50.0), (100.0, 100.0), (100.0, 0.0)]);
        // So small that their own coordinates have no grid, though the union scales them: refused, as
        // what it lost can't be told.
        assert!(merge(&[square(0.0, 1e-305), square(2e-305, 1e-305)]).is_err());
        // One that lost something is counted: a triangle too, whose corners each meet a
        // square but whose sides between them are lost.
        let at = |x: f64, y: f64| {
            poly(&[(x - 10.0, y - 10.0), (x + 10.0, y - 10.0), (x + 10.0, y + 10.0), (x - 10.0, y + 10.0), (x - 10.0, y - 10.0)])
        };
        let long = poly(&[(0.0, 5e8), (10000.0, 500010000.0), (20000.0, 500020000.125), (0.0, 5e8)]);
        let spread = [wide.clone(), at(0.0, 5e8), at(10000.0, 500010000.0), at(20000.0, 500020000.125), long];
        assert!(matches!(merge(&spread), Ok((_, 1))), "{:?}", merge(&spread).map(|(_, thin)| thin));
        // Neighbours at its corners and the middles of its edges don't make it whole.
        let long = poly(&[(1000.0, 5e8), (11000.0, 500010000.0), (21000.0, 500020000.125), (1000.0, 5e8)]);
        let mut spread = vec![wide.clone(), at(1000.0, 5e8), at(11000.0, 500010000.0), at(21000.0, 500020000.125)];
        spread.extend([at(6000.0, 500005000.0), at(16000.0, 500015000.0625), long]);
        assert_eq!(merge(&spread).map(|(_, lost)| lost), Ok(1));
        for (kept, thin) in [
            ([square(0.0, 100.0), sliver], 0),
            ([square(0.0, 1e6), poly(&[(1e6, 5.0), (1e6 + 1e-5, 5.5), (1e6, 6.0), (1e6, 5.0)])], 0),
            ([wide, thin(1e7)], 0),
            ([square(0.0, 1e10), square(1e16, 1e9)], 0),
            ([square(0.0, 100.0), square(1e6, 100.0)], 0),
            ([square(0.0, 100.0), square(1e6, 0.0)], 0),
        ] {
            assert_eq!(merge(&kept).map(|(_, thin)| thin), Ok(thin), "{kept:?}");
        }
    }

    /// A polygon with a coordinate that isn't finite: the checks skip it and count it, and Merge refuses
    /// it, as it deletes the features it merges.
    #[test]
    fn polygons_that_are_not_finite_are_counted_and_not_merged() {
        let square = |x: f64| {
            let ring = [(x, 0.0), (x + 1.0, 0.0), (x + 1.0, 1.0), (x, 1.0), (x, 0.0)];
            Geometry::Polygon(vec![vec![ring.iter().map(|&(x, y)| Coord::new(x, y)).collect()]])
        };
        for bad in [f64::NAN, f64::INFINITY] {
            let mut broken = square(1.0);
            let Geometry::Polygon(parts) = &mut broken else { panic!("a polygon") };
            parts[0][0][2].x = bad;
            let mut pole = square(1.0);
            let Geometry::Polygon(parts) = &mut pole else { panic!("a polygon") };
            parts[0][0][2].y = bad;
            for broken in [broken, pole] {
                assert!(merge(&[square(0.0), broken.clone()]).is_err() && merge(&[square(0.0), square(1.0)]).is_ok());
                let mut ds = Dataset::new("d", rustgis_data::GeometryType::Polygon, vec![]);
                ds.push(Some(square(0.0)), vec![]);
                ds.push(Some(broken), vec![]);
                assert_eq!((overlaps(&ds, &[0, 1]).skipped, gaps(&ds, &[0, 1]).skipped), (1, 1));
                let mut points = Dataset::new("p", rustgis_data::GeometryType::Point, vec![]);
                points.push(Some(Geometry::Point(Coord::new(0.5, 0.25))), vec![]);
                let covered = not_covered(&points, &[0], &ds);
                assert_eq!((covered.errors.len(), covered.skipped), (0, 1));
                // An infinite one is still tested, but may cover what it shouldn't: counted either way.
                points.push(Some(Geometry::Point(Coord::new(1.5, 0.25))), vec![]);
                let covered = not_covered(&points, &[0, 1], &ds);
                assert_eq!(covered.skipped, 1);
                assert_eq!(covered.errors.len(), usize::from(bad.is_nan()), "{bad}");
                assert_eq!((overlaps(&ds, &[0]).skipped, gaps(&ds, &[0]).skipped), (0, 0));
            }
        }
    }

    use super::*;
    use rustgis_data::GeometryType;

    /// In a projected system's own plane, the dangle tolerance is measured flat there in its unit:
    /// in feet, an end 2 ft (0.61 m) from another line touches it within a metre, not within half
    /// of one; there are no poles to measure about (#2032 C2e-5).
    #[test]
    fn a_dangle_tolerance_is_in_the_systems_own_unit() {
        use crate::convert::{EAST_NORTH, RunPlane, install};
        let _feet = install(RunPlane { plane: Plane::Own, unit_m: 0.3048, axes: EAST_NORTH });
        let c = Coord::new;
        let mut ds = Dataset::new("lines", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![c(0.0, 0.0), c(100.0, 0.0)]])), vec![]);
        ds.push(Some(Geometry::Line(vec![vec![c(102.0, 0.0), c(102.0, 100.0)]])), vec![]);
        let ends = |tol_m: f64| dangles(&ds, &[0, 1], tol_m).errors.iter().map(|e| (e.rows.clone(), e.at)).collect::<Vec<_>>();
        // Both lines' far ends dangle; the near ones touch within a metre.
        assert_eq!(ends(1.0), [(vec![0], c(0.0, 0.0)), (vec![1], c(102.0, 100.0))]);
        assert_eq!(ends(0.5).len(), 4);
        // Places are given as the layer holds them, even past what a latitude can be.
        ds.push(Some(Geometry::Line(vec![vec![c(0.0, 1e7), c(1.0, 1e7)]])), vec![]);
        assert!(dangles(&ds, &[2], 1.0).errors.iter().all(|e| e.at.y == 1e7));
    }

    #[test]
    fn holes_are_taken_from_an_outline_in_one_pass() {
        // Holes overlapping each other, one running across two stretches, one covering a stretch.
        let got = less(&[(0.0, 10.0), (20.0, 30.0), (40.0, 50.0)], &[(1.0, 5.0), (2.0, 3.0), (4.0, 8.0), (9.0, 25.0), (40.0, 50.0)]);
        assert_eq!(got, [(0.0, 1.0), (8.0, 9.0), (25.0, 30.0)]);
        // A million stretches and a million holes between them, as a ring zigzagging across the
        // line would make: one pass, not a million times a million.
        let at = |i: u32, d: f64| f64::from(i) * 4.0 + d;
        let of: Vec<(f64, f64)> = (0..1_000_000).map(|i| (at(i, 0.0), at(i, 2.0))).collect();
        let holes: Vec<(f64, f64)> = (0..1_000_000).map(|i| (at(i, 1.0), at(i, 3.0))).collect();
        let got = less(&of, &holes);
        assert!(got.len() == 1_000_000 && got.iter().all(|(lo, hi)| hi - lo == 1.0));
    }

    #[test]
    fn a_polygon_left_out_at_a_pole_is_counted() {
        // Around the South Pole, a cap from 20°E round to 10°E, and the 10° between them written a
        // million turns and more on (1e9° + 90° is 10°E): that one can't be used at the pole, so a
        // point there is reported, and the check counts the polygon it left out. A whole cap
        // covers the point without looking further, and counts none.
        let c = Coord::new;
        let ring = |w: f64, e: f64| Geometry::Polygon(vec![vec![vec![c(w, -85.0), c(e, -85.0), c(e, -90.0), c(w, -90.0), c(w, -85.0)]]]);
        let cap = || ring(-180.0, 180.0);
        let (open, far) = (ring(20.0, 370.0), ring(1e9 + 90.0, 1e9 + 100.0));
        let mut pts = Dataset::new("pts", GeometryType::Point, vec![]);
        pts.push(Some(Geometry::Point(c(0.0, -90.0))), vec![]);
        let layer = |gs: Vec<Geometry>| {
            let mut by = Dataset::new("by", GeometryType::Polygon, vec![]);
            for g in gs {
                by.push(Some(g), vec![]);
            }
            by
        };
        let checked = not_covered(&pts, &[0], &layer(vec![open, far]));
        assert!(checked.errors.len() == 1 && checked.skipped == 1, "{checked:?}");
        let checked = not_covered(&pts, &[0], &layer(vec![cap()]));
        assert!(checked.errors.is_empty() && checked.skipped == 0, "{checked:?}");
        // A polygon whose latitudes miss the pole's lines plays no part, however far around it's
        // written: with a whole cap, in either order, the point is covered and none is counted.
        let at = |w: f64, e: f64, y0: f64, y1: f64| vec![c(w, y0), c(e, y0), c(e, y1), c(w, y1), c(w, y0)];
        let band = Geometry::Polygon(vec![vec![at(1e9, 1e9 + 10.0, 0.0, 10.0)]]);
        for gs in [vec![band.clone(), cap()], vec![cap(), band.clone()]] {
            let checked = not_covered(&pts, &[0], &layer(gs));
            assert!(checked.errors.is_empty() && checked.skipped == 0, "{checked:?}");
        }
        // Left out at both poles, a feature of two parts at one and a feature at the other, beside
        // that band: two features, each once.
        let open = |y0: f64, y1: f64| Geometry::Polygon(vec![vec![at(20.0, 370.0, y0, y1)]]);
        let halves =
            |y0: f64, y1: f64| Geometry::Polygon(vec![vec![at(1e9 + 90.0, 1e9 + 95.0, y0, y1)], vec![at(1e9 + 95.0, 1e9 + 100.0, y0, y1)]]);
        let mut poles = Dataset::new("pts", GeometryType::Point, vec![]);
        poles.push(Some(Geometry::Point(c(0.0, -90.0))), vec![]);
        poles.push(Some(Geometry::Point(c(0.0, 90.0))), vec![]);
        let by = layer(vec![open(-85.0, -90.0), halves(-85.0, -90.0), band, open(85.0, 90.0), halves(85.0, 90.0)]);
        let checked = not_covered(&poles, &[0, 1], &by);
        assert!(checked.errors.len() == 2 && checked.skipped == 2, "{checked:?}");
        // A cap 500 m across about the South Pole covers it out to its lines within 87 m; the line
        // 860 m off lies wholly outside it, where the check ends. A polygon left out that reaches
        // that line might have changed the answer: the point is still covered, but it's counted.
        let small = Geometry::Polygon(vec![vec![at(-180.0, 180.0, -90.0, -89.9955)]]);
        let checked = not_covered(&pts, &[0], &layer(vec![small.clone()]));
        assert!(checked.errors.is_empty() && checked.skipped == 0, "{checked:?}");
        let across = Geometry::Polygon(vec![vec![at(1e9, 1e9 + 10.0, -89.995, -89.99)]]);
        let checked = not_covered(&pts, &[0], &layer(vec![small, across]));
        assert!(checked.errors.is_empty() && checked.skipped == 1, "{checked:?}");
    }

    fn square(x: f64, y: f64, s: f64) -> Geometry {
        Geometry::Polygon(vec![vec![vec![
            Coord::new(x, y),
            Coord::new(x + s, y),
            Coord::new(x + s, y + s),
            Coord::new(x, y + s),
            Coord::new(x, y),
        ]]])
    }

    #[test]
    fn a_polar_end_counts_its_work_and_stops_at_the_limit() {
        /// Whether line 0's end at 89°N meets a line, all in one cell, with the work it took
        /// (`None`: it passed the limit, starting from `work`).
        fn run(lines: &[(usize, Vec<Vec<Coord>>)], work: usize) -> (Option<bool>, usize) {
            let end = lonlat_to_plane(Coord::new(0.0, 89.0));
            let mut grid = std::collections::HashMap::new();
            grid.insert((0, 0), vec![(0, 0), (1, 0)]);
            let cells = Cells::new((end.x - 1e9, end.y - 1e9), 1e10, (end.x, end.y));
            let mut work = work;
            let met = PolarEnds::new(lines, &grid, cells).meets((0, 0, false), (end, plane_to_lonlat(end)), 10.0, &mut work);
            (met.ok(), work)
        }
        let p = |x: f64, y: f64| lonlat_to_plane(Coord::new(x, y));
        let own = vec![p(0.0, 88.0), p(0.0, 89.0)];
        // Line 1 meets it there.
        assert_eq!(run(&[(0, vec![own.clone()]), (1, vec![vec![p(1.0, 88.0), p(0.0, 89.0)]])], 0).0, Some(true));
        // Line 1 is 1,000 points at 86°N, far off but in the cell: the end measures its own edge's
        // length (one piece, 111 km, and 26 halvings placing twice the tolerance in it to a
        // millimeter) and the edge from there on (one unit), reads the cell and its two entries,
        // opens line 1 (one unit) and finds its 999 edges out of reach (one unit per READS_A_WORK).
        let apart = [(0, vec![own]), (1, vec![(0..1_000).map(|i| p(90.0 + f64::from(i) * 1e-4, 86.0)).collect()])];
        assert_eq!(run(&apart, 0), (Some(false), 1 + 26 + 1 + 1 + 2 + 1 + 999 / READS_A_WORK));
        // Starting short of the limit, it stops on the first unit past it: its own edge, a
        // halving, the cell, an entry, opening line 1, or reading line 1's edges.
        for start in [MAX_WORK, MAX_WORK - 1, MAX_WORK - 2, MAX_WORK - 4, MAX_WORK - 10] {
            assert_eq!(run(&apart, start), (None, MAX_WORK + 1), "{start}");
        }
        // Reads count across the ends: a second end reads line 1's edges on from the first's 999.
        let end = p(0.0, 89.0);
        let cells = Cells::new((end.x - 1e9, end.y - 1e9), 1e10, (end.x, end.y));
        let mut grid = std::collections::HashMap::new();
        grid.insert((0, 0), vec![(0, 0), (1, 0)]);
        let mut polar = PolarEnds::new(&apart, &grid, cells);
        let mut ends = [(None, 0), (None, 0)];
        for (met, work) in &mut ends {
            *met = polar.meets((0, 0, false), (end, plane_to_lonlat(end)), 10.0, work).ok();
        }
        // Each end: 6 units and its 26 halvings, as above, and the reads.
        let first = 6 + 26 + 999 / READS_A_WORK;
        assert_eq!(ends, [(Some(false), first), (Some(false), 6 + 26 + (2 * 999 / READS_A_WORK - 999 / READS_A_WORK))]);
        // The end's own part's edges out of reach, past twice the tolerance, are read too: nine
        // toward and along 86°N, with no other line, after its own first edge's piece (and its 26
        // halvings) and the edge from twice the tolerance on.
        let own: Vec<Coord> = (0..9).map(|i| p(90.0 + f64::from(i) * 1e-4, 86.0)).chain([p(0.0, 88.0), end]).collect();
        let (lone, mut work) = ([(0, vec![own])], 0);
        let met = PolarEnds::new(&lone, &std::collections::HashMap::new(), cells).meets(
            (0, 0, false),
            (end, plane_to_lonlat(end)),
            10.0,
            &mut work,
        );
        assert_eq!((met.ok(), work), (Some(false), 1 + 26 + 1 + 9 / READS_A_WORK));
    }

    #[test]
    fn a_small_layer_is_checked_at_a_large_tolerance() {
        // 2,000 lines 100 m long side by side across 89 m, checked at 1 km: the grid's cells are as
        // wide as the layer, and each segment goes only into those within it, so the check
        // finishes. It wouldn't if each segment filled every cell its widened box covers: about
        // 54,000 each, twice the work limit in all.
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        for i in 0..2_000 {
            let x = f64::from(i) * 4e-7;
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(x, 0.0), Coord::new(x, 0.0009)]])), vec![]);
        }
        let checked = dangles(&ds, &(0..2_000).collect::<Vec<_>>(), 1_000.0);
        assert!(checked.complete && checked.errors.is_empty(), "complete {}, {} errors", checked.complete, checked.errors.len());
    }

    #[test]
    fn an_edge_with_a_coordinate_out_of_range_is_one_piece() {
        // Each is one piece, and coarse; so is a stretch of one in edge_from, a zero-length
        // stretch of an edge whose length overflows included (∞ × 0 is no number).
        let b = lonlat_to_plane(Coord::new(0.0, 89.0));
        for a in [Coord::new(f64::INFINITY, b.y), Coord::new(f64::NAN, b.y)] {
            let (mut work, mut coarse) = (0, false);
            let _ = walk_edge((a, b), true, 0.0, &mut work, &mut coarse);
            assert!(work == 1 && coarse, "{a:?}");
            let (mut work, mut coarse, ends) = (0, false, (plane_to_lonlat(a), plane_to_lonlat(b)));
            let e = about_pole(Coord::new(0.0, 89.0), true);
            assert!(edge_from(e, (a, b), ends, (0.0, 1.0), true, 1.0, &mut work, &mut coarse).is_ok() && coarse && work == 1, "{a:?}");
        }
        let (a, b) = (Coord::new(-f64::MAX, b.y), Coord::new(f64::MAX, b.y));
        let (mut work, mut coarse, ends) = (0, false, (plane_to_lonlat(a), plane_to_lonlat(b)));
        let e = about_pole(Coord::new(0.0, 89.0), true);
        assert!(edge_from(e, (a, b), ends, (0.5, 0.5), true, 1.0, &mut work, &mut coarse).is_ok() && coarse && work == 1);
    }

    #[test]
    fn a_long_edge_is_walked_only_as_far_as_it_needs() {
        // An edge winding round the North Pole about 194 times (70,000° of longitude), more than
        // POLAR_PIECES_MAX pieces of POLAR_LENGTH_STEP: it's walked in that many, and says so. The
        // walk from its start passes 20 m within its first piece, and stops there. A stretch of
        // it needing more than POLAR_PIECES_MAX pieces is measured in that many, and says so too.
        let (a, b) = (lonlat_to_plane(Coord::new(0.0, 88.0)), lonlat_to_plane(Coord::new(70_000.0, 88.0)));
        assert!(70_000f64.to_radians() / POLAR_LENGTH_STEP > POLAR_PIECES_MAX);
        let (mut work, mut coarse) = (0, false);
        let Ok(Walked::Past(t)) = walk_edge((a, b), true, 20.0, &mut work, &mut coarse) else { panic!("not past") };
        let passed = about_pole(plane_to_lonlat(Coord::new(a.x + (b.x - a.x) * t, a.y)), true);
        let start = about_pole(plane_to_lonlat(a), true);
        let past = (passed.x - start.x).hypot(passed.y - start.y) - 20.0;
        assert!(t < 1.0 / POLAR_PIECES_MAX && (0.0..=POLAR_STRAY_MIN_M).contains(&past), "{t} {past}");
        // One piece, and the halvings placing 20 m within it.
        let walked = work;
        assert!(coarse && walked > 1 && walked <= 1 + PLACE_HALVINGS, "{walked}");
        let ends = (plane_to_lonlat(a), plane_to_lonlat(b));
        coarse = false;
        assert!(edge_from(start, (a, b), ends, (0.0, 1.0), true, 1.0, &mut work, &mut coarse).is_ok());
        assert!(coarse && work == walked + POLAR_PIECES_MAX as usize, "{work}");
        // Under the cap (600° of longitude), the walk is as fine as it needs, and not coarse.
        let (mut work, mut coarse) = (0, false);
        let short = lonlat_to_plane(Coord::new(600.0, 88.0));
        assert!(matches!(walk_edge((a, short), true, 20.0, &mut work, &mut coarse), Ok(Walked::Past(_))) && !coarse);
    }

    #[test]
    fn an_edge_whose_piece_count_overflows_is_measured_as_one_coarse_piece() {
        // An edge at 88°N running 1e300 m across the plane (coordinates far out of range): its
        // piece count overflows. It's measured as one piece, for one unit of work, and is coarse,
        // not cut into POLAR_PIECES_MAX pieces that measure nothing better.
        let a = lonlat_to_plane(Coord::new(0.0, 88.0));
        let b = Coord::new(1e300, a.y);
        let (ends, mut work, mut coarse) = ((plane_to_lonlat(a), plane_to_lonlat(b)), 0, false);
        let e = about_pole(Coord::new(0.0, 88.0), true);
        assert!(edge_from(e, (a, b), ends, (0.0, 1.0), true, 1.0, &mut work, &mut coarse).is_ok());
        assert!(coarse && work == 1, "{work}");
    }

    #[test]
    fn a_stretch_measured_coarsely_leaves_the_check_incomplete_not_stopped() {
        // A line 11 m from the North Pole winding round it about 19,000 times (7,000,000° of
        // longitude): each end, within 20 m of the pole, reaches the whole of it, which needs about
        // a million pieces. It's measured in POLAR_PIECES_MAX, and the check says it's incomplete;
        // the other line's ends are still checked, and dangle.
        let c = Coord::new;
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![c(0.0, 89.9999), c(7_000_000.0, 89.9999)]])), vec![]);
        ds.push(Some(Geometry::Line(vec![vec![c(0.0, 86.0), c(0.001, 86.0)]])), vec![]);
        let checked = dangles(&ds, &[0, 1], 20.0);
        let other: Vec<Coord> = checked.errors.iter().filter(|e| e.rows == [1]).map(|e| e.at).collect();
        assert!(!checked.complete && other.len() == 2, "complete {}, {other:?}", checked.complete);
        // Measured as closely as it needs, a line winding a few times is complete.
        ds.features.truncate_rows(0);
        ds.push(Some(Geometry::Line(vec![vec![c(0.0, 89.9999), c(2_000.0, 89.9999)]])), vec![]);
        assert!(dangles(&ds, &[0], 20.0).complete);
    }

    #[test]
    fn a_polar_end_meets_its_own_line_past_twice_the_tolerance_within_an_edge() {
        // A hairpin at 86°N: 14.8 m east from E, then back west through E for 3°. The line passes
        // E 29.6 m along it, past twice the 10 m tolerance, inside the second edge's first piece
        // (7.8 km): E doesn't dangle, only the far end does.
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 86.0), Coord::new(0.0019, 86.0), Coord::new(-3.0, 86.0)]])), vec![]);
        let checked = dangles(&ds, &[0], 10.0);
        let at: Vec<Coord> = checked.errors.iter().map(|e| e.at).collect();
        assert!(checked.complete && at.len() == 1 && at.iter().all(|c| (c.x + 3.0).abs() < 1e-9), "{at:?}");
    }

    #[test]
    fn a_polar_end_on_a_line_reaching_far_into_the_band_dangles() {
        // Lines down a meridian, or nearly, from beyond 85.05° far into the band: each is one
        // piece, along which the plane stretches about 11.6 times more per meter beyond 85.05°
        // than within it. Twice the tolerance is found on the ground, not in proportion to the
        // plane, so the polar end doesn't meet its own line a few meters on, and both ends dangle.
        let ends = [((0.0, 86.0), (0.0, 60.0)), ((0.0, -86.0), (0.0, -60.0)), ((0.0, 89.0), (0.0, 0.0)), ((0.0, 86.0), (0.5, 60.0))];
        for ((x0, y0), (x1, y1)) in ends {
            let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(x0, y0), Coord::new(x1, y1)]])), vec![]);
            let checked = dangles(&ds, &[0], 10.0);
            assert!(checked.complete && checked.errors.len() == 2, "({x0}, {y0}) to ({x1}, {y1}): {:?}", checked.errors);
        }
        // The walk passes 20 m from the end on the ground, in the frame about the pole.
        let (a, b) = (lonlat_to_plane(Coord::new(0.0, 86.0)), lonlat_to_plane(Coord::new(0.0, 60.0)));
        let (mut work, mut coarse) = (0, false);
        let Ok(Walked::Past(t)) = walk_edge((a, b), true, 20.0, &mut work, &mut coarse) else { panic!("not past") };
        let at = about_pole(plane_to_lonlat(Coord::new(a.x, a.y + (b.y - a.y) * t)), true);
        let start = about_pole(plane_to_lonlat(a), true);
        let past = (at.x - start.x).hypot(at.y - start.y) - 20.0;
        assert!((0.0..=POLAR_STRAY_MIN_M).contains(&past), "{t} {past}");
    }

    #[test]
    fn an_edge_whose_length_overflows_leaves_the_check_incomplete() {
        // An edge along 88°N from −9.2e302° to 9.2e302° of longitude: its length in the plane
        // overflows. It's walked as one piece between its own vertices, to a length that's a
        // number, and the check says it's incomplete rather than measuring it as nothing.
        let (w, e) = (Coord::new(-9.2e302, 88.0), Coord::new(9.2e302, 88.0));
        let (a, b) = (lonlat_to_plane(w), lonlat_to_plane(e));
        assert!(a.is_finite() && b.is_finite() && (b.x - a.x).is_infinite());
        let (mut work, mut coarse) = (0, false);
        let walked = walk_edge((a, b), true, f64::INFINITY, &mut work, &mut coarse);
        assert!(coarse && work == 1 && matches!(walked, Ok(Walked::Short(l)) if l.is_finite()), "{:?}", walked.ok());
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![w, e]])), vec![]);
        assert!(!dangles(&ds, &[0], 10.0).complete);
    }

    #[test]
    fn a_polar_end_meets_its_own_line_from_exactly_twice_the_tolerance() {
        // The hairpin above at a tolerance of half its first edge's length: the walk comes to
        // twice the tolerance exactly at that edge's end, so all of the second edge counts, and it
        // passes back through E within its first piece. E doesn't dangle, only the far end does.
        let (e, f, g) = (Coord::new(0.0, 86.0), Coord::new(0.0019, 86.0), Coord::new(-3.0, 86.0));
        let (mut work, mut coarse) = (0, false);
        let first = (lonlat_to_plane(e), lonlat_to_plane(f));
        let Ok(Walked::Short(length)) = walk_edge(first, true, f64::INFINITY, &mut work, &mut coarse) else { panic!("not short") };
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![vec![e, f, g]])), vec![]);
        let checked = dangles(&ds, &[0], length / 2.0);
        let at: Vec<Coord> = checked.errors.iter().map(|e| e.at).collect();
        assert!(checked.complete && at.len() == 1 && at.iter().all(|c| (c.x + 3.0).abs() < 1e-9), "{at:?}");
    }

    #[test]
    fn an_edge_winding_round_a_pole_meets_its_own_end() {
        // One edge along 88°N through 400° of longitude passes back over both its ends (0° and,
        // a turn on, 40°): neither dangles, though each is far, along the edge, from where it
        // passes. Through 300° it doesn't come back, and both do.
        let line = |to: f64| {
            let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
            ds.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 88.0), Coord::new(to, 88.0)]])), vec![]);
            dangles(&ds, &[0], 10.0)
        };
        let wound = line(400.0);
        assert!(wound.complete && wound.errors.is_empty(), "{:?}", wound.errors);
        let open = line(300.0);
        assert!(open.complete && open.errors.len() == 2, "{:?}", open.errors);
    }

    #[test]
    fn a_polar_end_reads_only_the_cells_holding_parts() {
        // An end 1.1 m from the North Pole reaches every longitude: a whole row of 512 cells, of
        // which only the last holds a part (line 1, far off). The end measures its own edge's
        // length (one piece, 11 km, and 24 halvings placing twice the tolerance in it to a
        // millimeter) and the edge from there on, and reads that cell, its entry and line 1 (a
        // unit each); the empty cells cost nothing, and cells beyond the grid's rows and columns
        // aren't looked in.
        let p = |x: f64, y: f64| lonlat_to_plane(Coord::new(x, y));
        let end = p(0.0, 90.0 - 1e-5);
        let lines = [(0, vec![vec![p(0.0, 89.9), end]]), (1, vec![vec![p(90.0, 86.0), p(90.1, 86.0)]])];
        let mut grid = std::collections::HashMap::new();
        for cell in [(511, 0), (-1, 0), (512, 0), (511, 1)] {
            grid.insert(cell, vec![(1, 0)]);
        }
        let cells = Cells::new((end.x - 1.0, end.y - 0.5e9), 1e9, (end.x - 1.0 + 511.5e9, end.y));
        assert_eq!(cells.last, (511, 0));
        let mut work = 0;
        let met = PolarEnds::new(&lines, &grid, cells).meets((0, 0, false), (end, plane_to_lonlat(end)), 10.0, &mut work);
        assert_eq!((met.ok(), work), (Some(false), 5 + 24));
    }

    #[test]
    fn a_polar_edge_is_measured_along_its_spiral() {
        // Straight in the plane from 86°N to 89°N, turning 120° about the pole: in the frame about
        // the pole it's a spiral, far from the chord between its ends.
        let (la, lb) = (Coord::new(0.0, 86.0), Coord::new(120.0, 89.0));
        let (a, b) = (lonlat_to_plane(la), lonlat_to_plane(lb));
        let mid = about_pole(plane_to_lonlat(Coord::new((a.x + b.x) / 2.0, (a.y + b.y) / 2.0)), true);
        let chord = rustgis_data::geometry::seg_dist2(&[about_pole(la, true), about_pole(lb, true)], mid).sqrt();
        assert!(chord > 10_000.0, "{chord}");
        // A 10 m tolerance allows pieces to stray 1 cm.
        let (mut work, mut coarse, ends) = (0, false, (plane_to_lonlat(a), plane_to_lonlat(b)));
        let d = edge_from(mid, (a, b), ends, (0.0, 1.0), true, 10.0, &mut work, &mut coarse).map(f64::sqrt).unwrap_or(f64::NAN);
        assert!(d < 0.01 && work > 1 && work <= POLAR_PIECES_MAX as usize && !coarse, "{d} m, {work} pieces");
        // A vertex is on its edge (within a micrometer), and a stretch is measured on its own.
        let at_b = edge_from(about_pole(ends.1, true), (a, b), ends, (0.0, 1.0), true, 10.0, &mut work, &mut coarse).unwrap_or(f64::NAN);
        assert!(at_b < 1e-12, "{at_b}");
        let first_half = edge_from(about_pole(ends.1, true), (a, b), ends, (0.0, 0.5), true, 10.0, &mut work, &mut coarse).unwrap_or(0.0);
        assert!(first_half.sqrt() > 10_000.0, "{first_half}");
    }

    #[test]
    fn reach_finds_the_stretches_of_an_edge_within_it() {
        let round = std::f64::consts::TAU * rustgis_geom::MERCATOR_R;
        let c = Coord::new;
        let reach = Reach { end: c(0.0, 0.0), wx: 10.0, wy: 5.0 };
        // Each edge, and its stretches within the window, a turn east of it and a turn west of it.
        let cases = [
            (c(-20.0, 0.0), c(20.0, 0.0), [Some((0.25, 0.75)), None, None]),
            (c(0.0, -10.0), c(20.0, 10.0), [Some((0.25, 0.5)), None, None]),
            (c(-20.0, 10.0), c(20.0, 10.0), [None, None, None]),
            (c(round - 20.0, 0.0), c(round, 0.0), [Some((0.5, 1.0)), None, None]),
            (c(-round, 0.0), c(round, 0.0), [Some((0.5, 0.5)), Some((1.0, 1.0)), Some((0.0, 0.0))]),
            (c(f64::NAN, 0.0), c(20.0, 0.0), [None, None, None]),
            (c(0.0, f64::NAN), c(20.0, 0.0), [None, None, None]),
        ];
        for (a, b, want) in cases {
            let got = reach.spans(&a, &b);
            let close = got.iter().zip(&want).all(|(g, w)| match (g, w) {
                (Some(g), Some(w)) => (g.0 - w.0).abs() < 1e-6 && (g.1 - w.1).abs() < 1e-6,
                (g, w) => g.is_none() && w.is_none(),
            });
            assert!(close, "{a:?}–{b:?}: {got:?}");
            // The box test never turns away an edge with a stretch in reach.
            assert!(got.iter().all(Option::is_none) || reach.boxed(&a, &b), "{a:?}–{b:?}");
        }
        // A tolerance reaching the pole reaches every longitude.
        let around = Reach { end: c(0.0, 0.0), wx: f64::INFINITY, wy: 5.0 };
        assert_eq!(around.spans(&c(-1e9, -10.0), &c(1e9, 10.0)), [Some((0.25, 0.75)), None, None]);
        assert!(Reach::new(c(0.0, 0.0), 89.999_99, 10.0).wx.is_infinite() && Reach::new(c(0.0, 0.0), 89.0, 10.0).wx.is_finite());
    }

    /// The work limit holds a run that can't be cancelled, and none that can (#1291).
    #[test]
    fn a_run_that_can_be_cancelled_takes_no_work_limit() {
        assert!(past_limit(MAX_WORK + 1) && !past_limit(MAX_WORK));
        let control = crate::control::Control::stoppable();
        crate::run_under("Topology", &control, || {
            assert!(!past_limit(MAX_WORK + 1) && !past_limit(usize::MAX));
            Ok(())
        })
        .unwrap();
        assert!(past_limit(MAX_WORK + 1), "the limit holds again after the run");
        // Past the limit, a run that can be cancelled looks at Cancel every LOOK_EVERY units, a
        // charge of many units at once included, and stops.
        let control = crate::control::Control::stoppable();
        crate::run_under("Topology", &control, || {
            assert!(!past_limit(MAX_WORK + 1), "a look, not cancelled");
            control.cancel();
            assert!(!past_limit(MAX_WORK + 2), "no look until LOOK_EVERY units more");
            assert!(past_limit(MAX_WORK + 2 + 65_536), "one charge of many units past the interval looks, and stops");
            Ok(())
        })
        .unwrap_err();
    }

    #[test]
    fn checks_find_problems() {
        let mut ds = Dataset::new("p", GeometryType::Polygon, vec![]);
        ds.push(Some(square(0.0, 0.0, 1.0)), vec![]);
        ds.push(Some(square(0.5, 0.5, 1.0)), vec![]); // overlaps the first
        ds.push(Some(square(1.0, 0.0, 1.0)), vec![]); // shares an edge with the first
        let rows: Vec<usize> = (0..3).collect();
        let o = overlaps(&ds, &rows).errors;
        assert!(o.iter().any(|e| e.rows == vec![0, 1]) && !o.iter().any(|e| e.rows == vec![0, 2]), "{o:?}");
        // A ring of four squares around a hole.
        let mut ring = Dataset::new("r", GeometryType::Polygon, vec![]);
        for (x, y) in [(0.0, 0.0), (1.0, 0.0), (2.0, 0.0), (0.0, 1.0), (2.0, 1.0), (0.0, 2.0), (1.0, 2.0), (2.0, 2.0)] {
            ring.push(Some(square(x, y, 1.0)), vec![]);
        }
        let g = gaps(&ring, &(0..8).collect::<Vec<_>>()).errors;
        assert_eq!(g.len(), 1);
        assert!((g[0].at.x - 1.5).abs() < 0.1 && (g[0].at.y - 1.5).abs() < 0.1, "{:?}", g[0].at);
        // A bow tie crosses itself.
        let mut lines = Dataset::new("l", GeometryType::Polyline, vec![]);
        lines.push(
            Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0), Coord::new(1.0, 0.0), Coord::new(0.0, 1.0)]])),
            vec![],
        );
        lines.push(Some(Geometry::Line(vec![vec![Coord::new(5.0, 5.0), Coord::new(6.0, 5.0)]])), vec![]);
        lines.push(Some(Geometry::Line(vec![vec![Coord::new(6.0, 5.0), Coord::new(6.0, 6.0)]])), vec![]);
        assert_eq!(self_intersections(&lines, &[0, 1, 2]).errors.len(), 1);
        // Line 1 starts and line 2 ends in the open: two dangles (they meet at 6,5).
        assert_eq!(dangles(&lines, &[1, 2], 1.0).errors.len(), 2);
        let mut pts = Dataset::new("pt", GeometryType::Point, vec![]);
        pts.push(Some(Geometry::Point(Coord::new(0.5, 0.5))), vec![]);
        pts.push(Some(Geometry::Point(Coord::new(9.0, 9.0))), vec![]);
        assert_eq!(not_covered(&pts, &[0, 1], &ds).errors.iter().map(|e| e.rows.clone()).collect::<Vec<_>>(), vec![vec![1]]);
        // Merging two overlapping squares makes one polygon.
        let m = merge(&[square(0.0, 0.0, 1.0), square(0.5, 0.0, 1.0)]);
        assert!(matches!(&m, Ok((Geometry::Polygon(p), 0)) if p.len() == 1), "{m:?}");
    }

    #[test]
    fn sloping_shared_edge_in_lonlat_is_not_an_overlap_or_gap_sliver() {
        // Two polygons sharing a 9 km sloping edge in longitude/latitude: one has only the two
        // endpoints, the other has 11 collinear vertices along it. Web Mercator curves the edge
        // by ~0.3 mm, making a >1 m² sliver in the analysis plane (#4503).
        let (x1, x2) = (10.00, 10.12);
        let pair = |y1: f64, y2: f64, swap_dense: bool, mid_dy: f64| {
            let on = |x: f64| y1 + (y2 - y1) * (x - x1) / (x2 - x1);
            let mut mid: Vec<Coord> = (1..12)
                .map(|k| {
                    let x = x1 + (x2 - x1) * f64::from(k) / 12.0;
                    Coord::new(x, on(x) + if k == 6 { mid_dy } else { 0.0 })
                })
                .collect();
            let top = y1.max(y2) + 0.01;
            let bot = y1.min(y2) - 0.01;
            let mut north = vec![Coord::new(x2, y2), Coord::new(x2, top), Coord::new(x1, top), Coord::new(x1, y1)];
            let mut south = vec![Coord::new(x1, y1), Coord::new(x1, bot), Coord::new(x2, bot), Coord::new(x2, y2)];
            if swap_dense {
                mid.reverse();
                south.extend(mid);
                south.push(Coord::new(x1, y1));
                north.push(Coord::new(x2, y2));
            } else {
                north.extend(mid);
                north.push(Coord::new(x2, y2));
                south.push(Coord::new(x1, y1));
            }
            let mut ds = Dataset::new("p", GeometryType::Polygon, vec![]);
            ds.push(Some(Geometry::Polygon(vec![vec![north]])), vec![]);
            ds.push(Some(Geometry::Polygon(vec![vec![south]])), vec![]);
            ds
        };
        let sloping = pair(46.8006, 46.7997, false, 0.0);
        assert!(overlaps(&sloping, &[0, 1]).errors.is_empty(), "sliver along sloping shared edge");
        assert!(gaps(&sloping, &[0, 1]).errors.is_empty());
        // Swapping which polygon holds the intermediate vertices flips the sliver from an overlap
        // to an interior gap between the two polygons.
        let swapped = pair(46.8006, 46.7997, true, 0.0);
        assert!(overlaps(&swapped, &[0, 1]).errors.is_empty());
        assert!(gaps(&swapped, &[0, 1]).errors.is_empty(), "sliver gap along sloping shared edge");
        // A steep 45° shared edge over 9 km (Δφ ≈ 0.058°, ~1.2 m Web Mercator bow) also gives
        // 0 errors for both overlaps and gaps once lon/lat edges are densified.
        let steep_overlap = pair(46.80, 46.80 + 0.058, false, 0.0);
        assert!(overlaps(&steep_overlap, &[0, 1]).errors.is_empty(), "45 deg sloping edge overlap");
        assert!(gaps(&steep_overlap, &[0, 1]).errors.is_empty(), "45 deg sloping edge gap");
        let steep_gap = pair(46.80, 46.80 + 0.058, true, 0.0);
        assert!(overlaps(&steep_gap, &[0, 1]).errors.is_empty());
        assert!(gaps(&steep_gap, &[0, 1]).errors.is_empty(), "45 deg swapped sloping edge gap");
        // A 10° latitude-span edge (~1,580 km in Web Mercator at 45°N) also densifies within
        // 0.2 mm (up to MAX_BOW_SPLITS = 20) and uses fine i64 overlay so neither overlaps nor
        // gaps reports a false band.
        let long_overlap = pair(40.0, 50.0, false, 0.0);
        assert!(overlaps(&long_overlap, &[0, 1]).errors.is_empty(), "10 deg sloping edge overlap");
        assert!(gaps(&long_overlap, &[0, 1]).errors.is_empty(), "10 deg sloping edge gap");
        let long_gap = pair(40.0, 50.0, true, 0.0);
        assert!(overlaps(&long_gap, &[0, 1]).errors.is_empty());
        assert!(gaps(&long_gap, &[0, 1]).errors.is_empty(), "10 deg swapped sloping edge gap");
        let level = pair(46.8, 46.8, false, 0.0);
        assert!(overlaps(&level, &[0, 1]).errors.is_empty());
        // Moving the middle vertex 1 m south creates a real overlap.
        let real_overlap = pair(46.8006, 46.7997, false, -1.0 / 111_320.0);
        assert_eq!(overlaps(&real_overlap, &[0, 1]).errors.len(), 1);
        // Moving the middle vertex 1 m north creates a real gap between them.
        let real_gap = pair(46.8006, 46.7997, false, 1.0 / 111_320.0);
        assert_eq!(gaps(&real_gap, &[0, 1]).errors.len(), 1);
        // Moving the south polygon's bumped vertices 10 cm north on a steep 45° edge keeps them
        // ~1.1 m south of the north polygon's un-densified chord, so raw intersection is empty;
        // densifying before the intersection check still catches the real overlap.
        let hidden_bump_ov = pair(46.8, 46.858, true, 0.1 / 111_320.0);
        assert_eq!(overlaps(&hidden_bump_ov, &[0, 1]).errors.len(), 1);
    }

    #[test]
    fn mixed_sliver_and_real_overlap_reports_at_the_real_part_only() {
        // Two polygons share the 9 km sloping edge (a 2.7 m² sliver) and also overlap at a small
        // real notch — both disconnected and straddling the shared edge.
        let (x1, x2) = (10.00, 10.12);
        let (y1, y2) = (46.8006, 46.7997);
        let on = |x: f64| y1 + (y2 - y1) * (x - x1) / (x2 - x1);
        let mid: Vec<Coord> =
            (1..12).map(|k| Coord::new(x1 + (x2 - x1) * f64::from(k) / 12.0, on(x1 + (x2 - x1) * f64::from(k) / 12.0))).collect();
        let make = |notch_deg: f64| {
            let mut north = vec![Coord::new(x2, y2), Coord::new(x2, 46.81), Coord::new(x1, 46.81), Coord::new(x1, y1)];
            north.extend(mid.iter().copied());
            north.push(Coord::new(x2, y2));
            let patch = vec![
                Coord::new(10.01, 46.795),
                Coord::new(10.01 + notch_deg, 46.795),
                Coord::new(10.01 + notch_deg, 46.795 + notch_deg),
                Coord::new(10.01, 46.795 + notch_deg),
                Coord::new(10.01, 46.795),
            ];
            let south = vec![Coord::new(x1, y1), Coord::new(x1, 46.79), Coord::new(x2, 46.79), Coord::new(x2, y2), Coord::new(x1, y1)];
            let mut ds = Dataset::new("p", GeometryType::Polygon, vec![]);
            ds.push(Some(Geometry::Polygon(vec![vec![north], vec![patch]])), vec![]);
            ds.push(Some(Geometry::Polygon(vec![vec![south]])), vec![]);
            ds
        };
        // A 0.5 m square (~0.25 m²) plus the 2.7 m² sliver stays under 1 m² once the sliver is dropped.
        let sub_sqm = make(0.5 / 76_000.0);
        assert!(overlaps(&sub_sqm, &[0, 1]).errors.is_empty());
        // A 3 m square (~9 m²) reports once, located at the real overlap near lat 46.795, not the sliver.
        let real = make(3.0 / 76_000.0);
        let errs = overlaps(&real, &[0, 1]).errors;
        assert_eq!(errs.len(), 1);
        assert!((errs[0].at.y - 46.795).abs() < 1e-3, "expected real overlap at 46.795, got {:?}", errs[0].at);

        // Straddling the shared edge at x = 10.004..10.004 + w (strictly before mid[0] = 10.01):
        // the notch connects directly to the 9 km sliver so `intersection()` returns one
        // connected polygon.
        let straddling = |w_m: f64, h_m: f64| {
            let x_a = 10.004;
            let x_b = x_a + w_m / 76_000.0;
            let dy = h_m / 111_320.0;
            let mut north = vec![Coord::new(x2, y2), Coord::new(x2, 46.81), Coord::new(x1, 46.81), Coord::new(x1, y1)];
            // Insert a rectangular notch poking south across the shared edge before the mid vertices.
            north.push(Coord::new(x_a, on(x_a)));
            north.push(Coord::new(x_a, on(x_a) - dy));
            north.push(Coord::new(x_b, on(x_b) - dy));
            north.push(Coord::new(x_b, on(x_b)));
            north.extend(mid.iter().copied());
            north.push(Coord::new(x2, y2));
            let south = vec![Coord::new(x1, y1), Coord::new(x1, 46.79), Coord::new(x2, 46.79), Coord::new(x2, y2), Coord::new(x1, y1)];
            let mut ds = Dataset::new("p", GeometryType::Polygon, vec![]);
            ds.push(Some(Geometry::Polygon(vec![vec![north]])), vec![]);
            ds.push(Some(Geometry::Polygon(vec![vec![south]])), vec![]);
            ds
        };
        // A 0.6 m × 0.6 m straddling notch (~0.36 m²) attached to the 2.7 m² sliver stays under 1 m².
        assert!(overlaps(&straddling(0.6, 0.6), &[0, 1]).errors.is_empty());
        // A 2 m × 2 m straddling notch (~4 m²) is still caught even while connected to the 9 km
        // sliver, and its error point sits at the notch near x = 10.004, not the sliver's middle.
        let connected = overlaps(&straddling(2.0, 2.0), &[0, 1]).errors;
        assert_eq!(connected.len(), 1);
        assert!((connected[0].at.x - 10.004).abs() < 1e-3, "expected error at notch x=10.004, got {:?}", connected[0].at);
    }

    #[test]
    fn sliver_width_scales_with_projected_system_unit() {
        use crate::convert::{EAST_NORTH, RunPlane, install};
        let _feet = install(RunPlane { plane: Plane::Own, unit_m: 0.3048, axes: EAST_NORTH });
        let c = Coord::new;
        // Two polygons in feet sharing a 30,000 ft edge with a 0.5 mm (0.00164 ft) overlap:
        // area ≈ 49.2 ft² > least_area (10.76 ft²), but thinner than 1 mm (0.00328 ft).
        let thin_ft = 0.0005 / 0.3048;
        let mut ds = Dataset::new("p", GeometryType::Polygon, vec![]);
        ds.push(
            Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(30_000.0, 0.0), c(30_000.0, 100.0), c(0.0, 100.0), c(0.0, 0.0)]]])),
            vec![],
        );
        ds.push(
            Some(Geometry::Polygon(vec![vec![vec![
                c(0.0, -100.0),
                c(30_000.0, -100.0),
                c(30_000.0, thin_ft),
                c(0.0, thin_ft),
                c(0.0, -100.0),
            ]]])),
            vec![],
        );
        assert!(overlaps(&ds, &[0, 1]).errors.is_empty());
        // A 4 ft × 4 ft real overlap (16 ft² > 10.76 ft²) is still reported.
        let mut real = Dataset::new("p", GeometryType::Polygon, vec![]);
        real.push(Some(square(0.0, 0.0, 10.0)), vec![]);
        real.push(Some(square(6.0, 6.0, 10.0)), vec![]);
        assert_eq!(overlaps(&real, &[0, 1]).errors.len(), 1);
    }

    #[test]
    fn world_scale_layer_keeps_1mm_threshold_for_real_narrow_gaps_and_overlaps() {
        // A distant polygon in South America stretches the layer extent to world scale (where
        // `i32` `grid_step` is centimetres), yet a 1 cm × 1 km (10 m²) real overlap or gap in
        // Europe is still caught because `sliver_width()` stays 1 mm and re-checks use `i64`.
        let c = Coord::new;
        let dx = 1_000.0 / 76_000.0; // ~1 km east-west at 46.8°N
        let dy_gap = 0.01 / 111_320.0; // ~1 cm north-south (below ~3.1 cm world i32 grid step)
        let south_america =
            Geometry::Polygon(vec![vec![vec![c(-60.0, -20.0), c(-59.0, -20.0), c(-59.0, -19.0), c(-60.0, -19.0), c(-60.0, -20.0)]]]);
        // Two polygons in Europe touching along x = 10..10+dx except for a 1 cm gap in the middle.
        let x0 = 10.0;
        let x1 = x0 + dx;
        let (y0, ym, y1) = (46.8, 46.81, 46.82);
        let leg = dx * 0.05;
        let north = Geometry::Polygon(vec![vec![vec![
            c(x0, ym),
            c(x0 + leg, ym),
            c(x0 + leg, ym + dy_gap),
            c(x1 - leg, ym + dy_gap),
            c(x1 - leg, ym),
            c(x1, ym),
            c(x1, y1),
            c(x0, y1),
            c(x0, ym),
        ]]]);
        let south = Geometry::Polygon(vec![vec![vec![c(x0, y0), c(x1, y0), c(x1, ym), c(x0, ym), c(x0, y0)]]]);
        let mut ds_gap = Dataset::new("g", GeometryType::Polygon, vec![]);
        ds_gap.push(Some(south_america.clone()), vec![]);
        ds_gap.push(Some(north), vec![]);
        ds_gap.push(Some(south), vec![]);
        assert_eq!(gaps(&ds_gap, &[0, 1, 2]).errors.len(), 1, "1 cm × 900 m gap in world-scale layer");
        // And a 1 cm × 1 km real overlap in the same world-scale layer is reported too.
        let north_ov =
            Geometry::Polygon(vec![vec![vec![c(x0, ym - dy_gap), c(x1, ym - dy_gap), c(x1, y1), c(x0, y1), c(x0, ym - dy_gap)]]]);
        let south_ov = Geometry::Polygon(vec![vec![vec![c(x0, y0), c(x1, y0), c(x1, ym), c(x0, ym), c(x0, y0)]]]);
        let mut ds_ov = Dataset::new("o", GeometryType::Polygon, vec![]);
        ds_ov.push(Some(south_america), vec![]);
        ds_ov.push(Some(north_ov), vec![]);
        ds_ov.push(Some(south_ov), vec![]);
        assert_eq!(overlaps(&ds_ov, &[0, 1, 2]).errors.len(), 1, "1 cm × 1 km overlap in world-scale layer");

        // In a projected metre layer stretched to 2,097 km (`i32` grid step ≈ 3.9 mm), a local
        // 1.95 mm × 2,048 m (~4 m²) gap must not be snapped shut before filtering.
        {
            use crate::convert::{EAST_NORTH, RunPlane, install};
            let _metres = install(RunPlane { plane: Plane::Own, unit_m: 1.0, axes: EAST_NORTH });
            let outer = vec![c(0.0, 0.0), c(2_050.0, 0.0), c(2_050.0, 10.0), c(0.0, 10.0), c(0.0, 0.0)];
            let hole_195mm = vec![c(1.0, 1.0), c(1.0, 1.00195), c(2_049.0, 1.00195), c(2_049.0, 1.0), c(1.0, 1.0)];
            let far = vec![c(2_097_000.0, 0.0), c(2_097_100.0, 0.0), c(2_097_100.0, 100.0), c(2_097_000.0, 100.0), c(2_097_000.0, 0.0)];
            let mut proj_ds = Dataset::new("pm", GeometryType::Polygon, vec![]);
            proj_ds.push(Some(Geometry::Polygon(vec![vec![outer, hole_195mm]])), vec![]);
            proj_ds.push(Some(Geometry::Polygon(vec![vec![far]])), vec![]);
            assert_eq!(gaps(&proj_ds, &[0, 1]).errors.len(), 1, "1.95 mm × 2,048 m gap must survive at 2,097 km extent");

            // Near the 1 mm boundary over a 524,288 m span (`i32` step ≈ 0.488 mm), ordinary-grid
            // rounding could shrink a 1.1 mm band below 1 mm. Fine overlays keep both overlaps
            // and gaps intact.
            let mut near_ov = Dataset::new("po", GeometryType::Polygon, vec![]);
            near_ov.push(
                Some(Geometry::Polygon(vec![vec![vec![
                    c(0.0, -10.0),
                    c(524_288.0, -10.0),
                    c(524_288.0, 0.0011),
                    c(0.0, 0.0011),
                    c(0.0, -10.0),
                ]]])),
                vec![],
            );
            near_ov.push(
                Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(524_288.0, 0.0), c(524_288.0, 10.0), c(0.0, 10.0), c(0.0, 0.0)]]])),
                vec![],
            );
            assert_eq!(overlaps(&near_ov, &[0, 1]).errors.len(), 1, "1.1 mm overlap across 524 km");
            let mut near_gap = Dataset::new("pg", GeometryType::Polygon, vec![]);
            near_gap.push(
                Some(Geometry::Polygon(vec![vec![
                    vec![c(0.0, -10.0), c(524_288.0, -10.0), c(524_288.0, 10.0), c(0.0, 10.0), c(0.0, -10.0)],
                    vec![c(100.0, 0.0), c(100.0, 0.0011), c(2_148.0, 0.0011), c(2_148.0, 0.0), c(100.0, 0.0)],
                ]])),
                vec![],
            );
            assert_eq!(gaps(&near_gap, &[0]).errors.len(), 1, "1.1 mm × 2,048 m gap in 524 km extent");

            // Near-1 mm classification, including 1.0001 mm bands the old opening grid erased,
            // at both 32,768 m (`i32` step ≈ 0.0305 mm,
            // which previously widened 0.999 mm past 1 mm) and 524,288 m extents.
            for span in [32_768.0, 524_288.0] {
                for (width, expected) in [(0.000999, 0usize), (0.0010001, 1usize), (0.001001, 1usize)] {
                    let mut ov_ds = Dataset::new("bo", GeometryType::Polygon, vec![]);
                    ov_ds.push(
                        Some(Geometry::Polygon(vec![vec![vec![
                            c(0.0, -10.0),
                            c(span, -10.0),
                            c(span, 0.0),
                            c(2_048.0, 0.0),
                            c(2_048.0, width),
                            c(0.0, width),
                            c(0.0, -10.0),
                        ]]])),
                        vec![],
                    );
                    ov_ds.push(
                        Some(Geometry::Polygon(vec![vec![vec![c(0.0, 0.0), c(span, 0.0), c(span, 10.0), c(0.0, 10.0), c(0.0, 0.0)]]])),
                        vec![],
                    );
                    assert_eq!(overlaps(&ov_ds, &[0, 1]).errors.len(), expected, "span={span} overlap width={width}");

                    let mut gap_ds = Dataset::new("bg", GeometryType::Polygon, vec![]);
                    gap_ds.push(
                        Some(Geometry::Polygon(vec![vec![
                            vec![c(0.0, -10.0), c(span, -10.0), c(span, 10.0), c(0.0, 10.0), c(0.0, -10.0)],
                            vec![c(100.0, 0.0), c(100.0, width), c(2_148.0, width), c(2_148.0, 0.0), c(100.0, 0.0)],
                        ]])),
                        vec![],
                    );
                    assert_eq!(gaps(&gap_ds, &[0]).errors.len(), expected, "span={span} gap width={width}");
                }
            }
        }
    }

    #[test]
    fn narrow_curved_gap_along_sloping_edge_is_reported_and_split_budget_marks_incomplete() {
        // A ~8 mm curved interior gap along (10, 46)-(11, 47) whose midpoint bows ~372 m south of
        // the straight projected chord: measuring the matched densified hole (not its
        // intersection with the chord) still reports the ~900 m² gap.
        let c = Coord::new;
        let eps = 5e-8;
        let outer = vec![c(9.0, 45.0), c(12.0, 45.0), c(12.0, 48.0), c(9.0, 48.0), c(9.0, 45.0)];
        let narrow_hole = vec![c(10.0, 46.0), c(10.0, 46.0 + eps), c(11.0, 47.0 + eps), c(11.0, 47.0), c(10.0, 46.0)];
        let mut gap_ds = Dataset::new("g", GeometryType::Polygon, vec![]);
        gap_ds.push(Some(Geometry::Polygon(vec![vec![outer, narrow_hole]])), vec![]);
        let gap_res = gaps(&gap_ds, &[0]);
        assert!(gap_res.complete);
        assert_eq!(gap_res.errors.len(), 1, "narrow curved gap must not vanish when bowed past its chord");

        // Collinear vertices on another edge do not consume the sloping split budget, while
        // exhausting the split budget flags the check incomplete instead of emitting a false hit.
        let north = vec![c(10.0, 46.0), c(10.0, 47.5), c(11.0, 47.5), c(11.0, 47.0), c(10.5, 46.5), c(10.0, 46.0)];
        let mut south = vec![c(10.0, 46.0)];
        for i in 1..2000 {
            south.push(c(10.0 + f64::from(i) / 2000.0, 45.5));
        }
        south.extend([c(11.0, 45.5), c(11.0, 47.0), c(10.0, 46.0)]);
        let mut budget_ds = Dataset::new("b", GeometryType::Polygon, vec![]);
        budget_ds.push(Some(Geometry::Polygon(vec![vec![north]])), vec![]);
        budget_ds.push(Some(Geometry::Polygon(vec![vec![south]])), vec![]);
        let full = overlaps(&budget_ds, &[0, 1]);
        assert!(full.complete && full.errors.is_empty());
        let capped = overlaps_with_budget(&budget_ds, &[0, 1], 2);
        assert!(!capped.complete && capped.errors.is_empty(), "exhausted split budget must mark incomplete");

        // Diagonal edges crossing the Equator (asymmetric, so midpoint isn't 0°) and ±MAX_LAT split
        // right at the boundary without hitting MAX_BOW_SPLITS, keeping checks complete.
        let eq_south = vec![c(10.0, -0.3), c(10.0, -1.0), c(11.0, -1.0), c(11.0, 0.7), c(10.3, 0.0), c(10.0, -0.3)];
        let eq_north = vec![c(10.0, -0.3), c(10.0, 1.0), c(11.0, 1.0), c(11.0, 0.7), c(10.0, -0.3)];
        let mut eq_ds = Dataset::new("eq", GeometryType::Polygon, vec![]);
        eq_ds.push(Some(Geometry::Polygon(vec![vec![eq_south]])), vec![]);
        eq_ds.push(Some(Geometry::Polygon(vec![vec![eq_north.clone()]])), vec![]);
        let eq_ov = overlaps(&eq_ds, &[0, 1]);
        assert!(eq_ov.complete && eq_ov.errors.is_empty(), "Equator-crossing edge must finish completely: {eq_ov:?}");
        let eq_gap = gaps(&eq_ds, &[0, 1]);
        assert!(eq_gap.complete && eq_gap.errors.is_empty(), "Equator-crossing gap check must finish completely: {eq_gap:?}");

        // A real 100 m bump across the same Equator-crossing diagonal must be reported with complete = true.
        let eq_real_south = vec![c(10.0, -0.3), c(10.0, -1.0), c(11.0, -1.0), c(11.0, 0.7), c(10.3, 0.002), c(10.0, -0.3)];
        let mut eq_real_ds = Dataset::new("eqr", GeometryType::Polygon, vec![]);
        eq_real_ds.push(Some(Geometry::Polygon(vec![vec![eq_real_south]])), vec![]);
        eq_real_ds.push(Some(Geometry::Polygon(vec![vec![eq_north]])), vec![]);
        let eq_real_ov = overlaps(&eq_real_ds, &[0, 1]);
        assert!(eq_real_ov.complete && eq_real_ov.errors.len() == 1, "real Equator-crossing overlap: {eq_real_ov:?}");

        let cap_south = vec![c(10.0, 84.0), c(10.0, 83.0), c(11.0, 83.0), c(11.0, 86.0), c(10.5, 85.0), c(10.0, 84.0)];
        let cap_north = vec![c(10.0, 84.0), c(10.0, 87.0), c(11.0, 87.0), c(11.0, 86.0), c(10.0, 84.0)];
        let mut cap_ds = Dataset::new("cap", GeometryType::Polygon, vec![]);
        cap_ds.push(Some(Geometry::Polygon(vec![vec![cap_south]])), vec![]);
        cap_ds.push(Some(Geometry::Polygon(vec![vec![cap_north]])), vec![]);
        let cap_ov = overlaps(&cap_ds, &[0, 1]);
        assert!(cap_ov.complete && cap_ov.errors.is_empty(), "polar-cap-crossing edge: {cap_ov:?}");

        // A real gap hidden behind a sparse neighbour's straight projected chord: polygon A sits
        // south of the 1° chord (10,46)-(11,47) with only two endpoints (projected chord covers
        // 372 m north of the true curve), while polygon B sits 10 m north of the true curve. Raw
        // un-densified chords overlap and hide the 10 m gap; densifying before the union reveals it.
        let hidden_a = vec![c(9.95, 46.0), c(9.95, 45.0), c(11.05, 45.0), c(11.05, 47.0), c(11.0, 47.0), c(10.0, 46.0), c(9.95, 46.0)];
        let d_lat = 10.0 / 111_320.0;
        let mut hidden_b = vec![c(9.95, 46.0), c(9.95, 48.0), c(11.05, 48.0), c(11.05, 47.0), c(11.0, 47.0)];
        for k in (1..64).rev() {
            let t = f64::from(k) / 64.0;
            hidden_b.push(c(10.0 + t, 46.0 + t + d_lat));
        }
        hidden_b.extend([c(10.0, 46.0), c(9.95, 46.0)]);
        let mut hidden_ds = Dataset::new("hg", GeometryType::Polygon, vec![]);
        hidden_ds.push(Some(Geometry::Polygon(vec![vec![hidden_a]])), vec![]);
        hidden_ds.push(Some(Geometry::Polygon(vec![vec![hidden_b]])), vec![]);
        let hidden_res = gaps(&hidden_ds, &[0, 1]);
        assert!(hidden_res.complete);
        assert_eq!(hidden_res.errors.len(), 1, "10 m gap hidden by straight chord must be reported");
        let capped_gap = gaps_with_budget(&hidden_ds, &[0, 1], 2);
        assert!(!capped_gap.complete && capped_gap.errors.is_empty(), "exhausted gap split budget marks incomplete");
        // #4701: the stop is put down to the split limit, so it isn't read as a clean layer.
        assert!(!hidden_res.split_limited, "a check that finished didn't reach the split limit");
        assert!(capped_gap.split_limited, "a check stopped by the layer's split budget says so");
    }

    /// #4701: an edge that meets the per-edge cap of [`MAX_BOW_SPLITS`] halvings leaves the check
    /// incomplete, but it isn't the layer's split limit, so it isn't said to be.
    #[test]
    fn an_edge_at_its_halving_cap_is_not_put_down_to_the_layers_split_limit() {
        // A long edge from the southern hemisphere to past 85.05°: the forced splits at the equator
        // and at 85.05° use up halvings, and the bend below 85.05° needs more than are left,
        // while the whole edge takes far fewer than MAX_LAYER_DENSIFY_SPLITS splits.
        let c = Coord::new;
        let ring = vec![c(0.0, -60.0), c(100.0, 86.0), c(101.0, 86.0), c(1.0, -60.0), c(0.0, -60.0)];
        let mut ds = Dataset::new("long", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let res = gaps(&ds, &[0]);
        assert!(!res.complete, "the edge's halving cap leaves the check incomplete");
        assert!(!res.split_limited, "the halving cap isn't the layer's split limit");
    }

    /// #4701: an edge at its halving cap, met just as the layer's split budget reaches exactly 0,
    /// stops for its own cap: it isn't put down to the layer's split limit.
    #[test]
    fn an_edge_at_its_halving_cap_with_the_budget_just_spent_isnt_the_layers_split_limit() {
        let c = Coord::new;
        let (a, b) = (c(0.0, -60.0), c(100.0, 86.0));
        let (pa, pb) = (to_plane_gc(a), to_plane_gc(b));
        assert!(edge_split(a, b, pa, pb).is_some(), "the edge still needs splitting");
        let mut budget = SplitBudget { left: 0, complete: true, exhausted: false };
        let mut out = Vec::new();
        push_lonlat_edge(&mut out, a, b, pa, pb, MAX_BOW_SPLITS, &mut budget);
        assert!(!budget.complete, "the halving cap leaves the edge incomplete");
        assert!(!budget.exhausted, "the edge stopped at its own cap, not the layer's split limit");
    }

    #[test]
    fn a_point_across_the_antimeridian_is_covered_by_its_polygon() {
        // A polygon kept unwrapped (179.9° to 180.1°) covers a point at 180.05°, which is -179.95° once
        // folded: the point is covered, not reported as outside the polygon.
        let ring =
            vec![Coord::new(179.9, 0.0), Coord::new(180.1, 0.0), Coord::new(180.1, 1.0), Coord::new(179.9, 1.0), Coord::new(179.9, 0.0)];
        let mut ds = Dataset::new("p", GeometryType::Polygon, vec![]);
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), vec![]);
        let mut pts = Dataset::new("pt", GeometryType::Point, vec![]);
        pts.push(Some(Geometry::Point(Coord::new(180.05, 0.5))), vec![]);
        assert!(not_covered(&pts, &[0], &ds).errors.is_empty());
    }

    /// A path too complex to check within the work limit is listed at its start, and the check
    /// says it is incomplete; a run that can be cancelled takes no limit and checks it whole.
    #[test]
    fn a_path_past_the_work_limit_is_listed_and_the_check_is_incomplete() {
        // 10,100 segments running north, each overlapping every other west to east: about 51
        // million pairs, none crossing.
        let path: Vec<Coord> = (0..10_101).map(|i| Coord::new(0.0, i as f64 * 0.001)).collect();
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![path])), vec![]);
        let capped = self_intersections(&ds, &[0]);
        assert_eq!(capped.errors.len(), 1, "listed at its start");
        assert!(capped.errors[0].at.y.abs() < 1e-9, "{:?}", capped.errors[0].at);
        assert!(!capped.complete, "and said to be incomplete");
        let whole = crate::run_under("Topology", &crate::control::Control::stoppable(), || Ok(self_intersections(&ds, &[0]))).unwrap();
        assert!(whole.errors.is_empty() && whole.complete, "{whole:?}");
    }

    #[test]
    fn long_paths_are_checked_not_skipped() {
        // 10,000 segments zigzagging east without crossing...
        let mut path: Vec<Coord> = (0..10_001).map(|i| Coord::new(i as f64 * 0.0001, (i % 2) as f64 * 0.0001)).collect();
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![path.clone()])), vec![]);
        assert!(self_intersections(&ds, &[0]).errors.is_empty());
        // ...then back across the start.
        path.push(Coord::new(0.00015, -0.0001));
        path.push(Coord::new(0.00015, 0.0002));
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![path])), vec![]);
        let e = self_intersections(&ds, &[0]).errors;
        assert_eq!(e.len(), 1);
        assert!((e[0].at.x - 0.00015).abs() < 1e-6);
    }

    #[test]
    fn a_line_curling_onto_itself_does_not_dangle_there() {
        // A "6": the end comes back onto the line's own earlier part.
        let six =
            vec![Coord::new(0.0, 0.003), Coord::new(0.0, 0.0), Coord::new(0.001, 0.0), Coord::new(0.001, 0.001), Coord::new(0.0, 0.001)];
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![six])), vec![]);
        let d = dangles(&ds, &[0], 1.0);
        assert!(d.complete);
        assert_eq!(d.errors.len(), 1, "only the free top end dangles");
        assert!((d.errors[0].at.y - 0.003).abs() < 1e-9);
    }

    #[test]
    fn a_hairpin_ending_at_its_start_does_not_dangle() {
        // Three vertices: out, across and back to within a metre of the start.
        let hairpin = vec![Coord::new(0.0, 0.0), Coord::new(0.001, 0.0), Coord::new(0.000_005, 0.000_001)];
        let mut ds = Dataset::new("l", GeometryType::Polyline, vec![]);
        ds.push(Some(Geometry::Line(vec![hairpin])), vec![]);
        assert!(dangles(&ds, &[0], 1.0).errors.is_empty());
    }

    /// Past 16 polygons the points are looked up through an index of the polygons' boxes: a point
    /// inside one, on an edge two share, on a corner, in a gap between them or beyond them all is
    /// reported as the test against every polygon reports it (#1252).
    #[test]
    fn not_covered_finds_the_same_points_through_its_index() {
        let c = Coord::new;
        let mut by = Dataset::new("by", GeometryType::Polygon, vec![]);
        // 10 × 10 squares of 0.1°, the last column 0.05° wide: a gap from 8.95° to 9°.
        for i in 0..10 {
            for j in 0..10 {
                let (x, y) = (8.0 + f64::from(i) * 0.1, 47.0 + f64::from(j) * 0.1);
                let w = if i == 9 { 0.05 } else { 0.1 };
                by.push(Some(Geometry::Polygon(vec![vec![vec![c(x, y), c(x + w, y), c(x + w, y + 0.1), c(x, y + 0.1), c(x, y)]]])), vec![]);
            }
        }
        let mut pts = Dataset::new("pts", GeometryType::Point, vec![]);
        for p in [c(8.15, 47.25), c(8.2, 47.25), c(8.2, 47.3), c(8.97, 47.5), c(9.5, 47.5), c(8.0, 47.0), c(7.99, 47.5)] {
            pts.push(Some(Geometry::Point(p)), vec![]);
        }
        let rows: Vec<usize> = (0..pts.features.len()).collect();
        let reported: Vec<usize> = not_covered(&pts, &rows, &by).errors.iter().map(|e| e.rows[0]).collect();
        // Inside one: covered. On an edge two share, a corner four share and the outer corner
        // (on a boundary, which the guide says is still reported), in the gap, east of everything
        // and west of everything: reported.
        assert_eq!(reported, [1, 2, 3, 4, 5, 6]);
    }

    #[test]
    fn self_intersections_handles_non_finite_coords_without_panicking() {
        // Non-monotonic x coordinates mixed with consecutive NaN vertices (so segment minx is NaN)
        // trigger driftsort total-order panics under `partial_cmp().unwrap_or(Equal)`.
        let mut path = Vec::new();
        for i in 0..80 {
            let x = ((i * 37) % 80) as f64 * 0.01;
            if i % 5 == 0 {
                path.push(Coord::new(f64::NAN, 0.0));
                path.push(Coord::new(f64::NAN, 0.0));
            } else {
                path.push(Coord::new(x, i as f64 * 0.01));
            }
        }
        let mut clean = Dataset::new("l", GeometryType::Polyline, vec![]);
        clean.push(Some(Geometry::Line(vec![path.clone()])), vec![]);
        let clean_res = self_intersections(&clean, &[0]);
        assert!(clean_res.errors.is_empty());
        assert!(!clean_res.complete, "omitted non-finite segments mark check incomplete");
        assert_eq!(clean_res.skipped, 1);

        // An infinite latitude must be filtered before projection, not clamped to +90 deg into a
        // spurious crossing.
        let mut inf_ds = Dataset::new("inf", GeometryType::Polyline, vec![]);
        inf_ds.push(
            Some(Geometry::Line(vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, f64::INFINITY),
                Coord::new(1.0, 0.0),
                Coord::new(0.0, 1.0),
            ]])),
            vec![],
        );
        let inf_res = self_intersections(&inf_ds, &[0]);
        assert!(inf_res.errors.is_empty(), "infinite vertex must not create a spurious crossing");
        assert!(!inf_res.complete);
        assert_eq!(inf_res.skipped, 1);

        // Add a genuine self-crossing among the finite segments.
        path.push(Coord::new(f64::NAN, f64::NAN));
        path.push(Coord::new(5.0, 0.0));
        path.push(Coord::new(5.1, 0.1));
        path.push(Coord::new(5.1, 0.0));
        path.push(Coord::new(5.0, 0.1));
        let mut crossing = Dataset::new("l", GeometryType::Polyline, vec![]);
        crossing.push(Some(Geometry::Line(vec![path])), vec![]);
        let res = self_intersections(&crossing, &[0]);
        assert_eq!(res.errors.len(), 1);
        assert!((res.errors[0].at.x - 5.05).abs() < 1e-4);
        assert!(!res.complete);
        assert_eq!(res.skipped, 1);
    }
}
