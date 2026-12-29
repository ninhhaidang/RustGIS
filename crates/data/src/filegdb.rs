//! Esri File Geodatabases (a `.gdb` folder), read without GDAL: every feature class and table, with
//! their fields and coordinate system.
//!
//! The format is ESRI's own and undocumented; this follows the description published by the GDAL
//! project (`dump_gdbtable`'s FGDB-Spec). A geodatabase is a folder of tables, `aXXXXXXXX.gdbtable`
//! (fields and rows) with `aXXXXXXXX.gdbtablx` (where each row starts), numbered by their row in
//! the system catalog, `a00000001.gdbtable`.
//!
//! Points, lines and polygons keep the heights (Z) and measures (M) of their vertices, in the
//! vertical system their WKT names. A multipatch (3D surfaces, such as the buildings of
//! swissBUILDINGS3D) becomes its footprint: the union of its faces seen from above, with its lowest
//! and highest Z in the fields `z_min` and `z_max`, and the difference in `height` (an extrusion
//! stands it up by it).
//! In the browser, where a panic in the union can't be caught, a multipatch is the hull of its
//! points. Curves are drawn as straight segments between their ends.
//! Compressed tables, tables with standalone raster fields and the newer sparse row layouts aren't
//! read: they give [`DataError::Unsupported`], and the caller can read them through GDAL's vector
//! driver instead. Raster datasets (a catalog entry accompanied by its internal `fras_ras_`,
//! `fras_aux_`, `fras_blk_` and `fras_bnd_` storage tables) aren't decoded natively — GDAL's raster
//! route reads them when GDAL 3.7+ is installed — so their `fras_*` storage tables are left out
//! and their dataset names are returned in [`Read::rasters`].
//!
//! Files are hostile input: every count and offset is checked, rows that can't be read are skipped
//! and counted.

use crate::footprint::{Hull, P3, UNIONS};
use crate::raster::{Crs, Transformer};
use crate::{DataError, Dataset, Field, FieldType, Geometry, GeometryType, ReadReport, Result, Value, Zm};
use rustgis_geom::Coord;
use std::path::Path;

/// The largest table read (its `.gdbtable` is read whole).
pub const MAX_TABLE_BYTES: usize = if cfg!(target_arch = "wasm32") { 512 << 20 } else { 2 << 30 };
/// Most tables read from one geodatabase; those past it are said ([`cut_to_limit`]).
const MAX_TABLES: usize = 512;
/// Most names the notice of the tables past [`MAX_TABLES`] gives; the rest are counted.
const NAMED_PAST_LIMIT: usize = 5;
/// Most fields a table may have.
const MAX_FIELDS: usize = 4096;
/// Most parts and points one geometry may have (its blob's length bounds them first).
const MAX_PARTS: u64 = 1 << 24;
/// The `GDB_Items` type of a network dataset.
const NETWORK_DATASET: &str = "{7771FC7D-A38B-4FD3-8225-639D17E9A131}";
/// Most faces of one multipatch merged into its footprint; beyond, its outline is its points' hull.
const MAX_FACES: usize = 200_000;
/// Most faces merged for one table, whatever its rows ask: past it, multipatches are hulls, so a
/// crafted table can't make loading take hours.
const MAX_TABLE_FACES: usize = if cfg!(target_arch = "wasm32") { 500_000 } else { 4_000_000 };

/// Whether a folder is a File Geodatabase: named `.gdb`, holding a system catalog.
pub fn is_geodatabase(dir: &Path) -> bool {
    crate::source::is_gdb_name(&dir.to_string_lossy()) && dir.join("a00000001.gdbtable").is_file()
}

/// What a geodatabase gave: its layers, the tables that couldn't be read (by name, with why)
/// which GDAL may read instead, and its raster datasets (by name, in catalog order), which
/// the caller can read through GDAL's raster route.
#[derive(Debug, Default)]
pub struct Read {
    pub layers: Vec<(Dataset, ReadReport)>,
    pub unread: Vec<(String, String)>,
    pub rasters: Vec<String>,
    /// The tables refused because a file of theirs isn't a regular file (by name, with why): not
    /// for GDAL, whose open would wait on that file just the same.
    pub refused: Vec<(String, String)>,
    /// The tables inside a feature dataset, each with its dataset's name, in catalog order.
    pub feature_datasets: Vec<(String, String)>,
    /// What the geodatabase as a whole lost or couldn't read: the tables past the first 512 left
    /// out; its item definitions, when a table was read without them.
    pub notes: Vec<crate::loss::Note>,
}

/// One dataset in a File Geodatabase's catalog: its name and whether it is a raster dataset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LayerEntry {
    pub name: String,
    pub raster: bool,
}

/// A raster dataset in a File Geodatabase: its catalog name, the table file names
/// (`aXXXXXXXX.gdbtable` and `aXXXXXXXX.gdbtablx`, sorted) belonging to it (its own table and
/// its `fras_*` storage tables), and the other raster datasets in the catalog (in catalog order).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RasterFiles {
    pub name: String,
    pub files: Vec<String>,
    pub others: Vec<String>,
}

/// Reads the feature classes and tables of a geodatabase folder; `layer` picks one by name
/// (ignoring case).
pub fn read_dir(dir: &Path, layer: Option<&str>) -> Result<Read> {
    let name = dir.file_stem().and_then(|s| s.to_str()).unwrap_or("geodatabase").to_string();
    let mut out = read(&name, &|file: &str| read_file(dir, file), layer)?;
    for (ds, _) in &mut out.layers {
        ds.source = Some(dir.display().to_string());
    }
    Ok(out)
}

/// Reads a geodatabase folder's system catalog (`a00000001.gdbtable` and `.gdbtablx`).
fn read_catalog(dir: &Path) -> Result<Vec<(u64, String, Option<f64>, usize)>> {
    let name = dir.file_stem().and_then(|s| s.to_str()).unwrap_or("geodatabase");
    let read = |file: &str| -> Result<Vec<u8>> {
        read_file(dir, file)?.ok_or_else(|| DataError::Format(format!("{name}: not a File Geodatabase (no {file})")))
    };
    catalog(name, &read("a00000001.gdbtable")?, &read("a00000001.gdbtablx")?)
}

/// What [`list`] gives: the datasets listed and, when some past the first 512 were left out, how
/// many, with the note that says them.
#[derive(Debug, Default)]
pub struct Listing {
    pub entries: Vec<LayerEntry>,
    pub past_limit: Option<(usize, crate::loss::Note)>,
    /// What the item definitions say of the geodatabase's contents: its feature datasets, the
    /// entries listed that they define, then its network datasets and topologies.
    pub items: Vec<CatalogItem>,
    /// Non-layer items (empty feature datasets, network datasets, topologies) past [`MAX_TABLES`]
    /// left out of `items`, with the note that says them.
    pub items_past_limit: Option<(usize, crate::loss::Note)>,
    /// The internal tables of its network datasets, which aren't in `entries`.
    pub internal: Vec<String>,
}

/// One item of a File Geodatabase as its item definitions describe it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CatalogItem {
    pub name: String,
    /// `featureDataset`, `featureClass`, `table`, `rasterDataset`, `networkDataset` or `topology`.
    pub kind: &'static str,
    /// The feature dataset it is in.
    pub dataset: Option<String>,
}

/// The feature classes, tables and raster datasets of a geodatabase folder, from its catalog and
/// its item definitions (leaving out `GDB_…` bookkeeping, raster datasets' internal `fras_…` storage
/// tables and a network dataset's internal tables), up to the first 512: those past it are
/// counted, with the note that says them, for the caller to say.
pub fn list(dir: &Path) -> Result<Listing> {
    let name = dir.file_stem().and_then(|s| s.to_str()).unwrap_or("geodatabase");
    let listed = read_catalog(dir)?;
    // Definitions that can't be read leave the listing as the catalog has it: reading says why.
    let items = load_items(&listed, &|file: &str| read_file(dir, file)).items;
    let lookup = Lookup::new(&items);
    let mut tables = own_tables(listed);
    let internal = take_internal(&mut tables, &lookup);
    let past_limit = cut_to_limit(name, &mut tables, "listed");
    let entries: Vec<LayerEntry> = tables.into_iter().map(|t| LayerEntry { name: t.name, raster: t.raster }).collect();
    let (items, items_past_limit) = catalog_items(name, &entries, &items, &lookup);
    Ok(Listing { entries, past_limit, items, items_past_limit, internal })
}

/// What [`read`] says of the table `layer` names when it is one a network dataset keeps for
/// itself, for a caller that reads it another way (GDAL).
pub fn internal_table_note(dir: &Path, layer: &str) -> Option<crate::loss::Note> {
    let name = dir.file_stem().and_then(|s| s.to_str()).unwrap_or("geodatabase");
    let internal = list(dir).ok()?.internal;
    internal.iter().find(|t| t.eq_ignore_ascii_case(layer)).map(|table| internal_note(name, table))
}

fn internal_note(name: &str, table: &str) -> crate::loss::Note {
    crate::loss::Note::plain(format!("{name}: {} is an internal table of a network dataset", crate::loss::shown(table)))
}

/// Resolves a raster dataset in a geodatabase folder (`layer` by name, ignoring case, or by one of
/// its `fras_*` storage tables, wherever it is in the catalog; the first raster when `None`) and
/// returns its catalog name and the sorted `aXXXXXXXX.gdbtable` / `aXXXXXXXX.gdbtablx` file names
/// belonging to that raster.
pub fn raster_files(dir: &Path, layer: Option<&str>) -> Result<RasterFiles> {
    let listed = read_catalog(dir)?;
    let tables = own_tables(listed.clone());
    let rasters: Vec<&OwnTable> = tables.iter().filter(|t| t.raster).collect();
    let chosen = match layer {
        Some(l) => rasters
            .iter()
            .find(|r| r.name == l)
            .or_else(|| {
                rasters
                    .iter()
                    .find(|r| r.name.eq_ignore_ascii_case(l) || raster_companion_suffix(l).is_some_and(|s| s.eq_ignore_ascii_case(&r.name)))
            })
            .copied()
            .ok_or_else(|| {
                if rasters.is_empty() {
                    DataError::Format(format!("no raster dataset '{l}'"))
                } else {
                    // The first 12, as other notices name datasets.
                    let names: Vec<String> = rasters.iter().take(12).map(|r| crate::loss::shown(&r.name)).collect();
                    let more = if rasters.len() > 12 { format!(" and {} more", rasters.len() - 12) } else { String::new() };
                    DataError::Format(format!("no raster dataset '{l}' (it has: {}{more})", names.join(", ")))
                }
            })?,
        None => rasters.first().copied().ok_or_else(|| DataError::Format("no raster datasets in this File Geodatabase".into()))?,
    };
    let others: Vec<String> = rasters.iter().filter(|r| r.row != chosen.row).map(|r| r.name.clone()).collect();
    let mut rows: Vec<u64> = listed
        .into_iter()
        .filter(|(_, n, format, _)| {
            !n.starts_with("GDB_")
                && matches!(format, None | Some(0.0) | Some(1.0))
                && (n.eq_ignore_ascii_case(&chosen.name)
                    || raster_companion_suffix(n).is_some_and(|s| s.eq_ignore_ascii_case(&chosen.name)))
        })
        .map(|(row, _, _, _)| row)
        .collect();
    rows.sort_unstable();
    rows.dedup();
    let mut files = Vec::with_capacity(rows.len() * 2);
    for row in rows {
        files.push(format!("a{row:08x}.gdbtable"));
        files.push(format!("a{row:08x}.gdbtablx"));
    }
    Ok(RasterFiles { name: chosen.name.clone(), files, others })
}

/// Why the table files `file`.gdbtable and `file`.gdbtablx can't be read when `t` (the first) or `x`
/// (the second) is missing.
fn missing_files(file: &str, t: bool, x: bool) -> String {
    match (t, x) {
        (true, false) => format!("its file {file}.gdbtable is missing"),
        (false, true) => format!("its file {file}.gdbtablx is missing"),
        _ => format!("its files {file}.gdbtable and {file}.gdbtablx are missing"),
    }
}

/// Why `file`, a file of a geodatabase folder that isn't a regular file, isn't read: [`read_file`]
/// says it, and [`read`] knows the refusal by it, to keep that table from GDAL.
fn not_regular(file: &str) -> String {
    format!("its file {file} isn't a regular file")
}

/// Whether `e` is [`read_file`]'s refusal of a geodatabase file that isn't a regular file: a caller
/// doesn't hand that geodatabase to GDAL, whose open would wait on the file too.
pub fn refuses(e: &DataError) -> bool {
    matches!(e, DataError::Format(text) if text.starts_with("its file ") && text.ends_with(" isn't a regular file"))
}

