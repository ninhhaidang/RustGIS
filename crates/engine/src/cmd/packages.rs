//! ArcGIS packages opened by Add Data (#4159): a project package (`.ppkx`), map package
//! (`.mpkx`) or layer package (`.lpkx`), or ArcMap's `.mpk` and `.lpk`, is unpacked to a folder of
//! its own in the packages folder ([`Session::packages_folder`], reused when it is there already)
//! and the datasets it holds are added: those in `commondata/` and in its newest version folder
//! ([`rustgis_data::package::contents`]). Each is named by its path inside the package
//! (`p30/chile.gdb`), and a layer of one by that path and its own name (`p30/chile.gdb/roads`),
//! as `info.fileLayers` lists them and Add Data's `"layer"` takes them.
//!
//! What the package holds that isn't data (its project, maps and layers, toolboxes and styles) is
//! said with its loss code; its older version folders, copies of the same data, are said too.
//!
//! One given by its address (`layer.addUrl`, #5086) is downloaded, unpacked from the bytes that came
//! ([`fetched`]) and added the same way: the project names its data in the folder, not the address.
//!
//! In the desktop app the unpack and the datasets' reads run on Add Data's read thread
//! ([`ahead`]), with progress and Cancel. Native only: the browser has no folder to unpack to.

use std::path::{Path, PathBuf};

use rustgis_data::package::{self, Contents, LeftOut, Unpacked};
use serde_json::{Value, json};

use super::ps;
use crate::{CmdResult, Session};

const NAME: &str = "Add Data";

/// The most datasets of a package an error names.
const MAX_NAMED: usize = 12;

/// Whether `path` is named like an ArcGIS package (by its extension, in any case).
pub(crate) fn has_package_name(path: &str) -> bool {
    Path::new(path)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| rustgis_data::formats::esri_package(&e.to_ascii_lowercase()).is_some())
}

/// Whether `path` is an ArcGIS package: named like one (by its extension, in any case), and not a folder holding an
/// Arc/Info grid (`rain.lpk/`, whose `hdr.adf` isn't named like one), which is a raster whatever its name ends in (#4633).
pub(crate) fn is_package(path: &str) -> bool {
    has_package_name(path) && !rustgis_data::raster::aig::is_grid_path(path)
}

/// A package unpacked, with what it holds and the datasets Add Data opens from it.
struct Opened {
    unpacked: Unpacked,
    contents: Contents,
    members: Vec<Member>,
    /// What `"layers"` named that isn't there or couldn't be listed, with why (only the first with
    /// its reason, `None` for the rest, which are counted by name): said by [`add`] with what else fails.
    unresolved: Vec<(String, Option<String>)>,
}

/// One dataset to add: Add Data's parameters for it, and its read when one was made ahead (and
/// for a file geodatabase, its feature classes and tables read ahead too).
struct Member {
    item: String,
    params: Value,
    ready: Option<super::reads::Ready>,
    geodatabase: Option<rustgis_data::Result<rustgis_data::filegdb::Read>>,
}

/// What [`ahead`] read: the package opened, or why not. The unpacking folders that couldn't be
/// removed meanwhile wait to be said, whether or not the read lands
/// ([`Session::say_packages_left_behind`]).
pub struct PackageRead {
    opened: Result<Opened, String>,
}

/// The key a package's read is placed under: the whole call, as `"layer"` picks what it reads.
fn key(p: &Value) -> String {
    format!("package:{p}")
}

/// The packages folder for `s`, or why there is none.
pub(crate) fn folder(s: &Session, path: &str) -> Result<PathBuf, String> {
    s.packages_folder_for(path).ok_or_else(|| no_folder(path))
}

/// Why the package `path` can't be unpacked when there is no packages folder.
pub(crate) fn no_folder(path: &str) -> String {
    format!("{path}: there is no folder to unpack packages to (no documents folder); name one with {}", rustgis_data::dirs::PACKAGES_ENV)
}

/// An item's path inside the package, with `/` between its parts on every system.
fn item_name(item: &Path) -> String {
    item.iter().map(|part| part.to_string_lossy()).collect::<Vec<_>>().join("/")
}

/// A dataset's layer listing, and (for a GeoPackage) the lowercase table names its whole add brings.
struct Listed {
    names: Option<Vec<String>>,
    whole: std::collections::HashSet<String>,
}

/// The layers `info.fileLayers` lists for the dataset at `dataset` (as the layer picker offers them),
/// or `None` for a PDF or a raster GDAL reads, whose page or subdataset its reader checks itself.
/// Of a dataset of one layer (a GeoJSON), whose reader would pass a name over, the layer names it
/// lists are its own, so no other name is one of its layers. For a GeoPackage, reuses one
/// [`super::layer::gpkg_whole_tables`] read so both layer resolution and whole-add coverage share it.
/// Listed with `p`'s options (its `crs`, which a model file may need); a listing that fails is the error.
fn layers_of(dataset: &Path, p: &Value) -> Result<Listed, String> {
    #[cfg(test)]
    LISTINGS.with(|n| n.set(n.get() + 1));
    if dataset.extension().is_some_and(|e| e.eq_ignore_ascii_case("pdf")) || is_gdal_raster(dataset) {
        return Ok(Listed { names: None, whole: std::collections::HashSet::new() });
    }
    if rustgis_data::raster::is_gpkg_name(&dataset.to_string_lossy())
        && let Ok(whole) = super::layer::gpkg_whole_tables(dataset)
    {
        let brought: std::collections::HashSet<String> = whole
            .features
            .iter()
            .chain(whole.rasters.iter().map(|(name, _)| name))
            .chain(&whole.tables)
            .map(|n| n.to_ascii_lowercase())
            .collect();
        let rasters = whole.rasters.into_iter().map(|(name, _)| name);
        let names = whole.features.into_iter().chain(rasters).chain(whole.tables).chain(whole.skipped).chain(whole.hidden).collect();
        return Ok(Listed { names: Some(names), whole: brought });
    }
    // A geodatabase's tables, and a network dataset's internal ones, which aren't listed but
    // still open by name (#4514). One that can't be listed so is left to the listing below.
    if rustgis_data::filegdb::is_geodatabase(dataset)
        && let Ok(listing) = rustgis_data::filegdb::list(dataset)
    {
        let names = listing.entries.into_iter().map(|e| e.name).chain(listing.internal).collect();
        return Ok(Listed { names: Some(names), whole: std::collections::HashSet::new() });
    }
    let mut s = Session::new(crate::Project::default());
    let listed = super::layer::listed_layers(&mut s, &listing_params(dataset, p))?;
    Ok(Listed {
        names: Some(
            ["layers", "rasters"]
                .iter()
                .filter_map(|key| listed.get(*key).and_then(Value::as_array))
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect(),
        ),
        whole: std::collections::HashSet::new(),
    })
}

/// Whether the dataset at `dataset`, added with no `"layer"`, brings several layers read one by
/// one: a geodatabase, or a GeoPackage, a DuckDB database or a file GDAL reads that lists more than
/// one. Those the layer picker lists without reading them; a file whose layers come from one read
/// (a KML, a zip) is bounded by that read, and naming a layer of it would save nothing.
fn brings_several_layers(dataset: &Path, p: &Value) -> bool {
    use rustgis_data::source;
    if rustgis_data::filegdb::is_geodatabase(dataset) {
        return true;
    }
    let name = dataset.to_string_lossy();
    if !(rustgis_data::raster::is_gpkg_name(&name) || source::duckdb::is_duckdb_name(&name) || source::gdal::is_gdal_name(&name)) {
        return false;
    }
    // One that can't be listed is left to its reader, which says what is wrong with it.
    let mut s = Session::new(crate::Project::default());
    super::layer::listed_layers(&mut s, &listing_params(dataset, p)).is_ok_and(|listed| listed["count"].as_u64().is_some_and(|n| n > 1))
}

/// Whether the dataset at `dataset` is a raster GDAL reads (an ERDAS Imagine image, a netCDF file),
/// whose subdatasets `info.fileLayers` doesn't list.
fn is_gdal_raster(dataset: &Path) -> bool {
    rustgis_data::raster::gdal::is_gdal_raster_name(&dataset.to_string_lossy())
}

/// `info.fileLayers`'s parameters for the dataset at `dataset`, with the options `p` gives it
/// (`crs`).
fn listing_params(dataset: &Path, p: &Value) -> Value {
    let mut q = json!({"path": dataset.display().to_string()});
    if let Some(crs) = p.get("crs").filter(|c| !c.is_null()) {
        q["crs"] = crs.clone();
    }
    q
}

/// The entries of folders of an unpacked package ([`entries_of`]), by the folder's path in it: each
/// folder is listed once, however many of its files are named. The error of one that can't be read.
type Folders = std::collections::HashMap<PathBuf, Result<Entries, String>>;

/// A folder's entries by folded name. No more than the unpacker lets a package hold.
type Entries = std::collections::HashMap<String, Vec<(PathBuf, std::fs::FileType)>>;

/// What `folder` inside `unpacked` holds, by name as names are compared
/// ([`rustgis_data::package::folded_name`]): each entry's path in the package, and what it is
/// itself (a link, not what it leads to). Fails when it can't be read, or on Cancel.
fn entries_of(unpacked: &Path, folder: &Path) -> Result<Entries, String> {
    let full = unpacked.join(folder);
    let unread = |e: std::io::Error| format!("{}: {e}", full.display());
    let mut entries = Entries::new();
    for entry in std::fs::read_dir(&full).map_err(unread)? {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let entry = entry.map_err(unread)?;
        // One whose name isn't text can't be asked for.
        if let Some(name) = entry.file_name().to_str() {
            let kind = entry.file_type().map_err(unread)?;
            entries.entry(rustgis_data::package::folded_name(name)).or_default().push((folder.join(name), kind));
        }
    }
    Ok(entries)
}

/// The error of `want` when it is spelled as none of `names`, which are its name but for case or
/// accents.
fn spelled_as_none(want: &str, names: &[String]) -> String {
    let spelled = names.iter().take(MAX_NAMED).map(String::as_str).collect::<Vec<_>>().join(", ");
    let more = if names.len() > MAX_NAMED { ", …" } else { "" };
    format!(
        "'{want}' may be any of {} items of the package, whose names differ by case or accents alone: name one as it is spelled there ({spelled}{more})",
        names.len()
    )
}

/// A file or file geodatabase inside the folder `unpacked` named by `want` (a path inside the
/// package, `/` between its parts, without regard to case, as [`Index`] finds the datasets), when
/// it is one, by its path as it is spelled there. Of several spelled alike but for their case (the
/// unpacker makes no such two, but the folder may have been changed since), the one spelled as asked,
/// also when a folder on the way to another can't be read; an error that names them when none is. It
/// is what the package holds that isn't added with the rest (a text file, data outside the folders
/// looked through), added by itself. Not a link, nor a file reached through one (a symbolic link or a
/// Windows junction at any part of `want`, which may lead out of the folder), a hidden file, or a
/// path out of the folder.
fn file_inside(unpacked: &Path, want: &str, folders: &mut Folders) -> Result<Option<PathBuf>, String> {
    let parts: Vec<&str> = want.split('/').collect();
    let plain = parts.iter().all(|part| !part.is_empty() && !part.starts_with('.') && !part.contains(['\\', ':']));
    if !plain {
        return Ok(None);
    }
    // Each part as it is, not what a link there leads to: folders, then the file.
    let mut found = vec![PathBuf::new()];
    let mut unread = None;
    for (depth, part) in parts.iter().enumerate() {
        let (part, last) = (rustgis_data::package::folded_name(part), depth + 1 == parts.len());
        let mut inside = Vec::new();
        for folder in found {
            let entries = match folders.entry(folder) {
                std::collections::hash_map::Entry::Occupied(known) => known.into_mut(),
                std::collections::hash_map::Entry::Vacant(new) => {
                    let entries = entries_of(unpacked, new.key());
                    // On Cancel the lookup ends, whatever else could be found.
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    new.insert(entries)
                }
            };
            let entries = match entries {
                Ok(entries) => entries,
                Err(e) => {
                    unread.get_or_insert_with(|| e.clone());
                    continue;
                }
            };
            for (entry, kind) in entries.get(&part).into_iter().flatten() {
                let geodatabase = || kind.is_dir() && rustgis_data::filegdb::is_geodatabase(&unpacked.join(entry));
                let takes = if last { kind.is_file() || geodatabase() } else { kind.is_dir() };
                if takes {
                    inside.push(entry.clone());
                }
            }
        }
        found = inside;
    }
    let asked: PathBuf = parts.iter().collect();
    // With a folder unread, what else has the name isn't known: only the one spelled as asked is sure.
    if let Some(unread) = unread {
        return if is_inside(unpacked, &parts) { Ok(Some(as_spelled(unpacked, &asked).unwrap_or(asked))) } else { Err(unread) };
    }
    if found.len() > 1 && !found.contains(&asked) {
        found.sort();
        return Err(spelled_as_none(want, &found.iter().map(|item| item_name(item)).collect::<Vec<_>>()));
    }
    Ok(if found.contains(&asked) { Some(asked) } else { found.pop() })
}

/// `asked`, a path in `unpacked`, as the system resolves it: on Windows and macOS, spelled as the disk
/// has it, whatever the case asked. Linux may keep the one asked ([`is_one_file`]). `None` where the
/// system doesn't say.
fn as_spelled(unpacked: &Path, asked: &Path) -> Option<PathBuf> {
    let (root, whole) = (unpacked.canonicalize().ok()?, unpacked.join(asked).canonicalize().ok()?);
    whole.strip_prefix(root).ok().map(Path::to_path_buf)
}

