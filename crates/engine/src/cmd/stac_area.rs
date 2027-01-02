//! The area a STAC search is limited to beyond a bounding box: GeoJSON given, the selected
//! features of a layer, or a file's features, merged into one geometry (`stac.search`'s
//! `intersects`), and widened by a distance in metres (`buffer`). The merge rules are
//! [`area`](crate::render::rustgis_tiles::stac::area)'s.

use serde_json::{Value, json};

use super::ps;
use crate::render::rustgis_tiles::stac::area::{self, Area};
use crate::{CmdResult, CommandSpec as C, Session};
use rustgis_data::Geometry;
use rustgis_data::loss::Note;

pub fn commands() -> Vec<C> {
    vec![C::new("stac.area", "STAC Search Area", "Home › Add › Web Data › STAC Search", area_cmd).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files)).view()
        .scoped_read(crate::ScopedRead::SearchArea).read_ahead(MAKING, true, ahead).params(
        r#"{"path"?: a file of any format RustGIS reads (GeoJSON, a zipped Shapefile, GeoPackage…): its features are merged, "layer"?: a layer's name or id whose selected features are merged (default: the active layer; used when path is not given), "buffer"?: the distance to widen a point or line into a polygon (default 0; polygons are not changed), "unit"?: "Meters" | "Feet" | "Kilometers" | "Miles" (the buffer's unit, default Meters)} → {"intersects": GeoJSON geometry for stac.search, "positions": n, "ignored": n}. Only the highest dimension present is kept (polygons, then lines, then points); the parts of a lower one are counted and reported."#,
    )]
}

/// The most metres a search area is widened by.
pub const MAX_BUFFER_M: f64 = 1_000_000.0;

fn area_cmd(s: &mut Session, p: &Value) -> CmdResult {
    let area = made(s, p, Asked::of_area)?.flatten().ok_or("there is no point, line or polygon to search with")?;
    Ok(json!({"intersects": area::to_geojson(&area.geometry), "positions": area::positions(&area.geometry), "ignored": area.ignored}))
}

/// The progress label of an area made on a thread of its own, and the key the command takes it by.
const MAKING: &str = "Make Search Area";

/// What an area is made of, taken where the command is asked.
#[derive(Clone, PartialEq)]
enum Shapes {
    Given(Vec<Geometry>),
    /// The features of the file at this path, read where the area is made.
    File(String),
}

/// An area asked for: its shapes, what was left out in taking them, and how far to widen it.
#[derive(Clone, PartialEq)]
pub(super) struct Asked {
    shapes: Shapes,
    notes: Vec<Note>,
    metres: Result<f64, String>,
}

/// An area made: what is said of it, in order, and the area (`None` when the shapes have no part to
/// search with) or why there is none.
#[derive(Clone)]
pub(super) struct Made {
    notes: Vec<Note>,
    area: Result<Option<Area>, String>,
}

impl Asked {
    /// What `stac.area` asks for: a file's features, or the selected ones.
    fn of_area(s: &Session, p: &Value) -> Result<Option<Asked>, String> {
        let (shapes, notes) = match ps(p, "path").map(str::trim).filter(|x| !x.is_empty()) {
            Some(path) => (Shapes::File(path.to_string()), Vec::new()),
            None => selected(s, p).map(|(geometries, notes)| (Shapes::Given(geometries), notes))?,
        };
        Ok(Some(Asked { shapes, notes, metres: metres(p) }))
    }

