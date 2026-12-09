//! Append-only recovery files. A checkpoint creates its journal before installing the copy.
//! The previous journal stays available until the new copy is durable.

use std::fs::{File, OpenOptions};
use std::io::{self, BufRead, BufReader, Read, Seek, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use rustgis_engine::Session;
use rustgis_engine::analysis::control::Control;
use rustgis_engine::journal::{ENTRY_BYTES, Refusal, Replay};
use serde::{Deserialize, Serialize};

use super::Recovery;

const VERSION: u32 = 3;
const RESUME_PREFIX: &[u8] = b"{\"resume_offset\":";
const GAP_CLEAR: u64 = u64::MAX;
const FILE_BYTES: u64 = 64 << 20;
/// Why replay stopped when the journal itself can't be read past a point.
const DAMAGED: &str = "the record of your changes is damaged";
pub(super) const QUEUE_BYTES: usize = 1 << 20;

/// A recovery copy covers exactly this prefix of the journal beside it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Anchor {
    pub(super) id: u64,
    pub(super) position: u64,
    pub(super) state: u64,
}

#[derive(Deserialize, Serialize)]
struct Header {
    version: u32,
    rustgis: String,
    id: u64,
    position: u64,
}

/// An adopted journal switches from the old session's state IDs to the IDs assigned
/// to the recovered Undo history in the new live session.
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Resume {
    resume_offset: u64,
}

fn path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("commands-{id}.journal"))
}

fn gap_path(dir: &Path, id: u64) -> PathBuf {
    dir.join(format!("commands-{id}.gap"))
}

pub(super) fn remove(dir: &Path, anchor: Anchor) -> io::Result<()> {
    let remove_file = |path| match std::fs::remove_file(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    };
    let journal = remove_file(path(dir, anchor.id));
    journal.and(remove_file(gap_path(dir, anchor.id)))
}

fn create_private(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.create_new(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.mode(0o600);
    }
    options.open(path)
}

pub(super) fn sync_folder(dir: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        File::open(dir)?.sync_all()
    }
    #[cfg(not(unix))]
    {
        // As with project saves, Windows leaves directory durability to the filesystem.
        let _ = dir;
        Ok(())
    }
}

fn sync_created(dir: &Path, file: &File) -> io::Result<()> {
    file.sync_all()?;
    sync_folder(dir)
}

/// Each queued record owns its charge until the writer takes it off the queue.
pub(super) struct Queued {
    pub(super) bytes: Vec<u8>,
    budget: Arc<AtomicUsize>,
}

impl Queued {
    pub(super) fn new(bytes: Vec<u8>, budget: &Arc<AtomicUsize>) -> Option<Self> {
        let size = bytes.capacity().saturating_add(128);
        budget
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |used| {
                let next = used.saturating_add(size);
                (next <= QUEUE_BYTES).then_some(next)
            })
            .ok()?;
        Some(Self { bytes, budget: budget.clone() })
    }
}

impl Drop for Queued {
    fn drop(&mut self) {
        self.budget.fetch_sub(self.bytes.capacity().saturating_add(128), Ordering::Relaxed);
    }
}

#[derive(Default)]
pub(super) struct Writer {
    id: u64,
    position: u64,
    file: Option<File>,
    bytes: u64,
    stopped: bool,
    gap: Option<File>,
    gap_durable: bool,
}

impl Writer {
    /// Whether the first missing change was already marked on disk.
    pub(super) fn gap_recorded(&self) -> bool {
        self.gap_durable
    }

    pub(super) fn resume(&mut self, dir: &Path, offset: u64) -> Result<(), String> {
        let changed = || tl!("The saved changes were modified while RustGIS was restoring them.").to_string();
        let file = self.file.as_mut().ok_or_else(changed)?;
        if file.seek(io::SeekFrom::End(0)).map_err(|e| e.to_string())? != self.bytes {
            return Err(changed());
        }
        let gap = self.gap.as_mut().ok_or_else(changed)?;
        let mut bytes = [0; 8];
        gap.rewind().and_then(|()| gap.read_exact(&mut bytes)).map_err(|e| e.to_string())?;
        if u64::from_le_bytes(bytes) != GAP_CLEAR {
            return Err(changed());
        }
        let marker = serde_json::to_vec(&Resume { resume_offset: offset }).map_err(|e| e.to_string())?;
        if marker.len() as u64 + 1 > FILE_BYTES.saturating_sub(self.bytes) {
            return Err(tl!("The record of your changes is full.").to_string());
        }
        if !self.append(dir, &marker)? {
            return Err(changed());
        }
        Ok(())
    }

