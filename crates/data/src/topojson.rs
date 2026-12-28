//! TopoJSON: geometries sharing arcs, quantized and delta-encoded when the topology has a
//! transform. Each object of the topology becomes a layer (its geometries rebuilt from their arcs
//! as GeoJSON features, then read as GeoJSON).
//!
//! The file is hostile: arc indices are checked, nesting is fixed by the geometry types, and the
//! number of coordinates rebuilt is bounded.
//!
//! A position may hold more than x and y (TopoJSON specification §2.1.1, which leaves their meaning
//! open). The third is read as GeoJSON's is, the height of its vertex, and carried into the rebuilt
//! GeoJSON as is, neither scaled nor delta-decoded (§2.1.2: the reference implementation copies
//! it). Numbers past it (a measure, say) are left out, counted and said. (Positions take 24 bytes
//! rather than 16 for the height, within the `MAX_COORDS` bound.)
//!
//! A quantized arc with a position that can't be read is not read: every later position is a
//! delta from it, so leaving it out would move the rest of the line. Nor is a plain arc whose end
//! can't be read (its ends are the joints other arcs meet it at); a plain position inside an arc
//! is left out of it, and each layer drawing through it says how many. A geometry is read whole
//! or not at all, a collection with its members, and geometries left out are counted and said.

use serde_json::{Map, Value as Json, json};

use crate::source::split::KINDS;
use crate::{DataError, Dataset, ReadReport, Result};

/// The most coordinates rebuilt from arcs.
const MAX_COORDS: usize = 20_000_000;
/// The most objects (layers) read.
const MAX_OBJECTS: usize = 64;

/// Whether JSON text is a TopoJSON topology.
pub fn looks_like_topojson(text: &str) -> bool {
    // The first 512 bytes, cut at a character boundary.
    let end = (0..=text.len().min(512)).rev().find(|&i| text.is_char_boundary(i)).unwrap_or(0);
    let head = text.get(..end).unwrap_or("");
    // `"type": "Topology"`, whatever the spacing (a property value "Topology" doesn't count).
    let squeezed: String = head.chars().filter(|c| !c.is_whitespace()).collect();
    squeezed.contains("\"type\":\"Topology\"")
}

/// A position: x, y and its height, or NaN for none (JSON holds no NaN, so it can't be one read).
type Pos = [f64; 3];

/// A position as written (before any transform): x, y and the height, its third member, or NaN.
/// `None` when it isn't an array starting with two numbers.
fn position(p: &Json) -> Option<Pos> {
    let a = p.as_array()?;
    let height = a.get(2).and_then(Json::as_f64).unwrap_or(f64::NAN);
    Some([a.first()?.as_f64()?, a.get(1)?.as_f64()?, height])
}

/// Whether a position's third member is there but is neither a number nor null (`"10"`, `true`):
/// the position is read without a height, which [`read`] counts. Null is no height, written on
/// purpose (before a measure, `[x, y, null, m]`).
fn height_unread(p: &Json) -> bool {
    p.as_array().and_then(|a| a.get(2)).is_some_and(|z| !z.is_number() && !z.is_null())
}

/// Whether a position has a number past its height, such as a measure, which is left out.
fn has_more_numbers(p: &Json) -> bool {
    p.as_array().is_some_and(|a| a.iter().skip(3).any(Json::is_number))
}

/// How many positions of a geometry's points (Point, MultiPoint, and those of a
/// GeometryCollection's members, at most four collections deep) are as `test` says.
fn points_where(g: &Json, depth: usize, test: fn(&Json) -> bool) -> usize {
    let coords = g.get("coordinates");
    let own = match g.get("type").and_then(Json::as_str) {
        Some("Point") => coords.map_or(0, |c| usize::from(test(c))),
        Some("MultiPoint") => coords.and_then(Json::as_array).map_or(0, |a| a.iter().filter(|p| test(p)).count()),
        _ => 0,
    };
    let collection = g.get("type").and_then(Json::as_str) == Some("GeometryCollection");
    let nested = if collection && depth < 4 {
        g.get("geometries").and_then(Json::as_array).into_iter().flatten().map(|m| points_where(m, depth + 1, test)).sum()
    } else {
        0
    };
    own.saturating_add(nested)
}

/// "1 geometry" or "2 geometries": `n` and the word for one or for several.
fn counted(n: usize, one: &str, several: &str) -> String {
    if n == 1 { format!("1 {one}") } else { format!("{n} {several}") }
}

/// A position as GeoJSON: `[x, y]`, or `[x, y, height]` when it has one.
fn pos_json(p: &Pos) -> Json {
    let [x, y, z] = *p;
    if z.is_nan() { json!([x, y]) } else { json!([x, y, z]) }
}

/// Positions as a GeoJSON coordinate array.
fn line_json(l: &[Pos]) -> Json {
    Json::Array(l.iter().map(pos_json).collect())
}

/// Rings (or lines) as nested GeoJSON coordinate arrays.
fn rings_json(r: &[Vec<Pos>]) -> Json {
    Json::Array(r.iter().map(|l| line_json(l)).collect())
}

/// Why a geometry wasn't rebuilt.
#[derive(Clone, Copy)]
enum Lost {
    /// It, or an arc it uses, can't be read (or it is nested too deep).
    Unreadable,
    /// Rebuilding it would pass the limit of coordinates rebuilt from arcs.
    Cut,
}
use Lost::Unreadable;

/// Whether a geometry object holds nothing to lose: no type, a JSON null type or the text "null",
/// and no arcs, coordinates or geometries. The specification's types (§2) have no null type; such
/// an object is read as a feature without geometry, as GeoJSON's null geometry, without a notice.
/// One that has data but no type it lists can't be read, and is said. Anything else that isn't an
/// object (a number, an array) is not empty: it is read, and said when it can't be.
fn empty_on_purpose(g: &Json) -> bool {
    if !g.is_object() && !g.is_null() {
        return false;
    }
    let none = |k: &str| g.get(k).is_none_or(Json::is_null);
    let null_type = match g.get("type") {
        None | Some(Json::Null) => true,
        Some(t) => t.as_str() == Some("null"),
    };
    null_type && none("arcs") && none("coordinates") && none("geometries")
}

struct Topology {
    /// The arcs, decoded to coordinates; `None` for one that can't be read: a quantized arc with a
    /// position that can't be read (its later positions are deltas from it), or a plain arc whose
    /// first or last position can't be (its ends are the joints other arcs meet it at).
    arcs: Vec<Option<Vec<Pos>>>,
    /// By arc, the positions inside a plain arc that couldn't be read and were left out of it.
    arcs_lost: Vec<usize>,
    /// By arc, the positions read without a height their third member gave as something other
    /// than a number ([`height_unread`]).
    arcs_heights_unread: Vec<usize>,
    /// By arc, the positions read without the numbers past their height ([`has_more_numbers`]).
    arcs_more_numbers: Vec<usize>,
    /// Whether any arc has one of those ([`Topology::arc_loses`]).
    arcs_lose: bool,
    transform: Option<([f64; 2], [f64; 2])>,
    /// Coordinates still allowed to be rebuilt, across all objects. A geometry is checked whole
    /// and counted ([`Topology::need`]) before any arc is copied, so only geometries kept use it,
    /// and nothing is copied for one that can't be read or doesn't fit.
    budget: usize,
}

impl Topology {
    /// Whether arc `i` is read without a height or a number its positions give.
    fn arc_loses(&self, i: usize) -> bool {
        [&self.arcs_heights_unread, &self.arcs_more_numbers].iter().any(|n| n.get(i).is_some_and(|n| *n > 0))
    }

    /// The arc an id names (`~i` is arc `i` reversed) and whether reversed; `None` when it isn't
    /// an arc that was read.
    fn arc(&self, id: &Json) -> Option<(&[Pos], bool)> {
        let i = id.as_i64()?;
        let (k, rev) = if i < 0 { (!i, true) } else { (i, false) };
        Some((self.arcs.get(usize::try_from(k).ok()?)?.as_deref()?, rev))
    }

    /// The coordinates [`Topology::line`] writes from a line's arcs, each joint once, every id
    /// checked.
    fn line_len(&self, ids: &Json) -> std::result::Result<usize, Lost> {
        let mut n = 0usize;
        for id in ids.as_array().ok_or(Unreadable)? {
            let (arc, _) = self.arc(id).ok_or(Unreadable)?;
            // After the first, an arc's first position is the joint already written.
            let joint = usize::from(n > 0 && !arc.is_empty());
            n = n.saturating_add(arc.len() - joint);
        }
        Ok(n)
    }

