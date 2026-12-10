//! Full access still asks before accessing app-managed files or files used to load a plugin.

use super::decide::Held;
use super::plan::Node;
use crate::cmd::Unlisted;
use rustgis_data::open_guard::{in_root, resolved};
use std::path::{Path, PathBuf};

/// What holds a file operation back at Full access, if anything. The path the call names is
/// checked first, by its spelling and where it leads, whether or not a file is there; another
/// file found with it (a sidecar) is named by that path, not its own name.
pub(super) fn held_place<'a>(node: &'a Node, roots: &std::cell::OnceCell<Option<Vec<PathBuf>>>) -> Held<'a> {
    let listed = node.file_places.as_deref().filter(|paths| !paths.iter().any(|path| path.as_os_str().is_empty()));
    // Without the roots, a call that names a file isn't told anything about it.
    let Some(roots) = roots.get_or_init(protected_roots) else {
        return if listed.is_some() || node.file_given.is_some() { Held::UnknownRoots } else { Held::Unlisted(&node.unlisted) };
    };
    // Without a style, Add Data would read these: checked so the refusal doesn't suggest that.
    let style = match &node.unlisted {
        Unlisted::Style { files: Some(files), .. } => Some(files.as_slice()),
        _ => None,
    };
    let given = node.file_given.as_deref();
    let found = |answer: Option<bool>| {
        given.filter(|path| in_root(path, roots) == answer).map(|path| (path, false)).or_else(|| {
            let path = listed.or(style).unwrap_or_default().iter().find(|path| in_root(path, roots) == answer)?;
            Some(given.map_or((path.as_path(), false), |given| (given, given != path)))
        })
    };
    match (found(Some(true)), found(None)) {
        (Some((path, with)), _) => Held::Protected { path, with },
        (None, Some((path, with))) => Held::Unresolved { path, with },
        (None, None) if listed.is_some() => Held::No,
        (None, None) => Held::Unlisted(&node.unlisted),
    }
}

/// The files [`held_place`] checks: the one the call names, those it lists, and, when Add Data
/// may read a style beside the file, those it reads without one ([`Unlisted::Style`]: a native
/// raster's companions, its `.qml` among them; not a vector file's style, which isn't listed).
/// Its run checks them again as it opens them ([`rustgis_data::open_guard`]).
pub(super) fn bound(node: &Node) -> Vec<PathBuf> {
    let style = match &node.unlisted {
        Unlisted::Style { files: Some(files), .. } => files.as_slice(),
        _ => &[],
    };
    node.file_given.iter().chain(node.file_places.iter().flatten()).chain(style).cloned().collect()
}

fn protected_roots() -> Option<Vec<PathBuf>> {
    let startup_paths = rustgis_plugins::store::startup_paths()?;
    [rustgis_data::dirs::config_dir(), rustgis_data::dirs::app_data_dir(), rustgis_plugins::store::dir()]
        .into_iter()
        .flatten()
        .chain(startup_paths)
        .chain(rustgis_plugins::list().iter().filter_map(|plugin| plugin.dir().map(Path::to_path_buf)))
        .try_fold(Vec::new(), |mut roots, path| {
            let absolute = std::path::absolute(&path).ok()?;
            let resolved = resolved(&absolute)?;
            if absolute != resolved {
                roots.push(absolute);
            }
            roots.push(resolved);
            Some(roots)
        })
}
