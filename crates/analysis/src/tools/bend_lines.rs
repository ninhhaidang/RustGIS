//! Bend Lines: each line becomes an arc from its first vertex to its last, to the left of its
//! direction of travel, so lines there and back stay apart (#2523). The arc is a quadratic Bézier
//! curve in the run's plane: the analysis plane, or a projected system's own.
use super::*;
use crate::control::COORD_PACE_CHUNK;
use crate::convert::{from_plane, plane, run_plane, to_plane};

const TOOL: &str = "Bend Lines";
const MAX_VERTICES: u64 = 1000;

/// How each arc is made.
#[derive(Clone, Copy)]
struct Arc {
    /// Its height as a share of the straight distance between its ends.
    bulge: f64,
    /// Its vertices, the two ends among them.
    vertices: usize,
}

/// What a feature's parts became.
#[derive(Default)]
struct Counts {
    bent: usize,
    /// Bent parts that had more than two vertices.
    dropped: usize,
    /// New arc vertices with no input value.
    zm_missing: usize,
    zm_interpolated: usize,
    zm_refused: usize,
    /// Arc vertices where the input had several values at one place, of which one is kept.
    zm_coincident: usize,
    /// Copied: no length between the ends.
    flat: usize,
    /// Copied: an end missing or infinite, or an arc past a pole or too large to compute.
    unbent: usize,
}

enum Bent {
    Arc(Vec<Coord>),
    Flat,
    Unbent,
}

pub(super) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    let ds = input(inp, p, "input")?;
    if ds.geometry_type != GeometryType::Polyline {
        return Err(format!("{TOOL} needs a line layer"));
    }
    let arc = arc_of(p)?;
    let width = ds.fields.len();
    let rows = rows(inp, p, "input", ds);
    check_memory(ds, &rows, arc)?;
    let mut out = copy_schema(ds, out_name(p, format!("{}_Bent", ds.name)), GeometryType::Polyline);
    (out.crs, out.crs_incomplete, out.zm_dropped) = (ds.crs, ds.crs_incomplete, ds.zm_dropped);
    let mut total = Counts::default();
    crate::control::begin(rows.len());
    let vertices = || rows.iter().map(|&r| ds.features.row(r).map_or(0, |f| f.coord_count())).fold(0, usize::saturating_add);
    let threads = crate::parallel::threads_for_features_scratch(rows.len(), PARALLEL_FEATURES, lookup_bytes(ds, &rows)?, vertices);
    crate::parallel::try_map_runs_on(
        &rows,
        threads,
        || (),
        |_, _, &row| {
            crate::control::check()?;
            let Some(f) = ds.features.row(row) else { return Ok((None, Counts::default())) };
            bend_geometry(f.geometry().as_deref(), f.zm().as_deref(), arc)
        },
        |&row, (geometry, counts)| {
            let Some(f) = ds.features.row(row) else { return Ok(()) };
            total.bent += counts.bent;
            total.dropped += counts.dropped;
            total.flat += counts.flat;
            total.unbent += counts.unbent;
            total.zm_missing += counts.zm_missing;
            total.zm_interpolated += counts.zm_interpolated;
            total.zm_refused += counts.zm_refused;
            total.zm_coincident += counts.zm_coincident;
            let shape = match geometry {
                Some(g) => Some(g),
                // As stored, its heights and measures too.
                None => f.try_shape().map_err(no_memory)?,
            };
            let mut attrs = Vec::new();
            attrs.try_reserve_exact(width).map_err(no_memory)?;
            for v in f.values().take(width) {
                attrs.push(try_clone_value(v).map_err(no_memory)?);
            }
            out.push_next_shape(shape, attrs);
            Ok(())
        },
    )?;

    let mut r = result(out, format!("{TOOL}: {} line(s) bent", total.bent))?;
    if total.flat > 0 {
        r.messages.push(format!("{TOOL}: {} line(s) with no length between their ends copied as they are", total.flat));
    }
    if total.unbent > 0 {
        r.messages.push(format!(
            "{TOOL}: {} line(s) copied as they are: an end is missing or infinite, or the arc would pass a pole or be too large to compute",
            total.unbent
        ));
    }
    if total.dropped > 0 {
        r.losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedBentVertices,
            text: format!(
                "{TOOL}: {} line(s) with more than two vertices bent between their ends; the vertices between were left out",
                total.dropped
            ),
        });
    }
    r.losses.extend(crate::heights::Between { interpolated: total.zm_interpolated, missing: 0 }.loss(TOOL));
    let missing = (total.zm_missing > 0).then(|| format!("{} new arc vertices have no source Z or M value", total.zm_missing));
    let coincident = (total.zm_coincident > 0)
        .then(|| format!("{} point(s) lost a height or measure where coincident source values disagreed", total.zm_coincident));
    let refused = (total.zm_refused > 0).then(|| {
        format!(
            "{} feature(s) could only keep their ends on new arcs in the memory planned. To keep more values, split long lines",
            total.zm_refused
        )
    });
    let reasons = missing.into_iter().chain(coincident).chain(refused).collect::<Vec<_>>();
    if !reasons.is_empty() {
        r.losses.push(rustgis_data::loss::LossMessage {
            code: rustgis_data::loss::LossCode::DroppedZm,
            text: format!("{TOOL}: {}", reasons.join("; ")),
        });
    }
    Ok(r)
}