    /// The coordinates a list of lines (or rings) writes, every id checked.
    fn rings_len(&self, v: &Json) -> std::result::Result<usize, Lost> {
        v.as_array().ok_or(Unreadable)?.iter().try_fold(0usize, |n, r| Ok(n.saturating_add(self.line_len(r)?)))
    }

    /// Takes `n` coordinates from the limit, or `Cut` (taking none) when they don't fit.
    fn charge(&mut self, n: usize) -> std::result::Result<(), Lost> {
        self.budget = self.budget.checked_sub(n).ok_or(Lost::Cut)?;
        Ok(())
    }

    /// A point's position, quantized (not delta-encoded) with a transform. One past f64's range
    /// (a huge scale or translate) is unreadable, not an infinite coordinate.
    fn point(&self, p: &Json) -> Option<Pos> {
        let [x, y, e] = position(p)?;
        let pos = match self.transform {
            Some(([sx, sy], [tx, ty])) => [x * sx + tx, y * sy + ty, e],
            None => [x, y, e],
        };
        (pos[0].is_finite() && pos[1].is_finite()).then_some(pos)
    }

    /// A line from arc ids, shared ends written once. Its ids are checked by [`Self::line_len`]
    /// first; one that isn't an arc read is passed over.
    fn line(&self, ids: &Json) -> Vec<Pos> {
        let mut out: Vec<Pos> = Vec::new();
        for (arc, rev) in ids.as_array().into_iter().flatten().filter_map(|id| self.arc(id)) {
            // The joint (this arc's first position as read), written once, keeps the height either
            // arc gives it.
            let joint = if out.is_empty() {
                None
            } else if rev {
                arc.last()
            } else {
                arc.first()
            };
            if let Some(last) = out.last_mut()
                && let Some(first) = joint
                && last[2].is_nan()
            {
                last[2] = first[2];
            }
            let skip = usize::from(joint.is_some());
            if rev {
                out.extend(arc.iter().rev().skip(skip).copied());
            } else {
                out.extend(arc.iter().skip(skip).copied());
            }
        }
        out
    }

    /// The joints of the lines in nested lists of arc ids, at most three lists deep, whose two arcs
    /// give different heights: [`Topology::line`] keeps the first arc's.
    fn joints_differing(&self, ids: &Json, depth: usize) -> usize {
        let Some(items) = ids.as_array().filter(|_| depth < 3) else { return 0 };
        if items.iter().any(Json::is_array) {
            return items.iter().fold(0usize, |n, i| n.saturating_add(self.joints_differing(i, depth + 1)));
        }
        let (mut differing, mut end) = (0usize, None::<f64>);
        for (arc, rev) in items.iter().filter_map(|id| self.arc(id)) {
            let [Some(first), Some(last)] = (if rev { [arc.last(), arc.first()] } else { [arc.first(), arc.last()] }) else { continue };
            let joint = match end {
                Some(z) if !z.is_nan() => {
                    differing = differing.saturating_add(usize::from(!first[2].is_nan() && first[2] != z));
                    z
                }
                _ => first[2],
            };
            // An arc of one position is the joint alone.
            end = Some(if arc.len() > 1 { last[2] } else { joint });
        }
        differing
    }

    /// Lines (or rings) from lists of arc ids, checked by [`Self::rings_len`] first.
    fn rings(&self, v: &Json) -> Vec<Vec<Pos>> {
        v.as_array().into_iter().flatten().map(|r| self.line(r)).collect()
    }

    /// Checks a geometry whole, members of a collection included, and counts the coordinates
    /// rebuilding it takes from arcs, before anything is rebuilt. It is read whole or not at all
    /// (GeoJSON reads a collection so): one member that can't be read, or nesting past four
    /// collections deep, leaves out the geometry, said once. A single-dataset read takes only a
    /// collection with one non-empty member. Whole imports can split a feature by geometry type.
    /// Returns the coordinates needed and whether a multi-member collection was accepted.
    fn need(&self, g: &Json, depth: usize, split_collections: bool) -> std::result::Result<(usize, bool), Lost> {
        let ty = g.get("type").and_then(Json::as_str).ok_or(Unreadable)?;
        let arcs = || g.get("arcs").ok_or(Unreadable);
        let coords = g.get("coordinates");
        match ty {
            "Point" => coords.and_then(|c| self.point(c)).map(|_| (0, false)).ok_or(Unreadable),
            "MultiPoint" => {
                let all = coords.and_then(Json::as_array).ok_or(Unreadable)?.iter().all(|p| self.point(p).is_some());
                if all { Ok((0, false)) } else { Err(Unreadable) }
            }
            "LineString" => Ok((self.line_len(arcs()?)?, false)),
            "MultiLineString" | "Polygon" => Ok((self.rings_len(arcs()?)?, false)),
            "MultiPolygon" => {
                let n = arcs()?.as_array().ok_or(Unreadable)?.iter().try_fold(0usize, |n, p| Ok(n.saturating_add(self.rings_len(p)?)))?;
                Ok((n, false))
            }
            "GeometryCollection" if depth < 4 => {
                let members = g.get("geometries").and_then(Json::as_array).ok_or(Unreadable)?;
                let mut kept = members.iter().filter(|m| !empty_on_purpose(m));
                let first = kept.next().ok_or(Unreadable)?;
                let (mut n, mut multi) = self.need(first, depth + 1, split_collections)?;
                for member in kept {
                    if !split_collections {
                        return Err(Unreadable);
                    }
                    multi = true;
                    let (m, _) = self.need(member, depth + 1, split_collections)?;
                    n = n.saturating_add(m);
                }
                Ok((n, multi))
            }
            _ => Err(Unreadable),
        }
    }

    /// A geometry [`Topology::need`] passed, rebuilt as GeoJSON. Its nesting is bounded there:
    /// `need` refuses a collection more than four deep, so this recursion is too.
    fn build(&self, g: &Json) -> Json {
        let ty = g.get("type").and_then(Json::as_str).unwrap_or("");
        let arcs = g.get("arcs").unwrap_or(&Json::Null);
        let coords = g.get("coordinates");
        match ty {
            "Point" => json!({"type": ty, "coordinates": coords.and_then(|c| self.point(c)).map_or(Json::Null, |p| pos_json(&p))}),
            "MultiPoint" => {
                let pts: Vec<Pos> = coords.and_then(Json::as_array).into_iter().flatten().filter_map(|p| self.point(p)).collect();
                json!({"type": ty, "coordinates": line_json(&pts)})
            }
            "LineString" => json!({"type": ty, "coordinates": line_json(&self.line(arcs))}),
            "MultiLineString" | "Polygon" => json!({"type": ty, "coordinates": rings_json(&self.rings(arcs))}),
            "MultiPolygon" => {
                let polys: Vec<Json> = arcs.as_array().into_iter().flatten().map(|p| rings_json(&self.rings(p))).collect();
                json!({"type": ty, "coordinates": polys})
            }
            _ => {
                let members = g.get("geometries").and_then(Json::as_array).into_iter().flatten();
                let gs: Vec<Json> = members.filter(|m| !empty_on_purpose(m)).map(|m| self.build(m)).collect();
                json!({"type": "GeometryCollection", "geometries": gs})
            }
        }
    }

    /// A TopoJSON geometry as GeoJSON, or why it can't be: checked and counted against the limit
    /// whole, then rebuilt. Also returns whether a multi-member collection was accepted and how
    /// many coordinates it took from the budget.
    fn geometry(&mut self, g: &Json, split_collections: bool) -> std::result::Result<(Json, bool, usize), Lost> {
        let (n, multi) = self.need(g, 0, split_collections)?;
        self.charge(n)?;
        Ok((self.build(g), multi, n))
    }
}

/// The arcs a geometry draws through (members of a collection too, as deep as [`Topology::need`]
/// reads them), added to `used`.
fn arcs_used(g: &Json, depth: usize, used: &mut std::collections::BTreeSet<usize>) {
    /// Arc ids in nested lists, at most three lists deep (a multi-polygon's).
    fn ids(v: &Json, depth: usize, used: &mut std::collections::BTreeSet<usize>) {
        match v {
            Json::Array(items) if depth < 3 => items.iter().for_each(|i| ids(i, depth + 1, used)),
            Json::Number(_) => {
                if let Some(i) = v.as_i64() {
                    let k = if i < 0 { !i } else { i };
                    used.extend(usize::try_from(k).ok());
                }
            }
            _ => {}
        }
    }
    if let Some(a) = g.get("arcs") {
        ids(a, 0, used);
    }
    if depth < 4 {
        for m in g.get("geometries").and_then(Json::as_array).into_iter().flatten() {
            arcs_used(m, depth + 1, used);
        }
    }
}

