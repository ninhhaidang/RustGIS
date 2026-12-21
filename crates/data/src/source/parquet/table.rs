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

/// The least a read may hold of a table's rows, however much RustGIS holds already.
const READ_FLOOR: usize = 256 << 20;

/// Most bytes a table's read may hold now: what [`crate::memory::planned`] leaves of
/// [`MAX_READ_BYTES`] (#2431), from [`READ_FLOOR`] up, and never more than `most`. Where the
/// computer's memory isn't known (the browser), [`MAX_READ_BYTES`] as before.
fn planned_read_bytes(most: u64) -> u64 {
    let ceiling = usize::try_from(MAX_READ_BYTES).unwrap_or(usize::MAX);
    let planned = crate::memory::physical().map(|_| crate::memory::planned(READ_FLOOR, ceiling, 1));
    read_budget(planned.map(|n| u64::try_from(n).unwrap_or(u64::MAX)), most)
}

/// A read's budget from what is `planned` for it (`None`: the memory isn't known), within `most`.
fn read_budget(planned: Option<u64>, most: u64) -> u64 {
    planned.unwrap_or(MAX_READ_BYTES).min(most)
}

/// The least memory a row of `columns` values holds, as [`crate::source::memory::feature_bytes`]
/// counts it: their slots, before any text in them.
fn least_row_bytes(columns: usize) -> u64 {
    let row = Feature { id: 0, geometry: None, attrs: vec![crate::Value::Null; columns] };
    crate::source::memory::feature_bytes(&row) as u64
}