/// The most scratch a source lookup of `rows` takes: that of the longest part with heights or
/// measures and vertices between its ends. One past the whole limit is refused, so takes no more.
fn lookup_bytes(ds: &Dataset, rows: &[usize]) -> Result<usize, String> {
    let mut longest = 0;
    for &row in rows {
        crate::control::check()?;
        let Some(f) = ds.features.row(row).filter(|f| f.has_zm()) else { continue };
        if let Some(Geometry::Line(parts)) = f.geometry().as_deref() {
            longest = parts.iter().map(Vec::len).filter(|&n| n > 2).fold(longest, usize::max);
        }
    }
    Ok(longest.saturating_mul(crate::source_values::SOURCE_VERTEX_BYTES).min(crate::parallel::scratch_budget()))
}

fn no_memory(e: TryReserveError) -> String {
    format!("{TOOL}: not enough memory for the arcs: {e}")
}

/// The arcs `p` asks for; a parameter left blank is its default.
fn arc_of(p: &Json) -> Result<Arc, String> {
    let blank = |k: &str| match p.get(k) {
        None | Some(Json::Null) => true,
        Some(Json::String(t)) => t.trim().is_empty(),
        Some(_) => false,
    };
    let refused = |what: &str| rustgis_data::error::ErrorCode::InvalidParameter.message(format!("{TOOL}: {what}"));
    let bulge = if blank("bulge") {
        0.2
    } else {
        num(p, "bulge").filter(|b| *b > 0.0 && *b <= 1.0).ok_or_else(|| refused("Bulge must be a number above 0 and at most 1"))?
    };
    let vertices = if blank("vertices") {
        24
    } else {
        p.get("vertices")
            .and_then(whole_u64)
            .filter(|n| (3..=MAX_VERTICES).contains(n))
            .and_then(|n| usize::try_from(n).ok())
            .ok_or_else(|| refused("Vertices must be a whole number from 3 to 1000"))?
    };
    Ok(Arc { bulge, vertices })
}

/// Refuses, before anything is built, an output past the memory it may take.
fn check_memory(ds: &Dataset, rows: &[usize], arc: Arc) -> Result<(), String> {
    let need = output_bytes(ds, rows, arc)?;
    let limit = u64::try_from(max_buffer_bytes()).unwrap_or(u64::MAX);
    let why = if need > limit {
        format!("more than the {} MiB they may use", limit >> 20)
    } else if !web_has_room(need) {
        "more than the browser can give now".to_string()
    } else {
        return Ok(());
    };
    Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
        "{TOOL}: the arcs would need about {} MiB, {why}: use fewer vertices, or select fewer lines",
        need.div_ceil(1 << 20)
    )))
}