/// Marks in `lost`, by kind of geometry ([`KINDS`]), those of `g` (a collection's members each by its
/// own) that lose a height that isn't a number, a number past it, or one of two heights at a joint, in
/// a point or an arc they draw through. Returns how many joints lose one.
fn kinds_losing(topo: &Topology, g: &Json, depth: usize, lost: &mut [bool; 3]) -> usize {
    let kind = match g.get("type").and_then(Json::as_str) {
        Some("GeometryCollection") if depth < 4 => {
            let members = g.get("geometries").and_then(Json::as_array).into_iter().flatten();
            return members.fold(0usize, |n, m| n.saturating_add(kinds_losing(topo, m, depth + 1, lost)));
        }
        Some("Point" | "MultiPoint") => crate::GeometryType::Point,
        Some("LineString" | "MultiLineString") => crate::GeometryType::Polyline,
        Some("Polygon" | "MultiPolygon") => crate::GeometryType::Polygon,
        _ => return 0,
    };
    let joints = match g.get("arcs") {
        Some(arcs) if kind != crate::GeometryType::Point => topo.joints_differing(arcs, 0),
        _ => 0,
    };
    if let Some(lost) = KINDS.iter().position(|k| *k == kind).and_then(|slot| lost.get_mut(slot))
        && !*lost
    {
        *lost = if kind == crate::GeometryType::Point {
            points_where(g, 0, |p| height_unread(p) || has_more_numbers(p)) > 0
        } else {
            joints > 0
                || topo.arcs_lose && {
                    let mut used = std::collections::BTreeSet::new();
                    arcs_used(g, 0, &mut used);
                    used.iter().any(|i| topo.arc_loses(*i))
                }
        };
    }
    joints
}

/// Properties on nested geometries don't belong to the enclosing feature's property object.
/// Count what rebuilding cannot retain; JSON parsing already limits nesting, and this walk
/// independently stops at that same bound.
fn nested_properties(g: &Json, depth: usize) -> usize {
    if depth >= 128 {
        return 0;
    }
    g.get("geometries")
        .and_then(Json::as_array)
        .into_iter()
        .flatten()
        .map(|child| {
            child.get("properties").and_then(Json::as_object).map_or(0, Map::len).saturating_add(nested_properties(child, depth + 1))
        })
        .fold(0usize, usize::saturating_add)
}

/// A transform's scale and translate, for x and y; `None` when either can't be read.
fn read_transform(t: &Json) -> Option<([f64; 2], [f64; 2])> {
    let s = t.get("scale")?.as_array()?;
    let tr = t.get("translate")?.as_array()?;
    Some(([s.first()?.as_f64()?, s.get(1)?.as_f64()?], [tr.first()?.as_f64()?, tr.get(1)?.as_f64()?]))
}

/// Reads a TopoJSON topology into a layer per object. Cancel is looked at between arcs and
/// objects; parsing the whole document first, and an object's features once rebuilt, are steps
/// without a look.
pub fn read(file_name: &str, text: &str) -> Result<Vec<(Dataset, ReadReport)>> {
    read_with(file_name, text, MAX_COORDS, false)
}

pub(crate) fn read_for_import(file_name: &str, text: &str) -> Result<Vec<(Dataset, ReadReport)>> {
    read_with(file_name, text, MAX_COORDS, true)
}

/// [`read`], rebuilding at most `budget` coordinates from arcs.
fn read_with(file_name: &str, text: &str, budget: usize, split_collections: bool) -> Result<Vec<(Dataset, ReadReport)>> {
    let stem = std::path::Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("topology");
    let stem = stem.strip_suffix(".topo").unwrap_or(stem);
    let v: Json = serde_json::from_str(text.trim_start_matches('\u{feff}')).map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
    if v.get("type").and_then(Json::as_str) != Some("Topology") {
        return Err(DataError::Format(format!("{file_name}: not a TopoJSON topology")));
    }
    // A transform that is there but can't be read would leave every quantized position wrong, so
    // the file is refused rather than read as if unquantized.
    let transform = match v.get("transform") {
        None | Some(Json::Null) => None,
        Some(t) => Some(read_transform(t).ok_or_else(|| DataError::Format(format!("{file_name}: the transform can't be read")))?),
    };
    // Arcs: x and y delta-encoded integers with a transform, plain coordinates without; a
    // height is copied as is. A plain position that can't be read inside an arc is left out of it
    // and counted; one at its end (a joint), or a quantized one (every later position is a delta
    // from it), makes the arc unreadable.
    let mut total = 0usize;
    let (mut arcs, mut arcs_lost, mut arcs_heights_unread, mut arcs_more_numbers) = (Vec::new(), Vec::new(), Vec::new(), Vec::new());
    for a in v.get("arcs").and_then(Json::as_array).map(Vec::as_slice).unwrap_or_default() {
        // Read ahead, off the UI thread: a large file can be cancelled between arcs and objects.
        crate::progress::check()?;
        // An arc that isn't an array of positions can't be read either.
        let Some(positions) = a.as_array() else {
            arcs.push(None);
            arcs_lost.push(0);
            arcs_heights_unread.push(0);
            arcs_more_numbers.push(0);
            continue;
        };
        total += positions.len();
        if total > MAX_COORDS {
            return Err(DataError::Format(format!("{file_name}: too many arc coordinates")));
        }
        let pts: Option<Vec<Pos>> = match transform {
            Some(([sx, sy], [tx, ty])) => {
                let (mut x, mut y) = (0.0f64, 0.0f64);
                positions
                    .iter()
                    .map(|p| {
                        let [px, py, e] = position(p)?;
                        x += px;
                        y += py;
                        // Past f64's range, the position is unreadable: the arc is, as its later
                        // positions are deltas from it.
                        let pos = [x * sx + tx, y * sy + ty, e];
                        (pos[0].is_finite() && pos[1].is_finite()).then_some(pos)
                    })
                    .collect()
            }
            None => {
                let read: Vec<Option<Pos>> = positions.iter().map(position).collect();
                let ends = read.first().is_none_or(Option::is_some) && read.last().is_none_or(Option::is_some);
                ends.then(|| read.into_iter().flatten().collect::<Vec<Pos>>())
            }
        };
        arcs_lost.push(match (&pts, transform) {
            (Some(p), None) => positions.len() - p.len(),
            _ => 0,
        });
        // Only the positions the arc keeps: one left out is counted as left out, not as read.
        let kept = |test: fn(&Json) -> bool| match pts {
            Some(_) => positions.iter().filter(|p| position(p).is_some() && test(p)).count(),
            None => 0,
        };
        arcs_heights_unread.push(kept(height_unread));
        arcs_more_numbers.push(kept(has_more_numbers));
        arcs.push(pts);
    }
    let mut topo = Topology { arcs, arcs_lost, arcs_heights_unread, arcs_more_numbers, arcs_lose: false, transform, budget };
    topo.arcs_lose = (0..topo.arcs.len()).any(|i| topo.arc_loses(i));
    let objects = v.get("objects").and_then(Json::as_object).ok_or_else(|| DataError::Format(format!("{file_name}: no objects")))?;
    let mut out = read_objects(&mut topo, objects, stem, budget, split_collections)?;
    if objects.len() > MAX_OBJECTS
        && let Some((_, rep)) = out.first_mut()
    {
        rep.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedOverLimit,
            format!(
                "{} left out past the limit of {MAX_OBJECTS} objects: only the first {MAX_OBJECTS} are read",
                counted(objects.len() - MAX_OBJECTS, "object", "objects")
            ),
        ));
    }
    if out.is_empty() {
        return Err(DataError::Format(format!("{file_name}: no objects")));
    }
    Ok(out)
}

/// Reads up to `MAX_OBJECTS` topology objects. When `split_collections` is enabled and a rebuilt
/// multi-member collection consumes arc coordinates that leave a later geometry cut at `budget`,
/// falls back to the non-splitting reader so ordinary geometries are never displaced.
fn read_objects(
    topo: &mut Topology,
    objects: &Map<String, Json>,
    stem: &str,
    budget: usize,
    split_collections: bool,
) -> Result<Vec<(Dataset, ReadReport)>> {
    let mut out = Vec::new();
    let mut charged_multi = false;
    for (name, obj) in objects.iter().take(MAX_OBJECTS) {
        crate::progress::check()?;
        let title = if objects.len() == 1 { stem.to_string() } else { format!("{stem} {name}") };
        let (layer, cut_after_multi) = read_object(topo, name, obj, &title, budget, split_collections, &mut charged_multi)?;
        if split_collections && cut_after_multi {
            drop(out);
            topo.budget = budget;
            return read_objects(topo, objects, stem, budget, false);
        }
        out.push(layer);
    }
    Ok(out)
}