    /// What a search's `intersects` asks for: GeoJSON, or the selection when it is `"selection"`
    /// (of the layer `layer` names). `None` when the search has no `intersects`.
    pub(super) fn of_search(s: &Session, p: &Value) -> Result<Option<Asked>, String> {
        let (geometries, notes) = match p.get("intersects") {
            None | Some(Value::Null) => return Ok(None),
            Some(Value::String(v)) if v.trim().eq_ignore_ascii_case("selection") => selected(s, p)?,
            Some(v @ Value::Object(_)) => {
                let (geometries, without) = area::geometries_of_geojson_noted(v)?;
                let note =
                    (without > 0).then(|| Note::plain(format!("{without} feature(s) without a geometry are left out of the search area")));
                (geometries, note.into_iter().collect())
            }
            Some(_) => {
                return Err("intersects is GeoJSON (a geometry, a feature or a collection of features), or \"selection\"".into());
            }
        };
        Ok(Some(Asked { shapes: Shapes::Given(geometries), notes, metres: metres(p) }))
    }

    /// Makes the area, without a session, so it runs on any thread.
    pub(super) fn make(self) -> Made {
        let Asked { shapes, mut notes, metres } = self;
        let area = (|| {
            let geometries = match shapes {
                Shapes::Given(geometries) => geometries,
                Shapes::File(path) => {
                    let (geometries, said) = read_geometries(&path)?;
                    notes.extend(said);
                    geometries
                }
            };
            let Some(prepared) = prepare(&geometries, metres?)? else { return Ok(None) };
            notes.extend(prepared.notices.into_iter().map(Note::plain));
            Ok(Some(prepared.area))
        })();
        Made { notes, area }
    }
}

impl Made {
    /// The area to search with, when one was made.
    #[cfg(not(target_arch = "wasm32"))]
    pub(super) fn area(&self) -> Option<&Area> {
        self.area.as_ref().ok()?.as_ref()
    }

    /// Says what making the area left out, and gives it.
    fn say(self, s: &mut Session) -> Result<Option<Area>, String> {
        for n in self.notes {
            // An ordinary note warns; a loss says its code too.
            match n.loss {
                Some(_) => s.say(n),
                None => s.warn(n.text),
            }
        }
        self.area
    }
}

/// The search area `made`, with what was left out said, or why there is none to search with.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn landed(s: &mut Session, made: Made) -> Result<Area, String> {
    made.say(s)?.ok_or_else(|| "the search area has no point, line or polygon to search with".into())
}

/// The area `p` asks for as `asked` reads it, with what was left out said: the one made ahead on a
/// thread ([`ahead`]) when there is one, else made here. `None` when `p` asks for none.
fn made(s: &mut Session, p: &Value, asked: fn(&Session, &Value) -> Result<Option<Asked>, String>) -> Result<Option<Option<Area>>, String> {
    let made = match super::reads::take::<Made>(s, MAKING) {
        Some(made) => made,
        None => match asked(s, p)? {
            Some(asked) => asked.make(),
            None => return Ok(None),
        },
    };
    made.say(s).map(Some)
}

/// Whether `command` with `p` is made ready on a thread of its own: what asks a STAC server always
/// (#6339, #6402); else an area that is widened, whose time grows with its shapes, or read from a file. Any
/// other is a merge of at most [`area::MAX_POSITIONS`] positions, made where the command runs.
pub fn makes_ahead(command: &str, p: &Value) -> bool {
    let widened = metres(p).is_ok_and(|m| m > 0.0);
    match command {
        "stac.search" | "stac.collections" | "stac.addAsset" => true,
        "stac.area" => widened || ps(p, "path").is_some_and(|path| !path.trim().is_empty()),
        _ => widened && !matches!(p.get("intersects"), None | Some(Value::Null)),
    }
}

/// The area made ahead on a thread, with Cancel, for the command to take as it lands: of the shapes
/// there are as it is asked, so a selection changed meanwhile doesn't change it. A capture failure
/// is kept for landing so a queued request reports that error rather than recapturing later state.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn ahead(s: &mut Session, p: &Value, ctx: super::reads::ReadContext) -> Result<super::reads::Preparation, String> {
    let asked = if ctx.command == "stac.area" { Asked::of_area } else { Asked::of_search };
    if !makes_ahead(ctx.command, p) {
        return Ok(Default::default());
    }
    match asked(s, p) {
        Ok(Some(asked)) => Ok(Some(super::reads::ahead(MAKING, MAKING.into(), move || asked.make())).into()),
        Ok(None) => Ok(Default::default()),
        Err(error) => Ok(super::reads::Preparation {
            ready: Some(super::reads::Ready { key: MAKING.into(), value: Box::new(Made { notes: Vec::new(), area: Err(error) }) }),
            ..Default::default()
        }),
    }
}

