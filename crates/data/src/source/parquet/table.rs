//! A Parquet file with no geometry column, read as a standalone table (#3539): its top-level
//! columns with the types the GeoParquet reader gives attribute columns, and every row, within the
//! limits of a GeoParquet's row groups.

use super::{
    Budget, ColumnValues, FileReader, chunks_size, column_kind, err, field_type, max_decoded_bytes, read_values, rounded_decimals_note,
    want_chunks, whole_group,
};
use crate::source::remote::{self, Remote};
use crate::source::{Batch, FeatureSource, MAX_READ_BYTES, Request, SourceInfo, clamp_limit};
use crate::{DataError, Feature, Field, GeometryType, Result};
use rustgis_geom::Extent;
use std::collections::HashSet;
use std::sync::Arc;

/// What a read by web address says when its columns are more than one read takes
/// ([`remote::READ_BUDGET`]): the app downloads such a file whole instead.
pub const OVER_BUDGET: &str = "more than one read takes";

/// The format a [`ParquetTable`]'s [`SourceInfo`] gives, which tells it from a GeoParquet.
pub const TABLE_FORMAT: &str = "Parquet";

/// A Parquet file with no geometry column, whose rows have no place.
pub struct ParquetTable {
    /// The local file, observed again at each read.
    path: Option<std::path::PathBuf>,
    info: SourceInfo,
    reader: Arc<dyn FileReader>,
    /// Leaf column index of each field, in `info.fields` order.
    field_cols: Vec<usize>,
    /// Most bytes the rows read may hold, across all row groups: [`MAX_READ_BYTES`], lowered by tests.
    read_bytes: u64,
    /// A file by its web address: a read fetches the chunks of the columns kept, and no others.
    remote: Option<Arc<Remote>>,
}

impl ParquetTable {
    pub(super) fn new(reader: Arc<dyn FileReader>, name: &str, path: Option<&std::path::Path>) -> Self {
        let md = reader.metadata();
        let schema = md.file_metadata().schema_descr();
        let (mut fields, mut field_cols) = (Vec::new(), Vec::new());
        for i in 0..schema.num_columns() {
            let c = schema.column(i);
            if c.path().parts().len() != 1 || c.max_rep_level() != 0 {
                continue;
            }
            if let Some(ty) = field_type(&c) {
                fields.push(Field::new(c.name().to_string(), ty));
                field_cols.push(i);
            }
        }
        let read: HashSet<&str> = fields.iter().map(|f| f.name.as_str()).collect();
        let left_out: Vec<(String, String)> = schema
            .root_schema()
            .get_fields()
            .iter()
            .filter(|t| !read.contains(t.name()))
            .map(|t| (t.name().to_string(), column_kind(t).to_string()))
            .collect();
        let mut info = SourceInfo {
            name: name.to_string(),
            format: TABLE_FORMAT,
            geometry_type: GeometryType::None,
            fields,
            extent: Extent::EMPTY,
            count: u64::try_from(md.file_metadata().num_rows()).ok(),
            crs: String::new(),
            indexed: false,
            notes: Default::default(),
            zm_dropped: false,
        };
        info.note_columns(
            &left_out,
            ["of a type RustGIS has no field for was left out", "of types RustGIS has no field for were left out"],
        );
        if let Some(note) = rounded_decimals_note(md, &info.fields, &field_cols) {
            info.notes.push(note);
        }
        ParquetTable { path: path.map(std::path::Path::to_path_buf), info, reader, field_cols, read_bytes: MAX_READ_BYTES, remote: None }
    }

    /// A file by its web address, from its footer ([`super::read_table_now`]).
    pub(super) fn by_address(reader: Arc<dyn FileReader>, name: &str, file: Arc<Remote>) -> Self {
        ParquetTable { remote: Some(file), ..ParquetTable::new(reader, name, None) }
    }
}

impl FeatureSource for ParquetTable {
    fn info(&self) -> &SourceInfo {
        &self.info
    }

