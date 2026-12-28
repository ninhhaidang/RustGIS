//! The parts of a profile's section line that lie over a layer's polygons (#5194), each with the
//! colour the layer draws its polygon and its label.

use rustgis_data::{Geometry, GeometryType};
use rustgis_map::layout::ProfileFills;

use super::*;

/// The most places a section crosses its polygons' outlines before they aren't read further.
const MAX_CROSSINGS: usize = 100_000;
/// How many pieces of the line are boxed together, so most sides are set aside at once.
const CHUNK: usize = 32;
/// The most characters of a part's label.
const MAX_LABEL: usize = 100;

/// A stretch of a section line over a polygon: from and to (metres from A), the colour the layer
/// draws that polygon, and its label.
#[derive(Clone, Debug, PartialEq)]
pub struct Band {
    pub from: f64,
    pub to: f64,
    pub colour: Rgba,
    pub label: String,
}

/// What a profile's `fills` give under its curve.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Split {
    /// Along the line in order, none over another.
    pub bands: Vec<Band>,
    /// Why there are none.
    pub why: Option<String>,
    /// A polygon crossed is drawn with stacked patterns, which its colour alone stands for.
    pub patterns: bool,
    /// The `field` named in `fills` was missing while `labels` is on, so labels fell back to the
    /// legend's class labels.
    pub missing_field: Option<String>,
    /// Drawn parts whose label was cut to [`MAX_LABEL`] characters (when `labels` is on).
    pub cut_labels: usize,
    /// Control characters replaced by spaces in drawn parts' labels (when `labels` is on).
    pub cleaned_chars: usize,
    /// Drawn polygon rows skipped because their geometry could not be converted to lon/lat.
    pub unprojected: usize,
}

/// The layer `fills` names in `map`, when a profile can be filled by it; `Err` says why not.
fn fills_layer<'a>(map: &'a Map, fills: &ProfileFills) -> Result<&'a rustgis_map::Layer, String> {
    let layer = map.layer_by_name(&fills.layer).ok_or_else(|| format!("the frame's map has no layer '{}'", fills.layer))?;
    if layer.is_raster() || layer.graphics || layer.geometry_type() != GeometryType::Polygon {
        return Err(format!("'{}' isn't a polygon layer", layer.name));
    }
    if layer.source.as_ref().is_some_and(|s| s.chunk_source().is_some()) {
        return Err(format!("'{}' is read in place, a part at a time, not held whole", layer.name));
    }
    Ok(layer)
}

/// Porter-Duff source-over: `src` drawn over `dst`.
fn over(dst: Rgba, src: Rgba) -> Rgba {
    let sa = f32::from(src.a()) / 255.0;
    let da = f32::from(dst.a()) / 255.0;
    let oa = sa + da * (1.0 - sa);
    if oa <= 0.0 {
        return Rgba::new(0, 0, 0, 0);
    }
    let mix = |d: u8, s: u8| ((f32::from(s) * sa + f32::from(d) * da * (1.0 - sa)) / oa).round().clamp(0.0, 255.0) as u8;
    Rgba::new(mix(dst.r(), src.r()), mix(dst.g(), src.g()), mix(dst.b(), src.b()), (oa * 255.0).round().clamp(0.0, 255.0) as u8)
}

/// A box, as its least and most of x and y.
#[derive(Clone, Copy)]
struct Around([f64; 4]);

impl Around {
    fn of(points: impl IntoIterator<Item = Coord>) -> Around {
        let none = [f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        Around(points.into_iter().fold(none, |[a, b, c, d], p| [a.min(p.x), b.min(p.y), c.max(p.x), d.max(p.y)]))
    }

    fn meets(&self, other: &Around) -> bool {
        let ([a, b, c, d], [e, f, g, h]) = (self.0, other.0);
        a <= g && e <= c && b <= h && f <= d
    }
}

fn cross(o: Coord, a: Coord, b: Coord) -> f64 {
    (a.x - o.x) * (b.y - o.y) - (a.y - o.y) * (b.x - o.x)
}

/// Whether the sides `a b` and `c d` cross: half-open both ways, so a corner or a place of the line
/// on a side counts once.
fn crosses(a: Coord, b: Coord, c: Coord, d: Coord) -> bool {
    (cross(a, b, c) > 0.0) != (cross(a, b, d) > 0.0) && (cross(c, d, a) > 0.0) != (cross(c, d, b) > 0.0)
}

/// Whether `edges` (ring sides whose y-span meets the test points' y-range) hold `p`, by the
/// even-odd horizontal ray rule.
fn point_in_edges(edges: &[(Coord, Coord)], p: Coord) -> bool {
    let mut inside = false;
    for &(c, d) in edges {
        if (c.y > p.y) != (d.y > p.y) && p.x < c.x + (p.y - c.y) * (d.x - c.x) / (d.y - c.y) {
            inside = !inside;
        }
    }
    inside
}

/// Whether `p` lies on the segment `c -> d` within a small tolerance.
fn on_segment(c: Coord, d: Coord, p: Coord) -> bool {
    const TOL: f64 = 1e-9;
    let (x0, x1) = (c.x.min(d.x) - TOL, c.x.max(d.x) + TOL);
    let (y0, y1) = (c.y.min(d.y) - TOL, c.y.max(d.y) + TOL);
    if p.x < x0 || p.x > x1 || p.y < y0 || p.y > y1 {
        return false;
    }
    let (dx, dy) = (d.x - c.x, d.y - c.y);
    let len2 = dx * dx + dy * dy;
    if len2 <= TOL * TOL {
        return (p.x - c.x).hypot(p.y - c.y) <= TOL;
    }
    let area = (p.x - c.x) * dy - (p.y - c.y) * dx;
    area * area <= TOL * TOL * len2
}

/// The coordinate on `line` at distance `m` from A.
fn point_at(line: &[(Coord, f64)], m: f64) -> Coord {
    let j = line.partition_point(|(_, d)| *d < m).clamp(1, line.len().saturating_sub(1).max(1));
    let (Some(&(a, m0)), Some(&(b, m1))) = (line.get(j - 1), line.get(j)) else {
        return line.first().map_or(Coord::new(0.0, 0.0), |&(c, _)| c);
    };
    let t = if m1 > m0 { ((m - m0) / (m1 - m0)).clamp(0.0, 1.0) } else { 0.0 };
    Coord::new(a.x + (b.x - a.x) * t, a.y + (b.y - a.y) * t)
}

/// Maximum edge evaluations when classifying multi-interval splits by midpoint or checking
/// interior vertices on ring boundaries; past this, the profile draws without fills and reports
/// the omission rather than risking a wrong span.
const MAX_MIDPOINT_CHECKS: usize = 2_000_000;

/// Outcome of scanning a polygon against a section line.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Inside {
    Done,
    TooManyCrossings,
    TooComplex,
    Cancelled,
}