#[cfg(target_arch = "wasm32")]
pub(super) use super::reads::no_read as ahead;

/// A file's features' geometries and what the reader says of it (each naming the file). Needs no
/// session, so the app reads a large file on a thread of its own.
#[cfg(not(target_arch = "wasm32"))]
fn read_geometries(path: &str) -> Result<(Vec<Geometry>, rustgis_data::loss::Notes), String> {
    let (ds, report) = rustgis_data::io::read_path(std::path::Path::new(path)).map_err(|e| format!("{path}: {e}"))?;
    if ds.features.len() > area::MAX_FEATURES {
        return Err(format!("{path} has more than {} features: simplify it or use a bounding box", area::MAX_FEATURES));
    }
    let mut messages = report.messages.prefixed(path);
    // The search area is in longitude/latitude; a file in another system is read in its own, a
    // feature with a place that can't be given in longitude/latitude left out, and said.
    let had: usize = ds.features.rows().filter(|r| r.has_geometry()).count();
    let (ds, unplaced) = ds.in_lonlat_leaving_out().map_err(|e| format!("{path}: {e}"))?;
    let geometries: Vec<Geometry> = ds.features.rows().filter_map(|f| f.geometry().map(std::borrow::Cow::into_owned)).collect();
    if had < ds.features.len() {
        messages.push(format!("{path}: {} feature(s) have no geometry and are left out of the search area", ds.features.len() - had));
    }
    if unplaced > 0 {
        messages.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedFeature,
            format!(
                "{path}: {unplaced} feature(s) have a place that can't be given in longitude/latitude and are left out of the search area"
            ),
        ));
    }
    Ok((geometries, messages))
}

#[cfg(target_arch = "wasm32")]
fn read_geometries(_path: &str) -> Result<(Vec<Geometry>, rustgis_data::loss::Notes), String> {
    Err("in the web app, choose the search area's file with Home › Add › Web Data › STAC Search".into())
}

/// A file's features merged into one search area, with what to tell the user about it.
pub struct Loaded {
    pub geometry: Geometry,
    /// The notices: what the reader and the merge left out, one per kind.
    pub notices: rustgis_data::loss::Notes,
}

/// Reads a file and merges its features by the search area's rules (no buffer: that is applied
/// when the search runs). Takes no session and reads no state, so it runs on any thread.
pub fn load_file(path: &str) -> Result<Loaded, String> {
    let (geometries, notices) = read_geometries(path)?;
    merge_loaded(&geometries, notices).map_err(|e| format!("{path}: {e}"))
}

/// Geometries merged into one search area by the same rules, with `notices` (already said of
/// where they came from) and what the merge left out. The merge has no Cancel check inside it
/// (one dissolve of at most [`area::MAX_FEATURES`] features), so the app runs it on a thread of
/// its own and drops the answer when the user cancels.
pub fn merge_loaded(geometries: &[Geometry], mut notices: rustgis_data::loss::Notes) -> Result<Loaded, String> {
    let area = area::merge(geometries)?.ok_or("there is no point, line or polygon to search with")?;
    notices.extend(notes(&area));
    Ok(Loaded { geometry: area.geometry, notices })
}

/// The geometries of the selected features of the layer `p` names (`layer`, default the active
/// layer): a copy, so the merge can run off the session's thread, with what was left out of it.
pub fn selected_geometries(s: &Session, p: &Value) -> Result<(Vec<Geometry>, Vec<rustgis_data::loss::Note>), String> {
    selected(s, p)
}

