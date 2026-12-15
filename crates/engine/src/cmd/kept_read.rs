//! Whole reads of layers read in place, kept for the tools that run after them.
//!
//! A tool reads a layer read in place whole ([`Layer::load_all_counted`]), and before this every
//! tool read it again: five tools on a large layer read it five times. [`KeptRead`] keeps those
//! reads while they fit, so the tools that follow take the same rows without reading the file.
//!
//! What is kept is a read of the file as it is. It goes after the command that removes, replaces
//! or reloads its layer. It isn't taken once the file or one of its companions (a Shapefile's
//! `.dbf`, a GeoPackage's write-ahead log) changes size or time, or once the saved fields, or the
//! filters that decide whether a text field is read as dates, change what a read names: the next
//! read of its layer replaces it, and until then it is held like any other, and gives way to
//! memory as they do. Only files on this computer and files kept in the project are kept: a
//! database or a file by its web address can change without telling.
//!
//! A model or script run ahead on a copy of the session shares the session's reads. Each one drops
//! after its commands the reads of layers it doesn't have, so a read of a layer only the copy has
//! (one the model added) may go before the copy's next tool, which then reads it again.
//!
//! Memory: reads are kept only while they leave the share of memory a job plans for
//! ([`rustgis_data::memory::share`]) as it would be without them, so a read or a tool that fitted
//! still fits; the least recently used go first ([`KeptRead::make_way`], after each command and
//! before each tool), and an edit that needs their memory drops them all
//! (`Session::room_for_edit`). A read kept holds what the read held: on a parcel layer of 448k
//! rows and 121 fields, about 460 MiB. They aren't part of what the session says it holds, which
//! counts what it can't give back, so what running jobs have reserved is taken off the free memory
//! instead. Where the memory or the free memory isn't known (the browser, a container, a set
//! figure) nothing is kept, as the limits other jobs plan with wouldn't see the reads.
//!
//! Off Unix a file is told changed by its size and time alone, so a rewrite to the same size within
//! the file system's time step (2 s on FAT) isn't seen.

use std::sync::{Arc, Mutex, PoisonError};

use rustgis_data::{Dataset, Field, GeometryType};
use rustgis_map::{Layer, Unreadable, source::ReadIdentity};

/// The whole reads kept for the session's tools (see the module's documentation). Cloning shares
/// them: a tool running on another thread, or a model or script run ahead on a copy of the
/// session, takes and keeps the same reads.
#[derive(Clone, Default)]
pub(crate) struct KeptRead {
    /// Least recently used first.
    kept: Arc<Mutex<Vec<Kept>>>,
    /// How many times a layer's file was read here rather than taken from what is kept.
    #[cfg(test)]
    reads: Arc<std::sync::atomic::AtomicUsize>,
}

struct Kept {
    key: Key,
    /// The fields the read named, from the source's header ([`Layer::whole_read_fields`]).
    fields: Option<Vec<Field>>,
    dataset: Dataset,
    unread: Unreadable,
    bytes: u64,
    /// The files the read opened, as a command's log records them ([`rustgis_data::provenance`]),
    /// recorded again for each tool that takes it; `None` when nothing was recording then, and a
    /// tool recording its inputs reads the file itself.
    inputs: Option<Vec<rustgis_data::provenance::Fingerprint>>,
}

/// What a read of a layer depends on beside its header's fields.
#[derive(PartialEq)]
struct Key {
    id: u32,
    instance: u64,
    revision: u64,
    name: String,
    dataset_name: String,
    source: Option<String>,
    table: Option<String>,
    geometry_type: GeometryType,
    zm_dropped: bool,
    identity: ReadIdentity,
    /// The file its path leads to, through any links: another file with the same name.
    resolved: Option<std::path::PathBuf>,
    files: Vec<Stamp>,
}