/// The first of `items` (paths in a package) that is the same file as each, or the path itself when
/// none before it is. Only paths alike but for case and accents are asked of `one_file`: a disk
/// that finds a name whatever its case may keep the one asked, so that one file has several paths.
fn first_of_each<'a>(items: impl Iterator<Item = &'a Path>, one_file: impl Fn(&Path, &Path) -> bool) -> Vec<&'a Path> {
    let mut alike: std::collections::HashMap<String, Vec<&Path>> = std::collections::HashMap::new();
    items
        .map(|item| {
            let firsts = alike.entry(rustgis_data::package::folded_name(&item.to_string_lossy())).or_default();
            if let Some(first) = firsts.iter().copied().find(|first| *first == item || one_file(first, item)) {
                return first;
            }
            firsts.push(item);
            item
        })
        .collect()
}

/// Whether two paths lead to one file or folder, by what the disk knows it by. Asked on Unix alone:
/// elsewhere only the paths are compared, which Windows gives as the disk spells them
/// ([`as_spelled`]) unless it can't resolve them. Not two hard links of a file, which are two names
/// the disk holds: what is read beside each (a shapefile's `.dbf`) may differ.
fn is_one_file(a: &Path, b: &Path) -> bool {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let known_by = |path: &Path| {
            let m = std::fs::symlink_metadata(path).ok().filter(|m| m.is_dir() || m.nlink() == 1)?;
            Some((m.dev(), m.ino()))
        };
        known_by(a).is_some_and(|a| known_by(b) == Some(a))
    }
    #[cfg(not(unix))]
    {
        a == b
    }
}

/// Whether `parts`, spelled as they are, lead to a file or file geodatabase in `unpacked`, through no
/// link. No folder is listed.
fn is_inside(unpacked: &Path, parts: &[&str]) -> bool {
    let Some((name, folders)) = parts.split_last() else { return false };
    let mut at = unpacked.to_path_buf();
    for folder in folders {
        at.push(folder);
        if !std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_dir()) {
            return false;
        }
    }
    at.push(name);
    std::fs::symlink_metadata(&at).is_ok_and(|m| m.is_file() || (m.is_dir() && rustgis_data::filegdb::is_geodatabase(&at)))
}

/// What a request asks of a package by name.
struct Wanted {
    /// What `"layer"` gives, or what `"layers"` gives (several, each as `"layer"` takes it, in the
    /// order given, each once). Empty for every dataset.
    names: Vec<String>,
    /// Whether they came as `"layers"`: one that isn't there is said with what else fails, not
    /// the error of the request.
    list: bool,
}

/// What `p` asks of a package by name. `shown` names the package in an error.
fn wanted(p: &Value, shown: &str) -> Result<Wanted, String> {
    let normal = |name: &str| name.trim().replace('\\', "/");
    let layer_given = p.get("layer").is_some_and(|v| !v.is_null() && !v.as_str().is_some_and(|s| s.trim().is_empty()));
    let one = ps(p, "layer").map(normal).filter(|l| !l.is_empty());
    let Some(list) = p.get("layers").filter(|l| !l.is_null()) else { return Ok(Wanted { names: one.into_iter().collect(), list: false }) };
    if layer_given {
        return Err(format!("{shown}: \"layer\" and \"layers\" were both given; give one"));
    }
    let given: Option<Vec<&str>> = list.as_array().and_then(|names| names.iter().map(Value::as_str).collect());
    let Some(given) = given else {
        return Err(format!("{shown}: \"layers\" is a list of names inside the package, such as [\"p30/a.geojson\", \"p30/b.geojson\"]"));
    };
    if given.is_empty() {
        return Err(format!("{shown}: \"layers\" is empty; name the layers to add, or leave it out to add every dataset"));
    }
    let mut seen = std::collections::HashSet::new();
    let mut names = Vec::new();
    for name in given {
        let name = normal(name);
        if name.is_empty() {
            return Err(format!("{shown}: \"layers\" holds a blank name; name the layers to add, or leave it out to add every dataset"));
        }
        // (Two that differ by case may be two files; what they name is added once, below.)
        if seen.insert(name.clone()) {
            names.push(name);
        }
    }
    Ok(Wanted { names, list: true })
}

/// Why a name asked for isn't added.
enum Miss {
    /// The package holds no such dataset or layer.
    Absent,
    /// A package of its own, at this path in the unpacked folder.
    Nested(PathBuf),
    /// Its listing, or the file's own check, failed.
    Failed(String),
}

/// What was listed so far as names were resolved ([`resolve`]).
#[derive(Default)]
struct Looked {
    datasets: std::collections::HashMap<PathBuf, Result<Listed, String>>,
    folders: Folders,
}

/// The dataset or layer of the package `want` names (a path inside it, part by part, without
/// regard to case): the item, its name, and the layer of it that is left (as the dataset lists
/// it). `index` is the items' folded names, found by [`Index::find`]; `looked` keeps what each
/// dataset and folder listed, so each is listed once however many names are in it.
fn resolve(
    unpacked: &Path,
    contents: &Contents,
    names: &[String],
    index: &Index,
    want: &str,
    p: &Value,
    looked: &mut Looked,
) -> Result<(PathBuf, String, Option<String>), Miss> {
    let parts: Vec<&str> = want.split('/').collect();
    let at = index.find(names, &parts).map_err(Miss::Failed)?;
    let found = at.and_then(|at| contents.items.get(at).zip(names.get(at))).map(|(item, name)| {
        let own = name.split('/').count();
        (item.clone(), name.clone(), parts.get(own..).map(|rest| rest.join("/")).filter(|rest| !rest.is_empty()))
    });
    match found {
        // What is left names a layer only of a dataset that holds several: of another (a GeoJSON),
        // whose reader would pass it over, it names nothing.
        Some((item, name, Some(layer))) => {
            let dataset = unpacked.join(&item);
            // Listed once, whether it lists or fails, however many of its layers are named.
            match looked.datasets.entry(dataset).or_insert_with_key(|dataset| layers_of(dataset, p)) {
                Err(e) => Err(Miss::Failed(e.clone())),
                Ok(own) if own.names.as_ref().is_none_or(|own| own.iter().any(|n| n.eq_ignore_ascii_case(&layer))) => {
                    Ok((item, name, Some(layer)))
                }
                Ok(_) => Err(Miss::Absent),
            }
        }
        Some(found) => Ok(found),
        // A file the package holds that isn't added with the rest (a text file), by itself. Not a
        // package: its own unpack belongs on Add Data's read thread, not here.
        None => match file_inside(unpacked, want, &mut looked.folders).map_err(Miss::Failed)? {
            Some(item) if has_package_name(want) => Err(Miss::Nested(unpacked.join(item))),
            Some(item) => {
                let name = item_name(&item);
                Ok((item, name, None))
            }
            None => Err(Miss::Absent),
        },
    }
}

/// The items of a package by folded name ([`rustgis_data::package::folded_name`]), to find what a
/// path inside it names without looking at every item for each name asked for.
struct Index {
    /// Several of one name when they differ by case or accents alone (in the package's order).
    items: std::collections::HashMap<String, Vec<usize>>,
    /// The most parts an item's name has: a name asked for is looked up by no more of its parts.
    depth: usize,
}

impl Index {
    fn new(names: &[String]) -> Self {
        let mut items = std::collections::HashMap::<_, Vec<usize>>::new();
        for (at, name) in names.iter().enumerate() {
            items.entry(rustgis_data::package::folded_name(name)).or_default().push(at);
        }
        Self { items, depth: names.iter().map(|n| n.split('/').count()).max().unwrap_or(0) }
    }

    /// The first item (in the package's order) whose name is the start of `parts`: of several that
    /// differ by case or accents alone (in a folder changed since the unpack, as [`file_inside`] says),
    /// the one spelled so; an error that names them when none is.
    fn find(&self, names: &[String], parts: &[&str]) -> Result<Option<usize>, String> {
        let mut first: Option<usize> = None;
        for n in 1..=parts.len().min(self.depth) {
            let head = parts.get(..n).unwrap_or_default().join("/");
            let Some(items) = self.items.get(&rustgis_data::package::folded_name(&head)) else { continue };
            let at =
                match items.as_slice() {
                    [one] => *one,
                    several => several.iter().copied().find(|at| names.get(*at) == Some(&head)).ok_or_else(|| {
                        spelled_as_none(&head, &several.iter().filter_map(|at| names.get(*at).cloned()).collect::<Vec<_>>())
                    })?,
                };
            first = Some(first.map_or(at, |first| first.min(at)));
        }
        Ok(first)
    }
}

/// Unpacks the package at `path` into `packages` and picks what `p` asks for: the dataset or layer
/// `"layer"` names, those `"layers"` names, or every dataset. The package is looked through once,
/// whatever the number of names. `held`: its bytes, for one that is no file on this computer, whose
/// `path` is its file name.
fn open(path: &str, held: Option<&[u8]>, packages: &Path, p: &Value) -> Result<Opened, String> {
    // Each error names the package or the file it is about; its cause's code goes in front.
    let in_words = |e: rustgis_data::DataError| e.code().map_or_else(|| e.to_string(), |code| code.message(&e));
    let shown = Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
    let Wanted { names: wanted, list: listed_by_name } = wanted(p, &shown)?;
    let unpacked = match held {
        Some(bytes) => package::unpack_bytes(path, bytes, packages, package::Limits::default()),
        None => package::unpack_within(Path::new(path), packages, package::Limits::default()),
    }
    .map_err(in_words)?;
    #[cfg(test)]
    LOOKS.with(|n| n.set(n.get() + 1));
    let contents = package::contents(&unpacked.folder).map_err(in_words)?;
    let names: Vec<String> = contents.items.iter().map(|item| item_name(item)).collect();
    // With nothing to add with the rest, a file named by `"layer"` (a text table) is still added.
    if names.is_empty() && wanted.is_empty() {
        let texts = contents.left_out.iter().find(|(kind, _)| *kind == LeftOut::Text).map_or(0, |(_, n)| *n);
        return Err(if texts > 0 {
            let what = if texts == 1 { "1 text file, which may be a table" } else { &format!("{texts} text files, which may be tables") };
            format!(
                "{shown}: the package holds no dataset RustGIS adds with the rest, but {what}, in {}: add one by itself with \"layer\" and its path in the package (p30/stations.txt)",
                unpacked.folder.display()
            )
        } else if unpacked.reused {
            // It never held any, or its datasets were removed from the folder since: unpacked again
            // once the folder is gone.
            format!(
                "{shown}: the folder it was unpacked to before, {}, holds no data RustGIS opens; if its data was removed from there, remove that folder to unpack the package again",
                unpacked.folder.display()
            )
        } else {
            format!("{shown}: the package holds no data RustGIS opens")
        });
    }
    // The datasets and layers to add: each with the item it is in and the layer of it, if one.
    let mut picks: Vec<(PathBuf, String, Option<String>)> = Vec::new();
    let mut unresolved: Vec<(String, Option<String>)> = Vec::new();
    if wanted.is_empty() {
        picks.extend(contents.items.iter().zip(&names).map(|(item, name)| (item.clone(), name.clone(), None)));
    } else {
        let index = Index::new(&names);
        let mut looked = Looked::default();
        let holds = || {
            let mut holds = names.iter().take(MAX_NAMED).cloned().collect::<Vec<_>>().join(", ");
            if names.len() > MAX_NAMED {
                holds.push_str(", …");
            }
            holds
        };
        for want in &wanted {
            rustgis_data::progress::check().map_err(|e| e.to_string())?;
            match resolve(&unpacked.folder, &contents, &names, &index, want, p, &mut looked) {
                Ok(pick) => picks.push(pick),
                Err(miss) if !listed_by_name => {
                    return Err(match miss {
                        Miss::Absent => format!("{shown}: no layer '{want}' in the package (it holds: {})", holds()),
                        Miss::Nested(inside) => format!(
                            "{shown}: {want} is a package of its own, which isn't unpacked with this one; add it by itself with Add Data: {}",
                            inside.display()
                        ),
                        Miss::Failed(e) => e,
                    });
                }
                // Said with what else fails, the first with its reason; the others by name.
                Err(miss) => {
                    // Not a name that fails when it is Cancel that stopped its look.
                    rustgis_data::progress::check().map_err(|e| e.to_string())?;
                    let why = unresolved.is_empty().then(|| match miss {
                        Miss::Absent => format!("no layer of that name in the package (it holds: {})", holds()),
                        Miss::Nested(inside) => format!(
                            "a package of its own, which isn't unpacked with this one; add it by itself with Add Data: {}",
                            inside.display()
                        ),
                        Miss::Failed(e) => e,
                    });
                    unresolved.push((want.clone(), why));
                }
            }
        }
        // A dataset named whole holds the layers of it named too, when its whole add is known to
        // bring them: a GeoPackage's, by the tables that add takes ([`layer::gpkg_whole_tables`],
        // already read once into `looked` when its layer was resolved).
        // Any other, whose whole add may bring fewer layers than it lists (a spreadsheet's first
        // sheet, a GDAL file's layers with features) or more than it can (a cap), has its layer
        // added as named: a layer named twice is added twice, never left out. One named twice is
        // added once, also by two spellings the disk finds one file by.
        let same = first_of_each(picks.iter().map(|(item, ..)| item.as_path()), |a, b| {
            is_one_file(&unpacked.folder.join(a), &unpacked.folder.join(b))
        });
        let whole: std::collections::HashSet<&Path> =
            picks.iter().zip(&same).filter(|((_, _, layer), _)| layer.is_none()).map(|(_, same)| *same).collect();
        let mut seen = std::collections::HashSet::new();
        let kept: Vec<bool> = picks
            .iter()
            .zip(&same)
            .map(|((item, _, layer), same)| {
                let covered = layer.as_deref().is_some_and(|l| {
                    whole.contains(same)
                        && looked
                            .datasets
                            .get(&unpacked.folder.join(item))
                            .and_then(|res| res.as_ref().ok())
                            .is_some_and(|info| info.whole.contains(&l.to_ascii_lowercase()))
                });
                !covered && seen.insert((*same, layer.as_ref().map(|l| l.to_lowercase())))
            })
            .collect();
        let mut kept = kept.into_iter();
        picks.retain(|_| kept.next().unwrap_or(true));
    }
    // What each dataset is given: Add Data's own parameters but for the package's path and pick,
    // and for the name when it adds several ([`add`] says it isn't used). The keys that pick are
    // taken out once, not from a copy of the request (of every name in it) made for each dataset.
    let several = picks.len() > 1;
    let mut template = p.clone();
    if let Some(template) = template.as_object_mut() {
        if several {
            template.remove("name");
        }
        template.remove("layer");
        template.remove("layers");
        // Said ignored once, of the package itself (`"undef"`, #3888), not again of each dataset.
        for k in ["undef", "variable", "index"] {
            template.remove(k);
        }
    }
    let mut members = Vec::with_capacity(picks.len());
    for (item, name, layer) in picks {
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let mut q = template.clone();
        if let Some(q) = q.as_object_mut() {
            q.insert("path".into(), json!(unpacked.folder.join(&item).display().to_string()));
            if let Some(layer) = layer {
                q.insert("layer".into(), json!(layer));
            }
        }
        members.push(Member { item: name, params: q, ready: None, geodatabase: None });
    }
    Ok(Opened { unpacked, contents, members, unresolved })
}