/// The distance units a buffer may be given in, with their length in metres.
fn metres_per(unit: Option<&str>) -> Result<f64, String> {
    match unit.map(str::trim).filter(|u| !u.is_empty()) {
        None => Ok(1.0),
        Some(u) => rustgis_geom::distance_unit_metres(&u.to_ascii_lowercase())
            .ok_or_else(|| "unit is Meters, Feet, Kilometers or Miles".to_string()),
    }
}

/// `distance` in `unit` (default metres) as metres, within what a search area may be widened by.
pub fn buffer_metres(distance: f64, unit: Option<&str>) -> Result<f64, String> {
    let metres = distance * metres_per(unit)?;
    if distance.is_finite() && (0.0..=MAX_BUFFER_M).contains(&metres) {
        Ok(metres)
    } else {
        Err(format!(
            "buffer is a distance of 0 to {MAX_BUFFER_M} metres ({} {})",
            MAX_BUFFER_M / metres_per(unit).unwrap_or(1.0),
            unit.unwrap_or("metres")
        ))
    }
}

/// What merging left out of an area, one notice per kind with its count.
fn notes(area: &Area) -> Vec<String> {
    let mut out = Vec::new();
    if area.ignored > 0 {
        out.push(format!(
            "the search area keeps only its {}: {} part(s) of a lower dimension are left out",
            match area.geometry {
                Geometry::Polygon(_) => "polygons",
                Geometry::Line(_) => "lines",
                _ => "points",
            },
            area.ignored
        ));
    }
    if area.degenerate > 0 {
        out.push(format!(
            "{} line(s) or polygon(s) of the search area have too few positions to search with and are left out",
            area.degenerate
        ));
    }
    out
}

/// The selected features' geometries of the layer `p` names, and a notice for the selected rows
/// that have none (a feature without geometry, or a row the layer no longer has).
fn selected(s: &Session, p: &Value) -> Result<(Vec<Geometry>, Vec<rustgis_data::loss::Note>), String> {
    let id = s.layer_id(p)?;
    let layer = s.map().layer(id).ok_or("no such layer")?;
    if layer.selection.is_empty() {
        return Err(format!("{}: select the features to search with first", layer.name));
    }
    // Counted before any geometry is copied.
    if layer.selection.len() > area::MAX_FEATURES {
        return Err(format!("more than {} features are selected: select fewer or use a bounding box", area::MAX_FEATURES));
    }
    // In longitude/latitude, as a search area is, whatever system the layer holds them in.
    // One with a place that can't be given there is left out, and said.
    let (mut geometries, mut unplaced): (Vec<Geometry>, usize) = (Vec::new(), 0);
    let to = layer.dataset.lonlat_conversion().map_err(|e| format!("{}: {e}", layer.name))?;
    for f in layer.selection.iter().filter_map(|row| layer.dataset.features.row(*row)) {
        if let Some(g) = f.geometry() {
            match rustgis_data::Dataset::converted_to_lonlat(&to, &g) {
                Some(g) => geometries.push(g.into_owned()),
                None => unplaced += 1,
            }
        }
    }
    use rustgis_data::loss::LossCode;
    let mut notes = Vec::new();
    // A feature without geometry had no area to give the search; one with a place it can't give
    // has lost it.
    if geometries.len() + unplaced < layer.selection.len() {
        notes.push(Note::plain(format!(
            "{}: {} selected feature(s) have no geometry and are left out of the search area",
            layer.name,
            layer.selection.len() - geometries.len() - unplaced
        )));
    }
    if unplaced > 0 {
        notes.push(Note::loss(
            LossCode::DroppedFeature,
            format!(
                "{}: {unplaced} selected feature(s) have a place that can't be given in longitude/latitude and are left out of the search area",
                layer.name
            ),
        ));
    }
    Ok((geometries, notes))
}