    /// Starts an identity unused by either live or parked copies.
    pub(super) fn anchor(&mut self, dir: &Path, state: u64) -> Anchor {
        if self.id == 0 {
            let time = super::SystemTime::now().duration_since(super::UNIX_EPOCH).unwrap_or_default();
            let mut id = u64::try_from(time.as_nanos()).unwrap_or(u64::MAX).max(1);
            while path(dir, id).exists() || gap_path(dir, id).exists() {
                id = id.wrapping_add(1).max(1);
            }
            self.id = id;
        }
        Anchor { id: self.id, position: self.position, state }
    }

    /// Identifies a journal for retirement without reserving a new identity.
    pub(super) fn existing_anchor(&self) -> Option<Anchor> {
        (self.id != 0).then_some(Anchor { id: self.id, position: self.position, state: 0 })
    }

    pub(super) fn reset(&mut self, dir: &Path) {
        self.file = None;
        self.gap = None;
        if let Some(anchor) = self.existing_anchor()
            && let Err(e) = remove(dir, anchor)
        {
            log::warn!("autosave: could not remove a recovery journal: {e}");
        }
        *self = Self::default();
    }

    /// An anchored copy always has a durable header, even before the first edit.
    pub(super) fn start(&mut self, dir: &Path) -> io::Result<()> {
        if self.file.is_none() {
            let header = Header { version: VERSION, rustgis: env!("CARGO_PKG_VERSION").into(), id: self.id, position: self.position };
            let mut line = serde_json::to_vec(&header)?;
            line.push(b'\n');
            let mut file = create_private(&path(dir, self.id))?;
            file.write_all(&line)?;
            // Allocate the gap position before accepting the base, so marking a gap
            // needs no allocation or new directory entry when the disk is full.
            let mut gap = create_private(&gap_path(dir, self.id))?;
            gap.write_all(&GAP_CLEAR.to_le_bytes())?;
            gap.sync_all()?;
            sync_created(dir, &file)?;
            self.gap = Some(gap);
            self.bytes = line.len() as u64;
            self.file = Some(file);
        }
        Ok(())
    }

    /// Keep the synced prefix and say where edits began going missing, even after a restart.
    pub(super) fn stop(&mut self) -> io::Result<()> {
        if self.id == 0 || self.gap_durable {
            return Ok(());
        }
        self.stopped = true;
        let file = self.gap.as_mut().ok_or_else(|| io::Error::other(tl!("Its file isn't open.").to_string()))?;
        file.rewind()?;
        file.write_all(&self.position.to_le_bytes())?;
        file.sync_all()?;
        self.gap_durable = true;
        Ok(())
    }

    /// A failed write leaves its synced prefix in place and never appends past a possible torn line.
    /// Returns whether the entry reached disk.
    pub(super) fn append(&mut self, dir: &Path, bytes: &[u8]) -> Result<bool, String> {
        if self.id == 0 {
            return Ok(false);
        }
        if self.stopped {
            return self.stop().map(|()| false).map_err(|e| {
                crate::i18n::fmt("The record of which changes are missing couldn't be saved. {error}", &[("error", &e.to_string())])
            });
        }
        self.append_inner(dir, bytes).map(|()| true).map_err(|error| {
            if let Err(gap) = self.stop() {
                log::warn!("autosave: could not record the gap: {gap}");
            }
            error.to_string()
        })
    }

