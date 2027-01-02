use rustgis_data::interop::{parse_wkt_zm, to_wkt_csv};
use rustgis_data::{Coord, Dataset, Geometry};

#[test]
fn wkt_round_trips_and_splits_mixed_workbook_vertices() {
    let mut ds = Dataset::new("survey", rustgis_data::GeometryType::Polyline, Vec::new());
    let g = Geometry::Line(vec![vec![Coord::new(1.0, 2.0), Coord::new(1.0, 2.0), Coord::new(3.0, 4.0)]]);
    let zm = rustgis_data::Zm::new(Some(vec![-4.0, 0.0, f64::NAN]), Some(vec![12.0, 10.0, 8.0])).unwrap();
    ds.push_next_shape(Some(rustgis_data::Shape::with_zm(g, zm).unwrap()), Vec::new());
    let csv = to_wkt_csv(&ds).unwrap();
    assert_eq!(csv, "wkt\n\"LINESTRING ZM (1 2 -4 12, 1 2 0 10, 3 4 NaN 8)\"\n");
    let (back, report) = rustgis_data::io::read_csv(&csv, "survey").unwrap();
    assert_eq!(back.features.zm(0), ds.features.zm(0));
    assert_eq!(back.features.geometry(0), ds.features.geometry(0));
    assert!(report.messages.is_empty());
    for (text, z, m) in [
        ("POINT M (1 2 4)", None, Some(4.0)),
        ("POINT (1 2 -5)", Some(-5.0), None),
        ("POINT (1 2 0 8)", Some(0.0), Some(8.0)),
        ("SRID=4326;POINTZM (1 2 -2 3)", Some(-2.0), Some(3.0)),
    ] {
        let (shape, _, losses) = parse_wkt_zm(text).unwrap();
        let shape = shape.unwrap();
        let zm = shape.zm().unwrap();
        assert_eq!(zm.z().and_then(|v| v.first()).copied(), z, "{text}");
        assert_eq!(zm.m().and_then(|v| v.first()).copied(), m, "{text}");
        assert!(!losses.ordinates && losses.collection_members == 0, "{text}");
    }
    let csv = "wkt\n\"LINESTRING Z (1 2 10,3 4 1e999)\"\n\"LINESTRING Z (1 2 15,3 4 NaN)\"\n";
    let (ds, report) = rustgis_data::io::read_csv(csv, "infinite").unwrap();
    assert!(ds.zm_dropped);
    let zm = ds.features.zm(0).unwrap();
    let z = zm.z().unwrap();
    assert_eq!(z[0], 10.0);
    assert!(z[1].is_nan());
    let losses: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedZm)).collect();
    assert_eq!(losses.len(), 1);
    assert_eq!(losses[0].as_str(), "1 feature had infinite Z or M values (heights or measures), which are read as missing");
    assert_eq!(losses[0].tally.as_ref().and_then(|tally| tally.count), Some(1));

    let rows: &[&[&str]] = &[
        &["id", "wkt"],
        &["7", "GEOMETRYCOLLECTION(POINT M(1 2 3),GEOMETRYCOLLECTION(POINT Z(1 2 -5),POINT EMPTY),LINESTRING ZM(3 4 0 8,5 6 7 6))"],
    ];
    let book = rustgis_data::sheets::xlsx(&[("Places", rows)]);
    let (ds, report) = rustgis_data::sheets::read(&book, "mixed", None, &Default::default()).unwrap();
    assert_eq!(report.split.len(), 1);
    let extra = &report.split[0];
    let (points, lines) = if ds.geometry_type == rustgis_data::GeometryType::Point { (&ds, extra) } else { (extra, &ds) };
    let point = points.features.zm(0).unwrap();
    assert!(point.z().unwrap()[0].is_nan());
    assert_eq!(point.z().unwrap()[1], -5.0);
    assert_eq!(point.m().unwrap()[0], 3.0);
    assert!(point.m().unwrap()[1].is_nan());
    assert_eq!(lines.features.zm(0).as_deref().and_then(rustgis_data::Zm::z), Some([0.0, 7.0].as_slice()));
    assert_eq!(lines.features.zm(0).as_deref().and_then(rustgis_data::Zm::m), Some([8.0, 6.0].as_slice()));
    assert!(!ds.zm_dropped && !extra.zm_dropped);
    assert!(report.messages.iter().all(|note| note.loss.is_none()));
}

