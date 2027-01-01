//! Editing with a drawn line: Cut Polygon, Reshape, and tracing along a feature's edge while
//! drawing. The geometry is worked out in `rustgis_analysis::sketch_edit`.

use rustgis_analysis::sketch_edit;
use rustgis_data::Geometry;
use rustgis_geom::{Coord, Extent};
use serde_json::{Value, json};

use super::{Change, apply, apply_with, selection_layer};
use crate::{CmdResult, Session};

/// Most vertices a drawn line may have (Cut Polygon, Reshape); a sketch stops tracing at it.
pub const MAX_LINE: usize = 10_000;

/// The `line` parameter: a GeoJSON LineString in longitude/latitude.
fn line(p: &Value) -> Result<Vec<Coord>, String> {
    let g = p.get("line").and_then(rustgis_data::io::geometry_from_geojson).ok_or("line must be a GeoJSON LineString")?;
    match g {
        Geometry::Line(mut parts) if parts.len() == 1 => {
            let l = parts.pop().unwrap_or_default();
            if l.len() < 2 || l.len() > MAX_LINE {
                return Err("the line needs 2 to 10,000 points (trace a shorter stretch of a detailed edge)".into());
            }
            // Longitudes as far as ±360°, as `edit.vertex` takes (a feature unwrapped across
            // the antimeridian).
            if l.iter().any(|c| !c.is_finite() || c.x.abs() > 360.0 || c.y.abs() > 90.0) {
                return Err("the line's points are [lon, lat] in degrees".into());
            }
            Ok(l)
        }
        _ => Err("line must be one GeoJSON LineString".into()),
    }
}

/// A `[lon, lat]` parameter.
fn point(p: &Value, key: &str) -> Result<Coord, String> {
    p.get(key)
        .and_then(Value::as_array)
        .and_then(|a| Some(Coord::new(a.first()?.as_f64()?, a.get(1)?.as_f64()?)))
        .filter(|c| c.is_finite() && c.x.abs() <= 360.0 && c.y.abs() <= 90.0)
        .ok_or_else(|| format!("{key} is [lon, lat]"))
}

/// Cuts the selected polygons along a line drawn across them. Each piece keeps the attributes of
/// the feature it was cut from; the original row keeps the largest piece (and any parts the line
/// missed), and the pieces end up selected. Every cut is worked out before anything changes, so a
/// refused one leaves the layer as it was. Says how many selected features the line didn't cut.
pub(super) fn cut_polygon(s: &mut Session, p: &Value) -> CmdResult {
    let line = line(p)?;
    let id = selection_layer(s)?;
    // A layer held in a projected system is cut in its own plane, the line converted into it:
    // the pieces meet its segments where they run straight, and only the points the cut makes
    // are new (#2032 C2f-7).
    let own = s.map().layer(id).and_then(super::OwnGrid::of);
    let done = match own {
        Some(grid) => {
            let line = super::line_in_own(s, id, &line)?;
            cut_polygon_with(s, id, &line, Some(grid), p.get("line"))?
        }
        None => cut_polygon_with(s, id, &line, None, p.get("line"))?,
    };
    Ok(done)
}

