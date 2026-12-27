//! The app's own folders on this computer: settings, app data and cache, each in the platform's
//! usual place unless an environment variable names it (a portable install, a test), and the
//! folder ArcGIS packages are unpacked to, among the user's documents.
//!
//! | Folder | Override | Windows | macOS | Linux |
//! |---|---|---|---|---|
//! | [`config_dir`] | `RUSTGIS_CONFIG_DIR` | `%APPDATA%\RustGIS` | `~/Library/Application Support/RustGIS` | `$XDG_CONFIG_HOME/rustgis` (`~/.config/rustgis`) |
//! | [`app_data_dir`] | `RUSTGIS_APP_DATA_DIR` | `%LOCALAPPDATA%\RustGIS` | `~/Library/Application Support/RustGIS` | `$XDG_DATA_HOME/rustgis` (`~/.local/share/rustgis`) |
//! | [`cache_dir`] | `RUSTGIS_CACHE_DIR` | `%LOCALAPPDATA%\RustGIS\cache` | `~/Library/Caches/RustGIS` | `$XDG_CACHE_HOME/rustgis` (`~/.cache/rustgis`) |
//! | [`packages_dir`] | `RUSTGIS_PACKAGES_DIR` | `%USERPROFILE%\Documents\RustGIS\Packages` | `~/Documents/RustGIS/Packages` | `$XDG_DOCUMENTS_DIR/RustGIS/Packages` (`~/Documents/RustGIS/Packages`) |
//!
//! The packages folder is among the user's documents, not the cache, because a saved project
//! points into it and a cache may be cleared; it is the user's to keep, move or delete, as ArcGIS
//! Pro's own `Documents\ArcGIS\Packages` is. On Linux the documents folder is `$XDG_DOCUMENTS_DIR`
//! from the environment, else the one the desktop's `user-dirs.dirs` names (in `$XDG_CONFIG_HOME`,
//! `~/.config`), else `~/Documents`. On Windows it is `%USERPROFILE%\Documents`: a Documents
//! folder moved elsewhere (to OneDrive, say) isn't followed, which would take the system's
//! known-folder call.
//!
//! An override is used as is. There are none in the browser, where these give `None`.
//!
//! An app whose system gives it one folder of its own and no environment to name it in (Android)
//! calls [`set_root`] once at start-up: the folders are then `config`, `data`, `cache` and
//! `packages` in it, unless an override names one.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

/// The app's own folder, where the system gives it one ([`set_root`]).
static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// Puts the three folders in `root` (`config`, `data` and `cache`) instead of the platform's usual
/// places. For an app the system gives one folder of its own, called once before anything asks
/// for a folder. Returns whether it took: the first call wins, a later one changes nothing.
pub fn set_root(root: PathBuf) -> bool {
    ROOT.set(root).is_ok()
}

/// The app's own folder, where the system gave it one ([`set_root`]): a phone's app storage.
/// `None` on a computer, whose folders follow its own conventions.
pub fn root() -> Option<PathBuf> {
    ROOT.get().cloned()
}

/// The environment variable that names the settings folder.
pub const CONFIG_ENV: &str = "RUSTGIS_CONFIG_DIR";
/// The environment variable that names the app-data folder.
pub const APP_DATA_ENV: &str = "RUSTGIS_APP_DATA_DIR";
/// The environment variable that names the cache folder.
pub const CACHE_ENV: &str = "RUSTGIS_CACHE_DIR";
/// The environment variable that names the folder ArcGIS packages are unpacked to.
pub const PACKAGES_ENV: &str = "RUSTGIS_PACKAGES_DIR";

/// One of the app's folders.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Config,
    AppData,
    Cache,
    Packages,
}

/// The operating systems with their own conventions; every other one follows Linux's.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Os {
    Windows,
    Mac,
    Other,
}

const OS: Os = if cfg!(target_os = "windows") {
    Os::Windows
} else if cfg!(target_os = "macos") {
    Os::Mac
} else {
    Os::Other
};

/// Settings: preferences, the crash log, AI Assistant sign-ins and skills.
pub fn config_dir() -> Option<PathBuf> {
    rooted(Kind::Config, OS, &env, ROOT.get().map(PathBuf::as_path))
}