/// The search area of GeoJSON given as `intersects`, or of the selection when it is `"selection"`
/// (the layer `layer` names), widened by `buffer`. `None` when the search has no `intersects`.
pub fn from_params(s: &mut Session, p: &Value) -> Result<Option<Area>, String> {
    match made(s, p, Asked::of_search)? {
        None => Ok(None),
        Some(None) => Err("the search area has no point, line or polygon to search with".into()),
        Some(area) => Ok(area),
    }
}

/// How far `p` widens an area (`buffer` in `unit`), in metres: 0 for not at all.
fn metres(p: &Value) -> Result<f64, String> {
    let unit = ps(p, "unit");
    match p.get("buffer") {
        None | Some(Value::Null) => {
            // A unit that names nothing is still refused, so a typo isn't silently metres.
            metres_per(unit)?;
            Ok(0.0)
        }
        Some(v) => match v.as_f64() {
            Some(d) => buffer_metres(d, unit),
            None => Err(format!("buffer is a number: a distance in {} (0 to {MAX_BUFFER_M} metres)", unit.unwrap_or("metres"))),
        },
    }
}

/// A search area ready to send, and what making it left out or approximated.
pub struct Prepared {
    pub area: Area,
    pub notices: Vec<String>,
}

/// Merges `geometries` and widens points and lines by `metres` (0 for none): a search area's
/// whole work, without a session, so it runs on any thread. The buffer looks at Cancel between its
/// pieces; the merges don't, as each limits its input and output to [`area::MAX_POSITIONS`]
/// positions.
pub fn prepare(geometries: &[Geometry], metres: f64) -> Result<Option<Prepared>, String> {
    let Some(mut area) = area::merge(geometries)? else { return Ok(None) };
    let mut notices = notes(&area);
    if metres > 0.0 {
        if matches!(area.geometry, Geometry::Polygon(_)) {
            notices.push("the search area's buffer is not applied: it widens points and lines, and a polygon already has an area".into());
        } else {
            let (widened, coarse) = rustgis_analysis::geodesic::geodesic_buffer_in_pieces(&area.geometry, metres)?
                .ok_or("the buffer of the search area is empty: give a larger distance")?;
            if coarse {
                notices.push(
                    "the search area's buffer has outline edges left with fewer points along them than they need: \
                     its sides there can stray from the distance by more than a buffer otherwise keeps to"
                        .into(),
                );
            }
            let widened = split_at_antimeridian(widened)?;
            // Eight decimals, as the merge keeps; the buffer is a polygon, so it is merged again.
            area = area::merge(&[widened])
                .map_err(|e| {
                    if e.contains("more than") {
                        format!(
                            "the widened search area has more than {} positions (each point or line widened adds many): \
                             widen fewer shapes or give a smaller distance",
                            area::MAX_POSITIONS
                        )
                    } else {
                        e
                    }
                })?
                .map(|a| Area { ignored: area.ignored, degenerate: area.degenerate, ..a })
                .ok_or("the buffer of the search area is empty")?;
        }
    }
    Ok(Some(Prepared { area, notices }))
}

/// A buffer that ran past ±180° (the buffer of a point near the meridian keeps its rings
/// continuous) as the same area in the longitudes a search takes: cut at the meridian, with the
/// part beyond it moved a world's width back. A polygon with a hole that crosses it is refused.
fn split_at_antimeridian(g: Geometry) -> Result<Geometry, String> {
    use rustgis_geom::Coord;
    let Geometry::Polygon(polygons) = g else { return Ok(g) };
    let beyond = |c: &Coord| c.x > 180.0 || c.x < -180.0;
    if !polygons.iter().flatten().flatten().any(beyond) {
        return Ok(Geometry::Polygon(polygons));
    }
    let mut out = Vec::new();
    for polygon in polygons {
        if !polygon.iter().flatten().any(beyond) {
            out.push(polygon);
            continue;
        }
        let [outer] = polygon.as_slice() else {
            return Err("the widened search area crosses the 180° meridian where it has a hole: give a smaller distance".into());
        };
        for (lo, hi, shift) in [(-180.0, 180.0, 0.0), (180.0, f64::INFINITY, -360.0), (f64::NEG_INFINITY, -180.0, 360.0)] {
            let ring = clip_between(outer, lo, hi);
            if ring.len() >= 4 && ring_area(&ring) > 0.0 {
                out.push(vec![ring.into_iter().map(|c| Coord::new(c.x + shift, c.y)).collect()]);
            }
        }
    }
    Ok(Geometry::Polygon(out))
}

