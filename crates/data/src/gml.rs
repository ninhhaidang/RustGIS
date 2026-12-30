//! GML: simple features in Geography Markup Language 2 and 3 — WFS feature collections, OGR's
//! GML, and other application schemas whose features are members of a collection. Each feature
//! type becomes a layer; a feature's simple child elements are its attributes and its first
//! geometry is its shape (points, lines, polygons and their multi forms, envelopes).
//!
//! Coordinates are converted to longitude/latitude from the `srsName` (EPSG codes, URNs and URLs);
//! the URN and URL forms of geographic systems are latitude first, as GML 3 says. A file without
//! one is taken as longitude/latitude, and the report says so when that looks wrong.
//!
//! The file is hostile: no DTD is read, the node count is capped, and features whose geometry
//! can't be read are counted.

use std::cell::Cell;
use std::collections::{BTreeMap, HashMap, HashSet};

use roxmltree::{Node, ParsingOptions};
use rustgis_geom::Coord;

use crate::crs_block::CrsBlock;
use crate::raster::Crs;
use crate::{DataError, Dataset, Field, Geometry, GeometryType, ReadReport, Result, Value};

/// GML file types.
pub const EXTENSIONS: &[&str] = &["gml"];

/// Most feature types (layers) read from one file.
const MAX_LAYERS: usize = 64;

/// Most distinct `srsName` values cached per GML read.
const MAX_SRS_CACHE: usize = 64;

pub(crate) fn local<'a>(n: &Node<'a, '_>) -> &'a str {
    n.tag_name().name()
}

fn is_gml(n: &Node) -> bool {
    n.tag_name().namespace().is_some_and(|ns| ns.starts_with("http://www.opengis.net/gml"))
}

fn text_of(n: &Node) -> String {
    n.children().filter(|t| t.is_text()).filter_map(|t| t.text()).collect::<String>()
}

/// A property's text without the indentation an XML writer lays it out with: a run of whitespace
/// at either end is dropped when it holds a line break, as layout does; spaces on one line (`' R-1'`)
/// are the value's and stay.
fn without_layout(t: &str) -> &str {
    let layout = |run: &str| run.contains(['\n', '\r']);
    let start = t.len() - t.trim_start().len();
    let t = if layout(t.get(..start).unwrap_or("")) { t.get(start..).unwrap_or(t) } else { t };
    let end = t.trim_end().len();
    if layout(t.get(end..).unwrap_or("")) { t.get(..end).unwrap_or(t) } else { t }
}

/// A coordinate system named by `srsName`, and whether its axes are latitude first.
fn srs(name: &str) -> Option<(Crs, bool)> {
    let n = name.trim();
    let up = n.to_ascii_uppercase();
    if up.ends_with("CRS84") {
        return Some((Crs::LonLat, false));
    }
    let code: u32 = horizontal(n).rsplit([':', '/', '#']).next()?.trim().parse().ok()?;
    let xy_code = terrio_crs::SpatialRef::from_epsg(code)
        .ok()
        .and_then(|spatial| spatial.compound_parts().map(|(xy, _)| xy))
        .unwrap_or_else(|| crate::citymodel::horizontal_epsg(code));
    let crs = Crs::from_epsg(xy_code)?;
    Some((crs, lat_first(n, crs)))
}

/// Whether coordinates named by `name`, a name of `crs`, are latitude first. `EPSG:4326` and the
/// old `…epsg.xml#4326` are longitude first; URNs and the opengis.net/def URLs follow the EPSG axis
/// order, latitude first for geographic systems, but for OGC's CRS84, longitude first by definition.
/// A compound system's order is its horizontal part's.
pub(crate) fn lat_first(name: &str, crs: Crs) -> bool {
    let up = name.trim().to_ascii_uppercase();
    (up.starts_with("URN:") || up.contains("OPENGIS.NET/DEF/CRS")) && crs.is_geographic() && !crate::ogc::warp::is_crs84(horizontal(name))
}

/// The horizontal system of a compound URN (`urn:ogc:def:crs,crs:EPSG::25832,crs:EPSG::5783`, its
/// first part), or the name as it is.
pub(crate) fn horizontal(name: &str) -> &str {
    let name = name.trim();
    match name.get(..16) {
        Some(head) if head.eq_ignore_ascii_case("urn:ogc:def:crs,") => {
            name.get(16..).and_then(|rest| rest.split(',').next()).unwrap_or(name)
        }
        _ => name,
    }
}

/// The vertical system of a compound URN (`urn:ogc:def:crs,crs:EPSG::25832,crs:EPSG::5783`, its
/// second part, trimmed), or none when the name isn't one or names no second part.
pub(crate) fn vertical(name: &str) -> Option<&str> {
    let name = name.trim();
    let rest = name.get(..16).filter(|head| head.eq_ignore_ascii_case("urn:ogc:def:crs,")).and(name.get(16..))?;
    rest.split(',').nth(1).map(str::trim).filter(|v| !v.is_empty())
}

/// GML geometry elements read.
const GEOMETRIES: &[&str] = &[
    "Point",
    "MultiPoint",
    "LineString",
    "MultiLineString",
    "Curve",
    "MultiCurve",
    "Polygon",
    "MultiPolygon",
    "Surface",
    "MultiSurface",
    "Envelope",
    "Box",
    "LinearRing",
];

/// Geometry elements this reader doesn't take as a feature's shape: the instantiable members of
/// the substitution groups of `gml:AbstractGeometry`, `gml:AbstractSurfacePatch` and
/// `gml:AbstractCurveSegment` in the GML 3.2.1 schema (geometryBasic0d1d.xsd, geometryAggregates.xsd,
/// geometryComplexes.xsd, geometryPrimitives.xsd, grids.xsd at schemas.opengis.net/gml/3.2.1) that aren't in
/// [`GEOMETRIES`], and GML 2's `GeometryCollection`.
const SHAPES_NOT_READ: &[&str] = &[
    "Arc",
    "ArcByBulge",
    "ArcByCenterPoint",
    "ArcString",
    "ArcStringByBulge",
    "BSpline",
    "Bezier",
    "Circle",
    "CircleByCenterPoint",
    "Clothoid",
    "Cone",
    "CubicSpline",
    "Cylinder",
    "Geodesic",
    "GeometryCollection",
    "GeodesicString",
    "LineStringSegment",
    "OffsetCurve",
    "PolygonPatch",
    "Rectangle",
    "Sphere",
    "Triangle",
    "CompositeCurve",
    "CompositeSolid",
    "CompositeSurface",
    "GeometricComplex",
    "Grid",
    "MultiGeometry",
    "MultiSolid",
    "OrientableCurve",
    "OrientableSurface",
    "PolyhedralSurface",
    "RectifiedGrid",
    "Ring",
    "Shell",
    "Solid",
    "Tin",
    "TriangulatedSurface",
];

/// Whether a GML element under a property is a shape (read, or of a kind not read). Any other GML
/// value (a time, a definition, a description, a measure…) is not.
fn is_shape(name: &str) -> bool {
    GEOMETRIES.contains(&name) || SHAPES_NOT_READ.contains(&name)
}

/// Compare the actual vertical codes, or the source code of an ellipsoid.
#[derive(Clone, Copy, PartialEq, Eq)]
enum HeightSystem {
    Vertical(u32),
    Ellipsoidal(u32),
}

/// No heights yet, heights with no common system, or heights with an agreed system.
type HeightAgreement = Option<Option<HeightSystem>>;

fn agree(past: &mut HeightAgreement, next: HeightAgreement) {
    if let Some(next) = next {
        *past = Some(match *past {
            None => next,
            Some(previous) if previous == next => next,
            Some(_) => None,
        });
    }
}

/// What an `srsName` says about heights: a known system, an unreadable named vertical system, or none.
#[derive(Clone, Copy, PartialEq, Eq)]
enum VerticalLookup<'a> {
    Known(HeightSystem),
    Unreadable(&'a str),
    None,
}

/// Reuse previous lookups without growing unboundedly on a hostile file.
#[derive(Default)]
struct HeightSystems<'a> {
    cache: HashMap<Option<&'a str>, VerticalLookup<'a>>,
    dimensions: HashMap<&'a str, bool>,
}

impl<'a> HeightSystems<'a> {
    fn of(&mut self, name: Option<&'a str>) -> VerticalLookup<'a> {
        if let Some(&system) = self.cache.get(&name) {
            return system;
        }
        let parse = |n: &str| n.rsplit([':', '/', '#']).next()?.trim().parse::<u32>().ok();
        let system = match name {
            None => VerticalLookup::None,
            Some(name) => {
                if let Some(part) = vertical(name) {
                    match parse(part).filter(|&code| CrsBlock::of_epsg(code).is_some()) {
                        Some(code) => VerticalLookup::Known(HeightSystem::Vertical(code)),
                        None => VerticalLookup::Unreadable(part),
                    }
                } else if let Some(code) = parse(name) {
                    if let Some(block) = CrsBlock::of_code(code) {
                        if block.is_ellipsoidal() {
                            VerticalLookup::Known(HeightSystem::Ellipsoidal(code))
                        } else {
                            block.epsg().map_or(VerticalLookup::None, |v| VerticalLookup::Known(HeightSystem::Vertical(v)))
                        }
                    } else if terrio_crs::SpatialRef::from_epsg(code).ok().and_then(|s| s.compound_parts()).is_some() {
                        VerticalLookup::Unreadable(name)
                    } else {
                        VerticalLookup::None
                    }
                } else {
                    VerticalLookup::None
                }
            }
        };
        if self.cache.len() < MAX_SRS_CACHE {
            self.cache.insert(name, system);
        }
        system
    }

    fn has_three_axes(&mut self, name: &'a str) -> bool {
        if let Some(&three_axes) = self.dimensions.get(name) {
            return three_axes;
        }
        let three_axes = srs_has_three_axes(name);
        if self.dimensions.len() < MAX_SRS_CACHE {
            self.dimensions.insert(name, three_axes);
        }
        three_axes
    }
}

/// A compound name or a known EPSG system with three coordinate axes.
fn srs_has_three_axes(name: &str) -> bool {
    vertical(name).is_some()
        || name.rsplit([':', '/', '#']).next().and_then(|code| code.trim().parse().ok()).is_some_and(|code| {
            terrio_crs::SpatialRef::from_epsg(code)
                .is_ok_and(|s| s.compound_parts().is_some() || s.is_geocentric() || (s.is_geographic() && s.has_height()))
        })
}

/// A position list takes its dimension from the CRS in scope (OGC 07-036r1 §10.1.4.2,
/// <https://docs.ogc.org/is/07-036r1/07-036r1.pdf#page=67>). Keep XY when the count or ring
/// closure shows that a file naming a 3D CRS nevertheless writes only X and Y.
fn pos_list_dimension<'a>(node: &Node<'a, '_>, values: &[Option<f64>], systems: &mut HeightSystems<'a>) -> usize {
    let name = node.ancestors().find_map(|a| a.attribute("srsName"));
    let names_three_axes = name.is_some_and(|name| systems.has_three_axes(name));
    if !names_three_axes {
        return 2;
    }
    let len = values.len();
    if values.is_empty() || !len.is_multiple_of(2) {
        return 3;
    }
    if !len.is_multiple_of(3) {
        return 2;
    }
    if let Some(count) = node.attribute("count").and_then(|n| n.trim().parse::<usize>().ok()) {
        if count == len / 2 {
            return 2;
        }
        if count == len / 3 {
            return 3;
        }
    }
    // One list must give the whole ring before its endpoints tell how to read it.
    // Scanning outward from `node` visits each sibling at most twice across a ring's lists.
    let coord_child = |c: &Node| c.is_element() && is_gml(c) && matches!(local(c), "posList" | "pos" | "coord" | "coordinates");
    let whole_ring = node.parent_element().is_some_and(|parent| is_gml(&parent) && local(&parent) == "LinearRing")
        && !node.next_siblings().skip(1).any(|c| coord_child(&c))
        && !node.prev_siblings().skip(1).any(|c| coord_child(&c));
    if whole_ring {
        let closed = |dim| {
            let Some(first) = values.get(..2) else { return false };
            len / dim >= 4
                && first.iter().all(|v| v.is_some_and(f64::is_finite))
                && values.get(len - dim..).and_then(|last| last.get(..2)) == Some(first)
        };
        if closed(2) && !closed(3) {
            return 2;
        }
    }
    3
}

#[derive(Default)]
struct Heights {
    z: Vec<f64>,
    m: Vec<f64>,
    vertices: usize,
    dropped: usize,
    infinite: bool,
    vertical: HeightAgreement,
    had_known_vertical: bool,
    unreadable_vertical: Option<String>,
}

impl Heights {
    fn push(&mut self, z: Option<f64>, m: Option<f64>, extra: usize) {
        self.dropped += extra;
        self.infinite |= z.is_some_and(f64::is_infinite) || m.is_some_and(f64::is_infinite);
        for (values, value) in [(&mut self.z, z), (&mut self.m, m)] {
            if values.is_empty() && value.is_some() {
                values.resize(self.vertices, f64::NAN);
            }
            if !values.is_empty() || value.is_some() {
                values.push(value.filter(|v| v.is_finite()).unwrap_or(f64::NAN));
            }
        }
        self.vertices += 1;
    }

    fn append(&mut self, mut other: Self) {
        for (values, other_values) in [(&mut self.z, &mut other.z), (&mut self.m, &mut other.m)] {
            if values.is_empty() && !other_values.is_empty() {
                values.resize(self.vertices, f64::NAN);
            }
            if other_values.is_empty() {
                if !values.is_empty() {
                    values.resize(self.vertices + other.vertices, f64::NAN);
                }
            } else {
                values.append(other_values);
            }
        }
        self.vertices += other.vertices;
        self.dropped += other.dropped;
        self.infinite |= other.infinite;
        agree(&mut self.vertical, other.vertical);
        self.had_known_vertical |= other.had_known_vertical;
        if self.unreadable_vertical.is_none() {
            self.unreadable_vertical = other.unreadable_vertical;
        }
    }

