//! Never silent (AGENTS.md), for reading: a file that loses something on the way in says so.
//!
//! Each case is a pair of small files, read with `layer.addData` in a fresh session from the same
//! place: a clean file, and the same file with one thing in it that reading loses (a height, an
//! unreadable coordinate, a hole, a part). The lossy file must give a notice the clean one doesn't
//! that says the loss (holds the case's words), or be refused saying it. Notices both give (a DXF
//! drawing without a coordinate system, say) cancel out, so a case asks only about its loss.
//!
//! Each pinned loss is imported with a notice or refused with an explanation. The roadmap
//! lists other known losses and coverage gaps; this corpus does not certify completeness.
//! `reading_loss_table.rs` declares, for five readers, what their formats hold that reading loses
//! and which of these cases checks each. Exports have their own test, `never_silent_roundtrip.rs`;
//! `read_routes.rs` reads these files by every route.
//!
//! The table includes text, CityJSON, CityGML, KMZ, GeoPackage, FlatGeobuf, GeoParquet, FileGDB,
//! Shapefile, XLSX, ODS, XLS, XLSB, OSM PBF and feature-service PBF. More formats and loss kinds remain to add (ROADMAP.md); one loss
//! does not certify a reader.
use rustgis_engine::data::loss::LossCode;
use rustgis_engine::{Project, Session};
use serde_json::json;
use std::borrow::Cow;