#[cfg(test)]
thread_local! {
    /// The memory [`within_memory`] plans for on this thread instead of the computer's: `Some(Some(n))`
    /// n bytes, `Some(None)` memory not known; `None` the computer's.
    static PLANNED: std::cell::Cell<Option<Option<u64>>> = const { std::cell::Cell::new(None) };
    /// [`UNKNOWN_MEMORY_FLOOR`] on this thread, when set.
    static FLOOR: std::cell::Cell<Option<u64>> = const { std::cell::Cell::new(None) };
    /// How many times [`open`] looked through a package on this thread.
    static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
    /// How many times [`layers_of`] listed a dataset on this thread.
    static LISTINGS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// The memory a package's datasets are sized against when the computer's isn't known (an
/// unusual system, or one that doesn't say): 1 GiB, a job's share ([`rustgis_data::memory::SHARE`])
/// of a computer of 4 GiB, the smallest RustGIS plans for. As [`rustgis_data::memory::planned`]
/// falls back to a floor, so an unknown computer still has a limit rather than none.
const UNKNOWN_MEMORY_FLOOR: u64 = 1 << 30;

/// The memory a package's datasets may take, all read ahead before the first lands: what RustGIS
/// plans for a job now ([`rustgis_data::memory::share`]), or [`UNKNOWN_MEMORY_FLOOR`] when that
/// isn't known.
fn planned() -> u64 {
    let floor = {
        #[cfg(test)]
        if let Some(floor) = FLOOR.with(std::cell::Cell::get) {
            floor
        } else {
            UNKNOWN_MEMORY_FLOOR
        }
        #[cfg(not(test))]
        UNKNOWN_MEMORY_FLOOR
    };
    #[cfg(test)]
    if let Some(planned) = PLANNED.with(std::cell::Cell::get) {
        return planned.unwrap_or(floor);
    }
    use rustgis_data::memory;
    memory::share(memory::physical(), memory::held(), memory::available()).unwrap_or(floor)
}

/// What a file not measured takes once read, in tenths of its size on disk: 4 times, a guess kept
/// for any format [`read_tenths`] doesn't list, such as another raster format or a zip (#4648). A
/// package refused that would fit can still be added a dataset at a time.
const UNMEASURED_TENTHS: u64 = 40;

/// Whether `path` lies directly inside a File Geodatabase (`.gdb`) folder.
fn in_geodatabase(path: &Path) -> bool {
    path.parent().and_then(Path::extension).is_some_and(|e| e.eq_ignore_ascii_case("gdb"))
}

/// Whether `path` is named as a GeoTIFF (`.tif` or `.tiff`, in any case).
fn is_geotiff(path: &Path) -> bool {
    path.extension().is_some_and(|e| e.eq_ignore_ascii_case("tif") || e.eq_ignore_ascii_case("tiff"))
}

/// What a file of `len` bytes at `path` is estimated to take once read: for a GeoTIFF outside a
/// geodatabase whose header reads, [`rustgis_data::raster::geotiff::peak_read_bytes`] (the decoded
/// `f32` bands plus the larger of the live chunk buffer and any rotated north-up grid) times 1.2
/// for allocator and reader overhead (measured as 1.04x on uncompressed 3-band bytes and 1.12x on
/// uncompressed float32, and applied as an assumption for compressed GeoTIFFs as well); otherwise
/// `len` times [`read_tenths`] over ten, saturating.
fn read_estimate(path: &Path, len: u64) -> u64 {
    if !in_geodatabase(path)
        && is_geotiff(path)
        && let Some(peak) = rustgis_data::provenance::open(path)
            .ok()
            .and_then(|file| rustgis_data::raster::geotiff::peak_read_bytes(std::io::BufReader::new(file)))
            .filter(|&n| n > 0)
    {
        return peak.saturating_mul(12) / 10;
    }
    len.saturating_mul(read_tenths(path)) / 10
}

/// What the file at `path` takes once read, in tenths of its size on disk, from its extension, or
/// for a File Geodatabase's files from the folder they are in. Measured with
/// `cargo xtask memory --formats` (the peak of reading a dataset alone in the command line, over an
/// idle process's, over its size): the highest of a wide table (60,000 rows of 60 fields) and a
/// narrow one (90,000 bare points; 900,000 for a geodatabase), rounded up to 0.5. For GeoTIFF,
/// [`read_estimate`] sizes readable files from their header's decoded pixel bytes and falls back to
/// this uncompressed figure (the highest of three bands of bytes and one of floats, each 8,000
/// pixels square) when a header can't be read. The geodatabases measured are the ones that command
/// writes: points without the indexes ArcGIS adds, no lines, polygons or rasters. Measured on Linux
/// with the dev build of `rustgis-cli`. No test measures them again, so a change to them is a
/// re-measurement.
fn read_tenths(path: &Path) -> u64 {
    // Whatever its files are named, a geodatabase was measured as the whole folder on point
    // classes; lines, polygons and rasters inside it share this 5x figure.
    if in_geodatabase(path) {
        return 50;
    }
    match path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase()).as_deref() {
        Some("csv") => 155,
        Some("geojson") => 35,
        Some("shp" | "dbf" | "shx") => 45,
        Some("gpkg") => 50,
        Some("fgb") => 35,
        Some("parquet" | "geoparquet") => 145,
        Some("kml") => 110,
        Some("tif" | "tiff") => 45,
        _ => UNMEASURED_TENTHS,
    }
}

/// The bytes the datasets at `paths` take on disk, each file counted once, and what they are
/// estimated to take once read ([`read_estimate`] of each file): a folder's files (a geodatabase's),
/// or a file with its companions beside it (such as a Shapefile's `.dbf`). Each folder is listed
/// at most once; Cancel is looked at between them.
fn read_sizes(paths: &[&Path]) -> Result<(u64, u64), String> {
    use std::collections::{BTreeMap, BTreeSet, HashSet};
    let mut counted: HashSet<PathBuf> = HashSet::new();
    let (mut total, mut estimated) = (0u64, 0u64);
    let mut add = |path: PathBuf, len: u64| {
        if !counted.contains(&path) {
            let each = read_estimate(&path, len);
            counted.insert(path);
            total = total.saturating_add(len);
            estimated = estimated.saturating_add(each);
        }
    };
    // Companion stems wanted in each folder: `Some(exts)` for a native format's known companions,
    // `None` for any same-stem sidecar (rasters and external-reader formats).
    let mut stems: BTreeMap<&Path, BTreeMap<std::ffi::OsString, Option<BTreeSet<&'static str>>>> = BTreeMap::new();
    let check = || rustgis_data::progress::check().map_err(|e| e.to_string());
    for path in paths {
        check()?;
        if path.is_dir() {
            for entry in std::fs::read_dir(path).into_iter().flatten().flatten() {
                check()?;
                if let Some(meta) = entry.metadata().ok().filter(std::fs::Metadata::is_file) {
                    add(entry.path(), meta.len());
                }
            }
            continue;
        }
        if let Some(meta) = std::fs::metadata(path).ok().filter(std::fs::Metadata::is_file) {
            add(path.to_path_buf(), meta.len());
        }
        let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
        let companions = match ext.as_deref().and_then(rustgis_data::formats::by_extension) {
            Some(format) if format.reads_natively() => {
                if format.companions.is_empty() {
                    continue;
                }
                Some(format.companions)
            }
            _ => None,
        };
        if let (Some(folder), Some(stem)) = (path.parent(), path.file_stem()) {
            let entry = stems.entry(folder).or_default().entry(stem.to_ascii_lowercase());
            match companions {
                Some(exts) => {
                    entry
                        .and_modify(|existing| {
                            if let Some(set) = existing {
                                set.extend(exts.iter().copied());
                            }
                        })
                        .or_insert_with(|| Some(exts.iter().copied().collect()));
                }
                None => {
                    entry.and_modify(|existing| *existing = None).or_insert(None);
                }
            }
        }
    }
    for (folder, wanted) in stems {
        for entry in std::fs::read_dir(folder).into_iter().flatten().flatten() {
            check()?;
            let path = entry.path();
            let Some(stem) = path.file_stem() else { continue };
            let Some(allowed) = wanted.get(&stem.to_ascii_lowercase()) else { continue };
            if let Some(exts) = allowed {
                let ext = path.extension().map(|e| e.to_string_lossy().to_ascii_lowercase());
                if !ext.as_deref().is_some_and(|e| exts.contains(e)) {
                    continue;
                }
            }
            if let Some(meta) = entry.metadata().ok().filter(std::fs::Metadata::is_file) {
                add(path, meta.len());
            }
        }
    }
    Ok((total, estimated))
}

/// `opened`, or a refusal when its datasets, all read before the last lands and all held after,
/// would take more than the memory planned for ([`planned`]): the sum, over their files (each
/// once), of its size on disk times [`read_tenths`] over ten. One dataset is read by itself, as
/// Add Data reads any file, unless it brings several layers ([`brings_several_layers`]).
fn within_memory(path: &str, opened: Opened) -> Result<Opened, String> {
    // A geodatabase read whole (no `"layer"`) is the whole of a package as often as not: sized too.
    let several_layers = |m: &Member| {
        ps(&m.params, "layer").is_none_or(|l| l.trim().is_empty())
            && ps(&m.params, "path").is_some_and(|path| brings_several_layers(Path::new(path), &m.params))
    };
    let alone = opened.members.len() < 2;
    if alone && !opened.members.iter().any(several_layers) {
        return Ok(opened);
    }
    let paths: Vec<&Path> = opened.members.iter().filter_map(|m| ps(&m.params, "path")).map(Path::new).collect();
    let (bytes, estimate) = read_sizes(&paths)?;
    match planned() {
        room if estimate > room => {
            let shown = Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
            Err(format!(
                "{shown}: its {} dataset(s) take {} on disk, and an estimated {} once read: more than the {} of memory RustGIS plans for reading them together; add {} one at a time by name with \"layer\" (Add Data's layer picker lists them)",
                opened.members.len(),
                crate::grids::size_text(bytes),
                crate::grids::size_text(estimate),
                crate::grids::size_text(room),
                if alone { "its layers" } else { "them" }
            ))
        }
        _ => Ok(opened),
    }
}

/// Add Data's read of a package, made on its read thread: the package unpacked (or its folder
/// found), and each dataset's own read made after it, as Add Data makes it for that file. The
/// command takes it ([`add`]); the unpack's progress and Cancel are the read's.
pub(crate) fn ahead(s: &Session, p: &Value, preview: bool) -> Option<super::reads::ReadWork> {
    let path = ps(p, "path")?.to_string();
    let packages = folder(s, &path).ok()?;
    let p = p.clone();
    Some(super::reads::ahead(NAME, key(&p), move || PackageRead { opened: open_and_read(&path, None, &packages, &p, preview) }))
}

/// [`open`], with each dataset's own read made after it, within the memory planned for.
fn open_and_read(path: &str, held: Option<&[u8]>, packages: &Path, p: &Value, preview: bool) -> Result<Opened, String> {
    let mut opened = open(path, held, packages, p).and_then(|opened| within_memory(path, opened))?;
    for member in &mut opened.members {
        // Cancel looked at between datasets too, which a reader may not.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        // A dataset's read that fails gives its failure to the command, as Add Data's own.
        member.ready = super::layer::add_data_ahead(&member.params, preview).and_then(|work| work.run_here().ok());
        // A geodatabase's feature classes and tables too, which Add Data reads as it adds
        // them when the geodatabase is added by itself: here on the read thread, Cancel
        // looked at row by row.
        if let Some(gdb) = ps(&member.params, "path").filter(|path| rustgis_data::filegdb::is_geodatabase(Path::new(path))) {
            let layer = ps(&member.params, "layer").map(str::trim).filter(|l| !l.is_empty());
            let read = rustgis_data::filegdb::read_dir(Path::new(gdb), layer);
            super::missing_codes::look_through(read.iter().flat_map(|read| &read.layers));
            member.geodatabase = Some(read);
        }
    }
    Ok(opened)
}

