//! Publish tab: export the map as PNG or GeoTIFF and layers as GeoJSON, CSV, FlatGeobuf, GeoPackage,
//! GeoParquet, Shapefile, KML/KMZ or GPX.

mod table;

pub(super) use table::table_work;

use std::path::Path;

use rustgis_data::capped::Limit;
use rustgis_data::io::{DeclarationChanges, GpkgDropped, GpkgMode, GpkgTable, GpkgWritten, PathWritten};
use rustgis_data::loss::{LossCode, Note, Notes};
use rustgis_data::raster::Crs;
use rustgis_data::source::parquet::ParquetLayout;
use rustgis_render::View;
use serde_json::{Value, json};

use super::exports::{Room, Work, Wrote};
use super::{f, need_layer, ps};
use crate::{CommandSpec as C, Session, notice_text::NoticeText};

/// The map export binds exactly the map and tile routes the worker will copy.
fn map_inputs(s: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let map = s.map();
    let mut inputs = super::tiles::render_inputs(map);
    // A style or an archive added with its own view is read for it before the map is drawn, shown or
    // not ([`super::tiles::follow_style_view`]). While that one is hidden, the list of what the map
    // draws would miss it, so nothing is listed and the export asks.
    if super::tiles::awaited_view(s).is_none_or(|t| t.draws() && t.opacity > 0.0) {
        inputs.list_export([map], p);
    }
    Ok(inputs)
}

/// Binds the streamed input and the output files used by the feature export.
fn layer_inputs(s: &super::InputContext<'_>, p: &Value) -> Result<super::Inputs, String> {
    let mut inputs = super::whole::read_inputs(s, p)?;
    ps(p, "path").ok_or("path is required")?;
    // The planner names the file this writes (#4005), not the one it reads.
    inputs.file_read = inputs.file_given.take();
    inputs.file_places = inputs.file_places.zip(export_file_places(p)).map(|(mut source, dest)| {
        source.extend(dest);
        source
    });
    Ok(inputs)
}

/// The writer's local destinations, including possible GeoPackage companions.
pub(crate) fn export_file_places(p: &Value) -> Option<Vec<std::path::PathBuf>> {
    let path = Path::new(ps(p, "path")?);
    let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or("").to_ascii_lowercase();
    match ext.as_str() {
        "gpkg" => Some(super::gpkg::file_places(path)),
        // The declaration comparison also reads existing sidecars with case variants.
        "shp" => None,
        _ => Some(vec![path.to_path_buf()]),
    }
}

