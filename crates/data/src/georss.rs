//! GeoRSS: RSS 2.0, RSS 1.0 and Atom feeds whose items carry a place — GeoRSS Simple
//! (`georss:point`, `line`, `polygon`, `box`), GeoRSS GML (`georss:where` with a `gml:Point`,
//! `LineString`, `Polygon` or `Envelope`) or W3C Basic Geo (`geo:lat`/`geo:long`). Items become
//! points, lines and polygons layers with their title, link, description, date and id.
//!
//! The file is hostile: no DTD is read, the node count is capped, and items whose coordinates
//! can't be read are skipped and counted; unreadable polygon holes are omitted and counted.

use roxmltree::{Node, ParsingOptions};
use rustgis_geom::Coord;

use crate::xml::{LeftOut, count_elements, left_out_list};
use crate::{DataError, Dataset, Field, FieldType, Geometry, GeometryType, ReadReport, Result, Value};

/// GeoRSS file types (feeds are often plain `.xml`, which is read when its contents say so).
pub const EXTENSIONS: &[&str] = &["georss", "rss", "atom"];

/// Whether XML text looks like a feed with places in it.
pub fn looks_like_georss(text: &str) -> bool {
    let head = crate::io::cut(text, 8192);
    (head.contains("<rss") || head.contains("<feed") || head.contains("<rdf:RDF"))
        && (head.contains("georss") || head.contains("w3.org/2003/01/geo"))
}

fn local<'a>(n: &Node<'a, '_>) -> &'a str {
    n.tag_name().name()
}

fn child<'a, 'i>(n: &Node<'a, 'i>, name: &str) -> Option<Node<'a, 'i>> {
    n.children().find(|c| c.is_element() && local(c) == name)
}

fn text_of(n: &Node) -> String {
    n.descendants().filter(|t| t.is_text()).filter_map(|t| t.text()).collect::<String>().trim().to_string()
}

fn child_text(n: &Node, name: &str) -> Option<String> {
    let t = text_of(&child(n, name)?);
    (!t.is_empty()).then_some(t)
}

/// `lat lon lat lon …` (GeoRSS's order) as coordinates; `None` when any is out of range or the
/// count is odd.
fn lat_lons(s: &str) -> Option<Vec<Coord>> {
    let v: Vec<f64> =
        s.split(|c: char| c.is_whitespace() || c == ',').filter(|t| !t.is_empty()).map(|t| t.parse().ok()).collect::<Option<_>>()?;
    let (pairs, rest) = v.as_chunks::<2>();
    if pairs.is_empty() || !rest.is_empty() {
        return None;
    }
    pairs
        .iter()
        .map(|&[lat, lon]| ((-90.0..=90.0).contains(&lat) && (-180.0..=180.0).contains(&lon)).then(|| Coord::new(lon, lat)))
        .collect()
}

fn ring(mut pts: Vec<Coord>) -> Option<Vec<Coord>> {
    if pts.first() != pts.last() {
        pts.push(*pts.first()?);
    }
    (pts.len() >= 4).then_some(pts)
}

fn bbox(ll: Coord, ur: Coord) -> Option<Geometry> {
    (ll.x < ur.x && ll.y < ur.y).then(|| Geometry::Polygon(vec![vec![vec![ll, Coord::new(ur.x, ll.y), ur, Coord::new(ll.x, ur.y), ll]]]))
}