/// The first file of geodatabase folder `dir`, by name, that GDAL may open but that isn't a regular
/// file (a named pipe, a device, a folder named like a table file), said as [`read_file`] says it;
/// `None` when there is none or `dir` can't be listed. GDAL isn't given that folder: its open would
/// wait on a pipe (#4585). A `.gdb` path that is itself such a file is named the same.
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn special_file(dir: &Path) -> Option<String> {
    let table_file = |name: &str| {
        let b = name.as_bytes();
        b.len() > 10 && b[0] == b'a' && b[1..9].iter().all(u8::is_ascii_hexdigit) && b[9] == b'.'
    };
    let itself = std::fs::metadata(dir).ok()?;
    if !itself.is_dir() && !itself.is_file() {
        let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        return Some(not_regular(&crate::loss::shown(&name)));
    }
    let mut found: Vec<String> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            // The listing gives each entry's type without opening it; only a link is followed.
            let kind = entry.file_type().ok()?;
            let (file, folder) = if kind.is_symlink() {
                let meta = std::fs::metadata(entry.path()).ok()?;
                (meta.is_file(), meta.is_dir())
            } else {
                (kind.is_file(), kind.is_dir())
            };
            (!file && (!folder || table_file(&name))).then_some(name)
        })
        .collect();
    found.sort();
    found.first().map(|file| not_regular(&crate::loss::shown(file)))
}

/// One file of a geodatabase folder, `None` when it isn't there. One past [`MAX_TABLE_BYTES`], or
/// one that isn't a regular file (a FIFO would wait for a writer), is refused before it is read;
/// the handle opened is checked again, so a file swapped in between isn't read either.
fn read_file(dir: &Path, file: &str) -> Result<Option<Vec<u8>>> {
    use std::io::Read as _;
    let path = dir.join(file);
    let not_regular = || DataError::Format(not_regular(file));
    let too_large = || DataError::Unsupported(format!("{file} is too large to read here"));
    let size = match std::fs::metadata(&path) {
        Ok(m) if !m.is_file() => return Err(not_regular()),
        Ok(m) if m.len() > MAX_TABLE_BYTES as u64 => return Err(too_large()),
        Ok(m) => m.len(),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    // Opened by path: checked under the thread's open guard first, as every read is.
    crate::open_guard::check(&path)?;
    let Some(handle) = crate::dbf::open_regular_file(&path)? else { return Err(not_regular()) };
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(usize::try_from(size).map_err(|_| too_large())?).map_err(|_| too_large())?;
    // Read to one byte past the limit, so a file that grew since is refused rather than cut. The
    // input is recorded once: by its bytes when read, else by its handle.
    if let Err(e) = (&handle).take(MAX_TABLE_BYTES as u64 + 1).read_to_end(&mut bytes) {
        crate::provenance::opened(&path, &handle);
        return Err(e.into());
    }
    if bytes.len() > MAX_TABLE_BYTES {
        return Err(too_large());
    }
    crate::provenance::buffer(&path, &handle, &bytes);
    Ok(Some(bytes))
}

/// A table the catalog lists that holds the geodatabase's data (not its `GDB_…` bookkeeping nor a
/// raster dataset's internal `fras_…` storage tables).
struct OwnTable {
    row: u64,
    name: String,
    compressed: bool,
    raster: bool,
    name_unreadable: usize,
}

/// If `name` starts with `prefix` (ASCII case-insensitively), returns the non-empty suffix.
fn strip_ascii_prefix<'a>(name: &'a str, prefix: &str) -> Option<&'a str> {
    let (head, rest) = name.split_at_checked(prefix.len())?;
    (head.eq_ignore_ascii_case(prefix) && !rest.is_empty()).then_some(rest)
}

/// The raster dataset name a `fras_ras_`, `fras_bnd_` or `fras_blk_` storage table identifies.
fn raster_defining_suffix(name: &str) -> Option<&str> {
    ["fras_ras_", "fras_bnd_", "fras_blk_"].into_iter().find_map(|p| strip_ascii_prefix(name, p))
}

/// The raster dataset name any of its four `fras_*` storage tables (`ras`, `aux`, `blk`, `bnd`)
/// belongs to.
fn raster_companion_suffix(name: &str) -> Option<&str> {
    ["fras_ras_", "fras_aux_", "fras_blk_", "fras_bnd_"].into_iter().find_map(|p| strip_ascii_prefix(name, p))
}

/// The tables the catalog lists that hold the geodatabase's data, not its own bookkeeping
/// (`GDB_…`), not a raster dataset's internal `fras_…` storage tables, nor nothing at all: their
/// number, name, whether they are compressed and whether they are a raster dataset. What
/// [`list`] lists and [`read`] reads (or says it can't), once [`cut_to_limit`] has kept the
/// first [`MAX_TABLES`].
fn own_tables(listed: Vec<(u64, String, Option<f64>, usize)>) -> Vec<OwnTable> {
    let candidates: Vec<(u64, String, bool, usize)> = listed
        .into_iter()
        .filter(|(_, n, _, _)| !n.starts_with("GDB_"))
        .filter_map(|(row, n, format, bad)| match format {
            None | Some(0.0) => Some((row, n, false, bad)),
            Some(1.0) => Some((row, n, true, bad)),
            _ => None,
        })
        .collect();
    // A catalog entry `X` is a raster dataset when `fras_ras_X`, `fras_bnd_X` or `fras_blk_X`
    // exists alongside it. Every `fras_{ras,aux,blk,bnd}_X` companion of such a dataset is left
    // out, while a user table that merely starts with `fras_` and names no dataset stays a table.
    let defining: std::collections::HashSet<String> =
        candidates.iter().filter_map(|(_, n, _, _)| raster_defining_suffix(n).map(str::to_ascii_lowercase)).collect();
    let rasters: std::collections::HashSet<String> =
        candidates.iter().map(|(_, n, _, _)| n.to_ascii_lowercase()).filter(|lower| defining.contains(lower)).collect();
    candidates
        .into_iter()
        .filter(|(_, n, _, _)| !raster_companion_suffix(n).is_some_and(|s| rasters.contains(&s.to_ascii_lowercase())))
        .map(|(row, name, compressed, name_unreadable)| {
            let raster = rasters.contains(&name.to_ascii_lowercase());
            OwnTable { row, name, compressed, raster, name_unreadable }
        })
        .collect()
}

/// Keeps the first [`MAX_TABLES`] of `tables`; past it, their count and the note that says them,
/// by `name` (the geodatabase's), with the first few names: they aren't `done` ("read", "listed").
fn cut_to_limit(name: &str, tables: &mut Vec<OwnTable>, done: &str) -> Option<(usize, crate::loss::Note)> {
    if tables.len() <= MAX_TABLES {
        return None;
    }
    let cut = tables.split_off(MAX_TABLES);
    let mut names: Vec<String> = cut.iter().take(NAMED_PAST_LIMIT).map(|t| crate::loss::shown(&t.name)).collect();
    if cut.len() > NAMED_PAST_LIMIT {
        names.push(format!("{} more", cut.len() - NAMED_PAST_LIMIT));
    }
    let names = match names.split_last() {
        Some((last, [])) => last.clone(),
        Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
        None => String::new(),
    };
    let what = if cut.len() == 1 {
        format!("1 dataset past the first {MAX_TABLES} isn't {done}")
    } else {
        format!("{} datasets past the first {MAX_TABLES} aren't {done}", cut.len())
    };
    let note = crate::loss::Note::loss(crate::loss::LossCode::DroppedOverLimit, format!("{name}: {what}: {names}"));
    Some((cut.len(), note))
}

/// Whether `name` is `prefix`, a number, `_` and one of `suffixes` (ignoring case).
fn numbered(name: &str, prefix: &str, suffixes: &[&str]) -> bool {
    strip_ascii_prefix(name, prefix).and_then(|rest| rest.split_once('_')).is_some_and(|(id, suffix)| {
        !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && suffixes.iter().any(|s| s.eq_ignore_ascii_case(suffix))
    })
}

/// What the item definitions say by name, gathered once: the rows of the catalog and of `GDB_Items`
/// are the file's and may repeat by the million, so no table looks through the items.
struct Lookup<'a> {
    /// The definition of each class or table, by its name in lower case.
    tables: std::collections::HashMap<String, &'a Item>,
    /// Every name `GDB_Items` gives, in lower case.
    named: std::collections::HashSet<String>,
    /// Those of them in a feature dataset that holds a network dataset.
    beside_network: std::collections::HashSet<String>,
    /// Whether some item is a network dataset.
    network: bool,
}

impl<'a> Lookup<'a> {
    fn new(items: &'a [Item]) -> Self {
        let networks: std::collections::HashSet<String> =
            items.iter().filter(|i| i.network).filter_map(|i| i.dataset.as_deref()).map(str::to_lowercase).collect();
        let mut tables = std::collections::HashMap::new();
        let mut named = std::collections::HashSet::new();
        let mut beside_network = std::collections::HashSet::new();
        // A domain of a table's name isn't its definition, and a relationship class is only when
        // no class or table has the name.
        for roots in [&["DEFeatureClassInfo", "DETableInfo", "DERasterDataset"][..], &["DERelationshipClassInfo"]] {
            for item in items.iter().filter(|i| roots.contains(&i.root.as_str())) {
                tables.entry(item.name.to_ascii_lowercase()).or_insert(item);
            }
        }
        for item in items {
            let name = item.name.to_ascii_lowercase();
            if item.dataset.as_deref().is_some_and(|d| networks.contains(&d.to_lowercase())) {
                beside_network.insert(name.clone());
            }
            named.insert(name);
        }
        Lookup { tables, named, beside_network, network: items.iter().any(|i| i.network) }
    }

    /// The definition of the class or table named `table`.
    fn table(&self, table: &str) -> Option<&'a Item> {
        self.tables.get(&table.to_ascii_lowercase()).copied()
    }

    /// Whether `table` is one a network dataset keeps for itself, which ArcGIS doesn't show: its
    /// `N_<id>_…` tables, which `GDB_Items` doesn't name, and the dirty areas and objects
    /// registered in `GDB_Items` under its feature dataset (as ArcGIS Pro writes them, #4514;
    /// this assumes they are registered there). Only these names: another table `GDB_Items`
    /// doesn't name may be the user's.
    fn internal(&self, table: &str) -> bool {
        if numbered(table, "N_", &["Desc", "Topology", "EdgeWeight", "JunctionWeight", "TurnWeight", "Props"]) {
            return self.network && !self.named.contains(&table.to_ascii_lowercase());
        }
        numbered(table, "ND_", &["DirtyAreas", "DirtyObjects"]) && self.beside_network.contains(&table.to_ascii_lowercase())
    }
}

/// Takes the network datasets' internal tables out of `tables`: their names.
fn take_internal(tables: &mut Vec<OwnTable>, lookup: &Lookup) -> Vec<String> {
    let mut internal = Vec::new();
    tables.retain(|t| {
        let out = !t.raster && lookup.internal(&t.name);
        if out {
            internal.push(t.name.clone());
        }
        !out
    });
    internal
}

/// What [`list`] says of each item: the feature datasets of what is listed, then those with
/// nothing listed in them (at most [`MAX_TABLES`]), then `entries` as their definitions have them
/// and the network datasets and topologies (at most [`MAX_TABLES`]). Any non-layer items past the
/// limit are counted and returned with a [`crate::loss::LossCode::DroppedOverLimit`] note.
fn catalog_items(
    name: &str,
    entries: &[LayerEntry],
    items: &[Item],
    lookup: &Lookup,
) -> (Vec<CatalogItem>, Option<(usize, crate::loss::Note)>) {
    let mut listed: Vec<CatalogItem> = entries
        .iter()
        .filter_map(|e| {
            let item = lookup.table(&e.name)?;
            let kind = match item.root.as_str() {
                _ if e.raster => "rasterDataset",
                "DEFeatureClassInfo" => "featureClass",
                _ => "table",
            };
            Some(CatalogItem { name: e.name.clone(), kind, dataset: item.dataset.clone() })
        })
        .collect();
    let others = items.iter().filter_map(|i| {
        let kind = if i.network {
            "networkDataset"
        } else if i.root == "DETopology" {
            "topology"
        } else {
            return None;
        };
        Some(CatalogItem { name: i.name.clone(), kind, dataset: i.dataset.clone() })
    });
    let mut cut_count = 0usize;
    let mut cut_names: Vec<String> = Vec::new();
    let mut kept_others = 0usize;
    for item in others {
        if kept_others < MAX_TABLES {
            listed.push(item);
            kept_others += 1;
        } else {
            if cut_names.len() < NAMED_PAST_LIMIT {
                cut_names.push(crate::loss::shown(&item.name));
            }
            cut_count += 1;
        }
    }
    let mut seen = std::collections::HashSet::new();
    let mut out: Vec<CatalogItem> = listed
        .iter()
        .filter_map(|i| i.dataset.as_ref())
        .filter(|d| seen.insert(d.to_lowercase()))
        .map(|d| CatalogItem { name: d.clone(), kind: "featureDataset", dataset: None })
        .collect();
    let mut kept_empty = 0usize;
    for item in items.iter().filter(|i| i.root == "DEFeatureDataset") {
        if !seen.insert(item.name.to_lowercase()) {
            continue;
        }
        if kept_empty < MAX_TABLES {
            out.push(CatalogItem { name: item.name.clone(), kind: "featureDataset", dataset: None });
            kept_empty += 1;
        } else {
            if cut_names.len() < NAMED_PAST_LIMIT {
                cut_names.push(crate::loss::shown(&item.name));
            }
            cut_count += 1;
        }
    }
    out.extend(listed);
    let past_limit = (cut_count > 0).then(|| {
        if cut_count > cut_names.len() {
            cut_names.push(format!("{} more", cut_count - cut_names.len()));
        }
        let names = match cut_names.split_last() {
            Some((last, [])) => last.clone(),
            Some((last, rest)) => format!("{} and {last}", rest.join(", ")),
            None => String::new(),
        };
        let what = if cut_count == 1 {
            format!("1 catalog item past the first {MAX_TABLES} isn't listed")
        } else {
            format!("{cut_count} catalog items past the first {MAX_TABLES} aren't listed")
        };
        (cut_count, crate::loss::Note::loss(crate::loss::LossCode::DroppedOverLimit, format!("{name}: {what}: {names}")))
    });
    (out, past_limit)
}

