//! One-click install of the `geolibre` runner: the archive for this platform from the pinned
//! geolibre-rust release ([`crate::runner::RELEASE`]), downloaded over HTTPS, checked against its
//! published SHA-256, unpacked and tried, and only then put in RustGIS's data folder (where
//! [`crate::runner`] looks for it). A download that fails any of these leaves an installed runner
//! as it was.
//!
//! The checksum comes from the same release, so it guards against a corrupted or truncated
//! download, not against a compromised release: trust rests on HTTPS and on the opengeos
//! GitHub releases, as when downloading the runner by hand.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use serde_json::Value;
use sha2::{Digest, Sha256};

/// The GitHub API address of the pinned release.
fn release_api_url() -> String {
    format!("https://api.github.com/repos/opengeos/geolibre-rust/releases/tags/v{}", crate::runner::RELEASE)
}

/// Archives larger than this are refused (the runner is about 19 MB).
const MAX_BYTES: u64 = 300 * 1024 * 1024;

/// The release target this build runs on, as the archives name it.
pub fn target() -> Option<&'static str> {
    Some(match (std::env::consts::OS, std::env::consts::ARCH) {
        ("linux", "x86_64") => "x86_64-unknown-linux-gnu",
        ("linux", "aarch64") => "aarch64-unknown-linux-gnu",
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        _ => return None,
    })
}

/// Where an installed runner lives: a `geolibre` folder in the app's data folder.
pub fn install_dir() -> Option<PathBuf> {
    rustgis_data::dirs::app_data_dir().map(|b| b.join("geolibre"))
}

fn agent() -> ureq::Agent {
    ureq::Agent::config_builder()
        .timeout_global(Some(std::time::Duration::from_secs(600)))
        .tls_config(rustgis_data::http::tls_config())
        .build()
        .into()
}

fn get(agent: &ureq::Agent, url: &str) -> Result<ureq::http::Response<ureq::Body>, String> {
    agent
        .get(url)
        .header("User-Agent", concat!("RustGIS/", env!("CARGO_PKG_VERSION")))
        .call()
        .map_err(|e| rustgis_data::diagnostics::message_with_address(url, &e.to_string()))
}

/// The pinned release's tag and the archive and checksum URLs for `target`.
fn find_asset(agent: &ureq::Agent, target: &str) -> Result<(String, String, String, String), String> {
    let text = get(agent, &release_api_url())?.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let release: Value = serde_json::from_str(&text).map_err(|e| format!("unexpected release information: {e}"))?;
    let tag = format!("v{}", crate::runner::RELEASE);
    let assets = release.get("assets").and_then(Value::as_array).cloned().unwrap_or_default();
    let url_of = |name: &str| {
        assets
            .iter()
            .find(|a| a.get("name").and_then(Value::as_str) == Some(name))
            .and_then(|a| a.get("browser_download_url").and_then(Value::as_str))
            .map(str::to_string)
    };
    let ext = if target.contains("windows") { "zip" } else { "tar.gz" };
    let name = format!("geolibre-{tag}-{target}.{ext}");
    let archive = url_of(&name).ok_or_else(|| format!("release {tag} has no runner for {target}"))?;
    let sums = url_of(&format!("{name}.sha256")).ok_or_else(|| format!("release {tag} has no checksum for {name}"))?;
    Ok((tag, name, archive, sums))
}

/// Downloads the runner, checks it and installs it; returns the installed program. `progress`
/// gets the bytes received and the expected total.
pub fn install(progress: &dyn Fn(u64, Option<u64>)) -> Result<PathBuf, String> {
    install_cancellable(progress, &AtomicBool::new(false))
}