pub fn commands() -> Vec<C> {
    vec![
        C::new("share.exportMap", "Export Map", "Publish › Output", |s, p| {
            // A style added with its own view: the export waits for it to load, as it does for
            // tiles. The app runs it here, not on a thread, while one loads.
            super::tiles::follow_style_view(s, web_time::Duration::from_secs(30));
            super::exports::write_here(s, p, "share.exportMap")
        }).inputs(map_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .export("Export Map", map_work)
        .view()
            .params(r#"{"path": "*.png|*.tif|*.tiff|*.pdf (one page of the view's size, as vectors, with rasters and tiles at the dpi)", "width"?: "points (pixels at 96 dpi), the view fitted in it", "height"?: "points (pixels at 96 dpi)", "dpi"?: "48..600 (default 96)", "fit"?: "true to lower the dpi until a side fits 8192 pixels, saying so (a PDF always does)", "cog"?: "true for a cloud-optimised GeoTIFF"}"#),
        C::new("share.exportLayer", "Export Features", "Publish › Output", |s, p| super::exports::write_here(s, p, "share.exportLayer")).inputs(layer_inputs).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .export("Export Features", layer_work)
            .view()
            .when(need_layer)
            .params(r#"{"layer"?, "path": "*.geojson|*.csv|*.fgb|*.gpkg|*.parquet|*.shp|*.zip|*.kml|*.kmz|*.gpx|*.xlsx", "selectedOnly"?: "true to write only the selected features the definition query keeps, refused when there are none (default: false, every feature it keeps)", "crs"?: "EPSG:… (or WKT) for a GeoPackage, Shapefile or FlatGeobuf, EPSG:… for a GeoParquet (default: the layer's system; only for a layer without one, the project's, omitting its vertical part if the layer's heights aren't known to match; EPSG:4326 if no usable system), or for a CSV's coordinate columns, x and y in a projected one (default: EPSG:4326); refused for .xlsx, which holds no geometry", "xy"?: "true to write each point's longitude and latitude (WGS 84) in two columns before its attributes, for an .xlsx of a point layer (default: false)", "mode"?: "newFile (default: refuses an existing file) | addTable | replaceTable, for a GeoPackage", "tableName"?: "the GeoPackage table (default: the layer's name)", "geoparquet"?: "1.1 (default, read by more programs) | 2.0 (Parquet's own geometry type, whose row-group statistics let readers skip the parts of the file outside an area), for a GeoParquet", "covering"?: "true to keep the bbox column with each row's box, false to leave it out, for a GeoParquet (default: kept in 1.1, left out in 2.0)", "spatialOrder"?: "true to write the rows reordered by location (a Hilbert curve through their boxes' centres), so reads of an area skip more of the file, false to keep the layer's order, for a GeoParquet (default: reordered in 2.0, kept in 1.1; kept, with a notice, for a layer written from its source a chunk at a time or a definition query that reads @row_number)"} Applies the layer's definition query and reports how many features it leaves out."#),
        C::new("share.exportTable", "Export Table", "Publish › Output", |s, p| super::exports::write_here(s, p, "share.exportTable")).roles(&[]).effects(crate::policy::Effects::NONE.with(crate::policy::Effect::Files))
            .export("Export Table", table_work)
        .params(
            r#"{"table": name|id (a standalone table), "path": "*.geojson|*.csv|*.fgb|*.gpkg|*.parquet|*.shp|*.zip|*.kml|*.kmz|*.gpx|*.xlsx", "mode"?: "newFile (default: refuses an existing file) | addTable | replaceTable, for a GeoPackage", "tableName"?: "the GeoPackage table (default: the table's name)", "sort"?: [{"field": name, "descending"?: false}], "limit"?: "nonnegative integer: keep the first N rows after sorting"} Applies the table's definition query and reports how many rows it leaves out."#,
        )
        .view(),
    ]
}

/// How a GeoParquet export is laid out, from `geoparquet` (its version, "1.1" or "2.0"),
/// `covering` (whether it keeps the bbox column) and `spatialOrder` (whether its rows are
/// reordered by location), which only a GeoParquet (extension `ext`) takes; the front end checks a
/// request with them before asking for a file.
pub fn parquet_layout(p: &Value, ext: &str) -> Result<ParquetLayout, String> {
    use rustgis_data::source::parquet::GeoParquetVersion;
    let given = |key: &str| p.get(key).filter(|v| !v.is_null());
    let version = match given("geoparquet") {
        None => GeoParquetVersion::default(),
        Some(v) => match v.as_str().map(str::trim) {
            Some("1.1" | "1.1.0") => GeoParquetVersion::V1_1,
            Some("2.0" | "2.0.0") => GeoParquetVersion::V2_0,
            Some(other) => return Err(format!("unknown geoparquet '{other}' (1.1 or 2.0)")),
            None => return Err("geoparquet must be a string, 1.1 or 2.0".into()),
        },
    };
    let covering = given("covering").map(|v| v.as_bool().ok_or("covering must be true or false")).transpose()?;
    let spatial_order = given("spatialOrder").map(|v| v.as_bool().ok_or("spatialOrder must be true or false")).transpose()?;
    if !matches!(ext, "parquet" | "geoparquet") && (given("geoparquet").is_some() || covering.is_some() || spatial_order.is_some()) {
        return Err("geoparquet, covering and spatialOrder are for a GeoParquet (.parquet) export".into());
    }
    Ok(ParquetLayout { version, covering, spatial_order })
}

/// Whether `share.exportLayer` writes the selected features of layer `l` alone (`selectedOnly`),
/// refused when there are none; the front end checks a request with it before asking for a file.
pub fn selected_only(p: &Value, l: &rustgis_map::Layer) -> Result<bool, String> {
    let only = match p.get("selectedOnly") {
        None | Some(Value::Null) => false,
        Some(v) => super::bool_value(v).ok_or("selectedOnly must be true or false")?,
    };
    if only && l.selected_count() == 0 {
        return Err(nothing_selected(l));
    }
    Ok(only)
}

fn nothing_selected(l: &rustgis_map::Layer) -> String {
    format!("{}: no features are selected, so there is nothing to export", l.name)
}

/// The ids of the selected features of layer `l` (one read in place shares them with its source),
/// gathered on the export's thread within the planned memory budget.
pub(crate) fn ids_to_export(l: &rustgis_map::Layer) -> Result<std::collections::HashSet<u64>, String> {
    if l.unstable_selection_ids()? {
        return Err(format!(
            "{}: this keyless source numbers rows per query, so selected features can't be matched against the full source; export all features instead",
            l.name
        ));
    }
    // HashSet<u64> keeps one u64 plus control bytes and hash-table load slack (~24 bytes per entry
    // at capacity). Charge against the planned memory budget before allocating so overcommitting
    // systems refuse with a way out instead of exhausting memory.
    const BYTES_PER_ID: usize = 24;
    let way_out = format!(
        "{}: the selection is too large to hold in memory for export; select fewer features or export all features instead",
        l.name
    );
    let kept = rustgis_data::memory::Kept::new();
    let mut ids = std::collections::HashSet::new();
    let count = l.selected_count();
    let mut charged = count.saturating_mul(BYTES_PER_ID);
    kept.charge(charged, &way_out)?;
    ids.try_reserve(count).map_err(|_| way_out.clone())?;
    let cap_bytes = ids.capacity().saturating_mul(BYTES_PER_ID);
    if cap_bytes > charged {
        kept.charge(cap_bytes - charged, &way_out)?;
        charged = cap_bytes;
    }
    for (n, id) in l.iter_selected_ids().enumerate() {
        if n.is_multiple_of(4096) {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
        }
        if ids.len() == ids.capacity() {
            let next = ids.capacity().max(1).saturating_mul(2).saturating_mul(BYTES_PER_ID);
            if next > charged {
                kept.charge(next - charged, &way_out)?;
                charged = next;
            }
            ids.try_reserve(1).map_err(|_| way_out.clone())?;
        }
        ids.insert(id);
    }
    if ids.is_empty() { Err(nothing_selected(l)) } else { Ok(ids) }
}

/// The GeoParquet options of a layer's export (`share.exportLayer`).
pub const PARQUET_KEYS: [&str; 3] = ["geoparquet", "covering", "spatialOrder"];

/// Whether an export of layer `l` writes its points' longitude and latitude, from `xy`, which only
/// an Excel file (extension `ext`) of a point layer takes; the front end checks a request with it
/// before asking for a file.
pub fn xy_columns(p: &Value, ext: &str, l: &rustgis_map::Layer) -> Result<bool, String> {
    match p.get("xy") {
        None | Some(Value::Null | Value::Bool(false)) => Ok(false),
        Some(Value::Bool(true)) if ext != "xlsx" => {
            Err("xy is for an Excel file (.xlsx), which holds no geometry: the other formats write the points themselves".into())
        }
        Some(Value::Bool(true)) if l.dataset.geometry_type != rustgis_data::GeometryType::Point => {
            Err(format!("xy is for a point layer, which {} isn't", l.name))
        }
        Some(Value::Bool(true)) => Ok(true),
        Some(_) => Err("xy must be true or false".into()),
    }
}

/// Whether `p` gives any of the GeoParquet options.
pub fn parquet_keys_given(p: &Value) -> bool {
    PARQUET_KEYS.iter().any(|k| p.get(k).is_some_and(|v| !v.is_null()))
}

/// Refuses the options of a layer's export for a table's, which writes plain Parquet and has no
/// `selectedOnly`, rather than dropping them without a word.
pub fn refuse_layer_keys_for_table(p: &Value) -> Result<(), String> {
    if parquet_keys_given(p) {
        return Err("geoparquet, covering and spatialOrder are for a layer's GeoParquet export: a table is written as plain Parquet".into());
    }
    if p.get("xy").is_some_and(|v| !v.is_null()) {
        return Err("xy is for a point layer's export: a table has no points".into());
    }
    if p.get("selectedOnly").is_some_and(|v| !v.is_null()) {
        return Err("selectedOnly is for a layer's export: a table's writes every row its definition query keeps".into());
    }
    Ok(())
}

/// A GeoPackage export's table, from `mode` and `tableName`, which only a GeoPackage (extension
/// `ext`) takes; the front end checks a request with it before asking for a file.
pub fn gpkg_table(p: &Value, ext: &str) -> Result<GpkgTable, String> {
    // Not a string is refused, not taken for the default.
    let text = |key: &str| match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v.as_str().map(|s| Some(s.trim())).ok_or_else(|| format!("{key} must be a string")),
    };
    let mode = match text("mode")? {
        None | Some("newFile") => GpkgMode::NewFile,
        Some("addTable") => GpkgMode::AddTable,
        Some("replaceTable") => GpkgMode::ReplaceTable,
        Some(other) => return Err(format!("unknown mode '{other}' (newFile, addTable or replaceTable)")),
    };
    let name = text("tableName")?.filter(|n| !n.is_empty()).map(String::from);
    if ext != "gpkg" && (mode != GpkgMode::NewFile || name.is_some()) {
        return Err("mode and tableName are for a GeoPackage (.gpkg) export".into());
    }
    Ok(GpkgTable { mode, name })
}

/// What an export reads its rows from: a layer's or table's name, the files it was read from, and
/// the GeoPackage table, when it says.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct Own<'a> {
    pub(super) kind: &'static str,
    pub(super) name: &'a str,
    pub(super) files: Vec<&'a str>,
    pub(super) table: Option<&'a str>,
}

/// Refuses an export written at `path` (not downloaded) over a file the session reads, before
/// anything is read or written: a row limit or a definition query would cut the source itself. A
/// Shapefile's companion files count too. A table added to a GeoPackage leaves the others alone,
/// and a table replaced by name is refused only when it is the one `own` reads (a layer read from
/// another replaced table is refreshed).
#[cfg(not(target_arch = "wasm32"))]
fn refuse_own_source(s: &Session, path: &str, gpkg: &GpkgTable, downloaded: bool, own: &Own) -> Result<(), String> {
    if !downloaded {
        let path = Path::new(path);
        match gpkg.mode {
            GpkgMode::NewFile => {
                super::gp::refuse_own_source(s, path)?;
                if path.extension().is_some_and(|e| e.eq_ignore_ascii_case("shp")) {
                    for ext in ["dbf", "shx", "prj", "cpg"] {
                        super::gp::refuse_own_source(s, &path.with_extension(ext))?;
                    }
                }
            }
            GpkgMode::AddTable => {}
            GpkgMode::ReplaceTable => {
                let target = gpkg.name.as_deref().unwrap_or(own.name);
                // A table it doesn't name is taken for the one replaced.
                let same = own.table.is_none_or(|table| table.eq_ignore_ascii_case(target.trim()));
                if same && own.files.iter().any(|file| super::gp::reads(file, path)) {
                    return Err(format!("destination is the source of {} '{}'; choose a different output file", own.kind, own.name));
                }
            }
        }
    }
    Ok(())
}

/// A committed overwrite's declaration changes. File and column names stay literal when
/// the front end formats the notice.
fn declaration_change_note(path: &str, table: Option<&str>, changes: &DeclarationChanges) -> Option<NoticeText> {
    let clean = |name: &str| -> NoticeText { name.chars().map(rustgis_data::io::dbf_notice_char).collect::<String>().into() };
    let target = match table {
        Some(table) => {
            NoticeText::format("{path} ({table})", [("path", clean(path)), ("table", rustgis_data::io::dbf_notice_name(table).into())])
        }
        None => clean(path),
    };
    let (columns, unresolved) = match changes {
        DeclarationChanges::Unchanged => return None,
        DeclarationChanges::Unavailable => {
            return Some(NoticeText::format("{target}: could not compare the old column declarations", [("target", target)]));
        }
        DeclarationChanges::Compared { columns, unresolved } => (columns, *unresolved),
    };
    if columns.is_empty() {
        let key = if unresolved == 1 {
            "{target}: could not compare {count} column declaration"
        } else {
            "{target}: could not compare {count} column declarations"
        };
        return Some(NoticeText::format(key, [("target", target), ("count", unresolved.to_string().into())]));
    }
    let key = if columns.len() == 1 {
        "{target}: changed {count} column declaration ({columns})"
    } else {
        "{target}: changed {count} column declarations ({columns})"
    };
    const SHOWN: usize = 5;
    let mut listed = NoticeText::list(columns.iter().take(SHOWN).map(|name| rustgis_data::io::dbf_notice_name(name).into()));
    if columns.len() > SHOWN {
        listed =
            NoticeText::format("{columns} and {count} more", [("columns", listed), ("count", (columns.len() - SHOWN).to_string().into())]);
    }
    let changed = NoticeText::format(key, [("target", target), ("count", columns.len().to_string().into()), ("columns", listed)]);
    if unresolved == 0 {
        Some(changed)
    } else {
        let key = if unresolved == 1 {
            "{changed}. Could not compare {count} declaration"
        } else {
            "{changed}. Could not compare {count} declarations"
        };
        Some(NoticeText::format(key, [("changed", changed), ("count", unresolved.to_string().into())]))
    }
}

/// Keeps a committed write's declaration notice through later workflow rollback.
fn report_declaration_change(s: &mut Session, note: Option<NoticeText>) {
    if let Some(note) = note {
        let mark = s.notice_mark();
        s.notify_text(note, false);
        s.retain_written_notices(mark);
    }
}

/// What a replaced table took with it, counted by kind ("2 indexes, 1 trigger"); none when the new
/// table has all the old one had.
fn dropped_with_table(dropped: &GpkgDropped) -> Option<NoticeText> {
    let GpkgDropped { indexes, triggers, descriptions, metadata_links, extensions } = *dropped;
    let kinds: Vec<NoticeText> = [
        (indexes, "{count} index", "{count} indexes"),
        (triggers, "{count} trigger", "{count} triggers"),
        (descriptions, "{count} title or description record", "{count} title and description records"),
        (metadata_links, "{count} metadata link", "{count} metadata links"),
        (extensions, "{count} extension record", "{count} extension records"),
    ]
    .into_iter()
    .filter(|(n, ..)| *n > 0)
    .map(|(n, one, many)| NoticeText::format(if n == 1 { one } else { many }, [("count", n.to_string().into())]))
    .collect();
    (!kinds.is_empty()).then(|| NoticeText::list(kinds))
}

/// File-only GeoPackage diagnostics, available even if delivery cannot refresh live layers, each
/// with its code when it says a loss.
fn table_write_notes(path: &str, gpkg: &GpkgTable, default: &str, table: &GpkgWritten) -> Vec<(NoticeText, Option<LossCode>)> {
    let mut notes = Vec::new();
    // A new file's table is said only when it isn't the name asked for, or by default the
    // layer's (a reserved name is prefixed, control characters and edge spaces dropped); one
    // added to or replaced in a file is always named below.
    let asked = gpkg.name.as_deref().unwrap_or(default);
    if gpkg.mode == GpkgMode::NewFile && asked != table.table {
        let note = if asked.trim().is_empty() {
            format!("{path}: wrote the table {}, as there was no name to give it", table.table)
        } else {
            // Escaped: a control character in the name would otherwise reach the terminal.
            let asked: String =
                asked.chars().map(|c| if c.is_control() { c.escape_default().to_string() } else { c.to_string() }).collect();
            format!(
                "{path}: wrote the table {} instead of '{asked}' (GeoPackage table names can't start with gpkg_, sqlite_ or rtree_, and lose control characters and edge spaces)",
                table.table
            )
        };
        notes.push((note.into(), None));
    }
    if gpkg.mode != GpkgMode::NewFile {
        let note = if !table.replaced {
            let args = [("path", path.to_string().into()), ("table", table.table.clone().into())];
            (NoticeText::format("{path}: added the table {table}", args), None)
        } else if let Some(dropped) = dropped_with_table(&table.dropped) {
            let note = NoticeText::format(
                "{path}: replaced its table {table}, dropping the old table's {dropped}",
                [("path", path.to_string().into()), ("table", table.table.clone().into()), ("dropped", dropped)],
            );
            (note, Some(LossCode::DroppedTableDetail))
        } else {
            let args = [("path", path.to_string().into()), ("table", table.table.clone().into())];
            (NoticeText::format("{path}: replaced its table {table}", args), None)
        };
        notes.push(note);
        if !table.dependents.is_empty() {
            let n = table.dependents.len();
            notes.push((
                format!(
                    "{path}: {n} view{} or trigger{} naming {} may no longer work if a column it uses is gone: {}",
                    if n == 1 { "" } else { "s" },
                    if n == 1 { "" } else { "s" },
                    table.table,
                    table.dependents.join(", ")
                )
                .into(),
                None,
            ));
        }
    }
    notes.extend(declaration_change_note(path, Some(&table.table), &table.declaration_changes).map(|note| (note, None)));
    notes
}

/// [`table_write_notes`] in English, with their codes, for an export refused after it wrote.
fn table_refused_notes(path: &str, gpkg: &GpkgTable, default: &str, table: &GpkgWritten) -> impl Iterator<Item = Note> + use<> {
    table_write_notes(path, gpkg, default, table).into_iter().map(|(text, loss)| match loss {
        Some(code) => Note::loss(code, text.english()),
        None => Note::plain(text.english()),
    })
}

/// Reports the committed table and refreshes live sources that read a table it replaced.
fn report_table(s: &mut Session, path: &str, gpkg: &GpkgTable, default: &str, table: Option<GpkgWritten>, out: &mut Value) {
    let Some(table) = table else { return };
    let mark = s.notice_mark();
    for (note, loss) in table_write_notes(path, gpkg, default, &table) {
        match loss {
            Some(code) => s.notify_loss(code, note),
            None => s.notify_text(note, false),
        }
    }
    s.retain_written_notices(mark);
    if gpkg.mode != GpkgMode::NewFile {
        let (reread, failed) =
            if table.replaced { super::gpkg::reset_sources(s, Path::new(path), &table.table, None) } else { (0, Vec::new()) };
        if reread > 0 {
            let layers = if reread == 1 { "layer reads" } else { "layers read" };
            s.notify(format!("{path}: {reread} {layers} {} in place, now the new table", table.table), false);
        }
        let held = if table.replaced { super::gpkg::editing(s, Path::new(path), &table.table) } else { Vec::new() };
        if !held.is_empty() {
            let n = held.len();
            let (layers, show) = if n == 1 { ("layer", "shows") } else { ("layers", "show") };
            let note = format!(
                "{path}: {n} {layers} loaded for editing from {} still {show} the old table's rows; Discard Edits loads the new one: {}",
                table.table,
                held.join(", ")
            );
            s.notify(note, false);
        }
        if !failed.is_empty() {
            let layers = if failed.len() == 1 { "layer" } else { "layers" };
            let note = format!(
                "{path}: {} {layers} reading {} in place couldn't open the new table: {}",
                failed.len(),
                table.table,
                failed.join(", ")
            );
            s.notify(note, true);
        }
    }
    out["table"] = json!(table.table);
    out["replaced"] = json!(table.replaced);
}

/// The active map's view as PNG bytes at `dpi`, or, for a view too large for it, at the most that
/// fits 8192 pixels a side, said: for the app's Export Map download and Capture To Clipboard,
/// which offer no size.
pub fn map_png_fitted(s: &mut Session, dpi: f64) -> Result<Vec<u8>, String> {
    let view = export_view(s.map().camera, s.view_size, None, None, Some(dpi));
    let fitted = fitted_dpi(&view, dpi, false);
    let png = map_png(s, None, None, Some(fitted.unwrap_or(dpi)))?;
    // A view past 8000 points is cut to its middle, as Export Map's is: said too, with where a
    // size can be given (this image takes none).
    let (vw, vh) = s.view_size;
    if vw > MOST_POINTS || vh > MOST_POINTS {
        s.notify(
            format!(
                "The map image: the view is {vw:.0} × {vh:.0} points, more than the {MOST_POINTS:.0} a side an image holds, so it is cut to its middle: Export Map (share.exportMap) with a width or height of at most {MOST_POINTS:.0} draws it whole"
            ),
            false,
        );
    }
    if let Some(lower) = fitted {
        s.say(Note::loss(
            LossCode::ApproximatedResolution,
            format!("The map is drawn at {lower} DPI, the most an image of this view holds ({} pixels a side)", rustgis_render::MAX_SIDE),
        ));
    }
    Ok(png)
}

/// Renders the active map at the current view (or a requested size) to PNG bytes. Layers drawn
/// without their cast shadows are said ([`saying_shadows`]). A picture at a size of its own (a
/// snapshot, a thumbnail) draws with the label lock the map has and takes none: it would hold the
/// map's labels at places the user never saw (#5115).
pub fn map_png(s: &mut Session, width: Option<f64>, height: Option<f64>, dpi: Option<f64>) -> Result<Vec<u8>, String> {
    let view_size = s.view_size;
    // (A size that isn't a number asks for none, as in `export_view`.)
    let sized = [width, height].iter().flatten().any(|v| v.is_finite());
    let draw = |s: &mut Session| saying_shadows(s, "The map image", |s| png_of(s.map_mut(), view_size, width, height, dpi, &Limit::none()));
    if sized || s.live_view { keeping_label_lock(s, draw) } else { draw(s) }
}

/// Runs `draw`, which draws live maps without changing their label locks, leaving every map's lock
/// as it was, taken or not, whether `draw` succeeds, fails or unwinds (#5115). Every map, as a
/// layout's or a presentation's frames can show any (#6002). `draw` adds and removes none.
pub(super) fn keeping_label_lock<T>(s: &mut Session, draw: impl FnOnce(&mut Session) -> T) -> T {
    type Held = (
        Option<Vec<(rustgis_map::LabelKey, rustgis_map::LockedPlace)>>,
        std::collections::HashMap<rustgis_map::LabelKey, rustgis_geom::Coord>,
    );
    struct Restore<'a> {
        session: &'a mut Session,
        held: Vec<Held>,
    }
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            for (map, (lock, anchors)) in self.session.project.maps.iter_mut().zip(std::mem::take(&mut self.held)) {
                map.label_lock = lock;
                map.label_lock_line_anchors = anchors;
            }
        }
    }
    let held = s.project.maps.iter().map(|m| (m.label_lock.clone(), m.label_lock_line_anchors.clone())).collect();
    let guard = Restore { session: s, held };
    draw(guard.session)
}

