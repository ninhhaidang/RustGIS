//! The desktop app's preferences, `prefs.json` in the settings folder: one JSON object of
//! string values. The desktop reads and writes it; the command line and Python read it for
//! `--use-saved-secrets` / `use_saved_secrets`.

use crate::{READ_BUDGET_KEY, READ_BUDGET_VERSION};
use rustgis_data::secrets::{Reporting, SecretStore};
use serde_json::{Map, Value};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Settings › Zoom › Point Scale: `v1:auto` or `v1:` and a scale's denominator.
pub const POINT_SCALE_KEY: &str = "point_zoom_scale";
/// The form of [`POINT_SCALE_KEY`] this version writes; another is a newer RustGIS's.
pub const POINT_SCALE_VERSION: &str = "v1:";

/// Settings › Zoom › Scale List: `v1:default`, or `v1:` and scale denominators separated by commas.
pub const SCALE_LIST_KEY: &str = "status_scale_list";
/// The form of [`SCALE_LIST_KEY`] this version writes; another is a newer RustGIS's.
pub const SCALE_LIST_VERSION: &str = "v1:";

/// Keys whose text starts with their version: a write finding another version's stored, with the
/// file locked, leaves it as it is.
const VERSIONED: &[(&str, &str)] =
    &[(READ_BUDGET_KEY, READ_BUDGET_VERSION), (POINT_SCALE_KEY, POINT_SCALE_VERSION), (SCALE_LIST_KEY, SCALE_LIST_VERSION)];

/// Versioned keys whose readers take their value with spaces around it, so the version check does too.
fn trims(key: &str) -> bool {
    key == POINT_SCALE_KEY || key == SCALE_LIST_KEY
}

pub const FILE: &str = "prefs.json";

static WRITE_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
#[path = "tests/released_files.rs"]
mod released_files;

/// Reads the desktop preferences. A missing file is normal; unreadable or malformed files
/// return an error without including any preference values in the diagnostic.
pub fn read() -> Result<Map<String, Value>, String> {
    match rustgis_data::dirs::config_dir() {
        Some(dir) => read_at(&dir.join(FILE)),
        None => Ok(Map::new()),
    }
}

/// Setting `key`: a value left to save ([`pending`]), else what is stored; none when it isn't
/// saved. An error when the file is there but can't be read now, so the setting may be saved. In a
/// malformed file none is: the next save sets it aside ([`write`]).
pub fn read_one(key: &str) -> Result<Option<String>, String> {
    rustgis_data::dirs::config_dir().map_or(Ok(None), |dir| read_one_in(&dir.join(FILE), key))
}

fn read_one_in(path: &Path, key: &str) -> Result<Option<String>, String> {
    if let Some(value) = pending_in(path, key) {
        return Ok(Some(value));
    }
    match std::fs::read(path) {
        Ok(bytes) => Ok(parse_preferences(&bytes).ok().and_then(|map| map.get(key)?.as_str().map(str::to_string))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("could not read preferences: {error}")),
    }
}

fn read_at(path: &Path) -> Result<Map<String, Value>, String> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Map::new()),
        Err(error) => return Err(format!("could not read preferences: {error}")),
    };
    parse_preferences(&bytes)
}

/// Parses only bytes successfully read, keeping malformed content distinct from I/O failures.
fn parse_preferences(bytes: &[u8]) -> Result<Map<String, Value>, String> {
    let value: Value = serde_json::from_slice(bytes)
        .map_err(|error| format!("invalid preferences JSON at line {}, column {}", error.line(), error.column()))?;
    match value {
        Value::Object(map) => Ok(map),
        _ => Err("preferences must be a JSON object".into()),
    }
}

/// Updates one desktop preference, preserving all others. A malformed file is set aside (see
/// [`set_aside`]) and a new one started: returns where it was put. An unreadable one is never
/// overwritten. The new file is written under a name of its own beside the old one, synced to
/// disk, then renamed over it, so a crash or power cut leaves the old file or the new one, never
/// a partly written one, and two copies of RustGIS saving at once never share a temporary file.
///
/// It reads, changes and writes the file under the lock [`update`] takes, so it never puts back
/// what another copy of RustGIS wrote meanwhile. While another copy holds that lock it writes
/// nothing and returns [`Updated::Busy`]: the value is kept to save, the latest of each key, and
/// [`retry_pending`] writes it later (a later write of the key replaces it).
pub fn write(key: &str, value: &str) -> Result<Updated, String> {
    let dir = rustgis_data::dirs::config_dir().ok_or("the settings folder isn't available")?;
    write_in(&dir.join(FILE), key, value)
}

/// [`write`] of the file at `path` (a test folder in tests). The write and what is left to save
/// change together under [`WRITE_LOCK`], so a value left to save is never older than one written
/// since.
fn write_in(path: &Path, key: &str, value: &str) -> Result<Updated, String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // Take the retry's baseline before trying the lock. If its holder saves and releases
    // just after a Busy result, reading afterward would mistake that save for the baseline.
    let base = if DROPPED_WHEN_OVERTAKEN.contains(&key) { stored_value(path, key) } else { None };
    let replaced = std::cell::Cell::new(false);
    let done = update_file_with(
        path,
        key,
        |_| Some(value.to_string()),
        |path| {
            replaced.set(true);
            sync_directory(path)
        },
    );
    let id = (path.to_path_buf(), key.to_string());
    let waiting = overtaken_waiting(path, key);
    let mut pending = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut refused = REFUSED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let superseded = pending.remove(&id).is_some();
    refused.remove(&id);
    let mut bases = BASES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    // A value left to save that this one replaces, failing before the file was replaced: this
    // one is left to save in its place (with the earlier one's baseline), so neither is lost.
    // So is one whose key, or one read again together with it, waits to be read again
    // ([`read_overtaken`]): it was chosen after the other copy's, which would else replace it.
    // Only a choice is saved then: the window's own corrections of such a setting wait
    // ([`waits_to_be_read_again`]).
    // Its baseline is the first read that works after it (the retry's, or `read_overtaken`'s),
    // so a save the other copy makes between this choice and that read can't be told from one
    // made before it: this choice is then written over it, as there was nothing to compare with.
    let keep_left = (superseded || waiting) && done.is_err() && !replaced.get();
    // Written, refused or failing here, it is no longer a retry that failed.
    if done != Ok(Updated::Busy) && !keep_left {
        FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
        bases.remove(&id);
    }
    match done {
        Err(_) if keep_left => {
            // The baseline this write read before the lock, when it could be read. When it
            // couldn't, the one an earlier value left to save has stays.
            if let Some(base) = base {
                bases.insert(id.clone(), base);
            }
            pending.insert(id, value.to_string());
        }
        // The pre-lock baseline is used only on Busy. An unreadable baseline leaves the
        // retry without a comparison, as before.
        Ok(Updated::Busy) => {
            match base {
                Some(base) => bases.insert(id.clone(), base),
                None => bases.remove(&id),
            };
            pending.insert(id, value.to_string());
        }
        // The file holds the requested value: say a future refusal of this key again.
        Ok(Updated::Saved(_) | Updated::Unchanged) => {
            SAID_NEWER.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
        }
        // What is stored is a newer RustGIS's: never written over, and not tried again this
        // session (a later write of the key tries once more).
        Ok(Updated::Newer) => {
            refused.insert(id, value.to_string());
        }
        _ => {}
    }
    done
}

type Values = Mutex<std::collections::BTreeMap<(PathBuf, String), String>>;

/// Values [`write`] couldn't save yet while another copy held the lock, by file and key: the
/// latest of each, tried again by [`retry_pending`].
static PENDING: Values = Mutex::new(std::collections::BTreeMap::new());

/// Values refused because a newer RustGIS stored the key in a form this version can't read:
/// kept for this session (a read of the setting gives them), never tried again.
static REFUSED: Values = Mutex::new(std::collections::BTreeMap::new());

/// Why the preferences at each path were saved without the lock, and whether that was said
/// ([`unlocked_once`]).
static UNLOCKED: Mutex<std::collections::BTreeMap<PathBuf, (String, bool)>> = Mutex::new(std::collections::BTreeMap::new());

/// Why the preferences were saved without the lock this session (a lock file that can't be
/// opened or isn't a regular file, a folder that can't be locked), the first time it is asked
/// after such a save happened; none after, and none while every save had the lock or none
/// without it was written (a value left as it was writes nothing, so it waits for the first save
/// that does). Without the lock, two copies of RustGIS saving at once can write over each
/// other's settings, which the app says once.
pub fn unlocked_once() -> Option<String> {
    let dir = rustgis_data::dirs::config_dir()?;
    unlocked_once_in(&dir.join(FILE))
}

fn unlocked_once_in(path: &Path) -> Option<String> {
    let mut unlocked = UNLOCKED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let (why, said) = unlocked.get_mut(path)?;
    (!std::mem::replace(said, true)).then(|| why.clone())
}

/// Values left to save whose last retry failed, with the error said: an error is said again
/// only when it changes (a sync failing after the file was replaced, after a read failure).
static FAILED: Mutex<std::collections::BTreeMap<(PathBuf, String), String>> = Mutex::new(std::collections::BTreeMap::new());

/// The settings a change left to save is dropped for, when another copy of RustGIS saved them
/// since ([`Retried::Overtaken`]): single values the window reads back when one is dropped
/// (`RustGisApp::reload_prefs`). A setting saved whole from a collection the window holds (the
/// connections, layout arrangements, recent coordinate systems, raster defaults, extensions, the
/// Assistant's settings) isn't here: dropping it would leave the window's copy to be saved over
/// the other copy's later anyway, and keeping both needs a merge like the data sources', so a
/// retry writes it as before. Nor, for now, are the single values the window doesn't read back:
/// the worldview and its detail, the ribbon minimized, the measurement units, the coordinate
/// readout's format and the GPU map setting. Dropped, the window would keep showing its own value
/// and save it again on its next change; a retry writes them as before, until `reload_prefs`
/// reads them back. Settings saved together are dropped together ([`SAVED_TOGETHER`]).
pub const DROPPED_WHEN_OVERTAKEN: &[&str] = &[
    "theme",
    "dark",
    "dark_fallback",
    "ui_scale",
    "language",
    "start_project",
    "last_project",
    "start_projection",
    "start_extent",
    "start_basemap",
    "ask_file_layers",
    "ask_packages_folder",
    "download_datum_grids",
    "sharp_tiles",
    POINT_SCALE_KEY,
    SCALE_LIST_KEY,
    READ_BUDGET_KEY,
];

/// Settings of [`DROPPED_WHEN_OVERTAKEN`] the window saves together: the theme's name, whether
/// it is dark ("auto" to follow the system) and the brightness used when the system's is
/// unknown. When another copy of RustGIS saved one of them since, the changes here left to save
/// to the others are dropped with it, so the file never mixes the two copies' choices (that
/// copy's theme name with this one's "follow the system"). They are still written one lock at a
/// time, so another copy saving between two of those writes can still split them: that is said
/// and read again like any key dropped.
const SAVED_TOGETHER: &[&[&str]] = &[&["theme", "dark", "dark_fallback"]];

/// Whether another copy of RustGIS saved a key since a change to it was left here: what the file
/// holds now (`now`, none when it doesn't parse) is neither what it held then (`base`, none when
/// the file couldn't be read then) nor this change's `value`.
fn saved_over(base: Option<&Option<Value>>, now: Option<Option<&Value>>, value: &str) -> bool {
    match (base, now) {
        (Some(base), Some(now)) => now != base.as_ref() && now != Some(&Value::String(value.to_string())),
        _ => false,
    }
}

/// What the file held for each key left to save when the change was left ([`write_in`]): none
/// for a key that wasn't there. A key with no entry was left while the file couldn't be read.
static BASES: Mutex<std::collections::BTreeMap<(PathBuf, String), Option<Value>>> = Mutex::new(std::collections::BTreeMap::new());

/// Keys left to save that another copy of RustGIS saved since, so they were dropped and the
/// other copy's value kept ([`read_overtaken`]).
static OVERTAKEN: Mutex<Vec<(PathBuf, String)>> = Mutex::new(Vec::new());

/// Settings the window reads again together when one of them is read again (its look:
/// `RustGisApp::reload_prefs`, whose test holds it to this list): the theme's three
/// ([`SAVED_TOGETHER`]) and the interface scale, which is read with the look but saved alone.
pub const READ_AGAIN_TOGETHER: &[&[&str]] = &[&["theme", "dark", "dark_fallback", "ui_scale"]];

/// Whether `key`, or one the window reads again together with it ([`READ_AGAIN_TOGETHER`]), waits
/// to be read again from the preferences at `path` ([`read_overtaken`]).
fn overtaken_waiting(path: &Path, key: &str) -> bool {
    let group = READ_AGAIN_TOGETHER.iter().find(|group| group.contains(&key)).copied().unwrap_or_default();
    let overtaken = OVERTAKEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    overtaken.iter().any(|(p, k)| p == path && (k == key || group.contains(&k.as_str())))
}

