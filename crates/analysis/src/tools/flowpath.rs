//! Flowpath Characteristics (#3084): the 10-85 and centroidal flowpaths of longest flowpaths, with
//! their lengths, end heights and slopes, as HEC-HMS's Basin Characteristics defines them.
//!
//! Each flowpath is turned to run from its outlet, the end with the lower height, and measured
//! from there along the line in metres on the WGS 84 ellipsoid. The 10-85 flowpath is the part
//! between 10% and 85% of its length. The centroidal flowpath runs from the outlet to the point
//! nearest the centroid of the basin that holds the flowpath's midpoint. Heights are those of the
//! cell under each vertex, interpolated along the line between vertices.
//!
//! The work is per flowpath, on the shared threads, with a look at Cancel between flowpaths; one
//! flowpath is measured without a look: a pass over its vertices, a search of the segments that
//! can be nearest its basin's centroid, and one scan of the basin extents.
use super::*;
use geo::Centroid;
use rustgis_data::loss::{LossCode, LossMessage};
use rustgis_data::raster::Raster;

/// A flowpath wider than this many degrees of longitude crosses the antimeridian, where the
/// measures below, which cut and compare in longitude and latitude, would go the long way round.
const MAX_SPAN_DEG: f64 = 180.0;

/// Bytes a flowpath holds per vertex while it is measured: its point, height, distance, distance
/// to the centroid and the bound of the segment it starts (16 + 16 + 8 + 8 + 16), rounded up.
const SCRATCH_PER_VERTEX: usize = 80;

/// One written segment of a flowpath, from the outlet up.
struct Row {
    kind: &'static str,
    line: Vec<Coord>,
    along: [f64; 2],
    length: f64,
    up: f64,
    dn: f64,
    /// An end's height was interpolated across vertices with no height.
    bridged: bool,
}

/// What one flowpath didn't give, counted.
#[derive(Default)]
struct Tally {
    unusable: usize,
    no_height: usize,
    no_centroidal: usize,
    rising: usize,
    bridged: usize,
}

/// A basin by its row in the basin layer, with its extent and its centroid, `None` where it can't
/// be placed. Its rings stay in the layer: a basin is turned into a shape only when its extent
/// holds a flowpath's midpoint, so no second copy of the layer is kept.
struct Basin {
    row: usize,
    extent: Extent,
    centroid: Option<Coord>,
}

/// The basins of a layer, and the layer that holds their rings.
struct Basins<'a> {
    ds: &'a Dataset,
    list: Vec<Basin>,
}

impl Basins<'_> {
    /// The centroid of the first basin that holds `m`, `None` when none does or it can't be placed.
    fn centroid_holding(&self, m: Coord) -> Option<Coord> {
        let point = geo::Point::new(m.x, m.y);
        self.list
            .iter()
            .filter(|b| b.extent.contains(m))
            .find(|b| self.ds.features.row(b.row).and_then(|f| f.geometry()).and_then(|g| shape(&g)).is_some_and(|s| s.contains(&point)))
            .and_then(|b| b.centroid)
    }
}

/// A flowpath from its outlet: its vertices, the distance to each along the line (metres) and the
/// height under each, where the elevation model has one.
struct Profile {
    pts: Vec<Coord>,
    dist: Vec<f64>,
    reversed: bool,
    z: Vec<Option<f64>>,
}

impl Profile {
    /// The flowpath `g` turned to run from its lower end; `None` when it isn't one line of two or
    /// more finite points, crosses the antimeridian, has no length, has fewer than two heights, or
    /// is as high at both ends.
    fn new(g: &Geometry, r: &Raster, band: usize) -> Option<Profile> {
        let Geometry::Line(parts) = g else { return None };
        let [pts] = parts.as_slice() else { return None };
        let e = g.extent();
        if pts.len() < 2 || pts.iter().any(|c| !c.is_finite()) || e.max_x - e.min_x > MAX_SPAN_DEG {
            return None;
        }
        let mut pts = pts.clone();
        let mut z: Vec<Option<f64>> =
            pts.iter().map(|c| r.pixel_at(*c).and_then(|(col, row)| r.value(band, col, row)).map(f64::from)).collect();
        let (head, tail) = (z.iter().flatten().next()?, z.iter().flatten().next_back()?);
        if z.iter().flatten().count() < 2 || head == tail {
            return None;
        }
        let reversed = head > tail;
        if reversed {
            pts.reverse();
            z.reverse();
        }
        let mut dist = vec![0.0];
        for w in pts.windows(2) {
            if let [a, b] = w {
                dist.push(dist.last().copied().unwrap_or(0.0) + rustgis_geom::wgs84_distance_m(*a, *b));
            }
        }
        let length = dist.last().copied()?;
        (length.is_finite() && length > 0.0).then_some(Profile { pts, dist, z, reversed })
    }

    fn length(&self) -> f64 {
        self.dist.last().copied().unwrap_or(0.0)
    }

    /// The height `x` metres from the outlet: linear between the nearest vertices with a height on
    /// either side; `None` where there is no such vertex.
    /// The second value is whether a vertex with no height lies between those two, so the height
    /// was bridged across a no-data gap.
    fn height(&self, x: f64) -> Option<(f64, bool)> {
        let known = || self.dist.iter().zip(&self.z).enumerate().filter_map(|(i, (d, z))| z.map(|z| (i, *d, z)));
        let (i0, d0, z0) = known().rfind(|(_, d, _)| *d <= x)?;
        let (i1, d1, z1) = known().find(|(_, d, _)| *d >= x)?;
        let z = if d1 > d0 { z0 + (z1 - z0) * (x - d0) / (d1 - d0) } else { z0 };
        Some((z, i1.saturating_sub(i0) > 1))
    }