/// A file as it was when it was read (for a path through a link, both the link's companions and
/// the file's): its name, size and time of last change, and on Unix which
/// file it is and when its status changed, so a file replaced by one of the same size and time
/// isn't taken for it.
#[derive(PartialEq)]
struct Stamp {
    name: std::ffi::OsString,
    len: u64,
    // `std::time` only compares the file system's own times here: never built in the browser,
    // where `std::fs` fails before any `Stamp` is made.
    modified: Option<std::time::SystemTime>,
    /// Device, inode and status change time (seconds, nanoseconds), on Unix.
    file: Option<(u64, u64, i64, i64)>,
}

impl Stamp {
    fn of(name: std::ffi::OsString, meta: &std::fs::Metadata) -> Stamp {
        #[cfg(unix)]
        let file = {
            use std::os::unix::fs::MetadataExt;
            Some((meta.dev(), meta.ino(), meta.ctime(), meta.ctime_nsec()))
        };
        #[cfg(not(unix))]
        let file = None;
        Stamp { name, len: meta.len(), modified: meta.modified().ok(), file }
    }
}

impl Key {
    /// `None` for a layer whose reads aren't kept: not read in place, or read from a database or by
    /// a web address, or from a file that can't be looked at now.
    fn of(l: &Layer) -> Option<Key> {
        let identity = l.source.as_ref()?.read_identity();
        let given = if identity.is_embedded() { None } else { Some(std::path::Path::new(identity.path.as_deref()?)) };
        let resolved = given.map(std::fs::canonicalize).transpose().ok()?;
        // The companions beside the path as given (a Shapefile's reader opens those) and beside the
        // file it leads to (SQLite's write-ahead log).
        let mut files = Vec::new();
        for path in given.into_iter().chain(resolved.as_deref().filter(|r| Some(*r) != given)) {
            files.extend(stamps(path)?);
        }
        // A file with no time of last change can be rewritten at the same size unseen.
        if files.iter().any(|f| f.modified.is_none()) {
            return None;
        }
        Some(Key {
            id: l.id,
            instance: l.instance_id(),
            revision: l.replacement_revision(),
            name: l.name.clone(),
            dataset_name: l.dataset.name.clone(),
            source: l.dataset.source.clone(),
            table: l.linked_table().map(String::from),
            geometry_type: l.dataset.geometry_type,
            zm_dropped: l.dataset.zm_dropped,
            identity,
            resolved,
            files,
        })
    }

    fn same_layer(&self, l: &Layer) -> bool {
        self.id == l.id && self.instance == l.instance_id()
    }
}

/// The file at `path` and its companions (the files beside it whose names start with its name
/// before the extension and a dot, such as a Shapefile's `.dbf`, or with its whole name and a dash,
/// such as SQLite's `-wal`), or every file in
/// it for a folder (a File Geodatabase); `None` when it can't be looked at.
fn stamps(path: &std::path::Path) -> Option<Vec<Stamp>> {
    let stamp = Stamp::of;
    let meta = std::fs::metadata(path).ok()?;
    let mut files = Vec::new();
    if meta.is_dir() {
        for entry in std::fs::read_dir(path).ok()? {
            let entry = entry.ok()?;
            // Through a link to what it names, as the reader opens it.
            files.push(stamp(entry.file_name(), &std::fs::metadata(entry.path()).ok()?));
        }
    } else {
        let own = path.file_name()?;
        files.push(stamp(own.to_os_string(), &meta));
        let stem = format!("{}.", path.file_stem()?.to_str()?.to_lowercase());
        // SQLite names its log and journal after the whole name (`data-wal` for `data`).
        let sqlite = format!("{}-", own.to_str()?.to_lowercase());
        let dir = path.parent().filter(|d| !d.as_os_str().is_empty()).unwrap_or(std::path::Path::new("."));
        for entry in std::fs::read_dir(dir).ok()? {
            let entry = entry.ok()?;
            let name = entry.file_name();
            let Some(lower) = name.to_str().map(str::to_lowercase) else { continue };
            // SQLite's shared-memory index changes as readers come and go, not with the data.
            if name != own && (lower.starts_with(&stem) || lower.starts_with(&sqlite)) && !lower.ends_with("-shm") {
                files.push(stamp(name, &std::fs::metadata(entry.path()).ok()?));
            }
        }
    }
    files.sort_by(|a, b| a.name.cmp(&b.name));
    Some(files)
}

