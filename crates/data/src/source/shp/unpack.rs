//! Private folders a large zipped Shapefile is unpacked into once, to be read there in place.
//!
//! They live in `zip-shp` inside the index cache folder ([`index_dir`]), never the system
//! temporary folder, which is in memory on many Linux systems. Each carries an exclusively locked
//! `owner.lock`: dropping the last `ShpSource` read from it (once no layer or Undo step holds one)
//! releases the lock and deletes the folder. What an ended process left is removed at the next
//! start or unpack, under the cache folder's lock; a folder whose owner still runs is left alone.

use super::cache::{Flock, index_dir, index_fallback_dir, lease_file, try_directory_lock};
use std::fs::OpenOptions;
use std::io::{self, BufWriter, Read, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

const DIR_PREFIX: &str = "zip-shp-";
const OWNER_LOCK: &str = "owner.lock";
const OWNER_MARKER: &[u8] = b"RustGIS zip-shp workspace v1\n";
const SWEEP_CAP: usize = 4096;
const CHUNK_BYTES: usize = 64 << 10;
/// How often a folder another RustGIS holds is asked for again.
const LOCK_RETRY: std::time::Duration = std::time::Duration::from_millis(50);
/// The most the folder's unpacked copies may hold together; past it a zip is read as on main.
const CACHE_LIMIT: u64 = 8 << 30;

/// Unpacked size from which a zipped Shapefile read in place is unpacked to disk. Across
/// 105,000-record archives, reading from the archive was faster below about 32 MiB (485 ms
/// against 601 ms at 29.1 MiB) and unpacking faster above it (724 ms against 1,003 ms at 47.5 MiB).
pub const UNPACK_ABOVE: u64 = 32 << 20;

/// Why a zipped Shapefile wasn't unpacked.
pub(crate) enum UnpackError {
    /// No room, no usable folder, or a write failed: it is read from the archive instead.
    Fallback(String),
    /// The archive is damaged, a member fails its size or checksum, or it is past a limit.
    Archive(String),
    Cancelled,
}

/// A private folder of unpacked Shapefile parts and the lock that marks its owner as running.
/// The lock is declared first, so it is released before the folder is deleted (Windows needs it).
#[derive(Debug)]
pub struct UnpackWorkspace {
    _lock: Flock,
    dir: tempfile::TempDir,
}

impl UnpackWorkspace {
    pub(crate) fn path(&self) -> &Path {
        self.dir.path()
    }
}

/// Where unpacked copies go: `None` when the index cache is in the system temporary folder.
fn unpack_dir() -> Option<PathBuf> {
    let index = index_dir();
    (index != index_fallback_dir()).then(|| index.join("zip-shp"))
}

#[cfg(test)]
thread_local! {
    static TEST_LIMITS: std::cell::Cell<(u64, u64)> = const { std::cell::Cell::new((CACHE_LIMIT, u64::MAX)) };
}

/// Runs `run` with the folder's limit at `cache` bytes and writes failing past `write` bytes.
#[cfg(test)]
pub(crate) fn with_limits<T>(cache: u64, write: u64, run: impl FnOnce() -> T) -> T {
    struct Restore((u64, u64));
    impl Drop for Restore {
        fn drop(&mut self) {
            TEST_LIMITS.with(|cell| cell.set(self.0));
        }
    }
    let _restore = Restore(TEST_LIMITS.with(|cell| cell.replace((cache, write))));
    run()
}

fn cache_limit() -> u64 {
    #[cfg(test)]
    let limit = TEST_LIMITS.with(|cell| cell.get().0);
    #[cfg(not(test))]
    let limit = CACHE_LIMIT;
    limit
}

/// Fails a write past the test's limit ([`with_limits`]); the index written after the members is
/// past any limit set.
pub(super) fn check_write(written: u64) -> io::Result<()> {
    #[cfg(test)]
    if written > TEST_LIMITS.with(|cell| cell.get().1) {
        return Err(io::Error::new(io::ErrorKind::StorageFull, "disk full (test)"));
    }
    let _ = written;
    Ok(())
}

/// What the folders in `root` hold once those whose owner ended are removed.
struct Swept {
    removed: usize,
    /// Each live folder's bytes on disk or the bytes planned for it, the larger.
    held: u64,
    /// The planned bytes not on disk yet: still to be written by unpacks under way.
    coming: u64,
    /// Whether every folder was looked at, none past [`SWEEP_CAP`].
    complete: bool,
}

/// The bytes a folder was made for, from its name (`zip-shp-{bytes}-…`).
fn planned(name: &str) -> u64 {
    name.strip_prefix(DIR_PREFIX).and_then(|rest| rest.split_once('-')).and_then(|(n, _)| n.parse().ok()).unwrap_or(0)
}

/// Removes the folders in `root` whose owner ended: its lock free, or missing (an owner that
/// ended making it), whatever its marker holds. The caller holds the folder's lock, so no
/// creator is between making a folder and locking it. Cancel stops it between folders: what is
/// left goes at the next sweep.
fn sweep_locked(root: &Path) -> Swept {
    let mut swept = Swept { removed: 0, held: 0, coming: 0, complete: true };
    let Ok(entries) = std::fs::read_dir(root) else { return swept };
    // Never follow a link.
    let mut folders =
        entries.flatten().filter(|e| e.file_name().to_string_lossy().starts_with(DIR_PREFIX) && e.file_type().is_ok_and(|t| t.is_dir()));
    for entry in folders.by_ref().take(SWEEP_CAP) {
        if crate::progress::check().is_err() {
            swept.complete = false;
            return swept;
        }
        let name = entry.file_name().to_string_lossy().into_owned();
        let path = entry.path();
        let ended = match lease_file(&path.join(OWNER_LOCK), false) {
            Err(e) => e.kind() == io::ErrorKind::NotFound,
            Ok(lock) => lock.try_lock().is_ok(),
        };
        if ended && std::fs::remove_dir_all(&path).is_ok() {
            swept.removed += 1;
            continue;
        }
        let on_disk = std::fs::read_dir(&path)
            .map(|files| files.take(SWEEP_CAP).flatten().filter_map(|f| f.metadata().ok()).fold(0u64, |sum, m| sum.saturating_add(m.len())))
            .unwrap_or(0);
        let planned = planned(&name);
        swept.held = swept.held.saturating_add(on_disk.max(planned));
        swept.coming = swept.coming.saturating_add(planned.saturating_sub(on_disk));
    }
    swept.complete = folders.next().is_none();
    swept
}

/// Removes the unpacked copies an ended RustGIS left behind, never those of one still running.
/// For a start: it never waits on another RustGIS holding the folder, whose next unpack sweeps.
pub fn cleanup_abandoned() {
    if let Some(root) = unpack_dir() {
        let _ = cleanup_abandoned_in(&root);
    }
}

/// Removes what ended processes left in `root`, and says how many folders went: none, without
/// waiting, while another process holds the folder.
pub(crate) fn cleanup_abandoned_in(root: &Path) -> io::Result<usize> {
    if !root.exists() {
        return Ok(0);
    }
    Ok(try_directory_lock(root)?.map_or(0, |directory| sweep_locked(&directory.root).removed))
}

fn size_text(bytes: u64) -> String {
    if bytes >= 1 << 30 { format!("{:.1} GiB", bytes as f64 / f64::from(1u32 << 30)) } else { format!("{} MiB", bytes.div_ceil(1 << 20)) }
}

/// A new private, locked folder with room for `need` bytes on its disk and within the limit,
/// counting what unpacks under way still have to write. Its name carries `need`, so another
/// process's check counts it before its bytes are on disk.
pub(super) fn create_workspace(need: u64) -> Result<Arc<UnpackWorkspace>, UnpackError> {
    let fallback = UnpackError::Fallback;
    let root = unpack_dir().ok_or_else(|| fallback("the index cache folder is the system's temporary folder".to_string()))?;
    let unusable = |e: io::Error| fallback(format!("{} can't be used ({e})", root.display()));
    // Another RustGIS may hold the folder while it clears gigabytes: asked again, so Cancel ends
    // the wait.
    let mut waited = false;
    let directory = loop {
        crate::progress::check().map_err(|_| UnpackError::Cancelled)?;
        match try_directory_lock(&root).map_err(unusable)? {
            Some(directory) => break directory,
            None => {
                if !waited {
                    crate::progress::wait("Waiting for another unpack…");
                    waited = true;
                }
                std::thread::sleep(LOCK_RETRY);
            }
        }
    };
    let at = directory.root.display();
    let swept = sweep_locked(&directory.root);
    // Cancel stops the clearing between copies; the next unpack clears the rest.
    crate::progress::check().map_err(|_| UnpackError::Cancelled)?;
    // What the folders past the count hold is unknown: none is made beside them.
    if !swept.complete {
        return Err(fallback(format!("{at} holds more than {SWEEP_CAP} unpacked copies to count")));
    }
    if swept.held.saturating_add(need) > cache_limit() {
        return Err(fallback(format!(
            "the unpacked copies in {at} would hold {} of a limit of {}",
            size_text(swept.held.saturating_add(need)),
            size_text(cache_limit())
        )));
    }
    if let Some((free, total)) = crate::dirs::disk_space(&directory.root) {
        // Kept free: 5% of the disk, at least 256 MiB and at most 1 GiB.
        let spare = (256u64 << 20).max(total / 20).min(1 << 30);
        if need.saturating_add(swept.coming).saturating_add(spare) > free {
            return Err(fallback(format!("it needs {} in {at}, on a disk with {} free", size_text(need), size_text(free))));
        }
    }
    let failed = |e: io::Error| fallback(format!("{at} can't be written ({e})"));
    let mut builder = tempfile::Builder::new();
    let prefix = format!("{DIR_PREFIX}{need}-");
    builder.prefix(&prefix);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    let dir = builder.tempdir_in(&directory.root).map_err(failed)?;
    let mut lock = lease_file(&dir.path().join(OWNER_LOCK), true).map_err(failed)?;
    lock.try_lock().map_err(|e| failed(io::Error::other(e.to_string())))?;
    lock.write_all(OWNER_MARKER).and_then(|()| lock.flush()).map_err(failed)?;
    Ok(Arc::new(UnpackWorkspace { _lock: lock, dir }))
}

/// A zipped Shapefile's parts. They are written under fixed names: no name from the archive
/// becomes a path.
pub(crate) struct UnpackedParts<'a> {
    pub shp: &'a crate::zip::Entry,
    pub dbf: &'a crate::zip::Entry,
    pub shx: Option<&'a crate::zip::Entry>,
    pub prj: Option<&'a crate::zip::Entry>,
    pub cpg: Option<&'a crate::zip::Entry>,
}