/// Reads one topology object into a dataset and report. When `split_collections` is enabled and
/// splitting exceeds the GeoJSON memory budget, falls back to the non-splitting TopoJSON path so
/// unsupported collection features retain their properties with null geometry.
fn read_object(
    topo: &mut Topology,
    name: &str,
    obj: &Json,
    title: &str,
    budget: usize,
    split_collections: bool,
    charged_multi: &mut bool,
) -> Result<((Dataset, ReadReport), bool)> {
    let budget_before = topo.budget;
    let charged_before = *charged_multi;
    // A collection without a list of geometries holds nothing that can be read.
    let mut no_list = false;
    let members: Vec<&Json> = match obj.get("type").and_then(Json::as_str) {
        Some("GeometryCollection") => match obj.get("geometries").and_then(Json::as_array) {
            Some(g) => g.iter().collect(),
            None => {
                no_list = true;
                Vec::new()
            }
        },
        _ => vec![obj],
    };
    let split_memory = usize::try_from(crate::io::max_bytes().saturating_mul(crate::io::MEMORY_PER_BYTE)).unwrap_or(usize::MAX);
    if split_collections && !split_rebuild_fits(topo, obj, &members, split_memory)? {
        drop(members);
        return read_object(topo, name, obj, title, budget, false, charged_multi);
    }
    // Geometries that couldn't be read, those left out at the coordinate limit, and the arcs
    // drawn through by those rebuilt.
    let (mut bad, mut cut, mut properties_left_out) = (0usize, 0usize, 0usize);
    let (mut point_heights, mut point_numbers) = (0usize, 0usize);
    // The kinds of geometry that lost some, so a layer split from the others isn't said to lack any.
    let (mut lost_kinds, mut joints) = ([false; 3], 0usize);
    let mut used = std::collections::BTreeSet::new();
    let (mut has_multi, mut cut_after_multi) = (false, false);
    let features: Vec<Json> = members
        .into_iter()
        .map(|g| {
            properties_left_out = properties_left_out.saturating_add(nested_properties(g, 0));
            let geometry = if empty_on_purpose(g) {
                Json::Null
            } else {
                match topo.geometry(g, split_collections) {
                    Ok((geometry, multi, coords)) => {
                        has_multi |= multi;
                        *charged_multi |= multi && coords > 0;
                        arcs_used(g, 0, &mut used);
                        point_heights = point_heights.saturating_add(points_where(g, 0, height_unread));
                        point_numbers = point_numbers.saturating_add(points_where(g, 0, has_more_numbers));
                        joints = joints.saturating_add(kinds_losing(topo, g, 0, &mut lost_kinds));
                        geometry
                    }
                    Err(Unreadable) => {
                        bad += 1;
                        Json::Null
                    }
                    Err(Lost::Cut) => {
                        cut += 1;
                        cut_after_multi |= *charged_multi;
                        Json::Null
                    }
                }
            };
            let mut props = g.get("properties").and_then(Json::as_object).cloned().unwrap_or_else(Map::new);
            if let Some(id) = g.get("id")
                && !props.contains_key("id")
            {
                props.insert("id".into(), id.clone());
            }
            json!({"type": "Feature", "properties": props, "geometry": geometry})
        })
        .collect();
    if split_collections && cut_after_multi {
        return Ok(((Dataset::new(String::new(), crate::GeometryType::None, Vec::new()), ReadReport::default()), true));
    }
    let mut fc_obj = Map::with_capacity(2);
    fc_obj.insert("type".into(), Json::String("FeatureCollection".into()));
    fc_obj.insert("features".into(), Json::Array(features));
    let fc = Json::Object(fc_obj);
    let (mut ds, mut rep) = if split_collections && has_multi {
        let split_read = {
            let text = fc.to_string();
            drop(fc);
            let left = split_memory.saturating_sub(crate::memory::allocation_block(text.capacity()));
            crate::io::read_geojson_collections_within(&text, title, left)
        };
        match split_read {
            Ok(read) => read,
            Err(DataError::Cancelled) => return Err(DataError::Cancelled),
            Err(_) => {
                drop(used);
                topo.budget = budget_before;
                *charged_multi = charged_before;
                return read_object(topo, name, obj, title, budget, false, charged_multi);
            }
        }
    } else {
        let text = fc.to_string();
        drop(fc);
        crate::io::read_geojson(&text, title)?
    };
    if properties_left_out > 0 {
        let what = if properties_left_out == 1 {
            "1 property on a nested geometry was".to_string()
        } else {
            format!("{properties_left_out} properties on nested geometries were")
        };
        rep.messages.push(format!("{what} left out: only each feature's own properties are read"));
    }
    // Geometries left out are said with why; their features are kept, with their attributes,
    // so they aren't counted as skipped.
    if bad > 0 {
        rep.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedGeometry, format!(
            "{} couldn't be read (unreadable coordinates or arcs, a member of a collection that can't be read, or a kind of geometry not read): kept as features without geometry",
            counted(bad, "geometry", "geometries")
        )));
    }
    if cut > 0 {
        rep.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedGeometry,
            format!(
                "{} left out at the limit of {budget} coordinates rebuilt from the file's arcs: kept as features without geometry",
                counted(cut, "geometry", "geometries")
            ),
        ));
    }
    let lost: usize = used.iter().filter_map(|i| topo.arcs_lost.get(*i)).sum();
    if lost > 0 {
        rep.messages.push(format!(
            "{} in its arcs couldn't be read: left out of the lines and rings drawn through them",
            counted(lost, "position", "positions")
        ));
    }
    let heights = used.iter().filter_map(|i| topo.arcs_heights_unread.get(*i)).fold(point_heights, |n, h| n.saturating_add(*h));
    if heights > 0 {
        rep.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedZm,
            format!("{} with a third member that isn't a number read without a height", counted(heights, "position", "positions")),
        ));
    }
    let numbers = used.iter().filter_map(|i| topo.arcs_more_numbers.get(*i)).fold(point_numbers, |n, more| n.saturating_add(*more));
    // A layer not split holds every kind, whichever it is said to be of.
    let whole = rep.split.is_empty();
    for layer in std::iter::once(&mut ds).chain(&mut rep.split) {
        layer.zm_dropped |= KINDS.iter().zip(lost_kinds).any(|(kind, lost)| lost && (whole || *kind == layer.geometry_type));
    }
    if joints > 0 {
        rep.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedZm,
            format!("{} where two arcs meet at different heights: the first arc's was kept", counted(joints, "place", "places")),
        ));
    }
    if numbers > 0 {
        rep.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedZm,
            format!(
                "{} had more numbers than x, y and a height, which were dropped: TopoJSON doesn't say what they are",
                counted(numbers, "position", "positions")
            ),
        ));
    }
    if no_list {
        rep.messages.push(format!("object {name} is a geometry collection without a list of geometries: nothing in it was read"));
    }
    // Even an object read without splitting may have lost coordinates to a previous split.
    Ok(((ds, rep), cut_after_multi))
}

/// Budget the rebuilt tree and its serialized text before expanding a split object. Shared arcs
/// can expand it far beyond its input size. An ordinary read retains its own limits.
fn split_rebuild_fits(topo: &Topology, obj: &Json, members: &[&Json], memory: usize) -> Result<bool> {
    if !members.iter().any(|g| g.get("type").and_then(Json::as_str) == Some("GeometryCollection")) {
        return Ok(true);
    }
    let mut remaining = topo.budget;
    let mut has_multi = false;
    for g in members {
        crate::progress::check()?;
        if let Ok((coords, multi)) = topo.need(g, 0, true)
            && let Some(left) = remaining.checked_sub(coords)
        {
            remaining = left;
            has_multi |= multi;
        }
    }
    if !has_multi {
        return Ok(true);
    }
    // Allow for cloned properties and structure, including JSON escaping (up to six bytes per byte).
    let structure = crate::io::geojson_decoded_bytes(obj).saturating_mul(8);
    // A position adds a temporary Pos, JSON slots in a coordinate array, and up to three formatted
    // f64s with delimiters. Allow for the temporary JSON and growth of the serialization buffer.
    let per_position = (size_of::<Pos>() + size_of::<Json>() + crate::memory::allocation_block(3 * size_of::<Json>()) + 80) * 2;
    let workspace = structure.saturating_add(topo.budget.saturating_sub(remaining).saturating_mul(per_position));
    Ok(workspace <= memory)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Geometry, GeometryType};
    use rustgis_geom::Coord;

    // The TopoJSON specification's example: a point, a line and a polygon, quantized.
    const TOPO: &str = r#"{"type":"Topology","transform":{"scale":[0.0005000500050005,0.00010001000100010001],"translate":[100,0]},
