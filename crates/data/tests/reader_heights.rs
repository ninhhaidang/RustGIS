use rustgis_data::{Dataset, Zm, citygml, cityjson, dxf, landxml};

fn heights(ds: &Dataset) -> Option<Vec<f64>> {
    ds.features.zm(0).as_deref().and_then(Zm::z).map(<[f64]>::to_vec)
}

#[test]
fn drawing_and_city_line_heights_follow_the_vertices() {
    let city = br#"{
        "type": "CityJSON", "version": "2.0",
        "transform": {"scale": [1,1,1], "translate": [0,0,0]},
        "vertices": [[1,2,0], [1,2,-7], [3,4,5]],
        "CityObjects": {"road": {"type": "Road", "geometry": [
            {"type": "MultiLineString", "lod": "0", "boundaries": [[0,1,2], [2,1]]}
        ]}}
    }"#;
    let gml = br#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"
        xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml">
        <core:cityObjectMember><bldg:Building gml:id="line">
        <bldg:lod1MultiCurve><gml:MultiCurve srsName="EPSG:4326"><gml:curveMember><gml:LineString>
        <gml:posList srsDimension="3">1 2 0 1 2 -7 3 4 5</gml:posList></gml:LineString>
        </gml:curveMember></gml:MultiCurve></bldg:lod1MultiCurve>
        </bldg:Building></core:cityObjectMember></core:CityModel>"#;
    let drawing = b"0\nSECTION\n2\nENTITIES\n0\nLINE\n8\n0\n10\n1\n20\n2\n30\n0\n11\n3\n21\n4\n31\n-7\n0\nENDSEC\n0\nEOF\n";
    let land = br#"<LandXML><Alignments><Alignment name="bank"><CoordGeom><IrregularLine>
        <PntList3D>2 1 0 2 1 -7 4 3 5</PntList3D>
        </IrregularLine></CoordGeom></Alignment></Alignments></LandXML>"#;
    let json = cityjson::read("a.city.json", city, None).unwrap();
    let gml = citygml::read("a.gml", gml, None).unwrap();
    let dxf = dxf::read("a.dxf", drawing, &dxf::Options::default()).unwrap();
    let land = landxml::read("a.xml", land, None).unwrap();
    assert_eq!(
        [heights(&json[0].0), heights(&gml[0].0), heights(&dxf[0].0), heights(&land[0].0)],
        [Some(vec![0.0, -7.0, 5.0, 5.0, -7.0]), Some(vec![0.0, -7.0, 5.0]), Some(vec![0.0, -7.0]), Some(vec![0.0, -7.0, 5.0])],
    );
    assert!([json, gml, dxf, land].iter().all(|layers| layers.iter().all(|(ds, _)| !ds.zm_dropped)));
}

#[test]
fn landxml_keeps_distinct_closing_heights_and_counts_only_retained_faces() {
    let xml = br#"<LandXML><CoordinateSystem epsgCode="4326"/>
      <Parcels><Parcel><CoordGeom><IrregularLine><Start>0 0 1</Start><End>0 0 9</End>
        <PntList3D>0 0 9 1 0 6 1 1 5 0 0 1</PntList3D></IrregularLine></CoordGeom></Parcel></Parcels>
      <Surfaces><Surface name="ground"><Definition><Pnts>
        <P id="1">0 0 INF</P><P id="2">1 0 0</P><P id="3">1 1 -5</P><P id="4">0 1 INF</P>
      </Pnts><Faces><F>1 2 3</F><F>1 3 2</F><F i="1">2 3 4</F></Faces></Definition></Surface></Surfaces>
    </LandXML>"#;
    let layers = rustgis_data::landxml::read("survey.xml", xml, None).unwrap();
    let parcel = layers.iter().find(|(ds, _)| ds.name.ends_with("parcels")).unwrap();
    assert_eq!(parcel.0.features.zm(0).unwrap().z().unwrap(), &[1.0, 5.0, 6.0, 9.0, 1.0]);
    let surfaces = layers.iter().find(|(ds, _)| ds.name.ends_with("surfaces")).unwrap();
    assert!(surfaces.0.features.zm(0).unwrap().z().unwrap()[0].is_nan());
    let notices: Vec<_> = surfaces
        .1
        .messages
        .iter()
        .filter(|note| note.loss == Some(rustgis_data::loss::LossCode::DroppedZm))
        .map(|note| note.as_str())
        .collect();
    assert_eq!(notices, ["2 features had infinite Z or M values (heights or measures), which are read as missing"]);
}