    fn append_inner(&mut self, dir: &Path, bytes: &[u8]) -> io::Result<()> {
        self.start(dir)?;
        let size = bytes.len() as u64 + 1;
        if size > FILE_BYTES.saturating_sub(self.bytes) {
            return Err(io::Error::other(tl!("The record of your changes is full.").to_string()));
        }
        let file = self.file.as_mut().ok_or_else(|| io::Error::other(tl!("The record of your changes couldn't be opened.").to_string()))?;
        file.write_all(bytes)?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        self.position += 1;
        self.bytes += size;
        Ok(())
    }
}

fn open_record(path: &Path, write: bool) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(write);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt as _;
        options.custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32);
    }
    if !std::fs::symlink_metadata(path)?.file_type().is_file() {
        return Err(io::Error::other("the recovery journal is not a regular file"));
    }
    let file = options.open(path)?;
    if file.metadata()?.is_file() { Ok(file) } else { Err(io::Error::other("the recovery journal is not a regular file")) }
}

/// Restore works with read-only files too, but it can only continue a writable journal.
fn open_for_restore(path: &Path, resume: bool) -> io::Result<(File, bool)> {
    if resume && let Ok(file) = open_record(path, true) {
        return Ok((file, true));
    }
    open_record(path, false).map(|file| (file, false))
}

#[derive(Default)]
pub(super) struct Replayed {
    pub(super) count: usize,
    pub(super) stopped: Option<Refusal>,
    pub(super) resume: Option<Writer>,
}

impl Replayed {
    pub(super) fn stop(&mut self, reason: &str) {
        self.stopped = Some(Refusal { command: String::new(), reason: reason.into(), external: false });
    }
}

#[derive(Debug)]
pub(super) enum ReplayError {
    Unavailable,
    Newer,
}