    /// The place `x` metres from the outlet, on the geodesic between the vertices that hold it.
    /// Distances are those of `wgs84_distance_m`, so a cut is `wgs84_direct` along the same
    /// geodesic, and any two points of one segment are as far apart as their distances differ.
    fn at(&self, x: f64) -> Option<Coord> {
        let after = self.dist.partition_point(|d| *d <= x);
        let j = after.checked_sub(1)?;
        let a = *self.pts.get(j)?;
        let Some(b) = self.pts.get(after) else { return Some(a) };
        let (_, azimuth, _) = rustgis_geom::wgs84_inverse(a, *b);
        let at = rustgis_geom::wgs84_direct(a, azimuth, x - *self.dist.get(j)?).0;
        at.is_finite().then_some(at)
    }

    /// The segment from `a` to `b` metres from the outlet.
    fn segment(&self, kind: &'static str, a: f64, b: f64) -> Option<Row> {
        let ((dn, dn_bridged), (up, up_bridged)) = (self.height(a)?, self.height(b)?);
        // The vertices strictly between `a` and `b`, found in the sorted distances, so the line is
        // allocated once at its size.
        let (from, to) = (self.dist.partition_point(|d| *d <= a), self.dist.partition_point(|d| *d < b));
        let inside = self.pts.get(from..to.max(from)).unwrap_or(&[]);
        let mut line = Vec::with_capacity(inside.len() + 2);
        line.push(self.at(a)?);
        line.extend_from_slice(inside);
        line.push(self.at(b)?);
        Some(Row { kind, line, along: [a, b], length: b - a, up, dn, bridged: dn_bridged || up_bridged })
    }

    fn values_of(
        &self,
        zm: &Zm,
        row: &Row,
        said: &mut crate::heights::Between,
        source: &mut crate::heights::RowValues<'_>,
    ) -> Result<Zm, String> {
        const TOOL: &str = "Flowpath Characteristics";
        let [a, b] = row.along;
        let index = |i| if self.reversed { self.pts.len() - 1 - i } else { i };
        let mut end = |x: f64, said: &mut crate::heights::Between| -> Result<[f64; 2], String> {
            let after = self.dist.partition_point(|d| *d <= x);
            let j = after.checked_sub(1).ok_or_else(|| crate::heights::misplaced(TOOL))?;
            let start = *self.dist.get(j).ok_or_else(|| crate::heights::misplaced(TOOL))?;
            let (next, fraction) = match self.dist.get(after) {
                Some(&next) if next > start => (after, (x - start) / (next - start)),
                _ => (j, 0.0),
            };
            source.read([index(j), index(next)], fraction);
            crate::heights::between_values(zm, [index(j), index(next)], fraction, said).ok_or_else(|| crate::heights::misplaced(TOOL))
        };
        let start = end(a, said)?;
        let finish = end(b, said)?;
        let mut taken = crate::heights::Taken::like(zm);
        taken.take_values(start, TOOL)?;
        let from = self.dist.partition_point(|d| *d <= a);
        let to = self.dist.partition_point(|d| *d < b).max(from);
        for i in from..to {
            if i.is_multiple_of(4096) {
                crate::control::check()?;
            }
            let i = index(i);
            source.read([i, i], 0.0);
            taken.take(Some(zm), i..i + 1, false, TOOL)?;
        }
        taken.take_values(finish, TOOL)?;
        taken.zm(TOOL)
    }

    /// How far from the outlet the line comes nearest `c`, on the geodesics `at` cuts along.
    /// Each segment's least distance to `c` is at least half of (its ends' distances to `c` less
    /// its length), so the segments are searched from the lowest such bound up, until the bound
    /// passes the nearest place found: the answer is the nearest over every segment, not one
    /// chosen in a plane, where a long segment's bow away from its parallel would mislead.
    fn nearest(&self, c: Coord) -> Option<f64> {
        let to_c: Vec<f64> = self.pts.iter().map(|p| rustgis_geom::wgs84_distance_m(c, *p)).collect();
        // The nearest vertex is the first answer to beat.
        let mut best =
            to_c.iter().zip(&self.dist).filter(|(f, _)| f.is_finite()).map(|(f, d)| (*f, *d)).min_by(|p, q| p.0.total_cmp(&q.0))?;
        let mut bounds: Vec<(f64, usize)> = (0..self.pts.len().saturating_sub(1))
            .filter_map(|j| {
                let len = self.dist.get(j + 1)? - self.dist.get(j)?;
                let bound = ((to_c.get(j)? + to_c.get(j + 1)? - len) / 2.0).max(0.0);
                bound.is_finite().then_some((bound, j))
            })
            .collect();
        bounds.sort_by(|p, q| p.0.total_cmp(&q.0));
        for (bound, j) in bounds {
            if bound >= best.0 {
                break;
            }
            if let Some((f, x)) = self.nearest_on(j, c).filter(|(f, _)| *f < best.0) {
                best = (f, self.dist.get(j)? + x);
            }
        }
        Some(best.1)
    }

    /// The least distance to `c` along segment `j`'s geodesic and how far along it that is, by a
    /// bounded golden-section search (the distance has one least along a segment) and its ends.
    fn nearest_on(&self, j: usize, c: Coord) -> Option<(f64, f64)> {
        let (a, b) = (*self.pts.get(j)?, *self.pts.get(j + 1)?);
        let (len, azimuth, _) = rustgis_geom::wgs84_inverse(a, b);
        let from = |x: f64| rustgis_geom::wgs84_distance_m(c, rustgis_geom::wgs84_direct(a, azimuth, x).0);
        // 80 rounds shrink the span by 1e-17, far past the metre.
        let (mut lo, mut hi) = (0.0, len);
        let g = (5f64.sqrt() - 1.0) / 2.0;
        let (mut x1, mut x2) = (hi - g * (hi - lo), lo + g * (hi - lo));
        let (mut f1, mut f2) = (from(x1), from(x2));
        for _ in 0..80 {
            if f1 < f2 {
                hi = x2;
                (x2, f2) = (x1, f1);
                x1 = hi - g * (hi - lo);
                f1 = from(x1);
            } else {
                lo = x1;
                (x1, f1) = (x2, f2);
                x2 = lo + g * (hi - lo);
                f2 = from(x2);
            }
        }
        // An end of the segment can be nearer than the least inside it.
        [(lo + hi) / 2.0, 0.0, len].into_iter().map(|x| (from(x), x)).filter(|(f, _)| f.is_finite()).min_by(|p, q| p.0.total_cmp(&q.0))
    }