/// [`map_png`] for a caller that draws several frames inside one [`saying_shadows`], which says
/// what they all said of their cast shadows once. The time export draws so.
#[cfg(not(target_arch = "wasm32"))]
pub(super) fn map_png_unsaid(s: &mut Session, width: Option<f64>, height: Option<f64>, dpi: Option<f64>) -> Result<Vec<u8>, String> {
    let view_size = s.view_size;
    png_of(s.map_mut(), view_size, width, height, dpi, &Limit::none())
}

/// Runs `draw`, which draws maps or pages for `s` (an image, an export, a shared item), and says
/// as warnings about `what` what its frames said of their cast shadows once it drew (see
/// [`shadow_warnings`]). Whatever the engine draws for someone goes through it, or through
/// [`rustgis_render::shadows_said`] off the session (Never silent).
pub(crate) fn saying_shadows<T>(s: &mut Session, what: &str, draw: impl FnOnce(&mut Session) -> Result<T, String>) -> Result<T, String> {
    let (drawn, said) = rustgis_render::shadows_said(|| draw(s));
    if drawn.is_ok() {
        for w in shadow_warnings(what, said) {
            s.say_warning(w);
        }
    }
    drawn
}

/// What frames said of their cast shadows, as warnings about `what`: layers drawn without them,
/// and, drawn on the interface's thread (which doesn't wait for them: an image, a print, or a
/// file exported there, by a script or while a style's view loads), that some were still being
/// worked out. What was drawn is written all the same.
pub(crate) fn shadow_warnings(what: &str, said: rustgis_render::ShadowsSaid) -> Vec<Note> {
    let to_come = said.to_come_note();
    said.notices.into_iter().chain(to_come).map(|note| note.prefixed(what)).collect()
}

/// Renders `map` at its camera in a view of `(vw, vh)` points (or a requested size) to PNG bytes,
/// held to `limit`.
pub(super) fn png_of(
    map: &mut rustgis_map::Map,
    view_size: (f64, f64),
    width: Option<f64>,
    height: Option<f64>,
    dpi: Option<f64>,
    limit: &Limit,
) -> Result<Vec<u8>, String> {
    let view = export_view(map.camera, view_size, width, height, dpi);
    // Past the canvas's limit the picture would be cut off at its top left: refused instead.
    fits_pixels(&view, false)?;
    rustgis_render::render_png_within(map, &view, limit)
}

/// Refuses an export of `view` with a side past the [`rustgis_render::MAX_SIDE`] pixels a canvas
/// holds, saying how many it would be (and, for the box around a `turned` view, that the box is
/// why).
fn fits_pixels(view: &View, turned: bool) -> Result<(), String> {
    let (pw, ph) = ((view.width * view.pixels_per_point).round(), (view.height * view.pixels_per_point).round());
    let most = f64::from(rustgis_render::MAX_SIDE);
    if pw <= most && ph <= most {
        return Ok(());
    }
    let why = if turned { " (the box around the turned view; or set the bearing to 0)" } else { "" };
    Err(format!("{pw} × {ph} pixels{why} is more than the {most} a side an export draws: give a smaller width, height or dpi"))
}

/// Refuses an export of `view` that takes more memory to draw than there is, before any of it is
/// drawn. In the browser that is [`super::exports::MAX_DOWNLOAD_BYTES`], less the files waiting for
/// download; elsewhere what a job can plan for now ([`rustgis_data::memory::planned`]), and never
/// less than the browser has, however little is free: what fits there is not refused here. `each` is
/// the bytes a pixel takes until the file is made: 4 of the picture, and for a GeoTIFF 12 more of its
/// bands. `beside` is what drawing it holds besides ([`rustgis_render::beside_picture`]).
fn fits_memory(path: &str, view: &View, each: u64, beside: u64, room: Option<super::exports::Room>) -> Result<(), String> {
    use super::exports::{MAX_DOWNLOAD_BYTES, NO_DOWNLOAD_LIMIT};
    match room.filter(|room| room.bytes != NO_DOWNLOAD_LIMIT) {
        Some(room) => {
            let most = MAX_DOWNLOAD_BYTES.saturating_sub(room.waiting);
            fits_bytes(path, view, (each, beside), most, "the web app has for a download", ", or use the desktop app")
        }
        None => {
            let most = rustgis_data::memory::planned(MAX_DOWNLOAD_BYTES, usize::MAX, 1);
            fits_bytes(path, view, (each, beside), most, "RustGIS can plan for on this device now", "")
        }
    }
}

/// [`fits_memory`] with `most` bytes: `whose` they are, and what else than a smaller export helps.
fn fits_bytes(path: &str, view: &View, (each, beside): (u64, u64), most: usize, whose: &str, instead: &str) -> Result<(), String> {
    let pixels = |points: f64| (points * view.pixels_per_point).round();
    let (w, h) = (pixels(view.width), pixels(view.height));
    let takes = (w as u64).saturating_mul(h as u64).saturating_mul(each).saturating_add(beside);
    let most = most as u64;
    if takes <= most {
        return Ok(());
    }
    Err(rustgis_data::error::ErrorCode::MemoryBudgetExceeded.message(format!(
        "{path}: drawing {w} × {h} pixels takes about {} MiB, more than the {} MiB {whose}; give a smaller width, height or dpi{instead}",
        takes.div_ceil(1 << 20),
        most >> 20
    )))
}

/// The most characters of the credits a GeoTIFF export's notice shows; its answer has them all.
const CREDITS_SHOWN: usize = 200;

/// The most points a side an export of the map draws; a larger view is cut to its middle.
pub const MOST_POINTS: f64 = 8000.0;

/// What [`export_view`]'s limit of [`MOST_POINTS`] a side does to an export to `path` of a view
/// of `(vw, vh)` points, for it to say: with no size given, a larger view is cut to its middle;
/// a size given past the limit is drawn at the limit: the view still fits whole, with less ground
/// around it than the size asked for.
fn size_notes(
    path: &str,
    (vw, vh): (f64, f64),
    width: Option<f64>,
    height: Option<f64>,
) -> Vec<(rustgis_data::diagnostics::Severity, String)> {
    let fin = |v: Option<f64>| v.filter(|x| x.is_finite());
    let (width, height) = (fin(width), fin(height));
    let mut notes = Vec::new();
    let note = |text: String| (rustgis_data::diagnostics::Severity::Info, format!("{path}: {text}"));
    if width.is_none() && height.is_none() && (vw > MOST_POINTS || vh > MOST_POINTS) {
        notes.push(note(format!(
            "the view is {vw:.0} × {vh:.0} points, more than the {MOST_POINTS:.0} a side an export holds, so it is cut to its middle: give a width or height of at most {MOST_POINTS:.0} to draw it whole"
        )));
    }
    for (name, v) in [("width", width), ("height", height)] {
        if let Some(v) = v.filter(|v| *v > MOST_POINTS) {
            notes.push(note(format!(
                "a {name} of {v:.0} points is more than the {MOST_POINTS:.0} an export holds, so it is drawn at {MOST_POINTS:.0}, holding less ground than asked (the whole view still fits): a higher dpi gives more pixels"
            )));
        }
        if let Some(v) = v.filter(|v| *v < LEAST_POINTS) {
            notes.push(note(format!(
                "a {name} of {v} points is less than the {LEAST_POINTS:.0} an export draws, so it is drawn at {LEAST_POINTS:.0}"
            )));
        }
    }
    notes
}

/// The fewest points a side an export of the map draws.
const LEAST_POINTS: f64 = 16.0;
/// The DPI an export of the map draws at, at least and at most.
const DPI_RANGE: (f64, f64) = (48.0, 600.0);

/// What the DPI range does to an export to `path` asked at `dpi`, for it to say.
fn dpi_note(path: &str, dpi: Option<f64>) -> Option<(rustgis_data::diagnostics::Severity, String)> {
    let dpi = dpi.filter(|d| d.is_finite())?;
    let (least, most) = DPI_RANGE;
    let drawn = dpi.clamp(least, most);
    (drawn != dpi).then(|| {
        (
            rustgis_data::diagnostics::Severity::Info,
            format!("{path}: a dpi of {dpi} is outside {least:.0} to {most:.0}, so it is drawn at {drawn:.0}"),
        )
    })
}

