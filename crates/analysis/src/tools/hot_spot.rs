//! Hot Spot Analysis (Getis-Ord Gi*) of a value on a point layer.
use super::*;
use crate::knn::{Candidate, KnnIndex};
use rustgis_data::ValueRef;
use rustgis_data::loss::{LossCode, LossMessage};

const TOOL: &str = "Hot Spot Analysis";
/// Neighbors when the parameter isn't given.
const DEFAULT_NEIGHBORS: usize = 8;
/// The points one work item takes: Cancel is looked at between items and inside them.
const CHUNK: usize = 64;
/// Bytes a point's row holds at the run's peak besides the index: its copy, its place in the
/// layer, its statistic and p-value, and the sorting of the p-values.
const ROW_BYTES: usize = 96;
/// The most index lookups and neighbor values a run takes on one thread without being stoppable.
const MAX_WORK: usize = crate::rasterops::MAX_IDW_WORK;
/// The widest span of longitudes, in degrees, whose neighbors are found without wrapping around
/// the antimeridian.
const MAX_SPAN: f64 = 180.0;
/// The largest coordinate, in a projected plane's unit, whose squared differences (and their sums)
/// stay finite: past it distinct distances overflow to the same infinity and tie.
const MAX_COORD: f64 = 1e150;
/// Metres in a degree of latitude, as the mean sphere takes it (the geometry crate's degree): a band
/// on a longitude/latitude layer is measured flat, in degrees, from this. The ellipsoid's degree
/// is up to 0.6% longer or shorter, which the run's message says.
const METRES_PER_DEGREE: f64 = 111_195.08;
/// The neighborhood choice of a band: every point within a distance. The other, the nearest
/// points, is what any other value (or none) means, as the tool's `neighborhood` choices list only the two.
const BAND: &str = "Distance band";

/// Whom each point is compared with.
enum Around {
    /// Its `k` nearest other points.
    Nearest(usize),
    /// Every other point within `metres` on the ground; `shown` is the distance as it was asked for.
    Band { metres: f64, shown: String },
}

/// Getis-Ord Gi* (Ord and Getis, 1995) with binary weights, the point itself included: for each
/// point, its value and those of its `neighbors` nearest other points are summed and compared with
/// what that many values would sum to by chance, as a z-score. The output is a copy of the layer
/// with `gi_z`, `gi_p` (the two-sided p-value of the normal distribution), `gi_bin` (-3 to 3: the
/// z-score's sign times 3, 2 or 1 for a p-value up to 0.01, 0.05 or 0.10, else 0; the p-value is
/// Benjamini-Hochberg adjusted over the points analyzed when `fdr` is on) and `gi_neighbors`.
///
/// Neighbors are the nearest points by a flat distance: in a projected layer's own plane as it is,
/// in longitude/latitude with east-west differences scaled by the cosine of the point's latitude,
/// an approximation said in the result. Of equally near points the one first in the layer is
/// taken, so a point with many coincident points has exactly `neighbors` distinct others, and the
/// result is the same on any number of threads.
///
/// With the Distance band neighborhood, a point is compared instead with every other point within
/// the distance, one exactly that far included, so `gi_neighbors` differs from point to point and
/// the statistic's weight is that count and the point. A point with no other point in its band, or
/// with every point in it (its statistic is 0/0), gets no score and is said; a band whose lookups
/// add up to more than the work cap stops the run. Nothing is kept per lookup, so memory doesn't
/// grow with the points a band reaches.
///
/// Known limits: on a longitude/latitude layer, points spanning more than 180 degrees of longitude
/// are refused rather than ranked across the antimeridian (wrapping around is not done yet), and
/// points degrees can't hold (metres, say) are refused. Metres that fall within what degrees hold
/// can't be told from degrees, as in IDW Interpolation.
///
/// Rows with no usable value or no single point are kept with empty results and said once, as a
/// loss. The work looks at Cancel between and within items of 64 points; the index is built in
/// one step per node, as the other interpolation tools do.
pub(super) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    run_on(inp, p, None)
}

/// [`run`] on `threads` threads (none: as many as pay off).
pub(super) fn run_on(inp: &dyn Inputs, p: &Json, threads: Option<usize>) -> Result<ToolResult, String> {
    run_on_with_budget(inp, p, threads, crate::parallel::scratch_budget())
}

