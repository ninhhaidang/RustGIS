//! Files a run may not open: RustGIS's own settings, data and plugin folders (#4005).
//!
//! An agent's file operation at Full or Project folder access runs without approval when none of
//! the files it names is in those folders. That is checked when the call is admitted; the files
//! are opened later, by path, following links. The engine installs a [`Guard`] for such a run, and
//! the readers that open by path ([`check`]) check each of those files again just before opening
//! it, refusing one that is then in, or links into, one of the folders, in the admission's words.
//! It installs one too for a run the user approved, or remembered, at a level where every file
//! asks, for the files that were outside those folders then (#4128).
//! A run Project folder access admitted also keeps its files to that folder ([`Guard::inside`]):
//! each is refused as it is opened if it is then a link, hidden, hard-linked, not a regular file,
//! or no longer in the folder.
//! Other files the run opens (RustGIS's own results and unpacked packages) aren't checked.

use std::cell::RefCell;
use std::collections::HashSet;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

/// The files a run checks as it opens them, the folders it checks them against, and what its
/// caller may do instead.
#[derive(Clone, Debug)]
pub struct Guard {
    roots: Arc<[PathBuf]>,
    bound: Arc<[PathBuf]>,
    yourself: Arc<str>,
    /// The folder Project folder access admitted the files in (resolved), when it did.
    inside: Option<Arc<Path>>,
    /// The file in one of the folders the user approved, when there is one.
    approved: Option<Arc<Approved>>,
}

/// A file in, or linked into, a guarded folder that the user approved by name ([`Guard::approving`]).
#[derive(Debug)]
struct Approved {
    /// As the call names it (absolute).
    named: PathBuf,
    /// Where it led when it was approved.
    real: PathBuf,
    /// The files its reader opens with it, whatever their names (absolute).
    parts: HashSet<PathBuf>,
    /// The other files the run reads (an export's sources), as they are called (absolute) and where
    /// they lead: neither they nor their parts are covered, even those named as a part of `named`
    /// would be.
    others: Vec<PathBuf>,
}

impl Approved {
    /// Whether the approval covers `path`: the file approved, while it leads where it did then; for a
    /// folder (a grid's), any file directly in it, one made since included, as the folder is what the
    /// user was asked about, but none in a folder below it nor one that leads elsewhere; or a part of it that leads into the folder it led to, or one
    /// below it. A part is beside the file, or beside where it led, named after it, and leads to what
    /// is named the same after the file it was approved as (`towns.dbf` to `cities.dbf`); or it is
    /// one of `parts`, under its own name. A part's name that leads to some other file isn't covered.
    fn covers(&self, path: &Path) -> bool {
        let Ok(absolute) = std::path::absolute(path) else { return false };
        let Some(place) = resolved(&absolute) else { return false };
        let real = &self.real;
        if absolute == self.named {
            return place == *real;
        }
        let beside = |path: &Path, file: &Path| path.parent() == file.parent();
        let of_other = |path: &Path, other: &Path| path == other || (beside(path, other) && part_of(path, other).is_some());
        if self.others.iter().any(|other| of_other(&absolute, other) || of_other(&place, other)) {
            return false;
        }
        let named_alike = || {
            (beside(&absolute, &self.named) || beside(&absolute, real))
                && part_of(&absolute, &self.named)
                    .or_else(|| part_of(&absolute, real))
                    .is_some_and(|part| part_of(&place, real) == Some(part))
        };
        let listed = || absolute.file_name() == place.file_name() && self.parts.contains(&absolute);
        place == *real
            || place.parent() == Some(real)
            || (real.parent().is_some_and(|folder| place.starts_with(folder)) && (named_alike() || listed()))
    }
}

/// Which part of a file another is, told by their names in any case.
#[derive(Debug, PartialEq)]
enum Part {
    /// What SQLite adds to a database's name; nothing for the file itself.
    Added(String),
    /// What it has after the file's stem, from the dot on: a raster's sidecar, a Shapefile's part.
    Extension(String),
}

/// The part of `file` that `path` is named as, if it is. One named as `file` is but for the case is
/// no part of it: where the two aren't one file, it is another.
fn part_of(path: &Path, file: &Path) -> Option<Part> {
    let folded = |name: &std::ffi::OsStr| name.to_string_lossy().chars().flat_map(char::to_lowercase).collect::<String>();
    let (name, whole, stem) = (folded(path.file_name()?), folded(file.file_name()?), folded(file.file_stem()?));
    if name == whole {
        return (path.file_name() == file.file_name()).then(|| Part::Added(String::new()));
    }
    if let Some(rest) = name.strip_prefix(&whole).filter(|rest| SQLITE_COMPANIONS.contains(rest)) {
        return Some(Part::Added(rest.to_string()));
    }
    name.strip_prefix(&stem).filter(|rest| rest.starts_with('.')).map(|rest| Part::Extension(rest.to_string()))
}

impl Guard {
    /// `roots` as the admission resolved them; `bound`, the files the admission checked against
    /// them; `yourself`, the caller's way out ("run it yourself in RustGIS"), ending the refusal.
    pub fn new(roots: Vec<PathBuf>, bound: &[PathBuf], yourself: &str) -> Self {
        let bound = bound.iter().filter_map(|path| std::path::absolute(path).ok()).collect();
        Self { roots: roots.into(), bound, yourself: yourself.into(), inside: None, approved: None }
    }

    /// The same guard, also keeping its files to `folder` (resolved, as Project folder access
    /// admitted them there): each file it binds, as it is opened, is a regular, visible file
    /// with no other hard link, not a link itself, in `folder` or a visible folder below it. One
    /// that isn't there passes, so opening it says so. An admission checked the same, but a file
    /// can be swapped for a link after it, or made after it beside one bound.
    pub fn inside(mut self, folder: PathBuf) -> Self {
        self.inside = Some(folder.into());
        self
    }

    /// The same guard, letting through the file `named`, which is in one of the folders and which the
    /// user is asked about by that name, where it leads now; and its own parts there, `parts` being
    /// those its reader opens that may not be named after it. `others` are the other files the run
    /// reads, which aren't let through (`named` itself and its database's companions among them
    /// are). Nor is any the run opens besides, such as a part that is a link to one of the app's
    /// settings: the user wasn't told of it (#5119). Where `named` leads can't be told (a dangling
    /// link), nothing is let through.
    pub fn approving(mut self, named: &Path, parts: &[PathBuf], others: &[PathBuf]) -> Self {
        let leads = resolved(named);
        // In the same case, as the admission lists them.
        let added = |other: &Path, file: &Path| {
            let rest = other.as_os_str().as_encoded_bytes().strip_prefix(file.as_os_str().as_encoded_bytes());
            rest.is_some_and(|rest| rest.is_empty() || SQLITE_COMPANIONS.iter().any(|companion| rest == companion.as_bytes()))
        };
        let its_own = |other: &PathBuf| added(other, named) || leads.as_deref().is_some_and(|real| added(other, real));
        // (A source that leads nowhere has no parts to keep out, and is refused itself.)
        let others = others
            .iter()
            .filter(|other| !its_own(other))
            .filter_map(|other| std::path::absolute(other).ok())
            .flat_map(|other| resolved(&other).into_iter().chain([other]))
            .collect();
        let parts = parts.iter().filter_map(|part| std::path::absolute(part).ok()).collect();
        self.approved = std::path::absolute(named)
            .ok()
            .and_then(|named| Some((resolved(&named)?, named)))
            .map(|(real, named)| Arc::new(Approved { named, real, parts, others }));
        self
    }

    /// The same guard, letting through what `other` does by the user's approval ([`Self::approving`]).
    pub fn approving_as(mut self, other: &Self) -> Self {
        self.approved = other.approved.clone();
        self
    }

    /// The folder this guard keeps its files to, when [`Self::inside`] was set.
    pub fn inside_folder(&self) -> Option<&Path> {
        self.inside.as_deref()
    }

    /// Whether `path` (absolute) is one of its files, or is in a folder it binds, or is in the same folder as one and named
    /// after it, in any case: its name, or its stem and a dot (a raster's sidecars, a Shapefile's
    /// other parts). Those are opened under the spelling their reader makes, which needn't be the
    /// one bound, and may be made after the admission: they are checked as the file is.
    fn binds(&self, path: &Path) -> bool {
        let folded = |name: &std::ffi::OsStr| name.to_string_lossy().chars().flat_map(char::to_lowercase).collect::<String>();
        self.bound.iter().any(|bound| {
            bound.as_path() == path
                // A folder bound (a grid's, which opens a file of its own for each part) binds the files in it.
                || (path.parent() == Some(bound.as_path()) && bound.is_dir())
                || (bound.parent() == path.parent()
                    && path.file_name().zip(bound.file_name()).zip(bound.file_stem()).is_some_and(|((name, own), stem)| {
                        let name = folded(name);
                        name == folded(own) || name.starts_with(&format!("{}.", folded(stem)))
                    }))
        })
    }
}

thread_local! { static GUARD: RefCell<Option<Guard>> = const { RefCell::new(None) }; }

/// The guard of the run on this thread, to carry to a thread it starts ([`with_guard`]).
pub fn current() -> Option<Guard> {
    GUARD.with(|g| g.borrow().clone())
}