#[test]
fn landxml_counts_a_path_with_infinite_heights_once() {
    let xml = br#"<LandXML><CoordinateSystem epsgCode="4326"/>
      <Alignments><Alignment name="bank"><CoordGeom>
        <Line><Start>1 2 0</Start><End>2 3 INF</End></Line>
        <Line><Start>2 3 INF</Start><End>3 4 5</End></Line>
      </CoordGeom></Alignment></Alignments>
    </LandXML>"#;
    let layers = landxml::read("shared.xml", xml, None).unwrap();
    let (layer, report) = &layers[0];
    let z = heights(layer).unwrap();
    assert_eq!(z.len(), 3);
    assert!(z[1].is_nan());
    let notices: Vec<_> = report
        .messages
        .iter()
        .filter(|note| note.loss == Some(rustgis_data::loss::LossCode::DroppedZm))
        .map(|note| note.as_str())
        .collect();
    assert_eq!(notices, ["1 feature had infinite Z or M values (heights or measures), which are read as missing"]);
}

#[test]
fn landxml_checks_the_ellipsoid_against_the_horizontal_override() {
    use rustgis_data::crs_block::CrsBlock;
    use rustgis_data::loss::LossCode;
    use rustgis_data::raster::Crs;

    let xml = br#"<LandXML><CoordinateSystem epsgCode="4979"/>
      <CgPoints><CgPoint name="spot">40 -90 5</CgPoint></CgPoints>
    </LandXML>"#;
    let wgs84 = landxml::read("spot.xml", xml, Some(Crs::LonLat)).unwrap();
    assert_eq!(wgs84[0].0.crs_block, Some(CrsBlock::ellipsoidal()));
    assert!(!wgs84[0].1.messages.iter().any(|note| note.loss == Some(LossCode::DroppedVerticalCrs)));
    let nad83 = landxml::read("spot.xml", xml, Crs::from_epsg(4269)).unwrap();
    assert_eq!(heights(&nad83[0].0), Some(vec![5.0]));
    assert_eq!(nad83[0].0.crs_block, Some(CrsBlock::unknown()));
    assert!(nad83[0].1.messages.iter().any(|note| note.loss == Some(LossCode::DroppedVerticalCrs)));
}

