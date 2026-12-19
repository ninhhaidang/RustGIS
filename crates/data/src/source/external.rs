//! What the providers that run another program (GDAL's `ogr2ogr`, DuckDB) share: finding the
//! program, running it with a time limit, and the cache folder their conversions are kept in.

use crate::Result;
use std::path::{Path, PathBuf};
use std::process::Command;

/// A program: in the folder `env` names, else on the `PATH`. Never one in a build that can't run
/// programs ([`crate::RUNS_PROGRAMS`]): a phone may have a file of that name, but can't start it.
pub(crate) fn program(env: &str, name: &str) -> Option<PathBuf> {
    if !crate::RUNS_PROGRAMS {
        return None;
    }
    let exe = if cfg!(windows) { format!("{name}.exe") } else { name.to_string() };
    let dirs: Vec<PathBuf> = std::env::var_os(env)
        .map(PathBuf::from)
        .into_iter()
        .chain(std::env::var_os("PATH").map(|p| std::env::split_paths(&p).collect::<Vec<_>>()).unwrap_or_default())
        .collect();
    // Only absolute folders: an empty or relative PATH entry would look in the current folder.
    dirs.into_iter().filter(|d| d.is_absolute()).map(|d| d.join(&exe)).find(|p| p.is_file())
}

/// A folder in the app's cache folder (or the one `env` names, used as is).
pub(crate) fn cache_dir(env: &str, sub: &str) -> Option<PathBuf> {
    if let Some(d) = std::env::var_os(env).filter(|d| !d.is_empty()) {
        return Some(PathBuf::from(d));
    }
    crate::dirs::cache_dir().map(|b| b.join(sub))
}

/// Whether a test that needs a program runs (`here`: it is installed). Where it isn't, the test is
/// skipped, unless the environment variable `require` is set, as in CI's job that installs the
/// programs: then the `Err` says what is missing, and the test fails instead of passing unrun.
pub(crate) fn test_runs(require: &str, what: &str, here: bool) -> std::result::Result<bool, String> {
    if here {
        Ok(true)
    } else if std::env::var_os(require).is_some_and(|v| !v.is_empty()) {
        Err(format!("{require} is set, but {what} wasn't found"))
    } else {
        Ok(false)
    }
}

const RELOAD_PREFIX: &str = "reload-";
const RELOAD_OWNER_MARKER: &[u8] = b"RustGIS reload workspace v1\n";

/// A private conversion directory and its live-owner lock. Close the lock before deleting the
/// directory (including on Windows); concrete readers retain this owner until their last read.
#[derive(Debug)]
pub struct ReloadWorkspace {
    _lock: std::fs::File,
    dir: tempfile::TempDir,
}

impl ReloadWorkspace {
    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// Whether a saved conversion belongs to a disposable workspace rather than a durable cache:
    /// in a folder named as a workspace that holds its owner lock, marked as one. A user's cache
    /// folder that only has such a name (`RUSTGIS_GDAL_CACHE=/data/reload-2024`) isn't one. A lock
    /// that is there but can't be opened or read is held by a live owner (Windows refuses reads of
    /// a locked range); one shorter than the marker isn't a workspace's.
    pub fn contains_file(path: &Path) -> bool {
        use std::io::Read;
        let Some(parent) = path.parent() else { return false };
        if !parent.file_name().is_some_and(|name| name.to_string_lossy().starts_with(RELOAD_PREFIX)) {
            return false;
        }
        let mut lock = match std::fs::File::open(parent.join("owner.lock")) {
            Ok(lock) => lock,
            Err(e) => return e.kind() != std::io::ErrorKind::NotFound,
        };
        let mut marker = [0; RELOAD_OWNER_MARKER.len()];
        match lock.read_exact(&mut marker) {
            Ok(()) => marker.as_slice() == RELOAD_OWNER_MARKER,
            Err(e) => e.kind() != std::io::ErrorKind::UnexpectedEof,
        }
    }
}