fn is_cancelled() -> bool {
    crate::cancel::requested() || rustgis_data::progress::check().is_err()
}

/// The stretches of `line` (places and metres from A, longitudes running on) inside the polygon of
/// `rings`, added to `out` as `(from, to)`.
fn inside(line: &[(Coord, f64)], chunks: &[Around], rings: &[Vec<Coord>], crossings: &mut usize, out: &mut Vec<(f64, f64)>) -> Inside {
    let (Some(first), Some(last)) = (line.first(), line.last()) else { return Inside::Done };
    if last.1 <= first.1 {
        return Inside::Done;
    }
    let [lx0, ly0, lx1, ly1] = Around::of(line.iter().map(|p| p.0)).0;
    let mut at: Vec<f64> = Vec::new();
    let mut ray_edges: Vec<(Coord, Coord)> = Vec::new();
    let mut bound_edges: Vec<(Coord, Coord)> = Vec::new();
    let mut sides_checked: usize = 0;
    for ring in rings {
        for (&c, &d) in ring.iter().zip(ring.iter().cycle().skip(1)) {
            if sides_checked.is_multiple_of(4096) && is_cancelled() {
                return Inside::Cancelled;
            }
            sides_checked += 1;
            let side = Around::of([c, d]);
            let [sx0, sy0, sx1, sy1] = side.0;
            if sy1 >= ly0 && sy0 <= ly1 && sx1 >= lx0 {
                ray_edges.push((c, d));
                if sx0 <= lx1 {
                    bound_edges.push((c, d));
                }
            } else if sy1 >= ly0 - 1e-9 && sy0 <= ly1 + 1e-9 && sx1 >= lx0 - 1e-9 && sx0 <= lx1 + 1e-9 {
                bound_edges.push((c, d));
            }
            for (n, _) in chunks.iter().enumerate().filter(|(_, chunk)| chunk.meets(&side)) {
                let piece = line.iter().skip(n * CHUNK).take(CHUNK + 1);
                for ((a, m0), (b, m1)) in piece.clone().zip(piece.skip(1)) {
                    if !crosses(*a, *b, c, d) {
                        continue;
                    }
                    let (ex, ey) = (d.x - c.x, d.y - c.y);
                    let denom = (b.x - a.x) * ey - (b.y - a.y) * ex;
                    if denom == 0.0 {
                        continue;
                    }
                    let t = ((c.x - a.x) * ey - (c.y - a.y) * ex) / denom;
                    if !t.is_finite() {
                        continue;
                    }
                    at.push(m0 + (m1 - m0) * t.clamp(0.0, 1.0));
                    *crossings += 1;
                    if *crossings > MAX_CROSSINGS {
                        return Inside::TooManyCrossings;
                    }
                }
            }
        }
    }
    let eps = ((last.1 - first.1) * 1e-12).max(1e-12);
    // Interior vertices lying on a ring boundary split the interval so an outward turn cannot
    // share one midpoint classification with an along-boundary leg.
    if line.len() > 2 && !bound_edges.is_empty() {
        let interior = &line[1..line.len() - 1];
        if interior.len().saturating_mul(bound_edges.len()) > MAX_MIDPOINT_CHECKS {
            return Inside::TooComplex;
        }
        let mut checks: usize = 0;
        for &(p, m) in interior {
            if checks >= 4096 {
                checks = 0;
                if is_cancelled() {
                    return Inside::Cancelled;
                }
            }
            checks = checks.saturating_add(bound_edges.len());
            if m > first.1 + eps && m < last.1 - eps && bound_edges.iter().any(|&(c, d)| on_segment(c, d, p)) {
                at.push(m);
            }
        }
    }
    at.sort_by(f64::total_cmp);
    let mut splits = Vec::with_capacity(at.len() + 2);
    splits.push(first.1);
    for &m in &at {
        if m > first.1 + eps && m < last.1 - eps && splits.last().is_none_or(|&prev| m - prev > eps) {
            splits.push(m);
        }
    }
    splits.push(last.1);
    // A single interval (no crossings) is one O(edges) point-in-polygon check, always cheap.
    if splits.len() > 2 && (splits.len() - 1).saturating_mul(ray_edges.len()) > MAX_MIDPOINT_CHECKS {
        return Inside::TooComplex;
    }
    let mut open: Option<(f64, f64)> = None;
    let mut checks: usize = 0;
    for w in splits.windows(2) {
        if checks >= 4096 {
            checks = 0;
            if is_cancelled() {
                return Inside::Cancelled;
            }
        }
        checks = checks.saturating_add(ray_edges.len());
        let (m0, m1) = (w[0], w[1]);
        if point_in_edges(&ray_edges, point_at(line, 0.5 * (m0 + m1))) {
            match &mut open {
                Some((_, end)) => *end = m1,
                None => open = Some((m0, m1)),
            }
        } else if let Some(span) = open.take() {
            out.push(span);
        }
    }
    if let Some(span) = open {
        out.push(span);
    }
    Inside::Done
}