/// An item's place, `Ok(None)` when it has none, `Err` when it has one that can't be read.
/// Unreadable polygon holes and coordinate pairs past the first in points are counted where omitted.
fn place(item: &Node, lost_holes: &mut usize, excess_points: &mut usize) -> std::result::Result<Option<Geometry>, ()> {
    let g = |name: &str| item.children().find(|c| c.is_element() && local(c) == name);
    let parse = |n: Node| lat_lons(&text_of(&n)).ok_or(());
    let mut point = |pts: Vec<Coord>| {
        *excess_points += pts.len().saturating_sub(1);
        pts.first().map(|c| Some(Geometry::Point(*c))).ok_or(())
    };
    if let Some(n) = g("point") {
        return point(parse(n)?);
    }
    if let Some(n) = g("line") {
        let pts = parse(n)?;
        return if pts.len() >= 2 { Ok(Some(Geometry::Line(vec![pts]))) } else { Err(()) };
    }
    if let Some(n) = g("polygon") {
        return ring(parse(n)?).map(|r| Some(Geometry::Polygon(vec![vec![r]]))).ok_or(());
    }
    if let Some(n) = g("box") {
        return match parse(n)?.as_slice() {
            [ll, ur] => bbox(*ll, *ur).map(Some).ok_or(()),
            _ => Err(()),
        };
    }
    if let Some(w) = g("where") {
        // GML inside: the first geometry element.
        let Some(gml) = w.descendants().find(|d| d.is_element() && matches!(local(d), "Point" | "LineString" | "Polygon" | "Envelope"))
        else {
            return Err(());
        };
        let pos = |name: &str| gml.descendants().find(|d| d.is_element() && local(d) == name).ok_or(());
        return match local(&gml) {
            "Point" => point(parse(pos("pos")?)?),
            "LineString" => {
                let pts = parse(pos("posList")?)?;
                if pts.len() >= 2 { Ok(Some(Geometry::Line(vec![pts]))) } else { Err(()) }
            }
            "Polygon" => {
                let ext = gml.descendants().find(|d| d.is_element() && local(d) == "exterior").ok_or(())?;
                let outer = ring(parse(ext.descendants().find(|d| d.is_element() && local(d) == "posList").ok_or(())?)?).ok_or(())?;
                let mut rings = vec![outer];
                for i in gml.descendants().filter(|d| d.is_element() && local(d) == "interior") {
                    if let Some(r) = i
                        .descendants()
                        .find(|d| d.is_element() && local(d) == "posList")
                        .and_then(|p| lat_lons(&text_of(&p)))
                        .and_then(ring)
                    {
                        rings.push(r);
                    } else {
                        *lost_holes += 1;
                    }
                }
                Ok(Some(Geometry::Polygon(vec![rings])))
            }
            _ => {
                let ll = parse(pos("lowerCorner")?)?;
                let ur = parse(pos("upperCorner")?)?;
                match (ll.first(), ur.first()) {
                    (Some(a), Some(b)) => bbox(*a, *b).map(Some).ok_or(()),
                    _ => Err(()),
                }
            }
        };
    }
    // W3C Basic Geo: geo:lat and geo:long, on the item or in a geo:Point.
    let holder = g("Point").unwrap_or(*item);
    match (child_text(&holder, "lat"), child_text(&holder, "long").or_else(|| child_text(&holder, "lon"))) {
        (Some(lat), Some(lon)) => point(lat_lons(&format!("{lat} {lon}")).ok_or(())?),
        (None, None) => Ok(None),
        _ => Err(()),
    }
}

const FIELDS: [&str; 6] = ["title", "link", "description", "date", "id", "category"];

/// A `link`'s address: Atom's `href`, or RSS's text. An empty one is no address.
fn link_of(l: &Node) -> Option<String> {
    l.attribute("href").map(|h| h.trim().to_string()).or_else(|| Some(text_of(l))).filter(|t| !t.is_empty())
}

/// An item's attributes, from RSS or Atom elements.
fn attrs(item: &Node) -> Vec<Value> {
    // An Atom entry can list several links (`self`, `edit`, `enclosure`, `related`): its page is
    // the `alternate` one, then a link without `rel`, which means the same; any link otherwise.
    let links: Vec<Node> = item.children().filter(|c| c.is_element() && local(c) == "link").collect();
    let alternate = |l: &&Node| l.attribute("rel").is_some_and(|r| r.trim().eq_ignore_ascii_case("alternate"));
    let link = links
        .iter()
        .filter(alternate)
        .find_map(link_of)
        .or_else(|| links.iter().filter(|l| l.attribute("rel").is_none()).find_map(link_of))
        .or_else(|| links.iter().find_map(link_of));
    let desc = child_text(item, "description").or_else(|| child_text(item, "summary")).or_else(|| child_text(item, "content"));
    let date = ["pubDate", "updated", "published", "date"].iter().find_map(|k| child_text(item, k));
    let id = child_text(item, "guid").or_else(|| child_text(item, "id"));
    // Every category, in order and once each: an item filed under several keeps them all.
    // The set answers "seen before?" in one lookup, so an item with many categories stays linear.
    let mut categories: Vec<String> = Vec::new();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    for c in item.children().filter(|c| c.is_element() && local(c) == "category") {
        if let Some(term) = c.attribute("term").map(|t| t.trim().to_string()).or_else(|| Some(text_of(&c))).filter(|t| !t.is_empty())
            && seen.insert(term.clone())
        {
            categories.push(term);
        }
    }
    let category = (!categories.is_empty()).then(|| categories.join("; "));
    [child_text(item, "title"), link, desc, date, id, category].into_iter().map(|v| v.map(Value::Text).unwrap_or_default()).collect()
}

