//! GPX: GPS exchange files, split into layers as GPS software shows them — waypoints, routes,
//! tracks (one line per track, its segments as parts) and track points (with elevation and time,
//! for profiles and time series). A point's elevation is also the height of its vertex, in the
//! points, routes and tracks alike.
//!
//! The file is hostile: no DTD is read, the node count is capped, and points without valid
//! coordinates are skipped and counted.

use roxmltree::{Node, ParsingOptions};
use rustgis_geom::Coord;

use crate::xml::{LeftOut, Losses, LossesByLayer, count_elements, left_out_list};
use crate::{DataError, Dataset, Field, FieldType, Geometry, GeometryType, ReadReport, Result, Shape, Value, Zm};

fn local<'a>(n: &Node<'a, '_>) -> &'a str {
    n.tag_name().name()
}

fn children<'a, 'i>(n: &Node<'a, 'i>, name: &'static str) -> impl Iterator<Item = Node<'a, 'i>> {
    n.children().filter(move |c| c.is_element() && local(c) == name)
}

fn child_text(n: &Node, name: &str) -> Option<String> {
    let c = n.children().find(|c| c.is_element() && local(c) == name)?;
    let t = c.children().filter(|t| t.is_text()).filter_map(|t| t.text()).collect::<String>();
    let t = t.trim();
    (!t.is_empty()).then(|| t.to_string())
}

/// A point's coordinate from its `lat` and `lon` attributes.
fn coord(n: &Node) -> Option<Coord> {
    let x = n.attribute("lon")?.trim().parse::<f64>().ok()?;
    let y = n.attribute("lat")?.trim().parse::<f64>().ok()?;
    crate::io::lon_lat_in_range(x, y).then(|| Coord::new(x, y))
}

/// A point's height from its `ele`: NaN without one, an error for one that isn't a finite number.
fn height(n: &Node) -> std::result::Result<f64, ()> {
    let Some(text) = child_text(n, "ele") else { return Ok(f64::NAN) };
    text.parse().ok().filter(|z: &f64| z.is_finite()).ok_or(())
}

/// [`height`], counting in `unread` one that isn't a number.
fn height_counted(n: &Node, unread: &mut usize) -> f64 {
    height(n).unwrap_or_else(|()| {
        *unread += 1;
        f64::NAN
    })
}

/// `geometry` with a height for each of its vertices, or flat when none has one.
fn with_heights(geometry: Geometry, z: Vec<f64>) -> Result<Shape> {
    if z.iter().all(|z| z.is_nan()) {
        return Ok(Shape::flat(geometry));
    }
    let zm = Zm::new(Some(z), None).map_err(|e| DataError::Format(e.to_string()))?;
    Shape::with_zm(geometry, zm).map_err(|e| DataError::Format(e.to_string()))
}

/// Whether reading keeps a feature that [`crate::interop::to_gpx`] writes with geometry `g`: a
/// waypoint in range ([`coord`]), or a track with a segment of two such points.
pub(crate) fn keeps(g: &Geometry) -> bool {
    let kept = |c: &&Coord| crate::io::lon_lat_in_range(c.x, c.y);
    let segment = |p: &Vec<Coord>| p.iter().filter(kept).count() >= 2;
    match g {
        Geometry::Point(c) => kept(&c),
        Geometry::MultiPoint(v) => v.iter().any(|c| kept(&c)),
        Geometry::Line(parts) => parts.iter().any(segment),
        // Written as a track along each part's outer ring.
        Geometry::Polygon(polys) => polys.iter().filter_map(|rings| rings.first()).any(segment),
    }
}

/// The vertices of a feature reading keeps ([`keeps`]) that don't read back with it: points of a
/// multipoint outside longitude/latitude ([`coord`]), and those of a track's segments (a polygon's
/// outer rings) out of range, or all of a segment left with fewer than two, which reading leaves
/// out of the track.
pub(crate) fn lost_vertices(g: &Geometry) -> usize {
    let in_range = |p: &[Coord]| p.iter().filter(|c| crate::io::lon_lat_in_range(c.x, c.y)).count();
    let segment = |p: &Vec<Coord>| {
        let n = in_range(p);
        if n >= 2 { p.len().saturating_sub(n) } else { p.len() }
    };
    match g {
        Geometry::Point(_) => 0,
        Geometry::MultiPoint(v) => v.len().saturating_sub(in_range(v)),
        Geometry::Line(parts) => parts.iter().map(segment).sum(),
        Geometry::Polygon(polys) => polys.iter().filter_map(|rings| rings.first()).map(segment).sum(),
    }
}