/// Reclaims a bounded number of crash-abandoned conversions before allocating a new workspace.
pub(crate) fn reload_workspace(cache: &Path) -> std::io::Result<std::sync::Arc<ReloadWorkspace>> {
    use std::io::{Read, Write};

    std::fs::create_dir_all(cache)?;
    if let Ok(entries) = std::fs::read_dir(cache) {
        for entry in entries.take(4096).flatten() {
            if !entry.file_name().to_string_lossy().starts_with(RELOAD_PREFIX) || !entry.file_type().is_ok_and(|kind| kind.is_dir()) {
                continue;
            }
            let path = entry.path();
            let age = entry.metadata().and_then(|m| m.modified()).ok().and_then(|t| t.elapsed().ok());
            // The creator installs owner.lock before locking it. A collector must not claim
            // that unlocked file during installation; an unknown age is not safe to reclaim.
            if !age.is_some_and(|age| age >= std::time::Duration::from_secs(60)) {
                continue;
            }
            let lock_path = path.join("owner.lock");
            let mut lock = match std::fs::File::options().read(true).write(true).open(&lock_path) {
                Ok(lock) => lock,
                Err(_) => continue,
            };
            // A matching name and age alone do not establish ownership in a shared cache.
            // Read through the same handle we will lock, before Windows locks prevent reads.
            let mut marker = [0; RELOAD_OWNER_MARKER.len()];
            if lock.read_exact(&mut marker).is_err() || marker.as_slice() != RELOAD_OWNER_MARKER {
                continue;
            }
            if lock.try_lock().is_ok() {
                // Windows cannot remove an open lock file. No writer claims an existing
                // workspace; once unlocked, only other collectors can race its removal.
                drop(lock);
                let _ = std::fs::remove_dir_all(path);
            }
        }
    }
    let dir = tempfile::Builder::new().prefix(RELOAD_PREFIX).tempdir_in(cache)?;
    let mut lock = std::fs::File::options().read(true).write(true).create_new(true).open(dir.path().join("owner.lock"))?;
    lock.try_lock().map_err(std::io::Error::other)?;
    lock.write_all(RELOAD_OWNER_MARKER)?;
    writeln!(lock, "{}", std::process::id())?;
    Ok(std::sync::Arc::new(ReloadWorkspace { _lock: lock, dir }))
}

/// Runs a program, reading its output as it comes (so a chatty one can't block on a full pipe) and
/// killing it if it runs past `timeout` or its run is cancelled ([`crate::progress`], which
/// [`crate::DataError`] reports as `Cancelled`). `what` names it in the timeout error. Each of its two
/// outputs keeps its first 64 MiB; the rest is read and dropped.
pub(crate) fn output(c: Command, timeout: std::time::Duration, what: &str) -> std::io::Result<std::process::Output> {
    output_with_budget(c, timeout, what, None)
}

/// Like [`output`], writing `input` to the program's standard input and then closing it: for what
/// mustn't be in its arguments, which every user of the machine can read while it runs (a query
/// can hold a signed address or a password) and which Linux limits to 128 KiB each. A thread
/// writes it, so a program that prints while it reads can't block on a full pipe; one that stops
/// reading early (an error) just ends the write.
#[cfg(not(windows))]
pub(crate) fn output_with_input(
    c: Command,
    timeout: std::time::Duration,
    what: &str,
    input: Vec<u8>,
) -> std::io::Result<std::process::Output> {
    run(c, timeout, what, None, Some(input))
}

/// Like [`output`], optionally monitoring the total file size in a private workspace. Scratch
/// files stay there too. This is checked every 50 ms, not an OS quota: writes can overshoot
/// between checks. On a limit, timeout or monitoring error the child is killed and reaped.
/// Error paths deliberately do not join the reader threads: a surviving grandchild can inherit
/// their pipe handles, and waiting for EOF would defeat the timeout. Such readers remain detached
/// until the inherited handles close. Normal completion still joins both readers.
pub(crate) fn output_with_budget(
    c: Command,
    timeout: std::time::Duration,
    what: &str,
    workspace: Option<(&Path, u64)>,
) -> std::io::Result<std::process::Output> {
    run(c, timeout, what, workspace, None)
}

use crate::process::PIPE_LIMIT;