/// What reading a case's lossy file does.
#[derive(Clone, Copy, PartialEq)]
pub(super) enum Expect {
    /// Says the loss: a notice the clean file doesn't give, or a refusal, holding these words.
    Said(&'static str),
    /// Imports the layer and says the loss in a notice; refusing this valid fixture is a failure.
    Imported(&'static str),
    /// Imports successfully and identifies the loss with a code, in a notice holding these words.
    Classified(LossCode, &'static str),
    /// Not a loss: the second file holds something reading keeps, so it imports and says nothing
    /// the clean one doesn't. `reading_loss_table.rs` checks the value came through.
    Kept,
}
use Expect::{Imported, Said};

/// Independent dBASE III table: one text field and one date, with no encoding ambiguity.
/// Only the date changes: a valid February day or a nonexistent one, read as Null.
fn dbf_date(invalid: bool) -> Vec<u8> {
    let mut bytes = vec![0u8; 97];
    bytes[..12].copy_from_slice(&[3, 126, 11, 22, 1, 0, 0, 0, 97, 0, 13, 0]);
    bytes[29] = 3; // Windows-1252 language driver; all text is ASCII.
    for (at, name, kind, len) in [(32, "name", b'C', 4), (64, "day", b'D', 8)] {
        bytes[at..at + name.len()].copy_from_slice(name.as_bytes());
        bytes[at + 11] = kind;
        bytes[at + 16] = len;
    }
    bytes[96] = 13;
    bytes.extend_from_slice(b" kept");
    bytes.extend_from_slice(if invalid { b"20260230" } else { b"20260228" });
    bytes.push(26);
    bytes
}

/// Checks the complete retained schema and row of the standalone date pair.
fn check_dbf_date(ds: &rustgis_engine::data::Dataset, invalid: bool) -> std::io::Result<()> {
    use rustgis_engine::data::{Field, FieldType, Value};
    let date = if invalid { Value::Null } else { Value::parse_file("2026-02-28", FieldType::Date) };
    if (!invalid && !matches!(&date, Value::Date(_)))
        || ds.fields != [Field::new("name", FieldType::Text), Field::new("day", FieldType::Date)]
        || ds.features.len() != 1
        || ds.features[0].geometry.is_some()
        || ds.features[0].attrs != [Value::Text("kept".into()), date]
    {
        return Err(std::io::Error::other(format!("standalone DBF date retained unexpected data: {ds:?}")));
    }
    Ok(())
}

/// The extra-cell pair preserves both named coordinates as integer attributes and point geometry.
fn check_csv_extra(ds: &rustgis_engine::data::Dataset) -> std::io::Result<()> {
    use rustgis_engine::data::{Field, FieldType, Geometry, Value};
    use rustgis_engine::geom::Coord;
    if ds.fields != [Field::new("lon", FieldType::Integer), Field::new("lat", FieldType::Integer)]
        || ds.features.len() != 1
        || ds.features[0].geometry != Some(Geometry::Point(Coord::new(1.0, 2.0)))
        || ds.features[0].attrs != [Value::Int(1), Value::Int(2)]
    {
        return Err(std::io::Error::other(format!("CSV extra-cell pair retained unexpected data: {ds:?}")));
    }
    Ok(())
}

/// A clean file and the same file with a loss in it.
pub(super) struct Case {
    /// The reader and the loss, to name a failure.
    pub(super) name: &'static str,
    /// The file name, whose extension picks the reader.
    pub(super) file: &'static str,
    pub(super) clean: Vec<u8>,
    pub(super) lossy: Vec<u8>,
    /// Files beside the clean and lossy inputs (binary indexes can differ).
    pub(super) beside: [Vec<(&'static str, Vec<u8>)>; 2],
    pub(super) expect: Expect,
    /// Additional exact notices for this case's lossy input, in report order before its primary notice.
    extra_notices: &'static [&'static str],
}

pub(super) fn case(name: &'static str, file: &'static str, clean: impl AsRef<[u8]>, lossy: impl AsRef<[u8]>, expect: Expect) -> Case {
    Case {
        name,
        file,
        clean: clean.as_ref().to_vec(),
        lossy: lossy.as_ref().to_vec(),
        beside: [Vec::new(), Vec::new()],
        expect,
        extra_notices: &[],
    }
}

/// A GeoJSON feature collection of these geometries.
fn geojson(geometries: &[&str]) -> String {
    let features: Vec<String> =
        geometries.iter().enumerate().map(|(i, g)| format!(r#"{{"type":"Feature","properties":{{"n":{i}}},"geometry":{g}}}"#)).collect();
    format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, features.join(","))
}

/// A KML document of these placemarks' contents.
fn kml(placemarks: &[&str]) -> String {
    let body: String = placemarks.iter().map(|p| format!("<Placemark>{p}</Placemark>")).collect();
    format!(r#"<?xml version="1.0"?><kml xmlns="http://www.opengis.net/kml/2.2"><Document>{body}</Document></kml>"#)
}

/// A GPX file around this content.
fn gpx(content: &str) -> String {
    format!(r#"<?xml version="1.0"?><gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">{content}</gpx>"#)
}

/// An RSS feed of these items' contents.
fn georss(items: &[&str]) -> String {
    let body: String = items.iter().map(|i| format!("<item><title>i</title>{i}</item>")).collect();
    format!(
        r#"<?xml version="1.0"?><rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:gml="http://www.opengis.net/gml"><channel><title>t</title>{body}</channel></rss>"#
    )
}

/// A GML feature collection with one road of this geometry.
fn gml(geometry: &str) -> String {
    format!(
        r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0" xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app"><wfs:member><app:roads gml:id="r.1"><app:name>Main</app:name><app:geom>{geometry}</app:geom></app:roads></wfs:member></wfs:FeatureCollection>"#
    )
}

/// A GML curve of a straight segment, then these segments.
fn gml_curve(more: &str) -> String {
    format!(
        r#"<gml:Curve srsName="urn:ogc:def:crs:EPSG::4326"><gml:segments><gml:LineStringSegment><gml:posList>48 10 49 11</gml:posList></gml:LineStringSegment>{more}</gml:segments></gml:Curve>"#
    )
}

/// A GML multi-curve of a line, and a second of this position list.
fn gml_multi(second: &str) -> String {
    format!(
        r#"<gml:MultiCurve srsName="urn:ogc:def:crs:EPSG::4326"><gml:curveMember><gml:LineString><gml:posList>48 10 49 11</gml:posList></gml:LineString></gml:curveMember><gml:curveMember><gml:LineString><gml:posList>{second}</gml:posList></gml:LineString></gml:curveMember></gml:MultiCurve>"#
    )
}

/// A GML road of `n` properties, each of its own name.
fn gml_properties(n: usize) -> String {
    let properties: String = (0..n).map(|i| format!("<app:p{i}>{i}</app:p{i}>")).collect();
    gml(r#"<gml:Point srsName="urn:ogc:def:crs:EPSG::4326"><gml:pos>48 10</gml:pos></gml:Point>"#)
        .replace("<app:name>Main</app:name>", &properties)
}

/// An ASCII DXF drawing of these entities, each written as group codes and values separated by
/// spaces.
fn dxf(entities: &[&str]) -> String {
    let words: Vec<&str> =
        ["0 SECTION 2 ENTITIES"].iter().chain(entities).chain(&["0 ENDSEC 0 EOF"]).flat_map(|e| e.split_whitespace()).collect();
    words.join("\n") + "\n"
}

/// The middle vertex alone differs between the clean and lossy POLYLINE pair.
fn dxf_polyline(middle: &str) -> String {
    format!("0 POLYLINE 8 0 66 1 70 0 0 VERTEX 8 0 10 0 20 0 0 VERTEX 8 0 {middle} 0 VERTEX 8 0 10 2 20 2 0 SEQEND")
}

/// A MapInfo MIF file of these objects, with one integer column.
fn mif(objects: &str) -> String {
    format!("Version 300\nCoordSys Earth Projection 1, 104\nColumns 1\n  id Integer\nData\n{objects}")
}

/// A LandXML file of this content.
fn landxml(content: &str) -> String {
    format!(r#"<?xml version="1.0"?><LandXML xmlns="http://www.landxml.org/schema/LandXML-1.2" version="1.2">{content}</LandXML>"#)
}

/// A zipped Shapefile of one point whose text field `NAME` holds these bytes. It names no
/// encoding: it has no `.cpg`, and its `.dbf` no language driver.
fn shapefile_zip(name: &[u8]) -> Vec<u8> {
    shapefile_zip_of(name, b'C')
}

/// [`shapefile_zip`], with `NAME` a memo: its bytes are the memo's place in a `.dbt`.
fn shapefile_memo_zip(name: &[u8]) -> Vec<u8> {
    shapefile_zip_of(name, b'M')
}

/// [`shapefile_zip`], with `NAME` of this dBASE type.
fn shapefile_zip_of(name: &[u8], ty: u8) -> Vec<u8> {
    use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value, io};
    // Written as a placeholder of the same length, which the bytes then replace in the `.dbf`.
    let holder = "A".repeat(name.len());
    let mut ds = Dataset::new("a", GeometryType::Point, vec![Field::new("NAME", FieldType::Text)]);
    ds.push(Some(Geometry::Point(Coord::new(121.5, 25.0))), vec![Value::Text(holder.clone())]);
    let mut entries = Vec::new();
    for (ext, mut bytes) in io::shapefile_parts(&ds).unwrap().0 {
        if ext == "cpg" {
            continue;
        }
        if ext == "dbf" {
            bytes[29] = 0;
            // The first column's type, after the header's 32 bytes and the name's 11.
            bytes[43] = ty;
            let at = bytes.windows(holder.len()).position(|w| w == holder.as_bytes()).unwrap();
            bytes[at..at + name.len()].copy_from_slice(name);
        }
        entries.push((format!("a.{ext}"), bytes));
    }
    rustgis_engine::data::zip::write(&entries).unwrap()
}

/// `zip` with a `lone.mid` added, which has no `.mif`.
fn with_lone_mid(zip: &[u8]) -> Vec<u8> {
    let mut entries = rustgis_engine::data::zip::read(zip).unwrap();
    entries.push(("lone.mid".into(), b"1\n".to_vec()));
    rustgis_engine::data::zip::write(&entries).unwrap()
}

/// A zip of `count` copies of one Shapefile, named `s00` on.
fn shapefiles_zip(count: usize) -> Vec<u8> {
    let one = rustgis_engine::data::zip::read(&shapefile_zip(b"kept")).unwrap();
    let entries: Vec<_> =
        (0..count).flat_map(|i| one.iter().map(move |(name, bytes)| (name.replacen('a', &format!("s{i:02}"), 1), bytes.clone()))).collect();
    rustgis_engine::data::zip::write(&entries).unwrap()
}

/// Builds paired inputs, keeping sidecars specific to each input when their binary layout differs.
pub(super) fn cases(fixture_dir: &std::path::Path) -> Vec<Case> {
    let point = r#"{"type":"Point","coordinates":[1,2]}"#;
    let topo_line = |arcs: &str| format!(r#"{{"type":"Topology","objects":{{"o":{{"type":"LineString","arcs":[0]}}}},"arcs":[{arcs}]}}"#);
    // Quantized and delta-encoded.
    let topo_quantized = |arcs: &str| {
        format!(
            r#"{{"type":"Topology","transform":{{"scale":[0.5,0.5],"translate":[10,20]}},"objects":{{"o":{{"type":"LineString","arcs":[0]}}}},"arcs":[{arcs}]}}"#
        )
    };
    // A collection inside the object's: its members, a point and those given.
    let topo_nested = |more: &str| {
        format!(
            r#"{{"type":"Topology","objects":{{"o":{{"type":"GeometryCollection","geometries":[{{"type":"GeometryCollection","geometries":[{{"type":"Point","coordinates":[1,2]}}{more}]}}]}}}},"arcs":[[[0,0],[1,1]]]}}"#
        )
    };
    let kml_polygon = |hole: &str| {
        format!(
            "<Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 4,0 4,4 0,0</coordinates></LinearRing></outerBoundaryIs><innerBoundaryIs><LinearRing><coordinates>{hole}</coordinates></LinearRing></innerBoundaryIs></Polygon>"
        )
    };
    let georss_polygon = |hole: &str| {
        format!(
            "<georss:where><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>0 0 0 4 4 4 0 0</gml:posList></gml:LinearRing></gml:exterior><gml:interior><gml:LinearRing><gml:posList>{hole}</gml:posList></gml:LinearRing></gml:interior></gml:Polygon></georss:where>"
        )
    };
    let track = |coords: &[&str]| {
        let body: String = coords.iter().map(|c| format!("<gx:coord>{c}</gx:coord>")).collect();
        format!(r#"<gx:Track xmlns:gx="http://www.google.com/kml/ext/2.2">{body}</gx:Track>"#)
    };
    let parcel = r#"<Parcels><Parcel name="Lot"><CoordGeom><Line><Start>0 0</Start><End>0 10</End></Line><Line><Start>0 10</Start><End>10 10</End></Line><Line><Start>10 10</Start><End>0 0</End></Line></CoordGeom></Parcel></Parcels>"#;
    let irregular_line = |list: &str| {
        format!(
            r#"<Alignments><Alignment name="Bank"><CoordGeom><IrregularLine><Start>0 0</Start><End>10 10</End>{list}</IrregularLine></CoordGeom></Alignment></Alignments>"#
        )
    };
    let gml_line = r#"<gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList>48 10 49 11</gml:posList></gml:LineString>"#;
    let gml_polygon = |hole: &str| {
        format!(
            r#"<gml:Polygon srsName="urn:ogc:def:crs:EPSG::4326"><gml:exterior><gml:LinearRing><gml:posList>0 0 0 4 4 4 0 0</gml:posList></gml:LinearRing></gml:exterior><gml:interior><gml:LinearRing><gml:posList>{hole}</gml:posList></gml:LinearRing></gml:interior></gml:Polygon>"#
        )
    };
    let cg_points = |second: &str| format!(r#"<CgPoints><CgPoint name="a">0 0</CgPoint><CgPoint name="b">{second}</CgPoint></CgPoints>"#);

    let mut out = vec![
        // GeoJSON.
        case(
            "GeoJSON: a number past the height",
            "a.geojson",
            geojson(&[point]),
            geojson(&[r#"{"type":"Point","coordinates":[1,2,3,4]}"#]),
            Expect::Classified(LossCode::DroppedZm, "more numbers than x, y and a height"),
        ),
        // A measure without a height: GeoJSON positions have no XYM, so the Z is null.
        case(
            "GeoJSON: a measure",
            "a.geojson",
            geojson(&[point]),
            geojson(&[r#"{"type":"Point","coordinates":[1,2,null,4]}"#]),
            Expect::Classified(LossCode::DroppedZm, "more numbers than x, y and a height"),
        ),
        case(
            "GeoJSON: a measure on a line's later vertex",
            "a.geojson",
            geojson(&[r#"{"type":"LineString","coordinates":[[0,0],[1,1]]}"#]),
            geojson(&[r#"{"type":"LineString","coordinates":[[0,0],[1,1,null,7]]}"#]),
            Expect::Classified(LossCode::DroppedZm, "more numbers than x, y and a height"),
        ),
        case(
            "GeoJSON: an unreadable geometry",
            "a.geojson",
            geojson(&[point, point]),
            geojson(&[point, r#"{"type":"Point","coordinates":["x",2]}"#]),
            Said("unreadable geometry"),
        ),
        case(
            "GeoJSON: an unreadable collection member",
            "a.geojson",
            geojson(&[point, point]),
            geojson(&[
                point,
                r#"{"type":"GeometryCollection","geometries":[{"type":"Point","coordinates":[1,2]},{"type":"Point","coordinates":["x",4]}]}"#,
            ]),
            Expect::Classified(LossCode::DroppedFeature, "unreadable geometry"),
        ),
        // TopoJSON.
        case(
            "TopoJSON: a number past the height",
            "a.topojson",
            topo_line("[[0,0],[1,1]]"),
            topo_line("[[0,0,5,7],[1,1,6,8]]"),
            Expect::Classified(LossCode::DroppedZm, "more numbers than x, y and a height"),
        ),
        case(
            "TopoJSON: a measure",
            "a.topojson",
            topo_line("[[0,0],[1,1]]"),
            topo_line("[[0,0,null,7],[1,1,null,8]]"),
            Expect::Classified(LossCode::DroppedZm, "more numbers than x, y and a height"),
        ),
        case(
            "TopoJSON: a measure on one position",
            "a.topojson",
            topo_line("[[0,0],[1,1]]"),
            topo_line("[[0,0],[1,1,null,8]]"),
            Expect::Classified(LossCode::DroppedZm, "more numbers than x, y and a height"),
        ),
        case(
            "TopoJSON: an arc index the file doesn't hold",
            "a.topojson",
            topo_line("[[0,0],[1,1]]"),
            r#"{"type":"Topology","objects":{"o":{"type":"LineString","arcs":[7]}},"arcs":[[[0,0],[1,1]]]}"#,
            Said("geometry couldn't be read"),
        ),
        case(
            "TopoJSON: an unreadable position in a quantized arc",
            "a.topojson",
            topo_quantized("[[0,0],[1,1],[1,1]]"),
            topo_quantized(r#"[[0,0],["x",1],[1,1]]"#),
            Said("geometry couldn't be read"),
        ),
        case(
            "TopoJSON: an unreadable member of a nested collection",
            "a.topojson",
            topo_nested(""),
            topo_nested(r#",{"type":"LineString","arcs":[9]}"#),
            Said("geometry couldn't be read"),
        ),
        // CSV.
        case(
            "CSV: WKT curves",
            "a.csv",
            "wkt,id\n\"LINESTRING(1 0,2 1,3 0)\",1\n",
            "wkt,id\n\"CIRCULARSTRING(1 0,2 1,3 0)\",1\n",
            Expect::Classified(LossCode::ApproximatedCurve, "had curves"),
        ),
        case(
            "CSV: no readable WKT",
            "a.csv",
            "wkt,id\nPOINT(1 2),1\n",
            "wkt,id\nPOINT(1,1\n",
            Expect::Classified(LossCode::DroppedGeometry, "isn't readable WKT"),
        ),
        case(
            "CSV: unreadable WKT",
            "a.csv",
            "wkt,id\n\"POINT(1 2)\",1\n\"POINT(3 4)\",2\n",
            "wkt,id\n\"POINT(1 2)\",1\n\"POINT(3\",2\n",
            Said("isn't readable WKT"),
        ),
        case(
            "CSV: a height in WKT",
            "a.csv",
            "wkt,id\n\"POINT(1 2)\",1\n",
            "wkt,id\n\"POINT Z(1 2 3)\",1\n",
            Expect::Kept,
        ),
        case(
            "CSV: a measure in WKT",
            "a.csv",
            "wkt,id\n\"POINT(1 2)\",1\n",
            "wkt,id\n\"POINT M(1 2 4)\",1\n",
            Expect::Kept,
        ),
        case(
            "CSV: a measure on a WKT line",
            "a.csv",
            "wkt,id\n\"LINESTRING(0 0,1 1)\",1\n",
            "wkt,id\n\"LINESTRING M(0 0 7,1 1 8)\",1\n",
            Expect::Kept,
        ),
        case(
            "CSV: an infinite height in WKT",
            "a.csv",
            "wkt,id\n\"POINT(1 2)\",1\n",
            "wkt,id\n\"POINT Z(1 2 1e999)\",1\n",
            Expect::Classified(LossCode::DroppedZm, "infinite Z or M"),
        ),
        case(
            "CSV: an unreadable coordinate",
            "a.csv",
            "lon,lat,id\n1,2,a\n3,4,b\n",
            "lon,lat,id\n1,2,a\n3,x,b\n",
            Said("no usable coordinates"),
        ),
        case(
            "CSV: a WKT geometry collection's later members",
            "a.csv",
            "wkt,id\n\"GEOMETRYCOLLECTION(POINT(1 2))\",1\n",
            "wkt,id\n\"GEOMETRYCOLLECTION(POINT(1 2),POINT(3 4))\",1\n",
            Expect::Kept,
        ),
        case(
            "CSV: cells past the header",
            "a.csv",
            "lon,lat\n1,2\n",
            "lon,lat\n1,2,lost\n",
            Imported("1 cell past the header's 2 columns was omitted in 1 row"),
        ),
        case(
            "Standalone DBF: an invalid date",
            "a.dbf",
            dbf_date(false),
            dbf_date(true),
            Imported("a: 1 value isn't a date and was read as empty, in 'day'"),
        ),
        // KML.
        case(
            "KML: a height",
            "a.kml",
            kml(&["<Point><coordinates>1,2</coordinates></Point>"]),
            kml(&["<Point><coordinates>1,2,30</coordinates></Point>"]),
            Expect::Kept,
        ),
        case(
            "KML: an unreadable altitude",
            "a.kml",
            kml(&["<Point><coordinates>1,2,30</coordinates></Point>"]),
            kml(&["<Point><coordinates>1,2,bad</coordinates></Point>"]),
            Expect::Classified(LossCode::DroppedZm, "1 unreadable altitude was dropped"),
        ),
        case(
            "KML: an infinite altitude",
            "a.kml",
            kml(&["<Point><coordinates>1,2,30</coordinates></Point>"]),
            kml(&["<Point><coordinates>1,2,1e999</coordinates></Point>"]),
            Expect::Classified(LossCode::DroppedZm, "1 feature had infinite Z or M values"),
        ),
        case(
            "KML: absolute altitudes mixed with clamped ones",
            "a.kml",
            kml(&[
                "<Point><altitudeMode>absolute</altitudeMode><coordinates>1,2,30</coordinates></Point>",
                "<Point><altitudeMode>absolute</altitudeMode><coordinates>3,4,40</coordinates></Point>",
            ]),
            kml(&[
                "<Point><altitudeMode>absolute</altitudeMode><coordinates>1,2,30</coordinates></Point>",
                "<Point><coordinates>3,4,40</coordinates></Point>",
            ]),
            Expect::Classified(LossCode::DroppedVerticalCrs, "1 absolute altitude lost its EGM96 reference"),
        ),
        case(
            "KML: a placemark without geometry",
            "a.kml",
            kml(&["<Point><coordinates>1,2</coordinates></Point>", "<Point><coordinates>3,4</coordinates></Point>"]),
            kml(&["<Point><coordinates>1,2</coordinates></Point>", "<name>none</name>"]),
            Said("without a geometry"),
        ),
        case(
            "KML: an unreadable coordinate in a line",
            "a.kml",
            kml(&["<LineString><coordinates>0,0 1,1 2,2</coordinates></LineString>"]),
            kml(&["<LineString><coordinates>0,0 x,1 2,2</coordinates></LineString>"]),
            Imported("1 unreadable KML coordinate tuple was left out"),
        ),
        Case {
            extra_notices: &["a: 1 unreadable KML coordinate tuple was left out"],
            ..case(
                "KML: an unreadable hole",
                "a.kml",
                kml(&[&kml_polygon("1,1 2,1 2,2 1,1")]),
                kml(&[&kml_polygon("1,1 x,y")]),
                Imported("1 KML polygon hole with fewer than three usable coordinates was left out"),
            )
        },
        case(
            "KML: an unreadable part",
            "a.kml",
            kml(&[
                "<MultiGeometry><Point><coordinates>1,1</coordinates></Point><LineString><coordinates>0,0 1,1</coordinates></LineString></MultiGeometry>",
            ]),
            kml(&[
                "<MultiGeometry><Point><coordinates>1,1</coordinates></Point><LineString><coordinates>0,0</coordinates></LineString></MultiGeometry>",
            ]),
            Imported("1 KML line part with fewer than two usable coordinates was left out"),
        ),
        case(
            "KML: a point with more than one coordinate",
            "a.kml",
            kml(&["<Point><coordinates>1,1</coordinates></Point>"]),
            kml(&["<Point><coordinates>1,1 2,2</coordinates></Point>"]),
            Imported("1 excess KML Point coordinate tuple was left out"),
        ),
        case(
            "KML: a polygon without a usable outer ring",
            "a.kml",
            kml(&[
                "<MultiGeometry><Point><coordinates>1,2</coordinates></Point><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0 4,0 4,4</coordinates></LinearRing></outerBoundaryIs></Polygon></MultiGeometry>",
            ]),
            kml(&[
                "<MultiGeometry><Point><coordinates>1,2</coordinates></Point><Polygon><outerBoundaryIs><LinearRing><coordinates>0,0</coordinates></LinearRing></outerBoundaryIs></Polygon></MultiGeometry>",
            ]),
            Imported("1 KML polygon without a usable outer ring was left out"),
        ),
        case(
            "KML: an unreadable gx:Track coordinate",
            "a.kml",
            kml(&[&track(&["0 0", "1 1", "2 2"])]),
            kml(&[&track(&["0 0", "bad 1", "2 2"])]),
            Imported("1 unreadable KML coordinate tuple was left out"),
        ),
        case(
            "KML: a short gx:Track",
            "a.kml",
            kml(&[&format!("<MultiGeometry><Point><coordinates>1,2</coordinates></Point>{}</MultiGeometry>", track(&["0 0", "1 1"]))]),
            kml(&[&format!("<MultiGeometry><Point><coordinates>1,2</coordinates></Point>{}</MultiGeometry>", track(&["0 0"]))]),
            Imported("1 KML line part with fewer than two usable coordinates was left out"),
        ),
        case(
            "KML: a model beside a point in the same placemark",
            "a.kml",
            kml(&["<MultiGeometry><Point><coordinates>1,2</coordinates></Point></MultiGeometry>"]),
            kml(&["<MultiGeometry><Point><coordinates>1,2</coordinates></Point><Model/></MultiGeometry>"]),
            Expect::Classified(LossCode::DroppedElement, "3D model on 1 placemark"),
        ),
        case(
            "KML: a placemark's time",
            "a.kml",
            kml(&["<Point><coordinates>1,2</coordinates></Point>"]),
            kml(&["<TimeStamp><when>2024-07-01</when></TimeStamp><Point><coordinates>1,2</coordinates></Point>"]),
            Expect::Classified(LossCode::DroppedElement, "TimeStamp on 1 placemark"),
        ),
        // GPX.
        case(
            "GPX: a waypoint without usable coordinates",
            "a.gpx",
            gpx(r#"<wpt lat="1" lon="1"/><wpt lat="2" lon="2"/>"#),
            gpx(r#"<wpt lat="1" lon="1"/><wpt lat="91" lon="2"/>"#),
            Said("without usable geometry"),
        ),
        case(
            "GPX: a track segment of one point",
            "a.gpx",
            gpx(
                r#"<trk><trkseg><trkpt lat="1" lon="1"/><trkpt lat="2" lon="2"/></trkseg><trkseg><trkpt lat="3" lon="3"/><trkpt lat="4" lon="4"/></trkseg></trk>"#,
            ),
            gpx(r#"<trk><trkseg><trkpt lat="1" lon="1"/><trkpt lat="2" lon="2"/></trkseg><trkseg><trkpt lat="3" lon="3"/></trkseg></trk>"#),
            Imported("1 GPX track segment with fewer than two usable points was left out of tracks; its point remains in track points"),
        ),
        // Feature-service PBF has a distinct sniffed parser from OSM PBF.
        case(
            "feature-service PBF: a height",
            "a.feature.pbf",
            include_bytes!("../../testdata/reading-losses/feature-xy.pbf"),
            include_bytes!("../../testdata/reading-losses/feature-xyz.pbf"),
            Expect::Kept,
        ),
        case(
            "feature-service PBF: a measure",
            "a.feature.pbf",
            include_bytes!("../../testdata/reading-losses/feature-xy.pbf"),
            include_bytes!("../../testdata/reading-losses/feature-xym.pbf"),
            Expect::Kept,
        ),
        // OSM PBF: keep the outer polygon while one inner member is lost.
        case(
            "OSM PBF: a missing inner member way",
            "a.osm.pbf",
            include_bytes!("../../testdata/reading-losses/hole-clean.osm.pbf"),
            include_bytes!("../../testdata/reading-losses/hole-missing-member.osm.pbf"),
            Imported("1 OSM relation member way was omitted because it is unavailable"),
        ),
        case(
            "OSM PBF: a missing inner node",
            "a.osm.pbf",
            include_bytes!("../../testdata/reading-losses/hole-clean.osm.pbf"),
            include_bytes!("../../testdata/reading-losses/hole-missing-node.osm.pbf"),
            Imported("1 OSM relation ring was omitted because its node coordinates are unavailable"),
        ),
        case(
            "OSM PBF: an unclosed inner ring",
            "a.osm.pbf",
            include_bytes!("../../testdata/reading-losses/hole-clean.osm.pbf"),
            include_bytes!("../../testdata/reading-losses/hole-unclosed.osm.pbf"),
            Imported("1 OSM relation member way was omitted because it does not join into a closed ring of at least four coordinates"),
        ),
        case(
            "OSM PBF: an inner ring outside its outer",
            "a.osm.pbf",
            include_bytes!("../../testdata/reading-losses/hole-clean.osm.pbf"),
            include_bytes!("../../testdata/reading-losses/hole-outside.osm.pbf"),
            Imported("1 OSM inner ring was omitted because no containing outer ring was found"),
        ),
        // GML.
        case(
            "GML: a height",
            "a.gml",
            gml(r#"<gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList>48 10 49 11</gml:posList></gml:LineString>"#),
            gml(
                r#"<gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList srsDimension="3">48 10 5 49 11 6</gml:posList></gml:LineString>"#,
            ),
            Expect::Kept,
        ),
        case(
            // GML can't mark a 3-D position as XYM, so a measure comes with a height: a 4-D position.
            "GML: a measure",
            "a.gml",
            gml(r#"<gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList>48 10 49 11</gml:posList></gml:LineString>"#),
            gml(
                r#"<gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList srsDimension="4">48 10 5 7 49 11 6 8</gml:posList></gml:LineString>"#,
            ),
            Expect::Kept,
        ),
        case(
            "GML: an infinite height",
            "a.gml",
            gml(r#"<gml:Point srsName="EPSG:4326"><gml:pos>10 48 0</gml:pos></gml:Point>"#),
            gml(r#"<gml:Point srsName="EPSG:4326"><gml:pos>10 48 inf</gml:pos></gml:Point>"#),
            Expect::Classified(LossCode::DroppedZm, "1 feature had infinite Z or M values"),
        ),
        case(
            "GML: an unreadable coord height",
            "a.gml",
            gml("<gml:Point><gml:coord><gml:X>10</gml:X><gml:Y>48</gml:Y><gml:Z>0</gml:Z></gml:coord></gml:Point>"),
            gml("<gml:Point><gml:coord><gml:X>10</gml:X><gml:Y>48</gml:Y><gml:Z>bad</gml:Z></gml:coord></gml:Point>"),
            Expect::Classified(LossCode::DroppedZm, "1 Z or M value was left out"),
        ),
        case(
            "GML: an unreadable pos height",
            "a.gml",
            gml(r#"<gml:Point srsName="EPSG:4979"><gml:pos>10 48 0</gml:pos></gml:Point>"#),
            gml(r#"<gml:Point srsName="EPSG:4979"><gml:pos>10 48 abc</gml:pos></gml:Point>"#),
            Expect::Classified(LossCode::DroppedZm, "1 Z or M value was left out"),
        ),
        case(
            "GML: an unreadable coordinates height",
            "a.gml",
            gml("<gml:LineString><gml:coordinates>10,48,0 11,49,5</gml:coordinates></gml:LineString>"),
            gml("<gml:LineString><gml:coordinates>10,48,abc 11,49,5</gml:coordinates></gml:LineString>"),
            Expect::Classified(LossCode::DroppedZm, "1 Z or M value was left out"),
        ),
        case(
            "GML: an envelope with heights",
            "a.gml",
            gml("<gml:Envelope><gml:lowerCorner>10 48</gml:lowerCorner><gml:upperCorner>11 49</gml:upperCorner></gml:Envelope>"),
            gml("<gml:Envelope><gml:lowerCorner>10 48 0</gml:lowerCorner><gml:upperCorner>11 49 9</gml:upperCorner></gml:Envelope>"),
            Expect::Classified(LossCode::DroppedZm, "2 Z or M values were left out"),
        ),
        case(
            "GML: an envelope with an infinite height",
            "a.gml",
            gml("<gml:Envelope><gml:lowerCorner>10 48</gml:lowerCorner><gml:upperCorner>11 49</gml:upperCorner></gml:Envelope>"),
            gml("<gml:Envelope><gml:lowerCorner>10 48</gml:lowerCorner><gml:upperCorner>11 49 inf</gml:upperCorner></gml:Envelope>"),
            Expect::Classified(LossCode::DroppedZm, "1 feature had infinite Z or M values"),
        ),
        case(
            "GML: a vertical system it can't read",
            "a.gml",
            gml(r#"<gml:Point srsName="urn:ogc:def:crs,crs:EPSG::4326,crs:EPSG::5773"><gml:pos>48 10 5</gml:pos></gml:Point>"#),
            gml(r#"<gml:Point srsName="urn:ogc:def:crs,crs:EPSG::4326,crs:EPSG::999999"><gml:pos>48 10 5</gml:pos></gml:Point>"#),
            Expect::Classified(LossCode::DroppedVerticalCrs, "vertical system for heights"),
        ),
        case(
            "GML: heights in different vertical systems",
            "a.gml",
            gml(
                r#"<gml:MultiCurve><gml:curveMember><gml:LineString srsName="urn:ogc:def:crs,crs:EPSG::4326,crs:EPSG::5773"><gml:posList srsDimension="3">48 10 1 49 11 2</gml:posList></gml:LineString></gml:curveMember><gml:curveMember><gml:LineString srsName="urn:ogc:def:crs,crs:EPSG::4326,crs:EPSG::5773"><gml:posList srsDimension="3">48 12 3 49 13 4</gml:posList></gml:LineString></gml:curveMember></gml:MultiCurve>"#,
            ),
            gml(
                r#"<gml:MultiCurve><gml:curveMember><gml:LineString srsName="urn:ogc:def:crs,crs:EPSG::4326,crs:EPSG::5773"><gml:posList srsDimension="3">48 10 1 49 11 2</gml:posList></gml:LineString></gml:curveMember><gml:curveMember><gml:LineString srsName="urn:ogc:def:crs,crs:EPSG::4326,crs:EPSG::3855"><gml:posList srsDimension="3">48 12 3 49 13 4</gml:posList></gml:LineString></gml:curveMember></gml:MultiCurve>"#,
            ),
            Expect::Classified(LossCode::DroppedVerticalCrs, "different or mixed vertical systems"),
        ),
        case(
            "GML: an arc",
            "a.gml",
            gml(gml_line),
            gml(
                r#"<gml:Curve srsName="urn:ogc:def:crs:EPSG::4326"><gml:segments><gml:Arc><gml:posList>48 10 48.5 10.5 49 11</gml:posList></gml:Arc></gml:segments></gml:Curve>"#,
            ),
            Expect::Classified(LossCode::ApproximatedCurve, "approximated by their control points"),
        ),
        case(
            "GML: an unreadable geometry",
            "a.gml",
            gml(gml_line),
            gml(r#"<gml:LineString srsName="urn:ogc:def:crs:EPSG::4326"><gml:posList>48 10 49 x</gml:posList></gml:LineString>"#),
            Expect::Classified(LossCode::DroppedGeometry, "had geometry that couldn't be read"),
        ),
        case(
            "GML: an unsupported position dimension",
            "a.gml",
            gml(gml_line),
            gml(r#"<gml:LineString><gml:posList srsDimension="5">10 48 0 7 8 11 49 1 6 9</gml:posList></gml:LineString>"#),
            Expect::Classified(LossCode::DroppedGeometry, "had geometry that couldn't be read"),
        ),
        case(
            "GML: a hole of two points",
            "a.gml",
            gml(&gml_polygon("1 1 1 2 2 2 1 1")),
            gml(&gml_polygon("1 1 2 2")),
            Expect::Classified(LossCode::DroppedRing, "left out: too few points"),
        ),
        case(
            "GML: a repeated property",
            "a.gml",
            gml(gml_line),
            gml(gml_line).replace("<app:name>Main</app:name>", "<app:name>Old</app:name><app:name>Main</app:name>"),
            Expect::Classified(LossCode::DroppedValue, "only the last is kept"),
        ),
        case(
            "GML: a coordinate system RustGIS doesn't know",
            "a.gml",
            gml(gml_line),
            gml(gml_line).replace("EPSG::4326", "EPSG::999999"),
            Expect::Classified(LossCode::AssumedCrs, "unknown coordinate system"),
        ),
        case(
            "GML: a curve given by a centre point",
            "a.gml",
            gml(&gml_curve("")),
            gml(&gml_curve(
                r#"<gml:ArcByCenterPoint numArc="1"><gml:pos>50 12</gml:pos><gml:radius uom="m">1000</gml:radius><gml:startAngle uom="deg">0</gml:startAngle><gml:endAngle uom="deg">90</gml:endAngle></gml:ArcByCenterPoint>"#,
            )),
            Expect::Classified(LossCode::ApproximatedCurve, "given by a centre point"),
        ),
        case(
            "GML: a part of a multi-geometry that can't be read",
            "a.gml",
            gml(&gml_multi("50 12 51 13")),
            gml(&gml_multi("50 12 51 x")),
            Expect::Classified(LossCode::DroppedGeometry, "of multi-geometries not read"),
        ),
        case(
            "GML: a nested record",
            "a.gml",
            gml(gml_line),
            gml(gml_line).replace("<app:name>Main</app:name>", "<app:name>Main</app:name><app:owner><app:Person><app:n>Ann</app:n></app:Person></app:owner>"),
            Expect::Classified(LossCode::DroppedValue, "nested records"),
        ),
        case(
            "GML: an application member beside standard ones",
            "a.gml",
            gml(gml_line),
            gml(gml_line).replace(
                "</wfs:FeatureCollection>",
                &format!(r#"<app:roadMembers><app:roads gml:id="r.2"><app:name>Side</app:name><app:geom>{gml_line}</app:geom></app:roads></app:roadMembers></wfs:FeatureCollection>"#),
            ),
            Expect::Classified(LossCode::DroppedValue, "not read beside standard members"),
        ),
        case(
            "GML: more than 500 property names",
            "a.gml",
            gml_properties(500),
            gml_properties(501),
            Expect::Classified(LossCode::DroppedOverLimit, "past the first 500 names"),
        ),
        case(
            "GML: no srsName, with coordinates that aren't longitude/latitude",
            "a.gml",
            gml(r#"<gml:LineString><gml:posList>48 10 49 11</gml:posList></gml:LineString>"#),
            gml(r#"<gml:LineString><gml:posList>500000 4649776 500100 4649776</gml:posList></gml:LineString>"#),
            Expect::Classified(LossCode::AssumedCrs, "doesn't say its coordinate system"),
        ),
        case(
            "GML: text written as Null",
            "a.gml",
            gml(gml_line),
            gml(gml_line).replace("<app:name>Main</app:name>", "<app:name>&lt;Null&gt;</app:name>"),
            Expect::Classified(LossCode::AssumedNullMarker, "written as Null"),
        ),
        case(
            "GML: a feature with no place in longitude/latitude",
            "a.gml",
            gml(r#"<gml:LineString srsName="EPSG:32633"><gml:posList>500000 4649776 500100 4649776</gml:posList></gml:LineString>"#),
            gml(r#"<gml:LineString srsName="EPSG:32633"><gml:posList>500000 4649776 1e15 4649776</gml:posList></gml:LineString>"#),
            Expect::Classified(LossCode::DroppedGeometry, "has a place in longitude/latitude"),
        ),
        // GeoRSS.
        case(
            "GeoRSS: an unreadable place",
            "a.rss",
            georss(&["<georss:point>45 -71</georss:point>", "<georss:point>46 -72</georss:point>"]),
            georss(&["<georss:point>45 -71</georss:point>", "<georss:point>46 x</georss:point>"]),
            Said("couldn't be read"),
        ),
        case(
            "GeoRSS: an unreadable hole",
            "a.rss",
            georss(&[&georss_polygon("1 1 1 2 2 2 1 1")]),
            georss(&[&georss_polygon("1 x")]),
            Expect::Classified(LossCode::DroppedRing, "hole"),
        ),
        case(
            "GeoRSS: a point with more than one pair",
            "a.rss",
            georss(&["<georss:point>45 -71</georss:point>"]),
            georss(&["<georss:point>45 -71 46 -72</georss:point>"]),
            Imported("1 excess GeoRSS Point coordinate pair was left out"),
        ),
        case(
            "GeoRSS: an item's elevation",
            "a.rss",
            georss(&["<georss:point>45 -71</georss:point>"]),
            georss(&["<georss:point>45 -71</georss:point><georss:elev>313</georss:elev>"]),
            Expect::Classified(LossCode::DroppedElement, "elev on 1 item"),
        ),
        case(
            "GeoRSS: an item's second place",
            "a.rss",
            georss(&["<georss:point>45 -71</georss:point>"]),
            georss(&["<georss:point>45 -71</georss:point><georss:point>46 -72</georss:point>"]),
            Expect::Classified(LossCode::DroppedElement, "second point on 1 item"),
        ),
        case(
            "GeoRSS: a category's vocabulary",
            "a.rss",
            georss(&["<georss:point>45 -71</georss:point><category>quake</category>"]),
            georss(&["<georss:point>45 -71</georss:point><category domain=\"https://example.com/kinds\">quake</category>"]),
            Expect::Classified(LossCode::DroppedElement, "category domain on 1 item"),
        ),
        // DXF.
        case(
            "DXF: an unreadable entity",
            "a.dxf",
            dxf(&["0 LINE 8 0 10 0 20 0 11 1 21 1", "0 LINE 8 0 10 2 20 2 11 3 21 3"]),
            dxf(&["0 LINE 8 0 10 0 20 0 11 1 21 1", "0 LINE 8 0 10 2 20 2 11 3"]),
            Said("couldn't be read or placed"),
        ),
        case(
            "DXF: a height that differs along a line",
            "a.dxf",
            dxf(&["0 LINE 8 0 10 0 20 0 30 5 11 1 21 1 31 5"]),
            dxf(&["0 LINE 8 0 10 0 20 0 30 5 11 1 21 1 31 9"]),
            Expect::Kept,
        ),
        case(
            "DXF: heights calculated along a bulged polyline",
            "a.dxf",
            dxf(&["0 POLYLINE 70 8 0 VERTEX 10 0 20 0 30 5 42 1 0 VERTEX 10 1 20 1 30 5 0 SEQEND"]),
            dxf(&["0 POLYLINE 70 8 0 VERTEX 10 0 20 0 30 5 42 1 0 VERTEX 10 1 20 1 30 9 0 SEQEND"]),
            Expect::Classified(LossCode::ApproximatedZm, "35 heights were calculated at vertices inserted along bulged segments"),
        ),
        case(
            "DXF: an unreadable polyline vertex",
            "a.dxf",
            dxf(&[&dxf_polyline("10 1 20 1")]),
            dxf(&[&dxf_polyline("10 1")]),
            Imported("1 unreadable POLYLINE vertex was left out of its line"),
        ),
        // LandXML.
        case(
            "LandXML: an unreadable point",
            "a.xml",
            landxml(&cg_points("1 1")),
            landxml(&cg_points("x y")),
            Expect::Classified(LossCode::DroppedFeature, "couldn't be read and was left out"),
        ),
        case(
            "LandXML: a parcel without geometry",
            "a.xml",
            landxml(&format!("{}{parcel}", cg_points("1 1"))),
            landxml(&format!(r#"{}<Parcels><Parcel name="Lot"/></Parcels>"#, cg_points("1 1"))),
            Imported("1 LandXML parcel without CoordGeom was left out"),
        ),
        case(
            "LandXML: heights along an irregular line",
            "a.xml",
            landxml(&irregular_line("<PntList2D>5 12</PntList2D>")),
            landxml(&irregular_line("<PntList3D>5 12 30</PntList3D>")),
            Expect::Kept,
        ),
        case(
            "LandXML: an unreadable point of an irregular line",
            "a.xml",
            landxml(&irregular_line("<PntList2D>5 12 8 9</PntList2D>")),
            landxml(&irregular_line("<PntList2D>5 12 8 x</PntList2D>")),
            Expect::Classified(LossCode::DroppedGeometry, "1 LandXML IrregularLine point couldn't be read"),
        ),
        case(
            "LandXML: unreadable endpoint reference and irregular line point combine into one notice",
            "a.xml",
            landxml(
                r#"<Alignments><Alignment name="Bank"><CoordGeom><Line><Start>0 0</Start><End>0 10</End></Line><IrregularLine><Start>0 10</Start><End>10 10</End><PntList2D>5 12 8 9</PntList2D></IrregularLine></CoordGeom></Alignment></Alignments>"#,
            ),
            landxml(
                r#"<Alignments><Alignment name="Bank"><CoordGeom><Line><Start>0 0</Start><End>0 10</End></Line><IrregularLine><Start>bad</Start><End>10 10</End><PntList2D>5 12 8 x</PntList2D></IrregularLine></CoordGeom></Alignment></Alignments>"#,
            ),
            Expect::Classified(LossCode::DroppedGeometry, "2 LandXML shape points were left out"),
        ),
        // Shapefile. 臺北101 as UTF-8, and in Big5, which isn't UTF-8.
        case(
            "Shapefile: text in a code page it doesn't name",
            "a.zip",
            shapefile_zip("臺北101".as_bytes()),
            shapefile_zip(b"\xbb\x4f\xa5\x5f101"),
            Imported("text value isn't valid UTF-8"),
        ),
        case(
            "Shapefile: a short declared row length",
            "a.zip",
            shapefile_zip(b"abc"),
            {
                let mut entries = rustgis_engine::data::zip::read(&shapefile_zip(b"abc")).unwrap();
                let dbf = &mut entries.iter_mut().find(|(name, _)| name.ends_with(".dbf")).unwrap().1;
                dbf[10..12].copy_from_slice(&3u16.to_le_bytes());
                rustgis_engine::data::zip::write(&entries).unwrap()
            },
            Expect::Classified(LossCode::ChangedRepaired, "deletion flag"),
        ),
        case(
            "Shapefile: a rounded ID",
            "a.zip",
            shapefile_zip_of(b"9223372036854775808", b'N'),
            shapefile_zip_of(b"9223372036854775809", b'N'),
            Expect::Classified(LossCode::ChangedRounded, "1 number was rounded"),
        ),
        case(
            "Shapefile: a zip member that can't be read",
            "a.zip",
            shapefile_zip(b"kept"),
            with_lone_mid(&shapefile_zip(b"kept")),
            Expect::Classified(LossCode::DroppedFeature, "skipped 1 member: lone.mid (no .mif beside it)"),
        ),
        case(
            "Shapefile: a zip past the 32-layer limit",
            "a.zip",
            shapefiles_zip(32),
            shapefiles_zip(33),
            Expect::Classified(LossCode::DroppedOverLimit, "skipped 1 member not read past the 32-layer limit: s32.shp"),
        ),
        case(
            "Shapefile: a memo column",
            "a.zip",
            shapefile_zip(b"0000000001"),
            shapefile_memo_zip(b"0000000001"),
            Expect::Classified(LossCode::DroppedColumn, "1 column isn't read: its values are empty: NAME (memo)"),
        ),
    ];

    out.extend([
        case("DXF: an unreadable supplied height", "a.dxf",
            dxf(&["0 LINE 10 0 20 0 30 0 11 1 21 1"]),
            dxf(&["0 LINE 10 0 20 0 30 bad 11 1 21 1"]),
            Expect::Classified(LossCode::DroppedUnreadableZ, "1 unreadable supplied Z value could not be kept")),
        case("DXF: an unreadable extrusion Z on a circle", "a.dxf",
            dxf(&["0 CIRCLE 10 5 20 0 40 1 210 0 220 0 230 1"]),
            dxf(&["0 CIRCLE 10 5 20 0 40 1 210 0 220 0 230 bad"]),
            Expect::Classified(LossCode::AssumedExtrusionDirection, "1 DXF entity used a fallback direction because extrusion Z (group 230) was unreadable")),
        case("DXF: a polyface face with a missing vertex", "a.dxf",
            dxf(&["0 POLYLINE 70 64 0 VERTEX 70 64 10 0 20 0 0 VERTEX 70 64 10 1 20 0 0 VERTEX 70 64 10 0 20 1 0 VERTEX 70 128 71 1 72 2 73 3 0 VERTEX 70 128 71 1 72 2 73 3 74 0 0 SEQEND"]),
            dxf(&["0 POLYLINE 70 64 0 VERTEX 70 64 10 0 20 0 0 VERTEX 70 64 10 1 20 0 0 VERTEX 70 64 10 0 20 1 0 VERTEX 70 128 71 1 72 2 73 3 0 VERTEX 70 128 71 1 72 2 73 3 74 99 0 SEQEND"]),
            Expect::Classified(LossCode::DroppedRing, "1 polyface face with missing or too few vertices was left out")),
    ]);

    out.extend([
        case(
            "XLSX: a height in WKT",
            "a.xlsx",
            include_bytes!("../../testdata/reading-losses/book-clean.xlsx"),
            include_bytes!("../../testdata/reading-losses/book-z.xlsx"),
            Expect::Kept,
        ),
        case(
            "XLSX: a WKT geometry collection's later members",
            "a.xlsx",
            include_bytes!("../../testdata/reading-losses/book-clean.xlsx"),
            include_bytes!("../../testdata/reading-losses/book-collection.xlsx"),
            Expect::Kept,
        ),
        case(
            "XLSX: an error-valued attribute cell",
            "a.xlsx",
            include_bytes!("../../testdata/reading-losses/book-clean.xlsx"),
            include_bytes!("../../testdata/reading-losses/book-error.xlsx"),
            Imported("1 spreadsheet error cell was read as empty, in 'note'"),
        ),
    ]);

    out.extend([
        case(
            "ODS: a height in WKT",
            "a.ods",
            include_bytes!("../../testdata/reading-losses/book-clean.ods"),
            include_bytes!("../../testdata/reading-losses/book-z.ods"),
            Expect::Kept,
        ),
        case(
            "ODS: a WKT geometry collection's later members",
            "a.ods",
            include_bytes!("../../testdata/reading-losses/book-clean.ods"),
            include_bytes!("../../testdata/reading-losses/book-collection.ods"),
            Expect::Kept,
        ),
    ]);

    out.extend([
        case(
            "XLS: a height in WKT",
            "a.xls",
            include_bytes!("../../testdata/reading-losses/book-clean.xls"),
            include_bytes!("../../testdata/reading-losses/book-z.xls"),
            Expect::Kept,
        ),
        case(
            "XLS: a WKT geometry collection's later members",
            "a.xls",
            include_bytes!("../../testdata/reading-losses/book-clean.xls"),
            include_bytes!("../../testdata/reading-losses/book-collection.xls"),
            Expect::Kept,
        ),
        case(
            "XLSB: a height in WKT",
            "a.xlsb",
            include_bytes!("../../testdata/reading-losses/book-clean.xlsb"),
            include_bytes!("../../testdata/reading-losses/book-z.xlsb"),
            Expect::Kept,
        ),
        case(
            "XLSB: short cell records lose attribute fields and values",
            "a.xlsb",
            include_bytes!("../../testdata/reading-losses/book-clean.xlsb"),
            include_bytes!("../../testdata/reading-losses/book-short.xlsb"),
            Said("unsupported XLSB short-cell records"),
        ),
        case(
            "XLSB: a WKT geometry collection's later members",
            "a.xlsb",
            include_bytes!("../../testdata/reading-losses/book-clean.xlsb"),
            include_bytes!("../../testdata/reading-losses/book-collection.xlsb"),
            Expect::Kept,
        ),
    ]);

    // MapInfo: a Transform clause, in the header.
    let transform = |clause: &str| mif("Point 71 42\n").replace("Columns", &format!("Transform {clause}\nColumns"));
    for (name, lossy, expect) in [
        (
            "MapInfo: a Transform clause that isn't four numbers",
            "-1",
            Expect::Classified(LossCode::AssumedCrs, "the Transform clause isn't four numbers"),
        ),
        (
            "MapInfo: a Transform clause past the largest number",
            "1e308,1,0,0",
            Expect::Classified(LossCode::DroppedGeometry, "the Transform clause gives coordinates too large to hold"),
        ),
    ] {
        let mut c = case(name, "a.mif", transform("-1,0,0,0"), transform(lossy), expect);
        for beside in &mut c.beside {
            beside.push(("a.mid", b"1\n".to_vec()));
        }
        out.push(c);
    }
    // MapInfo: the .mid beside each .mif holds one row per object.
    let mut mapinfo = |name, clean: &str, lossy: &str, mid: &str, expect| {
        let mut c = case(name, "a.mif", mif(clean), mif(lossy), expect);
        for beside in &mut c.beside {
            beside.push(("a.mid", mid.as_bytes().to_vec()));
        }
        out.push(c);
    };
    mapinfo("MapInfo: an unreadable object", "Point 0 0\nPoint 1 1\n", "Point 0 0\nPoint 1 x\n", "1\n2\n", Said("couldn't be read"));
    mapinfo(
        "MapInfo: an arc with equal angles",
        "Arc 0 0 2 2 0 90\n",
        "Arc 0 0 2 2 90 90\n",
        "1\n",
        Imported("1 MapInfo arc object was kept as a row without geometry"),
    );
    mapinfo(
        "MapInfo: a collection of two kinds",
        "Collection 2\nPline 2\n0 0\n1 1\nPline 2\n2 2\n3 3\n",
        "Collection 2\nPline 2\n0 0\n1 1\nMultipoint 1\n2 2\n",
        "1\n",
        Imported("1 MapInfo collection kept only its first kind of geometry"),
    );
    mapinfo(
        "MapInfo: a collection whose parts are all too short",
        "Collection 2\nPline 2\n0 0\n1 1\nPline 2\n2 2\n3 3\n",
        "Collection 2\nPline 1\n0 0\nRegion 1\n2\n0 0\n1 1\n",
        "1\n",
        Imported("1 MapInfo object was kept as a row without geometry because all its parts or rings were too short"),
    );
    mapinfo(
        "MapInfo: a line part of one point",
        "Pline Multiple 2\n2\n0 0\n1 1\n2\n5 5\n6 6\n",
        "Pline Multiple 2\n2\n0 0\n1 1\n1\n5 5\n",
        "1\n",
        Imported("1 MapInfo line part with fewer than two coordinates was omitted"),
    );
    mapinfo(
        "MapInfo: a ring of two points",
        "Region 2\n4\n0 0\n4 0\n4 4\n0 0\n4\n1 1\n2 1\n2 2\n1 1\n",
        "Region 2\n4\n0 0\n4 0\n4 4\n0 0\n2\n1 1\n2 2\n",
        "1\n",
        Imported("1 MapInfo polygon ring with fewer than four coordinates after closure was omitted"),
    );
    // The .mid's bytes, and the character set the .mif names for them.
    type Named<'a> = (&'a str, &'a [u8]);
    let mapinfo_text: [(&str, Named, Named, Expect); 2] = [
        (
            "MapInfo: a character set RustGIS can't read",
            ("WindowsCyrillic", b"\xcc\xee\xf1\xea\xe2\xe0"),
            ("LMBCS", b"\xcc\xee\xf1\xea\xe2\xe0"),
            Expect::Classified(LossCode::AssumedEncoding, "'LMBCS' isn't one RustGIS reads"),
        ),
        (
            "MapInfo: a byte its character set doesn't have",
            ("WindowsGreek", b"\xc1\xe8\xde\xed\xe1"),
            ("WindowsGreek", b"\xc1\xe8\xde\xed\xd2"),
            Expect::Classified(LossCode::ChangedEncoding, "1 character of the file's text couldn't be read as windows-1253"),
        ),
    ];
    for (name, clean, lossy, expect) in mapinfo_text {
        let mif = |set: &str| {
            format!("Version 300\nCharset \"{set}\"\nCoordSys Earth Projection 1, 104\nColumns 1\n  name Char(9)\nData\nPoint 0 0\n")
        };
        let mut c = case(name, "a.mif", mif(clean.0), mif(lossy.0), expect);
        for (beside, text) in c.beside.iter_mut().zip([clean.1, lossy.1]) {
            beside.push(("a.mid", [b"\"", text, b"\"\n"].concat()));
        }
        out.push(c);
    }
    // The archive path must report the same losses as the loose KML reader. Derive both
    // fixtures from each KML row so a new loss cannot be tested in only one container.
    let kmz = out
        .iter()
        .filter(|c| c.file == "a.kml")
        .map(|c| Case {
            name: c.name,
            file: "a.kmz",
            clean: rustgis_engine::data::zip::write(&[("doc.kml".into(), c.clean.clone())]).unwrap(),
            lossy: rustgis_engine::data::zip::write(&[("doc.kml".into(), c.lossy.clone())]).unwrap(),
            beside: [Vec::new(), Vec::new()],
            expect: c.expect,
            extra_notices: c.extra_notices,
        })
        .collect::<Vec<_>>();
    out.extend(kmz);
    out.extend([
        case("CityJSON: varying line heights", "a.city.json", cityjson(0), cityjson(5), Expect::Kept),
        case("CityGML: varying line heights", "a.gml", citygml(0), citygml(5), Expect::Kept),
        case("GeoPackage: a height", "a.gpkg", gpkg(fixture_dir, false), gpkg(fixture_dir, true), Expect::Kept),
        case(
            "FlatGeobuf: a height",
            "a.fgb",
            include_bytes!("../../testdata/reading-losses/xy.fgb"),
            include_bytes!("../../testdata/reading-losses/xyz.fgb"),
            Expect::Kept,
        ),
        case(
            "GeoParquet: a height",
            "a.parquet",
            include_bytes!("../../testdata/reading-losses/xy.parquet"),
            include_bytes!("../../testdata/reading-losses/xyz.parquet"),
            Expect::Kept,
        ),
        case(
            "FileGDB: a height",
            "a.gdb",
            include_bytes!("../../testdata/reading-losses/xy.gdb.zip"),
            include_bytes!("../../testdata/reading-losses/xyz.gdb.zip"),
            Expect::Kept,
        ),
        case("GeoPackage: a row without geometry", "a.gpkg", gpkg_rows(fixture_dir, false), gpkg_rows(fixture_dir, true), Expect::Kept),
        case(
            "GeoPackage: a feature view that can't be read",
            "a.gpkg",
            gpkg_view(fixture_dir, false),
            gpkg_view(fixture_dir, true),
            Expect::Classified(LossCode::DroppedFeature, "Requirement 150"),
        ),
        case(
            "GeoPackage: an attribute view that can't be read",
            "a.gpkg",
            gpkg_attribute_view(fixture_dir, false),
            gpkg_attribute_view(fixture_dir, true),
            Expect::Classified(LossCode::DroppedFeature, "no such table"),
        ),
        case(
            "GeoPackage: a generated column",
            "a.gpkg",
            gpkg_generated(fixture_dir, false),
            gpkg_generated(fixture_dir, true),
            Expect::Classified(LossCode::DroppedColumn, "twice (generated)"),
        ),
        case(
            "GeoPackage: the undefined Cartesian system",
            "a.gpkg",
            gpkg_in(fixture_dir, 4326),
            gpkg_in(fixture_dir, -1),
            Expect::Classified(LossCode::AssumedEngineeringCrs, "local engineering system in metres"),
        ),
        case(
            "GeoParquet: a vertical system it can't read",
            "a.parquet",
            parquet_compound(false),
            parquet_compound(true),
            Expect::Classified(LossCode::DroppedVerticalCrs, "vertical system for heights can't be read"),
        ),
        case("GeoParquet: a row without geometry", "a.parquet", parquet_rows(false), parquet_rows(true), Expect::Kept),
        case(
            "GeoParquet: an infinite height",
            "a.parquet",
            parquet_height(false),
            parquet_height(true),
            Expect::Classified(LossCode::DroppedZm, "infinite Z or M values"),
        ),
    ]);
    // Independently encoded shapes: scalar Z, scalar M, and arrays with/without optional M.
    for (name, clean, lossy, clean_index, lossy_index) in [
        (
            "Shapefile: a point height",
            include_bytes!("../../testdata/reading-losses/shp-point-xy.shp").as_slice(),
            include_bytes!("../../testdata/reading-losses/shp-point-z.shp").as_slice(),
            include_bytes!("../../testdata/reading-losses/shp-point-xy.shx"),
            include_bytes!("../../testdata/reading-losses/shp-point-z.shx"),
        ),
        (
            "Shapefile: a point measure",
            include_bytes!("../../testdata/reading-losses/shp-point-xy.shp").as_slice(),
            include_bytes!("../../testdata/reading-losses/shp-point-m.shp").as_slice(),
            include_bytes!("../../testdata/reading-losses/shp-point-xy.shx"),
            include_bytes!("../../testdata/reading-losses/shp-point-m.shx"),
        ),
        (
            "Shapefile: line heights without measures",
            include_bytes!("../../testdata/reading-losses/shp-line-xy.shp").as_slice(),
            include_bytes!("../../testdata/reading-losses/shp-line-z.shp").as_slice(),
            include_bytes!("../../testdata/reading-losses/shp-line-xy.shx"),
            include_bytes!("../../testdata/reading-losses/shp-line-z.shx"),
        ),
        (
            "Shapefile: line heights and measures",
            include_bytes!("../../testdata/reading-losses/shp-line-xy.shp").as_slice(),
            include_bytes!("../../testdata/reading-losses/shp-line-zm.shp").as_slice(),
            include_bytes!("../../testdata/reading-losses/shp-line-xy.shx"),
            include_bytes!("../../testdata/reading-losses/shp-line-zm.shx"),
        ),
    ] {
        let mut c = case(name, "a.shp", clean, lossy, Expect::Kept);
        for (beside, index) in c.beside.iter_mut().zip([clean_index, lossy_index]) {
            beside.extend([
                ("a.shx", index.to_vec()),
                ("a.dbf", include_bytes!("../../testdata/reading-losses/shp-row.dbf").to_vec()),
                ("a.cpg", b"UTF-8\n".to_vec()),
                ("a.prj", br#"GEOGCS["WGS 84",DATUM["WGS_1984",SPHEROID["WGS 84",6378137,298.257223563]],PRIMEM["Greenwich",0],UNIT["degree",0.0174532925199433]]"#.to_vec()),
            ]);
        }
        out.push(c);
    }
    out
}

/// The same city-model line with two different vertex-height sequences.
fn cityjson(z: i32) -> String {
    json!({
        "type": "CityJSON", "version": "2.0",
        "transform": {"scale": [1, 1, 1], "translate": [0, 0, 0]},
        "metadata": {"referenceSystem": "https://www.opengis.net/def/crs/EPSG/0/4326"},
        "vertices": [[1, 2, 0], [3, 4, z]],
        "CityObjects": {"road": {"type": "Road", "geometry": [{"type": "MultiLineString", "lod": "0", "boundaries": [[0, 1]]}]}}
    })
    .to_string()
}

/// CityGML's line path shares the height policy with CityJSON but has its own parser.
fn citygml(z: i32) -> String {
    format!(
        r#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"
        xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml">
        <gml:boundedBy><gml:Envelope srsName="EPSG:4326" srsDimension="3">
        <gml:lowerCorner>1 2 0</gml:lowerCorner><gml:upperCorner>3 4 5</gml:upperCorner>
        </gml:Envelope></gml:boundedBy><core:cityObjectMember><bldg:Building gml:id="line">
        <bldg:lod1MultiCurve><gml:MultiCurve><gml:curveMember><gml:LineString>
        <gml:posList>1 2 0 3 4 {z}</gml:posList></gml:LineString></gml:curveMember></gml:MultiCurve>
        </bldg:lod1MultiCurve></bldg:Building></core:cityObjectMember></core:CityModel>"#
    )
}

/// What [`gpkg`] holds with a height.
pub(super) fn raised() -> rustgis_engine::data::Dataset {
    use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops};
    let mut ds = Dataset::new("points", GeometryType::Point, Vec::new());
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), Vec::new());
    let shape = Shape::with_zm(Geometry::Point(Coord::new(1.0, 2.0)), Zm::new(Some(vec![3.0]), None).unwrap()).unwrap();
    ds.features.set_shape(0, Some(shape), &mut ZmDrops::default());
    ds
}

/// The FlatGeobuf case GDAL wrote says nothing as its height is kept, value for value.
#[test]
fn the_flatgeobuf_case_keeps_its_height() {
    let root = std::env::temp_dir().join(format!("rustgis-fgb-height-{}", std::process::id()));
    let all = cases(&root.join("fixtures"));
    let case = all.iter().find(|c| c.name == "FlatGeobuf: a height").unwrap();
    let mut kept = None;
    read_keeping(&root.join("case"), case.file, &case.lossy, &case.beside[1], &mut kept).unwrap().unwrap();
    let held = |ds: &rustgis_engine::data::Dataset| {
        ds.features.rows().map(|r| (r.geometry().map(Cow::into_owned), r.zm().map(Cow::into_owned))).collect::<Vec<_>>()
    };
    assert_eq!(held(&kept.unwrap()), held(&raised()));
    let _ = std::fs::remove_dir_all(root);
}

/// An independently encoded ISO WKB point in a minimal GeoPackage. Do not use the 2D
/// RustGIS exporter: it cannot produce the height whose loss this pair exercises.
fn gpkg(dir: &std::path::Path, z: bool) -> Vec<u8> {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(if z { "xyz.gpkg" } else { "xy.gpkg" });
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(
        "PRAGMA application_id = 1196444487;
         CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY, organization TEXT, organization_coordsys_id INTEGER, definition TEXT, description TEXT);
         INSERT INTO gpkg_spatial_ref_sys VALUES ('WGS 84', 4326, 'EPSG', 4326, '', '');
         CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT, identifier TEXT, description TEXT, last_change TEXT, min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
         INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('points', 'features', 4326);
         CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, geometry_type_name TEXT, srs_id INTEGER, z TINYINT, m TINYINT);
         CREATE TABLE points (fid INTEGER PRIMARY KEY, geom BLOB);"
    ).unwrap();
    c.execute("INSERT INTO gpkg_geometry_columns VALUES ('points', 'geom', 'POINT', 4326, ?1, 0)", [i32::from(z)]).unwrap();
    let mut blob = b"GP\x00\x01".to_vec();
    blob.extend(4326i32.to_le_bytes());
    blob.push(1); // Little-endian WKB, Point or PointZ.
    blob.extend(if z { 1001u32 } else { 1u32 }.to_le_bytes());
    blob.extend(1.0f64.to_le_bytes());
    blob.extend(2.0f64.to_le_bytes());
    if z {
        blob.extend(3.0f64.to_le_bytes());
    }
    c.execute("INSERT INTO points VALUES (1, ?1)", [&blob]).unwrap();
    c.close().unwrap();
    std::fs::read(path).unwrap()
}

/// A point in the system `srs_id` names: WGS 84 (4326), or the undefined Cartesian one (-1), which
/// is read as a local engineering drawing in metres, a unit the file doesn't give (#1971).
fn gpkg_in(dir: &std::path::Path, srs_id: i32) -> Vec<u8> {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(format!("srs{srs_id}.gpkg"));
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(
        "PRAGMA application_id = 1196444487;
         CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY, organization TEXT, organization_coordsys_id INTEGER, definition TEXT, description TEXT);
         INSERT INTO gpkg_spatial_ref_sys VALUES ('WGS 84', 4326, 'EPSG', 4326, '', '');
         INSERT INTO gpkg_spatial_ref_sys VALUES ('Undefined cartesian SRS', -1, 'NONE', -1, 'undefined', '');
         CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT, identifier TEXT, description TEXT, last_change TEXT, min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
         CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, geometry_type_name TEXT, srs_id INTEGER, z TINYINT, m TINYINT);
         CREATE TABLE points (fid INTEGER PRIMARY KEY, geom BLOB);",
    )
    .unwrap();
    c.execute("INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('points', 'features', ?1)", [srs_id]).unwrap();
    c.execute("INSERT INTO gpkg_geometry_columns VALUES ('points', 'geom', 'POINT', ?1, 0, 0)", [srs_id]).unwrap();
    let mut blob = b"GP\x00\x01".to_vec();
    blob.extend(srs_id.to_le_bytes());
    blob.push(1); // Little-endian WKB Point.
    blob.extend(1u32.to_le_bytes());
    blob.extend(1.0f64.to_le_bytes());
    blob.extend(2.0f64.to_le_bytes());
    c.execute("INSERT INTO points VALUES (1, ?1)", [&blob]).unwrap();
    c.close().unwrap();
    std::fs::read(path).unwrap()
}

/// A point with `n` = 1 and, with `unplaced`, a row without geometry with `n` = 2.
pub(super) fn rows(unplaced: bool) -> rustgis_engine::data::Dataset {
    use rustgis_engine::data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    let mut ds = Dataset::new("a", GeometryType::Point, vec![Field::new("n", FieldType::Integer)]);
    ds.push(Some(Geometry::Point(Coord::new(1.0, 2.0))), vec![Value::Int(1)]);
    if unplaced {
        ds.push(None, vec![Value::Int(2)]);
    }
    ds
}

/// [`rows`] as a GeoPackage written by RustGIS.
fn gpkg_rows(dir: &std::path::Path, unplaced: bool) -> Vec<u8> {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(if unplaced { "unplaced.gpkg" } else { "placed.gpkg" });
    rustgis_engine::data::source::gpkg::write(&rows(unplaced), &path).unwrap();
    std::fs::read(path).unwrap()
}

/// [`rows`] as a GeoPackage; with `bad_view`, also a view of them whose first column has one value
/// in every row, so it can't key the features. The view sorts before the table, so that an upload,
/// which takes one table, passes it over too.
fn gpkg_view(dir: &std::path::Path, bad_view: bool) -> Vec<u8> {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(if bad_view { "bad-view.gpkg" } else { "no-view.gpkg" });
    rustgis_engine::data::source::gpkg::write(&rows(true), &path).unwrap();
    if bad_view {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE VIEW Bad AS SELECT 1 AS id, geom FROM a;
             INSERT INTO gpkg_contents (table_name, data_type, identifier, srs_id) VALUES ('Bad', 'features', 'Bad', 4326);
             INSERT INTO gpkg_geometry_columns VALUES ('Bad', 'geom', 'POINT', 4326, 0, 0);",
        )
        .unwrap();
        c.close().unwrap();
    }
    std::fs::read(path).unwrap()
}

/// A GeoPackage of one feature table; with `generated`, one of its columns is computed.
fn gpkg_generated(dir: &std::path::Path, generated: bool) -> Vec<u8> {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(if generated { "generated.gpkg" } else { "stored.gpkg" });
    rustgis_engine::data::source::gpkg::write(&rows(true), &path).unwrap();
    if generated {
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch("ALTER TABLE a ADD COLUMN twice INTEGER AS (fid * 2) VIRTUAL;").unwrap();
        c.close().unwrap();
    }
    std::fs::read(path).unwrap()
}

/// A GeoPackage of one feature table and an attribute table; with `bad_view`, also an attribute
/// view whose first column is text, so it has no key.
fn gpkg_attribute_view(dir: &std::path::Path, bad_view: bool) -> Vec<u8> {
    std::fs::create_dir_all(dir).unwrap();
    let path = dir.join(if bad_view { "bad-attributes.gpkg" } else { "attributes.gpkg" });
    rustgis_engine::data::source::gpkg::write(&rows(true), &path).unwrap();
    let c = rusqlite::Connection::open(&path).unwrap();
    c.execute_batch(
        "CREATE TABLE t (id INTEGER PRIMARY KEY, name TEXT);
         INSERT INTO t VALUES (1, 'one');
         INSERT INTO gpkg_contents (table_name, data_type, identifier) VALUES ('t', 'attributes', 't');",
    )
    .unwrap();
    if bad_view {
        c.execute_batch(
            "CREATE VIEW Bad AS SELECT name FROM missing;
             INSERT INTO gpkg_contents (table_name, data_type, identifier) VALUES ('Bad', 'attributes', 'Bad');",
        )
        .unwrap();
    }
    c.close().unwrap();
    std::fs::read(path).unwrap()
}

/// A point in EPSG:7415, a compound system, as a GeoParquet file written by RustGIS; with
/// `unreadable`, its vertical part has no `coordinate_system`, so no unit.
fn parquet_compound(unreadable: bool) -> Vec<u8> {
    use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType, raster::Crs};
    let mut ds = Dataset::new("a", GeometryType::Point, Vec::new());
    ds.push(Some(Geometry::Point(Coord::new(155_000.0, 463_000.0))), Vec::new());
    let mut bytes = rustgis_engine::data::source::parquet::write_in(&ds, Crs::Epsg(7415)).unwrap();
    if unreadable {
        // The vertical part comes after the horizontal one, and the metadata after the data. As
        // long as before, so nothing else in the file moves.
        let key = b"\"coordinate_system\"";
        let at = bytes.windows(key.len()).rposition(|w| w == key).unwrap();
        bytes[at..at + key.len()].copy_from_slice(b"\"coordinate_nothin\"");
    }
    bytes
}

/// A point with a height as a GeoParquet file written by RustGIS, the height then made `infinite`.
fn parquet_height(infinite: bool) -> Vec<u8> {
    use rustgis_engine::data::{Coord, Dataset, Geometry, GeometryType, Shape, Zm, ZmDrops};
    // Eight bytes like no others in the file, which holds a page this small as it is.
    let height = f64::from_le_bytes([0x11, 0x92, 0x23, 0xa4, 0x35, 0xb6, 0x47, 0x40]);
    let point = Geometry::Point(Coord::new(1.0, 2.0));
    let mut ds = Dataset::new("a", GeometryType::Point, Vec::new());
    ds.push(Some(point.clone()), Vec::new());
    let shape = Shape::with_zm(point, Zm::new(Some(vec![height]), None).unwrap()).unwrap();
    ds.features.set_shape(0, Some(shape), &mut ZmDrops::default());
    let mut bytes = rustgis_engine::data::source::parquet::write(&ds).unwrap();
    if infinite {
        let at = bytes.windows(8).position(|w| w == height.to_le_bytes()).unwrap();
        bytes[at..at + 8].copy_from_slice(&f64::INFINITY.to_le_bytes());
    }
    bytes
}

/// [`rows`] as a GeoParquet file written by RustGIS.
fn parquet_rows(unplaced: bool) -> Vec<u8> {
    rustgis_engine::data::source::parquet::write(&rows(unplaced)).unwrap()
}

/// Both Shapefile inputs must retain the one attribute row and every XY vertex, through
/// the native reader and the command. A notice over an empty or partial import isn't enough.
fn check_shapefile_xy(ds: &rustgis_engine::data::Dataset, shape_type: Option<u8>) -> std::io::Result<()> {
    use rustgis_engine::data::{Geometry, Value};
    use rustgis_engine::geom::Coord;
    let expected = match shape_type {
        Some(1 | 11 | 21) => Geometry::Point(Coord::new(1.0, 2.0)),
        Some(3 | 13) => Geometry::Line(vec![vec![Coord::new(1.0, 2.0), Coord::new(3.0, 4.0)]]),
        _ => return Err(std::io::Error::other("Shapefile fixture has the wrong geometry type")),
    };
    if ds.features.len() != 1 || ds.features[0].geometry.as_ref() != Some(&expected) || ds.features[0].attrs != vec![Value::Int(1)] {
        return Err(std::io::Error::other("Shapefile fixture didn't retain its XY geometry and ID"));
    }
    Ok(())
}

/// Workbooks which import retain the point and two attributes; unsupported short cells are refused.
fn check_workbook(ds: &rustgis_engine::data::Dataset, collection: bool, height: bool) -> std::io::Result<()> {
    use rustgis_engine::data::{Field, FieldType, Geometry, Value};
    use rustgis_engine::geom::Coord;
    let fields = vec![Field::new("id", FieldType::Integer), Field::new("note", FieldType::Text)];
    let attrs = vec![Value::Int(7), Value::Null];
    let geometry = if collection {
        Geometry::MultiPoint(vec![Coord::new(1.0, 2.0), Coord::new(3.0, 4.0)])
    } else {
        Geometry::Point(Coord::new(1.0, 2.0))
    };
    let z = ds.features.zm(0);
    if z.as_deref().and_then(rustgis_engine::data::Zm::z) != height.then_some([3.0].as_slice())
        || ds.fields != fields
        || ds.features.len() != 1
        || ds.features[0].geometry != Some(geometry)
        || ds.features[0].attrs != attrs
    {
        return Err(std::io::Error::other(format!(
            "spreadsheet fixture has unexpected retained data: fields={:?}, features={:?}",
            ds.fields, ds.features
        )));
    }
    Ok(())
}

/// Checks attributes and both heights of the DXF line.
fn check_dxf_height(ds: &rustgis_engine::data::Dataset, end_z: f64) -> std::io::Result<()> {
    use rustgis_engine::data::{Geometry, Value};
    use rustgis_engine::geom::Coord;
    let names: Vec<&str> = ds.fields.iter().map(|f| f.name.as_str()).collect();
    if names != ["layer", "entity", "color", "linetype", "text", "height", "rotation", "block", "elevation", "paperspace"]
        || ds.features.len() != 1
        || ds.features[0].geometry != Some(Geometry::Line(vec![vec![Coord::new(0.0, 0.0), Coord::new(1.0, 1.0)]]))
        || ds.features.zm(0).as_deref().and_then(rustgis_engine::data::Zm::z) != Some([5.0, end_z].as_slice())
        || ds.features[0].attrs
            != [
                Value::Text("0".into()),
                Value::Text("LINE".into()),
                Value::Int(7),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Float(5.0),
                Value::Bool(false),
            ]
    {
        return Err(std::io::Error::other(format!("DXF height fixture retained unexpected data: {ds:?}")));
    }
    Ok(())
}

/// A damaged middle vertex leaves both endpoints, the drawing CRS and every attribute intact.
fn check_dxf_vertex(ds: &rustgis_engine::data::Dataset, lossy: bool) -> std::io::Result<()> {
    use rustgis_engine::data::raster::Crs;
    use rustgis_engine::data::{Geometry, Value};
    use rustgis_engine::geom::Coord;
    let mut points = vec![Coord::new(0.0, 0.0)];
    if !lossy {
        points.push(Coord::new(1.0, 1.0));
    }
    points.push(Coord::new(2.0, 2.0));
    let names: Vec<&str> = ds.fields.iter().map(|f| f.name.as_str()).collect();
    if names != ["layer", "entity", "color", "linetype", "text", "height", "rotation", "block", "elevation", "paperspace"]
        || ds.features.len() != 1
        || ds.held_in != Crs::LonLat
        || ds.zm_dropped
        || ds.features[0].geometry != Some(Geometry::Line(vec![points]))
        || ds.features[0].attrs
            != [
                Value::Text("0".into()),
                Value::Text("POLYLINE".into()),
                Value::Int(7),
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Null,
                Value::Float(0.0),
                Value::Bool(false),
            ]
    {
        return Err(std::io::Error::other(format!("DXF vertex fixture retained unexpected data: {ds:?}")));
    }
    Ok(())
}

/// The PBF variants differ only in the height or measure `content` has, which is kept as `zm`.
fn check_feature_pbf(ds: &rustgis_engine::data::Dataset, content: &[u8]) -> std::io::Result<()> {
    use rustgis_engine::data::{Field, FieldType, Geometry, GeometryType, Value, Zm};
    use rustgis_engine::geom::Coord;
    let (xyz, xym) = (
        include_bytes!("../../testdata/reading-losses/feature-xyz.pbf") as &[u8],
        include_bytes!("../../testdata/reading-losses/feature-xym.pbf") as &[u8],
    );
    let list = |of: &[u8]| (content == of).then(|| vec![37.0]);
    let zm = Zm::new(list(xyz), list(xym)).ok();
    if ds.geometry_type != GeometryType::Point
        || ds.fields != [Field::new("id", FieldType::Integer), Field::new("name", FieldType::Text)]
        || ds.features.len() != 1
        || ds.features.zm(0).as_deref() != zm.as_ref()
        || ds.features[0].id != 1
        || ds.features[0].geometry != Some(Geometry::Point(Coord::new(11.5, 17.5)))
        || ds.features[0].attrs != [Value::Int(7), Value::Text("Place".into())]
        || ds.zm_dropped
    {
        return Err(std::io::Error::other(format!("feature-service PBF retained unexpected data: {ds:?}")));
    }
    Ok(())
}

/// What `layer.addData` did with a file: the notices it gave and whether it added a layer or table,
/// or why it refused the file.
pub(super) type SaidNotices = Vec<(String, Option<LossCode>)>;
pub(super) type Reading = Result<(SaidNotices, bool), String>;

/// Writes `file` with `content`, and `beside`, into `dir` (emptied first) and reads it. `Err` when
/// the fixture can't be prepared: a failure of the test, never taken for a refusal. Each file of a
/// case is read from the same `dir`, so notices naming its path are the same for both.
/// A `.gdb` fixture is stored as a ZIP of its table files, extracted and checked with the native
/// reader before the command opens it, so an optional GDAL fallback cannot mask a regression.
pub(super) fn read(dir: &std::path::Path, file: &str, content: &[u8], beside: &[(&str, Vec<u8>)]) -> std::io::Result<Reading> {
    read_keeping(dir, file, content, beside, &mut None)
}

/// [`read`], putting in `kept` the layer it added when it added exactly one.
pub(super) fn read_keeping(
    dir: &std::path::Path,
    file: &str,
    content: &[u8],
    beside: &[(&str, Vec<u8>)],
    kept: &mut Option<rustgis_engine::data::Dataset>,
) -> std::io::Result<Reading> {
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir)?;
    for (name, bytes) in beside {
        std::fs::write(dir.join(name), bytes)?;
    }
    let path = dir.join(file);
    let short_cells = content == include_bytes!("../../testdata/reading-losses/book-short.xlsb");
    // The committed shapes, whose one point or line and ID are checked; GDAL writes others.
    let shp_fixture = file.ends_with(".shp")
        && beside.iter().any(|(name, bytes)| *name == "a.dbf" && bytes == include_bytes!("../../testdata/reading-losses/shp-row.dbf"));
    if file.ends_with(".gdb") {
        // The archive is fixture storage only: RustGIS opens the extracted folder. Its ZIP
        // importer deliberately refuses FileGDB folders, so do not test that refusal as a loss.
        std::fs::create_dir_all(&path)?;
        for (name, bytes) in rustgis_engine::data::zip::read(content).map_err(std::io::Error::other)? {
            if std::path::Path::new(&name).components().count() != 1
                || !matches!(std::path::Path::new(&name).components().next(), Some(std::path::Component::Normal(_)))
            {
                return Err(std::io::Error::other("a FileGDB fixture member isn't a plain file name"));
            }
            std::fs::write(path.join(name), bytes)?;
        }
        // GDAL can supply the same loss notice if the native reader fails. Treat a native
        // failure as fixture preparation failure, never as an acceptable import refusal.
        let native = rustgis_engine::data::filegdb::read_dir(&path, None)
            .map_err(|e| std::io::Error::other(format!("native FileGDB fixture: {e}")))?;
        if native.layers.len() != 1 || !native.unread.is_empty() || !native.refused.is_empty() || !native.notes.is_empty() {
            return Err(std::io::Error::other(format!(
                "native FileGDB fixture wasn't read completely: {:?} {:?} {:?}",
                native.unread, native.refused, native.notes
            )));
        }
    } else {
        std::fs::write(&path, content)?;
    }
    let collection = content == b"wkt,id\n\"GEOMETRYCOLLECTION(POINT(1 2),POINT(3 4))\",1\n"
        || content == include_bytes!("../../testdata/reading-losses/book-collection.xlsx")
        || content == include_bytes!("../../testdata/reading-losses/book-collection.ods")
        || content == include_bytes!("../../testdata/reading-losses/book-collection.xls")
        || content == include_bytes!("../../testdata/reading-losses/book-collection.xlsb");
    let csv_collection = file.ends_with(".csv") && (collection || content == b"wkt,id\n\"GEOMETRYCOLLECTION(POINT(1 2))\",1\n");
    if csv_collection {
        let (native, report) = rustgis_engine::data::io::read_path(&path).map_err(std::io::Error::other)?;
        use rustgis_engine::data::{Coord, Geometry};
        let geometry = if collection {
            Geometry::MultiPoint(vec![Coord::new(1.0, 2.0), Coord::new(3.0, 4.0)])
        } else {
            Geometry::Point(Coord::new(1.0, 2.0))
        };
        if native.features.len() != 1
            || native.features[0].geometry != Some(geometry)
            || native.features[0].attrs != [rustgis_engine::data::Value::Int(1)]
            || report.skipped != 0
            || !report.messages.is_empty()
        {
            return Err(std::io::Error::other(format!("CSV collection retained data or notice differs: {native:?}, {report:?}")));
        }
    }
    let csv_extra = file == "a.csv" && (content == b"lon,lat\n1,2\n" || content == b"lon,lat\n1,2,lost\n");
    let extra_note = "1 cell past the header's 2 columns was omitted in 1 row";
    let extra_messages = if content == b"lon,lat\n1,2,lost\n" { vec![extra_note] } else { vec![] };
    let dbf = file == "a.dbf";
    let dbf_invalid = dbf && content == dbf_date(true);
    let dbf_messages = if dbf_invalid { vec!["a: 1 value isn't a date and was read as empty, in 'day'"] } else { vec![] };
    if csv_extra || dbf {
        let (native, report) = rustgis_engine::data::io::read_path(&path).map_err(std::io::Error::other)?;
        if csv_extra {
            check_csv_extra(&native)?;
        } else {
            check_dbf_date(&native, dbf_invalid)?;
        }
        let expected = if csv_extra { &extra_messages } else { &dbf_messages };
        let code = if csv_extra { LossCode::DroppedExtraAttributes } else { LossCode::DroppedValue };
        let coded = report.messages.iter().all(|m| m.loss == Some(code));
        if report.skipped != 0 || report.messages.texts().collect::<Vec<_>>() != *expected || !coded {
            return Err(std::io::Error::other(format!("tabular native report: {report:?}")));
        }
    }
    if shp_fixture {
        let (native, report) =
            rustgis_engine::data::io::read_path(&path).map_err(|e| std::io::Error::other(format!("native Shapefile fixture: {e}")))?;
        check_shapefile_xy(&native, content.get(32).copied())?;
        if native.zm_dropped || report.messages.iter().any(|m| m.contains("Z or M")) {
            return Err(std::io::Error::other(format!("native Shapefile fixture has the wrong loss report: {report:?}")));
        }
        if report.skipped != 0 {
            return Err(std::io::Error::other("native Shapefile fixture skipped a record"));
        }
    }
    if rustgis_engine::data::sheets::is_sheet_name(file) && !short_cells {
        let (native, report) = rustgis_engine::data::sheets::read(content, "a", None, &Default::default())
            .map_err(|e| std::io::Error::other(format!("native spreadsheet fixture: {e}")))?;
        let height = content == include_bytes!("../../testdata/reading-losses/book-z.xlsx")
            || content == include_bytes!("../../testdata/reading-losses/book-z.ods")
            || content == include_bytes!("../../testdata/reading-losses/book-z.xls")
            || content == include_bytes!("../../testdata/reading-losses/book-z.xlsb");
        let errors = content == include_bytes!("../../testdata/reading-losses/book-error.xlsx");
        check_workbook(&native, collection, height)?;
        if errors
            && (report.messages.texts().collect::<Vec<_>>() != ["1 spreadsheet error cell was read as empty, in 'note'"]
                || report.messages[0].loss != Some(LossCode::DroppedValue))
        {
            return Err(std::io::Error::other(format!("native spreadsheet error notice: {report:?}")));
        }
        if report.skipped != 0 || native.zm_dropped || (!errors && !report.messages.is_empty()) {
            return Err(std::io::Error::other(format!("native spreadsheet fixture has the wrong loss report: {report:?}")));
        }
    }
    let feature_pbf = file == "a.feature.pbf";
    if feature_pbf {
        let (native, report) = rustgis_engine::data::esripbf::read(content, "a").map_err(std::io::Error::other)?;
        check_feature_pbf(&native, content)?;
        if report.skipped != 0 || !report.messages.is_empty() {
            return Err(std::io::Error::other(format!("feature-service PBF has the wrong native report: {report:?}")));
        }
    }
    let dxf_lossy = file == "a.dxf" && content == dxf(&["0 LINE 8 0 10 0 20 0 30 5 11 1 21 1 31 9"]).as_bytes();
    let dxf_height = dxf_lossy || (file == "a.dxf" && content == dxf(&["0 LINE 8 0 10 0 20 0 30 5 11 1 21 1 31 5"]).as_bytes());
    let mut dxf_messages = vec![
        "a DXF drawing doesn't say its coordinate system (give \"crs\", such as EPSG:2263): coordinates are kept as they are".to_string(),
    ];
    let dxf_vertex_lossy = file == "a.dxf" && content == dxf(&[&dxf_polyline("10 1")]).as_bytes();
    let dxf_vertex = dxf_vertex_lossy || (file == "a.dxf" && content == dxf(&[&dxf_polyline("10 1 20 1")]).as_bytes());
    if dxf_vertex_lossy {
        dxf_messages.push("1 unreadable POLYLINE vertex was left out of its line".into());
    }
    if dxf_vertex {
        let native = rustgis_engine::data::dxf::read(file, content, &Default::default()).map_err(std::io::Error::other)?;
        if native.len() != 1 || native[0].1.skipped != 0 || native[0].1.messages.texts().collect::<Vec<_>>() != dxf_messages {
            return Err(std::io::Error::other(format!("DXF vertex native report: {native:?}")));
        }
        check_dxf_vertex(&native[0].0, dxf_vertex_lossy)?;
    }
    if dxf_height {
        let native = rustgis_engine::data::dxf::read(file, content, &Default::default()).map_err(std::io::Error::other)?;
        let expected: Vec<Option<LossCode>> = dxf_messages.iter().map(|m| dxf_code(m)).collect();
        if native.len() != 1
            || native[0].1.skipped != 0
            || native[0].1.messages.texts().collect::<Vec<_>>() != dxf_messages
            || native[0].1.messages.iter().map(|m| m.loss).collect::<Vec<_>>() != expected
        {
            return Err(std::io::Error::other(format!("DXF height native report: {native:?}")));
        }
        check_dxf_height(&native[0].0, if dxf_lossy { 9.0 } else { 5.0 })?;
    }
    let mut s = Session::new(Project::default());
    // Layers and standalone tables (what a file without geometry adds).
    let held = |s: &Session| s.map().layers.len() + s.project.tables.len();
    let before = held(&s);
    let mark = s.notice_mark();
    if let Err(e) = s.run("layer.addData", &json!({"path": path})) {
        return Ok(Err(e));
    }
    if csv_extra || dbf {
        let expected = if csv_extra { &extra_messages } else { &dbf_messages };
        if s.notices_since(mark).iter().map(|n| n.text.as_str()).collect::<Vec<_>>() != *expected {
            return Err(std::io::Error::other(format!("tabular command notices: {:?}", s.notices_since(mark))));
        }
        if csv_extra {
            if s.map().layers.len() != 1 || !s.project.tables.is_empty() {
                return Err(std::io::Error::other("CSV extra-cell pair didn't add exactly one layer"));
            }
            check_csv_extra(&s.map().layers[0].dataset)?;
        } else {
            if !s.map().layers.is_empty() || s.project.tables.len() != 1 {
                return Err(std::io::Error::other("DBF date pair didn't add exactly one standalone table"));
            }
            check_dbf_date(&s.project.tables[0].dataset, dbf_invalid)?;
        }
    }
    if shp_fixture {
        if s.map().layers.len() != 1 {
            return Err(std::io::Error::other("Shapefile fixture didn't add exactly one layer"));
        }
        check_shapefile_xy(&s.map().layers[0].dataset, content.get(32).copied())?;
    }
    if rustgis_engine::data::sheets::is_sheet_name(file) {
        if s.map().layers.len() != 1 || !s.project.tables.is_empty() {
            return Err(std::io::Error::other("spreadsheet fixture didn't add exactly one layer"));
        }
        let height = content == include_bytes!("../../testdata/reading-losses/book-z.xlsx")
            || content == include_bytes!("../../testdata/reading-losses/book-z.ods")
            || content == include_bytes!("../../testdata/reading-losses/book-z.xls")
            || content == include_bytes!("../../testdata/reading-losses/book-z.xlsb");
        check_workbook(&s.map().layers[0].dataset, collection, height)?;
        if (content == include_bytes!("../../testdata/reading-losses/book-clean.xlsx")
            || content == include_bytes!("../../testdata/reading-losses/book-clean.ods")
            || content == include_bytes!("../../testdata/reading-losses/book-clean.xls")
            || content == include_bytes!("../../testdata/reading-losses/book-clean.xlsb"))
            && !s.notices_since(mark).is_empty()
        {
            return Err(std::io::Error::other("clean spreadsheet fixture gave a notice"));
        }
    }
    if collection || csv_collection {
        let notices = s.notices_since(mark);
        if !notices.is_empty() {
            return Err(std::io::Error::other(format!("collection command notice: {notices:?}")));
        }
        if csv_collection {
            if s.map().layers.len() != 1 || !s.project.tables.is_empty() {
                return Err(std::io::Error::other("CSV collection didn't add exactly one layer"));
            }
            use rustgis_engine::data::{Geometry, Value};
            use rustgis_engine::geom::Coord;
            let ds = &s.map().layers[0].dataset;
            let geometry = if collection {
                Geometry::MultiPoint(vec![Coord::new(1.0, 2.0), Coord::new(3.0, 4.0)])
            } else {
                Geometry::Point(Coord::new(1.0, 2.0))
            };
            if ds.features.len() != 1 || ds.features[0].geometry != Some(geometry) || ds.features[0].attrs != [Value::Int(1)] {
                return Err(std::io::Error::other("CSV command lost retained point or ID"));
            }
        }
    }
    if feature_pbf {
        if s.map().layers.len() != 1 || !s.project.tables.is_empty() {
            return Err(std::io::Error::other("feature-service PBF didn't add exactly one layer"));
        }
        check_feature_pbf(&s.map().layers[0].dataset, content)?;
        let notices = s.notices_since(mark);
        if !notices.is_empty() {
            return Err(std::io::Error::other(format!("feature-service PBF has the wrong command notices: {notices:?}")));
        }
    }
    if dxf_vertex {
        if s.map().layers.len() != 1 || !s.project.tables.is_empty() {
            return Err(std::io::Error::other("DXF vertex fixture didn't add exactly one layer"));
        }
        check_dxf_vertex(&s.map().layers[0].dataset, dxf_vertex_lossy)?;
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        if said != dxf_messages {
            return Err(std::io::Error::other(format!("DXF vertex command notices: {said:?}")));
        }
    }
    if dxf_height {
        if s.map().layers.len() != 1 || !s.project.tables.is_empty() {
            return Err(std::io::Error::other("DXF height fixture didn't add exactly one layer"));
        }
        check_dxf_height(&s.map().layers[0].dataset, if dxf_lossy { 9.0 } else { 5.0 })?;
        let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.clone()).collect();
        let codes: Vec<Option<LossCode>> = s.notices_since(mark).iter().map(|n| n.loss()).collect();
        let expected: Vec<Option<LossCode>> = dxf_messages.iter().map(|m| dxf_code(m)).collect();
        if said != dxf_messages || codes != expected {
            return Err(std::io::Error::other(format!("DXF height command notices: {said:?}")));
        }
    }
    if let [layer] = s.map().layers.as_slice() {
        *kept = Some(layer.dataset.clone());
    }
    let said = s.notices_since(mark).iter().map(|n| (n.text.clone(), n.loss())).collect();
    Ok(Ok((said, held(&s) > before)))
}

#[test]
fn a_reading_that_loses_something_says_so() {
    let root = std::env::temp_dir().join(format!("rustgis-never-silent-reading-{}", std::process::id()));
    let dir = root.join("case");
    let failures: Vec<String> = cases(&root.join("fixtures")).iter().filter_map(|c| check(&dir, c)).collect();
    let _ = std::fs::remove_dir_all(&root);
    assert!(failures.is_empty(), "{} of the cases failed:\n{}", failures.len(), failures.join("\n"));
}

/// Reads a case's two files from `dir` and says how it failed: the clean file not read, or the
/// lossy one not saying its loss as `expect` asks.
pub(super) fn check(dir: &std::path::Path, c: &Case) -> Option<String> {
    let name = format!("{} [{}]", c.name, c.file);
    let clean = match read(dir, c.file, &c.clean, &c.beside[0]) {
        Err(e) => return Some(format!("{name}: the clean file couldn't be written: {e}")),
        Ok(Err(e)) => return Some(format!("{name}: the clean file was refused: {e}")),
        Ok(Ok((said, false))) => return Some(format!("{name}: the clean file added no layer; said: {said:?}")),
        Ok(Ok((said, true))) => said,
    };
    // What the lossy file says that the clean one doesn't, and whether it added a layer.
    let (new, added): (SaidNotices, bool) = match read(dir, c.file, &c.lossy, &c.beside[1]) {
        Err(e) => return Some(format!("{name}: the lossy file couldn't be written: {e}")),
        // A refusal says why, but a crash caught by `Session::run` is a bug.
        Ok(Err(e)) if e.contains("failed unexpectedly") || e.contains("stopped unexpectedly") => {
            return Some(format!("{name}: reading crashed: {e}"));
        }
        Ok(Err(e)) => (vec![(e, None)], false),
        Ok(Ok((said, added))) => (said.into_iter().filter(|n| !clean.contains(n)).collect(), added),
    };
    match c.expect {
        Expect::Kept if !added || !new.is_empty() => {
            Some(format!("{name}: expected an import that says nothing new; added: {added}, new: {new:?}"))
        }
        Expect::Classified(code, words)
            if !added
                || new.iter().filter(|(text, loss)| *loss == Some(code) && text.contains(words)).count() != 1
                || new.iter().filter(|(_, loss)| *loss == Some(code)).count() != 1
                || clean.iter().any(|(_, loss)| *loss == Some(code)) =>
        {
            Some(format!("{name}: expected one {code:?} only for the lossy import; clean: {clean:?}, new: {new:?}"))
        }
        // Both ways (AGENTS.md, Never silent): the clean file doesn't say the loss.
        Said(words) | Imported(words) if clean.iter().any(|(text, _)| text.contains(words)) => {
            Some(format!("{name}: the clean file says the loss it doesn't have ({words:?}): {clean:?}"))
        }
        Imported(_) if !added => Some(format!("{name}: the valid lossy fixture was refused instead of imported: {new:?}")),
        Said(words) | Imported(words) if !new.iter().any(|(text, _)| text.contains(words)) => {
            Some(format!("{name}: not said: nothing new holds {words:?}; new: {new:?}; the clean file said {clean:?}"))
        }
        _ => None,
    }
}

/// The pinned XML losses keep their native data and deliver exactly those notices at command ingress.
#[test]
fn xml_losses_keep_data_and_reach_command() {
    use rustgis_engine::data::{Dataset, ReadReport, georss, gpx, kml, landxml};
    let root = std::env::temp_dir().join(format!("rustgis-xml-loss-reading-{}", std::process::id()));
    std::fs::create_dir_all(&root).unwrap();
    let mut checked = 0;
    for c in cases(&root.join("fixtures")) {
        let Imported(words) = c.expect else { continue };
        if !["KML:", "GPX:", "GeoRSS:", "LandXML:"].iter().any(|prefix| c.name.starts_with(prefix)) {
            continue;
        }
        checked += 1;
        for (lossy, bytes) in [(false, &c.clean), (true, &c.lossy)] {
            let native: Vec<(Dataset, ReadReport)> = match c.file {
                "a.kml" | "a.kmz" => kml::read(c.file, bytes).unwrap().into_iter().map(|l| (l.dataset, l.report)).collect(),
                "a.gpx" => gpx::read(c.file, bytes).unwrap(),
                "a.rss" => georss::read(c.file, bytes).unwrap(),
                "a.xml" => landxml::read(c.file, bytes, None).unwrap(),
                other => panic!("unexpected XML fixture {other}"),
            };
            let messages: Vec<String> = native.iter().flat_map(|(_, r)| r.messages.texts().map(str::to_string)).collect();
            let expected = if c.file.ends_with("kml") || c.file.ends_with("kmz") || c.file.ends_with("gpx") {
                format!("a: {words}")
            } else {
                words.to_string()
            };
            let mut expected_messages = Vec::new();
            if c.file == "a.xml" {
                expected_messages.push(
                    "the file doesn't say its coordinate system (give \"crs\", such as EPSG:2263): coordinates are kept as they are"
                        .to_string(),
                );
            }
            if lossy {
                expected_messages.extend(c.extra_notices.iter().map(|m| (*m).to_string()));
                expected_messages.push(expected);
            }
            assert_eq!(messages, expected_messages, "{} native notices", c.name);
            let path = root.join(c.file);
            std::fs::write(&path, bytes).unwrap();
            let mut session = Session::new(Project::default());
            let mark = session.notice_mark();
            session.run("layer.addData", &json!({"path": path})).unwrap();
            assert_eq!(session.map().layers.len(), native.len(), "{} layer count", c.name);
            for (ds, _) in &native {
                let mut matches = session.map().layers.iter().filter(|layer| layer.dataset.name == ds.name);
                let layer = matches.next().unwrap_or_else(|| panic!("{} missing dataset {}", c.name, ds.name));
                assert!(matches.next().is_none(), "{} repeated dataset {}", c.name, ds.name);
                assert_eq!(layer.dataset.fields, ds.fields, "{} fields", c.name);
                assert_eq!(layer.dataset.features, ds.features, "{} retained data", c.name);
                assert_eq!(layer.dataset.held_in, ds.held_in, "{} held CRS", c.name);
            }
            let said: Vec<_> = session.notices_since(mark).iter().map(|n| n.text.clone()).collect();
            assert_eq!(said, messages, "{} command notices", c.name);
        }
    }
    assert_eq!(checked, 17, "ten logical cases, seventeen rows with the KMZ twins");
    let _ = std::fs::remove_dir_all(root);
}

/// The code a DXF fixture's notice carries: `dropped.zm` for the varying heights lost and
/// `assumed.crs` for the system the drawing doesn't say; nothing else is coded.
fn dxf_code(message: &str) -> Option<LossCode> {
    if message.contains("varying Z") {
        Some(LossCode::DroppedZm)
    } else if message.contains("doesn't say its coordinate system") {
        Some(LossCode::AssumedCrs)
    } else {
        None
    }
}

/// ZIP layer picking must retain drawing-wide unreadable heights beside the per-layer varying-Z note.
#[test]
fn zip_layer_pick_keeps_unreadable_z_notice() {
    use base64::Engine;
    let text = dxf(&["0 LINE 8 0 10 0 20 0 30 1 11 1 21 1 31 2", "0 3DFACE 8 0 10 0 20 0 30 bad 11 1 21 0 12 0 22 1"]);
    let bytes = rustgis_engine::data::zip::write(&[("drawing.dxf".into(), text.into_bytes())]).unwrap();
    let mut s = Session::new(Project::default());
    let mark = s.notice_mark();
    s.run("layer.addDataBytes", &json!({"fileName":"drawing.zip", "data":base64::engine::general_purpose::STANDARD.encode(bytes), "layer":"polygons", "crs":"EPSG:4326"})).unwrap();
    assert_eq!(s.map().layers.len(), 1);
    assert!(matches!(s.map().layers[0].dataset.features[0].geometry, Some(rustgis_engine::data::Geometry::Polygon(_))));
    let notes: Vec<_> = s.notices_since(mark).iter().filter(|n| n.text.contains("unreadable supplied Z")).collect();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].loss(), Some(LossCode::DroppedUnreadableZ));
    assert!(!s.notices_since(mark).iter().any(|n| n.loss() == Some(LossCode::DroppedZm)));
}