/// Unwraps a ring's consecutive longitudes along shortest arcs so an antimeridian-crossing ring on
/// a globe forms a continuous longitude span.
fn unwrap_ring(ring: &[Coord]) -> Vec<Coord> {
    let mut out = Vec::with_capacity(ring.len());
    for &p in ring {
        let x = out.last().map_or(p.x, |prev: &Coord| prev.x + rustgis_geom::fold_lon(p.x - prev.x));
        out.push(Coord::new(x, p.y));
    }
    out
}

/// What `fills` give along `line` on a frame of `map` at 1:`scale`: the polygons the map draws
/// there (its scale ranges, definition query, time and display filters, and classes switched off,
/// leaving theirs out), a later one over an earlier one as they are drawn; with a decimal comma
/// when `comma`.
pub(super) fn split(map: &Map, fills: &ProfileFills, line: &[(Coord, f64)], (scale, comma): (f64, bool), base_env: &Env) -> Split {
    let none = |why: String| Split { why: Some(why), ..Split::default() };
    let layer = match fills_layer(map, fills) {
        Ok(layer) => layer,
        Err(why) => return none(why),
    };
    let Ok(to) = layer.dataset.shown_conversion() else {
        return none(format!("'{}' can't be given in longitude and latitude", layer.name));
    };
    if !map.in_scale_range(layer, scale) {
        return none(format!("'{}' is not drawn at this scale", layer.name));
    }
    let env = base_env.at_scale(Some(scale));
    let Ok(drawn) = layer.drawn_rows_with_checked(scale, &env) else {
        return none("cancelled".into());
    };
    let styler = layer.styler_with(env.clone());
    let classer = layer.renderer.classer_with(&layer.dataset, env);
    let field = fills.field.as_ref().and_then(|f| layer.dataset.field_index(f));
    let missing_field = (fills.labels && field.is_none()).then(|| fills.field.clone()).flatten();
    let opacity = map.layer_opacity(layer);
    let whole = Around::of(line.iter().map(|p| p.0));
    let chunks: Vec<Around> =
        (0..line.len().saturating_sub(1)).step_by(CHUNK).map(|i| Around::of(line.iter().skip(i).take(CHUNK + 1).map(|p| p.0))).collect();
    // Each row's stretches, and its colour, label, truncation flag, and replaced control chars.
    let mut spans: Vec<(f64, f64, usize)> = Vec::new();
    let mut looks: Vec<(Rgba, String, bool, usize)> = Vec::new();
    let (mut crossings, mut patterns, mut unprojected) = (0, false, 0usize);
    for (row, feature) in layer.dataset.features.rows().enumerate() {
        if row.is_multiple_of(4096) && is_cancelled() {
            return none("cancelled".into());
        }
        if !drawn.get(row).copied().unwrap_or(false) || styler.switched_off(row) {
            continue;
        }
        let Some(geom) = feature.geometry() else { continue };
        let Some(shape) = rustgis_data::Dataset::converted_to_lonlat(&to, &geom) else {
            unprojected += 1;
            continue;
        };
        let Geometry::Polygon(parts) = &*shape else { continue };
        let mut found = Vec::new();
        let [wx0, _, wx1, _] = whole.0;
        let globe = map.projection.is_globe();
        for part in parts {
            let normalized: Vec<Vec<Coord>>;
            let part_rings: &[Vec<Coord>] = if globe {
                normalized = part.iter().map(|r| unwrap_ring(r)).collect();
                &normalized
            } else {
                part.as_slice()
            };
            let own = Around::of(part_rings.iter().flatten().copied());
            let [a, b, c, d] = own.0;
            if !(a.is_finite() && c.is_finite() && wx0.is_finite() && wx1.is_finite()) {
                continue;
            }
            // Cover every 360-degree world copy that meets the unwrapped section extent.
            let first_f = ((wx0 - c) / 360.0).floor();
            let last_f = ((wx1 - a) / 360.0).ceil();
            if first_f > last_f {
                continue;
            }
            if !(first_f.is_finite() && last_f.is_finite()) || last_f - first_f > 64.0 || first_f < -1e9 || last_f > 1e9 {
                return none(format!("'{}' spans too many world turns along its section line to fill reliably", layer.name));
            }
            let (first_turn, last_turn) = (first_f as i64, last_f as i64);
            for k in first_turn..=last_turn {
                let turn = k as f64 * 360.0;
                if !whole.meets(&Around([a + turn, b, c + turn, d])) {
                    continue;
                }
                let rings: Vec<Vec<Coord>> = part_rings.iter().map(|r| r.iter().map(|p| Coord::new(p.x + turn, p.y)).collect()).collect();
                match inside(line, &chunks, &rings, &mut crossings, &mut found) {
                    Inside::Done => {}
                    Inside::TooManyCrossings => {
                        return none(format!("its section line crosses the outlines of '{}' more than {MAX_CROSSINGS} times", layer.name));
                    }
                    Inside::TooComplex => {
                        return none(format!("'{}' has too many polygon edges along its section line to classify reliably", layer.name));
                    }
                    Inside::Cancelled => return none("cancelled".into()),
                }
            }
        }
        if found.is_empty() {
            continue;
        }
        let (symbol, _, stacked) = styler.style_and_fills(row);
        let stacked = if stacked.is_empty() { layer.fill_layers.as_slice() } else { stacked };
        let drawn_fills = layer.fills_as_drawn(stacked);
        let mut composited = Rgba::new(0, 0, 0, 0);
        for f in drawn_fills.iter() {
            if f.pattern == rustgis_map::fills::FillPattern::Solid {
                if f.draws(symbol.fill) {
                    composited = over(composited, f.color.unwrap_or(symbol.fill));
                }
            } else if f.draws(symbol.fill) {
                patterns = true;
            }
        }
        // The map draws a stack of fills without the feature's own colour, so a stack with no
        // solid that draws gives a clear part.
        let colour = if stacked.is_empty() { symbol.fill } else { composited };
        let colour = colour.with_alpha((f32::from(colour.a()) * opacity).round() as u8);
        let label = match field {
            Some(fi) => match layer.dataset.value(row, fi) {
                rustgis_data::ValueRef::Null => String::new(),
                rustgis_data::ValueRef::Text(t) => t.to_string(),
                v => decimal(v.to_string(), comma),
            },
            None => match layer.renderer.class_label(&layer.dataset, row, &classer) {
                Some((label, numbers)) => decimal(label, comma && numbers),
                None => layer.name.clone(),
            },
        };
        let mut raw = label.chars();
        let mut cleaned = 0usize;
        let mut label: String = raw
            .by_ref()
            .take(MAX_LABEL)
            .map(|c| {
                if c.is_control() {
                    cleaned += 1;
                    ' '
                } else {
                    c
                }
            })
            .collect();
        let was_cut = raw.next().is_some();
        if was_cut {
            label.push('…');
        }
        spans.extend(found.into_iter().map(|(a, b)| (a, b, looks.len())));
        looks.push((colour, label, was_cut, cleaned));
    }
    let (bands, cut_labels, cleaned_chars) = bands(&spans, &looks);
    let why = bands.is_empty().then(|| format!("no polygon of '{}' lies along its section line", layer.name));
    if why.is_some() {
        return Split { bands, why, unprojected, ..Split::default() };
    }
    Split {
        bands,
        why,
        patterns,
        missing_field,
        cut_labels: if fills.labels { cut_labels } else { 0 },
        cleaned_chars: if fills.labels { cleaned_chars } else { 0 },
        unprojected,
    }
}