    /// The segments of this flowpath, with the basin that holds its midpoint when there are any.
    fn rows(&self, basins: Option<&Basins>, tally: &mut Tally) -> Vec<Row> {
        let length = self.length();
        let mut rows = Vec::new();
        let mut take = |row: Option<Row>, tally: &mut Tally| match row {
            Some(row) => {
                tally.rising += usize::from(row.up <= row.dn);
                tally.bridged += usize::from(row.bridged);
                rows.push(row);
            }
            None => tally.no_height += 1,
        };
        take(self.segment("longest", 0.0, length), tally);
        take(self.segment("10-85", 0.10 * length, 0.85 * length), tally);
        if let Some(basins) = basins {
            let centroid = self.at(length / 2.0).and_then(|m| basins.centroid_holding(m));
            match centroid.and_then(|c| self.nearest(c)).filter(|at| *at > 0.0) {
                Some(at) => take(self.segment("centroidal", 0.0, at.min(length)), tally),
                None => tally.no_centroidal += 1,
            }
        }
        rows
    }
}

/// A polygon geometry as a shape in longitude and latitude, as it is held: not in the analysis
/// plane `convert::to_multipolygon` makes, where the centroid would be a Mercator one.
fn shape(g: &Geometry) -> Option<geo::MultiPolygon<f64>> {
    let Geometry::Polygon(polys) = g else { return None };
    let ring = |r: &Vec<Coord>| geo::LineString::from(r.iter().map(|c| (c.x, c.y)).collect::<Vec<_>>());
    Some(geo::MultiPolygon::new(
        polys
            .iter()
            .filter_map(|rings| {
                let mut it = rings.iter();
                Some(geo::Polygon::new(ring(it.next()?), it.map(ring).collect()))
            })
            .collect(),
    ))
}

/// The basins of a polygon layer's selected rows, with a look at Cancel between them, and how many
/// were left out for having no geometry or a coordinate that isn't a number.
fn basins_of<'a>(inp: &dyn Inputs, p: &Json, ds: &'a Dataset) -> Result<(Basins<'a>, usize), String> {
    let (mut list, mut skipped) = (Vec::new(), 0usize);
    for row in selected_rows(inp.selection(s(p, "basins")), ds.features.len()) {
        crate::control::check()?;
        let Some(g) = ds.features.row(row).and_then(|f| f.geometry()) else {
            skipped += 1;
            continue;
        };
        let Some(shape) = shape(&g).filter(|_| !polygon_not_finite(&g)) else {
            skipped += 1;
            continue;
        };
        let extent = g.extent();
        let centroid = shape.centroid().map(|c| Coord::new(c.x(), c.y())).filter(|_| extent.max_x - extent.min_x <= MAX_SPAN_DEG);
        list.push(Basin { row, extent, centroid });
    }
    Ok((Basins { ds, list }, skipped))
}

/// Bytes the written rows keep, at most: for a flowpath of `vertices` points, its three rows' lines
/// (each cut adds two points to the vertices between) and their fields and rows' headers.
fn retained_bytes(flowpaths: usize, vertices: usize, rows: usize) -> u64 {
    const POINT: u64 = std::mem::size_of::<Coord>() as u64;
    const PER_ROW: u64 = 512;
    let rows = rows as u64;
    (vertices as u64)
        .saturating_add((flowpaths as u64).saturating_mul(2))
        .saturating_mul(POINT)
        .saturating_mul(rows)
        .saturating_add((flowpaths as u64).saturating_mul(rows).saturating_mul(PER_ROW))
}

/// Refuses a run whose rows would keep more than `limit` bytes (what the computer can give now,
/// `memory::planned`), with a way out.
fn within_budget(bytes: u64, limit: usize) -> Result<(), String> {
    if bytes > limit as u64 {
        return Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
            "the segments of these flowpaths would take {} MB, more than this computer can give now: select fewer flowpaths, or split the layer",
            bytes >> 20
        )));
    }
    Ok(())
}