"objects":{"example":{"type":"GeometryCollection","geometries":[
{"type":"Point","properties":{"prop0":"value0"},"coordinates":[4000,5000]},
{"type":"LineString","properties":{"prop0":"value0","prop1":0},"arcs":[0]},
{"type":"Polygon","properties":{"prop0":"value0","prop1":{"this":"that"}},"arcs":[[-2]]}]}},
"arcs":[[[4000,0],[1999,9999],[2000,-9999],[2000,9999]],[[0,0],[0,9999],[2000,0],[0,-9999],[-2000,0]]]}"#;

    #[test]
    fn nested_geometry_properties_are_said_without_losing_outer_properties() {
        let topology = |nested: bool| {
            json!({"type":"Topology", "arcs":[], "objects":{"o":{
            "type":"GeometryCollection", "geometries":[{"type":"GeometryCollection", "properties":{"outer":"kept"},
                "geometries":[{"type":"Point", "coordinates":[1,2], "properties":if nested { json!({"inner":42}) } else { json!({}) }}]}]
        }}}).to_string()
        };
        for nested in [false, true] {
            let layers = read("nested.topojson", &topology(nested)).unwrap();
            let (ds, report) = &layers[0];
            assert_eq!(ds.features.len(), 1);
            assert_eq!(ds.value(0, ds.field_index("outer").unwrap()), &crate::Value::Text("kept".into()));
            assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
            assert_eq!(report.messages.iter().any(|m| m.contains("1 property on a nested geometry was left out")), nested);
            if !nested {
                assert!(report.messages.is_empty(), "{report:?}");
            }
        }
    }

    #[test]
    fn reads_the_specification_example() {
        assert!(looks_like_topojson(TOPO));
        assert!(!looks_like_topojson(r#"{"type": "Feature", "properties": {"kind": "Topology"}}"#));
        // A multi-byte character across byte 512.
        let padded = format!("{{\"type\": \"Topology\", \"x\": \"{}é\"}}", "a".repeat(480));
        assert!(looks_like_topojson(&padded));
        let layers = read("example.topojson", TOPO).unwrap();
        assert_eq!(layers.len(), 1);
        let ds = &layers[0].0;
        assert_eq!(ds.name, "example");
        assert_eq!(ds.features.len(), 3);
        let Some(Geometry::Point(p)) = &ds.features[0].geometry else { panic!() };
        assert!((p.x - 102.0).abs() < 1e-3 && (p.y - 0.5).abs() < 1e-3, "{p:?}");
        let Some(Geometry::Line(l)) = &ds.features[1].geometry else { panic!() };
        assert_eq!(l[0].len(), 4);
        assert!((l[0][3].x - 105.0).abs() < 1e-3);
        // The polygon is arc 1 reversed: still a closed ring of 5.
        let Some(Geometry::Polygon(poly)) = &ds.features[2].geometry else { panic!() };
        assert_eq!(poly[0][0].len(), 5);
        assert_eq!(poly[0][0].first(), poly[0][0].last());
        assert!(poly[0][0].iter().all(|c: &Coord| (100.0 - 1e-3..=101.0 + 1e-3).contains(&c.x)), "{:?}", poly[0][0]);
        assert_ne!(ds.geometry_type, GeometryType::None);
    }

    #[test]
    fn json_topologies_read_every_object() {
        let two = r#"{"type":"Topology","objects":{"a":{"type":"Point","coordinates":[1,2]},"b":{"type":"Point","coordinates":[3,4]}},"arcs":[]}"#;
        let layers = crate::io::read_layers("us.json", two.as_bytes()).unwrap();
        assert_eq!(layers.len(), 2);
        // The first alone says what else the file holds.
        let (ds, rep) = crate::io::read_bytes("us.json", two.as_bytes()).unwrap();
        assert_eq!(ds.features.len(), 1);
        assert!(rep.messages.iter().any(|m| m.contains("also holds")), "{:?}", rep.messages);
    }

    /// The heights of each feature read from `text`, whether the layer is marked as having lost
    /// some, and what the read says.
    type Read = (Vec<Option<Vec<f64>>>, bool, Vec<String>);
    fn heights(text: &str) -> Read {
        let (ds, rep) = read("z.topojson", text).unwrap().remove(0);
        let z = ds.features.rows().map(|r| r.zm().as_deref().and_then(crate::Zm::z).map(<[f64]>::to_vec)).collect();
        (z, ds.zm_dropped, rep.messages.texts().map(str::to_string).collect())
    }

    #[test]
    fn heights_are_kept_and_other_numbers_said_dropped() {
        // The specification's example has no heights.
        let (z, lost, said) = heights(TOPO);
        assert!(z.iter().all(Option::is_none) && !lost && said.is_empty(), "{z:?} {said:?}");

        // A quantized arc with a height on one position; the point and the line use it, the
        // polygon doesn't. The height is copied, not delta-decoded or scaled.
        let quantized = r#"{"type":"Topology","transform":{"scale":[1,1],"translate":[0,0]},
"objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"Point","coordinates":[1,2,30]},
{"type":"LineString","arcs":[0]},
{"type":"Polygon","arcs":[[1]]}]}},
"arcs":[[[0,0],[1,1,12.5]],[[0,0],[0,1],[1,0],[-1,-1]]]}"#;
        let (z, lost, said) = heights(quantized);
        assert!(!lost && said.is_empty(), "{said:?}");
        assert_eq!(z[0], Some(vec![30.0]));
        let line = z[1].as_ref().unwrap();
        assert!(line[0].is_nan() && line[1] == 12.5, "{line:?}");
        assert_eq!(z[2], None);

        // Without a transform: a height on a plain arc, read through a reversed index.
        let plain = r#"{"type":"Topology","objects":{"o":{"type":"LineString","arcs":[-1]}},