/// Which of the reads kept (`kept`: each one's bytes and whether the job spares it, least recently
/// used first) to drop, by place in ascending order: the least recently used not spared, one at a
/// time, while what is still kept lowers the share of memory a job plans for
/// ([`rustgis_data::memory::share`]) on a computer with `memory` bytes, `free` free (with all of
/// them held), `held` held by the session (without them) and `reserved` reserved by running jobs.
fn dropped(memory: Option<u64>, free: Option<u64>, held: u64, reserved: u64, kept: &[(u64, bool)]) -> Vec<usize> {
    let total: u64 = kept.iter().map(|(bytes, _)| bytes).sum();
    // The share with only `kept_bytes` of them kept: those count as held, and the rest as free.
    let share_with = |kept_bytes: u64| {
        let freed = total.saturating_sub(kept_bytes);
        // Reserved after what is freed, so a reservation past what is free now still counts.
        let free = free.map(|f| f.saturating_add(freed).saturating_sub(reserved));
        rustgis_data::memory::share(memory, held.saturating_add(kept_bytes), free)
    };
    let full = share_with(0);
    let mut left = total;
    let mut gone = Vec::new();
    for (at, (bytes, spared)) in kept.iter().enumerate() {
        if left == 0 || share_with(left) >= full {
            break;
        }
        if !spared {
            left = left.saturating_sub(*bytes);
            gone.push(at);
        }
    }
    gone
}

impl KeptRead {
    fn lock(&self) -> std::sync::MutexGuard<'_, Vec<Kept>> {
        self.kept.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The read kept of `l`, when it is still a read of the layer and its file as they are now.
    fn get(&self, l: &Layer, key: &Key) -> Option<(Dataset, Unreadable)> {
        if !self.lock().iter().any(|k| k.key == *key) {
            return None;
        }
        // Opening the source to look at its header may take a moment: not while others wait.
        let fields = l.whole_read_fields().ok()?;
        let mut kept = self.lock();
        // A command recording its inputs takes only a read that recorded them.
        let recording = rustgis_data::provenance::active();
        let at = kept.iter().position(|k| k.key == *key && k.fields == fields && (!recording || k.inputs.is_some()))?;
        let hit = kept.remove(at);
        if let Some(inputs) = hit.inputs.as_ref().filter(|_| recording) {
            rustgis_data::provenance::record(inputs.iter().cloned());
        }
        let found = (hit.dataset.clone(), hit.unread.clone());
        kept.push(hit);
        Some(found)
    }

    /// `l` read whole: the read kept of it, or `read()`, kept when it fits. An
    /// earlier read of `l` that no longer is goes before `read()` starts, so the two are never
    /// held together.
    pub(crate) fn read(
        &self,
        l: &Layer,
        read: impl FnOnce() -> Result<(Dataset, Unreadable), String>,
    ) -> Result<(Dataset, Unreadable), String> {
        let key = Key::of(l);
        if let Some(found) = key.as_ref().and_then(|key| self.get(l, key)) {
            return Ok(found);
        }
        // Stale: its layer as it was, or its file before it changed.
        let stale = self.take(|k| k.key.same_layer(l));
        drop(stale);
        #[cfg(test)]
        self.reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let (read, inputs) = if rustgis_data::provenance::active() {
            let (read, inputs) = rustgis_data::provenance::snapshot(read);
            rustgis_data::provenance::record(inputs.iter().cloned());
            (read, Some(inputs))
        } else {
            (read(), None)
        };
        let (dataset, unread) = read?;
        // Looked at again after the read: a file that changed while it was read isn't kept.
        if let Some(key) = key.filter(|k| Key::of(l).is_some_and(|now| now == *k))
            && let Ok(fields) = l.whole_read_fields()
        {
            let bytes = dataset.features.held_bytes() as u64;
            self.keep(Kept { key, fields, bytes, dataset: dataset.clone(), unread: unread.clone(), inputs });
        }
        Ok((dataset, unread))
    }

