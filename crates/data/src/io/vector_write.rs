//! Adapters for the vector format table.

use super::*;
use crate::source::parquet::ParquetLayout;

type FedWriter = fn(
    &Dataset,
    Crs,
    ParquetLayout,
    &mut Placing<'_>,
    &mut (dyn std::io::Write + Send),
    Option<&str>,
) -> Result<(usize, Vec<crate::loss::Note>)>;

#[derive(Clone, Copy)]
pub(crate) enum ByteWriter {
    Text(TextWriter),
    Binary(fn(&Dataset, Crs, &Limit) -> Result<(Vec<u8>, usize)>),
    /// Writes the layer's rows to the file as they are fed, a run at a time, each run put in the
    /// file's system as it is reached ([`Placing`]): neither the file nor a converted copy of the
    /// layer is held whole. Returns the omitted row count and, given a target name, loss notices.
    /// A GeoParquet takes the layout it is written in ([`ParquetLayout`]); others pass it over.
    Fed(FedWriter),
    PathOnly,
}

#[derive(Clone, Copy)]
pub(crate) enum PathWriter {
    Atomic,
    /// A ZIP of Shapefile parts whose previous declarations cannot be compared.
    Archive,
    Special(fn(PathInput<'_, '_>) -> Result<PathWritten>),
    /// A Shapefile's parts ([`shapefile`]), which on the desktop convert each row as they encode it.
    Shapefile,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Losses {
    None,
    GeoJson,
    Csv,
    Wkt,
    Dbf,
    Kml,
    Gpx,
    Xlsx,
}

#[derive(Clone, Copy)]
pub(crate) struct TextWriter {
    write: fn(TextInput<'_>, &mut dyn std::io::Write) -> Result<usize>,
    pub(super) zip_document: bool,
}

pub(super) struct TextInput<'a> {
    pub(super) ds: &'a Dataset,
    pub(super) walk: Walk<'a>,
    pub(super) tally: &'a Cell<Tally>,
    pub(super) name_field: Option<usize>,
    pub(super) crs: Crs,
}

impl TextWriter {
    pub(crate) const GEOJSON: Self = Self::new(geojson);
    pub(crate) const CSV: Self = Self::new(csv);
    pub(crate) const KML: Self = Self::new(kml);
    pub(crate) const KMZ: Self = Self { zip_document: true, ..Self::KML };
    pub(crate) const GPX: Self = Self::new(gpx);
    pub(super) const WKT: Self = Self::new(wkt);