/// The part of a closed ring with `lo <= x <= hi` (Sutherland–Hodgman against each side), closed.
fn clip_between(ring: &[rustgis_geom::Coord], lo: f64, hi: f64) -> Vec<rustgis_geom::Coord> {
    use rustgis_geom::Coord;
    let half = |ring: &[Coord], edge: f64, keep_above: bool| -> Vec<Coord> {
        let inside = |x: f64| if keep_above { x >= edge } else { x <= edge };
        let cut = |a: Coord, b: Coord| Coord::new(edge, a.y + (edge - a.x) / (b.x - a.x) * (b.y - a.y));
        let mut out = Vec::new();
        for w in ring.windows(2) {
            let (a, b) = (w[0], w[1]);
            match (inside(a.x), inside(b.x)) {
                (true, true) => out.push(b),
                (true, false) => out.push(cut(a, b)),
                (false, true) => {
                    out.push(cut(a, b));
                    out.push(b);
                }
                (false, false) => {}
            }
        }
        if let (Some(first), Some(last)) = (out.first().copied(), out.last().copied())
            && first != last
        {
            out.push(first);
        }
        out
    };
    let mut ring = ring.to_vec();
    if lo.is_finite() {
        ring = half(&ring, lo, true);
    }
    if hi.is_finite() {
        ring = half(&ring, hi, false);
    }
    ring
}

/// The area of a ring in square degrees (the shoelace formula), 0 when it has no area.
fn ring_area(ring: &[rustgis_geom::Coord]) -> f64 {
    ring.windows(2).map(|w| w[0].x * w[1].y - w[1].x * w[0].y).sum::<f64>().abs() / 2.0
}

/// Whether the search's area is the selection (`intersects` is `"selection"`), which is read from a layer.
pub fn names_selection(p: &Value) -> bool {
    matches!(p.get("intersects"), Some(Value::String(v)) if v.trim().eq_ignore_ascii_case("selection"))
}

