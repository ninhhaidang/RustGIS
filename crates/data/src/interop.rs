//! Writers for exchange formats: KML, GPX and CSV with WKT geometry. Geometry text goes to the
//! output a coordinate at a time and values a piece at a time, escaped as they go, so a large
//! feature's text is never held a second time.

use std::io::Write;

use rustgis_geom::Coord;

use crate::capped::write_pieces;
use crate::io::{Row, Walk};
use crate::wkb::{Vertex, arc};
use crate::{Dataset, Geometry, Shape, Zm};

/// Refuses text XML can't hold: it is kept exactly or refused, never cleaned without reporting its
/// loss. `place` says where in the file of `format` the text goes, for the refusal.
///
/// XML 1.0 Char production: https://www.w3.org/TR/xml/#charsets.
fn check_xml(text: &str, format: &str, place: impl FnOnce() -> String) -> crate::Result<()> {
    let mut invalid = text.chars().filter(|c| {
        !matches!(*c,
            '\t' | '\n' | '\r' | '\u{20}'..='\u{d7ff}' | '\u{e000}'..='\u{fffd}' | '\u{10000}'..='\u{10ffff}'
        )
    });
    if let Some(first) = invalid.next() {
        let count = invalid.count().saturating_add(1);
        return Err(crate::DataError::Format(format!(
            "{format}: {}: {count} character(s) cannot be represented in XML 1.0 (first U+{:04X})",
            place(),
            first as u32
        )));
    }
    Ok(())
}

/// Text [`check_xml`] has passed, written with its special characters escaped. In an `attribute`,
/// where a reader turns tabs and line breaks into spaces, they are written as references too.
fn write_xml(out: &mut impl Write, text: &str, attribute: bool) -> std::io::Result<()> {
    let bytes = text.as_bytes();
    // Where the run not yet written, with nothing to escape, starts.
    let mut plain = 0;
    for (i, b) in bytes.iter().enumerate() {
        let reference: &[u8] = match b {
            b'&' => b"&amp;",
            b'<' => b"&lt;",
            b'>' => b"&gt;",
            b'"' => b"&quot;",
            b'\r' => b"&#13;",
            b'\t' if attribute => b"&#9;",
            b'\n' if attribute => b"&#10;",
            _ => continue,
        };
        write_pieces(out, bytes.get(plain..i).unwrap_or_default())?;
        out.write_all(reference)?;
        plain = i + 1;
    }
    write_pieces(out, bytes.get(plain..).unwrap_or_default())
}

/// Where in a layer's file a feature's text goes, for [`check_xml`]'s refusal.
fn feature_place(layer: &str, feature: u64, what: &str) -> String {
    format!("{layer}, feature id {feature}, {what}")
}

/// A coordinate's finite height, when given.
fn height(z: Option<&[f64]>, i: usize) -> Option<f64> {
    z.and_then(|z| z.get(i)).copied().filter(|z| z.is_finite())
}

const KML_ABSOLUTE: &[u8] = b"<altitudeMode>absolute</altitudeMode>";

/// KML coordinate tuples, space-separated. An omitted third number leaves the height missing.
fn write_kml_coords(out: &mut impl Write, pts: &[Coord], z: Option<&[f64]>) -> crate::Result<()> {
    for (i, c) in pts.iter().enumerate() {
        if i.is_multiple_of(4096) {
            crate::progress::check()?;
        }
        if i > 0 {
            out.write_all(b" ")?;
        }
        if let Some(z) = height(z, i) {
            write!(out, "{},{},{z}", c.x, c.y)?;
        } else {
            write!(out, "{},{}", c.x, c.y)?;
        }
    }
    Ok(())
}

fn write_kml_point(out: &mut impl Write, c: &Coord, z: Option<f64>) -> std::io::Result<()> {
    if let Some(z) = z {
        out.write_all(b"<Point>")?;
        out.write_all(KML_ABSOLUTE)?;
        write!(out, "<coordinates>{},{},{z}</coordinates></Point>", c.x, c.y)
    } else {
        write!(out, "<Point><coordinates>{},{}</coordinates></Point>", c.x, c.y)
    }
}

/// A geometry as KML; one of other than a single part is a `MultiGeometry`.
fn write_kml_geometry(out: &mut impl Write, g: &Geometry, mut z: Option<&[f64]>) -> crate::Result<()> {
    use crate::io::next_heights;
    let multi = match g {
        Geometry::Point(_) => false,
        Geometry::MultiPoint(_) => true,
        Geometry::Line(parts) => parts.len() != 1,
        Geometry::Polygon(polys) => polys.len() != 1,
    };
    if multi {
        out.write_all(b"<MultiGeometry>")?;
    }
    match g {
        Geometry::Point(c) => write_kml_point(out, c, height(z, 0))?,
        Geometry::MultiPoint(v) => {
            for (i, c) in v.iter().enumerate() {
                if i.is_multiple_of(4096) {
                    crate::progress::check()?;
                }
                write_kml_point(out, c, height(z, i))?;
            }
        }
        Geometry::Line(parts) => {
            for p in parts {
                let z = next_heights(&mut z, p.len());
                if crate::any_xml_height(z) {
                    out.write_all(b"<LineString>")?;
                    out.write_all(KML_ABSOLUTE)?;
                    out.write_all(b"<coordinates>")?;
                } else {
                    out.write_all(b"<LineString><coordinates>")?;
                }
                write_kml_coords(out, p, z)?;
                out.write_all(b"</coordinates></LineString>")?;
            }
        }
        Geometry::Polygon(polys) => {
            for rings in polys {
                let mut z = if z.is_some() { next_heights(&mut z, rings.iter().map(Vec::len).sum()) } else { None };
                out.write_all(b"<Polygon>")?;
                if crate::any_xml_height(z) {
                    out.write_all(KML_ABSOLUTE)?;
                }
                for (i, ring) in rings.iter().enumerate() {
                    let side = if i == 0 { "outerBoundaryIs" } else { "innerBoundaryIs" };
                    write!(out, "<{side}><LinearRing><coordinates>")?;
                    write_kml_coords(out, ring, next_heights(&mut z, ring.len()))?;
                    write!(out, "</coordinates></LinearRing></{side}>")?;
                }
                out.write_all(b"</Polygon>")?;
            }
        }
    }
    if multi {
        out.write_all(b"</MultiGeometry>")?;
    }
    Ok(())
}

/// A KML document, one placemark per feature, named by `name_field` and with every attribute.
/// A cancelled run ([`crate::progress`]) stops it with [`crate::DataError::Cancelled`].
pub fn to_kml(ds: &Dataset, name_field: Option<usize>) -> crate::Result<String> {
    let mut out = Vec::new();
    write_kml(ds, name_field, &mut out)?;
    text(out)
}

/// What a writer of text made, as a string.
fn text(out: Vec<u8>) -> crate::Result<String> {
    String::from_utf8(out).map_err(|e| crate::DataError::Format(e.to_string()))
}

/// The opaque text identifier written with explicit XML Schema string typing. Loss prediction
/// uses the same rule, because these values are neither trimmed nor inferred on re-import.
pub(crate) fn kml_typed_string(field: &crate::Field) -> bool {
    field.name == "id" && field.ty == crate::FieldType::Text
}

/// [`to_kml`]'s document, written to `out` as it is made.
pub(crate) fn write_kml(ds: &Dataset, name_field: Option<usize>, out: &mut impl Write) -> crate::Result<()> {
    write_kml_of(ds, Walk::held(ds).rows(None), name_field, out)
}

/// [`write_kml`] of `ds`'s name and fields with `rows`, in longitude/latitude.
pub(crate) fn write_kml_of<'a>(
    ds: &Dataset,
    rows: impl Iterator<Item = Row<'a>>,
    name_field: Option<usize>,
    out: &mut impl Write,
) -> crate::Result<()> {
    start_kml(ds, out)?;
    let mut named = false;
    write_kml_rows(ds, rows, name_field, &mut named, out)?;
    finish_kml(ds, named, out)
}

pub(crate) fn start_kml(ds: &Dataset, out: &mut impl Write) -> crate::Result<()> {
    check_xml(&ds.name, "KML", || "layer name".to_string())?;
    out.write_all(b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<kml xmlns=\"http://www.opengis.net/kml/2.2\"")?;
    out.write_all(
        b" xmlns:xsi=\"http://www.w3.org/2001/XMLSchema-instance\" xmlns:xs=\"http://www.w3.org/2001/XMLSchema\"><Document><name>",
    )?;
    write_xml(out, &ds.name, false)?;
    out.write_all(b"</name>\n")?;
    for field in &ds.fields {
        crate::progress::check()?;
        check_xml(&field.name, "KML", || format!("{}, field name '{}'", ds.name, field.name.escape_debug()))?;
    }
    Ok(())
}

