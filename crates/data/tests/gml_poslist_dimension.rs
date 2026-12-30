use rustgis_data::{Coord, Dataset, Geometry, ReadReport, gml};

fn read(geometry: &str) -> (Dataset, ReadReport) {
    let xml = format!(
        r#"<wfs:FeatureCollection xmlns:wfs="http://www.opengis.net/wfs/2.0"
        xmlns:gml="http://www.opengis.net/gml/3.2" xmlns:app="http://example.com/app">
        <wfs:member><app:shape><app:geometry>{geometry}</app:geometry></app:shape></wfs:member>
        </wfs:FeatureCollection>"#
    );
    gml::read("shape.gml", xml.as_bytes()).unwrap().remove(0)
}

fn line(dataset: &Dataset) -> Vec<Coord> {
    let geometry = dataset.features.geometry(0).unwrap();
    let Geometry::Line(parts) = geometry.as_ref() else {
        panic!("expected a line, found {geometry:?}");
    };
    assert_eq!(parts.len(), 1);
    parts[0].clone()
}

#[test]
fn poslist_uses_the_scoped_3d_crs() {
    for (system, positions, xy) in [
        ("EPSG:4979", "10 48 0 11 49 -5", [Coord::new(10.0, 48.0), Coord::new(11.0, 49.0)]),
        ("urn:ogc:def:crs,crs:EPSG::4326,crs:EPSG::5773", "48 10 0 49 11 -5", [Coord::new(10.0, 48.0), Coord::new(11.0, 49.0)]),
        ("EPSG:7415", "155000 463000 0 155010 463010 -5", [Coord::new(155000.0, 463000.0), Coord::new(155010.0, 463010.0)]),
    ] {
        let (dataset, report) = read(&format!(
            r#"<gml:MultiCurve srsName="{system}"><gml:curveMember><gml:LineString>
            <gml:posList>{positions}</gml:posList></gml:LineString></gml:curveMember></gml:MultiCurve>"#
        ));
        assert_eq!(line(&dataset), xy, "{system}");
        assert_eq!(dataset.features.zm(0).unwrap().z().unwrap(), &[0.0, -5.0], "{system}");
        assert!(report.messages.is_empty(), "{system}: {:?}", report.messages);
    }
}

#[test]
fn poslist_keeps_2d_when_its_structure_identifies_the_stride() {
    for (attributes, positions, len) in [
        ("", "10 48 11 49", 2),
        (r#"srsDimension="2""#, "10 48 11 49 12 50", 3),
        (r#"count="3""#, "10 48 11 49 12 50", 3),
        (r#"srsName="EPSG:4326""#, "10 48 11 49 12 50", 3),
    ] {
        let (dataset, report) =
            read(&format!(r#"<gml:LineString srsName="EPSG:4979"><gml:posList {attributes}>{positions}</gml:posList></gml:LineString>"#));
        let xy = [Coord::new(10.0, 48.0), Coord::new(11.0, 49.0), Coord::new(12.0, 50.0)];
        assert_eq!(line(&dataset), xy[..len], "{attributes}");
        assert!(dataset.features.zm(0).is_none(), "{attributes}");
        assert!(report.messages.is_empty(), "{attributes}: {:?}", report.messages);
    }
    let (dataset, report) =
        read(r#"<gml:LineString srsName="EPSG:4979"><gml:posList count="2">10 48 0 11 49 -5</gml:posList></gml:LineString>"#);
    assert_eq!(dataset.features.zm(0).unwrap().z().unwrap(), &[0.0, -5.0]);
    assert!(report.messages.is_empty());

    let (dataset, report) =
        read(r#"<gml:LineString srsName="EPSG:4979"><gml:posList>10 48 0 11 49 -5 12 50 7</gml:posList></gml:LineString>"#);
    assert_eq!(line(&dataset), [Coord::new(10.0, 48.0), Coord::new(11.0, 49.0), Coord::new(12.0, 50.0)]);
    assert_eq!(dataset.features.zm(0).unwrap().z().unwrap(), &[0.0, -5.0, 7.0]);
    assert!(report.messages.is_empty());
}

#[test]
fn ring_closure_can_distinguish_xy_from_xyz() {
    for (positions, len, heights) in
        [("10 48 14 48 14 52 12 52 10 52 10 48", 6, None), ("10 48 0 11 48 -5 11 49 2 10 48 0", 4, Some([0.0, -5.0, 2.0, 0.0]))]
    {
        let (dataset, report) = read(&format!(
            r#"<gml:Polygon srsName="EPSG:4979"><gml:exterior><gml:LinearRing>
            <gml:posList>{positions}</gml:posList>
            </gml:LinearRing></gml:exterior></gml:Polygon>"#
        ));
        let geometry = dataset.features.geometry(0).unwrap();
        let Geometry::Polygon(polygons) = geometry.as_ref() else {
            panic!("expected a polygon, found {geometry:?}");
        };
        let ring = &polygons[0][0];
        assert_eq!(ring.len(), len);
        assert_eq!(ring.first(), ring.last());
        let values = dataset.features.zm(0).and_then(|z| z.z().map(<[f64]>::to_vec));
        assert_eq!(values.as_deref(), heights.as_ref().map(<[f64; 4]>::as_slice));
        assert!(report.messages.is_empty());
    }
}

#[test]
fn poslist_uses_all_three_geocentric_axes() {
    let (dataset, _) =
        read(r#"<gml:LineString srsName="EPSG:4978"><gml:posList>6378137 0 0 6378137 100 50</gml:posList></gml:LineString>"#);
    assert_eq!(line(&dataset), [Coord::new(6378137.0, 0.0), Coord::new(6378137.0, 100.0)]);
    assert_eq!(dataset.features.zm(0).unwrap().z().unwrap(), &[0.0, 50.0]);
}

#[test]
fn split_linear_ring_does_not_use_whole_ring_xy_heuristic() {
    for (children, expected_len, has_zm) in [
        (r#"<gml:description>ring</gml:description><gml:posList>10 48 14 48 14 52 12 52 10 52 10 48</gml:posList>"#, 6, false),
        (r#"<gml:posList>10 48 14 48 14 52 12 52 10 52 10 48</gml:posList><gml:pos>10 48 0</gml:pos>"#, 5, true),
        (r#"<gml:pos>10 48 0</gml:pos><gml:posList>10 48 14 48 14 52 12 52 10 52 10 48</gml:posList>"#, 6, true),
    ] {
        let (dataset, report) = read(&format!(
            r#"<gml:Polygon srsName="EPSG:4979"><gml:exterior><gml:LinearRing>{children}</gml:LinearRing></gml:exterior></gml:Polygon>"#
        ));
        let geometry = dataset.features.geometry(0).unwrap();
        let Geometry::Polygon(polygons) = geometry.as_ref() else {
            panic!("expected a polygon, found {geometry:?}");
        };
        assert_eq!(polygons[0][0].len(), expected_len, "{children}");
        assert_eq!(dataset.features.zm(0).is_some(), has_zm, "{children}");
        assert!(report.messages.is_empty(), "{children}: {:?}", report.messages);
    }
}
