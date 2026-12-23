//! The assistant's Project folder access (#3568): which file commands stay inside the saved
//! project's folder, or a folder granted in its place. Everything not shown to stay inside asks, so each rule here fails closed: an
//! unlisted command, format or parameter, a path that can't be resolved, a link.

use super::{
    Effect,
    plan::{Node, Op},
};
use crate::Session;
use serde_json::Value;
use std::path::{Component, Path, PathBuf};

/// Why the assistant's Project folder access has no folder to work in, so it asks as Ask does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoProjectFolder {
    /// The project has no file of its own, or its folder is gone.
    Unsaved,
    /// The project's file is in the home folder or above it, so "inside" would be everything.
    TooBroad,
}

/// What a command does with the one file its `path` names.
#[derive(Clone, Copy)]
enum Use {
    /// Reads it, with the files of the same name beside it.
    Read,
    /// Writes it, with files of the same name beside it, none of which may be there yet.
    Create,
}

/// Native readers whose files can all be bound: each opens only the file and those of its name
/// beside it (a Shapefile's parts, a GeoTIFF's world file, `.aux.xml`, `.ovr` and `.prj`), which
/// [`siblings_allow`] checks and the run's guard keeps to the folder as they are opened.
/// Readers with unresolved companion files or external references (a VRT, a GrADS descriptor,
/// KML ground overlays) still ask.
const READ: &[&str] =
    &["csv", "dat", "fgb", "geojson", "geoparquet", "gpkg", "gpx", "json", "parquet", "shp", "tif", "tiff", "tsv", "txt", "xlsx"];
/// What Export Map writes.
const PICTURES: &[&str] = &["png", "tif", "tiff"];
/// What Export Features and Export Table write.
const DATA: &[&str] = &["csv", "fgb", "geojson", "gpkg", "gpx", "kml", "kmz", "parquet", "zip"];
/// The most entries of a folder looked through for files of the same name; a fuller one asks.
const MOST_ENTRIES: usize = 100_000;

/// The file commands the level runs: what each does with `path`, and the extensions it takes
/// there. Each reads or writes nothing its other parameters name.
fn file_command(id: &str) -> Option<(Use, &'static [&'static str])> {
    Some(match id {
        "layer.addData" | "info.fileLayers" | "info.fileColumns" => (Use::Read, READ),
        "share.exportMap" => (Use::Create, PICTURES),
        "share.exportLayer" | "share.exportTable" => (Use::Create, DATA),
        "gp.historyScript" | "gp.historyCode" | "project.sessionScript" => (Use::Create, crate::cmd::history::CODE_FILES),
        _ => return None,
    })
}

/// A folder given for Project folder access in place of the saved project's folder, as
/// `rustgis-cli mcp --folder` gives one: the same rules, rooted there, whatever project is open.
#[derive(Clone, Debug)]
pub struct GrantedFolder {
    /// As given: paths may name it so (on Windows, the real one starts `\\?\`), and it is looked
    /// up again at each check.
    given: PathBuf,
    /// Where it led when it was granted. Checked again on each use: while a link on the way leads
    /// elsewhere, or the folder is gone or replaced by a file, files ask instead of following the
    /// change.
    real: PathBuf,
}

impl GrantedFolder {
    /// Checks `folder`: a full path to a folder that exists, below the home folder or beside it.
    /// Links in its path are resolved now to record the target folder.
    pub fn new(folder: &Path) -> Result<Self, String> {
        if !folder.is_absolute() {
            return Err("give the folder's full path".into());
        }
        let real = match folder.canonicalize() {
            Ok(real) => real,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Err("that folder doesn't exist".into()),
            Err(e) => return Err(format!("that folder can't be read ({e})")),
        };
        if !real.is_dir() {
            return Err("that is a file, not a folder".into());
        }
        let home = std::env::home_dir().and_then(|home| home.canonicalize().ok());
        if too_broad(&real, home.as_deref()) {
            return Err("that is the home folder, one above it or a filesystem's root; choose a folder inside it".into());
        }
        if has_hidden_folder(&real) {
            return Err("that is a hidden folder, or inside one; choose a folder that isn't hidden".into());
        }
        Ok(Self { given: folder.to_path_buf(), real })
    }

    /// The folder it leads to.
    pub fn real(&self) -> &Path {
        &self.real
    }
}