    /// Only the columns named are read: Parquet keeps each apart, so the others are never decoded.
    fn keep_fields(&mut self, names: &[String]) -> Result<bool> {
        let (mut fields, mut cols) = (Vec::new(), Vec::new());
        for name in names {
            let Some((field, &col)) = self.info.fields.iter().zip(&self.field_cols).find(|(f, _)| &f.name == name) else {
                let have: Vec<&str> = self.info.fields.iter().map(|f| f.name.as_str()).collect();
                let name_of = &self.info.name;
                // A column the file has, left out for its type (said as the table opened).
                let schema = self.reader.metadata().file_metadata().schema_descr();
                if let Some(t) = schema.root_schema().get_fields().iter().find(|t| t.name() == name) {
                    let kind = column_kind(t);
                    return Err(DataError::Format(format!("{name_of}: column '{name}' is of a type RustGIS has no field for ({kind})")));
                }
                return Err(DataError::Format(format!("{name_of}: no column '{name}' to read; its columns are {}", have.join(", "))));
            };
            if !cols.contains(&col) {
                fields.push(field.clone());
                cols.push(col);
            }
        }
        if fields.is_empty() {
            return Err(DataError::Format(format!("{}: \"fields\" names no column to read", self.info.name)));
        }
        // Only the columns kept may be rounded.
        let said = rounded_decimals_note(self.reader.metadata(), &self.info.fields, &self.field_cols);
        self.info.notes.retain(|n| Some(n) != said.as_ref());
        (self.info.fields, self.field_cols) = (fields, cols);
        if let Some(note) = rounded_decimals_note(self.reader.metadata(), &self.info.fields, &self.field_cols) {
            self.info.notes.push(note);
        }
        Ok(true)
    }

    /// The first rows up to the request's limit, in the file's order; a read by place meets none.
    /// A table whose rows would hold more than [`MAX_READ_BYTES`] is refused as it passes them.
    fn read(&self, req: &Request) -> Result<Batch> {
        if let Some(path) = &self.path {
            crate::provenance::path(path);
        }
        let mut batch = Batch { complete: true, ..Batch::default() };
        if req.extent.is_some() || req.own.is_some() {
            return Ok(batch);
        }
        let limit = clamp_limit(req.limit);
        let md = self.reader.metadata();
        // By its web address: the kept columns' chunks of the row groups read, fetched first.
        if let Some(file) = &self.remote {
            let (mut left, mut used) = (limit, Vec::new());
            for g in 0..md.num_row_groups() {
                if left == 0 {
                    break;
                }
                used.push(g);
                left = left.saturating_sub(usize::try_from(md.row_group(g).num_rows()).unwrap_or(usize::MAX));
            }
            let cost: u64 = used.iter().map(|&g| chunks_size(md, g, &self.field_cols)).sum();
            if cost > remote::READ_BUDGET {
                return Err(DataError::Format(format!(
                    "{}: the columns read are {} MB of the file, {OVER_BUDGET}: name fewer in \"fields\", or download the file",
                    self.info.name,
                    cost >> 20
                )));
            }
            if !want_chunks(file, md, &used, &self.field_cols)? {
                return Err(remote::need());
            }
        }
        let (mut base, mut held) = (0u64, 0u64);
        for g in 0..md.num_row_groups() {
            crate::progress::check()?;
            let rows = whole_group(g, md.row_group(g).num_rows(), super::MAX_GROUP_ROWS)?;
            batch.matched = batch.matched.saturating_add(rows as u64);
            let wanted = rows.min(limit.saturating_sub(batch.features.len()));
            if wanted > 0 {
                let take: Vec<bool> = (0..rows).map(|r| r < wanted).collect();
                let rg = self.reader.get_row_group(g).map_err(err)?;
                let budget = Budget::new(max_decoded_bytes(), g);
                let attrs: Vec<ColumnValues> =
                    self.field_cols.iter().map(|&c| read_values(rg.as_ref(), c, &take, &budget)).collect::<Result<_>>()?;
                if attrs.iter().any(|a| a.values.len() != wanted) {
                    return Err(DataError::Format(format!("Parquet: row group {g} has columns shorter than its rows")));
                }
                for k in 0..wanted {
                    let attrs = attrs
                        .iter()
                        .enumerate()
                        .map(|(field, col)| col.value(k, field, &mut batch.unread_dates, &mut batch.rounded_dates))
                        .collect();
                    let feature = Feature { id: base.saturating_add(k as u64 + 1), geometry: None, attrs };
                    held = held.saturating_add(crate::source::memory::feature_bytes(&feature) as u64);
                    if held > self.read_bytes {
                        return Err(DataError::Format(format!(
                            "{}: the table holds more than the {} MiB read at once: add a file with fewer rows or columns",
                            self.info.name,
                            self.read_bytes >> 20
                        )));
                    }
                    batch.features.push(feature);
                }
            }
            base = base.saturating_add(rows as u64);
        }
        batch.complete = batch.features.len() as u64 == batch.matched;
        Ok(batch)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Dataset, FieldType, Value};
    use parquet::file::reader::SerializedFileReader;