/// The child elements read from a point (`wpt`, `rtept`'s are not: a route is read as a line) and
/// from a route or track.
const POINT_ELEMENTS: [&str; 7] = ["name", "ele", "time", "desc", "cmt", "sym", "type"];
const LINE_ELEMENTS: [&str; 5] = ["name", "desc", "cmt", "type", "number"];

/// Counts, by where they were and their name, the child elements of `n` that aren't in `kept` and
/// so are left out of what is read: `extensions`, `link`, `hdop` and the like.
fn count_left_out(n: &Node, place: &'static str, kept: &[&str], left_out: &mut LeftOut) {
    count_elements(n, place, |c| !kept.contains(&local(c)), left_out);
}

/// The layers a GPX file gives, a bit each ([`LossesByLayer`]).
const WAYPOINTS: u8 = 1;
const ROUTES: u8 = 2;
const TRACKS: u8 = 4;
const TRACK_POINTS: u8 = 8;

/// What is left out of a GPX file or of some of its layers.
#[derive(Default)]
struct GpxLosses {
    skipped: usize,
    short_segments: usize,
    /// Route points without usable coordinates: vertices left out of their route, not features.
    route_points: usize,
    /// Vertices of kept routes and tracks whose `ele` isn't a number. A point's stays in its field.
    heights: usize,
    /// Details of features that are kept, left out because this reader doesn't read them.
    left_out: LeftOut,
}

impl Losses for GpxLosses {
    fn add(&mut self, other: &Self) {
        self.skipped += other.skipped;
        self.short_segments += other.short_segments;
        self.route_points += other.route_points;
        self.heights += other.heights;
        self.left_out.merge_whole(&other.left_out);
    }

    fn left_out(&mut self) -> &mut LeftOut {
        &mut self.left_out
    }
}

impl GpxLosses {
    /// Says each loss, counted, in `report`.
    fn say(&self, name: &str, report: &mut ReadReport) {
        if self.short_segments > 0 {
            let (segment, action) = if self.short_segments == 1 {
                ("segment", "was left out of tracks; its point remains in track points")
            } else {
                ("segments", "were left out of tracks; their points remain in track points")
            };
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedGeometry,
                format!("{name}: {} GPX track {segment} with fewer than two usable points {action}", self.short_segments),
            ));
        }
        if self.route_points > 0 {
            let what = if self.route_points == 1 {
                "point without usable coordinates was left out of its route"
            } else {
                "points without usable coordinates were left out of their routes"
            };
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedGeometry,
                format!("{name}: {} GPX route {what}", self.route_points),
            ));
        }
        if self.heights > 0 {
            let what = if self.heights == 1 { "elevation was" } else { "elevations were" };
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedZm,
                format!("{name}: {} unreadable GPX {what} left out of routes and tracks", self.heights),
            ));
        }
        if !self.left_out.is_empty() {
            report.messages.push(crate::loss::Note::loss(
                crate::loss::LossCode::DroppedElement,
                format!("{name}: GPX details this reader doesn't keep were left out: {}", left_out_list(&self.left_out)),
            ));
        }
        report.skipped = self.skipped;
        if self.skipped > 0 {
            let what = if self.skipped == 1 {
                "point, route or track without usable geometry was skipped"
            } else {
                "points, routes or tracks without usable geometry were skipped"
            };
            report
                .messages
                .push(crate::loss::Note::loss(crate::loss::LossCode::DroppedFeature, format!("{name}: {} {what}", self.skipped)));
        }
    }
}

fn text(v: Option<String>) -> Value {
    v.map(Value::Text).unwrap_or_default()
}