/// The placemarks of `rows`. The document's first one also names the fields it has no value for, in
/// `Data` without a `value`, so a column that is null throughout survives a read; `named` is whether
/// one has. Not a `Schema`: with one, GDAL reads only the `Data` whose name it declares, and never a
/// name GDAL itself changes, such as `Shape.STArea()`.
pub(crate) fn write_kml_rows<'a>(
    ds: &Dataset,
    rows: impl Iterator<Item = Row<'a>>,
    name_field: Option<usize>,
    named: &mut bool,
    out: &mut impl Write,
) -> crate::Result<()> {
    // KML's description is text. Other types and differently-cased columns stay in
    // ExtendedData, where the reader preserves their values and reports name collisions.
    let description_field = ds.fields.iter().position(|f| f.name == "description" && f.ty == crate::FieldType::Text);
    let mut values = Vec::with_capacity(ds.fields.len());
    for f in rows {
        crate::progress::step(1)?;
        let Some(g) = f.geometry.as_deref() else { continue };
        values.clear();
        values.extend(f.values().take(ds.fields.len()));
        values.resize(ds.fields.len(), crate::ValueRef::Null);
        let value = |i| values.get(i).copied().unwrap_or(crate::ValueRef::Null);
        let name = name_field.map_or_else(|| f.id.to_string().into(), |fi| value(fi).file_text());
        let description = match description_field.map(value) {
            Some(crate::ValueRef::Text(text)) => Some(text),
            _ => None,
        };
        let data = || ds.fields.iter().zip(values.iter().copied()).filter(|(_, v)| !v.is_null());
        // All the placemark's text is checked before any of it is written.
        if let Some(text) = description {
            check_xml(text, "KML", || feature_place(&ds.name, f.id, "description"))?;
        }
        for (fd, v) in data() {
            // Only text can hold what XML can't.
            if let crate::ValueRef::Text(text) = v {
                check_xml(text, "KML", || {
                    if fd.name == "description" && fd.ty == crate::FieldType::Text {
                        feature_place(&ds.name, f.id, "description")
                    } else {
                        feature_place(&ds.name, f.id, &format!("field '{}'", fd.name.escape_debug()))
                    }
                })?;
            }
            check_xml(&fd.name, "KML", || format!("{}, field name '{}'", ds.name, fd.name.escape_debug()))?;
        }
        check_xml(&name, "KML", || feature_place(&ds.name, f.id, "name"))?;
        out.write_all(b"<Placemark><name>")?;
        write_xml(out, &name, false)?;
        out.write_all(b"</name>")?;
        if let Some(text) = description {
            out.write_all(b"<description>")?;
            write_xml(out, text, false)?;
            out.write_all(b"</description>")?;
        }
        out.write_all(b"<ExtendedData>")?;
        for (fd, v) in data() {
            out.write_all(b"<Data name=\"")?;
            write_xml(out, &fd.name, true)?;
            // An opaque source id can look numeric, including ids accepted from malformed
            // XML ID attributes. Explicit string typing keeps its exact spelling on read.
            out.write_all(if kml_typed_string(fd) { b"\"><value xsi:type=\"xs:string\">".as_slice() } else { b"\"><value>".as_slice() })?;
            write_xml(out, &v.file_text(), false)?;
            out.write_all(b"</value></Data>")?;
        }
        if !std::mem::replace(named, true) {
            for (fd, _) in ds.fields.iter().zip(&values).filter(|(_, v)| v.is_null()) {
                out.write_all(b"<Data name=\"")?;
                write_xml(out, &fd.name, true)?;
                out.write_all(b"\"/>")?;
            }
        }
        out.write_all(b"</ExtendedData>")?;
        write_kml_geometry(out, g, f.heights())?;
        out.write_all(b"</Placemark>\n")?;
    }
    Ok(())
}

/// Ends the document. One without a placemark, where nothing has `named` the fields, names them in a
/// `Schema`: it has no `Data` for GDAL to leave out.
pub(crate) fn finish_kml(ds: &Dataset, named: bool, out: &mut impl Write) -> crate::Result<()> {
    if !named {
        out.write_all(b"<Schema id=\"fields\">")?;
        for field in &ds.fields {
            out.write_all(b"<SimpleField name=\"")?;
            write_xml(out, &field.name, true)?;
            out.write_all(b"\" type=\"string\"/>")?;
        }
        out.write_all(b"</Schema>\n")?;
    }
    out.write_all(b"</Document></kml>\n")?;
    Ok(())
}

/// A GPX track segment of `pts`.
fn write_gpx_segment(out: &mut impl Write, pts: &[Coord], z: Option<&[f64]>) -> crate::Result<()> {
    out.write_all(b"<trkseg>")?;
    for (i, c) in pts.iter().enumerate() {
        if i.is_multiple_of(4096) {
            crate::progress::check()?;
        }
        if let Some(z) = height(z, i) {
            write!(out, "<trkpt lat=\"{}\" lon=\"{}\"><ele>{z}</ele></trkpt>", c.y, c.x)?;
        } else {
            write!(out, "<trkpt lat=\"{}\" lon=\"{}\"/>", c.y, c.x)?;
        }
    }
    out.write_all(b"</trkseg>")?;
    Ok(())
}

/// A GPX waypoint named `name`, which [`check_xml`] has passed.
fn write_gpx_waypoint(out: &mut impl Write, c: &Coord, name: &str, z: Option<f64>) -> std::io::Result<()> {
    if let Some(z) = z {
        write!(out, "<wpt lat=\"{}\" lon=\"{}\"><ele>{z}</ele><name>", c.y, c.x)?;
    } else {
        write!(out, "<wpt lat=\"{}\" lon=\"{}\"><name>", c.y, c.x)?;
    }
    write_xml(out, name, false)?;
    out.write_all(b"</name></wpt>\n")
}

/// Polygon rings in storage order, with their heights. GPX writes the first ring of each polygon.
pub(crate) fn gpx_rings<'a>(
    polys: &'a [Vec<Vec<Coord>>],
    mut z: Option<&'a [f64]>,
) -> impl Iterator<Item = (bool, &'a [Coord], Option<&'a [f64]>)> {
    polys
        .iter()
        .flat_map(|rings| rings.iter().enumerate())
        .map(move |(i, ring)| (i == 0, ring.as_slice(), crate::io::next_heights(&mut z, ring.len())))
}

/// The start of a GPX track named `name`, which [`check_xml`] has passed.
fn write_gpx_track_start(out: &mut impl Write, name: &str) -> std::io::Result<()> {
    out.write_all(b"<trk><name>")?;
    write_xml(out, name, false)?;
    out.write_all(b"</name>")
}

/// A GPX file: points become waypoints, lines tracks (polygon outlines too).
/// A cancelled run ([`crate::progress`]) stops it with [`crate::DataError::Cancelled`].
pub fn to_gpx(ds: &Dataset, name_field: Option<usize>) -> crate::Result<String> {
    let mut out = Vec::new();
    write_gpx(ds, name_field, &mut out)?;
    text(out)
}

/// [`to_gpx`]'s document, written to `out` as it is made: GPX holds its waypoints before its
/// tracks, so the features are gone through for each, and no track waits in memory.
pub(crate) fn write_gpx(ds: &Dataset, name_field: Option<usize>, out: &mut impl Write) -> crate::Result<()> {
    write_gpx_of(ds, || Walk::held(ds).rows(None), name_field, out)
}

/// [`write_gpx`] of `ds`'s name with the features each call of `rows` walks, in
/// longitude/latitude.
pub(crate) fn write_gpx_of<'a, I: Iterator<Item = Row<'a>>>(
    ds: &Dataset,
    mut rows: impl FnMut() -> I,
    name_field: Option<usize>,
    out: &mut impl Write,
) -> crate::Result<()> {
    start_gpx(out)?;
    for tracks in [false, true] {
        write_gpx_rows(ds, rows(), name_field, tracks, out)?;
    }
    finish_gpx(out)
}

pub(crate) fn start_gpx(out: &mut impl Write) -> crate::Result<()> {
    out.write_all(
        b"<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<gpx version=\"1.1\" creator=\"RustGIS\" xmlns=\"http://www.topografix.com/GPX/1/1\">\n",
    )?;
    Ok(())
}