/// App data kept on this computer: installed plugins and programs, recovery copies of unsaved work.
pub fn app_data_dir() -> Option<PathBuf> {
    rooted(Kind::AppData, OS, &env, ROOT.get().map(PathBuf::as_path))
}

/// Files that can be made again, such as format conversions.
pub fn cache_dir() -> Option<PathBuf> {
    rooted(Kind::Cache, OS, &env, ROOT.get().map(PathBuf::as_path))
}

/// Where ArcGIS packages are unpacked, each to a folder of its own (`rustgis_data::package`):
/// among the user's documents, as ArcGIS Pro does.
pub fn packages_dir() -> Option<PathBuf> {
    rooted(Kind::Packages, OS, &env, ROOT.get().map(PathBuf::as_path))
}

/// An environment variable, unless it is unset or empty.
fn env(name: &str) -> Option<OsString> {
    std::env::var_os(name).filter(|v| !v.is_empty())
}

/// The environment variable that overrides the folder `kind`.
fn override_name(kind: Kind) -> &'static str {
    match kind {
        Kind::Config => CONFIG_ENV,
        Kind::AppData => APP_DATA_ENV,
        Kind::Cache => CACHE_ENV,
        Kind::Packages => PACKAGES_ENV,
    }
}

/// The folder `kind`: its override, else its place in the app's own folder `root` when there is
/// one, else the platform's usual place.
fn rooted(kind: Kind, os: Os, env: &dyn Fn(&str) -> Option<OsString>, root: Option<&Path>) -> Option<PathBuf> {
    match root {
        Some(root) if env(override_name(kind)).is_none() => Some(root.join(match kind {
            Kind::Config => "config",
            Kind::AppData => "data",
            Kind::Cache => "cache",
            Kind::Packages => "packages",
        })),
        _ => resolve(kind, os, env),
    }
}