impl Session {
    /// Where the assistant's Project folder access works: the granted folder
    /// ([`Self::grant_assistant_folder`]), else the folder of the saved project's file, resolved
    /// through links.
    pub fn assistant_project_folder(&self) -> Result<PathBuf, NoProjectFolder> {
        if let Some(granted) = &self.policy.folder {
            // While gone, no longer a folder, or a link on the way leads elsewhere: no folder, so files ask.
            return granted.given.canonicalize().ok().filter(|real| *real == granted.real && real.is_dir()).ok_or(NoProjectFolder::Unsaved);
        }
        let folder = self
            .path
            .as_deref()
            .filter(|file| file.is_absolute())
            .and_then(Path::parent)
            .and_then(|folder| folder.canonicalize().ok())
            .ok_or(NoProjectFolder::Unsaved)?;
        let home = std::env::home_dir().and_then(|home| home.canonicalize().ok());
        if too_broad(&folder, home.as_deref()) {
            return Err(NoProjectFolder::TooBroad);
        }
        Ok(folder)
    }

    /// Makes Project folder access work in `folder` for the rest of the session, whatever
    /// project is opened or saved: the project's own folder no longer counts.
    pub fn grant_assistant_folder(&mut self, folder: GrantedFolder) {
        self.policy.folder = Some(folder);
    }

    /// The folder as paths may spell it besides its real path: the granted one as given, else the
    /// saved project's as saved.
    fn spelled_project_folder(&self) -> Option<&Path> {
        match &self.policy.folder {
            Some(granted) => Some(&granted.given),
            None => self.path.as_deref().and_then(Path::parent),
        }
    }
}

/// Whether `folder` holds so much that working in it would not be working in a project's folder:
/// a filesystem's root, the home folder or one above it.
fn too_broad(folder: &Path, home: Option<&Path>) -> bool {
    folder.parent().is_none() || home.is_some_and(|home| home.starts_with(folder))
}

/// Whether `node` is a command that only reads files in the project's folder, or only makes new
/// ones there.
pub(super) fn stays_inside(s: &Session, node: &Node, folder: &Path) -> bool {
    if !node.children.is_empty() || node.effects.iter().any(|e| !matches!(e, Effect::Files | Effect::Edits | Effect::History)) {
        return false;
    }
    // Use the owner's binding, including inputs an export reopens.
    let Some(bound) = &node.file_places else { return false };
    let Some(saved_folder) = s.spelled_project_folder() else { return false };
    let Op::Command(spec) = &node.op else { return false };
    let Some((how, extensions)) = file_command(spec.id) else { return false };
    let Some(params) = node.params.as_object() else { return false };
    let Some(text) = params.get("path").and_then(Value::as_str) else { return false };
    let places = super::effects::PLACE_KEYS;
    if params
        .iter()
        .filter(|(key, _)| key.as_str() != "path")
        .any(|(key, value)| places.iter().any(|place| key.eq_ignore_ascii_case(place)) || crate::cmd::items::names_place(value, places, 0))
    {
        return false;
    }
    let path = Path::new(text);
    if !bound.iter().any(|place| place == path)
        || !path.extension().and_then(|ext| ext.to_str()).is_some_and(|ext| extensions.iter().any(|known| ext.eq_ignore_ascii_case(known)))
    {
        return false;
    }
    // A map that reads files as it is drawn asks: a layer read in place opens them again under the
    // guard it was added with, which needn't keep them to this folder.
    if spec.id == "share.exportMap" && bound.len() > 1 {
        return false;
    }
    let Some((parent, name)) = local_path(saved_folder, folder, path) else { return false };
    if !siblings_allow(&parent, name, how) {
        return false;
    }
    bound.iter().all(|place| {
        if place != path && local_path(saved_folder, folder, place).is_none() {
            return false;
        }
        match std::fs::symlink_metadata(place) {
            Ok(metadata) => (place != path || matches!(how, Use::Read)) && visible_file(place, &metadata),
            Err(error) => error.kind() == std::io::ErrorKind::NotFound && (place != path || matches!(how, Use::Create)),
        }
    })
}

/// Validates an original spelling before following any directory below the project root.
fn local_path<'a>(saved_folder: &Path, folder: &Path, path: &'a Path) -> Option<(PathBuf, &'a str)> {
    let text = path.to_str()?;
    if text.trim() != text
        || text.chars().any(char::is_control)
        || text.ends_with(['/', '\\'])
        || text.contains("://")
        || rustgis_data::source::is_remote_name(text)
        || !path.is_absolute()
        || path.components().any(|component| match component {
            Component::ParentDir => true,
            Component::Normal(part) if cfg!(windows) => part.to_str().is_none_or(|part| part.contains(':') || part.ends_with(['.', ' '])),
            _ => false,
        })
    {
        return None;
    }
    let parent = path.parent()?;
    let name = path.file_name()?.to_str()?;
    let (root, below) = [folder, saved_folder].into_iter().find_map(|root| parent.strip_prefix(root).ok().map(|below| (root, below)))?;
    if name.starts_with('.') || !visible_directories(root, below, folder) {
        return None;
    }
    let resolved = parent.canonicalize().ok()?;
    let below = resolved.strip_prefix(folder).ok()?;
    (!below.iter().any(hidden)).then_some((resolved, name))
}

