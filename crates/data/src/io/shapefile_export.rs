use std::io::Write;
use std::path::Path;

use super::{
    DbfLosses, PathWritten, SHAPEFILE_HEADER, Spec, TextLosses, check_shapes_written, column_spec, count_dbf_losses, dbf_decimals,
    dbf_loss_notes, dbf_names, open_staged, save_shapefile, shape_loss_notes, shapefile_error, shapefile_geometry_losses, shapefile_keeps,
    shapefile_prj, shapefile_record, shapefile_record_bytes, shapefile_table, stage_at, sync_staged, write_shape,
};
use crate::export::Feed;
use crate::raster::Crs;
use crate::{DataError, Dataset, Feature, Field, FieldType, Geometry, GeometryType, Result, RowRef};

struct Sizing {
    widths: Vec<usize>,
    maxima: Vec<f64>,
    multipoints: bool,
}

impl Sizing {
    fn new(fields: &[Field]) -> Self {
        Self { widths: vec![0; fields.len()], maxima: vec![0.; fields.len()], multipoints: false }
    }

    fn count(&mut self, row: RowRef<'_>, fields: &[Field], gt: GeometryType) {
        self.multipoints |= matches!(row.geometry(), Some(Geometry::MultiPoint(_)));
        let written = shapefile_keeps(row.geometry(), gt);
        for (((value, field), width), max) in row.values().zip(fields).zip(&mut self.widths).zip(&mut self.maxima) {
            match field.ty {
                // Match the resident writer: text widths see every row, decimal places only written ones.
                FieldType::Text | FieldType::DateTime => *width = (*width).max(value.shown_text().len()),
                FieldType::Double if written => {
                    if let Some(value) = value.as_f64().filter(|v| v.is_finite()) {
                        *max = max.max(value.abs());
                    }
                }
                _ => {}
            }
        }
    }

    fn columns(&self, fields: &[Field]) -> Vec<Spec> {
        fields.iter().zip(&self.widths).zip(&self.maxima).map(|((f, width), max)| column_spec(f.ty, *width, dbf_decimals(*max))).collect()
    }
}

/// Measure the dBase columns and point kind, then write records directly to staged sidecars.
/// The shape writer seeks back at the end to fill the file lengths and bounds.
pub(crate) fn write_chunks(ds: &Dataset, gt: GeometryType, path: &Path, crs: Crs, feed: &mut Feed<'_>) -> Result<PathWritten> {
    let fields = &ds.fields;
    let mut sized = Sizing::new(fields);
    feed(&mut |chunk| {
        for row in chunk.iter().map(Feature::as_row) {
            crate::progress::check()?;
            sized.count(row, fields, gt);
        }
        Ok(())
    })?;
    let names = dbf_names(fields);
    let columns = sized.columns(fields);
    let decimals: Vec<_> = columns.iter().map(|spec| usize::from(spec.decimals)).collect();
    let table = shapefile_table(&names, &columns, None)?;
    let mut written = 0;
    let mut left_out = 0;
    let mut shp_bytes = SHAPEFILE_HEADER as u64;
    let (mut vertices, mut parts) = (0, 0);
    let mut text = TextLosses::default();
    let mut dbf_losses = vec![DbfLosses::default(); fields.len()];
    let mut checked = Sizing::new(fields);
    let mut result = save_shapefile(path, crs, fields, true, true, |files| {
        let (shp, mut shp_out) = open_staged(files.path("shp"), 64 << 10)?;
        let (shx, mut shx_out) = open_staged(files.path("shx"), 64 << 10)?;
        let (dbf, mut dbf_out) = open_staged(files.path("dbf"), 64 << 10)?;
        {
            let mut shapes = shapefile::ShapeWriter::with_shx(&mut shp_out, &mut shx_out);
            let mut records = table.build_with_dest(&mut dbf_out);
            feed(&mut |chunk| {
                for row in chunk.iter().map(Feature::as_row) {
                    crate::progress::check()?;
                    checked.count(row, fields, gt);
                    let geometry = row.geometry();
                    if let Some((v, p)) = shapefile_geometry_losses(geometry, gt, |c| c.is_finite()) {
                        vertices += v;
                        parts += p;
                    }
                    if let Some(bytes) = geometry.and_then(|g| shapefile_record_bytes(g, gt, sized.multipoints)) {
                        shp_bytes += bytes as u64;
                        // The library stores lengths and offsets as signed counts of 16-bit words.
                        if shp_bytes / 2 > i32::MAX as u64 {
                            return Err(DataError::Format("Shapefile exceeds the format's file size limit; export a smaller area".into()));
                        }
                    }
                    if write_shape(&mut shapes, geometry, gt, sized.multipoints)? {
                        records.write_record(&shapefile_record(row, fields, &names, &columns, None)).map_err(shapefile_error)?;
                        count_dbf_losses(row, fields, &decimals, &mut dbf_losses);
                        written += 1;
                    } else {
                        left_out += 1;
                    }
                }
                text += TextLosses::of(chunk.iter().map(Feature::as_row), fields, gt, "shp", None);
                Ok(())
            })?;
            if checked.columns(fields) != columns || checked.multipoints != sized.multipoints {
                return Err(DataError::Format(
                    "Shapefile source changed while measuring its fields and geometry; try the export again".into(),
                ));
            }
            check_shapes_written(written, gt)?;
            shapes.finalize().map_err(shapefile_error)?;
            records.finalize().map_err(shapefile_error)?;
        }
        sync_staged(shp_out)?;
        sync_staged(shx_out)?;
        sync_staged(dbf_out)?;
        let mut staged = vec![("shp", shp), ("shx", shx), ("dbf", dbf)];
        if let Some(prj) = shapefile_prj(crs) {
            let (part, ()) = stage_at(files.path("prj"), 8 << 10, |out| out.write_all(prj.as_bytes()))?;
            staged.push(("prj", part));
        }
        let (cpg, ()) = stage_at(files.path("cpg"), 8 << 10, |out| out.write_all(b"UTF-8"))?;
        staged.push(("cpg", cpg));
        Ok((staged, left_out))
    })?;
    let target = path.to_string_lossy();
    result.notes.extend(dbf_loss_notes(fields, &dbf_losses, &target));
    result.notes.extend(shape_loss_notes(gt, vertices, parts, &target));
    result.notes.extend(text.notes(fields, &target));
    Ok(result)
}
