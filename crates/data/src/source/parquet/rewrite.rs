//! A GeoParquet written again in the form it was read from, for Publish to Source (#1385,
//! [`crate::publish::geoparquet`]): the same columns in the same order with the same Parquet types,
//! each with the codec it had, row groups of the size the file's largest had, the same writer
//! version, and its key-value metadata as it was but for what the rows change (the `geo`
//! metadata's `bbox` and `geometry_types`, and a pandas range index's length). A file that has
//! anything RustGIS doesn't read, or can't write back as it was, has no form: [`ParquetSource::form`]
//! says why.

use super::{ParquetSource, Range, clock_kind, decimal_scale, err, field_type, is_text, type_name_with, wkb_type_code_with};
use crate::{DataError, Dataset, Field, FieldType, Result, Shape, ValueRef, Zm};
use parquet::basic::{Compression, LogicalType, TimeUnit, Type as Physical};
use parquet::file::metadata::KeyValue;
use parquet::file::properties::{WriterProperties, WriterVersion};
use parquet::schema::types::{ColumnPath, SchemaDescriptor, TypePtr};
use rustgis_geom::Extent;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

/// How a value of a field is written to its column.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Enc {
    Bool,
    /// A signed integer of this many bits, in an INT32 column.
    Int32(u32),
    Int64,
    Float,
    Double,
    Date,
    /// A timestamp in an INT64 column, in this unit, the UTC instant when `true`.
    Timestamp(TimeUnit, bool),
    Text,
    /// Text in a column annotated JSON: each value must be JSON, or it doesn't fit.
    Json,
}

/// What a leaf column of the file holds.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Leaf {
    Geometry,
    /// The bounding-box covering's `xmin`, `ymin`, `xmax` or `ymax`, in single precision when
    /// `true` (as GDAL writes one), rounded outward so the box still holds its geometry.
    Corner(usize, bool),
    /// The field at this index, written so.
    Field(usize, Enc),
}

/// How a read found shapes stored, which the rows it makes don't keep: a polygon is the same to a
/// layer whether the file has it as a `Polygon` or a `MultiPolygon` of one. Counted for the whole
/// file, as a row edited, added or moved isn't one of the file's.
#[derive(Default)]
pub(crate) struct Stored {
    /// Shapes of one part, in the type for one (`Polygon`).
    single: AtomicUsize,
    /// Shapes of one part, in the type for several (`MultiPolygon`).
    wrapped: AtomicUsize,
    collections: AtomicUsize,
}

impl Stored {
    pub(super) fn clear(&self) {
        for n in [&self.single, &self.wrapped, &self.collections] {
            n.store(0, Relaxed);
        }
    }

    /// Counts `bytes`, a shape's WKB, read as `g`.
    pub(super) fn count(&self, bytes: &[u8], g: &crate::Geometry) {
        let n = match (crate::wkb::type_code(bytes), g) {
            (Some(7), _) => &self.collections,
            (Some(1..=3), _) => &self.single,
            (Some(4..=6), crate::Geometry::Point(_)) => &self.wrapped,
            (Some(4..=6), crate::Geometry::Line(parts)) if parts.len() == 1 => &self.wrapped,
            (Some(4..=6), crate::Geometry::Polygon(parts)) if parts.len() == 1 => &self.wrapped,
            _ => return,
        };
        n.fetch_add(1, Relaxed);
    }
}

/// The form of a GeoParquet to write it again in ([`ParquetSource::form`]).
pub(crate) struct Form {
    schema: TypePtr,
    /// Each leaf column, in schema order, with what it holds and the definition level of a value.
    leaves: Vec<(Leaf, i16)>,
    compression: Vec<Compression>,
    group_rows: usize,
    version: WriterVersion,
    metadata: Vec<KeyValue>,
    primary: String,
    /// Whether its `geo` metadata says polygon rings wind counterclockwise (exteriors) and
    /// clockwise (holes) with planar edges, which the rings written must then do. With spherical
    /// edges a ring's winding says which side is inside, so the rings are written as they are.
    counterclockwise: bool,
    /// Degrees in one of its coordinates' units where they are longitudes and latitudes (0.9 for
    /// grads), so a ring's loops around a pole ([`rustgis_geom::ring_pole_turns`], in degrees) can
    /// be counted; `None` in any other system, where that count means nothing.
    degrees: Option<f64>,
    /// Whether the geometry column is Parquet's `GEOMETRY` type (GeoParquet 2.0), whose row
    /// groups' statistics give their box and geometry types.
    pub(crate) native: bool,
    /// Whether each leaf column has a bloom filter in any row group, built again for it.
    bloom: Vec<bool>,
    /// How many columns its row groups say their rows are sorted by (the most of any group): a
    /// claim the layer's order may no longer keep, so it isn't written again.
    pub(crate) sorted_by: usize,
    /// The most bytes any of its row groups holds uncompressed: about what reading that group
    /// decodes at once, which a publish plans its memory by.
    pub(crate) group_bytes: u64,
    /// Whether a shape of one part is written in the type for several, as most of the file's are:
    /// `None` when the file has none, and each is written as an export writes it.
    wrapped: Option<bool>,
    /// The file's shapes of one part stored the other way, which are written as the others are.
    pub(crate) retyped: usize,
    /// Each leaf column's largest chunk, uncompressed: what writing it is planned to add.
    chunk_bytes: Vec<u64>,
    /// The fields it reads, which the layer written must have.
    pub(crate) fields: Vec<Field>,
}