/// Whether `key`, or one the window reads again together with it, waits to be read again from
/// the preferences ([`read_overtaken`]). The window doesn't save its own correction of such a
/// setting meanwhile: a failed save of it would be kept as a choice (see `write_in`).
pub fn waits_to_be_read_again(key: &str) -> bool {
    rustgis_data::dirs::config_dir().is_some_and(|dir| overtaken_waiting(&dir.join(FILE), key))
}

/// Why [`read_overtaken`] couldn't read the preferences at each path when last asked.
static UNREAD: Mutex<std::collections::BTreeMap<PathBuf, String>> = Mutex::new(std::collections::BTreeMap::new());

/// What the preferences at `path` hold for `key`, read without the lock: `Some(None)` when the
/// key isn't there (or there is no file yet); none when the file can't be read or parsed.
fn stored_value(path: &Path, key: &str) -> Option<Option<Value>> {
    match std::fs::read(path) {
        Ok(bytes) => parse_preferences(&bytes).ok().map(|map| map.get(key).cloned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(None),
        Err(_) => None,
    }
}

/// Settings whose change left to save here was dropped, as another copy of RustGIS saved them
/// meanwhile ([`Retried::Overtaken`]), with the preferences that copy left.
#[derive(Clone, Debug, PartialEq)]
pub struct Overtaken {
    pub keys: Vec<String>,
    /// The whole file, from the one read that worked: a key it lacks isn't set.
    pub stored: Map<String, Value>,
}

impl Overtaken {
    /// What setting `key` is now: a value left to save since ([`pending`]), else what is stored.
    pub fn load(&self, key: &str) -> Option<String> {
        pending(key).or_else(|| self.stored.get(key).and_then(Value::as_str).map(str::to_string))
    }
}

/// Why [`read_overtaken`] can't give the settings yet.
#[derive(Clone, Debug, PartialEq)]
pub struct Unread {
    pub error: String,
    /// Whether it is another reason than the last call's, or the first since one that read: said
    /// and logged then, not on every try. A failed save isn't counted, even one with the same
    /// error: that is said as a failed save.
    pub changed: bool,
}

/// The settings overtaken since the last call that gave them, if any: what the app keeps of them
/// in memory is read again from what it gives, so a later save doesn't write the dropped value
/// back. When the preferences can't be read (why), the keys are kept for the next call: a read
/// that fails isn't a setting that was removed. Reads no file when no key is waiting.
pub fn read_overtaken() -> Result<Option<Overtaken>, Unread> {
    rustgis_data::dirs::config_dir().map_or(Ok(None), |dir| read_overtaken_in(&dir.join(FILE)))
}

fn read_overtaken_in(path: &Path) -> Result<Option<Overtaken>, Unread> {
    // Held through the read: a key added after it would be given with what it read before.
    let mut overtaken = OVERTAKEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    if !overtaken.iter().any(|(p, _)| p == path) {
        return Ok(None);
    }
    let mut unread = UNREAD.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let stored = read_at(path).map_err(|error| {
        let changed = unread.insert(path.to_path_buf(), error.clone()).as_ref() != Some(&error);
        Unread { error, changed }
    })?;
    unread.remove(path);
    // A value left to save with no baseline, as the file couldn't be read when it was left (one
    // chosen here while these waited, [`write_in`]), takes this read's unless the retry took one
    // first: another copy's save after it is then caught by the retry like any other, not
    // written over. One that copy made before this read, after the choice, can't be told apart.
    let pending = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut bases = BASES.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    for (id, _) in pending.iter().filter(|((p, key), _)| p == path && DROPPED_WHEN_OVERTAKEN.contains(&key.as_str())) {
        bases.entry(id.clone()).or_insert_with(|| stored.get(&id.1).cloned());
    }
    drop((pending, bases));
    let (mine, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut *overtaken).into_iter().partition(|(p, _)| p == path);
    *overtaken = rest;
    Ok(Some(Overtaken { keys: mine.into_iter().map(|(_, key)| key).collect(), stored }))
}

/// Keys whose refusal ([`newer_notice`]) has been said, so each is said once a session.
static SAID_NEWER: Mutex<std::collections::BTreeSet<(PathBuf, String)>> = Mutex::new(std::collections::BTreeSet::new());

/// The value of `key` left to save, if [`write`] left one (waiting for the lock, or refused for
/// a newer RustGIS's setting): newer than what the file holds for this session, so a read of
/// the setting gives it.
pub fn pending(key: &str) -> Option<String> {
    let dir = rustgis_data::dirs::config_dir()?;
    pending_in(&dir.join(FILE), key)
}

fn pending_in(path: &Path, key: &str) -> Option<String> {
    let id = (path.to_path_buf(), key.to_string());
    let pending = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&id).cloned();
    pending.or_else(|| REFUSED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&id).cloned())
}

/// [`newer_notice`] for `key` the first time it is refused this session; none after.
pub fn newer_notice_once(key: &str) -> Option<String> {
    let dir = rustgis_data::dirs::config_dir()?;
    newer_notice_once_in(&dir.join(FILE), key)
}

fn newer_notice_once_in(path: &Path, key: &str) -> Option<String> {
    let first = SAID_NEWER.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert((path.to_path_buf(), key.to_string()));
    first.then(|| newer_notice(key))
}

/// Writes again what [`write`] left to save. `wait` bounds how long it waits for another copy
/// to let go of the lock: zero on the UI thread (it never waits there), a second or two at exit.
/// Returns what each write tried came to (to report), and whether any is still left.
pub fn retry_pending(wait: std::time::Duration) -> (Vec<Retried>, Option<Left>) {
    retry_pending_why_in(None, wait)
}

/// [`retry_pending`] of the file at `only` alone when given: busy when the last pass found the
/// lock held, whatever error an earlier pass gave.
fn retry_pending_why_in(only: Option<&Path>, wait: std::time::Duration) -> (Vec<Retried>, Option<Left>) {
    let (said, left, busy) = retry_passes_in(only, wait);
    (said, left.then(|| if busy { Left::Busy } else { left_why(only) }))
}

/// What a write [`retry_pending`] tried came to.
#[derive(Clone, Debug, PartialEq)]
pub enum Retried {
    /// Saved; where a malformed file was set aside, if one was.
    Saved(Option<PathBuf>),
    /// Not saved, and why: a write that failed (still left, said again only when the error
    /// changes) or a newer RustGIS's setting (refused for good).
    Failed(String),
    /// Not saved, as another copy of RustGIS saved this key since the change was made here: that
    /// copy's value is kept and this one dropped ([`read_overtaken`]).
    Overtaken(String),
}

impl Retried {
    /// Whether it is a [`Retried::Failed`].
    pub fn is_failed(&self) -> bool {
        matches!(self, Retried::Failed(_))
    }
}

/// Why values are still left to save after [`retry_pending`].
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Left {
    /// Another copy of RustGIS kept its preferences busy (for one of them at least).
    Busy,
    /// Writing them failed.
    Failed,
}

/// Why what is left to save (of the file at `only` alone when given) is left: busy unless every
/// value left failed its last retry.
fn left_why(only: Option<&Path>) -> Left {
    let pending = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let failed = FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let mut left = pending.keys().filter(|(path, _)| only.is_none_or(|o| o == path)).peekable();
    if left.peek().is_some() && left.all(|id| failed.contains_key(id)) { Left::Failed } else { Left::Busy }
}

#[cfg(test)]
thread_local! {
    /// Run after each key a retry pass tried, given the key (in tests: another copy taking the
    /// lock partway through a pass).
    static AFTER_KEY: std::cell::RefCell<Option<Box<dyn FnMut(&str)>>> = const { std::cell::RefCell::new(None) };
}

/// [`retry_pending`], of the file at `only` alone when given (a test folder in tests): what each
/// write tried came to, and whether any is still left.
#[cfg(test)]
fn retry_pending_in(only: Option<&Path>, wait: std::time::Duration) -> (Vec<Retried>, bool) {
    let (said, left, _) = retry_passes_in(only, wait);
    (said, left)
}

/// [`retry_pending_in`], with whether its last pass found the lock held.
fn retry_passes_in(only: Option<&Path>, wait: std::time::Duration) -> (Vec<Retried>, bool, bool) {
    let todo = || -> Vec<((PathBuf, String), String)> {
        let pending = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        pending.iter().filter(|((path, _), _)| only.is_none_or(|o| o == path)).map(|(k, v)| (k.clone(), v.clone())).collect()
    };
    let mut said = Vec::new();
    // Nothing left (the usual case): no lock taken, no file read.
    if todo().is_empty() {
        return (said, false, false);
    }
    let start = web_time::Instant::now();
    loop {
        let mut busy = false;
        {
            // What is left is read and written under the same lock a write takes, so a value
            // written meanwhile is never put back with an older one.
            let _guard = WRITE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
            for ((path, key), value) in todo() {
                let id = (path.clone(), key.clone());
                #[cfg(test)]
                let tried = key.clone();
                // Dropped already in this pass with a setting saved together with it.
                if !PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).contains_key(&id) {
                    continue;
                }
                // A value left with no baseline (the file couldn't be read when it was left) takes
                // one now, before the lock is tried, as `write_in` does: a save another copy makes
                // after this read, or while it holds the lock, is then caught, not written over.
                let kept = BASES.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&id).cloned();
                let read_now = kept.is_none() && DROPPED_WHEN_OVERTAKEN.contains(&key.as_str());
                let base = kept.or_else(|| read_now.then(|| stored_value(&path, &key)).flatten());
                let group = SAVED_TOGETHER.iter().find(|group| group.contains(&key.as_str())).copied().unwrap_or_default();
                let mut overtaken = false;
                let mut replaced = false;
                // The others of its group left to save, when it is dropped: each with whether the
                // file holds its value already, read under the same lock.
                let mut siblings = Vec::new();
                let done = update_file_raw(
                    &path,
                    &key,
                    |held| {
                        let left = |other: &str| {
                            let other_id = (path.clone(), other.to_string());
                            let value = PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&other_id).cloned()?;
                            let base = BASES.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).get(&other_id).cloned();
                            let now = stored_value(&path, other);
                            Some((other.to_string(), value, base, now))
                        };
                        let others: Vec<_> = group.iter().filter(|other| **other != key).filter_map(|other| left(other)).collect();
                        // Another copy saved the key since the change was made here, or one saved
                        // together with it.
                        let own = DROPPED_WHEN_OVERTAKEN.contains(&key.as_str()) && saved_over(base.as_ref(), held, &value);
                        let with =
                            others.iter().any(|(_, value, base, now)| saved_over(base.as_ref(), now.as_ref().map(Option::as_ref), value));
                        // A value the file holds already isn't lost when dropped with its group.
                        let held_already = held == Some(Some(&Value::String(value.clone())));
                        if own || (with && !held_already) {
                            overtaken = true;
                            siblings = others
                                .into_iter()
                                .map(|(other, value, _, now)| {
                                    let held_already = now.as_ref().is_some_and(|now| now.as_ref() == Some(&Value::String(value)));
                                    (other, held_already)
                                })
                                .collect();
                            return None;
                        }
                        Some(value.clone())
                    },
                    |path| {
                        replaced = true;
                        sync_directory(path)
                    },
                );
                // Still left (busy, or failing before the file was replaced): the baseline read now
                // is kept for the next pass, so a save the lock's holder or another copy makes
                // meanwhile isn't taken for it.
                if read_now
                    && !replaced
                    && matches!(done, Ok(Updated::Busy) | Err(_))
                    && let Some(base) = base.clone()
                {
                    BASES.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id.clone(), base);
                }
                if done == Ok(Updated::Busy) {
                    busy = true;
                    break;
                }
                // A sync error after replacement is reported without replaying a committed write.
                if done.is_ok() || replaced {
                    PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
                    BASES.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
                }
                match done {
                    // Another copy's later save of the key is kept: this change is dropped, said,
                    // and kept for the app to read the key again. So are the others of its group
                    // left to save, at once, so a pass cut short by a busy lock can't write them
                    // later beside the other copy's value; one the file holds already is saved.
                    Ok(Updated::Unchanged) if overtaken => {
                        let mut dropped = vec![(key, false)];
                        dropped.extend(siblings);
                        for (key, held_already) in dropped {
                            let id = (path.clone(), key.clone());
                            PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
                            BASES.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
                            FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
                            if held_already {
                                said.push(Retried::Saved(None));
                                continue;
                            }
                            // Logged too, as a drop in the pass at exit has no window left to say it.
                            log::warn!("the setting {key} changed here isn't saved: another copy of RustGIS saved it since");
                            OVERTAKEN.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).push(id);
                            said.push(Retried::Overtaken(key));
                        }
                    }
                    // Refused once, it isn't tried again (not on the next pass at exit either),
                    // and is said once.
                    Ok(Updated::Newer) => {
                        REFUSED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).insert(id, value);
                        if let Some(notice) = newer_notice_once_in(&path, &key) {
                            said.push(Retried::Failed(notice));
                        }
                    }
                    // A failure is said while the value stays left, again only when it changes.
                    Err(error) => {
                        let mut failed = FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
                        if failed.get(&id) != Some(&error) {
                            failed.insert(id, error.clone());
                            said.push(Retried::Failed(error));
                        }
                    }
                    Ok(done) => {
                        FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
                        // Either saved here or already held; overtaken retries were handled above.
                        SAID_NEWER.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
                        said.push(Retried::Saved(match done {
                            Updated::Saved(set_aside) => set_aside,
                            _ => None,
                        }));
                    }
                }
                #[cfg(test)]
                AFTER_KEY.with(|hook| {
                    if let Some(hook) = hook.borrow_mut().as_mut() {
                        hook(&tried);
                    }
                });
            }
        }
        // What is left of `wait`: a pause never runs past it, so no pass starts after it.
        let rest = wait.saturating_sub(start.elapsed());
        if busy && !rest.is_zero() {
            // The browser keeps no preferences file, so nothing is ever left there to wait for
            // (nor a thread to wait on).
            #[cfg(not(target_arch = "wasm32"))]
            {
                std::thread::sleep(rest.min(std::time::Duration::from_millis(50)));
                continue;
            }
        }
        return (said, busy || !todo().is_empty(), busy);
    }
}