pub(crate) fn write_gpx_rows<'a>(
    ds: &Dataset,
    rows: impl Iterator<Item = Row<'a>>,
    name_field: Option<usize>,
    tracks: bool,
    out: &mut impl Write,
) -> crate::Result<()> {
    for f in rows {
        // Each feature counts once, in the first pass.
        if tracks {
            crate::progress::check()?;
        } else {
            crate::progress::step(1)?;
        }
        let Some(g) = f.geometry.as_deref() else { continue };
        // Waypoints in the first pass, tracks in the second: a feature the pass doesn't write
        // costs it no name.
        let written = match g {
            Geometry::Point(_) | Geometry::MultiPoint(_) => !tracks,
            Geometry::Line(_) | Geometry::Polygon(_) => tracks,
        };
        if !written {
            continue;
        }
        let name = name_field.map_or_else(|| f.id.to_string().into(), |fi| f.value(fi).file_text());
        check_xml(&name, "GPX", || feature_place(&ds.name, f.id, "name"))?;
        let mut z = f.heights();
        match g {
            Geometry::Point(c) if !tracks => write_gpx_waypoint(out, c, &name, height(z, 0))?,
            Geometry::MultiPoint(v) if !tracks => {
                for (i, c) in v.iter().enumerate() {
                    if i.is_multiple_of(4096) {
                        crate::progress::check()?;
                    }
                    write_gpx_waypoint(out, c, &name, height(z, i))?;
                }
            }
            Geometry::Line(parts) if tracks => {
                write_gpx_track_start(out, &name)?;
                for p in parts {
                    write_gpx_segment(out, p, crate::io::next_heights(&mut z, p.len()))?;
                }
                out.write_all(b"</trk>\n")?;
            }
            Geometry::Polygon(polys) if tracks => {
                write_gpx_track_start(out, &name)?;
                for (outer, ring, z) in gpx_rings(polys, z) {
                    if outer {
                        write_gpx_segment(out, ring, z)?;
                    }
                }
                out.write_all(b"</trk>\n")?;
            }
            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn finish_gpx(out: &mut impl Write) -> crate::Result<()> {
    out.write_all(b"</gpx>\n")?;
    Ok(())
}

/// Well-known text for a geometry.
pub fn wkt(g: &Geometry) -> String {
    let mut out = Vec::new();
    // A `Vec` takes every write, and the text is ASCII.
    let _ = write_wkt(&mut out, g, None);
    text(out).unwrap_or_default()
}

/// [`wkt`]'s text, written to `out`.
fn write_wkt<W: Write>(out: &mut W, g: &Geometry, zm: Option<&crate::Zm>) -> std::io::Result<()> {
    let (z, m) = zm.map_or((None, None), |zm| (zm.z(), zm.m()));
    let suffix = match (z.is_some(), m.is_some()) {
        (false, false) => "",
        (true, false) => " Z",
        (false, true) => " M",
        (true, true) => " ZM",
    };
    let mut vertex = 0;
    let mut coord = |out: &mut W, p: &Coord| {
        write!(out, "{} {}", p.x, p.y)?;
        for values in [z, m].into_iter().flatten() {
            let value = values.get(vertex).copied().unwrap_or(f64::NAN);
            write!(out, " {value}")?;
        }
        vertex += 1;
        Ok(())
    };
    /// Coordinates, comma-separated.
    fn list<W: Write>(out: &mut W, v: &[Coord], coord: &mut impl FnMut(&mut W, &Coord) -> std::io::Result<()>) -> std::io::Result<()> {
        for (i, p) in v.iter().enumerate() {
            if i > 0 {
                out.write_all(b", ")?;
            }
            coord(out, p)?;
        }
        Ok(())
    }
    /// Each ring's coordinates in parentheses, comma-separated.
    fn rings<W: Write>(
        out: &mut W,
        rs: &[Vec<Coord>],
        coord: &mut impl FnMut(&mut W, &Coord) -> std::io::Result<()>,
    ) -> std::io::Result<()> {
        for (i, r) in rs.iter().enumerate() {
            if i > 0 {
                out.write_all(b", ")?;
            }
            out.write_all(b"(")?;
            list(out, r, coord)?;
            out.write_all(b")")?;
        }
        Ok(())
    }
    match g {
        Geometry::Point(p) => {
            write!(out, "POINT{suffix} (")?;
            coord(out, p)?;
        }
        Geometry::MultiPoint(v) => {
            write!(out, "MULTIPOINT{suffix} (")?;
            for (i, p) in v.iter().enumerate() {
                if i > 0 {
                    out.write_all(b", ")?;
                }
                out.write_all(b"(")?;
                coord(out, p)?;
                out.write_all(b")")?;
            }
        }
        Geometry::Line(parts) if parts.len() == 1 => {
            write!(out, "LINESTRING{suffix} (")?;
            if let Some(p) = parts.first() {
                list(out, p, &mut coord)?;
            }
        }
        Geometry::Line(parts) => {
            write!(out, "MULTILINESTRING{suffix} (")?;
            rings(out, parts, &mut coord)?;
        }
        Geometry::Polygon(polys) => {
            if polys.len() == 1 {
                write!(out, "POLYGON{suffix} (")?;
                if let Some(rs) = polys.first() {
                    rings(out, rs, &mut coord)?;
                }
            } else {
                write!(out, "MULTIPOLYGON{suffix} (")?;
                for (i, rs) in polys.iter().enumerate() {
                    if i > 0 {
                        out.write_all(b", ")?;
                    }
                    out.write_all(b"(")?;
                    rings(out, rs, &mut coord)?;
                    out.write_all(b")")?;
                }
            }
        }
    }
    out.write_all(b")")
}

/// A sink that refuses a comma: whether [`write_wkt`] fails on it says whether a geometry's text
/// is quoted in a CSV cell, without making the text. Text without a comma is a coordinate at most.
struct NoComma;

impl Write for NoComma {
    /// Takes the bytes, or fails on a comma among them.
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        if bytes.contains(&b',') { Err(std::io::ErrorKind::InvalidData.into()) } else { Ok(bytes.len()) }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Decodes an encoded polyline (Google's algorithm; `precision` 5, or 6 as OSRM and Valhalla
/// can use) into longitude/latitude points.
pub fn decode_polyline(s: &str, precision: u32) -> Result<Vec<Coord>, String> {
    if !(1..=10).contains(&precision) {
        return Err("precision is 1 to 10 (usually 5 or 6)".into());
    }
    let factor = 10f64.powi(precision as i32);
    let mut bytes = s.trim().bytes().peekable();
    let mut next = || -> Result<Option<i64>, String> {
        if bytes.peek().is_none() {
            return Ok(None);
        }
        let (mut result, mut shift) = (0i64, 0u32);
        loop {
            let b = bytes.next().ok_or("the polyline ends in the middle of a number")?;
            if !(63..=126).contains(&b) {
                return Err(format!("'{}' isn't part of an encoded polyline", char::from(b)));
            }
            let chunk = i64::from(b - 63);
            if shift > 60 {
                return Err("a number in the polyline is too long".into());
            }
            result |= (chunk & 0x1f) << shift;
            shift += 5;
            if chunk < 0x20 {
                break;
            }
        }
        Ok(Some(if result & 1 == 1 { !(result >> 1) } else { result >> 1 }))
    };
    let (mut lat, mut lon) = (0i64, 0i64);
    let mut out = Vec::new();
    while let Some(dlat) = next()? {
        let dlon = next()?.ok_or("the polyline ends after a latitude")?;
        lat = lat.saturating_add(dlat);
        lon = lon.saturating_add(dlon);
        let (y, x) = (lat as f64 / factor, lon as f64 / factor);
        if !((-90.0..=90.0).contains(&y) && (-180.0..=180.0).contains(&x)) {
            return Err(format!(
                "the polyline leaves longitude/latitude ({x}, {y}): is its precision {}?",
                if precision == 5 { 6 } else { 5 }
            ));
        }
        out.push(Coord::new(x, y));
        if out.len() > MAX_WKT_COORDS {
            return Err("the polyline is too long".into());
        }
    }
    Ok(out)
}

/// The most coordinates one WKT geometry may hold.
const MAX_WKT_COORDS: usize = 5_000_000;

/// Reads well-known text (or EWKT, `SRID=2263;POINT (…)`): the geometry (`None` when empty) and
/// the SRID if one is given. Use [`parse_wkt_zm`] to retain the heights and measures.
/// A `GEOMETRYCOLLECTION` keeps its first non-empty member.
pub fn parse_wkt(text: &str) -> Result<(Option<Geometry>, Option<u32>), String> {
    parse_wkt_zm(text).map(|(g, srid, _)| (g.map(|shape| shape.into_parts().0), srid))
}

/// Losses from reading one WKT value.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct WktLosses {
    /// Whether any height or measure was left out.
    pub ordinates: bool,
    /// Nonempty collection members left out by the first-member reader.
    pub collection_members: usize,
}

/// [`parse_wkt`] with heights, measures and its losses.
pub fn parse_wkt_zm(text: &str) -> Result<(Option<Shape>, Option<u32>, WktLosses), String> {
    parse_wkt_mode(text, WktMode::FirstMember, |_| Ok(())).map(|read| (read.shape, read.srid, read.losses)).map_err(|error| match error {
        WktError::Invalid(error) => error,
        WktError::Workspace(error) => error.to_string(),
    })
}

/// Parsed WKT for tabular imports. Each collection kind is merged in source order.
pub(crate) struct WktRead {
    pub(crate) shape: Option<Shape>,
    pub(crate) srid: Option<u32>,
    pub(crate) losses: WktLosses,
    pub(crate) curved: bool,
    pub(crate) ordinates_by_kind: [bool; 3],
    pub(crate) additional: Vec<Shape>,
}

enum WktMode {
    FirstMember,
    SplitByKind,
}

pub(crate) enum WktError {
    Invalid(String),
    Workspace(crate::DataError),
}

impl From<&str> for WktError {
    fn from(error: &str) -> Self {
        Self::Invalid(error.into())
    }
}

impl From<String> for WktError {
    fn from(error: String) -> Self {
        Self::Invalid(error)
    }
}

/// Builds the geometry from borrowed text, checking each geometry allocation.
pub(crate) fn parse_wkt_checked(text: &str, check: impl Fn(usize) -> crate::Result<()>) -> Result<WktRead, WktError> {
    parse_wkt_mode(text, WktMode::SplitByKind, check)
}

fn parse_wkt_mode(text: &str, mode: WktMode, check: impl Fn(usize) -> crate::Result<()>) -> Result<WktRead, WktError> {
    let text = text.trim();
    let (srid, body) = if text.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("SRID=")) {
        let (s, rest) = text.split_once(';').ok_or("an SRID= without the ';' before its geometry")?;
        (Some(s.get(5..).unwrap_or("").trim().parse::<u32>().map_err(|_| "a bad SRID".to_string())?), rest)
    } else {
        (None, text)
    };
    let mut lexer = WktLexer { rest: body, count: 0, stop: None };
    let lookahead = lexer.next();
    let workspace = WktWorkspace { check: &check, held: 0 };
    let mut p = WktParser {
        lexer,
        lookahead,
        coords: 0,
        retained: 0,
        z: Vec::new(),
        m: Vec::new(),
        dim: WktDimension::Inferred,
        discarding: false,
        current_infinite: false,
        losses: WktLosses::default(),
        curved: false,
        ordinates_by_kind: [false; 3],
        groups: matches!(mode, WktMode::SplitByKind).then(Default::default),
        workspace,
    };
    let error = match p.geometry(0) {
        Ok(g) if p.lookahead.is_none() && p.lexer.stop.is_none() => {
            let shape = g.map(|g| p.shape(g)).transpose()?;
            if let Some(ref shape) = shape
                && p.current_infinite
                && let Some(slot) = crate::source::split::KINDS.iter().position(|&k| k == shape.geometry().kind())
                && let Some(lost) = p.ordinates_by_kind.get_mut(slot)
            {
                *lost = true;
            }
            let mut others = Vec::new();
            let mut first = shape;
            if let Some(groups) = p.groups.take() {
                use crate::columns::CellBytes;
                for parts in groups {
                    if parts.len() > 1 {
                        // The merged shape and the member vectors can coexist during the merge.
                        let bytes = parts.iter().map(|s| s.heap_bytes(&crate::memory::allocation_block)).sum::<usize>();
                        (p.workspace.check)(p.workspace.held.saturating_add(bytes.saturating_mul(2))).map_err(WktError::Workspace)?;
                    }
                    if let Some(joined) = crate::io::merge_shapes(parts).map_err(WktError::Workspace)? {
                        if first.is_none() {
                            first = Some(joined);
                        } else {
                            p.workspace.reserve_one(&mut others, 2)?;
                            others.push(joined);
                        }
                    }
                }
            }
            return Ok(WktRead {
                shape: first,
                srid,
                curved: p.curved,
                losses: p.losses,
                ordinates_by_kind: p.ordinates_by_kind,
                additional: others,
            });
        }
        Ok(_) => WktError::from("text after the geometry"),
        Err(error) => error,
    };
    if matches!(error, WktError::Workspace(crate::DataError::Cancelled)) {
        return Err(error);
    }
    // A malformed token makes the row skippable, including after an allocation failed. Finish
    // the lexical check on error, with the partial geometry already dropped.
    while p.lexer.next().is_some() {}
    let Some(stop) = p.lexer.stop else { return Err(error) };
    drop(error);
    Err(match stop {
        WktLexStop::BadNumber(lexeme) => {
            check(wkt_slots::<u8>(lexeme.len().saturating_add(32).saturating_mul(2))).map_err(WktError::Workspace)?;
            format!("a bad number '{lexeme}'").into()
        }
        WktLexStop::Unexpected(c) => format!("an unexpected '{c}'").into(),
        WktLexStop::Cancelled => WktError::Workspace(crate::DataError::Cancelled),
    })
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum WktTok<'a> {
    Word(&'a str),
    Num(f64),
    Open,
    Close,
    Comma,
}

struct WktWorkspace<'a> {
    check: &'a dyn Fn(usize) -> crate::Result<()>,
    held: usize,
}

impl WktWorkspace<'_> {
    fn add(&mut self, bytes: usize) -> Result<(), WktError> {
        let held = self.held.saturating_add(bytes);
        (self.check)(held).map_err(WktError::Workspace)?;
        self.held = held;
        Ok(())
    }

    fn reserve_one<T>(&mut self, out: &mut Vec<T>, initial: usize) -> Result<(), WktError> {
        if out.len() == out.capacity() {
            let old = out.capacity();
            let cap = old.saturating_mul(2).max(initial);
            self.add(wkt_slots::<T>(cap))?;
            out.try_reserve_exact(cap - old).map_err(|_| WktError::Workspace(crate::io::no_memory_for("WKT")))?;
            self.held = self.held.saturating_sub(wkt_slots::<T>(old));
        }
        Ok(())
    }
}

fn wkt_slots<T>(capacity: usize) -> usize {
    crate::memory::allocation_block(capacity.saturating_mul(size_of::<T>()))
}

enum WktLexStop<'a> {
    BadNumber(&'a str),
    Unexpected(char),
    Cancelled,
}

struct WktLexer<'a> {
    rest: &'a str,
    count: usize,
    stop: Option<WktLexStop<'a>>,
}

impl<'a> WktLexer<'a> {
    /// Numeric and word tokens are ASCII. Decode a character only for Unicode whitespace or an
    /// unexpected character. The character whitespace rule also includes vertical tab.
    fn next(&mut self) -> Option<WktTok<'a>> {
        let start = self.rest.bytes().position(|b| !b.is_ascii_whitespace() && b != b'\x0b')?;
        let mut text = self.rest.get(start..)?;
        let first = *text.as_bytes().first()?;
        let c = if first.is_ascii() {
            char::from(first)
        } else {
            let (start, c) = text.char_indices().find(|(_, c)| !c.is_whitespace())?;
            text = text.get(start..)?;
            c
        };
        self.count += 1;
        if self.count.is_multiple_of(4096) && crate::progress::check().is_err() {
            return self.fail(WktLexStop::Cancelled);
        }
        let mut end = c.len_utf8();
        let token = match c {
            '(' | '[' => WktTok::Open,
            ')' | ']' => WktTok::Close,
            ',' => WktTok::Comma,
            c if c.is_ascii_alphabetic() => {
                while text.as_bytes().get(end).is_some_and(u8::is_ascii_alphabetic) {
                    end += 1;
                }
                let word = text.get(..end)?;
                if word.eq_ignore_ascii_case("NaN") { WktTok::Num(f64::NAN) } else { WktTok::Word(word) }
            }
            c if c.is_ascii_digit() || matches!(c, '-' | '+' | '.') => {
                while text.as_bytes().get(end).is_some_and(|&b| b.is_ascii_digit() || matches!(b, b'-' | b'+' | b'.' | b'e' | b'E')) {
                    end += 1;
                }
                let lexeme = text.get(..end)?;
                match lexeme.parse() {
                    Ok(n) => WktTok::Num(n),
                    Err(_) => return self.fail(WktLexStop::BadNumber(lexeme)),
                }
            }
            c => return self.fail(WktLexStop::Unexpected(c)),
        };
        self.rest = text.get(end..)?;
        Some(token)
    }

    fn fail(&mut self, stop: WktLexStop<'a>) -> Option<WktTok<'a>> {
        self.rest = "";
        self.stop = Some(stop);
        None
    }
}

#[derive(Clone, Copy)]
enum WktDimension {
    Inferred,
    Z,
    M,
    Zm,
}

impl WktDimension {
    fn from_tag(word: &str) -> Option<Self> {
        if word.eq_ignore_ascii_case("Z") {
            Some(Self::Z)
        } else if word.eq_ignore_ascii_case("M") {
            Some(Self::M)
        } else if word.eq_ignore_ascii_case("ZM") {
            Some(Self::Zm)
        } else {
            None
        }
    }
}

struct WktParser<'a> {
    workspace: WktWorkspace<'a>,
    lexer: WktLexer<'a>,
    lookahead: Option<WktTok<'a>>,
    coords: usize,
    retained: usize,
    z: Vec<f64>,
    m: Vec<f64>,
    dim: WktDimension,
    /// True while parsing discarded collection members in first-member mode, so their ordinates
    /// are counted without allocating or padding the retained vectors.
    discarding: bool,
    /// Whether the geometry currently being parsed had an infinite Z or M ordinate.
    current_infinite: bool,
    losses: WktLosses,
    curved: bool,
    ordinates_by_kind: [bool; 3],
    /// Members grouped by kind for a tabular import.
    groups: Option<[Vec<Shape>; 3]>,
}