/// [`cut_polygon`] with `line` in longitude/latitude, or, given the layer's `own` grid, in its
/// own coordinates, cut in its plane.
fn cut_polygon_with(s: &mut Session, id: u32, line: &[Coord], own: Option<super::OwnGrid>, source: Option<&Value>) -> CmdResult {
    let l = s.map().layer(id).ok_or("no such layer")?;
    let mut cut_up = Vec::new();
    let mut made = MadeHeights::default();
    let (mut missed, mut work, mut unplaced) = (0, 0, 0);
    // Only a cut in longitude/latitude converts the polygons.
    let to = if own.is_none() { Some(l.dataset.shown_conversion()?) } else { None };
    for &r in &l.selection {
        let Some(f) = l.dataset.features.row(r) else { continue };
        if let Some(grid) = own {
            // The plane is the layer's only while the cut is worked out.
            let cut = {
                let _plane = rustgis_analysis::convert::install(rustgis_analysis::convert::run_plane_for(grid.crs));
                f.geometry().map(|g| sketch_edit::cut_polygon(&g, f.zm().as_deref(), line, &mut work)).transpose()?.flatten()
            };
            match cut {
                Some(cut) => {
                    for piece in &cut.pieces {
                        super::super::edit::validate(piece.geometry())?;
                    }
                    made.count(cut.given, cut.merged);
                    cut_up.push((r, f, cut.pieces));
                }
                None => missed += 1,
            }
            continue;
        }
        // Cut in longitude/latitude, from the layer's own coordinates; the pieces go back in them.
        // A polygon with a place that can't be given there isn't cut; it is counted and said.
        let lonlat = match f.geometry() {
            Some(g) => match to.as_ref().and_then(|to| rustgis_data::Dataset::converted_row_to_lonlat(to, g)) {
                Some(g) => Some(g),
                None => {
                    unplaced += 1;
                    continue;
                }
            },
            None => None,
        };
        match lonlat.map(|g| sketch_edit::cut_polygon(&g, f.zm().as_deref(), line, &mut work)).transpose()?.flatten() {
            Some(cut) => {
                for piece in &cut.pieces {
                    super::super::edit::validate(piece.geometry())?;
                }
                made.count(cut.given, cut.merged);
                cut_up.push((r, f, cut.pieces));
            }
            None => missed += 1,
        }
    }
    // The polygons' places, and the line's where it was snapped to one, stay as stored: looked for
    // once for every piece.
    // Worked out in the layer's own coordinates, the pieces are written as they are.
    let mut cuts = Vec::new();
    let mut drops = rustgis_data::ZmDrops::default();
    if own.is_some() {
        cuts = cut_up.into_iter().map(|(r, f, pieces)| (r, f.to_feature(), pieces)).collect();
    } else {
        let originals = cut_up.iter().filter_map(|(_, f, _)| f.geometry());
        let pieces = cut_up.iter().flat_map(|(_, _, pieces)| pieces).map(rustgis_data::Shape::geometry).collect::<Vec<_>>();
        let held = super::held_places_of(s, id, originals, &pieces);
        for (r, f, pieces) in cut_up {
            // Converted vertex for vertex, so each keeps its height and measure.
            let own = |piece: rustgis_data::Shape| piece.moved_by(|g| l.dataset.edit_from_lonlat(g, &held), &mut drops);
            let pieces = pieces.into_iter().map(own).collect::<Result<Vec<_>, _>>()?;
            cuts.push((r, f.to_feature(), pieces));
        }
    }
    let unplaced_said = (unplaced > 0).then(|| super::unplaced_said(&[(l.name.clone(), unplaced)]));
    if cuts.is_empty() {
        if let Some(said) = unplaced_said {
            return Err(format!("{said}, so they can't be cut; the line doesn't cut another selected polygon"));
        }
        return Err("the line doesn't cut a selected polygon: draw it across the polygon, from outside to outside".into());
    }
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    super::refuse_losing_stored(l, cuts.iter().map(|cut| cut.0), "cutting")?;
    let (mut changes, mut selection) = (Vec::new(), Vec::new());
    // The first pieces written together (`set_shapes`), so the layer's vertices after each polygon
    // aren't moved along for every polygon cut.
    let mut firsts = Vec::with_capacity(cuts.len());
    for (r, before, pieces) in cuts {
        let mut pieces = pieces.into_iter();
        if let Some(first) = pieces.next() {
            firsts.push((r, Some(first)));
        }
        changes.push(Change { before: Some(before.clone()), row: Some(r) });
        selection.push(r);
        for g in pieces {
            l.dataset.push_shape(Some(g), before.as_row().values().map(|v| v.to_value()).collect());
            let row = l.dataset.features.len() - 1;
            changes.push(Change { before: None, row: Some(row) });
            selection.push(row);
        }
    }
    l.dataset.features.set_shapes(firsts, &mut drops);
    let cut = changes.iter().filter(|c| c.before.is_some()).count();
    let pieces = selection.len();
    l.selection = selection;
    // Each new piece is listed after the row it was cut from: put back in row order.
    l.normalize_selection();
    l.touch_geometry();
    // The pieces are the feature cut up, not new features: no creation defaults.
    let applied = apply_with(s, id, changes, false);
    // Said whatever `apply` answered (a non-atomic plugin step keeps the pieces when it refuses),
    // and after it, so notices from the layer's rules can't push it out of the list.
    crate::cmd::edit::say_zm_drops(s, &drops, "Cut Polygon");
    made.say(s, "Cut Polygon");
    crate::cmd::edit::say_dropped_heights(s, source);
    applied?;
    if missed > 0 {
        s.notify(format!("Cut Polygon left {missed} selected feature(s) the line didn't cut"), false);
    }
    if let Some(said) = unplaced_said {
        s.warn(format!("Cut Polygon: {said}, so they weren't cut"));
    }
    Ok(json!({"cut": cut, "pieces": pieces, "missed": missed}))
}