/// What [`update`] came to.
#[derive(Debug, PartialEq)]
pub enum Updated {
    /// Saved; where a malformed file was set aside, if one was.
    Saved(Option<PathBuf>),
    /// The value given back none: nothing was written.
    Unchanged,
    /// Another copy of RustGIS is saving its preferences: nothing was read or written. Try again
    /// later; this never waits for it.
    Busy,
    /// What is stored under the key isn't text: a newer RustGIS's setting this version can't
    /// read. Never written over (as AGENTS.md's rule for newer settings asks); [`newer_notice`]
    /// says so.
    Newer,
}

/// Says that `key` was saved by a newer RustGIS in a form this version can't read, so a change
/// to it here isn't saved.
pub fn newer_notice(key: &str) -> String {
    format!(
        "the setting \"{key}\" was saved by a newer RustGIS in a form this version can't read: it is kept as it is, and this change isn't saved"
    )
}

/// Updates one desktop preference from its stored value: `value` is given what is stored now
/// (none when nothing is, or the file is malformed) and returns what to save, or none to leave
/// it. Another copy of RustGIS saving meanwhile can't read or write the preferences until this
/// one is written, so a value merged with what is stored keeps that copy's changes; while one
/// is saving, this returns [`Updated::Busy`] at once. Otherwise as [`write`].
pub fn update(key: &str, value: impl FnOnce(Option<&str>) -> Option<String>) -> Result<Updated, String> {
    let dir = rustgis_data::dirs::config_dir().ok_or("the settings folder isn't available")?;
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    update_file(&dir.join(FILE), key, value)
}

/// Like [`update`], letting the caller refuse to overwrite a stored value written by a newer
/// RustGIS or an unreadable setting (`Err(Updated::Newer)`). Uses the cross-process settings lock
/// (falling back to an unlocked write with the existing once-a-session notice on shares that
/// cannot be locked, matching [`update`]), and coordinates with [`PENDING`] / [`REFUSED`]:
/// - On `Saved` or `Unchanged`, or on a post-replacement directory-sync failure, any queued write
///   for `key` (such as an earlier busy Reset All) is cleared so it cannot later overwrite the
///   newly committed value.
/// - On `Newer`, any queued write for `key` is also cleared so a stale retry cannot overwrite the
///   newer build's setting.
/// - On pre-replacement failure or `Busy`, the file and any earlier queued write are left intact.
pub fn update_checked(key: &str, value: impl FnOnce(Option<&str>) -> Result<Option<String>, Updated>) -> Result<Updated, String> {
    let dir = rustgis_data::dirs::config_dir().ok_or("the settings folder isn't available")?;
    update_checked_in(&dir.join(FILE), key, value, sync_directory)
}

