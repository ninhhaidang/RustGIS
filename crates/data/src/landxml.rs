//! LandXML: survey and civil design files — coordinate geometry points (`CgPoint`), surfaces (TIN
//! faces), parcels and alignments, as points, polygons and lines layers.
//!
//! Coordinates are northing, easting (and elevation), usually in a projected system: the file's
//! `CoordinateSystem epsgCode`, or the one given, converts them to longitude/latitude; without
//! either they're kept as they are and the report says so. Curves and spirals are drawn as chords
//! between their points; an `IrregularLine` (a river bank, say) through every point of its list.
//!
//! The file is hostile: no DTD is read, the node count is capped, face and point counts are
//! bounded, and anything that can't be read is skipped and counted.

use std::collections::HashMap;

use roxmltree::{Node, ParsingOptions};
use rustgis_geom::Coord;

use crate::raster::Crs;
use crate::{DataError, Dataset, Field, FieldType, Geometry, GeometryType, ReadReport, Result, Value};

mod irregular;
use irregular::{Endpoint, Listed, Lost, Path, max_shape_points, no_memory, push_listed, too_many_points};

/// LandXML file types (often plain `.xml`, read when its contents say so).
pub const EXTENSIONS: &[&str] = &["landxml"];

/// The most TIN faces read from a LandXML file.
const MAX_FACES: usize = 2_000_000;

pub fn is_landxml_name(name: &str) -> bool {
    let ext = std::path::Path::new(name).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    EXTENSIONS.contains(&ext.as_str())
}

/// Whether XML text looks like LandXML.
pub fn looks_like_landxml(text: &str) -> bool {
    crate::io::cut(text, 4096).contains("<LandXML")
}

fn local<'a>(n: &Node<'a, '_>) -> &'a str {
    n.tag_name().name()
}

fn elements<'a, 'i>(n: &Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    n.descendants().filter(move |c| c.is_element() && local(c) == name)
}

/// Direct `<P>` and `<F>` descendants of `s`, stopping at any nested `<Surface>` so each surface
/// keeps its own point-ID namespace and every node is visited once even under deep nesting.
fn surface_nodes<'a, 'i>(s: &Node<'a, 'i>) -> Result<(Vec<Node<'a, 'i>>, Vec<Node<'a, 'i>>)> {
    let (mut pts, mut fcs) = (Vec::new(), Vec::new());
    let mut stack: Vec<Node<'a, 'i>> = s.children().rev().collect();
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        if visited.is_multiple_of(1024) {
            crate::progress::check()?;
        }
        visited += 1;
        if !node.is_element() {
            continue;
        }
        match local(&node) {
            "Surface" => continue,
            "P" => pts.push(node),
            "F" => fcs.push(node),
            _ => {}
        }
        stack.extend(node.children().rev());
    }
    Ok((pts, fcs))
}

fn text_of(n: &Node) -> String {
    n.children().filter(|t| t.is_text()).filter_map(|t| t.text()).collect::<String>()
}

/// `northing easting [elevation]` as a coordinate (x = easting) and the elevation.
fn nez(s: &str) -> Option<(Coord, Option<f64>)> {
    let v: Vec<f64> = s.split_whitespace().map(|t| t.parse().ok()).collect::<Option<_>>()?;
    match v.as_slice() {
        [n, e] if n.is_finite() && e.is_finite() => Some((Coord::new(*e, *n), None)),
        [n, e, z, ..] if n.is_finite() && e.is_finite() => Some((Coord::new(*e, *n), Some(*z))),
        _ => None,
    }
}

fn with_heights(g: Geometry, z: Vec<f64>) -> Result<crate::Shape> {
    if z.is_empty() {
        return Ok(crate::Shape::flat(g));
    }
    let z = crate::Zm::new(Some(z), None).map_err(|e| DataError::Format(e.to_string()))?;
    crate::Shape::with_zm(g, z).map_err(|e| DataError::Format(e.to_string()))
}

/// Reads a LandXML file into its layers (those with features). `crs` is the coordinate system of
/// a file that doesn't say.
pub fn read(file_name: &str, bytes: &[u8], crs: Option<Crs>) -> Result<Vec<(Dataset, ReadReport)>> {
    read_with_limits(file_name, bytes, crs, MAX_FACES, max_shape_points())
}

#[cfg(test)]
fn read_with_max_faces(file_name: &str, bytes: &[u8], crs: Option<Crs>, max_faces: usize) -> Result<Vec<(Dataset, ReadReport)>> {
    read_with_limits(file_name, bytes, crs, max_faces, max_shape_points())
}