/// With `fit`, the DPI an export of the view (at `dpi`) is lowered to so that no side passes the
/// [`rustgis_render::MAX_SIDE`] pixels a canvas holds, a GeoTIFF of a turned view counting the
/// box around it: the most whole DPI that fits, `None` when `dpi` already does.
fn fitted_dpi(view: &View, dpi: f64, tif: bool) -> Option<f64> {
    let (w, h) =
        if tif && is_turned(view.camera.bearing) { view.camera.rotated_size(view.width, view.height) } else { (view.width, view.height) };
    let side = w.max(h);
    let most = f64::from(rustgis_render::MAX_SIDE);
    // As the export sizes its canvas: a turned GeoTIFF's box rounded out, else rounded.
    let px = side * view.pixels_per_point;
    let px = if tif && is_turned(view.camera.bearing) { px.ceil() } else { px.round() };
    if !side.is_finite() || side <= 0.0 || px <= most {
        return None;
    }
    // Never above the DPI asked, nor below the least: `max` keeps the bounds in order (clamp
    // panics otherwise) for a caller asking below it.
    Some((most * 96.0 / side).floor().clamp(DPI_RANGE.0, dpi.max(DPI_RANGE.0)))
}

/// Whether a view at `bearing` is turned (not north up).
fn is_turned(bearing: f64) -> bool {
    let b = bearing.rem_euclid(360.0);
    b.min(360.0 - b) > 1e-9
}

/// How much of the view of `(vw, vh)` points a frame of `width` × `height` that [`export_view`]
/// draws at `camera` holds, each side as a share: under 1 on a side where fitting the view in would
/// zoom the map out past its farthest zoom ([`rustgis_map::camera::MAX_RES`]), which holds the
/// frame to the middle of the view (#4600). Each side apart, as a frame of another shape is cut on
/// one side only.
pub(super) fn view_held(camera: rustgis_map::camera::Camera, (vw, vh): (f64, f64), width: Option<f64>, height: Option<f64>) -> (f64, f64) {
    let fin = |v: Option<f64>| v.filter(|x| x.is_finite());
    let (width, height) = (fin(width), fin(height));
    // As `export_view` sizes the frame; without a size it is the view itself.
    if (width.is_none() && height.is_none()) || !camera.res.is_finite() {
        return (1.0, 1.0);
    }
    let w = width.unwrap_or(vw).clamp(LEAST_POINTS, MOST_POINTS);
    let h = height.unwrap_or(vh).clamp(LEAST_POINTS, MOST_POINTS);
    let most = rustgis_map::camera::MAX_RES;
    if camera.res * (vw / w).max(vh / h) <= most {
        return (1.0, 1.0);
    }
    let held = |frame: f64, view: f64| (frame * most / (view * camera.res)).min(1.0);
    (held(w, vw), held(h, vh))
}

/// [`view_held`] for a GeoTIFF of a turned view, drawn north up over the box around its frame
/// ([`geotiff_work`]): how much of the box around the view that box holds. It holds the whole view
/// where it holds its box, which a turned frame cut on one side may (#4600). Measured on the box
/// as written, rounded out to whole pixels at `dpi` ([`north_up_box`]).
fn box_held(
    camera: rustgis_map::camera::Camera,
    view_size: (f64, f64),
    width: Option<f64>,
    height: Option<f64>,
    dpi: Option<f64>,
) -> (f64, f64) {
    if view_held(camera, view_size, width, height) == (1.0, 1.0) {
        return (1.0, 1.0);
    }
    let frame = north_up_box(export_view(camera, view_size, width, height, dpi));
    let (vw, vh) = camera.rotated_size(view_size.0, view_size.1);
    let held = |frame_side: f64, view_side: f64| (frame_side * frame.camera.res / (view_side * camera.res)).min(1.0);
    (held(frame.width, vw), held(frame.height, vh))
}

/// The north-up view over the box around the turned `view`, its sides in points whose pixels, once
/// rounded, still cover the box: everything the view shows, and more at the corners.
fn north_up_box(mut view: View) -> View {
    let (bw, bh) = view.camera.rotated_size(view.width, view.height);
    let ppp = view.pixels_per_point;
    view.width = (bw * ppp).ceil() / ppp;
    view.height = (bh * ppp).ceil() / ppp;
    view.camera.bearing = 0.0;
    view
}

/// The `dropped.view-extent` loss of a frame export that holds only `held` of the view
/// ([`view_held`]), `None` when it holds all of it: `what` names the export, `into` its frames
/// ("640 × 400 frames"), `shows` how they show the view ("it shows"), and `least` says the share is
/// the least of several frames'.
pub(super) fn middle_only(what: &str, into: &str, shows: &str, (wide, high): (f64, f64), least: bool) -> Option<Note> {
    // Rounded down, so a side held all but a sliver doesn't read 100%.
    let cut: Vec<String> = [(wide, "width"), (high, "height")]
        .into_iter()
        .filter(|(held, _)| *held < 1.0)
        .map(|(held, side)| format!("{:.0}% of its {side}", (held * 100.0).floor()))
        .collect();
    (!cut.is_empty()).then(|| {
        Note::loss(
            rustgis_data::loss::LossCode::DroppedViewExtent,
            format!(
                "{what}: the map can't zoom out far enough to fit the view into {into}, so {shows} only the middle of the view, {}{}",
                if least { "as little as " } else { "" },
                cut.join(" and ")
            ),
        )
    })
}

/// The view an export of the map at `camera` draws, in a view of `(vw, vh)` points: a requested
/// size keeps the same ground extent, and `dpi` sets the pixels per point. Past the map's farthest
/// zoom the frame holds only the middle of the view ([`view_held`] says how much).
fn export_view(
    camera: rustgis_map::camera::Camera,
    (vw, vh): (f64, f64),
    width: Option<f64>,
    height: Option<f64>,
    dpi: Option<f64>,
) -> View {
    // NaN would pass through `clamp`; non-finite values fall back to the defaults.
    let fin = |v: Option<f64>| v.filter(|x| x.is_finite());
    let (width, height, dpi) = (fin(width), fin(height), fin(dpi));
    let w = width.unwrap_or(vw).clamp(LEAST_POINTS, MOST_POINTS);
    let h = height.unwrap_or(vh).clamp(LEAST_POINTS, MOST_POINTS);
    let ppp = dpi.unwrap_or(96.0).clamp(DPI_RANGE.0, DPI_RANGE.1) / 96.0;
    let mut camera = camera;
    // Keep the same ground extent when the size differs from the view.
    if width.is_some() || height.is_some() {
        camera.res *= (vw / w).max(vh / h);
        camera.clamp();
    }
    View { width: w, height: h, pixels_per_point: ppp, camera, sky: false }
}

/// `view` of `map` on one PDF page named after the map: the page is the view's shape at 96 points per
/// inch of screen, kept as vectors with what is pixels by nature drawn at the view's resolution.
/// With what it couldn't keep so, to say of the file at `path`.
fn pdf_of(
    map: &mut rustgis_map::Map,
    view: &View,
    path: &str,
    limit: &Limit,
    room: Option<super::exports::Room>,
) -> Result<(Vec<u8>, Option<Note>), String> {
    // Snapshot the lock before recording so an overflowed fallback draws with the same lock state
    // (preserving tile labels on a first headless locked export).
    let had_lock = (map.label_lock.clone(), map.label_lock_line_anchors.clone());
    let drawing = rustgis_render::render_drawing(map, view)?;
    let mm = |pt: f64| pt * 25.4 / 96.0;
    let (w, h) = (mm(view.width), mm(view.height));
    let mut said = None;
    let page = if drawing.overflowed() {
        // Too large for vectors: the map as one picture, as it is drawn on screen.
        drop(drawing);
        fits_memory(path, view, 8, rustgis_render::beside_picture(map, view), room)?;
        (map.label_lock, map.label_lock_line_anchors) = had_lock;
        let pm = rustgis_render::render_pixmap(map, view)?;
        // Said once the picture is drawn. The budget counts the drawing's pictures (rasters,
        // tiles) as well as its shapes.
        let (mb, items) = (rustgis_render::vector::MAX_COST >> 20, rustgis_render::vector::MAX_ITEMS / 1_000_000);
        said = Some(Note::loss(
            LossCode::ApproximatedPictured,
            format!(
                "{path}: the map is drawn as one picture at {:.0} dpi, not vectors: kept as vectors, it would pass the drawing limit ({mb} MB or {items} million items)",
                view.pixels_per_point * 96.0
            ),
        ));
        rustgis_render::pdf::Page::new(&pm, w, h)
    } else {
        rustgis_render::pdf::Page::drawing(drawing, w, h)
    };
    let bytes = rustgis_render::pdf::write_within(&[page], &map.name, limit).map_err(|e| e.to_string())?;
    Ok((bytes, said))
}

/// The live map as an export that may keep its label lock found it.
struct FirstLock {
    map: u64,
    revision: u64,
    camera: rustgis_map::Camera,
}

/// Where no front end draws the map ([`Session::live_view`]) and Lock is on with no lock held, what
/// the export about to be drawn must still find to keep its lock (#5115).
fn first_export_lock(s: &Session) -> Option<FirstLock> {
    let m = s.map();
    let open = !s.live_view && m.label_display.locked && !m.label_display.paused && m.label_lock.is_none();
    open.then(|| FirstLock { map: m.instance_id(), revision: s.revision, camera: m.camera })
}

/// Keeps the lock `drawn` took for the exports that follow, once the file is written: not where the
/// map or anything else in the session changed while it was drawn. Missing-label notices are judged
/// at `drawn_camera` and `drawn_height` (the export's own view), while `first.camera` guards the
/// live session.
fn keeping_first_lock(
    mut wrote: Wrote,
    first: Option<FirstLock>,
    drawn: rustgis_map::Map,
    drawn_camera: rustgis_map::Camera,
    drawn_height: f64,
) -> Wrote {
    if let Some(first) = first {
        let prev = wrote.then.take();
        wrote.then = Some(Box::new(move |s, answer| {
            if let Some(prev) = prev {
                prev(s, answer)?;
            }
            if s.revision == first.revision
                && let Some(live) = s.project.maps.iter_mut().find(|m| m.instance_id() == first.map && m.camera == first.camera)
                && live.adopt_label_lock(&drawn)
            {
                let loading = super::labels::labels_still_loading(&drawn, &drawn_camera, Some(drawn_height));
                if !loading.is_empty() {
                    s.say(Note::loss(
                        LossCode::DroppedLockedLabel,
                        format!(
                            "Labels were locked while these layers were not fully drawn: still loading, unreadable or sampled ({}): {}. Features that appear later have no label; turn Lock off and on once they are drawn (move the view or fix the source of an unreadable one).",
                            loading.len(),
                            loading.join(", ")
                        ),
                    ));
                }
            }
            Ok(())
        }));
    }
    wrote
}