    /// Keeps `new` when it can be kept without lowering the share of memory a job plans for
    /// ([`KeptRead::make_way`]), the least recently used reads of other layers giving way first.
    fn keep(&self, new: Kept) {
        let (id, instance) = (new.key.id, new.key.instance);
        let mut kept = self.lock();
        // Two tools that ran together may both have read it.
        let gone: Vec<Kept> = kept.extract_if(.., |k| k.key.id == id && k.key.instance == instance).collect();
        kept.push(new);
        drop(kept);
        drop(gone);
        // The others give way first. This one is spared while the reading tool holds it (`in_use`);
        // the pass after the command judges it again.
        self.make_way(|i, n| (i, n) == (id, instance));
    }

    /// Drops the least recently used read of a layer `keeps` doesn't accept while what is kept
    /// lowers the share of memory a job plans for ([`rustgis_data::memory::share`]), so keeping
    /// reads never turns a run that fitted into a refusal. Run after each command, as what the
    /// session holds and the computer has free change, before a tool reads, and as a read is kept,
    /// sparing that read. A read a running tool holds is spared too: dropping it frees nothing.
    pub(crate) fn make_way(&self, keeps: impl Fn(u32, u64) -> bool) {
        if self.lock().is_empty() {
            return;
        }
        // Asks the system: not under the lock.
        let (memory, free, held) = (rustgis_data::memory::physical(), rustgis_data::memory::available(), rustgis_data::memory::held());
        // Output jobs running now have reserved isn't free yet, whatever the system says.
        let reserved = rustgis_data::memory::reserved();
        let mut kept = self.lock();
        // Where the memory or the free memory isn't known, the limits other jobs plan with can't
        // see what keeping costs: nothing is kept.
        if memory.is_none() || free.is_none() {
            let gone = std::mem::take(&mut *kept);
            drop(kept);
            drop(gone);
            return;
        }
        // A read a running tool still holds frees nothing when dropped: it stays, and counts as held.
        let in_use = |k: &Kept| k.dataset.features.allocation_key().strong_count() > 1;
        let sizes: Vec<(u64, bool)> = kept.iter().map(|k| (k.bytes, keeps(k.key.id, k.key.instance) || in_use(k))).collect();
        let mut gone = Vec::new();
        // From the last, so each place still names the read it did.
        for at in dropped(memory, free, held, reserved, &sizes).into_iter().rev() {
            if at < kept.len() {
                gone.push(kept.remove(at));
            }
        }
        drop(kept);
        drop(gone);
    }

    /// Takes the reads `which` picks out, to drop them once the lock is let go.
    fn take(&self, which: impl Fn(&Kept) -> bool) -> Vec<Kept> {
        self.lock().extract_if(.., |k| which(k)).collect()
    }

    /// Drops the reads of layers no map of `project` holds now as they were read: removed, replaced
    /// by another of the same id, reloaded, or loaded into memory.
    pub(crate) fn retain_layers(&self, project: &crate::project::Project) {
        let layers = || project.maps.iter().flat_map(|m| &m.layers);
        drop(self.take(|k| !layers().any(|l| k.key.same_layer(l) && k.key.revision == l.replacement_revision() && l.is_streamed())));
    }

    /// What the reads kept hold, in bytes.
    pub(crate) fn bytes(&self) -> u64 {
        self.lock().iter().map(|k| k.bytes).sum()
    }