impl<'a> WktParser<'a> {
    fn advance(&mut self) {
        self.lookahead = self.lexer.next();
    }

    fn next(&mut self) -> Option<WktTok<'a>> {
        let token = self.lookahead?;
        self.advance();
        Some(token)
    }

    fn expect(&mut self, t: WktTok<'a>) -> Result<(), WktError> {
        if self.next() == Some(t) { Ok(()) } else { Err(format!("expected {t:?}").into()) }
    }

    /// `x y [z [m]]`.
    fn vertex(&mut self) -> Result<Vertex, WktError> {
        const BAD_COORD: &str = "a coordinate needs two to four numbers";
        let Some(WktTok::Num(x)) = self.next() else { return Err(BAD_COORD.into()) };
        let Some(WktTok::Num(y)) = self.next() else { return Err(BAD_COORD.into()) };
        let mut ordinate = || {
            if let Some(WktTok::Num(value)) = self.lookahead {
                self.advance();
                Some(value)
            } else {
                None
            }
        };
        let third = ordinate();
        let fourth = ordinate();
        if matches!(self.lookahead, Some(WktTok::Num(_))) || !x.is_finite() || !y.is_finite() {
            return Err(BAD_COORD.into());
        }
        let (z, m) = match self.dim {
            WktDimension::M if fourth.is_none() => (None, third),
            WktDimension::Z if fourth.is_none() => (third, None),
            WktDimension::M | WktDimension::Z => return Err("too many ordinates for the geometry's dimension".into()),
            WktDimension::Zm | WktDimension::Inferred => (third, fourth),
        };
        Ok(Vertex { at: Coord::new(x, y), z, m })
    }

    fn coord(&mut self) -> Result<Coord, WktError> {
        let vertex = self.vertex()?;
        self.count_and_store_vertex(vertex)
    }

    // Count the generated vertices too, before growing any of the ordinate arrays.
    fn count_and_store_vertex(&mut self, Vertex { at, z, m }: Vertex) -> Result<Coord, WktError> {
        self.coords += 1;
        if self.coords > MAX_WKT_COORDS {
            return Err("too many coordinates".into());
        }
        if self.coords.is_multiple_of(4096) {
            crate::progress::check().map_err(WktError::Workspace)?;
        }
        if self.discarding {
            self.losses.ordinates |= z.is_some_and(|v| !v.is_nan()) || m.is_some_and(|v| !v.is_nan());
        } else {
            let infinite = z.is_some_and(f64::is_infinite) || m.is_some_and(f64::is_infinite);
            self.losses.ordinates |= infinite;
            self.current_infinite |= infinite;
            Self::save_ordinate(&mut self.workspace, &mut self.z, self.retained, z)?;
            Self::save_ordinate(&mut self.workspace, &mut self.m, self.retained, m)?;
            self.retained += 1;
        }
        Ok(at)
    }

    fn save_ordinate(
        workspace: &mut WktWorkspace<'_>,
        values: &mut Vec<f64>,
        retained: usize,
        ordinate: Option<f64>,
    ) -> Result<(), WktError> {
        if values.is_empty() && ordinate.is_none() {
            return Ok(());
        }
        if values.is_empty() && retained > 0 {
            workspace.reserve_one(values, retained.saturating_add(1))?;
            values.resize(retained, f64::NAN);
        }
        workspace.reserve_one(values, 4)?;
        values.push(ordinate.filter(|v| v.is_finite()).unwrap_or(f64::NAN));
        Ok(())
    }

    fn shape(&mut self, geometry: Geometry) -> Result<Shape, WktError> {
        let (mut z, m) = (std::mem::take(&mut self.z), std::mem::take(&mut self.m));
        let (has_z, has_m) = (!z.is_empty(), !m.is_empty());
        if !(has_z || has_m) {
            return Ok(Shape::flat(geometry));
        }
        if has_z && has_m {
            let length = z.len().saturating_add(m.len());
            self.workspace.add(wkt_slots::<f64>(length))?;
            z.try_reserve_exact(m.len()).map_err(|_| WktError::Workspace(crate::io::no_memory_for("WKT heights and measures")))?;
            z.extend(m);
        } else if has_m {
            z = m;
        }
        // `Zm::of_list` stores up to two values inline and shrinks larger over-allocated vectors
        // into a boxed slice, which briefly holds both buffers.
        if z.capacity() > z.len() && z.len() > 2 {
            self.workspace.add(wkt_slots::<f64>(z.len()))?;
        }
        // Charge the boxed `Tall` entry before allocating it.
        self.workspace.add(Shape::tall_bytes(&crate::memory::allocation_block))?;
        let zm = Zm::of_list(z, has_z, has_m).ok_or("invalid WKT ordinates")?;
        Shape::try_with_zm(geometry, zm)
            .map_err(|_| WktError::Workspace(crate::io::no_memory_for("WKT heights and measures")))?
            .ok_or_else(|| WktError::from("invalid WKT ordinates"))
    }

    /// `( a, b, … )`, each item read by `item`.
    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T, WktError>) -> Result<Vec<T>, WktError> {
        self.expect(WktTok::Open)?;
        let first = item(self)?;
        let mut out = self.singleton(first)?;
        loop {
            match self.next() {
                Some(WktTok::Comma) => {
                    let value = item(self)?;
                    self.workspace.reserve_one(&mut out, 4)?;
                    out.push(value);
                }
                Some(WktTok::Close) => return Ok(out),
                _ => return Err("expected ',' or ')'".into()),
            }
        }
    }

    fn singleton<T>(&mut self, value: T) -> Result<Vec<T>, WktError> {
        let mut out = Vec::new();
        self.workspace.reserve_one(&mut out, 1)?;
        out.push(value);
        Ok(out)
    }

    fn coords(&mut self) -> Result<Vec<Coord>, WktError> {
        self.list(Self::coord)
    }

    fn rings(&mut self) -> Result<Vec<Vec<Coord>>, WktError> {
        self.list(Self::coords)
    }

    /// Whether the next word is `EMPTY` (taken if so).
    fn empty(&mut self) -> bool {
        if matches!(self.lookahead, Some(WktTok::Word(w)) if w.eq_ignore_ascii_case("EMPTY")) {
            self.advance();
            true
        } else {
            false
        }
    }

    /// Parses a geometry and its nested collection members: in `FirstMember` mode keeps the first
    /// non-empty member and counts later ones as lost; in `SplitByKind` mode groups every member
    /// by geometry kind.
    fn geometry(&mut self, depth: usize) -> Result<Option<Geometry>, WktError> {
        if depth > 8 {
            return Err("geometry collections nested too deep".into());
        }
        let inherited = self.dim;
        let kind = self.kind()?;
        let result = self.geometry_body(kind, depth);
        self.dim = inherited;
        result
    }

    fn kind(&mut self) -> Result<&'a str, WktError> {
        let Some(WktTok::Word(kind)) = self.next() else { return Err("expected a geometry type".into()) };
        let (kind, suffix) = if let Some(base) = kind.strip_suffix(['M', 'm']) {
            match base.strip_suffix(['Z', 'z']) {
                Some(base) => (base, Some(WktDimension::Zm)),
                None => (base, Some(WktDimension::M)),
            }
        } else {
            kind.strip_suffix(['Z', 'z']).map_or((kind, None), |base| (base, Some(WktDimension::Z)))
        };
        let tag = match self.lookahead {
            Some(WktTok::Word(word)) => WktDimension::from_tag(word),
            _ => None,
        };
        if tag.is_some() {
            self.advance();
        }
        self.dim = tag.or(suffix).unwrap_or(self.dim);
        Ok(kind)
    }

    /// A named member can override its parent's dimension. Bare lists inherit it.
    fn member<T>(&mut self, bare: &str, read: impl FnOnce(&mut Self, &str) -> Result<T, WktError>) -> Result<T, WktError> {
        let inherited = self.dim;
        let kind = if self.lookahead == Some(WktTok::Open) { bare } else { self.kind()? };
        let value = read(self, kind)?;
        self.dim = inherited;
        Ok(value)
    }

    fn push_vertex(&mut self, line: &mut Vec<Coord>, vertex: Vertex) -> Result<(), WktError> {
        if !vertex.at.x.is_finite() || !vertex.at.y.is_finite() {
            return Err("invalid point on a curve".into());
        }
        let point = self.count_and_store_vertex(vertex)?;
        self.workspace.reserve_one(line, 4)?;
        line.push(point);
        Ok(())
    }

    /// Append one line or circular string directly to its compound curve. As in WKB, an
    /// arc shares its last point with the next, and a join can carry two different heights.
    fn segment(&mut self, kind: &str, line: &mut Vec<Coord>, last: Option<Vertex>) -> Result<Vertex, WktError> {
        let circular = kind.eq_ignore_ascii_case("CIRCULARSTRING");
        if !circular && !kind.eq_ignore_ascii_case("LINESTRING") {
            return Err("expected a line or circular string".into());
        }
        self.expect(WktTok::Open)?;
        let mut from = self.vertex()?;
        if from.starts_part(last).ok_or("disconnected compound curve")? {
            self.push_vertex(line, from)?;
        }
        loop {
            self.expect(WktTok::Comma)?;
            let next = self.vertex()?;
            if circular {
                self.expect(WktTok::Comma)?;
                let to = self.vertex()?;
                for part in arc(from, next, to).ok_or("invalid circular arc")? {
                    self.curved |= part.sweep != 0.0;
                    for vertex in part.vertices() {
                        self.push_vertex(line, vertex)?;
                    }
                }
                from = to;
            } else {
                self.push_vertex(line, next)?;
                from = next;
            }
            if self.lookahead == Some(WktTok::Close) {
                self.advance();
                return Ok(from);
            }
        }
    }

    fn curve(&mut self, kind: &str) -> Result<Vec<Coord>, WktError> {
        let mut line = Vec::new();
        if kind.eq_ignore_ascii_case("COMPOUNDCURVE") {
            self.expect(WktTok::Open)?;
            let mut last = None;
            loop {
                last = Some(self.member("LINESTRING", |p, k| p.segment(k, &mut line, last))?);
                match self.next() {
                    Some(WktTok::Close) => break,
                    Some(WktTok::Comma) => {}
                    _ => return Err("expected ',' or ')'".into()),
                }
            }
        } else {
            self.segment(kind, &mut line, None)?;
        }
        Ok(line)
    }

    fn curves(&mut self) -> Result<Vec<Vec<Coord>>, WktError> {
        self.list(|p| p.member("LINESTRING", Self::curve))
    }

    fn surface(&mut self, kind: &str) -> Result<Vec<Vec<Coord>>, WktError> {
        if kind.eq_ignore_ascii_case("CURVEPOLYGON") {
            self.curves()
        } else if kind.eq_ignore_ascii_case("POLYGON") {
            self.rings()
        } else {
            Err("expected a polygon or curve polygon".into())
        }
    }

    fn geometry_body(&mut self, kind: &str, depth: usize) -> Result<Option<Geometry>, WktError> {
        if self.empty() {
            return Ok(None);
        }
        Ok(Some(match kind {
            kind if kind.eq_ignore_ascii_case("POINT") => {
                self.expect(WktTok::Open)?;
                let c = self.coord()?;
                self.expect(WktTok::Close)?;
                Geometry::Point(c)
            }
            // Points with or without their own parentheses.
            kind if kind.eq_ignore_ascii_case("MULTIPOINT") => Geometry::MultiPoint(self.list(|p| {
                if p.lookahead == Some(WktTok::Open) {
                    p.advance();
                    let c = p.coord()?;
                    p.expect(WktTok::Close)?;
                    Ok(c)
                } else {
                    p.coord()
                }
            })?),
            kind if kind.eq_ignore_ascii_case("LINESTRING") => {
                let coords = self.coords()?;
                Geometry::Line(self.singleton(coords)?)
            }
            kind if kind.eq_ignore_ascii_case("MULTILINESTRING") => Geometry::Line(self.rings()?),
            kind if kind.eq_ignore_ascii_case("POLYGON") => {
                let rings = self.rings()?;
                Geometry::Polygon(self.singleton(rings)?)
            }
            kind if kind.eq_ignore_ascii_case("MULTIPOLYGON") => Geometry::Polygon(self.list(Self::rings)?),
            // Only tabular imports report the approximation to the reader.
            kind if self.groups.is_some()
                && (kind.eq_ignore_ascii_case("CIRCULARSTRING") || kind.eq_ignore_ascii_case("COMPOUNDCURVE")) =>
            {
                let line = self.curve(kind)?;
                Geometry::Line(self.singleton(line)?)
            }
            kind if self.groups.is_some() && kind.eq_ignore_ascii_case("MULTICURVE") => Geometry::Line(self.curves()?),
            kind if self.groups.is_some() && kind.eq_ignore_ascii_case("CURVEPOLYGON") => {
                let rings = self.curves()?;
                Geometry::Polygon(self.singleton(rings)?)
            }
            kind if self.groups.is_some() && kind.eq_ignore_ascii_case("MULTISURFACE") => {
                Geometry::Polygon(self.list(|p| p.member("POLYGON", Self::surface))?)
            }
            kind if kind.eq_ignore_ascii_case("GEOMETRYCOLLECTION") => {
                self.expect(WktTok::Open)?;
                let mut first = None;
                let was_discarding = self.discarding;
                let result = loop {
                    if self.groups.is_none() && (was_discarding || first.is_some()) {
                        self.discarding = true;
                    }
                    let retained = self.retained;
                    if self.groups.is_some() {
                        self.current_infinite = false;
                    }
                    let member = match self.geometry(depth + 1) {
                        Ok(member) => member,
                        Err(error) => break Err(error),
                    };
                    if self.groups.is_some() {
                        if let Some(member) = member {
                            let member = match self.shape(member) {
                                Ok(member) => member,
                                Err(error) => break Err(error),
                            };
                            self.retained = retained;
                            let kind = member.geometry().kind();
                            let Some(slot) = crate::source::split::KINDS.iter().position(|&k| k == kind) else {
                                break Err("collection member has no geometry type".into());
                            };
                            if let Some(lost) = self.ordinates_by_kind.get_mut(slot) {
                                *lost |= std::mem::take(&mut self.current_infinite);
                            }
                            let Some(group) = self.groups.as_mut().and_then(|groups| groups.get_mut(slot)) else {
                                break Err("collection member has no geometry type".into());
                            };
                            if let Err(error) = self.workspace.reserve_one(group, 2) {
                                break Err(error);
                            }
                            group.push(member);
                        }
                    } else if !self.discarding {
                        first = member;
                    } else if let Some(member) = member {
                        use crate::columns::CellBytes;
                        self.losses.collection_members += 1;
                        self.workspace.held = self.workspace.held.saturating_sub(member.heap_bytes(&crate::memory::allocation_block));
                    }
                    match self.next() {
                        Some(WktTok::Comma) => {}
                        Some(WktTok::Close) => break Ok(first),
                        _ => break Err("expected ',' or ')'".into()),
                    }
                };
                self.discarding = was_discarding;
                return result;
            }
            other => {
                self.workspace.add(wkt_slots::<u8>(other.len().saturating_add(32).saturating_mul(2)))?;
                self.workspace.add(wkt_slots::<u8>(other.len()))?;
                let other = other.to_ascii_uppercase();
                return Err(format!("'{other}' geometries aren't read").into());
            }
        }))
    }
}