"arcs":[[[10,10,100],[11,11,101]]]}"#;
        let (z, lost, said) = heights(plain);
        assert!(z == [Some(vec![101.0, 100.0])] && !lost && said.is_empty(), "{z:?} {said:?}");
        // The x and y read are unchanged by the height.
        let (ds, _) = read("z.topojson", plain).unwrap().remove(0);
        let Some(Geometry::Line(l)) = &ds.features[0].geometry else { panic!() };
        assert_eq!((l[0][0].x, l[0][0].y, l[0][1].x), (11.0, 11.0, 10.0));

        // A measure (a fourth number) is dropped, never taken for a height, in a point or an arc.
        let measure = r#"{"type":"Topology","objects":{"o":{"type":"MultiPoint","coordinates":[[1,2,null,7],[3,4]]}},"arcs":[]}"#;
        let more = "which were dropped: TopoJSON doesn't say what they are";
        let (z, lost, said) = heights(measure);
        assert!(z == [None] && lost && said == [format!("1 position had more numbers than x, y and a height, {more}")], "{z:?} {said:?}");
        let arc = r#"{"type":"Topology","objects":{"o":{"type":"LineString","arcs":[0]}},"arcs":[[[0,0,1,7],[1,1,2,8]]]}"#;
        let (z, lost, said) = heights(arc);
        assert!(z == [Some(vec![1.0, 2.0])] && lost, "{z:?}");
        assert_eq!(said, [format!("2 positions had more numbers than x, y and a height, {more}")]);

        // A null third value is no height.
        let null = r#"{"type":"Topology","objects":{"o":{"type":"Point","coordinates":[1,2,null]}},"arcs":[]}"#;
        let (z, lost, said) = heights(null);
        assert!(z == [None] && !lost && said.is_empty(), "{z:?} {said:?}");
    }

    /// A collection split by type marks only the layers of the kinds that lost a number or height.
    #[test]
    fn a_split_marks_only_the_kinds_that_lost_heights() {
        let text = |point: &str, line: &str| {
            format!(
                r#"{{"type":"Topology","objects":{{"o":{{"type":"GeometryCollection","geometries":[{{"type":"GeometryCollection","geometries":[
{{"type":"Point","coordinates":[1,2,{point}]}},{{"type":"LineString","arcs":[0]}},{{"type":"Polygon","arcs":[[1]]}}]}}]}}}},
"arcs":[[[0,0,1],[1,1,{line}]],[[0,0],[1,0],[1,1],[0,0]]]}}"#
            )
        };
        use GeometryType::{Point, Polyline};
        for (point, line, expected) in
            [("3,4", "2", vec![Point]), ("3", "2,7", vec![Polyline]), ("\"a\"", "\"b\"", vec![Point, Polyline]), ("3", "2", vec![])]
        {
            let (ds, rep) = read_for_import("s.topojson", &text(point, line)).unwrap().remove(0);
            assert_eq!(rep.split.len(), 2, "{rep:?}");
            let mut lost: Vec<_> = std::iter::once(&ds).chain(&rep.split).filter(|d| d.zm_dropped).map(|d| d.geometry_type).collect();
            lost.sort_by_key(|kind| KINDS.iter().position(|k| k == kind));
            assert_eq!(lost, expected, "{point} {line}");
            let coded = rep.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedZm)).count();
            assert_eq!(coded, usize::from(!expected.is_empty()), "{point} {line}: {:?}", rep.messages);
        }
    }

    #[test]
    fn a_height_on_a_shared_joint_is_kept() {
        // Only the second arc's first position, the joint written once, has a height.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"LineString","arcs":[0,1]}},
"arcs":[[[0,0],[1,1]],[[1,1,5],[2,2]]]}"#;
        let (z, lost, said) = heights(text);
        assert!(!lost && said.is_empty(), "{said:?}");
        let line = z[0].as_ref().unwrap();
        assert!(line.len() == 3 && line[0].is_nan() && line[1] == 5.0 && line[2].is_nan(), "{line:?}");
    }

    #[test]
    fn an_arc_with_an_unreadable_position_is_not_read() {
        // Quantized: leaving out the bad delta would move (1,1) to where (x+1, 6) should be.
        let quantized = r#"{"type":"Topology","transform":{"scale":[1,1],"translate":[0,0]},
"objects":{"o":{"type":"GeometryCollection","geometries":[{"type":"LineString","arcs":[0]},{"type":"LineString","arcs":[1]}]}},
"arcs":[[[0,0],["x",5],[1,1]],[[0,0],[1,1]]]}"#;
        let (ds, rep) = read("q.topojson", quantized).unwrap().remove(0);
        assert_eq!(rep.skipped, 0);
        assert!(rep.messages.iter().any(|m| m.starts_with("1 geometry couldn't be read")), "{:?}", rep.messages);
        assert!(ds.features[0].geometry.is_none());
        let Some(Geometry::Line(l)) = &ds.features[1].geometry else { panic!() };
        assert_eq!((l[0][1].x, l[0][1].y), (1.0, 1.0));
        // An arc that isn't an array: the same.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"LineString","arcs":[0]}},"arcs":[5]}"#;
        let (_, rep) = read("p.topojson", text).unwrap().remove(0);
        assert_eq!(rep.skipped, 0);
    }

    /// A third member that isn't a number (text, true) is read without a height, counted in one
    /// notice per layer, for points and arcs alike; numeric heights, or none, say nothing.
    #[test]
    fn a_height_that_isnt_a_number_is_said() {
        let said = |text: &str| -> Vec<String> {
            let (_, rep) = read("h.topojson", text).unwrap().remove(0);
            rep.messages.texts().filter(|m| m.contains("read without a height")).map(str::to_string).collect()
        };
        let lossy = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"Point","coordinates":[1,2,"10"]},{"type":"MultiPoint","coordinates":[[1,2,true],[3,4,5]]},{"type":"LineString","arcs":[0]}]}},
"arcs":[[[0,0,"a"],[1,1,2],[2,2,"b"]]]}"#;
        assert_eq!(said(lossy), ["4 positions with a third member that isn't a number read without a height"]);
        let clean = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"Point","coordinates":[1,2,10]},{"type":"Point","coordinates":[1,2,null]},{"type":"LineString","arcs":[0]}]}},
"arcs":[[[0,0,1],[1,1]]]}"#;
        assert!(said(clean).is_empty());
        // A position left out of its arc isn't also read without a height; a member of a Point
        // (not a collection) isn't read, so isn't counted either.
        let left_out = r#"{"type":"Topology","objects":{"o":{"type":"Point","coordinates":[0,0],
"geometries":[{"type":"Point","coordinates":[3,4,"bad"]}]},"p":{"type":"LineString","arcs":[0]}},
"arcs":[[[0,0],[null,1,"bad"],[2,2]]]}"#;
        for (_, rep) in read("h.topojson", left_out).unwrap() {
            assert!(!rep.messages.iter().any(|m| m.contains("read without a height")), "{:?}", rep.messages);
        }
    }

    #[test]
    fn a_plain_position_not_read_is_left_out_of_its_arc_and_said() {
        // Plain coordinates aren't deltas: the arc keeps its other positions, and the file says
        // how many it left out.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"LineString","arcs":[0]}},"arcs":[[[0,0],[null,1],[2,2]]]}"#;
        let (ds, rep) = read("p.topojson", text).unwrap().remove(0);
        assert_eq!(rep.skipped, 0);
        let Some(Geometry::Line(l)) = &ds.features[0].geometry else { panic!("{:?}", rep.messages) };
        assert_eq!((l[0].len(), l[0][1].x), (2, 2.0));
        assert!(rep.messages.iter().any(|m| m.starts_with("1 position in its arcs couldn't be read")), "{:?}", rep.messages);
    }

    #[test]
    fn geometries_not_read_are_said_whatever_the_cause() {
        // A point has no arcs: the notice doesn't blame them. Two: the plural.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"Point","coordinates":["x",1]},{"type":"Sphere"},{"type":"Point","coordinates":[1,2]}]}},"arcs":[]}"#;
        let (ds, rep) = read("g.topojson", text).unwrap().remove(0);
        assert_eq!((ds.features.len(), rep.skipped), (3, 0));
        assert!(
            rep.messages.iter().any(|m| m.starts_with("2 geometries couldn't be read") && m.ends_with("kept as features without geometry")),
            "{:?}",
            rep.messages
        );
    }

    #[test]
    fn the_coordinate_limit_is_said_as_such() {
        // Three lines of 2 coordinates each, with room for 4: the third is cut, not unreadable.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"LineString","arcs":[0]},{"type":"LineString","arcs":[0]},{"type":"LineString","arcs":[0]}]}},
"arcs":[[[0,0],[1,1]]]}"#;
        let (ds, rep) = read_with("l.topojson", text, 4, false).unwrap().remove(0);
        assert_eq!((ds.features.len(), rep.skipped), (3, 0));
        // The limit said is the one used.
        assert!(rep.messages.iter().any(|m| m.starts_with("1 geometry left out at the limit of 4 coordinates")), "{:?}", rep.messages);
        assert!(rep.messages.iter().all(|m| !m.contains("couldn't be read")), "{:?}", rep.messages);

        // A nested collection at the limit is said as such too (one member, which GeoJSON holds).
        let nested = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"GeometryCollection","geometries":[{"type":"LineString","arcs":[0]}]}]}},