#[test]
fn citygml_records_vertical_systems_of_retained_lines() {
    use rustgis_data::crs_block::CrsBlock;
    use rustgis_data::loss::LossCode;

    let line = |id, height_code| {
        format!(
            r#"<core:cityObjectMember><bldg:Building gml:id="{id}">
            <bldg:lod1MultiCurve><gml:MultiCurve><gml:curveMember>
            <gml:LineString srsName="urn:ogc:def:crs,crs:EPSG::32633,crs:EPSG::{height_code}">
                <gml:posList srsDimension="3">500000 4600000 0 500010 4600010 5</gml:posList>
            </gml:LineString></gml:curveMember></gml:MultiCurve></bldg:lod1MultiCurve>
            </bldg:Building></core:cityObjectMember>"#
        )
    };
    let read = |members: String| {
        let xml = format!(
            r#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"
            xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml">
            <gml:boundedBy><gml:Envelope srsName="EPSG:32633">
                <gml:lowerCorner>500000 4600000</gml:lowerCorner><gml:upperCorner>500010 4600010</gml:upperCorner>
            </gml:Envelope></gml:boundedBy>
            {members}</core:CityModel>"#
        );
        citygml::read("model.gml", xml.as_bytes(), None).unwrap().remove(0)
    };
    let (layer, report) = read(line("a", 5773));
    assert_eq!(layer.crs_block, CrsBlock::of_epsg(5773));
    assert!(!report.messages.iter().any(|note| note.loss == Some(LossCode::DroppedVerticalCrs)));

    let (layer, report) = read(line("a", 5773) + &line("b", 3855));
    assert_eq!(layer.crs_block, Some(CrsBlock::unknown()));
    assert_eq!(heights(&layer), Some(vec![0.0, 5.0]));
    let notices: Vec<_> = report.messages.iter().filter(|note| note.loss == Some(LossCode::DroppedVerticalCrs)).collect();
    assert_eq!(notices.len(), 1);
    assert!(notices[0].contains("2 retained lines name different or unrecognised vertical systems"));

    // Equivalent vertical systems spelled differently (EPSG:7415 vs EPSG:28992+5709) agree.
    let nap_pair = r#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"
        xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml">
        <gml:boundedBy><gml:Envelope srsName="EPSG:28992">
            <gml:lowerCorner>155000 463000</gml:lowerCorner><gml:upperCorner>155010 463010</gml:upperCorner>
        </gml:Envelope></gml:boundedBy>
        <core:cityObjectMember><bldg:Building gml:id="a"><bldg:lod1MultiCurve><gml:MultiCurve><gml:curveMember>
            <gml:LineString srsName="EPSG:7415"><gml:posList srsDimension="3">155000 463000 1 155010 463010 2</gml:posList></gml:LineString>
        </gml:curveMember></gml:MultiCurve></bldg:lod1MultiCurve></bldg:Building></core:cityObjectMember>
        <core:cityObjectMember><bldg:Building gml:id="b"><bldg:lod1MultiCurve><gml:MultiCurve><gml:curveMember>
            <gml:LineString srsName="urn:ogc:def:crs,crs:EPSG::28992,crs:EPSG::5709"><gml:posList srsDimension="3">155000 463000 3 155010 463010 4</gml:posList></gml:LineString>
        </gml:curveMember></gml:MultiCurve></bldg:lod1MultiCurve></bldg:Building></core:cityObjectMember>
    </core:CityModel>"#;
    let (layer, report) = citygml::read("nap.gml", nap_pair.as_bytes(), None).unwrap().remove(0);
    assert_eq!(layer.crs_block, CrsBlock::of_epsg(5709));
    assert!(!report.messages.iter().any(|note| note.loss == Some(LossCode::DroppedVerticalCrs)));

    // Mixing a height-bearing line with a known vertical system and another with none resolves to unknown.
    let untagged_3d = r#"<core:cityObjectMember><bldg:Building gml:id="u">
        <bldg:lod1MultiCurve><gml:MultiCurve><gml:curveMember>
        <gml:LineString srsName="EPSG:32633"><gml:posList srsDimension="3">500000 4600000 1 500010 4600010 2</gml:posList></gml:LineString>
        </gml:curveMember></gml:MultiCurve></bldg:lod1MultiCurve></bldg:Building></core:cityObjectMember>"#;
    let (layer, report) = read(line("a", 5773) + untagged_3d);
    assert_eq!(layer.crs_block, Some(CrsBlock::unknown()));
    assert!(report.messages.iter().any(|note| note.loss == Some(LossCode::DroppedVerticalCrs)));

    // An inline Point descendant naming a different vertical system does not override the enclosing MultiCurve's,
    // and a cross-member xlink to a LineString inherits its enclosing MultiCurve's srsName.
    let inherited_and_linked = r##"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"
        xmlns:bldg="http://www.opengis.net/citygml/building/2.0"
        xmlns:tran="http://www.opengis.net/citygml/transportation/2.0"
        xmlns:gml="http://www.opengis.net/gml" xmlns:xlink="http://www.w3.org/1999/xlink">
        <gml:boundedBy><gml:Envelope srsName="EPSG:32633">
            <gml:lowerCorner>500000 4600000</gml:lowerCorner><gml:upperCorner>500010 4600010</gml:upperCorner>
        </gml:Envelope></gml:boundedBy>
        <core:cityObjectMember><bldg:Building gml:id="b1"><bldg:lod1MultiCurve>
            <gml:MultiCurve srsName="urn:ogc:def:crs,crs:EPSG::32633,crs:EPSG::5773"><gml:curveMember>
                <gml:LineString gml:id="shared-line">
                    <gml:pointProperty><gml:Point srsName="urn:ogc:def:crs,crs:EPSG::32633,crs:EPSG::3855"><gml:pos srsDimension="3">500000 4600000 1</gml:pos></gml:Point></gml:pointProperty>
                    <gml:pos srsDimension="3">500010 4600010 5</gml:pos>
                </gml:LineString>
            </gml:curveMember></gml:MultiCurve>
        </bldg:lod1MultiCurve></bldg:Building></core:cityObjectMember>
        <core:cityObjectMember><tran:Road gml:id="r1"><tran:lod1MultiCurve>
            <gml:MultiCurve><gml:curveMember xlink:href="#shared-line"/></gml:MultiCurve>
        </tran:lod1MultiCurve></tran:Road></core:cityObjectMember>
    </core:CityModel>"##;
    let out = citygml::read("linked.gml", inherited_and_linked.as_bytes(), None).unwrap();
    let bldg = out.iter().find(|(ds, _)| ds.name.contains("Building")).unwrap();
    let road = out.iter().find(|(ds, _)| ds.name.contains("Road")).unwrap();
    assert_eq!(bldg.0.crs_block, CrsBlock::of_epsg(5773));
    assert_eq!(road.0.crs_block, CrsBlock::of_epsg(5773));

    // A horizontal-only LineString inside a compound MultiCurve stops at its nearest declaration
    // (unknown), and an OrientableCurve inherits from its base LineString.
    let nearest_and_oriented = r#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"
        xmlns:bldg="http://www.opengis.net/citygml/building/2.0"
        xmlns:tran="http://www.opengis.net/citygml/transportation/2.0"
        xmlns:gml="http://www.opengis.net/gml">
        <gml:boundedBy><gml:Envelope srsName="EPSG:32633">
            <gml:lowerCorner>500000 4600000</gml:lowerCorner><gml:upperCorner>500010 4600010</gml:upperCorner>
        </gml:Envelope></gml:boundedBy>
        <core:cityObjectMember><bldg:Building gml:id="b1"><bldg:lod1MultiCurve>
            <gml:MultiCurve srsName="urn:ogc:def:crs,crs:EPSG::32633,crs:EPSG::5773"><gml:curveMember>
                <gml:LineString srsName="EPSG:32633"><gml:posList srsDimension="3">500000 4600000 1 500010 4600010 5</gml:posList></gml:LineString>
            </gml:curveMember></gml:MultiCurve>
        </bldg:lod1MultiCurve></bldg:Building></core:cityObjectMember>
        <core:cityObjectMember><tran:Road gml:id="r1"><tran:lod1MultiCurve>
            <gml:MultiCurve><gml:curveMember><gml:OrientableCurve orientation="-"><gml:baseCurve>
                <gml:LineString srsName="urn:ogc:def:crs,crs:EPSG::32633,crs:EPSG::5773">
                    <gml:posList srsDimension="3">500000 4600000 1 500010 4600010 5</gml:posList>
                </gml:LineString>
            </gml:baseCurve></gml:OrientableCurve></gml:curveMember></gml:MultiCurve>
        </tran:lod1MultiCurve></tran:Road></core:cityObjectMember>
    </core:CityModel>"#;
    let out = citygml::read("oriented.gml", nearest_and_oriented.as_bytes(), None).unwrap();
    let bldg = out.iter().find(|(ds, _)| ds.name.contains("Building")).unwrap();
    let road = out.iter().find(|(ds, _)| ds.name.contains("Road")).unwrap();
    assert_eq!(bldg.0.crs_block, Some(CrsBlock::unknown()));
    assert_eq!(road.0.crs_block, CrsBlock::of_epsg(5773));

    // A featureMembers holder's srsName is preserved on cross-member linked copies too.
    let holder_linked = r##"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"
        xmlns:bldg="http://www.opengis.net/citygml/building/2.0"
        xmlns:tran="http://www.opengis.net/citygml/transportation/2.0"
        xmlns:gml="http://www.opengis.net/gml" xmlns:xlink="http://www.w3.org/1999/xlink">
        <gml:boundedBy><gml:Envelope srsName="EPSG:32633">
            <gml:lowerCorner>500000 4600000</gml:lowerCorner><gml:upperCorner>500010 4600010</gml:upperCorner>
        </gml:Envelope></gml:boundedBy>
        <gml:featureMembers srsName="urn:ogc:def:crs,crs:EPSG::32633,crs:EPSG::5773">
            <bldg:Building gml:id="b1"><bldg:lod1MultiCurve><gml:MultiCurve><gml:curveMember>
                <gml:LineString gml:id="fm-line"><gml:posList srsDimension="3">500000 4600000 1 500010 4600010 5</gml:posList></gml:LineString>
            </gml:curveMember></gml:MultiCurve></bldg:lod1MultiCurve></bldg:Building>
            <tran:Road gml:id="r1"><tran:lod1MultiCurve><gml:MultiCurve>
                <gml:curveMember xlink:href="#fm-line"/>
            </gml:MultiCurve></tran:lod1MultiCurve></tran:Road>
        </gml:featureMembers>
    </core:CityModel>"##;
    let out = citygml::read("holder.gml", holder_linked.as_bytes(), None).unwrap();
    let bldg = out.iter().find(|(ds, _)| ds.name.contains("Building")).unwrap();
    let road = out.iter().find(|(ds, _)| ds.name.contains("Road")).unwrap();
    assert_eq!(bldg.0.crs_block, CrsBlock::of_epsg(5773));
    assert_eq!(road.0.crs_block, CrsBlock::of_epsg(5773));
}