/// `share.exportMap`: draws the active map as it is now to a PNG, a GeoTIFF for a `.tif` or
/// `.tiff` path ([`geotiff_work`]), or a PDF page for a `.pdf` one ([`pdf_of`]). It draws a copy of the map, so
/// the map can move meanwhile; a cancelled export stops waiting for tiles and writes nothing.
pub(crate) fn map_work(s: &Session, p: &Value) -> Result<Work, String> {
    let path = ps(p, "path").ok_or("path is required")?.to_string();
    let (width, height, dpi) = (f(p, "width"), f(p, "height"), f(p, "dpi"));
    for (key, value) in [("width", width), ("height", height), ("dpi", dpi)] {
        super::kept(p, key, value, "expected a finite number")?;
    }
    let ext = Path::new(&path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let cog = match p.get("cog") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or("cog must be true or false")?,
    };
    let tif = matches!(ext.as_str(), "tif" | "tiff");
    let pdf = ext == "pdf";
    let fit = match p.get("fit") {
        None | Some(Value::Null) => false,
        Some(v) => v.as_bool().ok_or("fit must be true or false")?,
    };
    let mut sized = size_notes(&path, s.view_size, width, height);
    sized.extend(dpi_note(&path, dpi));
    // `fit`: a view too large for the DPI asked is drawn at the most that fits, and says so.
    let asked = dpi.filter(|d| d.is_finite()).unwrap_or(96.0).clamp(DPI_RANGE.0, DPI_RANGE.1);
    // A PDF is always fitted: its page is recorded at that size too, and past it would be cut off.
    let mut lowered = None;
    let dpi =
        match (fit || pdf).then(|| fitted_dpi(&export_view(s.map().camera, s.view_size, width, height, Some(asked)), asked, tif)).flatten()
        {
            Some(lower) => {
                let most = format!("the most a view of this size holds ({} pixels a side)", rustgis_render::MAX_SIDE);
                let text = if pdf {
                    format!("{path}: its rasters, tiles and the detail of its vectors are drawn at {lower} dpi, not {asked}, {most}")
                } else {
                    format!("{path}: drawn at {lower} dpi, not {asked}, {most}")
                };
                lowered = Some(Note::loss(LossCode::ApproximatedResolution, text));
                Some(lower)
            }
            None => dpi,
        };
    // A size too small for the map's farthest zoom holds only the middle of the view (#4600).
    let middle = {
        let (vw, vh) = s.view_size;
        let fin = |v: Option<f64>, or: f64| v.filter(|v| v.is_finite()).unwrap_or(or).clamp(LEAST_POINTS, MOST_POINTS);
        let into = format!("{:.0} × {:.0} points", fin(width, vw), fin(height, vh));
        let camera = s.map().camera;
        if tif && is_turned(camera.bearing) {
            middle_only(&path, &into, "its north-up picture shows", box_held(camera, s.view_size, width, height, dpi), false)
        } else {
            middle_only(&path, &into, "it shows", view_held(camera, s.view_size, width, height), false)
        }
    };
    if tif {
        return geotiff_work(
            s,
            path,
            export_view(s.map().camera, s.view_size, width, height, dpi),
            cog,
            (sized, lowered.into_iter().chain(middle).collect()),
        );
    }
    if cog {
        return Err("cog is for a GeoTIFF (.tif or .tiff) export".into());
    }
    let (mut map, view_size) = (s.map().detached(), s.view_size);
    let export = export_view(map.camera, view_size, width, height, dpi);
    let first_lock = first_export_lock(s);
    let download = s.download_room()?;
    // Flat PDF exports record vectors. Check the picture budget in pdf_of only if the
    // drawing overflows. Tilt, globe and view effects require pixels from the outset.
    if !pdf {
        fits_pixels(&export, false)?;
    }
    if !pdf || export.camera.pitch != 0.0 || map.projection.is_globe() || !map.view.effects.is_none() {
        // A PDF may hold both the canvas and a compressed copy of poorly compressible pixels.
        let each = if pdf { 8 } else { 4 };
        fits_memory(&path, &export, each, rustgis_render::beside_picture(&map, &export), download)?;
    }
    Ok(Box::new(move || {
        let mut shadows = Vec::new();
        let mut held = None;
        let written = (|| {
            let mut as_picture = None;
            let (drawn, said) = rustgis_render::shadows_said(|| {
                super::exports::held_to(download.map(|room| (room, path.as_str())), |limit| {
                    if pdf {
                        let (bytes, note) = pdf_of(&mut map, &export, &path, limit, download)?;
                        as_picture = note;
                        Ok(bytes)
                    } else {
                        png_of(&mut map, view_size, width, height, dpi, limit)
                    }
                })
            });
            let drawn = drawn?;
            shadows = shadow_warnings(&path, said);
            shadows.extend(lowered);
            shadows.extend(as_picture);
            shadows.extend(middle);
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let bytes = drawn.len();
            held = super::exports::place(download.is_some(), &path, drawn)?;
            Ok(json!({"path": path, "bytes": bytes}))
        })();
        // What the size limit did, and layers drawn without their cast shadows, are said of a
        // file written.
        let sized = if written.is_ok() { sized } else { Vec::new() };
        super::exports::drawn_with_notes(std::slice::from_ref(&map), sized, shadows, written, path)
            .map(|wrote| keeping_first_lock(Wrote { download: held, ..wrote }, first_lock, map, export.camera, export.height))
    }))
}

/// `share.exportMap` to a GeoTIFF: the view drawn as data (its layers and labels, without the
/// scale bar and credits, which sit on the screen), RGB (a drawn view is opaque), placed on the
/// ground in the map's projection, the credits in its Copyright tag. What may have left gaps in
/// it (tiles still on their way, tile layers that failed) is said: on the ground a gap looks like
/// data; so is a size that holds only the middle of the view (`middle`, #4600), or a lowered dpi. A turned view is
/// drawn north up over the box around it, and says so; a tilted view, the globe and a map of
/// another body are refused, as no grid of square pixels in one coordinate system holds them.
fn geotiff_work(
    s: &Session,
    path: String,
    view: View,
    cog: bool,
    (sized, middle): (Vec<(rustgis_data::diagnostics::Severity, String)>, Vec<Note>),
) -> Result<Work, String> {
    let m = s.map();
    let crs = map_crs(m)?;
    if view.camera.pitch.abs() > 1e-6 {
        return Err(format!(
            "the map is tilted {:.0}°: a GeoTIFF needs it looking straight down (pitch 0), or export a PNG",
            view.camera.pitch
        ));
    }
    let mut view = view;
    let mut notices = Vec::new();
    let bearing = view.camera.bearing;
    let turned = is_turned(bearing);
    if turned {
        view = north_up_box(view);
        notices.push((
            rustgis_data::diagnostics::Severity::Info,
            format!("{path}: the map is turned {bearing:.0}°, so the GeoTIFF is drawn north up over the box around the view"),
        ));
    }
    // A turned view's box is larger than the view: said, as the fix differs.
    fits_pixels(&view, turned)?;
    let name = m.name.clone();
    let mut map = m.detached();
    let first_lock = first_export_lock(s);
    let download = s.download_room()?;
    fits_memory(&path, &view, 16, 0, download)?;
    Ok(Box::new(move || {
        let mut notices = notices;
        let mut gaps = Vec::new();
        let mut held = None;
        let mut copyright_loss = None;
        let written = (|| {
            let placed = rustgis_render::render_placed(&mut map, &view)?;
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            gaps = placed.gaps.into_iter().map(|note| note.prefixed(&path)).chain(middle).collect();
            let credits = placed.credits;
            // The drawn picture is dropped once its bands are made, before the raster's
            // statistics and the file's encoding.
            let mut r = placed_raster(&name, placed.pixmap, &view, crs)?;
            r.copyright = (!credits.is_empty()).then(|| credits.join(" | "));
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            let (bytes, tiled) = if cog {
                // Tiles go to the file as they are made (a download holds them all); its tiling
                // is in the answer, as Export Raster gives it.
                let c = if let Some(room) = download {
                    let (bytes, c) = room.encode(&path, |limit| rustgis_data::raster::cogwrite::write_with_info_within(&r, 0, limit))?;
                    held = Some(std::sync::Arc::new(bytes));
                    c
                } else {
                    rustgis_data::raster::cogwrite::write_file(&r, 0, Path::new(&path))
                        .map_err(|e| super::exports::data_error(&e, &path))?
                };
                (c.bytes, Some(json!({"overviews": c.levels.len().saturating_sub(1), "bigTiff": c.big})))
            } else {
                let bytes = match download {
                    Some(room) => room.encode(&path, |limit| rustgis_data::raster::geotiff::write_within(&r, 0, limit))?,
                    None => rustgis_data::raster::geotiff::write(&r, 0).map_err(|e| super::exports::data_error(&e, &path))?,
                };
                let len = bytes.len() as u64;
                held = super::exports::place(download.is_some(), &path, bytes)?;
                (len, None)
            };
            let mut out = json!({"path": path, "width": r.width, "height": r.height, "crs": crs.label(), "bytes": bytes});
            if let Some(t) = tiled {
                out["cog"] = t;
            }
            if let Some(c) = &r.copyright {
                out["copyright"] = json!(c);
                if let Some(note) = rustgis_data::raster::tag_text_loss(c) {
                    // Quoted (control characters escaped, so a service's credits can't reach a
                    // terminal raw) and cut short: the answer holds them whole.
                    let shown: String = c.chars().take(CREDITS_SHOWN).collect();
                    let more = if c.chars().count() > CREDITS_SHOWN { "…" } else { "" };
                    copyright_loss = Some(note.map_text(|text| format!("{path}: {text} (the credits: {shown:?}{more})")));
                }
            }
            Ok(out)
        })();
        // What the size limit did is said of a file written, first.
        if written.is_ok() {
            notices.splice(0..0, sized);
        }
        super::exports::drawn_with_notes(std::slice::from_ref(&map), notices, gaps, written, path).map(|mut wrote| {
            if let Some(note) = copyright_loss {
                wrote.notes.insert(0, note);
            }
            keeping_first_lock(Wrote { download: held, ..wrote }, first_lock, map, view.camera, view.height)
        })
    }))
}

/// The coordinate system a GeoTIFF of map `m`'s view is in: its flat projection's.
fn map_crs(m: &rustgis_map::Map) -> Result<Crs, String> {
    let body = m.body();
    if !body.is_earth() {
        return Err(format!("a map of {} can't be saved as a GeoTIFF yet: export a PNG", body.name));
    }
    match &m.projection {
        rustgis_map::Projection::Globe => {
            Err("the globe can't be saved as a GeoTIFF: switch to a flat projection (View › Projection), or export a PNG".into())
        }
        rustgis_map::Projection::WebMercator => Ok(Crs::WebMercator),
        rustgis_map::Projection::Engineering => Ok(Crs::Engineering),
        rustgis_map::Projection::Custom(code) => {
            let (proj4, label) = rustgis_map::projection::lookup(code)?;
            // An EPSG system is written by its code; any other by its definition.
            if let Some(n) = label.strip_prefix("EPSG:").and_then(|n| n.parse::<u32>().ok())
                && let Some(crs) = Crs::from_epsg(n)
            {
                return Ok(crs);
            }
            let shown = label.clone();
            // An ESRI code is drawn by its WKT, so it is written by it too: its PROJ definition can
            // place points elsewhere (World Miller by 21 km).
            let esri = label.strip_prefix("ESRI:").and_then(|n| n.parse().ok()).and_then(rustgis_data::raster::crs::esri_crs);
            let crs = match esri {
                Some(crs) => crs,
                None => Crs::custom_typed(rustgis_data::raster::crs::CustomCrs { proj4, label, ..Default::default() })?,
            };
            if !rustgis_data::raster::geotiff::describes(crs) {
                return Err(format!(
                    "the map's projection, {shown}, can't be described in a GeoTIFF: switch the map to an EPSG projection, or export a PNG"
                ));
            }
            Ok(crs)
        }
    }
}