/// What goes before a [`to_wkt_csv`] field name: `'` before a name starting like a formula, so
/// spreadsheets show it rather than run it, else nothing. The same guard as plain CSV's.
pub(crate) fn wkt_csv_guard(s: &str) -> &'static str {
    if crate::io::csv_needs_guard(s) { "'" } else { "" }
}

/// One CSV cell of `text`, `guard` before it: quoted when the text holds a comma, a quote or a
/// line break, its quotes doubled, as the `csv` crate writes a field of a record with others.
pub(crate) fn write_csv_cell(out: &mut (impl Write + ?Sized), guard: &str, text: &str) -> std::io::Result<()> {
    let quote: &[u8] = if text.contains([',', '"', '\n', '\r']) { b"\"" } else { b"" };
    out.write_all(quote)?;
    out.write_all(guard.as_bytes())?;
    if quote.is_empty() {
        write_pieces(out, text.as_bytes())?;
    } else {
        for (i, part) in text.split('"').enumerate() {
            if i > 0 {
                out.write_all(b"\"\"")?;
            }
            write_pieces(out, part.as_bytes())?;
        }
    }
    out.write_all(quote)
}

/// CSV with a `wkt` geometry column and every attribute; cancellable between features.
pub fn to_wkt_csv(ds: &Dataset) -> crate::Result<String> {
    let mut out = Vec::new();
    write_wkt_csv(ds, &mut out)?;
    text(out)
}