    fn only_first(&mut self) {
        self.dropped += [&self.z, &self.m].into_iter().map(|v| v.iter().skip(1).filter(|v| v.is_finite()).count()).sum::<usize>();
        self.z.truncate(1);
        self.m.truncate(1);
        self.vertices = 1;
    }
}

/// The coordinates under a node: `gml:pos`/`gml:posList` (with `srsDimension`),
/// `gml:coordinates` (`cs`, `ts`) or `gml:coord` (`X`, `Y`, `Z`), with their heights and measures.
fn coords_with_heights<'a>(n: &Node<'a, '_>, systems: &mut HeightSystems<'a>, track_vertical: bool) -> Option<(Vec<Coord>, Heights)> {
    let mut out = Vec::new();
    let mut heights = Heights::default();
    let point = local(n) == "Point";
    for (i, c) in n.descendants().filter(|d| d.is_element() && is_gml(d)).enumerate() {
        if i.is_multiple_of(4096) && crate::progress::check().is_err() {
            return None;
        }
        let from = heights.vertices;
        match local(&c) {
            "pos" | "posList" | "lowerCorner" | "upperCorner" => {
                let mut v = Vec::<Option<f64>>::new();
                for (i, token) in text_of(&c).split_whitespace().enumerate() {
                    if i.is_multiple_of(4096) && crate::progress::check().is_err() {
                        return None;
                    }
                    v.push(token.parse().ok());
                }
                // Without srsDimension, one position's dimension is its count (a 3D `pos`).
                let one = local(&c) != "posList" && (2..=4).contains(&v.len());
                let dim: usize = match c.ancestors().find_map(|a| a.attribute("srsDimension")) {
                    Some(d) => d.parse().ok().filter(|d| (2..=4).contains(d))?,
                    None if one => v.len(),
                    None if local(&c) == "posList" => pos_list_dimension(&c, &v, systems),
                    None => 2,
                };
                if !v.len().is_multiple_of(dim) {
                    return None;
                }
                for p in v.chunks(dim) {
                    let x = (*p.first()?)?;
                    let y = (*p.get(1)?)?;
                    let (z, z_bad) = match p.get(2).copied() {
                        None => (None, 0),
                        Some(Some(val)) => (Some(val), 0),
                        Some(None) => (None, 1),
                    };
                    let (m, m_bad) = match p.get(3).copied() {
                        None => (None, 0),
                        Some(Some(val)) => (Some(val), 0),
                        Some(None) => (None, 1),
                    };
                    out.push(Coord::new(x, y));
                    heights.push(z, m, z_bad + m_bad);
                }
            }
            "coordinates" => {
                let cs = c.attribute("cs").unwrap_or(",");
                let ts = c.attribute("ts").unwrap_or(" ");
                let text = text_of(&c);
                for tuple in
                    text.split(|ch: char| if ts == " " { ch.is_whitespace() } else { ts.contains(ch) }).filter(|t| !t.trim().is_empty())
                {
                    let parts: Vec<&str> = tuple.split(cs).collect();
                    let x: f64 = parts.first()?.trim().parse().ok()?;
                    let y: f64 = parts.get(1)?.trim().parse().ok()?;
                    let parse_ord = |i: usize| -> (Option<f64>, usize) {
                        match parts.get(i) {
                            None => (None, 0),
                            Some(t) => match t.trim().parse::<f64>() {
                                Ok(val) => (Some(val), 0),
                                Err(_) => (None, 1),
                            },
                        }
                    };
                    let (z, z_bad) = parse_ord(2);
                    let (m, m_bad) = parse_ord(3);
                    heights.push(z, m, z_bad + m_bad + parts.len().saturating_sub(4));
                    out.push(Coord::new(x, y));
                }
            }
            "coord" => {
                let get = |k: &str| c.children().find(|x| x.is_element() && local(x) == k).map(|x| text_of(&x).trim().parse::<f64>());
                let z = get("Z");
                let unreadable = usize::from(z.as_ref().is_some_and(std::result::Result::is_err));
                heights.push(z.and_then(std::result::Result::ok), None, unreadable);
                out.push(Coord::new(get("X")?.ok()?, get("Y")?.ok()?));
            }
            _ => {}
        }
        // Only heights on retained vertices describe the system. A Point uses its first vertex.
        if track_vertical
            && from < heights.vertices
            && heights.z.get(from..).is_some_and(|z| {
                if point { from == 0 && z.first().is_some_and(|z| z.is_finite()) } else { z.iter().any(|z| z.is_finite()) }
            })
        {
            let name = c.ancestors().find_map(|n| n.attribute("srsName"));
            match systems.of(name) {
                VerticalLookup::Known(system) => {
                    heights.had_known_vertical = true;
                    agree(&mut heights.vertical, Some(Some(system)));
                }
                VerticalLookup::None => agree(&mut heights.vertical, Some(None)),
                VerticalLookup::Unreadable(bad) => {
                    agree(&mut heights.vertical, Some(None));
                    if heights.unreadable_vertical.is_none() {
                        heights.unreadable_vertical = Some(bad.to_string());
                    }
                }
            }
        }
    }
    out.iter().all(|c| c.is_finite()).then_some((out, heights))
}

fn coords<'a>(n: &Node<'a, '_>, systems: &mut HeightSystems<'a>) -> Option<Vec<Coord>> {
    coords_with_heights(n, systems, false).map(|(coords, _)| coords)
}

fn ring((mut r, mut z): (Vec<Coord>, Heights)) -> Option<(Vec<Coord>, Heights)> {
    if r.first() != r.last() {
        r.push(*r.first()?);
        z.push(z.z.first().copied(), z.m.first().copied(), 0);
    }
    (r.len() >= 4).then_some((r, z))
}

/// The rings kept of a polygon or surface patch: the first exterior (outerBoundaryIs) ring, `None`
/// without one, then the interiors. Each comes with its boundary element and whether it had Z or M.
/// `lost` counts the rings left out: too few points or unreadable, and exterior rings past the first.
fn kept_rings<'a>(
    p: &Node<'a, '_>,
    lost: &Cell<usize>,
    systems: &mut HeightSystems<'a>,
    track_vertical: bool,
) -> Option<Vec<(roxmltree::NodeId, Vec<Coord>, Heights)>> {
    // Each ring `ring` keeps: at least four positions once closed, closed if it wasn't.
    let mut boundary = |names: &[&str]| -> Vec<(roxmltree::NodeId, Vec<Coord>, Heights)> {
        let kept = |b: Node<'a, '_>| {
            let r = coords_with_heights(&b, systems, track_vertical).and_then(ring).map(|(r, z)| (b.id(), r, z));
            lost.set(lost.get() + usize::from(r.is_none()));
            r
        };
        p.descendants().filter(|d| d.is_element() && is_gml(d) && names.contains(&local(d))).filter_map(kept).collect()
    };
    let mut outers = boundary(&["exterior", "outerBoundaryIs"]).into_iter();
    let outer = outers.next()?;
    lost.set(lost.get() + outers.count());
    let mut rings = vec![outer];
    rings.extend(boundary(&["interior", "innerBoundaryIs"]));
    Some(rings)
}

/// The rings of a polygon or surface patch, exterior first. Only the rings kept mark Z or M; `lost`
/// counts the others ([`kept_rings`]).
fn polygon<'a>(
    p: &Node<'a, '_>,
    heights: &mut Heights,
    lost: &Cell<usize>,
    systems: &mut HeightSystems<'a>,
    track_vertical: bool,
) -> Option<Vec<Vec<Coord>>> {
    let rings = kept_rings(p, lost, systems, track_vertical)?;
    Some(
        rings
            .into_iter()
            .map(|(_, r, z)| {
                heights.append(z);
                r
            })
            .collect(),
    )
}

/// A GML geometry element as a geometry with its vertex ordinates. `lost`
/// counts the rings and surface patches left out (too few points, or unreadable). Members of a
/// multi-geometry left out are counted by `parts_lost`.
fn geometry<'a>(g: &Node<'a, '_>, heights: &mut Heights, lost: &Cell<usize>, systems: &mut HeightSystems<'a>) -> Option<Geometry> {
    let kids =
        |names: &[&str]| -> Vec<Node> { g.descendants().filter(|d| d.is_element() && is_gml(d) && names.contains(&local(d))).collect() };
    match local(g) {
        "Point" => {
            let (xy, mut z) = coords_with_heights(g, systems, true)?;
            let point = *xy.first()?;
            z.only_first();
            heights.append(z);
            Some(Geometry::Point(point))
        }
        "MultiPoint" => {
            let pts: Vec<Coord> = kids(&["Point"])
                .iter()
                .filter_map(|p| {
                    let (xy, mut z) = coords_with_heights(p, systems, true)?;
                    let point = *xy.first()?;
                    z.only_first();
                    heights.append(z);
                    Some(point)
                })
                .collect();
            (!pts.is_empty()).then_some(Geometry::MultiPoint(pts))
        }
        "LineString" | "Curve" | "LinearRing" => {
            let (c, z) = coords_with_heights(g, systems, true)?;
            (c.len() >= 2).then(|| {
                heights.append(z);
                Geometry::Line(vec![c])
            })
        }
        "MultiLineString" | "MultiCurve" => {
            // Only a part kept (two points or more) marks Z or M.
            let kept = |l: &Node<'a, '_>| {
                let (c, z) = coords_with_heights(l, systems, true).filter(|(c, _)| c.len() >= 2)?;
                heights.append(z);
                Some(c)
            };
            let parts: Vec<Vec<Coord>> = kids(&["LineString", "Curve"]).iter().filter_map(kept).collect();
            (!parts.is_empty()).then_some(Geometry::Line(parts))
        }
        "Polygon" => Some(Geometry::Polygon(vec![polygon(g, heights, lost, systems, true)?])),
        "Surface" | "MultiPolygon" | "MultiSurface" => {
            let polys: Vec<Vec<Vec<Coord>>> = kids(&["Polygon", "PolygonPatch"])
                .iter()
                .filter_map(|p| {
                    // A polygon left out whole counts once, not by its rings; a multi-geometry's
                    // member left out is counted by `parts_lost`, so only a surface's patch here.
                    let rings = Cell::new(0);
                    let poly = polygon(p, heights, &rings, systems, true);
                    let whole = usize::from(!local(g).starts_with("Multi"));
                    lost.set(lost.get() + if poly.is_some() { rings.get() } else { whole });
                    poly
                })
                .collect();
            // A plain surface's triangles, rectangles and parametric patches (cones, cylinders,
            // spheres) aren't read: said as left out (a
            // multi-surface's are counted by `parts_lost`).
            if !polys.is_empty() && !local(g).starts_with("Multi") {
                lost.set(lost.get() + kids(&["Triangle", "Rectangle", "Cone", "Cylinder", "Sphere"]).len());
            }
            (!polys.is_empty()).then_some(Geometry::Polygon(polys))
        }
        "Envelope" | "Box" => {
            let (c, z) = coords_with_heights(g, systems, false)?;
            heights.dropped += z.dropped + z.z.iter().chain(&z.m).filter(|z| z.is_finite()).count();
            heights.infinite |= z.infinite;
            let (a, b) = (c.first()?, c.get(1)?);
            let (w, e, s, n) = (a.x.min(b.x), a.x.max(b.x), a.y.min(b.y), a.y.max(b.y));
            (w < e && s < n).then(|| {
                Geometry::Polygon(vec![vec![vec![
                    Coord::new(w, s),
                    Coord::new(e, s),
                    Coord::new(e, n),
                    Coord::new(w, n),
                    Coord::new(w, s),
                ]]])
            })
        }
        _ => None,
    }
}

/// How many parts of a multi-geometry give nothing to keep: a member that is only a reference
/// (`xlink:href`), or a part too short (a line of one point) or with unreadable coordinates. 0 for other geometries.
fn parts_lost<'a>(g: &Node<'a, '_>, systems: &mut HeightSystems<'a>) -> usize {
    let kind = local(g);
    if !kind.starts_with("Multi") {
        return 0;
    }
    let leaf = |x: &Node| {
        x.is_element()
            && is_gml(x)
            && matches!(
                (kind, local(x)),
                ("MultiPoint", "Point")
                    | ("MultiLineString" | "MultiCurve", "LineString" | "Curve")
                    | ("MultiPolygon" | "MultiSurface", "Polygon" | "PolygonPatch")
            )
    };
    let mut gives = |x: &Node<'a, '_>| match kind {
        "MultiPoint" => coords(x, systems).is_some_and(|c| !c.is_empty()),
        "MultiLineString" | "MultiCurve" => coords(x, systems).is_some_and(|c| c.len() >= 2),
        _ => polygon(x, &mut Heights::default(), &Cell::new(0), systems, false).is_some(),
    };
    // A member nested in a part (a composite's `surfaceMember`) that is only a reference.
    let reference = |x: &Node| x.is_element() && is_gml(x) && local(x).ends_with("Member") && !x.children().any(|c| c.is_element());
    // A member lost whole (a reference, no part in it) counts once; one holding parts counts those
    // it can't give, and the unread shapes and references nested in it outside a part read or a
    // shape already counted, so a member with one part read and one not says the second.
    let mut lost = |part: Node<'a, '_>| {
        let leaves: Vec<Node<'a, '_>> = part.descendants().filter(&leaf).collect();
        if leaves.is_empty() {
            return 1;
        }
        // The elements holding a part (the parts too), marked once so each check below is a walk up
        // the tree, not down it: a hostile member can't make it quadratic.
        let holds: std::collections::HashSet<roxmltree::NodeId> =
            leaves.iter().flat_map(|l| l.ancestors().take_while(|a| *a != part).map(|a| a.id())).collect();
        // A shape nested in a part with nothing in it the reader takes: a triangle, an arc, a
        // surface that is only a reference.
        let unread_shape = |x: &Node| x.is_element() && is_gml(x) && is_shape(local(x)) && !holds.contains(&x.id());
        // Whether something between `x` and the part is a part read or a shape counted.
        let inside = |x: &Node| x.ancestors().skip(1).take_while(|a| *a != part).any(|a| unread_shape(&a) || leaf(&a));
        let shapes = part.descendants().skip(1).filter(|x| unread_shape(x) && !inside(x)).count();
        let refs = part.descendants().skip(1).filter(|x| reference(x) && !inside(x)).count();
        leaves.iter().filter(|x| !gives(x)).count() + shapes + refs
    };
    // A member property holds one part (`curveMember`), a members property several (`curveMembers`).
    g.children()
        .filter(|m| m.is_element())
        .flat_map(|m| {
            let n = local(&m);
            if n.ends_with("Members") {
                m.children().filter(|c| c.is_element()).collect()
            } else if n.ends_with("Member") {
                vec![m]
            } else {
                Vec::new()
            }
        })
        .map(&mut lost)
        .sum()
}