#[test]
fn mixed_wkt_collection_marks_zm_dropped_only_on_the_affected_layer() {
    let csv = "id,wkt\n1,\"GEOMETRYCOLLECTION(POINT Z(1 2 3),LINESTRING Z(0 0 10,1 1 1e999))\"\n";
    let (ds, report) = rustgis_data::io::read_csv(csv, "mixed_inf").unwrap();
    assert_eq!(report.split.len(), 1);
    let extra = &report.split[0];
    let (points, lines) = if ds.geometry_type == rustgis_data::GeometryType::Point { (&ds, extra) } else { (extra, &ds) };
    assert!(!points.zm_dropped);
    assert!(lines.zm_dropped);
    assert_eq!(points.features.zm(0).as_deref().and_then(rustgis_data::Zm::z), Some([3.0].as_slice()));
    let line_z = lines.features.zm(0).unwrap();
    let line_z = line_z.z().unwrap();
    assert_eq!(line_z[0], 10.0);
    assert!(line_z[1].is_nan());
    let losses: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedZm)).collect();
    assert_eq!(losses.len(), 1);
    assert_eq!(losses[0].tally.as_ref().and_then(|tally| tally.count), Some(1));
}

/// A first cell that doesn't read as WKT is counted like one in a later row, and doesn't turn the
/// file into a table without shapes.
#[test]
fn an_unreadable_first_wkt_value_does_not_hide_the_column() {
    use rustgis_data::loss::LossCode;
    for first in [
        "POINT Z (1 2 3 4)",
        "<Null>",
        "CIRCULARSTRING (0 0, 1 1)",
        "SRID=4326;CURVEPOLYGON ZM ((0 0 1 2, 1 1 1 2, 0))",
        "pointz(1 2",
        "MULTIPOINT (EMPTY, (1 2))",
        "COMPOUNDCURVE (CIRCULARSTRING (0 0, 1 1))",
    ] {
        let csv = format!("wkt,id\n\"{first}\",1\n\"POINT Z (5 6 -7)\",2\n");
        assert_eq!(rustgis_data::io::csv_columns(&csv, None, None).unwrap().wkt.as_deref(), Some("wkt"), "{first}");
        let (ds, report) = rustgis_data::io::read_csv(&csv, "mixed").unwrap();
        assert!(ds.features.geometry(0).is_none(), "{first}");
        assert_eq!(ds.features.geometry(1).as_deref(), Some(&Geometry::Point(Coord::new(5.0, 6.0))), "{first}");
        assert_eq!(ds.features.zm(1).as_deref().and_then(rustgis_data::Zm::z), Some([-7.0].as_slice()), "{first}");
        let lost: Vec<_> = report.messages.iter().filter(|n| n.loss == Some(LossCode::DroppedGeometry)).map(|n| n.as_str()).collect();
        assert_eq!(lost, ["1 rows had geometry that isn't readable WKT"], "{first}");
    }
    // A column whose values all read loses nothing and says nothing.
    let (ds, report) = rustgis_data::io::read_csv("wkt,id\nPOINT (1 2),1\nPOINT (3 4),2\n", "clean").unwrap();
    assert!(ds.features.geometry(0).is_some() && ds.features.geometry(1).is_some());
    assert!(report.messages.iter().all(|n| n.loss.is_none()));
    // Other text first, or no value that reads, leaves the column an attribute with its text.
    for (first, second) in [
        ("CIRCULARSTRING (0 0, 1 1)", "<Null>"),
        ("Main Street", "POINT (1 2)"),
        ("Point Pleasant (north)", "POINT (1 2)"),
        ("point", "POINT (1 2)"),
        ("Point (north)", "POINT (1 2)"),
        ("Tin (old mine)", "POINT (1 2)"),
    ] {
        let csv = format!("geometry,id\n\"{first}\",1\n\"{second}\",2\n");
        assert_eq!(rustgis_data::io::csv_columns(&csv, None, None).unwrap().wkt, None, "{first}");
        let (ds, _) = rustgis_data::io::read_csv(&csv, "table").unwrap();
        assert_eq!(ds.geometry_type, rustgis_data::GeometryType::None, "{first}");
        let kept = ds.features.row(0).and_then(|r| r.values().next().map(|v| v.to_string()));
        assert_eq!(kept.as_deref(), Some(first));
    }
}