#[test]
fn landxml_same_xy_reversal_handles_unreadable_endpoint_copy() {
    let reversed = br#"<LandXML><CoordinateSystem epsgCode="4326"/>
      <Alignments><Alignment name="rev"><CoordGeom><IrregularLine>
        <Start>0 0 1</Start><End>0 0 9</End>
        <PntList3D>0 0 9 1 1 5 x x x</PntList3D>
      </IrregularLine></CoordGeom></Alignment></Alignments>
    </LandXML>"#;
    let forward = br#"<LandXML><CoordinateSystem epsgCode="4326"/>
      <Alignments><Alignment name="fwd"><CoordGeom><IrregularLine>
        <Start>0 0 1</Start><End>0 0 9</End>
        <PntList3D>0 0 1 1 1 5 x x x</PntList3D>
      </IrregularLine></CoordGeom></Alignment></Alignments>
    </LandXML>"#;
    let rev = landxml::read("rev.xml", reversed, None).unwrap();
    let fwd = landxml::read("fwd.xml", forward, None).unwrap();
    assert_eq!(heights(&rev[0].0), Some(vec![1.0, 5.0, 9.0]));
    assert_eq!(heights(&fwd[0].0), Some(vec![1.0, 5.0, 9.0]));
}

#[test]
fn dxf_and_city_models_read_overflowing_heights_as_missing() {
    use rustgis_data::loss::LossCode;

    let drawing = b"0\nSECTION\n2\nENTITIES\n0\nLINE\n10\n1\n20\n2\n30\n1e400\n11\n3\n21\n4\n31\n-7\n0\nENDSEC\n0\nEOF\n";
    let drawing = dxf::read("a.dxf", drawing, &dxf::Options::default()).unwrap();
    let xml = br#"<core:CityModel xmlns:core="http://www.opengis.net/citygml/2.0"
        xmlns:bldg="http://www.opengis.net/citygml/building/2.0" xmlns:gml="http://www.opengis.net/gml">
        <core:cityObjectMember><bldg:Building gml:id="line">
        <bldg:lod1MultiCurve><gml:MultiCurve srsName="EPSG:4326"><gml:curveMember><gml:LineString>
        <gml:posList srsDimension="3">1 2 1e400 3 4 -7</gml:posList>
        </gml:LineString></gml:curveMember></gml:MultiCurve></bldg:lod1MultiCurve>
        </bldg:Building></core:cityObjectMember></core:CityModel>"#;
    let city = citygml::read("model.gml", xml, None).unwrap();
    let json = br#"{"type":"CityJSON","version":"2.0",
        "transform":{"scale":[1,1,1],"translate":[0,0,0]},
        "CityObjects":{"road":{"type":"Road","geometry":[{"type":"MultiLineString","lod":"1","boundaries":[[0,1]]}]}},
        "vertices":[[1,2,1e400],[3,4,-7]]}"#;
    let json = cityjson::read("model.city.json", json, None).unwrap();
    for (ds, report) in drawing.iter().chain(&city).chain(&json) {
        let z = heights(ds).unwrap();
        assert!(z[0].is_nan());
        assert_eq!(&z[1..], &[-7.0]);
        assert!(report.messages.iter().any(|note| note.loss == Some(LossCode::DroppedZm) && note.contains("1 feature had infinite")));
    }
}