    /// A table whose rows hold more than the budget is refused, saying what to do; one within it is
    /// read whole.
    #[test]
    fn a_table_past_the_read_budget_is_refused() {
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("note", FieldType::Text)]);
        for i in 0..100u64 {
            ds.features.push(Feature { id: i + 1, geometry: None, attrs: vec![Value::Text("x".repeat(1000))] });
        }
        let bytes = bytes::Bytes::from(super::super::write(&ds).unwrap());
        let open = |read_bytes| {
            let reader = SerializedFileReader::new(bytes.clone()).unwrap();
            ParquetTable { read_bytes, ..ParquetTable::new(Arc::new(reader), "t", None) }
        };
        let held: u64 = ds.features.iter().map(|f| crate::source::memory::feature_bytes(f) as u64).sum();
        let read = open(held).read(&Request::all()).unwrap();
        assert_eq!((read.features.len(), read.complete), (100, true));
        let error = open(held - 1).read(&Request::all()).unwrap_err().to_string();
        assert!(error.contains("t: the table holds more than") && error.contains("fewer rows or columns"), "{error}");
    }

    /// A read whose run was cancelled stops instead of reading the rows.
    #[test]
    fn a_cancelled_read_stops() {
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        ds.features.push(Feature { id: 1, geometry: None, attrs: vec![Value::Int(7)] });
        let reader = SerializedFileReader::new(bytes::Bytes::from(super::super::write(&ds).unwrap())).unwrap();
        let table = ParquetTable::new(Arc::new(reader), "t", None);
        let probe = Arc::new(crate::progress::tests::Counted::default());
        probe.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let _g = crate::progress::install(Some(probe));
        assert!(matches!(table.read(&Request::all()), Err(DataError::Cancelled)));
    }

    /// A table of three columns, a (integer), b (text) and c (float), and two rows.
    fn abc() -> ParquetTable {
        let fields = vec![Field::new("a", FieldType::Integer), Field::new("b", FieldType::Text), Field::new("c", FieldType::Double)];
        let mut ds = Dataset::new("t", GeometryType::None, fields);
        for i in 1..=2u64 {
            let attrs = vec![Value::Int(i as i64), Value::Text(format!("r{i}")), Value::Float(i as f64 / 2.0)];
            ds.features.push(Feature { id: i, geometry: None, attrs });
        }
        let reader = SerializedFileReader::new(bytes::Bytes::from(super::super::write(&ds).unwrap())).unwrap();
        ParquetTable::new(Arc::new(reader), "t", None)
    }

    /// `"fields"` keeps the columns named, in that order and once each, and reads only those; a name
    /// the table doesn't have, or none, is refused.
    #[test]
    fn chosen_fields_are_the_only_ones_read() {
        let mut t = abc();
        assert!(t.keep_fields(&["c".into(), "a".into(), "c".into()]).unwrap());
        let names: Vec<&str> = t.info().fields.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["c", "a"]);
        let rows: Vec<Vec<Value>> = t.read(&Request::all()).unwrap().features.into_iter().map(|f| f.attrs).collect();
        assert_eq!(rows, [vec![Value::Float(0.5), Value::Int(1)], vec![Value::Float(1.0), Value::Int(2)]]);
        let error = abc().keep_fields(&["a".into(), "z".into()]).unwrap_err().to_string();
        assert_eq!(error, "t: no column 'z' to read; its columns are a, b, c");
        let error = abc().keep_fields(&[]).unwrap_err().to_string();
        assert_eq!(error, "t: \"fields\" names no column to read");
    }

    /// A column of a type the table can't hold is left out with a note naming it; a table whose
    /// columns are all read has none.
    #[test]
    fn columns_left_out_are_noted_and_a_clean_table_has_no_note() {
        use parquet::data_type::{ByteArrayType, Int64Type};
        let schema = parquet::schema::parser::parse_message_type("message m { REQUIRED INT64 n; REQUIRED BINARY blob; }").unwrap();
        let mut w = parquet::file::writer::SerializedFileWriter::new(Vec::new(), Arc::new(schema), Arc::default()).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int64Type>().write_batch(&[1], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<ByteArrayType>().write_batch(&[vec![0u8, 1].into()], None, None).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
        let reader = SerializedFileReader::new(bytes::Bytes::from(w.into_inner().unwrap())).unwrap();
        let t = ParquetTable::new(Arc::new(reader), "t", None);
        let notes: Vec<&str> = t.info().notes.iter().map(|n| n.text.as_str()).collect();
        assert_eq!(notes, ["1 column of a type RustGIS has no field for was left out: blob (binary)"]);
        assert_eq!(t.info().fields, [Field::new("n", FieldType::Integer)]);
        // Asked for by name, it is said to be left out for its type, not missing.
        let error = ParquetTable::new(t.reader.clone(), "t", None).keep_fields(&["blob".into()]).unwrap_err().to_string();
        assert_eq!(error, "t: column 'blob' is of a type RustGIS has no field for (binary)");
        assert!(abc().info().notes.is_empty(), "{:?}", abc().info().notes);
    }

    /// By its web address, a file whose GeoParquet metadata names a geometry column it hasn't is
    /// no table: its error is given, as when it is opened as a layer.
    #[test]
    fn a_broken_declaration_by_address_says_its_error() {
        use parquet::data_type::Int64Type;
        use parquet::file::metadata::KeyValue;
        let schema = parquet::schema::parser::parse_message_type("message m { REQUIRED INT64 n; }").unwrap();
        let mut w = parquet::file::writer::SerializedFileWriter::new(Vec::new(), Arc::new(schema), Arc::default()).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int64Type>().write_batch(&[1], None, None).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
        let geo = r#"{"version": "1.1.0", "primary_column": "geom", "columns": {"geom": {"encoding": "WKB"}}}"#;
        w.append_key_value_metadata(KeyValue::new("geo".to_string(), geo.to_string()));
        let url = "https://test.example/broken-declaration.parquet";
        remote::testing::serve(url, w.into_inner().unwrap());
        let file = remote::file(url);
        let f = file.clone();
        let read = remote::drive_blocking(file, Arc::new(move || super::super::read_table_now(&f, "t", None).map(|r| r.is_some())));
        let error = read.unwrap_err().to_string();
        assert!(error.contains("no column 'geom'"), "{error}");
    }

    /// A decimal column stored as 64-bit integers is said to be read rounded when its values pass
    /// 2^53 before the scale, or may (no statistics, more than 15 digits); one within, or left out
    /// by "fields", says nothing (#3539).
    #[test]
    fn decimals_a_number_field_may_round_are_said() {
        use parquet::data_type::{Int32Type, Int64Type};
        use parquet::file::properties::{EnabledStatistics, WriterProperties};
        use parquet::schema::types::ColumnPath;
        let schema = parquet::schema::parser::parse_message_type(
            "message m { REQUIRED INT64 big (DECIMAL(18,2)); REQUIRED INT64 small (DECIMAL(18,2)); \
             REQUIRED INT64 bare (DECIMAL(18,2)); REQUIRED INT64 short (DECIMAL(12,2)); REQUIRED INT32 d (DECIMAL(9,2)); }",
        )
        .unwrap();
        let off = |p: WriterProperties, c: &str| -> WriterProperties {
            p.into_builder().set_column_statistics_enabled(ColumnPath::from(c), EnabledStatistics::None).build()
        };
        let props = off(off(WriterProperties::builder().build(), "bare"), "short");
        let mut w = parquet::file::writer::SerializedFileWriter::new(Vec::new(), Arc::new(schema), Arc::new(props)).unwrap();
        let mut rg = w.next_row_group().unwrap();
        for values in [[(1i64 << 53) + 1, 5], [12_345, -50], [1, 2], [1, 2]] {
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<Int64Type>().write_batch(&values, None, None).unwrap();
            col.close().unwrap();
        }
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<Int32Type>().write_batch(&[1, 2], None, None).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
        let reader: Arc<dyn FileReader> = Arc::new(SerializedFileReader::new(bytes::Bytes::from(w.into_inner().unwrap())).unwrap());
        let said = |t: &ParquetTable| -> Vec<String> { t.info().notes.iter().map(|n| n.text.clone()).collect() };
        let rule = "a number field holds whole numbers exactly only up to 2^53 (9007199254740992), before the decimal point is placed";
        let t = ParquetTable::new(reader.clone(), "t", None);
        assert_eq!(said(&t), [format!("2 decimal columns may be read rounded ('big', 'bare'): {rule}")]);
        let mut t = ParquetTable::new(reader.clone(), "t", None);
        t.keep_fields(&["small".into(), "short".into(), "d".into()]).unwrap();
        assert_eq!(said(&t), Vec::<String>::new());
        let mut t = ParquetTable::new(reader, "t", None);
        t.keep_fields(&["big".into(), "small".into()]).unwrap();
        assert_eq!(said(&t), [format!("1 decimal column may be read rounded ('big'): {rule}")]);
    }
}