fn hidden(part: &std::ffi::OsStr) -> bool {
    part.to_str().is_none_or(|part| part.starts_with('.'))
}

/// Whether `path` is hidden or inside a dot-named folder (on Windows, also whether `path` itself
/// carries the Hidden attribute; ancestors above it aren't checked for that attribute because
/// system temp folders live under `AppData`).
fn has_hidden_folder(path: &Path) -> bool {
    path.components().any(|component| matches!(component, Component::Normal(part) if hidden(part))) || has_hidden_attribute(path)
}

#[cfg(windows)]
fn has_hidden_attribute(path: &Path) -> bool {
    use std::os::windows::fs::MetadataExt;
    const HIDDEN: u32 = 0x2;
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_attributes() & HIDDEN != 0)
}

#[cfg(not(windows))]
fn has_hidden_attribute(_path: &Path) -> bool {
    false
}

/// Check each original directory for links before traversing into it.
/// The root may be spelled through links (a folder given as a link to it), as long as it still
/// leads to `folder`; below it, no link is followed.
fn visible_directories(root: &Path, below: &Path, folder: &Path) -> bool {
    let mut directory = root.to_path_buf();
    if !visible_directory(folder) || (root != folder && root.canonicalize().ok().as_deref() != Some(folder)) {
        return false;
    }
    for part in below {
        directory.push(part);
        if hidden(part) || !visible_directory(&directory) {
            return false;
        }
    }
    true
}

fn visible_directory(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.is_dir() && visible_metadata(&metadata))
}

fn visible_metadata(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        // Hidden files and reparse points can have ordinary names on Windows.
        const HIDDEN: u32 = 0x2;
        const REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & (HIDDEN | REPARSE_POINT) == 0
    }
    #[cfg(not(windows))]
    {
        let _ = metadata;
        true
    }
}

/// A regular visible file with no other hard link.
fn visible_file(path: &Path, metadata: &std::fs::Metadata) -> bool {
    rustgis_data::open_guard::is_plain_file(path, metadata)
}