    /// Drops every read kept.
    pub(crate) fn clear(&self) {
        // Freed once the lock is let go.
        let gone = std::mem::take(&mut *self.lock());
        drop(gone);
    }
}

#[cfg(test)]
mod tests {
    use crate::Session;
    use rustgis_data::{Coord, Dataset, Field, FieldType, Geometry, GeometryType, Value};
    use serde_json::json;
    use std::sync::atomic::Ordering;

    fn points() -> Dataset {
        let mut ds = Dataset::new("pts", GeometryType::Point, vec![Field::new("value", FieldType::Double)]);
        for i in 0..200u32 {
            ds.push_next(Some(Geometry::Point(Coord::new(f64::from(i % 20), f64::from(i / 20)))), vec![Value::Float(f64::from(i))]);
        }
        ds
    }

    /// A read is kept while the share of memory a job plans for stays as it would be without it;
    /// otherwise the least recently used not spared go, until it is.
    #[test]
    fn reads_are_kept_while_a_jobs_share_stays_whole() {
        const GIB: u64 = 1 << 30;
        // 16 GiB, 1 GiB held, 12 GiB free: a 2.5 GiB read leaves the quarter (4 GiB) whole.
        assert!(super::dropped(Some(16 * GIB), Some(12 * GIB), GIB, 0, &[(5 * GIB / 2, false)]).is_empty());
        // 4 GiB: 1.5 GiB kept leaves 0.5 GiB of the 3 GiB RustGIS plans to use, under the 1 GiB quarter.
        assert_eq!(super::dropped(Some(4 * GIB), Some(2 * GIB), GIB, 0, &[(3 * GIB / 2, false)]), [0]);
        // 8 GiB, 2 GiB held: three 1 GiB reads lower the 2 GiB quarter, two don't. The least recently
        // used goes, and no more.
        assert_eq!(super::dropped(Some(8 * GIB), Some(5 * GIB), 2 * GIB, 0, &[(GIB, false), (GIB, true), (GIB, false)]), [0]);
        // A read the job spares stays, though it lowers the share: the next not spared goes instead.
        assert_eq!(super::dropped(Some(8 * GIB), Some(5 * GIB), 2 * GIB, 0, &[(GIB, true), (GIB, false), (GIB, false)]), [1]);
        // Reserved past what is free: the reservation still counts once a read is freed, so both go.
        const MIB: u64 = 1 << 20;
        assert_eq!(
            super::dropped(Some(4096 * MIB), Some(128 * MIB), 1280 * MIB, 1280 * MIB, &[(1280 * MIB, false), (256 * MIB, false)]),
            [0, 1]
        );
    }