/// The memory the output of `rows` takes, as estimated: a part that is bent takes its arc, and a
/// copied one its own vertices. (A short part of a feature without heights or measures is charged
/// an arc unchecked, which is no less than its copy.)
fn output_bytes(ds: &Dataset, rows: &[usize], arc: Arc) -> Result<u64, String> {
    let u = |x: usize| u64::try_from(x).unwrap_or(u64::MAX);
    let width = ds.fields.len();
    // Each part twice: in the output and in its drawing cache.
    let part = |len: usize| {
        u(len).saturating_mul(u(size_of::<Coord>())).saturating_add(u(size_of::<Vec<Coord>>()) + ALLOCATION_OVERHEAD).saturating_mul(2)
    };
    let mut need = 0u64;
    let mut pace = crate::control::Pace::default();
    for &row in rows {
        let Some(f) = ds.features.row(row) else { continue };
        let shape = f.geometry();
        let lines = match shape.as_deref() {
            Some(Geometry::Line(parts)) => parts.as_slice(),
            _ => &[],
        };
        if pace.stop(lines.len().saturating_add(width).saturating_add(1)) {
            return Err(crate::control::Cancelled.into());
        }
        let mut vertices = 0usize;
        for line in lines {
            let mut bends = ends(line).is_ok();
            // Which of the two it is matters only when a copy would take more than the arc.
            if bends && (line.len() > arc.vertices || f.has_zm()) {
                if pace.stop(arc.vertices) {
                    return Err(crate::control::Cancelled.into());
                }
                bends = curve(line, arc).is_ok_and(|(_, _, mut points)| points.all(|p| p.is_some()));
            }
            let n = if bends { arc.vertices } else { line.len() };
            vertices = vertices.saturating_add(n);
            need = need.saturating_add(part(n));
        }
        need = need.saturating_add(point_bytes(f.values().take(width), width));
        need = need.saturating_add(crate::heights::bytes(f.zm().as_deref(), vertices));
    }
    Ok(need)
}

/// The geometry a feature's line becomes, each part bent between its own ends; `None` when no part
/// is bent, so the feature is kept as it is.
fn bend_geometry(g: Option<&Geometry>, zm: Option<&Zm>, arc: Arc) -> Result<(Option<Shape>, Counts), String> {
    let mut counts = Counts::default();
    let Some(Geometry::Line(parts)) = g else { return Ok((None, counts)) };
    let mut arcs = Vec::new();
    arcs.try_reserve_exact(parts.len()).map_err(no_memory)?;
    let mut pace = crate::control::Pace::default();
    for part in parts {
        if pace.stop(arc.vertices) {
            return Err(crate::control::Cancelled.into());
        }
        arcs.push(match bend(part, arc)? {
            Bent::Arc(line) => {
                counts.bent += 1;
                counts.dropped += usize::from(part.len() > 2);
                Some(line)
            }
            Bent::Flat => {
                counts.flat += 1;
                None
            }
            Bent::Unbent => {
                counts.unbent += 1;
                None
            }
        });
    }
    if counts.bent == 0 {
        return Ok((None, counts));
    }
    let mut lines = Vec::new();
    lines.try_reserve_exact(parts.len()).map_err(no_memory)?;
    let mut values = zm.map(crate::heights::Taken::like);
    let mut start = 0usize;
    for (line, part) in arcs.into_iter().zip(parts) {
        let end = start.saturating_add(part.len());
        if let Some(values) = &mut values {
            match (&line, zm) {
                (Some(arc), Some(zm)) if part.len() > 2 && part != arc => {
                    // The original line may cross the arc again or already follow some of it.
                    // Only look inside this part, so copied vertices of other parts keep their
                    // own values even where they touch the bent line.
                    let mut notices = crate::source_values::Notices::default();
                    let picked = notices.restore_line_part(arc, part, zm, start, to_plane, TOOL)?;
                    let (interpolated, missing, coincident) = notices.placed_counts();
                    counts.zm_interpolated += interpolated;
                    counts.zm_missing += missing;
                    counts.zm_coincident += coincident;
                    // An end without a value takes the one another vertex of the line has there.
                    let at_end = |own: usize, made: usize| {
                        let at = |zm: &Zm, v: usize| [zm.z(), zm.m()].map(|l| l.and_then(|l| l.get(v)).copied().unwrap_or(f64::NAN));
                        let mut value = at(zm, own);
                        if let Some(picked) = &picked {
                            for (own, found) in value.iter_mut().zip(at(picked, made)).filter(|(own, _)| own.is_nan()) {
                                *own = found;
                            }
                        }
                        value
                    };
                    values.take_values(at_end(start, 0), TOOL)?;
                    if let Some(picked) = &picked {
                        values.take(Some(picked), 1..arc.len() - 1, false, TOOL)?;
                    } else {
                        counts.zm_refused = 1;
                        for _ in 0..arc.len().saturating_sub(2) {
                            values.take_none(TOOL)?;
                        }
                    }
                    values.take_values(at_end(end - 1, arc.len() - 1), TOOL)?;
                }
                (Some(arc), _) if part != arc => {
                    // The arc between the ends of a single straight segment has no other
                    // source positions.
                    values.take(zm, start..start + 1, false, TOOL)?;
                    let new = arc.len().saturating_sub(2);
                    counts.zm_missing += new;
                    for _ in 0..new {
                        values.take_none(TOOL)?;
                    }
                    values.take(zm, end - 1..end, false, TOOL)?;
                }
                _ => values.take(zm, start..end, false, TOOL)?,
            }
        }
        start = end;
        lines.push(match line {
            Some(line) => line,
            None => {
                let mut copy = Vec::new();
                copy.try_reserve_exact(part.len()).map_err(no_memory)?;
                for chunk in part.chunks(COORD_PACE_CHUNK) {
                    if pace.stop(chunk.len()) {
                        return Err(crate::control::Cancelled.into());
                    }
                    copy.extend_from_slice(chunk);
                }
                copy
            }
        });
    }
    let geometry = Geometry::Line(lines);
    let shape = match values {
        Some(values) => values.shape(geometry, TOOL)?,
        None => Shape::flat(geometry),
    };
    Ok((Some(shape), counts))
}

