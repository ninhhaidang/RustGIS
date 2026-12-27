//! GeoPackage rasters: tile pyramids (`tiles`) and 2D gridded coverages (`2d-gridded-coverage`),
//! read with SQLite on the desktop (OGC 12-128r19 and OGC 17-066r1).
//!
//! Each table is mosaicked at the finest zoom level whose full (contents-clipped) grid fits the
//! raster sample budget ([`super::max_samples`]); when the finest level doesn't fit, the finest
//! coarser level that does is read instead and reported with [`crate::loss::LossCode::ApproximatedOverview`].

use std::collections::{HashMap, HashSet};
use std::io::Cursor;
use std::path::Path;

use rusqlite::Connection;
use rusqlite::types::ValueRef;

use super::{ColorHint, GeoTransform, Raster, filled, max_samples};
use crate::loss::{LossCode, Note, Notes};
use crate::source::gpkg::{has_geometry_columns, has_table, open_db, quote, read_srs_row};
use crate::{DataError, Result};

/// Largest accepted width or height of one tile in pixels.
const MAX_TILE_DIM: u32 = 65_536;
/// Most pixels in one tile (4096 × 4096): a tile is decoded whole, whatever part of it the
/// mosaic keeps, so this bounds the decoder's memory (at most 16 bytes a pixel, 256 MiB) for a
/// file that declares huge tiles.
const MAX_TILE_PIXELS: u64 = 1 << 24;
/// Largest accepted encoded tile blob in bytes (64 MiB).
const MAX_TILE_BLOB_BYTES: usize = 64 << 20;

/// Kind of GeoPackage raster table (`gpkg_contents.data_type`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RasterDataType {
    /// Visual tile pyramid (`tiles`, PNG/JPEG -> RGBA).
    Tiles,
    /// Elevation or numeric coverage (`2d-gridded-coverage`, 16-bit PNG or 32-bit float TIFF).
    GriddedCoverage,
}

/// One raster table listed in `gpkg_contents`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RasterTableInfo {
    pub table_name: String,
    pub data_type: RasterDataType,
    pub identifier: Option<String>,
}

/// Lists the raster tables (`tiles` and `2d-gridded-coverage`) of a GeoPackage file, sorted by
/// table name.
pub fn list_tables(path: &Path) -> Result<Vec<RasterTableInfo>> {
    let conn = open_db(path)?;
    list_tables_conn(&conn)
}

/// Lists the raster tables of a GeoPackage held in memory (through a private temporary copy).
pub fn list_tables_bytes(bytes: &[u8]) -> Result<Vec<RasterTableInfo>> {
    let upload = crate::source::gpkg::GpkgUpload::new(bytes)?;
    upload.raster_tables()
}

/// Lists the raster tables on an open SQLite connection, excluding any table registered as a
/// feature table in `gpkg_geometry_columns`.
pub(crate) fn list_tables_conn(conn: &Connection) -> Result<Vec<RasterTableInfo>> {
    if !has_table(conn, "gpkg_contents")? {
        return Err(DataError::Format("not a GeoPackage: no gpkg_contents table".into()));
    }
    let exclude_features = if has_geometry_columns(conn)? {
        "AND lower(table_name) NOT IN (SELECT lower(table_name) FROM gpkg_geometry_columns WHERE table_name IS NOT NULL)"
    } else {
        ""
    };
    // Every column but the two it filters on is read by name, so a catalog a writer left the
    // optional `identifier` out of still lists its tables (and its feature tables still open).
    let query = format!(
        "SELECT * FROM gpkg_contents \
         WHERE typeof(table_name) = 'text' AND typeof(data_type) = 'text' \
           AND lower(data_type) IN ('tiles', '2d-gridded-coverage') {exclude_features} \
         ORDER BY table_name"
    );
    let mut st = conn.prepare(&query).map_err(err)?;
    let rows = st
        .query_map([], |r| {
            let table_name: String = r.get("table_name")?;
            let kind: String = r.get("data_type")?;
            let identifier = match r.get_ref("identifier") {
                Ok(ValueRef::Text(t)) => {
                    let s = String::from_utf8_lossy(t).trim().to_string();
                    (!s.is_empty()).then_some(s)
                }
                _ => None,
            };
            Ok((table_name, kind, identifier))
        })
        .map_err(err)?;
    let mut out = Vec::new();
    for row in rows {
        let (table_name, kind, identifier) = row.map_err(err)?;
        let data_type = if kind.eq_ignore_ascii_case("tiles") {
            RasterDataType::Tiles
        } else if kind.eq_ignore_ascii_case("2d-gridded-coverage") {
            RasterDataType::GriddedCoverage
        } else {
            continue;
        };
        out.push(RasterTableInfo { table_name, data_type, identifier });
    }
    Ok(out)
}

/// Reads a raster table from a GeoPackage file (`table`, or the first raster table when `None`).
pub fn read_path(path: &Path, table: Option<&str>) -> Result<Raster> {
    read_path_limited(path, table, max_samples())
}

/// [`read_path`], holding at most `max_samples` samples (pixels × bands).
pub fn read_path_limited(path: &Path, table: Option<&str>, max_samples: usize) -> Result<Raster> {
    let conn = open_db(path)?;
    let mut r = read_conn_limited(&conn, table, max_samples)?;
    r.source = Some(path.display().to_string());
    Ok(r)
}

/// Reads a raster table from GeoPackage bytes (desktop upload or embedded project copy).
pub fn read_bytes(bytes: &[u8], table: Option<&str>) -> Result<Raster> {
    read_bytes_limited(bytes, table, max_samples())
}

/// [`read_bytes`], holding at most `max_samples` samples (pixels × bands).
pub fn read_bytes_limited(bytes: &[u8], table: Option<&str>, max_samples: usize) -> Result<Raster> {
    let upload = crate::source::gpkg::GpkgUpload::new(bytes)?;
    match table {
        Some(t) => read_conn_limited(upload.conn(), Some(t), max_samples),
        None => read_conn_limited(upload.conn(), None, max_samples),
    }
}

/// Reads a raster table on an open SQLite connection.
pub(crate) fn read_conn(conn: &Connection, table: Option<&str>) -> Result<Raster> {
    read_conn_limited(conn, table, max_samples())
}

/// Bounds `(min_x, min_y, max_x, max_y)`.
#[derive(Clone, Copy, Debug)]
struct Bounds {
    min_x: f64,
    min_y: f64,
    max_x: f64,
    max_y: f64,
}

impl Bounds {
    fn valid(min_x: f64, min_y: f64, max_x: f64, max_y: f64) -> Option<Self> {
        ([min_x, min_y, max_x, max_y].iter().all(|v| v.is_finite()) && min_x < max_x && min_y < max_y).then_some(Self {
            min_x,
            min_y,
            max_x,
            max_y,
        })
    }

    fn intersect(self, other: Self) -> Option<Self> {
        Self::valid(self.min_x.max(other.min_x), self.min_y.max(other.min_y), self.max_x.min(other.max_x), self.max_y.min(other.max_y))
    }
}

struct ContentsRow {
    table_name: String,
    data_type: RasterDataType,
    identifier: Option<String>,
    bounds: Option<Bounds>,
    srs_id: Option<i64>,
}

struct TileMatrixSet {
    srs_id: i64,
    bounds: Bounds,
}

#[derive(Clone, Copy, Debug)]
struct TileMatrix {
    zoom_level: i64,
    matrix_width: u64,
    matrix_height: u64,
    tile_width: u32,
    tile_height: u32,
    pixel_x_size: f64,
    pixel_y_size: f64,
    full_width: u64,
    full_height: u64,
}