/// The folder `kind` on `os`, reading the environment through `env`.
fn resolve(kind: Kind, os: Os, env: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf> {
    if let Some(d) = env(override_name(kind)) {
        return Some(PathBuf::from(d));
    }
    let var = |name: &str| env(name).map(PathBuf::from);
    let home = || var("HOME");
    match os {
        Os::Windows => match kind {
            Kind::Config => var("APPDATA").map(|d| d.join("RustGIS")),
            Kind::AppData => var("LOCALAPPDATA").or_else(|| var("APPDATA")).map(|d| d.join("RustGIS")),
            Kind::Cache => var("LOCALAPPDATA").map(|d| d.join("RustGIS").join("cache")),
            Kind::Packages => var("USERPROFILE").map(|d| d.join("Documents").join("RustGIS").join("Packages")),
        },
        Os::Mac => home().map(|h| match kind {
            Kind::Config | Kind::AppData => h.join("Library/Application Support/RustGIS"),
            Kind::Cache => h.join("Library/Caches/RustGIS"),
            Kind::Packages => h.join("Documents/RustGIS/Packages"),
        }),
        Os::Other => {
            let (xdg, fallback, ours) = match kind {
                Kind::Config => ("XDG_CONFIG_HOME", ".config", "rustgis"),
                Kind::AppData => ("XDG_DATA_HOME", ".local/share", "rustgis"),
                Kind::Cache => ("XDG_CACHE_HOME", ".cache", "rustgis"),
                Kind::Packages => ("XDG_DOCUMENTS_DIR", "Documents", "RustGIS/Packages"),
            };
            // The documents folder is usually named in the desktop's `user-dirs.dirs`, not the
            // environment.
            let named = || {
                if kind != Kind::Packages {
                    return None;
                }
                let home = home()?;
                let config = var("XDG_CONFIG_HOME").filter(|d| is_rooted(d)).unwrap_or_else(|| home.join(".config"));
                let text = read_small(&config.join("user-dirs.dirs"))?;
                documents_in(&text, &home)
            };
            // A relative folder in an XDG variable is to be ignored (the XDG Base Directory spec).
            var(xdg).filter(|d| is_rooted(d)).or_else(named).or_else(|| home().map(|h| h.join(fallback))).map(|d| d.join(ours))
        }
    }
}

/// Whether `path` starts at the root, as Linux and the other systems that follow its conventions
/// write one: `/`. (Tests on Windows ask for those systems' folders too.)
fn is_rooted(path: &Path) -> bool {
    path.to_string_lossy().starts_with('/')
}

/// A small text file's contents: at most 64 KiB, or nothing.
fn read_small(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut text = String::new();
    std::fs::File::open(path).ok()?.take(64 << 10).read_to_string(&mut text).ok()?;
    Some(text)
}

/// The documents folder a `user-dirs.dirs` file names (`XDG_DOCUMENTS_DIR="$HOME/Documents"`), for
/// the home folder `home`: `$HOME` expanded, and only an absolute folder; a line that doesn't
/// parse is passed over.
fn documents_in(text: &str, home: &Path) -> Option<PathBuf> {
    let value = text
        .lines()
        .map(str::trim)
        .filter(|l| !l.starts_with('#'))
        .filter_map(|l| l.strip_prefix("XDG_DOCUMENTS_DIR="))
        .next_back()?
        .trim()
        .strip_prefix('"')?
        .strip_suffix('"')?;
    let path = match value.strip_prefix("$HOME") {
        Some("") => home.to_path_buf(),
        Some(rest) => home.join(rest.strip_prefix('/')?),
        None => PathBuf::from(value),
    };
    (path.is_absolute() && !value.contains(['\\', '`']) && !path.to_string_lossy().contains('$')).then_some(path)
}

#[cfg(all(test, not(target_arch = "wasm32")))]
thread_local! {
    static TEST_DISK_SPACE: std::cell::Cell<Option<(u64, u64)>> = const { std::cell::Cell::new(None) };
}

/// Runs `run` with [`disk_space`] reporting `(free, total)` on this thread (tests only).
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn with_disk_space<T>(space: (u64, u64), run: impl FnOnce() -> T) -> T {
    struct Restore(Option<(u64, u64)>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_DISK_SPACE.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(TEST_DISK_SPACE.with(|cell| cell.replace(Some(space))));
    run()
}

/// The free and total bytes of the disk holding `folder` (or the nearest folder above it that is
/// there): the disk mounted at the longest path it lies under. `None` when the system doesn't say,
/// and when it lists no disk the folder lies under (a network share named by its server, which the
/// system's list of disks leaves out, say).
#[cfg(not(target_arch = "wasm32"))]
pub(crate) fn disk_space(folder: &Path) -> Option<(u64, u64)> {
    #[cfg(test)]
    if let Some(space) = TEST_DISK_SPACE.with(std::cell::Cell::get) {
        return Some(space);
    }
    let there = folder.ancestors().find(|f| f.exists())?;
    // Links resolved on Unix, where a disk is mounted on a folder. Windows' resolved form is
    // `\\?\C:\…`, which no mount point (`C:\`) prefixes: there the path is only made absolute.
    let there = if cfg!(unix) { std::fs::canonicalize(there).ok()? } else { std::path::absolute(there).ok()? };
    let disks = sysinfo::Disks::new_with_refreshed_list_specifics(sysinfo::DiskRefreshKind::nothing().with_storage()).ok()?;
    disks
        .iter()
        .filter(|d| there.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .map(|d| (d.available_space(), d.total_space()))
        // A disk that says it holds nothing (some network and virtual ones) doesn't say.
        .filter(|&(_, total)| total > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn with(vars: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let vars: Vec<(String, String)> = vars.iter().map(|(k, v)| (k.to_string(), v.to_string())).collect();
        move |name| vars.iter().find(|(k, v)| k == name && !v.is_empty()).map(|(_, v)| OsString::from(v))
    }

    fn all(os: Os, env: &dyn Fn(&str) -> Option<OsString>) -> [Option<PathBuf>; 3] {
        [Kind::Config, Kind::AppData, Kind::Cache].map(|k| resolve(k, os, env))
    }

    fn paths(p: [&str; 3]) -> [Option<PathBuf>; 3] {
        p.map(|p| Some(PathBuf::from(p)))
    }

    #[test]
    fn platform_folders() {
        let win = with(&[("APPDATA", r"C:\U\Roaming"), ("LOCALAPPDATA", r"C:\U\Local")]);
        let r = all(Os::Windows, &win);
        assert_eq!(r[0], Some(PathBuf::from(r"C:\U\Roaming").join("RustGIS")));
        assert_eq!(r[1], Some(PathBuf::from(r"C:\U\Local").join("RustGIS")));
        assert_eq!(r[2], Some(PathBuf::from(r"C:\U\Local").join("RustGIS").join("cache")));
        // Without LOCALAPPDATA, app data falls back to the roaming folder, the cache to nothing.
        let r = all(Os::Windows, &with(&[("APPDATA", r"C:\U\Roaming")]));
        assert_eq!(r[1], Some(PathBuf::from(r"C:\U\Roaming").join("RustGIS")));
        assert_eq!(r[2], None);

        let mac = with(&[("HOME", "/Users/a")]);
        assert_eq!(
            all(Os::Mac, &mac),
            paths([
                "/Users/a/Library/Application Support/RustGIS",
                "/Users/a/Library/Application Support/RustGIS",
                "/Users/a/Library/Caches/RustGIS"
            ])
        );

        let linux = with(&[("HOME", "/home/a")]);
        assert_eq!(all(Os::Other, &linux), paths(["/home/a/.config/rustgis", "/home/a/.local/share/rustgis", "/home/a/.cache/rustgis"]));
        let xdg = with(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "/x/c"), ("XDG_DATA_HOME", "/x/d"), ("XDG_CACHE_HOME", "/x/k")]);
        assert_eq!(all(Os::Other, &xdg), paths(["/x/c/rustgis", "/x/d/rustgis", "/x/k/rustgis"]));

        assert_eq!(all(Os::Other, &with(&[])), [None, None, None]);
        // A relative XDG folder is ignored.
        let relative = with(&[("HOME", "/home/a"), ("XDG_CONFIG_HOME", "conf"), ("XDG_DOCUMENTS_DIR", "Docs")]);
        assert_eq!(resolve(Kind::Config, Os::Other, &relative), Some(PathBuf::from("/home/a/.config/rustgis")));
        assert_eq!(resolve(Kind::Packages, Os::Other, &relative), Some(PathBuf::from("/home/a/Documents/RustGIS/Packages")));
        assert_eq!(all(Os::Mac, &with(&[("HOME", "")])), [None, None, None]);
    }

    #[test]
    fn overrides_win_everywhere() {
        let env = with(&[
            ("HOME", "/home/a"),
            ("APPDATA", "/r"),
            ("LOCALAPPDATA", "/l"),
            (CONFIG_ENV, "/p/config"),
            (APP_DATA_ENV, "/p/data"),
            (CACHE_ENV, "/p/cache"),
        ]);
        for os in [Os::Windows, Os::Mac, Os::Other] {
            assert_eq!(all(os, &env), paths(["/p/config", "/p/data", "/p/cache"]), "{os:?}");
        }
        // An empty override is no override.
        let env = with(&[("HOME", "/home/a"), (CONFIG_ENV, "")]);
        assert_eq!(resolve(Kind::Config, Os::Other, &env), Some(PathBuf::from("/home/a/.config/rustgis")));
    }

    #[test]
    fn packages_go_among_the_documents_unless_overridden() {
        let packages = |os, env: &dyn Fn(&str) -> Option<OsString>| resolve(Kind::Packages, os, env);
        assert_eq!(
            packages(Os::Windows, &with(&[("USERPROFILE", r"C:\U"), ("LOCALAPPDATA", r"C:\U\Local")])),
            Some(PathBuf::from(r"C:\U").join("Documents").join("RustGIS").join("Packages"))
        );
        assert_eq!(packages(Os::Mac, &with(&[("HOME", "/Users/a")])), Some(PathBuf::from("/Users/a/Documents/RustGIS/Packages")));
        assert_eq!(packages(Os::Other, &with(&[("HOME", "/home/a")])), Some(PathBuf::from("/home/a/Documents/RustGIS/Packages")));
        assert_eq!(
            packages(Os::Other, &with(&[("HOME", "/home/a"), ("XDG_DOCUMENTS_DIR", "/home/a/Docs")])),
            Some(PathBuf::from("/home/a/Docs/RustGIS/Packages"))
        );
        assert_eq!(packages(Os::Other, &with(&[])), None);

        // From the desktop's `user-dirs.dirs`, when the environment doesn't name it.
        let home = tempfile::tempdir().unwrap();
        let config = home.path().join(".config");
        std::fs::create_dir_all(&config).unwrap();
        std::fs::write(config.join("user-dirs.dirs"), "# made by xdg-user-dirs\nXDG_DOCUMENTS_DIR=\"$HOME/Dokumente\"\n").unwrap();
        let home_text = home.path().to_string_lossy().into_owned();
        let vars = [("HOME", home_text.as_str())];
        let env = with(&vars);
        assert_eq!(packages(Os::Other, &env), Some(home.path().join("Dokumente/RustGIS/Packages")));

        for os in [Os::Windows, Os::Mac, Os::Other] {
            assert_eq!(
                packages(os, &with(&[("HOME", "/h"), ("USERPROFILE", "/h"), (PACKAGES_ENV, "/p/packages")])),
                Some(PathBuf::from("/p/packages"))
            );
        }
        // On a phone, in the app's own folder.
        assert_eq!(
            rooted(Kind::Packages, Os::Other, &with(&[]), Some(Path::new("/app/files"))),
            Some(PathBuf::from("/app/files/packages"))
        );
    }

    #[test]
    fn a_user_dirs_file_is_read_with_care() {
        // Real absolute folders, so that the test holds where `/home/a` isn't one (Windows).
        let home_dir = tempfile::tempdir().unwrap();
        let home = home_dir.path();
        let read = |text: &str| documents_in(text, home);
        assert_eq!(read("XDG_DOCUMENTS_DIR=\"$HOME/Docs\""), Some(home.join("Docs")));
        assert_eq!(read("XDG_DOCUMENTS_DIR=\"$HOME\""), Some(home.to_path_buf()));
        // An absolute folder named outright, written with `/` (the file refuses `\`).
        let elsewhere = tempfile::tempdir().unwrap();
        let elsewhere = elsewhere.path().to_string_lossy().replace('\\', "/");
        assert_eq!(read(&format!("XDG_DOCUMENTS_DIR=\"{elsewhere}\"")), Some(PathBuf::from(&elsewhere)));
        // The last of several, as a shell would take it.
        assert_eq!(read("XDG_DOCUMENTS_DIR=\"$HOME/A\"\nXDG_DOCUMENTS_DIR=\"$HOME/B\""), Some(home.join("B")));
        for bad in [
            "",
            "# XDG_DOCUMENTS_DIR=\"$HOME/Docs\"",
            "XDG_DOCUMENTS_DIR=$HOME/Docs",
            "XDG_DOCUMENTS_DIR=\"Docs\"",
            "XDG_DOCUMENTS_DIR=\"$HOMEDocs\"",
            "XDG_DOCUMENTS_DIR=\"$OTHER/Docs\"",
            "XDG_DOCUMENTS_DIR=\"$HOME/$(rm -rf)\"",
            "XDG_DOWNLOAD_DIR=\"$HOME/Downloads\"",
        ] {
            assert_eq!(read(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn an_app_folder_holds_all_three_unless_overridden() {
        let root = Path::new("/app/files");
        let folders = |env: &dyn Fn(&str) -> Option<OsString>| {
            [Kind::Config, Kind::AppData, Kind::Cache].map(|k| rooted(k, Os::Other, env, Some(root)))
        };
        // No HOME, as on Android: the root alone places them.
        assert_eq!(folders(&with(&[])), paths(["/app/files/config", "/app/files/data", "/app/files/cache"]));
        // An override still names its own folder; the others stay in the root.
        assert_eq!(folders(&with(&[(CACHE_ENV, "/p/cache")])), paths(["/app/files/config", "/app/files/data", "/p/cache"]));
        // Without a root, the platform's places.
        let home = with(&[("HOME", "/home/a")]);
        assert_eq!(rooted(Kind::Config, Os::Other, &home, None), Some(PathBuf::from("/home/a/.config/rustgis")));
    }
}