/// Whether `table` is the one `layer` names (ignoring case); a raster dataset also by one of its
/// `fras_*` storage tables.
fn named(table: &OwnTable, layer: &str) -> bool {
    layer.eq_ignore_ascii_case(&table.name)
        || (table.raster && raster_companion_suffix(layer).is_some_and(|s| s.eq_ignore_ascii_case(&table.name)))
}

/// Each table the system catalog lists: its number, name, storage (0: a table of its own;
/// 1: compressed; 2: none), and how many characters of its name couldn't be read.
fn catalog(name: &str, t: &[u8], x: &[u8]) -> Result<Vec<(u64, String, Option<f64>, usize)>> {
    let table = Table::parse(t)?;
    let rows = row_offsets(t, x)?;
    let format_at = table.field("FileFormat");
    let Some(name_at) = table.field("Name") else {
        return Err(DataError::Format(format!("{name}: the system catalog has no Name field")));
    };
    Ok(rows
        .into_iter()
        .filter_map(|(row, offset)| {
            let values = table.row(t, offset)?;
            let cell = values.get(name_at)?;
            let Value::Text(name) = cell.value.clone() else { return None };
            Some((row, name, format_at.and_then(|i| values.get(i)).and_then(|v| v.value.as_f64()), cell.bad_chars))
        })
        .collect())
}

/// That `n` characters of `what` in table `table` couldn't be read, by the table's name (as a note
/// several tables share is said once by [`read`]).
fn encoding(table: &str, what: &str, n: usize) -> crate::loss::Note {
    crate::loss::Note::loss(
        crate::loss::LossCode::ChangedEncoding,
        format!(
            "{}: {} of {what} couldn't be read: replaced or left out",
            crate::loss::shown(table),
            if n == 1 { "1 character".to_string() } else { format!("{n} characters") }
        ),
    )
}

/// Reads the feature classes and tables of a geodatabase whose files `open` gives by name
/// (`a00000001.gdbtable`; `None` for a file it doesn't have).
pub fn read(name: &str, open: &dyn Fn(&str) -> Result<Option<Vec<u8>>>, layer: Option<&str>) -> Result<Read> {
    let t = open("a00000001.gdbtable")?.ok_or_else(|| DataError::Format(format!("{name}: not a File Geodatabase (no system catalog)")))?;
    let x = open("a00000001.gdbtablx")?.ok_or_else(|| DataError::Format(format!("{name}: the system catalog has no row index")))?;
    let listed = catalog(name, &t, &x)?;
    let mut out = Read::default();
    // What the item definitions say of each table, by its name. Definitions the catalog lists but
    // that can't be read are said once a table is read without them: its system then comes from
    // its own WKT, and its area and length fields are found by their names.
    let ItemsRead { items, unread: items_unread, refused: items_refused } = load_items(&listed, open);
    let lookup = Lookup::new(&items);
    // A table named in `layer` is looked for in the whole catalog: the limit is on what is read.
    let mut tables = own_tables(listed);
    // A network dataset's internal tables are read only when named.
    match layer {
        Some(l) => tables.retain(|t| named(t, l)),
        None => match take_internal(&mut tables, &lookup).len() {
            0 => {}
            1 => out.notes.push(crate::loss::Note::plain(format!(
                "{name}: 1 internal table of its network datasets isn't added; open it by its name with \"layer\""
            ))),
            n => out.notes.push(crate::loss::Note::plain(format!(
                "{name}: {n} internal tables of its network datasets aren't added; open one by its name with \"layer\""
            ))),
        },
    }
    out.notes.extend(cut_to_limit(name, &mut tables, "read").map(|(_, note)| note));
    // The notes each table read may share with others (of its coordinate system).
    let mut shared: Vec<Vec<crate::loss::Note>> = Vec::new();
    for OwnTable { row, name: table_name, compressed, raster, name_unreadable } in tables {
        if raster {
            if !out.rasters.iter().any(|r| r.eq_ignore_ascii_case(&table_name)) {
                out.rasters.push(table_name);
            }
            continue;
        }
        // Said of a table left for GDAL too, so it goes in its dataset's group.
        if let Some(dataset) = lookup.table(&table_name).and_then(|i| i.dataset.clone()) {
            out.feature_datasets.push((table_name.clone(), dataset));
        }
        if compressed {
            out.unread.push((table_name, "it is compressed".into()));
            continue;
        }
        // A table that can't be opened (too large, not a regular file, not readable) is said; the
        // others are read.
        let file = format!("a{row:08x}");
        let files = open(&format!("{file}.gdbtable")).and_then(|t| Ok((t, open(&format!("{file}.gdbtablx"))?)));
        let (t, x) = match files {
            Ok((Some(t), Some(x))) => (t, x),
            // Listed, but its files aren't there: said by name, as `list` lists it.
            Ok((t, x)) => {
                out.unread.push((table_name, missing_files(&file, t.is_none(), x.is_none())));
                continue;
            }
            // Not a regular file: refused, and kept from GDAL, which would wait on it too.
            Err(e) if refuses(&e) => {
                out.refused.push((table_name, e.to_string()));
                continue;
            }
            Err(e) => {
                out.unread.push((table_name, e.to_string()));
                continue;
            }
        };
        // Items that share the table's name but disagree on the code give none: the WKT decides.
        let defined = || items.iter().filter(|i| i.name.eq_ignore_ascii_case(&table_name));
        let mut codes = defined().filter_map(|i| i.wkid);
        let wkid = codes.next().filter(|&c| codes.all(|d| d == c));
        // Every field its feature class definitions name (none when they name none), or `None`
        // with no such definition: a domain or a relationship class of its name isn't one.
        let measures: Option<Vec<String>> = defined().filter_map(|i| i.measures.clone()).reduce(|mut a, b| {
            a.extend(b);
            a
        });
        match read_table_sharing(&table_name, &t, &x, wkid, measures.as_deref()) {
            Ok(Some((ds, mut report, sharing))) => {
                if layer.is_some() && lookup.internal(&table_name) {
                    report.messages.push(internal_note(name, &table_name));
                }
                if name_unreadable > 0 {
                    report.messages.insert(0, encoding(&table_name, "its name", name_unreadable));
                }
                out.layers.push((ds, report));
                shared.push(sharing);
            }
            Ok(None) => {}
            Err(e) => out.unread.push((table_name, e.to_string())),
        }
    }
    // Item definitions that aren't a regular file keep every table from GDAL too: its open reads them.
    if items_refused {
        let why = items_unread.as_deref().unwrap_or_default();
        out.refused.extend(out.unread.drain(..).map(|(table, unread)| (table, format!("{unread}; GDAL isn't tried: {why}"))));
    }
    if let Some(why) = items_unread.filter(|_| !out.layers.is_empty()) {
        out.notes.push(crate::loss::Note::plain(format!(
            "{name}: its item definitions (GDB_Items) couldn't be read: {why}; each table's coordinate system is read from its own WKT, and its area and length fields are found by their names"
        )));
    }
    // A table refused as not a regular file leaves the read to its caller, which says it rather
    // than trying the whole folder through GDAL (whose open would wait on that file).
    if out.layers.is_empty() && out.rasters.is_empty() && out.refused.is_empty() {
        // What the geodatabase as a whole lost (the tables past the limit, never tried) is said in
        // the error too.
        let past: String = out.notes.iter().map(|n| format!("; {}", n.text)).collect();
        return Err(match (out.unread.first(), layer) {
            (Some((table, why)), _) => DataError::Unsupported(format!("{name}: {}: {why}{past}", crate::loss::shown(table))),
            (None, Some(l)) => DataError::Format(format!("{name}: no layer '{l}'{past}")),
            (None, None) => DataError::Format(format!("{name}: no feature classes or tables{past}")),
        });
    }
    // A note several layers share ([`read_table_sharing`]) is said once. What one table lost is
    // said for each, by the table's name: two tables can lose as much (and two names can read the
    // same once replaced).
    let mut said: Vec<crate::loss::Note> = Vec::new();
    for ((_, report), sharing) in out.layers.iter_mut().zip(&shared) {
        report.messages.retain(|m| !(sharing.contains(m) && said.contains(m)));
        said.extend(sharing.iter().cloned());
    }
    Ok(out)
}

/// What an item `GDB_Items` defines says of it ([`items`]).
struct Item {
    name: String,
    /// Its coordinate system code (`LatestWKID`, else `WKID`): the WKT a table holds is Esri's,
    /// which names some projections differently.
    wkid: Option<u32>,
    /// The fields a feature class keeps its shapes' areas and lengths in (`AreaFieldName`,
    /// `LengthFieldName`): none for a point class, or for a definition that names neither; `None`
    /// for an item that isn't a feature class (a domain, a relationship class, a table).
    measures: Option<Vec<String>>,
    /// The local name of its definition's root element ([`root_name`]).
    root: String,
    /// The feature dataset it is in, from its `Path`.
    dataset: Option<String>,
    /// Whether it is a network dataset.
    network: bool,
}

/// The item definitions read ([`load_items`]): none without a `GDB_Items`, and why when it is
/// listed but can't be read, `refused` when that is for a file that isn't a regular file.
#[derive(Default)]
struct ItemsRead {
    items: Vec<Item>,
    unread: Option<String>,
    refused: bool,
}

/// Reads `GDB_Items` of the geodatabase whose catalog is `listed`, its files given by `open`.
fn load_items(listed: &[(u64, String, Option<f64>, usize)], open: &dyn Fn(&str) -> Result<Option<Vec<u8>>>) -> ItemsRead {
    let mut read = ItemsRead::default();
    let Some((row, _, _, _)) = listed.iter().find(|(_, n, _, _)| n == "GDB_Items") else { return read };
    let file = format!("a{row:08x}");
    match open(&format!("{file}.gdbtable")).and_then(|t| Ok((t, open(&format!("{file}.gdbtablx"))?))) {
        Ok((Some(t), Some(x))) => match items(&t, &x) {
            Ok(items) => read.items = items,
            Err(why) => read.unread = Some(why),
        },
        Ok((t, x)) => read.unread = Some(missing_files(&file, t.is_none(), x.is_none())),
        Err(e) => {
            read.refused = refuses(&e);
            read.unread = Some(e.to_string());
        }
    }
    read
}

/// The feature dataset an item's `Path` puts it in: the first part of `\dataset\name`.
fn feature_dataset(path: &str) -> Option<String> {
    let mut parts = path.split('\\').filter(|p| !p.is_empty());
    match (parts.next(), parts.next(), parts.next()) {
        (Some(dataset), Some(_), None) => Some(dataset.to_string()),
        _ => None,
    }
}

/// The local name of an XML definition's root element, past its prolog and any comments before
/// it: `DEFeatureClassInfo` for `<typens:DEFeatureClassInfo …>`. Empty when there is none.
fn root_name(def: &str) -> &str {
    let mut rest = def.trim_start_matches(['\u{feff}', ' ', '\t', '\r', '\n']);
    loop {
        let close = if rest.starts_with("<?") {
            "?>"
        } else if rest.starts_with("<!--") {
            "-->"
        } else if rest.starts_with("<!") {
            ">"
        } else {
            break;
        };
        let skipped = rest.find(close).map(|end| end + close.len());
        let Some(after) = skipped.and_then(|at| rest.get(at..)) else { return "" };
        rest = after.trim_start();
    }
    let Some(tag) = rest.strip_prefix('<') else { return "" };
    let name = tag.split(|c: char| c.is_whitespace() || c == '/' || c == '>').next().unwrap_or("");
    name.rsplit(':').next().unwrap_or(name)
}