/// The records the layer's index will hold: as many as the `.shx` lists when its header holds,
/// since the scan follows it; else (none, cut short, not one) as many as the `.shp` could hold, a
/// record taking 12 bytes at least, since the scan then reads it in file order.
fn index_records<S: crate::zip::Source + ?Sized>(archive: &S, parts: &UnpackedParts<'_>) -> u64 {
    let listed = parts.shx.and_then(|entry| {
        let mut header = [0u8; 100];
        crate::zip::Member::new(archive.reader(), entry.clone()).ok()?.read_exact(&mut header).ok()?;
        crate::sidecar::shx_records(&header, entry.size).ok()
    });
    listed.map_or(parts.shp.size.saturating_sub(100) / 12, u64::from)
}

/// Unpacks a zipped Shapefile's parts into a new private folder, with the zip's checks: each
/// member within `MAX_ENTRY` and the archive's remaining `budget`, its exact size and checksum,
/// and Cancel between chunks. On any failure the folder is removed before this returns.
pub(crate) fn unpack_shapefile<S: crate::zip::Source + ?Sized>(
    archive: &S,
    parts: &UnpackedParts<'_>,
    budget: &mut usize,
) -> Result<Arc<UnpackWorkspace>, UnpackError> {
    let entries = [("shp", Some(parts.shp)), ("dbf", Some(parts.dbf)), ("shx", parts.shx), ("prj", parts.prj), ("cpg", parts.cpg)];
    // Limits checked before any folder is made; `budget` changes only once it is unpacked.
    let mut room = *budget;
    let mut need = 0u64;
    for entry in entries.iter().filter_map(|(_, e)| *e) {
        crate::zip::expands_within(entry, &mut room).map_err(UnpackError::Archive)?;
        need = need.saturating_add(entry.size);
    }
    // The spatial index the layer builds next to it takes about 112 bytes a record.
    let need = need.saturating_add(index_records(archive, parts).saturating_mul(112).max(1 << 20));

    let workspace = create_workspace(need)?;
    let failed = |e: io::Error| UnpackError::Fallback(format!("writing the unpacked copy in {} failed ({e})", workspace.path().display()));
    let mut buf = vec![0u8; CHUNK_BYTES];
    let mut written = 0u64;
    for (ext, entry) in entries {
        let Some(entry) = entry else { continue };
        let mut member = crate::zip::Member::new(archive.reader(), entry.clone()).map_err(UnpackError::Archive)?;
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut out =
            BufWriter::with_capacity(4 * CHUNK_BYTES, opts.open(workspace.path().join("layer").with_extension(ext)).map_err(failed)?);
        loop {
            crate::progress::check().map_err(|_| UnpackError::Cancelled)?;
            match member.read(&mut buf) {
                Ok(0) => break,
                Ok(n) => {
                    written = written.saturating_add(n as u64);
                    check_write(written).and_then(|()| out.write_all(buf.get(..n).unwrap_or_default())).map_err(failed)?;
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(UnpackError::Archive(member.fault().map_or_else(|| format!("{}: {e}", entry.name), str::to_string))),
            }
        }
        out.flush().map_err(failed)?;
        member.finish().map_err(UnpackError::Archive)?;
    }
    *budget = room;
    Ok(workspace)
}