#[test]
fn csv_wkt_curves() {
    use rustgis_data::loss::LossCode;
    let csv = "name,wkt\nb,\"CIRCULARSTRING(1 0,2 1,3 0)\"\n";
    let (ds, report) = rustgis_data::io::read_csv(csv, "curves").unwrap();
    assert_eq!(ds.geometry_type, rustgis_data::GeometryType::Polyline);
    let geometry = ds.features.geometry(0).unwrap();
    let Geometry::Line(parts) = &*geometry else { panic!() };
    assert_eq!(parts[0].len(), 65);
    assert_eq!(parts[0][32], Coord::new(2.0, 1.0));
    assert_eq!(report.messages.len(), 1);
    assert_eq!(report.messages[0].loss, Some(LossCode::ApproximatedCurve));
    assert_eq!(report.messages[0].tally.as_ref().and_then(|t| t.count), Some(1));

    let csv = "wkt,id\n\"CIRCULARSTRING(0 0,1 0,2 0)\",1\nCIRCULARSTRING EMPTY,2\n";
    let (ds, report) = rustgis_data::io::read_csv(csv, "straight").unwrap();
    assert!(ds.features.geometry(0).is_some());
    assert!(ds.features.geometry(1).is_none());
    assert!(report.messages.is_empty());
}

#[test]
fn csv_wkt_curves_in_multipart_shapes() {
    use rustgis_data::loss::LossCode;
    let csv = concat!(
        "wkt,id\n",
        "\"LINESTRING(0 0,1 1)\",1\n",
        "\"MULTICURVE ZM(COMPOUNDCURVE((0 0 0 0,1 0 0 1),CIRCULARSTRING(1 0 0 1,2 1 2 5,3 0 4 9)),(4 0 0 0,5 0 1 1))\",2\n",
        "\"CIRCULARSTRINGM(1 0 0,2 1 1,3 0 2)\",3\n",
        "MULTICURVE EMPTY,4\n",
    );
    let (ds, report) = rustgis_data::io::read_csv(csv, "lines").unwrap();
    let zm = ds.features.zm(1).unwrap();
    assert_eq!(zm.z().unwrap().len(), 68);
    assert_eq!(zm.z().unwrap()[17], 1.0);
    assert_eq!(zm.m().unwrap()[17], 3.0);
    assert_eq!(ds.features.zm(2).unwrap().m().unwrap()[16], 0.5);
    assert!(ds.features.geometry(3).is_none());
    assert_eq!(report.messages.len(), 1);
    assert_eq!(report.messages[0].tally.as_ref().and_then(|t| t.count), Some(2));

    let csv = "wkt,id\n\"MULTISURFACE Z(CURVEPOLYGON(CIRCULARSTRING(0 0 0,2 0 2,0 0 0)),((3 0 0,4 0 0,4 1 0,3 0 0)))\",1\n";
    let (ds, report) = rustgis_data::io::read_csv(csv, "areas").unwrap();
    assert_eq!(ds.geometry_type, rustgis_data::GeometryType::Polygon);
    assert_eq!(ds.features.zm(0).unwrap().z().unwrap().len(), 133);
    assert_eq!(report.messages[0].loss, Some(LossCode::ApproximatedCurve));
}