/// The kinds of curve segment (an `Arc`, a `BSpline`…) under the curves a geometry keeps, which are
/// read as their control points (a segment given by a centre point, as that centre). Only segments
/// other than `LineStringSegment` count. The curves of a ring or a multi-curve part that isn't kept
/// don't: those are said as lost.
fn approximated<'a>(g: &Node<'a, '_>, systems: &mut HeightSystems<'a>) -> Vec<String> {
    let surface = matches!(local(g), "Polygon" | "Surface" | "MultiPolygon" | "MultiSurface");
    let multi = matches!(local(g), "MultiCurve" | "MultiLineString");
    let is = |n: &Node, name: &str| n.is_element() && is_gml(n) && local(n) == name;
    // The boundaries of the rings kept: worked out once, and only for a geometry with such a curve.
    let mut rings: Option<HashSet<roxmltree::NodeId>> = None;
    let mut names = Vec::new();
    for c in g.descendants().filter(|c| is(c, "Curve")) {
        let segments = c.children().filter(|s| is(s, "segments")).flat_map(|s| s.children()).filter(|x| x.is_element() && is_gml(x));
        let curved: Vec<String> = segments.map(|x| local(&x).to_string()).filter(|n| n != "LineStringSegment").collect();
        if curved.is_empty() {
            continue;
        }
        // Whether the curve is kept: under the nearest ring boundary if that ring is, or else, in a
        // multi-curve, with at least two coordinates. (`ancestors` starts at the node itself.)
        let kept = if !surface {
            !multi || coords(&c, systems).is_some_and(|v| v.len() >= 2)
        } else {
            let boundary = c.ancestors().take_while(|a| a != g).find(|a| {
                a.is_element() && is_gml(a) && matches!(local(a), "exterior" | "outerBoundaryIs" | "interior" | "innerBoundaryIs")
            });
            boundary.is_some_and(|b| {
                rings
                    .get_or_insert_with(|| {
                        let polygons = g.descendants().filter(|p| is(p, "Polygon") || is(p, "PolygonPatch"));
                        polygons
                            .filter_map(|p| kept_rings(&p, &Cell::new(0), systems, false))
                            .flatten()
                            .map(|(boundary, ..)| boundary)
                            .collect()
                    })
                    .contains(&b.id())
            })
        };
        if kept {
            names.extend(curved);
        }
    }
    names
}

/// The first few distinct names of what a notice counts; more are said as `…`.
#[derive(Default)]
struct Names(Vec<String>, bool);

impl Names {
    fn add(&mut self, p: impl AsRef<str> + Into<String>) {
        if !self.0.iter().any(|n| n == p.as_ref()) {
            if self.0.len() < 3 {
                self.0.push(p.into());
            } else {
                self.1 = true;
            }
        }
    }
    fn said(&self) -> String {
        self.0.join(", ") + if self.1 { ", …" } else { "" }
    }
}

/// Most attribute columns of a feature type.
const MAX_COLUMNS: usize = 500;

/// A feature type being read: its attribute columns in order of appearance, and its rows.
#[derive(Default)]
struct Kind {
    columns: Vec<String>,
    rows: Vec<(Option<crate::Shape>, BTreeMap<String, String>)>,
    /// The system shared by the retained heights in this layer.
    vertical: HeightAgreement,
    /// Whether at least one retained height in this layer declared a known vertical system.
    had_known_vertical: bool,
    /// Retained features with at least one finite height.
    height_features: usize,
    /// Features whose retained heights named an unreadable vertical system, and the first name seen.
    unreadable_vertical: Option<String>,
    unreadable_vertical_count: usize,
    /// Z or M values left out of retained features.
    zm: usize,
    infinite_zm: usize,
    /// Properties not read (a nested record, a time, a shape past the one kept): how many, and the
    /// first few names.
    unread: usize,
    unread_names: Names,
    /// Features whose shape couldn't be read.
    skipped: usize,
    /// Values of a property the feature already had (the last is kept), and values of properties
    /// past the column cap: how many, and the first few names.
    repeated: usize,
    repeated_names: Names,
    capped: usize,
    capped_names: Names,
    /// Members of multi-geometries that gave nothing to keep.
    parts_lost: usize,
    /// Rings and surface patches of its geometries left out.
    lost: usize,
    /// Features with curve segments read as their control points: how many, and the first few kinds.
    approximated: usize,
    approximated_names: Names,
    /// Features with curve segments given by a centre point, which is read as a vertex.
    centred: usize,
}

/// A standard member element, under any namespace.
fn is_member(n: &Node) -> bool {
    n.is_element() && matches!(local(n), "featureMember" | "featureMembers" | "member" | "members")
}

fn is_gml_shape(n: Node) -> bool {
    n.is_element() && is_gml(&n) && is_shape(local(&n))
}

/// Whether a property of `feature` directly holds a GML shape, its bounds aside.
fn has_shape_property(feature: &Node) -> bool {
    feature.children().any(|p| p.is_element() && !(is_gml(&p) && local(&p) == "boundedBy") && p.children().any(is_gml_shape))
}

/// Finds inline features in direct application-schema members. A root with a property that
/// directly holds a GML geometry isn't read as a collection.
fn application_features<'a, 'input>(root: Node<'a, 'input>, file_name: &str, report: &mut ReadReport) -> Result<Vec<Node<'a, 'input>>> {
    let holds_shape = |n: Node| n.is_element() && n.children().any(is_gml_shape);
    let bounds = |n: &Node| is_gml(n) && local(n) == "boundedBy";
    let has_text = |n: Node| n.is_text() && n.text().is_some_and(|text| !text.trim().is_empty());
    let property = |n: &str| n.ends_with("Member") || n.ends_with("Members");
    // GML names properties in lower camel case: a member's child named like one, with no shape of
    // its own but one further in, is a nested collection.
    let nested = |n: &Node| {
        property(local(n))
            && local(n).starts_with(char::is_lowercase)
            && !has_shape_property(n)
            && n.descendants().any(|d| has_shape_property(&d))
    };
    if is_gml_shape(root) || root.tag_name().namespace().is_some_and(|ns| ns.starts_with(crate::citygml::CITYGML)) {
        return Ok(Vec::new());
    }

    let mut features = Vec::new();
    let mut has_shape = false;
    let mut omitted = 0;
    let mut omitted_names = Names::default();
    let mut omit = |name: &str| {
        omitted += 1;
        omitted_names.add(name);
    };
    for member in root.children().filter(|n| (n.is_element() && !bounds(n)) || has_text(*n)) {
        crate::progress::check()?;
        if has_text(member) {
            omit("root text");
            continue;
        }
        if holds_shape(member) {
            return Ok(Vec::new());
        }
        let name = local(&member);
        if !is_gml(&member) && !is_member(&member) && name != "cityObjectMember" && property(name) {
            let mut empty = true;
            for child in member.children().filter(|n| n.is_element() || has_text(*n)) {
                crate::progress::check()?;
                empty = false;
                if has_text(child) {
                    omit(&format!("{name} text"));
                } else if is_gml(&child) || nested(&child) || child.first_element_child().is_none() {
                    omit(local(&child));
                } else {
                    has_shape = has_shape || has_shape_property(&child);
                    if child.children().any(has_text) {
                        omit(&format!("{} text", local(&child)));
                    }
                    features.push(child);
                }
            }
            if !empty {
                continue;
            }
        }
        omit(name);
    }
    if !has_shape {
        return Ok(Vec::new());
    }
    if omitted > 0 {
        let what = if omitted == 1 { "item" } else { "items" };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedValue,
            format!("{file_name}: {omitted} {what} not read when reading application members ({})", omitted_names.said()),
        ));
    }
    Ok(features)
}

/// Reads a GML file into a layer per feature type (those with features). Cancel is looked at
/// between features; parsing the whole document first is one step without a look.
pub fn read(file_name: &str, bytes: &[u8]) -> Result<Vec<(Dataset, ReadReport)>> {
    read_with_members(file_name, bytes, true)
}