#[derive(Clone, Copy, Debug)]
struct PixelWindow {
    col0: u64,
    row0: u64,
    width: u64,
    height: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CoverageDatatype {
    Integer,
    Float,
}

struct CoverageAncillary {
    datatype: CoverageDatatype,
    scale: f64,
    offset: f64,
    data_null: Option<f64>,
    grid_cell_encoding: String,
}

/// Reads a raster table on an open connection with an explicit sample ceiling.
pub(crate) fn read_conn_limited(conn: &Connection, table: Option<&str>, max_samples: usize) -> Result<Raster> {
    // One read transaction from the catalog to the last tile, so the metadata and the tiles come
    // from the same committed version of a file another program may be writing. Dropped (rolled
    // back, as nothing is written) when the read ends.
    let _snapshot = conn.unchecked_transaction().map_err(err)?;
    let available = list_tables_conn(conn)?;
    let chosen_info = match table {
        Some(wanted) => available
            .iter()
            .find(|t| t.table_name == wanted)
            .or_else(|| available.iter().find(|t| t.table_name.eq_ignore_ascii_case(wanted)))
            .cloned()
            .ok_or_else(|| {
                let names: Vec<&str> = available.iter().map(|t| t.table_name.as_str()).collect();
                DataError::Format(format!("no raster table '{wanted}' (raster tables: {})", names.join(", ")))
            })?,
        None => available.first().cloned().ok_or_else(|| DataError::Format("the GeoPackage has no raster tables".into()))?,
    };
    let contents = read_contents_row(conn, &chosen_info)?;
    if !has_table(conn, &contents.table_name)? {
        return Err(DataError::Format(format!("GeoPackage: raster table '{}' does not exist", contents.table_name)));
    }
    let tms = read_tile_matrix_set(conn, &contents.table_name)?;
    let mut matrices = read_tile_matrices(conn, &contents.table_name)?;
    // Finest resolution first (smallest pixel area; higher zoom_level breaks ties).
    matrices.sort_by(|a, b| {
        let area_a = a.pixel_x_size * a.pixel_y_size;
        let area_b = b.pixel_x_size * b.pixel_y_size;
        area_a.total_cmp(&area_b).then_with(|| b.zoom_level.cmp(&a.zoom_level))
    });

    // Restrict to zoom levels that actually hold tiles when the tile table is non-empty.
    let populated = populated_zoom_levels(conn, &contents.table_name)?;
    // Zoom levels holding tiles but no gpkg_tile_matrix row can't be placed: said once read.
    let mut unplaced: Vec<i64> = populated.iter().copied().filter(|z| !matrices.iter().any(|m| m.zoom_level == *z)).collect();
    unplaced.sort_unstable();
    if !populated.is_empty() {
        matrices.retain(|m| populated.contains(&m.zoom_level));
        if matrices.is_empty() {
            return Err(DataError::Format(format!(
                "GeoPackage: none of the zoom levels in '{}' match gpkg_tile_matrix",
                contents.table_name
            )));
        }
    }

    let coverage = match contents.data_type {
        RasterDataType::Tiles => None,
        RasterDataType::GriddedCoverage => Some(read_coverage_ancillary(conn, &contents.table_name)?),
    };

    // Clip to gpkg_contents bounds when valid, in the same SRS, and intersecting the TMS bounds.
    let target_bounds = contents
        .bounds
        .filter(|_| contents.srs_id.is_none_or(|id| id == tms.srs_id))
        .and_then(|c| tms.bounds.intersect(c))
        .unwrap_or(tms.bounds);

    let band_count: u64 = match contents.data_type {
        RasterDataType::Tiles => 4,
        RasterDataType::GriddedCoverage => 1,
    };

    let Some(finest) = matrices.first().copied() else {
        return Err(DataError::Format(format!("GeoPackage: '{}' has no zoom levels in gpkg_tile_matrix", contents.table_name)));
    };
    let finest_win = pixel_window(finest, tms.bounds, target_bounds)?;

    let mut chosen: Option<(TileMatrix, PixelWindow, bool)> = None;
    for (idx, m) in matrices.iter().copied().enumerate() {
        let win = pixel_window(m, tms.bounds, target_bounds)?;
        let samples = win.width.checked_mul(win.height).and_then(|px| px.checked_mul(band_count));
        if samples.is_some_and(|n| n <= max_samples as u64) && u32::try_from(win.width).is_ok() && u32::try_from(win.height).is_ok() {
            chosen = Some((m, win, idx > 0));
            break;
        }
    }
    let Some((matrix, win, is_overview)) = chosen else {
        let coarsest = matrices.last().copied().unwrap_or(finest);
        let cwin = pixel_window(coarsest, tms.bounds, target_bounds)?;
        return Err(DataError::Format(format!(
            "GeoPackage: '{}' is too large to open even at its coarsest zoom level ({} × {})",
            contents.table_name, cwin.width, cwin.height
        )));
    };

    let mut notes = Notes::new();
    if !unplaced.is_empty() {
        let zooms = unplaced.iter().map(i64::to_string).collect::<Vec<_>>().join(", ");
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!(
                "the tiles of '{}' at {} zoom level(s) with no gpkg_tile_matrix row ({zooms}) weren't read",
                contents.table_name,
                unplaced.len()
            ),
        ));
    }
    let srs_row = read_srs_row(conn, tms.srs_id);
    let reproject = crate::source::gpkg_reproject(tms.srs_id, srs_row, &mut notes)?;
    let crs = reproject.crs();
    // A raster has nowhere to record the vertical system of its values. (One that can't be read is
    // said already.)
    notes.extend(
        reproject
            .vertical()
            .filter(|v| !v.is_unknown())
            .map(|v| crate::raster::wkt::vertical_dropped(v.name().unwrap_or("unnamed")))
            .map(|n| n.prefixed(&format!("its coordinate system (srs_id {})", tms.srs_id))),
    );
    let crs_assumed = notes.iter().any(|n| n.loss == Some(LossCode::AssumedCrs));

    // OGC 17-066r1 and GDAL store the outer cell edges in gpkg_tile_matrix_set for both
    // `grid-value-is-center` (cell value sampled at the cell center) and `grid-value-is-area`
    // (cell value over the cell area). GeoTransform always uses the top-left outer corner of
    // pixel (0, 0), so both map directly to `tms.bounds` + pixel offsets. Any other encoding
    // (such as `grid-value-is-corner`) is noted rather than silently ignored.
    if let Some(cov) = &coverage {
        let enc = cov.grid_cell_encoding.trim();
        if !enc.is_empty() && !enc.eq_ignore_ascii_case("grid-value-is-center") && !enc.eq_ignore_ascii_case("grid-value-is-area") {
            notes.push(Note::loss(
                LossCode::ChangedPosition,
                format!("grid_cell_encoding '{enc}' isn't shifted: cells are placed by the tile matrix bounds"),
            ));
        }
    }

    let transform = GeoTransform {
        origin_x: tms.bounds.min_x + win.col0 as f64 * matrix.pixel_x_size,
        origin_y: tms.bounds.max_y - win.row0 as f64 * matrix.pixel_y_size,
        pixel_width: matrix.pixel_x_size,
        pixel_height: -matrix.pixel_y_size,
    };

    let out_w = u32::try_from(win.width).map_err(|_| DataError::Format("GeoPackage: raster width too large".into()))?;
    let out_h = u32::try_from(win.height).map_err(|_| DataError::Format("GeoPackage: raster height too large".into()))?;
    let name = contents.identifier.clone().unwrap_or_else(|| contents.table_name.clone());

    // Tiles of the matrix the gpkg_contents extent leaves out aren't read: counted.
    let outside = tiles_outside(conn, &contents.table_name, matrix, win)?;
    if outside > 0 {
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!(
                "{outside} tile(s) of '{}' at zoom {} lie outside the extent gpkg_contents gives and weren't read",
                contents.table_name, matrix.zoom_level
            ),
        ));
    }

    let mut raster = match coverage {
        None => mosaic_tiles(conn, &contents.table_name, matrix, win, out_w, out_h, name, transform, crs, &mut notes)?,
        Some(cov) => mosaic_coverage(conn, &contents.table_name, &cov, matrix, win, out_w, out_h, name, transform, crs, &mut notes)?,
    };

    if is_overview {
        let fw = finest_win.width.min(u64::from(u32::MAX)) as u32;
        let fh = finest_win.height.min(u64::from(u32::MAX)) as u32;
        raster.overview = Some((fw, fh));
        notes.push(Note::loss(
            LossCode::ApproximatedOverview,
            format!(
                "read at zoom {} ({out_w} × {out_h}) instead of the finest zoom {} ({} × {}) to fit the memory limit",
                matrix.zoom_level, finest.zoom_level, finest_win.width, finest_win.height
            ),
        ));
    }
    raster.crs_assumed = crs_assumed;
    raster.lost.extend(notes);
    Ok(raster)
}

/// Mosaics a `tiles` table (PNG/JPEG) into a 4-band RGBA `UInt8` raster (alpha 0 where no tile).
#[expect(clippy::too_many_arguments, reason = "keeps tile mosaic inputs explicit without an extra wrapper struct")]
fn mosaic_tiles(
    conn: &Connection,
    table_name: &str,
    matrix: TileMatrix,
    win: PixelWindow,
    out_w: u32,
    out_h: u32,
    name: String,
    transform: GeoTransform,
    crs: super::Crs,
    notes: &mut Notes,
) -> Result<Raster> {
    let (w, h) = (out_w as usize, out_h as usize);
    let mut r_band = filled::<f32>(w, h, 0.0)?;
    let mut g_band = filled::<f32>(w, h, 0.0)?;
    let mut b_band = filled::<f32>(w, h, 0.0)?;
    let mut a_band = filled::<f32>(w, h, 0.0)?;

    let (tcol_min, tcol_max, trow_min, trow_max) = tile_range(matrix, win);
    let sql = format!(
        "SELECT tile_column, tile_row, tile_data FROM {} \
         WHERE zoom_level = ?1 AND tile_column BETWEEN ?2 AND ?3 AND tile_row BETWEEN ?4 AND ?5",
        quote(table_name)
    );
    let mut st = conn.prepare(&sql).map_err(err)?;
    let mut rows = st.query(rusqlite::params![matrix.zoom_level, tcol_min, tcol_max, trow_min, trow_max]).map_err(err)?;

    let mut decoded = 0u64;
    let mut webp = 0u64;
    let mut broken = 0u64;
    let limits = image_limits(matrix.tile_width, matrix.tile_height);

    while let Some(row) = rows.next().map_err(err)? {
        crate::progress::check()?;
        let Ok(tile_col) = row.get::<_, i64>(0).and_then(|v| u64::try_from(v).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(0, v)))
        else {
            broken += 1;
            continue;
        };
        let Ok(tile_row) = row.get::<_, i64>(1).and_then(|v| u64::try_from(v).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(1, v)))
        else {
            broken += 1;
            continue;
        };
        if tile_col >= matrix.matrix_width || tile_row >= matrix.matrix_height {
            broken += 1;
            continue;
        }
        let blob = match row.get_ref(2) {
            Ok(ValueRef::Blob(b)) => b,
            Ok(ValueRef::Null) => continue,
            _ => {
                broken += 1;
                continue;
            }
        };
        if blob.is_empty() || blob.len() > MAX_TILE_BLOB_BYTES {
            broken += 1;
            continue;
        }
        if is_webp(blob) {
            webp += 1;
            continue;
        }
        let Some(rgba) = decode_rgba_tile(blob, matrix.tile_width, matrix.tile_height, &limits) else {
            broken += 1;
            continue;
        };
        decoded += 1;
        let gx0 = tile_col.saturating_mul(u64::from(matrix.tile_width));
        let gy0 = tile_row.saturating_mul(u64::from(matrix.tile_height));
        let Some((px0, px1, py0, py1)) = tile_overlap(gx0, gy0, matrix.tile_width, matrix.tile_height, win) else {
            continue;
        };
        let raw = rgba.as_raw();
        let tw = matrix.tile_width as usize;
        for py in py0..py1 {
            let dst_y = (gy0 + py - win.row0) as usize;
            let dst_row_off = dst_y * w;
            let src_row_off = py as usize * tw;
            for px in px0..px1 {
                let dst_x = (gx0 + px - win.col0) as usize;
                let dst_idx = dst_row_off + dst_x;
                let src_idx = (src_row_off + px as usize) * 4;
                if let (Some([rr, gg, bb, aa]), Some(dr), Some(dg), Some(db), Some(da)) = (
                    raw.get(src_idx..src_idx + 4).and_then(|s| <[u8; 4]>::try_from(s).ok()),
                    r_band.get_mut(dst_idx),
                    g_band.get_mut(dst_idx),
                    b_band.get_mut(dst_idx),
                    a_band.get_mut(dst_idx),
                ) {
                    *dr = f32::from(rr);
                    *dg = f32::from(gg);
                    *db = f32::from(bb);
                    *da = f32::from(aa);
                }
            }
        }
    }

    if decoded == 0 && webp == 0 && broken == 0 {
        return Err(no_tile_in_area(table_name, matrix));
    }
    if decoded == 0 && webp > 0 && broken == 0 {
        return Err(DataError::Unsupported("GeoPackage: WebP tile format isn't read".into()));
    }
    if decoded == 0 && broken > 0 {
        return Err(DataError::Format(format!(
            "GeoPackage: none of the {} tile(s) of '{table_name}' at zoom {} could be read{}",
            broken + webp,
            matrix.zoom_level,
            if webp > 0 { format!(" ({webp} WebP)") } else { String::new() }
        )));
    }
    if webp > 0 {
        notes.push(Note::loss(LossCode::DroppedValue, format!("{webp} WebP tile(s) skipped: WebP tile format in GeoPackages isn't read")));
    }
    if broken > 0 {
        notes.push(Note::loss(LossCode::DroppedValue, format!("{broken} tile(s) couldn't be read and were left empty")));
    }

    Raster::new(name, out_w, out_h, vec![r_band, g_band, b_band, a_band], transform, crs, None, ColorHint::Rgb { alpha: true }, "UInt8")
}