/// The child elements read from an item, by their names without a namespace: its fields, in
/// RSS's and Atom's spellings, as [`attrs`] looks them up, and what gives its place, as [`place`]
/// does. These lists must stay in step with those two functions.
const FIELD_ELEMENTS: [&str; 12] =
    ["title", "link", "description", "summary", "content", "pubDate", "updated", "published", "date", "guid", "id", "category"];
const PLACE_ELEMENTS: [&str; 9] = ["point", "line", "polygon", "box", "where", "Point", "lat", "long", "lon"];
/// The place elements [`place`] reads first, in its order, and those of W3C Basic Geo, a point,
/// which it reads when an item has none of the others: [`PLACE_ELEMENTS`] in two parts.
const FIRST_PLACES: [&str; 5] = ["point", "line", "polygon", "box", "where"];
const GEO_ELEMENTS: [&str; 4] = ["Point", "lat", "long", "lon"];

/// Whether text holds anything but spaces.
fn filled(text: &str) -> bool {
    !text.trim().is_empty()
}

/// Whether an element says it has no value: XML Schema's `xsi:nil`.
fn nil(n: &Node) -> bool {
    n.attribute((XSI, "nil")).is_some_and(|v| matches!(v.trim(), "true" | "1"))
}
const XSI: &str = "http://www.w3.org/2001/XMLSchema-instance";

/// Whether an element holds anything: text, or an attribute's value (an `enclosure`'s address),
/// its own or of an element inside it. An empty element has nothing to leave out, and neither
/// has one that says it has no value, whatever else it carries.
fn holds_something(n: &Node) -> bool {
    let held = |a: roxmltree::Attribute| !(a.namespace() == Some(XSI) && a.name() == "nil") && filled(a.value());
    !nil(n) && n.descendants().any(|d| if d.is_text() { d.text().is_some_and(filled) } else { !nil(&d) && d.attributes().any(held) })
}

/// Whether [`attrs`] takes anything from an element with one of [`FIELD_ELEMENTS`]' names, or
/// the element has nothing to take. A `link` is read by its `href` or its text, a `category` by
/// its `term` or its text, and the others by their text alone. One with none of that and an
/// address (`url`, `href` or `src`), its own or of an element inside it, gives the reader
/// nothing: `<media:content url="…"/>`, Atom's `<content src="…"/>`, an `img` in an XHTML
/// `content`. One with neither, such as an empty `<summary type="html"/>`, has nothing to give.
fn field_read(c: &Node) -> bool {
    let taken = match local(c) {
        "link" => link_of(c).is_some(),
        "category" => c.attribute("term").is_some_and(filled) || filled(&text_of(c)),
        _ => filled(&text_of(c)),
    };
    let address = || c.descendants().any(|d| d.is_element() && ["url", "href", "src"].iter().any(|a| d.attribute(*a).is_some_and(filled)));
    taken || !address()
}

/// Counts, by name, the child elements of an item that aren't read and hold something, and so
/// are left out of what is read: `elev`, `author`, `enclosure` and the like, and a second place
/// of another kind, such as a `polygon` beside the `point` that is read. A W3C point beside a
/// `point` is the same place given twice, which feeds do, and not a second one; neither is a
/// second element of the name that is read. An Atom entry is an item here too, as in the notices
/// beside this one.
fn count_left_out(item: &Node, left_out: &mut LeftOut) {
    // The place `place` reads, found once for the item: the first it has of `FIRST_PLACES`.
    let placed = FIRST_PLACES.into_iter().find(|n| item.children().any(|e| e.is_element() && local(&e) == *n));
    count_elements(
        item,
        "item",
        |c| {
            let name = local(c);
            let second = placed.is_some_and(|p| name != p && !(p == "point" && GEO_ELEMENTS.contains(&name)));
            // An item inside this one is read as a feature of its own.
            let read = (FIELD_ELEMENTS.contains(&name) && field_read(c))
                || (PLACE_ELEMENTS.contains(&name) && !second)
                || matches!(name, "item" | "entry");
            !read && holds_something(c)
        },
        left_out,
    );
}