impl ParquetSource {
    /// The form to write this file again in, or why it can't be written again without losing
    /// something: a column RustGIS doesn't read, one read as JSON text, one whose type it doesn't
    /// write as it was (decimals, unsigned integers, INT96 and time-of-day values, a covering that
    /// isn't floating-point), a column compressed differently in different row groups, or a
    /// geometry column of Parquet's `GEOGRAPHY` type. A GeoParquet 2.0 file (Parquet's own
    /// `GEOMETRY` type) is written as 2.0, its geometry column's statistics set for each row group.
    pub(crate) fn form(&self) -> std::result::Result<Form, String> {
        if self.remote.is_some() || self.converted {
            return Err("it isn't a file on this computer".into());
        }
        let md = self.reader.metadata();
        let schema = md.file_metadata().schema_descr();
        if let Some(note) = super::super::columns_note(&self.left_out, ["isn't read by RustGIS", "aren't read by RustGIS"]) {
            return Err(format!("{}, so a rewrite would lose them", note.text));
        }
        if !self.nested.is_empty() {
            let named: Vec<&str> = self.nested.iter().filter_map(|(i, _)| self.info.fields.get(*i)).map(|f| f.name.as_str()).collect();
            return Err(format!("the layer reads {} as JSON text, which a rewrite would write as text in their place", named.join(", ")));
        }
        let geometry = schema.column(self.geom_col);
        if matches!(geometry.logical_type_ref(), Some(LogicalType::Geography(_))) {
            return Err("its geometry column is Parquet's GEOGRAPHY type, whose edges RustGIS doesn't write; export a copy instead".into());
        }
        // A `geo` value that isn't JSON can't have its bbox set for the rows written, and the
        // reader ignores it: refused rather than written again without it.
        if self.geo_json().is_none() && md.file_metadata().key_value_metadata().is_some_and(|kv| kv.iter().any(|e| e.key == "geo")) {
            return Err(
                "its `geo` metadata isn't JSON, so a rewrite couldn't set its bbox for the rows written; export a copy instead".into()
            );
        }
        if let Some(v) = self.geo_version().filter(|v| !["0", "1", "2"].iter().any(|major| v.split('.').next() == Some(*major))) {
            return Err(format!("it is GeoParquet {v}, which this version of RustGIS doesn't write; export a copy instead"));
        }
        let native = matches!(geometry.logical_type_ref(), Some(LogicalType::Geometry(_)));
        let mut leaves = Vec::with_capacity(schema.num_columns());
        for i in 0..schema.num_columns() {
            let c = schema.column(i);
            let path = c.path().string();
            if c.max_rep_level() != 0 {
                return Err(format!("its column {path} repeats, which RustGIS doesn't read"));
            }
            let leaf = if i == self.geom_col {
                geometry_leaf(&c)?
            } else if let Some(corner) = self.covering.and_then(|cv| cv.iter().position(|&k| k == i)) {
                match c.physical_type() {
                    Physical::DOUBLE => Leaf::Corner(corner, false),
                    Physical::FLOAT => Leaf::Corner(corner, true),
                    _ => return Err(format!("its bounding-box column {path} isn't a floating-point number")),
                }
            } else if let Some(k) = self.field_cols.iter().position(|&k| k == i) {
                Leaf::Field(k, encoding(&c).ok_or_else(|| format!("its column {path} has a type RustGIS doesn't write as it was"))?)
            } else {
                return Err(format!("its column {path} isn't read by RustGIS, so a rewrite would lose it"));
            };
            leaves.push((leaf, c.max_def_level()));
        }
        let mut compression = Vec::with_capacity(schema.num_columns());
        for i in 0..schema.num_columns() {
            let mut codecs = md.row_groups().iter().filter_map(|g| g.columns().get(i)).map(|c| c.compression());
            let first = codecs.next().unwrap_or(Compression::UNCOMPRESSED);
            if codecs.any(|c| c != first) {
                return Err(format!(
                    "its column {} is compressed differently in different row groups, which a rewrite wouldn't keep",
                    schema.column(i).path().string()
                ));
            }
            compression.push(first);
        }
        let group_rows = md.row_groups().iter().map(|g| usize::try_from(g.num_rows()).unwrap_or(0)).max().unwrap_or(0).max(1);
        let version = if md.file_metadata().version() >= 2 { WriterVersion::PARQUET_2_0 } else { WriterVersion::PARQUET_1_0 };
        let bloom =
            (0..schema.num_columns()).map(|i| md.row_groups().iter().any(|g| g.column(i).bloom_filter_offset().is_some())).collect();
        let sorted_by = md.row_groups().iter().filter_map(|g| g.sorting_columns().map(Vec::len)).max().unwrap_or(0);
        let group_bytes = md.row_groups().iter().map(|g| u64::try_from(g.total_byte_size()).unwrap_or(0)).max().unwrap_or(0);
        let chunk_bytes = (0..schema.num_columns())
            .map(|i| md.row_groups().iter().map(|g| u64::try_from(g.column(i).uncompressed_size()).unwrap_or(0)).max().unwrap_or(0))
            .collect();
        Ok(Form {
            schema: schema.root_schema_ptr(),
            leaves,
            compression,
            group_rows,
            version,
            metadata: md.file_metadata().key_value_metadata().cloned().unwrap_or_default(),
            primary: geometry.path().string(),
            // Spelled in any case, as the reader takes it.
            counterclockwise: self.orientation().is_some_and(|o| o.eq_ignore_ascii_case("counterclockwise"))
                && !self.edges().is_some_and(|e| e.eq_ignore_ascii_case("spherical")),
            native,
            degrees: match &self.reproject.t {
                None => Some(1.0),
                Some(t) => t.geographic_longitude_turn().map(|(_, turn)| 360.0 / turn),
            },
            bloom,
            sorted_by,
            group_bytes,
            wrapped: None,
            retyped: 0,
            chunk_bytes,
            fields: self.info.fields.clone(),
        })
    }

    /// Has `form` store shapes of one part as the file does, once it has been read whole, or says why
    /// its shapes can't be written again as they were.
    pub(crate) fn keep_types(&self, form: &mut Form) -> std::result::Result<(), String> {
        let [single, wrapped, collections] = [&self.stored.single, &self.stored.wrapped, &self.stored.collections].map(|n| n.load(Relaxed));
        if collections > 0 {
            return Err(format!(
                "{collections} of its rows hold a geometry collection, which a rewrite would write as its parts; export a copy instead"
            ));
        }
        form.wrapped = (single + wrapped > 0).then_some(wrapped > single);
        form.retyped = single.min(wrapped);
        Ok(())
    }

    /// Its `geo` metadata, as JSON.
    fn geo_json(&self) -> Option<serde_json::Value> {
        let md = self.reader.metadata();
        let geo = md.file_metadata().key_value_metadata()?.iter().find(|kv| kv.key == "geo")?.value.clone()?;
        serde_json::from_str(&geo).ok()
    }

    /// The version its `geo` metadata gives.
    fn geo_version(&self) -> Option<String> {
        self.geo_json()?.get("version")?.as_str().map(str::to_string)
    }

    /// The ring orientation its `geo` metadata gives the geometry column.
    fn orientation(&self) -> Option<String> {
        let md = self.reader.metadata();
        let primary = md.file_metadata().schema_descr().column(self.geom_col).path().string();
        self.geo_json()?.get("columns")?.get(primary)?.get("orientation")?.as_str().map(str::to_string)
    }

