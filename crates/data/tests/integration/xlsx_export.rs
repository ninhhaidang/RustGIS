//! An `.xlsx` export reads back with our spreadsheet reader: values keep their types, a formula
//! stays text, what a sheet can't hold is said, and a sheet past Excel's limits is refused (#6396).

use rustgis_data::capped::Limit;
use rustgis_data::io::{export_losses_notes, write_bytes, write_bytes_noted_within, write_path};
use rustgis_data::loss::LossCode;
use rustgis_data::raster::Crs;
use rustgis_data::{Coord, Dataset, Date, DateTime, Field, FieldType, Geometry, GeometryType, Value, sheets, zip};

fn read_back(ds: &Dataset) -> Dataset {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.xlsx");
    write_path(ds, &path).unwrap();
    sheets::read(&std::fs::read(&path).unwrap(), "out", None, &Default::default()).unwrap().0
}

fn table(fields: &[(&str, FieldType)], rows: Vec<Vec<Value>>) -> Dataset {
    let fields = fields.iter().map(|(name, ty)| Field::new(*name, *ty)).collect();
    let mut ds = Dataset::new("table", GeometryType::None, fields);
    for row in rows {
        ds.push_next(None, row);
    }
    ds
}

#[test]
fn xlsx_export_reads_back() {
    use FieldType as T;
    let day = |s| Value::Date(Date::parse(s).unwrap());
    let moment = |s| Value::DateTime(DateTime::parse(s).unwrap());
    let text = |s: &str| Value::Text(s.into());
    let fields =
        [("code", T::Text), ("note", T::Text), ("count", T::Integer), ("ratio", T::Double), ("day", T::Date), ("seen", T::DateTime)];
    let rows = vec![
        vec![text("0123"), text("Zürich <&> 東京"), Value::Int(42), Value::Float(0.1), day("2026-02-28"), moment("2026-02-28T13:45:06")],
        vec![text("=1+1"), text(" _x0041_ \r\n\u{1}"), Value::Int(-7), Value::Float(-1234567.891), day("1969-12-31"), Value::Null],
        vec![text("x"), Value::Null, Value::Null, Value::Null, Value::Null, moment("1969-12-31T23:59:59")],
    ];
    let ds = table(&fields, rows.clone());
    let back = read_back(&ds);
    assert_eq!(back.fields.iter().map(|f| (f.name.as_str(), f.ty)).collect::<Vec<_>>(), fields);
    assert_eq!(back.features.len(), rows.len());
    for (r, row) in rows.iter().enumerate() {
        for (c, want) in row.iter().enumerate() {
            let got = back.value(r, c).to_value();
            // A sheet cell that is empty reads as no value, and Text's as empty text.
            let empty = *want == Value::Null && got == Value::Text(String::new());
            assert!(empty || got == *want, "row {r}, column {c}: {got:?}, not {want:?}");
        }
    }
    assert!(export_losses_notes(&ds, "xlsx", None, "out.xlsx").unwrap().is_empty());
    // A yes/no value is a yes/no cell, which the spreadsheet reader reads as text.
    let back = read_back(&table(&[("open", T::Boolean)], vec![vec![Value::Bool(true)], vec![Value::Bool(false)]]));
    assert_eq!([back.value(0, 0).to_value(), back.value(1, 0).to_value()], [text("true"), text("false")]);
}

#[test]
fn xlsx_export_says_what_a_sheet_cannot_hold() {
    use FieldType as T;
    let fields = [("big", T::Integer), ("old", T::Date), ("odd", T::Double)];
    let mut ds = Dataset::new("points", GeometryType::Point, fields.iter().map(|(n, t)| Field::new(*n, *t)).collect());
    ds.push_next(
        Some(Geometry::Point(Coord::new(1.0, 2.0))),
        vec![Value::Int(9_007_199_254_740_993), Value::Date(Date::parse("1850-06-01").unwrap()), Value::Float(f64::NAN)],
    );
    let back = read_back(&ds);
    // Written as text: a number cell holds an f64, which reads back as ...992.
    assert_eq!(back.value(0, 0).to_value(), Value::Int(9_007_199_254_740_993));
    assert_eq!(back.value(0, 1).to_value().to_string(), "1850-06-01");
    let notes: Vec<_> = export_losses_notes(&ds, "xlsx", None, "out.xlsx").unwrap().into_iter().map(|n| (n.loss, n.text)).collect();
    assert_eq!(
        notes,
        [
            (
                Some(LossCode::DroppedGeometry),
                "out.xlsx: the geometry of 1 feature isn't written to an Excel file, only its attributes".to_string()
            ),
            (None, "out.xlsx: 1 whole number over 15 digits was written as text, as Excel would round it".to_string()),
            (None, "out.xlsx: 1 date Excel can't hold was written as text".to_string()),
        ]
    );
}

