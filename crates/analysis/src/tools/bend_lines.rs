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
    let mut zm_dropped = 0usize;
    crate::control::begin(rows.len());
    let threads = crate::parallel::threads_for(rows.len(), PARALLEL_FEATURES);
    crate::parallel::try_map_runs_on(
        &rows,
        threads,
        || (),
        |_, _, &row| {
            crate::control::check()?;
            bend_geometry(ds.features.geometry(row).as_deref(), arc)
        },
        |&row, (geometry, counts): (Option<Geometry>, Counts)| {
            let Some(f) = ds.features.row(row) else { return Ok(()) };
            total.bent += counts.bent;
            total.dropped += counts.dropped;
            total.flat += counts.flat;
            total.unbent += counts.unbent;
            let shape = match geometry {
                Some(g) => {
                    zm_dropped += usize::from(f.zm().is_some());
                    Some(Shape::flat(g))
                }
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
    r.losses.extend(crate::heights::dropped(TOOL, zm_dropped, "a bent line is made in x and y"));
    Ok(r)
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
        let mut bent = false;
        for line in lines {
            let mut bends = ends(line).is_ok();
            // Which of the two it is matters only when a copy would take more than the arc.
            if bends && (line.len() > arc.vertices || f.zm().is_some()) {
                if pace.stop(arc.vertices) {
                    return Err(crate::control::Cancelled.into());
                }
                bends = curve(line, arc).is_ok_and(|(_, _, mut points)| points.all(|p| p.is_some()));
            }
            bent |= bends;
            need = need.saturating_add(part(if bends { arc.vertices } else { line.len() }));
        }
        need = need.saturating_add(point_bytes(f.values().take(width), width));
        // Only a feature copied whole keeps its heights and measures.
        if !bent {
            let len = lines.iter().map(Vec::len).fold(0, usize::saturating_add);
            need = need.saturating_add(crate::heights::bytes(f.zm().as_deref(), len));
        }
    }
    Ok(need)
}

/// The geometry a feature's line becomes, each part bent between its own ends; `None` when no part
/// is bent, so the feature is kept as it is.
fn bend_geometry(g: Option<&Geometry>, arc: Arc) -> Result<(Option<Geometry>, Counts), String> {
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
    for (line, part) in arcs.into_iter().zip(parts) {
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
    Ok((Some(Geometry::Line(lines)), counts))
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