/// Each item `GDB_Items` defines; why there are none when its files don't parse or it lacks the
/// fields that hold them (#4585). One with no rows defines none, without a why.
fn items(t: &[u8], x: &[u8]) -> std::result::Result<Vec<Item>, String> {
    let table = Table::parse(t).map_err(|e| format!("its table doesn't parse: {e}"))?;
    let rows = row_offsets(t, x).map_err(|e| format!("its row index doesn't parse: {e}"))?;
    let (Some(name_at), Some(def_at)) = (table.field("Name"), table.field("Definition")) else {
        return Err("it lacks its Name or Definition field".into());
    };
    // Without these (another release's table), no item is in a feature dataset or a network.
    let (path_at, type_at) = (table.field("Path"), table.field("Type"));
    let text = |xml: &str, tag: &str| -> Option<String> {
        let open = format!("<{tag}>");
        let start = xml.find(&open)? + open.len();
        Some(xml.get(start..)?.split('<').next()?.trim().to_string())
    };
    Ok(rows
        .into_iter()
        .filter_map(|(_, offset)| {
            let values = table.row(t, offset)?;
            let Some(Value::Text(name)) = values.get(name_at).map(|v| v.value.clone()) else { return None };
            let Some(Value::Text(def)) = values.get(def_at).map(|v| &v.value) else { return None };
            let code = |tag: &str| text(def, tag)?.parse::<u32>().ok();
            // `<AreaFieldName></AreaFieldName>`, `<AreaFieldName/>` or no tag: a class with no such field.
            // ArcGIS writes the root `<DEFeatureClassInfo …>`, GDAL `<typens:DEFeatureClassInfo …>`.
            let measures = (root_name(def) == "DEFeatureClassInfo")
                .then(|| ["AreaFieldName", "LengthFieldName"].iter().filter_map(|tag| text(def, tag)).filter(|n| !n.is_empty()).collect());
            let field = |at: Option<usize>| match at.and_then(|i| values.get(i)).map(|v| &v.value) {
                Some(Value::Text(text)) => Some(text.as_str()),
                _ => None,
            };
            Some(Item {
                name,
                wkid: code("LatestWKID").or_else(|| code("WKID")),
                measures,
                root: root_name(def).to_string(),
                dataset: field(path_at).and_then(feature_dataset),
                network: field(type_at).is_some_and(|t| t.eq_ignore_ascii_case(NETWORK_DATASET)),
            })
        })
        .collect::<Vec<_>>())
}

/// The coordinate system Esri data names: by its EPSG or Esri `code` (a WKID), else from its `wkt`,
/// with the transformer to longitude/latitude. The WKT comes before the code when it gives another
/// shift to WGS 84 than an EPSG code's, or is another body's system ([`esri_wkt_over_code`]).
/// A system read by its code says a grid shift its WKT gives, which the code doesn't apply, and for
/// an Esri code another Helmert shift its WKT gives, which is set aside.
/// `(None, None)` for longitude/latitude, and for a system that can't be read, which `report`
/// says; coordinates are then read as longitude/latitude. Another body's system that can't be read
/// is an error instead, because its coordinates would land in the wrong place as
/// longitude/latitude. The File Geodatabase and ArcGIS protocol buffer readers share it.
pub(crate) fn esri_crs(code: Option<u32>, wkt: Option<&str>, report: &mut ReadReport) -> Result<(Option<Crs>, Option<Transformer>)> {
    use crate::raster::planetary;
    // By its code, unless the WKT is read in its place ([`esri_wkt_over_code`]); else from the WKT.
    let over_code = esri_wkt_over_code(code, wkt);
    let by_code = if over_code.is_some() { None } else { code_crs(code) };
    Ok(match (by_code, wkt) {
        (Some(by_code), _) => {
            // A grid the WKT gives isn't applied by the code, which is said for any code (as for a
            // GeoPackage's, #1678), longitude/latitude's too; the code's own shift, an Esri
            // code's as an EPSG code's, is used in its place. An Esri code is read without its
            // WKT's own Helmert shift, which is said too.
            let esri =
                code.filter(|c| Crs::from_epsg(*c).is_none()).and_then(|c| Some((format!("ESRI:{c}"), crate::raster::crs::esri_proj4(c)?)));
            let note = wkt.and_then(|wkt| match &esri {
                Some((name, def)) => crate::raster::wkt::unapplied_note_beside(wkt, name, def).or_else(|| {
                    let why = "ArcGIS keeps transformations apart from the system";
                    crate::raster::wkt::set_aside_shift_note(wkt, name, def, why)
                }),
                // `None` is longitude/latitude.
                None => crate::raster::wkt::unapplied_note(wkt, by_code.0.unwrap_or(Crs::LonLat)),
            });
            if let Some(note) = note {
                report.messages.push(note.prefixed("coordinate system"));
            }
            // A vertical system the WKT gives after its own isn't kept by the code either.
            if let Some(note) = wkt.and_then(crate::raster::wkt::vertical_note) {
                report.messages.push(note.prefixed("coordinate system"));
            }
            by_code
        }
        // Read in place of the code, the WKT's vertical system is said apart, as by `read_wkt_noted`.
        (None, Some(wkt)) => match over_code
            .map(|read| read.map(|(c, note)| (c, note.into_iter().chain(crate::raster::wkt::vertical_note(wkt)).collect::<Vec<_>>())))
            .unwrap_or_else(|| crate::raster::wkt::read_wkt_noted(wkt))
        {
            Ok((c, notes)) => {
                for n in notes {
                    report.messages.push(n.prefixed("coordinate system"));
                }
                match c.transformer() {
                    Ok(t) if c != Crs::LonLat => (Some(c), Some(t)),
                    Ok(_) => (None, None),
                    Err(e) => {
                        report.messages.push(crate::loss::Note::loss(
                            crate::loss::LossCode::AssumedCrs,
                            format!("coordinate system: {e}; coordinates are read as longitude/latitude"),
                        ));
                        (None, None)
                    }
                }
            }
            Err(e) => {
                if let Some(refused) = planetary::refused_wkt(wkt, &e) {
                    return Err(DataError::Format(format!("coordinate system: {refused}")));
                }
                report.messages.push(crate::loss::Note::loss(
                    crate::loss::LossCode::AssumedCrs,
                    format!("coordinate system: {e}; coordinates are read as longitude/latitude"),
                ));
                (None, None)
            }
        },
        (None, None) => (None, None),
    })
}

/// The coordinate system `code` gives and its transformer (`None`, `None` for longitude/latitude),
/// or `None` when it gives none that can be used.
fn code_crs(code: Option<u32>) -> Option<(Option<Crs>, Option<Transformer>)> {
    code.and_then(crs_of_code).and_then(|c| match c.transformer() {
        Ok(t) if c != Crs::LonLat => Some((Some(c), Some(t))),
        Ok(_) => Some((None, None)),
        Err(_) => None,
    })
}

/// What a note of characters of `wkt` that couldn't be read adds of what placed the layer: where
/// the code places it and the WKT still parses, that the WKT is read only for what the code
/// doesn't apply; where the code places it because the replaced characters break the WKT, that
/// the WKT might have placed it otherwise; where the WKT places it, nothing.
pub(crate) fn placed_beside(code: Option<u32>, wkt: Option<&str>) -> &'static str {
    match (placed_by_code(code, wkt), wkt.is_some_and(crate::raster::wkt::parses)) {
        // No WKT left to have placed it otherwise.
        (true, false) if wkt.is_none() => "",
        (true, true) => "; the layer is placed by its code, and the WKT read only for what the code doesn't apply",
        (true, false) => {
            "; with them the WKT can't be read, so the layer is placed by its code, and the WKT might have placed it otherwise"
        }
        (false, _) => "",
    }
}

/// Whether [`esri_crs`] places data by `code` rather than by reading `wkt`.
pub(crate) fn placed_by_code(code: Option<u32>, wkt: Option<&str>) -> bool {
    esri_wkt_over_code(code, wkt).is_none() && code_crs(code).is_some()
}

/// Esri data's `wkt` read in place of its `code`, as a `.prj` is read in place of its own
/// `AUTHORITY` ([`read_wkt_over_code`](crate::raster::wkt::read_wkt_over_code), which gives the
/// three cases): when it gives another shift to WGS 84 than an EPSG code's, or is another body's
/// system. For an Esri (non-EPSG) code the WKT's shift is set aside, as ArcGIS keeps
/// transformations apart from the system, and [`esri_crs`] says so. Only another body's WKT
/// replaces an Esri code, as Esri's codes are the Earth's too.
pub(crate) fn esri_wkt_over_code(
    code: Option<u32>,
    wkt: Option<&str>,
) -> Option<std::result::Result<(Crs, Option<crate::loss::Note>), String>> {
    let (code, wkt) = (code?, wkt?);
    if Crs::from_epsg(code).is_some() {
        crate::raster::wkt::read_wkt_over_code(wkt, code)
    } else {
        crate::raster::wkt::planetary_datum(wkt).map(|_| crate::raster::wkt::read_wkt(wkt))
    }
}

/// A coordinate system by its EPSG or Esri code.
pub(crate) fn crs_of_code(code: u32) -> Option<Crs> {
    Crs::from_epsg(code).or_else(|| crate::raster::crs::esri_crs(code))
}

/// An ArcGIS `spatialReference`'s system and code: the first of its `latestWkid` and `wkid` that
/// [`crs_of_code`] knows, so a newer code RustGIS can't read falls back to the older one.
pub(crate) fn arcgis_code(reference: &serde_json::Value) -> Option<(Crs, u32)> {
    arcgis_codes(reference).find_map(|c| Some((crs_of_code(c)?, c)))
}

/// An ArcGIS `spatialReference`'s codes, `latestWkid` then `wkid`, each a nonzero `u32`.
pub(crate) fn arcgis_codes(reference: &serde_json::Value) -> impl Iterator<Item = u32> {
    let code = |k: &str| reference.get(k).and_then(serde_json::Value::as_u64).and_then(|c| u32::try_from(c).ok()).filter(|c| *c != 0);
    [code("latestWkid"), code("wkid")].into_iter().flatten()
}

/// Test helper: [`read_table_sharing`] without the notes it shares, for a table read on its own.
#[cfg(test)]
fn read_table(name: &str, t: &[u8], x: &[u8], wkid: Option<u32>, measures: Option<&[String]>) -> Result<Option<(Dataset, ReadReport)>> {
    Ok(read_table_sharing(name, t, x, wkid, measures)?.map(|(ds, report, _)| (ds, report)))
}