/// Mosaics a `2d-gridded-coverage` table (16-bit PNG integer or 32-bit float TIFF) into a single
/// `Float32` band with NoData.
#[expect(clippy::too_many_arguments, reason = "keeps coverage mosaic inputs explicit without an extra wrapper struct")]
fn mosaic_coverage(
    conn: &Connection,
    table_name: &str,
    cov: &CoverageAncillary,
    matrix: TileMatrix,
    win: PixelWindow,
    out_w: u32,
    out_h: u32,
    name: String,
    transform: GeoTransform,
    crs: super::Crs,
    notes: &mut Notes,
) -> Result<Raster> {
    // Only the rows of the tiles read are kept: a large pyramid's ancillary table isn't held.
    let has_id = table_has_column(conn, table_name, "id")?;
    let (tile_anc, any_tile_scaled) = if has_id {
        let anc = read_tile_ancillary(conn, table_name, matrix, win)?;
        let scaled = anc.values().any(|&(s, o)| s != 1.0 || o != 0.0);
        (anc, scaled)
    } else {
        (HashMap::new(), any_tile_scaling(conn, table_name)?)
    };
    // A float coverage's samples are its values: OGC 17-066r1 has its scale and offset be 1 and
    // 0, and GDAL applies them to integer coverages only. Any others a file gives are said.
    let float = cov.datatype == CoverageDatatype::Float;
    if float && (cov.scale != 1.0 || cov.offset != 0.0 || any_tile_scaled) {
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!(
                "the scale and offset given for '{table_name}' weren't applied: a float coverage's values are stored as they are (OGC 17-066r1)"
            ),
        ));
    }
    // Tile ancillary rows are matched to tiles by the tile table's `id`: without one, a tile's
    // own scale and offset can't be applied, said rather than read as applied.
    let unmatched_tile_scaling = !float && any_tile_scaled && !has_id;
    if unmatched_tile_scaling {
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!(
                "the per-tile scale and offset of '{table_name}' (gpkg_2d_gridded_tile_ancillary) weren't applied: its tile table has no id column to match them by"
            ),
        ));
    }
    let any_tile_scaled = any_tile_scaled && has_id;
    let any_scaled = !float && (cov.scale != 1.0 || cov.offset != 0.0 || any_tile_scaled);

    // When scaling transforms stored values into physical units, `data_null` is in the stored domain
    // and may collide with a valid physical value: use NaN as the missing sentinel and leave
    // `Raster.nodata` unset (matching Zarr). When unscaled and `data_null` is finite in f32, keep
    // it as `Raster.nodata` so exports and inspectors preserve the coverage's declared NoData.
    let raster_nodata = if !any_scaled { cov.data_null.filter(|v| v.is_finite() && (*v as f32).is_finite()) } else { None };
    let fill_val = raster_nodata.map_or(f32::NAN, |d| d as f32);

    let (w, h) = (out_w as usize, out_h as usize);
    let mut band = filled::<f32>(w, h, fill_val)?;

    let (tcol_min, tcol_max, trow_min, trow_max) = tile_range(matrix, win);
    let sql = if has_id {
        format!(
            "SELECT id, tile_column, tile_row, tile_data FROM {} \
             WHERE zoom_level = ?1 AND tile_column BETWEEN ?2 AND ?3 AND tile_row BETWEEN ?4 AND ?5",
            quote(table_name)
        )
    } else {
        format!(
            "SELECT NULL, tile_column, tile_row, tile_data FROM {} \
             WHERE zoom_level = ?1 AND tile_column BETWEEN ?2 AND ?3 AND tile_row BETWEEN ?4 AND ?5",
            quote(table_name)
        )
    };
    let mut st = conn.prepare(&sql).map_err(err)?;
    let mut rows = st.query(rusqlite::params![matrix.zoom_level, tcol_min, tcol_max, trow_min, trow_max]).map_err(err)?;

    let mut broken = 0u64;
    let mut decoded = 0u64;
    let mut overflowed = 0u64;
    let mut rounded = 0u64;
    // Values kept (not no-data, not past the range of 32-bit floats).
    let mut kept = 0u64;
    let img_limits = image_limits(matrix.tile_width, matrix.tile_height);
    let tiff_limits = tiff_limits(matrix.tile_width, matrix.tile_height);

    while let Some(row) = rows.next().map_err(err)? {
        crate::progress::check()?;
        let tile_id: Option<i64> = row.get(0).ok();
        let Ok(tile_col) = row.get::<_, i64>(1).and_then(|v| u64::try_from(v).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(1, v)))
        else {
            broken += 1;
            continue;
        };
        let Ok(tile_row) = row.get::<_, i64>(2).and_then(|v| u64::try_from(v).map_err(|_| rusqlite::Error::IntegralValueOutOfRange(2, v)))
        else {
            broken += 1;
            continue;
        };
        if tile_col >= matrix.matrix_width || tile_row >= matrix.matrix_height {
            broken += 1;
            continue;
        }
        let blob = match row.get_ref(3) {
            Ok(ValueRef::Blob(b)) => b,
            Ok(ValueRef::Null) => continue,
            _ => {
                broken += 1;
                continue;
            }
        };
        if blob.is_empty() || blob.len() > MAX_TILE_BLOB_BYTES {
            broken += 1;
            continue;
        }
        let (tile_scale, tile_offset) = tile_id.and_then(|id| tile_anc.get(&id).copied()).unwrap_or((1.0, 0.0));
        if !float && (!tile_scale.is_finite() || tile_scale == 0.0 || !tile_offset.is_finite()) {
            broken += 1;
            continue;
        }

        let gx0 = tile_col.saturating_mul(u64::from(matrix.tile_width));
        let gy0 = tile_row.saturating_mul(u64::from(matrix.tile_height));
        let Some((px0, px1, py0, py1)) = tile_overlap(gx0, gy0, matrix.tile_width, matrix.tile_height, win) else {
            continue;
        };
        let tw = matrix.tile_width as usize;

        match cov.datatype {
            CoverageDatatype::Integer => {
                let Some(samples) = decode_integer_coverage_tile(blob, matrix.tile_width, matrix.tile_height, &img_limits) else {
                    broken += 1;
                    continue;
                };
                decoded += 1;
                for py in py0..py1 {
                    let dst_y = (gy0 + py - win.row0) as usize;
                    let dst_row_off = dst_y * w;
                    let src_row_off = py as usize * tw;
                    for px in px0..px1 {
                        let dst_idx = dst_row_off + (gx0 + px - win.col0) as usize;
                        let src_idx = src_row_off + px as usize;
                        let Some(&raw) = samples.get(src_idx) else { continue };
                        let Some(slot) = band.get_mut(dst_idx) else { continue };
                        let raw_f = f64::from(raw);
                        if cov.data_null.is_some_and(|dn| raw_f == dn) {
                            *slot = fill_val;
                            continue;
                        }
                        let scaled = (raw_f * tile_scale + tile_offset) * cov.scale + cov.offset;
                        let f = scaled as f32;
                        if !f.is_finite() {
                            overflowed += 1;
                            *slot = f32::NAN;
                        } else {
                            rounded += u64::from(f64::from(f) != scaled);
                            kept += 1;
                            *slot = f;
                        }
                    }
                }
            }
            CoverageDatatype::Float => {
                let samples = match decode_float_coverage_tile(blob, matrix.tile_width, matrix.tile_height, &tiff_limits) {
                    Ok(Some(samples)) => samples,
                    Ok(None) => {
                        broken += 1;
                        continue;
                    }
                    Err(e) => return Err(e),
                };
                decoded += 1;
                for py in py0..py1 {
                    let dst_y = (gy0 + py - win.row0) as usize;
                    let dst_row_off = dst_y * w;
                    let src_row_off = py as usize * tw;
                    for px in px0..px1 {
                        let dst_idx = dst_row_off + (gx0 + px - win.col0) as usize;
                        let src_idx = src_row_off + px as usize;
                        let Some(&raw) = samples.get(src_idx) else { continue };
                        let Some(slot) = band.get_mut(dst_idx) else { continue };
                        if raw.is_nan() {
                            *slot = f32::NAN;
                            continue;
                        }
                        if cov.data_null.is_some_and(|dn| raw == dn || (dn.is_finite() && (raw as f32) == (dn as f32))) {
                            *slot = fill_val;
                            continue;
                        }
                        let value = raw;
                        let f = value as f32;
                        if !f.is_finite() {
                            overflowed += 1;
                            *slot = f32::NAN;
                        } else {
                            rounded += u64::from(f64::from(f) != value);
                            kept += 1;
                            *slot = f;
                        }
                    }
                }
            }
        }
    }

    if decoded == 0 && broken == 0 {
        return Err(no_tile_in_area(table_name, matrix));
    }
    if decoded == 0 && broken > 0 {
        return Err(DataError::Format(format!(
            "GeoPackage: none of the {broken} tile(s) of '{table_name}' at zoom {} could be read",
            matrix.zoom_level
        )));
    }
    if broken > 0 {
        notes.push(Note::loss(LossCode::DroppedValue, format!("{broken} tile(s) couldn't be read and were left empty")));
    }
    if overflowed > 0 && kept == 0 {
        return Err(DataError::Format(format!(
            "GeoPackage: all {overflowed} value(s) of '{table_name}' scale past the range of 32-bit floats"
        )));
    }
    if overflowed > 0 {
        notes.push(Note::loss(
            LossCode::DroppedValue,
            format!("{overflowed} value(s) scaled past the range of 32-bit floats: those cells have no value"),
        ));
    }

    let mut r = Raster::new(name, out_w, out_h, vec![band], transform, crs, raster_nodata, ColorHint::Gray, "Float32")?;
    r.in_physical_units = any_scaled;
    if rounded > 0 {
        r.rounded = vec![rounded];
    }
    Ok(r)
}