/// Reads at most one entry at a time. A line without its ending newline was never a complete
/// entry. Recognize the header before replaying anything, including when the base covers a prefix.
pub(super) fn replay(dir: &Path, about: &Recovery, session: &mut Session, control: &Arc<Control>) -> Result<Replayed, ReplayError> {
    let mut result = Replayed::default();
    let Some(anchor) = about.journal else { return Ok(result) };
    let (file, writable) = match open_for_restore(&path(dir, anchor.id), about.file_stamp.is_some()) {
        Ok(opened) => opened,
        Err(e) => {
            log::warn!("autosave: could not open the journal: {e}");
            return Err(ReplayError::Unavailable);
        }
    };
    let size = file.metadata().map_or(FILE_BYTES + 1, |m| m.len());
    if size > FILE_BYTES {
        result.stop("the record of your changes is too large");
        return Ok(result);
    }
    let mut reader = BufReader::new(file.take(FILE_BYTES));
    let mut line = Vec::new();
    let complete = |line: &[u8]| line.last() == Some(&b'\n');
    if reader.by_ref().take(1024).read_until(b'\n', &mut line).is_err() || !complete(&line) {
        result.stop(DAMAGED);
        return Ok(result);
    }
    let Ok(header) = serde_json::from_slice::<Header>(&line) else {
        result.stop(DAMAGED);
        return Ok(result);
    };
    if rustgis_engine::plugins::manifest::version_parts(&header.rustgis).is_none() {
        result.stop(DAMAGED);
        return Ok(result);
    }
    if header.version > VERSION || rustgis_engine::plugins::manifest::version_cmp(&header.rustgis, env!("CARGO_PKG_VERSION")).is_gt() {
        return Err(ReplayError::Newer);
    }
    if header.version == 0 || header.id != anchor.id || header.position > anchor.position {
        result.stop(DAMAGED);
        return Ok(result);
    }

    let (gap, gap_file, gap_writable) = match open_for_restore(&gap_path(dir, anchor.id), writable) {
        Ok((mut file, writable)) => {
            let mut bytes = [0; 8];
            if file.read_exact(&mut bytes).is_err() {
                result.stop(DAMAGED);
                return Ok(result);
            }
            let at = u64::from_le_bytes(bytes);
            ((at != GAP_CLEAR).then_some(at), file, writable)
        }
        Err(e) => {
            log::warn!("autosave: could not read the journal gap: {e}");
            result.stop(DAMAGED);
            return Ok(result);
        }
    };
    let mut position = header.position;
    let mut replay = Replay::new(anchor.state, session);
    let progress = rustgis_engine::analysis::control::install_progress(Some(control.clone()));
    use rustgis_engine::data::progress;
    progress::begin(usize::try_from(size).unwrap_or(usize::MAX));

    let mut eof = false;
    loop {
        if gap.is_some_and(|last| position >= last) {
            result.stop("some changes couldn't be kept");
            break;
        }
        line.clear();
        let consumed = match reader.by_ref().take((ENTRY_BYTES + 2) as u64).read_until(b'\n', &mut line) {
            Ok(0) => {
                eof = true;
                break;
            }
            Ok(n) if n > ENTRY_BYTES + 1 => {
                result.stop(DAMAGED);
                break;
            }
            Ok(_) if !complete(&line) => break,
            Ok(n) => n,
            Err(_) => {
                result.stop(DAMAGED);
                break;
            }
        };
        position += 1;
        if position <= anchor.position {
            continue;
        }
        if progress::step(consumed).is_err() {
            result.stop("you cancelled");
            break;
        }
        if header.version == VERSION && about.file_stamp.is_some() && line.starts_with(RESUME_PREFIX) {
            if serde_json::from_slice::<Resume>(&line).is_ok_and(|marker| replay.continue_after_restore(session, marker.resume_offset)) {
                continue;
            }
            result.stop(DAMAGED);
            break;
        }
        let ctl = control.clone();
        let step = progress::without_counting(|| {
            rustgis_engine::data::source::remote::with_still(Arc::new(move || !ctl.is_cancelled()), || replay.step(session, &line))
        });
        match step {
            Ok(()) => result.count += 1,
            Err(refusal) => {
                result.stopped = Some(refusal);
                break;
            }
        }
    }
    if (position < anchor.position || gap.is_some()) && result.stopped.is_none() {
        result.stop(DAMAGED);
    }
    if eof && result.stopped.is_none() && header.version == VERSION && writable && gap_writable {
        result.resume = Some(Writer {
            id: anchor.id,
            position,
            file: Some(reader.into_inner().into_inner()),
            bytes: size,
            gap: Some(gap_file),
            ..Writer::default()
        });
    }
    drop(progress);
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustgis_engine::{Project, journal::Recorded};
    use serde_json::{Value, json};
    use std::sync::Mutex;

    #[test]
    fn each_synced_edit_recovers_and_a_torn_tail_is_ignored() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut live = Session::new(Project::default());
        live.run("layer.template", &json!({"template":"points","name":"Sites"})).unwrap();
        let base = live.project.clone();
        let bytes = Arc::new(Mutex::new(None));
        let captured = bytes.clone();
        live.on_journal = Some(Box::new(move |_, event| {
            if let Recorded::Entry { bytes, checkpoint: false, .. } = event {
                *captured.lock().unwrap() = Some(bytes);
            }
        }));
        let mut writer = Writer::default();
        let about = Recovery { journal: Some(writer.anchor(dir, live.state())), ..Recovery::default() };
        let recover = |count: usize, live: &Session| {
            let mut recovered = Session::new(base.clone());
            let result = replay(dir, &about, &mut recovered, &Control::new()).unwrap();
            assert_eq!(result.count, count);
            assert!(result.stopped.is_none());
            assert_eq!(recovered.project.clone().recovery_text().unwrap(), live.project.clone().recovery_text().unwrap());
            let points = |s: &Session| s.map().layer_by_name("Sites").unwrap().dataset.features.clone();
            assert_eq!(points(&recovered), points(live));
            recovered.run("edit.undo", &Value::Null).unwrap();
            assert_eq!(points(&recovered).len(), count - 1);
        };
        for i in 1..=3 {
            live.run("edit.addFeature", &json!({"layer":"Sites","geometry":{"type":"Point","coordinates":[i, i]}})).unwrap();
            writer.append(dir, &bytes.lock().unwrap().take().unwrap()).unwrap();
            recover(i, &live);
        }
        let file = writer.file.as_mut().unwrap();
        file.write_all(b"{\"command\":").unwrap();
        file.sync_all().unwrap();
        recover(3, &live);
    }

    #[test]
    fn journal_full_preserves_its_synced_position() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut writer = Writer::default();
        let anchor = writer.anchor(dir, 0);
        writer.append(dir, b"{}").unwrap();
        writer.bytes = FILE_BYTES;
        let error = writer.append(dir, b"{\"edit\":2}").unwrap_err();
        assert_eq!(error, "The record of your changes is full.");
        writer.append(dir, b"{\"edit\":3}").unwrap();
        assert_eq!(writer.anchor(dir, 0).position, 1);
        let text = std::fs::read_to_string(path(dir, anchor.id)).unwrap();
        assert_eq!(text.lines().count(), 2);
    }

    #[test]
    fn a_durable_gap_keeps_the_synced_prefix_and_a_short_prefix_is_reported() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut live = Session::new(Project::new("Base"));
        let mut restored = Session::new(live.project.clone());
        let recorded = Arc::new(Mutex::new(None));
        let out = recorded.clone();
        live.on_journal = Some(Box::new(move |_, event| *out.lock().unwrap() = Some(event)));
        let mut writer = Writer::default();
        let anchor = writer.anchor(dir, live.state());
        writer.start(dir).unwrap();
        let control = Control::stoppable();
        control.cancel();
        let empty = Recovery { journal: Some(anchor), ..Recovery::default() };
        assert!(replay(dir, &empty, &mut restored, &control).unwrap().stopped.is_none());
        live.run("project.rename", &json!({"name":"First edit"})).unwrap();
        let Recorded::Entry { bytes, .. } = recorded.lock().unwrap().take().unwrap() else { panic!("no entry") };
        writer.append(dir, &bytes).unwrap();
        let reserved = writer.gap.take();
        assert!(writer.stop().is_err() && !writer.gap_durable);
        writer.gap = reserved;
        writer.append(dir, b"{}").unwrap();
        assert!(writer.gap_durable);

        let about = Recovery { journal: Some(anchor), ..Recovery::default() };
        let result = replay(dir, &about, &mut restored, &Control::new()).unwrap();
        assert_eq!(result.count, 1);
        assert_eq!(restored.project.name, "First edit");
        assert!(result.stopped.unwrap().reason.contains("kept"));

        drop(writer);
        std::fs::remove_file(gap_path(dir, anchor.id)).unwrap();
        let missing_gap = replay(dir, &about, &mut restored, &Control::new()).unwrap();
        assert_eq!(missing_gap.count, 0);
        assert_eq!(missing_gap.stopped.unwrap().reason, DAMAGED);

        std::fs::write(gap_path(dir, anchor.id), GAP_CLEAR.to_le_bytes()).unwrap();
        let about = Recovery { journal: Some(Anchor { position: 2, ..anchor }), ..Recovery::default() };
        let result = replay(dir, &about, &mut restored, &Control::new()).unwrap();
        assert_eq!(result.count, 0);
        assert_eq!(result.stopped.unwrap().reason, DAMAGED);
    }

    #[test]
    fn hostile_and_newer_journals_preserve_the_base() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let mut s = Session::new(Project::new("Base"));
        let mut writer = Writer::default();
        let anchor = writer.anchor(dir, s.state());
        let about = Recovery { journal: Some(anchor), ..Recovery::default() };
        writer.append(dir, b"{}").unwrap();
        let result = replay(dir, &about, &mut s, &Control::new()).unwrap();
        assert_eq!(result.count, 0);
        assert!(result.stopped.unwrap().reason.contains("damaged"));
        drop(writer);
        let file = path(dir, anchor.id);
        let future = format!(
            "{}\n{{}}\n",
            serde_json::to_string(&Header { version: VERSION + 1, rustgis: env!("CARGO_PKG_VERSION").into(), id: anchor.id, position: 0 })
                .unwrap()
        );
        std::fs::write(&file, &future).unwrap();
        assert!(replay(dir, &about, &mut s, &Control::new()).is_err());
        assert_eq!(std::fs::read_to_string(file).unwrap(), future);
        assert_eq!(s.project.name, "Base");
    }
}