    /// The `edges` its `geo` metadata gives the primary geometry column (`planar` where it gives none).
    fn edges(&self) -> Option<String> {
        let md = self.reader.metadata();
        let primary = md.file_metadata().schema_descr().column(self.geom_col).path().string();
        self.geo_json()?.get("columns")?.get(primary)?.get("edges")?.as_str().map(str::to_string)
    }
}

/// How a field's column is written, `None` for a type it isn't written back as it was.
fn encoding(c: &parquet::schema::types::ColumnDescPtr) -> Option<Enc> {
    if clock_kind(c).is_some() || decimal_scale(c).is_some() {
        return None;
    }
    let ty = field_type(c)?;
    let logical = c.logical_type_ref();
    // A column of nulls only: a value written under it would contradict its type.
    if matches!(logical, Some(LogicalType::Unknown)) {
        return None;
    }
    if matches!(logical, Some(LogicalType::Integer(t)) if !t.is_signed)
        || matches!(
            c.converted_type(),
            parquet::basic::ConvertedType::UINT_8
                | parquet::basic::ConvertedType::UINT_16
                | parquet::basic::ConvertedType::UINT_32
                | parquet::basic::ConvertedType::UINT_64
        )
    {
        return None;
    }
    Some(match (ty, c.physical_type()) {
        (FieldType::Boolean, Physical::BOOLEAN) => Enc::Bool,
        (FieldType::Integer, Physical::INT32) => match (logical, c.converted_type()) {
            (Some(LogicalType::Integer(t)), _) => Enc::Int32(u32::try_from(t.bit_width).ok()?.clamp(8, 32)),
            (_, parquet::basic::ConvertedType::INT_8) => Enc::Int32(8),
            (_, parquet::basic::ConvertedType::INT_16) => Enc::Int32(16),
            _ => Enc::Int32(32),
        },
        (FieldType::Integer, Physical::INT64) => Enc::Int64,
        (FieldType::Double, Physical::FLOAT) => Enc::Float,
        (FieldType::Double, Physical::DOUBLE) => Enc::Double,
        (FieldType::Date, Physical::INT32) => Enc::Date,
        (FieldType::DateTime, Physical::INT64) => match (logical, c.converted_type()) {
            (Some(LogicalType::Timestamp(t)), _) => Enc::Timestamp(t.unit, t.is_adjusted_to_u_t_c),
            (_, parquet::basic::ConvertedType::TIMESTAMP_MILLIS) => Enc::Timestamp(TimeUnit::MILLIS, true),
            _ => Enc::Timestamp(TimeUnit::MICROS, true),
        },
        (FieldType::Text, Physical::BYTE_ARRAY)
            if matches!(logical, Some(LogicalType::Json)) || c.converted_type() == parquet::basic::ConvertedType::JSON =>
        {
            Enc::Json
        }
        (FieldType::Text, Physical::BYTE_ARRAY) if is_text(c) => Enc::Text,
        _ => return None,
    })
}

/// A file written in a [`Form`]: its bytes, and for each column the values it couldn't hold (a
/// null in a column that takes none, a whole number past its width, a decimal a single-precision
/// column rounds, a date-time between its unit's steps), by the column's name.
pub(crate) struct Written {
    pub(crate) bytes: Vec<u8>,
    pub(crate) unfit: Vec<(String, usize)>,
    /// The rings written wound the other way to match the orientation the file's `geo` metadata
    /// gives, and the rows they are in.
    pub(crate) rewound: (usize, usize),
    /// The rings with no way round (their points in a line, or too few), written as they were.
    pub(crate) flat: usize,
}

/// The most rows whose values are staged for a column at once: a row group's column is written
/// in batches of this many, so a file written as one large group stages no more than one written
/// in small ones.
const BATCH_ROWS: usize = 16_384;

impl Form {
    /// How many of `g`'s rings writing it turns, and how many it leaves as they are for having
    /// no way round ([`wind`]), without building anything.
    fn winding(&self, g: &crate::Geometry) -> (usize, usize) {
        let crate::Geometry::Polygon(polygons) = g else { return (0, 0) };
        if !self.counterclockwise {
            return (0, 0);
        }
        let rings = polygons.iter().flat_map(|rings| rings.iter().enumerate());
        rings.fold((0, 0), |(turned, flat), (i, ring)| match wind(i, ring, self.degrees) {
            Wind::Turn => (turned + 1, flat),
            Wind::Flat => (turned, flat + 1),
            Wind::Keep => (turned, flat),
        })
    }

    /// `g` wound as the file's `geo` metadata says ([`wind`]), when it says rings wind
    /// counterclockwise and `g` has a ring writing it turns; `None` otherwise. The heights and
    /// measures `zm` go with their vertices.
    pub(crate) fn rewind(&self, g: &crate::Geometry, zm: Option<&Zm>) -> Option<Shape> {
        if self.winding(g).0 == 0 {
            return None;
        }
        let crate::Geometry::Polygon(polygons) = g else { return None };
        let (mut turned, mut lists) = (polygons.clone(), zm.map_or([None, None], |zm| [zm.z(), zm.m()].map(|v| v.map(<[f64]>::to_vec))));
        let mut start = 0usize;
        for (i, ring) in turned.iter_mut().flat_map(|rings| rings.iter_mut().enumerate()) {
            let end = start.saturating_add(ring.len());
            if wind(i, ring, self.degrees) == Wind::Turn {
                ring.reverse();
                for list in lists.iter_mut().flatten() {
                    if let Some(of_ring) = list.get_mut(start..end) {
                        of_ring.reverse();
                    }
                }
            }
            start = end;
        }
        let turned = crate::Geometry::Polygon(turned);
        let [z, m] = lists;
        if z.is_none() && m.is_none() {
            return Some(Shape::flat(turned));
        }
        // As many values as before, one for each vertex.
        Zm::new(z, m).ok().and_then(|zm| Shape::with_zm(turned, zm).ok())
    }