/// Uses only standard members inside archives so their layer and memory budgets stay available
/// to the same files.
pub(crate) fn read_with_members(file_name: &str, bytes: &[u8], application_members: bool) -> Result<Vec<(Dataset, ReadReport)>> {
    let stem = std::path::Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("gml").to_string();
    let text = std::str::from_utf8(bytes).map_err(|_| DataError::Format(format!("{file_name} is not UTF-8 text")))?;
    let opts = ParsingOptions { allow_dtd: false, nodes_limit: crate::io::XML_NODES, ..ParsingOptions::default() };
    let doc = crate::xml::parse(text.trim_start_matches('\u{feff}'), opts).map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
    let root = doc.root_element();
    // The features: children of member elements (not of one inside a feature, such as a
    // property or a geometry collection's member named alike).
    let members: Vec<Node> = root
        .descendants()
        .filter(|n| is_member(n) && n.ancestors().skip(1).all(|a| !is_member(&a)))
        .flat_map(|m| m.children().filter(|c| c.is_element()))
        .filter(|f| !(is_gml(f) && GEOMETRIES.contains(&local(f))))
        .collect();
    let mut report = ReadReport::default();
    let mut found = ReadReport::default();
    let application = application_features(root, file_name, &mut found)?;
    let members = if members.is_empty() && application_members {
        report = found;
        application
    } else {
        // A root that is a member has these read as its features, and one holding members but no
        // shape of its own only wraps features that are read.
        let counted = |f: &&Node| has_shape_property(f) || !f.descendants().any(|n| is_member(&n));
        let count = if is_member(&root) { 0 } else { application.iter().filter(counted).count() };
        if !members.is_empty() && count > 0 {
            let them = if count == 1 { "feature" } else { "features" };
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!("{file_name}: {count} {them} in application members not read beside standard members"),
            ));
        }
        members
    };
    if members.is_empty() {
        let reason = if application_members {
            "no features found in featureMember, member or …Member elements"
        } else {
            "no features (featureMember elements) in the GML"
        };
        return Err(DataError::Format(format!("{file_name}: {reason}")));
    }
    let mut kinds: BTreeMap<String, Kind> = BTreeMap::new();
    let mut order: Vec<String> = Vec::new();
    let mut file_srs: Option<(Crs, bool)> = None;
    let mut unknown_srs: Option<String> = None;
    let mut srs_cache: HashMap<&str, Option<(Crs, bool)>> = HashMap::new();
    let mut systems = HeightSystems::default();
    let mut over = 0usize;
    // Rings and parts left out of the geometries kept.
    for f in members {
        // Read ahead, off the UI thread: a large file can be cancelled between features.
        crate::progress::check()?;
        let name = local(&f).to_string();
        if !kinds.contains_key(&name) {
            if kinds.len() >= MAX_LAYERS {
                over += 1;
                continue;
            }
            order.push(name.clone());
        }
        let kind = kinds.entry(name).or_default();
        let mut attrs = BTreeMap::new();
        let mut geom = None;
        let mut bad = false;
        // Z or M values left out of the kept geometry.
        let mut zm = 0;
        // Rings and surface patches left out of the geometry kept.
        let mut rings_lost = 0;
        // Properties not read, and those holding GML of a kind not read (another kind of
        // geometry): the feature's unreadable shape when it has none, else not read.
        // Each with the property's place, so the notice names them in document order.
        let (mut unread, mut shapes_not_read): (Vec<(usize, String)>, Vec<(usize, String)>) = (Vec::new(), Vec::new());
        // Geometry properties that couldn't be read: said as not read when another gave the shape.
        let mut failed = Vec::new();
        for (at, p) in f.children().filter(|c| c.is_element()).enumerate() {
            // A property holding a geometry, or a simple value.
            // A feature's bounding box (gml:boundedBy) is neither its shape nor an attribute.
            if is_gml(&p) && local(&p) == "boundedBy" {
                continue;
            }
            if let Some(g) = p.children().find(|c| c.is_element() && is_gml(c) && GEOMETRIES.contains(&local(c))) {
                if geom.is_some() {
                    unread.push((at, local(&p).to_string()));
                    continue;
                }
                let s = g.attribute("srsName").or_else(|| g.descendants().find_map(|d| d.attribute("srsName")));
                // A system RustGIS doesn't know is said only for a geometry read in it.
                let mut unknown = None;
                if let Some(s) = s {
                    let resolved = if let Some(&cached) = srs_cache.get(s) {
                        cached
                    } else {
                        let found = srs(s);
                        if srs_cache.len() < MAX_SRS_CACHE {
                            srs_cache.insert(s, found);
                        }
                        found
                    };
                    match resolved {
                        Some(found) => {
                            file_srs.get_or_insert(found);
                        }
                        None => unknown = Some(s.to_string()),
                    }
                }
                let (mut dims, lost) = (Heights::default(), Cell::new(0));
                let read = geometry(&g, &mut dims, &lost, &mut systems);
                crate::progress::check()?;
                match read {
                    Some(gm) => {
                        if unknown.is_some() {
                            unknown_srs = unknown;
                        }
                        zm = dims.dropped;
                        kind.infinite_zm += usize::from(dims.infinite);
                        rings_lost += lost.get();
                        agree(&mut kind.vertical, dims.vertical);
                        kind.had_known_vertical |= dims.had_known_vertical;
                        kind.height_features += usize::from(dims.vertical.is_some());
                        if let Some(bad) = dims.unreadable_vertical {
                            kind.unreadable_vertical.get_or_insert(bad);
                            kind.unreadable_vertical_count += 1;
                        }
                        let shape = if !dims.z.is_empty() || !dims.m.is_empty() {
                            let z = (!dims.z.is_empty()).then_some(dims.z);
                            let m = (!dims.m.is_empty()).then_some(dims.m);
                            let values = crate::Zm::new(z, m).map_err(|e| DataError::Format(e.to_string()))?;
                            crate::Shape::with_zm(gm, values).map_err(|e| DataError::Format(e.to_string()))?
                        } else {
                            crate::Shape::flat(gm)
                        };
                        geom = Some(shape);
                        kind.parts_lost += parts_lost(&g, &mut systems);
                        let (centred, approx): (Vec<String>, Vec<String>) =
                            approximated(&g, &mut systems).into_iter().partition(|n| n.ends_with("ByCenterPoint"));
                        kind.centred += usize::from(!centred.is_empty());
                        kind.approximated += usize::from(!approx.is_empty());
                        for n in approx {
                            kind.approximated_names.add(n);
                        }
                    }
                    None => {
                        bad = true;
                        failed.push((at, local(&p).to_string()));
                    }
                }
            } else if let Some(c) = p.children().find(|c| c.is_element() && is_gml(c)) {
                // A geometry of a kind not read (a CompositeCurve, a Solid…) may be the feature's
                // only shape; another GML value (a time, a definition) is no shape.
                if is_shape(local(&c)) { &mut shapes_not_read } else { &mut unread }.push((at, local(&p).to_string()));
            } else if p.children().any(|c| c.is_element()) {
                // A nested record isn't an attribute.
                unread.push((at, local(&p).to_string()));
            } else {
                let key = local(&p).to_string();
                if !kind.columns.contains(&key) {
                    if kind.columns.len() >= MAX_COLUMNS {
                        kind.capped += 1;
                        kind.capped_names.add(key);
                        continue;
                    }
                    kind.columns.push(key.clone());
                }
                if attrs.insert(key.clone(), without_layout(&text_of(&p)).to_string()).is_some() {
                    kind.repeated += 1;
                    kind.repeated_names.add(key);
                }
            }
        }
        // With no shape read, the first one that failed or isn't read is the feature's unreadable
        // shape; any others are said as not read.
        failed.append(&mut shapes_not_read);
        failed.sort_by_key(|(at, _)| *at);
        if geom.is_none() && !failed.is_empty() {
            bad = true;
            unread.extend(failed.drain(..).skip(1));
        } else {
            unread.append(&mut failed);
        }
        unread.sort_by_key(|(at, _)| *at);
        for (_, p) in unread {
            kind.unread += 1;
            kind.unread_names.add(p);
        }
        // A gml:id is a feature's id when it has no other.
        if let Some(id) = f.attributes().find(|a| a.name() == "id" || a.name() == "fid").map(|a| a.value().to_string()) {
            if !kind.columns.iter().any(|c| c == "gml_id") {
                kind.columns.insert(0, "gml_id".into());
            }
            attrs.insert("gml_id".into(), id);
        }
        // A geometry that couldn't be read, unless another property gave the feature its shape.
        kind.skipped += usize::from(bad && geom.is_none());
        kind.zm += zm;
        kind.lost += rings_lost;
        kind.rows.push((geom, attrs));
    }
    if over > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedOverLimit,
            format!("{over} features of more than {MAX_LAYERS} feature types were left out"),
        ));
    }
    if let Some(s) = &unknown_srs {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::AssumedCrs,
            format!("unknown coordinate system '{s}': coordinates are read as they are"),
        ));
    }
    let transform = match file_srs {
        Some((c, swap)) => Some((if c == Crs::LonLat { None } else { Some(c.transformer().map_err(DataError::Format)?) }, swap)),
        None => None,
    };
    let single = order.len() == 1;
    let mut out = Vec::new();
    for name in order {
        let Some(kind) = kinds.remove(&name) else { continue };
        let fields: Vec<Field> = kind
            .columns
            .iter()
            .map(|c| {
                Field::new(
                    c.clone(),
                    crate::io::text_type(
                        kind.rows.iter().filter_map(|(_, a)| a.get(c)).map(String::as_str).filter(|v| !Value::is_null_marker(v)),
                    ),
                )
            })
            .collect();
        let title = if single { stem.clone() } else { format!("{stem} {name}") };
        let mut ds = Dataset::new(title, GeometryType::None, fields);
        let (zm, unread, parts) = (kind.zm, kind.unread, kind.parts_lost);
        let unread_names = kind.unread_names.said();
        let (mut outside, mut null_text) = (false, Vec::new());
        // Held as the file holds its coordinates, in its own system (in the axis order RustGIS
        // gives every system's), when RustGIS converts it.
        if let Some((Some(_), _)) = &transform
            && let Some((c, _)) = file_srs
        {
            ds.held_in = c;
        }
        // The datum grids the count of places began with.
        let generation = crate::raster::crs::grid_generation();
        for (g, attrs) in kind.rows {
            crate::progress::check()?;
            let g = g.map(|shape| {
                if matches!(&transform, Some((_, true))) {
                    let swapped = shape.geometry().map_coords(&|c| Coord::new(c.y, c.x));
                    crate::Shape::carrying(swapped, shape.zm())
                } else {
                    shape
                }
            });
            // Converted, its places are counted once the rows are read; else its box as it is.
            if !matches!(&transform, Some((Some(_), _)))
                && let Some(e) = g.as_ref().map(|g| g.geometry().extent()).filter(|e| !e.is_empty())
            {
                outside |= e.min_x < -180.0 || e.max_x > 180.0 || e.min_y < -90.0 || e.max_y > 90.0;
            }
            let row = ds
                .fields
                .iter()
                .enumerate()
                .map(|(k, f)| match attrs.get(&f.name) {
                    Some(v) if Value::is_null_marker(v) => {
                        crate::source::null_text_at(&mut null_text, k);
                        Value::Null
                    }
                    Some(v) => Value::parse_file(v, f.ty),
                    None => Value::Null,
                })
                .collect();
            ds.push_next_shape(g, row);
        }
        // A place that can't be given in longitude/latitude is kept as the file holds it, and
        // counted: its feature doesn't draw, and each step that needs longitude/latitude leaves it
        // out and says so (#2032 C2f-4b). Its box in longitude/latitude from the rest; one that
        // isn't finite counts as no place lost. Each place checked, none converted kept: not a
        // missing grid's loss. On threads once there are many.
        let counted = match &transform {
            Some((Some(t), _)) => crate::ReadPlaces::by(&ds.features, |g| {
                let (mut ok, mut e) = (true, rustgis_geom::Extent::EMPTY);
                g.for_each_coord(|c| match t.to_lonlat_unnoted(c) {
                    Some(l) if l.is_finite() => e.expand(l),
                    _ if !c.is_finite() => {}
                    _ => ok = false,
                });
                (e, ok)
            })?,
            _ => crate::ReadPlaces::default(),
        };
        let all = counted.all;
        if !all.is_empty() {
            outside |= all.min_x < -180.0 || all.max_x > 180.0 || all.min_y < -90.0 || all.max_y > 90.0;
        }
        if let Some((Some(_), _)) = &transform
            && let Some((c, _)) = file_srs
        {
            ds.features.keep_lonlat_extent(c, generation, all);
        }
        ds.geometry_type = crate::io::dominant_type(&ds);
        // The file's notices go with its first layer only.
        let mut rep = if out.is_empty() { report.clone() } else { ReadReport::default() };
        // Features whose shape couldn't be read are said with their own feature type. These rows
        // are kept, without their geometry: `skipped` counts them as the reading corpus compares.
        rep.skipped = kind.skipped;
        if kind.skipped > 0 {
            let what = if kind.skipped == 1 { "feature" } else { "features" };
            // Kept, without the geometry.
            rep.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedGeometry,
                format!("{}: {} {what} had geometry that couldn't be read", ds.name, kind.skipped),
            ));
        }
        if let Some((c, _)) = file_srs {
            rep.messages
                .extend(crate::io::kept_unplaced_note("features", counted.unplaced, counted.placed == 0, c).map(|n| n.prefixed(&ds.name)));
        }
        if let Some((c, _)) = file_srs {
            rep.messages.extend(crate::io::beyond_lonlat_note("features", counted.beyond, c).map(|n| format!("{}: {n}", ds.name)));
        }
        if file_srs.is_none() && outside {
            rep.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::AssumedCrs,
                "the GML doesn't say its coordinate system (srsName) and its coordinates aren't longitude/latitude",
            ));
        }
        // Said with the layer it happened in, which may be the only one added.
        if kind.lost > 0 {
            let what =
                if kind.lost == 1 { "ring or surface patch of a geometry was" } else { "rings or surface patches of geometries were" };
            rep.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedRing, format!(
                "{}: {} {what} left out: too few points, unreadable coordinates, a patch with no exterior ring or of a kind not read, or an exterior ring past the first",
                ds.name, kind.lost
            )));
        }
        if let Some(system) = kind.vertical {
            let vertical = match system {
                Some(HeightSystem::Vertical(code)) => Some(CrsBlock::of_epsg(code).unwrap_or_else(CrsBlock::unknown)),
                Some(HeightSystem::Ellipsoidal(code)) => Crs::from_epsg(code).and_then(crate::raster::heights::said_by_code),
                None => Some(CrsBlock::unknown()),
            };
            ds.record_vertical(vertical);
        }
        let different_systems = kind.vertical == Some(None) && kind.had_known_vertical;
        if let Some(vertical) = kind.unreadable_vertical {
            let shown = crate::raster::wkt::clip(&vertical);
            let message = if different_systems {
                format!(
                    "{}: heights of {} features use different or mixed vertical systems, including {} with an unreadable system ('{shown}'); heights are read as they are",
                    ds.name, kind.height_features, kind.unreadable_vertical_count
                )
            } else {
                let what = if kind.unreadable_vertical_count == 1 { "feature" } else { "features" };
                format!(
                    "{}: {} {what} named a vertical system for heights ('{shown}') that can't be read; heights are read as they are",
                    ds.name, kind.unreadable_vertical_count
                )
            };
            rep.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedVerticalCrs, message));
        } else if different_systems {
            let what = if kind.height_features == 1 { "feature" } else { "features" };
            rep.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedVerticalCrs,
                format!(
                    "{}: heights of {} {what} use different or mixed vertical systems; heights are read as they are",
                    ds.name, kind.height_features
                ),
            ));
        }
        if zm > 0 {
            ds.zm_dropped = true;
            let what = if zm == 1 { "value was" } else { "values were" };
            rep.messages
                .push(crate::loss::Note::loss(crate::loss::LossCode::DroppedZm, format!("{}: {zm} Z or M {what} left out", ds.name)));
        }
        ds.zm_dropped |= kind.infinite_zm > 0;
        rep.messages.count_infinite_zm(kind.infinite_zm as u64);
        if let Some(n) = crate::source::null_text_note(&ds.fields, &null_text) {
            rep.messages.push(n.prefixed(&ds.name));
        }
        if parts > 0 {
            let what = if parts == 1 { "part" } else { "parts" };
            rep.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedGeometry,
                format!(
                    "{}: {parts} {what} of multi-geometries not read (a reference, too short, invalid coordinates, or of a kind not read)",
                    ds.name
                ),
            ));
        }
        if kind.approximated > 0 {
            let what = if kind.approximated == 1 { "feature" } else { "features" };
            rep.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::ApproximatedCurve,
                format!(
                    "{}: {} {what} had curve segments approximated by their control points ({})",
                    ds.name,
                    kind.approximated,
                    kind.approximated_names.said()
                ),
            ));
        }
        if kind.centred > 0 {
            let what = if kind.centred == 1 { "feature" } else { "features" };
            rep.messages.push(crate::loss::Note::loss(crate::loss::LossCode::ApproximatedCurve, format!(
                "{}: {} {what} had curve segments given by a centre point (ArcByCenterPoint or CircleByCenterPoint): the centre was read as a vertex, so the line doesn't follow the curve there",
                ds.name, kind.centred
            )));
        }
        if unread > 0 {
            let what = if unread == 1 { "property" } else { "properties" };
            rep.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!("{}: {unread} {what} not read: nested records, other GML values or further shapes ({unread_names})", ds.name),
            ));
        }
        if kind.repeated > 0 {
            let what = if kind.repeated == 1 { "value" } else { "values" };
            rep.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedValue,
                format!(
                    "{}: {} {what} of repeated properties not read, only the last is kept ({})",
                    ds.name,
                    kind.repeated,
                    kind.repeated_names.said()
                ),
            ));
        }
        if kind.capped > 0 {
            let what = if kind.capped == 1 { "value" } else { "values" };
            rep.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedOverLimit,
                format!(
                    "{}: {} {what} of properties past the first {MAX_COLUMNS} names not read ({})",
                    ds.name,
                    kind.capped,
                    kind.capped_names.said()
                ),
            ));
        }
        out.push((ds, rep));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A compound URN's second part, trimmed, whatever the case of its head; none for any other name.
    #[test]
    fn a_compound_urn_names_its_vertical_part() {
        assert_eq!(vertical("urn:ogc:def:crs,crs:EPSG::25832,crs:EPSG::5783"), Some("crs:EPSG::5783"));
        assert_eq!(vertical(" URN:OGC:DEF:CRS,crs:EPSG::25832, crs:EPSG::5783 "), Some("crs:EPSG::5783"));
        for name in [
            "EPSG:25832",
            "urn:ogc:def:crs:EPSG::25832",
            "urn:ogc:def:crs,crs:EPSG::4979",
            "urn:ogc:def:crs,crs:EPSG::25832,",
            "urn:ogc:def:crs,crs:EPSG::25832, ,x",
            "",
        ] {
            assert_eq!(vertical(name), None, "{name}");
        }
    }
    use crate::FieldType;

    const WFS: &str = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:roads gml:id="r.1"><gml:boundedBy><gml:Envelope srsName="urn:ogc:def:crs:EPSG::4326"><gml:lowerCorner>48 10</gml:lowerCorner><gml:upperCorner>49 11</gml:upperCorner></gml:Envelope></gml:boundedBy><app:name>Main</app:name><app:lanes>2</app:lanes>
  <app:geom><gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList>48 10 49 11</gml:posList></gml:LineString></app:geom></app:roads></wfs:member>