/// [`run_on`] within `budget` bytes of scratch memory.
fn run_on_with_budget(inp: &dyn Inputs, p: &Json, threads: Option<usize>, budget: usize) -> Result<ToolResult, String> {
    let ds = input(inp, p, "input")?;
    if ds.geometry_type != GeometryType::Point {
        return Err(format!(
            "{TOOL} (Getis-Ord Gi*) needs a point layer, and '{}' is a {} layer",
            ds.name,
            ds.geometry_type.label().to_lowercase()
        ));
    }
    let field = s(p, "field").trim();
    if field.is_empty() {
        return Err(rustgis_data::error::ErrorCode::MissingParameter.message(format!("{TOOL}: choose the value field")));
    }
    let fi = find_field_case_insensitive(ds, field)?;
    let around = around(p)?;
    // The nearest points taken for each point; none for a band, whose points a query finds.
    let k = match around {
        Around::Nearest(k) => k,
        Around::Band { .. } => 0,
    };
    let fdr = p.get("fdr").and_then(Json::as_bool).unwrap_or(true);
    let own = crate::convert::plane() == crate::convert::Plane::Own;

    let mut picked = rows(inp, p, "input", ds);
    picked.sort_unstable();
    picked.dedup();
    let fixed = picked.len().saturating_mul(ROW_BYTES).saturating_add(crate::knn::index_bytes(picked.len()));
    let too_big = |bytes: usize| {
        rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
            "not enough memory for {TOOL} of {} points (needs about {} MiB, more than this computer's {} MiB scratch budget); select fewer points or filter them first",
            picked.len(),
            bytes.div_ceil(1 << 20),
            budget / (1 << 20),
        ))
    };
    if fixed > budget {
        return Err(too_big(fixed));
    }
    // The output holds a copy of every selected row's attributes, which a wide layer makes the
    // largest part of the run, so a layer too wide for the budget is refused before any work.
    let fixed = fixed.saturating_add(output_bytes(ds, &picked)?);
    if fixed > budget {
        return Err(too_big(fixed));
    }

    // The points analyzed, in layer order, and the rows left out by kind.
    let mut left = Left::default();
    let mut points: Vec<(Coord, f64)> = Vec::new();
    points.try_reserve_exact(picked.len()).map_err(|_| format!("not enough memory for {TOOL} of {} points", picked.len()))?;
    let mut row_of: Vec<usize> = Vec::new();
    row_of.try_reserve_exact(picked.len()).map_err(|_| format!("not enough memory for {TOOL} of {} points", picked.len()))?;
    crate::control::begin(picked.len());
    for (n, &row) in picked.iter().enumerate() {
        if n % LOOK_EVERY == 0 {
            crate::control::check()?;
        }
        match single_point(ds.features.geometry(row).as_deref()) {
            Err(kind) => left.add(kind),
            Ok(c) => match ds.value(row, fi).as_f64().filter(|v| v.is_finite()) {
                Some(v) => {
                    points.push((c, v));
                    row_of.push(row);
                }
                None => left.no_value += 1,
            },
        }
    }
    crate::control::advance(picked.len());

    let n = points.len();
    let banded = matches!(around, Around::Band { .. });
    // A band needs a point, another and a third to compare them with; the nearest points, their own.
    let needed = if banded { 3 } else { k.saturating_add(2) };
    if n < needed {
        let with = if banded { "a distance band".to_string() } else { format!("{k} neighbor(s)") };
        return Err(format!(
            "{TOOL} with {with} needs at least {needed} points with a value, and '{}' has {n}{}",
            ds.name,
            left.summary().map_or(String::new(), |why| format!(" ({why})"))
        ));
    }
    // Each thread holds one chunk of `Cell` results, plus the candidate buffer in nearest mode.
    let chunk_bytes = CHUNK.saturating_mul(std::mem::size_of::<Cell>());
    let per_thread =
        if banded { chunk_bytes } else { k.saturating_add(1).saturating_mul(std::mem::size_of::<Candidate>()).saturating_add(chunk_bytes) };
    // Per-point `Cell` results are held twice at the peak: in each chunk's vector, then joined.
    let fixed = fixed.saturating_add(n.saturating_mul(2 * std::mem::size_of::<Cell>()));
    if fixed.saturating_add(per_thread) > budget {
        return Err(too_big(fixed.saturating_add(per_thread)));
    }
    if !own {
        // Coordinates degrees can't hold are in other units, such as metres held as longitude/latitude
        // (a layer with no system): their cosine of latitude would rank neighbors by nonsense (#4136).
        let mut past = 0usize;
        for (i, (c, _)) in points.iter().enumerate() {
            if i % LOOK_EVERY == 0 {
                crate::control::check()?;
            }
            past += usize::from(beyond_degrees(&Extent::new(c.x, c.y, c.x, c.y)));
        }
        if past > 0 {
            return Err(format!(
                "{TOOL}: {past} of {n} point(s) of '{}' are past what degrees hold ({POINT_DEGREES_HOLD}): if the layer's coordinates are in metres or feet, give it the system they are in with Define Projection; if only some points are wrong, fix those",
                ds.name
            ));
        }
        let (low, high) = points.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (c, _)| (lo.min(c.x), hi.max(c.x)));
        if high - low > MAX_SPAN {
            return Err(format!(
                "{TOOL}: the points span more than {MAX_SPAN} degrees of longitude, and neighbors are not found across the antimeridian yet; select or clip the points to one side of it, or use a layer in a local projected system, such as a UTM zone or a national grid (not Web Mercator or another world projection)"
            ));
        }
    } else if points.iter().any(|(c, _)| c.x.abs() > MAX_COORD || c.y.abs() > MAX_COORD) {
        return Err(format!(
            "{TOOL}: a coordinate is past {MAX_COORD:e}, too large to rank neighbors by distance; check the layer's coordinate system"
        ));
    }
    // Values are taken from the first one: the statistic doesn't depend on where they start, and sums
    // of values large against their spread would lose different low bits in each point's order.
    let origin = points.first().map_or(0.0, |&(_, v)| v);
    for (_, v) in &mut points {
        *v -= origin;
    }
    let stats = Stats::of(&points, origin)?;

    // What a point's lookup costs: for a band, the work of the default neighbors, as how many points
    // it reaches isn't known before it is run (it is counted as the points are, below).
    let asked = if banded { DEFAULT_NEIGHBORS } else { k };
    let work_per_point = crate::knn::query_work(n, asked + 1).saturating_add(asked);
    let work = n.saturating_mul(work_per_point);
    let remaining = budget.saturating_sub(fixed);
    let threads = threads.unwrap_or_else(|| {
        // A band's work isn't known before it runs; its most is every point from each, so a layer
        // too small for threads to pay is on one, and a larger one is not held to the default's.
        let t = crate::parallel::threads_for_rows(n, if banded { n.saturating_mul(n) } else { work }, per_thread);
        remaining.saturating_sub(per_thread).checked_div(per_thread).map_or(t, |extra| t.min(1 + extra))
    });
    let cap = crate::parallel::work_cap(MAX_WORK, threads);
    if !banded && work > cap {
        return Err(format!(
            "{TOOL} of {n} points with {k} neighbors is too much work, more than the {cap} lookups this computer takes on {threads} thread(s); use fewer neighbors or select fewer points{}",
            crate::parallel::UNCAPPED_HINT
        ));
    }
    // A band's squared radius, in the units of the points (and what the lookups of every point have
    // visited so far, which is refused past the cap: a wide band reaches about n points from each).
    let r2 = match &around {
        Around::Band { metres, .. } => Some(band_r2(*metres, own)?),
        Around::Nearest(_) => None,
    };
    let spent = std::sync::atomic::AtomicUsize::new(0);

    let index = KnnIndex::build_with_budget(&points, budget)?;
    let chunks: Vec<(usize, usize)> = (0..n).step_by(CHUNK).map(|from| (from, (from + CHUNK).min(n))).collect();
    crate::control::begin(n);
    let parts = crate::parallel::try_map_chunks_on(
        &chunks,
        threads,
        || (Vec::<Candidate>::with_capacity(k + 1), crate::control::Pace::default()),
        |(near, pace): &mut (Vec<Candidate>, crate::control::Pace), _, &(from, to)| {
            let mut zs = Vec::with_capacity(to - from);
            for i in from..to {
                if pace.stop(if banded { 1 } else { work_per_point }) {
                    return Err(crate::control::CANCELLED.to_string());
                }
                let &(at, value) = points.get(i).ok_or_else(|| missing_neighbors(k))?;
                // East-west differences shrink with latitude in degrees; a projected plane's don't.
                let kx = if own { 1.0 } else { at.y.to_radians().cos() };
                if let Some(r2) = r2 {
                    // The point itself is in its own band (it is no distance from itself), and the
                    // points on its place are others. Its value and theirs are summed as the tree
                    // gives them, in an order that is the same on any number of threads.
                    let (mut sum, mut within, mut found_itself) = (0.0, 0usize, false);
                    let visited = index
                        .within(at, kx, r2, &mut |j| {
                            found_itself |= j == i;
                            if let Some(&(_, v)) = points.get(j) {
                                sum += v;
                                within += 1;
                            }
                        })
                        .ok_or_else(|| format!("{TOOL} could not search its points; filter or clip them and run it again"))?;
                    if !found_itself {
                        return Err(format!("{TOOL} could not find a point in its own band; check the layer's coordinates"));
                    }
                    if spent.fetch_add(visited, std::sync::atomic::Ordering::Relaxed).saturating_add(visited) > cap {
                        return Err(format!(
                            "{TOOL} of {n} points with this distance band is too much work, more than the {cap} lookups this computer takes on {threads} thread(s); use a smaller distance or select fewer points{}",
                            crate::parallel::UNCAPPED_HINT
                        ));
                    }
                    if pace.stop(visited) {
                        return Err(crate::control::CANCELLED.to_string());
                    }
                    // Alone, a point has no one to be compared with; with every point in its band it
                    // is compared with all there are, and the statistic is 0/0. Neither has a score.
                    let z = if within <= 1 || within >= n { None } else { Some(stats.z(sum, within)?) };
                    zs.push(Cell { z, neighbors: within.saturating_sub(1) });
                    crate::control::advance(1);
                    continue;
                }
                index.nearest(at, kx, k + 1, near);
                // The point itself is found by its place in the layer, never by its distance: points
                // on the same place are others. Past the first k + 1 (a crowd of coincident points
                // before it in the layer) it is absent, and the farthest candidate goes instead.
                match near.iter().position(|c| c.index == i) {
                    Some(own_at) => {
                        near.remove(own_at);
                    }
                    None => {
                        near.pop();
                    }
                }
                if near.len() != k {
                    return Err(missing_neighbors(k));
                }
                let mut sum = value;
                for c in near.iter() {
                    sum += points.get(c.index).ok_or_else(|| missing_neighbors(k))?.1;
                }
                zs.push(Cell { z: Some(stats.z(sum, k + 1)?), neighbors: k });
                crate::control::advance(1);
            }
            Ok::<_, String>(zs)
        },
    )?;
    let cells: Vec<Cell> = parts.into_iter().flatten().collect();
    crate::control::check()?;
    // Points a band gave no score are said as rows left with empty results (see `Left`).
    left.alone += cells.iter().filter(|c| c.z.is_none() && c.neighbors == 0).count();
    left.whole += cells.iter().filter(|c| c.z.is_none() && c.neighbors > 0).count();
    // The p-values, and their adjustment, are of the points that have a score: the tests made.
    let p_values: Vec<f64> = cells.iter().filter_map(|c| c.z).map(|z| crate::trend::erfc(z.abs() / std::f64::consts::SQRT_2)).collect();
    let tested = p_values.len();
    if tested == 0 {
        // An unusable result is an error, not a layer of empty rows.
        return Err(format!(
            "{TOOL}: no point has a score: {} with no other point in the band and {} with every point in it; use a distance that reaches some points but not all",
            left.alone, left.whole
        ));
    }
    let binned = if fdr { adjust_bh(&p_values) } else { p_values.clone() };

    let mut out = copy_schema(ds, out_name(p, format!("{}_HotSpots", ds.name)), ds.geometry_type);
    out.crs = ds.crs;
    out.crs_incomplete = ds.crs_incomplete;
    out.zm_dropped = ds.zm_dropped;
    for (name, ty) in
        [("gi_z", FieldType::Double), ("gi_p", FieldType::Double), ("gi_bin", FieldType::Integer), ("gi_neighbors", FieldType::Integer)]
    {
        let name = unique_field(&out, name);
        out.fields.push(Field::new(name, ty));
    }
    let (mut hot, mut cold, mut scored) = (0usize, 0usize, 0usize);
    let mut analyzed = row_of.iter().enumerate().peekable();
    for (done, &row) in picked.iter().enumerate() {
        if done % LOOK_EVERY == 0 {
            crate::control::check()?;
        }
        let Some(f) = ds.features.row(row) else { continue };
        let mut attrs: Vec<Value> = (0..ds.fields.len()).map(|i| f.value(i).to_value()).collect();
        match analyzed.next_if(|&(_, &r)| r == row) {
            Some((j, _)) => {
                let cell = cells.get(j);
                let neighbors = cell.map_or(0, |c| c.neighbors);
                let neighbors = Value::Int(i64::try_from(neighbors).unwrap_or(i64::MAX));
                match cell.and_then(|c| c.z) {
                    Some(zj) => {
                        let (pj, qj) = (p_values.get(scored).copied(), binned.get(scored).copied());
                        scored += 1;
                        let bin = qj.map_or(0, |qj| bin_of(zj, qj));
                        hot += usize::from(bin > 0);
                        cold += usize::from(bin < 0);
                        attrs.extend([Value::Float(zj), pj.map_or(Value::Null, Value::Float), Value::Int(i64::from(bin)), neighbors]);
                    }
                    // A point a band gave no score keeps how many points were in it.
                    None => attrs.extend([Value::Null, Value::Null, Value::Null, neighbors]),
                }
            }
            None => attrs.extend([Value::Null, Value::Null, Value::Null, Value::Null]),
        }
        crate::heights::push_copy(&mut out, f, attrs, TOOL)?;
    }

    let mut messages = vec![match &around {
        Around::Nearest(_) => format!("{TOOL}: {n} points, {k} neighbors; {hot} hot (bin > 0), {cold} cold (bin < 0)"),
        Around::Band { shown, .. } => {
            let counts = cells.iter().map(|c| c.neighbors);
            let (low, high) = counts.clone().fold((usize::MAX, 0), |(lo, hi), c| (lo.min(c), hi.max(c)));
            let mean = counts.sum::<usize>() as f64 / cells.len().max(1) as f64;
            format!(
                "{TOOL}: {n} points, a distance band of {shown}; {low} to {high} neighbors a point ({mean:.1} on average); {hot} hot (bin > 0), {cold} cold (bin < 0)"
            )
        }
    }];
    messages.push(if fdr {
        format!("Bins use Benjamini-Hochberg adjusted p-values over the {tested} points scored; gi_p is the unadjusted p-value")
    } else {
        "Bins use the unadjusted p-values".to_string()
    });
    if !own {
        let how = if banded {
            "A point is in a band by an approximate flat distance on longitude/latitude, with east-west differences scaled by the cosine of the latitude and a degree of latitude taken as 111.195 km, so points near the edge of a band can fall on either side of it"
        } else {
            "Neighbors are ranked by an approximate flat distance on longitude/latitude, with east-west differences scaled by the cosine of the latitude"
        };
        messages.push(how.to_string());
    }
    let distance_given = p.get("distance").is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty()));
    if !banded && distance_given {
        messages.push("Distance is used only with the Distance band neighborhood, so it was not used".to_string());
    }
    let losses = left
        .summary()
        .map(|why| LossMessage {
            code: LossCode::DroppedCalculationResult,
            text: format!("{TOOL}: {} of {} row(s) kept with empty results: {why}", left.total(), picked.len()),
        })
        .into_iter()
        .collect();
    Ok(ToolResult { findings: None, losses, output: Output::Layer(out), messages })
}