/// Looks at the file and those of the same name beside it:
/// to read, the file is there and none of them is a link or anything but a file; to create, none
/// of them is there.
fn siblings_allow(parent: &Path, name: &str, how: Use) -> bool {
    let name = name.to_lowercase();
    let stem = name.rsplit_once('.').map_or(name.as_str(), |(stem, _)| stem);
    let prefix = format!("{stem}.");
    let sqlite = name.ends_with(".gpkg");
    let sqlite_parts = ["-journal", "-wal", "-shm"].map(|suffix| format!("{name}{suffix}"));
    let Ok(entries) = std::fs::read_dir(parent) else { return false };
    let mut found = false;
    for (n, entry) in entries.enumerate() {
        let Ok(entry) = entry else { return false };
        let other = entry.file_name().to_string_lossy().to_lowercase();
        if n >= MOST_ENTRIES {
            return false;
        }
        if !(other == name || other.starts_with(&prefix) || sqlite && sqlite_parts.contains(&other)) {
            continue;
        }
        // The entry's own type: a link is not followed.
        if matches!(how, Use::Create) || !entry.metadata().is_ok_and(|metadata| visible_file(&entry.path(), &metadata)) {
            return false;
        }
        found |= other == name;
    }
    match how {
        Use::Read => found,
        Use::Create => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folder_policy_names_readable_and_writable_vector_formats() {
        use rustgis_data::formats::by_extension;

        for ext in READ {
            assert!(
                by_extension(ext).is_some_and(|format| format.reads_natively())
                    || ["tif", "tiff"].contains(ext) && rustgis_data::raster::READ_EXTENSIONS.contains(ext),
                "the read policy names a format without a native reader .{ext}"
            );
        }
        for ext in DATA {
            assert!(by_extension(ext).and_then(|format| format.write).is_some(), "the write policy names unwritable format .{ext}");
        }
    }

    /// The home folder, those above it and a filesystem's root are no project folder; one inside
    /// home, or beside it, is.
    #[test]
    fn the_home_folder_and_those_above_it_are_too_broad() {
        let home = Path::new("/home/someone");
        for folder in ["/", "/home", "/home/someone"] {
            assert!(too_broad(Path::new(folder), Some(home)), "{folder}");
        }
        for folder in ["/home/someone/maps", "/home/other", "/data"] {
            assert!(!too_broad(Path::new(folder), Some(home)), "{folder}");
        }
        assert!(too_broad(Path::new("/"), None));
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn granted_folder_refuses_hidden_folders() {
        let base = std::env::temp_dir().join(format!("rustgis-granted-hidden-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&base);
        let direct = base.join(".secret");
        let nested = base.join(".config/gcloud");
        let visible = base.join("maps");
        std::fs::create_dir_all(&direct).unwrap();
        std::fs::create_dir_all(&nested).unwrap();
        std::fs::create_dir_all(&visible).unwrap();

        for path in [&direct, &nested] {
            let err = GrantedFolder::new(path).unwrap_err();
            assert!(err.contains("hidden folder"), "{path:?}: {err}");
        }
        #[cfg(unix)]
        {
            let link = base.join("alias");
            std::os::unix::fs::symlink(&direct, &link).unwrap();
            let err = GrantedFolder::new(&link).unwrap_err();
            assert!(err.contains("hidden folder"), "{link:?}: {err}");
        }
        assert!(GrantedFolder::new(&visible).is_ok());
        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn granted_folder_ends_when_replaced_by_a_file_or_repointed() {
        let base = std::env::temp_dir().join(format!("rustgis-granted-replaced-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&base);
        let maps = base.join("maps");
        std::fs::create_dir_all(&maps).unwrap();

        let mut s = Session::new(crate::Project::default());
        let granted = GrantedFolder::new(&maps).unwrap();
        let real = granted.real().to_path_buf();
        s.grant_assistant_folder(granted);
        assert_eq!(s.assistant_project_folder(), Ok(real));

        // Replaced by a regular file at the same path: no longer a folder.
        std::fs::remove_dir(&maps).unwrap();
        std::fs::write(&maps, b"not a folder").unwrap();
        assert_eq!(s.assistant_project_folder(), Err(NoProjectFolder::Unsaved));

        #[cfg(unix)]
        {
            let first = base.join("first");
            let second = base.join("second");
            let link = base.join("link");
            std::fs::create_dir_all(&first).unwrap();
            std::fs::create_dir_all(&second).unwrap();
            std::os::unix::fs::symlink(&first, &link).unwrap();

            let mut s = Session::new(crate::Project::default());
            let granted = GrantedFolder::new(&link).unwrap();
            let real = granted.real().to_path_buf();
            s.grant_assistant_folder(granted);
            assert_eq!(s.assistant_project_folder(), Ok(real));

            // Repointing the link elsewhere ends the grant rather than moving it.
            std::fs::remove_file(&link).unwrap();
            std::os::unix::fs::symlink(&second, &link).unwrap();
            assert_eq!(s.assistant_project_folder(), Err(NoProjectFolder::Unsaved));
        }

        std::fs::remove_dir_all(&base).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn visible_file_allows_plain_and_exclusively_opened_files() {
        let base = std::env::temp_dir().join(format!("rustgis-visible-file-{}-{:?}", std::process::id(), std::thread::current().id()));
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&base).unwrap();

        let plain = base.join("b.csv");
        std::fs::write(&plain, b"name,lon,lat\na,1,2\n").unwrap();
        assert!(visible_file(&plain, &std::fs::symlink_metadata(&plain).unwrap()));
        assert!(!visible_file(&base, &std::fs::symlink_metadata(&base).unwrap()));

        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // Hold the file open with no sharing: a normal read open fails, while visible_file's
            // attribute-only open still queries its link count and allows the single-link file.
            let _held = std::fs::OpenOptions::new().read(true).write(true).share_mode(0).open(&plain).unwrap();
            assert!(std::fs::File::open(&plain).is_err());
            assert!(visible_file(&plain, &std::fs::symlink_metadata(&plain).unwrap()));

            let hidden = base.join("hidden.csv");
            std::fs::write(&hidden, b"name,lon,lat\na,1,2\n").unwrap();
            assert!(std::process::Command::new("attrib").arg("+h").arg(&hidden).status().unwrap().success());
            assert!(!visible_file(&hidden, &std::fs::symlink_metadata(&hidden).unwrap()));
        }

        std::fs::remove_dir_all(&base).unwrap();
    }
}