    const fn new(write: fn(TextInput<'_>, &mut dyn std::io::Write) -> Result<usize>) -> Self {
        Self { write, zip_document: false }
    }

    /// Writes the file to `out` as it goes: a capped buffer for a download, or the staged file
    /// of a path ([`super::write_path_as`]).
    pub(super) fn write(self, input: TextInput<'_>, out: &mut dyn std::io::Write) -> Result<usize> {
        (self.write)(input, out)
    }
}

fn geojson(input: TextInput<'_>, out: &mut dyn std::io::Write) -> Result<usize> {
    write_geojson_of(input.ds, input.walk.rows(Some(input.tally)), false, None, out)?;
    Ok(0)
}

// `mut out` so `&mut out` can go to writers that take a sized `impl Write`.
fn csv(input: TextInput<'_>, mut out: &mut dyn std::io::Write) -> Result<usize> {
    write_csv_of(input.ds, input.walk.rows(Some(input.tally)), input.crs, &mut out)?;
    Ok(0)
}

fn kml(input: TextInput<'_>, mut out: &mut dyn std::io::Write) -> Result<usize> {
    crate::interop::write_kml_of(input.ds, input.walk.rows(Some(input.tally)), input.name_field, &mut out)?;
    Ok(input.tally.get().without_geometry)
}

fn gpx(input: TextInput<'_>, mut out: &mut dyn std::io::Write) -> Result<usize> {
    // GPX visits the features twice. Count them on the first pass.
    let mut counted = Some(input.tally);
    crate::interop::write_gpx_of(input.ds, || input.walk.rows(counted.take()), input.name_field, &mut out)?;
    Ok(input.tally.get().gpx_left_out)
}

fn wkt(input: TextInput<'_>, mut out: &mut dyn std::io::Write) -> Result<usize> {
    crate::interop::write_wkt_csv_of(input.ds, input.walk.rows(Some(input.tally)), &mut out)?;
    Ok(0)
}

pub(crate) use super::xlsx_write::xlsx;

pub(crate) fn flatgeobuf(
    ds: &Dataset,
    crs: Crs,
    _: ParquetLayout,
    placing: &mut Placing<'_>,
    out: &mut (dyn std::io::Write + Send),
    target: Option<&str>,
) -> Result<(usize, Vec<crate::loss::Note>)> {
    let written = crate::source::fgb::write_features(
        &ds.name,
        ds.geometry_type,
        &ds.fields,
        crate::file_crs::FileCrs::of(ds, crs),
        out,
        &mut |add| placing.visit(ds, add),
    )?;
    let mut notes = Vec::new();
    if let Some(path) = target {
        notes.extend(crate::source::parquet::unfit_note(&ds.fields, &written.unfit, path));
        notes.extend(rounded_whole_numbers_note(&ds.fields, &written.rounded, path));
    }
    Ok((written.left_out, notes))
}

pub(crate) fn parquet(
    ds: &Dataset,
    crs: Crs,
    layout: ParquetLayout,
    placing: &mut Placing<'_>,
    out: &mut (dyn std::io::Write + Send),
    _: Option<&str>,
) -> Result<(usize, Vec<crate::loss::Note>)> {
    crate::source::parquet::write_layer(ds, crs, layout, placing, out)?;
    Ok((0, Vec::new()))
}

pub(crate) fn zipped_shapefile(ds: &Dataset, crs: Crs, limit: &Limit) -> Result<(Vec<u8>, usize)> {
    zipped_shapefile_inner(ds, crs, limit, None).map(|(bytes, left_out, _)| (bytes, left_out))
}

pub(crate) fn zipped_shapefile_noted(
    ds: &Dataset,
    crs: Crs,
    limit: &Limit,
    target: &str,
) -> Result<(Vec<u8>, usize, Vec<crate::loss::Note>)> {
    zipped_shapefile_inner(ds, crs, limit, Some(target))
}

fn zipped_shapefile_inner(
    ds: &Dataset,
    crs: Crs,
    limit: &Limit,
    loss_target: Option<&str>,
) -> Result<(Vec<u8>, usize, Vec<crate::loss::Note>)> {
    let mut losses = loss_target.map(|_| super::shapefile_encode::RowLosses::new(&ds.fields));
    let (parts, left_out, _) = shapefile_parts_within(ds, crs, None, limit, losses.as_mut())?;
    let base = zipped_base(&ds.name);
    let entries: Vec<_> = parts.into_iter().map(|(ext, bytes)| (format!("{base}.{ext}"), bytes)).collect();
    // Emit only `dbf_loss_notes` and Z/M notes here (matching `shapefile_export::write_dataset`);
    // `TextLosses` for `.zip` and `.shp` are emitted once by `export_losses_notes_in` in the caller.
    let notes = match (loss_target, losses) {
        (Some(target), Some(losses)) => {
            let mut notes = super::dbf_loss_notes(&ds.fields, &losses.dbf, target);
            notes.extend(super::heightless_note(losses.heightless, target));
            notes.extend(super::too_low_note(losses.too_low, target));
            notes
        }
        _ => Vec::new(),
    };
    Ok((crate::zip::write_within(&entries, limit)?, left_out, notes))
}

/// The name a zipped Shapefile's parts take inside it, from the layer's `name`.
pub(super) fn zipped_base(name: &str) -> String {
    let base: String = name.chars().map(|c| if c.is_alphanumeric() || matches!(c, '-' | '_' | ' ') { c } else { '_' }).collect();
    if base.trim().is_empty() { "layer".to_string() } else { base }
}

pub(crate) struct PathInput<'a, 'p> {
    pub(super) ds: &'a Dataset,
    pub(super) path: &'a Path,
    pub(super) crs: Crs,
    pub(super) gpkg: &'a GpkgTable,
    pub(super) leaving_out: bool,
    pub(super) compare: bool,
    /// How the rows are converted to `crs` as they are written, for a writer that converts them
    /// itself; `ds` is in `crs` already for the others.
    pub(super) placing: &'a mut Placing<'p>,
}

pub(crate) fn geopackage(input: PathInput<'_, '_>) -> Result<PathWritten> {
    #[cfg(not(target_arch = "wasm32"))]
    {
        crate::progress::begin(input.ds.features.len());
        let table = crate::source::gpkg::write_table_in(input.ds, input.path, input.crs, input.gpkg)?;
        Ok(PathWritten { left_out: 0, table: Some(table), notes: Vec::new(), declaration_changes: DeclarationChanges::Unchanged })
    }
    #[cfg(target_arch = "wasm32")]
    {
        let _ = input.gpkg;
        Err(DataError::Unsupported("GeoPackage in the browser".into()))
    }
}

pub(crate) fn shapefile(input: PathInput<'_, '_>) -> Result<PathWritten> {
    let PathInput { ds, path, crs, leaving_out, compare, placing, .. } = input;
    #[cfg(not(target_arch = "wasm32"))]
    {
        shapefile_export::write_dataset(ds, path, crs, leaving_out, compare, placing)
    }
    #[cfg(target_arch = "wasm32")]
    {
        // In the browser `ds` comes converted already.
        let _ = placing;
        let mut losses = leaving_out.then(|| super::shapefile_encode::RowLosses::new(&ds.fields));
        let mut written = save_shapefile(path, crs, &ds.fields, leaving_out, compare, |files| {
            crate::progress::begin(ds.features.len());
            let (parts, left_out, _) = shapefile_parts_within(ds, crs, None, &Limit::none(), losses.as_mut())?;
            let staged = parts
                .into_iter()
                .map(|(ext, bytes)| {
                    stage_at(files.path(ext), 8 << 10, |out| std::io::Write::write_all(out, &bytes)).map(|(stage, ())| (ext, stage))
                })
                .collect::<std::io::Result<Vec<_>>>()?;
            Ok((staged, left_out))
        })?;
        if let Some(losses) = losses {
            let target = path.to_string_lossy();
            // Match `shapefile_export::write_dataset`: `TextLosses` come from `export_losses_notes_in`.
            written.notes.extend(super::dbf_loss_notes(&ds.fields, &losses.dbf, &target));
            written.notes.extend(super::heightless_note(losses.heightless, &target));
            written.notes.extend(super::too_low_note(losses.too_low, &target));
        }
        Ok(written)
    }
}