/// What a download's parameters give each dataset of a package, as `layer.addData` takes it: the
/// rest say how the file is fetched, or are the command's own.
const FOR_DATASETS: &[&str] = &[
    "layer",
    "layers",
    "name",
    "x",
    "y",
    "wkt",
    "crs",
    "encoding",
    "delimiter",
    "paperSpace",
    "blocks",
    "stream",
    "pdfLayers",
    "fields",
    "columns",
    "scaled",
];

/// The package downloaded as `bytes`, named `name`, unpacked in `packages` and opened as `p`
/// asks: for [`add_fetched`]. With `ahead` (the app, off its window), its datasets are read here
/// too; without, as each is added.
pub(crate) fn fetched(name: &str, bytes: &[u8], packages: &Path, p: &Value, ahead: bool) -> Result<PackageRead, String> {
    if super::layer::is_html_page(bytes) {
        return Err(format!("{name}: a web page answered, not a data file"));
    }
    let given: serde_json::Map<String, Value> = FOR_DATASETS.iter().filter_map(|&k| p.get(k).map(|v| (k.to_string(), v.clone()))).collect();
    let p = Value::Object(given);
    let opened = if ahead {
        open_and_read(name, Some(bytes), packages, &p, true)?
    } else {
        open(name, Some(bytes), packages, &p).and_then(|opened| within_memory(name, opened))?
    };
    Ok(PackageRead { opened: Ok(opened) })
}

/// Adds a package downloaded ([`fetched`]), as [`add`] adds one on this computer. With `"zoom"`
/// false the view stays, on an empty map too.
pub(crate) fn add_fetched(s: &mut Session, p: &Value, name: &str, read: PackageRead) -> CmdResult {
    let map = s.map().instance_id();
    let view = (super::b(p, "zoom") == Some(false)).then(|| s.map().camera);
    let out = add_read(s, p, name, read)?;
    if let Some(view) = view
        && s.map().instance_id() == map
    {
        s.map_mut().camera = view;
    }
    Ok(out)
}

/// Add Data of a package: unpacks it (or takes the read made ahead) and adds the datasets it
/// holds, or the one `"layer"` names, saying what it left out.
pub(crate) fn add(s: &mut Session, p: &Value) -> CmdResult {
    let path = super::layer::s_req(p, "path")?;
    let read = match super::reads::take::<PackageRead>(s, &key(p)) {
        Some(read) => read,
        // Bounded as the read made ahead is: here each dataset is read and added in turn, but the
        // whole of it is held by the project after (#4159).
        None => PackageRead {
            opened: folder(s, path).and_then(|packages| open(path, None, &packages, p)).and_then(|opened| within_memory(path, opened)),
        },
    };
    add_read(s, p, path, read)
}

/// Adds what was read of the package at `path` (or of that file name).
fn add_read(s: &mut Session, p: &Value, path: &str, read: PackageRead) -> CmdResult {
    s.say_packages_left_behind();
    let Opened { unpacked, contents, members, unresolved } = read.opened?;
    let shown = Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
    if let Some(name) = ps(p, "name").map(str::trim).filter(|name| !name.is_empty() && members.len() > 1) {
        s.notify(format!("{shown}: the name '{name}' was not used: the package's {} datasets keep their own names", members.len()), false);
    }
    let mut added = Vec::new();
    // Every layer added, with its map: a dataset can land on another than the one before it.
    let mut landed = Vec::new();
    let maps_before = s.project.maps.len();
    let mut failed: Vec<(String, String)> = unresolved.into_iter().map(|(name, why)| (name, why.unwrap_or_default())).collect();
    for Member { item, params, ready, geodatabase } in members {
        let add = |s: &mut Session| match (geodatabase, ps(&params, "path")) {
            (Some(read), Some(gdb)) => {
                // As Add Data checks the geodatabase it reads itself.
                super::layer::add_data_checks(s, &params, gdb)?;
                super::layer::add_geodatabase_with(s, &params, gdb, Some(read))
            }
            _ => super::layer::add_data_file(s, &params),
        };
        let began = s.project.active_map;
        match super::reads::placing(s, ready, add) {
            Ok(result) => {
                landed.extend(super::layer::landed_layers(s, began, &result));
                let mut entry = json!({"item": item, "result": result});
                if let Some(layer) = ps(&params, "layer").filter(|l| !l.trim().is_empty()) {
                    entry["layer"] = json!(layer);
                }
                added.push(entry);
            }
            Err(e) => failed.push((item, e)),
        }
        // A dataset that failed for Cancel isn't one left out: the whole add is cancelled, and the
        // layers added before it go with the command.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
    }
    if added.is_empty() {
        let (item, e) = failed.into_iter().next().unwrap_or_default();
        return Err(if item.is_empty() {
            format!("{shown}: nothing was added")
        } else {
            rustgis_data::error::ErrorCode::with_context(&e, format!("{shown}: {item}"))
        });
    }
    // Said once a session for each package, however many of its layers are added; a failed add
    // withdraws what it said, so it is said by one that succeeds.
    if s.packages_said.insert((unpacked.folder.clone(), unpacked.id.clone())) {
        say_contents(s, &shown, &contents);
    }
    if let Some((item, e)) = failed.first() {
        let text = if failed.len() == 1 {
            format!("{shown}: {item} wasn't added: {e}")
        } else {
            format!("{shown}: {} of its datasets weren't added; the first, {item}: {e}", failed.len())
        };
        s.notify_loss(rustgis_data::loss::LossCode::DroppedFeature, text.into());
    }
    super::layer::frame_made_maps(s, maps_before, None);
    // Layer ids are each map's (#1971): those on the map in view are `layers`, the rest named by map.
    let (layers, elsewhere) = super::layer::layers_by_view(s, &landed);
    let mut out = json!({
        "layer": layers.first(),
        "layers": layers,
        "added": added,
        "package": {
            "folder": unpacked.folder.display().to_string(),
            "name": unpacked.info.name,
            "kind": unpacked.info.kind,
            "arcgis": unpacked.info.version,
            "reused": unpacked.reused,
            "version": contents.version,
        },
    });
    if let (Some(o), false) = (out.as_object_mut(), elsewhere.is_empty()) {
        o.insert("onOtherMaps".into(), Value::Array(elsewhere));
    }
    Ok(out)
}

/// Says which version folder a package's data was taken from when it holds others, and what it
/// holds that isn't added: one notice for each loss code, with the count of each kind under it
/// (`1 toolbox and 2 styles`). Said again by a listing
/// (`info.fileLayers`), which a picker runs in a session of its own.
fn say_contents(s: &mut Session, shown: &str, contents: &Contents) {
    if let (Some(version), false) = (&contents.version, contents.other_versions.is_empty()) {
        // A loss, as a folder left out is: copies of the newest's data as a rule, and a dataset only
        // one of them holds is counted with the data outside (below).
        s.notify_loss(
            rustgis_data::loss::LossCode::DroppedPackageData,
            format!(
                "{shown}: its data was taken from its newest version folder, {version}; {} left out (saved for older ArcGIS versions, copies of the same data as a rule)",
                contents.other_versions.join(", ")
            )
            .into(),
        );
    }
    // One notice for each code, saying each kind under it with its count.
    use rustgis_data::loss::LossCode;
    let mut said: Vec<(LossCode, Vec<String>)> = Vec::new();
    // Files no reader opens don't open added by themselves either.
    let may_open =
        contents.left_out.iter().any(|(kind, _)| matches!(kind, LeftOut::Outside | LeftOut::TooDeep | LeftOut::Unreadable | LeftOut::Text));
    for (kind, n) in &contents.left_out {
        let one = *n == 1;
        let (code, what) = match kind {
            LeftOut::Document => (
                LossCode::DroppedPackageDocument,
                if one {
                    "ArcGIS project, map or layer file (.aprx, .mapx, .lyrx…)"
                } else {
                    "ArcGIS project, map or layer files (.aprx, .mapx, .lyrx…)"
                },
            ),
            LeftOut::Toolbox => (LossCode::DroppedPackageItem, if one { "toolbox" } else { "toolboxes" }),
            LeftOut::Style => (LossCode::DroppedPackageItem, if one { "style" } else { "styles" }),
            LeftOut::Outside => (
                LossCode::DroppedPackageData,
                if one {
                    "dataset outside its commondata and newest version folders"
                } else {
                    "datasets outside its commondata and newest version folders"
                },
            ),
            LeftOut::TooDeep => (
                LossCode::DroppedPackageData,
                if one { "folder nested too deep to look through" } else { "folders nested too deep to look through" },
            ),
            LeftOut::Unreadable => (
                LossCode::DroppedPackageData,
                if one { "folder or file that couldn't be read" } else { "folders or files that couldn't be read" },
            ),
            LeftOut::Unrecognised => (
                LossCode::DroppedPackageData,
                if one {
                    "file no reader of RustGIS opens (or a link, or a hidden folder)"
                } else {
                    "files no reader of RustGIS opens (or links, or hidden folders)"
                },
            ),
            LeftOut::Text => (
                LossCode::DroppedPackageData,
                if one {
                    "text file, which may be a table: add it by itself to read it as one"
                } else {
                    "text files, which may be tables: add each by itself to read it as one"
                },
            ),
        };
        let part = format!("{n} {what}");
        match said.iter_mut().find(|(c, _)| *c == code) {
            Some((_, parts)) => parts.push(part),
            None => said.push((code, vec![part])),
        }
    }
    for (code, parts) in said {
        let listed = match parts.split_last() {
            Some((last, rest)) if !rest.is_empty() => format!("{} and {last}", rest.join(", ")),
            _ => parts.concat(),
        };
        let after = match code {
            LossCode::DroppedPackageData if may_open => {
                "add what RustGIS reads of it by itself, by its path in the package with \"layer\" or from the folder the package was unpacked to"
            }
            LossCode::DroppedPackageData => "find it in the folder the package was unpacked to",
            _ => "its data is added without them",
        };
        s.notify_loss(code, format!("{shown}: {listed} left out; {after}").into());
    }
}

/// Says the unpacking folders that couldn't be removed (those kept by name, as many as a record of
/// the history holds, and how many more), which take room until someone does. Said as what is on
/// the disk, which a command rolled back doesn't take back.
pub(crate) fn say_unremoved(s: &mut Session, (named, total): &(Vec<PathBuf>, usize)) {
    // Room left in the record for the words around the folders.
    const ROOM: usize = rustgis_data::diagnostics::MAX_MESSAGE_BYTES - 256;
    let mut listed = String::new();
    let mut shown = 0;
    for folder in named {
        let folder = folder.display().to_string();
        if shown > 0 && listed.len() + folder.len() > ROOM {
            break;
        }
        listed.push_str(&folder);
        listed.push_str("; ");
        shown += 1;
    }
    match total.saturating_sub(shown) {
        _ if shown == 0 => {}
        0 if shown == 1 => {
            s.notify_written(format!("A folder left from unpacking a package couldn't be removed: {listed}remove it to free its room"));
        }
        more => {
            let more = if more > 0 { format!("and {more} more; ") } else { String::new() };
            s.notify_written(format!(
                "{total} folders left from unpacking packages couldn't be removed: {listed}{more}remove them to free their room"
            ));
        }
    }
}

/// `info.fileLayers`' read of a package: the package unpacked (or its folder found) and its
/// datasets' layers listed, each in a session of its own whose notices are said by the command.
struct ListRead {
    listed: Result<(Opened, Vec<Option<DatasetLayers>>), String>,
}

/// One dataset's listing ([`super::layer::listed_layers`]) and what it said; `None` for a raster
/// GDAL reads, listed by its name.
struct DatasetLayers {
    listing: Result<Value, String>,
    /// Each notice's text, whether it is an error, its loss code, and whether it is a warning.
    said: Vec<(String, bool, Option<rustgis_data::loss::LossCode>, bool)>,
}

/// The key a package's listing is placed under: the whole call.
fn list_key(p: &Value) -> String {
    format!("package-layers:{p}")
}

/// `info.fileLayers`' read of a package, made on its read thread (#4650): unpacked, and each of
/// its datasets listed, as [`list`] would here, its progress and Cancel the read's. The command
/// takes it ([`list`]).
pub(crate) fn list_ahead(s: &Session, p: &Value) -> Option<super::reads::ReadWork> {
    let path = ps(p, "path")?.to_string();
    let packages = folder(s, &path).ok()?;
    let p = p.clone();
    Some(super::reads::ahead("List Layers in File", list_key(&p), move || ListRead { listed: unpack_and_list(&path, &packages, &p) }))
}

/// The package at `path` unpacked and its datasets listed ([`ListRead`]).
fn unpack_and_list(path: &str, packages: &Path, p: &Value) -> Result<(Opened, Vec<Option<DatasetLayers>>), String> {
    let opened = open(path, None, packages, &json!({"path": path}))?;
    let mut listed = Vec::with_capacity(opened.contents.items.len());
    // One session for the listings, its notices taken after each.
    let mut own = Session::new(crate::Project::default());
    rustgis_data::progress::begin(opened.contents.items.len());
    for item in &opened.contents.items {
        // Cancel looked at between datasets too, which a reader may not.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        // Listed by its name: its subdatasets aren't `info.fileLayers`'s to list.
        if is_gdal_raster(item) {
            listed.push(None);
            rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
            continue;
        }
        // A dataset's own count is part of this one dataset, and must not reset the package's
        // monotonic dataset count. Cancel still reaches the listing through the cancel-only probe.
        let listing = rustgis_data::progress::without_counting(|| {
            super::layer::listed_layers(&mut own, &listing_params(&opened.unpacked.folder.join(item), p))
        });
        // A listing Cancel stopped is the read's outcome, not this dataset's failure.
        rustgis_data::progress::check().map_err(|e| e.to_string())?;
        let warning = |n: &crate::Notice| n.severity == rustgis_data::diagnostics::Severity::Warning;
        let said = own.take_said(item_name(item).into()).into_iter().map(|n| (n.text.clone(), n.error, n.loss(), warning(&n))).collect();
        listed.push(Some(DatasetLayers { listing, said }));
        rustgis_data::progress::step(1).map_err(|e| e.to_string())?;
    }
    Ok((opened, listed))
}