fn read_contents_row(conn: &Connection, info: &RasterTableInfo) -> Result<ContentsRow> {
    let row = conn
        .query_row("SELECT min_x, min_y, max_x, max_y, srs_id FROM gpkg_contents WHERE table_name = ?1", [&info.table_name], |r| {
            let real = |i: usize| match r.get_ref(i) {
                Ok(ValueRef::Real(x)) => Some(x),
                Ok(ValueRef::Integer(n)) => Some(n as f64),
                _ => None,
            };
            let srs_id = match r.get_ref(4) {
                Ok(ValueRef::Integer(i)) => Some(i),
                Ok(ValueRef::Real(x)) if x.fract() == 0.0 && x.abs() < 9e15 => Some(x as i64),
                _ => None,
            };
            Ok((real(0), real(1), real(2), real(3), srs_id))
        })
        .map_err(err)?;
    let bounds = match (row.0, row.1, row.2, row.3) {
        (Some(a), Some(b), Some(c), Some(d)) => Bounds::valid(a, b, c, d),
        _ => None,
    };
    Ok(ContentsRow {
        table_name: info.table_name.clone(),
        data_type: info.data_type,
        identifier: info.identifier.clone(),
        bounds,
        srs_id: row.4,
    })
}

fn read_tile_matrix_set(conn: &Connection, table_name: &str) -> Result<TileMatrixSet> {
    if !has_table(conn, "gpkg_tile_matrix_set")? {
        return Err(DataError::Format("GeoPackage: missing gpkg_tile_matrix_set table".into()));
    }
    let (srs_id, min_x, min_y, max_x, max_y): (i64, f64, f64, f64, f64) = conn
        .query_row(
            "SELECT srs_id, min_x, min_y, max_x, max_y FROM gpkg_tile_matrix_set \
             WHERE lower(table_name) = lower(?1) ORDER BY table_name = ?1 DESC LIMIT 1",
            [table_name],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
        )
        .map_err(|e| DataError::Format(format!("GeoPackage: missing gpkg_tile_matrix_set entry for '{table_name}': {e}")))?;
    let bounds = Bounds::valid(min_x, min_y, max_x, max_y)
        .ok_or_else(|| DataError::Format(format!("GeoPackage: invalid bounds in gpkg_tile_matrix_set for '{table_name}'")))?;
    Ok(TileMatrixSet { srs_id, bounds })
}

fn read_tile_matrices(conn: &Connection, table_name: &str) -> Result<Vec<TileMatrix>> {
    if !has_table(conn, "gpkg_tile_matrix")? {
        return Err(DataError::Format("GeoPackage: missing gpkg_tile_matrix table".into()));
    }
    let mut st = conn
        .prepare(
            "SELECT zoom_level, matrix_width, matrix_height, tile_width, tile_height, pixel_x_size, pixel_y_size \
             FROM gpkg_tile_matrix WHERE lower(table_name) = lower(?1)",
        )
        .map_err(err)?;
    let rows = st
        .query_map([table_name], |r| {
            Ok((
                r.get::<_, i64>(0)?,
                r.get::<_, i64>(1)?,
                r.get::<_, i64>(2)?,
                r.get::<_, i64>(3)?,
                r.get::<_, i64>(4)?,
                r.get::<_, f64>(5)?,
                r.get::<_, f64>(6)?,
            ))
        })
        .map_err(err)?;

    let mut out = Vec::new();
    let mut seen_zooms = HashSet::new();
    for row in rows {
        let (zoom_level, mw, mh, tw, th, px, py) = row.map_err(err)?;
        if zoom_level < 0 {
            return Err(DataError::Format(format!(
                "GeoPackage: invalid negative zoom_level ({zoom_level}) in gpkg_tile_matrix for '{table_name}'"
            )));
        }
        if !seen_zooms.insert(zoom_level) {
            return Err(DataError::Format(format!("GeoPackage: duplicate zoom_level {zoom_level} in gpkg_tile_matrix for '{table_name}'")));
        }
        if mw <= 0 || mh <= 0 {
            return Err(DataError::Format(format!(
                "GeoPackage: invalid matrix size ({mw} × {mh}) at zoom {zoom_level} for '{table_name}'"
            )));
        }
        let tile_width = u32::try_from(tw)
            .ok()
            .filter(|&v| v > 0 && v <= MAX_TILE_DIM)
            .ok_or_else(|| DataError::Format(format!("GeoPackage: invalid tile_width ({tw}) at zoom {zoom_level} for '{table_name}'")))?;
        let tile_height = u32::try_from(th)
            .ok()
            .filter(|&v| v > 0 && v <= MAX_TILE_DIM)
            .ok_or_else(|| DataError::Format(format!("GeoPackage: invalid tile_height ({th}) at zoom {zoom_level} for '{table_name}'")))?;
        if !px.is_finite() || px <= 0.0 || !py.is_finite() || py <= 0.0 {
            return Err(DataError::Format(format!("GeoPackage: invalid pixel size ({px}, {py}) at zoom {zoom_level} for '{table_name}'")));
        }
        if u64::from(tile_width) * u64::from(tile_height) > MAX_TILE_PIXELS {
            return Err(DataError::Format(format!(
                "GeoPackage: tiles of {tile_width} × {tile_height} at zoom {zoom_level} for '{table_name}' are larger than the {MAX_TILE_PIXELS} pixels a tile is read within"
            )));
        }
        let matrix_width = mw as u64;
        let matrix_height = mh as u64;
        let full_width = matrix_width
            .checked_mul(u64::from(tile_width))
            .ok_or_else(|| DataError::Format(format!("GeoPackage: mosaic width overflow at zoom {zoom_level} for '{table_name}'")))?;
        let full_height = matrix_height
            .checked_mul(u64::from(tile_height))
            .ok_or_else(|| DataError::Format(format!("GeoPackage: mosaic height overflow at zoom {zoom_level} for '{table_name}'")))?;
        out.push(TileMatrix {
            zoom_level,
            matrix_width,
            matrix_height,
            tile_width,
            tile_height,
            pixel_x_size: px,
            pixel_y_size: py,
            full_width,
            full_height,
        });
    }
    if out.is_empty() {
        return Err(DataError::Format(format!("GeoPackage: no gpkg_tile_matrix entries for '{table_name}'")));
    }
    Ok(out)
}

fn populated_zoom_levels(conn: &Connection, table_name: &str) -> Result<HashSet<i64>> {
    let sql = format!("SELECT DISTINCT zoom_level FROM {}", quote(table_name));
    let mut st = conn.prepare(&sql).map_err(err)?;
    let rows = st.query_map([], |r| r.get::<_, i64>(0)).map_err(err)?;
    let mut zooms = HashSet::new();
    // A zoom level that isn't a whole number fails the read, rather than its tiles being left out.
    for z in rows {
        zooms.insert(z.map_err(err)?);
    }
    Ok(zooms)
}

fn read_coverage_ancillary(conn: &Connection, table_name: &str) -> Result<CoverageAncillary> {
    if !has_table(conn, "gpkg_2d_gridded_coverage_ancillary")? {
        return Err(DataError::Format("GeoPackage: missing gpkg_2d_gridded_coverage_ancillary table".into()));
    }
    let row = conn
        .query_row(
            "SELECT * FROM gpkg_2d_gridded_coverage_ancillary \
             WHERE lower(tile_matrix_set_name) = lower(?1) ORDER BY tile_matrix_set_name = ?1 DESC LIMIT 1",
            [table_name],
            |r| {
                let text = |col: &str| match r.get_ref(col) {
                    Ok(ValueRef::Text(t)) => Some(String::from_utf8_lossy(t).into_owned()),
                    _ => None,
                };
                // A number, none (null or no such column), or `Err` for text or bytes that aren't one.
                let real = |col: &str| match r.get_ref(col) {
                    Ok(ValueRef::Real(x)) => Ok(Some(x)),
                    Ok(ValueRef::Integer(i)) => Ok(Some(i as f64)),
                    Ok(ValueRef::Text(_) | ValueRef::Blob(_)) => Err(col.to_string()),
                    Ok(ValueRef::Null) | Err(_) => Ok(None),
                };
                Ok((text("datatype"), real("scale"), real("offset"), real("data_null"), text("grid_cell_encoding")))
            },
        )
        .map_err(|e| DataError::Format(format!("GeoPackage: missing coverage metadata for '{table_name}': {e}")))?;

    let datatype = match row.0.as_deref().map(str::trim) {
        Some(s) if s.eq_ignore_ascii_case("integer") => CoverageDatatype::Integer,
        Some(s) if s.eq_ignore_ascii_case("float") => CoverageDatatype::Float,
        None => CoverageDatatype::Integer,
        Some(other) => {
            return Err(DataError::Format(format!(
                "GeoPackage: unsupported coverage datatype '{other}' for '{table_name}' (expected integer or float)"
            )));
        }
    };
    let not_a_number = |col: String| DataError::Format(format!("GeoPackage: the coverage {col} of '{table_name}' isn't a number"));
    let scale = row.1.map_err(not_a_number)?.unwrap_or(1.0);
    let offset = row.2.map_err(not_a_number)?.unwrap_or(0.0);
    if !scale.is_finite() || scale == 0.0 || !offset.is_finite() {
        return Err(DataError::Format(format!("GeoPackage: invalid coverage scale/offset ({scale}, {offset}) for '{table_name}'")));
    }
    let data_null = row.3.map_err(not_a_number)?.filter(|v| v.is_finite());
    let grid_cell_encoding = row.4.unwrap_or_else(|| "grid-value-is-center".to_string());
    Ok(CoverageAncillary { datatype, scale, offset, data_null, grid_cell_encoding })
}

/// Whether any gpkg_2d_gridded_tile_ancillary row of `table_name` gives a scale or offset other
/// than 1 and 0, for a tile table with no `id` to match the rows by.
fn any_tile_scaling(conn: &Connection, table_name: &str) -> Result<bool> {
    if !has_table(conn, "gpkg_2d_gridded_tile_ancillary")? {
        return Ok(false);
    }
    conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM gpkg_2d_gridded_tile_ancillary WHERE lower(tpudt_name) = lower(?1) \
         AND (coalesce(scale, 1.0) <> 1.0 OR coalesce(offset, 0.0) <> 0.0))",
        [table_name],
        |r| r.get(0),
    )
    .map_err(err)
}

/// The per-tile scale and offset of the tiles `win` reads at `matrix`'s zoom, by tile `id`.
fn read_tile_ancillary(conn: &Connection, table_name: &str, matrix: TileMatrix, win: PixelWindow) -> Result<HashMap<i64, (f64, f64)>> {
    if !has_table(conn, "gpkg_2d_gridded_tile_ancillary")? {
        return Ok(HashMap::new());
    }
    let (c0, c1, r0, r1) = tile_range(matrix, win);
    let sql = format!(
        "SELECT a.tpudt_id, a.scale, a.offset FROM gpkg_2d_gridded_tile_ancillary a JOIN {} t ON t.id = a.tpudt_id \
         WHERE lower(a.tpudt_name) = lower(?1) AND t.zoom_level = ?2 AND t.tile_column BETWEEN ?3 AND ?4 AND t.tile_row BETWEEN ?5 AND ?6",
        quote(table_name)
    );
    let mut st = conn.prepare(&sql).map_err(err)?;
    let rows = st
        .query_map(rusqlite::params![table_name, matrix.zoom_level, c0, c1, r0, r1], |r| {
            let id: i64 = r.get(0)?;
            let scale = match r.get_ref(1) {
                Ok(ValueRef::Real(x)) => x,
                Ok(ValueRef::Integer(i)) => i as f64,
                Ok(ValueRef::Null) => 1.0,
                _ => f64::NAN,
            };
            let offset = match r.get_ref(2) {
                Ok(ValueRef::Real(x)) => x,
                Ok(ValueRef::Integer(i)) => i as f64,
                Ok(ValueRef::Null) => 0.0,
                _ => f64::NAN,
            };
            Ok((id, (scale, offset)))
        })
        .map_err(err)?;
    let mut map = HashMap::new();
    // A row that can't be read fails the read, rather than its tile being left unscaled.
    for row in rows {
        let (id, pair) = row.map_err(err)?;
        map.insert(id, pair);
    }
    Ok(map)
}