/// The ends a part's arc runs between: its first and last vertices (one across the antimeridian a
/// turn on, so the arc goes the short way), or why the part is copied instead.
fn ends(part: &[Coord]) -> Result<(Coord, Coord), Bent> {
    let (Some(&a), Some(&end)) = (part.first(), part.last()) else { return Err(Bent::Flat) };
    if part.len() < 2 {
        return Err(Bent::Flat);
    }
    if !a.is_finite() || !end.is_finite() {
        return Err(Bent::Unbent);
    }
    let mut b = end;
    if plane() == crate::convert::Plane::Analysis {
        if a.y.abs() > 90.0 || b.y.abs() > 90.0 {
            return Err(if a == b { Bent::Flat } else { Bent::Unbent });
        }
        if (b.x - a.x).abs() > 180.0 {
            b.x = a.x + rustgis_geom::fold_lon(b.x - a.x);
        }
    }
    if a == b { Err(Bent::Flat) } else { Ok((a, b)) }
}

/// The ends of a part's arc, and the vertices between them in the run's plane: `None` for one past
/// a pole or too large to compute, which leaves the part copied.
fn curve(part: &[Coord], arc: Arc) -> Result<(Coord, Coord, impl Iterator<Item = Option<Coord>>), Bent> {
    let (a, b) = ends(part)?;
    // Left of travel on the ground: a system whose axes are swapped (x north, y east) mirrors its
    // plane.
    let [(xe, xn), (ye, yn)] = run_plane().axes;
    let lift = arc.bulge * (xe * yn - xn * ye).signum();
    let (from, to) = (to_plane(a), to_plane(b));
    let (dx, dy) = (to.x - from.x, to.y - from.y);
    // Where the analysis plane puts the poles.
    let pole = if plane() == crate::convert::Plane::Analysis { to_plane(Coord::new(0.0, 90.0)).y } else { f64::INFINITY };
    let last = arc.vertices.saturating_sub(1);
    let points = (1..last).map(move |k| {
        let t = k as f64 / last as f64;
        let h = 4.0 * t * (1.0 - t) * lift;
        let p = Coord::new(from.x + t * dx - h * dy, from.y + t * dy + h * dx);
        (p.is_finite() && p.y.abs() <= pole).then_some(p)
    });
    Ok((a, b, points))
}