/// One table as a dataset, as [`read`] reads each (`None` for a table with no rows and no fields
/// worth showing), and the notes of its report it may share with other tables: what reading its
/// coordinate system says, and how multipatches are drawn. Every other note is the table's own,
/// said by its name. `wkid` is its coordinate system's code, when the item definitions give one;
/// `measures` the fields its definition names for its shapes' areas and lengths (none when it
/// names none), or `None` when the table has no feature class definition.
fn read_table_sharing(
    name: &str,
    t: &[u8],
    x: &[u8],
    wkid: Option<u32>,
    measures: Option<&[String]>,
) -> Result<Option<(Dataset, ReadReport, Vec<crate::loss::Note>)>> {
    // The layer keeps its name as read; the notices show it with its control characters escaped.
    let (layer_name, name) = (name, &crate::loss::shown(name));
    let table = Table::parse(t)?;
    let rows = row_offsets(t, x)?;
    let mut report = ReadReport::default();
    let layer_type = match table.shape {
        _ if table.geometry.is_none() => GeometryType::None,
        Shape::Point | Shape::Multipoint => GeometryType::Point,
        Shape::Polyline => GeometryType::Polyline,
        Shape::Polygon | Shape::Multipatch => GeometryType::Polygon,
        Shape::None => GeometryType::None,
        Shape::Other(code) => return Err(DataError::Unsupported(format!("geometry type {code}"))),
    };
    let wkt = table.geometry.as_ref().map(|g| g.wkt.as_str()).filter(|w| !w.is_empty() && !w.starts_with('{'));
    let code = wkid.filter(|_| table.geometry.is_some());
    // What of the kept geometry field's WKT couldn't be read is said whenever it has WKT: where
    // the code places the layer, the WKT is still read for the shifts and grids it gives that the
    // code doesn't apply, which what it lost could hide.
    let wkt_unreadable = table.geometry.as_ref().map_or(0, |g| g.wkt_unreadable);
    // A GUID-style reference (`{...}`) is no WKT: nothing it lost could place the layer.
    if wkt_unreadable > 0 && !table.geometry.as_ref().is_some_and(|g| g.wkt.starts_with('{')) {
        let mut note = encoding(name, "its coordinate system (WKT)", wkt_unreadable);
        note.text.push_str(placed_beside(code, wkt));
        report.messages.push(note);
    }
    let crs_from = report.messages.len();
    let (crs, to_lonlat) = esri_crs(code, wkt, &mut report)?;
    let mut sharing: Vec<crate::loss::Note> = report.messages.iter().skip(crs_from).cloned().collect();
    // The attribute fields: every field but the geometry, and the object ID first.
    let mut fields: Vec<Field> = Vec::new();
    let mut columns: Vec<usize> = Vec::new();
    let mut unreadable = 0;
    // The table's own geometry is its first geometry field; the fields with no type of ours are
    // left out, and said below.
    let geometry_at = table.fields.iter().position(|f| f.kind == Kind::Geometry);
    let mut left_out: Vec<(String, String)> = Vec::new();
    // A polygon or line class's area and length (#4170), which the geodatabase keeps for each
    // shape as stored and RustGIS would leave as they were once a shape changes: the fields its
    // definition names, or, for a table with no definition, 64-bit Doubles of the default names.
    let measured = |n: &str| match measures {
        Some(names) => names.iter().any(|m| m.eq_ignore_ascii_case(n)),
        None => ["Shape_Area", "Shape_Length"].iter().any(|m| m.eq_ignore_ascii_case(n)),
    };
    let mut shape_measures: Vec<&str> = Vec::new();
    for (i, f) in table.fields.iter().enumerate() {
        // What of the names and aliases couldn't be read is said, kept or not (not the geometry field's).
        if Some(i) != geometry_at {
            unreadable += f.name_unreadable + f.alias_unreadable;
        }
        let ty = match f.kind {
            Kind::Geometry if Some(i) == geometry_at => continue,
            // A raster field is never read here (`Table::parse` refuses the table), but a kind that
            // is left out is named whatever the parser does.
            Kind::Geometry => {
                left_out.push((f.name.clone(), "geometry".to_string()));
                continue;
            }
            Kind::Binary => {
                left_out.push((f.name.clone(), "binary".to_string()));
                continue;
            }
            Kind::Raster => {
                left_out.push((f.name.clone(), "raster".to_string()));
                continue;
            }
            Kind::Int16 | Kind::Int32 | Kind::Int64 | Kind::ObjectId => FieldType::Integer,
            Kind::Float32 | Kind::Float64 => FieldType::Double,
            Kind::Date | Kind::DateTimeOffset => FieldType::DateTime,
            Kind::DateOnly => FieldType::Date,
            Kind::Text | Kind::Xml | Kind::Guid | Kind::GlobalId | Kind::TimeOnly => FieldType::Text,
        };
        if ty == FieldType::Double
            && matches!(layer_type, GeometryType::Polygon | GeometryType::Polyline)
            && measured(&f.name)
            && (measures.is_some() || f.kind == Kind::Float64)
        {
            shape_measures.push(&f.name);
            continue;
        }
        let alias = (!f.alias.is_empty() && f.alias != f.name).then(|| f.alias.clone());
        fields.push(Field { alias, ..Field::new(f.name.clone(), ty) });
        columns.push(i);
    }
    if unreadable > 0 {
        report.messages.push(encoding(name, "its field names or aliases", unreadable));
    }
    // Said by the table's name, as another table with the same fields says it too.
    if let Some(note) = crate::source::columns_note(
        &left_out,
        ["of a type RustGIS has no field for was left out", "of types RustGIS has no field for were left out"],
    ) {
        report.messages.push(note.map_text(|text| format!("{name}: {text}")));
    }
    if !shape_measures.is_empty() {
        let (were, describe, them) =
            if shape_measures.len() == 1 { ("was", "it describes", "it") } else { ("were", "they describe", "them") };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedShapeMeasure,
            format!(
                "{name}: {} {were} left out: {describe} the source geometry, and RustGIS doesn't keep {them} in step when shapes change; Calculate Geometry adds areas and lengths for the shapes as they are",
                shape_measures.join(" and ")
            ),
        ));
    }
    let patches = table.shape == Shape::Multipatch;
    // A multipatch's lowest and highest Z, and the difference (what an extrusion stands it up by),
    // in three fields after the table's own (named apart from them).
    let z_at = patches.then(|| {
        let free = |base: &str| -> String {
            let taken = |n: &str| fields.iter().any(|f| f.name.eq_ignore_ascii_case(n));
            (0..100)
                .map(|k| if k == 0 { base.to_string() } else { format!("{base}_{k}") })
                .find(|n| !taken(n))
                .unwrap_or_else(|| base.to_string())
        };
        let names = [free("z_min"), free("z_max"), free("height")];
        let at = fields.len();
        fields.extend(names.into_iter().map(|name| Field::new(name, FieldType::Double)));
        at
    });
    if rows.is_empty() && fields.is_empty() {
        return Ok(None);
    }
    let mut ds = Dataset::new(layer_name, layer_type, fields);
    ds.crs = crs;
    // Held as the file holds its coordinates, in its own system, when RustGIS converts it.
    if let Some(c) = crs.filter(|_| to_lonlat.is_some()) {
        ds.held_in = c;
    }
    let (mut curves, mut wall_hulls, mut unmerged) = (0usize, 0usize, 0usize);
    // The datum grids the count of places began with.
    let generation = crate::raster::crs::grid_generation();
    // Multipatches with points but no footprint: too few, all on one line, or not finite numbers.
    let mut no_footprint = 0usize;
    // Multipatches whose measures aren't kept, or whose heights have no fields to go in (also when
    // one has no footprint).
    let mut lossy_patches = 0usize;
    // Shapes whose heights or measures can't be read, or are infinite.
    let (mut unread_zm, mut infinite_zm, mut flat_rings) = (0usize, 0u64, 0usize);
    // Multipatches drawn as a footprint or the outline of their points.
    let mut drawn_flat = 0usize;
    let mut bad_geometries = 0usize;
    let mut unread_dates = Vec::new();
    let mut rounded_dates = Vec::new();
    // Characters of the text values kept that couldn't be read.
    let mut bad_text = 0usize;
    let mut budget = MAX_TABLE_FACES;
    for (row, offset) in rows {
        crate::progress::step(1)?;
        let Some(mut values) = table.row(t, offset) else {
            report.skipped += 1;
            continue;
        };
        let mut attrs: Vec<Value> = Vec::with_capacity(ds.fields.len());
        for (k, &c) in columns.iter().enumerate() {
            if values.get(c).is_some_and(|v| v.invalid_date) {
                crate::source::unread_date(&mut unread_dates, k);
            }
            if values.get(c).is_some_and(|v| v.rounded_date) {
                crate::source::unread_date(&mut rounded_dates, k);
            }
            bad_text += values.get(c).map_or(0, |v| v.bad_chars);
            attrs.push(match table.fields.get(c).map(|f| f.kind) {
                Some(Kind::ObjectId) => Value::Int(i64::try_from(row).unwrap_or(i64::MAX)),
                // Taken, not cloned: each column is read once, and the geometry's blob stays.
                _ => values.get_mut(c).map(|v| std::mem::replace(&mut v.value, Value::Null)).unwrap_or(Value::Null),
            });
        }
        let mut shape = None;
        if let (Some(g), Some(def)) = (geometry_at.and_then(|i| values.get(i)).and_then(|v| v.blob.as_ref()), table.geometry.as_ref()) {
            match decode_geometry(g, def, &mut budget) {
                Ok(Decoded::Shape(read)) => {
                    curves += read.curves;
                    unread_zm += usize::from(read.unread_zm);
                    infinite_zm += u64::from(read.infinite_zm);
                    flat_rings += read.flat_rings;
                    shape = Some(read.shape);
                }
                Ok(Decoded::Patch(patch)) => {
                    // A table of another type has no fields for its heights.
                    let lost = table.has_m || (z_at.is_none() && patch.z.is_some());
                    lossy_patches += usize::from(lost && patch.has_points);
                    unread_zm += usize::from(patch.unread_z);
                    infinite_zm += u64::from(patch.infinite_z);
                    if let (Some((lo, hi)), Some(at)) = (patch.z, z_at) {
                        attrs.resize(at, Value::Null);
                        attrs.extend([Value::Float(lo), Value::Float(hi), Value::Float(hi - lo)]);
                    }
                    wall_hulls += usize::from(patch.hull == Some(Hull::NoFaces));
                    unmerged += usize::from(patch.hull == Some(Hull::Unmerged));
                    no_footprint += usize::from(patch.footprint.is_none() && patch.has_points);
                    drawn_flat += usize::from(patch.footprint.is_some());
                    shape = patch.footprint.map(crate::Shape::flat);
                }
                Ok(Decoded::Empty) => {}
                Ok(Decoded::Flat(rings)) => flat_rings += rings,
                Err(()) => {
                    bad_geometries += 1;
                    report.skipped += 1;
                }
            }
        }
        ds.push_next_shape(shape, attrs);
    }
    // Kept as the file holds them, in its own system; counted when they have no place in
    // longitude/latitude, with the layer's box there, on threads once there are many.
    let counted = match &to_lonlat {
        Some(t) => crate::ReadPlaces::by(&ds.features, |g| crate::io::places_lonlat(g, t))?,
        None => crate::ReadPlaces::default(),
    };
    if bad_text > 0 {
        report.messages.push(encoding(name, "its text values", bad_text));
    }
    report.rounded_dates = crate::source::rounded_serials_note(&ds.fields, &rounded_dates);
    report.messages.extend(report.rounded_dates.clone().map(|n| n.prefixed(name)));
    report.unread_dates = crate::source::unread_dates_note(&ds.fields, &unread_dates);
    report.messages.extend(report.unread_dates.clone().map(|n| n.prefixed(name)));
    if flat_rings > 0 {
        let rings = if flat_rings == 1 { "1 polygon ring has".to_string() } else { format!("{flat_rings} polygon rings have") };
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedRing, format!("{name}: {rings} no area: left out")));
    }
    if curves > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::ApproximatedCurve,
            format!("{name}: {curves} curved segments are drawn as straight lines"),
        ));
    }
    if let Some(c) = crs.filter(|_| to_lonlat.is_some()) {
        report.messages.extend(crate::io::beyond_lonlat_note("features", counted.beyond, c).map(|n| format!("{name}: {n}")));
    }
    if let Some(c) = crs.filter(|_| to_lonlat.is_some()) {
        ds.features.keep_lonlat_extent(c, generation, counted.all);
        report
            .messages
            .extend(crate::io::kept_unplaced_note("features", counted.unplaced, counted.placed == 0, c).map(|n| n.prefixed(name)));
    }
    // A table declares its measures for every shape.
    let from = report.messages.len();
    ds.drop_zm(&mut report, lossy_patches);
    if unread_zm > 0 {
        ds.zm_dropped = true;
        let features = if unread_zm == 1 { "1 feature".to_string() } else { format!("{unread_zm} features") };
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedZm,
            format!("{features} had Z or M values (heights or measures) that can't be read, which were dropped; any others are kept"),
        ));
    }
    report.messages.count_infinite_zm(infinite_zm);
    let lost: Vec<crate::loss::Note> = report.messages.drain(from..).map(|n| n.prefixed(name)).collect();
    report.messages.extend(lost);
    // The vertical system of heights that are kept is recorded, so it isn't said to be lost.
    let mut vertical = None;
    if let Some(wkt) = wkt.filter(|_| ds.features.rows().any(crate::has_height)) {
        let assumed = sharing.iter().any(|n| n.loss == Some(crate::loss::LossCode::AssumedCrs));
        let own = (!assumed).then_some(crs.unwrap_or(Crs::LonLat));
        let mut said: crate::loss::Notes = crate::raster::wkt::vertical_note(wkt).into_iter().collect();
        vertical = crate::raster::wkt::vertical_recorded(wkt, own, &mut said);
        vertical = crate::raster::heights::recordable(vertical, own, &mut said);
        let other = |n: &crate::loss::Note| n.loss != Some(crate::loss::LossCode::DroppedVerticalCrs);
        report.messages.retain(other);
        sharing.retain(other);
        for note in said.into_iter().map(|n| n.prefixed("coordinate system")) {
            sharing.push(note.clone());
            report.messages.push(note);
        }
    }
    ds.record_vertical(vertical);
    if patches {
        // A loss only when a multipatch was drawn flat: for a table without one it only says how.
        let text = "3D multipatches are drawn as their footprints, with their lowest and highest Z in z_min and z_max, and the difference in height";
        let how = if drawn_flat > 0 {
            crate::loss::Note::loss(crate::loss::LossCode::ApproximatedMultipatch, text.to_string())
        } else {
            crate::loss::Note::from(text)
        };
        sharing.push(how.clone());
        report.messages.push(how);
    }
    if no_footprint > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::DroppedGeometry,
            format!("{name}: {no_footprint} multipatches have no footprint (their points don't outline an area: fewer than three, all on one line, or not finite numbers): they are kept without geometry"),
        ));
    }
    if wall_hulls > 0 {
        report.messages.push(crate::loss::Note::loss(
            crate::loss::LossCode::ApproximatedMultipatch,
            format!("{name}: {wall_hulls} multipatches with no faces seen from above are drawn as the outline of their points"),
        ));
    }
    if unmerged > 0 {
        let text = if cfg!(target_arch = "wasm32") {
            format!("{name}: {unmerged} multipatches are drawn as the outline of their points (the desktop app draws their footprints)")
        } else {
            format!("{name}: {unmerged} multipatches whose faces couldn't be merged are drawn as the outline of their points")
        };
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::ApproximatedMultipatch, text));
    }
    if bad_geometries > 0 {
        let what = if bad_geometries == 1 {
            format!("{name}: 1 feature had an unreadable or non-finite geometry and is kept without geometry")
        } else {
            format!("{name}: {bad_geometries} features had unreadable or non-finite geometries and are kept without geometry")
        };
        report.messages.push(crate::loss::Note::loss(crate::loss::LossCode::DroppedGeometry, what));
    }
    Ok(Some((ds, report, sharing)))
}

// ---------------------------------------------------------------------------------------------
// Bytes

/// A reader over a byte slice that never reads past its end.
struct Cur<'a> {
    b: &'a [u8],
    i: usize,
}