/// A Parquet file with no geometry column, whose rows have no place.
pub struct ParquetTable {
    /// The local file, observed again at each read.
    path: Option<std::path::PathBuf>,
    info: SourceInfo,
    reader: Arc<dyn FileReader>,
    /// Leaf column index of each field, in `info.fields` order.
    field_cols: Vec<usize>,
    /// Most bytes the rows read may hold, across all row groups: [`MAX_READ_BYTES`], lowered by tests.
    /// A read holds less once RustGIS holds much of the memory ([`planned_read_bytes`]).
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
    /// A table whose rows would hold more than [`planned_read_bytes`] is refused: before a row group's
    /// columns are decoded when its rows' slots alone pass it, else as its rows pass it. Cancel
    /// is looked at between row groups, between columns, and every [`super::BATCH`] values or rows.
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
        let most = planned_read_bytes(self.read_bytes);
        let too_much = || {
            DataError::Format(format!(
                "{}: the table holds more than the {} MiB read at once: add a file with fewer rows or columns",
                self.info.name,
                most >> 20
            ))
        };
        let (mut base, mut held) = (0u64, 0u64);
        for g in 0..md.num_row_groups() {
            crate::progress::check()?;
            let rows = whole_group(g, md.row_group(g).num_rows(), super::MAX_GROUP_ROWS)?;
            batch.matched = batch.matched.saturating_add(rows as u64);
            let wanted = rows.min(limit.saturating_sub(batch.features.len()));
            // The rows' slots are known before their values are decoded: a group they pass is refused then.
            if wanted > 0 && held.saturating_add(least_row_bytes(self.field_cols.len()).saturating_mul(wanted as u64)) > most {
                return Err(too_much());
            }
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
                    if k % super::BATCH == 0 {
                        crate::progress::check()?;
                    }
                    let attrs = attrs
                        .iter()
                        .enumerate()
                        .map(|(field, col)| col.value(k, field, &mut batch.unread_dates, &mut batch.rounded_dates))
                        .collect();
                    let feature = Feature { id: base.saturating_add(k as u64 + 1), geometry: None, attrs };
                    held = held.saturating_add(crate::source::memory::feature_bytes(&feature) as u64);
                    if held > most {
                        return Err(too_much());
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
            ds.features.push_row(Feature { id: i + 1, geometry: None, attrs: vec![Value::Text("x".repeat(1000))] });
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
        ds.features.push_row(Feature { id: 1, geometry: None, attrs: vec![Value::Int(7)] });
        let reader = SerializedFileReader::new(bytes::Bytes::from(super::super::write(&ds).unwrap())).unwrap();
        let table = ParquetTable::new(Arc::new(reader), "t", None);
        let probe = Arc::new(crate::progress::tests::Counted::default());
        probe.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        let _g = crate::progress::install(Some(probe));
        assert!(matches!(table.read(&Request::all()), Err(DataError::Cancelled)));
    }

    /// Where the memory isn't known (the browser), a read keeps the whole budget it had before
    /// rather than the floor; where it is, it takes what is planned.
    #[test]
    fn a_read_where_memory_isnt_known_keeps_the_whole_budget() {
        assert_eq!(read_budget(None, u64::MAX), MAX_READ_BYTES);
        assert_eq!(read_budget(Some(READ_FLOOR as u64), u64::MAX), READ_FLOOR as u64);
        assert_eq!(read_budget(None, 10), 10, "a test's lower budget still holds");
    }

    /// A table of `rows` integers, in one row group.
    fn integers(rows: u64) -> ParquetTable {
        let mut ds = Dataset::new("t", GeometryType::None, vec![Field::new("n", FieldType::Integer)]);
        for i in 0..rows {
            ds.features.push_row(Feature { id: i + 1, geometry: None, attrs: vec![Value::Int(i as i64)] });
        }
        let reader = SerializedFileReader::new(bytes::Bytes::from(super::super::write(&ds).unwrap())).unwrap();
        assert_eq!(reader.metadata().num_row_groups(), 1);
        ParquetTable::new(Arc::new(reader), "t", None)
    }

    /// Cancel stops a read inside a row group, not only between them.
    #[test]
    fn a_read_cancelled_inside_a_row_group_stops() {
        let table = integers(3 * super::super::BATCH as u64);
        // The first check (the row group's) passes; the next, inside it, finds the read cancelled.
        let probe = Arc::new(crate::progress::tests::Counted { after_checks: Some(1), ..Default::default() });
        let _g = crate::progress::install(Some(probe.clone()));
        assert!(matches!(table.read(&Request::all()), Err(DataError::Cancelled)));
        assert_eq!(probe.checks.load(std::sync::atomic::Ordering::Relaxed), 2);
    }

    /// A row group whose rows' slots alone pass the budget is refused before any value is decoded.
    #[test]
    fn rows_past_the_budget_by_their_slots_are_refused_before_decoding() {
        let rows = 1000;
        let table = ParquetTable { read_bytes: least_row_bytes(1) * rows - 1, ..integers(rows) };
        let probe = Arc::new(crate::progress::tests::Counted::default());
        let _g = crate::progress::install(Some(probe.clone()));
        let error = table.read(&Request::all()).unwrap_err().to_string();
        assert!(error.contains("t: the table holds more than") && error.contains("fewer rows or columns"), "{error}");
        assert_eq!(probe.checks.load(std::sync::atomic::Ordering::Relaxed), 1, "only the row group's check, no column's");
        // Within the budget it is read whole.
        let table = ParquetTable { read_bytes: least_row_bytes(1) * rows, ..integers(rows) };
        assert_eq!(table.read(&Request::all()).unwrap().features.len(), 1000);
    }

    /// A table of three columns, a (integer), b (text) and c (float), and two rows.
    fn abc() -> ParquetTable {
        let fields = vec![Field::new("a", FieldType::Integer), Field::new("b", FieldType::Text), Field::new("c", FieldType::Double)];
        let mut ds = Dataset::new("t", GeometryType::None, fields);
        for i in 1..=2u64 {
            let attrs = vec![Value::Int(i as i64), Value::Text(format!("r{i}")), Value::Float(i as f64 / 2.0)];
            ds.features.push_row(Feature { id: i, geometry: None, attrs });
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

    /// Decimals stored as bytes (FIXED_LEN_BYTE_ARRAY, as pyarrow writes them, and BYTE_ARRAY) are
    /// read as numbers, to 76 digits and past: exact ones say nothing; ones past 2^53 before the
    /// scale are said to be read rounded, and a value whose bytes give no number is said as one
    /// that isn't, each with its code.
    #[test]
    fn decimals_stored_as_bytes_are_read_as_numbers() {
        use crate::loss::LossCode;
        use parquet::data_type::{ByteArray, ByteArrayType, FixedLenByteArray, FixedLenByteArrayType};
        let schema = "message m { REQUIRED FIXED_LEN_BYTE_ARRAY (9) money (DECIMAL(20,2)); \
             OPTIONAL BINARY var (DECIMAL(15,3)); REQUIRED FIXED_LEN_BYTE_ARRAY (32) wide (DECIMAL(76,0)); }";
        // Big-endian two's complement, `len` bytes long.
        let be = |v: i128, len: usize| -> Vec<u8> {
            let fill = if v < 0 { 0xff } else { 0 };
            let mut b = vec![fill; len.saturating_sub(16)];
            b.extend_from_slice(&v.to_be_bytes()[16usize.saturating_sub(len)..]);
            b
        };
        let file = |money: [i128; 2], var: [Option<Vec<u8>>; 2], wide: [Vec<u8>; 2]| -> ParquetTable {
            let schema = parquet::schema::parser::parse_message_type(schema).unwrap();
            let mut w = parquet::file::writer::SerializedFileWriter::new(Vec::new(), Arc::new(schema), Arc::default()).unwrap();
            let mut rg = w.next_row_group().unwrap();
            let fixed = |v: Vec<u8>| FixedLenByteArray::from(ByteArray::from(v));
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<FixedLenByteArrayType>().write_batch(&money.map(|v| fixed(be(v, 9))), None, None).unwrap();
            col.close().unwrap();
            let defs: Vec<i16> = var.iter().map(|v| i16::from(v.is_some())).collect();
            let values: Vec<ByteArray> = var.into_iter().flatten().map(ByteArray::from).collect();
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<ByteArrayType>().write_batch(&values, Some(&defs), None).unwrap();
            col.close().unwrap();
            let mut col = rg.next_column().unwrap().unwrap();
            col.typed::<FixedLenByteArrayType>().write_batch(&wide.map(fixed), None, None).unwrap();
            col.close().unwrap();
            rg.close().unwrap();
            let reader = SerializedFileReader::new(bytes::Bytes::from(w.into_inner().unwrap())).unwrap();
            ParquetTable::new(Arc::new(reader), "t", None)
        };
        let codes =
            |notes: &crate::loss::Notes| -> Vec<(Option<LossCode>, String)> { notes.iter().map(|n| (n.loss, n.text.clone())).collect() };

        let exact = file([1_234_567_890, -5], [Some(be(3, 1)), None], [be(-7, 32), be(42, 32)]);
        assert_eq!(exact.info().fields.iter().map(|f| f.ty).collect::<Vec<_>>(), [FieldType::Double; 3]);
        assert_eq!(codes(&exact.info().notes), []);
        let (ds, report) = crate::source::materialize(&exact).unwrap();
        assert_eq!(codes(&report.messages), []);
        let rows: Vec<Vec<Value>> = ds.features.iter().map(|f| f.attrs.clone()).collect();
        assert_eq!(
            rows,
            [
                vec![Value::Float(12_345_678.9), Value::Float(0.003), Value::Float(-7.0)],
                vec![Value::Float(-0.05), Value::Null, Value::Float(42.0)],
            ]
        );

        // Past 16 bytes, the top 16 significant bytes give 2^200 and -2^200 - 1 (which rounds to -2^200).
        let mut big = vec![0u8; 32];
        big[6] = 1;
        let negative: Vec<u8> = big.iter().map(|b| !b).collect();
        let lossy = file([(1 << 53) + 1, 0], [Some(Vec::new()), None], [big, negative]);
        let rounded = "2 decimal columns may be read rounded ('money', 'wide'): a number field holds whole numbers exactly only up to \
            2^53 (9007199254740992), before the decimal point is placed";
        assert_eq!(codes(&lossy.info().notes), [(Some(LossCode::ChangedRounded), rounded.to_string())]);
        let (ds, report) = crate::source::materialize(&lossy).unwrap();
        let rows: Vec<Vec<Value>> = ds.features.iter().map(|f| f.attrs.clone()).collect();
        assert_eq!(
            rows,
            [
                vec![Value::Float(90_071_992_547_409.93), Value::Null, Value::Float(2f64.powi(200))],
                vec![Value::Float(0.0), Value::Null, Value::Float(-(2f64.powi(200)))],
            ]
        );
        // The report's notices carry the table's name.
        let unread = (Some(LossCode::DroppedValue), "t: 1 value isn't a number and was read as empty, in 'var'".to_string());
        assert!(codes(&report.messages).contains(&unread), "{:?}", codes(&report.messages));

        // Extreme scale (324, where 10^-324 underflows to 0.0 as a standalone factor) still scales
        // accurately instead of collapsing to 0.0.
        let tiny_schema = parquet::schema::parser::parse_message_type(
            "message m { REQUIRED BINARY d (DECIMAL(324,324)); REQUIRED INT32 tenth (DECIMAL(4,1)); }",
        )
        .unwrap();
        let mut w = parquet::file::writer::SerializedFileWriter::new(Vec::new(), Arc::new(tiny_schema), Arc::default()).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        let ten38: i128 = 100_000_000_000_000_000_000_000_000_000_000_000_000;
        col.typed::<ByteArrayType>().write_batch(&[ByteArray::from(ten38.to_be_bytes().to_vec())], None, None).unwrap();
        col.close().unwrap();
        let mut col = rg.next_column().unwrap().unwrap();
        col.typed::<parquet::data_type::Int32Type>().write_batch(&[3], None, None).unwrap();
        col.close().unwrap();
        rg.close().unwrap();
        let reader = SerializedFileReader::new(bytes::Bytes::from(w.into_inner().unwrap())).unwrap();
        let tiny = ParquetTable::new(Arc::new(reader), "t", None);
        let (ds, _) = crate::source::materialize(&tiny).unwrap();
        assert_eq!(ds.features[0].attrs, [Value::Float(1e-286), Value::Float(0.3)]);
    }
}