/// The arc from a part's first vertex to its last, which are its ends as they are.
fn bend(part: &[Coord], arc: Arc) -> Result<Bent, String> {
    let (a, b, points) = match curve(part, arc) {
        Ok(curve) => curve,
        Err(copied) => return Ok(copied),
    };
    let mut line = Vec::new();
    line.try_reserve_exact(arc.vertices).map_err(no_memory)?;
    line.push(a);
    for p in points {
        let Some(p) = p else { return Ok(Bent::Unbent) };
        line.push(from_plane(p));
    }
    line.push(b);
    Ok(Bent::Arc(line))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::convert::{Plane, RunPlane, install};
    use rustgis_data::Zm;

    #[test]
    fn a_bent_line_keeps_its_own_coincident_endpoint_values() {
        let c = Coord::new;
        let line = Geometry::Line(vec![vec![c(0.0, 0.0), c(0.0, 0.0), c(1.0, 0.0), c(1.0, 0.0)]]);
        let zm = Zm::new(Some(vec![1.0, 2.0, 3.0, 4.0]), Some(vec![11.0, 22.0, 33.0, 44.0])).unwrap();
        let (out, _) = bend_geometry(Some(&line), Some(&zm), Arc { bulge: 0.2, vertices: 3 }).unwrap();
        let values = Zm::new(Some(vec![1.0, f64::NAN, 4.0]), Some(vec![11.0, f64::NAN, 44.0])).unwrap();
        assert_eq!(out.unwrap().zm(), Some(&values));
    }

    /// Two values at one place kept once: the other is counted, and equal ones aren't.
    #[test]
    fn a_bent_line_counts_a_value_lost_at_a_repeated_vertex() {
        let c = Coord::new;
        let _plane = install(RunPlane { plane: Plane::Own, unit_m: 1.0, axes: [(1.0, 0.0), (0.0, 1.0)] });
        let arc = Arc { bulge: 0.2, vertices: 3 };
        let made = bend(&[c(0.0, 0.0), c(1.0, 0.0)], arc).unwrap();
        let Bent::Arc(made) = made else { panic!("no arc") };
        let line = Geometry::Line(vec![vec![made[0], made[1], made[1], c(0.7, 0.0), made[2]]]);
        for (second, lost) in [(3.0, 1), (2.0, 0)] {
            let zm = Zm::new(Some(vec![1.0, 2.0, second, 5.0, 4.0]), None).unwrap();
            let (out, counts) = bend_geometry(Some(&line), Some(&zm), arc).unwrap();
            assert_eq!(out.unwrap().zm().unwrap().z(), Some([1.0, 2.0, 4.0].as_slice()));
            assert_eq!((counts.zm_coincident, counts.zm_missing), (lost, 0));
        }
    }

    /// An end given twice, once without a value, keeps the one it has (#6369).
    #[test]
    fn a_bent_line_takes_the_value_beside_an_empty_end() {
        let c = Coord::new;
        let _plane = install(RunPlane { plane: Plane::Own, unit_m: 1.0, axes: [(1.0, 0.0), (0.0, 1.0)] });
        let (a, b, nan) = (c(0.0, 0.0), c(1.0, 0.0), f64::NAN);
        let line = Geometry::Line(vec![vec![a, a, b, b]]);
        for (z, ends) in [
            ([nan, 7.0, 8.0, nan], [7.0, 8.0]),
            ([7.0, nan, nan, 8.0], [7.0, 8.0]),
            ([1.0, 7.0, 8.0, 2.0], [1.0, 2.0]),
            ([nan, nan, 8.0, 8.0], [nan, 8.0]),
        ] {
            let zm = Zm::new(Some(z.to_vec()), Some(vec![5.0; 4])).unwrap();
            let (out, _) = bend_geometry(Some(&line), Some(&zm), Arc { bulge: 0.2, vertices: 3 }).unwrap();
            let values = Zm::new(Some(vec![ends[0], nan, ends[1]]), Some(vec![5.0, nan, 5.0])).unwrap();
            assert_eq!(out.unwrap().zm(), Some(&values), "{z:?}");
        }
    }

    /// Fewer threads run when the lookups of a few very long lines wouldn't fit side by side.
    #[test]
    fn lookup_scratch_follows_the_longest_valued_part() {
        let line = |n: u32| Geometry::Line(vec![(0..n).map(|i| Coord::new(f64::from(i) * 1e-3, 0.0)).collect()]);
        let mut ds = Dataset::new("input", GeometryType::Polyline, vec![]);
        ds.push_next(Some(line(50)), vec![]);
        for n in [2, 10] {
            let zm = Zm::new(Some(vec![1.0; n as usize]), None).unwrap();
            ds.push_next_shape(Some(Shape::with_zm(line(n), zm).unwrap()), vec![]);
        }
        let per_vertex = crate::source_values::SOURCE_VERTEX_BYTES;
        assert_eq!(lookup_bytes(&ds, &[0, 1]).unwrap(), 0);
        assert_eq!(lookup_bytes(&ds, &[0, 1, 2]).unwrap(), 10 * per_vertex);
    }

    #[test]
    fn a_bent_line_keeps_its_ends_when_the_source_lookup_does_not_fit() {
        let geometry = Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(0.5, 0.1), Coord::new(1.0, 0.0)]]);
        let zm = Zm::new(Some(vec![1.0, 2.0, 3.0]), Some(vec![5.0, 6.0, 7.0])).unwrap();
        let arc = Arc { bulge: 0.2, vertices: 12 };
        let (flat, _) = bend_geometry(Some(&geometry), None, arc).unwrap();
        let (valued, counts) = rustgis_data::threads::within_share(1, 600, || bend_geometry(Some(&geometry), Some(&zm), arc).unwrap());
        let (flat, valued) = (flat.unwrap(), valued.unwrap());
        assert_eq!(flat.geometry(), valued.geometry());
        let kept = valued.zm().unwrap();
        for (values, ends) in [(kept.z().unwrap(), [1.0, 3.0]), (kept.m().unwrap(), [5.0, 7.0])] {
            assert_eq!([values[0], values[11]], ends);
            assert!(values[1..11].iter().all(|v| v.is_nan()));
        }
        assert_eq!(counts.zm_refused, 1);
    }

    #[test]
    fn a_bent_part_is_charged_the_arc_it_becomes_and_a_copied_one_its_vertices() {
        let need = |line: &[Coord]| {
            let mut ds = Dataset::new("input", GeometryType::Polyline, vec![]);
            ds.push_next(Some(Geometry::Line(vec![line.to_vec()])), vec![]);
            output_bytes(&ds, &[0], Arc { bulge: 0.2, vertices: 24 }).unwrap()
        };
        let mut detailed: Vec<Coord> = (0..10_000).map(|i| Coord::new(f64::from(i) * 1e-4, f64::from(i % 2) * 1e-4)).collect();
        let ends = [detailed[0], detailed[9_999]];
        assert_eq!(need(&detailed), need(&ends));
        // Closed, so copied: every vertex of it is in the output.
        detailed.push(detailed[0]);
        assert!(need(&detailed) > 10_000 * 2 * 16, "{}", need(&detailed));
    }

    #[test]
    fn a_long_part_past_a_pole_is_charged_the_copy_it_becomes() {
        // Its ends would do, but its arc at this bulge passes the pole.
        let line: Vec<Coord> = (0..10_000).map(|i| Coord::new(-90.0 + 180.0 * f64::from(i) / 9999.0, 89.0)).collect();
        let arc = Arc { bulge: 1.0, vertices: 24 };
        assert!(matches!(bend(&line, arc), Ok(Bent::Unbent)));
        let need = |heights: Option<Vec<f64>>| {
            let geometry = Geometry::Line(vec![line.clone()]);
            let shape = match heights {
                Some(z) => Shape::with_zm(geometry, Zm::new(Some(z), None).unwrap()).unwrap(),
                None => Shape::flat(geometry),
            };
            let mut ds = Dataset::new("input", GeometryType::Polyline, vec![]);
            ds.push_next_shape(Some(shape), vec![]);
            output_bytes(&ds, &[0], arc).unwrap()
        };
        let flat = need(None);
        assert!(flat > 10_000 * 2 * 16, "{flat}");
        let high = need(Some(vec![1.0; 10_000]));
        assert!(high >= flat + 10_000 * 8, "{high} {flat}");
    }

    #[test]
    fn a_plane_with_swapped_axes_still_bends_left_on_the_ground() {
        // x north, y east.
        let _plane = install(RunPlane { plane: Plane::Own, unit_m: 1.0, axes: [(0.0, 1.0), (1.0, 0.0)] });
        // Heading east (up y): left is north (up x).
        let Ok(Bent::Arc(line)) = bend(&[Coord::new(0.0, 0.0), Coord::new(0.0, 10.0)], Arc { bulge: 0.5, vertices: 3 }) else {
            panic!("expected an arc")
        };
        assert_eq!(line, [Coord::new(0.0, 0.0), Coord::new(5.0, 5.0), Coord::new(0.0, 10.0)]);
    }
}