/// `info.fileLayers` of a package: unpacks it (or finds its folder) and lists its datasets, a
/// file holding several layers, and a geodatabase holding one, by each of them
/// (`p30/chile.gdb/roads`). Run on the desktop by `app.run` (Command Search, List Tables), the
/// Assistant or an attached agent, the unpack and the listings are made ahead, on a read thread
/// ([`list_ahead`]). The layer picker, Repair Data Source, Python, MCP over stdio and the command
/// line list on their own thread, which isn't the window's. A script's step and a plugin's call
/// list inside the command running them, on its thread (a desktop plugin's is the window's): a
/// read is made ahead only for a command run alone, before it starts.
pub(crate) fn list(s: &mut Session, p: &Value) -> CmdResult {
    let path = super::layer::s_req(p, "path")?;
    let read = match super::reads::take::<ListRead>(s, &list_key(p)) {
        Some(read) => read.listed,
        None => {
            let packages = folder(s, path)?;
            unpack_and_list(path, &packages, p)
        }
    };
    s.say_packages_left_behind();
    let (Opened { contents, unpacked, .. }, listings) = read?;
    let shown = Path::new(path).file_name().map_or_else(|| path.to_string(), |n| n.to_string_lossy().into_owned());
    // Said once a session for each package, as Add Data says them.
    if s.packages_said.insert((unpacked.folder.clone(), unpacked.id.clone())) {
        say_contents(s, &shown, &contents);
    }
    let mut layers = Vec::new();
    let mut rasters = Vec::new();
    let mut unlisted: Vec<String> = Vec::new();
    for (item, listed) in contents.items.iter().zip(listings) {
        let name = item_name(item);
        let Some(DatasetLayers { listing, said }) = listed else {
            layers.push(name);
            continue;
        };
        // What each listing said, said here: a loss with its code, a warning as a warning.
        for (text, error, loss, warning) in said {
            match loss {
                Some(code) => s.say(rustgis_data::loss::Note::loss(code, text)),
                None if warning && !error => s.warn(text),
                None => s.notify(text, error),
            }
        }
        // Listed by its name still, for Add Data to say what is wrong with it; said after, once.
        if let Err(e) = &listing {
            unlisted.push(format!("{name} ({e})"));
        }
        let own: Vec<String> = listing
            .as_ref()
            .ok()
            .and_then(|v| v.get("layers").and_then(Value::as_array))
            .map(|names| names.iter().filter_map(Value::as_str).map(str::to_string).collect())
            .unwrap_or_default();
        // A geodatabase of one entry (a feature class, a table or a raster) is listed by that entry
        // as well (#4687): picked, it is added as that layer, which isn't sized as the whole
        // geodatabase is.
        if own.len() > 1 || (own.len() == 1 && rustgis_data::filegdb::is_geodatabase(&unpacked.folder.join(item))) {
            layers.extend(own.iter().map(|layer| format!("{name}/{layer}")));
            let own_rasters = listing.as_ref().ok().and_then(|v| v.get("rasters").and_then(Value::as_array)).into_iter().flatten();
            rasters.extend(own_rasters.filter_map(Value::as_str).map(|r| format!("{name}/{r}")));
        } else {
            layers.push(name);
        }
    }
    let mut out = json!({"count": layers.len(), "layers": layers, "folder": unpacked.folder.display().to_string()});
    // One notice for the datasets whose layers couldn't be listed, with how many and the first few;
    // in the answer too, for a picker, which lists in a session whose notices nobody reads.
    if let Some(first) = unlisted.first() {
        let text = if unlisted.len() == 1 {
            format!("{shown}: the layers of 1 dataset couldn't be listed, so it is listed by its name: {first}")
        } else {
            // Each redacted by itself, then whole ones while they fit: together, errors that repeat a
            // long path are more than the redactor reads, which then leaves the count out too. The
            // rest of what it gives is for the words around them.
            const ROOM: usize = rustgis_data::diagnostics::MAX_DETAILS_BYTES - 512;
            let mut named = String::new();
            let mut told = 0;
            for dataset in unlisted.iter().take(MAX_NAMED) {
                let dataset = Session::redacted(dataset);
                if told > 0 && named.len() + dataset.as_str().len() > ROOM {
                    break;
                }
                if told > 0 {
                    named.push_str("; ");
                }
                named.push_str(dataset.as_str());
                told += 1;
            }
            let more = if unlisted.len() > told { "; …" } else { "" };
            format!("{shown}: the layers of {} datasets couldn't be listed, so each is listed by its name: {named}{more}", unlisted.len())
        };
        let text = Session::redacted(&text);
        out["unlistedSaid"] = json!(text.as_str());
        s.notify_redacted(text, false);
    }
    if !rasters.is_empty() {
        out["rasters"] = json!(rasters);
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A package of a GeoJSON and a geodatabase (damaged: a catalog of junk), written to `dir`.
    fn package(dir: &Path) -> PathBuf {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        let towns = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        for (name, text) in [
            ("esriinfo/item.pkinfo", "<pkinfo><name>T</name><version>3.1</version><type>Map Package</type></pkinfo>"),
            ("p30/towns.geojson", towns),
            ("p30/data.gdb/a00000001.gdbtable", "not a table"),
            ("p30/data.gdb/a00000001.gdbtablx", "not an index"),
        ] {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(text.as_bytes().to_vec()))).unwrap();
        }
        let path = dir.join("T.mpkx");
        std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
        path
    }

    /// A package's geodatabase is read on the read thread with its other datasets, not in the
    /// command (which adds what was read, and says what failed).
    #[test]
    fn a_package_s_geodatabase_is_read_ahead() {
        struct Dir(PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-package-gdb-{}", std::process::id())));
        std::fs::create_dir_all(&dir.0).unwrap();
        let path = package(&dir.0);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.0.join("Packages")));
        let p = json!({"path": path.display().to_string()});
        let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
        let read = ready.value.downcast_ref::<PackageRead>().unwrap();
        let members = &read.opened.as_ref().unwrap().members;
        let gdb = members.iter().find(|m| m.item == "p30/data.gdb").unwrap();
        assert!(gdb.geodatabase.as_ref().is_some_and(Result::is_err), "read ahead, and failed there");
        assert!(members.iter().find(|m| m.item == "p30/towns.geojson").unwrap().geodatabase.is_none());
        let mark = s.notice_mark();
        let result = super::super::reads::placing(&mut s, Some(ready), |s| add(s, &p)).unwrap();
        assert_eq!(result["layers"].as_array().map(Vec::len), Some(1), "the GeoJSON added");
        assert!(
            s.notices_since(mark).iter().any(|n| n.text.contains("p30/data.gdb wasn't added") && n.loss().is_some()),
            "{:?}",
            s.notices_since(mark)
        );
    }

    /// A package whose folder was chosen for it unpacks there; once the choice is taken away, it
    /// unpacks to the packages folder again (#5086).
    #[test]
    fn a_package_unpacks_into_the_folder_chosen_for_it() {
        let dir = scratch("package-chosen");
        let path = package(&dir).display().to_string();
        let (packages, chosen) = (dir.join("Packages"), dir.join("Chosen"));
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(packages.clone()));
        s.set_package_folder_for(&path, Some(chosen.clone()));
        let p = json!({"path": path});
        s.run("info.fileLayers", &p).unwrap();
        s.run("layer.addData", &p).unwrap();
        assert!(chosen.join("T/p30/towns.geojson").is_file());
        assert!(!packages.exists(), "nothing went to the packages folder");
        s.set_package_folder_for(&path, None);
        s.run("layer.addData", &p).unwrap();
        assert!(packages.join("T/p30/towns.geojson").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A package of `files` (name, bytes), written to `dir`.
    fn package_of(dir: &Path, files: &[(&str, &[u8])]) -> PathBuf {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        for (name, bytes) in files {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(bytes.to_vec()))).unwrap();
        }
        let path = dir.join("P.mpkx");
        std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
        path
    }

    const INFO: &[u8] = b"<pkinfo><name>P</name><version>3.1</version><type>Map Package</type></pkinfo>";
    /// A CityJSON model that lists two layers, `m Road` and `m Building`.
    const MODEL: &[u8] = br#"{"type":"CityJSON","version":"2.0","transform":{"scale":[1,1,1],"translate":[0,0,0]},"vertices":[[0,0,0],[10,0,0],[10,10,0],[0,10,0]],"CityObjects":{"r":{"type":"Road","geometry":[{"type":"MultiPoint","lod":"0","boundaries":[0,1]}]},"b":{"type":"Building","geometry":[{"type":"MultiSurface","lod":"0","boundaries":[[[0,1,2,3]]]}]}}}"#;

    /// Listing this model starts an inner progress count of three CityObjects.
    const THREE_OBJECT_MODEL: &[u8] = br#"{"type":"CityJSON","version":"2.0","transform":{"scale":[1,1,1],"translate":[0,0,0]},"vertices":[[0,0,0]],"CityObjects":{"a":{"type":"Road","geometry":[{"type":"MultiPoint","lod":"0","boundaries":[0]}]},"b":{"type":"Road","geometry":[{"type":"MultiPoint","lod":"0","boundaries":[0]}]},"c":{"type":"Road","geometry":[{"type":"MultiPoint","lod":"0","boundaries":[0]}]}}}"#;

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("rustgis-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Of two datasets whose names differ by case alone, the one spelled as asked is found, whole or
    /// as the start of a layer's name; a name spelled as neither is refused, naming both. (No
    /// package with two such files is unpacked, so the index is asked itself.)
    #[test]
    fn datasets_that_differ_by_case_are_told_apart() {
        let names = ["p30/B.gpkg", "p30/b.gpkg", "p30/one.gpkg"].map(String::from);
        let index = Index::new(&names);
        let find = |want: &str| index.find(&names, &want.split('/').collect::<Vec<_>>());
        assert_eq!(find("p30/B.gpkg"), Ok(Some(0)));
        assert_eq!(find("p30/b.gpkg"), Ok(Some(1)));
        assert_eq!(find("p30/b.gpkg/roads"), Ok(Some(1)));
        assert_eq!(find("P30/ONE.gpkg"), Ok(Some(2)), "one alone is found in any case");
        assert_eq!(find("p30/none.gpkg"), Ok(None));
        for want in ["P30/b.gpkg", "P30/b.gpkg/roads"] {
            let error = find(want).unwrap_err();
            assert!(error.contains("'P30/b.gpkg' may be any of 2") && error.contains("(p30/B.gpkg, p30/b.gpkg)"), "{error}");
        }
    }

    /// Cancel while the last of `"layers"` is looked for stops the request, whichever look it lands
    /// on: it isn't said as a name that failed.
    #[test]
    fn cancel_at_the_last_name_stops_the_request() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// Cancelled from its look number `.1` on.
        struct CancelFrom(AtomicUsize, usize);
        impl rustgis_data::progress::Probe for CancelFrom {
            fn cancelled(&self) -> bool {
                self.0.fetch_add(1, Ordering::Relaxed) >= self.1
            }
            fn begin(&self, _: u64) {}
            fn advance(&self, _: u64) {}
        }

        let dir = scratch("package-cancel-last");
        let path =
            package_of(&dir, &[("esriinfo/item.pkinfo", INFO), ("p30/a.txt", b"x"), ("p30/b.txt", b"x"), ("p30/m.city.json", MODEL)]);
        let p = json!({"path": path.display().to_string(), "layers": ["p30/missing.txt"]});
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        // Unpacked once, so that what follows looks only at its folders.
        let missing = add(&mut s, &p).unwrap_err();
        assert!(missing.contains("missing.txt"), "{missing}");
        let cancelled = rustgis_data::DataError::Cancelled.to_string();
        let mut stopped = 0;
        for at in 0.. {
            let probe = Arc::new(CancelFrom(AtomicUsize::new(0), at));
            let error = {
                let _probe = rustgis_data::progress::install(Some(probe.clone()));
                add(&mut s, &p).unwrap_err()
            };
            if probe.0.load(Ordering::Relaxed) <= at {
                assert_eq!(error, missing, "never cancelled");
                break;
            }
            assert_eq!(error, cancelled, "cancelled at look {at}");
            stopped += 1;
        }
        assert!(stopped > 1, "it looks at Cancel as it goes");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A reused package's listing counts datasets, without an inner format resetting that count.
    #[test]
    fn a_package_listing_counts_each_dataset() {
        use std::sync::Arc;
        use std::sync::atomic::{AtomicU64, Ordering};

        #[derive(Default)]
        struct Counted {
            done: AtomicU64,
            total: AtomicU64,
        }
        impl rustgis_data::progress::Probe for Counted {
            fn cancelled(&self) -> bool {
                false
            }
            fn begin(&self, total: u64) {
                self.total.store(total, Ordering::Relaxed);
                self.done.store(0, Ordering::Relaxed);
            }
            fn advance(&self, n: u64) {
                self.done.fetch_add(n, Ordering::Relaxed);
            }
        }

        let dir = scratch("package-listing-progress");
        let path = package_of(
            &dir,
            &[("esriinfo/item.pkinfo", INFO), ("p30/a.city.json", THREE_OBJECT_MODEL), ("p30/b.city.json", THREE_OBJECT_MODEL)],
        );
        let packages = dir.join("Packages");
        let p = json!({"path": path.display().to_string()});
        unpack_and_list(&path.display().to_string(), &packages, &p).unwrap();

        let probe = Arc::new(Counted::default());
        let installed = rustgis_data::progress::install(Some(probe.clone()));
        let (_, listed) = unpack_and_list(&path.display().to_string(), &packages, &p).unwrap();
        drop(installed);

        assert_eq!(listed.len(), 2);
        assert_eq!(probe.total.load(Ordering::Relaxed), 2, "the package has two datasets");
        assert_eq!(probe.done.load(Ordering::Relaxed), 2, "both datasets were listed");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A dataset holding several layers is listed once for all the layers of it named; one named
    /// whole with a layer of it, whose whole add isn't known to bring that layer (a model), adds
    /// the layer as named too, rather than risk leaving it out (#4652).
    #[test]
    fn a_selection_lists_each_dataset_once() {
        let dir = scratch("package-layers-listed");
        let path = package_of(&dir, &[("esriinfo/item.pkinfo", INFO), ("p30/m.city.json", MODEL)]);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let named = |layers: Value| json!({"path": path.display().to_string(), "layers": layers});
        LISTINGS.with(|n| n.set(0));
        let result =
            add(&mut s, &named(json!(["p30/m.city.json/m Road", "p30/m.city.json/m Building", "p30/m.city.json/M ROAD"]))).unwrap();
        assert_eq!(LISTINGS.with(std::cell::Cell::get), 1, "the model listed once for its layers");
        assert_eq!(result["added"].as_array().map(Vec::len), Some(2), "{result}");
        // The model whole and a layer of it: not known to bring it, so the layer is added as named.
        let mut again = Session::new(crate::Project::default());
        again.set_packages_folder(Some(dir.join("Packages")));
        let result = add(&mut again, &named(json!(["p30/m.city.json", "p30/m.city.json/m Road"]))).unwrap();
        assert_eq!(result["added"].as_array().map(Vec::len), Some(2), "{result}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A GeoPackage of `features` feature tables, `f_01`, `f_02`, …, and `rasters` raster tables
    /// (tile sets with no tiles), `a_01`, `a_02`, …, as bytes.
    fn many_tables(dir: &Path, features: usize, rasters: usize) -> Vec<u8> {
        let path = dir.join("many.gpkg");
        let c = rusqlite::Connection::open(&path).unwrap();
        c.execute_batch(
            "CREATE TABLE gpkg_spatial_ref_sys (srs_name TEXT, srs_id INTEGER PRIMARY KEY, organization TEXT, organization_coordsys_id INTEGER, definition TEXT, description TEXT);
             INSERT INTO gpkg_spatial_ref_sys VALUES ('WGS 84', 4326, 'EPSG', 4326, '', '');
             CREATE TABLE gpkg_contents (table_name TEXT PRIMARY KEY, data_type TEXT, identifier TEXT, description TEXT, last_change TEXT, min_x DOUBLE, min_y DOUBLE, max_x DOUBLE, max_y DOUBLE, srs_id INTEGER);
             CREATE TABLE gpkg_geometry_columns (table_name TEXT, column_name TEXT, geometry_type_name TEXT, srs_id INTEGER, z TINYINT, m TINYINT);",
        )
        .unwrap();
        let mut blob = b"GP\x00\x01".to_vec();
        blob.extend_from_slice(&4326i32.to_le_bytes());
        blob.extend(rustgis_data::wkb::encode(&rustgis_data::Geometry::Point(rustgis_data::Coord::new(2.35, 48.85))));
        for i in 1..=rasters {
            c.execute(&format!("INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('a_{i:02}', 'tiles', 4326)"), [])
                .unwrap();
        }
        for i in 1..=features {
            let t = format!("f_{i:02}");
            c.execute_batch(&format!(
                "INSERT INTO gpkg_contents (table_name, data_type, srs_id) VALUES ('{t}', 'features', 4326);
                 INSERT INTO gpkg_geometry_columns VALUES ('{t}', 'geom', 'POINT', 4326, 0, 0);
                 CREATE TABLE {t} (fid INTEGER PRIMARY KEY AUTOINCREMENT, geom BLOB);"
            ))
            .unwrap();
            c.execute(&format!("INSERT INTO {t} (geom) VALUES (?1)"), [&blob]).unwrap();
        }
        drop(c);
        std::fs::read(&path).unwrap()
    }

    /// A dataset named whole and a layer of it: a layer the whole add brings (one of the first 32
    /// tables of a GeoPackage) is added once; one past what it brings (the 34th) is still added.
    #[test]
    fn a_layer_the_whole_dataset_leaves_out_is_still_added() {
        let dir = scratch("package-layers-past-the-cap");
        let gpkg = many_tables(&dir, 34, 0);
        let path = package_of(&dir, &[("esriinfo/item.pkinfo", INFO), ("p30/many.gpkg", &gpkg)]);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let p = json!({"path": path.display().to_string(), "layers": ["p30/many.gpkg", "p30/many.gpkg/f_01", "p30/many.gpkg/f_34"]});
        add(&mut s, &p).unwrap();
        let names: Vec<String> = s.map().layers.iter().map(|l| l.name.clone()).collect();
        assert_eq!(names.len(), 33, "the first 32 once, and the 34th: {names:?}");
        assert_eq!(names.iter().filter(|n| *n == "f_01").count(), 1, "{names:?}");
        assert!(names.contains(&"f_34".to_string()), "{names:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// What the whole add of a GeoPackage brings is its feature tables first (to 32), then raster
    /// tables as far as room is left, in the order the add takes them, not the order a listing
    /// sorts them in: of 20 feature and 20 raster tables it brings all the features and the first
    /// 12 rasters. A feature table among them isn't added again; a raster past them is added.
    #[test]
    fn a_layer_is_covered_by_the_whole_add_as_that_add_takes_its_tables() {
        let dir = scratch("package-layers-mixed");
        let gpkg = many_tables(&dir, 20, 20);
        let path = package_of(&dir, &[("esriinfo/item.pkinfo", INFO), ("p30/many.gpkg", &gpkg)]);
        let p = json!({"path": path.display().to_string(), "layers": ["p30/many.gpkg", "p30/many.gpkg/f_20", "p30/many.gpkg/a_15", "p30/many.gpkg/a_01"]});
        LISTINGS.with(|n| n.set(0));
        let opened = open(&path.display().to_string(), None, &dir.join("Packages"), &p).unwrap();
        assert_eq!(LISTINGS.with(std::cell::Cell::get), 1, "the GeoPackage catalog is read once");
        let layers: Vec<Option<&str>> = opened.members.iter().map(|m| ps(&m.params, "layer")).collect();
        assert_eq!(layers, [None, Some("a_15")], "f_20 and a_01 are brought by the whole add; a_15 is not");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Opening a request of many names doesn't copy the whole list for each: tens of thousands of
    /// names (a PDF's pages aren't checked against a listing) are planned in moments.
    #[test]
    fn many_names_are_planned_without_copying_the_list_for_each() {
        let dir = scratch("package-layers-planned");
        let path = package_of(&dir, &[("esriinfo/item.pkinfo", INFO), ("p30/doc.pdf", b"%PDF-1.4")]);
        let layers: Vec<String> = (0..30_000).map(|i| format!("p30/doc.pdf/{i}")).collect();
        let p = json!({"path": path.display().to_string(), "layers": layers});
        let started = std::time::Instant::now();
        let opened = open(&path.display().to_string(), None, &dir.join("Packages"), &p).unwrap();
        assert_eq!(opened.members.len(), 30_000);
        assert!(started.elapsed() < std::time::Duration::from_secs(10), "{:?}", started.elapsed());
        assert!(opened.members.iter().all(|m| m.params.get("layers").is_none()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A dataset that can't be listed fails the same once, however many of its layers are named
    /// (a hostile list of names can't make it list again and again); the others are added.
    #[test]
    fn a_dataset_whose_listing_fails_is_listed_once() {
        let dir = scratch("package-layers-unlistable");
        let towns = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let path = package_of(&dir, &[("esriinfo/item.pkinfo", INFO), ("p30/bad.gpkg", b"not a GeoPackage"), ("p30/towns.geojson", towns)]);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let mut layers: Vec<String> = (0..2000).map(|i| format!("p30/bad.gpkg/n{i}")).collect();
        layers.push("p30/towns.geojson".into());
        let p = json!({"path": path.display().to_string(), "layers": layers});
        LISTINGS.with(|n| n.set(0));
        let mark = s.notice_mark();
        let result = add(&mut s, &p).unwrap();
        assert_eq!(LISTINGS.with(std::cell::Cell::get), 1, "listed once, and failed once");
        assert_eq!(result["layers"].as_array().map(Vec::len), Some(1), "the GeoJSON added");
        let notices = s.notices_since(mark);
        let said = notices
            .iter()
            .find(|n| n.text.contains("2000 of its datasets weren't added; the first, p30/bad.gpkg/n0: "))
            .unwrap_or_else(|| panic!("{notices:?}"));
        assert!(said.loss().is_some() && !said.text.ends_with("n0: "), "{}", said.text);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A package's listing says again what its datasets' own listings said, as the session listing
    /// them heard it: clean datasets give no loss notice, and a dataset that couldn't be listed is
    /// said once, listed by its name (#4650).
    #[test]
    fn a_package_listing_says_its_datasets_notices_once() {
        let dir = scratch("package-layers-notices");
        let gpkg = many_tables(&dir, 3, 2);
        let towns = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let path = package_of(
            &dir,
            &[
                ("esriinfo/item.pkinfo", INFO),
                ("p30/many.gpkg", &gpkg),
                ("p30/bad.gpkg", b"not a GeoPackage"),
                ("p30/towns.geojson", towns),
            ],
        );
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let mark = s.notice_mark();
        let listed = list(&mut s, &json!({"path": path.display().to_string()})).unwrap();
        assert_eq!(listed["count"], 7, "{listed}");
        let notices = s.notices_since(mark);
        assert!(notices.iter().all(|n| n.loss().is_none() && !n.error), "{notices:?}");
        let unlisted: Vec<_> = notices.iter().filter(|n| n.text.contains("couldn't be listed")).collect();
        assert_eq!(unlisted.len(), 1, "{notices:?}");
        assert!(
            unlisted[0].text.starts_with("P.mpkx: the layers of 1 dataset couldn't be listed, so it is listed by its name: p30/bad.gpkg ("),
            "{}",
            unlisted[0].text
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A selection of datasets looks through the package once, however many it names; a later
    /// request looks again, so what changed in the folder is seen (#4652).
    #[test]
    fn a_selection_looks_through_the_package_once() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-looks-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = package(&dir);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let p = json!({"path": path.display().to_string(), "layers": ["p30/towns.geojson", "p30/data.gdb", "p30/towns.geojson/x"]});
        LOOKS.with(|n| n.set(0));
        let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
        let mark = s.notice_mark();
        let result = super::super::reads::placing(&mut s, Some(ready), |s| add(s, &p)).unwrap();
        assert_eq!(LOOKS.with(std::cell::Cell::get), 1, "the read ahead and the command, once");
        assert_eq!(result["layers"].as_array().map(Vec::len), Some(1), "the GeoJSON added");
        // The geodatabase fails as the junk it is, and the layer the GeoJSON doesn't have isn't there: both said.
        assert!(
            s.notices_since(mark).iter().any(|n| n.text.contains("2 of its datasets weren't added") && n.loss().is_some()),
            "{:?}",
            s.notices_since(mark)
        );
        add(&mut s, &p).unwrap();
        assert_eq!(LOOKS.with(std::cell::Cell::get), 2, "another request looks again");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A selection over the allowance is refused before anything is read, with the way out; one
    /// dataset of the same package is still added.
    #[test]
    fn a_selection_over_the_allowance_is_refused_before_anything_is_read() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-selection-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = package(&dir);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let both = json!({"path": path.display().to_string(), "layers": ["p30/towns.geojson", "p30/data.gdb"]});
        PLANNED.with(|planned| planned.set(Some(Some(16))));
        let ready = ahead(&s, &both, true).unwrap().run_here().unwrap();
        let error = ready.value.downcast_ref::<PackageRead>().unwrap().opened.as_ref().err().cloned().unwrap_or_default();
        assert!(error.contains("its 2 dataset(s) take") && error.contains("add them one at a time by name with \"layer\""), "{error}");
        // Added without a read made ahead: refused the same, nothing added.
        let error = add(&mut s, &both).unwrap_err();
        assert!(error.contains("add them one at a time by name"), "{error}");
        assert!(s.map().layers.is_empty());
        // One named by itself, in either way, isn't sized with the rest.
        for one in [json!({"layer": "p30/towns.geojson"}), json!({"layers": ["p30/towns.geojson"]})] {
            let mut p = one;
            p["path"] = json!(path.display().to_string());
            let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
            assert!(ready.value.downcast_ref::<PackageRead>().unwrap().opened.is_ok(), "{p}");
        }
        PLANNED.with(|planned| planned.set(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_package_s_geodatabase_read_ahead_is_checked_as_add_data_checks_one() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-fields-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = package(&dir);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let p = json!({"path": path.display().to_string(), "layer": "p30/data.gdb", "fields": ["x"]});
        let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
        let error = super::super::reads::placing(&mut s, Some(ready), |s| add(s, &p)).unwrap_err();
        assert!(error.contains(super::super::layer::ONLY_PARQUET_TABLES), "{error}");
        assert!(s.map().layers.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_package_too_large_to_read_together_is_refused_with_a_way_out() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-memory-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = package(&dir);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let p = json!({"path": path.display().to_string()});
        PLANNED.with(|planned| planned.set(Some(Some(16))));
        let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
        let read = ready.value.downcast_ref::<PackageRead>().unwrap();
        let error = read.opened.as_ref().err().unwrap();
        assert!(error.contains("its 2 dataset(s) take") && error.contains("add them one at a time by name with \"layer\""), "{error}");
        // One of them, by name, is read.
        let one = json!({"path": path.display().to_string(), "layer": "p30/towns.geojson"});
        let ready = ahead(&s, &one, true).unwrap().run_here().unwrap();
        assert!(ready.value.downcast_ref::<PackageRead>().unwrap().opened.is_ok());
        // Added without a read made ahead (the command line, Python, a script): refused the same.
        let error = add(&mut s, &p).unwrap_err();
        assert!(error.contains("add them one at a time by name"), "{error}");
        assert!(s.map().layers.is_empty());
        PLANNED.with(|planned| planned.set(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Memory not known: a package is sized against a floor, not let through whole.
    #[test]
    fn a_package_is_sized_against_a_floor_when_memory_isn_t_known() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-floor-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = package(&dir);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let p = json!({"path": path.display().to_string()});
        PLANNED.with(|planned| planned.set(Some(None)));
        // Over the floor (made small here): refused, with the way out.
        FLOOR.with(|floor| floor.set(Some(16)));
        let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
        let error = ready.value.downcast_ref::<PackageRead>().unwrap().opened.as_ref().err().cloned().unwrap_or_default();
        assert!(error.contains("add them one at a time by name with \"layer\""), "{error}");
        // Under it (the real floor): opened.
        FLOOR.with(|floor| floor.set(None));
        let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
        assert!(ready.value.downcast_ref::<PackageRead>().unwrap().opened.is_ok());
        PLANNED.with(|planned| planned.set(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// One geodatabase read whole is sized as a whole package is; one of its layers isn't.
    #[test]
    fn a_package_of_one_geodatabase_read_whole_is_sized() {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let dir = std::env::temp_dir().join(format!("rustgis-package-one-gdb-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        for (name, text) in [
            ("esriinfo/item.pkinfo", "<pkinfo><name>G</name><version>3.1</version><type>Map Package</type></pkinfo>"),
            ("p30/data.gdb/a00000001.gdbtable", "not a table"),
            ("p30/data.gdb/a00000001.gdbtablx", "not an index"),
        ] {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(text.as_bytes().to_vec()))).unwrap();
        }
        let path = dir.join("G.mpkx");
        std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        PLANNED.with(|planned| planned.set(Some(Some(16))));
        let error = add(&mut s, &json!({"path": path.display().to_string()})).unwrap_err();
        assert!(error.contains("its 1 dataset(s) take") && error.contains("\"layer\""), "{error}");
        // A layer of it, named, isn't refused for its size (it fails as the junk it is).
        let one = add(&mut s, &json!({"path": path.display().to_string(), "layer": "p30/data.gdb/roads"})).unwrap_err();
        assert!(!one.contains("dataset(s) take"), "{one}");
        PLANNED.with(|planned| planned.set(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A geodatabase of one feature class is listed by that class, and added by it, that layer alone,
    /// isn't sized as the whole geodatabase is (#4687); added with no `"layer"`, it still is.
    #[test]
    fn a_package_of_a_one_class_geodatabase_lists_the_class() {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let dir = std::env::temp_dir().join(format!("rustgis-package-one-class-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let zipped = include_bytes!("../../testdata/reading-losses/xy.gdb.zip");
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        let info = "<pkinfo><name>G</name><version>3.1</version><type>Map Package</type></pkinfo>";
        w.push_archive_entry(ArchiveEntry::new_file("esriinfo/item.pkinfo"), Some(std::io::Cursor::new(info.as_bytes().to_vec()))).unwrap();
        for (name, bytes) in rustgis_data::zip::read(zipped).unwrap() {
            w.push_archive_entry(ArchiveEntry::new_file(&format!("p30/xy.gdb/{name}")), Some(std::io::Cursor::new(bytes))).unwrap();
        }
        let path = dir.join("G.mpkx");
        std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let listed = list(&mut s, &json!({"path": path.display().to_string()})).unwrap();
        let layers: Vec<&str> = listed["layers"].as_array().unwrap().iter().filter_map(Value::as_str).collect();
        assert_eq!(layers.len(), 1, "{listed}");
        assert!(layers[0].starts_with("p30/xy.gdb/") && layers[0].len() > "p30/xy.gdb/".len(), "{listed}");
        PLANNED.with(|planned| planned.set(Some(Some(16))));
        let whole = add(&mut s, &json!({"path": path.display().to_string()})).unwrap_err();
        assert!(whole.contains("its 1 dataset(s) take") && whole.contains("\"layer\""), "{whole}");
        let one = add(&mut s, &json!({"path": path.display().to_string(), "layer": layers[0]}));
        PLANNED.with(|planned| planned.set(None));
        let one = one.unwrap();
        let class = rustgis_data::filegdb::list(&s.packages_folder().unwrap().join("G/p30/xy.gdb")).unwrap();
        let class = &class.entries.iter().map(|e| e.name.as_str()).collect::<Vec<_>>();
        assert_eq!(class.len(), 1, "{class:?}");
        assert_eq!(layers[0], format!("p30/xy.gdb/{}", class[0]));
        assert_eq!(s.map().layers.len(), 1, "{one}");
        assert!(s.map().layers[0].name.contains(class[0]), "{} {class:?}", s.map().layers[0].name);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A GeoPackage alone in a package brings all its tables with no `"layer"`: sized as a
    /// geodatabase is. One of a single table, or one of its tables named, isn't.
    #[test]
    fn a_package_of_one_geopackage_of_several_layers_is_sized() {
        use rustgis_data::io::{GpkgMode, GpkgTable};
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let dir = std::env::temp_dir().join(format!("rustgis-package-one-gpkg-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let towns = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let mut dataset = rustgis_data::io::read_bytes("towns.geojson", towns).unwrap().0;
        let file = dir.join("data.gpkg");
        let mut paths = Vec::new();
        for (tables, name) in [(1, "towns"), (2, "roads")] {
            dataset.name = name.into();
            let mode = if tables == 1 { GpkgMode::default() } else { GpkgMode::AddTable };
            rustgis_data::io::write_path_to(&dataset, &file, rustgis_data::raster::Crs::LonLat, &GpkgTable { mode, name: None }).unwrap();
            let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
            w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
            let info = format!("<pkinfo><name>G{tables}</name><version>3.1</version><type>Map Package</type></pkinfo>");
            for (name, bytes) in [("esriinfo/item.pkinfo", info.into_bytes()), ("p30/data.gpkg", std::fs::read(&file).unwrap())] {
                w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(bytes))).unwrap();
            }
            let path = dir.join(format!("G{tables}.mpkx"));
            std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
            paths.push(path.display().to_string());
        }
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        PLANNED.with(|planned| planned.set(Some(Some(16))));
        add(&mut s, &json!({"path": paths[0]})).unwrap();
        assert_eq!(s.map().layers.len(), 1, "one table is read as Add Data reads any file");
        let error = add(&mut s, &json!({"path": paths[1]})).unwrap_err();
        assert!(
            error.contains("its 1 dataset(s) take") && error.contains("add its layers one at a time by name with \"layer\""),
            "{error}"
        );
        let ready = ahead(&s, &json!({"path": paths[1]}), true).unwrap().run_here().unwrap();
        assert!(ready.value.downcast_ref::<PackageRead>().unwrap().opened.is_err(), "refused on the read thread too");
        assert_eq!(s.map().layers.len(), 1);
        add(&mut s, &json!({"path": paths[1], "layer": "p30/data.gpkg/roads"})).unwrap();
        assert_eq!(s.map().layers.len(), 2);
        // With room for both, the whole of it is added.
        PLANNED.with(|planned| planned.set(Some(Some(1 << 30))));
        add(&mut s, &json!({"path": paths[1]})).unwrap();
        assert_eq!(s.map().layers.len(), 4);
        PLANNED.with(|planned| planned.set(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A GeoPackage's `layer_styles` is excluded from a whole-file add (`whole`) but stays in
    /// `names` so explicit package selection (`p30/data.gpkg/layer_styles`) resolves it (#6072).
    #[test]
    fn package_geopackage_resolves_layer_styles_by_name() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-layer-styles-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("data.gpkg");
        let towns = br#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{"n":1},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let dataset = rustgis_data::io::read_bytes("towns.geojson", towns).unwrap().0;
        rustgis_data::source::gpkg::write(&dataset, &file).unwrap();
        rusqlite::Connection::open(&file)
            .unwrap()
            .execute_batch(
                "CREATE TABLE layer_styles (id INTEGER PRIMARY KEY, f_table_name TEXT);
                 INSERT INTO layer_styles VALUES (1, 'towns');
                 INSERT INTO gpkg_contents (table_name, data_type) VALUES ('layer_styles', 'attributes');",
            )
            .unwrap();
        let listed = layers_of(&file, &json!({})).unwrap();
        let names = listed.names.expect("GeoPackage names");
        assert!(names.iter().any(|n| n.eq_ignore_ascii_case("layer_styles")), "{names:?}");
        assert!(!listed.whole.contains("layer_styles"), "{:?}", listed.whole);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A package of two files of `ext` and `rows` rows, `X.mpkx` in `dir`, and the bytes they
    /// take on disk once unpacked.
    fn package_of_two(dir: &Path, ext: &str, rows: usize) -> (PathBuf, u64) {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        let features: Vec<String> = (0..rows)
            .map(|i| {
                format!(
                    r#"{{"type":"Feature","properties":{{"n":{i},"name":"town {i}"}},"geometry":{{"type":"Point","coordinates":[{i},2]}}}}"#
                )
            })
            .collect();
        let geojson = format!(r#"{{"type":"FeatureCollection","features":[{}]}}"#, features.join(","));
        let csv: String = std::iter::once("x,y,n,name\n".to_string()).chain((0..rows).map(|i| format!("{i},2,{i},town {i}\n"))).collect();
        let text = if ext == "csv" { csv } else { geojson };
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        for (name, text) in [
            ("esriinfo/item.pkinfo", "<pkinfo><name>X</name><version>3.1</version><type>Map Package</type></pkinfo>".to_string()),
            (&format!("p30/a.{ext}"), text.clone()),
            (&format!("p30/b.{ext}"), text.clone()),
        ] {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(text.into_bytes()))).unwrap();
        }
        let path = dir.join("X.mpkx");
        std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
        (path, 2 * text.len() as u64)
    }

    /// A package is sized by what each file's format takes once read, not by a flat 4 times
    /// (#4648): two GeoJSON files, measured to take at most 3.5 times their size, fit room for 3.75
    /// times it, where the flat factor refused them.
    #[test]
    fn a_package_of_geojson_that_fits_its_measured_estimate_is_not_refused() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-geojson-sizes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, on_disk) = package_of_two(&dir, "geojson", 200);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let p = json!({"path": path.display().to_string()});
        PLANNED.with(|planned| planned.set(Some(Some(on_disk * 15 / 4))));
        let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
        let read = ready.value.downcast_ref::<PackageRead>().unwrap();
        assert!(read.opened.is_ok(), "{:?}", read.opened.as_ref().err());
        PLANNED.with(|planned| planned.set(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// The other way: CSV is measured to take up to 15.5 times its size once read, so room for
    /// 5 times it, which the flat factor let through, is refused, with the estimate said.
    #[test]
    fn a_package_of_csv_over_its_measured_estimate_is_refused_with_it() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-csv-sizes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let (path, on_disk) = package_of_two(&dir, "csv", 200);
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.join("Packages")));
        let p = json!({"path": path.display().to_string()});
        PLANNED.with(|planned| planned.set(Some(Some(on_disk * 5))));
        let error = add(&mut s, &p).unwrap_err();
        assert!(error.contains("its 2 dataset(s) take") && error.contains(" on disk, and an estimated "), "{error}");
        assert!(error.contains("add them one at a time by name with \"layer\""), "{error}");
        assert!(s.map().layers.is_empty());
        PLANNED.with(|planned| planned.set(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Unmeasured files keep the old 4 times; an empty folder is nothing; the extension's case doesn't matter.
    #[test]
    fn what_is_not_measured_keeps_four_times_and_an_empty_folder_is_nothing() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-unmeasured-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(dir.join("empty.gdb")).unwrap();
        std::fs::write(dir.join("a.img"), vec![0u8; 1000]).unwrap();
        std::fs::write(dir.join("b.geojson"), vec![0u8; 1000]).unwrap();
        let (img, geojson, empty) = (dir.join("a.img"), dir.join("b.geojson"), dir.join("empty.gdb"));
        assert_eq!(read_sizes(&[&img]).unwrap(), (1000, 4000), "a raster other than GeoTIFF is not measured");
        assert_eq!(read_sizes(&[&empty]).unwrap(), (0, 0));
        let (disk, estimate) = read_sizes(&[&geojson]).unwrap();
        assert_eq!(disk, 1000);
        assert!(estimate < 4000, "GeoJSON is measured under 4 times: {estimate}");
        assert_eq!(read_tenths(Path::new("A.GeoJSON")), read_tenths(Path::new("a.geojson")), "in any case");
        assert_eq!(read_tenths(Path::new("a.json")), UNMEASURED_TENTHS, "generic .json is unmeasured");
        assert_eq!(read_tenths(Path::new("a.city.json")), UNMEASURED_TENTHS, "CityJSON is unmeasured");
        // A hostile length saturates rather than overflowing.
        assert_eq!(read_estimate(Path::new("a.csv"), u64::MAX), u64::MAX / 10);
        assert_eq!(read_estimate(Path::new("a.csv"), 0), 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A geodatabase's files and a GeoTIFF are sized by what they were measured to take, not the
    /// 4 times of what isn't measured (#5088): 5 and 4.5 times their size.
    #[test]
    fn a_geodatabase_and_a_geotiff_are_sized_by_their_measured_memory() {
        let dir = scratch("package-gdb-tif-sizes");
        for folder in ["d.gdb", "D2.GDB", "plain"] {
            std::fs::create_dir_all(dir.join(folder)).unwrap();
            std::fs::write(dir.join(folder).join("a00000001.gdbtable"), vec![0u8; 1000]).unwrap();
        }
        for name in ["a.tif", "b.TIFF"] {
            std::fs::write(dir.join(name), vec![0u8; 1000]).unwrap();
        }
        assert_eq!(read_sizes(&[&dir.join("d.gdb")]).unwrap(), (1000, 5000));
        assert_eq!(read_sizes(&[&dir.join("D2.GDB")]).unwrap(), (1000, 5000), "in any case");
        assert_eq!(read_sizes(&[&dir.join("plain")]).unwrap(), (1000, 4000), "the same file outside a geodatabase");
        assert_eq!(read_sizes(&[&dir.join("a.tif")]).unwrap(), (1000, 4500));
        assert_eq!(read_sizes(&[&dir.join("b.TIFF")]).unwrap(), (1000, 4500));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// A compressed GeoTIFF is sized from its header's decoded pixels rather than its small
    /// compressed file on disk, so a high-ratio raster cannot slip past the package budget.
    #[test]
    fn a_compressed_geotiff_is_sized_from_its_decoded_pixels() {
        use rustgis_data::raster::{ColorHint, Crs, GeoTransform, Raster, geotiff};

        let dir = scratch("package-compressed-geotiff");
        let transform = GeoTransform { origin_x: 0.0, origin_y: 1.0, pixel_width: 0.001, pixel_height: -0.001 };
        let wgs84 = Crs::from_epsg(4326).unwrap();
        let raster = Raster::new("flat", 512, 512, vec![vec![42.0; 512 * 512]], transform, wgs84, None, ColorHint::Gray, "UInt8").unwrap();
        let bytes = geotiff::write(&raster, 0).unwrap();
        let tif = dir.join("compressed.tif");
        std::fs::write(&tif, &bytes).unwrap();
        let (disk, estimate) = read_sizes(&[&tif]).unwrap();
        assert_eq!(disk, bytes.len() as u64);
        assert!(disk < 10_000, "Deflate should compress a constant 512x512 raster well below 10 KB: {disk}");
        let peak = geotiff::peak_read_bytes(std::io::Cursor::new(&bytes)).unwrap();
        assert!(peak >= 512 * 512 * 4, "peak covers at least the decoded f32 band: {peak}");
        assert_eq!(estimate, peak * 12 / 10, "sized from peak_read_bytes with 1.2x overhead, not 4.5x compressed disk size");
        assert!(estimate > disk * 100, "compressed disk multiplier would drastically under-estimate");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Two datasets of one name in a folder (`a.geojson`, `a.csv`) are each counted once, not
    /// once for each, and selecting one does not pull in the other; a Shapefile's parts are
    /// counted with it while unrelated same-stem files are not.
    #[test]
    fn a_package_s_datasets_are_sized_each_file_once() {
        let dir = std::env::temp_dir().join(format!("rustgis-package-sizes-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        for (name, len) in
            [("a.geojson", 1000), ("a.csv", 1000), ("roads.shp", 300), ("roads.dbf", 200), ("roads.csv", 400), ("other.txt", 5000)]
        {
            std::fs::write(dir.join(name), vec![b'x'; len]).unwrap();
        }
        let (a, csv, roads) = (dir.join("a.geojson"), dir.join("a.csv"), dir.join("roads.shp"));
        assert_eq!(read_sizes(&[&a]).unwrap(), (1000, 3500), "unselected a.csv beside a.geojson is not counted");
        assert_eq!(read_sizes(&[&roads]).unwrap(), (500, 2250), "Shapefile counts .dbf but not unselected roads.csv");
        assert_eq!(read_sizes(&[&a, &csv]).unwrap().0, 2000, "under a limit they fit together");
        assert_eq!(read_sizes(&[&a, &csv, &roads]).unwrap().0, 2500);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_folder_left_behind_is_counted() {
        let mut s = Session::new(crate::Project::default());
        let named: Vec<PathBuf> = (0..16).map(|i| PathBuf::from(format!("/p/.x.unpacking-1-{i}"))).collect();
        let mark = s.notice_mark();
        say_unremoved(&mut s, &(named.clone(), 40));
        // Every one kept by name is named, and the rest counted.
        let said = s.notices_since(mark);
        assert!(
            said.iter().any(|n| named.iter().all(|f| n.text.contains(&format!("{}; ", f.display()))) && n.text.contains("24 more")),
            "{said:?}"
        );
        // Paths too long to all be shown: each is shown, within the history's record, or counted.
        let long: Vec<PathBuf> = (0..16).map(|i| PathBuf::from(format!("/{}/{i}", "p".repeat(400)))).collect();
        let mark = s.notice_mark();
        say_unremoved(&mut s, &(long, 16));
        let said = s.notices_since(mark);
        let text = &said[0].text;
        assert!(text.len() <= rustgis_data::diagnostics::MAX_MESSAGE_BYTES, "{}", text.len());
        assert!(text.matches("ppp/").count() == 4 && text.contains("and 12 more; "), "{text}");
    }

    #[test]
    fn a_folder_left_behind_is_said_through_a_command_rolled_back() {
        let mut s = Session::new(crate::Project::default());
        let mark = s.notice_mark();
        let failed = s.guarded("Add Data", true, |s| {
            say_unremoved(s, &(vec![PathBuf::from("/p/.x.unpacking-1-0")], 1));
            Err("cancelled".into())
        });
        assert!(failed.is_err());
        assert!(s.notices_since(mark).iter().any(|n| n.text.contains("/p/.x.unpacking-1-0;")), "{:?}", s.notices_since(mark));
    }

    /// A corrupt dataset whose read ran ahead on the read thread is reported as failed when the
    /// command lands, without reading the file a second time.
    #[test]
    fn a_corrupt_package_member_read_ahead_is_not_read_again() {
        use sevenz_rust2::{ArchiveEntry, ArchiveWriter, EncoderMethod};
        struct Dir(PathBuf);
        impl Drop for Dir {
            fn drop(&mut self) {
                let _ = std::fs::remove_dir_all(&self.0);
            }
        }
        let dir = Dir(std::env::temp_dir().join(format!("rustgis-package-corrupt-ahead-{}", std::process::id())));
        let _ = std::fs::remove_dir_all(&dir.0);
        std::fs::create_dir_all(&dir.0).unwrap();
        let towns = r#"{"type":"FeatureCollection","features":[{"type":"Feature","properties":{},"geometry":{"type":"Point","coordinates":[1,2]}}]}"#;
        let mut w = ArchiveWriter::new(std::io::Cursor::new(Vec::new())).unwrap();
        w.set_content_methods(vec![EncoderMethod::LZMA.into()]);
        for (name, text) in [
            ("esriinfo/item.pkinfo", "<pkinfo><name>C</name><version>3.1</version><type>Map Package</type></pkinfo>"),
            ("p30/towns.geojson", towns),
            ("p30/bad.geojson", "not valid geojson"),
        ] {
            w.push_archive_entry(ArchiveEntry::new_file(name), Some(std::io::Cursor::new(text.as_bytes().to_vec()))).unwrap();
        }
        let path = dir.0.join("C.mpkx");
        std::fs::write(&path, w.finish().unwrap().into_inner()).unwrap();
        let mut s = Session::new(crate::Project::default());
        s.set_packages_folder(Some(dir.0.join("Packages")));
        let p = json!({"path": path.display().to_string()});
        let ready = ahead(&s, &p, true).unwrap().run_here().unwrap();
        let unpacked_bad = {
            let read = ready.value.downcast_ref::<PackageRead>().unwrap();
            let bad = read.opened.as_ref().unwrap().members.iter().find(|m| m.item == "p30/bad.geojson").unwrap();
            assert!(bad.ready.is_some(), "prepared read ran ahead");
            PathBuf::from(ps(&bad.params, "path").unwrap())
        };
        // Replace the unpacked file with valid GeoJSON before landing: a second read on the
        // command thread would succeed and add a second layer.
        std::fs::write(&unpacked_bad, towns).unwrap();
        let mark = s.notice_mark();
        let result = super::super::reads::placing(&mut s, Some(ready), |s| add(s, &p)).unwrap();
        assert_eq!(result["layers"].as_array().map(Vec::len), Some(1), "only towns added; bad.geojson not read again");
        assert!(
            s.notices_since(mark).iter().any(|n| {
                n.loss() == Some(rustgis_data::loss::LossCode::DroppedFeature) && n.text.contains("C.mpkx: p30/bad.geojson wasn't added:")
            }),
            "{:?}",
            s.notices_since(mark)
        );
    }

    /// Of names alike but for case, those of one file are that file, and those of two are two.
    #[test]
    fn spellings_of_one_file_are_one_and_files_alike_but_for_case_are_not() {
        let paths = ["p30/a.txt", "p30/b.txt", "P30/A.txt", "p30/a.txt", "p30/B.txt"].map(Path::new);
        let asked = std::cell::RefCell::new(Vec::new());
        let firsts = first_of_each(paths.into_iter(), |first, item| {
            asked.borrow_mut().push((first.to_path_buf(), item.to_path_buf()));
            item == Path::new("P30/A.txt")
        });
        assert_eq!(firsts, ["p30/a.txt", "p30/b.txt", "p30/a.txt", "p30/a.txt", "p30/B.txt"].map(Path::new));
        // The disk is asked of names alike alone, and not of one given twice.
        let alike = [("p30/a.txt", "P30/A.txt"), ("p30/b.txt", "p30/B.txt")].map(|(a, b)| (PathBuf::from(a), PathBuf::from(b)));
        assert_eq!(*asked.borrow(), alike);
    }

    /// A file reached by two paths is one file; two hard links of it are two names, and stay two.
    #[cfg(unix)]
    #[test]
    fn a_file_by_two_paths_is_one_and_by_two_hard_links_is_two() {
        let dir = scratch("package-one-file");
        std::fs::create_dir_all(dir.join("p30")).unwrap();
        std::fs::write(dir.join("p30/a.shp"), "x").unwrap();
        std::fs::write(dir.join("p30/b.shp"), "x").unwrap();
        let (a, b) = (dir.join("p30/a.shp"), dir.join("p30/b.shp"));
        assert!(is_one_file(&a, &dir.join("p30/../p30/a.shp")));
        assert!(is_one_file(&dir.join("p30"), &dir.join("p30/../p30")));
        assert!(!is_one_file(&a, &b));
        assert!(!is_one_file(&a, &dir.join("p30/none.shp")));
        let link = dir.join("p30/link.shp");
        std::fs::hard_link(&a, &link).unwrap();
        assert!(!is_one_file(&a, &link));
        std::fs::remove_dir_all(&dir).ok();
    }

    /// A folder named alike that can't be listed takes nothing from the file spelled as asked; any
    /// other name is refused with why, since what else has it isn't known.
    #[test]
    fn an_exact_file_is_found_beside_a_folder_that_cannot_be_read() {
        let dir = scratch("package-unread-folder");
        std::fs::create_dir_all(dir.join("p30/A")).unwrap();
        std::fs::write(dir.join("p30/A/both.txt"), "x").unwrap();
        // As a listing of `p30` gives them where names differ by case.
        let read = || {
            let mut folders = Folders::new();
            let mut p30 = entries_of(&dir, Path::new("p30")).unwrap();
            let kind = p30["a"][0].1;
            p30.get_mut("a").unwrap().insert(0, (PathBuf::from("p30/a"), kind));
            folders.insert(PathBuf::from("p30"), Ok(p30));
            folders.insert(PathBuf::from("p30/a"), Err("p30/a: denied".into()));
            folders
        };
        let exact = PathBuf::from_iter(["p30", "A", "both.txt"]);
        assert_eq!(file_inside(&dir, "p30/A/both.txt", &mut read()), Ok(Some(exact.clone())));
        assert_eq!(file_inside(&dir, "p30/A/none.txt", &mut read()), Err("p30/a: denied".into()));
        // Where the disk finds it by another case, it is that one file, spelled as it is there (Linux
        // may keep the spelling asked).
        if !cfg!(target_os = "linux") && dir.join("P30").exists() {
            assert_eq!(file_inside(&dir, "P30/A/BOTH.txt", &mut read()), Ok(Some(exact.clone())));
        }
        // Nor does its own folder, when it can't be listed but the file in it can be reached.
        let mut folders = read();
        folders.insert(PathBuf::from("p30/A"), Err("p30/A: denied".into()));
        assert_eq!(file_inside(&dir, "p30/A/both.txt", &mut folders), Ok(Some(exact)));
        std::fs::remove_dir_all(&dir).ok();
    }
}