/// Installs as [`install`], checking Cancel between download chunks and before publication.
/// A blocked HTTP read finishes or times out before Cancel can be observed. Checksum verification,
/// archive extraction, runner lookup and the version probe each run as a single step without
/// internal Cancel checks; cancellation is observed after those steps finish.
pub fn install_cancellable(progress: &dyn Fn(u64, Option<u64>), cancel: &AtomicBool) -> Result<PathBuf, String> {
    check_cancel(cancel)?;
    let target = target().ok_or("there is no GeoLibre runner for this platform")?;
    let dir = install_dir().ok_or("can't find a folder to install the GeoLibre runner in")?;
    let agent = agent();
    let (tag, name, archive_url, sums_url) = find_asset(&agent, target)?;

    check_cancel(cancel)?;
    let sums = get(&agent, &sums_url)?.body_mut().read_to_string().map_err(|e| e.to_string())?;
    let expected = sums.split_whitespace().next().unwrap_or("").to_ascii_lowercase();
    if expected.len() != 64 || !expected.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(format!("{name}: unreadable checksum"));
    }

    check_cancel(cancel)?;
    let mut resp = get(&agent, &archive_url)?;
    let total = resp.body().content_length();
    if total.is_some_and(|t| t > MAX_BYTES) {
        return Err(format!("{name} is unexpectedly large"));
    }
    let mut reader = resp.body_mut().as_reader();
    let mut bytes = Vec::with_capacity(total.unwrap_or(0).min(MAX_BYTES) as usize);
    let mut buf = vec![0u8; 256 * 1024];
    loop {
        check_cancel(cancel)?;
        let n = reader.read(&mut buf).map_err(|e| format!("{name}: {e}"))?;
        if n == 0 {
            break;
        }
        bytes.extend_from_slice(buf.get(..n).unwrap_or_default());
        if bytes.len() as u64 > MAX_BYTES {
            return Err(format!("{name} is unexpectedly large"));
        }
        progress(bytes.len() as u64, total);
    }
    check_cancel(cancel)?;
    let actual: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    if actual != expected {
        return Err(format!("{name}: the download doesn't match its published checksum"));
    }

    // Unpack into a fresh folder beside the install, then move the program into place.
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let staging = dir.join(format!(".download-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging).map_err(|e| format!("{}: {e}", staging.display()))?;
    let unpacked = check_cancel(cancel).and_then(|()| unpack(&bytes, target, &staging));
    let exe_name = if target.contains("windows") { "geolibre.exe" } else { "geolibre" };
    let found = unpacked.and_then(|_| find_file(&staging, exe_name, 3).ok_or_else(|| format!("{name} has no {exe_name}")));
    let result = found.and_then(|exe| put_in_place(&exe, &dir.join(exe_name), &tag, cancel));
    let _ = std::fs::remove_dir_all(&staging);
    result
}

/// Cancellation never promotes a partial or staged runner to the installed path.
/// The stable error text identifies cancellation to callers of this string-error API.
fn check_cancel(cancel: &AtomicBool) -> Result<(), String> {
    if cancel.load(Ordering::Relaxed) { Err("GeoLibre installation cancelled".into()) } else { Ok(()) }
}

/// Moves the unpacked runner `exe` to `dest`, replacing an installed one, but only once `exe`
/// starts and reports a supported version ([`crate::runner::check_supported`]): a download that
/// doesn't is refused and an installed runner is left as it was.
fn put_in_place(exe: &Path, dest: &Path, tag: &str, cancel: &AtomicBool) -> Result<PathBuf, String> {
    check_cancel(cancel)?;
    make_executable(exe)?;
    let version = crate::runner::version_of(exe).ok_or_else(|| format!("the downloaded {tag} runner doesn't start"))?;
    crate::runner::check_supported(&format!("the downloaded {tag} runner"), &version)?;
    check_cancel(cancel)?;
    // Replace an older install without ever losing it: set it aside, move the new one in, and
    // put the old one back if that fails.
    let old = dest.with_file_name(format!("{}.old", crate::runner::exe_name()));
    let _ = std::fs::remove_file(&old);
    let had_old = dest.exists() && std::fs::rename(dest, &old).is_ok();
    if let Err(e) = std::fs::rename(exe, dest).map_err(|e| format!("{}: {e}", dest.display())).and_then(|_| make_executable(dest)) {
        if had_old {
            let _ = std::fs::rename(&old, dest);
        }
        return Err(e);
    }
    // A copy that's running (Windows) can't be deleted now; the next install clears it.
    let _ = std::fs::remove_file(&old);
    Ok(dest.to_path_buf())
}

/// Whether `exe` is the runner [`install`] put in place (rather than one found elsewhere).
pub fn is_installed(exe: &Path) -> bool {
    install_dir().is_some_and(|d| exe == d.join(crate::runner::exe_name()))
}

/// Removes what [`install`] put in place: the program (and an older copy set aside while
/// replacing it), then the folder if nothing else is in it. Other files there, and a runner
/// found elsewhere (chosen with Locate…, or on the `PATH`), are the user's and are left alone.
pub fn uninstall() -> Result<(), String> {
    let dir = install_dir().ok_or("can't find the GeoLibre install folder")?;
    let exe = dir.join(crate::runner::exe_name());
    if !exe.is_file() {
        return Err("the GeoLibre runner isn't installed".into());
    }
    std::fs::remove_file(&exe).map_err(|e| format!("{}: {e}", exe.display()))?;
    let _ = std::fs::remove_file(dir.join(format!("{}.old", crate::runner::exe_name())));
    // Fails, keeping the folder, when something else is in it.
    let _ = std::fs::remove_dir(&dir);
    Ok(())
}

fn unpack(bytes: &[u8], target: &str, into: &Path) -> Result<(), String> {
    if target.contains("windows") {
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(bytes)).map_err(|e| e.to_string())?;
        // `extract` keeps entries inside the folder (it rejects paths that escape it).
        zip.extract(into).map_err(|e| e.to_string())
    } else {
        let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(bytes));
        // `unpack` keeps entries inside the folder too.
        tar.unpack(into).map_err(|e| e.to_string())
    }
}