/// How many features got vertices whose heights or measures (#726) no source gave as they are.
#[derive(Default)]
struct MadeHeights {
    interpolated: usize,
    missing: usize,
    merged: usize,
}

const EDGE_INTERPOLATED: &str =
    "{what}: {n} feature(s) got Z or M values (heights or measures) interpolated along their edges, where the line crosses them";
const LINE_MISSING: &str = "{what}: {n} feature(s) have new vertices with no Z or M value (height or measure), where the line drawn is off their edges or a vertex beside it has none";
const PLACE_MERGED: &str =
    "{what}: {n} feature(s) had vertices at one place with different Z or M values (heights or measures), and only one vertex's were kept";

impl MadeHeights {
    fn count(&mut self, given: rustgis_data::Inserted, merged: bool) {
        self.interpolated += usize::from(given.interpolated);
        self.missing += usize::from(given.missing);
        self.merged += usize::from(merged);
    }

    /// Says each count there is, in notices the edit's rollback takes back with it.
    fn say(&self, s: &mut Session, what: &'static str) {
        use crate::notice_text::NoticeText;
        use rustgis_data::loss::LossCode;
        let counted = |text, n: usize| NoticeText::format(text, [("what", NoticeText::term(what)), ("n", n.to_string().into())]);
        for (code, text, n) in [
            (LossCode::ApproximatedZm, EDGE_INTERPOLATED, self.interpolated),
            (LossCode::ApproximatedZm, LINE_MISSING, self.missing),
            (LossCode::DroppedZm, PLACE_MERGED, self.merged),
        ] {
            if n > 0 {
                s.notify_loss(code, counted(text, n));
            }
        }
    }
}

/// Reshapes the one selected line or polygon with a line drawn across its boundary.
pub(super) fn reshape(s: &mut Session, p: &Value) -> CmdResult {
    let line = line(p)?;
    let id = selection_layer(s)?;
    let l = s.map().layer(id).ok_or("no such layer")?;
    let [r] = l.selection.as_slice() else { return Err("select one feature to reshape".into()) };
    let r = *r;
    let f = l.dataset.features.row(r).ok_or("no such row")?;
    let own = f.geometry().ok_or("the feature has no shape")?;
    let zm = f.zm();
    let mut drops = rustgis_data::ZmDrops::default();
    let (reshaped, (holes_removed, given, merged)) = match super::OwnGrid::of(l) {
        // Held in a projected system: reshaped in its own plane, the line converted into it, and
        // written as it is (#2032 C2f-7).
        Some(grid) => {
            let line = super::line_in_own(s, id, &line)?;
            let _plane = rustgis_analysis::convert::install(rustgis_analysis::convert::run_plane_for(grid.crs));
            let done = sketch_edit::reshape(&own, zm.as_deref(), &line)?;
            super::super::edit::validate(done.shape.geometry())?;
            (done.shape, (done.holes_removed, done.given, done.merged))
        }
        // Reshaped in longitude/latitude, from the layer's own coordinates, and written back in
        // them, what the line left (or snapped to) as stored.
        None => {
            let lonlat = l.dataset.feature_to_lonlat(f.id(), &own)?;
            let done = sketch_edit::reshape(&lonlat, zm.as_deref(), &line)?;
            super::super::edit::validate(done.shape.geometry())?;
            let held = super::held_places(s, id, &[&own], &[done.shape.geometry()]);
            let shape = done.shape.moved_by(|g| l.dataset.edit_from_lonlat(g, &held), &mut drops)?;
            (shape, (done.holes_removed, done.given, done.merged))
        }
    };
    let before = f.to_feature();
    let l = s.map_mut().layer_mut(id).ok_or("no such layer")?;
    l.dataset.features.set_shape(r, Some(reshaped), &mut drops);
    l.touch_geometry();
    let applied = apply(s, id, vec![Change { before: Some(before), row: Some(r) }]);
    // As in Cut Polygon: whatever `apply` answered, and after it.
    crate::cmd::edit::say_zm_drops(s, &drops, "Reshape");
    let mut made = MadeHeights::default();
    made.count(given, merged);
    made.say(s, "Reshape");
    crate::cmd::edit::say_dropped_heights(s, p.get("line"));
    applied?;
    let n = holes_removed;
    if n > 0 {
        s.notify(format!("Reshape removed {n} hole(s) left outside the new boundary of row {r}"), false);
    }
    Ok(json!({"row": r, "holesRemoved": n}))
}