#[test]
fn csv_wkt_curves_unreadable_column_keeps_text_with_notice() {
    let csv = "wkt,id\n\"CIRCULARSTRING(1 0,2 1)\",1\n\"COMPOUNDCURVE((0 0,1 1),(2 2,3 3))\",2\n";
    let (ds, report) = rustgis_data::io::read_csv(csv, "bad").unwrap();
    assert_eq!(ds.fields.len(), 2);
    assert_eq!(report.messages.len(), 1);
    assert_eq!(report.messages[0].loss, Some(rustgis_data::loss::LossCode::DroppedGeometry));
    assert!(report.messages[0].as_str().contains("2 rows"));

    // A column of other text is no lost geometry, whatever its name, and later rows aren't read.
    for csv in [
        "wkt,id\nunreadable,1\n<Null>,2\n",
        "wkt,id\nMain Street,1\nPOINT (1 2),2\n",
        "wkt,id\nMain Street,1\nPOINT (1,2\n",
        "wkt,id\n\"GEOGCS[\"\"WGS 84\"\",DATUM[\"\"WGS_1984\"\"]]\",4326\n",
    ] {
        let (ds, report) = rustgis_data::io::read_csv(csv, "table").unwrap();
        assert_eq!(ds.fields.len(), 2, "{csv}");
        let lost = |n: &rustgis_data::loss::Note| n.loss == Some(rustgis_data::loss::LossCode::DroppedGeometry);
        assert!(!report.messages.iter().any(lost), "{csv}: {:?}", report.messages);
    }
}

#[test]
fn unreadable_wkt_counts_each_row_once_across_columns() {
    let csv = "wkt,ewkt,id\nPOINT(1,,1\nPOINT(2,POINT(3,2\n,POINT(4,3\n,,4\n";
    let (ds, report) = rustgis_data::io::read_csv(csv, "overlap").unwrap();
    assert_eq!(ds.fields.len(), 3);
    assert_eq!(report.messages.len(), 1);
    assert_eq!(report.messages[0].loss, Some(rustgis_data::loss::LossCode::DroppedGeometry));
    assert!(report.messages[0].as_str().starts_with("3 rows"), "{:?}", report.messages);
}

#[test]
fn csv_wkt_curves_that_are_malformed_or_hostile() {
    use rustgis_data::loss::LossCode;
    let nested = format!("{}CIRCULARSTRING(0 0,1 1,2 0){}", "GEOMETRYCOLLECTION(".repeat(5000), ")".repeat(5000));
    let compound = format!("{}(0 0,1 1){}", "COMPOUNDCURVE(".repeat(5000), ")".repeat(5000));
    // 5 million coordinates is the most a geometry may hold, and each of these circles has 128.
    let huge = format!("CIRCULARSTRING(0 0{})", ",1 0,0 0".repeat(40_000));
    for bad in [
        "CIRCULARSTRING(0 0)",
        "CIRCULARSTRING(0 0,1 1)",
        "CIRCULARSTRING(0 0,1 1,2 0,3 1)",
        "CIRCULARSTRING(0 0,NaN 1,2 0)",
        "CIRCULARSTRING(0 0,1e200 1e200,2 0)",
        "CIRCULARSTRING(0 0,1 1,2 0",
        "COMPOUNDCURVE((0 0,1 1),(5 5,6 6))",
        "CURVEPOLYGON(POLYGON((0 0,1 1,1 0,0 0)))",
        "MULTISURFACE(CIRCULARSTRING(0 0,1 1,2 0))",
        "MULTICURVE(MULTICURVE((0 0,1 1)))",
        &nested,
        &compound,
        &huge,
    ] {
        let shown = &bad[..bad.len().min(60)];
        let csv = format!("wkt,id\n\"LINESTRING(0 0,1 1)\",1\n\"{bad}\",2\n");
        let (ds, report) = rustgis_data::io::read_csv(&csv, "bad").unwrap();
        assert!(ds.features.geometry(0).is_some() && ds.features.geometry(1).is_none(), "{shown}");
        let lost: Vec<_> = report.messages.iter().filter_map(|n| n.loss).collect();
        assert_eq!(lost, [LossCode::DroppedGeometry], "{shown}");
    }
}

#[test]
fn csv_wkt_curves_in_any_case_with_an_srid() {
    let csv = "wkt,id\n\"srid=2263;curvepolygon z(circularstring z(1000000 200000 1,1000100 200000 3,1000000 200000 1))\",1\n";
    let (ds, report) = rustgis_data::io::read_csv(csv, "areas").unwrap();
    assert_eq!(ds.geometry_type, rustgis_data::GeometryType::Polygon);
    assert_eq!(ds.crs.map(|c| c.epsg()), Some(2263));
    assert_eq!(ds.features.zm(0).unwrap().z().unwrap().len(), 129);
    assert_eq!(report.messages.iter().filter(|n| n.loss.is_some()).count(), 1, "{:?}", report.messages);
}