/// Reads a GeoRSS feed into its points, lines and polygons layers (those with items).
pub fn read(file_name: &str, bytes: &[u8]) -> Result<Vec<(Dataset, ReadReport)>> {
    let name = std::path::Path::new(file_name).file_stem().and_then(|s| s.to_str()).unwrap_or("feed").to_string();
    let text = std::str::from_utf8(bytes).map_err(|_| DataError::Format(format!("{file_name} is not UTF-8 text")))?;
    let opts = ParsingOptions { allow_dtd: false, nodes_limit: crate::io::XML_NODES, ..ParsingOptions::default() };
    let doc = crate::xml::parse(text.trim_start_matches('\u{feff}'), opts).map_err(|e| DataError::Format(format!("{file_name}: {e}")))?;
    let root = doc.root_element();
    if !matches!(local(&root), "rss" | "feed" | "RDF") {
        return Err(DataError::Format(format!("{file_name}: not an RSS or Atom feed")));
    }
    let fields = || FIELDS.iter().map(|f| Field::new(*f, FieldType::Text)).collect::<Vec<_>>();
    let mut layers = [
        Dataset::new(format!("{name} points"), GeometryType::Point, fields()),
        Dataset::new(format!("{name} lines"), GeometryType::Polyline, fields()),
        Dataset::new(format!("{name} polygons"), GeometryType::Polygon, fields()),
    ];
    let mut excess_points = 0usize;
    let (mut skipped, mut without, mut lost_holes) = (0usize, 0usize, 0usize);
    // Details of items that are kept, left out because this reader doesn't read them.
    let mut left_out = LeftOut::new();
    for item in root.descendants().filter(|n| n.is_element() && matches!(local(n), "item" | "entry")) {
        match place(&item, &mut lost_holes, &mut excess_points) {
            Ok(Some(g)) => {
                let i = match g.kind() {
                    GeometryType::Polyline => 1,
                    GeometryType::Polygon => 2,
                    _ => 0,
                };
                if let Some(ds) = layers.get_mut(i) {
                    ds.push_next(Some(g), attrs(&item));
                    count_left_out(&item, &mut left_out);
                }
            }
            Ok(None) => without += 1,
            Err(()) => skipped += 1,
        }
    }
    let mut report = ReadReport { skipped, ..ReadReport::default() };
    if excess_points > 0 {
        let (pairs, verb) = if excess_points == 1 { ("pair", "was") } else { ("pairs", "were") };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedGeometry,
            format!("{excess_points} excess GeoRSS Point coordinate {pairs} {verb} left out"),
        ));
    }
    if skipped > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{skipped} items had places that couldn't be read"),
        ));
    }
    if without > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedFeature,
            format!("{without} items have no place and were left out"),
        ));
    }
    if lost_holes > 0 {
        let what = if lost_holes == 1 {
            "1 hole in a polygon was unreadable and left out".to_string()
        } else {
            format!("{lost_holes} holes in polygons were unreadable and left out")
        };
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedRing, what));
    }
    if !left_out.is_empty() {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedElement,
            format!("{name}: GeoRSS details this reader doesn't keep were left out: {}", left_out_list(&left_out)),
        ));
    }
    // What the file as a whole said goes with its first layer only.
    let out: Vec<(Dataset, ReadReport)> = layers
        .into_iter()
        .filter(|d| !d.features.is_empty())
        .enumerate()
        .map(|(i, d)| (d, if i == 0 { report.clone() } else { ReadReport::default() }))
        .collect();
    if out.is_empty() {
        return Err(DataError::Format(format!("{file_name}: no items with a place")));
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xml_loss_excess_point_pairs_are_counted() {
        for place in [
            "<georss:point>1 2 3 4 5 6</georss:point>",
            "<georss:where><gml:Point><gml:pos>1 2 3 4 5 6</gml:pos></gml:Point></georss:where>",
        ] {
            let xml = format!(
                r#"<rss xmlns:georss="http://www.georss.org/georss" xmlns:gml="http://www.opengis.net/gml"><channel><item><title>kept</title>{place}</item></channel></rss>"#
            );
            let layers = read("a.rss", xml.as_bytes()).unwrap();
            assert_eq!(layers.len(), 1);
            assert_eq!(layers[0].0.features[0].geometry, Some(Geometry::Point(Coord::new(2.0, 1.0))));
            assert_eq!(layers[0].0.value(0, 0), &Value::Text("kept".into()));
            assert_eq!(layers[0].1.messages.texts().collect::<Vec<_>>(), ["2 excess GeoRSS Point coordinate pairs were left out"]);
            let clean = xml.replace("1 2 3 4 5 6", "1 2");
            assert!(read("a.rss", clean.as_bytes()).unwrap()[0].1.messages.is_empty());
        }
    }

    const RSS: &str = r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:gml="http://www.opengis.net/gml" xmlns:geo="http://www.w3.org/2003/01/geo/wgs84_pos#">
<channel><title>Quakes</title>
<item><title>M 4.5</title><link>https://example.com/1</link><pubDate>Mon, 12 Oct 2026 10:00:00 GMT</pubDate><georss:point>45.25 -110.5</georss:point></item>
<item><title>Road</title><georss:line>45 -110 46 -111 47 -111</georss:line></item>
<item><title>Area</title><georss:polygon>45 -110 46 -110 46 -111 45 -110</georss:polygon></item>
<item><title>Box</title><georss:box>42 -71 43 -69</georss:box></item>
<item><title>GML</title><georss:where><gml:Point><gml:pos>10 20</gml:pos></gml:Point></georss:where></item>
<item><title>W3C</title><geo:lat>-33.9</geo:lat><geo:long>151.2</geo:long></item>
<item><title>Bad</title><georss:point>95 0</georss:point></item>
<item><title>None</title></item>
</channel></rss>"#;

    #[test]
    fn reads_rss() {
        assert!(looks_like_georss(RSS));
        let layers = read("q.rss", RSS.as_bytes()).unwrap();
        let names: Vec<&str> = layers.iter().map(|(d, _)| d.name.as_str()).collect();
        assert_eq!(names, ["q points", "q lines", "q polygons"]);
        let points = &layers[0].0;
        assert_eq!(points.features.len(), 3);
        assert_eq!(points.features[0].geometry, Some(Geometry::Point(Coord::new(-110.5, 45.25))));
        assert_eq!(points.features[0].attrs[1], Value::Text("https://example.com/1".into()));
        assert_eq!(points.features[0].attrs[3], Value::Text("Mon, 12 Oct 2026 10:00:00 GMT".into()));
        assert_eq!(layers[2].0.features.len(), 2, "polygon and box");
        let rep = &layers[0].1;
        assert_eq!(rep.skipped, 1);
        assert!(rep.messages.iter().any(|m| m.contains("1 items have no place")));
    }

    /// An Atom entry's page is its `alternate` link, not the first one listed (`self`, `edit`),
    /// and an item filed under several categories keeps them all.
    #[test]
    fn the_page_link_and_every_category_are_kept() {
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:georss="http://www.georss.org/georss">
<entry><title>Quake</title><link rel="self" href="https://x.org/feed/1.atom"/><link rel="enclosure" href="https://x.org/1.kml"/>
<link rel="alternate" href="https://x.org/event/1"/><category term="Past Hour"/><category term="Magnitude 4"/><category term="Past Hour"/>
<georss:point>45 -110</georss:point></entry>
<entry><title>Only self</title><link rel="self" href="https://x.org/feed/2.atom"/><georss:point>46 -110</georss:point></entry>
<entry><title>Empty first</title><link rel="self" href="https://x.org/feed/3.atom"/><link rel="alternate" href=""/><link rel="alternate" href="https://x.org/event/3"/><georss:point>47 -110</georss:point></entry>
<entry><title>Bare then alternate</title><link href="https://x.org/other/4"/><link rel="alternate" href="https://x.org/event/4"/><georss:point>48 -110</georss:point></entry>
</feed>"#;
        let layers = read("q.atom", atom.as_bytes()).unwrap();
        let points = &layers[0].0;
        assert_eq!(points.features[0].attrs[1], Value::Text("https://x.org/event/1".into()));
        assert_eq!(points.features[0].attrs[5], Value::Text("Past Hour; Magnitude 4".into()));
        // With no page link, the one link there is still kept.
        assert_eq!(points.features[1].attrs[1], Value::Text("https://x.org/feed/2.atom".into()));
        assert_eq!(points.features[1].attrs[5], Value::Null);
        // An empty href is no address, so the search goes on to the next alternate link.
        assert_eq!(points.features[2].attrs[1], Value::Text("https://x.org/event/3".into()));
        // An explicit alternate link comes before a link without rel.
        assert_eq!(points.features[3].attrs[1], Value::Text("https://x.org/event/4".into()));
        // RSS: the link is the element's text, and a lone category is as before.
        let rss = r#"<rss xmlns:georss="http://www.georss.org/georss"><channel><item><title>A</title><link>https://x.org/a</link>
<category>Roads</category><georss:point>45 -110</georss:point></item></channel></rss>"#;
        let layers = read("a.rss", rss.as_bytes()).unwrap();
        assert_eq!(layers[0].0.features[0].attrs[1], Value::Text("https://x.org/a".into()));
        assert_eq!(layers[0].0.features[0].attrs[5], Value::Text("Roads".into()));
    }

    #[test]
    fn reads_atom_with_gml() {
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:georss="http://www.georss.org/georss" xmlns:gml="http://www.opengis.net/gml">
<entry><title>Lake</title><link href="https://x.org/lake"/><updated>2026-10-01</updated><id>urn:1</id>
<georss:where><gml:Polygon><gml:exterior><gml:LinearRing><gml:posList>45 -110 46 -110 46 -111 45 -110</gml:posList></gml:LinearRing></gml:exterior>
<gml:interior><gml:LinearRing><gml:posList>45.4 -110.4 45.6 -110.4 45.6 -110.6 45.4 -110.4</gml:posList></gml:LinearRing></gml:interior></gml:Polygon></georss:where></entry>
<entry><title>Env</title><georss:where><gml:Envelope><gml:lowerCorner>42 -71</gml:lowerCorner><gml:upperCorner>43 -69</gml:upperCorner></gml:Envelope></georss:where></entry>
<entry><title>Trail</title><georss:where><gml:LineString><gml:posList>45 -110 46 -111</gml:posList></gml:LineString></georss:where></entry>
</feed>"#;
        let layers = read("a.atom", atom.as_bytes()).unwrap();
        assert_eq!(layers.len(), 2);
        let polys = &layers.iter().find(|(d, _)| d.name.ends_with("polygons")).unwrap().0;
        assert!(matches!(&polys.features[0].geometry, Some(Geometry::Polygon(p)) if p[0].len() == 2));
        assert_eq!(polys.features[0].attrs[1], Value::Text("https://x.org/lake".into()));
        assert_eq!(polys.features[0].attrs[4], Value::Text("urn:1".into()));
    }

    /// What an item carries besides what is read is said once for the feed, with its count and
    /// code: a depth in `georss:elev`, an author, an enclosure. What is read, in RSS's and Atom's
    /// spellings, a place given twice, an empty element and the details of an item left out whole
    /// are not, and what is read stays as it was.
    #[test]
    fn details_this_reader_doesnt_keep_are_said() {
        let lossy = r#"<rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:dc="http://purl.org/dc/elements/1.1/">
<channel><title>Quakes</title>
<item><title>M 5.8</title><link>https://x.org/1</link><description>near</description><pubDate>Sat, 19 Dec 2026 21:36:22 GMT</pubDate>
<guid>urn:1</guid><category>Past Week</category><georss:point>38.91 43.7259</georss:point><georss:elev>-10000</georss:elev>
<georss:elev>-9000</georss:elev><dc:creator>us</dc:creator><enclosure url="https://x.org/1.jpg" length="1" type="image/jpeg"/></item>
<item><title>Fault</title><georss:line>45 -110 46 -111</georss:line><georss:elev>-5000</georss:elev></item>
<item><title>No place</title><georss:elev>-7000</georss:elev><author>left out whole</author></item>
</channel></rss>"#;
        let atom = r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:georss="http://www.georss.org/georss">
<entry><id>urn:1</id><title>M 5.8</title><updated>2026-12-22T06:13:27Z</updated><link rel="alternate" href="https://x.org/1"/>
<summary>near</summary><georss:point>38.91 43.7259</georss:point><georss:elev>-10000</georss:elev><category term="Past Week"/>
<author><name>us</name></author></entry>
</feed>"#;
        let clean = r#"<feed xmlns="http://www.w3.org/2005/Atom" xmlns:georss="http://www.georss.org/georss"
 xmlns:gml="http://www.opengis.net/gml" xmlns:geo="http://www.w3.org/2003/01/geo/wgs84_pos#" xmlns:dc="http://purl.org/dc/elements/1.1/">
<title>Feed</title>
<entry><title>Atom</title><link rel="alternate" href="https://x.org/a"/><summary>short</summary><updated>2026-12-22T06:13:27Z</updated>
<id>urn:a</id><category term="Past Week"/><georss:where><gml:Point><gml:pos>38.91 43.7259</gml:pos></gml:Point></georss:where>
<georss:elev/><georss:radius> </georss:radius></entry>
<entry><title>W3C</title><content>long</content><published>2026-12-19T21:36:22Z</published><geo:lat>-33.9</geo:lat>
<geo:long>151.2</geo:long></entry>
<entry><title>Twice</title><dc:date>2026-12-19</dc:date><georss:point>-33.9 151.2</georss:point><geo:lat>-33.9</geo:lat>
<geo:lon>151.2</geo:lon></entry>
<entry><title>Holder</title><geo:Point><geo:lat>10</geo:lat><geo:long>20</geo:long></geo:Point></entry>
<entry><title>Line</title><georss:line>45 -110 46 -111</georss:line></entry>
<entry><title>Area</title><georss:polygon>45 -110 46 -110 46 -111 45 -110</georss:polygon></entry>
<entry><title>Box</title><georss:box>42 -71 43 -69</georss:box></entry>
</feed>"#;
        let said = |file: &str, xml: &str| -> Vec<Vec<String>> {
            let dropped = Some(crate::loss::LossCode::DroppedElement);
            let layers = read(file, xml.as_bytes()).unwrap();
            layers.iter().map(|(_, r)| r.messages.iter().filter(|m| m.loss == dropped).map(|m| m.as_str().to_string()).collect()).collect()
        };
        let text = |s: &str| Value::Text(s.into());
        // Two `georss:elev` on one item are one item, and the item with no place is said as
        // such, not also as left-out details.
        let details = "q: GeoRSS details this reader doesn't keep were left out: elev on 2 items, creator on 1 item, \
                       enclosure on 1 item";
        assert_eq!(said("q.rss", lossy), [vec![details.to_string()], Vec::new()], "once, with the first layer");
        let layers = read("q.rss", lossy.as_bytes()).unwrap();
        let quake = &layers[0].0.features[0];
        assert_eq!(quake.geometry, Some(Geometry::Point(Coord::new(43.7259, 38.91))));
        assert_eq!(
            quake.attrs,
            [text("M 5.8"), text("https://x.org/1"), text("near"), text("Sat, 19 Dec 2026 21:36:22 GMT"), text("urn:1"), text("Past Week")]
        );
        // An Atom entry is an item too, as the notices beside this one call it.
        assert_eq!(
            said("usgs.atom", atom),
            [["usgs: GeoRSS details this reader doesn't keep were left out: author on 1 item, elev on 1 item"]]
        );
        // A second place of another kind is a place the reader doesn't keep: a polygon beside
        // the point it reads, a W3C point beside the line it reads.
        let second = r#"<rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:geo="http://www.w3.org/2003/01/geo/wgs84_pos#">
<channel><item><title>Both</title><georss:point>38.91 43.7259</georss:point>
<georss:polygon>45 -110 46 -110 46 -111 45 -110</georss:polygon></item>
<item><title>Fault</title><georss:line>45 -110 46 -111</georss:line><geo:lat>45</geo:lat><geo:long>-110</geo:long></item>
</channel></rss>"#;
        let places = "s: GeoRSS details this reader doesn't keep were left out: lat on 1 item, long on 1 item, polygon on 1 item";
        assert_eq!(said("s.rss", second), [vec![places.to_string()], Vec::new()]);
        // An element with a name that is read, but holding an address and nothing the reader takes
        // (its own or of an element inside it), is said. One marked as having no value (`xsi:nil`)
        // loses nothing, whatever else it carries; an attribute that is only named `nil` is kept.
        // An item inside an item is read as a feature of its own, so the outer one doesn't lose it.
        let media = r#"<rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:media="http://search.yahoo.com/mrss/"
 xmlns:xsi="http://www.w3.org/2001/XMLSchema-instance">
<channel><item><title>A</title><georss:point>38.91 43.7259</georss:point><media:content url="https://x.org/1.jpg" type="image/jpeg"/>
<georss:elev xsi:nil="true" unit="m"/><georss:radius xsi:nil="false"/><summary type="html"></summary></item>
<item><title>B</title><georss:point>38.91 43.7259</georss:point><content type="xhtml"><div><img src="https://x.org/2.png"/></div></content></item>
<item><title>C</title><georss:point>38.91 43.7259</georss:point><link url="https://x.org/a"/><category href="https://x.org/tag"/>
<extra nil="payload"/></item>
<item><title>D</title><georss:point>38.91 43.7259</georss:point><georss:elev xsi:nil="true">5</georss:elev>
<item><title>Inside D</title><georss:point>38.91 43.7259</georss:point></item></item></channel></rss>"#;
        let addresses = "m: GeoRSS details this reader doesn't keep were left out: content on 2 items, category on 1 item, \
                         extra on 1 item, link on 1 item";
        assert_eq!(said("m.rss", media), [[addresses]]);
        // Everything read and nothing else: no notice, and each spelling's value is kept.
        let layers = read("c.atom", clean.as_bytes()).unwrap();
        let notes: Vec<&str> = layers.iter().flat_map(|(_, r)| r.messages.texts()).collect();
        assert!(notes.is_empty(), "{notes:?}");
        let points = &layers[0].0;
        assert_eq!(points.features.len(), 4);
        assert_eq!(
            points.features[0].attrs,
            [text("Atom"), text("https://x.org/a"), text("short"), text("2026-12-22T06:13:27Z"), text("urn:a"), text("Past Week")]
        );
        assert_eq!(points.features[1].attrs[2], text("long"));
        assert_eq!(points.features[1].attrs[3], text("2026-12-19T21:36:22Z"));
        assert_eq!(points.features[2].attrs[3], text("2026-12-19"));
    }

    #[test]
    fn junk_is_refused() {
        assert!(read("x.rss", b"<html></html>").is_err());
        assert!(read("x.rss", b"<rss><channel><item><title>x</title></item></channel></rss>").is_err(), "no places");
        assert!(read("x.rss", b"\xff\xfe").is_err());
        let truncated: Vec<u8> = RSS.bytes().take(RSS.len() / 2).collect();
        assert!(read("x.rss", &truncated).is_err());
        assert_eq!(lat_lons("1 2 3"), None);
        assert_eq!(lat_lons("nan 2"), None);
    }

    #[test]
    fn unreadable_interior_ring_is_said() {
        let feed = |hole: &str| {
            format!(
                r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:gml="http://www.opengis.net/gml">
<channel><title>Zoning</title>
<item><title>Park</title><georss:where><gml:Polygon>
  <gml:exterior><gml:LinearRing><gml:posList>45 -110 46 -110 46 -111 45 -110</gml:posList></gml:LinearRing></gml:exterior>
  <gml:interior><gml:LinearRing><gml:posList>{hole}</gml:posList></gml:LinearRing></gml:interior>
</gml:Polygon></georss:where></item>
</channel></rss>"#
            )
        };

        let lossy = read("lossy.rss", feed("bad coords").as_bytes()).unwrap();
        assert_eq!(lossy[0].0.features.len(), 1);
        assert!(lossy[0].0.features[0].geometry.is_some());
        assert!(
            lossy[0].1.messages.iter().any(|m| m.loss == Some(crate::loss::LossCode::DroppedRing)
                && m.text.contains("1 hole in a polygon was unreadable and left out")),
            "{:?}",
            lossy[0].1.messages
        );

        let clean = read("clean.rss", feed("45.2 -110.2 45.8 -110.2 45.8 -110.8 45.2 -110.2").as_bytes()).unwrap();
        assert_eq!(clean[0].0.features.len(), 1);
        assert!(clean[0].1.messages.iter().all(|m| m.loss.is_none()));

        let multi = r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:gml="http://www.opengis.net/gml">
<channel><title>Zoning</title>
<item><title>Park</title><georss:where><gml:Polygon>
  <gml:exterior><gml:LinearRing><gml:posList>45 -110 46 -110 46 -111 45 -110</gml:posList></gml:LinearRing></gml:exterior>
  <gml:interior><gml:LinearRing><gml:posList>bad one</gml:posList></gml:LinearRing></gml:interior>
  <gml:interior><gml:LinearRing><gml:posList>bad two</gml:posList></gml:LinearRing></gml:interior>
</gml:Polygon></georss:where></item>
</channel></rss>"#;
        let lossy_multi = read("multi.rss", multi.as_bytes()).unwrap();
        assert!(
            lossy_multi[0]
                .1
                .messages
                .iter()
                .any(|m| m.loss.is_some() && m.text.contains("2 holes in polygons were unreadable and left out")),
            "{:?}",
            lossy_multi[0].1.messages
        );

        let mixed = r#"<?xml version="1.0"?>
<rss version="2.0" xmlns:georss="http://www.georss.org/georss" xmlns:gml="http://www.opengis.net/gml">
<channel><title>Zoning</title>
<item><title>Park</title><georss:where><gml:Polygon>
  <gml:exterior><gml:LinearRing><gml:posList>45 -110 46 -110 46 -111 45 -110</gml:posList></gml:LinearRing></gml:exterior>
  <gml:interior><gml:LinearRing><gml:posList>45.2 -110.2 45.8 -110.2 45.8 -110.8 45.2 -110.2</gml:posList></gml:LinearRing></gml:interior>
  <gml:interior><gml:LinearRing><gml:posList>corrupt hole</gml:posList></gml:LinearRing></gml:interior>
</gml:Polygon></georss:where></item>
</channel></rss>"#;
        let mixed_lossy = read("mixed.rss", mixed.as_bytes()).unwrap();
        assert!(
            mixed_lossy[0]
                .1
                .messages
                .iter()
                .any(|m| m.loss.is_some() && m.text.contains("1 hole in a polygon was unreadable and left out")),
            "{:?}",
            mixed_lossy[0].1.messages
        );
        match &mixed_lossy[0].0.features[0].geometry {
            Some(Geometry::Polygon(polys)) => assert_eq!(polys[0].len(), 2, "must keep exterior and valid interior ring"),
            other => panic!("expected polygon, got {other:?}"),
        }
    }
}