fn table_has_column(conn: &Connection, table_name: &str, column: &str) -> Result<bool> {
    let mut st = conn.prepare(&format!("PRAGMA table_info({})", quote(table_name))).map_err(err)?;
    let rows = st.query_map([], |r| r.get::<_, String>(1)).map_err(err)?;
    Ok(rows.filter_map(std::result::Result::ok).any(|name| name.eq_ignore_ascii_case(column)))
}

/// Computes the clipped pixel window `[col0, col0 + width) × [row0, row0 + height)` within
/// `matrix`'s full pixel grid covering `target` relative to `tms`.
fn pixel_window(matrix: TileMatrix, tms: Bounds, target: Bounds) -> Result<PixelWindow> {
    let eps = 1e-6;
    let raw_col0 = (target.min_x - tms.min_x) / matrix.pixel_x_size;
    let raw_col1 = (target.max_x - tms.min_x) / matrix.pixel_x_size;
    let raw_row0 = (tms.max_y - target.max_y) / matrix.pixel_y_size;
    let raw_row1 = (tms.max_y - target.min_y) / matrix.pixel_y_size;
    if ![raw_col0, raw_col1, raw_row0, raw_row1].iter().all(|v| v.is_finite()) {
        return Err(DataError::Format("GeoPackage: non-finite mosaic pixel bounds".into()));
    }
    let col0 = ((raw_col0 + eps).floor().max(0.0) as u64).min(matrix.full_width.saturating_sub(1));
    let col1 = ((raw_col1 - eps).ceil().max(0.0) as u64).clamp(col0.saturating_add(1), matrix.full_width);
    let row0 = ((raw_row0 + eps).floor().max(0.0) as u64).min(matrix.full_height.saturating_sub(1));
    let row1 = ((raw_row1 - eps).ceil().max(0.0) as u64).clamp(row0.saturating_add(1), matrix.full_height);
    let width = col1.saturating_sub(col0);
    let height = row1.saturating_sub(row0);
    if width == 0 || height == 0 {
        return Err(DataError::Format("GeoPackage: empty mosaic bounds".into()));
    }
    Ok(PixelWindow { col0, row0, width, height })
}

/// The error for a table with no tile in the area read: an empty raster isn't a result.
fn no_tile_in_area(table_name: &str, matrix: TileMatrix) -> DataError {
    DataError::Format(format!("GeoPackage: no tile of '{table_name}' lies in the area read at zoom {}", matrix.zoom_level))
}

/// How many tiles at `matrix`'s zoom lie within the matrix but outside the tiles `win` reads.
/// One count query over the zoom level's tiles: a long step on a large pyramid that doesn't look
/// at Cancel until it ends (the mosaic after it does, between tiles).
fn tiles_outside(conn: &Connection, table_name: &str, matrix: TileMatrix, win: PixelWindow) -> Result<u64> {
    let (c0, c1, r0, r1) = tile_range(matrix, win);
    let last = |n: u64| n.saturating_sub(1).min(i64::MAX as u64) as i64;
    let sql = format!(
        "SELECT count(*) FROM {} WHERE zoom_level = ?1 AND tile_column BETWEEN 0 AND ?2 AND tile_row BETWEEN 0 AND ?3 \
         AND NOT (tile_column BETWEEN ?4 AND ?5 AND tile_row BETWEEN ?6 AND ?7)",
        quote(table_name)
    );
    let n: i64 = conn
        .query_row(&sql, rusqlite::params![matrix.zoom_level, last(matrix.matrix_width), last(matrix.matrix_height), c0, c1, r0, r1], |r| {
            r.get(0)
        })
        .map_err(err)?;
    Ok(u64::try_from(n).unwrap_or(0))
}

fn tile_range(matrix: TileMatrix, win: PixelWindow) -> (i64, i64, i64, i64) {
    let tw = u64::from(matrix.tile_width);
    let th = u64::from(matrix.tile_height);
    let col_min = win.col0 / tw;
    let col_max = win.col0.saturating_add(win.width).saturating_sub(1) / tw;
    let row_min = win.row0 / th;
    let row_max = win.row0.saturating_add(win.height).saturating_sub(1) / th;
    (
        col_min.min(i64::MAX as u64) as i64,
        col_max.min(i64::MAX as u64) as i64,
        row_min.min(i64::MAX as u64) as i64,
        row_max.min(i64::MAX as u64) as i64,
    )
}

fn tile_overlap(gx0: u64, gy0: u64, tw: u32, th: u32, win: PixelWindow) -> Option<(u64, u64, u64, u64)> {
    let gx1 = gx0.checked_add(u64::from(tw))?;
    let gy1 = gy0.checked_add(u64::from(th))?;
    let win_x1 = win.col0.checked_add(win.width)?;
    let win_y1 = win.row0.checked_add(win.height)?;
    let ix0 = gx0.max(win.col0);
    let ix1 = gx1.min(win_x1);
    let iy0 = gy0.max(win.row0);
    let iy1 = gy1.min(win_y1);
    (ix0 < ix1 && iy0 < iy1).then_some((ix0 - gx0, ix1 - gx0, iy0 - gy0, iy1 - gy0))
}

fn is_webp(blob: &[u8]) -> bool {
    blob.len() >= 12 && blob.get(0..4) == Some(b"RIFF") && blob.get(8..12) == Some(b"WEBP")
}

fn image_limits(tile_width: u32, tile_height: u32) -> image::Limits {
    let mut limits = image::Limits::default();
    limits.max_image_width = Some(tile_width);
    limits.max_image_height = Some(tile_height);
    let max_alloc = u64::from(tile_width).saturating_mul(u64::from(tile_height)).saturating_mul(16).max(1 << 20);
    limits.max_alloc = Some(max_alloc);
    limits
}

fn tiff_limits(tile_width: u32, tile_height: u32) -> tiff::decoder::Limits {
    let mut limits = tiff::decoder::Limits::default();
    let max_mem =
        usize::try_from(u64::from(tile_width).saturating_mul(u64::from(tile_height)).saturating_mul(16).max(1 << 20)).unwrap_or(usize::MAX);
    limits.decoding_buffer_size = max_mem;
    limits.intermediate_buffer_size = max_mem;
    limits.ifd_value_size = 1 << 20;
    limits
}

fn decode_rgba_tile(blob: &[u8], expected_w: u32, expected_h: u32, limits: &image::Limits) -> Option<image::RgbaImage> {
    let mut reader = image::ImageReader::new(Cursor::new(blob)).with_guessed_format().ok()?;
    reader.format()?;
    reader.limits(limits.clone());
    let img = reader.decode().ok()?;
    if img.width() != expected_w || img.height() != expected_h {
        return None;
    }
    Some(img.into_rgba8())
}

fn decode_integer_coverage_tile(blob: &[u8], expected_w: u32, expected_h: u32, limits: &image::Limits) -> Option<Vec<u16>> {
    let mut reader = image::ImageReader::new(Cursor::new(blob)).with_guessed_format().ok()?;
    if reader.format() != Some(image::ImageFormat::Png) {
        return None;
    }
    reader.limits(limits.clone());
    let img = reader.decode().ok()?;
    if img.width() != expected_w || img.height() != expected_h {
        return None;
    }
    match img {
        image::DynamicImage::ImageLuma16(l) => Some(l.into_raw()),
        image::DynamicImage::ImageLuma8(l) => Some(l.into_raw().into_iter().map(u16::from).collect()),
        _ => None,
    }
}

fn decode_float_coverage_tile(blob: &[u8], expected_w: u32, expected_h: u32, limits: &tiff::decoder::Limits) -> Result<Option<Vec<f64>>> {
    let Ok(dec) = tiff::decoder::Decoder::new(Cursor::new(blob)) else { return Ok(None) };
    let mut dec = dec.with_limits(limits.clone());
    let Ok((w, h)) = dec.dimensions() else { return Ok(None) };
    if w != expected_w || h != expected_h {
        return Ok(None);
    }
    let Ok(colortype) = dec.colortype() else { return Ok(None) };
    if !matches!(colortype, tiff::ColorType::Gray(_)) {
        return Ok(None);
    }
    let Some(expected) = (w as usize).checked_mul(h as usize) else { return Ok(None) };
    super::geotiff::refuse_oversized_webp_chunks(&mut dec, limits.intermediate_buffer_size)?;
    let Ok(decoded) = dec.read_image() else { return Ok(None) };
    let out: Vec<f64> = match decoded {
        tiff::decoder::DecodingResult::F32(v) => v.into_iter().map(f64::from).collect(),
        tiff::decoder::DecodingResult::F64(v) => v,
        tiff::decoder::DecodingResult::U16(v) => v.into_iter().map(f64::from).collect(),
        tiff::decoder::DecodingResult::I16(v) => v.into_iter().map(f64::from).collect(),
        tiff::decoder::DecodingResult::U8(v) => v.into_iter().map(f64::from).collect(),
        tiff::decoder::DecodingResult::I8(v) => v.into_iter().map(f64::from).collect(),
        tiff::decoder::DecodingResult::U32(v) => v.into_iter().map(f64::from).collect(),
        tiff::decoder::DecodingResult::I32(v) => v.into_iter().map(f64::from).collect(),
        _ => return Ok(None),
    };
    Ok((out.len() == expected).then_some(out))
}