#[test]
fn xlsx_export_past_a_sheets_limits_leaves_no_file() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("out.xlsx");
    let fields: Vec<_> = (0..16_385).map(|i| (format!("f{i}"), FieldType::Integer)).collect();
    let wide = table(&fields.iter().map(|(n, t)| (n.as_str(), *t)).collect::<Vec<_>>(), vec![]);
    let error = write_path(&wide, &path).unwrap_err().to_string();
    assert!(error.contains("16,384 columns"), "{error}");
    let long = table(&[("text", FieldType::Text)], vec![vec![Value::Text("a".repeat(32_768))]]);
    let error = write_path(&long, &path).unwrap_err().to_string();
    assert!(error.contains("32,767 characters in a cell") && error.contains("'text'") && error.contains("row 1"), "{error}");
    let tall = table(&[], vec![Vec::new(); 1_048_576]);
    let error = write_path(&tall, &path).unwrap_err().to_string();
    assert!(error.contains("1,048,576 rows"), "{error}");
    assert!(!path.exists());
}

#[test]
fn xlsx_export_says_blank_records_and_tiny_numbers() {
    use FieldType as T;
    let tiny = f64::MIN_POSITIVE / 4.0;
    let ds = table(
        &[("text", T::Text), ("number", T::Double)],
        vec![
            vec![Value::Text("a".into()), Value::Float(tiny)],
            vec![Value::Null, Value::Null],
            vec![Value::Text("  ".into()), Value::Float(f64::INFINITY)],
            vec![Value::Text("b".into()), Value::Float(0.0)],
        ],
    );
    // A number Excel would read as 0 is text, which reads back as the number it was.
    let back = read_back(&ds);
    assert_eq!(back.features.len(), 2);
    assert_eq!(back.value(0, 1).to_value(), Value::Float(tiny));
    // In the file, the tiny number is a text cell and 0 stays a number cell.
    let parts = zip::read(&write_bytes(&ds, "xlsx").unwrap().0).unwrap();
    let (_, sheet) = parts.iter().find(|(name, _)| name == "xl/worksheets/sheet1.xml").unwrap();
    let sheet = std::str::from_utf8(sheet).unwrap();
    assert!(sheet.contains(r#"<c r="B2" s="0" t="inlineStr">"#), "{sheet}");
    assert!(sheet.contains(r#"<c r="B5" s="0"><v>0</v></c>"#), "{sheet}");
    let notes: Vec<_> = export_losses_notes(&ds, "xlsx", None, "out.xlsx").unwrap().into_iter().map(|n| (n.loss, n.text)).collect();
    assert_eq!(
        notes,
        [
            (
                Some(LossCode::DroppedFeature),
                "out.xlsx: 2 records with no values are empty rows, which adding the file back leaves out".to_string()
            ),
            (None, "out.xlsx: 1 number too small for Excel was written as text, as it would read it as 0".to_string()),
        ]
    );
}

#[test]
fn xlsx_export_fits_a_limit_its_sheet_fits() {
    // Sizes spread over a doubling, so a buffer that grows past the limit shows at one of them.
    for rows in [1_000, 1_250, 1_500, 1_750] {
        let ds = table(&[("text", FieldType::Text)], vec![vec![Value::Text("a".repeat(1_000))]; rows]);
        // Over the sheet's length (under 1,100 bytes a row) by a quarter, with room for the rest.
        let limit = Limit::new(rows * 1_100 * 5 / 4);
        let made = write_bytes_noted_within(&ds, "xlsx", Crs::LonLat, "out.xlsx", Default::default(), &limit);
        assert!(made.is_ok(), "{rows} rows: {:?}", made.err());
    }
    let ds = table(&[("text", FieldType::Text)], vec![vec![Value::Text("a".repeat(1_000))]; 100]);
    let refused = write_bytes_noted_within(&ds, "xlsx", Crs::LonLat, "out.xlsx", Default::default(), &Limit::new(50_000));
    let error = refused.unwrap_err().to_string();
    assert!(error.contains("passes the 50000 bytes"), "{error}");
}

#[test]
fn xlsx_export_words_its_counts_by_number() {
    let texts = |ds: &Dataset| export_losses_notes(ds, "xlsx", None, "out.xlsx").unwrap().into_iter().map(|n| n.text).collect::<Vec<_>>();
    let blank = table(&[("text", FieldType::Text)], vec![vec![Value::Null]]);
    assert_eq!(texts(&blank), ["out.xlsx: 1 record with no values is an empty row, which adding the file back leaves out"]);
    let mut points = Dataset::new("table", GeometryType::Point, vec![Field::new("text", FieldType::Text)]);
    for x in [1.0, 2.0] {
        points.push_next(Some(Geometry::Point(Coord::new(x, 0.0))), vec![Value::Text("a".into())]);
    }
    assert_eq!(texts(&points), ["out.xlsx: the geometry of 2 features isn't written to an Excel file, only their attributes"]);
}
