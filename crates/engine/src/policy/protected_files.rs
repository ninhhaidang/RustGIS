//! Full access still asks before accessing app-managed files or files used to load a plugin.

use super::decide::Held;
use super::plan::Node;
use crate::cmd::Unlisted;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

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

/// Whether `path` is in a protected root. A path can enter a protected folder and leave again
/// through a link: its spelling is checked as well as the resolved location and its existing
/// ancestors. `None` when it can't be resolved to tell (a dangling link, an unreadable path):
/// such a path still needs a review, but isn't known to be in a root.
fn in_root(path: &Path, roots: &[PathBuf]) -> Option<bool> {
    let absolute = std::path::absolute(path).ok()?;
    let under_root = |place: &Path| roots.iter().any(|root| place.starts_with(root));
    if under_root(&absolute)
        || absolute.ancestors().skip(1).filter_map(|parent| parent.canonicalize().ok()).any(|parent| under_root(&parent))
    {
        return Some(true);
    }
    resolved(&absolute).map(|place| under_root(&place))
}

/// Resolves existing ancestors and links. A dangling link, an unreadable path, or a missing
/// component followed by `..` needs a review.
fn resolved(path: &Path) -> Option<PathBuf> {
    let absolute = std::path::absolute(path).ok()?;
    let mut path = absolute.as_path();
    let mut absent = Vec::new();
    loop {
        match path.canonicalize() {
            Ok(mut known) => {
                known.extend(absent.into_iter().rev());
                return Some(known);
            }
            Err(error) if error.kind() == ErrorKind::NotFound => {
                if std::fs::symlink_metadata(path).is_ok() {
                    return None;
                }
                let Component::Normal(name) = path.components().next_back()? else { return None };
                absent.push(name);
                path = path.parent()?;
            }
            Err(_) => return None,
        }
    }
}