<wfs:member><app:roads gml:id="r.2"><app:name>Side</app:name><app:lanes>1</app:lanes>
  <app:geom><gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList srsDimension="3">48 10 5 49 12 6</gml:posList></gml:LineString></app:geom></app:roads></wfs:member>
<wfs:member><app:parks gml:id="p.1"><app:name>Park</app:name>
  <app:geom><gml:Polygon srsName="urn:ogc:def:crs:EPSG::4326"><gml:exterior><gml:LinearRing><gml:posList>48 10 48 11 49 11 48 10</gml:posList></gml:LinearRing></gml:exterior>
  <gml:interior><gml:LinearRing><gml:posList>48.2 10.4 48.3 10.5 48.4 10.4 48.2 10.4</gml:posList></gml:LinearRing></gml:interior></gml:Polygon></app:geom></app:parks></wfs:member>
</wfs:FeatureCollection>"#;

    // As in BRK, the application member wraps the parcel, whose boundary precedes its label
    // point and whose history is a nested record. All coordinates and values are synthetic.
    const PARCELS: &str = r#"<app:DKK xmlns:app="urn:example:cadastre" xmlns:gml="http://www.opengis.net/gml/3.2">
<app:perceelMember><app:Perceel gml:id="parcel-1">
  <app:identificatie>101</app:identificatie>
  <app:historie><app:status><app:code>A</app:code></app:status></app:historie>
  <app:begrenzingPerceel><gml:Polygon><gml:exterior><gml:LinearRing>
    <gml:posList>1 1 3 1 3 3 1 3 1 1</gml:posList>
  </gml:LinearRing></gml:exterior></gml:Polygon></app:begrenzingPerceel>
  <app:plaatscoordinaten><gml:Point><gml:pos>2 2</gml:pos></gml:Point></app:plaatscoordinaten>
</app:Perceel></app:perceelMember>
</app:DKK>"#;

    #[test]
    fn application_members_keep_the_parcel_boundary() {
        let layers = read("parcels.gml", PARCELS.as_bytes()).unwrap();
        assert_eq!(layers.len(), 1);
        let (parcels, report) = &layers[0];
        assert_eq!(parcels.name, "parcels");
        assert_eq!(parcels.features.len(), 1);
        assert_eq!(parcels.features[0].attrs, [Value::Text("parcel-1".into()), Value::Int(101)]);
        assert!(matches!(&parcels.features[0].geometry, Some(Geometry::Polygon(_))));
        assert_eq!(report.messages.len(), 1);
        let note = &report.messages[0];
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedValue));
        assert!(note.contains("2 properties not read") && note.contains("(historie, plaatscoordinaten)"));
    }

    #[test]
    fn standard_members_take_precedence_over_application_members() {
        let mixed =
            PARCELS.replace("</app:DKK>", "<gml:featureMember><app:Other><app:name>A</app:name></app:Other></gml:featureMember></app:DKK>");
        let layers = read("mixed.gml", mixed.as_bytes()).unwrap();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].0.features.len(), 1);
        assert_eq!(layers[0].0.fields[0].name, "name");
        let notes = &layers[0].1.messages;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedValue));
        assert_eq!(notes[0].as_str(), "mixed.gml: 1 feature in application members not read beside standard members");

        let around = |root: &str, shape: &str| {
            let inner = "<gml:featureMember><a:F><a:n>1</a:n></a:F></gml:featureMember>";
            let other = "<a:T><a:s><gml:Point/></a:s></a:T>";
            let set = format!("<a:setMember><a:Set>{shape}{inner}</a:Set>{other}</a:setMember>");
            format!(r#"<a:{root} xmlns:a="urn:a" xmlns:gml="http://www.opengis.net/gml/3.2">{set}</a:{root}>"#)
        };
        let shape = "<a:s><gml:Point/></a:s>";
        for (xml, count) in [
            (mixed.replace("app:perceelMember", "app:featureMember"), 0),
            (around("members", shape), 0),
            (around("Set", ""), 1),
            (around("Set", shape), 2),
        ] {
            let layers = read("read.gml", xml.as_bytes()).unwrap();
            let said: Vec<_> = layers.iter().flat_map(|(_, r)| &r.messages).filter(|m| m.contains("beside")).collect();
            assert_eq!(said.len(), usize::from(count > 0), "{xml}");
            assert!(said.iter().all(|m| m.contains(&format!(": {count} feature"))), "{said:?}");
        }
    }

    #[test]
    fn application_members_do_not_turn_a_feature_with_a_shape_into_a_collection() {
        let feature = PARCELS.replace("</app:DKK>", "<app:shape><gml:Point><gml:pos>2 2</gml:pos></gml:Point></app:shape></app:DKK>");
        assert!(read("feature.gml", feature.as_bytes()).is_err());
    }

    #[test]
    fn application_members_report_omitted_root_children_once() {
        let clean = r#"<app:Set xmlns:app="urn:example:cadastre" xmlns:gml="http://www.opengis.net/gml/3.2">
<gml:boundedBy><gml:Envelope/></gml:boundedBy>
<app:parcelMembers><app:Parcel><app:name>A</app:name><app:shape><gml:Point><gml:pos>1 2</gml:pos></gml:Point></app:shape></app:Parcel></app:parcelMembers>
</app:Set>"#;
        let layers = read("clean.gml", clean.as_bytes()).unwrap();
        assert_eq!(layers[0].0.features.len(), 1);
        assert!(layers[0].1.messages.is_empty());

        let mixed = clean.replace(
            "</app:Set>",
            "<app:metadata/><app:metadata/><gml:definitionMember><gml:Definition/></gml:definitionMember></app:Set>",
        );
        let layers = read("mixed.gml", mixed.as_bytes()).unwrap();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].0.features.len(), 1);
        let notes = &layers[0].1.messages;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedValue));
        assert!(notes[0].contains("3 items not read") && notes[0].contains("(metadata, definitionMember)"));
    }

    #[test]
    fn application_members_require_a_feature_with_a_gml_shape() {
        let cases = [
            (
                "definition",
                "<a:definitionMember><gml:Definition><gml:name>D</gml:name></gml:Definition></a:definitionMember>",
                "Definition",
            ),
            ("crs", "<a:crsMember><gml:ProjectedCRS><gml:name>C</gml:name></gml:ProjectedCRS></a:crsMember>", "ProjectedCRS"),
            (
                "coverage",
                "<a:coverageMember><gml:RectifiedGridCoverage><gml:rangeSet/></gml:RectifiedGridCoverage></a:coverageMember>",
                "RectifiedGridCoverage",
            ),
            (
                "time",
                "<a:timeMember><gml:TimeInstant><gml:timePosition>2020</gml:timePosition></gml:TimeInstant></a:timeMember>",
                "TimeInstant",
            ),
            ("topology", "<a:topologyMember><gml:Node/></a:topologyMember>", "Node"),
            ("empty WFS", "<a:responseMember><wfs:FeatureCollection numberReturned=\"0\"/></a:responseMember>", "FeatureCollection"),
            ("linked member", "<a:linkMember xlink:href=\"#ref\"/>", "linkMember"),
            ("text feature", "<a:teamMembers><a:Player>Ann</a:Player></a:teamMembers>", "Player"),
            (
                "nested collection",
                "<a:layerMembers><a:segMember><a:Seg><a:geom><gml:Point/></a:geom></a:Seg></a:segMember></a:layerMembers>",
                "segMember",
            ),
            (
                "CityGML lookalike",
                "<a:cityObjectMember><a:Building><a:name>B</a:name></a:Building></a:cityObjectMember>",
                "cityObjectMember",
            ),
            ("bounding box only", "<a:siteMember><a:Site><gml:boundedBy><gml:Envelope/></gml:boundedBy></a:Site></a:siteMember>", ""),
            ("unqualified shape", "<a:pointsMember><Point><pos>1 1</pos></Point></a:pointsMember>", ""),
        ];
        let point = "<a:siteMember><a:Site><a:shape><gml:Point><gml:pos>1 2</gml:pos></gml:Point></a:shape></a:Site></a:siteMember>";
        let wrap = |content: &str| {
            format!(
                r#"<a:Set xmlns:a="urn:test" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:wfs="http://www.opengis.net/wfs/2.0"
                       xmlns:xlink="http://www.w3.org/1999/xlink">{content}</a:Set>"#
            )
        };
        for (case, xml, omitted) in cases {
            assert!(read("case.gml", wrap(xml).as_bytes()).is_err(), "{case}");
            if !omitted.is_empty() {
                let layers = read("case.gml", wrap(&format!("{xml}{point}")).as_bytes()).unwrap();
                assert_eq!(layers.len(), 1, "{case}");
                let note = &layers[0].1.messages[0];
                assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedValue), "{case}");
                assert!(note.contains(&format!("({omitted})")), "{case}: {note:?}");
            }
        }

        let mixed = wrap(&format!("loose root text{point}<a:teamMembers>loose member text<a:Player>Ann</a:Player></a:teamMembers>"));
        let layers = read("case.gml", mixed.as_bytes()).unwrap();
        assert_eq!(layers.len(), 1);
        let notes = &layers[0].1.messages;
        assert_eq!(notes.len(), 1);
        assert_eq!(notes[0].loss, Some(crate::loss::LossCode::DroppedValue));
        assert!(notes[0].contains("3 items") && notes[0].contains("(root text, teamMembers text, Player)"));

        let named = r#"<a:siteMembers><a:siteMember><a:name>A</a:name></a:siteMember>
            <a:siteMember><a:shape><gml:Point><gml:pos>1 2</gml:pos></gml:Point></a:shape></a:siteMember></a:siteMembers>"#;
        let layers = read("case.gml", wrap(named).as_bytes()).unwrap();
        assert_eq!(layers[0].0.features.len(), 2, "a feature type named like a member, with and without a shape");
        assert!(layers[0].1.messages.is_empty(), "{:?}", layers[0].1.messages);

        let stray = wrap(&point.replace("</a:Site>", "stray</a:Site>"));
        let layers = read("case.gml", stray.as_bytes()).unwrap();
        assert_eq!(layers[0].1.messages[0].as_str(), "case.gml: 1 item not read when reading application members (Site text)");
    }

    #[test]
    fn reads_wfs_gml3() {
        let layers = read("w.gml", WFS.as_bytes()).unwrap();
        let names: Vec<&str> = layers.iter().map(|(d, _)| d.name.as_str()).collect();
        assert_eq!(names, ["w roads", "w parks"]);
        let roads = &layers[0].0;
        assert_eq!(roads.geometry_type, GeometryType::Polyline);
        assert_eq!(roads.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["gml_id", "name", "lanes"]);
        assert_eq!(roads.fields[2].ty, FieldType::Integer);
        // URN axis order: latitude first, swapped to longitude first.
        assert_eq!(roads.features[0].geometry, Some(Geometry::Line(vec![vec![Coord::new(10.0, 48.0), Coord::new(11.0, 49.0)]])));
        assert_eq!(
            roads.features[1].geometry,
            Some(Geometry::Line(vec![vec![Coord::new(10.0, 48.0), Coord::new(12.0, 49.0)]])),
            "3D posList"
        );
        assert!(matches!(&layers[1].0.features[0].geometry, Some(Geometry::Polygon(p)) if p[0].len() == 2));
        assert_eq!(layers[0].1.skipped, 0, "a feature's boundedBy is no failed geometry");
        assert!(layers.iter().all(|(_, r)| !r.messages.iter().any(|m| m.contains("nested"))), "{layers:?}");
    }

    /// Property text read as the file has it (#2059): spaces kept, `<Null>` null and counted.
    #[test]
    fn property_text_keeps_its_spaces_and_counts_null_markers() {
        let gml = r#"<ogr:FeatureCollection xmlns:ogr="http://ogr.maptools.org/" xmlns:gml="http://www.opengis.net/gml">
<gml:featureMember><ogr:sites><ogr:code> R-1</ogr:code></ogr:sites></gml:featureMember>
<gml:featureMember><ogr:sites><ogr:code>&lt;Null&gt;</ogr:code></ogr:sites></gml:featureMember>
<gml:featureMember><ogr:sites><ogr:code>
      Laid out
    </ogr:code></ogr:sites></gml:featureMember>
</ogr:FeatureCollection>"#;
        let layers = read("s.gml", gml.as_bytes()).unwrap();
        let (ds, report) = &layers[0];
        let code = ds.field_index("code").unwrap();
        assert_eq!(ds.value(0, code), &Value::Text(" R-1".into()));
        assert_eq!(ds.value(1, code), &Value::Null);
        assert_eq!(ds.value(2, code), &Value::Text("Laid out".into()), "an indented value loses its layout");
        assert!(
            report.messages.iter().any(|m| m.as_str() == "s: 1 value written as Null was read as empty, in 'code'"
                && m.loss == Some(crate::loss::LossCode::AssumedNullMarker)),
            "{:?}",
            report.messages
        );
        let clean = gml.replace("&lt;Null&gt;", "B-2");
        let layers = read("s.gml", clean.as_bytes()).unwrap();
        assert!(layers[0].1.messages.iter().all(|m| !m.contains("written as Null")), "no marker, no notice: {:?}", layers[0].1.messages);
    }

    /// A place a file's system can't give in longitude/latitude is kept as the file holds it, and
    /// said: its feature doesn't draw, and a step in longitude/latitude leaves it out (#2032
    /// C2f-4b). The data is unchanged but doesn't draw, so it is reported as `dropped.geometry`.
    #[test]
    fn a_place_with_no_longitude_latitude_is_kept_as_the_file_holds_it() {
        let gml = r#"<ogr:FeatureCollection xmlns:ogr="http://ogr.maptools.org/" xmlns:gml="http://www.opengis.net/gml">
<gml:featureMember><ogr:roads fid="roads.0"><ogr:geometryProperty><gml:LineString srsName="EPSG:32633"><gml:coordinates>500000,4649776 1e15,4649776</gml:coordinates></gml:LineString></ogr:geometryProperty></ogr:roads></gml:featureMember>
</ogr:FeatureCollection>"#;
        let layers = read("r.gml", gml.as_bytes()).unwrap();
        let (ds, _) = &layers[0];
        assert_eq!(ds.coord_crs(), Crs::Epsg(32633));
        let Some(Geometry::Line(parts)) = &ds.features[0].geometry else { panic!("a line") };
        assert_eq!(parts[0][0], Coord::new(500000.0, 4649776.0), "the file's numbers");
        assert_eq!(parts[0][1], Coord::new(1e15, 4649776.0), "the file's numbers");
        assert!(serde_json::to_string(ds).is_ok(), "saves");
        // None of its features has a place: the system doesn't seem to be theirs, which Define
        // Projection can set.
        let said = &layers[0].1.messages;
        let all = ": none of the features has a place in longitude/latitude from";
        assert!(
            said.iter().any(|m| m.contains(all)
                && m.contains("Define Projection can set the right one")
                && m.loss == Some(crate::loss::LossCode::DroppedGeometry)),
            "{said:?}"
        );
        assert_eq!(ds.in_lonlat_leaving_out().unwrap().1, 1);
        // Beside one with a place, it is counted alone.
        let two = gml.replace("</ogr:FeatureCollection>", r#"<gml:featureMember><ogr:roads fid="roads.1"><ogr:geometryProperty><gml:LineString srsName="EPSG:32633"><gml:coordinates>500000,4649776 500100,4649776</gml:coordinates></gml:LineString></ogr:geometryProperty></ogr:roads></gml:featureMember>
</ogr:FeatureCollection>"#);
        let said = read("r.gml", two.as_bytes()).unwrap()[0].1.messages.clone();
        let one = ": one of the features has a place in";
        assert!(
            said.iter().any(|m| m.contains(one)
                && m.contains("it is kept as the file holds it, but doesn't draw")
                && m.loss == Some(crate::loss::LossCode::DroppedGeometry)),
            "{said:?}"
        );
        assert!(said.iter().all(|m| !m.contains("Define Projection")), "{said:?}");
        // Every place converts: no such notice.
        let clean = gml.replace("1e15,", "500100,");
        let said = read("r.gml", clean.as_bytes()).unwrap()[0].1.messages.clone();
        assert!(said.iter().all(|m| m.loss != Some(crate::loss::LossCode::DroppedGeometry)), "{said:?}");
    }

    /// A place a file's system converts to beyond longitude/latitude (Web Mercator a billion
    /// metres east) is kept and said with a count; one in its place says nothing (#2032 C2f-4b).
    #[test]
    fn a_place_beyond_longitude_latitude_is_said() {
        let gml = |x: &str| {
            format!(
                r#"<ogr:FeatureCollection xmlns:ogr="http://ogr.maptools.org/" xmlns:gml="http://www.opengis.net/gml">
<gml:featureMember><ogr:pts fid="pts.0"><ogr:geometryProperty><gml:Point srsName="EPSG:3857"><gml:coordinates>{x},6000000</gml:coordinates></gml:Point></ogr:geometryProperty></ogr:pts></gml:featureMember>
</ogr:FeatureCollection>"#
            )
        };
        let said = |x: &str| {
            read("p.gml", gml(x).as_bytes()).unwrap()[0].1.messages.texts().any(|m| m.contains("come out beyond longitude/latitude"))
        };
        assert!(said("1e9"));
        assert!(!said("1000000"));
    }

    #[test]
    fn reads_gml2_and_projected() {
        // OGR-style GML 2: gml:coordinates, EPSG:32633 (easting/northing), a MultiPolygon.
        let ogr = r#"<ogr:FeatureCollection xmlns:ogr="http://ogr.maptools.org/" xmlns:gml="http://www.opengis.net/gml">
<gml:featureMember><ogr:sites fid="sites.0"><ogr:geometryProperty><gml:Point srsName="EPSG:32633"><gml:coordinates>500000,4649776</gml:coordinates></gml:Point></ogr:geometryProperty><ogr:id>1</ogr:id></ogr:sites></gml:featureMember>
<gml:featureMember><ogr:sites fid="sites.1"><ogr:geometryProperty><gml:MultiPolygon srsName="EPSG:32633"><gml:polygonMember><gml:Polygon><gml:outerBoundaryIs><gml:LinearRing><gml:coordinates>500000,4649776 500100,4649776 500100,4649876 500000,4649776</gml:coordinates></gml:LinearRing></gml:outerBoundaryIs></gml:Polygon></gml:polygonMember></gml:MultiPolygon></ogr:geometryProperty><ogr:id>2</ogr:id></ogr:sites></gml:featureMember>
<gml:featureMember><ogr:sites fid="sites.2"><ogr:geometryProperty><gml:Point><gml:coordinates>x,y</gml:coordinates></gml:Point></ogr:geometryProperty><ogr:id>3</ogr:id></ogr:sites></gml:featureMember>
</ogr:FeatureCollection>"#;
        let layers = read("s.gml", ogr.as_bytes()).unwrap();
        assert_eq!(layers.len(), 1);
        let (ds, rep) = &layers[0];
        assert_eq!(ds.name, "s");
        // Held in its own system; placed in longitude/latitude.
        let ds = ds.in_lonlat().unwrap().into_owned();
        let Some(Geometry::Point(c)) = &ds.features[0].geometry else { panic!() };
        assert!((c.x - 15.0).abs() < 1e-6 && (c.y - 42.0).abs() < 0.01, "{c:?}");
        assert_eq!(rep.skipped, 1);
        assert!(!rep.messages.iter().any(|m| m.contains("can't be given")), "every place converts: {:?}", rep.messages);
        assert_eq!(srs("EPSG:4326").map(|s| s.1), Some(false));
        assert_eq!(srs("http://www.opengis.net/def/crs/EPSG/0/4326").map(|s| s.1), Some(true));
        assert_eq!(srs("urn:ogc:def:crs:EPSG::32633").map(|s| s.1), Some(false), "projected: easting first");
    }

    #[test]
    fn three_d_positions_and_nested_members() {
        // A 3D `pos` without srsDimension, and a property named `member` inside the feature: one
        // feature, its point read.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:wells gml:id="w.1"><app:member><app:person>Ann</app:person></app:member>
  <app:geom><gml:Point srsName="urn:ogc:def:crs,crs:EPSG::4326,crs:EPSG::5773"><gml:pos>48 10 312</gml:pos></gml:Point></app:geom></app:wells></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("n.gml", gml.as_bytes()).unwrap();
        assert_eq!(layers.len(), 1, "{:?}", layers.iter().map(|l| &l.0.name).collect::<Vec<_>>());
        let (ds, rep) = &layers[0];
        assert_eq!((ds.features.len(), rep.skipped), (1, 0));
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(10.0, 48.0))));
        assert_eq!(ds.features.zm(0).as_deref().and_then(crate::Zm::z), Some([312.0].as_slice()));
        assert!(!ds.zm_dropped);
        assert_eq!(ds.crs_block, crate::crs_block::CrsBlock::of_epsg(5773));
        assert!(
            rep.messages
                .iter()
                .any(|m| m.as_str() == "n: 1 property not read: nested records, other GML values or further shapes (member)"
                    && m.loss == Some(crate::loss::LossCode::DroppedValue)),
            "{:?}",
            rep.messages
        );

        // A one-point 3D part is left out, and its height with it: the 2D line kept drops no Z,
        // and the part left out is said.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:roads gml:id="r.1"><app:geom><gml:MultiCurve srsName="EPSG:4326"><gml:curveMember><gml:LineString><gml:pos>10 48 312</gml:pos></gml:LineString></gml:curveMember>
  <gml:curveMember><gml:LineString><gml:posList srsDimension="2">10 48 11 49</gml:posList></gml:LineString></gml:curveMember></gml:MultiCurve></app:geom></app:roads></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("r.gml", gml.as_bytes()).unwrap();
        assert!(!layers[0].0.zm_dropped, "{:?}", layers[0].1.messages);
        // The part left out is said.
        assert!(
            layers[0].1.messages.iter().any(|m| m.as_str()
                == "r: 1 part of multi-geometries not read (a reference, too short, invalid coordinates, or of a kind not read)"),
            "{:?}",
            layers[0].1.messages
        );
        assert_eq!(layers[0].0.features[0].geometry, Some(Geometry::Line(vec![vec![Coord::new(10.0, 48.0), Coord::new(11.0, 49.0)]])));

        // A two-point 3D interior ring is left out: the 2D polygon kept drops no Z, and the ring
        // left out is said.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:parcels gml:id="p.1"><app:geom><gml:Polygon srsName="EPSG:4326">
  <gml:exterior><gml:LinearRing><gml:posList srsDimension="2">10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior>
  <gml:interior><gml:LinearRing><gml:posList srsDimension="3">10.4 48.2 5 10.5 48.3 5</gml:posList></gml:LinearRing></gml:interior>