/// The Neighborhood parameter and what it reads: the Neighbors of the nearest points (the default),
/// or the Distance and its Units of a band. A parameter of the other choice isn't read.
fn around(p: &Json) -> Result<Around, String> {
    if s(p, "neighborhood") != BAND {
        return Ok(Around::Nearest(neighbors(p)?));
    }
    let given = p.get("distance").filter(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty()));
    let Some(given) = given else {
        return Err(rustgis_data::error::ErrorCode::MissingParameter.message(format!("{TOOL}: choose the distance of the band")));
    };
    let distance = num(p, "distance")
        .filter(|&d| d > 0.0)
        .ok_or_else(|| rustgis_data::error::ErrorCode::InvalidParameter.message("Distance must be a number above 0"))?;
    let units = s(p, "units");
    let metres = to_metres(distance, units)?;
    if !metres.is_finite() {
        return Err(rustgis_data::error::ErrorCode::InvalidParameter.message("Distance is too large"));
    }
    let shown = given.as_str().map_or_else(|| given.to_string(), |t| t.trim().to_string());
    let unit = if units.is_empty() { "Kilometers" } else { units };
    // One is said in the singular: a kilometer, a mile, a foot.
    let word = match (unit, distance == 1.0) {
        ("Feet", true) => "foot".to_string(),
        (u, true) => u.trim_end_matches('s').to_lowercase(),
        (u, false) => u.to_lowercase(),
    };
    Ok(Around::Band { metres, shown: format!("{shown} {word}") })
}

/// The radius of a band of `metres` in the units its layer's points are in: a projected layer's own
/// unit (feet, say), flat as its tools measure; degrees of latitude on longitude/latitude, which the
/// query scales east-west by the cosine of the latitude. Its square, which the query compares
/// squared distances with (infinite for a band no layer could outgrow); a band too small to be
/// told from none, or too large to hold, is an error.
fn band_r2(metres: f64, own: bool) -> Result<f64, String> {
    let radius = if own {
        crate::convert::own_length(metres)
            .ok_or_else(|| rustgis_data::error::ErrorCode::InvalidParameter.message("Distance has no length in this layer's units"))?
    } else {
        metres / METRES_PER_DEGREE
    };
    // The band's edge is in, but converting from metres rounds: seven feet come back as
    // 6.999999999999999, and the points exactly that far would fall out. A few units of the last
    // place of room keep them in, and take in none a real distance apart.
    let r2 = radius * radius * (1.0 + 8.0 * f64::EPSILON);
    if !radius.is_finite() || radius <= 0.0 || r2 == 0.0 {
        return Err(rustgis_data::error::ErrorCode::InvalidParameter
            .message("Distance is too small or too large for this layer's units; give the band in units that suit the layer"));
    }
    Ok(r2)
}

/// The Neighbors parameter: a whole number of at least 1, [`DEFAULT_NEIGHBORS`] when not given.
fn neighbors(p: &Json) -> Result<usize, String> {
    let given = p.get("neighbors").filter(|v| !v.is_null() && v.as_str().is_none_or(|t| !t.trim().is_empty()));
    let Some(v) = given else { return Ok(DEFAULT_NEIGHBORS) };
    whole_u64(v)
        .filter(|&k| k >= 1)
        .and_then(|k| usize::try_from(k).ok())
        .ok_or_else(|| rustgis_data::error::ErrorCode::InvalidParameter.message("Neighbors must be a whole number of at least 1"))
}

fn missing_neighbors(k: usize) -> String {
    format!("{TOOL} could not find {k} other points for a point; try fewer neighbors")
}

/// Why a row isn't analyzed.
#[derive(Clone, Copy)]
enum Skip {
    NoGeometry,
    NoPlace,
    NotSingle,
}

/// The place of a row's point, or why it has none to analyze: a multipoint of one point is that
/// point; an empty or many-part geometry is no single point.
fn single_point(g: Option<&Geometry>) -> Result<Coord, Skip> {
    let c = match g {
        None => return Err(Skip::NoGeometry),
        Some(Geometry::Point(c)) => *c,
        Some(Geometry::MultiPoint(parts)) => match parts.as_slice() {
            [c] => *c,
            _ => return Err(Skip::NotSingle),
        },
        Some(_) => return Err(Skip::NotSingle),
    };
    if c.is_finite() { Ok(c) } else { Err(Skip::NoPlace) }
}

/// A point's result: its score (none when a band gave it no one to compare with, or everyone) and
/// how many other points it was compared with.
struct Cell {
    z: Option<f64>,
    neighbors: usize,
}

/// What the output holds for the `picked` rows besides the results: each row's slots, its geometry
/// with its heights and measures, and the text of its attributes, copied from the input. An
/// estimate that counts every value as held on its own, as the output builds them, so a layer
/// stored as columns is not undercounted. Looks at Cancel as it goes.
fn output_bytes(ds: &Dataset, picked: &[usize]) -> Result<usize, String> {
    // The row's index, its geometry slot and a value for each field and the four results.
    let slots = std::mem::size_of::<u64>()
        .saturating_add(std::mem::size_of::<Option<Geometry>>())
        .saturating_add(ds.fields.len().saturating_add(4).saturating_mul(std::mem::size_of::<Value>()));
    let mut total = picked.len().saturating_mul(slots);
    for (n, &row) in picked.iter().enumerate() {
        if n % LOOK_EVERY == 0 {
            crate::control::check()?;
        }
        let Some(f) = ds.features.row(row) else { continue };
        if let Some(g) = f.geometry() {
            total = total.saturating_add(rustgis_data::source::chunk_memory::geometry_bytes(&g));
            let heights = crate::heights::bytes(f.zm().as_deref(), g.coord_count());
            total = total.saturating_add(usize::try_from(heights).unwrap_or(usize::MAX));
        }
        for i in 0..ds.fields.len() {
            if let ValueRef::Text(t) = f.value(i) {
                total = total.saturating_add(t.len());
            }
        }
    }
    Ok(total)
}

/// The rows left out, by kind (each row once, by the first kind it fails: geometry, then value),
/// and the points of a distance band left without a score.
#[derive(Default)]
struct Left {
    no_value: usize,
    no_geometry: usize,
    no_place: usize,
    not_single: usize,
    /// With no other point in the band.
    alone: usize,
    /// With every point in the band, so nothing to compare them with.
    whole: usize,
}

impl Left {
    fn add(&mut self, kind: Skip) {
        match kind {
            Skip::NoGeometry => self.no_geometry += 1,
            Skip::NoPlace => self.no_place += 1,
            Skip::NotSingle => self.not_single += 1,
        }
    }

    fn total(&self) -> usize {
        self.no_value + self.no_geometry + self.no_place + self.not_single + self.alone + self.whole
    }

    /// What was left out, each kind with its count; none when nothing was.
    fn summary(&self) -> Option<String> {
        let parts: Vec<String> = [
            (self.no_value, "with no value, or one that is not a finite number"),
            (self.no_geometry, "with no geometry"),
            (self.no_place, "with a coordinate that is not a finite number"),
            (self.not_single, "with an empty or multi-part geometry"),
            (self.alone, "with no other point in the distance band"),
            (self.whole, "with every point in the distance band"),
        ]
        .into_iter()
        .filter(|&(n, _)| n > 0)
        .map(|(n, what)| format!("{n} {what}"))
        .collect();
        (!parts.is_empty()).then(|| parts.join(", "))
    }
}

/// The mean and spread of the values analyzed.
struct Stats {
    mean: f64,
    /// The standard deviation, of the centered deviations, over n.
    spread: f64,
    n: f64,
}

impl Stats {
    /// The statistics of `points`' values, which are taken from `origin` (so a constant field says its value).
    fn of(points: &[(Coord, f64)], origin: f64) -> Result<Stats, String> {
        let n = points.len() as f64;
        let (low, high) = points.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(lo, hi), (_, v)| (lo.min(*v), hi.max(*v)));
        if low == high {
            return Err(format!("{TOOL} needs values that differ: every value of the field is {}", low + origin));
        }
        let mean = points.iter().map(|(_, v)| v).sum::<f64>() / n;
        let spread = (points.iter().map(|(_, v)| (v - mean) * (v - mean)).sum::<f64>() / n).sqrt();
        if !mean.is_finite() || !spread.is_finite() || spread <= 0.0 {
            return Err(format!("{TOOL}: the values are too large (or too alike) to measure their spread; scale the field first"));
        }
        Ok(Stats { mean, spread, n })
    }

    /// The z-score of `sum` over `w` values (a point and its neighbors), each weighing 1.
    fn z(&self, sum: f64, w: usize) -> Result<f64, String> {
        let w = w as f64;
        let z = (sum - self.mean * w) / (self.spread * (w * (self.n - w) / (self.n - 1.0)).sqrt());
        if z.is_finite() { Ok(z) } else { Err(format!("{TOOL}: the values are too large to compare; scale the field first")) }
    }
}

/// Benjamini-Hochberg adjusted p-values, in the order given: with `m` of them, the one of rank `r`
/// (from the smallest, ties by place) becomes the smallest of `p * m / r` over its rank and every
/// larger one, at most 1. Equal p-values come out equal.
fn adjust_bh(p: &[f64]) -> Vec<f64> {
    let m = p.len();
    let mut order: Vec<usize> = (0..m).collect();
    order.sort_unstable_by(|&a, &b| {
        let (pa, pb) = (p.get(a).copied().unwrap_or(1.0), p.get(b).copied().unwrap_or(1.0));
        pa.total_cmp(&pb).then(a.cmp(&b))
    });
    let mut adjusted = vec![1.0; m];
    let mut running = 1.0f64;
    for (at, &i) in order.iter().enumerate().rev() {
        let scaled = p.get(i).copied().unwrap_or(1.0) * m as f64 / (at + 1) as f64;
        running = running.min(scaled);
        if let Some(slot) = adjusted.get_mut(i) {
            *slot = running;
        }
    }
    adjusted
}