/// Runs `f` with `guard` in place of this thread's, and restores the one before on every return
/// and unwind. `None` runs `f` without one: each admitted operation is checked by its own guard.
pub fn with_guard<T>(guard: Option<Guard>, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<Guard>);
    impl Drop for Restore {
        fn drop(&mut self) {
            GUARD.with(|g| *g.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(GUARD.with(|g| g.replace(guard)));
    f()
}

/// Refuses `path` when this thread's run has a guard, the path is one of the files it binds (or is
/// named after one, beside it: [`Guard::binds`]), and it is in, or links into, one of its folders,
/// or can't be resolved to tell (a dangling link, a folder that can't be read). Without a guard,
/// and for any other file, every path passes.
pub fn check(path: &Path) -> std::io::Result<()> {
    match NAMED_BY.with(|n| n.borrow().clone()) {
        Some(list) => check_for(path, &list),
        None => check_for(path, path),
    }
}

thread_local! {
    /// The list whose files are being read on this thread: a file beside one of its tiles (its world
    /// file, its sidecars) is refused as the list would be, not as its own name is.
    static NAMED_BY: RefCell<Option<std::path::PathBuf>> = const { RefCell::new(None) };
}

/// Runs `f` with every [`check`] on this thread made as if the file were named by `list`: what a
/// tile of a list reads beside it is bound by the list's guard, though the guard binds only the
/// list. The limit ends with `f`, panic or not.
pub fn with_named_by<T>(list: &Path, f: impl FnOnce() -> T) -> T {
    struct Restore(Option<std::path::PathBuf>);
    impl Drop for Restore {
        fn drop(&mut self) {
            NAMED_BY.with(|n| *n.borrow_mut() = self.0.take());
        }
    }
    let _restore = Restore(NAMED_BY.with(|n| n.borrow_mut().replace(list.to_path_buf())));
    f()
}

/// [`check`] of a file that `list` names (a tile of a virtual point cloud): the admission checked
/// only the list, so a file it names is refused as the list itself would be.
pub fn check_named_by(path: &Path, list: &Path) -> std::io::Result<()> {
    check_for(path, list)
}

/// [`check`] of `path`, bound as `named` is: refused as `path` would be when the guard binds
/// `named`.
fn check_for(path: &Path, named: &Path) -> std::io::Result<()> {
    GUARD.with(|g| {
        let g = g.borrow();
        let Some(guard) = g.as_ref() else { return Ok(()) };
        if std::path::absolute(named).is_ok_and(|absolute| !guard.binds(&absolute)) {
            return Ok(());
        }
        match in_root(path, &guard.roots) {
            Some(false) => {}
            _ if guard.approved.as_ref().is_some_and(|approved| approved.covers(path)) => {}
            Some(true) => return Err(std::io::Error::other(Refused(protected(path, false, &guard.yourself)))),
            None => return Err(std::io::Error::other(Refused(unresolved(path, false, &guard.yourself)))),
        }
        match &guard.inside {
            Some(folder) if !plain_inside(path, folder) => Err(std::io::Error::other(Refused(outside(path, &guard.yourself)))),
            _ => Ok(()),
        }
    })
}

/// Whether `path` may be opened by a run kept to `folder` ([`Guard::inside`]): it isn't there, or
/// it is a regular visible file with no other hard link, not a link, in `folder` or a visible
/// folder below it, with no link or hidden directory below `folder`.
fn plain_inside(path: &Path, folder: &Path) -> bool {
    let Ok(absolute) = std::path::absolute(path) else { return false };
    if absolute.components().any(|component| matches!(component, Component::ParentDir)) {
        return false;
    }
    let hidden = |part: &std::ffi::OsStr| part.to_str().is_none_or(|part| part.starts_with('.'));
    let (Some(parent), Some(name)) = (absolute.parent(), absolute.file_name()) else { return false };
    let Ok(real) = parent.canonicalize() else { return false };
    if !real.strip_prefix(folder).is_ok_and(|below| !below.iter().any(hidden)) || hidden(name) || !plain_dir(folder) {
        return false;
    }
    let mut dir = parent;
    loop {
        let matches_root = if dir == parent { real.as_path() == folder } else { dir.canonicalize().ok().as_deref() == Some(folder) };
        let is_root = matches_root && !dir.parent().and_then(|up| up.canonicalize().ok()).is_some_and(|up| up.starts_with(folder));
        if is_root {
            break;
        }
        if dir.file_name().is_none_or(hidden) || !plain_dir(dir) {
            return false;
        }
        let Some(up) = dir.parent() else { return false };
        dir = up;
    }
    match std::fs::symlink_metadata(&absolute) {
        Ok(metadata) => is_plain_file(&absolute, &metadata),
        Err(error) => error.kind() == ErrorKind::NotFound,
    }
}

/// Whether `metadata` is neither hidden nor a reparse point on Windows.
fn visible_metadata(metadata: &std::fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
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

/// A real visible directory, not a link, and neither hidden nor a reparse point on Windows.
fn plain_dir(path: &Path) -> bool {
    std::fs::symlink_metadata(path).is_ok_and(|metadata| metadata.file_type().is_dir() && visible_metadata(&metadata))
}

/// A regular visible file, not a link, with no other hard link, and neither hidden nor a reparse
/// point on Windows.
pub fn is_plain_file(path: &Path, metadata: &std::fs::Metadata) -> bool {
    if !metadata.file_type().is_file() || !visible_metadata(metadata) {
        return false;
    }
    #[cfg(unix)]
    {
        let _ = path;
        use std::os::unix::fs::MetadataExt;
        metadata.nlink() == 1
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        // FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE: query attributes even while
        // another handle holds the file open.
        const SHARE_ALL: u32 = 0x1 | 0x2 | 0x4;
        // Open the entry itself without following a link or reparse point.
        const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;
        const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
        // Re-check attributes on the opened handle in case the entry changed after symlink_metadata.
        const HIDDEN: u64 = 0x2;
        const DIRECTORY: u64 = 0x10;
        const REPARSE_POINT: u64 = 0x400;
        std::fs::OpenOptions::new()
            .access_mode(0)
            .share_mode(SHARE_ALL)
            .custom_flags(FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)
            .and_then(|file| winapi_util::file::information(&file))
            .is_ok_and(|info| info.number_of_links() == 1 && info.file_attributes() & (HIDDEN | DIRECTORY | REPARSE_POINT) == 0)
    }
    #[cfg(not(any(unix, windows)))]
    {
        let _ = path;
        true
    }
}

/// Why `path` isn't opened by a run Project folder access admitted ([`Guard::inside`]).
pub fn outside(path: &Path, yourself: &str) -> String {
    format!(
        "{} is no longer a plain file in the project folder it was allowed in (it is a link, hidden, hard-linked or elsewhere); use a file there, or {yourself}",
        path.display()
    )
}

/// [`check`] for an SQLite database (a GeoPackage), and for the files SQLite opens beside it by
/// itself, by path, and reads or writes: its rollback journal, write-ahead log and shared-memory
/// index (`-journal`, `-wal`, `-shm`), whether they are there yet or SQLite would make them. Each
/// is named after the database ([`Guard::binds`]). On Windows SQLite opens one that is a link
/// through it; on Unix it refuses to (`O_NOFOLLOW`), so there this is a second line. SQLite on
/// Unix names them after the database as it resolves it, following links: a database that is a
/// link to a file elsewhere has them beside that file, under its name, and those are checked as
/// the database's own.
pub fn check_sqlite(path: &Path) -> std::io::Result<()> {
    // With no guard in place (a user's own read, each tile of a layer) nothing is refused: no
    // companion path is built.
    if GUARD.with(|g| g.borrow().is_none()) {
        return Ok(());
    }
    check(path)?;
    // The resolved name's companions, where a link or a resolved folder spells it otherwise; the
    // same spelling's were checked by name.
    let real = if cfg!(unix) { std::fs::canonicalize(path).ok().filter(|real| real.as_path() != path) } else { None };
    let companion = |of: &Path, suffix: &str| {
        let mut companion = of.as_os_str().to_owned();
        companion.push(suffix);
        PathBuf::from(companion)
    };
    for suffix in SQLITE_COMPANIONS {
        // By its own name, and as the database's: a database with no extension (`archive`)
        // doesn't bind `archive-wal` by name.
        check(&companion(path, suffix))?;
        check_for(&companion(path, suffix), path)?;
        if let Some(real) = &real {
            check_for(&companion(real, suffix), path)?;
        }
    }
    Ok(())
}

/// What SQLite appends to a database's name for the files it keeps beside it ([`check_sqlite`]).
pub const SQLITE_COMPANIONS: [&str; 3] = ["-journal", "-wal", "-shm"];

/// The guard a source read in place was opened under, kept for the reads that open its file
/// again later: on threads of their own and after the run, where no guard is in place. Behind a
/// pointer, as every layer and what draws it holds one.
#[derive(Clone, Debug, Default)]
pub struct Kept(Option<Arc<Guard>>);

impl Kept {
    /// The guard of the run on this thread, as a source is opened.
    pub fn now() -> Self {
        Self(current().map(Arc::new))
    }

    /// [`check`] under the kept guard, just before the file is opened again.
    pub fn check(&self, path: &Path) -> std::io::Result<()> {
        with_guard(self.0.as_deref().cloned(), || check(path))
    }

    /// [`check_sqlite`] under the kept guard, just before the database is opened again.
    pub fn check_sqlite(&self, path: &Path) -> std::io::Result<()> {
        with_guard(self.0.as_deref().cloned(), || check_sqlite(path))
    }

    /// [`Kept::with`] for the rest of a scope: the kept guard, when one was kept, is this thread's
    /// until what this returns is dropped. For a loop over layers each kept by a guard of its own.
    /// Drop it in the scope it was made in, before any entered after it was: kept longer (returned
    /// from a [`with_guard`], or forgotten), it leaves its guard on the thread.
    #[must_use = "the guard is in place only until this is dropped"]
    pub fn enter(&self) -> Entered {
        Entered(self.0.as_ref().map(|guard| GUARD.with(|g| g.replace(Some(Guard::clone(guard))))), std::marker::PhantomData)
    }

    /// Runs `f` under the kept guard, in place of this thread's, when one was kept: a later read
    /// of a layer's file, which starts reads of its own on other threads that carry it there. With
    /// none kept, this thread's stays: a run that names the file is checked by its own.
    pub fn with<T>(&self, f: impl FnOnce() -> T) -> T {
        match &self.0 {
            Some(guard) => with_guard(Some(Guard::clone(guard)), f),
            None => f(),
        }
    }
}

/// Two kept guards are the same when neither keeps one, or one is a copy of the other (the same
/// run's): a layer copied keeps comparing equal, and one put in its place by another run, alike in
/// all else, doesn't, so a frame or scene drawn for the one isn't kept for the other.
impl PartialEq for Kept {
    fn eq(&self, other: &Self) -> bool {
        match (&self.0, &other.0) {
            (None, None) => true,
            (Some(a), Some(b)) => {
                Arc::ptr_eq(&a.roots, &b.roots)
                    && Arc::ptr_eq(&a.bound, &b.bound)
                    && match (&a.approved, &b.approved) {
                        (None, None) => true,
                        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
                        _ => false,
                    }
                    && match (&a.inside, &b.inside) {
                        (None, None) => true,
                        (Some(x), Some(y)) => Arc::ptr_eq(x, y),
                        _ => false,
                    }
            }
            _ => false,
        }
    }
}

/// The guard [`Kept::enter`] put in place: dropped, it gives the thread back the one before. It
/// stays on the thread it was made on (`!Send`): dropped on another, it would change that one's.
pub struct Entered(Option<Option<Guard>>, std::marker::PhantomData<*const ()>);

impl Drop for Entered {
    fn drop(&mut self) {
        if let Some(before) = self.0.take() {
            GUARD.with(|g| *g.borrow_mut() = before);
        }
    }
}

/// A file [`check`] refused, in the words the reader's error shows as they are
/// ([`crate::io_text`]), not as a failure of the computer.
#[derive(Debug)]
pub struct Refused(String);

impl std::fmt::Display for Refused {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for Refused {}

/// Whether `e` is a file [`check`] refused: a read that turns other errors into a note or into
/// "there is none" stops with this one instead, saying why.
pub fn refusal(e: &std::io::Error) -> bool {
    e.get_ref().is_some_and(|inner| inner.is::<Refused>())
}

/// Why `path` (with `with`, a file read or written with it) isn't opened: it is in, or links into,
/// RustGIS's own folders. The admission says the same.
pub fn protected(path: &Path, with: bool, yourself: &str) -> String {
    format!(
        "{}{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {yourself}",
        if with { "a file it reads or writes with " } else { "" },
        path.display()
    )
}

/// Why `path` isn't opened: it couldn't be resolved to check it against RustGIS's own folders.
pub fn unresolved(path: &Path, with: bool, yourself: &str) -> String {
    format!(
        "RustGIS couldn't resolve {}{} to check it against its own settings, data and plugin folders; use another file, or {yourself}",
        if with { "a file it reads or writes with " } else { "" },
        path.display()
    )
}

/// Whether `path` is in a protected root. A path can enter a protected folder and leave again
/// through a link: its spelling is checked as well as the resolved location and its existing
/// ancestors. `None` when it can't be resolved to tell (a dangling link, an unreadable path):
/// such a path still needs a review, but isn't known to be in a root.
pub fn in_root(path: &Path, roots: &[PathBuf]) -> Option<bool> {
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
pub fn resolved(path: &Path) -> Option<PathBuf> {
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

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    const YOURSELF: &str = "run it yourself in RustGIS";

    /// A protected folder and an ordinary one beside it, both resolved.
    fn folders(name: &str) -> std::io::Result<(tempfile::TempDir, PathBuf, PathBuf)> {
        let dir = tempfile::tempdir()?;
        let (protected, ordinary) = (dir.path().join(format!("{name}-app")), dir.path().join(format!("{name}-data")));
        std::fs::create_dir_all(&protected)?;
        std::fs::create_dir_all(&ordinary)?;
        let (protected, ordinary) = (protected.canonicalize()?, ordinary.canonicalize()?);
        Ok((dir, protected, ordinary))
    }

    /// #4857: the check of whether a JPEG has a position doesn't read a protected file, nor one that isn't a regular file.
    #[test]
    fn the_jpeg_position_check_leaves_a_protected_file_and_a_folder_alone() {
        let (_dir, protected, ordinary) = folders("jpeg").unwrap();
        let (inside, outside) = (protected.join("shot.jpg"), ordinary.join("shot.jpg"));
        let untagged = crate::photo::example(true, (0.0, "N"), (0.0, "E"));
        std::fs::write(&inside, &untagged).unwrap();
        std::fs::write(&outside, &untagged).unwrap();
        let folder = ordinary.join("folder.jpg");
        std::fs::create_dir_all(&folder).unwrap();
        let (a, b, c) = (inside.display().to_string(), outside.display().to_string(), folder.display().to_string());
        assert!(crate::photo::file_lacks_position(&a));
        let guard = Guard::new(vec![protected.clone()], &[inside.clone(), outside.clone()], YOURSELF);
        with_guard(Some(guard), || {
            assert!(!crate::photo::file_lacks_position(&a), "a protected file isn't read");
            assert!(crate::photo::file_lacks_position(&b), "an ordinary one is");
        });
        assert!(!crate::photo::file_lacks_position(&c), "a folder isn't read");
    }

    #[test]
    fn a_part_is_told_by_its_name_in_any_case() {
        let part = |path: &str, file: &str| part_of(Path::new(path), Path::new(file));
        assert_eq!(part("a/ROADS.dbf", "b/roads.shp"), Some(Part::Extension(".dbf".into())));
        assert_eq!(part("Roads.GPKG-WAL", "roads.gpkg"), Some(Part::Added("-wal".into())));
        assert_eq!((part("roads.shp", "a/roads.shp"), part("roads.shp", "Roads.SHP")), (Some(Part::Added(String::new())), None));
        assert_eq!(
            (part("roads2.dbf", "roads.shp"), part("roads.gpkg-wal", "roads.shp")),
            (None, Some(Part::Extension(".gpkg-wal".into())))
        );
    }

    /// An approval covers a file by where it led then: one that led nowhere isn't covered once it
    /// leads into a protected folder, and another file the run opens isn't for being beside it.
    #[cfg(unix)]
    #[test]
    fn an_approval_covers_only_what_its_file_led_to_and_its_parts() {
        use std::os::unix::fs::symlink;
        let (_dir, protected, ordinary) = folders("approved").unwrap();
        let (named, own) = (ordinary.join("roads.shp"), protected.join("roads.shp"));
        let guard = |named: &Path, bound: &[PathBuf], parts: &[PathBuf]| {
            Guard::new(vec![protected.clone()], bound, YOURSELF).approving(named, parts, &[])
        };
        symlink(protected.join("no such folder/../roads.shp"), &named).unwrap();
        let dangling = guard(&named, std::slice::from_ref(&named), &[]);
        // Nor while it leads nowhere: the user can't have been told where a write would go.
        with_guard(Some(dangling.clone()), || assert!(check(&named).is_err()));
        std::fs::remove_file(&named).unwrap();
        for part in ["roads.shp", "roads.dbf", "roads.settings.json", "terms.txt", "private.shp"] {
            std::fs::write(protected.join(part), "").unwrap();
        }
        symlink(&own, &named).unwrap();
        with_guard(Some(dangling), || assert!(check(&named).is_err()));
        let (terms, private) = (protected.join("terms.txt"), protected.join("private.shp"));
        let bound = [own.clone(), terms.clone(), private.clone()];
        with_guard(Some(guard(&own, &bound, std::slice::from_ref(&terms))), || {
            for covered in [&own, &protected.join("roads.dbf"), &terms] {
                assert!(check(covered).is_ok(), "{}", covered.display());
            }
            assert!(check(&private).is_err());
        });
        // A part's name leads to that part, not to another file named after the one approved.
        let dbf = ordinary.join("roads.dbf");
        let linked = Kept(Some(Arc::new(guard(&named, std::slice::from_ref(&named), &[]))));
        for (to, covered) in [("roads.dbf", true), ("roads.settings.json", false)] {
            let _ = std::fs::remove_file(&dbf);
            symlink(protected.join(to), &dbf).unwrap();
            assert_eq!(linked.check(&dbf).is_ok(), covered, "{to}");
        }
        // An export's source isn't a part of its destination, whatever the two are called.
        let out = protected.join("roads.geojson");
        let bound = [out.clone(), own.clone()];
        let export = Guard::new(vec![protected.clone()], &bound, YOURSELF).approving(&out, &[], &bound);
        with_guard(Some(export), || {
            assert!(check(&out).is_ok());
            assert!(check(&own).is_err() && check(&protected.join("roads.dbf")).is_err());
        });
        // Nor are the parts of the file it leads to, when it is a link.
        let (source_gpkg, real_gpkg) = (ordinary.join("source.gpkg"), ordinary.join("data.gpkg"));
        let (real_wal, protected_wal) = (ordinary.join("data.gpkg-wal"), protected.join("data.gpkg-wal"));
        std::fs::write(&real_gpkg, "").unwrap();
        std::fs::write(&protected_wal, "").unwrap();
        symlink(&real_gpkg, &source_gpkg).unwrap();
        symlink(&protected_wal, &real_wal).unwrap();
        let data_out = protected.join("data.geojson");
        let gpkg_bound = [data_out.clone(), source_gpkg.clone()];
        let gpkg_export = Guard::new(vec![protected.clone()], &gpkg_bound, YOURSELF).approving(&data_out, &[], &gpkg_bound);
        with_guard(Some(gpkg_export), || {
            assert!(check(&data_out).is_ok());
            assert!(check_sqlite(&source_gpkg).is_err());
        });
        // A folder approved covers the files in it, one made since too, but no folder below it, nor
        // a link in it to another file.
        let grid = protected.join("grid");
        std::fs::create_dir_all(grid.join("below")).unwrap();
        for file in ["hdr.adf", "below/other.adf"] {
            std::fs::write(grid.join(file), "").unwrap();
        }
        let listed = [grid.clone(), grid.join("below"), grid.join("hdr.adf")];
        with_guard(Some(Guard::new(vec![protected.clone()], &listed, YOURSELF).approving(&grid, &[], &[])), || {
            std::fs::write(grid.join("w001001.adf"), "").unwrap();
            assert!(check(&grid.join("hdr.adf")).is_ok() && check(&grid.join("w001001.adf")).is_ok());
            assert!(check(&grid.join("below").join("other.adf")).is_err());
            #[cfg(unix)]
            {
                std::fs::write(protected.join("elsewhere.db"), "").unwrap();
                std::os::unix::fs::symlink(protected.join("elsewhere.db"), grid.join("w001002.adf")).unwrap();
                assert!(check(&grid.join("w001002.adf")).is_err());
            }
        });
        // A source whose name differs from the destination's in case only is another file, where the
        // disk tells them apart.
        let (upper, lower) = (protected.join("PRIVATE.GPKG"), protected.join("private.gpkg"));
        std::fs::write(&upper, "").unwrap();
        if !lower.exists() {
            let listed = [upper.clone(), protected.join("PRIVATE.GPKG-wal"), lower.clone(), protected.join("private.gpkg-wal")];
            for others in [&listed[..], &[]] {
                let export = Guard::new(vec![protected.clone()], &listed, YOURSELF).approving(&lower, &[], others);
                with_guard(Some(export), || assert!(check(&lower).is_ok() && check(&upper).is_err()));
            }
        }
        // A destination that is a link keeps the companions of the database it leads to.
        let (linked, database) = (ordinary.join("export.gpkg"), protected.join("database.gpkg"));
        let journal = protected.join("database.gpkg-journal");
        std::fs::write(&database, "").unwrap();
        std::fs::write(&journal, "").unwrap();
        symlink(&database, &linked).unwrap();
        let written = [linked.clone(), database.clone(), journal.clone(), own.clone()];
        let linked_export = Guard::new(vec![protected.clone()], &written, YOURSELF).approving(&linked, &[], &written);
        with_guard(Some(linked_export), || {
            assert!(check(&linked).is_ok() && check(&database).is_ok() && check(&journal).is_ok());
            assert!(check(&own).is_err());
        });
        // Kept distinguishes an approved guard from an unapproved one sharing roots and bound.
        let unapproved = Guard::new(vec![protected.clone()], std::slice::from_ref(&own), YOURSELF);
        let approved = unapproved.clone().approving(&own, &[], &[]);
        assert_ne!(with_guard(Some(unapproved), Kept::now), with_guard(Some(approved), Kept::now));
    }

    /// Without a guard every path passes; with one, a file it binds in a protected folder is
    /// refused with the admission's words, one outside it or not bound passes, and the guard is
    /// gone again afterwards.
    #[test]
    fn a_guard_refuses_only_its_folders_and_only_while_it_is_in_place() {
        let (_dir, protected, ordinary) = folders("place").unwrap();
        let (inside, outside) = (protected.join("settings.json"), ordinary.join("roads.geojson"));
        std::fs::write(&inside, "{}").unwrap();
        assert!(check(&inside).is_ok());
        let own = protected.join("results.json");
        let guard = Guard::new(vec![protected.clone()], &[inside.clone(), outside.clone(), ordinary.join("absent.geojson")], YOURSELF);
        with_guard(Some(guard.clone()), || {
            let error = check(&inside).unwrap_err();
            assert_eq!(error.to_string(), protected_text(&inside));
            // A reader's error says it in these words, not as a failure of the computer.
            assert_eq!(crate::DataError::from(error).to_string(), protected_text(&inside));
            assert!(check(&outside).is_ok());
            // A file the run wasn't admitted for (RustGIS's own results) isn't checked.
            assert!(check(&own).is_ok());
            // The readers that open by path refuse it before opening it, and record no input.
            let capture = crate::provenance::Capture::start();
            assert_eq!(crate::provenance::read(&inside).unwrap_err().to_string(), protected_text(&inside));
            assert_eq!(crate::provenance::read_to_string(&inside).unwrap_err().to_string(), protected_text(&inside));
            assert_eq!(crate::provenance::open(&inside).unwrap_err().to_string(), protected_text(&inside));
            assert!(capture.inputs().is_empty());
            drop(capture);
            // A missing file in an ordinary folder passes: opening it says it isn't there.
            assert!(check(&ordinary.join("absent.geojson")).is_ok());
            // An inner run without a guard of its own opens freely, and the outer one is back after.
            with_guard(None, || assert!(check(&inside).is_ok()));
            assert!(check(&inside).is_err());
        });
        assert!(check(&inside).is_ok());
        assert!(current().is_none());
        // A panic in the guarded run leaves no guard behind.
        let caught = std::panic::catch_unwind(|| with_guard(Some(guard), || panic!("reader bug")));
        assert!(caught.is_err());
        assert!(current().is_none() && check(&inside).is_ok());
    }

    fn protected_text(path: &Path) -> String {
        format!(
            "{} is in, or links into, RustGIS's own settings, data or plugin folders; use a file outside them, or {YOURSELF}",
            path.display()
        )
    }

    /// A folder swapped for a link into a protected folder after the admission is refused by its
    /// ordinary spelling, and so is a dangling link, which can't be resolved to tell.
    #[cfg(unix)]
    #[test]
    fn a_guard_follows_links_into_its_folders() {
        let (_dir, protected, ordinary) = folders("link").unwrap();
        std::fs::write(protected.join("roads.geojson"), "{}").unwrap();
        let swapped = ordinary.join("swapped");
        std::os::unix::fs::symlink(&protected, &swapped).unwrap();
        let dangling = ordinary.join("dangling.geojson");
        std::os::unix::fs::symlink(ordinary.join("nowhere.geojson"), &dangling).unwrap();
        let through = swapped.join("roads.geojson");
        with_guard(Some(Guard::new(vec![protected.clone()], &[through.clone(), dangling.clone()], YOURSELF)), || {
            assert_eq!(check(&through).unwrap_err().to_string(), protected_text(&through));
            assert_eq!(
                check(&dangling).unwrap_err().to_string(),
                format!(
                    "RustGIS couldn't resolve {} to check it against its own settings, data and plugin folders; use another file, or {YOURSELF}",
                    dangling.display()
                )
            );
        });
    }

    /// Swaps `folder` for a link to `to`, as another process may: a symbolic link on Unix, a
    /// junction (which any user can make) on Windows.
    fn swap(folder: &Path, to: &Path) -> std::io::Result<()> {
        std::fs::rename(folder, folder.with_extension("was"))?;
        #[cfg(unix)]
        std::os::unix::fs::symlink(to, folder)?;
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(folder).arg(to).output()?;
            if !made.status.success() {
                return Err(std::io::Error::other(String::from_utf8_lossy(&made.stderr).into_owned()));
            }
        }
        Ok(())
    }

    /// A destination its admission let through, its folder swapped for a link into a protected
    /// folder after, is refused by each writer that writes by path before it writes anything: the
    /// atomic writes, the staged ones, a cloud-optimised GeoTIFF, and a layer's file in each
    /// format whose writer writes beside it (a Shapefile's parts, a GeoPackage's database).
    #[test]
    fn a_destination_swapped_after_admission_is_refused_by_each_writer() {
        use std::io::Write;
        let (_dir, protected, ordinary) = folders("write").unwrap();
        let folder = ordinary.join("out");
        std::fs::create_dir_all(&folder).unwrap();
        swap(&folder, &protected).unwrap();
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        let raster = crate::raster::Raster::new(
            "dem",
            4,
            4,
            vec![vec![1.0; 16]],
            crate::raster::GeoTransform { origin_x: 10.0, origin_y: 46.0, pixel_width: 0.01, pixel_height: -0.01 },
            crate::raster::Crs::LonLat,
            None,
            crate::raster::ColorHint::Gray,
            "Float32",
        )
        .unwrap();
        type Writer = fn(&Path, &crate::Dataset, &crate::raster::Raster) -> String;
        let writers: [(&str, Writer); 9] = [
            ("atomic.txt", |p, _, _| crate::io::write_atomic(p, b"x").unwrap_err().to_string()),
            ("staged.txt", |p, _, _| crate::io::stage_atomic(p, b"x").err().unwrap().to_string()),
            ("streamed.txt", |p, _, _| crate::io::stage_streamed(p, |w| w.write_all(b"x")).err().unwrap().to_string()),
            ("new.txt", |p, _, _| crate::io::stage_streamed_new(p, None, |w| w.write_all(b"x")).err().unwrap().to_string()),
            ("cog.tif", |p, _, r| crate::raster::cogwrite::write_file(r, 0, p).unwrap_err().to_string()),
            ("roads.geojson", |p, ds, _| crate::io::write_path(ds, p).unwrap_err().to_string()),
            ("roads.shp", |p, ds, _| crate::io::write_path(ds, p).unwrap_err().to_string()),
            ("roads.zip", |p, ds, _| crate::io::write_path(ds, p).unwrap_err().to_string()),
            ("roads.gpkg", |p, ds, _| crate::io::write_path(ds, p).unwrap_err().to_string()),
        ];
        for (name, write) in writers {
            let path = folder.join(name);
            let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&path), YOURSELF);
            let error = with_guard(Some(guard), || write(&path, &roads, &raster));
            assert!(error.contains(&protected_text(&path)), "{name}: {error}");
            let left: Vec<_> = std::fs::read_dir(&protected).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(left.is_empty(), "{name} wrote {left:?}");
        }
        // A layer streamed a chunk at a time, by its own writer (`export::write_source_in`): a
        // Shapefile read in place is one.
        let source_file = ordinary.join("source.shp");
        crate::io::write_path(&roads, &source_file).unwrap();
        let source = crate::source::shp::ShpSource::open_path(&source_file, "roads").unwrap();
        assert!(crate::source::FeatureSource::streams_chunks(&source));
        for name in ["streamed.geojson", "streamed.shp", "streamed.gpkg"] {
            let path = folder.join(name);
            let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&path), YOURSELF);
            let written = with_guard(Some(guard), || crate::export::write_source_in(&source, &roads, &path, crate::raster::Crs::LonLat));
            let error = written.err().map(|e| e.to_string()).unwrap_or_default();
            assert!(error.contains(&protected_text(&path)), "{name}: {error}");
            let left: Vec<_> = std::fs::read_dir(&protected).unwrap().map(|e| e.unwrap().file_name()).collect();
            assert!(left.is_empty(), "{name} wrote {left:?}");
        }
    }

    /// A source read in place keeps the guard it was opened under for the reads that open its
    /// file again later, on threads of their own and after the run, where none is in place: its
    /// folder swapped for a link into a protected folder after the opening is refused then.
    #[test]
    fn a_source_read_in_place_checks_its_guard_again_at_each_later_read() {
        use crate::source::FeatureSource;
        let (_dir, protected, ordinary) = folders("in-place").unwrap();
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        // Windows can't rename a folder while SQLite holds a file in it open: a GeoPackage's
        // folder can't be swapped there.
        let formats: &[&str] = if cfg!(unix) { &["geojson", "fgb", "shp", "gpkg"] } else { &["geojson", "fgb", "shp"] };
        for &ext in formats {
            let (folder, kept) = (ordinary.join(ext), protected.join(ext));
            let file = folder.join(format!("roads.{ext}"));
            for dir in [&folder, &kept] {
                std::fs::create_dir_all(dir).unwrap();
                crate::io::write_path(&roads, &dir.join(format!("roads.{ext}"))).unwrap();
            }
            let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&file), YOURSELF);
            let source = with_guard(Some(guard), || -> Box<dyn FeatureSource> {
                match ext {
                    "geojson" => Box::new(crate::source::geojson::GeoJsonSource::open_path(&file, "roads").unwrap()),
                    "fgb" => Box::new(crate::source::fgb::FgbSource::open_path(&file, "roads").unwrap()),
                    "shp" => Box::new(crate::source::shp::ShpSource::open_path(&file, "roads").unwrap()),
                    _ => Box::new(crate::source::gpkg::GpkgSource::open(&file, Some("roads")).unwrap()),
                }
            });
            swap(&folder, &kept).unwrap_or_else(|e| panic!("{ext}: {e}"));
            let visited = source.visit_chunks(None, 1 << 20, &mut |_| Ok(())).unwrap_err().to_string();
            assert!(visited.contains(&protected_text(&file)), "{ext}: {visited}");
            if ext != "gpkg" {
                let read = source.read(&crate::source::Request::all()).unwrap_err().to_string();
                assert!(read.contains(&protected_text(&file)), "{ext}: {read}");
            }
        }
    }

    /// The header reads that open a GeoTIFF by path for a command reading it a block at a time
    /// (its sample width and tile size) check the guard first, and read nothing from a file it
    /// refuses.
    #[test]
    fn a_tiffs_header_read_by_path_checks_its_guard() {
        use crate::raster::{ColorHint, Crs, GeoTransform, Raster};
        let (_dir, protected, _ordinary) = folders("tiff-header").unwrap();
        let tiff = protected.join("checks.tif");
        let gt = GeoTransform { origin_x: 0.0, origin_y: 16.0, pixel_width: 1.0, pixel_height: -1.0 };
        let r = Raster::new("checks", 16, 16, vec![vec![1.0; 256]], gt, Crs::LonLat, None, ColorHint::Gray, "UInt8").unwrap();
        crate::raster::cogwrite::write_file(&r, 0, &tiff).unwrap();
        assert!(crate::raster::stored_sample_bits(&tiff).is_some() && crate::raster::chunk_size(&tiff).is_some());
        with_guard(Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&tiff), YOURSELF)), || {
            assert_eq!(crate::raster::stored_sample_bits(&tiff), None);
            assert_eq!(crate::raster::chunk_size(&tiff), None);
        });
    }

    /// The same through a Windows junction, which any user can make.
    #[cfg(windows)]
    #[test]
    fn a_guard_follows_junctions_into_its_folders() {
        let (_dir, protected, ordinary) = folders("junction").unwrap();
        std::fs::write(protected.join("roads.geojson"), "{}").unwrap();
        let swapped = ordinary.join("swapped");
        let made = std::process::Command::new("cmd").arg("/C").arg("mklink").arg("/J").arg(&swapped).arg(&protected).output().unwrap();
        assert!(made.status.success(), "{}", String::from_utf8_lossy(&made.stderr));
        let through = swapped.join("roads.geojson");
        with_guard(Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&through), YOURSELF)), || {
            assert_eq!(check(&through).unwrap_err().to_string(), protected_text(&through));
        });
    }

    /// A file in the same folder as one the guard binds, named after it (its stem and a dot, in
    /// any case), is checked as well: a companion read under another spelling than the one bound,
    /// or made after the admission. It only adds checks: a file bound exactly is still refused,
    /// whatever its name, and one not named after a bound file still passes.
    #[test]
    fn a_guard_checks_the_files_named_after_one_it_binds() {
        let (_dir, protected, ordinary) = folders("named").unwrap();
        let main = ordinary.join("DEM.tif");
        let bare = protected.join("settings");
        // A path with no name of its own is still checked as it was bound.
        let up = protected.join("up").join("..");
        let guard = Guard::new(vec![protected.clone()], &[main.clone(), bare.clone(), up.clone()], YOURSELF);
        let companions = ["DEM.tif.aux.xml", "dem.tfw", "Dem.prj", "dem.QML", "dem.tif"];
        let strangers = ["DEMx.tif", "other.tif", "DE.tif", "DEM"];
        // Not in a protected folder: they all open.
        std::fs::write(ordinary.join("dem.prj"), "GEOGCS").unwrap();
        with_guard(Some(guard.clone()), || {
            for name in companions.iter().chain(&strangers) {
                assert!(check(&ordinary.join(name)).is_ok(), "{name}");
            }
            assert_eq!(crate::provenance::read_to_string(ordinary.join("dem.prj")).unwrap(), "GEOGCS");
            assert_eq!(check(&bare).unwrap_err().to_string(), protected_text(&bare));
            assert_eq!(check(&up).unwrap_err().to_string(), protected_text(&up));
        });
        swap(&ordinary, &protected).unwrap();
        with_guard(Some(guard), || {
            assert_eq!(check(&main).unwrap_err().to_string(), protected_text(&main));
            for name in companions {
                let path = ordinary.join(name);
                assert_eq!(check(&path).unwrap_err().to_string(), protected_text(&path), "{name}");
            }
            for name in strangers {
                assert!(check(&ordinary.join(name)).is_ok(), "{name}");
            }
            // In another folder, a file of the same name isn't the bound one's.
            assert!(check(&ordinary.join("sub").join("dem.prj")).is_ok());
            assert_eq!(check(&bare).unwrap_err().to_string(), protected_text(&bare));
            assert_eq!(check(&up).unwrap_err().to_string(), protected_text(&up));
        });
    }

    /// A folder a call names (a grid's, which opens a file of its own for each part) binds the files in it:
    /// one made after the admission, or listed under no spelling the call knew, and linked into a protected
    /// folder, is refused as it is opened. A file in a folder beside it, or inside one of its own folders, isn't bound.
    #[test]
    fn a_guard_checks_the_files_in_a_folder_it_binds() {
        let (_dir, protected, ordinary) = folders("children").unwrap();
        let grid = ordinary.join("koppen");
        std::fs::create_dir_all(grid.join("deeper")).unwrap();
        std::fs::write(grid.join("hdr.adf"), "x").unwrap();
        let linked = grid.join("DBLBND.ADF");
        link_into(&protected, &linked).unwrap();
        let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&grid), YOURSELF);
        with_guard(Some(guard), || {
            assert!(check(&grid.join("hdr.adf")).is_ok());
            assert!(check(&grid.join("w001001.adf")).is_ok(), "not there yet: opening says so");
            assert_eq!(check(&linked).unwrap_err().to_string(), protected_text(&linked));
            // Not the folder's own files: a neighbour's, and the inside of a folder in it.
            assert!(check(&ordinary.join("other.adf")).is_ok());
            assert!(check(&grid.join("deeper").join("x.adf")).is_ok());
        });
    }

    /// A raster's sidecars, made after the admission or read under the raster's spelling rather
    /// than the one bound, are refused once its folder is swapped for a link into a protected
    /// folder: nothing of them is read, and the read stops with the refusal rather than going on
    /// as if there were none.
    #[test]
    fn a_rasters_sidecars_are_checked_under_its_guard() {
        let (_dir, protected, ordinary) = folders("sidecars").unwrap();
        let main = ordinary.join("DEM.tif");
        let pam = r#"<PAMDataset><PAMRasterBand band="1"><Description>kept</Description></PAMRasterBand></PAMDataset>"#;
        for dir in [&ordinary, &protected] {
            std::fs::write(dir.join("DEM.tif.aux.xml"), pam).unwrap();
            std::fs::write(dir.join("DEM.tfw"), "1\n0\n0\n-1\n0\n2\n").unwrap();
            std::fs::write(dir.join("DEM.prj"), crate::raster::wkt::to_wkt(crate::raster::Crs::LonLat).unwrap()).unwrap();
        }
        let described = |pam: Option<crate::raster::pam::Pam>| pam.is_some_and(|p| p.bands.iter().any(|b| b.description.is_some()));
        let unplaced = || {
            let gt = crate::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
            let (gray, lonlat) = (crate::raster::ColorHint::Gray, crate::raster::Crs::LonLat);
            let mut r = crate::raster::Raster::new("DEM", 2, 2, vec![vec![1.0; 4]], gt, lonlat, None, gray, "UInt8").unwrap();
            r.georeferenced = false;
            r
        };
        let (aux, tfw, prj) = (ordinary.join("DEM.tif.aux.xml"), ordinary.join("DEM.tfw"), ordinary.join("DEM.prj"));
        let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&main), YOURSELF);
        with_guard(Some(guard.clone()), || {
            assert!(described(crate::raster::pam::read(&main).unwrap()));
            assert!(matches!(crate::raster::world::beside(&main), Some((_, Ok(_)))));
            assert!(crate::raster::apply_world_file(&main, unplaced()).unwrap().georeferenced, "placed by the world file and .prj");
            assert!(crate::raster::read_prj_file(&prj).unwrap().is_some());
        });
        swap(&ordinary, &protected).unwrap();
        with_guard(Some(guard), || {
            assert_eq!(crate::raster::pam::read(&main).err(), Some(protected_text(&aux)));
            let Some((found, Err(why))) = crate::raster::world::beside(&main) else { panic!("the world file was read") };
            assert!(found == tfw && why.contains(&protected_text(&tfw)), "{why}");
            let placed = crate::raster::apply_world_file(&main, unplaced()).err().map(|e| e.to_string());
            assert_eq!(placed, Some(protected_text(&tfw)));
            assert_eq!(crate::raster::read_prj_file(&prj).err().map(|e| e.to_string()), Some(protected_text(&prj)));
            assert_eq!(crate::raster::read_prj(&main).err().map(|e| e.to_string()), Some(protected_text(&prj)));
        });
    }

    /// An ASCII grid read with a coordinate system given, whose `.prj` the guard refuses, stops
    /// with the refusal, as one read without does: not a note that the `.prj` isn't read.
    #[test]
    fn an_ascii_grids_refused_prj_stops_its_read_with_a_system_given() {
        let (_dir, protected, ordinary) = folders("ascii-given").unwrap();
        let grid = "ncols 2\nnrows 2\nxllcorner 0\nyllcorner 0\ncellsize 1\n1 2\n3 4\n";
        for dir in [&ordinary, &protected] {
            std::fs::write(dir.join("grid.asc"), grid).unwrap();
            std::fs::write(dir.join("grid.prj"), crate::raster::wkt::to_wkt(crate::raster::Crs::LonLat).unwrap()).unwrap();
        }
        let (asc, prj) = (ordinary.join("grid.asc"), ordinary.join("grid.prj"));
        let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&asc), YOURSELF);
        let read =
            || crate::raster::read_ascii(&asc, grid, "grid", None, Some("EPSG:4326")).map(|r| r.lost.len()).map_err(|e| e.to_string());
        assert_eq!(with_guard(Some(guard.clone()), read), Ok(0));
        swap(&ordinary, &protected).unwrap();
        assert_eq!(with_guard(Some(guard), read).err().map(|e| e.contains(&protected_text(&prj))), Some(true));
    }

    /// A world file the guard refuses stops the read even when one tried before it can be read:
    /// a readable `.tfw` doesn't hide a refused `.wld` beside it.
    #[test]
    fn a_refused_world_file_isnt_hidden_by_a_readable_one_tried_first() {
        let (_dir, _protected, ordinary) = folders("hidden").unwrap();
        let (main, tfw, wld) = (ordinary.join("DEM.tif"), ordinary.join("DEM.tfw"), ordinary.join("DEM.wld"));
        for wf in [&tfw, &wld] {
            std::fs::write(wf, "1\n0\n0\n-1\n0\n2\n").unwrap();
        }
        let gt = crate::raster::GeoTransform { origin_x: 0.0, origin_y: 2.0, pixel_width: 1.0, pixel_height: -1.0 };
        let (gray, lonlat) = (crate::raster::ColorHint::Gray, crate::raster::Crs::LonLat);
        let mut unplaced = crate::raster::Raster::new("DEM", 2, 2, vec![vec![1.0; 4]], gt, lonlat, None, gray, "UInt8").unwrap();
        unplaced.georeferenced = false;
        // Only the `.wld` is protected: the `.tfw` beside it reads.
        let guard = Guard::new(vec![wld.clone()], std::slice::from_ref(&main), YOURSELF);
        with_guard(Some(guard), || {
            let Some((found, Err(why))) = crate::raster::world::beside(&main) else { panic!("the readable .tfw hid the refused .wld") };
            assert!(found == wld && why.contains(&protected_text(&wld)), "{why}");
            let placed = crate::raster::apply_world_file(&main, unplaced).err().map(|e| e.to_string());
            assert_eq!(placed, Some(protected_text(&wld)));
        });
    }

    /// An `.aux.xml` the guard refuses stops the read even when the one tried before it parses: a
    /// readable `DEM.tif.aux.xml` doesn't hide a refused `DEM.aux.xml`.
    #[test]
    fn a_refused_aux_xml_isnt_hidden_by_a_readable_one_tried_first() {
        let (_dir, _protected, ordinary) = folders("hidden-aux").unwrap();
        let (main, appended, replaced) = (ordinary.join("DEM.tif"), ordinary.join("DEM.tif.aux.xml"), ordinary.join("DEM.aux.xml"));
        let pam = r#"<PAMDataset><PAMRasterBand band="1"><Description>kept</Description></PAMRasterBand></PAMDataset>"#;
        for aux in [&appended, &replaced] {
            std::fs::write(aux, pam).unwrap();
        }
        // Only `DEM.aux.xml` is protected: `DEM.tif.aux.xml`, tried first, parses.
        let guard = Guard::new(vec![replaced.clone()], std::slice::from_ref(&main), YOURSELF);
        with_guard(Some(guard), || {
            assert_eq!(crate::raster::pam::read(&main).err(), Some(protected_text(&replaced)));
        });
    }

    /// A world file or `.prj` too large to be one, which reads as none, is refused all the same
    /// once the guard refuses it: the read stops, whatever its size.
    #[test]
    fn a_refused_sidecar_too_large_to_be_one_is_refused_all_the_same() {
        let (_dir, protected, ordinary) = folders("oversized").unwrap();
        let main = ordinary.join("DEM.tif");
        for dir in [&ordinary, &protected] {
            std::fs::write(dir.join("DEM.tfw"), "1\n".repeat(4096)).unwrap();
            std::fs::write(dir.join("DEM.prj"), " ".repeat((1 << 20) + 1)).unwrap();
        }
        let (tfw, prj) = (ordinary.join("DEM.tfw"), ordinary.join("DEM.prj"));
        let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&main), YOURSELF);
        with_guard(Some(guard.clone()), || {
            let Some((_, Err(why))) = crate::raster::world::beside(&main) else { panic!("an oversized world file was read") };
            assert!(why.contains("too large"), "{why}");
            assert!(crate::raster::read_prj_file(&prj).unwrap().is_none());
        });
        swap(&ordinary, &protected).unwrap();
        with_guard(Some(guard), || {
            let Some((found, Err(why))) = crate::raster::world::beside(&main) else { panic!("the world file was read") };
            assert!(found == tfw && why.contains(&protected_text(&tfw)), "{why}");
            assert_eq!(crate::raster::read_prj_file(&prj).err().map(|e| e.to_string()), Some(protected_text(&prj)));
        });
    }

    /// A Shapefile's other parts are checked as its `.shp` is: read in place, its `.dbf` (opened
    /// first) is refused once its folder is swapped, and so is its `.cpg`, which is read as it
    /// is, not through the readers that check: the read stops with the refusal rather than
    /// falling back to another code page.
    #[test]
    fn a_shapefiles_parts_are_checked_under_its_guard() {
        let (_dir, protected, ordinary) = folders("parts").unwrap();
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        for dir in [&ordinary, &protected] {
            crate::io::write_path(&roads, &dir.join("roads.shp")).unwrap();
            std::fs::write(dir.join("roads.cpg"), "UTF-8").unwrap();
        }
        let shp = ordinary.join("roads.shp");
        let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&shp), YOURSELF);
        let cpg = ordinary.join("roads.cpg");
        let mut notes = crate::loss::Notes::default();
        with_guard(Some(guard.clone()), || {
            assert_eq!(crate::dbf::read_cpg_at(Some(&cpg), 0, &mut notes).unwrap().as_deref(), Some(&b"UTF-8"[..]));
            assert!(crate::source::shp::ShpSource::open_path(&shp, "roads").is_ok());
        });
        swap(&ordinary, &protected).unwrap();
        with_guard(Some(guard), || {
            let read = crate::dbf::read_cpg_at(Some(&cpg), 0, &mut notes).err().map(|e| e.to_string());
            assert_eq!(read, Some(protected_text(&cpg)));
            assert!(notes.is_empty());
            let opened = crate::source::shp::ShpSource::open_path(&shp, "roads").err().map(|e| e.to_string()).unwrap_or_default();
            assert!(opened.contains(&protected_text(&ordinary.join("roads.dbf"))), "{opened}");
        });
    }

    /// A Shapefile read with a coordinate system given doesn't read its `.prj`, read whole or in
    /// place, so one the guard refuses doesn't stop it; read without one, the refusal does.
    #[test]
    fn a_shapefile_read_with_a_system_given_leaves_its_refused_prj_unread() {
        let (_dir, _protected, ordinary) = folders("given").unwrap();
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        let (shp, prj) = (ordinary.join("roads.shp"), ordinary.join("roads.prj"));
        crate::io::write_path(&roads, &shp).unwrap();
        std::fs::write(&prj, crate::raster::wkt::to_wkt(crate::raster::Crs::LonLat).unwrap()).unwrap();
        // Only the `.prj` is protected: the rest of the Shapefile reads.
        let guard = Guard::new(vec![prj.clone()], std::slice::from_ref(&shp), YOURSELF);
        let given = Some(crate::raster::Crs::LonLat);
        with_guard(Some(guard), || {
            let whole = |crs| crate::io::read_shapefile_with_encoding(&shp, "roads", crs, None).map(|_| ()).map_err(|e| e.to_string());
            let in_place = |crs| crate::source::shp::ShpSource::open_path_in(&shp, "roads", crs).map(|_| ()).map_err(|e| e.to_string());
            assert_eq!(whole(given), Ok(()));
            assert_eq!(in_place(given), Ok(()));
            for refused in [whole(None), in_place(None)] {
                assert!(refused.as_ref().is_err_and(|e| e.contains(&protected_text(&prj))), "{refused:?}");
            }
        });
    }

    /// A picture's own file, linked into a protected folder, isn't opened to tell whether its
    /// world file places it.
    #[cfg(unix)]
    #[test]
    fn a_pictures_placement_checks_the_picture() {
        let (_dir, protected, ordinary) = folders("picture").unwrap();
        image::RgbImage::new(2, 2).save(protected.join("map.png")).unwrap();
        image::RgbImage::new(2, 2).save(ordinary.join("plain.png")).unwrap();
        let (linked, plain) = (ordinary.join("map.png"), ordinary.join("plain.png"));
        std::os::unix::fs::symlink(protected.join("map.png"), &linked).unwrap();
        for name in ["map", "plain"] {
            std::fs::write(ordinary.join(format!("{name}.pgw")), "0.1\n0\n0\n-0.1\n10\n10\n").unwrap();
            std::fs::write(ordinary.join(format!("{name}.prj")), crate::raster::wkt::to_wkt(crate::raster::Crs::LonLat).unwrap()).unwrap();
        }
        with_guard(Some(Guard::new(vec![protected.clone()], &[linked.clone(), plain.clone()], YOURSELF)), || {
            assert!(crate::raster::world::places(&plain));
            assert!(!crate::raster::world::places(&linked));
        });
    }

    /// A world file named in a case its reader doesn't try (`DEM.Tfw`), found by looking through
    /// the folder, that links into a protected folder is refused, not passed over as a link. Linux
    /// only: where names ignore case (macOS, Windows), that spelling is found as written.
    #[cfg(target_os = "linux")]
    #[test]
    fn a_world_file_in_another_case_linked_into_a_protected_folder_is_refused() {
        let (_dir, protected, ordinary) = folders("any-case").unwrap();
        let main = ordinary.join("DEM.tif");
        std::fs::write(protected.join("real.tfw"), "1\n0\n0\n-1\n0\n2\n").unwrap();
        let linked = ordinary.join("DEM.Tfw");
        std::os::unix::fs::symlink(protected.join("real.tfw"), &linked).unwrap();
        with_guard(Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&main), YOURSELF)), || {
            let Some((found, Err(why))) = crate::raster::world::beside(&main) else { panic!("the linked world file was passed over") };
            assert!(found == linked && why.contains(&protected_text(&linked)), "{why}");
        });
    }

    /// A picture whose world file or `.prj` links into a protected folder is read as a raster, and
    /// that read stops with the refusal, rather than opening as a photo; a refused world file is
    /// the one found even when another beside it can be read.
    #[cfg(unix)]
    #[test]
    fn a_pictures_refused_world_file_or_prj_stops_its_read() {
        let (_dir, protected, ordinary) = folders("picture-sidecars").unwrap();
        let wf = "0.1
0
0
-0.1
10
10
";
        let wkt = crate::raster::wkt::to_wkt(crate::raster::Crs::LonLat).unwrap();
        std::fs::write(protected.join("any.pgw"), wf).unwrap();
        std::fs::write(protected.join("any.prj"), &wkt).unwrap();
        for (name, linked) in [("world", "pgw"), ("prj", "prj")] {
            let picture = ordinary.join(format!("{name}.png"));
            image::RgbImage::new(2, 2).save(&picture).unwrap();
            for ext in ["pgw", "wld", "prj"] {
                let at = ordinary.join(format!("{name}.{ext}"));
                if ext == linked {
                    std::os::unix::fs::symlink(protected.join(format!("any.{ext}")), &at).unwrap();
                } else {
                    std::fs::write(&at, if ext == "prj" { wkt.as_str() } else { wf }).unwrap();
                }
            }
            let refused = protected_text(&ordinary.join(format!("{name}.{linked}")));
            with_guard(Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&picture), YOURSELF)), || {
                assert!(crate::raster::world::places(&picture), "{name}");
                let read = crate::raster::read_path(&picture).err().map(|e| e.to_string());
                assert!(read.as_deref().is_some_and(|read| read.contains(&refused)), "{name}: {read:?}");
            });
        }
    }

    /// Links `at` into `protected`, as another process may: to a file there on Unix, through a
    /// junction to the folder (which any user can make) on Windows.
    fn link_into(protected: &Path, at: &Path) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            std::fs::write(protected.join("settings.json"), "{}")?;
            std::os::unix::fs::symlink(protected.join("settings.json"), at)?;
        }
        #[cfg(windows)]
        {
            let made = std::process::Command::new("cmd").args(["/C", "mklink", "/J"]).arg(at).arg(protected).output()?;
            if !made.status.success() {
                return Err(std::io::Error::other(String::from_utf8_lossy(&made.stderr).into_owned()));
            }
        }
        Ok(())
    }

    /// For each file SQLite keeps beside a GeoPackage (`-journal`, `-wal`, `-shm`): a GeoPackage
    /// in a folder of its own, a guard bound to it, and `ready` run under that guard before the
    /// companion is linked into the protected folder (when it isn't there, it isn't refused), then
    /// `linked` after, whose error must be that companion's refusal.
    fn each_companion<T>(
        name: &str,
        ready: impl Fn(&Path) -> T,
        linked: impl Fn(&Path, T, &dyn Fn() -> Option<Guard>) -> Option<String>,
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, protected, ordinary) = folders(name)?;
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        // Spelled out, not taken from SQLITE_COMPANIONS: a name dropped or misspelled there fails.
        for suffix in ["-journal", "-wal", "-shm"] {
            let folder = ordinary.join(suffix.trim_start_matches('-'));
            std::fs::create_dir(&folder)?;
            let path = folder.join("roads.gpkg");
            crate::source::gpkg::write(&roads, &path)?;
            let guard = || Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&path), YOURSELF));
            let made = with_guard(guard(), || ready(&path));
            let mut companion = path.clone().into_os_string();
            companion.push(suffix);
            let companion = PathBuf::from(companion);
            link_into(&protected, &companion)?;
            let error = linked(&path, made, &guard);
            assert!(error.as_deref().is_some_and(|e| e.contains(&protected_text(&companion))), "{suffix}: {error:?}");
        }
        Ok(())
    }

    /// A GeoPackage whose journal, write-ahead log or shared-memory index links into a protected
    /// folder is refused before SQLite opens it; one whose companions aren't there opens.
    #[test]
    fn a_geopackages_companions_are_checked_as_it_is_opened() {
        let open = |path: &Path| crate::source::gpkg::GpkgSource::open(path, Some("roads"));
        each_companion(
            "sqlite-open",
            |path| assert!(open(path).is_ok()),
            |path, (), guard| with_guard(guard(), || open(path).err().map(|e| e.to_string())),
        )
        .unwrap();
    }

    /// A database with no extension has its companions checked as its own: `archive-wal`, which
    /// isn't named after `archive` with a dot, linked into a protected folder is refused.
    #[test]
    fn an_extensionless_databases_companions_are_checked_as_its_own() {
        let (_dir, protected, ordinary) = folders("sqlite-bare").unwrap();
        for suffix in ["-journal", "-wal", "-shm"] {
            let folder = ordinary.join(suffix.trim_start_matches('-'));
            std::fs::create_dir(&folder).unwrap();
            let path = folder.join("archive");
            std::fs::write(&path, b"").unwrap();
            let guard = || Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&path), YOURSELF));
            assert!(with_guard(guard(), || check_sqlite(&path)).is_ok(), "{suffix}: nothing linked yet");
            let mut companion = path.clone().into_os_string();
            companion.push(suffix);
            let companion = PathBuf::from(companion);
            link_into(&protected, &companion).unwrap();
            let error = with_guard(guard(), || check_sqlite(&path)).err().map(|e| e.to_string());
            assert!(error.as_deref().is_some_and(|e| e.contains(&protected_text(&companion))), "{suffix}: {error:?}");
        }
    }

    /// A GeoPackage that is a link to a file elsewhere has its companions beside that file, under
    /// its name, as SQLite names them on Unix: one of those linked into a protected folder is
    /// refused as the GeoPackage is opened.
    #[cfg(unix)]
    #[test]
    fn a_linked_geopackages_companions_are_checked_beside_the_file_it_links_to() {
        let (_dir, protected, ordinary) = folders("sqlite-linked").unwrap();
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        let open = |path: &Path| crate::source::gpkg::GpkgSource::open(path, Some("roads"));
        for suffix in ["-journal", "-wal", "-shm"] {
            let folder = ordinary.join(suffix.trim_start_matches('-'));
            std::fs::create_dir_all(folder.join("elsewhere")).unwrap();
            let real = folder.join("elsewhere").join("real.gpkg");
            crate::source::gpkg::write(&roads, &real).unwrap();
            let path = folder.join("roads.gpkg");
            std::os::unix::fs::symlink(&real, &path).unwrap();
            let guard = || Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&path), YOURSELF));
            assert!(with_guard(guard(), || open(&path)).is_ok(), "{suffix}");
            let mut companion = real.into_os_string();
            companion.push(suffix);
            let companion = PathBuf::from(companion);
            link_into(&protected, &companion).unwrap();
            let error = with_guard(guard(), || open(&path).err().map(|e| e.to_string()));
            assert!(error.as_deref().is_some_and(|e| e.contains(&protected_text(&companion))), "{suffix}: {error:?}");
        }
    }

    /// A GeoPackage read in place checks its companions again, under the guard it was opened
    /// under, as it opens the file again to read it.
    #[test]
    fn a_geopackage_read_again_checks_its_companions() {
        each_companion(
            "sqlite-again",
            |path| crate::source::gpkg::GpkgSource::open(path, Some("roads")).unwrap(),
            |_, source, _| {
                use crate::source::FeatureSource;
                source.visit_chunks(None, 1 << 20, &mut |_| Ok(())).err().map(|e| e.to_string())
            },
        )
        .unwrap();
    }

    /// A table written into an existing GeoPackage checks its companions before SQLite opens it to
    /// write.
    #[test]
    fn a_table_written_into_a_geopackage_checks_its_companions() {
        let mut more = crate::Dataset::new("more", crate::GeometryType::Point, Vec::new());
        more.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(3.0, 4.0))), Vec::new());
        let into = |name: &str| crate::io::GpkgTable { mode: crate::io::GpkgMode::AddTable, name: Some(name.into()) };
        let write = |path: &Path, name: &str| crate::source::gpkg::write_table_in(&more, path, crate::raster::Crs::LonLat, &into(name));
        each_companion(
            "sqlite-write",
            |path| assert!(write(path, "first").is_ok()),
            |path, (), guard| with_guard(guard(), || write(path, "second").err().map(|e| e.to_string())),
        )
        .unwrap();
    }

    /// A GeoPackage table's edits check its companions, under the guard the table was opened
    /// under, before SQLite opens it to save them.
    #[test]
    fn a_geopackage_tables_edits_check_its_companions_as_they_are_saved() {
        each_companion(
            "sqlite-save",
            |path| crate::source::gpkg::edit::EditTable::open(path, "roads").unwrap(),
            |_, table, _| {
                let edits = crate::source::edits::Edits::default();
                let crs = crate::raster::Crs::LonLat;
                table.save(&edits, &table.info().fields, std::iter::empty(), "", crs).err().map(|e| e.to_string())
            },
        )
        .unwrap();
    }

    /// A table opened with no guard (the user's own) whose edits a guarded run saves checks its
    /// companions under that run's guard.
    #[test]
    fn a_geopackage_tables_edits_saved_by_a_guarded_run_check_its_companions() {
        each_companion(
            "sqlite-save-run",
            |path| with_guard(None, || crate::source::gpkg::edit::EditTable::open(path, "roads").unwrap()),
            |_, table, guard| {
                let edits = crate::source::edits::Edits::default();
                let crs = crate::raster::Crs::LonLat;
                with_guard(guard(), || table.save(&edits, &table.info().fields, std::iter::empty(), "", crs).err().map(|e| e.to_string()))
            },
        )
        .unwrap();
    }

    /// An MBTiles archive and the files SQLite keeps beside it are checked before each connection
    /// to it is used, a pooled one too: one linked into a protected folder after the archive was
    /// first read is refused at its next read, its metadata's and its tiles'.
    #[test]
    fn an_mbtiles_archive_and_its_companions_are_checked_at_each_read() {
        let (_dir, protected, ordinary) = folders("mbtiles").unwrap();
        for suffix in ["-journal", "-wal", "-shm"] {
            let folder = ordinary.join(suffix.trim_start_matches('-'));
            std::fs::create_dir(&folder).unwrap();
            let path = folder.join("map.mbtiles");
            let conn = rusqlite::Connection::open(&path).unwrap();
            conn.execute_batch("CREATE TABLE tiles(zoom_level INTEGER, tile_column INTEGER, tile_row INTEGER, tile_data BLOB);").unwrap();
            drop(conn);
            let guard = || Some(Guard::new(vec![protected.clone()], std::slice::from_ref(&path), YOURSELF));
            with_guard(guard(), || assert!(crate::mbtiles::open_path(&path).is_ok(), "{suffix}: nothing linked yet"));
            let mut companion = path.clone().into_os_string();
            companion.push(suffix);
            let companion = PathBuf::from(companion);
            link_into(&protected, &companion).unwrap();
            let refused = protected_text(&companion);
            with_guard(guard(), || {
                let reads = [
                    ("pooled", crate::mbtiles::open_path(&path).err()),
                    ("fresh", crate::mbtiles::read_info_path(&path).err()),
                    ("tile", crate::mbtiles::tile_path(&path, 0, 0, 0).err()),
                ];
                for (read, error) in reads {
                    assert!(error.as_deref().is_some_and(|e| e.contains(&refused)), "{suffix}, {read}: {error:?}");
                }
            });
            crate::mbtiles::close(&path);
        }
    }

    /// A Shapefile read in place checks its `.dbf` under the guard it was opened under at each
    /// later read, as it does its `.shp`: one linked into a protected folder after is refused.
    #[cfg(unix)]
    #[test]
    fn a_shapefile_read_in_place_checks_its_dbf_again_at_each_later_read() {
        let (_dir, protected, ordinary) = folders("dbf-later").unwrap();
        let mut roads = crate::Dataset::new("roads", crate::GeometryType::Point, Vec::new());
        roads.push_next(Some(crate::Geometry::Point(rustgis_geom::Coord::new(1.0, 2.0))), Vec::new());
        for dir in [&ordinary, &protected] {
            crate::io::write_path(&roads, &dir.join("roads.shp")).unwrap();
        }
        let (shp, dbf) = (ordinary.join("roads.shp"), ordinary.join("roads.dbf"));
        let guard = Guard::new(vec![protected.clone()], std::slice::from_ref(&shp), YOURSELF);
        let source = with_guard(Some(guard), || crate::source::shp::ShpSource::open_path(&shp, "roads").unwrap());
        std::fs::remove_file(&dbf).unwrap();
        std::os::unix::fs::symlink(protected.join("roads.dbf"), &dbf).unwrap();
        let read = crate::source::FeatureSource::read(&source, &crate::source::Request::all()).err().map(|e| e.to_string());
        assert!(read.as_deref().is_some_and(|read| read.contains(&protected_text(&dbf))), "{read:?}");
    }

    /// A guard kept to a folder refuses a subdirectory below the folder swapped for a link, even
    /// when the link targets another visible directory inside the same folder or the folder itself.
    #[cfg(unix)]
    #[test]
    fn guard_inside_refuses_a_symlinked_subdirectory_inside_the_folder() {
        let (_dir, protected, ordinary) = folders("inside-subdir").unwrap();
        let folder = ordinary.canonicalize().unwrap();
        let sub = folder.join("sub");
        std::fs::create_dir(&sub).unwrap();
        let file = sub.join("data.csv");
        std::fs::write(&file, "a\n1\n").unwrap();
        let guard = Guard::new(vec![protected], std::slice::from_ref(&file), YOURSELF).inside(folder.clone());
        with_guard(Some(guard.clone()), || assert!(check(&file).is_ok()));

        let visible = folder.join("visible");
        std::fs::rename(&sub, &visible).unwrap();
        std::os::unix::fs::symlink(&visible, &sub).unwrap();
        let err = with_guard(Some(guard.clone()), || check(&file)).unwrap_err().to_string();
        assert_eq!(err, outside(&file, YOURSELF));

        std::fs::remove_file(&sub).unwrap();
        std::os::unix::fs::symlink(&folder, &sub).unwrap();
        let err = with_guard(Some(guard), || check(&file)).unwrap_err().to_string();
        assert_eq!(err, outside(&file, YOURSELF));
    }

    /// A guard kept to a folder refuses a hard-linked file inside the folder on both Unix and
    /// Windows (#5158), while allowing a plain single-link file beside it.
    #[test]
    fn guard_inside_refuses_hard_linked_file() {
        let (_dir, protected, ordinary) = folders("inside-hardlink").unwrap();
        let folder = ordinary.join("project");
        let outside_dir = ordinary.join("outside");
        std::fs::create_dir(&folder).unwrap();
        std::fs::create_dir(&outside_dir).unwrap();
        let folder = folder.canonicalize().unwrap();
        let secret = outside_dir.join("secret.csv");
        let hard = folder.join("hard.csv");
        let plain = folder.join("plain.csv");
        std::fs::write(&secret, "a\n1\n").unwrap();
        std::fs::hard_link(&secret, &hard).unwrap();
        std::fs::write(&plain, "a\n2\n").unwrap();
        let guard = Guard::new(vec![protected], &[plain.clone(), hard.clone()], YOURSELF).inside(folder);
        with_guard(Some(guard), || {
            assert!(check(&plain).is_ok());
            assert_eq!(check(&hard).unwrap_err().to_string(), outside(&hard, YOURSELF));
        });
    }
}