/// The drawn view `pm` as an RGB raster placed on the ground: the view's centre at the image's
/// centre, each pixel `res / pixels_per_point` map units a side. A drawn view is opaque (its
/// background is filled), so it has no alpha band. While the bands are filled the picture is
/// held too, 16 bytes a pixel in all (about 1 GiB at 8192 a side); a machine that can't hold
/// them gets an error, not a crash.
fn placed_raster(name: &str, pm: tiny_skia::Pixmap, view: &View, crs: Crs) -> Result<rustgis_data::raster::Raster, String> {
    let (w, h) = (pm.width(), pm.height());
    let mut bands: Vec<Vec<f32>> = (0..3)
        .map(|_| rustgis_data::raster::grid::<f32>(w as usize, h as usize))
        .collect::<Result<_, _>>()
        .map_err(|e| format!("{name}: {e}"))?;
    for px in pm.pixels() {
        // tiny-skia keeps colours premultiplied; a file keeps them straight.
        let c = px.demultiply();
        for (band, v) in bands.iter_mut().zip([c.red(), c.green(), c.blue()]) {
            band.push(f32::from(v));
        }
    }
    drop(pm);
    let cam = view.camera;
    let cell = cam.res / view.pixels_per_point;
    // The renderer puts the centre at half the view's width in points, times the pixels per
    // point, unrounded: the corner is half the view from it, whatever whole number of pixels the
    // picture is.
    let transform = rustgis_data::raster::GeoTransform {
        origin_x: cam.center.x - view.width / 2.0 * cam.res,
        origin_y: cam.center.y + view.height / 2.0 * cam.res,
        pixel_width: cell,
        pixel_height: -cell,
    };
    let color = rustgis_data::raster::ColorHint::Rgb { alpha: false };
    rustgis_data::raster::Raster::new(name, w, h, bands, transform, crs, None, color, "UInt8").map_err(|e| e.to_string())
}