/// The path along a feature's edge from `from` to `to`: a given feature's (`layer`, `row`), or
/// else the nearest line or polygon edge passing within the tolerance of both points (in `layer`
/// when it is given). Returns how far each point was from the edge it was moved onto: in Web
/// Mercator metres, or metres of a projected layer's own grid ([`traced`]).
pub(super) fn trace(s: &mut Session, p: &Value) -> CmdResult {
    let (from, to) = (point(p, "from")?, point(p, "to")?);
    let (id, row, part) = match p.get("row") {
        Some(r) => {
            let row = r.as_u64().and_then(|r| usize::try_from(r).ok()).ok_or("row must be a whole number")?;
            (s.layer_id(p)?, row, None)
        }
        None => {
            let px = super::f(p, "tolerancePx").unwrap_or(s.map().editing.snapping.tolerance_px).clamp(0.0, 100.0);
            // A given layer limits the search to its features.
            let only = if p.get("layer").is_some() { Some(s.layer_id(p)?) } else { None };
            let (id, row, part) = nearest_edge(s, from, to, px, only).ok_or("no line or polygon edge passes near both points")?;
            // The part chosen on the map, so the path follows the same one. When the projection
            // split the feature, that part can't be named in the source: with more than one to
            // choose from, ask for the row (the map's Trace doesn't follow it either).
            let parts = s.map().layer(id).and_then(|l| l.dataset.features.geometry(row)).map_or(0, |g| match &*g {
                Geometry::Line(p) => p.len(),
                Geometry::Polygon(p) => p.iter().map(Vec::len).sum(),
                _ => 0,
            });
            if part.is_none() && parts > 1 {
                return Err("that feature is split where the map projection cuts it: give its layer and row to trace it".into());
            }
            (id, row, part)
        }
    };
    let t = traced(s, id, row, from, to, part)?;
    let path: Vec<[f64; 2]> = t.path.iter().map(|c| [c.x, c.y]).collect();
    // How far each point was moved onto the edge, so a far-off point isn't taken silently.
    Ok(json!({"layer": id, "row": row, "path": path, "fromOffM": t.from_m, "toOffM": t.to_m}))
}

/// The path along the nearest drawn line or polygon edge passing within the snapping tolerance of
/// both points, if any: Trace while drawing. Read-only, so a click away from an edge is just an
/// ordinary vertex rather than a failed command.
pub fn trace_between(s: &mut Session, from: Coord, to: Coord) -> Option<Vec<Coord>> {
    let px = s.map().editing.snapping.tolerance_px;
    // A feature the projection split at its edge: its parts on the map aren't the source's, so
    // the ring under the clicks can't be named. Not traced; the click is an ordinary vertex.
    let (id, row, part) = nearest_edge(s, from, to, px, None)?;
    let part = part?;
    traced(s, id, row, from, to, Some(part)).ok().map(|t| t.path)
}

/// The path along row `row`'s edge of layer `id` from `from` to `to` (longitude/latitude), given
/// in longitude/latitude. A layer held in a projected system is traced in its own plane, so the
/// path's ends lie on its segments where they run straight there (#2032 C2f-7), and the ends'
/// distances are metres of its grid; another, in longitude/latitude, in Web Mercator metres.
fn traced(s: &Session, id: u32, row: usize, from: Coord, to: Coord, part: Option<usize>) -> Result<sketch_edit::Traced, String> {
    let l = s.map().layer(id).ok_or("no such row")?;
    let feature = l.dataset.features.row(row).ok_or("no such row")?;
    let own = feature.geometry().ok_or("the feature has no shape")?;
    let Some(grid) = super::OwnGrid::of(l) else {
        let g = l.dataset.feature_to_lonlat(feature.id(), &own)?;
        return sketch_edit::trace(&g, from, to, part);
    };
    // Through the map's system when the layer is shown through it, as the path goes back.
    let to_own = l.dataset.shown_from_lonlat()?;
    let place = |c: Coord| to_own.point(c).ok_or_else(|| "a point of the trace is no place in the layer's coordinate system".to_string());
    let (f, t) = (place(from)?, place(to)?);
    let traced = {
        let _plane = rustgis_analysis::convert::install(rustgis_analysis::convert::run_plane_for(grid.crs));
        sketch_edit::trace(&own, f, t, part)?
    };
    let back = Geometry::Line(vec![traced.path]);
    let Geometry::Line(mut parts) = l.dataset.feature_to_lonlat(feature.id(), &back)?.into_owned() else {
        return Err("the traced path has no place in longitude/latitude".into());
    };
    let path = parts.pop().ok_or("the traced path has no place in longitude/latitude")?;
    Ok(sketch_edit::Traced { path, ..traced })
}