fn update_checked_in(
    path: &Path,
    key: &str,
    value: impl FnOnce(Option<&str>) -> Result<Option<String>, Updated>,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<Updated, String> {
    let _guard = WRITE_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
    let _held = match lock(path)? {
        Locked::Busy => return Ok(Updated::Busy),
        Locked::Held(held) => held,
        Locked::Unlockable(why) => return Err(format!("the preferences can't be locked, so this change isn't saved: {why}")),
    };
    let replaced = std::cell::Cell::new(false);
    let done = write_raw(
        path,
        key,
        |held| {
            let stored = held.flatten().and_then(Value::as_str);
            let version = VERSIONED.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
            if let (Some(version), Some(text)) = (version, stored)
                && !(if trims(key) { text.trim_start() } else { text }).starts_with(version)
            {
                return Err(Updated::Newer);
            }
            let next = value(stored)?;
            Ok(next.filter(|text| key != READ_BUDGET_KEY || Some(text.as_str()) != stored))
        },
        std::fs::read(path),
        |p| {
            replaced.set(true);
            sync(p)
        },
    );
    let id = (path.to_path_buf(), key.to_string());
    // Clear any superseded queued write once the file was replaced (even if post-replace directory
    // sync failed), when the file already matches, or when a newer build's setting is present.
    let clear_pending = matches!(done, Ok(Updated::Saved(_) | Updated::Unchanged | Updated::Newer)) || (done.is_err() && replaced.get());
    if clear_pending {
        PENDING.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
        BASES.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
        FAILED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
        REFUSED.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
    }
    if matches!(done, Ok(Updated::Saved(_) | Updated::Unchanged)) {
        SAID_NEWER.lock().unwrap_or_else(|poisoned| poisoned.into_inner()).remove(&id);
    }
    done
}

/// [`update`] of the file at `path` (a test folder in tests), with its lock.
fn update_file(path: &Path, key: &str, value: impl FnOnce(Option<&str>) -> Option<String>) -> Result<Updated, String> {
    update_file_with(path, key, value, sync_directory)
}

/// [`update_file`] with `sync` confirming the replaced file (a failing one in tests).
fn update_file_with(
    path: &Path,
    key: &str,
    value: impl FnOnce(Option<&str>) -> Option<String>,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<Updated, String> {
    update_file_raw(path, key, |held| value(held.flatten().and_then(Value::as_str)), sync)
}

/// [`update_file_with`], `value` given what the file holds under `key` as it is stored
/// ([`write_raw`]).
fn update_file_raw(
    path: &Path,
    key: &str,
    value: impl FnOnce(Option<Option<&Value>>) -> Option<String>,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<Updated, String> {
    let (_held, unlocked) = match lock(path)? {
        Locked::Busy => return Ok(Updated::Busy),
        Locked::Held(held) => (Some(held), None),
        Locked::Unlockable(why) => (None, Some(why)),
    };
    // The sync runs only once the file was replaced, so it tells a replaced file apart from a
    // write that didn't happen, whatever the sync itself comes to.
    let mut replaced = false;
    let done = write_raw(
        path,
        key,
        |held| {
            // Every desktop write checks a versioned key's version with the file still locked.
            let stored = held.flatten().and_then(Value::as_str);
            let version = VERSIONED.iter().find(|(k, _)| *k == key).map(|(_, v)| *v);
            if let (Some(version), Some(text)) = (version, stored)
                // The point scale's and scale list's readers take their values with spaces around them.
                && !(if trims(key) { text.trim_start() } else { text }).starts_with(version)
            {
                return Err(Updated::Newer);
            }
            let next = value(held);
            Ok(next.filter(|text| key != READ_BUDGET_KEY || Some(text.as_str()) != stored))
        },
        std::fs::read(path),
        |p| {
            replaced = true;
            sync(p)
        },
    );
    // Replaced without the lock (some network folders, a lock file that isn't a regular file of
    // this user's or can't be opened), as before the lock: logged once a session for each
    // settings file, as every save would log it again, and kept for the app to say once
    // ([`unlocked_once`]), as two copies saving at once can then write over each other. A write
    // that didn't happen says nothing.
    if let (Some(why), true) = (unlocked, replaced) {
        let mut unlocked = UNLOCKED.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        if let std::collections::btree_map::Entry::Vacant(entry) = unlocked.entry(path.to_path_buf()) {
            log::warn!("preferences saved without a lock: {why}");
            entry.insert((why, false));
        }
    }
    done
}

/// [`write`] to the file at `path` (a test folder in tests): returns where a malformed file went.
#[cfg(test)]
fn write_at(path: &Path, key: &str, value: &str) -> Result<Option<PathBuf>, String> {
    write_at_with_sync(path, key, value, sync_directory)
}

/// A lock on the preferences shared by every copy of RustGIS on this computer: held while one
/// reads, changes and writes them, released when dropped (or when the process ends). It is an
/// empty file beside them, never removed, so two copies always lock the same one.
#[cfg(not(target_arch = "wasm32"))]
struct Lock(std::fs::File);

#[cfg(not(target_arch = "wasm32"))]
impl Drop for Lock {
    fn drop(&mut self) {
        let _ = self.0.unlock();
    }
}

/// The browser keeps no preferences file (and has one copy of RustGIS a page): nothing to lock.
#[cfg(target_arch = "wasm32")]
struct Lock;

/// What trying the preferences lock came to.
#[cfg_attr(target_arch = "wasm32", allow(dead_code))]
enum Locked {
    Held(Lock),
    /// Another copy of RustGIS holds it.
    Busy,
    /// This folder can't be locked at all (some network folders), and why: saved without it, as
    /// before.
    Unlockable(String),
}

/// Tries the lock once, never waiting: [`Locked::Busy`] while another copy holds it.
#[cfg(not(target_arch = "wasm32"))]
fn lock(path: &Path) -> Result<Locked, String> {
    let lock_path = path.with_extension("json.lock");
    let dir = path.parent().ok_or("the settings folder isn't available")?;
    // Never through a link (the open itself refuses one on Unix), only a regular file, its
    // owner's alone.
    // Saved without the lock where it can't be had, as before the lock; logged and said once a
    // save replaces the file ([`update_file_with`]).
    let unlockable = |why: String| Ok(Locked::Unlockable(why));
    std::fs::create_dir_all(dir).map_err(|error| format!("couldn't create {}: {error}", dir.display()))?;
    let file = match rustgis_data::io::open_lock_file(&lock_path, true, 0o600) {
        Ok(file) => file,
        Err(error) => return unlockable(format!("couldn't open {}: {error}", lock_path.display())),
    };
    match file.try_lock() {
        Ok(()) => Ok(Locked::Held(Lock(file))),
        Err(std::fs::TryLockError::WouldBlock) => Ok(Locked::Busy),
        Err(std::fs::TryLockError::Error(error)) => unlockable(format!("couldn't lock {}: {error}", lock_path.display())),
    }
}

#[cfg(target_arch = "wasm32")]
fn lock(_: &Path) -> Result<Locked, String> {
    Ok(Locked::Held(Lock))
}

/// Separates replacement from its final directory flush; an unconfirmed flush must not claim
/// that the already-visible file was left unchanged. The callback permits a post-rename fault test.
#[cfg(test)]
fn write_at_with_sync(
    path: &Path,
    key: &str,
    value: &str,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<Option<PathBuf>, String> {
    write_at_with_bytes(path, key, value, std::fs::read(path), sync)
}

/// Uses one read result for a save. Only successfully read, malformed bytes permit recovery;
/// a transient read failure cannot replace a valid file with a new one containing a single key.
#[cfg(test)]
fn write_at_with_bytes(
    path: &Path,
    key: &str,
    value: &str,
    bytes: std::io::Result<Vec<u8>>,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<Option<PathBuf>, String> {
    match write_with(path, key, |_| Some(value.to_string()), bytes, sync)? {
        Updated::Saved(set_aside) => Ok(set_aside),
        Updated::Unchanged | Updated::Busy => Ok(None),
        Updated::Newer => Err(newer_notice(key)),
    }
}

/// [`write_at_with_bytes`] with the value made from the one stored under `key` in `bytes` (none
/// to leave it as it is).
#[cfg(test)]
fn write_with(
    path: &Path,
    key: &str,
    value: impl FnOnce(Option<&str>) -> Option<String>,
    bytes: std::io::Result<Vec<u8>>,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<Updated, String> {
    write_raw(path, key, |held| Ok(value(held.flatten().and_then(Value::as_str))), bytes, sync)
}

/// [`write_with`], `value` given what `bytes` hold under `key` as it is stored: `Some(None)`
/// when the key isn't there (or there is no file), none when the file doesn't parse (it is set
/// aside and a new one started). An object or a list is a newer RustGIS's setting, refused before
/// `value` is asked. The callback may also refuse a value, as the locked writer does for
/// unsupported versions of the whole-read budget. Numbers, flags and null can be replaced.
fn write_raw(
    path: &Path,
    key: &str,
    value: impl FnOnce(Option<Option<&Value>>) -> Result<Option<String>, Updated>,
    bytes: std::io::Result<Vec<u8>>,
    sync: impl FnOnce(&Path) -> std::io::Result<()>,
) -> Result<Updated, String> {
    let (mut map, malformed) = match bytes {
        Ok(bytes) => match parse_preferences(&bytes) {
            Ok(map) => (map, None),
            Err(_) => (recovered(), Some(bytes)),
        },
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => (Map::new(), None),
        Err(error) => return Err(format!("could not read preferences: {error}")),
    };
    // A newer RustGIS's setting this version can't read (an object or a list) is never written
    // over. A null, true or false, or a number was never a newer form: written over, as before.
    if matches!(map.get(key), Some(Value::Object(_) | Value::Array(_))) {
        return Ok(Updated::Newer);
    }
    let held = malformed.is_none().then(|| map.get(key));
    let value = match value(held) {
        Ok(Some(value)) => value,
        Ok(None) => return Ok(Updated::Unchanged),
        Err(refusal) => return Ok(refusal),
    };
    let set_aside = match malformed {
        Some(bytes) => Some(set_aside(path, &bytes)?),
        None => None,
    };
    map.insert(key.to_string(), Value::String(value));
    let text = serde_json::to_vec(&map).map_err(|_| "could not serialize preferences")?;
    let dir = path.parent().ok_or("the settings folder isn't available")?;
    // The app wraps these in "Settings could not be saved reliably (…)", so they don't repeat it.
    let kept = |message: String| match &set_aside {
        Some(backup) => format!("{message}; malformed preferences were kept at {}", backup.display()),
        None => message,
    };
    std::fs::create_dir_all(dir).and_then(|_| rustgis_data::io::replace_atomic(path, &text)).map_err(|error| kept(error.to_string()))?;
    sync(path).map_err(|error| kept(format!("preferences were replaced, but their durability could not be confirmed: {error}")))?;
    Ok(Updated::Saved(set_aside))
}

/// Access levels the AI Assistant and outside agents remember. A malformed file can't say what
/// was chosen, so the file that replaces it starts them at Ask rather than at the default, which
/// on desktop is Project folder.
pub const ACCESS_KEYS: [&str; 3] = ["assistant_access", "connected_agent_access", "assistant_agent_windows_access"];

/// What a file that replaces a malformed one starts with: every access level at Ask.
fn recovered() -> Map<String, Value> {
    ACCESS_KEYS.iter().map(|key| (key.to_string(), Value::String("ask".into()))).collect()
}

/// How many malformed preference files are kept: `prefs.json.bad`, then `prefs.json.bad2` to
/// `prefs.json.bad9`. An identical existing copy is reused; when all contain different bytes,
/// saving refuses to replace any recovery copy or the malformed current file.
const KEPT_BAD: u32 = 9;

/// Copies the exact bytes that failed parsing to an exclusively created `.bad` file, synced before saving
/// replaces the original. Concurrent callers cannot overwrite each other's recovery files.
/// Failed copies remain reserved: another process may already have verified and reused one.
/// A copy or sync failure stops replacement and reports the possibly incomplete recovery path.
/// Retries reuse an identical regular recovery file, without spending another recovery slot.
fn set_aside(path: &Path, bytes: &[u8]) -> Result<PathBuf, String> {
    set_aside_with_sync(path, bytes, |backup, target| backup.sync_all().and_then(|_| sync_directory(target)))
}

/// Copies into an exclusive recovery name and confirms it before returning. A failing creator
/// never deletes the name, because another writer can independently sync and reuse its bytes.
fn set_aside_with_sync(path: &Path, bytes: &[u8], sync: impl Fn(&std::fs::File, &Path) -> std::io::Result<()>) -> Result<PathBuf, String> {
    let name = |n: u32| path.with_extension(if n == 1 { "json.bad".to_string() } else { format!("json.bad{n}") });
    let retained = |error: std::io::Error, target: &Path| {
        format!(
            "could not confirm recovery of malformed preferences: {error}; recovery copy retained at {} and may be incomplete",
            target.display()
        )
    };
    let confirm =
        |copy: &std::fs::File, target: &Path| sync(copy, target).map(|()| target.to_path_buf()).map_err(|error| retained(error, target));
    let targets: Vec<PathBuf> = (1..=KEPT_BAD).map(name).collect();
    for target in &targets {
        if let Ok(Some(copy)) = same_contents(bytes, target) {
            return confirm(&copy, target);
        }
    }
    for target in targets {
        let mut options = std::fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        let mut backup = match options.open(&target) {
            Ok(file) => file,
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                // Another process may have completed this copy after the first scan.
                if let Ok(Some(copy)) = same_contents(bytes, &target) {
                    return confirm(&copy, &target);
                }
                continue;
            }
            Err(error) => return Err(format!("could not preserve malformed preferences: {error}")),
        };
        if let Err(error) = backup.write_all(bytes) {
            return Err(retained(error, &target));
        }
        return confirm(&backup, &target);
    }
    Err(format!(
        "all {KEPT_BAD} preference recovery files are occupied; repair or move one before saving settings; the malformed preferences were left unchanged at {}",
        path.display()
    ))
}

/// Makes a created recovery name or replaced preference name durable on Unix before success.
/// Other platforms keep the synced-file guarantee; opening directories is not portable there.
fn sync_directory(path: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        let dir = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
        std::fs::File::open(dir)?.sync_all()?;
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Returns the open copy when its bytes match, so the caller can confirm its durability.
/// Symlink paths and read errors do not establish a match. This doesn't sync: the caller confirms
/// durability on the returned file.
fn same_contents(source: &[u8], target: &Path) -> std::io::Result<Option<std::fs::File>> {
    if !std::fs::symlink_metadata(target)?.file_type().is_file() {
        return Ok(None);
    }
    let mut options = std::fs::OpenOptions::new();
    options.read(true);
    // Linux can sync a read-only descriptor; retain the other platforms' flush access.
    #[cfg(not(target_os = "linux"))]
    options.write(true);
    let mut copy = options.open(target)?;
    if source.len() as u64 != copy.metadata()?.len() {
        return Ok(None);
    }
    let mut right = [0u8; 8192];
    for left in source.chunks(right.len()) {
        copy.read_exact(&mut right[..left.len()])?;
        if left != &right[..left.len()] {
            return Ok(None);
        }
    }
    if copy.read(&mut right[..1])? != 0 {
        return Ok(None);
    }
    Ok(Some(copy))
}

/// Opts a native caller into the desktop's saved connections and lazy credential store, which
/// also keeps the Earthdata Login token remembered on this computer.
/// Constructing the store and loading connection definitions never reads a credential.
/// Both preference failures and once-only store failures use the caller's diagnostic sink.
/// Returns the same preference snapshot for assistant provider/key selection.
pub fn opt_in(
    s: &mut crate::Session,
    store: impl SecretStore + 'static,
    warn: impl Fn(String) + Send + Sync + 'static,
) -> Map<String, Value> {
    let prefs = read().unwrap_or_else(|error| {
        warn(format!("{error}; going on without saved preferences"));
        Map::new()
    });
    let store = Reporting::new(store, move |error| {
        warn(format!("saved secrets can't be used ({error}); going on without them"));
    });
    let store: Arc<dyn SecretStore> = Arc::new(store);
    crate::render::rustgis_tiles::earthdata::set_secret_store(Some(store.clone()));
    crate::render::rustgis_tiles::copernicus::set_secret_store(Some(store.clone()));
    s.saved_secrets_opted_in = true;
    use_saved_secrets(s, &prefs, store);
    prefs
}

/// Gives `s` the desktop's saved connections and their keychain. Connection commands use the
/// desktop's matching rules (same id, kind and address or endpoint; typed passwords and keys
/// win), with a database client's environment password (`PGPASSWORD`…) before the saved one.
/// Changes to the connections aren't written back. Missing preferences never import legacy
/// connections.
pub fn use_saved_secrets(s: &mut crate::Session, prefs: &Map<String, Value>, store: Arc<dyn SecretStore>) {
    if let Some(text) = prefs.get(crate::connections::PREF).and_then(Value::as_str) {
        s.load_connections(text);
    }
    s.database_logins.set_store(Some(store));
    s.database_logins.prefer_environment_passwords();
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two copies of RustGIS read the same saved data sources and save their own changes: each
    /// keeps the other's, and a source one forgot stays forgotten.
    #[test]
    fn two_copies_keep_each_others_data_sources() {
        use crate::sources::{Source, Sources};
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-two-copies-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let file = |address: &str| Source { kind: "file".into(), address: address.into(), ..Source::default() };
        let mut first = Sources::default();
        first.keep("favourites", file("/old.csv")).unwrap();
        first.keep("favourites", file("/gone.csv")).unwrap();
        write_at(&path, "data_sources", &first.to_json()).unwrap();
        // As the desktop saves: read again, this copy's changes laid over what is stored, written.
        let save = |s: &mut Sources| {
            let mut next = None;
            let done = update_file(&path, "data_sources", |stored| {
                let mut n = s.clone();
                n.rebase(stored, None).ok()?;
                let text = n.to_json();
                next = Some(n);
                Some(text)
            })
            .unwrap();
            assert!(matches!(done, Updated::Saved(_)), "{done:?}");
            *s = next.unwrap();
        };
        let stored = || Sources::from_json(read_at(&path).unwrap().get("data_sources").and_then(Value::as_str).unwrap());
        let favorites = |s: &Sources| s.favourites.iter().map(|f| f.address.clone()).collect::<Vec<_>>();
        let (mut a, mut b) = (stored(), stored());
        a.keep("favourites", file("/a.csv")).unwrap();
        save(&mut a);
        b.keep("favourites", file("/b.csv")).unwrap();
        save(&mut b);
        assert_eq!(favorites(&stored()), ["/old.csv", "/gone.csv", "/a.csv", "/b.csv"]);
        // The copy that saved last lists the other's too.
        assert_eq!(favorites(&b), favorites(&stored()));
        // One forgets a source and saves after the other did: it stays forgotten.
        assert!(a.forget("favourites", "file", "/gone.csv").unwrap());
        b.note(file("/b-recent.csv"));
        save(&mut b);
        save(&mut a);
        assert_eq!(favorites(&stored()), ["/old.csv", "/a.csv", "/b.csv"]);
        assert_eq!(stored().recent.iter().map(|r| r.address.as_str()).collect::<Vec<_>>(), ["/b-recent.csv"]);
        // The other, saving again with what it read before, doesn't bring it back.
        b.keep("saved", file("/b-saved.csv")).unwrap();
        save(&mut b);
        assert_eq!(favorites(&stored()), ["/old.csv", "/a.csv", "/b.csv"]);
        assert_eq!(stored().saved.len(), 1);
        // Forgotten and kept again here, a source is listed again.
        assert!(a.forget("favourites", "file", "/a.csv").unwrap());
        a.keep("favourites", file("/a.csv")).unwrap();
        save(&mut a);
        assert!(favorites(&stored()).contains(&"/a.csv".to_string()));
        // With nothing stored (the preferences removed, or reset), a save writes this copy's whole
        // list, not just what it changed since.
        for gone in [None, Some("")] {
            match gone {
                None => std::fs::remove_file(&path).unwrap(),
                Some(empty) => write_at(&path, "data_sources", empty).map(drop).unwrap(),
            }
            let all = favorites(&a);
            a.keep("favourites", file("/after.csv")).unwrap();
            save(&mut a);
            assert_eq!(favorites(&stored()), [all, vec!["/after.csv".to_string()]].concat());
            assert!(a.forget("favourites", "file", "/after.csv").unwrap());
            save(&mut a);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Every preference write goes through the lock: while another copy holds it, a write is
    /// kept (the latest of its key), writes nothing, and is written later over what that copy
    /// saved meanwhile, never putting its old value back; at exit the retry waits a little.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_write_while_another_copy_saves_is_kept_and_written_later() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-pending-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        write_at(&path, "data_sources", "old").unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "light").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "theme", "dark").unwrap(), Updated::Busy);
        assert!(read_at(&path).unwrap().get("theme").is_none(), "nothing written while it is held");
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(said.is_empty() && left);
        // The other copy saves its own while it holds the lock.
        write_at(&path, "data_sources", "theirs").unwrap();
        drop(held);
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert_eq!((said.len(), left), (1, false), "{said:?}");
        let map = read_at(&path).unwrap();
        assert_eq!(map.get("theme").and_then(Value::as_str), Some("dark"), "the latest value");
        assert_eq!(map.get("data_sources").and_then(Value::as_str), Some("theirs"), "the other copy's save stays");
        // At exit the retry waits (a little) for the other copy to let go.
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "exit").unwrap(), Updated::Busy);
        let other = std::thread::Builder::new()
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(200)); // test-wait: another copy holding the lock briefly
                drop(held);
            })
            .unwrap();
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::from_millis(1500));
        other.join().unwrap();
        assert_eq!((said.len(), left), (1, false), "{said:?}");
        assert_eq!(read_at(&path).unwrap().get("theme").and_then(Value::as_str), Some("exit"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A value left to save is what the setting reads as until it is written, never written
    /// over a newer one saved since; and a setting a newer RustGIS stored as something other than
    /// text is never written over, the change kept to save and said.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn pending_values_stay_newest_and_newer_settings_are_kept() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-pending-order-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "old").unwrap(), Updated::Busy);
        assert_eq!(pending_in(&path, "theme").as_deref(), Some("old"), "read as the setting until written");
        drop(held);
        // A newer value saved meanwhile: the old one is no longer left, so a retry never puts it back.
        assert_eq!(write_in(&path, "theme", "new").unwrap(), Updated::Saved(None));
        assert_eq!(pending_in(&path, "theme"), None);
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(said.is_empty() && !left, "{said:?}");
        assert_eq!(read_at(&path).unwrap().get("theme").and_then(Value::as_str), Some("new"));

        // A newer RustGIS stored data_sources as an object: never written over.
        let newer = r#"{"data_sources":{"version":2,"lists":[]},"theme":"new"}"#;
        std::fs::write(&path, newer).unwrap();
        assert_eq!(update_file(&path, "data_sources", |_| Some("{}".into())).unwrap(), Updated::Newer);
        assert_eq!(write_in(&path, "data_sources", "{}").unwrap(), Updated::Newer);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        assert_eq!(pending_in(&path, "data_sources").as_deref(), Some("{}"), "read as the setting this session");
        // Refused for good this session: not retried (no file read, nothing left), said once.
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(said.is_empty() && !left, "{said:?}");
        assert!(newer_notice_once_in(&path, "data_sources").is_some_and(|n| n.contains("newer RustGIS")));
        assert_eq!(newer_notice_once_in(&path, "data_sources"), None, "said once a session");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        // Other settings are still written beside it.
        assert_eq!(write_in(&path, "theme", "dark").unwrap(), Updated::Saved(None));
        assert_eq!(read_at(&path).unwrap().get("data_sources"), Some(&serde_json::json!({"version": 2, "lists": []})));
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Only an object or a list stored under a key is a newer RustGIS's setting: a null, a flag
    /// or a number is written over. A key saved again may be said again when refused later. A
    /// value left to save that fails to write stays left, to try again (#1962).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn newer_settings_are_objects_or_lists_and_failed_retries_stay_left() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-newer-kinds-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, r#"{"flag":true,"n":5,"z":null,"o":{"v":2},"a":[1]}"#).unwrap();
        for key in ["flag", "n", "z"] {
            assert_eq!(write_in(&path, key, "text").unwrap(), Updated::Saved(None), "{key}");
        }
        for key in ["o", "a"] {
            assert_eq!(write_in(&path, key, "text").unwrap(), Updated::Newer, "{key}");
        }
        // Refused and said; saved once the stored value is text again; refused later, said again.
        assert!(newer_notice_once_in(&path, "o").is_some());
        assert_eq!(newer_notice_once_in(&path, "o"), None);
        let mut map = read_at(&path).unwrap();
        map.insert("o".into(), Value::String("old".into()));
        std::fs::write(&path, serde_json::to_vec(&map).unwrap()).unwrap();
        assert_eq!(write_in(&path, "o", "text").unwrap(), Updated::Saved(None));
        map.insert("o".into(), serde_json::json!({"v": 3}));
        std::fs::write(&path, serde_json::to_vec(&map).unwrap()).unwrap();
        assert_eq!(write_in(&path, "o", "again").unwrap(), Updated::Newer);
        assert!(newer_notice_once_in(&path, "o").is_some(), "said again after a save of the key");

        // Left to save while another copy saves; then the file can't be read (a folder in its
        // place): the retry fails, and the value stays left; once it can be, it is written.
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "dark").unwrap(), Updated::Busy);
        drop(held);
        let kept = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(said.iter().any(Retried::is_failed) && left, "{said:?}");
        assert_eq!(pending_in(&path, "theme").as_deref(), Some("dark"));
        // Failing again: still left, and not said again.
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(said.is_empty() && left, "{said:?}");
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, kept).unwrap();
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(said.iter().all(|r| matches!(r, Retried::Saved(_))) && !left, "{said:?}");
        assert_eq!(read_at(&path).unwrap().get("theme").and_then(Value::as_str), Some("dark"));
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A value whose retry failed, then written directly, is no longer counted as failed: failing
    /// again later is said again. A lock file that can't be opened (a folder in its place) doesn't
    /// stop saving: written without the lock, as where locking isn't possible (#1962).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_direct_write_clears_a_failed_retry_and_an_unopenable_lock_still_saves() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-failed-then-written-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, "{}").unwrap();
        let fail_once = |path: &Path| {
            let held = lock(path).unwrap();
            assert_eq!(write_in(path, "theme", "dark").unwrap(), Updated::Busy);
            drop(held);
            let kept = std::fs::read(path).unwrap();
            std::fs::remove_file(path).unwrap();
            std::fs::create_dir(path).unwrap();
            let (said, left) = retry_pending_in(Some(path), std::time::Duration::ZERO);
            std::fs::remove_dir(path).unwrap();
            std::fs::write(path, kept).unwrap();
            (said, left)
        };
        let (said, left) = fail_once(&path);
        assert!(said.iter().any(Retried::is_failed) && left, "{said:?}");
        assert_eq!(write_in(&path, "theme", "light").unwrap(), Updated::Saved(None));
        assert!(!FAILED.lock().unwrap().contains_key(&(path.clone(), "theme".to_string())));
        let (said, _) = fail_once(&path);
        assert!(said.iter().any(Retried::is_failed), "said again after a direct write: {said:?}");
        forget_values(&path);

        // The lock file's place taken by a folder: the save goes on without the lock.
        let lock_path = path.with_extension("json.lock");
        let _ = std::fs::remove_file(&lock_path);
        std::fs::create_dir(&lock_path).unwrap();
        assert_eq!(write_in(&path, "theme", "blue").unwrap(), Updated::Saved(None));
        assert_eq!(read_at(&path).unwrap().get("theme").and_then(Value::as_str), Some("blue"));
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Settings saved together are read again together: the window takes a dropped group whole.
    #[test]
    fn settings_saved_together_are_read_again_together() {
        for group in SAVED_TOGETHER {
            assert!(READ_AGAIN_TOGETHER.iter().any(|again| group.iter().all(|key| again.contains(key))), "{group:?}");
        }
    }

    /// The keys [`read_overtaken_in`] gives, of a file that can be read.
    fn keys_read_in(path: &Path) -> Vec<String> {
        read_overtaken_in(path).unwrap().map(|o| o.keys).unwrap_or_default()
    }

    /// A key another copy saved meanwhile waits while the preferences can't be read, or don't
    /// parse, and is given once, with what is stored, by the first read that works; one the file
    /// no longer has is given without a value.
    #[test]
    fn overtaken_settings_wait_for_a_read_that_works() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-overtaken-read-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let overtaken = |key: &str| OVERTAKEN.lock().unwrap_or_else(|e| e.into_inner()).push((path.clone(), key.to_string()));
        std::fs::write(&path, r#"{"language":"de"}"#).unwrap();
        assert_eq!(read_overtaken_in(&path), Ok(None), "nothing waits");
        overtaken("language");
        overtaken("start_project");
        // A folder in the file's place: there, but not readable as a file.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let changed = || read_overtaken_in(&path).unwrap_err().changed;
        assert_eq!([changed(), changed()], [true, false], "said once");
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, "{").unwrap();
        assert_eq!([changed(), changed()], [true, false], "said again when it fails otherwise");
        std::fs::write(&path, r#"{"language":"fr"}"#).unwrap();
        let read = read_overtaken_in(&path).unwrap().unwrap();
        assert_eq!(read.keys, ["language", "start_project"]);
        // From that read, whatever the file becomes.
        std::fs::write(&path, "{").unwrap();
        assert_eq!((read.load("language").as_deref(), read.load("start_project")), (Some("fr"), None));
        assert_eq!(read_overtaken_in(&path), Ok(None), "given once");
        overtaken("language");
        assert!(changed(), "said again after a read that worked");
        keys_read_after(&path, "{}");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Windows refuses to read the file while another program has it open for itself: the other
    /// copy's setting waits, one chosen here meanwhile is kept, and both are there once it is let go.
    #[cfg(windows)]
    #[test]
    fn a_file_another_program_holds_keeps_settings_waiting() {
        use std::os::windows::fs::OpenOptionsExt;
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-held-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        let text = r#"{"language":"fr","theme":"Dark"}"#;
        std::fs::write(&path, text).unwrap();
        for key in ["language", "theme"] {
            OVERTAKEN.lock().unwrap_or_else(|e| e.into_inner()).push((path.clone(), key.to_string()));
        }
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(&path).unwrap();
        assert!(read_overtaken_in(&path).unwrap_err().changed);
        assert!(!read_overtaken_in(&path).unwrap_err().changed, "said once");
        assert!(write_in(&path, "language", "it").is_err());
        let (_, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(left, "the choice is still left to save");
        drop(held);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text, "nothing written over it");
        assert_eq!(retry_pending_in(Some(&path), std::time::Duration::ZERO), (vec![Retried::Saved(None)], false));
        let read = read_overtaken_in(&path).unwrap().unwrap();
        assert_eq!(read.keys, ["language", "theme"]);
        assert_eq!((&read.stored["language"], &read.stored["theme"]), (&Value::from("it"), &Value::from("Dark")));
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A setting of a file that can't be read isn't taken for one that isn't saved; one of a
    /// missing or a malformed file, which a save starts anew, is.
    #[test]
    fn a_setting_that_cant_be_read_is_not_one_that_isnt_saved() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-read-one-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        assert_eq!(read_one_in(&path, "language"), Ok(None));
        std::fs::create_dir(&path).unwrap();
        assert!(read_one_in(&path, "language").is_err());
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, "{").unwrap();
        assert_eq!(read_one_in(&path, "language"), Ok(None));
        std::fs::write(&path, r#"{"language":"fr"}"#).unwrap();
        assert_eq!((read_one_in(&path, "language"), read_one_in(&path, "theme")), (Ok(Some("fr".into())), Ok(None)));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Writes `text` to the preferences at `path` and gives what was overtaken.
    fn keys_read_after(path: &Path, text: &str) -> Vec<String> {
        std::fs::write(path, text).unwrap();
        keys_read_in(path)
    }

    /// The window's order: the retry runs before the read. A choice kept while the file couldn't be
    /// read, retried while another copy holds the lock, takes its baseline before that try: the
    /// other copy's save, finished before the window's read, is kept and this choice dropped, not
    /// written over it.
    #[test]
    fn a_kept_choice_retried_while_another_copy_saves_keeps_its_save() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-kept-busy-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        OVERTAKEN.lock().unwrap_or_else(|e| e.into_inner()).push((path.clone(), "language".to_string()));
        std::fs::create_dir(&path).unwrap();
        assert!(write_in(&path, "language", "it").is_err());
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, r#"{"language":"fr"}"#).unwrap();
        // The other copy holds the lock while it saves Spanish.
        let lock = std::fs::File::create(path.with_extension("json.lock")).unwrap();
        lock.try_lock().unwrap();
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(said.is_empty() && left, "busy: {said:?}");
        std::fs::write(&path, r#"{"language":"es"}"#).unwrap();
        drop(lock);
        assert_eq!(keys_read_in(&path), ["language"]);
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert_eq!((said, left), (vec![Retried::Overtaken("language".into())], false));
        assert_eq!(read_at(&path).unwrap()["language"], "es", "theirs kept");
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A value that replaces one left to save, and is kept as its own write fails, takes the
    /// baseline that write read, not the earlier one's: a save another copy made between the two
    /// was seen by this choice, which is then saved over it.
    #[cfg(unix)]
    #[test]
    fn a_kept_value_takes_the_baseline_its_own_write_read() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-fresh-base-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        std::fs::write(&path, r#"{"language":"x"}"#).unwrap();
        let lock = std::fs::File::create(path.with_extension("json.lock")).unwrap();
        lock.try_lock().unwrap();
        assert_eq!(write_in(&path, "language", "a"), Ok(Updated::Busy));
        // Another copy saves; then a write here fails before the file is replaced.
        std::fs::write(&path, r#"{"language":"y"}"#).unwrap();
        drop(lock);
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
        let failed = write_in(&path, "language", "b");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert!(failed.is_err(), "{failed:?}");
        assert_eq!(pending_in(&path, "language").as_deref(), Some("b"), "kept");
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert_eq!((said, left), (vec![Retried::Saved(None)], false));
        assert_eq!(read_at(&path).unwrap()["language"], "b");
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// In the window's order, a choice kept while the file couldn't be read, of a setting the file
    /// doesn't have, is saved by the first retry once it can be read when no other copy saved it.
    #[test]
    fn a_kept_choice_of_a_missing_setting_is_saved() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-kept-missing-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        OVERTAKEN.lock().unwrap_or_else(|e| e.into_inner()).push((path.clone(), "start_project".to_string()));
        std::fs::create_dir(&path).unwrap();
        assert!(write_in(&path, "start_project", "last").is_err());
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, r#"{"language":"fr"}"#).unwrap();
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert_eq!((said, left), (vec![Retried::Saved(None)], false));
        assert_eq!(read_at(&path).unwrap()["start_project"], "last");
        assert_eq!(keys_read_in(&path), ["start_project"]);
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A setting chosen here while another copy's value of it waits, kept to save with no baseline
    /// as the file couldn't be read, takes the baseline of the read that then works: a save the
    /// other copy makes after that read is kept, and this one dropped and said, not written over it.
    /// The read comes first here, as it does in the window when the retry before it couldn't write.
    #[test]
    fn a_setting_kept_while_unreadable_is_not_written_over_a_later_save() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-kept-unread-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        OVERTAKEN.lock().unwrap_or_else(|e| e.into_inner()).push((path.clone(), "language".to_string()));
        std::fs::create_dir(&path).unwrap();
        assert!(write_in(&path, "language", "it").is_err());
        assert_eq!(pending_in(&path, "language").as_deref(), Some("it"), "kept");
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, r#"{"language":"fr"}"#).unwrap();
        assert_eq!(keys_read_in(&path), ["language"]);
        // The other copy saves Spanish before this one's retry.
        std::fs::write(&path, r#"{"language":"es"}"#).unwrap();
        let (said, _) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert_eq!(said, [Retried::Overtaken("language".into())]);
        assert_eq!(read_at(&path).unwrap()["language"], "es", "theirs kept");
        assert_eq!(keys_read_in(&path), ["language"], "and read again");
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A setting chosen again here while another copy's value of it waits to be read is left to
    /// save when the same unreadable file fails its write: it wins over that value and is saved
    /// once the file can be read. So is one read again together with a setting that waits (the
    /// theme's, the interface scale); one that has nothing waiting is said and dropped, as before.
    #[test]
    fn a_setting_chosen_while_another_copys_waits_is_kept_and_saved() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-chosen-again-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        let unreadable = || {
            let _ = std::fs::remove_file(&path);
            std::fs::create_dir(&path).unwrap();
        };
        for (waits, key) in [("language", "language"), ("theme", "dark"), ("dark", "theme"), ("theme", "ui_scale")] {
            OVERTAKEN.lock().unwrap_or_else(|e| e.into_inner()).push((path.clone(), waits.to_string()));
            unreadable();
            assert!(write_in(&path, key, "mine").is_err());
            assert!(write_in(&path, "sharp_tiles", "on").is_err());
            assert_eq!(pending_in(&path, key).as_deref(), Some("mine"), "{waits} waits, {key} chosen");
            assert_eq!(pending_in(&path, "sharp_tiles"), None, "nothing of it waits");
            assert!(read_overtaken_in(&path).is_err());
            std::fs::remove_dir(&path).unwrap();
            // What the other copy saved, that waits to be read: no save of its after this choice.
            std::fs::write(&path, format!(r#"{{"{key}":"theirs"}}"#)).unwrap();
            let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
            assert!(!left && said.contains(&Retried::Saved(None)), "{said:?}");
            let read = read_overtaken_in(&path).unwrap().unwrap();
            assert_eq!((read.keys.as_slice(), &read.stored[key]), ([waits.to_string()].as_slice(), &Value::from("mine")));
        }
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A change left to save while another copy saves is dropped when that copy saved the same
    /// key since: its value stays, the drop is said and kept for the app to read the key again.
    /// A change made here after that copy's save is written over it, as is one retried with no
    /// other writer; a file that doesn't parse when the change is left or at the retry is no sign
    /// of another copy's save; and values that aren't text count as saved values (#1962).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_change_another_copy_saved_over_since_is_dropped_and_said() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-overtaken-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        let _ = logged();
        let retry = |path: &Path| retry_pending_in(Some(path), std::time::Duration::ZERO);
        let theme = |path: &Path| read_at(path).unwrap().get("theme").cloned();
        // The race: left here over "light"; the other copy, holding the lock, saves "blue".
        std::fs::write(&path, r#"{"theme":"light","size":"1"}"#).unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "dark").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "size", "2").unwrap(), Updated::Busy);
        std::fs::write(&path, r#"{"theme":"blue","size":"1"}"#).unwrap();
        drop(held);
        let (said, left) = retry(&path);
        assert!(!left, "{said:?}");
        assert!(said.contains(&Retried::Overtaken("theme".into())), "{said:?}");
        assert!(logged().iter().any(|l| l.contains("setting theme changed here isn't saved")), "logged, for the pass at exit");
        assert_eq!(theme(&path), Some(Value::from("blue")), "the other copy's later value stays");
        assert_eq!(read_at(&path).unwrap().get("size").and_then(Value::as_str), Some("2"), "a key it didn't save is written");
        assert_eq!(pending_in(&path, "theme"), None, "read as what is stored");
        assert_eq!(keys_read_in(&path), ["theme"]);
        assert!(keys_read_in(&path).is_empty());
        // A change made here after the other copy's save is over that save: written.
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "dark").unwrap(), Updated::Busy);
        std::fs::write(&path, r#"{"theme":"green"}"#).unwrap();
        assert_eq!(write_in(&path, "theme", "darker").unwrap(), Updated::Busy);
        drop(held);
        let (said, left) = retry(&path);
        assert!(!left && said.iter().all(|r| matches!(r, Retried::Saved(_))), "{said:?}");
        assert_eq!(theme(&path), Some(Value::from("darker")));
        // With no other writer, a retry writes.
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "red").unwrap(), Updated::Busy);
        drop(held);
        let (said, _) = retry(&path);
        assert_eq!(said, [Retried::Saved(None)]);
        assert_eq!(theme(&path), Some(Value::from("red")));
        // The file doesn't parse at the retry: no sign of another copy; written, the file set aside.
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "x").unwrap(), Updated::Busy);
        std::fs::write(&path, "not json").unwrap();
        drop(held);
        let (said, _) = retry(&path);
        assert!(matches!(said.as_slice(), [Retried::Saved(Some(_))]), "{said:?}");
        assert_eq!(theme(&path), Some(Value::from("x")));
        // Nor when the change is left: written over what is there then, as before.
        std::fs::write(&path, "not json either").unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "y").unwrap(), Updated::Busy);
        std::fs::write(&path, r#"{"theme":"z"}"#).unwrap();
        drop(held);
        let (said, _) = retry(&path);
        assert_eq!(said, [Retried::Saved(None)]);
        assert_eq!(theme(&path), Some(Value::from("y")));
        // A value that isn't text, true turned false by the other copy: its save is kept.
        std::fs::write(&path, r#"{"dark":true}"#).unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "dark", "auto").unwrap(), Updated::Busy);
        std::fs::write(&path, r#"{"dark":false}"#).unwrap();
        drop(held);
        let (said, _) = retry(&path);
        assert_eq!(said, [Retried::Overtaken("dark".into())]);
        assert_eq!(read_at(&path).unwrap().get("dark"), Some(&Value::Bool(false)));
        assert_eq!(keys_read_in(&path), ["dark"]);
        // A setting saved whole from what the window holds (connections) isn't dropped: retried
        // as before, written over the other copy's.
        std::fs::write(&path, r#"{"connections":"ours then"}"#).unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "connections", "ours").unwrap(), Updated::Busy);
        std::fs::write(&path, r#"{"connections":"theirs"}"#).unwrap();
        drop(held);
        let (said, _) = retry(&path);
        assert_eq!(said, [Retried::Saved(None)]);
        assert_eq!(read_at(&path).unwrap().get("connections").and_then(Value::as_str), Some("ours"));
        assert!(keys_read_in(&path).is_empty());
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The theme's settings are saved together, so they are dropped together: "follow the
    /// system" left to save here over a light theme isn't written next to the light theme
    /// another copy picked since (its name with this copy's "auto"); each dropped one is said and
    /// read again. With none of them saved by another copy, all are written (#1962).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn theme_settings_another_copy_saved_since_are_dropped_together() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-saved-together-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        let retry = |path: &Path| retry_pending_in(Some(path), std::time::Duration::ZERO);
        let get = |path: &Path, key: &str| read_at(path).unwrap().get(key).and_then(Value::as_str).map(str::to_string);
        // Follow the System picked here while another copy saves; that copy then picks "Paper".
        std::fs::write(&path, r#"{"theme":"Light","dark":"false","size":"1"}"#).unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "dark_fallback", "false").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "dark", "auto").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "size", "2").unwrap(), Updated::Busy);
        std::fs::write(&path, r#"{"theme":"Paper","dark":"false","size":"1"}"#).unwrap();
        drop(held);
        let (said, left) = retry(&path);
        assert!(!left, "{said:?}");
        let mut dropped: Vec<_> =
            said.iter().filter_map(|r| if let Retried::Overtaken(key) = r { Some(key.as_str()) } else { None }).collect();
        dropped.sort_unstable();
        assert_eq!(dropped, ["dark", "dark_fallback", "theme"], "{said:?}");
        assert_eq!(get(&path, "theme").as_deref(), Some("Paper"));
        assert_eq!(get(&path, "dark").as_deref(), Some("false"), "not this copy's \"auto\" beside the other's theme");
        assert_eq!(get(&path, "dark_fallback"), None);
        assert_eq!(get(&path, "size").as_deref(), Some("2"), "a setting outside the group is written");
        let mut reread = keys_read_in(&path);
        reread.sort_unstable();
        assert_eq!(reread, ["dark", "dark_fallback", "theme"]);
        // Another copy saved only a setting outside the group: the three are written.
        std::fs::write(&path, r#"{"theme":"Light","dark":"false","size":"1"}"#).unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "dark_fallback", "false").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "dark", "auto").unwrap(), Updated::Busy);
        std::fs::write(&path, r#"{"theme":"Light","dark":"false","size":"3"}"#).unwrap();
        drop(held);
        let (said, left) = retry(&path);
        assert!(!left && said.len() == 3 && said.iter().all(|r| matches!(r, Retried::Saved(_))), "{said:?}");
        assert_eq!(get(&path, "theme").as_deref(), Some(""));
        assert_eq!(get(&path, "dark").as_deref(), Some("auto"));
        assert_eq!(get(&path, "dark_fallback").as_deref(), Some("false"));
        assert!(keys_read_in(&path).is_empty());
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A pass that drops one of the theme's settings drops the others left to save at once: when
    /// another copy takes the lock right after the drop, a later pass doesn't write them beside
    /// that copy's value (#1962).
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_pass_cut_short_after_a_drop_still_drops_the_rest_of_the_theme() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-cut-short-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        let retry = |path: &Path| retry_pending_in(Some(path), std::time::Duration::ZERO);
        let get = |path: &Path, key: &str| read_at(path).unwrap().get(key).and_then(Value::as_str).map(str::to_string);
        std::fs::write(&path, r#"{"theme":"Light","dark":"false"}"#).unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "dark", "auto").unwrap(), Updated::Busy);
        assert_eq!(write_in(&path, "dark_fallback", "false").unwrap(), Updated::Busy);
        // The other copy picks a dark look, then takes the lock again right after "dark" (the
        // first key tried) is dropped here.
        std::fs::write(&path, r#"{"theme":"Light","dark":"true"}"#).unwrap();
        drop(held);
        let again = std::rc::Rc::new(std::cell::RefCell::new(None));
        let taken = again.clone();
        let hook_path = path.clone();
        AFTER_KEY.with(|hook| {
            *hook.borrow_mut() = Some(Box::new(move |key: &str| {
                if key == "dark" && taken.borrow().is_none() {
                    *taken.borrow_mut() = Some(lock(&hook_path).unwrap());
                }
            }) as Box<dyn FnMut(&str)>)
        });
        let (mut said, _) = retry(&path);
        drop(again.borrow_mut().take());
        AFTER_KEY.with(|hook| *hook.borrow_mut() = None);
        let (later, left) = retry(&path);
        said.extend(later);
        assert!(!left, "{said:?}");
        let mut dropped: Vec<_> =
            said.iter().filter_map(|r| if let Retried::Overtaken(key) = r { Some(key.as_str()) } else { None }).collect();
        dropped.sort_unstable();
        assert_eq!(dropped, ["dark", "dark_fallback", "theme"], "{said:?}");
        assert_eq!(get(&path, "theme").as_deref(), Some("Light"), "not this copy's \"\" beside the other's dark look");
        assert_eq!(get(&path, "dark").as_deref(), Some("true"));
        assert_eq!(get(&path, "dark_fallback"), None);
        let mut reread = keys_read_in(&path);
        reread.sort_unstable();
        assert_eq!(reread, ["dark", "dark_fallback", "theme"]);
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A retry that fails is said again when its error changes, not when it is the same.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_retry_error_is_said_again_when_it_changes() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-changed-error-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        std::fs::write(&path, "{}").unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "dark").unwrap(), Updated::Busy);
        drop(held);
        let id = (path.clone(), "theme".to_string());
        FAILED.lock().unwrap().insert(id.clone(), "an earlier error".into());
        // A folder in the file's place: an error other than the one said.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(left && said.iter().any(Retried::is_failed), "said: it changed: {said:?}");
        let (said, _) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(said.is_empty(), "the same again: not said: {said:?}");
        std::fs::remove_dir(&path).unwrap();
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A value that replaces one left to save, and fails before the file is replaced, is left to
    /// save in its place: neither the earlier value nor nothing is saved once the file is back.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_value_replacing_one_left_to_save_stays_left_when_it_fails() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-superseded-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        std::fs::write(&path, "{}").unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "Light").unwrap(), Updated::Busy);
        drop(held);
        // A folder in the file's place: the read fails before anything is replaced.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(write_in(&path, "theme", "Dark").is_err());
        assert_eq!(pending_in(&path, "theme").as_deref(), Some("Dark"));
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, "{}").unwrap();
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert_eq!((said.len(), left), (1, false), "{said:?}");
        assert_eq!(read_at(&path).unwrap().get("theme").and_then(Value::as_str), Some("Dark"));
        // With nothing left to save, a failing write leaves nothing behind, as before.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(write_in(&path, "theme", "Blue").is_err());
        assert_eq!(pending_in(&path, "theme"), None);
        std::fs::remove_dir(&path).unwrap();
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Values left after a pass that found the lock held are said as busy, even when an earlier
    /// pass's error is still recorded for them; with the lock free, the error is the reason.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn values_left_while_another_copy_holds_the_lock_are_busy_despite_an_earlier_error() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-left-why-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        std::fs::write(&path, "{}").unwrap();
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "theme", "dark").unwrap(), Updated::Busy);
        FAILED.lock().unwrap().insert((path.clone(), "theme".to_string()), "an earlier error".into());
        let (_, left) = retry_pending_why_in(Some(&path), std::time::Duration::ZERO);
        assert_eq!(left, Some(Left::Busy));
        drop(held);
        // A folder in the file's place: the retry fails with the lock free.
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        let (_, left) = retry_pending_why_in(Some(&path), std::time::Duration::ZERO);
        assert_eq!(left, Some(Left::Failed));
        std::fs::remove_dir(&path).unwrap();
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// What this process logged at warning level or worse since the first call.
    fn logged() -> Vec<String> {
        struct Capture;
        static LINES: Mutex<Vec<String>> = Mutex::new(Vec::new());
        impl log::Log for Capture {
            fn enabled(&self, metadata: &log::Metadata) -> bool {
                metadata.level() <= log::Level::Warn
            }
            fn log(&self, record: &log::Record) {
                if self.enabled(record.metadata()) {
                    LINES.lock().unwrap_or_else(|p| p.into_inner()).push(record.args().to_string());
                }
            }
            fn flush(&self) {}
        }
        static CAPTURE: Capture = Capture;
        if log::set_logger(&CAPTURE).is_ok() {
            log::set_max_level(log::LevelFilter::Warn);
        }
        LINES.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    /// Drops what this test folder left in the session-wide sets.
    fn forget_values(path: &Path) {
        PENDING.lock().unwrap().retain(|(p, _), _| p != path);
        REFUSED.lock().unwrap().retain(|(p, _), _| p != path);
        SAID_NEWER.lock().unwrap().retain(|(p, _)| p != path);
        FAILED.lock().unwrap().retain(|(p, _), _| p != path);
        BASES.lock().unwrap().retain(|(p, _), _| p != path);
        OVERTAKEN.lock().unwrap().retain(|(p, _)| p != path);
        UNLOCKED.lock().unwrap().remove(path);
    }

    /// At exit, a value left to save that turns out refused (a newer RustGIS stored the key
    /// meanwhile) is tried once, said once, and not counted as left, however long the wait.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_value_refused_at_exit_is_tried_once() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-exit-refused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let held = lock(&path).unwrap();
        assert_eq!(write_in(&path, "data_sources", "{}").unwrap(), Updated::Busy);
        // The other copy, a newer RustGIS, stores the key as an object, then lets go.
        let newer = r#"{"data_sources":{"version":2}}"#;
        std::fs::write(&path, newer).unwrap();
        let other = std::thread::Builder::new()
            .spawn(move || {
                std::thread::sleep(std::time::Duration::from_millis(100)); // test-wait: another copy holding the lock briefly
                drop(held);
            })
            .unwrap();
        let started = std::time::Instant::now();
        let (said, left) = retry_pending_in(Some(&path), std::time::Duration::from_millis(1500));
        other.join().unwrap();
        assert!(!left, "a refused value isn't left");
        assert_eq!(said.iter().filter(|r| matches!(r, Retried::Failed(e) if e.contains("newer RustGIS"))).count(), 1, "{said:?}");
        assert!(started.elapsed() < std::time::Duration::from_millis(1000), "no more passes once refused");
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn busy_read_budget_saves_retry_and_respect_the_stored_version() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-read-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, r#"{"whole_read_budget":"v1:256"}"#).unwrap();

        let held = lock(&path).unwrap();
        assert!(matches!(held, Locked::Held(_)));
        assert_eq!(write_in(&path, READ_BUDGET_KEY, "v1:512").unwrap(), Updated::Busy);
        drop(held);
        let (results, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(!left && matches!(results.as_slice(), [Retried::Saved(_)]), "{results:?}");
        assert_eq!(read_at(&path).unwrap()[READ_BUDGET_KEY], "v1:512");

        let held = lock(&path).unwrap();
        assert!(matches!(held, Locked::Held(_)));
        assert_eq!(write_in(&path, READ_BUDGET_KEY, "v1:1024").unwrap(), Updated::Busy);
        std::fs::write(&path, r#"{"whole_read_budget":"v2:adaptive"}"#).unwrap();
        drop(held);
        let (results, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(!left && matches!(results.as_slice(), [Retried::Failed(e)] if e.contains("newer RustGIS")), "{results:?}");
        assert_eq!(read_at(&path).unwrap()[READ_BUDGET_KEY], "v2:adaptive");
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A point scale a newer RustGIS saved is never written over, checked with the file locked;
    /// this version's is replaced.
    #[test]
    fn a_newer_point_scale_is_kept() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-point-scale-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, r#"{"point_zoom_scale":"v1:1000"}"#).unwrap();
        assert_eq!(write_in(&path, POINT_SCALE_KEY, "v1:500").unwrap(), Updated::Saved(None));
        assert_eq!(read_at(&path).unwrap()[POINT_SCALE_KEY], "v1:500");
        // Spaces around this version's value (edited by hand), which the setting reads: replaced.
        std::fs::write(&path, r#"{"point_zoom_scale":" v1:2500 "}"#).unwrap();
        assert_eq!(write_in(&path, POINT_SCALE_KEY, "v1:500").unwrap(), Updated::Saved(None));
        assert_eq!(read_at(&path).unwrap()[POINT_SCALE_KEY], "v1:500");
        let newer = r#"{"point_zoom_scale":"v2:1000;snap"}"#;
        std::fs::write(&path, newer).unwrap();
        assert_eq!(write_in(&path, POINT_SCALE_KEY, "v1:500").unwrap(), Updated::Newer);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A scale list a newer RustGIS saved is never written over, checked with the file locked;
    /// this version's is replaced.
    #[test]
    fn a_newer_scale_list_is_kept() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-scale-list-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, r#"{"status_scale_list":" v1:500,1000 "}"#).unwrap();
        assert_eq!(write_in(&path, SCALE_LIST_KEY, "v1:2500").unwrap(), Updated::Saved(None));
        assert_eq!(read_at(&path).unwrap()[SCALE_LIST_KEY], "v1:2500");
        let newer = r#"{"status_scale_list":"v2:500,1000;named"}"#;
        std::fs::write(&path, newer).unwrap();
        assert_eq!(write_in(&path, SCALE_LIST_KEY, "v1:500").unwrap(), Updated::Newer);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn a_numeric_read_budget_preference_can_be_replaced() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-numeric-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, r#"{"whole_read_budget": 256}"#).unwrap();
        assert_eq!(write_in(&path, READ_BUDGET_KEY, "v1:512").unwrap(), Updated::Saved(None));
        assert_eq!(read_at(&path).unwrap()[READ_BUDGET_KEY], "v1:512");
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn an_already_saved_read_budget_rearms_the_newer_notice() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-already-saved-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let newer = r#"{"whole_read_budget":"v2:adaptive"}"#;
        std::fs::write(&path, newer).unwrap();
        assert_eq!(write_in(&path, READ_BUDGET_KEY, "v1:512").unwrap(), Updated::Newer);
        assert!(newer_notice_once_in(&path, READ_BUDGET_KEY).is_some());
        assert!(newer_notice_once_in(&path, READ_BUDGET_KEY).is_none());

        let already_saved = r#"{"whole_read_budget":"v1:512"}"#;
        std::fs::write(&path, already_saved).unwrap();
        assert_eq!(write_in(&path, READ_BUDGET_KEY, "v1:512").unwrap(), Updated::Unchanged);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), already_saved);

        std::fs::write(&path, newer).unwrap();
        assert_eq!(write_in(&path, READ_BUDGET_KEY, "v1:512").unwrap(), Updated::Newer);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        assert!(newer_notice_once_in(&path, READ_BUDGET_KEY).is_some());
        forget_values(&path);
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn updating_a_read_budget_protects_newer_versions_and_recovers_scalars() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-update-budget-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let newer = r#"{"whole_read_budget":"v2:adaptive"}"#;
        std::fs::write(&path, newer).unwrap();
        assert_eq!(update_file(&path, READ_BUDGET_KEY, |_| Some("v1:512".into())).unwrap(), Updated::Newer);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), newer);
        for scalar in ["null", "256", "true"] {
            std::fs::write(&path, format!(r#"{{"whole_read_budget":{scalar}}}"#)).unwrap();
            assert_eq!(update_file(&path, READ_BUDGET_KEY, |_| Some("v1:512".into())).unwrap(), Updated::Saved(None));
            assert_eq!(read_at(&path).unwrap()[READ_BUDGET_KEY], "v1:512");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// The preferences lock is shared by every copy of RustGIS: while one holds it, another's
    /// update returns at once, reading and writing nothing, and saves once it is let go.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_held_preferences_lock_never_waits() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-lock-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let held = lock(&path).unwrap();
        assert!(matches!(held, Locked::Held(_)));
        assert!(matches!(lock(&path).unwrap(), Locked::Busy));
        let busy = update_file(&path, "k", |_| panic!("nothing is read while another copy saves")).unwrap();
        assert_eq!(busy, Updated::Busy);
        assert!(!path.exists());
        drop(held);
        assert_eq!(update_file(&path, "k", |_| Some("v".into())).unwrap(), Updated::Saved(None));
        assert_eq!(read_at(&path).unwrap().get("k").and_then(Value::as_str), Some("v"));
        assert_eq!(unlocked_once_in(&path), None, "saved with the lock: nothing to say");
        // A value given back as none leaves the preference as it was.
        assert_eq!(update_file(&path, "k", |_| None).unwrap(), Updated::Unchanged);
        assert_eq!(read_at(&path).unwrap().get("k").and_then(Value::as_str), Some("v"));
        // A link in the lock's place is never followed: the preferences are saved without the lock,
        // as where locking isn't possible.
        #[cfg(unix)]
        {
            let lock_path = path.with_extension("json.lock");
            std::fs::remove_file(&lock_path).unwrap();
            std::os::unix::fs::symlink(dir.join("elsewhere"), &lock_path).unwrap();
            assert!(matches!(lock(&path), Ok(Locked::Unlockable(_))));
            assert!(!dir.join("elsewhere").exists());
            // Saved without it, and that is there to say once.
            assert_eq!(update_file(&path, "k", |_| Some("w".into())).unwrap(), Updated::Saved(None));
            assert!(unlocked_once_in(&path).is_some_and(|why| why.contains("json.lock")));
            assert_eq!(unlocked_once_in(&path), None, "said once");
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A lock file that isn't a regular file (a folder in its place) can't be locked: the
    /// preferences are saved without it, and why is there to say once a session.
    #[cfg(not(target_arch = "wasm32"))]
    #[test]
    fn a_save_without_the_lock_is_there_to_say_once() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-unlocked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        forget_values(&path);
        let lock_dir = path.with_extension("json.lock");
        // Without the lock, a write that fails (the preferences unreadable: a folder in their
        // place) says nothing of the lock; nor does a later save that has it.
        std::fs::create_dir_all(&lock_dir).unwrap();
        std::fs::create_dir_all(&path).unwrap();
        assert!(update_file(&path, "k", |_| Some("v".into())).is_err());
        assert_eq!(unlocked_once_in(&path), None, "nothing saved without the lock");
        std::fs::remove_dir(&path).unwrap();
        std::fs::remove_dir(&lock_dir).unwrap();
        assert_eq!(update_file(&path, "k", |_| Some("v".into())).unwrap(), Updated::Saved(None));
        assert_eq!(unlocked_once_in(&path), None, "saved with the lock");
        // Replaced without it, though its durability couldn't be confirmed (as on some network
        // folders): an error, and said once all the same, as the file was written.
        std::fs::remove_file(&lock_dir).unwrap();
        std::fs::create_dir_all(&lock_dir).unwrap();
        let failing = |_: &Path| Err(std::io::Error::other("no sync here"));
        assert!(update_file_with(&path, "k", |_| Some("u".into()), failing).is_err_and(|e| e.contains("replaced")));
        assert_eq!(read_at(&path).unwrap().get("k").and_then(Value::as_str), Some("u"));
        assert!(unlocked_once_in(&path).is_some_and(|why| why.contains("json.lock")));
        assert_eq!(unlocked_once_in(&path), None, "said once");
        // As at a new session: a save without it that succeeds is said once.
        forget_values(&path);
        assert_eq!(update_file(&path, "k", |_| Some("v".into())).unwrap(), Updated::Saved(None));
        assert_eq!(read_at(&path).unwrap().get("k").and_then(Value::as_str), Some("v"));
        assert!(unlocked_once_in(&path).is_some_and(|why| why.contains("json.lock")));
        assert_eq!(write_in(&path, "k", "w").unwrap(), Updated::Saved(None));
        assert_eq!(unlocked_once_in(&path), None, "said once a session");
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Recovery preserves the malformed snapshot, even if the path now contains another save.
    #[test]
    fn recovery_keeps_the_bytes_that_failed_parsing() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-snapshot-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let malformed = b"malformed original";
        assert!(parse_preferences(malformed).is_err());
        let current = br#"{"theme":"dark","other":"kept"}"#;
        std::fs::write(&path, current).unwrap();
        let backup = set_aside(&path, malformed).unwrap();
        assert_eq!(std::fs::read(&backup).unwrap(), malformed);
        assert_eq!(std::fs::read(&path).unwrap(), current);
        assert_eq!(set_aside(&path, malformed).unwrap(), backup);
        assert!(!path.with_extension("json.bad2").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// Recovery from a malformed file can't widen access on the next launch: every remembered
    /// access level starts at Ask, and the setting being saved is still kept.
    #[test]
    fn recovery_starts_access_at_ask() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-recovered-access-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, br#"{"assistant_access":"ask""#).unwrap();
        assert!(write_at(&path, "theme", "light").unwrap().is_some());
        let saved = read_at(&path).unwrap();
        for key in ACCESS_KEYS {
            assert_eq!(saved.get(key).and_then(Value::as_str), Some("ask"), "{key}");
        }
        assert_eq!(saved.get("theme").and_then(Value::as_str), Some("light"));
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A failed read must not be reclassified as malformed when the file is readable again.
    #[test]
    fn transient_read_failure_preserves_valid_preferences() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-read-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let original = br#"{"theme":"dark","other":"kept"}"#;
        std::fs::write(&path, original).unwrap();
        let error = write_at_with_bytes(
            &path,
            "theme",
            "light",
            Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "transient read failure")),
            sync_directory,
        )
        .unwrap_err();
        assert!(error.contains("could not read preferences") && error.contains("transient read failure"), "{error}");
        assert_eq!(std::fs::read(&path).unwrap(), original);
        assert!(!path.with_extension("json.bad").exists());
        assert_eq!(write_at(&path, "theme", "light").unwrap(), None);
        let saved = read_at(&path).unwrap();
        assert_eq!(saved.get("theme").and_then(Value::as_str), Some("light"));
        assert_eq!(saved.get("other").and_then(Value::as_str), Some("kept"));
        assert!(!path.with_extension("json.bad").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A verified copy whose durability cannot be confirmed must not spend another recovery slot.
    #[test]
    fn repeated_recovery_sync_failures_keep_one_slot() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-sync-retry-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, "malformed original").unwrap();
        for _ in 0..2 {
            let error =
                set_aside_with_sync(&path, b"malformed original", |_, _| Err(std::io::Error::other("directory sync failed"))).unwrap_err();
            assert!(error.contains("directory sync failed") && error.contains("recovery copy retained"), "{error}");
            assert!(!path.with_extension("json.bad2").exists());
            assert_eq!(std::fs::read_to_string(&path).unwrap(), "malformed original");
        }
        assert_eq!(set_aside(&path, &std::fs::read(&path).unwrap()).unwrap(), path.with_extension("json.bad"));
        assert!(!path.with_extension("json.bad2").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }

    /// A second writer can finish a save while the recovery creator is still confirming it.
    /// A later creator error must not remove the recovery copy that the successful writer used.
    #[test]
    fn a_creator_sync_error_keeps_a_recovery_copy_another_writer_reused() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-reused-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, "malformed original").unwrap();
        let error = set_aside_with_sync(&path, b"malformed original", |_, target| {
            let reused = write_at(&path, "theme", "dark").map_err(std::io::Error::other)?;
            assert_eq!(reused.as_deref(), Some(target));
            Err(std::io::Error::other("creator sync failed"))
        })
        .unwrap_err();
        assert!(error.contains("recovery copy retained") && error.contains("creator sync failed"), "{error}");
        assert_eq!(read_at(&path).unwrap().get("theme").and_then(Value::as_str), Some("dark"));
        assert_eq!(std::fs::read_to_string(path.with_extension("json.bad")).unwrap(), "malformed original");
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn full_recovery_slots_leave_the_malformed_file_and_every_backup_unchanged() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-full-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        std::fs::write(&path, "broken preferences").unwrap();
        let mut kept = Vec::new();
        for n in 0..KEPT_BAD {
            let text = format!("broken preferences {n}");
            std::fs::write(&path, &text).unwrap();
            kept.push((set_aside(&path, &std::fs::read(&path).unwrap()).unwrap(), text));
        }
        std::fs::write(&path, "broken preferences").unwrap();
        assert!(write_at(&path, "theme", "dark").unwrap_err().contains("left unchanged"));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "broken preferences");
        for (backup, text) in kept {
            assert_eq!(std::fs::read_to_string(backup).unwrap(), text);
        }
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn preference_updates_preserve_other_values_and_set_malformed_files_aside() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        assert_eq!(read_at(&path).unwrap(), Map::new());
        assert_eq!(write_at(&path, "connections", "saved definitions").unwrap(), None);
        assert_eq!(write_at(&path, "theme", "dark").unwrap(), None);
        let map = read_at(&path).unwrap();
        assert_eq!(map.get("connections"), Some(&Value::String("saved definitions".into())));
        assert_eq!(map.get("theme"), Some(&Value::String("dark".into())));
        // A failed final flush leaves the replacement visible, with an honest durability error.
        let error = write_at_with_sync(&path, "theme", "light", |_| {
            Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "directory sync unavailable"))
        })
        .unwrap_err();
        assert!(error.contains("preferences were replaced") && error.contains("durability could not be confirmed"), "{error}");
        assert_eq!(read_at(&path).unwrap().get("theme"), Some(&Value::String("light".into())));
        let broken = r#"{"sensitive-pref":"prefs-sentinel", broken}"#;
        std::fs::write(&path, broken).unwrap();
        let error = read_at(&path).unwrap_err();
        assert!(!error.contains("prefs-sentinel"));
        assert_eq!(write_at(&path, "theme", "light").unwrap(), Some(dir.join("prefs.json.bad")));
        assert_eq!(std::fs::read_to_string(dir.join("prefs.json.bad")).unwrap(), broken);
        assert_eq!(read_at(&path).unwrap().get("theme"), Some(&Value::String("light".into())));
        // A file cut short (as a power cut can leave one) is set aside beside the first, not over it.
        std::fs::write(&path, "").unwrap();
        assert_eq!(write_at(&path, "theme", "dark").unwrap(), Some(dir.join("prefs.json.bad2")));
        assert_eq!(std::fs::read_to_string(dir.join("prefs.json.bad")).unwrap(), broken);
        assert_eq!(write_at(&path, "theme", "light").unwrap(), None);
        // Failed replacements leave the malformed original: repeated preservation reuses its copy.
        // Protecting the existing copy on Linux must not spend more recovery slots.
        #[cfg(target_os = "linux")]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(dir.join("prefs.json.bad"), std::fs::Permissions::from_mode(0o444)).unwrap();
        }
        std::fs::write(&path, broken).unwrap();
        for _ in 0..=KEPT_BAD {
            assert_eq!(set_aside(&path, &std::fs::read(&path).unwrap()).unwrap(), dir.join("prefs.json.bad"));
        }
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
        assert_eq!(write_at(&path, "theme", "light").unwrap(), Some(dir.join("prefs.json.bad")));
        // Invalid UTF-8 is malformed JSON too; recovery preserves the exact original bytes.
        let invalid = [0xff, 0xfe];
        std::fs::write(&path, invalid).unwrap();
        assert!(read_at(&path).is_err());
        assert_eq!(write_at(&path, "theme", "light").unwrap(), Some(dir.join("prefs.json.bad3")));
        assert_eq!(std::fs::read(dir.join("prefs.json.bad3")).unwrap(), invalid);
        // No temporary file is left behind.
        let mut names: Vec<String> =
            std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        names.sort();
        assert_eq!(names, ["prefs.json", "prefs.json.bad", "prefs.json.bad2", "prefs.json.bad3"]);
        std::fs::write(&path, r#"["prefs-sentinel"]"#).unwrap();
        assert!(!read_at(&path).unwrap_err().contains("prefs-sentinel"));
        assert!(read_at(&dir).is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn update_checked_refuses_newer_supersedes_pending_and_distinguishes_sync_failure() {
        let dir = std::env::temp_dir().join(format!("rustgis-preferences-checked-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join(FILE);
        let key = "shortcut_changes";

        // 1. A newer envelope on disk is refused under the lock without overwriting the file.
        let newer = r#"{"requires":["future.cap"],"bindings":[]}"#;
        assert_eq!(write_in(&path, key, newer).unwrap(), Updated::Saved(None));
        let got = update_checked_in(
            &path,
            key,
            |held| {
                assert_eq!(held, Some(newer));
                Err(Updated::Newer)
            },
            sync_directory,
        )
        .unwrap();
        assert_eq!(got, Updated::Newer);
        assert_eq!(read_at(&path).unwrap().get(key), Some(&Value::String(newer.into())));

        // 2. While another holder keeps the lock, `write_in` queues a Reset All in PENDING, and
        // `update_checked_in` returns Busy without overwriting.
        let lock_path = path.with_extension("json.lock");
        let held_lock = rustgis_data::io::open_lock_file(&lock_path, true, 0o600).unwrap();
        held_lock.try_lock().unwrap();
        assert_eq!(write_in(&path, key, "[]").unwrap(), Updated::Busy);
        assert_eq!(pending_in(&path, key).as_deref(), Some("[]"));
        assert_eq!(
            update_checked_in(&path, key, |_| Ok(Some(r#"[{"keys":"F8","command":"ui.theme"}]"#.into())), sync_directory).unwrap(),
            Updated::Busy
        );
        drop(held_lock);

        // 3. A pre-replacement failure on `path` itself leaves PENDING intact so the queued write
        // is not lost. Replace `path` with a directory temporarily so `std::fs::read(&path)` fails
        // before any file replacement happens.
        let saved_bytes = std::fs::read(&path).unwrap();
        std::fs::remove_file(&path).unwrap();
        std::fs::create_dir(&path).unwrap();
        assert!(update_checked_in(&path, key, |_| Ok(Some("x".into())), sync_directory).is_err());
        assert_eq!(pending_in(&path, key).as_deref(), Some("[]"), "pre-replace failure must preserve PENDING");
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, &saved_bytes).unwrap();
        // On the real path, a post-replace directory sync failure commits the new value AND clears
        // the superseded queued Reset All so retry_pending cannot clobber the committed write.
        let err = update_checked_in(
            &path,
            key,
            |_| Ok(Some(r#"[{"keys":"F8","command":"ui.theme"}]"#.into())),
            |_| Err(std::io::Error::new(std::io::ErrorKind::Unsupported, "sync unavailable")),
        )
        .unwrap_err();
        assert!(err.contains("preferences were replaced"), "{err}");
        assert_eq!(pending_in(&path, key), None, "committed write must supersede queued Reset All even if sync fails");
        assert_eq!(read_at(&path).unwrap().get(key), Some(&Value::String(r#"[{"keys":"F8","command":"ui.theme"}]"#.into())));

        // 4. Clean `update_checked_in` also supersedes a queued Reset All and writes atomically.
        let held_lock = rustgis_data::io::open_lock_file(&lock_path, true, 0o600).unwrap();
        held_lock.try_lock().unwrap();
        assert_eq!(write_in(&path, key, "[]").unwrap(), Updated::Busy);
        assert_eq!(pending_in(&path, key).as_deref(), Some("[]"));
        drop(held_lock);
        assert_eq!(
            update_checked_in(&path, key, |_| Ok(Some(r#"[{"keys":"F9","command":"select.clear"}]"#.into())), sync_directory).unwrap(),
            Updated::Saved(None)
        );
        assert_eq!(pending_in(&path, key), None);
        let (retried, left) = retry_pending_in(Some(&path), std::time::Duration::ZERO);
        assert!(retried.is_empty() && !left);
        assert_eq!(read_at(&path).unwrap().get(key), Some(&Value::String(r#"[{"keys":"F9","command":"select.clear"}]"#.into())));

        // 5. When the lock file cannot be locked (e.g., a directory stands in its place),
        // `update_checked_in` refuses the unlocked write and leaves the file untouched.
        std::fs::remove_file(&lock_path).unwrap();
        std::fs::create_dir(&lock_path).unwrap();
        let err = update_checked_in(&path, key, |_| Ok(Some("[]".into())), sync_directory).unwrap_err();
        assert!(err.contains("can't be locked"), "{err}");
        assert_eq!(read_at(&path).unwrap().get(key), Some(&Value::String(r#"[{"keys":"F9","command":"select.clear"}]"#.into())));
        std::fs::remove_dir_all(dir).unwrap();
    }
}