/// A file named `name` within `dir`, at most `depth` folders down.
fn find_file(dir: &Path, name: &str, depth: usize) -> Option<PathBuf> {
    let entries: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.filter_map(|e| e.ok().map(|e| e.path())).collect();
    if let Some(f) = entries.iter().find(|p| p.is_file() && p.file_name().is_some_and(|n| n == name)) {
        return Some(f.clone());
    }
    if depth == 0 {
        return None;
    }
    entries.iter().filter(|p| p.is_dir()).find_map(|d| find_file(d, name, depth - 1))
}

#[cfg(unix)]
fn make_executable(p: &Path) -> Result<(), String> {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).map_err(|e| format!("{}: {e}", p.display()))
}

#[cfg(not(unix))]
fn make_executable(_: &Path) -> Result<(), String> {
    Ok(())
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    /// A fresh folder for one test, removed afterwards.
    struct TempDir(PathBuf);
    impl TempDir {
        fn new(tag: &str) -> std::io::Result<TempDir> {
            let dir = std::env::temp_dir().join(format!("rustgis-geolibre-install-{tag}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&dir);
            std::fs::create_dir_all(&dir)?;
            Ok(TempDir(dir))
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    /// A stand-in runner at `path` that answers `version` with `line` (or fails, for `None`).
    fn fake(path: &Path, line: Option<&str>) -> std::io::Result<()> {
        let body = match line {
            Some(l) => format!("#!/bin/sh\n[ \"$1\" = version ] && echo '{l}' && exit 0\nexit 1\n"),
            None => "#!/bin/sh\nexit 1\n".to_string(),
        };
        std::fs::write(path, body)
    }

    /// A download from outside the supported range, or one that doesn't start, never replaces a
    /// working installed runner (#1405); a supported one does, without leaving the old copy.
    #[test]
    fn only_a_supported_download_replaces_the_installed_runner() {
        let tmp = TempDir::new("replace").unwrap();
        let dest = tmp.0.join(crate::runner::exe_name());
        fake(&dest, Some("geolibre-cli 1.8.0")).unwrap();
        make_executable(&dest).unwrap();
        let staged = tmp.0.join("staged");
        for (line, says) in [(Some("geolibre-cli 2.0.0"), "2.0.0"), (None, "doesn't start"), (Some("geolibre-cli soon"), "can't read")] {
            fake(&staged, line).unwrap();
            let e = put_in_place(&staged, &dest, "v1.8.0", &AtomicBool::new(false)).unwrap_err();
            assert!(e.contains("the downloaded v1.8.0 runner") && e.contains(says), "{e}");
            assert_eq!(crate::runner::version_of(&dest).as_deref(), Some("geolibre-cli 1.8.0"), "the installed runner is kept");
        }
        fake(&staged, Some("geolibre-cli 1.8.1")).unwrap();
        assert_eq!(put_in_place(&staged, &dest, "v1.8.1", &AtomicBool::new(true)).unwrap_err(), "GeoLibre installation cancelled");
        assert_eq!(crate::runner::version_of(&dest).as_deref(), Some("geolibre-cli 1.8.0"));
        assert!(staged.exists());
        assert_eq!(put_in_place(&staged, &dest, "v1.8.1", &AtomicBool::new(false)).unwrap(), dest);
        assert_eq!(crate::runner::version_of(&dest).as_deref(), Some("geolibre-cli 1.8.1"));
        assert!(!staged.exists() && !tmp.0.join(format!("{}.old", crate::runner::exe_name())).exists());
    }
}

#[cfg(test)]
mod release_tests {
    use super::*;

    /// The installer asks for the pinned release, never the latest one.
    #[test]
    fn the_installer_fetches_the_pinned_release() {
        let url = release_api_url();
        assert!(url.ends_with(&format!("/releases/tags/v{}", crate::runner::RELEASE)), "{url}");
        assert!(!url.contains("latest"));
    }
}