fn run(
    mut c: Command,
    timeout: std::time::Duration,
    what: &str,
    workspace: Option<(&Path, u64)>,
    input: Option<Vec<u8>>,
) -> std::io::Result<std::process::Output> {
    if let Some((dir, max)) = workspace {
        check_workspace(dir, max, what)?;
        for key in ["CPL_TMPDIR", "TMPDIR", "TMP", "TEMP"] {
            c.env(key, dir);
        }
    }
    use std::io::Read;
    use std::process::Stdio;
    let stdin = if input.is_some() { Stdio::piped() } else { Stdio::null() };
    // With a custom working directory, a launch refusal may name that folder rather than the program.
    let launch_only = c.get_current_dir().is_none();
    let mut child = c.stdin(stdin).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().map_err(|error| {
        if launch_only && error.kind() == std::io::ErrorKind::NotFound {
            std::io::Error::new(error.kind(), crate::error::MissingProgram(error))
        } else if launch_only && error.kind() == std::io::ErrorKind::PermissionDenied {
            std::io::Error::new(
                error.kind(),
                crate::error::ProgramLaunchDenied {
                    program: Path::new(c.get_program())
                        .file_name()
                        .unwrap_or(std::ffi::OsStr::new("external program"))
                        .to_string_lossy()
                        .into_owned(),
                    source: error,
                },
            )
        } else {
            error
        }
    })?;
    // Never joined: a descendant holding the pipe without reading it mustn't hold the caller.
    if let (Some(bytes), Some(mut pipe)) = (input, child.stdin.take()) {
        let writer = std::thread::Builder::new().spawn(move || {
            use std::io::Write as _;
            // A program that exits before reading everything closes the pipe: nothing to report.
            let _ = pipe.write_all(&bytes);
        });
        // No thread to write with: the program is stopped rather than run with part of its input.
        if let Err(e) = writer {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    }
    // Keeps the first `PIPE_LIMIT` bytes of each, so a program that prints without end can't
    // fill the memory, and can't block on a full pipe either.
    let drain =
        |p: Option<Box<dyn Read + Send>>| crate::process::drain_bounded(p.unwrap_or_else(|| Box::new(std::io::empty())), PIPE_LIMIT);
    let out = drain(child.stdout.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    let err = drain(child.stderr.take().map(|p| Box::new(p) as Box<dyn Read + Send>));
    // No thread to read its output with: the program is stopped, as without one to write with.
    let (out, err) = match (out, err) {
        (Ok(out), Ok(err)) => (out, err),
        (Err(e), _) | (_, Err(e)) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let start = std::time::Instant::now();
    let status = loop {
        if let Some((dir, max)) = workspace
            && let Err(e) = check_workspace(dir, max, what)
        {
            break Err(e);
        }
        // Cancel: the program is killed below, as for a timeout, and the run ends as cancelled.
        if let Err(e) = crate::progress::check() {
            break Err(std::io::Error::other(e));
        }
        match child.try_wait() {
            Ok(Some(st)) => {
                // The child can finish writing between the scan and try_wait.
                break workspace.map_or(Ok(st), |(dir, max)| check_workspace(dir, max, what).map(|()| st));
            }
            Ok(None) => {}
            Err(e) => break Err(e),
        }
        if start.elapsed() > timeout {
            break Err(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                format!("{what} ran for more than {} minutes", timeout.as_secs() / 60),
            ));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    };
    let status = match status {
        Ok(status) => status,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            // Do not wait for EOF on error: killing the direct child need not close inherited
            // pipe handles in its descendants. Preserve a prompt return from the timeout/limit.
            return Err(e);
        }
    };
    // A reader that stopped without an answer leaves nothing to trust: an error, not an empty one.
    let unread = |pipe: &str| std::io::Error::other(format!("{what}'s {pipe} couldn't be read"));
    let (stdout, out_cut) = out.join().map_err(|_| unread("output"))?;
    let (stderr, err_cut) = err.join().map_err(|_| unread("messages"))?;
    // Its output is parsed: a part of it is no answer. Its messages are only shown: cut, and said.
    if out_cut {
        return Err(std::io::Error::other(format!(
            "{what}'s output couldn't be read to the end, or it printed more than {PIPE_LIMIT} bytes: narrow the request first (a smaller extent, a row limit or a filter)"
        )));
    }
    let stderr = crate::process::marked_cut(stderr, err_cut, PIPE_LIMIT);
    Ok(std::process::Output { status, stdout, stderr })
}

/// Counts files without following symlinks, including nested GDAL scratch directories. Bound
/// traversal too, so a malformed workspace can't keep the process monitor busy indefinitely.
fn check_workspace(dir: &Path, max: u64, what: &str) -> std::io::Result<()> {
    fn scan(dir: &Path, depth: usize, left: &mut usize, size: &mut u64, max: u64) -> std::io::Result<bool> {
        if depth > 16 {
            return Err(std::io::Error::other("temporary workspace is nested too deeply"));
        }
        let entries = match std::fs::read_dir(dir) {
            Ok(entries) => entries,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound && depth > 0 => return Ok(false),
            Err(e) => return Err(e),
        };
        for entry in entries {
            if *left == 0 {
                return Err(std::io::Error::other("too many files in temporary workspace"));
            }
            *left -= 1;
            let entry = entry?;
            let meta = match entry.metadata() {
                Ok(meta) => meta,
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            };
            if meta.is_file() {
                *size = size.saturating_add(meta.len());
                if *size > max {
                    return Ok(true);
                }
            } else if meta.is_dir() && scan(&entry.path(), depth + 1, left, size, max)? {
                return Ok(true);
            }
        }
        Ok(false)
    }
    if scan(dir, 0, &mut 4096, &mut 0, max)? {
        return Err(std::io::Error::other(format!("{what}: temporary workspace exceeds its {max}-byte limit; conversion stopped")));
    }
    Ok(())
}

/// A file's size and modification time; for a folder (a File Geodatabase), those of its files,
/// so an edit inside it is noticed.
pub(crate) fn stamp(p: &Path) -> Result<(u64, u128)> {
    let m = std::fs::metadata(p)?;
    let t = |m: &std::fs::Metadata| {
        m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map(|d| d.as_nanos()).unwrap_or(0)
    };
    if !m.is_dir() {
        return Ok((m.len(), t(&m)));
    }
    let (mut len, mut newest) = (0u64, t(&m));
    for e in std::fs::read_dir(p)?.flatten().take(100_000) {
        if let Ok(em) = e.metadata() {
            len = len.saturating_add(em.len());
            newest = newest.max(t(&em));
        }
    }
    Ok((len, newest))
}

/// A 64-bit FNV-1a hash: stable across Rust releases, unlike `DefaultHasher`.
pub(crate) fn fnv1a(b: &[u8]) -> u64 {
    b.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, &x| (h ^ u64::from(x)).wrapping_mul(0x0000_0100_0000_01b3))
}

/// Marks a cache file as used now, so pruning removes what isn't used rather than what is old.
pub(crate) fn touch(p: &Path) {
    if let Ok(f) = std::fs::File::options().write(true).open(p) {
        let _ = f.set_modified(std::time::SystemTime::now());
    }
}

/// A file removed when dropped (unless taken out first).
pub(crate) struct TempFile(pub(crate) Option<PathBuf>);

impl Drop for TempFile {
    fn drop(&mut self) {
        if let Some(p) = &self.0 {
            let _ = std::fs::remove_file(p);
        }
    }
}

/// Removes the files in `dir` that `ours` claims and that weren't used for `keep` (best effort).
/// Nothing else the folder holds is touched.
pub(crate) fn prune(dir: &Path, ours: fn(&str) -> bool, keep: std::time::Duration) {
    let Ok(entries) = std::fs::read_dir(dir) else { return };
    let now = std::time::SystemTime::now();
    for e in entries.flatten().take(100_000) {
        if !e.file_name().to_str().is_some_and(ours) || !e.file_type().is_ok_and(|t| t.is_file()) {
            continue;
        }
        let old = e.metadata().ok().and_then(|m| m.modified().ok()).and_then(|t| now.duration_since(t).ok()).is_some_and(|age| age > keep);
        if old {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn age_directory(path: &Path, seconds: u64) {
        let mut options = std::fs::File::options();
        options.read(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            options.access_mode(0x0100).custom_flags(0x0200_0000); // FILE_WRITE_ATTRIBUTES, FILE_FLAG_BACKUP_SEMANTICS.
        }
        options
            .open(path)
            .unwrap()
            .set_times(std::fs::FileTimes::new().set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(seconds)))
            .unwrap();
    }

    /// Exercise the real launch path and the public typed/string adapters without PATH edits.
    #[test]
    fn missing_launch_has_a_code_but_missing_files_keep_their_own_cause() {
        use crate::{DataError, error::ErrorCode};
        let dir = tempfile::tempdir().unwrap();
        let absent = dir.path().join("absent-program");
        let error = output(Command::new(&absent), std::time::Duration::from_secs(10), "test program").unwrap_err();
        let legacy = format!("i/o: {error}");
        let error = DataError::from(error);
        assert_eq!(error.to_string(), legacy);
        assert_eq!(error.code(), Some(ErrorCode::MissingProgram));
        assert_eq!(ErrorCode::from_message(&error.with_context("GDAL")), Some(ErrorCode::MissingProgram));
        assert_eq!(ErrorCode::from_message(&error.to_string()), None);

        let file = DataError::from(std::fs::read(&absent).unwrap_err());
        assert_eq!(file.code(), Some(ErrorCode::FileNotFound));
        let mut command = Command::new(&absent);
        command.current_dir(&absent);
        let ambiguous = DataError::from(output(command, std::time::Duration::from_secs(10), "test").unwrap_err());
        // A missing working directory may be what was not found: never call it a missing program.
        assert_ne!(ambiguous.code(), Some(ErrorCode::MissingProgram));
        // Unix reports it as NotFound; Windows as an invalid directory name, which has no code.
        #[cfg(unix)]
        assert_eq!(ambiguous.code(), Some(ErrorCode::FileNotFound));
        let legacy = DataError::Format("GDAL: missing program".into());
        assert_eq!(legacy.code(), None);
        assert_eq!(ErrorCode::from_message(&legacy.with_context("test")), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_started_program_can_succeed_or_fail_without_a_missing_program_code() {
        for status in [0, 7] {
            let mut command = Command::new("/bin/sh");
            command.args(["-c", &format!("exit {status}")]);
            let result = output(command, std::time::Duration::from_secs(10), "test").unwrap();
            assert_eq!(result.status.code(), Some(status));
        }
        let dir = tempfile::tempdir().unwrap();
        let program = dir.path().join("not-executable");
        std::fs::write(&program, "exit 0").unwrap();
        let error = crate::DataError::from(output(Command::new(program), std::time::Duration::from_secs(10), "test").unwrap_err());
        let said = error.to_string();
        let code = error.code().map(|code| code.spec().id);
        let redacted = error.redact_secret("not-executable");
        assert_eq!(
            (code, redacted.code().map(|code| code.spec().id), said.contains("not-executable"), said.contains("file or folder")),
            (Some("error.program-launch-denied"), Some("error.program-launch-denied"), true, false)
        );
        assert!(!redacted.to_string().contains("not-executable"));
        assert!(!said.contains(&dir.path().display().to_string()), "{said}");
    }

    /// A durable cache folder that is only named as a workspace keeps its conversions; a real
    /// workspace's are disposable.
    #[test]
    fn only_a_real_workspace_contains_its_files() {
        let cache = tempfile::tempdir().unwrap();
        let durable = cache.path().join("reload-2024");
        std::fs::create_dir_all(&durable).unwrap();
        assert!(!ReloadWorkspace::contains_file(&durable.join("layer.fgb")));
        std::fs::write(durable.join("owner.lock"), b"something else").unwrap();
        assert!(!ReloadWorkspace::contains_file(&durable.join("layer.fgb")));
        let workspace = reload_workspace(cache.path()).unwrap();
        assert!(ReloadWorkspace::contains_file(&workspace.path().join("layer.fgb")));
        assert!(!ReloadWorkspace::contains_file(&cache.path().join("layer.fgb")));
    }

    #[test]
    fn reload_collection_preserves_a_new_unlocked_owner_lock_then_reclaims_it_after_grace() {
        let cache = tempfile::tempdir().unwrap();
        let abandoned = cache.path().join("reload-installing");
        std::fs::create_dir(&abandoned).unwrap();
        std::fs::write(abandoned.join("owner.lock"), RELOAD_OWNER_MARKER).unwrap();
        std::fs::write(abandoned.join("converted.fgb"), b"saved conversion").unwrap();
        let fresh = reload_workspace(cache.path()).unwrap();
        assert!(abandoned.exists(), "the creator has 60 seconds to lock its newly installed lock file");
        age_directory(&abandoned, 61);
        let next = reload_workspace(cache.path()).unwrap();
        assert!(!abandoned.exists(), "an old unlocked workspace is crash-abandoned");
        assert!(fresh.path().exists() && next.path().exists(), "live owners remain untouched");
    }

    #[test]
    fn reload_collection_keeps_old_unlocked_foreign_owner_locks_intact() {
        let cache = tempfile::tempdir().unwrap();
        let foreign = cache.path().join("reload-foreign");
        std::fs::create_dir(&foreign).unwrap();
        let lock_path = foreign.join("owner.lock");
        std::fs::write(&lock_path, b"another application's workspace\n").unwrap();
        let contents = foreign.join("not-rustgis.txt");
        std::fs::write(&contents, b"unrelated data").unwrap();
        age_directory(&foreign, 3601);

        let live = reload_workspace(cache.path()).unwrap();

        assert_eq!(std::fs::read(contents).unwrap(), b"unrelated data");
        assert_eq!(std::fs::read(lock_path).unwrap(), b"another application's workspace\n");
        // Read through the owner's own handle: on Windows its lock blocks reads through any other.
        let mut marker = Vec::new();
        let mut lock = &live._lock;
        std::io::Seek::seek(&mut lock, std::io::SeekFrom::Start(0)).unwrap();
        std::io::Read::read_to_end(&mut lock, &mut marker).unwrap();
        assert!(marker.starts_with(RELOAD_OWNER_MARKER));
        assert_eq!(&marker[RELOAD_OWNER_MARKER.len()..], format!("{}\n", std::process::id()).as_bytes());
    }

    #[test]
    fn reload_collection_keeps_old_lockless_directories_intact_and_locked_workspaces() {
        let cache = tempfile::tempdir().unwrap();
        let missing = cache.path().join("reload-no-lock");
        std::fs::create_dir(&missing).unwrap();
        let contents = missing.join("not-rustgis.txt");
        std::fs::write(&contents, b"unrelated data").unwrap();
        age_directory(&missing, 61);
        let live = reload_workspace(cache.path()).unwrap();
        assert_eq!(std::fs::read(&contents).unwrap(), b"unrelated data");
        assert!(!missing.join("owner.lock").exists(), "a collector must not claim an unowned directory");
        age_directory(live.path(), 3601);
        age_directory(&missing, 3601);
        let _next = reload_workspace(cache.path()).unwrap();
        assert_eq!(std::fs::read(&contents).unwrap(), b"unrelated data", "age does not establish RustGIS ownership");
        assert!(!missing.join("owner.lock").exists(), "old lockless directories must remain untouched");
        assert!(live.path().exists(), "even an old workspace belongs to its locked owner");
    }

    #[test]
    fn workspace_budget_counts_source_output_and_nested_scratch() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("source.jp2"), [0; 64]).unwrap();
        std::fs::write(dir.path().join("output.tif"), [0; 32]).unwrap();
        let scratch = dir.path().join("scratch");
        std::fs::create_dir(&scratch).unwrap();
        let overview = scratch.join("overview.tmp");
        std::fs::write(&overview, [0; 32]).unwrap();
        assert!(check_workspace(dir.path(), 128, "GDAL").is_ok(), "the exact limit is allowed");
        std::fs::write(&overview, [0; 33]).unwrap();
        assert!(check_workspace(dir.path(), 128, "GDAL").is_err(), "scratch counts towards the aggregate limit");
    }

    #[test]
    fn workspace_budget_stops_child_and_cleans_up() {
        const WORKER: &str = "RUSTGIS_WORKSPACE_BUDGET_WORKER";
        if let Some(root) = std::env::var_os(WORKER) {
            let root = PathBuf::from(root);
            let work = root.join("work");
            let alive = std::fs::File::create(root.join("alive.lock")).unwrap();
            alive.lock().unwrap();
            for key in ["CPL_TMPDIR", "TMPDIR", "TMP", "TEMP"] {
                assert_eq!(std::env::var_os(key).as_deref(), Some(work.as_os_str()));
            }
            let scratch = work.join("scratch");
            std::fs::create_dir(&scratch).unwrap();
            std::fs::write(scratch.join("overview.tmp"), [0; 129]).unwrap();
            // Hold the lock until normal completion; killing/reaping must release it.
            std::thread::sleep(std::time::Duration::from_secs(3)); // test-wait: keep the child lock held until the budget check kills it
            std::fs::write(root.join("finished"), b"conversion was allowed to finish").unwrap();
            drop(alive);
            return;
        }
        let dir = tempfile::tempdir().unwrap();
        let work = dir.path().join("work");
        std::fs::create_dir(&work).unwrap();
        std::fs::write(work.join("source.jp2"), [0; 64]).unwrap();
        std::fs::write(work.join("output.tmp.tif"), [0; 64]).unwrap();
        let mut c = Command::new(std::env::current_exe().unwrap());
        c.args(["--exact", "source::external::tests::workspace_budget_stops_child_and_cleans_up", "--nocapture"]).env(WORKER, dir.path());
        let e = output_with_budget(c, std::time::Duration::from_secs(10), "GDAL", Some((&work, 256))).unwrap_err();
        assert!(e.to_string().contains("temporary workspace exceeds its 256-byte limit"), "{e}");
        assert!(!dir.path().join("finished").exists(), "oversized conversion was stopped before finishing");
        let alive = std::fs::File::open(dir.path().join("alive.lock")).unwrap();
        assert!(alive.try_lock().is_ok(), "the oversized writer must no longer hold its file lock");
        drop(alive);
        let path = dir.path().to_path_buf();
        drop(dir);
        assert!(!path.exists(), "the source, output and scratch are removed after stopping the child");
    }

    /// Input larger than a pipe holds reaches a program that prints it back as it reads (no
    /// deadlock), and a program that stops reading early just ends the write.
    #[cfg(unix)]
    #[test]
    fn input_goes_through_the_programs_standard_input() {
        let input: Vec<u8> = (0..4 << 20).map(|i| (i % 251) as u8).collect();
        let out = output_with_input(Command::new("cat"), std::time::Duration::from_secs(60), "cat", input.clone()).unwrap();
        assert!(out.status.success());
        assert!(out.stdout == input, "the whole input, in order");
        let out = output_with_input(Command::new("true"), std::time::Duration::from_secs(60), "true", input).unwrap();
        assert!(out.status.success());
    }

    #[cfg(unix)]
    #[test]
    #[expect(clippy::disallowed_methods, reason = "a thread the system refuses fails the test, as it should")]
    fn timeout_returns_while_a_grandchild_holds_the_pipes() {
        use std::time::{Duration, Instant};
        for budgeted in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let ready = dir.path().join("ready");
            let release = dir.path().join("release");
            let finished = dir.path().join("finished");
            let mut c = Command::new("/bin/sh");
            // The grandchild retains both pipes until released. Its fallback bounds its
            // lifetime even if the test fails before releasing it.
            c.args(["-c", "(echo ready > \"$1\"; i=0; while [ ! -e \"$2\" ] && [ \"$i\" -lt 500 ]; do sleep 0.01; i=$((i+1)); done; echo done > \"$3\") & wait", "pipe-holder"])
                .arg(&ready).arg(&release).arg(&finished);
            let work = dir.path().to_path_buf();
            let (tx, rx) = std::sync::mpsc::channel();
            let runner = std::thread::spawn(move || {
                let workspace = budgeted.then_some((work.as_path(), 1024));
                let result = output_with_budget(c, Duration::from_millis(250), "pipe-holder", workspace);
                let _ = tx.send(result);
            });
            let start = Instant::now();
            while !ready.exists() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(10)); // test-wait: legacy polling for the grandchild readiness marker
            }
            let result = rx.recv_timeout(Duration::from_secs(5));
            let held_pipes = ready.exists() && !finished.exists();
            // Release before asserting, so the failing-before case also cleans up.
            std::fs::write(&release, b"release inherited pipes").unwrap();
            runner.join().unwrap();
            let start = Instant::now();
            while !finished.exists() && start.elapsed() < Duration::from_secs(5) {
                std::thread::sleep(Duration::from_millis(10)); // test-wait: legacy polling for the grandchild completion marker
            }
            assert!(finished.exists(), "the pipe-holder must finish after release");
            assert!(held_pipes, "the grandchild must retain its pipes until explicitly released");
            let e = result.expect("timeout must return without waiting for the grandchild").unwrap_err();
            assert_eq!(e.kind(), std::io::ErrorKind::TimedOut, "{e}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn workspace_budget_does_not_follow_symlinks() {
        let dir = tempfile::tempdir().unwrap();
        let outside = tempfile::tempdir().unwrap();
        std::fs::write(outside.path().join("unrelated"), [0; 129]).unwrap();
        std::os::unix::fs::symlink(outside.path(), dir.path().join("link")).unwrap();
        assert!(check_workspace(dir.path(), 0, "GDAL").is_ok());
    }

    /// Cancel ends the program at the next 50 ms look, not at the timeout, and says so as `Cancelled`.
    #[cfg(unix)]
    #[test]
    fn a_cancelled_run_kills_the_program() {
        use crate::progress::{self, tests::Counted};
        use std::sync::{Arc, atomic::Ordering};
        for budgeted in [false, true] {
            let dir = tempfile::tempdir().unwrap();
            let probe = Arc::new(Counted { after_checks: Some(3), ..Default::default() });
            let _guard = progress::install(Some(probe.clone()));
            let mut c = Command::new("sleep");
            c.arg("60");
            let start = std::time::Instant::now();
            let workspace = budgeted.then_some((dir.path(), 1024));
            let e = output_with_budget(c, std::time::Duration::from_secs(120), "sleep", workspace).unwrap_err();
            assert!(matches!(crate::DataError::from(e), crate::DataError::Cancelled));
            assert!(start.elapsed() < std::time::Duration::from_secs(10), "the program was killed when cancelled, not at its timeout");
            assert!(probe.checks.load(Ordering::Relaxed) >= 4, "the loop asked at each poll");
        }
        let out = output(Command::new("true"), std::time::Duration::from_secs(60), "true").unwrap();
        assert!(out.status.success(), "without a probe a program only runs");
    }

    /// A program that prints more than the limit still finishes (its pipes are read to the end):
    /// output past it is an error, not a shorter answer; messages past it keep their start and
    /// say they were cut.
    #[cfg(unix)]
    #[test]
    fn output_past_the_limit_is_refused_and_the_program_finishes() {
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "head -c 100000000 /dev/zero; head -c 70000000 /dev/zero >&2; echo done >&2"]);
        let e = output(c, std::time::Duration::from_secs(120), "printer").unwrap_err();
        assert!(
            e.to_string().contains(&format!("printer's output couldn't be read to the end, or it printed more than {PIPE_LIMIT} bytes")),
            "{e}"
        );
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "echo small; head -c 70000000 /dev/zero >&2"]);
        let out = output(c, std::time::Duration::from_secs(120), "printer").unwrap();
        assert!(out.status.success());
        assert_eq!(out.stdout, b"small\n");
        assert_eq!(out.stderr.len() as u64, PIPE_LIMIT, "the limit is per pipe");
        assert!(out.stderr.ends_with(crate::process::CUT));
        let mut c = Command::new("/bin/sh");
        c.args(["-c", "echo small; echo oops >&2"]);
        let out = output(c, std::time::Duration::from_secs(60), "printer").unwrap();
        assert_eq!((out.stdout.as_slice(), out.stderr.as_slice()), (&b"small\n"[..], &b"oops\n"[..]));
    }
}