/// Reads a GPX file into its layers (those with features).
pub fn read(file_name: &str, bytes: &[u8]) -> Result<Vec<(Dataset, ReadReport)>> {
    let name = std::path::Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("gpx").to_string();
    let text_in = std::str::from_utf8(bytes).map_err(|_| DataError::Format(format!("{file_name} is not UTF-8 text")))?;
    let opts = ParsingOptions { allow_dtd: false, nodes_limit: crate::io::XML_NODES, ..ParsingOptions::default() };
    let doc =
        crate::xml::parse(text_in.trim_start_matches('\u{feff}'), opts).map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
    let gpx = doc.root_element();
    if local(&gpx) != "gpx" {
        return Err(DataError::Format(format!("{file_name}: not a GPX file")));
    }
    let mut lost = LossesByLayer::<GpxLosses>::default();
    let point_fields = |extra: &[(&str, FieldType)]| {
        let mut f: Vec<Field> = extra.iter().map(|(n, t)| Field::new(*n, *t)).collect();
        f.extend(["name", "ele", "time", "desc", "cmt", "sym", "type"].iter().map(|n| Field::new(*n, FieldType::Text)));
        f
    };
    let point_attrs =
        |p: &Node| -> Vec<Value> { ["name", "ele", "time", "desc", "cmt", "sym", "type"].iter().map(|k| text(child_text(p, k))).collect() };

    let mut waypoints = Dataset::new(format!("{name} waypoints"), GeometryType::Point, point_fields(&[]));
    for w in children(&gpx, "wpt") {
        match coord(&w) {
            Some(c) => {
                lost.leave_out(WAYPOINTS, |left_out| count_left_out(&w, "waypoint", &POINT_ELEMENTS, left_out));
                waypoints.push_next_shape(Some(with_heights(Geometry::Point(c), vec![height(&w).unwrap_or(f64::NAN)])?), point_attrs(&w));
            }
            None => lost.of(WAYPOINTS).skipped += 1,
        }
    }

    let line_fields = || {
        ["name", "desc", "cmt", "type", "number", "points"]
            .iter()
            .map(|n| Field::new(*n, if *n == "points" { FieldType::Integer } else { FieldType::Text }))
            .collect::<Vec<_>>()
    };
    let line_attrs = |n: &Node, points: usize| -> Vec<Value> {
        let mut v: Vec<Value> = ["name", "desc", "cmt", "type", "number"].iter().map(|k| text(child_text(n, k))).collect();
        v.push(Value::Int(i64::try_from(points).unwrap_or(i64::MAX)));
        v
    };
    let mut routes = Dataset::new(format!("{name} routes"), GeometryType::Polyline, line_fields());
    for r in children(&gpx, "rte") {
        let (mut pts, mut placed_pts, mut unplaced) = (Vec::new(), Vec::new(), 0usize);
        for p in children(&r, "rtept") {
            match coord(&p) {
                Some(c) => {
                    pts.push(c);
                    placed_pts.push(p);
                }
                None => unplaced += 1,
            }
        }
        let n = pts.len();
        if n >= 2 {
            let mut unread = 0;
            let z = placed_pts.iter().map(|p| height_counted(p, &mut unread)).collect();
            routes.push_next_shape(Some(with_heights(Geometry::Line(vec![pts]), z)?), line_attrs(&r, n));
            routes.zm_dropped |= unread > 0;
            let losses = lost.of(ROUTES);
            losses.route_points += unplaced;
            losses.heights += unread;
            let mut route_kept = LINE_ELEMENTS.to_vec();
            route_kept.push("rtept");
            lost.leave_out(ROUTES, |left_out| count_left_out(&r, "route", &route_kept, left_out));
            for p in placed_pts {
                lost.leave_out(ROUTES, |left_out| count_left_out(&p, "route point", &["ele"], left_out));
            }
        } else {
            // Left out whole, said with the routes; its points aren't also a kept route's loss.
            lost.of(ROUTES).skipped += 1;
        }
    }

    let mut tracks = Dataset::new(format!("{name} tracks"), GeometryType::Polyline, line_fields());
    let mut track_points = Dataset::new(
        format!("{name} track points"),
        GeometryType::Point,
        point_fields(&[("track", FieldType::Integer), ("segment", FieldType::Integer)]),
    );
    for (ti, t) in children(&gpx, "trk").enumerate() {
        let (mut parts, mut heights, mut unread) = (Vec::new(), Vec::new(), 0);
        let mut count = 0;
        for (si, seg) in children(&t, "trkseg").enumerate() {
            let (mut part, mut part_heights, mut part_unread) = (Vec::new(), Vec::new(), 0);
            for p in children(&seg, "trkpt") {
                let Some(c) = coord(&p) else {
                    // Missing from its track's line and from the track points.
                    lost.of(TRACKS | TRACK_POINTS).skipped += 1;
                    continue;
                };
                lost.leave_out(TRACK_POINTS, |left_out| count_left_out(&p, "track point", &POINT_ELEMENTS, left_out));
                let z = height_counted(&p, &mut part_unread);
                part.push(c);
                part_heights.push(z);
                let mut attrs = vec![Value::Int(ti as i64 + 1), Value::Int(si as i64 + 1)];
                attrs.extend(point_attrs(&p));
                track_points.push_next_shape(Some(with_heights(Geometry::Point(c), vec![z])?), attrs);
            }
            count += part.len();
            if part.len() >= 2 {
                parts.push(part);
                heights.append(&mut part_heights);
                unread += part_unread;
            } else if !part.is_empty() {
                lost.of(TRACKS).short_segments += 1;
            }
        }
        if parts.is_empty() {
            lost.of(TRACKS).skipped += 1;
        } else {
            let mut track_kept = LINE_ELEMENTS.to_vec();
            track_kept.push("trkseg");
            lost.leave_out(TRACKS, |left_out| count_left_out(&t, "track", &track_kept, left_out));
            // A segment's details are the track's: said only when the track is kept.
            for seg in children(&t, "trkseg") {
                lost.leave_out(TRACKS, |left_out| count_left_out(&seg, "track segment", &["trkpt"], left_out));
            }
            tracks.push_next_shape(Some(with_heights(Geometry::Line(parts), heights)?), line_attrs(&t, count));
            tracks.zm_dropped |= unread > 0;
            lost.of(TRACKS).heights += unread;
        }
    }

    let mut out = Vec::new();
    let mut given = Vec::new();
    for (layer, mut ds) in [(WAYPOINTS, waypoints), (ROUTES, routes), (TRACKS, tracks), (TRACK_POINTS, track_points)] {
        if ds.features.is_empty() {
            continue;
        }
        // GPX gives metres and names no vertical system.
        ds.record_vertical(Some(crate::crs_block::CrsBlock::unknown()));
        // Elevations are inferred; timestamps are explicitly typed by the GPX schema.
        crate::io::type_text_columns(&mut ds, &["name", "desc", "cmt", "sym", "type", "time", "number"]);
        let mut report = ReadReport::default();
        if let Some(k) = ds.field_index("time") {
            if let Some(field) = ds.fields.get_mut(k) {
                field.ty = FieldType::DateTime;
            }
            let (mut counts, mut rounded) = (Vec::new(), Vec::new());
            ds.features.try_each_value_mut(k, |_, value| {
                crate::progress::step(1)?;
                if let Value::Text(s) = &*value {
                    // Digits past the microsecond (.NET writes seven) are rounded to it and counted.
                    let (parsed, was_rounded) =
                        if s.contains(['T', 't']) { Value::parse_stored_counted(s, FieldType::DateTime) } else { (Value::Null, false) };
                    if parsed.is_null() {
                        crate::source::unread_date(&mut counts, k);
                    } else if was_rounded {
                        crate::source::unread_date(&mut rounded, k);
                    }
                    *value = parsed;
                }
                Ok::<(), crate::DataError>(())
            })?;
            report.unread_dates = crate::source::unread_dates_note(&ds.fields, &counts);
            report.messages.extend(report.unread_dates.clone());
            report.rounded_dates = crate::source::rounded_dates_note(&ds.fields, &rounded);
            report.messages.extend(report.rounded_dates.clone());
        }
        out.push((ds, report));
        given.push(layer);
    }
    lost.say(&given, out.iter_mut().map(|(_, report)| report), |losses, report| losses.say(&name, report));
    if out.is_empty() {
        return Err(DataError::Format(format!("{file_name}: no waypoints, routes or tracks")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A track point without usable coordinates is missing from the tracks and from the track
    /// points: each says it when taken alone, and the file says it once.
    #[test]
    fn an_unplaced_track_point_is_said_by_both_its_layers() {
        let xml = br#"<gpx><wpt lat="1" lon="2"/><trk><trkseg><trkpt lat="1" lon="2"/><trkpt lat="x" lon="2"/><trkpt lat="3" lon="4"/></trkseg></trk></gpx>"#;
        let layers = read("a.gpx", xml).unwrap();
        let skipped: Vec<_> = layers.iter().map(|(ds, r)| (ds.name.as_str(), r.skipped, r.alone.as_ref().unwrap().skipped)).collect();
        assert_eq!(skipped, [("a waypoints", 1, 0), ("a tracks", 0, 1), ("a track points", 0, 1)]);
    }

    /// A file with nothing left out says nothing, on any of its layers.
    #[test]
    fn a_clean_file_of_several_layers_says_nothing() {
        let xml = br#"<gpx><wpt lat="1" lon="2"/><trk><trkseg><trkpt lat="1" lon="2"/><trkpt lat="3" lon="4"/></trkseg></trk></gpx>"#;
        let layers = read("a.gpx", xml).unwrap();
        assert_eq!(layers.iter().map(|(ds, _)| ds.name.as_str()).collect::<Vec<_>>(), ["a waypoints", "a tracks", "a track points"]);
        for (ds, report) in &layers {
            let alone = report.alone.as_ref().unwrap();
            assert!(report.messages.is_empty() && alone.messages.is_empty(), "{}: {report:?}", ds.name);
            assert_eq!((report.skipped, alone.skipped), (0, 0), "{}", ds.name);
        }
    }

    #[test]
    fn xml_loss_short_segments_are_counted_but_their_points_remain() {
        let xml = br#"<gpx><trk><name>kept</name><trkseg><trkpt lat="1" lon="2"/><trkpt lat="3" lon="4"/></trkseg><trkseg><trkpt lat="5" lon="6"/></trkseg><trkseg/></trk></gpx>"#;
        let layers = read("a.gpx", xml).unwrap();
        assert_eq!(layers.len(), 2);
        assert_eq!(layers[0].0.features[0].geometry, Some(Geometry::Line(vec![vec![Coord::new(2.0, 1.0), Coord::new(4.0, 3.0)]])));
        assert_eq!(layers[0].0.value(0, 0), &Value::Text("kept".into()));
        assert_eq!(layers[1].0.features.len(), 3);
        assert_eq!(layers[1].0.features[2].geometry, Some(Geometry::Point(Coord::new(6.0, 5.0))));
        assert_eq!(layers[1].0.value(2, 1), &Value::Int(2));
        assert_eq!(
            layers[0].1.messages.texts().collect::<Vec<_>>(),
            ["a: 1 GPX track segment with fewer than two usable points was left out of tracks; its point remains in track points"]
        );
        assert_eq!(layers[0].1.messages[0].loss, Some(crate::loss::LossCode::DroppedGeometry));
        assert!(layers[1].1.messages.is_empty());
        let clean =
            read("a.gpx", br#"<gpx><trk><trkseg><trkpt lat="1" lon="2"/><trkpt lat="3" lon="4"/></trkseg><trkseg/></trk></gpx>"#).unwrap();
        assert!(clean.iter().all(|(_, r)| r.messages.is_empty()));
    }

    const GPX: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<gpx version="1.1" creator="test" xmlns="http://www.topografix.com/GPX/1/1">
  <wpt lat="48.85" lon="2.35"><ele>35</ele><name>Paris</name><sym>Flag</sym></wpt>
  <wpt lat="91" lon="2"><name>bad</name></wpt>
  <rte><name>R1</name><rtept lat="1" lon="1"/><rtept lat="2" lon="2"/></rte>
  <trk><name>Morning run</name><type>running</type>
    <trkseg><trkpt lat="45.0" lon="6.0"><ele>1000.5</ele><time>2024-05-01T07:00:00Z</time></trkpt>
            <trkpt lat="45.001" lon="6.001"><ele>1002</ele><time>2024-05-01T07:00:10Z</time></trkpt></trkseg>
    <trkseg><trkpt lat="45.01" lon="6.01"/><trkpt lat="45.02" lon="6.02"/><trkpt lat="x" lon="6"/></trkseg>
  </trk>
</gpx>"#;

    /// A route point without usable coordinates is left out of a route that is kept: its geometry
    /// lost a vertex, said apart from the points, routes and tracks left out whole.
    #[test]
    fn a_route_point_without_coordinates_is_a_vertex_left_out() {
        let xml = br#"<gpx><rte><name>kept</name><rtept lat="1" lon="1"/><rtept lat="x" lon="1"/><rtept lat="2" lon="2"/></rte><wpt lat="91" lon="2"/></gpx>"#;
        let layers = read("a.gpx", xml).unwrap();
        let (routes, _) = layers.iter().find(|(d, _)| d.name == "a routes").unwrap();
        assert_eq!(routes.features.len(), 1);
        let report = &layers[0].1;
        assert_eq!(report.skipped, 1, "only the waypoint off the globe is a feature left out");
        let said: Vec<_> = report.messages.iter().map(|m| (m.as_str(), m.loss)).collect();
        assert_eq!(
            said,
            [
                ("a: 1 GPX route point without usable coordinates was left out of its route", Some(crate::loss::LossCode::DroppedGeometry)),
                ("a: 1 point, route or track without usable geometry was skipped", Some(crate::loss::LossCode::DroppedFeature)),
            ]
        );
    }

    #[test]
    fn splits_into_layers() {
        let layers = read("run.gpx", GPX.as_bytes()).unwrap();
        let names: Vec<&str> = layers.iter().map(|l| l.0.name.as_str()).collect();
        assert_eq!(names, ["run waypoints", "run routes", "run tracks", "run track points"]);
        let (wpt, report) = &layers[0];
        assert_eq!(wpt.features.len(), 1);
        assert_eq!(wpt.value(0, wpt.field_index("ele").unwrap()), &Value::Int(35));
        assert_eq!(report.skipped, 2, "the waypoint off the globe and the track point without coordinates");
        let trk = &layers[2].0;
        assert!(matches!(&trk.features[0].geometry, Some(Geometry::Line(p)) if p.len() == 2));
        assert_eq!(trk.value(0, trk.field_index("points").unwrap()), &Value::Int(4));
        assert_eq!(trk.value(0, trk.field_index("type").unwrap()), &Value::Text("running".into()));
        let tp = &layers[3].0;
        assert_eq!(tp.features.len(), 4);
        assert_eq!(tp.value(0, tp.field_index("ele").unwrap()), &Value::Float(1000.5));
        assert_eq!(tp.value(1, tp.field_index("time").unwrap()), &Value::parse("2024-05-01T07:00:10Z", FieldType::DateTime));
        assert_eq!(tp.value(3, tp.field_index("segment").unwrap()), &Value::Int(2));
    }

    fn heights(ds: &Dataset, row: usize) -> Option<Vec<f64>> {
        ds.features.zm(row).and_then(|zm| zm.z().map(<[f64]>::to_vec))
    }

    /// Each point's elevation is its vertex's height, NaN (never 0) where it has none, and lines
    /// up with the vertices when a point or a short segment is left out.
    #[test]
    fn elevations_are_the_heights_of_points_routes_and_tracks() {
        let xml = br#"<gpx><wpt lat="1" lon="1"><ele>35</ele></wpt><wpt lat="1" lon="2"/>
  <rte><rtept lat="1" lon="1"><ele>-5.5</ele></rtept><rtept lat="x" lon="1"><ele>7</ele></rtept><rtept lat="2" lon="2"><ele>0</ele></rtept></rte>
  <trk><trkseg><trkpt lat="1" lon="1"><ele>9</ele></trkpt></trkseg>
    <trkseg><trkpt lat="1" lon="2"><ele>10</ele></trkpt><trkpt lat="1" lon="3"/><trkpt lat="91" lon="3"><ele>11</ele></trkpt></trkseg>
    <trkseg><trkpt lat="1" lon="4"/><trkpt lat="1" lon="5"><ele>12</ele></trkpt></trkseg></trk>
  <trk><trkseg><trkpt lat="1" lon="6"/><trkpt lat="1" lon="7"/></trkseg></trk></gpx>"#;
        let layers = read("h.gpx", xml).unwrap();
        let [(wpt, report), (rte, _), (trk, _), (pts, _)] = layers.as_slice() else { panic!("{} layers", layers.len()) };
        assert_eq!((heights(wpt, 0), heights(wpt, 1)), (Some(vec![35.0]), None));
        assert_eq!(heights(rte, 0), Some(vec![-5.5, 0.0]));
        assert_eq!(format!("{:?}", heights(trk, 0)), "Some([10.0, NaN, NaN, 12.0])");
        assert_eq!(heights(trk, 1), None);
        assert_eq!((heights(pts, 0), heights(pts, 2)), (Some(vec![9.0]), None));
        for (ds, _) in &layers {
            assert_eq!(ds.crs_block, Some(crate::crs_block::CrsBlock::unknown()), "{}", ds.name);
            assert!(!ds.zm_dropped);
        }
        assert!(report.messages.iter().all(|m| m.loss != Some(crate::loss::LossCode::DroppedZm)), "{report:?}");
        // Without any elevation nothing is recorded.
        let flat = read("f.gpx", br#"<gpx><wpt lat="1" lon="1"/></gpx>"#).unwrap();
        assert_eq!((heights(&flat[0].0, 0), &flat[0].0.crs_block), (None, &None));
    }

    /// An elevation that isn't a number is lost from a route or track, which say it; a point keeps
    /// it as the text of its field. One in a segment that is left out isn't also a lost height.
    #[test]
    fn unreadable_elevations_are_counted_by_the_lines_that_lose_them() {
        let xml = br#"<gpx><wpt lat="1" lon="1"><ele>high</ele></wpt>
  <rte><rtept lat="1" lon="1"><ele>12 m</ele></rtept><rtept lat="2" lon="2"><ele>3</ele></rtept></rte>
  <trk><trkseg><trkpt lat="1" lon="1"><ele>bad</ele></trkpt></trkseg>
    <trkseg><trkpt lat="1" lon="2"><ele>1e999</ele></trkpt><trkpt lat="1" lon="3"><ele>4</ele></trkpt></trkseg></trk></gpx>"#;
        let layers = read("u.gpx", xml).unwrap();
        let said: Vec<_> =
            layers[0].1.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedZm)).map(|m| m.as_str()).collect();
        assert_eq!(said, ["u: 2 unreadable GPX elevations were left out of routes and tracks"]);
        assert_eq!(layers.iter().map(|(ds, _)| ds.zm_dropped).collect::<Vec<_>>(), [false, true, true, false]);
        let (wpt, _) = &layers[0];
        assert_eq!(heights(wpt, 0), None);
        assert_eq!(wpt.value(0, wpt.field_index("ele").unwrap()), &Value::Text("high".into()));
    }

    #[test]
    fn invalid_gpx_times_are_counted_without_changing_clean_times() {
        let xml = br#"<gpx><wpt lat="1" lon="1"><time>2026-02-30T12:00:00Z</time></wpt><wpt lat="2" lon="2"><time>2026-03-05T14:30:00.123456+02:00</time></wpt><wpt lat="3" lon="3"/></gpx>"#;
        let layers = read("times.gpx", xml).unwrap();
        let (ds, report) = &layers[0];
        let k = ds.field_index("time").unwrap();
        assert_eq!(ds.fields[k].ty, FieldType::DateTime);
        assert!(ds.value(0, k).is_null() && ds.value(2, k).is_null());
        assert_eq!(ds.value(1, k).to_string(), "2026-03-05T14:30:00.123456+02:00");
        assert!(report.unread_dates.as_ref().map(crate::loss::Note::as_str).unwrap().starts_with("1 value"));
        assert!(read("clean.gpx", GPX.as_bytes()).unwrap().iter().all(|(_, r)| r.unread_dates.is_none()));
    }

    /// A time with seven fractional digits, as .NET's round-trip format writes it, is rounded to
    /// the microsecond and said, not read as empty (#1894); six digits are kept as they are.
    #[test]
    fn gpx_times_past_the_microsecond_are_rounded_and_said() {
        let gpx = |time: &str| {
            format!(r#"<gpx><wpt lat="1" lon="1"><time>{time}</time></wpt><wpt lat="2" lon="2"><time>{time}</time></wpt></gpx>"#)
        };
        let layers = read("net.gpx", gpx("2019-07-04T12:30:15.1234567Z").as_bytes()).unwrap();
        let (ds, report) = &layers[0];
        let k = ds.field_index("time").unwrap();
        assert_eq!(ds.value(0, k).to_string(), "2019-07-04T12:30:15.123457Z");
        assert_eq!(report.unread_dates, None);
        let note = report.rounded_dates.as_ref().map(crate::loss::Note::as_str).unwrap();
        assert_eq!(note, "2 date-times were rounded to the microsecond, as more digits than that aren't kept, in 'time'");
        assert_eq!(report.messages.iter().filter(|m| m.contains("rounded to the microsecond")).count(), 1, "{report:?}");
        let layers = read("six.gpx", gpx("2019-07-04T12:30:15.123456Z").as_bytes()).unwrap();
        let (ds, report) = &layers[0];
        assert_eq!(ds.value(0, k).to_string(), "2019-07-04T12:30:15.123456Z");
        assert_eq!((report.rounded_dates.as_ref(), report.unread_dates.as_ref()), (None, None));
        assert!(report.messages.is_empty(), "{report:?}");
    }

    /// What a point, route or track carries besides what is read is said with its count and
    /// code: a fitness device's `extensions`, `hdop`, a route point's own name. A file with only
    /// what is read says nothing.
    #[test]
    fn details_this_reader_doesnt_keep_are_said() {
        let xml = br#"<gpx xmlns:gpxtpx="http://www.garmin.com/xmlschemas/TrackPointExtension/v1">
  <wpt lat="1" lon="1"><name>a</name><link href="https://example.com"/><hdop>2</hdop></wpt>
  <wpt lat="91" lon="1"><extensions><x/></extensions></wpt>
  <rte><name>r</name><rtept lat="1" lon="1"><name>Turn left</name></rtept><rtept lat="2" lon="2"/></rte>
  <trk><name>run</name><extensions><x/></extensions><trkseg>
    <trkpt lat="45" lon="6"><ele>1</ele><extensions><gpxtpx:TrackPointExtension><gpxtpx:hr>120</gpxtpx:hr></gpxtpx:TrackPointExtension></extensions></trkpt>
    <trkpt lat="45.1" lon="6.1"><extensions><gpxtpx:TrackPointExtension><gpxtpx:hr>125</gpxtpx:hr></gpxtpx:TrackPointExtension></extensions></trkpt>
  </trkseg></trk>
</gpx>"#;
        let layers = read("run.gpx", xml).unwrap();
        let report = &layers[0].1;
        let notes: Vec<_> = report.messages.iter().filter(|m| m.loss == Some(crate::loss::LossCode::DroppedElement)).collect();
        assert_eq!(notes.len(), 1, "{report:?}");
        assert_eq!(
            notes[0].as_str(),
            "run: GPX details this reader doesn't keep were left out: extensions on 2 track points, \
             name on 1 route point, extensions on 1 track, hdop on 1 waypoint, link on 1 waypoint"
        );
        // The waypoint off the globe is skipped and said as such, not also as left-out details.
        assert_eq!(report.skipped, 1);
        // Two links on one waypoint are one waypoint; a segment of a track left out whole is
        // said with the track, not as details.
        let xml = br#"<gpx><wpt lat="1" lon="1"><link href="a"/><link href="b"/></wpt>
  <trk><trkseg><extensions><x/></extensions><trkpt lat="1" lon="1"/></trkseg></trk></gpx>"#;
        let layers = read("w.gpx", xml).unwrap();
        let said: Vec<_> = layers[0].1.messages.iter().map(|m| (m.as_str(), m.loss)).collect();
        assert_eq!(
            said,
            [
                (
                    "w: 1 GPX track segment with fewer than two usable points was left out of tracks; its point remains in track points",
                    Some(crate::loss::LossCode::DroppedGeometry)
                ),
                ("w: GPX details this reader doesn't keep were left out: link on 1 waypoint", Some(crate::loss::LossCode::DroppedElement)),
                ("w: 1 point, route or track without usable geometry was skipped", Some(crate::loss::LossCode::DroppedFeature)),
            ]
        );
        // Everything read and nothing else: no notice.
        let clean = read("clean.gpx", GPX.as_bytes()).unwrap();
        assert!(clean.iter().all(|(_, r)| r.messages.iter().all(|m| m.loss != Some(crate::loss::LossCode::DroppedElement))));
    }

    #[test]
    fn a_long_list_of_left_out_details_is_cut_to_six() {
        let extra: String = ["a", "b", "c", "d", "e", "f", "g", "h"].iter().map(|e| format!("<{e}/>")).collect();
        let xml = format!(r#"<gpx><wpt lat="1" lon="1">{extra}</wpt></gpx>"#);
        let layers = read("w.gpx", xml.as_bytes()).unwrap();
        let note = layers[0].1.messages.iter().find(|m| m.loss == Some(crate::loss::LossCode::DroppedElement)).unwrap();
        assert_eq!(
            note.as_str(),
            "w: GPX details this reader doesn't keep were left out: a on 1 waypoint, b on 1 waypoint, \
             c on 1 waypoint, d on 1 waypoint, e on 1 waypoint, f on 1 waypoint, 2 more kinds"
        );
    }

    #[test]
    fn hostile_input() {
        assert!(read("x.gpx", b"<kml/>").is_err());
        assert!(read("x.gpx", b"<gpx>").is_err());
        assert!(read("x.gpx", b"<gpx version=\"1.1\"></gpx>").is_err());
        let bomb = r#"<?xml version="1.0"?><!DOCTYPE gpx [<!ENTITY a "aaaa">]><gpx><wpt lat="1" lon="1"><name>&a;</name></wpt></gpx>"#;
        assert!(read("b.gpx", bomb.as_bytes()).is_err());
        for n in (0..GPX.len()).step_by(41) {
            let _ = read("t.gpx", &GPX.as_bytes()[..n]);
        }
    }

    #[test]
    fn kept_route_preserves_document_tracked_counts_across_overflow() {
        let flood: String = (0..crate::xml::MAX_LEFT_OUT_KINDS).map(|i| format!("<t{i:04}/>")).collect();
        let xml = format!(
            r#"<gpx>
                <rte>
                    <rtept lat="0" lon="0"><z>1</z></rtept>
                    <rtept lat="1" lon="1"><z>2</z></rtept>
                </rte>
                <rte>
                    <rtept lat="2" lon="2">{flood}</rtept>
                    <rtept lat="3" lon="3"><z>3</z></rtept>
                </rte>
                <rte>
                    <rtept lat="4" lon="4"><discarded_tag>x</discarded_tag></rtept>
                </rte>
            </gpx>"#
        );
        let out = read("a.gpx", xml.as_bytes()).unwrap();
        let notes: Vec<&str> = out[0].1.messages.iter().map(|m| m.as_str()).collect();
        let notes = notes.join("; ");
        assert!(notes.contains("z on 3 route points"), "{notes}");
        assert!(!notes.contains("discarded_tag"), "{notes}");
    }

    #[test]
    fn discarded_single_point_route_details_are_not_counted() {
        let xml = r#"<gpx>
            <rte>
                <rtept lat="0" lon="0"><z>1</z></rtept>
                <rtept lat="1" lon="1"><z>2</z></rtept>
            </rte>
            <rte>
                <rtept lat="4" lon="4"><discarded_tag>x</discarded_tag></rtept>
            </rte>
        </gpx>"#;
        let out = read("a.gpx", xml.as_bytes()).unwrap();
        let notes: Vec<&str> = out[0].1.messages.iter().map(|m| m.as_str()).collect();
        let notes = notes.join("; ");
        assert!(notes.contains("z on 2 route points"), "{notes}");
        assert!(!notes.contains("discarded_tag"), "{notes}");
    }
}