impl<'a> Cur<'a> {
    fn new(b: &'a [u8], i: usize) -> Self {
        Cur { b, i }
    }
    fn bytes(&mut self, n: usize) -> Option<&'a [u8]> {
        let out = self.b.get(self.i..self.i.checked_add(n)?)?;
        self.i += n;
        Some(out)
    }
    fn skip(&mut self, n: usize) -> Option<()> {
        self.bytes(n).map(|_| ())
    }
    fn u8(&mut self) -> Option<u8> {
        self.bytes(1).and_then(|b| b.first().copied())
    }
    fn arr<const N: usize>(&mut self) -> Option<[u8; N]> {
        self.bytes(N).and_then(|b| b.try_into().ok())
    }
    fn i16(&mut self) -> Option<i16> {
        self.arr().map(i16::from_le_bytes)
    }
    fn i32(&mut self) -> Option<i32> {
        self.arr().map(i32::from_le_bytes)
    }
    fn u32(&mut self) -> Option<u32> {
        self.arr().map(u32::from_le_bytes)
    }
    fn i64(&mut self) -> Option<i64> {
        self.arr().map(i64::from_le_bytes)
    }
    fn f32(&mut self) -> Option<f32> {
        self.arr().map(f32::from_le_bytes)
    }
    fn f64(&mut self) -> Option<f64> {
        self.arr().map(f64::from_le_bytes)
    }
    /// An unsigned little-endian base-128 number (at most 64 bits).
    fn varuint(&mut self) -> Option<u64> {
        let mut v: u64 = 0;
        for shift in (0..64).step_by(7) {
            let part = u64::from(self.u8()?);
            // Bits past the 64th are refused, not dropped.
            if shift > 57 && (part & 0x7F) >> (64 - shift) != 0 {
                return None;
            }
            v |= (part & 0x7F) << shift;
            if part & 0x80 == 0 {
                return Some(v);
            }
        }
        None
    }
    /// A signed base-128 number: the first byte's 0x40 bit is the sign.
    fn varint(&mut self) -> Option<i64> {
        let c = self.u8()?;
        let negative = c & 0x40 != 0;
        let mut v: u64 = u64::from(c & 0x3F);
        let mut more = c & 0x80 != 0;
        let mut shift = 6u32;
        while more {
            let part = u64::from(self.u8()?);
            // Bits past the 64th are refused, not dropped.
            if shift >= 64 || (shift > 57 && (part & 0x7F) >> (64 - shift) != 0) {
                return None;
            }
            v |= (part & 0x7F) << shift;
            shift += 7;
            more = part & 0x80 != 0;
        }
        // A magnitude past `i64::MAX` (which `-i64::MIN` would overflow) is refused.
        let v = i64::try_from(v).ok()?;
        Some(if negative { -v } else { v })
    }
    /// A count, bounded by `max` and by the bytes left (each item takes at least `min_bytes`).
    fn count(&mut self, max: u64, min_bytes: usize) -> Option<usize> {
        let n = self.varuint()?;
        let left = (self.b.len().saturating_sub(self.i) / min_bytes.max(1)) as u64;
        (n <= max && n <= left.max(1)).then(|| usize::try_from(n).ok()).flatten()
    }
}

/// UTF-8 text, and how many runs of bytes that aren't UTF-8 were each replaced (U+FFFD).
pub(crate) fn utf8_text(b: &[u8]) -> (String, usize) {
    let (mut text, mut bad) = (String::with_capacity(b.len()), 0);
    for chunk in b.utf8_chunks() {
        text.push_str(chunk.valid());
        if !chunk.invalid().is_empty() {
            text.push(char::REPLACEMENT_CHARACTER);
            bad += 1;
        }
    }
    (text, bad)
}

// ---------------------------------------------------------------------------------------------
// Tables

/// A field's type.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Kind {
    Int16,
    Int32,
    Float32,
    Float64,
    Text,
    Date,
    ObjectId,
    Geometry,
    Binary,
    Raster,
    Guid,
    GlobalId,
    Xml,
    Int64,
    DateOnly,
    TimeOnly,
    DateTimeOffset,
}

impl Kind {
    fn of(code: u8) -> Option<Kind> {
        Some(match code {
            0 => Kind::Int16,
            1 => Kind::Int32,
            2 => Kind::Float32,
            3 => Kind::Float64,
            4 => Kind::Text,
            5 => Kind::Date,
            6 => Kind::ObjectId,
            7 => Kind::Geometry,
            8 => Kind::Binary,
            9 => Kind::Raster,
            10 => Kind::Guid,
            11 => Kind::GlobalId,
            12 => Kind::Xml,
            13 => Kind::Int64,
            14 => Kind::DateOnly,
            15 => Kind::TimeOnly,
            16 => Kind::DateTimeOffset,
            _ => return None,
        })
    }
}

#[derive(Clone, Debug)]
struct FieldDef {
    name: String,
    alias: String,
    kind: Kind,
    /// Its bit in each row's null flags, for a field that can be null.
    null_bit: Option<usize>,
    /// Characters of its name and of its alias that couldn't be read.
    name_unreadable: usize,
    alias_unreadable: usize,
}

/// How a geometry field's coordinates are stored.
#[derive(Clone, Debug)]
struct GeomDef {
    wkt: String,
    /// Characters of `wkt` that couldn't be read.
    wkt_unreadable: usize,
    x0: f64,
    y0: f64,
    xy_scale: f64,
    /// The grid of the heights, when it gives one.
    z: Option<Grid>,
    /// The grid of the measures, when it gives one that can be used.
    m: Option<Grid>,
}

/// The grid heights or measures are stored on: whole steps from its origin.
#[derive(Clone, Copy, Debug)]
struct Grid {
    origin: f64,
    /// Steps per unit.
    scale: f64,
}

/// A table's kind of geometry.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shape {
    None,
    Point,
    Multipoint,
    Polyline,
    Polygon,
    Multipatch,
    Other(u8),
}

struct Table {
    fields: Vec<FieldDef>,
    geometry: Option<GeomDef>,
    shape: Shape,
    /// Strings are UTF-8 (else UTF-16).
    utf8: bool,
    /// How many fields have a bit in each row's null flags.
    nullable: usize,
    /// The geometries carry M values, which a multipatch's footprint has no place for.
    has_m: bool,
}

/// One field's value in a row: a value, or a geometry's bytes.
struct Cell<'a> {
    /// A stored, non-null date was invalid; the table read counts it by field.
    invalid_date: bool,
    /// Characters of a text value that couldn't be read (replaced).
    bad_chars: usize,
    rounded_date: bool,
    value: Value,
    blob: Option<&'a [u8]>,
}

impl Table {
    /// Reads a table's header: its fields, geometry kind and definition, and whether geometries
    /// carry Z or M values.
    fn parse(t: &[u8]) -> Result<Table> {
        let bad = |what: &str| DataError::Format(format!("unreadable table ({what})"));
        let mut c = Cur::new(t, 32);
        let at = c.i64().and_then(|o| usize::try_from(o).ok()).ok_or_else(|| bad("header"))?;
        let mut c = Cur::new(t, at);
        c.skip(8).ok_or_else(|| bad("field header"))?;
        let flags = c.u32().ok_or_else(|| bad("field header"))?;
        let count = c.i16().and_then(|n| usize::try_from(n).ok()).filter(|&n| n <= MAX_FIELDS).ok_or_else(|| bad("field count"))?;
        let has_z = flags & 0x8000_0000 != 0;
        let has_m = flags & 0x4000_0000 != 0;
        let shape = match flags & 0xFF {
            0 => Shape::None,
            1 => Shape::Point,
            2 => Shape::Multipoint,
            3 => Shape::Polyline,
            4 => Shape::Polygon,
            9 => Shape::Multipatch,
            other => Shape::Other(other as u8),
        };
        let mut fields = Vec::with_capacity(count);
        let mut geometry = None;
        for _ in 0..count {
            let Some((name, name_unreadable)) = c.u8().and_then(|n| c.bytes(usize::from(n) * 2)).map(|b| crate::io::utf16_text(b, false))
            else {
                return Err(DataError::Unsupported("a field this reader doesn't know (a raster field?)".into()));
            };
            let field = (|| -> Option<(String, usize, Kind, bool, Option<GeomDef>)> {
                let n = usize::from(c.u8()?);
                let (alias, alias_unreadable) = crate::io::utf16_text(c.bytes(n * 2)?, false);
                let code = c.u8()?;
                let kind = Kind::of(code)?;
                let mut geom = None;
                let flag = match kind {
                    Kind::Text => {
                        c.skip(4)?;
                        let flag = c.u8()?;
                        // Default bytes follow whenever length > 0, even without the editable bit (0x04).
                        let default = usize::try_from(c.varuint()?).ok()?;
                        c.skip(default)?;
                        flag
                    }
                    Kind::ObjectId => {
                        c.skip(1)?;
                        c.u8()?
                    }
                    Kind::Geometry => {
                        c.skip(1)?;
                        let flag = c.u8()?;
                        let n = usize::try_from(c.i16()?).ok()?;
                        // Counted apart: said only if the WKT is what places the layer.
                        let (wkt, wkt_unreadable) = crate::io::utf16_text(c.bytes(n)?, false);
                        let g = c.u8()?;
                        let (m, z) = (g & 2 != 0, g & 4 != 0);
                        let (x0, y0, xy_scale) = (c.f64()?, c.f64()?, c.f64()?);
                        let m = if m { Some(Grid { origin: c.f64()?, scale: c.f64()? }) } else { None };
                        let z = if z { Some(Grid { origin: c.f64()?, scale: c.f64()? }) } else { None };
                        // Tolerances, then the extent (and its Z and M ranges).
                        c.skip(8 + if m.is_some() { 8 } else { 0 } + if z.is_some() { 8 } else { 0 } + 32)?;
                        if has_z {
                            c.skip(16)?;
                        }
                        if has_m {
                            c.skip(16)?;
                        }
                        // The spatial index's grid sizes.
                        c.skip(1)?;
                        let grids = usize::try_from(c.u32()?).ok().filter(|&n| n <= 3)?;
                        c.skip(grids * 8)?;
                        let usable = |s: f64| s.is_finite() && s > 0.0;
                        let fits = |g: &Grid| usable(g.scale) && g.origin.is_finite();
                        if !usable(xy_scale) || !x0.is_finite() || !y0.is_finite() || !z.as_ref().is_none_or(fits) {
                            return None;
                        }
                        // Measures without a usable grid can't be read; what has them says so.
                        geom = Some(GeomDef { wkt, wkt_unreadable, x0, y0, xy_scale, z, m: m.filter(fits) });
                        flag
                    }
                    Kind::Binary | Kind::Guid | Kind::GlobalId | Kind::Xml => {
                        c.skip(1)?;
                        c.u8()?
                    }
                    // Raster fields have a layout of their own; such tables are left to GDAL.
                    Kind::Raster => return None,
                    _ => {
                        c.skip(1)?;
                        let flag = c.u8()?;
                        // Default bytes follow whenever length > 0, even without the editable bit (0x04).
                        let default = usize::from(c.u8()?);
                        c.skip(default)?;
                        flag
                    }
                };
                let nullable = kind != Kind::ObjectId && flag & 1 != 0;
                Some((alias, alias_unreadable, kind, nullable, geom))
            })();
            let Some((alias, alias_unreadable, kind, nullable, g)) = field else {
                let why = if name.is_empty() {
                    "a field this reader doesn't know (a raster field?)".into()
                } else {
                    format!("a field this reader doesn't know ('{}'; a raster field?)", crate::loss::shown(&name))
                };
                return Err(DataError::Unsupported(why));
            };
            if g.is_some() && geometry.is_none() {
                geometry = g;
            }
            fields.push(FieldDef { name, alias, kind, null_bit: nullable.then_some(0), name_unreadable, alias_unreadable });
        }
        // The null flags have a bit for each field that can be null, in order.
        let mut nullable = 0usize;
        for f in &mut fields {
            if f.null_bit.is_some() {
                f.null_bit = Some(nullable);
                nullable += 1;
            }
        }
        Ok(Table { fields, geometry, shape, utf8: flags & 0x100 != 0, nullable, has_m })
    }

    fn field(&self, name: &str) -> Option<usize> {
        self.fields.iter().position(|f| f.name.eq_ignore_ascii_case(name))
    }