    /// The WKB of `g`, whose vertices have the heights and measures `zm`, as it is written: wound
    /// as the file says ([`Form::rewind`]), in the type [`Form::type_code`] gives.
    fn encode(&self, g: &crate::Geometry, zm: Option<&Zm>) -> Vec<u8> {
        let turned = self.rewind(g, zm);
        let (g, zm) = turned.as_ref().map_or((g, zm), |turned| (turned.geometry(), turned.zm()));
        match (g, self.wrapped) {
            (crate::Geometry::Point(c), Some(true)) => crate::wkb::encode_with(&crate::Geometry::MultiPoint(vec![*c]), zm),
            (_, Some(false)) => crate::wkb::encode_single_with(g, zm).unwrap_or_else(|| crate::wkb::encode_with(g, zm)),
            _ => crate::wkb::encode_with(g, zm),
        }
    }

    /// The ISO WKB code of the type `g` is written in: that for one part or for several, as the
    /// file has its shapes of one, with the heights and measures `zm`.
    fn type_code(&self, g: &crate::Geometry, zm: Option<&Zm>) -> i32 {
        let code = wkb_type_code_with(g, zm);
        // From a type for several parts to the one for one, or back.
        match (g, self.wrapped) {
            (crate::Geometry::Point(_), Some(true)) => code + 3,
            (crate::Geometry::MultiPoint(parts), Some(false)) if parts.len() == 1 => code - 3,
            (crate::Geometry::Line(parts), Some(false)) if parts.len() == 1 => code - 3,
            (crate::Geometry::Polygon(parts), Some(false)) if parts.len() == 1 => code - 3,
            _ => code,
        }
    }