/// [`to_wkt_csv`]'s text, written to `out` as it is made. Field names and text cells that start
/// like a spreadsheet formula take an apostrophe, as in plain CSV.
pub(crate) fn write_wkt_csv(ds: &Dataset, out: &mut impl Write) -> crate::Result<()> {
    write_wkt_csv_of(ds, Walk::held(ds).rows(None), out)
}

/// [`write_wkt_csv`] of `ds`'s fields with `rows`.
pub(crate) fn write_wkt_csv_of<'a>(ds: &Dataset, rows: impl Iterator<Item = Row<'a>>, out: &mut impl Write) -> crate::Result<()> {
    /// A comma, then `text` as a CSV cell with `guard` before it.
    fn cell(out: &mut impl Write, guard: &str, text: &str) -> std::io::Result<()> {
        out.write_all(b",")?;
        write_csv_cell(out, guard, text)
    }
    out.write_all(b"wkt")?;
    for f in &ds.fields {
        cell(out, wkt_csv_guard(&f.name), &f.name)?;
    }
    out.write_all(b"\n")?;
    for f in rows {
        crate::progress::step(1)?;
        if let Some(g) = f.geometry.as_deref() {
            // As `write_csv_cell` would: WKT holds no quote or line break and starts like no
            // formula, so its cell is quoted for a comma alone, with nothing in it to escape.
            let quote: &[u8] = if write_wkt(&mut NoComma, g, None).is_err() { b"\"" } else { b"" };
            out.write_all(quote)?;
            write_wkt(out, g, f.zm().as_deref())?;
            out.write_all(quote)?;
        }
        for v in f.values() {
            let (guard, text) = crate::io::csv_cell(v);
            cell(out, guard, &text)?;
        }
        out.write_all(b"\n")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Field, FieldType, GeometryType, Value};

    #[test]
    fn wkt_reads_a_line_with_room_for_coordinates_only() {
        let text = format!("LINESTRING ({}127 0)", "0 0, ".repeat(127));
        let check = |bytes| {
            if bytes > 4096 { Err(crate::DataError::Format("test budget".into())) } else { Ok(()) }
        };
        let parsed = parse_wkt_checked(&text, check);
        assert!(
            matches!(parsed, Ok(WktRead { shape: Some(shape), srid: None, curved: false, losses: WktLosses { ordinates: false, collection_members: 0 }, ordinates_by_kind: [false, false, false], additional })
            if additional.is_empty() && matches!(shape.geometry(), Geometry::Line(parts)
                if parts.len() == 1 && parts[0].len() == 128 && parts[0][127] == Coord::new(127.0, 0.0)))
        );
    }

    #[test]
    fn first_member_discarded_ordinates_do_not_pad_retained_prefix() {
        let mut text = format!("GEOMETRYCOLLECTION (LINESTRING ({}4095 0)", "0 0, ".repeat(4095));
        for _ in 0..2048 {
            text.push_str(", POINT Z (1 2 3)");
        }
        text.push(')');
        // Only the 4096 XY vertices (64 KiB) plus parser overhead fit; padding a 4096-element Z
        // vector would exceed this budget and repeat across discarded members.
        let check = |bytes| {
            if bytes > 160 * 1024 { Err(crate::DataError::Format("test budget".into())) } else { Ok(()) }
        };
        let Ok(parsed) = parse_wkt_mode(&text, WktMode::FirstMember, check) else {
            panic!("expected discarded ordinates to stay within the budget");
        };
        let shape = parsed.shape.unwrap();
        assert!(shape.zm().is_none());
        assert_eq!(parsed.losses, WktLosses { ordinates: true, collection_members: 2048 });

        let nan_discard = "GEOMETRYCOLLECTION (POINT (1 2), GEOMETRYCOLLECTION (POINT Z (3 4 NaN), POINT EMPTY))";
        let (shape, _, losses) = parse_wkt_zm(nan_discard).unwrap();
        assert!(shape.unwrap().zm().is_none());
        assert_eq!(losses, WktLosses { ordinates: false, collection_members: 1 });
    }

    #[test]
    fn malformed_wkt_stays_invalid_when_coordinates_exceed_the_budget() {
        let prefix = "0 0, ".repeat(64);
        let valid = format!("LINESTRING ({prefix}1e+2 -2E-1)");
        let invalid = format!("LINESTRING ({prefix}1e+ -2E-1)");
        let check = |bytes| {
            if bytes > 256 { Err(crate::DataError::Format("test budget".into())) } else { Ok(()) }
        };
        assert!(matches!(parse_wkt_checked(&valid, check), Err(WktError::Workspace(_))));
        assert!(matches!(parse_wkt_checked(&invalid, check), Err(WktError::Invalid(error)) if error == "a bad number '1e+'"));
    }

    #[test]
    fn wkt_cursor_keeps_whitespace_and_dimension_syntax() {
        let text = "sRiD=4326;pOiNtZm [\u{2002}+.5\x0b-2E-1 3 4]";
        let Ok(WktRead {
            shape: Some(shape),
            srid: Some(4326),
            curved: false,
            losses: WktLosses { ordinates: false, collection_members: 0 },
            ordinates_by_kind: [false, false, false],
            additional: others,
        }) = parse_wkt_checked(text, |_| Ok(()))
        else {
            panic!("expected the typed point and its SRID");
        };
        assert!(others.is_empty());
        assert_eq!(shape.geometry(), &Geometry::Point(Coord::new(0.5, -0.2)));
        let zm = shape.zm().unwrap();
        assert_eq!(zm.z(), Some([3.0].as_slice()));
        assert_eq!(zm.m(), Some([4.0].as_slice()));
        let trailing = "POINT (1 2) extra 1e+";
        assert_eq!(parse_wkt(trailing), Err("a bad number '1e+'".into()));
        assert_eq!(parse_wkt("POINT Z (1 2 3 4)"), Err("too many ordinates for the geometry's dimension".into()));
        assert_eq!(parse_wkt("POINT M (1 2 3 4)"), Err("too many ordinates for the geometry's dimension".into()));
    }

    #[test]
    fn wkt_stops_for_cancel_during_a_long_shape() {
        let text = format!("LINESTRING ({}1 1)", "0 0, ".repeat(2000));
        let _cancel = crate::progress::also_stop_when(std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)));
        assert!(matches!(parse_wkt_checked(&text, |_| Ok(())), Err(WktError::Workspace(crate::DataError::Cancelled))));
    }

    #[test]
    fn encoded_polylines() {
        // Google's example.
        let pts = decode_polyline("_p~iF~ps|U_ulLnnqC_mqNvxq`@", 5).unwrap();
        let want = [(-120.2, 38.5), (-120.95, 40.7), (-126.453, 43.252)];
        assert_eq!(pts.len(), 3);
        for (p, (x, y)) in pts.iter().zip(want) {
            assert!((p.x - x).abs() < 1e-9 && (p.y - y).abs() < 1e-9, "{p:?}");
        }
        // Precision 6 of the same text is a tenth of the size.
        let six = decode_polyline("_p~iF~ps|U", 6).unwrap();
        assert!((six[0].y - 3.85).abs() < 1e-9);
        assert!(decode_polyline("_p~iF", 5).is_err(), "a latitude without a longitude");
        assert!(decode_polyline("_p~iF~ps|U ", 5).is_ok(), "trailing space");
        assert!(decode_polyline("_p~i", 5).is_err(), "cut in a number");
        assert!(decode_polyline("abc def", 5).is_err());
        assert!(decode_polyline("~~~~~~~~~~~~~~~~~~~~~~~~~~~~~~", 5).is_err());
        assert!(decode_polyline("_p~iF~ps|U", 0).is_err());
        assert_eq!(decode_polyline("", 5).unwrap(), Vec::<Coord>::new());
    }

    #[test]
    fn writes_kml_gpx_wkt() {
        let mut ds = Dataset::new("t", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        ds.push(Some(Geometry::Point(Coord::new(2.35, 48.85))), vec![Value::Text("Paris & co".into())]);
        let k = to_kml(&ds, Some(0)).unwrap();
        assert!(k.contains("<name>Paris &amp; co</name>") && k.contains("<coordinates>2.35,48.85</coordinates>"));
        let g = to_gpx(&ds, Some(0)).unwrap();
        assert!(g.contains("<wpt lat=\"48.85\" lon=\"2.35\">"));
        assert_eq!(wkt(&Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]])), "LINESTRING (0 0, 1 1)");
        assert!(to_wkt_csv(&ds).unwrap().starts_with("wkt,name\nPOINT (2.35 48.85),Paris & co"));
    }

    /// Numbers are written in full and a null name as nothing, not as they're shown (rounded to
    /// 6 decimals, `<Null>`).
    #[test]
    fn kml_gpx_and_wkt_csv_write_values_as_stored() {
        let fields = vec![Field::new("name", FieldType::Text), Field::new("v", FieldType::Double)];
        let mut ds = Dataset::new("t", GeometryType::Point, fields);
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Null, Value::Float(0.1234567891)]);
        ds.push(Some(Geometry::Point(Coord::new(3.0, 4.0))), vec![Value::Text("B".into()), Value::Float(1e-9)]);
        let k = to_kml(&ds, Some(0)).unwrap();
        assert!(k.contains("<value>0.1234567891</value>") && k.contains("<value>0.000000001</value>"), "{k}");
        assert!(k.contains("<Placemark><name></name>") && !k.contains("Null"), "{k}");
        let g = to_gpx(&ds, Some(0)).unwrap();
        assert!(g.contains("<name></name>") && g.contains("<name>B</name>") && !g.contains("Null"), "{g}");
        // Named by a number: in full too.
        let mut numbered = Dataset::new("n", GeometryType::Point, vec![Field::new("id", FieldType::Double)]);
        numbered.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Float(0.1234567891)]);
        assert!(to_kml(&numbered, Some(0)).unwrap().contains("<name>0.1234567891</name>"));
        assert!(to_gpx(&numbered, Some(0)).unwrap().contains("<name>0.1234567891</name>"));
        let c = to_wkt_csv(&ds).unwrap();
        assert!(c.contains("POINT (1 2),,0.1234567891\n") && c.contains(",B,0.000000001\n"), "{c}");
    }

    #[test]
    fn wkt_csv_formula_guard_matches_csv() {
        for guarded in ["=SUM(A1)", "@cmd", "\t=1", "\r+1", "+Inf", "-NaN", "+0123", "-007", "+1234567890123456", "-1234567890123456"] {
            let value = Value::Text(guarded.into());
            let (guard, text) = crate::io::csv_cell(value.view());
            assert_eq!(format!("{guard}{text}"), format!("'{guarded}"), "{guarded:?}");
        }
        for plain in ["-12.5", "+42", "-0.5", "Paris"] {
            let value = Value::Text(plain.into());
            let (guard, text) = crate::io::csv_cell(value.view());
            assert_eq!(format!("{guard}{text}"), plain, "{plain:?}");
        }
        // Formula-like headers (`=1+1`, `=HYPERLINK(...)`, `+0123`) are apostrophe-guarded on
        // export in both WKT CSV and plain CSV, reported via `export_losses_notes`, and read back
        // with the guard intact; 16-digit negative integers stay unguarded and round-trip as
        // Integer; formula-like text cells are guarded on export and unguarded on read.
        let mut ds = Dataset::new(
            "rt",
            GeometryType::Point,
            vec![
                Field::new("=1+1", FieldType::Text),
                Field::new("=HYPERLINK(\"https://example.com\",\"x\")", FieldType::Text),
                Field::new("+0123", FieldType::Text),
                Field::new("big_id", FieldType::Integer),
            ],
        );
        ds.push(
            Some(Geometry::Point(Coord::new(1.0, 2.0))),
            vec![Value::Text("\t=1".into()), Value::Text("ok".into()), Value::Text("+0123".into()), Value::Int(-1_234_567_890_123_456)],
        );
        let csv = to_wkt_csv(&ds).unwrap();
        let header_line = csv.lines().next().unwrap_or("");
        assert_eq!(header_line, "wkt,'=1+1,\"'=HYPERLINK(\"\"https://example.com\"\",\"\"x\"\")\",'+0123,big_id");
        assert!(csv.contains("'\t=1,ok,'+0123,-1234567890123456\n"), "text guarded, integer unguarded: {csv}");
        // Plain CSV writer has header-guard parity too.
        let plain_csv = crate::io::to_csv(&ds).unwrap();
        assert_eq!(
            plain_csv.lines().next().unwrap_or(""),
            "longitude,latitude,'=1+1,\"'=HYPERLINK(\"\"https://example.com\"\",\"\"x\"\")\",'+0123,big_id"
        );
        // Both WKT CSV and plain CSV report the guarded field names (including that they read back
        // with the apostrophe prefix) and guarded text values.
        for ext in ["wkt", "csv"] {
            let notes = crate::io::export_losses_notes(&ds, ext, None, "rt.csv").unwrap();
            assert!(
                notes.iter().any(|n| {
                    n.contains("CSV prefixed 3 field names with an apostrophe for spreadsheet protection")
                        && n.ends_with("; they read back with that prefix")
                }),
                "{ext}: {notes:?}"
            );
            assert!(
                notes.iter().any(|n| n.contains("CSV prefixed 2 text values with an apostrophe for spreadsheet protection")),
                "{ext}: {notes:?}"
            );
        }
        // Clean dataset produces zero guard notices.
        let mut clean = Dataset::new("clean", GeometryType::Point, vec![Field::new("name", FieldType::Text)]);
        clean.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("Paris".into())]);
        assert!(!to_wkt_csv(&clean).unwrap().contains('\''));
        assert!(crate::io::export_losses_notes(&clean, "wkt", None, "clean.csv").unwrap().is_empty());
        assert!(crate::io::export_losses_notes(&clean, "csv", None, "clean.csv").unwrap().is_empty());

        // Round-trip: guarded field names come back with their reported apostrophe prefix;
        // integer column stays Integer; text cells unguard back to their original values.
        let (back, _) = crate::io::read_csv(&csv, "rt").unwrap();
        let names: Vec<&str> = back.fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["'=1+1", "'=HYPERLINK(\"https://example.com\",\"x\")", "'+0123", "big_id"]);
        assert_eq!(back.fields[3].ty, FieldType::Integer);
        assert_eq!(back.features[0].attrs[0], Value::Text("\t=1".into()));
        assert_eq!(back.features[0].attrs[2], Value::Text("+0123".into()));
        assert_eq!(back.features[0].attrs[3], Value::Int(-1_234_567_890_123_456));

        // External CSVs whose headers literally start with an apostrophe keep their exact names
        // and still match explicit `CsvOptions.wkt`.
        let external = "'=geom,'-foo\nPOINT (1 2),bar\n";
        let opts = crate::io::CsvOptions { wkt: Some("'=geom".into()), ..Default::default() };
        let (ext, _) = crate::io::read_csv_with(external, "ext", &opts).unwrap();
        assert_eq!(ext.fields.iter().map(|f| f.name.as_str()).collect::<Vec<_>>(), ["'-foo"]);
        assert_eq!(ext.features[0].geometry, Some(Geometry::Point(Coord::new(1.0, 2.0))));
    }

    /// A guarded field name that comes out the same as another field's name (`=1+1` next to
    /// `'=1+1`) is said in the export notice; names that don't clash say nothing more.
    #[test]
    fn guarded_header_that_clashes_with_another_field_is_said() {
        let mut ds = Dataset::new(
            "clash",
            GeometryType::Point,
            vec![Field::new("=1+1", FieldType::Text), Field::new("'=1+1", FieldType::Text), Field::new("@x", FieldType::Text)],
        );
        ds.push(
            Some(Geometry::Point(Coord::new(1.0, 2.0))),
            vec![Value::Text("a".into()), Value::Text("b".into()), Value::Text("c".into())],
        );
        let csv = to_wkt_csv(&ds).unwrap();
        assert_eq!(csv.lines().next(), Some("wkt,'=1+1,'=1+1,'@x"));
        for ext in ["wkt", "csv"] {
            let notes = crate::io::export_losses_notes(&ds, ext, None, "clash.csv").unwrap();
            let texts: Vec<&str> = notes.texts().collect();
            assert!(
                texts
                    .iter()
                    .any(|n| n.ends_with("they read back with that prefix; 1 of them now has the same header as another field: '=1+1'")),
                "{ext}: {texts:?}"
            );
        }
        let mut plain = Dataset::new("plain", GeometryType::Point, vec![Field::new("=1+1", FieldType::Text)]);
        plain.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Text("a".into())]);
        let notes = crate::io::export_losses_notes(&plain, "wkt", None, "plain.csv").unwrap();
        let texts: Vec<&str> = notes.texts().collect();
        assert!(texts.iter().any(|n| n.ends_with("it reads back with that prefix")), "{texts:?}");
        assert!(!texts.iter().any(|n| n.contains("same header")), "{texts:?}");
    }

    /// Values longer than a piece, with every character that is escaped, a quote or the formula
    /// guard, are written whole in KML, GPX and a WKT cell.
    #[test]
    fn long_values_are_escaped_whole_in_kml_gpx_and_wkt_csv() {
        let long = "é & <b> \"q\"\r\n\t', ".repeat(2_000);
        let formula = format!("={long}");
        let escaped =
            |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;").replace('\r', "&#13;");
        let quoted = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
        let odd = "a\tb\nc\"d";
        let fields =
            vec![Field::new("name", FieldType::Text), Field::new("description", FieldType::Text), Field::new(odd, FieldType::Text)];
        let mut ds = Dataset::new("t & u", GeometryType::Point, fields);
        let values = [&formula, &long, &long].map(|s| Value::Text(s.to_string()));
        ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), values.to_vec());
        let (name, text) = (escaped(&formula), escaped(&long));
        let k = to_kml(&ds, Some(0)).unwrap();
        let field = escaped(odd).replace('\t', "&#9;").replace('\n', "&#10;");
        let data = |field: &str, value: &str| format!("<Data name=\"{field}\"><value>{value}</value></Data>");
        let placemark = format!(
            "<Placemark><name>{name}</name><description>{text}</description><ExtendedData>{}{}{}</ExtendedData><Point><coordinates>1,2</coordinates></Point></Placemark>\n",
            data("name", &name),
            data("description", &text),
            data(&field, &text),
        );
        assert!(k.contains("<name>t &amp; u</name>\n") && k.contains(&placemark));
        let x = to_gpx(&ds, Some(0)).unwrap();
        assert!(x.contains(&format!("<wpt lat=\"2\" lon=\"1\"><name>{name}</name></wpt>\n</gpx>\n")));
        let c = to_wkt_csv(&ds).unwrap();
        let guarded = quoted(&format!("'{formula}"));
        let row = format!("POINT (1 2),{guarded},{},{}\n", quoted(&long), quoted(&long));
        assert_eq!(c, format!("wkt,name,description,{}\n{row}", quoted(odd)));
    }

    /// Each geometry shape's text in KML, GPX and a WKT cell, the empty and one-coordinate ones
    /// too: a cell is quoted only when its text holds a comma.
    #[test]
    fn kml_gpx_and_wkt_csv_text_of_each_geometry_shape() {
        let (a, b) = (Coord::new(1.5, -2.0), Coord::new(3.0, 4.0));
        let kml_point = |c: &str| format!("<Point><coordinates>{c}</coordinates></Point>");
        let kml_line = |c: &str| format!("<LineString><coordinates>{c}</coordinates></LineString>");
        let ring = |side: &str, c: &str| format!("<{side}><LinearRing><coordinates>{c}</coordinates></LinearRing></{side}>");
        let outer = ring("outerBoundaryIs", "1.5,-2 3,4");
        let inner = ring("innerBoundaryIs", "3,4");
        let many = |parts: &str| format!("<MultiGeometry>{parts}</MultiGeometry>");
        let (pa, pb) = (r#"lat="-2" lon="1.5""#, r#"lat="4" lon="3""#);
        let wpt = |at: &str| format!("<wpt {at}><name>1</name></wpt>\n");
        let trk = |segments: &str| format!("<trk><name>1</name>{segments}</trk>\n");
        let ab = format!("<trkseg><trkpt {pa}/><trkpt {pb}/></trkseg>");
        let only_b = format!("<trkseg><trkpt {pb}/></trkseg>");
        let cases = [
            (Geometry::Point(a), kml_point("1.5,-2"), wpt(pa), "POINT (1.5 -2)"),
            (Geometry::MultiPoint(vec![]), many(""), String::new(), "MULTIPOINT ()"),
            (Geometry::MultiPoint(vec![a]), many(&kml_point("1.5,-2")), wpt(pa), "MULTIPOINT ((1.5 -2))"),
            (
                Geometry::MultiPoint(vec![a, b]),
                many(&(kml_point("1.5,-2") + &kml_point("3,4"))),
                wpt(pa) + &wpt(pb),
                "\"MULTIPOINT ((1.5 -2), (3 4))\"",
            ),
            (Geometry::Line(vec![]), many(""), trk(""), "MULTILINESTRING ()"),
            (Geometry::Line(vec![vec![b]]), kml_line("3,4"), trk(&only_b), "LINESTRING (3 4)"),
            (Geometry::Line(vec![vec![a, b]]), kml_line("1.5,-2 3,4"), trk(&ab), "\"LINESTRING (1.5 -2, 3 4)\""),
            (
                Geometry::Line(vec![vec![a, b], vec![b]]),
                many(&(kml_line("1.5,-2 3,4") + &kml_line("3,4"))),
                trk(&(ab.clone() + &only_b)),
                "\"MULTILINESTRING ((1.5 -2, 3 4), (3 4))\"",
            ),
            (Geometry::Polygon(vec![]), many(""), trk(""), "MULTIPOLYGON ()"),
            (
                Geometry::Polygon(vec![vec![vec![b]]]),
                format!("<Polygon>{}</Polygon>", ring("outerBoundaryIs", "3,4")),
                trk(&only_b),
                "POLYGON ((3 4))",
            ),
            (
                Geometry::Polygon(vec![vec![vec![a, b], vec![b]]]),
                format!("<Polygon>{outer}{inner}</Polygon>"),
                trk(&ab),
                "\"POLYGON ((1.5 -2, 3 4), (3 4))\"",
            ),
            (
                Geometry::Polygon(vec![vec![vec![a, b], vec![b]], vec![]]),
                many(&format!("<Polygon>{outer}{inner}</Polygon><Polygon></Polygon>")),
                trk(&ab),
                "\"MULTIPOLYGON (((1.5 -2, 3 4), (3 4)), ())\"",
            ),
        ];
        for (g, kml, gpx, cell) in cases {
            let mut ds = Dataset::new("t", GeometryType::Point, vec![]);
            ds.push(Some(g), vec![]);
            let k = to_kml(&ds, None).unwrap();
            let placemark = format!("<Placemark><name>1</name><ExtendedData></ExtendedData>{kml}</Placemark>\n</Document>");
            assert!(k.contains(&placemark), "{k}");
            let x = to_gpx(&ds, None).unwrap();
            assert!(x.ends_with(&format!("GPX/1/1\">\n{gpx}</gpx>\n")), "{x}");
            assert_eq!(to_wkt_csv(&ds).unwrap(), format!("wkt\n{cell}\n"));
        }
    }
}