    /// A row's values, by field (the object ID's is `Null`: it isn't stored). `None` when the row
    /// can't be read.
    fn row<'a>(&self, t: &'a [u8], offset: usize) -> Option<Vec<Cell<'a>>> {
        let mut c = Cur::new(t, offset);
        let size = usize::try_from(c.i32()?).ok()?;
        let body = c.bytes(size)?;
        let mut c = Cur::new(body, 0);
        let nulls = c.bytes(self.nullable.div_ceil(8))?;
        let mut out = Vec::with_capacity(self.fields.len());
        for f in &self.fields {
            let null = f.null_bit.is_some_and(|bit| nulls.get(bit / 8).is_some_and(|b| b >> (bit % 8) & 1 == 1));
            if null || f.kind == Kind::ObjectId {
                out.push(Cell { value: Value::Null, blob: None, invalid_date: false, rounded_date: false, bad_chars: 0 });
                continue;
            }
            // Text and how many of its characters couldn't be read: UTF-16, or UTF-8 in a table
            // that says so.
            let text = |b: &[u8]| if self.utf8 { utf8_text(b) } else { crate::io::utf16_text(b, false) };
            let cell = |value: Value| Cell { value, blob: None, invalid_date: false, rounded_date: false, bad_chars: 0 };
            let date_cell = |days: f64, offset: Option<i16>, only: bool| {
                let (value, rounded) = gdb_datetime(days, offset);
                let value = match value {
                    Value::DateTime(t) if only && days.fract() == 0.0 && t.is_date() => Value::Date(t.date()),
                    Value::DateTime(_) if only => Value::Null,
                    v => v,
                };
                // A date-only field rejects a supplied time, even one rounding to midnight.
                let rounded_date = rounded && !only && !value.is_null();
                Cell { invalid_date: value.is_null(), rounded_date, value, blob: None, bad_chars: 0 }
            };
            out.push(match f.kind {
                Kind::Int16 => cell(Value::Int(i64::from(c.i16()?))),
                Kind::Int32 => cell(Value::Int(i64::from(c.i32()?))),
                Kind::Int64 => cell(Value::Int(c.i64()?)),
                Kind::Float32 => cell(float(f64::from(c.f32()?))),
                Kind::Float64 => cell(float(c.f64()?)),
                Kind::Text | Kind::Xml => {
                    let n = usize::try_from(c.varuint()?).ok()?;
                    let (value, bad_chars) = text(c.bytes(n)?);
                    Cell { bad_chars, ..cell(Value::Text(value)) }
                }
                Kind::Date => date_cell(c.f64()?, None, false),
                Kind::DateOnly => date_cell(c.f64()?, None, true),
                Kind::TimeOnly => cell(date(c.f64()?, "HH:mm:ss")),
                Kind::DateTimeOffset => {
                    let days = c.f64()?;
                    let minutes = c.i16()?;
                    date_cell(days, Some(minutes), false)
                }
                Kind::Guid | Kind::GlobalId => cell(Value::Text(guid(c.bytes(16)?))),
                Kind::Geometry => {
                    let n = usize::try_from(c.varuint()?).ok()?;
                    Cell { value: Value::Null, blob: Some(c.bytes(n)?), invalid_date: false, rounded_date: false, bad_chars: 0 }
                }
                Kind::Binary => {
                    let n = usize::try_from(c.varuint()?).ok()?;
                    c.skip(n)?;
                    cell(Value::Null)
                }
                Kind::ObjectId | Kind::Raster => cell(Value::Null),
            });
        }
        Some(out)
    }
}

fn float(v: f64) -> Value {
    if v.is_finite() { Value::Float(v) } else { Value::Null }
}

/// FileGDB days count from 1899-12-30. Offset fields store local clock days and minutes east
/// of UTC. Round the binary floating-point serial to microseconds, retaining its precision; the
/// boolean says the serial held more than the microsecond.
fn gdb_datetime(days: f64, offset: Option<i16>) -> (Value, bool) {
    let Some((wall, rounded)) = crate::date::binary_serial_datetime(days, -25_569) else { return (Value::Null, false) };
    let t = match offset {
        None => Some(wall),
        Some(off) => wall.micros().checked_sub(i64::from(off) * 60_000_000).and_then(|v| crate::DateTime::with_offset(v, off)),
    };
    (t.map(Value::DateTime).unwrap_or_default(), rounded)
}

/// Days since 1899-12-30 as text in `fmt`.
fn date(days: f64, fmt: &str) -> Value {
    // 1970-01-01 is day 25,569.
    let ms = (days - 25_569.0) * 86_400_000.0;
    if ms.is_finite() && ms.abs() < 1e16 { Value::Text(crate::time::format(ms, fmt)) } else { Value::Null }
}

/// A GUID as `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` (its first three groups little-endian).
fn guid(b: &[u8]) -> String {
    let h = |r: &[usize]| r.iter().filter_map(|&i| b.get(i)).map(|x| format!("{x:02X}")).collect::<String>();
    format!("{{{}-{}-{}-{}-{}}}", h(&[3, 2, 1, 0]), h(&[5, 4]), h(&[7, 6]), h(&[8, 9]), h(&[10, 11, 12, 13, 14, 15]))
}

/// The bytes the row at `offset` of table `t` takes, its size first; `None` when it runs past the
/// table's end, so it isn't read.
fn row_size(t: &[u8], offset: usize) -> Option<usize> {
    let mut c = Cur::new(t, offset);
    let size = usize::try_from(c.i32()?).ok()?;
    c.bytes(size)?;
    size.checked_add(4)
}

/// Where each row starts in its table, from the `.gdbtablx`: `(object ID, offset)` for every row
/// not deleted.
fn row_offsets(t: &[u8], x: &[u8]) -> Result<Vec<(u64, usize)>> {
    let bad = |what: &str| DataError::Format(format!("unreadable row index ({what})"));
    let mut c = Cur::new(x, 0);
    let version = c.i32().ok_or_else(|| bad("header"))?;
    let blocks = c.i32().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad("header"))?;
    let rows_v3 = c.i32().ok_or_else(|| bad("header"))?;
    let width = c.i32().and_then(|n| usize::try_from(n).ok()).filter(|w| (4..=6).contains(w)).ok_or_else(|| bad("offset size"))?;
    let stored = blocks.checked_mul(1024).ok_or_else(|| bad("block count"))?;
    let trailer = stored.checked_mul(width).and_then(|n| n.checked_add(16)).filter(|&n| n <= x.len()).ok_or_else(|| bad("block count"))?;
    let mut c = Cur::new(x, trailer);
    // Which 1024-row blocks are stored, when some are left out; and how many rows there are.
    let (bitmap, total): (Option<&[u8]>, usize) = match version {
        3 => {
            let words = c.i32().and_then(|n| usize::try_from(n).ok()).unwrap_or(0);
            let total = usize::try_from(rows_v3).map_err(|_| bad("row count"))?;
            if words == 0 {
                (None, total)
            } else {
                c.skip(12).ok_or_else(|| bad("bitmap"))?;
                (Some(c.bytes(words.checked_mul(4).ok_or_else(|| bad("bitmap"))?).ok_or_else(|| bad("bitmap"))?), total)
            }
        }
        4 => {
            let total = c.i64().and_then(|n| usize::try_from(n).ok()).ok_or_else(|| bad("row count"))?;
            let varying = c.i32().ok_or_else(|| bad("trailer"))?;
            if varying != 0 {
                return Err(DataError::Unsupported("a row index with missing blocks".into()));
            }
            (None, total)
        }
        _ => return Err(DataError::Unsupported(format!("row index version {version}"))),
    };
    // Block by block (1024 rows each): a block the bitmap leaves out is passed over whole, and no
    // more blocks are looked at than are stored or the bitmap has bits for, whatever the row count
    // in the header says.
    let in_blocks = match bitmap {
        None => total.min(stored).div_ceil(1024),
        Some(bits) => total.div_ceil(1024).min(bits.len().saturating_mul(8)),
    };
    let mut out = Vec::new();
    let mut stored_before = 0usize;
    for block in 0..in_blocks {
        let present = bitmap.is_none_or(|bits| bits.get(block / 8).is_some_and(|b| b >> (block % 8) & 1 == 1));
        if !present {
            continue;
        }
        if stored_before >= blocks {
            break;
        }
        let first = stored_before * 1024;
        stored_before += 1;
        for k in 0..1024 {
            let row = block * 1024 + k;
            if row >= total {
                break;
            }
            let at = 16 + (first + k) * width;
            let Some(bytes) = x.get(at..at + width) else { break };
            let offset = bytes.iter().rev().fold(0u64, |v, &b| v << 8 | u64::from(b));
            if offset == 0 {
                continue;
            }
            if let Ok(offset) = usize::try_from(offset) {
                out.push((row as u64 + 1, offset));
            }
        }
    }
    // Check for duplicate offsets in place without allocating an auxiliary hash set.
    out.sort_unstable_by_key(|&(_, offset)| offset);
    if out.windows(2).any(|w| matches!(w, [(_, a), (_, b)] if a == b)) {
        return Err(bad("duplicate row offset"));
    }
    // Nor may rows take more than the file together, as only ones that overlap do: each in the
    // next, a small file's would take the square of its size once read.
    let taken = out.iter().fold(0usize, |sum, &(_, offset)| sum.saturating_add(row_size(t, offset).unwrap_or(0)));
    if taken > t.len() {
        return Err(bad("rows that overlap, larger together than the file"));
    }
    out.sort_unstable_by_key(|&(row, _)| row);
    Ok(out)
}

// ---------------------------------------------------------------------------------------------
// Geometry

enum Decoded {
    Shape(Decode),
    Patch(Patch),
    Empty,
    /// A polygon of nothing but this many rings with no area.
    Flat(usize),
}

/// A point, line or polygon.
struct Decode {
    shape: crate::Shape,
    /// How many curved segments it draws straight.
    curves: usize,
    /// It has heights or measures that can't be read: those are left out, and any others are kept.
    unread_zm: bool,
    /// One of its heights or measures is infinite, which is read as missing.
    infinite_zm: bool,
    /// Rings with no area, left out with their heights and measures.
    flat_rings: usize,
}

/// A multipatch seen from above.
struct Patch {
    footprint: Option<Geometry>,
    /// Its lowest and highest Z.
    z: Option<(f64, f64)>,
    /// Why the footprint is the hull of its points, when it is.
    hull: Option<Hull>,
    /// Whether it has any points. One with none has nothing to outline: it isn't counted as lacking a footprint.
    has_points: bool,
    /// Its heights can't be read, so it lies flat and gets none.
    unread_z: bool,
    /// Some of its heights are infinite, so they count for nothing.
    infinite_z: bool,
}

const HAS_Z: u64 = 0x8000_0000;
const HAS_M: u64 = 0x4000_0000;
const HAS_CURVES: u64 = 0x2000_0000;

/// Whether a geometry of type `ty` holds heights, and measures, after its places: by its code, or
/// by its flags for one of the general types.
fn carries(ty: u64) -> (bool, bool) {
    match ty & 0xFF {
        9 | 10 | 19 | 20 => (true, false),
        11 | 13 | 15 | 18 => (true, true),
        21 | 23 | 25 | 28 => (false, true),
        50..=54 => (ty & HAS_Z != 0, ty & HAS_M != 0),
        _ => (false, false),
    }
}

/// The heights or measures of a shape's vertices.
enum Column {
    /// One per vertex.
    Values(Vec<f64>),
    /// The shape gives none.
    Absent,
    /// It gives them, but they can't be read.
    Unread,
}