    /// Writes `ds`, whose fields are the form's and whose geometry is in the file's coordinate
    /// system, in this form, with a bloom filter built again for each column that had one. Looks at
    /// Cancel between columns and every [`BATCH_ROWS`] rows within a row group's passes, and counts
    /// its rows as progress.
    ///
    /// The file is written in memory, and refused once it holds more than `most` bytes: before
    /// each column chunk, when the file's own chunk of that column, uncompressed, would take it
    /// past, after each chunk, and once the file is closed (its footer, page indexes and bloom
    /// filters). So the most it can go past is one column chunk of one row group, which the read
    /// already held as rows, or what closing it writes.
    pub(crate) fn write(&self, ds: &Dataset, most: u64) -> Result<Written> {
        use parquet::data_type::{BoolType, ByteArray, ByteArrayType, DoubleType, FloatType, Int32Type, Int64Type};
        use parquet::file::writer::SerializedFileWriter;

        let leaves = SchemaDescriptor::new(self.schema.clone());
        let mut props = WriterProperties::builder().set_writer_version(self.version).set_created_by("RustGIS".to_string());
        for (i, codec) in self.compression.iter().enumerate() {
            let path = ColumnPath::new(leaves.column(i).path().parts().to_vec());
            if self.bloom.get(i).copied().unwrap_or(false) {
                props = props.set_column_bloom_filter_enabled(path.clone(), true);
            }
            props = props.set_column_compression(path, *codec);
        }
        let props = Arc::new(props.build());
        let count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let mut w = SerializedFileWriter::new(Counted { buf: Vec::new(), count: count.clone() }, self.schema.clone(), props.clone())
            .map_err(err)?;
        let names: Vec<String> = (0..leaves.num_columns()).map(|i| leaves.column(i).path().string()).collect();
        let mut unfit = vec![0usize; self.leaves.len()];
        let mut types: Vec<i32> = Vec::new();
        let mut bounds = Bounds { extent: Extent::EMPTY, heights: Range::default(), measures: Range::default() };
        let mut turned = (0, 0);
        let mut flat = 0;
        let n = ds.features.len();
        // The covering's corner columns: (leaf, corner, single precision, definition level).
        let corner_leaves: Vec<(usize, usize, bool, i16)> = self
            .leaves
            .iter()
            .enumerate()
            .filter_map(|(k, &(leaf, max_def))| if let Leaf::Corner(c, single) = leaf { Some((k, c, single, max_def)) } else { None })
            .collect();
        // The file written is held whole until it is read back: refused once it holds more than
        // `most`, and before a column whose chunk in the file, uncompressed, would take it past.
        let written = || u64::try_from(count.load(std::sync::atomic::Ordering::Relaxed)).unwrap_or(u64::MAX);
        let past = |column: Option<&str>| {
            let mib = most.div_ceil(1 << 20);
            DataError::Format(match column {
                Some(column) => format!(
                    "the file written would grow past the {mib} MiB RustGIS can take for it now with its column {column}; write the layer to a new file with Export Features"
                ),
                None => format!(
                    "the file written grew past the {mib} MiB RustGIS can take for it now; write the layer to a new file with Export Features"
                ),
            })
        };
        let ahead = |planned: u64, column: &str| if written().saturating_add(planned) > most { Err(past(Some(column))) } else { Ok(()) };
        let after = || if written() > most { Err(past(None)) } else { Ok(()) };
        crate::progress::begin(n);
        for start in (0..n).step_by(self.group_rows) {
            let rows = start..n.min(start.saturating_add(self.group_rows));
            // The group's geometry types, the file's `bbox` and rings wound against the metadata.
            // The covering's boxes are measured as its columns are written, a batch at a time.
            for r in rows.clone() {
                if (r - start) % BATCH_ROWS == 0 {
                    crate::progress::check()?;
                }
                let Some(g) = ds.features.geometry(r) else {
                    continue;
                };
                let (g, zm) = (&*g, ds.features.zm(r));
                let zm = zm.as_deref();
                let t = self.type_code(g, zm);
                if !types.contains(&t) {
                    types.push(t);
                }
                bounds.extent = bounds.extent.union(&g.extent());
                bounds.heights.add(zm.and_then(Zm::z));
                bounds.measures.add(zm.and_then(Zm::m));
                let (rings, none) = self.winding(g);
                if rings > 0 {
                    turned = (turned.0 + rings, turned.1 + 1);
                }
                flat += none;
            }
            let mut rg = w.next_row_group().map_err(err)?;
            // The covering's columns, encoded together at the first of them, each appended in turn.
            let mut corners: Option<Vec<(usize, super::Chunk, usize)>> = None;
            for (k, &(leaf, max_def)) in self.leaves.iter().enumerate() {
                crate::progress::check()?;
                if let Leaf::Corner(..) = leaf {
                    if corners.is_none() {
                        let planned = corner_leaves
                            .iter()
                            .fold(0u64, |n, &(leaf, ..)| n.saturating_add(self.chunk_bytes.get(leaf).copied().unwrap_or(0)));
                        ahead(planned, names.get(k).map_or("", String::as_str))?;
                        corners = Some(encode_corners(&corner_leaves, &leaves, &props, ds, rows.clone())?);
                    }
                    let mine = corners.as_mut().and_then(|all| all.iter().position(|e| e.0 == k).map(|at| all.swap_remove(at)));
                    let (_, (bytes, closed), nulls) =
                        mine.ok_or_else(|| DataError::Format("GeoParquet: a covering column wasn't encoded".into()))?;
                    rg.append_column(&bytes, closed).map_err(err)?;
                    after()?;
                    if let Some(u) = unfit.get_mut(k) {
                        *u += nulls;
                    }
                    continue;
                }
                ahead(self.chunk_bytes.get(k).copied().unwrap_or(0), names.get(k).map_or("", String::as_str))?;
                let missed = std::cell::Cell::new(0usize);
                // A null in a column that takes none, counted once here.
                if max_def == 0 {
                    let mut nulls = 0usize;
                    for (i, r) in rows.clone().enumerate() {
                        if i % BATCH_ROWS == 0 && i > 0 {
                            crate::progress::check()?;
                        }
                        let null = match leaf {
                            Leaf::Geometry => !ds.features.has_geometry(r),
                            // Counted as the covering is encoded.
                            Leaf::Corner(..) => false,
                            Leaf::Field(f, _) => ds.features.value(r, f).is_null(),
                        };
                        nulls += usize::from(null);
                    }
                    missed.set(nulls);
                }
                // A GEOMETRY column (2.0) is encoded apart, so its statistics, the group's box and
                // geometry types, can be set on it as it goes in; in batches too.
                if self.native && leaf == Leaf::Geometry {
                    // Cancel, looked at before each batch, ends the column's encoding.
                    let mut cancelled = false;
                    let encoded = super::encode_column(leaves.column(k), &props, &mut |c| {
                        let (mut vals, mut defs) = (Vec::new(), Vec::new());
                        for start in rows.clone().step_by(BATCH_ROWS) {
                            if crate::progress::check().is_err() {
                                cancelled = true;
                                return Err(parquet::errors::ParquetError::General("cancelled".into()));
                            }
                            vals.clear();
                            defs.clear();
                            for r in start..rows.end.min(start.saturating_add(BATCH_ROWS)) {
                                match ds.features.geometry(r) {
                                    Some(g) => {
                                        vals.push(ByteArray::from(self.encode(&g, ds.features.zm(r).as_deref())));
                                        defs.push(max_def);
                                    }
                                    None if max_def > 0 => defs.push(0),
                                    // Counted above; the file isn't kept.
                                    None => vals.push(ByteArray::default()),
                                }
                            }
                            c.typed::<ByteArrayType>().write_batch(&vals, (max_def > 0).then_some(defs.as_slice()), None)?;
                        }
                        Ok(())
                    });
                    if cancelled {
                        return Err(DataError::Cancelled);
                    }
                    let (bytes, mut closed) = encoded?;
                    let shapes = rows.clone().filter_map(|r| Some((ds.features.geometry(r)?, ds.features.zm(r))));
                    let stats = super::geo_statistics(shapes.map(|(g, zm)| {
                        let code = self.type_code(&g, zm.as_deref());
                        (g, zm, code)
                    }));
                    closed.metadata = closed.metadata.into_builder().set_geo_statistics(Box::new(stats)).build().map_err(err)?;
                    rg.append_column(&bytes, closed).map_err(err)?;
                    after()?;
                    if let Some(u) = unfit.get_mut(k) {
                        *u += missed.get();
                    }
                    continue;
                }
                let mut col =
                    rg.next_column().map_err(err)?.ok_or_else(|| DataError::Format("GeoParquet: the schema ended early".into()))?;
                // The present values and their definition levels, a batch of rows at a time so
                // what is staged doesn't grow with the file's row groups: a null is level 0, which
                // a column that takes no null can't hold.
                macro_rules! put {
                    ($ty:ty, $values:expr) => {{
                        let mut values = $values;
                        let (mut vals, mut defs) = (Vec::new(), Vec::new());
                        loop {
                            crate::progress::check()?;
                            vals.clear();
                            defs.clear();
                            let mut taken = 0usize;
                            for v in values.by_ref().take(BATCH_ROWS) {
                                taken += 1;
                                match v {
                                    Some(v) => {
                                        vals.push(v);
                                        defs.push(max_def);
                                    }
                                    None if max_def > 0 => defs.push(0),
                                    // A column that takes no null still needs a value in each row:
                                    // the file isn't kept, as the count refuses it (nulls counted
                                    // above, values that don't fit by `fit`).
                                    None => vals.push(Default::default()),
                                }
                            }
                            if taken == 0 {
                                break;
                            }
                            let defs = (max_def > 0).then_some(defs.as_slice());
                            col.typed::<$ty>().write_batch(&vals, defs, None).map_err(err)?;
                        }
                    }};
                }
                match leaf {
                    Leaf::Geometry => {
                        let shapes = rows.clone().map(|r| ds.features.geometry(r).map(|g| (g, ds.features.zm(r))));
                        put!(ByteArrayType, shapes.map(|shape| shape.map(|(g, zm)| ByteArray::from(self.encode(&g, zm.as_deref())))))
                    }
                    // Appended above, encoded together.
                    Leaf::Corner(..) => return Err(DataError::Format("GeoParquet: a covering column out of place".into())),
                    Leaf::Field(f, enc) => {
                        let cells = rows.clone().map(|r| ds.features.value(r, f));
                        match enc {
                            Enc::Bool => {
                                put!(BoolType, cells.map(|v| fit(&missed, v, if let ValueRef::Bool(b) = v { Some(b) } else { None })))
                            }
                            Enc::Int32(bits) => {
                                let (lo, hi) = (-(1i64 << (bits - 1)), (1i64 << (bits - 1)) - 1);
                                put!(
                                    Int32Type,
                                    cells.map(|v| fit(
                                        &missed,
                                        v,
                                        match v {
                                            ValueRef::Int(x) if (lo..=hi).contains(&x) => i32::try_from(x).ok(),
                                            _ => None,
                                        }
                                    ))
                                )
                            }
                            Enc::Int64 => {
                                put!(Int64Type, cells.map(|v| fit(&missed, v, if let ValueRef::Int(x) = v { Some(x) } else { None })))
                            }
                            Enc::Float => put!(
                                FloatType,
                                cells.map(|v| fit(
                                    &missed,
                                    v,
                                    match v {
                                        // Only a value single precision holds exactly.
                                        ValueRef::Float(x) if f64::from(x as f32) == x || x.is_nan() => Some(x as f32),
                                        _ => None,
                                    }
                                ))
                            ),
                            Enc::Double => {
                                put!(DoubleType, cells.map(|v| fit(&missed, v, if let ValueRef::Float(x) = v { Some(x) } else { None })))
                            }
                            Enc::Date => put!(
                                Int32Type,
                                cells.map(|v| fit(&missed, v, if let ValueRef::Date(d) = v { Some(d.days()) } else { None }))
                            ),
                            Enc::Timestamp(unit, utc) => put!(
                                Int64Type,
                                cells.map(|v| fit(
                                    &missed,
                                    v,
                                    match v {
                                        // A zoned column holds an instant, an unzoned one a wall-clock time.
                                        ValueRef::DateTime(t) if utc == t.offset().is_some() => match unit {
                                            TimeUnit::MILLIS => (t.micros() % 1000 == 0).then_some(t.micros() / 1000),
                                            TimeUnit::MICROS => Some(t.micros()),
                                            TimeUnit::NANOS => t.micros().checked_mul(1000),
                                        },
                                        _ => None,
                                    }
                                ))
                            ),
                            Enc::Text => put!(
                                ByteArrayType,
                                cells.map(|v| fit(
                                    &missed,
                                    v,
                                    if let ValueRef::Text(s) = v { Some(ByteArray::from(s.as_bytes().to_vec())) } else { None }
                                ))
                            ),
                            // Text that isn't JSON doesn't fit a JSON column: counted, and refused.
                            Enc::Json => put!(
                                ByteArrayType,
                                cells.map(|v| fit(
                                    &missed,
                                    v,
                                    match v {
                                        ValueRef::Text(s) if serde_json::from_str::<serde::de::IgnoredAny>(s).is_ok() => {
                                            Some(ByteArray::from(s.as_bytes().to_vec()))
                                        }
                                        _ => None,
                                    }
                                ))
                            ),
                        }
                    }
                }
                col.close().map_err(err)?;
                after()?;
                if let Some(u) = unfit.get_mut(k) {
                    *u += missed.get();
                }
            }
            rg.close().map_err(err)?;
            after()?;
            crate::progress::step(rows.len())?;
        }
        crate::progress::check()?;
        for kv in &self.metadata {
            w.append_key_value_metadata(match kv.key.as_str() {
                "geo" => KeyValue::new(kv.key.clone(), kv.value.as_deref().and_then(|v| geo(v, &self.primary, &types, &bounds))),
                "pandas" => {
                    KeyValue::new(kv.key.clone(), kv.value.as_deref().map(|v| pandas(v, n)).transpose().map_err(DataError::Format)?)
                }
                _ => kv.clone(),
            });
        }
        let bytes = w.into_inner().map_err(err)?.buf;
        // What closing the file writes counts too: its footer, page indexes and bloom filters.
        after()?;
        let unfit = names.into_iter().zip(unfit).filter(|(_, n)| *n > 0).collect();
        Ok(Written { bytes, unfit, rewound: turned, flat })
    }
}