/// Measures the flowpaths of a line layer on a band of an elevation model.
pub(super) fn run(inp: &dyn Inputs, p: &Json) -> Result<ToolResult, String> {
    if s(p, "flowpath").is_empty() {
        return Err("choose a flowpath layer".into());
    }
    let ds = input(inp, p, "flowpath")?;
    if ds.geometry_type != GeometryType::Polyline {
        return Err(format!("layer '{}' is {} data; Flowpath Characteristics needs line geometries", ds.name, ds.geometry_type.label()));
    }
    let raster = s(p, "input");
    if raster.is_empty() {
        return Err("choose an elevation raster".into());
    }
    let r = inp.raster(raster).ok_or_else(|| format!("no raster layer named '{raster}'"))?.raster;
    r.require_coordinates_coded()?;
    let bands = zonal_bands(p.get("band").unwrap_or(&Json::Null), r.band_count())?;
    let [band] = bands.as_slice() else { return Err("choose one band of elevations".into()) };
    if p.get("basins").is_some_and(|v| !v.is_string() && !v.is_null()) {
        return Err("basins must be the name of a polygon layer".into());
    }
    let basins = if s(p, "basins").trim().is_empty() {
        None
    } else {
        let b = input(inp, p, "basins")?;
        if b.geometry_type != GeometryType::Polygon {
            return Err(format!(
                "Basins layer '{}' is {} data; Flowpath Characteristics needs polygon geometries",
                b.name,
                b.geometry_type.label()
            ));
        }
        Some(basins_of(inp, p, b)?)
    };
    let (basins, skipped_basins) = match basins {
        Some((b, skipped)) => (Some(b), skipped),
        None => (None, 0),
    };

    let target = rows(inp, p, "flowpath", ds);
    // The rows' lines are kept until they are written: plan them before measuring, refuse past it.
    let (mut vertices, mut longest, mut value_bytes) = (0usize, 0usize, 0u64);
    let segments = 2 + usize::from(basins.is_some());
    for (k, &i) in target.iter().enumerate() {
        if k.is_multiple_of(4096) {
            crate::control::check()?;
        }
        let Some(row) = ds.features.row(i) else { continue };
        let n = row.coord_count();
        vertices = vertices.saturating_add(n);
        longest = longest.max(n);
        if row.has_zm() {
            value_bytes =
                value_bytes.saturating_add(crate::heights::bytes(row.zm().as_deref(), n.saturating_add(2)).saturating_mul(segments as u64));
        }
    }
    // The basin index (row, extent and centroid of each basin) is held for the run too.
    let index = basins.as_ref().map_or(0, |b| b.list.len()).saturating_mul(size_of::<Basin>()) as u64;
    within_budget(
        retained_bytes(target.len(), vertices, segments).saturating_add(index).saturating_add(value_bytes),
        rustgis_data::memory::planned(256 << 20, usize::MAX, 1),
    )?;
    crate::control::begin(target.len());
    // A flowpath being measured holds its vertices, heights, distances and the centroid search's
    // bounds on its thread: as many threads as the scratch budget holds for the longest one.
    let threads = crate::parallel::threads_for_scratch(target.len(), 256, longest.saturating_mul(SCRATCH_PER_VERTEX));
    let measured = crate::parallel::try_map_on(
        &target,
        threads,
        || (),
        |_, _, &i| {
            let mut tally = Tally::default();
            let source = ds.features.row(i);
            let profile = source.and_then(|f| f.geometry()).and_then(|g| Profile::new(&g, r, *band));
            let mut said = crate::heights::Between::default();
            let mut kept = crate::heights::RowValues::new(ds);
            kept.of(i, "Flowpath Characteristics")?;
            let (rows, values) = match profile {
                Some(profile) => {
                    let rows = profile.rows(basins.as_ref(), &mut tally);
                    let values = source
                        .and_then(|f| f.zm())
                        .map(|zm| rows.iter().map(|row| profile.values_of(&zm, row, &mut said, &mut kept)).collect::<Result<Vec<_>, _>>())
                        .transpose()?;
                    (rows, values)
                }
                None => {
                    tally.unusable += 1;
                    (Vec::new(), None)
                }
            };
            Ok::<_, String>((i, rows, values, tally, (said, kept.lost())))
        },
    )?;
    crate::control::finish();

    let fields = vec![
        Field::new("source", FieldType::Integer),
        Field::new("kind", FieldType::Text),
        Field::new("LENGTH", FieldType::Double),
        Field::new("UP_ELEV", FieldType::Double),
        Field::new("DN_ELEV", FieldType::Double),
        Field::new("AVG_SLOPE", FieldType::Double),
    ];
    let mut out = Dataset::new(out_name(p, format!("{}_Flowpaths", ds.name)), GeometryType::Polyline, fields);
    let mut total = Tally::default();
    let (mut flowpaths, mut written) = (0usize, 0usize);
    let mut ordinates = crate::heights::Between::default();
    let (mut without_output, mut repeats) = (0usize, 0usize);
    for (i, rows, values, t, (said, lost)) in measured {
        repeats += lost;
        without_output += usize::from(rows.is_empty() && ds.features.row(i).is_some_and(|row| row.has_zm()));
        ordinates.interpolated += said.interpolated;
        ordinates.missing += said.missing;
        let mut values = values.into_iter().flatten();
        crate::control::check()?;
        total.unusable += t.unusable;
        total.no_height += t.no_height;
        total.no_centroidal += t.no_centroidal;
        total.rising += t.rising;
        total.bridged += t.bridged;
        flowpaths += usize::from(!rows.is_empty());
        for row in rows {
            written += 1;
            let made = crate::heights::shape(Geometry::Line(vec![row.line]), values.next(), "Flowpath Characteristics")?;
            out.try_push_next_shape(
                made,
                vec![
                    Value::Int(i as i64 + 1),
                    Value::Text(row.kind.into()),
                    Value::Float(row.length),
                    Value::Float(row.up),
                    Value::Float(row.dn),
                    Value::Float((row.up - row.dn) / row.length * 100.0),
                ],
            )
            .map_err(|e| crate::heights::no_memory("Flowpath Characteristics", &e))?;
        }
    }
    let mut losses: Vec<_> = crate::heights::Between { missing: 0, ..ordinates }.loss("Flowpath Characteristics").into_iter().collect();
    if ordinates.missing > 0 || without_output > 0 || repeats > 0 {
        let missing = (ordinates.missing > 0)
            .then(|| format!("{} point(s) lack a height or measure because an endpoint has none", ordinates.missing));
        let removed = (without_output > 0).then(|| format!("{without_output} flowpath(s) with Z or M values had no usable segments"));
        let text = missing.into_iter().chain(removed).chain(crate::heights::repeats_text(repeats)).collect::<Vec<_>>().join("; ");
        losses.push(LossMessage { code: LossCode::DroppedZm, text: format!("Flowpath Characteristics: {text}") });
    }
    let mut lost = |count: usize, text: String| {
        if count > 0 {
            losses.push(LossMessage { code: LossCode::DroppedFeature, text });
        }
    };
    lost(
        total.unusable,
        format!(
            "{} flowpath(s) were left out: not a single line of two or more points, wider than 180° of longitude, with no length, with fewer than two points on the elevation model, or with the same height at both ends",
            total.unusable
        ),
    );
    lost(
        total.no_height,
        format!("{} segment(s) were left out because a height they need is off the elevation model or no-data", total.no_height),
    );
    lost(
        total.no_centroidal,
        format!(
            "{} flowpath(s) have no centroidal flowpath: no basin holds their midpoint, the basin's centroid can't be placed, or the point nearest it is the outlet",
            total.no_centroidal
        ),
    );
    lost(skipped_basins, format!("{skipped_basins} basin(s) were left out: no geometry, or a coordinate that isn't a number"));
    if written == 0 {
        let why: Vec<&str> = losses.iter().map(|l| l.text.as_str()).collect();
        return Err(format!("no flowpath of '{}' could be measured: {}", ds.name, why.join("; ")));
    }
    let mut messages = vec![format!(
        "Measured {flowpaths} flowpath(s) of '{}' on band {} of '{raster}': {written} segment(s) written. Lengths are geodesic on the WGS 84 ellipsoid, heights are read as metres from the cell under each vertex, and AVG_SLOPE is the fall over the length in percent",
        ds.name,
        band + 1
    )];
    if total.rising > 0 {
        messages.push(format!("{} flowpath segment(s) don't fall from their upstream to their downstream end (AVG_SLOPE is 0 or negative): fill the elevation model's depressions first", total.rising));
    }
    if total.bridged > 0 {
        losses.push(LossMessage {
            code: LossCode::ApproximatedNoDataGap,
            text: format!(
                "{} segment(s) have an end whose height was interpolated across no-data cells of '{raster}', from the nearest vertices with a height on either side",
                total.bridged
            ),
        });
    }
    if let Some((fw, fh)) = r.overview {
        losses.push(LossMessage {
            code: LossCode::ApproximatedOverview,
            text: format!(
                "'{raster}' is held as an overview of its file ({} × {} of its {fw} × {fh} cells): a vertex's height is read from a coarser cell than at full resolution",
                r.width, r.height
            ),
        });
    }
    Ok(ToolResult { findings: None, output: Output::Layer(out), messages, losses })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_data::raster::{ColorHint, Crs, GeoTransform};

    struct Layers(Dataset, Raster);

    impl Inputs for Layers {
        fn dataset(&self, name: &str) -> Option<&Dataset> {
            (name == "fp").then_some(&self.0)
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, name: &str) -> Option<crate::RasterInput<'_>> {
            (name == "dem").then_some(crate::RasterInput { raster: &self.1, path: None, embedded: None, header_only: false })
        }
    }

    /// 11 columns of 0.001° on the equator's row, each `z(col)`; no-data is -9999.
    fn dem(z: impl Fn(u32) -> f32) -> Raster {
        let transform = GeoTransform { origin_x: 0.0, origin_y: 0.0005, pixel_width: 0.001, pixel_height: -0.001 };
        Raster::new("dem", 11, 1, vec![(0..11).map(z).collect()], transform, Crs::Epsg(4326), Some(-9999.), ColorHint::Gray, "Float32")
            .unwrap()
    }

    /// A line over the cell centres of columns 0 to 10 (head first), and the given other features.
    fn flowpaths(others: Vec<Geometry>) -> Dataset {
        let line: Vec<Coord> = (0..11).map(|k| Coord::new(0.0005 + 0.001 * f64::from(k), 0.0)).collect();
        let mut ds = Dataset::new("fp", GeometryType::Polyline, vec![]);
        for g in std::iter::once(Geometry::Line(vec![line])).chain(others) {
            ds.push_next(Some(g), vec![]);
        }
        ds
    }

    fn run_on_layers(l: &Layers) -> Result<ToolResult, String> {
        run(l, &serde_json::json!({"flowpath": "fp", "input": "dem"}))
    }

    fn texts(r: &ToolResult) -> Vec<&str> {
        r.losses.iter().map(|l| l.text.as_str()).collect()
    }

    #[test]
    fn what_cannot_be_measured_is_left_out_and_counted() {
        let at = |x: f64| Coord::new(x, 0.0);
        let others = vec![
            Geometry::Line(vec![vec![at(0.0005)]]),
            Geometry::Line(vec![vec![at(0.0005), at(0.0035)], vec![at(0.0045), at(0.0055)]]),
            Geometry::Line(vec![vec![at(0.0005), Coord::new(f64::NAN, 0.0)]]),
            Geometry::Line(vec![vec![at(0.0045), at(0.0045)]]),
            Geometry::Line(vec![vec![at(-170.0), at(170.0)]]),
            Geometry::Point(at(0.0)),
        ];
        let r = run_on_layers(&Layers(flowpaths(others), dem(|c| 100.0 - c as f32))).unwrap();
        assert_eq!(r.losses.len(), 1, "{:?}", texts(&r));
        assert!(r.losses[0].text.starts_with("6 flowpath(s) were left out: not a single line"), "{:?}", texts(&r));
        assert!(r.messages[0].starts_with("Measured 1 flowpath(s) of 'fp' on band 1 of 'dem': 2 segment(s) written."), "{:?}", r.messages);
        // A clean layer says nothing of the sort, and the profile falls, so there is no notice.
        let clean = run_on_layers(&Layers(flowpaths(vec![]), dem(|c| 100.0 - c as f32))).unwrap();
        assert!(clean.losses.is_empty() && clean.messages.len() == 1, "{:?} {:?}", clean.losses, clean.messages);
    }

    /// The world in 1° cells on the equator's row, a short flowpath beside one from -170° to 170°
    /// (both ends on the model, at different heights), and basins: one around the short flowpath
    /// and one spanning -170° to 170°. The wide ones are 20° apart across the antimeridian, so
    /// without the 180° guard they would be measured the short way round.
    struct World(Dataset, Dataset, Raster);

    impl Inputs for World {
        fn dataset(&self, name: &str) -> Option<&Dataset> {
            match name {
                "fp" => Some(&self.0),
                "b" => Some(&self.1),
                _ => None,
            }
        }
        fn selection(&self, _: &str) -> &[usize] {
            &[]
        }
        fn raster(&self, name: &str) -> Option<crate::RasterInput<'_>> {
            (name == "dem").then_some(crate::RasterInput { raster: &self.2, path: None, embedded: None, header_only: false })
        }
    }

    fn world(basin_x: (f64, f64)) -> World {
        let transform = GeoTransform { origin_x: -180.0, origin_y: 0.5, pixel_width: 1.0, pixel_height: -1.0 };
        let dem = Raster::new(
            "dem",
            360,
            1,
            vec![(0..360).map(|c| 100.0 - c as f32 / 4.0).collect()],
            transform,
            Crs::Epsg(4326),
            Some(-9999.),
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let mut fp = Dataset::new("fp", GeometryType::Polyline, vec![]);
        for (a, b) in [(0.5, 5.5), (-169.5, 169.5)] {
            fp.push_next(Some(Geometry::Line(vec![vec![Coord::new(a, 0.0), Coord::new(b, 0.0)]])), vec![]);
        }
        let (x0, x1) = basin_x;
        let ring = [(x0, -5.0), (x1, -5.0), (x1, 5.0), (x0, 5.0), (x0, -5.0)].map(|(x, y)| Coord::new(x, y));
        let mut b = Dataset::new("b", GeometryType::Polygon, vec![]);
        b.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![]);
        World(fp, b, dem)
    }

    #[test]
    fn a_flowpath_or_basin_across_the_antimeridian_is_left_out_and_counted() {
        // The line from -169.5 to 169.5 is on the model but wider than 180°: left out, counted.
        let r = run(&world((-3.0, 8.0)), &serde_json::json!({"flowpath": "fp", "input": "dem"})).unwrap();
        assert_eq!(texts(&r).len(), 1, "{:?}", texts(&r));
        assert!(texts(&r)[0].starts_with("1 flowpath(s) were left out: not a single line"), "{:?}", texts(&r));
        assert!(r.messages[0].starts_with("Measured 1 flowpath(s) of 'fp'"), "{:?}", r.messages);
        // A basin 340° wide holds the short flowpath's midpoint, but its centroid can't be placed.
        let r = run(&world((-170.0, 170.0)), &serde_json::json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
        assert_eq!(texts(&r).len(), 2, "{:?}", texts(&r));
        assert!(texts(&r)[1].starts_with("1 flowpath(s) have no centroidal flowpath"), "{:?}", texts(&r));
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        assert_eq!(out.features.len(), 2, "longest and 10-85 only");
        // A narrow basin gives the centroidal row, with nothing said of it.
        let r = run(&world((-3.0, 8.0)), &serde_json::json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
        assert_eq!(texts(&r).len(), 1, "{:?}", texts(&r));
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        assert_eq!(out.features.len(), 3);
    }

    /// A flowpath whose nearer leg to the centroid isn't the nearest in a lon/lat plane: the long
    /// first leg bows north toward the centroid, the last leg runs nearer it on the map. The
    /// centroidal row ends on the first leg, at the centroid, not ~5.5 km away on the last one.
    #[test]
    fn the_centroidal_cut_takes_the_leg_nearest_on_the_ellipsoid() {
        let transform = GeoTransform { origin_x: -1.0, origin_y: 61.0, pixel_width: 0.01, pixel_height: -0.01 };
        let cells = (0..200u32).flat_map(|row| (0..1200u32).map(move |col| col as f32 + 10.0 * (200.0 - row as f32))).collect();
        let dem = Raster::new("dem", 1200, 200, vec![cells], transform, Crs::Epsg(4326), Some(-9999.), ColorHint::Gray, "Float32").unwrap();
        let line = [(0.0, 60.0), (10.0, 60.0), (10.0, 60.05), (0.0, 60.05)].map(|(x, y)| Coord::new(x, y));
        let mut fp = Dataset::new("fp", GeometryType::Polyline, vec![]);
        fp.push_next(Some(Geometry::Line(vec![line.to_vec()])), vec![]);
        let centroid = Coord::new(5.0, 60.094657);
        let (y0, y1) = (centroid.y - 0.5, centroid.y + 0.5);
        let ring = [(-1.0, y0), (11.0, y0), (11.0, y1), (-1.0, y1), (-1.0, y0)].map(|(x, y)| Coord::new(x, y));
        let mut b = Dataset::new("b", GeometryType::Polygon, vec![]);
        b.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![]);
        let r = run(&World(fp, b, dem), &serde_json::json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        let rows: Vec<&Geometry> = out.features.iter().filter_map(|f| f.geometry.as_ref()).collect();
        let Some(Geometry::Line(parts)) = rows.get(2) else { panic!("the centroidal row: {:?}", texts(&r)) };
        let Some(line) = parts.first() else { panic!("a line") };
        let Some(end) = line.last() else { panic!("a point") };
        let off = rustgis_geom::wgs84_distance_m(*end, centroid);
        assert!(off < 100.0, "the cut is {off} m from the centroid: {end:?}");
        assert_eq!(line.len(), 2, "the outlet and the cut on the first leg: {line:?}");
    }

    /// A `basins` value that isn't a layer name is refused, not read as no basins.
    #[test]
    fn basins_that_are_not_a_name_are_refused() {
        let l = Layers(flowpaths(vec![]), dem(|c| 100.0 - c as f32));
        let e = run(&l, &serde_json::json!({"flowpath": "fp", "input": "dem", "basins": 3})).unwrap_err();
        assert!(e.contains("basins must be the name"), "{e}");
    }

    /// A basin with no geometry is left out and counted; the others are still used.
    #[test]
    fn a_basin_without_geometry_is_counted() {
        let mut w = world((-3.0, 8.0));
        w.1.push_next(None, vec![]);
        let r = run(&w, &serde_json::json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
        let said: Vec<_> = r.losses.iter().filter(|l| l.text.starts_with("1 basin(s) were left out")).collect();
        assert_eq!(said.len(), 1, "{:?}", texts(&r));
        assert_eq!(said[0].code, LossCode::DroppedFeature);
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        assert_eq!(out.features.len(), 3, "the other basin still gives the centroidal row");
    }

    /// Heights read from an overview are said as a loss; at full resolution nothing is said.
    #[test]
    fn heights_from_an_overview_are_a_loss() {
        let mut coarse = dem(|c| 100.0 - c as f32);
        coarse.overview = Some((22, 2));
        let r = run_on_layers(&Layers(flowpaths(vec![]), coarse)).unwrap();
        assert!(r.losses.iter().any(|l| l.code == LossCode::ApproximatedOverview), "{:?}", texts(&r));
        let clean = run_on_layers(&Layers(flowpaths(vec![]), dem(|c| 100.0 - c as f32))).unwrap();
        assert!(clean.losses.is_empty(), "{:?}", texts(&clean));
    }

    /// A sparse flowpath far from the equator: the geodesic distance to a point on it and the place
    /// that distance cuts the line at agree (#3084), so the centroidal row ends on the centroid and
    /// its LENGTH is the length of its own geometry.
    #[test]
    fn the_centroidal_cut_lands_on_the_centroid_and_its_length_matches_its_line() {
        let transform = GeoTransform { origin_x: -1.0, origin_y: 61.0, pixel_width: 1.0, pixel_height: -1.0 };
        let cells = (0..12).flat_map(|row| [row as f32 * 10.0; 2]).collect();
        let dem = Raster::new("dem", 2, 12, vec![cells], transform, Crs::Epsg(4326), Some(-9999.), ColorHint::Gray, "Float32").unwrap();
        let mut fp = Dataset::new("fp", GeometryType::Polyline, vec![]);
        fp.push_next(Some(Geometry::Line(vec![vec![Coord::new(0.0, 50.0), Coord::new(0.0, 60.0)]])), vec![]);
        let ring = [(-1.0, 49.0), (1.0, 49.0), (1.0, 61.0), (-1.0, 61.0), (-1.0, 49.0)].map(|(x, y)| Coord::new(x, y));
        let mut b = Dataset::new("b", GeometryType::Polygon, vec![]);
        b.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![]);
        let r = run(&World(fp, b, dem), &serde_json::json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        let lines: Vec<(Vec<Coord>, f64)> = out
            .features
            .iter()
            .filter_map(|f| match (&f.geometry, f.attrs.get(2)) {
                (Some(Geometry::Line(parts)), Some(Value::Float(len))) => Some((parts.first()?.clone(), *len)),
                _ => None,
            })
            .collect();
        assert_eq!(lines.len(), 3, "{:?}", texts(&r));
        // Every row's LENGTH is the length of its geometry on the ellipsoid, the cuts included.
        for (line, len) in &lines {
            let got = rustgis_geom::wgs84_length_m(line);
            assert!((got - len).abs() < 1.0, "LENGTH {len} but the line measures {got}");
        }
        // The outlet is the north end; the centroidal row ends on the centroid (0, 55).
        let Some((line, _)) = lines.get(2) else { panic!("the centroidal row") };
        let Some(end) = line.last() else { panic!("a point") };
        let off = rustgis_geom::wgs84_distance_m(*end, Coord::new(0.0, 55.0));
        assert!(off < 1.0, "the cut is {off} m from the centroid: {end:?}");
    }

    /// A long east-west flowpath at 60°N, a geodesic that bows away from the parallel: the cuts of
    /// its rows sit on that geodesic, so each row's LENGTH is the length of its own geometry.
    #[test]
    fn the_cuts_of_a_long_segment_are_on_its_geodesic() {
        let transform = GeoTransform { origin_x: -1.0, origin_y: 60.5, pixel_width: 1.0, pixel_height: -1.0 };
        let dem = Raster::new(
            "dem",
            12,
            1,
            vec![(0..12).map(|c| c as f32 * 10.0).collect()],
            transform,
            Crs::Epsg(4326),
            Some(-9999.),
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let mut fp = Dataset::new("fp", GeometryType::Polyline, vec![]);
        fp.push_next(Some(Geometry::Line(vec![vec![Coord::new(0.0, 60.0), Coord::new(10.0, 60.0)]])), vec![]);
        let r = run_on_layers(&Layers(fp, dem)).unwrap();
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        assert_eq!(out.features.len(), 2, "{:?}", texts(&r));
        for f in out.features.iter() {
            let (Some(Geometry::Line(parts)), Some(Value::Float(len))) = (&f.geometry, f.attrs.get(2)) else { panic!("a line") };
            let got = rustgis_geom::wgs84_length_m(parts.first().map_or(&[], |l| l.as_slice()));
            assert!((got - len).abs() < 1.0, "LENGTH {len} but the line measures {got}");
        }
    }

    /// A centroid on the geodesic of a long segment, which bows away from its parallel: the
    /// centroidal row ends on the centroid, not on the straight lon/lat chord's foot, ~199 m away.
    #[test]
    fn the_centroidal_cut_of_a_curved_segment_lands_on_the_geodesic() {
        let transform = GeoTransform { origin_x: -1.0, origin_y: 60.5, pixel_width: 1.0, pixel_height: -1.0 };
        let dem = Raster::new(
            "dem",
            12,
            1,
            vec![(0..12).map(|c| c as f32 * 10.0).collect()],
            transform,
            Crs::Epsg(4326),
            Some(-9999.),
            ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        let (a, b) = (Coord::new(0.0, 60.0), Coord::new(10.0, 60.0));
        let (len, azimuth, _) = rustgis_geom::wgs84_inverse(a, b);
        let mid = rustgis_geom::wgs84_direct(a, azimuth, len / 2.0).0;
        let mut fp = Dataset::new("fp", GeometryType::Polyline, vec![]);
        fp.push_next(Some(Geometry::Line(vec![vec![a, b]])), vec![]);
        let ring = [
            (mid.x - 1.0, mid.y - 1.0),
            (mid.x + 1.0, mid.y - 1.0),
            (mid.x + 1.0, mid.y + 1.0),
            (mid.x - 1.0, mid.y + 1.0),
            (mid.x - 1.0, mid.y - 1.0),
        ]
        .map(|(x, y)| Coord::new(x, y));
        let mut basin = Dataset::new("b", GeometryType::Polygon, vec![]);
        basin.push_next(Some(Geometry::Polygon(vec![vec![ring.to_vec()]])), vec![]);
        let r = run(&World(fp, basin, dem), &serde_json::json!({"flowpath": "fp", "input": "dem", "basins": "b"})).unwrap();
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        let rows: Vec<&Geometry> = out.features.iter().filter_map(|f| f.geometry.as_ref()).collect();
        let Some(Geometry::Line(parts)) = rows.get(2) else { panic!("the centroidal row: {:?}", texts(&r)) };
        let Some(end) = parts.first().and_then(|l| l.last()) else { panic!("a point") };
        let off = rustgis_geom::wgs84_distance_m(*end, mid);
        assert!(off < 1.0, "the cut is {off} m from the centroid: {end:?} not {mid:?}");
    }

    /// Rows are refused before they are measured when they would keep more than the budget, and
    /// the way out is named; within it nothing is said.
    #[test]
    fn a_run_whose_rows_would_outgrow_the_budget_is_refused() {
        let bytes = retained_bytes(100_000, 10_000_000, 3);
        assert!(bytes > 400 << 20, "{bytes}");
        let e = within_budget(bytes, 256 << 20).unwrap_err();
        assert_eq!(rustgis_data::error::ErrorCode::from_message(&e), Some(rustgis_data::error::ErrorCode::MemoryBudgetExceeded));
        assert!(e.contains("select fewer flowpaths"), "{e}");
        assert!(within_budget(retained_bytes(10, 1000, 3), 256 << 20).is_ok());
    }

    #[test]
    fn a_height_off_the_model_drops_its_segment_and_a_level_stretch_is_said() {
        // No-data at 10% of the way (the vertex of column 9 from the outlet, column 1 from the head).
        let r = run_on_layers(&Layers(flowpaths(vec![]), dem(|c| if c == 9 { -9999.0 } else { 100.0 - c as f32 }))).unwrap();
        // The no-data vertex is bridged by its neighbours, so the heights there are still read,
        // and the 10-85 row, whose downstream end is there, is said as approximated.
        assert_eq!(r.losses.len(), 1, "{:?}", texts(&r));
        assert_eq!(r.losses[0].code, LossCode::ApproximatedNoDataGap);
        assert!(r.losses[0].text.starts_with("1 segment(s) have an end whose height was interpolated"), "{:?}", texts(&r));
        let Output::Layer(out) = &r.output else { panic!("a layer") };
        assert_eq!(out.features.len(), 2);
        // A no-data vertex inside a row, away from its ends, approximates neither end.
        let r = run_on_layers(&Layers(flowpaths(vec![]), dem(|c| if c == 5 { -9999.0 } else { 100.0 - c as f32 }))).unwrap();
        assert!(r.losses.is_empty(), "{:?}", texts(&r));
        // No-data at the outlet end: the segments that start there can't be measured.
        let r = run_on_layers(&Layers(flowpaths(vec![]), dem(|c| if c == 10 { -9999.0 } else { 100.0 - c as f32 }))).unwrap();
        assert_eq!(texts(&r), ["1 segment(s) were left out because a height they need is off the elevation model or no-data"]);
        // A rising stretch at the 10-85 ends, where the model isn't filled: written, and said.
        let r = run_on_layers(&Layers(flowpaths(vec![]), dem(|c| if c == 0 || c == 10 { 100.0 - c as f32 } else { 50.0 }))).unwrap();
        assert!(r.messages.iter().any(|m| m.starts_with("1 flowpath segment(s) don't fall")), "{:?}", r.messages);
    }

    #[test]
    fn the_inputs_are_checked() {
        let l = Layers(flowpaths(vec![]), dem(|c| 100.0 - c as f32));
        for (p, says) in [
            (serde_json::json!({}), "choose a flowpath layer"),
            (serde_json::json!({"flowpath": "fp"}), "choose an elevation raster"),
            (serde_json::json!({"flowpath": "fp", "input": "x"}), "no raster layer named 'x'"),
            (serde_json::json!({"flowpath": "fp", "input": "dem", "band": 2}), "band"),
            (serde_json::json!({"flowpath": "fp", "input": "dem", "basins": "nope"}), "no layer named 'nope'"),
            (serde_json::json!({"flowpath": "fp", "input": "dem", "basins": "fp"}), "needs polygon geometries"),
        ] {
            assert!(run(&l, &p).unwrap_err().contains(says), "{p}");
        }
    }
}