/// `budget` is how many more faces the table's multipatches may merge (see [`MAX_TABLE_FACES`]).
fn decode_geometry(b: &[u8], def: &GeomDef, budget: &mut usize) -> std::result::Result<Decoded, ()> {
    let mut c = Cur::new(b, 0);
    let ty = c.varuint().ok_or(())?;
    let x = |v: f64| v / def.xy_scale + def.x0;
    let y = |v: f64| v / def.xy_scale + def.y0;
    match ty & 0xFF {
        0 => Ok(Decoded::Empty),
        // Points (2D, Z, M, ZM, and the general type).
        1 | 9 | 11 | 21 | 52 => {
            let (vx, vy) = (c.varuint().ok_or(())?, c.varuint().ok_or(())?);
            if vx == 0 || vy == 0 {
                return Ok(Decoded::Empty);
            }
            let (px, py) = (x((vx - 1) as f64), y((vy - 1) as f64));
            if !px.is_finite() || !py.is_finite() {
                return Err(());
            }
            let (has_z, has_m) = carries(ty);
            // Stored as its place is, a step past the grid's origin; 0 is no value.
            let mut one = |has: bool, grid: Option<&Grid>| match (has, grid) {
                (false, _) => Column::Absent,
                (true, None) => Column::Unread,
                (true, Some(grid)) => match c.varuint() {
                    None => Column::Unread,
                    Some(0) => Column::Absent,
                    Some(v) => Column::Values(vec![grid.at((v - 1) as f64)]),
                },
            };
            let z = one(has_z, def.z.as_ref());
            // Past a height that can't be read, where the measure is isn't known.
            let m = if matches!(z, Column::Unread) { Column::Absent } else { one(has_m, def.m.as_ref()) };
            Decode::new(Geometry::Point(Coord::new(px, py)), 0, z, m).map(Decoded::Shape)
        }
        // Multipoints.
        8 | 18 | 20 | 28 | 53 => {
            let n = c.count(MAX_PARTS, 2).ok_or(())?;
            for _ in 0..4 {
                c.varuint().ok_or(())?;
            }
            let pts = deltas(&mut c, n, def)?;
            if pts.is_empty() {
                return Ok(Decoded::Empty);
            }
            let (z, m) = columns(&mut c, n, ty, def, 0);
            Decode::new(Geometry::MultiPoint(pts), 0, z, m).map(Decoded::Shape)
        }
        // Lines and polygons (and the general types, with curves).
        code @ (3 | 10 | 13 | 23 | 50 | 5 | 15 | 19 | 25 | 51) => {
            let general = code == 50 || code == 51;
            let polygon = matches!(code, 5 | 15 | 19 | 25 | 51);
            let n = c.count(MAX_PARTS, 2).ok_or(())?;
            let parts = c.count(MAX_PARTS, 1).ok_or(())?;
            let curves = if general && ty & HAS_CURVES != 0 { c.count(MAX_PARTS, 1).ok_or(())? } else { 0 };
            for _ in 0..4 {
                c.varuint().ok_or(())?;
            }
            let sizes = part_sizes(&mut c, n, parts)?;
            let pts = deltas(&mut c, n, def)?;
            let (mut z, mut m) = columns(&mut c, n, ty, def, curves);
            let mut ranges = ranges(&sizes);
            let mut outer = Vec::new();
            let mut flat_rings = 0;
            if polygon {
                // Clockwise rings are outer; each counterclockwise one is a hole in the one before.
                // A ring with no area (its points on a line) is neither, and is left out, its
                // heights and measures with it.
                let before = ranges.len();
                ranges.retain(|r| {
                    let a = pts.get(r.clone()).map_or(0.0, signed_area);
                    let kept = a != 0.0 && a.is_finite();
                    if kept {
                        outer.push(a < 0.0);
                    }
                    kept
                });
                flat_rings = before - ranges.len();
                if flat_rings > 0 {
                    z.keep(&ranges);
                    m.keep(&ranges);
                }
            }
            if ranges.is_empty() {
                return Ok(if flat_rings > 0 { Decoded::Flat(flat_rings) } else { Decoded::Empty });
            }
            let rings = ranges.into_iter().filter_map(|r| pts.get(r).map(<[Coord]>::to_vec));
            let geom = if polygon { crate::io::group_rings(rings.zip(outer).collect()) } else { Geometry::Line(rings.collect()) };
            Decode::new(geom, curves, z, m).map(|read| Decoded::Shape(Decode { flat_rings, ..read }))
        }
        // Multipatches: 3D surfaces (the general type, or the Shapefile ones GDAL writes, which
        // always have Z).
        code @ (31 | 32 | 54) => {
            let has_z = code != 54 || ty & HAS_Z != 0;
            let n = c.count(MAX_PARTS, 2).ok_or(())?;
            c.varuint().ok_or(())?;
            let parts = c.count(MAX_PARTS, 1).ok_or(())?;
            for _ in 0..4 {
                c.varuint().ok_or(())?;
            }
            let sizes = part_sizes(&mut c, n, parts)?;
            let mut kinds = Vec::with_capacity(parts);
            for _ in 0..parts {
                kinds.push(c.varuint().ok_or(())? & 0xF);
            }
            let pts = deltas(&mut c, n, def)?;
            // Heights, when stored (a multipatch without them lies flat).
            let zs = if has_z { def.z.as_ref().and_then(|grid| grid.values(&mut c, n)) } else { Some(Vec::new()) };
            let unread_z = zs.is_none();
            let zs = zs.unwrap_or_default();
            let infinite_z = zs.iter().any(|z| z.is_infinite());
            let z = zs.iter().fold(None, |r: Option<(f64, f64)>, &v| match r {
                _ if !v.is_finite() => r,
                None => Some((v, v)),
                Some((lo, hi)) => Some((lo.min(v), hi.max(v))),
            });
            let pts: Vec<P3> =
                pts.iter().enumerate().map(|(i, p)| [p.x, p.y, zs.get(i).copied().filter(|z| z.is_finite()).unwrap_or(0.0)]).collect();
            let (footprint, hull) = footprint(&split(&pts, &sizes), &kinds, budget);
            Ok(Decoded::Patch(Patch { footprint, z, hull, has_points: !pts.is_empty(), unread_z, infinite_z }))
        }
        _ => Err(()),
    }
}

/// The point counts of `parts` parts holding `n` points: all but the last are stored.
fn part_sizes(c: &mut Cur, n: usize, parts: usize) -> std::result::Result<Vec<usize>, ()> {
    if parts == 0 {
        return Ok(Vec::new());
    }
    let mut sizes = Vec::with_capacity(parts);
    let mut sum = 0usize;
    for _ in 1..parts {
        let s = c.count(MAX_PARTS, 1).ok_or(())?;
        sum = sum.checked_add(s).ok_or(())?;
        sizes.push(s);
    }
    sizes.push(n.checked_sub(sum).ok_or(())?);
    Ok(sizes)
}

/// `n` points stored as deltas from the one before (across parts).
fn deltas(c: &mut Cur, n: usize, def: &GeomDef) -> std::result::Result<Vec<Coord>, ()> {
    let (mut dx, mut dy) = (0i64, 0i64);
    let mut pts = Vec::with_capacity(n);
    for _ in 0..n {
        dx = dx.checked_add(c.varint().ok_or(())?).ok_or(())?;
        dy = dy.checked_add(c.varint().ok_or(())?).ok_or(())?;
        let (x, y) = (dx as f64 / def.xy_scale + def.x0, dy as f64 / def.xy_scale + def.y0);
        if !x.is_finite() || !y.is_finite() {
            return Err(());
        }
        pts.push(Coord::new(x, y));
    }
    Ok(pts)
}

impl Grid {
    fn at(&self, steps: f64) -> f64 {
        steps / self.scale + self.origin
    }

    /// `n` values stored as deltas from the one before, NaN for a vertex without one; `None` when
    /// they can't be read, or there is no memory for them.
    fn values(&self, c: &mut Cur, n: usize) -> Option<Vec<f64>> {
        let mut out = Vec::new();
        out.try_reserve_exact(n.min(c.b.len().saturating_sub(c.i))).ok()?;
        let mut steps = 0i64;
        for _ in 0..n {
            steps = steps.checked_add(c.varint()?)?;
            // A vertex without a value is one or two steps below the origin: Esri's File Geodatabase
            // API writes the first, and its reader takes both so.
            out.push(if matches!(steps, -2 | -1) { f64::NAN } else { self.at(steps as f64) });
        }
        Some(out)
    }
}

/// The heights and the measures of a shape of type `ty` with `n` vertices, which follow its places;
/// its `curves` curves follow them.
fn columns(c: &mut Cur, n: usize, ty: u64, def: &GeomDef, curves: usize) -> (Column, Column) {
    /// What a shape without measures holds in their place, though its type has them: one byte, which
    /// is also that of a first vertex without one, two steps below the grid's origin.
    const NO_MEASURES: u8 = 66;
    let (has_z, has_m) = carries(ty);
    let read = |c: &mut Cur, grid: Option<&Grid>| grid.and_then(|g| g.values(c, n)).map_or(Column::Unread, Column::Values);
    let z = if has_z { read(c, def.z.as_ref()) } else { Column::Absent };
    // Past heights that can't be read, where the measures start isn't known.
    if !has_m || matches!(z, Column::Unread) {
        return (z, Column::Absent);
    }
    if c.b.get(c.i) != Some(&NO_MEASURES) {
        let m = read(c, def.m.as_ref());
        return (z, m);
    }
    // Only one of the two ends where the shape does. One vertex has no measure either way.
    if n < 2 || curves_end_shape(&Cur::new(c.b, c.i + 1), curves) {
        return (z, Column::Absent);
    }
    let m = read(c, def.m.as_ref());
    (z, if curves_end_shape(c, curves) { m } else { Column::Unread })
}

/// Whether `curves` curves, each the vertex it starts at, its type and its values, are what is left.
fn curves_end_shape(c: &Cur, curves: usize) -> bool {
    let mut c = Cur::new(c.b, c.i);
    for _ in 0..curves {
        let _start = c.varuint();
        let size = match c.varuint() {
            // A circular arc, a Bézier curve and an elliptic arc.
            Some(1) => 20,
            Some(4) => 32,
            Some(5) => 44,
            _ => return false,
        };
        if c.skip(size).is_none() {
            return false;
        }
    }
    c.i == c.b.len()
}

impl Column {
    /// Keeps the values of the vertices in `ranges`.
    fn keep(&mut self, ranges: &[std::ops::Range<usize>]) {
        if let Column::Values(values) = self {
            *values = ranges.iter().filter_map(|r| values.get(r.clone())).flatten().copied().collect();
        }
    }
}

impl Decode {
    /// `geometry` with the heights `z` and the measures `m` of its vertices, in their order, without
    /// those that can't be read.
    fn new(geometry: Geometry, curves: usize, z: Column, m: Column) -> std::result::Result<Self, ()> {
        let unread_zm = matches!(z, Column::Unread) || matches!(m, Column::Unread);
        let mut infinite_zm = false;
        // None for values no vertex has. An infinite one is no value either.
        let mut known = |column: Column| {
            let Column::Values(mut values) = column else { return None };
            for v in values.iter_mut().filter(|v| v.is_infinite()) {
                infinite_zm = true;
                *v = f64::NAN;
            }
            values.iter().any(|v| !v.is_nan()).then_some(values)
        };
        let (z, m) = (known(z), known(m));
        let shape = if z.is_none() && m.is_none() {
            crate::Shape::flat(geometry)
        } else {
            crate::Shape::with_zm(geometry, Zm::new(z, m).map_err(|_| ())?).map_err(|_| ())?
        };
        Ok(Decode { shape, curves, unread_zm, infinite_zm, flat_rings: 0 })
    }
}

/// Where each part of the given sizes lies among a shape's points, those without any left out.
fn ranges(sizes: &[usize]) -> Vec<std::ops::Range<usize>> {
    let mut at = 0usize;
    let part = |&size: &usize| {
        let from = at;
        at = at.saturating_add(size);
        from..at
    };
    sizes.iter().map(part).filter(|r| !r.is_empty()).collect()
}

/// Points cut into parts of the given sizes (sizes past the points are cut short).
fn split<T: Clone>(pts: &[T], sizes: &[usize]) -> Vec<Vec<T>> {
    let mut out = Vec::with_capacity(sizes.len());
    let mut at = 0usize;
    for &s in sizes {
        let end = at.saturating_add(s).min(pts.len());
        if let Some(part) = pts.get(at..end).filter(|p| !p.is_empty()) {
            out.push(part.to_vec());
        }
        at = end;
    }
    out
}

/// Twice the signed area of a ring (positive counterclockwise).
pub(crate) fn signed_area(ring: &[Coord]) -> f64 {
    // From the first point: products of projected coordinates in the millions (or more) would round
    // a small ring's area away.
    let o = ring.first().copied().unwrap_or(Coord::new(0.0, 0.0));
    let local = |c: &Coord| (c.x - o.x, c.y - o.y);
    ring.iter()
        .zip(ring.iter().cycle().skip(1))
        .map(|(a, b)| {
            let ((ax, ay), (bx, by)) = (local(a), local(b));
            ax * by - bx * ay
        })
        .sum()
}

/// A multipatch's faces, each its outer ring and then its holes: triangles from strips, fans and
/// triangle lists, and rings. At most [`MAX_FACES`] rings in total; the flag says some were left
/// out.
fn faces(parts: &[Vec<P3>], kinds: &[u64]) -> (Vec<Vec<Vec<P3>>>, bool) {
    faces_limited(parts, kinds, MAX_FACES)
}

fn faces_limited(parts: &[Vec<P3>], kinds: &[u64], limit: usize) -> (Vec<Vec<Vec<P3>>>, bool) {
    let mut faces: Vec<Vec<Vec<P3>>> = Vec::new();
    let mut rings = 0usize;
    let mut truncated = false;
    for (part, &kind) in parts.iter().zip(kinds) {
        // Faces and inner rings past the cap are left out, within a part too (one strip can hold millions).
        let room = limit.saturating_sub(rings);
        let has = match kind {
            0 | 1 => part.len().saturating_sub(2),
            6 => part.len() / 3,
            _ => 1,
        };
        if has > room {
            truncated = true;
        }
        if room == 0 {
            if truncated {
                break;
            }
            continue;
        }
        match kind {
            // Triangle strip, fan, triangles.
            0 => {
                let take = part.len().saturating_sub(2).min(room);
                faces.extend(part.windows(3).take(take).map(|w| vec![w.to_vec()]));
                rings += take;
            }
            1 => {
                if let Some((first, rest)) = part.split_first() {
                    let take = rest.len().saturating_sub(1).min(room);
                    faces.extend(
                        rest.windows(2)
                            .filter_map(|w| match w {
                                [a, b] => Some(vec![vec![*first, *a, *b]]),
                                _ => None,
                            })
                            .take(take),
                    );
                    rings += take;
                }
            }
            6 => {
                let take = (part.len() / 3).min(room);
                faces.extend(part.as_chunks::<3>().0.iter().take(take).map(|w| vec![w.to_vec()]));
                rings += take;
            }
            // An inner ring is a hole in the face before.
            3 => {
                match faces.last_mut() {
                    Some(face) => face.push(part.clone()),
                    None => faces.push(vec![part.clone()]),
                }
                rings += 1;
            }
            // Outer, first and plain rings.
            _ => {
                faces.push(vec![part.clone()]);
                rings += 1;
            }
        }
    }
    (faces, truncated)
}

/// A multipatch's footprint (see [`crate::footprint::footprint`]): the union of its faces seen
/// from above, or the hull of its points. More than [`MAX_FACES`] faces are never merged.
fn footprint(parts: &[Vec<P3>], kinds: &[u64], budget: &mut usize) -> (Option<Geometry>, Option<Hull>) {
    // Where no union runs (the browser), the faces aren't built at all: the hull stands in.
    let (faces, truncated) = if UNIONS { faces(parts, kinds) } else { (Vec::new(), false) };
    crate::footprint::footprint(&faces, truncated, parts, budget)
}

#[cfg(test)]
pub(crate) mod tests;