"arcs":[[[0,0],[1,1]]]}"#;
        let (_, rep) = read_with("n.topojson", nested, 1, false).unwrap().remove(0);
        assert!(rep.messages.iter().any(|m| m.starts_with("1 geometry left out at the limit of 1")), "{:?}", rep.messages);
    }

    #[test]
    fn a_collection_the_reader_cannot_keep_takes_no_coordinates() {
        // Two lines in a collection (4 coordinates) can't be kept: GeoJSON holds one member. It is
        // said unreadable and takes nothing from the limit of 2, so the line after it is read.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"GeometryCollection","geometries":[{"type":"LineString","arcs":[0]},{"type":"LineString","arcs":[0]}]},
{"type":"LineString","arcs":[0]}]}},"arcs":[[[0,0],[1,1]]]}"#;
        let (ds, rep) = read_with("c.topojson", text, 2, false).unwrap().remove(0);
        assert!(ds.features[0].geometry.is_none(), "{:?}", rep.messages);
        assert!(ds.features[1].geometry.is_some(), "{:?}", rep.messages);
        assert!(rep.messages.iter().any(|m| m.starts_with("1 geometry couldn't be read")), "{:?}", rep.messages);
        assert!(rep.messages.iter().all(|m| !m.contains("limit")), "{:?}", rep.messages);
    }

    #[test]
    fn a_member_that_is_not_an_object_is_said() {
        // A number and an array are not empty geometries: each is said unreadable, not dropped.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[5,[1,2],{"type":"Point","coordinates":[1,2]}]}},"arcs":[]}"#;
        let (ds, rep) = read("m.topojson", text).unwrap().remove(0);
        assert_eq!((ds.features.len(), rep.skipped), (3, 0));
        assert!(rep.messages.iter().any(|m| m.starts_with("2 geometries couldn't be read")), "{:?}", rep.messages);
        let top = r#"{"type":"Topology","objects":{"o":5},"arcs":[]}"#;
        let (ds, rep) = read("m.topojson", top).unwrap().remove(0);
        assert_eq!(ds.features.len(), 1);
        assert!(rep.messages.iter().any(|m| m.starts_with("1 geometry couldn't be read")), "{:?}", rep.messages);
    }

    #[test]
    fn a_transform_that_cant_be_read_refuses_the_file() {
        let text = r#"{"type":"Topology","transform":{"scale":"x","translate":[0,0]},"objects":{"o":{"type":"Point","coordinates":[1,2]}},"arcs":[]}"#;
        assert!(read("t.topojson", text).is_err());
        // Absent, or null, there is no transform to read.
        let none = r#"{"type":"Topology","transform":null,"objects":{"o":{"type":"Point","coordinates":[1,2]}},"arcs":[]}"#;
        assert!(read("t.topojson", none).is_ok());
    }

    #[test]
    fn objects_past_the_limit_are_said() {
        let objects: Vec<String> = (0..=MAX_OBJECTS).map(|i| format!("\"o{i}\":{{\"type\":\"Point\",\"coordinates\":[1,2]}}")).collect();
        let text = format!(r#"{{"type":"Topology","objects":{{{}}},"arcs":[]}}"#, objects.join(","));
        let layers = read("many.topojson", &text).unwrap();
        assert_eq!(layers.len(), MAX_OBJECTS);
        assert!(layers[0].1.messages.iter().any(|m| m.starts_with("1 object left out past the limit of 64")), "{:?}", layers[0].1.messages);
    }

    #[test]
    fn geometries_failing_on_an_arc_copy_nothing() {
        // Each multi-line names arc 0 (2 coordinates), then an arc the file doesn't hold. Arcs
        // are checked before any is copied, so these copy nothing and take nothing from the limit
        // (2): however many there are, the line after them is still read, and nothing is blamed
        // on the limit.
        let bad = r#"{"type":"MultiLineString","arcs":[[0],[9]]}"#;
        let text = format!(
            r#"{{"type":"Topology","objects":{{"o":{{"type":"GeometryCollection","geometries":[{bad},{bad},{bad},{{"type":"LineString","arcs":[0]}}]}}}},"arcs":[[[0,0],[1,1]]]}}"#
        );
        let (ds, rep) = read_with("w.topojson", &text, 2, false).unwrap().remove(0);
        assert_eq!(rep.skipped, 0);
        assert!(ds.features[3].geometry.is_some(), "{:?}", rep.messages);
        assert!(rep.messages.iter().any(|m| m.starts_with("3 geometries couldn't be read")), "{:?}", rep.messages);
        assert!(rep.messages.iter().all(|m| !m.contains("limit")), "{:?}", rep.messages);
    }

    #[test]
    fn a_geometry_not_read_gives_back_its_coordinates() {
        // The first line uses arc 0 (2 coordinates), then an arc the file doesn't hold: it isn't
        // read, and its 2 coordinates don't count against the limit of 2, so the second is read.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"MultiLineString","arcs":[[0],[9]]},{"type":"LineString","arcs":[0]}]}},"arcs":[[[0,0],[1,1]]]}"#;
        let (ds, rep) = read_with("b.topojson", text, 2, false).unwrap().remove(0);
        assert!(ds.features[1].geometry.is_some(), "{:?}", rep.messages);
        assert!(rep.messages.iter().all(|m| !m.contains("limit")), "{:?}", rep.messages);
    }

    #[test]
    fn a_collection_without_geometries_and_members_without_a_type_are_said() {
        let no_list = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":5}},"arcs":[]}"#;
        let (_, rep) = read("n.topojson", no_list).unwrap().remove(0);
        assert_eq!(rep.skipped, 0);
        assert!(rep.messages.iter().any(|m| m.contains("without a list of geometries")), "{:?}", rep.messages);

        // Arcs without a type, with a number for one, or with a null type can't be read; a null
        // type, the text "null" or no type, with nothing else, holds nothing to lose.
        let types = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"arcs":[0]},{"type":7,"arcs":[0]},{"type":null,"arcs":[0]},{"type":"null"},{"type":null},{"properties":{"a":1}}]}},"arcs":[[[0,0],[1,1]]]}"#;
        let (ds, rep) = read("t.topojson", types).unwrap().remove(0);
        assert_eq!((ds.features.len(), rep.skipped), (6, 0));
        assert!(rep.messages.iter().any(|m| m.starts_with("3 geometries couldn't be read")), "{:?}", rep.messages);

        // Inside a collection, a null member is left out without a notice.
        let nested = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"GeometryCollection","geometries":[{"type":null},{"type":"Point","coordinates":[1,2]}]}]}},"arcs":[]}"#;
        let (_, rep) = read("n.topojson", nested).unwrap().remove(0);
        assert!(rep.messages.is_empty(), "{:?}", rep.messages);
    }

    #[test]
    fn collection_members_left_out_are_said() {
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[1,2]},{"type":"LineString","arcs":[9]}]}]}},"arcs":[]}"#;
        let (_, rep) = read("c.topojson", text).unwrap().remove(0);
        assert!(rep.messages.iter().any(|m| m.starts_with("1 geometry couldn't be read")), "{:?}", rep.messages);
        // Counted for each object: a second object without losses says nothing of them.
        let two = r#"{"type":"Topology","objects":{