/// The stretches `(from, to, look)` as bands in order: where two overlap, the later look's; those
/// that meet with one colour and label, as one. Also counts emitted bands whose label was cut and
/// control characters replaced in emitted bands.
fn bands(spans: &[(f64, f64, usize)], looks: &[(Rgba, String, bool, usize)]) -> (Vec<Band>, usize, usize) {
    let mut edges: Vec<(f64, bool, usize)> =
        spans.iter().copied().filter(|&(a, b, _)| b > a).flat_map(|(a, b, n)| [(a, true, n), (b, false, n)]).collect();
    edges.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)));
    let mut open: BTreeMap<usize, usize> = BTreeMap::new();
    let mut out: Vec<Band> = Vec::new();
    let mut meta: Vec<(bool, usize)> = Vec::new();
    let mut before = 0.0;
    for (at, opens, n) in edges {
        // (A stretch under a millimetre on the ground is a corner.)
        if let Some((colour, label, was_cut, cleaned)) = open.keys().next_back().and_then(|n| looks.get(*n))
            && at - before > 1e-3
        {
            match (out.last_mut(), meta.last_mut()) {
                (Some(last), Some((m_cut, m_clean))) if before - last.to <= 1e-3 && last.colour == *colour && last.label == *label => {
                    last.to = at;
                    *m_cut |= *was_cut;
                    *m_clean = (*m_clean).max(*cleaned);
                }
                _ => {
                    out.push(Band { from: before, to: at, colour: *colour, label: label.clone() });
                    meta.push((*was_cut, *cleaned));
                }
            }
        }
        before = at;
        let count = open.entry(n).or_default();
        if opens {
            *count += 1;
        } else {
            *count = count.saturating_sub(1);
            if *count == 0 {
                open.remove(&n);
            }
        }
    }
    let cut_labels = meta.iter().filter(|(cut, _)| *cut).count();
    let cleaned_chars = meta.iter().map(|(_, c)| *c).sum();
    (out, cut_labels, cleaned_chars)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A section that starts or ends on a polygon's side, as one drawn from a boundary does.
    #[test]
    fn a_section_from_or_to_a_side_keeps_its_stretch() {
        let square = [(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)].map(|(x, y)| Coord::new(x, y));
        let cases = [
            ((0.0, 15.0), Some((0.0, 10.0))),
            ((0.0, 5.0), Some((0.0, 5.0))),
            ((10.0, 0.0), Some((0.0, 10.0))),
            ((5.0, 10.0), Some((0.0, 5.0))),
            ((5.0, 0.0), Some((0.0, 5.0))),
            ((-5.0, 10.0), Some((5.0, 15.0))),
            ((10.0, 15.0), None),
            ((-5.0, 0.0), None),
        ];
        for turned in [false, true] {
            let mut ring = square.to_vec();
            if turned {
                ring.reverse();
            }
            for ((x0, x1), expected) in cases {
                let line = [(Coord::new(x0, 5.0), 0.0), (Coord::new(x1, 5.0), f64::abs(x1 - x0))];
                let chunks = [Around::of(line.map(|p| p.0))];
                let (mut crossings, mut out) = (0, Vec::new());
                assert_eq!(inside(&line, &chunks, std::slice::from_ref(&ring), &mut crossings, &mut out), Inside::Done);
                out.retain(|(a, b)| b - a > 1e-9);
                assert_eq!(out, expected.into_iter().collect::<Vec<_>>(), "from {x0} to {x1}, turned {turned}");
            }
        }
    }

    /// A section starting at a corner or collinear with an edge, or bending at a corner outside,
    /// does not treat the boundary touch as entry; a corner-to-interior section keeps its stretch.
    #[test]
    fn corner_and_collinear_starts_match_the_outgoing_section() {
        let square = vec![(0.0, 0.0), (10.0, 0.0), (10.0, 10.0), (0.0, 10.0), (0.0, 0.0)]
            .into_iter()
            .map(|(x, y)| Coord::new(x, y))
            .collect::<Vec<_>>();
        let rings = std::slice::from_ref(&square);
        let run = |pts: &[(f64, f64)]| {
            let mut total = 0.0;
            let mut line = Vec::new();
            for (i, &(x, y)) in pts.iter().enumerate() {
                if i > 0 {
                    let (px, py) = pts[i - 1];
                    total += (x - px).hypot(y - py);
                }
                line.push((Coord::new(x, y), total));
            }
            let chunks = [Around::of(line.iter().map(|p| p.0))];
            let (mut crossings, mut out) = (0, Vec::new());
            assert_eq!(inside(&line, &chunks, rings, &mut crossings, &mut out), Inside::Done);
            out
        };
        // Corner going outside: no span.
        assert!(run(&[(0.0, 0.0), (5.0, -5.0)]).is_empty());
        // Corner going collinear outside: no span.
        assert!(run(&[(0.0, 0.0), (-5.0, 0.0)]).is_empty());
        // Polyline touching corner from outside and bending outside: no span.
        assert!(run(&[(-5.0, 5.0), (0.0, 0.0), (0.0, -5.0)]).is_empty());
        // Corner going into the interior: keeps the whole interior stretch.
        let into = run(&[(0.0, 0.0), (5.0, 5.0)]);
        assert_eq!(into.len(), 1);
        assert!(into[0].0.abs() < 1e-9 && (into[0].1 - 50f64.sqrt()).abs() < 1e-9, "{into:?}");
    }

    /// A zero-length span from a tangent touch does not leave its polygon active in the sweep.
    #[test]
    fn zero_length_span_is_discarded_before_sweep() {
        let red = Rgba::rgb(220, 20, 20);
        let blue = Rgba::rgb(20, 20, 220);
        let looks = [(red, "A".into(), false, 0), (blue, "B".into(), false, 0)];
        let (got, cut, cleaned) = bands(&[(0.0, 20.0, 0), (5.0, 5.0, 1)], &looks);
        assert_eq!(got, vec![Band { from: 0.0, to: 20.0, colour: red, label: "A".into() }]);
        assert_eq!((cut, cleaned), (0, 0));
    }

    /// Crossing a polygon's outlines more than `MAX_CROSSINGS` times stops and returns an unfilled
    /// notice; under the cap it succeeds cleanly with no notice.
    #[test]
    fn crossing_cap_reports_loss_and_under_cap_succeeds() {
        // A comb polygon with `teeth` vertical fingers across y in [0, 10]; a horizontal line at
        // y = 5 crosses 2 * teeth vertical sides.
        let comb = |teeth: usize| {
            let mut ring = Vec::with_capacity(teeth * 4 + 3);
            ring.push(Coord::new(0.0, 0.0));
            for i in 0..teeth {
                let x0 = i as f64 * 2.0 / teeth as f64;
                let x1 = (i as f64 * 2.0 + 1.0) / teeth as f64;
                ring.push(Coord::new(x0, 10.0));
                ring.push(Coord::new(x1, 10.0));
                ring.push(Coord::new(x1, 1.0));
                ring.push(Coord::new((i as f64 * 2.0 + 1.5) / teeth as f64, 1.0));
            }
            ring.push(Coord::new(2.0, 0.0));
            ring.push(Coord::new(0.0, 0.0));
            ring
        };
        let line = [(Coord::new(-1.0, 5.0), 0.0), (Coord::new(3.0, 5.0), 400_000.0)];
        let make_map = |teeth: usize| {
            let mut ds = rustgis_data::Dataset::new("Comb", GeometryType::Polygon, Vec::new());
            ds.push(Some(Geometry::Polygon(vec![vec![comb(teeth)]])), Vec::new());
            let mut map = Map::new("M");
            map.add_dataset(ds);
            map
        };
        let fills = ProfileFills { layer: "Comb".into(), field: None, labels: false };
        let clean = split(&make_map(10), &fills, &line, (100_000.0, false), &Env::default());
        assert!(clean.why.is_none() && !clean.bands.is_empty(), "{clean:?}");
        // 50,001 teeth => 100,002 crossings > MAX_CROSSINGS (100,000).
        let over = split(&make_map(50_001), &fills, &line, (100_000.0, false), &Env::default());
        assert!(over.bands.is_empty());
        assert!(over.why.as_deref().is_some_and(|w| w.contains("more than 100000 times")), "{over:?}");
    }

    /// Cancelling during `split` returns a cancelled notice with no bands instead of partial fills.
    #[test]
    fn cancelled_split_returns_no_partial_bands() {
        struct AlwaysCancel;
        impl rustgis_data::progress::Probe for AlwaysCancel {
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
            fn cancelled(&self) -> bool {
                true
            }
        }
        let mut ds = rustgis_data::Dataset::new("G", GeometryType::Polygon, Vec::new());
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 10.0), Coord::new(0.0, 10.0), Coord::new(0.0, 0.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let mut map = Map::new("M");
        map.add_dataset(ds);
        let fills = ProfileFills { layer: "G".into(), field: None, labels: false };
        let line = [(Coord::new(-1.0, 5.0), 0.0), (Coord::new(11.0, 5.0), 10_000.0)];
        let _guard = rustgis_data::progress::install(Some(std::sync::Arc::new(AlwaysCancel)));
        let res = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert!(res.bands.is_empty() && res.why.as_deref() == Some("cancelled"), "{res:?}");
    }

    /// Stacked solid fills follow drawing order (symbol levels) and composite bottom to top before
    /// applying layer opacity once.
    #[test]
    fn stacked_solid_fills_follow_drawing_order_and_composite() {
        use rustgis_map::fills::{FillLayer, FillPattern};
        let mut ds = rustgis_data::Dataset::new("G", GeometryType::Polygon, Vec::new());
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 10.0), Coord::new(0.0, 10.0), Coord::new(0.0, 0.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let mut map = Map::new("M");
        map.add_dataset(ds);
        let line = [(Coord::new(1.0, 5.0), 0.0), (Coord::new(9.0, 5.0), 8_000.0)];
        let fills = ProfileFills { layer: "G".into(), field: None, labels: false };
        let red = Rgba::rgb(200, 0, 0);
        let blue = Rgba::rgb(0, 0, 200);
        // Symbol levels: red at level 1 over blue at level 0 => red wins.
        {
            let layer = map.layers.first_mut().unwrap();
            layer.stroke_levels = true;
            layer.fill_layers = vec![
                FillLayer { pattern: FillPattern::Solid, color: Some(red), level: Some(1) },
                FillLayer { pattern: FillPattern::Solid, color: Some(blue), level: Some(0) },
            ];
        }
        let leveled = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert_eq!(leveled.bands[0].colour, red);
        assert!(!leveled.patterns);
        // Opaque red followed by transparent blue => stays red.
        {
            let layer = map.layers.first_mut().unwrap();
            layer.stroke_levels = false;
            layer.fill_layers = vec![
                FillLayer { pattern: FillPattern::Solid, color: Some(red), level: None },
                FillLayer { pattern: FillPattern::Solid, color: Some(blue.with_alpha(0)), level: None },
            ];
        }
        let clear_top = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert_eq!(clear_top.bands[0].colour, red);
        // Opaque red followed by 50% transparent blue => composited purple, opaque.
        {
            let layer = map.layers.first_mut().unwrap();
            layer.fill_layers = vec![
                FillLayer { pattern: FillPattern::Solid, color: Some(red), level: None },
                FillLayer { pattern: FillPattern::Solid, color: Some(blue.with_alpha(128)), level: None },
            ];
        }
        let blended = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        let c = blended.bands[0].colour;
        assert!(c.a() == 255 && c.r() > 80 && c.r() < 120 && c.b() > 80 && c.b() < 120, "{c:?}");
    }

    /// A layer outside its own or its group's scale range draws no fills and says so; inside the
    /// scale range (even when hidden) it fills normally.
    #[test]
    fn scale_range_excludes_out_of_range_layer_and_group() {
        let mut ds = rustgis_data::Dataset::new("G", GeometryType::Polygon, Vec::new());
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 10.0), Coord::new(0.0, 10.0), Coord::new(0.0, 0.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let mut map = Map::new("M");
        let layer_id = map.add_dataset(ds);
        let line = [(Coord::new(1.0, 5.0), 0.0), (Coord::new(9.0, 5.0), 8_000.0)];
        let fills = ProfileFills { layer: "G".into(), field: None, labels: false };
        // Hidden layer within scale range still fills.
        map.layer_mut(layer_id).unwrap().visible = false;
        map.layer_mut(layer_id).unwrap().min_scale = Some(200_000.0);
        let inside_scale = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert!(inside_scale.why.is_none() && inside_scale.bands.len() == 1, "{inside_scale:?}");
        // Outside the layer's min_scale => unfilled with scale notice.
        let outside_layer = split(&map, &fills, &line, (500_000.0, false), &Env::default());
        assert!(outside_layer.bands.is_empty());
        assert!(outside_layer.why.as_deref().is_some_and(|w| w.contains("not drawn at this scale")), "{outside_layer:?}");
        // Clear layer scale range, add a group whose max_scale excludes the frame scale.
        map.layer_mut(layer_id).unwrap().min_scale = None;
        let mut grp = rustgis_map::LayerGroup::new("Grp");
        grp.children.push(layer_id);
        grp.max_scale = Some(200_000.0);
        map.add_group(grp);
        let outside_group = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert!(outside_group.bands.is_empty());
        assert!(outside_group.why.as_deref().is_some_and(|w| w.contains("not drawn at this scale")), "{outside_group:?}");
    }

    /// A polygon past the midpoint classification budget returns an explicit omission notice
    /// instead of emitting a potentially wrong span; realistic 10,000-vertex polygons crossed 20
    /// times and single-interval polygons keep their colours cleanly.
    #[test]
    fn midpoint_budget_allows_realistic_polygons_and_caps_pathological_ones() {
        // 10,000-vertex polygon crossed 20 times: 10 teeth along y = 5, plus 9,960 vertices along
        // its top edge at y = 10.
        let mut realistic = Vec::with_capacity(10_020);
        realistic.push(Coord::new(0.0, 0.0));
        for i in 0..10 {
            let x0 = i as f64 * 2.0 / 10.0;
            let x1 = (i as f64 * 2.0 + 1.0) / 10.0;
            realistic.push(Coord::new(x0, 10.0));
            if i == 0 {
                for j in 1..=9_960 {
                    realistic.push(Coord::new(x0 + (x1 - x0) * (j as f64) / 9_961.0, 10.0));
                }
            }
            realistic.push(Coord::new(x1, 10.0));
            realistic.push(Coord::new(x1, 1.0));
            realistic.push(Coord::new((i as f64 * 2.0 + 1.5) / 10.0, 1.0));
        }
        realistic.push(Coord::new(2.0, 0.0));
        realistic.push(Coord::new(0.0, 0.0));
        let mut ds = rustgis_data::Dataset::new("Real", GeometryType::Polygon, Vec::new());
        ds.push(Some(Geometry::Polygon(vec![vec![realistic]])), Vec::new());
        let mut map = Map::new("M");
        map.add_dataset(ds);
        let line = [(Coord::new(-1.0, 5.0), 0.0), (Coord::new(3.0, 5.0), 400_000.0)];
        let fills = ProfileFills { layer: "Real".into(), field: None, labels: false };
        let ok = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert!(ok.why.is_none() && ok.bands.len() == 10, "{ok:?}");

        // Pathological comb with 1,100 teeth (2,200 ray-crossing sides => 2,201 * 2,200 > 2,000,000)
        // hits the midpoint complexity budget and returns an explicit omission notice.
        let teeth = 1_100usize;
        let mut comb = Vec::with_capacity(teeth * 4 + 3);
        comb.push(Coord::new(0.0, 0.0));
        for i in 0..teeth {
            let x0 = i as f64 * 2.0 / teeth as f64;
            let x1 = (i as f64 * 2.0 + 1.0) / teeth as f64;
            comb.push(Coord::new(x0, 10.0));
            comb.push(Coord::new(x1, 10.0));
            comb.push(Coord::new(x1, 1.0));
            comb.push(Coord::new((i as f64 * 2.0 + 1.5) / teeth as f64, 1.0));
        }
        comb.push(Coord::new(2.0, 0.0));
        comb.push(Coord::new(0.0, 0.0));
        let mut ds2 = rustgis_data::Dataset::new("Dense", GeometryType::Polygon, Vec::new());
        ds2.push(Some(Geometry::Polygon(vec![vec![comb]])), Vec::new());
        let mut map2 = Map::new("M");
        map2.add_dataset(ds2);
        let fills2 = ProfileFills { layer: "Dense".into(), field: None, labels: false };
        let res = split(&map2, &fills2, &line, (100_000.0, false), &Env::default());
        assert!(res.bands.is_empty());
        assert!(res.why.as_deref().is_some_and(|w| w.contains("too many polygon edges")), "{res:?}");
    }

    /// An interior vertex lying on a polygon boundary splits the interval so an outward leg is not
    /// coloured by the boundary leg's midpoint.
    #[test]
    fn interior_vertex_on_ring_boundary_does_not_colour_outward_leg() {
        let square = vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 10.0), Coord::new(0.0, 10.0), Coord::new(0.0, 0.0)];
        let line = [(Coord::new(-5.0, 0.0), 0.0), (Coord::new(5.0, 0.0), 10.0), (Coord::new(5.0, -5.0), 15.0)];
        let chunks = [Around::of(line.map(|p| p.0))];
        let (mut crossings, mut out) = (0, Vec::new());
        assert_eq!(inside(&line, &chunks, std::slice::from_ref(&square), &mut crossings, &mut out), Inside::Done);
        // The outward leg [10, 15] lies strictly outside the square and must never be included.
        assert!(out.iter().all(|&(_, to)| to <= 10.0 + 1e-9), "{out:?}");
    }

    /// A multi-turn unwrapped path past 540 degrees still matches polygon copies at higher turns.
    #[test]
    fn multi_turn_path_past_540_keeps_polygon_fills() {
        let mut ds = rustgis_data::Dataset::new("Pacific", GeometryType::Polygon, Vec::new());
        let ring = vec![
            Coord::new(-180.0, -10.0),
            Coord::new(-160.0, -10.0),
            Coord::new(-160.0, 10.0),
            Coord::new(-180.0, 10.0),
            Coord::new(-180.0, -10.0),
        ];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let mut map = Map::new("M");
        map.add_dataset(ds);
        // Unwrapped path spanning from 170° to 550° (crosses the polygon at 180..200 and 540..550).
        let line = [(Coord::new(170.0, 0.0), 0.0), (Coord::new(360.0, 0.0), 19_000.0), (Coord::new(550.0, 0.0), 38_000.0)];
        let fills = ProfileFills { layer: "Pacific".into(), field: None, labels: false };
        let res = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert!(res.why.is_none(), "{res:?}");
        assert!(res.bands.iter().any(|b| b.to > 37_000.0), "expected band past 540°: {:?}", res.bands);
    }

    /// A polygon whose geometry fails conversion to lon/lat is counted in `unprojected`; a valid
    /// polygon layer reports zero.
    #[test]
    fn unprojected_polygons_are_counted_and_clean_layer_counts_none() {
        let mut ds = rustgis_data::Dataset::new("Proj", GeometryType::Polygon, Vec::new());
        let crs = rustgis_data::raster::Crs::from_epsg(3035).unwrap();
        ds.crs = Some(crs);
        ds.held_in = crs;
        let ok_ring = vec![
            Coord::new(4_300_000.0, 3_000_000.0),
            Coord::new(4_400_000.0, 3_000_000.0),
            Coord::new(4_400_000.0, 3_100_000.0),
            Coord::new(4_300_000.0, 3_100_000.0),
            Coord::new(4_300_000.0, 3_000_000.0),
        ];
        ds.push(Some(Geometry::Polygon(vec![vec![ok_ring]])), Vec::new());
        let mut map = Map::new("M");
        map.add_dataset(ds);
        let line = [(Coord::new(9.5, 50.0), 0.0), (Coord::new(10.5, 50.5), 50_000.0)];
        let fills = ProfileFills { layer: "Proj".into(), field: None, labels: false };
        let clean = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert_eq!(clean.unprojected, 0);
        // Add a polygon with coordinates far outside EPSG:3035's inverse domain.
        let bad_ring = vec![Coord::new(1e9, 1e9), Coord::new(1e9 + 100.0, 1e9), Coord::new(1e9 + 100.0, 1e9 + 100.0), Coord::new(1e9, 1e9)];
        map.layers[0].dataset.push(Some(Geometry::Polygon(vec![vec![bad_ring]])), Vec::new());
        let lossy = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert_eq!(lossy.unprojected, 1);
    }

    /// Extreme finite longitudes cannot overflow the turn-range calculation or drop silently.
    #[test]
    fn extreme_longitude_span_reports_notice_without_overflow() {
        let mut ds = rustgis_data::Dataset::new("Huge", GeometryType::Polygon, Vec::new());
        let ring = vec![
            Coord::new(-1e30, -10.0),
            Coord::new(1e30, -10.0),
            Coord::new(1e30, 10.0),
            Coord::new(-1e30, 10.0),
            Coord::new(-1e30, -10.0),
        ];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let mut map = Map::new("M");
        map.add_dataset(ds);
        let line = [(Coord::new(-1.0, 0.0), 0.0), (Coord::new(1.0, 0.0), 200_000.0)];
        let fills = ProfileFills { layer: "Huge".into(), field: None, labels: false };
        let res = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert!(res.bands.is_empty());
        assert!(res.why.as_deref().is_some_and(|w| w.contains("too many world turns")), "{res:?}");
    }

    /// A hatch-only fill stack has no solid fill behind it on the map, so the profile band is
    /// transparent and reports the patterns notice.
    #[test]
    fn hatch_only_stack_gives_clear_band_with_patterns_notice() {
        use rustgis_map::fills::{FillLayer, FillPattern};
        let mut ds = rustgis_data::Dataset::new("G", GeometryType::Polygon, Vec::new());
        let ring = vec![Coord::new(0.0, 0.0), Coord::new(10.0, 0.0), Coord::new(10.0, 10.0), Coord::new(0.0, 10.0), Coord::new(0.0, 0.0)];
        ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
        let mut map = Map::new("M");
        map.add_dataset(ds);
        map.layers[0].fill_layers = vec![FillLayer {
            pattern: FillPattern::Hatch { angle: 45.0, spacing: 6.0, width: 1.0, offset: 0.0 },
            color: Some(Rgba::rgb(200, 0, 0)),
            level: None,
        }];
        let line = [(Coord::new(1.0, 5.0), 0.0), (Coord::new(9.0, 5.0), 8_000.0)];
        let fills = ProfileFills { layer: "G".into(), field: None, labels: false };
        let res = split(&map, &fills, &line, (100_000.0, false), &Env::default());
        assert!(res.why.is_none() && res.patterns && res.bands.len() == 1, "{res:?}");
        assert_eq!(res.bands[0].colour.a(), 0);
    }

    /// On a globe map, an antimeridian-crossing ring written with -170 matches the equivalent ring
    /// written with 190.
    #[test]
    fn globe_antimeridian_ring_matches_continuous_longitude_form() {
        let make = |west_east: f64| {
            let mut ds = rustgis_data::Dataset::new("G", GeometryType::Polygon, Vec::new());
            let ring = vec![
                Coord::new(170.0, -10.0),
                Coord::new(west_east, -10.0),
                Coord::new(west_east, 10.0),
                Coord::new(170.0, 10.0),
                Coord::new(170.0, -10.0),
            ];
            ds.push(Some(Geometry::Polygon(vec![vec![ring]])), Vec::new());
            let mut map = Map::new("M");
            map.projection = rustgis_map::Projection::Globe;
            map.add_dataset(ds);
            let line = [(Coord::new(175.0, 0.0), 0.0), (Coord::new(179.0, 0.0), 400_000.0)];
            let fills = ProfileFills { layer: "G".into(), field: None, labels: false };
            split(&map, &fills, &line, (100_000.0, false), &Env::default())
        };
        let wrapped = make(-170.0);
        let unwrapped = make(190.0);
        assert!(wrapped.why.is_none() && wrapped.bands.len() == 1, "{wrapped:?}");
        assert_eq!(wrapped.bands, unwrapped.bands);
    }
}