/// `x` in single precision, rounded down for a box's minimum (`low`) and up for its maximum, so
/// the box still holds what it bounds.
fn outward(x: f64, low: bool) -> f32 {
    let f = x as f32;
    match (low, f64::from(f).partial_cmp(&x)) {
        (true, Some(std::cmp::Ordering::Greater)) => f.next_down(),
        (false, Some(std::cmp::Ordering::Less)) => f.next_up(),
        _ => f,
    }
}

/// What writing ring `i` of a polygon (0 its exterior) does where the file says rings wind
/// counterclockwise: an exterior counterclockwise, a hole clockwise, as [`turn`] tells it.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Wind {
    /// Wound the other way: turned.
    Turn,
    /// Wound as the file says, or a ring of longitudes and latitudes that loops around a pole
    /// ([`rustgis_geom::ring_pole_turns`]), whose winding says which side is inside: written as it is.
    Keep,
    /// No way round ([`turn`] can't tell: its points in a line, too few, or touching at its lowest
    /// corner): written as it is, and counted.
    Flat,
}

/// How ring `i` of a polygon is written ([`Wind`]), its coordinates longitudes and latitudes
/// of `degrees` each when given.
fn wind(i: usize, ring: &[rustgis_geom::Coord], degrees: Option<f64>) -> Wind {
    let loops = match degrees {
        None => false,
        Some(k) if (k - 1.0).abs() < f64::EPSILON => rustgis_geom::ring_pole_turns(ring) != 0,
        // Another angular unit, such as grads, read in degrees: a copy of the ring, for such a file alone.
        Some(k) => {
            let in_degrees: Vec<rustgis_geom::Coord> = ring.iter().map(|c| rustgis_geom::Coord::new(c.x * k, c.y * k)).collect();
            rustgis_geom::ring_pole_turns(&in_degrees) != 0
        }
    };
    if loops {
        return Wind::Keep;
    }
    match turn(ring) {
        None => Wind::Flat,
        Some(left) if left != (i == 0) => Wind::Turn,
        Some(_) => Wind::Keep,
    }
}