fn read_with_limits(
    file_name: &str,
    bytes: &[u8],
    crs: Option<Crs>,
    max_faces: usize,
    max_points: usize,
) -> Result<Vec<(Dataset, ReadReport)>> {
    // Read as added, on the desktop's UI thread: within [`crate::io::BYTES_FLOOR`] by every route
    // (a coordinate system given, or a zip member), as `read_layers` holds it.
    if bytes.len() as u64 > crate::io::BYTES_FLOOR {
        return Err(DataError::Format(crate::io::file_too_large(file_name, bytes.len() as u64, crate::io::BYTES_FLOOR)));
    }
    let name = std::path::Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("landxml").to_string();
    let text = std::str::from_utf8(bytes).map_err(|_| DataError::Format(format!("{file_name} is not UTF-8 text")))?;
    let opts = ParsingOptions { allow_dtd: false, nodes_limit: crate::io::XML_NODES, ..ParsingOptions::default() };
    let doc = crate::xml::parse(text.trim_start_matches('\u{feff}'), opts).map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
    let root = doc.root_element();
    if local(&root) != "LandXML" {
        return Err(DataError::Format(format!("{file_name}: not a LandXML file")));
    }
    let mut report = ReadReport::default();
    let file_crs = elements(&root, "CoordinateSystem").find_map(|c| c.attribute("epsgCode")?.trim().parse::<u32>().ok());
    let file_system = file_crs.and_then(Crs::from_epsg);
    let crs = crs.or(file_system);
    let mut vertical = file_crs.and_then(crate::crs_block::CrsBlock::of_code);
    let mut changed_datum = false;
    if vertical.as_ref().is_some_and(crate::crs_block::CrsBlock::is_ellipsoidal) {
        changed_datum = match (file_system, crs) {
            (Some(original), Some(chosen)) => {
                original != chosen && original.geographic_code().is_none_or(|datum| Some(datum) != chosen.geographic_code())
            }
            (None, Some(_)) => true,
            _ => false,
        };
        vertical = if changed_datum {
            Some(crate::crs_block::CrsBlock::unknown())
        } else {
            file_system.and_then(crate::raster::heights::said_by_code)
        };
    }
    match (crs, file_crs) {
        (Some(_), _) => {}
        (None, Some(code)) => report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::AssumedCrs, format!(
            "the file's coordinate system, EPSG:{code}, isn't one RustGIS converts (give \"crs\" as a WKT or another code): coordinates are kept as they are"
        ))),
        (None, None) => report
            .messages
            .push(crate::loss::Note::loss(crate::loss::LossCode::AssumedCrs, "the file doesn't say its coordinate system (give \"crs\", such as EPSG:2263): coordinates are kept as they are")),
    }
    let mut skipped = 0usize;
    let mut missing_parcels = 0usize;
    let mut missing_alignments = 0usize;
    // What the shapes kept lost of point references and IrregularLine lists, said with their layer.
    let [mut points_lost, mut parcels_lost, mut alignments_lost, mut surfaces_lost] = [(); 4].map(|_| Lost::default());
    // Total vertices kept across parcel and alignment shapes, bounded by `max_points`.
    let mut shape_points = 0usize;

    // Coordinate geometry points, by name too (parcels and alignments may refer to them).
    let mut points = Dataset::new(
        format!("{name} points"),
        GeometryType::Point,
        vec![
            Field::new("name", FieldType::Text),
            Field::new("code", FieldType::Text),
            Field::new("desc", FieldType::Text),
            Field::new("elevation", FieldType::Double),
        ],
    );
    let mut named: HashMap<String, (Coord, Option<f64>)> = HashMap::new();
    for p in elements(&root, "CgPoint") {
        let Some((c, z)) = nez(&text_of(&p)) else {
            skipped += 1;
            continue;
        };
        let attr = |k: &str| p.attribute(k).map(|v| Value::Text(v.to_string())).unwrap_or_default();
        if let Some(n) = p.attribute("name") {
            named.insert(n.to_string(), (c, z));
        }
        points_lost.heights += usize::from(z.is_some_and(f64::is_infinite));
        let z = z.filter(|z| z.is_finite());
        points.push_next_shape(
            Some(with_heights(Geometry::Point(c), z.into_iter().collect())?),
            vec![attr("name"), attr("code"), attr("desc"), z.map(Value::Float).unwrap_or_default()],
        );
    }
    // A point of a parcel or alignment: inline text, or a `pntRef` to a CgPoint.
    let pt = |n: &Node| -> Option<(Coord, Option<f64>)> {
        let t = text_of(n);
        if !t.trim().is_empty() {
            return nez(&t);
        }
        named.get(n.attribute("pntRef")?).copied()
    };
    // The points along a CoordGeom: each Line, Curve or Spiral's start (and end), and those of an
    // IrregularLine's list between them.
    let path = |cg: &Node, lost: &mut Lost, held_points: usize| -> Result<Path> {
        let segments = || cg.children().filter(|c| c.is_element() && matches!(local(c), "Line" | "Curve" | "Spiral" | "IrregularLine"));
        // The lists are counted first, so the path's room is made once: for each Start and End,
        // every point listed, and the one the caller closes a parcel's ring with.
        let mut segs = Vec::new();
        segs.try_reserve_exact(segments().count()).map_err(|_| no_memory())?;
        let mut most = 1usize;
        for seg in segments() {
            let list = if local(&seg) == "IrregularLine" { Listed::of(&seg)? } else { None };
            most = most.saturating_add(2).saturating_add(list.as_ref().map_or(0, |l| l.points()));
            if held_points.saturating_add(most) > max_points {
                return Err(too_many_points(file_name, max_points));
            }
            segs.push((seg, list));
        }
        // Account for elevations only on paths with a supplied value. Each takes half the
        // memory of an XY slot, and is reserved alongside the still-live path.
        let height_room = max_points.saturating_sub(held_points.saturating_add(most)).saturating_mul(2);
        let mut pts = Path::reserve(most, height_room)?;
        for (seg, list) in segs {
            // A curve's PI (where its tangents meet) is off the curve: its chord runs Start to End.
            let [start, end] = ["Start", "End"].map(|k| {
                let Some(node) = seg.children().find(|c| c.is_element() && local(c) == k) else {
                    return Endpoint::Absent;
                };
                match pt(&node) {
                    Some((c, z)) => Endpoint::Present(c, z.filter(|z| !z.is_nan())),
                    None => {
                        lost.references += 1;
                        Endpoint::Unreadable
                    }
                }
            });
            if let Some((c, z)) = start.point() {
                pts.push_apart(c, z)?;
            }
            if let Some(list) = list {
                push_listed(&list, start, end, &mut pts, lost)?;
            }
            if let Some((c, z)) = end.point() {
                pts.push_apart(c, z)?;
            }
        }
        pts.finish_heights(lost)?;
        // Ends that two segments share, and points repeated or left out, leave room unused. More
        // than a quarter of what is kept, and the buffer shrinks in place to fit what is kept plus
        // the closing point.
        let kept = pts.xy.len().saturating_add(1);
        if pts.xy.capacity().saturating_sub(kept) > kept / 4 {
            pts.xy.shrink_to(kept);
            pts.z.shrink_to(kept);
        }
        Ok(pts)
    };

    let mut parcels = Dataset::new(
        format!("{name} parcels"),
        GeometryType::Polygon,
        vec![Field::new("name", FieldType::Text), Field::new("area", FieldType::Double), Field::new("desc", FieldType::Text)],
    );
    for p in elements(&root, "Parcel") {
        let Some(cg) = p.children().find(|c| c.is_element() && local(c) == "CoordGeom") else {
            missing_parcels += 1;
            continue;
        };
        let mut lost = Lost::default();
        let mut ring = path(&cg, &mut lost, shape_points)?;
        if let Some(f) = ring.xy.first().copied()
            && !ring.same(0, ring.xy.len() - 1)
        {
            ring.push(f, ring.z.first().copied().filter(|z| z.is_finite()))?;
        }
        if ring.xy.len() < 4 {
            skipped += 1;
            continue;
        }
        shape_points = shape_points.saturating_add(ring.xy.len()).saturating_add(ring.z.len().div_ceil(2));
        parcels_lost.add(&lost);
        let area = p.attribute("area").and_then(|a| a.parse::<f64>().ok()).map(Value::Float).unwrap_or_default();
        let attr = |k: &str| p.attribute(k).map(|v| Value::Text(v.to_string())).unwrap_or_default();
        parcels
            .push_next_shape(Some(with_heights(Geometry::Polygon(vec![vec![ring.xy]]), ring.z)?), vec![attr("name"), area, attr("desc")]);
    }

    let mut alignments = Dataset::new(
        format!("{name} alignments"),
        GeometryType::Polyline,
        vec![Field::new("name", FieldType::Text), Field::new("length", FieldType::Double), Field::new("staStart", FieldType::Double)],
    );
    for a in elements(&root, "Alignment") {
        // An alignment without its CoordGeom has no shape to draw: left out, and counted, as a
        // parcel without one is.
        let Some(cg) = a.children().find(|c| c.is_element() && local(c) == "CoordGeom") else {
            missing_alignments += 1;
            continue;
        };
        let mut lost = Lost::default();
        let line = path(&cg, &mut lost, shape_points)?;
        if line.xy.len() < 2 {
            skipped += 1;
            continue;
        }
        shape_points = shape_points.saturating_add(line.xy.len()).saturating_add(line.z.len().div_ceil(2));
        alignments_lost.add(&lost);
        let num = |k: &str| a.attribute(k).and_then(|v| v.parse::<f64>().ok()).map(Value::Float).unwrap_or_default();
        alignments.push_next_shape(
            Some(with_heights(Geometry::Line(vec![line.xy]), line.z)?),
            vec![a.attribute("name").map(|v| Value::Text(v.to_string())).unwrap_or_default(), num("length"), num("staStart")],
        );
    }

    // Surfaces: each TIN face a triangle, with its surface and mean elevation.
    let mut faces = Dataset::new(
        format!("{name} surfaces"),
        GeometryType::Polygon,
        vec![Field::new("surface", FieldType::Text), Field::new("elevation", FieldType::Double)],
    );
    // Surface points that can't be read (`P` without an id or coordinates).
    let mut surface_points = 0usize;
    // The surfaces cut at the face limit, said together after them.
    let mut over_limit: Vec<String> = Vec::new();
    let mut faces_left_out = 0usize;
    let mut total_faces = 0usize;
    for s in elements(&root, "Surface") {
        crate::progress::check()?;
        let sname = s.attribute("name").unwrap_or("").to_string();
        let (surf_pts, surf_faces) = surface_nodes(&s)?;
        let mut pnts: HashMap<&str, (Coord, Option<f64>)> = HashMap::new();
        for (pi, p) in surf_pts.into_iter().enumerate() {
            if pi.is_multiple_of(1024) {
                crate::progress::check()?;
            }
            // A point that can't be read isn't kept. The faces that name it are left out, and
            // counted as features, so the point is said on its own without a code.
            match (p.attribute("id"), nez(&text_of(&p))) {
                (Some(id), Some((xy, z))) => {
                    pnts.insert(id, (xy, z));
                }
                _ => surface_points += 1,
            }
        }
        // Invisible faces (i="1") are holes in the surface, never read, so the cap counts the
        // faces that are.
        let mut s_over_limit = false;
        for (fi, f) in surf_faces.into_iter().filter(|f| f.attribute("i") != Some("1")).enumerate() {
            if fi.is_multiple_of(1024) {
                crate::progress::check()?;
            }
            // Past the file-wide limit, a face is only counted, so the notice says how many are left out.
            if total_faces >= max_faces {
                if !s_over_limit {
                    over_limit.push(sname.clone());
                    s_over_limit = true;
                }
                faces_left_out += 1;
                continue;
            }
            total_faces += 1;
            let text = text_of(&f);
            let mut ids = text.split_whitespace();
            let (Some(a), Some(b), Some(c), None) = (ids.next(), ids.next(), ids.next(), ids.next()) else {
                skipped += 1;
                continue;
            };
            let ids = [a, b, c];
            let [Some(a), Some(b), Some(c)] = ids.map(|id| pnts.get(id).copied()) else {
                skipped += 1;
                continue;
            };
            // A face is an output feature. Count it only after the cap, visibility and reference checks.
            surfaces_lost.heights += usize::from([a.1, b.1, c.1].into_iter().any(|z| z.is_some_and(f64::is_infinite)));
            let [za, zb, zc] = [a.1, b.1, c.1].map(|z| z.filter(|z| z.is_finite()));
            let z = za.zip(zb).zip(zc).map(|((a, b), c)| (a + b + c) / 3.0);
            let heights = if za.is_some() || zb.is_some() || zc.is_some() {
                [za, zb, zc, za].into_iter().map(|z| z.unwrap_or(f64::NAN)).collect()
            } else {
                Vec::new()
            };
            faces.push_next_shape(
                Some(with_heights(Geometry::Polygon(vec![vec![vec![a.0, b.0, c.0, a.0]]]), heights)?),
                vec![Value::Text(sname.clone()), z.map(Value::Float).unwrap_or_default()],
            );
        }
    }

    if surface_points > 0 {
        let what = if surface_points == 1 { "surface point couldn't be read and was" } else { "surface points couldn't be read and were" };
        report.messages.push(format!("{surface_points} LandXML {what} left out"));
    }
    match over_limit.as_slice() {
        [] => {}
        [one] => report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedOverLimit,
            format!("the file has more than {max_faces} faces: the {faces_left_out} past the limit are left out, from surface '{one}' on"),
        )),
        many => {
            let shown: Vec<String> = many.iter().take(10).map(|n| format!("'{n}'")).collect();
            let more = if many.len() > 10 { format!(" and {} more", many.len() - 10) } else { String::new() };
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedOverLimit,
                format!(
                    "the file has more than {max_faces} faces: the {faces_left_out} past the limit are left out, across {} surfaces ({}{more})",
                    many.len(),
                    shown.join(", ")
                ),
            ));
        }
    }
    if missing_parcels > 0 {
        let (parcels, verb) = if missing_parcels == 1 { ("parcel", "was") } else { ("parcels", "were") };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{missing_parcels} LandXML {parcels} without CoordGeom {verb} left out"),
        ));
    }
    if missing_alignments > 0 {
        let (alignments, verb) = if missing_alignments == 1 { ("alignment", "was") } else { ("alignments", "were") };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{missing_alignments} LandXML {alignments} without CoordGeom {verb} left out"),
        ));
    }
    report.skipped = skipped + missing_parcels + missing_alignments;
    if skipped > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            if skipped == 1 {
                "1 point, face or figure couldn't be read and was left out".to_string()
            } else {
                format!("{skipped} points, faces or figures couldn't be read and were left out")
            },
        ));
    }
    let mut out: Vec<(Dataset, ReadReport)> = Vec::new();
    let transformer = match crs.filter(|c| *c != Crs::LonLat) {
        Some(c) => Some((c.transformer().map_err(DataError::Format)?, c)),
        None => None,
    };
    let mut datum_noted = false;
    for (mut ds, lost) in [(points, points_lost), (parcels, parcels_lost), (alignments, alignments_lost), (faces, surfaces_lost)] {
        if ds.features.is_empty() {
            continue;
        }
        // What the file as a whole said goes with its first layer only.
        let mut rep = if out.is_empty() { report.clone() } else { ReadReport::default() };
        ds.zm_dropped |= lost.heights > 0;
        rep.messages.count_infinite_zm(lost.heights as u64);
        rep.messages.extend(lost.notes(&ds.name));
        if let Some((t, c)) = &transformer {
            // Kept as the file holds them, in its system; counted where they have no place in
            // longitude/latitude.
            ds.held_in = *c;
            let generation = crate::raster::crs::grid_generation();
            let counted = crate::ReadPlaces::by(&ds.features, |g| crate::io::places_lonlat(g, t))?;
            ds.features.keep_lonlat_extent(*c, generation, counted.all);
            rep.messages.extend(crate::io::kept_unplaced_note("features", counted.unplaced, counted.placed == 0, *c));
            rep.messages.extend(crate::io::beyond_lonlat_note("features", counted.beyond, *c));
        }
        ds.record_vertical(vertical.clone());
        if changed_datum && !datum_noted && ds.crs_block.is_some() {
            datum_noted = true;
            rep.messages
                .push(crate::raster::wkt::vertical_dropped("the source ellipsoid cannot be matched to the chosen horizontal datum"));
        }
        out.push((ds, rep));
    }
    if out.is_empty() {
        return Err(DataError::Format(format!("{file_name}: no points, parcels, alignments or surfaces")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A LandXML file past the limit of files read as added is refused with a coordinate system
    /// given too, as `read_layers` refuses it without one.
    #[test]
    fn landxml_past_the_floor_is_refused_with_a_crs_given() {
        let past_floor = vec![b' '; crate::io::BYTES_FLOOR as usize + 1];
        let e = read("site.landxml", &past_floor, Crs::from_epsg(2056)).err().map(|e| e.to_string());
        assert_eq!(e, Some(crate::io::file_too_large("site.landxml", crate::io::BYTES_FLOOR + 1, crate::io::BYTES_FLOOR)));
    }

    #[test]
    fn xml_loss_parcels_without_coordgeom_are_counted() {
        let xml = br#"<LandXML><CoordinateSystem epsgCode="4326"/><CgPoints><CgPoint name="kept">1 2</CgPoint></CgPoints><Parcels><Parcel name="lost"/><Parcel name="also lost"/></Parcels></LandXML>"#;
        let layers = read("a.xml", xml, None).unwrap();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].0.features[0].geometry, Some(Geometry::Point(Coord::new(2.0, 1.0))));
        assert_eq!(layers[0].0.value(0, 0), &Value::Text("kept".into()));
        assert_eq!(layers[0].1.messages.texts().collect::<Vec<_>>(), ["2 LandXML parcels without CoordGeom were left out"]);
        let clean = br#"<LandXML><CoordinateSystem epsgCode="4326"/><CgPoints><CgPoint name="kept">1 2</CgPoint></CgPoints></LandXML>"#;
        assert!(read("a.xml", clean, None).unwrap()[0].1.messages.is_empty());
    }

    const LANDXML: &str = r#"<?xml version="1.0"?>
<LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">
<CoordinateSystem epsgCode="32633"/>
<CgPoints>
  <CgPoint name="1" code="IP">4649776 500000 100.5</CgPoint>
  <CgPoint name="2">4649776 500100 101</CgPoint>
  <CgPoint name="3">4649876 500100</CgPoint>
  <CgPoint name="bad">x y</CgPoint>
</CgPoints>
<Parcels><Parcel name="Lot 1" area="10000"><CoordGeom>
  <Line><Start pntRef="1"/><End pntRef="2"/></Line>
  <Line><Start pntRef="2"/><End pntRef="3"/></Line>
  <Line><Start pntRef="3"/><End>4649876 500000</End></Line>
</CoordGeom></Parcel></Parcels>
<Alignments><Alignment name="Main St" length="200" staStart="0"><CoordGeom>
  <Line><Start>4649700 499900</Start><End>4649700 500000</End></Line>
  <Curve rot="cw"><Start>4649700 500000</Start><Center>4649650 500000</Center><End>4649650 500050</End><PI>4649700 500050</PI></Curve>
</CoordGeom></Alignment></Alignments>
<Surfaces><Surface name="Ground"><Definition surfType="TIN"><Pnts>
  <P id="1">4649776 500000 100</P><P id="2">4649776 500100 102</P><P id="3">4649876 500100 104</P><P id="4">4649876 500000 106</P>
</Pnts><Faces><F>1 2 3</F><F>1 3 4</F><F i="1">1 2 4</F><F>1 2 9</F></Faces></Definition></Surface></Surfaces>
</LandXML>"#;

    /// A surface point that can't be read is said, without a code: the faces that name it are
    /// counted as the features left out.
    #[test]
    fn an_unreadable_surface_point_is_said() {
        let xml = r#"<LandXML><Surfaces><Surface name="g"><Definition surfType="TIN"><Pnts>
  <P id="1">0 0 1</P><P id="2">0 1 1</P><P id="3">1 0 1</P><P id="4">x y</P>
</Pnts><Faces><F>1 2 3</F></Faces></Definition></Surface></Surfaces></LandXML>"#;
        let layers = read("s.xml", xml.as_bytes(), None).unwrap();
        let said: Vec<_> = layers[0].1.messages.iter().filter(|m| m.contains("surface point")).map(|m| (m.as_str(), m.loss)).collect();
        assert_eq!(said, [("1 LandXML surface point couldn't be read and was left out", None)]);
    }

    /// An alignment without its CoordGeom has no shape: it is left out, and said with the
    /// features left out.
    #[test]
    fn an_alignment_without_coordgeom_is_said_left_out() {
        let xml = r#"<LandXML><Alignments><Alignment name="no shape"/></Alignments><CgPoints><CgPoint name="1">0 0</CgPoint></CgPoints></LandXML>"#;
        let layers = read("a.xml", xml.as_bytes(), None).unwrap();
        assert_eq!(layers[0].1.skipped, 1);
        let said: Vec<_> = layers[0].1.messages.iter().filter(|m| m.contains("left out")).map(|m| (m.as_str(), m.loss)).collect();
        assert_eq!(said, [("1 LandXML alignment without CoordGeom was left out", Some(crate::loss::LossCode::DroppedFeature))]);
    }

    /// A point reference (a Start or End) a parcel's CoordGeom gives that can't be read is left
    /// out of a parcel that is still kept: its geometry's loss, said apart from the features left
    /// out. Each reference counts once, as the notice says, whether or not two of them meant the
    /// same point.
    #[test]
    fn a_point_reference_left_out_is_said_apart_from_features() {
        let xml = r#"<LandXML><Parcels><Parcel name="kept"><CoordGeom>
  <Line><Start>0 0</Start><End>1 0</End></Line>
  <Line><Start pntRef="missing"/><End>1 1</End></Line>
  <Line><Start>1 1</Start><End>0 1</End></Line>
</CoordGeom></Parcel></Parcels></LandXML>"#;
        let layers = read("v.xml", xml.as_bytes(), None).unwrap();
        assert_eq!(layers[0].0.features.len(), 1, "the parcel is kept");
        assert_eq!(layers[0].1.skipped, 0, "no feature is left out");
        let said: Vec<_> = layers[0].1.messages.iter().filter(|m| m.contains("left out")).map(|m| (m.as_str(), m.loss)).collect();
        assert_eq!(
            said,
            [(
                "v parcels: 1 LandXML point reference (a Start or End) couldn't be read and was left out of its shape",
                Some(crate::loss::LossCode::DroppedGeometry)
            )]
        );
        // One line's End and the next one's Start, both unreadable: two references.
        let junction = xml.replace(
            "<Start pntRef=\"missing\"/><End>1 1</End>",
            "<Start>1 0</Start><End>x y</End></Line><Line><Start>x y</Start><End>1 1</End>",
        );
        let layers = read("j.xml", junction.as_bytes(), None).unwrap();
        let said: Vec<_> = layers[0].1.messages.texts().filter(|m| m.contains("point reference")).collect();
        assert_eq!(said, ["j parcels: 2 LandXML point references (a Start or End) couldn't be read and were left out of their shapes"]);
        // Parcels and alignments that lose the same are told apart by their layer.
        let both = xml.replace(
            "</Parcels>",
            r#"</Parcels><Alignments><Alignment name="road"><CoordGeom>
  <Line><Start>0 0</Start><End>1 0</End></Line>
  <Line><Start pntRef="missing"/><End>1 1</End></Line>
</CoordGeom></Alignment></Alignments>"#,
        );
        let layers = read("b.xml", both.as_bytes(), None).unwrap();
        let mut said: Vec<_> = layers.iter().flat_map(|(_, r)| r.messages.texts()).filter(|m| m.contains("point reference")).collect();
        said.sort_unstable();
        assert_eq!(
            said,
            [
                "b alignments: 1 LandXML point reference (a Start or End) couldn't be read and was left out of its shape",
                "b parcels: 1 LandXML point reference (a Start or End) couldn't be read and was left out of its shape",
            ]
        );
    }

    #[test]
    fn reads_landxml() {
        assert!(looks_like_landxml(LANDXML));
        let layers = read("site.xml", LANDXML.as_bytes(), None).unwrap();
        let names: Vec<&str> = layers.iter().map(|(d, _)| d.name.as_str()).collect();
        assert_eq!(names, ["site points", "site parcels", "site alignments", "site surfaces"]);
        let pts = &layers[0].0;
        assert_eq!(pts.features.len(), 3);
        // Held in its own system; placed in longitude/latitude.
        let pts = pts.in_lonlat().unwrap().into_owned();
        let Some(Geometry::Point(c)) = &pts.features[0].geometry else { panic!() };
        assert!((c.x - 15.0).abs() < 1e-6 && (c.y - 42.0).abs() < 0.01, "UTM 33N from the file: {c:?}");
        assert_eq!(pts.features[0].attrs[3], Value::Float(100.5));
        let parcel = &layers[1].0.features[0];
        assert!(matches!(&parcel.geometry, Some(Geometry::Polygon(p)) if p[0][0].len() == 5));
        assert!(
            matches!(&layers[2].0.features[0].geometry, Some(Geometry::Line(l)) if l[0].len() == 3),
            "the curve is a chord, without its PI"
        );
        // A file-wide message isn't repeated on every layer.
        assert_eq!(layers.iter().filter(|(_, r)| r.skipped > 0).count(), 1);
        let faces = &layers[3].0;
        assert_eq!(faces.features.len(), 2, "the invisible face is a hole; the face naming a missing point is skipped");
        assert_eq!(faces.features[0].attrs[1], Value::Float(102.0));
        assert!(layers[0].1.skipped >= 2);
        // The point and the face left out are features; nothing in this file loses a vertex.
        let said: Vec<_> = layers[0].1.messages.iter().filter(|m| m.contains("left out")).map(|m| (m.as_str(), m.loss)).collect();
        assert_eq!(said, [("2 points, faces or figures couldn't be read and were left out", Some(crate::loss::LossCode::DroppedFeature))]);
        assert!(looks_like_landxml(&format!("<LandXML>{}é", " ".repeat(4087))), "a head cut inside a character");
        // A given system wins; none at all keeps the coordinates.
        let plain = LANDXML.replace("<CoordinateSystem epsgCode=\"32633\"/>", "");
        let layers = read("site.xml", plain.as_bytes(), None).unwrap();
        let Some(Geometry::Point(c)) = &layers[0].0.features[0].geometry else { panic!() };
        assert_eq!((c.x, c.y), (500000.0, 4649776.0));
        assert!(layers[0].1.messages.iter().any(|m| m.contains("\"crs\"")));
        let layers = read("site.xml", plain.as_bytes(), Crs::from_epsg(32633)).unwrap();
        let Some(Geometry::Point(c)) = &layers[0].0.in_lonlat().unwrap().features[0].geometry else { panic!() };
        assert!((c.x - 15.0).abs() < 1e-6);
    }

    #[test]
    fn junk_is_refused() {
        assert!(read("x.xml", b"<other/>", None).is_err());
        assert!(read("x.xml", b"<LandXML></LandXML>", None).is_err(), "nothing in it");
        for cut in (0..LANDXML.len()).step_by(97) {
            let _ = read("x.xml", LANDXML.as_bytes().get(..cut).unwrap_or_default(), None);
        }
    }

    #[test]
    fn nested_surfaces_do_not_multiply_faces_and_cap_is_file_wide() {
        let nested = r#"<LandXML><CoordinateSystem epsgCode="4326"/><Surfaces>
            <Surface name="outer">
                <Surface name="inner_a">
                    <Definition surfType="TIN">
                        <Pnts><P id="1">0 0 1</P><P id="2">0 1 1</P><P id="3">1 0 1</P></Pnts>
                        <Faces><F>1 2 3</F></Faces>
                    </Definition>
                </Surface>
                <Surface name="inner_b">
                    <Definition surfType="TIN">
                        <Pnts><P id="1">10 10 5</P><P id="2">10 11 5</P><P id="3">11 10 5</P></Pnts>
                        <Faces><F>1 2 3</F></Faces>
                    </Definition>
                </Surface>
            </Surface>
        </Surfaces></LandXML>"#;
        let layers = read("nested.xml", nested.as_bytes(), None).unwrap();
        assert_eq!(layers.len(), 1);
        assert_eq!(layers[0].0.features.len(), 2, "nested <Surface> elements must not duplicate faces");
        assert_eq!(layers[0].0.value(0, 0), &Value::Text("inner_a".into()));
        assert_eq!(layers[0].0.value(0, 1), &Value::Float(1.0));
        assert_eq!(layers[0].0.value(1, 0), &Value::Text("inner_b".into()));
        assert_eq!(layers[0].0.value(1, 1), &Value::Float(5.0));
        assert_eq!(
            layers[0].0.features[0].geometry,
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(0.0, 0.0),
                Coord::new(1.0, 0.0),
                Coord::new(0.0, 1.0),
                Coord::new(0.0, 0.0),
            ]]]))
        );
        assert_eq!(
            layers[0].0.features[1].geometry,
            Some(Geometry::Polygon(vec![vec![vec![
                Coord::new(10.0, 10.0),
                Coord::new(11.0, 10.0),
                Coord::new(10.0, 11.0),
                Coord::new(10.0, 10.0),
            ]]]))
        );

        let two_surfaces = r#"<LandXML><CoordinateSystem epsgCode="4326"/><Surfaces>
            <Surface name="a"><Definition surfType="TIN">
                <Pnts><P id="1">0 0 1</P><P id="2">0 1 1</P><P id="3">1 0 1</P></Pnts>
                <Faces><F>1 2 3</F><F>1 2 3</F><F>1 2 3</F></Faces>
            </Definition></Surface>
            <Surface name="b"><Definition surfType="TIN">
                <Pnts><P id="1">0 0 2</P><P id="2">0 1 2</P><P id="3">1 0 2</P></Pnts>
                <Faces><F>1 2 3</F><F>1 2 3</F><F>1 2 3</F></Faces>
            </Definition></Surface>
        </Surfaces></LandXML>"#;
        let layers = read_with_max_faces("two.xml", two_surfaces.as_bytes(), None, 4).unwrap();
        assert_eq!(layers[0].0.features.len(), 4, "file-wide face cap must bound sibling surfaces");
        assert!(layers[0].1.messages.iter().any(|m| {
            m.loss == Some(crate::loss::LossCode::DroppedOverLimit)
                && m.as_str() == "the file has more than 4 faces: the 2 past the limit are left out, from surface 'b' on"
        }));

        let three_surfaces = r#"<LandXML><CoordinateSystem epsgCode="4326"/><Surfaces>
            <Surface name="a"><Definition surfType="TIN">
                <Pnts><P id="1">0 0 1</P><P id="2">0 1 1</P><P id="3">1 0 1</P></Pnts>
                <Faces><F>1 2 3</F><F>1 2 3</F><F>1 2 3</F></Faces>
            </Definition></Surface>
            <Surface name="b"><Definition surfType="TIN">
                <Pnts><P id="1">0 0 2</P><P id="2">0 1 2</P><P id="3">1 0 2</P></Pnts>
                <Faces><F>1 2 3</F><F>1 2 3</F></Faces>
            </Definition></Surface>
            <Surface name="c"><Definition surfType="TIN">
                <Pnts><P id="1">0 0 3</P><P id="2">0 1 3</P><P id="3">1 0 3</P></Pnts>
                <Faces><F>1 2 3</F><F>1 2 3</F></Faces>
            </Definition></Surface>
        </Surfaces></LandXML>"#;
        let layers = read_with_max_faces("three.xml", three_surfaces.as_bytes(), None, 4).unwrap();
        assert_eq!(layers[0].0.features.len(), 4);
        assert!(layers[0].1.messages.iter().any(|m| {
            m.loss == Some(crate::loss::LossCode::DroppedOverLimit)
                && m.as_str() == "the file has more than 4 faces: the 3 past the limit are left out, across 2 surfaces ('b', 'c')"
        }));
    }

    #[test]
    fn a_cancelled_landxml_surface_read_stops() {
        let probe = std::sync::Arc::new(crate::progress::tests::Counted::default());
        probe.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let _g = crate::progress::install(Some(probe));
        assert!(matches!(read("site.xml", LANDXML.as_bytes(), None), Err(DataError::Cancelled)));
    }
}