    /// A file's stamp covers its companions: a write-ahead log, not SQLite's shared-memory index
    /// or another file in the folder.
    #[test]
    fn a_companion_file_changes_the_stamp() {
        let dir = std::env::temp_dir().join(format!("rustgis-kept-stamps-{}-{}", std::process::id(), crate::project_log::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pts.gpkg");
        std::fs::write(&path, "a").unwrap();
        let before = super::stamps(&path).unwrap();
        std::fs::write(dir.join("other.gpkg"), "b").unwrap();
        std::fs::write(dir.join("pts.gpkg-shm"), "c").unwrap();
        assert!(super::stamps(&path).unwrap() == before, "another file and the shared-memory index aren't the data");
        std::fs::write(dir.join("pts.gpkg-wal"), "d").unwrap();
        assert!(super::stamps(&path).unwrap() != before, "a write-ahead log is");
        // A file without an extension: SQLite's log is named after the whole name.
        let bare = dir.join("data");
        std::fs::write(&bare, "e").unwrap();
        let before = super::stamps(&bare).unwrap();
        std::fs::write(dir.join("data-shm"), "f").unwrap();
        assert!(super::stamps(&bare).unwrap() == before, "the shared-memory index isn't the data");
        std::fs::write(dir.join("data-wal"), "g").unwrap();
        assert!(super::stamps(&bare).unwrap() != before, "the log of a file without an extension is");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Tools that follow one another on a layer read in place read its file once, with the same
    /// result and notices as the first; a change to the file, and removing the layer, end that.
    #[test]
    fn tools_that_follow_read_a_layer_once() {
        // Where the memory or the free memory isn't known (the browser, a container) nothing is kept: each tool
        // reads the file.
        let known = rustgis_data::memory::physical().is_some() && rustgis_data::memory::available().is_some();
        let dir = std::env::temp_dir().join(format!("rustgis-kept-read-{}-{}", std::process::id(), crate::project_log::now_ms()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("pts.gpkg");
        let mut s = Session::new(crate::Project::default());
        s.map_mut().add_dataset(points());
        s.run("share.exportLayer", &json!({"layer": "pts", "path": path})).unwrap();
        let mut s = Session::new(crate::Project::default());
        s.run("layer.addData", &json!({"path": path, "name": "pts", "stream": true})).unwrap();
        assert!(s.map().layer_by_name("pts").unwrap().is_streamed());
        let counter = std::sync::Arc::clone(&s.kept_read.reads);
        let reads = || counter.load(Ordering::Relaxed);
        let buffer = |s: &mut Session, out: &str| {
            let mark = s.notice_mark();
            let cmd = json!({"tool": "buffer", "params": {"input": "pts", "distance": 0.25, "output": out}});
            s.run("gp.run", &cmd).unwrap();
            let said: Vec<String> = s.notices_since(mark).iter().map(|n| n.text.replace(out, "OUT")).collect();
            // The file is among the inputs the command's log records, read or taken.
            let logged = s.log.entries().last().unwrap().inputs.iter().any(|i| i.path.ends_with("pts.gpkg"));
            (s.map().layer_by_name(out).unwrap().dataset.features.clone(), said, logged)
        };

        let first = buffer(&mut s, "b1");
        assert_eq!(reads(), 1);
        if !known {
            assert_eq!(s.kept_read.bytes(), 0);
            assert_eq!(buffer(&mut s, "b2"), first);
            assert_eq!(reads(), 2, "nothing kept where the memory isn't known");
            drop(s);
            std::fs::remove_dir_all(dir).unwrap();
            return;
        }
        assert!(s.kept_read.bytes() > 0);
        let second = buffer(&mut s, "b2");
        assert_eq!(reads(), 1, "the second tool takes the kept read");
        assert_eq!(first.0.len(), 200);
        assert!(first.2, "the read records the file it opened");
        assert_eq!(first, second);

        // The file changes (here only its time): read again.
        let later = std::fs::metadata(&path).unwrap().modified().unwrap() + std::time::Duration::from_secs(5);
        std::fs::File::options().write(true).open(&path).unwrap().set_modified(later).unwrap();
        assert_eq!(buffer(&mut s, "b3"), first);
        assert_eq!(reads(), 2, "a changed file is read again");

        // Read while the log was off, it can't say what was read: a logged tool reads again.
        let touch = |secs| {
            let later = std::fs::metadata(&path).unwrap().modified().unwrap() + std::time::Duration::from_secs(secs);
            std::fs::File::options().write(true).open(&path).unwrap().set_modified(later).unwrap();
        };
        touch(5);
        s.log.set_on(false);
        let _ = buffer(&mut s, "b4");
        assert_eq!(reads(), 3);
        s.log.set_on(true);
        assert_eq!(buffer(&mut s, "b5"), first);
        assert_eq!(reads(), 4, "a read that recorded no inputs isn't taken by a command that records them");

        s.run("layer.remove", &json!({"layer": "pts"})).unwrap();
        assert_eq!(s.kept_read.bytes(), 0, "a removed layer's read goes");
        drop(s);
        std::fs::remove_dir_all(dir).unwrap();
    }
}