/// Which way `ring` turns: `Some(true)` counterclockwise, `None` when it encloses nothing, touches
/// itself at that vertex, or is too large to measure. Taken at its lowest, then leftmost, vertex, a corner of its
/// convex hull, where even a ring that crosses itself turns as its outline does; by the signed area
/// when that vertex's neighbours are in line with it.
fn turn(ring: &[rustgis_geom::Coord]) -> Option<bool> {
    // The closing point repeats the first.
    let points = match (ring.first(), ring.last()) {
        (Some(a), Some(b)) if ring.len() > 1 && a == b => ring.get(..ring.len() - 1)?,
        _ => ring,
    };
    let n = points.len();
    let (at, low) = points.iter().enumerate().min_by(|(_, a), (_, b)| a.y.total_cmp(&b.y).then(a.x.total_cmp(&b.x)))?;
    // A ring that touches itself there has two corners at that vertex, and which one is read
    // depends on where the ring starts, so turning it could read the other way the next time: no
    // way round is given. Runs of the lowest point are counted, wrapping round, so a point
    // repeated right after itself (a doubled corner or closing point) is the same corner.
    let runs = points.iter().enumerate().filter(|&(i, p)| p == low && points.get((i + n - 1) % n) != Some(p)).count();
    if runs > 1 {
        return None;
    }
    // The nearest points before and after it that aren't the same point.
    let prev = (1..n).map(|k| points.get((at + n - k) % n)).find(|p| p.is_some_and(|p| p != low))??;
    let next = (1..n).map(|k| points.get((at + k) % n)).find(|p| p.is_some_and(|p| p != low))??;
    let cross = (low.x - prev.x) * (next.y - low.y) - (low.y - prev.y) * (next.x - low.x);
    // Coordinates so large the product overflows give no sign: none is given, rather than one
    // that reads the same both ways round and turns the ring on every publish.
    if !cross.is_finite() {
        return None;
    }
    if cross != 0.0 {
        return Some(cross > 0.0);
    }
    // Twice the signed area, from the first point, so large projected coordinates don't round a
    // small ring's area away.
    let o = points.first()?;
    let area: f64 =
        points.iter().zip(points.iter().cycle().skip(1)).map(|(a, b)| (a.x - o.x) * (b.y - o.y) - (b.x - o.x) * (a.y - o.y)).sum();
    (area != 0.0 && area.is_finite()).then_some(area > 0.0)
}

/// The covering's corner columns `corners` (leaf, corner, single precision, definition level) for
/// `rows` of `ds`, encoded together a batch at a time, so each row's box is measured once for all
/// four: each column's encoded chunk, and the rows with no box in a column that takes none, which
/// it can't hold. Looks at Cancel before each batch.
fn encode_corners(
    corners: &[(usize, usize, bool, i16)],
    leaves: &SchemaDescriptor,
    props: &parquet::file::properties::WriterPropertiesPtr,
    ds: &Dataset,
    rows: std::ops::Range<usize>,
) -> Result<Vec<(usize, super::Chunk, usize)>> {
    use parquet::data_type::{DoubleType, FloatType};
    let mut missed = vec![0usize; corners.len()];
    let mut cancelled = false;
    let descrs = corners.iter().map(|&(k, ..)| leaves.column(k)).collect();
    let encoded = super::encode_columns(descrs, props, &mut |writers| {
        let mut boxes: Vec<Option<Extent>> = Vec::with_capacity(BATCH_ROWS.min(rows.len()));
        let (mut singles, mut doubles, mut defs) = (Vec::new(), Vec::new(), Vec::new());
        for start in rows.clone().step_by(BATCH_ROWS) {
            if crate::progress::check().is_err() {
                cancelled = true;
                return Err(parquet::errors::ParquetError::General("cancelled".into()));
            }
            boxes.clear();
            boxes.extend(
                (start..rows.end.min(start.saturating_add(BATCH_ROWS)))
                    .map(|r| ds.features.row(r).map(crate::RowRef::extent).filter(|e| !e.is_empty())),
            );
            for ((c, &(_, corner, single, max_def)), nulls) in writers.iter_mut().zip(corners).zip(missed.iter_mut()) {
                let at = |e: &Extent| match corner {
                    0 => e.min_x,
                    1 => e.min_y,
                    2 => e.max_x,
                    _ => e.max_y,
                };
                singles.clear();
                doubles.clear();
                defs.clear();
                for b in &boxes {
                    let value = match b {
                        Some(e) => {
                            defs.push(max_def);
                            Some(at(e))
                        }
                        None if max_def > 0 => {
                            defs.push(0);
                            None
                        }
                        // The file isn't kept: the count refuses it.
                        None => {
                            *nulls += 1;
                            Some(0.0)
                        }
                    };
                    if let Some(v) = value {
                        if single {
                            singles.push(outward(v, corner < 2));
                        } else {
                            doubles.push(v);
                        }
                    }
                }
                let defs = (max_def > 0).then_some(defs.as_slice());
                if single {
                    c.typed::<FloatType>().write_batch(&singles, defs, None)?;
                } else {
                    c.typed::<DoubleType>().write_batch(&doubles, defs, None)?;
                }
            }
        }
        Ok(())
    });
    if cancelled {
        return Err(DataError::Cancelled);
    }
    Ok(corners.iter().zip(encoded?).zip(missed).map(|((&(k, ..), chunk), nulls)| (k, chunk, nulls)).collect())
}

/// The file being written, in memory, with how many bytes it holds (the buffer's capacity, which
/// growing can double, not only what is written in it), which a column's writer borrowing the
/// file can't be asked.
struct Counted {
    buf: Vec<u8>,
    count: Arc<std::sync::atomic::AtomicUsize>,
}