#[test]
fn dxf_missing_vertex_heights_stay_empty_beside_supplied_heights() {
    let drawing = "0 SECTION 2 ENTITIES
        0 LINE 10 1 20 2 30 -7 11 3 21 4
        0 POLYLINE 70 8
        0 VERTEX 10 1 20 2 30 0
        0 VERTEX 10 3 20 4
        0 VERTEX 10 5 20 6 30 -8
        0 SEQEND
        0 3DFACE 10 1 20 2 30 -9 11 3 21 4 12 5 22 7 32 0
        0 POLYLINE 70 64
        0 VERTEX 70 192 10 1 20 2 30 12
        0 VERTEX 70 192 10 3 20 4
        0 VERTEX 70 192 10 5 20 7 30 0
        0 VERTEX 70 128 71 1 72 2 73 3
        0 SEQEND
        0 ENDSEC 0 EOF";
    let bytes = drawing.split_whitespace().collect::<Vec<_>>().join("\n") + "\n";
    let opts = dxf::Options { crs: Some(rustgis_data::raster::Crs::LonLat), ..dxf::Options::default() };
    let layers = dxf::read("partial.dxf", bytes.as_bytes(), &opts).unwrap();
    let lines = layers.iter().find(|(ds, _)| ds.geometry_type == rustgis_data::GeometryType::Polyline).unwrap();
    let z = heights(&lines.0).unwrap();
    assert_eq!(z[0], -7.0);
    assert!(z[1].is_nan());
    let polyline = lines.0.features.zm(1).unwrap();
    let z = polyline.z().unwrap();
    assert_eq!(z[0], 0.0);
    assert!(z[1].is_nan());
    assert_eq!(z[2], -8.0);
    let faces = layers.iter().find(|(ds, _)| ds.geometry_type == rustgis_data::GeometryType::Polygon).unwrap();
    let z = heights(&faces.0).unwrap();
    assert_eq!(z.len(), 4);
    assert_eq!(z[0], -9.0);
    assert!(z[1].is_nan());
    assert_eq!(z[2..], [0.0, -9.0]);
    let polyface = faces.0.features.zm(1).unwrap();
    let z = polyface.z().unwrap();
    assert_eq!(z.len(), 4);
    assert_eq!(z[0], 12.0);
    assert!(z[1].is_nan());
    assert_eq!(z[2..], [0.0, 12.0]);
    for (layer, report) in &layers {
        assert!(!layer.zm_dropped);
        assert!(report.messages.iter().all(|note| note.loss.is_none()), "{:?}", report.messages.texts().collect::<Vec<_>>());
    }
}