"a":{"type":"GeometryCollection","geometries":[{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[1,2]},{"type":"LineString","arcs":[9]}]}]},
"b":{"type":"Point","coordinates":[3,4]}},"arcs":[]}"#;
        let layers = read("c.topojson", two).unwrap();
        assert!(layers[1].1.messages.iter().all(|m| !m.contains("members")), "{:?}", layers[1].1.messages);
    }

    #[test]
    fn a_geometry_not_read_isnt_counted_as_dropping_numbers() {
        // The first geometry's arc doesn't exist, and no other uses the arc with measures; the
        // second has one.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"LineString","arcs":[5]},
{"type":"Point","coordinates":[1,2,3,4]}]}},"arcs":[[[0,0,9,9],[1,1,9,9]]]}"#;
        let (ds, rep) = read("z.topojson", text).unwrap().remove(0);
        assert_eq!(rep.skipped, 0);
        assert!(ds.zm_dropped && rep.messages.iter().any(|m| m.starts_with("1 position had more numbers")), "{:?}", rep.messages);
    }

    #[test]
    fn a_joint_of_two_heights_is_said() {
        let layer = |types: &str, arcs: &str| {
            let text =
                format!(r#"{{"type":"Topology","objects":{{"o":{{"type":"GeometryCollection","geometries":[{types}]}}}},"arcs":{arcs}}}"#);
            let (ds, rep) = read("j.topojson", &text).unwrap().remove(0);
            let said: Vec<String> = rep.messages.iter().map(|m| m.text.clone()).collect();
            let coded = rep.messages.iter().all(|m| m.loss == Some(crate::loss::LossCode::DroppedZm));
            assert!(coded && ds.zm_dropped != said.is_empty(), "{said:?}");
            said
        };
        let note = |n: &str| vec![format!("{n} where two arcs meet at different heights: the first arc's was kept")];
        let line = r#"{"type":"LineString","arcs":[0,1]}"#;
        assert_eq!(layer(line, "[[[0,0,1],[1,1,2]],[[1,1,5],[2,2,3]]]"), note("1 place"));
        // Reversed, arc 1 starts where it ends as read.
        assert_eq!(layer(r#"{"type":"LineString","arcs":[0,-2]}"#, "[[[0,0,1],[1,1,2]],[[2,2,3],[1,1,5]]]"), note("1 place"));
        // Each geometry drawn through the joint loses its own.
        let polygon = r#"{"type":"Polygon","arcs":[[0,1]]}"#;
        assert_eq!(layer(&format!("{line},{line}"), "[[[0,0,1],[1,1,2]],[[1,1,5],[2,2,3]]]"), note("2 places"));
        assert_eq!(layer(polygon, "[[[0,0,1],[1,1,2],[1,0,2]],[[1,0,4],[0,0,1]]]"), note("1 place"));
        // An arc of one position between them is the joint alone.
        assert_eq!(layer(r#"{"type":"LineString","arcs":[0,2,1]}"#, "[[[0,0,1],[1,1,2]],[[1,1,5],[2,2,3]],[[1,1]]]"), note("1 place"));
        // The same height, or one arc without any, loses nothing; nor does an arc drawn alone.
        for arcs in ["[[[0,0,1],[1,1,2]],[[1,1,2],[2,2,3]]]", "[[[0,0,1],[1,1]],[[1,1,5],[2,2,3]]]", "[[[0,0],[1,1,2]],[[1,1],[2,2]]]"] {
            assert!(layer(line, arcs).is_empty(), "{arcs}");
        }
        assert!(layer(r#"{"type":"LineString","arcs":[1]}"#, "[[[0,0,1],[1,1,2]],[[1,1,5],[2,2,3]]]").is_empty());
    }

    #[test]
    fn a_layer_of_several_kinds_is_marked_for_any_that_loses_numbers() {
        // Not split, so the layer is of lines and holds the point too.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"LineString","arcs":[0]},{"type":"LineString","arcs":[0]},{"type":"Point","coordinates":[1,2,3,4]}]}},"arcs":[[[0,0,1],[1,1,2]]]}"#;
        let (ds, rep) = read("z.topojson", text).unwrap().remove(0);
        assert!(rep.split.is_empty() && ds.zm_dropped, "{:?} {:?}", ds.geometry_type, rep.messages);
    }

    #[test]
    fn junk_is_refused() {
        assert!(read("x.topojson", "{}").is_err());
        assert!(read("x.topojson", "not json").is_err());
        let bad_arc = r#"{"type":"Topology","objects":{"a":{"type":"LineString","arcs":[7]}},"arcs":[]}"#;
        let (_, rep) = read("x.topojson", bad_arc).unwrap().remove(0);
        assert_eq!(rep.skipped, 0);
        for cut in (0..TOPO.len()).step_by(11) {
            let _ = read("x.topojson", TOPO.get(..cut).unwrap_or(""));
        }
    }

    #[test]
    fn a_plain_arc_whose_end_cant_be_read_isnt_joined_across_the_gap() {
        // Arc 1's first position, the joint with arc 0, can't be read: leaving it out would drop
        // (5,5) as the joint and draw a segment from (1,1) to (6,6) that isn't in the file.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"LineString","arcs":[0,1]}},
"arcs":[[[0,0],[1,1]],[[null,1],[5,5],[6,6]]]}"#;
        let (ds, rep) = read("e.topojson", text).unwrap().remove(0);
        assert!(ds.features[0].geometry.is_none());
        assert!(rep.messages.iter().any(|m| m.starts_with("1 geometry couldn't be read")), "{:?}", rep.messages);
    }

    #[test]
    fn a_position_past_the_range_of_a_number_isnt_read() {
        // A scale of 1e308 puts 10 * scale past f64::MAX: the point and the line's arc are
        // unreadable, and neither is kept as an infinite coordinate.
        let text = r#"{"type":"Topology","transform":{"scale":[1e308,1e308],"translate":[0,0]},
"objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"Point","coordinates":[10,10]},
{"type":"LineString","arcs":[0]}]}},
"arcs":[[[10,10],[10,10]]]}"#;
        let (ds, rep) = read("i.topojson", text).unwrap().remove(0);
        assert!(ds.features[0].geometry.is_none() && ds.features[1].geometry.is_none(), "{:?}", rep.messages);
        assert!(rep.messages.iter().any(|m| m.starts_with("2 geometries couldn't be read")), "{:?}", rep.messages);
    }

    #[test]
    fn positions_left_out_are_said_by_the_layer_drawing_through_them() {
        // Arc 1 has an unreadable position inside it; only object b draws through it, and arc 2
        // (also with one) is drawn by no one.
        let text = r#"{"type":"Topology","objects":{
"a":{"type":"LineString","arcs":[0]},"b":{"type":"LineString","arcs":[1]}},
"arcs":[[[0,0],[1,1]],[[0,0],[null,1],[2,2]],[[0,0],["x",1],[3,3]]]}"#;
        let layers = read("p.topojson", text).unwrap();
        let said = |i: usize| layers[i].1.messages.iter().any(|m| m.contains("in its arcs couldn't be read"));
        assert!(!said(0) && said(1), "{:?} / {:?}", layers[0].1.messages, layers[1].1.messages);
        assert!(layers[1].1.messages.iter().any(|m| m.starts_with("1 position")), "{:?}", layers[1].1.messages);
    }

    #[test]
    fn a_joint_is_counted_once_against_the_limit() {
        // Two arcs of 2 positions joined: 3 coordinates written, so a limit of 3 holds it.
        let text = r#"{"type":"Topology","objects":{"o":{"type":"LineString","arcs":[0,1]}},
"arcs":[[[0,0],[1,1]],[[1,1],[2,2]]]}"#;
        let (ds, rep) = read_with("j.topojson", text, 3, false).unwrap().remove(0);
        let Some(Geometry::Line(l)) = &ds.features[0].geometry else { panic!("{:?}", rep.messages) };
        assert_eq!(l[0].len(), 3);
        assert!(rep.messages.is_empty(), "{:?}", rep.messages);
    }

    /// Read ahead, off the UI thread, the read stops when it is cancelled.
    #[test]
    fn a_cancelled_read_stops() {
        let probe = std::sync::Arc::new(crate::progress::tests::Counted::default());
        probe.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let _g = crate::progress::install(Some(probe));
        assert!(matches!(read("a.topojson", TOPO), Err(DataError::Cancelled)));
    }

    /// When splitting a TopoJSON mixed collection exceeds the GeoJSON memory budget, import
    /// falls back to the non-splitting TopoJSON reader so the feature's attributes are retained
    /// with null geometry and a `DroppedGeometry` notice (rather than skipping the row).
    #[test]
    fn topojson_import_falls_back_keeping_properties_when_split_exceeds_memory() {
        let payload = "x".repeat(4096);
        let text = format!(
            r#"{{"type":"Topology","objects":{{"o":{{"type":"GeometryCollection","geometries":[
                {{"type":"GeometryCollection","properties":{{"label":"{payload}"}},"geometries":[
                    {{"type":"Point","coordinates":[1,2]}},
                    {{"type":"LineString","arcs":[0]}},
                    {{"type":"Polygon","arcs":[[1]]}}
                ]}}
            ]}}}},"arcs":[[[2,3],[3,4]],[[4,4],[5,4],[5,5],[4,4]]]}}"#
        );
        // Find a tight budget where non-splitting TopoJSON succeeds while splitting refuses.
        let tight = 1024u64;
        let (plain_ds, plain_rep) = crate::io::with_max_bytes(tight, || read("t.topojson", &text)).unwrap().remove(0);
        assert_eq!(plain_ds.features.len(), 1);
        assert!(plain_ds.features[0].geometry.is_none());
        assert_eq!(plain_ds.features[0].attrs[0], crate::Value::Text(payload.clone()));
        assert_eq!(
            plain_rep.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedGeometry)).count(),
            1,
            "{:?}",
            plain_rep.messages
        );

        let (ds, rep) = crate::io::with_max_bytes(tight, || read_for_import("t.topojson", &text)).unwrap().remove(0);
        assert!(rep.split.is_empty(), "split should fall back when budget is tight");
        assert_eq!(ds.features.len(), 1, "feature properties must be kept, not skipped");
        assert!(ds.features[0].geometry.is_none());
        assert_eq!(ds.features[0].attrs[0], crate::Value::Text(payload));
        assert_eq!(rep.skipped, 0);
        assert_eq!(rep.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedGeometry)).count(), 1, "{:?}", rep.messages);
    }

    /// Rebuilding a multi-member collection during whole import must not exhaust the coordinate
    /// budget at the expense of a later ordinary geometry that non-splitting TopoJSON keeps.
    #[test]
    fn topojson_import_preserves_ordinary_geometry_at_coordinate_budget() {
        let text = r#"{"type":"Topology","objects":{"o":{"type":"GeometryCollection","geometries":[
{"type":"GeometryCollection","properties":{"label":"mix"},"geometries":[
    {"type":"Point","coordinates":[1,2]},
    {"type":"LineString","arcs":[0]}
]},
{"type":"LineString","properties":{"label":"ord"},"arcs":[0]}]}},
"arcs":[[[0,0],[1,1]]]}"#;
        // Budget of 2 holds only the ordinary line (2 coords); rebuilding the collection first
        // would exhaust the budget and drop the ordinary line's geometry.
        let (ds, rep) = read_with("c.topojson", text, 2, true).unwrap().remove(0);
        assert!(rep.split.is_empty());
        assert_eq!(ds.features.len(), 2);
        assert!(ds.features[0].geometry.is_none(), "{:?}", rep.messages);
        assert!(ds.features[1].geometry.is_some(), "ordinary line must keep its geometry: {:?}", rep.messages);
        assert_eq!(rep.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedGeometry)).count(), 1, "{:?}", rep.messages);
    }
}