</gml:Polygon></app:geom></app:parcels></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("p.gml", gml.as_bytes()).unwrap();
        assert!(!layers[0].0.zm_dropped, "{:?}", layers[0].1.messages);
        assert!(
            layers[0].1.messages.iter().any(|m| m.contains(": 1 ring or surface patch of a geometry was left out")),
            "{:?}",
            layers[0].1.messages
        );
        assert!(matches!(&layers[0].0.features[0].geometry, Some(Geometry::Polygon(p)) if p.len() == 1 && p[0].len() == 1));
    }

    /// Rings with too few points are left out and counted, once a kind, and a multi-geometry's
    /// member left out only as a part; a clean file says nothing of them.
    #[test]
    fn rings_and_parts_left_out_are_counted() {
        let layers = read("w.gml", WFS.as_bytes()).unwrap();
        assert!(layers.iter().all(|(_, r)| !r.messages.iter().any(|m| m.contains("or surface patch"))), "{:?}", layers[0].1.messages);
        // A second exterior ring is a ring left out; a multi-surface's polygon whose only ring is
        // two points is a part left out, said once, by the parts notice.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:parcels gml:id="p.1"><app:geom><gml:Polygon srsName="EPSG:4326">
  <gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior>
  <gml:exterior><gml:LinearRing><gml:posList>20 48 21 48 21 49 20 48</gml:posList></gml:LinearRing></gml:exterior>
</gml:Polygon></app:geom></app:parcels></wfs:member>
<wfs:member><app:parcels gml:id="p.2"><app:geom><gml:MultiSurface srsName="EPSG:4326">
  <gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember>
  <gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember>
</gml:MultiSurface></app:geom></app:parcels></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("p.gml", gml.as_bytes()).unwrap();
        let (ds, rep) = &layers[0];
        assert_eq!((ds.features.len(), rep.skipped), (2, 0));
        let said: Vec<&crate::loss::Note> = rep.messages.iter().filter(|m| m.contains("or surface patch")).collect();
        assert_eq!(said.len(), 1, "{:?}", rep.messages);
        assert!(said[0].contains(": 1 ring or surface patch of a geometry was left out"), "{said:?}");
        assert!(rep.messages.iter().any(|m| m.contains(": 1 part of multi-geometries")), "{:?}", rep.messages);

        // With two feature types, the notice goes with the one that lost a part, not the first.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:roads gml:id="r.1"><app:geom><gml:LineString srsName="EPSG:4326"><gml:posList>10 48 11 49</gml:posList></gml:LineString></app:geom></app:roads></wfs:member>
<wfs:member><app:parcels gml:id="p.1"><app:geom><gml:MultiSurface srsName="EPSG:4326">
  <gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember>
  <gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember>
</gml:MultiSurface></app:geom></app:parcels></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("two.gml", gml.as_bytes()).unwrap();
        let said = |i: usize| layers[i].1.messages.iter().any(|m| m.contains("multi-geometries"));
        assert_eq!(layers.len(), 2);
        assert!(!said(0) && said(1), "{:?}", layers.iter().map(|l| &l.1.messages).collect::<Vec<_>>());
        assert!(layers[1].1.messages.iter().any(|m| m.starts_with(&format!("{}: 1 part", layers[1].0.name))), "{:?}", layers[1].1.messages);

        // A multi-surface's polygon with only an interior ring is left out and counted once, as a
        // part, not again as a ring.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:parcels gml:id="p.1"><app:geom><gml:MultiSurface srsName="EPSG:4326">
  <gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember>
  <gml:surfaceMember><gml:Polygon><gml:interior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:interior></gml:Polygon></gml:surfaceMember>
</gml:MultiSurface></app:geom></app:parcels></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("hole.gml", gml.as_bytes()).unwrap();
        let messages = &layers[0].1.messages;
        assert!(!messages.iter().any(|m| m.contains("or surface patch")), "{messages:?}");
        assert!(messages.iter().any(|m| m.contains(": 1 part of multi-geometries")), "{messages:?}");
    }

    /// A multi-geometry member that is only a reference gives nothing, and is said; a whole one
    /// says nothing.
    #[test]
    fn referenced_members_are_said() {
        let gml = r##"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:xlink="http://www.w3.org/1999/xlink" xmlns:app="http://example.com/app">
<wfs:member><app:r gml:id="r.1"><app:geom><gml:MultiCurve><gml:curveMember><gml:LineString><gml:posList>10 48 11 49</gml:posList></gml:LineString></gml:curveMember>
<gml:curveMember><gml:OrientableCurve><gml:baseCurve xlink:href="#c.9"/></gml:OrientableCurve></gml:curveMember></gml:MultiCurve></app:geom></app:r></wfs:member>
<wfs:member><app:r gml:id="r.2"><app:geom><gml:MultiCurve><gml:curveMembers><gml:LineString><gml:posList>20 48 21 49</gml:posList></gml:LineString>
<gml:OrientableCurve><gml:baseCurve><gml:LineString><gml:posList>22 48 23 49</gml:posList></gml:LineString></gml:baseCurve></gml:OrientableCurve></gml:curveMembers></gml:MultiCurve></app:geom></app:r></wfs:member>
</wfs:FeatureCollection>"##;
        let layers = read("m.gml", gml.as_bytes()).unwrap();
        let (ds, rep) = &layers[0];
        assert_eq!((ds.features.len(), rep.skipped), (2, 0));
        assert!(matches!(&ds.features[1].geometry, Some(Geometry::Line(l)) if l.len() == 2));
        let said: Vec<&crate::loss::Note> = rep.messages.iter().filter(|m| m.contains("multi-geometries")).collect();
        assert_eq!(
            said.iter().map(|n| n.as_str()).collect::<Vec<_>>(),
            ["m: 1 part of multi-geometries not read (a reference, too short, invalid coordinates, or of a kind not read)"]
        );
    }

    /// Properties that aren't attributes (a nested record, a time, a second shape) are said on
    /// their own feature type's layer, counted.
    #[test]
    fn unread_properties_are_said_on_their_layer() {
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:roads gml:id="r.1"><app:name>A</app:name><app:geom><gml:LineString><gml:posList>10 48 11 49</gml:posList></gml:LineString></app:geom></app:roads></wfs:member>
<wfs:member><app:parks gml:id="p.1"><app:owner><app:who>Ann</app:who></app:owner><app:built><gml:TimeInstant><gml:timePosition>2020</gml:timePosition></gml:TimeInstant></app:built>
  <app:geom><gml:Point><gml:pos>10 48</gml:pos></gml:Point></app:geom><app:entrance><gml:Point><gml:pos>10 49</gml:pos></gml:Point></app:entrance></app:parks></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("t.gml", gml.as_bytes()).unwrap();
        // The file's skipped count goes with the first layer: no shape was unreadable.
        assert_eq!(layers[0].1.skipped, 0, "{:?}", layers[0].1.messages);
        assert!(!layers[0].1.messages.iter().any(|m| m.contains("not read")), "{:?}", layers[0].1.messages);
        let (ds, rep) = &layers[1];
        assert_eq!(ds.features.len(), 1);
        // The first shape is the one kept; the second is said as not read.
        assert_eq!(ds.features[0].geometry, Some(Geometry::Point(Coord::new(10.0, 48.0))));
        assert!(
            rep.messages.iter().any(|m| m.as_str()
                == "t parks: 3 properties not read: nested records, other GML values or further shapes (owner, built, entrance)"),
            "{:?}",
            rep.messages
        );

        // A GML value that isn't a shape (a definition) on a feature without one is a property not
        // read, not an unreadable shape; past three names the list says it goes on.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:notes gml:id="n.1"><app:a><app:x>1</app:x></app:a><app:b><app:x>2</app:x></app:b><app:c><app:x>3</app:x></app:c>
  <app:d><gml:Definition gml:id="d.1"><gml:identifier codeSpace="x">d</gml:identifier></gml:Definition></app:d></app:notes></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("d.gml", gml.as_bytes()).unwrap();
        let (ds, rep) = &layers[0];
        assert_eq!((ds.features.len(), rep.skipped), (1, 0), "{:?}", rep.messages);
        assert!(
            rep.messages
                .iter()
                .any(|m| m.as_str() == "d: 4 properties not read: nested records, other GML values or further shapes (a, b, c, …)"),
            "{:?}",
            rep.messages
        );
    }

    #[test]
    fn unread_geometry_kinds_are_counted() {
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:roads gml:id="r.1"><app:name>A</app:name><app:geom><gml:CompositeCurve><gml:curveMember/></gml:CompositeCurve></app:geom></app:roads></wfs:member>
<wfs:member><app:roads gml:id="r.2"><app:name>B</app:name><app:geom><gml:LineString><gml:posList>10 48 11 49</gml:posList></gml:LineString></app:geom></app:roads></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("c.gml", gml.as_bytes()).unwrap();
        let (ds, rep) = &layers[0];
        assert_eq!((ds.features.len(), rep.skipped), (2, 1));
        assert!(ds.features[0].geometry.is_none());
        // A surface patch as the only shape is an unreadable shape too, not a property not read.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:plots gml:id="t.1"><app:geom><gml:Triangle><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 10 49 10 48</gml:posList></gml:LinearRing></gml:exterior></gml:Triangle></app:geom></app:plots></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("t.gml", gml.as_bytes()).unwrap();
        let (ds, rep) = &layers[0];
        assert_eq!((ds.features.len(), rep.skipped), (1, 1), "{:?}", rep.messages);
        assert!(!rep.messages.iter().any(|m| m.contains("not read:")), "{:?}", rep.messages);
        // Two such shapes and metadata: one unreadable shape, the second shape and the metadata said.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:plots gml:id="t.1"><app:a><gml:Triangle/></app:a><app:b><gml:Solid/></app:b><app:m><gml:GenericMetaData>x</gml:GenericMetaData></app:m></app:plots></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("u.gml", gml.as_bytes()).unwrap();
        let (_, rep) = &layers[0];
        assert_eq!(rep.skipped, 1, "{:?}", rep.messages);
        assert!(rep.messages.iter().any(|m| m.ends_with("further shapes (b, m)")), "{:?}", rep.messages);
        // A shape that can't be read, with another that can: the feature has its shape, and the
        // one left out is said.
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
<wfs:member><app:sites gml:id="s.1"><app:a><gml:LineString><gml:posList>x y</gml:posList></gml:LineString></app:a><app:b><gml:Point><gml:pos>10 48</gml:pos></gml:Point></app:b></app:sites></wfs:member>
</wfs:FeatureCollection>"#;
        let layers = read("s.gml", gml.as_bytes()).unwrap();
        let (ds, rep) = &layers[0];
        assert_eq!((rep.skipped, ds.features[0].geometry.clone()), (0, Some(Geometry::Point(Coord::new(10.0, 48.0)))));
        assert!(
            rep.messages.iter().any(|m| m.ends_with("not read: nested records, other GML values or further shapes (a)")),
            "{:?}",
            rep.messages
        );
    }

    fn doc(members: &str) -> String {
        format!(
            r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">{members}</wfs:FeatureCollection>"#
        )
    }

    fn said(layer: &(Dataset, ReadReport), what: &str) -> bool {
        layer.1.messages.iter().any(|m| m.contains(what))
    }

    /// #1620: a member holding one part read and one not says the second; a whole one says nothing.
    #[test]
    fn a_member_partly_read_says_its_lost_part() {
        let patch = |pos: &str| {
            format!(
                "<gml:PolygonPatch><gml:exterior><gml:LinearRing><gml:posList>{pos}</gml:posList></gml:LinearRing></gml:exterior></gml:PolygonPatch>"
            )
        };
        let member = |second: &str| {
            doc(&format!(
                "<wfs:member><app:p><app:g><gml:MultiSurface><gml:surfaceMember><gml:Surface><gml:patches>{}{}</gml:patches></gml:Surface></gml:surfaceMember></gml:MultiSurface></app:g></app:p></wfs:member>",
                patch("10 48 11 48 11 49 10 48"),
                patch(second)
            ))
        };
        let lossy = read("m.gml", member("x y z").as_bytes()).unwrap();
        assert!(
            said(&lossy[0], "m: 1 part of multi-geometries not read (a reference, too short, invalid coordinates"),
            "{:?}",
            lossy[0].1.messages
        );
        assert!(lossy[0].0.features[0].geometry.is_some());
        let clean = read("m.gml", member("10 48 12 48 12 49 10 48").as_bytes()).unwrap();
        assert!(!said(&clean[0], "multi-geometries"), "{:?}", clean[0].1.messages);
        assert!(matches!(&clean[0].0.features[0].geometry, Some(Geometry::Polygon(p)) if p.len() == 2));
        // A triangle beside a patch read, and a reference nested in a composite beside a polygon
        // read: each is a part not read.
        let tri = "<gml:Triangle><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior></gml:Triangle>";
        let gml = doc(&format!(
            "<wfs:member><app:p><app:g><gml:MultiSurface><gml:surfaceMember><gml:Surface><gml:patches>{}{tri}</gml:patches></gml:Surface></gml:surfaceMember></gml:MultiSurface></app:g></app:p></wfs:member>",
            patch("10 48 11 48 11 49 10 48")
        ));
        let layers = read("m.gml", gml.as_bytes()).unwrap();
        assert!(said(&layers[0], "m: 1 part of multi-geometries not read"), "{:?}", layers[0].1.messages);
        let gml = doc(
            "<wfs:member><app:p><app:g><gml:MultiSurface><gml:surfaceMember><gml:CompositeSurface><gml:surfaceMember><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon></gml:surfaceMember><gml:surfaceMember xlink:href=\"#s\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"/></gml:CompositeSurface></gml:surfaceMember></gml:MultiSurface></app:g></app:p></wfs:member>",
        );
        let layers = read("m.gml", gml.as_bytes()).unwrap();
        assert!(layers[0].0.features[0].geometry.is_some());
        assert!(said(&layers[0], "m: 1 part of multi-geometries not read"), "{:?}", layers[0].1.messages);
    }

    /// A plain surface's triangle or rectangle beside a patch read is said as left out; two
    /// patches read say nothing.
    #[test]
    fn a_surface_says_its_unread_patches() {
        let ring = "<gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior>";
        let surface = |second: &str| {
            doc(&format!(
                "<wfs:member><app:p><app:g><gml:Surface><gml:patches><gml:PolygonPatch>{ring}</gml:PolygonPatch><gml:{second}>{ring}</gml:{second}></gml:patches></gml:Surface></app:g></app:p></wfs:member>"
            ))
        };
        for kind in ["Triangle", "Rectangle"] {
            let layers = read("s.gml", surface(kind).as_bytes()).unwrap();
            assert!(layers[0].0.features[0].geometry.is_some());
            assert!(said(&layers[0], "s: 1 ring or surface patch of a geometry was left out"), "{kind}: {:?}", layers[0].1.messages);
            assert!(said(&layers[0], "or of a kind not read"), "{:?}", layers[0].1.messages);
        }
        let layers = read("s.gml", surface("Cylinder").as_bytes()).unwrap();
        assert!(said(&layers[0], "s: 1 ring or surface patch of a geometry was left out"), "{:?}", layers[0].1.messages);
        let clean = read("s.gml", surface("PolygonPatch").as_bytes()).unwrap();
        assert!(!said(&clean[0], "surface patch"), "{:?}", clean[0].1.messages);
    }

    /// Unread shapes nested beside a part read are said: an arc in a composite curve, a surface
    /// that is only a reference; a curve's own arc segment is not a part lost (the curve keeps its
    /// control points, a separate approximation).
    #[test]
    fn nested_unread_shapes_are_said() {
        let line = "<gml:LineString><gml:posList>10 48 11 48</gml:posList></gml:LineString>";
        let arc = "<gml:Arc><gml:posList>10 48 10.5 48.5 11 48</gml:posList></gml:Arc>";
        let multi = |inner: &str| doc(&format!("<wfs:member><app:p><app:g>{inner}</app:g></app:p></wfs:member>"));
        let gml = multi(&format!(
            "<gml:MultiCurve><gml:curveMember><gml:CompositeCurve><gml:curveMember>{arc}</gml:curveMember><gml:curveMember>{line}</gml:curveMember></gml:CompositeCurve></gml:curveMember></gml:MultiCurve>"
        ));
        let layers = read("n.gml", gml.as_bytes()).unwrap();
        assert!(layers[0].0.features[0].geometry.is_some());
        assert!(said(&layers[0], "n: 1 part of multi-geometries not read"), "{:?}", layers[0].1.messages);
        let poly = "<gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior></gml:Polygon>";
        let gml = multi(&format!(
            "<gml:MultiSurface><gml:surfaceMember><gml:CompositeSurface><gml:surfaceMember>{poly}</gml:surfaceMember><gml:surfaceMembers><gml:Surface xlink:href=\"#s\" xmlns:xlink=\"http://www.w3.org/1999/xlink\"/></gml:surfaceMembers></gml:CompositeSurface></gml:surfaceMember></gml:MultiSurface>"
        ));
        let layers = read("n.gml", gml.as_bytes()).unwrap();
        assert!(said(&layers[0], "n: 1 part of multi-geometries not read"), "{:?}", layers[0].1.messages);
        let gml = multi(&format!(
            "<gml:MultiCurve><gml:curveMember><gml:Curve><gml:segments>{arc}</gml:segments></gml:Curve></gml:curveMember><gml:curveMember>{line}</gml:curveMember></gml:MultiCurve>"
        ));
        let layers = read("n.gml", gml.as_bytes()).unwrap();
        assert!(!said(&layers[0], "multi-geometries"), "{:?}", layers[0].1.messages);
    }

    /// #1700: a curve segment that isn't a line string segment is read as its control points, and
    /// said per feature type; a curve of line string segments says nothing.
    #[test]
    fn approximated_curve_segments_are_said_on_their_own_feature_type() {
        let arc = "<gml:Arc><gml:posList>10 48 10.5 48.5 11 48</gml:posList></gml:Arc>";
        let seg = "<gml:LineStringSegment><gml:posList>10 48 11 49</gml:posList></gml:LineStringSegment>";
        let curve = |s: &str| format!("<gml:Curve><gml:segments>{s}</gml:segments></gml:Curve>");
        let member = |kind: &str, g: &str| format!("<wfs:member><app:{kind}><app:g>{g}</app:g></app:{kind}></wfs:member>");
        let gml = doc(&format!(
            "{}{}{}{}",
            member("roads", &curve(&format!("{seg}{arc}"))),
            member("roads", &curve(&format!("{arc}<gml:Circle><gml:posList>1 1 2 2 3 1</gml:posList></gml:Circle>"))),
            member("roads", &curve(seg)),
            member("rails", &curve(seg)),
        ));
        let layers = read("a.gml", gml.as_bytes()).unwrap();
        assert!(layers[0].0.features.iter().all(|f| f.geometry.is_some()));
        assert!(
            said(&layers[0], "a roads: 2 features had curve segments approximated by their control points (Arc, Circle)"),
            "{:?}",
            layers[0].1.messages
        );
        assert!(!said(&layers[1], "approximated"), "{:?}", layers[1].1.messages);
        assert!(!said(&layers[0], "centre point") && !said(&layers[1], "centre point"), "{:?}", layers[0].1.messages);
        // A segment given by a centre point gets that centre as a vertex, which is said for what it is.
        let centred =
            "<gml:ArcByCenterPoint numArc=\"1\"><gml:pos>10.5 48.5</gml:pos><gml:radius uom=\"m\">5</gml:radius></gml:ArcByCenterPoint>";
        let gml = doc(&format!("{}{}", member("c", &curve(&format!("{seg}{centred}"))), member("c", &curve(seg))));
        let layers = read("a.gml", gml.as_bytes()).unwrap();
        assert!(layers[0].0.features.iter().all(|f| f.geometry.is_some()));
        assert!(said(&layers[0], "a: 1 feature had curve segments given by a centre point"), "{:?}", layers[0].1.messages);
        assert!(said(&layers[0], "the centre was read as a vertex"), "{:?}", layers[0].1.messages);
        assert!(!said(&layers[0], "approximated"), "{:?}", layers[0].1.messages);
        // A circle by centre point with one position makes no line: the feature isn't read, and the
        // approximation isn't said a second time.
        let gml = doc(&member(
            "c",
            &curve("<gml:CircleByCenterPoint><gml:pos>10 48</gml:pos><gml:radius uom=\"m\">5</gml:radius></gml:CircleByCenterPoint>"),
        ));
        let layers = read("a.gml", gml.as_bytes()).unwrap();
        assert_eq!(layers[0].1.skipped, 1, "{:?}", layers[0].1.messages);
        assert!(!said(&layers[0], "approximated"), "{:?}", layers[0].1.messages);
        // In a multi-curve the same part is lost (said as such), not approximated.
        let line = "<gml:LineString><gml:posList>10 48 11 48</gml:posList></gml:LineString>";
        let gml = doc(&member(
            "m",
            &format!(
                "<gml:MultiCurve><gml:curveMember>{}</gml:curveMember><gml:curveMember>{line}</gml:curveMember></gml:MultiCurve>",
                curve("<gml:CircleByCenterPoint><gml:pos>10 48</gml:pos></gml:CircleByCenterPoint>")
            ),
        ));
        let layers = read("a.gml", gml.as_bytes()).unwrap();
        assert!(said(&layers[0], "a: 1 part of multi-geometries not read"), "{:?}", layers[0].1.messages);
        assert!(!said(&layers[0], "approximated"), "{:?}", layers[0].1.messages);
    }

    /// #1700: the curves of a ring are approximated only when the ring is kept.
    #[test]
    fn curves_of_rings_are_said_only_when_the_ring_is_kept() {
        let ring = |pos: &str| {
            format!(
                "<gml:Ring><gml:curveMember><gml:Curve><gml:segments><gml:Arc><gml:posList>{pos}</gml:posList></gml:Arc></gml:segments></gml:Curve></gml:curveMember></gml:Ring>"
            )
        };
        let good = ring("10 48 10.5 47.5 11 48 11 49 10 48");
        let member = |g: &str| doc(&format!("<wfs:member><app:p><app:g>{g}</app:g></app:p></wfs:member>"));
        for (open, close) in
            [("Polygon", "Polygon"), ("Surface><gml:patches><gml:PolygonPatch", "PolygonPatch></gml:patches></gml:Surface")]
        {
            let gml = member(&format!("<gml:{open}><gml:exterior>{good}</gml:exterior></gml:{close}>"));
            let layers = read("a.gml", gml.as_bytes()).unwrap();
            assert!(layers[0].0.features[0].geometry.is_some(), "{:?}", layers[0].1.messages);
            assert!(said(&layers[0], "approximated by their control points (Arc)"), "{:?}", layers[0].1.messages);
        }
        // An interior ring too short to keep is left out, so its arc is not approximated (the exterior
        // has no curve).
        let gml = member(&format!(
            "<gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior><gml:interior>{}</gml:interior></gml:Polygon>",
            ring("10 48 11 48 10 48")
        ));
        let layers = read("a.gml", gml.as_bytes()).unwrap();
        assert!(layers[0].0.features[0].geometry.is_some(), "{:?}", layers[0].1.messages);
        assert!(said(&layers[0], "1 ring or surface patch of a geometry was left out"), "{:?}", layers[0].1.messages);
        assert!(!said(&layers[0], "approximated"), "{:?}", layers[0].1.messages);
        // Only the first exterior ring is kept, so an arc in the second is not approximated.
        let plain = "<gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing>";
        let gml = member(&format!("<gml:Polygon><gml:exterior>{plain}</gml:exterior><gml:exterior>{good}</gml:exterior></gml:Polygon>"));
        let layers = read("a.gml", gml.as_bytes()).unwrap();
        assert!(layers[0].0.features[0].geometry.is_some(), "{:?}", layers[0].1.messages);
        assert!(said(&layers[0], "1 ring or surface patch of a geometry was left out"), "{:?}", layers[0].1.messages);
        assert!(!said(&layers[0], "approximated"), "{:?}", layers[0].1.messages);
        // A polygon with no exterior ring is left out whole, with the arc of its interior.
        let gml = member(&format!(
            "<gml:MultiSurface><gml:surfaceMember><gml:Polygon><gml:interior>{good}</gml:interior></gml:Polygon></gml:surfaceMember><gml:surfaceMember><gml:Polygon><gml:exterior>{plain}</gml:exterior></gml:Polygon></gml:surfaceMember></gml:MultiSurface>"
        ));
        let layers = read("a.gml", gml.as_bytes()).unwrap();
        assert!(layers[0].0.features[0].geometry.is_some(), "{:?}", layers[0].1.messages);
        assert_eq!(layers[0].1.messages.len(), 1, "{:?}", layers[0].1.messages);
        assert!(said(&layers[0], "1 part of multi-geometries not read"), "{:?}", layers[0].1.messages);
    }

    /// A GML 2 feature whose only shape is a GeometryCollection had geometry that couldn't be read.
    #[test]
    fn a_gml2_geometry_collection_is_a_shape_not_read() {
        let gml = r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs" xmlns:gml="http://www.opengis.net/gml" xmlns:app="http://example.com/app"><gml:featureMember><app:n><app:g><gml:GeometryCollection><gml:geometryMember><gml:Point><gml:coordinates>10,48</gml:coordinates></gml:Point></gml:geometryMember></gml:GeometryCollection></app:g></app:n></gml:featureMember></wfs:FeatureCollection>"#;
        let layers = read("c.gml", gml.as_bytes()).unwrap();
        assert_eq!(layers[0].1.skipped, 1, "{:?}", layers[0].1.messages);
    }

    /// #1620: an interior ring left out is said (already so since #1612).
    #[test]
    fn an_unreadable_interior_ring_is_said() {
        let poly = |hole: &str| {
            doc(&format!(
                "<wfs:member><app:p><app:g><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>10 48 11 48 11 49 10 48</gml:posList></gml:LinearRing></gml:exterior><gml:interior><gml:LinearRing><gml:posList>{hole}</gml:posList></gml:LinearRing></gml:interior></gml:Polygon></app:g></app:p></wfs:member>"
            ))
        };
        let lossy = read("i.gml", poly("x y").as_bytes()).unwrap();
        assert!(said(&lossy[0], ": 1 ring or surface patch of a geometry was left out"), "{:?}", lossy[0].1.messages);
        let clean = read("i.gml", poly("10.2 48.1 10.8 48.1 10.8 48.3 10.2 48.1").as_bytes()).unwrap();
        assert!(!said(&clean[0], "ring"), "{:?}", clean[0].1.messages);
    }

    /// #1620: features without a readable shape are counted and said per feature type.
    #[test]
    fn unreadable_shapes_are_said_on_their_own_feature_type() {
        let two = |second: &str| {
            doc(&format!(
                "<wfs:member><app:roads><app:g><gml:Point><gml:pos>10 48</gml:pos></gml:Point></app:g></app:roads></wfs:member><wfs:member><app:parks><app:g>{second}</app:g></app:parks></wfs:member>"
            ))
        };
        let lossy = read("t.gml", two("<gml:Solid/>").as_bytes()).unwrap();
        assert_eq!((lossy[0].1.skipped, lossy[1].1.skipped), (0, 1));
        assert!(!said(&lossy[0], "couldn't be read") && said(&lossy[1], "t parks: 1 feature had geometry that couldn't be read"));
        let clean = read("t.gml", two("<gml:Point><gml:pos>10 49</gml:pos></gml:Point>").as_bytes()).unwrap();
        assert!(clean.iter().all(|l| l.1.skipped == 0 && !said(l, "couldn't be read")));
        // The feature is kept, without its geometry.
        assert_eq!(lossy[1].0.features.len(), 1);
        let note = lossy[1].1.messages.iter().find(|m| m.contains("couldn't be read")).unwrap();
        assert_eq!(note.loss, Some(crate::loss::LossCode::DroppedGeometry));
    }

    /// A system RustGIS doesn't know is said, as assumed, only for a geometry read in it: one that
    /// names it and can't be read places nothing there.
    #[test]
    fn an_unknown_system_is_said_only_for_a_geometry_read_in_it() {
        let member = |g: &str| doc(&format!("<wfs:member><app:roads><app:g>{g}</app:g></app:roads></wfs:member>"));
        let unknown = |layers: &[(Dataset, ReadReport)]| {
            layers
                .iter()
                .flat_map(|l| l.1.messages.iter())
                .filter(|m| m.contains("unknown coordinate system"))
                .map(|m| m.loss)
                .collect::<Vec<_>>()
        };
        let read_in_it =
            read("t.gml", member(r#"<gml:Point srsName="urn:x-unknown:99"><gml:pos>10 48</gml:pos></gml:Point>"#).as_bytes()).unwrap();
        assert_eq!(unknown(&read_in_it), [Some(crate::loss::LossCode::AssumedCrs)]);
        let failed =
            read("t.gml", member(r#"<gml:Point srsName="urn:x-unknown:99"><gml:pos>bad</gml:pos></gml:Point>"#).as_bytes()).unwrap();
        assert!(unknown(&failed).is_empty(), "{:?}", failed[0].1.messages);
    }

    /// #1620: unread property names come in document order, and a `gml:description` value is no shape.
    #[test]
    fn unread_names_follow_the_document_and_a_description_is_no_shape() {
        let gml = doc(
            "<wfs:member><app:n><app:g><gml:Point><gml:pos>10 48</gml:pos></gml:Point></app:g><app:z><gml:Solid/></app:z><app:b><app:x>1</app:x></app:b><app:a><gml:Definition gml:id=\"d\"/></app:a></app:n></wfs:member>",
        );
        let layers = read("o.gml", gml.as_bytes()).unwrap();
        assert!(said(&layers[0], "further shapes (z, b, a)"), "{:?}", layers[0].1.messages);
        // A grid (gml:AbstractImplicitGeometry) is a shape not read, the feature's only one here.
        let gml = doc("<wfs:member><app:n><app:cover><gml:RectifiedGrid gml:id=\"g\" dimension=\"2\"/></app:cover></app:n></wfs:member>");
        let layers = read("g.gml", gml.as_bytes()).unwrap();
        assert_eq!(layers[0].1.skipped, 1, "{:?}", layers[0].1.messages);
        let gml = doc("<wfs:member><app:n><app:note><gml:description>x</gml:description></app:note></app:n></wfs:member>");
        let layers = read("d.gml", gml.as_bytes()).unwrap();
        assert_eq!(layers[0].1.skipped, 0, "{:?}", layers[0].1.messages);
        assert!(said(&layers[0], "d: 1 property not read"), "{:?}", layers[0].1.messages);
    }

    /// #1620: a repeated property keeps its last value and says the rest; so does one past 500 names.
    #[test]
    fn repeated_and_capped_properties_are_said() {
        let feature = |props: &str| doc(&format!("<wfs:member><app:n>{props}</app:n></wfs:member>"));
        let layers = read("r.gml", feature("<app:alias>A</app:alias><app:alias>B</app:alias><app:alias>C</app:alias>").as_bytes()).unwrap();
        assert_eq!(layers[0].0.value(0, 0), &Value::Text("C".into()));
        assert!(
            said(&layers[0], "r: 2 values of repeated properties not read, only the last is kept (alias)"),
            "{:?}",
            layers[0].1.messages
        );
        let layers = read("r.gml", feature("<app:alias>A</app:alias><app:other>B</app:other>").as_bytes()).unwrap();
        assert!(!said(&layers[0], "repeated") && !said(&layers[0], "past the first"), "{:?}", layers[0].1.messages);

        let many = |n: usize| (0..n).map(|i| format!("<app:p{i}>v</app:p{i}>")).collect::<String>();
        let layers = read("c.gml", feature(&many(501)).as_bytes()).unwrap();
        assert_eq!(layers[0].0.fields.len(), MAX_COLUMNS);
        assert!(said(&layers[0], "c: 1 value of properties past the first 500 names not read (p500)"), "{:?}", layers[0].1.messages);
        let layers = read("c.gml", feature(&many(500)).as_bytes()).unwrap();
        assert!(!said(&layers[0], "past the first"), "{:?}", layers[0].1.messages);
    }

    #[test]
    fn junk_is_refused() {
        assert!(read("x.gml", b"<a/>").is_err());
        assert!(read("x.gml", b"\xff").is_err());
        for cut in (0..WFS.len()).step_by(53) {
            let _ = read("x.gml", WFS.as_bytes().get(..cut).unwrap_or_default());
        }
    }

    /// Read ahead, off the UI thread, the read stops when it is cancelled.
    #[test]
    fn a_cancelled_read_stops() {
        let probe = std::sync::Arc::new(crate::progress::tests::Counted::default());
        probe.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let _g = crate::progress::install(Some(probe));
        assert!(matches!(read("a.gml", WFS.as_bytes()), Err(DataError::Cancelled)));
    }
}