/// The drawn line or polygon feature with a ring or part passing nearest both points, each within
/// `px` pixels, in layer `only` when given: (layer id, row, part or ring when the map's parts are
/// the source's). Measured on the map as drawn, like snapping; rows a definition
/// query or the time window hides aren't candidates.
fn nearest_edge(s: &mut Session, from: Coord, to: Coord, px: f64, only: Option<u32>) -> Option<(u32, usize, Option<usize>)> {
    let (a, b) = (s.map().to_map(from)?, s.map().to_map(to)?);
    let tol = px * s.map().camera.res;
    let scale = s.scale();
    let (flat, key) = (s.map().flat(), s.map().projection.code());
    let held = s.map().held_by_group(scale);
    let mut best: Option<(f64, u32, usize, Option<usize>)> = None;
    for l in s.map_mut().layers.iter_mut().filter(|l| l.visible && !l.is_raster() && !l.graphics && only.is_none_or(|o| o == l.id)) {
        if !l.in_scale_range(scale) || held.contains(&l.id) {
            continue;
        }
        let id = l.id;
        let drawn = l.drawn_rows(scale);
        l.projected_in(&flat, &key);
        // The boxes `projected_in` keeps, row for row: no walk over every shape's vertices on
        // each pointer move.
        let (boxes, shapes) = (l.projected_extents(), l.projected_cache());
        // The rows whose kept box may reach both points, through the layer's index, ascending.
        let reaches = |e: &Extent| {
            let e = e.padded(0.0, tol);
            e.contains(a) && e.contains(b)
        };
        for row in l.projected_rows_where(reaches) {
            let Some(g) = shapes.get(row).filter(|_| drawn.get(row) == Some(&true)) else { continue };
            let e = boxes.get(row).copied().unwrap_or_else(|| g.extent()).padded(0.0, tol);
            if !e.contains(a) || !e.contains(b) {
                continue;
            }
            let paths: Vec<&Vec<Coord>> = match &*g {
                Geometry::Line(parts) => parts.iter().collect(),
                Geometry::Polygon(polys) => polys.iter().flatten().collect(),
                _ => continue,
            };
            // Both points near the same ring or part: the one the path will follow.
            let near =
                |p: &Vec<Coord>, c: Coord| p.windows(2).filter_map(|w| Some(off(c, *w.first()?, *w.get(1)?))).fold(f64::MAX, f64::min);
            let Some((part, d)) = paths.iter().map(|p| near(p, a).max(near(p, b))).enumerate().min_by(|x, y| x.1.total_cmp(&y.1)) else {
                continue;
            };
            // A projection that cuts features at its edge can split or drop parts, so the map's
            // part numbers may not be the source's. The chosen part is passed on only when it is
            // the source part of that number, projected (same length, same first, middle and
            // last points); otherwise the trace picks the part itself.
            // The source in longitude/latitude, from the layer's own coordinates, as it is projected.
            let own = l.dataset.features.geometry(row);
            let lonlat = own.as_deref().and_then(|g| l.dataset.geometry_to_lonlat(g).ok());
            let source: Vec<&Vec<Coord>> = match lonlat.as_deref() {
                Some(Geometry::Line(parts)) => parts.iter().collect(),
                Some(Geometry::Polygon(polys)) => polys.iter().flatten().collect(),
                _ => Vec::new(),
            };
            let same = |src: &Vec<Coord>, drawn: &Vec<Coord>| {
                let n = src.len();
                n == drawn.len()
                    && [0, n / 2, n.saturating_sub(1)].iter().all(|&i| match (src.get(i).and_then(|c| flat.forward(*c)), drawn.get(i)) {
                        (Some(a), Some(b)) => (a.x - b.x).abs() + (a.y - b.y).abs() <= 1e-6 * (1.0 + a.x.abs() + a.y.abs()),
                        _ => false,
                    })
            };
            let part = (source.len() == paths.len() && matches!((source.get(part), paths.get(part)), (Some(s), Some(d)) if same(s, d)))
                .then_some(part);
            if d <= tol && best.is_none_or(|x| d < x.0) {
                best = Some((d, id, row, part));
            }
        }
    }
    best.map(|(_, id, row, part)| (id, row, part))
}

/// How far `c` is from segment `a`–`b`.
fn off(c: Coord, a: Coord, b: Coord) -> f64 {
    let (dx, dy) = (b.x - a.x, b.y - a.y);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 { (((c.x - a.x) * dx + (c.y - a.y) * dy) / len2).clamp(0.0, 1.0) } else { 0.0 };
    (c.x - a.x - t * dx).hypot(c.y - a.y - t * dy)
}