/// The bin of a z-score whose (adjusted) p-value is `p`: 3, 2 or 1 for a p-value up to 0.01, 0.05
/// or 0.10, with the z-score's sign; 0 for more.
fn bin_of(z: f64, p: f64) -> i8 {
    let level = if p <= 0.01 {
        3
    } else if p <= 0.05 {
        2
    } else if p <= 0.10 {
        1
    } else {
        0
    };
    if z < 0.0 { -level } else { level }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::Crs;
    use std::collections::HashMap;

    /// Layers by name, with a selection and the system the run is given them in.
    struct Layers {
        layers: HashMap<String, Dataset>,
        selection: Vec<usize>,
        crs: Crs,
    }
    impl Inputs for Layers {
        fn dataset(&self, layer: &str) -> Option<&Dataset> {
            self.layers.get(layer)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &self.selection
        }
        fn work_crs(&self) -> Crs {
            self.crs
        }
    }

    fn layers(ds: Dataset, crs: Crs) -> Layers {
        Layers { layers: HashMap::from([("pts".to_string(), ds)]), selection: Vec::new(), crs }
    }

    /// A point layer with a double field `v`, from (x, y, value) triples.
    fn points(rows: &[(f64, f64, f64)]) -> Dataset {
        let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("v", FieldType::Double)]);
        for &(x, y, v) in rows {
            ds.push(Some(Geometry::Point(Coord::new(x, y))), vec![Value::Float(v)]);
        }
        ds
    }

    /// Twelve points on a line with a text field of `width` characters beside the value.
    fn wide_line(width: usize) -> Dataset {
        let fields = vec![Field::new("v", FieldType::Double), Field::new("note", FieldType::Text)];
        let mut ds = Dataset::new("pts", GeometryType::Point, fields);
        for i in 0..12 {
            let v = [1.0, 5.0, 2.0, 9.0, 4.0, 7.0][i % 6];
            ds.push(Some(Geometry::Point(Coord::new(i as f64 * 0.01, 0.0))), vec![Value::Float(v), Value::Text("x".repeat(width))]);
        }
        ds
    }

    fn run_in(ds: Dataset, budget: usize) -> Result<ToolResult, String> {
        let m = layers(ds, Crs::Epsg(32633));
        let params = serde_json::json!({"input": "pts", "field": "v", "neighbors": 3});
        run_on_with_budget(&m, &params, Some(1), budget)
    }

    /// The copied attributes count against the scratch budget: a wide layer that the points alone
    /// would fit is refused before any work, with the memory code and a way out; a narrow one with the
    /// same points and budget runs, and the wide one runs when the budget holds its text.
    #[test]
    fn a_layer_too_wide_to_copy_is_refused_before_any_work() {
        let budget = 50_000;
        let e = run_in(wide_line(10_000), budget).unwrap_err();
        assert!(e.contains("not enough memory") && e.contains("select fewer points or filter them first"), "{e}");
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&e), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded), "{e}");
        run_in(wide_line(1), budget).unwrap();
        run_in(wide_line(10_000), 4 << 20).unwrap();
    }

    /// Only the rows picked are counted: a selection that leaves out the wide rows fits the same budget.
    #[test]
    fn only_the_selected_rows_are_counted_against_the_budget() {
        let mut m = layers(wide_line(10_000), Crs::LonLat);
        m.selection = vec![0, 1, 2, 3, 4];
        let params = serde_json::json!({"input": "pts", "field": "v", "neighbors": 3});
        // Five rows of 10,000 characters is about 50 KB: within 80 KB, where all twelve are not.
        run_on_with_budget(&m, &params, Some(1), 80_000).unwrap();
        assert!(run_in(wide_line(10_000), 80_000).is_err());
    }

    /// The tool in a projected layer's own plane (`projected`, a UTM zone: Web Mercator and the other
    /// world projections run on longitude/latitude), or on longitude/latitude.
    fn run_tool(ds: Dataset, projected: bool, extra: Json) -> Result<ToolResult, String> {
        let m = layers(ds, if projected { Crs::Epsg(32633) } else { Crs::LonLat });
        let mut params = serde_json::json!({"input": "pts", "field": "v"});
        if let (Some(base), Some(more)) = (params.as_object_mut(), extra.as_object()) {
            base.extend(more.clone());
        }
        crate::run("getisOrdGiStar", &m, &params)
    }

    fn table(r: ToolResult) -> Dataset {
        match r.output {
            Output::Layer(d) => d,
            _ => panic!("expected a layer"),
        }
    }

    /// A field of the output as numbers, null as `None`.
    fn column(ds: &Dataset, name: &str) -> Vec<Option<f64>> {
        let fi = ds.field_index(name).unwrap();
        (0..ds.features.len()).map(|r| ds.value(r, fi).as_f64()).collect()
    }

    fn assert_close(got: &[Option<f64>], want: &[f64], tolerance: f64) {
        assert_eq!(got.len(), want.len());
        for (g, w) in got.iter().zip(want) {
            let g = g.unwrap();
            assert!((g - w).abs() < tolerance, "{g} is not {w}: {got:?}");
        }
    }

    /// Six points on a line at x = 0, 1, 3, 7, 12 and 18 with values 2, 4, 6, 8, 10 and 12, and two
    /// neighbors each. By hand: the mean is 42/6 = 7; the deviations -5, -3, -1, 1, 3, 5 square to
    /// 25 + 9 + 1 + 1 + 9 + 25 = 70, so S = sqrt(70/6). With W = 3 and n = 6 the spread of a sum
    /// is S * sqrt((6 * 3 - 9) / 5) = sqrt(70/6 * 9/5) = sqrt(21). The nearest two others, with no tie
    /// at the second distance (the distances to the third nearest are larger):
    /// x=0: 1, 3 (distances 1, 3; next 7) gives 2 + 4 + 6 = 12;
    /// x=1: 0, 3 (1, 2; next 6) gives 4 + 2 + 6 = 12;
    /// x=3: 1, 0 (2, 3; next 4) gives 6 + 4 + 2 = 12;
    /// x=7: 3, 12 (4, 5; next 6) gives 8 + 6 + 10 = 24;
    /// x=12: 7, 18 (5, 6; next 9) gives 10 + 8 + 12 = 30;
    /// x=18: 12, 7 (6, 11; next 15) gives 12 + 10 + 8 = 30.
    /// The sums less 3 * 7 = 21 are -9, -9, -9, 3, 9, 9, so z = -9/sqrt(21) = -1.963961012123931
    /// (three times), 3/sqrt(21) = 0.6546536707079771 and 9/sqrt(21) = 1.963961012123931 (twice).
    fn line() -> Dataset {
        points(&[(0.0, 0.0, 2.0), (1.0, 0.0, 4.0), (3.0, 0.0, 6.0), (7.0, 0.0, 8.0), (12.0, 0.0, 10.0), (18.0, 0.0, 12.0)])
    }

    #[test]
    fn z_scores_match_the_hand_computation() {
        let out = table(run_tool(line(), true, serde_json::json!({"neighbors": 2})).unwrap());
        let (a, b) = (1.963_961_012_123_931, 0.654_653_670_707_977_1);
        assert_close(&column(&out, "gi_z"), &[-a, -a, -a, b, a, a], 1e-9);
        assert_eq!(column(&out, "gi_neighbors"), vec![Some(2.0); 6]);
        // The two-sided p-values: 2 * (1 - Phi(1.96396)) is about 0.0495 and 2 * (1 - Phi(0.65465))
        // about 0.5127, from the normal table.
        let p = column(&out, "gi_p");
        for (i, near) in [(0, 0.0495), (3, 0.5127), (5, 0.0495)] {
            assert!((p[i].unwrap() - near).abs() < 1e-3, "{p:?}");
        }
        // Five p-values of 0.0495 and one of 0.5127 (m = 6): the adjusted p of the five is
        // 0.0495 * 6 / 5 = 0.0594, bin 1; with the adjustment off their bin is 2.
        assert_close(&column(&out, "gi_bin"), &[-1.0, -1.0, -1.0, 0.0, 1.0, 1.0], 1e-9);
        let raw = table(run_tool(line(), true, serde_json::json!({"neighbors": 2, "fdr": false})).unwrap());
        assert_close(&column(&raw, "gi_bin"), &[-2.0, -2.0, -2.0, 0.0, 2.0, 2.0], 1e-9);
        // The layer comes back whole, with its own field first.
        assert_eq!(out.fields.len(), 5);
        assert_eq!(out.features.len(), 6);
        assert_eq!(column(&out, "v"), vec![Some(2.0), Some(4.0), Some(6.0), Some(8.0), Some(10.0), Some(12.0)]);
    }

    #[test]
    fn mirrored_points_with_no_tie_get_mirrored_scores() {
        // x = -10, -4, -1, 1, 4, 10 with values 1, 5, 9, 9, 5, 1 and two neighbors. The mean is 5;
        // deviations -4, 0, 4, 4, 0, -4 square to 64, so S^2 = 64/6 and the spread of a sum of 3 is
        // sqrt(64/6 * 9/5) = sqrt(19.2). Nearest two others, with the third nearest farther:
        // x=-10: -4, -1 (6, 9; next 11) gives 1 + 5 + 9 = 15; x=-4: -1, 1 (3, 5; next 6) gives
        // 5 + 9 + 9 = 23; x=-1: 1, -4 (2, 3; next 5) gives 9 + 9 + 5 = 23; the right side mirrors.
        // With 3 * 5 = 15 taken off: 0, 8, 8, 8, 8, 0, and 8 / sqrt(19.2) = 1.8257418583505538.
        let ds = points(&[(-10.0, 0.0, 1.0), (-4.0, 0.0, 5.0), (-1.0, 0.0, 9.0), (1.0, 0.0, 9.0), (4.0, 0.0, 5.0), (10.0, 0.0, 1.0)]);
        let out = table(run_tool(ds, true, serde_json::json!({"neighbors": 2})).unwrap());
        let z = 1.825_741_858_350_553_8;
        assert_close(&column(&out, "gi_z"), &[0.0, z, z, z, z, 0.0], 1e-9);
        let seen = column(&out, "gi_z");
        for (left, right) in seen.iter().zip(seen.iter().rev()).take(3) {
            assert!((left.unwrap() - right.unwrap()).abs() < 1e-12);
        }
    }

    #[test]
    fn benjamini_hochberg_matches_the_hand_computation() {
        let close = |got: Vec<f64>, want: &[f64]| {
            assert_eq!(got.len(), want.len());
            for (g, w) in got.iter().zip(want) {
                assert!((g - w).abs() < 1e-12, "{g} is not {w}");
            }
        };
        // p = 0.01, 0.04, 0.03, 0.005 (m = 4). Ranks: 0.005 is 1, 0.01 is 2, 0.03 is 3, 0.04 is 4.
        // p * m / rank: 0.005 * 4 / 1 = 0.02, 0.01 * 4 / 2 = 0.02, 0.03 * 4 / 3 = 0.04, 0.04 * 4 / 4 = 0.04.
        // The smallest from each rank up: 0.04 (rank 4), 0.04 (3), 0.02 (2), 0.02 (1).
        close(adjust_bh(&[0.01, 0.04, 0.03, 0.005]), &[0.02, 0.04, 0.04, 0.02]);
        // p = 0.5, 0.9, 0.5, 1.0 (m = 4): 2.0, 1.2 (0.9 * 4 / 3), 1.0 and 1.0 for ranks 1, 3, 2, 4
        // (ties by place); the smallest from each rank up is 1.0 for all.
        close(adjust_bh(&[0.5, 0.9, 0.5, 1.0]), &[1.0, 1.0, 1.0, 1.0]);
        // Equal p-values come out equal: 0.01, 0.01, 0.5 (m = 3) give 0.03, 0.015, 0.5 by rank,
        // and the smallest from each rank up is 0.015 for both of the first two.
        close(adjust_bh(&[0.01, 0.5, 0.01]), &[0.015, 0.5, 0.015]);
        close(adjust_bh(&[0.2]), &[0.2]);
        assert!(adjust_bh(&[]).is_empty());
    }

    #[test]
    fn bins_follow_the_thresholds_and_the_sign() {
        for (p, bin) in [(0.0, 3), (0.01, 3), (0.010_000_1, 2), (0.05, 2), (0.050_000_1, 1), (0.10, 1), (0.100_000_1, 0), (1.0, 0)] {
            assert_eq!(bin_of(2.0, p), bin, "{p}");
            assert_eq!(bin_of(-2.0, p), -bin, "{p}");
        }
        assert_eq!(bin_of(0.0, 0.0), 3);
    }

    #[test]
    fn values_that_do_not_differ_are_refused() {
        for v in [5.0, 0.1, 0.0] {
            let ds = points(&(0..6).map(|i| (f64::from(i), 0.0, v)).collect::<Vec<_>>());
            let e = run_tool(ds, true, serde_json::json!({"neighbors": 2})).unwrap_err();
            assert!(e.contains("needs values that differ"), "{e}");
        }
    }

    #[test]
    fn needs_two_more_points_than_neighbors() {
        let few = |n: usize| points(&(0..n).map(|i| (i as f64, (i * i) as f64, (i % 3) as f64 + i as f64)).collect::<Vec<_>>());
        let e = run_tool(few(3), true, serde_json::json!({"neighbors": 2})).unwrap_err();
        assert!(e.contains("needs at least 4 points") && e.contains("has 3"), "{e}");
        let out = table(run_tool(few(4), true, serde_json::json!({"neighbors": 2})).unwrap());
        assert_eq!(out.features.len(), 4);
        // Four points, a sum of three: the spread of a sum is S * sqrt(3 * 1 / 3) = S, finite.
        for z in column(&out, "gi_z") {
            assert!(z.unwrap().is_finite());
        }
        // The default of eight neighbors needs ten points.
        let e = run_tool(few(9), true, serde_json::json!({})).unwrap_err();
        assert!(e.contains("needs at least 10 points"), "{e}");
    }

    #[test]
    fn neighbors_must_be_a_whole_number_of_at_least_one() {
        for bad in [
            serde_json::json!(0),
            serde_json::json!(-1),
            serde_json::json!(2.5),
            serde_json::json!(1e18),
            serde_json::json!("2.5"),
            serde_json::json!("x"),
            serde_json::json!(true),
            serde_json::json!(-0.5),
        ] {
            let e = run_tool(line(), true, serde_json::json!({"neighbors": bad.clone()})).unwrap_err();
            assert!(e.contains("Neighbors must be a whole number of at least 1"), "{bad}: {e}");
        }
        // A whole number past the points is a shortage of points, not an overflow.
        let e = run_tool(line(), true, serde_json::json!({"neighbors": 1_000_000_000_000_000_000u64})).unwrap_err();
        assert!(e.contains("needs at least"), "{e}");
        let e = run_tool(line(), true, serde_json::json!({"neighbors": u64::MAX})).unwrap_err();
        assert!(e.contains("needs at least"), "{e}");
        // Text holding a whole number works.
        assert!(run_tool(line(), true, serde_json::json!({"neighbors": "2"})).is_ok());
    }

    #[test]
    fn huge_values_never_write_a_non_number() {
        for big in [1e300, f64::MAX] {
            let ds = points(&[(0.0, 0.0, big), (1.0, 0.0, -big), (3.0, 0.0, big), (7.0, 0.0, -big), (12.0, 0.0, big), (18.0, 0.0, -big)]);
            match run_tool(ds, true, serde_json::json!({"neighbors": 2})) {
                Err(e) => assert!(e.contains("too large"), "{e}"),
                Ok(r) => {
                    let out = table(r);
                    for name in ["gi_z", "gi_p"] {
                        assert!(column(&out, name).iter().all(|v| v.unwrap().is_finite()));
                    }
                }
            }
        }
        // Sums that overflow the mean are refused too.
        let ds = points(&(0..6).map(|i| (f64::from(i), 0.0, if i == 0 { 1.0 } else { f64::MAX })).collect::<Vec<_>>());
        let e = run_tool(ds, true, serde_json::json!({"neighbors": 2})).unwrap_err();
        assert!(e.contains("too large"), "{e}");
        // Large but sound values give the same scores as the same values scaled down: z doesn't
        // depend on the unit of the values.
        let scaled =
            points(&[(0.0, 0.0, 2e150), (1.0, 0.0, 4e150), (3.0, 0.0, 6e150), (7.0, 0.0, 8e150), (12.0, 0.0, 10e150), (18.0, 0.0, 12e150)]);
        let out = table(run_tool(scaled, true, serde_json::json!({"neighbors": 2})).unwrap());
        let (a, b) = (1.963_961_012_123_931, 0.654_653_670_707_977_1);
        assert_close(&column(&out, "gi_z"), &[-a, -a, -a, b, a, a], 1e-9);
    }

    #[test]
    fn rows_that_cannot_be_analyzed_are_kept_empty_and_said_once() {
        // Eight good points on a line, then one row of each kind left out.
        let mut ds = points(&(0..8).map(|i| (f64::from(i) * f64::from(i), 0.0, f64::from(i * 3 % 7))).collect::<Vec<_>>());
        let at = || Geometry::Point(Coord::new(1.0, 1.0));
        ds.push(Some(at()), vec![Value::Null]);
        ds.push(Some(at()), vec![Value::Text("abc".into())]);
        ds.push(Some(at()), vec![Value::Float(f64::NAN)]);
        ds.push(None, vec![Value::Float(1.0)]);
        ds.push(Some(Geometry::Point(Coord::new(f64::NAN, 0.0))), vec![Value::Float(1.0)]);
        ds.push(Some(Geometry::MultiPoint(Vec::new())), vec![Value::Float(1.0)]);
        ds.push(Some(Geometry::MultiPoint(vec![Coord::new(1.0, 1.0), Coord::new(2.0, 2.0)])), vec![Value::Float(1.0)]);
        let r = run_tool(ds, true, serde_json::json!({"neighbors": 2})).unwrap();
        assert_eq!(r.losses.len(), 1);
        assert_eq!(r.losses[0].code, LossCode::DroppedCalculationResult);
        let text = &r.losses[0].text;
        for part in [
            "7 of 15 row(s) kept with empty results",
            "3 with no value, or one that is not a finite number",
            "1 with no geometry",
            "1 with a coordinate that is not a finite number",
            "2 with an empty or multi-part geometry",
        ] {
            assert!(text.contains(part), "{part} not in {text}");
        }
        assert!(r.messages[0].starts_with("Hot Spot Analysis: 8 points, 2 neighbors;"), "{:?}", r.messages);
        let out = table(r);
        assert_eq!(out.features.len(), 15);
        for name in ["gi_z", "gi_p", "gi_bin", "gi_neighbors"] {
            let col = column(&out, name);
            assert!(col[..8].iter().all(Option::is_some), "{name}");
            assert!(col[8..].iter().all(Option::is_none), "{name}");
        }
        // A clean layer says nothing, and a multipoint of one point is that point.
        let mut clean = line();
        clean.push(Some(Geometry::MultiPoint(vec![Coord::new(20.0, 0.0)])), vec![Value::Float(3.0)]);
        let r = run_tool(clean, true, serde_json::json!({"neighbors": 2})).unwrap();
        assert!(r.losses.is_empty());
        assert!(column(&table(r), "gi_z").iter().all(Option::is_some));
        assert!(run_tool(line(), true, serde_json::json!({"neighbors": 2})).unwrap().losses.is_empty());
    }

    /// The nearest `k` other points to each, by (flat distance, place), summed with its own value.
    fn reference_z(points: &[(f64, f64, f64)], k: usize) -> Vec<f64> {
        let n = points.len() as f64;
        let mean = points.iter().map(|p| p.2).sum::<f64>() / n;
        let s = (points.iter().map(|p| (p.2 - mean).powi(2)).sum::<f64>() / n).sqrt();
        let w = (k + 1) as f64;
        (0..points.len())
            .map(|i| {
                let mut others: Vec<(f64, usize)> = (0..points.len())
                    .filter(|&j| j != i)
                    .map(|j| ((points[j].0 - points[i].0).powi(2) + (points[j].1 - points[i].1).powi(2), j))
                    .collect();
                others.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
                let sum = points[i].2 + others.iter().take(k).map(|&(_, j)| points[j].2).sum::<f64>();
                (sum - mean * w) / (s * (w * (n - w) / (n - 1.0)).sqrt())
            })
            .collect()
    }

    #[test]
    fn coincident_points_each_take_exactly_k_distinct_others() {
        // Seven points on one place with values 1 to 7 (rows 0 to 6), then 20, 30 and 40 ten units
        // east, north and west (rows 7 to 9), with three neighbors. n = 10: the mean is
        // 118 / 10 = 11.8 and the squared deviations total 1647.6, so S^2 = 164.76; with W = 4
        // the spread of a sum is sqrt(164.76 * 4 * 6 / 9) = sqrt(439.36). Of equally near points
        // the first in the layer is taken, and a point is never its own neighbor: row 0 takes
        // rows 1, 2, 3 (1 + 2 + 3 + 4 = 10); row 5 takes rows 0, 1, 2 (6 + 1 + 2 + 3 = 12); row 6
        // takes rows 0, 1, 2 (7 + 6 = 13); each far point is ten from all seven, so takes rows
        // 0, 1, 2 too (20 + 6 = 26, 30 + 6 = 36, 40 + 6 = 46). Less 4 * 11.8 = 47.2: -37.2, -35.2 for
        // row 5, -34.2 for row 6, -21.2, -11.2 and -1.2.
        let mut rows: Vec<(f64, f64, f64)> = (1..=7).map(|v| (0.0, 0.0, f64::from(v))).collect();
        rows.extend([(10.0, 0.0, 20.0), (0.0, 10.0, 30.0), (-10.0, 0.0, 40.0)]);
        let out = table(run_tool(points(&rows), true, serde_json::json!({"neighbors": 3})).unwrap());
        let z = column(&out, "gi_z");
        let spread = 439.36f64.sqrt();
        let (row0, row5, row6) = (-37.2 / spread, -35.2 / spread, -34.2 / spread);
        for (row, want) in [(0, row0), (5, row5), (6, row6), (7, -21.2 / spread), (8, -11.2 / spread), (9, -1.2 / spread)] {
            assert!((z[row].unwrap() - want).abs() < 1e-9, "row {row}: {:?} is not {want}", z[row]);
        }
        // Every row against a brute-force reference.
        let want = reference_z(&rows, 3);
        assert_close(&z, &want, 1e-9);
    }

    #[test]
    fn east_west_distance_shrinks_with_latitude_on_longitude_latitude_only() {
        // A (0, 60), B (1, 60) and C (0, 60.8), one neighbor, values 1, 2, 6. The mean is 3, the
        // squared deviations 4 + 1 + 9 = 14, S = sqrt(14/3); with n = 3 and W = 2 the spread of a sum
        // is S * sqrt((3 * 2 - 4) / 2) = S. At 60 degrees north a degree of longitude is cos(60) = 0.5
        // of a degree of latitude: A is 0.5 from B and 0.8 from C, so A takes B (sum 1 + 2 = 3);
        // B takes A (2 + 1 = 3, B is 0.5 from A and sqrt(0.25 + 0.64) from C); C, at 60.8 degrees,
        // takes A (6 + 1 = 7: 0.8 against sqrt(0.488^2 + 0.64)). The sums less 2 * 3 = 6 are -3, -3, 1,
        // so z = -3/S = -1.3887301496588271, -1.3887301496588271 and 1/S = 0.4629100498862757.
        // Flat (kx = 1) A is 1 from B and 0.8 from C, so A takes C (1 + 6 = 7, z = 0.4629...).
        let ds = || points(&[(0.0, 60.0, 1.0), (1.0, 60.0, 2.0), (0.0, 60.8, 6.0)]);
        let geographic = table(run_tool(ds(), false, serde_json::json!({"neighbors": 1})).unwrap());
        let (low, high) = (-1.388_730_149_658_827_1, 0.462_910_049_886_275_7);
        assert_close(&column(&geographic, "gi_z"), &[low, low, high], 1e-9);
        // The same coordinates as a projected layer's own, ranked in its plane as they are.
        let flat = table(run_tool(ds(), true, serde_json::json!({"neighbors": 1})).unwrap());
        let z = column(&flat, "gi_z");
        assert!((z[0].unwrap() - high).abs() < 1e-9, "{z:?}");
        // B (1, 60): A is 1, C is sqrt(1 + 0.64) = 1.28, so A; C takes A (0.8 against 1.28).
        assert!((z[1].unwrap() - low).abs() < 1e-9 && (z[2].unwrap() - high).abs() < 1e-9, "{z:?}");
    }

    #[test]
    fn the_flat_distance_is_said_on_longitude_latitude_only() {
        let said = |projected| run_tool(line(), projected, serde_json::json!({"neighbors": 2})).unwrap().messages.join("\n");
        assert!(said(false).contains("approximate flat distance on longitude/latitude"));
        assert!(!said(true).contains("approximate"));
    }

    #[test]
    fn points_spanning_the_antimeridian_are_refused_on_longitude_latitude() {
        let rows =
            [(179.0, 10.0, 1.0), (-179.0, 10.5, 5.0), (178.0, 11.0, 2.0), (-178.0, 11.5, 9.0), (177.0, 12.0, 4.0), (-177.0, 9.0, 7.0)];
        let e = run_tool(points(&rows), false, serde_json::json!({"neighbors": 2})).unwrap_err();
        assert!(e.contains("span more than 180 degrees of longitude"), "{e}");
        // Within 180 degrees of each other they are fine; in a projected plane there is no such limit.
        let near = [(-90.0, 10.0, 1.0), (-89.0, 10.5, 5.0), (0.0, 11.0, 2.0), (30.0, 11.5, 9.0), (89.0, 12.0, 4.0), (90.0, 9.0, 7.0)];
        assert!(run_tool(points(&near), false, serde_json::json!({"neighbors": 2})).is_ok());
        assert!(run_tool(points(&rows), true, serde_json::json!({"neighbors": 2})).is_ok());
    }

    /// Metres held as longitude/latitude (a layer with no system) are refused, counted and naming Define
    /// Projection, whatever their extent: not ranked by the cosine of a latitude of thousands, and not
    /// refused with the antimeridian's message. The same numbers in a projected plane are analyzed.
    #[test]
    fn points_degrees_cannot_hold_are_refused_on_longitude_latitude_only() {
        let big = [
            (500_000.0, 4_000_000.0, 1.0),
            (500_900.0, 4_000_300.0, 5.0),
            (501_500.0, 4_000_800.0, 2.0),
            (502_000.0, 4_001_200.0, 9.0),
            (502_700.0, 4_001_500.0, 4.0),
            (503_100.0, 4_002_000.0, 7.0),
        ];
        let e = run_tool(points(&big), false, serde_json::json!({"neighbors": 2})).unwrap_err();
        assert!(e.contains("6 of 6 point(s)") && e.contains("Define Projection") && !e.contains("antimeridian"), "{e}");
        // A small extent of metres (latitudes past 90) is refused too, not ranked by cos(y) of a thousand.
        let small = [(10.0, 1000.0, 1.0), (11.0, 1010.0, 5.0), (12.0, 1020.0, 2.0), (13.0, 1030.0, 9.0)];
        let e = run_tool(points(&small), false, serde_json::json!({"neighbors": 1})).unwrap_err();
        assert!(e.contains("4 of 4 point(s)") && e.contains("Define Projection"), "{e}");
        // One point among others in degrees is counted, not skipped.
        let mixed = [(10.0, 45.0, 1.0), (11.0, 46.0, 5.0), (12.0, 47.0, 2.0), (13.0, 48.0, 9.0), (14.0, 49.0, 4.0), (15.0, 9_000.0, 7.0)];
        let e = run_tool(points(&mixed), false, serde_json::json!({"neighbors": 2})).unwrap_err();
        assert!(e.contains("1 of 6 point(s)"), "{e}");
        // The poles and a longitude a turn from Greenwich are degrees degrees can hold.
        let edges = [(-90.0, -90.0, 1.0), (-60.0, -45.0, 5.0), (-30.0, 0.0, 2.0), (0.0, 45.0, 9.0), (30.0, 80.0, 4.0), (90.0, 90.0, 7.0)];
        assert!(run_tool(points(&edges), false, serde_json::json!({"neighbors": 2})).is_ok());
        // The same metres in a projected plane are analyzed.
        assert!(run_tool(points(&big), true, serde_json::json!({"neighbors": 2})).is_ok());
    }

    /// The on-off parameter is checked before the tool runs: text saying true or false counts, and
    /// anything else is refused rather than taken as the default.
    #[test]
    fn the_fdr_switch_takes_true_or_false_and_refuses_anything_else() {
        let on = table(run_tool(line(), true, serde_json::json!({"neighbors": 2})).unwrap());
        let off = table(run_tool(line(), true, serde_json::json!({"neighbors": 2, "fdr": false})).unwrap());
        assert_ne!(column(&on, "gi_bin"), column(&off, "gi_bin"));
        let text = table(run_tool(line(), true, serde_json::json!({"neighbors": 2, "fdr": "false"})).unwrap());
        assert_eq!(column(&text, "gi_bin"), column(&off, "gi_bin"));
        for bad in [serde_json::json!("abc"), serde_json::json!(0), serde_json::json!("yes")] {
            let e = run_tool(line(), true, serde_json::json!({"neighbors": 2, "fdr": bad})).unwrap_err();
            assert!(e.contains("must be true or false"), "{e}");
        }
    }

    /// A shift shared by every value doesn't change the scores, even one past what a double's low bits
    /// hold beside the spread (2^53 here, with values 2 apart): the values are taken from the first.
    #[test]
    fn a_shared_offset_in_the_values_changes_nothing() {
        let shift = 9_007_199_254_740_992.0;
        let rows = [(0.0, 0.0, 2.0), (1.0, 0.0, 4.0), (3.0, 0.0, 6.0), (7.0, 0.0, 8.0), (12.0, 0.0, 10.0), (18.0, 0.0, 12.0)];
        let shifted: Vec<(f64, f64, f64)> = rows.iter().map(|&(x, y, v)| (x, y, v + shift)).collect();
        let out = table(run_tool(points(&shifted), true, serde_json::json!({"neighbors": 2})).unwrap());
        let (a, b) = (1.963_961_012_123_931, 0.654_653_670_707_977_1);
        assert_close(&column(&out, "gi_z"), &[-a, -a, -a, b, a, a], 1e-9);
    }

    /// Projected coordinates whose squared differences overflow would tie distinct distances at infinity
    /// and take the lowest layer index as nearest, without a word: they are refused.
    #[test]
    fn projected_coordinates_too_large_to_measure_between_are_refused() {
        let rows = [(0.0, 0.0, 1.0), (4e200, 0.0, 5.0), (1e200, 0.0, 2.0), (2e200, 0.0, 9.0), (3e200, 0.0, 4.0)];
        let e = run_tool(points(&rows), true, serde_json::json!({"neighbors": 2})).unwrap_err();
        assert!(e.contains("a coordinate is past 1e150"), "{e}");
        // Up to the limit they are ranked as usual.
        let fine = [(0.0, 0.0, 1.0), (4e149, 0.0, 5.0), (1e149, 0.0, 2.0), (2e149, 0.0, 9.0), (3e149, 0.0, 4.0)];
        assert!(run_tool(points(&fine), true, serde_json::json!({"neighbors": 2})).is_ok());
    }

    #[test]
    fn the_same_scores_come_back_on_any_number_of_threads() {
        // 300 scattered points, five chunks, with repeated places and values.
        let mut seed = 12_345u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as f64 / f64::from(1u32 << 31)
        };
        let rows: Vec<(f64, f64, f64)> =
            (0..300).map(|_| ((next() * 40.0).floor(), (next() * 40.0).floor(), (next() * 100.0).floor())).collect();
        let m = layers(points(&rows), Crs::LonLat);
        let params = serde_json::json!({"input": "pts", "field": "v", "neighbors": 5, "fdr": true});
        let bits = |threads| {
            let out = table(run_on(&m, &params, Some(threads)).unwrap());
            ["gi_z", "gi_p", "gi_bin", "gi_neighbors"].map(|c| column(&out, c).iter().map(|v| v.map(f64::to_bits)).collect::<Vec<_>>())
        };
        let one = bits(1);
        assert_eq!(one, bits(4));
        assert_eq!(one, bits(3));
        // Every row gets a statistic. The reference above ranks by flat distance, which a
        // longitude/latitude run doesn't do, so the scores aren't compared with it here.
        assert!(one[0].iter().all(Option::is_some));
    }

    #[test]
    fn only_selected_rows_are_analyzed_and_written_in_layer_order() {
        let mut m = layers(line(), Crs::Epsg(32633));
        m.selection = vec![4, 0, 2, 1, 3];
        let params = serde_json::json!({"input": "pts", "field": "v", "neighbors": 2});
        let r = crate::run("getisOrdGiStar", &m, &params).unwrap();
        assert!(r.messages[0].starts_with("Hot Spot Analysis: 5 points, 2 neighbors;"), "{:?}", r.messages);
        let out = table(r);
        // The sixth row isn't selected, so it isn't written; the others come in layer order.
        assert_eq!(column(&out, "v"), vec![Some(2.0), Some(4.0), Some(6.0), Some(8.0), Some(10.0)]);
        assert!(column(&out, "gi_z").iter().all(Option::is_some));
    }

    #[test]
    fn only_point_layers_are_analyzed() {
        let mut lines = Dataset::new("pts", GeometryType::Polyline, vec![Field::new("v", FieldType::Double)]);
        lines.push(Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])), vec![Value::Float(1.0)]);
        let e = run_tool(lines, false, serde_json::json!({})).unwrap_err();
        assert!(e.contains("needs a point layer") && e.contains("polyline"), "{e}");
        let table_only = Dataset::new("pts", GeometryType::None, vec![Field::new("v", FieldType::Double)]);
        assert!(run_tool(table_only, false, serde_json::json!({})).unwrap_err().contains("needs a point layer"));
    }

    #[test]
    fn field_names_new_fields_and_the_output_name() {
        let mut ds =
            Dataset::new("pts", GeometryType::Point, vec![Field::new("v", FieldType::Double), Field::new("gi_z", FieldType::Text)]);
        for (x, v) in [(0.0, 1.0), (1.0, 3.0), (3.0, 2.0), (7.0, 8.0), (12.0, 5.0)] {
            ds.push(Some(Geometry::Point(Coord::new(x, 0.0))), vec![Value::Float(v), Value::Null]);
        }
        let out = table(run_tool(ds, true, serde_json::json!({"neighbors": 2, "output": "Spots"})).unwrap());
        assert_eq!(out.name, "Spots");
        let names: Vec<&str> = out.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["v", "gi_z", "gi_z_2", "gi_p", "gi_bin", "gi_neighbors"]);
        let e = run_tool(line(), true, serde_json::json!({"field": "nothing"})).unwrap_err();
        assert!(e.contains("no field named"), "{e}");
    }

    /// Six points a metre apart on a line, with the values 1 to 6. The mean is 3.5 and the squared
    /// deviations add to 17.5, so the spread is sqrt(17.5 / 6) and a point whose band holds `w` of the
    /// six scores (sum - 3.5 w) / (spread sqrt(w (6 - w) / 5)).
    fn unit_line() -> Dataset {
        points(&[(0.0, 0.0, 1.0), (1.0, 0.0, 2.0), (2.0, 0.0, 3.0), (3.0, 0.0, 4.0), (4.0, 0.0, 5.0), (5.0, 0.0, 6.0)])
    }

    /// A distance band of `metres`.
    fn band(metres: f64) -> Json {
        serde_json::json!({"neighborhood": "Distance band", "distance": metres, "units": "Meters"})
    }

    /// The scores of [`unit_line`] in a band of one metre, which holds each point and the points
    /// exactly one metre from it: the two ends have `w` = 2 (sums 3 and 11), the middle four 3 (sums
    /// 6, 9, 12 and 15). Their scores are -4 / sqrt(14/3), -4.5 / sqrt(5.25), -1.5 / sqrt(5.25), and
    /// the mirror of those.
    fn unit_line_scores() -> [f64; 6] {
        let (end, mid, low) = (4.0 / (14.0f64 / 3.0).sqrt(), 4.5 / 5.25f64.sqrt(), 1.5 / 5.25f64.sqrt());
        [-end, -mid, -low, low, mid, end]
    }

    #[test]
    fn a_distance_band_scores_match_the_hand_computation() {
        let r = run_tool(unit_line(), true, band(1.0)).unwrap();
        // A clean run says nothing was lost.
        assert!(r.losses.is_empty(), "{:?}", r.losses.iter().map(|l| &l.text).collect::<Vec<_>>());
        let out = table(r);
        assert_close(&column(&out, "gi_z"), &unit_line_scores(), 1e-9);
        // A point exactly one metre away is in the band: the ends have one neighbor, the rest two.
        assert_eq!(column(&out, "gi_neighbors"), [1.0, 2.0, 2.0, 2.0, 2.0, 1.0].map(Some));
        // Raw p-values: 2 * (1 - Phi(1.8516)) is 0.064 (bin 1), 2 * (1 - Phi(1.9640)) 0.0495 (bin 2),
        // 2 * (1 - Phi(0.6547)) 0.513 (bin 0).
        let raw = table(
            run_tool(unit_line(), true, {
                let mut p = band(1.0);
                p["fdr"] = serde_json::json!(false);
                p
            })
            .unwrap(),
        );
        assert_close(&column(&raw, "gi_bin"), &[-1.0, -2.0, 0.0, 0.0, 2.0, 1.0], 1e-9);
        // The default units are kilometers: a thousandth of one is a metre.
        let km = table(run_tool(unit_line(), true, serde_json::json!({"neighborhood": "Distance band", "distance": 0.001})).unwrap());
        assert_close(&column(&km, "gi_z"), &unit_line_scores(), 1e-9);
    }

    /// Just under the distance leaves out the points exactly that far: nobody has a neighbor.
    #[test]
    fn a_distance_band_includes_the_points_exactly_that_far_and_no_farther() {
        let e = run_tool(unit_line(), true, band(0.999_999)).unwrap_err();
        assert!(e.contains("no point has a score") && e.contains("6 with no other point in the band"), "{e}");
    }

    #[test]
    fn a_point_alone_in_its_band_is_kept_empty_and_said() {
        // x = 100 is far from the five points a metre apart.
        let ds = points(&[(0.0, 0.0, 1.0), (1.0, 0.0, 2.0), (2.0, 0.0, 3.0), (3.0, 0.0, 4.0), (4.0, 0.0, 5.0), (100.0, 0.0, 10.0)]);
        let r = run_tool(ds, true, band(1.5)).unwrap();
        assert_eq!(r.losses.len(), 1);
        assert_eq!(r.losses[0].code, LossCode::DroppedCalculationResult);
        let text = r.losses[0].text.clone();
        assert!(
            text.contains("1 of 6 row(s) kept with empty results") && text.contains("1 with no other point in the distance band"),
            "{text}"
        );
        let out = table(r);
        assert_eq!(column(&out, "gi_neighbors"), [1.0, 2.0, 2.0, 2.0, 1.0, 0.0].map(Some));
        let z = column(&out, "gi_z");
        assert!(z[..5].iter().all(Option::is_some) && z[5].is_none(), "{z:?}");
        assert_eq!(column(&out, "gi_bin")[5], None);
    }

    #[test]
    fn a_point_with_every_point_in_its_band_is_kept_empty_and_said() {
        // From x = 2, all of 0, 1, 2 and 10 are within 8.5 metres: the statistic would be 0/0.
        let ds = points(&[(0.0, 0.0, 1.0), (1.0, 0.0, 2.0), (2.0, 0.0, 3.0), (10.0, 0.0, 4.0)]);
        let r = run_tool(ds, true, band(8.5)).unwrap();
        assert!(r.losses[0].text.contains("1 with every point in the distance band"), "{}", r.losses[0].text);
        assert!(r.messages[0].contains("1 to 3 neighbors a point"), "{:?}", r.messages);
        let out = table(r);
        assert_eq!(column(&out, "gi_neighbors"), [2.0, 2.0, 3.0, 1.0].map(Some));
        let z = column(&out, "gi_z");
        assert!(z[2].is_none() && [0, 1, 3].iter().all(|&i| z[i].is_some()), "{z:?}");
    }

    #[test]
    fn a_band_nobody_can_be_scored_in_is_an_error() {
        let e = run_tool(unit_line(), true, band(1000.0)).unwrap_err();
        assert!(e.contains("no point has a score") && e.contains("6 with every point in it"), "{e}");
    }

    #[test]
    fn the_distance_of_a_band_must_be_a_number_above_zero_the_layer_can_use() {
        let e = run_tool(unit_line(), true, serde_json::json!({"neighborhood": "Distance band"})).unwrap_err();
        assert!(e.contains("choose the distance"), "{e}");
        for bad in
            [serde_json::json!(0), serde_json::json!(-1), serde_json::json!("abc"), serde_json::json!("1e999"), serde_json::json!(true)]
        {
            let e = run_tool(unit_line(), true, serde_json::json!({"neighborhood": "Distance band", "distance": bad, "units": "Meters"}))
                .unwrap_err();
            assert!(e.contains("Distance must be a number above 0"), "{bad}: {e}");
        }
        // Too small to be told from none, or past what a number holds, is said, not run.
        let e = run_tool(unit_line(), true, band(1e-300)).unwrap_err();
        assert!(e.contains("too small or too large"), "{e}");
        let e = run_tool(unit_line(), true, serde_json::json!({"neighborhood": "Distance band", "distance": 1e308, "units": "Kilometers"}))
            .unwrap_err();
        assert!(e.contains("too large") || e.contains("no point has a score"), "{e}");
        // Units and neighborhoods are one of the listed, never another taken for the default.
        assert!(
            run_tool(unit_line(), true, serde_json::json!({"neighborhood": "Distance band", "distance": 1, "units": "Parsecs"})).is_err()
        );
        assert!(run_tool(unit_line(), true, serde_json::json!({"neighborhood": "Band", "distance": 1})).is_err());
    }

    /// The edge of a band is in whatever unit it is given: seven feet come back from metres as
    /// 6.999999999999999, and points exactly seven feet apart are in each other's bands. A band
    /// a foot shorter leaves each point alone.
    #[test]
    fn a_band_in_feet_includes_the_points_exactly_that_far() {
        use crate::convert::{EAST_NORTH, Plane, RunPlane, install};
        let _feet = install(RunPlane { plane: Plane::Own, unit_m: 0.3048, axes: EAST_NORTH });
        let rows = [(0.0, 0.0, 1.0), (7.0, 0.0, 4.0), (14.0, 0.0, 2.0), (21.0, 0.0, 9.0)];
        let band_of = |feet: f64| {
            let m = layers(points(&rows), Crs::Epsg(2263));
            let params =
                serde_json::json!({"input": "pts", "field": "v", "neighborhood": "Distance band", "distance": feet, "units": "Feet"});
            run_on(&m, &params, Some(1))
        };
        let out = table(band_of(7.0).unwrap());
        let neighbors = column(&out, "gi_neighbors");
        assert_eq!(neighbors, vec![Some(1.0), Some(2.0), Some(2.0), Some(1.0)]);
        let e = band_of(6.0).unwrap_err();
        assert!(e.contains("no point has a score"), "{e}");
    }

    /// One is said in the singular.
    #[test]
    fn a_distance_of_one_is_said_in_the_singular() {
        let say = |units: &str, d: u32| match around(&serde_json::json!({"neighborhood": "Distance band", "distance": d, "units": units})) {
            Ok(Around::Band { shown, .. }) => shown,
            _ => String::new(),
        };
        assert_eq!(say("Kilometers", 1), "1 kilometer");
        assert_eq!(say("Miles", 1), "1 mile");
        assert_eq!(say("Feet", 1), "1 foot");
        assert_eq!(say("Meters", 1), "1 meter");
        assert_eq!(say("Feet", 2), "2 feet");
    }

    #[test]
    fn a_distance_given_without_a_band_is_said_to_be_unused() {
        let plain = run_tool(line(), true, serde_json::json!({"neighbors": 2})).unwrap();
        assert!(!plain.messages.join("\n").contains("Distance is used only"));
        let given = run_tool(line(), true, serde_json::json!({"neighbors": 2, "distance": 5})).unwrap();
        assert!(given.messages.join("\n").contains("Distance is used only with the Distance band neighborhood"), "{:?}", given.messages);
        // Nothing else changes: the nearest points are used as before.
        assert_eq!(column(&table(given), "gi_z"), column(&table(plain), "gi_z"));
    }

    /// The band of a longitude/latitude layer is measured flat in degrees: at latitude 60 a tenth of a
    /// degree of longitude is 5.56 km, so a band of 6 km holds the next point but not the one after.
    #[test]
    fn a_distance_band_on_longitude_latitude_is_measured_flat_and_said() {
        let rows: Vec<(f64, f64, f64)> = (0..6).map(|i| (10.0 + 0.1 * f64::from(i), 60.0, f64::from(i) + 1.0)).collect();
        let r = run_tool(points(&rows), false, serde_json::json!({"neighborhood": "Distance band", "distance": 6, "units": "Kilometers"}))
            .unwrap();
        let said = r.messages.join("\n");
        assert!(said.contains("approximate flat distance on longitude/latitude") && said.contains("111.195 km"), "{said}");
        let out = table(r);
        assert_close(&column(&out, "gi_z"), &unit_line_scores(), 1e-9);
        assert_eq!(column(&out, "gi_neighbors"), [1.0, 2.0, 2.0, 2.0, 2.0, 1.0].map(Some));
    }

    /// A band's scores against a plain reference: for each of 200 points scattered over 150 metres a
    /// side (about one other point in a band, so some have none), everything within 6 metres by
    /// squared distance, summed and scored by the formula.
    #[test]
    fn a_distance_band_matches_a_brute_force_reference() {
        let mut seed = 987_654_321u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 11) as f64 / (1u64 << 53) as f64
        };
        let rows: Vec<(f64, f64, f64)> = (0..200).map(|_| (next() * 150.0, next() * 150.0, next() * 100.0)).collect();
        let n = rows.len() as f64;
        let mean = rows.iter().map(|r| r.2).sum::<f64>() / n;
        let spread = (rows.iter().map(|r| (r.2 - mean) * (r.2 - mean)).sum::<f64>() / n).sqrt();
        let (mut want_z, mut want_n) = (Vec::new(), Vec::new());
        for a in &rows {
            let inside: Vec<f64> = rows.iter().filter(|b| (a.0 - b.0).powi(2) + (a.1 - b.1).powi(2) <= 36.0).map(|b| b.2).collect();
            let w = inside.len() as f64;
            want_n.push(Some(w - 1.0));
            want_z.push((w > 1.0 && w < n).then(|| (inside.iter().sum::<f64>() - mean * w) / (spread * (w * (n - w) / (n - 1.0)).sqrt())));
        }
        let out = table(run_tool(points(&rows), true, band(6.0)).unwrap());
        assert_eq!(column(&out, "gi_neighbors"), want_n);
        let got = column(&out, "gi_z");
        assert!(want_z.iter().any(Option::is_some) && want_z.iter().any(Option::is_none), "the case has points with and without a score");
        for (i, (g, w)) in got.iter().zip(&want_z).enumerate() {
            match (g, w) {
                (Some(g), Some(w)) => assert!((g - w).abs() < 1e-9, "point {i}: {g} is not {w}"),
                (None, None) => {}
                _ => panic!("point {i}: {g:?} against {w:?}"),
            }
        }
    }

    #[test]
    fn the_same_band_scores_come_back_on_any_number_of_threads() {
        // 300 points on a grid of whole degrees (170 by 80), with repeated places and values, and a
        // band of 300 km (about 2.7 degrees): some points have no one in their band, some have
        // several, and the five chunks of a run on several threads are not all alike.
        let mut seed = 54_321u64;
        let mut next = move || {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
            (seed >> 33) as f64 / f64::from(1u32 << 31)
        };
        let rows: Vec<(f64, f64, f64)> =
            (0..300).map(|_| ((next() * 170.0).floor(), (next() * 80.0).floor(), (next() * 100.0).floor())).collect();
        let m = layers(points(&rows), Crs::LonLat);
        let params = serde_json::json!({
            "input": "pts", "field": "v", "neighborhood": "Distance band", "distance": 300, "units": "Kilometers"
        });
        let bits = |threads| {
            let out = table(run_on(&m, &params, Some(threads)).unwrap());
            ["gi_z", "gi_p", "gi_bin", "gi_neighbors"].map(|c| column(&out, c).iter().map(|v| v.map(f64::to_bits)).collect::<Vec<_>>())
        };
        let one = bits(1);
        assert_eq!(one, bits(4));
        assert_eq!(one, bits(3));
        assert!(one[0].iter().any(Option::is_some) && one[0].iter().any(Option::is_none));
    }

    #[test]
    fn a_distance_band_counts_its_results_and_output_against_the_budget() {
        use crate::convert::{EAST_NORTH, Plane, RunPlane, install};
        let _metres = install(RunPlane { plane: Plane::Own, unit_m: 1.0, axes: EAST_NORTH });
        let params =
            serde_json::json!({"input": "pts", "field": "v", "neighborhood": "Distance band", "distance": 0.02, "units": "Meters"});
        let e = run_on_with_budget(&layers(wide_line(10_000), Crs::Epsg(32633)), &params, Some(1), 50_000).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&e), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded), "{e}");
        run_on_with_budget(&layers(wide_line(1), Crs::Epsg(32633)), &params, Some(1), 50_000).unwrap();
        // Counting the two copies of `Cell` results (48 bytes a point) plus a chunk buffer refuses a
        // budget that only covers `ROW_BYTES`, the k-d index and the output copy.
        let rows: Vec<(f64, f64, f64)> = (0..100).map(|i| (f64::from(i), 0.0, f64::from((i * 7) % 13))).collect();
        let ds = points(&rows);
        let picked: Vec<usize> = (0..rows.len()).collect();
        let without_cells = rows.len() * ROW_BYTES + crate::knn::index_bytes(rows.len()) + output_bytes(&ds, &picked).unwrap();
        let band_params =
            serde_json::json!({"input": "pts", "field": "v", "neighborhood": "Distance band", "distance": 1.5, "units": "Meters"});
        let e = run_on_with_budget(&layers(ds.clone(), Crs::Epsg(32633)), &band_params, Some(1), without_cells).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&e), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded), "{e}");
        let with_cells = without_cells + rows.len() * 2 * std::mem::size_of::<Cell>() + CHUNK * std::mem::size_of::<Cell>();
        run_on_with_budget(&layers(ds, Crs::Epsg(32633)), &band_params, Some(1), with_cells).unwrap();
    }
}