impl std::io::Write for Counted {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.buf.extend_from_slice(bytes);
        self.count.store(self.buf.capacity(), std::sync::atomic::Ordering::Relaxed);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// `value`, the value `v` takes in its column, counted in `missed` when there is none for a value.
fn fit<T>(missed: &std::cell::Cell<usize>, v: ValueRef<'_>, value: Option<T>) -> Option<T> {
    if value.is_none() && !v.is_null() {
        missed.set(missed.get() + 1);
    }
    value
}

/// What the shapes written span: their box, and the ranges of their heights and measures.
struct Bounds {
    extent: Extent,
    heights: Range,
    measures: Range,
}

/// The `geo` metadata `text` with the primary column's `bbox` and `geometry_types` (when it listed
/// them) of the rows written; `None` (dropped) only when it isn't JSON, which never reaches here:
/// [`ParquetSource::form`] refuses such a file.
fn geo(text: &str, primary: &str, types: &[i32], bounds: &Bounds) -> Option<String> {
    let mut geo: serde_json::Value = serde_json::from_str(text).ok()?;
    if let Some(column) = geo.get_mut("columns").and_then(|c| c.get_mut(primary)).and_then(serde_json::Value::as_object_mut) {
        if column.contains_key("bbox") {
            match super::metadata_bbox(&bounds.extent, bounds.heights, bounds.measures) {
                Some(bbox) => column.insert("bbox".into(), bbox),
                None => column.remove("bbox"),
            };
        }
        // With no geometry written, the types declared stay: an empty list would say "any".
        if !types.is_empty() && column.get("geometry_types").and_then(serde_json::Value::as_array).is_some_and(|t| !t.is_empty()) {
            let mut types: Vec<String> = types.iter().map(|code| type_name_with(*code)).collect();
            types.sort_unstable();
            column.insert("geometry_types".into(), serde_json::json!(types));
        }
    }
    Some(geo.to_string())
}

/// The geometry column `c`, written as WKB: binary, as the reader refuses any other when it opens
/// the file, checked again here as the writer takes it to be.
fn geometry_leaf(c: &parquet::schema::types::ColumnDescriptor) -> std::result::Result<Leaf, String> {
    if c.physical_type() == Physical::BYTE_ARRAY {
        Ok(Leaf::Geometry)
    } else {
        Err(format!("its geometry column {} isn't binary (WKB), which a rewrite writes", c.path().string()))
    }
}

/// pandas metadata `text` with a range index's end set for `rows` rows; as it was when it has none.
/// Errs when the end can't be written (past a 64-bit whole number), rather than keep one that
/// counts other rows.
fn pandas(text: &str, rows: usize) -> std::result::Result<String, String> {
    let Ok(mut meta) = serde_json::from_str::<serde_json::Value>(text) else { return Ok(text.to_string()) };
    let mut changed = false;
    for index in meta.get_mut("index_columns").and_then(serde_json::Value::as_array_mut).into_iter().flatten() {
        if index.get("kind").and_then(serde_json::Value::as_str) == Some("range") {
            let start = index.get("start").and_then(serde_json::Value::as_i64).unwrap_or(0);
            let step = index.get("step").and_then(serde_json::Value::as_i64).unwrap_or(1);
            let stop = i128::try_from(rows)
                .ok()
                .and_then(|n| n.checked_mul(i128::from(step)))
                .and_then(|n| n.checked_add(i128::from(start)))
                .and_then(|n| i64::try_from(n).ok())
                .ok_or_else(|| format!("its pandas metadata's range index can't count {rows} rows from {start} in steps of {step}"))?;
            if let Some(index) = index.as_object_mut() {
                index.insert("stop".into(), serde_json::json!(stop));
                changed = true;
            }
        }
    }
    Ok(if changed { meta.to_string() } else { text.to_string() })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A geometry column that isn't binary is refused with its name, never written as one.
    #[test]
    fn a_geometry_column_that_isnt_binary_is_refused() {
        let schema = parquet::schema::parser::parse_message_type("message s { optional int32 geometry; optional binary wkb; }").unwrap();
        let leaves = SchemaDescriptor::new(Arc::new(schema));
        let e = geometry_leaf(&leaves.column(0)).err().unwrap();
        assert!(e.contains("geometry column geometry isn't binary"), "{e}");
        assert_eq!(geometry_leaf(&leaves.column(1)), Ok(Leaf::Geometry));
    }

    /// A GeoParquet 2.0 file's geometry column, encoded apart for its statistics, has its rings
    /// wound as the file declares too, and counted. RustGIS's own 2.0 files declare no
    /// orientation, so the form is told it here.
    #[test]
    fn a_2_0_geometry_column_is_wound_as_declared() {
        use crate::source::parquet::{GeoParquetVersion, ParquetLayout, ParquetSource, write_features_laid};
        use crate::{Coord, Feature, Field, FieldType, Geometry, GeometryType};
        let cw: Vec<Coord> = [(0., 0.), (0., 1.), (1., 1.), (1., 0.), (0., 0.)].iter().map(|&(x, y)| Coord::new(x, y)).collect();
        let rows = vec![Feature::new(1, Some(Geometry::Polygon(vec![vec![cw.clone()]])), vec![crate::Value::Int(1)])];
        let layout = ParquetLayout { version: GeoParquetVersion::V2_0, covering: None, spatial_order: Some(false) };
        let fields = [Field::new("n", FieldType::Integer)];
        let crs = crate::raster::Crs::from_epsg(4326).unwrap();
        let (bytes, _, _) =
            write_features_laid(layout, GeometryType::Polygon, &fields, crs.into(), Vec::new(), &mut |add| add(&rows)).unwrap();
        let src = ParquetSource::open_bytes(bytes, "t.parquet").unwrap();
        let mut form = src.form().unwrap();
        assert!(form.native);
        form.counterclockwise = true;
        let (ds, _) = crate::source::materialize(&src).unwrap();
        let written = form.write(&ds, u64::MAX).unwrap();
        assert_eq!(written.rewound, (1, 1));
        let (back, _) = crate::source::materialize(&ParquetSource::open_bytes(written.bytes, "t.parquet").unwrap()).unwrap();
        let ccw: Vec<Coord> = cw.iter().rev().copied().collect();
        assert_eq!(back.features.geometry(0).as_deref(), Some(&Geometry::Polygon(vec![vec![ccw]])));
    }

    /// A ring so large its corner's cross product overflows has no way round either way it runs,
    /// so it is left as it is and never turned back and forth. (Publish never reaches it: such
    /// coordinates have no place on the globe, which the read says, so the file is refused.)
    #[test]
    fn a_ring_too_large_to_measure_has_no_way_round() {
        let huge: Vec<rustgis_geom::Coord> =
            [(0., 0.), (-5e199, 1e200), (-1e200, 1e200), (0., 0.)].iter().map(|&(x, y)| rustgis_geom::Coord::new(x, y)).collect();
        let reversed: Vec<rustgis_geom::Coord> = huge.iter().rev().copied().collect();
        assert_eq!((turn(&huge), turn(&reversed)), (None, None));
        assert!(wind(0, &huge, None) == Wind::Flat && wind(0, &reversed, None) == Wind::Flat);
    }

    /// A range index's end is worked out wide enough not to overflow on the way, and one that
    /// can't be written is refused, never left counting the rows the file had.
    #[test]
    fn a_range_index_end_is_set_exactly_or_refused() {
        let index = |start: i64, step: i64, stop: i64| {
            serde_json::json!({"index_columns": [{"kind": "range", "start": start, "stop": stop, "step": step}]}).to_string()
        };
        // One row, then two: the end is past what `2 * step` holds, though the sum isn't.
        let (start, step) = (i64::MIN / 2, -(i64::MIN / 2));
        let written: serde_json::Value = serde_json::from_str(&pandas(&index(start, step, 0), 2).unwrap()).unwrap();
        assert_eq!(written["index_columns"][0]["stop"], serde_json::json!(i64::MAX / 2 + 1));
        let e = pandas(&index(0, i64::MAX, i64::MAX), 2).err().unwrap();
        assert!(e.contains("can't count 2 rows"), "{e}");
    }
}