fn err(e: rusqlite::Error) -> DataError {
    DataError::Format(format!("GeoPackage: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::raster::Crs;

    fn create_gpkg_schema(conn: &Connection) {
        conn.execute_batch(
            "CREATE TABLE gpkg_spatial_ref_sys (
                srs_name TEXT NOT NULL,
                srs_id INTEGER NOT NULL PRIMARY KEY,
                organization TEXT NOT NULL,
                organization_coordsys_id INTEGER NOT NULL,
                definition TEXT NOT NULL,
                description TEXT
            );
            INSERT INTO gpkg_spatial_ref_sys VALUES
                ('WGS 84', 4326, 'EPSG', 4326, 'GEOGCS[\"WGS 84\"]', NULL),
                ('WGS 84 / Pseudo-Mercator', 3857, 'EPSG', 3857, 'PROJCS[\"WGS 84 / Pseudo-Mercator\"]', NULL);
            CREATE TABLE gpkg_contents (
                table_name TEXT NOT NULL PRIMARY KEY,
                data_type TEXT NOT NULL,
                identifier TEXT,
                description TEXT DEFAULT '',
                last_change DATETIME NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now')),
                min_x DOUBLE,
                min_y DOUBLE,
                max_x DOUBLE,
                max_y DOUBLE,
                srs_id INTEGER
            );
            CREATE TABLE gpkg_tile_matrix_set (
                table_name TEXT NOT NULL PRIMARY KEY,
                srs_id INTEGER NOT NULL,
                min_x DOUBLE NOT NULL,
                min_y DOUBLE NOT NULL,
                max_x DOUBLE NOT NULL,
                max_y DOUBLE NOT NULL
            );
            CREATE TABLE gpkg_tile_matrix (
                table_name TEXT NOT NULL,
                zoom_level INTEGER NOT NULL,
                matrix_width INTEGER NOT NULL,
                matrix_height INTEGER NOT NULL,
                tile_width INTEGER NOT NULL,
                tile_height INTEGER NOT NULL,
                pixel_x_size DOUBLE NOT NULL,
                pixel_y_size DOUBLE NOT NULL,
                PRIMARY KEY (table_name, zoom_level)
            );",
        )
        .unwrap();
    }

    fn png_rgba(w: u32, h: u32, pixel: [u8; 4]) -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(w, h, image::Rgba(pixel));
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageRgba8(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn png_u16(w: u32, h: u32, pixels: &[u16]) -> Vec<u8> {
        let img = image::ImageBuffer::<image::Luma<u16>, Vec<u16>>::from_raw(w, h, pixels.to_vec()).unwrap();
        let mut out = Cursor::new(Vec::new());
        image::DynamicImage::ImageLuma16(img).write_to(&mut out, image::ImageFormat::Png).unwrap();
        out.into_inner()
    }

    fn tiff_f32(w: u32, h: u32, pixels: &[f32]) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        let mut enc = tiff::encoder::TiffEncoder::new(&mut out).unwrap();
        enc.write_image::<tiff::encoder::colortype::Gray32Float>(w, h, pixels).unwrap();
        out.into_inner()
    }

    fn write_tiles_gpkg(path: &Path) {
        let conn = Connection::open(path).unwrap();
        create_gpkg_schema(&conn);
        conn.execute_batch(
            "INSERT INTO gpkg_contents (table_name, data_type, identifier, min_x, min_y, max_x, max_y, srs_id)
                VALUES ('imagery', 'tiles', 'imagery', 0.0, 0.0, 800.0, 800.0, 3857);
             INSERT INTO gpkg_tile_matrix_set VALUES ('imagery', 3857, 0.0, 0.0, 800.0, 800.0);
             INSERT INTO gpkg_tile_matrix VALUES
                ('imagery', 0, 1, 1, 4, 4, 200.0, 200.0),
                ('imagery', 1, 2, 2, 4, 4, 100.0, 100.0);
             CREATE TABLE imagery (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                zoom_level INTEGER NOT NULL,
                tile_column INTEGER NOT NULL,
                tile_row INTEGER NOT NULL,
                tile_data BLOB NOT NULL
             );",
        )
        .unwrap();
        // Zoom 0: single 4x4 green tile.
        let z0 = png_rgba(4, 4, [10, 200, 30, 255]);
        conn.execute("INSERT INTO imagery (zoom_level, tile_column, tile_row, tile_data) VALUES (0, 0, 0, ?1)", [z0]).unwrap();
        // Zoom 1: 2x2 grid of 4x4 tiles, leaving (1, 1) missing (transparent).
        let tl = png_rgba(4, 4, [255, 0, 0, 255]);
        let tr = png_rgba(4, 4, [0, 255, 0, 255]);
        let bl = png_rgba(4, 4, [0, 0, 255, 255]);
        conn.execute("INSERT INTO imagery (zoom_level, tile_column, tile_row, tile_data) VALUES (1, 0, 0, ?1)", [tl]).unwrap();
        conn.execute("INSERT INTO imagery (zoom_level, tile_column, tile_row, tile_data) VALUES (1, 1, 0, ?1)", [tr]).unwrap();
        conn.execute("INSERT INTO imagery (zoom_level, tile_column, tile_row, tile_data) VALUES (1, 0, 1, ?1)", [bl]).unwrap();
    }

    #[test]
    fn reads_tiles_mosaic_and_leaves_missing_tile_transparent() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiles.gpkg");
        write_tiles_gpkg(&path);

        let tables = list_tables(&path).unwrap();
        assert_eq!(tables.len(), 1);
        assert_eq!(tables[0].table_name, "imagery");
        assert_eq!(tables[0].data_type, RasterDataType::Tiles);

        let r = read_path(&path, Some("imagery")).unwrap();
        assert_eq!((r.width, r.height, r.band_count()), (8, 8, 4));
        assert_eq!(r.crs, Crs::WebMercator);
        assert_eq!(r.transform, GeoTransform { origin_x: 0.0, origin_y: 800.0, pixel_width: 100.0, pixel_height: -100.0 });
        assert_eq!(r.color, ColorHint::Rgb { alpha: true });
        assert_eq!(r.overview, None);
        assert!(r.lost.is_empty(), "clean input should have no notices: {:?}", r.lost);

        // Top-left tile (0,0) -> red
        assert_eq!(
            (r.value(0, 1, 1), r.value(1, 1, 1), r.value(2, 1, 1), r.value(3, 1, 1)),
            (Some(255.0), Some(0.0), Some(0.0), Some(255.0))
        );
        // Top-right tile (1,0) -> green
        assert_eq!(
            (r.value(0, 5, 1), r.value(1, 5, 1), r.value(2, 5, 1), r.value(3, 5, 1)),
            (Some(0.0), Some(255.0), Some(0.0), Some(255.0))
        );
        // Bottom-left tile (0,1) -> blue
        assert_eq!(
            (r.value(0, 1, 5), r.value(1, 1, 5), r.value(2, 1, 5), r.value(3, 1, 5)),
            (Some(0.0), Some(0.0), Some(255.0), Some(255.0))
        );
        // Missing bottom-right tile (1,1) -> transparent (alpha 0)
        assert_eq!(r.value(3, 5, 5), Some(0.0));
    }

    #[test]
    fn falls_back_to_coarser_zoom_with_overview_loss_notice() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("tiles_budget.gpkg");
        write_tiles_gpkg(&path);

        // Zoom 1 needs 8*8*4 = 256 samples; zoom 0 needs 4*4*4 = 64 samples.
        let r = read_path_limited(&path, Some("imagery"), 100).unwrap();
        assert_eq!((r.width, r.height, r.band_count()), (4, 4, 4));
        assert_eq!(r.transform, GeoTransform { origin_x: 0.0, origin_y: 800.0, pixel_width: 200.0, pixel_height: -200.0 });
        assert_eq!(r.overview, Some((8, 8)));
        assert_eq!(r.value(1, 0, 0), Some(200.0));
        let overview_notes: Vec<_> = r.lost.iter().filter(|n| n.loss == Some(LossCode::ApproximatedOverview)).collect();
        assert_eq!(overview_notes.len(), 1, "{:?}", r.lost);
    }

    #[test]
    fn reads_integer_gridded_coverage_with_scale_offset_and_nodata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("int_cov.gpkg");
        let conn = Connection::open(&path).unwrap();
        create_gpkg_schema(&conn);
        conn.execute_batch(
            "CREATE TABLE gpkg_2d_gridded_coverage_ancillary (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tile_matrix_set_name TEXT NOT NULL UNIQUE,
                datatype TEXT NOT NULL DEFAULT 'integer',
                scale REAL NOT NULL DEFAULT 1.0,
                offset REAL NOT NULL DEFAULT 0.0,
                precision REAL DEFAULT 1.0,
                data_null REAL,
                grid_cell_encoding TEXT DEFAULT 'grid-value-is-center'
             );
             CREATE TABLE gpkg_2d_gridded_tile_ancillary (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tpudt_name TEXT NOT NULL,
                tpudt_id INTEGER NOT NULL,
                scale REAL NOT NULL DEFAULT 1.0,
                offset REAL NOT NULL DEFAULT 0.0,
                min REAL,
                max REAL,
                mean REAL,
                std_dev REAL
             );
             INSERT INTO gpkg_contents (table_name, data_type, identifier, min_x, min_y, max_x, max_y, srs_id)
                VALUES ('dem_int', '2d-gridded-coverage', 'dem_int', 0.0, 0.0, 40.0, 40.0, 3857);
             INSERT INTO gpkg_tile_matrix_set VALUES ('dem_int', 3857, 0.0, 0.0, 40.0, 40.0);
             INSERT INTO gpkg_tile_matrix VALUES ('dem_int', 0, 1, 1, 4, 4, 10.0, 10.0);
             INSERT INTO gpkg_2d_gridded_coverage_ancillary (tile_matrix_set_name, datatype, scale, offset, precision, data_null, grid_cell_encoding)
                VALUES ('dem_int', 'integer', 0.5, 10.0, 1.0, 65535.0, 'grid-value-is-area');
             CREATE TABLE dem_int (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                zoom_level INTEGER NOT NULL,
                tile_column INTEGER NOT NULL,
                tile_row INTEGER NOT NULL,
                tile_data BLOB NOT NULL
             );",
        )
        .unwrap();
        let mut pixels = vec![100u16; 16];
        pixels[0] = 200; // (200 * 2.0 + 5.0) * 0.5 + 10.0 = 405 * 0.5 + 10 = 212.5
        pixels[5] = 65535; // data_null -> NoData
        let tile = png_u16(4, 4, &pixels);
        conn.execute("INSERT INTO dem_int (id, zoom_level, tile_column, tile_row, tile_data) VALUES (7, 0, 0, 0, ?1)", [tile]).unwrap();
        conn.execute(
            "INSERT INTO gpkg_2d_gridded_tile_ancillary (tpudt_name, tpudt_id, scale, offset) VALUES ('dem_int', 7, 2.0, 5.0)",
            [],
        )
        .unwrap();
        drop(conn);

        let r = read_path(&path, Some("dem_int")).unwrap();
        assert_eq!((r.width, r.height, r.band_count()), (4, 4, 1));
        assert_eq!(r.data_type, "Float32");
        assert!(r.in_physical_units);
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        assert_eq!(r.value(0, 0, 0), Some(212.5));
        assert_eq!(r.value(0, 1, 0), Some(112.5)); // (100 * 2 + 5) * 0.5 + 10 = 112.5
        assert_eq!(r.value(0, 1, 1), None); // data_null -> NoData
    }

    #[test]
    fn reads_float_gridded_coverage_tiff_and_nodata() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("float_cov.gpkg");
        let conn = Connection::open(&path).unwrap();
        create_gpkg_schema(&conn);
        conn.execute_batch(
            "CREATE TABLE gpkg_2d_gridded_coverage_ancillary (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                tile_matrix_set_name TEXT NOT NULL UNIQUE,
                datatype TEXT NOT NULL DEFAULT 'float',
                scale REAL NOT NULL DEFAULT 1.0,
                offset REAL NOT NULL DEFAULT 0.0,
                precision REAL DEFAULT 1.0,
                data_null REAL,
                grid_cell_encoding TEXT DEFAULT 'grid-value-is-center'
             );
             INSERT INTO gpkg_contents (table_name, data_type, identifier, min_x, min_y, max_x, max_y, srs_id)
                VALUES ('relevo', '2d-gridded-coverage', 'relevo', 100.0, 200.0, 140.0, 240.0, 3857);
             INSERT INTO gpkg_tile_matrix_set VALUES ('relevo', 3857, 100.0, 200.0, 140.0, 240.0);
             INSERT INTO gpkg_tile_matrix VALUES ('relevo', 0, 1, 1, 4, 4, 10.0, 10.0);
             INSERT INTO gpkg_2d_gridded_coverage_ancillary (tile_matrix_set_name, datatype, scale, offset, precision, data_null, grid_cell_encoding)
                VALUES ('relevo', 'float', 1.0, 0.0, 1.0, -9999.0, 'grid-value-is-center');
             CREATE TABLE relevo (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                zoom_level INTEGER NOT NULL,
                tile_column INTEGER NOT NULL,
                tile_row INTEGER NOT NULL,
                tile_data BLOB NOT NULL
             );",
        )
        .unwrap();
        let mut pixels = vec![123.45f32; 16];
        pixels[3] = -9999.0;
        pixels[10] = 884.25;
        let tile = tiff_f32(4, 4, &pixels);
        conn.execute("INSERT INTO relevo (zoom_level, tile_column, tile_row, tile_data) VALUES (0, 0, 0, ?1)", [tile]).unwrap();
        drop(conn);

        let r = read_path(&path, Some("relevo")).unwrap();
        assert_eq!((r.width, r.height, r.band_count()), (4, 4, 1));
        assert_eq!(r.nodata, Some(-9999.0));
        assert_eq!(r.crs, Crs::WebMercator);
        assert_eq!(r.transform, GeoTransform { origin_x: 100.0, origin_y: 240.0, pixel_width: 10.0, pixel_height: -10.0 });
        assert!(r.lost.is_empty(), "{:?}", r.lost);
        assert_eq!(r.value(0, 0, 0), Some(123.45));
        assert_eq!(r.value(0, 3, 0), None);
        assert_eq!(r.value(0, 2, 2), Some(884.25));
    }

    #[test]
    fn hostile_metadata_is_refused_and_corrupt_tile_is_counted() {
        let dir = tempfile::tempdir().unwrap();

        // 1. tile_width = 0 -> error
        let zero_tw = dir.path().join("zero_tw.gpkg");
        {
            let conn = Connection::open(&zero_tw).unwrap();
            create_gpkg_schema(&conn);
            conn.execute_batch(
                "INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('bad', 'tiles', 3857);
                 INSERT INTO gpkg_tile_matrix_set VALUES ('bad', 3857, 0.0, 0.0, 100.0, 100.0);
                 INSERT INTO gpkg_tile_matrix VALUES ('bad', 0, 1, 1, 0, 4, 25.0, 25.0);
                 CREATE TABLE bad (id INTEGER PRIMARY KEY, zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);",
            )
            .unwrap();
        }
        assert!(read_path(&zero_tw, Some("bad")).is_err_and(|e| e.to_string().contains("tile_width")));

        // 2. negative pixel size -> error
        let neg_px = dir.path().join("neg_px.gpkg");
        {
            let conn = Connection::open(&neg_px).unwrap();
            create_gpkg_schema(&conn);
            conn.execute_batch(
                "INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('bad', 'tiles', 3857);
                 INSERT INTO gpkg_tile_matrix_set VALUES ('bad', 3857, 0.0, 0.0, 100.0, 100.0);
                 INSERT INTO gpkg_tile_matrix VALUES ('bad', 0, 1, 1, 4, 4, -25.0, 25.0);
                 CREATE TABLE bad (id INTEGER PRIMARY KEY, zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);",
            )
            .unwrap();
        }
        assert!(read_path(&neg_px, Some("bad")).is_err_and(|e| e.to_string().contains("pixel size")));

        // 3. corrupt PNG blob -> skipped and counted in one DroppedValue notice
        let corrupt = dir.path().join("corrupt.gpkg");
        write_tiles_gpkg(&corrupt);
        {
            let conn = Connection::open(&corrupt).unwrap();
            conn.execute(
                "INSERT INTO imagery (zoom_level, tile_column, tile_row, tile_data) VALUES (1, 1, 1, ?1)",
                [b"not a valid png blob".as_slice()],
            )
            .unwrap();
        }
        let r = read_path(&corrupt, Some("imagery")).unwrap();
        assert_eq!(r.value(0, 0, 0), Some(255.0)); // valid tile still read
        assert_eq!(r.value(3, 5, 5), Some(0.0)); // corrupt tile left transparent
        let dropped: Vec<_> = r.lost.iter().filter(|n| n.loss == Some(LossCode::DroppedValue)).collect();
        assert_eq!(dropped.len(), 1, "{:?}", r.lost);
        assert!(dropped[0].text.contains("1 tile(s)"), "{:?}", dropped[0]);

        // 4. WebP-only tile table is refused as unsupported; mixed WebP + PNG skips WebP with one notice.
        let webp_only = dir.path().join("webp.gpkg");
        {
            let conn = Connection::open(&webp_only).unwrap();
            create_gpkg_schema(&conn);
            conn.execute_batch(
                "INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('w', 'tiles', 3857);
                 INSERT INTO gpkg_tile_matrix_set VALUES ('w', 3857, 0.0, 0.0, 40.0, 40.0);
                 INSERT INTO gpkg_tile_matrix VALUES ('w', 0, 1, 1, 4, 4, 10.0, 10.0);
                 CREATE TABLE w (id INTEGER PRIMARY KEY, zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);",
            )
            .unwrap();
            conn.execute(
                "INSERT INTO w (zoom_level, tile_column, tile_row, tile_data) VALUES (0, 0, 0, ?1)",
                [b"RIFF\x10\0\0\0WEBPVP8 ".as_slice()],
            )
            .unwrap();
        }
        assert!(read_path(&webp_only, Some("w")).is_err_and(|e| e.to_string().contains("WebP")));
    }

    /// An integer coverage of one 4 × 4 tile of `pixels`, scaled by `scale`; with `tile_scale`,
    /// a gpkg_2d_gridded_tile_ancillary row for it, and a tile table with an `id` when `with_id`.
    fn write_int_coverage(path: &Path, pixels: &[u16], scale: f64, tile_scale: Option<f64>, with_id: bool) {
        let conn = Connection::open(path).unwrap();
        create_gpkg_schema(&conn);
        let id = if with_id { "id INTEGER PRIMARY KEY AUTOINCREMENT," } else { "" };
        conn.execute_batch(&format!(
            "CREATE TABLE gpkg_2d_gridded_coverage_ancillary (
                id INTEGER PRIMARY KEY AUTOINCREMENT, tile_matrix_set_name TEXT NOT NULL UNIQUE,
                datatype TEXT NOT NULL DEFAULT 'integer', scale REAL NOT NULL DEFAULT 1.0,
                offset REAL NOT NULL DEFAULT 0.0, precision REAL DEFAULT 1.0, data_null REAL,
                grid_cell_encoding TEXT DEFAULT 'grid-value-is-center');
             CREATE TABLE gpkg_2d_gridded_tile_ancillary (
                id INTEGER PRIMARY KEY AUTOINCREMENT, tpudt_name TEXT NOT NULL, tpudt_id INTEGER NOT NULL,
                scale REAL NOT NULL DEFAULT 1.0, offset REAL NOT NULL DEFAULT 0.0);
             INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('c', '2d-gridded-coverage', 3857);
             INSERT INTO gpkg_tile_matrix_set VALUES ('c', 3857, 0.0, 0.0, 40.0, 40.0);
             INSERT INTO gpkg_tile_matrix VALUES ('c', 0, 1, 1, 4, 4, 10.0, 10.0);
             INSERT INTO gpkg_2d_gridded_coverage_ancillary (tile_matrix_set_name, scale) VALUES ('c', {scale});
             CREATE TABLE c ({id} zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);"
        ))
        .unwrap();
        conn.execute("INSERT INTO c (zoom_level, tile_column, tile_row, tile_data) VALUES (0, 0, 0, ?1)", [png_u16(4, 4, pixels)]).unwrap();
        if let Some(t) = tile_scale {
            conn.execute("INSERT INTO gpkg_2d_gridded_tile_ancillary (tpudt_name, tpudt_id, scale) VALUES ('c', 1, ?1)", [t]).unwrap();
        }
    }

    #[test]
    fn tiles_too_large_to_decode_are_refused() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("huge.gpkg");
        let conn = Connection::open(&path).unwrap();
        create_gpkg_schema(&conn);
        conn.execute_batch(
            "INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('huge', 'tiles', 3857);
             INSERT INTO gpkg_tile_matrix_set VALUES ('huge', 3857, 0.0, 0.0, 100.0, 100.0);
             INSERT INTO gpkg_tile_matrix VALUES ('huge', 0, 1, 1, 65536, 65536, 0.001, 0.001);
             CREATE TABLE huge (id INTEGER PRIMARY KEY, zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);",
        )
        .unwrap();
        drop(conn);
        assert!(read_path(&path, Some("huge")).is_err_and(|e| e.to_string().contains("larger than")));
    }

    #[test]
    fn a_catalog_without_an_identifier_column_still_lists_its_rasters() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("legacy.gpkg");
        let conn = Connection::open(&path).unwrap();
        conn.execute_batch("CREATE TABLE gpkg_contents(table_name TEXT, data_type TEXT); INSERT INTO gpkg_contents VALUES ('t', 'tiles');")
            .unwrap();
        drop(conn);
        let tables = list_tables(&path).unwrap();
        assert_eq!((tables.len(), tables[0].identifier.clone()), (1, None));
    }

    #[test]
    fn a_table_whose_every_tile_is_broken_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let tiles = dir.path().join("broken_tiles.gpkg");
        write_tiles_gpkg(&tiles);
        let conn = Connection::open(&tiles).unwrap();
        conn.execute("UPDATE imagery SET tile_data = X'00010203'", []).unwrap();
        drop(conn);
        assert!(read_path(&tiles, Some("imagery")).is_err_and(|e| e.to_string().contains("could be read")));

        let coverage = dir.path().join("broken_cov.gpkg");
        write_int_coverage(&coverage, &[1; 16], 1.0, None, true);
        let conn = Connection::open(&coverage).unwrap();
        conn.execute("UPDATE c SET tile_data = X'00010203'", []).unwrap();
        drop(conn);
        assert!(read_path(&coverage, Some("c")).is_err_and(|e| e.to_string().contains("could be read")));
    }

    #[test]
    fn per_tile_scaling_without_a_tile_id_is_said() {
        let dir = tempfile::tempdir().unwrap();
        let lossy = dir.path().join("no_id.gpkg");
        write_int_coverage(&lossy, &[4; 16], 1.0, Some(2.0), false);
        let r = read_path(&lossy, Some("c")).unwrap();
        assert_eq!(r.value(0, 0, 0), Some(4.0));
        assert!(!r.in_physical_units);
        assert!(r.lost.iter().any(|n| n.loss == Some(LossCode::DroppedValue) && n.text.contains("per-tile")), "{:?}", r.lost);

        let clean = dir.path().join("with_id.gpkg");
        write_int_coverage(&clean, &[4; 16], 1.0, Some(2.0), true);
        let r = read_path(&clean, Some("c")).unwrap();
        assert_eq!(r.value(0, 0, 0), Some(8.0));
        assert!(r.lost.is_empty(), "{:?}", r.lost);
    }

    #[test]
    fn unusable_coverage_scaling_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        // Every value past the range of 32-bit floats once scaled: no value is left.
        let huge = dir.path().join("huge_scale.gpkg");
        write_int_coverage(&huge, &[1; 16], 1e39, None, true);
        assert!(read_path(&huge, Some("c")).is_err_and(|e| e.to_string().contains("all 16 value(s)")));
        // A scale stored as text that isn't a number.
        let text = dir.path().join("text_scale.gpkg");
        write_int_coverage(&text, &[1; 16], 1.0, None, true);
        let conn = Connection::open(&text).unwrap();
        conn.execute("UPDATE gpkg_2d_gridded_coverage_ancillary SET scale = '2x'", []).unwrap();
        drop(conn);
        assert!(read_path(&text, Some("c")).is_err_and(|e| e.to_string().contains("scale")));
        // A NoData value stored as text that isn't a number.
        let null = dir.path().join("text_null.gpkg");
        write_int_coverage(&null, &[1; 16], 1.0, None, true);
        let conn = Connection::open(&null).unwrap();
        conn.execute("UPDATE gpkg_2d_gridded_coverage_ancillary SET data_null = 'none'", []).unwrap();
        drop(conn);
        assert!(read_path(&null, Some("c")).is_err_and(|e| e.to_string().contains("data_null")));
    }

    #[test]
    fn scaled_values_32_bit_floats_round_are_counted() {
        let dir = tempfile::tempdir().unwrap();
        let lossy = dir.path().join("tenths.gpkg");
        write_int_coverage(&lossy, &[1; 16], 0.1, None, true);
        assert_eq!(read_path(&lossy, Some("c")).unwrap().rounded, vec![16]);

        let exact = dir.path().join("halves.gpkg");
        write_int_coverage(&exact, &[1; 16], 0.5, None, true);
        assert!(read_path(&exact, Some("c")).unwrap().rounded.is_empty());
    }

    #[test]
    fn clips_tile_mosaic_to_gpkg_contents_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("clipped.gpkg");
        write_tiles_gpkg(&path);
        {
            let conn = Connection::open(&path).unwrap();
            // Clip to top-right quadrant [400, 800] x [400, 800] (tile (1, 0), green).
            conn.execute(
                "UPDATE gpkg_contents SET min_x = 400.0, min_y = 400.0, max_x = 800.0, max_y = 800.0 WHERE table_name = 'imagery'",
                [],
            )
            .unwrap();
        }
        let r = read_path(&path, Some("imagery")).unwrap();
        assert_eq!((r.width, r.height, r.band_count()), (4, 4, 4));
        assert_eq!(r.transform, GeoTransform { origin_x: 400.0, origin_y: 800.0, pixel_width: 100.0, pixel_height: -100.0 });
        assert_eq!(
            (r.value(0, 0, 0), r.value(1, 0, 0), r.value(2, 0, 0), r.value(3, 0, 0)),
            (Some(0.0), Some(255.0), Some(0.0), Some(255.0))
        );
        // The two other stored tiles at zoom 1 lie outside the extent: counted.
        let texts: Vec<&str> = r.lost.texts().collect();
        assert_eq!(texts.len(), 1, "{texts:?}");
        assert!(texts[0].contains("2 tile(s)") && r.lost.iter().all(|n| n.loss == Some(LossCode::DroppedValue)), "{texts:?}");
    }

    #[test]
    fn tiles_at_a_zoom_with_no_matrix_are_said() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("unplaced.gpkg");
        write_tiles_gpkg(&path);
        let conn = Connection::open(&path).unwrap();
        conn.execute(
            "INSERT INTO imagery (zoom_level, tile_column, tile_row, tile_data) VALUES (5, 0, 0, ?1)",
            [png_rgba(4, 4, [1, 2, 3, 255])],
        )
        .unwrap();
        drop(conn);
        let r = read_path(&path, Some("imagery")).unwrap();
        assert!(r.lost.iter().any(|n| n.loss == Some(LossCode::DroppedValue) && n.text.contains("(5)")), "{:?}", r.lost);
    }

    #[test]
    fn a_table_with_no_tile_in_the_area_read_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("empty_corner.gpkg");
        write_tiles_gpkg(&path);
        let conn = Connection::open(&path).unwrap();
        // The bottom-right quadrant, where zoom 1 has no tile.
        conn.execute("UPDATE gpkg_contents SET min_x = 400.0, min_y = 0.0, max_x = 800.0, max_y = 400.0", []).unwrap();
        drop(conn);
        assert!(read_path(&path, Some("imagery")).is_err_and(|e| e.to_string().contains("no tile")));
    }

    #[test]
    fn a_float_coverage_is_read_unscaled_and_says_so() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("float_scaled.gpkg");
        let conn = Connection::open(&path).unwrap();
        create_gpkg_schema(&conn);
        conn.execute_batch(
            "CREATE TABLE gpkg_2d_gridded_coverage_ancillary (id INTEGER PRIMARY KEY, tile_matrix_set_name TEXT, datatype TEXT,
                scale REAL, offset REAL, data_null REAL, grid_cell_encoding TEXT);
             INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('f', '2d-gridded-coverage', 3857);
             INSERT INTO gpkg_tile_matrix_set VALUES ('f', 3857, 0.0, 0.0, 40.0, 40.0);
             INSERT INTO gpkg_tile_matrix VALUES ('f', 0, 1, 1, 4, 4, 10.0, 10.0);
             INSERT INTO gpkg_2d_gridded_coverage_ancillary (tile_matrix_set_name, datatype, scale, offset, data_null) VALUES ('f', 'float', 2.0, 0.0, -9999.0);
             CREATE TABLE f (id INTEGER PRIMARY KEY, zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);",
        )
        .unwrap();
        conn.execute("INSERT INTO f (zoom_level, tile_column, tile_row, tile_data) VALUES (0, 0, 0, ?1)", [tiff_f32(4, 4, &[1.5; 16])])
            .unwrap();
        drop(conn);
        let r = read_path(&path, Some("f")).unwrap();
        assert_eq!((r.value(0, 0, 0), r.nodata, r.in_physical_units), (Some(1.5), Some(-9999.0), false));
        assert!(r.lost.iter().any(|n| n.loss == Some(LossCode::DroppedValue) && n.text.contains("weren't applied")), "{:?}", r.lost);
    }

    /// A 16 × 16 grayscale TIFF whose only strip is a WebP image declaring a 65,535 × 65,535
    /// canvas.
    fn webp_frame_tile() -> Vec<u8> {
        let entries: [(u16, u16, u32); 9] = [
            (256, 3, 16),    // ImageWidth
            (257, 3, 16),    // ImageLength
            (258, 3, 8),     // BitsPerSample
            (259, 3, 50001), // Compression: WebP
            (262, 3, 1),     // PhotometricInterpretation: BlackIsZero
            (273, 4, 128),   // StripOffsets
            (277, 3, 1),     // SamplesPerPixel
            (278, 3, 16),    // RowsPerStrip: one strip
            (279, 4, 48),    // StripByteCounts
        ];
        let mut file = b"II*\0".to_vec();
        file.extend(8u32.to_le_bytes());
        file.extend((entries.len() as u16).to_le_bytes());
        for (tag, kind, value) in entries {
            file.extend(tag.to_le_bytes());
            file.extend(kind.to_le_bytes());
            file.extend(1u32.to_le_bytes());
            file.extend(if kind == 3 { u32::from(value as u16) } else { value }.to_le_bytes());
        }
        file.extend(0u32.to_le_bytes());
        file.resize(128, 0);
        let mut webp = b"RIFF\0\0\0\0WEBPVP8X".to_vec();
        webp.extend(10u32.to_le_bytes());
        webp.extend([0u8; 4]);
        for _ in 0..2 {
            webp.extend_from_slice(&65_534u32.to_le_bytes()[..3]);
        }
        webp.extend(b"VP8 ");
        webp.extend(10u32.to_le_bytes());
        webp.extend([0u8; 3]);
        webp.extend([0x9d, 0x01, 0x2a]);
        webp.extend(16_383u16.to_le_bytes());
        webp.extend(16_383u16.to_le_bytes());
        let riff_size = (webp.len() as u32 - 8).to_le_bytes();
        webp[4..8].copy_from_slice(&riff_size);
        assert_eq!(webp.len(), 48);
        file.extend(webp);
        file
    }

    #[test]
    fn a_float_coverage_tile_with_an_oversized_webp_frame_is_refused_with_its_reason() {
        let mut limits = tiff::decoder::Limits::default();
        limits.intermediate_buffer_size = 256 << 20;
        let e = decode_float_coverage_tile(&webp_frame_tile(), 16, 16, &limits).unwrap_err().to_string();
        assert!(e.contains("a strip or tile of 65535 × 65535 pixels is too large to read"), "{e}");
    }
}