/// `share.exportLayer`: writes the features the definition query keeps (with `selectedOnly`, those
/// of them that are selected) to a file by its extension.
/// A streamed export reads the whole source, a chunk at a time where the source and format allow. Says
/// what the file couldn't hold: features without drawable geometry, a missing `.prj`, Z or M
/// values dropped on import, positions that are approximate or aren't longitude/latitude, field
/// names a Shapefile cuts.
pub(crate) fn layer_work(s: &Session, p: &Value) -> Result<Work, String> {
    let id = s.layer_id(p)?;
    let path = ps(p, "path").ok_or("path is required")?.to_string();
    // The layer as it is now: its features are shared, and a streamed one's source is read on the
    // export's thread.
    let l = s.map().layer(id).ok_or("no layer")?.clone();
    let asked = ps(p, "crs").map(str::trim).filter(|c| !c.is_empty()).map(Crs::parse_coded).transpose()?;
    // Checked now, so a bad table option is refused before the export starts.
    let ext = Path::new(&path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    let xy = xy_columns(p, &ext, &l)?;
    if xy && asked.is_some() {
        return Err(format!("{path}: xy writes longitude and latitude (WGS 84), so \"crs\" doesn't apply"));
    }
    if ext == "xlsx" && asked.is_some() {
        return Err(format!("{path}: an Excel file has no geometry, so \"crs\" doesn't apply"));
    }
    let gpkg = gpkg_table(p, &ext)?;
    let layout = parquet_layout(p, &ext)?;
    let parquet_given = parquet_keys_given(p);
    let compatibility = ps(p, "crs").and_then(|text| asked.and_then(|crs| rustgis_data::raster::wkt::typed_crs_note(text, crs)));
    let (boxes, map) = (s.constructions.clone(), s.map().instance_id());
    let project = s.project.coordinate_system;
    let download = s.download_room()?;
    let only = selected_only(p, &l)?;
    let unused = if only { 0 } else { l.selected_count() };
    // The browser downloads the file: nothing is written over a source.
    #[cfg(not(target_arch = "wasm32"))]
    {
        let own = Own {
            kind: "layer",
            name: &l.name,
            files: [l.gpkg.as_ref().map(|g| g.path.as_str()), l.linked_file(), l.dataset.source.as_deref()].into_iter().flatten().collect(),
            table: l.gpkg.as_ref().map(|g| g.table.as_str()).or_else(|| l.linked_table()),
        };
        refuse_own_source(s, &path, &gpkg, download.is_some(), &own)?;
    }
    Ok(Box::new(move || {
        let only = only.then(|| ids_to_export(&l)).transpose()?;
        let note = match &only {
            Some(ids) => boxes.export_notes_of(map, &l, ids)?,
            None => boxes.export_notes(map, &l)?,
        };
        let mut wrote = write_layer((&l, only.as_ref()), &path, &path, asked, project, (gpkg, layout, parquet_given, xy), download)?;
        if unused > 0 {
            wrote.notes.push(unused_selection_note(&path, &l.name, unused));
        }
        wrote.notes.extend(note);
        if let Some(note) = compatibility {
            wrote.notes.insert(0, note.prefixed("crs"));
        }
        Ok(wrote)
    }))
}

/// What an export of layer `layer` to `to` says of its selection of `unused` features, all being
/// written.
pub(crate) fn unused_selection_note(to: &str, layer: &str, unused: usize) -> Note {
    Note::plain(format!(
        "{to}: the selection on {layer} ({unused} selected) was not used: selectedOnly exports the selected features alone"
    ))
}

/// What a whole read of layer `layer` for the export to `file` did to its dates: values read as
/// empty because they weren't dates, and date-times rounded to the microsecond
/// ([`rustgis_map::Unreadable`]). Every export of a layer read in place says them, the browser's
/// download too.
pub fn read_date_notes(file: &str, layer: &str, lost: &rustgis_map::Unreadable) -> Vec<rustgis_data::loss::Note> {
    let empty = lost.dates.iter().map(|n| n.clone().map_text(|n| format!("{file}: {layer}: {n} (empty in the export)")));
    empty.chain(lost.rounded.iter().map(|n| n.clone().map_text(|n| format!("{file}: {layer}: {n} when read for the export")))).collect()
}

/// The complete diagnostics from a whole read made for an export, including metadata losses
/// discovered by a temporary source opening that the live layer never received.
pub fn read_notes(file: &str, layer: &str, lost: &rustgis_map::Unreadable) -> rustgis_data::loss::Notes {
    let mut notes: rustgis_data::loss::Notes = read_date_notes(file, layer, lost).into_iter().collect();
    notes.extend(lost.messages.iter().cloned().map(|n| n.prefixed(file)));
    notes
}

/// A counted source Z/M diagnostic replaces only the equivalent generic export warning.
/// Resident/older layers and custom providers without that diagnostic keep their warning.
pub fn coalesce_read_zm(notes: &mut rustgis_data::loss::Notes, file: &str, ds: &rustgis_data::Dataset, lost: &rustgis_map::Unreadable) {
    if lost.zm_noted
        && let Some(generic) = rustgis_data::zm_export_note([ds], file)
    {
        notes.retain(|note| *note != generic);
    }
}

/// What a GeoPackage export of `ds` says of its dates: date-times written in UTC, and text in
/// date fields that isn't a date, and rounded to the millisecond, and of values in yes/no fields
/// that aren't yes or no, written empty; for a FlatGeobuf, its date fields with no values. Nothing for
/// another format, or when there was none.
pub fn gpkg_dates_note(ds: &rustgis_data::Dataset, ext: &str, path: &str) -> Vec<rustgis_data::loss::Note> {
    use rustgis_data::io::{
        fine_dates, fine_dates_note, offset_dates, text_in_dates, text_in_dates_note, unheld_yes_no, unheld_yes_no_note, utc_dates_note,
    };
    if ext == "fgb" {
        return rustgis_data::io::fgb_empty_dates_note(&ds.fields, &rustgis_data::io::written_values(ds.features.rows(), &ds.fields), path)
            .map(rustgis_data::loss::Note::plain)
            .into_iter()
            .collect();
    }
    if ext != "gpkg" {
        return Vec::new();
    }
    let utc = utc_dates_note(&ds.fields, &offset_dates(ds.features.rows(), &ds.fields), path);
    let fine = fine_dates_note(&ds.fields, &fine_dates(ds.features.rows(), &ds.fields), path);
    let yes_no = unheld_yes_no_note(&ds.fields, &unheld_yes_no(ds), path);
    utc.into_iter()
        .chain(fine)
        .chain(text_in_dates_note(&ds.fields, &text_in_dates(ds.features.rows(), &ds.fields), path))
        .chain(yes_no)
        .collect()
}

/// Count numeric losses before committing the file. FlatGeobuf counts in its writer,
/// since a feature that loses its geometry in reprojection writes no attributes.
pub fn export_numbers_notes(ds: &rustgis_data::Dataset, ext: &str, path: &str) -> Result<Vec<rustgis_data::loss::Note>, String> {
    use rustgis_data::io::{rounded_whole_numbers, rounded_whole_numbers_note};
    let rounded = rounded_whole_numbers(ds.features.rows(), &ds.fields, ext).map_err(|e| e.to_string())?;
    let unfit = if matches!(ext, "parquet" | "geoparquet") {
        let note = rustgis_data::source::parquet::values_note(ds, path);
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        note
    } else {
        None
    };
    Ok(unfit.into_iter().chain(rounded_whole_numbers_note(&ds.fields, &rounded, path)).collect())
}

/// Writes layer `l` to `path` in `asked`, or in the format's default system (using `project` for a
/// layer with no system of its own). When `ids` is `Some`, only features with those ids that pass
/// the definition query are written (`None` writes every feature the query keeps; see
/// [`rustgis_data::export::Keep`]). A GeoPackage table goes where `gpkg` says. With `download`,
/// the file is built in memory within that room and returned instead ([`Wrote::download`]). With
/// `xy`, an Excel file of points has their longitude and latitude ([`xy_columns`]).
/// Notices name the output `shown` (either `path`, or the temporary file's upload name).
pub(crate) fn write_layer(
    (l, ids): (&rustgis_map::Layer, Option<&std::collections::HashSet<u64>>),
    path: &str,
    shown: &str,
    asked: Option<Crs>,
    project: Option<Crs>,
    (gpkg, layout, parquet_given, xy): (GpkgTable, ParquetLayout, bool, bool),
    download: Option<Room>,
) -> Result<Wrote, String> {
    let ext = Path::new(&path).extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
    // A layer read in place from the GeoPackage it goes into is read whole first: SQLite can't
    // write a file while the same export is reading it.
    let from_target = gpkg.mode != GpkgMode::NewFile
        && l.source.as_ref().and_then(|src| src.path.as_deref()).is_some_and(|src| same_file(Path::new(src), Path::new(&path)));
    // A streamed layer exports its whole source, not the features read for the view: a chunk at
    // a time where the source and format allow, so its size isn't limited by memory.
    // A download is made whole, in memory.
    let chunks =
        if download.is_none() && l.is_streamed() && rustgis_data::export::streams(&ext) && !from_target { l.chunk_export()? } else { None };
    let mut held = None;
    use std::borrow::Cow;
    let (mut whole, unreadable) = if l.is_streamed() && chunks.is_none() {
        let (dataset, unreadable) = match download {
            Some(room) => super::exports::read_for_download(l, room)?,
            None => l.load_all_counted()?,
        };
        (Cow::Owned(dataset), unreadable)
    } else {
        (Cow::Borrowed(&l.dataset), rustgis_map::Unreadable::default())
    };
    let query = l.definition_query.as_deref();
    let keep = rustgis_data::export::Keep { query, ids, unread: unreadable.rows };
    // An in-memory layer with a definition query or selected-id filter streams through a bounded
    // chunk adapter on desktop formats that support chunked writing, avoiding a ~1x dataset clone
    // in `filter_dataset`. Keep `.shp` on the whole-layer path so `shapefile_geometry_notes` still
    // inspects kept rows, and keep untyped layers on the whole-layer path so `first_kind` never
    // infers a geometry type from an excluded row before the definition query runs.
    let stream_in_memory = download.is_none()
        && !l.is_streamed()
        && chunks.is_none()
        && rustgis_data::export::streams(&ext)
        && ext != "shp"
        && l.dataset.geometry_type != rustgis_data::GeometryType::None
        && (ids.is_some() || query.is_some_and(|q| !q.trim().is_empty()));
    let mut query_report = if chunks.is_none() && !stream_in_memory {
        rustgis_data::export::filter_dataset(&mut whole, keep).map_err(|e| e.to_string())?
    } else {
        Default::default()
    };
    let unread = unreadable.rows;
    let ds = chunks.as_ref().map_or(whole.as_ref(), |(_, layer)| layer);
    // GeoJSON, KML, GPX and CSV are longitude/latitude (CSV takes another when asked); the others
    // keep the layer's own system unless told another, or take the project's when it has none.
    let (crs, default_note) = match asked {
        Some(c) => (c, None),
        // The system of the two columns.
        None if xy => (Crs::LonLat, None),
        None => rustgis_data::io::default_export_in(ds, path, project),
    };
    // Another body's layer projected onto another ellipsoid would be wrong data, not a wrong name.
    if let Some(e) = rustgis_data::export_error(ds, crs) {
        return Err(format!("{path}: {e}"));
    }
    let parquet = matches!(ext.as_str(), "parquet" | "geoparquet");
    // A definition query that reads `@row_number` picks rows by their place in the layer, so a
    // GeoParquet keeps the layer's order on every path, which the export says.
    let row_order_kept = parquet
        && layout.spatial_order()
        && ds.geometry_type != rustgis_data::GeometryType::None
        && rustgis_data::export::spatial_order_kept_by(query);
    let layout = if row_order_kept { ParquetLayout { spatial_order: Some(false), ..layout } } else { layout };
    // Whether a CSV has coordinate columns: a streamed layer that declares no type takes its
    // first geometry's, which the chunks written say.
    let mut csv_points = ds.geometry_type == rustgis_data::GeometryType::Point;
    let lonlat_extent;
    let declaration_changes;
    let mut stream_zm_noted = false;
    let streamed_export = chunks.is_some() || stream_in_memory;
    // The type the file was written with: a streamed layer that declares none takes its first
    // geometry's.
    let mut written_geometry = ds.geometry_type;
    let (written, left_out, skipped, table, unfit, null_numbers, moved, format_notes, dates) = if streamed_export {
        let ((e, table), layer) = match &chunks {
            Some((src, layer)) => (
                rustgis_data::export::write_source_filtered(src.as_ref(), layer, Path::new(&path), crs, &gpkg, layout, keep)
                    .map_err(|e| super::exports::data_error(&e, path))?,
                layer,
            ),
            None => (
                rustgis_data::export::write_dataset_filtered(&l.dataset, Path::new(&path), crs, &gpkg, layout, keep)
                    .map_err(|e| super::exports::data_error(&e, path))?,
                &l.dataset,
            ),
        };
        query_report = e.query;
        written_geometry = e.written_geometry.unwrap_or(written_geometry);
        declaration_changes = e.declaration_changes;
        let shape_or_xml = matches!(ext.as_str(), "shp" | "kml" | "kmz" | "gpx");
        lonlat_extent = e.lonlat_extent;
        if shape_or_xml && lonlat_extent.is_some() {
            stream_zm_noted = e.read_notes.iter().any(|n| n.loss == Some(rustgis_data::loss::LossCode::DroppedZm));
        }
        csv_points |= e.csv.points;
        // Counted as the chunks were written, as the layer holds none of them.
        let unfit = rustgis_data::source::parquet::unfit_note(&layer.fields, &e.unfit, path);
        let moved = rustgis_data::web_mercator_moved_note(path, &layer.name, e.beyond_web_mercator);
        let mut dates: rustgis_data::loss::Notes = rustgis_data::source::unread_dates_note(&layer.fields, &e.unread_dates)
            .map(|n| n.map_text(|n| format!("{path}: {}: {n} (empty in the export)", layer.name)))
            .into_iter()
            .collect();
        dates.extend(
            rustgis_data::source::rounded_dates_note(&layer.fields, &e.rounded_dates)
                .map(|n| n.map_text(|n| format!("{path}: {}: {n} when read for the export", layer.name))),
        );
        dates.extend(
            rustgis_data::source::null_text_note(&layer.fields, &e.null_text)
                .map(|n| n.map_text(|n| format!("{path}: {}: {n} (empty in the export)", layer.name))),
        );
        dates.extend(
            rustgis_data::source::not_utf8_note(&layer.fields, &e.not_utf8, e.not_utf8_in)
                .map(|n| n.prefixed(&format!("{path}: {}", layer.name))),
        );
        dates.extend(rustgis_data::io::utc_dates_note(&layer.fields, &e.utc_dates, path));
        dates.extend(rustgis_data::io::fine_dates_note(&layer.fields, &e.fine_dates, path));
        dates.extend(rustgis_data::io::text_in_dates_note(&layer.fields, &e.text_in_dates, path));
        dates.extend(rustgis_data::io::unheld_yes_no_note(&layer.fields, &e.unheld_yes_no, path));
        dates.extend(rustgis_data::io::rounded_whole_numbers_note(&layer.fields, &e.rounded_numbers, path));
        if ext == "fgb" {
            dates.extend(rustgis_data::io::fgb_empty_dates_note(&layer.fields, &e.written_values, path));
        }
        dates.extend(e.date_messages.iter().map(|n| n.clone().map_text(|t| format!("{path}: {t}"))));
        dates.extend(e.read_notes.iter().map(|n| n.clone().map_text(|t| format!("{path}: {}: {t} when read for the export", layer.name))));
        if shape_or_xml && lonlat_extent.is_some() {
            dates.extend(l.added_source_fields_note(&layer.fields).map(|n| n.prefixed(&format!("{path}: {}", layer.name))));
        }
        let mut format_notes: rustgis_data::loss::Notes = e.csv.notes(&ds.fields, path).into();
        format_notes.extend(e.csv.coordinates_note_in(&ds.fields, path, crs));
        format_notes.extend(rustgis_data::io::unplaced_export_note(path, &layer.name, e.unplaced, crs));
        // Text that reading the file back changes: CSV reads a blank cell as null; KML and GPX trim
        // their values.
        format_notes.extend(e.text.notes(&ds.fields, path));
        format_notes.extend(e.format_notes);
        // A layer read in place is written as its source gives it, a chunk at a time, so its rows
        // can't be reordered without holding them all.
        if parquet && chunks.is_some() && layout.spatial_order() && written_geometry != rustgis_data::GeometryType::None {
            format_notes.push(Note::plain(format!(
                "{path}: {}: the rows are in the order the layer is read in place, not reordered by location",
                layer.name
            )));
        }
        (e.written, e.left_out, e.skipped, table, unfit, e.null_numbers, moved, format_notes, dates)
    } else {
        // The places as two more columns, before the attributes.
        let data_error = |e| super::exports::data_error(&e, path);
        let placed = if xy { Some(rustgis_data::io::PlacedSheet::of(ds).map_err(data_error)?) } else { None };
        let (mut format_notes, placed_in) = match &placed {
            Some(sheet) => sheet.notes(path).map(|(notes, extent)| (notes.into(), Some(extent))).map_err(data_error)?,
            None => {
                let name = rustgis_data::io::name_field(ds);
                (rustgis_data::io::export_losses_notes_in(ds, &ext, name, path, crs).map_err(|e| e.to_string())?, None)
            }
        };
        let numbers = export_numbers_notes(ds, &ext, path)?;
        // The layer's box in longitude/latitude comes back with the write, taken from the places
        // converted for the file when it is written there, so each is converted once.
        let (written, lonlat) = if let Some(room) = download {
            let (bytes, left_out, notes, lonlat) = room.encode(path, |limit| match &placed {
                Some(sheet) => Ok((sheet.bytes(limit)?, 0, Vec::new(), rustgis_geom::Extent::EMPTY)),
                None => rustgis_data::io::write_bytes_noted_within(ds, &ext, crs, path, layout, limit),
            })?;
            held = Some(std::sync::Arc::new(bytes));
            (PathWritten { left_out, table: None, notes, declaration_changes: DeclarationChanges::Unchanged }, lonlat)
        } else if let Some(sheet) = &placed {
            sheet.write(Path::new(&path)).map_err(data_error)?;
            let written = PathWritten { left_out: 0, table: None, notes: Vec::new(), declaration_changes: DeclarationChanges::Unchanged };
            (written, rustgis_geom::Extent::EMPTY)
        } else {
            rustgis_data::io::write_path_placed(ds, Path::new(&path), crs, &gpkg, layout)
                .map_err(|e| super::exports::data_error(&e, path))?
        };
        lonlat_extent = Some(placed_in.unwrap_or(lonlat));
        let PathWritten { left_out, table, notes, declaration_changes: changes } = written;
        declaration_changes = changes;
        // What the writer says of the file: features left out, values changed, old parts kept.
        format_notes.extend(notes);
        let null_numbers = rustgis_data::export::numbers_written_as_null(&ds.features, &ds.fields, &ext);
        let mut dates = read_notes(path, &ds.name, &unreadable);
        dates.extend(gpkg_dates_note(ds, &ext, path));
        dates.extend(numbers);
        (ds.features.len().saturating_sub(left_out), left_out, unread, table, None, null_numbers, None, format_notes, dates)
    };
    // Use the extent of the rows kept by the export when available. Streamed writers count
    // vertices moved in Web Mercator separately, so pass metadata-only (empty-rows) datasets to
    // `export_notes` on the streamed branch to avoid scanning unfiltered features (#4975).
    let extent = lonlat_extent.unwrap_or_else(|| l.extent());
    let streamed_meta = streamed_export.then(|| {
        let mut meta = rustgis_data::Dataset::new(ds.name.clone(), ds.geometry_type, ds.fields.clone());
        meta.crs = ds.crs;
        meta.held_in = ds.held_in;
        meta.zm_dropped = ds.zm_dropped;
        meta
    });
    let notes_ds = streamed_meta.as_ref().unwrap_or(ds);
    let zm_held = if parquet { layout.zm_held() } else { rustgis_data::ZmHeld::of(&ext) };
    let mut notes: rustgis_data::loss::Notes = rustgis_data::export_notes_holding([(notes_ds, extent)], path, crs, zm_held);
    coalesce_read_zm(&mut notes, path, notes_ds, &unreadable);
    if stream_zm_noted && let Some(generic) = rustgis_data::zm_export_note([notes_ds], path) {
        notes.retain(|note| *note != generic);
    }
    notes.extend(default_note);
    let csv_type = if csv_points { rustgis_data::GeometryType::Point } else { ds.geometry_type };
    notes.extend(rustgis_data::io::csv_system_note(path, csv_type, crs));
    notes.extend(moved);
    // A Shapefile (`.shp`, or zipped to `.zip`) cuts field names to dBase's.
    let shapefile = matches!(ext.as_str(), "shp" | "zip");
    let mut dbf_notes = rustgis_data::loss::Notes::new();
    if shapefile {
        dbf_notes.extend(rustgis_data::io::shapefile_names_note(&ds.fields, path));
        if !streamed_export {
            dbf_notes.extend(rustgis_data::io::shapefile_geometry_notes(ds, path, crs));
        }
    }
    if ext == "gpkg" {
        dbf_notes.extend(rustgis_data::io::geopackage_names_note(&ds.fields, path));
    }
    dbf_notes.extend(rustgis_data::io::dates_as_text_note(&ds.fields, path));
    // FlatGeobuf, KML, GPX and Shapefile hold features with geometry only (a Shapefile, only
    // geometry it can draw, of the layer's kind).
    let mut said = rustgis_data::loss::Notes::new();
    said.extend(rustgis_data::io::left_out_note(path, &ext, left_out));
    said.extend(format_notes);
    if row_order_kept {
        said.push(Note::plain(format!(
            "{path}: {}: the rows are in the layer's order, not reordered by location, as the definition query reads @row_number",
            ds.name
        )));
    }
    // A table without geometry is written as plain Parquet, which has no GeoParquet version.
    if parquet && written_geometry == rustgis_data::GeometryType::None && parquet_given {
        said.push(Note::plain(format!(
            "{path}: the layer has no geometry, so it was written as plain Parquet: geoparquet, covering and spatialOrder don't apply"
        )));
    }
    if skipped > 0 {
        said.push(super::whole::unread_note(path, skipped));
    }
    said.extend(notes);
    said.extend(dbf_notes);
    said.extend(unfit);
    said.extend(dates);
    if shapefile && rustgis_data::raster::wkt::to_wkt(crs).is_none() {
        said.push(rustgis_data::loss::Note::loss(
            rustgis_data::loss::LossCode::DroppedCrsName,
            format!("{path}: no .prj written, as {} has no WKT form", crs.label()),
        ));
    }
    said.push(format!("Exported {path}"));
    let mut answer = json!({"path": path, "features": written, "leftOut": left_out, "filtered": query_report.filtered, "crs": crs.label()});
    // Publishing reads it: a definition query skipped sends every feature.
    if let Some(error) = &query_report.parse_error {
        answer["queryError"] = json!(error);
    }
    // The table written, said and put in the answer once the export lands, where the session
    // (layers reading a replaced table) is at hand.
    let written_path = Some(path.to_string());
    let path = shown.to_string();
    let default = ds.name.clone();
    let mut refused_notes = table.iter().flat_map(|t| table_refused_notes(&path, &gpkg, &default, t)).collect::<Notes>();
    let declaration_note = declaration_change_note(&path, None, &declaration_changes);
    refused_notes.extend(declaration_note.iter().map(NoticeText::english));
    if let Some(note) = null_numbers_note(&path, null_numbers) {
        refused_notes.push(Note::loss(LossCode::DroppedValue, note.english()));
    }
    let query_note = match ids {
        Some(_) if query_report.filtered > 0 => Some(QueryExportNote {
            text: NoticeText::format(
                "{path}: the definition query on {layer} left out {count} of the selected features",
                [("path", path.clone().into()), ("layer", l.name.clone().into()), ("count", query_report.filtered.to_string().into())],
            ),
            loss: None,
        }),
        _ => query_export_note(&path, &l.name, &query_report),
    };
    if let Some(note) = &query_note {
        refused_notes.push(note.note());
    }
    let then: Option<super::exports::Then> = if table.is_some() || null_numbers > 0 || query_note.is_some() || declaration_note.is_some() {
        Some(Box::new(move |s: &mut Session, out: &mut Value| {
            notify_written_query(s, query_note);
            report_declaration_change(s, declaration_note);
            notify_null_numbers(s, &path, null_numbers);
            if let Some(t) = table {
                report_table(s, &path, &gpkg, &default, Some(t), out);
            }
            Ok(())
        }) as super::exports::Then)
    } else {
        None
    };
    Ok(Wrote {
        answer,
        diagnostics: Vec::new(),
        refused_notes,
        notes: said,
        written_path,
        download: held,
        then,
        #[cfg(not(target_arch = "wasm32"))]
        owner: None,
        #[cfg(not(target_arch = "wasm32"))]
        crs_used: Vec::new(),
        #[cfg(not(target_arch = "wasm32"))]
        crs_converted: Vec::new(),
    })
}

/// The export's query notice: a coded loss (`AssumedNoQuery`) when the definition query could not
/// be read and was skipped, or plain text when it intentionally left out rows.
pub(crate) struct QueryExportNote {
    text: crate::notice_text::NoticeText,
    loss: Option<rustgis_data::loss::LossCode>,
}

impl QueryExportNote {
    pub(crate) fn note(&self) -> rustgis_data::loss::Note {
        rustgis_data::loss::Note { loss: self.loss, text: self.text.english(), tally: None }
    }
}

/// Reports a definition query's exclusions or parse error after a download is offered.
pub fn notify_export_query(s: &mut Session, path: &str, layer: &str, report: &rustgis_data::export::QueryReport) {
    notify_written_query(s, query_export_note(path, layer, report));
}

/// Emits an export's query notice with its loss code (when the query failed to read).
pub(crate) fn notify_query_note(s: &mut Session, note: Option<QueryExportNote>) {
    if let Some(note) = note {
        match note.loss {
            Some(code) => s.notify_loss(code, note.text),
            None => s.notify_text(note.text, false),
        }
    }
}

/// Retains a completed export's query notice even if a later command rolls back the session.
pub(crate) fn notify_written_query(s: &mut Session, note: Option<QueryExportNote>) {
    if let Some(note) = note {
        let mark = s.notice_mark();
        notify_query_note(s, Some(note));
        s.retain_written_notices(mark);
    }
}

/// The export's query notice, also included if delivery of a completed write is refused.
pub(crate) fn query_export_note(path: &str, layer: &str, report: &rustgis_data::export::QueryReport) -> Option<QueryExportNote> {
    if let Some(error) = &report.parse_error {
        return Some(QueryExportNote {
            text: NoticeText::format(
                "{path}: the definition query on {layer} could not be read ({error}) and was skipped during export",
                [("path", path.to_string().into()), ("layer", layer.to_string().into()), ("error", error.clone().into())],
            ),
            loss: Some(rustgis_data::loss::LossCode::AssumedNoQuery),
        });
    }
    (report.filtered > 0).then(|| QueryExportNote {
        text: NoticeText::format(
            "{path}: the definition query on {layer} left out {count} of the source features",
            [("path", path.to_string().into()), ("layer", layer.to_string().into()), ("count", report.filtered.to_string().into())],
        ),
        loss: None,
    })
}

/// Reports numeric loss after the file has been written, keeping the output path literal in
/// translated interface text. A clean export emits no loss notice.
pub fn notify_null_numbers(s: &mut Session, path: &str, count: usize) {
    if let Some(note) = null_numbers_note(path, count) {
        let mark = s.notice_mark();
        // Each such value is lost from the file.
        s.notify_loss(rustgis_data::loss::LossCode::DroppedValue, note);
        s.retain_written_notices(mark);
    }
}

pub(crate) fn null_numbers_note(path: &str, count: usize) -> Option<crate::notice_text::NoticeText> {
    (count > 0).then(|| {
        crate::notice_text::NoticeText::format(
            "{path}: {count} attribute value(s) that aren't finite numbers (NaN or infinity) were written as null",
            [("path", path.to_string().into()), ("count", count.to_string().into())],
        )
    })
}

/// Whether `a` and `b` are the same existing file.
fn same_file(a: &Path, b: &Path) -> bool {
    matches!((std::fs::canonicalize(a), std::fs::canonicalize(b)), (Ok(a), Ok(b)) if a == b)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use serde_json::json;

    #[test]
    fn map_work_refuses_non_numeric_dimensions() {
        let s = crate::Session::new(crate::Project::default());
        for key in ["width", "height", "dpi"] {
            let p = json!({"path": "map.png", (key): "abc"});
            let error = super::map_work(&s, &p).err().unwrap();
            assert!(error.contains(key) && error.contains("finite number"), "{error}");
        }
    }

    /// On the desktop too, an export past the memory there is is refused, with what to do.
    #[test]
    fn a_map_past_the_memory_there_is_is_refused() {
        let camera = crate::Session::new(crate::Project::default()).map().camera;
        let view = super::export_view(camera, (800.0, 600.0), Some(2000.0), Some(1000.0), Some(192.0));
        let fits = |each, most| super::fits_bytes("map.png", &view, (each, 0), most, "RustGIS can plan for on this device now", "");
        fits(4, 32_000_000).unwrap();
        let e = fits(4, 31_999_999).unwrap_err();
        assert!(e.contains("drawing 4000 × 2000 pixels takes about 31 MiB, more than the 30 MiB RustGIS can plan for"), "{e}");
        assert!(e.contains("give a smaller width, height or dpi"), "{e}");
        assert!(fits(16, 32_000_000).is_err(), "a GeoTIFF's bands count");
    }

    #[test]
    fn filtered_streamed_export_ignores_excluded_high_latitude_vertices_in_notices() {
        let mut s = crate::Session::new(crate::Project::default());
        let mut ds = rustgis_data::Dataset::new(
            "Pts",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("keep", rustgis_data::FieldType::Integer)],
        );
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 10.0))), vec![rustgis_data::Value::Int(1)]);
        ds.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 89.0))), vec![rustgis_data::Value::Int(0)]);
        let id = s.map_mut().add_dataset(ds);
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "keep = 1"})).unwrap();
        let dir = std::env::temp_dir().join(format!("rustgis-filtered-export-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let out = dir.join("kept.fgb");
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": out.to_string_lossy(), "crs": "EPSG:3857"})).unwrap();
        let notices = s.notices_since(mark);
        assert!(
            !notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedPosition)),
            "excluded lat=89 point must not produce a Web Mercator movement notice: {:?}",
            notices.iter().map(|n| (&n.text, n.loss())).collect::<Vec<_>>()
        );
        // Clean/lossy contrast: including the lat=89 point produces ChangedPosition.
        s.run("layer.definitionQuery", &json!({"layer": id, "where": "keep = 0"})).unwrap();
        let out_lossy = dir.join("high_lat.fgb");
        let mark = s.notice_mark();
        s.run("share.exportLayer", &json!({"layer": id, "path": out_lossy.to_string_lossy(), "crs": "EPSG:3857"})).unwrap();
        let notices = s.notices_since(mark);
        assert!(
            notices.iter().any(|n| n.loss() == Some(rustgis_data::loss::LossCode::ChangedPosition)),
            "included lat=89 point must produce ChangedPosition: {:?}",
            notices.iter().map(|n| (&n.text, n.loss())).collect::<Vec<_>>()
        );

        // Filtered extent check: an excluded out-of-range longitude (200, 10) must not trigger
        // out-of-place notices on streamed formats, and all streamed in-memory formats succeed.
        let mut pts2 = rustgis_data::Dataset::new(
            "PtsExtent",
            rustgis_data::GeometryType::Point,
            vec![rustgis_data::Field::new("keep", rustgis_data::FieldType::Integer)],
        );
        pts2.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(0.0, 10.0))), vec![rustgis_data::Value::Int(1)]);
        pts2.push(Some(rustgis_data::Geometry::Point(rustgis_geom::Coord::new(200.0, 10.0))), vec![rustgis_data::Value::Int(0)]);
        let id2 = s.map_mut().add_dataset(pts2);
        s.run("layer.definitionQuery", &json!({"layer": id2, "where": "keep = 1"})).unwrap();
        for ext in ["fgb", "geojson", "kml", "gpx", "parquet", "gpkg", "csv"] {
            let p = dir.join(format!("filtered.{ext}"));
            let mark = s.notice_mark();
            let res = s.run("share.exportLayer", &json!({"layer": id2, "path": p.to_string_lossy()})).unwrap();
            assert_eq!(res["features"].as_u64(), Some(1), "{ext}: {res}");
            let notices = s.notices_since(mark);
            assert!(
                !notices.iter().any(|n| n.text.contains("outside")),
                "{ext}: excluded out-of-range point leaked into extent notice: {:?}",
                notices.iter().map(|n| &n.text).collect::<Vec<_>>()
            );
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
