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
