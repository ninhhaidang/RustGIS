//! Full access still asks before accessing app-managed files or files used to load a plugin.

use super::plan::Node;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

pub(super) fn uses_protected_files(node: &Node, roots: &std::cell::OnceCell<Option<Vec<PathBuf>>>) -> bool {
    let Some(paths) = &node.file_places else { return true };
    let Some(roots) = roots.get_or_init(protected_roots) else { return true };
    paths.iter().any(|path| path.as_os_str().is_empty() || touches_root(path, roots))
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

/// A path can enter a protected folder and leave again through a link. Check its spelling
/// as well as the resolved location and its existing ancestors.
fn touches_root(path: &Path, roots: &[PathBuf]) -> bool {
    let Ok(absolute) = std::path::absolute(path) else { return true };
    let under_root = |place: &Path| roots.iter().any(|root| place.starts_with(root));
    if under_root(&absolute) {
        return true;
    }
    let Some(place) = resolved(&absolute) else { return true };
    under_root(&place) || absolute.ancestors().skip(1).filter_map(|parent| parent.canonicalize().ok()).any(|parent| under_root(&parent))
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