/// Whether the search names a shape of its own, which replaces its `bbox`.
pub fn names_bbox(p: &Value) -> bool {
    !matches!(p.get("bbox"), None | Some(Value::Null)) || super::b(p, "view").unwrap_or(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_geom::Coord;

    fn point(x: f64, y: f64) -> Geometry {
        Geometry::Point(Coord::new(x, y))
    }

    fn square() -> Geometry {
        let ring = [(0.0, 0.0), (1.0, 0.0), (1.0, 1.0), (0.0, 1.0), (0.0, 0.0)].map(|(x, y)| Coord::new(x, y));
        Geometry::Polygon(vec![vec![ring.to_vec()]])
    }

    #[test]
    fn a_buffer_is_converted_from_its_unit_and_bounded_in_metres() {
        assert_eq!(buffer_metres(100.0, None), Ok(100.0));
        assert_eq!(buffer_metres(2.0, Some("Kilometers")), Ok(2000.0));
        assert!(buffer_metres(1.0, Some("Feet")).is_ok_and(|m| (m - 0.3048).abs() < 1e-9));
        assert!(buffer_metres(1.0, Some("Miles")).is_ok_and(|m| (m - 1609.344).abs() < 1e-6));
        // Out of range in the unit given, not in the number typed.
        assert!(buffer_metres(1_000.1, Some("Kilometers")).is_err());
        assert!(buffer_metres(1_000.0, Some("Kilometers")).is_ok());
        for bad in [-1.0, f64::NAN, f64::INFINITY] {
            assert!(buffer_metres(bad, None).is_err(), "{bad}");
        }
        assert!(buffer_metres(1.0, Some("furlongs")).is_err());
    }

    #[test]
    fn merging_loaded_geometries_says_what_it_leaves_out_and_clean_input_says_nothing() {
        let clean = merge_loaded(&[point(1.0, 2.0), point(3.0, 4.0)], Default::default()).unwrap();
        assert!(clean.notices.is_empty(), "{:?}", clean.notices);
        assert!(matches!(clean.geometry, Geometry::MultiPoint(_) | Geometry::Point(_)));
        // A polygon and a point: only the polygon is kept, and it is said once.
        let mixed = merge_loaded(&[square(), point(5.0, 5.0)], ["file.geojson: a note"].into_iter().collect()).unwrap();
        assert!(matches!(mixed.geometry, Geometry::Polygon(_)));
        assert_eq!(mixed.notices.len(), 2, "{:?}", mixed.notices);
        assert!(mixed.notices.iter().any(|n| n.contains("lower dimension")));
        assert!(merge_loaded(&[], Default::default()).is_err());
    }

    #[test]
    fn a_buffer_past_the_antimeridian_is_split_into_longitudes_a_search_takes() {
        for (x, y) in [(179.99, -17.0), (-179.99, 17.0)] {
            let Ok(Some(p)) = prepare(&[point(x, y)], 5000.0) else { panic!("a buffer near {x}") };
            let Geometry::Polygon(parts) = &p.area.geometry else { panic!("a polygon") };
            assert_eq!(parts.len(), 2, "one each side of the meridian, near {x}");
            let xs: Vec<f64> = parts.iter().flatten().flatten().map(|c| c.x).collect();
            assert!(xs.iter().all(|x| (-180.0..=180.0).contains(x)), "{xs:?}");
            assert!(xs.contains(&180.0) && xs.contains(&-180.0), "both sides reach the meridian: {xs:?}");
        }
        // A point well inside the world is one polygon, as before.
        let Ok(Some(p)) = prepare(&[point(10.0, 10.0)], 5000.0) else { panic!("a buffer") };
        assert!(matches!(&p.area.geometry, Geometry::Polygon(parts) if parts.len() == 1));
    }

    #[test]
    fn widening_so_many_shapes_that_the_result_is_too_detailed_says_so_plainly() {
        let points: Vec<Geometry> = (0..160).map(|i| point(f64::from(i) * 0.5, 10.0)).collect();
        let Err(e) = prepare(&points, 1000.0) else { panic!("160 widened points are too many") };
        assert!(e.contains("widen fewer") && e.contains("20000"), "{e}");
        assert!(prepare(&points[..100], 1000.0).is_ok(), "fewer fit");
    }

    #[test]
    fn geojson_features_without_a_geometry_are_counted_and_said() {
        let with = json!({"type": "Feature", "properties": {}, "geometry": {"type": "Point", "coordinates": [1, 2]}});
        let nulls = json!({"type": "FeatureCollection", "features": [with.clone(), {"type": "Feature", "properties": {}, "geometry": null}, {"type": "Feature", "properties": {}}]});
        let mut s = Session::new(crate::Project::default());
        let area = from_params(&mut s, &json!({"intersects": nulls})).unwrap().unwrap();
        assert!(matches!(area.geometry, Geometry::Point(_)));
        let said = |s: &Session| s.notices.iter().filter(|n| n.text.contains("2 feature(s) without a geometry")).count();
        assert_eq!(said(&s), 1);
        // Features that all have one: nothing is said.
        let mut s = Session::new(crate::Project::default());
        let clean = json!({"type": "FeatureCollection", "features": [with]});
        from_params(&mut s, &json!({"intersects": clean})).unwrap();
        assert!(s.notices.iter().all(|n| !n.text.contains("without a geometry")), "{:?}", s.notices);
    }

    #[test]
    fn a_missing_file_is_an_error_not_an_empty_area() {
        assert!(load_file("/no/such/file.geojson").is_err());
    }

    /// #5956: a widened area is made on a thread, lands what the command answers here with the same
    /// notices, and is of the selection there was as it was asked. Cancel stops it.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_widened_search_area_is_made_ahead() {
        use crate::cmd::reads::{read_ahead, read_land};
        use rustgis_analysis::control::Control;
        let mixed = json!({"type": "GeometryCollection", "geometries": [
            {"type": "LineString", "coordinates": (0..60).map(|i| [f64::from(i) * 0.01, f64::from(i % 2) * 0.01]).collect::<Vec<_>>()},
            {"type": "Point", "coordinates": [5, 5]}
        ]});
        let p = json!({"as": "bash", "intersects": mixed, "buffer": 500});
        let mut s = Session::new(crate::Project::default());
        let said = |s: &Session, mark| s.notices_since(mark).iter().map(|n| n.text.clone()).collect::<Vec<_>>();
        let mark = s.notice_mark();
        let here = s.run("stac.exportScript", &p).unwrap();
        let said_here = said(&s, mark);
        assert_eq!(said_here.iter().filter(|n| n.contains("lower dimension")).count(), 1, "{said_here:?}");
        let mark = s.notice_mark();
        let read = read_ahead(&mut s, "stac.exportScript", &p).unwrap();
        assert!(read.reads());
        let read = read.run(&Control::new()).unwrap();
        assert!(crate::cmd::reads::prepared::<Made>(&read).is_some_and(|m| matches!(m.area, Ok(Some(_)))));
        assert_eq!(read_land(&mut s, read).unwrap(), here);
        assert_eq!(said(&s, mark), said_here);
        // Cancelled, the search included.
        for command in ["stac.exportScript", "stac.search"] {
            let read = read_ahead(&mut s, command, &p).unwrap();
            assert!(read.reads(), "{command}");
            let control = Control::new();
            control.cancel();
            assert!(read.run(&control).is_err(), "{command}");
        }
        // Nothing to widen, or a wrong distance: nothing is made ahead, and the command says why.
        for q in [json!({"intersects": mixed}), json!({"bbox": [0, 0, 1, 1], "buffer": 5}), json!({"intersects": mixed, "buffer": -1})] {
            assert!(!read_ahead(&mut s, "stac.exportScript", &q).unwrap().reads(), "{q}");
        }
        assert!(s.run("stac.exportScript", &json!({"intersects": mixed, "buffer": -1})).unwrap_err().contains("buffer is a distance"));

        // The selection as it was asked, not as it is when the area lands.
        let mut points = rustgis_data::Dataset::new("pts", rustgis_data::GeometryType::Point, vec![]);
        points.push(Some(point(1.0, 1.0)), vec![]);
        points.push(Some(point(50.0, 50.0)), vec![]);
        let id = s.map_mut().add_dataset(points);
        s.map_mut().layer_mut(id).unwrap().selection = [0].into_iter().collect();
        let q = json!({"layer": id, "buffer": 100});
        let here = s.run("stac.area", &q).unwrap();
        let read = read_ahead(&mut s, "stac.area", &q).unwrap().run(&Control::new()).unwrap();
        s.map_mut().layer_mut(id).unwrap().selection = [1].into_iter().collect();
        assert_eq!(read_land(&mut s, read).unwrap(), here);
        assert_ne!(s.run("stac.area", &q).unwrap(), here);

        // A failed capture (such as an empty selection) stays an error on landing even if
        // features are selected while the request waits in the queue.
        s.map_mut().layer_mut(id).unwrap().selection.clear();
        let read = read_ahead(&mut s, "stac.area", &q).unwrap();
        assert!(!read.reads());
        let read = read.run(&Control::new()).unwrap();
        s.map_mut().layer_mut(id).unwrap().selection = [1].into_iter().collect();
        assert!(read_land(&mut s, read).unwrap_err().contains("select the features to search with first"));
    }
}
